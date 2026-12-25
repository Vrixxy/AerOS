//! The whole window: the column or the strip, the page, and everything that floats over them.
use alloc::string::String;
use alloc::vec::Vec;

use crate::action::{Action, Ask, Menu, Panel};
use crate::geom::{Point, Rgba};
use crate::model::Tab;
use crate::motion::{Enter, Key};
use crate::parts::controls::{self, centred_column, hairline};
use crate::parts::{
    Cx, library, menus, omnibox, pages, peek, prompts, settings, sidebar, spaces, split, tabbar, welcome,
};
use crate::theme::{Ground, metrics, shadow};
use crate::view::{Place, View, column, empty, row, stack};

/// What the host's side of the window is: its size in points, the room its own buttons
/// take, and what it draws where a page goes.
pub struct Host<'a> {
    pub width: i32,
    pub height: i32,
    /// None on a system that keeps its window buttons elsewhere.
    pub lights: i32,
    pub page: &'a dyn Fn(&Tab) -> View,
    pub notes: &'a [welcome::Notes],
    /// Where the menu that is open was asked for, in points.
    pub menu_at: Point,
}

/// The key of the page's place; ask [`crate::ui::Ui::place_of`] where it is.
pub const PAGE: Key = Key::new("page");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tabs {
    Top,
    Left,
    Right,
    Icons,
}

fn layout(cx: Cx) -> Tabs {
    match cx.state.pick("tabs.layout") {
        0 => Tabs::Top,
        2 => Tabs::Right,
        3 => Tabs::Icons,
        _ => Tabs::Left,
    }
}

fn page_of(cx: Cx, host: &Host, tab: &Tab) -> View {
    if let Some(trouble) = tab.trouble {
        return prompts::trouble(cx, tab, trouble, host.width);
    }
    if tab.blank { omnibox::blank(cx) } else { (host.page)(tab) }
}

/// The page or the split, with the bars over it.
fn stage(cx: Cx, host: &Host) -> View {
    let t = cx.theme;
    let mut parts = Vec::new();
    if cx.state.on("toolbar.shown") {
        parts.push(tabbar::toolbar(cx));
        parts.push(hairline(cx));
    }
    if cx.state.on("bookmarks.bar") {
        parts.push(library::bookmarks_bar(cx));
        parts.push(hairline(cx));
    }
    let page = match (&cx.model.split, cx.model.active()) {
        (Some(pair), Some(tab)) if pair.tabs.contains(&tab.id) => split::stage(cx, pair, |tab| page_of(cx, host, tab)),
        (_, Some(tab)) => page_of(cx, host, tab),
        _ => omnibox::blank(cx),
    };
    parts.push(page.wide().grow());
    let page = column(0, parts).wide().tall().fill(t.ground);
    let page = page.over_maybe(
        Place::TOP_RIGHT,
        cx.state.shows(Panel::Find).then(|| {
            omnibox::find_bar(cx).margin(10, 12, 0, 0).comes(Key::new("find"), Enter::Shift(Point::new(0, -40)))
        }),
    );
    let page = page.over_maybe(
        Place::BOTTOM_LEFT,
        (!cx.model.link.is_empty()).then(|| {
            prompts::link_bubble(cx, &cx.model.link).margin(0, 0, 10, 10).comes(Key::new("link"), Enter::Fade)
        }),
    );
    let develops = cx.model.active().filter(|tab| !tab.blank && cx.state.on("site.developer"));
    let page = page.over_maybe(
        Place::TOP,
        develops.map(|tab| {
            pages::dev_bar(cx, tab).margin(10, 0, 0, 0).comes(Key::new("dev"), Enter::Shift(Point::new(0, -20)))
        }),
    );
    page.over(Place::BOTTOM, standing(cx).margin(0, 0, 18, 0))
}

/// The questions and the news at the foot of the page.
fn standing(cx: Cx) -> View {
    let mut parts: Vec<View> = Vec::new();
    parts.extend(prompts::toasts(cx).map(|view| view.comes(Key::new("toast"), Enter::Shift(Point::new(0, 30)))));
    parts.extend(prompts::recording(cx));
    let asked = cx.model.questions.iter().filter(|one| !stops(one.ask)).take(3);
    parts.extend(
        asked.map(|one| {
            prompts::question(cx, one).comes(Key::of("ask", one.ask as u64), Enter::Shift(Point::new(0, 30)))
        }),
    );
    centred_column(8, parts)
}

/// Whether a question stands over the whole window.
fn stops(ask: Ask) -> bool {
    matches!(ask, Ask::Dialog | Ask::Quit | Ask::Extension | Ask::Join | Ask::OpenApp | Ask::HomePage | Ask::IPhone)
}

/// The page with its card or its edge, and what stands beside it.
fn beside(cx: Cx, host: &Host, tabs: Tabs) -> View {
    let t = cx.theme;
    let cards = cx.state.pick("layout.cards") == 0 && tabs != Tabs::Top;
    let page = stage(cx.on(Ground::White), host);
    let page = if cards {
        page.border(t.ink_at(80)).round(metrics::CARD_RADIUS).clipped().shadow(shadow(70, 6, 1))
    } else {
        page.clipped()
    };
    let mut parts = alloc::vec![page.key(PAGE).grow().tall()];
    if cx.state.shows(Panel::SidePanel) {
        let panel = library::downloads_side(cx).fill(t.ground).border(t.hairline);
        parts.push(pages::side_panel_beside(cx, false, panel).comes(Key::new("side.panel"), Enter::Edge(Place::RIGHT)));
    }
    let gap = metrics::CARD_GAP;
    let bare = cx.state.sidebar_hidden;
    let room = row(0, parts).grow().tall();
    match (cards, tabs) {
        (true, Tabs::Right) => room.pad(gap).pad_right(if bare { gap } else { 0 }),
        (true, _) => room.pad(gap).pad_left(if bare { gap } else { 0 }),
        _ => room,
    }
}

/// A panel over the window, on a ground that is a little darker and closes it.
fn sheet(name: &'static str, close: Action, panel: View) -> View {
    let ground = empty().wide().tall().fill(Rgba::BLACK.at(100)).does(close).cursor(crate::view::Cursor::Arrow);
    let panel = panel.solid().comes(Key { kind: "panel", name, id: 0 }, Enter::Scale(970, Place::CENTRE));
    stack(Place::CENTRE, [ground, panel]).wide().tall().comes(Key { kind: "sheet", name, id: 0 }, Enter::Fade)
}

/// A panel that hangs from a button, closed by a press beside it.
fn hanging(name: &'static str, close: Action, place: Place, at: [i32; 4], panel: View) -> View {
    let [top, right, bottom, left] = at;
    let ground = empty().wide().tall().does(close).cursor(crate::view::Cursor::Arrow);
    let panel = panel.solid().comes(Key { kind: "panel", name, id: 0 }, Enter::Scale(970, place));
    stack(Place::TOP_LEFT, [ground, stack(place, [panel.margin(top, right, bottom, left).slides()]).wide().tall()])
        .wide()
        .tall()
}

fn panels(cx: Cx, host: &Host, tabs: Tabs) -> Vec<View> {
    let state = cx.state;
    let side = if state.sidebar_hidden { 0 } else { state.sidebar_width };
    let mut out = Vec::new();
    let foot = |name, panel, view| match tabs {
        Tabs::Top => hanging(name, Action::Hide(panel), Place::TOP_RIGHT, [metrics::STRIP + 4, 12, 0, 0], view),
        Tabs::Right => hanging(name, Action::Hide(panel), Place::BOTTOM_RIGHT, [0, 12, 48, 0], view),
        _ => hanging(name, Action::Hide(panel), Place::BOTTOM_LEFT, [0, 0, 48, 12], view),
    };
    let over_page = !cx.model.active().is_some_and(|tab| tab.blank);
    for panel in &state.panels {
        let close = Action::Hide(*panel);
        out.push(match panel {
            Panel::Settings => sheet("settings", close, settings::panel(cx)),
            Panel::History => sheet("history", close, library::history(cx)),
            Panel::Downloads => sheet("downloads", close, library::downloads(cx)),
            Panel::Bookmarks => sheet("bookmarks", close, library::bookmarks(cx)),
            Panel::Archive => sheet("archive", close, library::archive(cx)),
            Panel::Passwords => sheet("passwords", close, library::passwords(cx)),
            Panel::Import => sheet("import", close, library::import(cx)),
            Panel::WhatsNew => sheet("news", close, welcome::whats_new(cx)),
            Panel::ReleaseNotes => sheet("notes", close, welcome::release_notes(cx, host.notes)),
            Panel::About => {
                sheet("about", close, controls::raised(cx, welcome::about_window(cx), 16, shadow(160, 34, 12)))
            }
            Panel::Hidden => hanging("hidden", close, Place::TOP, [60, 0, 0, 0], library::hidden(cx)),
            Panel::SiteStyle => {
                hanging("style", close, Place::TOP_RIGHT, [60, 20, 0, 0], pages::style_panel(cx, 380, 220))
            }
            Panel::Assistant => hanging("assistant", close, Place::TOP_RIGHT, [60, 20, 0, 0], pages::assistant(cx)),
            Panel::BookmarkEditor => {
                hanging("bookmark", close, Place::TOP_RIGHT, [60, 20, 0, 0], library::bookmark_card(cx, ""))
            }
            Panel::BookmarksMenu => foot("bookmarks.menu", *panel, library::bookmarks_menu(cx)),
            Panel::ExtensionMenu => foot("extensions", *panel, menus::extensions(cx)),
            Panel::OtherSpaces => foot("spaces.others", *panel, spaces::others_menu(cx)),
            Panel::SpaceLook => match cx.model.space() {
                Some(space) => foot("space.look", *panel, spaces::look_picker(cx, space)),
                None => continue,
            },
            Panel::BackHistory | Panel::ForwardHistory => hanging(
                "trail",
                close,
                Place::TOP_LEFT,
                [44, 0, 0, 90],
                pages::trail_preview(cx, *panel == Panel::ForwardHistory),
            ),
            Panel::SiteCard => match cx.model.active() {
                Some(tab) => hanging("site", close, Place::TOP_LEFT, [60, 0, 0, side + 20], menus::site_card(cx, tab)),
                None => continue,
            },
            Panel::Omnibox if over_page => {
                let down = (host.height / 5).clamp(60, 200);
                hanging("omnibox", close, Place::TOP, [down, 0, 0, side], omnibox::omnibox(cx, true))
            }
            Panel::Launcher => sheet("launcher", close, omnibox::launcher(cx)),
            Panel::LinkChooser => sheet("link", close, spaces::link_chooser(cx, &cx.model.link, "")),
            Panel::Switcher => split::switcher(cx, cx.model.active).comes(Key::new("switcher"), Enter::Fade),
            Panel::SpacesSpread => spaces::spread(cx).comes(Key::new("spread"), Enter::Fade),
            Panel::PeekMission => peek::mission(cx).comes(Key::new("mission"), Enter::Fade),
            Panel::Peek => match cx.model.peeks.first() {
                Some(tab) => peek::layer(cx, tab, page_of(cx, host, tab)).comes(Key::new("peek"), Enter::Fade),
                None => continue,
            },
            _ => continue,
        });
    }
    out
}

/// Keeps a menu asked for at a point inside the window.
fn menu(cx: Cx, host: &Host, which: Menu) -> Option<View> {
    let view = menus::open(cx, which)?;
    let (right, low) = (host.menu_at.x > host.width / 2, host.menu_at.y > host.height / 2);
    let place = match (right, low) {
        (false, false) => Place::TOP_LEFT,
        (true, false) => Place::TOP_RIGHT,
        (false, true) => Place::BOTTOM_LEFT,
        (true, true) => Place::BOTTOM_RIGHT,
    };
    let at = [
        if low { 0 } else { host.menu_at.y },
        if right { host.width - host.menu_at.x } else { 0 },
        if low { host.height - host.menu_at.y } else { 0 },
        if right { 0 } else { host.menu_at.x },
    ];
    Some(hanging("menu", Action::Outside, place, at.map(|by| by.max(6)), view))
}

/// The window, as one view for [`crate::ui::Ui::lay_out`].
pub fn window(cx: Cx, host: &Host) -> View {
    let state = cx.state;
    if state.whole
        && let Some(tab) = cx.model.active()
    {
        return page_of(cx, host, tab).wide().tall().clipped().key(PAGE).grow();
    }
    let tabs = layout(cx);
    let cards = state.pick("layout.cards") == 0;
    let ground = if tabs == Tabs::Top || !cards { Ground::White } else { Ground::Frame };
    let column_of = |on_right: bool| {
        let cx = cx.on(ground);
        let lights = if on_right { 10 } else { host.lights };
        let side = if tabs == Tabs::Icons {
            sidebar::icon_column(cx, if lights > 10 { 36 } else { 10 })
        } else {
            sidebar::sidebar(cx, lights)
        };
        side.comes(Key::new("column"), Enter::Edge(if on_right { Place::RIGHT } else { Place::LEFT }))
    };
    let mut body = Vec::new();
    match tabs {
        Tabs::Top => {
            let strip = (!state.sidebar_hidden).then(|| {
                tabbar::tab_bar(cx.on(ground), host.width, host.lights)
                    .comes(Key::new("column"), Enter::Edge(Place::TOP))
            });
            body.extend(strip);
            body.push(beside(cx, host, tabs).wide());
        }
        Tabs::Right => {
            body.push(beside(cx, host, tabs));
            body.extend((!state.sidebar_hidden).then(|| column_of(true)));
        }
        _ => {
            body.extend((!state.sidebar_hidden).then(|| column_of(false)));
            if !state.sidebar_hidden && !cards {
                body.push(controls::upright(cx));
            }
            body.push(beside(cx, host, tabs));
        }
    }
    let body = if tabs == Tabs::Top { column(0, body) } else { row(0, body) };
    let mut layers = alloc::vec![body.wide().tall()];
    if state.sidebar_hidden && state.shows(Panel::FloatingSidebar) && tabs != Tabs::Top {
        let side = sidebar::sidebar(cx, host.lights)
            .fill(cx.theme.frame)
            .border(cx.theme.hairline)
            .round(12)
            .clipped()
            .shadow(shadow(180, 24, 6));
        let side = side.solid().margin(8, 0, 8, 8).comes(Key::new("floating"), Enter::Edge(Place::LEFT));
        layers.push(row(0, [side]).tall());
    }
    layers.extend(panels(cx, host, tabs));
    layers.extend(state.menu.and_then(|which| menu(cx, host, which)));
    if let Some(one) = cx.model.questions.iter().find(|one| stops(one.ask)) {
        layers.push(sheet("question", Action::Answer(one.ask, crate::action::Reply::No), prompts::question(cx, one)));
    }
    if state.shows(Panel::Welcome) {
        layers.push(welcome::welcome(cx).comes(Key::new("welcoming"), Enter::Fade));
    }
    let ground = if ground == Ground::White { cx.theme.ground } else { cx.theme.frame };
    stack(Place::TOP_LEFT, layers).wide().tall().fill(ground)
}

pub fn title(cx: Cx) -> String {
    tabbar::window_title(cx)
}
