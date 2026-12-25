//! What the host tells the interface: tabs, spaces, bookmarks and the rest.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::action::{Action, Ask, EntryId, FolderId, GroupId, List, SpaceId, TabId};
use crate::canvas::ImageId;

/// A site's picture, or its letter where there is none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub image: Option<ImageId>,
    pub letter: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sound {
    #[default]
    None,
    Playing,
    Muted,
}

/// A camera or a microphone a page asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Device {
    #[default]
    None,
    Active,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentWork {
    #[default]
    None,
    Idle,
    Working,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Safety {
    #[default]
    None,
    Secure,
    /// The page came privately, but not all of it did.
    Partly,
    BadCertificate,
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Refused,
    Offline,
    Timeout,
    Insecure,
    NotFound,
    Retrying,
    Crashed,
    Memory,
    Captive,
    Document,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Translation {
    Working { from: String },
    Done { from: String },
    Failed { why: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pin {
    #[default]
    None,
    Square,
    Row,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub site: String,
    pub address: String,
    pub mark: Mark,
    pub pin: Pin,
    pub group: Option<GroupId>,
    pub folder: Option<FolderId>,
    pub blank: bool,
    pub loading: bool,
    /// How far down the page has been read, in thousandths.
    pub read: u16,
    pub sound: Sound,
    pub asleep: bool,
    pub kept_awake: bool,
    pub private: bool,
    pub test: bool,
    pub recording: bool,
    pub camera: Device,
    pub microphone: Device,
    pub blocked_popups: Vec<String>,
    pub translation: Option<Translation>,
    pub agent: AgentWork,
    /// The page peeked at from this tab.
    pub peek: Option<Mark>,
    /// A pin that has gone to another page than its own.
    pub wandered: bool,
    pub unread: u16,
    pub zoom: u16,
    pub safety: Safety,
    pub trouble: Option<Trouble>,
    pub picture: Option<ImageId>,
    pub memory: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub colour: u8,
    pub folded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    pub colour: u8,
    pub folded: bool,
    /// Its rows come from a feed, such as open pull requests.
    pub live: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Plain,
    Colour(u8),
    Gradient(u8, u16),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Space {
    pub id: SpaceId,
    pub name: String,
    pub icon: u8,
    pub look: Look,
    pub strength: u8,
    pub grain: bool,
    /// Signed in with the other spaces.
    pub shared: bool,
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Split {
    pub tabs: Vec<TabId>,
    /// The first pane's share, in thousandths.
    pub share: u16,
    pub rows: bool,
}

/// A row of one of the lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub title: String,
    pub detail: String,
    /// At the end of the row: a time, a count or a key.
    pub note: String,
    pub mark: Mark,
    /// A day or a section that starts with this row.
    pub heading: String,
    pub on: bool,
    pub open: bool,
    pub folder: bool,
    pub gone: bool,
    pub depth: u8,
    pub count: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fetch {
    #[default]
    Done,
    Downloading,
    Pausing,
    Paused,
    Resuming,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Download {
    pub id: EntryId,
    pub name: String,
    pub detail: String,
    pub speed: String,
    pub error: String,
    pub state: Fetch,
    pub done: Option<u8>,
    pub missing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Offer {
    #[default]
    Search,
    Searched,
    Site,
    Tab,
    Bookmark,
    Pinned,
    Elsewhere,
    Command,
    Extension,
    Address,
}

/// A line under the address field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Suggestion {
    pub id: EntryId,
    pub lead: String,
    pub after: String,
    pub keys: String,
    pub kind: Offer,
    pub mark: Mark,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Login {
    pub id: EntryId,
    pub site: String,
    pub user: String,
    pub note: String,
    /// Only while it is shown.
    pub secret: Option<String>,
    pub mark: Mark,
}

/// One question a page, a site or a program puts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub ask: Ask,
    pub text: String,
    pub detail: String,
    /// What it is about, such as `camera`.
    pub about: String,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentSession {
    pub client: String,
    pub busy: bool,
    pub always: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub question: String,
    pub answer: String,
    pub trouble: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub cover: Option<ImageId>,
    pub playing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Update {
    #[default]
    None,
    Available,
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    pub tabs: Vec<Tab>,
    pub active: TabId,
    pub groups: Vec<Group>,
    pub folders: Vec<Folder>,
    pub spaces: Vec<Space>,
    pub space: SpaceId,
    pub split: Option<Split>,
    pub peeks: Vec<Tab>,
    pub entries: BTreeMap<List, Vec<Entry>>,
    pub downloads: Vec<Download>,
    pub suggestions: Vec<Suggestion>,
    pub logins: Vec<Login>,
    pub questions: Vec<Question>,
    pub agents: Vec<AgentSession>,
    pub turns: Vec<Turn>,
    pub song: Option<Song>,
    pub toast: String,
    pub link: String,
    pub find: String,
    pub update: Update,
    pub version: String,
    pub profile: String,
    pub wallpaper: Option<ImageId>,
    pub can_back: bool,
    pub can_forward: bool,
    pub bookmarked: bool,
    pub default_browser: bool,
    /// None: everything is shown.
    pub offers: Option<Offers>,
}

/// Which actions the host can do; what it can't is left out of menus and settings.
#[derive(Clone, Copy, Debug)]
pub struct Offers(pub fn(&Action) -> bool);

impl PartialEq for Offers {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::fn_addr_eq(self.0, other.0)
    }
}

impl Eq for Offers {}

impl Model {
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().chain(&self.peeks).find(|tab| tab.id == id)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tab(self.active)
    }

    pub fn space(&self) -> Option<&Space> {
        self.spaces.iter().find(|space| space.id == self.space)
    }

    pub fn list(&self, list: List) -> &[Entry] {
        self.entries.get(&list).map_or(&[], Vec::as_slice)
    }

    pub fn asks(&self, ask: Ask) -> Option<&Question> {
        self.questions.iter().find(|question| question.ask == ask)
    }

    /// The other tabs of the split this one is in, itself included.
    pub fn beside(&self, id: TabId) -> Option<&Split> {
        self.split.as_ref().filter(|split| split.tabs.contains(&id))
    }
}
