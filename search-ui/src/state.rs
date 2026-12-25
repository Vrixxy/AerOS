//! What only the interface knows: which panels are out, what is typed, what is folded.
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;

use crate::action::{
    Action, Change, Choosing, Drag, Edit, EntryDo, EntryId, Field, FolderDo, GroupDo, List, Menu, Panel, SpaceDo,
    SplitDo, TabDo, TabId, ThemeDo, WelcomeDo,
};
use crate::model::{Model, Pin, Sound};
use crate::settings::{self, Choice, Page};

const MOST_TYPED: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Value {
    pub on: bool,
    pub pick: u8,
    pub ticks: u32,
    pub slide: u16,
    pub step: i8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub family: u8,
    pub solid: u8,
    pub preset: u8,
    pub intensity: u16,
    pub angle: u16,
    pub clarity: u16,
    pub upper: bool,
    pub size: u8,
    pub behind_tabs: bool,
    pub reader: u8,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            family: 0,
            solid: 0,
            preset: 0,
            intensity: 500,
            angle: 135,
            clarity: 300,
            upper: false,
            size: 1,
            behind_tabs: false,
            reader: 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub page: Page,
    pub panels: BTreeSet<Panel>,
    pub menu: Option<Menu>,
    pub values: BTreeMap<&'static str, Value>,
    pub more: BTreeSet<&'static str>,
    pub unfolded: BTreeSet<&'static str>,
    pub typed: BTreeMap<Field, String>,
    pub shown: BTreeSet<Field>,
    pub picked: BTreeSet<TabId>,
    pub ticked: BTreeSet<(List, EntryId)>,
    pub editing: Option<(Field, u32)>,
    /// Where typed letters go, for the caret.
    pub focus: Option<Field>,
    /// The page fills the window, as a film does in full screen.
    pub whole: bool,
    /// The field whose whole text is selected.
    pub selected: Option<Field>,
    pub recording: Option<&'static str>,
    pub choices: BTreeMap<u8, u16>,
    pub welcome: u8,
    pub offer: usize,
    pub look: Look,
    pub sidebar_width: i32,
    pub side_panel_width: i32,
    pub sidebar_hidden: bool,
}

impl State {
    pub fn new() -> Self {
        let mut state = Self { sidebar_width: crate::theme::metrics::SIDE, side_panel_width: 380, ..Self::default() };
        state.values.insert("tabs.layout", Value { pick: 1, ..Value::default() });
        state
    }

    pub fn shows(&self, panel: Panel) -> bool {
        self.panels.contains(&panel)
    }

    /// Brings a folded sidebar out while the pointer is at the window's left edge. Call it with
    /// every move, in points; lay out again after a true.
    pub fn edge(&mut self, x: i32) -> bool {
        let out = self.shows(Panel::FloatingSidebar);
        let wanted = self.sidebar_hidden && x < if out { self.sidebar_width.saturating_add(24) } else { 4 };
        if wanted == out {
            return false;
        }
        toggle(&mut self.panels, Panel::FloatingSidebar);
        true
    }

    pub fn typed(&self, field: Field) -> &str {
        self.typed.get(&field).map_or("", String::as_str)
    }

    pub fn choice(&self, of: Choosing) -> u16 {
        self.choices.get(&(of as u8)).copied().unwrap_or(0)
    }

    pub fn value(&self, id: &str) -> Value {
        self.values.get(id).copied().unwrap_or_else(|| {
            let item = settings::item(id);
            Value { on: item.is_some_and(|item| item.on), ticks: u32::MAX, slide: 500, ..Value::default() }
        })
    }

    pub fn on(&self, id: &str) -> bool {
        self.value(id).on
    }

    pub fn pick(&self, id: &str) -> u8 {
        self.value(id).pick
    }

    /// Does what an action asks of the interface itself. The host still gets the action.
    pub fn apply(&mut self, model: &mut Model, action: &Action) {
        if !matches!(action, Action::Menu(_) | Action::Drag(..)) {
            self.menu = None;
        }
        self.focus = match action {
            Action::Field(field, Edit::Focus | Edit::Clear) => Some(*field),
            Action::Field(..) => self.focus,
            _ => None,
        };
        match action {
            Action::Run(id) => self.run(id),
            Action::Settings(page) => {
                self.page = *page;
                self.typed.remove(&Field::Settings);
            }
            Action::Setting(id, change) => self.change(id, *change),
            Action::Unfold(id) => toggle(&mut self.unfolded, *id),
            Action::Show(panel) => toggle(&mut self.panels, *panel),
            Action::Hide(panel) => {
                self.panels.remove(panel);
            }
            Action::Menu(menu) => self.menu = if self.menu == Some(*menu) { None } else { Some(*menu) },
            Action::Field(field, edit) => self.edit(*field, edit),
            Action::Choose(of, to) => {
                self.choices.insert(*of as u8, *to);
            }
            Action::Answer(ask, _) => model.questions.retain(|question| question.ask != *ask),
            Action::Welcome(WelcomeDo::Next) => self.welcome = self.welcome.saturating_add(1).min(4),
            Action::Welcome(WelcomeDo::Back) => self.welcome = self.welcome.saturating_sub(1),
            Action::Welcome(WelcomeDo::Skip | WelcomeDo::Finish) => {
                self.panels.remove(&Panel::Welcome);
            }
            Action::Theme(theme) => self.theme(*theme),
            Action::Tab(id, what) => self.tab(model, *id, *what),
            Action::Group(id, what) => {
                let group = model.groups.iter_mut().find(|group| group.id == *id);
                match (group, what) {
                    (Some(group), GroupDo::Fold) => group.folded = !group.folded,
                    (Some(group), GroupDo::Colour(colour)) => group.colour = *colour,
                    (_, GroupDo::Rename) => self.editing = Some((Field::GroupName, id.0)),
                    _ => {}
                }
            }
            Action::Folder(id, what) => {
                let folder = model.folders.iter_mut().find(|folder| folder.id == *id);
                match (folder, what) {
                    (Some(folder), FolderDo::Fold) => folder.folded = !folder.folded,
                    (Some(folder), FolderDo::Colour(colour)) => folder.colour = *colour,
                    (_, FolderDo::Rename) => self.editing = Some((Field::FolderName, id.0)),
                    _ => {}
                }
            }
            Action::Space(id, SpaceDo::Go) => model.space = *id,
            Action::Space(id, SpaceDo::Icon(icon)) => {
                if let Some(space) = model.spaces.iter_mut().find(|space| space.id == *id) {
                    space.icon = *icon;
                }
            }
            Action::Space(_, SpaceDo::Look) => toggle(&mut self.panels, Panel::SpaceLook),
            Action::Entry(list, id, what) => self.entry(model, *list, *id, *what),
            Action::Split(SplitDo::Focus(id)) => model.active = *id,
            Action::Split(SplitDo::Swap) => {
                if let Some(split) = &mut model.split {
                    split.tabs.reverse();
                }
            }
            Action::Split(SplitDo::Rows) => {
                if let Some(split) = &mut model.split {
                    split.rows = !split.rows;
                }
            }
            Action::Split(SplitDo::Separate) => model.split = None,
            Action::Drag(Drag::Slider(id), to) => self.change(id, Change::Slide(to.along)),
            Action::Outside => {
                if let Some(panel) = self.panels.iter().next_back().copied() {
                    self.panels.remove(&panel);
                }
            }
            _ => {}
        }
    }

    fn run(&mut self, id: &str) {
        let panel = match id {
            "app.settings" => Panel::Settings,
            "file.newTab" | "file.openLocation" => Panel::Omnibox,
            "history.show" => Panel::History,
            "history.downloads" => Panel::Downloads,
            "edit.find" => Panel::Find,
            "bookmarks.show" => Panel::Bookmarks,
            "view.fold" => {
                self.sidebar_hidden = !self.sidebar_hidden;
                self.panels.retain(|panel| *panel != Panel::FloatingSidebar);
                return;
            }
            "view.sidebar" => {
                let to = u8::from(self.pick("tabs.layout") == 0);
                return self.change("tabs.layout", Change::Pick(to));
            }
            "view.toolbar" => return self.change("toolbar.shown", Change::Toggle),
            "view.developerMode" => return self.change("site.developer", Change::Toggle),
            _ => return,
        };
        toggle(&mut self.panels, panel);
    }

    fn change(&mut self, id: &'static str, change: Change) {
        let mut value = self.value(id);
        match change {
            Change::Toggle => value.on = !value.on,
            Change::Tick(at) => value.ticks ^= 1u32.checked_shl(u32::from(at)).unwrap_or(0),
            Change::Pick(at) => value.pick = at,
            Change::Slide(to) => value.slide = to.min(1000),
            Change::Step(by) => value.step = value.step.saturating_add(by).clamp(-8, 8),
            Change::More => return toggle(&mut self.more, id),
            Change::Record => {
                self.recording = if self.recording == Some(id) { None } else { Some(id) };
                return;
            }
            Change::Reset => {
                self.values.remove(id);
                return;
            }
            Change::Press(_) => return,
        }
        self.values.insert(id, value);
    }

    fn edit(&mut self, field: Field, edit: &Edit) {
        let typed = self.typed.entry(field).or_default();
        let all = self.selected.take() == Some(field);
        match edit {
            Edit::Focus => {}
            Edit::All => self.selected = Some(field).filter(|_| !typed.is_empty()),
            Edit::Backspace if all => typed.clear(),
            Edit::Type(more) => {
                if all {
                    typed.clear();
                }
                let room = MOST_TYPED.saturating_sub(typed.chars().count());
                typed.extend(more.chars().filter(|letter| !letter.is_control()).take(room));
            }
            Edit::Backspace => {
                typed.pop();
            }
            Edit::Clear => typed.clear(),
            Edit::Submit => self.editing = None,
            Edit::Reveal => toggle(&mut self.shown, field),
        }
    }

    fn theme(&mut self, theme: ThemeDo) {
        let look = &mut self.look;
        match theme {
            ThemeDo::Family(at) => look.family = at,
            ThemeDo::Solid(at) => look.solid = at,
            ThemeDo::Preset(at) => look.preset = at,
            ThemeDo::Intensity(to) => look.intensity = to,
            ThemeDo::Angle(to) => look.angle = to,
            ThemeDo::Clarity(to) => look.clarity = to,
            ThemeDo::Upper(upper) => look.upper = upper,
            ThemeDo::FieldSize(at) => look.size = at,
            ThemeDo::BehindTabs => look.behind_tabs = !look.behind_tabs,
            ThemeDo::ReaderLook(at) => look.reader = at,
            ThemeDo::ChooseImage | ThemeDo::RemoveImage => {}
        }
    }

    fn tab(&mut self, model: &mut Model, id: TabId, what: TabDo) {
        match what {
            TabDo::Select => {
                model.active = id;
                self.picked.clear();
                self.panels.remove(&Panel::Omnibox);
            }
            TabDo::Pick => toggle(&mut self.picked, id),
            TabDo::Rename => self.editing = Some((Field::TabName, id.0)),
            TabDo::SiteInformation => toggle(&mut self.panels, Panel::SiteCard),
            TabDo::Close => {
                let at = model.tabs.iter().position(|tab| tab.id == id);
                model.tabs.retain(|tab| tab.id != id);
                if let Some(split) = &mut model.split {
                    split.tabs.retain(|tab| *tab != id);
                }
                if model.split.as_ref().is_some_and(|split| split.tabs.len() < 2) {
                    model.split = None;
                }
                if let Some(at) = at.filter(|_| model.active == id) {
                    let next = model.tabs.get(at).or(model.tabs.last());
                    model.active = next.map(|tab| tab.id).unwrap_or_default();
                }
            }
            _ => {
                let Some(tab) = model.tabs.iter_mut().find(|tab| tab.id == id) else { return };
                match what {
                    TabDo::Mute => tab.sound = if tab.sound == Sound::Muted { Sound::Playing } else { Sound::Muted },
                    TabDo::Pin | TabDo::ShowAsSquare => tab.pin = Pin::Square,
                    TabDo::PinAsRow | TabDo::ShowAsRow => tab.pin = Pin::Row,
                    TabDo::Unpin => tab.pin = Pin::None,
                    TabDo::MoveTo(group) => tab.group = Some(group),
                    TabDo::LeaveGroup => tab.group = None,
                    TabDo::PutIn(folder) => tab.folder = Some(folder),
                    TabDo::LeaveFolder => tab.folder = None,
                    TabDo::Sleep => tab.asleep = true,
                    _ => {}
                }
            }
        }
    }

    fn entry(&mut self, model: &mut Model, list: List, id: EntryId, what: EntryDo) {
        if what == EntryDo::Remove {
            if let Some(entries) = model.entries.get_mut(&list) {
                entries.retain(|entry| entry.id != id);
            }
            if list == List::Downloads {
                model.downloads.retain(|download| download.id != id);
            }
            return;
        }
        let entry = model.entries.get_mut(&list).and_then(|entries| entries.iter_mut().find(|entry| entry.id == id));
        match (entry, what) {
            (Some(entry), EntryDo::Fold) => entry.open = !entry.open,
            (Some(entry), EntryDo::Toggle) => entry.on = !entry.on,
            (None, EntryDo::Fold | EntryDo::Toggle | EntryDo::Show) => toggle(&mut self.ticked, (list, id)),
            _ => {}
        }
    }

    /// The names a setting's choice goes by.
    pub fn names(choice: Choice) -> &'static [&'static str] {
        match choice {
            Choice::Segments(names)
            | Choice::Menu(names)
            | Choice::Pictures(names)
            | Choice::Ticks(names)
            | Choice::Buttons(names) => names,
            _ => &[],
        }
    }
}

fn toggle<T: Ord>(set: &mut BTreeSet<T>, what: T) {
    if !set.remove(&what) {
        set.insert(what);
    }
}
