//! Host side of the enginehelper input route.
//!
//! The guest's `enginehelper` process (built with the Android NDK,
//! installed into the system image, started by init at boot) receives
//! 16-byte touch/key events from the host over one of two transports:
//!
//! * TCP through the engine's mini-NAT to `10.0.2.2:<port>` (QEMU
//!   user-mode semantics, which the NAT maps to host localhost) - the
//!   generic route, which needs guest networking;
//! * a second 16550 UART (COM2, 0x2f8, IRQ 3, declared as a PNP0501
//!   device in the DSDT) - the android-x86 9.0-r2 image ships no
//!   virtio_net module at all (run 46910544656: `Network is
//!   unreachable` forever, `/proc/config.gz` says CONFIG_VIRTIO_NET=m
//!   but no virtio_net.ko exists anywhere in the ISO), while the
//!   8250 driver and the PNP0501 binding are built into every kernel.
//!   The events queue inside the UART device - the same RBR path the
//!   typed console proves on COM1 - and the guest's writes go to the
//!   sink, where the stream below is parsed.
//!
//! This is the product's input path: absolute-coordinate touch events
//! (the uinput touchscreen the helper creates) and key events, the
//! same mechanism the app-open proof validated. Unlike the emulated
//! PS/2 pointer it needs no guest pointer state - taps go straight to
//! the window under the coordinates.
//!
//! Wire protocol (matches `crates/enginehelper/src/main.rs`):
//! 8-byte hello `{magic "E01H" LE u32, version LE u32}` from the
//! guest, then 16-byte events `{kind u32, a u32, b u32, c u32}`:
//! 1 touch down (x=a, y=b), 2 touch move, 3 touch up, 4 key
//! (code=a, down=b), 5 ping -> 6 pong (value=a). Touch coordinates
//! are in the uinput ABS space 0..32767, which Android maps linearly
//! onto the display; [`Machine::helper_tap`] converts screen pixels.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const HELPER_MAGIC: u32 = 0x4831_3045; // "E01H"
pub const HELPER_VERSION: u32 = 1;

const EV_TOUCH_DOWN: u32 = 1;
const EV_TOUCH_MOVE: u32 = 2;
const EV_TOUCH_UP: u32 = 3;
const EV_KEY_EVENT: u32 = 4;
const EV_PING: u32 = 5;

/// Default listener port (the helper's default connect target).
pub const HELPER_PORT: u16 = 55551;

/// Encode one wire event.
fn encode(kind: u32, a: u32, b: u32, c: u32) -> [u8; 16] {
    let mut e = [0u8; 16];
    e[0..4].copy_from_slice(&kind.to_le_bytes());
    e[4..8].copy_from_slice(&a.to_le_bytes());
    e[8..12].copy_from_slice(&b.to_le_bytes());
    e[12..16].copy_from_slice(&c.to_le_bytes());
    e
}

/// The listening side of the enginehelper connection.
///
/// One background thread accepts a single guest connection at a time;
/// events pushed from the engine are queued (bounded, so a dead
/// helper cannot grow host memory) and written to the live socket.
/// If the guest helper dies and its init service restarts it, the
/// next connection resumes draining the queue.
pub struct HelperHost {
    port: u16,
    queue: Arc<Mutex<VecDeque<[u8; 16]>>>,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    /// Events actually written to a live guest socket.
    pub sent: AtomicU64,
    /// Pongs received (connectivity liveness checks).
    pub pongs: AtomicU64,
}

impl HelperHost {
    /// Bind localhost starting at `preferred` (port 0 lets the OS
    /// choose) and spawn the accept/relay thread.
    pub fn spawn(preferred: u16) -> std::io::Result<Arc<HelperHost>> {
        let listener = if preferred == 0 {
            TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?
        } else {
            // scan a small window so multi-instance machines each get
            // their own helper port
            let mut last_err = None;
            let mut ok = None;
            for p in preferred..preferred + 64 {
                match TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, p)) {
                    Ok(l) => {
                        ok = Some(l);
                        break;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            ok.ok_or_else(|| {
                last_err.unwrap_or_else(|| std::io::Error::other("helper port scan failed"))
            })?
        };
        let port = listener.local_addr()?.port();
        let host = Arc::new(HelperHost {
            port,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            connected: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(AtomicBool::new(false)),
            sent: AtomicU64::new(0),
            pongs: AtomicU64::new(0),
        });
        let q = host.queue.clone();
        let conn = host.connected.clone();
        let down = host.shutdown.clone();
        // one strong reference for the relay thread; the thread exits
        // on the shutdown flag, releasing it
        let h = host.clone();
        std::thread::Builder::new()
            .name("engine-helper-host".into())
            .spawn(move || {
                let _ = listener.set_nonblocking(true);
                let mut live: Option<TcpStream> = None;
                loop {
                    if down.load(Ordering::Relaxed) {
                        return;
                    }
                    // accept when idle (single guest at a time)
                    if live.is_none() {
                        if let Ok((mut s, _)) = listener.accept() {
                            if handshake(&mut s) {
                                let _ = s.set_nonblocking(true);
                                live = Some(s);
                                conn.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    if let Some(s) = live.as_mut() {
                        // drain pongs (non-blocking) and the event queue
                        let mut buf = [0u8; 16];
                        loop {
                            match s.read(&mut buf) {
                                Ok(0) => break,
                                Ok(_) => {
                                    h.pongs.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                                Err(_) => break,
                            }
                        }
                        let mut n = 0u64;
                        while let Some(ev) = {
                            let mut g = q.lock().unwrap();
                            g.pop_front()
                        } {
                            if s.write_all(&ev).is_err() {
                                live = None;
                                conn.store(false, Ordering::Relaxed);
                                break;
                            }
                            n += 1;
                        }
                        if n > 0 {
                            h.sent.fetch_add(n, Ordering::Relaxed);
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
            })?;
        Ok(host)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Queue one event (dropping the oldest when full: input is
    /// time-sensitive, a stale move is worth less than the latest).
    fn push(&self, ev: [u8; 16]) {
        let mut q = self.queue.lock().unwrap();
        if q.len() >= 4096 {
            q.pop_front();
        }
        q.push_back(ev);
    }

    /// Touch down at ABS coordinates (0..32767).
    pub fn send_touch_down(&self, x: u32, y: u32) {
        self.push(encode(EV_TOUCH_DOWN, x.min(32767), y.min(32767), 0));
    }

    /// Touch move (only valid while a touch is down).
    pub fn send_touch_move(&self, x: u32, y: u32) {
        self.push(encode(EV_TOUCH_MOVE, x.min(32767), y.min(32767), 0));
    }

    /// Touch up.
    pub fn send_touch_up(&self) {
        self.push(encode(EV_TOUCH_UP, 0, 0, 0));
    }

    /// Key event (`code` is a Linux evdev key code).
    pub fn send_key(&self, code: u32, down: bool) {
        self.push(encode(EV_KEY_EVENT, code, u32::from(down), 0));
    }

    /// Liveness ping.
    pub fn send_ping(&self) {
        self.push(encode(EV_PING, 1, 0, 0));
    }
}

// ---------------------------------------------------------------------------
// The serial transport (COM2)
// ---------------------------------------------------------------------------

/// The guest->host byte stream from COM2: the first 8 bytes are the
/// hello, every later 16-byte unit a pong. Nothing else ever crosses
/// this line (it is not the console), so the framing is exact.
#[derive(Default)]
struct HelperSerialRx {
    buf: Vec<u8>,
}

impl HelperSerialRx {
    /// Feed one guest-written byte; flips `connected` on a valid hello.
    fn feed(&mut self, b: u8, signals: &HelperSignals) {
        self.buf.push(b);
        if !signals.connected.load(Ordering::Relaxed) {
            if self.buf.len() < 8 {
                return;
            }
            let ok = {
                let h = &self.buf[..8];
                let magic = u32::from_le_bytes(h[0..4].try_into().unwrap());
                let version = u32::from_le_bytes(h[4..8].try_into().unwrap());
                magic == HELPER_MAGIC && version == HELPER_VERSION
            };
            self.buf.clear();
            if ok {
                signals.connected.store(true, Ordering::Relaxed);
            }
        } else if self.buf.len() >= 16 {
            let kind = u32::from_le_bytes(self.buf[0..4].try_into().unwrap());
            self.buf.drain(..16);
            if kind == EV_PONG {
                signals.pongs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The counters and flags the sink shares with [`HelperSerial`].
struct HelperSignals {
    connected: AtomicBool,
    pongs: AtomicU64,
}

/// A pong reply kind (matches the helper's wire protocol).
const EV_PONG: u32 = 6;

/// COM2's I/O window and line (mirrors the DSDT's COM2 device).
pub const HELPER_UART_PORT: u16 = 0x2F8;
pub const HELPER_UART_IRQ: u32 = 3;
/// Bound the in-UART event backlog: 256 events' worth of bytes.
const HELPER_UART_CAP: usize = 4096;

/// The serial transport: owns the COM2 UART device and speaks the same
/// event protocol as [`HelperHost`] over its RBR/sink pair.
pub struct HelperSerial {
    /// The COM2 device (register it at the PIO bus; the Machine does).
    pub uart: Arc<Mutex<crate::devices::serial::Serial>>,
    signals: Arc<HelperSignals>,
    /// Events written into the UART.
    pub sent: AtomicU64,
}

impl HelperSerial {
    /// Build the transport and its UART (not yet PIO-registered; the
    /// caller owns that so a Machine can wire it into its bus).
    pub fn new(irq: crate::devices::IrqCtl) -> Arc<HelperSerial> {
        let signals = Arc::new(HelperSignals {
            connected: AtomicBool::new(false),
            pongs: AtomicU64::new(0),
        });
        let s = signals.clone();
        let rx_sink = Arc::new(Mutex::new(HelperSerialRx::default()));
        let uart = crate::devices::serial::Serial::new(
            HELPER_UART_PORT,
            Box::new(move |b| {
                if let Ok(mut g) = rx_sink.lock() {
                    g.feed(b, &s);
                }
            }),
            irq,
            HELPER_UART_IRQ,
        );
        Arc::new(HelperSerial {
            uart: Arc::new(Mutex::new(uart)),
            signals,
            sent: AtomicU64::new(0),
        })
    }

    /// True once the guest helper's hello arrived over COM2.
    pub fn connected(&self) -> bool {
        self.signals.connected.load(Ordering::Relaxed)
    }

    /// Pongs received so far.
    pub fn pongs(&self) -> u64 {
        self.signals.pongs.load(Ordering::Relaxed)
    }

    /// Queue one event into the UART (bounded: a stale backlog is
    /// worth less than the latest event - drop-oldest like the TCP
    /// route's queue).
    fn push(&self, ev: [u8; 16]) {
        if let Ok(mut u) = self.uart.lock() {
            if u.rx_pending() + ev.len() > HELPER_UART_CAP {
                let excess = u.rx_pending() + ev.len() - HELPER_UART_CAP;
                u.rx_pop_oldest(excess);
            }
            u.rx_bytes(&ev);
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
    }

    /// Touch down at ABS coordinates (0..32767).
    pub fn send_touch_down(&self, x: u32, y: u32) {
        self.push(encode(EV_TOUCH_DOWN, x.min(32767), y.min(32767), 0));
    }

    /// Touch move (only valid while a touch is down).
    pub fn send_touch_move(&self, x: u32, y: u32) {
        self.push(encode(EV_TOUCH_MOVE, x.min(32767), y.min(32767), 0));
    }

    /// Touch up.
    pub fn send_touch_up(&self) {
        self.push(encode(EV_TOUCH_UP, 0, 0, 0));
    }

    /// Key event (`code` is a Linux evdev key code).
    pub fn send_key(&self, code: u32, down: bool) {
        self.push(encode(EV_KEY_EVENT, code, u32::from(down), 0));
    }

    /// Liveness ping.
    pub fn send_ping(&self) {
        self.push(encode(EV_PING, 1, 0, 0));
    }
}

/// The live enginehelper route: which transport carries the product
/// input events for this machine.
pub enum HelperRoute {
    /// No route (the caller owns input itself).
    Off,
    /// COM2: the second UART (see [`HelperSerial`]).
    Serial(Arc<HelperSerial>),
    /// The TCP listener through the mini-NAT (see [`HelperHost`]).
    Tcp(Arc<HelperHost>),
}

impl HelperRoute {
    /// True once the guest helper has connected and handshaken.
    pub fn connected(&self) -> bool {
        match self {
            HelperRoute::Off => false,
            HelperRoute::Serial(s) => s.connected(),
            HelperRoute::Tcp(h) => h.connected(),
        }
    }

    /// The TCP listener port, when this is the TCP transport.
    pub fn tcp_port(&self) -> Option<u16> {
        match self {
            HelperRoute::Tcp(h) => Some(h.port()),
            _ => None,
        }
    }

    pub(crate) fn send_touch_down(&self, x: u32, y: u32) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.send_touch_down(x, y),
            HelperRoute::Tcp(h) => h.send_touch_down(x, y),
        }
    }

    pub(crate) fn send_touch_move(&self, x: u32, y: u32) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.send_touch_move(x, y),
            HelperRoute::Tcp(h) => h.send_touch_move(x, y),
        }
    }

    pub(crate) fn send_touch_up(&self) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.send_touch_up(),
            HelperRoute::Tcp(h) => h.send_touch_up(),
        }
    }

    pub(crate) fn send_key(&self, code: u32, down: bool) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.send_key(code, down),
            HelperRoute::Tcp(h) => h.send_key(code, down),
        }
    }

    pub(crate) fn send_ping(&self) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.send_ping(),
            HelperRoute::Tcp(h) => h.send_ping(),
        }
    }

    /// One raw wire event (protocol v2 kinds: multi-touch slots 7..9,
    /// guest commands 10..). Older guest helpers ignore unknown kinds.
    pub(crate) fn send_raw(&self, kind: u32, a: u32, b: u32, c: u32) {
        match self {
            HelperRoute::Off => {}
            HelperRoute::Serial(s) => s.push(encode(kind, a, b, c)),
            HelperRoute::Tcp(h) => h.push(encode(kind, a, b, c)),
        }
    }
}

/// Read the 8-byte E01H hello with a bounded wait.
fn handshake(s: &mut TcpStream) -> bool {
    let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(1500)));
    let mut hello = [0u8; 8];
    let mut got = 0;
    while got < 8 {
        match s.read(&mut hello[got..]) {
            Ok(0) => return false,
            Ok(n) => got += n,
            Err(_) => return false,
        }
    }
    let magic = u32::from_le_bytes(hello[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(hello[4..8].try_into().unwrap());
    let _ = s.set_read_timeout(None);
    magic == HELPER_MAGIC && version == HELPER_VERSION
}

/// Convert screen pixels to the helper's ABS space (0..32767),
/// matching the linear mapping Android's input pipeline applies to
/// the uinput touchscreen's reported range.
pub fn pixel_to_abs(x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
    let ax = if w <= 1 {
        x
    } else {
        x.min(w - 1) * 32767 / (w - 1)
    };
    let ay = if h <= 1 {
        y
    } else {
        y.min(h - 1) * 32767 / (h - 1)
    };
    (ax.min(32767), ay.min(32767))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::PioDevice;

    /// Read one byte from the UART as the guest would (RBR read at the
    /// COM2 window).
    fn guest_read(uart: &mut crate::devices::serial::Serial) -> u8 {
        uart.pio_read(HELPER_UART_PORT, 1) as u8
    }

    /// Write one byte into the UART as the guest would (THR write).
    fn guest_write(uart: &mut crate::devices::serial::Serial, b: u8) {
        uart.pio_write(HELPER_UART_PORT, 1, u32::from(b));
    }

    #[test]
    fn helper_serial_round_trip_through_the_uart() {
        // The serial transport queues events exactly like the TCP one:
        // the 16-byte wire units surface from the RBR in order, and a
        // full event cycle (down, move, up, key, ping) reads back
        // byte-identical to the TCP encoding.
        let t = HelperSerial::new(crate::devices::IrqCtl::null());
        t.send_touch_down(100, 200);
        t.send_touch_move(150, 220);
        t.send_touch_up();
        t.send_key(4, true);
        t.send_ping();
        assert_eq!(t.sent.load(Ordering::Relaxed), 5);
        let mut got = [0u8; 16 * 5];
        {
            let mut u = t.uart.lock().unwrap();
            for b in got.iter_mut() {
                *b = guest_read(&mut u);
            }
        }
        let ev = |i: usize| {
            (
                u32::from_le_bytes(got[i * 16..i * 16 + 4].try_into().unwrap()),
                u32::from_le_bytes(got[i * 16 + 4..i * 16 + 8].try_into().unwrap()),
                u32::from_le_bytes(got[i * 16 + 8..i * 16 + 12].try_into().unwrap()),
            )
        };
        assert_eq!(ev(0), (1, 100, 200)); // down
        assert_eq!(ev(1), (2, 150, 220)); // move
        assert_eq!(ev(2), (3, 0, 0)); // up
        assert_eq!(ev(3), (4, 4, 1)); // key down
        assert_eq!(ev(4).0, 5); // ping
                                // the queue drained exactly
        assert_eq!(t.uart.lock().unwrap().rx_pending(), 0);
    }

    #[test]
    fn helper_serial_hello_and_pong_via_guest_writes() {
        // The guest helper's hello (8 bytes into the THR) flips
        // connected; later 16-byte units count as pongs.
        let t = HelperSerial::new(crate::devices::IrqCtl::null());
        let mut hello = [0u8; 8];
        hello[0..4].copy_from_slice(&HELPER_MAGIC.to_le_bytes());
        hello[4..8].copy_from_slice(&HELPER_VERSION.to_le_bytes());
        {
            let mut u = t.uart.lock().unwrap();
            for b in hello {
                guest_write(&mut u, b);
            }
        }
        assert!(t.connected());
        assert_eq!(t.pongs(), 0);
        let pong = encode(EV_PONG, 1, 0, 0);
        {
            let mut u = t.uart.lock().unwrap();
            for b in pong {
                guest_write(&mut u, b);
            }
        }
        assert_eq!(t.pongs(), 1);
    }

    #[test]
    fn helper_serial_hello_rejects_bad_magic() {
        let t = HelperSerial::new(crate::devices::IrqCtl::null());
        {
            let mut u = t.uart.lock().unwrap();
            for b in [0u8; 8] {
                guest_write(&mut u, b);
            }
        }
        assert!(!t.connected());
    }

    #[test]
    fn helper_serial_queue_is_bounded() {
        // 300 queued events exceed the 4096-byte cap; the oldest bytes
        // drop, the latest event survives intact (a stale backlog is
        // worth less than the newest input).
        let t = HelperSerial::new(crate::devices::IrqCtl::null());
        for i in 0..300u32 {
            t.send_touch_down(i, i);
        }
        let mut u = t.uart.lock().unwrap();
        assert!(u.rx_pending() <= 4096 + 16);
        // the last event is intact at the tail
        let mut tail = [0u8; 16];
        let pending = u.rx_pending();
        for _ in 0..(pending - 16) {
            guest_read(&mut u);
        }
        for b in tail.iter_mut() {
            *b = guest_read(&mut u);
        }
        assert_eq!(
            u32::from_le_bytes(tail[4..8].try_into().unwrap()),
            299,
            "the newest event must survive the bound"
        );
    }

    #[test]
    fn event_encoding_matches_helper_wire_format() {
        // kind 1 (touch down) with x=372,y=630: LE fields
        assert_eq!(
            encode(EV_TOUCH_DOWN, 372, 630, 0),
            [
                1, 0, 0, 0, // kind
                0x74, 0x01, 0, 0, // 372 LE
                0x76, 0x02, 0, 0, // 630 LE
                0, 0, 0, 0
            ]
        );
        // key: kind 4, code 4 (BACK) pressed
        assert_eq!(encode(EV_KEY_EVENT, 4, 1, 0)[0..4], [4, 0, 0, 0]);
        assert_eq!(encode(EV_KEY_EVENT, 4, 1, 0)[4..8], [4, 0, 0, 0]);
        assert_eq!(encode(EV_KEY_EVENT, 4, 1, 0)[8..12], [1, 0, 0, 0]);
    }

    #[test]
    fn pixel_to_abs_maps_display_linearly() {
        // a 1280x720 display: corners, center, and the mapped Gallery
        // icon center from the app-open proof
        assert_eq!(pixel_to_abs(0, 0, 1280, 720), (0, 0));
        assert_eq!(pixel_to_abs(1279, 719, 1280, 720), (32767, 32767));
        assert_eq!(pixel_to_abs(640, 360, 1280, 720), (16396, 16406));
        assert_eq!(pixel_to_abs(372, 630, 1280, 720), (9530, 28711));
        // clamped out-of-range
        assert_eq!(pixel_to_abs(5000, 5000, 1280, 720), (32767, 32767));
    }

    #[test]
    fn helper_host_round_trip_over_real_socket() {
        // port 0: the OS picks a free port; a fake helper connects,
        // handshakes, and receives queued events in wire order.
        let host = HelperHost::spawn(0).expect("bind helper host");
        let mut fake = TcpStream::connect(("127.0.0.1", host.port())).unwrap();
        let mut hello = [0u8; 8];
        hello[0..4].copy_from_slice(&HELPER_MAGIC.to_le_bytes());
        hello[4..8].copy_from_slice(&HELPER_VERSION.to_le_bytes());
        fake.write_all(&hello).unwrap();
        // wait for the host thread to register the connection
        for _ in 0..200 {
            if host.connected() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(host.connected());
        host.send_touch_down(100, 200);
        host.send_touch_move(150, 220);
        host.send_touch_up();
        host.send_key(4, true);
        host.send_ping();
        let mut got = [0u8; 16 * 5];
        let mut off = 0;
        while off < got.len() {
            match fake.read(&mut got[off..]) {
                Ok(0) => panic!("socket closed early"),
                Ok(n) => off += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    panic!("not enough events: {off}/{}", got.len())
                }
                Err(e) => panic!("read: {e}"),
            }
        }
        let ev = |i: usize| {
            (
                u32::from_le_bytes(got[i * 16..i * 16 + 4].try_into().unwrap()),
                u32::from_le_bytes(got[i * 16 + 4..i * 16 + 8].try_into().unwrap()),
                u32::from_le_bytes(got[i * 16 + 8..i * 16 + 12].try_into().unwrap()),
            )
        };
        assert_eq!(ev(0), (1, 100, 200)); // down
        assert_eq!(ev(1), (2, 150, 220)); // move
        assert_eq!(ev(2), (3, 0, 0)); // up
        assert_eq!(ev(3), (4, 4, 1)); // key down
        assert_eq!(ev(4).0, 5); // ping
                                // the writer thread counts a send only after the socket write
                                // completes - it can lag the bytes' arrival, so poll briefly
                                // instead of racing it (a loaded CI runner once failed this)
        for _ in 0..200 {
            if host.sent.load(Ordering::Relaxed) == 5 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(host.sent.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn bad_handshake_is_rejected() {
        let host = HelperHost::spawn(0).expect("bind helper host");
        let mut fake = TcpStream::connect(("127.0.0.1", host.port())).unwrap();
        fake.write_all(&[0u8; 8]).unwrap(); // wrong magic
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!host.connected());
    }
}
