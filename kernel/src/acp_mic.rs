//! The laptop's built-in microphones: two digital (PDM) microphones on AMD's
//! audio co-processor (ACP, PCI 1022:15e2 revision 1, "Renoir"). The
//! co-processor turns them into 48 kHz 32-bit stereo and writes that round and
//! round a 32 KiB buffer; `pump` takes out what is new and keeps it as 16 kHz
//! mono, which is what speech recognition reads.
//!
//! The microphone is off (no clock, no DMA) until something in the desktop
//! turns it on. Programs and Linux apps have no way to reach it.

use crate::sync::TicketLock;
use core::fmt::Write;

const VENDOR: u16 = 0x1022;
const DEVICE: u16 = 0x15e2;
const RENOIR: u8 = 1;

const PAGE_SIZE: u64 = 4096;
const RING_PAGES: u64 = 8;
const RING_BYTES: u64 = RING_PAGES * PAGE_SIZE;
/// Two 32-bit samples.
const FRAME_BYTES: u64 = 8;

// Registers, from the start of BAR 0.
const ATU_PAGE_SIZE: u64 = 0x0c00;
const ATU_BASE: u64 = 0x0c04;
const ATU_CONTROL: u64 = 0x0c40;
const SOFT_RESET: u64 = 0x1000;
const CONTROL: u64 = 0x1004;
const POWER_CONTROL: u64 = 0x141c;
const POWER_STATUS: u64 = 0x1420;
const CLOCK_SELECT: u64 = 0x1424;
const INTERRUPT_ENABLE: u64 = 0x1800;
const INTERRUPT_STATUS: u64 = 0x1808;
const ERROR_STATUS: u64 = 0x18c4;
const PDM_ENABLE: u64 = 0x2c04;
const DMA_ENABLE: u64 = 0x2c08;
const RING_ADDRESS: u64 = 0x2c0c;
const RING_SIZE: u64 = 0x2c10;
const POSITION_HIGH: u64 = 0x2c18;
const POSITION_LOW: u64 = 0x2c1c;
const WATERMARK: u64 = 0x2c20;
const FIFO_FLUSH: u64 = 0x2c24;
const CHANNELS: u64 = 0x2c28;
const DECIMATION: u64 = 0x2c2c;
const GAIN: u64 = 0x2c5c;
const PDM_CLOCK: u64 = 0x2c60;
/// The co-processor's own memory, where it looks up the buffer's pages.
const PAGE_TABLE: u64 = 0x1_0000;
const REGISTERS_END: u64 = 0x1_0200;

/// The same places as the co-processor sees them.
const PAGE_TABLE_INSIDE: u32 = 0x0205_0000;
const RING_INSIDE: u32 = 0x0400_0000;
const VALID: u32 = 1 << 31;

/// Low pass for taking every third sample: flat to 6 kHz, silent from 9 kHz.
const TAPS: usize = 48;
const LOW_PASS: [i32; TAPS] = [
    0, 1, 2, -1, -13, -25, -13, 35, 92, 86, -35, -218, -290, -83, 364, 709, 506, -376, -1435,
    -1659, -178, 2996, 6709, 9210, 9210, 6709, 2996, -178, -1659, -1435, -376, 506, 709, 364, -83,
    -290, -218, -35, 86, 92, 35, -13, -25, -13, -1, 2, 1, 0,
];

pub const RATE: usize = 16_000;
/// What `take` can still get: four seconds.
const HEARD: usize = 4 * RATE;
const LOG_FILE: &[u8; 11] = b"MIC     LOG";

/// 48 kHz in, 16 kHz out.
struct Converter {
    history: [i32; TAPS],
    at: usize,
    phase: usize,
    /// The microphones' resting level, times 1024.
    rest: i64,
}

impl Converter {
    const NEW: Self = Self {
        history: [0; TAPS],
        at: 0,
        phase: 0,
        rest: 0,
    };

    /// Takes one 48 kHz sample; every third one gives a 16 kHz sample.
    fn push(&mut self, sample: i32) -> Option<i16> {
        self.rest += i64::from(sample) - self.rest / 1024;
        let sample = i64::from(sample) - self.rest / 1024;
        if let Some(slot) = self.history.get_mut(self.at) {
            *slot = sample.clamp(-(1 << 24), 1 << 24) as i32;
        }
        self.at = (self.at + 1) % TAPS;
        self.phase = (self.phase + 1) % 3;
        if self.phase != 0 {
            return None;
        }
        let (newer, older) = self.history.split_at(self.at);
        let sum: i64 = older
            .iter()
            .chain(newer)
            .zip(LOW_PASS)
            .map(|(sample, tap)| i64::from(*sample) * i64::from(tap))
            .sum();
        // 24-bit samples times 32768.
        Some((sum >> (15 + 8)).clamp(-32_768, 32_767) as i16)
    }
}

struct Mic {
    base: u64,
    ring: u64,
    running: bool,
    started_ns: u64,
    logged: bool,
    /// The position counter when the buffer's start was filled, and how many
    /// bytes after that have been read.
    origin: u64,
    read: u64,
    lost: u64,
    converter: Converter,
    heard: [i16; HEARD],
    next: usize,
    unread: usize,
    /// Loudest 16 kHz sample lately; falls slowly.
    peak: i32,
    loudest: i32,
    failure: Option<&'static str>,
}

static MIC: TicketLock<Mic> = TicketLock::new(Mic {
    base: 0,
    ring: 0,
    running: false,
    started_ns: 0,
    logged: true,
    origin: 0,
    read: 0,
    lost: 0,
    converter: Converter::NEW,
    heard: [0; HEARD],
    next: 0,
    unread: 0,
    peak: 0,
    loudest: 0,
    failure: None,
});

fn wait_for(limit_us: u64, mut condition: impl FnMut() -> bool) -> bool {
    let start = crate::time::monotonic_nanoseconds();
    loop {
        if condition() {
            return true;
        }
        if crate::time::monotonic_nanoseconds().saturating_sub(start) > limit_us * 1_000 {
            return false;
        }
        core::hint::spin_loop();
    }
}

impl Mic {
    fn get(&self, register: u64) -> u32 {
        // SAFETY: `initialize` checked that BAR 0 is mapped to
        // `REGISTERS_END`; `register` is one of the constants below that.
        unsafe { core::ptr::read_volatile((self.base + register) as usize as *const u32) }
    }

    fn set(&self, register: u64, value: u32) {
        // SAFETY: as in `get`.
        unsafe { core::ptr::write_volatile((self.base + register) as usize as *mut u32, value) };
    }

    fn power_up(&self) -> Result<(), &'static str> {
        if self.get(POWER_STATUS) != 0 {
            self.set(POWER_CONTROL, 1);
            if !wait_for(2_000, || self.get(POWER_STATUS) == 0) {
                return Err("no power");
            }
        }
        self.set(CONTROL, 1);
        self.set(SOFT_RESET, 1);
        // Both halves report the reset done (either bit counts).
        let _ = wait_for(2_000, || self.get(SOFT_RESET) & 0x0001_0001 != 0);
        self.set(SOFT_RESET, 0);
        if !wait_for(2_000, || self.get(SOFT_RESET) == 0) {
            return Err("stuck in reset");
        }
        self.set(CLOCK_SELECT, 3);
        // `pump` asks for the position; no interrupts are wanted.
        self.set(INTERRUPT_ENABLE, 0);
        Ok(())
    }

    fn start(&mut self) -> Result<(), &'static str> {
        self.power_up()?;
        // SAFETY: the DMA block `initialize` allocated for the buffer.
        unsafe { core::ptr::write_bytes(self.ring as usize as *mut u8, 0, RING_BYTES as usize) };
        self.set(ATU_BASE, PAGE_TABLE_INSIDE | VALID);
        self.set(ATU_PAGE_SIZE, 2); // 4 KiB pages
        for page in 0..RING_PAGES {
            let address = self.ring + page * PAGE_SIZE;
            self.set(PAGE_TABLE + page * 8, address as u32);
            self.set(PAGE_TABLE + page * 8 + 4, (address >> 32) as u32 | VALID);
        }
        self.set(RING_ADDRESS, RING_INSIDE);
        self.set(RING_SIZE, RING_BYTES as u32);
        self.set(WATERMARK, (RING_BYTES / 4) as u32);
        self.set(ATU_CONTROL, 1);
        self.set(CHANNELS, 0); // stereo
        self.set(DECIMATION, 2); // 48 kHz
        self.origin = self.position();
        self.set(PDM_CLOCK, 7);
        self.set(GAIN, self.get(GAIN) | 3 << 3);
        self.set(PDM_ENABLE, 1);
        self.set(DMA_ENABLE, 1);
        if !wait_for(100_000, || self.get(DMA_ENABLE) & 2 != 0) {
            return Err("recording doesn't start");
        }
        self.read = 0;
        self.lost = 0;
        self.converter = Converter::NEW;
        (self.next, self.unread) = (0, 0);
        (self.peak, self.loudest) = (0, 0);
        Ok(())
    }

    /// Everything off again, whatever state it is in.
    fn shut_down(&mut self) {
        if self.get(DMA_ENABLE) & 1 != 0 {
            self.set(DMA_ENABLE, 2);
            let _ = wait_for(100_000, || self.get(DMA_ENABLE) & 2 == 0);
        }
        self.set(PDM_ENABLE, 0);
        self.set(FIFO_FLUSH, 1);
        self.set(INTERRUPT_STATUS, u32::MAX);
        self.set(CLOCK_SELECT, 0);
        self.set(CONTROL, 0);
        self.running = false;
        // Nobody reads what was said before it was turned off.
        self.heard = [0; HEARD];
        self.unread = 0;
        self.peak = 0;
        // SAFETY: as in `start`; the DMA has stopped.
        unsafe { core::ptr::write_bytes(self.ring as usize as *mut u8, 0, RING_BYTES as usize) };
    }

    /// Bytes recorded since the co-processor started counting.
    fn position(&self) -> u64 {
        loop {
            let high = self.get(POSITION_HIGH);
            let low = self.get(POSITION_LOW);
            if self.get(POSITION_HIGH) == high {
                return u64::from(high) << 32 | u64::from(low);
            }
        }
    }

    /// Converts what was recorded up to `position` since the last time.
    fn catch_up(&mut self, position: u64) {
        let recorded = position.saturating_sub(self.origin) & !(FRAME_BYTES - 1);
        let behind = recorded.saturating_sub(self.read);
        if behind > RING_BYTES - PAGE_SIZE {
            // Overwritten, or about to be: go on with the newest quarter.
            let go_on = recorded - RING_BYTES / 4;
            self.lost += go_on - self.read;
            self.read = go_on;
        }
        self.peak -= self.peak / 16;
        while self.read < recorded {
            let at = self.ring + self.read % RING_BYTES;
            // SAFETY: a frame inside the DMA buffer (`at` is a multiple of 8
            // below its end).
            let frame = unsafe { core::ptr::read_volatile(at as usize as *const [i32; 2]) };
            self.read += FRAME_BYTES;
            // Both microphones hear the same speaker: their average has less
            // noise. 32-bit samples hold 24 bits of sound.
            let sample = (i64::from(frame[0]) + i64::from(frame[1])) >> 9;
            if let Some(sample) = self.converter.push(sample as i32) {
                self.keep(sample);
            }
        }
    }

    fn keep(&mut self, sample: i16) {
        if let Some(slot) = self.heard.get_mut(self.next) {
            *slot = sample;
        }
        self.next = (self.next + 1) % HEARD;
        self.unread = (self.unread + 1).min(HEARD);
        self.peak = self.peak.max(i32::from(sample).abs());
        self.loudest = self.loudest.max(self.peak);
    }

    fn take(&mut self, out: &mut [i16]) -> usize {
        let count = self.unread.min(out.len());
        let start = (self.next + HEARD - self.unread) % HEARD;
        for (offset, slot) in out.iter_mut().take(count).enumerate() {
            *slot = self
                .heard
                .get((start + offset) % HEARD)
                .copied()
                .unwrap_or(0);
        }
        self.unread -= count;
        count
    }
}

/// Finds the co-processor and gets its buffer; leaves it as it is.
pub fn initialize(pci: &crate::pci::PciInventory, frames: &mut crate::memory::FrameAllocator) {
    let Some(device) = pci
        .devices()
        .iter()
        .find(|device| (device.vendor, device.device) == (VENDOR, DEVICE))
    else {
        return;
    };
    let base = crate::pci::bar_address(device, 0, 0).unwrap_or(0);
    let usable = device.revision == RENOIR
        && base != 0
        && pci.enable_memory_bus_master(*device)
        && crate::arch::paging::kernel_range_mapped(base, REGISTERS_END);
    let ring = usable
        .then(|| frames.allocate_dma(RING_PAGES, 1))
        .flatten()
        .map_or(0, |dma| dma.address());
    if ring != 0 {
        let mut mic = MIC.lock();
        mic.base = base;
        mic.ring = ring;
    }
    crate::serial::format(format_args!(
        "AEROS_MIC present=true revision={} usable={}\n",
        device.revision,
        ring != 0
    ));
}

/// Whether this computer has microphones AerOS can use.
pub fn present() -> bool {
    MIC.lock().base != 0
}

pub fn running() -> bool {
    MIC.lock().running
}

/// Why it did not start, if it didn't.
pub fn failure() -> Option<&'static str> {
    MIC.lock().failure
}

pub fn start() {
    let mut mic = MIC.lock();
    if mic.base == 0 || mic.running {
        return;
    }
    mic.failure = mic.start().err();
    mic.running = mic.failure.is_none();
    mic.started_ns = crate::time::monotonic_nanoseconds();
    mic.logged = false;
    if mic.failure.is_some() {
        let mut report = crate::shell::Text::new();
        describe(&mic, &mut report);
        mic.shut_down();
        mic.logged = true;
        drop(mic);
        save(&report);
    }
}

pub fn stop() {
    let mut mic = MIC.lock();
    if mic.running {
        mic.shut_down();
    }
}

/// The co-processor lost its state in a sleep: it is off now.
pub fn after_sleep() {
    MIC.lock().running = false;
}

/// Takes in what was recorded (the timer's tick; never waits).
pub fn try_pump() {
    if let Some(mut mic) = MIC.try_lock()
        && mic.running
    {
        let position = mic.position();
        mic.catch_up(position);
    }
}

/// How loud it is now, 0 to 100, about 0.6 dB a step.
pub fn level() -> u8 {
    loudness(MIC.lock().peak)
}

fn loudness(peak: i32) -> u8 {
    // Tenths of a doubling above the noise floor (about 32 of 32768).
    let peak = peak.max(1) as u32;
    let doublings = peak.ilog2();
    let part = ((peak << (31 - doublings)) >> 21 & 0x3ff) * 10 / 1024;
    (((doublings * 10 + part) as i32 - 50).clamp(0, 100)) as u8
}

/// The oldest 16 kHz mono samples not yet taken; how many there were. For
/// speech recognition (docs/AERO_PLAN.md, milestone 4).
#[allow(dead_code)]
pub fn take(out: &mut [i16]) -> usize {
    MIC.lock().take(out)
}

type Report = crate::shell::Text<512>;

/// State and registers, no sound.
fn describe(mic: &Mic, out: &mut Report) {
    let ms = crate::time::monotonic_nanoseconds().saturating_sub(mic.started_ns) / 1_000_000;
    let _ = writeln!(
        out,
        "after_ms={ms} failure={} recorded={} lost={} loudest={}",
        mic.failure.unwrap_or("none"),
        mic.position().saturating_sub(mic.origin),
        mic.lost,
        mic.loudest
    );
    for (name, register) in [
        ("power", POWER_STATUS),
        ("control", CONTROL),
        ("reset", SOFT_RESET),
        ("clock", CLOCK_SELECT),
        ("error", ERROR_STATUS),
        ("interrupts", INTERRUPT_STATUS),
        ("pdm", PDM_ENABLE),
        ("dma", DMA_ENABLE),
        ("pdm_clock", PDM_CLOCK),
        ("gain", GAIN),
        ("channels", CHANNELS),
        ("decimation", DECIMATION),
    ] {
        let _ = write!(out, "{name}={:#x} ", mic.get(register));
    }
    let _ = writeln!(out);
}

fn save(report: &Report) {
    crate::serial::format(format_args!("AEROS_MIC {}\n", report.as_str()));
    let _ = crate::fat::write_root_file(LOG_FILE, report.as_str().as_bytes());
}

/// From the desktop's loop: two seconds into a recording MIC.LOG on the
/// AerOS partition gets how it is going.
pub fn note_progress(now: u64) {
    let mut report = Report::new();
    {
        let mut mic = MIC.lock();
        if mic.logged || !mic.running || now.saturating_sub(mic.started_ns) < 2_000_000_000 {
            return;
        }
        mic.logged = true;
        describe(&mic, &mut report);
    }
    save(&report);
}

/// AEROS_MIC_TEST: the conversion (pitch kept, hiss above speech removed, no
/// click at the buffer's end, a late reader told apart) and a co-processor
/// that doesn't answer, on plain memory instead of registers.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let (Some(registers), Some(ring)) = (
        crate::memory::PageBuffer::new(REGISTERS_END as usize),
        crate::memory::PageBuffer::new(RING_BYTES as usize),
    ) else {
        return false;
    };
    let mut mic = MIC.lock();
    if mic.base != 0 {
        return true;
    }
    mic.base = registers.as_slice().as_ptr() as u64;
    mic.ring = ring.as_slice().as_ptr() as u64;
    // A square wave of `period` frames, as loud as half scale.
    let record = |mic: &mut Mic, from: u64, frames: u64, period: u64| {
        for frame in from..from + frames {
            let high = frame % period < period / 2;
            let sample = if high { 1i32 << 30 } else { -(1 << 30) };
            let at = mic.ring + frame * FRAME_BYTES % RING_BYTES;
            // SAFETY: a frame inside the test's own buffer.
            unsafe { core::ptr::write_volatile(at as usize as *mut [i32; 2], [sample; 2]) };
        }
        mic.catch_up((from + frames) * FRAME_BYTES);
    };
    let mut out = [0i16; 1_200];
    // 500 Hz for 150 ms, across the end of the buffer.
    for piece in 0..6 {
        record(&mut mic, piece * 1_200, 1_200, 96);
    }
    let count = mic.take(&mut out);
    let crossings = out
        .windows(2)
        .filter(|pair| (pair[0] < 0) != (pair[1] < 0))
        .count();
    // Two per period, 32 samples a period at 16 kHz.
    let pitch = count == out.len() && (70..=80).contains(&crossings);
    let loud = out.iter().skip(600).any(|sample| *sample > 14_000);
    let rest = mic.take(&mut out);
    let amount = rest == 1_200 && mic.unread == 0 && mic.lost == 0;
    // 12 kHz is above what 16 kHz sound can hold: gone, not folded down.
    for piece in 6..12 {
        record(&mut mic, piece * 1_200, 1_200, 4);
    }
    let _ = mic.take(&mut out);
    let _ = mic.take(&mut out);
    let quiet = out.iter().skip(200).all(|sample| sample.abs() < 400);
    record(&mut mic, 12 * 1_200, 20_000, 96);
    let late = mic.lost > 0 && mic.unread < HEARD;
    let meter = loudness(0) == 0 && loudness(32_767) >= 95 && loudness(1_000) < loudness(4_000);
    let silent = mic.start() == Err("recording doesn't start");
    mic.shut_down();
    let wiped = mic.unread == 0 && mic.heard.iter().all(|sample| *sample == 0);
    (mic.base, mic.ring) = (0, 0);
    (mic.origin, mic.read, mic.lost) = (0, 0, 0);
    let verified = pitch && loud && amount && quiet && late && meter && silent && wiped;
    crate::serial::format(format_args!(
        "AEROS_MIC_TEST pitch={pitch} loud={loud} amount={amount} hiss_removed={quiet} late_reader={late} meter={meter} dead_device={silent} wiped={wiped} verified={verified}\n"
    ));
    verified
}
