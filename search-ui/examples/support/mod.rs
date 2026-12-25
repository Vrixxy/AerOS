//! A canvas in memory and a window full of things, for the previews and the tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use search_ui::action::{Ask, EntryId, FolderId, GroupId, List, SpaceId, TabId};
use search_ui::canvas::{Canvas, Font, Measure, Weight};
use search_ui::geom::{Corners, Point, Rect, Rgba};
use search_ui::icon;
use search_ui::model::*;
use search_ui::parts::*;
use search_ui::view::{Place, View, empty};

pub struct Fonts {
    faces: Vec<fontdue::Font>,
    widths: RefCell<HashMap<(usize, i32, char), f32>>,
}

impl Fonts {
    pub fn load() -> Option<Self> {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:/Windows".into()) + "/Fonts/";
        let faces = ["segoeui.ttf", "seguisb.ttf", "segoeuib.ttf", "consola.ttf", "seguisym.ttf"].iter().map(|name| {
            let bytes = std::fs::read(dir.clone() + name).ok()?;
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
        });
        Some(Self { faces: faces.collect::<Option<_>>()?, widths: RefCell::default() })
    }

    fn face(&self, font: Font, letter: char) -> usize {
        let face = match (font.mono, font.weight) {
            (true, _) => 3,
            (_, Weight::Regular) => 0,
            (_, Weight::Bold) => 2,
            _ => 1,
        };
        if self.faces[face].lookup_glyph_index(letter) == 0 { 4 } else { face }
    }

    fn advance(&self, font: Font, letter: char) -> f32 {
        let face = self.face(font, letter);
        *self
            .widths
            .borrow_mut()
            .entry((face, font.tenths, letter))
            .or_insert_with(|| self.faces[face].metrics(letter, font.tenths as f32 / 10.0).advance_width)
    }
}

pub struct Paper<'a> {
    pub fonts: &'a Fonts,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<[u8; 3]>,
    clip: Rect,
}

impl<'a> Paper<'a> {
    pub fn new(fonts: &'a Fonts, width: i32, height: i32) -> Self {
        let whole = Rect::new(0, 0, width, height);
        Self { fonts, width, height, pixels: vec![[255; 3]; (width * height) as usize], clip: whole }
    }

    fn dot(&mut self, x: i32, y: i32, colour: Rgba, cover: u8) {
        if !self.clip.contains(Point::new(x, y)) || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let alpha = u32::from(colour.alpha) * u32::from(cover) / 255;
        let under = &mut self.pixels[(y * self.width + x) as usize];
        for (under, over) in under.iter_mut().zip([colour.red, colour.green, colour.blue]) {
            *under = ((u32::from(*under) * (255 - alpha) + u32::from(over) * alpha + 127) / 255) as u8;
        }
    }

    fn seen(&self, rect: Rect) -> Rect {
        rect.intersect(self.clip).intersect(Rect::new(0, 0, self.width, self.height))
    }

    pub fn save(&self, path: &std::path::Path) {
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut encoder = png::Encoder::new(file, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(self.pixels.as_flattened()).unwrap();
    }
}

impl Measure for Paper<'_> {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        text.chars().map(|letter| self.fonts.advance(font, letter)).sum::<f32>().ceil() as i32
    }
}

impl Canvas for Paper<'_> {
    fn set_clip(&mut self, clip: Rect) {
        self.clip = clip;
    }

    fn fill(&mut self, rect: Rect, corners: Corners, colour: Rgba) {
        let seen = self.seen(rect);
        for y in seen.y..seen.bottom() {
            for x in seen.x..seen.right() {
                self.dot(x, y, colour, icon::rounded(rect, corners, x, y));
            }
        }
    }

    fn stroke(&mut self, rect: Rect, corners: Corners, width: i32, colour: Rgba) {
        let seen = self.seen(rect);
        let inner = rect.inset(width);
        let round = corners.map(|by| (by - width).max(0));
        for y in seen.y..seen.bottom() {
            for x in seen.x..seen.right() {
                let cover = icon::rounded(rect, corners, x, y).saturating_sub(icon::rounded(inner, round, x, y));
                self.dot(x, y, colour, cover);
            }
        }
    }

    fn mask(&mut self, rect: Rect, coverage: &[u8], colour: Rgba) {
        assert_eq!(coverage.len(), (rect.width.max(0) * rect.height.max(0)) as usize);
        for (at, cover) in (0i32..).zip(coverage) {
            self.dot(rect.x + at % rect.width, rect.y + at / rect.width, colour, *cover);
        }
    }

    fn text(&mut self, at: Point, text: &str, font: Font, colour: Rgba) {
        let size = font.tenths as f32 / 10.0;
        let height = self.line_height(font) as f32;
        let base = at.y as f32 + height / 2.0 + size * 0.36;
        let mut pen = at.x as f32;
        for letter in text.chars() {
            let face = self.fonts.face(font, letter);
            let (glyph, bits) = self.fonts.faces[face].rasterize(letter, size);
            let left = (pen + glyph.xmin as f32).round() as i32;
            let top = (base - glyph.ymin as f32 - glyph.height as f32).round() as i32;
            for (at, cover) in bits.iter().enumerate() {
                self.dot(left + (at % glyph.width) as i32, top + (at / glyph.width) as i32, colour, *cover);
            }
            pen += self.fonts.advance(font, letter);
        }
    }
}

fn mark(letter: &str) -> Mark {
    Mark { image: None, letter: letter.into() }
}

fn tab(id: u32, title: &str, site: &str, pin: Pin) -> Tab {
    let letter = site.chars().next().unwrap_or('S').to_uppercase().to_string();
    Tab {
        id: TabId(id),
        title: title.into(),
        site: site.into(),
        address: format!("https://{site}/"),
        mark: mark(&letter),
        pin,
        ..Tab::default()
    }
}

pub fn entry(id: u32, title: &str, detail: &str, heading: &str) -> Entry {
    let letter = title.chars().next().unwrap_or('S').to_string();
    Entry {
        id: EntryId(id),
        title: title.into(),
        detail: detail.into(),
        heading: heading.into(),
        mark: mark(&letter),
        ..Entry::default()
    }
}

/// What the picture in the original's own repository shows.
pub fn plain() -> Model {
    let mut tabs = vec![
        tab(1, "X", "x.com", Pin::Square),
        tab(2, "Netflix", "netflix.com", Pin::Square),
        tab(3, "Figma", "figma.com", Pin::Square),
        tab(4, "Spotify", "spotify.com", Pin::Square),
    ];
    tabs.push(tab(5, "Office Commun", "officecommun.com", Pin::None));
    tabs.push(tab(6, "Mac Studio — Apple", "apple.com", Pin::None));
    tabs.push(tab(7, "driceroland · GitHub", "github.com", Pin::None));
    tabs.push(tab(8, "Are.na", "are.na", Pin::None));
    Model { tabs, active: TabId(5), version: "1.0.30".into(), can_back: true, ..Model::default() }
}

/// Something in every list, every group and every corner.
pub fn full() -> Model {
    let mut model = plain();
    model.groups = vec![Group { id: GroupId(1), name: "Trip".into(), colour: 3, folded: false }];
    model.folders = vec![
        Folder { id: FolderId(1), name: "Reading".into(), colour: 2, folded: false, live: false },
        Folder { id: FolderId(2), name: "Pull requests".into(), colour: 0, folded: false, live: true },
    ];
    let mut more = vec![
        Tab {
            group: Some(GroupId(1)),
            sound: Sound::Playing,
            ..tab(9, "Lisbon in four days", "guide.example", Pin::None)
        },
        Tab { group: Some(GroupId(1)), asleep: true, ..tab(10, "Trains", "trains.example", Pin::None) },
        Tab { folder: Some(FolderId(1)), wandered: true, ..tab(11, "The long read", "news.example", Pin::Row) },
        Tab { loading: true, ..tab(12, "Loading…", "slow.example", Pin::None) },
        Tab { private: true, recording: true, camera: Device::Active, ..tab(13, "Meeting", "meet.example", Pin::None) },
        Tab { blank: true, ..tab(14, "", "", Pin::None) },
        Tab { trouble: Some(Trouble::NotFound), ..tab(15, "Not there", "nowhere.example", Pin::None) },
    ];
    more[0].blocked_popups = vec!["https://ads.example/one".into()];
    more[1].translation = Some(Translation::Done { from: "Portuguese".into() });
    model.tabs.extend(more);
    model.tabs[4].read = 400;
    model.tabs[4].peek = Some(mark("P"));
    model.tabs[1].unread = 12;
    model.spaces = (1..4)
        .map(|id| Space {
            id: SpaceId(id),
            name: ["Home", "Work", "Study"][id as usize - 1].into(),
            icon: id as u8,
            look: [Look::Plain, Look::Colour(4), Look::Gradient(1, 135)][id as usize - 1],
            strength: 1,
            ..Space::default()
        })
        .collect();
    model.space = SpaceId(1);
    model.peeks = vec![tab(30, "A peek", "peek.example", Pin::None), tab(31, "Another", "other.example", Pin::None)];
    let folder =
        |id, title: &str, depth| Entry { folder: true, open: true, depth, count: 2, ..entry(id, title, "", "") };
    let under = |id, title: &str, detail: &str| Entry { depth: 1, ..entry(id, title, detail, "") };
    let mut lists: BTreeMap<List, Vec<Entry>> = BTreeMap::new();
    lists.insert(
        List::History,
        vec![
            entry(1, "Office Commun", "officecommun.com", "Today"),
            entry(2, "Are.na", "are.na", ""),
            entry(3, "Mac Studio — Apple", "apple.com/mac-studio", "Yesterday"),
        ],
    );
    lists.insert(
        List::Bookmarks,
        vec![
            folder(1, "Design", 0),
            under(2, "Are.na", "are.na"),
            under(3, "Figma", "figma.com"),
            entry(4, "GitHub", "github.com", ""),
        ],
    );
    lists.insert(
        List::BookmarksBar,
        vec![folder(1, "Design", 0), entry(4, "GitHub", "github.com", ""), entry(5, "Are.na", "are.na", "")],
    );
    lists.insert(
        List::Blocked,
        vec![folder(1, "meet.example", 0), under(2, "Camera", "Allowed"), under(3, "Microphone", "Allowed")],
    );
    for list in [
        List::Archive,
        List::Hidden,
        List::Cards,
        List::Extensions,
        List::Sources,
        List::Profiles,
        List::SharedSignIns,
        List::Routes,
        List::AppSites,
        List::Paused,
        List::Filters,
        List::UserScripts,
        List::SiteStyles,
        List::Accounts,
        List::BackHistory,
        List::ForwardHistory,
        List::Launcher,
        List::Switcher,
        List::NewTabs,
        List::Feed,
        List::Recordings,
        List::Links,
        List::DevTools,
        List::Keywords,
    ] {
        lists.insert(
            list,
            vec![
                Entry { on: true, ..entry(1, "First of them", "first.example", "") },
                entry(2, "Second", "second.example", ""),
            ],
        );
    }
    model.entries = lists;
    let fetch = |id, name: &str, state, done| Download {
        id: EntryId(id),
        name: name.into(),
        detail: "12 MB of 40 MB".into(),
        speed: "3.1 MB/s".into(),
        state,
        done,
        ..Download::default()
    };
    model.downloads = vec![
        fetch(1, "atlas.pdf", Fetch::Downloading, Some(30)),
        fetch(2, "film.mov", Fetch::Paused, Some(60)),
        fetch(3, "photo.png", Fetch::Done, None),
        fetch(4, "broken.zip", Fetch::Failed, None),
    ];
    model.logins = vec![
        Login { id: EntryId(1), site: "github.com".into(), user: "octo".into(), mark: mark("G"), ..Login::default() },
        Login {
            id: EntryId(2),
            site: "github.com".into(),
            user: "work".into(),
            secret: Some("shown".into()),
            mark: mark("G"),
            ..Login::default()
        },
    ];
    model.agents = vec![AgentSession { client: "Claude".into(), busy: true, always: false }];
    model.turns = vec![Turn {
        question: "What is it about?".into(),
        answer: "Two short lines about the page, long enough to go over one line of the panel.".into(),
        ..Turn::default()
    }];
    model.song = Some(Song {
        title: "A title that is much too long for the row it is in".into(),
        artist: "An artist".into(),
        playing: true,
        ..Song::default()
    });
    model.update = Update::Ready;
    model.profile = "Home".into();
    model
}

pub fn asks() -> Vec<Ask> {
    use Ask::*;
    vec![
        Capture,
        Screen,
        SavePassword,
        SaveCard,
        TypedPassword,
        FillCard,
        Agent,
        Extension,
        Captive,
        Blocked,
        Translate,
        MergeSplit,
        TabOffer,
        Store,
        ApplePairing,
        Copied,
        Quit,
        Join,
        HomePage,
        OpenApp,
        Notifications,
        Location,
        Dialog,
        Memory,
        IPhone,
        OfferPasswords,
    ]
}

pub fn question(ask: Ask) -> Question {
    Question {
        ask,
        text: "Let meet.example use the camera?".into(),
        detail: "Something more about it.".into(),
        about: "camera".into(),
        choices: vec!["Allow".into()],
    }
}

/// The parts the window doesn't place by itself.
pub fn loose(cx: Cx) -> Vec<(&'static str, View)> {
    let model = cx.model;
    let tabs: Vec<&Tab> = model.tabs.iter().skip(4).take(3).collect();
    let (tab, other) = (tabs[0], tabs[1]);
    let page = || empty().size(200, 90);
    let mut all = vec![
        ("site offer", omnibox::site_offer(cx, "GitHub")),
        ("tab finder", omnibox::tab_finder(cx)),
        ("in another window", pages::in_another_window(cx, tab)),
        ("reader look", pages::reader_look(cx)),
        ("caution", pages::caution(cx)),
        ("side panel", pages::side_panel(cx, "Notes", true, page())),
        ("side toolbar", pages::side_toolbar(cx, "notes.example", true, false)),
        ("dev tip", pages::dev_tip(cx, "Inspector", "Looks inside the page", "⌥⌘I")),
        ("little window", pages::little_window(cx, tab, page())),
        ("popup window", pages::popup_window(cx, tab, page())),
        ("swipe disc", pages::swipe_disc(cx, true, 700)),
        ("markdown bar", pages::markdown_bar(cx, tab, true)),
        ("download edge", pages::download_edge(cx)),
        ("pin preview", peek::pin_preview(cx, tab)),
        ("store offer", prompts::store_offer(cx, false)),
        ("typed password", prompts::typed_password(cx)),
        ("pointer hint", prompts::pointer_hint()),
        ("full screen hint", prompts::full_screen_hint()),
        ("site list", prompts::site_list(cx, List::Hidden, "Sites", "None yet")),
        ("tabbed settings", settings::tabbed(cx)),
        ("runs on", settings::runs_on(cx, EntryId(1))),
        ("shortcut menu", settings::shortcut_menu(cx, "file.newTab")),
        ("dev bar switch", settings::dev_bar_switch(cx)),
        ("welcome again", settings::welcome_again(cx)),
        ("folder peek", sidebar::folder_peek(cx, "Reading", &tabs)),
        ("site grid", sidebar::site_grid(cx)),
        ("open in", spaces::open_in(cx)),
        ("drop hint", split::drop_hint(cx, tab, Place::LEFT)),
        ("drag preview", split::drag_preview(cx, &tabs)),
        ("pane question", split::pane_question(cx, &question(Ask::Capture))),
        ("merge hint", split::merge_hint(cx, tab, other)),
        ("tab offers", split::tab_offers(cx, &tabs)),
    ];
    all.extend(pages::downloads_float(cx).map(|view| ("downloads float", view)));
    all
}
