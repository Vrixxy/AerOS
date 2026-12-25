//! Timers and alarms, set in Spotlight ("timer 10", "5 min", "alarm 7:30").
//! They are kept over a restart and ring until someone touches the computer.

use super::*;

const PATH: &str = "/data/TIMERS.DAT";
const MAGIC: &[u8; 8] = b"AERTIM01";
pub(super) const MOST: usize = 6;
const LABEL: usize = 32;
const DAY: u64 = 86_400;
const RINGS: u8 = 20;
const RING_EVERY_NS: u64 = 3_000_000_000;
/// A time server puts the clock right within this, if there is one: Windows
/// leaves it an hour or more off.
const CLOCK_WAIT_NS: u64 = 60_000_000_000;
/// Over for longer than this when AerOS starts: said, but not rung.
const LATE: u64 = 60;

type Label = shell::Text<LABEL>;
pub(super) type Line = shell::Text<96>;

/// What was typed: a timer of so many seconds, or an alarm at a minute of the
/// day.
#[derive(Clone, Copy)]
pub(super) struct Wish {
    seconds: u32,
    alarm: Option<u16>,
    label: Label,
}

#[derive(Clone, Copy)]
struct Timer {
    /// When it is over, in Unix seconds.
    at: u64,
    /// The timer's length; 0 for an alarm.
    seconds: u32,
    label: Label,
    /// Started since AerOS did (not from the file).
    here: bool,
}

pub(super) struct Timers {
    list: Vec<Timer>,
    read: bool,
    /// The last look: the Unix time, the running time, how often the clock
    /// had been set.
    clock: (u64, u64, u32),
    since_ns: u64,
    rings: u8,
    ring_ns: u64,
    rang_ns: u64,
    /// The second the running ones were last shown at.
    shown: u64,
    /// Written to the file (not in the self test).
    keep: bool,
}

pub(super) static TIMERS: crate::sync::TicketLock<Timers> = crate::sync::TicketLock::new(Timers {
    list: Vec::new(),
    read: false,
    clock: (0, 0, 0),
    since_ns: 0,
    rings: 0,
    ring_ns: 0,
    rang_ns: 0,
    shown: 0,
    keep: true,
});

/// The digits `text` begins with (as many as `most`), and what follows.
fn digits(text: &str, most: usize) -> Option<(u32, &str)> {
    let count = text.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 || count > most {
        return None;
    }
    Some((text.get(..count)?.parse().ok()?, text.get(count..)?))
}

/// The letters `text` begins with, and what follows.
fn word(text: &str) -> (&str, &str) {
    let count = text.bytes().take_while(u8::is_ascii_alphabetic).count();
    text.split_at(count)
}

fn unit(word: &str) -> Option<u64> {
    const UNITS: [(u64, &[&str]); 3] = [
        (1, &["s", "sec", "secs", "second", "seconds"]),
        (60, &["m", "min", "mins", "minute", "minutes"]),
        (3_600, &["h", "hr", "hrs", "hour", "hours"]),
    ];
    UNITS
        .iter()
        .find(|(_, names)| names.iter().any(|name| name.eq_ignore_ascii_case(word)))
        .map(|(seconds, _)| *seconds)
}

/// "1 h 30 min", "90s"; with `short` also "10" (minutes) and "1:30".
fn duration(mut text: &str, short: bool) -> Option<(u32, &str)> {
    let mut total = 0u64;
    let mut any = false;
    while let Some((number, after)) = digits(text.trim_start(), 5) {
        let first = short && !core::mem::replace(&mut any, true);
        let (name, rest) = word(after.trim_start());
        if let Some(seconds) = unit(name) {
            total += u64::from(number) * seconds;
            text = rest;
            continue;
        }
        if first {
            total = u64::from(number) * 60;
            text = after;
            if let Some(rest) = after.strip_prefix(':') {
                let (seconds, rest) = digits(rest, 2).filter(|(seconds, _)| *seconds < 60)?;
                total += u64::from(seconds);
                text = rest;
            }
        }
        break;
    }
    let apart = text.chars().next().is_none_or(char::is_whitespace);
    (apart && (1..=DAY).contains(&total)).then_some((total as u32, text.trim_start()))
}

/// "7", "7:30", "19:45", "7:30 pm".
fn clock(typed: &str) -> Option<(u16, &str)> {
    let (hour, mut text) = digits(typed.trim_start(), 2)?;
    let mut minute = 0;
    if let Some(rest) = text.strip_prefix(':') {
        (minute, text) = digits(rest, 2)?;
    }
    let (name, rest) = word(text.trim_start());
    let half = ["am", "pm"]
        .iter()
        .position(|half| name.eq_ignore_ascii_case(half));
    let hour = match half {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some(half) => hour % 12 + 12 * half as u32,
        None => hour,
    };
    if half.is_some() {
        text = rest;
    }
    let apart = text.chars().next().is_none_or(char::is_whitespace);
    (apart && hour < 24 && minute < 60).then_some(((hour * 60 + minute) as u16, text.trim_start()))
}

/// A timer or an alarm, if that is what was typed.
pub(super) fn parse(typed: &str) -> Option<Wish> {
    let typed = typed.trim();
    let (first, rest) = word(typed);
    let rest = rest.trim_start();
    let (small, after) = word(rest);
    let rest = if ["at", "for", "in"]
        .iter()
        .any(|w| small.eq_ignore_ascii_case(w))
    {
        after
    } else {
        rest
    };
    let (seconds, alarm, name) = if first.eq_ignore_ascii_case("alarm") {
        let (minute, name) = clock(rest)?;
        (0, Some(minute), name)
    } else if first.eq_ignore_ascii_case("timer") {
        let (seconds, name) = duration(rest, true)?;
        (seconds, None, name)
    } else {
        let (seconds, name) = duration(typed, false)?;
        if !name.is_empty() && !name.eq_ignore_ascii_case("timer") {
            return None;
        }
        (seconds, None, "")
    };
    let mut label = Label::new();
    for letter in name.chars().filter(|letter| !letter.is_control()) {
        let mut bytes = [0u8; 4];
        let letter = letter.encode_utf8(&mut bytes);
        if label.as_str().len() + letter.len() > LABEL || !label.push_str_checked(letter) {
            break;
        }
    }
    Some(Wish {
        seconds,
        alarm,
        label,
    })
}

/// "1 h 30 min", "45 s".
fn write_span(out: &mut Line, seconds: u32) {
    let parts = [
        (seconds / 3_600, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let mut gap = "";
    for (count, name) in parts.into_iter().filter(|(count, _)| *count != 0) {
        let _ = write!(out, "{gap}{count} {name}");
        gap = " ";
    }
}

/// The time on the clock at `unix`, with "tomorrow" when it is.
fn write_clock(out: &mut Line, unix: u64) {
    let shift = |unix: u64| {
        let zone = crate::rtc::timezone_index();
        let minutes = crate::timezone::offset_minutes(zone, unix);
        (unix as i64).saturating_add(i64::from(minutes) * 60).max(0) as u64
    };
    let local = shift(unix);
    let today = shift(crate::rtc::unix_seconds()) / DAY;
    let _ = write!(out, "{:02}:{:02}", local / 3_600 % 24, local / 60 % 60);
    if local / DAY == today + 1 {
        let _ = out.write_str(" tomorrow");
    }
}

/// The next time the clock shows `minute` of the day after `now`, summer time
/// counted as it will be then.
fn next_at(minute: u16, now: u64, zone: usize) -> u64 {
    let offset = |unix: u64| i64::from(crate::timezone::offset_minutes(zone, unix)) * 60;
    let today = (now as i64).saturating_add(offset(now)).max(0) as u64 / DAY;
    (0..3)
        .map(|day| {
            let local = ((today + day) * DAY + u64::from(minute) * 60) as i64;
            let guess = local.saturating_sub(offset(now)).max(0) as u64;
            local.saturating_sub(offset(guess)).max(0) as u64
        })
        .find(|at| *at > now)
        .unwrap_or(now + DAY)
}

impl Wish {
    fn timer(&self, now: u64) -> Timer {
        Timer {
            at: match self.alarm {
                Some(minute) => next_at(minute, now, crate::rtc::timezone_index()),
                None => now.saturating_add(u64::from(self.seconds)),
            },
            seconds: self.seconds,
            label: self.label,
            here: true,
        }
    }

    pub(super) fn describe(&self, out: &mut Line) {
        if self.alarm.is_some() {
            let _ = out.write_str("Alarm: ");
            write_clock(out, self.timer(crate::rtc::unix_seconds()).at);
        } else {
            let _ = out.write_str("Timer: ");
            write_span(out, self.seconds);
        }
        if !self.label.as_str().is_empty() {
            let _ = write!(out, ", {}", self.label.as_str());
        }
    }

    pub(super) fn start(&self) {
        let timer = self.timer(crate::rtc::unix_seconds());
        let mut timers = TIMERS.lock();
        if timers.list.len() >= MOST {
            drop(timers);
            crate::notify::push(
                1,
                "Too many timers",
                "Stop one first: type timer in search.",
            );
            return;
        }
        timers.list.push(timer);
        timers.list.sort_by_key(|timer| timer.at);
        timers.save();
        drop(timers);
        let mut body = Line::new();
        if timer.seconds != 0 {
            write_span(&mut body, timer.seconds);
            let _ = body.write_str(", until ");
        } else {
            let _ = body.write_str("Set for ");
        }
        write_clock(&mut body, timer.at);
        let _ = body.write_str(". Type timer in search to stop it.");
        crate::notify::push(1, timer.kind(), body.as_str());
    }
}

impl Timer {
    fn kind(&self) -> &'static str {
        if self.seconds == 0 { "Alarm" } else { "Timer" }
    }
}

fn encode(list: &[Timer]) -> Vec<u8> {
    let mut out = Vec::from(MAGIC.as_slice());
    out.push(list.len().min(MOST) as u8);
    for timer in list.iter().take(MOST) {
        out.extend_from_slice(&timer.at.to_le_bytes());
        out.extend_from_slice(&timer.seconds.to_le_bytes());
        out.push(timer.label.as_str().len() as u8);
        out.extend_from_slice(timer.label.as_str().as_bytes());
    }
    out
}

/// Reads the file (it came from disk): what is whole and possible counts.
fn decode(bytes: &[u8]) -> Vec<Timer> {
    fn take<'a>(rest: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let (part, after) = rest.split_at_checked(count)?;
        *rest = after;
        Some(part)
    }
    fn one(rest: &mut &[u8]) -> Option<Timer> {
        let at = u64::from_le_bytes(take(rest, 8)?.try_into().ok()?);
        let seconds = u32::from_le_bytes(take(rest, 4)?.try_into().ok()?);
        let length = usize::from(*take(rest, 1)?.first()?);
        let text = core::str::from_utf8(take(rest, length)?).ok()?;
        let mut label = Label::new();
        let fits = length <= LABEL && !text.chars().any(char::is_control);
        (fits && label.push_str_checked(text) && u64::from(seconds) <= DAY && at < 1 << 40)
            .then_some(Timer {
                at,
                seconds,
                label,
                here: false,
            })
    }
    let mut list = Vec::new();
    let Some(mut rest) = bytes.strip_prefix(MAGIC.as_slice()) else {
        return list;
    };
    let count =
        take(&mut rest, 1).map_or(0, |count| usize::from(count.first().copied().unwrap_or(0)));
    for _ in 0..count.min(MOST) {
        let Some(timer) = one(&mut rest) else {
            break;
        };
        list.push(timer);
    }
    list
}

impl Timers {
    fn save(&self) {
        if !self.keep {
            return;
        }
        if let Ok(descriptor) = vfs::open_file(PATH, true, false, true, 0o600, true) {
            let _ = vfs::write(descriptor, &encode(&self.list), false);
            let _ = vfs::close(descriptor);
        }
    }

    /// Takes the ones that are over by `now` out of the list; those from the
    /// file only once the clock can be trusted (`settled`).
    fn over(&mut self, now: u64, settled: bool) -> Vec<Timer> {
        let (over, left) = self
            .list
            .iter()
            .partition(|timer| timer.at <= now && (settled || timer.here));
        self.list = left;
        over
    }

    /// The clock was put right: what is left of a running timer stays the
    /// same, an alarm keeps its time of the day. (After sleep the clock is
    /// ahead without having been set: that time did go by.)
    fn follow_clock(&mut self, now: u64, now_ns: u64, sets: u32) {
        let (unix, ns, before) = core::mem::replace(&mut self.clock, (now, now_ns, sets));
        let expected = unix.saturating_add(now_ns.saturating_sub(ns) / 1_000_000_000);
        if ns == 0 || sets == before || now.abs_diff(expected) <= 2 {
            return;
        }
        for timer in &mut self.list {
            if timer.here && timer.seconds != 0 {
                timer.at = timer.at.saturating_add(now).saturating_sub(expected);
            }
        }
        self.list.sort_by_key(|timer| timer.at);
        self.save();
    }

    pub(super) fn count(&self) -> usize {
        self.list.len()
    }

    /// A second has gone by for those that are shown running.
    pub(super) fn moved_on(&mut self) -> bool {
        let now = crate::rtc::unix_seconds();
        core::mem::replace(&mut self.shown, now) != now && !self.list.is_empty()
    }

    /// "Stop timer: Tea, 4:32 left".
    pub(super) fn describe(&self, index: usize, out: &mut Line) {
        let Some(timer) = self.list.get(index) else {
            return;
        };
        if timer.seconds == 0 {
            let _ = out.write_str("Stop alarm: ");
        } else {
            let _ = out.write_str("Stop timer: ");
        }
        if !timer.label.as_str().is_empty() {
            let _ = write!(out, "{}, ", timer.label.as_str());
        }
        if timer.seconds == 0 {
            write_clock(out, timer.at);
            return;
        }
        let left = timer.at.saturating_sub(crate::rtc::unix_seconds());
        if left >= 3_600 {
            let _ = write!(out, "{}:", left / 3_600);
            let _ = write!(out, "{:02}:{:02} left", left / 60 % 60, left % 60);
        } else {
            let _ = write!(out, "{}:{:02} left", left / 60, left % 60);
        }
    }

    pub(super) fn stop(&mut self, index: usize) {
        if index < self.list.len() {
            self.list.remove(index);
            self.save();
        }
    }
}

impl DesktopState {
    /// Rings what is over. True when the screen shall wake for it.
    pub(super) fn timers_tick(&mut self, now_ns: u64, last_input_ns: u64) -> bool {
        // Someone who signed in with the duress PIN learns nothing of them.
        if self.screen == Screen::Desktop && decoy() {
            return false;
        }
        let now = crate::rtc::unix_seconds();
        let mut timers = TIMERS.lock();
        if !timers.read {
            if self.screen != Screen::Desktop {
                return false;
            }
            timers.read = true;
            timers.since_ns = now_ns;
            let mut bytes = [0u8; 9 + MOST * (13 + LABEL)];
            if let Ok(length) = shell::read_file(PATH, &mut bytes) {
                let mut kept = decode(bytes.get(..length).unwrap_or(&[]));
                kept.append(&mut timers.list);
                kept.sort_by_key(|timer| timer.at);
                kept.truncate(MOST);
                timers.list = kept;
            }
        }
        let sets = crate::rtc::clock_sets();
        timers.follow_clock(now, now_ns, sets);
        let settled = sets != 0 || now_ns.saturating_sub(timers.since_ns) > CLOCK_WAIT_NS;
        let over = timers.over(now, settled);
        if !over.is_empty() {
            timers.save();
        }
        let mut rings = false;
        for timer in &over {
            let late = now.saturating_sub(timer.at) > LATE;
            let mut body = Line::new();
            if !timer.label.as_str().is_empty() {
                let _ = write!(body, "{}. ", timer.label.as_str());
            }
            if late {
                let _ = body.write_str("It was over while AerOS was off: ");
                write_clock(&mut body, timer.at);
            } else if timer.seconds == 0 {
                let _ = body.write_str("It is ");
                write_clock(&mut body, timer.at);
            } else {
                let _ = body.write_str("Time's up: ");
                write_span(&mut body, timer.seconds);
            }
            crate::notify::push(1, timer.kind(), body.as_str());
            rings |= !late;
        }
        if rings {
            timers.rings = RINGS;
            timers.ring_ns = now_ns;
            timers.rang_ns = now_ns;
        } else if timers.rings > 0 && last_input_ns > timers.rang_ns {
            timers.rings = 0;
        }
        if timers.rings > 0 && now_ns >= timers.ring_ns {
            timers.rings -= 1;
            timers.ring_ns = now_ns.saturating_add(RING_EVERY_NS);
            drop(timers);
            // Also with "do not disturb": this one was asked for.
            if rings {
                self.notice_arrived(now_ns);
            } else {
                self.notice_stays(now_ns);
            }
        }
        rings
    }
}

/// What people type is understood, alarms land on the right day in summer and
/// winter, the file comes back whole and a damaged one does no harm.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test(rng: &mut dyn FnMut() -> u64) -> bool {
    let timer = |typed: &str| parse(typed).map(|wish| (wish.seconds, wish.alarm));
    let reads = timer("timer 10") == Some((600, None))
        && timer("Timer for 1h 30m") == Some((5_400, None))
        && timer("timer 1:30") == Some((90, None))
        && timer("90 s") == Some((90, None))
        && timer("5 minutes timer") == Some((300, None))
        && timer("alarm 7:30") == Some((0, Some(450)))
        && timer("alarm at 7 pm") == Some((0, Some(1_140)))
        && timer("alarm 12am") == Some((0, Some(0)))
        && parse("timer 4 min green tea").is_some_and(|wish| wish.label.as_str() == "green tea");
    let refuses = [
        "",
        "timer",
        "10",
        "5 minions",
        "timer 0",
        "alarm 25",
        "alarm 7:75",
        "5 min abs",
        "timer 99999 h",
        "alarm 13 pm",
        "1:30",
        "3 mice",
        "timer x",
    ]
    .iter()
    .all(|typed| parse(typed).is_none());
    // Berlin or the like: any zone where summer time begins at 1:00 UTC on
    // 2027-03-28 (Unix 1806195600).
    const CHANGE: u64 = 1_806_195_600;
    let offset = crate::timezone::offset_minutes;
    let zone = (0..crate::timezone::ZONES.len())
        .find(|&zone| offset(zone, CHANGE - 60) == 60 && offset(zone, CHANGE + 60) == 120);
    let summer = zone.is_some_and(|zone| {
        // Set at 22:00 the evening before for 7:30: 8.5 hours later, not 9.5.
        let evening = CHANGE - 4 * 3_600;
        next_at(450, evening, zone) == evening + 8 * 3_600 + 1_800
            && next_at(22 * 60, evening, zone) == evening + 23 * 3_600
            && next_at(22 * 60 + 1, evening, zone) == evening + 60
    });
    let mut timers = Timers {
        list: Vec::new(),
        read: true,
        clock: (0, 0, 0),
        since_ns: 0,
        rings: 0,
        ring_ns: 0,
        rang_ns: 0,
        shown: 0,
        keep: false,
    };
    for typed in ["timer 10 tea", "alarm 6:15", "timer 2 min"] {
        timers
            .list
            .extend(parse(typed).map(|wish| wish.timer(1_000_000)));
    }
    timers.list.sort_by_key(|timer| timer.at);
    let blob = encode(&timers.list);
    let back = decode(&blob);
    let kept = back.len() == 3 && encode(&back) == blob;
    let over = timers.over(1_000_000 + 599, false);
    let mut rings = over.len() == 1 && over[0].seconds == 120;
    // The clock jumps an hour ahead: the tea still takes its ten minutes.
    let alarm = timers.list.last().map(|timer| timer.at);
    timers.follow_clock(1_000_000, 1_000_000_000, 0);
    timers.follow_clock(1_003_605, 6_000_000_000, 1);
    rings &= timers.over(1_003_600 + 599, true).is_empty()
        && timers.list.last().map(|timer| timer.at) == alarm;
    // Five minutes of sleep count.
    timers.follow_clock(1_003_905, 6_000_000_000, 1);
    rings &= timers
        .over(1_003_600 + 600, true)
        .first()
        .map(|timer| timer.label.as_str())
        == Some("tea");
    timers.list = decode(&blob);
    rings &= timers.over(2_000_000, false).is_empty() && timers.over(2_000_000, true).len() == 3;
    let mut survived = decode(b"").is_empty() && decode(b"AERTIM01").is_empty();
    let mut scratch = blob.clone();
    for _ in 0..2_000 {
        scratch.copy_from_slice(&blob);
        for _ in 0..1 + rng() % 4 {
            let at = rng() as usize % scratch.len().max(1);
            scratch[at] = rng() as u8;
        }
        let cut = scratch.len() - rng() as usize % 8;
        let list = decode(&scratch[..cut]);
        survived &= list.len() <= MOST && encode(&list).len() <= 9 + MOST * (13 + LABEL);
    }
    let ok = reads && refuses && summer && kept && rings && survived;
    serial::format(format_args!(
        "AEROS_TIMERS reads={reads} refuses={refuses} summer_time={summer} kept={kept} rings={rings} fuzz={survived} verified={ok}\n"
    ));
    ok
}
