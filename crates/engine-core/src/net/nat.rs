//! In-process guest networking (mini-NAT), QEMU user-mode style.
//!
//! The guest gets a private IPv4 setup (10.0.2.15/24, gateway 10.0.2.2, DNS
//! 10.0.2.3) served entirely by this module - no root, no host bridge, no
//! TAP. ARP, DHCP, ICMP echo, DNS forwarding and a small TCP proxy are
//! implemented; the TCP path terminates on both sides (guest <-> host
//! socket) with sequence/ack tracking per flow, which is what lets games
//! and ADB work with zero privileges. Host-port forwards (hostfwd) let the
//! host reach guest services such as adbd on :5555.

use crate::consts::{GATEWAY_IP, GATEWAY_MAC, GUEST_IP};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

const ETH_IP: u16 = 0x0800;
const ETH_ARP: u16 = 0x0806;
const IP_PROTO_TCP: u8 = 6;
const IP_PROTO_UDP: u8 = 17;
const IP_PROTO_ICMP: u8 = 1;

const TCP_FIN: u8 = 0x01;
const TCP_SYN: u8 = 0x02;
const TCP_RST: u8 = 0x04;
const TCP_PSH: u8 = 0x08;
const TCP_ACK: u8 = 0x10;

const MTU: usize = 1500;
const MSS_CHUNK: usize = 1400;

/// Receive window we advertise toward the guest.
const OUR_WINDOW: u16 = 32 * 1024;
/// Cap for host->guest buffered bytes per flow.
const RBUF_CAP: usize = 64 * 1024;
/// Cap for guest->host buffered bytes per flow (before RST).
const WBUF_CAP: usize = 256 * 1024;

/// A forwarded host port: listens on `host_port`, targets `guest_port`.
#[derive(Clone)]
pub struct HostFwd {
    pub host_port: u16,
    pub guest_port: u16,
}

/// One proxied TCP connection.
struct TcpFlow {
    /// Guest-side source port the guest uses (its own ephemeral port).
    guest_port: u16,
    /// Destination as seen by the guest (real target, or the gateway for
    /// hostfwd traffic the guest believes comes from the gateway).
    dst_ip: u32,
    dst_port: u16,
    /// Sequence of the next byte we send toward the guest.
    our_seq: u32,
    /// Next byte we expect from the guest.
    our_ack: u32,
    /// Highest sequence the guest has ACKed.
    guest_ack: u32,
    /// Window advertised by the guest.
    guest_window: u16,
    /// 3-way handshake done.
    established: bool,
    /// We sent our FIN.
    fin_sent: bool,
    /// The guest sent its FIN.
    guest_fin: bool,
    /// Reset by either side.
    dead: bool,
    /// Host socket (present once connect/accept finished).
    host: Option<TcpStream>,
    /// Whether the host socket is writable.
    host_up: bool,
    /// Host sent EOF.
    host_eof: bool,
    /// Pending guest->host bytes.
    wbuf: VecDeque<u8>,
    /// Pending host->guest bytes.
    rbuf: VecDeque<u8>,
    /// This flow was initiated by a host forward.
    inbound: bool,
    /// Retry counter for deferred teardown.
    age_ms: u32,
}

impl TcpFlow {
    fn window_free(&self) -> u32 {
        let unacked = self.our_seq.wrapping_sub(self.guest_ack).min(0x7FFF_FFFF);
        (self.guest_window as u32)
            .saturating_sub(unacked)
            .min(0x7FFF)
    }
}

/// The mini-NAT.
pub struct Nat {
    guest_mac: [u8; 6],
    guest_ip: u32,
    gw_ip: u32,
    dns_ip: u32,
    resolver: SocketAddr,
    dns_sock: std::net::UdpSocket,
    dns_waiters: HashMap<u16, (u32, u16)>, // txid -> (guest_ip, guest_port)
    flows: HashMap<(u32, u16, u16), TcpFlow>, // (dst_ip, dst_port, guest_port)
    hostfwd: Vec<(HostFwd, TcpListener)>,
    inbound_next_port: u16,
    next_ip_id: AtomicU16,
    rx_out: VecDeque<Vec<u8>>,
    isn_counter: u32,
    pub stats: NatStats,
}

/// Counters for the UI.
#[derive(Default)]
pub struct NatStats {
    pub arp: u64,
    pub dhcp: u64,
    pub icmp: u64,
    pub dns: u64,
    pub tcp_flows: u64,
    pub tcp_bytes: u64,
}

/// Serial-number comparison: is `a` before `b` in TCP sequence space?
fn wrapping_lt(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) > 0x8000_0000
}

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}
fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}
fn ip_be(v: [u8; 4]) -> u32 {
    u32::from_be_bytes(v)
}

/// RFC 1071 checksum.
fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        sum += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if let [b] = chunks.remainder() {
        sum += (*b as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !sum as u16
}

impl Nat {
    /// Create a NAT for a guest with `guest_mac` and a list of host
    /// forwards. `resolver` is the upstream DNS server.
    pub fn new(
        guest_mac: [u8; 6],
        hostfwd: Vec<HostFwd>,
        resolver: SocketAddr,
    ) -> std::io::Result<Nat> {
        let dns_sock = std::net::UdpSocket::bind(if resolver.is_ipv4() {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
        } else {
            SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0)
        })?;
        dns_sock.set_nonblocking(true)?;
        let mut fwd = Vec::new();
        for f in hostfwd {
            // listen on loopback so host tooling can reach the guest
            let l = TcpListener::bind(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                f.host_port,
            ))?;
            l.set_nonblocking(true)?;
            fwd.push((f, l));
        }
        Ok(Nat {
            guest_mac,
            guest_ip: ip_be(GUEST_IP),
            gw_ip: ip_be(GATEWAY_IP),
            dns_ip: ip_be(crate::consts::DNS_IP),
            resolver,
            dns_sock,
            dns_waiters: HashMap::new(),
            flows: HashMap::new(),
            hostfwd: fwd,
            inbound_next_port: 40000,
            next_ip_id: AtomicU16::new(1),
            rx_out: VecDeque::new(),
            isn_counter: 0x0100_0000,
            stats: NatStats::default(),
        })
    }

    /// Detect a system resolver (`/etc/resolv.conf`) with a fallback.
    pub fn system_resolver() -> SocketAddr {
        if let Ok(s) = std::fs::read_to_string("/etc/resolv.conf") {
            for line in s.lines() {
                let mut it = line.split_whitespace();
                if it.next() == Some("nameserver") {
                    if let Some(ip) = it.next() {
                        if let Ok(a) = ip.parse::<IpAddr>() {
                            return SocketAddr::new(a, 53);
                        }
                    }
                }
            }
        }
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 53)
    }

    /// Frames the NAT produced for the guest; the caller moves them into
    /// the virtio RX path.
    pub fn drain_rx(&mut self) -> VecDeque<Vec<u8>> {
        std::mem::take(&mut self.rx_out)
    }

    // ------------------------------------------------------------------
    // guest -> world
    // ------------------------------------------------------------------

    /// Handle a frame transmitted by the guest.
    pub fn guest_tx(&mut self, frame: &[u8]) {
        if frame.len() < 14 {
            return;
        }
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        match ethertype {
            ETH_ARP => self.on_arp(frame),
            ETH_IP => self.on_ipv4(frame),
            _ => {}
        }
    }

    fn on_arp(&mut self, frame: &[u8]) {
        if frame.len() < 28 {
            return;
        }
        let op = u16::from_be_bytes([frame[20], frame[21]]);
        if op != 1 {
            return; // only requests
        }
        // ARP payload starts at 14: htype(2) ptype(2) hlen plen oper(2)
        // sha(6) spa(4) tha(6) tpa(4)
        let target_ip = ip_be([frame[38], frame[39], frame[40], frame[41]]);
        let reply_ip = if target_ip == self.gw_ip {
            self.gw_ip
        } else if target_ip == self.dns_ip {
            self.dns_ip
        } else {
            return;
        };
        let sha = [
            frame[22], frame[23], frame[24], frame[25], frame[26], frame[27],
        ];
        let mut r = [0u8; 28];
        r[0..2].copy_from_slice(&be16(1)); // ethernet
        r[2..4].copy_from_slice(&be16(ETH_IP));
        r[4] = 6;
        r[5] = 4;
        r[6..8].copy_from_slice(&be16(2)); // reply
        r[8..14].copy_from_slice(&GATEWAY_MAC); // sender mac
        r[14..18].copy_from_slice(&be32(reply_ip));
        r[18..24].copy_from_slice(&sha); // target = guest
        r[24..28].copy_from_slice(&be32(self.guest_ip));
        let mut out = Vec::with_capacity(42);
        out.extend_from_slice(&sha);
        out.extend_from_slice(&GATEWAY_MAC);
        out.extend_from_slice(&be16(ETH_ARP));
        out.extend_from_slice(&r);
        self.rx_out.push_back(out);
        self.stats.arp += 1;
    }

    fn on_ipv4(&mut self, frame: &[u8]) {
        if frame.len() < 34 {
            return;
        }
        let ihl = ((frame[14] & 0x0F) as usize) * 4;
        if ihl < 20 || frame.len() < 14 + ihl {
            return;
        }
        let total_len = u16::from_be_bytes([frame[16], frame[17]]) as usize;
        if frame.len() < 14 + total_len || total_len < ihl {
            return;
        }
        // fragmentation: drop (no games rely on it)
        let frag_off = u16::from_be_bytes([frame[20], frame[21]]);
        if frag_off & 0x3FFF != 0 {
            return;
        }
        let proto = frame[23];
        let src_ip = ip_be([frame[26], frame[27], frame[28], frame[29]]);
        let dst_ip = ip_be([frame[30], frame[31], frame[32], frame[33]]);
        let l4 = &frame[14 + ihl..14 + total_len];
        match proto {
            IP_PROTO_ICMP => self.on_icmp(src_ip, dst_ip, l4),
            IP_PROTO_UDP => self.on_udp(src_ip, dst_ip, l4),
            IP_PROTO_TCP => self.on_tcp(src_ip, dst_ip, l4),
            _ => {}
        }
    }

    fn on_icmp(&mut self, src_ip: u32, dst_ip: u32, l4: &[u8]) {
        if l4.is_empty() || l4[0] != 8 {
            return; // only echo request
        }
        if l4.len() < 8 {
            return;
        }
        let mut seg = l4.to_vec();
        seg[0] = 0; // echo reply
        let sum = checksum(&seg);
        seg[2..4].copy_from_slice(&be16(sum));
        let pkt = build_ip_udp4_icmp(
            self.guest_mac,
            self.next_ip_id.fetch_add(1, Ordering::Relaxed),
            src_ip,
            dst_ip,
            IP_PROTO_ICMP,
            &seg,
        );
        self.rx_out.push_back(pkt);
        self.stats.icmp += 1;
    }

    fn on_udp(&mut self, src_ip: u32, dst_ip: u32, l4: &[u8]) {
        if l4.len() < 8 {
            return;
        }
        let src_port = u16::from_be_bytes([l4[0], l4[1]]);
        let dst_port = u16::from_be_bytes([l4[2], l4[3]]);
        let len = u16::from_be_bytes([l4[4], l4[5]]) as usize;
        if len < 8 || l4.len() < len {
            return;
        }
        let payload = &l4[8..len];
        if dst_port == 67 {
            self.on_dhcp(l4);
            return;
        }
        if dst_port == 53 {
            // DNS forward
            if payload.len() < 2 {
                return;
            }
            let txid = u16::from_be_bytes([payload[0], payload[1]]);
            self.dns_waiters.insert(txid, (src_ip, src_port));
            let _ = self.dns_sock.send_to(payload, self.resolver);
            self.stats.dns += 1;
        }
        let _ = dst_ip;
    }

    fn on_dhcp(&mut self, l4: &[u8]) {
        if l4.len() < 240 {
            return;
        }
        let payload = &l4[8..];
        if payload[0] != 1 {
            return; // boot request only
        }
        let xid = [payload[4], payload[5], payload[6], payload[7]];
        let chaddr: [u8; 6] = [
            payload[28],
            payload[29],
            payload[30],
            payload[31],
            payload[32],
            payload[33],
        ];
        // options: find 53 (message type)
        let mut i = 240;
        let mut msg_type = 0;
        while i < payload.len() {
            let opt = payload[i];
            if opt == 0 {
                i += 1;
                continue;
            }
            if opt == 255 {
                break;
            }
            if i + 1 >= payload.len() {
                break;
            }
            let sz = payload[i + 1] as usize;
            if i + 2 + sz > payload.len() {
                break;
            }
            if opt == 53 && sz >= 1 {
                msg_type = payload[i + 2];
            }
            i += 2 + sz;
        }
        if msg_type != 1 && msg_type != 3 {
            return; // discover / request
        }
        // reply: OFFER/ACK with a fixed lease
        let mut r = Vec::with_capacity(300);
        r.extend_from_slice(&[2]); // boot reply
        r.push(1); // htype ethernet
        r.push(6);
        r.push(0); // hops
        r.extend_from_slice(&xid);
        r.extend_from_slice(&[0, 0]); // secs
        r.extend_from_slice(&[0, 0]); // flags
        r.extend_from_slice(&[0; 4]); // ciaddr
        r.extend_from_slice(&be32(self.guest_ip)); // yiaddr
        r.extend_from_slice(&be32(self.gw_ip)); // siaddr
        r.extend_from_slice(&[0; 4]); // giaddr
        r.extend_from_slice(&chaddr);
        r.extend_from_slice(&[0; 10]); // chaddr pad (16 total)
        r.extend_from_slice(&[0; 192]); // sname + file
        r.extend_from_slice(&[0x63, 0x82, 0x53, 0x63]); // magic
        r.extend_from_slice(&[53, 1, if msg_type == 1 { 2 } else { 5 }]); // offer/ack
        r.extend_from_slice(&[54, 4]);
        r.extend_from_slice(&be32(self.gw_ip)); // server id
        r.extend_from_slice(&[51, 4]);
        r.extend_from_slice(&be32(86400)); // lease
        r.extend_from_slice(&[1, 4]);
        r.extend_from_slice(&[255, 255, 255, 0]); // subnet
        r.extend_from_slice(&[3, 4]);
        r.extend_from_slice(&be32(self.gw_ip)); // router
        r.extend_from_slice(&[6, 4]);
        r.extend_from_slice(&be32(self.dns_ip)); // dns
        r.extend_from_slice(&[255]); // end

        let mut udp = Vec::with_capacity(8 + r.len());
        udp.extend_from_slice(&be16(67));
        udp.extend_from_slice(&be16(68));
        udp.extend_from_slice(&be16((8 + r.len()) as u16));
        udp.extend_from_slice(&be16(0)); // checksum (bootp clients accept 0)
        udp.extend_from_slice(&r);
        // src 0.0.0.0:67 for OFFER, gateway for ACK; keep gateway both times
        let pkt = build_ip_udp4_icmp(
            self.guest_mac,
            self.next_ip_id.fetch_add(1, Ordering::Relaxed),
            self.gw_ip,
            self.guest_ip,
            IP_PROTO_UDP,
            &udp,
        );
        self.rx_out.push_back(pkt);
        self.stats.dhcp += 1;
    }

    fn on_tcp(&mut self, src_ip: u32, dst_ip: u32, l4: &[u8]) {
        if l4.len() < 20 {
            return;
        }
        let src_port = u16::from_be_bytes([l4[0], l4[1]]);
        let dst_port = u16::from_be_bytes([l4[2], l4[3]]);
        let seq = u32::from_be_bytes([l4[4], l4[5], l4[6], l4[7]]);
        let ack = u32::from_be_bytes([l4[8], l4[9], l4[10], l4[11]]);
        let data_off = ((l4[12] >> 4) as usize) * 4;
        if l4.len() < data_off {
            return;
        }
        let flags = l4[13];
        let window = u16::from_be_bytes([l4[14], l4[15]]);
        let payload = &l4[data_off..];
        let key = (dst_ip, dst_port, src_port);

        if flags & TCP_RST != 0 {
            if let Some(f) = self.flows.get_mut(&key) {
                f.dead = true;
                self.stats.tcp_flows = self.flows.len() as u64;
            }
            return;
        }

        let is_new_syn = flags & TCP_SYN != 0 && flags & TCP_ACK == 0;
        if is_new_syn && !self.flows.contains_key(&key) {
            let our_isn = self.isn_counter;
            self.isn_counter = self.isn_counter.wrapping_add(64000);
            let flow = TcpFlow {
                guest_port: src_port,
                dst_ip,
                dst_port,
                our_seq: our_isn,
                our_ack: seq.wrapping_add(1),
                guest_ack: our_isn,
                guest_window: window,
                established: false,
                fin_sent: false,
                guest_fin: false,
                dead: false,
                host: None,
                host_up: false,
                host_eof: false,
                wbuf: VecDeque::new(),
                rbuf: VecDeque::new(),
                inbound: false,
                age_ms: 0,
            };
            // Host connection happens in pump() (blocking connect there).
            self.flows.insert(key, flow);
            self.stats.tcp_flows = self.flows.len() as u64;
            // SYN-ACK
            let pkt = build_tcp(
                self.guest_mac,
                self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                dst_ip,
                src_ip,
                dst_port,
                src_port,
                our_isn,
                seq.wrapping_add(1),
                TCP_SYN | TCP_ACK,
                OUR_WINDOW,
                &[],
            );
            self.rx_out.push_back(pkt);
            return;
        }

        let Some(flow) = self.flows.get_mut(&key) else {
            // unknown flow: RST
            let pkt = build_tcp(
                self.guest_mac,
                self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                dst_ip,
                src_ip,
                dst_port,
                src_port,
                0,
                seq.wrapping_add(payload.len() as u32),
                TCP_RST | TCP_ACK,
                0,
                &[],
            );
            self.rx_out.push_back(pkt);
            return;
        };
        if flow.dead {
            return;
        }

        // window updates from the guest
        flow.guest_window = window;
        if flags & TCP_ACK != 0 {
            if wrapping_lt(flow.guest_ack, ack) {
                flow.guest_ack = ack;
            }
            if !flow.established && ack == flow.our_seq.wrapping_add(1) {
                flow.established = true;
            }
        }

        // payload: trim duplicates / overlaps
        if !payload.is_empty() {
            let want = flow.our_ack;
            let start = seq;
            let offset = want.wrapping_sub(start);
            let data: &[u8] = if offset as u32 > payload.len() as u32 {
                // fully duplicate
                &[]
            } else if offset > 0 {
                &payload[offset as usize..]
            } else {
                payload
            };
            if !data.is_empty() {
                if flow.wbuf.len() + data.len() > WBUF_CAP {
                    flow.dead = true;
                    let pkt = build_tcp(
                        self.guest_mac,
                        self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                        dst_ip,
                        src_ip,
                        dst_port,
                        src_port,
                        flow.our_seq,
                        flow.our_ack,
                        TCP_RST | TCP_ACK,
                        0,
                        &[],
                    );
                    self.rx_out.push_back(pkt);
                    return;
                }
                flow.wbuf.extend(data.iter().copied());
                flow.our_ack = flow.our_ack.wrapping_add(data.len() as u32);
                self.stats.tcp_bytes += data.len() as u64;
            }
            // ACK the (possibly duplicate) data
            let pkt = build_tcp(
                self.guest_mac,
                self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                dst_ip,
                src_ip,
                dst_port,
                src_port,
                flow.our_seq,
                flow.our_ack,
                TCP_ACK,
                OUR_WINDOW,
                &[],
            );
            self.rx_out.push_back(pkt);
        }

        if flags & TCP_FIN != 0 && !flow.guest_fin {
            flow.guest_fin = true;
            flow.our_ack = flow.our_ack.wrapping_add(1);
            if let Some(h) = flow.host.as_mut() {
                let _ = h.shutdown(std::net::Shutdown::Write);
            }
            let pkt = build_tcp(
                self.guest_mac,
                self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                dst_ip,
                src_ip,
                dst_port,
                src_port,
                flow.our_seq,
                flow.our_ack,
                TCP_ACK,
                OUR_WINDOW,
                &[],
            );
            self.rx_out.push_back(pkt);
        }
    }

    // ------------------------------------------------------------------
    // periodic pump (network thread)
    // ------------------------------------------------------------------

    /// Drive all host sockets: DNS replies, accepted hostfwd connections,
    /// TCP flow progress. Call every few milliseconds.
    pub fn pump(&mut self) {
        // DNS replies
        let mut buf = [0u8; 4096];
        while let Ok((n, _)) = self.dns_sock.recv_from(&mut buf) {
            if n >= 2 {
                let txid = u16::from_be_bytes([buf[0], buf[1]]);
                if let Some((ip, port)) = self.dns_waiters.remove(&txid) {
                    let udp = build_udp(
                        self.guest_mac,
                        self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                        self.dns_ip,
                        ip,
                        53,
                        port,
                        &buf[..n],
                    );
                    self.rx_out.push_back(udp);
                }
            }
        }

        // host forwards: accept new host connections
        for (fwd, listener) in &self.hostfwd {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(true);
                        let sport = self.inbound_next_port;
                        self.inbound_next_port += 1;
                        if self.inbound_next_port > 60000 {
                            self.inbound_next_port = 40000;
                        }
                        let our_isn = self.isn_counter;
                        self.isn_counter = self.isn_counter.wrapping_add(64000);
                        let key = (self.gw_ip, sport, fwd.guest_port);
                        let flow = TcpFlow {
                            guest_port: fwd.guest_port,
                            dst_ip: self.gw_ip,
                            dst_port: sport,
                            our_seq: our_isn,
                            our_ack: 0,
                            guest_ack: our_isn.wrapping_add(1),
                            guest_window: OUR_WINDOW,
                            established: false,
                            fin_sent: false,
                            guest_fin: false,
                            dead: false,
                            host: Some(stream),
                            host_up: true,
                            host_eof: false,
                            wbuf: VecDeque::new(),
                            rbuf: VecDeque::new(),
                            inbound: true,
                            age_ms: 0,
                        };
                        // SYN toward the guest
                        let pkt = build_tcp(
                            self.guest_mac,
                            self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                            self.gw_ip,
                            self.guest_ip,
                            sport,
                            fwd.guest_port,
                            our_isn,
                            0,
                            TCP_SYN,
                            OUR_WINDOW,
                            &[],
                        );
                        self.rx_out.push_back(pkt);
                        self.flows.insert(key, flow);
                        self.stats.tcp_flows = self.flows.len() as u64;
                    }
                    Err(_) => break,
                }
            }
        }

        // progress flows
        let keys: Vec<(u32, u16, u16)> = self.flows.keys().copied().collect();
        for key in keys {
            self.pump_flow(key);
        }
        // reap dead flows
        self.flows.retain(|_, f| !f.dead);
    }

    fn pump_flow(&mut self, key: (u32, u16, u16)) {
        let dst_ip = key.0;
        let dst_port = key.1;

        // (helper copies to appease the borrow checker; small flows map)
        let (guest_ip, guest_port, host_addr, is_inbound) = {
            let Some(f) = self.flows.get(&key) else {
                return;
            };
            let host_addr = if f.inbound {
                None
            } else if f.dst_ip == self.gw_ip {
                // QEMU user-mode semantics: 10.0.2.2:<port> is the host itself
                Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, f.dst_port))
            } else {
                Some(SocketAddrV4::new(
                    Ipv4Addr::from(f.dst_ip.to_be_bytes()),
                    f.dst_port,
                ))
            };
            (self.guest_ip, f.guest_port, host_addr, f.inbound)
        };

        // 1) outbound flows need a host connection
        let mut send_rst = false;
        if !is_inbound {
            let Some(f) = self.flows.get_mut(&key) else {
                return;
            };
            if f.host.is_none() {
                if let Some(a) = host_addr {
                    match TcpStream::connect_timeout(&a.into(), Duration::from_millis(400)) {
                        Ok(s) => {
                            let _ = s.set_nonblocking(true);
                            f.host = Some(s);
                            f.host_up = true;
                        }
                        Err(_) => {
                            f.dead = true;
                            send_rst = true;
                        }
                    }
                }
            }
        }
        if send_rst {
            let pkt = build_tcp(
                self.guest_mac,
                self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                dst_ip,
                guest_ip,
                dst_port,
                guest_port,
                0,
                0,
                TCP_RST | TCP_ACK,
                0,
                &[],
            );
            self.rx_out.push_back(pkt);
            return;
        }

        // 2) host -> guest: read into rbuf, then send what fits
        let mut fin_now = false;
        if let Some(f) = self.flows.get_mut(&key) {
            if f.dead {
                return;
            }
            if let Some(h) = f.host.as_mut() {
                let mut b = [0u8; 16384];
                loop {
                    match h.read(&mut b) {
                        Ok(0) => {
                            f.host_eof = true;
                            break;
                        }
                        Ok(n) => {
                            let cap = RBUF_CAP.saturating_sub(f.rbuf.len());
                            let take = n.min(cap);
                            f.rbuf.extend(&b[..take]);
                            if take < n {
                                break;
                            }
                        }
                        Err(e) => {
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted
                            {
                                break;
                            }
                            f.host_eof = true;
                            break;
                        }
                    }
                }
            }
        }

        // 3) guest -> host: flush wbuf
        if let Some(f) = self.flows.get_mut(&key) {
            if let Some(h) = f.host.as_mut() {
                while !f.wbuf.is_empty() {
                    let chunk: Vec<u8> = f.wbuf.iter().copied().take(32 * 1024).collect();
                    match h.write(&chunk) {
                        Ok(n) => {
                            for _ in 0..n {
                                f.wbuf.pop_front();
                            }
                            if n < chunk.len() {
                                break;
                            }
                        }
                        Err(e) => {
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted
                            {
                                break;
                            }
                            f.dead = true;
                            return;
                        }
                    }
                }
            }
        }

        // 4) send data toward the guest within its window
        if let Some(f) = self.flows.get_mut(&key) {
            while f.established && !f.fin_sent {
                let free = f.window_free() as usize;
                if free == 0 || f.rbuf.is_empty() {
                    break;
                }
                let n = free.min(MSS_CHUNK).min(f.rbuf.len());
                let mut payload = vec![0u8; n];
                for (i, slot) in payload.iter_mut().enumerate() {
                    *slot = f.rbuf[i];
                }
                for _ in 0..n {
                    f.rbuf.pop_front();
                }
                let seq = f.our_seq;
                f.our_seq = f.our_seq.wrapping_add(n as u32);
                let pkt = build_tcp(
                    self.guest_mac,
                    self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                    dst_ip,
                    guest_ip,
                    dst_port,
                    guest_port,
                    seq,
                    f.our_ack,
                    TCP_ACK | TCP_PSH,
                    OUR_WINDOW,
                    &payload,
                );
                self.rx_out.push_back(pkt);
                self.stats.tcp_bytes += n as u64;
            }
            // FIN when drained and host closed (or guest half-closed and
            // host finished too)
            if f.established && !f.fin_sent && f.host_eof && f.rbuf.is_empty() {
                let seq = f.our_seq;
                f.our_seq = f.our_seq.wrapping_add(1);
                f.fin_sent = true;
                let pkt = build_tcp(
                    self.guest_mac,
                    self.next_ip_id.fetch_add(1, Ordering::Relaxed),
                    dst_ip,
                    guest_ip,
                    dst_port,
                    guest_port,
                    seq,
                    f.our_ack,
                    TCP_FIN | TCP_ACK,
                    OUR_WINDOW,
                    &[],
                );
                self.rx_out.push_back(pkt);
                fin_now = true;
            }
            f.age_ms = f.age_ms.saturating_add(1);
            if f.fin_sent && f.guest_fin && f.rbuf.is_empty() && f.wbuf.is_empty() {
                f.dead = true;
            }
        }
        let _ = fin_now;
    }

    // ------------------------------------------------------------------
    // packet builders
    // ------------------------------------------------------------------
}

// ---------------------------------------------------------------------------
// free packet builders (field-split borrows: callable while a flow is
// mutably borrowed from self.flows)
// ---------------------------------------------------------------------------

fn build_udp(
    guest_mac: [u8; 6],
    ip_id: u16,
    src_ip: u32,
    dst_ip: u32,
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut udp = Vec::with_capacity(8 + payload.len());
    udp.extend_from_slice(&be16(src_port));
    udp.extend_from_slice(&be16(dst_port));
    udp.extend_from_slice(&be16((8 + payload.len()) as u16));
    udp.extend_from_slice(&[0, 0]); // zero checksum = none (IPv4 allows)
    udp.extend_from_slice(payload);
    build_ip_udp4_icmp(guest_mac, ip_id, src_ip, dst_ip, IP_PROTO_UDP, &udp)
}

fn build_ip_udp4_icmp(
    guest_mac: [u8; 6],
    ip_id: u16,
    src_ip: u32,
    dst_ip: u32,
    proto: u8,
    l4: &[u8],
) -> Vec<u8> {
    let total = 20 + l4.len();
    let mut ip = Vec::with_capacity(total);
    ip.push(0x45);
    ip.push(0);
    ip.extend_from_slice(&be16(total as u16));
    ip.extend_from_slice(&be16(ip_id));
    ip.extend_from_slice(&be16(0x4000)); // DF
    ip.push(64);
    ip.push(proto);
    ip.extend_from_slice(&[0, 0]); // checksum placeholder
    ip.extend_from_slice(&be32(src_ip));
    ip.extend_from_slice(&be32(dst_ip));
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&be16(sum));
    let mut pkt = Vec::with_capacity(14 + total);
    pkt.extend_from_slice(&guest_mac);
    pkt.extend_from_slice(&GATEWAY_MAC);
    pkt.extend_from_slice(&be16(ETH_IP));
    pkt.extend_from_slice(&ip);
    pkt.extend_from_slice(l4);
    pkt
}

#[allow(clippy::too_many_arguments)]
fn build_tcp(
    guest_mac: [u8; 6],
    ip_id: u16,
    src_ip: u32,
    dst_ip: u32,
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut seg = Vec::with_capacity(20 + payload.len());
    seg.extend_from_slice(&be16(src_port));
    seg.extend_from_slice(&be16(dst_port));
    seg.extend_from_slice(&be32(seq));
    seg.extend_from_slice(&be32(ack));
    seg.push((20 / 4) << 4);
    seg.push(flags);
    seg.extend_from_slice(&be16(window));
    seg.extend_from_slice(&[0, 0]); // checksum
    seg.extend_from_slice(&[0, 0]); // urgent
    seg.extend_from_slice(payload);

    // TCP checksum with the IPv4 pseudo header
    let mut ph = Vec::with_capacity(12 + seg.len());
    ph.extend_from_slice(&be32(src_ip));
    ph.extend_from_slice(&be32(dst_ip));
    ph.push(0);
    ph.push(IP_PROTO_TCP);
    ph.extend_from_slice(&be16(seg.len() as u16));
    ph.extend_from_slice(&seg);
    let sum = checksum(&ph);
    let off = seg.len() - payload.len() - 4;
    seg[off..off + 2].copy_from_slice(&be16(sum));

    build_ip_udp4_icmp(guest_mac, ip_id, src_ip, dst_ip, IP_PROTO_TCP, &seg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nat() -> Nat {
        Nat::new(
            crate::consts::DEFAULT_GUEST_MAC,
            vec![],
            Nat::system_resolver(),
        )
        .unwrap()
    }

    fn arp_request() -> Vec<u8> {
        let mut f = vec![0u8; 42];
        f[0..6].copy_from_slice(&GATEWAY_MAC);
        f[6..12].copy_from_slice(&crate::consts::DEFAULT_GUEST_MAC);
        f[12..14].copy_from_slice(&be16(ETH_ARP));
        f[14..16].copy_from_slice(&be16(1));
        f[16..18].copy_from_slice(&be16(ETH_IP));
        f[18] = 6;
        f[19] = 4;
        f[20..22].copy_from_slice(&be16(1));
        f[22..28].copy_from_slice(&crate::consts::DEFAULT_GUEST_MAC);
        f[28..32].copy_from_slice(&be32(ip_be(GUEST_IP)));
        f[32..38].copy_from_slice(&GATEWAY_MAC);
        f[38..42].copy_from_slice(&be32(ip_be(GATEWAY_IP)));
        f
    }

    #[test]
    fn arp_reply() {
        let mut n = nat();
        n.guest_tx(&arp_request());
        let frames = n.drain_rx();
        assert_eq!(frames.len(), 1);
        assert_eq!(u16::from_be_bytes([frames[0][12], frames[0][13]]), ETH_ARP);
        assert_eq!(&frames[0][0..6], &crate::consts::DEFAULT_GUEST_MAC);
    }

    #[test]
    fn icmp_echo_reply() {
        let mut n = nat();
        // eth + ip + icmp echo request
        let mut f = vec![0u8; 42];
        f[12..14].copy_from_slice(&be16(ETH_IP));
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&be16(28));
        ip[8] = 64;
        ip[9] = IP_PROTO_ICMP;
        ip[12..16].copy_from_slice(&be32(ip_be(GUEST_IP)));
        ip[16..20].copy_from_slice(&be32(ip_be(GATEWAY_IP)));
        let sum = checksum(&ip);
        ip[10..12].copy_from_slice(&be16(sum));
        f[14..34].copy_from_slice(&ip);
        f[34] = 8; // echo request
        f[34 + 2..34 + 4].copy_from_slice(&[0, 0]);
        let icmp = &mut f[34..42];
        let sum = checksum(icmp);
        icmp[2..4].copy_from_slice(&be16(sum));
        n.guest_tx(&f);
        let frames = n.drain_rx();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0][34], 0); // echo reply
        assert_eq!(
            ip_be([frames[0][26], frames[0][27], frames[0][28], frames[0][29]]),
            ip_be(GUEST_IP)
        );
    }

    #[test]
    fn tcp_syn_gets_synack() {
        let mut n = nat();
        // guest SYN to gateway:55551 (host service)
        let mut seg = vec![0u8; 20];
        seg[0..2].copy_from_slice(&be16(12345));
        seg[2..4].copy_from_slice(&be16(55551));
        seg[4..8].copy_from_slice(&be32(1000)); // seq
        seg[12] = (20 / 4) << 4;
        seg[13] = TCP_SYN;
        seg[14..16].copy_from_slice(&be16(65535));
        // pseudo header checksum
        let mut ph = Vec::new();
        ph.extend_from_slice(&be32(ip_be(GUEST_IP)));
        ph.extend_from_slice(&be32(ip_be(GATEWAY_IP)));
        ph.push(0);
        ph.push(IP_PROTO_TCP);
        ph.extend_from_slice(&be16(seg.len() as u16));
        ph.extend_from_slice(&seg);
        seg[16..18].copy_from_slice(&be16(checksum(&ph)));

        let mut ip = vec![0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&be16(40));
        ip[8] = 64;
        ip[9] = IP_PROTO_TCP;
        ip[12..16].copy_from_slice(&be32(ip_be(GUEST_IP)));
        ip[16..20].copy_from_slice(&be32(ip_be(GATEWAY_IP)));
        let ip_sum = checksum(&ip);
        ip[10..12].copy_from_slice(&be16(ip_sum));

        let mut f = vec![0u8; 14];
        f[0..6].copy_from_slice(&GATEWAY_MAC);
        f[6..12].copy_from_slice(&crate::consts::DEFAULT_GUEST_MAC);
        f[12..14].copy_from_slice(&be16(ETH_IP));
        f.extend_from_slice(&ip);
        f.extend_from_slice(&seg);
        n.guest_tx(&f);

        let frames = n.drain_rx();
        assert_eq!(frames.len(), 1);
        let seg = &frames[0][34..];
        assert_eq!(seg[13], TCP_SYN | TCP_ACK);
    }
}
