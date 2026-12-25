//! What the settings are; [`crate::data`] holds them, taken from Search itself.
use crate::data::{GROUPS, ITEMS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Page {
    #[default]
    General,
    Appearance,
    Themes,
    Tabs,
    Browsing,
    Spaces,
    SignIns,
    Passwords,
    Privacy,
    Ai,
    Extensions,
    Keyboard,
    About,
    WhatsNew,
}

impl Page {
    pub const ALL: [Self; 14] = [
        Self::General,
        Self::Appearance,
        Self::Themes,
        Self::Tabs,
        Self::Browsing,
        Self::Spaces,
        Self::SignIns,
        Self::Passwords,
        Self::Privacy,
        Self::Ai,
        Self::Extensions,
        Self::Keyboard,
        Self::About,
        Self::WhatsNew,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Themes => "Themes",
            Self::Tabs => "Tabs",
            Self::Browsing => "Browsing",
            Self::Spaces => "Spaces & Pins",
            Self::SignIns => "Sign-Ins",
            Self::Passwords => "Passwords",
            Self::Privacy => "Privacy",
            Self::Ai => "AI",
            Self::Extensions => "Extensions",
            Self::Keyboard => "Keyboard & Mouse",
            Self::About => "About",
            Self::WhatsNew => "What's New",
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::General => "gearshape",
            Self::Appearance => "paintbrush",
            Self::Themes => "photo.artframe",
            Self::Tabs => "square.on.square",
            Self::Browsing => "globe",
            Self::Spaces => "square.stack",
            Self::SignIns => "person.badge.key",
            Self::Passwords => "key",
            Self::Privacy => "hand.raised",
            Self::Ai => "sparkles",
            Self::Extensions => "puzzlepiece.extension",
            Self::Keyboard => "keyboard",
            Self::About => "info.circle",
            Self::WhatsNew => "sparkle",
        }
    }
}

#[derive(Debug)]
pub struct Group {
    pub id: &'static str,
    pub page: Page,
    pub title: &'static str,
    pub icon: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Control,
    Action,
    /// The control goes under the words, over the whole width.
    Wide,
    Note,
}

/// What a setting is changed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Switch,
    Segments(&'static [&'static str]),
    Menu(&'static [&'static str]),
    Pictures(&'static [&'static str]),
    Ticks(&'static [&'static str]),
    Buttons(&'static [&'static str]),
    Slider,
    Steps,
    /// Always on.
    Always,
    /// A view of its own, or only a place for the settings within it.
    Custom,
}

#[derive(Debug)]
pub struct Item {
    pub id: &'static str,
    pub group: &'static str,
    pub icon: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
    pub more: Option<&'static str>,
    pub words: &'static str,
    pub kind: Kind,
    /// It counts only while this other one is on.
    pub parent: Option<&'static str>,
    /// It is drawn as a line of this other one.
    pub within: Option<&'static str>,
    pub advanced: bool,
    pub find_only: bool,
    pub on: bool,
    pub choice: Choice,
}

/// A command of the menus, with the Mac's key for it.
#[derive(Debug)]
pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub section: &'static str,
    pub keys: &'static str,
}

pub fn item(id: &str) -> Option<&'static Item> {
    ITEMS.iter().find(|item| item.id == id)
}

pub fn group(id: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|group| group.id == id)
}

pub fn groups(page: Page) -> impl Iterator<Item = &'static Group> {
    GROUPS.iter().filter(move |group| group.page == page)
}

pub fn items(group: &str) -> impl Iterator<Item = &'static Item> {
    ITEMS.iter().filter(move |item| item.group == group && !item.find_only && !item.advanced && item.within.is_none())
}

pub fn advanced(page: Page) -> impl Iterator<Item = &'static Item> {
    groups(page).flat_map(|group| {
        ITEMS
            .iter()
            .filter(move |item| item.group == group.id && item.advanced && !item.find_only && item.within.is_none())
    })
}

pub fn lines(of: &str) -> impl Iterator<Item = &'static Item> {
    ITEMS.iter().filter(move |item| item.within == Some(of))
}

/// Whether every word of `query` is somewhere in what the setting says.
pub fn found(item: &Item, query: &str) -> bool {
    let has = |text: &str, word: &str| {
        text.as_bytes().windows(word.len()).any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
    };
    let page = group(item.group).map_or("", |group| group.title);
    query
        .split_whitespace()
        .take(16)
        .all(|word| [item.title, item.detail, item.words, page].iter().any(|text| has(text, word)))
}
