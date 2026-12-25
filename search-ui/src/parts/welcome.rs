//! The first run, the news after an update, and the About window.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::Cx;
use super::controls::{
    big, centred_column, filled, hairline, pill, plate, raised, ring, segments, small, small_field, switch,
    text_button, top_row, upright,
};
use crate::action::{Action, Change, Choosing, Field, List, Panel, WelcomeDo};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::motion::{Enter, Key};
use crate::theme::shadow;
use crate::view::{Place, View, column, empty, icon, row, scroll, spacer, stack, text, words};

pub const PAGES: u8 = 4;

/// Keys worth knowing, shown on the last page.
pub const KEYS: [(&str, &str); 14] = [
    ("⌘T", "A new tab. Type a place, or words to search."),
    ("⌘K", "Every open tab, by name."),
    ("⌘,", "Settings, including passwords and updates. ⌘F there finds any setting."),
    ("⌃1", "Spaces: separate tabs and sign-ins. Turn them on in Settings › Spaces & Pins, or Set Up Like Arc there."),
    ("⌥⌘N", "Split a page in two, ⌥-click a tab to put it beside the page, or drag a tab onto a page."),
    ("⌘O", "Links from other apps open in a small window; ⌘O keeps one as a tab. Settings › Browsing."),
    ("⌘L", "Suggestions from your search engine as you type — off until you turn them on in Settings › Browsing."),
    ("⌘", "Held, it can show each tab's number for ⌘1–9. Settings › Tabs."),
    ("⌘1", "Pressed again on its pin, back to where you were."),
    ("⇧⌘P", "Float a video in Search's window, or in macOS's picture in picture. Settings › Browsing."),
    ("⌃-click", "Claude or ChatGPT in a side panel beside the page: right-click a tab › Open in Side Panel."),
    ("⌘Q", "Search can ask before it quits. Settings › General."),
    ("⌃-click", "Translate a page into your language, on this Mac — nothing is sent anywhere."),
    ("⌘,", "AI summaries and questions about a page — off until you turn it on in Settings › AI."),
];

/// The news of the version in front: a symbol, a title and a line each.
pub const HIGHLIGHTS: [(&str, &str, &str); 6] = [
    (
        "sidebar.left",
        "Arc-style sidebar",
        "Off until you turn it on in Settings › Appearance: airier pins, a raised tab and Arc's address pill.",
    ),
    (
        "rectangle.righthalf.inset.filled",
        "Your sites in the side panel",
        "Keep This Page in Side Panel adds the site you're on beside Claude, ChatGPT, Gemini and Perplexity.",
    ),
    (
        "macwindow",
        "Full screen in this window",
        "Off until you turn it on: a video going full screen stays in Search's window, on the desktop you are on, as in Chrome.",
    ),
    ("clock.arrow.circlepath", "History › Select", "Pick several pages, or a range, and remove them together."),
    (
        "checkmark.shield",
        "Back on macOS 15.0",
        "Search opens again on macOS 15.0, and wallet extensions such as MetaMask connect again.",
    ),
    ("heart", "Thanks", "To everyone who wrote in and sent a fix: 155 of them are in this update."),
];

fn heading(cx: Cx, title: &str, line: &str) -> View {
    column(8, [text(title, 260, cx.theme.ink).medium(), words(line, 140, cx.theme.muted)]).wide()
}

fn choice(cx: Cx, title: &str, detail: &str, on: bool, act: Action) -> View {
    let t = cx.theme;
    let said = column(2, [text(title, 130, t.ink), words(detail, 115, t.muted)]);
    row(12, [said.grow(), switch(cx, on, act)]).wide()
}

fn ticked(cx: Cx, at: u8) -> bool {
    cx.state.value("import.parts").ticks & (1 << at) != 0
}

fn hello(cx: Cx) -> View {
    let t = cx.theme;
    let said = "A browser with nothing in the way. Four megabytes, the engine already in your Mac, and as little around the page as we could manage.";
    let on =
        |id, title: &str, detail: &str| choice(cx, title, detail, cx.state.on(id), Action::Setting(id, Change::Toggle));
    let devices = column(
        14,
        [
            on(
                "sync.icloud",
                "Sync with iCloud",
                "Open tabs, pins, spaces, bookmarks and a few settings, on your iPhone and other Macs. End-to-end encrypted, in your own iCloud.",
            ),
            hairline(cx),
            on("handoff", "Handoff", "The page in front shows up on your iPhone and iPad."),
        ],
    );
    let note = small(cx, "Nothing starts until you leave this welcome. Both are in Settings › General.").pad_x(4);
    centred_column(
        22,
        [
            centred_column(
                10,
                [text("Search", 340, t.ink).medium(), words(said, 145, t.muted).lines(4).centred().max_width(400)],
            ),
            column(10, [devices.pad_x(16).pad_y(14).wide().fill(t.wash).round(12), note])
                .max_width(440)
                .margin(10, 0, 0, 0),
        ],
    )
}

fn bring(cx: Cx) -> View {
    let t = cx.theme;
    let sources = cx.model.list(List::Sources);
    let at = usize::from(cx.state.choice(Choosing::ImportSource));
    let line = "Passwords go into your keychain, bookmarks into the menu, and history means the address field already knows where you go. Nothing in the other browser changes.";
    let mut parts = alloc::vec![heading(cx, "Bring things over.", line)];
    if let Some(source) = sources.get(at).or(sources.first()) {
        let mut inside = Vec::new();
        if sources.len() > 1 {
            let names: Vec<&str> = sources.iter().take(8).map(|one| one.title.as_str()).collect();
            let picked = u8::try_from(at).unwrap_or(0);
            inside
                .push(segments(cx, &names, picked, false, |at| Action::Choose(Choosing::ImportSource, u16::from(at))));
        } else {
            inside.push(text(&format!("From {}", source.title), 130, t.ink));
        }
        inside.push(words(&format!("{} can bring: {}", source.title, source.detail.to_lowercase()), 120, t.muted));
        let options = [
            ("Passwords", "macOS will ask once for that browser's keychain key"),
            ("Bookmarks", "Folders and all, behind the bookmark button"),
            ("History", "The last few thousand places, for finishing addresses"),
        ];
        inside.extend((0u8..).zip(options).map(|(at, (title, detail))| {
            choice(cx, title, detail, ticked(cx, at), Action::Setting("import.parts", Change::Tick(at)))
        }));
        parts.push(column(14, inside).wide());
        let busy = source.open;
        let mut keys = alloc::vec![big(
            cx,
            None,
            if busy { "Bringing…" } else { "Bring them in" },
            true,
            Action::Welcome(WelcomeDo::Bring)
        )];
        if busy {
            keys.push(ring(10, None, t.muted));
        }
        if !source.note.is_empty() {
            keys.push(text(&source.note, 130, t.muted));
        }
        parts.push(row(12, keys));
    } else {
        parts.push(words("No other browser found on this Mac — nothing to bring.", 130, t.muted));
    }
    parts.push(pill(cx, "From a file another browser exported…", Action::Welcome(WelcomeDo::FromFile)));
    column(22, parts).wide()
}

/// What a tab wears in the two pictures: a site's colour, a letter or nothing.
fn wear(cx: Cx, at: usize) -> View {
    let t = cx.theme;
    let square = empty().size(10, 10).round(2);
    match cx.state.pick("glyph") {
        0 => {
            let tint = [0xff3b30, 0x007aff, 0x34c759, 0xff9500].get(at).copied().unwrap_or(0x8e8e93);
            square.fill(Rgba::hex(tint).at(700))
        }
        1 => {
            let letter = ["G", "M", "Y", "W"].get(at).copied().unwrap_or("G");
            square.fill(t.ink_at(60)).over(Place::CENTRE, text(letter, 65, t.muted).medium())
        }
        _ => square.fill(t.ink_at(60)),
    }
}

fn way(cx: Cx, title: &str, side: bool, chosen: bool) -> View {
    let t = cx.theme;
    let dots = || row(3, [0; 3].map(|_| empty().size(5, 5).fill(t.faint).capsule()));
    let tint = |at: usize| if at == 0 { t.wash } else { t.hover };
    let inside = if side {
        let mut titles = alloc::vec![dots().margin(0, 0, 4, 0)];
        titles.extend((0..4).map(|at| row(3, [wear(cx, at), empty().height(8).grow().fill(tint(at)).round(3)]).wide()));
        row(0, [column(4, titles).pad(8).width(62), upright(cx)]).tall()
    } else {
        let mut titles = alloc::vec![dots().margin(0, 6, 0, 0)];
        titles.extend(
            (0..4).map(|at| row(3, [wear(cx, at), empty().size(24, 8).fill(tint(at)).round(3)]).margin(0, 3, 0, 0)),
        );
        row(3, titles).pad(8)
    };
    let picture =
        stack(Place::TOP_LEFT, [inside]).height(110).wide().fill(t.ground).border(t.hairline).round(8).clipped();
    let title = text(title, 130, t.ink);
    let card = column(10, [picture, if chosen { title.medium() } else { title }]).pad(10).round(14).grow();
    let card = card.border(if chosen { t.ink_at(350) } else { t.hairline }).gives();
    let card = if chosen { card.fill(t.wash) } else { card.hover_fill(t.hover) };
    card.does(Action::Setting("tabs.layout", Change::Pick(u8::from(side))))
}

fn hold(cx: Cx) -> View {
    let t = cx.theme;
    let side = cx.state.pick("tabs.layout") != 0;
    let line = "Titles down the side, or across the top. The grey slides to the tab you pick either way, and you can change your mind with ⇧⌘S.";
    let arc = cx.state.on("sidebar.arc");
    let said = column(
        3,
        [
            text("Coming from Arc?", 135, t.ink),
            words(
                "Tabs on the left, spaces, pinned rows, and Arc's habits: tabs that close after 12 hours, peek, the floating video.",
                115,
                t.muted,
            ),
        ],
    );
    let end = if arc {
        text("Set up like Arc", 120, t.muted)
    } else {
        big(cx, None, "Set Up Like Arc", false, Action::Welcome(WelcomeDo::LikeArc))
    };
    column(
        22,
        [
            heading(cx, "Two ways to hold it.", line),
            row(12, [way(cx, "Sidebar", true, side), way(cx, "Tab strip", false, !side)]).wide(),
            row(
                12,
                [
                    text("Tabs wear", 130, t.ink),
                    segments(cx, &["Icons", "Letters", "Nothing"], cx.state.pick("glyph"), false, |at| {
                        Action::Setting("glyph", Change::Pick(at))
                    }),
                ],
            ),
            row(14, [said.grow(), end]).pad_x(16).pad_y(14).wide().border(t.hairline).round(12),
        ],
    )
    .wide()
}

fn links(cx: Cx) -> View {
    let t = cx.theme;
    let line =
        "A click in Mail, in Slack, in a PDF — macOS sends it to whichever browser is the default. It can be this one.";
    let default = if cx.model.default_browser {
        row(8, [icon("checkmark", 110, Weight::Medium, t.muted), text("Search is the default browser", 130, t.muted)])
    } else {
        big(cx, None, "Make Search the default", true, Action::Welcome(WelcomeDo::MakeDefault))
    };
    let mut keys = alloc::vec![text("A few things worth knowing", 110, t.muted).medium()];
    keys.extend(KEYS.iter().map(|(key, what)| {
        let key = text(key, 120, t.ink).medium().centred().pad_x(7).pad_y(3).min_width(44).fill(t.wash).round(6);
        row(10, [key, words(what, 125, t.muted).grow()]).wide()
    }));
    let keys = scroll("welcome.keys", column(8, keys).wide()).wide().max_height(280);
    column(22, [heading(cx, "Links from other apps.", line), default, keys]).wide()
}

pub fn welcome(cx: Cx) -> View {
    let t = cx.theme;
    let at = cx.state.welcome.min(PAGES - 1);
    let page = match at {
        0 => hello(cx),
        1 => bring(cx),
        2 => hold(cx),
        _ => links(cx),
    };
    let page = page.comes(Key::of("welcome", u64::from(at)), Enter::Turn(40));
    let dots = (0..PAGES).map(|one| {
        empty()
            .size(6, 6)
            .fill(if one == at { t.ink } else { t.faint.at(600) })
            .capsule()
            .key(Key::of("welcome.dot", u64::from(one)))
    });
    let mut foot = alloc::vec![row(6, dots), spacer()];
    if at > 0 {
        foot.push(text_button(cx, "Back", t.muted, Action::Welcome(WelcomeDo::Back)));
    }
    let last = at + 1 >= PAGES;
    if !last {
        foot.push(text_button(cx, "Skip", t.muted, Action::Welcome(WelcomeDo::Skip)));
    }
    let next = if last { WelcomeDo::Finish } else { WelcomeDo::Next };
    foot.push(big(cx, None, if last { "Start browsing" } else { "Continue" }, true, Action::Welcome(next)));
    let middle = stack(Place::CENTRE, [page.max_width(520)]).wide().grow();
    let foot = stack(Place::CENTRE, [row(14, foot).max_width(520).wide()]).wide();
    column(0, [middle, foot]).wide().tall().pad(40).fill(t.ground).solid()
}

pub fn highlights(cx: Cx) -> View {
    let t = cx.theme;
    let rows = HIGHLIGHTS.map(|(name, title, line)| {
        let said = column(2, [text(title, 130, t.ink).semibold(), words(line, 120, t.muted)]).grow();
        top_row(12, [icon(name, 140, Weight::Regular, t.ink).boxed().size(22, 22), said]).wide()
    });
    column(13, rows).wide()
}

/// Shown once after an update.
pub fn whats_new(cx: Cx) -> View {
    super::prompts::update_card(cx)
}

/// One version of the notes: its number, its date, its headline and the lists under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    pub version: String,
    pub date: String,
    pub headline: String,
    pub new: Vec<String>,
    pub better: Vec<String>,
    pub fixed: Vec<String>,
}

pub fn release_notes(cx: Cx, notes: &[Notes]) -> View {
    let t = cx.theme;
    let list = |title: &str, lines: &[String]| {
        let rows = lines
            .iter()
            .take(200)
            .map(|line| top_row(8, [text("·", 125, t.faint), words(line, 125, t.ink).grow()]).wide());
        let mut parts = alloc::vec![text(title, 115, t.muted).medium()];
        parts.extend(rows);
        (!lines.is_empty()).then(|| column(5, parts).wide())
    };
    let versions = notes.iter().map(|note| {
        let head =
            row(8, [text(&format!("Search {}", note.version), 140, t.ink).semibold(), text(&note.date, 120, t.muted)]);
        let mut parts = alloc::vec![head, words(&note.headline, 130, t.muted)];
        parts.extend(list("New", &note.new));
        parts.extend(list("Better", &note.better));
        parts.extend(list("Fixed", &note.fixed));
        column(10, parts).wide()
    });
    let mut parts: Vec<View> = versions.collect();
    if parts.is_empty() {
        parts.push(highlights(cx));
    }
    plate(
        cx,
        "What's New",
        560,
        Action::Hide(Panel::ReleaseNotes),
        scroll("notes", column(26, parts).wide()).wide().max_height(440),
        None,
    )
}

/// The form for news by email and for the beta of the iPhone app.
pub fn join(cx: Cx, beta: bool) -> View {
    let send = Action::Field(Field::Email, crate::action::Edit::Submit);
    let empty = cx.state.typed(Field::Email).trim().is_empty();
    let line = if beta {
        "An invite when there's room, and nothing else."
    } else {
        "A few emails a year. Leave with one click."
    };
    let fields = row(
        8,
        [small_field(cx, Field::Email, "you@example.com", 220), filled(cx, "Join", send).dim_unless(!empty, 550)],
    );
    column(8, [fields, small(cx, line)])
}

pub fn iphone_card(cx: Cx) -> View {
    let t = cx.theme;
    let close = Action::Answer(crate::action::Ask::IPhone, crate::action::Reply::No);
    let head = row(
        8,
        [
            icon("iphone", 140, Weight::Medium, t.ink),
            text("Search for iPhone", 140, t.ink).semibold().grow(),
            super::controls::cross(cx, "Close", close),
        ],
    );
    let body = [
        head.wide(),
        words("The same browser in your pocket: your tabs, your spaces, as little around the page.", 125, t.muted),
        join(cx, true),
    ];
    raised(cx, column(12, body).pad(18).width(360), 16, shadow(160, 34, 12))
}

pub fn about(cx: Cx) -> View {
    let t = cx.theme;
    let mark = text("S", 380, t.ground).bold().boxed().size(72, 72).fill(t.ink).round(17);
    let site = text_button(cx, "searchbrowser.app", t.muted, Action::Open(String::from("https://searchbrowser.app")));
    let parts = [
        mark.margin(0, 0, 10, 0),
        text("Search", 150, t.ink).semibold(),
        text(&format!("Version {}", cx.model.version), 110, t.muted).margin(3, 0, 0, 0),
        site.margin(3, 0, 0, 0),
        pill(cx, "What's New", Action::Show(Panel::ReleaseNotes)).margin(12, 0, 0, 0),
        text("© Office Commun · Search", 105, t.faint).margin(16, 0, 0, 0),
    ];
    stack(Place::TOP, [centred_column(0, parts)]).wide()
}

pub fn about_window(cx: Cx) -> View {
    about(cx).margin(34, 28, 20, 28).boxed().width(320).fill(cx.theme.ground)
}
