//! ADB wire protocol (host side).
//!
//! ADB messages are 24-byte headers followed by payload: command (u32 LE of
//! a 4-char tag), arg0, arg1, data_length, data_crc32, magic (command ^
//! 0xFFFFFFFF). Only what the bridge needs is implemented: connect, shell,
//! sync (push/pull). No TLS, no pairing - the EngineOS image ships with
//! `ro.adb.secure=0` so no AUTH round-trip is needed.

use std::io::{Read, Write};
use std::net::TcpStream;

const MAX_PAYLOAD: usize = 4096;

pub(crate) const A_SYNC: u32 = u32::from_le_bytes(*b"CNXN");
pub(crate) const A_OKAY: u32 = u32::from_le_bytes(*b"OKAY");
pub(crate) const A_CLSE: u32 = u32::from_le_bytes(*b"CLSE");
pub(crate) const A_WRTE: u32 = u32::from_le_bytes(*b"WRTE");
pub(crate) const A_OPEN: u32 = u32::from_le_bytes(*b"OPEN");

/// CRC32 (IEEE 802.3, the ADB checksum).
pub fn adb_crc32(data: &[u8]) -> u32 {
    // table-driven, reflected poly 0xEDB88320
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc = table[((crc ^ *b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// One ADB message.
#[derive(Debug, Clone, Copy)]
pub struct AdbMessage {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
}

impl AdbMessage {
    /// New message.
    pub fn new(command: u32, arg0: u32, arg1: u32) -> AdbMessage {
        AdbMessage {
            command,
            arg0,
            arg1,
        }
    }

    pub(crate) fn send(&self, stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
        let mut head = [0u8; 24];
        head[0..4].copy_from_slice(&self.command.to_le_bytes());
        head[4..8].copy_from_slice(&self.arg0.to_le_bytes());
        head[8..12].copy_from_slice(&self.arg1.to_le_bytes());
        head[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        head[16..20].copy_from_slice(&adb_crc32(payload).to_le_bytes());
        head[20..24].copy_from_slice(&(self.command ^ 0xFFFF_FFFF).to_le_bytes());
        stream.write_all(&head)?;
        if !payload.is_empty() {
            stream.write_all(payload)?;
        }
        Ok(())
    }
}

/// A received ADB message plus its payload.
#[derive(Debug)]
pub struct AdbPacket {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub payload: Vec<u8>,
}

/// Read one message + payload.
pub fn read_packet(stream: &mut TcpStream) -> std::io::Result<AdbPacket> {
    let mut head = [0u8; 24];
    stream.read_exact(&mut head)?;
    let command = u32::from_le_bytes(head[0..4].try_into().unwrap());
    let arg0 = u32::from_le_bytes(head[4..8].try_into().unwrap());
    let arg1 = u32::from_le_bytes(head[8..12].try_into().unwrap());
    let len = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
    let magic = u32::from_le_bytes(head[20..24].try_into().unwrap());
    if magic != command ^ 0xFFFF_FFFF {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "adb: bad message magic",
        ));
    }
    if len > MAX_PAYLOAD {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "adb: payload too large",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok(AdbPacket {
        command,
        arg0,
        arg1,
        payload,
    })
}

pub(crate) use {A_CLSE as CLSE, A_OKAY as OKAY, A_OPEN as OPEN, A_SYNC as SYNC, A_WRTE as WRTE};
