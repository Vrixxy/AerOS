//! AerOS's browser window. `search-ui` draws it and answers the pointer and
//! the keys; the pages come from WebKit in Linux (`webpages`), whose window
//! is shown where the interface leaves room for the page.

use super::webpages::{Line, MAX_ADDRESS, MAX_TABS, Report, mark_of};
use super::*;
use crate::search_host::Search;
use crate::svm::{GuestSurface, GuestWindow};
use alloc::string::String;
use core::cell::RefCell;
use search_ui::action::{
    Action, Ask, Change, Drag, Edit, EntryDo, EntryId, Field, List, PageDo, Panel, Reply, TabDo,
    TabId,
};
use search_ui::geom::Point as At;
use search_ui::model::{Model, Offer, Offers, Pin, Question, Safety, Suggestion, Tab};
use search_ui::settings::Page;
use search_ui::state::{State, Value};
use search_ui::theme::metrics;
use search_ui::ui::{Event as UiEvent, Key as UiKey};

/// The window's corners, in logical units.
const RADIUS: i32 = 18;
/// Points per 1000 logical units: at 535 the interface's letters are as large
/// as those of the other windows.
const POINTS: i32 = 535;
/// Room for minimize, maximize and close at the top left, in points.
const CONTROLS: i32 = 112;
/// One notch of the wheel, in points.
const NOTCH: i32 = 60;
const DOUBLE_NS: u64 = 400_000_000;
/// What was chosen in Settings.
const LOOK_PATH: &str = "/data/WEBLOOK.DAT";
const LOOK_MARK: [u8; 3] = *b"WL1";
const LOOK_BYTES: usize = LOOK_MARK.len() + CHOICES.len();

/// The settings that do something: where each is, the largest byte the file
/// may hold for it, the engine's name for it (none: it is only a look).
const CHOICES: [(&str, Holds, &str); 14] = [
    ("tabs.layout", Holds::Pick(3), ""),
    ("layout.cards", Holds::Pick(1), ""),
    ("toolbar.shown", Holds::On, ""),
    ("tabs.compact", Holds::On, ""),
    ("sidebar.roomy", Holds::On, ""),
    ("search.engine", Holds::Pick(7), ""),
    ("shield", Holds::On, "ads"),
    ("sites.keep", Holds::On, "itp"),
    ("privacy.clickIDs", Holds::On, "clean"),
    ("media.click", Holds::Pick(2), "play"),
    ("pageZoom", Holds::Step, "zoom"),
    ("tabs.newPlace", Holds::Pick(2), "place"),
    ("tabs.closeGoesBack", Holds::On, "before"),
    ("start.fresh", Holds::Pick(1), ""),
];

#[derive(Clone, Copy)]
enum Holds {
    On,
    Pick(u8),
    /// -8 to 8, kept as 0 to 16.
    Step,
}

/// Where words go that are no address, in the order of `search.engine`.
const ENGINES: [(&str, &str); 8] = [
    ("https://www.google.com/search?q=", "google.com"),
    ("https://duckduckgo.com/?q=", "duckduckgo.com"),
    ("https://www.bing.com/search?q=", "bing.com"),
    ("https://www.ecosia.org/search?q=", "ecosia.org"),
    (
        "https://www.startpage.com/sp/search?query=",
        "startpage.com",
    ),
    ("https://kagi.com/search?q=", "kagi.com"),
    ("https://search.brave.com/search?q=", "search.brave.com"),
    ("https://www.qwant.com/?q=", "qwant.com"),
];
/// Until another one is chosen.
const ENGINE: u8 = 1;
/// How long a short message stays.
const MESSAGE_NS: u64 = 4_000_000_000;
/// Between two tries to give the page's window its size.
const SIZE_NS: u64 = 150_000_000;
/// A tab that was asked for and that the engine has not told of yet.
const COMING: TabId = TabId(u32::MAX);

struct Browser {
    search: Search,
    /// Where the window was last, in pixels, and its scale.
    place: Rect,
    scale: u32,
    line: Line,
    /// The engine's last report, for the addresses behind the rows.
    report: Report,
    /// The next address opens a tab of its own, and a private one.
    fresh: bool,
    secret: bool,
    /// What the engine was last told of the address field, the find field and
    /// the list that is open.
    told: (String, String, char),
    /// The last message and call heard; None before the first report.
    heard: Option<(u32, u32)>,
    message_until: u64,
    wants_front: bool,
    /// The window was made larger for a film in full screen.
    enlarged: bool,
    /// The settings in the file; None in a test, which keeps none.
    look: Option<[u8; LOOK_BYTES]>,
    /// The engine runs; it did before.
    runs: bool,
    ran: bool,
    /// Files is to show the Downloads folder.
    wants_files: bool,
    /// The size last asked for the page's window, and when.
    sized: (i32, i32, u64),
    /// The left button went down on the page.
    page_held: bool,
    /// The picture of the page last painted: its window, frame and place.
    shown: (u32, u32, Rect),
    /// The menus painted with it, as `popup_mark` has them.
    menus: u64,
    /// What was behind the page's corners in the last full painting.
    corners: RefCell<Option<Behind>>,
    pointer: Point,
    inside: bool,
    held: bool,
    pressed: (u64, Point),
    moving: bool,
    moved_ns: u64,
    /// The window itself is to follow the pointer.
    carried: bool,
    /// Frames painted, their time together and the longest, in microseconds.
    painted: (u64, u64, u64),
}

struct Slot(core::cell::UnsafeCell<Option<Browser>>);
// SAFETY: only the desktop loop (one task) touches the open browser.
unsafe impl Sync for Slot {}
static BROWSER: Slot = Slot(core::cell::UnsafeCell::new(None));

fn browser() -> &'static mut Option<Browser> {
    crate::scheduler::expect_desktop();
    // SAFETY: see `Slot`; the desktop loop is the only caller.
    unsafe { &mut *BROWSER.0.get() }
}

fn tab(id: TabId, title: &str, site: &str, address: &str) -> Tab {
    Tab {
        id,
        title: title.into(),
        site: site.into(),
        address: address.into(),
        mark: mark_of(site),
        safety: Safety::Secure,
        ..Tab::default()
    }
}

/// The site of an address, for a row in a list; the whole of a strange one.
pub(super) fn site_shown(address: &str) -> &str {
    let rest = address
        .strip_prefix("https://")
        .or(address.strip_prefix("http://"));
    rest.and_then(site_of).unwrap_or(address)
}

/// The site of an address without its scheme, when it is one: letters, digits,
/// dots and dashes with a port at most. A name before an `@` would pass one
/// site off as another, so that is searched for instead.
fn site_of(rest: &str) -> Option<&str> {
    let host = rest.split(['/', '?', '#']).next()?;
    let (name, port) = host.split_once(':').unwrap_or((host, "80"));
    let named = name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    let dotted =
        name == "localhost" || name.contains('.') && !name.starts_with('.') && !name.ends_with('.');
    let ported = !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit());
    (named && dotted && ported).then_some(name.strip_prefix("www.").unwrap_or(name))
}

/// The tab for what was typed: that address, or a web search for the words.
fn tab_for(id: TabId, typed: &str, engine: u8) -> Option<Tab> {
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > MAX_ADDRESS {
        return None;
    }
    let after = |scheme: &str| {
        let start = typed.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| typed.get(scheme.len()..))?
    };
    let plain = after("http://");
    let rest = after("https://").or(plain).unwrap_or(typed);
    if !rest.contains(char::is_whitespace)
        && let Some(site) = site_of(rest)
    {
        let scheme = if plain.is_some() { "http" } else { "https" };
        let mut opened = tab(id, site, site, &alloc::format!("{scheme}://{rest}"));
        if plain.is_some() {
            opened.safety = Safety::Plain;
        }
        return Some(opened);
    }
    let (search, site) = *ENGINES
        .get(usize::from(engine))
        .unwrap_or(&ENGINES[ENGINE as usize]);
    let mut address = String::from(search);
    for byte in typed.bytes() {
        match byte {
            b' ' => address.push('+'),
            byte if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                address.push(char::from(byte));
            }
            byte => {
                let _ = write!(address, "%{byte:02X}");
            }
        }
    }
    Some(tab(id, typed, site, &address))
}

/// What this browser can do of all the interface knows. New actions start as
/// not offered.
fn offered(action: &Action) -> bool {
    match action {
        Action::Setting(id, _) => {
            matches!(*id, "clear.history" | "clear.cookies" | "clear.cache")
                || CHOICES.iter().any(|(one, ..)| one == id)
        }
        Action::Settings(page) => matches!(
            page,
            Page::Appearance | Page::Tabs | Page::Browsing | Page::Privacy
        ),
        Action::Run(what) => matches!(
            *what,
            "app.settings"
                | "file.newTab"
                | "file.openLocation"
                | "file.print"
                | "tabs.back"
                | "tabs.forward"
                | "tabs.closeOthers"
                | "view.reload"
                | "view.fold"
                | "view.sidebar"
                | "view.toolbar"
                | "view.zoomIn"
                | "view.zoomOut"
                | "view.actualSize"
                | "edit.find"
                | "edit.findNext"
                | "edit.findPrevious"
                | "history.show"
                | "history.downloads"
                | "bookmarks.show"
                | "bookmarks.add"
        ),
        Action::Show(panel) => matches!(
            panel,
            Panel::Settings
                | Panel::History
                | Panel::Downloads
                | Panel::Bookmarks
                | Panel::BookmarksMenu
                | Panel::Omnibox
                | Panel::Find
                | Panel::SiteCard
        ),
        Action::Tab(_, what) => matches!(
            what,
            TabDo::Select
                | TabDo::Close
                | TabDo::Duplicate
                | TabDo::Mute
                | TabDo::Bookmark
                | TabDo::TryAgain
                | TabDo::Reopen
                | TabDo::CloseOthers
                | TabDo::CloseAbove
                | TabDo::CloseBelow
                | TabDo::CopyAddress
        ),
        Action::Entry(List::Downloads, _, EntryDo::Reveal) => true,
        Action::Entry(_, _, what) => matches!(what, EntryDo::Open | EntryDo::OpenBehind),
        Action::Page(list, what) => (*list, *what) == (List::History, PageDo::Clear),
        Action::Group(..) | Action::Folder(..) | Action::Space(..) | Action::Assistant(_) => false,
        Action::Unfold(what) => *what != "site.permissions",
        _ => true,
    }
}

fn byte_of(state: &State, id: &str, holds: Holds) -> u8 {
    let value = state.value(id);
    match holds {
        Holds::On => u8::from(value.on),
        Holds::Pick(_) => value.pick,
        Holds::Step => value.step.clamp(-8, 8).wrapping_add(8) as u8,
    }
}

/// The settings as they are kept in the file.
fn look_of(state: &State) -> [u8; LOOK_BYTES] {
    let mut bytes = [0; LOOK_BYTES];
    let values = CHOICES
        .iter()
        .map(|(id, holds, _)| byte_of(state, id, *holds));
    for (slot, byte) in bytes.iter_mut().zip(LOOK_MARK.into_iter().chain(values)) {
        *slot = byte;
    }
    bytes
}

/// Takes over a file's settings; one that isn't whole and sound changes nothing.
fn use_look(state: &mut State, bytes: &[u8]) -> bool {
    let Some(values) = bytes.strip_prefix(&LOOK_MARK) else {
        return false;
    };
    let sound = values.len() == CHOICES.len()
        && values.iter().zip(&CHOICES).all(|(byte, (_, holds, _))| {
            *byte
                <= match holds {
                    Holds::On => 1,
                    Holds::Pick(most) => *most,
                    Holds::Step => 16,
                }
        });
    if sound {
        for (&byte, &(id, holds, _)) in values.iter().zip(&CHOICES) {
            let mut value = state.value(id);
            match holds {
                Holds::On => value.on = byte == 1,
                Holds::Pick(_) => value.pick = byte,
                Holds::Step => value.step = byte as i8 - 8,
            }
            state.values.insert(id, value);
        }
    }
    sound
}

impl Browser {
    /// The browser as it was left: with the settings from the file.
    fn open() -> Option<Self> {
        let mut browser = Self::new()?;
        let mut bytes = [0u8; LOOK_BYTES + 1];
        if let Ok(length) = shell::read_file(LOOK_PATH, &mut bytes) {
            use_look(
                &mut browser.search.state,
                bytes.get(..length).unwrap_or(&[]),
            );
        }
        browser.look = Some(look_of(&browser.search.state));
        browser.tell_choices();
        if browser.search.state.pick("start.fresh") == 0 {
            browser.line.order("last", "");
        }
        Some(browser)
    }

    /// Tells the engine every setting it has a part in.
    fn tell_choices(&mut self) {
        for (id, holds, name) in CHOICES {
            if !name.is_empty() {
                let byte = u32::from(byte_of(&self.search.state, id, holds));
                let number = match holds {
                    Holds::Step => 20 + 10 * byte,
                    _ => byte,
                };
                self.line.order("set", &alloc::format!("{name} {number}"));
            }
        }
    }

    fn save_look(&mut self) {
        let now = look_of(&self.search.state);
        if self.look.is_none_or(|kept| kept == now) {
            return;
        }
        self.look = Some(now);
        self.tell_choices();
        if let Ok(descriptor) = vfs::open_file(LOOK_PATH, true, false, true, 0o600, true) {
            let _ = vfs::write(descriptor, &now, false);
            let _ = vfs::close(descriptor);
        }
    }

    /// None without the system's fonts.
    fn new() -> Option<Self> {
        let mut search = Search::new(Model {
            offers: Some(Offers(offered)),
            ..Model::default()
        })?;
        search.state.page = Page::Appearance;
        for (id, pick) in [("search.engine", ENGINE), ("media.click", 1)] {
            let value = Value {
                pick,
                ..search.state.value(id)
            };
            search.state.values.insert(id, value);
        }
        search.dark = true;
        search.lights = CONTROLS;
        search.type_in(Some(Field::Address));
        Some(Self {
            search,
            place: Rect::new(0, 0, 0, 0),
            scale: 0,
            line: Line::default(),
            report: Report::default(),
            fresh: true,
            secret: false,
            told: (String::new(), String::new(), '-'),
            heard: None,
            message_until: 0,
            wants_front: false,
            enlarged: false,
            look: None,
            runs: false,
            ran: false,
            wants_files: false,
            sized: (0, 0, 0),
            page_held: false,
            shown: (0, 0, Rect::new(0, 0, 0, 0)),
            menus: 0,
            corners: RefCell::new(None),
            pointer: Point::new(-1, -1),
            inside: false,
            held: false,
            pressed: (0, Point::new(-1, -1)),
            moving: false,
            moved_ns: 0,
            carried: false,
            painted: (0, 0, 0),
        })
    }

    /// Lays the window out for `place` when that is another size.
    fn fit(&mut self, place: Rect, layout: Scale) {
        let scale = (layout.logical(POINTS) * 1024 / 1000).max(1) as u32;
        let same =
            (self.place.width, self.place.height, self.scale) == (place.width, place.height, scale);
        self.place = place;
        if !same {
            self.scale = scale;
            self.search
                .resize(place.width.max(1), place.height.max(1), scale);
        }
    }

    fn at(&self, on_screen: Point) -> At {
        At::new(
            on_screen.x.saturating_sub(self.place.x),
            on_screen.y.saturating_sub(self.place.y),
        )
    }

    /// Hands an event on and does the browser's part of the answer. True when
    /// the window has to be painted again.
    fn send(&mut self, event: UiEvent) -> bool {
        let (action, redraw) = self.search.send(event);
        if let Some(action) = &action {
            self.act(action);
            self.tell();
            self.save_look();
        }
        if redraw && !self.moving {
            self.moving = true;
            self.moved_ns = crate::time::monotonic_nanoseconds();
        }
        redraw
    }

    fn act(&mut self, action: &Action) {
        match action {
            Action::Run(what) => self.run(what),
            Action::Tab(id, what) => self.tab_do(*id, *what),
            Action::Field(Field::Address | Field::Launcher, Edit::Focus)
                if !self.search.state.shows(Panel::Omnibox) =>
            {
                self.fresh = self.search.model.active().is_none();
            }
            Action::Field(field @ (Field::Address | Field::Launcher), Edit::Submit) => {
                let offer = self.search.state.offer;
                let picked = (*field == Field::Address)
                    .then(|| offer.checked_sub(1))
                    .flatten()
                    .and_then(|at| self.report.offers.get(at))
                    .map(|(_, address)| address.clone());
                let typed = picked.unwrap_or_else(|| self.search.state.typed(*field).into());
                self.go(&typed);
            }
            Action::Field(Field::Address, _) => self.search.state.offer = 0,
            Action::Field(Field::Find, Edit::Submit) => self.line.order("next", "+"),
            Action::Open(address) => {
                self.fresh = true;
                self.go(address);
            }
            Action::Entry(List::Suggestions, EntryId(0), EntryDo::Open) => {
                let typed = String::from(self.search.state.typed(Field::Address));
                self.go(&typed);
            }
            Action::Entry(List::Downloads, _, EntryDo::Open | EntryDo::Reveal) => {
                self.wants_files = true;
            }
            Action::Entry(list, id, EntryDo::Open | EntryDo::OpenBehind) => {
                let offers = self.report.offers.iter().map(|(offer, to)| (offer.id, to));
                let rows = self.report.rows.iter().map(|(row, to)| (row.id, to));
                let found = offers.chain(rows).find(|(one, _)| one == id);
                if let Some(to) = found.map(|(_, to)| to.clone()) {
                    self.fresh |= *list != List::Suggestions;
                    for panel in [Panel::History, Panel::Bookmarks, Panel::BookmarksMenu] {
                        self.search.state.panels.remove(&panel);
                    }
                    self.go(&to);
                }
            }
            Action::Page(List::History, PageDo::Clear) => self.line.order("clear", "history"),
            Action::Setting("clear.history", Change::Press(_)) => {
                self.line.order("clear", "history")
            }
            Action::Setting("clear.cookies", Change::Press(_)) => {
                self.line.order("clear", "cookies")
            }
            Action::Setting("clear.cache", Change::Press(_)) => self.line.order("clear", "cache"),
            Action::Answer(Ask::Location, reply) => {
                let yes = matches!(reply, Reply::Yes | Reply::Always);
                self.line.order("answer", if yes { "yes" } else { "no" });
            }
            Action::Drag(Drag::SidebarEdge, to) => {
                let right = self.search.state.pick("tabs.layout") == 2;
                let wide = if right {
                    self.place.width.saturating_sub(to.at.x)
                } else {
                    to.at.x
                };
                self.search.state.sidebar_width = self
                    .search
                    .points(wide)
                    .clamp(metrics::SIDE_MIN, metrics::SIDE_MAX);
                self.search.lay_out();
            }
            Action::Drag(Drag::Window, to) => self.carried = !to.over,
            _ => {}
        }
    }

    fn run(&mut self, what: &str) {
        match what {
            "file.newTab" => self.ask_address(true, false),
            "file.openLocation" => self.ask_address(false, false),
            "tabs.back" => self.line.order("back", ""),
            "tabs.forward" => self.line.order("forward", ""),
            "view.reload" => self.line.order("reload", ""),
            "view.zoomIn" => self.line.order("zoom", "+"),
            "view.zoomOut" => self.line.order("zoom", "-"),
            "view.actualSize" => self.line.order("zoom", "0"),
            "file.print" => self.line.order("print", ""),
            "bookmarks.add" => self.line.order("mark", ""),
            "edit.findNext" => self.line.order("next", "+"),
            "edit.findPrevious" => self.line.order("next", "-"),
            "tabs.closeOthers" => self.close_all(|_, _| true),
            _ => {}
        }
    }

    fn tab_do(&mut self, id: TabId, what: TabDo) {
        let number = alloc::format!("{}", id.0);
        match what {
            TabDo::Select => self.line.order("show", &number),
            TabDo::Close | TabDo::DeletePin => self.line.order("close", &number),
            TabDo::Duplicate => self.line.order("copy", &number),
            TabDo::Mute => self.line.order("mute", &number),
            TabDo::Bookmark | TabDo::TryAgain => {
                if id != self.search.model.active {
                    self.line.order("show", &number);
                }
                let order = if what == TabDo::TryAgain {
                    "reload"
                } else {
                    "mark"
                };
                self.line.order(order, "");
            }
            TabDo::CopyAddress => {
                let address = self.search.model.tab(id).map(|tab| tab.address.clone());
                let copied = address.is_some_and(|address| {
                    !address.is_empty() && crate::clipboard::get().push(address.as_bytes())
                });
                if copied {
                    self.say("Address copied");
                }
            }
            TabDo::Reopen => self.line.order("reopen", ""),
            TabDo::CloseOthers | TabDo::CloseAbove | TabDo::CloseBelow => {
                let tabs = &self.search.model.tabs;
                let here = tabs.iter().position(|tab| tab.id == id).unwrap_or(0);
                self.search.model.active = id;
                self.close_all(|at, _| match what {
                    TabDo::CloseAbove => at < here,
                    TabDo::CloseBelow => at > here,
                    _ => true,
                });
                self.line.order("show", &number);
            }
            TabDo::Pin
            | TabDo::PinAsRow
            | TabDo::Unpin
            | TabDo::ShowAsRow
            | TabDo::ShowAsSquare
            | TabDo::Pick
            | TabDo::Menu
            | TabDo::Rename
            | TabDo::SiteInformation
            | TabDo::LeaveGroup
            | TabDo::MoveTo(_) => {}
            _ => self.say("This is not ready yet"),
        }
    }

    /// Closes the tabs `which` picks by place, but not the one in front nor
    /// pinned ones.
    fn close_all(&mut self, which: impl Fn(usize, &Tab) -> bool) {
        let front = self.search.model.active;
        let closed: alloc::vec::Vec<TabId> = self
            .search
            .model
            .tabs
            .iter()
            .enumerate()
            .filter(|(at, tab)| tab.id != front && tab.pin == Pin::None && which(*at, tab))
            .map(|(_, tab)| tab.id)
            .collect();
        for id in closed.iter().take(50) {
            self.line.order("close", &alloc::format!("{}", id.0));
        }
        self.search.lay_out();
    }

    fn say(&mut self, words: &str) {
        self.search.model.toast = words.into();
        self.message_until = crate::time::monotonic_nanoseconds() + MESSAGE_NS;
        self.search.lay_out();
        self.moving = true;
    }

    /// Opens the address field, for a new tab or for the one in front.
    fn ask_address(&mut self, fresh: bool, secret: bool) {
        (self.fresh, self.secret) = (fresh, secret);
        let state = &mut self.search.state;
        state.panels.insert(Panel::Omnibox);
        state.offer = 0;
        let now = self.search.model.active().map(|tab| tab.address.clone());
        match now.filter(|_| !fresh) {
            Some(address) => state.typed.insert(Field::Address, address),
            None => state.typed.remove(&Field::Address),
        };
        self.search.type_in(Some(Field::Address));
        self.search.edit(Field::Address, Edit::All);
    }

    /// Goes to what was typed, and shows at once that it is on its way.
    fn go(&mut self, typed: &str) {
        let engine = self.search.state.pick("search.engine");
        let Some(mut to) = tab_for(COMING, typed, engine) else {
            return;
        };
        to.loading = true;
        let model = &mut self.search.model;
        let here = model.tabs.iter().position(|tab| tab.id == model.active);
        let fresh = self.fresh || here.is_none();
        if fresh && model.tabs.len() >= MAX_TABS {
            return self.say("That is enough tabs: close one first");
        }
        let order = match (fresh, self.secret) {
            (true, true) => "private",
            (true, false) => "open",
            _ => "go",
        };
        self.line.order(order, &to.address);
        match here
            .filter(|_| !fresh)
            .and_then(|at| model.tabs.get_mut(at))
        {
            Some(tab) => (tab.title, tab.loading) = (to.title, true),
            None => {
                to.private = self.secret;
                model.active = to.id;
                model.tabs.retain(|tab| tab.id != COMING);
                model.tabs.push(to);
            }
        }
        (self.fresh, self.secret) = (false, false);
        let state = &mut self.search.state;
        for panel in [Panel::Omnibox, Panel::Launcher] {
            state.panels.remove(&panel);
        }
        for field in [Field::Address, Field::Launcher] {
            state.typed.remove(&field);
        }
        self.search.model.suggestions.clear();
        self.search.type_in(None);
    }

    /// Tells the engine what it has to know of the fields and the lists.
    fn tell(&mut self) {
        let state = &self.search.state;
        let typing = state.shows(Panel::Omnibox) || self.search.model.active().is_none();
        let typed = if typing {
            state.typed(Field::Address)
        } else {
            ""
        };
        let find = if state.shows(Panel::Find) {
            state.typed(Field::Find)
        } else {
            ""
        };
        let list = if state.shows(Panel::History) {
            'h'
        } else if state.shows(Panel::Bookmarks) || state.shows(Panel::BookmarksMenu) {
            'b'
        } else {
            '-'
        };
        let now = (String::from(typed), String::from(find), list);
        if now.0 != self.told.0 {
            self.line.order("typed", &now.0);
        }
        if now.1 != self.told.1 {
            self.line.order("find", &now.1);
        }
        if now.2 != self.told.2 {
            self.line.order("list", list.encode_utf8(&mut [0; 4]));
        }
        self.told = now;
    }

    /// Takes over what the engine says about its tabs.
    fn take(&mut self, mut report: Report, now: u64) {
        crate::svm::linux_page_window(report.window);
        let model = &mut self.search.model;
        for tab in &mut report.tabs {
            if let Some(old) = model.tabs.iter().find(|old| old.id == tab.id) {
                (tab.pin, tab.group) = (old.pin, old.group);
            }
        }
        // A tab that was asked for stays until the engine has heard of it.
        let coming = model.tabs.iter().position(|tab| tab.id == COMING);
        let coming = coming.filter(|_| self.line.there && !self.line.current(&report));
        let coming = coming.map(|at| model.tabs.swap_remove(at));
        model.tabs = core::mem::take(&mut report.tabs);
        model.active = report.active;
        if let Some(tab) = coming {
            model.active = tab.id;
            model.tabs.push(tab);
        }
        (model.can_back, model.can_forward) = (report.back, report.forward);
        model.bookmarked = report.marked;
        model.link = core::mem::take(&mut report.link);
        model.downloads = core::mem::take(&mut report.downloads);
        model.find = match report.found {
            Some(0) => "Not found".into(),
            Some(found) => alloc::format!("{found} found"),
            None => String::new(),
        };
        model.questions.clear();
        if !report.question.is_empty() {
            model.questions.push(Question {
                ask: Ask::Location,
                text: report.question.clone(),
                detail: String::new(),
                about: String::new(),
                choices: alloc::vec::Vec::new(),
            });
        }
        let typed = self.search.state.typed(Field::Address);
        model.suggestions.clear();
        if !typed.is_empty() && !report.offers.is_empty() {
            let to = tab_for(COMING, typed, ENGINE).filter(|to| to.title == to.site);
            model.suggestions.push(Suggestion {
                id: EntryId(0),
                lead: typed.into(),
                kind: if to.is_some() {
                    Offer::Address
                } else {
                    Offer::Search
                },
                ..Suggestion::default()
            });
            let offers = report.offers.iter().map(|(offer, _)| offer.clone());
            model.suggestions.extend(offers);
        }
        let list = match self.told.2 {
            'h' => List::History,
            _ => List::Bookmarks,
        };
        let rows = report.rows.iter().map(|(row, _)| row.clone()).collect();
        model.entries.insert(list, rows);
        let (message, call) = (report.message.0, report.call.0);
        let (heard, called) = self.heard.unwrap_or((message, call));
        self.heard = Some((message, call));
        if message != heard {
            let words = core::mem::take(&mut report.message.1);
            self.say(&words);
        }
        let what = core::mem::take(&mut report.call.1);
        self.report = report;
        self.message_until = self.message_until.max(now.min(self.message_until));
        if call != called {
            self.called(&what);
        }
        self.search.lay_out();
        self.moving = true;
        self.moved_ns = now;
    }

    /// A key pressed in the page that the browser answers.
    fn called(&mut self, what: &str) {
        let toggle = |browser: &mut Self, panel| {
            let panels = &mut browser.search.state.panels;
            if !panels.remove(&panel) {
                panels.insert(panel);
            }
            browser.tell();
        };
        match what {
            "newtab" => self.ask_address(true, false),
            "private" => self.ask_address(true, true),
            "address" => self.ask_address(false, false),
            "find" => {
                self.search.state.panels.insert(Panel::Find);
                self.search.type_in(Some(Field::Find));
                self.search.edit(Field::Find, Edit::All);
                self.tell();
            }
            "history" => toggle(self, Panel::History),
            "bookmarks" => toggle(self, Panel::Bookmarks),
            "downloads" => toggle(self, Panel::Downloads),
            "settings" => toggle(self, Panel::Settings),
            "front" => self.wants_front = true,
            _ => {}
        }
    }

    /// The page's window in Linux with its picture, while there is one to show.
    fn page(&self) -> Option<(GuestWindow, GuestSurface)> {
        let tab = self.search.model.active()?;
        if tab.id == COMING || tab.trouble.is_some() {
            return None;
        }
        let window = crate::svm::linux_windows()?.page?;
        let surface = crate::svm::linux_surface(window.id)?;
        (surface.width > 0 && surface.height > 0).then_some((window, surface))
    }

    /// Where the page is on the screen.
    fn page_place(&self) -> Option<Rect> {
        let page = self.search.page()?;
        let at = Rect::new(
            page.x.saturating_add(self.place.x),
            page.y.saturating_add(self.place.y),
            page.width,
            page.height,
        );
        (at.width > 0 && at.height > 0).then_some(at)
    }

    /// Nothing of the interface is open over the page but small bars.
    fn page_free(&self) -> bool {
        let state = &self.search.state;
        let side = [Panel::Find, Panel::SidePanel];
        state.menu.is_none() && state.panels.iter().all(|panel| side.contains(panel))
    }

    /// Whether the pointer at `to` is the page's: on it with nothing between.
    fn on_page(&self, to: Point) -> bool {
        let at = self.at(to);
        self.page_free()
            && self.search.page_shown
            && self.page_place().is_some_and(|page| page.contains(to))
            && !self.search.over_page().any(|bar| bar.contains(at))
    }

    /// Gives the page's window in Linux the size of its place here.
    fn size_page(&mut self, now: u64) {
        let (Some(at), Some(windows)) = (self.page_place(), crate::svm::linux_windows()) else {
            return;
        };
        let Some(window) = windows.page else {
            return;
        };
        let (wide, high) = page_size(at, (windows.screen_width, windows.screen_height));
        let since = now.saturating_sub(self.sized.2);
        let same = (self.sized.0, self.sized.1) == (wide, high);
        let right = (window.width as i32, window.height as i32) == (wide, high);
        if self.moving || since < if same { 20 * SIZE_NS } else { SIZE_NS } {
            return;
        }
        if (window.x, window.y) != (0, 0) {
            crate::svm::linux_command(4, [window.id, 0, 0, 0], b"");
            self.sized.2 = now;
        }
        if !right {
            self.sized = (wide, high, now);
            crate::svm::linux_command(5, [window.id, wide as u32, high as u32, 0], b"");
        }
    }

    /// The pointer is at `to` on the screen; `over` says it is on this window
    /// with nothing in front of it.
    fn point(&mut self, to: Point, over: bool, down: bool) -> bool {
        let mut redraw = false;
        if to != self.pointer || over != self.inside {
            self.pointer = to;
            if over || self.held {
                redraw |= self.send(UiEvent::PointerMoved(self.at(to)));
            } else if self.inside {
                redraw |= self.send(UiEvent::PointerLeft);
            }
            self.inside = over;
        }
        if self.held && !down {
            self.held = false;
            redraw |= self.send(UiEvent::PointerReleased {
                position: self.at(to),
                button: search_ui::ui::Button::Primary,
            });
        }
        redraw
    }

    fn press(&mut self, now: u64) {
        let at = self.pointer;
        let (before, there) = self.pressed;
        let near = (at.x - there.x).abs().max((at.y - there.y).abs()) <= 12;
        self.pressed = (now, at);
        if near && now.saturating_sub(before) < DOUBLE_NS {
            let (action, _) = self.search.send(UiEvent::DoublePressed(self.at(at)));
            if let Some(action) = action {
                self.pressed.0 = 0;
                self.act(&action);
                return;
            }
        }
        self.held = true;
        self.send(UiEvent::PointerPressed {
            position: self.at(at),
            button: search_ui::ui::Button::Primary,
        });
    }

    /// Moves the animations on; true when there is something new to paint.
    fn tick(&mut self, now: u64) -> bool {
        if !self.moving {
            return false;
        }
        let ms = now.saturating_sub(self.moved_ns) / 1_000_000;
        if ms == 0 {
            return false;
        }
        self.moved_ns = now;
        self.moving = self.search.tick(ms.min(100) as u32);
        true
    }

    fn paint(&mut self, painter: &mut Painter<'_>, layout: Layout) {
        let started = crate::time::monotonic_nanoseconds();
        let place = self.place;
        let corners = Behind::keep(painter, place, layout.scale.logical(RADIUS));
        let glass = layout.frost(FrostStyle {
            tint: Rgba::new(30, 30, 32, 205),
            border: Rgba::new(255, 255, 255, 40),
            ..window_style()
        });
        let page = self.page();
        let kept = &self.corners;
        kept.replace(None);
        self.search.paint(
            painter,
            Point::new(place.x, place.y),
            glass,
            &|_| None,
            &|painter, at, radius| {
                let Some((window, surface)) = &page else {
                    return false;
                };
                let behind = Behind::keep(painter, at, radius);
                draw_page(painter, at, window, surface);
                behind.put_back(painter);
                kept.replace(Some(behind));
                true
            },
        );
        corners.put_back(painter);
        painter.stroke_rounded_rect(
            place,
            layout.radii(CornerRadii::all(RADIUS)),
            1,
            Rgba::new(255, 255, 255, 45),
        );
        if let (Some((window, surface)), Some(at)) = (&page, self.page_place()) {
            self.shown = (window.id, surface.frame, at);
            self.menus = popup_mark();
            draw_popups(painter, at, window);
        }
        let took = crate::time::monotonic_nanoseconds().saturating_sub(started) / 1000;
        let (frames, sum, most) = self.painted;
        self.painted = (frames + 1, sum.saturating_add(took), most.max(took));
    }
}

/// The size of the page's window for a place on the screen: as large, or in
/// the same shape on a smaller Linux screen.
fn page_size(at: Rect, screen: (u32, u32)) -> (i32, i32) {
    let (wide, high) = (i64::from(at.width.max(1)), i64::from(at.height.max(1)));
    let (most_wide, most_high) = (i64::from(screen.0.max(1)), i64::from(screen.1.max(1)));
    if wide <= most_wide && high <= most_high {
        return (at.width, at.height);
    }
    if wide * most_high >= high * most_wide {
        (most_wide as i32, (high * most_wide / wide).max(1) as i32)
    } else {
        ((wide * most_high / high).max(1) as i32, most_high as i32)
    }
}

/// Whether the page's picture is shown larger than it is (see `page_size`).
fn stretched(at: Rect, window: &GuestWindow) -> bool {
    let Some(windows) = crate::svm::linux_windows() else {
        return false;
    };
    let size = page_size(at, (windows.screen_width, windows.screen_height));
    size != (at.width, at.height) && size == (window.width as i32, window.height as i32)
}

fn draw_page(painter: &mut Painter<'_>, at: Rect, window: &GuestWindow, surface: &GuestSurface) {
    let width = surface.width.min(window.width as usize);
    let height = surface.height.min(window.height as usize);
    if stretched(at, window) {
        // SAFETY: `linux_surface` checked the buffer lies in the pool.
        unsafe { painter.blit_scaled(at, surface.pixels, width, height, surface.stride) };
        return;
    }
    // Pixel for pixel; while the window has another size the rest is empty.
    let (width, height) = (width.min(at.width as usize), height.min(at.height as usize));
    if (width, height) != (at.width as usize, at.height as usize) {
        painter.fill_rounded_rect(at, CornerRadii::all(0), Rgba::opaque(20, 20, 20));
    }
    let to = Rect::new(at.x, at.y, width as i32, height as i32);
    // SAFETY: as above, and no larger than the surface.
    unsafe { painter.blit_scaled(to, surface.pixels, width, height, surface.stride) };
}

/// Where a menu the page opened goes on the screen.
fn popup_place(at: Rect, window: &GuestWindow, popup: &GuestWindow) -> Rect {
    let large = stretched(at, window);
    let along = |from: i32, shown: i32, side: u32| {
        if large {
            (i64::from(from) * i64::from(shown) / i64::from(side.max(1))) as i32
        } else {
            from
        }
    };
    let x = along(popup.x - window.x, at.width, window.width);
    let y = along(popup.y - window.y, at.height, window.height);
    Rect::new(
        at.x + x,
        at.y + y,
        along(popup.width as i32, at.width, window.width),
        along(popup.height as i32, at.height, window.height),
    )
}

/// Changes when a menu of the page opens, moves, closes or gets a new
/// picture. 0: there is none.
fn popup_mark() -> u64 {
    crate::svm::linux_windows().map_or(0, |windows| {
        windows.popups().iter().fold(0, |mark: u64, popup| {
            let frame = crate::svm::linux_surface(popup.id).map_or(0, |surface| surface.frame);
            [
                popup.id,
                frame,
                popup.x as u32,
                popup.y as u32,
                popup.width,
                popup.height,
            ]
            .into_iter()
            .fold(mark, |mark, part| {
                (mark ^ u64::from(part)).wrapping_mul(0x0100_0000_01b3) | 1
            })
        })
    })
}

fn draw_popups(painter: &mut Painter<'_>, at: Rect, window: &GuestWindow) {
    let Some(windows) = crate::svm::linux_windows() else {
        return;
    };
    for popup in windows.popups() {
        let Some(surface) = crate::svm::linux_surface(popup.id) else {
            continue;
        };
        let width = surface.width.min(popup.width as usize);
        let height = surface.height.min(popup.height as usize);
        let to = popup_place(at, window, popup);
        // SAFETY: `linux_surface` checked the buffer lies in the pool.
        unsafe { painter.blit_scaled(to, surface.pixels, width, height, surface.stride) };
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if self.report.window != 0 {
            crate::svm::linux_command(1, [self.report.window, 0, 0, 0], b"");
        }
        let (frames, sum, most) = self.painted;
        crate::serial::format(format_args!(
            "AEROS_WEB_PAINT frames={frames} average_us={} longest_us={most}\n",
            sum / frames.max(1)
        ));
    }
}

/// What is behind a window's four corners, to round a window off that is
/// painted as a rectangle.
struct Behind(alloc::vec::Vec<(i32, i32, Color, u8)>);

impl Behind {
    fn keep(painter: &Painter<'_>, place: Rect, radius: i32) -> Self {
        let whole = search_ui::geom::Rect::new(place.x, place.y, place.width, place.height);
        let round = search_ui::geom::Corners::all(radius);
        let side = radius.min(place.width / 2).min(place.height / 2).max(0);
        let mut kept = alloc::vec::Vec::new();
        for y in (place.y..place.y + side).chain(place.bottom() - side..place.bottom()) {
            for x in (place.x..place.x + side).chain(place.right() - side..place.right()) {
                let out = 255 - search_ui::icon::rounded(whole, round, x, y);
                if out > 0
                    && let Some(colour) = painter.color_at(Point::new(x, y))
                {
                    kept.push((x, y, colour, out));
                }
            }
        }
        Self(kept)
    }

    fn put_back(&self, painter: &mut Painter<'_>) {
        for (x, y, colour, out) in &self.0 {
            painter.blend_pixel(*x, *y, *colour, *out);
        }
    }
}

pub(super) fn draw(painter: &mut Painter<'_>, layout: Layout, outer: Rect) {
    let place = layout.rect(outer);
    let Some(browser) = browser().as_mut() else {
        let radii = layout.radii(CornerRadii::all(RADIUS));
        painter.fill_rounded_rect(place, radii, Rgba::opaque(19, 19, 19));
        return;
    };
    browser.fit(place, layout.scale);
    browser.paint(painter, layout);
}

impl DesktopState {
    pub(super) fn web_open(&mut self) {
        let slot = browser();
        if slot.is_none() {
            *slot = Browser::open();
        }
        if slot.is_some() {
            self.set_overlay(Overlay::None);
            self.set_app(DesktopApp::Web);
            // Linux gets its time and its pictures are looked at.
            self.seamless.enabled = true;
            self.seamless.focus = 0;
        }
    }

    /// Opens `address` in a new tab of the browser.
    pub(super) fn web_page(&mut self, address: &str) {
        self.web_open();
        if let Some(browser) = browser() {
            browser.fresh = true;
            browser.go(address);
        }
    }

    /// Whether the keys are the page's.
    pub(super) fn web_page_keys(&self) -> bool {
        self.app == DesktopApp::Web
            && self.overlay == Overlay::None
            && self.seamless.focus == 0
            && browser().as_ref().is_some_and(|browser| {
                browser.search.typing().is_none()
                    && browser.page_free()
                    && browser.search.page_shown
            })
    }

    /// The Linux window that has to be in front there: the page's while the
    /// browser is in front here.
    pub(super) fn linux_front(&self) -> u32 {
        if self.app == DesktopApp::Web && self.seamless.focus == 0 {
            let page = browser().as_ref().and_then(Browser::page);
            return page.map_or(0, |(window, _)| window.id);
        }
        self.seamless.focus
    }

    /// Hands the pointer to the page while it is on it, on a menu it opened,
    /// or since the button went down there. True when it is the page's.
    pub(super) fn web_page_pointer(
        &mut self,
        pointer: &crate::mouse::MouseState,
        press_edge: bool,
        guest: &mut GuestPointer,
    ) -> bool {
        let Some(browser) = browser().as_mut() else {
            return false;
        };
        let to = Point::new(pointer.x, pointer.y);
        let (Some((window, _)), Some(at), Some(windows)) = (
            browser.page(),
            browser.page_place(),
            crate::svm::linux_windows(),
        ) else {
            browser.page_held = false;
            return false;
        };
        let front = self.app == DesktopApp::Web
            && self.screen == Screen::Desktop
            && self.overlay == Overlay::None
            && self.seamless.focus == 0
            && !self.card_open()
            && !aeros_layer_open(self)
            && self.window_drag.is_none();
        let on_menu = windows
            .popups()
            .iter()
            .any(|popup| popup_place(at, &window, popup).contains(to));
        browser.page_held &= pointer.left && front;
        let on = front
            && (browser.page_held
                || !browser.held && (on_menu || browser.inside && browser.on_page(to)));
        if !on {
            return false;
        }
        if press_edge {
            browser.page_held = true;
            if browser.search.typing().is_some() {
                browser.search.type_in(None);
            }
        }
        let screen = (windows.screen_width as i32, windows.screen_height as i32);
        let target = seam_guest_point(
            to,
            at,
            stretched(at, &window),
            (window.x, window.y),
            (window.width, window.height),
            screen,
        );
        let pressed = pointer_buttons(pointer);
        if pressed != 0 && guest.buttons == 0 && !window.in_front() {
            crate::svm::linux_command(2, [window.id, 0, 0, 0], b"");
        }
        let now = crate::time::monotonic_nanoseconds();
        let buttons = guest
            .click
            .buttons(pressed, guest.buttons, window.in_front(), now);
        send_guest_pointer(guest, target, buttons, screen, (to.x, to.y));
        true
    }

    /// Shows a new picture of the page when that is all that changed: just
    /// its place is painted then. None when there is no new picture, false
    /// when the whole desktop has to be painted for it.
    pub(super) fn web_present(&self, frame: &mut FrameBuffer, now: u64) -> Option<bool> {
        if self.app != DesktopApp::Web {
            return None;
        }
        let browser = browser().as_mut()?;
        let (window, surface) = browser.page()?;
        let at = browser.page_place()?;
        let menus = popup_mark();
        if browser.shown == (window.id, surface.frame, at) && browser.menus == menus {
            return None;
        }
        let alone = self.nothing_over(now)
            && self.window_drag.is_none()
            && self.seamless.focus == 0
            && !browser.moving
            && (menus, browser.menus) == (0, 0)
            && browser.shown.2 == at
            && browser.page_free()
            && browser.search.model.link.is_empty()
            && browser.search.over_page().next().is_none();
        let corners = browser.corners.borrow();
        let Some(corners) = corners.as_ref().filter(|_| alone) else {
            return Some(false);
        };
        let drawn = draw_over_desktop(frame, at, |painter| {
            draw_page(painter, at, &window, &surface);
            corners.put_back(painter);
        });
        if drawn {
            browser.shown.1 = surface.frame;
        }
        Some(drawn)
    }

    /// Whether letters go into one of the browser's fields.
    pub(super) fn web_typing(&self) -> bool {
        self.app == DesktopApp::Web
            && browser()
                .as_ref()
                .is_some_and(|browser| browser.search.typing().is_some())
    }

    /// Every pass of the desktop: the pointer's place in pixels and whether its
    /// left button is down.
    pub(super) fn web_pointer(&mut self, layout: Layout, to: Point, down: bool) -> bool {
        let Some(browser) = browser().as_mut() else {
            return false;
        };
        if self.window_drag.is_some() {
            browser.pointer = to;
            return false;
        }
        let base = window_base_rect(DesktopApp::Web);
        let over = self.app == DesktopApp::Web
            && self.screen == Screen::Desktop
            && self.overlay == Overlay::None
            && self.seamless.focus == 0
            && !self.search_open
            && !self.power_open
            && layout.rect(base).contains(to);
        if over || browser.held {
            browser.fit(layout.rect(base), layout.scale);
        }
        let redraw = browser.point(to, over, down);
        if core::mem::take(&mut browser.carried) && down && !is_maximized(DesktopApp::Web) {
            let at = layout.to_logical(to);
            self.window_drag = Some((DesktopApp::Web, Point::new(at.x - base.x, at.y - base.y)));
        }
        redraw
    }

    pub(super) fn web_click(&mut self, point: Point) -> Option<DesktopAction> {
        if self.app != DesktopApp::Web || !window_base_rect(DesktopApp::Web).contains(point) {
            return None;
        }
        browser()
            .as_mut()?
            .press(crate::time::monotonic_nanoseconds());
        Some(DesktopAction::Redraw)
    }

    /// A right click, after `web_pointer` told where.
    pub(super) fn web_menu(&mut self) -> bool {
        browser().as_mut().is_some_and(|browser| {
            let position = browser.at(browser.pointer);
            browser.inside
                && !browser.on_page(browser.pointer)
                && browser.send(UiEvent::PointerPressed {
                    position,
                    button: search_ui::ui::Button::Secondary,
                })
        })
    }

    pub(super) fn web_wheel(&mut self, notches: i32) {
        if let Some(browser) = browser().as_mut()
            && browser.inside
        {
            let by = At::new(0, browser.search.pixels(NOTCH).saturating_mul(notches));
            let position = browser.at(browser.pointer);
            browser.send(UiEvent::Scrolled { position, by });
        }
    }

    pub(super) fn web_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.app != DesktopApp::Web || self.card_open() || aeros_layer_open(self) {
            return None;
        }
        let key = match key {
            DesktopKey::Activate => UiKey::Enter,
            DesktopKey::Escape => UiKey::Escape,
            DesktopKey::Tab => UiKey::Tab,
            DesktopKey::Backspace => UiKey::Backspace,
            DesktopKey::Character(' ') => UiKey::Space,
            DesktopKey::Character(letter) => UiKey::Char(letter),
            DesktopKey::Up | DesktopKey::Down => {
                let browser = browser().as_mut()?;
                let last = browser.search.model.suggestions.len().saturating_sub(1);
                let offer = &mut browser.search.state.offer;
                *offer = if key == DesktopKey::Up {
                    offer.saturating_sub(1)
                } else {
                    (*offer + 1).min(last)
                };
                browser.search.lay_out();
                return Some(DesktopAction::Redraw);
            }
            DesktopKey::Left
            | DesktopKey::Right
            | DesktopKey::Home
            | DesktopKey::End
            | DesktopKey::Delete => return Some(DesktopAction::Idle),
            _ => return None,
        };
        browser().as_mut()?.send(UiEvent::Key(key));
        Some(DesktopAction::Redraw)
    }

    /// Ctrl and the key `code` while AerOS's part of the browser has the keys;
    /// the page's own come back through `Browser::called`. False when it is
    /// none of the browser's shortcuts.
    pub(super) fn web_shortcut(&mut self, code: u8) -> bool {
        if self.app != DesktopApp::Web
            || self.screen != Screen::Desktop
            || self.overlay != Overlay::None
            || self.search_open
            || self.card_open()
            || self.web_page_keys()
        {
            return false;
        }
        let Some(browser) = browser().as_mut() else {
            return false;
        };
        let field = browser.search.typing();
        match (code, field) {
            (0x1e, Some(field)) => {
                browser.search.edit(field, Edit::All);
            }
            (0x2d | 0x2e, Some(field)) => {
                let typed = browser.search.state.typed(field);
                if typed.is_empty() {
                    return true;
                }
                crate::clipboard::get().push(typed.as_bytes());
                if code == 0x2d {
                    let action = browser.search.edit(field, Edit::Clear);
                    browser.act(&action);
                }
            }
            (0x2f, Some(field)) => {
                let Some(held) = crate::clipboard::get().current() else {
                    return true;
                };
                let text = String::from_utf8_lossy(held).replace(['\n', '\r', '\t'], " ");
                let action = browser.search.edit(field, Edit::Type(text));
                browser.act(&action);
            }
            (0x14, _) => browser.called("newtab"),
            (0x26, _) => browser.called("address"),
            (0x23, _) => browser.called("history"),
            (0x30, _) => browser.called("bookmarks"),
            (0x24, _) => browser.called("downloads"),
            (0x13, _) => browser.run("view.reload"),
            (0x33, _) => browser.called("settings"),
            (0x21, _) if browser.page().is_some() => browser.called("find"),
            (0x20, _) if browser.page().is_some() => browser.run("bookmarks.add"),
            (0x11, _) => {
                let front = browser.search.model.active;
                if browser.search.model.active().is_none() {
                    return false;
                }
                browser.tab_do(front, TabDo::Close);
            }
            _ => return false,
        }
        browser.tell();
        browser.search.lay_out();
        browser.moving = true;
        true
    }

    /// Every pass of the desktop: the animations, and letting go of a browser
    /// whose window has closed.
    pub(super) fn web_tick(&mut self, now: u64) -> bool {
        let slot = browser();
        if slot.is_some()
            && !self.app_is_open(DesktopApp::Web)
            && now.saturating_sub(self.app_close_at_ns) > WINDOW_MORPH_NS
        {
            *slot = None;
        }
        let Some(browser) = slot.as_mut() else {
            return false;
        };
        if let Some(report) = browser.line.tend(now) {
            browser.take(report, now);
        }
        if browser.line.there != browser.runs {
            browser.runs = browser.line.there;
            // An engine that had to be started again knows no settings.
            if browser.runs && core::mem::replace(&mut browser.ran, true) {
                browser.tell_choices();
            }
        }
        if !browser.search.model.toast.is_empty() && now > browser.message_until {
            browser.search.model.toast.clear();
            browser.search.lay_out();
            browser.moving = true;
        }
        if !(browser.search.model.link.is_empty()
            || browser.inside && browser.on_page(browser.pointer))
        {
            browser.search.model.link.clear();
            browser.search.lay_out();
            browser.moving = true;
        }
        let shown = browser.page().is_some();
        if shown != browser.search.page_shown {
            browser.search.page_shown = shown;
            browser.search.lay_out();
            browser.moving = true;
        }
        browser.search.said = if crate::svm::linux_agent_ready() {
            ""
        } else {
            "Linux is still starting. The page opens as soon as it is ready."
        };
        browser.size_page(now);
        let redraw = browser.tick(now);
        if core::mem::take(&mut browser.wants_front) && self.app != DesktopApp::Web {
            self.web_open();
            return true;
        }
        let whole = browser.report.whole && browser.page().is_some();
        if whole != browser.search.state.whole {
            browser.search.state.whole = whole;
            browser.search.lay_out();
            browser.moving = true;
            // The window is as large as can be for the film, and as before after it.
            let large = is_maximized(DesktopApp::Web);
            let change = if whole {
                !large
            } else {
                large && browser.enlarged
            };
            browser.enlarged = whole && !large;
            if change && self.app == DesktopApp::Web {
                self.toggle_maximize();
            }
            return true;
        }
        if core::mem::take(&mut browser.wants_files) {
            self.open_files();
            self.files_open_path(files_places()[2].1);
            return true;
        }
        redraw && self.app == DesktopApp::Web
    }
}

/// Opens tabs and addresses, then hits the window with random input: nothing
/// may panic, and the number of tabs stays within its limit.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test(next: &mut dyn FnMut() -> u64) -> bool {
    let Some(mut browser) = Browser::new() else {
        return false;
    };
    let place = Rect::new(0, 0, 1280, 748);
    browser.fit(place, Scale::ONE.scaled_by(1870));
    browser.search.model.tabs = (1..=5)
        .map(|id| tab(TabId(id), "Example", "example.com", "https://example.com/"))
        .collect();
    browser.search.model.active = TabId(3);
    browser.search.lay_out();
    let page = browser.search.page().is_some_and(|page| {
        page.width > 600 && page.x > 200 && page.right() <= place.width && page.height > 600
    });
    let address = |typed: &str| tab_for(TabId(9), typed, ENGINE).map(|tab| (tab.address, tab.site));
    let is = |typed: &str, address_: &str, site: &str| {
        address(typed).is_some_and(|(address, found)| address == address_ && found == site)
    };
    let addresses = is(
        " www.example.com/a?b ",
        "https://www.example.com/a?b",
        "example.com",
    ) && is(
        "HTTP://example.org:8080",
        "http://example.org:8080",
        "example.org",
    ) && is(
        "two words",
        "https://duckduckgo.com/?q=two+words",
        "duckduckgo.com",
    ) && is(
        "bank.example@evil.example",
        "https://duckduckgo.com/?q=bank.example%40evil.example",
        "duckduckgo.com",
    ) && is(
        "javascript:a.b",
        "https://duckduckgo.com/?q=javascript%3Aa.b",
        "duckduckgo.com",
    ) && address("  ").is_none();
    browser.ask_address(true, false);
    for letter in "example.net".chars() {
        browser.send(UiEvent::Key(UiKey::Char(letter)));
    }
    browser.send(UiEvent::Key(UiKey::Enter));
    let mut opens = browser.line.waiting.iter().filter(|l| l.contains(" open "));
    let opened = browser.search.model.tabs.len() == 6
        && browser
            .search
            .model
            .active()
            .is_some_and(|tab| tab.address == "https://example.net" && tab.loading)
        && opens
            .next()
            .is_some_and(|line| line.ends_with(" open https://example.net\n"))
        && opens.next().is_none();
    let sizes = page_size(Rect::new(0, 0, 1900, 1100), (2048, 1152)) == (1900, 1100)
        && page_size(Rect::new(0, 0, 2800, 1600), (2048, 1152)) == (2016, 1152)
        && page_size(Rect::new(0, 0, 4096, 1000), (2048, 1152)) == (2048, 500);
    let mut now = 1_000_000_000;
    for _ in 0..600 {
        let dice = next();
        let to = Point::new((dice >> 8) as i32 % 1400, (dice >> 24) as i32 % 800);
        now += 20_000_000;
        browser.point(to, place.contains(to), dice & 1 == 0);
        match (dice >> 40) % 8 {
            0 | 1 => browser.press(now),
            2 => {
                let position = browser.at(to);
                browser.send(UiEvent::PointerPressed {
                    position,
                    button: search_ui::ui::Button::Secondary,
                });
            }
            3 => {
                let position = browser.at(to);
                let by = At::new(0, (dice >> 48) as i32 % 900 - 450);
                browser.send(UiEvent::Scrolled { position, by });
            }
            4 => {
                browser.send(UiEvent::Key(UiKey::Enter));
            }
            5 => {
                let letter = char::from_u32((dice >> 44) as u32 % 0x3000).unwrap_or(' ');
                browser.send(UiEvent::Key(UiKey::Char(letter)));
            }
            6 => {
                browser.send(UiEvent::Key(UiKey::Tab));
            }
            _ => {}
        }
        browser.moving = true;
        browser.moved_ns = now - 16_000_000;
        browser.tick(now);
    }
    let bounded = browser.search.model.tabs.len() <= MAX_TABS;
    let mut state = State::default();
    let mut set = [0u8; LOOK_BYTES];
    let largest = CHOICES.iter().map(|(_, holds, _)| match holds {
        Holds::On => 1,
        Holds::Pick(most) => *most,
        Holds::Step => 16,
    });
    for (slot, byte) in set.iter_mut().zip(LOOK_MARK.into_iter().chain(largest)) {
        *slot = byte;
    }
    let mut look = use_look(&mut state, &set) && look_of(&state) == set;
    look &= !use_look(&mut state, &set[1..]) && !use_look(&mut state, &set[..LOOK_BYTES - 1]);
    for at in 0..LOOK_BYTES {
        let mut bad = set;
        bad[at] += 1;
        look &= !use_look(&mut state, &bad) && look_of(&state) == set;
    }
    let verified = page && addresses && opened && sizes && bounded && look;
    crate::serial::format(format_args!(
        "AEROS_WEB_UI page={page} addresses={addresses} opened={opened} sizes={sizes} bounded={bounded} look={look} verified={verified}\n"
    ));
    verified
}
