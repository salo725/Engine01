//! Hypervisor abstraction.
//!
//! Two backends implement these traits:
//!
//! * `kvm` (Linux) - talks to `/dev/kvm` directly with hand-written ioctls.
//!   Production backend; validated by the CI boot test on GitHub's
//!   KVM-enabled Ubuntu runners.
//! * `whpx` (Windows) - Windows Hypervisor Platform, preview backend.
//!
//! The backend is deliberately tiny: create a VM, map guest RAM, create
//! vCPUs, raise IRQ lines, and run vCPU loops until they exit on something
//! only userspace can answer (PIO/MMIO/MSR). Everything else - devices, the
//! PCI bus, virtio, networking - is shared userspace code.

#[cfg(feature = "kvm")]
pub mod kvm;

#[cfg(feature = "whpx")]
pub mod whpx;

pub mod availability;

use crate::error::Result;

/// The platform's hypervisor backend: KVM on Linux, WHPX on Windows.
/// Each cfg keeps exactly one expression, so no combination leaves
/// unreachable code behind.
pub fn new_hypervisor() -> Result<Box<dyn Hypervisor>> {
    #[cfg(all(unix, feature = "kvm"))]
    {
        Ok(Box::new(kvm::Kvm::new()?))
    }
    #[cfg(all(windows, feature = "whpx"))]
    {
        whpx::whpx_handle()
    }
    #[cfg(not(any(all(unix, feature = "kvm"), all(windows, feature = "whpx"))))]
    {
        Err(crate::error::CoreError::Unsupported(
            "no hypervisor backend compiled for this platform (Linux: --features kvm, Windows: --features whpx)"
                .into(),
        ))
    }
}

/// A vCPU exit that userspace must resolve before running again.
#[derive(Debug, Clone)]
pub enum VcpuExit {
    /// Guest executed `HLT` (all vCPUs halted => machine is idle).
    Hlt,
    /// Guest wrote to an I/O port. `value` is right-aligned; `size` in bytes.
    IoOut { port: u16, size: u8, value: u32 },
    /// Guest read from an I/O port; answer with [`ExitReply::Value`].
    IoIn { port: u16, size: u8 },
    /// Guest wrote to an MMIO address.
    MmioWrite { gpa: u64, size: u8, value: u64 },
    /// Guest read from an MMIO address; answer with [`ExitReply::Value`].
    MmioRead { gpa: u64, size: u8 },
    /// Guest executed `RDMSR`; answer with [`ExitReply::Value`].
    Rdmsr { msr: u32 },
    /// Guest executed `WRMSR` (accepted; advanced automatically).
    Wrmsr { msr: u32, value: u64 },
    /// Triple fault / reset vector - machine is done.
    Shutdown,
    /// System event (e.g. power-off requested by ACPI).
    SystemEvent(u32),
    /// `KVM_RUN` was interrupted by a signal; re-run.
    Interrupted,
    /// Interrupt-window exit (re-run).
    IrqWindow,
    /// Something we cannot recover from.
    Fail(String),
}

/// Reply to the previous exit.
#[derive(Debug, Clone, Copy, Default)]
pub enum ExitReply {
    #[default]
    None,
    /// Value read on behalf of the guest (IoIn / MmioRead / Rdmsr).
    Value(u64),
}

/// A userspace-PIC interrupt claim: invoked exactly at the CPU's
/// acknowledge cycle - the moment the backend actually injects - and
/// yields the interrupt vector, or `None` if the line dropped before
/// delivery (a spurious raise).
pub type PicClaim = std::sync::Arc<dyn Fn() -> Option<u8> + Send + Sync>;

/// A virtual machine: memory slots, vCPUs and IRQ lines.
pub trait Hypervisor: Send {
    /// Human-readable backend name.
    fn name(&self) -> &'static str;

    /// Map a host buffer at `gpa` into guest physical memory.
    fn set_user_memory(&mut self, slot: u32, gpa: u64, size: u64, host: *mut u8) -> Result<()>;

    /// Create the in-kernel interrupt controller (no-op where the backend
    /// emulates the PIC in userspace).
    fn create_irqchip(&mut self) -> Result<()>;

    /// Tell the backend where it may keep its shadow task state (KVM:
    /// `KVM_SET_TSS_ADDR`). Must be called before the first vCPU run and
    /// must point outside all guest memory slots. Default: not needed.
    fn set_tss_addr(&mut self, _addr: u64) -> Result<()> {
        Ok(())
    }

    /// Create the in-kernel PIT (no-op for userspace backends).
    fn create_pit(&mut self) -> Result<()>;

    /// Set the level of a GSI line.
    fn set_irq_line(&self, gsi: u32, level: bool) -> Result<()>;

    /// Create the vCPU with the given index.
    fn create_vcpu(&mut self, id: u32) -> Result<Box<dyn Vcpu>>;

    /// Optional: enable unimplemented-MSR exits (WHPX).
    fn configure(&mut self, _vcpu_count: u32) -> Result<()> {
        Ok(())
    }

    /// Wake a vCPU blocked inside `run` (WHPX: `WHvCancelRunVirtualProcessor`;
    /// KVM on unix uses `pthread_kill` instead, so the default is a no-op).
    fn kick(&self, _vp: u32) {}
}

/// A virtual CPU.
pub trait Vcpu: Send {
    /// Run until an exit userspace must handle.
    fn run(&mut self, reply: ExitReply) -> Result<VcpuExit>;

    /// Install initial protected-mode register state for kernel entry.
    /// `rip` is the kernel entry, `rsi` points at `struct boot_params`.
    fn set_boot_state(&mut self, rip: u64, rsi: u64, gdt_base: u64, gdt_len: u16) -> Result<()>;

    /// CPU index.
    fn id(&self) -> u32;

    /// Arm a userspace-PIC interrupt (WHPX: the claim is consumed and the
    /// vector injected via the pending-interruption register; a `None`
    /// claim clears any previously armed claim). KVM's in-kernel irqchip
    /// delivers device lines itself, so the default is a no-op.
    fn inject_irq(&mut self, _claim: Option<PicClaim>) {}

    /// Post-mortem register dump after a fatal exit. Returns the RIP so the
    /// caller can also fetch the faulting instruction bytes. Default: no
    /// backend-specific state available.
    fn debug_dump(&self) -> Option<u64> {
        None
    }
}
