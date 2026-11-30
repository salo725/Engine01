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

/// Event kinds (host -> helper).
#[derive(Debug, Clone, Copy)]
pub enum HelperEvent {
    /// Multitouch slot 0: pointer down at (x, y).
    TouchDown { x: i32, y: i32 },
    /// Multitouch slot 0: pointer move to (x, y).
    TouchMove { x: i32, y: i32 },
    /// Multitouch slot 0: pointer up.
    TouchUp,
    /// Linux evdev key code, down or up.
    Key { code: u16, down: bool },
    /// Ping (helper replies PONG).
    Ping { value: u32 },
}

impl HelperEvent {
    /// Encode into the 16-byte wire form.
    pub fn encode(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        let (kind, a, b0, c) = match *self {
            HelperEvent::TouchDown { x, y } => (1u32, x as u32, y as u32, 0u32),
            HelperEvent::TouchMove { x, y } => (2, x as u32, y as u32, 0),
            HelperEvent::TouchUp => (3, 0, 0, 0),
            HelperEvent::Key { code, down } => (4, code as u32, if down { 1 } else { 0 }, 0),
            HelperEvent::Ping { value } => (5, value, 0, 0),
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
        let td = HelperEvent::TouchDown { x: 100, y: 200 }.encode();
        assert_eq!(td[0..4], 1u32.to_le_bytes());
        assert_eq!(td[4..8], 100u32.to_le_bytes());
        assert_eq!(td[8..12], 200u32.to_le_bytes());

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
}
