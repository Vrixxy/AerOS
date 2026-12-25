//! Aero's engine as the desktop sees it: starts `/bin/aero-brain` as an
//! ordinary unprivileged program, hands it questions through a pipe and
//! collects the answer as it is written. The engine is up from sign-in on
//! but asleep: it holds a quarter of a gigabyte, and reads the 3 GB of
//! weights in when Aero opens. A minute after Aero closes it lets them go.

use crate::sync::TicketLock;
use core::fmt::Write;
use core::sync::atomic::Ordering;

const PROGRAM: &str = "/bin/aero-brain";
const MODEL: &str = "/storage/aero/gemma-4-E4B-it-Q4_0.gguf";
/// What is on the disk: FAT32 holds the model in parts.
const EYES: &str = "/storage/aero/mmproj-gemma-4-E4B-it-Q8_0.gguf";
const MODEL_FIRST_PART: &str = "/storage/aero/gemma-4-E4B-it-Q4_0.gguf.000";
/// Longest answer, in word pieces.
const ANSWER_PIECES: &str = "320";
/// Memory the engine takes asleep, and what waking adds with a long
/// conversation (measured, rounded up), in pages.
const ASLEEP_PAGES: u64 = 640_000_000 / 4096;
const AWAKE_PAGES: u64 = 3_550_000_000 / 4096;
const IDLE_NS: u64 = 60 * 1_000_000_000;
/// A conversation is forgotten this long after Aero was last used.
const TALK_NS: u64 = 30 * 60 * 1_000_000_000;
/// How often a start that failed is tried again, and how many times before
/// it waits for Aero to be opened.
const RETRY_NS: u64 = 10 * 1_000_000_000;
const RETRIES: u32 = 3;
pub const ANSWER_MAX: usize = 2_048;
const QUESTION_MAX: usize = 256;

/// Starts a piece of Aero's voice in the engine's output: a 4-byte sample
/// count, then 24 kHz 16-bit mono samples.
const SOUND: u8 = 0x1a;
/// Most samples one piece may announce (a sentence of a minute).
const SOUND_MAX: u32 = 24_000 * 60;
/// The engine's output is read only while this much of its voice fits.
const SOUND_ROOM: usize = 4_096;

/// The engine ends its start-up and every answer with this byte.
const END: u8 = 0x1e;
/// A line starting with this sets the date and time (a typed question can't
/// hold it: control characters are dropped).
const CLOCK: u8 = 0x01;
/// Lines that let the weights go, and read them in ahead of a question.
const SLEEP: &[u8] = b"\x02\n";
const WAKE: &[u8] = b"\x03\n";
/// Ends the answer being written.
const STOP: &[u8] = b"\x04\n";
/// Ends the conversation.
const FORGET: &[u8] = b"\x06\n";
/// A line starting with this is all Aero remembers about the user.
const FACTS: u8 = 0x05;
const NEXT_FACT: u8 = 0x1f;
/// A line starting with this is followed by a picture of the size it gives.
const PICTURE: u8 = 0x07;
/// Memory looking at a picture takes for a moment, in pages.
const LOOK_PAGES: u64 = 420_000_000 / 4096;
/// Starts something Aero asks AerOS to do: a plain sentence up to a line end.
/// The desktop decides whether it is on its list (`aero_commands`).
const ACTION: u8 = 0x1d;
pub const ACTION_MAX: usize = 120;
/// Starts a line for AERO.LOG, wherever the engine is (numbers, never words
/// from a conversation).
const NOTE: u8 = 0x1c;
/// Words still waiting for their moment in the voice; past this many the last
/// ones share one.
const MARKS: usize = 256;
/// With words waiting and the voice not moving for this long, they are shown.
const STUCK_NS: u64 = 1_500_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Off,
    Starting,
    Ready,
    Answering,
}

/// How far the current question is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    /// Nothing asked.
    None,
    /// The engine is loading; the question waits.
    Waking,
    Thinking,
    Writing,
    Done,
}

struct Engine {
    phase: Phase,
    task: u64,
    input: usize,
    output: usize,
    /// The question not yet handed over.
    waiting: [u8; QUESTION_MAX],
    waiting_len: usize,
    answer: [u8; ANSWER_MAX],
    answer_len: usize,
    progress: Progress,
    /// The answer being written belongs to a question since replaced.
    stale: bool,
    used_ns: u64,
    /// The weights are in memory, or on their way.
    awake: bool,
    /// Aero is open: the weights should be in.
    wanted: bool,
    tried_ns: u64,
    started_ns: u64,
    asked_ns: u64,
    /// When AERO.LOG next gets a line because nothing has come for long.
    silent_ns: u64,
    /// Starts in a row that ended before the engine was ready.
    failures: u32,
    /// Sound coming from the engine (`SOUND`): header bytes still to come,
    /// samples still to come, and the low byte of a sample cut in two.
    sound_header: [u8; 4],
    sound_header_len: usize,
    sound_left: u32,
    sound_low: Option<u8>,
    /// Text that appears when the voice gets to it: (answer length, samples
    /// played), oldest first from `mark_first`.
    marks: [(usize, u64); MARKS],
    mark_first: usize,
    mark_count: usize,
    /// How much of the answer is on screen, where the voice was last seen and when.
    shown: usize,
    played: u64,
    played_ns: u64,
    /// The engine holds a conversation, and which memory it was told.
    talking: bool,
    told: u32,
    /// The action being received (`None`: not in one), and the last whole one.
    action_in: Option<crate::shell::Text<ACTION_MAX>>,
    action: Option<crate::shell::Text<ACTION_MAX>>,
    /// The note being received.
    note_in: Option<crate::shell::Text<HEARD_MAX>>,
    /// What the engine says while starting (and its last words), a line at a time.
    heard: crate::shell::Text<HEARD_MAX>,
}

static ENGINE: TicketLock<Engine> = TicketLock::new(Engine {
    phase: Phase::Off,
    task: 0,
    input: 0,
    output: 0,
    waiting: [0; QUESTION_MAX],
    waiting_len: 0,
    answer: [0; ANSWER_MAX],
    answer_len: 0,
    progress: Progress::None,
    stale: false,
    used_ns: 0,
    awake: false,
    wanted: false,
    tried_ns: 0,
    started_ns: 0,
    asked_ns: 0,
    silent_ns: 0,
    sound_header: [0; 4],
    sound_header_len: 0,
    sound_left: 0,
    sound_low: None,
    failures: 0,
    marks: [(0, 0); MARKS],
    mark_first: 0,
    mark_count: 0,
    shown: 0,
    played: 0,
    played_ns: 0,
    talking: false,
    told: 0,
    action_in: None,
    action: None,
    note_in: None,
    heard: crate::shell::Text::new(),
});

const HEARD_MAX: usize = 160;
const LOG_FILE: &[u8; 11] = b"AERO    LOG";
const LOG_BYTES: usize = 4_096;
const SAVE_NS: u64 = 2_000_000_000;
/// Starting or answering for longer than this is worth a line.
const SILENT_NS: u64 = 30_000_000_000;

/// What the engine did and when, kept as AERO.LOG on the AerOS partition.
/// Questions and answers are never written to it.
struct Log {
    text: [u8; LOG_BYTES],
    length: usize,
    unsaved: bool,
    saved_ns: u64,
}

static LOG: TicketLock<Log> = TicketLock::new(Log {
    text: [0; LOG_BYTES],
    length: 0,
    unsaved: false,
    saved_ns: 0,
});

fn note(what: core::fmt::Arguments) {
    let ms = crate::time::monotonic_nanoseconds() / 1_000_000;
    let mut line = crate::shell::Text::<224>::new();
    let _ = writeln!(line, "{}.{:03} {what}", ms / 1_000, ms % 1_000);
    crate::serial::format(format_args!("AEROS_AERO_ENGINE {}", line.as_str()));
    let bytes = line.as_str().as_bytes();
    let mut log = LOG.lock();
    if log.length + bytes.len() > LOG_BYTES {
        // The oldest half goes.
        log.text.copy_within(LOG_BYTES / 2.., 0);
        log.length = log.length.saturating_sub(LOG_BYTES / 2);
    }
    let start = log.length;
    if let Some(slot) = log.text.get_mut(start..start + bytes.len()) {
        slot.copy_from_slice(bytes);
        log.length += bytes.len();
        log.unsaved = true;
    }
}

fn save_log(now: u64) {
    let mut copy = [0u8; LOG_BYTES];
    let length = {
        let mut log = LOG.lock();
        if !log.unsaved || now.saturating_sub(log.saved_ns) < SAVE_NS {
            return;
        }
        log.unsaved = false;
        log.saved_ns = now;
        copy.copy_from_slice(&log.text);
        log.length
    };
    let _ = crate::fat::write_root_file(LOG_FILE, copy.get(..length).unwrap_or(&[]));
}

const LITTLE_MEMORY: &str =
    "There isn't enough free memory for me right now. Close a Linux app or two and ask me again.";

fn free_mb() -> u64 {
    crate::memory::TRACKED_FREE_PAGES.load(Ordering::Relaxed) / 256
}

fn room_for(pages: u64) -> bool {
    let free = crate::memory::TRACKED_FREE_PAGES.load(Ordering::Relaxed);
    let total = crate::memory::TRACKED_TOTAL_PAGES.load(Ordering::Relaxed);
    free >= pages + total / 8
}

impl Engine {
    fn say(&mut self, text: &str) {
        self.clear_answer();
        self.push(text.as_bytes());
        self.shown = self.answer_len;
        self.progress = Progress::Done;
        self.waiting_len = 0;
    }

    fn clear_answer(&mut self) {
        self.answer_len = 0;
        self.shown = 0;
        self.mark_first = 0;
        self.mark_count = 0;
        self.action_in = None;
        self.action = None;
    }

    /// The text so far belongs where the voice is written up to now.
    fn mark(&mut self) {
        let (written, _) = crate::audio::voice_position();
        let last = (self.mark_first + self.mark_count).wrapping_sub(1) % MARKS;
        let full = self.mark_count == MARKS;
        if self.mark_count > 0
            && let Some(mark) = self
                .marks
                .get_mut(last)
                .filter(|mark| full || mark.1 == written)
        {
            mark.0 = self.answer_len;
            return;
        }
        let next = (self.mark_first + self.mark_count) % MARKS;
        if let Some(mark) = self.marks.get_mut(next) {
            *mark = (self.answer_len, written);
            self.mark_count += 1;
        }
    }

    /// Shows the words the voice has got to.
    fn reveal(&mut self, played: u64, now: u64) {
        if played != self.played || self.mark_count == 0 {
            self.played = played;
            self.played_ns = now;
        }
        let stuck = now.saturating_sub(self.played_ns) > STUCK_NS;
        while self.mark_count > 0 {
            let Some(&(length, at)) = self.marks.get(self.mark_first) else {
                break;
            };
            if at > played && !stuck {
                break;
            }
            self.shown = length;
            self.mark_first = (self.mark_first + 1) % MARKS;
            self.mark_count -= 1;
        }
    }

    /// Drops the answer being written, its voice, and what it asked for.
    fn hush(&mut self) {
        if self.phase == Phase::Answering && !self.stale {
            self.stale = true;
            crate::syscall::input_write(self.input, STOP);
        }
        self.action_in = None;
        self.action = None;
        crate::audio::voice_clear();
    }

    /// Adds answer text; control characters become spaces.
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let byte = if byte < 0x20 || byte == 0x7f {
                b' '
            } else {
                byte
            };
            if let Some(slot) = self.answer.get_mut(self.answer_len) {
                *slot = byte;
                self.answer_len += 1;
            }
        }
    }

    fn start(&mut self) -> Result<(), &'static str> {
        if !crate::datafs::data_mounted() {
            return Err(
                "I need my model first. Open Settings, then About, and choose Use for AerOS next to Data disk.",
            );
        }
        if crate::vfs::metadata(MODEL_FIRST_PART).is_err() {
            return Err("My model isn't on the AerOS data disk, so I can't think yet.");
        }
        if !room_for(ASLEEP_PAGES) {
            return Err(LITTLE_MEMORY);
        }
        const FAILED: &str = "I couldn't start. Try asking me again in a moment.";
        let state = crate::arch::paging::boot_state().ok_or(FAILED)?;
        let program = crate::vfs::file(PROGRAM).map_err(|_| FAILED)?;
        let output = crate::syscall::capture_create().ok_or(FAILED)?;
        let Some(input) = crate::syscall::input_create() else {
            crate::syscall::input_close(output);
            crate::syscall::capture_close(output);
            return Err(FAILED);
        };
        // One thread per processor that has time, the desktop's left alone.
        let mut threads = crate::shell::Text::<8>::new();
        let _ = write!(threads, "{}", crate::smp::free_processors().max(1));
        let arguments: [&[u8]; 5] = [
            b"aero-brain",
            b"chat",
            MODEL.as_bytes(),
            ANSWER_PIECES.as_bytes(),
            threads.as_str().as_bytes(),
        ];
        let Some((id, _, _)) = crate::scheduler::spawn_process_capturing(
            &state,
            program.data,
            PROGRAM,
            &arguments,
            Some(output),
            Some(input),
            crate::capability::Capabilities::UNPRIVILEGED,
        ) else {
            for pipe in [output, input] {
                crate::syscall::input_close(pipe);
                crate::syscall::capture_close(pipe);
            }
            return Err(FAILED);
        };
        (self.task, self.input, self.output) = (id, input, output);
        self.phase = Phase::Starting;
        self.note_in = None;
        crate::aero_look::reset();
        self.talking = false;
        self.told = 0;
        self.stale = false;
        self.started_ns = crate::time::monotonic_nanoseconds();
        self.silent_ns = self.started_ns + SILENT_NS;
        self.heard = crate::shell::Text::new();
        note(format_args!(
            "started task={id} threads={} free_mb={}",
            threads.as_str(),
            free_mb()
        ));
        Ok(())
    }

    fn let_go(&mut self) {
        crate::syscall::input_close(self.input);
        crate::syscall::capture_close(self.output);
        self.phase = Phase::Off;
        self.task = 0;
        self.stale = false;
        self.awake = false;
    }

    /// Tells the engine what Aero remembers, if that has changed.
    fn tell(&mut self) {
        let version = crate::aero_memory::version();
        if self.told == version {
            return;
        }
        self.told = version;
        let input = self.input;
        crate::syscall::input_write(input, &[FACTS]);
        crate::aero_memory::tell(|fact| {
            crate::syscall::input_write(input, fact.as_bytes());
            crate::syscall::input_write(input, &[NEXT_FACT]);
        });
        crate::syscall::input_write(input, b"\n");
    }

    /// Hands the waiting question over once the engine can take it.
    fn send(&mut self, clock: &str) {
        if self.phase != Phase::Ready || self.waiting_len == 0 {
            return;
        }
        // A picture goes first, as fast as the engine takes it.
        let input = self.input;
        let mut header: crate::shell::Text<24> = crate::shell::Text::new();
        if crate::aero_look::waiting()
            && !crate::aero_look::send(
                |width, height| {
                    let _ = writeln!(header, "{}{width} {height}", PICTURE as char);
                    crate::syscall::input_write(input, header.as_str().as_bytes());
                },
                |bytes| crate::syscall::input_write(input, bytes),
            )
        {
            return;
        }
        if !self.awake && !room_for(AWAKE_PAGES) {
            self.say(LITTLE_MEMORY);
            return;
        }
        self.awake = true;
        self.talking = true;
        self.tell();
        let question = self.waiting.get(..self.waiting_len).unwrap_or(&[]);
        for part in [&[CLOCK], clock.as_bytes(), b"\n", question, b"\n"] {
            crate::syscall::input_write(self.input, part);
        }
        self.waiting_len = 0;
        self.phase = Phase::Answering;
        self.progress = Progress::Thinking;
        self.asked_ns = crate::time::monotonic_nanoseconds();
        self.silent_ns = self.asked_ns + SILENT_NS;
        note(format_args!("question free_mb={}", free_mb()));
    }

    /// Milliseconds since `from_ns`.
    fn since(from_ns: u64) -> u64 {
        crate::time::monotonic_nanoseconds().saturating_sub(from_ns) / 1_000_000
    }

    /// Keeps one line of what the engine says outside an answer.
    fn hear(&mut self, byte: u8) {
        if byte == b'\n' {
            if !self.heard.as_str().is_empty() {
                note(format_args!("says: {}", self.heard.as_str()));
                self.heard = crate::shell::Text::new();
            }
        } else if (b' '..0x7f).contains(&byte) {
            let _ = self.heard.write_char(byte as char);
        }
    }

    /// One byte of a piece of sound; false when the byte is not one.
    fn take_sound(&mut self, byte: u8, samples: &mut [i16; 128], count: &mut usize) -> bool {
        if self.sound_header_len > 0 {
            self.sound_header[4 - self.sound_header_len] = byte;
            self.sound_header_len -= 1;
            if self.sound_header_len == 0 {
                // A count past the limit is cut to it; what follows is then
                // read as text, which only control characters can't spoil.
                self.sound_left = u32::from_le_bytes(self.sound_header).min(SOUND_MAX);
            }
            return true;
        }
        if self.sound_left == 0 {
            if byte != SOUND {
                return false;
            }
            self.sound_header_len = 4;
            return true;
        }
        match self.sound_low.take() {
            None => self.sound_low = Some(byte),
            Some(low) => {
                self.sound_left -= 1;
                if !self.stale {
                    samples[*count] = i16::from_le_bytes([low, byte]);
                    *count += 1;
                    if *count == samples.len() {
                        crate::audio::voice_push(samples);
                        *count = 0;
                    }
                }
            }
        }
        true
    }

    /// One byte of a note; false when the byte is not one.
    fn take_note(&mut self, byte: u8) -> bool {
        match (&mut self.note_in, byte) {
            (Some(_), b'\n') => {
                if let Some(text) = self.note_in.take() {
                    note(format_args!("engine: {}", text.as_str()));
                }
            }
            (Some(text), _) => {
                if (b' '..0x7f).contains(&byte) {
                    let _ = text.write_char(byte as char);
                }
            }
            (None, NOTE) => self.note_in = Some(crate::shell::Text::new()),
            _ => return false,
        }
        true
    }

    /// One byte of a request; false when the byte is not one.
    fn take_action(&mut self, byte: u8) -> bool {
        match (&mut self.action_in, byte) {
            (Some(_), b'\n') => {
                // One to an answer: the first.
                let whole = self.action_in.take();
                if !self.stale && self.action.is_none() {
                    self.action = whole;
                }
            }
            (Some(text), _) => {
                let _ = text.write_char(if byte.is_ascii_graphic() {
                    byte as char
                } else {
                    ' '
                });
            }
            (None, ACTION) if self.phase == Phase::Answering => {
                self.action_in = Some(crate::shell::Text::new());
            }
            _ => return false,
        }
        true
    }

    fn take(&mut self, bytes: &[u8]) {
        let mut samples = [0i16; 128];
        let mut count = 0;
        for &byte in bytes {
            if self.take_sound(byte, &mut samples, &mut count)
                || self.take_note(byte)
                || self.take_action(byte)
            {
                continue;
            }
            // What came before this byte is said before it is shown.
            if count > 0 {
                crate::audio::voice_push(samples.get(..count).unwrap_or(&[]));
                count = 0;
            }
            match (self.phase, byte) {
                (Phase::Starting, END) => {
                    self.phase = Phase::Ready;
                    self.failures = 0;
                    note(format_args!(
                        "ready after_ms={}",
                        Self::since(self.started_ns)
                    ));
                }
                // Between answers the engine reports, never answers.
                (Phase::Starting | Phase::Ready, _) => self.hear(byte),
                (Phase::Answering, END) => {
                    self.phase = Phase::Ready;
                    self.action_in = None;
                    let (late, busy, gap, rate) = crate::hda::health();
                    let (voice_in, voice_out) = crate::audio::voice_counts();
                    note(format_args!(
                        "answered after_ms={} voice_in={voice_in} voice_out={voice_out} sound_rate={rate} sound_late={late} sound_busy={busy} sound_gap_us={gap}",
                        Self::since(self.asked_ns)
                    ));
                    if !core::mem::take(&mut self.stale) {
                        self.progress = Progress::Done;
                    }
                }
                // The line end after the last marker is not text.
                (Phase::Answering, _) if !self.stale && (self.answer_len != 0 || byte > b' ') => {
                    if self.answer_len == 0 {
                        note(format_args!(
                            "first_word after_ms={}",
                            Self::since(self.asked_ns)
                        ));
                    }
                    self.push(&[byte]);
                    self.mark();
                    self.progress = Progress::Writing;
                }
                _ => {}
            }
        }
        crate::audio::voice_push(samples.get(..count).unwrap_or(&[]));
    }
}

/// Starts the engine, asleep, once its model is there (the desktop is up).
pub fn standby() {
    let mut engine = ENGINE.lock();
    if engine.phase != Phase::Off || !crate::datafs::data_mounted() {
        return;
    }
    if engine.failures >= RETRIES {
        return;
    }
    let now = crate::time::monotonic_nanoseconds();
    if engine.tried_ns == 0 || now.saturating_sub(engine.tried_ns) > RETRY_NS {
        engine.tried_ns = now.max(1);
        let _ = engine.start();
    }
}

/// The engine isn't on its way up: ready, or not to be had.
pub fn settled() -> bool {
    ENGINE.lock().phase != Phase::Starting
}

/// Aero was opened: the weights are read in while the question is typed.
pub fn wake() {
    {
        let mut engine = ENGINE.lock();
        engine.wanted = true;
        engine.failures = 0;
    }
    standby();
}

/// Aero is still open.
pub fn keep_awake() {
    ENGINE.lock().used_ns = crate::time::monotonic_nanoseconds();
}

/// Asks `question`; the answer to an earlier one is dropped.
pub fn ask(question: &str) {
    let mut engine = ENGINE.lock();
    engine.used_ns = crate::time::monotonic_nanoseconds();
    engine.hush();
    engine.clear_answer();
    let mut length = 0;
    for ch in question.chars().filter(|ch| !ch.is_control()) {
        let end = length + ch.len_utf8();
        let Some(slot) = engine.waiting.get_mut(length..end) else {
            break;
        };
        ch.encode_utf8(slot);
        length = end;
    }
    engine.waiting_len = length;
    engine.progress = Progress::Thinking;
    if engine.phase == Phase::Off {
        match engine.start() {
            Ok(()) => engine.progress = Progress::Waking,
            Err(reason) => engine.say(reason),
        }
    } else if engine.phase == Phase::Starting {
        engine.progress = Progress::Waking;
    }
}

/// The screen was locked: the conversation is forgotten now, here and in the
/// engine (which also lets the weights go), not only half an hour after Aero
/// was last used. Whoever signs in next may not be who was talking.
pub fn forget() {
    let mut engine = ENGINE.lock();
    engine.hush();
    engine.answer = [0; ANSWER_MAX];
    engine.clear_answer();
    engine.waiting = [0; QUESTION_MAX];
    engine.waiting_len = 0;
    engine.progress = Progress::None;
    engine.wanted = false;
    if matches!(engine.phase, Phase::Ready | Phase::Answering) {
        crate::syscall::input_write(engine.input, FORGET);
        crate::syscall::input_write(engine.input, SLEEP);
        engine.talking = false;
        engine.awake = false;
    }
}

/// Everything Aero remembers was erased: the conversation goes too.
pub fn forget_talk() {
    let engine = ENGINE.lock();
    if matches!(engine.phase, Phase::Ready | Phase::Answering) {
        crate::syscall::input_write(engine.input, FORGET);
    }
}

/// An answer that needs no engine (a command the desktop carried out).
pub fn reply(text: &str) {
    let mut engine = ENGINE.lock();
    engine.hush();
    engine.say(text);
}

/// Aero was closed: it stops talking and writing.
pub fn hush() {
    ENGINE.lock().hush();
    crate::aero_look::drop_unsent();
}

/// Whether Aero could look at a picture: its eyes are there and fit in memory.
pub fn can_look() -> bool {
    crate::vfs::metadata(EYES).is_ok() && room_for(LOOK_PAGES)
}

/// What the answer on screen asks AerOS to do, once.
pub fn take_action() -> Option<crate::shell::Text<ACTION_MAX>> {
    ENGINE.lock().action.take()
}

/// Called from the desktop's main loop. `clock` is the local date and time
/// in words.
pub fn poll(clock: impl FnOnce() -> crate::shell::Text<64>) {
    save_log(crate::time::monotonic_nanoseconds());
    let mut engine = ENGINE.lock();
    if engine.phase == Phase::Off {
        return;
    }
    let mut chunk = [0u8; 256];
    // While Aero is talking, its words wait for its voice.
    while crate::audio::voice_room() >= SOUND_ROOM {
        let count = crate::syscall::capture_read(engine.output, &mut chunk);
        if count == 0 {
            break;
        }
        let bytes = chunk.get(..count).unwrap_or(&[]);
        engine.take(bytes);
    }
    let now = crate::time::monotonic_nanoseconds();
    if let Some(code) = crate::scheduler::finished_child(engine.task) {
        let starting = engine.phase == Phase::Starting;
        let after = Engine::since(engine.started_ns);
        engine.hear(b'\n');
        note(format_args!(
            "ended code={code} starting={starting} after_ms={after} free_mb={}",
            free_mb()
        ));
        // A crash leaves a record: where it happened, not what was there.
        if code > 128 {
            crate::crash::for_each(|crash| {
                if crash.uptime_ms + 10_000 > now / 1_000_000 {
                    note(format_args!(
                        "crash task={} vector={} error={:#x} address={:#x} at={:#x}",
                        crash.pid, crash.vector, crash.error, crash.address, crash.rip
                    ));
                }
            });
        }
        #[cfg(feature = "aero-probe")]
        crate::serial::format(format_args!(
            "AEROS_AERO_LAST_WORDS {}\n",
            core::str::from_utf8(engine.answer.get(..engine.answer_len).unwrap_or(&[]))
                .unwrap_or("?")
        ));
        engine.let_go();
        if starting {
            engine.failures = engine.failures.saturating_add(1);
        }
        if !matches!(engine.progress, Progress::None | Progress::Done) {
            engine.say(if starting {
                "I stopped while getting ready. AERO.LOG on the AerOS partition says why. Ask me again to retry."
            } else {
                "Something went wrong while I was thinking. Ask me again."
            });
        }
        return;
    }
    if engine.phase != Phase::Ready {
        if now >= engine.silent_ns {
            // Less and less often, so a hang doesn't fill the log.
            let since = if engine.phase == Phase::Starting {
                engine.started_ns
            } else {
                engine.asked_ns
            };
            note(format_args!(
                "still {} after_ms={} free_mb={}",
                if engine.phase == Phase::Starting {
                    "starting"
                } else {
                    "answering"
                },
                Engine::since(since),
                free_mb()
            ));
            engine.silent_ns = now + now.saturating_sub(since).max(SILENT_NS);
        }
        engine.used_ns = now;
        return;
    }
    if engine.waiting_len != 0 {
        let words = clock();
        engine.send(words.as_str());
        engine.used_ns = now;
    } else if engine.wanted && !engine.awake && room_for(AWAKE_PAGES) {
        engine.tell();
        // The engine reads the time in ahead of the first question.
        let words = clock();
        for part in [&[CLOCK], words.as_str().as_bytes(), b"\n", WAKE] {
            crate::syscall::input_write(engine.input, part);
        }
        engine.awake = true;
    } else if engine.awake && now.saturating_sub(engine.used_ns) > IDLE_NS {
        crate::syscall::input_write(engine.input, SLEEP);
        engine.awake = false;
    } else if engine.talking && now.saturating_sub(engine.used_ns) > TALK_NS {
        crate::syscall::input_write(engine.input, FORGET);
        engine.talking = false;
    }
    engine.wanted = false;
}

/// Copies the answer as far as it has been spoken into `out` (whole characters
/// only); its length and how far the question is.
pub fn answer(out: &mut [u8]) -> (usize, Progress) {
    let mut engine = ENGINE.lock();
    let (_, played) = crate::audio::voice_position();
    engine.reveal(played, crate::time::monotonic_nanoseconds());
    let written = engine.answer.get(..engine.shown).unwrap_or(&[]);
    let whole = match core::str::from_utf8(written) {
        Ok(text) => text.len(),
        Err(error) => error.valid_up_to(),
    }
    .min(out.len());
    if let (Some(slot), Some(text)) = (out.get_mut(..whole), written.get(..whole)) {
        slot.copy_from_slice(text);
    }
    // Written, but not all said yet.
    let progress = if engine.progress == Progress::Done && engine.mark_count > 0 {
        Progress::Writing
    } else {
        engine.progress
    };
    (whole, progress)
}

/// Feeds the output parser by hand: start-up noise, an answer split inside a
/// character, a replaced question and an answer past the buffer.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let mut engine = ENGINE.lock();
    let mut out = [0u8; 8];
    engine.phase = Phase::Starting;
    engine.take(b"noise\x1e\n");
    let ready = engine.phase == Phase::Ready && engine.answer_len == 0;
    engine.phase = Phase::Answering;
    engine.progress = Progress::Thinking;
    engine.take(b"\nCaf\xc3");
    drop(engine);
    let split = answer(&mut out) == (3, Progress::Writing);
    let mut engine = ENGINE.lock();
    engine.take(b"\xa9\x07!\n\x1e\n");
    let done = engine.progress == Progress::Done && engine.phase == Phase::Ready;
    drop(engine);
    let short = answer(&mut out);
    let text = short == (8, Progress::Done) && out == *b"Caf\xc3\xa9 ! ";
    let mut engine = ENGINE.lock();
    engine.phase = Phase::Answering;
    engine.stale = true;
    engine.progress = Progress::Thinking;
    engine.answer_len = 0;
    engine.take(b"old answer\x1e");
    let dropped = engine.answer_len == 0 && engine.progress == Progress::Thinking;
    engine.phase = Phase::Answering;
    for _ in 0..ANSWER_MAX {
        engine.take(b"xyz");
    }
    let bounded = engine.answer_len == ANSWER_MAX;
    engine.phase = Phase::Off;
    engine.progress = Progress::None;
    engine.answer_len = 0;
    drop(engine);
    let refused = {
        ask("hello");
        let (length, progress) = answer(&mut out);
        let mut engine = ENGINE.lock();
        let off = engine.phase == Phase::Off;
        engine.progress = Progress::None;
        engine.answer_len = 0;
        length != 0 && progress == Progress::Done && off
    };
    // Sound between the words, a sample cut between two reads, and a piece
    // announcing more samples than any sentence has.
    let sound = {
        crate::audio::voice_clear();
        let mut engine = ENGINE.lock();
        engine.phase = Phase::Answering;
        engine.progress = Progress::Thinking;
        engine.answer_len = 0;
        let before = crate::audio::voice_room();
        engine.take(&[b'H', b'i', SOUND, 3, 0, 0, 0, 0x10, 0x00, 0xf0]);
        engine.take(&[0xff, 0x34, 0x12, b'!', END]);
        let text = engine.answer.get(..engine.answer_len) == Some(b"Hi!");
        let heard = before - crate::audio::voice_room() == 3 && crate::audio::voice_playing();
        engine.phase = Phase::Answering;
        engine.take(&[SOUND, 0xff, 0xff, 0xff, 0xff]);
        let capped = engine.sound_left == SOUND_MAX;
        engine.sound_left = 0;
        engine.phase = Phase::Off;
        engine.progress = Progress::None;
        engine.answer_len = 0;
        drop(engine);
        crate::audio::voice_clear();
        text && heard && capped && !crate::audio::voice_playing() && crate::audio::voice_self_test()
    };
    // Words wait for the voice, all come when it is stuck, and a request is
    // kept out of the text.
    let (in_step, action) = {
        let mut engine = ENGINE.lock();
        engine.clear_answer();
        engine.phase = Phase::Answering;
        engine.progress = Progress::Thinking;
        engine.take(b"\x1cread 5 in 1.0 s\n\x1dopen Files\n");
        engine.take(b"one ");
        let start = crate::audio::voice_position().0;
        engine.marks[0] = (4, start);
        engine.marks[1] = (8, start + 400);
        engine.marks[2] = (12, start + 800);
        (engine.mark_first, engine.mark_count) = (0, 3);
        let second = 1_000_000_000;
        let mut steps = [0usize; 4];
        for (step, (played, at)) in steps.iter_mut().zip([
            (start, second),
            (start + 400, second),
            (start + 799, 2 * second),
            (start + 799, 4 * second),
        ]) {
            engine.reveal(played, at);
            *step = engine.shown;
        }
        let asked = engine.action.take();
        let action = asked.is_some_and(|text| text.as_str() == "open Files")
            && engine.answer.get(..engine.answer_len) == Some(b"one ");
        engine.phase = Phase::Off;
        engine.progress = Progress::None;
        engine.clear_answer();
        (steps == [4, 8, 8, 12], action)
    };
    let verified = ready
        && split
        && done
        && text
        && dropped
        && bounded
        && refused
        && sound
        && in_step
        && action;
    crate::serial::format(format_args!(
        "AEROS_AERO_PIPE ready={ready} split={split} done={done} text={text} stale_dropped={dropped} bounded={bounded} no_model_explained={refused} sound={sound} in_step={in_step} action={action} verified={verified}\n"
    ));
    verified
}
