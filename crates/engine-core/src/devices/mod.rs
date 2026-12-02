//! Device model: buses and device traits.
//!
//! Devices are `Arc<Mutex<...>>` shared between vCPU exit handlers; PIO/MMIO
//! dispatch does at most one lock acquisition per exit and no allocation.
//!
//! Interrupt lines are abstracted as [`IrqCtl`]: a cheap `Arc` around a
//! closure that raises/lowers a GSI on the hypervisor.

pub mod i8042;
pub mod pci;
pub mod pic;
pub mod pm;
pub mod rtc;
pub mod serial;
pub mod vbe;
pub mod virtio;

use std::sync::{Arc, Mutex};

/// A port-mapped I/O device.
pub trait PioDevice: Send {
    /// Read `size` (1/2/4) bytes at `port`; result is right-aligned.
    fn pio_read(&mut self, port: u16, size: u8) -> u32;
    /// Write `size` (1/2/4) bytes at `port`; `value` is right-aligned.
    fn pio_write(&mut self, port: u16, size: u8, value: u32);
}

/// A memory-mapped device.
pub trait MmioDevice: Send {
    /// Read `size` (1/2/4/8) bytes at `gpa`; result is right-aligned.
    fn mmio_read(&mut self, gpa: u64, size: u8) -> u64;
    /// Write `size` (1/2/4/8) bytes at `gpa`.
    fn mmio_write(&mut self, gpa: u64, size: u8, value: u64);
}

/// Shared device handle.
pub type Dev<T> = Arc<Mutex<T>>;

/// An interrupt-line controller bound to the hypervisor.
#[derive(Clone)]
pub struct IrqCtl(Arc<dyn Fn(u32, bool) + Send + Sync>);

impl IrqCtl {
    /// Create from a closure (typically the hypervisor's `set_irq_line`).
    pub fn new(f: Arc<dyn Fn(u32, bool) + Send + Sync>) -> IrqCtl {
        IrqCtl(f)
    }

    /// A controller that silently discards interrupts (tests).
    pub fn null() -> IrqCtl {
        IrqCtl(Arc::new(|_, _| {}))
    }

    /// Raise (`level=true`) or lower a GSI line.
    pub fn line(&self, gsi: u32, level: bool) {
        (self.0)(gsi, level);
    }
}

/// One fixed-range registration.
type PioEntry = (u16, u16, Arc<Mutex<dyn PioDevice>>);

/// Simple I/O port bus: fixed-range devices first, then catch-all devices
/// (the PCI bus, which ignores ports outside its BARs).
pub struct PioBus {
    fixed: Vec<PioEntry>,
    catch_all: Vec<Arc<Mutex<dyn PioDevice>>>,
}

impl PioBus {
    /// An empty bus.
    pub fn new() -> PioBus {
        PioBus {
            fixed: Vec::new(),
            catch_all: Vec::new(),
        }
    }

    /// Register a device owning `[first, last]` (inclusive).
    pub fn register(&mut self, dev: Arc<Mutex<dyn PioDevice>>, first: u16, last: u16) {
        self.fixed.push((first, last, dev));
    }

    /// Register a device that sees every port not owned by a fixed device
    /// (used by the PCI bus for BAR dispatch; it ignores unknown ports).
    pub fn register_catch_all(&mut self, dev: Arc<Mutex<dyn PioDevice>>) {
        self.catch_all.push(dev);
    }

    /// Dispatch a port read.
    pub fn read(&self, port: u16, size: u8) -> u32 {
        for (first, last, dev) in &self.fixed {
            if (*first..=*last).contains(&port) {
                return dev.lock().unwrap().pio_read(port, size);
            }
        }
        if let Some(dev) = self.catch_all.first() {
            return dev.lock().unwrap().pio_read(port, size);
        }
        0
    }

    /// Dispatch a port write.
    pub fn write(&self, port: u16, size: u8, value: u32) {
        for (first, last, dev) in &self.fixed {
            if (*first..=*last).contains(&port) {
                dev.lock().unwrap().pio_write(port, size, value);
                return;
            }
        }
        if let Some(dev) = self.catch_all.first() {
            dev.lock().unwrap().pio_write(port, size, value);
        }
    }
}

impl Default for PioBus {
    fn default() -> Self {
        PioBus::new()
    }
}

/// Shared byte queue with a high-water mark (keyboard/mouse buffers).
pub struct ByteQueue {
    q: std::collections::VecDeque<u8>,
    cap: usize,
}

impl ByteQueue {
    /// New queue with capacity `cap`.
    pub fn new(cap: usize) -> ByteQueue {
        ByteQueue {
            q: std::collections::VecDeque::new(),
            cap,
        }
    }

    /// Push bytes; silently drops beyond capacity.
    pub fn push(&mut self, bytes: &[u8]) {
        for b in bytes {
            if self.q.len() < self.cap {
                self.q.push_back(*b);
            }
        }
    }

    /// Pop one byte.
    pub fn pop(&mut self) -> Option<u8> {
        self.q.pop_front()
    }

    /// Whether the queue has data.
    pub fn has_data(&self) -> bool {
        !self.q.is_empty()
    }

    /// Number of queued bytes.
    pub fn len(&self) -> usize {
        self.q.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}
