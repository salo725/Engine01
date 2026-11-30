//! virtio-net backend with an in-process uplink.
//!
//! TX chains hand full frames to a callback wired to the mini-NAT; the NAT
//! pushes inbound frames into `rx_pending`, and the transport's RX path
//! (`rx_queue`/`pop_rx`/`deliver_rx`) posts each frame into guest-posted
//! receive buffers with a 10-byte zero-csum legacy header.

use super::{Desc, VirtioBackend, VIRTIO_ID_NET};
use crate::guestmem::GuestMemory;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Feature: MAC provided in config.
const VIRTIO_NET_F_MAC: u32 = 1 << 5;
/// Feature: link status in config.
const VIRTIO_NET_F_STATUS: u32 = 1 << 16;
/// Link up.
const VIRTIO_NET_S_LINK_UP: u16 = 1;

/// Legacy virtio-net header without mergeable RX (10 bytes).
const NET_HDR: usize = 10;

/// Guest -> host uplink callback (wired to the NAT).
pub type GuestTx = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Frames waiting for guest-posted RX buffers.
pub type RxQueue = Arc<Mutex<VecDeque<Vec<u8>>>>;

/// Metrics for the UI gauges.
#[derive(Default)]
pub struct NetMetrics {
    pub tx_packets: AtomicU64,
    pub rx_packets: AtomicU64,
    pub tx_bytes: AtomicU64,
    pub rx_bytes: AtomicU64,
}

/// virtio-net device.
pub struct Net {
    mac: [u8; 6],
    guest_tx: GuestTx,
    pub rx_pending: RxQueue,
    pub metrics: Arc<NetMetrics>,
}

impl Net {
    /// A NIC with `mac` and a guest-TX uplink callback.
    pub fn new(mac: [u8; 6], guest_tx: GuestTx) -> Net {
        Net {
            mac,
            guest_tx,
            rx_pending: Arc::new(Mutex::new(VecDeque::new())),
            metrics: Arc::new(NetMetrics::default()),
        }
    }

    /// Push a frame toward the guest (called by the NAT).
    pub fn push_rx(&self, frame: Vec<u8>) {
        if frame.is_empty() || frame.len() > 65535 {
            return;
        }
        self.rx_pending.lock().unwrap().push_back(frame);
    }

    /// The shared RX queue handle (the NAT holds a copy).
    pub fn rx_queue_handle(&self) -> RxQueue {
        self.rx_pending.clone()
    }
}

impl VirtioBackend for Net {
    fn device_id(&self) -> u16 {
        VIRTIO_ID_NET
    }

    fn class_code(&self) -> u8 {
        0x02 // network controller
    }

    fn host_features(&self) -> u32 {
        VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS
    }

    fn queue_count(&self) -> usize {
        2 // 0 = RX, 1 = TX
    }

    fn queue_size(&self, _q: usize) -> u16 {
        128
    }

    fn config_read(&self, off: u16) -> u8 {
        match off {
            0..=5 => self.mac[off as usize],
            6 => (VIRTIO_NET_S_LINK_UP & 0xFF) as u8,
            7 => (VIRTIO_NET_S_LINK_UP >> 8) as u8,
            _ => 0,
        }
    }

    fn config_write(&mut self, _off: u16, _value: u8) {}

    fn handle_chain(&mut self, q: usize, descs: &[Desc], mem: &GuestMemory) -> u32 {
        if q != 1 {
            return 0; // TX queue only
        }
        // TX: skip the 10-byte header, concatenate the rest of the chain.
        let mut frame = Vec::with_capacity(1514);
        let mut first = true;
        for d in descs.iter().filter(|d| !d.write) {
            let start = if first {
                NET_HDR.min(d.len as usize)
            } else {
                0
            };
            first = false;
            if d.len as usize <= start {
                continue;
            }
            let n = ((d.len as usize - start).min(1514 - frame.len())).max(0);
            if n == 0 {
                continue;
            }
            let mut buf = vec![0u8; n];
            let _ = mem.read(d.addr + start as u64, &mut buf);
            frame.extend_from_slice(&buf);
            if frame.len() >= 1514 {
                break;
            }
        }
        if !frame.is_empty() {
            self.metrics.tx_packets.fetch_add(1, Ordering::Relaxed);
            self.metrics
                .tx_bytes
                .fetch_add(frame.len() as u64, Ordering::Relaxed);
            (self.guest_tx)(&frame);
        }
        0
    }

    fn rx_queue(&self, q: usize) -> bool {
        q == 0
    }

    fn pop_rx(&mut self) -> Option<Vec<u8>> {
        self.rx_pending.lock().unwrap().pop_front()
    }

    fn deliver_rx(&mut self, _q: usize, descs: &[Desc], frame: &[u8], mem: &GuestMemory) -> u32 {
        // First writable descriptor(s) take the 10-byte zero header, then
        // the frame body, split across the chain.
        let mut pos = 0usize;
        let mut wrote_hdr = false;
        for d in descs.iter().filter(|d| d.write) {
            if !wrote_hdr {
                let n = NET_HDR.min(d.len as usize);
                let zeros = vec![0u8; n];
                let _ = mem.write(d.addr, &zeros);
                pos += n;
                wrote_hdr = true;
                if d.len as usize > n && pos - n == 0 {
                    // same descriptor also holds frame bytes
                    let avail = (d.len as usize - n).min(frame.len());
                    if avail > 0 {
                        let _ = mem.write(d.addr + n as u64, &frame[..avail]);
                        pos += avail;
                    }
                }
            } else if pos - NET_HDR < frame.len() {
                let off = pos - NET_HDR;
                let n = (d.len as usize).min(frame.len() - off);
                let _ = mem.write(d.addr, &frame[off..off + n]);
                pos += n;
            }
        }
        self.metrics.rx_packets.fetch_add(1, Ordering::Relaxed);
        self.metrics
            .rx_bytes
            .fetch_add(frame.len() as u64, Ordering::Relaxed);
        pos as u32
    }

    fn on_reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_mac_and_status() {
        let mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
        let net = Net::new(mac, Arc::new(|_| {}));
        assert_eq!(net.config_read(0), 0x52);
        assert_eq!(net.config_read(5), 0x56);
        assert_eq!(net.config_read(6), 1); // link up
        assert_eq!(net.queue_count(), 2);
        assert!(net.rx_queue(0));
        assert!(!net.rx_queue(1));
    }

    #[test]
    fn tx_frame_reaches_uplink() {
        let got = Arc::new(Mutex::new(Vec::<u8>::new()));
        let g = got.clone();
        let mut net = Net::new(
            [0; 6],
            Arc::new(move |f: &[u8]| g.lock().unwrap().extend_from_slice(f)),
        );
        let mem = GuestMemory::new(1024).unwrap();
        let buf_addr = 0x2000_0000u64;
        let mut frame = vec![0u8; 10 + 60];
        for (i, b) in frame.iter_mut().enumerate() {
            *b = i as u8;
        }
        let _ = mem.write(buf_addr, &frame);
        let descs = [Desc {
            addr: buf_addr,
            len: 70,
            write: false,
        }];
        let _ = net.handle_chain(1, &descs, &mem);
        let g = got.lock().unwrap();
        assert_eq!(g.len(), 60);
        assert_eq!(g[0], 10);
    }

    #[test]
    fn rx_delivery_into_posted_buffer() {
        let mut net = Net::new([0; 6], Arc::new(|_| {}));
        let mem = GuestMemory::new(1024).unwrap();
        net.push_rx(vec![0xAA, 0xBB, 0xCC]);
        let popped = net.pop_rx().unwrap();
        let descs = [
            Desc {
                addr: 0x2000_0000,
                len: 10,
                write: true,
            },
            Desc {
                addr: 0x2000_0100,
                len: 1500,
                write: true,
            },
        ];
        let used = net.deliver_rx(0, &descs, &popped, &mem);
        assert_eq!(used, 13);
        // header is zero
        let h = mem.read_obj::<u64>(0x2000_0000).unwrap();
        assert_eq!(h, 0);
        // frame at second descriptor
        let mut b = [0u8; 3];
        mem.read(0x2000_0100, &mut b).unwrap();
        assert_eq!(b, [0xAA, 0xBB, 0xCC]);
    }
}
