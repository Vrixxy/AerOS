//! The whole window in every state it can be in, laid out without a screen.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
#[path = "../examples/support/mod.rs"]
mod support;

use search_ui::action::*;
use search_ui::canvas::{Font, Measure};
use search_ui::geom::{Point, Rect, Scale};
use search_ui::layout::{Draw, Frame};
use search_ui::model::{Model, Split};
use search_ui::motion::Pace;
use search_ui::parts::Cx;
use search_ui::settings::Page;
use search_ui::state::State;
use search_ui::theme::Theme;
use search_ui::ui::{Button, Event, Key, Ui};
use search_ui::view::{View, column, empty, row, text};
use search_ui::window::{Host, PAGE, window};
use search_ui::{data, icon};

/// Letters all of one width.
struct Ruler;

impl Measure for Ruler {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        (text.chars().count() as i32).saturating_mul(font.tenths) / 20
    }
    fn line_height(&self, font: Font) -> i32 {
        font.tenths * 13 / 100
    }
}

const SIZE: (i32, i32) = (1180, 760);

const PANELS: [Panel; 40] = {
    use Panel::*;
    [
        Settings,
        History,
        Downloads,
        Bookmarks,
        Archive,
        Passwords,
        Hidden,
        Welcome,
        WhatsNew,
        ReleaseNotes,
        About,
        Import,
        Omnibox,
        Find,
        Launcher,
        Switcher,
        SiteCard,
        SpacesSpread,
        SidePanel,
        Assistant,
        NewSpace,
        SpaceLook,
        PeekMission,
        Peek,
        SiteStyle,
        ExtensionMenu,
        LinkChooser,
        SpreadBookmarks,
        SpreadDownloads,
        SpreadSettings,
        SpreadHistory,
        SpreadArchive,
        UpdateNotice,
        OtherSpaces,
        BookmarkEditor,
        TileEditor,
        FloatingSidebar,
        BookmarksMenu,
        BackHistory,
        ForwardHistory,
    ]
};

struct App {
    model: Model,
    state: State,
    ui: Ui,
    dark: bool,
    size: (i32, i32),
    scale: Scale,
}

impl App {
    fn new(model: Model) -> Self {
        let size = SIZE;
        Self { model, state: State::new(), ui: Ui::new(), dark: false, size, scale: Scale::new(1024) }
    }

    fn show(&mut self) -> &Frame {
        let cx = Cx::new(&self.model, &self.state, Theme::new(self.dark));
        let (width, height) = self.size;
        let page = |_: &search_ui::model::Tab| empty();
        let host = Host { width, height, lights: 80, page: &page, notes: &[], menu_at: Point::new(100, 600) };
        let bounds = Rect::new(0, 0, self.scale.px(width), self.scale.px(height));
        self.ui.lay_out(&window(cx, &host), bounds, self.scale, &Ruler);
        for op in &self.ui.frame.ops {
            if let Draw::Icon(name, ..) = &op.draw {
                assert!(icon::known(name).is_some(), "no drawing for {name}");
            }
        }
        &self.ui.frame
    }

    fn act(&mut self, action: &Action) {
        self.state.apply(&mut self.model, action);
    }

    fn after(mut self, actions: &[Action]) -> usize {
        actions.iter().for_each(|action| self.act(action));
        self.show().ops.len()
    }

    /// Milliseconds until nothing moves.
    fn rest(&mut self) -> u32 {
        (0..200).find(|_| !self.ui.tick(16)).map_or(u32::MAX, |frames| frames * 16)
    }
}

fn plain() -> App {
    App::new(support::plain())
}

fn full() -> App {
    App::new(support::full())
}

#[test]
fn every_panel_shows_something() {
    // The update's own row stands in the sidebar already.
    for panel in PANELS.into_iter().filter(|panel| *panel != Panel::UpdateNotice) {
        let before: &[Action] = match panel {
            Panel::SpreadBookmarks | Panel::SpreadDownloads | Panel::SpreadSettings => {
                &[Action::Show(Panel::SpacesSpread)]
            }
            Panel::SpreadHistory | Panel::SpreadArchive => &[Action::Show(Panel::SpacesSpread)],
            Panel::TileEditor => &[Action::Tab(TabId(14), TabDo::Select)],
            Panel::FloatingSidebar => &[Action::Run("view.fold")],
            _ => &[],
        };
        let shown = [before, &[Action::Show(panel)]].concat();
        assert_ne!(full().after(&shown), full().after(before), "{panel:?} draws nothing");
    }
}

#[test]
fn panels_stand_empty_model() {
    for panel in PANELS {
        App::new(Model::default()).after(&[Action::Show(panel)]);
    }
}

#[test]
fn every_page_of_the_settings_and_every_row_unfolded() {
    for page in Page::ALL {
        let mut app = full();
        app.act(&Action::Show(Panel::Settings));
        app.act(&Action::Settings(page));
        let shut = app.show().ops.len();
        for item in &data::ITEMS {
            app.act(&Action::Setting(item.id, Change::Toggle));
            app.act(&Action::Setting(item.id, Change::More));
            app.act(&Action::Setting(item.id, Change::Pick(200)));
        }
        assert!(app.show().ops.len() > 40 && shut > 40, "{page:?}");
    }
}

#[test]
fn every_question() {
    let bare = plain().after(&[]);
    for ask in support::asks() {
        let mut app = plain();
        app.model.questions = vec![support::question(ask)];
        assert!(app.after(&[]) > bare, "{ask:?} draws nothing");
    }
}

#[test]
fn every_menu_stays_inside() {
    let bare = full().after(&[]);
    let menus = [
        Menu::Tab(TabId(5)),
        Menu::Tab(TabId(1)),
        Menu::Group(GroupId(1)),
        Menu::Folder(FolderId(1)),
        Menu::Space(SpaceId(1)),
        Menu::BookmarksMore,
        Menu::Profile,
        Menu::Popups(TabId(9)),
        Menu::Translation(TabId(10)),
        Menu::More(List::Bookmarks, EntryId(1)),
    ];
    for menu in menus {
        let mut app = full();
        app.act(&Action::Menu(menu));
        let frame = app.show();
        assert!(frame.ops.len() > bare, "{menu:?} draws nothing");
        let last = frame.ops.iter().rev().find(|op| matches!(op.draw, Draw::Shadow(..))).map(|op| op.rect);
        let room = Rect::new(0, 0, SIZE.0, SIZE.1);
        assert!(last.is_some_and(|rect| rect.intersect(room) == rect), "{menu:?} at {last:?}");
    }
    assert_eq!(full().after(&[Action::Menu(Menu::Tab(TabId(9999)))]), bare);
}

#[test]
fn every_place_for_the_tabs_in_both_grounds() {
    for dark in [false, true] {
        for at in 0..5 {
            for card in 0..2 {
                let mut app = full();
                app.dark = dark;
                app.model.split = Some(Split { tabs: vec![TabId(5), TabId(6)], share: 600, rows: at % 2 == 0 });
                let picks = [("tabs.layout", at), ("layout.cards", card)];
                let picks = picks.map(|(id, at)| Action::Setting(id, Change::Pick(at)));
                assert!(app.after(&picks) > 50);
            }
        }
    }
}

#[test]
fn any_size_and_scale() {
    for size in [(0, 0), (1, 1), (40, 900), (900, 40), (200, 200), (32_000, 32_000), (i32::MAX, i32::MAX)] {
        for scale in [1, 1024, 4096] {
            for panel in [Panel::Settings, Panel::Welcome, Panel::SpacesSpread, Panel::Assistant] {
                let mut app = full();
                (app.size, app.scale) = (size, Scale::new(scale));
                app.act(&Action::Show(panel));
                app.show();
                app.ui.tick(16);
            }
        }
    }
}

#[test]
fn long_and_odd_words() {
    let mut app = full();
    for tab in &mut app.model.tabs {
        tab.title = "\u{202e}日本語 \n\t🦀e\u{301}".repeat(400);
    }
    app.show();
    app.model.tabs.iter_mut().for_each(|tab| tab.title.clear());
    app.show();
}

fn click(app: &mut App, at: Point) -> Option<Action> {
    app.ui.event(Event::PointerMoved(at));
    app.ui.event(Event::PointerPressed { position: at, button: Button::Primary });
    app.ui.event(Event::PointerReleased { position: at, button: Button::Primary }).action
}

#[test]
fn a_click_on_a_tab_picks_it_and_the_highlight_glides_there() {
    let mut app = plain();
    app.show();
    app.rest();
    let wanted = Action::Tab(TabId(8), TabDo::Select);
    let rect = app.ui.frame.zones.iter().find(|zone| zone.action.as_ref() == Some(&wanted)).map(|zone| zone.rect);
    let rect = rect.expect("the tab");
    let action = click(&mut app, Point::new(rect.x + 60, rect.y + 10));
    assert_eq!(action, Some(wanted.clone()));
    app.act(&wanted);
    assert_eq!(app.model.active, TabId(8));
    app.show();
    let ms = app.rest();
    assert!((200..1200).contains(&ms), "{ms} ms");
}

#[test]
fn a_click_beside_a_panel_closes_it_and_escape_too() {
    let mut app = full();
    app.act(&Action::Show(Panel::History));
    app.show();
    let action = click(&mut app, Point::new(1170, 750)).expect("an action");
    app.act(&action);
    assert!(!app.state.shows(Panel::History));
    app.act(&Action::Show(Panel::History));
    app.show();
    assert!(app.ui.event(Event::Key(Key::Escape)).action.is_some());
}

#[test]
fn everything_that_moves_comes_to_rest() {
    let moves: [&[Action]; 6] = [
        &[Action::Show(Panel::Settings)],
        &[Action::Run("view.fold")],
        &[Action::Tab(TabId(6), TabDo::Close)],
        &[Action::Setting("tabs.layout", Change::Pick(0))],
        &[Action::Show(Panel::Welcome)],
        &[Action::Show(Panel::Bookmarks)],
    ];
    for actions in moves {
        let mut app = plain();
        app.show();
        app.rest();
        actions.iter().for_each(|action| app.act(action));
        app.show();
        assert!(app.ui.tick(16), "{actions:?} is not animated");
        let ms = app.rest();
        assert!(ms < 1500, "{actions:?} took {ms} ms");
    }
}

#[test]
fn the_page_glides_and_without_motion_it_jumps() {
    for (pace, jumps) in [(Pace::Full, false), (Pace::None, true)] {
        let mut app = plain();
        app.ui.set_pace(pace);
        app.show();
        app.rest();
        let before = app.ui.place_of(PAGE).expect("a page");
        app.act(&Action::Run("view.fold"));
        app.show();
        app.ui.tick(16);
        let soon = app.ui.place_of(PAGE).expect("a page");
        app.rest();
        let end = app.ui.place_of(PAGE).expect("a page");
        assert!(end.x < before.x);
        assert_eq!(soon == end, jumps, "{pace:?}");
    }
}

#[test]
fn room_left_is_shared_by_weight() {
    let part = |weight| empty().height(10).share(weight).fill(search_ui::geom::Rgba::BLACK);
    let view: View = row(0, [part(1), part(3)]).wide();
    let mut ui = Ui::new();
    ui.lay_out(&view, Rect::new(0, 0, 400, 100), Scale::new(1024), &Ruler);
    let widths: Vec<i32> = ui.frame.ops.iter().map(|op| op.rect.width).collect();
    assert_eq!(widths, [100, 300]);
}

#[test]
fn too_long_words_end_in_dots() {
    let view = column(0, [text("a very long title indeed", 100, search_ui::geom::Rgba::BLACK).lines(1)]);
    let mut ui = Ui::new();
    ui.lay_out(&view, Rect::new(0, 0, 60, 20), Scale::new(1024), &Ruler);
    let Some(Draw::Text(words, ..)) = ui.frame.ops.last().map(|op| &op.draw) else { panic!("no words") };
    assert!(words.ends_with('…'));
    assert!(ui.frame.ops.iter().all(|op| op.rect.right() <= 60));
}

#[test]
fn every_symbol_of_the_settings_is_drawn() {
    let names = data::ITEMS.iter().map(|item| item.icon).chain(data::GROUPS.iter().map(|group| group.icon));
    let missing: Vec<&str> = names.filter(|name| !name.is_empty() && icon::known(name).is_none()).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn the_parts_a_host_places_itself() {
    let (model, state) = (support::full(), State::new());
    for dark in [false, true] {
        let cx = Cx::new(&model, &state, Theme::new(dark));
        for (name, view) in support::loose(cx) {
            let mut ui = Ui::new();
            ui.lay_out(&view, Rect::new(0, 0, 500, 400), Scale::new(1024), &Ruler);
            assert!(!ui.frame.ops.is_empty(), "{name} draws nothing");
            for op in &ui.frame.ops {
                if let Draw::Icon(symbol, ..) = &op.draw {
                    assert!(icon::known(symbol).is_some(), "no drawing for {symbol} in {name}");
                }
            }
        }
    }
}

#[test]
fn a_folded_sidebar_comes_out_at_the_edge() {
    let mut app = full();
    assert!(!app.state.edge(0), "it is not folded");
    app.act(&Action::Run("view.fold"));
    assert!(!app.state.edge(300) && app.state.edge(1) && !app.state.edge(100));
    assert!(app.state.shows(Panel::FloatingSidebar));
    assert!(app.state.edge(400) && !app.state.shows(Panel::FloatingSidebar));
    app.state.edge(0);
    app.act(&Action::Run("view.fold"));
    assert!(!app.state.sidebar_hidden && !app.state.shows(Panel::FloatingSidebar));
}

#[test]
fn what_is_typed_replaces_what_is_selected() {
    let mut app = plain();
    let edit = |edit| Action::Field(Field::Address, edit);
    for step in [Edit::Type("old".into()), Edit::All, Edit::Type("n".into()), Edit::Type("ew".into())] {
        app.act(&edit(step));
    }
    assert_eq!(app.state.typed(Field::Address), "new");
    app.act(&edit(Edit::All));
    app.act(&edit(Edit::Backspace));
    assert_eq!(app.state.typed(Field::Address), "");
}

#[test]
fn a_film_in_full_screen_has_the_whole_window() {
    let mut app = full();
    let framed = app.show().ops.len();
    app.state.whole = true;
    assert!(app.show().ops.len() < framed);
}

#[test]
fn what_the_host_cannot_do_is_not_shown() {
    let mut app = full();
    app.act(&Action::Show(Panel::Settings));
    let all = app.show().ops.len();
    app.model.offers = Some(search_ui::model::Offers(|action| !matches!(action, Action::Setting(..) | Action::Settings(_))));
    assert!(app.show().ops.len() < all);
}
