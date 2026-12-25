//! Paints the window in many states to `preview/`: `cargo run --release --example preview`.
//! Names after `--` pick only the pictures that start with them, and put them on one sheet too.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod support;

use std::sync::Mutex;

use search_ui::action::{Action, Ask, Menu, Panel, TabDo, TabId, WelcomeDo};
use search_ui::geom::{Point, Rect, Rgba, Scale};
use search_ui::model::{Model, Split, Tab};
use search_ui::parts::Cx;
use search_ui::settings::Page;
use search_ui::state::State;
use search_ui::theme::Theme;
use search_ui::ui::{Event, Ui};
use search_ui::view::{View, column, empty, text};
use search_ui::window::{Host, window};
use support::{Fonts, Paper};

static SHEET: Mutex<Vec<Vec<[u8; 3]>>> = Mutex::new(Vec::new());

const WIDE: i32 = 1180;
const HIGH: i32 = 760;

fn page(tab: &Tab) -> View {
    let ink = Rgba::hex(0x888888);
    column(12, [text(&tab.title, 300, ink).medium(), text(&tab.address, 140, ink), empty().height(1)])
        .pad(60)
        .wide()
        .tall()
}

fn wanted(name: &str) -> bool {
    std::env::args().len() < 2 || std::env::args().skip(1).any(|start| name.starts_with(&start))
}

struct Shot<'a> {
    fonts: &'a Fonts,
    model: Model,
    state: State,
    dark: bool,
    ui: Ui,
    scale: u32,
}

impl<'a> Shot<'a> {
    fn new(fonts: &'a Fonts, model: Model) -> Self {
        Self { fonts, model, state: State::new(), dark: false, ui: Ui::new(), scale: 1024 }
    }

    fn does(mut self, action: Action) -> Self {
        self.act(&action);
        self
    }

    fn act(&mut self, action: &Action) {
        self.state.apply(&mut self.model, action);
    }

    fn lay_out(&mut self) {
        let scale = Scale::new(self.scale);
        let cx = Cx::new(&self.model, &self.state, Theme::new(self.dark));
        let host =
            Host { width: WIDE, height: HIGH, lights: 80, page: &page, notes: &[], menu_at: Point::new(140, 220) };
        let paper = Paper::new(self.fonts, 1, 1);
        self.ui.lay_out(&window(cx, &host), Rect::new(0, 0, scale.px(WIDE), scale.px(HIGH)), scale, &paper);
    }

    fn save(&self, name: &str) {
        let scale = Scale::new(self.scale);
        let mut paper = Paper::new(self.fonts, scale.px(WIDE), scale.px(HIGH));
        self.ui.paint(&mut paper, Rgba::hex(0x007aff));
        paper.save(&std::path::Path::new("preview").join(format!("{name}.png")));
        if self.scale == 1024 {
            SHEET.lock().unwrap().push(paper.pixels);
        }
    }

    fn still(mut self, name: &str) {
        if !wanted(name) {
            return;
        }
        self.lay_out();
        self.ui.tick(0);
        self.save(name);
    }
}

fn main() {
    std::fs::create_dir_all("preview").unwrap();
    let fonts = Fonts::load().expect("the fonts of Windows");
    let fonts = &fonts;
    let plain = || Shot::new(fonts, support::plain());
    let full = || Shot::new(fonts, support::full());
    Shot { scale: 2048, ..plain() }.still("window");
    full().still("full");
    Shot { dark: true, ..full() }.still("full-dark");
    for (name, at) in [("tabs-top", 0), ("tabs-right", 2), ("tabs-icons", 3)] {
        full().does(Action::Setting("tabs.layout", search_ui::action::Change::Pick(at))).still(name);
    }
    for page in Page::ALL {
        let name = page.title().to_lowercase().replace([' ', '\'', '&'], "");
        full().does(Action::Show(Panel::Settings)).does(Action::Settings(page)).still(&format!("settings-{name}"));
    }
    for panel in support_panels() {
        full().does(Action::Show(panel)).still(&format!("panel-{}", format!("{panel:?}").to_lowercase()));
    }
    for at in 0..4 {
        let shot = (0..at)
            .fold(full().does(Action::Show(Panel::Welcome)), |shot, _| shot.does(Action::Welcome(WelcomeDo::Next)));
        shot.still(&format!("welcome-{at}"));
    }
    full().does(Action::Menu(Menu::Tab(TabId(5)))).still("menu-tab");
    full().does(Action::Tab(TabId(14), TabDo::Select)).still("blank");
    full().does(Action::Tab(TabId(15), TabDo::Select)).still("trouble");
    let mut split = full();
    split.model.split = Some(Split { tabs: vec![TabId(5), TabId(6)], share: 600, rows: false });
    split.still("split");
    for ask in [Ask::Capture, Ask::Agent, Ask::Dialog, Ask::ApplePairing] {
        let mut shot = plain();
        shot.model.questions = vec![support::question(ask)];
        shot.model.toast = "Copied".into();
        shot.still(&format!("ask-{}", format!("{ask:?}").to_lowercase()));
    }
    if wanted("loose") {
        let mut shot = full();
        let (model, state) = (shot.model.clone(), State::new());
        let cx = Cx::new(&model, &state, Theme::new(false));
        for some in support::loose(cx).chunks(6) {
            let cells = some.iter().map(|(name, view)| {
                let within = view.clone().boxed().max_width(370).max_height(330);
                column(6, [text(name, 110, Rgba::hex(0xcc3300)), within]).size(380, 360)
            });
            let sheet = search_ui::view::grid(search_ui::view::Columns::Count(3), 8, cells)
                .pad(12)
                .wide()
                .tall()
                .fill(cx.theme.frame);
            shot.ui = Ui::new();
            shot.ui.lay_out(&sheet, Rect::new(0, 0, WIDE, HIGH), Scale::new(1024), &Paper::new(fonts, 1, 1));
            (0..60).for_each(|_| _ = shot.ui.tick(16));
            shot.save("loose");
        }
    }
    moving(plain(), "move-tab", &[Action::Tab(TabId(8), TabDo::Select)]);
    moving(full(), "move-settings", &[Action::Show(Panel::Settings)]);
    moving(plain(), "move-sidebar", &[Action::Run("view.fold")]);
    moving(full(), "move-space", &[Action::Space(search_ui::action::SpaceId(2), search_ui::action::SpaceDo::Go)]);
    moving(plain(), "move-close", &[Action::Tab(TabId(6), TabDo::Close)]);
    if let Some(name) = std::env::args().nth(1) {
        sheet(fonts, &name);
    }
}

/// All the pictures of this run beside each other, two in a row.
fn sheet(fonts: &Fonts, name: &str) {
    let all = SHEET.lock().unwrap();
    let rows = all.len().div_ceil(2) as i32;
    let mut paper = Paper::new(fonts, WIDE * 2 + 8, (HIGH + 8) * rows);
    for (at, pixels) in all.iter().enumerate() {
        let (left, top) = ((at % 2) * (WIDE as usize + 8), (at / 2) * (HIGH as usize + 8));
        for (y, line) in pixels.chunks(WIDE as usize).enumerate() {
            let from = (top + y) * paper.width as usize + left;
            paper.pixels[from..from + line.len()].copy_from_slice(line);
        }
    }
    paper.save(&std::path::Path::new("preview").join(format!("sheet-{name}.png")));
}

fn support_panels() -> [Panel; 20] {
    use Panel::*;
    [
        History,
        Downloads,
        Bookmarks,
        Archive,
        Passwords,
        Hidden,
        WhatsNew,
        ReleaseNotes,
        About,
        Import,
        Omnibox,
        Find,
        SiteCard,
        SpacesSpread,
        SidePanel,
        Assistant,
        SpaceLook,
        PeekMission,
        Peek,
        ExtensionMenu,
    ]
}

/// The same change at a few moments of its way.
fn moving(mut shot: Shot, name: &str, actions: &[Action]) {
    if !wanted(name) {
        return;
    }
    shot.lay_out();
    shot.ui.event(Event::PointerMoved(Point::new(900, 500)));
    shot.ui.tick(16);
    for action in actions {
        shot.act(action);
    }
    shot.lay_out();
    let mut now = 0;
    for at in [16, 64, 128, 256] {
        while now < at {
            shot.ui.tick(16);
            now += 16;
        }
        shot.save(&format!("{name}-{at}"));
    }
    while shot.ui.tick(16) && now < 1200 {
        now += 16;
    }
    println!("{name}: at rest after {now} ms");
}
