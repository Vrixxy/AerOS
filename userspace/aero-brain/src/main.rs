//! Aero's brain: a native Gemma 4 engine for AerOS (docs/AERO_PLAN.md).
//! `info` describes a model file; `run` answers one prompt; `chat` answers
//! questions from stdin, reading the system prompt once; `speak` shows what
//! the voice would read for some text.

#[allow(dead_code)]
mod g2p;
mod gguf;
#[cfg(any(target_env = "musl", test))]
mod heap;
mod kernels;
mod model;
mod persona;
mod pool;
#[allow(dead_code)]
mod quant;
mod speech;
mod split;
mod tokenizer;
mod vision;
mod voice;

#[cfg(target_env = "musl")]
#[global_allocator]
static HEAP: heap::Heap = heap::Heap::new();

use std::collections::BTreeMap;
use std::io::BufReader;
use std::process::ExitCode;

fn info(path: &str) -> std::io::Result<()> {
    let (file, len) = split::open(path)?;
    let model = gguf::Gguf::read(BufReader::new(file), len)?;
    println!(
        "GGUF v{} keys={} tensors={} data_start={}",
        model.version,
        model.meta.len(),
        model.tensors.len(),
        model.data_start
    );
    for (key, value) in &model.meta {
        match value {
            gguf::Value::Array(items) => {
                let first = items
                    .iter()
                    .take(4)
                    .map(|v| format!("{v:?}"))
                    .collect::<Vec<_>>();
                println!("  {key} = [{} items] {}", items.len(), first.join(", "));
            }
            gguf::Value::Str(s) if s.len() > 120 => {
                println!(
                    "  {key} = \"{}...\" ({} bytes)",
                    s.get(..120).unwrap_or(""),
                    s.len()
                );
            }
            other => println!("  {key} = {other:?}"),
        }
    }
    let mut kinds: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for tensor in &model.tensors {
        let entry = kinds.entry(format!("{:?}", tensor.dtype)).or_default();
        entry.0 += 1;
        entry.1 += tensor.size.unwrap_or(0);
    }
    for (kind, (count, bytes)) in &kinds {
        println!("  type {kind}: {count} tensors, {} MiB", bytes >> 20);
    }
    for tensor in model.tensors.iter().filter(|t| {
        !t.name.starts_with("blk.") || t.name.starts_with("blk.0.") || t.name.starts_with("blk.41.")
    }) {
        println!("  {} {:?} {:?}", tensor.name, tensor.dims, tensor.dtype);
    }
    Ok(())
}

fn best(logits: &[f32]) -> u32 {
    logits
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(i, _)| i as u32)
}

/// Chooses each next token. Always taking the likeliest makes for stiff,
/// samey answers, so likely ones are drawn by their chance.
struct Picker {
    /// 0 always takes the likeliest.
    heat: f32,
    seed: u32,
}

/// Tokens less likely than this share of the likeliest are never drawn.
const LEAST_SHARE: f32 = 0.12;

impl Picker {
    fn new() -> Picker {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
        let clock = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |t| f64::from(t.subsec_nanos()) + t.as_secs() as f64);
        Picker {
            heat: number("AERO_HEAT").unwrap_or(0.7) as f32,
            seed: number("AERO_SEED").unwrap_or(clock) as u64 as u32 | 1,
        }
    }

    fn pick(&mut self, logits: &[f32]) -> u32 {
        let top = best(logits);
        let Some(&most) = logits.get(top as usize).filter(|_| self.heat > 0.0) else {
            return top;
        };
        let least = most + LEAST_SHARE.ln();
        let likely: Vec<(u32, f32)> = logits
            .iter()
            .enumerate()
            .filter(|(_, l)| **l >= least)
            .map(|(id, l)| (id as u32, ((l - most) / self.heat).exp()))
            .collect();
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let total: f32 = likely.iter().map(|(_, share)| share).sum();
        let mut left = self.seed as f32 / u32::MAX as f32 * total;
        for (id, share) in likely {
            left -= share;
            if left <= 0.0 {
                return id;
            }
        }
        top
    }
}

/// Set while timings and progress go to stderr (not in `chat`, whose output
/// is the answer alone).
static NOTES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

macro_rules! note {
    ($($part:tt)*) => {
        if NOTES.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!($($part)*);
        }
    };
}

/// Longest conversation kept, in tokens (a token takes 0.11 MB).
const TALK: usize = 2400;

/// When it gets longer, its latest exchanges up to this many tokens stay.
const TALK_KEPT: usize = 500;

/// The conversation is told the time again when it has changed and the last
/// time is this old (each telling takes a moment to read).
const TELL_AGAIN: std::time::Duration = std::time::Duration::from_secs(300);

/// Words a picture is looked at with: more see finer detail and take longer.
const LOOK: usize = 160;

/// The picture model, next to the language model.
const EYES: &str = "mmproj-gemma-4-E4B-it-Q8_0.gguf";

/// Room kept for the next question when its opening is read ahead.
const QUESTION_ROOM: usize = 60;

/// Set in `chat`: what start-up has got to goes to stdout, for AERO.LOG.
static STAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn stage(what: &str) {
    if STAGES.load(std::sync::atomic::Ordering::Relaxed) {
        println!("{what}");
    }
}

/// A loaded model with Aero's system prompt already read into the cache.
struct Brain {
    model: model::Model,
    drafter: Option<model::Model>,
    tokens: tokenizer::Tokenizer,
    cache: model::Cache,
    /// Cache length after the system turn: every conversation starts here.
    prefix: usize,
    /// Cache length after the system prompt alone; what Aero remembers about
    /// the user lies between this and `prefix`.
    system: usize,
    /// What the cache holds of that, and what it should hold from the next
    /// conversation on.
    facts: Vec<String>,
    facts_now: Vec<String>,
    /// The questions and answers so far, to carry on from the latest ones
    /// when a long conversation is cut.
    turns: Vec<Vec<u32>>,
    /// The time the conversation was last told, and when that was.
    told: Option<(String, std::time::Instant)>,
    /// Everything that comes before the next question is in the cache.
    opened: bool,
    /// The picture model's file, and whether this turn has a picture.
    eyes: Option<String>,
    looked: bool,
    /// There was one, but it could not be read.
    blind: bool,
    pool: std::sync::Arc<pool::Pool>,
    picker: Picker,
    ahead: usize,
}

impl Brain {
    /// Everything but the weights, which `wake` (or a question) reads in.
    fn load(path: &str, threads: Option<usize>) -> std::io::Result<Brain> {
        let threads = std::env::var("AERO_THREADS")
            .ok()
            .and_then(|t| t.parse().ok())
            .or(threads.filter(|n| *n > 0))
            // All threads but four: on a busy desktop the slowest thread sets
            // the pace of every matrix, so leaving some room is faster.
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(4).max(2))
            });
        let started = std::time::Instant::now();
        let pool = std::sync::Arc::new(pool::Pool::new(threads));
        // Iris works on the same threads, in between.
        voice::share_threads(pool.clone());
        let mut model = model::Model::load(path, pool.clone(), "gemma4")?;
        stage("model opened");
        // The drafter is `AERO_DRAFT`, or "mtp-<model file>" next to the model.
        let beside = std::path::Path::new(path).file_name().map(|name| {
            std::path::Path::new(path).with_file_name(format!("mtp-{}", name.to_string_lossy()))
        });
        let draft_path = std::env::var("AERO_DRAFT")
            .ok()
            .map(std::path::PathBuf::from)
            .or(beside.filter(|p| split::exists(&p.to_string_lossy())));
        let mut drafter = match draft_path {
            Some(draft) if std::env::var("AERO_NO_DRAFT").is_err() => Some(model::Model::load(
                &draft.to_string_lossy(),
                pool.clone(),
                "gemma4-assistant",
            )?),
            _ => None,
        };
        stage(if drafter.is_some() {
            "drafter opened"
        } else {
            "no drafter"
        });
        // One guess ahead measured best on the 5600H (checking more costs
        // more maths than the extra accepted guesses save).
        let ahead: usize = std::env::var("AERO_DRAFT_N")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        let header = {
            let (file, len) = split::open(path)?;
            gguf::Gguf::read(BufReader::with_capacity(model::READ_AHEAD, file), len)?
        };
        let tokens = tokenizer::Tokenizer::from_gguf(&header)?;
        drop(header);
        stage("words read");
        note!(
            "loaded in {:.1} s, {threads} threads{}",
            started.elapsed().as_secs_f32(),
            if drafter.is_some() {
                ", with drafter"
            } else {
                ""
            }
        );
        model::PROFILE.store(
            std::env::var("AERO_PROFILE").is_ok(),
            std::sync::atomic::Ordering::Relaxed,
        );
        // The drafter is small: it stays.
        if let Some(drafter) = drafter.as_mut() {
            drafter.wake()?;
        }
        let ids = persona::prefix_ids(&tokens);
        let tag = model::checksum(persona::SYSTEM.as_bytes()) ^ model.tag() ^ ids.len() as u64;
        let saved = format!("{path}.prompt");
        let read = std::time::Instant::now();
        let cache = match model.load_cache(&saved, tag) {
            Some(cache) if cache.len == ids.len() => cache,
            _ => {
                stage("no saved system prompt: working it out");
                model.wake()?;
                let mut cache = model.new_cache();
                model.forward(&ids, &mut cache, false)?;
                if let Err(error) = model.save_cache(&cache, &saved, tag) {
                    stage(&format!("system prompt not saved: {error}"));
                    note!("system prompt not saved: {error}");
                }
                cache
            }
        };
        note!(
            "system prompt: {} tokens ready in {:.1} s",
            ids.len(),
            read.elapsed().as_secs_f32()
        );
        let prefix = cache.len;
        if let Ok(mut times) = model::TIMES.lock() {
            times.clear();
        }
        Ok(Brain {
            model,
            drafter,
            tokens,
            cache,
            prefix,
            system: prefix,
            facts: Vec::new(),
            facts_now: Vec::new(),
            turns: Vec::new(),
            told: None,
            opened: false,
            eyes: None,
            looked: false,
            blind: false,
            pool,
            picker: Picker::new(),
            ahead,
        })
    }

    /// Lets the weights go; the conversation stays.
    fn sleep(&mut self) {
        self.model.sleep();
    }

    /// Ends the conversation.
    fn forget(&mut self) {
        self.turns = Vec::new();
        self.told = None;
        self.opened = false;
        self.model.release(&mut self.cache, self.prefix);
    }

    /// Makes the cache's start hold what Aero remembers now. New facts are
    /// read in after the old ones; after a removal all of them are.
    fn learn(&mut self) -> std::io::Result<()> {
        if self.facts == self.facts_now {
            return Ok(());
        }
        let added = self.facts_now.strip_prefix(self.facts.as_slice());
        let (from, new) = match added {
            Some(added) => (self.prefix, added),
            None => (self.system, self.facts_now.as_slice()),
        };
        let ids = persona::fact_ids(&self.tokens, new);
        self.model.truncate(&mut self.cache, from);
        self.facts = Vec::new();
        self.prefix = self.system;
        if !ids.is_empty() {
            self.model.forward(&ids, &mut self.cache, false)?;
        }
        self.prefix = self.cache.len;
        self.facts = self.facts_now.clone();
        Ok(())
    }

    /// Reads in everything that comes before the next question, so that when
    /// it comes only its own words are left: the conversation so far (only
    /// its latest exchanges when `expect` more tokens would make it too long),
    /// the opening of the user's turn, and the time if that is news.
    fn open(&mut self, now: Option<&str>, expect: usize) -> std::io::Result<()> {
        let held = self.cache.len.saturating_sub(self.prefix);
        if self.opened && held + expect <= TALK {
            return Ok(());
        }
        self.wake()?;
        let between = persona::next_turn_ids(&self.tokens);
        let mut ids = Vec::new();
        if self.opened || self.turns.is_empty() || held + between.len() + expect > TALK {
            self.model.truncate(&mut self.cache, self.prefix);
            self.told = None;
            self.learn()?;
            let mut kept = 0;
            let first = self.turns.iter().rposition(|turn| {
                kept += turn.len() + between.len();
                kept > TALK_KEPT
            });
            self.turns.drain(..first.map_or(0, |i| i + 1));
            for turn in &self.turns {
                ids.extend(turn);
                ids.extend(&between);
            }
        } else {
            ids = between;
        }
        self.opened = false;
        if let Some(now) = now
            && self
                .told
                .as_ref()
                .is_none_or(|(told, when)| told != now && when.elapsed() > TELL_AGAIN)
        {
            ids.extend(persona::clock_ids(&self.tokens, now));
            self.told = Some((now.to_string(), std::time::Instant::now()));
        }
        if !ids.is_empty() {
            let read = std::time::Instant::now();
            self.model.forward(&ids, &mut self.cache, false)?;
            note!(
                "opening: {} tokens read in {:.1} s",
                ids.len(),
                read.elapsed().as_secs_f32()
            );
        }
        self.opened = true;
        Ok(())
    }

    /// Reads a picture in ahead of the question about it, as at most `words`
    /// words. The picture model is only in memory meanwhile.
    fn look(&mut self, picture: &vision::Picture, words: usize) -> std::io::Result<()> {
        let path = self
            .eyes
            .clone()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no picture model"))?;
        let started = std::time::Instant::now();
        let eyes = vision::Eyes::load(&path, self.pool.clone())?;
        let loaded = started.elapsed().as_secs_f32();
        let rows = eyes.see(picture, words)?;
        drop(eyes);
        let seen = started.elapsed().as_secs_f32();
        self.open(None, rows.len() + QUESTION_ROOM + LOOK)?;
        self.opened = false;
        let mark = |text: &str, cache: &mut model::Cache| {
            let mut ids = Vec::new();
            self.tokens.encode(text, &mut ids);
            self.model.forward(&ids, cache, false).map(|_| ())
        };
        mark("<|image>", &mut self.cache)?;
        self.model.forward_rows(&rows, &mut self.cache)?;
        mark("<image|>", &mut self.cache)?;
        self.opened = true;
        self.looked = true;
        note!(
            "picture: model read in {loaded:.1} s, seen after {seen:.1} s, {} words read after {:.1} s",
            rows.len(),
            started.elapsed().as_secs_f32()
        );
        Ok(())
    }

    fn wake(&mut self) -> std::io::Result<()> {
        let started = std::time::Instant::now();
        self.model.wake()?;
        note!("weights in after {:.1} s", started.elapsed().as_secs_f32());
        Ok(())
    }

    /// Answers `question`, passing text to `out` as it comes, until `stop`
    /// says nobody is listening any more. With
    /// Gemma's drafter it guesses `AERO_DRAFT_N` tokens ahead and the model
    /// checks them in one pass, so several tokens can come out of one pass
    /// over the weights.
    fn answer(
        &mut self,
        question: &str,
        now: Option<&str>,
        limit: usize,
        stop: &dyn Fn() -> bool,
        out: &mut dyn FnMut(&str),
    ) -> std::io::Result<()> {
        self.wake()?;
        let question = if std::mem::take(&mut self.blind) {
            format!(
                "(The picture of the screen could not be read, so you can't see it.) {question}"
            )
        } else {
            question.to_string()
        };
        let ids = persona::question_ids(&self.tokens, &question);
        self.open(now, ids.len() + limit)?;
        self.opened = false;
        let mut said = Vec::new();
        if std::mem::take(&mut self.looked) {
            // Pictures aren't kept past the conversation's cache.
            let gone = "(You were shown a picture here.)\n";
            self.tokens.encode_text(gone, &mut said);
        }
        said.extend(&ids);
        let Brain {
            model,
            drafter,
            tokens,
            cache,
            turns,
            ahead,
            picker,
            ..
        } = self;
        let end_turn = tokens.id("<turn|>");
        let stops = |id: u32| id == tokens.eos || Some(id) == end_turn;
        let read = std::time::Instant::now();
        let (mut logits, mut hidden) = model.forward(&ids, cache, false)?;
        note!(
            "question: {} tokens read in {:.1} s",
            ids.len(),
            read.elapsed().as_secs_f32()
        );
        let generate = std::time::Instant::now();
        let mut produced = 0;
        let mut passes = 0;
        let mut text = Vec::new();
        let mut sent = 0;
        let mut next = picker.pick(logits.last().map_or(&[][..], Vec::as_slice));
        let mut h = hidden.pop().unwrap_or_default();
        let mut emit = |id: u32, text: &mut Vec<u8>| {
            tokens.decode(id, text);
            // Only whole UTF-8 characters are passed on.
            if let Ok(new) = std::str::from_utf8(&text[sent..]) {
                out(new);
                sent = text.len();
            }
        };
        while produced < limit && !stops(next) && !stop() {
            let mut batch = vec![next];
            if let Some(drafter) = drafter {
                let mut guess_h = h.clone();
                let mut last = next;
                for _ in 0..(*ahead).min(limit - produced - 1) {
                    let (guess_logits, next_h) = drafter.draft(model, cache, last, &guess_h)?;
                    last = best(&guess_logits);
                    guess_h = next_h;
                    batch.push(last);
                    if stops(last) {
                        break;
                    }
                }
            }
            let start = cache.len;
            (logits, hidden) = model.forward(&batch, cache, true)?;
            passes += 1;
            // Keep guesses while they match what the model itself picks.
            let mut kept = 0;
            loop {
                let chosen = batch[kept];
                if stops(chosen) {
                    next = chosen;
                    break;
                }
                emit(chosen, &mut text);
                said.push(chosen);
                produced += 1;
                let after = picker.pick(&logits[kept]);
                kept += 1;
                if kept == batch.len() || batch[kept] != after || produced >= limit {
                    next = after;
                    break;
                }
            }
            model.truncate(cache, start + kept);
            h = hidden.swap_remove(kept - 1);
        }
        turns.push(said);
        let seconds = generate.elapsed().as_secs_f32();
        log(format_args!(
            "read {} in {:.1} s, wrote {produced} in {seconds:.1} s with the voice",
            ids.len(),
            (generate - read).as_secs_f32()
        ));
        if let Ok(mut times) = model::TIMES.lock() {
            for (kind, time) in times.iter() {
                note!(
                    "  {kind}: {:.0} ms per token",
                    time * 1000.0 / produced.max(1) as f64
                );
            }
            times.clear();
        }
        note!(
            "{produced} tokens in {seconds:.1} s ({:.2} tokens/s, {passes} passes)",
            produced as f32 / seconds.max(0.001)
        );
        Ok(())
    }
}

/// Prints answer text as it comes; with AERO_SPEECH set, also each finished
/// sentence as the voice would read it.
struct Printer {
    voice: Option<speech::Sentences>,
    /// Iris, when her files are next to the model: each finished sentence
    /// is spoken and its sound follows the text on stdout.
    speaker: Option<voice::Speaker>,
    /// Where Iris's files are; she is read in with the weights and let go
    /// with them, so a sleeping Aero stays small.
    voice_dir: Option<String>,
    first: bool,
    requests: Requests,
    lead: Lead,
}

/// Starts a piece of sound on stdout: this byte, the number of samples (u32,
/// little-endian), then 24 kHz 16-bit mono samples. Answer text never holds it.
const SOUND: u8 = 0x1a;

/// Starts a thing Aero asks AerOS to do: this byte, the request as a plain
/// sentence, a line end. AerOS decides whether it is on its list.
const ACTION: u8 = 0x1d;

/// Keeps the start of an answer back until there is enough of it to go on
/// talking while the rest is made; otherwise "Madrid." is followed by a
/// silence.
struct Lead {
    /// Text and sound not written out yet, and how long the sound is.
    held: Vec<u8>,
    samples: usize,
    /// The answer has begun to be spoken: nothing is kept back any more.
    open: bool,
    began: Option<std::time::Instant>,
    /// Seconds of speech made in a second, from the answers so far.
    pace: f32,
}

impl Lead {
    fn new() -> Lead {
        Lead {
            held: Vec::new(),
            samples: 0,
            open: false,
            began: None,
            pace: 1.2,
        }
    }

    /// Speech to have ready first: about what is heard while the next long
    /// sentence is made.
    fn wanted(&self) -> f32 {
        (3.5 / self.pace).clamp(1.5, 5.0)
    }

    /// Adds a piece; gives back what can be written out now.
    fn add(&mut self, bytes: Vec<u8>, samples: usize) -> Vec<u8> {
        if self.open {
            return bytes;
        }
        self.held.extend(bytes);
        self.samples += samples;
        if self.seconds() >= self.wanted() {
            self.release()
        } else {
            Vec::new()
        }
    }

    fn seconds(&self) -> f32 {
        self.samples as f32 / voice::SAMPLE_RATE as f32
    }

    fn release(&mut self) -> Vec<u8> {
        if let Some(began) = self.began.filter(|_| !self.open && self.seconds() > 1.0) {
            let pace = self.seconds() / began.elapsed().as_secs_f32().max(0.05);
            self.pace = (0.5 * self.pace + 0.5 * pace).clamp(0.3, 5.0);
        }
        self.open = true;
        std::mem::take(&mut self.held)
    }

    /// The answer is over: the rest, and ready for the next one.
    fn end(&mut self) -> Vec<u8> {
        let rest = self.release();
        self.samples = 0;
        self.open = false;
        self.began = None;
        rest
    }
}

/// Takes "[do: open Files]" out of streamed text.
#[derive(Default)]
struct Requests {
    /// From the opening bracket on, while it may still be a request.
    held: String,
}

/// Starts a line for AERO.LOG: this byte, the line, a line end. Numbers only,
/// never what was said.
const NOTE: u8 = 0x1c;

/// Puts a line in AERO.LOG, in `chat` only.
fn log(line: std::fmt::Arguments<'_>) {
    if STAGES.load(std::sync::atomic::Ordering::Relaxed) {
        println!("{}{line}", NOTE as char);
    }
}

/// Longest request, in bytes; a bracket open for longer is ordinary text.
const REQUEST_MAX: usize = 120;

impl Requests {
    /// Adds `new`; returns the text to go on with and the requests in it.
    fn take(&mut self, new: &str) -> (String, Vec<String>) {
        const START: &str = "[do:";
        let mut text = String::new();
        let mut asked = Vec::new();
        for ch in new.chars() {
            if self.held.is_empty() && ch != '[' {
                text.push(ch);
                continue;
            }
            self.held.push(ch);
            let begins = START.starts_with(&self.held) || self.held.starts_with(START);
            if begins && ch == ']' {
                let held = std::mem::take(&mut self.held);
                let inner = held.trim_start_matches(START).trim_end_matches(']');
                asked.push(inner.split_whitespace().collect::<Vec<_>>().join(" "));
            } else if !begins || ch == '\n' || self.held.len() > REQUEST_MAX {
                text.push_str(&std::mem::take(&mut self.held));
            }
        }
        (text, asked)
    }

    /// What was held back when the answer ended; a request cut short is dropped.
    fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if held.starts_with("[do:") {
            String::new()
        } else {
            held
        }
    }
}

impl Printer {
    fn new() -> Printer {
        Printer {
            voice: std::env::var("AERO_SPEECH")
                .is_ok()
                .then(speech::Sentences::default),
            speaker: None,
            voice_dir: None,
            first: true,
            requests: Requests::default(),
            lead: Lead::new(),
        }
    }

    /// Speaks with Iris (from `dir`) from now on.
    fn with_voice(mut self, dir: String) -> Printer {
        self.voice_dir = Some(dir);
        self.voice = Some(speech::Sentences::default());
        self
    }

    /// Reads Iris in, if she is not in yet. `report`: say why not on stdout
    /// (only between answers).
    fn wake(&mut self, report: bool) {
        if self.speaker.is_none()
            && let Some(dir) = self.voice_dir.as_deref()
        {
            match voice::Speaker::load(dir) {
                Ok(speaker) => self.speaker = Some(speaker),
                Err(error) => {
                    // Outside an answer AerOS puts it in AERO.LOG.
                    if report {
                        println!("no voice: {error}");
                    }
                    self.voice_dir = None;
                    self.voice = None;
                }
            }
        }
    }

    fn sleep(&mut self) {
        self.speaker = None;
    }

    /// Writes a piece, each word just ahead of its own sound, so AerOS can
    /// show the words as they are spoken.
    fn say(&mut self, piece: &speech::Piece) {
        let spoken = match self.speaker.as_ref() {
            Some(speaker) if !piece.said.is_empty() => {
                speaker.sentence(&piece.said, 1.0, self.first).ok()
            }
            _ => {
                if self.voice_dir.is_none() && !piece.said.is_empty() {
                    eprintln!("\n  say: {}", piece.said);
                }
                None
            }
        };
        let mut bytes = Vec::new();
        let mut samples = 0;
        match spoken {
            Some((mut sound, starts)) if !sound.is_empty() => {
                self.first = false;
                let pause = voice::pause_after(&piece.said);
                sound.extend(std::iter::repeat_n(0.0, pause));
                interleave(&piece.text, &sound, &starts, &mut bytes);
                samples = sound.len();
            }
            _ => bytes.extend_from_slice(piece.text.as_bytes()),
        }
        if self.speaker.is_none() {
            self.lead.open = true;
        }
        let ready = self.lead.add(bytes, samples);
        self.write(&ready);
    }

    fn write(&self, bytes: &[u8]) {
        let mut out = std::io::stdout().lock();
        let _ = std::io::Write::write_all(&mut out, bytes);
        let _ = std::io::Write::flush(&mut out);
    }

    fn text(&mut self, new: &str) {
        // The marks between text, sound and answers are never text.
        let new = new.replace([SOUND as char, ACTION as char, NOTE as char, '\u{1e}'], "");
        self.lead.began.get_or_insert_with(std::time::Instant::now);
        let (text, asked) = self.requests.take(&new);
        for request in asked {
            println!("{}{request}", ACTION as char);
        }
        self.speak(&text);
    }

    fn speak(&mut self, new: &str) {
        let Some(voice) = self.voice.as_mut() else {
            print!("{new}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            return;
        };
        for piece in voice.push(new) {
            self.say(&piece);
        }
    }

    /// The answer is over; `cut` drops what was not said yet.
    fn end(&mut self, cut: bool) {
        let held = self.requests.finish();
        self.speak(&held);
        let last = self.voice.as_mut().and_then(speech::Sentences::finish);
        if let Some(last) = last.filter(|_| !cut) {
            self.say(&last);
        }
        let rest = self.lead.end();
        if !cut {
            self.write(&rest);
        }
        println!();
        self.first = true;
    }
}

/// `text` word by word, each followed by its stretch of `sound`. `starts` are
/// the samples the spoken words begin at; there can be more or fewer of those
/// than written words ("25%" is two), so they are matched by their share.
fn interleave(text: &str, sound: &[f32], starts: &[usize], bytes: &mut Vec<u8>) {
    let mut words: Vec<&str> = Vec::new();
    for part in text.split_inclusive(char::is_whitespace) {
        match words.last() {
            // Spaces before the first word, or in a row, join a neighbour.
            Some(last) if last.trim().is_empty() || part.trim().is_empty() => {
                let end = part.as_ptr() as usize + part.len() - text.as_ptr() as usize;
                let from = last.as_ptr() as usize - text.as_ptr() as usize;
                words.pop();
                words.push(text.get(from..end).unwrap_or(part));
            }
            _ => words.push(part),
        }
    }
    let count = words.len().max(1);
    let begin = |word: usize| match word {
        0 => 0,
        _ if word >= count => sound.len(),
        _ => starts
            .get(
                ((2 * word * starts.len() + count) / (2 * count))
                    .min(starts.len().saturating_sub(1)),
            )
            .copied()
            .unwrap_or(sound.len())
            .min(sound.len()),
    };
    for (i, word) in words.iter().enumerate() {
        bytes.extend_from_slice(word.as_bytes());
        let part = sound.get(begin(i)..begin(i + 1)).unwrap_or(&[]);
        if part.is_empty() {
            continue;
        }
        bytes.push(SOUND);
        bytes.extend((part.len() as u32).to_le_bytes());
        for v in part {
            bytes.extend(((v.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
        }
    }
}

/// Answers one prompt about a picture (PPM).
fn see(
    path: &str,
    eyes: &str,
    picture: &str,
    prompt: &str,
    words: Option<&String>,
) -> std::io::Result<()> {
    let mut brain = Brain::load(path, None)?;
    let picture = vision::Picture::from_ppm(&std::fs::read(picture)?)?;
    brain.eyes = Some(eyes.to_string());
    brain.look(&picture, words.and_then(|w| w.parse().ok()).unwrap_or(LOOK))?;
    let mut printer = Printer::new();
    brain.answer(prompt, None, 220, &|| false, &mut |t| printer.text(t))?;
    printer.end(false);
    Ok(())
}

/// Answers one prompt.
fn run(path: &str, prompt: &str, limit: usize) -> std::io::Result<()> {
    let mut brain = Brain::load(path, None)?;
    let now = std::env::var("AERO_NOW").ok();
    let mut printer = Printer::new();
    brain.answer(prompt, now.as_deref(), limit, &|| false, &mut |t| {
        printer.text(t)
    })?;
    printer.end(false);
    Ok(())
}

/// Lines that ask for something other than an answer. A line starting with
/// `CLOCK` sets the date and time. `SLEEP` lets the weights go until they are
/// needed and `WAKE` reads them in ahead of a question. `STOP` ends the answer
/// being written, and so does `SLEEP`. `FORGET` ends the conversation. A line
/// starting with `FACTS` is what Aero remembers about the user, all of it.
const CLOCK: char = '\u{1}';
const SLEEP: &str = "\u{2}";
const WAKE: &str = "\u{3}";
const STOP: &str = "\u{4}";
const FACTS: char = '\u{5}';
const FORGET: &str = "\u{6}";
/// Then `<width> <height>`, a line end and the picture as 8-bit RGB: what the
/// next question is about.
const PICTURE: char = '\u{7}';
/// Between two facts.
const NEXT_FACT: char = '\u{1f}';
/// Longest list of facts read, in characters.
const MAX_FACTS: usize = 4000;

enum Heard {
    Line(String),
    Picture(std::io::Result<vision::Picture>),
}

/// The picture a `PICTURE` line announces. Its bytes are taken even when it
/// is of no use, or they would be read as questions; `None` when the size
/// makes no sense and there is no telling how many there are.
fn read_picture(
    sizes: &str,
    input: &mut dyn std::io::Read,
) -> Option<std::io::Result<vision::Picture>> {
    let (width, height) = sizes.split_once(' ')?;
    let (width, height): (usize, usize) = (width.parse().ok()?, height.parse().ok()?);
    let sides = 1..=vision::SIDE_MAX;
    if !sides.contains(&width) || !sides.contains(&height) {
        return None;
    }
    let mut rgb = vec![0u8; width * height * 3];
    Some(
        input
            .read_exact(&mut rgb)
            .and_then(|()| vision::Picture::new(width, height, rgb)),
    )
}

/// Reads stdin on a thread of its own, so a line can end an answer while it
/// is written: the count is of such lines not yet taken from the channel.
fn listen(
    stops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> std::sync::mpsc::Receiver<Heard> {
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            if !matches!(std::io::BufRead::read_line(&mut input, &mut line), Ok(read) if read > 0) {
                return;
            }
            if let Some(sizes) = line.trim().strip_prefix(PICTURE) {
                let Some(picture) = read_picture(sizes, &mut input) else {
                    return;
                };
                if send.send(Heard::Picture(picture)).is_err() {
                    return;
                }
                continue;
            }
            // Questions are short; a longer line is cut, not refused.
            let most = if line.starts_with(FACTS) {
                MAX_FACTS
            } else {
                MAX_QUESTION
            };
            let line: String = line.trim().chars().take(most).collect();
            if line == STOP || line == SLEEP {
                stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if send.send(Heard::Line(line)).is_err() {
                return;
            }
        }
    });
    lines
}

/// Questions from stdin, one per line, and the lines above. The system prompt
/// is read once. Start-up and each answer end with U+001E (record separator).
fn chat(path: &str, limit: usize, threads: Option<usize>) -> std::io::Result<()> {
    NOTES.store(
        std::env::var("AERO_VERBOSE").is_ok(),
        std::sync::atomic::Ordering::Relaxed,
    );
    STAGES.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut brain = Brain::load(path, threads)?;
    let mut now = std::env::var("AERO_NOW").ok();
    let mut printer = Printer::new();
    // Iris's files sit next to the model; without them Aero writes only.
    let dir = std::path::Path::new(path)
        .parent()
        .map(|d| d.to_string_lossy().into_owned());
    let eyes = std::path::Path::new(path).with_file_name(EYES);
    brain.eyes = eyes.is_file().then(|| eyes.to_string_lossy().into_owned());
    if let Some(dir) = dir.filter(|_| std::env::var_os("AERO_QUIET").is_none()) {
        if std::path::Path::new(&dir).join("kitten-en.vox").is_file() {
            printer = printer.with_voice(dir);
            stage("voice found");
        } else {
            stage("no voice files");
        }
    }
    println!("\u{1e}");
    use std::sync::atomic::Ordering::SeqCst;
    let stops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for heard in listen(stops.clone()) {
        let line = match heard {
            Heard::Line(line) => line,
            Heard::Picture(picture) => {
                // The question after it is answered either way.
                let seen = picture.and_then(|picture| brain.look(&picture, LOOK));
                if let Err(error) = seen {
                    brain.blind = true;
                    note!("picture not seen: {error}");
                }
                continue;
            }
        };
        if let Some(time) = line.strip_prefix(CLOCK) {
            now = Some(time.to_string());
            continue;
        }
        if let Some(facts) = line.strip_prefix(FACTS) {
            brain.facts_now = facts
                .split(NEXT_FACT)
                .map(|fact| fact.trim().to_string())
                .filter(|fact| !fact.is_empty())
                .collect();
            continue;
        }
        match line.as_str() {
            "" => {}
            FORGET => brain.forget(),
            STOP => {
                stops.fetch_sub(1, SeqCst);
            }
            SLEEP => {
                stops.fetch_sub(1, SeqCst);
                brain.sleep();
                printer.sleep();
            }
            WAKE => {
                let started = std::time::Instant::now();
                brain.wake()?;
                let weights = started.elapsed().as_secs_f32();
                printer.wake(true);
                let voice = started.elapsed().as_secs_f32();
                brain.open(now.as_deref(), limit + QUESTION_ROOM)?;
                let ready = started.elapsed().as_secs_f32();
                log(format_args!(
                    "awake: weights {weights:.1} s, voice {voice:.1} s, ready {ready:.1} s"
                ));
            }
            question => {
                printer.wake(false);
                let stop = || stops.load(SeqCst) > 0;
                brain.answer(question, now.as_deref(), limit, &stop, &mut |t| {
                    if !stop() {
                        printer.text(t)
                    }
                })?;
                printer.end(stop());
                println!("\u{1e}");
                // The next question finds its opening read already.
                if !stop() {
                    brain.open(now.as_deref(), limit + QUESTION_ROOM)?;
                }
            }
        }
    }
    Ok(())
}

/// Longest question read, in characters.
const MAX_QUESTION: usize = 2000;

/// Times the Q4_0 kernels on one thread (a 2560 x 4096 matrix).
fn bench() {
    let (cols, rows) = (2560usize, 4096usize);
    let mut seed = 0x9e37_79b9u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut matrix = Vec::new();
    for _ in 0..rows * cols / 32 {
        matrix.extend_from_slice(&0x2c00u16.to_le_bytes());
        for _ in 0..16 {
            matrix.push(next() as u8);
        }
    }
    let inputs: Vec<Vec<kernels::Q8Block>> = (0..8)
        .map(|_| {
            let x: Vec<f32> = (0..cols)
                .map(|_| (next() % 2000) as f32 / 1000.0 - 1.0)
                .collect();
            let mut q = Vec::new();
            kernels::quantize(&x, &mut q);
            q
        })
        .collect();
    let row_bytes = cols / 32 * quant::Q4_0_BLOCK;
    let started = std::time::Instant::now();
    let mut sink = 0.0f32;
    for row in matrix.chunks_exact(row_bytes) {
        sink += kernels::dot_q4_0(row, &inputs[0]);
    }
    let single = started.elapsed().as_secs_f64();
    let group: Vec<&[kernels::Q8Block]> = inputs.iter().map(Vec::as_slice).collect();
    let mut out = [0.0f32; 8];
    let started = std::time::Instant::now();
    for row in matrix.chunks_exact(row_bytes) {
        kernels::dot_q4_0_multi(row, &group, &mut out);
        sink += out[0];
    }
    let multi = started.elapsed().as_secs_f64();
    let mut copy = Vec::new();
    matrix
        .chunks_exact_mut(row_bytes * kernels::PACK)
        .for_each(|strip| kernels::pack_rows::<{ quant::Q4_0_BLOCK }>(strip, &mut copy));
    let mut sums = [[0.0f32; kernels::PACK]; kernels::GROUP];
    let mut packed = |n: usize| {
        let started = std::time::Instant::now();
        for strip in matrix.chunks_exact(row_bytes * kernels::PACK) {
            kernels::dot_packed(strip, false, &group[..n], &mut sums);
            sink += sums[0][0];
        }
        started.elapsed().as_secs_f64() * 1e9 / (rows * cols / 32 * n) as f64
    };
    let (packed_one, packed_eight) = (packed(1), packed(8));
    let blocks = (rows * cols / 32) as f64;
    println!(
        "packed: one input {packed_one:.2} ns/block; 8 inputs {packed_eight:.2} ns per block-input"
    );
    println!("avx2+fma detected: {}", kernels::has_avx2());
    println!(
        "one input: {:.1} ns/block; 8 inputs: {:.1} ns per block-input ({sink})",
        single * 1e9 / blocks,
        multi * 1e9 / blocks / 8.0
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("info") if args.len() == 3 => match info(&args[2]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("aero-brain: {error}");
                ExitCode::FAILURE
            }
        },
        Some("chat") if args.len() >= 3 => {
            let limit = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(256);
            let threads = args.get(4).and_then(|n| n.parse().ok());
            match chat(&args[2], limit, threads) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("aero-brain: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("speak") if args.len() == 3 => {
            let mut voice = speech::Sentences::default();
            for piece in voice.push(&args[2]).into_iter().chain(voice.finish()) {
                println!("{}", piece.said);
            }
            ExitCode::SUCCESS
        }
        Some("say") if args.len() == 5 => {
            let started = std::time::Instant::now();
            let result = voice::Speaker::load(&args[2]).and_then(|speaker| {
                voice::set_threads(
                    std::thread::available_parallelism()
                        .map_or(4, |n| n.get().saturating_sub(4).max(2)),
                );
                let loaded = started.elapsed().as_secs_f32();
                let audio = speaker.say(&args[3], 1.0)?;
                eprintln!(
                    "loaded in {loaded:.2} s, spoke {:.2} s of sound in {:.2} s",
                    audio.len() as f32 / voice::SAMPLE_RATE as f32,
                    started.elapsed().as_secs_f32() - loaded
                );
                voice::write_wav(&args[4], &audio)
            });
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("aero-brain: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("g2p-check") if args.len() == 4 => match g2p::compare(&args[2], &args[3]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("aero-brain: {error}");
                ExitCode::FAILURE
            }
        },
        Some("voice-check") if args.len() == 4 => match voice::compare(&args[2], &args[3]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("aero-brain: {error}");
                ExitCode::FAILURE
            }
        },
        Some("see") if args.len() >= 6 => {
            match see(&args[2], &args[3], &args[4], &args[5], args.get(6)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("aero-brain: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("bench") => {
            bench();
            ExitCode::SUCCESS
        }
        Some("run") if args.len() >= 4 => {
            let limit = args.get(4).and_then(|n| n.parse().ok()).unwrap_or(64);
            match run(&args[2], &args[3], limit) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("aero-brain: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!(
                "usage: aero-brain info <model.gguf> | run <model.gguf> <prompt> [max tokens] | chat <model.gguf> [max tokens] [threads] | speak <text>"
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits what `interleave` wrote into its words and their samples.
    fn split(bytes: &[u8]) -> (String, Vec<usize>) {
        let (mut text, mut lengths, mut at) = (Vec::new(), Vec::new(), 0);
        while let Some(&byte) = bytes.get(at) {
            if byte == SOUND {
                let count = u32::from_le_bytes(bytes[at + 1..at + 5].try_into().unwrap()) as usize;
                lengths.push(count);
                at += 5 + count * 2;
            } else {
                text.push(byte);
                at += 1;
            }
        }
        (String::from_utf8(text).unwrap(), lengths)
    }

    #[test]
    fn words_travel_with_their_sound() {
        let sound = vec![0.1f32; 1000];
        for (text, starts) in [
            (" About 25% of  it.", &[0usize, 200, 300, 500, 800][..]),
            ("one two three four", &[0, 500]),
            ("word", &[]),
            ("", &[0]),
            (" ", &[0, 10]),
            ("odd starts here", &[900, 100, 5000]),
        ] {
            let mut bytes = Vec::new();
            interleave(text, &sound, starts, &mut bytes);
            let (written, lengths) = split(&bytes);
            assert_eq!(written, text);
            if starts.is_sorted() && !text.is_empty() {
                assert_eq!(lengths.iter().sum::<usize>(), sound.len(), "{text:?}");
            }
        }
        let mut bytes = Vec::new();
        interleave(
            " About 25% of  it.",
            &sound,
            &[0, 200, 300, 500, 800],
            &mut bytes,
        );
        assert_eq!(split(&bytes).1, [200, 300, 300, 200]);
    }

    #[test]
    fn requests_leave_the_text() {
        let whole = "[do: turn the  brightness down] Done. See a[1] and [do it]. [do: open Files]";
        for size in [1, 2, 5, 200] {
            let mut requests = Requests::default();
            let (mut text, mut asked) = (String::new(), Vec::new());
            let chars: Vec<char> = whole.chars().collect();
            for part in chars.chunks(size) {
                let (more, found) = requests.take(&part.iter().collect::<String>());
                text.push_str(&more);
                asked.extend(found);
            }
            text.push_str(&requests.finish());
            assert_eq!(text, " Done. See a[1] and [do it]. ");
            assert_eq!(asked, ["turn the brightness down", "open Files"]);
        }
        let mut requests = Requests::default();
        let long = format!("[do: {}", "x".repeat(300));
        assert_eq!(requests.take(&long).0, long);
        assert_eq!(requests.take("[do: open").0, "");
        assert_eq!(requests.finish(), "");
    }

    #[test]
    fn a_short_start_waits_for_more() {
        let second = voice::SAMPLE_RATE;
        let mut lead = Lead::new();
        assert!(lead.add(b"Madrid. ".to_vec(), second / 2).is_empty());
        assert_eq!(lead.add(b"more".to_vec(), 3 * second), b"Madrid. more");
        assert_eq!(lead.add(b" then".to_vec(), second), b" then");
        assert!(lead.end().is_empty());
        // The next answer waits again, and a short one comes at its end.
        assert!(lead.add(b"Four.".to_vec(), second / 2).is_empty());
        assert_eq!(lead.end(), b"Four.");
        // A slow computer gets further ahead first, within reason.
        lead.pace = 0.3;
        assert_eq!(lead.wanted(), 5.0);
        lead.pace = 5.0;
        assert_eq!(lead.wanted(), 1.5);
    }

    #[test]
    fn picks_are_likely_ones() {
        let mut logits = vec![-5.0f32; 50];
        (logits[7], logits[9], logits[11]) = (3.0, 2.5, 0.5);
        let mut picker = Picker {
            heat: 0.7,
            seed: 99,
        };
        let mut seen = [0usize; 50];
        (0..1000).for_each(|_| seen[picker.pick(&logits) as usize] += 1);
        assert!(seen[7] > seen[9] && seen[9] > 100);
        assert_eq!(seen[7] + seen[9], 1000);
        picker.heat = 0.0;
        assert_eq!(picker.pick(&logits), 7);
        assert_eq!(picker.pick(&[]), 0);
    }
}
