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
    ToMouse,
    /// 0xD3: the next data byte loops back to the AUX output. The Linux
    /// driver's aux-port check writes 0x5A and expects exactly that byte
    /// back - routed to the mouse device instead, the ACK reply fails the
    /// check and the driver registers no AUX port at all (run 46722769024:
    /// "serio: i8042 KBD port" but no AUX line, no ImExPS/2 device).
    AuxLoop,
    /// 0xD2: the next data byte loops back to the KBD output.
    KbdLoop,
    /// 0xF3 SETRATE parameter: the rate byte follows on the data port.
    MouseRate,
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
    /// Button/wheel bits carried by the last SENT packet. Real mice
    /// emit a packet on every state CHANGE: the release packet (all
    /// bits clear, no motion) is all-zero but must still go out, or
    /// the guest never sees the release and the tap never completes
    /// (discovery run 46790310916: the click on the Gallery icon
    /// changed nothing on screen).
    mouse_last_buttons: u8,
    /// The mouse device ID reported to F2 GETID. 0x00 = plain PS/2
    /// mouse; 0x03 = IntelliMouse, the 4-byte wheel packets we emit.
    mouse_id: u8,
    /// The last three SETRATE values (the IntelliMouse magic
    /// 200,100,80 switches the ID to 0x03; anything else reverts to a
    /// plain mouse).
    rate_history: [u8; 3],
    /// The current sample rate (reported by E9 GETSTATUS).
    mouse_rate: u8,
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
            mouse_last_buttons: 0,
            mouse_id: 0x00,
            rate_history: [0; 3],
            mouse_rate: 100,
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
        // Skip only when NOTHING changed since the last sent packet. The
        // previous all-zero check swallowed the button-release packet
        // (no motion, all bits clear): the guest saw the press but
        // never the release, the tap never completed and no click
        // ever reached an app (discovery run 46790310916 - the Gallery
        // click left the screen pixel-identical). Real mice emit a
        // packet on every state change, button-only included.
        if self.mouse_dx == 0
            && self.mouse_dy == 0
            && (self.mouse_buttons & 0x1f) == self.mouse_last_buttons
        {
            return;
        }
        let (dx, dy) = (self.mouse_dx, self.mouse_dy);
        let btn = self.mouse_buttons & 0x07;
        // The host-facing API is screen-convention (+y = down, like every
        // GUI). The PS/2 protocol is the opposite: positive packet-Y is
        // UP, and the psmouse driver reports REL_Y = -packet[2] to give
        // the kernel screen-convention motion. Feeding dy through
        // unconverted inverted the guest axis - measured in the green
        // run 46777267557: a host move (180,120) arrived as
        // REL_X=+127, REL_Y=-120 (0xffffff88). Convert here so the
        // packet carries -dy and the 0x20 sign bit marks packet-Y
        // negative = host down.
        let mut pkt = [0u8; 4];
        pkt[0] = 0x08
            | if dx < 0 { 0x10 } else { 0 }
            | if dy > 0 { 0x20 } else { 0 }
            | if btn & 1 != 0 { 0x01 } else { 0 }
            | if btn & 2 != 0 { 0x02 } else { 0 }
            | if btn & 4 != 0 { 0x04 } else { 0 };
        pkt[1] = dx as i8 as u8;
        pkt[2] = (-dy) as i8 as u8;
        pkt[3] = match self.mouse_buttons & 0x18 {
            0x08 => 1,
            0x10 => 0xFF,
            _ => 0,
        };
        self.mouse_queue.push(&pkt);
        self.mouse_last_buttons = self.mouse_buttons & 0x1f;
        self.mouse_dx = 0;
        self.mouse_dy = 0;
        self.update_irq();
    }

    fn update_irq(&mut self) {
        // The guest's IO-APIC routes both i8042 lines EDGE-triggered
        // ("1: ... IO-APIC 1-edge i8042", "12: ... 12-edge"), like real
        // hardware. A level that merely stays high starves every byte
        // after the first: no rising edge, no interrupt, the byte sits
        // in the queue forever (run 46768828658's trace: six GETID
        // replies queued 12 bytes but only 9 IRQ 12s fired total; the
        // ID byte after each ACK never arrived, so every ps2_command
        // timed out, psmouse never sent its F5, and atkbd fell through
        // to the AUX port). Real controllers pulse the line per byte
        // in the output buffer, so drop the line before re-raising it
        // whenever a byte is (still) pending - each queued byte then
        // gets its own rising edge, and emptying the queue lowers it.
        let kbd = self.kbd_queue.has_data() && self.config & 0x01 != 0;
        let mse = self.mouse_queue.has_data() && self.config & 0x02 != 0;
        for (gsi, level) in [(IRQ_KEYBOARD, kbd), (IRQ_MOUSE, mse)] {
            if level {
                self.irq.line(gsi, false);
            }
            self.irq.line(gsi, level);
        }
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.kbd_queue.push(bytes);
        self.update_irq();
    }

    /// Aux/mouse-device reply: goes to the MOUSE queue so the status
    /// register reports OBF + AUX and the i8042 driver's interrupt handler
    /// routes the byte to the aux serio port (psmouse). The same byte in the
    /// keyboard queue is delivered to the keyboard driver instead and
    /// psmouse times out on every command.
    fn reply_aux(&mut self, bytes: &[u8]) {
        self.mouse_queue.push(bytes);
        self.update_irq();
    }

    /// Reply to a mouse-device command with a byte-level trace (gated by
    /// ENGINE01_DEBUG_PS2) - the same pattern that cracked the boot bugs:
    /// the silent psmouse connect failures leave no guest-side evidence
    /// (no dynamic debug in this kernel), so the engine prints the exact
    /// guest <-> mouse dialogue.
    fn mouse_reply(&mut self, cmd: u8, reply: &[u8]) {
        if std::env::var_os("ENGINE01_DEBUG_PS2").is_some() {
            let hex = reply
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("i8042: mouse {cmd:02x} -> {hex}");
        }
        self.reply_aux(reply);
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
                0x20 => {
                    // Read controller command byte (CTR): THE make-or-break
                    // command for Linux. i8042_controller_init() self-tests
                    // (0xAA -> 0x55) and then reads the CTR; with no reply it
                    // times out, logs "Can't read CTR while initializing
                    // i8042" and aborts the whole probe with -EIO - exactly
                    // why the guest had no PS/2 keyboard or mouse input
                    // devices at all (run 46714708128 dmesg: the built-in
                    // i8042 driver probed our ports and gave up).
                    self.reply(&[self.config]);
                }
                0x60 => self.pending = PendingCmd::WriteConfig,
                0xD1 => self.pending = PendingCmd::WriteOutPort,
                0xD2 => self.pending = PendingCmd::KbdLoop, // kbd loopback echo
                0xD3 => self.pending = PendingCmd::AuxLoop, // aux loopback echo
                0xD4 => {
                    // Every mouse-device byte arrives as its own (0xD4,
                    // byte) pair - the kernel's i8042_aux_write wraps each
                    // serio byte in a fresh command. The SETRATE phase must
                    // survive the wrapper of its parameter byte.
                    if self.pending != PendingCmd::MouseRate {
                        self.pending = PendingCmd::ToMouse;
                    }
                }
                // Port enable/disable commands operate on the controller
                // command byte (CTR): A7/A8 set/clear AUXDIS (bit 5, 0x20),
                // AD/AE set/clear KBDDIS (bit 4, 0x10), and the CTR
                // read-back must reflect the change - Linux's
                // i8042_toggle_aux() (called from i8042_check_aux) sends
                // A8 and polls the CTR up to 100 times expecting the bit
                // to clear; with the bit never changing in the read-back
                // it returns -1 SILENTLY, check_aux fails, and no AUX port
                // is ever created (runs 46725257638, 46728057981: KBD port
                // only, no aux line, no error message). The internal
                // enabled flags additionally gate host-side packets.
                0xA7 => {
                    self.config |= 0x20; // disable aux interface (AUXDIS)
                    self.mouse_enabled = false;
                }
                0xA8 => {
                    self.config &= !0x20; // enable aux interface
                    self.mouse_enabled = true;
                }
                0xA9 => self.reply(&[0x00]), // aux interface test ok
                0xAA => self.reply(&[0x55]), // self-test passed
                0xAB => self.reply(&[0x00]), // kbd interface test ok
                0xAD => {
                    self.config |= 0x10; // disable kbd interface (KBDDIS)
                    self.kbd_enabled = false;
                }
                0xAE => {
                    self.config &= !0x10; // enable kbd interface
                    self.kbd_enabled = true;
                }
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
                PendingCmd::KbdLoop => {
                    self.pending = PendingCmd::None;
                    self.reply(&[v]); // loopback: echo to the kbd output
                }
                PendingCmd::AuxLoop => {
                    self.pending = PendingCmd::None;
                    self.reply_aux(&[v]); // loopback: echo to the AUX output
                }
                PendingCmd::ToMouse => {
                    // Consume the wrapper: without this reset every later
                    // data-port byte stays routed to the mouse, and the
                    // keyboard's own commands (atkbd writes them to the
                    // data port unwrapped) get swallowed as mouse
                    // commands - atkbd's SETLEDS/GETID then starve.
                    // The SETRATE branch re-arms MouseRate below.
                    self.pending = PendingCmd::None;
                    // Mouse-device commands (0xD4 passthrough): every reply
                    // comes back through the AUX port so psmouse sees it
                    // (see reply_aux). The device emulates the real
                    // IntelliMouse ID negotiation: F2 reports a plain
                    // 0x00 mouse until the SETRATE magic 200,100,80 (or
                    // 200,200,80) switches it to 0x03, the 4-byte wheel
                    // packets flush_mouse() emits. A fixed 0x03 answer is
                    // a trap (run 46761842789): the kernel's probe
                    // cascade runs focaltech_detect FIRST and it treats
                    // ID 0x03 as a touchpad, then its init starves on the
                    // 3-byte GETINFO (E9) reply we never send, restricts
                    // the whole detection to bare 3-byte PS/2 - which
                    // mismatches our 4-byte packets - and every probe
                    // with a multi-byte reply (E9 GETSTATUS, the
                    // synaptics/alps queries) burns a 500 ms timeout.
                    match v {
                        0xF2 => {
                            // GETID: ACK + current device ID
                            self.mouse_reply(v, &[0xFA, self.mouse_id]);
                        }
                        0xF3 => {
                            // SETRATE: ACK the command byte itself (the
                            // kernel's ps2_do_sendbyte waits for it),
                            // then the rate byte follows
                            self.mouse_reply(v, &[0xFA]);
                            self.pending = PendingCmd::MouseRate;
                        }
                        0xE9 => {
                            // GETSTATUS: ACK + status + resolution + rate
                            self.mouse_reply(v, &[0xFA, 0x00, 0x02, self.mouse_rate]);
                        }
                        0xFF => {
                            // RESET: ACK + BAT passed + plain-mouse ID;
                            // the magic rate history resets too
                            self.mouse_id = 0x00;
                            self.rate_history = [0; 3];
                            self.mouse_rate = 100;
                            self.mouse_reply(v, &[0xFA, 0xAA, 0x00]);
                        }
                        0xF6 => {
                            // SETDEFAULTS: back to a plain mouse
                            self.mouse_id = 0x00;
                            self.rate_history = [0; 3];
                            self.mouse_rate = 100;
                            self.mouse_reply(v, &[0xFA]);
                        }
                        _ => {
                            self.mouse_reply(v, &[0xFA]);
                        }
                    }
                }
                PendingCmd::MouseRate => {
                    self.pending = PendingCmd::None;
                    // The IntelliMouse magic: the last three rates
                    // 200,100,80 (intellimouse_detect) or 200,200,80
                    // (im_explorer_detect) promote the ID to 0x03; any
                    // other sequence reverts to a plain 0x00 mouse.
                    self.rate_history = [self.rate_history[1], self.rate_history[2], v];
                    self.mouse_rate = v;
                    let [a, b, c] = self.rate_history;
                    self.mouse_id = if a == 200 && b >= 100 && c == 80 {
                        0x03
                    } else {
                        0x00
                    };
                    self.mouse_reply(0xF3, &[0xFA]);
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
    use std::sync::{Arc, Mutex as StdMutex};

    fn make() -> I8042 {
        I8042::new(IrqCtl::null())
    }

    /// An IrqCtl that records every (gsi, level) transition it sees, so
    /// tests can assert the exact edges the guest's edge-triggered
    /// IO-APIC would latch.
    #[derive(Clone, Default)]
    struct IrqRecorder(Arc<StdMutex<Vec<(u32, bool)>>>);

    #[test]
    fn button_release_emits_its_packet() {
        // The all-zero flush guard used to swallow the release packet:
        // the guest saw the press but never the release, so no tap ever
        // completed and no click reached an app (discovery run
        // 46790310916 - the Gallery-icon click changed nothing).
        let mut k = make();
        fn pop(k: &mut I8042) -> Vec<u8> {
            let mut v = Vec::new();
            while k.mouse_queue.has_data() {
                v.push(k.mouse_queue.pop().unwrap_or(0));
            }
            v
        }
        // press: one packet, left button bit set
        k.mouse_event(0, 0, 1);
        assert_eq!(pop(&mut k), vec![0x09, 0, 0, 0]);
        // release: the all-zero state change MUST still emit a packet
        k.mouse_event(0, 0, 0);
        assert_eq!(pop(&mut k), vec![0x08, 0, 0, 0]);
        // nothing changed: no packet
        k.mouse_event(0, 0, 0);
        assert!(pop(&mut k).is_empty());
        // wheel up rides the button byte for one packet, then resets
        k.mouse_event(0, 0, 0x08);
        assert_eq!(pop(&mut k), vec![0x08, 0, 0, 1]);
        k.mouse_event(0, 0, 0);
        assert_eq!(pop(&mut k), vec![0x08, 0, 0, 0]);
    }

    #[test]
    fn mouse_packet_y_axis_matches_screen_convention() {
        // psmouse reports REL_Y = -packet[2] (PS/2 positive Y is UP),
        // and the host-facing API is screen convention (+y = down) -
        // so the packet must carry -dy. Before this fix the green run
        // 46777267557 measured a host move (180,120) arriving as
        // REL_Y = -120: the guest Y axis was inverted.
        let mut k = make();
        fn pop(k: &mut I8042) -> Vec<u8> {
            let mut v = Vec::new();
            while k.mouse_queue.has_data() {
                v.push(k.mouse_queue.pop().unwrap_or(0));
            }
            v
        }
        // down-right: packet-Y is negative (sign bit 0x20), -dy byte
        k.mouse_event(10, 20, 0);
        assert_eq!(pop(&mut k), vec![0x08 | 0x20, 10, 0xEC, 0]);
        // up: packet-Y positive, no sign bit
        k.mouse_event(0, -20, 0);
        assert_eq!(pop(&mut k), vec![0x08, 0, 0x14, 0]);
        // left: X keeps its own sign bit (0x10), Y zero
        k.mouse_event(-10, 0, 0);
        assert_eq!(pop(&mut k), vec![0x08 | 0x10, 0xF6, 0, 0]);
    }

    impl IrqRecorder {
        fn ctl(&self) -> IrqCtl {
            let log = self.0.clone();
            IrqCtl::new(Arc::new(move |gsi, level| {
                log.lock().unwrap().push((gsi, level));
            }))
        }

        /// Rising edges seen on `gsi` (the transitions the APIC turns
        /// into interrupts).
        fn rising(&self, gsi: u32) -> usize {
            self.0
                .lock()
                .unwrap()
                .iter()
                .filter(|(g, level)| *g == gsi && *level)
                .count()
        }
    }

    #[test]
    fn every_queued_byte_gets_its_own_irq_edge() {
        // The guest's IO-APIC is edge-triggered: a second byte queued
        // while the line is already high must re-pulse the line, or the
        // byte starves (run 46768828658: GETID replies lost their ID
        // bytes and every ps2_command timed out).
        let rec = IrqRecorder::default();
        let mut k = I8042::new(rec.ctl());
        // enable both CTR interrupt bits like the guest's i8042 driver
        k.pio_write(PS2_CMD_PORT, 1, 0x20); // read CTR -> reply queued
        let ctr = k.pio_read(PS2_DATA_PORT, 1) as u8;
        k.pio_write(PS2_CMD_PORT, 1, 0x60); // write CTR
        k.pio_write(PS2_DATA_PORT, 1, (ctr | 0x03) as u32);

        // a 2-byte reply: the reply push fires an edge for the ACK, and
        // consuming the ACK re-pulses the line for the still-pending ID
        // byte - 2 bytes, 2 edges, exactly what the edge-triggered
        // IO-APIC needs to deliver both
        assert_eq!(rec.rising(IRQ_MOUSE), 0);
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xF2); // GETID -> [FA, id]
        assert_eq!(rec.rising(IRQ_MOUSE), 1); // edge for the ACK
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        assert_eq!(rec.rising(IRQ_MOUSE), 2); // re-pulse for the ID byte
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x00);
        // queue drained - no further edges
        assert!(!k.mouse_queue.has_data());
        assert_eq!(rec.rising(IRQ_MOUSE), 2);

        // same story for the keyboard: a 3-byte ID reply is 3 edges
        k.pio_write(PS2_DATA_PORT, 1, 0xF2); // kbd GETID -> [FA, AB, 41]
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xAB);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x41);
        assert_eq!(rec.rising(IRQ_KEYBOARD), 3);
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
        // button 0x01 rides byte0; the packet carries -dy (screen
        // convention -> PS/2 convention; see flush_mouse)
        k.mouse_event(3, -2, 0x01);
        let a = k.mouse_queue.pop().unwrap();
        assert_eq!(a & 0x01, 0x01); // left button
        assert_eq!(a & 0x20, 0); // -dy = up = packet-Y positive = no sign bit
        assert_eq!(k.mouse_queue.pop().unwrap(), 3);
        let c = k.mouse_queue.pop().unwrap();
        assert_eq!(c, 2i8 as u8); // -dy = +2
        let _ = k.mouse_queue.pop(); // wheel byte
    }

    #[test]
    fn self_test_replies_55() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xAA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x55);
    }

    #[test]
    fn read_ctr_returns_the_command_byte() {
        // the missing 0x20 reply is what aborted the guest's whole i8042
        // probe: "Can't read CTR while initializing i8042", error -5
        let mut k = make();
        k.config = 0x43;
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x43);
    }

    #[test]
    fn write_ctr_roundtrips() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0x60);
        k.pio_write(PS2_DATA_PORT, 1, 0x43);
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x43);
    }

    #[test]
    fn aux_identify_replies_on_the_aux_port() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xF2);
        // The ACK + ID must surface with OBF + AUX set so the i8042 driver
        // routes them to the aux serio port (psmouse), not the keyboard.
        // A plain (freshly reset) mouse reports ID 0x00 - reporting 0x03
        // unconditionally made the kernel's focaltech probe (which runs
        // first in the detection cascade and matches ID 0x03) hijack and
        // then starve the whole detection (run 46761842789).
        assert_eq!(k.pio_read(PS2_CMD_PORT, 1) & 0x21, 0x21);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x00);
    }

    #[test]
    fn intellimouse_magic_promotes_the_id() {
        // intellimouse_detect: SETRATE 200, 100, 80, then GETID -> 0x03
        // (IntelliMouse, the 4-byte wheel packets we emit)
        let mut k = make();
        for rate in [200u8, 100, 80] {
            k.pio_write(PS2_CMD_PORT, 1, 0xD4);
            k.pio_write(PS2_DATA_PORT, 1, 0xF3);
            // the F3 command byte itself gets an ACK (ps2_do_sendbyte
            // waits for it), then the rate parameter gets one too
            assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
            k.pio_write(PS2_CMD_PORT, 1, 0xD4);
            k.pio_write(PS2_DATA_PORT, 1, rate as u32);
            assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        }
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xF2);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x03);
        // a different rate sequence reverts to a plain mouse
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xF3);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 60);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xF2);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xFA);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x00);
    }

    #[test]
    fn aux_getstatus_replies_with_three_bytes() {
        // E9 GETSTATUS: ACK + status + resolution + rate. An ACK-only
        // reply starves every multi-byte query (logips2pp, the focaltech
        // init) into a 500 ms timeout each.
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xD4);
        k.pio_write(PS2_DATA_PORT, 1, 0xE9);
        for want in [0xFA, 0x00, 0x02, 100] {
            assert_eq!(k.pio_read(PS2_DATA_PORT, 1), want);
        }
    }

    #[test]
    fn aux_disable_then_enable_gates_packets() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xA7);
        k.mouse_event(5, 5, 0x01);
        assert!(!k.mouse_queue.has_data());
        k.pio_write(PS2_CMD_PORT, 1, 0xA8);
        k.mouse_event(5, 5, 0x01);
        assert!(k.mouse_queue.has_data());
    }

    #[test]
    fn aux_loopback_echoes_the_byte_to_the_aux_port() {
        // the driver's aux-port check: write 0x5A via 0xD3, expect the same
        // byte back with OBF + AUX (an ACK instead of the echo is why no
        // AUX port registered in run 46722769024)
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xD3);
        k.pio_write(PS2_DATA_PORT, 1, 0x5a);
        assert_eq!(k.pio_read(PS2_CMD_PORT, 1) & 0x21, 0x21);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x5a);
    }

    #[test]
    fn port_enable_disable_commands_flip_the_ctr_bits() {
        // i8042_toggle_aux (from i8042_check_aux): send 0xA7, read the CTR,
        // expect AUXDIS (0x20) set; then 0xA8 and expect it clear. The
        // read-back never changing is what silently killed the whole AUX
        // port on the guest (runs 46725257638, 46728057981).
        let mut k = make();
        // start from the driver's init CTR: clocks enabled, IRQs off
        k.config = 0x44;
        k.pio_write(PS2_CMD_PORT, 1, 0xA7);
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x64); // AUXDIS set
        k.pio_write(PS2_CMD_PORT, 1, 0xA8);
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x44); // AUXDIS clear
        k.pio_write(PS2_CMD_PORT, 1, 0xAD);
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x54); // KBDDIS set
        k.pio_write(PS2_CMD_PORT, 1, 0xAE);
        k.pio_write(PS2_CMD_PORT, 1, 0x20);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0x44); // KBDDIS clear
    }

    #[test]
    fn kbd_loopback_echoes_the_byte_to_the_kbd_port() {
        let mut k = make();
        k.pio_write(PS2_CMD_PORT, 1, 0xD2);
        k.pio_write(PS2_DATA_PORT, 1, 0xa7);
        // kbd data: OBF set, no AUX flag
        assert_eq!(k.pio_read(PS2_CMD_PORT, 1) & 0x21, 0x01);
        assert_eq!(k.pio_read(PS2_DATA_PORT, 1), 0xa7);
    }
}
