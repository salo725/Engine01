//! Live VM metrics for the UI gauges.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::devices::virtio::blk::BlkMetrics;
use crate::devices::virtio::net::NetMetrics;

/// Aggregated counters updated by the run loops (relaxed ordering - these
/// are telemetry only).
#[derive(Default)]
pub struct Metrics {
    pub io_exits: AtomicU64,
    pub mmio_exits: AtomicU64,
    pub msr_exits: AtomicU64,
    pub total_exits: AtomicU64,
    pub virtio_notifies: AtomicU64,
    pub uptime_ms: AtomicU64,
}

/// A snapshot for display.
#[derive(Debug, Clone, Copy)]
pub struct MetricsSnapshot {
    pub io_exits: u64,
    pub mmio_exits: u64,
    pub msr_exits: u64,
    pub total_exits: u64,
    pub virtio_notifies: u64,
    pub uptime_ms: u64,
    pub blk_reads: u64,
    pub blk_writes: u64,
    pub net_rx: u64,
    pub net_tx: u64,
}

impl Metrics {
    /// Wire device counters into the aggregate.
    pub fn attach(&mut self, _blk: Option<Arc<BlkMetrics>>, _net: Option<Arc<NetMetrics>>) {}

    /// Take a snapshot.
    pub fn snapshot(
        &self,
        blk: Option<&Arc<BlkMetrics>>,
        net: Option<&Arc<NetMetrics>>,
    ) -> MetricsSnapshot {
        MetricsSnapshot {
            io_exits: self.io_exits.load(Ordering::Relaxed),
            mmio_exits: self.mmio_exits.load(Ordering::Relaxed),
            msr_exits: self.msr_exits.load(Ordering::Relaxed),
            total_exits: self.total_exits.load(Ordering::Relaxed),
            virtio_notifies: self.virtio_notifies.load(Ordering::Relaxed),
            uptime_ms: self.uptime_ms.load(Ordering::Relaxed),
            blk_reads: blk.map(|m| m.reads.load(Ordering::Relaxed)).unwrap_or(0),
            blk_writes: blk.map(|m| m.writes.load(Ordering::Relaxed)).unwrap_or(0),
            net_rx: net
                .map(|m| m.rx_packets.load(Ordering::Relaxed))
                .unwrap_or(0),
            net_tx: net
                .map(|m| m.tx_packets.load(Ordering::Relaxed))
                .unwrap_or(0),
        }
    }
}
