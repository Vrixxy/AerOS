//! SNTP client: asks a public time server for the time over UDP and sets the
//! system clock (which then also runs on the network's idea of "now", not
//! only whatever the hardware clock said at boot).

use crate::net;

const PORT: u16 = 123;
/// Seconds between 1900-01-01 (NTP epoch) and 1970-01-01.
const NTP_TO_UNIX: u64 = 2_208_988_800;
const SERVERS: [&str; 2] = ["pool.ntp.org", "time.cloudflare.com"];

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct SyncReport {
    pub synced: bool,
    pub server: [u8; 4],
    /// New time minus the old clock, in seconds.
    pub adjustment: i64,
    pub unix_seconds: u64,
}

impl SyncReport {
    const NONE: Self = Self {
        synced: false,
        server: [0; 4],
        adjustment: 0,
        unix_seconds: 0,
    };
}

const DNS_WAIT_NS: u64 = 1_000_000_000;
const ANSWER_WAIT_NS: u64 = 1_500_000_000;

/// Sends a request to `server`; returns the port it went from and the nonce
/// the answer must echo.
fn ask(server: [u8; 4]) -> Option<(u16, [u8; 8])> {
    let mut request = [0u8; 48];
    // LI 0, version 4, mode 3 (client).
    request[0] = 0x23;
    // Our transmit timestamp is an unpredictable nonce the server echoes.
    let mut nonce = [0u8; 8];
    crate::random::fill(&mut nonce);
    request[40..48].copy_from_slice(&nonce);
    let source_port = 49_200 + (nonce[0] as u16 % 200);
    net::send_udp(server, source_port, PORT, &request).then_some((source_port, nonce))
}

/// The Unix time in a server's reply, if it is a real answer to `nonce`.
pub(crate) fn read_reply(response: &[u8], nonce: &[u8; 8]) -> Option<u64> {
    let mode = response.first()? & 7;
    let stratum = *response.get(1)?;
    // It must echo our nonce (origin timestamp) and come from a server that
    // has a time (stratum 1..=15, not "kiss of death").
    if mode != 4 || stratum == 0 || stratum > 15 || response.get(24..32)? != nonce {
        return None;
    }
    let seconds = u32::from_be_bytes(response.get(40..44)?.try_into().ok()?) as u64;
    seconds.checked_sub(NTP_TO_UNIX)
}

/// The first real answer queued for us, skipping anything else.
fn answer(server: [u8; 4], port: u16, nonce: &[u8; 8]) -> Option<u64> {
    let mut response = [0u8; 128];
    while let Some(bytes) = net::try_receive_udp(server, PORT, port, &mut response) {
        if let Some(time) = read_reply(response.get(..bytes)?, nonce) {
            return Some(time);
        }
    }
    None
}

// One round at a time, kept in a static: the large variant costs nothing.
#[allow(clippy::large_enum_variant)]
enum Step {
    Resolve {
        index: usize,
        lookup: net::DnsPending,
        deadline: u64,
    },
    Ask {
        index: usize,
        server: [u8; 4],
        port: u16,
        nonce: [u8; 8],
        deadline: u64,
    },
    Done,
}

/// One sync, moved on a little at a time so nothing waits on the network.
struct Round {
    step: Step,
    /// The clock when the round began.
    before: u64,
    answers: [Option<u64>; 2],
    server: [u8; 4],
}

impl Round {
    fn start(now_ns: u64) -> Self {
        let mut round = Self {
            step: Step::Done,
            before: crate::rtc::unix_seconds(),
            answers: [None; 2],
            server: [0; 4],
        };
        round.resolve(0, now_ns);
        round
    }

    /// Looks up the first server from `index` on whose question could be sent.
    fn resolve(&mut self, index: usize, now_ns: u64) {
        self.step = Step::Done;
        for (index, name) in SERVERS.iter().enumerate().skip(index) {
            if let Some(lookup) = net::resolve_start(name) {
                self.step = Step::Resolve {
                    index,
                    lookup,
                    deadline: now_ns.saturating_add(DNS_WAIT_NS),
                };
                return;
            }
        }
    }

    /// Moves the round on; the report once it is over.
    fn advance(&mut self, now_ns: u64) -> Option<SyncReport> {
        match &self.step {
            Step::Resolve {
                index,
                lookup,
                deadline,
            } => {
                let (index, deadline) = (*index, *deadline);
                match net::resolve_poll(lookup) {
                    Some((answers, server)) if answers != 0 && server != [0; 4] => {
                        match ask(server) {
                            Some((port, nonce)) => {
                                self.step = Step::Ask {
                                    index,
                                    server,
                                    port,
                                    nonce,
                                    deadline: now_ns.saturating_add(ANSWER_WAIT_NS),
                                }
                            }
                            None => self.resolve(index + 1, now_ns),
                        }
                    }
                    Some(_) => self.resolve(index + 1, now_ns),
                    None if now_ns >= deadline => self.resolve(index + 1, now_ns),
                    None => {}
                }
            }
            Step::Ask {
                index,
                server,
                port,
                nonce,
                deadline,
            } => {
                let (index, server, deadline) = (*index, *server, *deadline);
                if let Some(time) = answer(server, *port, nonce) {
                    if let Some(slot) = self.answers.get_mut(index) {
                        *slot = Some(time);
                    }
                    if self.server == [0; 4] {
                        self.server = server;
                    }
                    // A second server is asked only when the first wants to
                    // move the clock a long way.
                    if time >= FLOOR && time.abs_diff(self.before) <= ONE_SERVER_LIMIT {
                        self.step = Step::Done;
                    } else {
                        self.resolve(index + 1, now_ns);
                    }
                } else if now_ns >= deadline {
                    self.resolve(index + 1, now_ns);
                }
            }
            Step::Done => {}
        }
        matches!(self.step, Step::Done).then(|| self.finish())
    }

    fn finish(&self) -> SyncReport {
        let Some(time) = choose(self.before, self.answers[0], self.answers[1]) else {
            return SyncReport::NONE;
        };
        crate::rtc::set_unix_seconds(time);
        SyncReport {
            synced: true,
            server: self.server,
            adjustment: time as i64 - self.before as i64,
            unix_seconds: time,
        }
    }
}

/// The clock is never set before this (2026-01-01): no real answer is older.
const FLOOR: u64 = 1_767_225_600;
/// A single server may move the clock this far; a bigger jump needs both
/// servers to agree (`AGREE` seconds), so one forged answer on the network
/// path can't turn the clock years forward or back.
const ONE_SERVER_LIMIT: u64 = 24 * 3600;
const AGREE: u64 = 30;

/// Which reported time to accept, given the clock now (`None`: none).
fn choose(now: u64, first: Option<u64>, second: Option<u64>) -> Option<u64> {
    let valid = |time: &u64| *time >= FLOOR;
    match (first.filter(valid), second.filter(valid)) {
        (Some(a), Some(b)) if a.abs_diff(b) <= AGREE => Some(a.max(b)),
        (Some(a), Some(b)) => [a, b]
            .into_iter()
            .filter(|time| time.abs_diff(now) <= ONE_SERVER_LIMIT)
            .min_by_key(|time| time.abs_diff(now)),
        (Some(one), None) | (None, Some(one)) => {
            (one.abs_diff(now) <= ONE_SERVER_LIMIT || now < FLOOR).then_some(one)
        }
        (None, None) => None,
    }
}

/// Asks a server and sets the clock from what it says (`choose`), waiting
/// for the result. The desktop uses `tick` instead, which never waits.
#[cfg(feature = "boot-test")]
pub fn sync() -> SyncReport {
    let mut round = Round::start(crate::time::monotonic_nanoseconds());
    loop {
        if let Some(report) = round.advance(crate::time::monotonic_nanoseconds()) {
            return report;
        }
        core::hint::spin_loop();
    }
}

#[cfg(feature = "boot-test")]
pub fn bounds_self_test() -> bool {
    let now = 1_800_000_000;
    choose(now, Some(now + 5), None) == Some(now + 5)
        && choose(now, Some(now + 10 * 365 * 86_400), None).is_none()
        && choose(now, Some(now - 3 * 86_400), Some(now + 60)) == Some(now + 60)
        && choose(now, Some(now + 9_000_000), Some(now + 9_000_010)) == Some(now + 9_000_010)
        && choose(now, Some(FLOOR - 1), None).is_none()
        && choose(0, Some(now), None) == Some(now)
        && replies_checked()
}

#[cfg(feature = "boot-test")]
fn replies_checked() -> bool {
    let nonce = [7u8; 8];
    let mut reply = [0u8; 48];
    reply[0] = 0x24;
    reply[1] = 2;
    reply[24..32].copy_from_slice(&nonce);
    reply[40..44].copy_from_slice(&((FLOOR + NTP_TO_UNIX) as u32).to_be_bytes());
    let mut forged = reply;
    forged[24] ^= 1;
    let mut kiss = reply;
    kiss[1] = 0;
    let mut client = reply;
    client[0] = 0x23;
    read_reply(&reply, &nonce) == Some(FLOOR)
        && read_reply(&forged, &nonce).is_none()
        && read_reply(&kiss, &nonce).is_none()
        && read_reply(&client, &nonce).is_none()
        && read_reply(&reply[..43], &nonce).is_none()
        && read_reply(&[], &nonce).is_none()
}

/// B3: a whole sync run one step at a time, as the desktop runs it. Returns
/// the slowest step in nanoseconds and whether the round ended.
#[cfg(feature = "boot-test")]
pub fn steps_self_test() -> (u64, bool) {
    let clock = crate::time::monotonic_nanoseconds;
    let started = clock();
    let mut round = Round::start(started);
    let mut slowest = clock().saturating_sub(started);
    let deadline = started.saturating_add(10_000_000_000);
    loop {
        let before = clock();
        let report = round.advance(before);
        slowest = slowest.max(clock().saturating_sub(before));
        if report.is_some() {
            return (slowest, true);
        }
        if clock() >= deadline {
            return (slowest, false);
        }
        core::hint::spin_loop();
    }
}

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The sync `tick` is moving along, if one is under way.
static ROUND: crate::sync::TicketLock<Option<Round>> = crate::sync::TicketLock::new(None);
static NEXT_ATTEMPT_NS: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU32 = AtomicU32::new(0);

/// Called from the desktop loop: syncs a while after start-up (once the
/// network is up), then every six hours; a failed try backs off. Each call
/// only checks for answers, so the desktop never waits on the network.
pub fn tick(now_ns: u64) {
    let mut round = ROUND.lock();
    if !crate::settings::ntp_enabled() || !net::is_ready() {
        *round = None;
        return;
    }
    if let Some(active) = round.as_mut() {
        if let Some(report) = active.advance(now_ns) {
            *round = None;
            schedule(&report, now_ns);
        }
        return;
    }
    let next = NEXT_ATTEMPT_NS.load(Ordering::Relaxed);
    if next == 0 {
        NEXT_ATTEMPT_NS.store(now_ns + 12_000_000_000, Ordering::Relaxed);
        return;
    }
    if now_ns >= next {
        *round = Some(Round::start(now_ns));
    }
}

fn schedule(report: &SyncReport, now_ns: u64) {
    let delay = if report.synced {
        FAILURES.store(0, Ordering::Relaxed);
        6 * 3600 * 1_000_000_000u64
    } else {
        let failures = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
        60_000_000_000u64 * (1 << failures.min(5))
    };
    NEXT_ATTEMPT_NS.store(now_ns + delay, Ordering::Relaxed);
}
