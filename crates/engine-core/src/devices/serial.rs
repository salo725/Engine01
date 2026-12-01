//! 16550A UART - the guest console (`console=ttyS0`).
//!
//! Output with host callbacks: every byte the guest writes to the
//! transmit register goes straight to the engine's log/UI. The
//! transmitter-holding-register-empty interrupt (THRI) is emulated
//! for real: the kernel's 8250 driver registers the port with an IRQ
//! (from the DSDT's PNP0501 device) and expects THRI to drive its
//! transmit drain; without it the 8250 core falls back to a timer
//! poll that trickles ~16 bytes per tick - a userspace write the
//! size of a resource dump then eats the whole boot.

use crate::consts::SERIAL_PORT;
use crate::devices::{IrqCtl, PioDevice};

/// LSR: data holding + transmitter holding + transmitter empty.
const LSR_IDLE: u8 = 0x20 | 0x40 | 0x80;

/// IER bit 1: transmitter holding register empty interrupt enable.
const IER_THRI: u8 = 0x2;

/// IIR: FIFOs enabled (0xC0) | interrupt ID 2 (THRE, 0x02) when pending.
const IIR_FIFO: u8 = 0xC0;
const IIR_THRI: u8 = 0x02;

/// A host-side sink for guest serial output.
pub type SerialSink = Box<dyn FnMut(u8) + Send>;

/// 16550A UART with output callback and THRI.
pub struct Serial {
    base: u16,
    sink: SerialSink,
    irq: IrqCtl,
    irq_line: u32,
    /// THRI condition pending (transmitter empty + not yet acknowledged).
    thri: bool,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scratch: u8,
    dll: u8,
    dlm: u8,
    pub bytes_out: u64,
}

impl Serial {
    /// New UART at `base` writing bytes to `sink`, asserting THRI on
    /// `irq_line`.
    pub fn new(base: u16, sink: SerialSink, irq: IrqCtl, irq_line: u32) -> Serial {
        Serial {
            base,
            sink,
            irq,
            irq_line,
            thri: false,
            ier: 0,
            lcr: 0,
            mcr: 0,
            scratch: 0,
            dll: 0x0C,
            dlm: 0,
            bytes_out: 0,
        }
    }

    /// The primary console UART on IRQ 4 (the legacy PC COM1 line).
    pub fn console(sink: SerialSink, irq: IrqCtl) -> Serial {
        Serial::new(SERIAL_PORT, sink, irq, 4)
    }

    /// New UART with a null interrupt line (unit tests).
    #[cfg(test)]
    fn polled(sink: SerialSink) -> Serial {
        Serial::new(SERIAL_PORT, sink, IrqCtl::null(), 4)
    }

    /// Drive the interrupt line from the THRI condition. The line is
    /// level-asserted while THRI is pending and enabled.
    fn update_irq(&mut self) {
        let level = self.thri && self.ier & IER_THRI != 0;
        self.irq.line(self.irq_line, level);
    }
}

impl PioDevice for Serial {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        let off = port.wrapping_sub(self.base);
        match off {
            0 if self.lcr & 0x80 != 0 => self.dll as u32,
            1 if self.lcr & 0x80 != 0 => self.dlm as u32,
            0 => 0, // RBR: no input
            1 => self.ier as u32,
            2 => {
                // reading the IIR acknowledges THRI (the only interrupt
                // this model raises); FIFOs always report enabled
                let iir = if self.thri {
                    IIR_FIFO | IIR_THRI
                } else {
                    IIR_FIFO | 0x01
                };
                self.thri = false;
                self.update_irq();
                iir as u32
            }
            3 => self.lcr as u32,
            4 => self.mcr as u32,
            5 => LSR_IDLE as u32,
            6 => 0xB0, // MSR: carrier/dsr/cts
            7 => self.scratch as u32,
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        let off = port.wrapping_sub(self.base);
        let v = value as u8;
        match off {
            0 if self.lcr & 0x80 != 0 => self.dll = v,
            1 if self.lcr & 0x80 != 0 => self.dlm = v,
            0 => {
                (self.sink)(v);
                self.bytes_out += 1;
                // Writing THR clears THRI, and this transmitter drains
                // instantly (LSR always reports empty), so the condition
                // re-arms right away - the drain continues at interrupt
                // speed while the guest keeps the line enabled.
                self.thri = true;
                self.update_irq();
            }
            1 => {
                // enabling THRI with an empty transmitter asserts it
                self.ier = v;
                self.thri = true;
                self.update_irq();
            }
            2 => { /* FCR: accept, no FIFO semantics needed */ }
            3 => self.lcr = v,
            4 => self.mcr = v,
            7 => self.scratch = v,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_write_reaches_sink() {
        let out = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let o2 = out.clone();
        let mut s = Serial::polled(Box::new(move |b| o2.lock().unwrap().push(b)));
        assert_eq!(s.pio_read(SERIAL_PORT + 5, 1), LSR_IDLE as u32);
        s.pio_write(SERIAL_PORT, 1, b'A' as u32);
        s.pio_write(SERIAL_PORT, 1, b'B' as u32);
        assert_eq!(&*out.lock().unwrap(), b"AB");
        assert_eq!(s.bytes_out, 2);
    }

    #[test]
    fn thri_drives_the_interrupt_line() {
        // record the line transitions the IrqCtl delivers
        use std::sync::{Arc, Mutex};
        let states: Arc<Mutex<Vec<(u32, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let st = states.clone();
        let irq = IrqCtl::new(Arc::new(move |line, level| {
            st.lock().unwrap().push((line, level));
        }));
        let mut s = Serial::polled(Box::new(|_| {}));
        s.irq = irq;
        assert_eq!(s.irq_line, 4);

        // idle: no interrupt pending
        assert_eq!(s.pio_read(SERIAL_PORT + 2, 1), (IIR_FIFO | 0x01) as u32);
        // enable THRI with an (always) empty transmitter -> asserted
        s.pio_write(SERIAL_PORT + 1, 1, IER_THRI as u32);
        assert_eq!(s.pio_read(SERIAL_PORT + 2, 1), (IIR_FIFO | IIR_THRI) as u32);
        // reading the IIR acknowledged it -> line deasserted
        // a THR write re-arms the condition -> asserted again
        s.pio_write(SERIAL_PORT, 1, b'x' as u32);
        assert_eq!(s.pio_read(SERIAL_PORT + 2, 1), (IIR_FIFO | IIR_THRI) as u32);
        // with THRI masked the line must stay low even when pending
        s.pio_write(SERIAL_PORT + 1, 1, 0);
        let v = states.lock().unwrap().clone();
        assert!(v.contains(&(4, true)), "no assert seen: {v:?}");
        assert!(v.contains(&(4, false)), "no deassert seen: {v:?}");
        let last = *v.last().unwrap();
        assert_eq!(last, (4, false), "line stays low while masked: {v:?}");
    }
}
