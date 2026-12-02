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
//!
//! The receive path is emulated symmetrically: [`Serial::rx_bytes`]
//! queues host input for the guest (RDAI on the same line, data-ready
//! in the LSR, bytes pop from the RBR in order).

use crate::consts::SERIAL_PORT;
use crate::devices::{IrqCtl, PioDevice};

/// LSR: data holding + transmitter holding + transmitter empty.
const LSR_IDLE: u8 = 0x20 | 0x40 | 0x80;
/// LSR bit 0: receiver data ready.
const LSR_DR: u8 = 0x01;

/// IER bit 0: received-data-available interrupt enable.
const IER_RDAI: u8 = 0x1;
/// IER bit 1: transmitter holding register empty interrupt enable.
const IER_THRI: u8 = 0x2;

/// IIR: FIFOs enabled (0xC0) | interrupt ID (RDAI 0x04 outranks THRI 0x02).
const IIR_FIFO: u8 = 0xC0;
const IIR_RDAI: u8 = 0x04;
const IIR_THRI: u8 = 0x02;

/// A host-side sink for guest serial output.
pub type SerialSink = Box<dyn FnMut(u8) + Send>;

/// 16550A UART with output callback, THRI and RX.
pub struct Serial {
    base: u16,
    sink: SerialSink,
    irq: IrqCtl,
    irq_line: u32,
    /// THRI condition pending (transmitter empty + not yet acknowledged).
    thri: bool,
    /// Host input waiting for the guest to read it out of the RBR.
    rx: std::collections::VecDeque<u8>,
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
            rx: std::collections::VecDeque::new(),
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

    /// Queue host input for the guest: the bytes surface from the RBR
    /// in order, with data-ready in the LSR and RDAI on the line.
    pub fn rx_bytes(&mut self, bytes: &[u8]) {
        self.rx.extend(bytes.iter().copied());
        self.update_irq();
    }

    /// Host input bytes the guest has not read yet.
    pub fn rx_pending(&self) -> usize {
        self.rx.len()
    }

    /// Drop the oldest `n` host input bytes (a caller bounding its own
    /// queue: stale events are worth less than the latest).
    pub fn rx_pop_oldest(&mut self, n: usize) {
        let n = n.min(self.rx.len());
        self.rx.drain(..n);
        self.update_irq();
    }

    /// Drive the interrupt line from the pending conditions. The line
    /// is level-asserted while either interrupt is pending and enabled
    /// (RDAI outranks THRI on the IIR, but either raises the line).
    fn update_irq(&mut self) {
        let rdai = !self.rx.is_empty() && self.ier & IER_RDAI != 0;
        let thri = self.thri && self.ier & IER_THRI != 0;
        self.irq.line(self.irq_line, rdai || thri);
    }
}

impl PioDevice for Serial {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        let off = port.wrapping_sub(self.base);
        match off {
            0 if self.lcr & 0x80 != 0 => self.dll as u32,
            1 if self.lcr & 0x80 != 0 => self.dlm as u32,
            0 => {
                // popping the RBR can deassert RDAI (last byte drained)
                let b = self.rx.pop_front().map(u32::from).unwrap_or(0);
                self.update_irq();
                b
            }
            1 => self.ier as u32,
            2 => {
                // Reading the IIR acknowledges THRI (RDAI is acknowledged
                // by reading the RBR instead); FIFOs always report enabled
                let iir = if !self.rx.is_empty() {
                    IIR_FIFO | IIR_RDAI
                } else if self.thri {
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
            5 => {
                // data ready while received bytes are still queued
                let lsr = if self.rx.is_empty() {
                    LSR_IDLE
                } else {
                    LSR_IDLE | LSR_DR
                };
                lsr as u32
            }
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

    #[test]
    fn rx_bytes_surface_from_the_rbr_with_rdai() {
        use std::sync::{Arc, Mutex};
        let states: Arc<Mutex<Vec<(u32, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let st = states.clone();
        let irq = IrqCtl::new(Arc::new(move |line, level| {
            st.lock().unwrap().push((line, level));
        }));
        let mut s = Serial::polled(Box::new(|_| {}));
        s.irq = irq;

        // enable RDAI, then queue host input: data ready in the LSR,
        // RDAI on the IIR (outranking THRI), the line asserted
        s.pio_write(SERIAL_PORT + 1, 1, IER_RDAI as u32);
        s.pio_write(SERIAL_PORT, 1, b'x' as u32); // THRI pending too
        s.rx_bytes(b"hi");
        assert_eq!(s.pio_read(SERIAL_PORT + 5, 1), (LSR_IDLE | LSR_DR) as u32);
        assert_eq!(s.pio_read(SERIAL_PORT + 2, 1), (IIR_FIFO | IIR_RDAI) as u32);
        assert_eq!(*states.lock().unwrap().last().unwrap(), (4, true));

        // the bytes pop in order; with the queue drained the line
        // deasserts and the LSR loses the data-ready bit
        assert_eq!(s.pio_read(SERIAL_PORT, 1), 'h' as u32);
        assert_eq!(s.pio_read(SERIAL_PORT, 1), 'i' as u32);
        assert_eq!(s.pio_read(SERIAL_PORT, 1), 0);
        assert_eq!(*states.lock().unwrap().last().unwrap(), (4, false));
        assert_eq!(s.pio_read(SERIAL_PORT + 5, 1), LSR_IDLE as u32);

        // with RDAI masked, queued input must keep the line low
        s.pio_write(SERIAL_PORT + 1, 1, 0);
        s.rx_bytes(b"!");
        assert_eq!(*states.lock().unwrap().last().unwrap(), (4, false));
    }
}
