//! # enginehelper
//!
//! Android-side input injector for Engine01, built with the Android NDK
//! (x86_64). It runs inside the guest, connects to the host over the
//! mini-NAT (10.0.2.2:55551), and injects every received event into the
//! kernel through **uinput** virtual devices - a multitouch touchscreen
//! and an evdev keyboard. One socket read per event: no shells, no
//! per-event processes, game-grade latency.
//!
//! Requires root (`adb root` on the EngineOS build runs adbd as root):
//!
//! ```sh
//! adb root
//! adb push enginehelper /data/local/tmp/enginehelper
//! adb shell chmod +x /data/local/tmp/enginehelper
//! adb shell /data/local/tmp/enginehelper 10.0.2.2 55551 &
//! ```
//!
//! Wire protocol (little-endian): a 16-byte hello (magic "E01H", version
//! 1), then 16-byte events `{kind u32, a u32, b u32, c u32}`:
//!
//! | kind | meaning | fields |
//! |------|---------|--------|
//! | 1 | touch down | x=a, y=b |
//! | 2 | touch move | x=a, y=b |
//! | 3 | touch up | - |
//! | 4 | key | code=a, down=b |
//! | 5 | ping | value=a (replies kind 6) |
//! | 6 | pong (helper -> host) | value=a |

use std::io::{Read, Write};
use std::net::TcpStream;

const HELPER_MAGIC: u32 = 0x4831_3045; // "E01H"
const HELPER_VERSION: u32 = 1;

// event kinds (host -> helper)
const EV_TOUCH_DOWN: u32 = 1;
const EV_TOUCH_MOVE: u32 = 2;
const EV_TOUCH_UP: u32 = 3;
const EV_KEY_EVENT: u32 = 4;
const EV_PING: u32 = 5;
const EV_PONG: u32 = 6;

// evdev constants
const EV_SYN_CODE: u16 = 0x00;
const EV_KEY_CODE: u16 = 0x01;
const EV_ABS_CODE: u16 = 0x03;
const SYN_REPORT: u16 = 0;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_SLOT: u16 = 0x2f;
const BTN_TOUCH: u16 = 0x14a;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const BTN_TOOL_FINGER: u16 = 0x145;

// uinput ioctls (Linux uapi). Request numbers follow asm-generic/ioctl.h:
// _IOC_WRITE = 1 (the _IOW direction - the UI_SET_* family), _IOC_READ =
// 2 (_IOR), _IOC_NONE = 0 (_IO). The SET family with direction 2 (run
// 46921623419: 'uinput ioctl failed (errno 22)') is an unrecognized
// request number - EINVAL before any device setup happens. The request
// type also differs by libc: glibc's ioctl takes c_ulong, bionic's
// (Android) takes c_int - alias it per target so the same source
// cross-builds (the bit patterns are identical either way).
#[cfg(target_os = "android")]
type IoctlReq = libc::c_int;
#[cfg(not(target_os = "android"))]
type IoctlReq = libc::c_ulong;

const fn ioc(dir: u64, typ: u8, nr: u8, size: u8) -> IoctlReq {
    ((dir << 30) | ((size as u64) << 16) | ((typ as u64) << 8) | (nr as u64)) as IoctlReq
}
const UI_SET_EVBIT: IoctlReq = ioc(1, b'U', 100, 4); // _IOW('U', 100, int)
const UI_SET_KEYBIT: IoctlReq = ioc(1, b'U', 101, 4); // _IOW('U', 101, int)
const UI_SET_ABSBIT: IoctlReq = ioc(1, b'U', 103, 4); // _IOW('U', 103, int)
const UI_DEV_CREATE: IoctlReq = ioc(0, b'U', 1, 0); // _IO('U', 1)
const UI_GET_SYSNAME: IoctlReq = ioc(2, b'U', 44, 3); // _IOR('U', 44, char[3])

/// `struct uinput_user_dev` (Linux uapi).
#[repr(C)]
struct UinputUserDev {
    name: [u8; 80],
    id_bustype: u16,
    id_vendor: u16,
    id_product: u16,
    id_version: u16,
    ff_effects_max: u32,
    absmax: [i32; 64],
    absmin: [i32; 64],
    absfuzz: [i32; 64],
    absflat: [i32; 64],
}

impl UinputUserDev {
    fn zeroed(name: &str) -> UinputUserDev {
        let mut d: UinputUserDev = unsafe { std::mem::zeroed() };
        for (i, b) in name.bytes().take(79).enumerate() {
            d.name[i] = b;
        }
        d
    }
}

/// A uinput virtual device.
struct UinputDev {
    fd: i32,
}

#[cfg(unix)]
impl UinputDev {
    fn open(name: &str) -> Result<UinputDev, String> {
        let fd = unsafe {
            libc::open(
                c"/dev/uinput".as_ptr() as *const libc::c_char,
                libc::O_WRONLY | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err("cannot open /dev/uinput (root required: run `adb root` first)".into());
        }
        let dev = UinputDev { fd };
        let set = |ioctl: IoctlReq, arg: libc::c_int| -> Result<(), String> {
            let r = unsafe { libc::ioctl(dev.fd, ioctl, arg) };
            if r < 0 {
                Err(format!(
                    "uinput ioctl failed (errno {})",
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
                ))
            } else {
                Ok(())
            }
        };
        set(UI_SET_EVBIT, EV_KEY_CODE as i32)?;
        set(UI_SET_EVBIT, EV_ABS_CODE as i32)?;
        set(UI_SET_EVBIT, EV_SYN_CODE as i32)?;
        set(UI_SET_KEYBIT, BTN_TOUCH as i32)?;
        set(UI_SET_KEYBIT, BTN_TOOL_FINGER as i32)?;
        set(UI_SET_ABSBIT, ABS_MT_SLOT as i32)?;
        set(UI_SET_ABSBIT, ABS_MT_TRACKING_ID as i32)?;
        set(UI_SET_ABSBIT, ABS_MT_POSITION_X as i32)?;
        set(UI_SET_ABSBIT, ABS_MT_POSITION_Y as i32)?;
        set(UI_SET_ABSBIT, ABS_X as i32)?;
        set(UI_SET_ABSBIT, ABS_Y as i32)?;

        let mut udev = UinputUserDev::zeroed(name);
        udev.id_bustype = 0x06; // virtual bus
        udev.id_vendor = 0xE001;
        udev.id_product = 0x0110;
        udev.id_version = 1;
        // absinfo arrays are indexed by absolute code
        for code in [ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y] {
            udev.absmax[code as usize] = 32767;
            udev.absmin[code as usize] = 0;
        }
        let w = unsafe {
            libc::write(
                fd,
                &udev as *const UinputUserDev as *const libc::c_void,
                std::mem::size_of::<UinputUserDev>(),
            )
        };
        if w < 0 {
            return Err("uinput: write uinput_user_dev failed".into());
        }
        let r = unsafe { libc::ioctl(fd, UI_DEV_CREATE, 0) };
        if r < 0 {
            return Err("uinput: UI_DEV_CREATE failed".into());
        }
        // best effort: fetch the sysname (presence check only)
        let mut sysname = [0u8; 64];
        let _ = unsafe {
            libc::ioctl(
                fd,
                UI_GET_SYSNAME,
                sysname.as_mut_ptr() as *mut libc::c_void,
            )
        };
        Ok(dev)
    }

    /// Emit one input event (protocol B multitouch for the touch device).
    fn emit(&self, typ: u16, code: u16, value: i32) {
        #[repr(C)]
        struct InputEvent {
            tv_sec: i64,
            tv_usec: i64,
            typ: u16,
            code: u16,
            value: i32,
        }
        // Real timestamps, like actual hardware: Android's InputReader
        // derives gesture timing (tap vs long-press, fling velocity)
        // from event times, and a stream of zero timestamps is at best
        // a degenerate gesture and at worst poisoned dispatch timeouts.
        let mut ts = libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        };
        unsafe {
            libc::gettimeofday(&mut ts, std::ptr::null_mut());
        }
        let ev = InputEvent {
            tv_sec: ts.tv_sec,
            tv_usec: ts.tv_usec,
            typ,
            code,
            value,
        };
        unsafe {
            let p = &ev as *const InputEvent as *const libc::c_void;
            let total = std::mem::size_of::<InputEvent>();
            let mut written = 0usize;
            while written < total {
                let n = libc::write(
                    self.fd,
                    (p as *const u8).add(written) as *const libc::c_void,
                    total - written,
                );
                if n <= 0 {
                    return;
                }
                written += n as usize;
            }
        }
    }

    fn sync(&self) {
        self.emit(EV_SYN_CODE, SYN_REPORT, 0);
    }

    /// Touch sequence helpers (single slot, protocol B).
    fn touch(&self, tracking_id: i32, x: i32, y: i32, touch: bool) {
        self.emit(EV_ABS_CODE, ABS_MT_SLOT, 0);
        self.emit(EV_ABS_CODE, ABS_MT_TRACKING_ID, tracking_id);
        if tracking_id >= 0 {
            self.emit(EV_ABS_CODE, ABS_MT_POSITION_X, x);
            self.emit(EV_ABS_CODE, ABS_MT_POSITION_Y, y);
            self.emit(EV_ABS_CODE, ABS_X, x);
            self.emit(EV_ABS_CODE, ABS_Y, y);
        }
        self.emit(EV_KEY_CODE, BTN_TOOL_FINGER, if touch { 1 } else { 0 });
        self.emit(EV_KEY_CODE, BTN_TOUCH, if touch { 1 } else { 0 });
        self.sync();
    }

    /// Key event.
    fn key(&self, code: u16, down: bool) {
        self.emit(EV_KEY_CODE, code, if down { 1 } else { 0 });
        self.sync();
    }
}

#[cfg(unix)]
impl Drop for UinputDev {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// Byte transport to the engine: the serial UART (COM2 in the engine's
/// device model, a ttyS1 device path) or TCP through the mini-NAT
/// (host:port). Both carry the same 16-byte events.
enum Chan {
    Serial(i32),
    Tcp(TcpStream),
}

impl Chan {
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self {
            Chan::Serial(fd) => {
                let mut off = 0;
                while off < buf.len() {
                    let n = unsafe {
                        libc::write(
                            *fd,
                            buf[off..].as_ptr() as *const libc::c_void,
                            buf.len() - off,
                        )
                    };
                    if n < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return Err(e);
                    }
                    off += n as usize;
                }
                Ok(())
            }
            Chan::Tcp(s) => s.write_all(buf),
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        match self {
            Chan::Serial(fd) => {
                let mut got = 0;
                while got < buf.len() {
                    let n = unsafe {
                        libc::read(
                            *fd,
                            buf[got..].as_mut_ptr() as *mut libc::c_void,
                            buf.len() - got,
                        )
                    };
                    if n == 0 {
                        return Err(std::io::Error::other("serial: eof"));
                    }
                    if n < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return Err(e);
                    }
                    got += n as usize;
                }
                Ok(())
            }
            Chan::Tcp(s) => s.read_exact(buf),
        }
    }
}

/// Open the tty raw: no echo, no line discipline - the 16-byte binary
/// protocol must cross unmodified. (The engine's UART ignores the
/// divisor, so the speed setting is a formality.)
fn open_serial(dev: &str) -> Result<i32, String> {
    let cpath = std::ffi::CString::new(dev).map_err(|e| e.to_string())?;
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
    if fd < 0 {
        return Err(format!(
            "cannot open {dev}: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut tio: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TCGETS, &mut tio) } < 0 {
        return Err(format!(
            "TCGETS on {dev}: {}",
            std::io::Error::last_os_error()
        ));
    }
    unsafe { libc::cfmakeraw(&mut tio) };
    tio.c_cc[libc::VMIN] = 1;
    tio.c_cc[libc::VTIME] = 0;
    unsafe { libc::ioctl(fd, libc::TCSETS, &tio) };
    Ok(fd)
}

#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let target = args.get(1).cloned().unwrap_or_else(|| "10.0.2.2".into());

    // Serial first: a device path (e.g. /dev/ttyS1 - the engine's COM2)
    // is the no-networking transport; the android-x86 9.0-r2 image
    // ships no virtio_net module at all, so TCP through the mini-NAT
    // has no route there (run 46910544656).
    let mut chan = if target.starts_with('/') {
        println!("enginehelper: opening {target}");
        match open_serial(&target) {
            Ok(fd) => Chan::Serial(fd),
            Err(e) => {
                eprintln!("enginehelper: {e}");
                std::process::exit(4);
            }
        }
    } else {
        let port: u16 = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(55551);
        println!("enginehelper: connecting to {target}:{port}");
        // The first-boot script starts us at sys.boot_completed, but the
        // guest's network (DHCP over the engine's mini-NAT) can lag that by
        // tens of seconds - "Network is unreachable" (run 46900401755).
        // Retry instead of exiting: the host listener is already bound, so
        // the connection succeeds as soon as eth0 has a route. Host-side
        // events queue until then; nothing is lost.
        let mut stream = None;
        for _ in 0..60 {
            match TcpStream::connect((target.as_str(), port)) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => {
                    eprintln!("enginehelper: connect failed: {e}; retry in 2s");
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        }
        match stream {
            Some(s) => {
                let _ = s.set_nodelay(true);
                Chan::Tcp(s)
            }
            None => {
                eprintln!("enginehelper: no route to {target}:{port} after 120s; giving up");
                std::process::exit(1);
            }
        }
    };

    let touch = match UinputDev::open("Engine01 Touchscreen") {
        Ok(d) => d,
        Err(e) => {
            eprintln!("enginehelper: {e}");
            std::process::exit(2);
        }
    };
    let keybd = match UinputDev::open("Engine01 Keyboard") {
        Ok(d) => d,
        Err(e) => {
            eprintln!("enginehelper: {e}");
            std::process::exit(2);
        }
    };
    println!("enginehelper: uinput devices created");

    // hello
    let mut hello = [0u8; 8];
    hello[0..4].copy_from_slice(&HELPER_MAGIC.to_le_bytes());
    hello[4..8].copy_from_slice(&HELPER_VERSION.to_le_bytes());
    if chan.write_all(&hello).is_err() {
        std::process::exit(3);
    }

    let mut tracking: i32 = -1;
    let mut event = [0u8; 16];
    loop {
        if chan.read_exact(&mut event).is_err() {
            eprintln!("enginehelper: connection closed");
            break;
        }
        let kind = u32::from_le_bytes(event[0..4].try_into().unwrap());
        let a = u32::from_le_bytes(event[4..8].try_into().unwrap());
        let b = u32::from_le_bytes(event[8..12].try_into().unwrap());
        let _c = u32::from_le_bytes(event[12..16].try_into().unwrap());
        // one line per event: the transport proof lives on the console
        println!("enginehelper: event kind={kind} a={a} b={b}");
        match kind {
            EV_TOUCH_DOWN => {
                tracking += 1;
                touch.touch(tracking, a as i32, b as i32, true);
            }
            EV_TOUCH_MOVE => {
                if tracking >= 0 {
                    touch.touch(tracking, a as i32, b as i32, true);
                }
            }
            EV_TOUCH_UP => {
                touch.touch(-1, 0, 0, false);
            }
            EV_KEY_EVENT => keybd.key(a as u16, b != 0),
            EV_PING => {
                let mut pong = [0u8; 16];
                pong[0..4].copy_from_slice(&EV_PONG.to_le_bytes());
                pong[4..8].copy_from_slice(&a.to_le_bytes());
                let _ = chan.write_all(&pong);
            }
            _ => {}
        }
    }
}

#[cfg(not(unix))]
fn main() {
    // uinput + bionic ioctls exist only on Android/Linux; build this crate
    // with the Android NDK (or on Linux) for the real binary.
    eprintln!("enginehelper is Android/Linux-only (uinput); build with the Android NDK");
}
