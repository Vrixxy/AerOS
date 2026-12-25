//! Lists of commands: those beside the pointer, the page's card, pop-ups, translation, extensions.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{self, hairline, mark, raised, ring, switch};
use super::{Cx, spaces};
use crate::action::{
    Action, Change, EntryDo, EntryId, FolderDo, GroupDo, List, Menu, PageDo, Panel, Reply, SpaceDo, TabDo, TabId,
};
use crate::canvas::Weight;
use crate::data::COMMANDS;
use crate::geom::Rgba;
use crate::model::{Entry, Pin, Safety, Sound, Tab, Translation};
use crate::settings::{self, Choice};
use crate::state::State;
use crate::theme::{SPACE_COLOURS, shadow};
use crate::view::{View, column, empty, icon, row, scroll, spacer, text, words};

/// One line of a menu.
pub enum Item {
    Do(String, Action),
    /// With a key shown at its end.
    Key(&'static str, &'static str, Action),
    Tick(String, bool, Action),
    Head(String),
    Rule,
}

fn said(title: &str, act: Action) -> Item {
    Item::Do(String::from(title), act)
}

pub fn keys(command: &str) -> &'static str {
    COMMANDS.iter().find(|one| one.id == command).map_or("", |one| one.keys)
}

/// A command with its own name and key.
fn command(id: &'static str) -> Option<Item> {
    COMMANDS.iter().find(|one| one.id == id).map(|one| Item::Key(one.title, one.keys, Action::Run(one.id)))
}

fn line(cx: Cx, title: &str, tick: Option<bool>, keys: &str, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    let t = cx.theme;
    let mut parts = Vec::new();
    if let Some(on) = tick {
        parts.push(if on { icon("checkmark", 90, Weight::Semibold, t.ink) } else { empty() }.boxed().width(12));
    }
    parts.push(text(title, 130, t.ink).grow());
    if !keys.is_empty() {
        parts.push(text(keys, 130, t.muted));
    }
    row(6, parts).pad_x(12).height(24).wide().round(6).hover_fill(t.accent.at(420)).does(act)
}

/// A menu's own frame.
pub fn frame(cx: Cx, rows: impl IntoIterator<Item = View>, width: i32) -> View {
    controls::glass(cx, column(0, rows).pad(5).min_width(width).max_width(340), 12, shadow(160, 18, 6))
}

/// The items the host can do, without heads and rules that lost theirs.
fn offered(cx: Cx, items: Vec<Item>) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for item in items {
        match &item {
            Item::Do(_, act) | Item::Key(_, _, act) | Item::Tick(_, _, act) if !cx.offered(act) => continue,
            Item::Rule => {
                while matches!(out.last(), Some(Item::Rule | Item::Head(_))) {
                    out.pop();
                }
                if out.is_empty() {
                    continue;
                }
            }
            _ => {}
        }
        out.push(item);
    }
    while matches!(out.last(), Some(Item::Rule | Item::Head(_))) {
        out.pop();
    }
    out
}

pub fn menu(cx: Cx, items: Vec<Item>) -> View {
    let rows = offered(cx, items).into_iter().map(|item| match item {
        Item::Do(title, act) => line(cx, &title, None, "", act),
        Item::Key(title, keys, act) => line(cx, title, None, keys, act),
        Item::Tick(title, on, act) => line(cx, &title, Some(on), "", act),
        Item::Head(title) => text(&title, 110, cx.theme.muted).semibold().pad_x(12).height(22),
        Item::Rule => hairline(cx).margin(5, 12, 5, 12),
    });
    let rows: Vec<View> = rows.collect();
    frame(cx, [scroll("menu", column(0, rows)).max_height(630)], 220)
}

fn dots(cx: Cx, now: u8, act: impl Fn(u8) -> Action) -> View {
    let t = cx.theme;
    let all = (0u8..).zip(SPACE_COLOURS).map(|(at, (name, colour))| {
        let dot = empty().size(16, 16).fill(if at == 0 { t.wash } else { colour }).capsule();
        let dot = dot.boxed().size(22, 22).capsule().border(if at == now { t.ink_at(750) } else { Rgba::CLEAR });
        dot.tip(name).does(act(at))
    });
    row(4, all).pad_x(12).pad_y(4)
}

pub fn tab_menu(cx: Cx, tab: &Tab) -> View {
    let picked = &cx.state.picked;
    if picked.len() > 1 && picked.contains(&tab.id) {
        menu(cx, many(cx, picked.len(), tab))
    } else {
        menu(cx, single(cx, tab))
    }
}

fn many(cx: Cx, count: usize, tab: &Tab) -> Vec<Item> {
    let act = |what| Action::Tab(tab.id, what);
    let mut out = alloc::vec![said("New Group", act(TabDo::NewGroup))];
    out.extend(cx.model.groups.iter().map(|group| said(&group.name, act(TabDo::MoveTo(group.id)))));
    let pin = if tab.pin == Pin::None { ("Pin", TabDo::Pin) } else { ("Unpin", TabDo::Unpin) };
    out.push(Item::Rule);
    out.push(said(&format!("{} {count} Tabs", pin.0), act(pin.1)));
    if tab.pin == Pin::None {
        out.push(said(&format!("Pin {count} Tabs as Rows"), act(TabDo::PinAsRow)));
    }
    out.extend(to_spaces(cx, tab.id));
    out.push(Item::Rule);
    out.push(said(&format!("Open {count} Tabs in Split View"), act(TabDo::OpenInSplit)));
    out.push(said("Copy Addresses", act(TabDo::CopyAddress)));
    out.push(said("Share…", act(TabDo::Share)));
    out.push(said(
        &format!("{} {count} Tabs", if tab.sound == Sound::Muted { "Unmute" } else { "Mute" }),
        act(TabDo::Mute),
    ));
    out.push(said(&format!("Put {count} Tabs to Sleep"), act(TabDo::Sleep)));
    out.push(Item::Rule);
    out.push(said(&format!("Close {count} Tabs"), act(TabDo::Close)));
    out.push(said("Close Other Tabs", act(TabDo::CloseOthers)));
    out
}

fn to_spaces(cx: Cx, tab: TabId) -> Vec<Item> {
    let others = cx.model.spaces.iter().filter(|space| space.id != cx.model.space);
    let mut out: Vec<Item> = others.map(|space| said(&space.name, Action::Tab(tab, TabDo::SendTo(space.id)))).collect();
    if !out.is_empty() {
        out.insert(0, Item::Head(String::from("Move to Space")));
        out.insert(0, Item::Rule);
    }
    out
}

fn single(cx: Cx, tab: &Tab) -> Vec<Item> {
    let act = |what| Action::Tab(tab.id, what);
    let mut out = Vec::new();
    if tab.pin == Pin::None {
        out.push(said("Pin", act(TabDo::Pin)));
        out.push(said("Pin as Row", act(TabDo::PinAsRow)));
    } else {
        let row = tab.pin == Pin::Row;
        out.push(said(
            if row { "Show as Square" } else { "Show as Row" },
            act(if row { TabDo::ShowAsSquare } else { TabDo::ShowAsRow }),
        ));
        if row {
            out.push(said("New Folder", act(TabDo::NewFolder)));
            out.extend(
                cx.model
                    .folders
                    .iter()
                    .filter(|folder| !folder.live)
                    .map(|folder| said(&format!("Move to “{}”", folder.name), act(TabDo::PutIn(folder.id)))),
            );
            if tab.folder.is_some() {
                out.push(said("Remove from Folder", act(TabDo::LeaveFolder)));
            }
            out.push(said("Back to Pinned Page", act(TabDo::GoHome)));
        } else {
            out.push(said("Change Letter", act(TabDo::ChangeLetter)));
        }
        out.push(said("Replace Pinned Page with Current URL", act(TabDo::Rehome)));
        out.push(said("Keep in Every Space", act(TabDo::KeepEverywhere)));
        out.push(said("Unpin", act(TabDo::Unpin)));
        out.push(said("Delete", act(TabDo::DeletePin)));
    }
    if tab.pin == Pin::None {
        out.push(Item::Rule);
        out.push(Item::Head(String::from("Move to Group")));
        out.push(said("New Group", act(TabDo::NewGroup)));
        out.extend(
            cx.model
                .groups
                .iter()
                .map(|group| Item::Tick(group.name.clone(), tab.group == Some(group.id), act(TabDo::MoveTo(group.id)))),
        );
        if tab.group.is_some() {
            out.push(said("Remove from Group", act(TabDo::LeaveGroup)));
        }
    }
    out.extend(to_spaces(cx, tab.id));
    if let Some(space) = cx.model.space().filter(|_| !tab.site.is_empty()) {
        out.push(said(&format!("Always Open {} in {}", tab.site, space.name), act(TabDo::AlwaysOpenHere)));
    }
    out.push(Item::Rule);
    if let Some(pair) = cx.model.beside(tab.id) {
        out.push(said("Swap Pages", act(TabDo::SwapSplit)));
        if pair.tabs.len() > 2 {
            out.push(said("Remove from Split View", act(TabDo::LeaveSplit)));
        }
        out.push(said("Separate Split Tabs", act(TabDo::SeparateSplit)));
    } else {
        out.push(said("Open in Split View", act(TabDo::OpenInSplit)));
    }
    out.push(said("Move to New Window", act(TabDo::MoveToNewWindow)));
    out.push(said("Open in Small Window", act(TabDo::OpenInSmallWindow)));
    out.push(said("Open in Side Panel", act(TabDo::OpenInSidePanel)));
    out.push(Item::Rule);
    out.push(said("Rename", act(TabDo::Rename)));
    out.push(said("Duplicate", act(TabDo::Duplicate)));
    out.push(said("Bookmark This Tab", act(TabDo::Bookmark)));
    out.push(said("Add to New Tabs", act(TabDo::AddToNewTabs)));
    out.push(said("Site Information…", act(TabDo::SiteInformation)));
    out.push(said("Copy Address", act(TabDo::CopyAddress)));
    out.push(said("Copy as Markdown Link", act(TabDo::CopyMarkdown)));
    out.push(said("Copy Clean Link", act(TabDo::CopyClean)));
    out.push(said("Share…", act(TabDo::Share)));
    out.push(Item::Rule);
    out.push(said(if tab.sound == Sound::Muted { "Unmute Tab" } else { "Mute Tab" }, act(TabDo::Mute)));
    out.push(said("Put to Sleep", act(TabDo::Sleep)));
    out.push(said("Close Tab", act(TabDo::Close)));
    out.push(said("Close Other Tabs", act(TabDo::CloseOthers)));
    out.push(said("Close Tabs Above", act(TabDo::CloseAbove)));
    out.push(said("Close Tabs Below", act(TabDo::CloseBelow)));
    out.push(said("Reopen Closed Tab", act(TabDo::Reopen)));
    out
}

/// The menu that is up, whichever it is.
pub fn open(cx: Cx, which: Menu) -> Option<View> {
    let model = cx.model;
    Some(match which {
        Menu::Tab(id) => tab_menu(cx, model.tab(id)?),
        Menu::Group(id) => {
            let group = model.groups.iter().find(|group| group.id == id)?;
            let act = |what| Action::Group(id, what);
            let items = alloc::vec![
                said("New Tab in Group", act(GroupDo::NewTab)),
                said("Rename Group", act(GroupDo::Rename)),
                said(if group.folded { "Expand Group" } else { "Collapse Group" }, act(GroupDo::Fold)),
                Item::Rule,
                said("Ungroup Tabs", act(GroupDo::Ungroup)),
                said("Close Group", act(GroupDo::Close)),
            ];
            column(6, [menu(cx, items), frame(cx, [dots(cx, group.colour, |at| act(GroupDo::Colour(at)))], 0)])
        }
        Menu::Folder(id) => {
            let folder = model.folders.iter().find(|folder| folder.id == id)?;
            let act = |what| Action::Folder(id, what);
            let mut items = alloc::vec![
                said("Rename Folder", act(FolderDo::Rename)),
                said(if folder.folded { "Expand Folder" } else { "Collapse Folder" }, act(FolderDo::Fold)),
            ];
            if folder.live {
                items.push(said("Refresh", act(FolderDo::Refresh)));
            } else {
                items.push(said("New Folder Inside", act(FolderDo::NewInside)));
                items.push(said("New Live Folder Inside…", act(FolderDo::NewLiveInside)));
            }
            items.push(Item::Rule);
            items.push(said("Delete Folder", act(FolderDo::Delete)));
            if !folder.live {
                items.push(said("Delete Folder and Pins", act(FolderDo::DeleteWithPins)));
            }
            column(6, [menu(cx, items), frame(cx, [dots(cx, folder.colour, |at| act(FolderDo::Colour(at)))], 0)])
        }
        Menu::Space(_) => space_menu(cx)?,
        Menu::Setting(id) => {
            let item = settings::item(id)?;
            let now = cx.state.pick(id);
            let names = State::names(item.choice);
            let picks = matches!(item.choice, Choice::Menu(_) | Choice::Segments(_));
            let rows = (0u8..).zip(names).map(|(at, name)| {
                Item::Tick(String::from(*name), picks && at == now, Action::Setting(id, Change::Pick(at)))
            });
            menu(cx, rows.collect())
        }
        Menu::More(List::Extensions, id) => extension_menu(cx, id)?,
        Menu::More(list, id) => bookmark_menu(cx, list, id)?,
        Menu::BookmarksMore => {
            let rows = model
                .list(List::BookmarksBar)
                .iter()
                .skip(8)
                .map(|entry| said(&entry.title, Action::Entry(List::BookmarksBar, entry.id, EntryDo::Open)));
            let mut items: Vec<Item> = rows.collect();
            items.push(Item::Rule);
            items.push(said("New Folder…", Action::Page(List::Bookmarks, PageDo::NewFolder)));
            items.push(Item::Tick(
                String::from("Show Icons Only"),
                cx.state.on("bookmarks.iconsOnly"),
                Action::Setting("bookmarks.iconsOnly", Change::Toggle),
            ));
            items.push(said("Show Bookmarks…", Action::Run("bookmarks.show")));
            items.push(said("Hide Bookmarks Bar", Action::Run("bookmarks.bar")));
            menu(cx, items)
        }
        Menu::Profile => {
            let rows = model
                .list(List::Profiles)
                .iter()
                .map(|one| Item::Tick(one.title.clone(), one.on, Action::Entry(List::Profiles, one.id, EntryDo::Open)));
            let mut items: Vec<Item> = rows.collect();
            items.push(Item::Rule);
            items.push(said("New Profile…", Action::Page(List::Profiles, PageDo::Add)));
            items.push(said("Manage Profiles…", Action::Settings(settings::Page::Spaces)));
            menu(cx, items)
        }
        Menu::Popups(id) => popups(cx, model.tab(id)?),
        Menu::Translation(id) => translation(cx, model.tab(id)?)?,
    })
}

fn space_menu(cx: Cx) -> Option<View> {
    let (model, here) = (cx.model, cx.model.space()?);
    let act = |what| Action::Space(here.id, what);
    let mut items = alloc::vec![Item::Head(model.profile.clone())];
    items.extend(
        model
            .spaces
            .iter()
            .map(|space| Item::Tick(space.name.clone(), space.id == here.id, Action::Space(space.id, SpaceDo::Go))),
    );
    items.push(Item::Rule);
    items.push(said("New Space…", Action::Show(Panel::NewSpace)));
    items.push(Item::Rule);
    items.push(said(&format!("Rename “{}”…", here.name), act(SpaceDo::Rename)));
    items.push(said("Colour…", act(SpaceDo::Look)));
    items.push(Item::Tick(String::from("Signed In with Your Other Spaces"), here.shared, act(SpaceDo::Shared)));
    items.push(Item::Tick(String::from("Signed Out, with Its Own Cookies"), !here.shared, act(SpaceDo::Shared)));
    items.push(Item::Rule);
    items.push(said("Open in New Window", act(SpaceDo::NewWindow)));
    items.push(said("Every Space Side by Side", Action::Show(Panel::SpacesSpread)));
    if model.spaces.len() > 1 {
        items.push(Item::Rule);
        items.push(said(&format!("Delete “{}”…", here.name), act(SpaceDo::Delete)));
    }
    let icons = spaces::icon_grid(cx, here.icon, |at| act(SpaceDo::Icon(at))).pad_x(8).pad_y(6);
    Some(column(6, [menu(cx, items), frame(cx, [icons], 0)]))
}

fn bookmark_menu(cx: Cx, list: List, id: EntryId) -> Option<View> {
    let entry = cx.model.list(list).iter().find(|entry| entry.id == id)?;
    let act = |what| Action::Entry(list, id, what);
    let mut items = if entry.folder {
        alloc::vec![
            said("Open All in New Tabs", act(EntryDo::OpenBehind)),
            said("Rename…", act(EntryDo::Rename)),
            said("New Folder Inside…", Action::Page(list, PageDo::NewFolder)),
        ]
    } else {
        alloc::vec![
            said("Open", act(EntryDo::Open)),
            said("Open in New Tab", act(EntryDo::OpenBehind)),
            said("Rename…", act(EntryDo::Rename)),
            said("Edit Address…", act(EntryDo::Edit)),
            said("Copy Link", act(EntryDo::Copy)),
        ]
    };
    items.push(said("Move to…", act(EntryDo::Move)));
    items.push(Item::Rule);
    items.push(said("Remove", act(EntryDo::Remove)));
    Some(menu(cx, items))
}

fn extension_menu(cx: Cx, id: EntryId) -> Option<View> {
    let entry = cx.model.list(List::Extensions).iter().find(|entry| entry.id == id)?;
    let act = |what| Action::Entry(List::Extensions, id, what);
    let pinned = cx.state.ticked.contains(&(List::Extensions, id));
    Some(menu(
        cx,
        alloc::vec![
            said(if pinned { "Unpin" } else { "Pin to Toolbar" }, act(EntryDo::Pin)),
            said("Options…", act(EntryDo::Options)),
            said("Reload", act(EntryDo::Reload)),
            Item::Rule,
            said("Run on This Site", act(EntryDo::Show)),
            said("Allow in Private Tabs", act(EntryDo::Keep)),
            Item::Rule,
            said(&format!("Remove “{}”…", entry.title), act(EntryDo::Remove)),
        ],
    ))
}

fn small(cx: Cx, name: &'static str, title: &str, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    let t = cx.theme;
    let glyph = icon(name, 110, Weight::Regular, t.muted).width(14);
    row(8, [glyph, words(title, 125, t.ink).lines(2).grow()])
        .pad_x(10)
        .pad_y(6)
        .wide()
        .round(8)
        .hover_fill(t.wash)
        .does(act)
}

pub fn popups(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let count = tab.blocked_popups.len();
    let title = if count == 1 { String::from("Pop-up blocked") } else { format!("{count} pop-ups blocked") };
    let mut rows = alloc::vec![text(&title, 120, t.ink).semibold().pad_x(10).pad_y(6)];
    rows.extend(tab.blocked_popups.iter().take(8).map(|address| {
        small(cx, "arrow.up.forward.square", &format!("Open {address}"), Action::Open(address.clone()))
    }));
    rows.push(hairline(cx).margin(4, 0, 4, 0));
    let place = if tab.private {
        format!("Allow Pop-ups from {} in This Tab", tab.site)
    } else {
        format!("Always Allow Pop-ups from {}", tab.site)
    };
    rows.push(small(cx, "checkmark.circle", &place, Action::Answer(crate::action::Ask::Blocked, Reply::Always)));
    raised(cx, column(0, rows).pad(6).width(290), 12, shadow(140, 18, 6))
}

pub fn translation(cx: Cx, tab: &Tab) -> Option<View> {
    let t = cx.theme;
    let (title, from) = match tab.translation.as_ref()? {
        Translation::Working { from } if from.is_empty() => (String::from("Translating…"), ""),
        Translation::Working { from } => (format!("Translating from {from}…"), from.as_str()),
        Translation::Done { from } if from.is_empty() => (String::from("Translated"), ""),
        Translation::Done { from } => (format!("Translated from {from}"), from.as_str()),
        Translation::Failed { why } => (why.clone(), ""),
    };
    let ask = crate::action::Ask::Translate;
    let mut rows = alloc::vec![words(&title, 120, t.ink).semibold().pad_x(10).pad_y(6)];
    rows.push(small(cx, "arrow.uturn.backward", "Show Original", Action::Answer(ask, Reply::No)));
    if !from.is_empty() {
        let title =
            if tab.private { format!("Translate {from} in This Tab") } else { format!("Always Translate {from}") };
        rows.push(small(cx, "circle.dashed", &title, Action::Answer(ask, Reply::Always)));
    }
    rows.push(hairline(cx).margin(4, 0, 4, 0));
    rows.push(words("Translated on this Mac. Nothing is sent anywhere.", 105, t.muted).pad_x(10).pad_y(5));
    Some(raised(cx, column(0, rows).pad(6).width(270), 12, shadow(140, 18, 6)))
}

/// How private the connection is: a picture, a title and what it means.
pub fn connection(safety: Safety) -> Option<(&'static str, &'static str, &'static str)> {
    match safety {
        Safety::None => None,
        Safety::Secure => Some((
            "lock",
            "Connection is secure",
            "Your information (for example, passwords or credit card numbers) is private when it is sent to this site.",
        )),
        Safety::Partly => Some((
            "lock.trianglebadge.exclamationmark",
            "Parts of this page are not secure",
            "The page came privately, but some of what it shows was fetched over plain http, where anyone on the network could read or change it.",
        )),
        Safety::BadCertificate => Some((
            "lock.open",
            "Connection is not secure",
            "This site's certificate isn't trusted by this Mac. Someone could be reading what you send.",
        )),
        Safety::Plain => Some((
            "lock.open",
            "Connection is not secure",
            "Don't enter passwords or credit card numbers here: anything sent to this site can be read on the way.",
        )),
    }
}

fn setting_line(cx: Cx, id: &'static str, title: &str, note: &str, keys: &str) -> View {
    if !cx.offered(&Action::Setting(id, Change::Toggle)) {
        return empty();
    }
    let t = cx.theme;
    let mut words = alloc::vec![text(title, 130, t.ink)];
    if !note.is_empty() {
        words.push(text(note, 110, t.muted));
    }
    let mut parts = alloc::vec![row(6, words).grow()];
    if !keys.is_empty() {
        parts.push(text(keys, 120, t.muted));
    }
    parts.push(switch(cx, cx.state.on(id), Action::Setting(id, Change::Toggle)));
    row(8, parts).pad_x(12).height(28).wide()
}

/// What Search knows of the page in front, and what can be done to its site.
pub fn site_card(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let unfolded = |id| cx.state.unfolded.contains(id);
    let back = |id| line(cx, "Back", None, "", Action::Unfold(id));
    if unfolded("site.permissions") {
        let mut rows = alloc::vec![back("site.permissions"), hairline(cx).margin(5, 12, 5, 12)];
        if tab.private {
            rows.push(words("Permissions aren't saved in a private tab.", 110, t.muted).pad_x(12).pad_y(6));
        }
        for (id, name, title) in [
            ("site.camera", "video", "Camera"),
            ("site.microphone", "mic", "Microphone"),
            ("site.location", "location", "Location"),
            ("site.notifications", "bell", "Notifications"),
        ] {
            let glyph = icon(name, 110, Weight::Medium, t.muted).width(16);
            let pick = controls::segments(cx, &["Ask", "Allow", "Refuse"], cx.state.pick(id), false, |at| {
                Action::Setting(id, Change::Pick(at))
            });
            rows.push(row(8, [glyph, text(title, 130, t.ink).grow(), pick]).pad_x(12).height(34).wide());
        }
        return frame(cx, rows, 330);
    }
    let known = connection(tab.safety);
    if let Some((name, title, detail)) = known.filter(|_| unfolded("site.connection")) {
        let ink = if tab.safety == Safety::Secure { t.safe } else { t.unsafe_ };
        let glyph = icon(name, 130, Weight::Medium, ink).width(16);
        let body = controls::top_row(
            9,
            [glyph, column(4, [text(title, 130, t.ink).semibold(), words(detail, 115, t.muted)]).grow()],
        );
        let show = if tab.safety == Safety::BadCertificate {
            "Show Certificate (Not Valid)…"
        } else {
            "Show Certificate…"
        };
        let rows = [
            back("site.connection"),
            hairline(cx).margin(5, 12, 5, 12),
            body.pad_x(12).pad_y(6),
            line(cx, show, None, "", Action::Run("site.certificate")),
        ];
        return frame(cx, rows, 300);
    }
    let mut rows = alloc::vec![text(&tab.site, 110, t.muted).semibold().pad_x(12).height(24)];
    if let Some((name, title, _)) = known {
        let ink = if tab.safety == Safety::Secure { t.muted } else { t.unsafe_ };
        let parts = [
            icon(name, 110, Weight::Medium, ink).width(16),
            text(title, 130, t.ink).grow(),
            icon("chevron.right", 90, Weight::Medium, t.muted),
        ];
        rows.push(
            row(6, parts)
                .pad_x(12)
                .height(24)
                .wide()
                .round(6)
                .hover_fill(t.accent.at(420))
                .does(Action::Unfold("site.connection")),
        );
    }
    let act = |what| Action::Tab(tab.id, what);
    rows.push(line(cx, "Copy Address", None, keys("tabs.copyAddress"), act(TabDo::CopyAddress)));
    rows.push(line(cx, "Share…", None, keys("file.share"), act(TabDo::Share)));
    rows.push(line(cx, "Print…", None, keys("file.print"), Action::Run("file.print")));
    rows.push(line(cx, "Site Permissions", None, "›", Action::Unfold("site.permissions")));
    rows.push(hairline(cx).margin(5, 12, 5, 12));
    let step = |name, tip: &str, act| {
        icon(name, 90, Weight::Semibold, t.ink)
            .boxed()
            .size(22, 18)
            .fill(t.wash)
            .hover_fill(t.hover)
            .round(5)
            .tip(tip)
            .does(act)
    };
    let zoom = [
        text("Zoom", 130, t.ink).grow(),
        step("minus", "Zoom Out", Action::Run("view.zoomOut")),
        text(&format!("{}%", tab.zoom.max(1)), 120, t.muted)
            .centred()
            .width(42)
            .tip("Actual Size")
            .does(Action::Run("view.actualSize")),
        step("plus", "Zoom In", Action::Run("view.zoomIn")),
    ];
    rows.push(row(4, zoom).pad_x(12).height(28).wide());
    for (id, title, note, keys) in [
        ("site.awake", "Keep This Site Awake", "", ""),
        ("site.signIn", "Share This Sign-In", "", ""),
        ("site.sound", "Play Sound by Itself", "from the next page", ""),
        ("site.shield", "Block Ads and Trackers", "", ""),
        ("site.float", "Don't Float Videos Here", "", ""),
        ("site.dusk", "Darken This Site", "", keys("view.dusk")),
        ("site.local", "Reach Servers on This Mac", "", ""),
        ("site.developer", "Developer Mode", "", keys("view.developerMode")),
    ] {
        rows.push(setting_line(cx, id, title, note, keys));
    }
    frame(cx, rows, 290)
}

/// An extension's own picture, with its badge.
pub fn extension_icon(cx: Cx, entry: &Entry, size: i32) -> View {
    let t = cx.theme;
    let picture = match entry.mark.image {
        Some(_) => mark(cx, &entry.mark, size, false),
        None => icon("puzzlepiece.extension", size * 7, Weight::Regular, t.muted)
            .boxed()
            .size(size, size)
            .fill(t.wash)
            .round(size * 28 / 100),
    };
    let badge = (entry.count > 0).then(|| {
        let said =
            text(&format!("{}", entry.count), 80, t.ground).semibold().centred().pad_x(3).min_width(12).min_height(11);
        said.fill(t.ink).capsule().offset(5, 3)
    });
    picture
        .boxed()
        .size(size + 4, size + 4)
        .dim_unless(entry.on, 400)
        .over_maybe(crate::view::Place::BOTTOM_RIGHT, badge)
}

/// What the extensions' button opens.
pub fn extensions(cx: Cx) -> View {
    let t = cx.theme;
    let all = cx.model.list(List::Extensions);
    let tool = |name, tip: &str, on: bool, act| {
        let ink = if on { t.ink } else { t.muted };
        icon(name, 105, Weight::Medium, ink).boxed().size(22, 22).hover_fill(t.hover).round(6).tip(tip).does(act)
    };
    let rows = all.iter().filter(|entry| entry.on).map(|entry| {
        let act = |what| Action::Entry(List::Extensions, entry.id, what);
        let pinned = cx.state.ticked.contains(&(List::Extensions, entry.id));
        let pin = tool(
            if pinned { "pin.fill" } else { "pin" },
            if pinned { "Unpin" } else { "Pin to toolbar" },
            pinned,
            act(EntryDo::Toggle),
        );
        let parts = [
            extension_icon(cx, entry, 16),
            text(&entry.title, 125, t.ink).grow(),
            tool("arrow.clockwise", "Reload from its folder", false, act(EntryDo::Reload)).on_hover(),
            if pinned { pin } else { pin.on_hover() },
        ];
        let line = row(9, parts).pad_left(8).pad_right(4).height(30).wide().round(8).hovers().hover_fill(t.wash);
        line.does(act(EntryDo::Open)).menu(Action::Menu(Menu::More(List::Extensions, entry.id)))
    });
    let rows: Vec<View> = rows.collect();
    let top = if rows.is_empty() {
        text("None of your extensions is on", 125, t.muted).pad(14)
    } else {
        scroll("extensions", column(1, rows).wide().pad(6)).wide().max_height(360)
    };
    let foot = [
        small(cx, "storefront", "Chrome Web Store…", Action::Page(List::Extensions, PageDo::Store)),
        small(cx, "folder", "Load Unpacked…", Action::Page(List::Extensions, PageDo::Folder)),
        small(cx, "gearshape", "Manage Extensions…", Action::Settings(settings::Page::Extensions)),
    ];
    raised(cx, column(0, [top, hairline(cx), column(1, foot).wide().pad(6)]).width(280), 12, shadow(140, 18, 6))
}

/// Back or forward, as a list of the pages passed.
pub fn trail(cx: Cx, list: List) -> View {
    let t = cx.theme;
    let rows = cx.model.list(list).iter().enumerate().map(|(at, entry)| {
        let picture = if entry.mark.image.is_some() {
            mark(cx, &entry.mark, 14, false)
        } else {
            icon("globe", 110, Weight::Regular, t.muted).boxed().size(14, 14)
        };
        let title = if entry.title.is_empty() { &entry.detail } else { &entry.title };
        let line = row(8, [picture, text(title, 125, t.ink_at(if at == 0 { 1000 } else { 750 })).grow()])
            .pad_x(9)
            .height(28)
            .wide()
            .round(7);
        let line = if at == 0 { line.fill(t.ink_at(100)) } else { line.hover_fill(t.ink_at(70)) };
        line.does(Action::Entry(list, entry.id, EntryDo::Open))
    });
    raised(cx, column(2, rows).pad(5).width(240), 12, shadow(160, 18, 6))
}

pub fn busy(cx: Cx, title: &str) -> View {
    row(8, [ring(12, None, cx.theme.muted), text(title, 125, cx.theme.muted), spacer()]).pad(14).wide()
}

/// The menus at the top of the screen, for a host without such a bar of its own.
pub fn commands(cx: Cx, section: &str) -> View {
    menu(cx, COMMANDS.iter().filter(|one| one.section == section).filter_map(|one| command(one.id)).collect())
}
