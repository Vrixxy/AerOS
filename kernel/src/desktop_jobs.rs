//! File work that can take a while: copying, moving to another drive and
//! deleting folders. It runs a slice per desktop frame with a progress pill,
//! so nothing freezes. A move is copied, read back and compared before the
//! original goes. If anything fails or the user stops it, the original is
//! still whole and what was written of the copy is taken away again.

use super::*;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// How long one frame may spend on file work.
const SLICE_NS: u64 = 8_000_000;
/// And at most, when the frames themselves take long: half the time goes to
/// the work, whatever the machine's speed.
const LONGEST_SLICE_NS: u64 = 100_000_000;
const CHUNK: usize = 64 * 1024;
const MOST_ENTRIES: usize = 100_000;
/// Work done sooner than this shows no pill.
const PILL_AFTER_NS: u64 = 600_000_000;
const PILL_FADE_NS: u64 = 220_000_000;
/// Work that took longer than this says so when it is done.
const TELL_AFTER_NS: u64 = 4_000_000_000;
/// What handling one item counts for in the progress bar, in bytes.
pub(super) const ITEM_WORK: u64 = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Copy,
    Move,
    Delete,
    /// Unpacking and making a ZIP file.
    Extract,
    Compress,
}

impl Kind {
    fn doing(self) -> &'static str {
        match self {
            Self::Copy => "Copying",
            Self::Move => "Moving",
            Self::Delete => "Deleting",
            Self::Extract => "Extracting",
            Self::Compress => "Compressing",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Copy => "Copied",
            Self::Move => "Moved",
            Self::Delete => "Deleted",
            Self::Extract => "Extracted",
            Self::Compress => "Compressed",
        }
    }
}

/// What is left to do once an item is where it goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    Nothing,
    /// It went into the Trash, which remembers where it was.
    Remember,
    /// It takes its name from the item that had it.
    Replace,
}

/// One file or folder of a task: its path below the task's item ("" is the
/// item itself, else "/name...").
struct Entry {
    path: String,
    folder: bool,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Finding out what is in it.
    Look(usize),
    Copy(usize),
    /// Reading the copy back next to the original.
    Check(usize),
    /// Taking the original away, last entry first.
    Remove(usize),
}

struct Open {
    input: u32,
    output: u32,
    offset: usize,
}

struct Task {
    kind: Kind,
    from: String,
    /// The folder it goes into and the name it should get there.
    into: String,
    name: String,
    /// The path it got; empty until something was made there.
    to: String,
    after: After,
    /// The action it is part of, for undoing.
    undo: Option<undo::Ticket>,
    /// Tidying up after a failure: not worth telling.
    quiet: bool,
    entries: Vec<Entry>,
    phase: Phase,
    open: Option<Open>,
    /// For `Extract` and `Compress`, in place of the phases.
    zip: Option<zips::Work>,
    work: u64,
    done: u64,
}

struct Queue {
    tasks: VecDeque<Task>,
    /// When the work began (0: nothing to do), and when it ended.
    began_ns: u64,
    ended_ns: u64,
    finished: usize,
    kind: Kind,
    label: shell::Text<40>,
    /// The path of what was made last.
    made: String,
    failure: Option<&'static str>,
}

static QUEUE: crate::sync::TicketLock<Queue> = crate::sync::TicketLock::new(Queue {
    tasks: VecDeque::new(),
    began_ns: 0,
    ended_ns: 0,
    finished: 0,
    kind: Kind::Copy,
    label: shell::Text::new(),
    made: String::new(),
    failure: None,
});

pub(super) fn plain(failure: vfs::VfsError) -> &'static str {
    match failure {
        vfs::VfsError::NoSpace | vfs::VfsError::NodeLimit => "there isn't enough room",
        vfs::VfsError::PermissionDenied => "it may not be changed",
        vfs::VfsError::NotFound => "it is no longer there",
        other => shell::vfs_error(other),
    }
}

fn join(base: &str, rest: &str) -> Result<String, &'static str> {
    let path = alloc::format!("{base}{rest}");
    if path.len() > vfs::PATH_BYTES {
        return Err("a name in that folder is too long");
    }
    Ok(path)
}

/// Makes something in `into` under the first free name like `name`, so that
/// nothing is ever replaced, and returns its path.
pub(super) fn free_place<T>(
    into: &str,
    name: &str,
    make: impl Fn(&str) -> Result<T, vfs::VfsError>,
) -> Result<(String, T), &'static str> {
    let folder = join(into.trim_end_matches('/'), "/")?;
    let mut free = FileName::new();
    for attempt in 1..1_000 {
        if !numbered_name(name, attempt, &mut free) {
            return Err("the name is too long");
        }
        let path = join(&folder, free.as_str())?;
        match make(&path) {
            Err(vfs::VfsError::Exists) => {}
            Err(failure) => return Err(plain(failure)),
            Ok(made) => return Ok((path, made)),
        }
    }
    Err("too many items with that name are there")
}

/// Whether `bytes` more fit on the drive `folder` is on.
pub(super) fn room_for(folder: &str, bytes: u64) -> Result<(), &'static str> {
    if let Some((mount, _)) = crate::datafs::route(folder)
        && let Some((_, free)) = crate::datafs::space(mount)
        && bytes > free
    {
        return Err("there isn't enough room");
    }
    Ok(())
}

impl Task {
    /// Does one small piece; false once everything is done.
    fn step(&mut self, buffers: &mut [Vec<u8>; 2]) -> Result<bool, &'static str> {
        if let (Some(zip), Some(made)) = (self.zip.as_mut(), self.entries.first_mut()) {
            return zip.step(&mut zips::Place {
                from: &self.from,
                into: &self.into,
                name: &self.name,
                to: &mut self.to,
                folder: &mut made.folder,
                work: &mut self.work,
                done: &mut self.done,
            });
        }
        match self.phase {
            Phase::Look(index) => self.look(index)?,
            Phase::Copy(index) => self.copy(index, &mut buffers[0])?,
            Phase::Check(index) => self.check(index, buffers)?,
            Phase::Remove(0) => return Ok(false),
            Phase::Remove(index) => {
                let entry = &self.entries[index - 1];
                vfs::remove(&join(&self.from, &entry.path)?, entry.folder).map_err(plain)?;
                self.done += ITEM_WORK;
                self.phase = Phase::Remove(index - 1);
            }
        }
        Ok(self.phase != Phase::Remove(0))
    }

    fn look(&mut self, index: usize) -> Result<(), &'static str> {
        let Some(entry) = self.entries.get(index) else {
            return self.looked();
        };
        self.phase = Phase::Look(index + 1);
        if !entry.folder {
            return Ok(());
        }
        let inside = entry.path.clone();
        let directory = vfs::open_directory(&join(&self.from, &inside)?).map_err(plain)?;
        let mut result = Ok(());
        while result.is_ok() {
            let entry = match vfs::next_directory_entry(directory) {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(failure) => {
                    result = Err(plain(failure));
                    break;
                }
            };
            let name = entry
                .name
                .get(..entry.name_len as usize)
                .and_then(|name| core::str::from_utf8(name).ok());
            match name {
                Some("" | "." | "..") => {}
                Some(_) if self.entries.len() == MOST_ENTRIES => {
                    result = Err("it holds too many items");
                }
                Some(name) => self.entries.push(Entry {
                    path: alloc::format!("{inside}/{name}"),
                    folder: entry.kind == 4,
                    size: entry.size,
                }),
                None => result = Err("a name in that folder can't be read"),
            }
        }
        let _ = vfs::close(directory);
        result
    }

    /// Everything is known: how much there is to do, and whether it fits.
    fn looked(&mut self) -> Result<(), &'static str> {
        let bytes = self
            .entries
            .iter()
            .fold(0u64, |sum, entry| sum.saturating_add(entry.size));
        let items = self.entries.len() as u64 * ITEM_WORK;
        self.work = match self.kind {
            Kind::Delete => items,
            Kind::Copy | Kind::Extract | Kind::Compress => bytes.saturating_add(items),
            // Copied, compared, removed.
            Kind::Move => bytes.saturating_mul(2).saturating_add(items * 3),
        };
        if self.kind == Kind::Delete {
            self.phase = Phase::Remove(self.entries.len());
            return Ok(());
        }
        room_for(&self.into, bytes)?;
        self.phase = Phase::Copy(0);
        Ok(())
    }

    fn copy(&mut self, index: usize, buffer: &mut [u8]) -> Result<(), &'static str> {
        if let Some(open) = self.open.as_mut() {
            let read = vfs::read_at(open.input, open.offset, buffer).map_err(plain)?;
            if read == 0 {
                self.close().map_err(plain)?;
                self.done += ITEM_WORK;
                self.phase = Phase::Copy(index + 1);
                return Ok(());
            }
            let bytes = buffer.get(..read).ok_or("it can't be read")?;
            if vfs::write_at(open.output, open.offset, bytes).map_err(plain)? != read {
                return Err("there isn't enough room");
            }
            open.offset += read;
            self.done += read as u64;
            return Ok(());
        }
        let Some(entry) = self.entries.get(index) else {
            self.phase = if self.kind == Kind::Move {
                Phase::Check(0)
            } else {
                Phase::Remove(0)
            };
            return Ok(());
        };
        let from = join(&self.from, &entry.path)?;
        let make = |to: &str| {
            if entry.folder {
                vfs::create_directory(to, 0o755).map(|()| None)
            } else {
                vfs::open_file(to, true, true, false, 0o644, true).map(Some)
            }
        };
        let input = if entry.folder {
            None
        } else {
            Some(vfs::open_file(&from, false, false, false, 0, false).map_err(plain)?)
        };
        let made = if index == 0 {
            free_place(&self.into, &self.name, make).map(|(path, output)| {
                self.to = path;
                output
            })
        } else {
            join(&self.to, &entry.path).and_then(|to| make(&to).map_err(plain))
        };
        match (input, made) {
            (Some(input), Ok(Some(output))) => {
                self.open = Some(Open {
                    input,
                    output,
                    offset: 0,
                });
            }
            (input, made) => {
                if let Some(input) = input {
                    let _ = vfs::close(input);
                }
                made?;
                self.done += ITEM_WORK;
                self.phase = Phase::Copy(index + 1);
            }
        }
        Ok(())
    }

    fn check(&mut self, index: usize, buffers: &mut [Vec<u8>; 2]) -> Result<(), &'static str> {
        const DIFFERS: &str = "the copy doesn't match";
        let [first, second] = buffers;
        if let Some(open) = self.open.as_mut() {
            let read = vfs::read_at(open.input, open.offset, first).map_err(plain)?;
            let mut have = 0;
            while have < read.max(1) {
                let at = open.offset + have;
                let room = second.get_mut(have..).ok_or(DIFFERS)?;
                match vfs::read_at(open.output, at, room).map_err(plain)? {
                    0 => break,
                    count => have += count,
                }
            }
            if first.get(..read) != second.get(..have) {
                return Err(DIFFERS);
            }
            if read == 0 {
                self.close().map_err(plain)?;
                self.done += ITEM_WORK;
                self.phase = Phase::Check(index + 1);
            } else {
                open.offset += read;
                self.done += read as u64;
            }
            return Ok(());
        }
        let Some(entry) = self.entries.get(index) else {
            self.phase = Phase::Remove(self.entries.len());
            return Ok(());
        };
        let from = join(&self.from, &entry.path)?;
        let to = join(&self.to, &entry.path)?;
        if entry.folder {
            let there = vfs::metadata(&to).map_err(plain)?;
            if there.mode & 0o170000 != 0o040000 {
                return Err(DIFFERS);
            }
            self.done += ITEM_WORK;
            self.phase = Phase::Check(index + 1);
            return Ok(());
        }
        let input = vfs::open_file(&from, false, false, false, 0, false).map_err(plain)?;
        match vfs::open_file(&to, false, false, false, 0, false) {
            Ok(output) => {
                self.open = Some(Open {
                    input,
                    output,
                    offset: 0,
                });
                Ok(())
            }
            Err(failure) => {
                let _ = vfs::close(input);
                Err(plain(failure))
            }
        }
    }

    fn close(&mut self) -> Result<(), vfs::VfsError> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        let _ = vfs::close(open.input);
        vfs::close(open.output)
    }

    /// Gives up: closes what is open, and returns the task that takes the
    /// unfinished copy away. Once the original is being removed the copy is
    /// complete and checked, so it stays.
    fn give_up(&mut self) -> Option<Task> {
        let _ = self.close();
        self.zip = None;
        if self.to.is_empty() || matches!(self.phase, Phase::Remove(_)) {
            return None;
        }
        let folder = self.entries.first().is_some_and(|entry| entry.folder);
        let mut tidy = Task::new(Kind::Delete, &self.to, "", "", folder);
        tidy.quiet = true;
        Some(tidy)
    }

    fn new(kind: Kind, from: &str, into: &str, name: &str, folder: bool) -> Self {
        Self {
            kind,
            from: String::from(from),
            into: String::from(into),
            name: String::from(name),
            to: String::new(),
            after: After::Nothing,
            undo: undo::current(),
            quiet: false,
            entries: vec![Entry {
                path: String::new(),
                folder,
                size: 0,
            }],
            phase: Phase::Look(0),
            open: None,
            zip: None,
            work: 0,
            done: 0,
        }
    }
}

/// Queues work on `from` (a file or a folder): copied or moved into the
/// folder `into` as `name`, or numbered if that is taken, or deleted.
pub(super) fn add(kind: Kind, from: &str, into: &str, name: &str, folder: bool, after: After) {
    let mut task = Task::new(kind, from, into, name, folder);
    task.after = after;
    if let (false, Ok(found)) = (folder, vfs::metadata(from)) {
        task.entries[0].size = found.size;
    }
    enqueue(task);
}

/// Queues ZIP work: `from` is the file it is about, and what it makes goes
/// into the folder `into` as `name`, or numbered if that is taken.
pub(super) fn add_zip(kind: Kind, from: &str, into: &str, name: &str, work: zips::Work) {
    let mut task = Task::new(kind, from, into, name, false);
    task.zip = Some(work);
    enqueue(task);
}

fn enqueue(task: Task) {
    let mut queue = QUEUE.lock();
    if queue.tasks.is_empty() {
        queue.began_ns = crate::time::monotonic_nanoseconds().max(1);
        queue.ended_ns = 0;
        queue.finished = 0;
        queue.failure = None;
    }
    queue.kind = task.kind;
    queue.tasks.push_back(task);
}

pub(super) fn busy() -> bool {
    !QUEUE.lock().tasks.is_empty()
}

/// What is said when something `uses` meets is to be moved, renamed or deleted.
pub(super) const IN_USE: &str = "in use; wait until the file work is done, or stop it";

/// Whether file work reads or makes the item at `path`, something in it, or a
/// folder it is in.
pub(super) fn uses(path: &str) -> bool {
    let meets = |used: &str| within(used, path) || within(path, used);
    QUEUE.lock().tasks.iter().any(|task| {
        meets(&task.from)
            || meets(&task.to)
            || within(&task.into, path)
            || task.zip.as_ref().is_some_and(|zip| zip.reads(meets))
    })
}

/// Whether `path` is `folder` or in it.
fn within(path: &str, folder: &str) -> bool {
    !folder.is_empty()
        && path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The "failure" when the user stops the work.
const STOPPED: &str = "you stopped it";

/// Stops everything that is waiting or running; an unfinished copy goes.
pub(super) fn stop() {
    let mut queue = QUEUE.lock();
    if let Some(mut task) = queue.tasks.pop_front() {
        let tidy = if task.quiet {
            Some(task)
        } else {
            queue.failure = Some(STOPPED);
            queue.kind = task.kind;
            queue.label.clear();
            let _ = queue.label.write_str("Stopping");
            task.give_up()
        };
        queue.tasks.clear();
        queue.tasks.extend(tidy);
    }
}

/// What the pill shows now: its words, how far the work is (`None` while
/// that isn't known), and how far the pill is in (255: fully).
pub(super) fn view(now: u64) -> Option<(shell::Text<40>, Option<i32>, u8)> {
    let queue = QUEUE.lock();
    if queue.began_ns == 0 {
        return None;
    }
    let shown = now
        .saturating_sub(queue.began_ns)
        .saturating_sub(PILL_AFTER_NS);
    if queue.ended_ns != 0 {
        let gone = now.saturating_sub(queue.ended_ns);
        let was_in = queue.ended_ns.saturating_sub(queue.began_ns) > PILL_AFTER_NS;
        if !was_in || gone >= PILL_FADE_NS {
            return None;
        }
        let alpha = 255 - (gone * 255 / PILL_FADE_NS) as u8;
        return Some((queue.label, Some(1_000), alpha));
    }
    if shown == 0 {
        return None;
    }
    let (work, done) = queue.tasks.iter().fold((0u64, 0u64), |(work, done), task| {
        (
            work.saturating_add(task.work),
            done.saturating_add(task.done),
        )
    });
    let known = queue
        .tasks
        .front()
        .is_some_and(|task| task.work > 0 && !task.quiet);
    let permille = (u128::from(done) * 1_000 / u128::from(work.max(1))).min(1_000) as i32;
    Some((
        queue.label,
        known.then_some(permille),
        (shown * 255 / PILL_FADE_NS).min(255) as u8,
    ))
}

/// Where the pill is, for a click on it (which stops the work).
pub(super) fn pill_shown(now: u64) -> bool {
    view(now).is_some() && busy()
}

/// What a finished batch says.
enum Outcome {
    Running,
    Done(Kind, usize, bool),
    Failed(Kind, &'static str),
}

/// The time for file work in a frame that comes `since_last` after the one
/// before it (after a pause there is none before it).
const fn slice(since_last: u64) -> u64 {
    match since_last / 2 {
        half if half < SLICE_NS || since_last > 2_000_000_000 => SLICE_NS,
        half if half > LONGEST_SLICE_NS => LONGEST_SLICE_NS,
        half => half,
    }
}

const _: () = assert!(
    slice(16_000_000) == SLICE_NS
        && slice(60_000_000) == 30_000_000
        && slice(900_000_000) == LONGEST_SLICE_NS
        && slice(60_000_000_000) == SLICE_NS
);

/// Works until the slice is used up.
fn run(now: u64) -> Outcome {
    static LAST_NS: AtomicU64 = AtomicU64::new(0);
    let budget = slice(now.saturating_sub(LAST_NS.swap(now, Ordering::Relaxed)));
    static BUFFERS: crate::sync::TicketLock<[Vec<u8>; 2]> =
        crate::sync::TicketLock::new([Vec::new(), Vec::new()]);
    let mut queue = QUEUE.lock();
    let queue = &mut *queue;
    if queue.tasks.is_empty() {
        return Outcome::Running;
    }
    let mut buffers = BUFFERS.lock();
    for buffer in buffers.iter_mut() {
        buffer.resize(CHUNK, 0);
    }
    while crate::time::monotonic_nanoseconds().saturating_sub(now) < budget {
        let waiting = queue.tasks.len();
        let Some(task) = queue.tasks.front_mut() else {
            break;
        };
        if !task.quiet {
            queue.label.clear();
            let doing = task.kind.doing();
            let _ = match (waiting, task.entries.len()) {
                (1, 0 | 1) => {
                    let name = task.from.rsplit('/').next().unwrap_or("");
                    write!(queue.label, "{doing} {name}")
                }
                (1, items) => write!(queue.label, "{doing} {items} items"),
                (more, _) => write!(queue.label, "{doing}, {more} to go"),
            };
        }
        match task.step(&mut buffers) {
            Ok(true) => {}
            Ok(false) => {
                if let Some(task) = queue.tasks.pop_front()
                    && !task.quiet
                {
                    queue.finished += 1;
                    queue.made.clone_from(&task.to);
                    let _recording = undo::resume(task.undo);
                    match task.kind {
                        Kind::Move => undo::moved(&task.from, &task.to),
                        Kind::Copy | Kind::Extract | Kind::Compress => undo::made(&task.to),
                        Kind::Delete => {}
                    }
                    let name = clash::last_name(&task.to);
                    match task.after {
                        After::Nothing => {}
                        After::Remember => {
                            trash::set_origin(&task.into, name, Some(&task.from));
                        }
                        After::Replace => {
                            if clash::take_place(&task.into, name, &task.name).is_err()
                                && queue.failure.is_none()
                            {
                                queue.failure = Some(clash::BOTH_KEPT);
                                queue.kind = task.kind;
                            }
                        }
                    }
                }
            }
            Err(failure) => {
                if let Some(mut task) = queue.tasks.pop_front() {
                    if !task.quiet && queue.failure.is_none() {
                        queue.failure = Some(failure);
                        queue.kind = task.kind;
                        queue.made.clone_from(&task.from);
                    }
                    // One item that can't be deleted keeps none of the
                    // others; a copy that failed would fail again.
                    if task.kind != Kind::Delete {
                        queue.tasks.clear();
                    }
                    queue.tasks.extend(task.give_up());
                }
            }
        }
    }
    if !queue.tasks.is_empty() {
        return Outcome::Running;
    }
    for buffer in buffers.iter_mut() {
        *buffer = Vec::new();
    }
    let ended = crate::time::monotonic_nanoseconds();
    queue.ended_ns = ended;
    match queue.failure {
        Some(failure) => Outcome::Failed(queue.kind, failure),
        None => Outcome::Done(
            queue.kind,
            queue.finished,
            ended.saturating_sub(queue.began_ns) > TELL_AFTER_NS,
        ),
    }
}

impl DesktopState {
    /// One slice of the waiting file work; true when something shown changed.
    pub(super) fn jobs_tick(&mut self) -> bool {
        let now = crate::time::monotonic_nanoseconds();
        if !busy() {
            return view(now).is_some();
        }
        let mut message: shell::Text<96> = shell::Text::new();
        match run(now) {
            Outcome::Running => return view(now).is_some(),
            Outcome::Done(kind @ (Kind::Extract | Kind::Compress), _, tell) => {
                let made = QUEUE.lock().made.clone();
                let made = clash::last_name(&made);
                let link = if kind == Kind::Extract { "to" } else { "into" };
                let _ = write!(message, "{} {link} {made}", kind.done());
                if tell {
                    crate::notify::push(1, "Files", message.as_str());
                }
            }
            Outcome::Failed(Kind::Extract, failure) if zips::for_linux(failure) => {
                let path = QUEUE.lock().made.clone();
                let said = self.open_in_linux(&path);
                let said = said.as_ref().map_or("", shell::Text::as_str);
                let (first, rest) = failure.split_at_checked(1).unwrap_or(("", failure));
                let _ = write!(message, "{}{rest}. {said}", first.to_ascii_uppercase());
                crate::notify::push(1, clash::last_name(&path), message.as_str());
            }
            Outcome::Done(kind, items, tell) => {
                let plural = if items == 1 { "" } else { "s" };
                let _ = write!(message, "{} {items} item{plural}", kind.done());
                if tell {
                    crate::notify::push(1, "Files", message.as_str());
                }
            }
            Outcome::Failed(kind, STOPPED) => {
                let _ = write!(message, "{} stopped", kind.doing());
            }
            Outcome::Failed(kind, failure) => {
                let _ = write!(message, "{} stopped: {failure}", kind.doing());
                crate::notify::push(1, "Files", message.as_str());
            }
        }
        match self.app {
            DesktopApp::Files => self.files_reload(),
            DesktopApp::Trash => {
                self.trash_reload();
                self.trash_set_status(message.as_str());
            }
            _ => trash::look_again(),
        }
        self.files_set_status(message.as_str());
        true
    }
}

/// Plays the frames of work that ends well (`wanted`) or not, for tests.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn play(wanted: bool) -> bool {
    for _ in 0..2_000 {
        match run(crate::time::monotonic_nanoseconds()) {
            Outcome::Running if busy() => {}
            Outcome::Running => return false,
            Outcome::Done(..) => return wanted,
            Outcome::Failed(..) => return !wanted,
        }
    }
    false
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    const BASE: &str = "/tmp/FJOBS";
    let path = |rest: &str| alloc::format!("{BASE}{rest}");
    let there = |rest: &str| vfs::metadata(&path(rest)).is_ok();
    let holds = |rest: &str, wanted: &[u8]| {
        let mut buffer = [0u8; 32];
        shell::read_file(&path(rest), &mut buffer)
            .is_ok_and(|length| buffer.get(..length) == Some(wanted))
    };
    let whole = |root: &str| {
        holds(&alloc::format!("{root}/one.txt"), b"one")
            && holds(&alloc::format!("{root}/in/two.txt"), b"two")
            && there(&alloc::format!("{root}/in/empty"))
    };
    for folder in ["", "/src", "/src/in", "/src/in/empty", "/dst"] {
        let _ = vfs::create_directory(&path(folder), 0o777);
    }
    let _ = save_whole(&path("/src/one.txt"), b"one");
    let _ = save_whole(&path("/src/in/two.txt"), b"two");
    let start = |kind: Kind, from: &str, into: &str| {
        add(kind, &path(from), &path(into), "src", true, After::Nothing);
    };
    start(Kind::Copy, "/src", "/dst");
    let copied = play(true) && whole("/dst/src") && whole("/src");
    // The name is taken now: both are kept.
    start(Kind::Move, "/dst/src", "/dst");
    let kept_both = play(true) && whole("/dst/src (2)") && !there("/dst/src");
    // A copy that doesn't match its original must not cost the original.
    let mut buffers = [vec![0u8; CHUNK], vec![0u8; CHUNK]];
    let mut task = Task::new(Kind::Move, &path("/src"), &path("/dst"), "src", true);
    let mut spoiled = false;
    let mut caught = false;
    for _ in 0..200 {
        if !spoiled && task.phase == Phase::Check(0) {
            spoiled = save_whole(&path("/dst/src/in/two.txt"), b"tw0").is_ok();
        }
        match task.step(&mut buffers) {
            Ok(true) => {}
            Ok(false) => break,
            Err(_) => {
                caught = true;
                break;
            }
        }
    }
    let tidied = task
        .give_up()
        .is_some_and(|mut tidy| (0..200).any(|_| matches!(tidy.step(&mut buffers), Ok(false))));
    let compared = spoiled && caught && tidied && whole("/src") && !there("/dst/src");
    // Stopped half way: the original is whole, the half copy is gone.
    start(Kind::Move, "/src", "/dst");
    {
        let mut queue = QUEUE.lock();
        if let Some(task) = queue.tasks.front_mut() {
            while !matches!(task.phase, Phase::Copy(3)) {
                if !matches!(task.step(&mut buffers), Ok(true)) {
                    break;
                }
            }
        }
    }
    let half = there("/dst/src");
    // Meanwhile neither what it reads nor where it writes may go away.
    let in_use = ["/src", "/src/in/two.txt", "/dst", "/dst/src", ""]
        .iter()
        .all(|rest| uses(&path(rest)))
        && !uses(&path("/ds"))
        && !uses(&path("/dst/other"));
    let mut state = DesktopState::new();
    state.files_trash(&[path("/src")]);
    let in_use = in_use && whole("/src") && state.files_status.as_str() == IN_USE;
    stop();
    let stopped = half && play(false) && whole("/src") && !there("/dst/src");
    start(Kind::Copy, "/src", "/nowhere");
    let refused = play(false) && whole("/src");
    add(Kind::Delete, BASE, "", "", true, After::Nothing);
    let deleted = play(true) && !there("");
    QUEUE.lock().began_ns = 0;
    let in_use = in_use && !uses(BASE);
    let verified = copied && kept_both && compared && stopped && in_use && refused && deleted;
    crate::serial::format(format_args!(
        "AEROS_FILE_JOBS copied={copied} kept_both={kept_both} compared={compared} stopped={stopped} in_use={in_use} refused={refused} deleted={deleted} verified={verified}\n"
    ));
    verified
}
