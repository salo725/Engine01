//! Guest statistics collected over ADB (for the UI panels).

use crate::adb::AdbClient;

/// A snapshot of guest state.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GuestStats {
    /// Android version string.
    pub android: String,
    /// Guest uptime seconds.
    pub uptime_s: f32,
    /// Free memory in KiB (from /proc/meminfo).
    pub mem_free_kib: u64,
    /// Total memory in KiB.
    pub mem_total_kib: u64,
    /// CPU load (1-minute) parsed from /proc/loadavg.
    pub load1: f32,
    /// Focused app activity (e.g. `com.dts.freefireth/GameActivity`).
    pub focused: String,
    /// Third-party package count.
    pub packages: u64,
}

/// Collect a snapshot.
pub fn snapshot(adb: &mut AdbClient) -> std::io::Result<GuestStats> {
    let android = adb
        .shell_line("getprop ro.build.version.release")
        .unwrap_or_default();
    let mut s = GuestStats {
        android,
        ..Default::default()
    };
    if let Ok(u) = adb.shell_line("cat /proc/uptime") {
        s.uptime_s = u
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
    }
    if let Ok(mi) = adb.shell("cat /proc/meminfo") {
        for line in mi.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                s.mem_total_kib = rest
                    .trim()
                    .split(' ')
                    .next()
                    .unwrap_or("0")
                    .parse()
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                s.mem_free_kib = rest
                    .trim()
                    .split(' ')
                    .next()
                    .unwrap_or("0")
                    .parse()
                    .unwrap_or(0);
            }
        }
    }
    if let Ok(l) = adb.shell_line("cat /proc/loadavg") {
        s.load1 = l
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0);
    }
    s.focused = adb.focused_app().unwrap_or_default();
    if let Ok(pkgs) = adb.third_party_packages() {
        s.packages = pkgs.len() as u64;
    }
    Ok(s)
}
