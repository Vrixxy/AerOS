//! Undo and redo for file work in Files and on the desktop. An action keeps
//! what it moved and what it made; taking it back moves those items back and
//! puts what was made into the Trash, so undoing never deletes anything.
//! Doing that is itself recorded, which is what redo plays.

use super::*;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Actions that are remembered, and the most items of one.
const ACTIONS: usize = 30;
const MOST_STEPS: usize = 4_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Act {
    Move,
    Copy,
    Rename,
    Delete,
    Create,
    Restore,
    Extract,
    Compress,
}

impl Act {
    const fn undo_label(self) -> &'static str {
        match self {
            Self::Move => "Undo move",
            Self::Copy => "Undo copy",
            Self::Rename => "Undo rename",
            Self::Delete => "Undo delete",
            Self::Create => "Undo new item",
            Self::Restore => "Undo restore",
            Self::Extract => "Undo extract",
            Self::Compress => "Undo compress",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Copy => "copy",
            Self::Rename => "rename",
            Self::Delete => "delete",
            Self::Create => "new item",
            Self::Restore => "restore",
            Self::Extract => "extract",
            Self::Compress => "compress",
        }
    }
}

enum Step {
    /// What was at the first path is at the second now.
    Moved(String, String),
    Made(String),
}

struct Action {
    id: u32,
    act: Act,
    steps: Vec<Step>,
    /// It had more items than are kept, so it can't be taken back whole.
    cut: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The user does something new.
    Do,
    Undo,
    Redo,
}

/// Which action the work done now belongs to. Background work carries it.
#[derive(Clone, Copy)]
pub(super) struct Ticket {
    id: u32,
    act: Act,
    way: Way,
}

struct History {
    done: VecDeque<Action>,
    undone: VecDeque<Action>,
    now: Option<Ticket>,
    next: u32,
}

static HISTORY: crate::sync::TicketLock<History> = crate::sync::TicketLock::new(History {
    done: VecDeque::new(),
    undone: VecDeque::new(),
    now: None,
    next: 1,
});

/// While this lives, file work is recorded as one action.
pub(super) struct Recording(Option<Ticket>);

impl Drop for Recording {
    fn drop(&mut self) {
        HISTORY.lock().now = self.0;
    }
}

fn start(act: Act, way: Way) -> Recording {
    let mut history = HISTORY.lock();
    let id = history.next;
    history.next = id.wrapping_add(1);
    Recording(history.now.replace(Ticket { id, act, way }))
}

/// What happens from now on is `act`, unless it is part of a larger action.
pub(super) fn record(act: Act) -> Recording {
    if let Some(now) = current() {
        return Recording(Some(now));
    }
    start(act, Way::Do)
}

pub(super) fn current() -> Option<Ticket> {
    HISTORY.lock().now
}

/// Goes on with an action, in background work.
pub(super) fn resume(ticket: Option<Ticket>) -> Recording {
    Recording(core::mem::replace(&mut HISTORY.lock().now, ticket))
}

fn add(step: Step) {
    let mut history = HISTORY.lock();
    let history = &mut *history;
    let Some(now) = history.now else {
        return;
    };
    if now.way == Way::Do {
        history.undone.clear();
    }
    let list = if now.way == Way::Undo {
        &mut history.undone
    } else {
        &mut history.done
    };
    if !list.iter().any(|action| action.id == now.id) {
        if list.len() == ACTIONS {
            list.pop_front();
        }
        list.push_back(Action {
            id: now.id,
            act: now.act,
            steps: Vec::new(),
            cut: false,
        });
    }
    if let Some(action) = list.iter_mut().find(|action| action.id == now.id) {
        if action.steps.len() == MOST_STEPS {
            action.cut = true;
        } else {
            action.steps.push(step);
        }
    }
}

pub(super) fn moved(from: &str, to: &str) {
    add(Step::Moved(String::from(from), String::from(to)));
}

pub(super) fn made(path: &str) {
    add(Step::Made(String::from(path)));
}

/// Another person may be at the computer.
pub(super) fn forget() {
    let mut history = HISTORY.lock();
    history.done.clear();
    history.undone.clear();
}

/// The menu entry for taking back the last action, if there is one.
pub(super) fn label() -> Option<&'static str> {
    let history = HISTORY.lock();
    history.done.back().map(|action| action.act.undo_label())
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(parts) => parts,
        None => ("/", path),
    }
}

/// Moves what is at `is` back to `was`, or next to what has its name now.
fn put_back(was: &str, is: &str) -> Result<(), &'static str> {
    let found = vfs::metadata(is).map_err(jobs::plain)?;
    let (folder, name) = split(was);
    let bin = trash::folder_of(is);
    if folder == bin {
        return trash::move_to_trash(is, name).map_err(jobs::plain);
    }
    if vfs::metadata(folder).is_err() {
        return Err("the folder it was in is gone");
    }
    if vfs::same_volume(is, folder) {
        let given = move_unique(is, folder, name).map_err(jobs::plain)?;
        icons::renamed(is, &alloc::format!("{folder}/{}", given.as_str()));
    } else {
        let is_folder = found.mode & 0o170000 == 0o040000;
        jobs::add(
            jobs::Kind::Move,
            is,
            folder,
            name,
            is_folder,
            jobs::After::Nothing,
        );
    }
    let (from, given) = split(is);
    if from == bin {
        trash::set_origin(from, given, None);
    }
    Ok(())
}

/// Takes back the last action (or, for `again`, what was taken back last):
/// its name, and what went wrong with an item.
fn take_back(again: bool) -> Option<(Act, Option<&'static str>)> {
    let action = {
        let mut history = HISTORY.lock();
        let list = if again {
            &mut history.undone
        } else {
            &mut history.done
        };
        list.pop_back()?
    };
    let _recording = start(action.act, if again { Way::Redo } else { Way::Undo });
    let mut failure = action.cut.then_some("it had too many items for all of it");
    for step in action.steps.iter().rev() {
        let result = match step {
            Step::Moved(was, is) => put_back(was, is),
            Step::Made(path) => vfs::metadata(path)
                .and_then(|_| trash::move_to_trash(path, split(path).1))
                .map_err(jobs::plain),
        };
        if let Err(message) = result {
            failure = failure.or(Some(message));
        }
    }
    Some((action.act, failure))
}

impl DesktopState {
    /// Ctrl+Z, or Ctrl+Shift+Z with `again`.
    pub(super) fn files_undo(&mut self, again: bool) {
        let mut message: shell::Text<96> = shell::Text::new();
        let _ = if jobs::busy() {
            message.write_str("wait until the file work is done, or stop it")
        } else {
            match (take_back(again), again) {
                (None, false) => message.write_str("nothing to undo"),
                (None, true) => message.write_str("nothing to redo"),
                (Some((act, None)), false) => write!(message, "undone: {}", act.name()),
                (Some((act, None)), true) => write!(message, "done again: {}", act.name()),
                (Some((act, Some(failure))), _) => {
                    write!(message, "{}: {failure}", act.undo_label())
                }
            }
        };
        self.files_selected = usize::MAX;
        self.files_reload();
        self.files_set_status(message.as_str());
        if self.app != DesktopApp::Files {
            let (first, rest) = message.as_str().split_at_checked(1).unwrap_or(("", ""));
            let text = alloc::format!("{}{rest}", first.to_ascii_uppercase());
            crate::notify::push(1, "Files", &text);
        }
        trash::look_again();
        icons::get().look_again();
    }
}

/// Does, takes back and does again a rename, a replacing move, a copy and a
/// deletion, and checks the files after each.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let base = alloc::format!("{}/FUNDO", home_directory());
    let path = |rest: &str| alloc::format!("{base}{rest}");
    let holds = |rest: &str, wanted: &[u8]| {
        let mut buffer = [0u8; 32];
        shell::read_file(&path(rest), &mut buffer)
            .is_ok_and(|length| buffer.get(..length) == Some(wanted))
    };
    let there = |rest: &str| vfs::metadata(&path(rest)).is_ok();
    let clear = || {
        jobs::add(
            jobs::Kind::Delete,
            &base,
            "",
            "",
            true,
            jobs::After::Nothing,
        );
        jobs::play(true)
    };
    if there("") {
        clear();
    }
    for part in ["", "/a", "/b"] {
        let _ = vfs::create_directory(&path(part), 0o777);
    }
    let saved = save_whole(&path("/a/undo-one.txt"), b"one").is_ok()
        && save_whole(&path("/b/undo-one.txt"), b"other").is_ok();
    forget();
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let back = |again: bool| {
        matches!(take_back(again), Some((_, None))) && (!jobs::busy() || jobs::play(true))
    };

    let source = [path("/a/undo-one.txt")];
    let first = |place: bool| {
        if place {
            holds("/a/undo-one.txt", b"one") && holds("/b/undo-one.txt", b"other")
        } else {
            holds("/b/undo-one.txt", b"one") && !there("/a/undo-one.txt")
        }
    };
    state.files_put_now(&source, &path("/b"), true, clash::Taken::Replace);
    let replaced = first(false) && back(false) && first(true) && back(true) && first(false);
    let replaced = replaced && back(false) && first(true) && !there("/b/undo-one (2).txt");

    state.files_put_now(&source, &path(""), false, clash::Taken::KeepBoth);
    let copied = jobs::play(true)
        && holds("/undo-one.txt", b"one")
        && back(false)
        && !there("/undo-one.txt")
        && holds("/a/undo-one.txt", b"one")
        && back(true)
        && holds("/undo-one.txt", b"one");

    state.files_trash(&[path("/a"), path("/undo-one.txt")]);
    let deleted = !there("/a")
        && !there("/undo-one.txt")
        && back(false)
        && holds("/a/undo-one.txt", b"one")
        && holds("/undo-one.txt", b"one");
    // Something new: what was taken back can't be done again any more.
    {
        let _recording = record(Act::Rename);
        let (from, to) = (path("/undo-one.txt"), path("/undo-two.txt"));
        if vfs::rename_noreplace(&from, &to).is_ok() {
            moved(&from, &to);
        }
    }
    let renamed = holds("/undo-two.txt", b"one")
        && take_back(true).is_none()
        && back(false)
        && holds("/undo-one.txt", b"one")
        && back(true)
        && holds("/undo-two.txt", b"one");
    // The file is gone by now: that is said, and nothing else changes.
    let gone = vfs::remove(&path("/undo-two.txt"), false).is_ok()
        && matches!(take_back(false), Some((_, Some(_))));
    forget();
    let cleared = clear() && !there("");
    let verified = saved && replaced && copied && deleted && renamed && gone && cleared;
    crate::serial::format(format_args!(
        "AEROS_UNDO replaced={replaced} copied={copied} deleted={deleted} renamed={renamed} gone={gone} cleared={cleared} verified={verified}\n"
    ));
    verified
}
