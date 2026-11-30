//! Physical memory map, I/O port assignments and IRQ line assignments.
//!
//! The machine is intentionally a *very* small subset of a modern PC:
//!
//! ```text
//!  0x0000_0000 .. 0x0009_FC00   conventional RAM
//!  0x0009_FC00 .. 0x0010_0000   reserved (BIOS/EBDA area, ACPI tables at 0xF_0000)
//!  0x0010_0000 .. vram_gpa      usable RAM
//!  vram_gpa     .. +16 MiB      VBE linear framebuffer (RAM-backed, e820-reserved)
//!  .. 0xB000_0000               top of low RAM when RAM < 2.75 GiB
//!  0xB000_0000 .. 0x1000_0000   PCI hole (RAM above 2.75 GiB goes above 4 GiB)
//!  0x1_0000_0000 ..             high RAM (when configured RAM > 2.75 GiB)
//! ```

/// KVM ioctl magic.
pub const KVMIO: u8 = 0xAE;

/// End of conventional (real-mode) RAM.
pub const LOW_CONVENTIONAL_END: u64 = 0x0009_FC00;
/// Total size of the low megabyte.
pub const LOW_MEM_1MB: u64 = 0x10_0000;
/// Start of the PCI MMIO hole; guest RAM never goes past this below 4 GiB.
pub const PCI_HOLE_START: u64 = 0xB000_0000;
/// 4 GiB boundary.
pub const MEM_4G: u64 = 0x1_0000_0000;

/// Size of the VBE linear framebuffer carveout (16 MiB).
pub const VRAM_SIZE: u64 = 16 << 20;

/// Address of the zero page / `struct boot_params` handed to the kernel.
pub const ZERO_PAGE_ADDR: u64 = 0x1000;
/// Address the kernel command line is copied to.
pub const CMDLINE_ADDR: u64 = 0x20_000;
/// Protected-mode kernel load address (bzImage `code32_start` default).
pub const KERNEL_LOAD_ADDR: u64 = 0x100_000;
/// Address of the minimal GDT we install for kernel entry.
pub const BOOT_GDT_ADDR: u64 = 0x500;
/// Address of the boot trampoline. Some nested-KVM hosts store the vCPU
/// segment registers from KVM_SET_SREGS with the granularity bit forced
/// clear, capping every segment at 1 MiB - too small to reach the kernel
/// entry at 0x100000. The vCPU therefore starts here, inside the first
/// 1 MiB: the trampoline `lgdt`s the guest GDT (4 GiB flat descriptors),
/// reloads every segment from it and far-jumps to the kernel entry.
/// Segment loads executed by the guest update the VMCS through the
/// hardware itself - the KVM_SET_SREGS path whose stored state is
/// corrupted on those hosts is not involved.
pub const BOOT_TRAMPOLINE_ADDR: u64 = 0x8000;

/// 32-bit boot protocol segment selectors (Documentation/x86/boot.rst).
/// The GDT planted at `BOOT_GDT_ADDR` leads with two null entries so that
/// `__BOOT_CS` lands at selector 0x10 and `__BOOT_DS` at 0x18; the vCPU
/// segment registers and the in-guest GDT must agree on this layout or the
/// kernel's very first segment reload takes #GP into an empty IDT.
pub const BOOT_CS_SELECTOR: u16 = 0x10;
pub const BOOT_DS_SELECTOR: u16 = 0x18;
/// Selector of the minimal TSS entry planted right after `__BOOT_DS`.
pub const BOOT_TSS_SELECTOR: u16 = 0x20;

/// Host physical address where KVM keeps its shadow TSS. Must not be
/// covered by any guest memory slot; the PCI hole below 4 GiB never is
/// (same choice as QEMU and Firecracker).
pub const KVM_SHADOW_TSS_ADDR: u64 = 0xFFFBD000;

/// Region of the 1 MiB low area where ACPI tables are planted.
pub const ACPI_TABLES_ADDR: u64 = 0xF_0000;
/// RSDP signature - "RSD PTR ".
pub const RSDP_SIGNATURE: [u8; 8] = *b"RSD PTR ";

// ---------------------------------------------------------------------------
// I/O ports
// ---------------------------------------------------------------------------

/// 16550A UART.
pub const SERIAL_PORT: u16 = 0x3F8;
/// CMOS RTC / NVRAM index register.
pub const CMOS_ADDR_PORT: u16 = 0x70;
/// CMOS RTC / NVRAM data register.
pub const CMOS_DATA_PORT: u16 = 0x71;
/// PCI configuration address register.
pub const PCI_CONF_ADDR: u16 = 0xCF8;
/// PCI configuration data register (1/2/4 byte accesses).
pub const PCI_CONF_DATA: u16 = 0xCFC;
/// i8042 keyboard controller data.
pub const PS2_DATA_PORT: u16 = 0x60;
/// i8042 keyboard controller status / command.
pub const PS2_CMD_PORT: u16 = 0x64;
/// Bochs DISPI interface - VBE register index.
pub const VBE_DISPI_INDEX_PORT: u16 = 0x1CE;
/// Bochs DISPI interface - VBE register data (16-bit).
pub const VBE_DISPI_DATA_PORT: u16 = 0x1CF;
/// ACPI power-management SMI command port.
pub const SMI_CMD_PORT: u16 = 0xB2;
/// ACPI PM1a event block.
pub const PM1A_EVT_PORT: u16 = 0x600;
/// ACPI PM1a control block (power button / sleep).
pub const PM1A_CNT_PORT: u16 = 0x604;
/// ACPI PM timer (3.579545 MHz).
pub const PM_TIMER_PORT: u16 = 0x608;

// ---------------------------------------------------------------------------
// IRQ lines (in-kernel PIC / IO-APIC on KVM; userspace PIC on WHPX)
// ---------------------------------------------------------------------------

/// PS/2 keyboard.
pub const IRQ_KEYBOARD: u32 = 1;
/// PS/2 mouse (intellimouse).
pub const IRQ_MOUSE: u32 = 12;
/// Legacy IDE placeholder (unused, reserved line).
pub const IRQ_FIRST_VIRTIO: u32 = 5;
/// Number of virtio devices supported with dedicated lines.
pub const VIRTIO_MAX_LINES: u32 = 3;

/// PCI vendor ID assigned to virtio (Red Hat / Qumranet).
pub const VIRTIO_PCI_VENDOR: u16 = 0x1AF4;
/// First legacy virtio PCI device ID (QEMU compatible).
pub const VIRTIO_PCI_DEVICE_BASE: u16 = 0x1000;
/// Subsystem vendor used by virtio devices.
pub const VIRTIO_SUBSYS_VENDOR: u16 = 0x1AF4;
/// PCI class code for "VGA compatible controller".
pub const PCI_CLASS_VGA: u8 = 0x00;
/// PCI class code for "other" (virtio legacy devices use 0xFF per spec).
pub const PCI_CLASS_OTHER: u8 = 0xFF;

/// Default guest MAC address (locally administered, QEMU-derived).
pub const DEFAULT_GUEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
/// Guest IPv4 address handed out by the built-in DHCP server.
pub const GUEST_IP: [u8; 4] = [10, 0, 2, 15];
/// Host (gateway) IPv4 address inside the NAT.
pub const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
/// DNS forwarder IPv4 address inside the NAT.
pub const DNS_IP: [u8; 4] = [10, 0, 2, 3];
/// Gateway MAC address used in ARP replies.
pub const GATEWAY_MAC: [u8; 6] = [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02];
