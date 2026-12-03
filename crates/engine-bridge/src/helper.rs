//! enginehelper protocol: the low-latency input channel.
//!
//! The Android-side `enginehelper` binary connects out to the host
//! (10.0.2.2:HELPER_PORT over the mini-NAT) and receives compact binary
//! events that it injects through uinput virtual devices (a multitouch
//! touchscreen and a keyboard). Latency per event: one socket write - no
//! shell spawns, no per-event processes.

use std::io::{Read, Write};
use std::net::TcpStream;

/// Default port (guest sees it as 10.0.2.2:55551; host listens here).
pub const HELPER_PORT: u16 = 55551;

/// Protocol magic "E01H" + version.
pub const HELPER_MAGIC: u32 = 0x4831_3045; // little-endian bytes of "E01H"
pub const HELPER_VERSION: u32 = 1;

/// A command for the guest side of the helper (protocol v2, kind 10+).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Shake the device `count` times (accelerometer waveform).
    Shake { count: u32 },
    /// Rotate the screen: `portrait` = true turns the Android UI to
    /// portrait, false back to landscape.
    Rotate { portrait: bool },
    /// Hold the accelerometer at a reading in mg (x, y, z).
    Accel { x: i32, y: i32, z: i32 },
}

impl Command {
    /// The wire kind and the three payload words.
    pub fn wire(self) -> (u32, u32, u32, u32) {
        match self {
            Command::Shake { count } => (10, count, 0, 0),
            Command::Rotate { portrait } => (11, u32::from(portrait), 0, 0),
            Command::Accel { x, y, z } => (12, x as u32, y as u32, z as u32),
        }
    }
}

/// Event kinds (host -> helper).
#[derive(Debug, Clone, Copy)]
pub enum HelperEvent {
    /// Pointer down on multitouch slot `slot` at (x, y) pixels.
    TouchDown { slot: u8, x: i32, y: i32 },
    /// Pointer move on multitouch slot `slot` to (x, y) pixels.
    TouchMove { slot: u8, x: i32, y: i32 },
    /// Pointer up on multitouch slot `slot`.
    TouchUp { slot: u8 },
    /// Linux evdev key code, down or up.
    Key { code: u16, down: bool },
    /// Ping (helper replies PONG).
    Ping { value: u32 },
    /// Guest command (shake, rotate, accelerometer).
    Command(Command),
}

impl HelperEvent {
    /// Encode into the 16-byte wire form. Slot 0 keeps the version 1
    /// kinds 1/2/3 (an older guest helper still understands it); slots
    /// 1.. ride the version 2 kinds 7/8/9 with the slot in the last word.
    pub fn encode(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        let (kind, a, b0, c) = match *self {
            HelperEvent::TouchDown { slot: 0, x, y } => (1u32, x as u32, y as u32, 0u32),
            HelperEvent::TouchMove { slot: 0, x, y } => (2, x as u32, y as u32, 0),
            HelperEvent::TouchUp { slot: 0 } => (3, 0, 0, 0),
            HelperEvent::TouchDown { slot, x, y } => (7, x as u32, y as u32, slot as u32),
            HelperEvent::TouchMove { slot, x, y } => (8, x as u32, y as u32, slot as u32),
            HelperEvent::TouchUp { slot } => (9, 0, 0, slot as u32),
            HelperEvent::Key { code, down } => (4, code as u32, if down { 1 } else { 0 }, 0),
            HelperEvent::Ping { value } => (5, value, 0, 0),
            HelperEvent::Command(cmd) => cmd.wire(),
        };
        b[0..4].copy_from_slice(&kind.to_le_bytes());
        b[4..8].copy_from_slice(&a.to_le_bytes());
        b[8..12].copy_from_slice(&b0.to_le_bytes());
        b[12..16].copy_from_slice(&c.to_le_bytes());
        b
    }
}

/// Host-side connection to a running enginehelper.
pub struct HelperClient {
    stream: TcpStream,
}

impl HelperClient {
    /// Adopt an accepted connection and perform the handshake.
    pub fn from_stream(mut stream: TcpStream) -> std::io::Result<HelperClient> {
        stream.set_nodelay(true)?;
        let mut hello = [0u8; 8];
        stream.read_exact(&mut hello)?;
        let magic = u32::from_le_bytes(hello[0..4].try_into().unwrap());
        let version = u32::from_le_bytes(hello[4..8].try_into().unwrap());
        if magic != HELPER_MAGIC {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "helper handshake: bad magic",
            ));
        }
        if version != HELPER_VERSION {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("helper version {version} unsupported (want {HELPER_VERSION})"),
            ));
        }
        Ok(HelperClient { stream })
    }

    /// Send one event.
    pub fn send(&mut self, ev: HelperEvent) -> std::io::Result<()> {
        self.stream.write_all(&ev.encode())
    }

    /// Send several events in one write.
    pub fn send_batch(&mut self, events: &[HelperEvent]) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(events.len() * 16);
        for e in events {
            buf.extend_from_slice(&e.encode());
        }
        self.stream.write_all(&buf)
    }

    /// Ping and wait for the pong reply (checks liveness).
    pub fn ping(&mut self, value: u32) -> std::io::Result<()> {
        self.send(HelperEvent::Ping { value })?;
        let mut pong = [0u8; 16];
        self.stream.read_exact(&mut pong)?;
        let kind = u32::from_le_bytes(pong[0..4].try_into().unwrap());
        let reply = u32::from_le_bytes(pong[4..8].try_into().unwrap());
        if kind == 6 && reply == value {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "helper: bad pong",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_events() {
        // slot 0 keeps the version 1 kinds
        let td = HelperEvent::TouchDown {
            slot: 0,
            x: 100,
            y: 200,
        }
        .encode();
        assert_eq!(td[0..4], 1u32.to_le_bytes());
        assert_eq!(td[4..8], 100u32.to_le_bytes());
        assert_eq!(td[8..12], 200u32.to_le_bytes());

        let tm = HelperEvent::TouchMove {
            slot: 0,
            x: 101,
            y: 201,
        }
        .encode();
        assert_eq!(tm[0..4], 2u32.to_le_bytes());

        let tu = HelperEvent::TouchUp { slot: 0 }.encode();
        assert_eq!(tu[0..4], 3u32.to_le_bytes());

        // slots 1.. ride the version 2 kinds and carry the slot number
        let sd = HelperEvent::TouchDown {
            slot: 3,
            x: 7,
            y: 9,
        }
        .encode();
        assert_eq!(sd[0..4], 7u32.to_le_bytes());
        assert_eq!(sd[4..8], 7u32.to_le_bytes());
        assert_eq!(sd[8..12], 9u32.to_le_bytes());
        assert_eq!(sd[12..16], 3u32.to_le_bytes());

        let sm = HelperEvent::TouchMove {
            slot: 2,
            x: 1,
            y: 2,
        }
        .encode();
        assert_eq!(sm[0..4], 8u32.to_le_bytes());
        assert_eq!(sm[12..16], 2u32.to_le_bytes());

        let su = HelperEvent::TouchUp { slot: 1 }.encode();
        assert_eq!(su[0..4], 9u32.to_le_bytes());
        assert_eq!(su[12..16], 1u32.to_le_bytes());

        let key = HelperEvent::Key {
            code: 30,
            down: true,
        }
        .encode();
        assert_eq!(key[0..4], 4u32.to_le_bytes());
        assert_eq!(key[8..12], 1u32.to_le_bytes());

        let ping = HelperEvent::Ping { value: 7 }.encode();
        assert_eq!(ping[0..4], 5u32.to_le_bytes());
        assert_eq!(ping[4..8], 7u32.to_le_bytes());
    }

    #[test]
    fn encodes_guest_commands() {
        let shake = HelperEvent::Command(Command::Shake { count: 3 }).encode();
        assert_eq!(shake[0..4], 10u32.to_le_bytes());
        assert_eq!(shake[4..8], 3u32.to_le_bytes());

        let rotate = HelperEvent::Command(Command::Rotate { portrait: true }).encode();
        assert_eq!(rotate[0..4], 11u32.to_le_bytes());
        assert_eq!(rotate[4..8], 1u32.to_le_bytes());

        let accel = HelperEvent::Command(Command::Accel {
            x: -12,
            y: 300,
            z: 980,
        })
        .encode();
        assert_eq!(accel[0..4], 12u32.to_le_bytes());
        assert_eq!(accel[4..8], (-12i32 as u32).to_le_bytes());
        assert_eq!(accel[8..12], 300u32.to_le_bytes());
        assert_eq!(accel[12..16], 980u32.to_le_bytes());
    }
}
