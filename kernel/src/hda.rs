//! Intel High Definition Audio: immediate-command verb transport, a small codec walk
//! that finds a DAC wired to an output pin, and one output stream fed from a
//! ring of buffers by the shared tone synthesiser (see `ac97::Player`).

use crate::ac97::Player;
use crate::memory::FrameAllocator;
use crate::pci::PciInventory;
use crate::sync::TicketLock;
use core::sync::atomic::{AtomicU64, Ordering};

/// Times the controller got past the filled buffers, timer ticks that found
/// the sound card busy, and the longest wait between fills (microseconds).
static LATE: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static WORST_GAP_US: AtomicU64 = AtomicU64::new(0);
static LAST_PUMP_NS: AtomicU64 = AtomicU64::new(0);
/// Buffers filled, and when `health` last read it.
static FILLED: AtomicU64 = AtomicU64::new(0);
static HEALTH_NS: AtomicU64 = AtomicU64::new(0);

const PAGE_SIZE: u64 = 4096;
const BDL_ENTRIES: usize = 8;
/// 21 ms per buffer at 48 kHz stereo; only `LEAD` buffers are filled ahead
/// of the one playing, so mixed-in sound (Linux apps) is heard quickly.
const SAMPLES_PER_BUFFER: usize = 2048;
const LEAD: usize = 3;
const BUFFER_BYTES: usize = SAMPLES_PER_BUFFER * 2;
const TIMEOUT: usize = 4_000_000;

const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0e;
const STREAM_BASE: usize = 0x80;
const STREAM_STRIDE: usize = 0x20;

#[derive(Clone, Copy)]
pub struct HdaReport {
    pub present: bool,
    pub base: u64,
    pub codecs: u32,
    pub dac: u32,
    pub pin: u32,
    pub path_found: bool,
    pub bytes_played: u32,
    pub verified: bool,
}

impl HdaReport {
    pub const EMPTY: Self = Self {
        present: false,
        base: 0,
        codecs: 0,
        dac: 0,
        pin: 0,
        path_found: false,
        bytes_played: 0,
        verified: false,
    };
}

struct HdaState {
    base: u64,
    codec: u32,
    pin_node: u32,
    dac_node: u32,
    middle_node: u32,
    stream: usize,
    bdl: u64,
    buffers: u64,
    next_fill: usize,
    ready: bool,
    playing: bool,
    stream_on: bool,
    quiet: u32,
    volume: i32,
    player: Player,
    fills: u64,
}

impl HdaState {
    const EMPTY: Self = Self {
        base: 0,
        codec: 0,
        pin_node: 0,
        dac_node: 0,
        middle_node: 0,
        stream: 0,
        bdl: 0,
        buffers: 0,
        next_fill: 0,
        ready: false,
        playing: false,
        stream_on: false,
        quiet: 0,
        volume: crate::audio::level(60),
        player: Player::new(0),
        fills: 0,
    };
}

static HDA: TicketLock<HdaState> = TicketLock::new(HdaState::EMPTY);

impl HdaState {
    /// Powers up and unmutes the output path and routes the stream to the
    /// converter (the codec forgets all of it when it is reset).
    fn route(&mut self) {
        let (pin_node, dac_node) = (self.pin_node, self.dac_node);
        let middle = (self.middle_node != 0).then_some(self.middle_node);
        // Power up and unmute the path, route the stream to the converter.
        for node in [Some(pin_node), middle, Some(dac_node)]
            .into_iter()
            .flatten()
        {
            let _ = self.verb(node, 0x705, 0);
            // Bits 1 and 2: the widget has an input, an output amplifier. One it
            // hasn't must not be written: some codecs then set the other.
            let widget = self.parameter(node, 0x09);
            if widget & (1 << 1) != 0 {
                // Index 0 and 1 (mixers/selectors).
                let full = full_step(self.amp_caps(node, INPUT_AMP));
                let _ = self.verb16(node, 0x3, 0x7000 | full);
                let _ = self.verb16(node, 0x3, 0x7100 | full);
            }
            if widget & (1 << 2) != 0 {
                // Both channels, unmuted, at the codec's own full level.
                let full = full_step(self.amp_caps(node, OUTPUT_AMP));
                let _ = self.verb16(node, 0x3, 0xb000 | full);
            }
        }
        if let Some(mid) = middle {
            // Select the converter as the mixer's input when it is a selector.
            let mut list = [0u32; 8];
            let count = self.connections(mid, &mut list);
            if let Some(index) = list[..count].iter().position(|node| *node == dac_node) {
                let _ = self.verb(mid, 0x701, index as u32);
            }
        }
        let mut list = [0u32; 8];
        let count = self.connections(pin_node, &mut list);
        let source = middle.unwrap_or(dac_node);
        if let Some(index) = list[..count].iter().position(|node| *node == source) {
            let _ = self.verb(pin_node, 0x701, index as u32);
        }
        let _ = self.verb(pin_node, 0x707, 0x40); // pin output enable
        let _ = self.verb(pin_node, 0x70c, 2); // EAPD on
        let _ = self.verb(dac_node, 0x706, 1 << 4); // stream tag 1, channel 0
        let _ = self.verb16(dac_node, 0x2, 0x0011); // 48 kHz, 16-bit, stereo
    }

    /// What a widget's amplifier can do: its own answer when it has one, else
    /// its function group's.
    fn amp_caps(&mut self, node: u32, amp: u32) -> u32 {
        let own = self.parameter(node, 0x09) & (1 << 3) != 0;
        let from = if own {
            node
        } else {
            (self.parameter(0, 0x04) >> 16) & 0xff
        };
        self.parameter(from, amp)
    }

    /// Whether every output amplifier on the path stands at its full level.
    fn at_full_level(&mut self) -> bool {
        let mut all = true;
        for node in [self.pin_node, self.middle_node, self.dac_node] {
            // Bit 2: the widget has an output amplifier.
            if node == 0 || self.parameter(node, 0x09) & (1 << 2) == 0 {
                continue;
            }
            let caps = self.amp_caps(node, OUTPUT_AMP);
            let full = full_step(caps);
            for side in [0x2000, 0] {
                // Bit 7 of the answer: muted.
                let set = self.verb16(node, 0xb, 0x8000 | side).unwrap_or(0x80) & 0xff;
                all &= set == full;
                crate::serial::format(format_args!(
                    "AEROS_HDA_AMP node={node} left={} caps={caps:08x} full={full} set={set}\n",
                    side != 0
                ));
            }
        }
        all
    }
}

const INPUT_AMP: u32 = 0x0d;
const OUTPUT_AMP: u32 = 0x12;

/// The amplifier step that leaves the sound as it is (0 dB), from its
/// capabilities: the step's number is in bits 6:0, the last step in 14:8.
const fn full_step(caps: u32) -> u32 {
    let (zero_db, last) = (caps & 0x7f, (caps >> 8) & 0x7f);
    if zero_db < last { zero_db } else { last }
}

/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn r8(base: u64, offset: usize) -> u8 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base as usize + offset) as *const u8) }
}
/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn r16(base: u64, offset: usize) -> u16 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base as usize + offset) as *const u16) }
}
/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn r32(base: u64, offset: usize) -> u32 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base as usize + offset) as *const u32) }
}
/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn w8(base: u64, offset: usize, value: u8) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base as usize + offset) as *mut u8, value) }
}
/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn w16(base: u64, offset: usize, value: u16) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base as usize + offset) as *mut u16, value) }
}
/// # Safety
/// `base + offset` is a register of the HD Audio controller's mapped BAR.
unsafe fn w32(base: u64, offset: usize, value: u32) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base as usize + offset) as *mut u32, value) }
}

fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..TIMEOUT {
        if condition() {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

impl HdaState {
    /// Sends one verb and returns the codec's 32-bit response.
    fn verb(&mut self, node: u32, verb: u32, payload: u32) -> Option<u32> {
        let command = self.codec << 28 | node << 20 | verb << 8 | payload;
        // 4-bit verbs (set format, set amp gain) carry a 16-bit payload.
        self.send(command)
    }

    fn verb16(&mut self, node: u32, verb: u32, payload: u32) -> Option<u32> {
        self.send(self.codec << 28 | node << 20 | verb << 16 | payload)
    }

    /// Sends one command through the immediate-command registers (no CORB /
    /// RIRB DMA needed) and returns the codec's response.
    fn send(&mut self, command: u32) -> Option<u32> {
        let base = self.base;
        const ICO: usize = 0x60;
        const ICI: usize = 0x64;
        const IRS: usize = 0x68;
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        if !wait_for(|| unsafe { r16(base, IRS) } & 1 == 0) {
            return None;
        }
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        unsafe {
            w16(base, IRS, 2); // clear "response valid"
            w32(base, ICO, command);
            w16(base, IRS, 1); // go
        }
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        if !wait_for(|| unsafe { r16(base, IRS) } & 3 == 2) {
            return None;
        }
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        Some(unsafe { r32(base, ICI) })
    }

    fn parameter(&mut self, node: u32, parameter: u32) -> u32 {
        self.verb(node, 0xf00, parameter).unwrap_or(0)
    }

    fn connections(&mut self, node: u32, out: &mut [u32; 8]) -> usize {
        let length_info = self.verb(node, 0xf00, 0x0e).unwrap_or(0);
        let long_form = length_info & 0x80 != 0;
        let count = (length_info & 0x7f).min(8) as usize;
        let step = if long_form { 2 } else { 4 };
        let mut found = 0;
        let mut index = 0;
        while found < count {
            let response = self.verb(node, 0xf02, index).unwrap_or(0);
            for slot in 0..step {
                if found >= count {
                    break;
                }
                let value = if long_form {
                    (response >> (slot * 16)) & 0xffff
                } else {
                    (response >> (slot * 8)) & 0xff
                };
                out[found] = value;
                found += 1;
            }
            index += step as u32;
        }
        count
    }

    fn buffer(&self, index: usize) -> *mut i16 {
        (self.buffers as usize + index * BUFFER_BYTES) as *mut i16
    }

    fn fill(&mut self, index: usize) {
        self.fills = self.fills.saturating_add(1);
        FILLED.fetch_add(1, Ordering::Relaxed);
        let samples =
            // SAFETY: one of this stream's DMA sample buffers (`SAMPLES_PER_BUFFER` samples each); callers pass `index` < the buffer count.
            unsafe { core::slice::from_raw_parts_mut(self.buffer(index), SAMPLES_PER_BUFFER) };
        if self.playing {
            let volume = self.volume;
            self.player.render(samples, volume);
        } else {
            samples.fill(0);
        }
        let guest = crate::audio::guest_mix(samples, self.volume);
        if self.playing || crate::sfx::active() || guest {
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(1);
        }
        crate::sfx::mix(samples, self.volume);
    }

    fn stop_stream(&mut self) {
        let (base, sd) = (self.base, self.stream_register());
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        unsafe { w8(base, sd, 0) };
        self.stream_on = false;
    }

    fn stream_register(&self) -> usize {
        STREAM_BASE + self.stream * STREAM_STRIDE
    }

    fn start_stream(&mut self) {
        let base = self.base;
        let sd = self.stream_register();
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        unsafe {
            // Reset the stream descriptor, then program it.
            w8(base, sd, 1);
            wait_for(|| r8(base, sd) & 1 != 0);
            w8(base, sd, 0);
            wait_for(|| r8(base, sd) & 1 == 0);
        }
        for index in 0..BDL_ENTRIES {
            if index < LEAD {
                self.fill(index);
            } else {
                // SAFETY: one of this stream's DMA sample buffers.
                unsafe { core::slice::from_raw_parts_mut(self.buffer(index), SAMPLES_PER_BUFFER) }
                    .fill(0);
            }
        }
        self.next_fill = LEAD % BDL_ENTRIES;
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        unsafe {
            w32(base, sd + 0x18, self.bdl as u32);
            w32(base, sd + 0x1c, (self.bdl >> 32) as u32);
            w32(base, sd + 0x08, (BDL_ENTRIES * BUFFER_BYTES) as u32);
            w16(base, sd + 0x0c, BDL_ENTRIES as u16 - 1);
            // 48 kHz, 16-bit, stereo.
            w16(base, sd + 0x12, 0x0011);
            // Stream tag 1 (bits 23:20 of the control word), then run.
            w8(base, sd + 0x02, 1 << 4);
            w8(base, sd, 0x02);
        }
    }

    /// Position (in ring buffers) the controller is currently playing.
    fn playing_buffer(&self) -> usize {
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        let position = unsafe { r32(self.base, self.stream_register() + 0x04) } as usize;
        (position / BUFFER_BYTES) % BDL_ENTRIES
    }

    fn pump(&mut self) {
        if !self.ready || !self.stream_on {
            return;
        }
        if !self.playing && self.quiet as usize > BDL_ENTRIES + 4 {
            self.stop_stream();
            return;
        }
        // Keep `LEAD` buffers filled ahead of the one playing; if the
        // controller got past them, start again from where it is.
        let now = crate::time::monotonic_nanoseconds();
        let before = LAST_PUMP_NS.swap(now, Ordering::Relaxed);
        if before != 0 {
            WORST_GAP_US.fetch_max(now.saturating_sub(before) / 1000, Ordering::Relaxed);
        }
        let current = self.playing_buffer();
        let mut ahead = (self.next_fill + BDL_ENTRIES - current) % BDL_ENTRIES;
        if ahead > LEAD {
            LATE.fetch_add(1, Ordering::Relaxed);
            self.next_fill = current;
            ahead = 0;
        }
        while ahead < LEAD {
            let index = self.next_fill;
            self.fill(index);
            self.next_fill = (index + 1) % BDL_ENTRIES;
            ahead += 1;
        }
        // Buffers outside the filled lead were played already: if a late
        // fill lets the controller reach them, it plays silence, not old sound.
        for step in LEAD..BDL_ENTRIES {
            let index = (current + step) % BDL_ENTRIES;
            // SAFETY: one of this stream's DMA sample buffers, not in the part being played.
            unsafe { core::slice::from_raw_parts_mut(self.buffer(index), SAMPLES_PER_BUFFER) }
                .fill(0);
        }
    }
}

pub fn pump() {
    HDA.lock().pump();
}

/// `pump` from the timer interrupt: skipped when the desktop holds the lock.
pub fn try_pump() {
    if let Some(mut state) = HDA.try_lock() {
        state.pump();
    } else {
        BUSY.fetch_add(1, Ordering::Relaxed);
    }
}

/// Runs `work` with the sound card held, so no fill runs meanwhile.
#[cfg(feature = "boot-test")]
pub fn while_held<R>(work: impl FnOnce() -> R) -> R {
    let _held = HDA.lock();
    work()
}

/// Since the last call: (late, busy, worst gap in microseconds, frames
/// played per second).
pub fn health() -> (u64, u64, u64, u64) {
    let now = crate::time::monotonic_nanoseconds();
    let since = now
        .saturating_sub(HEALTH_NS.swap(now, Ordering::Relaxed))
        .max(1);
    let frames = FILLED.swap(0, Ordering::Relaxed) * (SAMPLES_PER_BUFFER as u64 / 2);
    (
        LATE.swap(0, Ordering::Relaxed),
        BUSY.swap(0, Ordering::Relaxed),
        WORST_GAP_US.swap(0, Ordering::Relaxed),
        frames.saturating_mul(1_000_000_000) / since,
    )
}

/// Ready, stream running, buffers filled so far (for the sound log line).
pub fn stats() -> (bool, bool, u64) {
    let state = HDA.lock();
    (state.ready, state.stream_on, state.fills)
}

/// The Linux guest started playing: run the stream if it is off.
pub fn guest_started() {
    let mut state = HDA.lock();
    if state.ready && !state.stream_on {
        state.stream_on = true;
        state.quiet = 0;
        state.start_stream();
    }
}

pub fn play_song(song: usize) {
    let mut state = HDA.lock();
    if !state.ready {
        return;
    }
    state.player = Player::new(song);
    state.playing = true;
    state.stream_on = true;
    state.start_stream();
}

pub fn play_effect(effect: crate::sfx::Effect) {
    let mut state = HDA.lock();
    if !state.ready {
        return;
    }
    crate::sfx::start(effect);
    if !state.stream_on {
        state.stream_on = true;
        state.quiet = 0;
        state.start_stream();
    }
}

pub fn stop() {
    // Pausing AerOS's music must not cut off a Linux app that is playing.
    let guest = crate::audio::guest_playing();
    let mut state = HDA.lock();
    if !state.ready {
        return;
    }
    state.playing = false;
    if !crate::sfx::active() && !guest {
        state.stop_stream();
    }
}

pub fn resume() {
    let mut state = HDA.lock();
    if !state.ready || state.playing {
        return;
    }
    state.playing = true;
    state.stream_on = true;
    state.start_stream();
}

/// Software volume out of `audio::FULL`.
pub fn set_level(level: i32) {
    HDA.lock().volume = level;
}

/// Brings the controller and codec back after a sleep that cost them their
/// state: reset, the buffer list again, the output path routed again.
pub fn reinitialize() -> bool {
    let mut state = HDA.lock();
    if !state.ready {
        return true;
    }
    let base = state.base;
    state.playing = false;
    state.stream_on = false;
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    unsafe {
        w32(base, GCTL, 0);
        wait_for(|| r32(base, GCTL) & 1 == 0);
        w32(base, GCTL, 1);
    }
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    if !wait_for(|| unsafe { r32(base, GCTL) } & 1 == 1) {
        return false;
    }
    let start = crate::time::monotonic_nanoseconds();
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < 100_000_000 {
        core::hint::spin_loop();
    }
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    if unsafe { r16(base, STATESTS) } & (1 << state.codec) == 0 {
        return false;
    }
    let buffer_pages = (BDL_ENTRIES * BUFFER_BYTES) as u64 / PAGE_SIZE;
    // SAFETY: the stream's DMA area (the BDL page and the sample buffers after
    // it), allocated for this controller at init.
    unsafe {
        core::ptr::write_bytes(
            state.bdl as usize as *mut u8,
            0,
            ((1 + buffer_pages) * PAGE_SIZE) as usize,
        )
    };
    for index in 0..BDL_ENTRIES {
        let entry = (state.bdl as usize + index * 16) as *mut u64;
        // SAFETY: a 16-byte entry of the BDL page; `index` < `BDL_ENTRIES`.
        unsafe {
            core::ptr::write_volatile(entry, state.buffers + (index * BUFFER_BYTES) as u64);
            core::ptr::write_volatile(entry.add(1), BUFFER_BYTES as u64);
        }
    }
    state.route();
    true
}

/// Plays the first tune briefly and reports whether the stream ran (true when
/// there is no controller).
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn playback_probe() -> bool {
    if !ready() {
        return true;
    }
    play_song(0);
    let start = crate::time::monotonic_nanoseconds();
    let mut position_max = 0u32;
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < 400_000_000 {
        pump();
        let state = HDA.lock();
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        position_max = position_max.max(unsafe { r32(state.base, state.stream_register() + 0x04) });
    }
    stop();
    position_max > BUFFER_BYTES as u32
}

pub fn ready() -> bool {
    HDA.lock().ready
}

/// What an output pin's default configuration says it is, ranked for the
/// built-in speakers first: speaker 3, headphones 2, line out 1; digital
/// outputs (S/PDIF, HDMI) and unconnected pins 0.
fn output_rank(config: u32) -> u32 {
    if (config >> 30) & 3 == 1 {
        return 0;
    }
    match (config >> 20) & 0xf {
        1 => 3,
        2 => 2,
        0 => 1,
        _ => 0,
    }
}

/// One controller reset and walked: its best analog output path (pin,
/// converter, mixer/selector between them) and how good that pin is.
struct Probe {
    base: u64,
    codec: u32,
    report: HdaReport,
    path: Option<(u32, u32, Option<u32>)>,
    rank: u32,
}

fn probe(pci: &PciInventory, device: crate::pci::PciDevice) -> Option<Probe> {
    if device.bars[0] & 1 != 0 || !pci.enable_memory_bus_master(device) {
        return None;
    }
    let mut base = (device.bars[0] & 0xffff_fff0) as u64;
    if device.bars[0] & 0x6 == 0x4 {
        base |= (device.bars[1] as u64) << 32;
    }
    if base == 0 {
        return None;
    }
    let mut report = HdaReport {
        present: true,
        base,
        ..HdaReport::EMPTY
    };
    let mut state = HdaState::EMPTY;
    state.base = base;

    // Controller reset.
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    unsafe {
        w32(base, GCTL, 0);
        wait_for(|| r32(base, GCTL) & 1 == 0);
        w32(base, GCTL, 1);
    }
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    if !wait_for(|| unsafe { r32(base, GCTL) } & 1 == 1) {
        return None;
    }
    // Codecs announce themselves shortly after reset.
    let start = crate::time::monotonic_nanoseconds();
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < 100_000_000 {
        core::hint::spin_loop();
    }
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    let present = unsafe { r16(base, STATESTS) } & 0x7fff;
    report.codecs = present.count_ones();
    let mut best: Option<Probe> = None;
    for codec in (0..15).filter(|codec| present & (1 << codec) != 0) {
        state.codec = codec;
        let codec_id = state.parameter(0, 0x00);
        crate::serial::format(format_args!(
            "AEROS_HDA_CODEC controller={:04x}:{:04x} at {:02x}:{:02x}.{} codec={codec} id={codec_id:08x}\n",
            device.vendor, device.device, device.bus, device.slot, device.function
        ));
        // Walk the codec: an audio-output converter, and the best output
        // pin that connects to it (directly or through one mixer/selector).
        let root_children = state.parameter(0, 0x04);
        let (function_start, function_count) = ((root_children >> 16) & 0xff, root_children & 0xff);
        for function in function_start..function_start + function_count {
            // The audio function group itself must be powered (D0).
            let _ = state.verb(function, 0x705, 0);
            let widgets = state.parameter(function, 0x04);
            let (first, count) = ((widgets >> 16) & 0xff, widgets & 0xff);
            let mut converters = [0u32; 16];
            let mut converter_count = 0;
            let mut pins = [(0u32, 0u32, 0u32); 16];
            let mut pin_count = 0;
            for node in first..first + count {
                let caps = state.parameter(node, 0x09);
                let kind = (caps >> 20) & 0xf;
                if kind == 0 && converter_count < converters.len() {
                    converters[converter_count] = node;
                    converter_count += 1;
                }
                if kind == 4 && pin_count < pins.len() {
                    let pin_caps = state.parameter(node, 0x0c);
                    let config = state.verb(node, 0xf1c, 0).unwrap_or(0);
                    if pin_caps & (1 << 4) != 0 {
                        crate::serial::format(format_args!(
                            "AEROS_HDA_PIN node={node} config={config:08x} rank={}\n",
                            output_rank(config)
                        ));
                        if output_rank(config) > 0 {
                            pins[pin_count] = (node, config, output_rank(config));
                            pin_count += 1;
                        }
                    }
                }
            }
            for &(candidate, _config, rank) in &pins[..pin_count] {
                if best.as_ref().is_some_and(|best| best.rank >= rank) {
                    continue;
                }
                let mut list = [0u32; 8];
                let count = state.connections(candidate, &mut list);
                let path = list[..count].iter().find_map(|&source| {
                    if converters[..converter_count].contains(&source) {
                        return Some((candidate, source, None));
                    }
                    let mut second = [0u32; 8];
                    let mid_count = state.connections(source, &mut second);
                    second[..mid_count]
                        .iter()
                        .find(|node| converters[..converter_count].contains(node))
                        .map(|&converter| (candidate, converter, Some(source)))
                });
                if path.is_some() {
                    best = Some(Probe {
                        base,
                        codec,
                        report,
                        path,
                        rank,
                    });
                }
            }
        }
    }
    best.or(Some(Probe {
        base,
        codec: state.codec,
        report,
        path: None,
        rank: 0,
    }))
}

pub fn initialize(pci: &PciInventory, frames: &mut FrameAllocator) -> HdaReport {
    // Every HD Audio controller, the graphics card's HDMI audio (AMD/ATI
    // 1002) last: the one with the best analog output (speakers) wins.
    let mut chosen: Option<Probe> = None;
    for pass in 0..2 {
        for device in pci
            .devices()
            .iter()
            .filter(|device| device.class == 0x04 && device.subclass == 0x03)
            .filter(|device| (device.vendor == 0x1002) == (pass == 1))
        {
            let Some(found) = probe(pci, *device) else {
                continue;
            };
            if chosen
                .as_ref()
                .is_none_or(|chosen| found.rank > chosen.rank)
            {
                chosen = Some(found);
            }
        }
    }
    let Some(Probe {
        base,
        codec,
        mut report,
        path,
        ..
    }) = chosen
    else {
        return HdaReport::EMPTY;
    };
    let mut state = HdaState::EMPTY;
    state.base = base;
    state.codec = codec;
    let Some((pin_node, dac_node, middle)) = path else {
        return report;
    };

    // One DMA block: the buffer descriptor list, then the audio buffers.
    let buffer_pages = (BDL_ENTRIES * BUFFER_BYTES) as u64 / PAGE_SIZE;
    let Some(dma) = frames.allocate_dma(1 + buffer_pages, 1) else {
        return report;
    };
    let memory = dma.address();
    // SAFETY: the DMA block just allocated for this controller (`memory`).
    unsafe {
        core::ptr::write_bytes(
            memory as usize as *mut u8,
            0,
            ((1 + buffer_pages) * PAGE_SIZE) as usize,
        )
    };
    state.bdl = memory;
    state.buffers = memory + PAGE_SIZE;
    for index in 0..BDL_ENTRIES {
        let entry = (state.bdl as usize + index * 16) as *mut u64;
        // SAFETY: a 16-byte entry of the BDL page; `index` < `BDL_ENTRIES`.
        unsafe {
            core::ptr::write_volatile(entry, state.buffers + (index * BUFFER_BYTES) as u64);
            core::ptr::write_volatile(entry.add(1), BUFFER_BYTES as u64);
        }
    }
    report.dac = dac_node;
    report.pin = pin_node;
    report.path_found = true;

    state.pin_node = pin_node;
    state.dac_node = dac_node;
    state.middle_node = middle.unwrap_or(0);
    state.route();
    let full = state.at_full_level();
    crate::serial::format(format_args!(
        "AEROS_HDA_LEVEL full={full} verified={full}\n"
    ));

    // First output stream descriptor follows the input ones.
    // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
    let capabilities = unsafe { r16(base, GCAP) } as usize;
    let inputs = (capabilities >> 8) & 0xf;
    let outputs = (capabilities >> 12) & 0xf;
    if outputs == 0 {
        return report;
    }
    state.stream = inputs;
    state.ready = true;
    *HDA.lock() = state;

    crate::serial::format(format_args!(
        "AEROS_HDA_OUTPUT codec={codec} pin={pin_node} dac={dac_node} mixer={}\n",
        middle.unwrap_or(0)
    ));
    // The boot test plays a tune and checks the stream position advanced;
    // a normal boot stays silent.
    if !cfg!(feature = "boot-test") {
        report.verified = report.path_found;
        return report;
    }
    play_song(0);
    let start = crate::time::monotonic_nanoseconds();
    let mut position_max = 0u32;
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < 400_000_000 {
        pump();
        let state = HDA.lock();
        // SAFETY: a register of this controller's mapped BAR, at an HD Audio-defined offset.
        position_max = position_max.max(unsafe { r32(state.base, state.stream_register() + 0x04) });
    }
    stop();
    report.bytes_played = position_max;
    report.verified = report.path_found && position_max > BUFFER_BYTES as u32;
    report
}
