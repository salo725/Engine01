//! i8042 PS/2 controller: keyboard + intellimouse on IRQ 1/12.
//!
//! The engine's keyboard path: host key event -> engine-keymap (translates
//! to Linux evdev code) -> this controller (emits translated set-1 scancodes
//! with 0xE0 prefixes) -> in-kernel PIC -> guest. One VM exit per keypress,
//! zero exits while idle. The mouse is relative-only (IntelliMouse 3+1);
//! absolute touch goes through the enginehelper uinput channel instead.

use crate::consts::{IRQ_KEYBOARD, IRQ_MOUSE, PS2_CMD_PORT, PS2_DATA_PORT};
use crate::devices::{ByteQueue, IrqCtl, PioDevice};
use std::sync::Mutex;

/// Output buffer size (scancodes / mouse packets).
const QUEUE_CAP: usize = 512;

/// Controller state for the pending-command byte.
#[derive(Clone, Copy, PartialEq)]
enum PendingCmd {
    None,
    WriteConfig,
    WriteOutPort,
    WriteInPort,
    ToMouse,
}

/// i8042 keyboard/mouse controller.
pub struct I8042 {
    irq: IrqCtl,
    config: u8,
    status: u8,
    pending: PendingCmd,
    kbd_queue: ByteQueue,
    mouse_queue: ByteQueue,
    mouse_enabled: bool,
    kbd_enabled: bool,
    /// Whether the guest is currently reading mouse data (AUX flag).
    aux_pending: bool,
    /// Last mouse report deltas pending flush.
    mouse_dx: i32,
    mouse_dy: i32,
    /// Current mouse button state: bit0 left, bit1 right, bit2 middle.
    pub mouse_buttons: u8,
}

impl I8042 {
    /// New controller raising IRQ1/IRQ12 through `irq`.
    pub fn new(irq: IrqCtl) -> I8042 {
        I8042 {
            irq,
            config: 0x66, // translation on, both ports enabled, IRQs off until set
            status: 0x14,
            pending: PendingCmd::None,
            kbd_queue: ByteQueue::new(QUEUE_CAP),
            mouse_queue: ByteQueue::new(QUEUE_CAP),
            mouse_enabled: true,
            kbd_enabled: true,
            aux_pending: false,
            mouse_dx: 0,
            mouse_dy: 0,
            mouse_buttons: 0,
        }
    }

    /// Queue a keyboard scancode (translated set-1; `sc` includes the 0xE0
    /// prefix already when needed).
    pub fn send_scan(&mut self, sc: &[u8]) {
        self.kbd_queue.push(sc);
        self.update_irq();
    }

    /// Queue a key event from a set-1 make code.
    pub fn key_event(&mut self, make_code: u8, extended: bool, pressed: bool) {
        if !self.kbd_enabled {
            return;
        }
        let mut seq = Vec::with_capacity(4);
        if extended {
            seq.push(0xE0);
        }
        seq.push(if pressed { make_code } else { make_code | 0x80 });
        self.send_scan(&seq);
    }

    /// Relative mouse event (IntelliMouse). `buttons`: bit0 left, bit1
    /// right, bit2 middle, bit3 wheel-up, bit4 wheel-down.
    pub fn mouse_event(&mut self, dx: i32, dy: i32, buttons: u8) {
        if !self.mouse_enabled {
            return;
        }
        self.mouse_dx = self.mouse_dx.saturating_add(dx).clamp(-127, 127);
        self.mouse_dy = self.mouse_dy.saturating_add(dy).clamp(-127, 127);
        self.mouse_buttons = buttons;
        self.flush_mouse();
    }

    fn flush_mouse(&mut self) {
        if self.mouse_dx == 0 && self.mouse_dy == 0 && self.mouse_buttons == 0 {
            return;
        }
        let (dx, dy) = (self.mouse_dx, self.mouse_dy);
        let btn = self.mouse_buttons & 0x07;
        let mut pkt = [0u8; 4];
        pkt[0] = 0x08
            | if dx < 0 { 0x10 } else { 0 }
            | if dy < 0 { 0x20 } else { 0 }
            | if btn & 1 != 0 { 0x01 } else { 0 }
            | if btn & 2 != 0 { 0x02 } else { 0 }
            | if btn & 4 != 0 { 0x04 } else { 0 };
        pkt[1] = dx as i8 as u8;
        pkt[2] = dy as i8 as u8;
        pkt[3] = match self.mouse_buttons & 0x18 {
            0x08 => 1,
            0x10 => 0xFF,
            _ => 0,
        };
        self.mouse_queue.push(&pkt);
        self.mouse_dx = 0;
        self.mouse_dy = 0;
        self.update_irq();
    }

    fn update_irq(&mut self) {
        let kbd = self.kbd_queue.has_data();
        let mse = self.mouse_queue.has_data();
        self.irq.line(IRQ_KEYBOARD, kbd && self.config & 0x01 != 0);
        self.irq.line(IRQ_MOUSE, mse && self.config & 0x02 != 0);
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.kbd_queue.push(bytes);
        self.update_irq();
    }
}

impl PioDevice for I8042 {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        match port {
            PS2_CMD_PORT => {
                // status: OBF (0x01), SYS (0x10), AUX (0x20)
                let mut st = self.status & !0x21;
                if self.mouse_queue.has_data() {
                    st |= 0x21; // AUX + OBF
                } else if self.kbd_queue.has_data() {
                    st |= 0x01;
                }
                st as u32
            }
            PS2_DATA_PORT => {
                if self.mouse_queue.has_data() {
                    self.aux_pending = true;
                    let b = self.mouse_queue.pop().unwrap_or(0);
                    self.update_irq();
                    b as u32
                } else if self.kbd_queue.has_data() {
                    let b = self.kbd_queue.pop().unwrap_or(0);
                    self.update_irq();
                    b as u32
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        let v = value as u8;
        match port {
            PS2_CMD_PORT => match v {
                0x60 => self.pending = PendingCmd::WriteConfig,
                0xD1 => self.pending = PendingCmd::WriteOutPort,
                0xD2 => self.pending = PendingCmd::None, // passthrough to kbd
                0xD3 => self.pending = PendingCmd::ToMouse,
                0xD4 => self.pending = PendingCmd::ToMouse,
                0xA7 => { /* disable aux */ }
                0xA8 => self.mouse_enabled = true,
                0xA9 => self.reply(&[0x00]), // aux test ok
                0xAA => self.reply(&[0x55]), // self-test passed
                0xAB => self.reply(&[0x00]), // kbd interface test ok
                0xAD => self.kbd_enabled = false,
                0xAE => self.kbd_enabled = true,
                _ => {}
            },
            PS2_DATA_PORT => match self.pending {
                PendingCmd::WriteConfig => {
                    self.config = v;
                    self.pending = PendingCmd::None;
                    self.update_irq();
                }
                PendingCmd::WriteOutPort => {
                    // bit0 = A20 gate (always on), bit1 = reset
                    self.pending = PendingCmd::None;
                }
                PendingCmd::WriteInPort => {
                    self.pending = PendingCmd::None;
                }
                PendingCmd::ToMouse => {
                    self.pending = PendingCmd::None;
                    // Mouse commands: 0xF4 enable, 0xF5 disable, 0xF6 default,
                    // 0xF2 identify -> IntelliMouse, 0xFF reset
                    match v {
                        0xF2 => {
                            self.reply(&[0xFA, 0x00, 0x03]); // ACK + IMPS/2 ID
                        }
                        0xFF => {
                            self.reply(&[0xFA, 0xAA]);
                        }
                        _ => {
                            self.reply(&[0xFA]);
                        }
                    }
                }
                PendingCmd::None => {
                    // Keyboard commands from the guest.
                    match v {
                        0xED | 0xF0 | 0xF3 | 0xF4 | 0xF5 | 0xF6 | 0xF7 => {
                            self.reply(&[0xFA]);
                        }
                        0xF2 => {
                            self.reply(&[0xFA, 0xAB, 0x41]); // MF2 keyboard
                        }
                        0xFF => {
                            self.reply(&[0xFA, 0xAA]);
                        }
                        _ => {
                            self.reply(&[0xFA]); // resend/ACK
                        }
                    }
                }
            },
            _ => {}
        }
    }
}

/// Convenience handle for pushing input from the UI thread.
pub struct I8042Handle {
    pub inner: Mutex<I8042>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make() -> I8042 {
        I8042::new(IrqCtl::null())
    }

    #[test]
    fn keyboard_scancode_flow() {
        let mut k = make();
        k.key_event(0x1D, false, true); // left ctrl down
        assert!(k.kbd_queue.has_data());
        let b = k.kbd_queue.pop().unwrap();
        assert_eq!(b, 0x1D);
    }

    #[test]
    fn extended_key() {
        let mut k = make();
        k.key_event(0x4D, true, true); // right arrow make
        assert_eq!(k.kbd_queue.pop().unwrap(), 0xE0);
        assert_eq!(k.kbd_queue.pop().unwrap(), 0x4D);
    }

    #[test]
    fn mouse_packet() {
        let mut k = make();
        k.mouse_event(3, -2, 0x01);
        let a = k.mouse_queue.pop().unwrap();
        assert_eq!(a & 0x01, 0x01); // left button
        assert_eq!(k.mouse_queue.pop().unwrap(), 3);
        let c = k.mouse_queue.pop().unwrap();
        assert_eq!(c, (-2i8) as u8);
        let _ = k.mouse_queue.pop(); // wheel byte
    }

    #[test]
    fn self_test_replies_55() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xAA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x55);
    }
}
