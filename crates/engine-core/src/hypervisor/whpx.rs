//! WHPX backend (Windows Hypervisor Platform) - preview.
//!
//! Mirrors the KVM backend's contract with hand-declared FFI so the crate
//! needs no Windows-specific dependencies. Runtime status: the device
//! model and run loop are shared with the KVM path; the userspace interrupt
//! controller wiring is still being validated on Windows runners - treat
//! this backend as preview quality.

#![allow(non_snake_case)]

use crate::error::{CoreError, Result};
use crate::hypervisor::{ExitReply, Hypervisor, Vcpu, VcpuExit};
use std::os::raw::c_void;
use std::sync::{Arc, Mutex};

type Handle = *mut c_void;
type Hresult = i32;

// property codes
const WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT: u32 = 0x1;
const WHV_PARTITION_PROPERTY_CODE_EXTENDED_VM_EXITS: u32 = 0x6;

// extended VM exits
const WHV_EXTENDED_VM_EXITS_UNIMPLEMENTED_MSRS: u64 = 1;

// exit reasons
const WHV_RUN_VP_EXIT_REASON_NONE: u32 = 0;
const WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS: u32 = 1;
const WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS: u32 = 2;
const WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION: u32 = 4;
const WHV_RUN_VP_EXIT_REASON_INVALID_VP_REGISTER_VALUE: u32 = 5;
const WHV_RUN_VP_EXIT_REASON_UNSUPPORTED_FEATURE: u32 = 6;
const WHV_RUN_VP_EXIT_REASON_X64_MSR_ACCESS: u32 = 11;
const WHV_RUN_VP_EXIT_REASON_X64_HALT: u32 = 14;
const WHV_RUN_VP_EXIT_REASON_X64_INTERRUPTION_DELIVERABLE: u32 = 17;
const WHV_RUN_VP_EXIT_REASON_CANCELED: u32 = 0x1002;

// register names used for boot state
const WHV_X64_REGISTER_RIP: u32 = 0x0000_0000;
const WHV_X64_REGISTER_RFLAGS: u32 = 0x0000_0001;
const WHV_X64_REGISTER_RSI: u32 = 0x0000_0002;
const WHV_X64_REGISTER_GDTR: u32 = 0x0000_0003;
const WHV_X64_REGISTER_SEGMENT_CS: u32 = 0x0000_0004;
const WHV_X64_REGISTER_SEGMENT_DS: u32 = 0x0000_0005;
const WHV_X64_REGISTER_SEGMENT_ES: u32 = 0x0000_0006;
const WHV_X64_REGISTER_SEGMENT_FS: u32 = 0x0000_0007;
const WHV_X64_REGISTER_SEGMENT_GS: u32 = 0x0000_0008;
const WHV_X64_REGISTER_SEGMENT_SS: u32 = 0x0000_0009;
const WHV_X64_REGISTER_SEGMENT_TR: u32 = 0x0000_000A;
const WHV_X64_REGISTER_SEGMENT_LDTR: u32 = 0x0000_000B;
const WHV_X64_REGISTER_CR0: u32 = 0x0000_000C;
const WHV_X64_REGISTER_CR4: u32 = 0x0000_000D;
const WHV_X64_REGISTER_CR8: u32 = 0x0000_000E;
const WHV_X64_REGISTER_EFER: u32 = 0x0000_000F;
const WHV_X64_REGISTER_IDTR: u32 = 0x0000_0010;

/// Segment attribute word (descriptor bytes 5..6): present, DPL 0.
/// Code: S=1, exec/read/accessed, 32-bit, granularity.
const SEG_ATTR_CODE32: u32 = 0xC09B;
/// Data: S=1, read/write/accessed, 32-bit, granularity.
const SEG_ATTR_DATA32: u32 = 0xC093;
/// System segment: busy 32-bit TSS.
const SEG_ATTR_TSS32: u32 = 0x408B;

/// IO port access exit payload.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvIoPortAccess {
    port: u16,
    direction: u8, // 0 = in, 1 = out
    access_size: u8,
    _padding: [u8; 2],
    instruction: WhvX64Instruction,
    value: u32,
    _padding2: [u8; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvX64Instruction {
    segments: [WhvSegment; 6],
    rip: u64,
    rflags: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvSegment {
    base: u64,
    selector: u16,
    limit: u32,
    attributes: u32,
}

/// Memory access exit payload.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvMemoryAccess {
    gpa: u64,
    access_info: u32, // bits 0..3 type, 4..7 size
}

/// MSR access exit payload.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvMsrAccess {
    write: i32,
    _reserved: i32,
    index: u32,
    value: u64,
}

/// The run exit context (fixed 256-byte head covering the used variants).
#[repr(C, align(8))]
struct WhvExitContext {
    reason: u32,
    _reserved: u32,
    v: [u8; 248], // union payloads
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhvRegisterValue {
    value128: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WhvRegisterNameValue {
    name: u32,
    value: WhvRegisterValue,
}

#[link(name = "WinHvPlatform")]
extern "system" {
    fn WHvCreatePartition(partition: *mut Handle) -> Hresult;
    fn WHvSetupPartition(partition: Handle) -> Hresult;
    fn WHvDeletePartition(partition: Handle) -> Hresult;
    fn WHvSetPartitionProperty(
        partition: Handle,
        code: u32,
        value: *const c_void,
        size: u32,
    ) -> Hresult;
    fn WHvMapGpaRange(
        partition: Handle,
        source: *mut c_void,
        guest: u64,
        size: u64,
        flags: u32,
    ) -> Hresult;
    fn WHvCreateVirtualProcessor(partition: Handle, index: u32, flags: u32) -> Hresult;
    fn WHvRunVirtualProcessor(
        partition: Handle,
        index: u32,
        exit: *mut WhvExitContext,
        size: u32,
    ) -> Hresult;
    #[allow(dead_code)]
    fn WHvCancelRunVirtualProcessor(partition: Handle, index: u32, flags: u64) -> Hresult;
    fn WHvSetVirtualProcessorRegisters(
        partition: Handle,
        index: u32,
        names: *const u32,
        count: u32,
        values: *const WhvRegisterValue,
    ) -> Hresult;
}

const GPA_FLAGS_READ_WRITE_EXECUTE: u32 = 0x7;

fn hres(r: Hresult) -> Result<()> {
    if r < 0 {
        Err(CoreError::Hypervisor(format!("WHPX error {r:#010x}")))
    } else {
        Ok(())
    }
}

/// A WHPX-backed partition.
pub struct Whpx {
    partition: Handle,
}

unsafe impl Send for Whpx {}
unsafe impl Sync for Whpx {}

impl Whpx {
    /// Create a partition.
    pub fn new() -> Result<Whpx> {
        let mut h: Handle = std::ptr::null_mut();
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe { WHvCreatePartition(&mut h) })?;
        Ok(Whpx { partition: h })
    }
}

impl Drop for Whpx {
    fn drop(&mut self) {
        // SAFETY: FFI per WinHvPlatform.h.
        let _ = unsafe { WHvDeletePartition(self.partition) };
    }
}

impl Hypervisor for Whpx {
    fn name(&self) -> &'static str {
        "WHPX"
    }

    fn set_user_memory(&mut self, _slot: u32, gpa: u64, size: u64, host: *mut u8) -> Result<()> {
        // SAFETY: FFI per WinHvPlatform.h; host buffer outlives the partition.
        hres(unsafe {
            WHvMapGpaRange(
                self.partition,
                host as *mut c_void,
                gpa,
                size,
                GPA_FLAGS_READ_WRITE_EXECUTE,
            )
        })
    }

    fn create_irqchip(&mut self) -> Result<()> {
        Ok(()) // userspace PIC on Windows
    }

    fn create_pit(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_irq_line(&self, _gsi: u32, _level: bool) -> Result<()> {
        // Preview: line interrupts are injected through the userspace PIC in
        // the machine layer; see runner docs.
        Ok(())
    }

    fn create_vcpu(&mut self, id: u32) -> Result<Box<dyn Vcpu>> {
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe { WHvCreateVirtualProcessor(self.partition, id, 0) })?;
        Ok(Box::new(WhpxVcpu {
            partition: self.partition,
            id,
            ctx: WhvExitContext {
                reason: 0,
                _reserved: 0,
                v: [0; 248],
            },
        }))
    }
}

impl Whpx {
    fn configure(&mut self, vcpu_count: u32) -> Result<()> {
        // SAFETY: FFI per WinHvPlatform.h.
        unsafe {
            let c = vcpu_count;
            hres(WHvSetPartitionProperty(
                self.partition,
                WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT,
                &c as *const u32 as *const c_void,
                4,
            ))?;
            let exits = WHV_EXTENDED_VM_EXITS_UNIMPLEMENTED_MSRS;
            hres(WHvSetPartitionProperty(
                self.partition,
                WHV_PARTITION_PROPERTY_CODE_EXTENDED_VM_EXITS,
                &exits as *const u64 as *const c_void,
                8,
            ))?;
            hres(WHvSetupPartition(self.partition))?;
        }
        Ok(())
    }
}

/// One WHPX virtual processor.
pub struct WhpxVcpu {
    partition: Handle,
    id: u32,
    ctx: WhvExitContext,
}

unsafe impl Send for WhpxVcpu {}

impl WhpxVcpu {
    fn read_io(&self) -> (u16, bool, u8, u32) {
        let io = unsafe { &*(self.ctx.v.as_ptr() as *const WhvIoPortAccess) };
        (io.port, io.direction == 1, io.access_size, io.value)
    }

    fn read_mem(&self) -> (u64, u8, bool) {
        let m = unsafe { &*(self.ctx.v.as_ptr() as *const WhvMemoryAccess) };
        let write = (m.access_info & 0xF) == 1; // write access type
        let size = ((m.access_info >> 4) & 0xF) as u8;
        (m.gpa, size, write)
    }

    fn read_msr(&self) -> (bool, u32, u64) {
        let m = unsafe { &*(self.ctx.v.as_ptr() as *const WhvMsrAccess) };
        (m.write != 0, m.index, m.value)
    }

    fn write_io_reply(&mut self, value: u32) {
        let io = unsafe { &mut *(self.ctx.v.as_mut_ptr() as *mut WhvIoPortAccess) };
        io.value = value;
    }
}

impl Vcpu for WhpxVcpu {
    fn id(&self) -> u32 {
        self.id
    }

    fn run(&mut self, reply: ExitReply) -> Result<VcpuExit> {
        if let ExitReply::Value(v) = reply {
            self.write_io_reply(v as u32);
        }
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe { WHvRunVirtualProcessor(self.partition, self.id, &mut self.ctx, 256) })?;
        match self.ctx.reason {
            WHV_RUN_VP_EXIT_REASON_NONE => Ok(VcpuExit::Hlt),
            WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS => {
                let (port, is_write, size, value) = self.read_io();
                if is_write {
                    Ok(VcpuExit::IoOut { port, size, value })
                } else {
                    Ok(VcpuExit::IoIn { port, size })
                }
            }
            WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS => {
                let (gpa, size, write) = self.read_mem();
                if write {
                    Ok(VcpuExit::MmioWrite {
                        gpa,
                        size,
                        value: 0,
                    })
                } else {
                    Ok(VcpuExit::MmioRead { gpa, size })
                }
            }
            WHV_RUN_VP_EXIT_REASON_X64_MSR_ACCESS => {
                let (write, index, value) = self.read_msr();
                if write {
                    Ok(VcpuExit::Wrmsr { msr: index, value })
                } else {
                    Ok(VcpuExit::Rdmsr { msr: index })
                }
            }
            WHV_RUN_VP_EXIT_REASON_X64_HALT => Ok(VcpuExit::Hlt),
            WHV_RUN_VP_EXIT_REASON_CANCELED => Ok(VcpuExit::Interrupted),
            WHV_RUN_VP_EXIT_REASON_X64_INTERRUPTION_DELIVERABLE => Ok(VcpuExit::IrqWindow),
            WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION
            | WHV_RUN_VP_EXIT_REASON_INVALID_VP_REGISTER_VALUE
            | WHV_RUN_VP_EXIT_REASON_UNSUPPORTED_FEATURE => Ok(VcpuExit::Shutdown),
            other => Err(CoreError::Hypervisor(format!(
                "unhandled WHPX exit reason {other}"
            ))),
        }
    }

    fn set_boot_state(&mut self, rip: u64, rsi: u64, gdt_base: u64, gdt_len: u16) -> Result<()> {
        // Segment selectors must match the GDT layout planted in guest
        // memory by `arch::boot::setup` (code at 0x10, data at 0x18, TSS at
        // 0x20), and data segments must carry data attributes - a code
        // attribute on SS is an invalid register value in WHPX.
        let cs = seg(crate::consts::BOOT_CS_SELECTOR, SEG_ATTR_CODE32);
        let ds = seg(crate::consts::BOOT_DS_SELECTOR, SEG_ATTR_DATA32);
        let tr = seg(crate::consts::BOOT_TSS_SELECTOR, SEG_ATTR_TSS32);
        let mut gdtr = WhvRegisterValue {
            value128: [gdt_base, gdt_len as u64],
        };
        let _ = &mut gdtr;
        let mut regs: Vec<WhvRegisterNameValue> = Vec::new();
        let mut push = |name: u32, v: [u64; 2]| {
            regs.push(WhvRegisterNameValue {
                name,
                value: WhvRegisterValue { value128: v },
            });
        };
        push(WHV_X64_REGISTER_RIP, [rip, 0]);
        push(WHV_X64_REGISTER_RFLAGS, [0x2, 0]);
        push(WHV_X64_REGISTER_RSI, [rsi, 0]);
        push(WHV_X64_REGISTER_GDTR, [gdt_base, gdt_len as u64]);
        push(WHV_X64_REGISTER_IDTR, [0, 0]);
        push(
            WHV_X64_REGISTER_SEGMENT_CS,
            [cs.value128[0], cs.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_DS,
            [ds.value128[0], ds.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_ES,
            [ds.value128[0], ds.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_FS,
            [ds.value128[0], ds.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_GS,
            [ds.value128[0], ds.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_SS,
            [ds.value128[0], ds.value128[1]],
        );
        push(
            WHV_X64_REGISTER_SEGMENT_TR,
            [tr.value128[0], tr.value128[1]],
        );
        push(WHV_X64_REGISTER_SEGMENT_LDTR, [0, 0]);
        push(WHV_X64_REGISTER_CR0, [0x11, 0]);
        push(WHV_X64_REGISTER_CR4, [0, 0]);
        push(WHV_X64_REGISTER_CR8, [0, 0]);
        push(WHV_X64_REGISTER_EFER, [0, 0]);

        let names: Vec<u32> = regs.iter().map(|r| r.name).collect();
        let values: Vec<WhvRegisterValue> = regs.iter().map(|r| r.value).collect();
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe {
            WHvSetVirtualProcessorRegisters(
                self.partition,
                self.id,
                names.as_ptr(),
                names.len() as u32,
                values.as_ptr(),
            )
        })
    }
}

fn seg(selector: u16, attributes: u32) -> WhvRegisterValue {
    let s = WhvSegment {
        base: 0,
        selector,
        limit: 0xFFFFF,
        attributes,
    };
    WhvRegisterValue {
        value128: [
            s.base,
            ((s.limit as u64) & 0xFFFFFF) | ((s.attributes as u64) << 40) | 0x1000000,
        ],
    }
}

/// Wrap a partition in the shared `Hypervisor` handle used by the machine.
pub fn whpx_handle(vcpu_count: u32) -> Result<Arc<Mutex<Box<dyn Hypervisor>>>> {
    let mut h = Whpx::new()?;
    h.configure(vcpu_count)?;
    Ok(Arc::new(Mutex::new(Box::new(h))))
}
