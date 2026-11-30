//! KVM backend (Linux).
//!
//! A compact VMM: one VM fd, one vCPU fd per virtual processor, flat guest
//! RAM mapped as (at most) two memory slots, in-kernel PIC/IO-APIC/PIT,
//! and a userspace run loop that answers PIO/MMIO/MSR exits.

mod sys;

use crate::error::{CoreError, Result};
use crate::hypervisor::{ExitReply, Hypervisor, Vcpu, VcpuExit};
use std::fs::{File, OpenOptions};
use std::os::raw::c_void;
use std::os::unix::io::{AsRawFd, FromRawFd};

use sys::*;

/// CR0.PE - enable protected mode for the 32-bit kernel entry.
const X86_CR0_PE: u64 = 0x1;

/// A KVM-backed virtual machine (system fd + VM fd).
pub struct Kvm {
    dev: File,
    vm: File,
    /// Size of the per-vCPU run area (from the system fd).
    run_mmap_size: usize,
    /// The host-supported CPUID leaf set (system-level query), passed to
    /// each vCPU via KVM_SET_CPUID2.
    cpuid_buf: Vec<u8>,
}

impl Kvm {
    /// Create a KVM-backed virtual machine.
    pub fn new() -> Result<Kvm> {
        let dev = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .map_err(|e| {
                CoreError::Hypervisor(format!(
                    "cannot open /dev/kvm: {e} (is the host KVM-enabled? nested virt?)"
                ))
            })?;
        let ver = ioctl0(dev.as_raw_fd(), KVM_GET_API_VERSION)
            .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_API_VERSION: {e}")))?;
        if ver != 12 {
            return Err(CoreError::Hypervisor(format!(
                "unexpected KVM API version {ver} (expected 12)"
            )));
        }
        let vm_fd = ioctl0(dev.as_raw_fd(), KVM_CREATE_VM)
            .map_err(|e| CoreError::Hypervisor(format!("KVM_CREATE_VM: {e}")))?;
        if vm_fd < 0 {
            return Err(CoreError::Hypervisor("KVM_CREATE_VM failed".into()));
        }
        // SAFETY: the fd was freshly created by KVM_CREATE_VM and is now
        // owned by this File.
        let vm = unsafe { File::from_raw_fd(vm_fd) };
        // The run-area size and the supported CPUID are SYSTEM-level
        // ioctls (they must not be called on a VM or vCPU fd - EINVAL).
        let run_mmap_size = ioctl0(dev.as_raw_fd(), KVM_GET_VCPU_MMAP_SIZE)
            .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_VCPU_MMAP_SIZE: {e}")))?
            as usize;
        const MAX_ENTRIES: usize = 256;
        let mut cpuid_buf = vec![
            0u8;
            std::mem::size_of::<KvmCpuid2Header>()
                + MAX_ENTRIES * std::mem::size_of::<KvmCpuidEntry2>()
        ];
        {
            let hdr = cpuid_buf.as_mut_ptr() as *mut KvmCpuid2Header;
            // SAFETY: buffer is MAX_ENTRIES large, so KVM's list always fits.
            unsafe {
                (*hdr).nent = MAX_ENTRIES as u32;
                ioctl(dev.as_raw_fd(), KVM_GET_SUPPORTED_CPUID, hdr.cast())
                    .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_SUPPORTED_CPUID: {e}")))?;
            }
        }
        Ok(Kvm {
            dev,
            vm,
            run_mmap_size,
            cpuid_buf,
        })
    }

    /// Whether the host supports a capability.
    pub fn check_extension(&self, cap: u32) -> bool {
        // SAFETY: KVM_CHECK_EXTENSION takes an integer capability argument.
        let r = unsafe {
            libc::ioctl(
                self.dev.as_raw_fd(),
                KVM_CHECK_EXTENSION,
                cap as libc::c_int,
            )
        };
        r > 0
    }
}

impl Hypervisor for Kvm {
    fn name(&self) -> &'static str {
        "KVM"
    }

    fn set_user_memory(&mut self, slot: u32, gpa: u64, size: u64, host: *mut u8) -> Result<()> {
        if size == 0 {
            return Ok(());
        }
        let mut region = KvmUserspaceMemoryRegion {
            slot,
            flags: 0,
            guest_phys_addr: gpa,
            memory_size: size,
            userspace_addr: host as u64,
        };
        // SAFETY: `region` is a valid kvm_userspace_memory_region; `host`
        // points to a live allocation of `size` bytes for the VM's lifetime.
        // SAFETY: `region` is a valid kvm_userspace_memory_region.
        unsafe {
            ioctl(
                self.vm.as_raw_fd(),
                KVM_SET_USER_MEMORY_REGION,
                &mut region as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_USER_MEMORY_REGION: {e}")))?;
        }
        if std::env::var("ENGINE01_DEBUG_EXITS").is_ok() {
            eprintln!(
                "engine01: memslot {} = gpa {:#x} size {:#x} host {:#x}",
                slot, gpa, size, host as usize
            );
        }
        Ok(())
    }

    fn create_irqchip(&mut self) -> Result<()> {
        ioctl0(self.vm.as_raw_fd(), KVM_CREATE_IRQCHIP)
            .map_err(|e| CoreError::Hypervisor(format!("KVM_CREATE_IRQCHIP: {e}")))?;
        let mut pit = KvmPitConfig {
            flags: 0,
            pad: [0; 15],
        };
        // SAFETY: `pit` is a valid kvm_pit_config.
        unsafe {
            ioctl(
                self.vm.as_raw_fd(),
                KVM_CREATE_PIT2,
                &mut pit as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_CREATE_PIT2: {e}")))?;
        }
        Ok(())
    }

    /// KVM needs to know where it may keep its shadow task state before the
    /// first vCPU run; it must point outside every guest memory slot (the
    /// PCI hole always qualifies). Firecracker/QEMU use the same address.
    fn set_tss_addr(&mut self, addr: u64) -> Result<()> {
        // KVM_SET_TSS_ADDR is an _IO ioctl that takes the address as its
        // raw unsigned-long argument, not a pointer to a struct.
        // SAFETY: the argument is the plain TSS guest-physical address.
        unsafe {
            ioctl(
                self.vm.as_raw_fd(),
                KVM_SET_TSS_ADDR,
                addr as usize as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_TSS_ADDR: {e}")))?;
        }
        Ok(())
    }

    fn create_pit(&mut self) -> Result<()> {
        // Created together with the irqchip above.
        Ok(())
    }

    fn set_irq_line(&self, gsi: u32, level: bool) -> Result<()> {
        let mut irq = KvmIrqLevel {
            irq: gsi,
            level: if level { 1 } else { 0 },
        };
        // SAFETY: `irq` is a valid kvm_irq_level.
        unsafe {
            ioctl(
                self.vm.as_raw_fd(),
                KVM_IRQ_LINE,
                &mut irq as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_IRQ_LINE: {e}")))?;
        }
        Ok(())
    }

    fn create_vcpu(&mut self, id: u32) -> Result<Box<dyn Vcpu>> {
        // SAFETY: KVM_CREATE_VCPU takes the vcpu id; returns a fresh fd.
        let r = unsafe { libc::ioctl(self.vm.as_raw_fd(), KVM_CREATE_VCPU, id as libc::c_ulong) };
        if r < 0 {
            return Err(CoreError::Hypervisor(format!(
                "KVM_CREATE_VCPU: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: the fd was freshly created and is now owned by this File.
        let fd = unsafe { File::from_raw_fd(r) };
        Ok(Box::new(KvmVcpu::new(
            fd,
            id,
            self.run_mmap_size,
            &self.cpuid_buf,
        )?))
    }
}

/// Pending userspace reply target after an in/out/mmio/rdmsr exit.
enum Pending {
    /// Single or string PIO: elements live at `data_offset` in the run area.
    Io {
        is_write: bool,
        port: u16,
        size: u8,
        count: u32,
        data_offset: u64,
        idx: u32,
    },
    /// MMIO read: value goes to the `mmio.data` field.
    Mmio { size: u8 },
    /// RDMSR: value goes to the `msr.data` field.
    Msr,
}

/// One virtual CPU backed by a KVM vCPU fd and its run area.
pub struct KvmVcpu {
    fd: File,
    id: u32,
    run_area: *mut u8,
    run_size: usize,
    pending: Option<Pending>,
    /// The host-supported CPUID leaf set (system-level query).
    cpuid_buf: Vec<u8>,
}

// SAFETY: the mmap'd run area is exclusively used by this vCPU; KVM
// synchronizes guest RAM accesses through the memory slots.
unsafe impl Send for KvmVcpu {}

impl KvmVcpu {
    fn new(fd: File, id: u32, run_size: usize, cpuid_buf: &[u8]) -> Result<KvmVcpu> {
        // `run_size` and `cpuid_buf` come from the system fd at Kvm::new time.
        // SAFETY: mmap of the vcpu run area with KVM's reported size.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                run_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(CoreError::Hypervisor(format!(
                "mmap vcpu run area: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(KvmVcpu {
            fd,
            id,
            run_area: ptr as *mut u8,
            run_size,
            pending: None,
            cpuid_buf: cpuid_buf.to_vec(),
        })
    }

    fn exit_reason(&self) -> u32 {
        unsafe { read_u32(self.run_area, 8) }
    }

    fn io_exit(&self) -> (bool, u8, u16, u32, u64) {
        unsafe {
            let direction = *self.run_area.add(IO_DIRECTION_OFF);
            let size = *self.run_area.add(IO_SIZE_OFF);
            let port = read_u16(self.run_area, IO_PORT_OFF);
            let count = read_u32(self.run_area, IO_COUNT_OFF);
            let data_offset = read_u64(self.run_area, IO_DATA_OFF);
            (direction == KVM_EXIT_IO_OUT, size, port, count, data_offset)
        }
    }

    fn read_io_value(&self, data_offset: u64, idx: u32, size: u8) -> u32 {
        let off = data_offset as usize + idx as usize * size as usize;
        unsafe {
            match size {
                1 => *self.run_area.add(off) as u32,
                2 => read_u16(self.run_area, off) as u32,
                _ => read_u32(self.run_area, off),
            }
        }
    }

    fn write_io_value(&self, data_offset: u64, idx: u32, size: u8, value: u64) {
        let off = data_offset as usize + idx as usize * size as usize;
        unsafe {
            match size {
                1 => *self.run_area.add(off) = value as u8,
                2 => write_u16(self.run_area, off, value as u16),
                _ => write_u32(self.run_area, off, value as u32),
            }
        }
    }

    fn mmio_exit(&self) -> (u64, [u8; 8], u8, bool) {
        unsafe {
            let gpa = read_u64(self.run_area, MMIO_PHYS_OFF);
            let mut data = [0u8; 8];
            for (i, b) in data.iter_mut().enumerate() {
                *b = *self.run_area.add(MMIO_DATA_OFF + i);
            }
            let len = read_u32(self.run_area, MMIO_LEN_OFF) as u8;
            let is_write = *self.run_area.add(MMIO_IS_WRITE_OFF) != 0;
            (gpa, data, len, is_write)
        }
    }

    fn write_mmio_reply(&self, value: u64, size: u8) {
        unsafe {
            for i in 0..size as usize {
                *self.run_area.add(MMIO_DATA_OFF + i) = (value >> (8 * i)) as u8;
            }
        }
    }

    fn msr_exit(&self) -> (u32, u64) {
        unsafe {
            let index = read_u32(self.run_area, MSR_INDEX_OFF);
            let data = read_u64(self.run_area, MSR_DATA_OFF);
            (index, data)
        }
    }

    fn write_msr_reply(&self, value: u64) {
        unsafe {
            write_u64(self.run_area, MSR_DATA_OFF, value);
            *self.run_area.add(MSR_ERROR_OFF) = 0;
        }
    }

    /// Install the host-supported CPUID leaf set on this vCPU.
    fn setup_cpuid(&mut self) -> Result<()> {
        // The leaf set was queried system-level at `Kvm::new`; here it is a
        // plain copy onto this vCPU.
        let hdr = self.cpuid_buf.as_ptr() as *const KvmCpuid2Header;
        // SAFETY: `cpuid_buf` holds a complete KvmCpuid2Header + entries
        // produced by the system-level KVM_GET_SUPPORTED_CPUID query.
        unsafe {
            ioctl(self.fd.as_raw_fd(), KVM_SET_CPUID2, hdr as *mut c_void)
                .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_CPUID2: {e}")))?;
        }
        Ok(())
    }
}

impl Vcpu for KvmVcpu {
    fn id(&self) -> u32 {
        self.id
    }

    fn run(&mut self, reply: ExitReply) -> Result<VcpuExit> {
        // First, complete a pending userspace-emulated access.
        if let Some(p) = self.pending.take() {
            match p {
                Pending::Io {
                    is_write,
                    port,
                    size,
                    count,
                    data_offset,
                    mut idx,
                } => {
                    if is_write {
                        // No reply payload for OUT elements.
                    } else {
                        let ExitReply::Value(v) = reply else {
                            return Err(CoreError::Hypervisor(
                                "PIO IN exit requires a value reply".into(),
                            ));
                        };
                        self.write_io_value(data_offset, idx, size, v);
                    }
                    idx += 1;
                    if idx < count {
                        self.pending = Some(Pending::Io {
                            is_write,
                            port,
                            size,
                            count,
                            data_offset,
                            idx,
                        });
                        if is_write {
                            return Ok(VcpuExit::IoOut {
                                port,
                                size,
                                value: self.read_io_value(data_offset, idx, size),
                            });
                        }
                        return Ok(VcpuExit::IoIn { port, size });
                    }
                    // All elements done - fall through to KVM_RUN.
                }
                Pending::Mmio { size } => {
                    let ExitReply::Value(v) = reply else {
                        return Err(CoreError::Hypervisor(
                            "MMIO read exit requires a value reply".into(),
                        ));
                    };
                    self.write_mmio_reply(v, size);
                }
                Pending::Msr => {
                    let ExitReply::Value(v) = reply else {
                        return Err(CoreError::Hypervisor(
                            "RDMSR exit requires a value reply".into(),
                        ));
                    };
                    self.write_msr_reply(v);
                }
            }
        }

        // The loop shape documents the state machine; every exit resolves
        // in one iteration (each arm returns), so it never spins.
        #[allow(clippy::never_loop)]
        loop {
            // SAFETY: KVM_RUN with no argument operates on the mapped area.
            let r = unsafe { libc::ioctl(self.fd.as_raw_fd(), KVM_RUN, 0usize) };
            if r < 0 {
                let err = std::io::Error::last_os_error();
                return match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => Ok(VcpuExit::Interrupted),
                    _ => Err(CoreError::Hypervisor(format!("KVM_RUN: {err}"))),
                };
            }
            match self.exit_reason() {
                KVM_EXIT_IO => {
                    let (is_write, size, port, count, data_offset) = self.io_exit();
                    let count = count.max(1);
                    self.pending = Some(Pending::Io {
                        is_write,
                        port,
                        size,
                        count,
                        data_offset,
                        idx: 0,
                    });
                    if is_write {
                        return Ok(VcpuExit::IoOut {
                            port,
                            size,
                            value: self.read_io_value(data_offset, 0, size),
                        });
                    }
                    return Ok(VcpuExit::IoIn { port, size });
                }
                KVM_EXIT_MMIO => {
                    let (gpa, data, len, is_write) = self.mmio_exit();
                    if is_write {
                        let mut value = 0u64;
                        for (i, b) in data.iter().take(len as usize).enumerate() {
                            value |= (*b as u64) << (8 * i);
                        }
                        return Ok(VcpuExit::MmioWrite {
                            gpa,
                            size: len,
                            value,
                        });
                    }
                    self.pending = Some(Pending::Mmio { size: len });
                    return Ok(VcpuExit::MmioRead { gpa, size: len });
                }
                KVM_EXIT_HLT => return Ok(VcpuExit::Hlt),
                KVM_EXIT_SHUTDOWN => return Ok(VcpuExit::Shutdown),
                KVM_EXIT_FAIL_ENTRY => {
                    let reason = unsafe { read_u64(self.run_area, FAIL_REASON_OFF) };
                    return Err(CoreError::Hypervisor(format!(
                        "KVM_EXIT_FAIL_ENTRY: {reason:#x}"
                    )));
                }
                KVM_EXIT_INTERNAL_ERROR => {
                    let sub = unsafe { read_u32(self.run_area, INTERNAL_SUBERROR_OFF) };
                    return Err(CoreError::Hypervisor(format!(
                        "KVM internal error subcode {sub}"
                    )));
                }
                KVM_EXIT_SYSTEM_EVENT => {
                    let ty = unsafe { read_u32(self.run_area, SYSEVT_TYPE_OFF) };
                    return Ok(VcpuExit::SystemEvent(ty));
                }
                KVM_EXIT_X86_RDMSR => {
                    let (index, _data) = self.msr_exit();
                    self.pending = Some(Pending::Msr);
                    return Ok(VcpuExit::Rdmsr { msr: index });
                }
                KVM_EXIT_X86_WRMSR => {
                    let (index, data) = self.msr_exit();
                    return Ok(VcpuExit::Wrmsr {
                        msr: index,
                        value: data,
                    });
                }
                KVM_EXIT_IRQ_WINDOW_OPEN => return Ok(VcpuExit::IrqWindow),
                KVM_EXIT_INTR => return Ok(VcpuExit::Interrupted),
                KVM_EXIT_EXCEPTION => {
                    return Err(CoreError::Hypervisor(
                        "unexpected KVM_EXIT_EXCEPTION".into(),
                    ));
                }
                other => {
                    return Err(CoreError::Hypervisor(format!(
                        "unhandled KVM exit reason {other}"
                    )))
                }
            }
        }
    }

    fn set_boot_state(&mut self, rip: u64, rsi: u64, gdt_base: u64, gdt_len: u16) -> Result<()> {
        self.setup_cpuid()?;

        // Phase 1 - leave real mode BEFORE touching segments.
        //
        // kvm_arch_vcpu_ioctl_set_sregs stores the segment registers first
        // and CR0 last, so a single SET_SREGS that both loads flat PM
        // segments and sets CR0.PE writes the segments while the vCPU is
        // still in real mode. VMX (without unrestricted guest) canonicalizes
        // segments stored in real mode into its emulated-rmode form - the
        // granularity bit is dropped and the limit collapses - and the PE
        // transition then "fixes up" PM segments from that destroyed copy.
        // The kernel faults on its very first instruction fetch (CS limit
        // 64 KiB < entry at 0x100000) and triple-faults into shutdown.
        //
        // So: enable protected mode with the vCPU's current real-mode
        // segments first, then install the real flat segments while already
        // in PM, where they are stored verbatim.
        let mut cr0_sregs: KvmSregs = unsafe { std::mem::zeroed() };
        // SAFETY: KVM_GET_SREGS fills the struct.
        unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_SREGS,
                &mut cr0_sregs as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_SREGS: {e}")))?;
        }
        // CR0: keep whatever KVM reset the vCPU to and only OR in PE, the
        // way crosvm does it - hard-coding a full CR0 value risks fighting
        // the kernel's own reset state on different hosts.
        // ENGINE01_BOOT_CR0 overrides for boot diagnostics (hex, e.g. 0x11).
        cr0_sregs.cr0 |= X86_CR0_PE;
        if let Ok(v) = std::env::var("ENGINE01_BOOT_CR0") {
            if let Ok(v) = u64::from_str_radix(v.trim_start_matches("0x"), 16) {
                eprintln!(
                    "engine01: boot CR0 override {v:#x} (default was {:#x})",
                    cr0_sregs.cr0
                );
                cr0_sregs.cr0 = v;
            }
        }
        // SAFETY: KVM_SET_SREGS takes the filled struct.
        unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_SET_SREGS,
                &mut cr0_sregs as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_SREGS (phase 1): {e}")))?;
        }

        // Phase 2 - install the 32-bit boot state while in protected mode.
        //
        // Some nested-KVM hosts (runners under Hyper-V) store the segment
        // granularity bit from KVM_SET_SREGS forced one way or the other -
        // some always set it, others always clear it, regardless of what was
        // written, and the corruption is deterministic per host. The
        // boot-stage segments therefore use a 0xFFFFF limit, valid under
        // both stored outcomes (see KvmSegment::code32), and the vCPU
        // starts at the boot trampoline inside the first 1 MiB, which
        // upgrades to the 4 GiB guest GDT descriptors and far-jumps to the
        // kernel entry. Set, read back and compare every architecturally
        // meaningful field anyway; re-set until the stored state is
        // intact, so a genuinely corrupted store (any other field) is
        // caught instead of entering the guest with garbage.
        let mut sregs: KvmSregs = unsafe { std::mem::zeroed() };
        // SAFETY: KVM_GET_SREGS fills the struct (now protected mode).
        unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_SREGS,
                &mut sregs as *mut _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_SREGS: {e}")))?;
        }
        sregs.cs = KvmSegment::code32();
        sregs.ds = KvmSegment::data32();
        sregs.es = KvmSegment::data32();
        sregs.fs = KvmSegment::data32();
        sregs.gs = KvmSegment::data32();
        sregs.ss = KvmSegment::data32();
        sregs.tr = KvmSegment::tss();
        sregs.ldt = KvmSegment {
            unusable: 1,
            selector: 0,
            ..KvmSegment::data32()
        };
        sregs.gdt = KvmDtable {
            base: gdt_base,
            limit: gdt_len,
            padding: [0; 3],
        };
        sregs.idt = KvmDtable {
            base: 0,
            limit: 0,
            padding: [0; 3],
        };
        sregs.cr4 = 0;
        sregs.efer = 0;
        sregs.cr8 = 0;
        fn sregs_ok(got: &KvmSregs, want: &KvmSregs) -> bool {
            got.cs.matches(&want.cs)
                && got.ds.matches(&want.ds)
                && got.es.matches(&want.es)
                && got.fs.matches(&want.fs)
                && got.gs.matches(&want.gs)
                && got.ss.matches(&want.ss)
                && got.tr.matches(&want.tr)
                && got.ldt.matches(&want.ldt)
                && got.gdt.base == want.gdt.base
                && got.gdt.limit == want.gdt.limit
                && got.idt.base == want.idt.base
                && got.idt.limit == want.idt.limit
                && got.cr4 == want.cr4
                && got.efer == want.efer
        }
        let mut attempts = 0u32;
        loop {
            // SAFETY: KVM_SET_SREGS takes the filled struct.
            unsafe {
                ioctl(
                    self.fd.as_raw_fd(),
                    KVM_SET_SREGS,
                    &mut sregs as *mut _ as *mut c_void,
                )
                .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_SREGS: {e}")))?;
            }
            let mut got: KvmSregs = unsafe { std::mem::zeroed() };
            // SAFETY: KVM_GET_SREGS fills the struct.
            unsafe {
                ioctl(
                    self.fd.as_raw_fd(),
                    KVM_GET_SREGS,
                    &mut got as *mut _ as *mut c_void,
                )
                .map_err(|e| CoreError::Hypervisor(format!("KVM_GET_SREGS: {e}")))?;
            }
            if sregs_ok(&got, &sregs) {
                break;
            }
            attempts += 1;
            if attempts >= 10 {
                return Err(CoreError::Hypervisor(format!(
                    "KVM_SET_SREGS state does not round-trip after {attempts} attempts \
                     (cs: g{} lim{:#x})",
                    got.cs.g, got.cs.limit
                )));
            }
            eprintln!(
                "engine01: KVM_SET_SREGS stored corrupted state (attempt {attempts}, \
                 cs g{} lim{:#x}); re-setting",
                got.cs.g, got.cs.limit
            );
        }

        let regs = KvmRegs {
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi,
            rdi: 0,
            rsp: 0,
            rbp: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rip,
            rflags: 0x2,
        };
        // SAFETY: KVM_SET_REGS takes the filled struct.
        unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_SET_REGS,
                &regs as *const _ as *mut c_void,
            )
            .map_err(|e| CoreError::Hypervisor(format!("KVM_SET_REGS: {e}")))?;
        }
        // Evidence for boot debugging: log the state KVM actually accepted.
        self.debug_dump("accepted");
        Ok(())
    }

    /// Post-mortem dump: pull regs + sregs back from KVM and print the
    /// state the vCPU died in. Called right after a Shutdown exit, where
    /// the RIP usually lands inside the faulting kernel instruction.
    fn debug_dump(&self) -> Option<u64> {
        self.debug_dump("post-mortem");
        let mut regs: KvmRegs = unsafe { std::mem::zeroed() };
        // SAFETY: KVM_GET_REGS fills the struct.
        if (unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_REGS,
                &mut regs as *mut _ as *mut c_void,
            )
        })
        .is_ok()
        {
            return Some(regs.rip);
        }
        None
    }
}

impl KvmVcpu {
    /// Dump regs + sregs with a context `label` (accepted / post-mortem).
    fn debug_dump(&self, label: &str) {
        let mut regs: KvmRegs = unsafe { std::mem::zeroed() };
        // SAFETY: KVM_GET_REGS fills the struct.
        if (unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_REGS,
                &mut regs as *mut _ as *mut c_void,
            )
        })
        .is_err()
        {
            return;
        }
        let mut sregs: KvmSregs = unsafe { std::mem::zeroed() };
        // SAFETY: KVM_GET_SREGS fills the struct.
        if (unsafe {
            ioctl(
                self.fd.as_raw_fd(),
                KVM_GET_SREGS,
                &mut sregs as *mut _ as *mut c_void,
            )
        })
        .is_err()
        {
            return;
        }
        eprintln!(
            "engine01: vcpu{} {label}: rip={:#x} rflags={:#x} cs=sel{:#x} type{} d{} l{} g{} lim{:#x} unusable{} ss=sel{:#x} type{} tr=sel{:#x} type{} cr0={:#x} cr3={:#x} cr4={:#x} efer={:#x}",
            self.id,
            regs.rip,
            regs.rflags,
            sregs.cs.selector,
            sregs.cs.type_,
            sregs.cs.db,
            sregs.cs.l,
            sregs.cs.g,
            sregs.cs.limit,
            sregs.cs.unusable,
            sregs.ss.selector,
            sregs.ss.type_,
            sregs.tr.selector,
            sregs.tr.type_,
            sregs.cr0,
            sregs.cr3,
            sregs.cr4,
            sregs.efer,
        );
    }
}

impl Drop for KvmVcpu {
    fn drop(&mut self) {
        // SAFETY: unmap this vcpu's private run area.
        unsafe {
            libc::munmap(self.run_area as *mut libc::c_void, self.run_size);
        }
    }
}

// Raw little-endian accessors over the mmap'd kvm_run area.

/// Read a byte at `off`.
unsafe fn read_u8(p: *mut u8, off: usize) -> u8 {
    *p.add(off)
}
/// Read a u16 at `off`.
unsafe fn read_u16(p: *mut u8, off: usize) -> u16 {
    (read_u8(p, off) as u16) | ((read_u8(p, off + 1) as u16) << 8)
}
/// Read a u32 at `off`.
unsafe fn read_u32(p: *mut u8, off: usize) -> u32 {
    (read_u16(p, off) as u32) | ((read_u16(p, off + 2) as u32) << 16)
}
/// Read a u64 at `off`.
unsafe fn read_u64(p: *mut u8, off: usize) -> u64 {
    (read_u32(p, off) as u64) | ((read_u32(p, off + 4) as u64) << 32)
}
/// Write a u16 at `off`.
unsafe fn write_u16(p: *mut u8, off: usize, v: u16) {
    *p.add(off) = v as u8;
    *p.add(off + 1) = (v >> 8) as u8;
}
/// Write a u32 at `off`.
unsafe fn write_u32(p: *mut u8, off: usize, v: u32) {
    write_u16(p, off, v as u16);
    write_u16(p, off + 2, (v >> 16) as u16);
}
/// Write a u64 at `off`.
unsafe fn write_u64(p: *mut u8, off: usize, v: u64) {
    write_u32(p, off, v as u32);
    write_u32(p, off + 4, (v >> 32) as u32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kvm_open_when_available() {
        if !std::path::Path::new("/dev/kvm").exists() {
            return; // environment without KVM
        }
        // Opening may legitimately fail on restricted environments (device
        // present but not accessible, e.g. CI without nested virt). The
        // authoritative end-to-end KVM test is the CI boot test.
        match Kvm::new() {
            Ok(_) => {}
            Err(CoreError::Hypervisor(m)) => {
                eprintln!("KVM open failed (acceptable on restricted CI): {m}");
            }
            Err(e) => panic!("unexpected Kvm::new error: {e}"),
        }
    }
}
