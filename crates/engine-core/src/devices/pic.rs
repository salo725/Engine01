//! Intel 8259A programmable interrupt controller (master + slave pair).
//!
//! WHPX has no in-kernel PIC (unlike KVM's irqchip), so the machine layer
//! emulates the classic pair in userspace: the guest kernel programs it
//! through ICW/OCW on ports 0x20/0x21/0xA0/0xA1 (plus the ELCR at
//! 0x4D0/0x4D1), devices raise GSI lines through [`IrqCtl`], and the BSP's
//! vCPU loop claims the vector at injection time (the acknowledge cycle).
//! The register semantics follow the 8259A datasheet as implemented by
//! QEMU's `hw/intc/i8259.c` (the battle-tested model): priority is
//! line-number order, a line is only forwarded when it outranks every
//! in-service line, and EOI comes back as an OCW2 port write.

use crate::devices::PioDevice;

/// Master PIC command port.
const MASTER_CMD: u16 = 0x20;
/// Master PIC data port.
const MASTER_DATA: u16 = 0x21;
/// Slave PIC command port.
const SLAVE_CMD: u16 = 0xA0;
/// Slave PIC data port.
const SLAVE_DATA: u16 = 0xA1;
/// Master ELCR port.
const MASTER_ELCR: u16 = 0x4D0;
/// Slave ELCR port.
const SLAVE_ELCR: u16 = 0x4D1;

/// Where the init sequence is inside a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitState {
    /// Waiting for ICW1 on the command port.
    Idle,
    /// ICW1 seen; the next data-port write is ICW2 (vector base).
    Icw2,
    /// Next write is ICW3 (cascade config).
    Icw3,
    /// Next write is ICW4 (only if ICW1 bit 0 asked for it).
    Icw4,
    /// Initialization complete; data port takes OCW1 (IMR).
    Ready,
}

/// One 8259A chip.
#[derive(Debug, Clone, Copy)]
struct PicChip {
    init: InitState,
    /// ICW1 as written (bit 0: ICW4 follows, bit 1: single mode).
    icw1: u8,
    /// ICW2: vector base (bits 3..7 used).
    vector_base: u8,
    /// ICW3: master - cascade bit map; slave - slave id (bits 0..2).
    icw3: u8,
    /// ICW4: bit 1 = auto-EOI.
    icw4: u8,
    /// OCW1: interrupt mask register.
    imr: u8,
    /// Interrupt request register (edge lines: latched requests).
    irr: u8,
    /// In-service register.
    isr: u8,
    /// OCW3 read select: false = IRR, true = ISR.
    read_isr: bool,
    /// This chip's ELCR bits: level-triggered line map.
    level_bits: u8,
    /// OCW3 poll mode.
    poll: bool,
    /// Current input line levels (for edge detection and level lines).
    lines: u8,
}

impl PicChip {
    fn new() -> PicChip {
        PicChip {
            init: InitState::Idle,
            icw1: 0,
            vector_base: 0,
            icw3: 0,
            icw4: 0,
            imr: 0xFF, // masked until the guest programs the pair
            irr: 0,
            isr: 0,
            read_isr: false,
            level_bits: 0,
            poll: false,
            lines: 0,
        }
    }

    /// Highest-priority (lowest-number) set bit of `mask`.
    fn highest(mask: u8) -> Option<u32> {
        if mask == 0 {
            None
        } else {
            Some(mask.trailing_zeros())
        }
    }

    /// The line this chip would acknowledge: the highest-priority
    /// unmasked request that outranks every in-service line. Level lines
    /// are live (their input level counts directly), edge lines use the
    /// latched IRR.
    fn pending(&self) -> Option<u32> {
        let effective = self.irr | (self.lines & self.level_bits);
        let servable = effective & !self.imr;
        // only lines that outrank the best in-service line go through
        let blocked_by = Self::highest(self.isr).map(|l| l as u8).unwrap_or(u8::MAX);
        let candidates = servable & {
            let mut m = 0u8;
            for l in 0..8 {
                if l < blocked_by {
                    m |= 1 << l;
                }
            }
            m
        };
        Self::highest(candidates)
    }

    /// The chip's INT output.
    fn output(&self) -> bool {
        self.pending().is_some()
    }

    /// Acknowledge: pick the pending line, latch it in-service, return
    /// its vector (the interrupt acknowledge cycle).
    fn ack(&mut self) -> Option<u8> {
        let line = self.pending()?;
        self.irr &= !(1 << line);
        if self.icw4 & 0x02 == 0 {
            self.isr |= 1 << line;
        }
        Some(self.vector_base & 0xF8 | line as u8)
    }

    /// Apply an EOI to the best in-service line (non-specific EOI).
    fn eoi(&mut self, line: Option<u32>) {
        match line {
            Some(l) => self.isr &= !(1 << l),
            None => {
                if let Some(l) = Self::highest(self.isr) {
                    self.isr &= !(1 << l);
                }
            }
        }
    }

    /// A line input moved; edge lines latch a request on the 0->1
    /// transition, level lines follow the input.
    fn set_line(&mut self, line: u32, level: bool, is_level_triggered: bool) {
        let bit = 1u8 << line;
        let old = self.lines & bit != 0;
        self.lines = if level {
            self.lines | bit
        } else {
            self.lines & !bit
        };
        if is_level_triggered {
            // level lines follow their input continuously (see `pending`);
            // nothing to latch here
        } else if level && !old {
            // rising edge latches the request
            self.irr |= bit;
        }
    }

    /// Command-port write (offset 0 of the chip's ports).
    fn cmd_write(&mut self, v: u8) {
        if v & 0x10 != 0 {
            // ICW1: start init
            self.init = InitState::Icw2;
            self.icw1 = v;
            self.irr = 0;
            self.isr = 0;
            self.imr = 0; // cleared during init, per datasheet
            return;
        }
        match v & 0x18 {
            // OCW2: EOI
            0x00 => {
                let line = if v & 0x40 != 0 {
                    Some((v & 0x07) as u32)
                } else {
                    None
                };
                if v & 0x20 != 0 {
                    self.eoi(line);
                }
            }
            // OCW3: bit 1 RR (read select), bit 0 RIS (which register),
            // bit 2 P (poll - the next command-port read returns a poll
            // word).
            0x08 => {
                if v & 0x02 != 0 {
                    self.read_isr = v & 0x01 != 0;
                }
                if v & 0x04 != 0 {
                    self.poll = true;
                }
            }
            _ => {}
        }
    }

    /// Command-port read: poll word or IRR/ISR per the OCW3 select.
    /// A poll read is an acknowledge cycle: it reports the line and
    /// latches it in-service, consuming the request.
    fn cmd_read(&mut self) -> u8 {
        if self.poll {
            self.poll = false;
            if let Some(l) = self.pending() {
                self.irr &= !(1 << l);
                if self.icw4 & 0x02 == 0 {
                    self.isr |= 1 << l;
                }
                return 0x80 | l as u8;
            }
            return 0;
        }
        if self.read_isr {
            self.isr
        } else {
            self.irr
        }
    }

    /// Data-port write: ICW2/ICW3/ICW4 during init, OCW1 (IMR) after.
    fn data_write(&mut self, v: u8) {
        match self.init {
            InitState::Idle | InitState::Ready => {
                self.imr = v;
            }
            InitState::Icw2 => {
                self.vector_base = v;
                // ICW3 is always written in cascade mode (our machine is a
                // pair; single mode would be a one-chip board)
                self.init = InitState::Icw3;
            }
            InitState::Icw3 => {
                self.icw3 = v;
                self.init = if self.icw1 & 0x01 != 0 {
                    InitState::Icw4
                } else {
                    InitState::Ready
                };
            }
            InitState::Icw4 => {
                self.icw4 = v;
                self.init = InitState::Ready;
            }
        }
    }

    /// Data-port read: the IMR once initialized.
    fn data_read(&self) -> u8 {
        self.imr
    }
}

/// The master + slave 8259A pair with ELCR.
#[derive(Debug)]
pub struct Pic {
    chips: [PicChip; 2],
    /// Edge/level control register: bit set = level-triggered line.
    elcr: u16,
}

impl Pic {
    /// A freshly reset pair (all lines masked until the guest programs
    /// it; the kernel's init sequence owns the real state).
    pub fn new() -> Pic {
        Pic {
            chips: [PicChip::new(), PicChip::new()],
            elcr: 0,
        }
    }

    /// Is `gsi` (0..15) level-triggered (ELCR bit set)?
    fn level_triggered(&self, gsi: u32) -> bool {
        self.elcr & (1 << gsi) != 0
    }

    /// Set a GSI line (0..15). Line 2 is the cascade and must not be
    /// driven by devices.
    pub fn set_line(&mut self, gsi: u32, level: bool) {
        if gsi >= 16 || gsi == 2 {
            return;
        }
        let (chip, line) = (gsi >= 8, (gsi & 7));
        self.chips[chip as usize].set_line(line, level, self.level_triggered(gsi));
    }

    /// Feed the slave's INT output into the master's cascade line 2 (what
    /// the wiring does on a real board). Edge semantics on the master: a
    /// slave output rise latches the cascade request.
    fn refresh_cascade(&mut self) {
        let slave_out = self.chips[1].output();
        self.chips[0].set_line(2, slave_out, false);
    }

    /// The pair's INT output: the master's request, which already
    /// includes the slave's through the cascade.
    pub fn output(&mut self) -> bool {
        self.refresh_cascade();
        self.chips[0].output()
    }

    /// The acknowledge cycle: claim the winning line, latch it
    /// in-service, and return its vector. A cascade win hands the
    /// acknowledge to the slave (which owns the vector); the master
    /// latches its cascade bit in-service until the guest EOI's it.
    pub fn ack(&mut self) -> Option<u8> {
        self.refresh_cascade();
        let line = self.chips[0].pending()?;
        if line == 2 {
            // cascade: the slave provides the vector; the master latches
            // its cascade bit in-service (no AEOI) and always consumes
            // the request
            let v = self.chips[1].ack();
            self.chips[0].irr &= !(1 << 2);
            if self.chips[0].icw4 & 0x02 == 0 {
                self.chips[0].isr |= 1 << 2;
            }
            return v;
        }
        self.chips[0].ack()
    }
}

impl Default for Pic {
    fn default() -> Self {
        Pic::new()
    }
}

impl PioDevice for Pic {
    fn pio_read(&mut self, port: u16, _size: u8) -> u32 {
        match port {
            MASTER_CMD => self.chips[0].cmd_read() as u32,
            MASTER_DATA => self.chips[0].data_read() as u32,
            SLAVE_CMD => self.chips[1].cmd_read() as u32,
            SLAVE_DATA => self.chips[1].data_read() as u32,
            MASTER_ELCR => (self.elcr & 0xFF) as u32,
            SLAVE_ELCR => (self.elcr >> 8) as u32,
            _ => 0,
        }
    }

    fn pio_write(&mut self, port: u16, _size: u8, value: u32) {
        let v = value as u8;
        match port {
            MASTER_CMD => self.chips[0].cmd_write(v),
            MASTER_DATA => self.chips[0].data_write(v),
            SLAVE_CMD => self.chips[1].cmd_write(v),
            SLAVE_DATA => self.chips[1].data_write(v),
            MASTER_ELCR => {
                let v = v as u16 & 0xF8 & !(1 << 2);
                self.elcr = (self.elcr & 0xFF00) | v;
                self.chips[0].level_bits = v as u8;
            }
            SLAVE_ELCR => {
                let v = v as u16 & 0xDE;
                self.elcr = (self.elcr & 0x00FF) | (v << 8);
                self.chips[1].level_bits = v as u8;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Program the pair the way the Linux kernel does (its i8259 init):
    /// ICW1 0x11 (cascade, ICW4 needed), ICW2 0x20/0x28 (vectors
    /// 0x20..0x2F), ICW3 0x04 (slave on line 2) / 0x02 (slave id 2),
    /// ICW4 0x01 (8086 mode, no AEOI), then unmask everything.
    fn programmed() -> Pic {
        let mut pic = Pic::new();
        let mut w = |pic: &mut Pic, port: u16, v: u8| pic.pio_write(port, 1, v as u32);
        w(&mut pic, MASTER_CMD, 0x11);
        w(&mut pic, MASTER_DATA, 0x20);
        w(&mut pic, MASTER_DATA, 0x04);
        w(&mut pic, MASTER_DATA, 0x01);
        w(&mut pic, SLAVE_CMD, 0x11);
        w(&mut pic, SLAVE_DATA, 0x28);
        w(&mut pic, SLAVE_DATA, 0x02);
        w(&mut pic, SLAVE_DATA, 0x01);
        w(&mut pic, MASTER_DATA, 0x00);
        w(&mut pic, SLAVE_DATA, 0x00);
        pic
    }

    #[test]
    fn init_sequence_sets_state() {
        let pic = programmed();
        assert_eq!(pic.chips[0].init, InitState::Ready);
        assert_eq!(pic.chips[0].vector_base, 0x20);
        assert_eq!(pic.chips[0].icw3, 0x04);
        assert_eq!(pic.chips[1].init, InitState::Ready);
        assert_eq!(pic.chips[1].vector_base, 0x28);
        assert_eq!(pic.chips[1].icw3, 0x02);
        assert_eq!(pic.chips[0].imr, 0);
        assert_eq!(pic.chips[1].imr, 0);
    }

    #[test]
    fn edge_raise_sets_irr_and_vector() {
        let mut pic = programmed();
        assert!(!pic.output());
        pic.set_line(4, true); // serial on IRQ 4
        assert!(pic.output());
        assert_eq!(pic.ack(), Some(0x24));
        // in-service until EOI
        assert!(
            !pic.output(),
            "same line never re-forwards while in service"
        );
        pic.pio_write(MASTER_CMD, 1, 0x20); // non-specific EOI
        assert!(!pic.output());
    }

    #[test]
    fn specific_eoi_clears_isr() {
        let mut pic = programmed();
        pic.set_line(1, true);
        assert_eq!(pic.ack(), Some(0x21));
        pic.pio_write(MASTER_CMD, 1, 0x61); // specific EOI line 1
        assert!(!pic.output());
    }

    #[test]
    fn priority_lower_line_wins() {
        let mut pic = programmed();
        pic.set_line(6, true);
        pic.set_line(6, false); // edge: request latched on the rise
        pic.set_line(3, true);
        pic.set_line(3, false);
        assert_eq!(pic.ack(), Some(0x23));
        // line 6 does not outrank in-service line 3
        assert!(!pic.output());
        pic.pio_write(MASTER_CMD, 1, 0x20); // EOI line 3
        assert_eq!(pic.ack(), Some(0x26));
    }

    #[test]
    fn mask_blocks_line() {
        let mut pic = programmed();
        pic.pio_write(MASTER_DATA, 1, 1 << 4); // mask IRQ 4
        pic.set_line(4, true);
        assert!(!pic.output());
        pic.pio_write(MASTER_DATA, 1, 0); // unmask
        assert!(pic.output());
    }

    #[test]
    fn cascade_slave_line_routes_through_master() {
        let mut pic = programmed();
        pic.set_line(9, true); // virtio on slave line 1
        assert!(pic.output());
        // the slave owns the vector: 0x28 + 1
        assert_eq!(pic.ack(), Some(0x29));
        assert!(!pic.output());
        // EOI goes to the slave chip
        pic.pio_write(SLAVE_CMD, 1, 0x20);
        assert!(!pic.output());
    }

    #[test]
    fn cascade_requires_slave_eoi() {
        let mut pic = programmed();
        pic.set_line(11, true);
        assert_eq!(pic.ack(), Some(0x2B));
        // line still latched until the slave's EOI; master cascade bit too
        pic.set_line(7, true);
        // line 7 (priority 7) loses to in-service cascade line 2
        assert!(!pic.output());
        // the kernel EOIs both chips for a slave line (slave first,
        // then the master's cascade bit)
        pic.pio_write(SLAVE_CMD, 1, 0x20);
        pic.pio_write(MASTER_CMD, 1, 0x20);
        assert!(pic.output(), "after both EOIs line 7 goes through");
        assert_eq!(pic.ack(), Some(0x27));
    }

    #[test]
    fn level_line_reraises_after_eoi() {
        let mut pic = programmed();
        // ELCR: mark IRQ 3 (rtc-style shared line) level-triggered
        pic.pio_write(MASTER_ELCR, 1, 1 << 3);
        assert_eq!(pic.pio_read(MASTER_ELCR, 1), 1 << 3);
        pic.set_line(3, true);
        assert_eq!(pic.ack(), Some(0x23));
        // device still holds the line: re-requests immediately after EOI
        pic.pio_write(MASTER_CMD, 1, 0x20);
        assert!(pic.output(), "level line held high re-requests after EOI");
        // deassert: request drops
        pic.set_line(3, false);
        assert!(!pic.output());
    }

    #[test]
    fn edge_line_does_not_reraise() {
        let mut pic = programmed();
        pic.set_line(5, true);
        assert_eq!(pic.ack(), Some(0x25));
        pic.pio_write(MASTER_CMD, 1, 0x20);
        // the line is still high but it was an edge: no new request
        assert!(!pic.output());
        pic.set_line(5, false);
        pic.set_line(5, true); // a new edge does
        assert!(pic.output());
    }

    #[test]
    fn poll_mode_reports_line() {
        let mut pic = programmed();
        pic.set_line(4, true);
        pic.pio_write(MASTER_CMD, 1, 0x0C); // OCW3 poll on
        assert_eq!(pic.pio_read(MASTER_CMD, 1), 0x84);
        // poll consumed the request
        assert_eq!(pic.pio_read(MASTER_CMD, 1), 0);
    }

    #[test]
    fn ocw3_read_select() {
        let mut pic = programmed();
        pic.set_line(4, true);
        pic.pio_write(MASTER_CMD, 1, 0x0A); // read IRR
        assert_eq!(pic.pio_read(MASTER_CMD, 1), 1 << 4);
        assert_eq!(pic.ack(), Some(0x24));
        pic.pio_write(MASTER_CMD, 1, 0x0B); // read ISR
        assert_eq!(pic.pio_read(MASTER_CMD, 1), 1 << 4);
        // IMR reads from the data port
        pic.pio_write(MASTER_DATA, 1, 0x55);
        assert_eq!(pic.pio_read(MASTER_DATA, 1), 0x55);
    }

    #[test]
    fn elcr_writes_mask_forbidden_bits() {
        let mut pic = Pic::new();
        // cascade bit (2) and reserved bits stay clear on the master
        pic.pio_write(MASTER_ELCR, 1, 0xFF);
        assert_eq!(pic.pio_read(MASTER_ELCR, 1), 0xF8);
        // slave: lines 0 and reserved bits are not level-capable
        pic.pio_write(SLAVE_ELCR, 1, 0xFF);
        assert_eq!(pic.pio_read(SLAVE_ELCR, 1), 0xDE);
    }

    #[test]
    fn uninit_pair_stays_quiet() {
        // before the kernel programs the pair, every line is masked
        let mut pic = Pic::new();
        for gsi in 0..16 {
            pic.set_line(gsi, true);
        }
        assert!(!pic.output());
    }
}
