//! # enginehelper
//!
//! Android-side input injector for Engine01, built with the Android NDK
//! (x86_64). It runs inside the guest, connects to the host over the
//! serial UART (COM2 in the engine's device model) or the mini-NAT, and
//! injects every received event into the kernel through **uinput** virtual
//! devices: a 10-slot multitouch touchscreen and a full evdev keyboard.
//!
//! Wire protocol (little-endian): an 8-byte hello (magic "E01H", version
//! 1), then 16-byte events `{kind u32, a u32, b u32, c u32}`:
//!
//! | kind | meaning | fields |
//! |------|---------|--------|
//! | 1 / 2 / 3 | touch down / move / up on slot 0 | x=a, y=b |
//! | 4 | key | code=a (evdev), down=b |
//! | 5 | ping | value=a (replies kind 6) |
//! | 6 | pong (helper -> host) | value=a |
//! | 7 / 8 / 9 | touch down / move / up on slot c | x=a, y=b |
//! | 10 | shake | count=a (best effort, see `main`) |
//! | 11 | rotate | a=1 portrait, a=0 landscape |
//! | 12 | accelerometer | x=a, y=b, z=c (mg) |
//!
//! The protocol version stays 1: the host only ever spoke kinds 1-5 before,
//! and those keep their meaning.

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
const EV_TOUCH_DOWN_SLOT: u32 = 7;
const EV_TOUCH_MOVE_SLOT: u32 = 8;
const EV_TOUCH_UP_SLOT: u32 = 9;
const EV_SHAKE: u32 = 10;
const EV_ROTATE: u32 = 11;
const EV_ACCEL: u32 = 12;

/// Multitouch slots: 0 pointer, 1 joystick, 2 look drag, 3.. mapped keys.
const SLOTS: usize = 10;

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
/// Highest evdev key code (KEY_MAX).
const KEY_MAX: u16 = 0x2ff;

// uinput ioctls (Linux uapi). Request numbers follow asm-generic/ioctl.h:
// _IOC_WRITE = 1 (the _IOW direction - the UI_SET_* family), _IOC_READ =
// 2 (_IOR), _IOC_NONE = 0 (_IO). bionic's ioctl takes c_int, glibc's a
// c_ulong - alias it per target so the same source cross-builds.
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

/// Device flavour: which event classes and codes it declares.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Touch,
    Keyboard,
}

#[cfg(unix)]
impl UinputDev {
    fn open(name: &str, kind: Kind) -> Result<UinputDev, String> {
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
        set(UI_SET_EVBIT, EV_SYN_CODE as i32)?;
        match kind {
            Kind::Touch => {
                set(UI_SET_EVBIT, EV_ABS_CODE as i32)?;
                set(UI_SET_KEYBIT, BTN_TOUCH as i32)?;
                set(UI_SET_KEYBIT, BTN_TOOL_FINGER as i32)?;
                for code in [
                    ABS_MT_SLOT,
                    ABS_MT_TRACKING_ID,
                    ABS_MT_POSITION_X,
                    ABS_MT_POSITION_Y,
                    ABS_X,
                    ABS_Y,
                ] {
                    set(UI_SET_ABSBIT, code as i32)?;
                }
            }
            // A real keyboard: every evdev key code must be declared, or
            // the kernel drops the EV_KEY events for it (that is why the
            // first build's "keyboard" never delivered a single key).
            Kind::Keyboard => {
                for code in 1..=KEY_MAX as i32 {
                    set(UI_SET_KEYBIT, code)?;
                }
            }
        }

        let mut udev = UinputUserDev::zeroed(name);
        udev.id_bustype = 0x06; // virtual bus
        udev.id_vendor = 0xE001;
        udev.id_product = if kind == Kind::Touch { 0x0110 } else { 0x0111 };
        udev.id_version = 1;
        if kind == Kind::Touch {
            // absinfo arrays are indexed by absolute code
            for code in [ABS_X, ABS_Y, ABS_MT_POSITION_X, ABS_MT_POSITION_Y] {
                udev.absmax[code as usize] = 32767;
                udev.absmin[code as usize] = 0;
            }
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

    /// Emit one input event.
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

/// Protocol-B multitouch state for the touchscreen: one tracking id per
/// slot, BTN_TOUCH high while at least one slot is down.
struct TouchState {
    active: [bool; SLOTS],
    next_id: i32,
}

impl TouchState {
    fn new() -> TouchState {
        TouchState {
            active: [false; SLOTS],
            next_id: 1,
        }
    }

    fn down(&mut self, dev: &UinputDev, slot: usize, x: u32, y: u32) {
        if slot >= SLOTS {
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        dev.emit(EV_ABS_CODE, ABS_MT_SLOT, slot as i32);
        dev.emit(EV_ABS_CODE, ABS_MT_TRACKING_ID, id);
        dev.emit(EV_ABS_CODE, ABS_MT_POSITION_X, x as i32);
        dev.emit(EV_ABS_CODE, ABS_MT_POSITION_Y, y as i32);
        self.active[slot] = true;
        dev.emit(EV_KEY_CODE, BTN_TOOL_FINGER, 1);
        dev.emit(EV_KEY_CODE, BTN_TOUCH, 1);
        dev.sync();
    }

    fn r#move(&self, dev: &UinputDev, slot: usize, x: u32, y: u32) {
        if slot >= SLOTS || !self.active[slot] {
            return;
        }
        dev.emit(EV_ABS_CODE, ABS_MT_SLOT, slot as i32);
        dev.emit(EV_ABS_CODE, ABS_MT_POSITION_X, x as i32);
        dev.emit(EV_ABS_CODE, ABS_MT_POSITION_Y, y as i32);
        dev.sync();
    }

    fn up(&mut self, dev: &UinputDev, slot: usize) {
        if slot >= SLOTS || !self.active[slot] {
            return;
        }
        self.active[slot] = false;
        dev.emit(EV_ABS_CODE, ABS_MT_SLOT, slot as i32);
        dev.emit(EV_ABS_CODE, ABS_MT_TRACKING_ID, -1);
        if !self.active.iter().any(|a| *a) {
            dev.emit(EV_KEY_CODE, BTN_TOOL_FINGER, 0);
            dev.emit(EV_KEY_CODE, BTN_TOUCH, 0);
        }
        dev.sync();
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

/// Force the framework orientation (auto-rotate off, user_rotation set).
/// Runs in a child process: `settings` starts a Java runtime (~1 s), and
/// the event loop must never block behind it.
fn rotate(portrait: bool) {
    let script = format!(
        "settings put system accelerometer_rotation 0; settings put system user_rotation {}",
        if portrait { 1 } else { 0 }
    );
    let _ = std::thread::spawn(move || {
        let _ = std::process::Command::new("/system/bin/sh")
            .arg("-c")
            .arg(&script)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    });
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

    let touch = match UinputDev::open("Engine01 Touchscreen", Kind::Touch) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("enginehelper: {e}");
            std::process::exit(2);
        }
    };
    let keybd = match UinputDev::open("Engine01 Keyboard", Kind::Keyboard) {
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

    let mut touch_state = TouchState::new();
    let mut event = [0u8; 16];
    loop {
        if chan.read_exact(&mut event).is_err() {
            eprintln!("enginehelper: connection closed");
            break;
        }
        let kind = u32::from_le_bytes(event[0..4].try_into().unwrap());
        let a = u32::from_le_bytes(event[4..8].try_into().unwrap());
        let b = u32::from_le_bytes(event[8..12].try_into().unwrap());
        let c = u32::from_le_bytes(event[12..16].try_into().unwrap());
        match kind {
            EV_TOUCH_DOWN => touch_state.down(&touch, 0, a, b),
            EV_TOUCH_MOVE => touch_state.r#move(&touch, 0, a, b),
            EV_TOUCH_UP => touch_state.up(&touch, 0),
            EV_TOUCH_DOWN_SLOT => touch_state.down(&touch, c as usize, a, b),
            EV_TOUCH_MOVE_SLOT => touch_state.r#move(&touch, c as usize, a, b),
            EV_TOUCH_UP_SLOT => touch_state.up(&touch, c as usize),
            EV_KEY_EVENT => keybd.key(a as u16, b != 0),
            EV_PING => {
                let mut pong = [0u8; 16];
                pong[0..4].copy_from_slice(&EV_PONG.to_le_bytes());
                pong[4..8].copy_from_slice(&a.to_le_bytes());
                let _ = chan.write_all(&pong);
            }
            // No accelerometer exists in this guest (its only sensor HAL
            // is "Kbd Orientation Sensor", a keyboard-driven orientation
            // fake), so a shake cannot be delivered to apps; the host
            // reports that instead of pretending.
            EV_SHAKE => {
                eprintln!("enginehelper: shake requested (a={a}) - no accelerometer in guest")
            }
            EV_ROTATE => rotate(a != 0),
            EV_ACCEL => eprintln!("enginehelper: accel event ignored - no accelerometer in guest"),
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
