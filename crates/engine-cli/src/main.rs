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
        /// Attach the virtio-net NIC with the mini-NAT.
        #[arg(long)]
        nic: bool,
        /// Stop after N seconds (0 = forever).
        #[arg(long, default_value_t = 0)]
        timeout: u64,
        /// Guest screen size, WIDTHxHEIGHT (default 1280x720).
        #[arg(long)]
        screen: Option<String>,
    },
    /// Diagnose this host: which hypervisor backend the build uses, whether
    /// it is available, how to enable it when it is not, and a hardware
    /// smoke test that runs a few guest instructions on it.
    Doctor,
    /// Import an EngineOS bundle (.tar.gz): extract, verify the embedded
    /// SHA256SUMS, and print the manifest. Prints the bundle directory
    /// whose kernel/initrd/disk files `run` and `boot-test` take.
    Import {
        /// Bundle archive (.tar.gz).
        #[arg(long)]
        archive: PathBuf,
        /// Directory to extract into (default: next to the archive).
        #[arg(long)]
        dest: Option<PathBuf>,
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
        /// Type this text into the guest console `--type-delay` seconds
        /// after all --expect markers appear; "\n" escapes become
        /// newlines (drives the booted shell interactively).
        #[arg(long = "type")]
        type_text: Option<String>,
        /// Seconds after the markers appear before --type runs (the
        /// console shell needs time to come up; input typed early just
        /// buffers in the guest tty, so err on the late side).
        #[arg(long, default_value_t = 15)]
        type_delay: u64,
        /// Console substring that must appear after --type ran
        /// (repeatable; checked at the end of the linger window).
        #[arg(long = "expect-typed")]
        expects_typed: Vec<String>,
        /// Save framebuffer dumps as PREFIX-tNN.ppm every 15 s during
        /// the linger window, plus PREFIX-final.ppm at the end (the
        /// PPM format needs no image dependency; convert on the host).
        #[arg(long = "screenshot")]
        screenshot: Option<String>,
        /// Scheduled PS/2 pointer events during the linger window:
        /// "T:move:DX:DY; T:click; T:wheel:DIR" where T is seconds
        /// after the markers appear, e.g. "55:move:180:120;59:click".
        /// Fires through the engine's IntelliMouse on IRQ 12.
        #[arg(long = "pointer")]
        pointer: Option<String>,
        /// Scheduled enginehelper events during the linger window:
        /// "T:tap:X:Y; T:down:X:Y; T:move:X:Y; T:up; T:key:CODE" where
        /// T is seconds after the markers appear, X:Y are screen
        /// pixels, and CODE is a Linux EVDDEV key code (e.g.
        /// "50:tap:372:630;60:key:158" taps the mapped Gallery icon,
        /// then presses BACK - evdev KEY_BACK is 158, not Android's
        /// keycode 4). Fires through the guest's uinput devices over
        /// the serial helper route (the product input path).
        #[arg(long = "helper")]
        helper: Option<String>,
        /// Attach the virtio-net NIC with the mini-NAT (the enginehelper
        /// input route and ADB port forwards need guest networking).
        #[arg(long)]
        nic: bool,
        /// Keep the VM running this many seconds after all markers appear,
        /// then print the console tail before passing (collects evidence of
        /// how far the guest boots past the required milestones).
        #[arg(long, default_value_t = 0)]
        linger: u64,
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Guest screen size, WIDTHxHEIGHT (default 1280x720).
        #[arg(long)]
        screen: Option<String>,
    },
    /// Show an EngineOS bundle manifest.
    InspectImage {
        /// Bundle directory.
        dir: PathBuf,
    },
}

/// The VM-defining flags `run` and `boot-test` share.
struct VmArgs {
    kernel: PathBuf,
    initrd: Option<PathBuf>,
    disks: Vec<PathBuf>,
    mem: u64,
    vcpus: u32,
    cmdline: String,
    nic: bool,
    screen: Option<(u32, u32)>,
}

fn build_cfg(args: VmArgs) -> Result<VmConfig, String> {
    let VmArgs {
        kernel,
        initrd,
        disks,
        mem,
        vcpus,
        cmdline,
        nic,
        screen,
    } = args;
    if disks.is_empty() {
        return Err("at least one --disk is required".into());
    }
    let screen = match screen {
        Some((w, h)) => engine_core::config::ScreenConfig {
            width: w,
            height: h,
        },
        None => Default::default(),
    };
    let mut c = VmConfig {
        vcpu_count: vcpus,
        mem_mb: mem,
        kernel_path: kernel,
        initrd_path: initrd,
        cmdline: String::new(),
        disks: Vec::new(),
        nic_enabled: nic,
        mac: engine_core::consts::DEFAULT_GUEST_MAC,
        port_forwards: Vec::new(),
        screen,
        ps2_enabled: false,
        // the CLI has no input router of its own: the Machine's helper
        // route is the --helper schedule's target. Serial: the second
        // UART (ttyS1) - works with zero guest kernel-module
        // dependencies, unlike TCP through the mini-NAT.
        helper_transport: engine_core::config::HelperTransport::Serial,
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

/// Parse a WIDTHxHEIGHT screen size.
fn parse_screen(spec: Option<&str>) -> Result<Option<(u32, u32)>, String> {
    let Some(s) = spec else {
        return Ok(None);
    };
    let (w, h) = s
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("'{}' is not WIDTHxHEIGHT (for example 1280x720)", s))?;
    let w: u32 = w
        .trim()
        .parse()
        .map_err(|_| format!("bad width in '{}'", s))?;
    let h: u32 = h
        .trim()
        .parse()
        .map_err(|_| format!("bad height in '{}'", s))?;
    if !(320..=7680).contains(&w) || !(320..=4320).contains(&h) {
        return Err(format!("{}x{} is outside the supported range", w, h));
    }
    Ok(Some((w, h)))
}

/// `engine-cli doctor`: the host's virtualization status and a hardware
/// smoke test. Exit code 0 when the hypervisor is ready and the smoke test
/// passes, 2 otherwise (the report says which step failed and why).
fn cmd_doctor() -> i32 {
    println!("Engine01 doctor");
    println!(
        "  platform : {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let info = engine_core::hypervisor_info();
    println!("  backend  : {}", info.backend);
    println!(
        "  status   : {}",
        if info.available {
            "available"
        } else {
            "NOT available"
        }
    );
    println!("  detail   : {}", info.detail);
    if let Some(hint) = &info.hint {
        println!("  fix      : {hint}");
    }
    println!();
    println!("Hardware smoke test (a three-instruction guest)");
    let steps = engine_core::hypervisor_smoke_test();
    let mut failed = false;
    for s in &steps {
        match &s.result {
            Ok(()) => println!("  [ ok ] {}", s.name),
            Err(e) => {
                println!("  [FAIL] {}: {}", s.name, e);
                failed = true;
            }
        }
    }
    println!();
    if info.available && !failed {
        println!("Result: the hypervisor is ready - the emulator can boot EngineOS on this host.");
        0
    } else {
        println!("Result: the emulator cannot run virtual machines on this host until the fix above is applied.");
        2
    }
}

/// `engine-cli import`: extract a bundle archive, verify it, print the
/// manifest and the bundle directory.
fn cmd_import(archive: &std::path::Path, dest: Option<&std::path::Path>) -> Result<(), String> {
    let dest_dir = dest.map(|d| d.to_path_buf()).unwrap_or_else(|| {
        archive
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    });
    println!("engine-cli: extracting {} ...", archive.display());
    let dir = engine_image::bundle::extract_bundle(archive, &dest_dir)?;
    engine_image::bundle::verify_sums(&dir)?;
    let img = engine_image::EngineImage::open(&dir)?;
    let m = &img.manifest;
    println!(
        "engine-cli: imported {} v{} (Android {})",
        m.name, m.version, m.android
    );
    println!("engine-cli: bundle dir: {}", dir.display());
    println!("engine-cli: kernel: {}", img.paths.kernel.display());
    println!("engine-cli: ramdisk: {}", img.paths.ramdisk.display());
    println!("engine-cli: disk: {}", img.paths.disk.display());
    println!(
        "engine-cli: data template: {}",
        img.paths.data_template.display()
    );
    println!("engine-cli: cmdline: {}", m.kernel_cmdline);
    Ok(())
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
            nic,
            timeout,
            screen,
        } => {
            let screen = match parse_screen(screen.as_deref()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("engine-cli: --screen: {e}");
                    std::process::exit(1);
                }
            };
            match build_cfg(VmArgs {
                kernel,
                initrd,
                disks,
                mem,
                vcpus,
                cmdline,
                nic,
                screen,
            })
            .and_then(|cfg| {
                run_machine(
                    cfg,
                    BootTestOpts {
                        serial_stdout,
                        expects: &[],
                        type_text: None,
                        type_delay: 0,
                        expects_typed: &[],
                        screenshot: None,
                        pointer: &[],
                        helper: &[],
                        linger: 0,
                        timeout,
                    },
                )
            }) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("engine-cli: {e}");
                    1
                }
            }
        }
        Cmd::Doctor => cmd_doctor(),
        Cmd::Import { archive, dest } => match cmd_import(&archive, dest.as_deref()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("engine-cli: {e}");
                1
            }
        },
        Cmd::BootTest {
            kernel,
            initrd,
            disks,
            mem,
            vcpus,
            cmdline,
            expects,
            type_text,
            type_delay,
            expects_typed,
            screenshot,
            pointer,
            helper,
            nic,
            linger,
            timeout,
            screen,
        } => {
            let screen = match parse_screen(screen.as_deref()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("engine-cli: --screen: {e}");
                    std::process::exit(1);
                }
            };
            let pointer_events = match parse_pointer_spec(pointer.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("engine-cli: --pointer: {e}");
                    std::process::exit(1);
                }
            };
            let helper_events = match parse_helper_spec(helper.as_deref()) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("engine-cli: --helper: {e}");
                    std::process::exit(1);
                }
            };
            if !helper_events.is_empty() {
                println!(
                    "engine-cli: helper schedule: {} events",
                    helper_events.len()
                );
            }
            match build_cfg(VmArgs {
                kernel,
                initrd,
                disks,
                mem,
                vcpus,
                cmdline,
                nic,
                screen,
            })
            .and_then(|cfg| {
                run_machine(
                    cfg,
                    BootTestOpts {
                        serial_stdout: true,
                        expects: &expects,
                        type_text: type_text.as_deref(),
                        type_delay,
                        expects_typed: &expects_typed,
                        screenshot: screenshot.as_deref(),
                        pointer: &pointer_events,
                        helper: &helper_events,
                        linger,
                        timeout,
                    },
                )
            }) {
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
/// Options for the boot-test driver.
#[derive(Clone, Copy)]
struct BootTestOpts<'a> {
    serial_stdout: bool,
    expects: &'a [String],
    /// Text typed into the guest console after the markers appear.
    type_text: Option<&'a str>,
    /// Seconds after the markers before typing.
    type_delay: u64,
    /// Markers that must appear after typing ran (checked at linger end).
    expects_typed: &'a [String],
    /// Framebuffer dump prefix; PPM shots every 15 s during linger.
    screenshot: Option<&'a str>,
    /// Scheduled PS/2 pointer events (seconds-into-linger, action).
    pointer: &'a [(u64, PointerEvent)],
    /// Scheduled enginehelper events (seconds-into-linger, action).
    helper: &'a [(u64, HelperEvent)],
    linger: u64,
    timeout: u64,
}

/// One scheduled guest pointer action.
#[derive(Clone, Copy, Debug)]
enum PointerEvent {
    /// Relative motion delta.
    Move(i32, i32),
    /// Left button press + release.
    Click,
    /// Wheel: +1 up, -1 down.
    Wheel(i32),
}

/// Parse the --pointer schedule: "T:move:DX:DY; T:click; T:wheel:DIR".
fn parse_pointer_spec(spec: Option<&str>) -> Result<Vec<(u64, PointerEvent)>, String> {
    let Some(spec) = spec else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for item in spec.split(';') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let parts: Vec<&str> = item.split(':').map(str::trim).collect();
        let t: u64 = parts
            .first()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad time in '{item}'"))?;
        let ev = match parts.get(1).copied().unwrap_or("") {
            "move" => {
                let dx: i32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad dx in '{item}'"))?;
                let dy: i32 = parts
                    .get(3)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad dy in '{item}'"))?;
                PointerEvent::Move(dx, dy)
            }
            "click" => PointerEvent::Click,
            "wheel" => {
                let dir: i32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad dir in '{item}'"))?;
                PointerEvent::Wheel(dir)
            }
            other => return Err(format!("unknown action '{other}' in '{item}'")),
        };
        events.push((t, ev));
    }
    if events.is_empty() {
        return Err("no events in schedule".into());
    }
    events.sort_by_key(|(t, _)| *t);
    Ok(events)
}

/// One scheduled enginehelper action (screen pixels; the Machine API
/// converts to the uinput ABS space).
#[derive(Clone, Copy, Debug)]
enum HelperEvent {
    /// Tap (touch down + up).
    Tap(u32, u32),
    /// Touch down (start of a drag).
    Down(u32, u32),
    /// Touch move (drag).
    Move(u32, u32),
    /// Touch up.
    Up,
    /// Key press + release (Linux evdev code).
    Key(u32),
}

/// Parse the --helper schedule: "T:tap:X:Y; T:down:X:Y; T:move:X:Y;
/// T:up; T:key:CODE".
fn parse_helper_spec(spec: Option<&str>) -> Result<Vec<(u64, HelperEvent)>, String> {
    let Some(spec) = spec else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for item in spec.split(';') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let parts: Vec<&str> = item.split(':').map(str::trim).collect();
        let t: u64 = parts
            .first()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad time in '{item}'"))?;
        let ev = match parts.get(1).copied().unwrap_or("") {
            "tap" => {
                let x: u32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad x in '{item}'"))?;
                let y: u32 = parts
                    .get(3)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad y in '{item}'"))?;
                HelperEvent::Tap(x, y)
            }
            "down" => {
                let x: u32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad x in '{item}'"))?;
                let y: u32 = parts
                    .get(3)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad y in '{item}'"))?;
                HelperEvent::Down(x, y)
            }
            "move" => {
                let x: u32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad x in '{item}'"))?;
                let y: u32 = parts
                    .get(3)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad y in '{item}'"))?;
                HelperEvent::Move(x, y)
            }
            "up" => HelperEvent::Up,
            "key" => {
                let code: u32 = parts
                    .get(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("bad key code in '{item}'"))?;
                HelperEvent::Key(code)
            }
            other => return Err(format!("unknown action '{other}' in '{item}'")),
        };
        events.push((t, ev));
    }
    if events.is_empty() {
        return Err("no events in schedule".into());
    }
    events.sort_by_key(|(t, _)| *t);
    Ok(events)
}

fn run_machine(cfg: VmConfig, opts: BootTestOpts) -> Result<(), String> {
    const ATTEMPTS: u32 = 4;
    for attempt in 1..=ATTEMPTS {
        match run_machine_once(cfg.clone(), opts) {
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

/// Save the current framebuffer as a PPM (dependency-free): one numbered
/// shot per call site tags it, e.g. `PREFIX-t030` -> PREFIX-t030.ppm.
fn save_framebuffer(machine: &Machine, tag: &str) -> std::io::Result<String> {
    let (w, h, _bpp) = machine.screen_mode();
    let stride = w as usize * 4;
    let vram = machine.vram();
    let mut out = Vec::with_capacity(64 + w as usize * h as usize * 3);
    out.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for row in 0..h as usize {
        let src = &vram[row * stride..row * stride + stride];
        let mut i = 0usize;
        while i + 3 < src.len() {
            // BGRA framebuffer -> PPM RGB
            out.extend_from_slice(&[src[i + 2], src[i + 1], src[i]]);
            i += 4;
        }
    }
    let path = format!("{tag}.ppm");
    if let Some(parent) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, &out)?;
    Ok(path)
}

fn run_machine_once(cfg: VmConfig, opts: BootTestOpts) -> Result<(), String> {
    let machine =
        Arc::new(Machine::new(cfg, opts.serial_stdout).map_err(|e| format!("machine setup: {e}"))?);
    println!("engine-cli: starting VM");
    machine.start().map_err(|e| format!("machine start: {e}"))?;

    // Watchdog: if the driver itself wedges (a host-side device deadlock,
    // a hung ioctl, a stuck stdout), the CI step would idle until the
    // 6 h job timeout with no evidence. Cap the whole boot test - markers
    // plus linger plus grace - and exit hard from this independent
    // thread with the console tail, so every run ends with diagnostics.
    {
        let m = Arc::clone(&machine);
        let secs = opts.timeout + opts.linger + 90;
        std::thread::Builder::new()
            .name("engine01-watchdog".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(secs));
                println!("engine-cli: WATCHDOG: main thread stuck for >{secs}s; forcing exit");
                println!("---- console tail ----");
                println!("{}", m.console_tail(4000));
                std::process::exit(2);
            })
            .map_err(|e| format!("watchdog spawn: {e}"))?;
    }

    let expects = opts.expects;
    if expects.is_empty() {
        let status = machine.wait(opts.timeout);
        println!("engine-cli: {status:?}");
        println!("---- console tail ----");
        println!("{}", machine.console_tail(4000));
        return Ok(());
    }

    // poll the console for the expected markers
    let deadline = Instant::now() + Duration::from_secs(opts.timeout);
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
                    // typing needs the linger window to cover the delay
                    // plus the response time
                    let linger = if opts.type_text.is_some() {
                        opts.linger.max(opts.type_delay + 90)
                    } else {
                        opts.linger
                    };
                    if linger > 0 {
                        println!("engine-cli: boot test passed; lingering {linger}s");
                        let type_at = Instant::now() + Duration::from_secs(opts.type_delay);
                        let typed = opts.type_text.map(|t| {
                            // "\n" escapes become real newlines
                            t.replace("\\n", "\n")
                        });
                        let linger_end = Instant::now() + Duration::from_secs(linger);
                        let linger_start = Instant::now();
                        let mut type_done = false;
                        let mut next_shot = Instant::now();
                        let mut next_beat = Instant::now() + Duration::from_secs(5);
                        let mut next_pointer = 0usize;
                        let mut next_helper = 0usize;
                        let mut helper_was_connected = false;
                        while Instant::now() < linger_end {
                            // the guest helper connecting is an event worth
                            // a log line (the schedule's zero-hour depends
                            // on it: taps before the connect are queued,
                            // not delivered)
                            let hc = machine.helper_connected();
                            if hc && !helper_was_connected {
                                println!(
                                    "engine-cli: enginehelper connected ({})",
                                    machine
                                        .helper_port()
                                        .map(|p| format!("tcp port {p}"))
                                        .unwrap_or_else(|| "serial ttyS1".into())
                                );
                            }
                            helper_was_connected = hc;
                            // heartbeat: the live CI log stays small without
                            // the exit spam, so a hang is visible to the
                            // second (last heartbeat + which phase follows)
                            if Instant::now() >= next_beat {
                                println!(
                                    "engine-cli: linger t={}s",
                                    linger_start.elapsed().as_secs()
                                );
                                next_beat += Duration::from_secs(5);
                            }
                            if let Some(text) = typed.as_ref() {
                                if !type_done && Instant::now() >= type_at {
                                    println!(
                                        "engine-cli: typing {} bytes into the console",
                                        text.len()
                                    );
                                    machine.type_bytes(text.as_bytes());
                                    type_done = true;
                                }
                            }
                            while next_pointer < opts.pointer.len()
                                && linger_start.elapsed()
                                    >= Duration::from_secs(opts.pointer[next_pointer].0)
                            {
                                let ev = opts.pointer[next_pointer].1;
                                next_pointer += 1;
                                match ev {
                                    PointerEvent::Move(dx, dy) => {
                                        println!("engine-cli: pointer move ({dx},{dy})");
                                        machine.mouse_move(dx, dy);
                                    }
                                    PointerEvent::Click => {
                                        println!("engine-cli: pointer click");
                                        machine.set_mouse_buttons(1);
                                        std::thread::sleep(Duration::from_millis(120));
                                        machine.set_mouse_buttons(0);
                                    }
                                    PointerEvent::Wheel(dir) => {
                                        println!("engine-cli: pointer wheel {dir}");
                                        machine.mouse_wheel(dir);
                                    }
                                }
                            }
                            while next_helper < opts.helper.len()
                                && linger_start.elapsed()
                                    >= Duration::from_secs(opts.helper[next_helper].0)
                            {
                                let ev = opts.helper[next_helper].1;
                                next_helper += 1;
                                match ev {
                                    HelperEvent::Tap(x, y) => {
                                        println!("engine-cli: helper tap ({x},{y})");
                                        machine.helper_tap(x, y);
                                    }
                                    HelperEvent::Down(x, y) => {
                                        println!("engine-cli: helper touch down ({x},{y})");
                                        machine.helper_touch_down(x, y);
                                    }
                                    HelperEvent::Move(x, y) => {
                                        println!("engine-cli: helper touch move ({x},{y})");
                                        machine.helper_touch_move(x, y);
                                    }
                                    HelperEvent::Up => {
                                        println!("engine-cli: helper touch up");
                                        machine.helper_touch_up();
                                    }
                                    HelperEvent::Key(code) => {
                                        println!("engine-cli: helper key {code}");
                                        machine.helper_key_tap(code);
                                    }
                                }
                            }
                            if let Some(prefix) = opts.screenshot {
                                if Instant::now() >= next_shot {
                                    let t = linger_start.elapsed().as_secs();
                                    match save_framebuffer(&machine, &format!("{prefix}-t{t:03}")) {
                                        Ok(path) => {
                                            println!("engine-cli: screenshot saved: {path}")
                                        }
                                        Err(e) => {
                                            eprintln!("engine-cli: screenshot failed: {e}")
                                        }
                                    }
                                    next_shot += Duration::from_secs(15);
                                }
                            }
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
                        println!("engine-cli: linger loop ended");
                        println!("---- console tail ----");
                        println!("{}", machine.console_tail(12000));
                        // final framebuffer state (launcher / boot animation)
                        if let Some(prefix) = opts.screenshot {
                            match save_framebuffer(&machine, &format!("{prefix}-final")) {
                                Ok(path) => println!("engine-cli: screenshot saved: {path}"),
                                Err(e) => eprintln!("engine-cli: screenshot failed: {e}"),
                            }
                        }
                        // markers that must appear once the typed commands ran
                        let missing_typed: Vec<String> = opts
                            .expects_typed
                            .iter()
                            .filter(|m| !machine.console_tail(256 * 1024).contains(m.as_str()))
                            .cloned()
                            .collect();
                        if !missing_typed.is_empty() {
                            return Err(format!(
                                "typed-response markers not seen: {missing_typed:?}"
                            ));
                        }
                    } else {
                        println!("engine-cli: boot test passed");
                    }
                    println!("engine-cli: shutting down VM");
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
