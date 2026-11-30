//! 16550A UART - the guest console (`console=ttyS0`).
//!
//! Output-only with host callbacks: every byte the guest writes to the
//! transmit register goes straight to the engine's log/UI. No interrupts -
//! the kernel console driver polls. This costs zero VM exits per idle tick
//! and keeps boot logs visible end to end.

use crate::consts::SERIAL_PORT;
use crate::devices::PioDevice;

/// LSR: data holding + transmitter holding + transmitter empty.
const LSR_IDLE: u8 = 0x20 | 0x40 | 0x80;

/// A host-side sink for guest serial output.
pub type SerialSink = Box<dyn FnMut(u8) + Send>;

/// 16550A UART with output callback.
pub struct Serial {
    base: u16,
    sink: SerialSink,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scratch: u8,
    dll: u8,
    dlm: u8,
    pub bytes_out: u64,
}

impl Serial {
    /// New UART at `base` writing bytes to `sink`.
    pub fn new(base: u16, sink: SerialSink) -> Serial {
        Serial {
            base,
            sink,
            ier: 0,
            lcr: 0,
            mcr: 0,
            scratch: 0,
            dll: 0x0C,
            dlm: 0,
            bytes_out: 0,
        }
    }

    /// The primary console UART.
    pub fn console(sink: SerialSink) -> Serial {
        Serial::new(SERIAL_PORT, sink)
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
            2 => 0xC1, // IIR: no pending interrupt, FIFOs enabled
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
            }
            1 => self.ier = v,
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
        let mut s = Serial::console(Box::new(move |b| o2.lock().unwrap().push(b)));
        assert_eq!(s.pio_read(SERIAL_PORT + 5, 1), LSR_IDLE as u32);
        s.pio_write(SERIAL_PORT, 1, b'A' as u32);
        s.pio_write(SERIAL_PORT, 1, b'B' as u32);
        assert_eq!(&*out.lock().unwrap(), b"AB");
        assert_eq!(s.bytes_out, 2);
    }
}
