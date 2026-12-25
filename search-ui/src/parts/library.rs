//! History, downloads, bookmarks, the archive, what is hidden, and the passwords.
use alloc::format;
use alloc::vec::Vec;

use super::controls::{
    caption, card, count, door, field, filled, hairline, hunt, line, mark, nothing, page, pill, pill_in, plate, quick,
    quick_icon, quick_in, raised, secret, small, spread, switch, typed,
};
use super::{Cx, sidebar};
use crate::action::{Action, Change, Choosing, Drag, Edit, EntryDo, Field, List, Menu, PageDo, Panel, WelcomeDo};
use crate::canvas::Weight;
use crate::geom::Rgba;
use crate::model::{Download, Entry, Fetch, Login};
use crate::motion::Key;
use crate::theme::shadow;
use crate::view::{Align, Cursor, View, column, empty, flow, icon, row, scroll, spacer, text, words};

pub fn matches(entry: &Entry, query: &str) -> bool {
    has(&[&entry.title, &entry.detail], query)
}

fn has(said: &[&str], query: &str) -> bool {
    query.split_whitespace().take(16).all(|word| {
        let word = word.to_lowercase();
        said.iter().any(|text| text.to_lowercase().contains(&word))
    })
}

fn remove(cx: Cx, act: Action) -> View {
    quick_in(cx, "Remove", cx.theme.danger.at(750), act)
}

/// A row of a list: its picture, two lines and what the pointer brings out.
fn entry_row(cx: Cx, entry: &Entry, open: Action, tools: Vec<View>) -> View {
    let t = cx.theme;
    let mut said = alloc::vec![text(&entry.title, 130, t.ink)];
    if !entry.detail.is_empty() {
        said.push(text(&entry.detail, 115, t.muted));
    }
    let mut parts = alloc::vec![mark(cx, &entry.mark, 16, false), column(2, said).grow()];
    if !entry.note.is_empty() {
        parts.push(text(&entry.note, 115, t.muted).off_hover());
    }
    parts.push(row(6, tools).on_hover());
    row(12, parts).pad_x(14).pad_y(9).wide().hovers().hover_fill(t.hover).does(open)
}

/// The rows of a list in cards, one for each day or section.
fn sections(cx: Cx, entries: &[&Entry], row_of: impl Fn(&Entry) -> View) -> View {
    let mut parts: Vec<View> = Vec::new();
    let mut rows: Vec<View> = Vec::new();
    for entry in entries {
        if !entry.heading.is_empty() {
            if !rows.is_empty() {
                parts.push(card(cx, core::mem::take(&mut rows)));
            }
            parts.push(caption(cx, &entry.heading).margin(if parts.is_empty() { 0 } else { 8 }, 0, 0, 2));
        }
        rows.push(row_of(entry));
    }
    if !rows.is_empty() {
        parts.push(card(cx, rows));
    }
    column(8, parts).wide()
}

pub fn history_body(cx: Cx) -> View {
    let t = cx.theme;
    let query = cx.state.typed(Field::History);
    let shown: Vec<&Entry> = cx.model.list(List::History).iter().filter(|entry| matches(entry, query)).collect();
    let picking = cx.state.unfolded.contains("history.pick");
    let list = if shown.is_empty() {
        card(cx, [nothing(cx, if query.is_empty() { "Nothing yet." } else { "Nothing matches." })])
    } else {
        sections(cx, &shown, |entry| {
            let act = |what| Action::Entry(List::History, entry.id, what);
            if picking {
                let on = cx.state.ticked.contains(&(List::History, entry.id));
                let ring = icon(
                    if on { "checkmark.circle.fill" } else { "circle" },
                    140,
                    Weight::Regular,
                    if on { t.ink } else { t.faint },
                );
                let said = column(2, [text(&entry.title, 130, t.ink), text(&entry.detail, 115, t.muted)]).grow();
                return row(12, [ring, said]).pad_x(14).pad_y(9).wide().hover_fill(t.hover).does(act(EntryDo::Show));
            }
            entry_row(cx, entry, act(EntryDo::Open), alloc::vec![remove(cx, act(EntryDo::Remove))])
        })
    };
    column(14, [hunt(cx, Field::History, "Search everywhere you have been"), list]).wide()
}

fn history_foot(cx: Cx) -> View {
    let t = cx.theme;
    let all = cx.model.list(List::History).len();
    if cx.state.unfolded.contains("history.pick") {
        let picked = cx.state.ticked.iter().filter(|(list, _)| *list == List::History).count();
        return row(
            8,
            [
                text(&format!("{picked} selected"), 120, t.muted),
                spacer(),
                pill(cx, "Select All", Action::Page(List::History, PageDo::ShowAll)),
                pill_in(cx, "Remove", t.danger, Action::Page(List::History, PageDo::Clear)),
                pill(cx, "Cancel", Action::Unfold("history.pick")),
            ],
        );
    }
    row(
        8,
        [
            text(&count(all, "page", "pages"), 120, t.muted),
            spacer(),
            pill(cx, "Select", Action::Unfold("history.pick")),
            pill(cx, "Export…", Action::Page(List::History, PageDo::Export)),
            pill(cx, "Clear…", Action::Unfold("history.clear")),
        ],
    )
}

/// The spans of time that can be cleared.
pub const SPANS: [&str; 8] = [
    "Last hour",
    "Today",
    "Today and yesterday",
    "Last 24 hours",
    "Last 7 days",
    "Last 30 days",
    "Everything",
    "Since…",
];

/// What the pages of the settings and of the history clear.
pub fn clearing(cx: Cx) -> View {
    let span = cx.state.pick("history.span");
    let name = SPANS.get(usize::from(span)).copied().unwrap_or("Last hour");
    let next = Action::Setting("history.span", Change::Pick((span + 1) % 8));
    card(
        cx,
        [
            line(
                cx,
                "History",
                "Pages visited, and their earlier visits",
                Some(row(
                    8,
                    [
                        super::controls::chooser(cx, name, next),
                        pill(cx, "Clear", Action::Page(List::History, PageDo::Span(span))),
                    ],
                )),
            ),
            line(
                cx,
                "Cookies and sign-ins",
                "Signs you out of every site",
                Some(pill(cx, "Sign out of everything", Action::Run("history.clearData"))),
            ),
            line(
                cx,
                "Cache",
                "Only what was fetched to draw pages",
                Some(pill(cx, "Clear", Action::Run("history.clearCache"))),
            ),
        ],
    )
}

pub fn history(cx: Cx) -> View {
    let mut parts = alloc::vec![history_body(cx)];
    if cx.state.unfolded.contains("history.clear") {
        parts.insert(0, clearing(cx));
    }
    let body = scroll("history", column(14, parts).wide()).wide().max_height(440);
    plate(cx, "History", 600, Action::Hide(Panel::History), body, Some(history_foot(cx)))
}

fn download_row(cx: Cx, one: &Download) -> View {
    let t = cx.theme;
    let act = |what| Action::Entry(List::Downloads, one.id, what);
    let name = match one.state {
        Fetch::Done if one.missing => "doc.badge.ellipsis",
        Fetch::Done => "doc",
        Fetch::Failed => "exclamationmark.circle",
        Fetch::Paused | Fetch::Pausing => "pause.circle",
        Fetch::Downloading | Fetch::Resuming => "arrow.down.circle",
    };
    let ink = if one.state == Fetch::Failed { t.danger } else { t.muted };
    let mut said = alloc::vec![text(&one.name, 130, if one.missing { t.muted } else { t.ink })];
    let status = |state: &str| {
        [state, one.detail.as_str(), one.speed.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<&str>>()
            .join(" · ")
    };
    said.push(match one.state {
        Fetch::Failed => {
            words(if one.error.is_empty() { "The download failed." } else { &one.error }, 115, t.danger).lines(2)
        }
        Fetch::Paused | Fetch::Pausing => text(&status("Paused"), 115, t.muted),
        Fetch::Resuming => text(&status("Resuming…"), 115, t.muted),
        _ => text(&status(""), 115, t.muted),
    });
    let mut parts = alloc::vec![icon(name, 130, Weight::Regular, ink).width(16), column(2, said).grow()];
    if let (Some(done), Fetch::Downloading | Fetch::Paused) = (one.done, one.state) {
        let done = empty()
            .size(68 * i32::from(done.min(100)) / 100, 3)
            .fill(t.ink)
            .capsule()
            .key(Key::of("fetched", u64::from(one.id.0)));
        parts.push(crate::view::stack(crate::view::Place::LEFT, [empty().size(68, 3).fill(t.wash).capsule(), done]));
    }
    let tools = match one.state {
        Fetch::Downloading | Fetch::Pausing => {
            alloc::vec![quick(cx, "Pause", act(EntryDo::Pause)), quick(cx, "Cancel", act(EntryDo::Stop))]
        }
        Fetch::Paused => {
            alloc::vec![quick(cx, "Resume", act(EntryDo::Resume)), quick(cx, "Cancel", act(EntryDo::Stop))]
        }
        Fetch::Resuming => alloc::vec![quick(cx, "Cancel", act(EntryDo::Stop))],
        Fetch::Failed => {
            alloc::vec![quick(cx, "Retry", act(EntryDo::Retry)), quick(cx, "Remove", act(EntryDo::Remove))]
        }
        Fetch::Done => {
            let mut tools = Vec::new();
            if !one.missing {
                tools.push(quick_icon(cx, "folder", "Show in Folder", t.ink, act(EntryDo::Reveal)));
            }
            tools.push(quick_icon(cx, "xmark", "Remove", t.danger, act(EntryDo::Remove)));
            tools
        }
    };
    let tools = row(6, tools);
    parts.push(if one.state == Fetch::Done { tools.on_hover() } else { tools });
    row(12, parts).pad_x(14).pad_y(9).wide().hovers().hover_fill(t.hover).does(act(EntryDo::Open))
}

pub fn downloads_body(cx: Cx) -> View {
    let all = &cx.model.downloads;
    if all.is_empty() {
        return card(cx, [nothing(cx, "Nothing downloaded yet.")]);
    }
    let mut parts = Vec::new();
    for (title, done) in [("Current downloads", false), ("Completed", true)] {
        let rows: Vec<View> =
            all.iter().filter(|one| (one.state == Fetch::Done) == done).map(|one| download_row(cx, one)).collect();
        if !rows.is_empty() {
            parts.push(column(8, [caption(cx, title), card(cx, rows)]).wide());
        }
    }
    column(16, parts).wide()
}

pub fn downloads(cx: Cx) -> View {
    let t = cx.theme;
    let said = if cx.model.downloads.is_empty() {
        "Files land in Downloads"
    } else {
        "Clearing the list leaves the files where they are"
    };
    let foot =
        row(8, [text(said, 120, t.muted).grow(), pill(cx, "Clear list", Action::Page(List::Downloads, PageDo::Clear))]);
    let body = scroll("downloads", downloads_body(cx)).wide().max_height(440);
    plate(cx, "Downloads", 600, Action::Hide(Panel::Downloads), body, Some(foot))
}

/// The downloads as a side panel.
pub fn downloads_side(cx: Cx) -> View {
    let t = cx.theme;
    let head = row(
        4,
        [
            text("Downloads", 125, t.ink).semibold().grow(),
            door(cx, "folder", false, "Open the Downloads Folder", Action::Page(List::Downloads, PageDo::Folder)),
            door(cx, "xmark", false, "Close", Action::Hide(Panel::SidePanel)),
        ],
    );
    let foot = row(8, [spacer(), pill(cx, "Clear list", Action::Page(List::Downloads, PageDo::Clear))]).pad(12).wide();
    let body = scroll("downloads.side", downloads_body(cx).pad(12)).wide().grow();
    column(0, [head.pad_x(12).pad_y(8).wide(), hairline(cx), body, foot]).wide().tall()
}

pub fn archive_body(cx: Cx) -> View {
    let query = cx.state.typed(Field::Archive);
    let shown: Vec<&Entry> = cx.model.list(List::Archive).iter().filter(|entry| matches(entry, query)).collect();
    let list = if !shown.is_empty() {
        sections(cx, &shown, |entry| {
            let act = |what| Action::Entry(List::Archive, entry.id, what);
            entry_row(cx, entry, act(EntryDo::Restore), alloc::vec![remove(cx, act(EntryDo::Remove))])
        })
    } else if query.is_empty() {
        card(cx, [nothing(cx, "Nothing yet. Tabs Search closes for you land here.")])
    } else {
        card(cx, [nothing(cx, "Nothing matches.")])
    };
    column(14, [hunt(cx, Field::Archive, "Search the tabs Search closed"), list]).wide()
}

pub fn archive(cx: Cx) -> View {
    let t = cx.theme;
    let said = format!("{} · kept for 30 days", count(cx.model.list(List::Archive).len(), "tab", "tabs"));
    let foot =
        row(8, [text(&said, 120, t.muted).grow(), pill(cx, "Clear", Action::Page(List::Archive, PageDo::Clear))]);
    let body = scroll("archive", archive_body(cx)).wide().max_height(440);
    plate(cx, "Archived Tabs", 600, Action::Hide(Panel::Archive), body, Some(foot))
}

fn bookmark_row(cx: Cx, entry: &Entry) -> View {
    let t = cx.theme;
    let act = |what| Action::Entry(List::Bookmarks, entry.id, what);
    if cx.state.ticked.contains(&(List::Bookmarks, entry.id)) {
        let boxed = |of, prompt: &str| {
            typed(cx, of, prompt, 125).pad_x(8).height(26).fill(t.ground).border(t.hairline).round(7).grow()
        };
        let mut parts = alloc::vec![boxed(Field::BookmarkName, "Name")];
        if !entry.folder {
            parts.push(boxed(Field::BookmarkAddress, "https://example.com"));
        }
        parts.push(pill(cx, "Cancel", act(EntryDo::Show)));
        parts.push(filled(cx, "Save", act(EntryDo::Keep)));
        return row(8, parts).pad_x(10).pad_y(5).margin(0, 0, 0, i32::from(entry.depth) * 18).wide();
    }
    let mut parts = Vec::new();
    if entry.folder {
        parts.push(
            icon(if entry.open { "chevron.down" } else { "chevron.right" }, 85, Weight::Semibold, t.muted).width(10),
        );
        parts.push(icon("folder.fill", 110, Weight::Regular, t.muted).width(15));
    } else {
        parts.push(empty().width(10));
        parts.push(mark(cx, &entry.mark, 15, false));
    }
    parts.push(text(&entry.title, 125, t.ink));
    parts.push(text(&entry.detail, 115, t.muted).grow());
    if entry.folder {
        parts.push(text(&format!("{}", entry.count), 115, t.faint).off_hover());
    }
    parts.push(row(6, [pill(cx, "Edit", act(EntryDo::Show)), remove(cx, act(EntryDo::Remove))]).on_hover());
    let line = row(8, parts)
        .pad_x(10)
        .pad_y(6)
        .margin(0, 0, 0, i32::from(entry.depth) * 18)
        .wide()
        .round(8)
        .hovers()
        .hover_fill(t.hover);
    line.does(act(if entry.folder { EntryDo::Fold } else { EntryDo::Open }))
        .menu(Action::Menu(Menu::More(List::Bookmarks, entry.id)))
        .drags(Drag::Bookmark(entry.id), Cursor::Arrow)
}

pub fn bookmarks_body(cx: Cx) -> View {
    let t = cx.theme;
    let (all, query) = (cx.model.list(List::Bookmarks), cx.state.typed(Field::Bookmarks));
    let mut parts = alloc::vec![hunt(cx, Field::Bookmarks, "Search bookmarks")];
    if all.is_empty() {
        parts.push(card(cx, [nothing(cx, "Nothing kept yet. Add this page with ⇧⌘B, or bring yours in below.")]));
    } else if query.is_empty() {
        parts.push(column(1, sidebar::outline(all).map(|entry| bookmark_row(cx, entry))).wide());
    } else {
        let found = all.iter().filter(|entry| !entry.folder && matches(entry, query)).map(|entry| {
            let act = |what| Action::Entry(List::Bookmarks, entry.id, what);
            entry_row(
                cx,
                entry,
                act(EntryDo::Open),
                alloc::vec![quick(cx, "Show in Folder", act(EntryDo::Reveal)), remove(cx, act(EntryDo::Remove))],
            )
        });
        let found: Vec<View> = found.collect();
        parts.push(card(cx, if found.is_empty() { alloc::vec![nothing(cx, "Nothing matches.")] } else { found }));
    }
    let _ = t;
    column(14, parts).wide()
}

pub fn bookmarks(cx: Cx) -> View {
    let t = cx.theme;
    let kept = cx.model.list(List::Bookmarks).iter().filter(|entry| !entry.folder).count();
    let page = |what| Action::Page(List::Bookmarks, what);
    let foot = row(
        8,
        [
            text(&count(kept, "bookmark", "bookmarks"), 120, t.muted),
            spacer(),
            pill(cx, "Bring in…", Action::Show(Panel::Import)),
            pill(cx, "File…", page(PageDo::Import)),
            pill(cx, "New Bookmark…", page(PageDo::Add)),
            pill(cx, "New Folder…", page(PageDo::NewFolder)),
        ],
    );
    let body = scroll("bookmarks", bookmarks_body(cx)).wide().max_height(440);
    plate(cx, "Bookmarks", 600, Action::Hide(Panel::Bookmarks), body, Some(foot))
}

/// The bar of bookmarks under the tabs.
pub fn bookmarks_bar(cx: Cx) -> View {
    let t = cx.theme;
    let bare = cx.state.on("bookmarks.iconsOnly");
    let all = cx.model.list(List::BookmarksBar);
    let mut parts: Vec<View> = all
        .iter()
        .take(12)
        .map(|entry| {
            let glyph = if entry.folder {
                icon("folder", 110, Weight::Regular, t.muted).width(13)
            } else {
                mark(cx, &entry.mark, 13, false)
            };
            let mut inside = alloc::vec![glyph];
            if !bare || entry.folder {
                inside.push(text(&entry.title, 120, t.ink_at(800)));
            }
            let item = row(6, inside).pad_x(7).height(22).max_width(150).round(6).hover_fill(t.hover).tip(&entry.title);
            let act = if entry.folder {
                Action::Menu(Menu::More(List::BookmarksBar, entry.id))
            } else {
                Action::Entry(List::BookmarksBar, entry.id, EntryDo::Open)
            };
            item.does(act)
                .middle(Action::Entry(List::BookmarksBar, entry.id, EntryDo::OpenBehind))
                .menu(Action::Menu(Menu::More(List::BookmarksBar, entry.id)))
        })
        .collect();
    parts.push(spacer());
    if all.len() > 12 {
        parts.push(
            icon("chevron.right.2", 100, Weight::Medium, t.muted)
                .boxed()
                .size(24, 22)
                .hover_fill(t.hover)
                .round(6)
                .tip("More Bookmarks")
                .does(Action::Menu(Menu::BookmarksMore)),
        );
    }
    row(2, parts).pad_x(10).height(30).wide().menu(Action::Menu(Menu::BookmarksMore))
}

/// The bookmarks under their button.
pub fn bookmarks_menu(cx: Cx) -> View {
    let t = cx.theme;
    let all = cx.model.list(List::Bookmarks);
    let rows = sidebar::outline(all).map(|entry| sidebar::bookmark_row(cx, entry));
    let rows: Vec<View> = rows.collect();
    let list = if rows.is_empty() {
        text("No bookmarks yet", 125, t.muted).pad(14)
    } else {
        scroll("bookmarks.menu", column(0, rows).wide().pad(6)).wide().max_height(360)
    };
    let foot = |name: Option<&'static str>, title: &str, act| {
        let glyph = name.map_or_else(empty, |name| icon(name, 110, Weight::Regular, t.muted)).boxed().width(14);
        row(8, [glyph, text(title, 125, t.ink).grow()]).pad_x(10).pad_y(6).wide().round(8).hover_fill(t.wash).does(act)
    };
    let kept = cx.model.bookmarked;
    let add = foot(
        Some(if kept { "bookmark.fill" } else { "bookmark" }),
        if kept { "Edit This Bookmark…" } else { "Add This Page" },
        Action::Run("bookmarks.add"),
    );
    let foot = column(1, [add, foot(None, "Manage Bookmarks…", Action::Show(Panel::Bookmarks))]).wide().pad(6);
    raised(cx, column(0, [list, hairline(cx), foot]).width(280), 12, shadow(140, 18, 6))
}

/// Shown when a page has just been kept.
pub fn bookmark_card(cx: Cx, folder: &str) -> View {
    let t = cx.theme;
    let labelled = |name: &str, inside: View| row(10, [text(name, 120, t.muted).width(48), inside.grow()]).wide();
    let folder = super::controls::chooser(
        cx,
        if folder.is_empty() { "Top Level" } else { folder },
        Action::Page(List::Bookmarks, PageDo::NewFolder),
    );
    let keys = row(
        8,
        [
            remove(cx, Action::Entry(List::Bookmarks, crate::action::EntryId(0), EntryDo::Remove)),
            spacer(),
            filled(cx, "Done", Action::Hide(Panel::BookmarkEditor)),
        ],
    );
    let body = column(
        12,
        [
            text("Bookmarked", 130, t.ink).semibold(),
            labelled("Name", field(cx, Field::BookmarkName, "Name")),
            labelled("Folder", folder),
            keys.wide(),
        ],
    );
    raised(cx, body.pad(14).width(280), 12, shadow(140, 18, 6))
}

/// What was hidden on the page in front.
pub fn hidden(cx: Cx) -> View {
    let all = cx.model.list(List::Hidden);
    let host = cx.model.active().map_or("This page", |tab| tab.site.as_str());
    let list = if all.is_empty() {
        card(cx, [nothing(cx, "Nothing is hidden here.")])
    } else {
        let rows = all.iter().map(|entry| {
            let act = |what| Action::Entry(List::Hidden, entry.id, what);
            let said =
                column(2, [text(&entry.title, 130, cx.theme.ink), text(&entry.detail, 115, cx.theme.muted)]).grow();
            row(12, [said, quick(cx, "Restore", act(EntryDo::Restore)).on_hover()])
                .pad_x(14)
                .pad_y(9)
                .wide()
                .hovers()
                .hover_fill(cx.theme.hover)
                .does(act(EntryDo::Show))
        });
        column(8, [caption(cx, "Hidden on this site — rest on a line to see it"), card(cx, rows)]).wide()
    };
    let mut foot = alloc::vec![filled(cx, "Hide something…", Action::Run("view.hide")), spacer()];
    if !all.is_empty() {
        foot.push(pill(cx, "Restore all", Action::Page(List::Hidden, PageDo::RestoreAll)));
    }
    plate(cx, host, 380, Action::Hide(Panel::Hidden), scroll("hidden", list).wide().max_height(320), Some(row(8, foot)))
}

fn login_row(cx: Cx, login: &Login) -> View {
    let t = cx.theme;
    let act = |what| Action::Entry(List::Passwords, login.id, what);
    let user = if login.user.is_empty() { "No username" } else { &login.user };
    let mut said = alloc::vec![text(user, 130, t.ink)];
    if !login.note.is_empty() {
        said.push(text(&login.note, 115, t.muted));
    }
    let key = match &login.secret {
        Some(secret) => text(secret, 125, t.ink).mono(),
        None => text("••••••••••", 125, t.muted).mono(),
    };
    let tools = row(
        6,
        [
            quick(cx, if login.secret.is_some() { "Hide" } else { "Show" }, act(EntryDo::Show)),
            quick(cx, "Copy", act(EntryDo::Copy)),
            remove(cx, act(EntryDo::Remove)),
        ],
    );
    row(12, [empty().width(16), column(2, said).grow(), key, tools.on_hover()])
        .pad_x(14)
        .pad_y(8)
        .wide()
        .hovers()
        .hover_fill(t.hover)
}

pub fn passwords_body(cx: Cx) -> View {
    let t = cx.theme;
    let query = cx.state.typed(Field::Passwords);
    let adding = cx.state.unfolded.contains("passwords.add");
    let add = if adding {
        pill(cx, "Cancel", Action::Unfold("passwords.add"))
    } else {
        filled(cx, "Add", Action::Unfold("passwords.add"))
    };
    let mut parts = alloc::vec![row(8, [hunt(cx, Field::Passwords, "Search sites and accounts").grow(), add]).wide()];
    if adding {
        let keep = row(8, [spacer(), filled(cx, "Save", Action::Page(List::Passwords, PageDo::Add))]).wide();
        let fields = [
            field(cx, Field::RouteSite, "Site").wide(),
            field(cx, Field::UserName, "Username").wide(),
            secret(cx, Field::Password, "Password").wide(),
            keep,
        ];
        parts.push(card(cx, [column(8, fields).pad(14)]));
    }
    let shown = cx.model.logins.iter().filter(|login| has(&[&login.site, &login.user], query));
    let mut groups: Vec<(&str, Vec<&Login>)> = Vec::new();
    for login in shown {
        match groups.iter_mut().find(|(site, _)| *site == login.site) {
            Some((_, logins)) => logins.push(login),
            None => groups.push((&login.site, alloc::vec![login])),
        }
    }
    if groups.is_empty() {
        let said = if query.is_empty() {
            "Nothing kept yet. Sign in somewhere and say yes, or bring yours in below."
        } else {
            "Nothing matches."
        };
        parts.push(card(cx, [nothing(cx, said)]));
    } else {
        let rows = groups.iter().map(|(site, logins)| {
            let mut head = Vec::new();
            head.extend(logins.first().map(|login| mark(cx, &login.mark, 16, false)));
            head.push(text(site, 130, t.ink).medium().grow());
            if logins.len() > 1 {
                head.push(text(&format!("{} accounts", logins.len()), 115, t.muted));
            }
            let mut lines = alloc::vec![row(12, head).pad_x(14).pad_top(10).pad_bottom(4).wide()];
            lines.extend(logins.iter().map(|login| login_row(cx, login)));
            column(0, lines).pad_bottom(4)
        });
        parts.push(card(cx, rows));
    }
    column(14, parts).wide()
}

pub fn passwords(cx: Cx) -> View {
    let t = cx.theme;
    let all = cx.model.logins.len();
    let page = |what| Action::Page(List::Passwords, what);
    let keys = row(
        8,
        [
            text(&count(all, "password", "passwords"), 120, t.muted),
            spacer(),
            pill(cx, "Bring in…", Action::Show(Panel::Import)),
            pill(cx, "File…", page(PageDo::Import)),
            pill_in(cx, "Remove All…", t.danger, page(PageDo::Clear)),
        ],
    );
    let note = "macOS asks once for that browser's keychain key. Nothing is changed there; everything lands in your own keychain, under Search.";
    let foot = column(10, [keys.wide(), small(cx, note)]);
    let body = scroll("passwords", passwords_body(cx)).wide().max_height(400);
    plate(cx, "Passwords", 620, Action::Hide(Panel::Passwords), body, Some(foot))
}

/// What can come over from another browser.
pub const PARTS: [(&str, &str); 6] = [
    ("Passwords", "macOS asks once for that browser's keychain key"),
    ("Bookmarks", "In a folder of its name, or at the top if you have none yet"),
    ("History", "The last few thousand places"),
    ("Open tabs & tab groups", "Asleep at the end of this space, pinned tabs as pins"),
    ("Spaces and pinned tabs", "Each a space here, the favourites as pins"),
    ("Extensions", "Installed fresh from the Chrome Web Store, you say yes to each one"),
];

pub fn import(cx: Cx) -> View {
    let t = cx.theme;
    let chosen = usize::from(cx.state.choice(Choosing::ImportSource));
    let sources = cx.model.list(List::Sources);
    let mut parts = alloc::vec![small(cx, "Nothing in the other browser changes. Passwords go into your keychain.")];
    if sources.is_empty() {
        parts.push(card(cx, [nothing(cx, "No other browser found on this Mac.")]));
    } else {
        let rows = sources.iter().enumerate().map(|(at, source)| {
            let on = at == chosen;
            let dot =
                empty().size(14, 14).capsule().border_of(if on { t.ink } else { t.faint }, if on { 4 } else { 1 });
            let mut said = alloc::vec![text(&source.title, 130, t.ink), words(&source.detail, 115, t.muted)];
            if !source.note.is_empty() {
                said.push(text(&source.note, 110, t.faint));
            }
            let pick = Action::Choose(Choosing::ImportSource, u16::try_from(at).unwrap_or(0));
            row(12, [dot, column(2, said).grow()]).pad_x(14).pad_y(9).wide().hover_fill(t.hover).does(pick)
        });
        parts.push(column(8, [caption(cx, "On this Mac"), card(cx, rows)]).wide());
        let ticks = cx.state.value("import.parts").ticks;
        let options = (0u8..).zip(PARTS).map(|(at, (title, detail))| {
            let on = ticks & (1 << at) != 0;
            line(cx, title, detail, Some(switch(cx, on, Action::Setting("import.parts", Change::Tick(at)))))
        });
        parts.push(card(cx, options));
    }
    parts.push(card(
        cx,
        [line(
            cx,
            "Search settings",
            "Save appearance, tabs, privacy and ad blocking choices to a file",
            Some(pill(cx, "Export Settings…", Action::Run("app.exportSettings"))),
        )],
    ));
    let foot = flow(
        Align::End,
        8,
        [
            pill(cx, "File…", Action::Page(List::Sources, PageDo::Import)),
            pill(cx, "Replace Bookmarks…", Action::Page(List::Bookmarks, PageDo::Import)),
            filled(cx, "Bring them in", Action::Welcome(WelcomeDo::Bring)).dim_unless(!sources.is_empty(), 500),
        ],
    );
    let body = scroll("import", column(14, parts).wide()).wide().max_height(440);
    plate(cx, "Bring things over", 580, Action::Hide(Panel::Import), body, Some(foot))
}

/// The same lists as whole pages in a tab.
pub fn as_page(cx: Cx, panel: Panel) -> Option<View> {
    let (title, width, body, foot) = match panel {
        Panel::History => ("History", 600, history_body(cx), Some(history_foot(cx))),
        Panel::Downloads => ("Downloads", 600, downloads_body(cx), None),
        Panel::Bookmarks => ("Bookmarks", 600, bookmarks_body(cx), None),
        Panel::Archive => ("Archived Tabs", 600, archive_body(cx), None),
        Panel::Passwords => ("Passwords", 620, passwords_body(cx), None),
        _ => return None,
    };
    Some(scroll("page", page(cx, title, width, body, foot)).wide().tall())
}

/// The state of something that was brought over.
pub fn brought(cx: Cx, fine: bool, said: &str) -> View {
    let ink: Rgba = if fine { cx.theme.muted } else { cx.theme.unsafe_ };
    let name = if fine { "checkmark" } else { "exclamationmark.circle" };
    spread(row(8, [icon(name, 110, Weight::Medium, ink).width(14), words(said, 125, cx.theme.ink)]), empty())
}

pub fn submit(field: Field) -> Action {
    Action::Field(field, Edit::Submit)
}
