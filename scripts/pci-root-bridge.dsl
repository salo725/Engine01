// Engine01 DSDT source. Compiled with iasl; the resulting AML is embedded
// verbatim in crates/engine-core/src/arch/acpi.rs as the DSDT body.
//
// The PCI0 root bridge device is what the Linux kernel's ACPI PCI support
// looks for (PNP0A03) to create the PCI root bus: without it the CONF1
// mechanism initializes but no root bus exists, so nothing is ever
// enumerated - no pci 0000:00:xx devices, no virtio, and the android-x86
// init script scans an empty /dev forever. The _CRS windows mirror the
// engine's machine: bus 0, the legacy I/O holes (0x0000-0x0cf7 and
// 0x0d00-0xffff) and the MMIO window 0x80000000-0xfebfffff (matching the
// E820 map's "available for PCI devices" range).
DefinitionBlock ("", "DSDT", 2, "ENGINE", "ENGINE01", 0x00000001)
{
    Name (_S5, Package (0x04)  // S5 sleep: SLP_TYP 0 (clean power-off)
    {
        Zero,
        Zero,
        Zero,
        Zero
    })
    Scope (\_SB)
    {
        // COM1: without a PNP0501 device the kernel registers ttyS0 from
        // its legacy table with irq = 0 and the 8250 core falls back to
        // a timer-polled transmit drain (~16 bytes per tick) - userspace
        // console output crawls and the android-x86 init script's own
        // prints never arrive. Declaring the port here gives the 8250
        // driver the real IRQ 4 (matching the engine's THRI line).
        Device (COM1)
        {
            Name (_HID, EisaId ("PNP0501"))
            Name (_UID, Zero)
            Name (_CRS, ResourceTemplate ()
            {
                IO (Decode16, 0x03F8, 0x03F8, 0x00, 0x08)
                IRQNoFlags () {4}
            })
        }
        Device (PCI0)
        {
            Name (_HID, EisaId ("PNP0A03"))
            Name (_BBN, Zero)
            Name (_SEG, Zero)
            // PCI routing table: each slot's INTA wired straight to the GSI
            // the engine asserts for that device (source = Zero means the
            // last element is the GSI itself, no interrupt-link devices):
            //   slot 1 = disk 0 -> GSI 11, slot 2 = disk 1 -> GSI 10,
            //   slot 3 = NIC -> GSI 5 (IRQ_FIRST_VIRTIO)
            // Without a _PRT the kernel logs "can't derive routing for PCI
            // INT A" / "PCI INT A: no GSI", no virtio device can take an
            // interrupt, no block device registers and the android-x86
            // init script scans an empty /dev forever.
            Name (_PRT, Package (0x03)
            {
                Package (0x04) { 0x0001FFFF, Zero, Zero, 11 },
                Package (0x04) { 0x0002FFFF, Zero, Zero, 10 },
                Package (0x04) { 0x0003FFFF, Zero, Zero, 5 }
            })
            Name (_CRS, ResourceTemplate ()
            {
                WordBusNumber (ResourceProducer, MinFixed, MaxFixed, PosDecode,
                    0x0000,             // Granularity
                    0x0000,             // Range Minimum
                    0x00FF,             // Range Maximum
                    0x0000,             // Translation Offset
                    0x0100)             // Length
                WordIO (ResourceProducer, MinFixed, MaxFixed, PosDecode, EntireRange,
                    0x0000,             // Granularity
                    0x0000,             // Range Minimum
                    0x0CF7,             // Range Maximum
                    0x0000,             // Translation Offset
                    0x0CF8)             // Length
                WordIO (ResourceProducer, MinFixed, MaxFixed, PosDecode, EntireRange,
                    0x0000,             // Granularity
                    0x0D00,             // Range Minimum
                    0xFFFF,             // Range Maximum
                    0x0000,             // Translation Offset
                    0xF300)             // Length
                DWordMemory (ResourceProducer, PosDecode, MinFixed, MaxFixed,
                    NonCacheable, ReadWrite,
                    0x00000000,         // Granularity
                    0x80000000,         // Range Minimum
                    0xFEBFFFFF,         // Range Maximum
                    0x00000000,         // Translation Offset
                    0x7EC00000)        // Length
            })
        }
    }
}
