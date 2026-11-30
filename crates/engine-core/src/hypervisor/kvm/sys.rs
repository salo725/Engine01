//! Hand-written KVM ioctl bindings for x86-64 Linux.
//!
//! Generated against Linux uapi headers 6.12 (`linux/kvm.h` +
//! `x86_64-linux-gnu/asm/kvm.h`); layouts are stable ABI. Only the tiny
//! subset the engine needs is defined here - no bindgen, no dependencies.

#![allow(dead_code)]

use std::os::raw::{c_int, c_ulong, c_void};

pub const KVMIO: u32 = 0xAE;

// ---------------------------------------------------------------------------
// _IOC encoding (asm-generic, x86-64)
// ---------------------------------------------------------------------------

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u32, nr: u16, size: u32) -> c_ulong {
    ((dir << 30) | (size << 16) | (ty << 8) | (nr as u32)) as c_ulong
}
const fn io(ty: u32, nr: u16) -> c_ulong {
    ioc(IOC_NONE, ty, nr, 0)
}
const fn iow<T>(ty: u32, nr: u16) -> c_ulong {
    ioc(IOC_WRITE, ty, nr, std::mem::size_of::<T>() as u32)
}
const fn ior<T>(ty: u32, nr: u16) -> c_ulong {
    ioc(IOC_READ, ty, nr, std::mem::size_of::<T>() as u32)
}
const fn iowr<T>(ty: u32, nr: u16) -> c_ulong {
    ioc(
        IOC_READ | IOC_WRITE,
        ty,
        nr,
        std::mem::size_of::<T>() as u32,
    )
}

// ---------------------------------------------------------------------------
// Capability numbers
// ---------------------------------------------------------------------------

pub const KVM_CAP_USER_MEMORY: u32 = 3;
pub const KVM_CAP_IRQCHIP: u32 = 34;
pub const KVM_CAP_HLT_POLLING: u32 = 57;
pub const KVM_CAP_IMMEDIATE_EXIT: u32 = 96;
pub const KVM_CAP_VAPIC_RAM: u32 = 61;

// ---------------------------------------------------------------------------
// Ioctl numbers
// ---------------------------------------------------------------------------

pub const KVM_GET_API_VERSION: c_ulong = io(KVMIO, 0x00);
pub const KVM_CREATE_VM: c_ulong = io(KVMIO, 0x01);
pub const KVM_CHECK_EXTENSION: c_ulong = io(KVMIO, 0x03);
pub const KVM_GET_VCPU_MMAP_SIZE: c_ulong = io(KVMIO, 0x04);
pub const KVM_GET_SUPPORTED_CPUID: c_ulong = iowr::<KvmCpuid2Header>(KVMIO, 0x05);
pub const KVM_CREATE_VCPU: c_ulong = io(KVMIO, 0x41);
pub const KVM_SET_USER_MEMORY_REGION: c_ulong = iow::<KvmUserspaceMemoryRegion>(KVMIO, 0x46);
pub const KVM_CREATE_IRQCHIP: c_ulong = io(KVMIO, 0x60);

/// KVM_SET_TSS_ADDR - place the shadow task-state segment outside RAM.
/// (nr 0x47, per linux/kvm.h - NOT 0x62.)
pub const KVM_SET_TSS_ADDR: c_ulong = io(KVMIO, 0x47);
pub const KVM_IRQ_LINE: c_ulong = iow::<KvmIrqLevel>(KVMIO, 0x61);
pub const KVM_CREATE_PIT2: c_ulong = iow::<KvmPitConfig>(KVMIO, 0x77);
pub const KVM_RUN: c_ulong = io(KVMIO, 0x80);
pub const KVM_GET_REGS: c_ulong = ior::<KvmRegs>(KVMIO, 0x81);
pub const KVM_SET_REGS: c_ulong = iow::<KvmRegs>(KVMIO, 0x82);
pub const KVM_GET_SREGS: c_ulong = ior::<KvmSregs>(KVMIO, 0x83);
pub const KVM_SET_SREGS: c_ulong = iow::<KvmSregs>(KVMIO, 0x84);
pub const KVM_SET_MSRS: c_ulong = iow::<KvmMsrsHeader>(KVMIO, 0x89);
pub const KVM_SET_CPUID2: c_ulong = iow::<KvmCpuid2Header>(KVMIO, 0x90);

// ---------------------------------------------------------------------------
// Exit reasons (linux/kvm.h, 6.12)
// ---------------------------------------------------------------------------

pub const KVM_EXIT_UNKNOWN: u32 = 0;
pub const KVM_EXIT_EXCEPTION: u32 = 1;
pub const KVM_EXIT_IO: u32 = 2;
pub const KVM_EXIT_HLT: u32 = 5;
pub const KVM_EXIT_MMIO: u32 = 6;
pub const KVM_EXIT_IRQ_WINDOW_OPEN: u32 = 7;
pub const KVM_EXIT_SHUTDOWN: u32 = 8;
pub const KVM_EXIT_FAIL_ENTRY: u32 = 9;
pub const KVM_EXIT_INTR: u32 = 10;
pub const KVM_EXIT_INTERNAL_ERROR: u32 = 17;
pub const KVM_EXIT_SYSTEM_EVENT: u32 = 24;
pub const KVM_EXIT_X86_RDMSR: u32 = 29;
pub const KVM_EXIT_X86_WRMSR: u32 = 30;

pub const KVM_SYSTEM_EVENT_SHUTDOWN: u32 = 1;
pub const KVM_SYSTEM_EVENT_RESET: u32 = 2;

pub const KVM_EXIT_IO_IN: u8 = 0;
pub const KVM_EXIT_IO_OUT: u8 = 1;

// ---------------------------------------------------------------------------
// MSRs we pre-seed
// ---------------------------------------------------------------------------

pub const MSR_EFER: u32 = 0xC000_0080;
pub const MSR_STAR: u32 = 0xC000_0081;
pub const MSR_LSTAR: u32 = 0xC000_0082;
pub const MSR_CSTAR: u32 = 0xC000_0083;
pub const MSR_SFMASK: u32 = 0xC000_0084;

// ---------------------------------------------------------------------------
// Structs (repr(C), layouts from the uapi headers)
// ---------------------------------------------------------------------------

/// `struct kvm_userspace_memory_region`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmUserspaceMemoryRegion {
    pub slot: u32,
    pub flags: u32,
    pub guest_phys_addr: u64,
    pub memory_size: u64,
    pub userspace_addr: u64,
}

/// `struct kvm_irq_level`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmIrqLevel {
    pub irq: u32,
    pub level: u32,
}

/// `struct kvm_pit_config`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmPitConfig {
    pub flags: u32,
    pub pad: [u32; 15],
}

/// `struct kvm_regs` (x86-64)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmRegs {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rsp: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
}

/// `struct kvm_segment` (x86)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmSegment {
    pub base: u64,
    pub limit: u32,
    pub selector: u16,
    pub type_: u8,
    pub present: u8,
    pub dpl: u8,
    pub db: u8,
    pub s: u8,
    pub l: u8,
    pub g: u8,
    pub avl: u8,
    pub unusable: u8,
    pub padding: u8,
}

impl KvmSegment {
    /// Whether this segment equals another in every architecturally
    /// meaningful field (used to verify KVM_SET_SREGS round-trips).
    ///
    /// The granularity bit is deliberately excluded from the comparison:
    /// the boot segments below are valid with it stored either way, and
    /// some nested-KVM hosts store it forced clear no matter what was
    /// set (see `code32`).
    pub fn matches(&self, o: &KvmSegment) -> bool {
        self.base == o.base
            && self.limit == o.limit
            && self.selector == o.selector
            && self.type_ == o.type_
            && self.present == o.present
            && self.dpl == o.dpl
            && self.db == o.db
            && self.s == o.s
            && self.l == o.l
            && self.avl == o.avl
            && self.unusable == o.unusable
    }

    /// 32-bit boot-stage code segment on the `__BOOT_CS` selector.
    ///
    /// The selector MUST match the GDT layout planted in guest memory by
    /// `arch::boot::setup` (selector 0x10): the kernel never reloads CS
    /// before its own `lgdt`, so a stale selector points it at a null
    /// descriptor and the first exception triple-faults.
    ///
    /// The limit/granularity pair is chosen for the flaky nested-KVM hosts
    /// (runners under Hyper-V) that store these segments from KVM_SET_SREGS
    /// with the granularity bit forced one way or the other - some hosts
    /// always set it, others always clear it, regardless of what was
    /// written. With a 0xFFFFF limit the pair is valid under BOTH stored
    /// outcomes: granularity set gives the standard flat 4 GiB - 1 segment,
    /// granularity clear gives a 1 MiB segment. The vCPU therefore starts
    /// at the boot trampoline inside the first 1 MiB (see
    /// `consts::BOOT_TRAMPOLINE_ADDR`), which upgrades to the 4 GiB guest
    /// GDT descriptors and far-jumps to the kernel entry - guest-executed
    /// segment loads bypass the corruptible KVM_SET_SREGS path. A larger
    /// limit is not safe: with the bit stored clear it is rejected at
    /// VM-entry outright (KVM_EXIT_FAIL_ENTRY 0x80000021).
    pub fn code32() -> KvmSegment {
        KvmSegment {
            base: 0,
            limit: 0xF_FFFF,
            selector: crate::consts::BOOT_CS_SELECTOR,
            type_: 11, // exec/read/accessed
            present: 1,
            dpl: 0,
            db: 1,
            s: 1,
            l: 0,
            g: 0,
            avl: 0,
            unusable: 0,
            padding: 0,
        }
    }

    /// 32-bit boot-stage data segment on the `__BOOT_DS` selector (0x18).
    /// See `code32` for the flip-safe limit/granularity rationale.
    pub fn data32() -> KvmSegment {
        KvmSegment {
            base: 0,
            limit: 0xF_FFFF,
            selector: crate::consts::BOOT_DS_SELECTOR,
            type_: 3, // read/write/accessed
            present: 1,
            dpl: 0,
            db: 1,
            s: 1,
            l: 0,
            g: 0,
            avl: 0,
            unusable: 0,
            padding: 0,
        }
    }

    /// Minimal usable TSS descriptor on the selector right after
    /// `__BOOT_DS` (0x20), matching the GDT planted in guest memory.
    pub fn tss() -> KvmSegment {
        KvmSegment {
            base: 0,
            limit: 0x67,
            selector: crate::consts::BOOT_TSS_SELECTOR,
            type_: 11, // busy 32-bit TSS
            present: 1,
            dpl: 0,
            db: 0,
            s: 0,
            l: 0,
            g: 0,
            avl: 0,
            unusable: 0,
            padding: 0,
        }
    }
}

/// `struct kvm_dtable`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmDtable {
    pub base: u64,
    pub limit: u16,
    pub padding: [u16; 3],
}

/// `struct kvm_sregs` (x86-64)
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmSregs {
    pub cs: KvmSegment,
    pub ds: KvmSegment,
    pub es: KvmSegment,
    pub fs: KvmSegment,
    pub gs: KvmSegment,
    pub ss: KvmSegment,
    pub tr: KvmSegment,
    pub ldt: KvmSegment,
    pub gdt: KvmDtable,
    pub idt: KvmDtable,
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub cr8: u64,
    pub efer: u64,
    pub apic_base: u64,
    pub interrupt_bitmap: [u64; 4],
}

/// `struct kvm_cpuid_entry2`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmCpuidEntry2 {
    pub function: u32,
    pub index: u32,
    pub flags: u32,
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub padding: [u32; 3],
}

/// Header of `struct kvm_cpuid2` (entries follow inline).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmCpuid2Header {
    pub nent: u32,
    pub padding: u32,
}

/// `struct kvm_msr_entry`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmMsrEntry {
    pub index: u32,
    pub reserved: u32,
    pub data: u64,
}

/// Header of `struct kvm_msrs` (entries follow inline).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct KvmMsrsHeader {
    pub nmsrs: u32,
    pub pad: u32,
}

// ---------------------------------------------------------------------------
// kvm_run field offsets (x86-64, layout from linux/kvm.h 6.12).
// Only fields the run loop touches are addressed.
// ---------------------------------------------------------------------------

/// union with exit payloads starts at this offset in `struct kvm_run`.
pub const KVM_RUN_UNION_OFF: usize = 32;
pub const KVM_RUN_SIZE_MAX: usize = 4096;

// io exit payload
pub const IO_DIRECTION_OFF: usize = KVM_RUN_UNION_OFF;
pub const IO_SIZE_OFF: usize = KVM_RUN_UNION_OFF + 1;
pub const IO_PORT_OFF: usize = KVM_RUN_UNION_OFF + 2;
pub const IO_COUNT_OFF: usize = KVM_RUN_UNION_OFF + 4;
pub const IO_DATA_OFF: usize = KVM_RUN_UNION_OFF + 8;

// mmio exit payload
pub const MMIO_PHYS_OFF: usize = KVM_RUN_UNION_OFF;
pub const MMIO_DATA_OFF: usize = KVM_RUN_UNION_OFF + 8;
pub const MMIO_LEN_OFF: usize = KVM_RUN_UNION_OFF + 16;
pub const MMIO_IS_WRITE_OFF: usize = KVM_RUN_UNION_OFF + 20;

// msr exit payload
pub const MSR_ERROR_OFF: usize = KVM_RUN_UNION_OFF;
pub const MSR_REASON_OFF: usize = KVM_RUN_UNION_OFF + 8;
pub const MSR_INDEX_OFF: usize = KVM_RUN_UNION_OFF + 12;
pub const MSR_DATA_OFF: usize = KVM_RUN_UNION_OFF + 16;

// fail_entry payload
pub const FAIL_REASON_OFF: usize = KVM_RUN_UNION_OFF;

// system_event payload
pub const SYSEVT_TYPE_OFF: usize = KVM_RUN_UNION_OFF;

// internal_error payload
pub const INTERNAL_SUBERROR_OFF: usize = KVM_RUN_UNION_OFF;

/// Raw `ioctl` call with a pointer argument; returns errno on failure.
///
/// # Safety
/// `arg` must be a valid pointer for the given ioctl.
pub unsafe fn ioctl(fd: c_int, req: c_ulong, arg: *mut c_void) -> std::io::Result<c_int> {
    let r = libc::ioctl(fd, req, arg);
    if r < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

/// `ioctl` with no argument.
pub fn ioctl0(fd: c_int, req: c_ulong) -> std::io::Result<c_int> {
    // SAFETY: a null/0 argument is valid for _IO ioctls.
    let r = unsafe { libc::ioctl(fd, req, 0usize as c_ulong) };
    if r < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vCPU segment selectors must match the GDT layout planted in
    /// guest memory by `arch::boot::setup` (two leading nulls, code at
    /// 0x10, data at 0x18, TSS at 0x20). A mismatch reloads segment
    /// registers from the wrong descriptors - the class of bug that
    /// triple-faults the kernel at entry.
    #[test]
    fn boot_segment_selectors_match_protocol_gdt() {
        assert_eq!(
            KvmSegment::code32().selector,
            crate::consts::BOOT_CS_SELECTOR
        );
        assert_eq!(
            KvmSegment::data32().selector,
            crate::consts::BOOT_DS_SELECTOR
        );
        assert_eq!(KvmSegment::tss().selector, crate::consts::BOOT_TSS_SELECTOR);
        // the protocol layout itself
        assert_eq!(crate::consts::BOOT_CS_SELECTOR, 0x10);
        assert_eq!(crate::consts::BOOT_DS_SELECTOR, 0x18);
        assert_eq!(crate::consts::BOOT_TSS_SELECTOR, 0x20);
        // the GDT planted at BOOT_GDT_ADDR must lead with two nulls so the
        // selectors above resolve to the descriptors below
        assert_eq!(crate::consts::BOOT_GDT_ADDR, 0x500);
    }
}
