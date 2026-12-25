//! The tabs across the top.
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{self, cross, door, tab_mark, upright};
use super::{Cx, omnibox, sidebar, spaces, split};
use crate::action::{Action, Drag, Panel, TabDo};
use crate::canvas::Weight;
use crate::model::{Pin, Tab};
use crate::motion::{Enter, Key};
use crate::theme::{metrics, shadow, space_colour};
use crate::view::{Cursor, Place, View, empty, icon, row, scroll_across, spacer, stack};

const BAND: i32 = 30;

pub fn pin_line(cx: Cx) -> View {
    empty().size(1, 20).fill(cx.theme.hairline).margin(0, 5, 0, 5)
}

/// How wide each loose tab is, given the room and how many share it.
pub fn tab_width(room: i32, tabs: usize) -> i32 {
    let tabs = i32::try_from(tabs).unwrap_or(i32::MAX).max(1);
    (room / tabs).saturating_sub(metrics::TAB_GAP).clamp(metrics::TAB_MIN_WIDTH, metrics::TAB_WIDTH)
}

pub fn tab_pill(cx: Cx, tab: &Tab, live: bool, width: i32) -> View {
    let (t, g) = (cx.theme, cx.theme.greys);
    let (rest, lit) = sidebar::inks(cx, live);
    let compact = width < 60;
    let pinned = tab.pin != Pin::None;
    let picture = tab_mark(cx, tab, if pinned { 16 } else { metrics::TAB_MARK })
        .over_maybe(Place::BOTTOM_RIGHT, sidebar::speaker(cx, tab, 11));
    let line = if pinned || compact {
        picture.boxed().size(if pinned { metrics::PIN_WIDTH } else { width }, 28)
    } else {
        let mut parts = alloc::vec![picture];
        parts.extend(sidebar::signs(cx, tab));
        parts.push(sidebar::title_or_field(cx, tab, 125, if tab.asleep { rest.at(450) } else { rest }).grow());
        parts.push(cross(cx, "Close Tab", Action::Tab(tab.id, TabDo::Close)).on_hover());
        row(metrics::TAB_SPACING, parts)
            .pad_left(metrics::TAB_LEAD)
            .pad_right(metrics::TAB_TRAIL)
            .width(width)
            .height(28)
    };
    let line = line.round(9).hovers().hover_ink(rest, lit).tip(controls::label(tab));
    let share = i32::from(tab.read.min(1000));
    let line = if live {
        let read = (share > 0 && !compact && !pinned)
            .then(|| empty().size(width.saturating_mul(share) / 1000, 2).fill(t.ink_at(120)));
        line.fill(g.wash).glides(Key::new("live")).clipped().over_maybe(Place::BOTTOM_LEFT, read)
    } else {
        line.hover_fill(g.hover)
    };
    let line = if cx.state.picked.contains(&tab.id) { line.border(t.ink_at(350)) } else { line };
    sidebar::acts(line, tab).gives().comes(sidebar::tab_key(tab), Enter::Scale(900, Place::LEFT))
}

/// The strip. `lights` is the room for the window's own buttons, `width` that of the window.
pub fn tab_bar(cx: Cx, width: i32, lights: i32) -> View {
    let (model, state, t) = (cx.model, cx.state, cx.theme);
    let live = |tab: &Tab| tab.id == model.active;
    let loose = model.tabs.iter().filter(|tab| tab.pin == Pin::None).count();
    let pins = model.tabs.len().saturating_sub(loose);
    let taken = lights + 360 + i32::try_from(pins).unwrap_or(0).saturating_mul(metrics::PIN_WIDTH + metrics::TAB_GAP);
    let each = tab_width((width - taken).max(0), loose);
    let mut run: Vec<View> =
        model.tabs.iter().filter(|tab| tab.pin != Pin::None).map(|tab| tab_pill(cx, tab, live(tab), each)).collect();
    if !run.is_empty() {
        run.push(pin_line(cx));
    }
    for group in &model.groups {
        let inside = model.tabs.iter().filter(|tab| tab.pin == Pin::None && tab.group == Some(group.id));
        let mut parts = alloc::vec![sidebar::group_heading(cx, group, true)];
        parts.extend(inside.filter(|tab| !group.folded || live(tab)).map(|tab| tab_pill(cx, tab, live(tab), each)));
        let tint = space_colour(group.colour).map_or(t.greys.tile, |tint| tint.at(if t.dark { 200 } else { 110 }));
        run.push(
            row(metrics::TAB_GAP, parts)
                .fill(tint)
                .round(9)
                .height(28)
                .margin(0, 4, 0, 0)
                .comes(Key::of("group", u64::from(group.id.0)), Enter::Fade),
        );
    }
    for tab in model
        .tabs
        .iter()
        .filter(|tab| tab.pin == Pin::None && model.groups.iter().all(|group| tab.group != Some(group.id)))
    {
        match model.beside(tab.id) {
            Some(pair) if pair.tabs.first() == Some(&tab.id) => run.push(split::item(cx, pair, false)),
            Some(_) => {}
            None => run.push(tab_pill(cx, tab, live(tab), each)),
        }
    }
    let middle = if state.shows(Panel::NewSpace) {
        spaces::new_space_inline(cx)
    } else {
        scroll_across("strip", row(metrics::TAB_GAP, run).height(BAND))
    };
    let plus = icon("plus", 100, Weight::Medium, t.muted).boxed().size(29, 27).round(9).hover_fill(t.hover);
    let mut end = Vec::new();
    end.extend(update_pill(cx));
    end.push(sidebar::helm(cx).margin(0, 8, 0, 0));
    end.push(door(
        cx,
        if model.bookmarked { "bookmark.fill" } else { "bookmark" },
        false,
        "Bookmarks",
        Action::Show(Panel::BookmarksMenu),
    ));
    end.push(sidebar::fetch_door(cx));
    if !model.list(crate::action::List::Extensions).is_empty() {
        end.push(door(cx, "puzzlepiece.extension", false, "Extensions", Action::Show(Panel::ExtensionMenu)));
    }
    end.push(door(cx, "slider.horizontal.3", state.shows(Panel::Settings), "Settings", Action::Show(Panel::Settings)));
    if model.spaces.len() > 1 {
        end.push(upright(cx).height(20).margin(0, 4, 0, 4));
        end.push(spaces::buttons(cx, false));
    }
    let strip = row(
        metrics::TAB_GAP,
        [middle, plus.tip("New Tab").does(Action::Run("file.newTab")), spacer(), row(metrics::TAB_GAP, end)],
    );
    let height = if state.on("tabs.compact") { metrics::STRIP_COMPACT } else { metrics::STRIP };
    let strip = strip.pad_left(lights).pad_right(12).height(height).wide().drags(Drag::Window, Cursor::Arrow);
    match sidebar::space_wash(cx) {
        Some(wash) => stack(Place::TOP_LEFT, [empty().wide().tall().fill(wash), strip]).height(height).wide(),
        None => strip,
    }
}

fn update_pill(cx: Cx) -> Option<View> {
    let (t, (title, button, tip)) = (cx.theme, sidebar::update_words(cx.model.update)?);
    let parts = [
        icon("arrow.down.circle", 110, Weight::Medium, t.muted),
        crate::view::text(title, 120, t.muted),
        sidebar::card_button(cx, button, Action::Run("app.update")),
    ];
    Some(row(6, parts).pad_x(8).height(26).border(t.hairline).round(9).tip(tip))
}

/// The bar over the page with the address in it.
pub fn toolbar(cx: Cx) -> View {
    let t = cx.theme;
    let menu = door(
        cx,
        "slider.horizontal.3",
        cx.state.shows(Panel::SiteCard),
        "Site Information",
        Action::Show(Panel::SiteCard),
    );
    let field = omnibox::address_line(cx).max_width(metrics::FIELD_WIDTH).wide();
    let parts = [sidebar::helm(cx), spacer(), field, spacer(), menu];
    row(8, parts).pad_x(8).height(40).wide().fill(t.ground).shadow(shadow(0, 0, 0))
}

/// The title a window goes by.
pub fn window_title(cx: Cx) -> String {
    match cx.model.active() {
        Some(tab) if tab.private => String::from("Private Tab"),
        Some(tab) => String::from(controls::label(tab)),
        None => String::from("Search"),
    }
}
