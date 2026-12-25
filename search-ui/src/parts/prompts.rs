//! What a page, a site or a program asks, and the short news over the page.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::Cx;
use super::controls::{
    self, card, count, cross, field, filled, line, mark, nothing, pill, raised, secret, small, tick,
};
use crate::action::{Action, Ask, Change, Field, List, Panel, Reply};
use crate::canvas::{Font, Shadow, Weight};
use crate::geom::Rgba;
use crate::model::{Entry, Question, Tab, Trouble};
use crate::theme::shadow;
use crate::view::{Align, Place, View, column, empty, flow, icon, row, spacer, spans, stack, text, words};

const LIFT: Shadow = shadow(120, 20, 6);

fn yes(cx: Cx, title: &str, act: Action) -> View {
    text(title, 120, cx.theme.ground).pad_x(11).pad_y(5).fill(cx.theme.ink).capsule().does(act)
}

fn quiet(cx: Cx, title: &str, act: Action) -> View {
    let t = cx.theme;
    text(title, 120, t.muted).pad_x(6).pad_y(5).hover_ink(t.muted, t.ink).capsule().does(act)
}

/// One line with its answers, as most questions are put.
fn strip(cx: Cx, name: &'static str, said: &str, answers: Vec<View>) -> View {
    let t = cx.theme;
    let mut parts =
        alloc::vec![icon(name, 110, Weight::Medium, t.muted), words(said, 125, t.ink).lines(3).max_width(420)];
    parts.extend(answers);
    let line = row(12, parts).pad_left(16).pad_right(10).pad_y(9);
    line.fill(t.ground).border(t.hairline).round(20).shadow(LIFT).solid()
}

/// Draws a question the way its kind is put.
pub fn question(cx: Cx, question: &Question) -> View {
    let ask = question.ask;
    let act = |reply| Action::Answer(ask, reply);
    let not_now = |title: &str| quiet(cx, title, act(Reply::No));
    let first = question.choices.first().map(String::as_str);
    let away = || cross(cx, "Close", act(Reply::Dismiss));
    match ask {
        Ask::Capture | Ask::Location | Ask::Notifications => {
            let name = match question.about.as_str() {
                "location" => "location",
                "microphone" => "mic",
                "notifications" => "bell",
                "cookies" => "person.crop.circle",
                _ => "video",
            };
            strip(
                cx,
                name,
                &question.text,
                alloc::vec![
                    yes(cx, first.unwrap_or("Allow"), act(Reply::Yes)),
                    quiet(cx, "Always allow", act(Reply::Always)),
                    not_now("Don't allow")
                ],
            )
        }
        Ask::SavePassword | Ask::TypedPassword => strip(
            cx,
            "key",
            &question.text,
            alloc::vec![
                yes(cx, first.unwrap_or("Save"), act(Reply::Yes)),
                not_now("Not now"),
                quiet(cx, "Never here", act(Reply::Never))
            ],
        ),
        Ask::SaveCard => strip(
            cx,
            "creditcard",
            &question.text,
            alloc::vec![
                yes(cx, "Save", act(Reply::Yes)),
                not_now("Not now"),
                quiet(cx, "Never here", act(Reply::Never))
            ],
        ),
        Ask::Captive => strip(
            cx,
            "wifi.exclamationmark",
            "Wi-Fi sign-in required",
            alloc::vec![yes(cx, "Open Login Page", act(Reply::Yes)), away()],
        ),
        Ask::Store => strip(
            cx,
            "puzzlepiece.extension",
            "Add this extension to Search",
            alloc::vec![yes(cx, "Add", act(Reply::Yes))],
        ),
        Ask::Screen => screen(cx, question),
        Ask::Agent => agent(cx, question),
        Ask::ApplePairing => pairing(cx, question),
        Ask::MergeSplit | Ask::TabOffer => strip(
            cx,
            "rectangle.split.2x1",
            &question.text,
            alloc::vec![yes(cx, first.unwrap_or("Open"), act(Reply::Yes)), away()],
        ),
        Ask::IPhone => super::welcome::iphone_card(cx),
        Ask::Dialog | Ask::Quit | Ask::Extension | Ask::Join | Ask::OpenApp | Ask::HomePage => dialog(cx, question),
        _ => strip(
            cx,
            "info.circle",
            &question.text,
            alloc::vec![yes(cx, first.unwrap_or("OK"), act(Reply::Yes)), not_now("Not now")],
        ),
    }
}

fn screen(cx: Cx, question: &Question) -> View {
    let t = cx.theme;
    let act = |reply| Action::Answer(Ask::Screen, reply);
    let keys = [
        quiet(cx, "Don't allow", act(Reply::No)),
        pill(cx, "Share a Screen", act(Reply::Pick(0))),
        yes(cx, "Share a Window", act(Reply::Pick(1))),
    ];
    let head = controls::top_row(
        10,
        [
            icon("rectangle.on.rectangle", 130, Weight::Medium, t.muted),
            words(&question.text, 130, t.ink).medium().grow(),
        ],
    );
    let mut parts = alloc::vec![head.wide()];
    if !question.detail.is_empty() {
        parts.push(small(cx, &question.detail));
    }
    parts.push(flow(Align::End, 8, keys).wide());
    raised(cx, column(14, parts).pad(18).width(400), 16, LIFT)
}

/// A program on this machine that wants to drive the browser.
fn agent(cx: Cx, question: &Question) -> View {
    let t = cx.theme;
    let act = |reply| Action::Answer(Ask::Agent, reply);
    let client = &question.about;
    let toggle = |id, title: &str| tick(cx, cx.state.on(id), title, Action::Setting(id, Change::Toggle));
    let mut keys = Vec::new();
    if cx.model.questions.iter().filter(|one| one.ask == Ask::Agent).count() > 1 {
        keys.push(quiet(cx, "Don't Allow All", act(Reply::Never)));
    }
    keys.push(pill(cx, "Don't Allow", act(Reply::No)));
    keys.push(yes(cx, "Allow", act(Reply::Yes)));
    let body = column(
        12,
        [
            controls::top_row(
                10,
                [
                    icon("cursorarrow.rays", 140, Weight::Medium, t.accent),
                    words(&format!("“{client}” wants to use Search"), 135, t.ink).semibold().grow(),
                ],
            )
            .wide(),
            words(&question.detail, 120, t.muted),
            toggle("agent.tabs", "Let it see my open tabs"),
            toggle("agent.always", &format!("Always allow {client}")),
            flow(Align::End, 8, keys).wide(),
        ],
    );
    raised(cx, body.pad(16).width(420), 16, LIFT)
}

/// The box the code from the other device is typed in.
pub fn code_field(cx: Cx) -> View {
    let t = cx.theme;
    let digits: Vec<char> = cx.state.typed(Field::PairingCode).chars().filter(char::is_ascii_digit).take(6).collect();
    let all = (0..6).map(|at| {
        let digit = digits.get(at).copied();
        let mut said = String::new();
        said.push(digit.unwrap_or('0'));
        text(&said, 240, if digit.is_some() { t.ink } else { t.faint }).mono().margin(
            0,
            0,
            0,
            if at == 3 { 12 } else { 0 },
        )
    });
    let inside = row(0, [spacer(), row(2, all), spacer()]).pad_y(7).wide().fill(t.wash).round(8);
    inside.does(Action::Field(Field::PairingCode, crate::action::Edit::Focus)).cursor(crate::view::Cursor::Text)
}

fn pairing(cx: Cx, question: &Question) -> View {
    let t = cx.theme;
    let act = |reply| Action::Answer(Ask::ApplePairing, reply);
    let head = controls::top_row(
        8,
        [
            icon("key.icloud", 100, Weight::Medium, t.ink).boxed().size(22, 22).fill(t.wash).round(6),
            column(
                1,
                [
                    text("Enter the code your Mac shows", 125, t.ink),
                    words("Six digits, from the Passwords window. Once per launch of Search.", 105, t.muted).lines(2),
                ],
            )
            .grow(),
        ],
    );
    let keys = row(8, [spacer(), pill(cx, "Cancel", act(Reply::No))]);
    let mut parts = alloc::vec![head.wide(), code_field(cx).margin(0, 0, 0, 30), keys.wide()];
    if !question.detail.is_empty() {
        parts.insert(1, small(cx, &question.detail));
    }
    raised(cx, column(10, parts).pad(10).width(320), 10, shadow(140, 22, 8))
}

/// A question that stops everything until it is answered.
pub fn dialog(cx: Cx, question: &Question) -> View {
    let t = cx.theme;
    let act = |reply| Action::Answer(question.ask, reply);
    let ok = question.choices.first().map_or("OK", String::as_str);
    let harsh = matches!(ok, "Delete" | "Remove" | "Clear" | "Close All");
    let button = |title: &str, ink: Rgba, ground: Rgba, act: Action| {
        text(title, 130, ink).medium().centred().pad_x(14).pad_y(7).min_width(76).fill(ground).capsule().does(act)
    };
    let mut keys = alloc::vec![
        spacer(),
        button(question.choices.get(1).map_or("Cancel", String::as_str), t.ink, t.wash, act(Reply::No))
    ];
    keys.push(button(ok, t.ground, if harsh { t.danger } else { t.ink }, act(Reply::Yes)));
    let mut parts = alloc::vec![words(&question.text, 140, t.ink).semibold()];
    if !question.detail.is_empty() {
        parts.push(words(&question.detail, 125, t.muted));
    }
    if question.ask == Ask::Join || question.about == "name" {
        parts.push(field(cx, Field::ProfileName, "Name").wide());
    }
    parts.push(row(8, keys).wide().margin(6, 0, 0, 0));
    raised(cx, column(10, parts).pad(20).width(380), 16, shadow(200, 34, 14))
}

/// Shown under the browser's own corner after an update.
pub fn store_offer(cx: Cx, busy: bool) -> View {
    let t = cx.theme;
    let mut parts = alloc::vec![
        icon("puzzlepiece.extension", 110, Weight::Medium, t.muted),
        text(if busy { "Adding…" } else { "Add this extension to Search" }, 125, t.ink)
    ];
    parts.push(if busy {
        controls::ring(11, None, t.muted)
    } else {
        yes(cx, "Add", Action::Answer(Ask::Store, Reply::Yes))
    });
    row(12, parts).pad_left(16).pad_right(10).pad_y(9).fill(t.ground).border(t.hairline).capsule().shadow(LIFT)
}

/// The list under a sign-in box: passkeys, accounts, codes, contacts and cards.
pub fn accounts(cx: Cx, width: i32, footer: &str) -> View {
    let t = cx.theme;
    let rows = cx.model.list(List::Accounts).iter().enumerate().map(|(at, entry)| {
        let lit = at == cx.state.offer;
        let act = Action::Entry(List::Accounts, entry.id, crate::action::EntryDo::Open);
        account_row(cx, entry, lit).does(act)
    });
    let foot = row(6, [icon("key", 90, Weight::Medium, t.faint), text(footer, 105, t.faint).grow()])
        .pad_x(12)
        .pad_y(7)
        .wide()
        .fill(t.wash.at(500));
    let list = crate::view::scroll("accounts", column(0, rows).wide()).wide().max_height(300);
    raised(cx, column(0, [list, foot]).width(width.clamp(240, 360)), 10, shadow(140, 22, 8))
}

fn account_row(cx: Cx, entry: &Entry, lit: bool) -> View {
    let t = cx.theme;
    let picture = |view: View| view.boxed().size(22, 22).fill(t.wash).round(6);
    let symbol = |name| picture(icon(name, 100, Weight::Medium, t.ink));
    let glyph = match entry.heading.as_str() {
        "passkey" => symbol("person.badge.key"),
        "code" => symbol("number"),
        "generate" => symbol("key.fill"),
        "connect" => symbol("key.icloud"),
        "contact" => symbol("person.crop.circle"),
        "card" => symbol("creditcard"),
        "app" => symbol("key"),
        _ => picture(text(&super::peek::letter(&entry.title), 110, t.ink).medium()),
    };
    let name = if entry.title.is_empty() { "No name" } else { &entry.title };
    let line = row(10, [glyph, column(1, [text(name, 125, t.ink), text(&entry.detail, 105, t.muted)]).grow()])
        .pad_x(10)
        .pad_y(7)
        .wide();
    if lit { line.fill(t.hover) } else { line.hover_fill(t.hover) }
}

/// A bubble beside a password box to show what is typed there.
pub fn typed_password(cx: Cx) -> View {
    raised(cx, secret(cx, Field::Password, "Password").width(240).pad(4), 11, shadow(120, 12, 4))
}

/// Every extension or page that records the screen now.
pub fn recording(cx: Cx) -> Option<View> {
    let t = cx.theme;
    let all = cx.model.list(List::Recordings);
    let rows = all.iter().map(|entry| {
        let act = |what| Action::Entry(List::Recordings, entry.id, what);
        let said = spans([
            (&entry.title, Font::new(125).weight(Weight::Semibold), t.ink),
            (" ", Font::new(125), t.ink),
            (&entry.detail, Font::new(125), t.ink),
        ])
        .lines(1);
        let stop = text("Stop", 120, t.ground)
            .medium()
            .centred()
            .pad_x(11)
            .height(22)
            .fill(t.ink)
            .capsule()
            .does(act(crate::action::EntryDo::Stop));
        let away = icon("xmark", 100, Weight::Semibold, t.ink_at(600))
            .boxed()
            .size(22, 22)
            .does(act(crate::action::EntryDo::Remove));
        row(8, [empty().size(7, 7).fill(t.danger).capsule(), said, empty().width(4), stop, away])
    });
    (!all.is_empty())
        .then(|| column(4, rows).pad_left(14).pad_right(7).pad_y(7).fill(t.ground).border(t.hairline).round(18).solid())
}

/// The black pill that says which key ends something.
fn key_hint(before: &str, after: &str) -> View {
    let white = Rgba::WHITE;
    let key = text("Esc", 120, white).semibold().centred().pad_x(6).height(20).border(white.at(600)).round(5);
    row(6, [text(before, 140, white).medium(), key, text(after, 140, white).medium()])
        .pad_x(18)
        .height(36)
        .fill(Rgba::BLACK.at(720))
        .capsule()
}

pub fn pointer_hint() -> View {
    key_hint("Press", "to show your pointer")
}

pub fn full_screen_hint() -> View {
    key_hint("Press", "again to exit full screen")
}

/// Where a link leads, in the corner while the pointer is on it.
pub fn link_bubble(cx: Cx, address: &str) -> View {
    let t = cx.theme;
    let (scheme, rest) = address.split_once("://").map_or(("", address), |(scheme, rest)| (scheme, rest));
    let (host, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let warn = if scheme == "http" { "Not secure  " } else { "" };
    let said = spans([
        (warn, Font::new(120), t.unsafe_),
        (host.trim_start_matches("www."), Font::new(120), t.ink),
        (path, Font::new(120), t.muted),
    ])
    .lines(1);
    said.pad_x(11)
        .pad_y(5)
        .height(26)
        .max_width(560)
        .fill(t.ground)
        .border(t.hairline)
        .capsule()
        .shadow(shadow(80, 12, 3))
}

/// The news of a page left behind, or anything else said in passing.
pub fn toasts(cx: Cx) -> Option<View> {
    (!cx.model.toast.is_empty()).then(|| controls::toast(cx, &cx.model.toast))
}

/// Everything asked now, one over the other at the foot of the page.
pub fn standing(cx: Cx) -> View {
    let mut parts: Vec<View> = Vec::new();
    parts.extend(toasts(cx));
    let here = |ask| {
        !matches!(
            ask,
            Ask::Dialog | Ask::Quit | Ask::Extension | Ask::Join | Ask::OpenApp | Ask::HomePage | Ask::IPhone
        )
    };
    parts.extend(cx.model.questions.iter().filter(|one| here(one.ask)).take(3).map(|one| question(cx, one)));
    controls::centred_column(8, parts)
}

/// What a page that didn't load says.
pub fn trouble(cx: Cx, tab: &Tab, trouble: Trouble, width: i32) -> View {
    let t = cx.theme;
    let site = tab.site.as_str();
    let local = site.starts_with("localhost") || site.starts_with("127.") || site.ends_with(".local");
    let (lead, tail, before, after) = match trouble {
        Trouble::Refused if local => (
            "The site refused",
            "the connection.",
            "Nothing answered at ",
            ". If it's your own server, make sure it's running, then try again.",
        ),
        Trouble::Refused => (
            "The site refused",
            "the connection.",
            "The server at ",
            " refused the connection. It may be down or not accepting requests right now.",
        ),
        Trouble::Offline => (
            "No",
            "connection.",
            "Your Mac isn't connected to the internet. Check your Wi-Fi or network connection, then try again.",
            "",
        ),
        Trouble::Timeout => (
            "The site took",
            "too long to answer.",
            "The site at ",
            " didn't answer in time. It may be busy or temporarily unreachable.",
        ),
        Trouble::Insecure => (
            "The connection isn't",
            "secure.",
            "Search couldn't make a secure connection to ",
            ". The site's certificate may be invalid, expired, or not trusted.",
        ),
        Trouble::NotFound => (
            "Couldn't find",
            "this site.",
            "Search couldn't find a site at ",
            ". Check the address for typos, or make sure you're connected to the internet.",
        ),
        Trouble::Retrying => (
            "Couldn't find",
            "this site.",
            "Search couldn't find a site at ",
            ". It's trying again on its own, and this page will load as soon as the site answers.",
        ),
        Trouble::Crashed => (
            "This page kept",
            "crashing.",
            "The page stopped more than once while loading. Try again; if it keeps happening, the site may be having trouble.",
            "",
        ),
        Trouble::Memory => (
            "This page kept",
            "running out of memory.",
            "The page ran out of memory more than once. Closing a few other tabs may help, then try again.",
            "",
        ),
        Trouble::Captive => (
            "This Wi-Fi needs you",
            "to sign in first.",
            "Join this Wi-Fi network's sign-in page to get online, then try loading the page again.",
            "",
        ),
        Trouble::Document => (
            "Opening the document",
            "was cancelled.",
            "The document closed before it finished opening. Try opening it again.",
            "",
        ),
        Trouble::Other => (
            "The page didn't",
            "load.",
            "Something went wrong while loading this page. Try again, or check the address.",
            "",
        ),
    };
    let size = if width < 420 {
        210
    } else if width < 640 {
        280
    } else {
        340
    };
    let big = Font::new(size).weight(Weight::Medium);
    let base = Font::new(145);
    let code = Font::new(135).weight(Weight::Medium).mono();
    let named = !after.is_empty();
    let detail = spans([
        (before, base, t.muted),
        (
            if !named {
                ""
            } else if site.is_empty() {
                "this address"
            } else {
                site
            },
            code,
            t.ink,
        ),
        (after, base, t.muted),
    ]);
    let mut keys = alloc::vec![controls::big(
        cx,
        Some("arrow.clockwise"),
        "Try again",
        true,
        Action::Tab(tab.id, crate::action::TabDo::TryAgain)
    )];
    if cx.model.can_back {
        keys.push(controls::big(cx, Some("chevron.left"), "Go back", false, Action::Run("tabs.back")));
    }
    if trouble == Trouble::Retrying {
        keys.push(controls::ring(12, None, t.muted));
    }
    let body = column(
        0,
        [
            text("Search", 130, t.muted).medium().margin(0, 0, 18, 0),
            spans([(lead, big, t.muted), (" ", big, t.muted), (tail, big, t.ink)]).margin(0, 0, 14, 0),
            detail.max_width(460).margin(0, 0, 24, 0),
            row(10, keys),
        ],
    );
    stack(Place::CENTRE, [body.max_width(560).pad_x(28)]).wide().tall().fill(t.ground)
}

/// A list of sites with one power each, as the settings show them.
pub fn site_list(cx: Cx, list: List, detail: &str, none: &str) -> View {
    let rows: Vec<View> = cx
        .model
        .list(list)
        .iter()
        .map(|entry| {
            let said = if entry.detail.is_empty() { detail } else { &entry.detail };
            line(
                cx,
                &entry.title,
                said,
                Some(pill(cx, "Remove", Action::Entry(list, entry.id, crate::action::EntryDo::Remove))),
            )
        })
        .collect();
    card(cx, if rows.is_empty() { alloc::vec![nothing(cx, none)] } else { rows })
}

pub fn update_card(cx: Cx) -> View {
    let t = cx.theme;
    let lines = ["A few small improvements and fixes.", "New: addresses like umbrel.local now open."];
    let news = column(4, lines.map(|one| words(one, 130, t.ink_at(850))));
    let keys = row(
        8,
        [
            quiet(cx, "See what changed", Action::Show(Panel::ReleaseNotes)),
            spacer(),
            filled(cx, "Close", Action::Hide(Panel::WhatsNew)),
        ],
    );
    let stop = tick(
        cx,
        !cx.state.on("news.note"),
        "Don't show this after updates",
        Action::Setting("news.note", Change::Toggle),
    );
    controls::plate(
        cx,
        "Search is up to date",
        380,
        Action::Hide(Panel::WhatsNew),
        news,
        Some(column(12, [keys.wide(), stop])),
    )
}

/// How many permissions a site holds, with each of them under it.
pub fn permissions(cx: Cx) -> View {
    let t = cx.theme;
    let sites = cx.model.list(List::Blocked);
    let rows = super::sidebar::outline(sites).map(|entry| {
        let act = |what| Action::Entry(List::Blocked, entry.id, what);
        if entry.folder {
            let arrow = icon(if entry.open { "chevron.down" } else { "chevron.right" }, 90, Weight::Semibold, t.muted)
                .width(10);
            let said = text(&count(usize::from(entry.count), "permission", "permissions"), 115, t.muted);
            return row(10, [arrow, mark(cx, &entry.mark, 16, false), text(&entry.title, 130, t.ink).grow(), said])
                .pad_x(14)
                .pad_y(10)
                .wide()
                .hover_fill(t.hover)
                .does(act(crate::action::EntryDo::Fold));
        }
        let said = column(2, [text(&entry.title, 125, t.ink), text(&entry.detail, 115, t.muted)]).grow();
        row(10, [said, pill(cx, "Reset", act(crate::action::EntryDo::Remove))])
            .pad_right(14)
            .pad_left(40)
            .pad_y(8)
            .wide()
    });
    let rows: Vec<View> = rows.collect();
    column(
        10,
        [
            small(cx, "Reset asks again next time. Devices already in use keep running."),
            controls::hunt(cx, Field::PausedSite, "Find a site"),
            card(cx, if rows.is_empty() { alloc::vec![nothing(cx, "No matching sites")] } else { rows }),
        ],
    )
    .wide()
}
