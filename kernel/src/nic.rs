//! Shared pieces for the simple Ethernet drivers (Realtek and friends): the
//! ARP self-test they all run, and the facade the network stack uses to reach
//! whichever NIC came up (`e1000` first, then the others).

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::{e1000, mt7921, rtl8139, rtl8168, virtio_net};

/// What a secondary NIC driver reports after probing.
#[derive(Clone, Copy)]
pub struct NicReport {
    pub present: bool,
    pub mmio: u64,
    pub mac: [u8; 6],
    pub link: bool,
    pub tx: bool,
    pub arp_reply: bool,
    /// Gateway that answered the ARP probe.
    pub gateway: [u8; 4],
    pub gateway_mac: [u8; 6],
    pub verified: bool,
}

impl NicReport {
    pub const EMPTY: Self = Self {
        present: false,
        mmio: 0,
        mac: [0; 6],
        link: false,
        tx: false,
        arp_reply: false,
        gateway: [0; 4],
        gateway_mac: [0; 6],
        verified: false,
    };
}

/// The gateways QEMU's user-mode networks hand out (the default 10.0.2.0/24
/// and the extra ones the test setup gives its secondary NICs).
const GATEWAYS: [[u8; 4]; 3] = [[10, 0, 2, 2], [10, 9, 0, 2], [10, 10, 0, 2]];

/// Asks each candidate gateway for its MAC (ARP) and waits for an answer:
/// proves a NIC can both transmit and receive. Returns the gateway (IP, MAC) that answered.
pub fn arp_probe(
    mac: [u8; 6],
    mut send: impl FnMut(&[u8]) -> bool,
    mut receive: impl FnMut(&mut [u8]) -> Option<usize>,
) -> Option<([u8; 4], [u8; 6])> {
    let mut frame = [0u8; 256];
    for gateway in GATEWAYS {
        let mut request = [0u8; 60];
        request[..6].fill(0xff);
        request[6..12].copy_from_slice(&mac);
        request[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
        request[14..16].copy_from_slice(&1u16.to_be_bytes());
        request[16..18].copy_from_slice(&0x0800u16.to_be_bytes());
        request[18] = 6;
        request[19] = 4;
        request[20..22].copy_from_slice(&1u16.to_be_bytes());
        request[22..28].copy_from_slice(&mac);
        request[28..32].copy_from_slice(&[gateway[0], gateway[1], gateway[2], 15]);
        request[38..42].copy_from_slice(&gateway);
        if !send(&request) {
            continue;
        }
        let start = crate::time::monotonic_nanoseconds();
        while crate::time::monotonic_nanoseconds().saturating_sub(start) < 400_000_000 {
            if let Some(length) = receive(&mut frame)
                && length >= 42
                && frame[12..14] == 0x0806u16.to_be_bytes()
                && frame[20..22] == 2u16.to_be_bytes()
                && frame[28..32] == gateway
            {
                let mut gateway_mac = [0u8; 6];
                gateway_mac.copy_from_slice(&frame[6..12]);
                return Some((gateway, gateway_mac));
            }
        }
    }
    None
}

const NONE: u8 = 0;
const E1000: u8 = 1;
const RTL8139: u8 = 2;
const RTL8168: u8 = 3;
const VIRTIO: u8 = 4;
const WIFI: u8 = 5;

static PRIMARY: AtomicU8 = AtomicU8::new(NONE);

/// Picks the NIC the network stack (which lives on 10.0.2.0/24) talks to.
pub fn select_primary(e1000_ready: bool, rtl8139: &NicReport, rtl8168: &NicReport) {
    let default_net = |report: &NicReport| report.verified && report.gateway == [10, 0, 2, 2];
    let choice = if e1000_ready {
        E1000
    } else if default_net(rtl8139) {
        RTL8139
    } else if default_net(rtl8168) {
        RTL8168
    } else {
        NONE
    };
    PRIMARY.store(choice, Ordering::Release);
}

/// Frames and bytes through the primary interface, for `/proc/net/dev`.
static TX_PACKETS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static TX_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RX_PACKETS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RX_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// (received packets, received bytes, sent packets, sent bytes).
pub fn counters() -> (u64, u64, u64, u64) {
    (
        RX_PACKETS.load(Ordering::Relaxed),
        RX_BYTES.load(Ordering::Relaxed),
        TX_PACKETS.load(Ordering::Relaxed),
        TX_BYTES.load(Ordering::Relaxed),
    )
}

/// Whether a primary interface was found.
pub fn present() -> bool {
    PRIMARY.load(Ordering::Acquire) != NONE
}

/// One CPU at a time in a card's descriptor rings: the drivers keep them in
/// plain statics, and the Linux guest's core sends and receives through
/// them while the desktop's network stack does too.
static RINGS: crate::sync::TicketLock<()> = crate::sync::TicketLock::new(());

pub fn transmit(packet: &[u8]) -> bool {
    let _rings = RINGS.lock();
    let sent = match PRIMARY.load(Ordering::Acquire) {
        E1000 => e1000::transmit(packet),
        RTL8139 => rtl8139::transmit(packet),
        RTL8168 => rtl8168::transmit(packet),
        VIRTIO => virtio_net::send(packet),
        WIFI => mt7921::transmit(packet),
        _ => false,
    };
    if sent {
        TX_PACKETS.fetch_add(1, Ordering::Relaxed);
        TX_BYTES.fetch_add(packet.len() as u64, Ordering::Relaxed);
    }
    sent
}

/// Non-blocking receive. A frame matching an active `firewall` DENY rule is
/// dropped right here - indistinguishable to every caller from "nothing has
/// arrived yet" (`None`), so none of their own bounded-retry loops need to
/// know this filtering exists.
pub fn try_receive(destination: &mut [u8]) -> Option<usize> {
    receive_for(Side::Host, destination)
}

/// The Linux guest's receive. It shares the card, its MAC and its IPv4
/// address with AerOS, so frames are split by destination port: the guest
/// keeps its connections below `GUEST_PORTS_END` (set on its command line)
/// and AerOS uses 49152 and up. Whoever reads the card queues the other's.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn guest_try_receive(destination: &mut [u8]) -> Option<usize> {
    GUEST_ACTIVE.store(true, Ordering::Release);
    receive_for(Side::Guest, destination)
}

pub const GUEST_PORTS: (u16, u16) = (32_768, 49_151);

/// The guest's UDP conversations: a datagram from the network reaches one of
/// its ports only as an answer to what it sent there (rule 2), as a
/// stateful firewall lets it. A conversation lasts 3 minutes after the
/// guest last sent in it.
const GUEST_UDP_FLOWS: usize = 64;
const GUEST_UDP_NS: u64 = 180_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct UdpFlow {
    local: u16,
    remote: [u8; 4],
    remote_port: u16,
}

static UDP_FLOWS: crate::sync::TicketLock<[(UdpFlow, u64); GUEST_UDP_FLOWS]> =
    crate::sync::TicketLock::new(
        [(
            UdpFlow {
                local: 0,
                remote: [0; 4],
                remote_port: 0,
            },
            0,
        ); GUEST_UDP_FLOWS],
    );

/// Notes a UDP datagram the guest sends from one of its ports.
fn note_guest_udp(frame: &[u8], now: u64) {
    if frame.get(12..14) != Some(&[0x08, 0x00][..]) || frame.get(23) != Some(&17) {
        return;
    }
    let Some(&version) = frame.get(14) else {
        return;
    };
    let header = ((version & 0x0f) as usize) * 4;
    let (Some(fragment), Some(remote), Some(ports)) = (
        frame.get(20..22),
        frame.get(30..34),
        frame.get(14 + header..14 + header + 4),
    ) else {
        return;
    };
    if header < 20 || u16::from_be_bytes([fragment[0], fragment[1]]) & 0x1fff != 0 {
        return;
    }
    let flow = UdpFlow {
        local: u16::from_be_bytes([ports[0], ports[1]]),
        remote: [remote[0], remote[1], remote[2], remote[3]],
        remote_port: u16::from_be_bytes([ports[2], ports[3]]),
    };
    if !(GUEST_PORTS.0..=GUEST_PORTS.1).contains(&flow.local) {
        return;
    }
    let mut table = UDP_FLOWS.lock();
    let slot = table
        .iter()
        .position(|(known, _)| *known == flow)
        .or_else(|| {
            table
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(index, _)| index)
        });
    if let Some(entry) = slot.and_then(|slot| table.get_mut(slot)) {
        *entry = (flow, now.max(1));
    }
}

/// Whether a datagram from the network answers a conversation the guest
/// started.
fn udp_answers(flow: UdpFlow, now: u64) -> bool {
    UDP_FLOWS.lock().iter().any(|(known, stamp)| {
        *known == flow && *stamp != 0 && now.saturating_sub(*stamp) < GUEST_UDP_NS
    })
}

/// Frames the guest tried to send that the egress filter refused.
static GUEST_EGRESS_DROPPED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// What the guest may send (rule 7): it shares AerOS's card, MAC and IPv4
/// address, so only frames that are plainly its own - from that MAC and
/// address, TCP or UDP from its own ports (or DHCP), ICMP echo requests and
/// error reports, ARP about itself. It can't answer for AerOS's ports (to
/// reset AerOS's connections), speak for another address on the Wi-Fi, or
/// send IPv6 (it has no address of its own; neighbour messages could
/// redirect the network's traffic).
fn guest_egress_allowed(frame: &[u8], mac: [u8; 6], ip: Option<[u8; 4]>) -> bool {
    if frame.get(6..12) != Some(&mac[..]) {
        return false;
    }
    match frame.get(12..14) {
        Some([0x08, 0x06]) => {
            // ARP for Ethernet/IPv4 whose sender is this machine (or a probe
            // from 0.0.0.0).
            let (Some(sender_mac), Some(sender_ip)) = (frame.get(22..28), frame.get(28..32)) else {
                return false;
            };
            frame.get(14..20) == Some(&[0, 1, 8, 0, 6, 4][..])
                && sender_mac == mac
                && (sender_ip == [0; 4] || ip.is_some_and(|ip| sender_ip == ip))
        }
        Some([0x08, 0x00]) => {
            let Some(&version) = frame.get(14) else {
                return false;
            };
            let header = ((version & 0x0f) as usize) * 4;
            let (Some(&protocol), Some(source)) = (frame.get(23), frame.get(26..30)) else {
                return false;
            };
            if version >> 4 != 4 || header < 20 {
                return false;
            }
            let fragment = frame
                .get(20..22)
                .map_or(0, |bytes| u16::from_be_bytes([bytes[0], bytes[1]]));
            let first = fragment & 0x1fff == 0;
            let source_port = frame
                .get(14 + header..14 + header + 2)
                .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]));
            let own_address = ip.is_some_and(|ip| source == ip);
            match protocol {
                6 | 17 if !first => own_address,
                17 if source_port == Some(68) => source == [0; 4] || own_address,
                6 | 17 => {
                    own_address
                        && source_port
                            .is_some_and(|port| (GUEST_PORTS.0..=GUEST_PORTS.1).contains(&port))
                }
                // Echo requests and the error reports a host sends (not echo
                // replies: AerOS answers pings to this address).
                1 => own_address && matches!(frame.get(14 + header), Some(3 | 8 | 11)),
                _ => false,
            }
        }
        _ => false,
    }
}

/// The guest's send: checked by the egress filter, its UDP conversations
/// noted.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn guest_transmit(packet: &[u8]) -> bool {
    let Some(mac) = mac_address() else {
        return false;
    };
    let ip = crate::net::lease().map(|lease| lease.0);
    if !guest_egress_allowed(packet, mac, ip) {
        GUEST_EGRESS_DROPPED.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    let now = crate::time::monotonic_nanoseconds();
    note_guest_udp(packet, now);
    note_guest_syn(packet, now);
    if let Some((8, key)) = echo_of(packet) {
        PING_KEY.store(key, Ordering::Relaxed);
        PING_AT[0].store(now, Ordering::Relaxed);
        PING_AT[1].store(0, Ordering::Relaxed);
    }
    transmit(packet)
}

/// Downloads to the guest, by sequence number: segments in order, gaps
/// (data that never reached the card before later data did), the bytes
/// missing in them, and segments older than what had arrived (resends or
/// reordering).
static DOWN_STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const DOWN_FLOWS: usize = 16;
/// Per flow: peer address, peer port, guest port, next expected sequence.
type DownFlow = ([u8; 4], u16, u16, u32);
static DOWN_FLOWS_TABLE: crate::sync::TicketLock<[DownFlow; DOWN_FLOWS]> =
    crate::sync::TicketLock::new([([0; 4], 0, 0, 0); DOWN_FLOWS]);

fn note_guest_download(frame: &[u8]) {
    if frame.get(12..14) != Some(&[0x08, 0x00][..]) || frame.get(23) != Some(&6) {
        return;
    }
    let Some(&first) = frame.get(14) else {
        return;
    };
    let ip_len = usize::from(first & 0x0f) * 4;
    let Some(total) = frame
        .get(16..18)
        .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
    else {
        return;
    };
    let tcp = 14 + ip_len;
    let Some(header) = frame.get(tcp..tcp + 20) else {
        return;
    };
    let tcp_len = usize::from(header[12] >> 4) * 4;
    let payload = total.saturating_sub(ip_len + tcp_len) as u32;
    let flags = header[13];
    let peer: [u8; 4] = frame
        .get(26..30)
        .and_then(|b| b.try_into().ok())
        .unwrap_or([0; 4]);
    let from_port = u16::from_be_bytes([header[0], header[1]]);
    let to_port = u16::from_be_bytes([header[2], header[3]]);
    let seq = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    let mut flows = DOWN_FLOWS_TABLE.lock();
    let found = flows
        .iter()
        .position(|f| f.0 == peer && f.1 == from_port && f.2 == to_port);
    if flags & 0x02 != 0 {
        // SYN-ACK: data starts one after it.
        let slot = found.unwrap_or_else(|| usize::from(to_port) % DOWN_FLOWS);
        flows[slot] = (peer, from_port, to_port, seq.wrapping_add(1));
        return;
    }
    let Some(slot) = found else {
        return;
    };
    if payload == 0 {
        return;
    }
    let next = flows[slot].3;
    let ahead = seq.wrapping_sub(next) as i32;
    let end = seq.wrapping_add(payload);
    if ahead == 0 {
        DOWN_STATS[0].fetch_add(1, Ordering::Relaxed);
        flows[slot].3 = end;
    } else if ahead > 0 {
        DOWN_STATS[1].fetch_add(1, Ordering::Relaxed);
        DOWN_STATS[2].fetch_add(ahead as u64, Ordering::Relaxed);
        flows[slot].3 = end;
    } else {
        DOWN_STATS[3].fetch_add(1, Ordering::Relaxed);
        if (end.wrapping_sub(next) as i32) > 0 {
            flows[slot].3 = end;
        }
    }
}

/// The guest's newest ping: its id and sequence, when it left, when its
/// answer reached the card. The stats: answers seen at the card, their
/// network time (total, longest, us), answers handed to the guest, and how
/// long they waited in AerOS (total, longest, us).
static PING_KEY: AtomicU32 = AtomicU32::new(0);
static PING_AT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static PING_STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// An IPv4 ICMP echo's type (8 asks, 0 answers) and its id and sequence.
fn echo_of(frame: &[u8]) -> Option<(u8, u32)> {
    if frame.get(12..14) != Some(&[0x08, 0x00][..]) || frame.get(23) != Some(&1) {
        return None;
    }
    let at = 14 + usize::from(frame.get(14)? & 0x0f) * 4;
    let icmp = frame.get(at..at.checked_add(8)?)?;
    let key = u32::from_be_bytes([icmp[4], icmp[5], icmp[6], icmp[7]]);
    (icmp[0] == 8 || icmp[0] == 0).then_some((icmp[0], key))
}

fn ping_answer(frame: &[u8], delivered: bool) {
    let Some((0, key)) = echo_of(frame) else {
        return;
    };
    if key == 0 || PING_KEY.load(Ordering::Relaxed) != key {
        return;
    }
    let now = crate::time::monotonic_nanoseconds();
    let note = |total: usize, from: u64| {
        let us = now.saturating_sub(from) / 1000;
        PING_STATS[total - 1].fetch_add(1, Ordering::Relaxed);
        PING_STATS[total].fetch_add(us, Ordering::Relaxed);
        PING_STATS[total + 1].fetch_max(us, Ordering::Relaxed);
    };
    if !delivered {
        if PING_AT[1].load(Ordering::Relaxed) == 0 {
            PING_AT[1].store(now, Ordering::Relaxed);
            note(1, PING_AT[0].load(Ordering::Relaxed));
        }
    } else if PING_AT[1].load(Ordering::Relaxed) != 0 {
        PING_KEY.store(0, Ordering::Relaxed);
        note(4, PING_AT[1].load(Ordering::Relaxed));
    }
}

/// A guest TCP connection's ports and peer, for timing its handshake.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TcpKey {
    local: u16,
    remote: [u8; 4],
    remote_port: u16,
}

const HANDSHAKE_SLOTS: usize = 32;

/// Guest SYNs waiting for their SYN-ACK, with when they were first sent and
/// how often again.
static HANDSHAKES: crate::sync::TicketLock<[(TcpKey, u64, usize); HANDSHAKE_SLOTS]> =
    crate::sync::TicketLock::new(
        [(
            TcpKey {
                local: 0,
                remote: [0; 4],
                remote_port: 0,
            },
            0,
            0,
        ); HANDSHAKE_SLOTS],
    );

/// Handshake timing for the "guest net" log: (completed, total us, min us,
/// max us, SYNs sent again).
static HANDSHAKE_STATS: crate::sync::TicketLock<(u64, u64, u64, u64, u64)> =
    crate::sync::TicketLock::new((0, 0, u64::MAX, 0, 0));

/// Handshakes by how many SYNs they took, and those whose slot was needed
/// again before an answer came.
static SYN_TRIES: [core::sync::atomic::AtomicU32; 4] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 4];
static SYN_UNANSWERED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// The TCP header of an IPv4 frame, if it is a first fragment.
fn tcp_header(frame: &[u8]) -> Option<(&[u8], [u8; 4], [u8; 4])> {
    if frame.get(12..14)? != [0x08, 0x00] || *frame.get(23)? != 6 {
        return None;
    }
    let header = ((*frame.get(14)? & 0x0f) as usize) * 4;
    let fragment = frame.get(20..22)?;
    if header < 20 || u16::from_be_bytes([fragment[0], fragment[1]]) & 0x1fff != 0 {
        return None;
    }
    let source = frame.get(26..30)?.try_into().ok()?;
    let destination = frame.get(30..34)?.try_into().ok()?;
    Some((
        frame.get(14 + header..14 + header + 14)?,
        source,
        destination,
    ))
}

fn note_guest_syn(frame: &[u8], now: u64) {
    let Some((tcp, _, destination)) = tcp_header(frame) else {
        return;
    };
    if tcp.get(13).is_none_or(|flags| flags & 0x12 != 0x02) {
        return;
    }
    let key = TcpKey {
        local: u16::from_be_bytes([tcp[0], tcp[1]]),
        remote: destination,
        remote_port: u16::from_be_bytes([tcp[2], tcp[3]]),
    };
    let mut table = HANDSHAKES.lock();
    if let Some(entry) = table
        .iter_mut()
        .find(|(known, stamp, _)| *known == key && *stamp != 0)
    {
        entry.2 += 1;
        HANDSHAKE_STATS.lock().4 += 1;
        return;
    }
    let slot = table
        .iter()
        .enumerate()
        .min_by_key(|(_, (_, stamp, _))| *stamp)
        .map(|(index, _)| index);
    if let Some(entry) = slot.and_then(|slot| table.get_mut(slot)) {
        if entry.1 != 0 {
            SYN_UNANSWERED.fetch_add(1, Ordering::Relaxed);
        }
        *entry = (key, now.max(1), 0);
    }
}

/// A SYN-ACK reaching the guest: how long its handshake took.
fn note_guest_syn_ack(frame: &[u8], now: u64) {
    let Some((tcp, source, _)) = tcp_header(frame) else {
        return;
    };
    if tcp.get(13).is_none_or(|flags| flags & 0x12 != 0x12) {
        return;
    }
    let key = TcpKey {
        local: u16::from_be_bytes([tcp[2], tcp[3]]),
        remote: source,
        remote_port: u16::from_be_bytes([tcp[0], tcp[1]]),
    };
    let mut table = HANDSHAKES.lock();
    let Some(entry) = table
        .iter_mut()
        .find(|(known, stamp, _)| *known == key && *stamp != 0)
    else {
        return;
    };
    let micros = now.saturating_sub(entry.1) / 1000;
    entry.1 = 0;
    SYN_TRIES[entry.2.min(3)].fetch_add(1, Ordering::Relaxed);
    drop(table);
    let mut stats = HANDSHAKE_STATS.lock();
    stats.0 += 1;
    stats.1 = stats.1.saturating_add(micros);
    stats.2 = stats.2.min(micros);
    stats.3 = stats.3.max(micros);
}

/// The egress filter: the guest's own traffic leaves; AerOS's ports, other
/// addresses and MACs, echo replies, IPv6 and other protocols don't.
#[cfg(feature = "boot-test")]
pub fn guest_egress_self_test() -> bool {
    let mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
    let ip = Some([10, 0, 2, 15]);
    let frame = |ethertype: u16, protocol: u8, source: [u8; 4], port: u16, first_byte: u8| {
        let mut frame = [0u8; 64];
        frame[6..12].copy_from_slice(&mac);
        frame[12..14].copy_from_slice(&ethertype.to_be_bytes());
        frame[14] = 0x45;
        frame[23] = protocol;
        frame[26..30].copy_from_slice(&source);
        frame[34..36].copy_from_slice(&port.to_be_bytes());
        frame[34] = if protocol == 1 { first_byte } else { frame[34] };
        frame
    };
    let own = [10, 0, 2, 15];
    let allowed = guest_egress_allowed(&frame(0x0800, 6, own, 40_000, 0), mac, ip)
        && guest_egress_allowed(&frame(0x0800, 17, own, 33_000, 0), mac, ip)
        && guest_egress_allowed(&frame(0x0800, 17, [0; 4], 68, 0), mac, ip)
        && guest_egress_allowed(&frame(0x0800, 1, own, 0, 8), mac, ip);
    let mut spoofed_mac = frame(0x0800, 6, own, 40_000, 0);
    spoofed_mac[6] ^= 2;
    let mut arp = [0u8; 42];
    arp[6..12].copy_from_slice(&mac);
    arp[12..14].copy_from_slice(&[0x08, 0x06]);
    arp[14..20].copy_from_slice(&[0, 1, 8, 0, 6, 4]);
    arp[22..28].copy_from_slice(&mac);
    arp[28..32].copy_from_slice(&own);
    let own_arp = guest_egress_allowed(&arp, mac, ip);
    arp[28..32].copy_from_slice(&[10, 0, 2, 2]);
    let refused = !guest_egress_allowed(&frame(0x0800, 6, own, 50_000, 0), mac, ip)
        && !guest_egress_allowed(&frame(0x0800, 17, [10, 0, 2, 99], 40_000, 0), mac, ip)
        && !guest_egress_allowed(&spoofed_mac, mac, ip)
        && !guest_egress_allowed(&frame(0x0800, 1, own, 0, 0), mac, ip)
        && !guest_egress_allowed(&frame(0x86dd, 58, own, 0, 0), mac, ip)
        && !guest_egress_allowed(&frame(0x0800, 47, own, 0, 0), mac, ip)
        && !guest_egress_allowed(&arp, mac, ip);
    let verified = allowed && own_arp && refused;
    crate::serial::format(format_args!(
        "AEROS_GUEST_EGRESS own_traffic={} own_arp={} spoofing_refused={} verified={}\n",
        allowed, own_arp, refused, verified
    ));
    verified
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Host,
    Guest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    One(Side),
    Both,
    /// Nobody (`route_shared`).
    Drop,
}

static GUEST_ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Frames one side read for the other; room for several Wi-Fi bursts.
const QUEUED: usize = 256;
/// Frames lost because the guest's queue (0) or AerOS's (1) was full.
static QUEUE_DROPS: [core::sync::atomic::AtomicU64; 2] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 2];
/// UDP datagrams to the guest that answered nothing it sent.
static UDP_UNANSWERED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
const FRAME: usize = 1600;

struct Queue {
    side: usize,
    frames: [[u8; FRAME]; QUEUED],
    lengths: [u16; QUEUED],
    head: usize,
    count: usize,
}

impl Queue {
    const fn new(side: usize) -> Self {
        Self {
            side,
            frames: [[0; FRAME]; QUEUED],
            lengths: [0; QUEUED],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, frame: &[u8]) {
        if self.count == QUEUED {
            self.head = (self.head + 1) % QUEUED;
            self.count -= 1;
            if let Some(drops) = QUEUE_DROPS.get(self.side) {
                drops.fetch_add(1, Ordering::Relaxed);
            }
        }
        let slot = (self.head + self.count) % QUEUED;
        let length = frame.len().min(FRAME);
        self.frames[slot][..length].copy_from_slice(&frame[..length]);
        self.lengths[slot] = length as u16;
        self.count += 1;
    }

    fn pop(&mut self, destination: &mut [u8]) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let slot = self.head;
        self.head = (self.head + 1) % QUEUED;
        self.count -= 1;
        let length = (self.lengths[slot] as usize).min(destination.len());
        destination[..length].copy_from_slice(&self.frames[slot][..length]);
        Some(length)
    }
}

/// Frames read by one side for the other, under `RINGS`.
struct Queues {
    host: Queue,
    guest: Queue,
}

struct QueueCell(core::cell::UnsafeCell<Queues>);
// SAFETY: only touched while `RINGS` is held.
unsafe impl Sync for QueueCell {}
static QUEUES: QueueCell = QueueCell(core::cell::UnsafeCell::new(Queues {
    host: Queue::new(1),
    guest: Queue::new(0),
}));

fn route(frame: &[u8]) -> Route {
    if !GUEST_ACTIVE.load(Ordering::Acquire) {
        return Route::One(Side::Host);
    }
    route_shared(frame, crate::time::monotonic_nanoseconds())
}

/// IPv4 datagrams whose first fragment went to the guest: only the first
/// fragment carries the port, AerOS drops fragments and the guest
/// reassembles them, so the later ones follow the first (for 30 s).
const GUEST_FRAGMENTS: usize = 16;
const GUEST_FRAGMENT_NS: u64 = 30_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Fragmented {
    source: [u8; 4],
    id: u16,
    protocol: u8,
}

static FRAGMENTED: crate::sync::TicketLock<[(Fragmented, u64); GUEST_FRAGMENTS]> =
    crate::sync::TicketLock::new(
        [(
            Fragmented {
                source: [0; 4],
                id: 0,
                protocol: 0,
            },
            0,
        ); GUEST_FRAGMENTS],
    );

fn remember_fragmented(key: Fragmented, now: u64) {
    let mut table = FRAGMENTED.lock();
    let slot = table
        .iter()
        .position(|(known, _)| *known == key)
        .or_else(|| {
            table
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(index, _)| index)
        });
    if let Some(entry) = slot.and_then(|slot| table.get_mut(slot)) {
        *entry = (key, now.max(1));
    }
}

/// Where a frame goes while the guest shares the card. The guest's ports
/// take the replies to its own connections; a new TCP connection to one of
/// them from the network is dropped (rule 2: its programs run as root and
/// none asked to be reachable from the Wi-Fi), and so is a TCP fragment that
/// could hide or rewrite the flags that tell the two apart (RFC 1858).
fn route_shared(frame: &[u8], now: u64) -> Route {
    let Some(&[high, low]) = frame.get(12..14) else {
        return Route::One(Side::Host);
    };
    match u16::from_be_bytes([high, low]) {
        0x0806 => Route::Both,
        0x0800 if frame.len() >= 34 => {
            let header = ((frame[14] & 0x0f) as usize) * 4;
            let total = u16::from_be_bytes([frame[16], frame[17]]) as usize;
            let packet = &frame[..total.saturating_add(14).min(frame.len())];
            let fragment = u16::from_be_bytes([frame[20], frame[21]]);
            let offset = fragment & 0x1fff;
            let protocol = frame[23];
            let key = Fragmented {
                source: [frame[26], frame[27], frame[28], frame[29]],
                id: u16::from_be_bytes([frame[18], frame[19]]),
                protocol,
            };
            if offset != 0 {
                if protocol == 6 && offset == 1 {
                    return Route::Drop;
                }
                let follows = FRAGMENTED.lock().iter().any(|(known, stamp)| {
                    *known == key && *stamp != 0 && now.saturating_sub(*stamp) < GUEST_FRAGMENT_NS
                });
                return Route::One(if follows { Side::Guest } else { Side::Host });
            }
            if protocol == 1 {
                return Route::Both;
            }
            let Some(ports) = packet.get(14 + header..14 + header + 4) else {
                return Route::One(Side::Host);
            };
            let port = u16::from_be_bytes([ports[2], ports[3]]);
            match protocol {
                17 if port == 68 => Route::Both,
                6 | 17 if header >= 20 && (GUEST_PORTS.0..=GUEST_PORTS.1).contains(&port) => {
                    if protocol == 6 {
                        match packet.get(14 + header + 13) {
                            Some(flags) if flags & 0x12 != 0x02 => {}
                            _ => return Route::Drop,
                        }
                    }
                    let answer = UdpFlow {
                        local: port,
                        remote: key.source,
                        remote_port: u16::from_be_bytes([ports[0], ports[1]]),
                    };
                    if protocol == 17 && !udp_answers(answer, now) {
                        UDP_UNANSWERED.fetch_add(1, Ordering::Relaxed);
                        return Route::Drop;
                    }
                    if fragment & 0x2000 != 0 {
                        remember_fragmented(key, now);
                    }
                    if protocol == 6 {
                        note_guest_syn_ack(packet, now);
                    }
                    Route::One(Side::Guest)
                }
                _ => Route::One(Side::Host),
            }
        }
        _ => Route::One(Side::Host),
    }
}

/// Routing while the guest shares the card: replies reach the guest, a new
/// TCP connection to it from the network doesn't, TCP fragments that hide or
/// rewrite the flags are dropped, and later fragments follow their first.
#[cfg(feature = "boot-test")]
pub fn guest_route_self_test() -> bool {
    let now = crate::time::monotonic_nanoseconds();
    let source = [192, 0, 2, 77];
    let route_of = |protocol: u8, port: u16, flags: u8, id: u16, fragment: u16, payload: usize| {
        let mut frame = [0u8; 128];
        frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        frame[14] = 0x45;
        let total = 20 + payload;
        frame[16..18].copy_from_slice(&(total as u16).to_be_bytes());
        frame[18..20].copy_from_slice(&id.to_be_bytes());
        frame[20..22].copy_from_slice(&fragment.to_be_bytes());
        frame[22] = 64;
        frame[23] = protocol;
        frame[26..30].copy_from_slice(&source);
        frame[30..34].copy_from_slice(&[10, 0, 2, 15]);
        frame[34..36].copy_from_slice(&443u16.to_be_bytes());
        frame[36..38].copy_from_slice(&port.to_be_bytes());
        frame[34 + 13] = flags;
        let length = (14 + total).clamp(60, frame.len());
        route_shared(&frame[..length], now)
    };
    let guest = Route::One(Side::Guest);
    let host = Route::One(Side::Host);
    // The guest sends from 40000 and 40001 to 192.0.2.77:443.
    for local in [40_000u16, 40_001] {
        let mut sent = [0u8; 60];
        sent[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
        sent[14] = 0x45;
        sent[23] = 17;
        sent[26..30].copy_from_slice(&[10, 0, 2, 15]);
        sent[30..34].copy_from_slice(&source);
        sent[34..36].copy_from_slice(&local.to_be_bytes());
        sent[36..38].copy_from_slice(&443u16.to_be_bytes());
        note_guest_udp(&sent, now);
    }
    let unsolicited_udp = route_of(17, 40_002, 0, 7, 0, 20) == Route::Drop;
    let syn_dropped = route_of(6, 40_000, 0x02, 1, 0, 20) == Route::Drop;
    let replies = route_of(6, 40_000, 0x12, 2, 0, 20) == guest
        && route_of(6, 40_000, 0x10, 3, 0, 20) == guest
        && route_of(17, 40_000, 0, 4, 0, 20) == guest;
    let own_port = route_of(6, 50_000, 0x02, 5, 0, 20) == host;
    let tiny_dropped = route_of(6, 40_000, 0x10, 6, 0x2000, 8) == Route::Drop
        && route_of(6, 40_000, 0, 6, 1, 16) == Route::Drop;
    let fragments_follow = route_of(17, 40_001, 0, 0x1234, 0x2000, 1400) == guest
        && route_of(17, 0, 0, 0x1234, 185, 600) == guest
        && route_of(17, 0, 0, 0x4321, 185, 600) == host
        && route_of(17, 50_001, 0, 0x5678, 0x2000, 1400) == host
        && route_of(17, 0, 0, 0x5678, 185, 600) == host;
    for entry in FRAGMENTED.lock().iter_mut() {
        if entry.0.source == source {
            entry.1 = 0;
        }
    }
    for entry in UDP_FLOWS.lock().iter_mut() {
        if entry.0.remote == source {
            entry.1 = 0;
        }
    }
    let verified =
        syn_dropped && replies && own_port && tiny_dropped && fragments_follow && unsolicited_udp;
    crate::serial::format(format_args!(
        "AEROS_GUEST_ROUTE syn_dropped={} replies={} own_port={} tiny_dropped={} fragments_follow={} unsolicited_udp_dropped={} verified={}\n",
        syn_dropped, replies, own_port, tiny_dropped, fragments_follow, unsolicited_udp, verified
    ));
    verified
}

fn read_card(destination: &mut [u8]) -> Option<usize> {
    match PRIMARY.load(Ordering::Acquire) {
        E1000 => e1000::try_receive(destination),
        RTL8139 => rtl8139::try_receive(destination),
        RTL8168 => rtl8168::try_receive(destination),
        VIRTIO => virtio_net::receive(destination),
        WIFI => mt7921::try_receive(destination),
        _ => None,
    }
}

fn receive_for(side: Side, destination: &mut [u8]) -> Option<usize> {
    let _rings = RINGS.lock();
    // SAFETY: `RINGS` is held.
    let queues = unsafe { &mut *QUEUES.0.get() };
    let (mine, theirs) = match side {
        Side::Host => (&mut queues.host, &mut queues.guest),
        Side::Guest => (&mut queues.guest, &mut queues.host),
    };
    let length = 'found: {
        if let Some(length) = mine.pop(destination) {
            break 'found length;
        }
        for _ in 0..16 {
            let length = read_card(destination)?;
            ping_answer(&destination[..length], false);
            if crate::firewall::blocks(&destination[..length]) {
                continue;
            }
            match route(&destination[..length]) {
                Route::One(owner) if owner == side => break 'found length,
                Route::One(_) => theirs.push(&destination[..length]),
                Route::Both => {
                    theirs.push(&destination[..length]);
                    break 'found length;
                }
                Route::Drop => {}
            }
        }
        return None;
    };
    if side == Side::Guest {
        ping_answer(&destination[..length], true);
        note_guest_download(&destination[..length]);
    }
    RX_PACKETS.fetch_add(1, Ordering::Relaxed);
    RX_BYTES.fetch_add(length as u64, Ordering::Relaxed);
    Some(length)
}

/// How long `receive` waits for a frame.
const RECEIVE_WAIT_NS: u64 = 2_000_000_000;

/// Receive that waits (at most `RECEIVE_WAIT_NS`) for a frame.
pub fn receive(destination: &mut [u8]) -> Option<usize> {
    if PRIMARY.load(Ordering::Acquire) == E1000 && !GUEST_ACTIVE.load(Ordering::Acquire) {
        let length = {
            let _rings = RINGS.lock();
            e1000::receive(destination)?
        };
        return if crate::firewall::blocks(&destination[..length]) {
            None
        } else {
            RX_PACKETS.fetch_add(1, Ordering::Relaxed);
            RX_BYTES.fetch_add(length as u64, Ordering::Relaxed);
            Some(length)
        };
    }
    // By the clock (rule 11): a spin count lasts longer or shorter with the
    // processor and the card. Callers with their own deadline use
    // `try_receive` in their loop instead.
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(RECEIVE_WAIT_NS);
    while crate::time::monotonic_nanoseconds() < deadline {
        if let Some(length) = try_receive(destination) {
            return Some(length);
        }
        core::hint::spin_loop();
    }
    None
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn mac_address() -> Option<[u8; 6]> {
    match PRIMARY.load(Ordering::Acquire) {
        E1000 => e1000::mac_address(),
        RTL8139 => rtl8139::mac_address(),
        RTL8168 => rtl8168::mac_address(),
        // Not joined yet: the guest still needs the address it will send under.
        _ => mt7921::mac_address().filter(|mac| *mac != [0; 6]),
    }
}

static LINK_EPOCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The clock setting last handed to Linux (MAX: not yet).
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
static GUEST_CLOCK_SETS: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(u32::MAX);
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
static GUEST_NET_EPOCH: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(u32::MAX);
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
static GUEST_REPORT_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "linux-guest")]
struct Command {
    bytes: [u8; 128],
    len: usize,
}

#[cfg(feature = "linux-guest")]
impl core::fmt::Write for Command {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        if end >= self.bytes.len() {
            return Err(core::fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[cfg(feature = "linux-guest")]
fn guest_shell(arguments: core::fmt::Arguments<'_>) {
    let mut command = Command {
        bytes: [0; 128],
        len: 0,
    };
    if core::fmt::Write::write_fmt(&mut command, arguments).is_ok() {
        crate::svm::linux_command(3, [0; 4], &command.bytes[..command.len + 1]);
    }
}

#[cfg(feature = "linux-guest")]
struct Ip([u8; 4]);

#[cfg(feature = "linux-guest")]
impl core::fmt::Display for Ip {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

/// From the desktop loop. The guest shares this host's card, MAC and IPv4
/// address, so once AerOS holds a lease its agent is given the same address,
/// router and DNS server; asking the router itself fails behind extenders
/// and usually happens before Wi-Fi has joined.
pub fn sync_guest() {
    #[cfg(feature = "linux-guest")]
    {
        let now = crate::time::monotonic_nanoseconds() / 1_000_000;
        let report = GUEST_REPORT_MS.load(Ordering::Relaxed);
        if report != 0 && now >= report {
            let (rx, tx, dropped) = crate::svm::linux_net_counters();
            crate::mt7921::note(format_args!(
                "guest net rx={rx} tx={tx} tx_dropped={dropped} wifi_rx_dropped={} guest_queue_dropped={} host_queue_dropped={} udp_unanswered={}",
                crate::mt7921::rx_queue_drops(),
                QUEUE_DROPS[0].load(Ordering::Relaxed),
                QUEUE_DROPS[1].load(Ordering::Relaxed),
                UDP_UNANSWERED.load(Ordering::Relaxed)
            ));
            let [
                polls,
                fed,
                gap,
                no_buffer,
                raised,
                delivered,
                waited,
                longest,
            ] = crate::svm::linux_net_timing();
            crate::mt7921::note(format_args!(
                "guest rx polls={polls} fed={fed} longest_gap_us={gap} no_buffer={no_buffer} irq raised={raised} delivered={delivered} wait_avg_us={} wait_max_us={longest}",
                waited.checked_div(delivered).unwrap_or(0)
            ));
            let [seen, network, network_max, handed, waited, waited_max] = PING_STATS
                .each_ref()
                .map(|count| count.load(Ordering::Relaxed));
            crate::mt7921::note(format_args!(
                "guest ping answers={seen} network_avg_us={} max={network_max} handed={handed} in_aeros_avg_us={} max={waited_max}",
                network.checked_div(seen).unwrap_or(0),
                waited.checked_div(handed).unwrap_or(0)
            ));
            let [in_order, gaps, missing, older] = DOWN_STATS
                .each_ref()
                .map(|count| count.load(Ordering::Relaxed));
            crate::mt7921::note(format_args!(
                "guest tcp down in_order={in_order} gaps={gaps} gap_bytes={missing} older={older}"
            ));
            let (done, total, min, max, resent) = *HANDSHAKE_STATS.lock();
            crate::mt7921::note(format_args!(
                "guest tcp handshakes={done} avg_ms={} min_ms={} max_ms={max_ms} syn_resent={resent} egress_blocked={}",
                total.checked_div(done).unwrap_or(0) / 1000,
                if done == 0 { 0 } else { min / 1000 },
                GUEST_EGRESS_DROPPED.load(Ordering::Relaxed),
                max_ms = max / 1000,
            ));
            let tries = SYN_TRIES
                .each_ref()
                .map(|count| count.load(Ordering::Relaxed));
            crate::mt7921::note(format_args!(
                "guest tcp answered at try 1/2/3/later={tries:?} never={}",
                SYN_UNANSWERED.load(Ordering::Relaxed)
            ));
            let [alone, middle, last, first] = crate::mt7921::rx_fates();
            crate::mt7921::note(format_args!(
                "wifi rx damaged/plain/too_long/early/kept alone={alone:?} packed_first={first:?} middle={middle:?} last={last:?}"
            ));
            let (counted, resent, missing) = crate::mt7921::rx_air_stats();
            crate::mt7921::note(format_args!(
                "wifi air rx_counted={counted} rx_resent_by_ap={resent} rx_missing={missing}"
            ));
            let (waits, wait_us, timeouts, rx_data, tx_done) = crate::mt7921::traffic_stats();
            crate::mt7921::note(format_args!(
                "wifi tx_waits={waits} tx_wait_us={wait_us} tx_wait_timeouts={timeouts} rx_data={rx_data} tx_done_reports={tx_done} tx_failed={} tx_retries={} rx_too_big_dropped={}",
                crate::mt7921::tx_outcomes().0,
                crate::mt7921::tx_outcomes().1,
                crate::mt7921::tx_outcomes().2
            ));
            crate::mt7921::save_log();
            GUEST_REPORT_MS.store(
                if now < 900_000 { now + 30_000 } else { 0 },
                Ordering::Relaxed,
            );
        }
        // Linux starts with the time AerOS had at boot; a later correction
        // (from a time server) is handed on, or its secure sites fail.
        let sets = crate::rtc::clock_sets();
        if crate::svm::linux_agent_ready() && GUEST_CLOCK_SETS.swap(sets, Ordering::AcqRel) != sets
        {
            guest_shell(format_args!("date -u -s @{}", crate::rtc::unix_seconds()));
        }
        let epoch = LINK_EPOCH.load(Ordering::Acquire);
        if GUEST_NET_EPOCH.load(Ordering::Relaxed) == epoch
            || PRIMARY.load(Ordering::Acquire) == NONE
            || !crate::svm::linux_agent_ready()
        {
            return;
        }
        let Some((ip, prefix, gateway, dns)) = crate::net::lease() else {
            return;
        };
        GUEST_NET_EPOCH.store(epoch, Ordering::Relaxed);
        let dns = if dns == [0; 4] { gateway } else { dns };
        guest_shell(format_args!(
            "aeros-net {}/{prefix} {} {}",
            Ip(ip),
            Ip(gateway),
            Ip(dns)
        ));
        crate::mt7921::note(format_args!(
            "guest net {}/{prefix} via {} dns {}",
            Ip(ip),
            Ip(gateway),
            Ip(dns)
        ));
        crate::mt7921::save_log();
        GUEST_REPORT_MS.store(now + 20_000, Ordering::Relaxed);
    }
}

/// Wi-Fi joined a network: it carries the traffic unless a wired card already does.
pub fn wifi_up() {
    LINK_EPOCH.fetch_add(1, Ordering::AcqRel);
    let _ = PRIMARY.compare_exchange(NONE, WIFI, Ordering::AcqRel, Ordering::Acquire);
}

/// Wi-Fi left its network.
pub fn wifi_lost() {
    if PRIMARY
        .compare_exchange(WIFI, NONE, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        crate::net::forget();
    }
}
