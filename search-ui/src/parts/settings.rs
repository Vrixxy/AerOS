//! The settings: their rail, their pages, and the row each setting is drawn as.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::controls::{
    always, block_of, caption, card, chooser, door, field, filled, hairline, hunt, key_box, line, mark, nothing, pill,
    pill_in, plate, secret, segments, slider, small, small_field, steps, switch, tick, upright,
};
use super::{Cx, library, omnibox, prompts, spaces, welcome};
use crate::action::{
    Action, AssistantDo, Change, Choosing, DevDo, Drag, EntryDo, Field, List, Menu, PageDo, Panel, ThemeDo, WelcomeDo,
};
use crate::canvas::Weight;
use crate::data::{COMMANDS, ITEMS};
use crate::geom::Rgba;
use crate::motion::{Enter, Key};
use crate::settings::{self, Choice, Item, Kind, Page};
use crate::state::State;
use crate::theme::{Theme, shadow};
use crate::view::{
    Columns, Cursor, Fill, Kind as Shape, Place, View, column, empty, flow, grid, icon, row, scroll, spacer, stack,
    text, words,
};

const BLOCKS: [&[Page]; 3] = [
    &[Page::WhatsNew, Page::General, Page::Appearance, Page::Themes, Page::Tabs, Page::Browsing, Page::Spaces],
    &[Page::Passwords, Page::Privacy, Page::Ai, Page::Extensions, Page::Keyboard],
    &[Page::About],
];

const PROVIDERS: [&str; 7] = ["On this Mac", "Ollama", "LM Studio", "OpenAI", "Anthropic", "Google", "OpenRouter"];

fn page_row(cx: Cx, page: Page) -> View {
    let t = cx.theme;
    let on = cx.state.page == page && cx.state.typed(Field::Settings).is_empty();
    let ink = if on { t.ink } else { t.ink_at(780) };
    let parts = [
        icon(page.icon(), 115, Weight::Medium, if on { t.ink } else { t.muted }).width(16),
        text(page.title(), 125, ink).grow(),
    ];
    let line = row(9, parts).pad_x(10).height(27).wide().round(8).does(Action::Settings(page));
    if on {
        line.fill(t.ground).shadow(shadow(60, 3, 1)).glides(Key::new("settings.live"))
    } else {
        line.hover_fill(t.hover)
    }
}

fn rail(cx: Cx) -> View {
    let mut parts = alloc::vec![
        text("Settings", 130, cx.theme.ink).semibold().margin(14, 10, 10, 10),
        hunt(cx, Field::Settings, "Find a setting").margin(0, 0, 10, 0),
    ];
    for (at, block) in BLOCKS.iter().enumerate() {
        if !block.iter().any(|page| cx.offered(&Action::Settings(*page))) {
            continue;
        }
        if at > 0 {
            parts.push(hairline(cx).margin(7, 10, 7, 10));
        }
        parts.extend(block.iter().filter(|page| cx.offered(&Action::Settings(**page))).map(|page| page_row(cx, *page)));
    }
    scroll("settings.rail", column(2, parts).wide()).pad(8).width(196).tall().fill(cx.theme.wash.at(450))
}

/// The settings as a card over the window.
pub fn panel(cx: Cx) -> View {
    let close = door(cx, "xmark", false, "Done   esc", Action::Hide(Panel::Settings)).offset(-10, 10);
    let inside = row(0, [rail(cx), upright(cx), scroll("settings", body(cx).pad(22)).grow().tall()]);
    let inside = inside.size(720, 540).over(Place::TOP_RIGHT, close);
    super::controls::raised(cx, inside, 16, shadow(160, 34, 12))
}

/// The settings as a page of their own.
pub fn tabbed(cx: Cx) -> View {
    let middle = stack(Place::TOP, [body(cx).max_width(600)]).wide().pad(26);
    row(0, [rail(cx), upright(cx), scroll("settings.page", middle).grow().tall()]).wide().tall().fill(cx.theme.ground)
}

pub fn body(cx: Cx) -> View {
    let query = cx.state.typed(Field::Settings);
    if !query.trim().is_empty() {
        return results(cx, query);
    }
    let page = cx.state.page;
    let mut parts = alloc::vec![text(page.title(), 170, cx.theme.ink).semibold()];
    parts.extend(match page {
        Page::Themes => alloc::vec![themes(cx)],
        Page::SignIns => spaces::shared_sign_ins(cx),
        Page::Ai => alloc::vec![ai(cx)],
        Page::Extensions => alloc::vec![extensions(cx)],
        Page::WhatsNew => {
            alloc::vec![welcome::highlights(cx), pill(cx, "Every version", Action::Show(Panel::ReleaseNotes))]
        }
        _ => groups(cx, page),
    });
    match page {
        Page::Spaces => {
            parts.push(block_of(cx, "Your spaces", "square.stack", [spaces::list(cx)]));
            parts.push(profiles(cx));
            parts.push(routes(cx));
        }
        Page::Passwords => {
            parts.push(cards_and_places(cx));
            parts.push(apple_passwords(cx));
        }
        Page::Privacy if cx.offered(&Action::Page(List::Paused, PageDo::Add)) => {
            parts.push(shield(cx));
            parts.push(proxy(cx));
            parts.push(block_of(cx, "Site permissions", "checkmark.shield", [prompts::permissions(cx)]));
            parts.push(library::clearing(cx));
        }
        Page::Keyboard => parts.push(shortcuts(cx)),
        Page::About => parts.insert(1, welcome::about(cx)),
        _ => {}
    }
    column(22, parts).wide().comes(Key::of("settings.page", page as u64), Enter::Fade)
}

fn results(cx: Cx, query: &str) -> View {
    let mut parts = alloc::vec![text("Results", 170, cx.theme.ink).semibold()];
    let mut any = false;
    for page in Page::ALL {
        let found = ITEMS.iter().filter(|item| {
            settings::group(item.group).is_some_and(|group| group.page == page)
                && does(cx, item)
                && settings::found(item, query)
        });
        let rows: Vec<View> = found.take(24).map(|item| setting_row(cx, item)).collect();
        if !rows.is_empty() {
            any = true;
            let title = text(page.title(), 115, cx.theme.muted).medium().does(Action::Settings(page));
            parts.push(column(8, [title, super::controls::card_inset(cx, 52, rows)]).wide());
        }
    }
    if !any {
        parts.push(card(cx, [nothing(cx, &format!("No setting called “{}”.", query.trim()))]));
    }
    column(18, parts).wide()
}

fn groups(cx: Cx, page: Page) -> Vec<View> {
    let mut parts: Vec<View> = settings::groups(page)
        .filter_map(|group| {
            let rows: Vec<View> = settings::items(group.id)
                .filter(|item| does(cx, item))
                .map(|item| setting_row(cx, item))
                .collect();
            (!rows.is_empty())
                .then(|| block_of(cx, group.title, group.icon, [super::controls::card_inset(cx, 52, rows)]))
        })
        .collect();
    let more: Vec<View> = settings::advanced(page)
        .filter(|item| does(cx, item))
        .map(|item| setting_row(cx, item))
        .collect();
    if !more.is_empty() {
        let open = cx.state.unfolded.contains(page.title());
        let arrow =
            icon(if open { "chevron.down" } else { "chevron.right" }, 90, Weight::Semibold, cx.theme.muted).width(10);
        let head = row(7, [arrow, text("Advanced", 120, cx.theme.ink).medium()]).does(Action::Unfold(page.title()));
        let mut inside = alloc::vec![head];
        if open {
            inside.push(super::controls::card_inset(cx, 52, more));
        }
        parts.push(column(8, inside).wide());
    }
    parts
}

fn does(cx: Cx, item: &Item) -> bool {
    cx.offered(&Action::Setting(item.id, Change::Toggle))
}

/// Whether a setting counts now, given the one above it.
fn counts(cx: Cx, item: &Item) -> bool {
    item.parent.is_none_or(|parent| {
        settings::item(parent).is_none_or(|parent| parent.choice != Choice::Switch) || cx.state.on(parent)
    })
}

pub fn setting_row(cx: Cx, item: &'static Item) -> View {
    let t = cx.theme;
    let open = cx.state.more.contains(item.id);
    let boxed = icon(item.icon, 120, Weight::Medium, t.ink_at(780)).boxed().size(26, 26).fill(t.wash).round(7);
    let mut title = alloc::vec![text(item.title, 130, t.ink)];
    if item.more.is_some() {
        let mark = icon(if open { "info.circle.fill" } else { "info.circle" }, 105, Weight::Regular, t.faint);
        title.push(mark.hover_ink(t.faint, t.ink).does(Action::Setting(item.id, Change::More)));
    }
    let mut said = alloc::vec![row(5, title)];
    if !item.detail.is_empty() {
        said.push(words(item.detail, 115, t.muted).lines(2));
    }
    if let Some(more) = item.more.filter(|_| open) {
        said.push(words(more, 115, t.muted).margin(4, 0, 0, 0));
    }
    let control = control(cx, item);
    let below = item.kind == Kind::Wide || wide_choice(item.choice);
    let mut head = alloc::vec![boxed, column(2, said).grow()];
    let mut parts = Vec::new();
    if below {
        parts.push(row(12, head).wide());
        parts.extend(control.map(|control| control.margin(10, 0, 0, 38)));
    } else {
        head.extend(control);
        parts.push(row(12, head).wide());
    }
    let lines: Vec<View> = settings::lines(item.id).filter(|line| does(cx, line)).map(|line| sub_line(cx, line)).collect();
    if !lines.is_empty() {
        parts.push(column(9, lines).wide().margin(10, 0, 0, 38));
    }
    parts.extend(custom(cx, item.id).map(|view| view.margin(10, 0, 0, 38)));
    column(0, parts).pad_x(14).pad_y(10).wide().dim_unless(counts(cx, item), 450)
}

fn wide_choice(choice: Choice) -> bool {
    match choice {
        Choice::Pictures(_) | Choice::Ticks(_) => true,
        Choice::Segments(names) => names.iter().map(|name| name.chars().count()).sum::<usize>() > 26,
        _ => false,
    }
}

/// A smaller setting, drawn as a line of the one it belongs to.
fn sub_line(cx: Cx, item: &'static Item) -> View {
    let t = cx.theme;
    let mut said = alloc::vec![words(item.title, 125, t.ink)];
    if !item.detail.is_empty() {
        said.push(words(item.detail, 110, t.muted).lines(2));
    }
    let words = column(1, said);
    let line = match control(cx, item) {
        Some(control) if wide_choice(item.choice) => column(6, [words, control]).wide(),
        Some(control) => row(12, [words.grow(), control]).wide(),
        None => words,
    };
    line.dim_unless(counts(cx, item), 450)
}

fn control(cx: Cx, item: &'static Item) -> Option<View> {
    let (id, value) = (item.id, cx.state.value(item.id));
    let pick = |at| Action::Setting(id, Change::Pick(at));
    Some(match item.choice {
        Choice::Switch => switch(cx, value.on, Action::Setting(id, Change::Toggle)),
        Choice::Segments(names) => segments(cx, names, value.pick, false, pick),
        Choice::Menu(names) => chooser(
            cx,
            names.get(usize::from(value.pick)).copied().unwrap_or("Choose…"),
            Action::Menu(Menu::Setting(id)),
        ),
        Choice::Pictures(names) => pictures(cx, id, names, value.pick),
        Choice::Ticks(names) => flow(
            crate::view::Align::Start,
            14,
            (0u8..32)
                .zip(names)
                .map(|(at, name)| tick(cx, value.ticks & (1 << at) != 0, name, Action::Setting(id, Change::Tick(at)))),
        ),
        Choice::Buttons(names) => {
            row(6, (0u8..).zip(names).map(|(at, name)| pill(cx, name, Action::Setting(id, Change::Press(at)))))
        }
        Choice::Slider => slider(cx, id, value.slide, 150),
        Choice::Steps => {
            let share = 100 + i32::from(value.step) * 10;
            steps(cx, id, &format!("{share}%"))
        }
        Choice::Always => always(cx, "Always on"),
        Choice::Custom => return None,
    })
}

fn pictures(cx: Cx, id: &'static str, names: &[&str], picked: u8) -> View {
    let t = cx.theme;
    let all = (0u8..).zip(names).map(|(at, name)| {
        let on = at == picked;
        let inside = picture(cx.theme, id, at).size(76, 50).round(7).border(t.hairline).clipped();
        let ring = inside.boxed().pad(3).round(9).border_of(if on { t.ink } else { Rgba::CLEAR }, 2);
        let title = text(name, 115, if on { t.ink } else { t.muted });
        super::controls::centred_column(6, [ring, if on { title.medium() } else { title }])
            .does(Action::Setting(id, Change::Pick(at)))
    });
    crate::view::row_at(crate::view::Align::Start, 14, all)
}

fn bar(width: i32, colour: Rgba) -> View {
    empty().size(width, 4).fill(colour).capsule()
}

fn little_page(t: Theme) -> View {
    let lines = [bar(22, t.ink_at(180)), bar(30, t.ink_at(100)), bar(26, t.ink_at(100))];
    column(3, lines).pad(5).wide().tall().fill(t.ground).round(3)
}

fn lights(t: Theme) -> View {
    row(1, [0; 3].map(|_| empty().size(3, 3).fill(t.ink_at(250)).capsule()))
}

/// The little drawing a choice of layout, card or look is shown by.
fn picture(t: Theme, id: &str, at: u8) -> View {
    let (lit, tab) = (t.ink_at(550), t.ink_at(220));
    let titles = |head: View| column(3, [head, bar(16, lit), bar(16, tab), bar(12, tab)]).width(18);
    let within = |parts: [View; 2]| row(4, parts).pad(5).wide().tall().fill(t.wash);
    match (id, at) {
        ("tabs.layout", 0) => {
            let strip = row(3, [bar(14, lit), bar(14, tab), bar(10, tab)]);
            column(4, [strip, little_page(t).grow()]).pad(5).wide().tall().fill(t.wash)
        }
        ("tabs.layout", 2) => within([little_page(t).grow(), titles(empty().height(3))]),
        ("tabs.layout", 3) => {
            let square = |colour| empty().size(6, 6).fill(colour).round(2);
            within([
                column(3, [empty().height(3), square(lit), square(tab), square(tab)]).width(8),
                little_page(t).grow(),
            ])
        }
        ("tabs.layout", _) => within([titles(lights(t)), little_page(t).grow()]),
        ("layout.cards", 0) => {
            let page = empty().fill(t.ground).round(4).shadow(shadow(120, 2, 1)).tall().grow();
            within([titles(empty().height(5)), page])
        }
        ("layout.cards", _) => row(
            0,
            [
                titles(empty().height(5)).pad_left(5).width(23),
                empty().width(1).tall().fill(t.hairline),
                empty().grow().tall(),
            ],
        )
        .wide()
        .tall()
        .fill(t.ground),
        ("look", 0) => stack(Place::CENTRE, [window(Theme::new(false)), window(Theme::new(true)).margin(0, 0, 0, 38)])
            .wide()
            .tall(),
        ("look", 1) => window(Theme::new(false)),
        ("look", _) => window(Theme::new(true)),
        _ => within([titles(lights(t)), little_page(t).grow()]),
    }
}

fn window(t: Theme) -> View {
    let side = column(3, [lights(t), bar(16, t.ink_at(550)), bar(16, t.ink_at(220)), bar(12, t.ink_at(220))]).width(18);
    row(4, [side, little_page(t).grow()]).pad(5).wide().tall().fill(t.frame)
}

/// What a few settings show besides their control.
fn custom(cx: Cx, id: &str) -> Option<View> {
    Some(match id {
        "launcher.key" => row(
            8,
            [
                key_box(cx, "launcher.key", "", false),
                pill(cx, "Use ⇧⌘Space", Action::Setting("launcher.key", Change::Press(0))),
            ],
        ),
        "sites.scripts" => named(cx, List::UserScripts, "No scripts in the folder yet."),
        "sites.styles" => {
            let count = cx.model.list(List::SiteStyles).len();
            if count == 0 { always(cx, "Always on") } else { named(cx, List::SiteStyles, "") }
        }
        "news.updates" => welcome::join(cx, false),
        "news.iphone" => welcome::join(cx, true),
        "devtools" => dev_tools(cx),
        _ => return None,
    })
}

fn named(cx: Cx, list: List, none: &str) -> View {
    let t = cx.theme;
    let mut rows: Vec<View> = cx
        .model
        .list(list)
        .iter()
        .map(|entry| row(6, [text(&entry.title, 115, t.ink).medium(), text(&entry.detail, 110, t.muted).grow()]).wide())
        .collect();
    if rows.is_empty() {
        rows.push(small(cx, none));
    }
    let tools = row(
        8,
        [
            pill(cx, "Open Folder", Action::Page(list, PageDo::Folder)),
            pill(cx, "Reload", Action::Page(list, PageDo::Refresh)),
        ],
    );
    rows.push(tools.margin(4, 0, 0, 0));
    column(4, rows).wide()
}

fn dev_tools(cx: Cx) -> View {
    let t = cx.theme;
    let all = cx.model.list(List::DevTools);
    if all.is_empty() {
        return small(cx, "No packages offered right now. They come with the next check for updates.");
    }
    let rows = all.iter().map(|entry| {
        let act = |what| Action::Entry(List::DevTools, entry.id, what);
        let key =
            if entry.on { pill(cx, "Remove", act(EntryDo::Remove)) } else { filled(cx, "Install", act(EntryDo::Open)) };
        row(10, [column(1, [text(&entry.title, 125, t.ink), words(&entry.detail, 110, t.muted)]).grow(), key]).wide()
    });
    column(9, rows).wide()
}

pub fn order_button(cx: Cx, name: &'static str, on: bool, act: Action) -> View {
    let t = cx.theme;
    let what = icon(name, 90, Weight::Semibold, t.muted).boxed().size(24, 24).round(6);
    if on { what.hover_fill(t.hover).does(act) } else { what.opacity(300) }
}

fn profiles(cx: Cx) -> View {
    let t = cx.theme;
    let head = line(
        cx,
        "Profiles",
        "Separate sets of spaces, each with its own sign-ins, history and bookmarks, in windows of their own. Passwords and settings are shared. Extensions can be kept separate.",
        Some(pill(cx, "New Profile…", Action::Page(List::Profiles, PageDo::Add))),
    );
    let mut rows = alloc::vec![head];
    rows.extend(cx.model.list(List::Profiles).iter().map(|one| {
        let act = |what| Action::Entry(List::Profiles, one.id, what);
        let name = if one.on { format!("{} — this window", one.title) } else { one.title.clone() };
        let mut tools = Vec::new();
        if !one.on {
            tools.push(pill(cx, "Open", act(EntryDo::Open)));
        }
        tools.push(pill(cx, "Rename…", act(EntryDo::Rename)));
        if !one.on {
            tools.push(pill_in(cx, "Delete…", t.danger, act(EntryDo::Remove)));
        }
        line(cx, &name, &one.detail, Some(row(6, tools)))
    }));
    card(cx, rows)
}

fn routes(cx: Cx) -> View {
    let mut rows: Vec<View> = cx
        .model
        .list(List::Routes)
        .iter()
        .map(|one| {
            line(
                cx,
                &one.title,
                &one.detail,
                Some(pill(cx, "Remove", Action::Entry(List::Routes, one.id, EntryDo::Remove))),
            )
        })
        .collect();
    let chosen = usize::from(cx.state.choice(Choosing::RouteSpace));
    let name = cx.model.spaces.get(chosen).map_or("Current space", |space| space.name.as_str());
    let next = u16::try_from((chosen + 1) % cx.model.spaces.len().max(1)).unwrap_or(0);
    let add = [
        field(cx, Field::RouteSite, "notion.so").grow(),
        chooser(cx, name, Action::Choose(Choosing::RouteSpace, next)),
        pill(cx, "Add", Action::Page(List::Routes, PageDo::Add)),
    ];
    rows.push(row(10, add).pad_x(14).pad_y(9).wide());
    rows.push(line(
        cx,
        "Everything else",
        "Default space for links that match no site",
        Some(always(cx, "Current space")),
    ));
    block_of(cx, "Sites and their spaces", "arrow.triangle.branch", [card(cx, rows)])
}

/// The theme pages: a drawing of the window, and what is painted in it.
fn themes(cx: Cx) -> View {
    let (t, look) = (cx.theme, &cx.state.look);
    let theme = Action::Theme;
    let wall = omnibox::wall(cx).unwrap_or_else(empty).wide().tall();
    let quiet = t.muted.at(350);
    let tabs = column(6, [0; 4].map(|_| empty().height(8).wide().fill(quiet).round(3))).pad(10).width(70).tall();
    let tabs = tabs.fill(if look.behind_tabs { t.ground.at(550) } else { t.ground });
    let field = text("Search or enter address", 110, t.muted)
        .centred()
        .size([190, 220, 250].get(usize::from(look.size)).copied().unwrap_or(220), 30);
    let field = field.fill(t.ground.at(1000 - u32::from(look.clarity) * 7 / 10)).border(t.hairline).round(9);
    let place = if look.upper { stack(Place::TOP, [field.margin(50, 0, 0, 0)]) } else { stack(Place::CENTRE, [field]) };
    let mock = stack(Place::TOP_LEFT, [wall, place.wide().tall(), row(0, [tabs, upright(cx)]).tall()]);
    let mock = mock.wide().height(230).fill(t.ground).border(t.hairline).round(12).clipped();
    let mut parts = alloc::vec![
        mock,
        segments(cx, &["Off", "Solid colour", "Gradient", "Image"], look.family, false, |at| theme(ThemeDo::Family(
            at
        )))
    ];
    let labelled = |name: &str, view: View, said: &str| {
        row(10, [text(name, 120, t.muted).width(64), view, text(said, 110, t.muted)])
    };
    match look.family {
        1 => parts.push(row(
            10,
            (0u8..).zip(omnibox::SOLIDS).map(|(at, hex)| {
                let edge = if at == look.solid { t.ink } else { t.hairline };
                empty().size(24, 24).fill(Rgba::hex(hex)).border(edge).capsule().does(theme(ThemeDo::Solid(at)))
            }),
        )),
        2 => {
            let cards = (0u8..).zip(spaces::GRADIENTS).filter_map(|(at, (name, ..))| {
                let (from, to) = spaces::gradient(at)?;
                let on = at == look.preset;
                let swatch = empty()
                    .size(160, 100)
                    .fill(Fill::Gradient { from, to, angle: look.angle })
                    .border(t.hairline)
                    .round(10);
                let swatch = swatch.boxed().pad(3).round(13).border_of(if on { t.accent } else { Rgba::CLEAR }, 2);
                let title = text(name, 115, if on { t.ink } else { t.muted });
                Some(super::controls::centred_column(6, [swatch, title]).does(theme(ThemeDo::Preset(at))))
            });
            parts.push(grid(Columns::AtLeast(166), 14, cards).wide());
            parts.push(labelled(
                "Angle",
                theme_slider(cx, "theme.angle", look.angle * 1000 / 360),
                &format!("{}°", look.angle),
            ));
        }
        3 => {
            let shown = match cx.model.wallpaper {
                Some(image) => View::new(Shape::Image { image, letter: String::new(), size: 176, colour: t.muted }),
                None => icon("photo", 160, Weight::Regular, t.muted).boxed().fill(t.wash),
            };
            let mut keys = alloc::vec![pill(cx, "Choose Image…", theme(ThemeDo::ChooseImage))];
            if cx.model.wallpaper.is_some() {
                keys.push(pill(cx, "Remove", theme(ThemeDo::RemoveImage)));
            }
            keys.push(text("A copy is kept inside Search.", 110, t.muted));
            parts.push(super::controls::top_row(
                16,
                [shown.size(176, 114).round(8).border(t.hairline).clipped(), column(8, keys)],
            ));
        }
        _ => parts.push(text("The blank tab stays plain.", 120, t.muted)),
    }
    if look.family != 0 {
        parts.push(labelled(
            "Intensity",
            theme_slider(cx, "theme.intensity", look.intensity),
            &format!("{}%", look.intensity / 10),
        ));
        let place =
            segments(cx, &["Centre", "Upper"], u8::from(look.upper), false, |at| theme(ThemeDo::Upper(at == 1)));
        let size = segments(cx, &["Small", "Medium", "Large"], look.size, false, |at| theme(ThemeDo::FieldSize(at)));
        parts.push(row(10, [text("Field", 120, t.muted).width(64), place, size]));
        parts.push(labelled(
            "Clarity",
            theme_slider(cx, "theme.clarity", look.clarity),
            &format!("{}%", look.clarity / 10),
        ));
        let said = column(
            2,
            [
                text("Show behind the tabs", 125, t.ink),
                words("Extends the background behind the sidebar or tab bar on a blank tab.", 110, t.muted),
            ],
        );
        parts.push(
            row(12, [said.grow(), switch(cx, look.behind_tabs, theme(ThemeDo::BehindTabs))]).max_width(480).wide(),
        );
    }
    column(16, parts).wide()
}

fn theme_slider(cx: Cx, id: &'static str, at: u16) -> View {
    slider(cx, id, at, 180).drags(Drag::Slider(id), Cursor::Hand)
}

fn ai(cx: Cx) -> View {
    let t = cx.theme;
    let on = cx.state.on("ai.on");
    let mut rows = alloc::vec![line(
        cx,
        "Use AI on pages",
        "Summarize a page, or ask about it, from the View menu. Nothing is sent until you ask",
        Some(switch(cx, on, Action::Setting("ai.on", Change::Toggle)))
    )];
    if on {
        let at = cx.state.pick("ai.provider");
        let local = at < 3;
        let name = PROVIDERS.get(usize::from(at)).copied().unwrap_or("Choose…");
        let place = if local {
            "Nothing leaves this Mac. Also in private tabs"
        } else {
            "Your key, kept in this Mac's keychain, sent only to its maker. Never from a private tab"
        };
        rows.push(line(
            cx,
            "Where it runs",
            place,
            Some(chooser(cx, name, Action::Setting("ai.provider", Change::Pick((at + 1) % 7)))),
        ));
        if at == 0 {
            rows.push(line(
                cx,
                "Model",
                "Downloaded once and checked. Nothing leaves this Mac",
                Some(filled(cx, "Download", Action::Assistant(AssistantDo::Install))),
            ));
        } else if local {
            rows.push(line(
                cx,
                "Model",
                &format!("{name} isn't running, or has no model yet"),
                Some(pill(cx, "Look Again", Action::Assistant(AssistantDo::LookAgain))),
            ));
        } else {
            let mut tools = alloc::vec![
                secret(cx, Field::ApiKey, "Key").width(170),
                pill(cx, "Save", Action::Assistant(AssistantDo::SaveKey))
            ];
            if at == 6 {
                tools.push(pill(cx, "Sign In…", Action::Assistant(AssistantDo::SignIn)));
            }
            rows.push(line(
                cx,
                "Key",
                if at == 6 { "Paste one, or sign in and OpenRouter makes one for you" } else { "Paste your API key" },
                Some(row(8, tools)),
            ));
            rows.push(line(
                cx,
                "Model",
                "Leave empty for the usual one",
                Some(small_field(cx, Field::Model, "Model", 170)),
            ));
        }
        rows.push(line(cx, "Forget every key", "Deletes them from this Mac's keychain. A key made by signing in with OpenRouter still works until you delete it on openrouter.ai", Some(pill(cx, "Forget", Action::Assistant(AssistantDo::ForgetKeys)))));
    }
    let _ = t;
    card(cx, rows)
}

fn extensions(cx: Cx) -> View {
    let t = cx.theme;
    let page = |what| Action::Page(List::Extensions, what);
    let head = row(
        8,
        [text("Add from the Chrome Web Store", 130, t.ink).grow(), pill(cx, "Open the Store", page(PageDo::Store))],
    )
    .wide();
    let paste = row(
        8,
        [
            field(cx, Field::ExtensionLink, "Paste a link to an extension, or its id").grow(),
            filled(cx, "Add", page(PageDo::Add)),
        ],
    )
    .wide();
    let add =
        column(10, [head, paste, small(cx, "Or find it in the store and press Add to Search on its page.")]).pad(14);
    let mut parts = alloc::vec![
        card(cx, [add]),
        card(
            cx,
            [line(
                cx,
                "From another browser",
                "What Chrome, Arc, Brave and the others added from the Chrome Web Store — installed fresh from the store, you say yes to each one",
                Some(pill(cx, "Bring them over…", Action::Show(Panel::Import)))
            )]
        ),
    ];
    let all = cx.model.list(List::Extensions);
    if all.is_empty() {
        parts.push(card(cx, [nothing(cx, "No extensions yet.")]));
    } else {
        parts.push(card(
            cx,
            all.iter().map(|entry| {
                let act = |what| Action::Entry(List::Extensions, entry.id, what);
                let said = column(2, [text(&entry.title, 130, t.ink), text(&entry.detail, 115, t.muted)]).grow();
                let more =
                    icon("ellipsis", 110, Weight::Semibold, t.muted).boxed().size(26, 26).hover_fill(t.hover).round(8);
                let more = more.does(Action::Menu(Menu::More(List::Extensions, entry.id)));
                let picture = super::menus::extension_icon(cx, entry, 22);
                row(12, [picture, said, more, switch(cx, entry.on, act(EntryDo::Toggle))])
                    .pad_x(14)
                    .pad_y(10)
                    .hover_fill(t.hover)
            }),
        ));
        parts.push(small(cx, "Each extension stays out of private tabs until you allow it in its … menu. One you allow can tell which tabs are private, but may still keep what you visit in them."));
    }
    parts.push(card(cx, [line(cx, "Load an unpacked extension", "A folder with a manifest.json — your own, or one exported from another browser. Reload picks up what you've changed in it since.", Some(pill(cx, "Choose…", page(PageDo::Folder))))]));
    column(18, parts).wide()
}

/// Where one extension may run.
pub fn runs_on(cx: Cx, entry: crate::action::EntryId) -> View {
    let modes = ["All sites", "Only sites I name", "Only when I click it"];
    let at = u8::try_from(cx.state.choice(Choosing::RunsOn)).unwrap_or(0);
    let mut parts = alloc::vec![segments(cx, &modes, at, false, |at| Action::Choose(Choosing::RunsOn, u16::from(at)))];
    if at == 1 {
        parts.push(row(
            8,
            [
                small_field(cx, Field::ExtensionSite, "Add a site, like example.com", 220),
                pill(cx, "Add", Action::Entry(List::Extensions, entry, EntryDo::Keep)),
            ],
        ));
        parts.push(small(
            cx,
            "Subdomains included. Elsewhere it runs once you click its button, on that tab until it leaves the site.",
        ));
    } else if at == 2 {
        parts.push(small(
            cx,
            "It runs on a page once you click its button there, on that tab until it leaves the site.",
        ));
    }
    column(6, parts)
}

fn shield(cx: Cx) -> View {
    let t = cx.theme;
    let mut rows = alloc::vec![line(
        cx,
        "Sites it's off for",
        "Includes subdomains. Open pages change when reloaded.",
        Some(row(
            8,
            [
                small_field(cx, Field::ExtensionSite, "example.com", 145),
                pill(cx, "Add", Action::Page(List::Paused, PageDo::Add))
            ]
        ))
    )];
    rows.extend(cx.model.list(List::Paused).iter().map(|one| {
        line(cx, &one.title, "", Some(pill(cx, "Remove", Action::Entry(List::Paused, one.id, EntryDo::Remove))))
    }));
    let own = cx.state.on("shield.own");
    rows.push(line(
        cx,
        "Use my own filters",
        "Add rules and filter lists in uBlock Origin or Adblock Plus syntax.",
        Some(switch(cx, own, Action::Setting("shield.own", Change::Toggle))),
    ));
    if own {
        let typed = super::controls::typed(cx, Field::MyFilters, "||example.com^", 120)
            .mono()
            .pad(6)
            .wide()
            .height(100)
            .border(t.hairline)
            .round(5);
        let typed = typed.does(Action::Field(Field::MyFilters, crate::action::Edit::Focus)).cursor(Cursor::Text);
        rows.push(column(8, [
            row(8, [text("My filters", 130, t.ink).grow(), pill(cx, "Save", Action::Page(List::Filters, PageDo::Save))]).wide(),
            typed,
            small(cx, "Enter one filter per line. Exceptions apply to custom filters only. Use Sites it's off for to turn off all Shield blocking for a site."),
        ]).pad_x(14).pad_y(11));
        rows.push(line(
            cx,
            "Filter subscriptions",
            "Add an HTTPS filter list URL.",
            Some(row(
                8,
                [
                    small_field(cx, Field::FilterList, "https://example.com/filters.txt", 160),
                    pill(cx, "Add", Action::Page(List::Filters, PageDo::Add)),
                ],
            )),
        ));
        rows.extend(cx.model.list(List::Filters).iter().map(|one| {
            line(
                cx,
                &one.title,
                &one.detail,
                Some(pill(cx, "Remove", Action::Entry(List::Filters, one.id, EntryDo::Remove))),
            )
        }));
        rows.push(line(
            cx,
            "Every list",
            "Fetched again each day",
            Some(pill(cx, "Update now", Action::Page(List::Filters, PageDo::Update))),
        ));
    }
    block_of(cx, "Shield", "shield", [card(cx, rows)])
}

fn proxy(cx: Cx) -> View {
    let mode = u8::try_from(cx.state.choice(Choosing::Proxy)).unwrap_or(0);
    let pick =
        segments(cx, &["Off", "HTTP", "SOCKS5"], mode, false, |at| Action::Choose(Choosing::Proxy, u16::from(at)));
    let said = match mode {
        0 => "Off: Search follows the Mac's own network settings.",
        1 => "HTTP proxies are reached with CONNECT, so the proxy has to allow tunnelling.",
        _ => "SOCKS5, as an SSH tunnel or a local client offers.",
    };
    let mut rows = alloc::vec![line(cx, "Send everything through a proxy", said, Some(pick))];
    if mode != 0 {
        rows.push(column(8, [
            field(cx, Field::ProxyHost, "Host, such as 127.0.0.1").wide(),
            field(cx, Field::ProxyPort, "Port, such as 7890").wide(),
            field(cx, Field::ProxyUser, "User name, if the proxy asks for one").wide(),
            secret(cx, Field::ProxyPassword, "Password, if the proxy asks for one").wide(),
            small(cx, "The user name and password are sent to the proxy as they are, which anyone between this Mac and the proxy can read. The password itself is kept in the keychain, and removed when the proxy is turned off."),
        ]).pad(14));
    }
    rows.push(row(10, [filled(cx, "Apply", library::submit(Field::ProxyHost)), spacer()]).pad(14));
    block_of(cx, "Proxy", "network", [card(cx, rows)])
}

fn cards_and_places(cx: Cx) -> View {
    let act = |what| Action::Page(List::Cards, what);
    let mut rows: Vec<View> = cx
        .model
        .list(List::Cards)
        .iter()
        .map(|one| {
            let act = |what| Action::Entry(List::Cards, one.id, what);
            line(
                cx,
                &one.title,
                &one.detail,
                Some(row(6, [pill(cx, "Edit…", act(EntryDo::Edit)), pill(cx, "Remove", act(EntryDo::Remove))])),
            )
        })
        .collect();
    let add = row(6, [pill(cx, "Add Card…", act(PageDo::Add)), pill(cx, "Add Address…", act(PageDo::NewFolder))]);
    rows.push(line(
        cx,
        "Add a card or an address",
        "Kept in this Mac's keychain only. A card's security code is never kept",
        Some(add),
    ));
    block_of(cx, "Cards and addresses", "creditcard", [card(cx, rows)])
}

/// Pairing with the system's own passwords.
fn apple_passwords(cx: Cx) -> View {
    let on = cx.state.on("passwords.apple");
    let mut rows = alloc::vec![line(
        cx,
        "Passwords from Apple's Passwords app",
        "Accounts and verification codes appear when Fill in sign-ins is on. Unofficial. Never in private tabs.",
        Some(switch(cx, on, Action::Setting("passwords.apple", Change::Toggle)))
    )];
    if on {
        rows.push(line(
            cx,
            "Not connected",
            "Your Mac shows a code, and you type it here. Once per launch of Search.",
            Some(pill(cx, "Connect…", Action::Setting("passwords.apple", Change::Press(0)))),
        ));
        rows.push(prompts::code_field(cx).margin(12, 14, 12, 14));
    }
    card(cx, rows)
}

/// Every command with its key.
fn shortcuts(cx: Cx) -> View {
    let query = cx.state.typed(Field::Shortcuts).trim().to_lowercase();
    let compact: String = query.chars().filter(|letter| !letter.is_whitespace()).collect();
    let mut parts = alloc::vec![hunt(cx, Field::Shortcuts, "Search commands or keys")];
    let sections = [
        ("app", "Search"),
        ("file", "File"),
        ("edit", "Edit"),
        ("view", "View"),
        ("tabs", "Tabs"),
        ("bookmarks", "Bookmarks"),
        ("history", "History"),
        ("spaces", "Spaces"),
        ("profiles", "Profiles"),
    ];
    let mut any = false;
    for (section, title) in sections {
        let found = COMMANDS.iter().filter(|one| one.section == section);
        let found = found.filter(|one| {
            query.is_empty() || one.title.to_lowercase().contains(&query) || one.keys.to_lowercase().contains(&compact)
        });
        let rows: Vec<View> = found
            .map(|one| {
                line(cx, one.title, "", Some(key_box(cx, one.id, one.keys, cx.state.values.contains_key(one.id))))
            })
            .collect();
        if !rows.is_empty() {
            any = true;
            parts.push(column(8, [caption(cx, title), card(cx, rows)]).wide());
        }
    }
    if !any {
        parts.push(card(cx, [nothing(cx, "No command called that, or on that key")]));
    }
    parts.push(card(
        cx,
        [line(
            cx,
            "Tab 1 to 9",
            "The ninth is the last. With spaces on, they can switch spaces instead",
            Some(always(cx, "⌘1 – ⌘9")),
        )],
    ));
    parts.push(row(8, [spacer(), pill(cx, "Reset All to Defaults", Action::Run("shortcuts.reset"))]).wide());
    column(14, parts).wide()
}

/// The switches of features that have since gone from the settings.
pub fn earlier(cx: Cx, ids: &[&'static str]) -> View {
    let rows = ids.iter().filter_map(|id| settings::item(id)).map(|item| setting_row(cx, item));
    block_of(cx, "Your earlier choices", "clock.arrow.circlepath", [super::controls::card_inset(cx, 52, rows)])
}

/// Every setting of a kind in one list, for a host that has its own place for them.
pub fn all(cx: Cx) -> View {
    column(22, Page::ALL.into_iter().flat_map(|page| groups(cx, page))).wide()
}

/// The two ways to edit a shortcut that is in use.
pub fn shortcut_menu(cx: Cx, id: &'static str) -> View {
    let act = |change| Action::Setting(id, change);
    row(8, [pill(cx, "Clear Shortcut", act(Change::Press(0))), pill(cx, "Reset to Default", act(Change::Reset))])
}

pub fn dev_bar_switch(cx: Cx) -> View {
    let on = cx.state.on("site.developer");
    plate(
        cx,
        "Developer Mode",
        380,
        Action::Dev(DevDo::Off),
        line(
            cx,
            "This site",
            "Keep the bar over its pages",
            Some(switch(cx, on, Action::Setting("site.developer", Change::Toggle))),
        ),
        None,
    )
}

pub fn choice_names(item: &Item) -> &'static [&'static str] {
    State::names(item.choice)
}

pub fn welcome_again(cx: Cx) -> View {
    row(
        8,
        [
            mark(cx, &crate::model::Mark::default(), 16, false),
            pill(cx, "Set Up Like Arc", Action::Welcome(WelcomeDo::LikeArc)),
        ],
    )
}
