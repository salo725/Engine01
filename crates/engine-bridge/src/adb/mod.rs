//! ADB client - the bridge between the engine and the Android guest.

pub mod proto;
pub mod sync;

use proto::{read_packet, AdbMessage};
use std::io::Write;
use std::net::TcpStream;
use std::path::Path;

/// An open ADB connection to the guest (adbd on the forwarded port).
pub struct AdbClient {
    stream: TcpStream,
    local_id: u32,
}

impl AdbClient {
    /// Connect to `127.0.0.1:port`.
    pub fn connect(port: u16) -> std::io::Result<AdbClient> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        let features = "host::features=cmd,shell_v2,apex,abb,fixed_push_mkdir,abb_exec,remount_shell,track_app,sendrecv_v2,openscreen_mdns";
        AdbMessage::new(proto::SYNC, 0x0100_0000, 4096).send(&mut stream, features.as_bytes())?;
        let pkt = read_packet(&mut stream)?;
        if pkt.command != proto::SYNC {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "adb connect denied (reply {:#x}) - secure adb is on; \
                     EngineOS ships with secure adb disabled",
                    pkt.command
                ),
            ));
        }
        Ok(AdbClient {
            stream,
            local_id: 5,
        })
    }

    fn open_service(&mut self, service: &str) -> std::io::Result<u32> {
        let local = self.local_id;
        self.local_id += 2;
        let mut svc = service.as_bytes().to_vec();
        svc.push(0);
        AdbMessage::new(proto::OPEN, local, 1).send(&mut self.stream, &svc)?;
        loop {
            let pkt = read_packet(&mut self.stream)?;
            if pkt.command == proto::OPEN {
                continue;
            }
            if pkt.command == proto::OKAY {
                return Ok(local);
            }
            if pkt.command == proto::CLSE {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    format!("adb service {service:?} refused"),
                ));
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("adb: unexpected reply {:#x}", pkt.command),
            ));
        }
    }

    /// Run a shell command and collect its output.
    pub fn shell(&mut self, command: &str) -> std::io::Result<String> {
        let local = self.open_service(&format!("shell:{command}"))?;
        let mut out = Vec::new();
        loop {
            let pkt = read_packet(&mut self.stream)?;
            match pkt.command {
                proto::WRTE => {
                    out.extend_from_slice(&pkt.payload);
                    AdbMessage::new(proto::OKAY, local, pkt.arg0).send(&mut self.stream, &[])?;
                }
                proto::CLSE => break,
                proto::OKAY => {}
                c => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("adb: unexpected message {c:#x}"),
                    ))
                }
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Run a shell command and return the first line, trimmed.
    pub fn shell_line(&mut self, command: &str) -> std::io::Result<String> {
        let out = self.shell(command)?;
        Ok(out.lines().next().unwrap_or("").trim().to_string())
    }

    /// Push a local file into the guest via the sync protocol.
    pub fn push(&mut self, local: &Path, remote: &str) -> std::io::Result<()> {
        let data = std::fs::read(local)?;
        let local_id = self.open_service("sync:")?;
        sync::push(&mut self.stream, local_id, remote, &data)?;
        Ok(())
    }

    /// Pull a guest file into memory.
    pub fn pull(&mut self, remote: &str) -> std::io::Result<Vec<u8>> {
        let local_id = self.open_service("sync:")?;
        sync::pull(&mut self.stream, local_id, remote)
    }

    /// Install an APK (push then `pm install`).
    pub fn install_apk(&mut self, apk: &Path) -> std::io::Result<String> {
        let name = apk
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "app.apk".into());
        let remote = format!("/data/local/tmp/{name}");
        self.push(apk, &remote)?;
        let out = self.shell(&format!("pm install -r {remote}"))?;
        // cleanup best-effort
        let _ = self.shell(&format!("rm {remote}"));
        if out.contains("Success") {
            Ok(out)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("pm install failed: {}", out.trim()),
            ))
        }
    }

    /// Uninstall a package.
    pub fn uninstall(&mut self, package: &str) -> std::io::Result<String> {
        self.shell(&format!("pm uninstall {package}"))
    }

    /// Launch a package's main activity.
    pub fn start_app(&mut self, package: &str) -> std::io::Result<String> {
        self.shell(&format!(
            "monkey -p {package} -c android.intent.category.LAUNCHER 1"
        ))
    }

    /// Force-stop a package.
    pub fn stop_app(&mut self, package: &str) -> std::io::Result<String> {
        self.shell(&format!("am force-stop {package}"))
    }

    /// Third-party packages.
    pub fn third_party_packages(&mut self) -> std::io::Result<Vec<String>> {
        let out = self.shell("pm list packages -3")?;
        Ok(out
            .lines()
            .filter_map(|l| l.strip_prefix("package:"))
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect())
    }

    /// Currently focused window (app).
    pub fn focused_app(&mut self) -> std::io::Result<String> {
        let out = self.shell("dumpsys window windows | grep mCurrentFocus")?;
        // mCurrentFocus=Window{... com.foo/com.foo.Bar}
        let app = out
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_end_matches('}')
            .to_string();
        Ok(app)
    }

    /// Screenshot as PNG bytes (base64-transported to survive shell escaping).
    pub fn screencap_png(&mut self) -> std::io::Result<Vec<u8>> {
        let b64 = self.shell("screencap -p | base64 -w 0")?;
        let b64: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
        decode_base64(b64.trim())
    }

    /// Set media volume 0..15.
    pub fn set_volume(&mut self, volume: u8) -> std::io::Result<String> {
        let v = volume.min(15);
        self.shell(&format!("media volume --stream 3 --set {v}"))
    }

    /// Press a key by Android keycode (e.g. 24 = volume up).
    pub fn key_event(&mut self, keycode: u16) -> std::io::Result<String> {
        self.shell(&format!("input keyevent {keycode}"))
    }

    /// Vibrate for `ms` milliseconds.
    pub fn vibrate(&mut self, ms: u32) -> std::io::Result<String> {
        self.shell(&format!(
            "am broadcast -a android.intent.action.vibrate --ei duration {ms}"
        ))
    }

    /// Guest uptime / load, one string (for the UI console).
    pub fn guest_info(&mut self) -> String {
        let mut s = String::new();
        if let Ok(v) = self.shell_line("cat /proc/uptime") {
            s.push_str(&format!("uptime: {v}s\n"));
        }
        if let Ok(v) = self.shell_line("getprop ro.build.version.release") {
            s.push_str(&format!("android: {v}\n"));
        }
        s
    }

    /// The raw stream (used by sync).
    pub(crate) fn stream(&mut self) -> &mut TcpStream {
        &mut self.stream
    }
}

fn decode_base64(s: &str) -> std::io::Result<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = TABLE
            .iter()
            .position(|t| *t == c)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad base64"))?;
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_value() {
        use super::proto::adb_crc32;
        // standard test vector: crc32("123456789") = 0xCBF43926
        assert_eq!(adb_crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8h").unwrap(), b"hello!");
    }
}
