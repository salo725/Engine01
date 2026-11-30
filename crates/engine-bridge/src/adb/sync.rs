//! ADB SYNC protocol (file push/pull over the open service stream).
//!
//! After `OPEN "sync:"`, both sides exchange 8-byte-tagged records:
//! `SEND`/`DATA`/`DONE`/`OKAY`/`FAIL`/`RECV`/`QUIT`, each tag followed by a
//! little-endian u32 argument.

use super::proto::{read_packet, AdbMessage, AdbPacket};

#[allow(unused_imports)]
use std::io::Read as _;
use std::net::TcpStream;

const CHUNK: usize = 2048;

fn sync_msg(tag: &[u8; 4], arg: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(8);
    v.extend_from_slice(tag);
    v.extend_from_slice(&arg.to_le_bytes());
    v
}

fn wrte(stream: &mut TcpStream, local: u32, data: &[u8]) -> std::io::Result<()> {
    AdbMessage::new(super::proto::WRTE, local, 1).send(stream, data)
}

fn expect_okay(stream: &mut TcpStream) -> std::io::Result<()> {
    let pkt = read_packet(stream)?;
    if pkt.command != super::proto::OKAY {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "adb: sync stream out of sync",
        ));
    }
    Ok(())
}

/// Push `data` to `remote` (guest path).
pub fn push(
    stream: &mut TcpStream,
    local_id: u32,
    remote: &str,
    data: &[u8],
) -> std::io::Result<()> {
    // SEND: path\0,mode  (mode 0100644 = 33188)
    let mut req = sync_msg(b"SEND", 0);
    let path_mode = format!("{remote},33188");
    req.extend_from_slice(&(path_mode.len() as u32).to_le_bytes());
    req.extend_from_slice(path_mode.as_bytes());
    wrte(stream, local_id, &req)?;
    expect_okay(stream)?;

    // DATA chunks
    for chunk in data.chunks(CHUNK) {
        let mut msg = sync_msg(b"DATA", chunk.len() as u32);
        msg.extend_from_slice(chunk);
        wrte(stream, local_id, &msg)?;
        expect_okay(stream)?;
    }

    // DONE (mtime 0)
    wrte(stream, local_id, &sync_msg(b"DONE", 0))?;
    expect_okay(stream)?;

    // device replies OKAY/FAIL
    let reply = read_packet(stream)?;
    if reply.command != super::proto::WRTE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "adb: missing push result",
        ));
    }
    AdbMessage::new(super::proto::OKAY, local_id, reply.arg0).send(stream, &[])?;
    if reply.payload.len() >= 8 && &reply.payload[0..4] == b"FAIL" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!(
                "push failed: {}",
                String::from_utf8_lossy(&reply.payload[8..])
            ),
        ));
    }

    // QUIT
    wrte(stream, local_id, &sync_msg(b"QUIT", 0))?;
    expect_okay(stream)?;
    Ok(())
}

/// Pull `remote` into memory.
pub fn pull(stream: &mut TcpStream, local_id: u32, remote: &str) -> std::io::Result<Vec<u8>> {
    let mut req = sync_msg(b"RECV", 0);
    req.extend_from_slice(&(remote.len() as u32).to_le_bytes());
    req.extend_from_slice(remote.as_bytes());
    wrte(stream, local_id, &req)?;
    expect_okay(stream)?;

    let mut out = Vec::new();
    loop {
        let pkt: AdbPacket = read_packet(stream)?;
        if pkt.command == super::proto::CLSE {
            break;
        }
        if pkt.command != super::proto::WRTE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "adb: pull stream out of sync",
            ));
        }
        AdbMessage::new(super::proto::OKAY, local_id, pkt.arg0).send(stream, &[])?;
        let mut p = pkt.payload.as_slice();
        while p.len() >= 8 {
            let tag: [u8; 4] = p[0..4].try_into().unwrap();
            let arg = u32::from_le_bytes(p[4..8].try_into().unwrap());
            let end = (8 + arg as usize).min(p.len());
            match &tag {
                b"DATA" => out.extend_from_slice(&p[8..end]),
                b"DONE" => return Ok(out),
                b"FAIL" => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!("pull failed: {}", String::from_utf8_lossy(&p[8..end])),
                    ))
                }
                _ => {}
            }
            p = &p[end..];
        }
    }
    Ok(out)
}
