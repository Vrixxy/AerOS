//! What Aero remembers about the user between chats: short lines in
//! `/data/AEROMEM.DAT`, which programs can't read and a forgotten-password
//! reset erases. The decoy account has no memory and adds none.

use crate::sync::TicketLock;
use crate::vfs;

const PATH: &str = "/data/AEROMEM.DAT";
/// Facts kept, and the longest one in bytes. Aero reads all of them in
/// before its first chat, so there can't be many.
const FACTS: usize = 24;
pub const FACT_MAX: usize = 110;
const FILE_MAX: usize = FACTS * (FACT_MAX + 1);

type Fact = crate::shell::Text<FACT_MAX>;

struct Memory {
    facts: [Fact; FACTS],
    count: usize,
    loaded: bool,
    /// Counts changes, so the engine is told only when there is news.
    version: u32,
}

static MEMORY: TicketLock<Memory> = TicketLock::new(Memory {
    facts: [const { Fact::new() }; FACTS],
    count: 0,
    loaded: false,
    version: 1,
});

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Added {
    Yes,
    /// It was there already.
    Known,
    Full,
    /// Nothing to remember, too long, a secret, or it could not be kept.
    No,
}

impl Memory {
    const fn facts(&self) -> &[Fact] {
        self.facts.split_at(self.count).0
    }

    fn add(&mut self, text: &str) -> Added {
        let text = text.trim().trim_end_matches('.');
        let odd = |ch: char| ch.is_control();
        if text.is_empty()
            || text.len() > FACT_MAX
            || text.chars().any(odd)
            || crate::aero_commands::names_secret(text)
        {
            return Added::No;
        }
        if self
            .facts()
            .iter()
            .any(|fact| fact.as_str().eq_ignore_ascii_case(text))
        {
            return Added::Known;
        }
        let Some(slot) = self.facts.get_mut(self.count) else {
            return Added::Full;
        };
        let mut fact = Fact::new();
        let _ = core::fmt::Write::write_str(&mut fact, text);
        *slot = fact;
        self.count += 1;
        Added::Yes
    }

    /// Drops every fact that has all the words of `about`; how many.
    fn forget(&mut self, about: &str) -> usize {
        const SMALL: [&str; 9] = ["the", "user", "that", "about", "is", "a", "an", "of", "has"];
        fn words(text: &str) -> impl Iterator<Item = &str> {
            text.split(|ch: char| !ch.is_alphanumeric())
                .map(|word| word.strip_suffix('s').unwrap_or(word))
                .filter(|word| !word.is_empty())
        }
        let wanted = || words(about).filter(|w| !SMALL.iter().any(|s| s.eq_ignore_ascii_case(w)));
        if wanted().next().is_none() {
            return 0;
        }
        let mut kept = 0;
        let before = self.count;
        for index in 0..before {
            let Some(fact) = self.facts.get(index).copied() else {
                break;
            };
            let matches = wanted().all(|w| words(fact.as_str()).any(|f| f.eq_ignore_ascii_case(w)));
            if !matches && let Some(slot) = self.facts.get_mut(kept) {
                *slot = fact;
                kept += 1;
            }
        }
        self.cut(kept);
        before - kept
    }

    fn cut(&mut self, count: usize) {
        for fact in self.facts.iter_mut().skip(count) {
            *fact = Fact::new();
        }
        self.count = count;
    }

    /// Reads lines; a bad one is skipped.
    fn read(&mut self, bytes: &[u8]) {
        self.cut(0);
        for line in bytes.split(|&byte| byte == b'\n').take(FACTS * 2) {
            if let Ok(line) = core::str::from_utf8(line) {
                let _ = self.add(line);
            }
        }
    }

    fn load(&mut self) {
        if self.loaded {
            return;
        }
        let mut bytes = [0u8; FILE_MAX];
        let length = vfs::as_system(|| {
            let descriptor = vfs::open_file(PATH, false, false, false, 0, false)?;
            let read = vfs::read(descriptor, &mut bytes);
            let _ = vfs::close(descriptor);
            read
        });
        self.read(bytes.get(..length.unwrap_or(0)).unwrap_or(&[]));
        self.loaded = true;
    }

    fn save(&mut self) -> bool {
        self.version = self.version.wrapping_add(1).max(1);
        let mut bytes = [0u8; FILE_MAX];
        let mut length = 0;
        for fact in self.facts.iter().take(self.count) {
            let text = fact.as_str().as_bytes();
            let end = length + text.len();
            let Some(place) = bytes.get_mut(length..end + 1) else {
                return false;
            };
            let (body, line_end) = place.split_at_mut(text.len());
            body.copy_from_slice(text);
            line_end.copy_from_slice(b"\n");
            length = end + 1;
        }
        let bytes = bytes.get(..length).unwrap_or(&[]);
        vfs::as_system(|| {
            if length == 0 {
                return matches!(
                    vfs::remove(PATH, false),
                    Ok(()) | Err(vfs::VfsError::NotFound)
                );
            }
            let Ok(descriptor) = vfs::open_file(PATH, true, false, true, 0o600, true) else {
                return false;
            };
            let written = vfs::write(descriptor, bytes, false) == Ok(length);
            let _ = vfs::close(descriptor);
            written
        })
    }
}

pub fn remember(text: &str) -> Added {
    if crate::desktop::decoy_session() {
        return Added::No;
    }
    let mut memory = MEMORY.lock();
    memory.load();
    let added = memory.add(text);
    if added == Added::Yes && !memory.save() {
        // Not kept on the disk: don't pretend it is remembered.
        let count = memory.count - 1;
        memory.cut(count);
        return Added::No;
    }
    added
}

/// Forgets what `about` names; how many facts that was.
pub fn forget(about: &str) -> usize {
    if crate::desktop::decoy_session() {
        return 0;
    }
    let mut memory = MEMORY.lock();
    memory.load();
    let gone = memory.forget(about);
    if gone > 0 {
        let _ = memory.save();
    }
    gone
}

pub fn forget_all() -> bool {
    let mut memory = MEMORY.lock();
    memory.cut(0);
    memory.loaded = true;
    memory.save()
}

/// The number the engine was last told, for `tell`. 0 was never used.
pub fn version() -> u32 {
    if crate::desktop::decoy_session() {
        // A list of its own (empty), told once.
        return u32::MAX;
    }
    MEMORY.lock().version
}

/// Hands every fact to `out`, in order.
pub fn tell(mut out: impl FnMut(&str)) {
    if crate::desktop::decoy_session() {
        return;
    }
    let mut memory = MEMORY.lock();
    memory.load();
    memory.facts().iter().for_each(|fact| out(fact.as_str()));
}

/// AEROS_AERO_MEMORY, on a memory of its own (the user's is left alone).
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let mut memory = Memory {
        facts: [const { Fact::new() }; FACTS],
        count: 0,
        loaded: true,
        version: 1,
    };
    let kept = memory.add("the user's sister is called Maya.") == Added::Yes
        && memory.add("The user's sister is called Maya") == Added::Known
        && memory.add("the user is vegetarian") == Added::Yes
        && memory.count == 2;
    let refused = memory.add(" ") == Added::No
        && memory.add("two\nlines") == Added::No
        && memory.add("the user's Wi-Fi Password is hunter2") == Added::No
        && memory.add(core::str::from_utf8(&[b'x'; FACT_MAX + 1]).unwrap_or("")) == Added::No;
    let forgets = memory.forget("the user") == 0
        && memory.forget("the user's brother") == 0
        && memory.forget("the user's sister") == 1
        && memory
            .facts()
            .iter()
            .map(Fact::as_str)
            .eq(["the user is vegetarian"]);
    for index in 0..2 * FACTS {
        let mut fact = Fact::new();
        let _ = core::fmt::Write::write_fmt(&mut fact, format_args!("number {index}"));
        let _ = memory.add(fact.as_str());
    }
    let bounded = memory.count == FACTS && memory.add("one more") == Added::Full;
    // A damaged file: the good lines are kept.
    memory.read(b"likes tea\n\xff\xfe\n\n\x07bell\nplays chess");
    let damaged = memory
        .facts()
        .iter()
        .map(Fact::as_str)
        .eq(["likes tea", "plays chess"]);
    let private = vfs::as_user(true, || {
        vfs::open_file(PATH, true, false, false, 0o600, true)
            == Err(vfs::VfsError::PermissionDenied)
    });
    let verified = kept && refused && forgets && bounded && damaged && private;
    crate::serial::format(format_args!(
        "AEROS_AERO_MEMORY kept={kept} refused={refused} forgets={forgets} bounded={bounded} damaged_file={damaged} private={private} verified={verified}\n"
    ));
    verified
}
