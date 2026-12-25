//! One audio output for the desktop: Intel HD Audio when present, otherwise
//! AC'97. The music player only talks to this module.

use crate::{ac97, hda};
use core::sync::atomic::{AtomicI16, AtomicU64, Ordering};

pub fn play_song(song: usize) {
    if hda::ready() {
        hda::play_song(song);
    } else {
        ac97::play_song(song);
    }
}

pub fn play_effect(effect: crate::sfx::Effect) {
    if hda::ready() {
        hda::play_effect(effect);
    } else {
        ac97::play_effect(effect);
    }
}

pub fn stop() {
    hda::stop();
    ac97::stop();
}

pub fn resume() {
    if hda::ready() {
        hda::resume();
    } else {
        ac97::resume();
    }
}

/// Sound at its own level, the most any volume gives.
pub const FULL: i32 = 4096;

/// The volume slider as a level out of `FULL`. Ears hear ratios, so it is
/// squared: every step sounds alike, and half way is about -12 dB.
pub const fn level(percent: u8) -> i32 {
    let percent = if percent > 100 { 100 } else { percent as i32 };
    let level = FULL * percent * percent / 10_000;
    if percent > 0 && level == 0 { 1 } else { level }
}

pub fn set_volume(percent: u8) {
    hda::set_level(level(percent));
    ac97::set_level(level(percent));
}

/// AEROS_VOLUME: 100 leaves sound as it is, mute is silence for system sounds
/// too, and every step up is louder.
#[cfg(feature = "boot-test")]
pub fn volume_self_test() -> bool {
    let full = level(100) == FULL && level(255) == FULL;
    let rises = (1..=100u8).all(|at| level(at) >= level(at - 1) && level(at) > 0);
    let even = level(50) * 4 == FULL;
    let heard = |level: i32| {
        crate::sfx::start(crate::sfx::Effect::AeroOpen);
        let mut out = [0i16; 4096];
        crate::sfx::mix(&mut out, level);
        let _ = crate::sfx::stop();
        out.iter().map(|sample| i32::from(*sample).abs()).max()
    };
    let silent = level(0) == 0 && heard(0) == Some(0) && heard(FULL) > Some(0);
    let verified = full && rises && even && silent;
    crate::serial::format(format_args!(
        "AEROS_VOLUME full={full} rises={rises} even={even} silent={silent} verified={verified}\n"
    ));
    verified
}

pub fn pump() {
    hda::pump();
    ac97::pump();
}

/// Sound from the Linux guest's virtio sound card (48 kHz 16-bit stereo,
/// interleaved), one ring per guest stream (each Linux app playing gets
/// its own), mixed together into the output. Each stream is paced by its
/// ring: a period is taken only while less than `GUEST_SOFT` samples wait,
/// which keeps Linux sound close to real time.
pub const GUEST_STREAMS: usize = 4;
const GUEST_CAPACITY: usize = 16_384;
const GUEST_SOFT: usize = 4_096;

struct GuestRing {
    data: [i16; GUEST_CAPACITY],
    read: usize,
    len: usize,
    active: bool,
}

impl GuestRing {
    const EMPTY: Self = Self {
        data: [0; GUEST_CAPACITY],
        read: 0,
        len: 0,
        active: false,
    };
}

struct GuestMixer {
    rings: [GuestRing; GUEST_STREAMS],
    mixed: u64,
}

static GUEST_MISSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

static GUEST: crate::sync::TicketLock<GuestMixer> = crate::sync::TicketLock::new(GuestMixer {
    rings: [GuestRing::EMPTY; GUEST_STREAMS],
    mixed: 0,
});

/// Samples waiting (all streams), samples mixed so far, mixes skipped on a
/// busy lock.
pub fn guest_stats() -> (usize, u64, u64) {
    let mixer = GUEST.lock();
    (
        mixer.rings.iter().map(|ring| ring.len).sum(),
        mixer.mixed,
        GUEST_MISSES.load(Ordering::Relaxed),
    )
}

/// Samples stream `stream` may send now (0 while enough is already waiting).
pub fn guest_room(stream: usize) -> usize {
    let mixer = GUEST.lock();
    match mixer.rings.get(stream) {
        Some(ring) if ring.len < GUEST_SOFT => GUEST_CAPACITY - ring.len,
        _ => 0,
    }
}

/// The largest period the guest's card will wait for room to take whole.
pub fn guest_period_limit() -> usize {
    GUEST_CAPACITY - GUEST_SOFT
}

pub fn guest_push(stream: usize, samples: &[i16]) {
    let mut mixer = GUEST.lock();
    let Some(ring) = mixer.rings.get_mut(stream) else {
        return;
    };
    for &sample in samples {
        if ring.len >= GUEST_CAPACITY {
            break;
        }
        let at = (ring.read + ring.len) % GUEST_CAPACITY;
        ring.data[at] = sample;
        ring.len += 1;
    }
}

/// A guest stream started playing: the output stream runs from now on.
pub fn guest_start(stream: usize) {
    if let Some(ring) = GUEST.lock().rings.get_mut(stream) {
        ring.active = true;
    }
    hda::guest_started();
}

/// A guest stream stopped (what it already sent still plays out).
pub fn guest_stop(stream: usize) {
    if let Some(ring) = GUEST.lock().rings.get_mut(stream) {
        ring.active = false;
    }
}

/// Whether a Linux app is playing sound right now.
pub fn guest_playing() -> bool {
    GUEST
        .lock()
        .rings
        .iter()
        .any(|ring| ring.active || ring.len > 0)
}

/// Adds waiting guest sound into `out` at `volume` out of `FULL`; true while the
/// guest is playing (so the stream stays on). Never waits: from the timer
/// interrupt a busy lock just adds nothing this time.
pub fn guest_mix(out: &mut [i16], volume: i32) -> bool {
    let gain = volume.clamp(0, FULL);
    let guest = guest_take(out, gain);
    let voice = voice_take(out, gain);
    guest || voice
}

fn guest_take(out: &mut [i16], gain: i32) -> bool {
    let Some(mut mixer) = GUEST.try_lock() else {
        GUEST_MISSES.fetch_add(1, Ordering::Relaxed);
        return true;
    };
    let mut playing = false;
    let mut mixed = 0u64;
    for ring in mixer.rings.iter_mut() {
        let take = ring.len.min(out.len());
        for slot in out.iter_mut().take(take) {
            let sample = i32::from(ring.data[ring.read]) * gain / FULL;
            *slot = (i32::from(*slot) + sample).clamp(-32_768, 32_767) as i16;
            ring.read = (ring.read + 1) % GUEST_CAPACITY;
        }
        ring.len -= take;
        mixed += take as u64;
        playing |= ring.active || take > 0;
    }
    mixer.mixed = mixer.mixed.saturating_add(mixed);
    playing
}

/// Aero's voice (Iris): 48 kHz stereo. The desktop writes it and the sound
/// card's fill reads it without a lock, so a timer tick never plays a gap.
const VOICE_CAPACITY: usize = 48_000 * 2 * 4;
static VOICE_DATA: [AtomicI16; VOICE_CAPACITY] = [const { AtomicI16::new(0) }; VOICE_CAPACITY];
/// Samples ever written and ever played; what waits is the difference.
static VOICE_WRITTEN: AtomicU64 = AtomicU64::new(0);
static VOICE_PLAYED: AtomicU64 = AtomicU64::new(0);
/// Set by `voice_clear`: the player skips up to here (`NO_SKIP`: nothing to skip).
static VOICE_SKIP_TO: AtomicU64 = AtomicU64::new(NO_SKIP);
const NO_SKIP: u64 = u64::MAX;
/// 24 kHz samples received and 48 kHz stereo samples mixed, for AERO.LOG.
static VOICE_IN: AtomicU64 = AtomicU64::new(0);
static VOICE_OUT: AtomicU64 = AtomicU64::new(0);

/// (samples received, samples mixed) since the last call.
pub fn voice_counts() -> (u64, u64) {
    (
        VOICE_IN.swap(0, Ordering::Relaxed),
        VOICE_OUT.swap(0, Ordering::Relaxed),
    )
}
/// Writers take turns; holds the last 24 kHz sample, for the one between it and the next.
static VOICE_WRITER: crate::sync::TicketLock<i16> = crate::sync::TicketLock::new(0);

/// Samples written but not yet played (a pending clear counts as played).
fn voice_waiting() -> u64 {
    let skip = VOICE_SKIP_TO.load(Ordering::Acquire);
    let mut played = VOICE_PLAYED.load(Ordering::Acquire);
    if skip != NO_SKIP {
        played = played.max(skip);
    }
    VOICE_WRITTEN.load(Ordering::Acquire).saturating_sub(played)
}

/// Mixes waiting voice into `out`; true if there was any. Only the sound
/// card's fill calls this, under its own lock, so there is one reader.
fn voice_take(out: &mut [i16], gain: i32) -> bool {
    let skip = VOICE_SKIP_TO.swap(NO_SKIP, Ordering::AcqRel);
    let mut played = VOICE_PLAYED.load(Ordering::Relaxed);
    if skip != NO_SKIP {
        played = played.max(skip);
    }
    let written = VOICE_WRITTEN.load(Ordering::Acquire);
    let take = written.saturating_sub(played).min(out.len() as u64) as usize;
    for slot in out.iter_mut().take(take) {
        let index = (played % VOICE_CAPACITY as u64) as usize;
        let value = VOICE_DATA
            .get(index)
            .map_or(0, |cell| cell.load(Ordering::Relaxed));
        let sample = i32::from(value) * gain / FULL;
        *slot = (i32::from(*slot) + sample).clamp(-32_768, 32_767) as i16;
        played += 1;
    }
    VOICE_PLAYED.store(played, Ordering::Release);
    VOICE_OUT.fetch_add(take as u64, Ordering::Relaxed);
    take > 0
}

/// Where the voice is: (samples ever written, samples ever played). Text that
/// came when the first was `n` belongs on screen once the second reaches it.
pub fn voice_position() -> (u64, u64) {
    let written = VOICE_WRITTEN.load(Ordering::Acquire);
    (written, written - voice_waiting().min(written))
}

/// Room for this many more 24 kHz samples of Aero's voice.
pub fn voice_room() -> usize {
    let waiting = usize::try_from(voice_waiting()).unwrap_or(VOICE_CAPACITY);
    VOICE_CAPACITY.saturating_sub(waiting) / 4
}

/// Adds 24 kHz mono samples of Aero's voice (doubled to 48 kHz stereo);
/// what doesn't fit is dropped (`voice_room` says how much does).
pub fn voice_push(samples: &[i16]) {
    // Only HD Audio plays the voice; elsewhere it would wait for ever.
    if !hda::ready() {
        return;
    }
    // Only a voice starting from silence may need the stream turned on.
    if voice_write(samples) {
        hda::guest_started();
    }
}

/// Writes into the ring; true if it was silent before.
fn voice_write(samples: &[i16]) -> bool {
    if samples.is_empty() {
        return false;
    }
    let mut last = VOICE_WRITER.lock();
    let waiting = voice_waiting().min(VOICE_CAPACITY as u64);
    let mut written = VOICE_WRITTEN.load(Ordering::Relaxed);
    let mut room = VOICE_CAPACITY as u64 - waiting;
    for &sample in samples {
        if room < 4 {
            break;
        }
        let between = ((i32::from(*last) + i32::from(sample)) / 2) as i16;
        for value in [between, between, sample, sample] {
            let index = (written % VOICE_CAPACITY as u64) as usize;
            if let Some(cell) = VOICE_DATA.get(index) {
                cell.store(value, Ordering::Relaxed);
            }
            written += 1;
        }
        room -= 4;
        *last = sample;
    }
    VOICE_IN.fetch_add(samples.len() as u64, Ordering::Relaxed);
    VOICE_WRITTEN.store(written, Ordering::Release);
    waiting == 0
}

/// The voice comes out of the mixer exactly as written, doubled to 48 kHz
/// stereo, and a clear drops what waits. The sound card is held meanwhile so
/// its fill can't take the samples first.
#[cfg(feature = "boot-test")]
pub fn voice_self_test() -> bool {
    hda::while_held(|| {
        voice_clear();
        voice_write(&[100, 300, -200]);
        let mut out = [0i16; 16];
        let mixed = voice_take(&mut out, FULL);
        let expected = [
            50, 50, 100, 100, 200, 200, 300, 300, 50, 50, -200, -200, 0, 0, 0, 0,
        ];
        let drained = voice_waiting() == 0;
        voice_write(&[1000; 8]);
        voice_clear();
        let mut rest = [0i16; 8];
        let cleared = !voice_take(&mut rest, FULL) && rest == [0; 8];
        voice_clear();
        mixed && out == expected && drained && cleared
    })
}

/// Aero stops talking at once.
pub fn voice_clear() {
    let mut last = VOICE_WRITER.lock();
    VOICE_SKIP_TO.store(VOICE_WRITTEN.load(Ordering::Acquire), Ordering::Release);
    *last = 0;
}

/// Whether Aero is still talking.
#[cfg(feature = "boot-test")]
pub fn voice_playing() -> bool {
    voice_waiting() > 0
}

/// Timer tick (bootstrap processor) and the guest sound card's poll: keeps
/// the output fed even while the desktop is busy drawing.
pub fn tick() {
    hda::try_pump();
    crate::acp_mic::try_pump();
}

#[cfg(feature = "boot-test")]
pub fn guest_test_reset() {
    let mut mixer = GUEST.lock();
    for ring in mixer.rings.iter_mut() {
        ring.read = 0;
        ring.len = 0;
    }
}

#[cfg(feature = "boot-test")]
pub fn guest_test_take(stream: usize, out: &mut [i16]) -> usize {
    let mut mixer = GUEST.lock();
    let Some(ring) = mixer.rings.get_mut(stream) else {
        return 0;
    };
    let take = ring.len.min(out.len());
    for slot in out.iter_mut().take(take) {
        *slot = ring.data[ring.read];
        ring.read = (ring.read + 1) % GUEST_CAPACITY;
    }
    ring.len -= take;
    take
}
