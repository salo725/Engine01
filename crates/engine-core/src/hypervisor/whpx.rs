//! WHPX backend (Windows Hypervisor Platform).
//!
//! The ABI below was cross-checked line by line against Microsoft's own
//! OpenVMM bindings (`vm/whp/src/abi.rs` + `abi/x64.rs`, generated from the
//! Windows SDK's `WinHvPlatform.h`) after the previous hand-written
//! declarations turned out to be largely fictional - wrong exit reasons
//! (MSR is 0x1000, not 11; Canceled is 0x2001, not 0x1002), wrong register
//! names (RIP is 0x10, not 0), wrong property codes (ProcessorCount is
//! 0x1fff, not 0x1) and a wrong union layout (the payloads sit behind the
//! 16-byte `VpContext`, not right after the reason word).
//!
//! Two properties of WHPX shape this backend:
//!
//! * It does **not** advance RIP past an exiting instruction and does not
//!   hand the emulated value to the VMM - a VMM must emulate the faulting
//!   instruction itself. The exit context carries the raw instruction
//!   bytes; we decode the MOV forms the kernel's MMIO accessors emit to
//!   extract the written value, and apply read replies by writing the
//!   destination register and advancing RIP.
//! * It has no in-kernel PIC/PIT (unlike KVM's irqchip): device interrupts
//!   need a userspace 8259A model on the PIO bus plus
//!   [`WHvRequestInterrupt`] injection. That machine-layer work is queued;
//!   until it lands `set_irq_line` is a documented stub, so this backend
//!   compiles and type-checks everywhere but only *runs* meaningfully on
//!   Windows once the PIC lands.
//!
//! Runtime status: ABI-verified, not yet boot-proven on WHPX hardware.

#![allow(non_snake_case)]

use crate::error::{CoreError, Result};
use crate::hypervisor::{ExitReply, Hypervisor, Vcpu, VcpuExit};
use std::os::raw::c_void;

type Handle = *mut c_void;
type Hresult = i32;

// ---- partition property codes (abi.rs) --------------------------------
const WHV_PARTITION_PROPERTY_CODE_EXTENDED_VM_EXITS: u32 = 0x1;
const WHV_PARTITION_PROPERTY_CODE_PROCESSOR_COUNT: u32 = 0x1fff;

// extended VM exits (abi.rs): bit 0 = unimplemented MSRs
const WHV_EXTENDED_VM_EXITS_UNIMPLEMENTED_MSRS: u64 = 1;

// ---- exit reasons (abi/x64.rs) ---------------------------------------
const WHV_RUN_VP_EXIT_REASON_NONE: u32 = 0;
const WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS: u32 = 1;
const WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS: u32 = 2;
const WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION: u32 = 4;
const WHV_RUN_VP_EXIT_REASON_INVALID_VP_REGISTER_VALUE: u32 = 5;
const WHV_RUN_VP_EXIT_REASON_UNSUPPORTED_FEATURE: u32 = 6;
const WHV_RUN_VP_EXIT_REASON_X64_INTERRUPT_WINDOW: u32 = 7;
const WHV_RUN_VP_EXIT_REASON_X64_HALT: u32 = 8;
const WHV_RUN_VP_EXIT_REASON_X64_APIC_EOI: u32 = 9;
const WHV_RUN_VP_EXIT_REASON_X64_MSR_ACCESS: u32 = 0x1000;
const WHV_RUN_VP_EXIT_REASON_CANCELED: u32 = 0x2001;

// ---- register names (abi/x64.rs) --------------------------------------
// (only the names the backend sets or fetches are spelled out; the general
// purpose map Rax..Rdi, R8..R15 = 0x0000..0x000F is covered by `gp_reg`)
const WHV_X64_REGISTER_RAX: u32 = 0x0000;
const WHV_X64_REGISTER_RDX: u32 = 0x0002;
const WHV_X64_REGISTER_RSI: u32 = 0x0006;
const WHV_X64_REGISTER_RIP: u32 = 0x0010;
const WHV_X64_REGISTER_RFLAGS: u32 = 0x0011;
const WHV_X64_REGISTER_ES: u32 = 0x0012;
const WHV_X64_REGISTER_CS: u32 = 0x0013;
const WHV_X64_REGISTER_SS: u32 = 0x0014;
const WHV_X64_REGISTER_DS: u32 = 0x0015;
const WHV_X64_REGISTER_FS: u32 = 0x0016;
const WHV_X64_REGISTER_GS: u32 = 0x0017;
const WHV_X64_REGISTER_LDTR: u32 = 0x0018;
const WHV_X64_REGISTER_TR: u32 = 0x0019;
const WHV_X64_REGISTER_IDTR: u32 = 0x001A;
const WHV_X64_REGISTER_GDTR: u32 = 0x001B;
const WHV_X64_REGISTER_CR0: u32 = 0x001C;
const WHV_X64_REGISTER_CR4: u32 = 0x001F;
const WHV_X64_REGISTER_CR8: u32 = 0x0020;
const WHV_X64_REGISTER_EFER: u32 = 0x2001;

// ---- interrupt-injection registers (WinHvPlatformDefs.h) --------------
/// `WHvRegisterPendingInterruption` (0x80000000): value bits - 0 pending,
/// 1..3 type (0 = interrupt), 4 deliver-error-code, 5..8 instruction
/// length, 9 nested event, 16..31 vector, 32..63 error code.
const WHV_REGISTER_PENDING_INTERRUPTION: u32 = 0x8000_0000;
/// `WHvRegisterDeliverabilityNotifications` (0x80000004): bit 1 arms the
/// interrupt window (exit reason 7 when the guest can take an interrupt
/// of at least the priority in bits 2..5; 0 = any).
const WHV_REGISTER_DELIVERABILITY_NOTIFICATIONS: u32 = 0x8000_0004;
/// `WHvRegisterInternalActivityState` (0x80000005): bit 1 = HaltSuspend.
const WHV_REGISTER_INTERNAL_ACTIVITY_STATE: u32 = 0x8000_0005;

/// General-purpose register name by 0..15 index (Rax..Rdi, R8..R15).
const fn gp_reg(i: u8) -> Option<u32> {
    match i & 0xF {
        0..=15 => Some(i as u32),
        _ => None,
    }
}

/// WHV_MAP_GPA_RANGE flags: read | write | execute.
const GPA_FLAGS_READ_WRITE_EXECUTE: u32 = 0x7;

// ---- struct layouts ---------------------------------------------------

/// `WHV_X64_SEGMENT_REGISTER` (abi/x64.rs).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvSegment {
    base: u64,
    limit: u32,
    selector: u16,
    attributes: u16,
}

/// `WHV_VP_EXIT_CONTEXT` (abi/x64.rs): the per-exit CPU state head that
/// sits between the reason word and the union payloads.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvVpContext {
    execution_state: u16,
    instruction_length_and_cr8: u8,
    reserved: u8,
    reserved2: u32,
    cs: WhvSegment,
    rip: u64,
    rflags: u64,
}

impl WhvVpContext {
    fn instruction_length(&self) -> u8 {
        self.instruction_length_and_cr8 & 0xF
    }
}

/// `WHV_MEMORY_ACCESS_CONTEXT` (abi/x64.rs).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvMemoryAccess {
    instruction_byte_count: u8,
    reserved: [u8; 3],
    instruction_bytes: [u8; 16],
    access_info: u32, // bits 0..1 access type (0 read / 1 write / 2 exec)
    gpa: u64,
    gva: u64,
}

/// `WHV_X64_IO_PORT_ACCESS_CONTEXT` (abi/x64.rs). The port value rides in
/// `Rax`; there is no value field.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvIoPortAccess {
    instruction_byte_count: u8,
    reserved: [u8; 3],
    instruction_bytes: [u8; 16],
    access_info: u32, // bit 0 write, bits 1..3 size, 0x10 string, 0x20 rep
    port: u16,
    reserved2: [u16; 3],
    rax: u64,
    rcx: u64,
    rsi: u64,
    rdi: u64,
    ds: WhvSegment,
    es: WhvSegment,
}

/// `WHV_X64_MSR_ACCESS_CONTEXT` (abi/x64.rs). The MSR value is
/// `Rdx:Rax`; there is no value field.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvMsrAccess {
    access_info: u32, // bit 0 = write
    msr: u32,
    rax: u64,
    rdx: u64,
}

/// `WHV_X64_APIC_EOI_CONTEXT`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvApicEoi {
    interrupt_vector: u8,
}

/// `WHV_X64_UNSUPPORTED_FEATURE_CONTEXT`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct WhvUnsupportedFeature {
    code: u32,
    _pad: u32,
    feature: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
union WhvExitU {
    memory: WhvMemoryAccess,
    io: WhvIoPortAccess,
    msr: WhvMsrAccess,
    apic_eoi: WhvApicEoi,
    unsupported: WhvUnsupportedFeature,
}

/// `WHV_RUN_VP_EXIT_CONTEXT` (abi.rs): reason word, then the per-exit VP
/// state head, then the union. 144 bytes on x64 - the compiler lays this
/// out exactly like the C header, so `size_of` is the context size.
#[repr(C)]
#[derive(Clone, Copy)]
struct WhvExitContext {
    reason: u32,
    reserved: u32,
    vp: WhvVpContext,
    u: WhvExitU,
}

/// `WHV_REGISTER_VALUE`: 16 raw bytes; every register kind packs itself
/// into these two qwords (see the encoding helpers below).
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct WhvRegValue([u8; 16]);

impl WhvRegValue {
    fn u64(v: u64) -> WhvRegValue {
        let mut r = WhvRegValue([0; 16]);
        r.0[..8].copy_from_slice(&v.to_le_bytes());
        r
    }
    /// Segment encoding: `[Base, Limit | Selector<<32 | Attributes<<48]`.
    fn segment(seg: WhvSegment) -> WhvRegValue {
        let mut r = WhvRegValue([0; 16]);
        r.0[..8].copy_from_slice(&seg.base.to_le_bytes());
        let tail = seg.limit as u64 | (seg.selector as u64) << 32 | (seg.attributes as u64) << 48;
        r.0[8..].copy_from_slice(&tail.to_le_bytes());
        r
    }
    /// Table (GDTR/IDTR) encoding: `[Limit<<48, Base]` - the C struct is
    /// `{Pad:[u16;3], Limit:u16, Base:u64}`.
    fn table(base: u64, limit: u16) -> WhvRegValue {
        let mut r = WhvRegValue([0; 16]);
        r.0[..8].copy_from_slice(&((limit as u64) << 48).to_le_bytes());
        r.0[8..].copy_from_slice(&base.to_le_bytes());
        r
    }
}

// The link attribute only applies on Windows hosts; on other hosts the
// backend is compiled for its tests (the decoder, the layout checks) but
// unreachable from the machine wiring, so dead-code elimination drops
// the FFI references and nothing tries to resolve WinHvPlatform.lib.
#[cfg_attr(target_os = "windows", link(name = "WinHvPlatform"))]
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
    fn WHvCancelRunVirtualProcessor(partition: Handle, index: u32, flags: u32) -> Hresult;
    fn WHvGetVirtualProcessorRegisters(
        partition: Handle,
        index: u32,
        names: *const u32,
        count: u32,
        values: *mut WhvRegValue,
    ) -> Hresult;
    fn WHvSetVirtualProcessorRegisters(
        partition: Handle,
        index: u32,
        names: *const u32,
        count: u32,
        values: *const WhvRegValue,
    ) -> Hresult;
    fn WHvGetCapability(
        code: u32,
        buffer: *mut c_void,
        buffer_size: u32,
        written: *mut u32,
    ) -> Hresult;
}

/// Whether the Windows hypervisor is running on this host
/// (`WHvCapabilityCodeHypervisorPresent`). `Err` carries the HRESULT as
/// `#010x` text when the platform itself cannot be asked.
pub(crate) fn hypervisor_present() -> std::result::Result<bool, String> {
    const WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT: u32 = 0;
    let mut value: u32 = 0;
    let mut written: u32 = 0;
    // SAFETY: FFI per WinHvPlatform.h; the buffer is a live u32 of the
    // documented size (sizeof(BOOL)).
    let hr = unsafe {
        WHvGetCapability(
            WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT,
            &mut value as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
            &mut written,
        )
    };
    if hr < 0 {
        return Err(format!("{hr:#010x}"));
    }
    Ok(value != 0)
}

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
        // No in-kernel PIC on WHPX; interrupts need the machine-layer 8259A
        // model plus WHvRequestInterrupt injection (queued machine work).
        Ok(())
    }

    fn create_pit(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_irq_line(&self, _gsi: u32, _level: bool) -> Result<()> {
        // Queued machine-layer work: a userspace 8259A on the PIO bus feeds
        // WHvRequestInterrupt (vector from the guest-programmed PIC state).
        // Until then device interrupts do not reach the guest on WHPX.
        Ok(())
    }

    fn create_vcpu(&mut self, id: u32) -> Result<Box<dyn Vcpu>> {
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe { WHvCreateVirtualProcessor(self.partition, id, 0) })?;
        Ok(Box::new(WhpxVcpu::new(self.partition, id)))
    }

    fn configure(&mut self, vcpu_count: u32) -> Result<()> {
        // Properties must be set before WHvSetupPartition, which must
        // happen before mapping memory or creating processors.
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

    fn kick(&self, vp: u32) {
        // Wakes a vCPU blocked in WHvRunVirtualProcessor: the call returns
        // with a Canceled exit, the loop re-runs and drains queues.
        // SAFETY: FFI per WinHvPlatform.h; id must be a created VP index.
        let _ = unsafe { WHvCancelRunVirtualProcessor(self.partition, vp, 0) };
    }
}

/// One WHPX virtual processor.
pub struct WhpxVcpu {
    partition: Handle,
    id: u32,
    ctx: WhvExitContext,
    /// A read exit awaiting its reply: write the destination register and
    /// advance RIP once the machine answers.
    pending: Option<PendingReply>,
    /// An armed userspace-PIC claim (see [`Vcpu::inject_irq`]).
    pic_claim: Option<crate::hypervisor::PicClaim>,
    /// The VP exited on `HLT` and sits in halt-suspend until an event.
    halted: bool,
}

enum PendingReply {
    /// `IN`: value -> Rax (masked), RIP += len.
    Io { len: u8 },
    /// MMIO load: value -> decoded register (masked), RIP += len.
    Mmio { reg: u32, size: u8, len: u8 },
    /// `RDMSR`: value -> Rdx:Rax, RIP += len.
    Msr { len: u8 },
}

unsafe impl Send for WhpxVcpu {}

impl WhpxVcpu {
    fn new(partition: Handle, id: u32) -> WhpxVcpu {
        WhpxVcpu {
            partition,
            id,
            ctx: WhvExitContext {
                reason: 0,
                reserved: 0,
                vp: WhvVpContext {
                    execution_state: 0,
                    instruction_length_and_cr8: 0,
                    reserved: 0,
                    reserved2: 0,
                    cs: WhvSegment {
                        base: 0,
                        limit: 0,
                        selector: 0,
                        attributes: 0,
                    },
                    rip: 0,
                    rflags: 0,
                },
                u: WhvExitU {
                    memory: WhvMemoryAccess {
                        instruction_byte_count: 0,
                        reserved: [0; 3],
                        instruction_bytes: [0; 16],
                        access_info: 0,
                        gpa: 0,
                        gva: 0,
                    },
                },
            },
            pending: None,
            pic_claim: None,
            halted: false,
        }
    }

    /// Can the VP take a PIC interrupt right now? IF (rflags bit 9) set,
    /// no interruption already pending (execution-state bit 6). The
    /// deliverability window covers the blocked case.
    fn pic_deliverable(vp: &WhvVpContext) -> bool {
        vp.rflags & 0x200 != 0 && vp.execution_state & 0x40 == 0
    }

    /// Apply an armed PIC claim: claim the vector and queue it on the
    /// pending-interruption register (QEMU's non-irqchip WHPX path -
    /// `target/i386/whpx/whpx-all.c` `whpx_vcpu_pre_run`), or arm the
    /// interrupt window when the guest cannot take it yet.
    fn pic_injection(&mut self) -> Result<()> {
        let Some(claim) = self.pic_claim.take() else {
            return Ok(());
        };
        if Self::pic_deliverable(&self.ctx.vp) {
            if let Some(vector) = claim() {
                // pending | type=interrupt (0) | vector
                let reg = 1u64 | ((vector as u64) << 16);
                self.set_regs(&[(WHV_REGISTER_PENDING_INTERRUPTION, reg)])?;
                if self.halted {
                    // a suspended VP stays halted until the bit clears -
                    // QEMU's whpx_vcpu_kick_out_of_hlt
                    let cur = self.get_regs(&[WHV_REGISTER_INTERNAL_ACTIVITY_STATE])?[0];
                    self.set_regs(&[(WHV_REGISTER_INTERNAL_ACTIVITY_STATE, cur & !0x2)])?;
                }
            }
            // claim() = None: the line dropped before delivery (spurious);
            // nothing to inject - the machine re-arms on its next pass
        } else {
            // blocked (IF clear or an interruption already queued): arm
            // the window so exit reason 7 re-drives the loop when the
            // guest opens up
            self.set_regs(&[(WHV_REGISTER_DELIVERABILITY_NOTIFICATIONS, 0x2)])?;
            self.pic_claim = Some(claim);
        }
        Ok(())
    }

    fn set_regs(&mut self, pairs: &[(u32, u64)]) -> Result<()> {
        let names: Vec<u32> = pairs.iter().map(|p| p.0).collect();
        let values: Vec<WhvRegValue> = pairs.iter().map(|p| WhvRegValue::u64(p.1)).collect();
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

    fn get_regs(&mut self, names: &[u32]) -> Result<Vec<u64>> {
        let mut values = vec![WhvRegValue::default(); names.len()];
        // SAFETY: FFI per WinHvPlatform.h.
        hres(unsafe {
            WHvGetVirtualProcessorRegisters(
                self.partition,
                self.id,
                names.as_ptr(),
                names.len() as u32,
                values.as_mut_ptr(),
            )
        })?;
        Ok(values
            .into_iter()
            .map(|v| u64::from_le_bytes(v.0[..8].try_into().unwrap()))
            .collect())
    }

    /// Apply a pending read reply: destination register + RIP advance.
    fn apply_reply(&mut self, value: u64) -> Result<()> {
        match self.pending.take() {
            Some(PendingReply::Io { len }) => {
                let next = self.ctx.vp.rip.wrapping_add(len as u64);
                self.set_regs(&[(WHV_X64_REGISTER_RAX, value), (WHV_X64_REGISTER_RIP, next)])
            }
            Some(PendingReply::Mmio { reg, size, len }) => {
                let masked = mask_value(value, size);
                let next = self.ctx.vp.rip.wrapping_add(len as u64);
                self.set_regs(&[(reg, masked), (WHV_X64_REGISTER_RIP, next)])
            }
            Some(PendingReply::Msr { len }) => {
                let next = self.ctx.vp.rip.wrapping_add(len as u64);
                self.set_regs(&[
                    (WHV_X64_REGISTER_RAX, value & 0xFFFF_FFFF),
                    (WHV_X64_REGISTER_RDX, (value >> 32) & 0xFFFF_FFFF),
                    (WHV_X64_REGISTER_RIP, next),
                ])
            }
            None => Ok(()),
        }
    }

    /// Advance RIP past a completed write exit (no reply value needed).
    fn advance_rip(&mut self) -> Result<()> {
        let next = self
            .ctx
            .vp
            .rip
            .wrapping_add(self.ctx.vp.instruction_length() as u64);
        self.set_regs(&[(WHV_X64_REGISTER_RIP, next)])
    }

    /// IO port access: the value rides in Rax; size and direction in
    /// AccessInfo.
    fn io_exit(&mut self) -> Result<VcpuExit> {
        // SAFETY: the context holds an IoPortAccess for this reason.
        let io = unsafe { self.ctx.u.io };
        let is_write = io.access_info & 1 != 0;
        let size = ((io.access_info >> 1) & 0x7) as u8;
        if is_write {
            let value = mask_value(io.rax, size);
            self.advance_rip()?;
            Ok(VcpuExit::IoOut {
                port: io.port,
                size,
                value: value as u32,
            })
        } else {
            self.pending = Some(PendingReply::Io {
                len: io.instruction_byte_count,
            });
            Ok(VcpuExit::IoIn {
                port: io.port,
                size,
            })
        }
    }

    /// Memory access: WHPX hands the faulting instruction bytes and the
    /// GPA, but not the value - decode the kernel's MOV forms to extract
    /// the store value (fetching the source register), and remember the
    /// destination register for loads.
    fn mmio_exit(&mut self) -> Result<VcpuExit> {
        // SAFETY: the context holds a MemoryAccess for this reason.
        let m = unsafe { self.ctx.u.memory };
        let is_write = (m.access_info & 3) == 1; // 0 read / 1 write / 2 exec
        let count = m.instruction_byte_count.min(16) as usize;
        let bytes = &m.instruction_bytes[..count];
        match decode_mov(bytes) {
            Some(Decoded::Store { reg, size }) if is_write => {
                let regname = gp_reg(reg)
                    .ok_or_else(|| CoreError::Hypervisor(format!("bad register index {reg}")))?;
                let src = self.get_regs(&[regname])?[0];
                let value = mask_value(src, size);
                self.advance_rip()?;
                Ok(VcpuExit::MmioWrite {
                    gpa: m.gpa,
                    size,
                    value,
                })
            }
            Some(Decoded::StoreImm { value, size }) if is_write => {
                self.advance_rip()?;
                Ok(VcpuExit::MmioWrite {
                    gpa: m.gpa,
                    size,
                    value,
                })
            }
            Some(Decoded::Load { reg, size }) if !is_write => {
                let regname = gp_reg(reg)
                    .ok_or_else(|| CoreError::Hypervisor(format!("bad register index {reg}")))?;
                self.pending = Some(PendingReply::Mmio {
                    reg: regname,
                    size,
                    len: m.instruction_byte_count,
                });
                Ok(VcpuExit::MmioRead { gpa: m.gpa, size })
            }
            // a decode whose direction disagrees with the exit, or an
            // undecodable form: surface the bytes so a runtime test shows
            // exactly what to add
            _ => Err(CoreError::Hypervisor(format!(
                "WHPX: bad MMIO instruction at gpa {:#x} ({}): {}",
                m.gpa,
                if is_write { "store" } else { "load" },
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            ))),
        }
    }

    /// MSR access: value is Rdx:Rax for writes.
    fn msr_exit(&mut self) -> Result<VcpuExit> {
        // SAFETY: the context holds an MsrAccess for this reason.
        let m = unsafe { self.ctx.u.msr };
        let is_write = m.access_info & 1 != 0;
        if is_write {
            self.advance_rip()?;
            Ok(VcpuExit::Wrmsr {
                msr: m.msr,
                value: (m.rdx << 32) | (m.rax & 0xFFFF_FFFF),
            })
        } else {
            self.pending = Some(PendingReply::Msr {
                len: self.ctx.vp.instruction_length(),
            });
            Ok(VcpuExit::Rdmsr { msr: m.msr })
        }
    }
}

/// A decoded MOV to/from memory (the only forms the kernel's MMIO
/// accessors emit; anything else surfaces as an error carrying the raw
/// bytes so a runtime test shows exactly what to add).
enum Decoded {
    /// `MOV r/m, reg`: store `size` bytes from register `reg` (0..15).
    Store { reg: u8, size: u8 },
    /// `MOV r/m, imm`: store the immediate.
    StoreImm { value: u64, size: u8 },
    /// `MOV reg, r/m`: load `size` bytes into register `reg` (0..15).
    Load { reg: u8, size: u8 },
}

/// Decode the MOV store/load forms:
///
/// * `88 /r` MOV r/m8, r8      * `8A /r` MOV r8, r/m8
/// * `89 /r` MOV r/m16/32/64, r * `8B /r` MOV r16/32/64, r/m
/// * `C6 /0 ib` MOV r/m8, imm8  * `C7 /0 id` MOV r/m16/32/64, imm
///
/// REX prefixes (40..4F) extend registers (R) and width (W); 0x66 selects
/// 16-bit operands. The register operand lives in the ModRM `reg` field
/// plus REX.R; for stores it is the source, for loads the destination.
fn decode_mov(bytes: &[u8]) -> Option<Decoded> {
    let mut i = 0;
    let mut rex_r = false;
    let mut rex_w = false;
    let mut op66 = false;
    // prefixes
    while i < bytes.len() {
        match bytes[i] {
            0x40..=0x4F => {
                rex_w |= bytes[i] & 0x08 != 0;
                rex_r |= bytes[i] & 0x04 != 0;
            }
            0x66 => op66 = true,
            // segment overrides / address size / LOCK: legal before MOV
            0x26 | 0x2E | 0x36 | 0x3E | 0x64 | 0x65 | 0x67 | 0xF0 => {}
            _ => break,
        }
        i += 1;
    }
    let op = *bytes.get(i)?;
    i += 1;
    let modrm = *bytes.get(i)?;
    let (mode, reg) = (modrm >> 6, (modrm >> 3) & 7);
    if mode == 3 {
        return None; // register-to-register: not an MMIO fault
    }
    let reg = reg + if rex_r { 8 } else { 0 };
    match op {
        0x88 => Some(Decoded::Store { reg, size: 1 }),
        0x89 => Some(Decoded::Store {
            reg,
            size: if rex_w {
                8
            } else if op66 {
                2
            } else {
                4
            },
        }),
        0x8A => Some(Decoded::Load { reg, size: 1 }),
        0x8B => Some(Decoded::Load {
            reg,
            size: if rex_w {
                8
            } else if op66 {
                2
            } else {
                4
            },
        }),
        0xC6 | 0xC7 => {
            // immediate store: skip ModRM + SIB/disp, then read the imm
            i += 1;
            let rm = modrm & 7;
            if rm == 4 {
                i += 1; // SIB byte
            }
            match mode {
                1 => i += 1, // disp8
                2 => i += 4, // disp32
                _ => {
                    if rm == 5 {
                        i += 4 // RIP-relative / absolute disp32
                    }
                }
            }
            let imm_size = if op == 0xC6 {
                1
            } else if op66 {
                2
            } else {
                4
            };
            let size = if op == 0xC6 {
                1
            } else if rex_w {
                8
            } else if op66 {
                2
            } else {
                4
            };
            let mut v: u64 = 0;
            for k in 0..imm_size {
                v |= (*bytes.get(i + k)? as u64) << (8 * k);
            }
            // sign-extend to 64 bits, then mask to the operand size (a
            // 64-bit store of a negative imm32 keeps all its ones; an
            // 8-bit store carries only the low byte)
            let shift = 64 - 8 * imm_size;
            let v = ((v << shift) as i64 >> shift) as u64;
            Some(Decoded::StoreImm {
                value: mask_value(v, size),
                size,
            })
        }
        _ => None,
    }
}

/// Keep the low `size` bytes (or sign-extend - writes only carry the low
/// bytes; reads store into the low bytes of a 32-bit register which the
/// CPU zero-extends naturally, and 8/16-bit writes read back masked).
fn mask_value(v: u64, size: u8) -> u64 {
    match size {
        1 => v & 0xFF,
        2 => v & 0xFFFF,
        4 => v & 0xFFFF_FFFF,
        _ => v,
    }
}

impl Vcpu for WhpxVcpu {
    fn id(&self) -> u32 {
        self.id
    }

    fn inject_irq(&mut self, claim: Option<crate::hypervisor::PicClaim>) {
        self.pic_claim = claim;
    }

    fn run(&mut self, reply: ExitReply) -> Result<VcpuExit> {
        if let ExitReply::Value(v) = reply {
            self.apply_reply(v)?;
        }
        // A halted VP with nothing to deliver re-halts immediately on the
        // next run; a brief park keeps that loop from spinning (an armed
        // PIC claim skips the park - it clears the halt on delivery).
        if self.halted && self.pic_claim.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.pic_injection()?;
        // SAFETY: FFI per WinHvPlatform.h; ctx is a valid exit context of
        // exactly size_of::<WhvExitContext>() bytes.
        hres(unsafe {
            WHvRunVirtualProcessor(
                self.partition,
                self.id,
                &mut self.ctx,
                std::mem::size_of::<WhvExitContext>() as u32,
            )
        })?;
        self.halted = self.ctx.reason == WHV_RUN_VP_EXIT_REASON_X64_HALT;
        match self.ctx.reason {
            WHV_RUN_VP_EXIT_REASON_NONE => Ok(VcpuExit::Hlt),
            WHV_RUN_VP_EXIT_REASON_X64_IO_PORT_ACCESS => self.io_exit(),
            WHV_RUN_VP_EXIT_REASON_MEMORY_ACCESS => self.mmio_exit(),
            WHV_RUN_VP_EXIT_REASON_X64_MSR_ACCESS => self.msr_exit(),
            WHV_RUN_VP_EXIT_REASON_X64_HALT => Ok(VcpuExit::Hlt),
            WHV_RUN_VP_EXIT_REASON_X64_INTERRUPT_WINDOW => Ok(VcpuExit::IrqWindow),
            WHV_RUN_VP_EXIT_REASON_X64_APIC_EOI => Ok(VcpuExit::IrqWindow),
            WHV_RUN_VP_EXIT_REASON_CANCELED => Ok(VcpuExit::Interrupted),
            WHV_RUN_VP_EXIT_REASON_UNRECOVERABLE_EXCEPTION
            | WHV_RUN_VP_EXIT_REASON_INVALID_VP_REGISTER_VALUE => Ok(VcpuExit::Shutdown),
            WHV_RUN_VP_EXIT_REASON_UNSUPPORTED_FEATURE => {
                // SAFETY: the context holds an UnsupportedFeature payload.
                let u = unsafe { self.ctx.u.unsupported };
                Err(CoreError::Hypervisor(format!(
                    "WHPX: unsupported feature exit (code {:#x}, feature {:#x})",
                    u.code, u.feature
                )))
            }
            other => Err(CoreError::Hypervisor(format!(
                "unhandled WHPX exit reason {other:#x}"
            ))),
        }
    }

    fn set_boot_state(&mut self, rip: u64, rsi: u64, gdt_base: u64, gdt_len: u16) -> Result<()> {
        // Segment selectors must match the GDT layout planted in guest
        // memory by `arch::boot::setup` (code at 0x10, data at 0x18, TSS
        // at 0x20). Attributes: G+D granularity 32-bit, present, DPL 0;
        // code exec/read/accessed (0x9B), data read/write/accessed
        // (0x93), TSS busy 32-bit (0x89).
        let cs = WhvSegment {
            base: 0,
            limit: 0xFFFFF,
            selector: crate::consts::BOOT_CS_SELECTOR,
            attributes: 0xC09B,
        };
        let ds = WhvSegment {
            base: 0,
            limit: 0xFFFFF,
            selector: crate::consts::BOOT_DS_SELECTOR,
            attributes: 0xC093,
        };
        let tr = WhvSegment {
            base: 0,
            limit: 0xFFFFF,
            selector: crate::consts::BOOT_TSS_SELECTOR,
            attributes: 0xC089,
        };
        // (name, value) pairs; table registers use the [Limit<<48, Base]
        // encoding, segments the {Base, Limit|Sel<<32|Attr<<48} form.
        let names: Vec<u32> = vec![
            WHV_X64_REGISTER_RIP,
            WHV_X64_REGISTER_RFLAGS,
            WHV_X64_REGISTER_RSI,
            WHV_X64_REGISTER_GDTR,
            WHV_X64_REGISTER_IDTR,
            WHV_X64_REGISTER_CS,
            WHV_X64_REGISTER_SS,
            WHV_X64_REGISTER_DS,
            WHV_X64_REGISTER_ES,
            WHV_X64_REGISTER_FS,
            WHV_X64_REGISTER_GS,
            WHV_X64_REGISTER_TR,
            WHV_X64_REGISTER_LDTR,
            WHV_X64_REGISTER_CR0,
            WHV_X64_REGISTER_CR4,
            WHV_X64_REGISTER_CR8,
            WHV_X64_REGISTER_EFER,
        ];
        let values: Vec<WhvRegValue> = vec![
            WhvRegValue::u64(rip),
            WhvRegValue::u64(0x2), // bit 1 reserved, always set
            WhvRegValue::u64(rsi),
            WhvRegValue::table(gdt_base, gdt_len),
            WhvRegValue::table(0, 0),
            WhvRegValue::segment(cs),
            WhvRegValue::segment(ds),
            WhvRegValue::segment(ds),
            WhvRegValue::segment(ds),
            WhvRegValue::segment(ds),
            WhvRegValue::segment(ds),
            WhvRegValue::segment(tr),
            WhvRegValue::segment(WhvSegment {
                base: 0,
                limit: 0,
                selector: 0,
                attributes: 0x82, // LDT, not present
            }),
            WhvRegValue::u64(0x11), // PE | ET
            WhvRegValue::u64(0),
            WhvRegValue::u64(0),
            WhvRegValue::u64(0), // 32-bit protected-mode entry
        ];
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

/// Build the shared `Hypervisor` handle for the machine layer.
pub fn whpx_handle() -> Result<Box<dyn Hypervisor>> {
    // `configure` (properties + WHvSetupPartition) runs through the trait
    // method once the machine knows the vCPU count.
    Ok(Box::new(Whpx::new()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The injection guard: IF (rflags bit 9) must be set and no
    /// interruption may already be pending (execution-state bit 6).
    #[test]
    fn pic_delivery_guard() {
        let vp = |rflags: u64, execution_state: u16| WhvVpContext {
            execution_state,
            instruction_length_and_cr8: 0,
            reserved: 0,
            reserved2: 0,
            cs: WhvSegment {
                base: 0,
                limit: 0,
                selector: 0,
                attributes: 0,
            },
            rip: 0,
            rflags,
        };
        assert!(!WhpxVcpu::pic_deliverable(&vp(0x2, 0)), "IF clear blocks");
        assert!(WhpxVcpu::pic_deliverable(&vp(0x202, 0)), "IF set delivers");
        assert!(
            !WhpxVcpu::pic_deliverable(&vp(0x202, 0x40)),
            "a pending interruption blocks"
        );
    }

    /// `mov %eax,(%rdx)` = 89 02: 32-bit store from Rax.
    #[test]
    fn decode_store_eax() {
        assert!(matches!(
            decode_mov(&[0x89, 0x02]),
            Some(Decoded::Store { reg: 0, size: 4 })
        ));
    }

    /// `mov %r15,(%rax)` = 4f 89 38: 64-bit store from R15.
    #[test]
    fn decode_store_r64() {
        assert!(matches!(
            decode_mov(&[0x4f, 0x89, 0x38]),
            Some(Decoded::Store { reg: 15, size: 8 })
        ));
    }

    /// `movb %al,(%rdx)` = 88 02: byte store from AL.
    #[test]
    fn decode_store_8bit() {
        assert!(matches!(
            decode_mov(&[0x88, 0x02]),
            Some(Decoded::Store { reg: 0, size: 1 })
        ));
    }

    /// `mov %ax,(%rdx)` = 66 89 02: 16-bit store.
    #[test]
    fn decode_store_16bit() {
        assert!(matches!(
            decode_mov(&[0x66, 0x89, 0x02]),
            Some(Decoded::Store { reg: 0, size: 2 })
        ));
    }

    /// `mov (%rdx),%eax` = 8b 02: 32-bit load into Eax.
    #[test]
    fn decode_load_eax() {
        assert!(matches!(
            decode_mov(&[0x8b, 0x02]),
            Some(Decoded::Load { reg: 0, size: 4 })
        ));
    }

    /// `mov (%rax),%r8d` = 44 8b 00: 32-bit load into R8d.
    #[test]
    fn decode_load_rex() {
        assert!(matches!(
            decode_mov(&[0x44, 0x8b, 0x00]),
            Some(Decoded::Load { reg: 8, size: 4 })
        ));
    }

    /// `movl $0x12345678,(%rdx)` = c7 02 78 56 34 12: imm32 store.
    #[test]
    fn decode_store_imm() {
        assert!(matches!(
            decode_mov(&[0xc7, 0x02, 0x78, 0x56, 0x34, 0x12]),
            Some(Decoded::StoreImm {
                value: 0x1234_5678,
                size: 4
            })
        ));
    }

    /// `movb $0x80,(%rdx)` = c6 02 80: imm8 store - the byte is the full
    /// operand, no sign extension.
    #[test]
    fn decode_store_imm8() {
        assert!(matches!(
            decode_mov(&[0xc6, 0x02, 0x80]),
            Some(Decoded::StoreImm {
                value: 0x80,
                size: 1
            })
        ));
    }

    /// `movq $-1,(%rdx)` = 48 c7 02 ff ff ff ff: imm32 sign-extended to
    /// the full 64-bit operand.
    #[test]
    fn decode_store_imm64_sign_extend() {
        assert!(matches!(
            decode_mov(&[0x48, 0xc7, 0x02, 0xff, 0xff, 0xff, 0xff]),
            Some(Decoded::StoreImm {
                value: u64::MAX,
                size: 8
            })
        ));
    }

    /// Displacement forms the kernel also emits: `mov %eax,0x10(%rdx)`
    /// (89 42 10) and `mov %eax,(%rdx,%rcx,4)` (89 04 8a).
    #[test]
    fn decode_store_with_disp_and_sib() {
        assert!(matches!(
            decode_mov(&[0x89, 0x42, 0x10]),
            Some(Decoded::Store { reg: 0, size: 4 })
        ));
        assert!(matches!(
            decode_mov(&[0x89, 0x04, 0x8a]),
            Some(Decoded::Store { reg: 0, size: 4 })
        ));
    }

    /// ModRM mod==3 (register-to-register) is not an MMIO fault.
    #[test]
    fn decode_register_form_rejected() {
        assert!(decode_mov(&[0x89, 0xc0]).is_none());
    }

    /// Unrelated opcodes surface as None (the exit error prints the bytes).
    #[test]
    fn decode_unknown_rejected() {
        assert!(decode_mov(&[0x0f, 0x01, 0xf0]).is_none());
    }

    /// The two-qword encodings the boot state relies on.
    #[test]
    fn register_encodings() {
        let seg = WhvRegValue::segment(WhvSegment {
            base: 0x1000,
            limit: 0xFFFF,
            selector: 0x10,
            attributes: 0xC09B,
        });
        assert_eq!(u64::from_le_bytes(seg.0[..8].try_into().unwrap()), 0x1000);
        assert_eq!(
            u64::from_le_bytes(seg.0[8..].try_into().unwrap()),
            0xFFFF | (0x10u64 << 32) | (0xC09Bu64 << 48)
        );
        let tbl = WhvRegValue::table(0x9_0000, 0x2F);
        assert_eq!(
            u64::from_le_bytes(tbl.0[..8].try_into().unwrap()),
            0x2Fu64 << 48
        );
        assert_eq!(u64::from_le_bytes(tbl.0[8..].try_into().unwrap()), 0x9_0000);
    }

    /// The exit context must lay out exactly like the C header: reason
    /// word, VP context head (40 bytes), then the union (96 bytes max,
    /// the IO port payload) = 144 total.
    #[test]
    fn exit_context_layout() {
        assert_eq!(std::mem::size_of::<WhvVpContext>(), 40);
        assert_eq!(std::mem::size_of::<WhvIoPortAccess>(), 96);
        assert_eq!(std::mem::size_of::<WhvExitContext>(), 144);
    }
}
