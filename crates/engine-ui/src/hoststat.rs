//! Host machine statistics (Linux: /proc; Windows: best-effort).

use std::time::Instant;

/// Host resource snapshot.
#[derive(Debug, Clone, Copy, Default)]
pub struct HostStats {
    /// Total RAM KiB.
    pub mem_total_kib: u64,
    /// Available RAM KiB.
    pub mem_avail_kib: u64,
    /// CPU usage fraction (0..1) since the last sample.
    pub cpu_frac: f32,
    /// 1-minute load average.
    pub load1: f32,
}

/// Sampler that tracks deltas.
pub struct HostSampler {
    /// CPU sample state - only meaningful on Linux (the /proc/stat
    /// reader); Windows uses the best-effort stub below.
    #[cfg(target_os = "linux")]
    last_idle: u64,
    #[cfg(target_os = "linux")]
    last_total: u64,
    last: Instant,
    pub current: HostStats,
}

impl HostSampler {
    /// New sampler.
    pub fn new() -> HostSampler {
        HostSampler {
            #[cfg(target_os = "linux")]
            last_idle: 0,
            #[cfg(target_os = "linux")]
            last_total: 0,
            last: Instant::now(),
            current: HostStats::default(),
        }
    }

    /// Refresh (cheap; call ~2x per second).
    pub fn sample(&mut self) -> &HostStats {
        #[cfg(target_os = "linux")]
        {
            if let Ok(s) = std::fs::read_to_string("/proc/meminfo") {
                for line in s.lines() {
                    if let Some(rest) = line.strip_prefix("MemTotal:") {
                        self.current.mem_total_kib = rest
                            .trim()
                            .split(' ')
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                    } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                        self.current.mem_avail_kib = rest
                            .trim()
                            .split(' ')
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                    }
                }
            }
            if let Ok(s) = std::fs::read_to_string("/proc/stat") {
                if let Some(line) = s.lines().next() {
                    let vals: Vec<u64> = line
                        .split_whitespace()
                        .skip(1)
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    if vals.len() >= 5 {
                        let idle = vals[3] + vals[4];
                        let total: u64 = vals.iter().sum();
                        let d_total = total.saturating_sub(self.last_total);
                        let d_idle = idle.saturating_sub(self.last_idle);
                        if d_total > 0 {
                            self.current.cpu_frac = 1.0 - (d_idle as f32 / d_total as f32);
                        }
                        self.last_idle = idle;
                        self.last_total = total;
                    }
                }
            }
            if let Ok(s) = std::fs::read_to_string("/proc/loadavg") {
                self.current.load1 = s
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.current.cpu_frac = self.current.cpu_frac.max(0.0);
        }
        let _ = self.last.elapsed();
        self.last = Instant::now();
        &self.current
    }
}

impl Default for HostSampler {
    fn default() -> Self {
        HostSampler::new()
    }
}
