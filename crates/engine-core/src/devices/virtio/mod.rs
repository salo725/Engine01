//! Legacy virtio PCI transport (virtio 0.9.5, QEMU-compatible).
//!
//! Kernel drivers use `virtio_pci_legacy` for device IDs 0x1000-0x103F with
//! the virtio device ID in the PCI subsystem ID. Ring walking happens
//! directly in the shared guest RAM buffer: no copies, no per-descriptor
//! allocations, one lock acquisition per notify.

pub mod blk;
pub mod net;

use crate::devices::pci::{PciBar, PciFunction};
use crate::devices::{IrqCtl, PioDevice};
use crate::guestmem::GuestMemory;
use std::sync::Arc;

// BAR0 register offsets (legacy virtio-pci)
const HOST_FEATURES: u16 = 0x00; // r, u32
const GUEST_FEATURES: u16 = 0x04; // w, u32
const QUEUE_PFN: u16 = 0x08; // rw, u32
const QUEUE_NUM: u16 = 0x0C; // r, u16
const QUEUE_SEL: u16 = 0x0E; // w, u16
const QUEUE_NOTIFY: u16 = 0x10; // w, u16
const STATUS: u16 = 0x12; // rw, u8
const ISR: u16 = 0x13; // r, u8 (read-to-clear)
const CONFIG: u16 = 0x14; // device-specific config

// virtio device IDs
pub const VIRTIO_ID_NET: u16 = 1;
pub const VIRTIO_ID_BLOCK: u16 = 2;

// status bits
const STATUS_DRIVER_OK: u8 = 4;

// ISR bits
const ISR_QUEUE: u8 = 1;
const ISR_CONFIG: u8 = 2;

// vring descriptor flags
pub const VRING_DESC_F_NEXT: u16 = 1;
pub const VRING_DESC_F_WRITE: u16 = 2;

// feature bits used by the backends
pub const VIRTIO_F_BAD_FEATURE: u32 = 30;

/// A scatter-gather element handed to a backend.
#[derive(Debug, Clone, Copy)]
pub struct Desc {
    pub addr: u64,
    pub len: u32,
    pub write: bool,
}

/// Maximum descriptors per chain we pass to backends.
const MAX_CHAIN: usize = 32;

crate::pod_struct!(VringDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
});

crate::pod_struct!(UsedElem { id: u32, len: u32 });

/// Device-specific virtio backend behind the PCI transport.
pub trait VirtioBackend: Send {
    /// virtio device ID (1 = net, 2 = block).
    fn device_id(&self) -> u16;
    /// PCI class code.
    fn class_code(&self) -> u8;
    /// Host feature bits.
    fn host_features(&self) -> u32;
    /// Number of virtqueues.
    fn queue_count(&self) -> usize;
    /// Size of virtqueue `q` (power of two).
    fn queue_size(&self, q: usize) -> u16;
    /// Read one byte of device config at `off`.
    fn config_read(&self, off: u16) -> u8;
    /// Write one byte of device config.
    fn config_write(&mut self, off: u16, value: u8);
    /// Handle one available chain; return bytes written to guest-writable
    /// descriptors (0 = consumed, nothing written).
    fn handle_chain(&mut self, q: usize, descs: &[Desc], mem: &GuestMemory) -> u32;
    /// Whether virtqueue `q` is an RX queue (guest posts receive buffers).
    fn rx_queue(&self, _q: usize) -> bool {
        false
    }
    /// Pop one pending inbound frame for an RX queue (if any).
    fn pop_rx(&mut self) -> Option<Vec<u8>> {
        None
    }
    /// Deliver one inbound frame into a posted RX buffer chain; return the
    /// total byte count for the used-ring entry.
    fn deliver_rx(&mut self, q: usize, descs: &[Desc], frame: &[u8], mem: &GuestMemory) -> u32 {
        let _ = (q, descs, frame, mem);
        0
    }
    /// The guest reset the device.
    fn on_reset(&mut self);
    /// Features negotiated by the guest.
    fn on_guest_features(&mut self, _features: u32) {}
}

/// Legacy virtio PCI function: register file + ring walking + IRQ.
pub struct VirtioPci {
    backend: Box<dyn VirtioBackend>,
    mem: Arc<GuestMemory>,
    irq: IrqCtl,
    irq_line: u32,
    host_features: u32,
    guest_features: u32,
    status: u8,
    isr: u8,
    queue_sel: u16,
    queues: Vec<u32>, // queue PFNs
    last_avail: Vec<u16>,
    used_idx: Vec<u16>,
}

impl VirtioPci {
    /// Build the transport around `backend`.
    pub fn new(
        backend: Box<dyn VirtioBackend>,
        mem: Arc<GuestMemory>,
        irq: IrqCtl,
        irq_line: u32,
    ) -> VirtioPci {
        let n = backend.queue_count();
        VirtioPci {
            backend,
            mem,
            irq,
            irq_line,
            host_features: 0,
            guest_features: 0,
            status: 0,
            isr: 0,
            queue_sel: 0,
            queues: vec![0; n],
            last_avail: vec![0; n],
            used_idx: vec![0; n],
        }
    }
}

impl PioDevice for VirtioPci {
    fn pio_read(&mut self, port: u16, size: u8) -> u32 {
        match (port, size) {
            (p, 4) if p == HOST_FEATURES => self.host_features,
            (p, 2) if p == QUEUE_NUM => {
                let q = self.queue_sel as usize;
                if q < self.backend.queue_count() {
                    self.backend.queue_size(q) as u32
                } else {
                    0
                }
            }
            (p, 4) if p == QUEUE_PFN => {
                let q = self.queue_sel as usize;
                self.queues.get(q).copied().unwrap_or(0)
            }
            (p, 1) if p == STATUS => self.status as u32,
            (p, 1) if p == ISR => {
                let isr = self.isr as u32;
                if self.isr != 0 {
                    self.isr = 0;
                    self.irq.line(self.irq_line, false);
                }
                isr
            }
            (p, _) if p >= CONFIG => {
                let off = p - CONFIG;
                // Multi-byte config accesses arrive here as one
                // width-aware call (the kernel reads the block capacity
                // with 32-bit config reads); merge the bytes little-endian.
                let mut v = 0u32;
                for i in 0..size.min(4) {
                    v |= (self.backend.config_read(off + i as u16) as u32) << (8 * i);
                }
                v
            }
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, size: u8, value: u32) {
        match port {
            p if p == GUEST_FEATURES => {
                self.guest_features = value;
                self.backend.on_guest_features(value);
            }
            p if p == QUEUE_SEL => {
                self.queue_sel = (value & 0xFFFF) as u16;
            }
            p if p == QUEUE_PFN => {
                let q = self.queue_sel as usize;
                if q < self.queues.len() {
                    self.queues[q] = value;
                    if value == 0 {
                        self.last_avail[q] = 0;
                        self.used_idx[q] = 0;
                    }
                }
            }
            p if p == QUEUE_NOTIFY => {
                let q = (value & 0xFFFF) as usize;
                if q < self.queues.len() {
                    self.process_queue(q);
                    self.backend_on_tx(q);
                }
            }
            p if p == STATUS => {
                self.status = (value & 0xFF) as u8;
                if self.status == 0 {
                    self.backend.on_reset();
                    for i in 0..self.queues.len() {
                        self.queues[i] = 0;
                        self.last_avail[i] = 0;
                        self.used_idx[i] = 0;
                    }
                    self.guest_features = 0;
                }
            }
            p if p >= CONFIG => {
                let off = p - CONFIG;
                for i in 0..size.min(4) {
                    self.backend
                        .config_write(off + i as u16, ((value >> (8 * i)) & 0xFF) as u8);
                }
            }
            _ => {}
        }
        let _ = size;
    }
}

impl VirtioPci {
    fn backend_on_tx(&mut self, _q: usize) {
        // Backends that need post-TX work (net RX polling) override this
        // through the queue hook in `net`.
    }

    fn ring_layout(&self, q: usize) -> Option<(u64, u64, u64, u16)> {
        let pfn = *self.queues.get(q)?;
        if pfn == 0 {
            return None;
        }
        let size = self.backend.queue_size(q);
        let base = (pfn as u64) << 12;
        let avail = base + 16 * size as u64;
        let used = (avail + 4 + 2 * size as u64 + 0xFFF) & !0xFFF;
        Some((base, avail, used, size))
    }

    /// Walk the avail ring and hand each chain to the backend; publish used
    /// ring entries and raise the interrupt once per batch.
    pub fn process_queue(&mut self, q: usize) {
        if self.status & STATUS_DRIVER_OK == 0 {
            return;
        }
        let Some((base, avail, used, size)) = self.ring_layout(q) else {
            return;
        };
        let mem = self.mem.clone();
        let avail_idx: u16 = mem.read_obj(avail + 2).unwrap_or(0);
        let mut last = self.last_avail[q];
        let mut used_idx: u16 = self.used_idx[q];
        let mut processed: u32 = 0;

        if self.backend.rx_queue(q) {
            // RX queue: the avail ring holds posted receive buffers; consume
            // one per pending inbound frame.
            loop {
                if last == avail_idx {
                    break;
                }
                let Some(frame) = self.backend.pop_rx() else {
                    break;
                };
                let chain = self.read_chain(&mem, base, size, avail, last);
                last = last.wrapping_add(1);
                let Some((head, descs, n)) = chain else {
                    continue;
                };
                let written = self.backend.deliver_rx(q, &descs[..n], &frame, &mem);
                self.publish_used(&mem, used, size, used_idx, head, written);
                used_idx = used_idx.wrapping_add(1);
                let _ = mem.write_obj(used + 2, &used_idx);
                processed += 1;
            }
        } else {
            while last != avail_idx {
                let chain = self.read_chain(&mem, base, size, avail, last);
                last = last.wrapping_add(1);
                let Some((head, descs, n)) = chain else {
                    continue;
                };
                let written = self.backend.handle_chain(q, &descs[..n], &mem);
                self.publish_used(&mem, used, size, used_idx, head, written);
                used_idx = used_idx.wrapping_add(1);
                let _ = mem.write_obj(used + 2, &used_idx);
                processed += 1;
            }
        }

        self.last_avail[q] = last;
        self.used_idx[q] = used_idx;
        if processed > 0 {
            self.isr |= ISR_QUEUE;
            self.irq.line(self.irq_line, true);
        }
    }

    /// Read the head descriptor index and chain at avail position `pos`.
    fn read_chain(
        &self,
        mem: &Arc<GuestMemory>,
        base: u64,
        size: u16,
        avail: u64,
        pos: u16,
    ) -> Option<(u16, [Desc; MAX_CHAIN], usize)> {
        let ring_off = avail + 4 + 2 * (pos % size) as u64;
        let head: u16 = mem.read_obj(ring_off).unwrap_or(0);
        let mut descs = [Desc {
            addr: 0,
            len: 0,
            write: false,
        }; MAX_CHAIN];
        let mut chain_len = 0usize;
        let mut di = head as usize;
        for slot in descs.iter_mut() {
            let d: VringDesc = mem.read_obj(base + 16 * di as u64).unwrap_or(VringDesc {
                addr: 0,
                len: 0,
                flags: 0,
                next: 0,
            });
            *slot = Desc {
                addr: d.addr,
                len: d.len,
                write: d.flags & VRING_DESC_F_WRITE != 0,
            };
            chain_len += 1;
            if d.flags & VRING_DESC_F_NEXT == 0 || chain_len >= MAX_CHAIN {
                break;
            }
            di = d.next as usize;
        }
        Some((head, descs, chain_len))
    }

    /// Publish one used-ring entry.
    fn publish_used(
        &self,
        mem: &Arc<GuestMemory>,
        used: u64,
        size: u16,
        used_idx: u16,
        head: u16,
        written: u32,
    ) {
        let entry = UsedElem {
            id: head as u32,
            len: written,
        };
        let _ = mem.write_obj(used + 4 + 8 * (used_idx % size) as u64, &entry);
    }

    /// Signal a config change (net link status).
    pub fn config_interrupt(&mut self) {
        self.isr |= ISR_CONFIG;
        self.irq.line(self.irq_line, true);
    }

    /// The backend's guest-visible device ID.
    pub fn virtio_device_id(&self) -> u16 {
        self.backend.device_id()
    }
}

impl PciFunction for VirtioPci {
    fn vendor_id(&self) -> u16 {
        crate::consts::VIRTIO_PCI_VENDOR
    }
    fn device_id(&self) -> u16 {
        // QEMU-compatible legacy PCI device IDs: net=0x1000, blk=0x1001
        match self.backend.device_id() {
            VIRTIO_ID_NET => 0x1000,
            VIRTIO_ID_BLOCK => 0x1001,
            _ => 0x1000,
        }
    }
    fn class_code(&self) -> u8 {
        self.backend.class_code()
    }
    fn subsystem_vendor(&self) -> u16 {
        crate::consts::VIRTIO_SUBSYS_VENDOR
    }
    fn subsystem_id(&self) -> u16 {
        self.backend.device_id()
    }
    fn bars(&self) -> [PciBar; 6] {
        [
            PciBar::io(32, 0), // legacy register file incl. device config head
            PciBar::none(),
            PciBar::none(),
            PciBar::none(),
            PciBar::none(),
            PciBar::none(),
        ]
    }
    fn irq_line(&self) -> u32 {
        self.irq_line
    }
    fn irq_pin(&self) -> u8 {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::PioBus;
    use std::sync::Mutex;

    /// A loopback backend: writes the chain length into each writable
    /// descriptor's first byte, so ring plumbing can be verified.
    struct Echo {
        queue0: u16,
    }

    impl VirtioBackend for Echo {
        fn device_id(&self) -> u16 {
            2
        }
        fn class_code(&self) -> u8 {
            0xFF
        }
        fn host_features(&self) -> u32 {
            0
        }
        fn queue_count(&self) -> usize {
            1
        }
        fn queue_size(&self, _q: usize) -> u16 {
            8
        }
        fn config_read(&self, _off: u16) -> u8 {
            0
        }
        fn config_write(&mut self, _off: u16, _value: u8) {}
        fn handle_chain(&mut self, _q: usize, descs: &[Desc], mem: &GuestMemory) -> u32 {
            let mut n = 0u32;
            for d in descs.iter() {
                if d.write && d.len > 0 {
                    let _ = mem.write(d.addr, &[(descs.len() as u8) + n as u8; 1]);
                    n += 1;
                }
            }
            n
        }
        fn on_reset(&mut self) {}
    }

    fn build_ring(mem: &GuestMemory) -> (u64, u64, u64, u32) {
        // queue size 8 at PFN 0x1000 (base 0x1000_000)
        let base = 0x100_0000u64;
        let size = 8u16;
        let avail = base + 16 * size as u64;
        let used = (avail + 4 + 2 * size as u64 + 0xFFF) & !0xFFF;
        // one descriptor: write buffer at 0x2000_0000, len 16
        let desc = VringDesc {
            addr: 0x2000_0000,
            len: 16,
            flags: VRING_DESC_F_WRITE,
            next: 0,
        };
        mem.write_obj(base, &desc).unwrap();
        // avail: idx 1, ring[0] = 0
        mem.write_obj(avail, &0u16).unwrap();
        mem.write_obj(avail + 2, &1u16).unwrap();
        mem.write_obj(avail + 4, &0u16).unwrap();
        (base, avail, used, (base >> 12) as u32)
    }

    #[test]
    fn ring_walk_and_used_ring() {
        let mem = Arc::new(GuestMemory::new(1024).unwrap());
        let mut dev = VirtioPci::new(
            Box::new(Echo { queue0: 0 }),
            mem.clone(),
            IrqCtl::null(),
            11,
        );
        let (base, avail, used, pfn) = build_ring(&mem);
        let _ = (base, avail);

        // driver: select queue 0, set pfn
        dev.pio_write(QUEUE_SEL, 2, 0);
        dev.pio_write(QUEUE_PFN, 4, pfn);
        // status: driver ok
        dev.pio_write(
            STATUS, 1, 7, // ACK | DRIVER | DRIVER_OK
        );
        // notify
        dev.pio_write(QUEUE_NOTIFY, 2, 0);

        // used ring must have one entry
        let used_idx: u16 = mem.read_obj(used + 2).unwrap();
        assert_eq!(used_idx, 1);
        let entry: UsedElem = mem.read_obj(used + 4).unwrap();
        assert_eq!(entry.id, 0);
        assert_eq!(entry.len, 1);
        // the writable buffer got the echo byte
        let b = mem.read_obj::<u8>(0x2000_0000).unwrap();
        assert_eq!(b, 1);
        // ISR read clears
        assert_eq!(dev.pio_read(ISR, 1), ISR_QUEUE as u32);
        assert_eq!(dev.pio_read(ISR, 1), 0);
    }

    #[test]
    fn pci_function_ids() {
        let mem = Arc::new(GuestMemory::new(1024).unwrap());
        let dev = VirtioPci::new(Box::new(Echo { queue0: 0 }), mem, IrqCtl::null(), 11);
        let f: &dyn PciFunction = &dev;
        assert_eq!(f.vendor_id(), 0x1AF4);
        assert_eq!(f.device_id(), 0x1001);
        assert_eq!(f.subsystem_id(), 2);
    }

    #[test]
    fn dispatches_via_pio_bus() {
        let mem = Arc::new(GuestMemory::new(1024).unwrap());
        let mut dev = VirtioPci::new(
            Box::new(Echo { queue0: 0 }),
            mem.clone(),
            IrqCtl::null(),
            11,
        );
        let (base, avail, _used, pfn) = build_ring(&mem);
        let _ = (base, avail);
        dev.pio_write(QUEUE_SEL, 2, 0);
        dev.pio_write(QUEUE_PFN, 4, pfn);
        dev.pio_write(STATUS, 1, 7);

        let shared = Arc::new(Mutex::new(dev));
        let mut bus = PioBus::new();
        let bar_base = shared.lock().unwrap().bars()[0].default_base.unwrap() as u16;
        bus.register(shared.clone(), bar_base, bar_base + 31);
        bus.write(bar_base + QUEUE_PFN, 4, pfn);
        bus.write(bar_base + STATUS, 1, 7);
        bus.write(bar_base + QUEUE_NOTIFY, 2, 0);
        // host features read path
        assert_eq!(bus.read(bar_base + HOST_FEATURES, 4), 0);
    }
}
