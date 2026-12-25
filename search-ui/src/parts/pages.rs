//! What stands on or beside a page: the assistant, the side panel, the developer bar, the
//! reader, and the smaller windows.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::Cx;
use super::controls::{
    centred_column, door, filled, hairline, pill, quick, raised, segments, small, text_button, top_row, typed,
};
use crate::action::{
    Action, AssistantDo, Change, Choosing, DevDo, Drag, Edit, EntryDo, Field, List, PageDo, Panel, PlayerDo, TabDo,
    ThemeDo,
};
use crate::canvas::{Font, Shadow, Weight};
use crate::geom::Rgba;
use crate::model::{Entry, Tab};
use crate::motion::{Enter, Key};
use crate::theme::shadow;
use crate::view::{Cursor, Place, View, column, empty, icon, row, scroll, spacer, spans, stack, text, words};

const PANEL: Shadow = shadow(140, 24, 8);

/// What stands where a page can't: before it is drawn, or when it is somewhere else.
pub fn elsewhere(cx: Cx, tab: &Tab, title: &str, button: &str) -> View {
    let act = Action::Tab(tab.id, TabDo::BringHere);
    let parts = [text(title, 140, cx.theme.muted), pill(cx, button, act)];
    stack(Place::CENTRE, [centred_column(12, parts)]).wide().tall().fill(cx.theme.ground)
}

pub fn in_another_window(cx: Cx, tab: &Tab) -> View {
    elsewhere(cx, tab, "Showing in another window", "Bring here")
}

/// The place of a video that floats over the window.
pub fn floating(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let act = Action::Player(PlayerDo::Show(tab.id));
    let parts = [
        icon("pip", 260, Weight::Regular, t.faint),
        text("This video is playing in a floating window", 130, t.muted),
        pill(cx, "Bring it back", act),
    ];
    stack(Place::CENTRE, [centred_column(12, parts)]).wide().tall().fill(t.wash)
}

/// The four grounds a page can be read on.
pub fn reader_look(cx: Cx) -> View {
    let t = cx.theme;
    let parts = (0u8..).zip(["circle.lefthalf.filled", "sun.max", "book", "moon"]).map(|(at, name)| {
        let on = cx.state.look.reader == at;
        let what = icon(name, 110, Weight::Medium, if on { t.ink } else { t.muted }).boxed().size(24, 22).capsule();
        let what = if on { what.fill(t.wash).glides(Key::new("reader")) } else { what.hover_fill(t.hover) };
        what.does(Action::Theme(ThemeDo::ReaderLook(at)))
    });
    row(2, parts).pad(3).fill(t.ground).border(t.hairline).capsule().shadow(shadow(80, 12, 3)).solid()
}

/// A style of one's own for the site in front, over its corner.
pub fn style_panel(cx: Cx, width: i32, height: i32) -> View {
    let t = cx.theme;
    let field = typed(cx, Field::SiteStyle, "body { }", 120).lines(400).mono();
    let area = scroll("style", field.pad(8).wide()).wide().height(height.clamp(80, 900)).fill(t.wash).round(8);
    let area = area.does(Action::Field(Field::SiteStyle, Edit::Focus)).cursor(Cursor::Text);
    let host = cx.model.active().map_or("This site", |tab| tab.site.as_str());
    let foot = row(
        8,
        [
            small(cx, "Every page of the site wears it").grow(),
            pill(cx, "Clear", Action::Field(Field::SiteStyle, Edit::Clear)),
            filled(cx, "Done", Action::Hide(Panel::SiteStyle)),
        ],
    );
    let corner = icon("arrow.down.left", 80, Weight::Semibold, t.faint)
        .boxed()
        .size(22, 22)
        .drags(Drag::StyleCorner, Cursor::ResizeDown);
    let body = column(10, [text(host, 130, t.ink).semibold(), area, foot.wide()]).pad(14).width(width.clamp(260, 900));
    raised(cx, body.over(Place::BOTTOM_LEFT, corner), 14, PANEL)
}

pub fn assistant(cx: Cx) -> View {
    let t = cx.theme;
    let close = Action::Assistant(AssistantDo::Close);
    let summary = cx.model.turns.first().is_some_and(|turn| turn.question.is_empty());
    let head = row(
        8,
        [
            icon("sparkles", 110, Weight::Medium, t.muted),
            text(if summary { "Summary" } else { "About this page" }, 130, t.ink).semibold().grow(),
            door(cx, "xmark", false, "Close   esc", close.clone()),
        ],
    );
    let provider = ["This Mac", "Ollama", "LM Studio", "OpenAI", "Anthropic", "Google", "OpenRouter"]
        .get(usize::from(cx.state.pick("ai.provider")))
        .copied()
        .unwrap_or("This Mac");
    let mut parts: Vec<View> = Vec::new();
    if cx.model.turns.is_empty() && !cx.state.unfolded.contains("ai.agreed") && cx.state.pick("ai.provider") >= 3 {
        parts.push(column(
            10,
            [
                text(&format!("Answers from {provider}"), 125, t.ink).medium(),
                words(
                    &format!("Asking sends the text of this page and your question to {provider}, with your key."),
                    120,
                    t.muted,
                ),
                row(8, [filled(cx, "Continue", Action::Assistant(AssistantDo::Agree)), pill(cx, "Cancel", close)]),
            ],
        ));
    } else if cx.model.turns.is_empty() {
        parts.push(text("Reading the page…", 125, t.muted));
    }
    parts.extend(cx.model.turns.iter().map(|turn| {
        let mut said = Vec::new();
        if !turn.question.is_empty() {
            said.push(
                row(
                    0,
                    [
                        spacer(),
                        words(&turn.question, 125, t.ink).pad_x(10).pad_y(6).max_width(300).fill(t.wash).round(10),
                    ],
                )
                .wide(),
            );
        }
        if !turn.trouble.is_empty() {
            said.push(words(&turn.trouble, 125, t.muted));
        } else if turn.answer.is_empty() {
            said.push(super::controls::ring(11, None, t.muted));
        } else {
            said.push(words(&turn.answer, 130, t.ink));
        }
        column(10, said).wide()
    }));
    let talk = scroll("assistant", column(14, parts).wide()).wide().max_height(420).margin(0, 16, 12, 16);
    let sends = !cx.state.typed(Field::Assistant).trim().is_empty();
    let send = icon("arrow.up.circle.fill", 170, Weight::Regular, if sends { t.ink } else { t.faint })
        .does_maybe(sends.then_some(Action::Assistant(AssistantDo::Send)));
    let ask =
        row(8, [typed(cx, Field::Assistant, "Ask about this page…", 125).grow(), send]).pad_x(16).pad_y(10).wide();
    let ask = ask.does(Action::Field(Field::Assistant, Edit::Focus)).cursor(Cursor::Text);
    let place = text(&format!("AI — may be wrong · {provider}"), 105, t.faint).margin(0, 16, 10, 16);
    raised(cx, column(0, [head.margin(12, 16, 8, 16).wide(), talk, hairline(cx), ask, place]).width(380), 14, PANEL)
}

/// Said over the answers when the page speaks to an AI.
pub fn caution(cx: Cx) -> View {
    let t = cx.theme;
    let said =
        words("This page has text written for an AI to follow. The answer may have been steered by it.", 115, t.muted)
            .grow();
    top_row(6, [icon("exclamationmark.triangle", 100, Weight::Medium, t.muted), said])
        .pad(8)
        .wide()
        .fill(t.wash)
        .round(8)
}

/// A page kept beside the page. `page` is what the host draws in it.
pub fn side_panel(cx: Cx, title: &str, site: bool, page: View) -> View {
    let t = cx.theme;
    let mut head = alloc::vec![text(title, 125, t.ink).semibold().grow()];
    if site {
        head.push(door(cx, "arrow.up.forward.square", false, "Open in a Tab", Action::Run("view.sidePanelToTab")));
    }
    head.push(door(cx, "xmark", false, "Close", Action::Hide(Panel::SidePanel)));
    column(0, [row(8, head).pad_x(12).pad_y(8).wide(), hairline(cx), page.wide().grow()]).wide().tall().fill(t.ground)
}

/// The side panel's own bar, with an address.
pub fn side_toolbar(cx: Cx, title: &str, site: bool, loading: bool) -> View {
    let t = cx.theme;
    let step = |name, tip: &str, on: bool, act| door(cx, name, false, tip, act).dim_unless(on, 350);
    let address = typed(cx, Field::PanelAddress, if title.is_empty() { "Address" } else { title }, 125);
    let address = address.pad_x(8).pad_y(6).height(28).fill(t.ink_at(60)).round(8).grow();
    let address = address.does(Action::Field(Field::PanelAddress, Edit::Focus)).cursor(Cursor::Text);
    let mut parts = alloc::vec![
        step("chevron.left", "Back", cx.model.can_back, Action::Run("panel.back")),
        step("chevron.right", "Forward", cx.model.can_forward, Action::Run("panel.forward")),
        step(
            if loading { "xmark" } else { "arrow.clockwise" },
            if loading { "Stop" } else { "Reload" },
            true,
            Action::Run("panel.reload")
        ),
        address.margin(0, 4, 0, 4),
    ];
    if site {
        parts.push(door(cx, "arrow.up.forward.square", false, "Open in a Tab", Action::Run("view.sidePanelToTab")));
    }
    parts.push(door(cx, "xmark", false, "Close", Action::Hide(Panel::SidePanel)));
    row(4, parts).pad_x(8).height(40).wide()
}

/// The panel with the edge that sizes it.
pub fn side_panel_beside(cx: Cx, on_left: bool, panel: View) -> View {
    let edge = empty().width(if on_left { 7 } else { 8 }).tall().drags(Drag::SidePanelEdge, Cursor::ResizeAcross);
    let panel = panel.width(cx.state.side_panel_width.clamp(260, 900)).tall().round(10).clipped();
    row(0, if on_left { [panel, edge] } else { [edge, panel] }).tall()
}

/// The bar over the pages of a site that is being worked on.
pub fn dev_bar(cx: Cx, tab: &Tab) -> View {
    let t = cx.theme;
    let tool = |name: &'static str, title: &str, on: bool, danger: bool, round: Option<()>, act| {
        let ink = if danger {
            t.danger.at(850)
        } else if on {
            t.ground
        } else {
            t.muted
        };
        let what = icon(name, 115, Weight::Medium, ink).boxed().size(26, 26).gives().tip(title);
        let what = if round.is_some() { what.capsule() } else { what.round(7) };
        let what = if on {
            what.fill(t.ink).hover_fill(t.ground.at(120))
        } else if danger {
            what.hover_fill(t.danger.at(140))
        } else {
            what.hover_fill(t.wash).hover_ink(ink, t.ink)
        };
        what.does(Action::Dev(act))
    };
    let badge = icon("chevron.left.forwardslash.chevron.right", 105, Weight::Semibold, t.muted).margin(0, 4, 0, 9);
    let (lead, rest) = match tab.address.split_once(tab.site.as_str()).filter(|_| !tab.site.is_empty()) {
        Some(parts) => parts,
        None => ("", tab.address.as_str()),
    };
    let mono = |weight| Font::new(115).weight(weight).mono();
    let said = spans([
        (lead, mono(Weight::Regular), t.muted),
        (&tab.site, mono(Weight::Medium), t.ink),
        (rest, mono(Weight::Regular), t.muted),
    ]);
    let copy = icon("doc.on.doc", 115, Weight::Medium, t.muted).boxed().size(22, 26);
    let address = row(4, [said.lines(1).max_width(420), copy])
        .height(26)
        .pad_left(6)
        .pad_right(4)
        .round(8)
        .hover_fill(t.wash)
        .tip("Copy Address")
        .does(Action::Dev(DevDo::CopyAddress));
    let (inspects, uncached) = (cx.state.on("dev.inspector"), cx.state.on("dev.noCache"));
    let bar = row(
        1,
        [
            badge,
            address,
            empty().size(1, 16).fill(t.hairline).margin(0, 4, 0, 4),
            tool(
                if inspects { "hammer.fill" } else { "hammer" },
                if inspects { "Close Web Inspector" } else { "Web Inspector" },
                inspects,
                false,
                None,
                DevDo::Inspector,
            ),
            tool("arrow.clockwise", "Reload Ignoring Cache", false, false, None, DevDo::Reload),
            tool(
                "externaldrive.badge.xmark",
                if uncached { "Cache Off for This Site" } else { "Keep Cache Off" },
                uncached,
                false,
                None,
                DevDo::Cache,
            ),
            tool("xmark", "Turn Off Developer Mode", false, true, Some(()), DevDo::Off),
        ],
    );
    bar.pad_x(4).height(34).fill(t.ground).border(t.hairline).capsule().shadow(shadow(80, 12, 3)).solid()
}

/// The tip over a tool of the developer bar.
pub fn dev_tip(cx: Cx, title: &str, detail: &str, keys: &str) -> View {
    let t = cx.theme;
    let mut head = alloc::vec![text(title, 115, t.ground).semibold()];
    if !keys.is_empty() {
        head.push(text(keys, 100, t.ground.at(860)).medium().pad_x(4).pad_y(1).fill(t.ground.at(160)).round(4));
    }
    let said = column(2, [row(6, head), text(detail, 105, t.ground.at(680))]);
    said.pad_x(9)
        .pad_y(6)
        .fill(t.ink)
        .border(t.ground.at(100))
        .round(8)
        .shadow(shadow(220, 10, 3))
        .comes(Key::new("dev.tip"), Enter::Shift(crate::geom::Point::new(0, 4)))
}

/// What the pointer is told about the thing under it.
pub fn tooltip(cx: Cx, said: &str) -> View {
    let t = cx.theme;
    words(said, 115, t.ground).lines(3).pad_x(9).pad_y(6).max_width(280).fill(t.ink).round(8).shadow(shadow(220, 10, 3))
}

/// A small window for a link from another app.
pub fn little_window(cx: Cx, tab: &Tab, page: View) -> View {
    let t = cx.theme;
    let title =
        row(7, [super::controls::mark(cx, &tab.mark, 14, false), text(&tab.site, 125, t.ink).medium()]).pad_x(10);
    let open = pill(cx, "Open in Search", Action::Tab(tab.id, TabDo::BringHere));
    let bar = row(0, [empty().width(64), spacer(), title, spacer(), open])
        .pad_right(10)
        .height(34)
        .wide()
        .drags(Drag::Window, Cursor::Arrow);
    let page = column(0, [bar, hairline(cx), page.wide().grow()]).wide().tall().fill(t.ground);
    page.over_maybe(
        Place::BOTTOM,
        (!cx.model.toast.is_empty()).then(|| super::controls::toast(cx, &cx.model.toast).margin(0, 0, 24, 0)),
    )
}

/// A window a page opened for itself: its address and the page.
pub fn popup_window(cx: Cx, tab: &Tab, page: View) -> View {
    let address = super::omnibox::at_rest(cx, tab, 120);
    let bar = stack(Place::CENTRE, [address]).height(30).wide().drags(Drag::Window, Cursor::Arrow);
    column(0, [bar, hairline(cx), page.wide().grow()]).wide().tall().fill(cx.theme.ground)
}

/// The disc a swipe across the page brings out. `along` is how far it has come, in thousandths.
pub fn swipe_disc(cx: Cx, forward: bool, along: u16) -> View {
    let t = cx.theme;
    let armed = along >= 1000;
    let name = if forward { "chevron.right" } else { "chevron.left" };
    let disc = icon(name, 170, Weight::Semibold, if armed { t.ground } else { t.ink }).boxed().size(52, 52);
    let disc = disc.fill(if armed { t.ink } else { t.ground }).border(t.hairline).capsule().shadow(shadow(140, 14, 4));
    disc.key(Key::new("swipe")).opacity(u32::from(along.min(1000)))
}

/// Where back or forward would go, one row each.
pub fn trail_preview(cx: Cx, forward: bool) -> View {
    super::menus::trail(cx, if forward { List::ForwardHistory } else { List::BackHistory })
}

/// The bar over a Markdown file opened from this machine.
pub fn markdown_bar(cx: Cx, tab: &Tab, edited: bool) -> View {
    let t = cx.theme;
    let edits = u8::try_from(cx.state.choice(Choosing::Markdown)).unwrap_or(0);
    let mut parts = alloc::vec![
        icon("doc.richtext", 120, Weight::Medium, t.muted),
        text(super::controls::label(tab), 125, t.ink).medium(),
        segments(cx, &["Preview", "Edit"], edits, false, |at| Action::Choose(Choosing::Markdown, u16::from(at))),
        spacer(),
    ];
    if edits == 0 {
        parts.push(super::controls::tick(
            cx,
            cx.state.on("markdown.wide"),
            "Full Width",
            Action::Setting("markdown.wide", Change::Toggle),
        ));
    }
    if edited {
        parts.push(text("Edited", 115, t.muted));
    }
    parts.push(pill(cx, "Save As…", Action::Run("file.saveAs")));
    parts.push(filled(cx, "Save", Action::Run("file.save")).dim_unless(edited, 500));
    column(0, [row(10, parts).pad_x(14).height(40).wide(), hairline(cx)]).wide().fill(t.ground)
}

/// The file that lands at the window's edge when the column is away.
pub fn download_edge(cx: Cx) -> View {
    let t = cx.theme;
    let what = icon("arrow.down", 110, Weight::Semibold, t.ink)
        .boxed()
        .size(24, 24)
        .fill(t.ground)
        .border(t.hairline)
        .capsule();
    what.shadow(shadow(120, 8, 2)).comes(Key::new("download.edge"), Enter::Shift(crate::geom::Point::new(-36, 0)))
}

/// Downloads under way, over the corner of the page.
pub fn downloads_float(cx: Cx) -> Option<View> {
    use crate::model::Fetch;
    let t = cx.theme;
    let rows: Vec<View> = cx
        .model
        .downloads
        .iter()
        .filter(|one| one.state != Fetch::Done)
        .take(4)
        .map(|one| {
            let act = Action::Entry(List::Downloads, one.id, EntryDo::Stop);
            let said = column(2, [text(&one.name, 125, t.ink), text(&one.speed, 110, t.muted)]).grow();
            row(10, [super::controls::ring(16, one.done, t.ink), said, super::controls::cross(cx, "Cancel", act)])
                .wide()
        })
        .collect();
    (!rows.is_empty()).then(|| {
        raised(cx, column(8, rows).pad(12).width(260), 12, PANEL)
            .comes(Key::new("downloads.float"), Enter::Scale(900, Place::BOTTOM_LEFT))
    })
}

/// A list a page can't show itself, as its own small page.
pub fn listing(cx: Cx, title: &str, entries: &[Entry], list: List) -> View {
    let t = cx.theme;
    let rows = entries.iter().map(|entry| {
        let act = Action::Entry(list, entry.id, EntryDo::Open);
        row(12, [text(&entry.title, 130, t.ink).grow(), text(&entry.detail, 115, t.muted)])
            .pad_x(14)
            .pad_y(9)
            .wide()
            .hover_fill(t.hover)
            .does(act)
    });
    super::controls::page(
        cx,
        title,
        600,
        super::controls::card(cx, rows),
        Some(row(8, [spacer(), quick(cx, "Undo", Action::Page(list, PageDo::Undo))])),
    )
}

/// The page's own message when a site is held back for safety.
pub fn blocked(cx: Cx, tab: &Tab, title: &str, detail: &str) -> View {
    let t = cx.theme;
    let site = if tab.site.is_empty() { String::from("This page") } else { tab.site.clone() };
    let parts = [
        icon("exclamationmark.shield", 300, Weight::Regular, t.danger),
        text(title, 210, t.ink).medium(),
        words(&format!("{site} {detail}"), 140, t.muted).centred().max_width(440),
        row(
            10,
            [
                super::controls::big(cx, None, "Go back", true, Action::Run("tabs.back")),
                text_button(cx, "Continue anyway", t.muted, Action::Tab(tab.id, TabDo::TryAgain)),
            ],
        ),
    ];
    stack(Place::CENTRE, [centred_column(16, parts)]).wide().tall().fill(t.ground)
}

pub fn dim(share: u32) -> Rgba {
    Rgba::BLACK.at(share)
}
