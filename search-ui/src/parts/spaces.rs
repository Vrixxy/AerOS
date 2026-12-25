//! Spaces: their buttons, the card of a new one, their looks, and every space side by side.
use alloc::vec::Vec;

use super::controls::{self, door, filled, hairline, label, mark, pill, segments, switch, text_button};
use super::{Cx, library, settings};
use crate::action::{Action, Choosing, Drag, Field, GroupDo, List, Menu, Panel, SpaceDo, TabDo};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::model::{Look, Space};
use crate::theme::{SPACE_COLOURS, shadow, space_colour};
use crate::view::{
    Align, Columns, Cursor, Fill, Place, View, column, empty, flow, grid, icon, row, scroll, scroll_across, spacer,
    stack, text, words,
};

/// The pictures a space can wear, with what each stands for.
pub const ICONS: [(&str, &str); 24] = [
    ("briefcase", "Work"),
    ("building.2", "Office"),
    ("desktopcomputer", "Desktop"),
    ("laptopcomputer", "Laptop"),
    ("chevron.left.forwardslash.chevron.right", "Code"),
    ("terminal", "Terminal"),
    ("sparkles", "AI"),
    ("brain.head.profile", "Thinking"),
    ("lightbulb", "Ideas"),
    ("gamecontroller", "Games"),
    ("beach.umbrella", "Leisure"),
    ("cup.and.saucer", "Café"),
    ("music.note", "Music"),
    ("film", "Film"),
    ("paintpalette", "Art"),
    ("camera", "Photos"),
    ("house", "Home"),
    ("book", "Reading"),
    ("graduationcap", "Studies"),
    ("cart", "Shopping"),
    ("airplane", "Travel"),
    ("dumbbell", "Sport"),
    ("leaf", "Nature"),
    ("heart", "Personal"),
];

pub const SWATCHES: [(&str, Rgba); 14] = [
    ("Red", Rgba::hex(0xe97871)),
    ("Orange", Rgba::hex(0xe0843e)),
    ("Amber", Rgba::hex(0xc69612)),
    ("Lime", Rgba::hex(0x8bad42)),
    ("Green", Rgba::hex(0x54b66e)),
    ("Teal", Rgba::hex(0x00baaa)),
    ("Cyan", Rgba::hex(0x00b3d4)),
    ("Blue", Rgba::hex(0x53a3f2)),
    ("Indigo", Rgba::hex(0x8696f5)),
    ("Violet", Rgba::hex(0xac89e8)),
    ("Magenta", Rgba::hex(0xce7cc8)),
    ("Pink", Rgba::hex(0xe177a3)),
    ("Graphite", Rgba::hex(0x81868f)),
    ("Sand", Rgba::hex(0xc9b498)),
];

/// Each of Search's gradients, by the first and the last of its colours.
pub const GRADIENTS: [(&str, usize, usize); 6] =
    [("Sunrise", 2, 11), ("Lagoon", 5, 7), ("Orchard", 3, 5), ("Dusk", 8, 1), ("Glacier", 6, 8), ("Ember", 0, 2)];

pub const DIRECTIONS: [(u16, &str, &str); 8] = [
    (0, "arrow.up", "Up"),
    (45, "arrow.up.right", "Up and right"),
    (90, "arrow.right", "Right"),
    (135, "arrow.down.right", "Down and right"),
    (180, "arrow.down", "Down"),
    (225, "arrow.down.left", "Down and left"),
    (270, "arrow.left", "Left"),
    (315, "arrow.up.left", "Up and left"),
];

pub fn symbol(at: u8) -> &'static str {
    ICONS.get(usize::from(at)).map_or("circle.dotted", |(name, _)| name)
}

pub fn gradient(at: u8) -> Option<(Rgba, Rgba)> {
    let (_, from, to) = GRADIENTS.get(usize::from(at))?;
    Some((SWATCHES.get(*from)?.1, SWATCHES.get(*to)?.1))
}

pub fn tint(space: &Space) -> Option<Rgba> {
    match space.look {
        Look::Plain => None,
        Look::Colour(at) => space_colour(at),
        Look::Gradient(at, _) => gradient(at).map(|(from, _)| from),
    }
}

fn button(cx: Cx, space: &Space, at: usize) -> View {
    let t = cx.theme;
    let here = space.id == cx.model.space;
    let ink = tint(space).unwrap_or(if here { t.ink } else { t.greys.muted });
    let what = icon(symbol(space.icon), 120, Weight::Medium, ink).boxed().size(26, 26).round(8);
    let what = if here {
        what.fill(tint(space).map_or(t.greys.wash, |tint| tint.at(if t.dark { 240 } else { 140 })))
            .glides(crate::motion::Key::new("space.live"))
    } else {
        what.hover_fill(t.greys.hover)
    };
    let act = if here { Action::Menu(Menu::Space(space.id)) } else { Action::Space(space.id, SpaceDo::Go) };
    let tip = if at < 9 { alloc::format!("{}   ⌘{}", space.name, at + 1) } else { space.name.clone() };
    what.tip(&tip).does(act).menu(Action::Menu(Menu::Space(space.id))).drags(Drag::Space(space.id), Cursor::Arrow)
}

/// The one button of the space in front, for a foot with no room for the rest.
pub fn dot(cx: Cx) -> Option<View> {
    cx.model.space().map(|space| button(cx, space, 9))
}

pub fn buttons(cx: Cx, vertical: bool) -> View {
    let mut parts: Vec<View> = cx.model.spaces.iter().enumerate().map(|(at, space)| button(cx, space, at)).collect();
    parts.push(door(cx, "plus", cx.state.shows(Panel::NewSpace), "New Space…", Action::Show(Panel::NewSpace)));
    if vertical { column(2, parts) } else { row(2, parts) }
}

fn ring(cx: Cx, icon_at: u8) -> View {
    let t = cx.theme;
    icon(symbol(icon_at), 170, Weight::Medium, t.ink).boxed().size(40, 40).fill(t.wash).round(12)
}

pub fn icon_grid(cx: Cx, picked: u8, act: impl Fn(u8) -> Action) -> View {
    let t = cx.theme;
    let all = (0u8..).zip(ICONS).map(|(at, (name, said))| {
        let on = at == picked;
        let what = icon(name, 120, Weight::Medium, if on { t.ink } else { t.muted }).boxed().size(28, 28).round(8);
        let what = if on { what.fill(t.wash) } else { what.hover_fill(t.hover) };
        what.tip(said).does(act(at))
    });
    grid(Columns::Count(6), 4, all)
}

/// The card a new space starts from, in the column or in the tab strip.
pub fn new_space_card(cx: Cx) -> View {
    let t = cx.theme;
    let picked = u8::try_from(cx.state.choice(Choosing::SpaceIcon)).unwrap_or(0);
    let shared = cx.state.choice(Choosing::SpaceShared) == 0;
    let said = if shared {
        "Signed in wherever your other spaces are."
    } else {
        "Its own cookies and sign-ins, starting from none."
    };
    let head = row(
        10,
        [ring(cx, picked), column(2, [text("New space", 130, t.ink).semibold(), text("Its own tabs.", 115, t.muted)])],
    );
    let keys = [
        pill(cx, "Cancel", Action::Hide(Panel::NewSpace)),
        filled(cx, "Create", Action::Field(Field::SpaceName, crate::action::Edit::Submit)),
    ];
    column(
        12,
        [
            head,
            controls::field(cx, Field::SpaceName, "Name").wide().height(30),
            icon_grid(cx, picked, |at| Action::Choose(Choosing::SpaceIcon, u16::from(at))),
            segments(cx, &["Signed in", "Signed out"], u8::from(!shared), true, |at| {
                Action::Choose(Choosing::SpaceShared, u16::from(at))
            })
            .wide(),
            words(said, 110, t.muted),
            row(8, keys),
        ],
    )
    .wide()
    .pad(12)
}

pub fn new_space_inline(cx: Cx) -> View {
    let picked = u8::try_from(cx.state.choice(Choosing::SpaceIcon)).unwrap_or(0);
    let shared = u8::try_from(cx.state.choice(Choosing::SpaceShared)).unwrap_or(0);
    row(
        8,
        [
            icon(symbol(picked), 120, Weight::Medium, cx.theme.ink).boxed().size(26, 26).fill(cx.theme.wash).round(8),
            controls::small_field(cx, Field::SpaceName, "New space", 160),
            segments(cx, &["Signed in", "Signed out"], shared, false, |at| {
                Action::Choose(Choosing::SpaceShared, u16::from(at))
            }),
            pill(cx, "Cancel", Action::Hide(Panel::NewSpace)),
            filled(cx, "Create", Action::Field(Field::SpaceName, crate::action::Edit::Submit)),
        ],
    )
}

fn swatch(cx: Cx, on: bool, tip: &str, fill: impl Into<Fill>, act: Action) -> View {
    let edge = if on { cx.theme.ink_at(750) } else { Rgba::CLEAR };
    empty().size(22, 22).fill(fill).capsule().boxed().size(28, 28).border(edge).capsule().tip(tip).does(act)
}

fn part(cx: Cx, title: &str, body: View) -> View {
    column(8, [text(title, 110, cx.theme.muted).medium(), body])
}

/// Colour, gradient and strength of a space.
pub fn look_picker(cx: Cx, space: &Space) -> View {
    let t = cx.theme;
    let id = space.id;
    let act = |what| Action::Space(id, what);
    let wash = match space.look {
        Look::Plain => None,
        Look::Colour(at) => space_colour(at).map(|tint| Fill::from(tint.at(300))),
        Look::Gradient(at, angle) => {
            gradient(at).map(|(from, to)| Fill::Gradient { from: from.at(500), to: to.at(500), angle })
        }
    };
    let glyph = icon(symbol(space.icon), 200, Weight::Medium, if wash.is_some() { t.ink } else { t.muted })
        .boxed()
        .wide()
        .tall();
    let glyph = match wash {
        Some(wash) => glyph.fill(wash),
        None => glyph,
    };
    let name = text(&space.name, 110, t.muted).semibold().margin(0, 10, 8, 10);
    let preview =
        stack(Place::BOTTOM_LEFT, [glyph, name]).wide().height(76).fill(t.frame).border(t.hairline).round(12).clipped();
    let colours = (0u8..).zip(SPACE_COLOURS).map(|(at, (name, colour))| {
        let on = space.look == if at == 0 { Look::Plain } else { Look::Colour(at) };
        swatch(cx, on, name, if at == 0 { t.wash } else { colour }, act(SpaceDo::Colour(at)))
    });
    let gradients = (0u8..).zip(GRADIENTS).filter_map(|(at, (name, ..))| {
        let (from, to) = gradient(at)?;
        let on = matches!(space.look, Look::Gradient(now, _) if now == at);
        Some(swatch(cx, on, name, Fill::Gradient { from, to, angle: 135 }, act(SpaceDo::Gradient(at))))
    });
    let mut parts = alloc::vec![
        preview,
        part(cx, "Colour", row(4, colours)),
        part(cx, "Gradient", row(4, gradients)),
        part(
            cx,
            "Strength",
            segments(cx, &["Subtle", "Medium", "Strong"], space.strength, true, |at| act(SpaceDo::Strength(at))).wide()
        )
        .dim_unless(space.look != Look::Plain, 450),
    ];
    let open = cx.state.unfolded.contains("space.gradient");
    let arrow = icon(if open { "chevron.down" } else { "chevron.right" }, 90, Weight::Semibold, t.muted);
    parts.push(row(6, [arrow, text("Custom gradient", 110, t.muted).medium()]).does(Action::Unfold("space.gradient")));
    if open {
        let angle = if let Look::Gradient(_, angle) = space.look { angle } else { 135 };
        let ways = DIRECTIONS.map(|(to, name, tip)| {
            let on = to == angle;
            let what = icon(name, 110, Weight::Medium, if on { t.ink } else { t.muted }).boxed().size(30, 24).round(6);
            if on { what.fill(t.wash) } else { what.hover_fill(t.hover) }.tip(tip).does(act(SpaceDo::Angle(to)))
        });
        let picks = SWATCHES
            .map(|(name, colour)| empty().size(22, 22).fill(colour).capsule().tip(name).does(act(SpaceDo::Look)));
        parts.push(grid(Columns::Count(7), 10, picks));
        parts.push(row(1, ways));
        parts.push(row(8, [text("Grain", 120, t.ink), spacer(), switch(cx, space.grain, act(SpaceDo::Grain))]).wide());
    }
    controls::raised(cx, column(16, parts).pad(16).width(288), 12, shadow(160, 24, 8))
}

fn tray_button(cx: Cx, name: &'static str, title: &str, on: bool, act: Action) -> View {
    let t = cx.theme;
    let ink = if on { t.ink } else { t.muted };
    let parts = [icon(name, 190, Weight::Regular, ink), text(title, 100, ink)];
    let what = controls::centred_column(5, parts).boxed().size(68, 56).round(10).does(act);
    if on { what.fill(t.wash) } else { what.hover_fill(t.hover) }
}

fn spread_panel(cx: Cx, space: &Space) -> View {
    let t = cx.theme;
    let here = space.id == cx.model.space;
    let glyph = icon(symbol(space.icon), 120, Weight::Medium, tint(space).unwrap_or(t.muted));
    let head = row(8, [glyph, text(&space.name, 125, t.ink).semibold().grow()])
        .pad_x(10)
        .height(32)
        .wide()
        .does(Action::Space(space.id, SpaceDo::Go));
    let tabs = if here { &cx.model.tabs } else { &space.tabs };
    let mut rows: Vec<View> = Vec::new();
    if here {
        rows.extend(cx.model.groups.iter().map(|group| {
            let count = tabs.iter().filter(|tab| tab.group == Some(group.id)).count();
            let parts =
                [text(&group.name, 120, t.muted).medium().grow(), text(&alloc::format!("{count}"), 105, t.faint)];
            row(6, parts).pad_x(10).height(26).wide().does(Action::Group(group.id, GroupDo::Fold))
        }));
    }
    rows.extend(tabs.iter().map(|tab| {
        let parts = [mark(cx, &tab.mark, 14, tab.asleep), text(label(tab), 120, t.ink_at(800)).grow()];
        let line = row(8, parts)
            .pad_x(10)
            .height(28)
            .wide()
            .round(8)
            .hover_fill(t.hover)
            .drags(Drag::Tab(tab.id), Cursor::Arrow);
        line.does(Action::Tab(tab.id, TabDo::Select)).menu(Action::Menu(Menu::Tab(tab.id)))
    }));
    if rows.is_empty() {
        rows.push(text("No tabs", 120, t.muted).pad_x(10).pad_y(8));
    }
    let body = column(0, [head, column(1, rows).wide()]).pad(6).width(200).tall();
    let body = body.fill(t.ground).border(if here { t.ink_at(300) } else { t.hairline }).round(10);
    match tint(space) {
        Some(tint) => body.fill(tint.at(if t.dark { 200 } else { 110 })),
        None => body,
    }
}

/// Every space in a column of its own, with the tray of lists beneath.
pub fn spread(cx: Cx) -> View {
    let (t, state) = (cx.theme, cx.state);
    let shown = [
        Panel::SpreadBookmarks,
        Panel::SpreadDownloads,
        Panel::SpreadSettings,
        Panel::SpreadHistory,
        Panel::SpreadArchive,
    ];
    let shown = shown.into_iter().find(|panel| state.shows(*panel));
    let body = match shown {
        Some(Panel::SpreadBookmarks) => library::bookmarks_body(cx),
        Some(Panel::SpreadDownloads) => library::downloads_body(cx),
        Some(Panel::SpreadSettings) => settings::body(cx),
        Some(Panel::SpreadHistory) => library::history_body(cx),
        Some(Panel::SpreadArchive) => library::archive_body(cx),
        _ => scroll_across(
            "spread",
            row_top(
                10,
                cx.model.spaces.iter().enumerate().map(|(at, space)| {
                    let wait = u16::try_from(at.min(6)).unwrap_or(6) * 50;
                    spread_panel(cx, space)
                        .comes(
                            crate::motion::Key::of("spread", u64::from(space.id.0)),
                            crate::motion::Enter::Shift(crate::geom::Point::new(0, 24)),
                        )
                        .after(wait)
                }),
            ),
        )
        .tall(),
    };
    let body = if shown.is_some() { scroll("spread.page", body.max_width(600)).wide().tall() } else { body };
    let of = |panel| shown == Some(panel);
    let tray = row(
        4,
        [
            tray_button(cx, "square.on.square", "Spaces", shown.is_none(), shown.map_or(Action::Outside, Action::Hide)),
            tray_button(cx, "bookmark", "Bookmarks", of(Panel::SpreadBookmarks), Action::Show(Panel::SpreadBookmarks)),
            tray_button(
                cx,
                "arrow.down.circle",
                "Downloads",
                of(Panel::SpreadDownloads),
                Action::Show(Panel::SpreadDownloads),
            ),
            tray_button(cx, "gearshape", "Settings", of(Panel::SpreadSettings), Action::Show(Panel::SpreadSettings)),
            tray_button(cx, "clock", "History", of(Panel::SpreadHistory), Action::Show(Panel::SpreadHistory)),
            tray_button(cx, "archivebox", "Archive", of(Panel::SpreadArchive), Action::Show(Panel::SpreadArchive)),
            spacer(),
            door(cx, "rectangle.split.3x1", true, "Put the spaces away", Action::Hide(Panel::SpacesSpread)),
        ],
    );
    column(0, [body.pad(10).wide().grow(), hairline(cx), tray.pad_x(14).height(84).wide()])
        .wide()
        .tall()
        .fill(t.frame)
        .solid()
}

fn row_top(gap: i32, parts: impl IntoIterator<Item = View>) -> View {
    crate::view::row_at(Align::Start, gap, parts)
}

/// Asks which space a link from another app goes to.
pub fn link_chooser(cx: Cx, address: &str, site: &str) -> View {
    let t = cx.theme;
    let marked = usize::from(cx.state.choice(Choosing::LinkSpace));
    let always = cx.state.choice(Choosing::LinkAlways) != 0;
    let head = column(2, [text("Open in…", 130, t.ink).semibold(), text(address, 120, t.muted)]).margin(8, 12, 6, 12);
    let rows = cx.model.spaces.iter().enumerate().map(|(at, space)| {
        let glyph =
            icon(symbol(space.icon), 120, Weight::Medium, tint(space).unwrap_or(t.muted)).boxed().size(26, 26).round(8);
        let glyph = glyph.fill(tint(space).map_or(Rgba::CLEAR, |tint| tint.at(140)));
        let mut parts = alloc::vec![glyph, text(&space.name, 130, t.ink).grow()];
        if at < 10 {
            parts.push(text(&alloc::format!("{}", (at + 1) % 10), 120, t.muted));
        }
        let line = row(10, parts).pad_x(12).pad_y(4).wide().round(9).does(Action::Space(space.id, SpaceDo::Go));
        if at == marked { line.fill(t.wash) } else { line.hover_fill(t.hover) }
    });
    let mut foot = Vec::new();
    if !site.is_empty() {
        let turn = Action::Choose(Choosing::LinkAlways, u16::from(!always));
        foot.push(row(
            8,
            [switch(cx, always, turn), text(&alloc::format!("Always open {site} links here"), 120, t.ink)],
        ));
    }
    let keys = if site.is_empty() {
        "1–0 or Return opens · Esc cancels"
    } else {
        "1–0 or Return opens · Space: Always · Esc cancels"
    };
    foot.push(text(keys, 105, t.muted));
    let foot = column(8, foot).margin(9, 12, 6, 12);
    let body = column(0, [head, column(0, rows).wide(), hairline(cx).margin(6, 0, 0, 0), foot]);
    controls::raised(cx, body.pad(6).width(360), 14, shadow(160, 24, 8))
}

/// The pages of a small window's button that opens it in another space.
pub fn open_in(cx: Cx) -> View {
    let t = cx.theme;
    let name = cx.model.space().map_or("Search", |space| space.name.as_str());
    let title = text(&alloc::format!("Open in {name}"), 115, t.ink).max_width(180).pad_left(10).pad_right(8).pad_y(5);
    let title = title.hover_fill(t.hover).does(Action::Tab(cx.model.active, TabDo::BringHere));
    let more = icon("chevron.down", 85, Weight::Semibold, t.ink).pad_x(7).pad_y(8).hover_fill(t.hover);
    let more = more.tip("Open in Another Space").does(Action::Show(Panel::OtherSpaces));
    row(0, [title, empty().size(1, 16).fill(t.hairline), more]).fill(t.ground).border(t.hairline).capsule().clipped()
}

pub fn others_menu(cx: Cx) -> View {
    let t = cx.theme;
    let rows = cx.model.spaces.iter().filter(|space| space.id != cx.model.space).map(|space| {
        let glyph = icon(symbol(space.icon), 120, Weight::Regular, tint(space).unwrap_or(t.muted)).width(16);
        let line = row(8, [glyph, text(&space.name, 130, t.ink).grow()]).pad_x(10).height(26).wide().round(6);
        line.hover_fill(t.hover).does(Action::Space(space.id, SpaceDo::Go))
    });
    controls::raised(cx, column(0, rows).pad(5).width(200), 10, shadow(120, 14, 6))
}

/// The list of spaces in the settings, each with its own controls.
pub fn list(cx: Cx) -> View {
    let t = cx.theme;
    let last = cx.model.spaces.len();
    let rows = cx.model.spaces.iter().enumerate().map(|(at, space)| {
        let id = space.id;
        let glyph = icon(symbol(space.icon), 120, Weight::Medium, tint(space).unwrap_or(t.muted))
            .boxed()
            .size(26, 26)
            .fill(t.wash)
            .round(7);
        let kept = if space.shared { "Signed in with your other spaces" } else { "Signed out, with its own cookies" };
        let order = [
            settings::order_button(cx, "chevron.up", at > 0, Action::Drag(Drag::Space(id), moved(-1))),
            settings::order_button(cx, "chevron.down", at + 1 < last, Action::Drag(Drag::Space(id), moved(1))),
        ];
        let tools = flow(
            Align::End,
            6,
            [
                pill(cx, "Rename…", Action::Space(id, SpaceDo::Rename)),
                pill(cx, "Colour…", Action::Space(id, SpaceDo::Look)),
                text_button(cx, "Delete…", t.danger, Action::Space(id, SpaceDo::Delete)),
            ],
        );
        row(
            12,
            [glyph, column(2, [text(&space.name, 130, t.ink), text(kept, 115, t.muted)]).grow(), tools, row(2, order)],
        )
        .pad_x(14)
        .pad_y(9)
    });
    controls::card(cx, rows)
}

fn moved(by: i32) -> crate::action::Dragged {
    crate::action::Dragged { by: crate::geom::Point { x: 0, y: by }, ..Default::default() }
}

pub fn shared_sign_ins(cx: Cx) -> Vec<View> {
    let t = cx.theme;
    let query = cx.state.typed(Field::SharedSignIns);
    let sites = cx.model.list(List::SharedSignIns);
    let part = |shared: bool| {
        let rows = sites.iter().filter(move |site| site.on == shared && library::matches(site, query));
        rows.map(|site| {
            let said = column(3, [text(&site.title, 130, t.ink), words(&site.detail, 115, t.muted).lines(2)]).grow();
            let turn = Action::Entry(List::SharedSignIns, site.id, crate::action::EntryDo::Toggle);
            row(12, [mark(cx, &site.mark, 20, false), said, switch(cx, site.on, turn)]).pad_x(14).pad_y(10)
        })
        .collect::<Vec<View>>()
    };
    let note = "A shared sign-in is one session, even after you stop sharing it: the spaces still hold the same cookie, so signing out in one can sign out the others. To give a space its own, sign in there again.";
    let intro = "Choose which sites' sign-ins follow every space. A shared site signs you in once, and its cookies follow the rest; everything else stays in the space it was signed in. Private tabs never share.";
    let refresh = pill(cx, "Refresh", Action::Page(List::SharedSignIns, crate::action::PageDo::Refresh));
    let info = icon("info.circle", 110, Weight::Medium, t.muted);
    let mut out = alloc::vec![
        controls::top_row(12, [words(intro, 120, t.muted).grow(), refresh]).wide(),
        column(
            10,
            [
                controls::hunt(cx, Field::SharedSignIns, "Find a site"),
                controls::top_row(7, [info, words(note, 115, t.muted).grow()]).wide()
            ]
        )
        .wide(),
    ];
    let (shared, apart) = (part(true), part(false));
    if sites.is_empty() {
        out.push(controls::card(cx, [controls::nothing(cx, "No cookies yet. Open a site and sign in, then Refresh.")]));
    } else if shared.is_empty() && apart.is_empty() {
        out.push(controls::card(cx, [controls::nothing(cx, &alloc::format!("No site called “{}”.", query.trim()))]));
    }
    if !shared.is_empty() {
        out.push(controls::block_of(cx, "Shared with every space", "person.2", [controls::card(cx, shared)]));
    }
    if !apart.is_empty() {
        out.push(controls::block_of(cx, "Not shared", "square.stack.3d.up", [controls::card(cx, apart)]));
    }
    out
}
