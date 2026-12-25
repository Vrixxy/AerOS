//! The address field, what it suggests, the launcher, the blank tab and Find on Page.
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{self, filled, hairline, mark, pill, typed};
use super::{Cx, sidebar};
use crate::action::{Action, Change, Drag, Edit, EntryDo, Field, HomeDo, List, Panel, TabDo};
use crate::canvas::{Font, Weight};
use crate::model::{Offer, Safety, Suggestion, Tab};
use crate::motion::{Enter, Key};
use crate::theme::{metrics, shadow};
use crate::view::{
    Align, Cursor, Fill, Kind, Place, View, column, empty, flow, icon, row, scroll, spacer, spans, stack, text,
};

fn glyph(cx: Cx, offer: &Suggestion) -> View {
    let name = match offer.kind {
        Offer::Search => "magnifyingglass",
        Offer::Searched => "clock.arrow.circlepath",
        Offer::Address => "return",
        Offer::Command => "command",
        Offer::Extension => "puzzlepiece.extension",
        Offer::Bookmark => "bookmark",
        Offer::Elsewhere => "laptopcomputer.and.iphone",
        Offer::Pinned => "pin",
        Offer::Site | Offer::Tab => return mark(cx, &offer.mark, 14, false),
    };
    icon(name, 100, Weight::Medium, cx.theme.muted).boxed().size(14, 14)
}

fn offer_row(cx: Cx, offer: &Suggestion, picked: bool) -> View {
    let t = cx.theme;
    let said = spans([
        (&offer.lead, Font::new(130), t.ink),
        (if offer.after.is_empty() { "" } else { "  " }, Font::new(120), t.muted),
        (&offer.after, Font::new(120), t.muted),
    ])
    .lines(1);
    let mut parts = alloc::vec![glyph(cx, offer), said.grow()];
    if offer.kind == Offer::Tab {
        parts.push(text("Switch to Tab", 110, t.muted));
    }
    if !offer.keys.is_empty() {
        parts.push(key(cx, &offer.keys));
    }
    let line = row(10, parts).pad_x(12).pad_y(9).wide().round(9).does(Action::Entry(
        List::Suggestions,
        offer.id,
        EntryDo::Open,
    ));
    if picked { line.fill(t.wash) } else { line.hover_fill(t.hover) }
}

pub fn key(cx: Cx, keys: &str) -> View {
    text(keys, 110, cx.theme.muted).medium().centred().pad_x(6).height(18).fill(cx.theme.wash).round(5)
}

/// The field itself, with a chip when one site is being searched.
pub fn address_field(cx: Cx, field: Field, prompt: &str, chip: Option<&str>, glass: bool) -> View {
    let t = cx.theme;
    let mut parts = Vec::new();
    if let Some(site) = chip {
        parts.push(text(site, 125, t.ink).medium().centred().pad_x(8).height(22).fill(t.wash).round(7));
    }
    parts.push(typed(cx, field, prompt, 155).grow());
    let inside = row(8, parts).pad_x(22).height(50).wide().border(t.hairline).round(14).shadow(shadow(60, 24, 8));
    let inside = if glass { inside.fill(Fill::Glass(t.ground)) } else { inside.fill(t.ground) };
    inside.does(Action::Field(field, Edit::Focus)).cursor(Cursor::Text)
}

pub fn suggestions(cx: Cx, most: usize) -> Option<View> {
    let t = cx.theme;
    let rows = cx
        .model
        .suggestions
        .iter()
        .take(most)
        .enumerate()
        .map(|(at, offer)| offer_row(cx, offer, at == cx.state.offer));
    (!cx.model.suggestions.is_empty()).then(|| {
        let list = column(0, rows).pad(6).wide().fill(t.ground).border(t.hairline).round(14).shadow(shadow(70, 20, 6));
        list.solid()
    })
}

/// "Search X" with its Tab key, for a site that has a search of its own.
pub fn site_offer(cx: Cx, name: &str) -> View {
    let t = cx.theme;
    let parts = [
        icon("magnifyingglass", 100, Weight::Medium, t.muted).boxed().size(14, 14),
        text(&alloc::format!("Search {name}"), 130, t.ink).grow(),
        key(cx, "Tab"),
    ];
    row(10, parts).pad_x(12).pad_y(9).wide().round(9).hover_fill(t.hover)
}

/// The field over the page, with its list.
pub fn omnibox(cx: Cx, glass: bool) -> View {
    let mut parts = alloc::vec![address_field(cx, Field::Address, "Search or enter address", None, glass)];
    parts.extend(suggestions(cx, 8).map(|list| list.comes(Key::new("suggestions"), Enter::Fade)));
    column(8, parts).width(metrics::FIELD_WIDTH)
}

/// The same field over any app, without the window.
pub fn launcher(cx: Cx) -> View {
    let t = cx.theme;
    let field = address_field(cx, Field::Launcher, "Search or enter address", None, false).shadow(shadow(160, 24, 8));
    let mut parts = alloc::vec![field];
    parts.extend(suggestions(cx, 8).map(|list| list.shadow(shadow(160, 24, 8))));
    if cx.model.suggestions.is_empty() && !cx.model.tabs.is_empty() {
        let tabs = cx.model.tabs.iter().take(6).map(|tab| {
            let said = [
                mark(cx, &tab.mark, 14, false),
                text(controls::label(tab), 130, t.ink),
                text(&tab.site, 120, t.muted).grow(),
            ];
            row(10, said)
                .pad_x(12)
                .pad_y(9)
                .wide()
                .round(9)
                .hover_fill(t.hover)
                .does(Action::Tab(tab.id, TabDo::Select))
        });
        parts
            .push(column(0, tabs).pad(6).wide().fill(t.ground).border(t.hairline).round(14).shadow(shadow(160, 24, 8)));
    }
    column(8, parts).width(metrics::FIELD_WIDTH)
}

/// The address at rest: only the site in ink, the rest quiet.
pub fn at_rest(cx: Cx, tab: &Tab, tenths: i32) -> View {
    let t = cx.theme;
    let site = if tab.site.is_empty() { controls::label(tab) } else { &tab.site };
    let (lead, tail) = match tab.address.split_once(site) {
        Some((lead, tail)) => (lead, tail),
        None => ("", ""),
    };
    let lead = lead.trim_start_matches("https://").trim_start_matches("http://");
    let warn = if matches!(tab.safety, Safety::Plain | Safety::BadCertificate) { "Not secure  " } else { "" };
    let quiet = Font::new(tenths);
    spans([
        (warn, quiet, t.muted),
        (lead, quiet, t.muted),
        (site, quiet.weight(Weight::Medium), t.ink),
        (tail.trim_end_matches('/'), quiet, t.muted),
    ])
    .lines(1)
}

pub fn address_line(cx: Cx) -> View {
    let t = cx.theme;
    let said = match cx.model.active() {
        Some(tab) if !tab.blank => at_rest(cx, tab, 125),
        _ => text("Search or enter address", 125, t.muted),
    };
    row(8, [spacer(), said, spacer()])
        .pad_x(12)
        .height(28)
        .fill(t.wash)
        .hover_fill(t.hover)
        .round(9)
        .cursor(Cursor::Text)
        .does(Action::Show(Panel::Omnibox))
}

pub fn find_bar(cx: Cx) -> View {
    let t = cx.theme;
    let step = |name, tip: &str, act| {
        icon(name, 110, Weight::Medium, t.muted)
            .boxed()
            .size(24, 24)
            .hover_fill(t.wash)
            .capsule()
            .hover_ink(t.muted, t.ink)
            .tip(tip)
            .does(act)
    };
    let open = cx.state.unfolded.contains("find.options");
    let options = step("ellipsis", "Match case, whole words", Action::Unfold("find.options"));
    let mut parts = alloc::vec![
        typed(cx, Field::Find, "Find on page", 125)
            .width(180)
            .does(Action::Field(Field::Find, Edit::Focus))
            .cursor(Cursor::Text),
        text(&cx.model.find, 115, t.muted),
        step("chevron.up", "Previous Match", Action::Run("edit.findPrevious")),
        step("chevron.down", "Next Match", Action::Run("edit.findNext")),
        options,
    ];
    if open {
        for (id, title) in [("find.case", "Match case"), ("find.words", "Whole words")] {
            parts.push(controls::tick(cx, cx.state.on(id), title, Action::Setting(id, Change::Toggle)));
        }
    }
    parts.push(step("xmark", "Close the find field and clear its selection.", Action::Hide(Panel::Find)));
    let bar = row(6, parts).pad_left(16).pad_right(8).pad_y(8).fill(t.ground).border(t.hairline).capsule();
    bar.shadow(shadow(100, 18, 5)).solid()
}

fn tile_letter(name: &str) -> String {
    name.chars()
        .find(|letter| letter.is_alphanumeric())
        .map_or(String::from("·"), |letter| letter.to_uppercase().collect())
}

/// The sites kept on the blank tab.
pub fn home_tiles(cx: Cx) -> View {
    let t = cx.theme;
    let tiles = cx.model.list(List::NewTabs);
    let mut chips: Vec<View> = tiles
        .iter()
        .take(12)
        .map(|tile| {
            let picture = match tile.mark.image {
                Some(_) => mark(cx, &tile.mark, 14, false),
                None => text(&tile_letter(&tile.title), 90, t.muted)
                    .semibold()
                    .boxed()
                    .size(14, 14)
                    .fill(t.ink_at(50))
                    .round(4),
            };
            let away = icon("xmark", 70, Weight::Bold, t.muted)
                .boxed()
                .size(15, 15)
                .fill(t.ground)
                .border(t.hairline)
                .capsule();
            let away = away.offset(4, -5).on_hover().does(Action::Home(HomeDo::RemoveTile(tile.id)));
            let chip = row(6, [picture, text(&tile.title, 120, t.ink_at(780)).max_width(140)])
                .pad_x(10)
                .height(28)
                .capsule()
                .hovers();
            chip.fill(t.ink_at(35))
                .hover_fill(t.ink_at(70))
                .hover_ink(t.ink_at(780), t.ink)
                .does(Action::Home(HomeDo::Tile(tile.id)))
                .menu(Action::Home(HomeDo::EditTile(tile.id)))
                .drags(Drag::Tile(tile.id), Cursor::Hand)
                .over(Place::TOP_RIGHT, away)
        })
        .collect();
    if tiles.len() < 12 {
        let add = row(4, [icon("plus", 100, Weight::Medium, t.muted), text("Add", 120, t.muted)])
            .pad_x(10)
            .height(28)
            .capsule();
        chips.push(
            add.fill(t.ink_at(20))
                .hover_fill(t.ink_at(70))
                .hover_ink(t.muted, t.ink)
                .does(Action::Home(HomeDo::AddTile)),
        );
    }
    flow(Align::Centre, 6, chips).width(metrics::FIELD_WIDTH)
}

pub fn tile_editor(cx: Cx, new: bool) -> View {
    let t = cx.theme;
    let keys = [
        spacer(),
        pill(cx, "Cancel", Action::Home(HomeDo::CancelTile)),
        filled(cx, if new { "Add" } else { "Save" }, Action::Home(HomeDo::SaveTile)),
    ];
    let body = column(
        8,
        [
            text(if new { "Add a site" } else { "Edit site" }, 120, t.ink).medium(),
            controls::field(cx, Field::TileName, "Name").wide(),
            controls::field(cx, Field::TileAddress, "example.com").wide(),
            row(8, keys).wide(),
        ],
    );
    body.pad(14).width(380).fill(t.ground).border(t.hairline).round(14).solid()
}

/// The colours of the first theme pages paint behind a blank tab.
pub const SOLIDS: [u32; 6] = [0xE8DFD0, 0xF3D9CF, 0xD9E4D3, 0xD3DFEA, 0xE4D8EC, 0x2B2B2E];

/// What is behind the blank tab, if anything.
pub fn wall(cx: Cx) -> Option<View> {
    let look = &cx.state.look;
    let strength = u32::from(look.intensity);
    let behind = empty().wide().tall();
    match look.family {
        1 => SOLIDS.get(usize::from(look.solid)).map(|hex| behind.fill(crate::geom::Rgba::hex(*hex).at(strength))),
        2 => {
            let (from, to) = super::spaces::gradient(look.preset)?;
            Some(behind.fill(Fill::Gradient { from: from.at(strength), to: to.at(strength), angle: look.angle }))
        }
        3 => cx.model.wallpaper.map(|image| {
            let picture =
                View::new(Kind::Image { image, letter: String::new(), size: 64, colour: cx.theme.muted }).wide().tall();
            picture.opacity(strength)
        }),
        _ => None,
    }
}

/// A new tab: the field, the sites under it and nothing else.
pub fn blank(cx: Cx) -> View {
    let mut middle = alloc::vec![omnibox(cx, false)];
    if cx.state.typed(Field::Address).is_empty() && cx.model.suggestions.is_empty() {
        middle.push(if cx.state.shows(Panel::TileEditor) { tile_editor(cx, true) } else { home_tiles(cx) });
    }
    let middle = controls::centred_column(14, middle);
    let page = if cx.state.look.upper {
        stack(Place::TOP, [middle.margin(130, 0, 0, 0)])
    } else {
        stack(Place::CENTRE, [middle])
    };
    match wall(cx) {
        Some(wall) => stack(Place::CENTRE, [wall, page.wide().tall()]).wide().tall(),
        None => page.wide().tall(),
    }
}

/// Every open tab, as a list to search.
pub fn tab_finder(cx: Cx) -> View {
    let t = cx.theme;
    let rows = cx.model.tabs.iter().map(|tab| sidebar::tab_row(cx, tab, tab.id == cx.model.active, 0));
    let body = column(
        8,
        [
            controls::hunt(cx, Field::Launcher, "Search Tabs…"),
            hairline(cx),
            scroll("finder", column(2, rows).wide()).wide().max_height(320),
        ],
    );
    controls::raised(cx, body.pad(10).width(metrics::FIELD_WIDTH), 14, shadow(160, 24, 8)).fill(t.ground)
}
