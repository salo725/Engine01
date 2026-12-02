//! Host side of the enginehelper input route.
//!
//! The guest's `enginehelper` process (built with the Android NDK,
//! installed into the system image, started by init at boot) connects
//! back through the engine's mini-NAT to `10.0.2.2:<port>` - QEMU
//! user-mode semantics, which the NAT maps to host localhost. This
//! module owns the listening side of that connection and the event
//! queue the rest of the engine pushes into it.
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
