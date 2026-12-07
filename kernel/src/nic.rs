//! Shared pieces for the simple Ethernet drivers (Realtek and friends): the
//! ARP self-test they all run, and the facade the network stack uses to reach
//! whichever NIC came up (`e1000` first, then the others).

use core::sync::atomic::{AtomicU8, Ordering};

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

const QUEUED: usize = 48;
const FRAME: usize = 1600;

struct Queue {
    frames: [[u8; FRAME]; QUEUED],
    lengths: [u16; QUEUED],
    head: usize,
    count: usize,
}

impl Queue {
    const fn new() -> Self {
        Self {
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
    host: Queue::new(),
    guest: Queue::new(),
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
                    if fragment & 0x2000 != 0 {
                        remember_fragmented(key, now);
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
    let verified = syn_dropped && replies && own_port && tiny_dropped && fragments_follow;
    crate::serial::format(format_args!(
        "AEROS_GUEST_ROUTE syn_dropped={} replies={} own_port={} tiny_dropped={} fragments_follow={} verified={}\n",
        syn_dropped, replies, own_port, tiny_dropped, fragments_follow, verified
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
                "guest net rx={rx} tx={tx} tx_dropped={dropped}"
            ));
            crate::mt7921::save_log();
            GUEST_REPORT_MS.store(
                if now < 600_000 { now + 60_000 } else { 0 },
                Ordering::Relaxed,
            );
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
        guest_shell(format_args!(
            "ls /sys/class/net|grep -v lo>/run/n;N=$(cat /run/n);busybox killall udhcpc;busybox ip l set $N up;busybox ip a flush dev $N"
        ));
        guest_shell(format_args!(
            "sleep 1;N=$(cat /run/n);busybox ip a add {}/{prefix} dev $N;busybox ip r add default via {}",
            Ip(ip),
            Ip(gateway)
        ));
        let dns = if dns == [0; 4] { gateway } else { dns };
        guest_shell(format_args!("echo nameserver {}>/run/resolv.conf", Ip(dns)));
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
