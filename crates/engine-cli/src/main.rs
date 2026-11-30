//! # engine-cli
//!
//! Headless Engine01 runner - used by the CI boot test and power users.
//!
//! ```sh
//! # boot an EngineOS bundle (kernel + initrd + system disk + data disk)
//! engine-cli run --kernel kernel --initrd ramdisk.img \
//!   --disk system.img --disk data.img --mem 2048 --vcpus 2 \
//!   --serial-stdout --timeout 180
//!
//! # CI boot test: exit 0 only when the console shows the expected markers
//! engine-cli boot-test --kernel ... --initrd ... --disk ... \
//!   --expect "Linux version" --expect "EXT4-fs" --timeout 180
//! ```

use clap::{Parser, Subcommand};
use engine_core::{Machine, VmConfig, VmStatus};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(
    name = "engine-cli",
    version,
    about = "Engine01 headless runner",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a virtual machine.
    Run {
        /// Guest kernel (bzImage).
        #[arg(long)]
        kernel: PathBuf,
        /// Guest initrd.
        #[arg(long)]
        initrd: Option<PathBuf>,
        /// Disk images (first = system, second = data).
        #[arg(long = "disk")]
        disks: Vec<PathBuf>,
        /// Guest RAM in MiB.
        #[arg(long, default_value_t = 2048)]
        mem: u64,
        /// Virtual CPU count.
        #[arg(long, default_value_t = 2)]
        vcpus: u32,
        /// Extra kernel command line (appended to the EngineOS default).
        #[arg(long, default_value = "")]
        cmdline: String,
        /// Show the guest serial console on stdout.
        #[arg(long)]
        serial_stdout: bool,
        /// Stop after N seconds (0 = forever).
        #[arg(long, default_value_t = 0)]
        timeout: u64,
    },
    /// Run and wait until console markers appear (CI boot test).
    BootTest {
        #[arg(long)]
        kernel: PathBuf,
        #[arg(long)]
        initrd: Option<PathBuf>,
        #[arg(long = "disk")]
        disks: Vec<PathBuf>,
        #[arg(long, default_value_t = 2048)]
        mem: u64,
        #[arg(long, default_value_t = 2)]
        vcpus: u32,
        /// Extra kernel command line (appended to the EngineOS default).
        #[arg(long, default_value = "")]
        cmdline: String,
        /// Console substring that must appear (repeatable).
        #[arg(long = "expect")]
        expects: Vec<String>,
        /// Keep the VM running this many seconds after all markers appear,
        /// then print the console tail before passing (collects evidence of
        /// how far the guest boots past the required milestones).
        #[arg(long, default_value_t = 0)]
        linger: u64,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Show an EngineOS bundle manifest.
    InspectImage {
        /// Bundle directory.
        dir: PathBuf,
    },
}

fn build_cfg(
    kernel: PathBuf,
    initrd: Option<PathBuf>,
    disks: Vec<PathBuf>,
    mem: u64,
    vcpus: u32,
    cmdline: String,
) -> Result<VmConfig, String> {
    if disks.is_empty() {
        return Err("at least one --disk is required".into());
    }
    let mut c = VmConfig {
        vcpu_count: vcpus,
        mem_mb: mem,
        kernel_path: kernel,
        initrd_path: initrd,
        cmdline: String::new(),
        disks: Vec::new(),
        nic_enabled: false,
        mac: engine_core::consts::DEFAULT_GUEST_MAC,
        port_forwards: Vec::new(),
        screen: Default::default(),
        ps2_enabled: false,
    };
    for (i, d) in disks.iter().enumerate() {
        // the first disk (EngineOS system) is read-only; instance data is rw
        c.disks.push(engine_core::config::DiskConfig {
            path: d.clone(),
            read_only: i == 0,
        });
    }
    // EngineOS boot parameters (android-x86 disk layout)
    let base = engine_core::arch::boot::android_cmdline("/android-9.0-r2", "/dev/vdb", true, false);
    c.cmdline = if cmdline.is_empty() {
        base
    } else {
        format!("{base} {cmdline}")
    };
    Ok(c)
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.cmd {
        Cmd::Run {
            kernel,
            initrd,
            disks,
            mem,
            vcpus,
            cmdline,
            serial_stdout,
            timeout,
        } => {
            match build_cfg(kernel, initrd, disks, mem, vcpus, cmdline)
                .and_then(|cfg| run_machine(cfg, serial_stdout, &[], timeout, 0))
            {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("engine-cli: {e}");
                    1
                }
            }
        }
        Cmd::BootTest {
            kernel,
            initrd,
            disks,
            mem,
            vcpus,
            cmdline,
            expects,
            linger,
            timeout,
        } => {
            match build_cfg(kernel, initrd, disks, mem, vcpus, cmdline)
                .and_then(|cfg| run_machine(cfg, true, &expects, timeout, linger))
            {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("engine-cli: {e}");
                    1
                }
            }
        }
        Cmd::InspectImage { dir } => match engine_image::EngineImage::open(&dir) {
            Ok(img) => {
                println!("{}", serde_json::to_string_pretty(&img.manifest).unwrap());
                println!("total_bytes: {}", img.total_bytes());
                0
            }
            Err(e) => {
                eprintln!("engine-cli: {e}");
                1
            }
        },
    };
    std::process::exit(code);
}

/// Run a VM; wait for markers (if any) or timeout; return Ok on success.
///
/// Some nested-KVM runner hosts deterministically reject VM-entry for a
/// given VMCS allocation (KVM_EXIT_FAIL_ENTRY: the stored segment state is
/// corrupted - see the hypervisor backend's verify loop), but the
/// corruption is per-VMCS-page random across machines: the same code
/// boots on some hosts of the fleet and not others. Recreating the whole
/// machine allocates fresh VMCS pages, so a rejected entry is retried on
/// a fresh allocation instead of failing the run.
fn run_machine(
    cfg: VmConfig,
    serial_stdout: bool,
    expects: &[String],
    timeout: u64,
    linger: u64,
) -> Result<(), String> {
    const ATTEMPTS: u32 = 4;
    for attempt in 1..=ATTEMPTS {
        match run_machine_once(cfg.clone(), serial_stdout, expects, timeout, linger) {
            Ok(()) => return Ok(()),
            Err(e)
                if attempt < ATTEMPTS
                    && (e.contains("KVM_EXIT_FAIL_ENTRY") || e.contains("does not round-trip")) =>
            {
                eprintln!(
                    "engine-cli: VM-entry rejected (attempt {attempt}/{ATTEMPTS}); \
                     recreating the machine on a fresh VMCS allocation"
                );
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("retry loop always returns from its last iteration")
}

fn run_machine_once(
    cfg: VmConfig,
    serial_stdout: bool,
    expects: &[String],
    timeout: u64,
    linger: u64,
) -> Result<(), String> {
    let machine =
        Arc::new(Machine::new(cfg, serial_stdout).map_err(|e| format!("machine setup: {e}"))?);
    println!("engine-cli: starting VM");
    machine.start().map_err(|e| format!("machine start: {e}"))?;

    if expects.is_empty() {
        let status = machine.wait(timeout);
        println!("engine-cli: {status:?}");
        println!("---- console tail ----");
        println!("{}", machine.console_tail(4000));
        return Ok(());
    }

    // poll the console for the expected markers
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut seen: Vec<bool> = expects.iter().map(|_| false).collect();
    let mut tail = String::new();
    loop {
        if Instant::now() >= deadline {
            println!("---- console tail ----");
            println!("{}", machine.console_tail(4000));
            let missing: Vec<String> = expects
                .iter()
                .enumerate()
                .filter(|(i, _)| !seen[*i])
                .map(|(_, e)| e.clone())
                .collect();
            return Err(format!(
                "boot test timed out; markers not seen: {missing:?}"
            ));
        }
        let console = machine.console_tail(256 * 1024);
        if console != tail {
            let changed = console != tail;
            tail = console.clone();
            if changed {
                for (i, e) in expects.iter().enumerate() {
                    if !seen[i] && console.contains(e.as_str()) {
                        seen[i] = true;
                        println!("engine-cli: marker seen: {e:?}");
                    }
                }
                if seen.iter().all(|s| *s) {
                    if linger > 0 {
                        println!("engine-cli: boot test passed; lingering {linger}s");
                        let linger_end = Instant::now() + Duration::from_secs(linger);
                        while Instant::now() < linger_end {
                            match machine.status() {
                                VmStatus::Failed(e) => {
                                    println!("engine-cli: vm failed during linger: {e}");
                                    break;
                                }
                                VmStatus::Stopped => {
                                    println!("engine-cli: vm stopped during linger");
                                    break;
                                }
                                _ => {}
                            }
                            std::thread::sleep(Duration::from_millis(500));
                        }
                        println!("---- console tail ----");
                        println!("{}", machine.console_tail(12000));
                    } else {
                        println!("engine-cli: boot test passed");
                    }
                    machine.shutdown();
                    machine.wait(10);
                    return Ok(());
                }
            }
        }
        match machine.status() {
            VmStatus::Failed(e) => return Err(format!("vm failed: {e}")),
            VmStatus::Stopped => {
                println!("---- console tail ----");
                println!("{}", machine.console_tail(4000));
                return Err("vm stopped before all markers appeared".into());
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
