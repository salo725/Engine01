//! Machine assembly and the vCPU run loop.
//!
//! The [`Machine`] wires: hypervisor + flat guest RAM + device model +
//! boot protocol + ACPI + mini-NAT into one running VM, then parks each
//! vCPU in its own thread. Design notes for performance:
//!
//! * The guest RAM is a single flat buffer shared with KVM - exits are
//!   answered with pointer arithmetic.
//! * With the in-kernel irqchip, a halted vCPU parks *inside* KVM_RUN -
//!   an idle VM costs zero userspace wakeups.
//! * The framebuffer is guest RAM: rendering reads pages directly.
//! * Shutdown wakes blocked KVM_RUNs with a self-directed signal
//!   (`SIGUSR1`, ignored process-wide) instead of polling timers.

use crate::arch::{acpi, boot};
use crate::config::VmConfig;
use crate::devices::i8042::I8042;
use crate::devices::pci::PciBus;
use crate::devices::pm::AcpiPm;
use crate::devices::rtc::Rtc;
use crate::devices::serial::Serial;
use crate::devices::vbe::VbeCard;
use crate::devices::virtio::blk::Blk;
use crate::devices::virtio::net::Net;
use crate::devices::virtio::VirtioPci;
use crate::devices::{IrqCtl, PioBus};
use crate::error::{CoreError, Result};
use crate::guestmem::GuestMemory;
use crate::hypervisor::{ExitReply, Hypervisor, Vcpu, VcpuExit};
use crate::net::nat::{HostFwd, Nat};
use crate::vm::helper::HelperRoute;
use crate::vm::metrics::Metrics;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// VM lifecycle state.
#[derive(Debug, Clone, PartialEq)]
pub enum VmStatus {
    /// Built, not started.
    Created,
    /// vCPUs running.
    Running,
    /// vCPUs parked at an exit boundary.
    Paused,
    /// Clean stop (guest power-off or user shutdown).
    Stopped,
    /// Failed with a message.
    Failed(String),
}

/// Console ring buffer size.
const CONSOLE_CAP: usize = 1 << 20;

/// A complete virtual machine.
/// One deferred host pointer event (see [`Machine::host_mouse`]).
#[derive(Clone, Copy, Debug)]
enum MouseIn {
    Move(i32, i32),
    Buttons(u8),
    Wheel(i32),
}

pub struct Machine {
    pub cfg: VmConfig,
    pub mem: Arc<GuestMemory>,
    pub pio_bus: Arc<PioBus>,
    pub serial_log: Arc<Mutex<Vec<u8>>>,
    /// The console UART; lock it to queue host input for the guest.
    pub serial: Arc<Mutex<Serial>>,
    pub i8042: Arc<Mutex<I8042>>,
    pub vbe: Arc<Mutex<VbeCard>>,
    pub pm: Arc<Mutex<AcpiPm>>,
    pub net: Option<Arc<Mutex<VirtioPci>>>,
    pub net_rxq: Option<crate::devices::virtio::net::RxQueue>,
    pub nat: Option<Arc<Mutex<Nat>>>,
    pub metrics: Arc<Metrics>,
    pub blk_metrics: Option<Arc<crate::devices::virtio::blk::BlkMetrics>>,
    pub net_metrics: Option<Arc<crate::devices::virtio::net::NetMetrics>>,
    pub poweroff: Arc<AtomicBool>,
    hypervisor: Arc<Mutex<Box<dyn Hypervisor>>>,
    boot: Mutex<Option<boot::BootState>>,
    status: Mutex<VmStatus>,
    shutdown: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    /// pthread ids for shutdown wake-ups (SIGUSR1); Windows wakes vCPUs
    /// through `Hypervisor::kick` instead.
    #[cfg(unix)]
    vcpu_tids: Arc<Mutex<Vec<usize>>>,
    /// Userspace 8259A pair (WHPX only; KVM uses its in-kernel irqchip).
    pic: Option<Arc<Mutex<crate::devices::pic::Pic>>>,
    /// The PIC claim closure the BSP's exit loop arms on the vCPU.
    pic_claim: Option<crate::hypervisor::PicClaim>,
    /// Deferred host pointer input (see [`MouseIn`]). Host threads (the
    /// CLI driver, the UI) must NOT touch the i8042 and raise IRQ lines
    /// directly: with the in-kernel irqchip a halted vCPU sleeps inside
    /// KVM_RUN, and the synchronous host-side chain (i8042 lock ->
    /// hypervisor lock -> KVM_IRQ_LINE) deadlocks against it - runs
    /// 46699803316 and 46706481736 both wedged forever inside
    /// `mouse_move` at the first scheduled pointer event, on an idle
    /// guest. Instead the host side only queues an event and SIGUSR1-kicks
    /// a vCPU (KVM_RUN returns EINTR even for an ignored signal); the
    /// vCPU exit loop drains the queue in the same single-threaded
    /// device context PIO exits already use - the path every working
    /// boot run has proven safe since the first milestone.
    host_mouse: Arc<Mutex<Vec<MouseIn>>>,
    /// The live enginehelper input route (serial UART, TCP, or none);
    /// see [`vm::helper`].
    helper: crate::vm::helper::HelperRoute,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    started_at: Mutex<Option<Instant>>,
}

/// The platform's hypervisor backend: KVM on Linux, WHPX on Windows.
fn build_hypervisor() -> Result<Box<dyn Hypervisor>> {
    crate::hypervisor::new_hypervisor()
}

impl Machine {
    /// Build a machine from a configuration (does not start it).
    pub fn new(cfg: VmConfig, serial_stdout: bool) -> Result<Machine> {
        cfg.validate()?;
        // hoisted before `cfg` moves into the machine struct
        let helper_transport = cfg.helper_transport;
        let mem = Arc::new(GuestMemory::new(cfg.mem_mb)?);

        // --- hypervisor -----------------------------------------------------
        // KVM on Linux, WHPX on Windows. `configure` runs here rather than
        // at first vCPU creation: the WHPX partition needs its vCPU-count
        // property (and setup) before memory can be mapped.
        let mut hyp = build_hypervisor()?;
        hyp.configure(cfg.vcpu_count)?;
        // WHPX has no in-kernel irqchip: the machine layer emulates the
        // 8259A pair itself (devices raise lines into it; the BSP's exit
        // loop claims the vector at injection time) and the kernel is told
        // `noapic` to stay on that pair instead of probing for an IOAPIC
        // that is not there.
        let use_pic = hyp.name() == "WHPX";
        let pic = use_pic.then(|| Arc::new(Mutex::new(crate::devices::pic::Pic::new())));
        let hypervisor = Arc::new(Mutex::new(hyp));

        {
            let mut h = hypervisor.lock().unwrap();
            h.set_user_memory(
                0,
                0,
                mem.low_buf().len() as u64,
                mem.low_buf().as_ptr() as *mut u8,
            )?;
            if !mem.high_buf().is_empty() {
                h.set_user_memory(
                    1,
                    crate::consts::MEM_4G,
                    mem.high_buf().len() as u64,
                    mem.high_buf().as_ptr() as *mut u8,
                )?;
            }
        }

        let irq_ctl = match &pic {
            Some(pic) => {
                // Device lines feed the userspace PIC; a raised output
                // kicks the BSP (it may sit blocked inside its run) so the
                // exit loop claims and injects the vector.
                let hv = Arc::clone(&hypervisor);
                let pic = Arc::clone(pic);
                IrqCtl::new(Arc::new(move |gsi, level| {
                    let output = {
                        let mut p = pic.lock().unwrap();
                        p.set_line(gsi, level);
                        p.output()
                    };
                    if output {
                        if let Ok(h) = hv.lock() {
                            h.kick(0);
                        }
                    }
                }))
            }
            None => {
                let hv = Arc::clone(&hypervisor);
                IrqCtl::new(Arc::new(move |gsi, level| {
                    if let Ok(h) = hv.lock() {
                        let _ = h.set_irq_line(gsi, level);
                    }
                }))
            }
        };

        // --- devices ---------------------------------------------------------
        let serial_log = Arc::new(Mutex::new(Vec::with_capacity(4096)));
        let log = Arc::clone(&serial_log);
        let trim_log = |buf: &mut Vec<u8>| {
            let excess = buf.len().saturating_sub(CONSOLE_CAP);
            if excess > 0 {
                buf.drain(..excess);
            }
        };
        let print = serial_stdout;
        // COM1 on IRQ 4: the 8250 driver needs the THRI line, or its
        // transmit drain falls back to a timer poll (~16 bytes per
        // tick) and userspace console output crawls
        let serial = Arc::new(Mutex::new(Serial::console(
            Box::new(move |b| {
                let mut buf = log.lock().unwrap();
                buf.push(b);
                trim_log(&mut buf);
                drop(buf);
                if print {
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = out.write_all(&[b]);
                    let _ = out.flush();
                }
            }),
            irq_ctl.clone(),
        )));

        let i8042 = Arc::new(Mutex::new(I8042::new(irq_ctl.clone())));
        let vbe = Arc::new(Mutex::new(VbeCard::new(
            cfg.screen.width,
            cfg.screen.height,
            mem.vram_gpa(),
        )));
        let pm = Arc::new(Mutex::new(AcpiPm::new()));
        let poweroff_flag = Arc::clone(&pm.lock().unwrap().poweroff);
        let rtc = Arc::new(Mutex::new(Rtc::new()));
        let pci = Arc::new(Mutex::new(PciBus::new()));

        // --- disks ------------------------------------------------------------
        let mut blk_metrics = None;
        for (i, d) in cfg.disks.iter().enumerate() {
            let line = 11u32.saturating_sub(i as u32).max(9);
            let blk = Blk::open(&d.path, d.read_only)?;
            let metrics = blk.metrics.clone();
            let transport = VirtioPci::new(Box::new(blk), Arc::clone(&mem), irq_ctl.clone(), line);
            blk_metrics = Some(metrics);
            pci.lock()
                .unwrap()
                .register(Arc::new(Mutex::new(transport)));
        }

        // --- network ----------------------------------------------------------
        let (net, net_rxq, nat, net_metrics) = if cfg.nic_enabled {
            let nat_shared: Arc<Mutex<Nat>> = Arc::new(Mutex::new({
                let fwd: Vec<HostFwd> = cfg
                    .port_forwards
                    .iter()
                    .map(|p| HostFwd {
                        host_port: p.host_port,
                        guest_port: p.guest_port,
                    })
                    .collect();
                Nat::new(cfg.mac, fwd, Nat::system_resolver())?
            }));
            let n = Arc::clone(&nat_shared);
            let guest_tx: crate::devices::virtio::net::GuestTx = Arc::new(move |frame: &[u8]| {
                if let Ok(mut nat) = n.try_lock() {
                    nat.guest_tx(frame);
                }
            });
            let backend = Net::new(cfg.mac, guest_tx);
            let metrics = backend.metrics.clone();
            let rxq = backend.rx_queue_handle();
            let transport = Arc::new(Mutex::new(VirtioPci::new(
                Box::new(backend),
                Arc::clone(&mem),
                irq_ctl.clone(),
                crate::consts::IRQ_FIRST_VIRTIO,
            )));
            let as_pci: Arc<Mutex<dyn crate::devices::pci::PciFunction>> = transport.clone();
            pci.lock().unwrap().register(as_pci);
            (Some(transport), Some(rxq), Some(nat_shared), Some(metrics))
        } else {
            (None, None, None, None)
        };

        // --- buses -------------------------------------------------------------
        let mut pio = PioBus::new();
        pio.register(
            serial.clone(),
            crate::consts::SERIAL_PORT,
            crate::consts::SERIAL_PORT + 7,
        );
        // The helper route's serial transport: COM2. Constructed here
        // (the sink needs the irq_ctl) and registered whether or not the
        // guest helper ever opens the line - the DSDT's COM2 device is
        // what makes the kernel enumerate ttyS1 at all.
        let helper_serial = match helper_transport {
            crate::config::HelperTransport::Serial => {
                let t = crate::vm::helper::HelperSerial::new(irq_ctl.clone());
                pio.register(
                    t.uart.clone(),
                    crate::vm::helper::HELPER_UART_PORT,
                    crate::vm::helper::HELPER_UART_PORT + 7,
                );
                Some(t)
            }
            _ => None,
        };
        pio.register(
            i8042.clone(),
            crate::consts::PS2_DATA_PORT,
            crate::consts::PS2_DATA_PORT,
        );
        pio.register(
            i8042.clone(),
            crate::consts::PS2_CMD_PORT,
            crate::consts::PS2_CMD_PORT,
        );
        pio.register(
            rtc.clone(),
            crate::consts::CMOS_ADDR_PORT,
            crate::consts::CMOS_DATA_PORT,
        );
        pio.register(
            vbe.clone(),
            crate::consts::VBE_DISPI_INDEX_PORT,
            crate::consts::VBE_DISPI_DATA_PORT,
        );
        pio.register(vbe.clone(), 0x3B0, 0x3DF); // inert VGA legacy window
        pio.register(
            pm.clone(),
            crate::consts::SMI_CMD_PORT,
            crate::consts::SMI_CMD_PORT,
        );
        pio.register(
            pm.clone(),
            crate::consts::PM1A_EVT_PORT,
            crate::consts::PM_TIMER_PORT + 3,
        );
        // The 8259A pair (WHPX path): master/slave command+data and the
        // ELCR ports the kernel probes during PIC init.
        if let Some(pic) = &pic {
            pio.register(pic.clone(), 0x20, 0x21);
            pio.register(pic.clone(), 0xA0, 0xA1);
            pio.register(pic.clone(), 0x4D0, 0x4D1);
        }
        pio.register_catch_all(pci.clone());
        let pio_bus = Arc::new(pio);

        // The claim the BSP's exit loop arms on its vCPU: vector selection
        // is the PIC's acknowledge cycle, so it runs exactly at injection
        // time (and may yield None - a spurious, already-dropped line).
        let pic_claim = pic.as_ref().map(|pic| {
            let pic = Arc::clone(pic);
            Arc::new(move || pic.lock().ok().and_then(|mut p| p.ack()))
                as crate::hypervisor::PicClaim
        });

        // --- firmware tables + kernel -------------------------------------------
        acpi::install(&mem, cfg.vcpu_count)?;
        let kernel = boot::BzImage::load(&cfg.kernel_path)?;
        let initrd = match &cfg.initrd_path {
            Some(p) => Some(std::fs::read(p)?),
            None => None,
        };
        let vram_gpa = mem.vram_gpa();
        let metrics = Arc::new(Metrics::default());
        // The WHPX boot stays on the userspace 8259A pair (see the PIC
        // wiring above); noapic keeps the kernel off the absent IOAPIC.
        let cmdline = if use_pic {
            format!("{} noapic", cfg.cmdline.trim_end())
        } else {
            cfg.cmdline.clone()
        };
        let boot_state = boot::setup(
            &mem,
            &kernel,
            initrd.as_deref(),
            &cmdline,
            boot::BootScreen {
                width: cfg.screen.width,
                height: cfg.screen.height,
                vram_gpa,
            },
        )?;
        drop(kernel);
        drop(initrd);

        Ok(Machine {
            cfg,
            mem,
            pio_bus,
            serial_log,
            serial,
            i8042,
            vbe,
            pm,
            net,
            net_rxq,
            nat,
            metrics,
            blk_metrics,
            net_metrics,
            poweroff: poweroff_flag,
            hypervisor,
            boot: Mutex::new(Some(boot_state)),
            status: Mutex::new(VmStatus::Created),
            shutdown: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            #[cfg(unix)]
            vcpu_tids: Arc::new(Mutex::new(Vec::new())),
            pic,
            pic_claim,
            host_mouse: Arc::new(Mutex::new(Vec::new())),
            helper: match helper_transport {
                // The serial transport was built alongside the PIO bus
                // (COM2's sink needs the irq controller); the guest's
                // kernel enumerates ttyS1 from the DSDT device, the
                // guest helper opens it, and events queue inside the
                // UART device until the guest reads them.
                crate::config::HelperTransport::Serial => {
                    HelperRoute::Serial(helper_serial.expect("serial helper built"))
                }
                // The TCP listener is independent of the vCPU threads
                // (pure TCP through the mini-NAT); ports scan upward
                // from the default so multi-instance machines do not
                // collide. A machine must still run without it (host
                // firewalls, no sockets in a test harness).
                crate::config::HelperTransport::Tcp => {
                    match crate::vm::helper::HelperHost::spawn(crate::vm::helper::HELPER_PORT) {
                        Ok(h) => HelperRoute::Tcp(h),
                        Err(e) => {
                            eprintln!("engine-core: enginehelper host unavailable: {e}");
                            HelperRoute::Off
                        }
                    }
                }
                crate::config::HelperTransport::Off => HelperRoute::Off,
            },
            threads: Mutex::new(Vec::new()),
            started_at: Mutex::new(None),
        })
    }

    /// Current status.
    pub fn status(&self) -> VmStatus {
        self.status.lock().unwrap().clone()
    }

    fn set_status(&self, s: VmStatus) {
        *self.status.lock().unwrap() = s;
    }

    /// Uptime in milliseconds.
    pub fn uptime_ms(&self) -> u64 {
        match *self.started_at.lock().unwrap() {
            Some(t) => t.elapsed().as_millis() as u64,
            None => 0,
        }
    }

    /// Start all vCPU threads and the network pump.
    pub fn start(self: &Arc<Self>) -> Result<()> {
        {
            let st = self.status.lock().unwrap();
            if *st != VmStatus::Created {
                return Err(CoreError::InvalidState(format!(
                    "cannot start from state {st:?}"
                )));
            }
        }

        // Create vCPUs and set boot state while the world is single-threaded.
        let boot_state = self
            .boot
            .lock()
            .unwrap()
            .take()
            .expect("boot state must exist until start");
        {
            let mut h = self.hypervisor.lock().unwrap();
            h.create_irqchip()?;
            // KVM needs the shadow TSS placed outside all memory slots
            // before the first KVM_RUN (the PCI hole always qualifies).
            h.set_tss_addr(crate::consts::KVM_SHADOW_TSS_ADDR)?;
            for id in 0..self.cfg.vcpu_count {
                let mut vcpu = h.create_vcpu(id)?;
                vcpu.set_boot_state(
                    boot_state.rip,
                    boot_state.rsi,
                    boot_state.gdt_base,
                    boot_state.gdt_len,
                )?;
                let machine = Arc::clone(self);
                let handle = std::thread::Builder::new()
                    .name(format!("engine01-vcpu-{id}"))
                    .spawn(move || machine.vcpu_loop(vcpu))?;
                self.threads.lock().unwrap().push(handle);
            }
        }

        // Network pump thread.
        if self.nat.is_some() && self.net.is_some() {
            let machine = Arc::clone(self);
            let handle = std::thread::Builder::new()
                .name("engine01-net".into())
                .spawn(move || machine.net_loop())?;
            self.threads.lock().unwrap().push(handle);
        }

        *self.started_at.lock().unwrap() = Some(Instant::now());
        self.set_status(VmStatus::Running);
        Ok(())
    }

    /// Block until the VM stops (timeout in seconds; 0 = forever).
    pub fn wait(&self, timeout_secs: u64) -> VmStatus {
        let deadline = if timeout_secs > 0 {
            Some(Instant::now() + std::time::Duration::from_secs(timeout_secs))
        } else {
            None
        };
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            match self.status() {
                VmStatus::Stopped => return VmStatus::Stopped,
                VmStatus::Failed(e) => return VmStatus::Failed(e),
                s => {
                    if deadline.map(|d| Instant::now() >= d).unwrap_or(false) {
                        return s;
                    }
                }
            }
        }
    }

    /// Request shutdown and wake blocked vCPUs.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        {
            let tids: Vec<usize> = self.vcpu_tids.lock().unwrap().clone();
            for t in tids {
                // SAFETY: the thread registered a live pthread id at start.
                unsafe {
                    libc::pthread_kill(t as libc::pthread_t, libc::SIGUSR1);
                }
            }
        }
        #[cfg(not(unix))]
        {
            // WHPX: cancel every VP's blocked run so the loops observe the
            // shutdown flag and exit instead of blocking forever.
            if let Ok(h) = self.hypervisor.lock() {
                for vp in 0..self.cfg.vcpu_count {
                    h.kick(vp);
                }
            }
        }
    }

    /// Pause (park at the next exit boundary).
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.set_status(VmStatus::Paused);
    }

    /// Resume.
    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.set_status(VmStatus::Running);
    }

    /// Whether a shutdown was requested.
    pub fn stopping(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    // ------------------------------------------------------------------
    // input from the UI
    // ------------------------------------------------------------------

    /// Send a key as a set-1 make code (`extended` = 0xE0 prefix).
    pub fn send_key(&self, make_code: u8, extended: bool, pressed: bool) {
        self.i8042
            .lock()
            .unwrap()
            .key_event(make_code, extended, pressed);
    }

    /// Relative mouse motion (queued; a vCPU injects it - see `host_mouse`).
    pub fn mouse_move(&self, dx: i32, dy: i32) {
        self.queue_mouse(MouseIn::Move(dx, dy));
    }

    /// Mouse button state: bit0 left, bit1 right, bit2 middle (queued).
    pub fn set_mouse_buttons(&self, state: u8) {
        self.queue_mouse(MouseIn::Buttons(state));
    }

    /// Mouse wheel: +1 up, -1 down (queued, one-packet transient).
    pub fn mouse_wheel(&self, dir: i32) {
        self.queue_mouse(MouseIn::Wheel(dir));
    }

    /// Queue a host pointer event and wake a vCPU to inject it.
    fn queue_mouse(&self, ev: MouseIn) {
        if let Ok(mut q) = self.host_mouse.lock() {
            q.push(ev);
        }
        self.kick_one_vcpu();
    }

    // ------------------------------------------------------------------
    // enginehelper route (absolute input; see `vm::helper`)
    // ------------------------------------------------------------------

    /// The TCP listener port (the guest helper connects to
    /// 10.0.2.2:<port>), or None on the serial transport / off.
    pub fn helper_port(&self) -> Option<u16> {
        self.helper.tcp_port()
    }

    /// True once the guest helper has connected and handshaken.
    pub fn helper_connected(&self) -> bool {
        self.helper.connected()
    }

    /// Tap the guest touchscreen at screen PIXELS (x,y), converted to
    /// the uinput ABS space the helper's virtual device reports. The
    /// tap goes straight to the window under the coordinates - no
    /// pointer state involved (unlike the PS/2 route).
    pub fn helper_tap(&self, x: u32, y: u32) {
        let (w, hh, _) = self.screen_mode();
        if w == 0 || hh == 0 {
            return;
        }
        let (ax, ay) = crate::vm::helper::pixel_to_abs(x, y, w, hh);
        self.helper.send_touch_down(ax, ay);
        self.helper.send_touch_up();
    }

    /// Touch-down (start of a drag) at screen pixels.
    pub fn helper_touch_down(&self, x: u32, y: u32) {
        let (w, hh, _) = self.screen_mode();
        if w == 0 || hh == 0 {
            return;
        }
        let (ax, ay) = crate::vm::helper::pixel_to_abs(x, y, w, hh);
        self.helper.send_touch_down(ax, ay);
    }

    /// Touch-move (drag) at screen pixels.
    pub fn helper_touch_move(&self, x: u32, y: u32) {
        let (w, hh, _) = self.screen_mode();
        if w == 0 || hh == 0 {
            return;
        }
        let (ax, ay) = crate::vm::helper::pixel_to_abs(x, y, w, hh);
        self.helper.send_touch_move(ax, ay);
    }

    /// Touch-up (end of a drag / tap).
    pub fn helper_touch_up(&self) {
        self.helper.send_touch_up();
    }

    /// Touch on multi-touch slot `slot`, in screen pixels. `down` is
    /// Some(true) for a touch-down, None for a move and Some(false)
    /// for a touch-up. Slot 0 goes out as the version 1 kinds 1/2/3
    /// (an older guest helper still understands it); slots 1.. use the
    /// version 2 kinds 7/8/9 with the slot in the last word.
    pub fn helper_touch_slot(&self, slot: u8, x: u32, y: u32, down: Option<bool>) {
        let (w, hh, _) = self.screen_mode();
        if w == 0 || hh == 0 {
            return;
        }
        let (ax, ay) = crate::vm::helper::pixel_to_abs(x, y, w, hh);
        let kind = match (slot, down) {
            (0, Some(true)) => 1,
            (0, None) => 2,
            (0, Some(false)) => 3,
            (_, Some(true)) => 7,
            (_, None) => 8,
            (_, Some(false)) => 9,
        };
        self.helper.send_raw(kind, ax, ay, slot as u32);
    }

    /// Key event through the helper's uinput keyboard (`code` is a
    /// Linux EVDDEV key code - KEY_BACK is 158, KEY_ENTER is 28; not
    /// Android keycodes, where BACK would be 4).
    pub fn helper_key(&self, code: u32, down: bool) {
        self.helper.send_key(code, down);
    }

    /// One raw enginehelper event (protocol v2): kinds 7/8/9 are a
    /// touch down/move/up on multi-touch slot `c` (slot 0 keeps the
    /// v1 kinds 1/2/3), kinds 10+ are guest commands (shake, rotate).
    pub fn helper_event(&self, kind: u32, a: u32, b: u32, c: u32) {
        self.helper.send_raw(kind, a, b, c);
    }

    /// Liveness ping; a connected guest helper answers with a pong
    /// (counted per transport; see [`vm::helper`]).
    pub fn helper_ping(&self) {
        self.helper.send_ping();
    }

    /// Key press + release in one call.
    pub fn helper_key_tap(&self, code: u32) {
        self.helper_key(code, true);
        self.helper_key(code, false);
    }

    /// Wake one vCPU so it drains the host input queue; a halted vCPU
    /// sits blocked inside KVM_RUN until this signal (EINTR).
    fn kick_one_vcpu(&self) {
        #[cfg(unix)]
        {
            if let Ok(tids) = self.vcpu_tids.lock() {
                if let Some(&t) = tids.first() {
                    // SAFETY: the thread registered a live pthread id at start.
                    unsafe {
                        libc::pthread_kill(t as libc::pthread_t, libc::SIGUSR1);
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            // WHPX: the blocked WHvRunVirtualProcessor returns with a
            // Canceled exit; the loop re-runs and drains the queue.
            if let Ok(h) = self.hypervisor.lock() {
                h.kick(0);
            }
        }
    }

    /// Drain deferred host pointer events into the i8042 from this
    /// (vCPU exit-loop) thread - the same device context PIO exits use.
    fn drain_host_mouse(&self) {
        let evs: Vec<MouseIn> = self
            .host_mouse
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        for ev in evs {
            let buttons = self.current_buttons();
            let (dx, dy, b) = match ev {
                MouseIn::Move(dx, dy) => (dx, dy, buttons),
                MouseIn::Buttons(b) => (0, 0, b),
                // wheel bits ride in the button byte for one packet
                MouseIn::Wheel(d) => (0, 0, buttons | if d > 0 { 0x08 } else { 0x10 }),
            };
            self.i8042.lock().unwrap().mouse_event(dx, dy, b);
            if matches!(ev, MouseIn::Wheel(_)) {
                // reset the transient wheel bits stored in the device
                self.i8042.lock().unwrap().mouse_event(0, 0, buttons);
            }
        }
    }

    fn current_buttons(&self) -> u8 {
        self.i8042.lock().unwrap().mouse_buttons
    }

    /// Current guest screen mode (width, height, bpp).
    pub fn screen_mode(&self) -> (u32, u32, u32) {
        self.vbe.lock().unwrap().mode()
    }

    /// The framebuffer as raw BGRA bytes inside guest RAM.
    pub fn vram(&self) -> &[u8] {
        self.mem.vram_slice()
    }

    /// Guest physical address of the framebuffer.
    pub fn vram_gpa(&self) -> u64 {
        self.mem.vram_gpa()
    }

    /// Last `n` bytes of the console log.
    pub fn console_tail(&self, n: usize) -> String {
        let buf = self.serial_log.lock().unwrap();
        let start = buf.len().saturating_sub(n);
        let bytes = &buf[start..];
        // keep printable ASCII and newlines
        bytes
            .iter()
            .map(|b| match b {
                b'\n' | b'\r' | b'\t' => *b as char,
                0x20..=0x7E => *b as char,
                _ => ' ',
            })
            .collect()
    }

    /// Type host input into the guest console: the bytes queue behind
    /// the UART's RBR and surface to the guest as console input (RDAI
    /// on IRQ 4). The guest tty buffers them, so typing before a shell
    /// prompt is up is fine - the shell reads them once it starts.
    pub fn type_bytes(&self, bytes: &[u8]) {
        self.serial.lock().unwrap().rx_bytes(bytes);
    }

    /// Metrics snapshot.
    pub fn metrics_snapshot(&self) -> crate::vm::metrics::MetricsSnapshot {
        self.metrics
            .snapshot(self.blk_metrics.as_ref(), self.net_metrics.as_ref())
    }

    // ------------------------------------------------------------------
    // run loops
    // ------------------------------------------------------------------

    fn vcpu_loop(self: Arc<Self>, mut vcpu: Box<dyn Vcpu>) {
        #[cfg(unix)]
        {
            // register for shutdown wake-ups; ignore SIGUSR1 process-wide
            // SAFETY: installing SIG_IGN for SIGUSR1.
            unsafe {
                libc::signal(libc::SIGUSR1, libc::SIG_IGN);
            }
            let tid = unsafe { libc::pthread_self() } as usize;
            if let Ok(mut tids) = self.vcpu_tids.lock() {
                tids.push(tid);
            }
        }
        let mut reply = ExitReply::None;
        let mut last_uptime = Instant::now();
        let mut debug_exits = std::env::var("ENGINE01_DEBUG_EXITS").is_ok();
        let mut debug_n = 0u32;
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if self.paused.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            self.drain_host_mouse();
            // The userspace PIC rides the BSP: when its output is high the
            // vCPU gets the claim to consume at the inject (acknowledge)
            // moment. APs never take PIC lines; passing None also clears
            // any claim armed on them.
            if let Some(pic) = &self.pic {
                let claim = if vcpu.id() == 0 && pic.lock().unwrap().output() {
                    self.pic_claim.clone()
                } else {
                    None
                };
                vcpu.inject_irq(claim);
            }
            let exit = match vcpu.run(reply) {
                Ok(e) => e,
                Err(e) => {
                    self.set_status(VmStatus::Failed(format!("vcpu {}: {e}", vcpu.id())));
                    break;
                }
            };
            if debug_exits {
                // The earlyprintk UART chatter (0x3f8-0x3ff) eats the exit
                // budget long before the kernel reaches PCI init (arch
                // initcall, ~0.44 s guest time), hiding exactly the
                // traffic this log exists for: PCI config cycles
                // (0xcf8/0xcfc), ACPI (0xb2/0x604/0x608), i8042 (0x60/0x64).
                // Skip the UART and raise the cap accordingly.
                let is_uart = |p: u16| (0x3F8..=0x3FF).contains(&p);
                let skip_uart = match &exit {
                    VcpuExit::IoOut { port, .. } | VcpuExit::IoIn { port, .. } => is_uart(*port),
                    _ => false,
                };
                if !skip_uart {
                    eprintln!("engine01: exit vcpu{} = {:?}", vcpu.id(), exit);
                    debug_n += 1;
                    if debug_n >= 20_000 {
                        debug_exits = false;
                    }
                }
            }
            if last_uptime.elapsed() >= std::time::Duration::from_millis(250) {
                last_uptime = Instant::now();
                let _ = self.metrics.uptime_ms.fetch_add(250, Ordering::Relaxed);
            }
            reply = match exit {
                VcpuExit::Hlt => ExitReply::None,
                VcpuExit::IoOut { port, size, value } => {
                    self.metrics.io_exits.fetch_add(1, Ordering::Relaxed);
                    self.metrics.total_exits.fetch_add(1, Ordering::Relaxed);
                    self.pio_bus.write(port, size, value);
                    ExitReply::None
                }
                VcpuExit::IoIn { port, size } => {
                    self.metrics.io_exits.fetch_add(1, Ordering::Relaxed);
                    self.metrics.total_exits.fetch_add(1, Ordering::Relaxed);
                    ExitReply::Value(self.pio_bus.read(port, size) as u64)
                }
                VcpuExit::MmioWrite { gpa, size, value } => {
                    self.metrics.mmio_exits.fetch_add(1, Ordering::Relaxed);
                    self.metrics.total_exits.fetch_add(1, Ordering::Relaxed);
                    // No MMIO BARs outside RAM: log-quiet ignore.
                    let _ = (gpa, size, value);
                    ExitReply::None
                }
                VcpuExit::MmioRead { gpa, size } => {
                    self.metrics.mmio_exits.fetch_add(1, Ordering::Relaxed);
                    self.metrics.total_exits.fetch_add(1, Ordering::Relaxed);
                    let _ = (gpa, size);
                    ExitReply::Value(0)
                }
                VcpuExit::Wrmsr { msr, value } => {
                    self.metrics.msr_exits.fetch_add(1, Ordering::Relaxed);
                    let _ = (msr, value);
                    ExitReply::None
                }
                VcpuExit::Rdmsr { msr } => {
                    self.metrics.msr_exits.fetch_add(1, Ordering::Relaxed);
                    let _ = msr;
                    ExitReply::Value(0)
                }
                VcpuExit::Interrupted | VcpuExit::IrqWindow => ExitReply::None,
                VcpuExit::Shutdown | VcpuExit::SystemEvent(_) => {
                    // Post-mortem evidence for boot debugging: register dump
                    // plus the instruction bytes at the faulting RIP.
                    if let Some(rip) = vcpu.debug_dump() {
                        let mut code = [0u8; 16];
                        if self.mem.read(rip, &mut code).is_ok() {
                            eprintln!(
                                "engine01: vcpu{} guest code @ rip: {}",
                                vcpu.id(),
                                code.iter()
                                    .map(|b| format!("{b:02x}"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            );
                        }
                    }
                    self.shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                VcpuExit::Fail(msg) => {
                    self.set_status(VmStatus::Failed(msg));
                    self.shutdown.store(true, Ordering::SeqCst);
                    break;
                }
            };
            if self.poweroff.load(Ordering::SeqCst) {
                self.shutdown.store(true, Ordering::SeqCst);
                break;
            }
        }
        // mark stopped if this is the first thread to finish and the VM did
        // not fail
        if let VmStatus::Running | VmStatus::Paused = self.status() {
            self.set_status(VmStatus::Stopped);
        }
    }

    fn net_loop(self: Arc<Self>) {
        while !self.shutdown.load(Ordering::SeqCst) {
            if let (Some(nat), Some(rxq), Some(transport)) = (&self.nat, &self.net_rxq, &self.net) {
                let frames = {
                    let mut n = nat.lock().unwrap();
                    n.pump();
                    n.drain_rx()
                };
                if !frames.is_empty() {
                    let mut q = rxq.lock().unwrap();
                    for f in frames {
                        q.push_back(f);
                    }
                }
                // deliver into guest-posted receive buffers
                transport.lock().unwrap().process_queue(0);
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }
}

/// A cheap cloneable handle for UI threads.
pub struct MachineHandle(pub Arc<Machine>);

impl Clone for MachineHandle {
    fn clone(&self) -> Self {
        MachineHandle(Arc::clone(&self.0))
    }
}

impl std::ops::Deref for MachineHandle {
    type Target = Machine;
    fn deref(&self) -> &Machine {
        &self.0
    }
}
