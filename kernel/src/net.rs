use crate::e1000::NetworkReport;
use crate::sync::TicketLock;
use core::sync::atomic::{AtomicU64, Ordering};

const PAYLOAD: &[u8; 16] = b"AEROS-NET-VERIFY";
const DNS_QUERY: &[u8; 27] =
    b"\xa3\x11\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x09localhost\x00\x00\x01\x00\x01";
const MAX_UDP_PAYLOAD: usize = 1472;

#[derive(Clone, Copy)]
struct NetworkConfig {
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    local_ip: [u8; 4],
    gateway_ip: [u8; 4],
    mask: [u8; 4],
    dns_ip: [u8; 4],
    ready: bool,
}

impl NetworkConfig {
    const EMPTY: Self = Self {
        mac: [0; 6],
        gateway_mac: [0; 6],
        local_ip: [0; 4],
        gateway_ip: [0; 4],
        mask: [0; 4],
        dns_ip: [0; 4],
        ready: false,
    };

    /// Whether `ip` is another host on this network: inside the subnet, not
    /// the router, not this host, not the subnet's own or broadcast address.
    fn on_link(&self, ip: [u8; 4]) -> bool {
        let bits = u32::from_be_bytes(self.mask).leading_ones();
        let bits = if (8..=30).contains(&bits) { bits } else { 24 };
        let mask = u32::MAX << (32 - bits);
        let host = u32::from_be_bytes(ip);
        host & mask == u32::from_be_bytes(self.local_ip) & mask
            && ip != self.local_ip
            && ip != self.gateway_ip
            && host & !mask != 0
            && host & !mask != !mask
    }
}

#[derive(Clone, Copy)]
pub struct UdpDatagram {
    pub bytes: usize,
    pub source: crate::ip::Address,
    pub source_port: u16,
}

#[derive(Clone, Copy)]
pub struct PingReport {
    pub destination: [u8; 4],
    pub bytes: usize,
    pub elapsed_ns: u64,
    pub verified: bool,
}

#[derive(Clone, Copy)]
pub struct DnsLookup {
    pub server: [u8; 4],
    pub address: [u8; 4],
    pub answers: u16,
    pub verified: bool,
}

#[derive(Clone, Copy)]
pub struct HttpReport {
    pub connected: bool,
    pub received: bool,
    pub status: u16,
    pub bytes: usize,
}

#[cfg(feature = "boot-test")]
#[derive(Clone, Copy)]
struct TcpSegment {
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    bytes: usize,
}

static CONFIG: TicketLock<NetworkConfig> = TicketLock::new(NetworkConfig::EMPTY);
static IPV4_ID: AtomicU64 = AtomicU64::new(0x4000);

#[derive(Clone, Copy)]
pub struct InternetReport {
    pub ipv4_tx: bool,
    pub ipv4_rx: bool,
    pub header_checksum: bool,
    pub icmp_checksum: bool,
    pub echo_reply: bool,
    pub reply_bytes: usize,
    pub udp_tx: bool,
    pub udp_rx: bool,
    pub udp_checksum: bool,
    pub dns_response: bool,
    pub dns_answers: u16,
    pub dns_address: [u8; 4],
    pub dns_verified: bool,
    pub dhcp_discover: bool,
    pub dhcp_request: bool,
    pub dhcp_ack: bool,
    pub local_ip: [u8; 4],
    pub gateway_ip: [u8; 4],
    pub dns_ip: [u8; 4],
    pub lease_seconds: u32,
    pub dhcp_verified: bool,
    pub verified: bool,
}

#[derive(Clone, Copy)]
struct DhcpLease {
    discover: bool,
    request: bool,
    ack: bool,
    address: [u8; 4],
    gateway: [u8; 4],
    mask: [u8; 4],
    dns: [u8; 4],
    lease_seconds: u32,
    verified: bool,
}

impl DhcpLease {
    const EMPTY: Self = Self {
        discover: false,
        request: false,
        ack: false,
        address: [0; 4],
        gateway: [0; 4],
        mask: [0; 4],
        dns: [0; 4],
        lease_seconds: 0,
        verified: false,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct DhcpReply {
    kind: u8,
    address: [u8; 4],
    gateway: [u8; 4],
    mask: [u8; 4],
    dns: [u8; 4],
    server: [u8; 4],
    lease_seconds: u32,
}

pub fn self_test(link: &NetworkReport) -> InternetReport {
    let lease = dhcp_test(link.mac);
    *CONFIG.lock() = NetworkConfig {
        mac: link.mac,
        gateway_mac: link.gateway_mac,
        local_ip: lease.address,
        gateway_ip: lease.gateway,
        mask: lease.mask,
        dns_ip: lease.dns,
        ready: link.verified && lease.verified,
    };
    let local_ip = lease.address;
    let gateway_ip = lease.gateway;
    let mut packet = [0u8; 58];
    packet[..6].copy_from_slice(&link.gateway_mac);
    packet[6..12].copy_from_slice(&link.mac);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&(44u16).to_be_bytes());
    packet[18..20].copy_from_slice(&0xa3e0u16.to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 1;
    packet[26..30].copy_from_slice(&local_ip);
    packet[30..34].copy_from_slice(&gateway_ip);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    packet[34] = 8;
    packet[35] = 0;
    packet[38..40].copy_from_slice(&0x71d9u16.to_be_bytes());
    packet[40..42].copy_from_slice(&1u16.to_be_bytes());
    packet[42..].copy_from_slice(PAYLOAD);
    let icmp_checksum = checksum(&packet[34..]);
    packet[36..38].copy_from_slice(&icmp_checksum.to_be_bytes());
    let ipv4_tx = crate::nic::transmit(&packet);
    let mut ipv4_rx = false;
    let mut header_checksum = false;
    let mut icmp_valid = false;
    let mut echo_reply = false;
    let mut reply_bytes = 0;
    let mut received = [0u8; 2048];
    if ipv4_tx {
        for _ in 0..8 {
            let Some(length) = crate::nic::receive(&mut received) else {
                break;
            };
            reply_bytes = length;
            if length < 42
                || received[..6] != link.mac
                || received[6..12] != link.gateway_mac
                || received[12..14] != [0x08, 0x00]
                || received[14] >> 4 != 4
            {
                continue;
            }
            let header_bytes = (received[14] as usize & 0x0f) * 4;
            let total_bytes = u16::from_be_bytes([received[16], received[17]]) as usize;
            if header_bytes < 20
                || total_bytes < header_bytes + 8
                || 14 + total_bytes > length
                || received[23] != 1
                || received[26..30] != gateway_ip
                || received[30..34] != local_ip
                || u16::from_be_bytes([received[20], received[21]]) & 0x1fff != 0
            {
                continue;
            }
            ipv4_rx = true;
            header_checksum = checksum(&received[14..14 + header_bytes]) == 0;
            let icmp = &received[14 + header_bytes..14 + total_bytes];
            icmp_valid = checksum(icmp) == 0;
            echo_reply = icmp[0] == 0
                && icmp[1] == 0
                && icmp[4..6] == 0x71d9u16.to_be_bytes()
                && icmp[6..8] == 1u16.to_be_bytes()
                && icmp.get(8..) == Some(PAYLOAD.as_slice());
            if echo_reply {
                break;
            }
        }
    }
    // Without a lease no answer can come, and waiting for it holds the start.
    let dns = if lease.verified {
        dns_test()
    } else {
        DnsReport::default()
    };
    InternetReport {
        ipv4_tx,
        ipv4_rx,
        header_checksum,
        icmp_checksum: icmp_valid,
        echo_reply,
        reply_bytes,
        udp_tx: dns.udp_tx,
        udp_rx: dns.udp_rx,
        udp_checksum: dns.udp_checksum,
        dns_response: dns.response,
        dns_answers: dns.answers,
        dns_address: dns.address,
        dns_verified: dns.verified,
        dhcp_discover: lease.discover,
        dhcp_request: lease.request,
        dhcp_ack: lease.ack,
        local_ip,
        gateway_ip,
        dns_ip: lease.dns,
        lease_seconds: lease.lease_seconds,
        dhcp_verified: lease.verified,
        verified: lease.verified
            && ipv4_tx
            && ipv4_rx
            && header_checksum
            && icmp_valid
            && echo_reply,
    }
}

fn dhcp_test(mac: [u8; 6]) -> DhcpLease {
    // A fresh transaction id for every exchange (rule 19), so a reply
    // written for an earlier one isn't taken.
    let transaction = crate::random::next_u64() as u32;
    let mut message = [0u8; 300];
    build_dhcp_message(&mut message, mac, transaction, 1, [0; 4], [0; 4]);
    let discover_sent = send_dhcp(&message, transaction as u16);
    let Some(offer) = discover_sent
        .then(|| receive_dhcp(mac, transaction, 2, None))
        .flatten()
    else {
        return DhcpLease::EMPTY;
    };
    build_dhcp_message(
        &mut message,
        mac,
        transaction,
        3,
        offer.address,
        offer.server,
    );
    let request_sent = send_dhcp(&message, transaction as u16 ^ 0x5a5a);
    let Some(ack) = request_sent
        .then(|| receive_dhcp(mac, transaction, 5, Some(offer.server)))
        .flatten()
    else {
        return DhcpLease {
            discover: true,
            request: request_sent,
            ..DhcpLease::EMPTY
        };
    };
    let address = if ack.address == [0; 4] {
        offer.address
    } else {
        ack.address
    };
    let gateway = if ack.gateway == [0; 4] {
        offer.gateway
    } else {
        ack.gateway
    };
    let dns = if ack.dns == [0; 4] {
        offer.dns
    } else {
        ack.dns
    };
    let mask = if ack.mask == [0; 4] {
        offer.mask
    } else {
        ack.mask
    };
    let lease_seconds = ack.lease_seconds.max(offer.lease_seconds);
    let verified = ack.kind == 5
        && address == offer.address
        && valid_unicast(address)
        && valid_unicast(gateway)
        && valid_unicast(dns)
        && lease_seconds != 0;
    DhcpLease {
        discover: true,
        request: request_sent,
        ack: true,
        address,
        gateway,
        mask,
        dns,
        lease_seconds,
        verified,
    }
}

fn build_dhcp_message(
    message: &mut [u8; 300],
    mac: [u8; 6],
    transaction: u32,
    kind: u8,
    requested: [u8; 4],
    server: [u8; 4],
) {
    message.fill(0);
    message[0] = 1;
    message[1] = 1;
    message[2] = 6;
    message[4..8].copy_from_slice(&transaction.to_be_bytes());
    message[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
    message[28..34].copy_from_slice(&mac);
    message[236..240].copy_from_slice(&[99, 130, 83, 99]);
    let mut cursor = 240;
    push_dhcp_option(message, &mut cursor, 53, &[kind]);
    let mut client = [0u8; 7];
    client[0] = 1;
    client[1..].copy_from_slice(&mac);
    push_dhcp_option(message, &mut cursor, 61, &client);
    if kind == 3 {
        push_dhcp_option(message, &mut cursor, 50, &requested);
        push_dhcp_option(message, &mut cursor, 54, &server);
    }
    push_dhcp_option(message, &mut cursor, 55, &[1, 3, 6, 51, 54]);
    push_dhcp_option(message, &mut cursor, 57, &576u16.to_be_bytes());
    message[cursor] = 255;
}

fn push_dhcp_option(message: &mut [u8; 300], cursor: &mut usize, kind: u8, value: &[u8]) {
    if *cursor + value.len() + 3 > message.len() {
        return;
    }
    message[*cursor] = kind;
    message[*cursor + 1] = value.len() as u8;
    message[*cursor + 2..*cursor + 2 + value.len()].copy_from_slice(value);
    *cursor += value.len() + 2;
}

fn send_dhcp(message: &[u8; 300], identity: u16) -> bool {
    let mut packet = [0u8; 342];
    packet[..6].fill(0xff);
    packet[6..12].copy_from_slice(&message[28..34]);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&328u16.to_be_bytes());
    packet[18..20].copy_from_slice(&identity.to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 17;
    packet[30..34].fill(0xff);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    packet[34..36].copy_from_slice(&68u16.to_be_bytes());
    packet[36..38].copy_from_slice(&67u16.to_be_bytes());
    packet[38..40].copy_from_slice(&308u16.to_be_bytes());
    packet[42..].copy_from_slice(message);
    let computed = udp_checksum([0; 4], [255; 4], &packet[34..]);
    packet[40..42].copy_from_slice(&if computed == 0 { u16::MAX } else { computed }.to_be_bytes());
    crate::nic::transmit(&packet)
}

/// How long to wait for the server's answer. Waiting by time, not by frames:
/// a busy network (ARP, mDNS, IPv6) can bring a dozen others first.
const DHCP_WAIT_NS: u64 = 3_000_000_000;

/// The next reply of `expected_kind` for `transaction`; with `server`, only
/// one from that server (the ACK must come from the server that offered).
fn receive_dhcp(
    mac: [u8; 6],
    transaction: u32,
    expected_kind: u8,
    server: Option<[u8; 4]>,
) -> Option<DhcpReply> {
    let mut packet = [0u8; 2048];
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(DHCP_WAIT_NS);
    while crate::time::monotonic_nanoseconds() < deadline {
        let Some(length) = crate::nic::try_receive(&mut packet) else {
            continue;
        };
        if length < 282
            || packet[..6] != mac && packet[..6] != [0xff; 6]
            || packet[12..14] != [0x08, 0x00]
            || packet[14] >> 4 != 4
        {
            continue;
        }
        let header_bytes = (packet[14] as usize & 0x0f) * 4;
        let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
        if header_bytes < 20
            || total_bytes < header_bytes + 248
            || 14 + total_bytes > length
            || packet[23] != 17
            || checksum(&packet[14..14 + header_bytes]) != 0
        {
            continue;
        }
        let udp = 14 + header_bytes;
        let udp_length = u16::from_be_bytes([packet[udp + 4], packet[udp + 5]]) as usize;
        if udp_length < 248
            || udp + udp_length > 14 + total_bytes
            || packet[udp..udp + 2] != 67u16.to_be_bytes()
            || packet[udp + 2..udp + 4] != 68u16.to_be_bytes()
        {
            continue;
        }
        let observed = u16::from_be_bytes([packet[udp + 6], packet[udp + 7]]);
        let source = [packet[26], packet[27], packet[28], packet[29]];
        let destination = [packet[30], packet[31], packet[32], packet[33]];
        if observed != 0 && udp_checksum(source, destination, &packet[udp..udp + udp_length]) != 0 {
            continue;
        }
        let message = &packet[udp + 8..udp + udp_length];
        if message.len() < 240
            || message[0] != 2
            || message[4..8] != transaction.to_be_bytes()
            || message[28..34] != mac
            || message[236..240] != [99, 130, 83, 99]
        {
            continue;
        }
        // One malformed packet is skipped; the real answer may follow.
        if let Some(reply) = parse_dhcp_options(message)
            && reply.kind == expected_kind
            && server.is_none_or(|server| from_server(&reply, server))
        {
            return Some(reply);
        }
    }
    None
}

/// Whether `reply` comes from `server` (an offer without a server id can't
/// be held to one).
fn from_server(reply: &DhcpReply, server: [u8; 4]) -> bool {
    server == [0; 4] || reply.server == server
}

/// An ACK from a second server on the network (handing out its own router
/// and DNS) is not taken for the one requested.
#[cfg(feature = "boot-test")]
pub fn dhcp_server_self_test() -> bool {
    let reply = |server: [u8; 4]| DhcpReply {
        kind: 5,
        address: [10, 0, 2, 15],
        gateway: [10, 0, 2, 66],
        mask: [255, 255, 255, 0],
        dns: [10, 0, 2, 66],
        server,
        lease_seconds: 3600,
    };
    from_server(&reply([10, 0, 2, 2]), [10, 0, 2, 2])
        && !from_server(&reply([10, 0, 2, 66]), [10, 0, 2, 2])
        && !from_server(&reply([0; 4]), [10, 0, 2, 2])
        && from_server(&reply([10, 0, 2, 66]), [0; 4])
}

pub(crate) fn parse_dhcp_options(message: &[u8]) -> Option<DhcpReply> {
    let mut reply = DhcpReply {
        kind: 0,
        address: message.get(16..20)?.try_into().ok()?,
        gateway: [0; 4],
        mask: [0; 4],
        dns: [0; 4],
        server: [0; 4],
        lease_seconds: 0,
    };
    let mut cursor = 240;
    while cursor < message.len() {
        let option = message[cursor];
        cursor += 1;
        if option == 255 {
            break;
        }
        if option == 0 {
            continue;
        }
        let size = *message.get(cursor)? as usize;
        cursor += 1;
        let end = cursor.checked_add(size)?;
        let value = message.get(cursor..end)?;
        match option {
            1 if size == 4 => reply.mask.copy_from_slice(value),
            3 if size >= 4 => reply.gateway.copy_from_slice(&value[..4]),
            6 if size >= 4 => reply.dns.copy_from_slice(&value[..4]),
            51 if size == 4 => {
                reply.lease_seconds = u32::from_be_bytes(value.try_into().ok()?);
            }
            53 if size == 1 => reply.kind = value[0],
            54 if size == 4 => reply.server.copy_from_slice(value),
            _ => {}
        }
        cursor = end;
    }
    Some(reply)
}

/// When the current lease was taken and how long it lasts (0: none known).
static LEASE_AT_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static LEASE_SECONDS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static RENEW_AFTER_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn note_lease(seconds: u32) {
    use core::sync::atomic::Ordering::Relaxed;
    LEASE_AT_NS.store(crate::time::monotonic_nanoseconds(), Relaxed);
    LEASE_SECONDS.store(u64::from(seconds), Relaxed);
    RENEW_AFTER_NS.store(0, Relaxed);
}

/// Called from the desktop loop: the address is renewed halfway through its
/// lease (as DHCP clients do), so the router doesn't hand it to another
/// device while AerOS still uses it. A failed renewal is tried again a
/// minute later.
pub fn tick(now_ns: u64) {
    use core::sync::atomic::Ordering::Relaxed;
    let seconds = LEASE_SECONDS.load(Relaxed);
    if seconds == 0 || !is_ready() {
        return;
    }
    let half = LEASE_AT_NS
        .load(Relaxed)
        .saturating_add(seconds * 500_000_000);
    if now_ns < half || now_ns < RENEW_AFTER_NS.load(Relaxed) {
        return;
    }
    let mac = CONFIG.lock().mac;
    if !configure_dhcp(mac) {
        RENEW_AFTER_NS.store(now_ns + 60_000_000_000, Relaxed);
    }
}

fn valid_unicast(address: [u8; 4]) -> bool {
    address != [0; 4] && address != [255; 4] && address[0] < 224
}

/// Whether the interface is configured (link up, address leased).
pub fn is_ready() -> bool {
    CONFIG.lock().ready
}

/// Leases an address over a link that came up after boot (Wi-Fi) and finds
/// the router's MAC.
pub fn configure_dhcp(mac: [u8; 6]) -> bool {
    let previous = *CONFIG.lock();
    for _ in 0..3 {
        let lease = dhcp_test(mac);
        if !lease.verified {
            continue;
        }
        // A renewal on the same link with the same router keeps the router's
        // card address from the first join: asking again would let anyone
        // on the network answer first and become the router.
        let pinned =
            (previous.ready && previous.mac == mac && previous.gateway_ip == lease.gateway)
                .then_some(previous.gateway_mac);
        let Some(gateway_mac) = pinned.or_else(|| resolve_mac(mac, lease.address, lease.gateway))
        else {
            continue;
        };
        *CONFIG.lock() = NetworkConfig {
            mac,
            gateway_mac,
            local_ip: lease.address,
            gateway_ip: lease.gateway,
            mask: lease.mask,
            dns_ip: lease.dns,
            ready: true,
        };
        note_lease(lease.lease_seconds);
        return true;
    }
    false
}

/// A renewal keeps the router's card address it already had (a stand-in
/// value is put in first; the real one is restored after).
#[cfg(feature = "boot-test")]
pub fn renewal_keeps_router_self_test() -> bool {
    let real = *CONFIG.lock();
    if !real.ready {
        return false;
    }
    let stand_in = [0x02, 0x52, 0x45, 0x4e, 0x45, 0x57];
    CONFIG.lock().gateway_mac = stand_in;
    let renewed = configure_dhcp(real.mac);
    let kept = CONFIG.lock().gateway_mac == stand_in;
    let mut config = CONFIG.lock();
    config.gateway_mac = real.gateway_mac;
    renewed && kept
}

/// The link went away.
pub fn forget() {
    CONFIG.lock().ready = false;
}

fn resolve_mac(mac: [u8; 6], local: [u8; 4], target: [u8; 4]) -> Option<[u8; 6]> {
    let mut request = [0u8; 42];
    request[..6].fill(0xff);
    request[6..12].copy_from_slice(&mac);
    request[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    request[14..22].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
    request[22..28].copy_from_slice(&mac);
    request[28..32].copy_from_slice(&local);
    request[38..42].copy_from_slice(&target);
    let mut reply = [0u8; 2048];
    for _ in 0..4 {
        if !crate::nic::transmit(&request) {
            continue;
        }
        let start = crate::time::monotonic_nanoseconds();
        while crate::time::monotonic_nanoseconds().saturating_sub(start) < 700_000_000 {
            if let Some(length) = crate::nic::try_receive(&mut reply)
                && length >= 42
                && reply[12..14] == [0x08, 0x06]
                && reply[20..22] == [0, 2]
                && reply[28..32] == target
            {
                let mut found = [0u8; 6];
                found.copy_from_slice(&reply[22..28]);
                return Some(found);
            }
        }
    }
    None
}

pub fn send_udp(
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    if payload.len() > MAX_UDP_PAYLOAD || source_port == 0 || destination_port == 0 {
        return false;
    }
    crate::udp::ensure_kernel_binding(source_port);
    crate::tcpnet::activate();
    if crate::tcpnet::is_local(crate::ip::v4(destination)) {
        let _ = crate::udp::deliver(
            destination_port,
            crate::ip::v4(destination),
            source_port,
            payload,
        );
        return true;
    }
    let config = *CONFIG.lock();
    if !config.ready {
        return false;
    }
    let packet_bytes = 42 + payload.len();
    let mut packet = [0u8; 1514];
    packet[..6].copy_from_slice(&config.gateway_mac);
    packet[6..12].copy_from_slice(&config.mac);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&((28 + payload.len()) as u16).to_be_bytes());
    let identity = IPV4_ID.fetch_add(1, Ordering::Relaxed) as u16;
    packet[18..20].copy_from_slice(&identity.to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 17;
    packet[26..30].copy_from_slice(&config.local_ip);
    packet[30..34].copy_from_slice(&destination);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    packet[34..36].copy_from_slice(&source_port.to_be_bytes());
    packet[36..38].copy_from_slice(&destination_port.to_be_bytes());
    packet[38..40].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    packet[42..packet_bytes].copy_from_slice(payload);
    let computed = udp_checksum(config.local_ip, destination, &packet[34..packet_bytes]);
    packet[40..42].copy_from_slice(&if computed == 0 { u16::MAX } else { computed }.to_be_bytes());
    crate::nic::transmit(&packet[..packet_bytes])
}

/// Sends an ICMP echo request for a ping socket: `message` is the ICMP
/// message the program wrote (type 8, code 0); its identifier becomes the
/// socket's and the checksum is computed here. An echo to this machine is
/// answered at once.
pub fn send_echo(destination: [u8; 4], identity: u16, message: &[u8]) -> bool {
    if message.len() < 8 || message.len() > MAX_UDP_PAYLOAD || message[0] != 8 || message[1] != 0 {
        return false;
    }
    let mut icmp = [0u8; MAX_UDP_PAYLOAD + 8];
    let length = message.len();
    icmp[..length].copy_from_slice(message);
    icmp[2..4].fill(0);
    icmp[4..6].copy_from_slice(&identity.to_be_bytes());
    let sum = checksum(&icmp[..length]);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    crate::tcpnet::activate();
    if crate::tcpnet::is_local(crate::ip::v4(destination)) {
        icmp[0] = 0;
        icmp[2..4].fill(0);
        let sum = checksum(&icmp[..length]);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        return crate::udp::deliver_echo(identity, crate::ip::v4(destination), &icmp[..length]);
    }
    let config = *CONFIG.lock();
    if !config.ready {
        return false;
    }
    let packet_bytes = 34 + length;
    let mut packet = [0u8; 1514];
    packet[..6].copy_from_slice(&config.gateway_mac);
    packet[6..12].copy_from_slice(&config.mac);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&((20 + length) as u16).to_be_bytes());
    let id = IPV4_ID.fetch_add(1, Ordering::Relaxed) as u16;
    packet[18..20].copy_from_slice(&id.to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 1;
    packet[26..30].copy_from_slice(&config.local_ip);
    packet[30..34].copy_from_slice(&destination);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    packet[34..packet_bytes].copy_from_slice(&icmp[..length]);
    crate::nic::transmit(&packet[..packet_bytes])
}

/// An unfragmented IPv4 ICMP echo reply to this host with valid checksums:
/// the sender, the echo identifier and where the ICMP message is in `packet`.
pub fn parse_echo_reply(packet: &[u8]) -> Option<(crate::ip::Address, u16, usize, usize)> {
    let config = *CONFIG.lock();
    if packet.len() < 42
        || packet[..6] != config.mac
        || packet[12..14] != [0x08, 0x00]
        || packet[14] >> 4 != 4
        || packet[23] != 1
        || packet[30..34] != config.local_ip
    {
        return None;
    }
    let header_bytes = (packet[14] as usize & 0x0f) * 4;
    let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
    if header_bytes < 20
        || total_bytes < header_bytes + 8
        || 14 + total_bytes > packet.len()
        || u16::from_be_bytes([packet[20], packet[21]]) & 0x3fff != 0
        || checksum(&packet[14..14 + header_bytes]) != 0
    {
        return None;
    }
    let start = 14 + header_bytes;
    let icmp = &packet[start..14 + total_bytes];
    if icmp[0] != 0 || icmp[1] != 0 || checksum(icmp) != 0 {
        return None;
    }
    let remote: [u8; 4] = packet[26..30].try_into().ok()?;
    let identity = u16::from_be_bytes([icmp[4], icmp[5]]);
    Some((crate::ip::v4(remote), identity, start, icmp.len()))
}

/// A ping socket's echo to this machine and to the gateway comes back
/// through the socket layer: (loopback, gateway).
#[cfg(feature = "boot-test")]
pub fn echo_socket_self_test(gateway: [u8; 4]) -> (bool, bool) {
    let Ok(slot) = crate::udp::bind_echo() else {
        return (false, false);
    };
    let identity = crate::udp::port_of(slot).unwrap_or(0);
    let mut request = [0u8; 16];
    request[0] = 8;
    request[6..8].copy_from_slice(&1u16.to_be_bytes());
    request[8..16].copy_from_slice(b"AEROSPNG");
    let mut reply = [0u8; 64];
    let local = CONFIG.lock().local_ip;
    let echoed = |reply: &[u8], length: usize, sequence: u16| {
        length == 16
            && reply[0] == 0
            && reply[4..6] == identity.to_be_bytes()
            && reply[6..8] == sequence.to_be_bytes()
            && reply[8..16] == *b"AEROSPNG"
    };
    let loopback = send_echo(local, identity, &request)
        && crate::udp::take(slot, None, &mut reply)
            .is_some_and(|received| echoed(&reply, received.length, 1));
    request[6..8].copy_from_slice(&2u16.to_be_bytes());
    let mut gateway_ok = false;
    if send_echo(gateway, identity, &request) {
        let deadline = crate::time::monotonic_nanoseconds().saturating_add(1_000_000_000);
        while crate::time::monotonic_nanoseconds() < deadline {
            crate::tcpnet::poll();
            if let Some(received) = crate::udp::take(slot, None, &mut reply) {
                gateway_ok = echoed(&reply, received.length, 2);
                break;
            }
            core::hint::spin_loop();
        }
    }
    crate::udp::release(slot);
    (loopback, gateway_ok)
}

pub fn receive_udp(
    source: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &mut [u8],
) -> Option<UdpDatagram> {
    crate::udp::slot_of_port(destination_port)?;
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(500_000_000);
    loop {
        if let Some(bytes) = try_receive_udp(source, source_port, destination_port, payload) {
            return Some(UdpDatagram {
                bytes,
                source: crate::ip::v4(source),
                source_port,
            });
        }
        if crate::time::monotonic_nanoseconds() >= deadline {
            return None;
        }
        core::hint::spin_loop();
    }
}

/// One datagram from `source:source_port` to `destination_port` if one has
/// come, without waiting; its length.
pub fn try_receive_udp(
    source: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &mut [u8],
) -> Option<usize> {
    if payload.len() > MAX_UDP_PAYLOAD || source_port == 0 || destination_port == 0 {
        return None;
    }
    if !is_ready() && !crate::tcpnet::is_local(crate::ip::v4(source)) {
        return None;
    }
    let slot = crate::udp::slot_of_port(destination_port)?;
    crate::tcpnet::poll();
    crate::udp::take(slot, Some((crate::ip::v4(source), source_port)), payload)
        .map(|received| received.length)
}

/// A datagram to any address: IPv4 through `send_udp`, IPv6 through the
/// IPv6 layer (or straight back in for this machine's own addresses).
pub fn send_datagram(
    destination: &crate::ip::Address,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    if let Some(v4) = crate::ip::as_v4(destination) {
        return send_udp(v4, source_port, destination_port, payload);
    }
    if payload.len() > 1440 || source_port == 0 || destination_port == 0 {
        return false;
    }
    crate::udp::ensure_kernel_binding(source_port);
    crate::tcpnet::activate();
    if crate::tcpnet::is_local(*destination) {
        let _ = crate::udp::deliver(destination_port, *destination, source_port, payload);
        return true;
    }
    crate::ipv6::send_udp(destination, source_port, destination_port, payload)
}

pub struct ParsedUdp {
    pub remote: crate::ip::Address,
    pub remote_port: u16,
    pub local_port: u16,
    pub payload_start: usize,
    pub payload_len: usize,
}

/// Validates an Ethernet frame as an unfragmented IPv4/UDP datagram addressed
/// to this host, checksums included (a zero UDP checksum means none).
pub fn parse_udp(packet: &[u8]) -> Option<ParsedUdp> {
    let config = *CONFIG.lock();
    let length = packet.len();
    if length < 42
        || packet[..6] != config.mac
        || packet[12..14] != [0x08, 0x00]
        || packet[14] >> 4 != 4
        || packet[23] != 17
        || packet[30..34] != config.local_ip
    {
        return None;
    }
    let header_bytes = (packet[14] as usize & 0x0f) * 4;
    let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
    if header_bytes < 20
        || total_bytes < header_bytes + 8
        || 14 + total_bytes > length
        || u16::from_be_bytes([packet[20], packet[21]]) & 0x3fff != 0
        || checksum(&packet[14..14 + header_bytes]) != 0
    {
        return None;
    }
    let remote: [u8; 4] = packet[26..30].try_into().ok()?;
    let udp_start = 14 + header_bytes;
    let udp_length = u16::from_be_bytes([packet[udp_start + 4], packet[udp_start + 5]]) as usize;
    if udp_length < 8 || udp_start + udp_length > 14 + total_bytes {
        return None;
    }
    let observed = u16::from_be_bytes([packet[udp_start + 6], packet[udp_start + 7]]);
    if observed != 0
        && udp_checksum(
            remote,
            config.local_ip,
            &packet[udp_start..udp_start + udp_length],
        ) != 0
    {
        return None;
    }
    Some(ParsedUdp {
        remote: crate::ip::v4(remote),
        remote_port: u16::from_be_bytes([packet[udp_start], packet[udp_start + 1]]),
        local_port: u16::from_be_bytes([packet[udp_start + 2], packet[udp_start + 3]]),
        payload_start: udp_start + 8,
        payload_len: udp_length - 8,
    })
}

#[derive(Default)]
struct DnsReport {
    udp_tx: bool,
    udp_rx: bool,
    udp_checksum: bool,
    response: bool,
    answers: u16,
    address: [u8; 4],
    verified: bool,
}

fn dns_test() -> DnsReport {
    let config = *CONFIG.lock();
    let udp_tx = send_udp(config.dns_ip, 49152, 53, DNS_QUERY);
    let mut received = [0u8; MAX_UDP_PAYLOAD];
    let datagram = udp_tx
        .then(|| receive_udp(config.dns_ip, 53, 49152, &mut received))
        .flatten();
    let udp_rx = datagram.is_some();
    let checksum_valid = udp_rx;
    let parsed = datagram
        .map(|datagram| parse_dns(&received[..datagram.bytes], 0xa311, &DNS_QUERY[12..]))
        .unwrap_or((false, 0, [0; 4]));
    DnsReport {
        udp_tx,
        udp_rx,
        udp_checksum: checksum_valid,
        response: parsed.0,
        answers: parsed.1,
        address: parsed.2,
        verified: udp_tx && udp_rx && checksum_valid && parsed.0 && parsed.1 != 0,
    }
}

/// How long `ping` waits for its reply.
const PING_WAIT_NS: u64 = 2_000_000_000;

pub fn ping(destination: [u8; 4]) -> PingReport {
    let config = *CONFIG.lock();
    if !config.ready || !valid_unicast(destination) {
        return PingReport {
            destination,
            bytes: 0,
            elapsed_ns: 0,
            verified: false,
        };
    }
    let sequence = IPV4_ID.fetch_add(1, Ordering::Relaxed) as u16;
    let identity = 0xaea0u16;
    let mut packet = [0u8; 58];
    packet[..6].copy_from_slice(&config.gateway_mac);
    packet[6..12].copy_from_slice(&config.mac);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&44u16.to_be_bytes());
    packet[18..20].copy_from_slice(&sequence.to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 1;
    packet[26..30].copy_from_slice(&config.local_ip);
    packet[30..34].copy_from_slice(&destination);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    packet[34] = 8;
    packet[38..40].copy_from_slice(&identity.to_be_bytes());
    packet[40..42].copy_from_slice(&sequence.to_be_bytes());
    packet[42..].copy_from_slice(PAYLOAD);
    let icmp_checksum = checksum(&packet[34..]);
    packet[36..38].copy_from_slice(&icmp_checksum.to_be_bytes());
    let start = crate::time::monotonic_nanoseconds();
    if !crate::nic::transmit(&packet) {
        return PingReport {
            destination,
            bytes: 0,
            elapsed_ns: 0,
            verified: false,
        };
    }
    let mut received = [0u8; 2048];
    // Waits by time (rule 11): other traffic queued ahead of the reply is
    // skipped, however much of it there is.
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < PING_WAIT_NS {
        let Some(length) = crate::nic::try_receive(&mut received) else {
            core::hint::spin_loop();
            continue;
        };
        if length < 42 || received[12..14] != [0x08, 0x00] || received[14] >> 4 != 4 {
            continue;
        }
        let header_bytes = (received[14] as usize & 0x0f) * 4;
        let total_bytes = u16::from_be_bytes([received[16], received[17]]) as usize;
        if header_bytes < 20
            || total_bytes < header_bytes + 8
            || 14 + total_bytes > length
            || received[23] != 1
            || received[26..30] != destination
            || received[30..34] != config.local_ip
            || checksum(&received[14..14 + header_bytes]) != 0
        {
            continue;
        }
        let icmp = &received[14 + header_bytes..14 + total_bytes];
        if checksum(icmp) == 0
            && icmp[0] == 0
            && icmp[4..6] == identity.to_be_bytes()
            && icmp[6..8] == sequence.to_be_bytes()
            && icmp.get(8..) == Some(PAYLOAD.as_slice())
        {
            return PingReport {
                destination,
                bytes: icmp.len().saturating_sub(8),
                elapsed_ns: crate::time::monotonic_nanoseconds().saturating_sub(start),
                verified: true,
            };
        }
    }
    PingReport {
        destination,
        bytes: 0,
        elapsed_ns: crate::time::monotonic_nanoseconds().saturating_sub(start),
        verified: false,
    }
}

/// A random query id and source port, so an off-path sender has to guess
/// both to slip in a forged answer.
fn dns_identity() -> (u16, u16) {
    let random = crate::random::next_u64();
    (random as u16, 49_152 + ((random >> 16) % 16_000) as u16)
}

/// The first AAAA record for `name`, asked of the DHCP-supplied DNS server
/// over IPv4. Asked again when no answer comes: a datagram may get lost.
pub fn resolve6(name: &str) -> Option<crate::ip::Address> {
    (0..3).find_map(|_| ask6(name))?
}

/// One question for `resolve6`. `Some(None)`: the server knows no address.
fn ask6(name: &str) -> Option<Option<crate::ip::Address>> {
    let config = *CONFIG.lock();
    if !config.ready {
        return None;
    }
    let (transaction, source_port) = dns_identity();
    let mut query = [0u8; 272];
    query[..2].copy_from_slice(&transaction.to_be_bytes());
    query[2..4].copy_from_slice(&0x0100u16.to_be_bytes());
    query[4..6].copy_from_slice(&1u16.to_be_bytes());
    let mut cursor = encode_dns_name(name, &mut query, 12)?;
    if cursor + 4 > query.len() {
        return None;
    }
    query[cursor..cursor + 2].copy_from_slice(&28u16.to_be_bytes());
    query[cursor + 2..cursor + 4].copy_from_slice(&1u16.to_be_bytes());
    cursor += 4;
    if !send_udp(config.dns_ip, source_port, 53, &query[..cursor]) {
        return None;
    }
    let mut response = [0u8; MAX_UDP_PAYLOAD];
    let datagram = receive_udp(config.dns_ip, 53, source_port, &mut response)?;
    let mut found = [0u8; 16];
    let (ok, answers) = parse_dns_records(
        &response[..datagram.bytes],
        transaction,
        &query[12..cursor],
        28,
        &mut found,
    );
    ok.then(|| (answers != 0 && found != [0; 16]).then_some(found))
}

pub fn resolve(name: &str) -> DnsLookup {
    let mut lookup = DnsLookup {
        server: CONFIG.lock().dns_ip,
        address: [0; 4],
        answers: 0,
        verified: false,
    };
    let Some(pending) = resolve_start(name) else {
        return lookup;
    };
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(500_000_000);
    loop {
        if let Some((answers, address)) = resolve_poll(&pending) {
            lookup.address = address;
            lookup.answers = answers;
            lookup.verified = answers != 0 && address != [0; 4];
            return lookup;
        }
        if crate::time::monotonic_nanoseconds() >= deadline {
            return lookup;
        }
        core::hint::spin_loop();
    }
}

/// A DNS question that was sent and is waiting for its answer.
pub struct DnsPending {
    server: [u8; 4],
    transaction: u16,
    port: u16,
    query: [u8; 272],
    length: usize,
}

/// Sends an A query for `name` without waiting for the answer.
pub fn resolve_start(name: &str) -> Option<DnsPending> {
    let config = *CONFIG.lock();
    if !config.ready {
        return None;
    }
    let (transaction, source_port) = dns_identity();
    let mut query = [0u8; 272];
    query[..2].copy_from_slice(&transaction.to_be_bytes());
    query[2..4].copy_from_slice(&0x0100u16.to_be_bytes());
    query[4..6].copy_from_slice(&1u16.to_be_bytes());
    let mut cursor = encode_dns_name(name, &mut query, 12)?;
    if cursor + 4 > query.len() {
        return None;
    }
    query[cursor..cursor + 2].copy_from_slice(&1u16.to_be_bytes());
    query[cursor + 2..cursor + 4].copy_from_slice(&1u16.to_be_bytes());
    cursor += 4;
    if !send_udp(config.dns_ip, source_port, 53, &query[..cursor]) {
        return None;
    }
    Some(DnsPending {
        server: config.dns_ip,
        transaction,
        port: source_port,
        query,
        length: cursor,
    })
}

/// The answer to `pending` once a well-formed one has come: its record count
/// and address. Malformed or mismatched replies are skipped.
pub fn resolve_poll(pending: &DnsPending) -> Option<(u16, [u8; 4])> {
    let mut response = [0u8; MAX_UDP_PAYLOAD];
    let question = pending.query.get(12..pending.length)?;
    while let Some(bytes) = try_receive_udp(pending.server, 53, pending.port, &mut response) {
        let (ok, answers, address) =
            parse_dns(response.get(..bytes)?, pending.transaction, question);
        if ok {
            return Some((answers, address));
        }
    }
    None
}

const HTTP_CONNECT_NS: u64 = 10_000_000_000;
const HTTP_IDLE_NS: u64 = 5_000_000_000;

pub fn http_get(address: [u8; 4], host: &str, path: &str, output: &mut [u8]) -> HttpReport {
    http_get_port(crate::ip::v4(address), 80, host, path, output)
}

/// A plain HTTP/1.1 GET over the TCP engine: waits for the connection, sends
/// the request and collects the response until the server closes, the buffer
/// is full or nothing arrives for five seconds.
pub fn http_get_port(
    address: crate::ip::Address,
    port: u16,
    host: &str,
    path: &str,
    output: &mut [u8],
) -> HttpReport {
    use crate::tcp::{EAGAIN, State};
    use crate::tcpnet;

    let mut report = HttpReport {
        connected: false,
        received: false,
        status: 0,
        bytes: 0,
    };
    let usable = match crate::ip::as_v4(&address) {
        Some(v4) => valid_unicast(v4),
        None => address != crate::ip::UNSPECIFIED && !crate::ip::is_multicast(&address),
    };
    if !usable
        || host.is_empty()
        || host.len() > 128
        || host.bytes().any(|byte| !byte.is_ascii_graphic())
        || path.is_empty()
        || path.len() > 96
        || !path.starts_with('/')
        || path.bytes().any(|byte| !byte.is_ascii_graphic())
        || output.is_empty()
    {
        return report;
    }
    let mut request = [0u8; 384];
    let prefix = b"GET ";
    let middle = b" HTTP/1.1\r\nHost: ";
    let suffix = b"\r\nConnection: close\r\nUser-Agent: AerOS/0.1\r\nAccept: text/html\r\n\r\n";
    let request_length = prefix.len() + path.len() + middle.len() + host.len() + suffix.len();
    if request_length > request.len() {
        return report;
    }
    let mut cursor = 0;
    for part in [
        prefix.as_slice(),
        path.as_bytes(),
        middle.as_slice(),
        host.as_bytes(),
        suffix.as_slice(),
    ] {
        request[cursor..cursor + part.len()].copy_from_slice(part);
        cursor += part.len();
    }

    let Some(index) = tcpnet::with_tcp(|tcp, _, _| tcp.socket()) else {
        return report;
    };
    tcpnet::activate();
    let close = |index: usize| {
        tcpnet::with_tcp(|tcp, sink, now| tcp.close(index, now, sink));
        for _ in 0..4 {
            tcpnet::poll();
        }
    };
    if tcpnet::with_tcp(|tcp, sink, now| tcp.connect(index, address, port, now, sink)).is_err() {
        close(index);
        return report;
    }
    let deadline = tcpnet::now().saturating_add(HTTP_CONNECT_NS);
    loop {
        tcpnet::poll();
        match tcpnet::with_tcp(|tcp, _, _| tcp.state(index)) {
            Some(State::Established) => break,
            Some(State::SynSent | State::SynReceived) if tcpnet::now() < deadline => {}
            _ => {
                close(index);
                return report;
            }
        }
    }
    report.connected = true;

    let mut sent = 0;
    let send_deadline = tcpnet::now().saturating_add(HTTP_IDLE_NS);
    while sent < request_length && tcpnet::now() < send_deadline {
        tcpnet::poll();
        match tcpnet::with_tcp(|tcp, sink, now| {
            tcp.write(index, &request[sent..request_length], now, sink)
        }) {
            Ok(count) => sent += count,
            Err(EAGAIN) => {}
            Err(_) => break,
        }
    }
    if sent == request_length {
        let mut idle_deadline = tcpnet::now().saturating_add(HTTP_IDLE_NS);
        while report.bytes < output.len() && tcpnet::now() < idle_deadline {
            tcpnet::poll();
            let slice = &mut output[report.bytes..];
            match tcpnet::with_tcp(|tcp, sink, _| tcp.read(index, slice, sink)) {
                Ok(0) => break,
                Ok(count) => {
                    report.bytes += count;
                    report.received = true;
                    idle_deadline = tcpnet::now().saturating_add(HTTP_IDLE_NS);
                }
                Err(EAGAIN) => {}
                Err(_) => break,
            }
        }
    }
    report.status = http_status(&output[..report.bytes]);
    close(index);
    report
}

#[cfg(feature = "boot-test")]
fn send_tcp(
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> bool {
    send_tcp_window(
        destination,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        64_240,
        0,
        &crate::tcp::Sack::default(),
        payload,
    )
}

/// Writes a TCP header, its options and the payload into `out` with the
/// checksum field left zero; returns the length, or 0 if it does not fit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_tcp_segment(
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    mss: u16,
    sack: &crate::tcp::Sack,
    payload: &[u8],
    out: &mut [u8],
) -> usize {
    let blocks = sack.count.min(crate::tcp::MAX_SACK);
    let option_bytes = if flags & 0x02 != 0 {
        4 * usize::from(mss != 0) + 4 * usize::from(sack.permitted)
    } else if blocks > 0 {
        4 + 8 * blocks
    } else {
        0
    };
    let length = 20 + option_bytes + payload.len();
    if payload.len() > 1460 || length > out.len() {
        return 0;
    }
    out[..20 + option_bytes].fill(0);
    out[..2].copy_from_slice(&source_port.to_be_bytes());
    out[2..4].copy_from_slice(&destination_port.to_be_bytes());
    out[4..8].copy_from_slice(&sequence.to_be_bytes());
    out[8..12].copy_from_slice(&acknowledgement.to_be_bytes());
    out[12] = ((5 + option_bytes / 4) as u8) << 4;
    out[13] = flags;
    out[14..16].copy_from_slice(&window.to_be_bytes());
    let mut cursor = 20;
    if flags & 0x02 != 0 {
        if mss != 0 {
            out[cursor..cursor + 2].copy_from_slice(&[2, 4]);
            out[cursor + 2..cursor + 4].copy_from_slice(&mss.to_be_bytes());
            cursor += 4;
        }
        if sack.permitted {
            out[cursor..cursor + 4].copy_from_slice(&[1, 1, 4, 2]);
        }
    } else if blocks > 0 {
        out[cursor..cursor + 4].copy_from_slice(&[1, 1, 5, (2 + 8 * blocks) as u8]);
        cursor += 4;
        for &(start, end) in &sack.blocks[..blocks] {
            out[cursor..cursor + 4].copy_from_slice(&start.to_be_bytes());
            out[cursor + 4..cursor + 8].copy_from_slice(&end.to_be_bytes());
            cursor += 8;
        }
    }
    out[20 + option_bytes..length].copy_from_slice(payload);
    length
}

#[allow(clippy::too_many_arguments)]
pub fn send_tcp_window(
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    mss: u16,
    sack: &crate::tcp::Sack,
    payload: &[u8],
) -> bool {
    let config = *CONFIG.lock();
    if !config.ready {
        return false;
    }
    let mut packet = [0u8; 1514];
    let tcp_length = build_tcp_segment(
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        mss,
        sack,
        payload,
        &mut packet[34..],
    );
    if tcp_length == 0 {
        return false;
    }
    let packet_length = 34 + tcp_length;
    packet[..6].copy_from_slice(&next_hop(&config, destination));
    packet[6..12].copy_from_slice(&config.mac);
    packet[12..14].copy_from_slice(&[0x08, 0x00]);
    packet[14] = 0x45;
    packet[16..18].copy_from_slice(&((20 + tcp_length) as u16).to_be_bytes());
    packet[18..20].copy_from_slice(&(IPV4_ID.fetch_add(1, Ordering::Relaxed) as u16).to_be_bytes());
    packet[20..22].copy_from_slice(&0x4000u16.to_be_bytes());
    packet[22] = 64;
    packet[23] = 6;
    packet[26..30].copy_from_slice(&config.local_ip);
    packet[30..34].copy_from_slice(&destination);
    let ip_checksum = checksum(&packet[14..34]);
    packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
    let calculated =
        transport_checksum(config.local_ip, destination, 6, &packet[34..packet_length]);
    packet[50..52].copy_from_slice(&calculated.to_be_bytes());
    crate::nic::transmit(&packet[..packet_length])
}

pub struct ParsedTcp {
    pub remote: crate::ip::Address,
    pub remote_port: u16,
    pub local_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: u16,
    pub sack: crate::tcp::Sack,
    pub payload_start: usize,
    pub payload_len: usize,
}

/// Feeds `rounds` generated frames to the TCP parser: valid Ethernet and IPv4
/// framing with random header lengths, options, payloads and flipped bytes,
/// checksums fixed up half the time so the deeper checks are reached.
#[cfg(feature = "boot-test")]
pub fn fuzz_parse_tcp(mut next: impl FnMut() -> u64, rounds: u32) {
    let config = *CONFIG.lock();
    let mut packet = [0u8; 1600];
    for _ in 0..rounds {
        let random = next();
        let payload = (random >> 8) as usize % 300;
        let ip_options = ((random >> 20) as usize % 11) * 4;
        let tcp_options = ((random >> 30) as usize % 11) * 4;
        let ip_bytes = 20 + ip_options;
        let tcp_bytes = 20 + tcp_options;
        let total = ip_bytes + tcp_bytes + payload;
        packet.fill(0);
        packet[..6].copy_from_slice(&config.mac);
        packet[12..14].copy_from_slice(&[0x08, 0x00]);
        packet[14] = 0x40 | (ip_bytes / 4) as u8;
        packet[16..18].copy_from_slice(&(total as u16).to_be_bytes());
        packet[22] = 64;
        packet[23] = 6;
        packet[26..30].copy_from_slice(&[10, 0, 2, 2]);
        packet[30..34].copy_from_slice(&config.local_ip);
        let tcp = 14 + ip_bytes;
        packet[tcp + 12] = ((tcp_bytes / 4) as u8) << 4;
        for byte in packet[tcp + 20..14 + total].iter_mut() {
            *byte = next() as u8;
        }
        let fix_checksums = random & 1 == 0;
        if fix_checksums {
            let ip_checksum = checksum(&packet[14..14 + ip_bytes]);
            packet[24..26].copy_from_slice(&ip_checksum.to_be_bytes());
            let tcp_checksum =
                transport_checksum([10, 0, 2, 2], config.local_ip, 6, &packet[tcp..14 + total]);
            packet[tcp + 16..tcp + 18].copy_from_slice(&tcp_checksum.to_be_bytes());
        }
        for _ in 0..(random >> 40) as usize % 4 {
            let at = next() as usize % (14 + total);
            packet[at] = next() as u8;
        }
        let length = if random & 2 == 0 {
            14 + total
        } else {
            next() as usize % (14 + total + 1)
        };
        if let Some(parsed) = parse_tcp(&packet[..length]) {
            assert!(parsed.payload_start + parsed.payload_len <= length);
        }
    }
}

/// The MSS and selective-acknowledgement options of a TCP options block;
/// whatever is absent or malformed reads as zero.
pub(crate) fn tcp_options(options: &[u8]) -> (u16, crate::tcp::Sack) {
    let mut mss = 0;
    let mut sack = crate::tcp::Sack::default();
    let mut index = 0;
    while index < options.len() {
        match options[index] {
            0 => break,
            1 => index += 1,
            kind => {
                let Some(&length) = options.get(index + 1) else {
                    break;
                };
                let length = length as usize;
                if length < 2 || index + length > options.len() {
                    break;
                }
                let body = &options[index + 2..index + length];
                match kind {
                    2 if length == 4 => mss = u16::from_be_bytes([body[0], body[1]]),
                    4 if length == 2 => sack.permitted = true,
                    5 if length >= 10 && (length - 2).is_multiple_of(8) => {
                        for pair in body.chunks_exact(8).take(crate::tcp::MAX_SACK) {
                            let start = u32::from_be_bytes([pair[0], pair[1], pair[2], pair[3]]);
                            let end = u32::from_be_bytes([pair[4], pair[5], pair[6], pair[7]]);
                            sack.blocks[sack.count] = (start, end);
                            sack.count += 1;
                        }
                    }
                    _ => {}
                }
                index += length;
            }
        }
    }
    (mss, sack)
}

/// The link-local IPv6 address for `mac` and the global one if router
/// discovery produced it.
pub fn ipv6_addresses(mac: [u8; 6]) -> ([u8; 16], Option<[u8; 16]>) {
    let info = crate::ipv6::info();
    let link_local = if info.link_local == [0; 16] {
        link_local_address(mac)
    } else {
        info.link_local
    };
    (link_local, info.global)
}

pub fn local_address() -> [u8; 4] {
    CONFIG.lock().local_ip
}

/// Address, prefix length, router and DNS server.
pub type Lease = ([u8; 4], u8, [u8; 4], [u8; 4]);

/// The leased address, its prefix length, the router and the DNS server,
/// for handing to the Linux guest (which shares this host's address).
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn lease() -> Option<Lease> {
    let config = *CONFIG.lock();
    if !config.ready || config.local_ip == [0; 4] || config.gateway_ip == [0; 4] {
        return None;
    }
    let bits = u32::from_be_bytes(config.mask).leading_ones() as u8;
    let prefix = if (8..=30).contains(&bits) { bits } else { 24 };
    Some((config.local_ip, prefix, config.gateway_ip, config.dns_ip))
}

/// Devices on the same network (a phone, say) and their card addresses, so
/// replies go straight to them instead of through the router.
/// (address, card address) pairs and the next slot to reuse.
type NeighborTable = ([([u8; 4], [u8; 6]); 8], usize);

static NEIGHBORS: TicketLock<NeighborTable> = TicketLock::new(([([0; 4], [0; 6]); 8], 0));

fn remember_neighbor(ip: [u8; 4], mac: [u8; 6]) {
    let config = *CONFIG.lock();
    // Only hosts on this network: a frame claiming to come from an address
    // out on the internet (the DNS server, say) must not move that address
    // off the router (pinned at DHCP) to whoever sent the frame.
    if !config.ready || mac == config.gateway_mac || !config.on_link(ip) || mac[0] & 1 != 0 {
        return;
    }
    let mut neighbors = NEIGHBORS.lock();
    if let Some(entry) = neighbors.0.iter_mut().find(|entry| entry.0 == ip) {
        entry.1 = mac;
        return;
    }
    let slot = neighbors.1;
    neighbors.0[slot] = (ip, mac);
    neighbors.1 = (slot + 1) % 8;
}

fn next_hop(config: &NetworkConfig, destination: [u8; 4]) -> [u8; 6] {
    NEIGHBORS
        .lock()
        .0
        .iter()
        .find(|entry| entry.0 == destination && config.on_link(destination))
        .map_or(config.gateway_mac, |entry| entry.1)
}

/// A frame from a neighbor claiming an internet address leaves that address
/// on the router; one from a real neighbor is learned (then forgotten).
#[cfg(feature = "boot-test")]
pub fn neighbor_self_test() -> bool {
    let config = *CONFIG.lock();
    if !config.ready {
        return false;
    }
    let attacker = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0x01];
    let mut frame = [0u8; 60];
    frame[..6].copy_from_slice(&config.mac);
    frame[6..12].copy_from_slice(&attacker);
    frame[12..14].copy_from_slice(&[0x08, 0x00]);
    frame[14] = 0x45;
    let outside = [[1, 1, 1, 1], [8, 8, 4, 4], [93, 184, 216, 34]];
    for address in outside {
        frame[26..30].copy_from_slice(&address);
        let _ = handle_link_frame(&frame);
    }
    let mut neighbor = config.local_ip;
    neighbor[3] = if neighbor[3] == 77 { 78 } else { 77 };
    frame[26..30].copy_from_slice(&neighbor);
    let _ = handle_link_frame(&frame);
    let stayed_on_router = outside
        .iter()
        .all(|address| next_hop(&config, *address) == config.gateway_mac);
    let learned = !config.on_link(neighbor) || next_hop(&config, neighbor) == attacker;
    for entry in NEIGHBORS.lock().0.iter_mut() {
        if entry.1 == attacker {
            *entry = ([0; 4], [0; 6]);
        }
    }
    stayed_on_router && learned && next_hop(&config, neighbor) == config.gateway_mac
}

/// Learns neighbors from a received frame and answers ARP requests for this
/// host's address. True when the frame was ARP (nothing more to do with it).
pub fn handle_link_frame(frame: &[u8]) -> bool {
    if frame.len() < 42 {
        return false;
    }
    let mut mac = [0u8; 6];
    let mut ip = [0u8; 4];
    match u16::from_be_bytes([frame[12], frame[13]]) {
        0x0800 => {
            mac.copy_from_slice(&frame[6..12]);
            ip.copy_from_slice(&frame[26..30]);
            remember_neighbor(ip, mac);
            false
        }
        0x0806 => {
            if frame[14..22] != [0, 1, 8, 0, 6, 4, 0, 1]
                && frame[14..22] != [0, 1, 8, 0, 6, 4, 0, 2]
            {
                return true;
            }
            mac.copy_from_slice(&frame[22..28]);
            ip.copy_from_slice(&frame[28..32]);
            remember_neighbor(ip, mac);
            let config = *CONFIG.lock();
            if frame[21] == 1
                && config.ready
                && config.local_ip != [0; 4]
                && frame[38..42] == config.local_ip
            {
                let mut reply = [0u8; 60];
                reply[..6].copy_from_slice(&mac);
                reply[6..12].copy_from_slice(&config.mac);
                reply[12..22].copy_from_slice(&[0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 2]);
                reply[22..28].copy_from_slice(&config.mac);
                reply[28..32].copy_from_slice(&config.local_ip);
                reply[32..38].copy_from_slice(&mac);
                reply[38..42].copy_from_slice(&ip);
                let _ = crate::nic::transmit(&reply);
            }
            true
        }
        _ => false,
    }
}

/// Validates an Ethernet frame as an unfragmented IPv4/TCP segment addressed
/// to this host, checksums included.
pub fn parse_tcp(packet: &[u8]) -> Option<ParsedTcp> {
    let config = *CONFIG.lock();
    let length = packet.len();
    if length < 54
        || packet[..6] != config.mac
        || packet[12..14] != [0x08, 0x00]
        || packet[14] >> 4 != 4
        || packet[23] != 6
        || packet[30..34] != config.local_ip
    {
        return None;
    }
    let ip_bytes = (packet[14] as usize & 0x0f) * 4;
    let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
    let tcp_start = 14 + ip_bytes;
    if ip_bytes < 20
        || total_bytes < ip_bytes + 20
        || 14 + total_bytes > length
        || tcp_start + 20 > length
        || u16::from_be_bytes([packet[20], packet[21]]) & 0x3fff != 0
    {
        return None;
    }
    let remote: [u8; 4] = packet[26..30].try_into().ok()?;
    if checksum(&packet[14..14 + ip_bytes]) != 0
        || transport_checksum(
            remote,
            config.local_ip,
            6,
            &packet[tcp_start..14 + total_bytes],
        ) != 0
    {
        return None;
    }
    let tcp_bytes = (packet[tcp_start + 12] as usize >> 4) * 4;
    if tcp_bytes < 20 || tcp_start + tcp_bytes > 14 + total_bytes {
        return None;
    }
    let (mss, sack) = tcp_options(&packet[tcp_start + 20..tcp_start + tcp_bytes]);
    Some(ParsedTcp {
        mss,
        sack,
        remote: crate::ip::v4(remote),
        remote_port: u16::from_be_bytes([packet[tcp_start], packet[tcp_start + 1]]),
        local_port: u16::from_be_bytes([packet[tcp_start + 2], packet[tcp_start + 3]]),
        sequence: u32::from_be_bytes(packet[tcp_start + 4..tcp_start + 8].try_into().ok()?),
        acknowledgement: u32::from_be_bytes(packet[tcp_start + 8..tcp_start + 12].try_into().ok()?),
        flags: packet[tcp_start + 13],
        window: u16::from_be_bytes([packet[tcp_start + 14], packet[tcp_start + 15]]),
        payload_start: tcp_start + tcp_bytes,
        payload_len: total_bytes - ip_bytes - tcp_bytes,
    })
}

#[cfg(feature = "boot-test")]
fn wait_tcp(
    source: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &mut [u8],
    timeout_ns: u64,
) -> Option<TcpSegment> {
    let config = *CONFIG.lock();
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(timeout_ns);
    let mut packet = [0u8; 2048];
    while crate::time::monotonic_nanoseconds() < deadline {
        let Some(length) = crate::nic::try_receive(&mut packet) else {
            core::hint::spin_loop();
            continue;
        };
        if length < 54
            || packet[..6] != config.mac
            || packet[12..14] != [0x08, 0x00]
            || packet[14] >> 4 != 4
            || packet[23] != 6
            || packet[26..30] != source
            || packet[30..34] != config.local_ip
        {
            continue;
        }
        let ip_bytes = (packet[14] as usize & 0x0f) * 4;
        let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
        let tcp_start = 14 + ip_bytes;
        if ip_bytes < 20
            || total_bytes < ip_bytes + 20
            || 14 + total_bytes > length
            || tcp_start + 20 > length
            || u16::from_be_bytes([packet[20], packet[21]]) & 0x3fff != 0
            || packet[tcp_start..tcp_start + 2] != source_port.to_be_bytes()
            || packet[tcp_start + 2..tcp_start + 4] != destination_port.to_be_bytes()
            || checksum(&packet[14..14 + ip_bytes]) != 0
            || transport_checksum(
                source,
                config.local_ip,
                6,
                &packet[tcp_start..14 + total_bytes],
            ) != 0
        {
            continue;
        }
        let tcp_bytes = (packet[tcp_start + 12] as usize >> 4) * 4;
        if tcp_bytes < 20 || tcp_start + tcp_bytes > 14 + total_bytes {
            continue;
        }
        let bytes = total_bytes - ip_bytes - tcp_bytes;
        if bytes > payload.len() {
            return None;
        }
        payload[..bytes]
            .copy_from_slice(&packet[tcp_start + tcp_bytes..tcp_start + tcp_bytes + bytes]);
        return Some(TcpSegment {
            sequence: u32::from_be_bytes(packet[tcp_start + 4..tcp_start + 8].try_into().ok()?),
            acknowledgement: u32::from_be_bytes(
                packet[tcp_start + 8..tcp_start + 12].try_into().ok()?,
            ),
            flags: packet[tcp_start + 13],
            bytes,
        });
    }
    None
}

/// Like `wait_tcp`, but for a passive listener that doesn't know its peer's
/// address/port yet: matches on the local (destination) port only, and
/// reports whichever source sent the segment.
#[cfg(feature = "boot-test")]
fn wait_tcp_any_peer(
    local_port: u16,
    payload: &mut [u8],
    deadline_ns: u64,
) -> Option<([u8; 4], u16, TcpSegment)> {
    let config = *CONFIG.lock();
    let mut packet = [0u8; 2048];
    while crate::time::monotonic_nanoseconds() < deadline_ns {
        let Some(length) = crate::nic::try_receive(&mut packet) else {
            core::hint::spin_loop();
            continue;
        };
        if length < 54
            || packet[..6] != config.mac
            || packet[12..14] != [0x08, 0x00]
            || packet[14] >> 4 != 4
            || packet[23] != 6
            || packet[30..34] != config.local_ip
        {
            continue;
        }
        let ip_bytes = (packet[14] as usize & 0x0f) * 4;
        let total_bytes = u16::from_be_bytes([packet[16], packet[17]]) as usize;
        let tcp_start = 14 + ip_bytes;
        if ip_bytes < 20
            || total_bytes < ip_bytes + 20
            || 14 + total_bytes > length
            || tcp_start + 20 > length
            || u16::from_be_bytes([packet[20], packet[21]]) & 0x3fff != 0
            || packet[tcp_start + 2..tcp_start + 4] != local_port.to_be_bytes()
        {
            continue;
        }
        let source: [u8; 4] = match packet[26..30].try_into() {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let source_port = u16::from_be_bytes([packet[tcp_start], packet[tcp_start + 1]]);
        if checksum(&packet[14..14 + ip_bytes]) != 0
            || transport_checksum(
                source,
                config.local_ip,
                6,
                &packet[tcp_start..14 + total_bytes],
            ) != 0
        {
            continue;
        }
        let tcp_bytes = (packet[tcp_start + 12] as usize >> 4) * 4;
        if tcp_bytes < 20 || tcp_start + tcp_bytes > 14 + total_bytes {
            continue;
        }
        let bytes = total_bytes - ip_bytes - tcp_bytes;
        if bytes > payload.len() {
            return None;
        }
        payload[..bytes]
            .copy_from_slice(&packet[tcp_start + tcp_bytes..tcp_start + tcp_bytes + bytes]);
        return Some((
            source,
            source_port,
            TcpSegment {
                sequence: u32::from_be_bytes(packet[tcp_start + 4..tcp_start + 8].try_into().ok()?),
                acknowledgement: u32::from_be_bytes(
                    packet[tcp_start + 8..tcp_start + 12].try_into().ok()?,
                ),
                flags: packet[tcp_start + 13],
                bytes,
            },
        ));
    }
    None
}

/// Boot-test-only proof of a real TCP *server*: waits for a SYN from any
/// peer on `port`, completes the three-way handshake, echoes back whatever
/// the peer sends until it closes (or the deadline passes), and acks its
/// FIN. No retransmission or congestion control yet - like the existing TCP
/// client above, this is a bounded, single-connection implementation.
#[cfg(feature = "boot-test")]
pub struct TcpServerReport {
    pub syn_received: bool,
    pub handshake_completed: bool,
    pub echoed_bytes: usize,
    pub closed_cleanly: bool,
    pub verified: bool,
}

#[cfg(feature = "boot-test")]
pub fn tcp_server_self_test(port: u16, timeout_ns: u64) -> TcpServerReport {
    let mut report = TcpServerReport {
        syn_received: false,
        handshake_completed: false,
        echoed_bytes: 0,
        closed_cleanly: false,
        verified: false,
    };
    if !CONFIG.lock().ready {
        return report;
    }
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(timeout_ns);
    let mut payload = [0u8; 1460];
    let (peer, peer_port, local_isn, mut remote_sequence) = loop {
        let Some((source, source_port, segment)) = wait_tcp_any_peer(port, &mut payload, deadline)
        else {
            return report;
        };
        if segment.flags & 0x02 != 0 && segment.flags & 0x10 == 0 {
            report.syn_received = true;
            let isn = (crate::time::monotonic_nanoseconds() as u32).wrapping_mul(0x2545_f491);
            break (source, source_port, isn, segment.sequence.wrapping_add(1));
        }
    };
    if !send_tcp(peer, port, peer_port, local_isn, remote_sequence, 0x12, &[]) {
        return report;
    }
    let mut local_sequence = local_isn.wrapping_add(1);
    let Some(ack) = wait_tcp(peer, peer_port, port, &mut payload, 2_000_000_000) else {
        return report;
    };
    if ack.flags & 0x10 == 0 || ack.acknowledgement != local_sequence {
        return report;
    }
    report.handshake_completed = true;
    while crate::time::monotonic_nanoseconds() < deadline {
        let Some(segment) = wait_tcp(peer, peer_port, port, &mut payload, 2_000_000_000) else {
            break;
        };
        if segment.sequence == remote_sequence && segment.bytes != 0 {
            remote_sequence = remote_sequence.wrapping_add(segment.bytes as u32);
            if send_tcp(
                peer,
                port,
                peer_port,
                local_sequence,
                remote_sequence,
                0x18,
                &payload[..segment.bytes],
            ) {
                local_sequence = local_sequence.wrapping_add(segment.bytes as u32);
                report.echoed_bytes += segment.bytes;
            }
        }
        if segment.flags & 0x01 != 0 {
            remote_sequence = remote_sequence.wrapping_add(1);
            let _ = send_tcp(
                peer,
                port,
                peer_port,
                local_sequence,
                remote_sequence,
                0x11,
                &[],
            );
            local_sequence = local_sequence.wrapping_add(1);
            if let Some(fin_ack) = wait_tcp(peer, peer_port, port, &mut payload, 1_000_000_000) {
                report.closed_cleanly =
                    fin_ack.flags & 0x10 != 0 && fin_ack.acknowledgement == local_sequence;
            }
            break;
        }
    }
    report.verified = report.syn_received && report.handshake_completed && report.echoed_bytes > 0;
    report
}

pub(crate) fn http_status(response: &[u8]) -> u16 {
    if response.len() < 12 || !response.starts_with(b"HTTP/1.") {
        return 0;
    }
    let digits = &response[9..12];
    if !digits.iter().all(u8::is_ascii_digit) {
        return 0;
    }
    ((digits[0] - b'0') as u16) * 100 + ((digits[1] - b'0') as u16) * 10 + (digits[2] - b'0') as u16
}

fn encode_dns_name(name: &str, output: &mut [u8], mut cursor: usize) -> Option<usize> {
    if name.is_empty() || name.len() > 253 || name.starts_with('.') || name.ends_with('.') {
        return None;
    }
    for label in name.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return None;
        }
        *output.get_mut(cursor)? = label.len() as u8;
        cursor += 1;
        let end = cursor.checked_add(label.len())?;
        output
            .get_mut(cursor..end)?
            .copy_from_slice(label.as_bytes());
        cursor = end;
    }
    *output.get_mut(cursor)? = 0;
    Some(cursor + 1)
}

pub(crate) fn parse_dns(packet: &[u8], transaction: u16, question: &[u8]) -> (bool, u16, [u8; 4]) {
    let mut found = [0u8; 16];
    let (ok, answers) = parse_dns_records(packet, transaction, question, 1, &mut found);
    let mut address = [0u8; 4];
    address.copy_from_slice(&found[..4]);
    (ok, answers, address)
}

/// Checks a DNS response and takes the last record of type `wanted` (1 =
/// A, 28 = AAAA) from its answers into `found`; returns whether the response
/// is well formed and how many answers it holds. The response must repeat
/// `question` (the name, type and class asked, as sent): an answer to some
/// other question, forged or stale, is refused.
fn parse_dns_records(
    packet: &[u8],
    transaction: u16,
    question: &[u8],
    wanted: u16,
    found: &mut [u8; 16],
) -> (bool, u16) {
    if packet.len() < 12
        || packet[..2] != transaction.to_be_bytes()
        || packet[2] & 0x80 == 0
        || packet[3] & 0x0f != 0
        || u16::from_be_bytes([packet[4], packet[5]]) != 1
    {
        return (false, 0);
    }
    let answers = u16::from_be_bytes([packet[6], packet[7]]);
    let question_end = 12 + question.len();
    if !packet
        .get(12..question_end)
        .is_some_and(|asked| asked.eq_ignore_ascii_case(question))
    {
        return (false, 0);
    }
    let mut cursor = question_end;
    for _ in 0..answers {
        let Some(name_end) = skip_dns_name(packet, cursor) else {
            return (false, 0);
        };
        cursor = name_end;
        if cursor + 10 > packet.len() {
            return (false, 0);
        }
        let kind = u16::from_be_bytes([packet[cursor], packet[cursor + 1]]);
        let class = u16::from_be_bytes([packet[cursor + 2], packet[cursor + 3]]);
        let length = u16::from_be_bytes([packet[cursor + 8], packet[cursor + 9]]) as usize;
        cursor += 10;
        if cursor + length > packet.len() {
            return (false, 0);
        }
        let expected = if wanted == 28 { 16 } else { 4 };
        if kind == wanted && class == 1 && length == expected {
            found[..length].copy_from_slice(&packet[cursor..cursor + length]);
        }
        cursor += length;
    }
    (true, answers)
}

fn skip_dns_name(packet: &[u8], mut cursor: usize) -> Option<usize> {
    loop {
        let length = *packet.get(cursor)? as usize;
        cursor += 1;
        if length == 0 {
            return Some(cursor);
        }
        if length & 0xc0 == 0xc0 {
            packet.get(cursor)?;
            return Some(cursor + 1);
        }
        if length > 63 {
            return None;
        }
        cursor = cursor.checked_add(length)?;
        if cursor > packet.len() {
            return None;
        }
    }
}

fn udp_checksum(source: [u8; 4], destination: [u8; 4], packet: &[u8]) -> u16 {
    transport_checksum(source, destination, 17, packet)
}

fn transport_checksum(source: [u8; 4], destination: [u8; 4], protocol: u8, packet: &[u8]) -> u16 {
    let mut sum = u16::from_be_bytes([source[0], source[1]]) as u32
        + u16::from_be_bytes([source[2], source[3]]) as u32
        + u16::from_be_bytes([destination[0], destination[1]]) as u32
        + u16::from_be_bytes([destination[2], destination[3]]) as u32
        + protocol as u32
        + packet.len() as u32;
    let mut chunks = packet.chunks_exact(2);
    for chunk in &mut chunks {
        sum = sum.wrapping_add(u16::from_be_bytes([chunk[0], chunk[1]]) as u32);
    }
    if let Some(byte) = chunks.remainder().first() {
        sum = sum.wrapping_add((*byte as u32) << 8);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut chunks = bytes.chunks_exact(2);
    for chunk in &mut chunks {
        sum = sum.wrapping_add(u16::from_be_bytes([chunk[0], chunk[1]]) as u32);
    }
    if let Some(byte) = chunks.remainder().first() {
        sum = sum.wrapping_add((*byte as u32) << 8);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

// --- IPv6: link-local addressing, Neighbor Discovery, ICMPv6 echo --------
//
// Deliberately minimal, matching this file's IPv4 stack's scope: only what
// a self-test needs to prove a real round trip. SLAAC takes the first /64
// prefix a router advertises (no duplicate address detection, no lifetimes;
// no global address beyond that, no DNS over IPv6, no
// fragmentation), no multicast listener maintenance beyond what one
// exchange needs. Router Discovery (RS/RA) is how the router's own address
// is learned in the first place - unlike IPv4's DHCP-assigned gateway, nothing
// here is configured in advance.

const ETHERTYPE_IPV6: [u8; 2] = [0x86, 0xdd];

#[derive(Clone, Copy)]
pub struct Ipv6Report {
    pub link_local: [u8; 16],
    pub router_solicited: bool,
    pub router_advertised: bool,
    pub router_ip: [u8; 16],
    pub neighbor_solicited: bool,
    pub neighbor_resolved: bool,
    pub echo_tx: bool,
    pub echo_rx: bool,
    pub prefix_found: bool,
    pub global_address: [u8; 16],
    pub global_echo_rx: bool,
    pub verified: bool,
}

/// A link-local address from a MAC via modified EUI-64 (RFC 4291 appendix A):
/// `fe80::` + the MAC split around an inserted `ff:fe`, with the
/// universal/local bit of the first byte flipped. Needs no network exchange
/// at all - every other address in this file is learned from the network,
/// but a node computes its own link-local address unilaterally.
pub(crate) fn link_local_address(mac: [u8; 6]) -> [u8; 16] {
    let mut address = [0u8; 16];
    address[0] = 0xfe;
    address[1] = 0x80;
    address[8] = mac[0] ^ 0x02;
    address[9] = mac[1];
    address[10] = mac[2];
    address[11] = 0xff;
    address[12] = 0xfe;
    address[13] = mac[3];
    address[14] = mac[4];
    address[15] = mac[5];
    address
}

/// A prefix plus the modified EUI-64 interface identifier of `mac` (RFC 4862).
pub(crate) fn slaac_address(prefix: [u8; 8], mac: [u8; 6]) -> [u8; 16] {
    let mut address = link_local_address(mac);
    address[..8].copy_from_slice(&prefix);
    address
}

/// The solicited-node multicast address (and its matching multicast MAC)
/// for `target`: `ff02::1:ffXX:XXXX` built from the address's low 24 bits,
/// used so a Neighbor Solicitation for a specific address reaches only
/// nodes that could plausibly hold it.
pub(crate) fn solicited_node_multicast(target: [u8; 16]) -> ([u8; 16], [u8; 6]) {
    let mut address = [0u8; 16];
    address[0] = 0xff;
    address[1] = 0x02;
    address[11] = 0x01;
    address[12] = 0xff;
    address[13] = target[13];
    address[14] = target[14];
    address[15] = target[15];
    let mac = [0x33, 0x33, 0xff, target[13], target[14], target[15]];
    (address, mac)
}

/// RFC 8200 section 8.1's pseudo-header checksum: every IPv6 upper-layer
/// protocol (ICMPv6 included) is checksummed over source + destination +
/// upper-layer length + next-header, the same shape as `transport_checksum`
/// but with 128-bit addresses and a 32-bit length field.
pub(crate) fn transport_checksum_v6(
    source: [u8; 16],
    destination: [u8; 16],
    next_header: u8,
    packet: &[u8],
) -> u16 {
    let mut sum = 0u32;
    for chunk in source.chunks_exact(2).chain(destination.chunks_exact(2)) {
        sum = sum.wrapping_add(u16::from_be_bytes([chunk[0], chunk[1]]) as u32);
    }
    let length = packet.len() as u32;
    sum = sum.wrapping_add((length >> 16) as u16 as u32);
    sum = sum.wrapping_add(length as u16 as u32);
    sum = sum.wrapping_add(next_header as u32);
    let mut chunks = packet.chunks_exact(2);
    for chunk in &mut chunks {
        sum = sum.wrapping_add(u16::from_be_bytes([chunk[0], chunk[1]]) as u32);
    }
    if let Some(byte) = chunks.remainder().first() {
        sum = sum.wrapping_add((*byte as u32) << 8);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Builds and sends one Ethernet+IPv6+ICMPv6 frame. `message` must have its
/// checksum field (bytes 2..4) still zeroed - this fills it in.
pub(crate) fn send_icmpv6(
    mac: [u8; 6],
    source: [u8; 16],
    destination: [u8; 16],
    destination_mac: [u8; 6],
    hop_limit: u8,
    message: &[u8],
) -> bool {
    if message.len() > 1024 {
        return false;
    }
    let mut packet = [0u8; 14 + 40 + 1024];
    packet[..6].copy_from_slice(&destination_mac);
    packet[6..12].copy_from_slice(&mac);
    packet[12..14].copy_from_slice(&ETHERTYPE_IPV6);
    packet[14] = 0x60;
    packet[18..20].copy_from_slice(&(message.len() as u16).to_be_bytes());
    packet[20] = 58;
    packet[21] = hop_limit;
    packet[22..38].copy_from_slice(&source);
    packet[38..54].copy_from_slice(&destination);
    packet[54..54 + message.len()].copy_from_slice(message);
    let checksum_value =
        transport_checksum_v6(source, destination, 58, &packet[54..54 + message.len()]);
    packet[56..58].copy_from_slice(&checksum_value.to_be_bytes());
    crate::nic::transmit(&packet[..54 + message.len()])
}

pub(crate) struct Icmpv6Message {
    pub(crate) source: [u8; 16],
    pub(crate) bytes: usize,
}

/// Waits (bounded) for any ICMPv6 message of `expected_type` addressed to
/// `mac` or to a multicast MAC, with a valid checksum. Unlike `wait_tcp`,
/// there is no source filter - Neighbor/Router Discovery messages come from
/// addresses this code does not know in advance (that's what they're for).
pub(crate) fn wait_icmpv6(
    mac: [u8; 6],
    expected_type: u8,
    timeout_ns: u64,
    payload: &mut [u8],
) -> Option<Icmpv6Message> {
    let deadline = crate::time::monotonic_nanoseconds().saturating_add(timeout_ns);
    let mut packet = [0u8; 2048];
    while crate::time::monotonic_nanoseconds() < deadline {
        let Some(length) = crate::nic::try_receive(&mut packet) else {
            core::hint::spin_loop();
            continue;
        };
        if length < 14 + 40 + 4
            || (packet[..6] != mac && packet[0] != 0x33)
            || packet[12..14] != ETHERTYPE_IPV6
            || packet[14] >> 4 != 6
        {
            continue;
        }
        let payload_length = u16::from_be_bytes([packet[18], packet[19]]) as usize;
        if packet[20] != 58 || 54 + payload_length > length {
            continue;
        }
        let mut source = [0u8; 16];
        source.copy_from_slice(&packet[22..38]);
        let mut destination = [0u8; 16];
        destination.copy_from_slice(&packet[38..54]);
        let icmp = &packet[54..54 + payload_length];
        if icmp.len() < 4
            || icmp[0] != expected_type
            || transport_checksum_v6(source, destination, 58, icmp) != 0
        {
            continue;
        }
        let copy_len = icmp.len().min(payload.len());
        payload[..copy_len].copy_from_slice(&icmp[..copy_len]);
        return Some(Icmpv6Message {
            source,
            bytes: icmp.len(),
        });
    }
    None
}

/// A full IPv6 round trip with no addressing configured in advance: compute
/// our own link-local address, discover the router and configure the global
/// address (`ipv6::configure`), resolve the router with a Neighbor
/// Solicitation, then ICMPv6 ping the router from both addresses.
pub fn ipv6_self_test(link: &NetworkReport) -> Ipv6Report {
    let link_local = link_local_address(link.mac);
    let configuration = crate::ipv6::configure(link.mac);
    let mut report = Ipv6Report {
        link_local,
        router_solicited: configuration.solicited,
        router_advertised: configuration.advertised,
        router_ip: configuration.router,
        neighbor_solicited: configuration.neighbor_solicited,
        neighbor_resolved: configuration.neighbor_resolved,
        echo_tx: false,
        echo_rx: false,
        prefix_found: configuration.global.is_some(),
        global_address: configuration.global.unwrap_or([0; 16]),
        global_echo_rx: false,
        verified: false,
    };
    if report.neighbor_resolved {
        report.echo_tx = true;
        report.echo_rx = crate::ipv6::ping(&report.router_ip, 0x6906, 1, 3_000_000_000).is_some();
    }
    if let Some(global) = configuration.global
        && report.neighbor_resolved
    {
        let mut gateway = global;
        gateway[8..].fill(0);
        gateway[15] = 2;
        report.global_echo_rx = crate::ipv6::ping(&gateway, 0x6907, 1, 3_000_000_000).is_some();
    }
    report.verified = report.router_solicited
        && report.router_advertised
        && report.neighbor_solicited
        && report.neighbor_resolved
        && report.echo_tx
        && report.echo_rx
        && report.prefix_found
        && report.global_echo_rx;
    report
}
