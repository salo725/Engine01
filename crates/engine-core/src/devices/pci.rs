//! A tiny PCI root bus: 16-byte-aligned config space, BAR sizing protocol
//! and I/O-BAR port forwarding. All virtio devices hang off this bus as
//! legacy PCI functions (vendor 0x1AF4, QEMU-compatible IDs).

use crate::consts::{PCI_CONF_ADDR, PCI_CONF_DATA};
use crate::devices::PioDevice;
use std::sync::{Arc, Mutex};

/// PCI BAR kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKind {
    /// 16-port I/O region.
    Io,
    /// 32-bit MMIO region (informational; the VBE VRAM lives in RAM).
    Mem32,
}

/// A BAR's desired size and its pre-assigned default base.
#[derive(Debug, Clone, Copy)]
pub struct PciBar {
    pub kind: BarKind,
    pub size: u64,
    pub default_base: Option<u64>,
}

impl PciBar {
    /// An absent BAR.
    pub fn none() -> PciBar {
        PciBar {
            kind: BarKind::Io,
            size: 0,
            default_base: None,
        }
    }

    /// A `size`-byte I/O BAR at `base`.
    pub fn io(size: u64, base: u64) -> PciBar {
        PciBar {
            kind: BarKind::Io,
            size,
            default_base: Some(base),
        }
    }

    /// A 32-bit MMIO BAR at `base`.
    pub fn mem32(size: u64, base: u64) -> PciBar {
        PciBar {
            kind: BarKind::Mem32,
            size,
            default_base: Some(base),
        }
    }
}

/// A PCI function the bus knows how to describe.
pub trait PciFunction: PioDevice {
    /// PCI vendor ID.
    fn vendor_id(&self) -> u16;
    /// PCI device ID.
    fn device_id(&self) -> u16;
    /// PCI revision ID.
    fn revision_id(&self) -> u8 {
        0
    }
    /// PCI base class code.
    fn class_code(&self) -> u8;
    /// PCI subclass code.
    fn subclass_code(&self) -> u8 {
        0x80 // other
    }
    /// PCI programming interface.
    fn prog_if(&self) -> u8 {
        0
    }
    /// Subsystem vendor (virtio legacy: 0x1AF4).
    fn subsystem_vendor(&self) -> u16 {
        0
    }
    /// Subsystem ID (virtio legacy: the virtio device ID).
    fn subsystem_id(&self) -> u16 {
        0
    }
    /// The six BARs (index 0..5); sizes only matter for assigned ones.
    fn bars(&self) -> [PciBar; 6];
    /// Legacy interrupt line (GSI).
    fn irq_line(&self) -> u32;
    /// Interrupt pin A..D (0 = none).
    fn irq_pin(&self) -> u8 {
        1
    }
}

struct Slot {
    dev: Arc<Mutex<dyn PciFunction>>,
    config: [u8; 256],
    /// Sizing-in-progress flags per BAR.
    sizing: [bool; 6],
    /// BAR sizes (from registration).
    bars: [PciBar; 6],
    /// Command register shadow.
    command: u16,
}

/// The PCI host bridge at device 0. Real hardware always exposes a host
/// bridge here, and the kernel's CONF1 sanity check reads device 0's vendor
/// ID to decide whether config-space access works at all: an all-ones read
/// (absent device) makes it give up ("PCI: Fatal: No config space access
/// function found"), killing the whole bus - and with it every virtio
/// function - before a single device can probe.
struct HostBridge;

impl PioDevice for HostBridge {
    fn pio_read(&mut self, _port: u16, _size: u8) -> u32 {
        0
    }
    fn pio_write(&mut self, _port: u16, _size: u8, _value: u32) {}
}

impl PciFunction for HostBridge {
    fn vendor_id(&self) -> u16 {
        0x8086 // Intel
    }
    fn device_id(&self) -> u16 {
        0x1237 // i440FX-style host bridge
    }
    fn class_code(&self) -> u8 {
        0x06 // bridge
    }
    fn subclass_code(&self) -> u8 {
        0x00 // host bridge
    }
    fn bars(&self) -> [PciBar; 6] {
        [PciBar::none(); 6]
    }
    fn irq_line(&self) -> u32 {
        0
    }
    fn irq_pin(&self) -> u8 {
        0
    }
}

/// The PCI root bus. Implements [`PioDevice`] for config cycles
/// (0xCF8/0xCFC) and BAR I/O forwarding; register it as the catch-all on
/// the [`crate::devices::PioBus`].
pub struct PciBus {
    slots: Vec<Slot>,
    conf_addr: u32,
    next_io_base: u16,
}

impl PciBus {
    /// A bus with the host bridge occupying device 0 (as on real hardware).
    pub fn new() -> PciBus {
        let mut bus = PciBus {
            slots: Vec::new(),
            conf_addr: 0,
            next_io_base: 0xC000,
        };
        let host = bus.slot_from_function(Arc::new(Mutex::new(HostBridge)));
        bus.slots.push(host);
        bus
    }

    fn slot_from_function(&mut self, dev: Arc<Mutex<dyn PciFunction>>) -> Slot {
        let (
            vendor,
            device,
            rev,
            class,
            sub,
            prog,
            subsystem_vendor,
            subsystem_id,
            mut bars,
            irq_line,
            irq_pin,
        ) = {
            let d = dev.lock().unwrap();
            (
                d.vendor_id(),
                d.device_id(),
                d.revision_id(),
                d.class_code(),
                d.subclass_code(),
                d.prog_if(),
                d.subsystem_vendor(),
                d.subsystem_id(),
                d.bars(),
                d.irq_line(),
                d.irq_pin(),
            )
        };

        // Assign default I/O bases for BARs that need one.
        for b in bars.iter_mut() {
            if b.size > 0 {
                match (b.kind, b.default_base) {
                    (BarKind::Io, None) | (BarKind::Io, Some(0)) => {
                        let align = b.size.next_power_of_two() as u16;
                        self.next_io_base = (self.next_io_base + align - 1) & !(align - 1);
                        b.default_base = Some(self.next_io_base as u64);
                        self.next_io_base += align;
                    }
                    _ => {}
                }
            }
        }

        let mut config = [0u8; 256];
        config[0x00..0x02].copy_from_slice(&vendor.to_le_bytes());
        config[0x02..0x04].copy_from_slice(&device.to_le_bytes());
        // status (0x06..0x08): no capabilities list
        // command (0x04..0x06): I/O + memory decode off until the driver
        // enables it; the shadow in each Slot tracks writes
        config[0x08] = rev;
        config[0x09] = prog;
        config[0x0A] = sub;
        config[0x0B] = class;
        config[0x0E] = 0x00; // header type 0, single function
        for (i, b) in bars.iter().enumerate() {
            let off = 0x10 + i * 4;
            if b.size > 0 {
                if let Some(base) = b.default_base {
                    config[off..off + 4].copy_from_slice(
                        &((base as u32) | if b.kind == BarKind::Io { 1 } else { 0 }).to_le_bytes(),
                    );
                }
            }
        }
        config[0x2C..0x2E].copy_from_slice(&subsystem_vendor.to_le_bytes());
        config[0x2E..0x30].copy_from_slice(&subsystem_id.to_le_bytes());
        config[0x3C] = irq_line as u8;
        config[0x3D] = irq_pin;
        config[0x34] = 0x00; // no capabilities list
        config[0x3E..0x40].copy_from_slice(&[0, 0]);

        Slot {
            dev,
            config,
            sizing: [false; 6],
            bars,
            command: 0,
        }
    }

    /// Register a function; returns its (bus 0) device number.
    /// Device 0 is the host bridge; registered functions start at 1.
    pub fn register(&mut self, dev: Arc<Mutex<dyn PciFunction>>) -> u8 {
        let slot = self.slots.len() as u8;
        let s = self.slot_from_function(dev);
        self.slots.push(s);
        slot
    }

    /// Number of registered functions.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether the bus has no functions.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn slot_for_conf(&self) -> Option<usize> {
        if self.conf_addr & 0x8000_0000 == 0 {
            return None;
        }
        let dev = ((self.conf_addr >> 11) & 0x1F) as usize;
        let func = ((self.conf_addr >> 8) & 0x07) as usize;
        if func != 0 {
            return None; // multifunction: absent
        }
        Some(dev).filter(|d| *d < self.slots.len())
    }

    fn config_read(&mut self, offset: u8, size: u8) -> u32 {
        let Some(idx) = self.slot_for_conf() else {
            return 0xFFFF_FFFF; // absent device: all ones
        };
        let slot = &mut self.slots[idx];
        let off = offset as usize & !0x3;
        let bar = off.checked_sub(0x10).map(|b| b / 4).filter(|b| *b < 6);
        let mut word = [0u8; 4];
        for (i, b) in word.iter_mut().enumerate() {
            *b = slot.config[off + i];
        }
        if let Some(b) = bar {
            let sz = slot.bars[b].size;
            if sz > 0 && slot.sizing[b] {
                word = (if slot.bars[b].kind == BarKind::Io {
                    (!(sz as u32 - 1)) & !0x3
                } else {
                    !(sz as u32 - 1)
                })
                .to_le_bytes();
            }
        }
        let v = u32::from_le_bytes(word);
        match size {
            1 => v & 0xFF,
            2 => v & 0xFFFF,
            _ => v,
        }
    }

    fn config_write(&mut self, offset: u8, _size: u8, value: u32) {
        let Some(idx) = self.slot_for_conf() else {
            return;
        };
        let slot = &mut self.slots[idx];
        let off = offset as usize & !0x3;
        let val = value.to_le_bytes();
        match off {
            0x04 => {
                slot.command = u16::from_le_bytes([val[0], val[1]]);
                slot.config[0x04] = val[0];
                slot.config[0x05] = val[1];
            }
            0x0C => {
                // cache line size / latency timer
                slot.config[0x0C] = val[0];
                slot.config[0x0D] = val[1];
            }
            o if (0x10..0x28).contains(&o) => {
                let b = (o - 0x10) / 4;
                let sz = slot.bars[b].size;
                if sz == 0 {
                    return;
                }
                let base = if value == 0xFFFF_FFFF {
                    slot.sizing[b] = true;
                    return;
                } else {
                    slot.sizing[b] = false;
                    let mask = if slot.bars[b].kind == BarKind::Io {
                        !(sz as u32 - 1) & !0x3
                    } else {
                        !(sz as u32 - 1)
                    };
                    value & mask
                };
                let mut word = base.to_le_bytes();
                if slot.bars[b].kind == BarKind::Io {
                    word[0] |= 1; // I/O space indicator
                }
                slot.config[off..off + 4].copy_from_slice(&word);
            }
            0x3C => {
                slot.config[0x3C] = val[0]; // interrupt line
            }
            _ => {}
        }
    }

    fn io_forward_read(&self, port: u16, size: u8) -> u32 {
        for slot in &self.slots {
            if slot.command & 0x1 == 0 {
                continue; // I/O space disabled
            }
            for b in 0..6 {
                let bar = &slot.bars[b];
                if bar.kind != BarKind::Io || bar.size == 0 {
                    continue;
                }
                let base = {
                    let off = 0x10 + b * 4;
                    u32::from_le_bytes(slot.config[off..off + 4].try_into().unwrap_or([0; 4]))
                        & !0x3
                } as u16;
                let size16 = bar.size as u16;
                if port >= base && port < base.saturating_add(size16) {
                    let off = port - base;
                    let n = size.min(4) as u16;
                    // Devices behind a decoded BAR receive the ORIGINAL
                    // BAR-relative access in one call - register maps there
                    // are width-aware (a 32-bit host-features read, a
                    // 16-bit queue-size read), and splitting an access into
                    // single bytes serves every byte as a different
                    // register read, returning 0s. Only an access crossing
                    // the window edge is merged per byte.
                    if off + n <= size16 {
                        return slot.dev.lock().unwrap().pio_read(off, size);
                    }
                    let mut v = 0u32;
                    for i in 0..n {
                        if off + i < size16 {
                            let byte = slot.dev.lock().unwrap().pio_read(off + i, 1) as u8;
                            v |= (byte as u32) << (8 * i);
                        }
                    }
                    return v;
                }
            }
        }
        0
    }

    fn io_forward_write(&self, port: u16, size: u8, value: u32) {
        for slot in &self.slots {
            if slot.command & 0x1 == 0 {
                continue;
            }
            for b in 0..6 {
                let bar = &slot.bars[b];
                if bar.kind != BarKind::Io || bar.size == 0 {
                    continue;
                }
                let base = {
                    let off = 0x10 + b * 4;
                    u32::from_le_bytes(slot.config[off..off + 4].try_into().unwrap_or([0; 4]))
                        & !0x3
                } as u16;
                let size16 = bar.size as u16;
                if port >= base && port < base.saturating_add(size16) {
                    let off = port - base;
                    let n = size.min(4) as u16;
                    // The original access in one call, width preserved (see
                    // io_forward_read); per-byte only at the window edge.
                    if off + n <= size16 {
                        slot.dev.lock().unwrap().pio_write(off, size, value);
                        return;
                    }
                    for i in 0..n {
                        if off + i < size16 {
                            slot.dev.lock().unwrap().pio_write(
                                off + i,
                                1,
                                (value >> (8 * i)) & 0xFF,
                            );
                        }
                    }
                    return;
                }
            }
        }
    }
}

impl Default for PciBus {
    fn default() -> Self {
        PciBus::new()
    }
}

impl PioDevice for PciBus {
    fn pio_read(&mut self, port: u16, size: u8) -> u32 {
        if (PCI_CONF_ADDR..PCI_CONF_ADDR + 4).contains(&port) {
            // The kernel's CONF1 mechanism check is outl(0x80000000, 0xCF8)
            // followed by inl(0xCF8) == 0x80000000: the read must return the
            // FULL register for size-4 accesses. Masking to a single byte
            // made the readback come up as 0x00, the check fail on every
            // host, and the kernel declare "PCI: Fatal: No config space
            // access function found" - no PCI device, virtio included,
            // ever existed.
            let lane = (port - PCI_CONF_ADDR) as u32;
            let mask = match size {
                1 => 0xFFu32,
                2 => 0xFFFF,
                _ => 0xFFFF_FFFF,
            };
            (self.conf_addr >> (8 * lane)) & mask
        } else if (PCI_CONF_DATA..PCI_CONF_DATA + 4).contains(&port) {
            let lane = (port - PCI_CONF_DATA) as u32;
            let off = (self.conf_addr & 0xFC) as u8;
            let full = self.config_read(off, 4);
            let mask = match size {
                1 => 0xFFu32,
                2 => 0xFFFF,
                _ => 0xFFFF_FFFF,
            };
            (full >> (8 * lane)) & mask
        } else {
            self.io_forward_read(port, size)
        }
    }

    fn pio_write(&mut self, port: u16, size: u8, value: u32) {
        if (PCI_CONF_ADDR..PCI_CONF_ADDR + 4).contains(&port) {
            let lane = (port - PCI_CONF_ADDR) * 8;
            let mask: u32 = if size >= 4 {
                0xFFFF_FFFF
            } else {
                (1u32 << (8 * size)) - 1
            };
            self.conf_addr = (self.conf_addr & !(mask << lane)) | ((value & mask) << lane);
        } else if (PCI_CONF_DATA..PCI_CONF_DATA + 4).contains(&port) {
            let lane = (port - PCI_CONF_DATA) as u32;
            let off = (self.conf_addr & 0xFC) as u8;
            let full = value << (8 * lane);
            self.config_write(off, 4, full);
        } else {
            self.io_forward_write(port, size, value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A minimal legacy-virtio-like function used for bus tests.
    struct FakeFunc {
        /// last (port, size, value) seen via the I/O BAR
        last_io: (u16, u8, u32),
    }

    impl PioDevice for FakeFunc {
        fn pio_read(&mut self, port: u16, size: u8) -> u32 {
            // echo the port AND the access width the device was served
            port as u32 | ((size as u32) << 8)
        }
        fn pio_write(&mut self, port: u16, size: u8, value: u32) {
            self.last_io = (port, size, value);
        }
    }

    impl PciFunction for FakeFunc {
        fn vendor_id(&self) -> u16 {
            0x1AF4
        }
        fn device_id(&self) -> u16 {
            0x1001 // virtio-blk legacy: high byte must survive config-space reads
        }
        fn class_code(&self) -> u8 {
            0x02
        }
        fn bars(&self) -> [PciBar; 6] {
            [
                PciBar::io(64, 0),
                PciBar::none(),
                PciBar::none(),
                PciBar::none(),
                PciBar::none(),
                PciBar::none(),
            ]
        }
        fn irq_line(&self) -> u32 {
            5
        }
    }

    #[test]
    fn register_and_sizing() {
        let mut bus = PciBus::new();
        bus.register(Arc::new(Mutex::new(FakeFunc { last_io: (0, 0, 0) })));
        // device 0 is the host bridge, device 1 the registered function
        assert_eq!(bus.len(), 2);

        // address device 1, offset 0
        let addr = 0x8000_0000u32 | (1 << 11);
        bus.pio_write(PCI_CONF_ADDR, 4, addr);
        // dword read: vendor + device id, high device byte intact
        assert_eq!(bus.pio_read(PCI_CONF_DATA, 4), 0x1001_1AF4);
        assert_eq!(bus.pio_read(PCI_CONF_DATA, 2), 0x1AF4);
        // the kernel reads sub-ports: a word at `where & 3` == 2 reads
        // 0xCFC + 2 and must return the device id, not the vendor again
        bus.pio_write(PCI_CONF_ADDR, 4, addr);
        assert_eq!(bus.pio_read(PCI_CONF_DATA + 2, 2), 0x1001);

        // BAR0 sizing: write all ones, read back !(size-1)
        bus.pio_write(PCI_CONF_ADDR, 4, addr | 0x10);
        bus.pio_write(PCI_CONF_DATA, 4, 0xFFFF_FFFF);
        assert_eq!(bus.pio_read(PCI_CONF_DATA, 4), !(64u32 - 1) & !3);
    }

    #[test]
    fn conf_addr_port_readback_respects_size() {
        // the kernel's CONF1 mechanism check: outl(0x80000000, 0xCF8) must
        // read back in full on inl(0xCF8), or PCI is declared dead
        let mut bus = PciBus::new();
        bus.pio_write(PCI_CONF_ADDR, 4, 0x8000_0000);
        assert_eq!(bus.pio_read(PCI_CONF_ADDR, 4), 0x8000_0000);
        bus.pio_write(PCI_CONF_ADDR, 4, 0x8000_1234);
        assert_eq!(bus.pio_read(PCI_CONF_ADDR, 2), 0x1234);
        assert_eq!(bus.pio_read(PCI_CONF_ADDR, 1), 0x34);
        assert_eq!(bus.pio_read(PCI_CONF_ADDR + 1, 1), 0x12);
        assert_eq!(bus.pio_read(PCI_CONF_ADDR + 2, 2), 0x8000);
    }

    #[test]
    fn host_bridge_answers_at_device_zero() {
        // The kernel's CONF1 sanity check reads device 0's vendor ID; an
        // absent device (all ones) makes it declare "No config space
        // access function found" and give up on PCI entirely.
        let mut bus = PciBus::new();
        bus.pio_write(PCI_CONF_ADDR, 4, 0x8000_0000);
        let v = bus.pio_read(PCI_CONF_DATA, 4);
        assert_ne!(v, 0xFFFF_FFFF, "device 0 must not read as absent");
        assert_eq!(v & 0xFFFF, 0x8086, "host bridge vendor");
        assert_eq!(v >> 16, 0x1237, "host bridge device id");
        // dword at 0x08: rev(0x08) | prog(0x09) | subclass(0x0A) | class(0x0B)
        bus.pio_write(PCI_CONF_ADDR, 4, 0x8000_0000 | 0x08);
        assert_eq!(
            bus.pio_read(PCI_CONF_DATA, 4) >> 16,
            0x0600,
            "bridge / host bridge"
        );
    }

    #[test]
    fn absent_device_reads_ones() {
        let mut bus = PciBus::new();
        bus.pio_write(PCI_CONF_ADDR, 4, 0x8000_0000 | (7 << 11) | 0x00);
        assert_eq!(bus.pio_read(PCI_CONF_DATA, 2), 0xFFFF);
    }

    #[test]
    fn io_disabled_until_command() {
        let f = Arc::new(Mutex::new(FakeFunc { last_io: (0, 0, 0) }));
        let mut bus = PciBus::new();
        bus.register(f.clone());
        let addr = 0x8000_0000u32 | (1 << 11);
        // read the assigned BAR0 base through config space
        bus.pio_write(PCI_CONF_ADDR, 4, addr | 0x10);
        let base = (bus.pio_read(PCI_CONF_DATA, 4) & !0x3) as u16;
        assert!(base >= 0xC000, "assigned io base {base:#x}");

        // before enabling I/O space, reads return 0
        assert_eq!(bus.pio_read(base + 3, 1), 0);
        // enable I/O space in the command register
        bus.pio_write(PCI_CONF_ADDR, 4, addr | 0x04);
        bus.pio_write(PCI_CONF_DATA, 2, 0x0001);
        // the device echoes the port and width it was served (BAR-relative)
        assert_eq!(bus.pio_read(base + 3, 1), 0x0103);
    }

    #[test]
    fn bar_io_reaches_device_with_relative_ports() {
        let f = Arc::new(Mutex::new(FakeFunc { last_io: (0, 0, 0) }));
        let mut bus = PciBus::new();
        bus.register(f.clone());
        let addr = 0x8000_0000u32 | (1 << 11);
        // the I/O base assigned to BAR0 at registration
        bus.pio_write(PCI_CONF_ADDR, 4, addr | 0x10);
        let base = (bus.pio_read(PCI_CONF_DATA, 4) & !0x3) as u16;
        // enable I/O space in the command register
        bus.pio_write(PCI_CONF_ADDR, 4, addr | 0x04);
        bus.pio_write(PCI_CONF_DATA, 2, 0x0001);
        // a word read at BAR offset 0x0C comes back as the echo of the
        // port AND width the device was served: relative 0x0C, width 2.
        // The forwarder used to hand the device ABSOLUTE ports (0xc00c),
        // making every virtio register read fall into the device-config
        // catch-all; it also split accesses into single bytes, making
        // every width-aware register read (queue size, host features)
        // read back 0 - each way failed the virtio_blk probe with
        // -ENOENT.
        assert_eq!(bus.pio_read(base + 0x0C, 2), 0x020C);
        // same on the write path: the word write reaches the device as ONE
        // BAR-relative call with the width and value preserved
        bus.pio_write(base + 0x0E, 2, 0xB6A5);
        assert_eq!(f.lock().unwrap().last_io, (0x0E, 2, 0xB6A5));
    }
}
