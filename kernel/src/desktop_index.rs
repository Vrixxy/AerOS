//! The names of the user's files, for Spotlight: every folder under Home,
//! read a few at a time while Spotlight is open and forgotten when it closes.

use super::*;

const MOST_NAMES: usize = 20_000;
const MOST_BYTES: usize = 1 << 20;
const SLICE_NS: u64 = 3_000_000;
/// The result list holds this many files.
pub(super) const MOST_FOUND: usize = 4;

struct Item {
    parent: u32,
    start: u32,
    length: u16,
    folder: bool,
}

pub(super) struct Index {
    /// Home first, then everything found, the least deep first.
    items: Vec<Item>,
    names: String,
    next: usize,
    reading: bool,
}

pub(super) static INDEX: crate::sync::TicketLock<Index> =
    crate::sync::TicketLock::new(Index::EMPTY);

impl Index {
    const EMPTY: Self = Self {
        items: Vec::new(),
        names: String::new(),
        next: 0,
        reading: false,
    };

    pub fn start(&mut self, home: &str) {
        *self = Self::EMPTY;
        self.reading = self.add(0, home, true);
    }

    pub fn forget(&mut self) {
        *self = Self::EMPTY;
    }

    fn add(&mut self, parent: usize, name: &str, folder: bool) -> bool {
        let (Ok(parent), Ok(start), Ok(length)) = (
            u32::try_from(parent),
            u32::try_from(self.names.len()),
            u16::try_from(name.len()),
        ) else {
            return false;
        };
        if self.items.len() >= MOST_NAMES || self.names.len() + name.len() > MOST_BYTES {
            return false;
        }
        self.names.push_str(name);
        self.items.push(Item {
            parent,
            start,
            length,
            folder,
        });
        true
    }

    fn name(&self, index: usize) -> &str {
        self.items
            .get(index)
            .and_then(|item| {
                let start = item.start as usize;
                self.names.get(start..start + usize::from(item.length))
            })
            .unwrap_or("")
    }

    /// `None` when it is longer than a path may be.
    fn path(&self, index: usize) -> Option<shell::Text<256>> {
        let mut steps = Vec::new();
        let mut at = index;
        while at != 0 {
            steps.push(at);
            // A folder always comes before what is in it.
            at = (self.items.get(at)?.parent as usize).min(at - 1);
        }
        let mut path: shell::Text<256> = shell::Text::new();
        let mut fits = path.push_str_checked(self.name(0));
        for &step in steps.iter().rev() {
            fits = fits && path.push_str_checked("/") && path.push_str_checked(self.name(step));
        }
        fits.then_some(path)
    }

    /// Reads the next folder; false when there is none left. Nothing in a
    /// locked folder may show up here, and what is in the Trash is not
    /// looked for.
    fn step(&mut self) -> bool {
        while self.items.get(self.next).is_some_and(|item| !item.folder) {
            self.next += 1;
        }
        let folder = self.next;
        if !self.reading || folder >= self.items.len() {
            self.reading = false;
            return false;
        }
        self.next += 1;
        let Some(path) = self.path(folder) else {
            return true;
        };
        let path = path.as_str();
        if crate::settings::locked_folder(path).is_some() || trash::is_trash(path) {
            return true;
        }
        let room = MOST_NAMES.saturating_sub(self.items.len());
        let (rows, _) = list_directory(path, room.min(MOST_ITEMS));
        if !rows
            .iter()
            .all(|row| self.add(folder, row.name_str(), row.is_dir))
        {
            self.reading = false;
        }
        true
    }

    /// Reads on until `until`; true if there was anything to read.
    pub fn read(&mut self, until: u64) -> bool {
        let mut read = false;
        while self.step() {
            read = true;
            if crate::time::monotonic_nanoseconds() >= until {
                break;
            }
        }
        read
    }

    /// Reads for a part of a frame.
    pub fn read_slice(&mut self) -> bool {
        self.reading && self.read(crate::time::monotonic_nanoseconds() + SLICE_NS)
    }

    /// The best places for `text`: the whole name, then its start, then any
    /// part of it, and the least deep of equals first.
    pub fn find(&self, text: &str) -> Vec<(shell::Text<256>, bool)> {
        let wanted: Vec<char> = text.trim().chars().flat_map(char::to_lowercase).collect();
        let mut best: [Vec<usize>; 3] = [const { Vec::new() }; 3];
        if wanted.is_empty() {
            return Vec::new();
        }
        for index in 1..self.items.len() {
            if let Some(places) =
                rank(self.name(index), &wanted).and_then(|rank| best.get_mut(rank))
                && places.len() < MOST_FOUND
            {
                places.push(index);
            }
        }
        best.iter()
            .flatten()
            .filter_map(|&index| Some((self.path(index)?, self.items.get(index)?.folder)))
            .take(MOST_FOUND)
            .collect()
    }
}

/// 0: `name` is what is wanted, 1: starts with it, 2: has it somewhere.
fn rank(name: &str, wanted: &[char]) -> Option<usize> {
    let starts = |text: &str| {
        let mut letters = text.chars().flat_map(char::to_lowercase);
        wanted
            .iter()
            .all(|&letter| letters.next() == Some(letter))
            .then(|| letters.next().is_none())
    };
    if let Some(whole) = starts(name) {
        return Some(usize::from(!whole));
    }
    name.char_indices()
        .skip(1)
        .any(|(at, _)| name.get(at..).is_some_and(|rest| starts(rest).is_some()))
        .then_some(2)
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let base = alloc::format!("{}/SEEKTEST", home_directory());
    let path = |rest: &str| alloc::format!("{base}{rest}");
    for folder in ["", "/Trips", "/Trips/Ohrid", "/Safe"] {
        let _ = vfs::create_directory(&path(folder), 0o777);
    }
    for file in [
        "/Trips/Ohrid/Čoln.txt",
        "/Trips/old coln.txt",
        "/Trips/coln.txt.bak",
        "/coln.txt",
        "/Safe/coln.txt",
        "/.coln.txt",
    ] {
        let _ = save_whole(&path(file), b"x");
    }
    let locked = crate::settings::set_folder_locked(&path("/Safe"), true);
    let mut index = Index::EMPTY;
    index.start(&base);
    while index.read(0) {}
    let find = |text: &str| -> Vec<String> {
        index
            .find(text)
            .iter()
            .filter_map(|(found, _)| Some(String::from(found.as_str().strip_prefix(&base)?)))
            .collect()
    };
    let deep = find("čoln") == ["/Trips/Ohrid/Čoln.txt"] && find("OHRID") == ["/Trips/Ohrid"];
    let ordered = find("coln.txt") == ["/coln.txt", "/Trips/coln.txt.bak", "/Trips/old coln.txt"];
    let private = locked && find("safe") == ["/Safe"];
    crate::settings::set_folder_locked(&path("/Safe"), false);
    let nothing = find("  ").is_empty() && find("no such file").is_empty();
    // Full means the rest is left out, not that reading goes wrong.
    let mut full = Index::EMPTY;
    full.start("/x");
    let capped = (0..MOST_NAMES + 5)
        .filter(|_| full.add(0, "name", false))
        .count()
        == MOST_NAMES - 1
        && full.find("name").len() == MOST_FOUND;
    jobs::add(
        jobs::Kind::Delete,
        &base,
        "",
        "",
        true,
        jobs::After::Nothing,
    );
    let cleared = jobs::play(true) && vfs::metadata(&base).is_err();
    let verified = deep && ordered && private && nothing && capped && cleared;
    crate::serial::format(format_args!(
        "AEROS_FILE_SEARCH deep={deep} ordered={ordered} locked_kept_out={private} nothing={nothing} capped={capped} cleared={cleared} verified={verified}\n"
    ));
    verified
}
