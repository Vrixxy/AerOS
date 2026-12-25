//! The Trash. Every drive has its own (what is deleted from a USB stick
//! stays on it), the Trash window shows them together. A hidden `.origins`
//! file in each remembers where its items were.

use super::*;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Rows that fit in the window without scrolling.
const ROWS: i32 = 6;
const ORIGINS: &str = ".origins";
const ORIGINS_BYTES: usize = 64 * 1024;
/// How long "Empty all" waits for the second click.
const SURE_NS: u64 = 5_000_000_000;

/// Whether the Trash holds anything (0 = not looked yet, 1 = empty, 2 = full),
/// for the dock icon.
static HOLDS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// The Trash of the drive AerOS's own files are on.
fn main_folder() -> &'static str {
    if crate::datafs::route("/home").is_some() {
        "/home/Trash"
    } else {
        "/data/.trash"
    }
}

/// Whether `path` is the Trash in the user's own files.
pub(super) fn is_trash(path: &str) -> bool {
    path == main_folder()
}

/// The Trash something at `path` belongs in, and where its items go back to
/// when the folder they came from is gone.
fn folder_for(path: &str) -> (String, String) {
    let drive = path
        .strip_prefix("/media/")
        .and_then(|rest| rest.split('/').next())
        .filter(|name| !name.is_empty());
    match drive {
        Some(name) => (
            alloc::format!("/media/{name}/.trash"),
            alloc::format!("/media/{name}"),
        ),
        None => (String::from(main_folder()), String::from(home_directory())),
    }
}

/// Every Trash there is now: the main one first, then the plugged-in drives'.
fn folders() -> Vec<String> {
    let (drives, _) = list_directory("/media", usize::from(u8::MAX) - 1);
    core::iter::once(String::from(main_folder()))
        .chain(
            drives
                .iter()
                .map(|drive| alloc::format!("/media/{}/.trash", drive.name_str()))
                .filter(|folder| vfs::metadata(folder).is_ok()),
        )
        .collect()
}

/// Everything in every Trash, at most `most` items of each.
fn contents(most: usize) -> (Vec<DirEntryRow>, bool) {
    let mut all = Vec::new();
    let mut cut = false;
    for (place, folder) in folders().iter().enumerate() {
        let (rows, more) = folder::every_item(folder, most.saturating_add(1), !decoy());
        cut |= more;
        all.extend(
            rows.into_iter()
                .filter(|row| row.name_str() != ORIGINS)
                .map(|mut row| {
                    row.place = place as u8;
                    row
                }),
        );
    }
    (all, cut)
}

pub(super) fn holds_items() -> bool {
    if HOLDS.load(Ordering::Relaxed) == 0 {
        let full = !contents(1).0.is_empty();
        HOLDS.store(if full { 2 } else { 1 }, Ordering::Relaxed);
    }
    HOLDS.load(Ordering::Relaxed) == 2
}

/// Something may have gone in or out.
pub(super) fn look_again() {
    HOLDS.store(0, Ordering::Relaxed);
}

/// Bytes and items in the Trash, for Settings.
pub(super) fn size() -> (u64, usize) {
    let (rows, _) = contents(MOST_ITEMS);
    let bytes = rows.iter().map(|row| row.size).sum();
    (bytes, rows.len())
}

/// The folder an item in the Trash `folder` was deleted from.
fn origin_of(folder: &str, name: &str) -> Option<String> {
    let mut buffer = vec![0u8; ORIGINS_BYTES];
    let path = alloc::format!("{folder}/{ORIGINS}");
    let length = shell::read_file(&path, &mut buffer).ok()?;
    let text = core::str::from_utf8(buffer.get(..length)?).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix('\t'))
        .map(String::from)
}

/// Records (or with `None` forgets) where an item in the Trash `folder` came
/// from; the oldest records go first when the file is full.
pub(super) fn set_origin(folder: &str, name: &str, origin: Option<&str>) {
    let path = alloc::format!("{folder}/{ORIGINS}");
    let mut old = vec![0u8; ORIGINS_BYTES];
    let length = shell::read_file(&path, &mut old).unwrap_or(0);
    let text = old
        .get(..length)
        .and_then(|bytes| core::str::from_utf8(bytes).ok())
        .unwrap_or("");
    let mut fresh = String::new();
    // A name with a line break could write another item's record.
    let one_line = |text: &str| !text.contains(['\n', '\t', '\r']);
    if let Some(origin) = origin
        && one_line(name)
        && one_line(origin)
    {
        fresh = alloc::format!("{name}\t{origin}\n");
    }
    for line in text.lines() {
        let same = line
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('\t'));
        if same || line.is_empty() {
            continue;
        }
        if fresh.len() + line.len() + 1 > ORIGINS_BYTES {
            break;
        }
        fresh.push_str(line);
        fresh.push('\n');
    }
    let _ = save_whole(&path, fresh.as_bytes());
    look_again();
}

/// The Trash folder that takes `path`.
pub(super) fn folder_of(path: &str) -> String {
    folder_for(path).0
}

/// Whether `path` goes to its Trash at once, not as background work.
pub(super) fn takes_at_once(path: &str) -> bool {
    vfs::same_volume(path, &folder_of(path))
}

/// Moves `path` into the Trash of its drive. What another drive's Trash has
/// to take (a folder of the in-memory system) goes there in the background.
pub(super) fn move_to_trash(path: &str, name: &str) -> Result<(), vfs::VfsError> {
    let (folder, _) = folder_for(path);
    let _ = vfs::create_directory(&folder, 0o777);
    if !vfs::same_volume(path, &folder) {
        let found = vfs::metadata(path)?;
        let is_folder = found.mode & 0o170000 == 0o040000;
        jobs::add(
            jobs::Kind::Move,
            path,
            &folder,
            name,
            is_folder,
            jobs::After::Remember,
        );
        return Ok(());
    }
    let given = move_unique(path, &folder, name)?;
    set_origin(&folder, given.as_str(), Some(path));
    Ok(())
}

/// Deletes everything in the Trash for good, in the background: how many
/// items that is, and their bytes.
pub(super) fn empty() -> (u64, usize) {
    let folders = folders();
    let (rows, _) = contents(usize::MAX - 1);
    let mut bytes = 0;
    for row in &rows {
        if let Some(folder) = folders.get(usize::from(row.place)) {
            let path = alloc::format!("{folder}/{}", row.name_str());
            jobs::add(
                jobs::Kind::Delete,
                &path,
                "",
                "",
                row.is_dir,
                jobs::After::Nothing,
            );
            bytes += row.size;
        }
    }
    for folder in &folders {
        let _ = vfs::remove(&alloc::format!("{folder}/{ORIGINS}"), false);
    }
    look_again();
    (bytes, rows.len())
}

/// The parts of the Trash window (design units).
struct Parts {
    empty: Rect,
    list: Rect,
    row: i32,
    status_y: i32,
}

fn parts(outer: Rect) -> Parts {
    let x = outer.x + 14;
    let right = outer.right() - 14;
    let top = outer.y + 66;
    let status_y = outer.bottom() - 18;
    let height = status_y - 16 - top;
    Parts {
        empty: Rect::new(right - 90, outer.y + 32, 90, 24),
        list: Rect::new(x, top, right - x, height),
        row: height / ROWS,
        status_y,
    }
}

/// Row `index` before scrolling, with its restore and delete buttons.
fn row_rects(parts: &Parts, index: usize) -> (Rect, Rect, Rect) {
    let bounds = Rect::new(
        parts.list.x,
        parts.list.y + index as i32 * parts.row,
        parts.list.width,
        parts.row - 4,
    );
    (
        bounds,
        Rect::new(bounds.right() - 52, bounds.y, 24, 22),
        Rect::new(bounds.right() - 24, bounds.y, 24, 22),
    )
}

impl DesktopState {
    pub(super) fn open_trash(&mut self) {
        self.set_overlay(Overlay::None);
        self.set_app(DesktopApp::Trash);
        self.trash_scroll = ListScroll(0);
        self.trash_sure_ns = 0;
        self.trash_reload();
    }

    pub(super) fn trash_reload(&mut self) {
        self.trash_sure_ns = 0;
        let (mut rows, more) = contents(MOST_ITEMS);
        folder::sort(&mut rows, SortBy::Name);
        self.trash_entries = Arc::new(rows);
        self.trash_overflow = more;
        self.trash_folders = Arc::new(folders());
        let full = !self.trash_entries.is_empty();
        HOLDS.store(if full { 2 } else { 1 }, Ordering::Relaxed);
        if self.trash_selected >= self.trash_entries.len() {
            self.trash_selected = usize::MAX;
        }
        let (content, view) = self.trash_extent();
        self.trash_scroll.keep(content, view);
    }

    pub(super) fn trash_set_status(&mut self, message: &str) {
        self.trash_status.clear();
        let _ = self.trash_status.push_str_checked(message);
    }

    /// How high the list is, and how much of it shows.
    fn trash_extent(&self) -> (i32, i32) {
        let parts = parts(window_base_rect(DesktopApp::Trash));
        (
            self.trash_entries.len() as i32 * parts.row,
            parts.list.height,
        )
    }

    pub(super) fn trash_wheel(&mut self, notches: i32) {
        let (content, view) = self.trash_extent();
        self.trash_scroll.wheel(notches, content, view);
    }

    /// The selected item: its row, the Trash it is in, and its path there.
    fn trash_item(&self) -> Option<(DirEntryRow, String, String)> {
        let row = self.trash_entries.get(self.trash_selected).copied()?;
        let folder = self.trash_folders.get(usize::from(row.place))?.clone();
        let path = alloc::format!("{folder}/{}", row.name_str());
        Some((row, folder, path))
    }

    pub(super) fn trash_restore_selected(&mut self) {
        let Some((row, folder, source)) = self.trash_item() else {
            self.trash_set_status("no item selected");
            return;
        };
        if jobs::uses(&source) {
            self.trash_set_status(jobs::IN_USE);
            return;
        }
        // Back to the folder it was deleted from, under its old name, when
        // that folder is still there.
        let (_, fallback) = folder_for(&source);
        let (mut into, mut name) = (fallback.as_str(), row.name_str());
        let origin = origin_of(&folder, row.name_str());
        if let Some((parent, last)) = origin.as_deref().and_then(|path| path.rsplit_once('/')) {
            let parent = if parent.is_empty() { "/" } else { parent };
            if !last.is_empty() && vfs::metadata(parent).is_ok() {
                (into, name) = (parent, last);
            }
        }
        let _recording = undo::record(undo::Act::Restore);
        if !vfs::same_volume(&source, into) {
            jobs::add(
                jobs::Kind::Move,
                &source,
                into,
                name,
                row.is_dir,
                jobs::After::Nothing,
            );
            set_origin(&folder, row.name_str(), None);
            self.trash_set_status("restoring...");
            return;
        }
        match move_unique(&source, into, name) {
            Ok(_) => {
                set_origin(&folder, row.name_str(), None);
                self.trash_status.clear();
                let _ = write!(self.trash_status, "restored to {into}");
            }
            Err(failure) => self.trash_set_status(shell::vfs_error(failure)),
        }
        self.trash_selected = usize::MAX;
        self.trash_reload();
    }

    pub(super) fn trash_delete_forever_selected(&mut self) {
        let Some((row, folder, path)) = self.trash_item() else {
            self.trash_set_status("no item selected");
            return;
        };
        if jobs::uses(&path) {
            self.trash_set_status(jobs::IN_USE);
            return;
        }
        if !self.trash_is_sure(
            self.trash_selected,
            "This can't be undone. Once more to delete it forever.",
        ) {
            return;
        }
        if row.is_dir {
            jobs::add(
                jobs::Kind::Delete,
                &path,
                "",
                "",
                true,
                jobs::After::Nothing,
            );
            self.trash_set_status("deleting...");
        } else {
            match vfs::remove(&path, false) {
                Ok(()) => self.trash_set_status("deleted forever"),
                Err(failure) => {
                    self.trash_set_status(shell::vfs_error(failure));
                    return;
                }
            }
        }
        set_origin(&folder, row.name_str(), None);
        self.trash_selected = usize::MAX;
        self.trash_reload();
    }

    /// The first time asks `question` about `item`, the second one (within
    /// `SURE_NS`) is the answer.
    fn trash_is_sure(&mut self, item: usize, question: &str) -> bool {
        let now = crate::time::monotonic_nanoseconds();
        if now < self.trash_sure_ns && self.trash_sure_item == item {
            self.trash_sure_ns = 0;
            return true;
        }
        self.trash_sure_ns = now + SURE_NS;
        self.trash_sure_item = item;
        self.trash_set_status(question);
        false
    }

    fn trash_empty_pressed(&mut self) {
        if self.trash_entries.is_empty()
            || !self.trash_is_sure(
                usize::MAX,
                "This can't be undone. Click again to delete everything.",
            )
        {
            return;
        }
        let _ = empty();
        self.trash_set_status("emptying...");
        self.trash_selected = usize::MAX;
    }

    fn trash_go_to(&mut self, index: usize) {
        self.trash_selected = index;
        let (content, view) = self.trash_extent();
        let row = content / (self.trash_entries.len() as i32).max(1);
        let top = index as i32 * row;
        self.trash_scroll.reveal(top, top + row, content, view);
        self.focus_visible = false;
    }

    /// Keyboard control: arrows and letters select, Enter restores, Delete
    /// removes for good.
    pub(super) fn trash_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        let count = self.trash_entries.len();
        match key {
            DesktopKey::Up | DesktopKey::Down | DesktopKey::Home | DesktopKey::End => {
                if count == 0 {
                    return Some(DesktopAction::Idle);
                }
                let at = self.trash_selected;
                self.trash_go_to(match key {
                    DesktopKey::End => count - 1,
                    DesktopKey::Home => 0,
                    _ if at >= count => 0,
                    DesktopKey::Down => (at + 1).min(count - 1),
                    _ => at.saturating_sub(1),
                });
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Character(letter) => {
                let found = self.type_ahead.take(
                    letter,
                    self.trash_entries.iter().map(|row| row.name_str()),
                    (self.trash_selected < count).then_some(self.trash_selected),
                    crate::time::monotonic_nanoseconds(),
                );
                let Some(index) = found else {
                    return Some(DesktopAction::Idle);
                };
                self.trash_go_to(index);
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate if !self.focus_visible && self.trash_selected < count => {
                self.trash_restore_selected();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Delete if self.trash_selected < count => {
                self.trash_delete_forever_selected();
                Some(DesktopAction::Redraw)
            }
            _ => None,
        }
    }

    /// A click in the Trash window; false when it hit nothing of it.
    pub(super) fn trash_click(&mut self, point: Point) -> bool {
        let parts = parts(window_base_rect(DesktopApp::Trash));
        if parts.empty.contains(point) {
            self.trash_empty_pressed();
            return true;
        }
        if !parts.list.contains(point) {
            return false;
        }
        let at = Point::new(point.x, point.y + self.trash_scroll.0);
        for index in 0..self.trash_entries.len() {
            let (bounds, restore, delete) = row_rects(&parts, index);
            if !bounds.contains(at) {
                continue;
            }
            self.trash_selected = index;
            if restore.contains(at) {
                self.trash_restore_selected();
            } else if delete.contains(at) {
                self.trash_delete_forever_selected();
            }
            return true;
        }
        false
    }
}

pub(super) fn draw(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
    outer: Rect,
) {
    let now = crate::time::monotonic_nanoseconds();
    let parts = parts(outer);
    text(
        painter,
        layout,
        ui_font,
        Point::new(parts.list.x, outer.y + 36),
        "Deleted items",
        13,
        Color::rgb(250, 248, 248),
    );
    let sure = (now < state.trash_sure_ns).then_some(state.trash_sure_item);
    let label = if sure == Some(usize::MAX) {
        "Delete all?"
    } else {
        "Empty all"
    };
    small_button(painter, layout, ui_font, parts.empty, label);
    painter.fill_rounded_rect(
        layout.rect(parts.list),
        layout.radii(CornerRadii::all(10)),
        Rgba::opaque(248, 244, 244),
    );
    let count = state.trash_entries.len();
    let content = count as i32 * parts.row;
    let drawn = state
        .trash_scroll
        .drawn(layout, folder::list_id("Trash"), now);
    let mut moved = layout;
    moved.offset.y -= drawn;
    let previous_clip = painter.clip();
    painter.set_clip(layout.rect(parts.list));
    let arriving = motion::entrance(
        motion::tween_key(13, 0),
        state.window_launch_at_ns as i32,
        now,
    );
    let row_height = layout.scale.logical(parts.row).max(1);
    let first = (drawn / row_height).max(0) as usize;
    let last = count.min(first + ROWS as usize + 2);
    for index in first..last {
        let row = state.trash_entries[index];
        let shown = motion::stagger(arriving, index - first);
        if shown == 0 {
            continue;
        }
        let (mut bounds, restore, delete) = row_rects(&parts, index);
        bounds.x += (1_000 - shown) * 18 / 1_000;
        painter.fill_rounded_rect(
            moved.rect(bounds),
            layout.radii(CornerRadii::all(8)),
            Rgba::opaque(255, 255, 255),
        );
        if index == state.trash_selected {
            painter.stroke_rounded_rect(
                moved.rect(bounds),
                layout.radii(CornerRadii::all(8)),
                2,
                Rgba::new(46, 120, 232, 255),
            );
        }
        draw_entry_icon(
            painter,
            moved,
            Point::new(bounds.x, bounds.y + 4),
            row.is_dir,
            wallpaper::is_picture(row.name_str()),
        );
        let mut room = [0u8; 96];
        let width = layout.scale.logical(bounds.width - 22 - 58);
        let label = fit_label(
            ui_font,
            row.name_str(),
            layout.scale.logical(12),
            width,
            &mut room,
        );
        text(
            painter,
            moved,
            ui_font,
            Point::new(bounds.x + 22, bounds.y + 3),
            label,
            12,
            Color::rgb(80, 65, 65),
        );
        let asked = sure == Some(index);
        for (button, letter, fill, ink) in [
            (
                restore,
                "R",
                Rgba::new(150, 190, 160, 180),
                Color::rgb(30, 55, 35),
            ),
            (
                delete,
                if asked { "?" } else { "X" },
                if asked {
                    Rgba::opaque(206, 52, 42)
                } else {
                    Rgba::new(200, 130, 120, 190)
                },
                if asked {
                    Color::rgb(255, 255, 255)
                } else {
                    Color::rgb(60, 20, 15)
                },
            ),
        ] {
            painter.fill_rounded_rect(moved.rect(button), layout.radii(CornerRadii::all(6)), fill);
            centered_text(painter, moved, ui_font, button, letter, 11, ink);
        }
    }
    folder::draw_scrollbar(
        painter,
        layout,
        Rect::new(
            parts.list.right() - 3,
            parts.list.y + 4,
            2,
            parts.list.height - 8,
        ),
        content,
        drawn,
        Rgba::new(90, 70, 70, 130),
    );
    painter.set_clip(previous_clip);
    if count == 0 {
        text(
            painter,
            layout,
            mono_font,
            Point::new(parts.list.x + 10, parts.list.y + 10),
            "Trash is empty",
            12,
            Color::rgb(130, 115, 115),
        );
    }
    let mut line: shell::Text<96> = shell::Text::new();
    if !state.trash_status.as_str().is_empty() {
        let _ = line.push_str_checked(state.trash_status.as_str());
    } else if state.trash_overflow {
        let _ = write!(line, "the first {count} items");
    }
    let mut room = [0u8; 96];
    let shown = fit_label(
        ui_font,
        line.as_str(),
        layout.scale.logical(10),
        layout.scale.logical(parts.list.width),
        &mut room,
    );
    text(
        painter,
        layout,
        ui_font,
        Point::new(parts.list.x, parts.status_y),
        shown,
        10,
        Color::rgb(236, 228, 228),
    );
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let play = || {
        let mut state = DesktopState::new();
        for _ in 0..2_000 {
            if !jobs::busy() {
                return true;
            }
            state.jobs_tick();
        }
        false
    };
    // A folder with something in it goes to the Trash, comes back to where
    // it was, and can be deleted for good.
    let home = home_directory();
    let base = alloc::format!("{home}/FTRASH");
    let _ = vfs::create_directory(&base, 0o777);
    let _ = save_whole(&alloc::format!("{base}/IN.TXT"), b"inside");
    let select = |state: &mut DesktopState| {
        state.open_trash();
        state.trash_selected = state
            .trash_entries
            .iter()
            .position(|row| row.name_str() == "FTRASH")
            .unwrap_or(usize::MAX);
        state.trash_selected != usize::MAX
    };
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let there = |path: &str| vfs::metadata(path).is_ok();
    let trashed = move_to_trash(&base, "FTRASH").is_ok()
        && play()
        && !there(&base)
        && holds_items()
        && select(&mut state);
    state.trash_restore_selected();
    let restored = play() && there(&alloc::format!("{base}/IN.TXT"));
    let again = move_to_trash(&base, "FTRASH").is_ok() && play() && select(&mut state);
    let gone = |state: &mut DesktopState| {
        state.trash_reload();
        !state
            .trash_entries
            .iter()
            .any(|row| row.name_str() == "FTRASH")
    };
    // Once only asks, and what was said about one item isn't about another.
    state.trash_key(DesktopKey::Delete);
    let asks = !jobs::busy() && !gone(&mut state) && select(&mut state);
    state.trash_is_sure(usize::MAX, "");
    state.trash_delete_forever_selected();
    let asks = asks && !jobs::busy();
    state.trash_delete_forever_selected();
    let emptied = play() && gone(&mut state);
    // A name can't write another item's record.
    let folder = String::from(main_folder());
    set_origin(&folder, "bad\nREPORT.TXT\t/etc/x", Some("/data/y"));
    let sealed = origin_of(&folder, "REPORT.TXT").is_none();
    let drives = folder_for("/media/STICK/a/b.txt")
        == (
            String::from("/media/STICK/.trash"),
            String::from("/media/STICK"),
        )
        && folder_for("/home/a.txt").0 == main_folder();
    let verified = trashed && restored && again && asks && emptied && sealed && drives;
    crate::serial::format(format_args!(
        "AEROS_TRASH trashed={trashed} restored={restored} asks={asks} emptied={emptied} sealed={sealed} own_drive={drives} verified={verified}\n"
    ));
    verified
}
