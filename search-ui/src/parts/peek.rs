//! Pages looked at over another page, every such page at once, and what pins show at a glance.
use alloc::string::String;
use alloc::vec::Vec;

use super::Cx;
use super::controls::{count, label, mark, raised};
use super::split::picture;
use crate::action::{Action, PeekDo};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::model::{Sound, Tab};
use crate::motion::{Enter, Key};
use crate::theme::shadow;
use crate::view::{Columns, Kind, Place, View, column, empty, grid, icon, row, row_at, scroll, spacer, stack, text};

fn knob(cx: Cx, name: &'static str, tip: &str, what: PeekDo) -> View {
    let t = cx.theme;
    let round = icon(name, 110, Weight::Semibold, t.ink).boxed().size(28, 28).fill(t.ground).hover_fill(t.hover);
    round.border(t.hairline).capsule().tip(tip).does(Action::Peek(what))
}

/// A page in front of the page, with its buttons beside it.
pub fn layer(cx: Cx, tab: &Tab, page: View) -> View {
    let t = cx.theme;
    let mut knobs = alloc::vec![
        knob(cx, "xmark", "Close (esc)", PeekDo::Close),
        knob(cx, "arrow.up.left.and.arrow.down.right", "Open as a tab (⌘O or ⌘↩)", PeekDo::OpenAsTab),
        knob(cx, "rectangle.split.2x1", "Keep beside this page (⌥⌘↩)", PeekDo::KeepBeside),
    ];
    if cx.model.peeks.len() > 1 {
        knobs.push(knob(cx, "rectangle.3.group", "Every peek (Mission Control)", PeekDo::Mission));
    }
    let inside = if tab.loading { skeleton(cx) } else { page };
    let live =
        inside.wide().tall().fill(t.ground).border(t.hairline).round(12).clipped().shadow(shadow(250, 30, 10)).solid();
    let body = row_at(crate::view::Align::Start, 10, [live.grow(), column(8, knobs)]).wide().tall();
    let body = body.margin(24, 32, 24, 70).comes(Key::new("peek.page"), Enter::Scale(940, Place::CENTRE));
    stack(Place::CENTRE, [empty().wide().tall().fill(Rgba::BLACK.at(220)).does(Action::Peek(PeekDo::Close)), body])
        .wide()
        .tall()
}

fn card(cx: Cx, tab: &Tab, front: bool) -> View {
    let t = cx.theme;
    let mut words = alloc::vec![text(label(tab), 125, t.ink).medium()];
    if !tab.site.is_empty() {
        words.push(text(&tab.site, 105, t.muted));
    }
    let mut foot = alloc::vec![mark(cx, &tab.mark, 16, false), column(1, words).grow()];
    if tab.sound == Sound::Muted {
        foot.push(icon("speaker.slash.fill", 95, Weight::Regular, t.muted));
    }
    let body =
        column(8, [picture(cx, tab, 240, 150), row_at(crate::view::Align::Start, 7, foot).width(240).height(32)]);
    let body = body
        .pad(8)
        .fill(t.ground)
        .border(t.hairline)
        .round(12)
        .shadow(shadow(220, 18, 7))
        .hovers()
        .does(Action::Peek(PeekDo::Front(tab.id)));
    let close = icon("xmark", 85, Weight::Bold, t.ink).boxed().size(20, 20).fill(t.ground).border(t.hairline).capsule();
    let close = close.offset(-14, 14).on_hover().does(Action::Peek(PeekDo::Remove(tab.id)));
    let body = body.over(Place::TOP_RIGHT, close);
    let said =
        text("In front", 95, t.ink).semibold().pad_x(7).pad_y(3).fill(t.ground.at(940)).border(t.hairline).capsule();
    body.over_maybe(Place::TOP_LEFT, front.then(|| said.offset(14, 14)))
}

/// Every peek, laid out under the tab it was opened from.
pub fn mission(cx: Cx) -> View {
    let t = cx.theme;
    let bar = |name, title: &str, ink: Rgba, keys: &str, what| {
        let mut parts = alloc::vec![icon(name, 100, Weight::Semibold, ink), text(title, 125, ink).medium()];
        if !keys.is_empty() {
            parts.push(text(keys, 95, t.muted).medium().pad_x(5).pad_y(2).fill(t.hover).round(4));
        }
        let line = row(6, parts).pad_x(11).pad_y(7).fill(t.ground).hover_fill(t.hover).border(t.hairline).capsule();
        line.shadow(shadow(180, 10, 4)).does(Action::Peek(what))
    };
    let top = row(
        8,
        [
            bar("chevron.left", "Back to peek", t.ink, "esc", PeekDo::Back),
            bar("trash", "Close All Peeks", t.danger, "", PeekDo::CloseAll),
        ],
    );
    let mut stacks = Vec::new();
    if let Some(owner) = cx.model.active() {
        let said = text(&count(cx.model.peeks.len(), "peek", "peeks"), 110, t.muted);
        let head = row(7, [mark(cx, &owner.mark, 16, false), text(label(owner), 125, t.ink).semibold(), said])
            .pad_x(10)
            .pad_y(5);
        stacks.push(head.fill(t.ground).border(t.hairline).capsule().shadow(shadow(160, 8, 3)));
    }
    let cards = cx.model.peeks.iter().enumerate().map(|(at, tab)| {
        let wait = u16::try_from(at.min(6)).unwrap_or(6) * 22;
        card(cx, tab, at == 0)
            .comes(Key::of("peek.card", u64::from(tab.id.0)), Enter::Scale(850, Place::CENTRE))
            .after(wait)
    });
    stacks.push(grid(Columns::AtLeast(256), 18, cards).wide());
    let body = scroll("mission", column(14, stacks).wide().pad(24)).wide().grow();
    column(0, [row(0, [spacer(), top, spacer()]).wide().margin(14, 0, 0, 0), body])
        .wide()
        .tall()
        .fill(Rgba::BLACK.at(320))
        .solid()
}

/// The grey bones of a page that is still coming.
pub fn skeleton(cx: Cx) -> View {
    let ink = cx.theme.wash;
    let bar = |width: i32, height: i32| empty().size(width, height).fill(ink).capsule();
    let round = |size: i32| empty().size(size, size).fill(ink).capsule();
    let mut parts = alloc::vec![
        row(10, [round(22), bar(92, 10), spacer(), bar(44, 10), bar(44, 10)]).wide().margin(0, 0, 44, 0),
        bar(400, 22).margin(0, 0, 12, 0),
        bar(258, 22).margin(0, 0, 18, 0),
        row(8, [round(16), bar(120, 9)]).margin(0, 0, 26, 0),
        empty().size(560, 200).fill(ink).round(10).margin(0, 0, 28, 0),
    ];
    parts.extend([560, 543, 520, 549, 347].map(|width| bar(width, 9).margin(0, 0, 14, 0)));
    parts.push(empty().height(14));
    parts.extend([532, 560, 470].map(|width| bar(width, 9).margin(0, 0, 14, 0)));
    stack(Place::TOP, [column(0, parts).width(560).margin(28, 0, 0, 0)]).wide().tall().fill(cx.theme.ground)
}

/// What a pin shows while the pointer rests on it.
pub fn pin_preview(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let mut parts = Vec::new();
    if let Some(image) = tab.picture {
        parts.push(
            View::new(Kind::Image { image, letter: tab.mark.letter.clone(), size: 260, colour: t.muted })
                .size(260, 161),
        );
    }
    let mut said = alloc::vec![text(&tab.site, 110, t.muted)];
    if tab.unread > 0 {
        said.push(text("·", 110, t.muted));
        said.push(text(&alloc::format!("{} unread", tab.unread), 110, t.ink));
    } else if tab.asleep {
        said.push(text("· Asleep", 110, t.muted));
    }
    let title: &str = if tab.title.is_empty() { label(tab) } else { &tab.title };
    parts.push(column(3, [text(title, 120, t.ink).medium().lines(2), row(6, said)]).pad_x(11).pad_y(9).width(260));
    raised(cx, column(0, parts), 10, shadow(140, 18, 6))
}

/// The state of a pull request as GitHub marks it.
pub fn pull_request(cx: Cx, state: PullRequest) -> View {
    let dark = cx.theme.dark;
    let (name, hex) = match state {
        PullRequest::Open => ("arrow.triangle.branch", if dark { 0x3fb950 } else { 0x1a7f37 }),
        PullRequest::Merged => ("arrow.triangle.branch", if dark { 0xab7df8 } else { 0x8250df }),
        PullRequest::Closed => ("xmark.circle", if dark { 0xf85149 } else { 0xd1242f }),
        PullRequest::Draft => ("circle.dotted", if dark { 0x9198a1 } else { 0x59636e }),
    };
    icon(name, 110, Weight::Medium, Rgba::hex(hex)).boxed().size(12, 12)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequest {
    Open,
    Merged,
    Closed,
    Draft,
}

pub fn letter(name: &str) -> String {
    name.chars().next().map_or(String::from("•"), |first| first.to_uppercase().collect())
}
