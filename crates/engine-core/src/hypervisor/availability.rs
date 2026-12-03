//! Hypervisor availability: what this host offers for virtualization, how
//! to fix it when it offers nothing, and a hardware smoke test that proves
//! the backend end to end (partition, memory map, vCPU, register state,
//! execution, exit decoding) without booting a guest.
//!
//! The UI shows [`hypervisor_info`] in its diagnostics panel and runs
//! [`hypervisor_smoke_test`] from "Run self-test"; `engine-cli doctor`
//! prints both. On a machine where virtualization is unavailable the
//! emulator used to look like it "crashes on launch" - a black screen and
//! nothing else. These probes turn that into a named cause and a fix.

use crate::hypervisor::{ExitReply, VcpuExit};

/// What the host provides for virtualization.
#[derive(Debug, Clone)]
pub struct HypervisorInfo {
    /// The backend this build drives on this platform (`KVM` / `WHPX`).
    pub backend: &'static str,
    /// Whether the hypervisor is ready: the device/SDK entry point answers.
    pub available: bool,
    /// What was found (device, API version, hypervisor bit, CPU flags).
    pub detail: String,
    /// How to make the hypervisor available, when it is not.
    pub hint: Option<String>,
}

/// One step of the hardware smoke test.
#[derive(Debug, Clone)]
pub struct SmokeStep {
    pub name: &'static str,
    pub result: std::result::Result<(), String>,
}

/// Probe the host's hypervisor.
#[cfg(all(feature = "kvm", target_os = "linux"))]
pub fn hypervisor_info() -> HypervisorInfo {
    use std::fs::OpenOptions;
    use std::os::unix::io::AsRawFd;

    const KVM_GET_API_VERSION: libc::c_ulong = 0xAE00;
    match OpenOptions::new().read(true).write(true).open("/dev/kvm") {
        Ok(dev) => {
            // SAFETY: KVM_GET_API_VERSION takes no argument and is the
            // documented first call on a fresh KVM fd.
            let ver =
                unsafe { libc::ioctl(dev.as_raw_fd(), KVM_GET_API_VERSION, 0 as libc::c_ulong) };
            if ver == 12 {
                HypervisorInfo {
                    backend: "KVM",
                    available: true,
                    detail: format!("/dev/kvm open, KVM API version {ver}"),
                    hint: None,
                }
            } else {
                HypervisorInfo {
                    backend: "KVM",
                    available: false,
                    detail: format!("/dev/kvm answers KVM API version {ver} (expected 12)"),
                    hint: Some(
                        "The kernel KVM module reports an unexpected API version. Reboot the host \
                         or update the kernel."
                            .into(),
                    ),
                }
            }
        }
        Err(e) => {
            let who = std::env::var("USER").unwrap_or_else(|_| "your user".into());
            let hint = match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "KVM is not loaded on this host. Load it (sudo modprobe kvm_intel or \
                     kvm_amd), enable the cpu virtualization flags (vmx / svm) in the kernel \
                     command line if nested, or run on a KVM-capable machine."
                        .to_string()
                }
                std::io::ErrorKind::PermissionDenied => format!(
                    "{who} has no access to /dev/kvm. Add the account to the kvm group \
                     (sudo usermod -aG kvm {who}), then log out and back in."
                ),
                _ => format!("Open /dev/kvm and check the host: {e}"),
            };
            HypervisorInfo {
                backend: "KVM",
                available: false,
                detail: format!("cannot open /dev/kvm: {e}"),
                hint: Some(hint),
            }
        }
    }
}

/// Probe the host's hypervisor.
#[cfg(all(feature = "whpx", target_os = "windows"))]
pub fn hypervisor_info() -> HypervisorInfo {
    match super::whpx::hypervisor_present() {
        Ok(true) => {
            let mut detail = String::from(
                "the Windows hypervisor is running and the Windows Hypervisor Platform answers",
            );
            if let Some(f) = cpu_virtualization_flags() {
                detail.push_str(&format!("; CPU: {f}"));
            }
            HypervisorInfo {
                backend: "WHPX",
                available: true,
                detail,
                hint: None,
            }
        }
        Ok(false) => {
            let detail = format!(
                "the Windows hypervisor is not running on this host{}",
                cpu_virtualization_flags()
                    .map(|f| format!("; CPU: {f}"))
                    .unwrap_or_default()
            );
            let hint = if let Some(f) = cpu_virtualization_flags() {
                if f.contains("no hardware virtualization") {
                    "Hardware virtualization (Intel VT-x or AMD-V) is switched off in the \
                     firmware. Enter BIOS/UEFI, enable Intel VT-x / AMD SVM Mode, save and \
                     reboot; then turn on 'Windows Hypervisor Platform' under 'Turn Windows \
                     features on or off' and restart again."
                } else {
                    "The CPU supports virtualization, but the Windows Hypervisor Platform is \
                     off. Open 'Turn Windows features on or off', tick 'Windows Hypervisor \
                     Platform' (and 'Virtual Machine Platform'), let Windows install it and \
                     restart. As administrator, the same step is: DISM.exe /Online \
                     /Enable-Feature /Feature:HypervisorPlatform /All"
                }
            } else {
                "Open 'Turn Windows features on or off', tick 'Windows Hypervisor Platform', \
                 let Windows install it and restart."
            };
            HypervisorInfo {
                backend: "WHPX",
                available: false,
                detail,
                hint: Some(hint.into()),
            }
        }
        Err(code) => HypervisorInfo {
            backend: "WHPX",
            available: false,
            detail: format!("WHvGetCapability(HypervisorPresent) failed: {code}"),
            hint: Some(
                "The Windows Hypervisor Platform is not usable on this Windows install. \
                 Install the 'Windows Hypervisor Platform' feature ('Turn Windows features on \
                 or off') and restart."
                    .into(),
            ),
        },
    }
}

/// Probe the host's hypervisor on a build with no backend for this platform.
#[cfg(not(all(feature = "kvm", target_os = "linux")))]
#[cfg(not(all(feature = "whpx", target_os = "windows")))]
pub fn hypervisor_info() -> HypervisorInfo {
    HypervisorInfo {
        backend: "none",
        available: false,
        detail: "this build has no hypervisor backend for the current platform".into(),
        hint: Some(
            "Use the Linux build (KVM) on Linux and the Windows build (Windows Hypervisor \
             Platform) on Windows."
                .into(),
        ),
    }
}

/// CPU facts for the hint text: `None` when the CPUID probe is unavailable.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn cpu_virtualization_flags() -> Option<&'static str> {
    // CPUID leaf 1, ECX: bit 31 = a hypervisor is running, bit 5 = VMX
    // (Intel VT-x), bit 2 = SVM (AMD-V).
    let ecx = std::arch::x86_64::__cpuid(1).ecx;
    Some(match (ecx & (1 << 5) != 0, ecx & (1 << 2) != 0) {
        (true, _) => "Intel VT-x available",
        (_, true) => "AMD-V (SVM) available",
        (false, false) => "no hardware virtualization flag (VT-x / AMD-V disabled in firmware)",
    })
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn cpu_virtualization_flags() -> Option<&'static str> {
    None
}

/// Run a tiny guest on the real hypervisor and report every step: create
/// the partition, set it up, map memory, create a vCPU, plant a GDT and a
/// three-instruction program (`mov eax, 0x1234` / `out 0xE9, eax` /
/// `hlt`), execute it, and check the port exit and the halt come back
/// decoded. The same code runs on KVM and WHPX.
pub fn hypervisor_smoke_test() -> Vec<SmokeStep> {
    let mut steps: Vec<SmokeStep> = Vec::new();
    macro_rules! step {
        ($name:expr, $r:expr $(,)?) => {
            match $r {
                Ok(()) => steps.push(SmokeStep {
                    name: $name,
                    result: Ok(()),
                }),
                Err(e) => steps.push(SmokeStep {
                    name: $name,
                    result: Err(e.to_string()),
                }),
            }
        };
    }
    macro_rules! stop {
        ($name:expr, $e:expr) => {{
            steps.push(SmokeStep {
                name: $name,
                result: Err($e.to_string()),
            });
            return steps;
        }};
    }

    let mut hyp = match crate::hypervisor::new_hypervisor() {
        Ok(h) => h,
        Err(e) => stop!("open hypervisor", e),
    };
    steps.push(SmokeStep {
        name: "open hypervisor",
        result: Ok(()),
    });
    step!("set up partition", hyp.configure(1));

    const RAM: usize = 4 << 20;
    let mut ram = match crate::guestmem::AlignedBuf::new(RAM) {
        Ok(r) => r,
        Err(e) => stop!("allocate guest memory", e),
    };
    // The program and the GDT live in the first pages of guest RAM.
    // SAFETY: `ram` owns RAM readable/writable bytes and nothing else
    // aliases them during the test.
    let bytes = unsafe { std::slice::from_raw_parts_mut(ram.as_mut_ptr(), RAM) };
    const GDT: usize = 0x1000;
    const CODE: usize = 0x2000;
    let gdt: [[u8; 8]; 4] = [
        [0; 8],
        // code: base 0, limit 0xFFFFF, G=1, type 0xA (code), S=1, P=1
        [0xFF, 0xFF, 0, 0, 0, 0x9A, 0xCF, 0],
        // data: same, type 0x2 (writable data)
        [0xFF, 0xFF, 0, 0, 0, 0x92, 0xCF, 0],
        // 32-bit TSS, busy
        [0x67, 0, 0, 0, 0, 0x89, 0, 0],
    ];
    bytes[GDT..GDT + 32].copy_from_slice(gdt.as_flattened());
    bytes[CODE..CODE + 8].copy_from_slice(&[0xB8, 0x34, 0x12, 0x00, 0x00, 0xE7, 0xE9, 0xF4]);
    let host = bytes.as_mut_ptr();
    step!(
        "map 4 MiB of guest memory",
        hyp.set_user_memory(0, 0, RAM as u64, host),
    );
    let mut vcpu = match hyp.create_vcpu(0) {
        Ok(v) => v,
        Err(e) => stop!("create virtual processor 0", e),
    };
    steps.push(SmokeStep {
        name: "create virtual processor 0",
        result: Ok(()),
    });
    step!(
        "load boot state (registers)",
        vcpu.set_boot_state(CODE as u64, 0, GDT as u64, 4 * 8 - 1),
    );
    match vcpu.run(ExitReply::None) {
        Ok(VcpuExit::IoOut {
            port: 0xE9,
            size,
            value,
        }) => {
            let ok = size == 4 && value == 0x1234;
            steps.push(SmokeStep {
                name: "execute guest code (port exit decoded)",
                result: if ok {
                    Ok(())
                } else {
                    Err(format!(
                        "the port exit came back as {value:#x} bytes of size {size} (expected 0x1234, 4 bytes)"
                    ))
                },
            });
        }
        Ok(other) => steps.push(SmokeStep {
            name: "execute guest code (port exit decoded)",
            result: Err(format!("expected a port exit, got {other:?}")),
        }),
        Err(e) => steps.push(SmokeStep {
            name: "execute guest code (port exit decoded)",
            result: Err(e.to_string()),
        }),
    }
    match vcpu.run(ExitReply::None) {
        Ok(VcpuExit::Hlt) => steps.push(SmokeStep {
            name: "execute guest code (halt decoded)",
            result: Ok(()),
        }),
        Ok(other) => steps.push(SmokeStep {
            name: "execute guest code (halt decoded)",
            result: Err(format!("expected a halt exit, got {other:?}")),
        }),
        Err(e) => steps.push(SmokeStep {
            name: "execute guest code (halt decoded)",
            result: Err(e.to_string()),
        }),
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_reports_a_backend() {
        let info = hypervisor_info();
        assert!(!info.backend.is_empty());
        assert!(!info.detail.is_empty());
        if !info.available {
            assert!(
                info.hint.is_some(),
                "an unavailable hypervisor needs a hint"
            );
        }
    }

    #[test]
    fn smoke_test_reports_steps_or_the_reason_it_stopped() {
        let steps = hypervisor_smoke_test();
        assert!(!steps.is_empty());
        if steps[0].result.is_err() {
            assert_eq!(
                steps.len(),
                1,
                "nothing runs after the hypervisor fails to open"
            );
        }
    }
}
