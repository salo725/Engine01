//! Minimal ACPI tables (RSDP / XSDT / RSDT / FACP / MADT / DSDT).
//!
//! Just enough for a modern Linux/Android-x86 kernel: local APIC entries
//! for every vCPU, one IO-APIC, the IRQ0->GSI2 override, a PM1a control
//! block for power-off and a PM timer for a stable clocksource. All tables
//! are planted in the low BIOS area at 0xF_0000 and are checksummed.

use crate::consts::*;
use crate::error::Result;
use crate::guestmem::GuestMemory;

/// Addresses of the individual tables inside the low BIOS area.
const RSDP_ADDR: u64 = ACPI_TABLES_ADDR;
const RSDT_ADDR: u64 = ACPI_TABLES_ADDR + 0x200;
const XSDT_ADDR: u64 = ACPI_TABLES_ADDR + 0x300;
const FACP_ADDR: u64 = ACPI_TABLES_ADDR + 0x400;
const MADT_ADDR: u64 = ACPI_TABLES_ADDR + 0x800;
const DSDT_ADDR: u64 = ACPI_TABLES_ADDR + 0x1000;

/// Standard ACPI table header (36 bytes).
struct SdtHeader {
    sig: [u8; 4],
    body: Vec<u8>,
}

impl SdtHeader {
    fn new(sig: &[u8; 4], body: Vec<u8>) -> SdtHeader {
        SdtHeader { sig: *sig, body }
    }

    fn length(&self) -> usize {
        36 + self.body.len()
    }

    /// Serialize with the checksum byte patched.
    fn to_bytes(&self) -> Vec<u8> {
        let len = self.length();
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(&self.sig);
        out.extend_from_slice(&(len as u32).to_le_bytes());
        out.push(1); // revision
        out.push(0); // checksum placeholder
        out.extend_from_slice(b"ENGINE"); // OEM id (6)
        out.extend_from_slice(b"ENGINE01"); // OEM table id (8)
        out.extend_from_slice(&1u32.to_le_bytes()); // OEM revision
        out.extend_from_slice(b"ENGN"); // creator id
        out.extend_from_slice(&1u32.to_le_bytes()); // creator revision
        out.extend_from_slice(&self.body);
        let sum = out.iter().map(|b| *b as u32).sum::<u32>();
        out[9] = (0u32.wrapping_sub(sum)) as u8;
        out
    }
}

/// Install all firmware tables into guest memory.
pub fn install(mem: &GuestMemory, vcpu_count: u32) -> Result<()> {
    // ---- FACP (FADT v1.0, 128 bytes) --------------------------------------
    let mut f = Vec::with_capacity(128);
    f.extend_from_slice(&0u32.to_le_bytes()); // firmware_ctrl (FACS): none
    f.extend_from_slice(&(DSDT_ADDR as u32).to_le_bytes()); // DSDT
    f.push(0); // INT_MODEL: PIC
    f.push(0); // reserved
    f.extend_from_slice(&9u16.to_le_bytes()); // SCI_INT: 9
    f.extend_from_slice(&(SMI_CMD_PORT as u32).to_le_bytes()); // SMI_CMD
    f.push(0xA0); // ACPI_ENABLE
    f.push(0xA1); // ACPI_DISABLE
    f.extend_from_slice(&0u8.to_le_bytes()); // S4BIOS_REQ
    f.extend_from_slice(&0u8.to_le_bytes()); // PSTATE_CNT
    f.extend_from_slice(&(PM1A_EVT_PORT as u32).to_le_bytes()); // PM1a_EVT_BLK
    f.extend_from_slice(&0u32.to_le_bytes()); // PM1b_EVT_BLK
    f.extend_from_slice(&(PM1A_CNT_PORT as u32).to_le_bytes()); // PM1a_CNT_BLK
    f.extend_from_slice(&0u32.to_le_bytes()); // PM1b_CNT_BLK
    f.extend_from_slice(&0u32.to_le_bytes()); // PM2_CNT_BLK
    f.extend_from_slice(&(PM_TIMER_PORT as u32).to_le_bytes()); // PM_TMR_BLK
    f.extend_from_slice(&0u32.to_le_bytes()); // GPE0_BLK
    f.extend_from_slice(&0u32.to_le_bytes()); // GPE1_BLK
    f.push(4); // PM1_EVT_LEN
    f.push(2); // PM1_CNT_LEN
    f.push(0); // PM2_CNT_LEN
    f.push(4); // PM_TMR_LEN
    f.push(0); // GPE0_BLK_LEN
    f.push(0); // GPE1_BLK_LEN
    f.push(0); // GPE1_BASE
    f.push(0); // CST_CNT
    f.extend_from_slice(&101u16.to_le_bytes()); // P_LVL2_LAT
    f.extend_from_slice(&1001u16.to_le_bytes()); // P_LVL3_LAT
    f.extend_from_slice(&0u16.to_le_bytes()); // FLUSH_SIZE
    f.extend_from_slice(&0u16.to_le_bytes()); // FLUSH_STRIDE
    f.push(0); // DUTY_OFFSET
    f.push(0); // DUTY_WIDTH
    f.push(0); // DAY_ALRM
    f.push(0); // MON_ALRM
    f.push(0x32); // CENTURY (RTC century register)
    f.push(0); // reserved (FADT v1 has no IAPC_BOOT_ARCH)
    f.extend_from_slice(&0u32.to_le_bytes()); // FLAGS
                                              // pad the body to 92 bytes -> 128-byte FADT v1 total
    debug_assert_eq!(f.len(), 78);
    while f.len() < 92 {
        f.push(0);
    }
    let facp = SdtHeader::new(b"FACP", f).to_bytes();
    mem.write(FACP_ADDR, &facp)?;

    // ---- MADT --------------------------------------------------------------
    let mut m: Vec<u8> = Vec::new();
    // struct acpi_table_madt header fields come BEFORE any record:
    // the local APIC MMIO address (the kernel maps the local APIC here -
    // a wrong value makes every local APIC register read as ordinary RAM,
    // so APIC version and ID read as 0 and setup_local_APIC() BUGs) and
    // the PC-AT-compatible flags (we do have the in-kernel PIC).
    m.extend_from_slice(&0xFEE0_0000u32.to_le_bytes()); // local APIC address
    m.extend_from_slice(&1u32.to_le_bytes()); // flags: PC-AT-compatible
                                              // local APIC entries (one per vCPU)
    for i in 0..vcpu_count {
        m.push(0); // type: processor local APIC
        m.push(8); // length
        m.push(i as u8); // ACPI processor id
        m.push(i as u8); // APIC id
        m.extend_from_slice(&1u32.to_le_bytes()); // flags: enabled
    }
    // IO APIC
    m.push(1); // type: IO APIC
    m.push(12); // length
    m.push(8); // IO APIC id
    m.push(0); // reserved
    m.extend_from_slice(&0xFEC0_0000u32.to_le_bytes()); // address
    m.extend_from_slice(&0u32.to_le_bytes()); // gsi base
                                              // IRQ0 -> GSI 2 override (standard PC)
    m.push(2); // type: interrupt source override
    m.push(10); // length
    m.push(0); // bus: ISA
    m.push(0); // source irq 0
    m.extend_from_slice(&2u32.to_le_bytes()); // gsi 2
    m.extend_from_slice(&0u16.to_le_bytes()); // flags: conforms to bus
    let madt = SdtHeader::new(b"APIC", m).to_bytes();
    mem.write(MADT_ADDR, &madt)?;

    // ---- DSDT (_S5 + COM1 + PCI root bridge) --------------------------
    // Compiled by iasl from scripts/pci-root-bridge.dsl - do not hand-edit.
    // The _S5 package gives the kernel its S5 sleep type for clean
    // power-off. The COM1 device (PNP0501) declares the serial console's
    // real I/O port and IRQ 4: without it the kernel registers ttyS0 from
    // its legacy table with irq = 0 and the 8250 core falls back to a
    // timer-polled transmit drain (~16 bytes per tick), so userspace
    // console output crawls and the android-x86 init script's own prints
    // never arrive within the boot window. The PCI0 device (PNP0A03) is
    // what the kernel's ACPI PCI
    // support needs to create the PCI root bus: without it the CONF1
    // mechanism comes up but no root bus exists, nothing is ever
    // enumerated (no pci 0000:00:xx devices, no virtio, no block devices)
    // and the android-x86 init script scans an empty /dev forever. The
    // _CRS windows mirror the engine machine: bus 0, the legacy I/O holes
    // (0x0000-0x0cf7, 0x0d00-0xffff) and the MMIO window
    // 0x80000000-0xfebfffff (the E820 "available for PCI devices" range).
    let dsdt_body: [u8; 224] = [
        0x08, 0x5f, 0x53, 0x35, 0x5f, 0x12, 0x06, 0x04, // Name(_S5_) Package(4), four ZeroOp
        0x00, 0x00, 0x00, 0x00, 0x10, 0x43, 0x0d, 0x5f, 0x53, 0x42, 0x5f, // Scope(\_SB)
        0x5b, 0x82, 0x2b, 0x43, 0x4f, 0x4d, 0x31,
        0x08, // Device(COM1): PNP0501 serial port @ 3f8, IRQ 4
        0x5f, 0x48, 0x49, 0x44, 0x0c, 0x41, 0xd0, 0x05, 0x01, 0x08, 0x5f, 0x55, 0x49, 0x44, 0x00,
        0x08, 0x5f, 0x43, 0x52, 0x53, 0x11, 0x10, 0x0a, 0x0d, 0x47, 0x01, 0xf8, 0x03, 0xf8, 0x03,
        0x00, 0x08, 0x22, 0x10, 0x00, 0x79, 0x00, 0x5b, 0x82, 0x4e, 0x09, 0x50, 0x43, 0x49,
        0x30, // Device(PCI0)
        0x08, 0x5f, 0x48, 0x49, 0x44, 0x0c, 0x41, 0xd0, // _HID = PNP0A03
        0x0a, 0x03, 0x08, 0x5f, 0x42, 0x42, 0x4e, 0x00, // _BBN = 0
        0x08, 0x5f, 0x53, 0x45, 0x47, 0x00, // _SEG = 0
        0x08, 0x5f, 0x50, 0x52, 0x54, 0x12, 0x26,
        0x03, // _PRT: INTA->GSI per slot (1->11, 2->10, 3->5)
        0x12, 0x0b, 0x04, 0x0c, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00, 0x0a, 0x0b, 0x12, 0x0b, 0x04,
        0x0c, 0xff, 0xff, 0x02, 0x00, 0x00, 0x00, 0x0a, 0x0a, 0x12, 0x0b, 0x04, 0x0c, 0xff, 0xff,
        0x03, 0x00, 0x00, 0x00, 0x0a, 0x05, 0x08, 0x5f, 0x43, 0x52, 0x53, 0x11, 0x40,
        0x05, // _CRS buffer: bus/io/mmio windows + EndTag
        0x0a, 0x4c, 0x88, 0x0d, 0x00, 0x02, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x88, 0x0d, 0x00, 0x01, 0x0c, 0x03, 0x00, 0x00, 0x00, 0x00, 0xf7, 0x0c,
        0x00, 0x00, 0xf8, 0x0c, 0x88, 0x0d, 0x00, 0x01, 0x0c, 0x03, 0x00, 0x00, 0x00, 0x0d, 0xff,
        0xff, 0x00, 0x00, 0x00, 0xf3, 0x87, 0x17, 0x00, 0x00, 0x0c, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x80, 0xff, 0xff, 0xbf, 0xfe, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0,
        0x7e, 0x79, 0x00,
    ];
    // COM2: the enginehelper input channel - a byte-for-byte clone of
    // the COM1 device with its own unit, port window and line. The
    // guest's PNP layer creates ttyS1 from it with zero kernel-module
    // dependencies (the android-x86 9.0-r2 image ships no virtio_net,
    // so the helper's TCP transport through the mini-NAT has no path;
    // the 8250 driver and the PNP0501 binding are both built-in).
    let com2: [u8; 45] = [
        0x5b, 0x82, 0x2b, 0x43, 0x4f, 0x4d, 0x32, // Device(COM2)
        0x08, 0x5f, 0x48, 0x49, 0x44, 0x0c, 0x41, 0xd0, 0x05, 0x01, // _HID = PNP0501
        0x08, 0x5f, 0x55, 0x49, 0x44, 0x01, // _UID = 1
        0x08, 0x5f, 0x43, 0x52, 0x53, 0x11, 0x10, 0x0a, 0x0d, // Name(_CRS) Buffer(13)
        0x47, 0x01, 0xf8, 0x02, 0xf8, 0x02, 0x00, 0x08, // IO 0x2f8..0x2ff
        0x22, 0x08, 0x00, // IRQ 3
        0x79, 0x00, // EndTag
    ];
    // splice COM2 into the Scope as the second child (before PCI0)
    let pci0_at = dsdt_body
        .windows(7)
        .position(|w| w == [0x5b, 0x82, 0x4e, 0x09, 0x50, 0x43, 0x49])
        .expect("PCI0 device in DSDT");
    let mut dsdt = dsdt_body.to_vec();
    dsdt.splice(pci0_at..pci0_at, com2);
    // re-lengthen the Scope's 2-byte PkgLength (it counts itself and
    // everything after: old 211 == 224 - 13, the PkgLength offset)
    let pkg_at = dsdt
        .windows(3)
        .position(|w| w == [0x10, 0x43, 0x0d])
        .expect("Scope PkgLength in DSDT")
        + 1;
    let scope_len = (dsdt.len() - pkg_at) as u32;
    dsdt[pkg_at] = 0x40 | (scope_len & 0xF) as u8;
    dsdt[pkg_at + 1] = (scope_len >> 4) as u8;
    let dsdt = SdtHeader::new(b"DSDT", dsdt).to_bytes();
    mem.write(DSDT_ADDR, &dsdt)?;

    // ---- RSDT / XSDT --------------------------------------------------------
    let rsdt_body: Vec<u8> = [
        (FACP_ADDR as u32).to_le_bytes(),
        (MADT_ADDR as u32).to_le_bytes(),
    ]
    .concat();
    let rsdt = SdtHeader::new(b"RSDT", rsdt_body).to_bytes();
    mem.write(RSDT_ADDR, &rsdt)?;

    let xsdt_body: Vec<u8> = [FACP_ADDR.to_le_bytes(), MADT_ADDR.to_le_bytes()].concat();
    let xsdt = SdtHeader::new(b"XSDT", xsdt_body).to_bytes();
    mem.write(XSDT_ADDR, &xsdt)?;

    // ---- RSDP (v2) ----------------------------------------------------------
    let mut rsdp = [0u8; 36];
    rsdp[0..8].copy_from_slice(&RSDP_SIGNATURE);
    rsdp[8] = 0; // checksum (first 20 bytes)
    rsdp[9..15].copy_from_slice(b"ENGINE"); // OEM id
    rsdp[15] = 2; // ACPI 2.0
    rsdp[16..20].copy_from_slice(&(RSDT_ADDR as u32).to_le_bytes());
    rsdp[20..24].copy_from_slice(&36u32.to_le_bytes()); // length
    rsdp[24..32].copy_from_slice(&XSDT_ADDR.to_le_bytes());
    let sum20: u32 = rsdp[..20].iter().map(|b| *b as u32).sum();
    rsdp[8] = (0u32.wrapping_sub(sum20)) as u8;
    let sum36: u32 = rsdp.iter().map(|b| *b as u32).sum();
    rsdp[32] = (0u32.wrapping_sub(sum36)) as u8; // extended checksum
    mem.write(RSDP_ADDR, &rsdp)?;

    Ok(())
}

/// Address of the RSDP (for debugging/tests).
pub fn rsdp_addr() -> u64 {
    RSDP_ADDR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsdt_has_pci_root_bridge_and_s5() {
        let mem = GuestMemory::new(512).unwrap();
        install(&mem, 2).unwrap();
        let mut hdr = [0u8; 36];
        mem.read(DSDT_ADDR, &mut hdr).unwrap();
        assert_eq!(&hdr[0..4], b"DSDT");
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        let mut whole = vec![0u8; len];
        mem.read(DSDT_ADDR, &mut whole).unwrap();
        let s: u32 = whole.iter().map(|b| *b as u32).sum::<u32>() & 0xFF;
        assert_eq!(s, 0, "DSDT checksum wrong");
        // the kernel's ACPI PCI support creates the PCI root bus only from
        // a PNP0A03/PNP0A08 device in the DSDT; _HID = EisaId("PNP0A03")
        // encodes as 0x41D00A03
        let hid: &[u8] = &[0x08, 0x5f, 0x48, 0x49, 0x44, 0x0c, 0x41, 0xd0, 0x0a, 0x03];
        assert!(
            whole.windows(hid.len()).any(|w| w == hid),
            "no PNP0A03 root bridge _HID in DSDT"
        );
        // the _S5 package (SLP_TYP 0) drives the clean power-off path
        assert!(
            whole.windows(4).any(|w| w == b"_S5_"),
            "no _S5 package in DSDT"
        );
        // the _PRT routes each slot's INTA to the GSI the engine asserts
        // for that device (slot 1 -> 11, slot 2 -> 10, slot 3 -> 5) -
        // without it the kernel logs "PCI INT A: no GSI" and no virtio
        // device can take an interrupt
        assert!(
            whole.windows(4).any(|w| w == b"_PRT"),
            "no _PRT routing table in DSDT"
        );
        // the COM1 device (PNP0501) gives ttyS0 its real IRQ 4 - without
        // it the kernel registers the port with irq = 0 and userspace
        // console output drains at timer-poll speed
        assert!(
            whole.windows(4).any(|w| w == b"COM1"),
            "no COM1 serial device in DSDT"
        );
        // COM2 (the enginehelper input channel): PNP0501 at 0x2f8 IRQ 3
        let c2 = whole
            .windows(4)
            .position(|w| w == b"COM2")
            .expect("no COM2 serial device in DSDT");
        let dev = &whole[c2 - 3..c2 + 42]; // the 45-byte COM2 device run
        assert!(
            dev.windows(6)
                .any(|w| w == [0x47, 0x01, 0xf8, 0x02, 0xf8, 0x02]),
            "COM2 _CRS does not declare the 0x2f8 window"
        );
        assert!(
            dev.windows(3).any(|w| w == [0x22, 0x08, 0x00]),
            "COM2 _CRS does not declare IRQ 3"
        );
        // the Scope's 2-byte PkgLength must still span the body exactly:
        // locate it via the Scope's name (the patched bytes no longer
        // match the original signature)
        let sb = whole
            .windows(4)
            .position(|w| w == b"_SB_")
            .expect("Scope name in DSDT");
        let pl = sb - 3; // ScopeOp (1) + the two PkgLength bytes precede _SB_
        let b0 = whole[pl + 1];
        let b1 = whole[pl + 2];
        assert_eq!(b0 & 0xC0, 0x40, "Scope PkgLength is not the 2-byte form");
        let scope_len = ((b0 & 0x0F) as usize) | ((b1 as usize) << 4);
        let body_len = whole.len() - 36;
        let field_start_body = pl + 1 - 36;
        assert_eq!(
            scope_len,
            body_len - field_start_body,
            "Scope PkgLength does not span the DSDT body"
        );
    }

    #[test]
    fn tables_are_valid() {
        let mem = GuestMemory::new(512).unwrap();
        install(&mem, 2).unwrap();
        // RSDP present and checksummed
        let mut sig = [0u8; 8];
        mem.read(rsdp_addr(), &mut sig).unwrap();
        assert_eq!(&sig, b"RSD PTR ");
        let mut tbl = [0u8; 36];
        mem.read(rsdp_addr(), &mut tbl).unwrap();
        let s: u32 = tbl.iter().map(|b| *b as u32).sum::<u32>() & 0xFF;
        assert_eq!(s, 0, "RSDP checksum wrong");
        // FACP at the pointer stored in the RSDT entry
        let rsdt_addr = u32::from_le_bytes(tbl[16..20].try_into().unwrap()) as u64;
        let mut hdr = [0u8; 36];
        mem.read(rsdt_addr, &mut hdr).unwrap();
        assert_eq!(&hdr[0..4], b"RSDT");
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        assert_eq!(len, 36 + 8);
        // checksum covers the whole table (header + entries)
        let mut whole = vec![0u8; len];
        mem.read(rsdt_addr, &mut whole).unwrap();
        let s: u32 = whole.iter().map(|b| *b as u32).sum::<u32>() & 0xFF;
        assert_eq!(s, 0, "RSDT checksum wrong");
        // MADT lists 2 vCPUs
        let mut madt = [0u8; 76];
        mem.read(MADT_ADDR, &mut madt).unwrap();
        assert_eq!(&madt[0..4], b"APIC");
        // body starts at 36 with the MADT sub-header: local APIC address
        // (must be the real 0xFEE00000 or every local APIC register reads
        // as RAM and setup_local_APIC() BUGs) and PC-AT-compatible flags
        assert_eq!(
            u32::from_le_bytes(madt[36..40].try_into().unwrap()),
            0xFEE0_0000,
            "MADT local APIC address"
        );
        assert_eq!(
            u32::from_le_bytes(madt[40..44].try_into().unwrap()),
            1,
            "MADT PC-AT-compatible flags"
        );
        // then one enabled LAPIC record per vCPU, packed 8-byte entries
        for i in 0..2u8 {
            let r = 44 + i as usize * 8;
            assert_eq!(madt[r], 0, "record type: processor local APIC");
            assert_eq!(madt[r + 1], 8, "record length");
            assert_eq!(madt[r + 2], i, "ACPI processor id");
            assert_eq!(madt[r + 3], i, "APIC id");
            assert_eq!(
                u32::from_le_bytes(madt[r + 4..r + 8].try_into().unwrap()),
                1,
                "LAPIC flags: enabled"
            );
        }
    }
}
