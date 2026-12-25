//! Typing a name in Files or on the desktop goes to the item it begins with.

use super::*;

/// A pause this long ends a name: the next letter begins another one.
const PAUSE_NS: u64 = 1_000_000_000;

#[derive(Clone, Copy)]
pub(super) struct TypeAhead {
    typed: shell::Text<64>,
    at_ns: u64,
}

impl TypeAhead {
    pub(super) const NEW: Self = Self {
        typed: shell::Text::new(),
        at_ns: 0,
    };

    /// A name is being typed: a space belongs to it.
    pub(super) fn active(&self, now_ns: u64) -> bool {
        !self.typed.as_str().is_empty() && now_ns.saturating_sub(self.at_ns) < PAUSE_NS
    }

    /// Takes a letter and gives the item to go to from `selected`. The same
    /// letter again goes to the next item that begins with it.
    pub(super) fn take<'a>(
        &mut self,
        letter: char,
        names: impl Iterator<Item = &'a str> + Clone,
        selected: Option<usize>,
        now_ns: u64,
    ) -> Option<usize> {
        if !self.active(now_ns) {
            self.typed.clear();
        }
        self.at_ns = now_ns;
        let mut bytes = [0u8; 4];
        let letter = &*letter.encode_utf8(&mut bytes);
        let again = self.typed.as_str() == letter;
        let first = self.typed.as_str().is_empty();
        if !again {
            let _ = self.typed.push_str_checked(letter);
        }
        let from = selected.map_or(0, |at| at.saturating_add(usize::from(first || again)));
        let typed = self.typed.as_str();
        let mut found = names
            .enumerate()
            .filter(|(_, name)| begins_with(name, typed))
            .map(|(index, _)| index);
        let earliest = found.next()?;
        if earliest >= from {
            return Some(earliest);
        }
        Some(found.find(|index| *index >= from).unwrap_or(earliest))
    }
}

/// Capitals and small letters are the same.
fn begins_with(name: &str, typed: &str) -> bool {
    let mut name = name.chars().flat_map(char::to_lowercase);
    typed
        .chars()
        .flat_map(char::to_lowercase)
        .all(|letter| name.next() == Some(letter))
}

/// Letters find items, go on to the next one, and never open anything by
/// themselves.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    const NAMES: [&str; 5] = ["Alpha.txt", "alps", "Beta", "my notes", "\u{c4}pfel"];
    let mut typing = TypeAhead::NEW;
    let mut now = 1;
    let mut type_in = |text: &str, mut selected: Option<usize>, pause: bool| {
        now += if pause { PAUSE_NS } else { PAUSE_NS / 10 };
        let mut found = None;
        for letter in text.chars() {
            found = typing.take(letter, NAMES.iter().copied(), selected, now);
            selected = found.or(selected);
        }
        found
    };
    let finds = type_in("b", None, true) == Some(2)
        && type_in("ALPS", None, true) == Some(1)
        && type_in("my n", Some(2), true) == Some(3)
        && type_in("\u{e4}", None, true) == Some(4)
        && type_in("x", Some(2), true).is_none();
    let goes_on = type_in("a", None, true) == Some(0)
        && type_in("a", Some(0), false) == Some(1)
        && type_in("a", Some(1), false) == Some(0);
    let begins_again =
        type_in("al", None, true) == Some(0) && type_in("b", Some(0), true) == Some(2);
    let mut decoder = KeyDecoder::new();
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let quiet = (0x02..=0x35)
        .filter(|code| !matches!(code, 0x0e | 0x0f | 0x1c | 0x1d | 0x2a))
        .all(|code| {
            let Some(key) = decoder.feed(code) else {
                return true;
            };
            state.handle(key);
            matches!(key, DesktopKey::Character(_))
                && state.app == DesktopApp::None
                && state.overlay == Overlay::None
                && !aeros_layer_open(&state)
        });
    icons::get().select_none();
    let ok = finds && goes_on && begins_again && quiet;
    serial::format(format_args!(
        "AEROS_TYPE_TO_FIND finds={finds} goes_on={goes_on} pause={begins_again} letters_open_nothing={quiet} verified={ok}\n"
    ));
    ok
}
