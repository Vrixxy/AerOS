//! Pages side by side, their controls, the marks a dragged tab leaves, and the tab switcher.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{self, cross, door, drop_mark, label, mark, tab_mark, upright};
use super::{Cx, omnibox, sidebar};
use crate::action::{Action, Ask, Drag, Reply, SplitDo, TabDo, TabId};
use crate::canvas::{Font, Weight};
use crate::geom::Rgba;
use crate::model::{Question, Split, Tab};
use crate::motion::{Enter, Key};
use crate::theme::shadow;
use crate::view::{
    Columns, Cursor, Fill, Kind, Place, View, column, empty, grid, icon, row, scroll, spacer, spans, stack, text, words,
};

fn tabs<'a>(cx: Cx<'a>, split: &'a Split) -> impl Iterator<Item = &'a Tab> {
    split.tabs.iter().take(4).filter_map(move |id| cx.model.tab(*id))
}

/// The tabs of a split as one row of the list, each a half of it.
pub fn item(cx: Cx, split: &Split, side: bool) -> View {
    let t = cx.theme;
    let mut parts = Vec::new();
    for tab in tabs(cx, split) {
        let live = tab.id == cx.model.active;
        let (rest, lit) = sidebar::inks(cx, live);
        if !parts.is_empty() {
            parts.push(empty().size(1, 16).fill(t.hairline));
        }
        let close = cross(cx, "Close Tab", Action::Tab(tab.id, TabDo::Close)).on_hover();
        let half = row(6, [tab_mark(cx, tab, 15), text(label(tab), 125, rest).grow(), close])
            .pad_x(8)
            .height(24)
            .round(7)
            .hovers();
        let half = if live { half.fill(t.greys.pin_live) } else { half.hover_fill(t.greys.hover) };
        let half = sidebar::acts(half.hover_ink(rest, lit), tab);
        parts.push(if side { half.grow() } else { half.width(150) });
    }
    let line = row(2, parts).pad(2).round(9).fill(t.greys.wash).height(28);
    if side { line.wide() } else { line }
}

/// The little map of how a split's pages lie.
pub fn map(cx: Cx, split: &Split) -> View {
    let tiles = split.tabs.iter().take(4).map(|id| {
        let on = *id == cx.model.active;
        empty().fill(cx.theme.ink_at(if on { 700 } else { 250 })).round(2).grow().tall().wide()
    });
    if split.rows { column(1, tiles).size(16, 12) } else { row(1, tiles).size(16, 12) }
}

pub fn pane_controls(cx: Cx, tab: &Tab) -> View {
    let act = |what| Action::Split(what);
    let doors = [
        door(cx, "chevron.left", false, "Move Left", act(SplitDo::Swap)),
        door(cx, "chevron.right", false, "Move Right", act(SplitDo::Swap)),
        door(
            cx,
            "rectangle.portrait.and.arrow.right",
            false,
            "Remove from Split View",
            Action::Tab(tab.id, TabDo::LeaveSplit),
        ),
        door(cx, "xmark", false, "Close Tab", act(SplitDo::Close(tab.id))),
    ];
    row(0, doors)
        .pad_x(4)
        .pad_y(2)
        .fill(Fill::Glass(cx.theme.ground))
        .border(cx.theme.hairline)
        .capsule()
        .shadow(shadow(120, 6, 2))
        .solid()
}

pub fn pane_toolbar(cx: Cx, tab: &Tab) -> View {
    let reload = if tab.loading { ("xmark", "Stop") } else { ("arrow.clockwise", "Reload Page") };
    let address =
        row(0, [spacer(), omnibox::at_rest(cx, tab, 120), spacer()]).pad_x(10).height(26).fill(cx.theme.wash).round(8);
    let parts = [
        door(cx, "chevron.left", false, "Back", Action::Split(SplitDo::Back(tab.id))),
        door(cx, "chevron.right", false, "Forward", Action::Split(SplitDo::Forward(tab.id))),
        door(cx, reload.0, false, reload.1, Action::Split(SplitDo::Reload(tab.id))),
        address.grow().does(Action::Tab(tab.id, TabDo::SiteInformation)),
        door(cx, "xmark", false, "Close Tab", Action::Split(SplitDo::Close(tab.id))),
    ];
    row(2, parts).pad_x(8).height(40).wide().fill(cx.theme.ground)
}

/// Where pages stand: `page` draws one tab's, the rest is the split around them.
pub fn stage(cx: Cx, split: &Split, page: impl Fn(&Tab) -> View) -> View {
    let t = cx.theme;
    let two = split.tabs.len() == 2;
    let share = i32::from(split.share.clamp(200, 800));
    let mut parts = Vec::new();
    for (at, tab) in tabs(cx, split).enumerate() {
        if at > 0 {
            let cursor = if split.rows { Cursor::ResizeDown } else { Cursor::ResizeAcross };
            let edge = if split.rows { empty().height(8).wide() } else { empty().width(8).tall() };
            parts.push(edge.drags(Drag::SplitEdge, cursor).double(Action::Split(SplitDo::Even)));
        }
        let live = tab.id == cx.model.active;
        let mut pane = Vec::new();
        if cx.state.on("address.paneToolbars") {
            pane.push(pane_toolbar(cx, tab));
        }
        pane.push(page(tab).wide().grow());
        let pane = column(0, pane).wide().tall().fill(t.ground).round(10).clipped().hovers();
        let pane = pane.border(if live { t.ink_at(250) } else { t.hairline });
        let pane = pane.over(Place::TOP, pane_controls(cx, tab).offset(0, 8).on_hover());
        let weight = if two && at == 0 {
            share
        } else if two {
            1000 - share
        } else {
            1
        };
        parts.push(pane.key(Key::of("pane", u64::from(tab.id.0))).share(weight));
    }
    if split.rows { column(0, parts).wide().tall() } else { row(0, parts).wide().tall() }
}

/// The half of the page a dragged tab would take, on `edge` of it.
pub fn drop_hint(cx: Cx, tab: &Tab, edge: Place) -> View {
    let name = row(7, [mark(cx, &tab.mark, 14, false), text(label(tab), 125, cx.theme.ink).medium()]);
    let hint = drop_mark(&cx.theme, name, true).pad(0);
    let halves = |first: View, second: View, down: bool| {
        if down {
            column(8, [first.grow().wide(), second.grow().wide()])
        } else {
            row(8, [first.grow().tall(), second.grow().tall()])
        }
    };
    let (rest, down) = (empty(), edge == Place::TOP || edge == Place::BOTTOM);
    let first = edge == Place::TOP || edge == Place::LEFT;
    let both = if first { halves(hint, rest, down) } else { halves(rest, hint, down) };
    both.wide().tall().pad(8)
}

/// The card that follows the pointer while tabs are dragged.
pub fn drag_preview(cx: Cx, tabs: &[&Tab]) -> View {
    let t = cx.theme;
    let name = tabs.first().map_or("Page", |tab| label(tab));
    let count = tabs.len().saturating_sub(1);
    let mut parts = Vec::new();
    parts.extend(tabs.first().map(|tab| mark(cx, &tab.mark, 15, false)));
    parts.push(text(name, 125, t.ink));
    if count > 0 {
        parts.push(text(&format!("+{count}"), 110, t.muted));
    }
    row(8, parts)
        .pad_x(10)
        .height(30)
        .max_width(220)
        .fill(t.ground)
        .border(t.hairline)
        .round(9)
        .shadow(shadow(180, 12, 4))
}

/// The empty half of a new split: a field, and the tabs that could fill it.
pub fn chooser(cx: Cx) -> View {
    let t = cx.theme;
    let rows = cx.model.tabs.iter().filter(|tab| cx.model.beside(tab.id).is_none()).take(8).map(|tab| {
        let parts = [mark(cx, &tab.mark, 15, tab.asleep), text(label(tab), 125, t.ink).grow()];
        let line = row(9, parts).pad_x(10).height(30).wide().round(8).hover_fill(t.hover);
        line.does(Action::Tab(tab.id, TabDo::OpenInSplit))
    });
    let rows: Vec<View> = rows.collect();
    let field = omnibox::address_field(cx, crate::action::Field::Address, "Search or enter address", None, false);
    let mut parts = alloc::vec![field];
    if !rows.is_empty() {
        parts.push(column(6, [text("Or bring in an open tab", 115, t.muted).pad_x(10), column(1, rows).wide()]).wide());
    }
    stack(Place::CENTRE, [column(18, parts).width(380)]).wide().tall().pad_x(20)
}

/// What a page's own dialog says, over its half alone.
pub fn pane_question(cx: Cx, question: &Question) -> View {
    let t = cx.theme;
    let host = if question.about.is_empty() { "This page says" } else { &question.about };
    let choice = |title: &str, strong: bool, reply| {
        let button = text(title, 120, if strong { t.ground } else { t.ink }).medium().pad_x(14).pad_y(6).capsule();
        let button = if strong { button.fill(t.ink) } else { button.fill(t.wash).hover_fill(t.hover) };
        button.does(Action::Answer(Ask::Dialog, reply))
    };
    let ok = question.choices.first().map_or("OK", String::as_str);
    let keys = [spacer(), choice("Cancel", false, Reply::No), choice(ok, true, Reply::Yes)];
    let card = column(
        12,
        [text(host, 130, t.ink).semibold(), words(&question.text, 125, t.ink_at(850)).lines(12), row(8, keys).wide()],
    );
    let card = controls::raised(cx, card.pad(18).width(380), 14, shadow(180, 24, 10)).margin(56, 12, 0, 12);
    stack(Place::TOP, [card]).wide().tall().fill(t.ground.at(620)).solid()
}

/// Shown while a tab rests on another, which would join them.
pub fn merge_hint(cx: Cx, tab: &Tab, onto: &Tab) -> View {
    let t = cx.theme;
    let half = |tab: &Tab| row(7, [mark(cx, &tab.mark, 14, false), text(label(tab), 120, t.ink).max_width(140)]);
    let parts =
        [icon("rectangle.split.2x1", 120, Weight::Medium, t.accent), half(onto), upright(cx).height(14), half(tab)];
    row(8, parts).pad_x(12).height(34).fill(t.ground).border_of(t.accent, 1).round(10).shadow(shadow(140, 14, 5))
}

/// Tabs offered in place of opening a page a second time.
pub fn tab_offers(cx: Cx, tabs: &[&Tab]) -> View {
    let t = cx.theme;
    let rows = tabs.iter().map(|tab| {
        let parts =
            [mark(cx, &tab.mark, 15, false), text(label(tab), 125, t.ink).grow(), text("Switch to Tab", 110, t.muted)];
        row(9, parts).pad_x(10).height(30).wide().round(8).hover_fill(t.hover).does(Action::Tab(tab.id, TabDo::Select))
    });
    controls::raised(cx, column(1, rows).pad(6).width(320), 12, shadow(120, 18, 6))
}

pub fn picture(cx: Cx, tab: &Tab, width: i32, height: i32) -> View {
    let t = cx.theme;
    let inside = match tab.picture {
        Some(image) => View::new(Kind::Image { image, letter: tab.mark.letter.clone(), size: width, colour: t.muted })
            .size(width, height),
        None => mark(cx, &tab.mark, 28, tab.asleep).boxed().size(width, height).fill(t.wash),
    };
    inside.round(5).clipped()
}

/// The pages held under ⌃Tab.
pub fn switcher(cx: Cx, picked: TabId) -> View {
    let t = cx.theme;
    let cards = cx.model.tabs.iter().take(25).map(|tab| {
        let partner = cx
            .model
            .beside(tab.id)
            .and_then(|pair| pair.tabs.iter().find(|other| **other != tab.id))
            .and_then(|id| cx.model.tab(*id));
        let name =
            partner.map_or_else(|| String::from(label(tab)), |other| format!("{} · {}", label(tab), label(other)));
        let caption = row(6, [mark(cx, &tab.mark, 14, tab.asleep), text(&name, 115, t.ink).grow()]).width(150);
        let card =
            column(7, [picture(cx, tab, 150, 94), caption]).pad(8).round(9).does(Action::Tab(tab.id, TabDo::Select));
        let card = card.middle(Action::Tab(tab.id, TabDo::Close));
        if tab.id == picked {
            card.fill(t.wash).glides(Key::new("switcher.live")).border(t.ink_at(300))
        } else {
            card.hover_fill(t.hover)
        }
    });
    let keys = [("W", "Close"), ("R", "Reload"), ("M", "Mute"), ("O", "Open in Search")].map(|(key, what)| {
        spans([(&format!("⌃{key} "), Font::new(105).weight(Weight::Medium), t.ink), (what, Font::new(105), t.muted)])
            .lines(1)
    });
    let count = cx.model.tabs.len().clamp(1, 5);
    let body = scroll("switcher", grid(Columns::Count(u16::try_from(count).unwrap_or(1)), 8, cards)).max_height(460);
    let panel = column(10, [body, row(14, keys).pad_x(8)]);
    let panel = controls::raised(cx, panel.pad(12), 12, shadow(200, 34, 14));
    let panel = panel.comes(Key::new("switcher.panel"), Enter::Scale(970, Place::CENTRE));
    stack(Place::CENTRE, [panel])
        .wide()
        .tall()
        .fill(Rgba::BLACK.at(120))
        .does(Action::Hide(crate::action::Panel::Switcher))
}
