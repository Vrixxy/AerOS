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
        Self { frames: [[0; FRAME]; QUEUED], lengths: [0; QUEUED], head: 0, count: 0 }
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
static QUEUES: QueueCell = QueueCell(core::cell::UnsafeCell::new(Queues { host: Queue::new(), guest: Queue::new() }));

fn route(frame: &[u8]) -> Route {
    if !GUEST_ACTIVE.load(Ordering::Acquire) || frame.len() < 14 {
        return Route::One(Side::Host);
    }
    match u16::from_be_bytes([frame[12], frame[13]]) {
        0x0806 => Route::Both,
        0x0800 if frame.len() >= 34 => {
            let header = ((frame[14] & 0x0f) as usize) * 4;
            let fragment = u16::from_be_bytes([frame[20], frame[21]]) & 0x1fff;
            match frame[23] {
                1 => Route::Both,
                6 | 17 if fragment == 0 && frame.len() >= 14 + header + 4 => {
                    let port = u16::from_be_bytes([frame[14 + header + 2], frame[14 + header + 3]]);
                    if frame[23] == 17 && port == 68 {
                        Route::Both
                    } else if (GUEST_PORTS.0..=GUEST_PORTS.1).contains(&port) {
                        Route::One(Side::Guest)
                    } else {
                        Route::One(Side::Host)
                    }
                }
                _ => Route::One(Side::Host),
            }
        }
        _ => Route::One(Side::Host),
    }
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
            }
        }
        return None;
    };
    RX_PACKETS.fetch_add(1, Ordering::Relaxed);
    RX_BYTES.fetch_add(length as u64, Ordering::Relaxed);
    Some(length)
}

/// Receive that waits (bounded) for a frame.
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
    for _ in 0..40_000_000u32 {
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
static GUEST_DHCP_EPOCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(u32::MAX);

/// From the desktop loop: the guest asks for an address once at its boot,
/// often before Wi-Fi has joined, so each time the link comes up its agent
/// renews the lease or starts a client that keeps trying.
pub fn sync_guest() {
    #[cfg(feature = "linux-guest")]
    {
        let epoch = LINK_EPOCH.load(Ordering::Acquire);
        if GUEST_DHCP_EPOCH.load(Ordering::Relaxed) == epoch
            || PRIMARY.load(Ordering::Acquire) == NONE
            || crate::svm::linux_windows().is_none_or(|windows| windows.count == 0)
        {
            return;
        }
        crate::svm::linux_command(
            3,
            [0; 4],
            b"/bin/busybox killall -USR1 udhcpc 2>/dev/null || /bin/busybox udhcpc -b -i $(ls /sys/class/net | grep -v lo | head -1)\0",
        );
        GUEST_DHCP_EPOCH.store(epoch, Ordering::Relaxed);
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
