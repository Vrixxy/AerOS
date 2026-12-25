//! Buttons, switches, fields and the plates they stand on.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::Cx;
use crate::action::{Action, Change, Drag, Edit, Field};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::model::{Mark, Tab};
use crate::motion::Key;
use crate::theme::{Theme, shadow};
use crate::view::{
    Align, Cursor, Fill, Kind, Place, View, column, column_at, empty, icon, row, row_at, spacer, stack, text, words,
};

pub fn hairline(cx: Cx) -> View {
    empty().height(1).wide().fill(cx.theme.hairline)
}

pub fn upright(cx: Cx) -> View {
    empty().width(1).tall().fill(cx.theme.hairline)
}

/// A panel in the middle of the window, with a title, a cross and perhaps a foot.
pub fn plate(cx: Cx, title: &str, width: i32, close: Action, body: View, foot: Option<View>) -> View {
    let t = cx.theme;
    let head = row(10, [text(title, 170, t.ink).semibold().grow(), door(cx, "xmark", false, "Done   esc", close)]);
    let mut parts = alloc::vec![head.wide().margin(18, 22, 14, 22), body.wide().margin(0, 22, 0, 22)];
    match foot {
        Some(foot) => {
            parts.push(hairline(cx).margin(18, 0, 0, 0));
            parts.push(foot.wide().margin(14, 22, 14, 22));
        }
        None => parts.push(empty().height(20)),
    }
    raised(cx, column(0, parts).width(width), 16, shadow(160, 34, 12))
}

/// The same panel as a page of its own in a tab.
pub fn page(cx: Cx, title: &str, width: i32, body: View, foot: Option<View>) -> View {
    let title = words(title, 220, cx.theme.ink).semibold().margin(44, 0, 20, 0);
    let mut parts = alloc::vec![title, body.wide()];
    if let Some(foot) = foot {
        parts.push(hairline(cx).margin(18, 0, 0, 0));
        parts.push(foot.wide().margin(14, 0, 14, 0));
    }
    let page = column(0, parts).wide().max_width(width).pad_x(22);
    stack(Place::TOP, [page]).wide().tall().fill(cx.theme.ground)
}

/// The ground, the hairline and the shadow of anything that lies over the window.
pub fn raised(cx: Cx, view: View, round: i32, shade: crate::canvas::Shadow) -> View {
    view.fill(cx.theme.ground).border(cx.theme.hairline).round(round).shadow(shade).clipped().solid()
}

pub fn glass(cx: Cx, view: View, round: i32, shade: crate::canvas::Shadow) -> View {
    raised(cx, view, round, shade).fill(Fill::Glass(cx.theme.ground))
}

/// Rows in one frame, with rules between them.
pub fn card(cx: Cx, rows: impl IntoIterator<Item = View>) -> View {
    card_inset(cx, 14, rows)
}

pub fn card_inset(cx: Cx, inset: i32, rows: impl IntoIterator<Item = View>) -> View {
    let mut parts = Vec::new();
    for one in rows {
        if !parts.is_empty() {
            parts.push(hairline(cx).margin(0, 0, 0, inset));
        }
        parts.push(one.wide());
    }
    column(0, parts).wide().fill(cx.theme.ground).border(cx.theme.hairline).round(11).clipped()
}

pub fn line(cx: Cx, title: &str, detail: &str, control: Option<View>) -> View {
    let mut said = alloc::vec![words(title, 130, cx.theme.ink)];
    if !detail.is_empty() {
        said.push(words(detail, 115, cx.theme.muted).lines(4));
    }
    let mut parts = alloc::vec![column(3, said).grow()];
    parts.extend(control);
    row(16, parts).pad_x(14).pad_y(11)
}

pub fn caption(cx: Cx, what: &str) -> View {
    text(what, 115, cx.theme.muted).medium().margin(0, 0, 0, 2)
}

pub fn nothing(cx: Cx, what: &str) -> View {
    words(what, 130, cx.theme.muted).pad_x(14).pad_y(18)
}

pub fn small(cx: Cx, what: &str) -> View {
    words(what, 115, cx.theme.muted)
}

/// What is typed in a field, or its prompt.
pub fn typed(cx: Cx, field: Field, prompt: &str, tenths: i32) -> View {
    let (t, what) = (cx.theme, cx.state.typed(field));
    let caret = || empty().size(1, tenths / 10 + 3).fill(t.ink);
    let focused = cx.state.focus == Some(field);
    let mut parts = Vec::new();
    if what.is_empty() {
        parts.extend(focused.then(caret));
        parts.push(text(prompt, tenths, t.ink_at(320)));
    } else {
        let all = focused && cx.state.selected == Some(field);
        let shown = text(what, tenths, t.ink);
        parts.push(if all { shown.fill(t.accent.at(420)).round(3) } else { shown });
        parts.extend((focused && !all).then(caret));
    }
    row(0, parts)
}

fn takes(view: View, field: Field) -> View {
    view.does(Action::Field(field, Edit::Focus)).cursor(Cursor::Text)
}

pub fn field(cx: Cx, field: Field, prompt: &str) -> View {
    takes(row(0, [typed(cx, field, prompt, 125).grow()]).pad_x(10).pad_y(7).fill(cx.theme.wash).round(9), field)
}

pub fn small_field(cx: Cx, field: Field, prompt: &str, width: i32) -> View {
    takes(
        row(0, [typed(cx, field, prompt, 120).grow()]).pad_x(8).pad_y(5).width(width).fill(cx.theme.wash).round(7),
        field,
    )
}

/// A password, as dots until it is asked for.
pub fn secret(cx: Cx, field: Field, prompt: &str) -> View {
    let (t, shown) = (cx.theme, cx.state.shown.contains(&field));
    let what = cx.state.typed(field);
    let dots: String = what.chars().map(|_| '•').collect();
    let inside = if shown || what.is_empty() { typed(cx, field, prompt, 125) } else { text(&dots, 125, t.ink).mono() };
    let eye = icon(if shown { "eye.slash" } else { "eye" }, 115, Weight::Regular, t.muted).boxed().size(20, 18);
    let eye = eye.does(Action::Field(field, Edit::Reveal));
    takes(
        row(4, [inside.grow(), eye]).margin(0, 0, 0, 0).pad_y(7).pad_left(10).pad_right(6).fill(t.wash).round(9),
        field,
    )
}

/// A search field with its glass and, once something is typed, a cross.
pub fn hunt(cx: Cx, field: Field, prompt: &str) -> View {
    let t = cx.theme;
    let mut parts =
        alloc::vec![icon("magnifyingglass", 110, Weight::Medium, t.muted), typed(cx, field, prompt, 130).grow(),];
    if !cx.state.typed(field).is_empty() {
        let cross = icon("xmark.circle.fill", 110, Weight::Regular, t.faint);
        parts.push(cross.does(Action::Field(field, Edit::Clear)));
    }
    takes(row(8, parts).pad_x(12).pad_y(8).wide().fill(t.wash).round(10), field)
}

pub fn quick(cx: Cx, title: &str, act: Action) -> View {
    quick_in(cx, title, cx.theme.ink, act)
}

pub fn quick_in(cx: Cx, title: &str, tint: Rgba, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    text(title, 115, tint).pad_x(8).pad_y(4).fill(cx.theme.wash).capsule().does(act)
}

pub fn quick_icon(cx: Cx, name: &'static str, tip: &str, tint: Rgba, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    let what = icon(name, 120, Weight::Medium, tint).boxed().size(24, 22);
    what.hover_fill(cx.theme.wash).capsule().tip(tip).does(act)
}

pub fn pill(cx: Cx, title: &str, act: Action) -> View {
    pill_in(cx, title, cx.theme.ink, act)
}

pub fn pill_in(cx: Cx, title: &str, tint: Rgba, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    let t = cx.theme;
    text(title, 115, tint)
        .pad_x(10)
        .pad_y(5)
        .fill(t.ground)
        .hover_fill(t.hover)
        .border(t.hairline)
        .capsule()
        .gives()
        .does(act)
}

pub fn filled(cx: Cx, title: &str, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    text(title, 115, cx.theme.ground).pad_x(10).pad_y(5).fill(cx.theme.ink).capsule().gives().does(act)
}

/// The larger buttons of the welcome and of pages that didn't load.
pub fn big(cx: Cx, name: Option<&'static str>, title: &str, strong: bool, act: Action) -> View {
    let t = cx.theme;
    let ink = if strong { t.ground } else { t.ink };
    let mut parts = Vec::new();
    parts.extend(name.map(|name| icon(name, 105, Weight::Semibold, ink)));
    parts.push(text(title, 130, ink).medium());
    let button = row(7, parts).pad_x(16).pad_y(9).capsule().gives().does(act);
    if strong { button.fill(t.ink).hover_fill(t.ink_at(850)) } else { button.fill(t.wash).hover_fill(t.hover) }
}

pub fn always(cx: Cx, what: &str) -> View {
    text(what, 110, cx.theme.muted).pad_x(8).pad_y(3).fill(cx.theme.wash).capsule()
}

pub fn switch(cx: Cx, on: bool, act: Action) -> View {
    let t = cx.theme;
    let knob = empty().size(14, 14).fill(t.ground).capsule().shadow(shadow(180, 2, 1));
    let (knob, name) = match (Key::control("knob", &act), Key::control("switch", &act)) {
        (Some(inner), name) => (knob.key(inner), name),
        _ => (knob, None),
    };
    let place = if on { Place::RIGHT } else { Place::LEFT };
    let track = stack(place, [knob]).pad(2).size(30, 18).fill(if on { t.ink } else { t.faint }).capsule().does(act);
    match name {
        Some(name) => track.key(name),
        None => track,
    }
}

pub fn tick(cx: Cx, on: bool, title: &str, act: Action) -> View {
    let t = cx.theme;
    let mark = if on { icon("checkmark", 85, Weight::Bold, t.ground) } else { empty() };
    let edge = if on { t.ink } else { t.faint };
    let square = mark.boxed().size(14, 14).fill(if on { t.ink } else { t.ground }).border(edge).round(4);
    row(7, [square, text(title, 120, t.ink)]).does(act)
}

pub fn segments(cx: Cx, names: &[&str], picked: u8, wide: bool, act: impl Fn(u8) -> Action) -> View {
    let t = cx.theme;
    let parts = (0u8..).zip(names).map(|(at, name)| {
        let on = at == picked;
        let title = text(name, 115, if on { t.ink } else { t.muted });
        let title = if on { title.medium() } else { title };
        let part = title.centred().pad_x(if wide { 4 } else { 10 }).pad_y(5).round(7).does(act(at));
        let part = if on { part.fill(t.ground).shadow(shadow(80, 3, 1)) } else { part };
        let part = match Key::control("segment", &act(at)).filter(|_| on) {
            Some(name) => part.glides(name),
            None => part,
        };
        if wide { part.grow() } else { part }
    });
    row(2, parts).pad(2).fill(t.wash).round(9)
}

/// What a menu of choices stands at.
pub fn chooser(cx: Cx, label: &str, act: Action) -> View {
    let t = cx.theme;
    let arrows = icon("chevron.up.chevron.down", 80, Weight::Semibold, t.muted);
    row(5, [text(label, 120, t.ink), arrows])
        .pad_x(8)
        .pad_y(5)
        .max_width(220)
        .fill(t.ground)
        .border(t.hairline)
        .hover_fill(t.hover)
        .round(7)
        .does(act)
}

pub fn steps(cx: Cx, id: &'static str, label: &str) -> View {
    let t = cx.theme;
    let step = |name, by| {
        let what = icon(name, 90, Weight::Semibold, t.muted).boxed().size(22, 20);
        what.hover_fill(t.hover).capsule().does(Action::Setting(id, Change::Step(by)))
    };
    let middle = text(label, 115, t.ink).centred().min_width(36).does(Action::Setting(id, Change::Reset));
    row(0, [step("minus", -1), middle, step("plus", 1)]).pad_x(2).height(24).fill(t.ground).border(t.hairline).capsule()
}

/// `at` is in thousandths.
pub fn slider(cx: Cx, id: &'static str, at: u16, width: i32) -> View {
    let t = cx.theme;
    let along = (width - 14).saturating_mul(i32::from(at.min(1000))) / 1000;
    let track = empty().size(width, 4).fill(t.faint).capsule();
    let done = empty().size(along + 7, 4).fill(t.ink).capsule();
    let knob =
        empty().size(14, 14).fill(t.ground).border(t.hairline).capsule().shadow(shadow(180, 2, 1)).offset(along, 0);
    stack(Place::LEFT, [track, done, knob]).size(width, 18).drags(Drag::Slider(id), Cursor::Hand)
}

pub fn door(cx: Cx, name: &'static str, on: bool, tip: &str, act: Action) -> View {
    if !cx.offered(&act) {
        return empty();
    }
    let t = cx.theme;
    let ink = if on { t.ink } else { t.greys.muted };
    let what = icon(name, 110, Weight::Medium, ink).boxed().size(26, 26).hover_ink(t.greys.muted, t.ink_at(700));
    let what = if on { what.fill(t.greys.wash) } else { what.hover_fill(t.greys.hover) };
    what.round(8).tip(tip).does(act)
}

/// A site's picture, or its letter on a grey tile.
pub fn mark(cx: Cx, mark: &Mark, size: i32, dim: bool) -> View {
    let t = cx.theme;
    let view = match mark.image {
        Some(image) => View::new(Kind::Image { image, letter: mark.letter.clone(), size, colour: t.greys.muted })
            .round(size * 22 / 100)
            .clipped(),
        None => text(&mark.letter, size * 56 / 10, t.greys.muted)
            .medium()
            .boxed()
            .size(size, size)
            .fill(t.ink_at(60))
            .round(size * 22 / 100),
    };
    view.size(size, size).dim_unless(!dim, 450)
}

pub fn tab_mark(cx: Cx, tab: &Tab, size: i32) -> View {
    if tab.blank {
        icon("plus.magnifyingglass", size * 7, Weight::Medium, cx.theme.greys.muted).boxed().size(size, size)
    } else if tab.loading {
        ring(size - 4, None, cx.theme.greys.muted).boxed().size(size, size)
    } else {
        mark(cx, &tab.mark, size, tab.asleep)
    }
}

pub fn ring(size: i32, done: Option<u8>, colour: Rgba) -> View {
    View::new(Kind::Ring { size, done, colour })
}

/// The small cross at the end of a row.
pub fn cross(cx: Cx, tip: &str, act: Action) -> View {
    let t = cx.theme;
    icon("xmark", 80, Weight::Semibold, t.muted).boxed().size(15, 15).fill(t.ink_at(70)).capsule().tip(tip).does(act)
}

pub fn label(tab: &Tab) -> &str {
    if !tab.title.is_empty() {
        &tab.title
    } else if tab.blank || tab.site.is_empty() {
        "New Tab"
    } else {
        &tab.site
    }
}

/// A capsule with one line of news in it.
pub fn toast(cx: Cx, what: &str) -> View {
    let inside = text(what, 120, cx.theme.ink).pad_x(15).pad_y(9).max_width(560);
    inside.fill(cx.theme.ground).border(cx.theme.hairline).capsule().shadow(shadow(100, 18, 6))
}

pub fn key_box(cx: Cx, id: &'static str, keys: &str, changed: bool) -> View {
    let (t, listening) = (cx.theme, cx.state.recording == Some(id));
    let what = if listening {
        "Type a shortcut"
    } else if keys.is_empty() {
        "None"
    } else {
        keys
    };
    let title = text(what, 120, if listening || !keys.is_empty() { t.ink } else { t.muted });
    let title = if changed { title.semibold() } else { title };
    let boxed = title.centred().pad_x(10).pad_y(4).min_width(64).min_height(24).round(7).hover_fill(t.hover);
    let edge = if listening { t.ink_at(400) } else { t.hairline };
    boxed.fill(if listening { t.hover } else { t.ground }).border(edge).does(Action::Setting(id, Change::Record))
}

/// A heading in small capitals over the cards of a group.
pub fn block_of(cx: Cx, title: &str, name: &'static str, body: impl IntoIterator<Item = View>) -> View {
    let ink = cx.theme.ink_at(620);
    let head = row(6, [icon(name, 105, Weight::Semibold, ink), text(&title.to_uppercase(), 105, ink).semibold()]);
    let mut parts = alloc::vec![head.margin(0, 0, 0, 2)];
    parts.extend(body);
    column(8, parts).wide()
}

pub fn head(cx: Cx, title: &str, detail: &str) -> View {
    let t = cx.theme;
    column(8, [words(title, 260, t.ink).medium(), words(detail, 140, t.muted)]).wide()
}

pub fn count(of: usize, one: &str, many: &str) -> String {
    if of == 1 { format!("1 {one}") } else { format!("{of} {many}") }
}

pub fn spread(left: View, right: View) -> View {
    row(8, [left.grow(), right]).wide()
}

pub fn ends(left: impl IntoIterator<Item = View>, right: impl IntoIterator<Item = View>) -> View {
    row(8, [row(8, left), spacer(), row(8, right)]).wide()
}

pub fn centred_column(gap: i32, parts: impl IntoIterator<Item = View>) -> View {
    column_at(Align::Centre, gap, parts)
}

pub fn top_row(gap: i32, parts: impl IntoIterator<Item = View>) -> View {
    row_at(Align::Start, gap, parts)
}

/// The accent and white rims of a place something can be dropped on.
pub fn drop_mark(theme: &Theme, inside: View, strong: bool) -> View {
    let accent = theme.accent;
    let name = inside.pad_x(10).pad_y(5).fill(theme.ground.at(850)).capsule();
    stack(Place::CENTRE, [name])
        .wide()
        .tall()
        .fill(accent.at(if strong { 220 } else { 140 }))
        .border_of(accent.at(if strong { 1000 } else { 850 }), 2)
        .round(10)
}

pub fn text_button(cx: Cx, title: &str, tint: Rgba, act: Action) -> View {
    pill_in(cx, title, tint, act)
}
