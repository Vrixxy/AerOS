//! The tabs down the side: pins, folders, groups, loose tabs, bookmarks and the foot.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{self, cross, door, hairline, label, mark, tab_mark};
use super::{Cx, spaces, split};
use crate::action::{Action, Drag, EntryDo, Field, FolderDo, GroupDo, List, Menu, Panel, PlayerDo, SpaceDo, TabDo};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::model::{AgentWork, Device, Entry, Folder, Group, Look, Pin, Sound, Space, Tab, Translation, Update};
use crate::motion::{Enter, Key};
use crate::settings;
use crate::theme::{metrics, shadow, space_colour};
use crate::view::{
    Align, Columns, Cursor, Kind, Place, View, column, empty, grid, icon, row, scroll, spacer, stack, text,
};

fn roomy(cx: Cx) -> bool {
    settings::item("sidebar.roomy").is_some() && cx.state.on("sidebar.roomy")
}

pub fn row_height(cx: Cx) -> i32 {
    if roomy(cx) { 36 } else { 28 }
}

fn title_size(cx: Cx) -> i32 {
    if roomy(cx) { 140 } else { 125 }
}

/// The ink of a row's words at rest and under the pointer.
pub fn inks(cx: Cx, live: bool) -> (Rgba, Rgba) {
    let t = cx.theme;
    if live { (t.ink, t.ink) } else { (t.greys.muted, t.ink_at(700)) }
}

pub fn speaker(cx: Cx, tab: &Tab, size: i32) -> Option<View> {
    let name = match tab.sound {
        Sound::None => return None,
        Sound::Playing => "speaker.wave.2.fill",
        Sound::Muted => "speaker.slash.fill",
    };
    let t = cx.theme;
    let what = icon(name, size * 5, Weight::Regular, t.muted).boxed().size(size, size).fill(t.ground);
    let tip = if tab.sound == Sound::Muted { "Unmute Tab" } else { "Mute Tab" };
    Some(
        what.border(t.hairline)
            .capsule()
            .offset(size * 3 / 13, size * 3 / 13)
            .tip(tip)
            .does(Action::Tab(tab.id, TabDo::Mute)),
    )
}

/// The dot on a tab a program is working in.
fn agent(cx: Cx, tab: &Tab) -> Option<View> {
    let t = cx.theme;
    let dot = empty().size(6, 6).capsule();
    let dot = match tab.agent {
        AgentWork::None => return None,
        AgentWork::Idle => dot.border(t.muted),
        AgentWork::Working => dot.fill(t.accent),
    };
    Some(dot.boxed().size(9, 9).fill(t.ground).capsule().offset(3, 3))
}

/// The small signs between a tab's picture and its title.
pub fn signs(cx: Cx, tab: &Tab) -> Vec<View> {
    let t = cx.theme;
    let dim = t.greys.muted.at(750);
    let plain = |name, size| icon(name, size, Weight::Regular, dim);
    let mut out = Vec::new();
    if tab.test && tab.agent == AgentWork::None {
        out.push(plain("flask", 90));
    }
    if tab.private {
        out.push(plain("eye.slash", 90));
    }
    if tab.recording {
        out.push(plain("record.circle", 100));
    }
    let device = |state: Device, on, off, tint: Rgba, tip: &str| match state {
        Device::None => None,
        Device::Active => Some(icon(on, 90, Weight::Regular, tint).boxed().size(12, 12).tip(tip)),
        Device::Paused => Some(plain(off, 90).boxed().size(12, 12).tip(tip)),
    };
    out.extend(device(tab.camera, "video.fill", "video.slash.fill", Rgba::hex(0x34c759), "Camera"));
    out.extend(device(tab.microphone, "mic.fill", "mic.slash.fill", Rgba::hex(0xff9500), "Microphone"));
    let sign = |name, panel| {
        icon(name, 90, Weight::Medium, dim)
            .boxed()
            .size(17, 15)
            .hover_fill(t.ink_at(70))
            .round(4)
            .does(Action::Menu(panel))
    };
    if !tab.blocked_popups.is_empty() {
        out.push(sign("rectangle.on.rectangle.slash", Menu::Popups(tab.id)).tip("Pop-ups blocked"));
    }
    match &tab.translation {
        Some(Translation::Failed { .. }) => out.push(sign("exclamationmark.bubble", Menu::Translation(tab.id))),
        Some(_) => out.push(sign("translate", Menu::Translation(tab.id))),
        None => {}
    }
    out
}

pub fn title_or_field(cx: Cx, tab: &Tab, tenths: i32, colour: Rgba) -> View {
    if cx.state.editing == Some((Field::TabName, tab.id.0)) {
        controls::typed(cx, Field::TabName, label(tab), tenths)
    } else {
        text(label(tab), tenths, colour)
    }
}

pub fn acts(view: View, tab: &Tab) -> View {
    view.does(Action::Tab(tab.id, TabDo::Select))
        .double(Action::Tab(tab.id, TabDo::Rename))
        .middle(Action::Tab(tab.id, TabDo::Close))
        .menu(Action::Menu(Menu::Tab(tab.id)))
        .drags(Drag::Tab(tab.id), Cursor::Arrow)
}

fn reading(cx: Cx, tab: &Tab, width: i32) -> Option<View> {
    let share = i32::from(tab.read.min(1000));
    (share > 0).then(|| empty().size(width.saturating_mul(share) / 1000, 2).fill(cx.theme.ink_at(120)))
}

/// What a tab goes by when it moves, whatever it is drawn as.
pub fn tab_key(tab: &Tab) -> Key {
    Key::of("tab", u64::from(tab.id.0))
}

pub fn tab_row(cx: Cx, tab: &Tab, live: bool, depth: i32) -> View {
    let (t, arc) = (cx.theme, cx.state.on("sidebar.arc"));
    let (rest, lit) = inks(cx, live);
    let picture =
        tab_mark(cx, tab, 15).over_maybe(Place::BOTTOM_RIGHT, speaker(cx, tab, 11).or_else(|| agent(cx, tab)));
    let mut parts = alloc::vec![picture];
    if tab.wandered {
        parts.push(text("/", title_size(cx) + 30, rest.at(400)).bold());
    }
    parts.extend(signs(cx, tab));
    let title = title_or_field(cx, tab, title_size(cx), if tab.asleep { rest.at(450) } else { rest });
    parts.push(if arc && live { title.medium() } else { title }.grow());
    if let Some(peek) = &tab.peek {
        parts.push(badge(cx, peek, 15).off_hover());
    }
    let deletes = tab.pin == Pin::Row && live;
    let what = if deletes { "Unpin" } else { "Close Tab" };
    parts.push(cross(cx, what, Action::Tab(tab.id, if deletes { TabDo::Unpin } else { TabDo::Close })).on_hover());
    let line =
        row(if arc { 10 } else { 8 }, parts).pad_left(10 + depth * 14).pad_right(7).height(row_height(cx)).wide();
    let line = line.round(if arc { 10 } else { 9 }).hovers().hover_ink(rest, lit);
    let picked = cx.state.picked.contains(&tab.id);
    let line = if live {
        let line = line
            .fill(if arc && !t.dark { Rgba::WHITE.at(920) } else { t.greys.wash })
            .glides(Key::new("live"))
            .clipped();
        let line = if arc { line.border(t.ink_at(60)).shadow(shadow(80, 4, 1)) } else { line };
        line.over_maybe(Place::BOTTOM_LEFT, reading(cx, tab, cx.state.sidebar_width - 20))
    } else if picked {
        line.fill(t.greys.wash)
    } else {
        line.hover_fill(t.greys.hover)
    };
    let line = if picked { line.border(t.ink_at(350)) } else { line };
    acts(line, tab).gives().comes(tab_key(tab), Enter::Fade)
}

pub fn badge(cx: Cx, what: &crate::model::Mark, size: i32) -> View {
    let t = cx.theme;
    mark(cx, what, size * 7 / 10, false).boxed().size(size, size).fill(t.ground).border(t.hairline).round(size * 3 / 10)
}

pub fn unread(count: u16, size: i32) -> Option<View> {
    let said = if count > 99 { String::from("99+") } else { format!("{count}") };
    let tenths = (size * 45 / 10).max(70);
    let side = size * 7 / 10;
    (count > 0).then(|| {
        let red = Rgba::new(237, 61, 54, 255);
        text(&said, tenths, Rgba::WHITE).bold().centred().pad_x(2).min_width(side).min_height(side).fill(red).capsule()
    })
}

/// One of the squares at the top.
pub fn pin_square(cx: Cx, tab: &Tab, live: bool, width: i32, height: i32) -> View {
    let g = cx.theme.greys;
    let plain = tab.mark.image.is_none() && !tab.blank && !tab.loading;
    let inside = if plain {
        let ink = if live { cx.theme.ink } else { g.muted };
        text(&tab.mark.letter, height * 120 / 34, ink).medium().dim_unless(!tab.asleep, 450)
    } else {
        tab_mark(cx, tab, height * 16 / 34)
    };
    let what = inside.boxed().size(width, height).round(height * 9 / 34);
    let what =
        if live { what.fill(g.pin_live).shadow(shadow(60, 3, 1)) } else { what.fill(g.tile).hover_fill(g.hover) };
    let what = if tab.kept_awake { what.border(cx.theme.ink_at(200)) } else { what };
    let corner = tab.peek.as_ref().map(|peek| badge(cx, peek, 15)).or_else(|| unread(tab.unread, 16));
    let what = acts(what, tab).gives().comes(tab_key(tab), Enter::Scale(800, Place::CENTRE));
    what.over_maybe(Place::TOP_RIGHT, corner.map(|corner| corner.offset(4, -4)))
        .over_maybe(Place::BOTTOM_RIGHT, speaker(cx, tab, 13))
        .tip(label(tab))
}

pub fn group_heading(cx: Cx, group: &Group, horizontal: bool) -> View {
    let t = cx.theme;
    let name = if cx.state.editing == Some((Field::GroupName, group.id.0)) {
        controls::typed(cx, Field::GroupName, &group.name, 125)
    } else {
        text(&group.name, 125, t.muted).medium()
    };
    let arrow = icon(if group.folded { "chevron.right" } else { "chevron.down" }, 90, Weight::Medium, t.muted);
    let mut parts = alloc::vec![name];
    if !horizontal {
        parts.push(spacer());
        parts.push(arrow.on_hover());
    }
    let what =
        row(8, parts).pad_x(10).height(if horizontal { 28 } else { 24 }).round(9).hovers().hover_fill(t.greys.hover);
    let what = if horizontal { what } else { what.wide() };
    what.hover_ink(t.muted, t.ink_at(700))
        .does(Action::Group(group.id, GroupDo::Fold))
        .double(Action::Group(group.id, GroupDo::Rename))
        .menu(Action::Menu(Menu::Group(group.id)))
        .drags(Drag::Group(group.id), Cursor::Arrow)
}

/// A group in the column of pictures: its first letter.
pub fn group_short(cx: Cx, group: &Group) -> View {
    let t = cx.theme;
    let letter: String = group.name.chars().next().map_or(String::from("•"), |first| first.to_uppercase().collect());
    let parts = [text(&letter, 95, t.muted).semibold(), icon("chevron.down", 65, Weight::Bold, t.muted)];
    row(2, parts)
        .boxed()
        .size(metrics::ICON_TILE, 18)
        .fill(t.greys.tile)
        .hover_fill(t.greys.hover)
        .round(6)
        .does(Action::Group(group.id, GroupDo::Fold))
        .tip(&group.name)
}

pub fn folder_heading(cx: Cx, folder: &Folder, depth: i32) -> View {
    let t = cx.theme;
    let name = match (folder.live, folder.folded) {
        (true, _) => "dot.radiowaves.up.forward",
        (_, true) => "folder",
        _ => "folder.fill",
    };
    let arrow = icon(if folder.folded { "chevron.right" } else { "chevron.down" }, 85, Weight::Semibold, t.muted);
    let title = if cx.state.editing == Some((Field::FolderName, folder.id.0)) {
        controls::typed(cx, Field::FolderName, "Folder name", title_size(cx))
    } else {
        text(&folder.name, title_size(cx), t.muted).medium()
    };
    let glyph = icon(name, 120, Weight::Regular, space_colour(folder.colour).unwrap_or(t.muted));
    row(6, [arrow.width(10), glyph.width(15), title.grow()])
        .pad_left(10 + depth * 14)
        .pad_right(10)
        .height(row_height(cx))
        .wide()
        .round(9)
        .hover_fill(t.greys.hover)
        .hover_ink(t.muted, t.ink_at(700))
        .does(Action::Folder(folder.id, FolderDo::Fold))
        .menu(Action::Menu(Menu::Folder(folder.id)))
        .drags(Drag::Folder(folder.id), Cursor::Arrow)
}

/// A row that a live folder's feed brought.
pub fn feed_row(cx: Cx, entry: &Entry, depth: i32) -> View {
    let t = cx.theme;
    let glyph = icon("doc.text", 100, Weight::Regular, t.ink_at(750)).width(15);
    row(8, [glyph, text(&entry.title, title_size(cx), t.ink_at(750)).grow()])
        .pad_left(10 + depth * 14)
        .pad_right(10)
        .height(row_height(cx))
        .wide()
        .round(9)
        .hover_fill(t.greys.hover)
        .does(Action::Entry(List::Feed, entry.id, EntryDo::Open))
}

pub fn quiet(cx: Cx, name: &'static str, title: &str, act: Action) -> View {
    let t = cx.theme;
    let glyph = icon(name, 100, Weight::Medium, t.greys.faint).width(15);
    row(8, [glyph, text(title, title_size(cx), t.greys.faint).grow()])
        .pad_x(10)
        .height(row_height(cx))
        .wide()
        .round(9)
        .hover_fill(t.greys.hover)
        .hover_ink(t.greys.faint, t.ink_at(700))
        .does(act)
}

/// The rule between the pins and the rest, which clears the rest under the pointer.
pub fn keep_line(cx: Cx) -> View {
    let t = cx.theme;
    let clear = row(3, [icon("arrow.down", 80, Weight::Semibold, t.muted), text("Clear", 110, t.muted)]);
    let clear = clear
        .on_hover()
        .does(Action::Run("tabs.closeOthers"))
        .tip("Close the tabs under the line. Pins and groups stay.");
    row(6, [hairline(cx).grow(), clear]).pad_x(10).height(18).wide().hovers()
}

pub fn space_heading(cx: Cx, space: &Space) -> View {
    let t = cx.theme;
    let tint = spaces::tint(space).unwrap_or(t.muted);
    let glyph = icon(spaces::symbol(space.icon), 115, Weight::Medium, tint).width(16);
    row(8, [glyph, text(&space.name, 125, t.muted).semibold().grow()])
        .pad_x(10)
        .height(28)
        .wide()
        .does(Action::Menu(Menu::Space(space.id)))
        .double(Action::Space(space.id, SpaceDo::Rename))
}

pub fn bookmark_row(cx: Cx, entry: &Entry) -> View {
    let t = cx.theme;
    let ink = t.ink_at(750);
    let arrow = icon(if entry.open { "chevron.down" } else { "chevron.right" }, 80, Weight::Semibold, t.muted);
    let mut parts = Vec::new();
    if entry.folder {
        parts.push(arrow.width(8));
        parts.push(icon("folder", 110, Weight::Regular, t.muted).width(15));
    } else {
        parts.push(mark(cx, &entry.mark, 15, false));
    }
    parts.push(text(&entry.title, title_size(cx), ink).grow());
    let what = if entry.folder { EntryDo::Fold } else { EntryDo::Open };
    row(8, parts)
        .pad_left(10 + i32::from(entry.depth) * 14)
        .pad_right(10)
        .height(row_height(cx))
        .wide()
        .round(9)
        .hover_fill(t.greys.hover)
        .hover_ink(ink, t.ink)
        .does(Action::Entry(List::Bookmarks, entry.id, what))
        .menu(Action::Menu(Menu::More(List::Bookmarks, entry.id)))
}

/// The rows of an outline that no closed folder hides.
pub fn outline(entries: &[Entry]) -> impl Iterator<Item = &Entry> {
    let mut closed: Option<u8> = None;
    entries.iter().filter(move |entry| {
        if closed.is_some_and(|depth| entry.depth > depth) {
            return false;
        }
        closed = (entry.folder && !entry.open).then_some(entry.depth);
        true
    })
}

/// A video or a song that plays in a tab out of sight.
pub fn player_row(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let playing = tab.sound == Sound::Playing;
    let button = |name, tip: &str, act| {
        icon(name, 80, Weight::Semibold, t.muted)
            .boxed()
            .size(15, 15)
            .hover_fill(t.ink_at(70))
            .capsule()
            .tip(tip)
            .does(Action::Player(act))
    };
    let mut parts = alloc::vec![mark(cx, &tab.mark, 15, false), text(label(tab), title_size(cx), t.muted).grow()];
    if !playing {
        parts.push(button("xmark", "Put Away", PlayerDo::PutAway(tab.id)).on_hover());
    }
    parts.push(button(
        if playing { "pause.fill" } else { "play.fill" },
        if playing { "Pause" } else { "Play" },
        PlayerDo::Toggle(tab.id),
    ));
    boxed_row(cx, row(8, parts), row_height(cx)).does(Action::Player(PlayerDo::Show(tab.id)))
}

fn boxed_row(cx: Cx, parts: View, height: i32) -> View {
    let t = cx.theme;
    parts
        .pad_left(10)
        .pad_right(7)
        .height(height)
        .wide()
        .round(9)
        .hovers()
        .hover_fill(t.greys.hover)
        .border(t.hairline)
        .hover_ink(t.muted, t.ink_at(700))
}

pub fn music_row(cx: Cx) -> Option<View> {
    let (t, song) = (cx.theme, cx.model.song.as_ref()?);
    let cover = match song.cover {
        Some(image) => {
            View::new(Kind::Image { image, letter: String::new(), size: 32, colour: t.muted }).round(6).clipped()
        }
        None => {
            icon("music.note", 115, Weight::Medium, t.muted.at(700)).boxed().size(32, 32).fill(t.ink_at(70)).round(6)
        }
    };
    let button = |name, tip: &str, act| {
        icon(name, 90, Weight::Semibold, t.muted)
            .boxed()
            .size(20, 20)
            .hover_fill(t.ink_at(75))
            .capsule()
            .tip(tip)
            .does(Action::Player(act))
    };
    let toggle = if song.playing { ("pause.fill", "Pause") } else { ("play.fill", "Play") };
    let title = crate::view::scroll_across("song.title", text(&song.title, title_size(cx), t.muted).sways());
    let artist = crate::view::scroll_across("song.artist", text(&song.artist, 110, t.muted.at(800)).sways());
    let words = column(2, [title, artist]);
    let transport = row(
        1,
        [
            button("backward.fill", "Previous", PlayerDo::MusicPrevious),
            button(toggle.0, toggle.1, PlayerDo::MusicToggle),
            button("forward.fill", "Next", PlayerDo::MusicNext),
        ],
    );
    let away =
        icon("xmark", 75, Weight::Bold, t.muted).boxed().size(14, 14).fill(t.ground).border(t.hairline).capsule();
    let away = away.offset(5, -5).on_hover().does(Action::Player(PlayerDo::MusicPutAway));
    Some(boxed_row(cx, row(8, [cover, words.grow(), transport]), 44).over(Place::TOP_RIGHT, away))
}

pub fn agent_rows(cx: Cx) -> impl Iterator<Item = View> {
    let t = cx.theme;
    cx.model.agents.iter().map(move |session| {
        let glyph = icon("cursorarrow.rays", 120, Weight::Regular, if session.busy { t.accent } else { t.muted });
        let mut said = alloc::vec![text(&session.client, title_size(cx), t.muted)];
        if session.always {
            said.push(text("Always allowed", 100, t.muted.at(800)));
        }
        let height = row_height(cx) + if session.always { 12 } else { 0 };
        let stop =
            card_button(cx, "Stop", Action::Run("file.stopAgent")).tip("Disconnect it. Its tabs stay where they are.");
        boxed_row(cx, row(8, [glyph, column(0, said).grow(), stop]), height)
    })
}

pub fn card_button(cx: Cx, title: &str, act: Action) -> View {
    let t = cx.theme;
    text(title, 110, t.ink_at(800))
        .medium()
        .pad_x(7)
        .pad_y(2)
        .fill(t.ground)
        .border(t.hairline)
        .capsule()
        .hover_ink(t.ink_at(800), t.ink)
        .does(act)
}

pub fn update_words(update: Update) -> Option<(&'static str, &'static str, &'static str)> {
    match update {
        Update::None => None,
        Update::Available => Some((
            "Update available",
            "Install",
            "A new version of Search is out. Install fetches it; it starts at the next launch.",
        )),
        Update::Ready => Some((
            "Update ready",
            "Restart",
            "A new version of Search is ready. Restart to use it, or it starts the next time you open Search.",
        )),
    }
}

pub fn update_row(cx: Cx) -> Option<View> {
    let t = cx.theme;
    let (title, button, tip) = update_words(cx.model.update)?;
    let glyph = icon("arrow.down.circle", 120, Weight::Regular, t.muted);
    let hide = cross(cx, "Hide", Action::Hide(Panel::UpdateNotice)).on_hover();
    let parts =
        [glyph, text(title, title_size(cx), t.muted).grow(), hide, card_button(cx, button, Action::Run("app.update"))];
    Some(boxed_row(cx, row(8, parts), row_height(cx)).tip(tip))
}

pub fn fetch_door(cx: Cx) -> View {
    let t = cx.theme;
    let going = cx.model.downloads.iter().find(|one| one.state == crate::model::Fetch::Downloading);
    let inside = match going {
        Some(one) => controls::ring(12, one.done, t.ink_at(700)),
        None => icon("arrow.down.circle", 120, Weight::Medium, t.greys.muted),
    };
    inside
        .boxed()
        .size(26, 26)
        .hover_fill(t.greys.hover)
        .round(8)
        .tip("Downloads")
        .does(Action::Show(Panel::Downloads))
        .key(Key::new("downloads"))
}

pub fn profile_badge(cx: Cx) -> View {
    let t = cx.theme;
    let letter: String =
        cx.model.profile.chars().next().map_or(String::from("P"), |first| first.to_uppercase().collect());
    let badge = text(&letter, 105, t.muted).semibold().boxed().size(17, 17).border(t.muted.at(600)).capsule();
    badge.boxed().size(26, 26).hover_fill(t.hover).round(8).tip(&cx.model.profile).does(Action::Menu(Menu::Profile))
}

pub fn foot(cx: Cx, vertical: bool) -> View {
    let state = cx.state;
    let open = |panel| state.shows(panel);
    let mut parts =
        alloc::vec![door(cx, "slider.horizontal.3", open(Panel::Settings), "Settings", Action::Show(Panel::Settings))];
    if !cx.model.profile.is_empty() {
        parts.push(profile_badge(cx));
    }
    let kept = if cx.model.bookmarked { "bookmark.fill" } else { "bookmark" };
    parts.push(door(cx, kept, open(Panel::Bookmarks), "Bookmarks", Action::Show(Panel::BookmarksMenu)));
    if !cx.model.list(List::Extensions).is_empty() {
        let shown = open(Panel::ExtensionMenu);
        parts.push(door(cx, "puzzlepiece.extension", shown, "Extensions", Action::Show(Panel::ExtensionMenu)));
    }
    parts.push(fetch_door(cx));
    if cx.model.spaces.len() > 1 {
        parts.extend((!vertical).then(spacer));
        let buttons = spaces::buttons(cx, vertical);
        parts.push(if vertical { buttons } else { crate::view::scroll_across("foot.spaces", buttons) });
    }
    if vertical {
        controls::centred_column(2, parts).wide().pad_bottom(8)
    } else {
        row(2, parts).wide().pad_x(10).pad_bottom(10)
    }
}

pub fn helm(cx: Cx) -> View {
    let model = cx.model;
    let loading = model.active().is_some_and(|tab| tab.loading);
    let around = if loading { ("xmark", "Stop") } else { ("arrow.clockwise", "Reload Page") };
    let back = door(cx, "chevron.left", false, "Back", Action::Run("tabs.back")).menu(Action::Show(Panel::BackHistory));
    let forward = door(cx, "chevron.right", false, "Forward", Action::Run("tabs.forward"));
    row(
        4,
        [
            back.dim_unless(model.can_back, 500),
            forward.dim_unless(model.can_forward, 500).menu(Action::Show(Panel::ForwardHistory)),
            door(cx, around.0, false, around.1, Action::Run("view.reload")).dim_unless(model.active().is_some(), 500),
        ],
    )
}

/// The rows of the space in front, in the order Search draws them.
pub fn rows(cx: Cx) -> Vec<View> {
    let model = cx.model;
    let live = |tab: &Tab| tab.id == model.active && !cx.state.shows(Panel::NewSpace);
    let mut out = Vec::new();
    let squares: Vec<&Tab> = model.tabs.iter().filter(|tab| tab.pin == Pin::Square).collect();
    if !squares.is_empty() {
        let side = if roomy(cx) { 44 } else { metrics::PIN_SQUARE };
        let tiles = squares.iter().map(|tab| pin_square(cx, tab, live(tab), side, side));
        out.push(crate::view::flow(Align::Start, metrics::PIN_GAP, tiles).wide().margin(0, 0, 6, 0));
    }
    if cx.state.on("bookmarks.side") {
        out.extend(outline(model.list(List::Bookmarks)).map(|entry| bookmark_row(cx, entry)));
        out.push(hairline(cx).margin(6, 10, 6, 10));
    }
    if model.spaces.len() > 1 {
        out.extend(model.space().map(|space| space_heading(cx, space)));
    }
    let mut pins = false;
    for folder in &model.folders {
        pins = true;
        out.push(folder_heading(cx, folder, 0).key(Key::of("folder", u64::from(folder.id.0))));
        if folder.live && !folder.folded {
            out.extend(
                model
                    .list(List::Feed)
                    .iter()
                    .map(|entry| feed_row(cx, entry, 1).comes(Key::of("feed", u64::from(entry.id.0)), Enter::Fade)),
            );
        }
        let inside = model.tabs.iter().filter(|tab| tab.pin == Pin::Row && tab.folder == Some(folder.id));
        out.extend(inside.filter(|tab| !folder.folded || live(tab)).map(|tab| tab_row(cx, tab, live(tab), 1)));
    }
    for tab in model.tabs.iter().filter(|tab| tab.pin == Pin::Row && tab.folder.is_none()) {
        pins = true;
        out.push(tab_row(cx, tab, live(tab), 0));
    }
    if pins {
        out.push(keep_line(cx).comes(Key::new("keep"), Enter::Fade));
    }
    let loose = |tab: &&Tab| tab.pin == Pin::None && model.groups.iter().all(|group| tab.group != Some(group.id));
    for group in &model.groups {
        let inside = model.tabs.iter().filter(|tab| tab.pin == Pin::None && tab.group == Some(group.id));
        let mut parts = alloc::vec![group_heading(cx, group, false)];
        parts.extend(inside.filter(|tab| !group.folded || live(tab)).map(|tab| tab_row(cx, tab, live(tab), 0)));
        let band = column(2, parts).wide().pad(4).margin(0, 0, 4, 0).round(11);
        let tint = space_colour(group.colour)
            .map_or(cx.theme.greys.tile, |tint| tint.at(if cx.theme.dark { 200 } else { 110 }));
        out.push(band.fill(tint).comes(Key::of("group", u64::from(group.id.0)), Enter::Fade));
    }
    for tab in model.tabs.iter().filter(loose) {
        match model.beside(tab.id) {
            Some(pair) if pair.tabs.first() == Some(&tab.id) => out.push(split::item(cx, pair, true)),
            Some(_) => {}
            None => out.push(tab_row(cx, tab, live(tab), 0)),
        }
    }
    out.push(quiet(cx, "plus", "New tab", Action::Run("file.newTab")).key(Key::new("new.tab")));
    out
}

/// The wash a space lays over its column.
pub fn space_wash(cx: Cx) -> Option<crate::view::Fill> {
    let space = cx.model.space()?;
    let share = [90, 160, 260].get(usize::from(space.strength)).copied().unwrap_or(160);
    match space.look {
        Look::Plain => None,
        Look::Colour(at) => space_colour(at).map(|tint| tint.at(share).into()),
        Look::Gradient(at, angle) => spaces::gradient(at).map(|(from, to)| crate::view::Fill::Gradient {
            from: from.at(share),
            to: to.at(share),
            angle,
        }),
    }
}

/// The whole column. `lights` is the room the window's own buttons take at its top.
pub fn sidebar(cx: Cx, lights: i32) -> View {
    let state = cx.state;
    let top = row(
        0,
        [
            empty().width(lights),
            helm(cx),
            spacer(),
            door(cx, "sidebar.left", false, "Hide Sidebar", Action::Run("view.fold")),
        ],
    );
    let body = if state.shows(Panel::NewSpace) {
        column(0, [spacer(), spaces::new_space_card(cx), spacer(), spacer()]).wide().tall()
    } else {
        let page = scroll("tabs", column(2, rows(cx)).wide().pad_top(4))
            .wide()
            .tall()
            .comes(Key::of("space", u64::from(cx.model.space.0)), Enter::Turn(0));
        stack(Place::TOP_LEFT, [page]).wide().tall().clipped()
    };
    let mut parts = alloc::vec![
        top.height(metrics::STRIP).pad_right(10).wide().drags(Drag::Window, Cursor::Arrow),
        body.pad_x(10).grow(),
    ];
    let extra =
        agent_rows(cx).chain(playing(cx).map(|tab| player_row(cx, tab))).chain(music_row(cx)).chain(update_row(cx));
    parts.extend((0u64..).zip(extra).map(|(at, one)| one.margin(6, 10, 0, 10).comes(Key::of("row", at), Enter::Fade)));
    parts.push(foot(cx, false).margin(8, 0, 0, 0));
    let edge = empty().width(5).tall().drags(Drag::SidebarEdge, Cursor::ResizeAcross);
    let column = column(0, parts).width(state.sidebar_width).tall();
    let washed = stack(Place::TOP_LEFT, [empty().wide().tall(), column]);
    let washed = match space_wash(cx) {
        Some(wash) => stack(Place::TOP_LEFT, [empty().wide().tall().fill(wash), washed]),
        None => washed,
    };
    washed.width(state.sidebar_width).tall().over(Place::RIGHT, edge)
}

fn playing(cx: Cx<'_>) -> impl Iterator<Item = &Tab> {
    let active = cx.model.active;
    cx.model.tabs.iter().filter(move |tab| tab.sound == Sound::Playing && tab.id != active)
}

/// One tab in the narrow column of pictures.
pub fn icon_tile(cx: Cx, tab: &Tab, live: bool) -> View {
    let (t, g) = (cx.theme, cx.theme.greys);
    let side = metrics::ICON_TILE;
    let what = tab_mark(cx, tab, 16).boxed().size(side, side).round(9).hovers();
    let what = if live { what.fill(g.pin_live).glides(Key::new("live")) } else { what.hover_fill(g.hover) };
    let close =
        icon("xmark", 65, Weight::Bold, t.muted).boxed().size(13, 13).fill(t.ground).border(t.hairline).capsule();
    let close = close.offset(-3, -3).on_hover().does(Action::Tab(tab.id, TabDo::Close));
    let live_dot = tab.recording || tab.camera == Device::Active || tab.microphone == Device::Active;
    let dot = live_dot.then(|| {
        let tint = if tab.recording {
            t.danger
        } else if tab.camera == Device::Active {
            Rgba::hex(0x34c759)
        } else {
            Rgba::hex(0xff9500)
        };
        empty().size(6, 6).fill(tint).border(t.ground).capsule().offset(-4, 4)
    });
    let dot = dot.or_else(|| tab.peek.as_ref().map(|peek| badge(cx, peek, 12))).or_else(|| unread(tab.unread, 16));
    acts(what, tab)
        .gives()
        .comes(tab_key(tab), Enter::Scale(800, Place::CENTRE))
        .over(Place::TOP_LEFT, close)
        .over_maybe(Place::TOP_RIGHT, dot)
        .over_maybe(Place::BOTTOM_RIGHT, speaker(cx, tab, 13))
        .tip(label(tab))
}

/// The column of pictures alone.
pub fn icon_column(cx: Cx, lights: i32) -> View {
    let model = cx.model;
    let live = |tab: &Tab| tab.id == model.active;
    let mut tiles: Vec<View> =
        model.tabs.iter().filter(|tab| tab.pin != Pin::None).map(|tab| icon_tile(cx, tab, live(tab))).collect();
    if !tiles.is_empty() {
        tiles.push(hairline(cx).margin(4, 4, 4, 4));
    }
    for group in &model.groups {
        tiles.push(group_short(cx, group));
        let inside =
            model.tabs.iter().filter(|tab| tab.pin == Pin::None && tab.group == Some(group.id) && !group.folded);
        let inside: Vec<View> = inside.map(|tab| icon_tile(cx, tab, live(tab))).collect();
        let bracket = empty().width(2).tall().fill(cx.theme.ink_at(180)).capsule().offset(-6, 0);
        tiles.push(column(2, inside).over(Place::LEFT, bracket));
    }
    let loose = model.tabs.iter().filter(|tab| tab.pin == Pin::None && tab.group.is_none());
    tiles.extend(loose.map(|tab| icon_tile(cx, tab, live(tab))));
    let plus = icon("plus", 110, Weight::Medium, cx.theme.greys.faint).boxed().size(32, 32).round(9);
    tiles.push(plus.hover_fill(cx.theme.greys.hover).tip("New Tab").does(Action::Run("file.newTab")));
    let tabs = controls::centred_column(2, tiles).wide();
    column(0, [empty().height(lights), scroll("tiles", tabs).grow().wide(), foot(cx, true)])
        .width(metrics::ICON_COLUMN)
        .tall()
}

pub fn folder_peek(cx: Cx, name: &str, tabs: &[&Tab]) -> View {
    let t = cx.theme;
    let rows = tabs.iter().take(12).map(|tab| {
        let parts = [mark(cx, &tab.mark, 15, tab.asleep), text(label(tab), 120, t.ink).grow()];
        row(8, parts).pad_x(8).height(26).wide().round(6).hover_fill(t.hover).does(Action::Tab(tab.id, TabDo::Select))
    });
    let mut parts = alloc::vec![text(name, 110, t.muted).medium().margin(0, 8, 2, 8)];
    parts.extend(rows);
    controls::raised(cx, column(2, parts).pad(6).width(240), 10, shadow(140, 16, 6))
}

/// The sites of a new tab laid out four across.
pub fn site_grid(cx: Cx) -> View {
    let t = cx.theme;
    let sites = cx.model.list(List::NewTabs).iter().map(|entry| {
        let site = text(&entry.title, 120, t.muted).centred().pad_x(10).height(50).wide().border(t.hairline).round(14);
        site.hover_fill(t.hover).does(Action::Entry(List::NewTabs, entry.id, EntryDo::Open))
    });
    grid(Columns::Count(4), 8, sites).width(metrics::FIELD_WIDTH)
}
