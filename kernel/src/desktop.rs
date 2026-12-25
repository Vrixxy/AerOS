use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::aerui::{
    CornerRadii, FrostReport, FrostStyle, Painter, Point, Rect, Rgba, Scale, fit_rect,
};
use crate::arch;
use crate::button;
use crate::font::{FontCatalog, RasterFont};
use crate::framebuffer::{Color, FrameBuffer, FrameBufferInfo};
use crate::keyboard;
use crate::serial;
use crate::shell;
use crate::vfs;

#[path = "desktop_aero.rs"]
mod aero;
#[path = "desktop_clash.rs"]
mod clash;
#[path = "desktop_drag.rs"]
mod drag;
#[path = "desktop_files.rs"]
mod files_ui;
#[path = "desktop_flow.rs"]
mod flow;
#[path = "desktop_folder.rs"]
mod folder;
#[path = "desktop_guestinput.rs"]
pub(crate) mod guestinput;
#[path = "desktop_icons.rs"]
mod icons;
#[path = "desktop_idle.rs"]
mod idle;
#[path = "desktop_index.rs"]
mod index;
#[path = "desktop_jobs.rs"]
mod jobs;
#[path = "desktop_linuxsh.rs"]
mod linuxsh;
#[path = "desktop_media.rs"]
mod media;
#[path = "desktop_menu.rs"]
mod menu;
#[path = "desktop_motion.rs"]
mod motion;
#[path = "desktop_open.rs"]
mod opener;
#[path = "desktop_panels.rs"]
mod panels;
#[path = "desktop_permission.rs"]
mod permission;
#[path = "desktop_photos.rs"]
mod photos;
#[path = "desktop_search.rs"]
mod search;
#[path = "desktop_secret.rs"]
mod secret;
#[path = "desktop_settings.rs"]
mod settings_ui;
#[path = "desktop_shell.rs"]
mod shellui;
#[path = "desktop_snap.rs"]
mod snap;
#[path = "desktop_snip.rs"]
mod snip;
#[path = "desktop_switcher.rs"]
mod switcher;
#[path = "desktop_tasks.rs"]
mod tasks;
#[path = "desktop_timers.rs"]
mod timers;
#[path = "desktop_trash.rs"]
mod trash;
#[path = "desktop_typing.rs"]
mod typing;
#[path = "desktop_undo.rs"]
mod undo;
#[path = "desktop_units.rs"]
mod units;
#[path = "desktop_usbwrite.rs"]
mod usbwrite;
#[path = "desktop_vt.rs"]
mod vt;
#[path = "desktop_wallpaper.rs"]
mod wallpaper;
#[path = "desktop_webpages.rs"]
mod webpages;
#[path = "desktop_web.rs"]
mod webui;
#[path = "desktop_zip.rs"]
mod zips;

use folder::{DirEntryRow, FileName, ListScroll, MOST_ITEMS, SortBy, list_directory};
use trash::move_to_trash;

/// The Terminal's screen emulator on its own (`desktop_vt.rs`).
#[cfg(feature = "boot-test")]
pub(crate) fn screen_self_test() -> bool {
    vt::self_test()
}

const DESIGN_WIDTH: i32 = 752;
const DESIGN_HEIGHT: i32 = 458;
const WALLPAPER_WIDTH: usize = 1_237;
const WALLPAPER_HEIGHT: usize = 751;
const WALLPAPER: &[u8] = include_bytes!("../../assets/wallpapers/aeros-valley.rgb565");
/// Dock, app-grid and system icon art (built by tools\build-desktop-icons.ps1
/// from assets\icons\src\*.png), straight-alpha RGBA, one 64x64 tile per icon:
/// most are drawn by tools\make-icons.py. Order: the `$names` list in
/// build-desktop-icons.ps1 (0 apps, 1 terminal, 2 files, ..., 33 Settings).
const DESKTOP_ICONS: &[u8] = include_bytes!("../../assets/desktop-icons.bin");
const DESKTOP_ICON_SIZE: usize = 64;

/// The raw RGBA bytes for one of `DESKTOP_ICONS`'s tiles (see its doc comment
/// for the index order).
fn desktop_icon(index: usize) -> &'static [u8] {
    let bytes = DESKTOP_ICON_SIZE * DESKTOP_ICON_SIZE * 4;
    &DESKTOP_ICONS[index * bytes..(index + 1) * bytes]
}

/// Full-bleed app icons (tools\make-app-icons.py), one 160x160 RGBA tile per
/// `draw_icon` kind 0..=9; a blank tile keeps the white tile and atlas art.
const APP_ICONS: &[u8] = include_bytes!("../../assets/app-icons.bin");
const APP_ICON_SIZE: usize = 160;

/// The full-bleed icon for `kind`, if it has one.
fn app_icon(kind: usize) -> Option<&'static [u8]> {
    let bytes = APP_ICON_SIZE * APP_ICON_SIZE * 4;
    let tile = APP_ICONS.get(kind * bytes..(kind + 1) * bytes)?;
    tile.iter()
        .skip(3)
        .step_by(4)
        .any(|&alpha| alpha != 0)
        .then_some(tile)
}

/// The white tile under app art, unless the app's icon is full-bleed.
fn draw_tile_for(painter: &mut Painter<'_>, layout: Layout, kind: Option<usize>, tile: Rect) {
    if kind.and_then(app_icon).is_none() {
        draw_app_tile(painter, layout, tile);
    }
}

/// A tile whose art has not been added yet (fully transparent).
fn icon_blank(index: usize) -> bool {
    desktop_icon(index)
        .iter()
        .skip(3)
        .step_by(4)
        .all(|&alpha| alpha == 0)
}
const MAX_URL: usize = 128;
const MAX_PATH: usize = 96;
/// Set by the self-test so it exercises the built-in HTTP path even when a
/// Linux guest exists.
static FORCE_NATIVE_FETCH: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Text lines visible in the browser page area, and one line's height.
const BROWSER_VISIBLE_LINES: usize = 17;
const BROWSER_LINE_HEIGHT: i32 = 14;
/// Width of one page character in thousandths of a logical pixel (measured
/// from the font when the page is drawn; used to find clicked links).
static BROWSER_CHAR_W_MILLI: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(6600);
const BROWSER_FAVORITES: [(&str, &str); 6] = [
    ("Wikipedia", "https://en.wikipedia.org"),
    ("DuckDuckGo", "https://lite.duckduckgo.com/lite"),
    ("Debian", "https://www.debian.org"),
    ("GitHub", "https://github.com"),
    ("Hacker News", "https://news.ycombinator.com"),
    ("Example", "https://example.com"),
];
const DOCK_HOLD_NS: u64 = 90_000_000;
const MOTION_TICK_HZ: u32 = if cfg!(feature = "serial-stamps") {
    1000
} else {
    240
};
/// How many TSC cycles the Linux guest runs per desktop loop iteration.
const LINUX_SLICE_TSC: u64 = 6_000_000;

/// F9 in the full Linux window: show the guest screen 1:1 (readable text)
/// instead of shrunk to fit; the view pans with the pointer.
static LINUX_ZOOM: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static LINUX_PAN_X: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
static LINUX_PAN_Y: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

fn linux_zoomed() -> bool {
    LINUX_ZOOM.load(core::sync::atomic::Ordering::Relaxed)
}

fn linux_pan() -> (i32, i32) {
    (
        LINUX_PAN_X.load(core::sync::atomic::Ordering::Relaxed),
        LINUX_PAN_Y.load(core::sync::atomic::Ordering::Relaxed),
    )
}
const OVERLAY_TRANSITION_NS: u64 = 340_000_000;
/// Long enough for any spring motion to come to rest.
const MOTION_SETTLE_NS: u64 = 1_200_000_000;
const APP_ICON_FALL_NS: u64 = 140_000_000;
const APP_ICON_FALL_STAGGER_NS: u64 = 8_000_000;
const APP_ICON_FALL_PX: i32 = 22;
const DOCK_FALL_NS: u64 = 320_000_000;
// As designed, every tile drops in together on one spring.
const DOCK_FALL_STAGGER_NS: u64 = 0;
const DOCK_FALL_HEIGHT_PX: i32 = 44;
const WINDOW_OPEN_NS: u64 = 150_000_000;
/// How long a window takes to grow out of (or back into) its dock icon.
const WINDOW_MORPH_NS: u64 = 300_000_000;
const LOCK_LOGIN_SCROLL_NS: u64 = 320_000_000;
const SCREEN_TRANSITION_NS: u64 = 220_000_000;
const SCREEN_FADE_MAX_ALPHA: u32 = 130;
const MAX_NAME: usize = 20;
const LOGIN_ERROR_NS: u64 = 1_500_000_000;
/// Idle time on the desktop before the session locks itself.
const AUTO_LOCK_NS: u64 = 300_000_000_000;
/// Characters per Terminal line: the width of its window at the default size.
const SHELL_LINE_MAX: usize = 84;
/// What one command line typed into the Terminal can hold (it scrolls sideways
/// past the window's width).
const TERMINAL_INPUT_MAX: usize = shell::MAX_INPUT;
const SHELL_HISTORY_LINES: usize = 14;
const SHELL_ROW: i32 = 14;

/// The Terminal's older lines, scrolled off its top: kept outside
/// `DesktopState` (which lives on a stack) for scrolling back.
const TERMINAL_HISTORY: usize = 500;

struct TerminalHistory {
    lines: [[u8; SHELL_LINE_MAX]; TERMINAL_HISTORY],
    lens: [u8; TERMINAL_HISTORY],
    next: usize,
    count: usize,
}

impl TerminalHistory {
    fn push(&mut self, line: &[u8]) {
        let length = line.len().min(SHELL_LINE_MAX);
        self.lines[self.next][..length].copy_from_slice(&line[..length]);
        self.lens[self.next] = length as u8;
        self.next = (self.next + 1) % TERMINAL_HISTORY;
        self.count = (self.count + 1).min(TERMINAL_HISTORY);
    }

    /// Line `index`, counting from the oldest kept.
    fn line(&self, index: usize) -> &[u8] {
        let slot = (self.next + TERMINAL_HISTORY - self.count + index) % TERMINAL_HISTORY;
        &self.lines[slot][..usize::from(self.lens[slot])]
    }
}

static TERMINAL_OLDER: crate::sync::TicketLock<TerminalHistory> =
    crate::sync::TicketLock::new(TerminalHistory {
        lines: [[0; SHELL_LINE_MAX]; TERMINAL_HISTORY],
        lens: [0; TERMINAL_HISTORY],
        next: 0,
        count: 0,
    });
const FILES_GRID_COLUMNS: i32 = 5;
const FILES_GRID_ROWS: i32 = 3;
const FILES_RECENT: usize = 4;
/// Notes that fit in the list without scrolling.
const NOTES_ROWS: i32 = 7;
const NAME_INPUT_MAX: usize = vfs::MAX_NAME;
const NOTE_MAX_BYTES: usize = 16_384;
/// Where restored items go when the folder they came from is gone.
fn home_directory() -> &'static str {
    if crate::datafs::route("/home").is_some() {
        "/home"
    } else {
        "/data"
    }
}

/// `name` on the first try, then `stem (2).ext`, `stem (3).ext` and so on.
fn numbered_name(name: &str, attempt: u32, out: &mut FileName) -> bool {
    out.clear();
    if attempt <= 1 {
        return out.push_str_checked(name);
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    write!(out, "{stem} ({attempt}){extension}").is_ok()
}

/// Moves `source` to a free name made from `name` in `directory`; returns
/// the name it got.
fn move_unique(source: &str, directory: &str, name: &str) -> Result<FileName, vfs::VfsError> {
    let mut candidate = FileName::new();
    let mut target: shell::Text<256> = shell::Text::new();
    for attempt in 1..100 {
        if !numbered_name(name, attempt, &mut candidate) {
            return Err(vfs::VfsError::NameTooLong);
        }
        target.clear();
        shell::normalize_path(directory, candidate.as_str(), &mut target)
            .map_err(|_| vfs::VfsError::NameTooLong)?;
        match vfs::rename_noreplace(source, target.as_str()) {
            Ok(()) => {
                undo::moved(source, target.as_str());
                return Ok(candidate);
            }
            Err(vfs::VfsError::Exists) => {}
            Err(failure) => return Err(failure),
        }
    }
    Err(vfs::VfsError::Exists)
}

fn notes_directory() -> &'static str {
    if crate::datafs::route("/home").is_some() {
        "/home/Notes"
    } else {
        "/data/Notes"
    }
}

/// The Files sidebar: name and folder of each place.
fn files_places() -> [(&'static str, &'static str); 4] {
    if crate::datafs::route("/home").is_some() {
        [
            ("Home", "/home"),
            ("Documents", "/home/Documents"),
            ("Downloads", "/home/Downloads"),
            ("USB drives", "/media"),
        ]
    } else {
        [
            ("Home", "/data"),
            ("Documents", "/data/Documents"),
            ("Downloads", "/data/Downloads"),
            ("USB drives", "/media"),
        ]
    }
}

/// Removes the last complete UTF-8 scalar value's bytes from the end of
/// `bytes` (1-4 bytes, not just the last byte, so backspacing a
/// multi-byte character - e.g. an accented letter typed on a non-US
/// layout - erases the whole character in one press). Returns the new
/// length.
fn utf8_backspace(bytes: &[u8]) -> usize {
    let mut len = bytes.len();
    if len == 0 {
        return 0;
    }
    len -= 1;
    while len > 0 && bytes[len] & 0xc0 == 0x80 {
        len -= 1;
    }
    len
}

fn ease_out_milli(progress_milli: u32) -> u32 {
    motion::spring_curve(progress_milli, 1_000).clamp(0, 1_000) as u32
}
/// The dock: a slim rounded bar with nine square slots and a capsule
/// holding the time and the date (logical units).
const DOCK_FULL: Rect = Rect::new(90, DOCK_TOP, 572, 46);
/// Windows, menus and desktop items keep above it.
const DOCK_TOP: i32 = 402;
/// All the dock draws in: its shadow below, labels and hopping icons above.
const DOCK_REGION: Rect = Rect::new(8, DOCK_TOP - 26, 736, 108);
/// The desktop's own items and menus answer down to here.
const DESK_BOTTOM: i32 = DOCK_TOP - 26;
const DOCK_ICON_SIZE: i32 = 32;
/// Between frames programs may use the kernel this long at least and at most
/// (when they are waiting for it).
/// Between two looks at the screen's frame counter.
#[cfg(feature = "linux-drivers")]
const VBLANK_LOOK_NS: u64 = 200_000;
const SHARE_MIN_NS: u64 = 1_000_000;
const SHARE_MAX_NS: u64 = 8_000_000;
/// Nobody in the kernel for this long: the next frame starts early.
const SHARE_QUIET_NS: u64 = 1_000_000;
const DOCK_ICON_X: i32 = 102;
const DOCK_ICON_Y: i32 = DOCK_TOP + 7;
const DOCK_PITCH: i32 = 42;
const DOCK_CLOCK_FULL: Rect = Rect::new(480, DOCK_TOP + 6, 176, 34);

const LAUNCHER_COLUMNS: usize = 6;
const LAUNCHER_PAGE: usize = LAUNCHER_COLUMNS * 3;
const LAUNCHER_SEARCH: Rect = Rect::new(247, 31, 250, 40);

/// Tile `index` (any page) on its own page.
fn launcher_tile(index: usize) -> Rect {
    let slot = index % LAUNCHER_PAGE;
    Rect::new(
        133 + (slot % LAUNCHER_COLUMNS) as i32 * 157 / 2,
        97 + (slot / LAUNCHER_COLUMNS) as i32 * 84,
        65,
        65,
    )
}

/// Tiles in the launcher: the built-in apps, then every app the Linux guest
/// has (store installs included).
fn launcher_len() -> usize {
    LAUNCHER_BUILTINS.len() + crate::store::get().count
}

fn launcher_pages() -> usize {
    launcher_visible_len().div_ceil(LAUNCHER_PAGE).max(1)
}

/// Hidden apps stay out of the launcher and Spotlight unless their full
/// name is typed.
fn launcher_hidden(index: usize) -> bool {
    crate::settings::app_hidden(launcher_name(index))
}

fn launcher_visible() -> impl Iterator<Item = usize> {
    let twin = web_entry();
    // The Trash lives in the dock; the grid has it only when it was taken off.
    let trash = crate::settings::builtin_off_dock(DOCK_NAMES[DOCK_TRASH]);
    (0..launcher_len()).filter(move |&index| {
        !launcher_hidden(index) && Some(index) != twin && (trash || index != LAUNCHER_TRASH)
    })
}

const LAUNCHER_BROWSER: usize = 2;
const LAUNCHER_TRASH: usize = 6;

/// The launcher entry of AerOS's browser in the Linux guest
/// (tools/aeros-web.c). The built-in Browser tile stands for it, so it has no
/// tile of its own.
fn web_entry() -> Option<usize> {
    let (index, _) = crate::store::get().installed_as(crate::store::WEB_APP)?;
    Some(LAUNCHER_BUILTINS.len() + index)
}

/// The Linux app behind launcher entry `index`: its place in the store's list.
fn linux_app_of(index: usize) -> Option<usize> {
    let entry = if index == LAUNCHER_BROWSER {
        web_entry()?
    } else {
        index
    };
    entry.checked_sub(LAUNCHER_BUILTINS.len())
}

fn launcher_visible_len() -> usize {
    launcher_visible().count()
}

/// Where `index` falls among the visible tiles.
fn launcher_slot_of(index: usize) -> usize {
    launcher_visible()
        .take_while(|&visible| visible < index)
        .count()
}

fn launcher_at(slot: usize) -> usize {
    launcher_visible().nth(slot).unwrap_or(0)
}

fn launcher_name(index: usize) -> &'static str {
    match LAUNCHER_BUILTINS.get(index) {
        Some((name, _)) => name,
        None => crate::store::get()
            .app(index - LAUNCHER_BUILTINS.len())
            .map_or("", |app| app.name_str()),
    }
}

fn launcher_dot(page: usize) -> Rect {
    let first = 376 - (launcher_pages() as i32 * 12 - 4) / 2;
    Rect::new(first + page as i32 * 12, 350, 8, 8)
}

/// The launcher tiles on screen now: the current page, or the first page of
/// apps whose name holds what was typed in the launcher's search pill.
fn launcher_shown(state: &DesktopState, out: &mut [usize; LAUNCHER_PAGE]) -> usize {
    let query = state.launcher_query.as_str();
    let mut count = 0;
    if query.is_empty() {
        let page = launcher_slot_of(state.app_focus) / LAUNCHER_PAGE;
        for index in launcher_visible()
            .skip(page * LAUNCHER_PAGE)
            .take(LAUNCHER_PAGE)
        {
            out[count] = index;
            count += 1;
        }
    } else {
        let twin = web_entry();
        for index in (0..launcher_len()).filter(|&index| Some(index) != twin) {
            let name = launcher_name(index);
            let found = if launcher_hidden(index) {
                !decoy() && name.eq_ignore_ascii_case(query)
            } else {
                contains_text(name, query)
            };
            if count < LAUNCHER_PAGE && found {
                out[count] = index;
                count += 1;
            }
        }
    }
    count
}

/// Whether `needle` is somewhere in `haystack`, big or small letters alike.
fn contains_text(haystack: &str, needle: &str) -> bool {
    let small = |text: &'_ str| -> alloc::vec::Vec<char> {
        text.chars().flat_map(char::to_lowercase).collect()
    };
    let (hay, needle) = (small(haystack), small(needle));
    needle.is_empty() || hay.windows(needle.len()).any(|part| part == needle)
}

fn text_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3)
    })
}

/// Built-in dock icon `index`, or an empty rectangle off screen when the
/// user took it off the dock. Apps the user keeps there sit before the
/// Trash; the dock narrows with fewer icons and its icons shrink past nine.
fn dock_icon_rect(index: usize) -> Rect {
    if dock_off(index) {
        return Rect::new(-200, -200, 0, 0);
    }
    let now = crate::time::monotonic_nanoseconds();
    let slot = if index + 1 == DOCK_BUTTONS.len() {
        dock_slots_milli(now).saturating_sub(1000)
    } else {
        (0..index).filter(|&before| !dock_off(before)).count() as u32 * 1000
    };
    dock_slot_rect(slot, now)
}

/// The dock's launcher entry for each built-in icon (Apps has none).
const DOCK_LAUNCHER: [usize; 9] = [usize::MAX, 0, 4, 1, 2, 3, 5, 7, 6];
/// Fewest icons the dock keeps.
const DOCK_LEAST: usize = 3;

/// The built-in icon `index` was taken off the dock (never Apps).
fn dock_off(index: usize) -> bool {
    index != 0
        && DOCK_NAMES
            .get(index)
            .is_some_and(|name| crate::settings::builtin_off_dock(name))
}

/// The built-in dock icon of launcher entry `launcher`.
fn dock_index_of(launcher: usize) -> Option<usize> {
    DOCK_LAUNCHER.iter().position(|&entry| entry == launcher)
}

/// Built-in icons before the Trash still on the dock.
fn dock_front_count() -> usize {
    (0..DOCK_BUTTONS.len() - 1)
        .filter(|&index| !dock_off(index))
        .count()
}

/// Every icon the dock shows now.
fn dock_icon_count() -> usize {
    let mut pinned = [0; crate::settings::DOCK_MAX];
    dock_front_count() + usize::from(!dock_off(DOCK_BUTTONS.len() - 1)) + dock_pinned(&mut pinned)
}

/// The dock's glass, centred, one icon narrower for each icon fewer than
/// nine (following the slide).
fn dock_rect() -> Rect {
    let slots = dock_slots_milli(crate::time::monotonic_nanoseconds());
    let missing = i64::from(9000u32.saturating_sub(slots));
    let width = DOCK_FULL.width - (missing * i64::from(DOCK_PITCH) / 1000) as i32;
    Rect::new(
        (DESIGN_WIDTH - width) / 2,
        DOCK_FULL.y,
        width,
        DOCK_FULL.height,
    )
}

/// The time and date capsule, at the dock's right end.
fn dock_clock() -> Rect {
    let dock = dock_rect();
    Rect::new(
        dock.right() - (DOCK_FULL.right() - DOCK_CLOCK_FULL.x),
        DOCK_CLOCK_FULL.y,
        DOCK_CLOCK_FULL.width,
        DOCK_CLOCK_FULL.height,
    )
}

/// How long the icons take to slide to their new places when an app is
/// pinned or unpinned.
const DOCK_SLIDE_NS: u64 = 260_000_000;
/// Room for icons between the first one's left edge and the clock.
const DOCK_SPAN: i64 = 368;
/// Icons in the dock (x1000) the slide starts from and goes to, and when.
static DOCK_SLIDE: crate::sync::TicketLock<(u32, u32, u64)> =
    crate::sync::TicketLock::new((9000, 9000, 0));

fn dock_slots_milli(now: u64) -> u32 {
    let (from, to, at) = *DOCK_SLIDE.lock();
    if at == 0 {
        return to;
    }
    let eased = ease_out_milli(progress_of(now, at, DOCK_SLIDE_NS)) as i64;
    (from as i64 + (to as i64 - from as i64) * eased / 1000) as u32
}

/// Starts the slide when the number of icons changed.
fn dock_retarget(slots: usize, now: u64) {
    let target = (slots as u32).saturating_mul(1000);
    let current = dock_slots_milli(now);
    let mut slide = DOCK_SLIDE.lock();
    if slide.1 != target {
        *slide = (current, target, now);
    }
}

/// Icon place `slot` (x1000, fractions while sliding) at the dock's
/// current size: full size up to nine icons, then smaller to fit.
fn dock_slot_rect(slot: u32, now: u64) -> Rect {
    let slots = i64::from(dock_slots_milli(now).max(1000));
    let icon = i64::from(DOCK_ICON_SIZE) * 1000;
    let size =
        (DOCK_SPAN * 1000 * icon / ((slots - 1000) * i64::from(DOCK_PITCH) + icon)).min(icon);
    let pitch = size * i64::from(DOCK_PITCH) / i64::from(DOCK_ICON_SIZE);
    let x =
        dock_rect().x + (DOCK_ICON_X - DOCK_FULL.x) + (i64::from(slot) * pitch / 1_000_000) as i32;
    let side = (size / 1000) as i32;
    Rect::new(x, DOCK_ICON_Y + (DOCK_ICON_SIZE - side) / 2, side, side)
}

/// The apps kept in the dock that are still installed (launcher indices).
fn dock_pinned(out: &mut [usize; crate::settings::DOCK_MAX]) -> usize {
    let mut keys = [0u64; crate::settings::DOCK_MAX];
    let wanted = crate::settings::dock_apps(&mut keys);
    let mut count = 0;
    for &key in &keys[..wanted] {
        if let Some(index) = (LAUNCHER_BUILTINS.len()..launcher_len())
            .find(|&index| crate::settings::app_name_key(launcher_name(index)) == key)
        {
            out[count] = index;
            count += 1;
        }
    }
    count
}

fn dock_pinned_rect(slot: usize) -> Rect {
    let now = crate::time::monotonic_nanoseconds();
    dock_slot_rect((dock_front_count() + slot) as u32 * 1000, now)
}

/// The app under `point` in the dock (launcher index) and its icon.
/// Ctrl is held (a click then adds to a selection).
static CTRL_HELD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static SHIFT_HELD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

const DOCK_TRASH: usize = 8;
/// Places in the dock: the built-in icons, then the apps the user keeps there.
const DOCK_PLACES: usize = DOCK_BUTTONS.len() + crate::settings::DOCK_MAX;

fn dock_place_rect(place: usize) -> Rect {
    match place.checked_sub(DOCK_BUTTONS.len()) {
        Some(slot) => dock_pinned_rect(slot),
        None => dock_icon_rect(place),
    }
}

/// How many icons stand to the left of `place` on the screen.
fn dock_order(place: usize) -> usize {
    match place.checked_sub(DOCK_BUTTONS.len()) {
        Some(slot) => dock_front_count() + slot,
        None if place == DOCK_TRASH => (DOCK_SLIDE.lock().1 / 1000).saturating_sub(1) as usize,
        None => (0..place).filter(|&before| !dock_off(before)).count(),
    }
}

/// The place the pointer is over (a little above it counts too), with
/// `pinned` apps kept in the dock.
fn dock_place_at(point: Point, pinned: usize) -> Option<usize> {
    (0..DOCK_BUTTONS.len() + pinned).find(|&place| {
        let icon = dock_place_rect(place);
        Rect::new(icon.x, DOCK_ICON_Y - 10, icon.width, DOCK_ICON_SIZE + 12).contains(point)
    })
}

fn dock_place_name(place: usize) -> &'static str {
    let Some(slot) = place.checked_sub(DOCK_BUTTONS.len()) else {
        return DOCK_NAMES.get(place).copied().unwrap_or("");
    };
    let mut pinned = [0; crate::settings::DOCK_MAX];
    let count = dock_pinned(&mut pinned);
    pinned[..count]
        .get(slot)
        .map_or("", |&index| launcher_name(index))
}

/// Whether something that is dragged would go in the Trash if let go now.
fn over_trash(state: &DesktopState) -> bool {
    icons::get().over_trash() || state.files_over(drag::Onto::Trash)
}

/// Whether `point` is on the dock's Trash.
fn dock_trash_at(point: Point) -> bool {
    !dock_off(DOCK_TRASH) && dock_icon_rect(DOCK_TRASH).contains(point)
}

fn dock_app_at(point: Point) -> Option<(usize, Rect)> {
    for (index, &app) in DOCK_LAUNCHER.iter().enumerate() {
        let icon = dock_icon_rect(index);
        if app != usize::MAX && icon.contains(point) {
            return Some((app, icon));
        }
    }
    let mut pinned = [0; crate::settings::DOCK_MAX];
    let count = dock_pinned(&mut pinned);
    (0..count)
        .map(|slot| (pinned[slot], dock_pinned_rect(slot)))
        .find(|(_, icon)| icon.contains(point))
}

const DOCK_BUTTONS: [&str; 9] = ["", "", "", "", "", "", "", "", ""];
const DOCK_NAMES: [&str; 9] = [
    "Apps",
    "AerOS Terminal",
    "Settings",
    "Files",
    "Browser",
    "Notes",
    "Store",
    "Linux",
    "Trash",
];
/// How long the pointer rests on a dock icon before its name shows.
const DOCK_LABEL_NS: u64 = 1_500_000_000;
/// The `draw_icon` kind each dock slot shows.
const DOCK_KINDS: [usize; 9] = [0, 1, 2, 3, 4, 5, 8, 9, 6];
/// The launcher's built-in apps: name and `draw_icon` kind.
const LAUNCHER_BUILTINS: [(&str, usize); 8] = [
    ("AerOS Terminal", 1),
    ("Files", 7),
    ("Browser", 4),
    ("Notes", 5),
    ("Settings", 2),
    ("Store", 8),
    ("Trash", 6),
    ("Linux desktop", 9),
];

/// The four full-screen buffers (the composed desktop, its shadow copy, the
/// wallpaper and the panel cache), allocated once at boot for the real
/// screen instead of being sized for the largest one supported.
struct ScreenBuffers {
    desktop: AtomicUsize,
    shadow: AtomicUsize,
    wallpaper: AtomicUsize,
    panel: AtomicUsize,
    /// The next live-wallpaper frame, rendered on a spare core (0 when there
    /// was no memory for it: live frames are then rendered in place).
    wallpaper_back: AtomicUsize,
    capacity: AtomicUsize,
}

static SCREEN: ScreenBuffers = ScreenBuffers {
    desktop: AtomicUsize::new(0),
    shadow: AtomicUsize::new(0),
    wallpaper: AtomicUsize::new(0),
    panel: AtomicUsize::new(0),
    wallpaper_back: AtomicUsize::new(0),
    capacity: AtomicUsize::new(0),
};
/// The launcher's blurred backdrop lives in the window cache, which is free
/// while no window is open; whichever was stored last owns it.
static BACKDROP_KEY: AtomicU64 = AtomicU64::new(0);

/// Allocates the screen buffers for `pixels` (stride x height). Until this
/// succeeds the desktop draws straight to the framebuffer.
pub fn allocate_screen_buffers(frames: &mut crate::memory::FrameAllocator, pixels: usize) -> bool {
    if pixels == 0 || SCREEN.capacity.load(Ordering::Acquire) != 0 {
        return false;
    }
    let pages = (pixels as u64 * 4).div_ceil(4096);
    let mut addresses = [0usize; 4];
    for slot in addresses.iter_mut() {
        let Some(block) = frames.allocate_dma(pages, 1) else {
            return false;
        };
        let address = block.address() as usize;
        unsafe { core::ptr::write_bytes(address as *mut u8, 0, (pages * 4096) as usize) };
        *slot = address;
    }
    SCREEN.desktop.store(addresses[0], Ordering::Release);
    SCREEN.shadow.store(addresses[1], Ordering::Release);
    SCREEN.wallpaper.store(addresses[2], Ordering::Release);
    SCREEN.panel.store(addresses[3], Ordering::Release);
    if let Some(block) = frames.allocate_dma(pages, 1) {
        SCREEN
            .wallpaper_back
            .store(block.address() as usize, Ordering::Release);
    }
    SCREEN.capacity.store(pixels, Ordering::Release);
    true
}

fn screen_capacity() -> usize {
    SCREEN.capacity.load(Ordering::Acquire)
}

fn screen_slice(slot: &AtomicUsize) -> &'static mut [u32] {
    let address = slot.load(Ordering::Acquire);
    if address == 0 {
        return &mut [];
    }
    unsafe { core::slice::from_raw_parts_mut(address as *mut u32, screen_capacity()) }
}

fn desktop_buffer() -> &'static mut [u32] {
    screen_slice(&SCREEN.desktop)
}

/// Set once the desktop is drawn in a frame the Radeon shares; tried once.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static GPU_FRAME: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static GPU_FRAME_TRIED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The GPU presented last, so the shadow copy is out of date: the desktop
/// buffer holds what is on screen instead.
static SHADOW_STALE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Moves the desktop into memory the GPU can use, once the Radeon drives
/// the screen AerOS draws to.
#[cfg(feature = "linux-drivers")]
fn adopt_gpu_frame(screen: &FrameBuffer) {
    if GPU_FRAME_TRIED.load(Ordering::Relaxed) {
        return;
    }
    let info = screen.info();
    if crate::linux::display_address() != Some(info.address as u64) {
        return;
    }
    GPU_FRAME_TRIED.store(true, Ordering::Relaxed);
    if !matches!(info.format, crate::framebuffer::PixelFormat::Bgr) {
        return;
    }
    let pixels = screen_capacity();
    let Some((cpu, _)) = crate::linux::gpu_frame(pixels) else {
        serial::line("AEROS_GPU_FRAME adopted=false");
        return;
    };
    // SAFETY: both buffers hold `pixels` pixels and don't overlap.
    unsafe { core::ptr::copy_nonoverlapping(desktop_buffer().as_ptr(), cpu, pixels) };
    SCREEN.desktop.store(cpu as usize, Ordering::Release);
    GPU_FRAME.store(true, Ordering::Release);
    serial::format(format_args!(
        "AEROS_GPU_FRAME adopted=true pixels={pixels}\n"
    ));
}

/// Parts of the screen sent in one go at most.
const PRESENT_AREAS: usize = 8;

/// The GPU copies what `staging` noted as touched to the screen; false when
/// AerOS must.
#[cfg(feature = "linux-drivers")]
fn gpu_present(staging: &FrameBuffer) -> bool {
    if !GPU_FRAME.load(Ordering::Acquire) || crate::framebuffer::software_dimming() {
        return false;
    }
    let info = staging.info();
    let Some(gpu) = crate::linux::gpu_frame_address(info.address) else {
        return false;
    };
    let mut touched = [(0, 0, 0, 0); PRESENT_AREAS];
    let count = crate::framebuffer::damage::take(info.width, info.height, &mut touched);
    let mut areas = [crate::linux::Area::default(); PRESENT_AREAS];
    for (area, &(x, y, width, height)) in areas.iter_mut().zip(&touched) {
        // The GPU copies four pixels at a time; a row has room past its end.
        let width = if x + width.next_multiple_of(4) <= info.stride {
            width.next_multiple_of(4)
        } else {
            width & !3
        };
        *area = crate::linux::Area::new(x, y, width, height);
    }
    if crate::linux::gpu_present(gpu, info.stride, areas.get(..count).unwrap_or(&[])) {
        SHADOW_STALE.store(true, Ordering::Release);
        return true;
    }
    // The CPU presents from now on, through its fast paths too, and all of
    // it: what was touched is already taken.
    crate::framebuffer::damage::touch_all();
    GPU_FRAME.store(false, Ordering::Release);
    serial::line("AEROS_GPU_FRAME present=off");
    false
}

/// What is on screen under the cursor: the shadow copy, or the desktop
/// buffer when the GPU presented it.
fn screen_copy() -> &'static mut [u32] {
    if SHADOW_STALE.load(Ordering::Acquire) {
        desktop_buffer()
    } else {
        shadow_slice()
    }
}

fn shadow_slice() -> &'static mut [u32] {
    screen_slice(&SCREEN.shadow)
}

fn wallpaper_buffer() -> &'static mut [u32] {
    screen_slice(&SCREEN.wallpaper)
}

fn panel_buffer() -> &'static mut [u32] {
    screen_slice(&SCREEN.panel)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Apps,
    Quick,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopApp {
    None,
    Browser,
    Settings,
    Files,
    Notes,
    Trash,
    Terminal,
    Linux,
    Store,
    Photos,
    Web,
}

impl DesktopApp {
    const fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::None => "none",
            Self::Browser => "browser",
            Self::Settings => "settings",
            Self::Files => "files",
            Self::Notes => "notes",
            Self::Trash => "trash",
            Self::Terminal => "terminal",
            Self::Store => "store",
            Self::Photos => "photos",
            Self::Web => "web",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Language,
    Keyboard,
    Username,
    Password,
    Confirm,
    Welcome,
    Lock,
    Login,
    Desktop,
}

impl Screen {
    const fn name(self) -> &'static str {
        match self {
            Self::Language => "language",
            Self::Keyboard => "keyboard",
            Self::Username => "username",
            Self::Password => "password",
            Self::Confirm => "confirm",
            Self::Welcome => "welcome",
            Self::Lock => "lock",
            Self::Login => "login",
            Self::Desktop => "desktop",
        }
    }

    const fn previous(self) -> Option<Self> {
        match self {
            Self::Keyboard => Some(Self::Language),
            Self::Username => Some(Self::Keyboard),
            Self::Password => Some(Self::Username),
            Self::Confirm => Some(Self::Password),
            _ => None,
        }
    }

    const fn next(self) -> Self {
        match self {
            Self::Language => Self::Keyboard,
            Self::Keyboard => Self::Username,
            Self::Username => Self::Password,
            Self::Password => Self::Confirm,
            Self::Confirm => Self::Welcome,
            Self::Welcome => Self::Lock,
            Self::Lock => Self::Login,
            Self::Login | Self::Desktop => Self::Desktop,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserPhase {
    Editing,
    Loading,
    Loaded,
    DnsFailed,
    ConnectFailed,
    HttpError,
    HttpsUnsupported,
    BadUrl,
}

impl BrowserPhase {
    const fn name(self) -> &'static str {
        match self {
            Self::Editing => "editing",
            Self::Loading => "loading",
            Self::Loaded => "loaded",
            Self::DnsFailed => "dns-failed",
            Self::ConnectFailed => "connect-failed",
            Self::HttpError => "http-error",
            Self::HttpsUnsupported => "https-unsupported",
            Self::BadUrl => "bad-url",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilesMode {
    Browsing,
    /// The selected item's name is being edited in place.
    Renaming,
    /// A password-locked folder asks for the account password.
    Unlocking,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NotesMode {
    List,
    Naming,
    Editing,
}

/// The random generator takes fresh hardware entropy this often.
const RESEED_NS: u64 = 60_000_000_000;
static LAST_RESEED_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Files shows dot-named (hidden) items too (Ctrl+H).
static SHOW_HIDDEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Signed in with the duress PIN: locked folders, hidden items and hidden
/// apps don't exist, and nothing that takes the account password works.
static DECOY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn decoy() -> bool {
    DECOY.load(Ordering::Relaxed)
}

/// Signed in with the duress PIN (vfs and the Linux file share hide more then).
pub(crate) fn decoy_session() -> bool {
    decoy()
}

/// Wraps `text` into `lines` at `chars_per_line`, breaking on the last space
/// before the limit when one exists. Pure byte-index slicing on purpose (no
/// font measurement in the loop) - callers pass ASCII-only text, so byte
/// offsets are always char boundaries and this stays O(n) even on a
/// pathological no-space input instead of the O(n^2) a pixel-precise
/// measure-and-shrink loop would risk on this compositor's tight per-frame
/// budget.
fn wrap_monospace<'a>(text: &'a str, chars_per_line: usize, lines: &mut [&'a str]) -> usize {
    let chars_per_line = chars_per_line.max(4);
    let mut count = 0;
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            if count < lines.len() {
                lines[count] = "";
                count += 1;
            }
            continue;
        }
        let bytes = paragraph.as_bytes();
        let mut start = 0;
        while start < paragraph.len() {
            let mut end = (start + chars_per_line).min(paragraph.len());
            if end < paragraph.len()
                && let Some(space) = paragraph[start..end].rfind(' ')
                && space > 0
            {
                end = start + space;
            }
            if end <= start {
                end = (start + 1).min(paragraph.len());
            }
            if count == lines.len() {
                return count;
            }
            lines[count] = paragraph[start..end].trim_end();
            count += 1;
            start = end;
            while bytes.get(start) == Some(&b' ') {
                start += 1;
            }
        }
    }
    count
}

/// Finds where the HTTP response body starts, i.e. just past the blank line
/// that ends the status line + headers (`\r\n\r\n`, or a bare `\n\n` from a
/// server that skips the CR). Falls back to 0 (treat the whole response as
/// body) if no such blank line is found, rather than silently dropping
/// everything - a malformed/unexpected response should still show *something*
/// instead of an empty page.
fn http_body_offset(response: &[u8]) -> usize {
    if let Some(index) = response.windows(4).position(|window| window == b"\r\n\r\n") {
        return index + 4;
    }
    if let Some(index) = response.windows(2).position(|window| window == b"\n\n") {
        return index + 2;
    }
    0
}

/// Cheap, heuristic check for `Transfer-Encoding: chunked` in the header
/// block: a plain case-insensitive substring search rather than parsing out
/// the specific header, since this is a text preview, not a security
/// boundary - a server that happens to mention "chunked" in an unrelated
/// header value would just get run through `dechunk` needlessly, which is
/// harmless (real chunk-size lines won't appear, so it returns 0 bytes and
/// the page shows as empty - `dechunk`'s own encoding validation already
/// leaves partial garbage instead in the far more common case: an oversized
/// hex-looking token, mid-chunk).
fn is_chunked(headers: &[u8]) -> bool {
    headers
        .windows(7)
        .any(|window| window.eq_ignore_ascii_case(b"chunked"))
}

/// Decodes HTTP/1.1 chunked transfer-encoding: each chunk is a hex size
/// line (optional `;extension` ignored), `\r\n`, that many bytes of data,
/// then `\r\n`, repeated until a zero-size chunk. Stops (rather than
/// panicking or reading out of bounds) on any framing it doesn't
/// recognize - a `net::http_get` response that got truncated mid-chunk
/// (the 2048-byte read cap, or a slow/dropped connection) is expected, not
/// a bug, so this returns whatever it managed to decode so far.
fn dechunk(input: &[u8], out: &mut [u8]) -> usize {
    let mut position = 0;
    let mut written = 0;
    while position < input.len() && written < out.len() {
        let Some(line_length) = input[position..]
            .windows(2)
            .position(|window| window == b"\r\n")
        else {
            break;
        };
        let size_line = &input[position..position + line_length];
        let size_text = size_line
            .split(|byte| *byte == b';')
            .next()
            .unwrap_or(size_line);
        let Ok(size_text) = core::str::from_utf8(size_text) else {
            break;
        };
        let Ok(size) = usize::from_str_radix(size_text.trim(), 16) else {
            break;
        };
        position += line_length + 2;
        if size == 0 {
            break;
        }
        let available = input.len().saturating_sub(position);
        let take = size.min(available).min(out.len() - written);
        out[written..written + take].copy_from_slice(&input[position..position + take]);
        written += take;
        if take < size {
            break;
        }
        position += size;
        if input[position..].starts_with(b"\r\n") {
            position += 2;
        } else {
            break;
        }
    }
    written
}

/// Common block-level HTML elements: ones that always start on a new line
/// visually, regardless of surrounding whitespace in the source. Used only
/// to decide where `extract_body_text` needs to insert a separating space
/// that the source bytes don't provide - not an exhaustive HTML5 element
/// list, just the tags real-world pages actually use for layout.
fn is_block_tag(name: &str) -> bool {
    const BLOCK_TAGS: [&str; 24] = [
        "p",
        "div",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "li",
        "ul",
        "ol",
        "br",
        "tr",
        "td",
        "th",
        "table",
        "section",
        "article",
        "header",
        "footer",
        "nav",
        "blockquote",
        "pre",
        "hr",
    ];
    BLOCK_TAGS.iter().any(|tag| name.eq_ignore_ascii_case(tag))
}

/// Strips tags (and `<script>`/`<style>`/`<title>` contents - title is
/// already shown separately, so it's excluded here to avoid duplicating it
/// into the body preview) from `html`, collapses
/// runs of whitespace to single spaces, and sanitizes anything outside
/// printable ASCII to a space - the renderer's bitmap fonts only cover
/// ASCII, and keeping the output pure ASCII also keeps every downstream byte
/// offset a valid char boundary for `wrap_monospace`. HTML entities are left
/// literal (`&amp;` stays `&amp;`) - a deliberate simplification, not a bug.
fn extract_body_text(html: &[u8], out: &mut [u8]) -> usize {
    let mut in_tag = false;
    let mut skip_content = false;
    let mut tag_buffer = [0u8; 8];
    let mut tag_len = 0usize;
    let mut written = 0usize;
    let mut last_was_space = true;
    let mut index = 0usize;
    while index < html.len() && written < out.len() {
        let byte = html[index];
        if byte == b'<' {
            in_tag = true;
            tag_len = 0;
            index += 1;
            continue;
        }
        if in_tag {
            if byte == b'>' {
                in_tag = false;
                let tag = core::str::from_utf8(&tag_buffer[..tag_len]).unwrap_or("");
                let name = tag.trim_start_matches('/');
                if name.eq_ignore_ascii_case("script")
                    || name.eq_ignore_ascii_case("style")
                    || name.eq_ignore_ascii_case("title")
                {
                    skip_content = !tag.starts_with('/');
                }
                // Block-level elements always start a new line even with no
                // source whitespace between them (e.g. "</h1><p>") - insert
                // one so words from adjacent blocks don't run together.
                // Inline tags (b, i, span, a, ...) deliberately do not do
                // this, matching the existing "world</b>!" self-test case.
                let tag_name = name.split(' ').next().unwrap_or(name);
                if is_block_tag(tag_name) && !last_was_space && written < out.len() {
                    out[written] = b' ';
                    written += 1;
                    last_was_space = true;
                }
            } else if tag_len < tag_buffer.len() {
                tag_buffer[tag_len] = byte;
                tag_len += 1;
            }
            index += 1;
            continue;
        }
        if skip_content {
            index += 1;
            continue;
        }
        let printable = if (0x20..=0x7e).contains(&byte) && byte != b' ' {
            Some(byte)
        } else {
            None
        };
        match printable {
            Some(byte) => {
                out[written] = byte;
                written += 1;
                last_was_space = false;
            }
            None if !last_was_space => {
                out[written] = b' ';
                written += 1;
                last_was_space = true;
            }
            None => {}
        }
        index += 1;
    }
    while written > 0 && out[written - 1] == b' ' {
        written -= 1;
    }
    written
}

/// The built-in browser's page handling on any bytes (`fuzz.rs`).
#[cfg(feature = "boot-test")]
pub(crate) fn fuzz_page(html: &[u8]) {
    let body_start = http_body_offset(html).min(html.len());
    if is_chunked(&html[..body_start]) {
        let mut body = [0u8; 256];
        let _ = dechunk(&html[body_start..], &mut body);
    }
    let mut text = [0u8; 512];
    let length = extract_body_text(html, &mut text);
    let mut title = [0u8; 64];
    let _ = extract_html_element(html, b"<title>", b"</title>", &mut title);
    if let Ok(text) = core::str::from_utf8(&text[..length]) {
        let mut lines: [&str; 16] = [""; 16];
        let _ = wrap_monospace(text, 1 + html.len() % 40, &mut lines);
    }
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn text_processing_self_test() -> bool {
    let html = b"<html><head><title>t</title><style>a{color:red}</style></head>\
<body>  Hello,   <b>world</b>!<script>evil()</script>  Bye.</body></html>";
    let mut out = [0u8; 128];
    let length = extract_body_text(html, &mut out);
    let extracted = core::str::from_utf8(&out[..length]).unwrap_or("");
    let strip_ok = extracted == "Hello, world! Bye."
        && !extracted.contains("evil")
        && !extracted.contains("color");

    let block_html = b"<h1>Example Domain</h1><p>This domain is for use.</p>";
    let mut block_out = [0u8; 128];
    let block_length = extract_body_text(block_html, &mut block_out);
    let block_extracted = core::str::from_utf8(&block_out[..block_length]).unwrap_or("");
    let block_spacing_ok = block_extracted == "Example Domain This domain is for use.";

    let long = "the quick brown fox jumps over the lazy dog and keeps running";
    let mut lines: [&str; 8] = [""; 8];
    let count = wrap_monospace(long, 12, &mut lines);
    let wrap_ok = count > 1
        && lines[..count].iter().all(|line| line.chars().count() <= 12)
        && lines[..count].iter().all(|line| !line.starts_with(' '));
    let rejoined_ok = {
        let mut rejoined: [u8; 128] = [0; 128];
        let mut written = 0;
        for (index, line) in lines[..count].iter().enumerate() {
            if index != 0 {
                rejoined[written] = b' ';
                written += 1;
            }
            let bytes = line.as_bytes();
            rejoined[written..written + bytes.len()].copy_from_slice(bytes);
            written += bytes.len();
        }
        core::str::from_utf8(&rejoined[..written]).unwrap_or("") == long
    };

    let no_space_bytes = [b'a'; 40];
    let no_space = core::str::from_utf8(&no_space_bytes).unwrap_or("");
    let mut overflow_lines: [&str; 2] = [""; 2];
    let overflow_count = wrap_monospace(no_space, 12, &mut overflow_lines);
    let bounded_ok = overflow_count <= overflow_lines.len();

    let crlf_response = b"HTTP/1.1 200 OK\r\nServer: x\r\n\r\n<p>hi</p>";
    let crlf_ok = &crlf_response[http_body_offset(crlf_response)..] == b"<p>hi</p>";
    let lf_response = b"HTTP/1.1 200 OK\nServer: x\n\n<p>hi</p>";
    let lf_ok = &lf_response[http_body_offset(lf_response)..] == b"<p>hi</p>";
    let headerless = b"<p>no headers here</p>";
    let fallback_ok = http_body_offset(headerless) == 0;
    let body_offset_ok = crlf_ok && lf_ok && fallback_ok;

    let chunked_headers = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    let chunked_body = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
    let chunked_ok = is_chunked(chunked_headers) && !is_chunked(b"HTTP/1.1 200 OK\r\n\r\n");
    let mut dechunked = [0u8; 32];
    let dechunked_len = dechunk(chunked_body, &mut dechunked);
    let dechunk_ok = &dechunked[..dechunked_len] == b"Wikipedia";
    let mut tiny_out = [0u8; 3];
    let truncated_len = dechunk(chunked_body, &mut tiny_out);
    let dechunk_bounded_ok = truncated_len <= tiny_out.len();

    strip_ok
        && block_spacing_ok
        && wrap_ok
        && rejoined_ok
        && bounded_ok
        && body_offset_ok
        && chunked_ok
        && dechunk_ok
        && dechunk_bounded_ok
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UrlParse<'a> {
    Http { host: &'a str, path: &'a str },
    Https,
    Invalid,
}

fn parse_url(input: &str) -> UrlParse<'_> {
    let trimmed = input.trim();
    let rest = if let Some(stripped) = trimmed.strip_prefix("http://") {
        stripped
    } else if trimmed.starts_with("https://") {
        return UrlParse::Https;
    } else {
        trimmed
    };
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let host = host.split('@').next_back().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty()
        || host.len() > MAX_URL
        || path.len() > MAX_PATH
        || !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
        || !path.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return UrlParse::Invalid;
    }
    UrlParse::Http { host, path }
}

impl Overlay {
    const fn name(self) -> &'static str {
        match self {
            Self::None => "desktop",
            Self::Apps => "apps",
            Self::Quick => "quick",
        }
    }
}

#[derive(Clone)]
struct DesktopState {
    screen: Screen,
    overlay: Overlay,
    dock_focus: usize,
    app_focus: usize,
    /// The pointer is over launcher tile `app_focus` (its name shows).
    launcher_hover: bool,
    focus_visible: bool,
    type_ahead: typing::TypeAhead,
    app: DesktopApp,
    browser_address: [u8; 4],
    browser_online: bool,
    browser_pending: bool,
    browser_http_status: u16,
    browser_http_bytes: usize,
    browser_title: [u8; 64],
    browser_title_len: usize,
    browser_heading: [u8; 64],
    browser_heading_len: usize,
    browser_body: shell::Text<2048>,
    url_input: [u8; MAX_URL],
    url_len: usize,
    url_active: bool,
    /// The adblock card under the shield is open; `adblock_off` once its
    /// power button has turned blocking off.
    browser_shield_open: bool,
    adblock_off: bool,
    browser_phase: BrowserPhase,
    browser_host: [u8; MAX_URL],
    browser_host_len: usize,
    browser_path: [u8; MAX_PATH],
    browser_path_len: usize,
    wifi: bool,
    wifi_applied: bool,
    wifi_rows: [crate::mt7921::Network; settings_ui::WIFI_ROWS],
    wifi_row_count: usize,
    wifi_choice: Option<crate::mt7921::Network>,
    wifi_password: [u8; 64],
    wifi_password_len: usize,
    wifi_reveal: bool,
    wifi_pending: bool,
    wifi_signature: u64,
    /// Joining a remembered network by itself: when the next scan or attempt
    /// may start, how many attempts in a row failed, whether the pending
    /// connection is such an attempt, and since when one has been possible.
    wifi_auto_next_ns: u64,
    wifi_auto_failures: u8,
    /// The lowest battery warning shown since the charger was last in.
    battery_warned: u8,
    wifi_auto_attempt: bool,
    wifi_auto_ready_ns: u64,
    /// The preferences last written to disk, and a change waiting to settle.
    prefs_saved: Option<crate::settings::Prefs>,
    prefs_pending: Option<crate::settings::Prefs>,
    prefs_changed_ns: u64,
    bluetooth: bool,
    airplane: bool,
    battery_saver: bool,
    airplane_stash: (bool, bool),
    screenshot_at_ns: u64,
    /// The part of the screen it shall show, in pixels; none is all of it.
    screenshot_part: Option<Rect>,
    snip: Option<snip::Snip>,
    dock_press_ns: [u64; DOCK_PLACES],
    dock_release_ns: [u64; DOCK_PLACES],
    motion_until_ns: u64,
    music_active: bool,
    music_playing: bool,
    music_track: u8,
    music_elapsed_ns: u64,
    music_started_ns: u64,
    /// The island is on the screen or on its way there.
    music_out: bool,
    music_slide: motion::Motion,
    /// Until then it shows even over a window.
    music_peek_until_ns: u64,
    /// The island shows what a Linux app plays.
    music_from_linux: bool,
    song: crate::svm::LinuxSong,
    song_seen: u32,
    music_pause_ns: u64,
    music_expand_at_ns: u64,
    music_expand_until_ns: u64,
    music_track_ns: u64,
    volume: u8,
    volume_prev: u8,
    muted: bool,
    volume_event_ns: u64,
    volume_hud_until_ns: u64,
    overlay_open_at_ns: u64,
    screen_transition_at_ns: u64,
    username_input: [u8; MAX_NAME],
    username_len: usize,
    setup_password_input: [u8; MAX_NAME],
    setup_password_len: usize,
    confirm_input: [u8; MAX_NAME],
    confirm_len: usize,
    /// Salted password hash made at setup (the typed password is wiped).
    credential: Option<crate::auth::Credential>,
    lockout: crate::auth::Lockout,
    /// Password-hash work factor (lowered only by the self-tests).
    kdf_iterations: u32,
    /// Why the current setup step was refused ("" = nothing to show).
    setup_error: &'static str,
    setup_error_ns: u64,
    account_unsaved: bool,
    setup_typed_ns: u64,
    search_open: bool,
    search_at_ns: u64,
    search_input: [u8; search::SEARCH_MAX],
    search_len: usize,
    search_focus: usize,
    aero_open: bool,
    aero_at_ns: u64,
    aero_input: [u8; aero::AERO_MAX],
    aero_len: usize,
    /// When the answer card first dripped out (0: no card).
    aero_asked_ns: u64,
    /// When the question on the card was asked.
    aero_text_ns: u64,
    aero_question: [u8; aero::AERO_MAX],
    aero_question_len: usize,
    aero_answer: [u8; aero::AERO_ANSWER_MAX],
    aero_answer_len: usize,
    /// When each of the answer's words appears, and how many have a time.
    aero_born: [u64; aero::AERO_WORDS_MAX],
    aero_words: usize,
    aero_progress: crate::brain::Progress,
    /// A restart, shut down or sleep Aero asked about, and when.
    /// Something Aero asked AerOS to do that waits for the end of its answer.
    aero_request: Option<shell::Text<{ crate::brain::ACTION_MAX }>>,
    /// The question asked for something to be remembered, and that has not
    /// happened yet.
    aero_owes_memory: bool,
    /// Aero may look at the screen when it asks to (until the screen locks).
    aero_may_look: bool,
    /// When the picture of the screen is taken (0: not now); Aero itself is
    /// not drawn until then. And whether this question has had one.
    aero_look_at_ns: u64,
    aero_looked: bool,
    aero_seen_ns: u64,
    /// Aero may search the web by itself (allowed once, until a restart).
    aero_may_search: bool,
    permission: Option<permission::Permission>,
    /// The card for a new password or duress PIN.
    secret: Option<secret::SecretCard>,
    tasks: Option<tasks::TaskCard>,
    /// Aero has forgotten the conversation since the screen was locked.
    aero_forgot: bool,
    /// Lines scrolled back from the end of the answer.
    aero_back: i32,
    search_typed_ns: u64,
    hover_index: usize,
    hover_prev: usize,
    hover_at_ns: u64,
    quick_toggle_ns: [u64; 5],
    quick_focus: usize,
    brightness: u8,
    brightness_prev: u8,
    brightness_event_ns: u64,
    brightness_hud_until_ns: u64,
    notif_seen: u32,
    toast_at_ns: u64,
    notif_open: bool,
    notif_at_ns: u64,
    ctx_open: bool,
    ctx_at_ns: u64,
    ctx_origin: Point,
    ctx_focus: usize,
    /// The launcher tile a right-click opened the menu for.
    ctx_app: Option<usize>,
    /// Files menus: 1 = an item, 2 = empty space, 3 = an item's more options.
    ctx_files: u8,
    /// A folder the Terminal should change to (Files "Open in terminal").
    terminal_cd: shell::Text<256>,
    clip_at_ns: u64,
    power_open: bool,
    power_at_ns: u64,
    power_focus: usize,
    power_flyout: bool,
    power_flyout_ns: u64,
    power_action: shellui::PowerAction,
    power_action_at_ns: u64,
    menu_open: bool,
    bg_open: bool,
    bg_pick_file: bool,
    bg_failed: bool,
    menu_at_ns: u64,
    menu_focus: usize,
    parcel_open: bool,
    parcel_at_ns: u64,
    parcel_focus: usize,
    parcel_note_until_ns: u64,
    kb_search: [u8; flow::KB_SEARCH_MAX],
    kb_search_len: usize,
    kb_cursor: usize,
    kb_scroll_from: i32,
    kb_scroll_target: i32,
    kb_scroll_at_ns: u64,
    login_input: [u8; MAX_NAME],
    login_len: usize,
    login_error_until_ns: u64,
    login_typed_ns: u64,
    persist_account: bool,
    /// Someone reached the desktop since the machine started.
    session_used: bool,
    terminal_input: [u8; TERMINAL_INPUT_MAX],
    terminal_input_len: usize,
    /// What a running program has written since its last newline (a prompt
    /// such as Python's `>>> `), shown as the last line until it is complete.
    /// The screen of the program running in the terminal, and whether it is
    /// on show (from the job's first poll until it ends or stops).
    terminal_screen: vt::Screen,
    terminal_screen_live: bool,

    /// A foreground program is running, and its terminal's mode.
    terminal_job: bool,
    terminal_job_raw: bool,
    terminal_job_echo: bool,
    /// Bytes between the caret and the end of the line (0 = at the end).
    terminal_back: usize,
    terminal_lines: [[u8; SHELL_LINE_MAX]; SHELL_HISTORY_LINES],
    terminal_line_lens: [usize; SHELL_HISTORY_LINES],
    terminal_line_count: usize,
    /// How many lines the Terminal is scrolled back (0: at the bottom).
    terminal_scroll: usize,
    terminal_elevated: bool,
    /// The Terminal's Linux mode and the command it has running in Debian.
    linux_sh: linuxsh::LinuxShell,
    /// Set by `terminal_submit` when `ear <command>` comes back needing the
    /// account password (`shell::Control::NeedsPassword`): the terminal's
    /// next Enter completes that password instead of running a new command,
    /// and the typed line renders masked in the meantime.
    terminal_awaiting_password: bool,
    terminal_pending_command: [u8; TERMINAL_INPUT_MAX],
    terminal_pending_command_len: usize,
    /// Set by `terminal_submit` when `passwd` runs
    /// (`shell::Control::NeedsPasswordChange`): walks current/new/confirm
    /// across the next three Enters, same masked-input rendering as above.
    terminal_passwd_stage: Option<PasswdStage>,
    /// The passwd prompts are setting the duress PIN instead.
    terminal_passwd_duress: bool,
    duress: Option<crate::auth::Credential>,
    terminal_passwd_new: [u8; MAX_NAME],
    terminal_passwd_new_len: usize,
    /// 0 = typing live, not browsing history. N>0 = showing the command
    /// N-1 entries back from the most recent (Up increments, Down
    /// decrements back to 0, which restores whatever was being typed
    /// before history browsing started).
    terminal_history_index: usize,
    terminal_draft: [u8; TERMINAL_INPUT_MAX],
    terminal_draft_len: usize,
    seamless: Seamless,
    clip_open: bool,
    launcher_query: shell::Text<24>,
    launcher_typing: bool,
    files_query: shell::Text<32>,
    files_searching: bool,
    files_path_editing: bool,
    /// The whole typed path is selected: the first key replaces it.
    files_path_fresh: bool,
    /// The locked folder opened with the password this session.
    files_unlocked: shell::Text<256>,
    files_password: [u8; 64],
    files_password_len: usize,
    files_path_input: shell::Text<256>,
    files_recent: [shell::Text<256>; FILES_RECENT],
    /// Bit per `DesktopApp`: opened and not closed (minimized ones count).
    open_apps: u16,
    settings_page: u8,
    /// Settings shows its overview (profile and the quick cards).
    settings_home: bool,
    settings_cursor: usize,
    settings_scroll: usize,
    /// Shows typed password text instead of dots (sign-in, setup).
    reveal_password: bool,
    /// The "forgot your password" confirmation on the sign-in screen.
    reset_open: bool,
    /// The "Erase the USB drive?" card (`desktop_usbwrite`), while it shows.
    usb_confirm: Option<usbwrite::UsbConfirm>,
    usb_confirm_focus: u8,
    /// A copy or move waits for an answer: names are taken.
    clash: Option<Arc<clash::Clash>>,
    clash_focus: u8,
    caps_lock: bool,
    reset_focus: u8,
    switcher_open: bool,
    switcher_index: usize,
    switcher_at_ns: u64,
    /// The last pointer input looked like a finger (a jump, not a glide).
    touch_mode: bool,
    /// The on-screen keyboard is showing.
    osk_open: bool,
    osk_shift: bool,
    osk_symbols: bool,
    /// The user hid the keyboard for the current text field.
    osk_dismissed: bool,
    /// The store's search field was tapped (so the touch keyboard may show).
    store_search_focus: bool,
    /// Scancodes the keyboard has queued that are not from real keys.
    osk_pending: u32,
    /// Shield toast: the last event shown, its text and when it goes away.
    shield_seen: u32,
    shield_text: [u8; 56],
    shield_len: usize,
    shield_until_ns: u64,
    idle: idle::ScreenIdle,
    clip_selected: usize,
    /// Clipboard generation last handed to the guest (MAX = never).
    clip_synced: u32,
    dock_entrance_at_ns: u64,
    window_open_at_ns: u64,
    previous_screen: Screen,
    overlay_closing: Overlay,
    overlay_close_at_ns: u64,
    /// How far the open panel (launcher, quick settings) has come out: a
    /// spring, so opening and closing can reverse mid-way.
    overlay_motion: motion::Motion,
    app_closing: DesktopApp,
    app_close_at_ns: u64,
    /// Where a maximize or restore glides from (zero width: from the dock).
    window_morph_from: Rect,
    /// When the current app was launched (a maximize does not change it).
    window_launch_at_ns: u64,
    files_path: shell::Text<256>,
    // The lists are shared, not copied, when a window behind is drawn.
    files_entries: Arc<Vec<DirEntryRow>>,
    files_overflow: bool,
    files_scroll: ListScroll,
    files_sort: SortBy,
    /// Where a Shift click's range starts.
    files_anchor: usize,
    files_selected: usize,
    files_mode: FilesMode,
    files_status: shell::Text<80>,
    files_click_at_ns: u64,
    /// Path set aside by Ctrl+C / Ctrl+X in Files, and whether it moves.
    /// What was copied or cut: whole paths.
    files_clip: Arc<Vec<String>>,
    files_clip_cut: bool,
    files_drag: Option<drag::FilesDrag>,
    notes_entries: Arc<Vec<DirEntryRow>>,
    notes_overflow: bool,
    notes_scroll: ListScroll,
    notes_mode: NotesMode,
    notes_current_name: FileName,
    notes_content: shell::Text<NOTE_MAX_BYTES>,
    notes_status: shell::Text<80>,
    notes_selected: usize,
    /// Full path of a file opened from Files; empty for ordinary notes.
    notes_target: shell::Text<256>,
    /// Fingerprint of the note as last opened or saved; a different one
    /// means unsaved typing.
    notes_clean: u64,
    trash_entries: Arc<Vec<DirEntryRow>>,
    trash_overflow: bool,
    /// The Trash folder of each drive (`DirEntryRow::place`).
    trash_folders: Arc<Vec<String>>,
    trash_scroll: ListScroll,
    /// "Empty all" was clicked once: a second click by then goes ahead.
    trash_sure_ns: u64,
    /// The item that was asked about; `usize::MAX` is all of them.
    trash_sure_item: usize,
    trash_selected: usize,
    trash_status: shell::Text<80>,
    name_input: shell::Text<NAME_INPUT_MAX>,
    /// The name being edited shows its part before the extension selected:
    /// typing replaces that part, as in Windows.
    name_select: bool,
    /// Bytes of the name after the caret (the kept extension, or where the
    /// arrow keys moved it); typing goes in before them.
    name_tail: usize,
    /// Windows open behind the front one (`app`), nearest first.
    behind: [DesktopApp; BEHIND_MAX],
    /// The windows Super+D hid.
    put_away: Option<PutAway>,
    /// How high each AerOS window is, by app (see `next_height`).
    heights: [u32; 10],
    /// A window being dragged by its top edge, and where it was grabbed
    /// (relative to the window).
    window_drag: Option<(DesktopApp, Point)>,
    /// The open photo's name is being edited in its title bar.
    photo_renaming: bool,
}

impl DesktopState {
    fn new() -> Self {
        Self {
            screen: Screen::Language,
            overlay: Overlay::None,
            dock_focus: 0,
            app_focus: 0,
            launcher_hover: false,
            focus_visible: false,
            type_ahead: typing::TypeAhead::NEW,
            app: DesktopApp::None,
            browser_address: [0; 4],
            browser_online: false,
            browser_pending: false,
            browser_http_status: 0,
            browser_http_bytes: 0,
            browser_title: [0; 64],
            browser_title_len: 0,
            browser_heading: [0; 64],
            browser_heading_len: 0,
            browser_body: shell::Text::new(),
            url_input: [0; MAX_URL],
            url_len: 0,
            url_active: false,
            browser_shield_open: false,
            adblock_off: false,
            browser_phase: BrowserPhase::Editing,
            browser_host: [0; MAX_URL],
            browser_host_len: 0,
            browser_path: [0; MAX_PATH],
            browser_path_len: 0,
            wifi: true,
            wifi_applied: true,
            wifi_rows: [crate::mt7921::Network::EMPTY; settings_ui::WIFI_ROWS],
            wifi_row_count: 0,
            wifi_choice: None,
            wifi_password: [0; 64],
            wifi_password_len: 0,
            wifi_reveal: false,
            wifi_pending: false,
            wifi_signature: 0,
            wifi_auto_next_ns: 0,
            wifi_auto_failures: 0,
            battery_warned: 100,
            wifi_auto_attempt: false,
            wifi_auto_ready_ns: 0,
            prefs_saved: None,
            prefs_pending: None,
            prefs_changed_ns: 0,
            bluetooth: true,
            airplane: false,
            battery_saver: false,
            airplane_stash: (true, true),
            screenshot_at_ns: 0,
            screenshot_part: None,
            snip: None,
            dock_press_ns: [0; DOCK_PLACES],
            dock_release_ns: [0; DOCK_PLACES],
            motion_until_ns: 0,
            music_active: false,
            music_playing: false,
            music_track: 0,
            music_elapsed_ns: 0,
            music_started_ns: 0,
            music_out: false,
            music_slide: motion::Motion::at(0),
            music_peek_until_ns: 0,
            music_from_linux: false,
            song: crate::svm::LinuxSong::EMPTY,
            song_seen: 0,
            music_pause_ns: 0,
            music_expand_at_ns: 0,
            music_expand_until_ns: 0,
            music_track_ns: 0,
            volume: 42,
            volume_prev: 42,
            muted: false,
            volume_event_ns: 0,
            volume_hud_until_ns: 0,
            overlay_open_at_ns: 0,
            screen_transition_at_ns: 0,
            username_input: [0; MAX_NAME],
            username_len: 0,
            setup_password_input: [0; MAX_NAME],
            setup_password_len: 0,
            confirm_input: [0; MAX_NAME],
            confirm_len: 0,
            credential: None,
            lockout: crate::auth::Lockout::new(),
            // Boot tests sign in hundreds of times and never keep an account.
            kdf_iterations: if cfg!(feature = "boot-test") {
                32
            } else {
                crate::auth::ITERATIONS
            },
            setup_error: "",
            setup_error_ns: 0,
            account_unsaved: false,
            setup_typed_ns: 0,
            search_open: false,
            search_at_ns: 0,
            search_input: [0; search::SEARCH_MAX],
            search_len: 0,
            search_focus: 0,
            aero_open: false,
            aero_at_ns: 0,
            aero_input: [0; aero::AERO_MAX],
            aero_len: 0,
            aero_asked_ns: 0,
            aero_text_ns: 0,
            aero_question: [0; aero::AERO_MAX],
            aero_question_len: 0,
            aero_answer: [0; aero::AERO_ANSWER_MAX],
            aero_answer_len: 0,
            aero_born: [0; aero::AERO_WORDS_MAX],
            aero_words: 0,
            aero_progress: crate::brain::Progress::None,
            aero_request: None,
            aero_owes_memory: false,
            aero_may_look: false,
            aero_look_at_ns: 0,
            aero_looked: false,
            aero_seen_ns: 0,
            aero_may_search: false,
            permission: None,
            secret: None,
            tasks: None,
            aero_forgot: false,
            aero_back: 0,
            search_typed_ns: 0,
            hover_index: usize::MAX,
            hover_prev: usize::MAX,
            hover_at_ns: 0,
            quick_toggle_ns: [0; 5],
            quick_focus: 0,
            brightness: 100,
            brightness_prev: 100,
            brightness_event_ns: 0,
            brightness_hud_until_ns: 0,
            notif_seen: 0,
            toast_at_ns: 0,
            notif_open: false,
            notif_at_ns: 0,
            ctx_open: false,
            ctx_at_ns: 0,
            ctx_origin: Point::new(0, 0),
            ctx_focus: 0,
            ctx_app: None,
            ctx_files: 0,
            terminal_cd: shell::Text::new(),
            clip_at_ns: 0,
            power_open: false,
            power_at_ns: 0,
            power_focus: 0,
            power_flyout: false,
            power_flyout_ns: 0,
            power_action: shellui::PowerAction::None,
            power_action_at_ns: 0,
            menu_open: false,
            bg_open: false,
            bg_pick_file: false,
            bg_failed: false,
            menu_at_ns: 0,
            menu_focus: 0,
            parcel_open: false,
            parcel_at_ns: 0,
            parcel_focus: 0,
            parcel_note_until_ns: 0,
            kb_search: [0; flow::KB_SEARCH_MAX],
            kb_search_len: 0,
            kb_cursor: 0,
            kb_scroll_from: 0,
            kb_scroll_target: 0,
            kb_scroll_at_ns: 0,
            login_input: [0; MAX_NAME],
            login_len: 0,
            login_error_until_ns: 0,
            login_typed_ns: 0,
            persist_account: false,
            session_used: false,
            terminal_input: [0; TERMINAL_INPUT_MAX],
            terminal_input_len: 0,
            terminal_screen: vt::Screen::EMPTY,
            terminal_screen_live: false,
            terminal_job: false,
            terminal_job_raw: false,
            terminal_job_echo: true,
            terminal_back: 0,
            terminal_lines: [[0; SHELL_LINE_MAX]; SHELL_HISTORY_LINES],
            terminal_line_lens: [0; SHELL_HISTORY_LINES],
            terminal_line_count: 0,
            terminal_scroll: 0,
            terminal_elevated: false,
            linux_sh: linuxsh::LinuxShell::EMPTY,
            terminal_awaiting_password: false,
            terminal_pending_command: [0; TERMINAL_INPUT_MAX],
            terminal_pending_command_len: 0,
            terminal_passwd_stage: None,
            terminal_passwd_duress: false,
            duress: None,
            terminal_passwd_new: [0; MAX_NAME],
            terminal_passwd_new_len: 0,
            terminal_history_index: 0,
            terminal_draft: [0; TERMINAL_INPUT_MAX],
            terminal_draft_len: 0,
            seamless: Seamless::new(),
            clip_open: false,
            launcher_query: shell::Text::new(),
            launcher_typing: false,
            files_query: shell::Text::new(),
            files_searching: false,
            files_path_editing: false,
            files_path_fresh: false,
            files_unlocked: shell::Text::new(),
            files_password: [0; 64],
            files_password_len: 0,
            files_path_input: shell::Text::new(),
            files_recent: [shell::Text::new(); FILES_RECENT],
            open_apps: 0,
            settings_page: 0,
            settings_home: false,
            settings_cursor: 0,
            settings_scroll: 0,
            reveal_password: false,
            reset_open: false,
            usb_confirm: None,
            usb_confirm_focus: 0,
            clash: None,
            clash_focus: 0,
            caps_lock: false,
            reset_focus: 0,
            switcher_open: false,
            switcher_index: 0,
            switcher_at_ns: 0,
            touch_mode: false,
            osk_open: false,
            osk_shift: false,
            osk_symbols: false,
            osk_dismissed: false,
            store_search_focus: false,
            osk_pending: 0,
            shield_seen: 0,
            shield_text: [0; 56],
            shield_len: 0,
            shield_until_ns: 0,
            idle: idle::ScreenIdle::new(),
            clip_selected: 0,
            clip_synced: u32::MAX,
            dock_entrance_at_ns: 0,
            window_open_at_ns: 0,
            previous_screen: Screen::Language,
            overlay_closing: Overlay::None,
            overlay_close_at_ns: 0,
            overlay_motion: motion::Motion::at(0),
            app_closing: DesktopApp::None,
            app_close_at_ns: 0,
            window_morph_from: Rect::new(0, 0, 0, 0),
            window_launch_at_ns: 0,
            files_path: shell::Text::new(),
            files_entries: Arc::default(),
            files_overflow: false,
            files_scroll: ListScroll(0),
            files_sort: SortBy::Name,
            files_anchor: 0,
            files_selected: usize::MAX,
            files_mode: FilesMode::Browsing,
            files_status: shell::Text::new(),
            files_click_at_ns: 0,
            files_clip: Arc::default(),
            files_clip_cut: false,
            files_drag: None,
            notes_entries: Arc::default(),
            notes_overflow: false,
            notes_scroll: ListScroll(0),
            notes_mode: NotesMode::List,
            notes_current_name: shell::Text::new(),
            notes_content: shell::Text::new(),
            notes_status: shell::Text::new(),
            notes_selected: usize::MAX,
            notes_target: shell::Text::new(),
            notes_clean: 0,
            trash_entries: Arc::default(),
            trash_overflow: false,
            trash_folders: Arc::default(),
            trash_scroll: ListScroll(0),
            trash_sure_ns: 0,
            trash_sure_item: usize::MAX,
            trash_selected: usize::MAX,
            trash_status: shell::Text::new(),
            name_input: shell::Text::new(),
            name_select: false,
            name_tail: 0,
            behind: [DesktopApp::None; BEHIND_MAX],
            put_away: None,
            heights: [0; 10],
            window_drag: None,
            photo_renaming: false,
        }
    }

    fn toggle_maximize(&mut self) {
        if !can_maximize(self.app) {
            return;
        }
        let next = if is_maximized(self.app) {
            0
        } else {
            self.app as u8 + 1
        };
        let now = crate::time::monotonic_nanoseconds();
        self.window_morph_from = window_morph_layout_rect(self, now);
        MAXIMIZED_APP.store(next, Ordering::Relaxed);
        self.window_open_at_ns = now;
        self.motion_until_ns = self
            .motion_until_ns
            .max(now.saturating_add(WINDOW_MORPH_NS));
    }

    fn set_app(&mut self, target: DesktopApp) {
        if self.app == DesktopApp::Notes && target != DesktopApp::Notes {
            self.notes_autosave();
        }
        // An AerOS window that opens gets the keyboard back from Linux apps.
        if target != DesktopApp::None && target != DesktopApp::Linux {
            self.seamless.focus = 0;
        }
        if target != DesktopApp::None && target != self.app && self.behind.contains(&target) {
            self.focus_window(target);
            return;
        }
        if target != DesktopApp::None && self.app != DesktopApp::None && target != self.app {
            let front = self.app;
            self.push_behind(front);
        }
        if target != self.app {
            MAXIMIZED_APP.store(0, Ordering::Relaxed);
        }
        if target != DesktopApp::Files {
            self.bg_pick_file = false;
        }
        if target != DesktopApp::None && self.app != target {
            let now = crate::time::monotonic_nanoseconds();
            self.window_morph_from = Rect::new(0, 0, 0, 0);
            self.window_open_at_ns = now;
            self.window_launch_at_ns = now;
            self.motion_until_ns = self
                .motion_until_ns
                .max(now.saturating_add(WINDOW_MORPH_NS));
        }
        if target == DesktopApp::None && self.app != DesktopApp::None {
            let now = crate::time::monotonic_nanoseconds();
            self.app_closing = self.app;
            self.app_close_at_ns = now;
            self.motion_until_ns = self
                .motion_until_ns
                .max(now.saturating_add(WINDOW_MORPH_NS));
        }
        if target != DesktopApp::None {
            self.open_apps |= 1 << (target as u8);
            self.lift(target);
        }
        if target == DesktopApp::Settings && self.app != DesktopApp::Settings {
            self.settings_home = true;
        }
        self.app = target;
    }

    /// Puts `app` first among the windows behind the front one.
    fn push_behind(&mut self, app: DesktopApp) {
        if app == DesktopApp::None {
            return;
        }
        let mut next = [DesktopApp::None; BEHIND_MAX];
        next[0] = app;
        let mut used = 1;
        for other in self.behind {
            if other != DesktopApp::None && other != app && used < BEHIND_MAX {
                next[used] = other;
                used += 1;
            }
        }
        self.behind = next;
    }

    /// Brings a window that is open behind to the front, as it was.
    fn focus_window(&mut self, app: DesktopApp) {
        let front = self.app;
        self.behind = self.behind.map(|other| {
            if other == app {
                DesktopApp::None
            } else {
                other
            }
        });
        self.behind.sort_by_key(|other| *other == DesktopApp::None);
        self.push_behind(front);
        self.app = app;
        self.seamless.focus = 0;
        self.lift(app);
    }

    fn lift(&mut self, app: DesktopApp) {
        if let Some(height) = self.heights.get_mut(app as usize) {
            *height = next_height();
        }
    }

    fn height(&self, app: DesktopApp) -> u32 {
        self.heights.get(app as usize).copied().unwrap_or(0)
    }

    /// How high the top AerOS window with `point` in it is (0: none is there).
    fn height_at(&self, layout: Layout, point: Point) -> u32 {
        core::iter::once(self.app)
            .chain(self.behind)
            .filter(|app| {
                !matches!(app, DesktopApp::None | DesktopApp::Linux)
                    && layout.rect(window_base_rect(*app)).contains(point)
            })
            .map(|app| self.height(app))
            .max()
            .unwrap_or(0)
    }

    /// The AerOS window in front makes way for a Linux one, as it is.
    fn step_behind(&mut self) {
        let front = self.app;
        if front == DesktopApp::Notes {
            self.notes_autosave();
        }
        self.push_behind(front);
        self.app = DesktopApp::None;
    }

    /// A Linux window comes to the front and gets the keyboard.
    fn linux_to_front(&mut self, id: u32) {
        self.step_behind();
        self.seamless.raise(id);
        self.seamless.focus = id;
    }

    /// The windows that are not in front, the lowest first.
    fn stack(&self) -> Vec<(u32, StackedWindow)> {
        let linux = self.seamless.order.iter().filter_map(|&id| {
            let slot = self.seamless.slot(id)?;
            self.seamless
                .enabled
                .then_some((slot.height, StackedWindow::Linux(id)))
        });
        let mut stack: Vec<_> = self
            .behind
            .iter()
            .filter(|app| **app != DesktopApp::None && **app != self.app)
            .map(|&app| (self.height(app), StackedWindow::AerOs(app)))
            .chain(linux)
            .collect();
        stack.sort_by_key(|(height, _)| *height);
        stack
    }

    /// Whether an AerOS window that is higher than `height` covers a part of
    /// `area`.
    fn covered_by_aeros(&self, layout: Layout, height: u32, area: Rect) -> bool {
        self.behind.iter().any(|&app| {
            app != DesktopApp::None
                && self.height(app) > height
                && layout.rect(window_base_rect(app)).intersect(area).is_some()
        })
    }

    /// Every window out of the way, or back as they were when nothing was
    /// opened since.
    fn toggle_desktop(&mut self) {
        self.set_overlay(Overlay::None);
        self.close_popups();
        let shown = |id: u32| {
            self.seamless.enabled
                && self.seamless.pip != id
                && self.seamless.slot(id).is_some()
                && !self.seamless.is_minimized(id)
        };
        let linux = self.seamless.order.map(|id| if shown(id) { id } else { 0 });
        let nothing = self.app == DesktopApp::None
            && self.behind == [DesktopApp::None; BEHIND_MAX]
            && linux.iter().all(|id| *id == 0);
        if !nothing {
            self.put_away = Some(PutAway {
                app: self.app,
                behind: self.behind,
                linux,
                focus: self.seamless.focus,
            });
            for id in linux.into_iter().filter(|id| *id != 0) {
                self.seamless.minimize(id);
            }
            self.set_app(DesktopApp::None);
            self.behind = [DesktopApp::None; BEHIND_MAX];
            self.seamless.focus = 0;
            return;
        }
        let Some(away) = self.put_away.take() else {
            return;
        };
        let still_open = |app: DesktopApp| {
            if app != DesktopApp::None && self.open_apps & 1 << (app as u8) != 0 {
                app
            } else {
                DesktopApp::None
            }
        };
        let app = still_open(away.app);
        self.behind = away.behind.map(still_open);
        self.behind.sort_by_key(|other| *other == DesktopApp::None);
        self.app = app;
        for id in away.linux {
            self.seamless.restore_window(id);
        }
        if self.seamless.slot(away.focus).is_some() {
            self.seamless.focus = away.focus;
        }
        if app != DesktopApp::None {
            let now = crate::time::monotonic_nanoseconds();
            self.window_morph_from = Rect::new(0, 0, 0, 0);
            self.window_open_at_ns = now;
            self.motion_until_ns = self.motion_until_ns.max(now + WINDOW_MORPH_NS);
        } else if self.seamless.focus == 0 {
            self.promote_behind();
        }
    }

    /// The front window went away: the next one below gets the keyboard.
    fn promote_behind(&mut self) {
        if self.app != DesktopApp::None {
            return;
        }
        let top = self.stack().into_iter().rev().find_map(|(_, window)| {
            let gone = matches!(window, StackedWindow::Linux(id)
                if self.seamless.is_minimized(id) || self.seamless.pip == id);
            (!gone).then_some(window)
        });
        if let Some(StackedWindow::Linux(id)) = top {
            self.seamless.focus = id;
            crate::svm::linux_command(2, [id, 0, 0, 0], b"");
            return;
        }
        let next = self.behind[0];
        if next != DesktopApp::None {
            self.behind.copy_within(1.., 0);
            self.behind[BEHIND_MAX - 1] = DesktopApp::None;
            self.app = next;
            self.seamless.focus = 0;
            self.lift(next);
        }
    }

    fn set_overlay(&mut self, target: Overlay) {
        if target != Overlay::Quick {
            panels::pin_power_menu(false, None);
        }
        if target != Overlay::Apps {
            self.launcher_typing = false;
            self.launcher_query.clear();
        }
        if target != Overlay::None {
            self.close_popups();
        }
        let now = crate::time::monotonic_nanoseconds();
        if target != Overlay::None && self.overlay != target {
            self.hover_prev = usize::MAX;
            self.hover_index = usize::MAX;
            self.overlay_open_at_ns = now;
            if self.overlay_closing != target || self.overlay_motion.settled(now) {
                self.overlay_motion = motion::Motion::at(0);
            }
            let spring = if target == Overlay::Quick {
                motion::QUICK_SETTINGS
            } else {
                motion::SNAPPY
            };
            self.overlay_motion.aim(1_000, spring, now);
            self.motion_until_ns = self
                .motion_until_ns
                .max(now.saturating_add(MOTION_SETTLE_NS));
        }
        if target == Overlay::None && self.overlay != Overlay::None {
            // The launcher's highlight must not move on to the dock.
            self.focus_visible = false;
            self.overlay_closing = self.overlay;
            self.overlay_close_at_ns = now;
            self.overlay_motion.aim(0, motion::SETTLE, now);
            self.motion_until_ns = self
                .motion_until_ns
                .max(now.saturating_add(MOTION_SETTLE_NS));
        }
        self.overlay = target;
    }

    /// Closes the small panels (search, notifications, clipboard, menus) so
    /// only the one being opened is on screen.
    fn close_popups(&mut self) {
        self.close_search();
        self.close_aero();
        if self.notif_open {
            self.toggle_notify_center();
        }
        if self.clip_open {
            self.clip_open = false;
            self.clip_at_ns = crate::time::monotonic_nanoseconds();
        }
        self.menu_open = false;
        self.parcel_open = false;
        self.ctx_open = false;
    }

    /// Typing into the launcher's search pill.
    fn launcher_search_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        match key {
            DesktopKey::Character(ch) => {
                let mut bytes = [0u8; 4];
                let _ = self
                    .launcher_query
                    .push_str_checked(ch.encode_utf8(&mut bytes));
            }
            DesktopKey::Backspace => {
                let _ = self.launcher_query.backspace();
            }
            DesktopKey::Escape => {
                if self.launcher_query.as_str().is_empty() {
                    self.launcher_typing = false;
                    self.set_overlay(Overlay::None);
                } else {
                    self.launcher_query.clear();
                }
            }
            DesktopKey::Activate => {
                let mut shown = [0; LAUNCHER_PAGE];
                if launcher_shown(self, &mut shown) > 0 {
                    self.set_overlay(Overlay::None);
                    self.launch_entry(shown[0]);
                }
            }
            _ => return None,
        }
        Some(DesktopAction::Redraw)
    }

    /// Whether something on screen is waiting for typed text.
    fn text_input_active(&self) -> bool {
        self.search_open
            || self.secret.is_some()
            || self.aero_open
            || (self.app == DesktopApp::Browser && self.url_active)
            || (self.app == DesktopApp::Store
                && self.overlay == Overlay::None
                && crate::store::get().detail.is_none())
            || self.app == DesktopApp::Terminal
            || (self.app == DesktopApp::Files
                && (self.files_mode != FilesMode::Browsing
                    || self.files_searching
                    || self.files_path_editing))
            || self.overlay == Overlay::Apps
            || (self.app == DesktopApp::Settings
                && self.settings_page == 0
                && self.wifi_choice.is_some())
            || (self.app == DesktopApp::Notes && self.notes_mode != NotesMode::List)
            || (self.screen == Screen::Desktop && icons::get().renaming.is_some())
            || (self.app == DesktopApp::Photos && self.photo_renaming)
            || self.web_typing()
            || matches!(
                self.screen,
                Screen::Keyboard
                    | Screen::Username
                    | Screen::Password
                    | Screen::Confirm
                    | Screen::Login
            )
    }

    /// Whether the touch keyboard should be up: text is wanted, and in the
    /// store only once its search field was tapped.
    fn osk_wanted(&self) -> bool {
        self.text_input_active()
            && (self.app != DesktopApp::Store || self.store_search_focus)
            && (self.overlay != Overlay::Apps || self.launcher_typing)
    }

    fn osk_hit(&self, point: Point) -> Option<OskKey> {
        let (keys, count) = osk_keys(self.osk_symbols);
        keys[..count]
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .map(|(_, key)| *key)
    }

    /// Queue a key as if it had been typed on a keyboard, so every text field
    /// (and the Linux guest) handles it the way it handles real keys.
    fn osk_tap(&mut self, code: u8, shift: bool) {
        if shift {
            keyboard::push_scancodes(&[0x2a, code, code | 0x80, 0xaa]);
            self.osk_pending += 4;
        } else {
            keyboard::push_scancodes(&[code, code | 0x80]);
            self.osk_pending += 2;
        }
    }

    fn osk_type_char(&mut self, wanted: u8) {
        for code in 0x02..=0x35u8 {
            for shift in [false, true] {
                if shell::scancode_character(code, shift, false) == Some(wanted) {
                    self.osk_tap(code, shift);
                    return;
                }
            }
        }
    }

    fn osk_press(&mut self, key: OskKey) {
        match key {
            OskKey::Char(byte) => {
                let byte = if self.osk_shift && byte.is_ascii_lowercase() {
                    byte.to_ascii_uppercase()
                } else {
                    byte
                };
                self.osk_type_char(byte);
                self.osk_shift = false;
            }
            OskKey::Shift => self.osk_shift = !self.osk_shift,
            OskKey::Backspace => self.osk_tap(0x0e, false),
            OskKey::Symbols => self.osk_symbols = !self.osk_symbols,
            OskKey::Space => self.osk_tap(0x39, false),
            OskKey::Enter => self.osk_tap(0x1c, false),
            OskKey::Hide => self.osk_dismissed = true,
        }
    }

    fn set_screen(&mut self, target: Screen) {
        if target == Screen::Desktop {
            self.session_used = true;
        } else {
            // Locked folders close again with the session.
            self.files_unlocked.clear();
        }
        if self.screen != target {
            self.reveal_password = false;
            let now = crate::time::monotonic_nanoseconds();
            self.screen_transition_at_ns = now;
            self.motion_until_ns = self
                .motion_until_ns
                .max(now.saturating_add(SCREEN_TRANSITION_NS));
            if self.screen == Screen::Lock && target == Screen::Login {
                self.motion_until_ns = self
                    .motion_until_ns
                    .max(now.saturating_add(LOCK_LOGIN_SCROLL_NS));
            }
            if target == Screen::Desktop {
                self.dock_entrance_at_ns = now;
                let last_start = (DOCK_BUTTONS.len() as u64 - 1) * DOCK_FALL_STAGGER_NS;
                self.motion_until_ns = self
                    .motion_until_ns
                    .max(now.saturating_add(last_start + DOCK_FALL_NS));
            }
            self.previous_screen = self.screen;
        }
        self.screen = target;
    }

    fn handle(&mut self, key: DesktopKey) -> DesktopAction {
        if self.screen == Screen::Desktop
            && let Some(action) = self.desk_rename_key(key)
        {
            return action;
        }
        if self.screen == Screen::Desktop
            && self.overlay == Overlay::None
            && let Some(action) = self.photos_key(key).or_else(|| self.web_key(key))
        {
            return action;
        }
        if self.overlay == Overlay::Apps
            && !self.ctx_open
            && let DesktopKey::Character(ch) = key
            && ch != ' '
        {
            self.launcher_typing = true;
        }
        if self.overlay == Overlay::Apps
            && self.launcher_typing
            && !self.ctx_open
            && let Some(action) = self.launcher_search_key(key)
        {
            return action;
        }
        match key {
            DesktopKey::VolumeUp => {
                self.volume_step(6);
                return DesktopAction::Redraw;
            }
            DesktopKey::VolumeDown => {
                self.volume_step(-6);
                return DesktopAction::Redraw;
            }
            DesktopKey::Mute => {
                self.toggle_mute();
                return DesktopAction::Redraw;
            }
            DesktopKey::PlayPause => {
                self.music_toggle();
                return DesktopAction::Redraw;
            }
            DesktopKey::NextTrack => {
                self.music_skip(1);
                return DesktopAction::Redraw;
            }
            DesktopKey::PrevTrack => {
                self.music_skip(-1);
                return DesktopAction::Redraw;
            }
            DesktopKey::BrightnessUp => {
                self.brightness_step(8);
                return DesktopAction::Redraw;
            }
            DesktopKey::BrightnessDown => {
                self.brightness_step(-8);
                return DesktopAction::Redraw;
            }
            _ => {}
        }
        if let Some(action) = self.power_key(key) {
            return action;
        }
        if self.screen == Screen::Desktop {
            let now = crate::time::monotonic_nanoseconds();
            if let Some(action) = self.snip_key(key, now) {
                return action;
            }
            if let Some(action) = self.permission_key(key, now) {
                return action;
            }
            if let Some(action) = self.secret_key(key) {
                return action;
            }
            if let Some(action) = self.tasks_key(key, now) {
                return action;
            }
            if self.usb_confirm.is_some() {
                return self.usb_confirm_key(key);
            }
            if self.clash.is_some() {
                return self.clash_key(key);
            }
            if let Some(action) = self.backgrounds_key(key) {
                return action;
            }
            if let Some(action) = self.aero_key(key) {
                return action;
            }
            if let Some(action) = self.search_key(key) {
                return action;
            }
            if let Some(action) = self.notify_key(key) {
                return action;
            }
            if let Some(action) = self.context_key(key) {
                return action;
            }
            if let Some(action) = self.menu_key(key) {
                return action;
            }
            if let Some(action) = self.quick_key(key) {
                return action;
            }
        }
        if self.screen == Screen::Login && self.reset_open {
            return self.reset_key(key);
        }
        if self.screen == Screen::Login {
            return match key {
                DesktopKey::Down => {
                    self.reset_open = true;
                    self.reset_focus = 0;
                    DesktopAction::Redraw
                }
                // Escape only clears what was typed; it never unlocks.
                DesktopKey::Escape => {
                    self.wipe_login();
                    DesktopAction::Redraw
                }
                DesktopKey::Activate => self.try_login(),
                DesktopKey::Backspace => {
                    self.login_len = self.login_len.saturating_sub(1);
                    DesktopAction::Redraw
                }
                DesktopKey::Up => {
                    self.reveal_password = !self.reveal_password;
                    DesktopAction::Redraw
                }
                DesktopKey::Character(ch) => {
                    if ch.is_ascii() && self.push_login_byte(ch as u8) {
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    }
                }
                _ => DesktopAction::Idle,
            };
        }
        if self.app == DesktopApp::Settings
            && self.overlay == Overlay::None
            && self.screen == Screen::Desktop
            && let Some(action) = self.settings_key(key)
        {
            return action;
        }
        if self.app == DesktopApp::Files
            && self.overlay == Overlay::None
            && self.screen == Screen::Desktop
            && self.files_mode == FilesMode::Browsing
            && let Some(action) = self.files_key(key)
        {
            return action;
        }
        if self.app == DesktopApp::Notes
            && self.overlay == Overlay::None
            && self.screen == Screen::Desktop
            && self.notes_mode == NotesMode::List
            && let Some(action) = self.notes_list_key(key)
        {
            return action;
        }
        if self.app == DesktopApp::Trash
            && self.overlay == Overlay::None
            && self.screen == Screen::Desktop
            && let Some(action) = self.trash_key(key)
        {
            return action;
        }
        if self.app == DesktopApp::Files && self.files_mode == FilesMode::Unlocking {
            return self.files_unlock_key(key);
        }
        if self.app == DesktopApp::Files && self.files_mode == FilesMode::Renaming {
            return match key {
                // The item keeps the name it has (a new one its default).
                DesktopKey::Escape => {
                    self.files_mode = FilesMode::Browsing;
                    self.name_input.clear();
                    self.name_select = false;
                    self.name_tail = 0;
                    DesktopAction::Redraw
                }
                DesktopKey::Activate => {
                    let mut name: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
                    let _ = name.push_str_checked(self.name_input.as_str());
                    self.name_input.clear();
                    self.name_select = false;
                    self.name_tail = 0;
                    self.files_mode = FilesMode::Browsing;
                    self.files_rename_selected(name.as_str());
                    DesktopAction::Redraw
                }
                DesktopKey::Backspace => {
                    if self.name_select {
                        self.name_select = false;
                        self.name_replace_stem(None);
                    } else {
                        self.name_backspace();
                    }
                    DesktopAction::Redraw
                }
                DesktopKey::Left | DesktopKey::Right => {
                    self.name_move_caret(key == DesktopKey::Left);
                    DesktopAction::Redraw
                }
                DesktopKey::Character(ch) => {
                    let short = short_names_only(self.files_path.as_str());
                    if self.type_name_char(ch, short) {
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    }
                }
                _ => DesktopAction::Idle,
            };
        }
        if self.app == DesktopApp::Notes && self.notes_mode == NotesMode::Naming {
            return match key {
                DesktopKey::Escape => {
                    self.notes_mode = NotesMode::List;
                    self.name_input.clear();
                    DesktopAction::Redraw
                }
                DesktopKey::Activate => {
                    let mut name: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
                    let _ = name.push_str_checked(self.name_input.as_str());
                    self.name_input.clear();
                    self.notes_start_new(name.as_str());
                    DesktopAction::Redraw
                }
                DesktopKey::Backspace => {
                    self.name_input.backspace();
                    DesktopAction::Redraw
                }
                DesktopKey::Character(ch) => {
                    if self.push_name_char(ch, false) {
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    }
                }
                _ => DesktopAction::Idle,
            };
        }
        if self.app == DesktopApp::Notes && self.notes_mode == NotesMode::Editing {
            return match key {
                DesktopKey::Escape => {
                    self.notes_save();
                    DesktopAction::Redraw
                }
                DesktopKey::Activate => {
                    if !self.notes_content.push_byte(b'\n') {
                        self.notes_set_status(NOTE_FULL);
                    }
                    DesktopAction::Redraw
                }
                DesktopKey::Backspace => {
                    self.notes_content.backspace();
                    DesktopAction::Redraw
                }
                DesktopKey::Tab => {
                    let Some((start, end, fix, len)) = notes_spell_fix(self.notes_content.as_str())
                    else {
                        return DesktopAction::Idle;
                    };
                    let old = self.notes_content;
                    let mut fixed: shell::Text<NOTE_MAX_BYTES> = shell::Text::new();
                    let ok = fixed.push_str_checked(&old.as_str()[..start])
                        && fixed.push_str_checked(core::str::from_utf8(&fix[..len]).unwrap_or(""))
                        && fixed.push_str_checked(&old.as_str()[end..]);
                    if ok {
                        self.notes_content = fixed;
                    }
                    DesktopAction::Redraw
                }
                DesktopKey::Character(ch) => {
                    if self.push_notes_char(ch) {
                        DesktopAction::Redraw
                    } else if self.notes_content.as_str().len() + ch.len_utf8() > NOTE_MAX_BYTES {
                        self.notes_set_status(NOTE_FULL);
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    }
                }
                _ => DesktopAction::Idle,
            };
        }
        if self.screen != Screen::Desktop {
            // Setup cannot be skipped and hotkeys do nothing until the
            // account exists and the user has signed in.
            if self.screen == Screen::Lock {
                // Any key wakes the lock screen to the sign-in prompt; a
                // character that does it is the start of the password, not
                // lost (people type straight away).
                self.set_screen(Screen::Login);
                if let DesktopKey::Character(ch) = key
                    && ch.is_ascii()
                {
                    let _ = self.push_login_byte(ch as u8);
                }
                return DesktopAction::Redraw;
            }
            if self.screen == Screen::Keyboard {
                match key {
                    DesktopKey::Up => return self.keyboard_move(-1),
                    DesktopKey::Down => return self.keyboard_move(1),
                    DesktopKey::Character(ch) => {
                        return if ch.is_ascii() {
                            self.keyboard_type(ch as u8)
                        } else {
                            DesktopAction::Idle
                        };
                    }
                    DesktopKey::Backspace => {
                        self.kb_search_len = self.kb_search_len.saturating_sub(1);
                        self.keyboard_refilter();
                        return DesktopAction::Redraw;
                    }
                    DesktopKey::Escape => {
                        self.kb_search_len = 0;
                        self.keyboard_refilter();
                        return DesktopAction::Redraw;
                    }
                    DesktopKey::Tab | DesktopKey::Right => return DesktopAction::Idle,
                    _ => {}
                }
            }
            return match key {
                DesktopKey::Escape => {
                    self.wipe_setup_field();
                    DesktopAction::Redraw
                }
                DesktopKey::Character(ch) => {
                    let pushed = if ch.is_ascii() {
                        match self.screen {
                            Screen::Username => self.push_username_byte(ch as u8),
                            Screen::Password => self.push_setup_password_byte(ch as u8),
                            Screen::Confirm => self.push_confirm_byte(ch as u8),
                            _ => false,
                        }
                    } else {
                        false
                    };
                    if pushed {
                        self.setup_error = "";
                        self.setup_typed_ns = crate::time::monotonic_nanoseconds();
                        self.motion_until_ns =
                            self.motion_until_ns.max(self.setup_typed_ns + 300_000_000);
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    }
                }
                DesktopKey::Backspace => {
                    match self.screen {
                        Screen::Username => self.username_len = self.username_len.saturating_sub(1),
                        Screen::Password => {
                            self.setup_password_len = self.setup_password_len.saturating_sub(1);
                            self.setup_password_input[self.setup_password_len] = 0;
                        }
                        Screen::Confirm => {
                            self.confirm_len = self.confirm_len.saturating_sub(1);
                            self.confirm_input[self.confirm_len] = 0;
                        }
                        _ => {}
                    }
                    self.setup_error = "";
                    DesktopAction::Redraw
                }
                DesktopKey::Up if matches!(self.screen, Screen::Password | Screen::Confirm) => {
                    self.reveal_password = !self.reveal_password;
                    DesktopAction::Redraw
                }
                DesktopKey::Activate | DesktopKey::Tab | DesktopKey::Right | DesktopKey::Down => {
                    self.advance_setup()
                }
                _ => DesktopAction::Idle,
            };
        }
        if self.app == DesktopApp::Browser && self.overlay == Overlay::None && !self.url_active {
            let now = crate::time::monotonic_nanoseconds();
            let web = crate::web::get();
            match key {
                DesktopKey::Up => {
                    web.scroll_by(-3, BROWSER_VISIBLE_LINES);
                    return DesktopAction::Redraw;
                }
                DesktopKey::Down => {
                    web.scroll_by(3, BROWSER_VISIBLE_LINES);
                    return DesktopAction::Redraw;
                }
                DesktopKey::Left => {
                    web.back(now);
                    return DesktopAction::Redraw;
                }
                DesktopKey::Right => {
                    web.forward(now);
                    return DesktopAction::Redraw;
                }
                _ => {}
            }
        }
        if self.app == DesktopApp::Store && self.overlay == Overlay::None {
            let store = crate::store::get();
            if store.command_open {
                let changed = match key {
                    DesktopKey::Escape => {
                        store.set_command_open(false);
                        true
                    }
                    DesktopKey::Backspace => store.pop_command(),
                    DesktopKey::Character(ch) => ch.is_ascii() && store.push_command(ch as u8),
                    DesktopKey::Activate => {
                        self.store_run_command();
                        true
                    }
                    _ => false,
                };
                return if changed {
                    DesktopAction::Redraw
                } else {
                    DesktopAction::Idle
                };
            }
            match key {
                DesktopKey::Escape if store.detail.is_some() => {
                    store.detail = None;
                    return DesktopAction::Redraw;
                }
                DesktopKey::Escape if !store.query().is_empty() => {
                    while store.pop_query() {}
                    return DesktopAction::Redraw;
                }
                DesktopKey::Backspace => {
                    return if store.detail.is_none() && store.pop_query() {
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    };
                }
                DesktopKey::Character(ch) => {
                    return if ch.is_ascii() && store.detail.is_none() && store.push_query(ch as u8)
                    {
                        DesktopAction::Redraw
                    } else {
                        DesktopAction::Idle
                    };
                }
                DesktopKey::Up => {
                    store.scroll_rows(-1);
                    return DesktopAction::Redraw;
                }
                DesktopKey::Down => {
                    store.scroll_rows(1);
                    return DesktopAction::Redraw;
                }
                DesktopKey::Tab => {
                    use crate::store::StoreTab;
                    let next = match store.tab {
                        StoreTab::Trending => StoreTab::Popular,
                        StoreTab::Popular => StoreTab::New,
                        StoreTab::New => StoreTab::Updated,
                        StoreTab::Updated => StoreTab::Installed,
                        StoreTab::Installed => StoreTab::Trending,
                    };
                    store.switch_tab(next);
                    return DesktopAction::Redraw;
                }
                // A command typed into Search goes to the package-manager box.
                DesktopKey::Activate
                    if store.detail.is_none()
                        && [
                            "sudo ", "apt ", "pip ", "pipx ", "flatpak ", "pacman ", "yay ",
                        ]
                        .iter()
                        .any(|start| store.query().starts_with(start)) =>
                {
                    let mut typed: shell::Text<{ crate::store::QUERY_MAX }> = shell::Text::new();
                    typed.push_str_checked(store.query());
                    while store.pop_query() {}
                    store.set_command_open(true);
                    for byte in typed.as_str().bytes() {
                        store.push_command(byte);
                    }
                    return DesktopAction::Redraw;
                }
                DesktopKey::Activate => {
                    let target = store.detail.or_else(|| store.shown_index(0));
                    if let Some(index) = target {
                        if store.detail.is_some() {
                            self.store_primary(index);
                        } else {
                            self.store_open(index);
                        }
                    }
                    return DesktopAction::Redraw;
                }
                _ => {}
            }
        }
        if let Some(action) = self.desk_key(key) {
            return action;
        }
        match key {
            DesktopKey::Power => self.open_power_menu(),
            DesktopKey::Search => self.open_search(),
            DesktopKey::BrightnessUp | DesktopKey::BrightnessDown => return DesktopAction::Idle,
            DesktopKey::Apps => {
                self.set_overlay(if self.overlay == Overlay::Apps {
                    Overlay::None
                } else {
                    Overlay::Apps
                });
                self.focus_visible = true;
            }
            DesktopKey::Backspace => {
                if self.app == DesktopApp::Browser && self.url_active {
                    self.url_len = self.url_len.saturating_sub(1);
                    return DesktopAction::Redraw;
                }
                return DesktopAction::Idle;
            }
            DesktopKey::Delete if self.overlay == Overlay::Apps => {
                let mut shown = [0; LAUNCHER_PAGE];
                let count = launcher_shown(self, &mut shown);
                let focused = shown[..count]
                    .iter()
                    .position(|&index| index == self.app_focus);
                let Some(slot) = focused.or((count > 0).then_some(0)) else {
                    return DesktopAction::Idle;
                };
                self.app_focus = shown[slot];
                let tile = launcher_tile(slot);
                self.open_app_menu(Point::new(
                    tile.x + tile.width / 2,
                    tile.y + tile.height / 2,
                ));
            }
            DesktopKey::VolumeUp
            | DesktopKey::VolumeDown
            | DesktopKey::Mute
            | DesktopKey::PlayPause
            | DesktopKey::NextTrack
            | DesktopKey::PrevTrack
            | DesktopKey::Delete
            | DesktopKey::Rename
            | DesktopKey::Home
            | DesktopKey::End => return DesktopAction::Idle,
            DesktopKey::Character(ch) => {
                if self.app == DesktopApp::Browser
                    && self.url_active
                    && ch.is_ascii()
                    && self.push_url_byte(ch as u8)
                {
                    return DesktopAction::Redraw;
                }
                return DesktopAction::Idle;
            }
            DesktopKey::Escape => {
                if self.app == DesktopApp::Browser && self.url_active {
                    self.url_active = false;
                    if self.browser_phase == BrowserPhase::Editing {
                        self.set_app(DesktopApp::None);
                    }
                    return DesktopAction::Redraw;
                }
                if self.overlay != Overlay::None {
                    self.set_overlay(Overlay::None);
                } else {
                    self.set_app(DesktopApp::None);
                    self.promote_behind();
                }
            }
            DesktopKey::Tab | DesktopKey::Right => {
                if self.app == DesktopApp::Browser && self.url_active {
                    if key == DesktopKey::Tab {
                        self.url_active = false;
                    }
                    return DesktopAction::Redraw;
                }
                self.focus_visible = true;
                if self.overlay == Overlay::Apps {
                    let len = launcher_visible_len().max(1);
                    self.app_focus = launcher_at((launcher_slot_of(self.app_focus) + 1) % len);
                } else {
                    self.dock_focus = (self.dock_focus + 1) % DOCK_BUTTONS.len();
                }
            }
            DesktopKey::Left => {
                self.focus_visible = true;
                if self.overlay == Overlay::Apps {
                    let len = launcher_visible_len().max(1);
                    self.app_focus =
                        launcher_at((launcher_slot_of(self.app_focus) + len - 1) % len);
                } else {
                    self.dock_focus =
                        (self.dock_focus + DOCK_BUTTONS.len() - 1) % DOCK_BUTTONS.len();
                }
            }
            DesktopKey::Down => {
                self.focus_visible = true;
                if self.overlay == Overlay::Apps {
                    let last = launcher_visible_len().saturating_sub(1);
                    self.app_focus = launcher_at(
                        (launcher_slot_of(self.app_focus) + LAUNCHER_COLUMNS).min(last),
                    );
                }
            }
            DesktopKey::Up => {
                self.focus_visible = true;
                if self.overlay == Overlay::Apps {
                    self.app_focus = launcher_at(
                        launcher_slot_of(self.app_focus).saturating_sub(LAUNCHER_COLUMNS),
                    );
                }
            }
            DesktopKey::Activate => {
                if self.app == DesktopApp::Browser && self.overlay == Overlay::None {
                    if self.url_active {
                        self.submit_url();
                    } else {
                        self.url_active = true;
                        self.browser_phase = BrowserPhase::Editing;
                    }
                    return DesktopAction::Redraw;
                }
                if self.overlay == Overlay::Apps {
                    self.set_overlay(Overlay::None);
                    self.launch_entry(self.app_focus);
                } else if self.overlay == Overlay::Quick {
                    self.wifi = !self.wifi;
                } else if self.focus_visible {
                    self.activate_dock();
                } else {
                    return DesktopAction::Idle;
                }
            }
        }
        DesktopAction::Redraw
    }

    /// Opens launcher tile `index`.
    fn launch_entry(&mut self, index: usize) {
        match index {
            0 => self.set_app(DesktopApp::Terminal),
            1 => self.open_files(),
            2 => self.open_browser(),
            3 => self.open_notes(),
            4 => self.set_app(DesktopApp::Settings),
            5 => self.open_store(),
            6 => self.open_trash(),
            7 => self.open_linux_desktop(),
            _ => self.show_or_start(index),
        }
    }

    /// A Linux app that is running shows its windows; its menu starts it once
    /// more.
    fn show_or_start(&mut self, index: usize) {
        if index == LAUNCHER_BROWSER && crate::svm::linux_agent_ready() {
            return self.web_open();
        }
        let open = panels::linux_windows_of(index);
        if open[0].is_none() {
            return self.start_linux_app(index);
        }
        for id in open.into_iter().flatten() {
            self.show_linux_window(id);
        }
    }

    fn start_linux_app(&mut self, index: usize) {
        if linux_app_of(index).is_some_and(|app| crate::store::get().launch(app)) {
            self.await_linux_app();
        }
    }

    /// Opens `address` in a new tab of the browser. False
    /// when that browser is not there.
    fn open_page(&mut self, address: &str) -> bool {
        if web_entry().is_none() || !crate::svm::linux_agent_ready() {
            return false;
        }
        self.web_page(address);
        true
    }

    /// Launches the dock slot that has focus (Enter, or a click on its icon).
    fn activate_dock(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        self.dock_press_ns[self.dock_focus] = now;
        self.dock_release_ns[self.dock_focus] = now.saturating_add(DOCK_HOLD_NS);
        self.motion_until_ns = self.motion_until_ns.max(
            now.saturating_add(DOCK_HOLD_NS)
                .saturating_add(button::RELEASE_NS),
        );
        match self.dock_focus {
            0 => self.set_overlay(Overlay::Apps),
            1 => self.set_app(DesktopApp::Terminal),
            2 => self.set_app(DesktopApp::Settings),
            3 => self.open_files(),
            4 => self.open_browser(),
            5 => self.open_notes(),
            6 => self.open_store(),
            7 => self.open_linux_desktop(),
            _ => self.open_trash(),
        }
    }

    fn click(&mut self, point: Point) -> DesktopAction {
        if self.osk_open {
            if let Some(key) = self.osk_hit(point) {
                self.osk_press(key);
                return DesktopAction::Redraw;
            }
            if osk_rect().contains(point) {
                return DesktopAction::Idle;
            }
        }
        if let Some(action) = self.power_click(point) {
            return action;
        }
        if self.screen == Screen::Desktop {
            let now = crate::time::monotonic_nanoseconds();
            if let Some(action) = self.permission_click(point, now) {
                return action;
            }
            if let Some(action) = self.secret_click(point) {
                return action;
            }
            if let Some(action) = self.tasks_click(point, now) {
                return action;
            }
            let pill = Rect::new(DESIGN_WIDTH / 2 - 96, file_work_top(self, now), 192, 38);
            if pill.contains(point) && jobs::pill_shown(now) {
                jobs::stop();
                return DesktopAction::Redraw;
            }
            if self.usb_confirm.is_some() {
                return self.usb_confirm_click(point);
            }
            if self.clash.is_some() {
                return self.clash_click(point);
            }
            if let Some(action) = self.backgrounds_click(point) {
                return action;
            }
            if let Some(action) = self.switcher_click(point) {
                return action;
            }
            if let Some(action) = self.aero_click(point) {
                return action;
            }
            if let Some(action) = self.search_click(point) {
                return action;
            }
            if let Some(action) = self.notify_click(point) {
                return action;
            }
            if let Some(action) = self.context_click(point) {
                return action;
            }
            if let Some(action) = self.menu_click(point) {
                return action;
            }
        }
        if let Some(action) = self.music_hub_click(point) {
            return action;
        }
        self.music_click_away();
        if self.screen == Screen::Login && self.reset_open {
            return self.reset_click(point);
        }
        if self.screen == Screen::Login {
            if self.reset_link_shown() && flow::RESET_LINK.contains(point) {
                self.reset_open = true;
                self.reset_focus = 0;
                return DesktopAction::Redraw;
            }
            return DesktopAction::Idle;
        }
        if self.screen != Screen::Desktop {
            if self.screen == Screen::Lock {
                self.set_screen(Screen::Login);
                return DesktopAction::Redraw;
            }
            return self.setup_click(point);
        }
        if self.overlay == Overlay::None {
            let in_front =
                self.app != DesktopApp::None && window_base_rect(self.app).contains(point);
            if !in_front
                && let Some(app) =
                    self.behind.iter().copied().find(|app| {
                        *app != DesktopApp::None && window_base_rect(*app).contains(point)
                    })
            {
                self.focus_window(app);
                self.start_window_drag(point);
                return DesktopAction::Redraw;
            }
            if in_front && self.start_window_drag(point) {
                return DesktopAction::Redraw;
            }
        }
        // Items on the desktop itself, where no window covers it.
        if self.overlay == Overlay::None
            && point.y < DESK_BOTTOM
            && !(self.app != DesktopApp::None && window_base_rect(self.app).contains(point))
            && !self
                .behind
                .iter()
                .any(|app| *app != DesktopApp::None && window_base_rect(*app).contains(point))
            && let Some(action) = self.desk_click(point)
        {
            return action;
        }
        if self.app != DesktopApp::None && self.overlay == Overlay::None {
            let base = window_base_rect(self.app);
            let (minimize, maximize, close) = window_control_rects(self.app, base);
            let tab = terminal_tab(base);
            let shown = window_controls_shown(crate::time::monotonic_nanoseconds());
            let (minimize, maximize, close) = if shown {
                (minimize, maximize, close)
            } else {
                let none = Rect::new(-1000, -1000, 0, 0);
                (none, none, none)
            };
            if close.contains(point)
                || self.app == DesktopApp::Terminal
                    && Rect::new(tab.right() - 24, tab.y, 24, tab.height).contains(point)
            {
                self.app_close();
                return DesktopAction::Redraw;
            }
            if minimize.contains(point) {
                // Minimize hides the window; its state is kept for next time.
                self.set_app(DesktopApp::None);
                self.promote_behind();
                return DesktopAction::Redraw;
            }
            if maximize.contains(point) {
                self.toggle_maximize();
                return DesktopAction::Redraw;
            }
        }
        if self.overlay == Overlay::None
            && let Some(action) = self.photos_click(point).or_else(|| self.web_click(point))
        {
            return action;
        }
        if self.app == DesktopApp::Settings
            && self.overlay == Overlay::None
            && let Some(action) = self.settings_click(point)
        {
            return action;
        }
        if self.app == DesktopApp::Browser
            && self.overlay == Overlay::None
            && let Some(action) = self.browser_click(point)
        {
            return action;
        }
        if self.app == DesktopApp::Store
            && self.overlay == Overlay::None
            && let Some(action) = self.store_click(point)
        {
            return action;
        }
        if self.app == DesktopApp::Files
            && self.overlay == Overlay::None
            && self.files_mode == FilesMode::Browsing
        {
            let base = window_base_rect(DesktopApp::Files);
            let parts = files_layout(base);
            for (bounds, place) in files_sidebar_rows(base) {
                if bounds.contains(point) && files_place_shown(self, place) {
                    self.files_go(place);
                    return DesktopAction::Redraw;
                }
            }
            if parts.path.contains(point) {
                // The path bar takes typing: Enter goes there.
                self.files_path_editing = true;
                self.files_path_fresh = true;
                self.files_searching = false;
                self.files_path_input = self.files_path;
                return DesktopAction::Redraw;
            }
            self.files_path_editing = false;
            if parts.search.contains(point) {
                self.files_searching = true;
                return DesktopAction::Redraw;
            }
            self.files_searching = false;
            if parts.back.contains(point) {
                self.files_up();
                return DesktopAction::Redraw;
            }
            if parts.buttons[0].contains(point) {
                self.files_create_new(true);
                return DesktopAction::Redraw;
            }
            if parts.buttons[1].contains(point) {
                self.files_create_new(false);
                return DesktopAction::Redraw;
            }
            if parts.buttons[2].contains(point) {
                self.files_begin_rename();
                return DesktopAction::Redraw;
            }
            if parts.buttons[3].contains(point) {
                self.files_delete_selected();
                return DesktopAction::Redraw;
            }
            if parts.grid.contains(point) {
                return self.files_press(point);
            }
        }
        if self.app == DesktopApp::Notes && self.overlay == Overlay::None {
            let base = window_base_rect(DesktopApp::Notes);
            let content_x = base.x + 14;
            let content_y = base.y + 64;
            let content_right = base.x + base.width - 14;
            if self.notes_mode == NotesMode::Editing {
                if notes_save_button(base).contains(point) {
                    self.notes_save();
                    return DesktopAction::Redraw;
                }
            } else if self.notes_mode == NotesMode::List {
                if Rect::new(content_x, content_y, content_right - content_x, 28).contains(point) {
                    self.notes_mode = NotesMode::Naming;
                    self.name_input.clear();
                    return DesktopAction::Redraw;
                }
                if let Some((index, close)) = self.notes_item_at(point) {
                    let name = self.notes_entries[index].name();
                    if close {
                        self.notes_delete(name.as_str());
                    } else {
                        self.notes_open(name.as_str());
                    }
                    return DesktopAction::Redraw;
                }
            }
        }
        if self.app == DesktopApp::Trash && self.overlay == Overlay::None && self.trash_click(point)
        {
            return DesktopAction::Redraw;
        }
        if dock_clock().contains(point) && self.overlay == Overlay::None {
            self.set_overlay(Overlay::Quick);
            return DesktopAction::Redraw;
        }
        if self.overlay != Overlay::None {
            // The dock stays clickable while a panel is open.
            for index in 0..DOCK_BUTTONS.len() {
                let bounds = dock_icon_rect(index);
                if !bounds.contains(point) {
                    continue;
                }
                let toggles_open_panel = (index == 0 && self.overlay == Overlay::Apps)
                    || (index == 2 && self.overlay == Overlay::Quick);
                if toggles_open_panel {
                    self.set_overlay(Overlay::None);
                    return DesktopAction::Redraw;
                }
                self.dock_focus = index;
                self.focus_visible = false;
                self.set_overlay(Overlay::None);
                self.activate_dock();
                return DesktopAction::Redraw;
            }
            if let Some(action) = self.pinned_click(point) {
                return action;
            }
        }
        if self.overlay == Overlay::Apps {
            let mut shown = [0; LAUNCHER_PAGE];
            let count = launcher_shown(self, &mut shown);
            for (slot, &index) in shown[..count].iter().enumerate() {
                let bounds = launcher_tile(slot);
                if bounds.contains(point) {
                    self.app_focus = index;
                    self.focus_visible = true;
                    return self.handle(DesktopKey::Activate);
                }
            }
            for page in 0..launcher_pages() {
                if launcher_dot(page).expand(5).contains(point) {
                    self.app_focus = launcher_at(page * LAUNCHER_PAGE);
                    return DesktopAction::Redraw;
                }
            }
            if LAUNCHER_SEARCH.contains(point) {
                self.launcher_typing = true;
                return DesktopAction::Redraw;
            }
            // Clicking anywhere else closes it.
            self.set_overlay(Overlay::None);
            return DesktopAction::Redraw;
        }
        if self.overlay == Overlay::Quick {
            if panels::QUICK_PANEL.contains(point)
                || (panels::power_menu_open() && panels::power_menu_zone().contains(point))
            {
                return self.quick_click(point);
            }
            self.set_overlay(Overlay::None);
            return DesktopAction::Redraw;
        }
        for index in 0..DOCK_BUTTONS.len() {
            let bounds = dock_icon_rect(index);
            if bounds.contains(point) {
                self.dock_focus = index;
                self.focus_visible = false;
                self.set_overlay(Overlay::None);
                self.activate_dock();
                return DesktopAction::Redraw;
            }
        }
        self.pinned_click(point).unwrap_or(DesktopAction::Idle)
    }

    /// A click on an app kept in the dock starts it.
    fn pinned_click(&mut self, point: Point) -> Option<DesktopAction> {
        let mut pinned = [0; crate::settings::DOCK_MAX];
        let count = dock_pinned(&mut pinned);
        let slot = (0..count).find(|&slot| dock_pinned_rect(slot).contains(point))?;
        self.set_overlay(Overlay::None);
        let now = crate::time::monotonic_nanoseconds();
        let place = DOCK_BUTTONS.len() + slot;
        self.dock_press_ns[place] = now;
        self.dock_release_ns[place] = now.saturating_add(DOCK_HOLD_NS);
        self.launch_entry(pinned[slot]);
        Some(DesktopAction::Redraw)
    }

    /// The address the user sees (typed text or the loaded page's).
    fn browser_click(&mut self, point: Point) -> Option<DesktopAction> {
        let base = window_base_rect(DesktopApp::Browser);
        let now = crate::time::monotonic_nanoseconds();
        let web = crate::web::get();
        if self.browser_shield_open {
            if BROWSER_ADBLOCK_POWER.contains(point) {
                self.adblock_off = !self.adblock_off;
            } else if !BROWSER_ADBLOCK.contains(point) {
                self.browser_shield_open = false;
            }
            return Some(DesktopAction::Redraw);
        }
        if BROWSER_SHIELD.contains(point) {
            self.browser_shield_open = true;
            return Some(DesktopAction::Redraw);
        }
        if BROWSER_RELOAD.contains(point) {
            web.reload(now);
            return Some(DesktopAction::Redraw);
        }
        if BROWSER_PILL.contains(point) {
            self.url_active = true;
            if web.state == crate::web::WebState::Blank {
                self.browser_phase = BrowserPhase::Editing;
            }
            // Editing starts from the address of the page on screen.
            let current = web.url();
            if !current.is_empty() && self.url_len == 0 {
                let bytes = current.as_bytes();
                let len = bytes.len().min(MAX_URL);
                self.url_input[..len].copy_from_slice(&bytes[..len]);
                self.url_len = len;
            }
            return Some(DesktopAction::Redraw);
        }
        let page_open = if crate::svm::linux_ready() {
            web.state != crate::web::WebState::Blank
        } else {
            self.browser_phase != BrowserPhase::Editing
        };
        if !page_open {
            for (index, (_, address)) in BROWSER_FAVORITES.iter().take(3).enumerate() {
                if browser_tile_rect(index).contains(point) {
                    let bytes = address.as_bytes();
                    self.url_input[..bytes.len()].copy_from_slice(bytes);
                    self.url_len = bytes.len();
                    self.url_active = false;
                    web.navigate(address, now);
                    self.browser_phase = BrowserPhase::Loading;
                    return Some(DesktopAction::Redraw);
                }
            }
            return None;
        }
        if hit_box(BROWSER_TAB_CLOSE, 20).contains(point)
            || hit_box(BROWSER_NEW_TAB, 20).contains(point)
        {
            web.close();
            self.browser_pending = false;
            self.browser_host_len = 0;
            self.browser_phase = BrowserPhase::Editing;
            self.url_len = 0;
            self.url_active = true;
            return Some(DesktopAction::Redraw);
        }
        let content = browser_content_rect(base);
        if !content.contains(point) || web.state == crate::web::WebState::Blank {
            return None;
        }
        // A click on a `[n]` link marker in the page text.
        let char_width = BROWSER_CHAR_W_MILLI
            .load(core::sync::atomic::Ordering::Relaxed)
            .max(1) as i64;
        let row = ((point.y - content.y - 8) / BROWSER_LINE_HEIGHT).max(0) as usize;
        let line_index = web.scroll + row;
        let column = (((point.x - content.x - 12) as i64) * 1000 / char_width).max(0) as usize;
        let line = web.line(line_index).as_bytes();
        let mut at = 0;
        while at < line.len() {
            if line[at] == b'[' {
                let mut end = at + 1;
                while end < line.len() && line[end].is_ascii_digit() {
                    end += 1;
                }
                if end > at + 1 && end < line.len() && line[end] == b']' {
                    if (at..=end).contains(&column) {
                        let number = core::str::from_utf8(&line[at + 1..end])
                            .ok()
                            .and_then(|digits| digits.parse::<u32>().ok())?;
                        let mut target = [0u8; crate::web::URL_MAX];
                        let text = web.reference(number)?;
                        if text.len() > target.len() {
                            web.address_too_long();
                            return Some(DesktopAction::Redraw);
                        }
                        let len = text.len();
                        target[..len].copy_from_slice(&text.as_bytes()[..len]);
                        let target = core::str::from_utf8(&target[..len]).ok()?;
                        self.url_len = 0;
                        web.navigate(target, now);
                        self.browser_phase = BrowserPhase::Loading;
                        return Some(DesktopAction::Redraw);
                    }
                    at = end;
                }
            }
            at += 1;
        }
        None
    }

    /// The main button of an app: Open if it is installed, else Get.
    fn store_primary(&mut self, index: usize) {
        let store = crate::store::get();
        let now = crate::time::monotonic_nanoseconds();
        if !crate::svm::linux_agent_ready() {
            // Linux isn't running: start it (its windows and app list follow).
            self.show_linux_apps();
            return;
        }
        match store.tab {
            crate::store::StoreTab::Installed => {
                if store.launch(index) {
                    self.show_linux_apps();
                }
            }
            // Installing again brings an installed app to its newest version.
            crate::store::StoreTab::Updated => {
                store.install(index, now);
            }
            _ => {
                if let Some(installed) = store.installed_index(&crate::store::CATALOG[index]) {
                    if store.launch(installed) {
                        self.show_linux_apps();
                    }
                } else {
                    store.install(index, now);
                }
            }
        }
    }

    /// What Linux says about apps: an install is over, or one was downloaded.
    fn store_news(&mut self) -> bool {
        let store = crate::store::get();
        let mut news = false;
        if let Some(offer) = store.take_ended() {
            crate::notify::push(1, crate::store::NAME, offer.result_str());
            news = true;
        }
        if self.screen != Screen::Desktop || self.permission.is_some() {
            return news;
        }
        let Some(offer) = store.take_offer() else {
            return news;
        };
        if offer.kind == 3 {
            crate::notify::push(
                1,
                crate::store::NAME,
                "That app's file is damaged. Download it again.",
            );
        } else if offer.kind == 1 && offer.file_str().ends_with(".flatpakref") {
            // The file only names the app, so its size says nothing.
            self.ask_permission(
                permission::Asker::App(8),
                format_args!("Install {}?", offer.name_str()),
                format_args!(
                    "It comes from Flathub and will run in Linux. The first app from there takes about 2 GB."
                ),
                permission::Allowed::Install(offer.number),
            );
        } else if offer.kind == 1 {
            self.ask_permission(
                permission::Asker::App(8),
                format_args!("Install {}?", offer.name_str()),
                format_args!(
                    "{}, {} MB. It will run in Linux. Only install apps from places you trust.",
                    offer.file_str(),
                    offer.megabytes
                ),
                permission::Allowed::Install(offer.number),
            );
        } else {
            let mut text: shell::Text<96> = shell::Text::new();
            let _ = write!(
                text,
                "That app is for {}. Look for a .deb file.",
                offer.name_str()
            );
            crate::notify::push(1, crate::store::NAME, text.as_str());
        }
        true
    }

    /// A grid item was chosen: an installed app opens, a catalogue app
    /// shows its page.
    fn store_open(&mut self, index: usize) {
        let store = crate::store::get();
        match store.tab {
            crate::store::StoreTab::Installed => self.store_primary(index),
            _ => store.detail = Some(index),
        }
    }

    fn store_click(&mut self, point: Point) -> Option<DesktopAction> {
        use crate::store::{GRID_COLUMNS, GRID_ROWS, StoreTab};
        let base = window_base_rect(DesktopApp::Store);
        let store = crate::store::get();
        if let Some(index) = store.detail {
            if store_back_rect(base).contains(point) {
                store.detail = None;
                return Some(DesktopAction::Redraw);
            }
            if store_get_rect(base).contains(point) {
                self.store_primary(index);
                return Some(DesktopAction::Redraw);
            }
            for (slot, other) in store.similar(index).into_iter().enumerate() {
                if other < crate::store::CATALOG.len()
                    && store_similar_rect(base, slot).contains(point)
                {
                    store.detail = Some(other);
                    return Some(DesktopAction::Redraw);
                }
            }
            return None;
        }
        if store.command_open {
            if !store_command_box(base).contains(point) {
                store.set_command_open(false);
            }
            return Some(DesktopAction::Redraw);
        }
        if store_search_rect(base).contains(point) {
            self.store_search_focus = true;
            self.osk_dismissed = false;
            return Some(DesktopAction::Redraw);
        }
        self.store_search_focus = false;
        for (slot, tab) in StoreTab::SIDEBAR.into_iter().enumerate() {
            if store_tab_rect(base, slot).contains(point) {
                store.switch_tab(tab);
                return Some(DesktopAction::Redraw);
            }
        }
        if store_installed_rect(base).contains(point) {
            store.switch_tab(StoreTab::Installed);
            return Some(DesktopAction::Redraw);
        }
        if store_command_button(base).contains(point) {
            store.set_command_open(true);
            self.store_search_focus = true;
            self.osk_dismissed = false;
            return Some(DesktopAction::Redraw);
        }
        for slot in 0..GRID_COLUMNS * GRID_ROWS {
            let (column, row) = (slot % GRID_COLUMNS, slot / GRID_COLUMNS);
            let position = (store.scroll + row) * GRID_COLUMNS + column;
            let Some(index) = store.shown_index(position) else {
                break;
            };
            let cell = store_cell_rect(base, column, row);
            if store_card_button(cell).contains(point) {
                self.store_primary(index);
                return Some(DesktopAction::Redraw);
            }
            if cell.contains(point) {
                self.store_open(index);
                return Some(DesktopAction::Redraw);
            }
        }
        None
    }

    /// Runs the package-manager box's command in a new Linux terminal,
    /// which stays open so its questions and output can be answered/read.
    fn store_run_command(&mut self) {
        let store = crate::store::get();
        let command = store.command().trim();
        if command.is_empty() {
            return;
        }
        if !crate::svm::linux_agent_ready() {
            crate::notify::push(
                1,
                crate::store::NAME,
                "Linux is still starting. Try again in a moment.",
            );
            self.show_linux_apps();
            return;
        }
        match linuxsh::terminal_running(command) {
            Some(line) => {
                crate::svm::linux_command(3, [0; 4], line.as_str().as_bytes());
                store.set_command_open(false);
                self.show_linux_apps();
            }
            None => crate::notify::push(
                1,
                crate::store::NAME,
                "That command is too long here. Open the AerDeb Terminal and paste it there.",
            ),
        }
    }

    fn open_browser(&mut self) {
        if web_entry().is_some() && crate::svm::linux_agent_ready() {
            return self.web_open();
        }
        self.set_app(DesktopApp::Browser);
        self.set_overlay(Overlay::None);
        // Straight to the address bar; a page already open stays as it was,
        // otherwise the start page (favourites) shows.
        self.url_active = crate::web::get().state == crate::web::WebState::Blank;
        if self.url_active {
            self.browser_phase = BrowserPhase::Editing;
        }
    }

    fn open_store(&mut self) {
        self.set_app(DesktopApp::Store);
        self.set_overlay(Overlay::None);
        self.url_active = false;
    }

    /// The whole Linux desktop in one window; a terminal opens in it when
    /// nothing else is running there.
    fn open_linux_desktop(&mut self) {
        self.set_app(DesktopApp::Linux);
        if crate::svm::linux_windows().is_none_or(|windows| windows.count == 0) {
            crate::svm::linux_command(3, [0; 4], b"aeros-terminal");
        }
    }

    /// A Linux app was started: its window comes to the front once it is there.
    fn await_linux_app(&mut self) {
        self.set_overlay(Overlay::None);
        self.seamless.enabled = true;
    }

    fn show_linux_apps(&mut self) {
        self.await_linux_app();
        self.step_behind();
        self.seamless.minimized = [0; SEAM_SLOTS];
    }

    fn start_load(&mut self) {
        // With the Linux guest available the page is fetched there (real TLS).
        if crate::svm::linux_ready()
            && self.url_len > 0
            && !FORCE_NATIVE_FETCH.load(core::sync::atomic::Ordering::Relaxed)
        {
            let now = crate::time::monotonic_nanoseconds();
            let mut scratch = [0u8; MAX_URL];
            scratch[..self.url_len].copy_from_slice(&self.url_input[..self.url_len]);
            let typed = core::str::from_utf8(&scratch[..self.url_len]).unwrap_or("");
            crate::web::get().navigate(typed, now);
            self.browser_phase = BrowserPhase::Loading;
            return;
        }
        self.browser_online = false;
        self.browser_http_status = 0;
        self.browser_http_bytes = 0;
        self.browser_title.fill(0);
        self.browser_title_len = 0;
        self.browser_heading.fill(0);
        self.browser_heading_len = 0;
        self.browser_body.clear();
        self.browser_address = [0; 4];
        let mut scratch = [0u8; MAX_URL];
        scratch[..self.url_len].copy_from_slice(&self.url_input[..self.url_len]);
        let input = core::str::from_utf8(&scratch[..self.url_len]).unwrap_or("");
        match parse_url(input) {
            UrlParse::Http { host, path } => {
                self.browser_host_len = host.len();
                self.browser_host[..host.len()].copy_from_slice(host.as_bytes());
                self.browser_path_len = path.len();
                self.browser_path[..path.len()].copy_from_slice(path.as_bytes());
                self.browser_phase = BrowserPhase::Loading;
                self.browser_pending = true;
            }
            UrlParse::Https => self.browser_phase = BrowserPhase::HttpsUnsupported,
            UrlParse::Invalid => self.browser_phase = BrowserPhase::BadUrl,
        }
    }

    fn url_str(&self) -> &str {
        core::str::from_utf8(&self.url_input[..self.url_len]).unwrap_or("")
    }

    fn push_url_byte(&mut self, byte: u8) -> bool {
        if self.url_len >= MAX_URL || !(byte.is_ascii_graphic() || byte == b' ') {
            return false;
        }
        self.url_input[self.url_len] = byte;
        self.url_len += 1;
        true
    }

    fn submit_url(&mut self) {
        self.url_active = false;
        self.start_load();
    }

    fn open_files(&mut self) {
        self.set_overlay(Overlay::None);
        self.set_app(DesktopApp::Files);
        if self.files_path.as_str().is_empty() {
            self.files_path.push_str_checked(files_places()[0].1);
        }
        self.files_mode = FilesMode::Browsing;
        self.files_reload();
    }

    fn files_reload(&mut self) {
        let path: shell::Text<256> = self.files_path;
        // Leaving an unlocked folder locks it again.
        let unlocked = self.files_unlocked;
        if !unlocked.as_str().is_empty()
            && path.as_str() != unlocked.as_str()
            && !path
                .as_str()
                .strip_prefix(unlocked.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        {
            self.files_unlocked.clear();
        }
        if decoy() && crate::settings::locked_folder(path.as_str()).is_some() {
            self.files_entries = Arc::default();
            self.files_overflow = false;
            self.files_selected = usize::MAX;
            self.files_mode = FilesMode::Browsing;
            self.files_set_status("No folder there. Check the path.");
            return;
        }
        if let Some(end) = crate::settings::locked_folder(path.as_str())
            && self.files_unlocked.as_str() != &path.as_str()[..end]
        {
            self.files_entries = Arc::default();
            self.files_overflow = false;
            self.files_selected = usize::MAX;
            if self.files_mode != FilesMode::Unlocking {
                self.files_status.clear();
            }
            self.files_mode = FilesMode::Unlocking;
            return;
        }
        if self.files_mode == FilesMode::Unlocking {
            self.files_mode = FilesMode::Browsing;
        }
        let (mut rows, more) = list_directory(path.as_str(), MOST_ITEMS);
        let query = self.files_query;
        if !query.as_str().is_empty() {
            rows.retain(|row| contains_text(row.name_str(), query.as_str()));
        }
        folder::sort(&mut rows, self.files_sort);
        // The same items stay selected; a reload may move them.
        let selected = self
            .files_entries
            .get(self.files_selected)
            .map(DirEntryRow::name);
        for old in self.files_entries.iter().filter(|row| row.picked) {
            if let Some(row) = rows.iter_mut().find(|row| row.name_str() == old.name_str()) {
                row.picked = true;
            }
        }
        self.files_entries = Arc::new(rows);
        self.files_overflow = more;
        self.files_selected = selected
            .and_then(|name| self.files_index_of(name.as_str()))
            .unwrap_or(usize::MAX);
        self.files_remember();
        let (content, view) = self.files_extent();
        self.files_scroll.keep(content, view);
    }

    fn files_set_status(&mut self, message: &str) {
        self.files_status.clear();
        let _ = self.files_status.push_str_checked(message);
    }

    fn files_child_path(&self, name: &str) -> shell::Text<256> {
        let mut joined: shell::Text<256> = shell::Text::new();
        let _ = shell::normalize_path(self.files_path.as_str(), name, &mut joined);
        joined
    }

    /// Puts the open folder first in the sidebar's recent folders.
    fn files_remember(&mut self) {
        let current = self.files_path;
        if current.as_str().is_empty() {
            return;
        }
        let mut next = [shell::Text::<256>::new(); FILES_RECENT];
        next[0] = current;
        let mut used = 1;
        for item in self.files_recent {
            if used < FILES_RECENT && !item.as_str().is_empty() && item.as_str() != current.as_str()
            {
                next[used] = item;
                used += 1;
            }
        }
        self.files_recent = next;
    }

    /// Opens a sidebar place, making the folder if it is not there yet.
    fn files_open_path(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        let _ = crate::vfs::create_directory(path, 0o755);
        let mut name: shell::Text<256> = shell::Text::new();
        let _ = name.push_str_checked(path);
        self.files_path = name;
        self.files_leave_items();
        self.files_status.clear();
        self.files_query.clear();
        self.files_searching = false;
        self.files_path_editing = false;
        self.files_reload();
    }

    fn files_go(&mut self, place: FilesPlace) {
        let target: shell::Text<256> = match place {
            FilesPlace::Recents => {
                let current = self.files_path;
                self.files_recent
                    .iter()
                    .copied()
                    .find(|item| !item.as_str().is_empty() && item.as_str() != current.as_str())
                    .unwrap_or(current)
            }
            FilesPlace::Recent(slot) => self.files_recent[slot],
            other => {
                let mut path: shell::Text<256> = shell::Text::new();
                let _ = path.push_str_checked(files_place_path(other));
                path
            }
        };
        self.files_open_path(target.as_str());
    }

    fn files_navigate(&mut self, name: &str) {
        let joined = self.files_child_path(name);
        self.files_query.clear();
        self.files_searching = false;
        self.files_path = joined;
        self.files_leave_items();
        self.files_status.clear();
        self.files_reload();
    }

    fn files_up(&mut self) {
        if self.files_path.as_str() != "/" {
            self.files_navigate("..");
        }
    }

    /// Makes "New folder" (or "New file.txt") in the open folder, numbered
    /// if taken, selects it and starts editing its name in place.
    fn files_create_new(&mut self, folder: bool) {
        let short = short_names_only(self.files_path.as_str());
        for number in 1..100u32 {
            let mut name: shell::Text<40> = shell::Text::new();
            let _ = match (short, folder, number) {
                (true, true, 1) => write!(name, "NEWFOLDR"),
                (true, true, _) => write!(name, "NEWFOLD{}", number.min(9)),
                (true, false, 1) => write!(name, "NEWFILE.TXT"),
                (true, false, _) => write!(name, "NEWFILE{}.TXT", number.min(9)),
                (false, true, 1) => write!(name, "New folder"),
                (false, true, _) => write!(name, "New folder ({number})"),
                (false, false, 1) => write!(name, "New file.txt"),
                (false, false, _) => write!(name, "New file ({number}).txt"),
            };
            let target = self.files_child_path(name.as_str());
            let made = if folder {
                vfs::create_directory(target.as_str(), 0o777)
            } else {
                vfs::open_file(target.as_str(), true, true, false, 0o644, true).and_then(vfs::close)
            };
            match made {
                Ok(()) => {
                    let _recording = undo::record(undo::Act::Create);
                    undo::made(target.as_str());
                    self.files_query.clear();
                    self.files_searching = false;
                    self.files_reload();
                    if self.files_select(name.as_str()) {
                        self.files_begin_rename();
                    }
                    self.files_status.clear();
                    return;
                }
                Err(vfs::VfsError::Exists) => continue,
                Err(failure) => {
                    self.files_set_status(shell::vfs_error(failure));
                    return;
                }
            }
        }
        self.files_set_status("too many new items here; rename some first");
    }

    /// Takes a typed letter into the name being edited: a selected part before
    /// the extension is replaced by it.
    fn type_name_char(&mut self, letter: char, short: bool) -> bool {
        let Some(letter) = name_letter(letter, short) else {
            return false;
        };
        if self.name_select {
            self.name_select = false;
            return self.name_replace_stem(Some(letter));
        }
        self.push_name_char(letter, short)
    }

    /// Replaces the name's part before its extension with `letter` (or with
    /// nothing), keeping the extension.
    fn name_replace_stem(&mut self, letter: Option<char>) -> bool {
        let mut rest: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
        let _ = rest.push_str_checked(name_extension(self.name_input.as_str()));
        self.name_input.clear();
        if let Some(letter) = letter {
            let _ = self
                .name_input
                .push_str_checked(letter.encode_utf8(&mut [0; 4]));
        }
        self.name_tail = rest.as_str().len();
        self.name_input.push_str_checked(rest.as_str())
    }

    /// Where typing goes in the name being edited (a byte offset).
    fn name_caret(&self) -> usize {
        let name = self.name_input.as_str();
        let mut at = name.len().saturating_sub(self.name_tail);
        while !name.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Removes the character before the caret.
    fn name_backspace(&mut self) {
        let at = self.name_caret();
        let name = self.name_input;
        let text = name.as_str();
        let Some(previous) = text[..at].char_indices().last().map(|(index, _)| index) else {
            return;
        };
        let mut joined: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
        if joined.push_str_checked(&text[..previous]) && joined.push_str_checked(&text[at..]) {
            self.name_input = joined;
        }
    }

    /// Moves the caret one character (a selection collapses to its end,
    /// before the extension).
    fn name_move_caret(&mut self, left: bool) {
        if core::mem::replace(&mut self.name_select, false) {
            self.name_tail = name_extension(self.name_input.as_str()).len();
            return;
        }
        let name = self.name_input;
        let text = name.as_str();
        let at = self.name_caret();
        let next = if left {
            text[..at]
                .char_indices()
                .last()
                .map_or(0, |(index, _)| index)
        } else {
            text[at..]
                .chars()
                .next()
                .map_or(at, |ch| at + ch.len_utf8())
        };
        self.name_tail = text.len() - next;
    }

    /// Adds a typed letter to the name; items placed straight in `/data` take
    /// only short capital names (`VfsError::PersistNameUnsupported`), so
    /// there it is capitalised as it is typed.
    fn push_name_char(&mut self, letter: char, short: bool) -> bool {
        let Some(letter) = name_letter(letter, short) else {
            return false;
        };
        let at = self.name_caret();
        let name = self.name_input;
        let text = name.as_str();
        let mut joined: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
        let fits = joined.push_str_checked(&text[..at])
            && joined.push_str_checked(letter.encode_utf8(&mut [0; 4]))
            && joined.push_str_checked(&text[at..]);
        if fits {
            self.name_input = joined;
        }
        fits
    }

    fn open_notes(&mut self) {
        self.notes_autosave();
        self.notes_target.clear();
        self.set_overlay(Overlay::None);
        self.set_app(DesktopApp::Notes);
        self.notes_mode = NotesMode::List;
        self.notes_reload();
    }

    fn notes_reload(&mut self) {
        let (mut rows, more) = list_directory(notes_directory(), MOST_ITEMS);
        rows.retain(|row| !row.is_dir);
        folder::sort(&mut rows, SortBy::Newest);
        self.notes_entries = Arc::new(rows);
        self.notes_overflow = more;
        if self.notes_selected >= self.notes_entries.len() {
            self.notes_selected = usize::MAX;
        }
        let (content, view) = self.notes_extent();
        self.notes_scroll.keep(content, view);
    }

    fn notes_set_status(&mut self, message: &str) {
        self.notes_status.clear();
        let _ = self.notes_status.push_str_checked(message);
    }

    fn notes_path_for(&self, name: &str) -> shell::Text<256> {
        let mut joined: shell::Text<256> = shell::Text::new();
        let _ = shell::normalize_path(notes_directory(), name, &mut joined);
        joined
    }

    fn notes_open(&mut self, name: &str) {
        self.notes_target.clear();
        let path = self.notes_path_for(name);
        let mut buffer = [0u8; NOTE_MAX_BYTES];
        match shell::read_file(path.as_str(), &mut buffer) {
            Ok(length) => {
                // Editing what couldn't be shown would overwrite it on save.
                let Some(text) = core::str::from_utf8(&buffer[..length])
                    .ok()
                    .filter(|text| !text.contains('\0'))
                else {
                    self.notes_set_status("not a text file, so Notes won't open it");
                    return;
                };
                self.notes_content.clear();
                let _ = self.notes_content.push_str_checked(text);
                self.notes_current_name.clear();
                let _ = self.notes_current_name.push_str_checked(name);
                self.notes_mode = NotesMode::Editing;
                self.notes_set_status("");
                self.notes_clean = self.notes_fingerprint();
            }
            Err(crate::vfs::VfsError::FileTooLarge) => self.notes_set_status(NOTE_TOO_BIG),
            Err(failure) => self.notes_set_status(shell::vfs_error(failure)),
        }
    }

    fn notes_fingerprint(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in self.notes_current_name.as_str().bytes().chain([0]).chain(
            self.notes_content
                .as_str()
                .bytes()
                .chain(self.notes_target.as_str().bytes()),
        ) {
            hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    fn notes_write(&mut self) -> bool {
        let _ = vfs::create_directory(notes_directory(), 0o777);
        let path = if self.notes_target.as_str().is_empty() {
            self.notes_path_for(self.notes_current_name.as_str())
        } else {
            self.notes_target
        };
        let result = save_whole(path.as_str(), self.notes_content.as_str().as_bytes());
        match result {
            Ok(()) => {
                self.notes_clean = self.notes_fingerprint();
                true
            }
            Err(failure) => {
                self.notes_set_status(shell::vfs_error(failure));
                false
            }
        }
    }

    /// Keeps typing that would otherwise be lost: called when the note
    /// window closes, another file replaces it, or the session locks or
    /// powers off. The editor stays where it was.
    pub(super) fn notes_autosave(&mut self) {
        if self.notes_mode != NotesMode::Editing
            || self.notes_current_name.as_str().is_empty()
            || self.notes_fingerprint() == self.notes_clean
        {
            return;
        }
        if self.notes_write() {
            self.notes_set_status("saved automatically");
        }
    }

    fn notes_start_new(&mut self, name: &str) {
        if name.is_empty() {
            self.notes_set_status("name cannot be empty");
            return;
        }
        self.notes_target.clear();
        self.notes_current_name.clear();
        let _ = self.notes_current_name.push_str_checked(name);
        self.notes_content.clear();
        self.notes_mode = NotesMode::Editing;
    }

    fn notes_save(&mut self) {
        if self.notes_write() {
            self.notes_set_status("saved");
        }
        self.notes_target.clear();
        self.notes_mode = NotesMode::List;
        self.notes_reload();
    }

    fn notes_delete(&mut self, name: &str) {
        let path = self.notes_path_for(name);
        let _recording = undo::record(undo::Act::Delete);
        match move_to_trash(path.as_str(), name) {
            Ok(()) => self.notes_set_status("note moved to trash"),
            Err(failure) => self.notes_set_status(shell::vfs_error(failure)),
        }
        self.notes_reload();
    }

    fn push_notes_char(&mut self, ch: char) -> bool {
        if ch.is_ascii() && ch != '\n' && !(ch.is_ascii_graphic() || ch == ' ') {
            return false;
        }
        let mut buffer = [0u8; 4];
        self.notes_content
            .push_str_checked(ch.encode_utf8(&mut buffer))
    }

    fn browser_host_str(&self) -> &str {
        core::str::from_utf8(&self.browser_host[..self.browser_host_len]).unwrap_or("")
    }

    fn browser_path_str(&self) -> &str {
        if self.browser_path_len == 0 {
            return "/";
        }
        core::str::from_utf8(&self.browser_path[..self.browser_path_len]).unwrap_or("/")
    }

    fn push_username_byte(&mut self, byte: u8) -> bool {
        if self.username_len >= MAX_NAME || !byte.is_ascii_alphanumeric() {
            return false;
        }
        self.username_input[self.username_len] = byte;
        self.username_len += 1;
        true
    }

    fn push_setup_password_byte(&mut self, byte: u8) -> bool {
        if self.setup_password_len >= MAX_NAME || !byte.is_ascii_graphic() {
            return false;
        }
        self.setup_password_input[self.setup_password_len] = byte;
        self.setup_password_len += 1;
        true
    }

    fn push_confirm_byte(&mut self, byte: u8) -> bool {
        if self.confirm_len >= MAX_NAME || !byte.is_ascii_graphic() {
            return false;
        }
        self.confirm_input[self.confirm_len] = byte;
        self.confirm_len += 1;
        true
    }

    fn wipe_login(&mut self) {
        crate::auth::wipe(&mut self.login_input);
        self.login_len = 0;
        self.reveal_password = false;
    }

    fn wipe_setup_secrets(&mut self) {
        crate::auth::wipe(&mut self.setup_password_input);
        crate::auth::wipe(&mut self.confirm_input);
        self.setup_password_len = 0;
        self.confirm_len = 0;
    }

    /// Escape in a setup step clears that step's field.
    fn wipe_setup_field(&mut self) {
        match self.screen {
            Screen::Username => self.username_len = 0,
            Screen::Password => {
                crate::auth::wipe(&mut self.setup_password_input);
                self.setup_password_len = 0;
            }
            Screen::Confirm => {
                crate::auth::wipe(&mut self.confirm_input);
                self.confirm_len = 0;
            }
            _ => {}
        }
        self.setup_error = "";
    }

    /// Moves setup forward only when the current step is acceptable: a
    /// username, a password that passes the policy, and the same password
    /// typed again. Confirming turns it into a salted hash and wipes the text.
    fn advance_setup(&mut self) -> DesktopAction {
        match self.screen {
            Screen::Keyboard => {
                let mut matches = [0usize; 16];
                let count = flow::keyboard_matches(self, &mut matches);
                if count == 0 {
                    return DesktopAction::Idle;
                }
                let chosen = matches[self.kb_cursor.min(count - 1)];
                if self.persist_account {
                    crate::settings::set_keyboard_layout(chosen);
                } else {
                    crate::keymap::set_layout(chosen);
                }
            }
            Screen::Username if self.username_len == 0 => {
                self.fail_setup("Choose a username to continue");
                return DesktopAction::Redraw;
            }
            Screen::Password => {
                if let Err(reason) = crate::auth::check_password(
                    &self.setup_password_input[..self.setup_password_len],
                    &self.username_input[..self.username_len],
                ) {
                    self.fail_setup(reason);
                    return DesktopAction::Redraw;
                }
            }
            Screen::Confirm => {
                let same = crate::auth::constant_time_eq(
                    &self.setup_password_input[..self.setup_password_len],
                    &self.confirm_input[..self.confirm_len],
                );
                if !same {
                    crate::auth::wipe(&mut self.confirm_input);
                    self.confirm_len = 0;
                    self.fail_setup("Passwords do not match");
                    return DesktopAction::Redraw;
                }
                self.credential = Some(crate::auth::Credential::new(
                    &self.setup_password_input[..self.setup_password_len],
                    self.kdf_iterations,
                ));
                self.wipe_setup_secrets();
                self.account_unsaved = true;
            }
            _ => {}
        }
        self.setup_error = "";
        self.set_screen(self.screen.next());
        DesktopAction::Redraw
    }

    fn fail_setup(&mut self, reason: &'static str) {
        self.setup_error = reason;
        self.setup_error_ns = crate::time::monotonic_nanoseconds();
        self.motion_until_ns = self.motion_until_ns.max(self.setup_error_ns + 460_000_000);
    }

    fn keyboard_refilter(&mut self) {
        let mut matches = [0usize; 16];
        let count = flow::keyboard_matches(self, &mut matches);
        self.kb_cursor = 0;
        self.keyboard_scroll_to(0, count);
    }

    fn keyboard_scroll_to(&mut self, cursor: usize, count: usize) {
        let now = crate::time::monotonic_nanoseconds();
        let current = flow::keyboard_scroll_milli(self, now);
        let visible = flow::KB_VISIBLE;
        let max_first = (count as i32 - visible).max(0);
        let mut first = self.kb_scroll_target;
        if (cursor as i32) < first {
            first = cursor as i32;
        } else if cursor as i32 >= first + visible {
            first = cursor as i32 - visible + 1;
        }
        self.kb_scroll_from = current;
        self.kb_scroll_target = first.clamp(0, max_first);
        self.kb_scroll_at_ns = now;
        self.motion_until_ns = self.motion_until_ns.max(now + 320_000_000);
    }

    fn keyboard_move(&mut self, step: i32) -> DesktopAction {
        let mut matches = [0usize; 16];
        let count = flow::keyboard_matches(self, &mut matches);
        if count == 0 {
            return DesktopAction::Idle;
        }
        let next = (self.kb_cursor as i32 + step).clamp(0, count as i32 - 1) as usize;
        if next == self.kb_cursor {
            return DesktopAction::Idle;
        }
        self.kb_cursor = next;
        self.keyboard_scroll_to(next, count);
        DesktopAction::Redraw
    }

    fn keyboard_type(&mut self, byte: u8) -> DesktopAction {
        if self.kb_search_len >= flow::KB_SEARCH_MAX || !byte.is_ascii_graphic() {
            return DesktopAction::Idle;
        }
        self.kb_search[self.kb_search_len] = byte;
        self.kb_search_len += 1;
        self.keyboard_refilter();
        DesktopAction::Redraw
    }

    fn setup_back(&mut self) -> DesktopAction {
        let Some(previous) = self.screen.previous() else {
            return DesktopAction::Idle;
        };
        if matches!(self.screen, Screen::Password | Screen::Confirm) {
            self.wipe_setup_secrets();
        }
        self.setup_error = "";
        self.set_screen(previous);
        DesktopAction::Redraw
    }

    fn setup_click(&mut self, point: Point) -> DesktopAction {
        if matches!(self.screen, Screen::Password | Screen::Confirm) && flow::EYE.contains(point) {
            self.reveal_password = !self.reveal_password;
            return DesktopAction::Redraw;
        }
        if self.screen != Screen::Welcome {
            if flow::NEXT.contains(point) {
                return self.advance_setup();
            }
            if flow::BACK.contains(point) {
                return self.setup_back();
            }
        }
        match self.screen {
            Screen::Language => {
                if flow::LANGUAGE_ENGLISH.contains(point) {
                    self.advance_setup()
                } else {
                    DesktopAction::Idle
                }
            }
            Screen::Keyboard => {
                let now = crate::time::monotonic_nanoseconds();
                let scroll = flow::keyboard_scroll_milli(self, now);
                let mut matches = [0usize; 16];
                let count = flow::keyboard_matches(self, &mut matches);
                for position in 0..count {
                    let y = flow::KB_LIST.y + position as i32 * flow::KB_ROW_PITCH
                        - scroll * flow::KB_ROW_PITCH / 1000;
                    let row =
                        Rect::new(flow::KB_LIST.x, y, flow::KB_LIST.width, flow::KB_ROW_HEIGHT);
                    if row.contains(point) && flow::KB_LIST.contains(point) {
                        if self.kb_cursor == position {
                            return self.advance_setup();
                        }
                        self.kb_cursor = position;
                        self.keyboard_scroll_to(position, count);
                        return DesktopAction::Redraw;
                    }
                }
                DesktopAction::Idle
            }
            Screen::Welcome => self.advance_setup(),
            _ => DesktopAction::Idle,
        }
    }

    /// Back to the sign-in screen: overlays close, the clipboard (which may
    /// hold a secret) is emptied and the guest gets no input until sign-in.
    fn lock_session(&mut self) -> bool {
        if self.screen != Screen::Desktop || self.credential.is_none() {
            return false;
        }
        self.prefs_flush();
        self.notes_autosave();
        self.wipe_login();
        self.clip_open = false;
        self.switcher_open = false;
        self.set_overlay(Overlay::None);
        self.permission = None;
        self.aero_may_search = false;
        self.aero_may_look = false;
        self.aero_look_at_ns = 0;
        crate::clipboard::get().clear();
        // Linux's copy of it too.
        crate::svm::linux_clipboard_set(b"");
        self.set_screen(Screen::Login);
        true
    }

    fn reset_key(&mut self, key: DesktopKey) -> DesktopAction {
        match key {
            DesktopKey::Escape => self.reset_open = false,
            DesktopKey::Left | DesktopKey::Right | DesktopKey::Tab => {
                self.reset_focus ^= 1;
            }
            DesktopKey::Activate => {
                if self.reset_focus == 1 {
                    self.reset_account();
                } else {
                    self.reset_open = false;
                }
            }
            _ => return DesktopAction::Idle,
        }
        DesktopAction::Redraw
    }

    fn reset_click(&mut self, point: Point) -> DesktopAction {
        if flow::RESET_OK.contains(point) {
            self.reset_account();
        } else {
            self.reset_open = false;
        }
        DesktopAction::Redraw
    }

    /// Forgot-password recovery. Without the password nothing the account
    /// protected may be handed to whoever is at the screen, so this erases
    /// it (`erase_account_data`) and the machine restarts into setup.
    fn reset_account(&mut self) {
        // Self-tests run on states that never persist: leave the real files alone.
        if self.persist_account {
            let erased = erase_account_data();
            serial::format(format_args!(
                "AEROS_ACCOUNT reset=true home_erased={} files_removed={}\n",
                erased.0, erased.1
            ));
            crate::audit::record(
                "ACCOUNT",
                format_args!("reset home_erased={} files_removed={}", erased.0, erased.1),
            );
            serial::line("AEROS_REBOOT_REQUESTED source=account_reset");
            arch::reboot();
        }
        self.reset_open = false;
        self.credential = None;
        self.username_len = 0;
        self.username_input = [0; MAX_NAME];
        self.account_unsaved = false;
        self.lockout = crate::auth::Lockout::new();
        self.save_lockout();
        self.setup_error = "";
        self.kb_search_len = 0;
        self.kb_cursor = 0;
        self.wipe_login();
        self.wipe_setup_secrets();
        self.set_overlay(Overlay::None);
        self.set_screen(Screen::Language);
    }

    fn push_login_byte(&mut self, byte: u8) -> bool {
        if self.login_len >= MAX_NAME || !byte.is_ascii_graphic() {
            return false;
        }
        self.login_input[self.login_len] = byte;
        self.login_len += 1;
        self.login_typed_ns = crate::time::monotonic_nanoseconds();
        self.motion_until_ns = self.motion_until_ns.max(self.login_typed_ns + 260_000_000);
        true
    }

    fn username_str(&self) -> &str {
        core::str::from_utf8(&self.username_input[..self.username_len]).unwrap_or("")
    }

    fn display_name(&self) -> &str {
        let name = self.username_str();
        if name.is_empty() { "User" } else { name }
    }

    fn try_login(&mut self) -> DesktopAction {
        let now = crate::time::monotonic_nanoseconds();
        if self.lockout.is_locked(now) {
            // Throttled: the attempt is not even checked.
            self.wipe_login();
            return DesktopAction::Redraw;
        }
        let had_input = self.login_len > 0;
        let matches_password = self.login_len > 0
            && self
                .credential
                .as_ref()
                .is_some_and(|credential| credential.verify(&self.login_input[..self.login_len]));
        let matches_duress = self.login_len > 0
            && self
                .duress
                .as_ref()
                .is_some_and(|duress| duress.verify(&self.login_input[..self.login_len]));
        if matches_password || matches_duress {
            DECOY.store(!matches_password, Ordering::Relaxed);
            undo::forget();
            crate::auth::open_session();
        }
        // An account saved with fewer rounds than today's is re-derived with
        // the password just proven, so offline guessing gets no cheaper.
        if matches_password
            && self
                .credential
                .is_some_and(|credential| credential.iterations() < self.kdf_iterations)
        {
            self.credential = Some(crate::auth::Credential::new(
                &self.login_input[..self.login_len],
                self.kdf_iterations,
            ));
            self.save_account();
        }
        if matches_duress && !matches_password {
            self.behind = [DesktopApp::None; BEHIND_MAX];
            for line in self.terminal_lines.iter_mut() {
                crate::auth::wipe(line);
            }
            self.terminal_line_lens = [0; SHELL_HISTORY_LINES];
            self.terminal_line_count = 0;
            self.files_unlocked.clear();
            self.set_app(DesktopApp::None);
        }
        let matches_password = matches_password || matches_duress;
        self.wipe_login();
        serial::format(format_args!(
            "AEROS_LOGIN ok={} failures={} check_ms={}\n",
            matches_password,
            self.lockout.failures(),
            crate::time::monotonic_nanoseconds().saturating_sub(now) / 1_000_000
        ));
        crate::audit::record(
            "LOGIN",
            format_args!(
                "ok={} failures={}",
                matches_password,
                self.lockout.failures()
            ),
        );
        if matches_password {
            self.lockout.record_success();
            self.save_lockout();
            self.set_screen(Screen::Desktop);
        } else {
            let now = crate::time::monotonic_nanoseconds();
            if had_input {
                self.lockout.record_failure(now);
                self.save_lockout();
            }
            self.login_error_until_ns = now.saturating_add(LOGIN_ERROR_NS);
            self.motion_until_ns = self
                .motion_until_ns
                .max(self.login_error_until_ns)
                .max(self.lockout.locked_until_ns());
        }
        DesktopAction::Redraw
    }

    /// The text field that owns the keyboard right now (Notes editor, name
    /// prompts, terminal line, browser address), if any. Passwords never
    /// take part in copy and paste.
    fn clip_field(&self) -> Option<ClipField> {
        if self.screen != Screen::Desktop {
            return None;
        }
        if self.search_open {
            return Some(ClipField::Search);
        }
        match self.app {
            DesktopApp::Notes if self.notes_mode == NotesMode::Editing => Some(ClipField::Note),
            DesktopApp::Notes if self.notes_mode == NotesMode::Naming => Some(ClipField::Name),
            DesktopApp::Files if self.files_mode != FilesMode::Browsing => Some(ClipField::Name),
            DesktopApp::Terminal => Some(ClipField::Terminal),
            DesktopApp::Browser if self.url_active => Some(ClipField::Url),
            _ => None,
        }
    }

    fn clip_field_bytes(&self, field: ClipField) -> &[u8] {
        match field {
            ClipField::Search => &self.search_input[..self.search_len],
            ClipField::Note => self.notes_content.as_str().as_bytes(),
            ClipField::Name => self.name_input.as_str().as_bytes(),
            ClipField::Terminal => &self.terminal_input[..self.terminal_input_len],
            ClipField::Url => &self.url_input[..self.url_len],
        }
    }

    fn clip_field_clear(&mut self, field: ClipField) {
        match field {
            ClipField::Search => self.search_len = 0,
            ClipField::Note => self.notes_content.clear(),
            ClipField::Name => self.name_input.clear(),
            ClipField::Terminal => {
                self.terminal_input_len = 0;
                self.terminal_back = 0;
            }
            ClipField::Url => self.url_len = 0,
        }
    }

    /// Types `bytes` into the field (characters the field wouldn't accept
    /// from the keyboard are skipped). Returns whether anything changed.
    /// Only the valid-UTF-8 prefix of `bytes` is used, since one character
    /// at a time is what every field's push function understands.
    fn clip_field_paste(&mut self, field: ClipField, bytes: &[u8]) -> bool {
        let text = core::str::from_utf8(bytes).unwrap_or_else(|failure| {
            core::str::from_utf8(&bytes[..failure.valid_up_to()]).unwrap_or("")
        });
        let mut changed = false;
        for character in text.chars() {
            let character = if character == '\n' && field != ClipField::Note {
                ' '
            } else {
                character
            };
            changed |= match field {
                ClipField::Note => self.push_notes_char(character),
                ClipField::Name => {
                    let short =
                        self.app == DesktopApp::Files && short_names_only(self.files_path.as_str());
                    self.type_name_char(character, short)
                }
                ClipField::Terminal => self.push_terminal_input_char(character),
                ClipField::Url => character.is_ascii() && self.push_url_byte(character as u8),
                ClipField::Search => self.push_search_char(character),
            };
        }
        changed
    }

    fn push_terminal_input_char(&mut self, ch: char) -> bool {
        if ch.is_ascii() && !ch.is_ascii_graphic() && ch != ' ' {
            return false;
        }
        let mut buffer = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buffer).as_bytes();
        if self.terminal_input_len + encoded.len() > TERMINAL_INPUT_MAX {
            return false;
        }
        let at = self.terminal_input_len - self.terminal_back.min(self.terminal_input_len);
        self.terminal_input
            .copy_within(at..self.terminal_input_len, at + encoded.len());
        self.terminal_input[at..at + encoded.len()].copy_from_slice(encoded);
        self.terminal_input_len += encoded.len();
        true
    }

    fn terminal_caret(&self) -> usize {
        self.terminal_input_len - self.terminal_back.min(self.terminal_input_len)
    }

    /// Backspace: removes the character before the caret.
    fn terminal_backspace(&mut self) {
        let end = self.terminal_caret();
        let start = utf8_backspace(&self.terminal_input[..end]);
        self.terminal_input
            .copy_within(end..self.terminal_input_len, start);
        self.terminal_input_len -= end - start;
    }

    /// Delete: removes the character under the caret.
    fn terminal_delete(&mut self) {
        let at = self.terminal_caret();
        if at >= self.terminal_input_len {
            return;
        }
        let width = utf8_width(self.terminal_input[at]).min(self.terminal_input_len - at);
        self.terminal_input
            .copy_within(at + width..self.terminal_input_len, at);
        self.terminal_input_len -= width;
        self.terminal_back = self.terminal_back.saturating_sub(width);
    }

    fn terminal_move(&mut self, key: DesktopKey) {
        let at = self.terminal_caret();
        match key {
            DesktopKey::Left if at > 0 => {
                let start = utf8_backspace(&self.terminal_input[..at]);
                self.terminal_back = self.terminal_input_len - start;
            }
            DesktopKey::Right if at < self.terminal_input_len => {
                let width = utf8_width(self.terminal_input[at]);
                self.terminal_back = self.terminal_back.saturating_sub(width);
            }
            DesktopKey::Home => self.terminal_back = self.terminal_input_len,
            DesktopKey::End => self.terminal_back = 0,
            _ => {}
        }
    }

    fn terminal_clear(&mut self) {
        self.terminal_lines = [[0; SHELL_LINE_MAX]; SHELL_HISTORY_LINES];
        self.terminal_line_lens = [0; SHELL_HISTORY_LINES];
        self.terminal_line_count = 0;
        self.terminal_scroll = 0;
        TERMINAL_OLDER.lock().count = 0;
    }

    /// Ctrl and a letter while a line is typed, as in other terminals: A and E
    /// go to its ends, U and K clear up to them, W takes the word before the
    /// caret, L clears the screen.
    fn terminal_line_key(&mut self, letter: char) -> bool {
        let at = self.terminal_caret();
        let end = self.terminal_input_len;
        let (from, to) = match letter.to_ascii_lowercase() {
            'a' | 'e' => {
                let start = letter.eq_ignore_ascii_case(&'a');
                self.terminal_back = if start { end } else { 0 };
                return true;
            }
            'l' => {
                self.terminal_clear();
                return true;
            }
            'u' => (0, at),
            'k' => (at, end),
            'w' => {
                let before = self
                    .terminal_input
                    .get(..at)
                    .unwrap_or(&[])
                    .trim_ascii_end();
                let space = before.iter().rposition(|byte| *byte == b' ');
                (space.map_or(0, |space| space + 1), at)
            }
            _ => return false,
        };
        self.terminal_input.copy_within(to..end, from);
        self.terminal_input_len = end - (to - from);
        self.terminal_input[self.terminal_input_len..end].fill(0);
        self.terminal_back = end - to;
        true
    }

    fn terminal_input_str(&self) -> &str {
        core::str::from_utf8(&self.terminal_input[..self.terminal_input_len]).unwrap_or("")
    }

    fn terminal_push_line(&mut self, text: &str) {
        #[cfg(feature = "screen-log")]
        serial::format(format_args!("AEROS_TERMINAL {text}\n"));
        let bytes = text.as_bytes();
        let take = bytes.len().min(SHELL_LINE_MAX);
        if self.terminal_line_count == SHELL_HISTORY_LINES {
            TERMINAL_OLDER
                .lock()
                .push(&self.terminal_lines[0][..self.terminal_line_lens[0]]);
            self.terminal_lines.copy_within(1.., 0);
            self.terminal_line_lens.copy_within(1.., 0);
            self.terminal_line_count -= 1;
        }
        let slot = self.terminal_line_count;
        self.terminal_lines[slot] = [0; SHELL_LINE_MAX];
        self.terminal_lines[slot][..take].copy_from_slice(&bytes[..take]);
        self.terminal_line_lens[slot] = take;
        self.terminal_line_count += 1;
    }

    /// Scrolls the Terminal back (positive) or forward through its older lines.
    fn terminal_scroll_by(&mut self, lines: i32) {
        let older = TERMINAL_OLDER.lock().count as i32;
        self.terminal_scroll = (self.terminal_scroll as i32 + lines).clamp(0, older) as usize;
    }

    /// `text` as as many scrollback lines as the window's width needs (none
    /// for an empty one).
    fn terminal_push_wrapped(&mut self, text: &str) {
        let mut rest = text;
        while !rest.is_empty() {
            let mut cut = rest.len().min(SHELL_LINE_MAX);
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
            self.terminal_push_line(&rest[..cut]);
            rest = &rest[cut..];
        }
    }

    /// Output of the terminal's foreground program, drawn on its screen.
    fn terminal_job_output(&mut self, text: &str) {
        self.terminal_screen.feed(text.as_bytes());
    }

    /// A program starts: its screen begins as what the terminal shows.
    fn terminal_screen_open(&mut self) {
        let mut lines: [&[u8]; SHELL_HISTORY_LINES] = [&[]; SHELL_HISTORY_LINES];
        let count = self.terminal_line_count.min(SHELL_HISTORY_LINES);
        for (index, slot) in lines.iter_mut().enumerate().take(count) {
            *slot = &self.terminal_lines[index][..self.terminal_line_lens[index]];
        }
        let mut screen = vt::Screen::EMPTY;
        screen.load(&lines[..count]);
        self.terminal_screen = screen;
    }

    /// It ends or stops: what its screen shows stays in the scrollback.
    fn terminal_screen_close(&mut self) {
        self.terminal_screen.finish();
        let screen = self.terminal_screen;
        self.terminal_line_lens = [0; SHELL_HISTORY_LINES];
        self.terminal_line_count = 0;
        for row in 0..screen.used_rows() {
            self.terminal_push_line(core::str::from_utf8(screen.line(row)).unwrap_or(""));
        }
    }
    fn terminal_line_str(&self, index: usize) -> &str {
        core::str::from_utf8(&self.terminal_lines[index][..self.terminal_line_lens[index]])
            .unwrap_or("")
    }
}

/// Bytes in the UTF-8 character that starts with `lead`.
fn utf8_width(lead: u8) -> usize {
    match lead {
        0xf0..=0xff => 4,
        0xe0..=0xef => 3,
        0xc0..=0xdf => 2,
        _ => 1,
    }
}

fn terminal_submit(state: &mut DesktopState, shell: &mut shell::Shell<'_>) -> shell::Control {
    if state.terminal_awaiting_password {
        return terminal_submit_password(state, shell);
    }
    if state.terminal_passwd_stage.is_some() {
        return terminal_submit_passwd_stage(state);
    }
    let mut command: shell::Text<TERMINAL_INPUT_MAX> = shell::Text::new();
    let _ = command.push_str_checked(state.terminal_input_str());
    state.terminal_input = [0; TERMINAL_INPUT_MAX];
    state.terminal_input_len = 0;
    state.terminal_back = 0;
    state.terminal_history_index = 0;

    if linuxsh::claims(state, command.as_str()) {
        linuxsh::submit(state, command.as_str());
        return shell::Control::None;
    }
    // As in any terminal, `exit` closes it.
    if command.as_str().trim() == "exit" {
        state.app_close();
        return shell::Control::None;
    }
    if command.as_str().trim() == "duress" {
        let mut echo: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
        let _ = write!(echo, "{}> duress", state.display_name());
        state.terminal_push_wrapped(echo.as_str());
        state.terminal_passwd_stage = Some(PasswdStage::Current);
        state.terminal_passwd_duress = true;
        state.terminal_push_line("Duress PIN (empty to remove). Current password:");
        return shell::Control::None;
    }
    if command.as_str() == "glass" || command.as_str().starts_with("glass ") {
        let mut echo: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
        let _ = write!(echo, "{}> {}", state.display_name(), command.as_str());
        state.terminal_push_wrapped(echo.as_str());
        glass_command(state, command.as_str());
        return shell::Control::None;
    }
    if command.as_str() == "touchscreen" {
        let mut echo: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
        let _ = write!(echo, "{}> {}", state.display_name(), command.as_str());
        state.terminal_push_wrapped(echo.as_str());
        crate::i2c_touch::describe(|line| state.terminal_push_wrapped(line));
        return shell::Control::None;
    }
    if command.as_str() == "screentime" || command.as_str().starts_with("screentime ") {
        let mut echo: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
        let _ = write!(echo, "{}> {}", state.display_name(), command.as_str());
        state.terminal_push_wrapped(echo.as_str());
        screen_time_command(state, command.as_str());
        return shell::Control::None;
    }
    if command.as_str() == "theme" || command.as_str().starts_with("theme ") {
        let mut echo: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
        let _ = write!(echo, "{}> {}", state.display_name(), command.as_str());
        state.terminal_push_wrapped(echo.as_str());
        terminal_theme_command(state, command.as_str());
        return shell::Control::None;
    }

    let prefix = if shell.is_elevated() {
        "root"
    } else {
        state.display_name()
    };
    let mut prompt_line: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> = shell::Text::new();
    let _ = write!(prompt_line, "{}> {}", prefix, command.as_str());
    state.terminal_push_wrapped(prompt_line.as_str());

    let mut output: shell::Text<{ shell::MAX_OUTPUT }> = shell::Text::new();
    let control = shell.execute(command.as_str(), &mut output);
    if control == shell::Control::NeedsPassword {
        state.terminal_pending_command = [0; TERMINAL_INPUT_MAX];
        let bytes = command.as_str().as_bytes();
        let count = bytes.len().min(TERMINAL_INPUT_MAX);
        state.terminal_pending_command[..count].copy_from_slice(&bytes[..count]);
        state.terminal_pending_command_len = count;
        state.terminal_awaiting_password = true;
        state.terminal_push_line("Enter your account password:");
        return control;
    }
    if control == shell::Control::NeedsPasswordChange {
        state.terminal_passwd_stage = Some(PasswdStage::Current);
        state.terminal_push_line("Current password:");
        return control;
    }
    state.terminal_elevated = shell.is_elevated();
    let (executed, status, elevated, denied) = shell.diagnostics();
    serial::format(format_args!(
        "AEROS_SHELL_EXEC sequence={executed} status={status} elevations={elevated} denied={denied} verified=true\n",
    ));
    for line in output.as_str().split('\n') {
        state.terminal_push_wrapped(line);
    }
    control
}

/// Completes an `ear <command>` that came back as `Control::NeedsPassword`:
/// the line just typed is the password attempt itself, so unlike a normal
/// command it is never echoed into the scrollback and never reaches the
/// shell parser as text - only pass/fail crosses that line. On success the
/// original command actually runs now, with `Shell::note_authenticated`
/// opening a short reauth window so a run of several `ear` commands in a
/// row does not re-prompt for every one.
///
/// Shares `state.lockout` with the lock screen rather than having its own:
/// this is a second surface checking the same account credential, so a
/// brute-force attempt against `ear` counts against (and is throttled by)
/// the exact same exponential backoff, instead of getting a fresh free set
/// of tries just because it came from the terminal.
fn terminal_submit_password(
    state: &mut DesktopState,
    shell: &mut shell::Shell<'_>,
) -> shell::Control {
    let mut attempt = state.terminal_input;
    let attempt_len = state.terminal_input_len;
    state.terminal_input = [0; TERMINAL_INPUT_MAX];
    state.terminal_input_len = 0;
    state.terminal_back = 0;
    state.terminal_history_index = 0;
    let now = crate::time::monotonic_nanoseconds();
    if state.lockout.is_locked(now) {
        crate::auth::wipe(&mut attempt[..attempt_len]);
        let seconds = state.lockout.seconds_left(now);
        let mut message: shell::Text<64> = shell::Text::new();
        let _ = write!(message, "ear: too many attempts, wait {seconds}s");
        state.terminal_push_line(message.as_str());
        return shell::Control::None;
    }
    state.terminal_awaiting_password = false;
    let had_input = attempt_len > 0;
    let correct = had_input
        && !decoy()
        && state
            .credential
            .is_some_and(|credential| credential.verify(&attempt[..attempt_len]));
    crate::auth::wipe(&mut attempt[..attempt_len]);

    let mut command: shell::Text<TERMINAL_INPUT_MAX> = shell::Text::new();
    let pending_len = state.terminal_pending_command_len;
    let _ = command.push_str_checked(
        core::str::from_utf8(&state.terminal_pending_command[..pending_len]).unwrap_or(""),
    );
    state.terminal_pending_command = [0; TERMINAL_INPUT_MAX];
    state.terminal_pending_command_len = 0;
    if !correct {
        if had_input {
            state.lockout.record_failure(now);
            state.save_lockout();
        }
        state.terminal_push_line("ear: incorrect password");
        return shell::Control::None;
    }
    state.lockout.record_success();
    state.save_lockout();
    shell.note_authenticated();
    let mut output: shell::Text<{ shell::MAX_OUTPUT }> = shell::Text::new();
    let control = shell.execute(command.as_str(), &mut output);
    state.terminal_elevated = shell.is_elevated();
    let (executed, status, elevated, denied) = shell.diagnostics();
    serial::format(format_args!(
        "AEROS_SHELL_EXEC sequence={executed} status={status} elevations={elevated} denied={denied} verified=true\n",
    ));
    for line in output.as_str().split('\n') {
        if !line.is_empty() {
            state.terminal_push_line(line);
        }
    }
    control
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswdStage {
    Current,
    New,
    Confirm,
}

/// Advances the `passwd` state machine by one Enter: the line just typed is
/// this stage's answer, never echoed and never reaching the shell parser,
/// same reasoning as `terminal_submit_password`. No `shell::Shell` involved
/// anywhere here - unlike `ear`, changing the password never runs a shell
/// command, it only ever touches `state.credential`/`state.lockout`, so
/// this can (and is) unit-tested directly against a bare `DesktopState`.
fn terminal_submit_passwd_stage(state: &mut DesktopState) -> shell::Control {
    let Some(stage) = state.terminal_passwd_stage else {
        return shell::Control::None;
    };
    let mut attempt = state.terminal_input;
    let attempt_len = state.terminal_input_len;
    state.terminal_input = [0; TERMINAL_INPUT_MAX];
    state.terminal_input_len = 0;
    state.terminal_back = 0;
    match stage {
        PasswdStage::Current => {
            let now = crate::time::monotonic_nanoseconds();
            if state.lockout.is_locked(now) {
                crate::auth::wipe(&mut attempt[..attempt_len]);
                state.terminal_passwd_duress = false;
                let seconds = state.lockout.seconds_left(now);
                let mut message: shell::Text<64> = shell::Text::new();
                let _ = write!(message, "passwd: too many attempts, wait {seconds}s");
                state.terminal_push_line(message.as_str());
                state.terminal_passwd_stage = None;
                return shell::Control::None;
            }
            let had_input = attempt_len > 0;
            let correct = had_input
                && !decoy()
                && state
                    .credential
                    .is_some_and(|credential| credential.verify(&attempt[..attempt_len]));
            crate::auth::wipe(&mut attempt[..attempt_len]);
            if !correct {
                state.terminal_passwd_duress = false;
                if had_input {
                    state.lockout.record_failure(now);
                    state.save_lockout();
                }
                state.terminal_push_line("passwd: incorrect password");
                state.terminal_passwd_stage = None;
                return shell::Control::None;
            }
            state.lockout.record_success();
            state.save_lockout();
            state.terminal_passwd_stage = Some(PasswdStage::New);
            state.terminal_push_line(if state.terminal_passwd_duress {
                "New duress PIN:"
            } else {
                "New password:"
            });
        }
        PasswdStage::New => {
            state.terminal_passwd_new = [0; MAX_NAME];
            let count = attempt_len.min(MAX_NAME);
            state.terminal_passwd_new[..count].copy_from_slice(&attempt[..count]);
            state.terminal_passwd_new_len = count;
            crate::auth::wipe(&mut attempt[..attempt_len]);
            state.terminal_passwd_stage = Some(PasswdStage::Confirm);
            state.terminal_push_line(if state.terminal_passwd_duress {
                "Confirm the PIN:"
            } else {
                "Confirm new password:"
            });
        }
        PasswdStage::Confirm => {
            let matches = attempt_len == state.terminal_passwd_new_len
                && crate::auth::constant_time_eq(
                    &attempt[..attempt_len],
                    &state.terminal_passwd_new[..state.terminal_passwd_new_len],
                );
            let policy = crate::auth::check_password(
                &state.terminal_passwd_new[..state.terminal_passwd_new_len],
                state.username_str().as_bytes(),
            );
            crate::auth::wipe(&mut attempt[..attempt_len]);
            state.terminal_passwd_stage = None;
            if !matches {
                crate::auth::wipe(&mut state.terminal_passwd_new[..state.terminal_passwd_new_len]);
                state.terminal_passwd_new_len = 0;
                state.terminal_push_line("passwd: passwords did not match");
                state.terminal_passwd_duress = false;
                return shell::Control::None;
            }
            if core::mem::take(&mut state.terminal_passwd_duress) {
                let pin = &state.terminal_passwd_new[..state.terminal_passwd_new_len];
                let same = state
                    .credential
                    .is_some_and(|credential| credential.verify(pin));
                let message = if pin.is_empty() {
                    state.duress = None;
                    "duress: PIN removed"
                } else if pin.len() < 4 {
                    "duress: use at least 4 characters"
                } else if same {
                    "duress: it must be different from your password"
                } else {
                    state.duress = Some(crate::auth::Credential::new(pin, state.kdf_iterations));
                    "duress: PIN set. Signing in with it opens a decoy session"
                };
                crate::auth::wipe(&mut state.terminal_passwd_new[..state.terminal_passwd_new_len]);
                state.terminal_passwd_new_len = 0;
                state.save_duress();
                state.terminal_push_line(message);
                return shell::Control::None;
            }
            if let Err(reason) = policy {
                crate::auth::wipe(&mut state.terminal_passwd_new[..state.terminal_passwd_new_len]);
                state.terminal_passwd_new_len = 0;
                let mut message: shell::Text<64> = shell::Text::new();
                let _ = write!(message, "passwd: {reason}");
                state.terminal_push_line(message.as_str());
                return shell::Control::None;
            }
            state.credential = Some(crate::auth::Credential::new(
                &state.terminal_passwd_new[..state.terminal_passwd_new_len],
                state.kdf_iterations,
            ));
            crate::auth::wipe(&mut state.terminal_passwd_new[..state.terminal_passwd_new_len]);
            state.terminal_passwd_new_len = 0;
            state.save_account();
            state.terminal_push_line("passwd: password changed");
        }
    }
    shell::Control::None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopAction {
    Redraw,
    Idle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesktopKey {
    Tab,
    Activate,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Apps,
    Power,
    Search,
    BrightnessUp,
    BrightnessDown,
    Backspace,
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    NextTrack,
    PrevTrack,
    Delete,
    Rename,
    Home,
    End,
    Character(char),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipField {
    Search,
    Note,
    Name,
    Terminal,
    Url,
}

struct KeyDecoder {
    extended: bool,
    shift: bool,
    caps: bool,
    text_mode: bool,
}

impl KeyDecoder {
    const fn new() -> Self {
        Self {
            extended: false,
            shift: false,
            caps: false,
            text_mode: false,
        }
    }

    fn set_text_mode(&mut self, text_mode: bool) {
        self.text_mode = text_mode;
    }

    fn feed(&mut self, scancode: u8) -> Option<DesktopKey> {
        if scancode == 0xe0 {
            self.extended = true;
            return None;
        }
        let released = scancode & 0x80 != 0;
        let code = scancode & 0x7f;
        // Right Alt is AltGr: it selects the third/fourth layer of the layout.
        if self.extended && code == 0x38 {
            crate::keymap::set_altgr(!released);
            self.extended = false;
            return None;
        }
        if code == 0x2a || code == 0x36 {
            self.shift = !released;
            self.extended = false;
            return None;
        }
        if released {
            self.extended = false;
            return None;
        }
        if code == 0x3a {
            self.caps = !self.caps;
            return None;
        }
        if self.extended {
            self.extended = false;
            return match code {
                0x4b => Some(DesktopKey::Left),
                0x4d => Some(DesktopKey::Right),
                0x48 => Some(DesktopKey::Up),
                0x50 => Some(DesktopKey::Down),
                0x5b | 0x5c => Some(DesktopKey::Apps),
                0x5e => Some(DesktopKey::Power),
                0x30 => Some(DesktopKey::VolumeUp),
                0x2e => Some(DesktopKey::VolumeDown),
                0x20 => Some(DesktopKey::Mute),
                0x22 => Some(DesktopKey::PlayPause),
                0x19 => Some(DesktopKey::NextTrack),
                0x10 => Some(DesktopKey::PrevTrack),
                0x53 => Some(DesktopKey::Delete),
                0x47 => Some(DesktopKey::Home),
                0x4f => Some(DesktopKey::End),
                _ => None,
            };
        }
        match code {
            0x01 => Some(DesktopKey::Escape),
            0x0f => Some(DesktopKey::Tab),
            0x1c => Some(DesktopKey::Activate),
            0x0e => Some(DesktopKey::Backspace),
            0x39 if !self.text_mode => Some(DesktopKey::Activate),
            0x3c if !self.text_mode => Some(DesktopKey::Rename),
            0x3f if !self.text_mode => Some(DesktopKey::BrightnessDown),
            0x40 if !self.text_mode => Some(DesktopKey::BrightnessUp),
            _ => match crate::keymap::translate(code, self.shift, self.caps) {
                crate::keymap::Outcome::One(ch) => Some(DesktopKey::Character(ch)),
                // An accent that did not combine: the mark itself has
                // nowhere to go through this single-key interface, so
                // (as with the old ASCII-only path) only the character
                // typed after it comes through.
                crate::keymap::Outcome::Two(_, second) => Some(DesktopKey::Character(second)),
                crate::keymap::Outcome::Nothing => None,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    scale: Scale,
    offset: Point,
}

impl Layout {
    fn new(frame: &FrameBuffer) -> Self {
        Self::with_scale(frame, Self::full_scale(frame.width(), frame.height()))
    }

    /// The scale at which the whole desktop fills a screen this large.
    fn full_scale(width: usize, height: usize) -> Scale {
        let width_scale = width.saturating_mul(1_000) / DESIGN_WIDTH as usize;
        let height_scale = height.saturating_mul(1_000) / DESIGN_HEIGHT as usize;
        // Up to 4x: a 14-inch 2880x1800 panel needs about 3.8x to fill.
        let milli = width_scale.min(height_scale).clamp(500, 4_000) as u16;
        Scale::from_milli(milli).unwrap_or(Scale::ONE)
    }

    fn with_scale(frame: &FrameBuffer, scale: Scale) -> Self {
        let content_width = scale.logical(DESIGN_WIDTH);
        let content_height = scale.logical(DESIGN_HEIGHT);
        Self {
            scale,
            offset: Point::new(
                (frame.width() as i32 - content_width) / 2,
                (frame.height() as i32 - content_height) / 2,
            ),
        }
    }

    fn rect(self, value: Rect) -> Rect {
        let mut result = self.scale.rect(value);
        result.x = result.x.saturating_add(self.offset.x);
        result.y = result.y.saturating_add(self.offset.y);
        result
    }

    fn point(self, value: Point) -> Point {
        Point::new(
            self.offset.x.saturating_add(self.scale.logical(value.x)),
            self.offset.y.saturating_add(self.scale.logical(value.y)),
        )
    }

    fn radii(self, value: CornerRadii) -> CornerRadii {
        self.scale.radii(value)
    }

    fn frost(self, value: FrostStyle) -> FrostStyle {
        value.scaled(self.scale)
    }

    fn to_logical(self, value: Point) -> Point {
        Point::new(
            self.scale.invert(value.x.saturating_sub(self.offset.x)),
            self.scale.invert(value.y.saturating_sub(self.offset.y)),
        )
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub struct DesktopReport {
    pub wallpaper: bool,
    pub dock: bool,
    pub app_switcher: bool,
    pub quick_settings: bool,
    pub window: bool,
    pub button: bool,
    pub input: bool,
    pub verified: bool,
}

/// Checks the window open/close animation curves frame by frame (a
/// screenshot can't catch a 150 ms animation mid-flight): the close is the
/// exact mirror of the open (920 -> 1000 permille and back), both move
/// monotonically, both stay centred, and "no close time" means no animation.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn window_animation_self_test() -> bool {
    let base = Rect::new(100, 100, 1000, 500);
    let start = 1_000_000u64;
    let mut ok = true;
    let mut last_open = 0;
    let mut last_close = i32::MAX;
    for step in 0..=8u64 {
        let now = start + WINDOW_OPEN_NS * step / 8;
        let open = window_open_scale(base, start, now);
        let close = window_close_scale(base, start, now);
        ok &= (open.width + close.width - 1920).abs() <= 2;
        ok &= open.width >= last_open && close.width <= last_close;
        ok &= (open.x * 2 + open.width - (base.x * 2 + base.width)).abs() <= 1;
        ok &= (close.y * 2 + close.height - (base.y * 2 + base.height)).abs() <= 1;
        if step == 0 {
            ok &= open.width == 920 && close.width == 1000;
        }
        if step == 8 {
            ok &= open.width == 1000 && close.width == 920;
        }
        last_open = open.width;
        last_close = close.width;
    }
    ok &= window_close_scale(base, 0, start).width == 1000;
    ok
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn render_self_test(real_frame: &mut FrameBuffer, fonts: &FontCatalog) -> DesktopReport {
    let button_report = button::self_test();
    let input = input_self_test();
    let Some(ui_font) = fonts.ui() else {
        return empty_report(button_report.verified, input);
    };
    let Some(mono_font) = fonts.mono() else {
        return empty_report(button_report.verified, input);
    };
    let info = real_frame.info();
    let required = info.stride.saturating_mul(info.height);
    let mut staging = if required <= screen_capacity() {
        let address = desktop_buffer().as_mut_ptr();
        unsafe {
            FrameBuffer::new(FrameBufferInfo {
                address,
                size: required.saturating_mul(core::mem::size_of::<u32>()),
                ..info
            })
        }
        .tracked()
    } else {
        unsafe { FrameBuffer::new(info) }
    };
    let frame = &mut staging;
    draw_wallpaper(frame);
    let layout = Layout::with_scale(frame, Scale::ONE);
    let state = DesktopState::new();
    let now = crate::time::monotonic_nanoseconds();
    let (dock, controls) = {
        let mut painter = Painter::new(frame);
        draw_dock(&mut painter, layout, ui_font, &state, true, false, now)
    };
    let apps = {
        let mut painter = Painter::new(frame);
        draw_app_switcher(&mut painter, layout, ui_font, &state, now, false, 0, false)
    };
    let quick = {
        let mut painter = Painter::new(frame);
        panels::draw_quick(&mut painter, layout, ui_font, &state, now)
    };
    let window = {
        let mut window_state = state.clone();
        window_state.app = DesktopApp::Settings;
        let mut painter = Painter::new(frame);
        let settings = draw_window(
            &mut painter,
            layout,
            ui_font,
            mono_font,
            &window_state,
            now,
            false,
        );
        window_state.app = DesktopApp::Browser;
        let browser = draw_window(
            &mut painter,
            layout,
            ui_font,
            mono_font,
            &window_state,
            now,
            false,
        );
        window_state.app = DesktopApp::Terminal;
        let terminal = draw_window(
            &mut painter,
            layout,
            ui_font,
            mono_font,
            &window_state,
            now,
            false,
        );
        settings && browser && terminal
    };
    let session = {
        let mut painter = Painter::new(frame);
        let mut screen_state = state.clone();
        screen_state.screen = Screen::Language;
        let language = draw_setup(&mut painter, layout, ui_font, &screen_state);
        screen_state.screen = Screen::Keyboard;
        let keyboard = draw_setup(&mut painter, layout, ui_font, &screen_state);
        screen_state.screen = Screen::Welcome;
        let welcome = draw_setup(&mut painter, layout, ui_font, &screen_state);
        screen_state.screen = Screen::Password;
        let password = draw_setup(&mut painter, layout, ui_font, &screen_state);
        let lock = draw_lock(&mut painter, layout, ui_font, &screen_state, now, false);
        let signin = draw_signin(&mut painter, layout, ui_font, &screen_state, now, false);
        language && keyboard && welcome && password && lock && signin
    };
    let shell_ui = {
        let bounds = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
        let mut painter = Painter::new(frame);
        let mut ui_state = state;
        ui_state.screen = Screen::Desktop;
        ui_state.power_open = true;
        ui_state.power_at_ns = now.saturating_sub(2_000_000_000);
        ui_state.power_flyout = true;
        ui_state.power_flyout_ns = now.saturating_sub(2_000_000_000);
        ui_state.ctx_open = true;
        ui_state.ctx_at_ns = now.saturating_sub(2_000_000_000);
        ui_state.ctx_origin = Point::new(200, 120);
        ui_state.search_open = true;
        ui_state.search_at_ns = now.saturating_sub(2_000_000_000);
        ui_state.notif_open = true;
        ui_state.notif_at_ns = now.saturating_sub(2_000_000_000);
        crate::notify::push(0, "Self test", "A notification for the render check");
        let power = shellui::draw_power_menu(&mut painter, layout, ui_font, bounds, &ui_state, now);
        shellui::draw_lockout(&mut painter, layout, ui_font, bounds, 42, now, now);
        panels::draw_toast(&mut painter, layout, ui_font, &ui_state, now);
        panels::draw_notify_stack(&mut painter, layout, ui_font, &ui_state, now);
        panels::draw_context(&mut painter, layout, ui_font, &ui_state, now);
        panels::draw_clipboard_panel(&mut painter, layout, ui_font, &ui_state, now);
        panels::draw_hud(&mut painter, layout, &ui_state, now);
        search::draw_search(&mut painter, layout, ui_font, &ui_state, now);
        ui_state.aero_open = true;
        ui_state.aero_at_ns = now.saturating_sub(2_000_000_000);
        ui_state.aero_len = 3;
        ui_state.aero_input[..3].copy_from_slice(b"Hi?");
        ui_state.aero_ask();
        ui_state.aero_asked_ns = now.saturating_sub(1_900_000_000);
        ui_state.aero_text_ns = ui_state.aero_asked_ns;
        ui_state.aero_tick(now);
        ui_state.aero_born = [ui_state.aero_asked_ns; aero::AERO_WORDS_MAX];
        aero::draw_aero(&mut painter, layout, ui_font, &ui_state, now);
        #[cfg(feature = "boot-test")]
        let asks = permission::self_test(&mut ui_state);
        #[cfg(not(feature = "boot-test"))]
        let asks = true;
        ui_state.ask_permission(
            permission::Asker::App(1),
            format_args!("Files is asking for microphone permission"),
            format_args!("A detail long enough to need a second line on the card it is drawn on."),
            permission::Allowed::Power(shellui::PowerAction::Sleep),
        );
        permission::draw_permission(&mut painter, layout, ui_font, &ui_state, now);
        crate::notify::clear();
        power && asks
    };
    draw_cursor_at(frame, 40, 40);
    #[cfg(feature = "boot-test")]
    let _ = crate::aero_look::self_test(frame);
    let wallpaper = wallpaper_valid();
    let dock = dock && controls;
    let app_switcher = apps;
    let quick_settings = quick;
    let verified = wallpaper
        && dock
        && app_switcher
        && quick_settings
        && window
        && session
        && shell_ui
        && button_report.verified
        && input;
    DesktopReport {
        wallpaper,
        dock,
        app_switcher,
        quick_settings,
        window,
        button: button_report.verified,
        input,
        verified,
    }
}

/// The user's own background is kept whole.
#[cfg(feature = "boot-test")]
pub fn wallpaper_self_test() -> bool {
    wallpaper::self_test()
}

/// The password card's rules, on a desktop of its own that saves nothing.
#[cfg(feature = "boot-test")]
pub fn secret_self_test() -> bool {
    secret::self_test(&mut DesktopState::new())
}

/// Logs what memory is used for, 1, 3 and 10 minutes after the start.
fn note_memory() {
    static NOTED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let relaxed = core::sync::atomic::Ordering::Relaxed;
    let count = NOTED.load(relaxed);
    let Some(minutes) = [1u64, 3, 10].get(count) else {
        return;
    };
    if crate::time::monotonic_nanoseconds() < minutes * 60_000_000_000 {
        return;
    }
    NOTED.store(count + 1, relaxed);
    let (total, used) = crate::sysmon::memory();
    let (pool, pool_used) = crate::memory::pool_pages();
    let heap = crate::heap::HEAP.stats();
    #[cfg(feature = "linux-drivers")]
    let drivers = crate::linux::driver_bytes();
    #[cfg(not(feature = "linux-drivers"))]
    let drivers = 0u64;
    let line = format_args!(
        "AEROS_MEMORY_USE minutes={minutes} total_mib={} used_mib={} linux_mib={} programs_mib={}/{} heap_mib={}/{} drivers_mib={}",
        total >> 20,
        used >> 20,
        crate::svm::linux_memory_bytes() >> 20,
        pool_used >> 8,
        pool >> 8,
        heap.total_bytes.saturating_sub(heap.free_bytes) >> 20,
        heap.total_bytes >> 20,
        drivers >> 20,
    );
    serial::format(format_args!("{line}\n"));
    #[cfg(feature = "linux-drivers")]
    crate::linux::log_line(line);
    let mut list = alloc::string::String::new();
    let _ = write!(
        list,
        "AEROS_MEMORY_HOLDERS start_mib={}",
        crate::memory::TAKEN_AT_START.load(relaxed) >> 8
    );
    let places = [
        ("", crate::memory::biggest_holders()),
        (" taken:", crate::memory::biggest_takers()),
    ];
    for (title, places) in places {
        let _ = list.write_str(title);
        for (file, line, bytes) in places {
            if bytes >= 1 << 20 {
                let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
                let _ = write!(list, " {name}:{line}={}", bytes >> 20);
            }
        }
    }
    serial::format(format_args!("{}\n", list.as_str()));
    #[cfg(feature = "linux-drivers")]
    crate::linux::log_line(format_args!("{}", list.as_str()));
}

pub fn run(frame: &mut FrameBuffer, fonts: &FontCatalog, shell_info: shell::SystemInfo<'_>) -> ! {
    let mut state = DesktopState::new();
    // The boot self-test quarantines a test file; only later events are news.
    state.shield_seen = crate::antivirus::event_seq();
    #[cfg(not(feature = "boot-test"))]
    {
        state.persist_account = true;
        wallpaper::load_choice();
        wallpaper::tell_start_menu();
        state.apply_saved_prefs();
        if state.load_account() {
            state.screen = Screen::Lock;
        }
    }
    {
        // Boot splash first; setup then fades in from dark once it ends.
        let started = crate::time::monotonic_nanoseconds().max(1);
        BOOT_SPLASH_START_NS.store(started, Ordering::Relaxed);
        crate::framebuffer::hold_full_brightness(true);
        crate::audio::play_effect(crate::sfx::Effect::Boot);
        state.screen_transition_at_ns = started + BOOT_SPLASH_NS;
        state.motion_until_ns = started + BOOT_SPLASH_NS + SCREEN_TRANSITION_NS + 100_000_000;
    }
    let mut shell = shell::Shell::new(shell_info, true);
    // Only the live desktop's own terminal requires re-entering the
    // account password for `ear` - every other `Shell::new` caller
    // (self-tests, the boot sequence's own internal use) is unaffected.
    shell.require_reauth();
    shell.set_interactive(true);
    shell.set_terminal_size(SHELL_HISTORY_LINES as u16, SHELL_LINE_MAX as u16);
    {
        let mut startup_output: shell::Text<{ shell::MAX_OUTPUT }> = shell::Text::new();
        shell.run_startup_script(&mut startup_output);
        for line in startup_output.as_str().split('\n') {
            if !line.is_empty() {
                state.terminal_push_line(line);
            }
        }
    }
    let mut decoder = KeyDecoder::new();
    let mut cursor = CursorSprite::new();
    crate::mouse::set_bounds(frame.width(), frame.height());
    serial::format(format_args!(
        "AEROS_DESKTOP_STATE bytes={}\n",
        core::mem::size_of::<DesktopState>()
    ));
    let _ = present_desktop_mode(frame, fonts, &state, true);
    cursor.paint(frame, cursor_target(frame));
    crate::scheduler::outside_kernel(|| crate::virtio_gpu::publish(frame));
    serial::line(
        "AEROS_DESKTOP_RUNTIME active=true keyboard_navigation=true terminal_hotkey=t atomic_present=true session=setup->login->desktop pointer=true",
    );
    arch::enable_interrupts();
    arch::apic::start_timer(MOTION_TICK_HZ);
    let mut minute = crate::rtc::unix_seconds() / 60;
    let mut pointer_generation = crate::mouse::state().generation;
    let mut last_pass_ns = 0u64;
    let mut pointer_down = false;
    let mut right_was_down = false;
    let mut idle_ticks: u32 = 0;
    let mut settle_repaints: u32 = 12;
    let mut motion_animating = false;
    let mut dock_label = None;
    let mut aero_frame_ns = 0u64;
    let mut last_ambient_ns = 0u64;
    let mut last_pointer_event_ns = 0u64;
    let mut last_paint_cost_ns = 0u64;
    let mut blink_phase = true;
    let mut setup_caret = true;
    let mut linux_screen_hash = 0u64;
    let mut linux_last_paint_ns = 0u64;
    let mut seam_frames = SeamFrames::default();
    let mut linux_whole = false;
    let mut linux_told_hz = false;
    let mut guest_ptr = GuestPointer::new();
    let mut guest_keys = guestinput::Keys::new();
    let mut guest_front = 0;
    let mut seam_generation_seen = 0u32;
    let mut last_web_paint_ns = 0u64;
    // Clipboard shortcuts: modifier state, the guest's clipboard sequence we
    // last took, a scratch buffer, and a paste to replay into the guest once
    // its agent has taken over the new clipboard text.
    let mut ext_pending = false;
    let mut ctrl_down = false;
    let mut alt_down = false;
    let mut shift_held = false;
    let mut meta_down = false;
    let mut swallow_v = false;
    let mut meta_used = false;
    let mut guest_clip_seen = 0u32;
    let clip_buf = crate::clipboard::scratch();
    let mut guest_paste_at: Option<u64> = None;
    let mut swallow_l = false;
    let mut last_pointer_pos = (0i32, 0i32);
    let mut touch_down: Option<(i32, i32)> = None;
    let mut touch_last_y = 0i32;
    let mut touch_moved = false;
    let mut last_input_ns = crate::time::monotonic_nanoseconds();
    let mut splash_was_active = true;
    let mut turn_started_ns = crate::time::monotonic_nanoseconds();
    let mut logged_view = ("", "", "", false);
    let mut logged_at_ns = 0u64;
    let (mut frames_since_log, mut worst_since_log_ns) = (0u32, 0u64);
    let mut screen_time_last_ns = crate::time::monotonic_nanoseconds();
    let (mut redraw_done, mut secret_drawn) = (false, false);
    let mut interrupts_missed = false;
    loop {
        let mut redraw = false;
        let splash_active = boot_splash(crate::time::monotonic_nanoseconds()).is_some();
        if splash_active && state.screen == Screen::Lock {
            crate::brain::standby();
        }
        // A splash held for Linux ends later than planned: the next screen's
        // fade-in starts now.
        if splash_was_active && !splash_active {
            // The screen is dark at this moment: back to the saved brightness.
            crate::framebuffer::hold_full_brightness(false);
            let now = crate::time::monotonic_nanoseconds();
            last_input_ns = now;
            state.screen_transition_at_ns = now;
            state.motion_until_ns = state
                .motion_until_ns
                .max(now + SCREEN_TRANSITION_NS + 100_000_000);
            redraw = true;
        }
        splash_was_active = splash_active;
        // Programs get a share of the kernel for what the last frame took,
        // less what they had of it while the frame waited for the screen.
        let turn_ns = crate::time::monotonic_nanoseconds().saturating_sub(turn_started_ns);
        // While something moves the desktop never idles, so nothing else would
        // switch interrupts back on: the mouse and the keyboard need them.
        if !arch::interrupts_enabled() {
            if !core::mem::replace(&mut interrupts_missed, true) {
                serial::line("AEROS_DESKTOP_INTERRUPTS left off in a pass");
            }
            arch::enable_interrupts();
        }
        let owed = (turn_ns / 2).saturating_sub(crate::scheduler::take_lent());
        crate::scheduler::share_kernel(owed.clamp(SHARE_MIN_NS, SHARE_MAX_NS), SHARE_QUIET_NS);
        turn_started_ns = crate::time::monotonic_nanoseconds();
        #[cfg(feature = "serial-stamps")]
        crate::serial::print_samples();
        crate::acpi_events::poll();
        crate::memory::tend_pool(false);
        note_memory();
        if crate::acpi_events::take_power_button()
            && state.power_action == shellui::PowerAction::None
        {
            serial::line("AEROS_POWER_BUTTON action=shutdown");
            state.start_power_action(shellui::PowerAction::Shutdown);
            redraw = true;
        }
        if let Some(action) = state.power_due(crate::time::monotonic_nanoseconds()) {
            match action {
                shellui::PowerAction::Restart => {
                    serial::line("AEROS_REBOOT_REQUESTED source=power-menu authorized=true");
                    arch::reboot();
                }
                shellui::PowerAction::Respring => {
                    serial::line("AEROS_RESPRING");
                    state.respring();
                    redraw = true;
                }
                _ => {
                    let power = crate::power::current();
                    serial::line("AEROS_SHUTDOWN source=power-menu filesystems=safe");
                    if power.ready {
                        crate::power::shutdown(&power);
                    } else {
                        arch::halt_forever();
                    }
                }
            }
        }
        // Saved once the welcome screen has settled, or at once if it was
        // clicked through sooner.
        if state.account_unsaved
            && (state.screen != Screen::Welcome
                || crate::time::monotonic_nanoseconds()
                    >= state.screen_transition_at_ns + 700_000_000)
        {
            state.account_unsaved = false;
            state.save_account();
        }
        if !splash_active
            && state.screen == Screen::Welcome
            && crate::time::monotonic_nanoseconds()
                >= state.screen_transition_at_ns + flow::WELCOME_NS
        {
            state.set_screen(Screen::Lock);
            redraw = true;
        }
        if state.screenshot_at_ns != 0
            && crate::time::monotonic_nanoseconds() >= state.screenshot_at_ns
        {
            state.screenshot_at_ns = 0;
            save_screenshot(frame, state.screenshot_part.take());
        }
        if state.aero_look_at_ns != 0 {
            state.aero_look(frame);
            redraw = true;
        }
        while let Some(scancode) = keyboard::pop_scancode_in_turn() {
            // M on the boot screen silences the chime (and is not typed).
            if splash_active && scancode == 0x32 && crate::sfx::stop_boot_chime() {
                serial::line("AEROS_BOOT_CHIME muted");
                continue;
            }
            // Keys typed ahead of the boot splash still count on the lock and
            // sign-in screens (a password typed as soon as the machine starts).
            if splash_active && !matches!(state.screen, Screen::Lock | Screen::Login) {
                continue;
            }
            if state.osk_pending > 0 {
                state.osk_pending -= 1;
            } else if state.touch_mode {
                state.touch_mode = false;
                redraw = true;
            }
            let input_before_ns = last_input_ns;
            last_input_ns = crate::time::monotonic_nanoseconds();
            let was_extended = ext_pending;
            ext_pending = scancode == 0xe0;
            let code = scancode & 0x7f;
            let released = scancode & 0x80 != 0;
            // Linux learns of a key's release also when AerOS took over since
            // (Alt+Tab, Super+Space), or it would keep the key held down.
            // Shift stays down in it while it is locked.
            let to_linux = &mut crate::svm::linux_feed_scancode;
            let locked = matches!(code, 0x2a | 0x36) && SHIFT_LOCK.load(Ordering::Relaxed);
            if released && scancode != 0xe0 && !locked {
                guest_keys.release(code, was_extended, to_linux);
            }
            if scancode != 0xe0 {
                if code == 0x1d {
                    ctrl_down = !released;
                    CTRL_HELD.store(ctrl_down, Ordering::Relaxed);
                }
                if was_extended && (code == 0x5b || code == 0x5c) {
                    meta_down = !released;
                } else if meta_down && !released {
                    // Super was used as a modifier: releasing it later must
                    // not also open the app switcher.
                    meta_used = true;
                }
            }
            if scancode != 0xe0 && !was_extended {
                match code {
                    0x38 => {
                        alt_down = !released;
                        if released && state.switcher_open {
                            state.switcher_commit();
                            redraw = true;
                        }
                    }
                    0x2a | 0x36 => {
                        shift_held = !released;
                        SHIFT_HELD.store(shift_held, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
            if state.idle.dark() {
                // The key that wakes the screen does nothing else; one that
                // is let go, or for the volume, doesn't wake it.
                if !released && scancode != 0xe0 && !idle::is_media_key(was_extended, code) {
                    continue;
                }
                last_input_ns = input_before_ns;
            }
            if state.screen == Screen::Desktop && !released && scancode != 0xe0 {
                if !was_extended && code == 0x0f && alt_down {
                    redraw |= state.switcher_step(shift_held);
                    continue;
                }
                // Ctrl+Shift+Esc, where people look for the task manager.
                if !was_extended && code == 0x01 && ctrl_down && shift_held {
                    let now = crate::time::monotonic_nanoseconds();
                    state.open_tasks(now);
                    redraw = true;
                    continue;
                }
                // Alt+F4 closes the window in front, as on other systems.
                if !was_extended && code == 0x3e && alt_down && state.close_front() {
                    redraw = true;
                    continue;
                }
                if state.switcher_open {
                    if was_extended && matches!(code, 0x4b | 0x4d) {
                        state.switcher_step(code == 0x4b);
                    } else if !was_extended && code == 0x01 {
                        state.switcher_cancel();
                    } else if !was_extended && code == 0x1c {
                        state.switcher_commit();
                    }
                    redraw = true;
                    continue;
                }
            }
            // Print Screen: save a picture of the screen to /home/Pictures.
            if was_extended && code == 0x37 && !released && state.screen == Screen::Desktop {
                save_screenshot(frame, None);
                continue;
            }
            if state.screen == Screen::Desktop
                && meta_down
                && !released
                && !was_extended
                && scancode != 0xe0
                && let Some(action) = super_shortcut(&mut state, code)
            {
                meta_used = true;
                redraw |= action;
                continue;
            }
            if state.screen == Screen::Desktop
                && meta_down
                && !released
                && was_extended
                && matches!(code, 0x48 | 0x4b | 0x4d | 0x50)
                && state.linux_window_key(Layout::new(frame), code)
            {
                meta_used = true;
                redraw = true;
                continue;
            }
            if state.screen == Screen::Desktop
                && meta_down
                && !released
                && was_extended
                && matches!(code, 0x48 | 0x50)
                && state.app != DesktopApp::None
            {
                meta_used = true;
                if code == 0x48 {
                    state.toggle_maximize();
                } else {
                    state.set_app(DesktopApp::None);
                    state.promote_behind();
                }
                redraw = true;
                continue;
            }
            // Ctrl+W / Ctrl+Q close the window in front; Ctrl+Shift+Esc opens
            // Settings > About (what's running and how busy the system is).
            if state.screen == Screen::Desktop
                && ctrl_down
                && !released
                && !was_extended
                && scancode != 0xe0
                && !guest_has_keyboard(&state)
                && state.app != DesktopApp::Terminal
                && !state.card_open()
            {
                if matches!(code, 0x11 | 0x10) && state.app != DesktopApp::None {
                    state.app_close();
                    redraw = true;
                    continue;
                }
                if code == 0x01 && shift_held {
                    state.set_overlay(Overlay::None);
                    state.set_app(DesktopApp::Settings);
                    state.settings_show_page(settings_ui::PAGE_ABOUT);
                    redraw = true;
                    continue;
                }
            }
            if state.screen == Screen::Desktop {
                // Super+Space: search.
                if scancode != 0xe0 && code == 0x39 && !was_extended && !released && meta_down {
                    meta_used = true;
                    redraw |= state.handle(DesktopKey::Search) == DesktopAction::Redraw;
                    continue;
                }
                // Super+L: lock the session.
                if scancode != 0xe0 && code == 0x26 && !was_extended {
                    if !released && meta_down {
                        meta_used = true;
                        swallow_l = true;
                        redraw |= state.lock_session();
                        continue;
                    }
                    if released && swallow_l {
                        swallow_l = false;
                        continue;
                    }
                }
                // Super+V: clipboard history.
                if scancode != 0xe0 && code == 0x2f && !was_extended {
                    if !released && meta_down {
                        let opening = !state.clip_open;
                        if opening {
                            state.close_popups();
                        }
                        state.clip_open = opening;
                        state.clip_at_ns = crate::time::monotonic_nanoseconds();
                        state.motion_until_ns =
                            state.motion_until_ns.max(state.clip_at_ns + 700_000_000);
                        state.clip_selected = 0;
                        state.set_overlay(Overlay::None);
                        meta_used = true;
                        swallow_v = true;
                        redraw = true;
                        continue;
                    }
                    if released && swallow_v {
                        swallow_v = false;
                        continue;
                    }
                }
                if state.clip_open {
                    // The popup owns the keyboard: nothing reaches the guest
                    // or the desktop until it closes.
                    if scancode != 0xe0 && !released {
                        match (was_extended, code) {
                            (_, 0x01) => state.clip_open = false,
                            (true, 0x48) => {
                                state.clip_selected = state.clip_selected.saturating_sub(1)
                            }
                            (true, 0x50)
                                if state.clip_selected + 1 < crate::clipboard::get().len() =>
                            {
                                state.clip_selected += 1;
                            }
                            (true, 0x53) => {
                                crate::clipboard::get().clear();
                                state.clip_selected = 0;
                            }
                            (false, 0x1c) | (false, 0x02..=0x0a) => {
                                let index = if code == 0x1c {
                                    state.clip_selected
                                } else {
                                    (code - 0x02) as usize
                                };
                                if index < crate::clipboard::get().len() {
                                    crate::clipboard::get().select(index);
                                    // Hand the pick to the guest even when it
                                    // was already the newest entry.
                                    state.clip_synced = u32::MAX;
                                    state.clip_open = false;
                                    if guest_has_keyboard(&state) {
                                        guest_paste_at = Some(
                                            crate::time::monotonic_nanoseconds() + 150_000_000,
                                        );
                                    } else if let Some(field) = state.clip_field() {
                                        let len = crate::clipboard::get().entry(0).len();
                                        clip_buf[..len]
                                            .copy_from_slice(crate::clipboard::get().entry(0));
                                        state.clip_field_paste(field, &clip_buf[..len]);
                                    }
                                }
                            }
                            _ => {}
                        }
                        redraw = true;
                    }
                    continue;
                }
            }
            // Game mode: Shift+< latches Shift for the game (pressed once for
            // it, released when unlatched); the real Shift's release is held
            // back meanwhile.
            if game_mode() && state.screen == Screen::Desktop && !was_extended && scancode != 0xe0 {
                if code == 0x56 && !released && shift_held {
                    let locked = !SHIFT_LOCK.load(Ordering::Relaxed);
                    SHIFT_LOCK.store(locked, Ordering::Relaxed);
                    crate::svm::linux_feed_scancode(if locked { 0x2a } else { 0xaa });
                    crate::notify::push(
                        1,
                        if locked {
                            "Shift locked"
                        } else {
                            "Shift released"
                        },
                        "",
                    );
                    redraw = true;
                    continue;
                }
                if SHIFT_LOCK.load(Ordering::Relaxed) && matches!(scancode, 0xaa | 0xb6) {
                    continue;
                }
            }
            // With the Linux window up, the keyboard belongs to the guest:
            // every scancode byte goes to its emulated PS/2 controller
            // untouched, except F10, which is the way back to AerOS. Not
            // while an AerOS panel or window is in front of it.
            if guest_has_keyboard(&state) {
                if scancode == 0x43 && state.app == DesktopApp::Linux {
                    // F9: 1:1 / fit-to-window.
                    LINUX_ZOOM.fetch_xor(true, core::sync::atomic::Ordering::Relaxed);
                    redraw = true;
                } else if scancode == 0x44 {
                    if state.seamless.enabled {
                        state.seamless.focus = 0;
                    } else {
                        state.set_app(DesktopApp::None);
                    }
                    redraw = true;
                } else {
                    guest_keys.press(scancode, was_extended, to_linux);
                }
                continue;
            }
            // Ctrl+A on the desktop picks every item on it.
            if ctrl_down
                && !was_extended
                && !released
                && code == 0x1e
                && state.screen == Screen::Desktop
                && matches!(state.app, DesktopApp::None | DesktopApp::Files)
                && state.overlay == Overlay::None
                && !state.text_input_active()
            {
                if state.app == DesktopApp::Files {
                    state.files_pick_all();
                } else {
                    state.desk_select_all();
                }
                redraw = true;
                continue;
            }
            // Files: Ctrl+H shows or hides hidden items; Ctrl+Shift+H hides
            // or unhides the selected one.
            if ctrl_down
                && !was_extended
                && !released
                && code == 0x23
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Files
                && state.overlay == Overlay::None
                && state.files_mode == FilesMode::Browsing
            {
                if shift_held {
                    state.files_toggle_hidden_selected();
                } else {
                    state.files_toggle_show_hidden();
                }
                redraw = true;
                continue;
            }
            // Files: Ctrl+L types a path; Shift+F10 opens the item menu.
            if !was_extended
                && !released
                && ((ctrl_down && code == 0x26) || (shift_held && code == 0x44))
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Files
                && state.overlay == Overlay::None
                && state.files_mode == FilesMode::Browsing
                && !state.ctx_open
            {
                if code == 0x26 {
                    state.files_path_editing = true;
                    state.files_path_fresh = true;
                    state.files_searching = false;
                    state.files_path_input = state.files_path;
                } else {
                    state.open_files_menu_keyboard();
                }
                redraw = true;
                continue;
            }
            // Files: Ctrl+C / Ctrl+X / Ctrl+V set a file aside and place it.
            if ctrl_down
                && !was_extended
                && !released
                && matches!(code, 0x2d..=0x2f)
                && state.screen == Screen::Desktop
                && matches!(state.app, DesktopApp::Files | DesktopApp::None)
                && state.overlay == Overlay::None
                && state.files_mode == FilesMode::Browsing
                && !state.card_open()
                && !state.search_open
                && icons::get().renaming.is_none()
            {
                match (code, state.app) {
                    (0x2f, DesktopApp::Files) => state.files_paste(),
                    (0x2f, _) => state.desk_paste(),
                    (_, DesktopApp::Files) => state.files_copy_selected(code == 0x2d),
                    _ => state.desk_copy(code == 0x2d),
                }
                redraw = true;
                continue;
            }
            // Files and the desktop: Ctrl+Z takes the last file work back,
            // Ctrl+Shift+Z or Ctrl+Y does it again.
            if ctrl_down
                && !was_extended
                && !released
                && state.screen == Screen::Desktop
                && matches!(state.app, DesktopApp::Files | DesktopApp::None)
                && state.overlay == Overlay::None
                && state.files_mode == FilesMode::Browsing
                && !state.card_open()
                && !state.ctx_open
                && icons::get().renaming.is_none()
                && matches!(code, 0x11 | 0x15 | 0x2c)
                && let Some(letter @ (b'z' | b'y')) = crate::keymap::ascii(code, false, false)
            {
                state.files_undo(shift_held || letter == b'y');
                redraw = true;
                continue;
            }
            // Page Up / Page Down turn a page in the lists.
            if was_extended
                && !released
                && (code == 0x49 || code == 0x51)
                && state.screen == Screen::Desktop
                && state.overlay == Overlay::None
                && state.list_wheel(if code == 0x49 { -4 } else { 4 })
            {
                redraw = true;
                continue;
            }
            // Page Up / Page Down scroll the Terminal back and forward (a
            // program in raw mode gets them as keys).
            if was_extended
                && !released
                && (code == 0x49 || code == 0x51)
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Terminal
                && !state.card_open()
            {
                let _ = decoder.feed(scancode);
                if shell.job_mode().is_some_and(|(canonical, _)| !canonical) {
                    let _ = shell.job_send(if code == 0x49 { b"\x1b[5~" } else { b"\x1b[6~" });
                } else if !state.terminal_screen_live {
                    let page = SHELL_HISTORY_LINES as i32 - 1;
                    state.terminal_scroll_by(if code == 0x49 { page } else { -page });
                }
                redraw = true;
                continue;
            }
            // Ctrl+C for a command running in Debian (Linux mode).
            if ctrl_down
                && !was_extended
                && !released
                && code == 0x2e
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Terminal
                && !state.card_open()
                && linuxsh::interrupt(&mut state)
            {
                redraw = true;
                continue;
            }
            // Ctrl+C / Ctrl+D / Ctrl+Z for the program the terminal is running.
            if ctrl_down
                && !was_extended
                && !released
                && (code == 0x2e || code == 0x20 || code == 0x2c)
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Terminal
                && !state.card_open()
                && shell.job_running()
            {
                let tty = shell.job_mode().is_some();
                if code == 0x2c {
                    if tty {
                        let _ = shell.job_send(&[0x1a]);
                    }
                } else if code == 0x2e {
                    if !tty {
                        state.terminal_job_output("^C\n");
                    }
                    state.terminal_input = [0; TERMINAL_INPUT_MAX];
                    state.terminal_input_len = 0;
                    state.terminal_back = 0;
                    shell.job_interrupt();
                } else {
                    // What is typed so far goes first, as on a terminal.
                    let length = state.terminal_input_len;
                    if tty && length > 0 {
                        let typed = state.terminal_input;
                        let _ = shell.job_send(&typed[..length]);
                        state.terminal_input = [0; TERMINAL_INPUT_MAX];
                        state.terminal_input_len = 0;
                        state.terminal_back = 0;
                    }
                    shell.job_end_input();
                }
                redraw = true;
                continue;
            }
            if ctrl_down && !was_extended && !released && state.web_shortcut(code) {
                redraw = true;
                continue;
            }
            // Ctrl+C / Ctrl+X / Ctrl+V in AerOS's own text fields (a focused
            // Linux window got the keys above and handles them itself).
            if ctrl_down
                && !was_extended
                && !released
                && matches!(code, 0x2d..=0x2f)
                && let Some(field) = state.clip_field()
            {
                if code == 0x2f {
                    if let Some(current) = crate::clipboard::get().current() {
                        let len = current.len();
                        clip_buf[..len].copy_from_slice(current);
                        state.clip_field_paste(field, &clip_buf[..len]);
                    }
                } else {
                    let len = state.clip_field_bytes(field).len().min(clip_buf.len());
                    clip_buf[..len].copy_from_slice(&state.clip_field_bytes(field)[..len]);
                    crate::clipboard::get().push(&clip_buf[..len]);
                    if code == 0x2d {
                        state.clip_field_clear(field);
                    }
                }
                redraw = true;
                continue;
            }
            if was_extended && (code == 0x5b || code == 0x5c) {
                // Super alone (press and release with nothing in between)
                // opens the app switcher; Super+key is a shortcut.
                let _ = decoder.feed(scancode);
                if !released {
                    meta_used = false;
                } else if !meta_used {
                    redraw |= matches!(state.handle(DesktopKey::Apps), DesktopAction::Redraw);
                }
                continue;
            }
            decoder.set_text_mode(
                state.text_input_active()
                    || state.screen == Screen::Lock
                    || state.type_ahead.active(last_input_ns),
            );
            let fed = decoder.feed(scancode);
            if state.caps_lock != decoder.caps {
                state.caps_lock = decoder.caps;
                let _ = keyboard::set_leds(decoder.caps, false, false);
                redraw = true;
            }
            let Some(key) = fed else {
                continue;
            };
            // With Ctrl, Alt or Super a letter is a shortcut, not typing; a
            // program in the terminal that takes every key gets Ctrl's own.
            if (ctrl_down || alt_down || meta_down)
                && let DesktopKey::Character(ch) = key
            {
                if ctrl_down
                    && ch.is_ascii_alphabetic()
                    && state.screen == Screen::Desktop
                    && state.app == DesktopApp::Terminal
                    && !state.card_open()
                {
                    if shell.job_mode().is_some_and(|(canonical, _)| !canonical) {
                        let _ = shell.job_send(&[ch as u8 & 0x1f]);
                        redraw = true;
                    } else {
                        redraw |= state.terminal_line_key(ch);
                    }
                }
                continue;
            }
            if state.screen == Screen::Desktop
                && state.app == DesktopApp::Terminal
                && !state.card_open()
                && matches!(
                    key,
                    DesktopKey::Character(_)
                        | DesktopKey::Backspace
                        | DesktopKey::Activate
                        | DesktopKey::Up
                        | DesktopKey::Down
                        | DesktopKey::Tab
                        | DesktopKey::Left
                        | DesktopKey::Right
                        | DesktopKey::Delete
                        | DesktopKey::Home
                        | DesktopKey::End
                )
            {
                // Typing goes back to the bottom of the scrollback.
                state.terminal_scroll = 0;
                // A program that put its terminal in raw mode gets every key.
                if shell.job_mode().is_some_and(|(canonical, _)| !canonical) {
                    let mut encoded = [0u8; 4];
                    let bytes: &[u8] = match key {
                        DesktopKey::Character(ch) => ch.encode_utf8(&mut encoded).as_bytes(),
                        DesktopKey::Backspace => b"\x7f",
                        DesktopKey::Activate => b"\r",
                        DesktopKey::Tab => b"\t",
                        // In application cursor mode (DECCKM) arrows are `ESC O x`.
                        DesktopKey::Up if state.terminal_screen.app_cursor => b"\x1bOA",
                        DesktopKey::Down if state.terminal_screen.app_cursor => b"\x1bOB",
                        DesktopKey::Right if state.terminal_screen.app_cursor => b"\x1bOC",
                        DesktopKey::Left if state.terminal_screen.app_cursor => b"\x1bOD",
                        DesktopKey::Up => b"\x1b[A",
                        DesktopKey::Down => b"\x1b[B",
                        DesktopKey::Right => b"\x1b[C",
                        DesktopKey::Left => b"\x1b[D",
                        DesktopKey::Home => b"\x1b[H",
                        DesktopKey::End => b"\x1b[F",
                        DesktopKey::Delete => b"\x1b[3~",
                        _ => b"",
                    };
                    let _ = shell.job_send(bytes);
                    redraw = true;
                    continue;
                }
                match key {
                    DesktopKey::Character(ch) => {
                        redraw |= state.push_terminal_input_char(ch);
                    }
                    DesktopKey::Backspace => {
                        state.terminal_backspace();
                        redraw = true;
                    }
                    DesktopKey::Delete => {
                        state.terminal_delete();
                        redraw = true;
                    }
                    DesktopKey::Left | DesktopKey::Right | DesktopKey::Home | DesktopKey::End => {
                        state.terminal_move(key);
                        redraw = true;
                    }
                    DesktopKey::Up => {
                        if state.terminal_history_index == 0 {
                            state.terminal_draft = state.terminal_input;
                            state.terminal_draft_len = state.terminal_input_len;
                        }
                        if let Some(entry) = shell.history_entry(state.terminal_history_index) {
                            state.terminal_input = [0; TERMINAL_INPUT_MAX];
                            let bytes = entry.as_bytes();
                            let count = bytes.len().min(TERMINAL_INPUT_MAX);
                            state.terminal_input[..count].copy_from_slice(&bytes[..count]);
                            state.terminal_input_len = count;
                            state.terminal_back = 0;
                            state.terminal_history_index += 1;
                            redraw = true;
                        }
                    }
                    DesktopKey::Tab
                        if !state.terminal_awaiting_password
                            && state.terminal_passwd_stage.is_none() =>
                    {
                        let mut names: shell::Text<512> = shell::Text::new();
                        let before = state.terminal_input_len;
                        let (line, count) = shell.complete(state.terminal_input_str(), &mut names);
                        let bytes = line.as_str().as_bytes();
                        if count > 0 && bytes.len() <= TERMINAL_INPUT_MAX && bytes.len() >= before {
                            state.terminal_input = [0; TERMINAL_INPUT_MAX];
                            state.terminal_input[..bytes.len()].copy_from_slice(bytes);
                            state.terminal_input_len = bytes.len();
                            state.terminal_back = 0;
                        }
                        if count > 1 && bytes.len() <= before {
                            let prefix = if shell.is_elevated() {
                                "root"
                            } else {
                                state.display_name()
                            };
                            let mut echoed: shell::Text<{ TERMINAL_INPUT_MAX + 64 }> =
                                shell::Text::new();
                            let _ = write!(echoed, "{}> {}", prefix, state.terminal_input_str());
                            state.terminal_push_wrapped(echoed.as_str());
                            let mut rest = names.as_str().trim_end();
                            while !rest.is_empty() {
                                let mut take = rest.len().min(SHELL_LINE_MAX);
                                while !rest.is_char_boundary(take) {
                                    take -= 1;
                                }
                                if take < rest.len()
                                    && let Some(space) = rest[..take].rfind(' ')
                                {
                                    take = space + 1;
                                }
                                state.terminal_push_line(rest[..take].trim_end());
                                rest = rest[take..].trim_start();
                            }
                        }
                        redraw = true;
                    }
                    DesktopKey::Down if state.terminal_history_index > 0 => {
                        state.terminal_history_index -= 1;
                        if state.terminal_history_index == 0 {
                            state.terminal_input = state.terminal_draft;
                            state.terminal_input_len = state.terminal_draft_len;
                            state.terminal_back = 0;
                        } else if let Some(entry) =
                            shell.history_entry(state.terminal_history_index - 1)
                        {
                            state.terminal_input = [0; TERMINAL_INPUT_MAX];
                            let bytes = entry.as_bytes();
                            let count = bytes.len().min(TERMINAL_INPUT_MAX);
                            state.terminal_input[..count].copy_from_slice(&bytes[..count]);
                            state.terminal_input_len = count;
                            state.terminal_back = 0;
                        }
                        redraw = true;
                    }
                    DesktopKey::Activate if shell.job_running() => {
                        // A line for the running program: its terminal echoes
                        // it after the prompt (without one, it is shown here).
                        let mut line = [0u8; TERMINAL_INPUT_MAX + 1];
                        let length = state.terminal_input_len;
                        line[..length].copy_from_slice(&state.terminal_input[..length]);
                        line[length] = b'\n';
                        if shell.job_mode().is_none() {
                            state.terminal_job_output(
                                core::str::from_utf8(&line[..=length]).unwrap_or(""),
                            );
                        }
                        state.terminal_input = [0; TERMINAL_INPUT_MAX];
                        state.terminal_input_len = 0;
                        state.terminal_back = 0;
                        if !shell.job_send(&line[..=length]) {
                            state.terminal_push_line("(the program is not reading its input)");
                        }
                        redraw = true;
                    }
                    DesktopKey::Activate => {
                        match terminal_submit(&mut state, &mut shell) {
                            shell::Control::Reboot => {
                                serial::line("AEROS_REBOOT_REQUESTED source=shell authorized=true");
                                arch::reboot();
                            }
                            shell::Control::Halt => {
                                let power = crate::power::current();
                                if power.ready {
                                    serial::line(
                                        "AEROS_SHUTDOWN source=shell filesystems=safe method=acpi",
                                    );
                                    crate::power::shutdown(&power);
                                } else {
                                    serial::line(
                                        "AEROS_SHUTDOWN source=shell filesystems=safe method=halt",
                                    );
                                    arch::halt_forever();
                                }
                            }
                            shell::Control::Clear => {
                                state.terminal_clear();
                            }
                            shell::Control::None
                            | shell::Control::NeedsPassword
                            | shell::Control::NeedsPasswordChange => {}
                        }
                        redraw = true;
                    }
                    _ => {}
                }
                continue;
            }
            match state.handle(key) {
                DesktopAction::Redraw => redraw = true,
                DesktopAction::Idle => {}
            }
        }
        let mode = shell.job_mode();
        let job_state = (
            shell.job_running(),
            mode.is_some_and(|(canonical, _)| !canonical),
            mode.is_none_or(|(_, echo)| echo),
        );
        if job_state
            != (
                state.terminal_job,
                state.terminal_job_raw,
                state.terminal_job_echo,
            )
        {
            (
                state.terminal_job,
                state.terminal_job_raw,
                state.terminal_job_echo,
            ) = job_state;
            redraw = true;
        }
        if shell.job_running() {
            if !state.terminal_screen_live {
                state.terminal_screen_open();
                state.terminal_screen_live = true;
            }
            let mut written: shell::Text<{ shell::MAX_OUTPUT }> = shell::Text::new();
            let ended = shell.job_poll(&mut written);
            if !written.as_str().is_empty() {
                // A terminal does ONLCR itself; bare pipes need it here.
                state.terminal_screen.crlf = shell.job_mode().is_none();
                state.terminal_job_output(written.as_str());
                redraw = true;
            }
            // What the program asked the terminal (where its cursor is).
            let mut replies = [0u8; 32];
            let count = state.terminal_screen.take_replies(&mut replies);
            if count > 0 {
                let _ = shell.job_send(&replies[..count]);
            }
            if let Some(status) = ended {
                state.terminal_screen_close();
                state.terminal_screen_live = false;
                // 148 is a job Ctrl+Z stopped, which says so itself.
                if status != 0 && status != 148 {
                    let mut line: shell::Text<32> = shell::Text::new();
                    let _ = write!(line, "[exit {status}]");
                    state.terminal_push_line(line.as_str());
                }
                redraw = true;
            }
        }
        if let Some(at) = guest_paste_at
            && crate::time::monotonic_nanoseconds() >= at
        {
            guest_paste_at = None;
            // Ctrl+V into whatever the guest has focused.
            for code in [0x1d, 0x2f, 0xaf, 0x9d] {
                crate::svm::linux_feed_scancode(code);
            }
        }
        // The clipboard crosses to and from Linux only while the user is in
        // a Linux window: a background Linux app neither reads what was
        // copied in AerOS (a password) nor swaps it before it is pasted.
        let linux_in_use = state.screen == Screen::Desktop
            && (state.app == DesktopApp::Linux
                || (state.seamless.enabled && state.seamless.focus != 0));
        if crate::svm::linux_ready() && linux_in_use {
            if let Some((len, cut)) =
                crate::svm::linux_clipboard_take(&mut guest_clip_seen, clip_buf)
                && crate::clipboard::get().push(&clip_buf[..len])
            {
                if cut {
                    crate::notify::push(
                        0,
                        "Clipboard",
                        "The copied text was too long; only the first 16 KB was copied.",
                    );
                }
                state.clip_synced = crate::clipboard::get().generation;
                redraw |= state.clip_open;
            }
            if crate::clipboard::get().generation != state.clip_synced {
                let generation = crate::clipboard::get().generation;
                if let Some(current) = crate::clipboard::get().current() {
                    crate::svm::linux_clipboard_set(current);
                }
                state.clip_synced = generation;
            }
        }
        crate::virtio_input::poll();
        {
            let pass_start = lag::now();
            lag::report(
                state.overlay == Overlay::Apps
                    || (state.seamless.enabled && crate::svm::linux_ready()),
            );
            if last_pass_ns != 0 {
                lag::note(lag::PASS, pass_start.saturating_sub(last_pass_ns));
            }
            last_pass_ns = pass_start;
        }
        let mut pointer = crate::mouse::next_state();
        let button_down = state.idle.wake_press(&mut pointer);
        let now_pointer_ns = crate::time::monotonic_nanoseconds();
        let pointer_moved = pointer.generation != pointer_generation;
        let at = Point::new(pointer.x, pointer.y);
        if state.snip_pointer(at, pointer.left, now_pointer_ns) {
            redraw |= pointer_moved || pointer.left || state.snip.is_none();
            pointer.left = false;
            pointer.right = false;
        }
        let packets = pointer.generation.saturating_sub(pointer_generation);
        pointer_generation = pointer.generation;
        {
            // A finger lands: the pointer jumps to a new place in a packet or
            // two. A mouse glides through many small steps.
            let finger_idle = now_pointer_ns.saturating_sub(last_pointer_event_ns) > 450_000_000;
            if pointer_moved {
                last_pointer_event_ns = now_pointer_ns;
            }
            let jump = (pointer.x - last_pointer_pos.0)
                .abs()
                .max((pointer.y - last_pointer_pos.1).abs());
            if pointer_moved && jump >= 60 && packets <= 6 && finger_idle && pointer.left {
                if !state.touch_mode {
                    state.touch_mode = true;
                    redraw = true;
                    serial::line("AEROS_TOUCH mode=on");
                }
            } else if pointer_moved && jump > 0 && jump < 24 && !pointer.left && state.touch_mode {
                state.touch_mode = false;
                redraw = true;
                serial::line("AEROS_TOUCH mode=off");
            }
            last_pointer_pos = (pointer.x, pointer.y);
            if state.app != DesktopApp::Store || crate::store::get().detail.is_some() {
                state.store_search_focus = false;
            }
            let active = state.osk_wanted();
            if !active {
                state.osk_dismissed = false;
                state.osk_symbols = false;
                state.osk_shift = false;
            }
            let want = state.touch_mode && active && !state.osk_dismissed && !splash_active;
            if want != state.osk_open {
                state.osk_open = want;
                redraw = true;
            }
        }
        let now_ns = crate::time::monotonic_nanoseconds();
        if pointer_moved || button_down {
            last_input_ns = now_ns;
        }
        // A film (or a game on a controller) holds the idle lock and the
        // screen's timer off for up to two hours; the lid still locks.
        let watching = state.watching(now_ns, last_input_ns);
        if state.screen == Screen::Desktop
            && !watching
            && now_ns.saturating_sub(last_input_ns) >= AUTO_LOCK_NS
            && state.lock_session()
        {
            redraw = true;
        }
        // Closing the lid locks at once, as on any laptop, and so does
        // waking from sleep.
        let woke = LOCK_REQUESTED.swap(false, Ordering::AcqRel);
        let lid_shut = crate::battery::lid_closed(now_ns);
        if state.idle.lid_opened(lid_shut) || woke {
            last_input_ns = now_ns;
        }
        if state.screen == Screen::Desktop && (woke || lid_shut) && state.lock_session() {
            crate::audit::record(
                "LOCK",
                format_args!("{}", if woke { "resumed" } else { "lid closed" }),
            );
            redraw = true;
        }
        if !splash_active {
            if state.timers_tick(now_ns, last_input_ns) {
                last_input_ns = now_ns;
                redraw = true;
            }
            redraw |= state.idle_tick(now_ns, last_input_ns);
        }
        {
            let point = Layout::new(frame).to_logical(Point::new(pointer.x, pointer.y));
            redraw |= track_window_controls(&state, point, now_ns);
            redraw |= menu::track_corner_hover(&state, point);
            redraw |= track_hover(&state, point);
            redraw |= state.web_pointer(
                Layout::new(frame),
                Point::new(pointer.x, pointer.y),
                pointer.left,
            );
            // The quick-settings light follows the pointer across a control.
            redraw |= pointer_moved
                && state.overlay == Overlay::Quick
                && HOVER_ID.load(Ordering::Relaxed) >> 16 == 6;
        }
        if state.app == DesktopApp::Linux && linux_zoomed() {
            let before = linux_pan();
            update_linux_pan(frame, &pointer);
            redraw |= linux_pan() != before;
        }
        let press_edge = pointer.left && !pointer_down;
        if state.seamless.enabled
            && crate::svm::linux_ready()
            && let Some(windows) = crate::svm::linux_windows()
        {
            if windows.generation != seam_generation_seen {
                seam_generation_seen = windows.generation;
                redraw |= state.seam_sync(Layout::new(frame), &windows);
            }
            redraw |= state.seam_glides(Layout::new(frame), &windows);
        }
        let mut seam_consumed = false;
        let mut seam_over = false;
        let mut seam_on_window = false;
        let pointer_start = lag::now();
        if state.web_page_pointer(&pointer, press_edge, &mut guest_ptr) {
            seam_consumed = press_edge;
            (seam_over, seam_on_window) = (true, true);
        } else if state.seamless.enabled {
            let outcome = seamless_pointer(frame, &mut state, &pointer, press_edge, &mut guest_ptr);
            seam_consumed = outcome.consumed;
            seam_over = outcome.over;
            seam_on_window = outcome.on_window || outcome.over || outcome.consumed;
            redraw |= outcome.redraw;
        }
        // Linux's front window is AerOS's, however it got there.
        if state.linux_front() != guest_front {
            guest_front = state.linux_front();
            if guest_front != 0 {
                crate::svm::linux_command(2, [guest_front, 0, 0, 0], b"");
            }
        }
        if press_edge && !seam_consumed && !splash_active {
            if state.touch_mode && !state.seamless.enabled {
                // A finger that is still down: act when it lifts, unless it
                // turns into a swipe.
                touch_down = Some((pointer.x, pointer.y));
                touch_last_y = pointer.y;
                touch_moved = false;
            } else {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                match state.click(logical) {
                    DesktopAction::Redraw => redraw = true,
                    DesktopAction::Idle => {}
                }
            }
        }
        if let Some((start_x, start_y)) = touch_down {
            if pointer.left {
                if (pointer.x - start_x).abs().max((pointer.y - start_y).abs()) > 20 {
                    touch_moved = true;
                }
                let step = pointer.y - touch_last_y;
                if touch_moved && step.abs() >= 60 {
                    let direction = if step < 0 { 1 } else { -1 };
                    if state.app == DesktopApp::Store && state.overlay == Overlay::None {
                        crate::store::get().scroll_rows(direction);
                        redraw = true;
                    } else if state.app == DesktopApp::Browser && state.overlay == Overlay::None {
                        crate::web::get().scroll_by(direction * 3, BROWSER_VISIBLE_LINES);
                        redraw = true;
                    }
                    touch_last_y = pointer.y;
                }
            } else {
                touch_down = None;
                if !touch_moved && !splash_active {
                    let layout = Layout::new(frame);
                    let logical = layout.to_logical(Point::new(start_x, start_y));
                    match state.click(logical) {
                        DesktopAction::Redraw => redraw = true,
                        DesktopAction::Idle => {}
                    }
                }
            }
        }
        if pointer.left != pointer_down {
            redraw |= track_press(pointer.left);
        }
        pointer_down = pointer.left;
        if state.window_drag.is_some() {
            let layout = Layout::new(frame);
            let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
            redraw |= state.drag_window(logical, pointer.left);
        }
        if state.files_drag.is_some() {
            if pointer.left {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                redraw |= state.files_drag_to(logical, crate::time::monotonic_nanoseconds());
            } else {
                state.files_drop();
                redraw = true;
            }
        }
        if icons::get().dragging() {
            if pointer.left {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                redraw |= icons::get().drag_to(logical);
            } else {
                let dropped = icons::get().drop_drag();
                if let Some((items, into)) = dropped {
                    state.files_put(&items, into.as_str(), true);
                }
                redraw = true;
            }
        }
        let over_linux =
            seam_over || forward_pointer_to_linux(frame, &state, &pointer, &mut guest_ptr);
        lag::since(lag::POINTER, pointer_start);
        // Scroll wheel: only when it is over guest content, else discard it so
        // stale motion doesn't fire later.
        state.aero_tick(crate::time::monotonic_nanoseconds());
        state.mic_tick(crate::time::monotonic_nanoseconds());
        let wheel = crate::mouse::take_wheel();
        if wheel != 0 && state.aero_scroll(wheel) {
            redraw = true;
        } else if wheel != 0 && over_linux {
            let buttons = pointer_buttons(&pointer);
            if !crate::svm::linux_tablet_feed(guest_ptr.pos, guest_ptr.screen, buttons, wheel) {
                crate::svm::linux_mouse_wheel(buttons, wheel);
            }
        } else if wheel != 0
            && state.app == DesktopApp::Terminal
            && state.overlay == Overlay::None
            && !state.terminal_screen_live
        {
            state.terminal_scroll_by(-wheel * 3);
            redraw = true;
        } else if wheel != 0 && state.app == DesktopApp::Store && state.overlay == Overlay::None {
            crate::store::get().scroll_rows(wheel);
        } else if wheel != 0 && state.overlay == Overlay::None && state.list_wheel(wheel) {
            redraw = true;
        } else if wheel != 0 && state.app == DesktopApp::Browser && state.overlay == Overlay::None {
            crate::web::get().scroll_by(wheel * 3, BROWSER_VISIBLE_LINES);
            redraw = true;
        }
        // Linux apps' own windows keep AerOS's cursor (their pixels carry
        // none); only the whole Linux desktop window shows Linux's. A screen
        // that is off shows none.
        let linux_cursor = over_linux && !state.seamless.enabled || state.idle.dark();
        if linux_cursor != cursor.hidden {
            cursor.erase(frame);
            cursor.hidden = linux_cursor;
            hw_cursor_visible(!linux_cursor);
            if !linux_cursor {
                cursor.paint(frame, cursor_target(frame));
            }
        }
        // Whether the guest's pointer is in step with ours (not whose cursor
        // shows): while it is, moves are sent as they are, without a resync.
        guest_ptr.over = over_linux;
        {
            let now = crate::time::monotonic_nanoseconds();
            let generation = crate::notify::generation();
            if generation != state.notif_seen {
                state.notif_seen = generation;
                if state.screen == Screen::Desktop
                    && !state.notif_open
                    && !crate::notify::do_not_disturb()
                {
                    state.notice_arrived(now);
                }
                redraw = true;
            }
            if pointer_moved && !splash_active {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                if state.hover_dock(logical, now) {
                    redraw = true;
                }
            }
            let right_edge = pointer.right && !right_was_down;
            right_was_down = pointer.right;
            if right_edge
                && !splash_active
                && state.screen == Screen::Desktop
                && matches!(state.overlay, Overlay::Apps | Overlay::None)
            {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                let opened = if state.overlay == Overlay::Apps {
                    state.open_app_menu(logical)
                } else {
                    state.open_dock_menu(logical) || state.web_menu()
                };
                if opened {
                    redraw = true;
                }
            }
            if right_edge
                && !splash_active
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::Files
                && state.overlay == Overlay::None
                && state.files_mode == FilesMode::Browsing
            {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                if state.open_files_menu(logical) {
                    redraw = true;
                }
            }
            if !state.terminal_cd.as_str().is_empty() {
                let mut line: shell::Text<272> = shell::Text::new();
                let _ = write!(line, "cd \"{}\"", state.terminal_cd.as_str());
                let mut output: shell::Text<{ shell::MAX_OUTPUT }> = shell::Text::new();
                let _ = shell.execute(line.as_str(), &mut output);
                let mut note: shell::Text<280> = shell::Text::new();
                let _ = write!(note, "(now in {})", state.terminal_cd.as_str());
                state.terminal_push_line(note.as_str());
                state.terminal_cd.clear();
                redraw = true;
            }
            if right_edge
                && !splash_active
                && state.screen == Screen::Desktop
                && state.app == DesktopApp::None
                && state.overlay == Overlay::None
                && !state.power_open
                && !state.clip_open
                && !state.menu_open
                && !state.parcel_open
                && !seam_on_window
            {
                let layout = Layout::new(frame);
                let logical = layout.to_logical(Point::new(pointer.x, pointer.y));
                if logical.y < DESK_BOTTOM {
                    let item = icons::get().hit(logical);
                    state.open_context_menu(logical);
                    if let Some(index) = item {
                        icons::get().select_for_menu(index);
                        state.ctx_files = if icons::get().selected_count() > 1 {
                            8
                        } else {
                            4
                        };
                    }
                    redraw = true;
                }
            }
        }
        {
            // Realtime protection: periodic sweep, and a toast for anything
            // the Shield just did.
            let now = crate::time::monotonic_nanoseconds();
            crate::xhci::arm_usb_lockdown();
            crate::antivirus::tick(now);
            if now.saturating_sub(LAST_RESEED_NS.load(Ordering::Relaxed)) >= RESEED_NS {
                LAST_RESEED_NS.store(now, Ordering::Relaxed);
                crate::random::reseed();
            }
            let seq = crate::antivirus::event_seq();
            if seq != state.shield_seen {
                state.shield_seen = seq;
                if let Some(event) = crate::antivirus::latest_event() {
                    let mut text = ClockBuffer56::new();
                    let _ = write!(text, "Shield: {}  {}", event.kind, event.name);
                    state.shield_text = text.bytes;
                    state.shield_len = text.len;
                    crate::notify::push(1, "AerOS Shield", text.as_str());
                    redraw = true;
                }
            }
        }
        let current_minute = crate::rtc::unix_seconds() / 60;
        if current_minute != minute {
            minute = current_minute;
            redraw = true;
        }
        {
            let now_ns = crate::time::monotonic_nanoseconds();
            let at = Layout::new(frame).to_logical(Point::new(pointer.x, pointer.y));
            redraw |= state.music_tick(at, now_ns);
            if state.ambient_active(now_ns)
                && now_ns.saturating_sub(last_ambient_ns)
                    >= AMBIENT_FRAME_NS.max(last_paint_cost_ns * 2)
                && !keyboard::has_pending()
            {
                last_ambient_ns = now_ns;
                if !redraw && media::present_bars(frame, &state, now_ns) {
                    cursor.erase(frame);
                    cursor.paint(frame, cursor_target(frame));
                } else {
                    redraw = true;
                }
            }
        }
        crate::audio::pump();
        crate::xhci::poll();
        crate::btusb::poll();
        crate::i2c_touch::poll();
        #[cfg(feature = "linux-drivers")]
        {
            let poll_start = lag::now();
            crate::linux::poll();
            lag::since(lag::POLL, poll_start);
            if let Some(info) = crate::linux::take_display(frame.info()) {
                // SAFETY: the driver's framebuffer, mapped and at least this big.
                unsafe { frame.retarget(info) };
                crate::framebuffer::reapply_brightness();
                let _ = present_desktop_mode(frame, fonts, &state, true);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            }
        }
        crate::datafs::poll();
        if state.usb_write_tick() {
            redraw = true;
        }
        if state.jobs_tick() {
            redraw = true;
        }
        redraw |= state.search_tick();
        redraw |= state.web_tick(crate::time::monotonic_nanoseconds());
        if let Some(ran_s) = crate::svm::linux_app_failed() {
            redraw |= opening_app_failed(ran_s, crate::time::monotonic_nanoseconds());
        }
        {
            let now = crate::time::monotonic_nanoseconds();
            let drawn = secret_drawn;
            secret_drawn = state.secret.is_some() && redraw_done;
            redraw_done = false;
            redraw |= state.secret_tick(now, drawn);
            redraw |= state.tasks_tick(now);
        }
        crate::ntp::tick(crate::time::monotonic_nanoseconds());
        crate::net::tick(crate::time::monotonic_nanoseconds());
        #[cfg(not(feature = "boot-test"))]
        crate::measure::finish_background();
        crate::heal::tick();
        #[cfg(feature = "screen-log")]
        crate::DESKTOP_HEARTBEAT.fetch_add(1, core::sync::atomic::Ordering::Release);
        crate::keymap::sync_guest();
        crate::nic::sync_guest();
        let motion_animating_now = {
            let now = crate::time::monotonic_nanoseconds();
            now < state.motion_until_ns || motion::tweens_moving(now)
        };
        if motion_animating_now || motion_animating {
            redraw = true;
        }
        {
            let now = crate::time::monotonic_nanoseconds();
            if state.aero_visible(now) && now.saturating_sub(aero_frame_ns) >= aero::FRAME_NS {
                aero_frame_ns = now;
                redraw = true;
            }
        }
        motion_animating = motion_animating_now;
        {
            let label = state.dock_label(crate::time::monotonic_nanoseconds());
            if label != dock_label {
                dock_label = label;
                redraw = true;
            }
        }
        if crate::mouse::ready() && live_wallpaper_tick(frame, &mut state) {
            redraw = true;
        }
        if matches!(
            state.screen,
            Screen::Keyboard
                | Screen::Username
                | Screen::Password
                | Screen::Confirm
                | Screen::Login
        ) || state.search_open
            || state.secret.is_some()
        {
            let caret_now = (crate::time::monotonic_nanoseconds() / 520_000_000).is_multiple_of(2);
            if caret_now != setup_caret {
                setup_caret = caret_now;
                redraw = true;
            }
        }
        {
            let now = crate::time::monotonic_nanoseconds();
            screen_time_tick(
                &state,
                now.saturating_sub(screen_time_last_ns),
                last_input_ns,
                now,
            );
            screen_time_last_ns = now;
        }
        if linuxsh::poll(&mut state, crate::time::monotonic_nanoseconds()) {
            redraw |= state.app == DesktopApp::Terminal;
        }
        if state.app == DesktopApp::Terminal {
            let blink_phase_now =
                (crate::time::monotonic_nanoseconds() / 530_000_000).is_multiple_of(2);
            if blink_phase_now != blink_phase {
                blink_phase = blink_phase_now;
                redraw = true;
            }
        }
        if crate::svm::linux_ready() {
            let now_ns = crate::time::monotonic_nanoseconds();
            let web = crate::web::get();
            if state.app == DesktopApp::Browser || web.busy() {
                let before = (web.state, web.line_count());
                web.tick(now_ns);
                let animating = web.busy()
                    && now_ns.saturating_sub(last_web_paint_ns)
                        > if web.state == crate::web::WebState::Starting {
                            300_000_000
                        } else {
                            120_000_000
                        };
                if (web.state, web.line_count()) != before || animating {
                    last_web_paint_ns = now_ns;
                    redraw |= state.app == DesktopApp::Browser;
                }
            }
            if crate::svm::linux_agent_ready() {
                crate::svm::linux_start_succeeded();
            }
            let store = crate::store::get();
            let before = (store.count, store.install);
            store.tick();
            redraw |= state.store_news();
            let store = crate::store::get();
            let installing = store.install == crate::store::InstallState::Installing
                && now_ns.saturating_sub(last_web_paint_ns) > 500_000_000;
            if (state.app == DesktopApp::Store
                || state.overlay == Overlay::Apps
                || state.search_open)
                && ((store.count, store.install) != before || installing)
            {
                last_web_paint_ns = now_ns;
                redraw = true;
            }
        }
        if redraw {
            let paint_start = crate::time::monotonic_nanoseconds();
            let verified = present_desktop(frame, fonts, &state);
            redraw_done = true;
            last_paint_cost_ns = crate::time::monotonic_nanoseconds().saturating_sub(paint_start);
            cursor.erase(frame);
            cursor.paint(frame, cursor_target(frame));
            // Same cadence as this existing redraw decision, not every
            // cursor-only tick (see `virtio_gpu::publish`'s own doc comment):
            // a full `width*height*4` copy plus a device round trip on every
            // mouse-move would be the same "per-frame cost" trap the dock
            // animation work earlier already had to design around.
            crate::scheduler::outside_kernel(|| crate::virtio_gpu::publish(frame));
            frames_since_log += 1;
            worst_since_log_ns = worst_since_log_ns.max(last_paint_cost_ns);
            // What is shown changed, or two seconds passed: a line per frame
            // left no room in DESKTOP.LOG for anything else.
            let shown = (
                state.screen.name(),
                state.app.name(),
                state.overlay.name(),
                verified,
            );
            if shown != logged_view || paint_start.saturating_sub(logged_at_ns) >= 2_000_000_000 {
                logged_view = shown;
                logged_at_ns = paint_start;
                serial::format(format_args!(
                    "AEROS_DESKTOP_REDRAW overlay={} window={} verified={} app={} screen={} cost_us={} vblank_us={} present_us={} breathe_us={} wall_us={} win_us={} panel_us={} dock_us={} frost_us={:?} frames={} worst_us={}\n",
                    state.overlay.name(),
                    state.app != DesktopApp::None,
                    verified,
                    state.app.name(),
                    state.screen.name(),
                    last_paint_cost_ns / 1000,
                    prof_take(PROF_VBLANK),
                    prof_take(PROF_PRESENT),
                    prof_take(PROF_BREATHE),
                    prof_take(PROF_WALLPAPER),
                    prof_take(PROF_WINDOW),
                    prof_take(PROF_PANELS),
                    prof_take(PROF_DOCK),
                    crate::aerui::frost_profile_take(),
                    frames_since_log,
                    worst_since_log_ns / 1000
                ));
                (frames_since_log, worst_since_log_ns) = (0, 0);
            }
        } else if pointer_moved {
            cursor.erase(frame);
            cursor.paint(frame, cursor_target(frame));
            if !crate::virtio_gpu::cursor_active() {
                crate::scheduler::outside_kernel(|| crate::virtio_gpu::publish(frame));
            }
        }
        if settle_repaints > 0 {
            idle_ticks = idle_ticks.wrapping_add(1);
            if idle_ticks >= 90 {
                idle_ticks = 0;
                settle_repaints -= 1;
                let _ = present_desktop_mode(frame, fonts, &state, true);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
                crate::scheduler::outside_kernel(|| crate::virtio_gpu::publish(frame));
            }
        }
        if state.browser_pending {
            state.browser_pending = false;
            let mut host_buffer = [0u8; MAX_URL];
            let mut path_buffer = [0u8; MAX_PATH];
            host_buffer[..state.browser_host_len]
                .copy_from_slice(&state.browser_host[..state.browser_host_len]);
            path_buffer[..state.browser_path_len]
                .copy_from_slice(&state.browser_path[..state.browser_path_len]);
            let host = core::str::from_utf8(&host_buffer[..state.browser_host_len]).unwrap_or("");
            let path = core::str::from_utf8(&path_buffer[..state.browser_path_len]).unwrap_or("/");
            let lookup = crate::net::resolve(host);
            state.browser_address = lookup.address;
            if !lookup.verified {
                state.browser_phase = BrowserPhase::DnsFailed;
                state.browser_online = false;
            } else {
                let mut response = [0u8; 2048];
                let http = crate::net::http_get(lookup.address, host, path, &mut response);
                state.browser_online = http.connected && http.received;
                state.browser_http_status = http.status;
                state.browser_http_bytes = http.bytes;
                if !http.connected {
                    state.browser_phase = BrowserPhase::ConnectFailed;
                } else {
                    let body_start = http_body_offset(&response[..http.bytes]);
                    let raw_body = &response[body_start..http.bytes];
                    let mut dechunk_scratch = [0u8; 2048];
                    let html: &[u8] = if is_chunked(&response[..body_start]) {
                        let length = dechunk(raw_body, &mut dechunk_scratch);
                        &dechunk_scratch[..length]
                    } else {
                        raw_body
                    };
                    state.browser_title_len = extract_html_element(
                        html,
                        b"<title>",
                        b"</title>",
                        &mut state.browser_title,
                    );
                    state.browser_heading_len =
                        extract_html_element(html, b"<h1>", b"</h1>", &mut state.browser_heading);
                    let mut body_scratch = [0u8; 2048];
                    let body_len = extract_body_text(html, &mut body_scratch);
                    state.browser_body.clear();
                    if let Ok(body_text) = core::str::from_utf8(&body_scratch[..body_len]) {
                        let _ = state.browser_body.push_str_checked(body_text);
                    }
                    state.browser_phase = if http.received && (200..400).contains(&http.status) {
                        BrowserPhase::Loaded
                    } else {
                        BrowserPhase::HttpError
                    };
                }
            }
            let verified = present_desktop(frame, fonts, &state);
            cursor.erase(frame);
            cursor.paint(frame, cursor_target(frame));
            serial::format(format_args!(
                "AEROS_BROWSER host={} path={} dns={} tcp={} http_status={} bytes={} phase={} verified={}\n",
                host,
                path,
                lookup.verified,
                state.browser_online,
                state.browser_http_status,
                state.browser_http_bytes,
                state.browser_phase.name(),
                verified
            ));
        }
        state.prefs_tick(crate::time::monotonic_nanoseconds());
        if state.screen == Screen::Desktop {
            state.battery_tick(crate::time::monotonic_nanoseconds());
            if icons::get().tick(crate::time::monotonic_nanoseconds()) {
                present_desktop(frame, fonts, &state);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            }
        }
        if crate::mt7921::present() && state.screen == Screen::Desktop {
            let now = crate::time::monotonic_nanoseconds();
            state.wifi_auto(now, now.saturating_sub(last_input_ns));
            if state.wifi_tick() {
                present_desktop(frame, fonts, &state);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            }
            if state.wifi_run_pending() {
                present_desktop(frame, fonts, &state);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            }
        }
        // The guest also runs while the browser or the store is open (it
        // fetches the pages and lists the apps), and in the background until
        // its agent has listed the apps, so they're ready by the time they're opened.
        if (state.app == DesktopApp::Linux
            || state.seamless.enabled
            || state.app == DesktopApp::Browser
            || state.app == DesktopApp::Web
            || state.app == DesktopApp::Store
            || !crate::store::get().listed())
            && crate::svm::linux_ready()
        {
            let started = tsc();
            // While the browser or an install waits on the guest, give it
            // longer slices: it is the one with work to do.
            let waiting = crate::web::get().busy()
                || crate::store::get().install == crate::store::InstallState::Installing;
            crate::svm::linux_pump(if waiting {
                LINUX_SLICE_TSC * 50
            } else {
                LINUX_SLICE_TSC
            });
            // Repaint when the guest's screen changed, at most ~15 times a
            // second, so a busy console doesn't starve input handling.
            let now_ns = crate::time::monotonic_nanoseconds();
            let animating = loading_animating(&state);
            let interval = if animating || state.seamless.enabled {
                16_000_000
            } else {
                66_000_000
            };
            // Linux paints its whole screen only while somebody looks at it.
            let whole = state.app == DesktopApp::Linux;
            if whole != linux_whole && crate::svm::linux_agent_ready() {
                linux_whole = whole;
                crate::svm::linux_command(7, [u32::from(whole), 0, 0, 0], b"");
            }
            if !linux_told_hz
                && crate::svm::linux_agent_ready()
                && let Some(hz) = screen_hz()
            {
                linux_told_hz = true;
                let mut command: shell::Text<40> = shell::Text::new();
                let _ = write!(command, "echo {hz}>/run/aeros-hz");
                crate::svm::linux_command(3, [0; 4], command.as_str().as_bytes());
            }
            let fast_start = lag::now();
            let due = !animating && now_ns.saturating_sub(linux_last_paint_ns) >= 8_000_000;
            let page = if due {
                state.web_present(frame, now_ns)
            } else {
                None
            };
            if page == Some(false) {
                present_desktop(frame, fonts, &state);
            }
            let fast = page.is_some()
                || due && seamless_fast_present(frame, fonts, &state, now_ns, &mut seam_frames);
            if fast {
                lag::since(lag::FAST, fast_start);
            }
            if fast {
                linux_last_paint_ns = now_ns;
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            }
            if dock_glass_due(now_ns, linux_last_paint_ns) {
                present_desktop(frame, fonts, &state);
                cursor.erase(frame);
                cursor.paint(frame, cursor_target(frame));
            } else if !fast && now_ns.saturating_sub(linux_last_paint_ns) >= interval {
                // The guest's screen only matters when it is shown; otherwise (the
                // browser or the store is open and the guest just works in the
                // background) its changes must not trigger repaints, which would
                // starve it of CPU.
                let shown = state.app == DesktopApp::Linux || state.seamless.enabled;
                let mut signature = if shown {
                    linux_screen_signature(state.seamless.enabled)
                } else {
                    0
                };
                if animating {
                    signature ^= now_ns / 33_000_000;
                }
                // The window buttons appear after a rest, with no event to say so.
                if state.seamless.controls_shown(state.seamless.hover, now_ns) {
                    signature ^= 0x5eed_0000_0000 ^ state.seamless.hover as u64;
                }
                if signature != linux_screen_hash {
                    linux_screen_hash = signature;
                    linux_last_paint_ns = now_ns;
                    seam_frames = seamless_frames();
                    present_desktop(frame, fonts, &state);
                    cursor.erase(frame);
                    cursor.paint(frame, cursor_target(frame));
                }
            }
            // A guest that used its whole slice is busy: go straight back
            // to it. One that idled in HLT gets to sleep until the next tick.
            if tsc().wrapping_sub(started) < LINUX_SLICE_TSC / 2 {
                let halt_start = lag::now();
                arch::wait_for_interrupt();
                lag::since(lag::HALT, halt_start);
            }
        } else {
            arch::wait_for_interrupt();
        }
    }
}

/// Whether the dock's glass is to be drawn again over a Linux window that
/// changed below it, last at `painted`.
fn dock_glass_due(now: u64, painted: u64) -> bool {
    let since = LINUX_DOCK_STALE_NS.load(Ordering::Acquire);
    since != 0
        && (now.saturating_sub(painted) >= LINUX_DOCK_REST_NS
            || now.saturating_sub(since) >= LINUX_DOCK_MOST_NS)
}

/// The screen's pictures per second, if AerOS drives it itself.
fn screen_hz() -> Option<u32> {
    #[cfg(feature = "linux-drivers")]
    return crate::linux::refresh_hz();
    #[cfg(not(feature = "linux-drivers"))]
    None
}

/// Where the guest's screen sits on the physical display right now.
fn linux_screen_rect(frame: &FrameBuffer, guest_width: usize, guest_height: usize) -> Rect {
    let layout = Layout::new(frame);
    let base = window_base_rect(DesktopApp::Linux);
    let screen = Rect::new(base.x + 10, base.y + 34, base.width - 20, base.height - 44);
    let full = layout.rect(screen);
    if linux_zoomed() {
        // 1:1: the view is as big as the window (or the guest screen).
        Rect::new(
            full.x,
            full.y,
            full.width.min(guest_width as i32),
            full.height.min(guest_height as i32),
        )
    } else {
        fit_rect(full, guest_width, guest_height)
    }
}

/// Zoomed view: pans so the pointer's position inside the window maps to the
/// same relative position on the guest screen (left edge = left of the guest
/// screen, right edge = right).
fn update_linux_pan(frame: &FrameBuffer, pointer: &crate::mouse::MouseState) {
    if !linux_zoomed() {
        return;
    }
    let Some((_, width, height, _)) = crate::svm::linux_framebuffer() else {
        return;
    };
    let rect = linux_screen_rect(frame, width, height);
    let layout = Layout::new(frame);
    let base = window_base_rect(DesktopApp::Linux);
    let area = layout.rect(Rect::new(
        base.x + 10,
        base.y + 34,
        base.width - 20,
        base.height - 44,
    ));
    let spare_x = (width as i32 - rect.width).max(0);
    let spare_y = (height as i32 - rect.height).max(0);
    let fx = ((pointer.x - area.x).clamp(0, area.width) as i64 * spare_x as i64
        / area.width.max(1) as i64) as i32;
    let fy = ((pointer.y - area.y).clamp(0, area.height) as i64 * spare_y as i64
        / area.height.max(1) as i64) as i32;
    LINUX_PAN_X.store(fx, core::sync::atomic::Ordering::Relaxed);
    LINUX_PAN_Y.store(fy, core::sync::atomic::Ordering::Relaxed);
}

/// Where the pointer we last fed the guest is believed to be, and whether it
/// was over guest content on the previous frame.
#[derive(Clone, Copy)]
struct GuestPointer {
    pos: (i32, i32),
    buttons: u8,
    epoch: u32,
    over: bool,
    /// The guest screen the position is on (for the tablet's scale).
    screen: (i32, i32),
    click: guestinput::Click,
}

impl GuestPointer {
    const fn new() -> Self {
        Self {
            pos: (0, 0),
            buttons: 0,
            epoch: 0,
            over: false,
            screen: (0, 0),
            click: guestinput::Click::new(),
        }
    }
}

fn pointer_buttons(pointer: &crate::mouse::MouseState) -> u8 {
    pointer.left as u8 | ((pointer.right as u8) << 1) | ((pointer.middle as u8) << 2)
}

fn release_guest_buttons(guest: &mut GuestPointer) {
    guest.click.forget();
    if guest.over && guest.buttons != 0 {
        if !crate::svm::linux_tablet_feed(guest.pos, guest.screen, 0, 0) {
            crate::svm::linux_mouse_feed(0, 0, 0);
        }
        guest.buttons = 0;
    }
}

/// Feeds one pointer position (guest-screen pixels) and button state to the
/// guest's PS/2 mouse. The guest only understands relative motion and its
/// cursor's real position is unknowable from here (its driver may not have
/// been listening yet, X may re-centre it during start-up, packets can be
/// dropped), so a movement that starts after a pause - or on entry, or after
/// the guest re-enabled its mouse - first slams the guest cursor into the
/// top-left corner (it clamps there) and then moves it to the target: an
/// absolute placement built from relative motion. Within a continuous
/// movement plain deltas keep it in step.
fn send_guest_pointer(
    guest: &mut GuestPointer,
    target: (i32, i32),
    buttons: u8,
    screen: (i32, i32),
    host: (i32, i32),
) {
    if target == guest.pos && buttons == guest.buttons {
        return;
    }
    guest.screen = screen;
    // The guest's tablet takes exact positions: no resync, no stretching.
    if crate::svm::linux_tablet_feed(target, screen, buttons, 0) {
        guest.pos = target;
        guest.buttons = buttons;
        return;
    }
    static LAST_EVENT_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let now = crate::time::monotonic_nanoseconds();
    let idle = now.saturating_sub(LAST_EVENT_NS.swap(now, core::sync::atomic::Ordering::Relaxed))
        > 400_000_000;
    let epoch = crate::svm::linux_mouse_epoch();
    let held = guest.buttons;
    // Never while a button is down in the guest: the trip to the corner
    // would drag whatever was pressed (a link) along.
    let resync = held == 0 && (!guest.over || idle || epoch != guest.epoch);
    guest.epoch = epoch;
    if resync {
        // Moves happen with the previous button state, the new state is
        // applied at the destination, so a click never lands in the corner.
        crate::svm::linux_mouse_feed(-screen.0 - 64, -screen.1 - 64, held);
        guest.pos = (0, 0);
    }
    let (dx, dy) = (target.0 - guest.pos.0, target.1 - guest.pos.1);
    static SENT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let sent = SENT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if sent.is_multiple_of(40) {
        serial::format(format_args!(
            "AEROS_LINUX_POINTER host=({},{}) guest=({},{}) buttons={} sent={}\n",
            host.0, host.1, target.0, target.1, buttons, sent
        ));
    }
    if dx != 0 || dy != 0 {
        crate::svm::linux_mouse_feed(dx, dy, held);
        guest.pos = target;
    }
    // A click shorter than the guest can notice (press and release inside one
    // input slice, e.g. a synthetic click) is stretched: the button stays down
    // for a minimum time so the pointer move that precedes it is processed
    // first and X sees a real press.
    static PRESSED_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    if buttons != held {
        if held == 0 {
            PRESSED_NS.store(now, core::sync::atomic::Ordering::Relaxed);
        } else if buttons == 0
            && now.saturating_sub(PRESSED_NS.load(core::sync::atomic::Ordering::Relaxed))
                < 80_000_000
        {
            return;
        }
        crate::svm::linux_mouse_feed(0, 0, buttons);
        guest.buttons = buttons;
    }
}

/// Turns the AerOS pointer into PS/2 mouse packets for the guest while it is
/// over the full-desktop Linux screen. Returns whether the pointer is over
/// the guest screen.
fn forward_pointer_to_linux(
    frame: &FrameBuffer,
    state: &DesktopState,
    pointer: &crate::mouse::MouseState,
    guest: &mut GuestPointer,
) -> bool {
    let active = state.app == DesktopApp::Linux
        && state.screen == Screen::Desktop
        && state.overlay == Overlay::None
        && !state.card_open()
        && crate::svm::linux_ready();
    let geometry = if active {
        crate::svm::linux_framebuffer()
    } else {
        None
    };
    let Some((_, width, height, _)) = geometry else {
        release_guest_buttons(guest);
        return false;
    };
    let rect = linux_screen_rect(frame, width, height);
    if !rect.contains(Point::new(pointer.x, pointer.y)) {
        release_guest_buttons(guest);
        return false;
    }
    let target = if linux_zoomed() {
        let (pan_x, pan_y) = linux_pan();
        (
            (pan_x + pointer.x - rect.x).clamp(0, width as i32 - 1),
            (pan_y + pointer.y - rect.y).clamp(0, height as i32 - 1),
        )
    } else {
        (
            (((pointer.x - rect.x) as i64 * width as i64 / rect.width as i64) as i32)
                .clamp(0, width as i32 - 1),
            (((pointer.y - rect.y) as i64 * height as i64 / rect.height as i64) as i32)
                .clamp(0, height as i32 - 1),
        )
    };
    send_guest_pointer(
        guest,
        target,
        pointer_buttons(pointer),
        (width as i32, height as i32),
        (pointer.x, pointer.y),
    );
    true
}

// ---- Seamless mode: each guest X window as its own AerOS window ----------

const SEAM_SLOTS: usize = 16;

#[derive(Clone, Copy)]
struct SeamSlot {
    id: u32,
    /// Out of its frame: maximized (above the dock) or full screen;
    /// `restore` is the guest size it had before.
    max: bool,
    /// Maximized with its button: fills the screen above the dock.
    manual: bool,
    restore: (u32, u32),
    /// Top-left of the AerOS frame, in logical desktop coordinates.
    x: i32,
    y: i32,
    /// The app itself went full screen (it covers the whole guest screen):
    /// shown over everything, dock included; undone when it stops.
    auto_max: bool,
    /// The guest size it last had while not covering the screen.
    seen: (u32, u32),
    /// Until then a new window that changes its size by itself is put in the
    /// middle again, `step` steps down like at first; 0 once it was moved.
    settle_until: u64,
    step: i32,
    /// It fills half of the screen; `x`, `y` and `restore` stay what they were.
    half: Option<snap::Side>,
    glide: SeamGlide,
    /// See `next_height`.
    height: u32,
}

/// A window on its way to a new size, to the dock or back (physical pixels).
#[derive(Clone, Copy)]
struct SeamGlide {
    from: Rect,
    /// Where it was last meant to be, and whether that was out of sight.
    to: Rect,
    hidden: bool,
    /// The app was asked for the size of `to` and may still have its old one.
    asked: bool,
    start_ns: u64,
}

const SEAM_GLIDE_NS: u64 = 320_000_000;

impl SeamGlide {
    const NEW: Self = Self {
        from: Rect::new(0, 0, 0, 0),
        to: Rect::new(0, 0, 0, 0),
        hidden: false,
        asked: false,
        start_ns: 0,
    };

    fn moving(&self, now: u64) -> bool {
        self.start_ns != 0 && now.saturating_sub(self.start_ns) < SEAM_GLIDE_NS
    }

    /// Where the window is drawn now.
    fn place(&self, now: u64) -> Rect {
        if !self.moving(now) {
            return self.to;
        }
        let progress = progress_of(now, self.start_ns, SEAM_GLIDE_NS);
        let t = motion::spring_curve(progress, if self.hidden { 1_000 } else { 880 });
        Rect::new(
            lerp_i32(self.from.x, self.to.x, t),
            lerp_i32(self.from.y, self.to.y, t),
            lerp_i32(self.from.width, self.to.width, t).max(1),
            lerp_i32(self.from.height, self.to.height, t).max(1),
        )
    }

    /// Aims at `to`. True when that starts a new movement: the first time,
    /// into or out of sight, or to another size (`steady`: the user is
    /// moving or sizing it, so it follows at once).
    fn aim(&mut self, to: Rect, hidden: bool, steady: bool, now: u64) -> bool {
        let resized =
            (to.width - self.to.width).abs() > 24 || (to.height - self.to.height).abs() > 24;
        let new = self.to.width == 0;
        let starts = !steady && (new || hidden != self.hidden || resized && !hidden);
        if starts {
            self.from = if new {
                to.expand(-to.width.min(to.height) / 16)
            } else {
                self.place(now)
            };
            self.start_ns = now;
        }
        self.to = to;
        self.hidden = hidden;
        self.asked &= !starts;
        starts
    }

    /// Off to `to`, whose size the app is asked for at the same time.
    fn send(&mut self, to: Rect, now: u64) {
        self.from = self.place(now);
        self.to = to;
        self.hidden = false;
        self.asked = true;
        self.start_ns = now;
    }
}

/// AerOS's and Linux's windows are in one stack: each gets the next number
/// when it comes to the front, and the higher one covers the other.
fn next_height() -> u32 {
    static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    LAST.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// The windows that were there before Super+D.
#[derive(Clone, Copy)]
struct PutAway {
    app: DesktopApp,
    behind: [DesktopApp; BEHIND_MAX],
    linux: [u32; SEAM_SLOTS],
    focus: u32,
}

/// A window that is not the AerOS one in front.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StackedWindow {
    AerOs(DesktopApp),
    Linux(u32),
}

/// Host-side bookkeeping for the guest's windows: where each AerOS frame
/// sits, the stacking order, which one has keyboard focus, and a drag in
/// progress. The windows' contents/geometry come from the guest agent's
/// table (`svm::linux_windows`).
#[derive(Clone, Copy)]
struct Seamless {
    enabled: bool,
    slots: [SeamSlot; SEAM_SLOTS],
    /// Window ids back to front; 0 = unused entry.
    order: [u32; SEAM_SLOTS],
    focus: u32,
    drag: u32,
    grab: (i32, i32),
    /// The window has left its place since the button went down.
    dragged: bool,
    /// Window being resized from its bottom-right grip, the pointer and the
    /// window size when the drag began, and the last size sent to the guest.
    resize: u32,
    resize_from: (i32, i32, u32, u32),
    resize_sent: (u32, u32, u64),
    /// Which sizes the drag changes (see `SeamHit::Grip`).
    resize_axes: u8,
    /// The window whose top-right control zone the pointer rests in, and
    /// since when (the buttons appear after `SEAM_CONTROLS_DELAY_NS`).
    hover: u32,
    hover_since: u64,
    minimized: [u32; SEAM_SLOTS],
    /// The window shown picture-in-picture (small, above everything).
    pip: u32,
    /// A press that began in a window's content: the window, where it sat on
    /// the guest screen, where its frame and its picture were (physical) and
    /// whether that was stretched, all fixed at the press. If the app
    /// moves itself meanwhile (dragged by its own title bar), the frame
    /// follows; on release the app goes back to its place on the guest screen.
    held: u32,
    held_guest: (i32, i32),
    held_chrome: (i32, i32),
    held_content: Rect,
    held_stretched: bool,
}

const SEAM_CONTROLS_DELAY_NS: u64 = 500_000_000;
/// Apps often open small and grow to their real size a moment later.
const SEAM_SETTLE_NS: u64 = 6_000_000_000;

impl Seamless {
    const fn new() -> Self {
        Self {
            enabled: false,
            slots: [SeamSlot {
                id: 0,
                max: false,
                manual: false,
                restore: (0, 0),
                x: 0,
                y: 0,
                auto_max: false,
                seen: (0, 0),
                settle_until: 0,
                step: 0,
                half: None,
                glide: SeamGlide::NEW,
                height: 0,
            }; SEAM_SLOTS],
            hover: 0,
            hover_since: 0,
            minimized: [0; SEAM_SLOTS],
            pip: 0,
            order: [0; SEAM_SLOTS],
            focus: 0,
            drag: 0,
            grab: (0, 0),
            dragged: false,
            resize: 0,
            resize_from: (0, 0, 0, 0),
            resize_sent: (0, 0, 0),
            resize_axes: 3,
            held: 0,
            held_guest: (0, 0),
            held_chrome: (0, 0),
            held_content: Rect::new(0, 0, 0, 0),
            held_stretched: false,
        }
    }

    fn slot(&self, id: u32) -> Option<SeamSlot> {
        self.slots
            .iter()
            .copied()
            .find(|slot| slot.id == id && id != 0)
    }

    fn remove_from_order(&mut self, id: u32) {
        let mut kept = 0;
        for index in 0..SEAM_SLOTS {
            if self.order[index] != id {
                self.order[kept] = self.order[index];
                kept += 1;
            }
        }
        for entry in &mut self.order[kept..] {
            *entry = 0;
        }
    }

    fn controls_shown(&self, id: u32, now: u64) -> bool {
        id != 0
            && self.hover == id
            && now.saturating_sub(self.hover_since) >= SEAM_CONTROLS_DELAY_NS
    }

    fn is_minimized(&self, id: u32) -> bool {
        id != 0 && self.minimized.contains(&id)
    }

    fn minimize(&mut self, id: u32) {
        if !self.is_minimized(id)
            && let Some(entry) = self.minimized.iter_mut().find(|entry| **entry == 0)
        {
            *entry = id;
        }
        if self.focus == id {
            self.focus = 0;
        }
        self.hover = 0;
    }

    fn restore_window(&mut self, id: u32) {
        for entry in self.minimized.iter_mut().filter(|entry| **entry == id) {
            *entry = 0;
        }
    }

    /// The full-screen window, if any (it hides the dock too).
    fn fullscreen(&self) -> u32 {
        self.slots
            .iter()
            .find(|slot| slot.id != 0 && slot.auto_max && !self.is_minimized(slot.id))
            .map_or(0, |slot| slot.id)
    }

    /// A maximized or full-screen window, if any: the desktop is covered, so
    /// its icons and the corner controls are hidden.
    fn covering(&self) -> u32 {
        self.slots
            .iter()
            .find(|slot| slot.id != 0 && slot.max && !self.is_minimized(slot.id))
            .map_or(0, |slot| slot.id)
    }

    fn raise(&mut self, id: u32) {
        self.remove_from_order(id);
        if let Some(entry) = self.order.iter_mut().find(|entry| **entry == 0) {
            *entry = id;
        }
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) {
            slot.height = next_height();
        }
    }

    /// Reconciles the slots with the guest's current window list: new windows
    /// get a cascaded position and the keyboard, vanished ones are dropped.
    /// Returns whether anything changed.
    fn sync(&mut self, layout: Layout, windows: &crate::svm::GuestWindows) -> bool {
        let live = &windows.windows[..windows.count];
        let now = crate::time::monotonic_nanoseconds();
        let mut changed = false;
        for index in 0..SEAM_SLOTS {
            let id = self.slots[index].id;
            if id != 0 && !live.iter().any(|window| window.id == id) {
                self.remove_from_order(id);
                if self.focus == id {
                    self.focus = 0;
                }
                if self.drag == id {
                    self.drag = 0;
                }
                if self.resize == id {
                    self.resize = 0;
                }
                if self.held == id {
                    self.held = 0;
                }
                self.slots[index].id = 0;
                self.restore_window(id);
                if self.pip == id {
                    self.pip = 0;
                }
                if self.hover == id {
                    self.hover = 0;
                }
                changed = true;
            }
        }
        // An app that went fullscreen covers the whole guest screen: show it
        // full screen here too, and back in its frame once it stops.
        for window in live {
            let covers = window.x <= 0
                && window.y <= 0
                && window.width >= windows.screen_width
                && window.height >= windows.screen_height;
            let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == window.id) else {
                continue;
            };
            if covers && !slot.auto_max {
                if !slot.max && slot.half.is_none() {
                    slot.restore = slot.seen;
                }
                slot.max = true;
                slot.auto_max = true;
                changed = true;
            } else if !covers && slot.auto_max {
                slot.auto_max = false;
                slot.max = slot.manual;
                changed = true;
            }
            if [self.drag, self.resize].contains(&slot.id) || slot.max || slot.half.is_some() {
                slot.settle_until = 0;
            }
            if !covers {
                let size = (window.width, window.height);
                if slot.seen != size && now < slot.settle_until {
                    let origin = seam_place(layout, size, slot.step);
                    (slot.x, slot.y) = (origin.x, origin.y);
                    changed = true;
                }
                slot.seen = size;
            }
        }
        for window in live {
            if self.slot(window.id).is_some() {
                continue;
            }
            let used = self.slots.iter().filter(|slot| slot.id != 0).count() as i32;
            let step = used % 6;
            let origin = seam_place(layout, (window.width, window.height), step);
            if let Some(free) = self.slots.iter_mut().find(|slot| slot.id == 0) {
                *free = SeamSlot {
                    id: window.id,
                    max: false,
                    manual: false,
                    restore: (0, 0),
                    x: origin.x,
                    y: origin.y,
                    auto_max: false,
                    seen: (window.width, window.height),
                    settle_until: now + SEAM_SETTLE_NS,
                    step,
                    half: None,
                    glide: SeamGlide::NEW,
                    height: 0,
                };
                self.raise(window.id);
                // The keyboard goes to a new window only when the user just
                // started a Linux app: one that pops up by itself while
                // something else is being typed (a password) doesn't get it.
                if user_started_linux_app() {
                    self.focus = window.id;
                    linux_app_arrived();
                }
                changed = true;
            }
        }
        changed
    }
}

static LOCK_REQUESTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Locks the session at the desktop's next turn (after a resume).
pub(crate) fn request_lock() {
    LOCK_REQUESTED.store(true, Ordering::Release);
}

/// When the user last started a Linux app (Store, Terminal bridge).
static LINUX_LAUNCH_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// A big app's first window can take this long, and still gets the keyboard.
const LAUNCH_WAIT_NS: u64 = 60_000_000_000;
/// A second press starts the app again when nothing came for this long.
const LAUNCH_AGAIN_NS: u64 = 20_000_000_000;
/// After its first window, for a second one (a splash screen, then the app).
const LAUNCH_SETTLE_NS: u64 = 10_000_000_000;
/// The app whose first window hasn't come yet.
static OPENING_APP: crate::sync::TicketLock<shell::Text<24>> =
    crate::sync::TicketLock::new(shell::Text::new());
/// When its window came, or the wait ended (0: still waiting, or nothing to).
static OPENED_NS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_linux_launch() {
    LINUX_LAUNCH_NS.store(
        crate::time::monotonic_nanoseconds().max(1),
        Ordering::Relaxed,
    );
}

/// `note_linux_launch` for an app with a window: says so until it shows.
/// False when that app is already on its way: each more press would start
/// the whole program once more.
pub(crate) fn note_linux_app_launch(name: &str) -> bool {
    let now = crate::time::monotonic_nanoseconds();
    let mut opening = OPENING_APP.lock();
    let since = now.saturating_sub(LINUX_LAUNCH_NS.load(Ordering::Relaxed));
    let same = !opening.as_str().is_empty() && name.starts_with(opening.as_str());
    if same && OPENED_NS.load(Ordering::Relaxed) == 0 && since < LAUNCH_AGAIN_NS {
        return false;
    }
    note_linux_launch();
    opening.clear();
    for character in name.chars().take(20) {
        let _ = opening.push_str_checked(character.encode_utf8(&mut [0; 4]));
    }
    OPENED_NS.store(0, Ordering::Relaxed);
    true
}

fn user_started_linux_app() -> bool {
    let at = LINUX_LAUNCH_NS.load(Ordering::Relaxed);
    at != 0 && crate::time::monotonic_nanoseconds().saturating_sub(at) <= LAUNCH_WAIT_NS
}

/// A window of the app the user started is there.
fn linux_app_arrived() {
    let now = crate::time::monotonic_nanoseconds();
    let at = LINUX_LAUNCH_NS.load(Ordering::Relaxed);
    LINUX_LAUNCH_NS.store(
        at.min(now.saturating_sub(LAUNCH_WAIT_NS - LAUNCH_SETTLE_NS))
            .max(1),
        Ordering::Relaxed,
    );
    if !OPENING_APP.lock().as_str().is_empty() {
        OPENED_NS.store(now, Ordering::Relaxed);
        serial::format(format_args!(
            "AEROS_LINUX_APP_OPENED after_ms={}\n",
            now.saturating_sub(at) / 1_000_000
        ));
    }
}

/// The app being opened failed instead (a program that ended with an error
/// after about as long as the wait has been): says so.
fn opening_app_failed(ran_s: u32, now: u64) -> bool {
    let waited_s = now.saturating_sub(LINUX_LAUNCH_NS.load(Ordering::Relaxed)) / 1_000_000_000;
    let name = *OPENING_APP.lock();
    if name.as_str().is_empty()
        || OPENED_NS.load(Ordering::Relaxed) != 0
        || waited_s.abs_diff(u64::from(ran_s)) > 2
    {
        return false;
    }
    OPENED_NS.store(now, Ordering::Relaxed);
    let mut said: shell::Text<96> = shell::Text::new();
    let _ = write!(
        said,
        "{} closed before it could open. Try it again.",
        name.as_str()
    );
    crate::notify::push(1, name.as_str(), said.as_str());
    true
}

/// The app being opened, how long it has taken and how far its pill is in
/// (255: fully shown).
fn opening_app(now: u64) -> Option<(shell::Text<24>, u64, u8)> {
    let mut name = OPENING_APP.lock();
    if name.as_str().is_empty() {
        return None;
    }
    let at = LINUX_LAUNCH_NS.load(Ordering::Relaxed);
    let elapsed = now.saturating_sub(at);
    let opened = OPENED_NS.load(Ordering::Relaxed);
    if opened == 0 {
        if elapsed >= LAUNCH_WAIT_NS {
            OPENED_NS.store(now, Ordering::Relaxed);
        }
        let alpha = (elapsed * 255 / LOADING_FADE_NS).min(255) as u8;
        return Some((*name, elapsed, alpha));
    }
    let gone = now.saturating_sub(opened);
    if gone >= LOADING_FADE_NS {
        name.clear();
        return None;
    }
    let alpha = 255 - (gone * 255 / LOADING_FADE_NS) as u8;
    Some((*name, elapsed, alpha))
}

struct SeamGeometry {
    chrome: Rect,
    content: Rect,
    /// Minimize, maximize, close.
    buttons: [Rect; 3],
    /// Where resting the pointer brings the buttons up.
    controls: Rect,
    grip: Rect,
}

/// Physical-pixel layout of one guest window's AerOS frame. The content area
/// is the guest window's own size, 1:1, so text stays sharp.
/// The whole screen (`full`) or, for a maximized window, the part above
/// the dock.
fn seam_max_rect(layout: Layout, full: bool) -> Rect {
    let screen = Rect::new(
        0,
        0,
        layout.scale.logical(DESIGN_WIDTH) + 2 * layout.offset.x,
        layout.scale.logical(DESIGN_HEIGHT) + 2 * layout.offset.y,
    );
    if full {
        return screen;
    }
    let dock_top = layout.rect(dock_rect()).y - layout.scale.logical(4);
    Rect::new(0, 0, screen.width, dock_top.clamp(1, screen.height))
}

/// Where a new window goes (its slot's place): in the middle of the space
/// above the dock, `step` steps down and to the right so that several show.
fn seam_place(layout: Layout, size: (u32, u32), step: i32) -> Point {
    let area = seam_max_rect(layout, false);
    let margins = 2 * layout.scale.logical(6);
    let shift = step * layout.scale.logical(16);
    let middle = |space: i32, size: u32| {
        let free = (space - margins - size.min(1 << 16) as i32).max(0);
        (free / 2 + shift).min(free)
    };
    layout.to_logical(Point::new(
        middle(area.width, size.0),
        middle(area.height, size.1),
    ))
}

fn seam_geometry(layout: Layout, slot: SeamSlot, window: &crate::svm::GuestWindow) -> SeamGeometry {
    let (width, height) = (window.width as i32, window.height as i32);
    let (chrome, content) = if slot.max {
        let area = seam_max_rect(layout, slot.auto_max || !slot.manual);
        (area, area)
    } else {
        let margin = layout.scale.logical(6);
        let origin = match slot.half {
            Some(side) => snap::half_rect(layout, side),
            None => layout.rect(Rect::new(slot.x, slot.y, 0, 0)),
        };
        (
            Rect::new(origin.x, origin.y, width + 2 * margin, height + 2 * margin),
            Rect::new(origin.x + margin, origin.y + margin, width, height),
        )
    };
    let size = layout.scale.logical(12);
    let gap = layout.scale.logical(5);
    let top = content.y + layout.scale.logical(5);
    // Top left, clear of the rounded corner: minimize, maximize, close.
    let left = content.x + layout.scale.logical(14);
    let button = |index: i32| Rect::new(left + index * (size + gap), top, size, size);
    let zone_width = layout.scale.logical(88);
    let corner = layout.scale.logical(18);
    SeamGeometry {
        chrome,
        content,
        buttons: [button(0), button(1), button(2)],
        controls: Rect::new(content.x, content.y, zone_width, layout.scale.logical(22)),
        grip: Rect::new(
            chrome.right() - corner,
            chrome.bottom() - corner,
            corner,
            corner,
        ),
    }
}

/// Where the open menus of Linux apps go, with the window each belongs to:
/// (popup, window, place on the screen). Beside the window just as in Linux,
/// where it may be in another place.
fn seam_popups(
    layout: Layout,
    seam: &Seamless,
    windows: &crate::svm::GuestWindows,
) -> [Option<(u32, u32, Rect)>; crate::svm::GUEST_MAX_POPUPS] {
    let mut places = [None; crate::svm::GUEST_MAX_POPUPS];
    if windows.popup_count == 0 {
        return places;
    }
    let find = |id: u32| {
        windows.windows[..windows.count]
            .iter()
            .find(|window| window.id == id && id != 0)
            .filter(|_| !seam.is_minimized(id) && seam.pip != id)
    };
    let owner = find(seam.focus).or_else(|| seam.order.iter().rev().find_map(|&id| find(id)));
    let Some((owner, slot)) = owner.and_then(|owner| Some((owner, seam.slot(owner.id)?))) else {
        return places;
    };
    let content = seam_geometry(layout, slot, owner).content;
    for (place, popup) in places.iter_mut().zip(windows.popups()) {
        *place = Some((
            popup.id,
            owner.id,
            seam_popup_rect(content, slot.max, owner, popup),
        ));
    }
    places
}

fn seam_popup_rect(
    content: Rect,
    stretched: bool,
    owner: &crate::svm::GuestWindow,
    popup: &crate::svm::GuestWindow,
) -> Rect {
    let along = |length: i32, shown: i32, side: u32| {
        if stretched && side > 0 {
            (i64::from(length) * i64::from(shown) / i64::from(side)) as i32
        } else {
            length
        }
    };
    let across = |length: i32| along(length, content.width, owner.width);
    let down = |length: i32| along(length, content.height, owner.height);
    Rect::new(
        content.x + across(popup.x.saturating_sub(owner.x)),
        content.y + down(popup.y.saturating_sub(owner.y)),
        across(popup.width as i32),
        down(popup.height as i32),
    )
}

fn draw_seam_popups(painter: &mut Painter<'_>, layout: Layout, state: &DesktopState) {
    let Some(windows) = crate::svm::linux_windows() else {
        return;
    };
    for (id, _, at) in seam_popups(layout, &state.seamless, &windows)
        .into_iter()
        .flatten()
    {
        if let Some(surface) = crate::svm::linux_surface(id) {
            // SAFETY: `linux_surface` checked the buffer lies in the pool.
            unsafe {
                painter.blit_scaled(
                    at,
                    surface.pixels,
                    surface.width,
                    surface.height,
                    surface.stride,
                );
            }
        }
    }
}

/// Where `point` on AerOS's screen is for Linux in a window whose corner is
/// at `origin` there. The picture of a maximized window is stretched over its
/// `content`, so the pointer is as well; others show pixel for pixel.
fn seam_guest_point(
    point: Point,
    content: Rect,
    stretched: bool,
    origin: (i32, i32),
    size: (u32, u32),
    screen: (i32, i32),
) -> (i32, i32) {
    let along = |offset: i32, shown: i32, side: u32| {
        if stretched && shown > 0 {
            (i64::from(offset) * i64::from(side) / i64::from(shown)) as i32
        } else {
            offset
        }
    };
    let x = origin.0 + along(point.x - content.x, content.width, size.0);
    let y = origin.1 + along(point.y - content.y, content.height, size.1);
    (
        x.clamp(0, (screen.0 - 1).max(0)),
        y.clamp(0, (screen.1 - 1).max(0)),
    )
}

/// The pointer meets the same spot of the picture in every kind of window.
#[cfg(feature = "boot-test")]
pub(crate) fn seam_pointer_self_test() -> bool {
    let screen = (2048, 1152);
    let full = Rect::new(0, 0, 2880, 1800);
    let at = |x, y| seam_guest_point(Point::new(x, y), full, true, (0, 0), (2048, 1152), screen);
    let framed = Rect::new(300, 200, 1440, 900);
    at(0, 0) == (0, 0)
        && at(1440, 900) == (1024, 576)
        && at(2879, 1799) == (2047, 1151)
        && seam_guest_point(
            Point::new(310, 220),
            framed,
            false,
            (40, 50),
            (1440, 900),
            screen,
        ) == (50, 70)
        && {
            // A menu is where the pointer opened it, stretched or not.
            let mut owner = crate::svm::GuestWindow::EMPTY;
            (owner.x, owner.y, owner.width, owner.height) = (40, 50, 1440, 900);
            let mut popup = owner;
            (popup.x, popup.y, popup.width, popup.height) = (50, 70, 200, 300);
            let plain = seam_popup_rect(framed, false, &owner, &popup);
            (popup.x, popup.y) = (40 + 720, 50 + 450);
            let twice = seam_popup_rect(full, true, &owner, &popup);
            (plain.x, plain.y, plain.width) == (310, 220, 200)
                && (twice.x, twice.y, twice.width) == (1440, 900, 400)
        }
        && crate::svm::guest_popup_self_test()
        && in_capsule(Rect::new(0, 0, 100, 20), 50, 0)
        && !in_capsule(Rect::new(0, 0, 100, 20), 0, 0)
}

#[derive(Clone, Copy)]
enum SeamHit {
    Minimize(u32),
    Maximize(u32),
    Close(u32),
    /// An edge to resize by: bit 0 the width (right edge), bit 1 the height
    /// (bottom edge).
    Grip(u32, u8),
    Title(u32),
    Content(u32),
}

/// The top-most guest window under `point` (physical pixels), and the part.
fn seam_hit(
    layout: Layout,
    seam: &Seamless,
    windows: &crate::svm::GuestWindows,
    point: Point,
    above: u32,
) -> Option<SeamHit> {
    let covered = |id: u32| seam.slot(id).is_none_or(|slot| slot.height < above);
    // A menu counts as part of its window, whose measure the pointer keeps.
    for (_, owner, at) in seam_popups(layout, seam, windows).into_iter().flatten() {
        if at.contains(point) && !covered(owner) {
            return Some(SeamHit::Content(owner));
        }
    }
    for &id in seam.order.iter().rev().filter(|id| **id != 0) {
        let (Some(slot), Some(window)) = (
            seam.slot(id),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == id),
        ) else {
            continue;
        };
        if seam.is_minimized(id) || seam.pip == id || covered(id) {
            continue;
        }
        let geometry = seam_geometry(layout, slot, window);
        if seam.controls_shown(id, crate::time::monotonic_nanoseconds()) {
            let [minimize, maximize, close] = geometry.buttons;
            if minimize.contains(point) {
                return Some(SeamHit::Minimize(id));
            }
            if maximize.contains(point) {
                return Some(SeamHit::Maximize(id));
            }
            if close.contains(point) {
                return Some(SeamHit::Close(id));
            }
        }
        if !slot.max && !geometry.content.contains(point) {
            // The right and bottom edges, a little wider than the frame.
            let band = layout.scale.logical(8);
            let outer = Rect::new(
                geometry.chrome.x,
                geometry.chrome.y,
                geometry.chrome.width + band,
                geometry.chrome.height + band,
            );
            if outer.contains(point) {
                let axes = u8::from(point.x >= geometry.content.right())
                    | (u8::from(point.y >= geometry.content.bottom()) << 1);
                let axes = if geometry.grip.contains(point) {
                    3
                } else {
                    axes
                };
                if axes != 0 {
                    return Some(SeamHit::Grip(id, axes));
                }
            }
        }
        if geometry.content.contains(point) {
            return Some(SeamHit::Content(id));
        }
        if !slot.max && geometry.chrome.contains(point) {
            return Some(SeamHit::Title(id));
        }
    }
    None
}

/// Game mode: a crosshair in the middle of the screen, Do Not Disturb on,
/// and Shift+< latching Shift for the focused game.
static GAME_MODE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static GAME_DND_BEFORE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static SHIFT_LOCK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn game_mode() -> bool {
    GAME_MODE.load(Ordering::Relaxed)
}

fn set_game_mode(on: bool) {
    if GAME_MODE.swap(on, Ordering::Relaxed) == on {
        return;
    }
    if on {
        GAME_DND_BEFORE.store(crate::notify::do_not_disturb(), Ordering::Relaxed);
        crate::notify::set_do_not_disturb(true);
        crate::notify::push(
            1,
            "Game mode on",
            "Crosshair on, notifications held. Shift+< locks Shift.",
        );
    } else {
        if SHIFT_LOCK.swap(false, Ordering::Relaxed) {
            crate::svm::linux_feed_scancode(0xaa);
        }
        crate::notify::set_do_not_disturb(GAME_DND_BEFORE.load(Ordering::Relaxed));
        crate::notify::push(1, "Game mode off", "Notifications are back.");
    }
}

/// The crosshair's rectangle (physical pixels) on a `width` x `height` screen.
fn crosshair_rect(width: i32, height: i32) -> Rect {
    let size = (height / 40).max(16);
    Rect::new(width / 2 - size / 2, height / 2 - size / 2, size, size)
}

/// A thin white cross with a dark rim, at the centre of the screen.
fn draw_crosshair(frame: &mut FrameBuffer) {
    if !game_mode() {
        return;
    }
    let bounds = crosshair_rect(frame.width() as i32, frame.height() as i32);
    let thick = (bounds.width / 9).max(2);
    let mut painter = Painter::new(frame);
    let centre = Point::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    let arms = [
        Rect::new(bounds.x, centre.y - thick / 2, bounds.width, thick),
        Rect::new(centre.x - thick / 2, bounds.y, thick, bounds.height),
    ];
    for arm in arms {
        painter.fill_rounded_rect(arm.expand(1), CornerRadii::all(1), Rgba::new(0, 0, 0, 170));
    }
    for arm in arms {
        painter.fill_rounded_rect(arm, CornerRadii::all(1), Rgba::new(255, 255, 255, 235));
    }
}

/// Super combinations (with Super held, a key just pressed). Returns whether
/// the screen needs redrawing, or `None` when the key isn't a shortcut.
///   D desktop (hide the windows, or bring them back)   E Files   I Settings   A quick settings
///   N notifications   B browser   T terminal   C Aero
///   S screenshot, with Shift of a part of the screen
/// (Super and an arrow: maximize, minimize or half of the screen, see the
/// extended keys and `snap`.)
fn super_shortcut(state: &mut DesktopState, code: u8) -> Option<bool> {
    let open = |state: &mut DesktopState, app: DesktopApp| {
        state.set_overlay(Overlay::None);
        state.close_popups();
        state.set_app(app);
        true
    };
    Some(match code {
        0x20 => {
            state.toggle_desktop();
            true
        }
        0x12 => {
            state.close_popups();
            state.open_files();
            true
        }
        0x17 => open(state, DesktopApp::Settings),
        0x30 => {
            state.close_popups();
            state.open_browser();
            true
        }
        0x14 => open(state, DesktopApp::Terminal),
        0x1e => {
            let target = if state.overlay == Overlay::Quick {
                Overlay::None
            } else {
                Overlay::Quick
            };
            state.set_overlay(target);
            true
        }
        0x31 => {
            state.toggle_notify_center();
            true
        }
        0x2e => {
            state.toggle_aero();
            true
        }
        0x1f if SHIFT_HELD.load(Ordering::Relaxed) => {
            state.close_popups();
            state.snip_start();
            true
        }
        0x1f => {
            state.screenshot_at_ns = crate::time::monotonic_nanoseconds() + 150_000_000;
            false
        }
        0x22 => {
            set_game_mode(!game_mode());
            true
        }
        0x19 if state.seamless.enabled => {
            let seam = &mut state.seamless;
            if seam.pip != 0 {
                seam.focus = seam.pip;
                seam.raise(seam.pip);
                seam.pip = 0;
            } else if seam.focus != 0 {
                seam.pip = seam.focus;
                seam.focus = 0;
            }
            true
        }
        _ => return None,
    })
}

/// Whether keystrokes currently go to a Linux guest window.
fn guest_has_keyboard(state: &DesktopState) -> bool {
    state.screen == Screen::Desktop
        && !state.card_open()
        && !aeros_layer_open(state)
        && crate::svm::linux_ready()
        && (state.app == DesktopApp::Linux
            || state.web_page_keys()
            || (state.seamless.enabled
                && state.seamless.focus != 0
                && state.app == DesktopApp::None
                && state.overlay == Overlay::None))
}

/// An AerOS panel or menu is in front of the Linux windows: keys and clicks
/// are its, not the app's behind it.
fn aeros_layer_open(state: &DesktopState) -> bool {
    state.search_open
        || state.aero_open
        || state.menu_open
        || state.ctx_open
        || state.parcel_open
        || state.switcher_open
        || state.clip_open
        || state.notif_open
        || state.secret.is_some()
}

/// The Super+V clipboard history popup.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OskKey {
    Char(u8),
    Shift,
    Backspace,
    Symbols,
    Space,
    Enter,
    Hide,
}

const OSK_KEY_H: i32 = 30;
const OSK_GAP: i32 = 5;
const OSK_X: i32 = 16;
const OSK_W: i32 = 720;

fn osk_rect() -> Rect {
    let height = 4 * OSK_KEY_H + 3 * OSK_GAP + 16;
    Rect::new(OSK_X - 8, DESIGN_HEIGHT - height - 4, OSK_W + 16, height)
}

/// Every key of the on-screen keyboard with its rectangle (logical
/// coordinates), for drawing and for hit testing.
fn osk_keys(symbols: bool) -> ([(Rect, OskKey); 40], usize) {
    let mut keys = [(Rect::new(0, 0, 0, 0), OskKey::Space); 40];
    let mut count = 0;
    let top = osk_rect().y + 8;
    let unit = (OSK_W - 9 * OSK_GAP) / 10;
    let rows: [&[u8]; 3] = if symbols {
        [b"1234567890", b"-/:;()&@\"", b".,?!'#="]
    } else {
        [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"]
    };
    for (row, letters) in rows.iter().enumerate().take(2) {
        let y = top + row as i32 * (OSK_KEY_H + OSK_GAP);
        let width = letters.len() as i32 * unit + (letters.len() as i32 - 1) * OSK_GAP;
        let mut x = OSK_X + (OSK_W - width) / 2;
        for &letter in letters.iter() {
            keys[count] = (Rect::new(x, y, unit, OSK_KEY_H), OskKey::Char(letter));
            count += 1;
            x += unit + OSK_GAP;
        }
    }
    let y = top + 2 * (OSK_KEY_H + OSK_GAP);
    let wide = unit * 3 / 2;
    let letters = rows[2];
    let width = 2 * wide + letters.len() as i32 * unit + (letters.len() as i32 + 1) * OSK_GAP;
    let mut x = OSK_X + (OSK_W - width) / 2;
    keys[count] = (Rect::new(x, y, wide, OSK_KEY_H), OskKey::Shift);
    count += 1;
    x += wide + OSK_GAP;
    for &letter in letters.iter() {
        keys[count] = (Rect::new(x, y, unit, OSK_KEY_H), OskKey::Char(letter));
        count += 1;
        x += unit + OSK_GAP;
    }
    keys[count] = (Rect::new(x, y, wide, OSK_KEY_H), OskKey::Backspace);
    count += 1;
    let y = top + 3 * (OSK_KEY_H + OSK_GAP);
    let side = unit * 3 / 2;
    let enter = unit * 2;
    let space = OSK_W - side - unit - unit - enter - 4 * OSK_GAP;
    let mut x = OSK_X;
    keys[count] = (Rect::new(x, y, side, OSK_KEY_H), OskKey::Symbols);
    count += 1;
    x += side + OSK_GAP;
    keys[count] = (Rect::new(x, y, unit, OSK_KEY_H), OskKey::Hide);
    count += 1;
    x += unit + OSK_GAP;
    keys[count] = (Rect::new(x, y, space, OSK_KEY_H), OskKey::Space);
    count += 1;
    x += space + OSK_GAP;
    keys[count] = (Rect::new(x, y, unit, OSK_KEY_H), OskKey::Char(b'.'));
    count += 1;
    x += unit + OSK_GAP;
    keys[count] = (Rect::new(x, y, enter, OSK_KEY_H), OskKey::Enter);
    count += 1;
    (keys, count)
}

/// The on-screen keyboard (shown for finger input when text is wanted).
fn draw_osk(painter: &mut Painter<'_>, layout: Layout, ui_font: RasterFont, state: &DesktopState) {
    let panel = osk_rect();
    painter.fill_rounded_rect(
        layout.rect(panel),
        layout.radii(CornerRadii::all(18)),
        Rgba::new(22, 27, 33, 240),
    );
    let (keys, count) = osk_keys(state.osk_symbols);
    for (rect, key) in &keys[..count] {
        let fill = match key {
            OskKey::Enter => Rgba::new(64, 140, 205, 255),
            OskKey::Shift if state.osk_shift => Rgba::new(226, 232, 238, 255),
            OskKey::Char(_) | OskKey::Space => Rgba::new(74, 82, 92, 255),
            _ => Rgba::new(48, 55, 64, 255),
        };
        painter.fill_rounded_rect(layout.rect(*rect), layout.radii(CornerRadii::all(8)), fill);
        let mut single = [0u8; 1];
        let label = match key {
            OskKey::Char(byte) => {
                single[0] = if state.osk_shift && byte.is_ascii_lowercase() {
                    byte.to_ascii_uppercase()
                } else {
                    *byte
                };
                core::str::from_utf8(&single).unwrap_or("?")
            }
            OskKey::Shift => "Shift",
            OskKey::Backspace => "Del",
            OskKey::Symbols => {
                if state.osk_symbols {
                    "ABC"
                } else {
                    "?123"
                }
            }
            OskKey::Space => "Space",
            OskKey::Enter => "Enter",
            OskKey::Hide => "Hide",
        };
        let ink = if matches!(key, OskKey::Shift) && state.osk_shift {
            Color::rgb(20, 26, 32)
        } else {
            Color::rgb(240, 243, 246)
        };
        centered_text(painter, layout, ui_font, *rect, label, 14, ink);
    }
}

static LOADING_SINCE_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static LOADING_DONE_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// The guest has shown a window at least once: the loading screen is over for good.
static LINUX_SEEN_UP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Fade in / out of the loading screen.
const LOADING_FADE_NS: u64 = 400_000_000;

/// When the desktop runtime started (0 = not yet): the boot splash is timed
/// from here.
static BOOT_SPLASH_START_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// How long the boot splash is on screen; the last part fades to dark, and
/// the setup screen then fades in from dark.
const BOOT_SPLASH_NS: u64 = 1_800_000_000;
const BOOT_SPLASH_FADE_NS: u64 = 350_000_000;
/// The longest the splash waits for Linux: it must never keep anyone out.
const LOAD_WAIT_NS: u64 = 30_000_000_000;
const LOAD_USUAL_NS: u64 = 10_000_000_000;

/// Linux, its apps' files and Aero are in memory (or won't come).
fn everything_loaded() -> bool {
    crate::svm::linux_loaded() && crate::brain::settled()
}

/// When the splash ends (0 until its fade has begun).
static BOOT_SPLASH_END_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// The boot splash for this frame, or `None` once it is over: the view
/// (progress and timing) and how far it has faded to dark (0 = not at all).
/// It stays until Linux with its apps and Aero are loaded, so the first app
/// opens at once.
fn boot_splash(now: u64) -> Option<(crate::loading::LoadingView, u8)> {
    use core::sync::atomic::Ordering::Relaxed;
    let start = BOOT_SPLASH_START_NS.load(Relaxed);
    if start == 0 {
        return None;
    }
    let elapsed = now.saturating_sub(start);
    let fade_start = BOOT_SPLASH_NS - BOOT_SPLASH_FADE_NS;
    let mut end = BOOT_SPLASH_END_NS.load(Relaxed);
    let waits = elapsed < LOAD_WAIT_NS && !everything_loaded();
    if end == 0 && elapsed >= fade_start && !waits {
        serial::format(format_args!(
            "AEROS_LOADED all={} after_ms={}\n",
            everything_loaded(),
            elapsed / 1_000_000
        ));
        end = now.max(start + fade_start) + BOOT_SPLASH_FADE_NS;
        BOOT_SPLASH_END_NS.store(end, Relaxed);
    }
    if end != 0 && now >= end {
        return None;
    }
    // Nears the end over the time a start usually takes, and fills up when
    // everything is there.
    let done = (elapsed.min(LOAD_USUAL_NS) * 1000 / LOAD_USUAL_NS) as u32;
    let inverse = 1000 - done;
    let own = 930 - 930 * inverse / 1000 * inverse / 1000;
    let target = if end != 0 { 1000 } else { own };
    let progress = motion::tween(motion::tween_key(23, 0), target as i32, motion::SETTLE, now)
        .clamp(0, 1000) as u16;
    let view = crate::loading::LoadingView {
        kind: crate::loading::LoadingKind::System,
        stage: "Starting AerOS",
        progress_permille: progress,
        elapsed_secs: (elapsed / 1_000_000_000) as u32,
        elapsed_ms: elapsed / 1_000_000,
    };
    let dark = if end != 0 {
        let fade_begin = end - BOOT_SPLASH_FADE_NS;
        (now.saturating_sub(fade_begin).min(BOOT_SPLASH_FADE_NS) * 255 / BOOT_SPLASH_FADE_NS) as u8
    } else {
        0
    };
    Some((view, dark))
}

/// The boot splash: the setup card's frosted glass over the wallpaper, a
/// rounded tile with the logo, a tip, and a pill progress bar.
fn draw_boot_splash(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    _mono_font: RasterFont,
    view: &crate::loading::LoadingView,
    screen: Rect,
    dark: u8,
) {
    flow::draw_boot_screen(
        painter,
        layout,
        ui_font,
        screen,
        view.elapsed_ms,
        Some(view.progress_permille),
        "",
        255,
    );
    draw_screen_fade(painter, screen, dark);
}

/// The "Starting Linux" pill for this frame and how far it is in (255 =
/// fully shown): it drops in when a Linux app is opened before the guest's
/// agent runs and leaves (bar filled) once it does.
fn loading_overlay(state: &DesktopState, now: u64) -> Option<(crate::loading::LoadingView, u8)> {
    use core::sync::atomic::Ordering::Relaxed;
    if state.screen != Screen::Desktop || !state.seamless.enabled {
        LOADING_SINCE_NS.store(0, Relaxed);
        LOADING_DONE_NS.store(0, Relaxed);
        return None;
    }
    let mut since = LOADING_SINCE_NS.load(Relaxed);
    // Once the guest's agent runs, an app's window is a moment away: no
    // loading indicator for that.
    let up = crate::svm::linux_agent_ready()
        || crate::svm::linux_windows().is_some_and(|windows| windows.count > 0);
    if up {
        LINUX_SEEN_UP.store(true, Relaxed);
    }
    if up || LINUX_SEEN_UP.load(Relaxed) {
        // Only fade out if a loading screen was actually showing.
        if since == 0 {
            return None;
        }
        let mut done = LOADING_DONE_NS.load(Relaxed);
        if done == 0 {
            done = now;
            LOADING_DONE_NS.store(now, Relaxed);
        }
        let t = now.saturating_sub(done);
        if t >= LOADING_FADE_NS {
            LOADING_SINCE_NS.store(0, Relaxed);
            LOADING_DONE_NS.store(0, Relaxed);
            return None;
        }
        let view = crate::loading::LoadingView {
            kind: crate::loading::LoadingKind::Linux,
            stage: "Ready",
            progress_permille: 1000,
            elapsed_secs: 0,
            elapsed_ms: now.saturating_sub(since) / 1_000_000,
        };
        let alpha = 255 - (t * 255 / LOADING_FADE_NS) as u32;
        return Some((view, alpha as u8));
    }
    LOADING_DONE_NS.store(0, Relaxed);
    if since == 0 {
        since = now;
        LOADING_SINCE_NS.store(now, Relaxed);
    }
    let view = crate::loading::linux_view(since, now)?;
    let fade_in = (now.saturating_sub(since) * 255 / LOADING_FADE_NS).min(255) as u8;
    Some((view, fade_in))
}

/// Whether the loading screen is on screen (or fading), so the desktop keeps
/// repainting it for its animation.
fn loading_animating(state: &DesktopState) -> bool {
    !OPENING_APP.lock().as_str().is_empty()
        || state.seamless.enabled
            && (LOADING_SINCE_NS.load(core::sync::atomic::Ordering::Relaxed) != 0
                || !LINUX_SEEN_UP.load(core::sync::atomic::Ordering::Relaxed))
}

/// "Opening Firefox..." until the app's window is there.
fn draw_opening(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    top: i32,
    now: u64,
) {
    let Some((name, elapsed, alpha)) = opening_app(now) else {
        return;
    };
    let mut label = shell::Text::<48>::new();
    let _ = if elapsed >= LAUNCH_WAIT_NS {
        write!(label, "{} didn't open", name.as_str())
    } else {
        write!(label, "Opening {}...", name.as_str())
    };
    // A light that runs along the bar: nobody knows how long an app takes.
    let at = (elapsed / 1_000_000 % 1_400) as i32;
    draw_loading_pill(
        painter,
        layout,
        ui_font,
        label.as_str(),
        (at - 400, at),
        top,
        alpha,
    );
}

/// Where the pill of copying, moving or deleting files is: under the
/// "Opening ..." pill if that is there.
fn file_work_top(state: &DesktopState, now: u64) -> i32 {
    let taken = opening_app(now).is_some() || loading_overlay(state, now).is_some();
    pill_top(state, now) + if taken { 44 } else { 0 }
}

/// "Copying 120 items" with how far it is; a click on it stops the work.
fn draw_file_work(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let Some((label, permille, alpha)) = jobs::view(now) else {
        return;
    };
    let top = file_work_top(state, now);
    let run = (now / 1_000_000 % 1_400) as i32;
    let filled = permille.map_or((run - 400, run), |permille| {
        (
            0,
            motion::tween(motion::tween_key(32, 0), permille, motion::QUICK, now),
        )
    });
    let height = layout.scale.logical(13);
    let width = layout.scale.logical(192 - 56);
    let mut room = [0u8; 96];
    let label = fit_label(ui_font, label.as_str(), height, width, &mut room);
    draw_loading_pill(painter, layout, ui_font, label, filled, top, alpha);
    let slide = (255 - i32::from(alpha)) * 64 / 255;
    centered_text(
        painter,
        layout,
        ui_font,
        Rect::new(DESIGN_WIDTH / 2 + 72, top - slide + 5, 18, 18),
        "x",
        12,
        Color::rgb(210, 210, 214),
    );
}

/// Linux is still booting when an app of its was opened.
fn draw_loading(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    view: &crate::loading::LoadingView,
    top: i32,
    alpha: u8,
) {
    let label = if view.is_slow() {
        "Linux is taking a while..."
    } else {
        "Starting Linux..."
    };
    let filled = (0, i32::from(view.progress_permille).max(20));
    draw_loading_pill(painter, layout, ui_font, label, filled, top, alpha);
}

/// Where a pill at the top goes: below the music island, if that is out.
fn pill_top(state: &DesktopState, now: u64) -> i32 {
    if !state.music_visible(now) {
        return 14;
    }
    let (island, _) = state.music_hub_geometry(now);
    (island.bottom() + 6).max(14)
}

/// The pill with `label` over a bar filled from one thousandth to another.
#[allow(clippy::too_many_arguments)]
fn draw_loading_pill(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    label: &str,
    filled: (i32, i32),
    top: i32,
    alpha: u8,
) {
    // A small pill that drops in from the top while Linux boots; the desktop
    // stays usable underneath and the app opens by itself when Linux is up.
    let slide = (255 - alpha as i32) * 64 / 255;
    let pill = Rect::new(DESIGN_WIDTH / 2 - 96, top - slide, 192, 38);
    let mut style = FrostStyle::CLEAR;
    style.blur_radius = 14;
    style.tint = Rgba::new(0, 0, 0, 96);
    style.border = Rgba::new(255, 255, 255, 40);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 34);
    style.noise_alpha = 3;
    let _ = frost(
        painter,
        layout,
        pill,
        CornerRadii::all(19),
        style,
        0x11b0_0001,
    );
    centered_text(
        painter,
        layout,
        ui_font,
        Rect::new(pill.x, pill.y + 6, pill.width, 18),
        label,
        13,
        Color::rgb(255, 255, 255),
    );
    let track = Rect::new(pill.x + 26, pill.y + 28, pill.width - 52, 3);
    let radii = layout.radii(CornerRadii::all(1));
    painter.fill_rounded_rect(layout.rect(track), radii, Rgba::new(255, 255, 255, 56));
    let (from, to) = (filled.0.clamp(0, 1000), filled.1.clamp(0, 1000));
    let (from, to) = (track.width * from / 1000, track.width * to / 1000);
    if to > from {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(track.x + from, track.y, to - from, track.height)),
            radii,
            Rgba::new(255, 255, 255, 220),
        );
    }
}

impl DesktopState {
    /// Sends each Linux window on its way when it opened, was minimized or
    /// brought back, or changed size at once. True when one starts moving.
    fn seam_glides(&mut self, layout: Layout, windows: &crate::svm::GuestWindows) -> bool {
        let now = crate::time::monotonic_nanoseconds();
        let mut started = false;
        for index in 0..SEAM_SLOTS {
            let slot = self.seamless.slots[index];
            let seam = &self.seamless;
            let Some(window) = windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == slot.id && slot.id != 0)
            else {
                continue;
            };
            let hidden = seam.is_minimized(slot.id);
            let steady = [seam.drag, seam.resize, seam.held, seam.pip].contains(&slot.id);
            let to = if slot.glide.asked && slot.glide.moving(now) && !hidden {
                slot.glide.to
            } else if !hidden {
                seam_geometry(layout, slot, window).chrome
            } else if slot.glide.hidden {
                slot.glide.to
            } else {
                layout.rect(panels::dock_place(window.app))
            };
            started |= self.seamless.slots[index]
                .glide
                .aim(to, hidden, steady, now);
        }
        if started {
            self.motion_until_ns = self.motion_until_ns.max(now + SEAM_GLIDE_NS + 20_000_000);
        }
        started
    }

    /// Brings a Linux window back and to the front, with the keyboard.
    fn show_linux_window(&mut self, id: u32) {
        self.set_overlay(Overlay::None);
        self.seamless.enabled = true;
        self.seamless.restore_window(id);
        self.linux_to_front(id);
        crate::svm::linux_command(2, [id, 0, 0, 0], b"");
    }

    /// Takes over the guest's window list. A new window that got the keyboard
    /// goes to the front, others stay below the AerOS window that is there;
    /// when the one with the keyboard closes, the next below gets it.
    fn seam_sync(&mut self, layout: Layout, windows: &crate::svm::GuestWindows) -> bool {
        let before = self.seamless.focus;
        let changed = self.seamless.sync(layout, windows);
        let after = self.seamless.focus;
        if after != 0 && after != before {
            self.step_behind();
        } else if self.app != DesktopApp::None {
            self.lift(self.app);
        } else if before != 0 && after == 0 {
            self.promote_behind();
        }
        changed
    }
}

/// A Linux window between two places: its frame and picture, stretched.
fn draw_gliding(
    painter: &mut Painter<'_>,
    layout: Layout,
    slot: SeamSlot,
    window: &crate::svm::GuestWindow,
    now: u64,
) {
    let place = slot.glide.place(now);
    let shrunk =
        (place.width * 1_000 / slot.glide.to.width.max(slot.glide.from.width).max(1)).min(1_000);
    let scaled = |units: i32| layout.scale.logical(units) * shrunk / 1_000;
    let plain = Rgba::opaque(217, 217, 217);
    painter.fill_rounded_rect(place, CornerRadii::all(scaled(20)), plain);
    let Some(surface) = crate::svm::linux_surface(window.id) else {
        return;
    };
    let content = place.expand(-if slot.max { 0 } else { scaled(6) });
    // SAFETY: `linux_surface` checked the buffer lies in the pool.
    unsafe {
        painter.blit_stretched(
            content,
            surface.pixels,
            surface.width.min(window.width as usize),
            surface.height.min(window.height as usize),
            surface.stride,
        );
    }
    if !slot.max {
        painter.cover_corners(content, CornerRadii::all(scaled(14)), plain);
    }
}

fn draw_seam_window(
    painter: &mut Painter<'_>,
    layout: Layout,
    state: &DesktopState,
    windows: &crate::svm::GuestWindows,
    id: u32,
) {
    let now = crate::time::monotonic_nanoseconds();
    let seam = &state.seamless;
    let framebuffer = crate::svm::linux_framebuffer();
    {
        let (Some(slot), Some(window)) = (
            seam.slot(id),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == id),
        ) else {
            return;
        };
        if seam.pip == id {
            return;
        }
        if seam.dragged && (seam.drag == id || seam.held == id) {
            let pointer = crate::mouse::state();
            snap::draw_landing(painter, layout, Point::new(pointer.x, pointer.y));
        }
        if slot.glide.moving(now) {
            draw_gliding(painter, layout, slot, window, now);
            return;
        }
        if seam.is_minimized(id) {
            return;
        }
        let geometry = seam_geometry(layout, slot, window);
        if slot.max {
            painter.fill_rounded_rect(
                geometry.chrome,
                layout.radii(CornerRadii::all(0)),
                Rgba::opaque(0, 0, 0),
            );
        } else {
            let radii = layout.radii(CornerRadii::all(20));
            painter.fill_rounded_rect(geometry.chrome, radii, Rgba::opaque(217, 217, 217));
            painter.stroke_rounded_rect(geometry.chrome, radii, 1, Rgba::new(0, 0, 0, 46));
            painter.fill_rounded_rect(
                geometry.content,
                layout.radii(CornerRadii::all(0)),
                Rgba::opaque(0, 0, 0),
            );
        }
        if let Some(surface) = crate::svm::linux_surface(id) {
            let width = surface.width.min(window.width as usize);
            let height = surface.height.min(window.height as usize);
            let dest = if slot.max {
                geometry.content
            } else {
                Rect::new(
                    geometry.content.x,
                    geometry.content.y,
                    width as i32,
                    height as i32,
                )
            };
            // SAFETY: `linux_surface` checked the buffer lies in the pool.
            unsafe { painter.blit_scaled(dest, surface.pixels, width, height, surface.stride) };
        } else if let Some((pixels, screen_width, screen_height, stride)) = framebuffer {
            let crop_x = window.x.clamp(0, screen_width as i32);
            let crop_y = window.y.clamp(0, screen_height as i32);
            let crop_w = (window.width as i32)
                .min(screen_width as i32 - crop_x)
                .max(0);
            let crop_h = (window.height as i32)
                .min(screen_height as i32 - crop_y)
                .max(0);
            if crop_w > 0 && crop_h > 0 {
                // A maximized (fullscreen) app is stretched over its whole
                // frame, like the surface path above, not drawn at 1:1.
                let dest = if slot.max {
                    geometry.content
                } else {
                    Rect::new(geometry.content.x, geometry.content.y, crop_w, crop_h)
                };
                // SAFETY: the crop is clamped to the guest screen, whose
                // pixels the hypervisor guarantees for FB_PITCH * FB_HEIGHT.
                unsafe {
                    painter.blit_scaled(
                        dest,
                        pixels.add(crop_y as usize * stride + crop_x as usize),
                        crop_w as usize,
                        crop_h as usize,
                        stride,
                    );
                }
            }
        }
        if !slot.max {
            // The app's own picture gets corners that follow the frame's.
            cover_seam_corners(painter, layout, geometry.content);
        }
    }
    if seam.hover == id
        && seam.controls_shown(id, now)
        && let (Some(slot), Some(window)) = (
            seam.slot(seam.hover),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == seam.hover),
        )
    {
        draw_seam_controls(
            painter,
            layout,
            seam_geometry(layout, slot, window).buttons,
            {
                let pointer = crate::mouse::state();
                Point::new(pointer.x, pointer.y)
            },
        );
    }
}

/// Where the picture-in-picture window sits (logical): bottom right, above
/// the dock, 200 wide at the window's own proportions.
fn pip_rect(width: u32, height: u32) -> Rect {
    let w = 200;
    let h = (w * height as i32 / width.max(1) as i32).clamp(60, 150);
    Rect::new(DESIGN_WIDTH - w - 14, dock_rect().y - h - 16, w, h)
}

fn draw_pip(painter: &mut Painter<'_>, layout: Layout, state: &DesktopState) {
    let id = state.seamless.pip;
    if id == 0 || state.screen != Screen::Desktop {
        return;
    }
    let (Some(windows), Some(surface)) =
        (crate::svm::linux_windows(), crate::svm::linux_surface(id))
    else {
        return;
    };
    let Some(window) = windows.windows[..windows.count]
        .iter()
        .find(|window| window.id == id)
    else {
        return;
    };
    let width = surface.width.min(window.width as usize);
    let height = surface.height.min(window.height as usize);
    let frame = pip_rect(width as u32, height as u32);
    let outer = layout.rect(frame.expand(4));
    painter.fill_rounded_rect(
        outer.expand(layout.scale.logical(3)),
        layout.radii(CornerRadii::all(16)),
        Rgba::new(0, 0, 0, 70),
    );
    painter.fill_rounded_rect(
        outer,
        layout.radii(CornerRadii::all(14)),
        Rgba::opaque(217, 217, 217),
    );
    let inner = layout.rect(frame);
    painter.fill_rounded_rect(inner, CornerRadii::all(0), Rgba::opaque(0, 0, 0));
    // SAFETY: `linux_surface` checked the buffer lies in the pool.
    unsafe { painter.blit_scaled(inner, surface.pixels, width, height, surface.stride) };
}

/// The three window buttons: plain white circles, the one under the pointer
/// showing its symbol.
fn draw_seam_controls(
    painter: &mut Painter<'_>,
    layout: Layout,
    buttons: [Rect; 3],
    pointer: Point,
) {
    let ink = Rgba::new(40, 40, 44, 255);
    for (index, button) in buttons.into_iter().enumerate() {
        painter.fill_rounded_rect(
            button,
            layout.radii(CornerRadii::all(6)),
            Rgba::new(255, 255, 255, 240),
        );
        painter.stroke_rounded_rect(
            button,
            layout.radii(CornerRadii::all(6)),
            1,
            Rgba::new(0, 0, 0, 40),
        );
        if !button.contains(pointer) {
            continue;
        }
        let inset = button.width / 4;
        let mark = Rect::new(
            button.x + inset,
            button.y + inset,
            button.width - 2 * inset,
            button.height - 2 * inset,
        );
        let thick = (button.width / 10).max(1);
        match index {
            0 => painter.fill_rounded_rect(
                Rect::new(
                    mark.x,
                    mark.y + (mark.height - thick) / 2,
                    mark.width,
                    thick,
                ),
                CornerRadii::all(0),
                ink,
            ),
            1 => painter.stroke_rounded_rect(mark, CornerRadii::all(0), thick.min(255) as u8, ink),
            _ => {
                let span = mark.width;
                for step in 0..span {
                    for (x, y) in [
                        (mark.x + step, mark.y + step),
                        (mark.right() - 1 - step, mark.y + step),
                    ] {
                        painter.fill_rounded_rect(
                            Rect::new(x, y, thick, thick),
                            CornerRadii::all(0),
                            ink,
                        );
                    }
                }
            }
        }
    }
}

struct SeamOutcome {
    /// The press belonged to a guest window: don't also treat it as a click
    /// on whatever AerOS element is underneath.
    consumed: bool,
    /// The pointer is over guest window content (the host cursor steps aside).
    over: bool,
    /// The pointer is over any part of a guest window, frame included.
    on_window: bool,
    redraw: bool,
}

/// Pointer handling for seamless mode: focus, raise, drag by the frame,
/// close, and forwarding to the guest while over a window's content.
fn seamless_pointer(
    frame: &FrameBuffer,
    state: &mut DesktopState,
    pointer: &crate::mouse::MouseState,
    press_edge: bool,
    guest: &mut GuestPointer,
) -> SeamOutcome {
    let mut outcome = SeamOutcome {
        consumed: false,
        over: false,
        on_window: false,
        redraw: false,
    };
    let active = state.screen == Screen::Desktop
        && state.overlay == Overlay::None
        && !state.card_open()
        && !aeros_layer_open(state)
        && crate::svm::linux_ready();
    let windows = if active {
        crate::svm::linux_windows()
    } else {
        None
    };
    let Some(windows) = windows else {
        release_guest_buttons(guest);
        return outcome;
    };
    let layout = Layout::new(frame);
    let point = Point::new(pointer.x, pointer.y);
    if state.seamless.drag != 0 {
        let id = state.seamless.drag;
        if pointer.left {
            if !state.pull_from_half(layout, id, point) {
                outcome.consumed = true;
                return outcome;
            }
            let origin = layout.to_logical(Point::new(
                point.x - state.seamless.grab.0,
                point.y - state.seamless.grab.1,
            ));
            if let Some(slot) = state.seamless.slots.iter_mut().find(|slot| slot.id == id) {
                state.seamless.dragged |= (slot.x, slot.y) != (origin.x, origin.y.max(0));
                slot.x = origin.x;
                slot.y = origin.y.max(0);
            }
            outcome.consumed = true;
            outcome.redraw = true;
            return outcome;
        }
        state.seamless.drag = 0;
        if state.seamless.dragged
            && let Some(fit) = snap::edge_at(layout, point)
        {
            state.fit_linux_window(layout, id, fit);
            outcome.redraw = true;
        }
    }
    if state.seamless.resize != 0 {
        let id = state.seamless.resize;
        if let Some(window) = windows.windows[..windows.count]
            .iter()
            .find(|window| window.id == id)
        {
            let (start_x, start_y, start_w, start_h) = state.seamless.resize_from;
            // Physical pixels on the host are 1:1 with guest pixels here.
            let max_w = (windows.screen_width as i32 - window.x).max(120);
            let max_h = (windows.screen_height as i32 - window.y).max(80);
            let axes = state.seamless.resize_axes;
            let grow_x = if axes & 1 != 0 { point.x - start_x } else { 0 };
            let grow_y = if axes & 2 != 0 { point.y - start_y } else { 0 };
            let width = (start_w as i32 + grow_x).clamp(120, max_w) as u32;
            let height = (start_h as i32 + grow_y).clamp(80, max_h) as u32;
            let (sent_w, sent_h, sent_at) = state.seamless.resize_sent;
            let now = tsc();
            let released = !pointer.left;
            // Throttled while dragging (one command slot), exact on release.
            if (width, height) != (sent_w, sent_h)
                && (released || now.saturating_sub(sent_at) > 150_000_000)
            {
                crate::svm::linux_command(5, [id, width, height, 0], b"");
                state.seamless.resize_sent = (width, height, now);
            }
        }
        if !pointer.left {
            state.seamless.resize = 0;
        }
        outcome.consumed = true;
        outcome.redraw = true;
        return outcome;
    }
    if press_edge && state.seamless.pip != 0 {
        let id = state.seamless.pip;
        if let Some(window) = windows.windows[..windows.count]
            .iter()
            .find(|window| window.id == id)
        {
            let area = layout.rect(pip_rect(window.width, window.height).expand(4));
            if area.contains(point) {
                state.seamless.pip = 0;
                state.linux_to_front(id);
                outcome.consumed = true;
                outcome.redraw = true;
                return outcome;
            }
        }
    }
    if state.seamless.held != 0 {
        let id = state.seamless.held;
        let window = windows.windows[..windows.count]
            .iter()
            .find(|window| window.id == id)
            .copied();
        match window {
            Some(window) if pointer.left => {
                let seam = &mut state.seamless;
                let (start_x, start_y) = seam.held_guest;
                let chrome = Point::new(
                    seam.held_chrome.0 + (window.x - start_x),
                    seam.held_chrome.1 + (window.y - start_y),
                );
                let origin = layout.to_logical(chrome);
                if let Some(slot) = seam
                    .slots
                    .iter_mut()
                    .find(|slot| slot.id == id && !slot.max)
                    && chrome != Point::new(seam.held_chrome.0, seam.held_chrome.1)
                    && (slot.half.is_some() || (slot.x, slot.y) != (origin.x, origin.y.max(0)))
                {
                    slot.half = None;
                    seam.dragged = true;
                    slot.x = origin.x;
                    slot.y = origin.y.max(0);
                    outcome.redraw = true;
                }
                let (screen_w, screen_h) =
                    (windows.screen_width as i32, windows.screen_height as i32);
                // From where the window was when the button went down: an app
                // that moves its own window must not feed back on itself.
                let content = seam.held_content;
                let target = seam_guest_point(
                    point,
                    content,
                    seam.held_stretched,
                    seam.held_guest,
                    (window.width, window.height),
                    (screen_w, screen_h),
                );
                let buttons = guest.click.buttons(
                    pointer_buttons(pointer),
                    guest.buttons,
                    window.in_front(),
                    crate::time::monotonic_nanoseconds(),
                );
                send_guest_pointer(
                    guest,
                    target,
                    buttons,
                    (screen_w, screen_h),
                    (point.x, point.y),
                );
                outcome.consumed = true;
                outcome.over = true;
                return outcome;
            }
            Some(window) => {
                let (start_x, start_y) = state.seamless.held_guest;
                if (window.x, window.y) != (start_x, start_y)
                    && let (Ok(x), Ok(y)) = (u32::try_from(start_x), u32::try_from(start_y))
                {
                    crate::svm::linux_command(4, [id, x, y, 0], b"");
                }
                state.seamless.held = 0;
                if state.seamless.dragged
                    && let Some(fit) = snap::edge_at(layout, point)
                {
                    state.fit_linux_window(layout, id, fit);
                    outcome.redraw = true;
                }
            }
            None => state.seamless.held = 0,
        }
    }
    // An AerOS window that is higher takes the pointer over its own area.
    let above = state.height_at(layout, point);
    let hit = seam_hit(layout, &state.seamless, &windows, point, above);
    outcome.on_window = hit.is_some();
    let now = crate::time::monotonic_nanoseconds();
    let zone = match hit {
        Some(
            SeamHit::Content(id)
            | SeamHit::Minimize(id)
            | SeamHit::Maximize(id)
            | SeamHit::Close(id),
        ) => state
            .seamless
            .slot(id)
            .zip(
                windows.windows[..windows.count]
                    .iter()
                    .find(|window| window.id == id),
            )
            .filter(|(slot, window)| {
                seam_geometry(layout, *slot, window)
                    .controls
                    .contains(point)
            })
            .map_or(0, |_| id),
        _ => 0,
    };
    if zone != state.seamless.hover {
        let was_shown = state.seamless.controls_shown(state.seamless.hover, now);
        state.seamless.hover = zone;
        state.seamless.hover_since = now;
        outcome.redraw |= was_shown;
    } else if state.seamless.controls_shown(zone, now) {
        // The symbol follows the pointer from circle to circle.
        outcome.redraw = true;
    }
    if press_edge {
        match hit {
            Some(SeamHit::Grip(id, axes)) => {
                state.seamless.resize_axes = axes;
                state.linux_to_front(id);
                crate::svm::linux_command(2, [id, 0, 0, 0], b"");
                if let Some(window) = windows.windows[..windows.count]
                    .iter()
                    .find(|window| window.id == id)
                {
                    // Sized by hand it is no half any more; it stays there.
                    if let Some(slot) = state.seamless.slots.iter_mut().find(|slot| slot.id == id)
                        && let Some(side) = slot.half.take()
                    {
                        let frame = snap::half_rect(layout, side);
                        let origin = layout.to_logical(Point::new(frame.x, frame.y));
                        (slot.x, slot.y) = (origin.x, origin.y);
                    }
                    state.seamless.resize = id;
                    state.seamless.resize_from = (point.x, point.y, window.width, window.height);
                    state.seamless.resize_sent = (window.width, window.height, tsc());
                }
                outcome.consumed = true;
                outcome.redraw = true;
            }
            Some(SeamHit::Close(id)) => {
                crate::svm::linux_command(1, [id, 0, 0, 0], b"");
                outcome.consumed = true;
            }
            Some(SeamHit::Minimize(id)) => {
                state.seamless.minimize(id);
                state.promote_behind();
                outcome.consumed = true;
                outcome.redraw = true;
            }
            Some(SeamHit::Maximize(id)) => {
                let full = state.seamless.slot(id).is_some_and(|slot| slot.max);
                let fit = if full {
                    snap::Fit::Free
                } else {
                    snap::Fit::Full
                };
                state.fit_linux_window(layout, id, fit);
                outcome.consumed = true;
                outcome.redraw = true;
            }
            Some(SeamHit::Title(id)) => {
                state.linux_to_front(id);
                crate::svm::linux_command(2, [id, 0, 0, 0], b"");
                if let (Some(slot), Some(window)) = (
                    state.seamless.slot(id),
                    windows.windows[..windows.count]
                        .iter()
                        .find(|window| window.id == id),
                ) {
                    let geometry = seam_geometry(layout, slot, window);
                    state.seamless.drag = id;
                    state.seamless.dragged = false;
                    state.seamless.grab =
                        (point.x - geometry.chrome.x, point.y - geometry.chrome.y);
                }
                outcome.consumed = true;
                outcome.redraw = true;
            }
            Some(SeamHit::Content(id)) => {
                state.linux_to_front(id);
                if let (Some(slot), Some(window)) = (
                    state.seamless.slot(id),
                    windows.windows[..windows.count]
                        .iter()
                        .find(|window| window.id == id),
                ) {
                    if !window.in_front() {
                        crate::svm::linux_command(2, [id, 0, 0, 0], b"");
                    }
                    let geometry = seam_geometry(layout, slot, window);
                    let seam = &mut state.seamless;
                    seam.held = id;
                    seam.dragged = false;
                    seam.held_guest = (window.x, window.y);
                    seam.held_chrome = (geometry.chrome.x, geometry.chrome.y);
                    seam.held_content = geometry.content;
                    seam.held_stretched = slot.max;
                }
                outcome.consumed = true;
                outcome.redraw = true;
            }
            None => {
                // Linux doesn't see this click, which would close its menu.
                if windows.popup_count > 0 {
                    crate::svm::linux_feed_scancode(0x01);
                    crate::svm::linux_feed_scancode(0x81);
                }
                if state.seamless.focus != 0 {
                    state.seamless.focus = 0;
                    outcome.redraw = true;
                }
            }
        }
    }
    if let Some(SeamHit::Content(id)) = hit
        && let (Some(slot), Some(window)) = (
            state.seamless.slot(id),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == id),
        )
    {
        let geometry = seam_geometry(layout, slot, window);
        let (screen_w, screen_h) = (windows.screen_width as i32, windows.screen_height as i32);
        let target = seam_guest_point(
            point,
            geometry.content,
            slot.max,
            (window.x, window.y),
            (window.width, window.height),
            (screen_w, screen_h),
        );
        let pressed = pointer_buttons(pointer);
        if pressed & !1 != 0 && guest.buttons == 0 && id != state.seamless.focus {
            state.linux_to_front(id);
            outcome.redraw = true;
        }
        let buttons = guest
            .click
            .buttons(pressed, guest.buttons, window.in_front(), now);
        send_guest_pointer(
            guest,
            target,
            buttons,
            (screen_w, screen_h),
            (point.x, point.y),
        );
        outcome.over = true;
    } else {
        release_guest_buttons(guest);
    }
    outcome
}

fn tsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Cheap change detector for the guest framebuffer: a sparse sample of its
/// pixels, so an idle console costs almost nothing to check. In seamless mode
/// only the pixels inside the guest windows are sampled - changes anywhere
/// else on the (large) guest screen are invisible on the host anyway and must
/// not trigger repaints.
/// The window table generation and each window's surface frame as of the
/// last time the seamless windows were painted.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct SeamFrames {
    generation: u32,
    frames: [(u32, u32); crate::svm::GUEST_MAX_WINDOWS],
}

fn seamless_frames() -> SeamFrames {
    let mut seen = SeamFrames::default();
    if let Some(windows) = crate::svm::linux_windows() {
        seen.generation = windows.generation;
        let shown = windows.windows[..windows.count]
            .iter()
            .chain(windows.popups());
        for (slot, window) in seen.frames.iter_mut().zip(shown) {
            let frame = crate::svm::linux_surface(window.id).map_or(0, |surface| surface.frame);
            *slot = (window.id, frame);
        }
    }
    seen
}

/// Draws something small on the composed frame and shows only `area`.
/// False when the whole desktop has to be drawn instead.
fn draw_over_desktop(
    frame: &mut FrameBuffer,
    area: Rect,
    draw: impl FnOnce(&mut Painter<'_>),
) -> bool {
    let screen = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
    let Some(area) = area.intersect(screen) else {
        return false;
    };
    let info = frame.info();
    let required = info.stride.saturating_mul(info.height);
    if required > screen_capacity() {
        return false;
    }
    #[cfg(feature = "linux-drivers")]
    let on_gpu = GPU_FRAME.load(Ordering::Acquire) && !crate::framebuffer::software_dimming();
    #[cfg(not(feature = "linux-drivers"))]
    let on_gpu = false;
    if !on_gpu && SHADOW_STALE.load(Ordering::Acquire) {
        return false;
    }
    let staging_info = FrameBufferInfo {
        address: desktop_buffer().as_mut_ptr(),
        size: required.saturating_mul(core::mem::size_of::<u32>()),
        width: info.width,
        height: info.height,
        stride: info.stride,
        format: info.format,
    };
    // SAFETY: the desktop's own back buffer, `required` pixels of it.
    let mut staging = unsafe { FrameBuffer::new(staging_info) };
    staging.track();
    let mut painter = Painter::new(&mut staging);
    painter.set_clip(area);
    draw(&mut painter);
    #[cfg(feature = "linux-drivers")]
    if on_gpu {
        return gpu_present(&staging);
    }
    frame.present_diff_region(
        &staging,
        &mut shadow_slice()[..required],
        area.x as usize,
        area.y as usize,
        area.width as usize,
        area.height as usize,
    )
}

impl DesktopState {
    /// Nothing of AerOS is drawn over the windows, and nothing moves.
    fn nothing_over(&self, now: u64) -> bool {
        !(self.idle.dark()
            || self.screen != Screen::Desktop
            || self.app_closing != DesktopApp::None
                && now.saturating_sub(self.app_close_at_ns) < WINDOW_MORPH_NS
            || self.overlay != Overlay::None
            || !self.overlay_motion.settled(now)
            || self.power_visible(now)
            || self.power_action != shellui::PowerAction::None
            || self.top_layers_active(now)
            || now < self.motion_until_ns
            || self.osk_open
            || self.music_visible(now) && self.island_resting(now).is_none()
            || now < self.shield_until_ns
            || self.dock_label(now).is_some())
    }
}

/// What `seamless_fast_present` copies of a window: where to, from which
/// picture and place in it, and the frame's inside if that is rounded.
type SeamPart = (Rect, crate::svm::GuestSurface, usize, usize, Option<Rect>);

/// Gives an app's own picture corners that follow its window's.
fn cover_seam_corners(painter: &mut Painter<'_>, layout: Layout, content: Rect) {
    painter.cover_corners(
        content,
        layout.radii(CornerRadii::all(14)),
        Rgba::opaque(217, 217, 217),
    );
}

/// When only the pixels inside seamless windows changed and no part of the
/// shell is drawn over them, copies just those windows into the composed
/// frame and presents just their rectangles: a guest app animating then
/// costs a copy of itself, not a repaint of the desktop. False means
/// nothing was presented (unchanged, or a full repaint is needed).
fn seamless_fast_present(
    frame: &mut FrameBuffer,
    fonts: &FontCatalog,
    state: &DesktopState,
    now: u64,
    seen: &mut SeamFrames,
) -> bool {
    let seam = &state.seamless;
    if !seam.enabled
        || state.app != DesktopApp::None
        || !state.nothing_over(now)
        || seam.drag != 0
        || seam.resize != 0
    {
        return false;
    }
    let current = seamless_frames();
    if current.generation != seen.generation || current == *seen {
        return false;
    }
    let Some(windows) = crate::svm::linux_windows() else {
        return false;
    };
    let layout = Layout::new(frame);
    let screen = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
    let fullscreen = seam.fullscreen();
    let covering = seam.covering();
    let hint = if seam.focus == 0 && fullscreen == 0 {
        layout.rect(Rect::new(0, 0, DESIGN_WIDTH, 20))
    } else {
        Rect::new(0, 0, 0, 0)
    };
    let dock_region = {
        let full = layout.rect(DOCK_REGION);
        full.intersect(screen).unwrap_or(full)
    };
    let corner = |button, side| {
        if seam.covers_corner(side) {
            Rect::new(0, 0, 0, 0)
        } else {
            layout.rect(button)
        }
    };
    let dock_kept = fullscreen == 0
        && LINUX_DOCK_KEY.load(Ordering::Acquire) == dock_key_of(layout, dock_region, state);
    let shell = if fullscreen != 0 {
        [Rect::new(0, 0, 0, 0); 4]
    } else if covering != 0 {
        // Maximized: only the dock shows, below the app.
        let area = seam_max_rect(layout, false);
        [
            Rect::new(
                0,
                area.bottom(),
                screen.width,
                screen.height - area.bottom(),
            ),
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 0, 0),
            hint,
        ]
    } else {
        [
            if dock_kept {
                Rect::new(0, 0, 0, 0)
            } else {
                dock_region
            },
            corner(menu::FEATHER, snap::Side::Left),
            corner(menu::GEAR, snap::Side::Right),
            hint,
        ]
    };
    if seam.controls_shown(seam.hover, now) {
        return false;
    }
    let mut dirty: [Option<SeamPart>; crate::svm::GUEST_MAX_WINDOWS] =
        [None; crate::svm::GUEST_MAX_WINDOWS];
    for (index, &(id, frame_count)) in current.frames.iter().enumerate() {
        if id == 0
            || seen
                .frames
                .iter()
                .any(|&(seen_id, seen_frame)| seen_id == id && seen_frame == frame_count)
            || windows.popups().iter().any(|popup| popup.id == id)
        {
            continue;
        }
        let (Some(slot), Some(window), Some(surface)) = (
            seam.slot(id),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == id),
            crate::svm::linux_surface(id),
        ) else {
            return false;
        };
        if seam.is_minimized(id) {
            continue;
        }
        if seam.pip == id {
            return false;
        }
        let geometry = seam_geometry(layout, slot, window);
        if slot.max {
            if covering != id
                || shell
                    .iter()
                    .any(|area| area.intersect(geometry.content).is_some())
                || state.covered_by_aeros(layout, slot.height, geometry.content)
            {
                return false;
            }
            // Scaled to fill the screen: redrawn whole, through the same blit.
            let scaled = crate::svm::GuestSurface {
                width: surface.width.min(window.width as usize),
                height: surface.height.min(window.height as usize),
                ..surface
            };
            dirty[index] = Some((geometry.content, scaled, usize::MAX, 0, None));
            continue;
        }
        let width = surface.width.min(window.width as usize) as i32;
        let height = surface.height.min(window.height as usize) as i32;
        let whole = Rect::new(geometry.content.x, geometry.content.y, width, height);
        let Some(content) = whole.intersect(screen) else {
            continue;
        };
        let (sx, sy) = (
            (content.x - whole.x) as usize,
            (content.y - whole.y) as usize,
        );
        if shell.iter().any(|area| area.intersect(content).is_some())
            || state.covered_by_aeros(layout, slot.height, content)
        {
            return false;
        }
        // Anything stacked above it covers part of it.
        let position = seam.order.iter().position(|&other| other == id);
        let Some(position) = position else {
            return false;
        };
        for &above in seam.order[position + 1..]
            .iter()
            .filter(|other| **other != 0 && !seam.is_minimized(**other))
        {
            if let (Some(above_slot), Some(above_window)) = (
                seam.slot(above),
                windows.windows[..windows.count]
                    .iter()
                    .find(|window| window.id == above),
            ) && seam_geometry(layout, above_slot, above_window)
                .chrome
                .intersect(content)
                .is_some()
            {
                return false;
            }
        }
        dirty[index] = Some((content, surface, sx, sy, Some(geometry.content)));
    }
    // Menus are on top of everything: again after what changed below them.
    let mut menus: [Option<(Rect, crate::svm::GuestSurface)>; crate::svm::GUEST_MAX_POPUPS] =
        [None; crate::svm::GUEST_MAX_POPUPS];
    for (menu, place) in menus.iter_mut().zip(seam_popups(layout, seam, &windows)) {
        if let Some((id, _, at)) = place
            && let Some(surface) = crate::svm::linux_surface(id)
        {
            *menu = Some((at, surface));
        }
    }
    let info = frame.info();
    let required = info.stride.saturating_mul(info.height);
    if required > screen_capacity() {
        return false;
    }
    let staging_info = FrameBufferInfo {
        address: desktop_buffer().as_mut_ptr(),
        size: required.saturating_mul(core::mem::size_of::<u32>()),
        width: info.width,
        height: info.height,
        stride: info.stride,
        format: info.format,
    };
    // SAFETY: the desktop's own back buffer, `required` pixels of it.
    let mut staging = unsafe { FrameBuffer::new(staging_info) };
    staging.track();
    let shadow = &mut shadow_slice()[..required];
    #[cfg(feature = "linux-drivers")]
    wait_vblank_moving();
    #[cfg(feature = "linux-drivers")]
    let on_gpu = GPU_FRAME.load(Ordering::Acquire) && !crate::framebuffer::software_dimming();
    #[cfg(not(feature = "linux-drivers"))]
    let on_gpu = false;
    if !on_gpu && SHADOW_STALE.load(Ordering::Acquire) {
        return false;
    }
    for &(content, surface, sx, sy, rounded) in dirty.iter().flatten() {
        let full = Rect::new(content.x, content.y, content.width, content.height);
        // In bands, moving the pointer between them: a whole maximized
        // window is a long copy.
        const BAND: i32 = 160;
        let mut top = full.y;
        while top < full.bottom() {
            let band = Rect::new(full.x, top, full.width, BAND.min(full.bottom() - top));
            top += BAND;
            pump_cursor();
            let mut painter = Painter::new(&mut staging);
            painter.set_clip(band);
            // SAFETY: the offset and size stay inside the checked surface.
            unsafe {
                if sx == usize::MAX {
                    painter.blit_scaled(
                        full,
                        surface.pixels,
                        surface.width,
                        surface.height,
                        surface.stride,
                    );
                } else {
                    painter.blit_scaled(
                        full,
                        surface.pixels.add(sy * surface.stride + sx),
                        content.width as usize,
                        content.height as usize,
                        surface.stride,
                    );
                }
            }
            if let Some(whole) = rounded {
                cover_seam_corners(&mut painter, layout, whole);
            }
        }
        if !on_gpu
            && !frame.present_diff_region(
                &staging,
                shadow,
                content.x as usize,
                content.y as usize,
                content.width as usize,
                content.height as usize,
            )
        {
            return false;
        }
    }
    if dock_kept {
        // SAFETY: only the desktop loop draws, and this is it.
        let cache = unsafe { &*DOCK_CACHE.0.get() };
        let mut painter = Painter::new(&mut staging);
        for part in dirty
            .iter()
            .flatten()
            .filter_map(|&(content, ..)| content.intersect(dock_region))
        {
            painter.write_region_keyed_in(dock_region, cache, DOCK_SKIP, part);
            let _ = LINUX_DOCK_STALE_NS.compare_exchange(
                0,
                now.max(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
    for &(at, surface) in menus.iter().flatten() {
        let mut painter = Painter::new(&mut staging);
        // SAFETY: `linux_surface` checked the buffer lies in the pool.
        unsafe {
            painter.blit_scaled(
                at,
                surface.pixels,
                surface.width,
                surface.height,
                surface.stride,
            );
        }
    }
    if let (Some(island), Some(font)) = (state.island_resting(now), fonts.ui()) {
        // Over the parts that are new, so its shadow is laid once.
        let island = layout.rect(island);
        let new = dirty.iter().flatten().map(|&(content, ..)| content);
        for part in new
            .chain(menus.iter().flatten().map(|&(at, _)| at))
            .filter_map(|part| part.intersect(island))
        {
            let mut painter = Painter::new(&mut staging);
            painter.set_clip(part);
            draw_music_hub(&mut painter, layout, font, state, now);
            if !on_gpu {
                let _ = frame.present_diff_region(
                    &staging,
                    shadow,
                    part.x as usize,
                    part.y as usize,
                    part.width as usize,
                    part.height as usize,
                );
            }
        }
    }
    if !on_gpu {
        // The dock's part and the menus came after the windows' own copies.
        let late = dirty
            .iter()
            .flatten()
            .filter_map(|&(content, ..)| content.intersect(dock_region))
            .chain(menus.iter().flatten().map(|&(at, _)| at));
        for part in late.filter_map(|part| part.intersect(screen)) {
            let _ = frame.present_diff_region(
                &staging,
                shadow,
                part.x as usize,
                part.y as usize,
                part.width as usize,
                part.height as usize,
            );
        }
    }
    if game_mode() {
        draw_crosshair(&mut staging);
        let mark = crosshair_rect(info.width as i32, info.height as i32).expand(2);
        if !on_gpu {
            let _ = frame.present_diff_region(
                &staging,
                shadow,
                mark.x.max(0) as usize,
                mark.y.max(0) as usize,
                mark.width as usize,
                mark.height as usize,
            );
        }
    }
    #[cfg(feature = "linux-drivers")]
    if on_gpu && !gpu_present(&staging) {
        return false;
    }
    *seen = current;
    static FAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let count = FAST.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        crate::serial::format(format_args!(
            "AEROS_SEAMLESS_FAST presents={count}
"
        ));
    }
    true
}

fn linux_screen_signature(seamless: bool) -> u64 {
    let Some((pixels, width, height, stride)) = crate::svm::linux_framebuffer() else {
        return 0;
    };
    let windows = crate::svm::linux_windows();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut frames = 0u64;
    let mut sample = |x0: usize, y0: usize, x1: usize, y1: usize| {
        let mut y = y0;
        while y < y1.min(height) {
            let mut x = x0;
            while x < x1.min(width) {
                let pixel = unsafe { core::ptr::read_volatile(pixels.add(y * stride + x)) };
                hash = (hash ^ pixel as u64).wrapping_mul(0x0000_0100_0000_01b3);
                x += 3;
            }
            y += 2;
        }
    };
    match (&windows, seamless) {
        (Some(windows), true) => {
            for window in &windows.windows[..windows.count] {
                if let Some(surface) = crate::svm::linux_surface(window.id) {
                    frames = (frames ^ ((window.id as u64) << 32 | surface.frame as u64))
                        .wrapping_mul(0x0000_0100_0000_01b3);
                    continue;
                }
                let x0 = window.x.max(0) as usize;
                let y0 = window.y.max(0) as usize;
                sample(
                    x0,
                    y0,
                    x0.saturating_add(window.width as usize),
                    y0.saturating_add(window.height as usize),
                );
            }
        }
        _ => sample(0, 0, width, height),
    }
    for popup in windows.iter().flat_map(|windows| windows.popups()) {
        let frame = crate::svm::linux_surface(popup.id).map_or(0, |surface| surface.frame);
        frames =
            (frames ^ ((popup.id as u64) << 32 | frame as u64)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    if let Some(windows) = windows {
        hash = (hash ^ windows.generation as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^ frames.rotate_left(17)
}

fn present_desktop(frame: &mut FrameBuffer, fonts: &FontCatalog, state: &DesktopState) -> bool {
    if state.idle.dark() && idle::is_black() {
        return true;
    }
    let start = lag::now();
    let drawn = present_desktop_mode(frame, fonts, state, false);
    lag::since(lag::REDRAW, start);
    drawn
}

/// Waits for the display's vblank with the pointer kept moving around it.
#[cfg(feature = "linux-drivers")]
fn wait_vblank_moving() {
    pump_cursor();
    let start = lag::now();
    crate::linux::wait_vblank(|| {
        pump_cursor();
        crate::scheduler::lend_kernel(VBLANK_LOOK_NS);
    });
    lag::since(lag::VBLANK, start);
    prof_add(PROF_VBLANK, start);
    pump_cursor();
}

fn present_desktop_mode(
    frame: &mut FrameBuffer,
    fonts: &FontCatalog,
    state: &DesktopState,
    full: bool,
) -> bool {
    let info = frame.info();
    let required = info.stride.saturating_mul(info.height);
    if required > screen_capacity() {
        return draw_desktop(frame, fonts, state);
    }
    #[cfg(feature = "linux-drivers")]
    adopt_gpu_frame(frame);
    let address = desktop_buffer().as_mut_ptr();
    let staging_info = FrameBufferInfo {
        address,
        size: required.saturating_mul(core::mem::size_of::<u32>()),
        width: info.width,
        height: info.height,
        stride: info.stride,
        format: info.format,
    };
    // SAFETY: the desktop's own back buffer, `required` pixels of it.
    let mut staging = unsafe { FrameBuffer::new(staging_info) };
    staging.track();
    pump_cursor();
    let drawn = draw_desktop(&mut staging, fonts, state);
    draw_crosshair(&mut staging);
    if !drawn {
        return false;
    }
    #[cfg(feature = "linux-drivers")]
    {
        wait_vblank_moving();
        if full {
            crate::framebuffer::damage::touch_all();
        }
        let start = crate::time::monotonic_nanoseconds();
        if gpu_present(&staging) {
            prof_add(PROF_PRESENT, start);
            return true;
        }
    }
    let start = crate::time::monotonic_nanoseconds();
    let shadow = &mut shadow_slice()[..required];
    let mut areas = [(0, 0, 0, 0); PRESENT_AREAS];
    let count = crate::framebuffer::damage::take(info.width, info.height, &mut areas);
    let shown = if full || SHADOW_STALE.swap(false, Ordering::AcqRel) {
        frame.present_full(&staging, shadow)
    } else if frame.brightness_changed() {
        frame.present_diff(&staging, shadow)
    } else {
        areas.iter().take(count).all(|&(x, y, width, height)| {
            frame.present_diff_region(&staging, shadow, x, y, width, height)
        })
    };
    prof_add(PROF_PRESENT, start);
    shown
}

/// The element under the pointer (`hover_target`) and the one before it,
/// which is still fading out.
static HOVER_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static HOVER_PREV: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// What interactive element of the open app the pointer (logical) is over:
/// kind << 16 | index, 0 for nothing. Only a change of this asks for a
/// frame, so hover feedback never redraws on plain pointer motion.
fn hover_target(state: &DesktopState, point: Point) -> u32 {
    let id = |kind: u32, index: usize| (kind << 16) | (index as u32 + 1);
    if !matches!(state.screen, Screen::Desktop | Screen::Lock | Screen::Login) {
        return [flow::BACK, flow::NEXT]
            .iter()
            .position(|button| button.contains(point))
            .map_or(0, |index| id(8, index));
    }
    if state.screen == Screen::Desktop && state.power_open {
        return (0..shellui::POWER_PILLS.len())
            .find(|&index| shellui::pill_rect(index).contains(point))
            .map_or(0, |index| id(7, index));
    }
    if state.screen == Screen::Desktop && state.overlay == Overlay::Quick {
        if panels::power_menu_open() || panels::quick_bounds(2).contains(point) {
            if let Some(row) = (0..panels::POWER_ITEMS.len())
                .find(|&row| panels::power_menu_row(row).contains(point))
            {
                return id(6, 20 + row);
            }
            if panels::power_menu_zone().contains(point) {
                return id(6, 19);
            }
        }
        return (0..7)
            .find(|&index| panels::quick_bounds(index).contains(point))
            .map_or(0, |index| id(6, index));
    }
    if state.screen == Screen::Desktop && state.menu_open {
        return menu::menu_hover(point).map_or(0, |index| id(9, index));
    }
    if state.screen == Screen::Desktop && state.ctx_open {
        return panels::context_hover(state, point).map_or(0, |index| id(10, index));
    }
    if state.screen == Screen::Desktop && state.overlay == Overlay::Apps {
        let mut shown = [0; LAUNCHER_PAGE];
        let count = launcher_shown(state, &mut shown);
        return (0..count)
            .find(|&slot| launcher_tile(slot).contains(point))
            .map_or(0, |slot| id(LAUNCHER_HOVER, shown[slot]));
    }
    if state.screen != Screen::Desktop || state.overlay != Overlay::None {
        return 0;
    }
    match state.app {
        DesktopApp::Settings => {
            let base = window_base_rect(DesktopApp::Settings);
            (0..settings_ui::PAGES.len())
                .find(|&index| settings_ui::sidebar_row(base, index).contains(point))
                .map(|index| id(1, index))
                .or_else(|| state.settings_home_hover(point).map(|index| id(11, index)))
                .unwrap_or(0)
        }
        DesktopApp::Files => {
            let outer = window_base_rect(DesktopApp::Files);
            let parts = files_layout(outer);
            if let Some(index) = state.files_item_at(point) {
                return id(2, index);
            }
            if let Some(index) = parts
                .buttons
                .iter()
                .position(|button| button.contains(point))
            {
                return id(3, index);
            }
            files_sidebar_rows(outer)
                .iter()
                .position(|(bounds, _)| bounds.contains(point))
                .map_or(0, |index| id(4, index))
        }
        DesktopApp::Store if crate::store::get().detail.is_none() => {
            let base = window_base_rect(DesktopApp::Store);
            let store = crate::store::get();
            if store.command_open {
                return 0;
            }
            if let Some(slot) = (0..4).find(|&slot| store_tab_rect(base, slot).contains(point)) {
                return id(5, 100 + slot);
            }
            if store_installed_rect(base).contains(point) {
                return id(5, 104);
            }
            if store_command_button(base).contains(point) {
                return id(5, 105);
            }
            (0..crate::store::GRID_COLUMNS * crate::store::GRID_ROWS)
                .find(|&slot| {
                    let (column, row) = (
                        slot % crate::store::GRID_COLUMNS,
                        slot / crate::store::GRID_COLUMNS,
                    );
                    store
                        .shown_index((store.scroll + row) * crate::store::GRID_COLUMNS + column)
                        .is_some()
                        && store_cell_rect(base, column, row).contains(point)
                })
                .map_or(0, |slot| id(5, slot))
        }
        _ => 0,
    }
}

/// Records the hovered element; true when it changed.
fn track_hover(state: &DesktopState, point: Point) -> bool {
    let id = hover_target(state, point);
    let old = HOVER_ID.swap(id, Ordering::Relaxed);
    if old != id {
        HOVER_PREV.store(old, Ordering::Relaxed);
        return true;
    }
    false
}

/// How lit element `kind`/`index` is by hover, 0..=1000 (springs in and out).
fn hover_amount(kind: u32, index: usize) -> i32 {
    let id = (kind << 16) | (index as u32 + 1);
    let (current, previous) = (
        HOVER_ID.load(Ordering::Relaxed),
        HOVER_PREV.load(Ordering::Relaxed),
    );
    if id != current && id != previous {
        return 0;
    }
    motion::tween(
        motion::tween_key(20, id),
        if id == current { 1_000 } else { 0 },
        motion::QUICK,
        crate::time::monotonic_nanoseconds(),
    )
    .clamp(0, 1_000)
}

/// The element the pointer went down on (same ids as `HOVER_ID`), 0 when up.
static PRESSED_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Records the left button going down or up; true when that changes a press.
fn track_press(down: bool) -> bool {
    let id = if down {
        HOVER_ID.load(Ordering::Relaxed)
    } else {
        0
    };
    PRESSED_ID.swap(id, Ordering::Relaxed) != id
}

/// How far element `kind`/`index` is pushed in, 0..=1000: in fast while the
/// button is held, back out on a soft spring (a little past 0 on release).
fn press_amount(kind: u32, index: usize) -> i32 {
    let id = (kind << 16) | (index as u32 + 1);
    let pressed = PRESSED_ID.load(Ordering::Relaxed) == id;
    if !pressed
        && HOVER_ID.load(Ordering::Relaxed) != id
        && HOVER_PREV.load(Ordering::Relaxed) != id
    {
        return 0;
    }
    motion::tween(
        motion::tween_key(21, id),
        if pressed { 1_000 } else { 0 },
        if pressed {
            motion::PRESS_IN
        } else {
            motion::PRESS_OUT
        },
        crate::time::monotonic_nanoseconds(),
    )
    .clamp(-150, 1_000)
}

/// `bounds` pulled in by a press (up to 2 px a side) and eased back out.
fn pressed_rect(bounds: Rect, kind: u32, index: usize) -> Rect {
    let inset = press_amount(kind, index) * 2 / 1_000;
    Rect::new(
        bounds.x + inset,
        bounds.y + inset,
        bounds.width - inset * 2,
        bounds.height - inset * 2,
    )
}

/// A soft white wash over `bounds` (logical) as it is hovered; pressing
/// pushes it in and deepens it.
fn hover_glow(
    painter: &mut Painter<'_>,
    layout: Layout,
    kind: u32,
    index: usize,
    bounds: Rect,
    radius: i32,
    alpha: i32,
) {
    let amount = hover_amount(kind, index);
    let press = press_amount(kind, index).max(0);
    if amount > 0 || press > 0 {
        let alpha = alpha * amount.max(press) / 1_000 + alpha * press / 2_000;
        painter.fill_rounded_rect(
            layout.rect(pressed_rect(bounds, kind, index)),
            layout.radii(CornerRadii::all(radius)),
            Rgba::new(255, 255, 255, alpha.min(255) as u8),
        );
    }
}

/// Where the hover light sits (physical px): it trails the pointer on a
/// quick spring so it drifts and settles instead of snapping.
static LIGHT_AT: AtomicU64 = AtomicU64::new(u64::MAX);

fn trailing_pointer() -> (i32, i32) {
    let pointer = crate::mouse::state();
    let packed = LIGHT_AT.load(Ordering::Relaxed);
    let (mut x, mut y) = if packed == u64::MAX {
        (pointer.x, pointer.y)
    } else {
        ((packed >> 32) as u32 as i32, packed as u32 as i32)
    };
    let (dx, dy) = (pointer.x - x, pointer.y - y);
    x += if dx.abs() <= 1 { dx } else { dx * 2 / 5 };
    y += if dy.abs() <= 1 { dy } else { dy * 2 / 5 };
    if x != pointer.x || y != pointer.y {
        motion::hold(crate::time::monotonic_nanoseconds() + 60_000_000);
    }
    LIGHT_AT.store((x as u32 as u64) << 32 | y as u32 as u64, Ordering::Relaxed);
    (x, y)
}

/// The hover light for glass: the next glass drawn is lit from the pointer
/// (light poured in, the rim catching it, a slight swell under it).
fn light_glass_for(kind: u32, index: usize) {
    let amount = hover_amount(kind, index);
    if amount <= 0 {
        crate::aerui::set_glass_pointer(None);
        return;
    }
    let (x, y) = trailing_pointer();
    crate::aerui::set_glass_pointer(Some((x, y, amount)));
}

/// The same light on a solid control: the colour under the pointer gets
/// brighter and richer, and the rim nearest the pointer catches the light.
fn pointer_light(
    painter: &mut Painter<'_>,
    layout: Layout,
    kind: u32,
    index: usize,
    bounds: Rect,
    radius: i32,
) {
    let amount = hover_amount(kind, index);
    if amount <= 0 {
        return;
    }
    let area = layout.rect(bounds);
    if area.width <= 0 || area.height <= 0 {
        return;
    }
    let corner = layout
        .rect(Rect::new(0, 0, radius, radius))
        .width
        .min((area.width - 1) / 2)
        .min((area.height - 1) / 2)
        .max(0);
    let rim = layout.rect(Rect::new(0, 0, 3, 3)).width.max(2);
    let (px, py) = trailing_pointer();
    let light = i64::from(layout.rect(Rect::new(0, 0, 70, 70)).width);
    let reach = light * light * 2;
    let rim_reach = reach * 2;
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let inner_x = x.clamp(area.x + corner, area.right() - 1 - corner);
            let inner_y = y.clamp(area.y + corner, area.bottom() - 1 - corner);
            let (ex, ey) = (x - inner_x, y - inner_y);
            let bend = (ex * ex + ey * ey) as u32;
            if bend > (corner * corner) as u32 {
                continue;
            }
            let edge = if ex != 0 || ey != 0 {
                corner - bend.isqrt() as i32
            } else {
                (x - area.x)
                    .min(area.right() - 1 - x)
                    .min(y - area.y)
                    .min(area.bottom() - 1 - y)
            };
            let (dx, dy) = (i64::from(x - px), i64::from(y - py));
            let distance = dx * dx + dy * dy;
            let falloff = |range: i64| {
                let near = (1_024 - distance * 1_024 / range.max(1)).max(0);
                near * near / 1_024 * i64::from(amount) / 1_000
            };
            let glow = falloff(reach);
            let mut lit = 0;
            if edge < rim {
                lit = 190 * falloff(rim_reach) * i64::from(rim - edge) / i64::from(rim) / 1_024;
            }
            if glow == 0 && lit == 0 {
                continue;
            }
            let Some(base) = painter.color_at(Point::new(x, y)) else {
                continue;
            };
            let mut rgb = [
                i64::from(base.red),
                i64::from(base.green),
                i64::from(base.blue),
            ];
            let luma = (rgb[0] * 54 + rgb[1] * 183 + rgb[2] * 19) / 256;
            for value in rgb.iter_mut() {
                *value = luma + (*value - luma) * (1_024 + 287 * glow / 1_024) / 1_024;
                *value = *value * (1_024 + 389 * glow / 1_024) / 1_024;
                *value = (*value).clamp(0, 255);
                *value += (255 - *value) * lit.min(255) / 256;
            }
            painter.blend_pixel(
                x,
                y,
                Color::rgb(rgb[0] as u8, rgb[1] as u8, rgb[2] as u8),
                255,
            );
        }
    }
}

/// Between two layers of a frame: programs waiting for the kernel get in. No
/// lock may be held here, or one of them could wait for it for good.
fn breathe() {
    const BREATH_NS: u64 = 500_000;
    const QUIET_NS: u64 = 100_000;
    let start = crate::time::monotonic_nanoseconds();
    crate::scheduler::share_kernel(BREATH_NS, QUIET_NS);
    prof_add(PROF_BREATHE, start);
}

fn draw_desktop(frame: &mut FrameBuffer, fonts: &FontCatalog, state: &DesktopState) -> bool {
    let now = crate::time::monotonic_nanoseconds();
    if state.idle.dark() {
        idle::draw_black(frame);
        return true;
    }
    if state.screen == Screen::Desktop && state.bg_open {
        draw_wallpaper(frame);
        if let Some(ui_font) = fonts.ui() {
            let layout = Layout::new(frame);
            let mut painter = Painter::new(frame);
            wallpaper::draw_backgrounds(&mut painter, layout, ui_font, state);
        }
        return wallpaper_valid();
    }
    let acting = state.power_action != shellui::PowerAction::None;
    let covered = acting
        && now.saturating_sub(state.power_action_at_ns) >= 560_000_000
        && state.power_action != shellui::PowerAction::Sleep;
    let asleep = acting
        && state.power_action == shellui::PowerAction::Sleep
        && now.saturating_sub(state.power_action_at_ns) >= 560_000_000;
    let mut ok = true;
    if !covered && !asleep {
        ok = draw_desktop_base(frame, fonts, state);
        breathe();
    }
    let Some(ui_font) = fonts.ui() else {
        return ok;
    };
    let layout = Layout::new(frame);
    let screen_bounds = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
    let mut painter = Painter::new(frame);
    if state.screen == Screen::Desktop && state.power_visible(now) && !acting {
        ok &= shellui::draw_power_menu(&mut painter, layout, ui_font, screen_bounds, state, now);
    }
    if state.screen == Screen::Desktop && !acting {
        search::draw_dock_preview(&mut painter, layout, state, now);
        search::draw_search(&mut painter, layout, ui_font, state, now);
        panels::draw_toast(&mut painter, layout, ui_font, state, now);
        panels::draw_notify_stack(&mut painter, layout, ui_font, state, now);
        panels::draw_context(&mut painter, layout, ui_font, state, now);
        menu::draw_menu(&mut painter, layout, ui_font, state, now);
        menu::draw_parcel(&mut painter, layout, ui_font, state, now);
        switcher::draw_switcher(
            &mut painter,
            layout,
            ui_font,
            fonts.mono().unwrap_or(ui_font),
            state,
            now,
        );
        aero::draw_aero(&mut painter, layout, ui_font, state, now);
        tasks::draw_tasks(&mut painter, layout, ui_font, state);
        secret::draw_secret(&mut painter, layout, ui_font, state, now);
        permission::draw_permission(&mut painter, layout, ui_font, state, now);
        snip::draw_snip(&mut painter, layout, ui_font, screen_bounds, state);
    }
    if acting {
        shellui::draw_power_action(&mut painter, layout, ui_font, screen_bounds, state, now);
    }
    ok
}

fn draw_desktop_base(frame: &mut FrameBuffer, fonts: &FontCatalog, state: &DesktopState) -> bool {
    let now = crate::time::monotonic_nanoseconds();
    let moving = now < state.motion_until_ns;
    button::set_paint_step(if moving { 4 } else { 2 });
    MOTION_CHEAP.store(moving, Ordering::Relaxed);
    let layout = Layout::new(frame);
    let scrolling = state.screen != Screen::Desktop
        && state.previous_screen == Screen::Lock
        && state.screen == Screen::Login
        && now.saturating_sub(state.screen_transition_at_ns) < LOCK_LOGIN_SCROLL_NS;
    let opening = state.screen == Screen::Desktop
        && state.app != DesktopApp::None
        && now.saturating_sub(state.window_open_at_ns) < WINDOW_MORPH_NS;
    let window_closing = state.screen == Screen::Desktop
        && state.app_closing != DesktopApp::None
        && state.app != state.app_closing
        && now.saturating_sub(state.app_close_at_ns) < WINDOW_MORPH_NS;
    let sliding_overlay = if state.screen != Screen::Desktop {
        None
    } else if matches!(state.overlay, Overlay::Apps | Overlay::Quick)
        && !state.overlay_motion.settled(now)
    {
        Some(state.overlay)
    } else if matches!(state.overlay_closing, Overlay::Apps | Overlay::Quick)
        && state.overlay != state.overlay_closing
        && !state.overlay_motion.settled(now)
    {
        Some(state.overlay_closing)
    } else {
        None
    };
    if let Some((view, dark)) = boot_splash(now)
        && let (Some(ui_font), Some(mono_font)) = (fonts.ui(), fonts.mono())
    {
        // The splash is black all over: no wallpaper under it.
        let wallpaper = wallpaper_valid();
        let screen_bounds = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
        let mut painter = Painter::new(frame);
        draw_boot_splash(
            &mut painter,
            layout,
            ui_font,
            mono_font,
            &view,
            screen_bounds,
            dark,
        );
        return wallpaper;
    }
    let wallpaper = wallpaper_valid();
    let Some(ui_font) = fonts.ui() else {
        return false;
    };
    let Some(mono_font) = fonts.mono() else {
        return false;
    };
    let screen_bounds = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
    let fade_alpha = screen_fade_alpha(state.screen_transition_at_ns, now);
    // A settled app-switcher frame (many frosted buttons) never changes until
    // the focus moves or the minute ticks, so the whole frame is replayed.
    let panel_static = state.screen == Screen::Desktop
        && state.overlay == Overlay::Apps
        && !state.power_visible(now)
        && !state.top_layers_active(now)
        && !moving
        && sliding_overlay.is_none()
        && !opening
        && !window_closing
        && !state.clip_open
        && !state.osk_open
        && !state.music_visible(now)
        && now >= state.volume_hud_until_ns + VOLUME_SLIDE_NS
        && now >= state.shield_until_ns
        && fade_alpha == 0
        && !loading_animating(state)
        && loading_overlay(state, now).is_none()
        && state.overlay_motion.settled(now);
    let screen_len = (frame_pixels(screen_bounds)).min(screen_capacity());
    // Windows behind it are blurred and hold still while it is open: the
    // picture is then good for this opening only.
    let behind = if state.app == DesktopApp::None && !state.seamless.enabled {
        0
    } else {
        state.overlay_open_at_ns.rotate_left(9) | 1 << 8
    };
    let panel_key = dock_cache_key(layout, screen_bounds)
        ^ ((if state.focus_visible {
            state.app_focus as u64 + 1
        } else {
            0
        }) << 8)
        ^ ((state.focus_visible as u64) << 20)
        ^ (((launcher_slot_of(state.app_focus) / LAUNCHER_PAGE) as u64) << 52)
        ^ ((crate::store::get().count as u64) << 24)
        ^ (text_hash(state.launcher_query.as_str()) ^ state.launcher_typing as u64).rotate_left(40)
        ^ 0x9a7e_0000
        ^ behind;
    let panel_cache = panel_buffer();
    if panel_static
        && screen_len == frame_pixels(screen_bounds)
        && frame.info().stride == frame.width()
        && PANEL_CACHE_KEY.load(Ordering::Acquire) == panel_key
    {
        let mut painter = Painter::new(frame);
        // Only the tiles the last frame painted over come from the picture:
        // a full copy for every step of a growing icon held the pointer back.
        if painter.show_base(&panel_cache[..screen_len], panel_key | 1) {
            pump_cursor();
            draw_launcher_lift(&mut painter, layout, ui_font, state, now);
            return wallpaper;
        }
    }
    let t_wall = crate::time::monotonic_nanoseconds();
    draw_wallpaper(frame);
    prof_add(PROF_WALLPAPER, t_wall);
    breathe();
    let mut painter = Painter::new(frame);
    if state.screen != Screen::Desktop {
        let session = if scrolling {
            let elapsed = now.saturating_sub(state.screen_transition_at_ns);
            let progress_milli = ((elapsed * 1000) / LOCK_LOGIN_SCROLL_NS) as u32;
            let eased = ease_out_milli(progress_milli) as i32;
            let scroll = LOGIN_CARD.height * eased / 1000;
            let lock_ok = draw_lock(
                &mut painter,
                shift_layout_y(layout, -scroll),
                ui_font,
                state,
                now,
                true,
            );
            let login_ok = draw_signin(
                &mut painter,
                shift_layout_y(layout, LOGIN_CARD.height - scroll),
                ui_font,
                state,
                now,
                true,
            );
            lock_ok && login_ok
        } else {
            match state.screen {
                Screen::Lock => draw_lock(&mut painter, layout, ui_font, state, now, false),
                Screen::Login if state.lockout.seconds_left(now) > 0 => {
                    shellui::draw_lockout(
                        &mut painter,
                        layout,
                        ui_font,
                        screen_bounds,
                        state.lockout.seconds_left(now),
                        now,
                        state.login_error_until_ns.saturating_sub(LOGIN_ERROR_NS),
                    );
                    true
                }
                Screen::Login => {
                    let raised = if state.osk_open {
                        shift_layout_y(layout, -70)
                    } else {
                        layout
                    };
                    let ok = draw_signin(&mut painter, raised, ui_font, state, now, false);
                    if state.reset_open {
                        flow::draw_reset(&mut painter, raised, ui_font, state);
                    }
                    ok
                }
                _ => draw_setup(&mut painter, layout, ui_font, state),
            }
        };
        if !scrolling {
            draw_screen_fade(&mut painter, screen_bounds, fade_alpha);
        }
        draw_music_hub(&mut painter, layout, ui_font, state, now);
        panels::draw_hud(&mut painter, layout, state, now);
        if state.osk_open {
            draw_osk(&mut painter, layout, ui_font, state);
        }
        return wallpaper && session;
    }
    if state.seamless.covering() == 0 {
        icons::draw(&mut painter, layout, ui_font, state);
    }
    let t_window = crate::time::monotonic_nanoseconds();
    // Without the list there is the loading overlay (see `loading_overlay`).
    let linux = crate::svm::linux_windows();
    let stack = state.stack();
    for (index, (_, window)) in stack.iter().enumerate() {
        let app = match *window {
            StackedWindow::AerOs(app) => app,
            StackedWindow::Linux(id) => {
                if let Some(windows) = &linux {
                    draw_seam_window(&mut painter, layout, state, windows, id);
                }
                continue;
            }
        };
        // Nothing of it shows below a maximized window.
        let place = layout.rect(window_base_rect(app));
        let area = seam_max_rect(layout, false);
        if stack.iter().skip(index + 1).any(|(_, window)| {
            matches!(*window, StackedWindow::Linux(id)
                if linux.is_some()
                    && !state.seamless.is_minimized(id)
                    && state.seamless.slot(id).is_some_and(|slot| slot.max && !slot.glide.moving(now)))
        }) && place.intersect(area) == Some(place)
        {
            continue;
        }
        let mut back = state.clone();
        back.app = app;
        back.window_open_at_ns = 0;
        back.app_closing = DesktopApp::None;
        let _ = draw_window(&mut painter, layout, ui_font, mono_font, &back, now, false);
    }
    if state.app != DesktopApp::None {
        let _ = draw_window(&mut painter, layout, ui_font, mono_font, state, now, false);
    } else if window_closing {
        let mut closing_state = state.clone();
        closing_state.app = state.app_closing;
        let _ = draw_window(
            &mut painter,
            layout,
            ui_font,
            mono_font,
            &closing_state,
            now,
            true,
        );
    }
    prof_add(PROF_WINDOW, t_window);
    breathe();
    let t_panels = crate::time::monotonic_nanoseconds();
    // Background and content share one shifted layout (glass + icons move
    // as one rigid unit — see overlay_slide_layout), so nothing appears to
    // detach from the panel while it's moving.
    let apps_active = state.overlay == Overlay::Apps || sliding_overlay == Some(Overlay::Apps);
    if apps_active {
        let opening = state.overlay == Overlay::Apps;
        let at_ns = if opening {
            state.overlay_open_at_ns
        } else {
            state.overlay_close_at_ns
        };
        // The launcher appears in place (like Launchpad): no slide out of the
        // dock, the tiles simply drop into their places.
        let panel_layout = layout;
        let sliding = false;
        let _ = draw_app_switcher(
            &mut painter,
            panel_layout,
            ui_font,
            state,
            now,
            opening,
            at_ns,
            sliding,
        );
        if sliding {
            painter.reset_clip();
        }
    }
    if state.overlay == Overlay::Quick || sliding_overlay == Some(Overlay::Quick) {
        // Grows out of the gear and springs into place, like Control Center.
        let reveal = state.overlay_motion.value(now).clamp(0, 1_200);
        if reveal > 30 {
            let panel_layout = grow_from(layout, QUICK_ANCHOR, reveal);
            let _ = panels::draw_quick(&mut painter, panel_layout, ui_font, state, now);
        }
    }
    if state.clip_open {
        panels::draw_clipboard_panel(&mut painter, layout, ui_font, state, now);
    }
    prof_add(PROF_PANELS, t_panels);
    let t_dock = crate::time::monotonic_nanoseconds();
    let outer_dock = true;
    // What lies under the dock's glass is the wallpaper (and a settled
    // window's edge): the capsules can be replayed even while icons animate.
    let dock_base_stable = outer_dock
        && state.overlay == Overlay::None
        && sliding_overlay.is_none()
        && !matches!(
            state.app,
            DesktopApp::Browser | DesktopApp::Store | DesktopApp::Linux
        )
        && !window_closing
        && !opening
        && !state.seamless.enabled
        && !state.clip_open;
    let dock_cacheable = dock_base_stable && dock_is_settled(state, now);
    let dock_region = {
        let full = layout.rect(DOCK_REGION);
        full.intersect(screen_bounds).unwrap_or(full)
    };
    // Over Linux windows the glass shows what moves below it. What is kept
    // here is for `seamless_fast_present`, which brings it up to date soon.
    let over_linux = state.seamless.enabled
        && state.app == DesktopApp::None
        && state.overlay == Overlay::None
        && sliding_overlay.is_none()
        && !window_closing
        && !opening
        && !state.clip_open
        && dock_is_settled(state, now);
    LINUX_DOCK_KEY.store(0, Ordering::Release);
    LINUX_DOCK_STALE_NS.store(0, Ordering::Release);
    let dock_key = dock_key_of(layout, dock_region, state);
    let cache = unsafe { &mut *DOCK_CACHE.0.get() };
    let cache_len = (dock_region.width.max(0) as usize) * (dock_region.height.max(0) as usize);
    let (dock, controls) = if (state.seamless.enabled && state.seamless.fullscreen() != 0)
        || state.search_visible(now)
    {
        // Spotlight puts its results card where the dock was.
        (true, true)
    } else if dock_cacheable
        && cache_len <= cache.len()
        && DOCK_CACHE_KEY.load(Ordering::Acquire) == dock_key
        && painter.write_region_keyed(dock_region, &cache[..cache_len], DOCK_SKIP)
    {
        (true, true)
    } else {
        // The cache keeps only what the dock changed, so a live wallpaper
        // keeps moving around it instead of freezing in the dock's rectangle.
        let base = unsafe { &mut *DOCK_BASE.0.get() };
        let based = (dock_cacheable || over_linux)
            && !moving
            && cache_len <= cache.len()
            && painter.read_region(dock_region, &mut base[..cache_len]);
        let result = draw_dock(
            &mut painter,
            layout,
            ui_font,
            state,
            outer_dock,
            dock_base_stable,
            now,
        );
        if based && painter.read_region(dock_region, &mut cache[..cache_len]) {
            let glass = layout.rect(dock_rect());
            let row = dock_region.width.max(1) as usize;
            let pixels = cache[..cache_len].iter_mut().zip(&base[..cache_len]);
            for (index, (pixel, under)) in pixels.enumerate() {
                // The glass itself stays whole: text moving below it must not
                // show through where both happened to have one colour.
                let covered = over_linux
                    && in_capsule(
                        glass,
                        dock_region.x + (index % row) as i32,
                        dock_region.y + (index / row) as i32,
                    );
                if pixel == under && !covered {
                    *pixel = DOCK_SKIP;
                }
            }
            if over_linux {
                DOCK_CACHE_KEY.store(0, Ordering::Release);
                LINUX_DOCK_KEY.store(dock_key, Ordering::Release);
            } else {
                DOCK_CACHE_KEY.store(dock_key, Ordering::Release);
            }
        }
        result
    };
    draw_dock_label(&mut painter, layout, ui_font, state, now);
    prof_add(PROF_DOCK, t_dock);
    if state.seamless.enabled {
        draw_pip(&mut painter, layout, state);
        draw_seam_popups(&mut painter, layout, state);
    }
    if menu::corners_shown(state, sliding_overlay) {
        menu::draw_corners(&mut painter, layout, state);
    }
    draw_music_hub(&mut painter, layout, ui_font, state, now);
    panels::draw_hud(&mut painter, layout, state, now);
    if let Some(confirm) = &state.usb_confirm {
        usbwrite::draw_confirm(
            &mut painter,
            layout,
            ui_font,
            confirm,
            state.usb_confirm_focus,
        );
    }
    if let Some(clash) = &state.clash {
        clash::draw(&mut painter, layout, ui_font, clash, state.clash_focus);
    }
    // The keyboard sits over everything, dock included.
    if state.osk_open {
        draw_osk(&mut painter, layout, ui_font, state);
    }
    if let Some((view, alpha)) = loading_overlay(state, now) {
        draw_loading(
            &mut painter,
            layout,
            ui_font,
            &view,
            pill_top(state, now),
            alpha,
        );
    } else {
        draw_opening(&mut painter, layout, ui_font, pill_top(state, now), now);
        draw_file_work(&mut painter, layout, ui_font, state, now);
        drag::draw_held(&mut painter, layout, ui_font, state);
    }
    if panel_static
        && screen_len == frame_pixels(screen_bounds)
        && painter.read_region(screen_bounds, &mut panel_cache[..screen_len])
    {
        PANEL_CACHE_KEY.store(panel_key, Ordering::Release);
    }
    if state.overlay == Overlay::Apps
        && sliding_overlay.is_none()
        && !state.osk_open
        && !state.power_visible(now)
        && !loading_animating(state)
        && loading_overlay(state, now).is_none()
    {
        draw_launcher_lift(&mut painter, layout, ui_font, state, now);
    }
    draw_screen_fade(&mut painter, screen_bounds, fade_alpha);
    wallpaper && dock && controls
}

fn screen_fade_alpha(transition_at_ns: u64, now_ns: u64) -> u8 {
    if transition_at_ns == 0 {
        return 0;
    }
    let elapsed = now_ns.saturating_sub(transition_at_ns);
    if elapsed >= SCREEN_TRANSITION_NS {
        return 0;
    }
    let progress_milli = ((elapsed * 1000) / SCREEN_TRANSITION_NS) as u32;
    let eased = ease_out_milli(progress_milli);
    (SCREEN_FADE_MAX_ALPHA.saturating_sub(SCREEN_FADE_MAX_ALPHA * eased / 1000)) as u8
}

fn draw_screen_fade(painter: &mut Painter<'_>, bounds: Rect, alpha: u8) {
    if alpha == 0 {
        return;
    }
    painter.fill_rounded_rect(bounds, CornerRadii::all(0), Rgba::new(6, 10, 16, alpha));
}

fn shift_layout_y(layout: Layout, logical_dy: i32) -> Layout {
    let mut shifted = layout;
    shifted.offset.y = shifted
        .offset
        .y
        .saturating_add(layout.scale.logical(logical_dy));
    shifted
}

/// 0 = fully hidden (before opening / end of closing), 1000 = fully shown
/// (settled open / start of closing), eased either direction.
/// Where quick settings grows from: its gear in the top-right corner.
const QUICK_ANCHOR: Point = Point::new(736, 22);

/// `layout` scaled by `milli` / 1000 around `anchor` (logical), so whatever
/// is drawn with it grows out of that point: size, position and corner
/// curvature together.
fn grow_from(layout: Layout, anchor: Point, milli: i32) -> Layout {
    let scale = layout.scale.scaled_by(milli);
    let x = layout.offset.x + layout.scale.logical(anchor.x);
    let y = layout.offset.y + layout.scale.logical(anchor.y);
    Layout {
        scale,
        offset: Point::new(x - scale.logical(anchor.x), y - scale.logical(anchor.y)),
    }
}

/// Translates the whole panel (background + everything drawn on it) as one
/// rigid unit, starting from behind the dock and rising to its resting
/// position — the panel is tall enough that its starting position is
/// mostly off-canvas, which is fine, it just means most of it is clipped
/// away by the screen bounds until it slides into view.
fn app_icon_fall_offset(panel_opened_at_ns: u64, index: usize, now_ns: u64) -> i32 {
    let start = panel_opened_at_ns.saturating_add(index as u64 * APP_ICON_FALL_STAGGER_NS);
    if now_ns < start {
        return APP_ICON_FALL_PX;
    }
    let elapsed = now_ns.saturating_sub(start);
    let progress_milli = if elapsed >= APP_ICON_FALL_NS {
        return 0;
    } else {
        ((elapsed * 1000) / APP_ICON_FALL_NS) as u32
    };
    let eased = ease_out_milli(progress_milli) as i32;
    APP_ICON_FALL_PX * (1000 - eased) / 1000
}

/// Where a window grows from: its dock icon, or a slightly smaller copy of
/// itself for apps without one.
fn window_origin(app: DesktopApp, base: Rect) -> Rect {
    for index in 0..10 {
        if search::dock_app(index) == app {
            return dock_icon_rect(index);
        }
    }
    let width = base.width * 85 / 100;
    let height = base.height * 85 / 100;
    Rect::new(
        base.x + (base.width - width) / 2,
        base.y + (base.height - height) / 2,
        width,
        height,
    )
}

/// `layout` mapped so a window drawn at its full size lands on a rectangle
/// travelling between its origin and its place: opening springs out with a
/// little overshoot, closing settles back in. Contents, corners and glass
/// scale with it.
fn window_morph_layout(layout: Layout, state: &DesktopState, now_ns: u64, closing: bool) -> Layout {
    let (app, at) = if closing {
        (state.app_closing, state.app_close_at_ns)
    } else {
        (state.app, state.window_open_at_ns)
    };
    if at == 0 || now_ns.saturating_sub(at) >= WINDOW_MORPH_NS {
        return layout;
    }
    let progress = progress_of(now_ns, at, WINDOW_MORPH_NS);
    let resizing = !closing && state.window_morph_from.width > 0;
    let t = if closing {
        1000 - motion::spring_curve(progress, 1_000)
    } else if resizing {
        motion::spring_curve(progress, 880)
    } else {
        motion::spring_curve(progress, 720)
    };
    let base = window_base_rect(state.app);
    let from = if resizing {
        state.window_morph_from
    } else {
        window_origin(app, base)
    };
    let x = lerp_i32(from.x, base.x, t);
    let y = lerp_i32(from.y, base.y, t);
    let width = lerp_i32(from.width, base.width, t).max(4);
    let scale = layout.scale.scaled_by(width * 1000 / base.width.max(1));
    Layout {
        scale,
        offset: Point::new(
            layout.offset.x + layout.scale.logical(x) - scale.logical(base.x),
            layout.offset.y + layout.scale.logical(y) - scale.logical(base.y),
        ),
    }
}

/// Where the open window is on screen at `now_ns`, mid-morph included, so a
/// maximize pressed during a launch starts from where the window really is.
fn window_morph_layout_rect(state: &DesktopState, now_ns: u64) -> Rect {
    let base = window_base_rect(state.app);
    let at = state.window_open_at_ns;
    if at == 0 || now_ns.saturating_sub(at) >= WINDOW_MORPH_NS {
        return base;
    }
    let progress = progress_of(now_ns, at, WINDOW_MORPH_NS);
    let (from, t) = if state.window_morph_from.width > 0 {
        (state.window_morph_from, motion::spring_curve(progress, 880))
    } else {
        (
            window_origin(state.app, base),
            motion::spring_curve(progress, 720),
        )
    };
    Rect::new(
        lerp_i32(from.x, base.x, t),
        lerp_i32(from.y, base.y, t),
        lerp_i32(from.width, base.width, t).max(4),
        lerp_i32(from.height, base.height, t).max(4),
    )
}

fn window_open_scale(base: Rect, opened_at_ns: u64, now_ns: u64) -> Rect {
    if opened_at_ns == 0 {
        return base;
    }
    let elapsed = now_ns.saturating_sub(opened_at_ns);
    let progress_milli = if elapsed >= WINDOW_OPEN_NS {
        1000
    } else {
        ((elapsed * 1000) / WINDOW_OPEN_NS) as u32
    };
    let eased = ease_out_milli(progress_milli) as i32;
    let scale_milli = 920 + 80 * eased / 1000;
    let width = base.width * scale_milli / 1000;
    let height = base.height * scale_milli / 1000;
    let center_x = base.x + base.width / 2;
    let center_y = base.y + base.height / 2;
    Rect::new(center_x - width / 2, center_y - height / 2, width, height)
}

/// The mirror image of `window_open_scale`: shrinks from full size down to
/// the same 920/1000 floor the open animation grows up from, over the same
/// duration, so closing reads as the reverse of opening rather than an
/// unrelated effect.
fn window_close_scale(base: Rect, closed_at_ns: u64, now_ns: u64) -> Rect {
    if closed_at_ns == 0 {
        return base;
    }
    let elapsed = now_ns.saturating_sub(closed_at_ns);
    let progress_milli = if elapsed >= WINDOW_OPEN_NS {
        1000
    } else {
        ((elapsed * 1000) / WINDOW_OPEN_NS) as u32
    };
    let eased = ease_out_milli(progress_milli) as i32;
    let scale_milli = 1000 - 80 * eased / 1000;
    let width = base.width * scale_milli / 1000;
    let height = base.height * scale_milli / 1000;
    let center_x = base.x + base.width / 2;
    let center_y = base.y + base.height / 2;
    Rect::new(center_x - width / 2, center_y - height / 2, width, height)
}

fn dock_fall_offset(entrance_at_ns: u64, index: usize, now_ns: u64) -> i32 {
    let start = entrance_at_ns.saturating_add(index as u64 * DOCK_FALL_STAGGER_NS);
    let elapsed = now_ns.saturating_sub(start);
    let progress_milli = if now_ns < start {
        0
    } else if elapsed >= DOCK_FALL_NS {
        1000
    } else {
        ((elapsed * 1000) / DOCK_FALL_NS) as u32
    };
    let eased = motion::spring_curve(progress_milli, 1_000).clamp(0, 1_000);
    -(DOCK_FALL_HEIGHT_PX * (1000 - eased) / 1000)
}

fn draw_dock(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    outer: bool,
    store_base: bool,
    now_ns: u64,
) -> (bool, bool) {
    let moving = MOTION_CHEAP.load(Ordering::Relaxed);
    let region = {
        let full = layout.rect(DOCK_REGION);
        full.intersect(Rect::new(
            0,
            0,
            painter.frame_width(),
            painter.frame_height(),
        ))
        .unwrap_or(full)
    };
    let base_len = (region.width.max(0) as usize) * (region.height.max(0) as usize);
    let base_key = dock_cache_key(layout, region)
        ^ (u64::from(dock_slots_milli(now_ns)) << 44)
        ^ ((state.app as u64 + 1) << 8)
        ^ ((is_maximized(state.app) as u64) << 30)
        ^ ((state.overlay == Overlay::Apps) as u64) << 40
        ^ 0x6b0d_0000;
    // While things move the glass is drawn in the cheap mode; that result is
    // kept under its own key and replaced by a full-quality one at rest.
    let cheap_key = base_key ^ 0x4000_0000_0000;
    let base_cache = unsafe { &mut *DOCK_BASE_CACHE.0.get() };
    let mut controls = true;
    let surface = if !outer {
        controls &= frost(
            painter,
            layout,
            dock_clock(),
            CornerRadii::all(dock_clock().height / 2),
            time_style(),
            0xaed0_0002,
        )
        .captured;
        true
    } else if base_len <= base_cache.len()
        && (DOCK_BASE_KEY.load(Ordering::Acquire) == base_key
            || (moving && DOCK_BASE_KEY.load(Ordering::Acquire) == cheap_key))
        && painter.write_region_keyed(region, &base_cache[..base_len], DOCK_SKIP)
    {
        true
    } else {
        let under = unsafe { &mut *DOCK_UNDER.0.get() };
        let saved = store_base
            && base_len <= under.len()
            && painter.read_region(region, &mut under[..base_len]);
        let capsule = frost(
            painter,
            layout,
            dock_rect(),
            CornerRadii::all(dock_rect().height / 2),
            dock_style(),
            0xaed0_0001,
        )
        .captured;
        controls &= frost(
            painter,
            layout,
            dock_clock(),
            CornerRadii::all(dock_clock().height / 2),
            time_style(),
            0xaed0_0002,
        )
        .captured;
        if saved
            && capsule
            && base_len <= base_cache.len()
            && painter.read_region(region, &mut base_cache[..base_len])
        {
            for (pixel, below) in base_cache[..base_len].iter_mut().zip(&under[..base_len]) {
                if pixel == below {
                    *pixel = DOCK_SKIP;
                }
            }
            DOCK_BASE_KEY.store(if moving { cheap_key } else { base_key }, Ordering::Release);
        }
        capsule
    };
    for (index, &kind) in DOCK_KINDS.iter().enumerate() {
        if dock_off(index) {
            continue;
        }
        let press_at = state.dock_press_ns[index];
        let release_at = state.dock_release_ns[index];
        let held = press_at != 0 && now_ns < release_at;
        let mut fall_offset = dock_fall_offset(state.dock_entrance_at_ns, index, now_ns);
        let opens = match index {
            1 => DesktopApp::Terminal,
            2 => DesktopApp::Settings,
            3 => DesktopApp::Files,
            4 => DesktopApp::Browser,
            5 => DesktopApp::Notes,
            6 => DesktopApp::Store,
            7 => DesktopApp::Linux,
            8 => DesktopApp::Trash,
            _ => DesktopApp::None,
        };
        if opens != DesktopApp::None
            && state.app == opens
            && now_ns.saturating_sub(state.window_launch_at_ns) < 620_000_000
        {
            let p = progress_of(now_ns, state.window_launch_at_ns, 620_000_000) as u64;
            fall_offset -=
                (wave_milli(p * 3 / 2 + 500).abs() * (1000 - p as i32) / 1000) * 14 / 1000;
        }
        fall_offset -= state.dock_lift(index, now_ns);
        let mut icon_rect = dock_icon_rect(index);
        icon_rect.y += fall_offset;
        let lit = (state.focus_visible && state.dock_focus == index)
            || (opens != DesktopApp::None && state.app == opens)
            || (index == DOCK_TRASH && over_trash(state));
        let tile = if held {
            icon_rect.expand(-2)
        } else {
            icon_rect
        };
        draw_tile_for(painter, layout, Some(kind), tile);
        if lit {
            painter.stroke_rounded_rect(
                layout.rect(tile.expand(3)),
                layout.radii(CornerRadii::all(tile.width * 31 / 100 + 3)),
                2,
                Rgba::new(255, 255, 255, 230),
            );
        }
        draw_icon(painter, layout, kind, tile);
        if opens != DesktopApp::None && state.app_is_open(opens) {
            draw_dock_dot(painter, layout, icon_rect);
        }
    }
    let mut pinned = [0; crate::settings::DOCK_MAX];
    let count = dock_pinned(&mut pinned);
    dock_retarget(dock_icon_count(), now_ns);
    for (slot, &index) in pinned[..count].iter().enumerate() {
        let place = DOCK_BUTTONS.len() + slot;
        let mut tile = dock_pinned_rect(slot);
        tile.y -= state.dock_lift(place, now_ns);
        if state.dock_press_ns[place] != 0 && now_ns < state.dock_release_ns[place] {
            tile = tile.expand(-2);
        }
        draw_app_tile(painter, layout, tile);
        draw_store_icon(
            painter,
            layout,
            font,
            tile.expand(-(tile.width * 9 / 65)),
            launcher_name(index),
            index,
        );
        if panels::linux_windows_of(index)[0].is_some() {
            draw_dock_dot(painter, layout, tile);
        }
    }
    let time = time_text();
    let date = date_text();
    centered_text(
        painter,
        layout,
        font,
        Rect::new(dock_clock().x, dock_clock().y, 80, dock_clock().height),
        time.as_str(),
        13,
        Color::rgb(255, 255, 255),
    );
    let divider = dock_clock().x + 80;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(divider, dock_clock().y + 4, 6, 26)),
        layout.radii(CornerRadii::all(3)),
        Rgba::new(235, 247, 250, 120),
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(divider + 4, dock_clock().y + 4, 2, 26)),
        layout.radii(CornerRadii::all(1)),
        Rgba::new(32, 57, 66, 60),
    );
    centered_text(
        painter,
        layout,
        font,
        Rect::new(
            divider + 6,
            dock_clock().y,
            dock_clock().right() - divider - 6,
            dock_clock().height,
        ),
        date.as_str(),
        12,
        Color::rgb(255, 255, 255),
    );
    controls &= dock_layout_valid();
    (surface, controls)
}

/// The mark under a dock icon whose app is open.
fn draw_dock_dot(painter: &mut Painter<'_>, layout: Layout, icon: Rect) {
    let center = icon.x + icon.width / 2;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            center - 6,
            DOCK_ICON_Y + DOCK_ICON_SIZE + 1,
            12,
            4,
        )),
        layout.radii(CornerRadii::all(2)),
        Rgba::new(40, 40, 40, 235),
    );
}

/// The name of the dock icon the pointer rests on. It sits above the part of
/// the screen the dock is kept for, so it is drawn with every frame.
fn draw_dock_label(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let Some(index) = state.dock_label(now) else {
        return;
    };
    let name = dock_place_name(index);
    if name.is_empty() {
        return;
    }
    let icon = dock_place_rect(index);
    let center = icon.x + icon.width / 2;
    draw_hint_pill(
        painter,
        layout,
        font,
        Point::new(center, dock_rect().y - 13),
        name,
    );
}

fn draw_hint_pill(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    center: Point,
    label: &str,
) {
    let width = (label.len() as i32 * 7 + 20).clamp(48, 200);
    let bounds = Rect::new(center.x - width / 2, center.y - 10, width, 20);
    painter.fill_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(10)),
        Rgba::new(12, 16, 20, 205),
    );
    centered_text(
        painter,
        layout,
        font,
        bounds,
        label,
        11,
        Color::rgb(238, 242, 245),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_app_switcher(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now_ns: u64,
    opening: bool,
    panel_opened_at_ns: u64,
    cheap: bool,
) -> bool {
    // While the panel moves it is still real glass, but the colour work is
    // done per 3x3 block (about 9x cheaper): the full-quality blur of a
    // panel this size made the slide choppy.
    let screen = painter.screen();
    // The backdrop is only the wallpaper blurred: kept, so hovering or
    // typing redraws just the tiles over it.
    let cache = unsafe { &mut *WINDOW_CACHE.0.get() };
    let keep = state.app == DesktopApp::None
        && !state.seamless.enabled
        && now_ns.saturating_sub(state.app_close_at_ns) >= WINDOW_MORPH_NS
        && frame_pixels(screen) <= cache.len();
    let backdrop_key = dock_cache_key(layout, screen) ^ 0xbac4_d000;
    if keep
        && BACKDROP_KEY.load(Ordering::Acquire) == backdrop_key
        && painter.write_region(screen, &cache[..frame_pixels(screen)])
    {
        return draw_app_switcher_tiles(
            painter,
            layout,
            font,
            state,
            now_ns,
            opening,
            panel_opened_at_ns,
            true,
        );
    }
    let surface = painter
        .frosted_rounded_rect_stepped(
            screen,
            CornerRadii::all(0),
            {
                let mut style = layout.frost(FrostStyle {
                    blur_radius: 36,
                    ..dock_style()
                });
                style.tint = Rgba::new(0, 0, 0, 64);
                style.border = Rgba::transparent();
                if cheap {
                    style.shadow = Rgba::transparent();
                    style.shadow_spread = 0;
                    style.shadow_softness = 0;
                }
                style
            },
            0xaea0_0001,
            if cheap {
                4 * hidpi_step(layout)
            } else {
                2.max(hidpi_step(layout))
            },
        )
        .captured;
    if keep && surface {
        WINDOW_CACHE_KEY.store(0, Ordering::Release);
        if painter.read_region(screen, &mut cache[..frame_pixels(screen)]) {
            BACKDROP_KEY.store(backdrop_key, Ordering::Release);
        }
    }
    draw_app_switcher_tiles(
        painter,
        layout,
        font,
        state,
        now_ns,
        opening,
        panel_opened_at_ns,
        surface,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_app_switcher_tiles(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now_ns: u64,
    opening: bool,
    panel_opened_at_ns: u64,
    surface: bool,
) -> bool {
    let controls = true;
    let page = launcher_slot_of(state.app_focus) / LAUNCHER_PAGE;
    let mut shown = [0; LAUNCHER_PAGE];
    let count = launcher_shown(state, &mut shown);
    for (slot, &index) in shown[..count].iter().enumerate() {
        pump_cursor();
        let fall = if opening {
            app_icon_fall_offset(panel_opened_at_ns, index, now_ns)
        } else {
            0
        };
        let icon_layout = shift_layout_y(layout, fall);
        let tile = launcher_tile(slot);
        draw_tile_for(
            painter,
            icon_layout,
            LAUNCHER_BUILTINS.get(index).map(|&(_, kind)| kind),
            tile,
        );
        if state.focus_visible && state.app_focus == index {
            painter.stroke_rounded_rect(
                icon_layout.rect(tile.expand(3)),
                icon_layout.radii(CornerRadii::all(tile.width * 31 / 100 + 3)),
                2,
                Rgba::new(255, 255, 255, 230),
            );
        }
        let label = Rect::new(tile.x - 8, tile.bottom() + 2, tile.width + 16, 14);
        let shadow = Rect::new(label.x + 1, label.y + 1, label.width, label.height);
        let mut room = [0u8; 96];
        let name = fit_label(
            font,
            launcher_name(index),
            icon_layout.scale.logical(11),
            icon_layout.rect(label).width,
            &mut room,
        );
        centered_text(
            painter,
            icon_layout,
            font,
            shadow,
            name,
            11,
            Color::rgb(0, 0, 0),
        );
        centered_text(
            painter,
            icon_layout,
            font,
            label,
            name,
            11,
            Color::rgb(245, 248, 250),
        );
        match LAUNCHER_BUILTINS.get(index) {
            Some(&(_, kind)) => draw_icon(painter, icon_layout, kind, tile),
            None => draw_store_icon(
                painter,
                icon_layout,
                font,
                tile.expand(-9),
                launcher_name(index),
                index,
            ),
        }
    }
    painter.fill_rounded_rect(
        layout.rect(LAUNCHER_SEARCH),
        layout.radii(CornerRadii::all(LAUNCHER_SEARCH.height / 2)),
        Rgba::new(0, 0, 0, 235),
    );
    painter.stroke_rounded_rect(
        layout.rect(LAUNCHER_SEARCH),
        layout.radii(CornerRadii::all(LAUNCHER_SEARCH.height / 2)),
        1,
        Rgba::new(255, 255, 255, 230),
    );
    let query = state.launcher_query.as_str();
    let mut pill: shell::Text<32> = shell::Text::new();
    if state.launcher_typing || !query.is_empty() {
        let _ = pill.push_str_checked(query);
        if state.launcher_typing {
            let _ = pill.push_str_checked("|");
        }
    } else {
        let _ = pill.push_str_checked("Search");
    }
    centered_text(
        painter,
        layout,
        font,
        LAUNCHER_SEARCH,
        pill.as_str(),
        15,
        Color::rgb(255, 255, 255),
    );
    if count == 0 {
        centered_text(
            painter,
            layout,
            font,
            Rect::new(0, 190, DESIGN_WIDTH, 20),
            "No apps match",
            13,
            Color::rgb(200, 200, 200),
        );
    }
    let dots = if query.is_empty() {
        launcher_pages()
    } else {
        0
    };
    for dot in 0..dots {
        painter.fill_rounded_rect(
            layout.rect(launcher_dot(dot)),
            layout.radii(CornerRadii::all(4)),
            if dot == page {
                Rgba::new(255, 255, 255, 245)
            } else {
                Rgba::new(255, 255, 255, 110)
            },
        );
    }
    surface && controls
}

const LAUNCHER_HOVER: u32 = 12;

/// The launcher tile under the pointer grows from its bottom edge on a
/// spring and settles back when left. Drawn over the cached panel (which
/// always holds every tile at rest), so hovering never repaints the grid.
fn draw_launcher_lift(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let mut shown = [0; LAUNCHER_PAGE];
    let count = launcher_shown(state, &mut shown);
    let current = HOVER_ID.load(Ordering::Relaxed);
    let mut top = None;
    for (slot, &index) in shown[..count].iter().enumerate() {
        let id = (LAUNCHER_HOVER << 16) | (index as u32 + 1);
        let key = motion::tween_key(22, id);
        let lift = if id == current {
            motion::tween_from(key, 0, 1_000, motion::QUICK, now)
        } else {
            match motion::tween_peek(key, now) {
                Some(value) if value != 0 => motion::tween(key, 0, motion::QUICK, now),
                _ => 0,
            }
        };
        let press = press_amount(LAUNCHER_HOVER, index).max(0);
        if lift <= 0 && press == 0 {
            continue;
        }
        if id == current {
            top = Some((slot, index, lift, press));
        } else {
            draw_lifted_tile(painter, layout, font, state, now, slot, index, lift, press);
        }
    }
    if let Some((slot, index, lift, press)) = top {
        draw_lifted_tile(painter, layout, font, state, now, slot, index, lift, press);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_lifted_tile(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
    slot: usize,
    index: usize,
    lift: i32,
    press: i32,
) {
    let base = shift_layout_y(
        layout,
        app_icon_fall_offset(state.overlay_open_at_ns, index, now),
    );
    let tile = launcher_tile(slot);
    let milli = (1_000 + lift.max(0) * 140 / 1_000 - press * 60 / 1_000).max(1_000);
    let grown = grow_from(
        base,
        Point::new(tile.x + tile.width / 2, tile.bottom()),
        milli,
    );
    draw_tile_for(
        painter,
        grown,
        LAUNCHER_BUILTINS.get(index).map(|&(_, kind)| kind),
        tile,
    );
    if state.focus_visible && state.app_focus == index {
        painter.stroke_rounded_rect(
            grown.rect(tile.expand(3)),
            grown.radii(CornerRadii::all(tile.width * 31 / 100 + 3)),
            2,
            Rgba::new(255, 255, 255, 230),
        );
    }
    match LAUNCHER_BUILTINS.get(index) {
        Some(&(_, kind)) => draw_icon(painter, grown, kind, tile),
        None => draw_store_icon(
            painter,
            grown,
            font,
            tile.expand(-9),
            launcher_name(index),
            index,
        ),
    }
}

/// An app's white tile as designed: corners at 31% of its size, a soft
/// inner shadow along the top and a half-grey stroke just inside the edge.
fn draw_app_tile(painter: &mut Painter<'_>, layout: Layout, tile: Rect) {
    let corner = layout.radii(CornerRadii::all(tile.width * 31 / 100));
    painter.fill_rounded_rect(layout.rect(tile), corner, Rgba::opaque(200, 200, 200));
    painter.fill_rounded_rect(
        layout.rect(Rect::new(tile.x, tile.y + 2, tile.width, tile.height - 2)),
        corner,
        Rgba::opaque(255, 255, 255),
    );
    painter.stroke_rounded_rect(layout.rect(tile), corner, 1, Rgba::new(128, 128, 128, 140));
}

fn draw_icon(painter: &mut Painter<'_>, layout: Layout, kind: usize, bounds: Rect) {
    if let Some(art) = app_icon(kind) {
        painter.draw_rgba_scaled(layout.rect(bounds), art, APP_ICON_SIZE, APP_ICON_SIZE);
        return;
    }
    // Atlas art for every app; a blank tile falls back to the glyphs below.
    let icon_index = match kind {
        0 => Some(0),
        1 => Some(1),
        2 => Some(33),
        3 => Some(2),
        4 => Some(3),
        5 => Some(4),
        6 => Some(if trash::holds_items() { 28 } else { 5 }),
        7 => Some(6),
        8 => Some(29),
        9 => Some(32),
        _ => None,
    };
    if let Some(index) = icon_index.filter(|&index| !icon_blank(index)) {
        // Inset so the art sits inside its glass tile with breathing room,
        // like the drawn glyphs below, instead of filling it edge to edge.
        let margin = bounds.width * 3 / 20;
        painter.draw_rgba_scaled(
            layout.rect(bounds.expand(-margin)),
            desktop_icon(index),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        return;
    }
    let ink = Rgba::new(10, 25, 31, 235);
    let centre = Point::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
    let part = |dx: i32, dy: i32, width: i32, height: i32| {
        layout.rect(Rect::new(centre.x + dx, centre.y + dy, width, height))
    };
    match kind {
        8 => {
            painter.stroke_rounded_rect(
                part(-6, -11, 12, 12),
                layout.radii(CornerRadii::all(6)),
                layout.scale.logical(2).max(1) as u8,
                ink,
            );
            painter.fill_rounded_rect(
                part(-10, -5, 20, 16),
                layout.radii(CornerRadii::all(4)),
                Rgba::new(46, 120, 232, 255),
            );
            return;
        }
        9 => {
            painter.fill_rounded_rect(
                part(-8, -12, 16, 24),
                layout.radii(CornerRadii::all(8)),
                ink,
            );
            painter.fill_rounded_rect(
                part(-5, -3, 10, 13),
                layout.radii(CornerRadii::all(5)),
                Rgba::opaque(245, 245, 245),
            );
            painter.fill_rounded_rect(
                part(-3, -6, 6, 3),
                layout.radii(CornerRadii::all(1)),
                Rgba::opaque(245, 170, 30),
            );
            return;
        }
        _ => {}
    }
    let x = centre.x - 12;
    let y = centre.y - 12;
    painter.stroke_rounded_rect(
        layout.rect(Rect::new(x + 2, y + 2, 21, 21)),
        layout.radii(CornerRadii::all(11)),
        layout.scale.logical(3).max(1) as u8,
        ink,
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(x + 10, y + 10, 5, 5)),
        layout.radii(CornerRadii::all(3)),
        ink,
    );
}

/// Which app's window is maximized (0 = none, else the app's number + 1).
static MAXIMIZED_APP: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Windows whose contents follow their size, so they can be maximized.
fn can_maximize(app: DesktopApp) -> bool {
    matches!(
        app,
        DesktopApp::Store
            | DesktopApp::Terminal
            | DesktopApp::Linux
            | DesktopApp::Files
            | DesktopApp::Notes
            | DesktopApp::Web
    )
}

fn is_maximized(app: DesktopApp) -> bool {
    MAXIMIZED_APP.load(Ordering::Relaxed) == app as u8 + 1
}

/// The Terminal's one tab in its title bar (its right end closes it).
fn terminal_tab(window: Rect) -> Rect {
    Rect::new(window.x + 19, window.y + 9, 151, 38)
}

/// The Terminal as designed: black, with a dark grey title bar holding a
/// black tab pill and a "+".
/// Screen time this session: milliseconds each app was in front while the
/// user was active (input in the last five minutes), by `DesktopApp`.
static SCREEN_TIME_MS: [core::sync::atomic::AtomicU64; 11] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 11];
/// The daily limit in minutes (0 = none) and whether its reminder was shown.
static SCREEN_LIMIT_MINUTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SCREEN_LIMIT_WARNED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
const SCREEN_ACTIVE_NS: u64 = 300_000_000_000;

const SCREEN_TIME_APPS: [(DesktopApp, &str); 8] = [
    (DesktopApp::Browser, "Browser"),
    (DesktopApp::Settings, "Settings"),
    (DesktopApp::Files, "Files"),
    (DesktopApp::Notes, "Notes"),
    (DesktopApp::Trash, "Trash"),
    (DesktopApp::Terminal, "AerOS Terminal"),
    (DesktopApp::Linux, "Linux"),
    (DesktopApp::Store, "Store"),
];

/// Counts `elapsed` towards the app in front, and reminds once when the
/// day's limit is passed.
fn screen_time_tick(state: &DesktopState, elapsed_ns: u64, last_input_ns: u64, now: u64) {
    if state.screen != Screen::Desktop
        || state.app == DesktopApp::None
        || now.saturating_sub(last_input_ns) > SCREEN_ACTIVE_NS
    {
        return;
    }
    let slot = state.app as usize % SCREEN_TIME_MS.len();
    SCREEN_TIME_MS[slot].fetch_add(elapsed_ns.min(1_000_000_000) / 1_000_000, Ordering::Relaxed);
    let limit = SCREEN_LIMIT_MINUTES.load(Ordering::Relaxed);
    if limit != 0
        && screen_time_total_ms() >= limit * 60_000
        && !SCREEN_LIMIT_WARNED.swap(true, Ordering::Relaxed)
    {
        let mut body = ClockBuffer56::new();
        let _ = write!(body, "You've used apps for {limit} minutes today.");
        crate::notify::push(1, "Screen time limit reached", body.as_str());
    }
}

fn screen_time_total_ms() -> u64 {
    SCREEN_TIME_MS
        .iter()
        .map(|value| value.load(Ordering::Relaxed))
        .sum()
}

fn push_duration(out: &mut impl Write, milliseconds: u64) {
    let minutes = milliseconds / 60_000;
    let _ = if minutes >= 60 {
        write!(out, "{}h {}m", minutes / 60, minutes % 60)
    } else if minutes > 0 {
        write!(out, "{minutes}m")
    } else {
        write!(out, "{}s", milliseconds / 1000)
    };
}

/// `screentime`, `screentime limit <minutes>` and `screentime limit off`.
fn screen_time_command(state: &mut DesktopState, line: &str) {
    let rest = line["screentime".len()..].trim();
    if let Some(value) = rest.strip_prefix("limit") {
        let value = value.trim();
        if value == "off" || value == "0" {
            SCREEN_LIMIT_MINUTES.store(0, Ordering::Relaxed);
            state.terminal_push_line("Screen time limit is off.");
        } else if let Ok(minutes) = value.parse::<u64>() {
            SCREEN_LIMIT_MINUTES.store(minutes.min(24 * 60), Ordering::Relaxed);
            SCREEN_LIMIT_WARNED.store(false, Ordering::Relaxed);
            let mut text: shell::Text<64> = shell::Text::new();
            let _ = write!(
                text,
                "You'll get a reminder after {} minutes of use.",
                minutes.min(24 * 60)
            );
            state.terminal_push_line(text.as_str());
        } else {
            state.terminal_push_line("Use: screentime limit <minutes>  or  screentime limit off");
        }
        return;
    }
    let mut total: shell::Text<64> = shell::Text::new();
    let _ = total.push_str_checked("Screen time today: ");
    push_duration(&mut total, screen_time_total_ms());
    state.terminal_push_line(total.as_str());
    for (app, name) in SCREEN_TIME_APPS {
        let used = SCREEN_TIME_MS[app as usize % SCREEN_TIME_MS.len()].load(Ordering::Relaxed);
        if used >= 1000 {
            let mut row: shell::Text<64> = shell::Text::new();
            let _ = write!(row, "  {name:<10} ");
            push_duration(&mut row, used);
            state.terminal_push_line(row.as_str());
        }
    }
    let limit = SCREEN_LIMIT_MINUTES.load(Ordering::Relaxed);
    if limit != 0 {
        let mut row: shell::Text<64> = shell::Text::new();
        let _ = write!(row, "Daily limit: {limit} minutes");
        state.terminal_push_line(row.as_str());
    }
}

/// `glass`: shows the glass material; `glass <property> <value>` changes
/// it (depth, refraction, splay, dispersion, frost, light, angle, tint,
/// adaptive), `glass reset` restores the defaults.
fn glass_command(state: &mut DesktopState, line: &str) {
    let mut optics = crate::aerui::glass_optics();
    let mut words = line["glass".len()..].split_whitespace();
    let property = words.next();
    let value = words.next();
    let number = value.and_then(|text| text.parse::<u32>().ok());
    let valid = match (property, value, number) {
        (None, _, _) => true,
        (Some("reset"), _, _) => {
            optics = crate::aerui::GlassOptics::DEFAULT;
            true
        }
        (Some("depth"), _, Some(n)) => {
            optics.depth = n.min(40) as u8;
            true
        }
        (Some("refraction"), _, Some(n)) => {
            optics.refraction = n.clamp(100, 300) as u16;
            true
        }
        (Some("splay"), _, Some(n)) => {
            optics.splay = n.clamp(1, 60) as u8;
            true
        }
        (Some("dispersion"), _, Some(n)) => {
            optics.dispersion = n.min(80) as u8;
            true
        }
        (Some("frost"), _, Some(n)) => {
            optics.frost = n.min(200) as u8;
            true
        }
        (Some("light"), _, Some(n)) => {
            optics.light = n.min(100) as u8;
            true
        }
        (Some("angle"), _, Some(n)) => {
            optics.light_angle = (n % 360) as u16;
            true
        }
        (Some("adaptive"), Some(word), _) => {
            optics.adaptive = word == "on";
            true
        }
        (Some("tint"), Some(hex), _) => {
            let digits = hex.trim_start_matches('#');
            match u32::from_str_radix(digits, 16) {
                Ok(rgb) if digits.len() == 6 => {
                    let opacity = words
                        .next()
                        .and_then(|text| text.trim_end_matches('%').parse::<u32>().ok())
                        .unwrap_or(25)
                        .min(100);
                    optics.tint = Rgba::new(
                        (rgb >> 16) as u8,
                        (rgb >> 8) as u8,
                        rgb as u8,
                        (opacity * 255 / 100) as u8,
                    );
                    true
                }
                _ => false,
            }
        }
        _ => false,
    };
    if !valid {
        state.terminal_push_wrapped(
            "Use: glass [reset | depth | refraction | splay | dispersion | frost | light | angle <n> | tint #rrggbb [opacity%] | adaptive on|off]",
        );
        return;
    }
    crate::aerui::set_glass_optics(optics);
    let _ = crate::settings::save();
    let mut row: shell::Text<160> = shell::Text::new();
    let _ = write!(
        row,
        "depth {} refraction {}.{:02} splay {} dispersion {}% frost {}% light {}% at {} deg",
        optics.depth,
        optics.refraction / 100,
        optics.refraction % 100,
        optics.splay,
        optics.dispersion,
        optics.frost,
        optics.light,
        optics.light_angle
    );
    state.terminal_push_wrapped(row.as_str());
    let mut tint: shell::Text<96> = shell::Text::new();
    let _ = write!(
        tint,
        "tint #{:02x}{:02x}{:02x} at {}% adaptive contrast {}",
        optics.tint.red,
        optics.tint.green,
        optics.tint.blue,
        (optics.tint.alpha as u32 * 100 + 127) / 255,
        if optics.adaptive { "on" } else { "off" }
    );
    state.terminal_push_wrapped(tint.as_str());
}

/// A Terminal colour scheme (`theme <name>` in the Terminal).
#[derive(Clone, Copy)]
struct TerminalTheme {
    name: &'static str,
    background: (u8, u8, u8),
    header: (u8, u8, u8),
    text: (u8, u8, u8),
    prompt: (u8, u8, u8),
    /// The tab label and close cross on the header.
    label: (u8, u8, u8),
}

const TERMINAL_THEMES: [TerminalTheme; 6] = [
    TerminalTheme {
        name: "classic",
        background: (0, 0, 0),
        header: (58, 58, 58),
        text: (206, 212, 218),
        prompt: (40, 240, 40),
        label: (255, 255, 255),
    },
    TerminalTheme {
        name: "ocean",
        background: (10, 22, 38),
        header: (28, 50, 78),
        text: (200, 226, 245),
        prompt: (90, 200, 255),
        label: (230, 242, 255),
    },
    TerminalTheme {
        name: "light",
        background: (246, 246, 242),
        header: (214, 214, 208),
        text: (34, 36, 40),
        prompt: (0, 120, 70),
        label: (30, 30, 30),
    },
    TerminalTheme {
        name: "matrix",
        background: (0, 10, 2),
        header: (8, 38, 12),
        text: (90, 255, 130),
        prompt: (190, 255, 190),
        label: (190, 255, 190),
    },
    TerminalTheme {
        name: "amber",
        background: (22, 13, 0),
        header: (54, 34, 6),
        text: (255, 192, 90),
        prompt: (255, 224, 150),
        label: (255, 224, 150),
    },
    TerminalTheme {
        name: "purple",
        background: (24, 12, 38),
        header: (50, 28, 74),
        text: (226, 212, 246),
        prompt: (205, 145, 255),
        label: (240, 230, 255),
    },
];

static TERMINAL_THEME: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn terminal_theme() -> TerminalTheme {
    TERMINAL_THEMES[TERMINAL_THEME.load(Ordering::Relaxed) % TERMINAL_THEMES.len()]
}

/// `theme` lists the Terminal colour schemes, `theme <name>` picks one.
fn terminal_theme_command(state: &mut DesktopState, line: &str) {
    let wanted = line["theme".len()..].trim();
    if wanted.is_empty() {
        let mut list: shell::Text<120> = shell::Text::new();
        let _ = list.push_str_checked("Themes:");
        for (index, theme) in TERMINAL_THEMES.iter().enumerate() {
            let _ = list.push_str_checked(" ");
            let _ = list.push_str_checked(theme.name);
            if index == TERMINAL_THEME.load(Ordering::Relaxed) {
                let _ = list.push_str_checked("*");
            }
        }
        state.terminal_push_line(list.as_str());
        state.terminal_push_line("Pick one with: theme <name>");
        return;
    }
    match TERMINAL_THEMES
        .iter()
        .position(|theme| theme.name.eq_ignore_ascii_case(wanted))
    {
        Some(index) => TERMINAL_THEME.store(index, Ordering::Relaxed),
        None => state.terminal_push_line("No such theme. Type theme to see them."),
    }
}

fn draw_terminal_chrome(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, outer: Rect) {
    let theme = terminal_theme();
    let white = Rgba::opaque(theme.label.0, theme.label.1, theme.label.2);
    painter.fill_rounded_rect(
        layout.rect(outer),
        layout.radii(CornerRadii::all(30)),
        Rgba::opaque(theme.background.0, theme.background.1, theme.background.2),
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(outer.x, outer.y, outer.width, 53)),
        layout.radii(CornerRadii::new(30, 30, 0, 0)),
        Rgba::opaque(theme.header.0, theme.header.1, theme.header.2),
    );
    let tab = terminal_tab(outer);
    painter.fill_rounded_rect(
        layout.rect(tab),
        layout.radii(CornerRadii::all(tab.height / 2)),
        Rgba::opaque(theme.background.0, theme.background.1, theme.background.2),
    );
    text(
        painter,
        layout,
        font,
        Point::new(tab.x + 24, tab.y + 11),
        "AerOS Terminal",
        14,
        Color::rgb(theme.label.0, theme.label.1, theme.label.2),
    );
    let cross = Point::new(tab.right() - 19, tab.y + tab.height / 2);
    for step in -3..=3 {
        for sign in [1, -1] {
            painter.fill_rounded_rect(
                layout.rect(Rect::new(
                    cross.x + step - 1,
                    cross.y + sign * step - 1,
                    3,
                    3,
                )),
                layout.radii(CornerRadii::all(1)),
                white,
            );
        }
    }
    let plus = Point::new(tab.right() + 24, tab.y + tab.height / 2);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(plus.x - 6, plus.y - 1, 12, 3)),
        layout.radii(CornerRadii::all(1)),
        white,
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(plus.x - 1, plus.y - 6, 3, 12)),
        layout.radii(CornerRadii::all(1)),
        white,
    );
}

/// The three controls at the right of a window's title bar (minimize,
/// maximize, close), as touch-sized hit boxes.
fn window_control_rects(app: DesktopApp, window: Rect) -> (Rect, Rect, Rect) {
    let (close_x, centre_y, spacing) = window_controls_anchor(app, window);
    let half = (spacing / 2).min(12);
    let box_at = |steps: i32| {
        let x = close_x - steps * spacing - half;
        Rect::new(x, centre_y - 12, half * 2, 24)
    };
    (box_at(2), box_at(1), box_at(0))
}

/// Where a window's controls sit: the close button's centre and the
/// distance between buttons (Settings places them inside its black body).
fn window_controls_anchor(app: DesktopApp, window: Rect) -> (i32, i32, i32) {
    match app {
        DesktopApp::Settings => (window.right() - 37, window.y + 29, 24),
        DesktopApp::Terminal => (window.right() - 21, window.y + 27, 24),
        DesktopApp::Notes => (window.right() - 36, window.y + 40, 24),
        DesktopApp::Browser => (window.right() - 22, window.y + 31, 24),
        DesktopApp::Files => (window.right() - 22, window.y + 22, 24),
        // Left of the pencil, which sits in the title's right end.
        DesktopApp::Photos => (window.right() - 50, window.y + 14, 24),
        // At the left, where its design has them: a web page fills the rest.
        DesktopApp::Web => (window.x + 51, window.y + 14, 18),
        _ => (window.right() - 20, window.y + 14, 26),
    }
}

/// The most windows kept open behind the front one.
const BEHIND_MAX: usize = 3;

/// How far each app's window was dragged from its usual place (x in the high
/// half, y in the low half, design units).
static WINDOW_SHIFT: [core::sync::atomic::AtomicU32; 16] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 16];

fn reset_window_shift(app: DesktopApp) {
    if let Some(slot) = WINDOW_SHIFT.get(app as usize) {
        slot.store(0, Ordering::Relaxed);
    }
}

fn window_shift(app: DesktopApp) -> Point {
    let packed = WINDOW_SHIFT
        .get(app as usize)
        .map_or(0, |slot| slot.load(Ordering::Relaxed));
    Point::new(
        (packed >> 16) as u16 as i16 as i32,
        packed as u16 as i16 as i32,
    )
}

/// Moves `app`'s window so its top-left is at `at`, keeping its top edge on
/// screen and at least 60 units of it across.
fn move_window(app: DesktopApp, at: Point) {
    let home = window_home_rect(app);
    let x = at.x.clamp(60 - home.width, DESIGN_WIDTH - 60);
    let y = at.y.clamp(0, DOCK_TOP - 46);
    let (dx, dy) = (
        (x - home.x) as i16 as u16 as u32,
        (y - home.y) as i16 as u16 as u32,
    );
    if let Some(slot) = WINDOW_SHIFT.get(app as usize) {
        slot.store(dx << 16 | dy, Ordering::Relaxed);
    }
}

/// Where a window can be dragged from: its top edge, left of its buttons
/// (none while it fills the screen).
fn window_handle(app: DesktopApp) -> Option<Rect> {
    // The new browser says itself where it is held.
    if matches!(
        app,
        DesktopApp::None | DesktopApp::Browser | DesktopApp::Web
    ) || is_maximized(app)
    {
        return None;
    }
    let window = window_base_rect(app);
    // The Terminal's and Photos' whole title bars; the others have toolbars
    // at the top and are held by their top edge.
    let height = match app {
        DesktopApp::Terminal => 53,
        DesktopApp::Photos => 29,
        _ => 12,
    };
    Some(Rect::new(window.x, window.y, window.width - 110, height))
}

impl DesktopState {
    /// A press on the front window's top edge starts dragging it.
    fn start_window_drag(&mut self, point: Point) -> bool {
        let Some(handle) = window_handle(self.app) else {
            return false;
        };
        if !handle.contains(point) {
            return false;
        }
        let window = window_base_rect(self.app);
        let tab = terminal_tab(window);
        if self.app == DesktopApp::Terminal
            && Rect::new(tab.right() - 24, tab.y, 24, tab.height).contains(point)
        {
            return false;
        }
        self.window_drag = Some((self.app, Point::new(point.x - window.x, point.y - window.y)));
        true
    }

    /// Follows the pointer while a window is held; false once let go.
    fn drag_window(&mut self, point: Point, held: bool) -> bool {
        let Some((app, grab)) = self.window_drag else {
            return false;
        };
        if !held {
            self.window_drag = None;
            return true;
        }
        let before = window_base_rect(app);
        move_window(app, Point::new(point.x - grab.x, point.y - grab.y));
        window_base_rect(app) != before
    }
}

fn window_base_rect(app: DesktopApp) -> Rect {
    if app == DesktopApp::Browser {
        return Rect::new(0, 0, 752, 458);
    }
    if is_maximized(app) {
        return Rect::new(10, 10, 732, DOCK_TOP - 22);
    }
    let home = window_home_rect(app);
    let shift = window_shift(app);
    Rect::new(home.x + shift.x, home.y + shift.y, home.width, home.height)
}

/// A window's usual place: in the middle of the space above the dock.
fn window_home_rect(app: DesktopApp) -> Rect {
    let place = match app {
        DesktopApp::Terminal => Rect::new(121, 31, 510, 320),
        DesktopApp::Files => Rect::new(70, 36, 610, 300),
        DesktopApp::Notes => Rect::new(233, 29, 286, 305),
        DesktopApp::Trash => Rect::new(256, 90, 336, 260),
        // 602x320 of content: the guest screen is scaled down to fit.
        DesktopApp::Linux => Rect::new(65, 10, 622, 364),
        DesktopApp::Store => Rect::new(60, 12, 632, 370),
        DesktopApp::Photos => photos::window_rect(),
        DesktopApp::Web => Rect::new(56, 14, 640, 374),
        DesktopApp::Settings => Rect::new(91, 29, 570, 330),
        _ => Rect::new(113, 32, 531, 303),
    };
    match app {
        DesktopApp::Photos | DesktopApp::Trash => place,
        _ => Rect::new(
            place.x,
            (DOCK_TOP - place.height) / 2,
            place.width,
            place.height,
        ),
    }
}

fn window_style_for(app: DesktopApp) -> FrostStyle {
    // Only the window's own frame reads as glass now - it is the "highlight"
    // edge, not the surface content sits on. Every app draws a solid content
    // card on top (see draw_files/draw_notes/draw_trash/draw_browser), so
    // these tints only need to be light enough to tint the frame margin
    // still visible around/between those cards.
    let base = window_style();
    match app {
        DesktopApp::Files => FrostStyle {
            tint: Rgba::new(140, 195, 235, 40),
            border: Rgba::new(205, 232, 250, 130),
            ..base
        },
        DesktopApp::Notes => FrostStyle {
            blur_radius: 14,
            tint: Rgba::new(238, 205, 150, 38),
            border: Rgba::new(248, 226, 190, 140),
            inner_highlight: Rgba::new(255, 245, 220, 40),
            ..base
        },
        DesktopApp::Trash => FrostStyle {
            blur_radius: 22,
            saturation_percent: 55,
            brightness_percent: 92,
            tint: Rgba::new(150, 120, 120, 44),
            border: Rgba::new(190, 160, 160, 120),
            ..base
        },
        DesktopApp::Browser => FrostStyle {
            blur_radius: 24,
            tint: Rgba::new(150, 220, 220, 36),
            border: Rgba::new(200, 240, 240, 120),
            ..base
        },
        _ => base,
    }
}

fn window_titlebar_color(app: DesktopApp) -> Rgba {
    match app {
        DesktopApp::Files => Rgba::new(235, 244, 250, 245),
        DesktopApp::Notes => Rgba::new(250, 241, 222, 248),
        DesktopApp::Trash => Rgba::new(238, 231, 231, 240),
        _ => Rgba::new(231, 231, 231, 246),
    }
}

/// When the pointer came to rest over the open window's controls (0: it
/// isn't there), and where it is (logical), for the hover symbol.
static WINDOW_CONTROLS_SINCE: AtomicU64 = AtomicU64::new(0);
static WINDOW_CONTROLS_POINTER: AtomicU64 = AtomicU64::new(0);
static WINDOW_CONTROLS_DRAWN: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn window_controls_zone(app: DesktopApp) -> Rect {
    let (minimize, _, close) = window_control_rects(app, window_base_rect(app));
    Rect::new(
        minimize.x - 10,
        minimize.y - 6,
        close.right() - minimize.x + 20,
        close.height + 12,
    )
}

fn window_controls_shown(now: u64) -> bool {
    let since = WINDOW_CONTROLS_SINCE.load(Ordering::Relaxed);
    since != 0 && now.saturating_sub(since) >= SEAM_CONTROLS_DELAY_NS
}

/// Tracks the pointer (logical) against the open window's controls; true
/// when what they show changed.
fn track_window_controls(state: &DesktopState, point: Point, now: u64) -> bool {
    let inside = state.screen == Screen::Desktop
        && state.app != DesktopApp::None
        && state.overlay == Overlay::None
        && window_controls_zone(state.app).contains(point);
    let shown = window_controls_shown(now);
    let packed = ((point.x as u32 as u64) << 32) | point.y as u32 as u64;
    let moved = WINDOW_CONTROLS_POINTER.swap(packed, Ordering::Relaxed) != packed;
    match (inside, WINDOW_CONTROLS_SINCE.load(Ordering::Relaxed)) {
        (true, 0) => {
            WINDOW_CONTROLS_SINCE.store(now.max(1), Ordering::Relaxed);
            WINDOW_CONTROLS_DRAWN.store(false, Ordering::Relaxed);
            false
        }
        (false, since) if since != 0 => {
            WINDOW_CONTROLS_SINCE.store(0, Ordering::Relaxed);
            shown
        }
        (true, _) => {
            // Due but not drawn yet, or the symbol moves between circles.
            shown && (moved || !WINDOW_CONTROLS_DRAWN.load(Ordering::Relaxed))
        }
        _ => false,
    }
}

/// Minimize, maximize and close, as in the design: hidden until the pointer
/// rests on them for half a second, then three white circles; the one under
/// the pointer shows its dash, square or cross.
fn draw_window_controls(painter: &mut Painter<'_>, layout: Layout, app: DesktopApp, window: Rect) {
    if !window_controls_shown(crate::time::monotonic_nanoseconds()) {
        return;
    }
    WINDOW_CONTROLS_DRAWN.store(true, Ordering::Relaxed);
    let packed = WINDOW_CONTROLS_POINTER.load(Ordering::Relaxed);
    let pointer = Point::new((packed >> 32) as u32 as i32, packed as u32 as i32);
    let ink = Rgba::opaque(0, 0, 0);
    let (close_x, centre_y, spacing) = window_controls_anchor(app, window);
    let round = |value: i32| layout.radii(CornerRadii::all(value));
    let ring = (layout.scale.logical(6) / 10).max(1) as u8;
    for (index, centre_x) in [close_x - spacing * 2, close_x - spacing, close_x]
        .into_iter()
        .enumerate()
    {
        let circle = Rect::new(centre_x - 7, centre_y - 7, 14, 14);
        painter.fill_rounded_rect(layout.rect(circle), round(7), Rgba::opaque(217, 217, 217));
        painter.stroke_rounded_rect(layout.rect(circle), round(7), ring, ink);
        if !circle.expand(3).contains(pointer) {
            continue;
        }
        let centre = Point::new(centre_x, centre_y);
        let segment = |u: i32, v: i32, a: (i32, i32), b: (i32, i32)| {
            panels::segment_d2(u, v, a, b) <= 150 * 150
        };
        match index {
            0 => panels::paint_shape(painter, layout, centre, 4, ink, &|u, v| {
                segment(u, v, (-600, 0), (600, 0))
            }),
            1 => panels::paint_shape(painter, layout, centre, 4, ink, &|u, v| {
                let inside = |half: i32, radius: i32| {
                    let (dx, dy) = (
                        (u.abs() - (half - radius)).max(0),
                        (v.abs() - (half - radius)).max(0),
                    );
                    u.abs() <= half && v.abs() <= half && dx * dx + dy * dy <= radius * radius
                };
                inside(690, 170) && !inside(440, 40)
            }),
            _ => panels::paint_shape(painter, layout, centre, 4, ink, &|u, v| {
                segment(u, v, (-460, -460), (460, 460)) || segment(u, v, (-460, 460), (460, -460))
            }),
        }
    }
}

fn draw_window(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
    now_ns: u64,
    closing: bool,
) -> bool {
    let base = window_base_rect(state.app);
    let layout = window_morph_layout(layout, state, now_ns, closing);
    let outer = base;
    let opening = !closing && now_ns.saturating_sub(state.window_open_at_ns) < WINDOW_MORPH_NS;
    let covered = matches!(state.app, DesktopApp::Browser | DesktopApp::Web);
    let blur_off = opening || closing || covered;
    // A settled window's frosted body only depends on the wallpaper, so it is
    // rendered once and replayed (every keystroke used to re-blur it).
    // The switcher's small pictures are drawn at another scale and not kept.
    let own_scale = layout.scale
        == Layout::full_scale(
            painter.frame_width().max(0) as usize,
            painter.frame_height().max(0) as usize,
        );
    let cacheable = own_scale && !opening && !closing && !blur_off && !state.seamless.enabled;
    let margin = layout.scale.logical(36);
    let region = {
        let physical = layout.rect(outer);
        Rect::new(
            physical.x - margin,
            physical.y - margin,
            physical.width + margin * 2,
            physical.height + margin * 2,
        )
    };
    let region = region
        .intersect(Rect::new(
            0,
            0,
            painter.frame_width(),
            painter.frame_height(),
        ))
        .unwrap_or(region);
    let cache = unsafe { &mut *WINDOW_CACHE.0.get() };
    let cache_len = (region.width.max(0) as usize) * (region.height.max(0) as usize);
    let mut key = dock_cache_key(layout, region) ^ 0x71d0_0000;
    key ^= (state.app as u64 + 1) * 0x9e37_79b9;
    let captured = if cacheable
        && cache_len <= cache.len()
        && WINDOW_CACHE_KEY.load(Ordering::Acquire) == key
        && painter.write_region(region, &cache[..cache_len])
    {
        true
    } else {
        let captured = frost_mode(
            painter,
            layout,
            outer,
            CornerRadii::all(
                if matches!(state.app, DesktopApp::Photos | DesktopApp::Web) {
                    18
                } else {
                    30
                },
            ),
            window_style_for(state.app),
            0xaec5_0001,
            blur_off,
        )
        .captured;
        // A window too big to blur gets a plain tint, which is just as
        // repeatable as a captured frost.
        let plain = layout.rect(outer).width as usize * layout.rect(outer).height as usize
            > crate::aerui::MAX_FROST_PIXELS;
        if cacheable
            && (captured || plain)
            && cache_len <= cache.len()
            && painter.read_region(region, &mut cache[..cache_len])
        {
            BACKDROP_KEY.store(0, Ordering::Release);
            WINDOW_CACHE_KEY.store(key, Ordering::Release);
        }
        captured
    };
    if state.app == DesktopApp::Terminal {
        draw_terminal_chrome(painter, layout, ui_font, outer);
    } else if state.app == DesktopApp::Settings {
        painter.fill_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(30)),
            Rgba::opaque(17, 17, 17),
        );
    } else if state.app == DesktopApp::Notes {
        painter.fill_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(46)),
            Rgba::new(255, 251, 0, 130),
        );
    } else if state.app == DesktopApp::Store {
        painter.fill_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(26)),
            Rgba::opaque(10, 10, 10),
        );
        painter.stroke_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(26)),
            1,
            Rgba::new(255, 255, 255, 45),
        );
    } else if state.app == DesktopApp::Files {
        painter.fill_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(22)),
            Rgba::opaque(22, 22, 23),
        );
        painter.stroke_rounded_rect(
            layout.rect(outer),
            layout.radii(CornerRadii::all(22)),
            1,
            Rgba::new(255, 255, 255, 70),
        );
    } else if state.app == DesktopApp::Photos {
        photos::draw(painter, layout, ui_font, state, outer);
        draw_window_controls(painter, layout, state.app, outer);
        return captured;
    } else if state.app == DesktopApp::Web {
        webui::draw(painter, layout, outer);
        draw_window_controls(painter, layout, state.app, outer);
        return captured;
    } else if state.app == DesktopApp::Browser {
        draw_browser(painter, layout, ui_font, mono_font, state);
        draw_window_controls(painter, layout, state.app, outer);
        return captured;
    } else {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(outer.x, outer.y, outer.width, 28)),
            layout.radii(CornerRadii::new(14, 14, 0, 0)),
            window_titlebar_color(state.app),
        );
    }
    text(
        painter,
        layout,
        ui_font,
        Point::new(outer.x + 15, outer.y + 6),
        match state.app {
            DesktopApp::Browser => "Browser",
            DesktopApp::Settings => "",
            DesktopApp::Files => "",
            DesktopApp::Notes => "",
            DesktopApp::Trash => "Trash",
            DesktopApp::Terminal => "",
            DesktopApp::Linux => "Linux",
            DesktopApp::Store => "",
            DesktopApp::Photos | DesktopApp::Web => "",
            DesktopApp::None => "AerOS",
        },
        13,
        Color::rgb(18, 23, 26),
    );
    draw_window_controls(painter, layout, state.app, outer);
    // A new view (store tab or app page, folder, note list or editor) rises
    // into place instead of cutting in.
    let view = match state.app {
        DesktopApp::Store => {
            let store = crate::store::get();
            store.detail.map_or(-1, |index| index as i32)
        }
        DesktopApp::Notes => state.notes_mode as i32,
        _ => 0,
    };
    let entering = motion::entrance(motion::tween_key(5, state.app as u32), view, now_ns);
    let layout = shift_layout_y(layout, (1_000 - entering) * 9 / 1_000);
    if state.app == DesktopApp::Store {
        draw_store(painter, layout, ui_font, mono_font, state);
        return captured;
    }
    if state.app == DesktopApp::Settings {
        settings_ui::draw_settings(painter, layout, ui_font, state);
        return captured;
    }
    if state.app == DesktopApp::Terminal {
        draw_shell_window(painter, layout, mono_font, state, outer, now_ns);
        return captured;
    }
    if state.app == DesktopApp::Files {
        draw_files(painter, layout, ui_font, mono_font, state, outer);
        return captured;
    }
    if state.app == DesktopApp::Notes {
        draw_notes(painter, layout, ui_font, mono_font, state, outer);
        return captured;
    }
    if state.app == DesktopApp::Trash {
        trash::draw(painter, layout, ui_font, mono_font, state, outer);
        return captured;
    }
    if state.app == DesktopApp::Linux {
        draw_linux(painter, layout, ui_font, outer);
        return captured;
    }
    text(
        painter,
        layout,
        mono_font,
        Point::new(136, 82),
        "      /\\",
        17,
        Color::rgb(19, 88, 112),
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(136, 104),
        "  AerOS  /__\\",
        17,
        Color::rgb(19, 88, 112),
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(136, 137),
        "Native x86-64 kernel",
        13,
        Color::rgb(20, 45, 55),
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(136, 178),
        "User@AerOS:~$ _",
        15,
        Color::rgb(24, 66, 76),
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(366, 84),
        "UI  AerUI",
        11,
        Color::rgb(23, 50, 59),
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(366, 102),
        "Shell  aersh",
        11,
        Color::rgb(23, 50, 59),
    );
    captured
}

/// The Linux guest as an ordinary AerOS window: same chrome as every other
/// app, with the guest's framebuffer drawn straight into the content area.
fn draw_linux(painter: &mut Painter<'_>, layout: Layout, ui_font: RasterFont, outer: Rect) {
    let screen = Rect::new(
        outer.x + 10,
        outer.y + 34,
        outer.width - 20,
        outer.height - 44,
    );
    painter.fill_rounded_rect(
        layout.rect(screen),
        layout.radii(CornerRadii::all(8)),
        Rgba::opaque(10, 12, 16),
    );
    // Key hints in the title bar, next to the window buttons' left edge.
    text(
        painter,
        layout,
        ui_font,
        Point::new(outer.x + 90, outer.y + 8),
        "F10 back   F9 zoom 1:1",
        11,
        Color::rgb(90, 100, 110),
    );
    match crate::svm::linux_framebuffer() {
        Some((pixels, width, height, stride)) if crate::svm::linux_ready() => {
            // SAFETY: the pointer/geometry come straight from the hypervisor's
            // framebuffer region, which is always FB_PITCH * FB_HEIGHT bytes.
            unsafe {
                if linux_zoomed() {
                    let area = layout.rect(screen);
                    let view_w = (area.width as usize).min(width);
                    let view_h = (area.height as usize).min(height);
                    let (pan_x, pan_y) = linux_pan();
                    let pan_x = (pan_x.max(0) as usize).min(width - view_w);
                    let pan_y = (pan_y.max(0) as usize).min(height - view_h);
                    painter.blit_scaled(
                        Rect::new(area.x, area.y, view_w as i32, view_h as i32),
                        pixels.add(pan_y * stride + pan_x),
                        view_w,
                        view_h,
                        stride,
                    );
                } else {
                    painter.blit_scaled(layout.rect(screen), pixels, width, height, stride);
                }
            }
        }
        _ => {
            let light = Color::rgb(214, 222, 230);
            text(
                painter,
                layout,
                ui_font,
                Point::new(screen.x + 20, screen.y + 22),
                "Linux apps are not available",
                15,
                light,
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(screen.x + 20, screen.y + 50),
                "The Linux part of AerOS did not start on this computer.",
                11,
                Color::rgb(150, 162, 174),
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(screen.x + 20, screen.y + 68),
                "Everything else works as normal. A restart may help.",
                11,
                Color::rgb(150, 162, 174),
            );
        }
    }
}

fn draw_shell_window(
    painter: &mut Painter<'_>,
    layout: Layout,
    mono_font: RasterFont,
    state: &DesktopState,
    outer: Rect,
    now_ns: u64,
) {
    // A fresh Terminal shows the ASCII feather above the prompt; once there is output, the lines take its
    // place, as in a real terminal.
    let fresh = !state.terminal_screen_live
        && state.terminal_line_count == 0
        && TERMINAL_OLDER.lock().count == 0;
    if fresh {
        draw_ascii_art(
            painter,
            layout,
            (outer.x * 1000 + 13_600, outer.y * 1000 + 64_400),
            (1_459, 3_210),
            (992, 129),
            2,
        );
    }
    let card_top = if fresh { outer.y + 178 } else { outer.y + 62 };
    let card = Rect::new(
        outer.x + 20,
        card_top,
        outer.width - 40,
        outer.bottom() - 10 - card_top,
    );
    let scrollback_top = card.y;
    let clip = layout.rect(Rect::new(card.x, scrollback_top, card.width, card.height));
    let previous_clip = painter.clip();
    painter.set_clip(clip);
    // While a program runs, the terminal shows its screen.
    let job = state.terminal_screen_live;
    // The lines on show: the newest, or older ones while scrolled back.
    let older = TERMINAL_OLDER.lock();
    let scroll = if job {
        0
    } else {
        state.terminal_scroll.min(older.count)
    };
    let total = older.count + state.terminal_line_count;
    let visible = if job {
        vt::ROWS
    } else {
        (total - scroll).min(SHELL_HISTORY_LINES)
    };
    let first = (total - scroll).saturating_sub(visible);
    for row in 0..visible {
        let at = Point::new(card.x + 12, scrollback_top + row as i32 * SHELL_ROW);
        if job {
            draw_screen_row(painter, layout, mono_font, at, &state.terminal_screen, row);
            continue;
        }
        let index = first + row;
        let line = if index < older.count {
            core::str::from_utf8(older.line(index)).unwrap_or("")
        } else {
            state.terminal_line_str(index - older.count)
        };
        text(painter, layout, mono_font, at, line, 11, {
            let ink = terminal_theme().text;
            Color::rgb(ink.0, ink.1, ink.2)
        });
    }
    drop(older);
    painter.set_clip(previous_clip);

    let masking = state.terminal_awaiting_password || state.terminal_passwd_stage.is_some();
    // A running program's cursor is where what is typed goes (its prompt is
    // before it on that row).
    let prompt_row = if job {
        state.terminal_screen.row
    } else {
        visible
    };
    let prompt_y = scrollback_top + prompt_row as i32 * SHELL_ROW;
    let mut prompt: shell::Text<160> = shell::Text::new();
    if job {
    } else if scroll > 0 {
        let _ = write!(prompt, "-- {scroll} lines back, PgDn returns --");
    } else if state.terminal_awaiting_password {
        let _ = write!(prompt, "Password:");
    } else if let Some(stage) = state.terminal_passwd_stage {
        let _ = write!(
            prompt,
            "{}",
            match stage {
                PasswdStage::Current => "Current password:",
                PasswdStage::New => "New password:",
                PasswdStage::Confirm => "Confirm new password:",
            }
        );
    } else if state.linux_sh.active || state.linux_sh.running() {
        state.linux_sh.prompt(&mut prompt);
    } else {
        let prefix = if state.terminal_elevated {
            "root"
        } else {
            state.display_name()
        };
        let _ = write!(prompt, "{prefix}>");
    }
    text(
        painter,
        layout,
        mono_font,
        Point::new(card.x + 12, prompt_y),
        prompt.as_str(),
        11,
        {
            let prompt = terminal_theme().prompt;
            Color::rgb(prompt.0, prompt.1, prompt.2)
        },
    );
    // Text width measurement only works in physical pixels, so everything
    // from here on works in the same physical space `layout.point` maps
    // into - not the logical design coordinates the rest of this function
    // uses - to place the typed text and blinking cursor immediately after
    // the measured prompt prefix.
    let physical_size = layout.scale.logical(11);
    let prompt_origin = layout.point(Point::new(card.x + 12, prompt_y));
    let partial = if job {
        let screen = &state.terminal_screen;
        core::str::from_utf8(&screen.cells[screen.row][..screen.col]).unwrap_or("")
    } else {
        ""
    };
    let typed_x = if job {
        prompt_origin.x + mono_font.text_width(partial, physical_size)
    } else {
        prompt_origin.x
            + mono_font.text_width(prompt.as_str(), physical_size)
            + layout.scale.logical(6)
    };
    // While a password is being captured, show bullets instead of the real
    // characters - same byte count as what was typed, which is accurate
    // for the ASCII-only passwords `check_password` requires and only
    // cosmetically approximate for a hypothetical multi-byte one.
    let masked = [b'*'; TERMINAL_INPUT_MAX];
    let displayed = if scroll > 0 || job && (state.terminal_job_raw || !state.terminal_job_echo) {
        ""
    } else if masking {
        core::str::from_utf8(&masked[..state.terminal_input_len]).unwrap_or("")
    } else {
        state.terminal_input_str()
    };
    // A line longer than the room after the prompt scrolls to keep the caret
    // in view.
    let taken = if job {
        partial.len()
    } else {
        prompt.as_str().len() + 1
    };
    let columns = SHELL_LINE_MAX.saturating_sub(taken).max(8);
    let full_caret = state.terminal_caret().min(displayed.len());
    let mut start = full_caret.saturating_sub(columns - 1);
    while !displayed.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + columns).min(displayed.len());
    while !displayed.is_char_boundary(end) {
        end -= 1;
    }
    let shown = &displayed[start..end];
    painter.text(
        mono_font,
        Point::new(typed_x, prompt_origin.y),
        shown,
        physical_size,
        {
            let ink = terminal_theme().text;
            Color::rgb(ink.0, ink.1, ink.2)
        },
    );
    if (now_ns / 530_000_000).is_multiple_of(2)
        && scroll == 0
        && (!job || state.terminal_screen.cursor_visible)
    {
        let caret = full_caret.saturating_sub(start).min(shown.len());
        let typed_width = mono_font.text_width(&shown[..caret], physical_size);
        let cursor_width = mono_font
            .text_width(">", physical_size)
            .max(layout.scale.logical(6));
        painter.fill_rounded_rect(
            Rect::new(
                typed_x + typed_width,
                prompt_origin.y,
                cursor_width,
                layout.scale.logical(14),
            ),
            CornerRadii::all(1),
            {
                let ink = terminal_theme().text;
                Rgba::new(ink.0, ink.1, ink.2, 220)
            },
        );
    }
}

/// The browser's parts, from the Figma frames (1237 px scaled to 752).
const BROWSER_PILL: Rect = Rect::new(187, 15, 360, 33);
const BROWSER_SLIDERS: Rect = Rect::new(205, 23, 20, 16);
const BROWSER_RELOAD: Rect = Rect::new(514, 18, 27, 27);
const BROWSER_SHIELD: Rect = Rect::new(567, 21, 16, 20);
const BROWSER_TAB: Rect = Rect::new(29, 57, 147, 33);
const BROWSER_TAB_CLOSE: Point = Point::new(153, 73);
const BROWSER_NEW_TAB: Point = Point::new(196, 73);
const BROWSER_ADBLOCK: Rect = Rect::new(575, 59, 143, 176);
const BROWSER_ADBLOCK_POWER: Rect = Rect::new(618, 89, 57, 57);
const BROWSER_PANEL: Rgba = Rgba::opaque(0x26, 0x26, 0x26);
const BROWSER_ICON: Rgba = Rgba::opaque(0x69, 0x69, 0x69);
const BROWSER_MARK: Rgba = Rgba::opaque(0x7b, 0x7b, 0x7b);

fn browser_content_rect(base: Rect) -> Rect {
    Rect::new(base.x, base.y + 99, base.width, base.height - 99)
}

/// A new tab's shortcut tiles: three in a row under the address bar.
fn browser_tile_rect(index: usize) -> Rect {
    Rect::new(118 + index as i32 * 180, 140, 156, 108)
}

fn hit_box(centre: Point, size: i32) -> Rect {
    Rect::new(centre.x - size / 2, centre.y - size / 2, size, size)
}

fn tile_color(seed: usize) -> Rgba {
    const PALETTE: [(u8, u8, u8); 6] = [
        (76, 163, 224),
        (231, 111, 81),
        (94, 187, 120),
        (160, 120, 220),
        (240, 180, 60),
        (70, 190, 190),
    ];
    let (red, green, blue) = PALETTE[seed % PALETTE.len()];
    Rgba::opaque(red, green, blue)
}

/// Draws one line of page text, colouring `[n]` link markers blue.
#[allow(clippy::too_many_arguments)]
fn draw_page_line(
    painter: &mut Painter<'_>,
    font: RasterFont,
    origin: Point,
    line: &str,
    px: i32,
    char_width: i32,
    plain: Color,
    link: Color,
) {
    let bytes = line.as_bytes();
    let mut x = origin.x;
    let mut start = 0usize;
    let mut at = 0usize;
    let flush = |painter: &mut Painter<'_>, from: usize, to: usize, color: Color, x: &mut i32| {
        if to > from
            && let Ok(segment) = core::str::from_utf8(&bytes[from..to])
        {
            painter.text(font, Point::new(*x, origin.y), segment, px, color);
        }
        *x += char_width * (to - from) as i32;
    };
    while at < bytes.len() {
        if bytes[at] == b'[' {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > at + 1 && end < bytes.len() && bytes[end] == b']' {
                flush(painter, start, at, plain, &mut x);
                flush(painter, at, end + 1, link, &mut x);
                start = end + 1;
                at = end + 1;
                continue;
            }
        }
        at += 1;
    }
    flush(painter, start, bytes.len(), plain, &mut x);
}

/// A rounded bar through `centre` along `direction` (cosine and sine in
/// thousandths), `length` long and `thickness` thick, in design units.
fn draw_bar(
    painter: &mut Painter<'_>,
    layout: Layout,
    centre: Point,
    direction: (i32, i32),
    length: i32,
    thickness: i32,
    color: Rgba,
) {
    let middle = layout.point(centre);
    let half = layout.scale.logical(length - thickness) / 2;
    let thick = layout.scale.logical(thickness).max(1);
    for step in -half..=half {
        painter.fill_rounded_rect(
            Rect::new(
                middle.x + step * direction.0 / 1000 - thick / 2,
                middle.y + step * direction.1 / 1000 - thick / 2,
                thick,
                thick,
            ),
            CornerRadii::all(thick / 2),
            color,
        );
    }
}

/// A ring: a disc of `color` with a disc of `inside` cut from it.
fn draw_ring(
    painter: &mut Painter<'_>,
    layout: Layout,
    bounds: Rect,
    thickness: i32,
    color: Rgba,
    inside: Rgba,
) {
    painter.fill_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(bounds.width / 2)),
        color,
    );
    let hole = Rect::new(
        bounds.x + thickness,
        bounds.y + thickness,
        bounds.width - thickness * 2,
        bounds.height - thickness * 2,
    );
    painter.fill_rounded_rect(
        layout.rect(hole),
        layout.radii(CornerRadii::all(hole.width / 2)),
        inside,
    );
}

/// Text centred on `centre_x` with its top at `y`.
#[allow(clippy::too_many_arguments)]
fn centred_line(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    centre_x: i32,
    y: i32,
    value: &str,
    height: i32,
    color: Color,
) {
    let size = layout.scale.logical(height);
    let origin = layout.point(Point::new(centre_x, y));
    painter.text(
        font,
        Point::new(origin.x - font.text_width(value, size) / 2, origin.y),
        value,
        size,
        color,
    );
}

/// A shield filling `shape` (pixels): straight sides for the top third,
/// then curving in to a point.
fn fill_shield(painter: &mut Painter<'_>, shape: Rect, color: Rgba) {
    for row in 0..shape.height {
        let taper = (row * 1000 / shape.height.max(1) - 330).max(0) * 1000 / 670;
        let corner = if row == 0 { 2 } else { 0 };
        let width = shape.width * (1000 - taper * taper / 1000) / 1000 - corner;
        painter.fill_rounded_rect(
            Rect::new(shape.x + (shape.width - width) / 2, shape.y + row, width, 1),
            CornerRadii::all(0),
            color,
        );
    }
}

/// The adblock shield; outlined while its card is open.
fn draw_browser_shield(painter: &mut Painter<'_>, layout: Layout, open: bool) {
    let shape = layout.rect(BROWSER_SHIELD);
    fill_shield(painter, shape, BROWSER_ICON);
    if open {
        let line = layout.scale.logical(1).max(1);
        fill_shield(
            painter,
            Rect::new(
                shape.x + line,
                shape.y + line,
                shape.width - line * 2,
                shape.height - line * 3,
            ),
            BROWSER_PANEL,
        );
    }
}

/// The adblock card: a power button that turns blocking on and off, the
/// time it has saved and how many ads it has blocked.
fn draw_browser_adblock(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, off: bool) {
    let card = BROWSER_ADBLOCK;
    painter.fill_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(15)),
        BROWSER_PANEL,
    );
    let centre = card.x + card.width / 2;
    let white = Color::rgb(255, 255, 255);
    centred_line(painter, layout, font, centre, 77, "Adblocker", 11, white);
    let tone = if off {
        BROWSER_ICON
    } else {
        Rgba::opaque(0x1e, 0x96, 0xf0)
    };
    let power = BROWSER_ADBLOCK_POWER;
    let ring = Rect::new(
        power.x + 8,
        power.y + 11,
        power.width - 16,
        power.width - 16,
    );
    draw_ring(painter, layout, ring, 6, tone, BROWSER_PANEL);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(ring.x + ring.width / 2 - 8, ring.y - 2, 16, 14)),
        layout.radii(CornerRadii::all(0)),
        BROWSER_PANEL,
    );
    draw_bar(
        painter,
        layout,
        Point::new(power.x + power.width / 2, power.y + 18),
        (0, 1000),
        24,
        6,
        tone,
    );
    centred_line(painter, layout, font, centre, 150, "00:00", 15, white);
    centred_line(
        painter,
        layout,
        font,
        centre,
        190,
        "Blocked ads: 0",
        11,
        white,
    );
}

/// The browser, after the Figma "webbrowser" frames: full screen on dark
/// grey, a pill address bar (settings sliders, reload) beside the adblock
/// shield, shortcut tiles on a new tab, and a tab strip over an open page.
/// Pages come from the Linux guest as text.
fn draw_browser(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
) {
    let base = window_base_rect(DesktopApp::Browser);
    let web = crate::web::get();
    let now = crate::time::monotonic_nanoseconds();
    let native_fallback = !crate::svm::linux_ready();
    painter.fill_rounded_rect(
        Rect::new(0, 0, painter.frame_width(), painter.frame_height()),
        CornerRadii::all(0),
        Rgba::opaque(0x14, 0x14, 0x14),
    );
    let pill = BROWSER_PILL;
    let pill_radii = layout.radii(CornerRadii::all(13));
    painter.fill_rounded_rect(layout.rect(pill), pill_radii, BROWSER_PANEL);
    if web.busy() {
        let elapsed_ms = now.saturating_sub(web.started_ns) / 1_000_000;
        let progress = crate::loading::creeping_progress(elapsed_ms) as i32;
        painter.fill_rounded_rect(
            layout.rect(Rect::new(
                pill.x,
                pill.y,
                (pill.width * progress / 1000).max(26),
                pill.height,
            )),
            pill_radii,
            Rgba::new(64, 140, 205, 70),
        );
    }
    if state.url_active {
        painter.stroke_rounded_rect(
            layout.rect(pill),
            pill_radii,
            layout.scale.logical(1).max(1) as u8,
            Rgba::new(31, 108, 205, 230),
        );
    }
    let sliders = BROWSER_SLIDERS;
    for (row, knob) in [(3, sliders.right() - 5), (13, sliders.x + 5)] {
        draw_bar(
            painter,
            layout,
            Point::new(sliders.x + sliders.width / 2, sliders.y + row),
            (1000, 0),
            sliders.width,
            2,
            BROWSER_ICON,
        );
        draw_ring(
            painter,
            layout,
            Rect::new(knob - 3, sliders.y + row - 3, 6, 6),
            2,
            BROWSER_ICON,
            BROWSER_PANEL,
        );
    }
    let reload = BROWSER_RELOAD;
    let ring = Rect::new(reload.x + 5, reload.y + 5, 17, 17);
    draw_ring(painter, layout, ring, 3, BROWSER_ICON, BROWSER_PANEL);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(ring.x + 10, ring.y - 1, 8, 7)),
        layout.radii(CornerRadii::all(0)),
        BROWSER_PANEL,
    );
    draw_bar(
        painter,
        layout,
        Point::new(ring.x + 13, ring.y + 1),
        (0, 1000),
        7,
        3,
        BROWSER_ICON,
    );
    draw_bar(
        painter,
        layout,
        Point::new(ring.x + 11, ring.y + 3),
        (1000, 0),
        7,
        3,
        BROWSER_ICON,
    );
    let field = Rect::new(
        sliders.right() + 10,
        pill.y,
        reload.x - sliders.right() - 20,
        pill.height,
    );
    if state.url_active {
        let mut bar = [0u8; MAX_URL + 1];
        let shown = state.url_str().as_bytes();
        let visible = shown.len().min(48);
        bar[..visible].copy_from_slice(&shown[shown.len() - visible..]);
        bar[visible] = b'_';
        if let Ok(bar_text) = core::str::from_utf8(&bar[..visible + 1]) {
            text(
                painter,
                layout,
                ui_font,
                Point::new(field.x, pill.y + 10),
                bar_text,
                11,
                Color::rgb(255, 255, 255),
            );
        }
    } else {
        let host = match web.url() {
            "" => state.browser_host_str(),
            address => crate::web::host_of(address),
        };
        let (label, tone) = if host.is_empty() {
            ("Search or enter website name", Color::rgb(0x7b, 0x7b, 0x7b))
        } else {
            (host, Color::rgb(220, 220, 220))
        };
        centred_line(
            painter,
            layout,
            ui_font,
            field.x + field.width / 2,
            pill.y + 10,
            label,
            11,
            tone,
        );
    }
    draw_browser_shield(painter, layout, state.browser_shield_open);
    let page_open = if native_fallback {
        state.browser_phase != BrowserPhase::Editing
    } else {
        web.state != crate::web::WebState::Blank
    };
    if !page_open {
        for (index, (name, _)) in BROWSER_FAVORITES.iter().take(3).enumerate() {
            let tile = browser_tile_rect(index);
            painter.fill_rounded_rect(
                layout.rect(tile),
                layout.radii(CornerRadii::all(25)),
                BROWSER_PANEL,
            );
            centred_line(
                painter,
                layout,
                ui_font,
                tile.x + tile.width / 2,
                tile.y + tile.height / 2 - 6,
                name,
                11,
                Color::rgb(0x7b, 0x7b, 0x7b),
            );
        }
        if state.browser_shield_open {
            draw_browser_adblock(painter, layout, ui_font, state.adblock_off);
        }
        return;
    }
    let tab = BROWSER_TAB;
    painter.fill_rounded_rect(
        layout.rect(tab),
        layout.radii(CornerRadii::all(13)),
        BROWSER_PANEL,
    );
    let favicon = Rect::new(tab.x + 7, tab.y + 3, 26, 26);
    painter.fill_rounded_rect(
        layout.rect(favicon),
        layout.radii(CornerRadii::all(9)),
        Rgba::opaque(0x3c, 0x3c, 0x3c),
    );
    let host = match web.url() {
        "" => state.browser_host_str(),
        address => crate::web::host_of(address),
    };
    let host = host.strip_prefix("www.").unwrap_or(host);
    let mut title_len = host.len().min(11);
    while !host.is_char_boundary(title_len) {
        title_len -= 1;
    }
    if let Some(initial) = host.get(..1) {
        centered_text(
            painter,
            layout,
            ui_font,
            favicon,
            initial,
            11,
            Color::rgb(220, 220, 220),
        );
    }
    text(
        painter,
        layout,
        ui_font,
        Point::new(73, 67),
        &host[..title_len],
        11,
        Color::rgb(255, 255, 255),
    );
    for direction in [(707, 707), (707, -707)] {
        draw_bar(
            painter,
            layout,
            BROWSER_TAB_CLOSE,
            direction,
            16,
            3,
            BROWSER_MARK,
        );
    }
    for direction in [(1000, 0), (0, 1000)] {
        draw_bar(
            painter,
            layout,
            BROWSER_NEW_TAB,
            direction,
            16,
            3,
            BROWSER_MARK,
        );
    }
    let content = browser_content_rect(base);
    let card = layout.rect(content);
    painter.fill_rounded_rect(
        Rect::new(
            0,
            card.y,
            painter.frame_width(),
            painter.frame_height() - card.y,
        ),
        CornerRadii::all(0),
        Rgba::opaque(255, 255, 255),
    );
    let previous_clip = painter.clip();
    painter.set_clip(card);
    let dark = Color::rgb(28, 34, 40);
    let muted = Color::rgb(112, 122, 132);
    match web.state {
        _ if native_fallback => {
            draw_browser_legacy_body(painter, layout, ui_font, mono_font, state);
        }
        crate::web::WebState::Blank => {}
        crate::web::WebState::Starting | crate::web::WebState::Loading => {
            let (title, note) = if web.state == crate::web::WebState::Starting {
                (
                    "Starting the browser...",
                    "The first page takes about a minute; later pages are quick.",
                )
            } else {
                ("Loading...", crate::web::host_of(web.url()))
            };
            centered_text(
                painter,
                layout,
                ui_font,
                Rect::new(content.x, content.y + 96, content.width, 24),
                title,
                17,
                dark,
            );
            centered_text(
                painter,
                layout,
                ui_font,
                Rect::new(content.x, content.y + 124, content.width, 20),
                note,
                12,
                muted,
            );
            // A soft indeterminate bar.
            let track = Rect::new(content.x + content.width / 2 - 90, content.y + 158, 180, 4);
            painter.fill_rounded_rect(
                layout.rect(track),
                layout.radii(CornerRadii::all(2)),
                Rgba::new(150, 160, 170, 70),
            );
            let phase = (now / 1_000_000 % 1400) as i32;
            let head = track.x + (track.width + 60) * phase / 1400 - 60;
            let left = head.max(track.x);
            let right = (head + 60).min(track.right());
            if right > left {
                painter.fill_rounded_rect(
                    layout.rect(Rect::new(left, track.y, right - left, track.height)),
                    layout.radii(CornerRadii::all(2)),
                    Rgba::opaque(64, 140, 205),
                );
            }
        }
        crate::web::WebState::Loaded | crate::web::WebState::Failed => {
            let px = layout.scale.logical(11);
            let char_width = mono_font.text_width("M", px).max(1);
            BROWSER_CHAR_W_MILLI.store(
                (char_width as i64 * 1_000_000 / layout.scale.logical(1000).max(1) as i64) as u32,
                core::sync::atomic::Ordering::Relaxed,
            );
            let origin_x = card.x + layout.scale.logical(12);
            let mut y = card.y + layout.scale.logical(8);
            let failed = web.state == crate::web::WebState::Failed;
            if failed {
                text(
                    painter,
                    layout,
                    ui_font,
                    Point::new(content.x + 12, content.y + 10),
                    "The page could not be opened",
                    14,
                    Color::rgb(178, 52, 40),
                );
                y += layout.scale.logical(26);
            }
            for row in 0..BROWSER_VISIBLE_LINES {
                let line = web.line(web.scroll + row);
                draw_page_line(
                    painter,
                    mono_font,
                    Point::new(origin_x, y),
                    line,
                    px,
                    char_width,
                    dark,
                    Color::rgb(31, 108, 205),
                );
                y += layout.scale.logical(BROWSER_LINE_HEIGHT);
            }
            // A thin overlay scrollbar.
            let total = web.line_count();
            if total > BROWSER_VISIBLE_LINES {
                let track = Rect::new(content.right() - 8, content.y + 10, 4, content.height - 20);
                let thumb_h = (track.height * BROWSER_VISIBLE_LINES as i32 / total as i32).max(24);
                let travel = track.height - thumb_h;
                let max_scroll = (total - BROWSER_VISIBLE_LINES).max(1) as i32;
                let thumb_y = track.y + travel * web.scroll as i32 / max_scroll;
                painter.fill_rounded_rect(
                    layout.rect(Rect::new(track.x, thumb_y, track.width, thumb_h)),
                    layout.radii(CornerRadii::all(2)),
                    Rgba::new(90, 100, 110, 150),
                );
            }
        }
    }
    painter.set_clip(previous_clip);
    if state.browser_shield_open {
        draw_browser_adblock(painter, layout, ui_font, state.adblock_off);
    }
}

/// Converts a physical x back to logical units (for icon placement).
fn pixel_to_logical(layout: Layout, physical_x: i32) -> i32 {
    let per_thousand = layout.scale.logical(1000).max(1) as i64;
    ((physical_x - layout.offset.x) as i64 * 1000 / per_thousand) as i32
}

/// A rectangle of the Figma App Store frame (1243x751) placed in the window.
fn store_fig(base: Rect, x: i32, y: i32, width: i32, height: i32) -> Rect {
    let (w, h) = (base.width.max(1), base.height.max(1));
    Rect::new(
        base.x + x * w / 1243,
        base.y + y * h / 751,
        width * w / 1243,
        height * h / 751,
    )
}

/// Moved left of the design's spot so the window buttons have room.
fn store_search_rect(base: Rect) -> Rect {
    store_fig(base, 860, 28, 206, 43)
}

fn store_sidebar_rect(base: Rect) -> Rect {
    store_fig(base, 20, 28, 270, 695)
}

/// One of the sidebar's lists (Trending, Popular, New, Updated).
fn store_tab_rect(base: Rect, slot: usize) -> Rect {
    store_fig(base, 38, 64 + slot as i32 * 98, 234, 66)
}

fn store_installed_rect(base: Rect) -> Rect {
    store_fig(base, 42, 560, 226, 64)
}

fn store_command_button(base: Rect) -> Rect {
    store_fig(base, 42, 645, 226, 48)
}

fn store_command_box(base: Rect) -> Rect {
    store_fig(base, 334, 282, 585, 187)
}

fn store_cell_rect(base: Rect, column: usize, row: usize) -> Rect {
    store_fig(
        base,
        387 + column as i32 * 430,
        114 + row as i32 * 150,
        304,
        124,
    )
}

/// The Get / Open / Update button on a card.
fn store_card_button(cell: Rect) -> Rect {
    Rect::new(
        cell.x + cell.width * 142 / 304,
        cell.y + cell.height * 81 / 124,
        cell.width * 63 / 304,
        cell.height * 27 / 124,
    )
}

fn store_back_rect(base: Rect) -> Rect {
    Rect::new(base.x + 18, base.y + 36, 70, 18)
}

fn store_get_rect(base: Rect) -> Rect {
    Rect::new(base.x + 98, base.y + 104, 90, 24)
}

fn store_group_rect(base: Rect) -> Rect {
    Rect::new(base.x + base.width - 292, base.y + 58, 270, 66)
}

fn store_about_rect(base: Rect) -> Rect {
    Rect::new(
        base.x + 22,
        base.y + 142,
        base.width / 2 - 46,
        base.height - 160,
    )
}

fn store_similar_panel(base: Rect) -> Rect {
    Rect::new(
        base.x + base.width / 2 - 10,
        base.y + 142,
        base.width / 2 - 12,
        base.height - 160,
    )
}

fn store_similar_rect(base: Rect, slot: usize) -> Rect {
    let panel = store_similar_panel(base);
    let across = (panel.width - 16) / 2;
    let down = (panel.height - 44) / 2;
    Rect::new(
        panel.x + 10 + (slot % 2) as i32 * across,
        panel.y + 36 + (slot / 2) as i32 * down,
        across - 2,
        58,
    )
}

/// The first `count` bytes of an ASCII string.
fn clip_text(value: &str, count: usize) -> &str {
    value.get(..count.min(value.len())).unwrap_or(value)
}

/// Draws `value` wrapped to `width_chars` columns; returns the lines used.
#[allow(clippy::too_many_arguments)]
fn draw_wrapped(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    origin: Point,
    width_chars: usize,
    max_lines: usize,
    value: &str,
    height: i32,
    color: Color,
) -> usize {
    let mut rest = value;
    let mut lines = 0;
    while !rest.is_empty() && lines < max_lines {
        let mut cut = rest.len().min(width_chars);
        if cut < rest.len()
            && let Some(space) = rest[..cut].rfind(' ')
        {
            cut = space;
        }
        let (line, tail) = rest.split_at(cut);
        text(
            painter,
            layout,
            font,
            Point::new(origin.x, origin.y + lines as i32 * (height + 4)),
            line,
            height,
            color,
        );
        lines += 1;
        rest = tail.trim_start();
    }
    lines
}

/// A rounded app icon: a coloured tile with the app's initial.
fn draw_store_icon(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    name: &str,
    seed: usize,
) {
    if let Some(icon) = crate::store::icon_for_name(name) {
        let physical = layout.rect(bounds);
        painter.draw_rgba_scaled(
            physical,
            icon,
            crate::store::ICON_SIZE,
            crate::store::ICON_SIZE,
        );
        return;
    }
    painter.fill_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(bounds.width / 4)),
        tile_color(seed),
    );
    if let Some(initial) = name.get(..1) {
        centered_text(
            painter,
            layout,
            font,
            bounds,
            initial,
            bounds.height * 2 / 5,
            Color::rgb(255, 255, 255),
        );
    }
}

/// The app store (the Figma design): a sidebar of lists, a 2 x 4 grid of
/// app cards and the package-manager box; a page per app with Get, size,
/// age rating and similar apps.
fn draw_store(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    _mono_font: RasterFont,
    _state: &DesktopState,
) {
    use crate::store::{CATALOG, StoreTab};
    let base = window_base_rect(DesktopApp::Store);
    let store = crate::store::get();
    let ink = Color::rgb(255, 255, 255);
    let muted = Color::rgb(140, 140, 140);
    let link = Color::rgb(110, 175, 255);
    let accent = Rgba::opaque(30, 144, 255);
    let (glass_ink, glass_muted) = (ink, muted);
    let card = Rgba::opaque(38, 38, 38);
    let pill = Rgba::opaque(60, 60, 60);
    let edge = Rgba::new(255, 255, 255, 28);
    let running = crate::svm::linux_agent_ready();
    let stroke = layout.scale.logical(1).max(1) as u8;
    let fitted = |value: &str, size: i32, width: i32| {
        fitted_text(
            ui_font,
            value,
            layout.scale.logical(size),
            layout.scale.logical(width),
        )
    };

    if let Some(index) = store.detail {
        let entry = &CATALOG[index];
        text(
            painter,
            layout,
            ui_font,
            Point::new(base.x + 22, base.y + 38),
            "< Store",
            12,
            link,
        );
        draw_store_icon(
            painter,
            layout,
            ui_font,
            Rect::new(base.x + 22, base.y + 58, 64, 64),
            entry.name,
            index,
        );
        text(
            painter,
            layout,
            ui_font,
            Point::new(base.x + 98, base.y + 58),
            entry.name,
            20,
            glass_ink,
        );
        if entry.verified {
            let name_width = ui_font.text_width(entry.name, layout.scale.logical(20));
            let badge_x = base.x + 98 + pixel_to_logical(layout, layout.offset.x + name_width) + 8;
            let badge = Rect::new(badge_x, base.y + 62, 16, 16);
            draw_store_badge(painter, layout, badge);
        }
        text(
            painter,
            layout,
            ui_font,
            Point::new(base.x + 98, base.y + 84),
            entry.blurb,
            12,
            glass_muted,
        );
        let installing = store.installing == Some(index);
        let have = store.installed_index(entry).is_some();
        let get = store_get_rect(base);
        let (label, fill, tone) = if have {
            ("Open", accent, Color::rgb(255, 255, 255))
        } else if installing {
            ("Installing", Rgba::opaque(60, 60, 60), link)
        } else {
            ("Get", accent, Color::rgb(255, 255, 255))
        };
        painter.fill_rounded_rect(layout.rect(get), layout.radii(CornerRadii::all(12)), fill);
        centered_text(painter, layout, ui_font, get, label, 12, tone);
        // Size / age rating group.
        let group = store_group_rect(base);
        painter.fill_rounded_rect(layout.rect(group), layout.radii(CornerRadii::all(30)), card);
        painter.stroke_rounded_rect(
            layout.rect(group),
            layout.radii(CornerRadii::all(30)),
            stroke,
            edge,
        );
        for (slot, (title, value)) in [("Size", entry.size), ("Age Rating", entry.age)]
            .into_iter()
            .enumerate()
        {
            let column = Rect::new(group.x + 14 + slot as i32 * 122, group.y + 8, 114, 18);
            centered_text(painter, layout, ui_font, column, title, 12, ink);
            let value_pill = Rect::new(column.x + 12, group.y + 32, 90, 22);
            painter.fill_rounded_rect(
                layout.rect(value_pill),
                layout.radii(CornerRadii::all(11)),
                pill,
            );
            centered_text(painter, layout, ui_font, value_pill, value, 12, ink);
        }
        // Longer description.
        let about = store_about_rect(base);
        painter.fill_rounded_rect(layout.rect(about), layout.radii(CornerRadii::all(18)), card);
        painter.stroke_rounded_rect(
            layout.rect(about),
            layout.radii(CornerRadii::all(18)),
            stroke,
            edge,
        );
        let used = draw_wrapped(
            painter,
            layout,
            ui_font,
            Point::new(about.x + 16, about.y + 14),
            (about.width * 36 / 250).max(20) as usize,
            7,
            entry.long,
            11,
            ink,
        );
        let mut y = about.y + 14 + used as i32 * 15 + 8;
        for (label, value) in [("Category", entry.category), ("From", entry.origin())] {
            text(
                painter,
                layout,
                ui_font,
                Point::new(about.x + 16, y),
                label,
                10,
                muted,
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(about.x + 76, y),
                clip_text(value, 28),
                10,
                ink,
            );
            y += 15;
        }
        // Similar apps.
        let similar = store_similar_panel(base);
        painter.fill_rounded_rect(
            layout.rect(similar),
            layout.radii(CornerRadii::all(24)),
            card,
        );
        painter.stroke_rounded_rect(
            layout.rect(similar),
            layout.radii(CornerRadii::all(24)),
            stroke,
            edge,
        );
        centered_text(
            painter,
            layout,
            ui_font,
            Rect::new(similar.x, similar.y + 8, similar.width, 20),
            "Similar Apps",
            13,
            ink,
        );
        for (slot, other) in store.similar(index).into_iter().enumerate() {
            let Some(entry) = CATALOG.get(other) else {
                continue;
            };
            let cell = store_similar_rect(base, slot);
            draw_store_icon(
                painter,
                layout,
                ui_font,
                Rect::new(cell.x + 2, cell.y + 6, 44, 44),
                entry.name,
                other,
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(cell.x + 52, cell.y + 12),
                fitted(entry.name, 11, cell.width - 54).as_str(),
                11,
                ink,
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(cell.x + 52, cell.y + 28),
                fitted(entry.blurb, 9, cell.width - 54).as_str(),
                9,
                muted,
            );
        }
        draw_store_status(
            painter,
            layout,
            ui_font,
            base,
            store.install,
            glass_muted,
            false,
        );
        return;
    }

    // Text sizes follow the window (it is drawn for 370 units tall).
    let size = |figma: i32| (figma * base.height / 370).max(6);
    let white = Color::rgb(255, 255, 255);
    let dim = Color::rgb(165, 165, 165);

    // Sidebar: the lists, Installed apps and the package-manager button.
    let sidebar = store_sidebar_rect(base);
    let sidebar_radius = CornerRadii::all(sidebar.width / 7);
    painter.fill_rounded_rect(
        layout.rect(sidebar),
        layout.radii(sidebar_radius),
        Rgba::opaque(15, 15, 15),
    );
    painter.stroke_rounded_rect(
        layout.rect(sidebar),
        layout.radii(sidebar_radius),
        stroke,
        Rgba::new(255, 255, 255, 30),
    );
    for (slot, tab) in StoreTab::SIDEBAR.into_iter().enumerate() {
        let row = store_tab_rect(base, slot);
        let chosen = store.tab == tab;
        let hover = hover_amount(5, 100 + slot);
        if chosen || hover > 0 {
            let alpha = if chosen {
                22
            } else {
                (hover * 14 / 1_000) as u8
            };
            painter.fill_rounded_rect(
                layout.rect(row),
                layout.radii(CornerRadii::all(row.height / 2)),
                Rgba::new(255, 255, 255, alpha),
            );
        }
        let side = row.height * 50 / 66;
        let icon = Rect::new(
            row.x + row.height / 6,
            row.y + (row.height - side) / 2,
            side,
            side,
        );
        painter.draw_rgba_scaled(
            layout.rect(icon),
            desktop_icon(34 + slot),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        let label = size(14);
        text(
            painter,
            layout,
            ui_font,
            Point::new(
                icon.right() + side / 3,
                row.y + (row.height - label) / 2 - 1,
            ),
            tab.title(),
            label,
            if chosen { white } else { dim },
        );
    }
    let installed = store_installed_rect(base);
    if store.tab == StoreTab::Installed || hover_amount(5, 104) > 0 {
        painter.fill_rounded_rect(
            layout.rect(installed),
            layout.radii(CornerRadii::all(installed.height / 2)),
            Rgba::new(255, 255, 255, 18),
        );
    }
    centered_text(
        painter,
        layout,
        ui_font,
        installed,
        "Installed apps",
        size(14),
        if store.tab == StoreTab::Installed {
            white
        } else {
            dim
        },
    );
    let button = store_command_button(base);
    painter.fill_rounded_rect(
        layout.rect(button),
        layout.radii(CornerRadii::all(button.height / 2)),
        if hover_amount(5, 105) > 0 {
            Rgba::opaque(44, 44, 44)
        } else {
            Rgba::opaque(30, 30, 30)
        },
    );
    centered_text(
        painter,
        layout,
        ui_font,
        button,
        fitted("Install via Packet Manager", size(8), button.width - 10).as_str(),
        size(8),
        white,
    );

    // Header: title, status and the search pill.
    let title = store_fig(base, 406, 40, 300, 40);
    text(
        painter,
        layout,
        ui_font,
        Point::new(title.x, title.y),
        "Apps",
        size(17),
        white,
    );
    draw_store_status(
        painter,
        layout,
        ui_font,
        base,
        store.install,
        glass_muted,
        !running,
    );
    let search = store_search_rect(base);
    painter.fill_rounded_rect(
        layout.rect(search),
        layout.radii(CornerRadii::all(search.height / 2)),
        Rgba::opaque(217, 217, 217),
    );
    let query = store.query();
    let typed = size(9);
    let search_text = Point::new(
        search.x + search.width * 31 / 206,
        search.y + (search.height - typed) / 2 - 1,
    );
    if query.is_empty() {
        text(
            painter,
            layout,
            ui_font,
            search_text,
            "Search",
            typed,
            Color::rgb(128, 128, 128),
        );
    } else {
        text(
            painter,
            layout,
            ui_font,
            search_text,
            fitted(query, typed, search.width * 160 / 206).as_str(),
            typed,
            Color::rgb(20, 20, 20),
        );
    }

    let content = store_fig(base, 387, 114, 734, 574);
    let shown = store.shown();
    let message = if store.tab == StoreTab::Installed && !running {
        Some((
            "Your apps are starting",
            "They show up here in a minute or so.",
        ))
    } else if shown == 0 && !query.is_empty() {
        Some(("No apps match your search", ""))
    } else if shown == 0 && store.tab == StoreTab::Updated {
        Some((
            "Nothing from the store installed yet",
            "Apps you Get show up here; Update gets their newest version.",
        ))
    } else if shown == 0 {
        Some(("No apps found yet", ""))
    } else {
        None
    };
    if let Some((headline, detail)) = message {
        centered_text(
            painter,
            layout,
            ui_font,
            Rect::new(content.x, content.y + content.height / 3, content.width, 24),
            headline,
            size(15),
            white,
        );
        centered_text(
            painter,
            layout,
            ui_font,
            Rect::new(
                content.x,
                content.y + content.height / 3 + 28,
                content.width,
                20,
            ),
            detail,
            size(10),
            dim,
        );
    } else {
        draw_store_cards(painter, layout, ui_font, _state, base);
    }
    if store.command_open {
        draw_store_command(painter, layout, ui_font, base);
    }
}

/// The 2 x 4 app cards of the current list.
fn draw_store_cards(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    state: &DesktopState,
    base: Rect,
) {
    use crate::store::{CATALOG, GRID_COLUMNS, GRID_ROWS, InstallState, StoreTab};
    let store = crate::store::get();
    let size = |figma: i32| (figma * base.height / 370).max(6);
    // The cards cascade in whenever the list, the page or the search changes.
    let view = (store.tab as i32) << 24
        ^ (store.scroll as i32) << 16
        ^ store.query().bytes().fold(0x811c_9dc5u32, |hash, byte| {
            (hash ^ byte as u32).wrapping_mul(0x0100_0193)
        }) as i32
            & 0xffff;
    let arriving = motion::entrance(
        motion::tween_key(8, 0),
        view ^ state.window_launch_at_ns as i32,
        crate::time::monotonic_nanoseconds(),
    );
    for slot in 0..GRID_COLUMNS * GRID_ROWS {
        let (column, row) = (slot % GRID_COLUMNS, slot / GRID_COLUMNS);
        let position = (store.scroll + row) * GRID_COLUMNS + column;
        let Some(index) = store.shown_index(position) else {
            break;
        };
        let shown = motion::stagger(arriving, slot);
        if shown == 0 {
            continue;
        }
        let mut cell = store_cell_rect(base, column, row);
        cell.y += (1_000 - shown) * 14 / 1_000;
        let lift = hover_amount(5, slot);
        let level = 38 + (lift * 14 / 1_000) as u8;
        let selected = position == store.selected && !store.query().is_empty();
        let radius = CornerRadii::all(cell.height * 45 / 124);
        painter.fill_rounded_rect(
            layout.rect(cell),
            layout.radii(radius),
            if selected {
                Rgba::opaque(58, 58, 58)
            } else {
                Rgba::opaque(level, level, level)
            },
        );
        let (name, sub, verified, button) = match store.tab {
            StoreTab::Installed => {
                let app = store.app(index);
                (
                    app.map_or("", |app| app.name_str()),
                    app.map_or("", |app| app.category_str()),
                    false,
                    "Open",
                )
            }
            tab => {
                let entry = &CATALOG[index];
                let label = if store.installing == Some(index)
                    && store.install == InstallState::Installing
                {
                    "..."
                } else if tab == StoreTab::Updated {
                    "Update"
                } else if store.installed_index(entry).is_some() {
                    "Open"
                } else {
                    "Get"
                };
                (entry.name, entry.blurb, entry.verified, label)
            }
        };
        let side = cell.height * 104 / 124;
        draw_store_icon(
            painter,
            layout,
            ui_font,
            Rect::new(
                cell.x + cell.width * 9 / 304,
                cell.y + cell.height * 10 / 124,
                side,
                side,
            ),
            name,
            index + name.len(),
        );
        let left = cell.x + cell.width * 135 / 304;
        let room = cell.right() - left - cell.height / 3;
        let name_size = size(11);
        let badge = if verified { name_size + 4 } else { 0 };
        let shown_name = fitted_text(
            ui_font,
            name,
            layout.scale.logical(name_size),
            layout.scale.logical(room - badge),
        );
        let name_y = cell.y + cell.height * 20 / 124;
        text(
            painter,
            layout,
            ui_font,
            Point::new(left, name_y),
            shown_name.as_str(),
            name_size,
            Color::rgb(255, 255, 255),
        );
        if verified {
            let width = ui_font.text_width(shown_name.as_str(), layout.scale.logical(name_size));
            let x = left + pixel_to_logical(layout, layout.offset.x + width) + 4;
            draw_store_badge(painter, layout, Rect::new(x, name_y, name_size, name_size));
        }
        let sub_size = size(8);
        text(
            painter,
            layout,
            ui_font,
            Point::new(left, cell.y + cell.height * 46 / 124),
            fitted_text(
                ui_font,
                sub,
                layout.scale.logical(sub_size),
                layout.scale.logical(room),
            )
            .as_str(),
            sub_size,
            Color::rgb(140, 140, 140),
        );
        let get = store_card_button(cell);
        let pressed = press_amount(5, slot) > 0;
        painter.fill_rounded_rect(
            layout.rect(get),
            layout.radii(CornerRadii::all(get.height / 2)),
            if pressed {
                Rgba::opaque(20, 115, 215)
            } else {
                Rgba::opaque(30, 144, 255)
            },
        );
        centered_text(
            painter,
            layout,
            ui_font,
            get,
            button,
            size(7),
            Color::rgb(255, 255, 255),
        );
    }
}

/// The verified mark from the design (white seal, see-through tick).
fn draw_store_badge(painter: &mut Painter<'_>, layout: Layout, bounds: Rect) {
    painter.draw_rgba_scaled(
        layout.rect(bounds),
        desktop_icon(38),
        DESKTOP_ICON_SIZE,
        DESKTOP_ICON_SIZE,
    );
}

/// "Install via Packet Manager": the store blurs behind a black box where
/// a command is typed; Enter runs it in the Linux terminal.
fn draw_store_command(painter: &mut Painter<'_>, layout: Layout, ui_font: RasterFont, base: Rect) {
    let store = crate::store::get();
    let size = |figma: i32| (figma * base.height / 370).max(6);
    let radii = CornerRadii::all(26);
    painter.frosted_rounded_rect_stepped(
        layout.rect(base),
        layout.radii(radii),
        FrostStyle {
            blur_radius: 22,
            tint: Rgba::new(0, 0, 0, 70),
            ..window_style()
        },
        0xaec5_0077,
        3,
    );
    painter.fill_rounded_rect(
        layout.rect(base),
        layout.radii(radii),
        Rgba::new(0, 0, 0, 90),
    );
    let card = store_command_box(base);
    let card_radii = CornerRadii::all(card.height * 45 / 187);
    painter.fill_rounded_rect(
        layout.rect(card),
        layout.radii(card_radii),
        Rgba::opaque(5, 5, 5),
    );
    painter.stroke_rounded_rect(
        layout.rect(card),
        layout.radii(card_radii),
        layout.scale.logical(1).max(1) as u8,
        Rgba::new(255, 255, 255, 215),
    );
    centered_text(
        painter,
        layout,
        ui_font,
        Rect::new(
            card.x,
            card.y + card.height * 22 / 187,
            card.width,
            size(9) + 4,
        ),
        "Type or paste your download command",
        size(9),
        Color::rgb(128, 128, 128),
    );
    let typed = size(10);
    let left = card.x + card.width * 33 / 585;
    let top = card.y + card.height * 60 / 187;
    let per_line = ((card.width - 2 * (left - card.x)) * 2 / typed.max(1)).max(10) as usize;
    let command = store.command();
    let lines = draw_wrapped(
        painter,
        layout,
        ui_font,
        Point::new(left, top),
        per_line,
        3,
        command,
        typed,
        Color::rgb(235, 235, 235),
    )
    .max(1);
    // Caret after the last character, blinking like the terminal's.
    let line_y = top + (lines as i32 - 1) * (typed + 4);
    let caret_x =
        left + pixel_to_logical(
            layout,
            layout.offset.x
                + ui_font.text_width(
                    last_wrapped_line(command, per_line),
                    layout.scale.logical(typed),
                ),
        ) + if command.is_empty() { 0 } else { 2 };
    if (crate::time::monotonic_nanoseconds() / 530_000_000).is_multiple_of(2) {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(caret_x, line_y, 1.max(typed / 8), typed + 2)),
            layout.radii(CornerRadii::all(0)),
            Rgba::opaque(40, 220, 90),
        );
    }
    centered_text(
        painter,
        layout,
        ui_font,
        Rect::new(
            card.x,
            card.bottom() - card.height * 40 / 187,
            card.width,
            size(7) + 4,
        ),
        "Enter runs it in the AerDeb Terminal  -  Esc closes",
        size(7),
        Color::rgb(105, 105, 105),
    );
}

/// The text of the line `draw_wrapped` would put last.
fn last_wrapped_line(value: &str, width_chars: usize) -> &str {
    let mut rest = value;
    let mut line = "";
    while !rest.is_empty() {
        let mut cut = rest.len().min(width_chars);
        if cut < rest.len()
            && let Some(space) = rest[..cut].rfind(' ')
        {
            cut = space;
        }
        let (head, tail) = rest.split_at(cut);
        line = head;
        rest = tail.trim_start();
    }
    line
}

/// The one-line install status at the top right of the store.
fn draw_store_status(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    base: Rect,
    install: crate::store::InstallState,
    muted: Color,
    linux_off: bool,
) {
    use crate::store::InstallState;
    let mut progress: shell::Text<40> = shell::Text::new();
    let message = match install {
        InstallState::Installing => {
            let _ = write!(progress, "Installing... {}%", crate::store::get().percent());
            progress.as_str()
        }
        InstallState::Done => "Done - see it under Installed",
        InstallState::Failed => "Not installed - see the notification",
        InstallState::Idle if linux_off => "Linux is off - Get starts it",
        InstallState::Idle => "",
    };
    text(
        painter,
        layout,
        ui_font,
        Point::new(
            store_fig(base, 500, 52, 0, 0).x,
            store_fig(base, 500, 52, 0, 0).y,
        ),
        message,
        (8 * base.height / 370).max(6),
        muted,
    );
}

fn draw_browser_legacy_body(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
) {
    let _ = state.url_active;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(133, 125, 9, 9)),
        layout.radii(CornerRadii::all(5)),
        browser_phase_dot(state.browser_phase),
    );
    let mut status: shell::Text<96> = shell::Text::new();
    if state.browser_phase == BrowserPhase::Loaded {
        let _ = write!(
            status,
            "{}  -  HTTP {}  -  {} bytes",
            browser_phase_headline(state.browser_phase),
            state.browser_http_status,
            state.browser_http_bytes
        );
    } else {
        let _ = write!(status, "{}", browser_phase_headline(state.browser_phase));
    }
    text(
        painter,
        layout,
        ui_font,
        Point::new(149, 121),
        status.as_str(),
        14,
        Color::rgb(15, 49, 61),
    );
    let card = Rect::new(132, 140, 493, 158);
    let card_fill = if browser_phase_is_error(state.browser_phase) {
        Rgba::new(255, 244, 242, 235)
    } else {
        Rgba::new(252, 253, 254, 235)
    };
    painter.fill_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(14)),
        card_fill,
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(card.x, card.y, 5, card.height)),
        layout.radii(CornerRadii::new(14, 0, 0, 14)),
        browser_phase_dot(state.browser_phase),
    );
    painter.stroke_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(14)),
        layout.scale.logical(1).max(1) as u8,
        Rgba::new(120, 140, 148, 90),
    );
    let clip = layout.rect(card);
    let previous_clip = painter.clip();
    painter.set_clip(clip);
    let title = core::str::from_utf8(&state.browser_title[..state.browser_title_len]).unwrap_or("");
    let body_top = if title.is_empty() {
        card.y + 16
    } else {
        text(
            painter,
            layout,
            ui_font,
            Point::new(card.x + 16, card.y + 14),
            title,
            16,
            Color::rgb(17, 49, 59),
        );
        card.y + 42
    };
    if state.browser_phase == BrowserPhase::Loaded {
        let char_width = mono_font.text_width("M", layout.scale.logical(11)).max(1);
        let margin = layout.scale.logical(32);
        let chars_per_line = ((clip.width - margin).max(char_width) / char_width).max(4) as usize;
        let mut lines: [&str; 8] = [""; 8];
        let count = wrap_monospace(state.browser_body.as_str(), chars_per_line, &mut lines);
        if count == 0 {
            text(
                painter,
                layout,
                mono_font,
                Point::new(card.x + 16, body_top),
                "(no readable text on this page)",
                12,
                Color::rgb(90, 106, 112),
            );
        } else {
            for (row, line) in lines[..count].iter().enumerate() {
                text(
                    painter,
                    layout,
                    mono_font,
                    Point::new(card.x + 16, body_top + row as i32 * 16),
                    line,
                    12,
                    Color::rgb(38, 71, 80),
                );
            }
        }
    } else {
        text(
            painter,
            layout,
            mono_font,
            Point::new(card.x + 16, body_top),
            browser_phase_detail(state.browser_phase),
            12,
            if browser_phase_is_error(state.browser_phase) {
                Color::rgb(150, 60, 50)
            } else {
                Color::rgb(90, 106, 112)
            },
        );
    }
    painter.set_clip(previous_clip);
    let mut trail: shell::Text<256> = shell::Text::new();
    let _ = write!(
        trail,
        "{}{}  -  {}.{}.{}.{}",
        state.browser_host_str(),
        state.browser_path_str(),
        state.browser_address[0],
        state.browser_address[1],
        state.browser_address[2],
        state.browser_address[3]
    );
    text(
        painter,
        layout,
        mono_font,
        Point::new(133, 306),
        trail.as_str(),
        10,
        Color::rgb(70, 90, 98),
    );
}

fn small_button(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    label: &str,
) {
    painter.fill_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(8)),
        Rgba::new(223, 242, 251, 170),
    );
    painter.stroke_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(8)),
        layout.scale.logical(1).max(1) as u8,
        Rgba::new(120, 140, 148, 110),
    );
    centered_text(
        painter,
        layout,
        font,
        bounds,
        label,
        12,
        Color::rgb(15, 49, 61),
    );
}

fn format_bytes(size: u64, out: &mut shell::Text<24>) {
    if size < 1024 {
        let _ = write!(out, "{size} B");
    } else if size < 1024 * 1024 {
        let _ = write!(out, "{} KB", size / 1024);
    } else {
        let _ = write!(out, "{} MB", size / (1024 * 1024));
    }
}

/// A picture: a framed landscape, flat like the desktop's picture icons.
fn draw_picture_icon(painter: &mut Painter<'_>, layout: Layout, frame: Rect) {
    let corners = layout.radii(CornerRadii::all(2));
    painter.fill_rounded_rect(layout.rect(frame), corners, Rgba::new(255, 255, 255, 235));
    painter.stroke_rounded_rect(
        layout.rect(frame),
        corners,
        layout.scale.logical(1).max(1) as u8,
        Rgba::new(128, 128, 128, 255),
    );
    let inner = Rect::new(frame.x + 2, frame.y + 2, frame.width - 4, frame.height - 4);
    let sun = (inner.height / 3).max(2);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(inner.right() - sun - 1, inner.y + 1, sun, sun)),
        layout.radii(CornerRadii::all(sun / 2)),
        Rgba::new(128, 128, 128, 255),
    );
    const STEPS: i32 = 4;
    let peak = inner.x + inner.width * 2 / 5;
    let step_height = ((inner.height * 3 / 5) / STEPS).max(1);
    for step in 0..STEPS {
        let half = (inner.width * 2 / 5) * (STEPS - step) / STEPS;
        let y = inner.bottom() - step_height * (step + 1);
        painter.fill_rounded_rect(
            layout.rect(Rect::new(peak - half, y, half * 2, step_height)),
            layout.radii(CornerRadii::all(0)),
            Rgba::new(40, 40, 40, 255),
        );
    }
}

fn draw_entry_icon(
    painter: &mut Painter<'_>,
    layout: Layout,
    origin: Point,
    is_dir: bool,
    picture: bool,
) {
    if picture && !is_dir {
        draw_picture_icon(painter, layout, Rect::new(origin.x, origin.y + 1, 15, 12));
        return;
    }
    if is_dir {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(origin.x, origin.y, 15, 12)),
            layout.radii(CornerRadii::new(2, 4, 4, 4)),
            Rgba::new(76, 163, 224, 230),
        );
    } else {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(origin.x + 2, origin.y, 11, 14)),
            layout.radii(CornerRadii::all(2)),
            Rgba::new(150, 170, 178, 220),
        );
    }
}

/// A file in Files: a small picture for photos, else a page with the tag of
/// its kind.
fn draw_file_icon(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    origin: Point,
    name: &str,
) {
    if wallpaper::is_picture(name) {
        draw_picture_icon(painter, layout, Rect::new(origin.x + 1, origin.y, 24, 19));
        return;
    }
    let page = layout.rect(Rect::new(origin.x + 2, origin.y - 4, 22, 27));
    let radii = layout.radii(CornerRadii::all(3));
    painter.fill_rounded_rect(page, radii, Rgba::new(255, 255, 255, 235));
    painter.stroke_rounded_rect(
        page,
        radii,
        layout.scale.logical(1).max(1) as u8,
        Rgba::new(150, 170, 178, 220),
    );
    let tag = opener::tag_of(name);
    for row in 0..if tag.is_some() { 2 } else { 4 } {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(origin.x + 6, origin.y + row * 5, 14, 2)),
            layout.radii(CornerRadii::all(1)),
            Rgba::new(160, 178, 186, 220),
        );
    }
    if let Some((label, colour)) = tag {
        let bounds = Rect::new(origin.x - 1, origin.y + 10, 28, 10);
        painter.fill_rounded_rect(
            layout.rect(bounds),
            layout.radii(CornerRadii::all(3)),
            colour,
        );
        centered_text(
            painter,
            layout,
            ui_font,
            bounds,
            label.as_str(),
            8,
            Color::rgb(255, 255, 255),
        );
    }
}

/// The Files window as designed: a header with back, path and search, a
/// sidebar of places, the item grid and a bottom bar (logical units).
struct FilesLayout {
    back: Rect,
    path: Rect,
    search: Rect,
    grid: Rect,
    status: Rect,
    buttons: [Rect; 4],
}

const FILES_HEADER: i32 = 44;
const FILES_SIDEBAR: i32 = 112;
/// What a dragged item would go into.
const DROP_LIGHT: Rgba = Rgba::new(0, 157, 255, 120);
const FILES_BUTTONS: [&str; 4] = ["New folder", "New file", "Rename", "Delete"];

fn files_layout(outer: Rect) -> FilesLayout {
    let top = outer.y + 11;
    let search = Rect::new(outer.right() - 96 - 136, top, 136, 22);
    let back = Rect::new(outer.x + 14, top, 28, 22);
    let path = Rect::new(
        back.right() + 8,
        top,
        search.x - 10 - (back.right() + 8),
        22,
    );
    let main_x = outer.x + FILES_SIDEBAR + 10;
    let main_right = outer.right() - 12;
    let bar_y = outer.bottom() - 30;
    let grid_top = outer.y + FILES_HEADER + 8;
    let grid = Rect::new(main_x, grid_top, main_right - main_x, bar_y - 6 - grid_top);
    let widths = [66, 54, 52, 48];
    let mut buttons = [Rect::new(0, 0, 0, 0); 4];
    let mut x = main_right;
    for index in (0..4).rev() {
        x -= widths[index];
        buttons[index] = Rect::new(x, bar_y, widths[index], 20);
        x -= 6;
    }
    let status = Rect::new(main_x, bar_y, x - main_x, 20);
    FilesLayout {
        back,
        path,
        search,
        grid,
        status,
        buttons,
    }
}

/// Item `index` before scrolling.
fn files_cell(grid: Rect, index: usize) -> Rect {
    let (width, height) = files_pitch(grid);
    Rect::new(
        grid.x + (index as i32 % FILES_GRID_COLUMNS) * width,
        grid.y + (index as i32 / FILES_GRID_COLUMNS) * height,
        width - 6,
        height - 6,
    )
}

/// From one item to the next, across and down.
fn files_pitch(grid: Rect) -> (i32, i32) {
    (
        grid.width / FILES_GRID_COLUMNS,
        grid.height / FILES_GRID_ROWS,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FilesPlace {
    Home,
    Recents,
    Desktop,
    Documents,
    Recent(usize),
    Computer,
    Drive,
    Storage,
}

fn files_place_path(place: FilesPlace) -> &'static str {
    let home = crate::datafs::route("/home").is_some();
    match place {
        FilesPlace::Home => files_places()[0].1,
        FilesPlace::Documents => files_places()[1].1,
        FilesPlace::Desktop if home => "/home/Desktop",
        FilesPlace::Desktop => "/data/Desktop",
        FilesPlace::Computer => "/",
        FilesPlace::Drive => "/media",
        FilesPlace::Storage => crate::datafs::STORAGE,
        FilesPlace::Recents | FilesPlace::Recent(_) => "",
    }
}

/// Each sidebar row and the place it opens: four places, the recent
/// folders, then This PC, the external drives and the AerOS data partition.
fn files_sidebar_rows(outer: Rect) -> [(Rect, FilesPlace); 10] {
    let top = outer.y + FILES_HEADER;
    let row =
        |offset: i32, height: i32| Rect::new(outer.x + 6, top + offset, FILES_SIDEBAR - 12, height);
    [
        (row(8, 22), FilesPlace::Home),
        (row(30, 22), FilesPlace::Recents),
        (row(52, 22), FilesPlace::Desktop),
        (row(74, 22), FilesPlace::Documents),
        (row(107, 20), FilesPlace::Recent(0)),
        (row(127, 20), FilesPlace::Recent(1)),
        (row(147, 20), FilesPlace::Recent(2)),
        (row(179, 22), FilesPlace::Computer),
        (row(201, 22), FilesPlace::Drive),
        (row(223, 22), FilesPlace::Storage),
    ]
}

fn files_place_shown(state: &DesktopState, place: FilesPlace) -> bool {
    match place {
        FilesPlace::Recent(slot) => !state.files_recent[slot].as_str().is_empty(),
        FilesPlace::Storage => crate::datafs::data_mounted(),
        _ => true,
    }
}

fn files_place_label(state: &DesktopState, place: FilesPlace) -> &str {
    match place {
        FilesPlace::Home => "Home",
        FilesPlace::Recents => "Recents",
        FilesPlace::Desktop => "Desktop",
        FilesPlace::Documents => "Documents",
        FilesPlace::Computer => "This PC",
        FilesPlace::Drive => "External drive",
        FilesPlace::Storage => "AerOS data",
        FilesPlace::Recent(slot) => {
            let path = state.files_recent[slot].as_str();
            match path.trim_end_matches('/').rsplit('/').next() {
                Some(name) if !name.is_empty() => name,
                _ => "/",
            }
        }
    }
}

fn files_place_icon(place: FilesPlace) -> usize {
    match place {
        FilesPlace::Home => 21,
        FilesPlace::Recents => 22,
        FilesPlace::Desktop => 23,
        FilesPlace::Documents => 24,
        FilesPlace::Recent(_) => 25,
        FilesPlace::Computer => 26,
        FilesPlace::Drive | FilesPlace::Storage => 27,
    }
}

fn draw_files(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
    outer: Rect,
) {
    if state.files_mode == FilesMode::Unlocking {
        let mut dots: shell::Text<64> = shell::Text::new();
        for _ in 0..state.files_password_len {
            let _ = dots.push_str_checked("*");
        }
        let label = if state.files_status.as_str().is_empty() {
            "This folder is locked. Your password"
        } else {
            state.files_status.as_str()
        };
        draw_name_prompt(painter, layout, ui_font, outer, label, dots.as_str());
        return;
    }
    let parts = files_layout(outer);
    let square = layout.radii(CornerRadii::all(0));
    let line = Rgba::new(255, 255, 255, 40);
    let white = Color::rgb(236, 236, 236);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(outer.x, outer.y + FILES_HEADER, outer.width, 1)),
        square,
        line,
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            outer.x + FILES_SIDEBAR,
            outer.y + FILES_HEADER + 1,
            1,
            outer.height - FILES_HEADER - 16,
        )),
        square,
        line,
    );

    painter.fill_rounded_rect(
        layout.rect(parts.back),
        layout.radii(CornerRadii::all(11)),
        Rgba::opaque(58, 58, 60),
    );
    centered_text(painter, layout, ui_font, parts.back, "<", 13, white);
    let editing = state.files_path_editing;
    painter.fill_rounded_rect(
        layout.rect(parts.path),
        layout.radii(CornerRadii::all(8)),
        if editing {
            Rgba::opaque(104, 104, 108)
        } else {
            Rgba::opaque(80, 80, 82)
        },
    );
    let mut typed: shell::Text<256> = state.files_path_input;
    if editing {
        let _ = typed.push_str_checked("|");
    }
    let path = if editing {
        typed.as_str()
    } else {
        state.files_path.as_str()
    };
    if editing && state.files_path_fresh {
        let chars = state.files_path_input.as_str().chars().count() as i32;
        let width = (chars * 7 + 4).min(parts.path.width - 14);
        painter.fill_rounded_rect(
            layout.rect(Rect::new(
                parts.path.x + 8,
                parts.path.y + 4,
                width,
                parts.path.height - 8,
            )),
            layout.radii(CornerRadii::all(3)),
            Rgba::new(0, 145, 255, 150),
        );
    }
    let room = ((parts.path.width - 20) / 7).max(4) as usize;
    let mut shown: shell::Text<256> = shell::Text::new();
    if path.len() > room {
        let mut start = path.len() - (room - 2);
        while !path.is_char_boundary(start) {
            start += 1;
        }
        let _ = shown.push_str_checked("..");
        let _ = shown.push_str_checked(&path[start..]);
    } else {
        let _ = shown.push_str_checked(path);
    }
    text(
        painter,
        layout,
        mono_font,
        Point::new(parts.path.x + 10, parts.path.y + 5),
        shown.as_str(),
        11,
        white,
    );
    painter.fill_rounded_rect(
        layout.rect(parts.search),
        layout.radii(CornerRadii::all(11)),
        Rgba::opaque(255, 255, 255),
    );
    let query = state.files_query.as_str();
    let mut search: shell::Text<40> = shell::Text::new();
    if query.is_empty() && !state.files_searching {
        let _ = search.push_str_checked("Search");
    } else {
        let _ = search.push_str_checked(query);
        if state.files_searching {
            let _ = search.push_str_checked("|");
        }
    }
    text(
        painter,
        layout,
        ui_font,
        Point::new(parts.search.x + 12, parts.search.y + 4),
        search.as_str(),
        12,
        if query.is_empty() && !state.files_searching {
            Color::rgb(140, 140, 140)
        } else {
            Color::rgb(20, 20, 20)
        },
    );

    if state.files_over(drag::Onto::Above) {
        painter.fill_rounded_rect(
            layout.rect(parts.back),
            layout.radii(CornerRadii::all(11)),
            DROP_LIGHT,
        );
    }
    let rows = files_sidebar_rows(outer);
    for (row_index, (bounds, place)) in rows.into_iter().enumerate() {
        if !files_place_shown(state, place) {
            continue;
        }
        hover_glow(painter, layout, 4, row_index, bounds, 8, 22);
        let target = match place {
            FilesPlace::Recent(slot) => state.files_recent[slot].as_str(),
            other => files_place_path(other),
        };
        let active =
            !target.is_empty() && target == path && !matches!(place, FilesPlace::Recent(_));
        if active {
            painter.fill_rounded_rect(
                layout.rect(bounds),
                layout.radii(CornerRadii::all(7)),
                Rgba::new(255, 255, 255, 30),
            );
        }
        if state.files_over(drag::Onto::Place(place)) {
            painter.fill_rounded_rect(
                layout.rect(bounds),
                layout.radii(CornerRadii::all(7)),
                DROP_LIGHT,
            );
        }
        let small = matches!(place, FilesPlace::Recent(_));
        let icon = if small { 13 } else { 15 };
        painter.draw_rgba_scaled(
            layout.rect(Rect::new(
                bounds.x + 6,
                bounds.y + (bounds.height - icon) / 2,
                icon,
                icon,
            )),
            desktop_icon(files_place_icon(place)),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        let mut label: shell::Text<20> = shell::Text::new();
        let name = files_place_label(state, place);
        if name.len() > 15 {
            let mut end = 13;
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            let _ = label.push_str_checked(&name[..end]);
            let _ = label.push_str_checked("..");
        } else {
            let _ = label.push_str_checked(name);
        }
        text(
            painter,
            layout,
            ui_font,
            Point::new(bounds.x + 26, bounds.y + 4),
            label.as_str(),
            if small { 10 } else { 12 },
            if small {
                Color::rgb(205, 205, 205)
            } else {
                white
            },
        );
    }
    for divider in [outer.y + FILES_HEADER + 100, outer.y + FILES_HEADER + 173] {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(outer.x, divider, FILES_SIDEBAR, 1)),
            square,
            line,
        );
    }

    let clip = layout.rect(parts.grid);
    let previous_clip = painter.clip();
    painter.set_clip(clip);
    let now = crate::time::monotonic_nanoseconds();
    // A folder's items cascade in; the selection glides from item to item.
    let folder = state
        .files_path
        .as_str()
        .bytes()
        .fold(0x811c_9dc5u32, |hash, byte| {
            (hash ^ byte as u32).wrapping_mul(0x0100_0193)
        });
    let arriving = motion::entrance(
        motion::tween_key(6, 0),
        folder as i32 ^ state.window_launch_at_ns as i32,
        now,
    );
    let count = state.files_entries.len();
    let drawn = state
        .files_scroll
        .drawn(layout, folder::list_id(state.files_path.as_str()), now);
    let mut moved = layout;
    moved.offset.y -= drawn;
    let columns = FILES_GRID_COLUMNS as usize;
    let row_height = layout.scale.logical(files_pitch(parts.grid).1).max(1);
    let first = (drawn / row_height).max(0) as usize * columns;
    let last = count.min(first + (FILES_GRID_ROWS as usize + 2) * columns);
    let several = state.files_picked_count() > 0;
    if state.files_selected < count && !several {
        let target = layout.rect(files_cell(parts.grid, state.files_selected));
        let x = motion::tween(motion::tween_key(7, 0), target.x, motion::QUICK, now);
        let y = motion::tween(motion::tween_key(7, 1), target.y, motion::QUICK, now);
        painter.fill_rounded_rect(
            Rect::new(x, y - drawn, target.width, target.height),
            layout.radii(CornerRadii::all(10)),
            Rgba::new(255, 255, 255, 34),
        );
    }
    for index in first..last {
        let row = state.files_entries[index];
        let shown = motion::stagger(arriving, index - first);
        if shown == 0 {
            continue;
        }
        let mut bounds = files_cell(parts.grid, index);
        bounds.y += (1_000 - shown) * 12 / 1_000;
        if row.picked {
            painter.fill_rounded_rect(
                moved.rect(bounds),
                layout.radii(CornerRadii::all(10)),
                Rgba::new(0, 157, 255, 64),
            );
        }
        hover_glow(painter, moved, 2, index, bounds, 10, 18);
        if state.files_over(drag::Onto::Item(index)) {
            painter.fill_rounded_rect(
                moved.rect(bounds),
                layout.radii(CornerRadii::all(10)),
                DROP_LIGHT,
            );
        }
        if row.is_dir {
            painter.draw_rgba_scaled_alpha(
                moved.rect(Rect::new(
                    bounds.x + bounds.width / 2 - 16,
                    bounds.y + 4,
                    32,
                    32,
                )),
                desktop_icon(25),
                DESKTOP_ICON_SIZE,
                DESKTOP_ICON_SIZE,
                (shown * 255 / 1_000) as u8,
            );
        } else {
            draw_file_icon(
                painter,
                moved,
                ui_font,
                Point::new(bounds.x + bounds.width / 2 - 13, bounds.y + 10),
                row.name_str(),
            );
        }
        if state.files_mode == FilesMode::Renaming && index == state.files_selected {
            draw_name_editor(
                painter,
                moved,
                ui_font,
                Rect::new(bounds.x - 2, bounds.y + 39, bounds.width + 4, 17),
                state.name_input.as_str(),
                state.name_select,
                state.name_tail,
            );
            continue;
        }
        let mut room = [0u8; 96];
        let label = fit_label(
            ui_font,
            row.name_str(),
            layout.scale.logical(11),
            layout.scale.logical(bounds.width - 4),
            &mut room,
        );
        centered_text(
            painter,
            moved,
            ui_font,
            Rect::new(bounds.x, bounds.y + 40, bounds.width, 16),
            label,
            11,
            white,
        );
    }
    if let Some(area) = state.files_box() {
        let area = layout.rect(area);
        let radii = layout.radii(CornerRadii::all(3));
        painter.fill_rounded_rect(area, radii, Rgba::new(0, 157, 255, 26));
        painter.stroke_rounded_rect(area, radii, 1, Rgba::new(0, 157, 255, 255));
    }
    painter.set_clip(previous_clip);
    folder::draw_scrollbar(
        painter,
        layout,
        Rect::new(outer.right() - 8, parts.grid.y, 3, parts.grid.height),
        state.files_extent().0,
        drawn,
        Rgba::new(255, 255, 255, 90),
    );
    if count == 0 {
        text(
            painter,
            layout,
            ui_font,
            Point::new(parts.grid.x + 4, parts.grid.y + 8),
            if query.is_empty() {
                "This folder is empty"
            } else {
                "Nothing matches"
            },
            12,
            Color::rgb(150, 150, 150),
        );
    }

    // The end of the line (a size) stays; a long name in front is cut short.
    let mut name = "";
    let mut detail: shell::Text<96> = shell::Text::new();
    let mut size: shell::Text<24> = shell::Text::new();
    if !state.files_status.as_str().is_empty() {
        let _ = detail.push_str_checked(state.files_status.as_str());
    } else if several {
        let (items, bytes) = state.files_picked_size();
        format_bytes(bytes, &mut size);
        let _ = write!(detail, "{items} items selected  -  {}", size.as_str());
    } else if let Some(row) = state.files_entries.get(state.files_selected) {
        name = row.name_str();
        if row.is_dir {
            let _ = write!(detail, "  -  folder");
        } else {
            format_bytes(row.size, &mut size);
            let _ = write!(detail, "  -  {}", size.as_str());
        }
    } else if state.files_overflow {
        let _ = write!(detail, "the first {count} items");
    } else {
        let _ = write!(detail, "{count} item{}", if count == 1 { "" } else { "s" });
    }
    let height = layout.scale.logical(11);
    let width = layout.scale.logical(parts.status.width);
    let mut room = [0u8; 96];
    let mut line: shell::Text<256> = shell::Text::new();
    let _ = line.push_str_checked(if name.is_empty() {
        fit_label(ui_font, detail.as_str(), height, width, &mut room)
    } else {
        let left = width - ui_font.text_width(detail.as_str(), height);
        fit_label(ui_font, name, height, left, &mut room)
    });
    if !name.is_empty() {
        let _ = line.push_str_checked(detail.as_str());
    }
    text(
        painter,
        layout,
        ui_font,
        Point::new(parts.status.x, parts.status.y + 4),
        line.as_str(),
        11,
        Color::rgb(170, 170, 170),
    );
    for (index, (bounds, label)) in parts.buttons.iter().zip(FILES_BUTTONS).enumerate() {
        painter.fill_rounded_rect(
            layout.rect(*bounds),
            layout.radii(CornerRadii::all(10)),
            Rgba::opaque(58, 58, 60),
        );
        hover_glow(painter, layout, 3, index, *bounds, 10, 40);
        centered_text(painter, layout, ui_font, *bounds, label, 11, white);
    }
}

/// The part of `name` from its extension's dot (empty without one; a name
/// that only starts with a dot has none).
fn name_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(0) | None => "",
        Some(at) => &name[at..],
    }
}

/// What a typed letter becomes in a file name, or nothing if it can't be in
/// one: separators, control characters and characters that are invisible or
/// turn the text around, which would make a name look like another one.
fn name_letter(letter: char, short: bool) -> Option<char> {
    let hidden = crate::font::is_invisible(letter) || u32::from(letter) > 0xffff;
    if letter.is_control() || hidden || matches!(letter, '/' | '\\') {
        return None;
    }
    match short {
        true => letter.is_ascii().then(|| letter.to_ascii_uppercase()),
        false => Some(letter),
    }
}

/// Items placed straight in `/data` keep only short capital names there.
fn short_names_only(dir: &str) -> bool {
    dir.trim_end_matches('/') == "/data"
}

/// A name being edited in place: a white field with the text and a caret,
/// the part before the extension highlighted while it is selected.
fn draw_name_editor(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    field: Rect,
    name: &str,
    stem_selected: bool,
    tail: usize,
) {
    let area = layout.rect(field);
    painter.fill_rounded_rect(
        area,
        layout.radii(CornerRadii::all(5)),
        Rgba::new(255, 255, 255, 235),
    );
    let height = layout.scale.logical(11);
    let pad = layout.scale.logical(5);
    let shown = fit_tail(font, name, height, area.width - 2 * pad);
    let width = font.text_width(shown, height);
    let x = area.x + (area.width - width).max(2 * pad) / 2;
    let y = area.y + (area.height - height) / 2;
    if stem_selected {
        let stem = shown.len().saturating_sub(name_extension(name).len());
        let stem_width = font.text_width(shown.get(..stem).unwrap_or(shown), height);
        painter.fill_rounded_rect(
            Rect::new(x - 1, y, stem_width + 2, height),
            layout.radii(CornerRadii::all(2)),
            Rgba::new(0, 122, 255, 110),
        );
    }
    painter.text(
        font,
        Point::new(x, y),
        shown,
        height,
        Color::rgb(20, 20, 24),
    );
    if !stem_selected {
        let before = shown.len().saturating_sub(tail);
        let caret = font.text_width(shown.get(..before).unwrap_or(shown), height);
        painter.fill_rounded_rect(
            Rect::new(x + caret, y, layout.scale.logical(1).max(1), height),
            layout.radii(CornerRadii::all(0)),
            Rgba::new(20, 20, 24, 230),
        );
    }
}

/// `name` as it fits in `width` physical pixels: whole, or its start and
/// "..." (built in `room`), so a long app name stays under its own icon.
fn fit_label<'a>(
    font: RasterFont,
    name: &'a str,
    height: i32,
    width: i32,
    room: &'a mut [u8; 96],
) -> &'a str {
    if font.text_width(name, height) <= width {
        return name;
    }
    let space = width.saturating_sub(font.text_width("...", height));
    let mut end = 0;
    for (index, _) in name.char_indices() {
        if index > room.len() - 3 || font.text_width(&name[..index], height) > space {
            break;
        }
        end = index;
    }
    let start = name[..end].trim_end();
    let len = start.len();
    room[..len].copy_from_slice(start.as_bytes());
    room[len..len + 3].copy_from_slice(b"...");
    core::str::from_utf8(&room[..len + 3]).unwrap_or(name)
}

/// The end of `name` that fits in `width` physical pixels (the end is where
/// typing goes).
fn fit_tail(font: RasterFont, name: &str, height: i32, width: i32) -> &str {
    let mut start = 0;
    while start < name.len() && font.text_width(&name[start..], height) > width {
        start += 1;
        while start < name.len() && !name.is_char_boundary(start) {
            start += 1;
        }
    }
    &name[start..]
}

fn draw_name_prompt(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    outer: Rect,
    label: &str,
    typed: &str,
) {
    let card = Rect::new(
        outer.x + 20,
        outer.y + outer.height / 2 - 50,
        outer.width - 40,
        100,
    );
    painter.fill_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(18)),
        Rgba::new(252, 253, 254, 245),
    );
    text(
        painter,
        layout,
        font,
        Point::new(card.x + 22, card.y + 18),
        label,
        14,
        Color::rgb(15, 49, 61),
    );
    let field = Rect::new(card.x + 22, card.y + 46, card.width - 44, 34);
    painter.fill_rounded_rect(
        layout.rect(field),
        layout.radii(CornerRadii::all(10)),
        Rgba::new(244, 249, 250, 220),
    );
    painter.stroke_rounded_rect(
        layout.rect(field),
        layout.radii(CornerRadii::all(10)),
        layout.scale.logical(2).max(1) as u8,
        Rgba::new(31, 108, 138, 220),
    );
    let mut shown: shell::Text<40> = shell::Text::new();
    let _ = shown.push_str_checked(typed);
    let _ = shown.push_byte(b'_');
    text(
        painter,
        layout,
        font,
        Point::new(field.x + 14, field.y + 8),
        shown.as_str(),
        14,
        Color::rgb(25, 45, 52),
    );
    text(
        painter,
        layout,
        font,
        Point::new(card.x + 22, card.y + 84),
        "Enter to confirm - Escape to cancel",
        11,
        Color::rgb(90, 106, 112),
    );
}

/// Save, in the corner of a note being edited.
fn notes_save_button(window: Rect) -> Rect {
    Rect::new(window.right() - 93, window.bottom() - 40, 56, 26)
}

/// The last finished word of a note when it is misspelled and has a likely
/// fix: its byte range and the fix.
fn notes_spell_fix(content: &str) -> Option<(usize, usize, [u8; 32], usize)> {
    let (start, word) = crate::spell::words(content).last()?;
    let end = start + word.len();
    let tail = &content[end..];
    if tail.is_empty() || tail.len() > 2 || tail.contains('\n') || !crate::spell::misspelled(word) {
        return None;
    }
    let mut fix = [0u8; 32];
    let len = crate::spell::suggest(word, &mut fix)?;
    Some((start, end, fix, len))
}

/// Red wavy underline under misspelled words of one drawn line of a note.
fn draw_spelling(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    content: &str,
    line: &str,
    origin: Point,
    height: i32,
) {
    let Some(line_at) = (line.as_ptr() as usize)
        .checked_sub(content.as_ptr() as usize)
        .filter(|&at| at + line.len() <= content.len())
    else {
        return;
    };
    let size = layout.scale.logical(height);
    let thick = layout.scale.logical(1).max(1);
    let base = layout.point(origin);
    let y = base.y + size + thick;
    for (start, word) in crate::spell::words(line) {
        if line_at + start + word.len() == content.len() || !crate::spell::misspelled(word) {
            continue;
        }
        let x0 = base.x + font.text_width(&line[..start], size);
        let width = font.text_width(word, size);
        let period = 4 * thick;
        for dx in 0..width {
            let phase = dx % period;
            let lift = if phase < period / 2 {
                phase
            } else {
                period - phase
            };
            for t in 0..thick {
                painter.blend_pixel(
                    x0 + dx,
                    y + lift / 2 + t - thick,
                    Color::rgb(220, 40, 40),
                    230,
                );
            }
        }
    }
}

/// Where the notes are listed (design units).
fn notes_list(outer: Rect) -> Rect {
    let top = outer.y + 102;
    Rect::new(
        outer.x + 14,
        top,
        outer.width - 28,
        outer.bottom() - 34 - top,
    )
}

fn draw_notes(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
    outer: Rect,
) {
    if state.notes_mode == NotesMode::Naming {
        draw_name_prompt(
            painter,
            layout,
            ui_font,
            outer,
            "New note name",
            state.name_input.as_str(),
        );
        return;
    }
    let content_x = outer.x + 14;
    let content_y = outer.y + 64;
    let content_right = outer.x + outer.width - 14;
    let content_bottom = outer.y + outer.height - 14;
    if state.notes_mode == NotesMode::Editing {
        let page = Rect::new(
            outer.x + 37,
            outer.y + 32,
            outer.width - 74,
            outer.height - 80,
        );
        let previous_clip = painter.clip();
        painter.set_clip(layout.rect(page));
        let size = layout.scale.logical(19);
        let char_width = ui_font.text_width("n", size).max(1);
        let chars_per_line = ((layout.rect(page).width / char_width).max(4)) as usize;
        let mut lines: [&str; 13] = [""; 13];
        let count = wrap_monospace(state.notes_content.as_str(), chars_per_line, &mut lines);
        for (row, line) in lines[..count].iter().enumerate() {
            let origin = Point::new(page.x, outer.y + 36 + row as i32 * 24);
            text(
                painter,
                layout,
                ui_font,
                origin,
                line,
                19,
                Color::rgb(0, 0, 0),
            );
            draw_spelling(
                painter,
                layout,
                ui_font,
                state.notes_content.as_str(),
                line,
                origin,
                19,
            );
        }
        painter.set_clip(previous_clip);
        small_button(painter, layout, ui_font, notes_save_button(outer), "Save");
        if state.notes_status.as_str().is_empty()
            && let Some((_, _, fix, len)) = notes_spell_fix(state.notes_content.as_str())
        {
            let mut hint: shell::Text<80> = shell::Text::new();
            let _ = write!(
                hint,
                "Did you mean \"{}\"? Press Tab",
                core::str::from_utf8(&fix[..len]).unwrap_or("")
            );
            text(
                painter,
                layout,
                ui_font,
                Point::new(outer.x + 37, outer.bottom() - 32),
                hint.as_str(),
                12,
                Color::rgb(60, 50, 10),
            );
        }
        if !state.notes_status.as_str().is_empty() {
            text(
                painter,
                layout,
                mono_font,
                Point::new(outer.x + 37, outer.bottom() - 32),
                state.notes_status.as_str(),
                11,
                Color::rgb(60, 50, 10),
            );
        }
        return;
    }
    small_button(
        painter,
        layout,
        ui_font,
        Rect::new(content_x, content_y, content_right - content_x, 28),
        "+ New note",
    );
    let status_y = content_bottom - 4;
    let list_bounds = notes_list(outer);
    let list_top = list_bounds.y;
    let row_height = list_bounds.height / NOTES_ROWS;
    let count = state.notes_entries.len();
    painter.fill_rounded_rect(
        layout.rect(list_bounds),
        layout.radii(CornerRadii::all(10)),
        Rgba::opaque(253, 249, 240),
    );
    let list_clip = layout.rect(list_bounds);
    let previous_clip = painter.clip();
    painter.set_clip(list_clip);
    let now = crate::time::monotonic_nanoseconds();
    let arriving = motion::entrance(
        motion::tween_key(10, 0),
        state.notes_mode as i32 ^ state.window_launch_at_ns as i32,
        now,
    );
    let drawn = state
        .notes_scroll
        .drawn(layout, folder::list_id("Notes"), now);
    let mut moved = layout;
    moved.offset.y -= drawn;
    let first = (drawn / layout.scale.logical(row_height).max(1)).max(0) as usize;
    if state.notes_selected < count {
        let target = layout.rect(Rect::new(
            content_x,
            list_top + state.notes_selected as i32 * row_height,
            content_right - content_x,
            row_height - 6,
        ));
        let y = motion::tween(motion::tween_key(10, 1), target.y, motion::QUICK, now);
        painter.stroke_rounded_rect(
            Rect::new(target.x, y - drawn, target.width, target.height)
                .expand(layout.scale.logical(2)),
            layout.radii(CornerRadii::new(5, 11, 11, 5)),
            2,
            Rgba::new(46, 120, 232, 255),
        );
    }
    for index in first..count.min(first + NOTES_ROWS as usize + 2) {
        let row = state.notes_entries[index];
        let shown = motion::stagger(arriving, index - first);
        if shown == 0 {
            continue;
        }
        let bounds = Rect::new(
            content_x + (1_000 - shown) * 18 / 1_000,
            list_top + index as i32 * row_height,
            content_right - content_x,
            row_height - 6,
        );
        painter.fill_rounded_rect(
            moved.rect(bounds),
            layout.radii(CornerRadii::new(4, 10, 10, 4)),
            Rgba::new(255, 248, 232, 210),
        );
        painter.fill_rounded_rect(
            moved.rect(Rect::new(bounds.x, bounds.y, 5, bounds.height)),
            layout.radii(CornerRadii::new(4, 0, 0, 4)),
            Rgba::new(224, 168, 60, 230),
        );
        text(
            painter,
            moved,
            ui_font,
            Point::new(bounds.x + 16, bounds.y + 6),
            fit_label(
                ui_font,
                row.name_str(),
                layout.scale.logical(13),
                layout.scale.logical(bounds.width - 54),
                &mut [0u8; 96],
            ),
            13,
            Color::rgb(70, 50, 20),
        );
        let mut size: shell::Text<24> = shell::Text::new();
        format_bytes(row.size, &mut size);
        text(
            painter,
            moved,
            mono_font,
            Point::new(bounds.x + 16, bounds.y + 24),
            size.as_str(),
            10,
            Color::rgb(140, 110, 70),
        );
        let close = Rect::new(bounds.x + bounds.width - 30, bounds.y + 10, 20, 20);
        painter.fill_rounded_rect(
            moved.rect(close),
            layout.radii(CornerRadii::all(10)),
            Rgba::new(210, 120, 100, 200),
        );
        centered_text(
            painter,
            moved,
            ui_font,
            close,
            "X",
            11,
            Color::rgb(255, 250, 246),
        );
    }
    folder::draw_scrollbar(
        painter,
        layout,
        Rect::new(
            list_bounds.right() - 3,
            list_top + 4,
            2,
            list_bounds.height - 8,
        ),
        count as i32 * row_height,
        drawn,
        Rgba::new(120, 90, 40, 130),
    );
    painter.set_clip(previous_clip);
    if count == 0 {
        text(
            painter,
            layout,
            mono_font,
            Point::new(content_x + 4, list_top + 10),
            "No notes yet",
            12,
            Color::rgb(150, 120, 80),
        );
    }
    if state.notes_overflow {
        let mut line: shell::Text<96> = shell::Text::new();
        let _ = write!(line, "the first {count} notes");
        text(
            painter,
            layout,
            mono_font,
            Point::new(content_x, status_y),
            line.as_str(),
            10,
            Color::rgb(160, 110, 40),
        );
    } else if !state.notes_status.as_str().is_empty() {
        text(
            painter,
            layout,
            mono_font,
            Point::new(content_x, status_y),
            state.notes_status.as_str(),
            11,
            Color::rgb(90, 62, 20),
        );
    }
}

fn browser_phase_headline(phase: BrowserPhase) -> &'static str {
    match phase {
        BrowserPhase::Editing => "Type a URL, press Enter",
        BrowserPhase::Loading => "Loading",
        BrowserPhase::Loaded => "Page loaded",
        BrowserPhase::DnsFailed => "DNS lookup failed",
        BrowserPhase::ConnectFailed => "Connection failed",
        BrowserPhase::HttpError => "Server returned an error",
        BrowserPhase::HttpsUnsupported => "HTTPS is not supported yet",
        BrowserPhase::BadUrl => "That URL is not valid",
    }
}

fn browser_phase_is_error(phase: BrowserPhase) -> bool {
    matches!(
        phase,
        BrowserPhase::DnsFailed
            | BrowserPhase::ConnectFailed
            | BrowserPhase::HttpError
            | BrowserPhase::HttpsUnsupported
            | BrowserPhase::BadUrl
    )
}

fn browser_phase_dot(phase: BrowserPhase) -> Rgba {
    match phase {
        BrowserPhase::Loaded => Rgba::new(70, 180, 120, 230),
        BrowserPhase::Loading => Rgba::new(80, 140, 210, 230),
        BrowserPhase::Editing => Rgba::new(150, 165, 175, 200),
        _ => Rgba::new(200, 80, 70, 230),
    }
}

fn browser_phase_detail(phase: BrowserPhase) -> &'static str {
    match phase {
        BrowserPhase::Editing => "Type a URL above and press Enter to load it.",
        BrowserPhase::Loading => "Resolving and fetching the page...",
        BrowserPhase::Loaded => "",
        BrowserPhase::DnsFailed => "Could not resolve this host name to an address.",
        BrowserPhase::ConnectFailed => "The TCP connection to the server failed or timed out.",
        BrowserPhase::HttpError => "The server responded, but with an error status.",
        BrowserPhase::HttpsUnsupported => {
            "This browser only speaks plain HTTP - try the http:// version of the site."
        }
        BrowserPhase::BadUrl => "That does not look like a valid host name and path.",
    }
}

fn setup_card_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 16,
        saturation_percent: 106,
        brightness_percent: 94,
        tint: Rgba::new(12, 12, 12, 51),
        border: Rgba::transparent(),
        border_width: 0,
        inner_highlight: Rgba::new(255, 255, 255, 22),
        inner_shadow: Rgba::new(0, 0, 0, 64),
        inner_shadow_offset: Point::new(9, 9),
        inner_shadow_softness: 18,
        shadow: Rgba::new(0, 0, 0, 60),
        shadow_offset: Point::new(0, 6),
        shadow_spread: 1,
        shadow_softness: 12,
        noise_alpha: 5,
    }
}

fn setup_field_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 12,
        saturation_percent: 104,
        brightness_percent: 96,
        tint: Rgba::new(12, 12, 12, 51),
        border: Rgba::new(255, 255, 255, 235),
        border_width: 1,
        inner_highlight: Rgba::new(255, 255, 255, 20),
        inner_shadow: Rgba::new(0, 0, 0, 64),
        inner_shadow_offset: Point::new(9, 9),
        inner_shadow_softness: 18,
        shadow: Rgba::transparent(),
        shadow_offset: Point::new(0, 0),
        shadow_spread: 0,
        shadow_softness: 0,
        noise_alpha: 4,
    }
}

fn draw_setup(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
) -> bool {
    let card = flow::CARD;
    let now = crate::time::monotonic_nanoseconds();
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            card.x - 2,
            card.y + 7,
            card.width + 4,
            card.height + 2,
        )),
        layout.radii(CornerRadii::all(46)),
        Rgba::new(0, 0, 0, 46),
    );
    let card_radii = layout.radii(CornerRadii::all(56));
    painter.fill_rounded_rect(layout.rect(card), card_radii, Rgba::new(17, 17, 17, 255));
    painter.stroke_rounded_rect(
        layout.rect(card),
        card_radii,
        1,
        Rgba::new(255, 255, 255, 70),
    );
    match state.screen {
        Screen::Language => flow::draw_language(painter, layout, font, state, now),
        Screen::Keyboard => flow::draw_keyboard(painter, layout, font, state, now),
        Screen::Welcome => flow::draw_welcome(painter, layout, font, state, now),
        _ => flow::draw_credentials(painter, layout, font, state, now),
    }
}

const LOGIN_CARD: Rect = Rect::new(96, 12, 560, 434);

const CURSOR_SIZE: usize = 20;
/// Where the tip of the pointer is inside the sprite.
const CURSOR_HOT: (i32, i32) = (1, 1);
const CURSOR_STROKE: [[u8; CURSOR_SIZE]; CURSOR_SIZE] = [
    [
        0, 0, 74, 192, 247, 247, 193, 124, 55, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 131, 214, 79, 12, 11, 65, 132, 199, 233, 173, 107, 40, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        76, 218, 16, 0, 0, 0, 0, 0, 0, 15, 82, 150, 220, 226, 157, 88, 21, 0, 0, 0,
    ],
    [
        193, 81, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 33, 100, 167, 233, 171, 23, 0,
    ],
    [
        246, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 129, 219, 16,
    ],
    [
        244, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 150, 139,
    ],
    [
        188, 72, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 35, 224,
    ],
    [
        119, 142, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 247,
    ],
    [
        49, 212, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 236,
    ],
    [
        1, 232, 26, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 105, 170,
    ],
    [
        0, 164, 94, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 57, 233, 43,
    ],
    [
        0, 95, 161, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 6, 82, 162, 231, 70, 0,
    ],
    [
        0, 26, 226, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 67, 211, 171, 103, 18, 0, 0,
    ],
    [
        0, 0, 212, 42, 0, 0, 0, 0, 0, 0, 0, 0, 67, 211, 60, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 145, 110, 0, 0, 0, 0, 0, 0, 0, 10, 213, 57, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 78, 180, 0, 0, 0, 0, 0, 0, 0, 94, 160, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 14, 239, 12, 0, 0, 0, 0, 0, 0, 173, 90, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 162, 138, 0, 0, 0, 0, 0, 62, 230, 12, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 19, 210, 154, 41, 1, 21, 110, 232, 68, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 13, 130, 216, 246, 232, 163, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
];
const CURSOR_FILL: [[u8; CURSOR_SIZE]; CURSOR_SIZE] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [
        0, 0, 40, 176, 243, 244, 190, 123, 56, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 37, 239, 255, 255, 255, 255, 255, 255, 240, 173, 105, 35, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 174, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 222, 155, 88, 20, 0, 0, 0,
    ],
    [
        0, 241, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 249, 126, 0,
        0,
    ],
    [
        0, 240, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        105, 0,
    ],
    [
        0, 183, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        220, 0,
    ],
    [
        0, 113, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        255, 7,
    ],
    [
        0, 43, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 239,
        1,
    ],
    [
        0, 1, 230, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 150,
        0,
    ],
    [
        0, 0, 162, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 198, 13, 0,
    ],
    [
        0, 0, 94, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 249, 173, 93, 5, 0, 0,
    ],
    [
        0, 0, 28, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 188, 31, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 213, 255, 255, 255, 255, 255, 255, 255, 255, 185, 5, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 144, 255, 255, 255, 255, 255, 255, 255, 245, 26, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 75, 255, 255, 255, 255, 255, 255, 255, 161, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 11, 243, 255, 255, 255, 255, 255, 255, 82, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 117, 255, 255, 255, 255, 255, 193, 3, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 0, 101, 214, 254, 234, 144, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];

/// The pointer from the design: a rounded blob with a one pixel black outline
/// over a light fill at 20 per cent, drawn from coverage tables.
fn draw_cursor_at(frame: &mut FrameBuffer, x: i32, y: i32) {
    let zoom = cursor_zoom(frame);
    // A light halo outside the outline keeps the pointer visible on dark
    // wallpapers.
    for (row, strokes) in CURSOR_STROKE.iter().enumerate() {
        for (col, &stroke) in strokes.iter().enumerate() {
            if stroke == 0 {
                continue;
            }
            let alpha = (stroke as u32 * 3 / 4) as u8;
            for (ox, oy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                for dy in 0..zoom {
                    for dx in 0..zoom {
                        let px = x - CURSOR_HOT.0 * zoom + (col as i32 + ox) * zoom + dx;
                        let py = y - CURSOR_HOT.1 * zoom + (row as i32 + oy) * zoom + dy;
                        frame.blend(px, py, Color::rgb(255, 255, 255), alpha / 2);
                    }
                }
            }
        }
    }
    for row in 0..CURSOR_SIZE {
        for col in 0..CURSOR_SIZE {
            let fill = CURSOR_FILL[row][col] as u32 * 20 / 100;
            let stroke = CURSOR_STROKE[row][col];
            if fill == 0 && stroke == 0 {
                continue;
            }
            for dy in 0..zoom {
                for dx in 0..zoom {
                    let px = x - CURSOR_HOT.0 * zoom + col as i32 * zoom + dx;
                    let py = y - CURSOR_HOT.1 * zoom + row as i32 * zoom + dy;
                    if fill > 0 {
                        frame.blend(px, py, Color::rgb(217, 217, 217), fill as u8);
                    }
                    if stroke > 0 {
                        frame.blend(px, py, Color::rgb(0, 0, 0), stroke);
                    }
                }
            }
        }
    }
}

/// Whole-number zoom for the pointer: 1 up to 1920 pixels wide, 2 on a
/// 2880-wide laptop panel, so it keeps about the same size on screen.
fn cursor_zoom(frame: &FrameBuffer) -> i32 {
    ((frame.width() as i32 + 1000) / 1920).clamp(1, 4)
}

struct CursorSprite {
    x: i32,
    y: i32,
    visible: bool,
    /// Set while the pointer is over the Linux screen: the guest draws its
    /// own cursor there, so the host one steps aside.
    hidden: bool,
}

/// The pointer as a 64x64 straight-alpha ARGB image for the GPU cursor plane.
fn hardware_cursor_image() -> [u32; 4096] {
    let mut image = [0u32; 4096];
    for (row, (fills, strokes)) in CURSOR_FILL.iter().zip(&CURSOR_STROKE).enumerate() {
        for (col, (&fill, &stroke)) in fills.iter().zip(strokes).enumerate() {
            let fill = fill as u32 * 20 / 100;
            let stroke = stroke as u32;
            let below = fill * (255 - stroke) / 255;
            let alpha = stroke + below;
            if alpha == 0 {
                continue;
            }
            let channel = below * 217 / alpha;
            image[row * 64 + col] = (alpha << 24) | (channel << 16) | (channel << 8) | channel;
        }
    }
    image
}

/// Gives the pointer to the GPU when a virtio-gpu cursor plane exists.
pub(crate) fn install_hardware_cursor(frames: &mut crate::memory::FrameAllocator) -> bool {
    let image = hardware_cursor_image();
    let installed =
        crate::virtio_gpu::install_cursor(&image, CURSOR_HOT.0 as u32, CURSOR_HOT.1 as u32, frames);
    serial::format(format_args!("AEROS_GPU_CURSOR installed={installed}\n"));
    installed
}

/// The pointer on the Radeon's cursor plane (set once the image is there).
static LINUX_CURSOR: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static LINUX_CURSOR_TRIED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
/// Hot spot inside the cursor-plane image, and the last pointer position.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static LINUX_CURSOR_HOT: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static LINUX_CURSOR_AT: AtomicU64 = AtomicU64::new(0);
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
static LINUX_CURSOR_PIXELS: crate::sync::TicketLock<[u32; 128 * 128]> =
    crate::sync::TicketLock::new([0; 128 * 128]);

fn hw_cursor_active() -> bool {
    crate::virtio_gpu::cursor_active() || LINUX_CURSOR.load(Ordering::Acquire)
}

#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
/// Premultiplied "over" onto one ARGB pixel.
fn cursor_over(pixel: &mut u32, color: u32, alpha: u32) {
    let keep = 255 - alpha;
    let mut out = (alpha + (*pixel >> 24) * keep / 255) << 24;
    for shift in [0, 8, 16] {
        let below = *pixel >> shift & 255;
        let value = (color >> shift & 255) * alpha / 255 + below * keep / 255;
        out |= value.min(255) << shift;
    }
    *pixel = out;
}

#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
/// `draw_cursor_at` into a transparent `size`x`size` image (halo, fill,
/// outline, at `zoom`), premultiplied for the display's cursor plane.
/// Returns the hot spot.
fn render_cursor_image(image: &mut [u32], size: usize, zoom: i32) -> i32 {
    image[..size * size].fill(0);
    let margin = zoom;
    let mut put = |px: i32, py: i32, color: u32, alpha: u32| {
        if px >= 0 && py >= 0 && (px as usize) < size && (py as usize) < size {
            cursor_over(&mut image[py as usize * size + px as usize], color, alpha);
        }
    };
    for (row, strokes) in CURSOR_STROKE.iter().enumerate() {
        for (col, &stroke) in strokes.iter().enumerate() {
            if stroke == 0 {
                continue;
            }
            let alpha = (stroke as u32 * 3 / 4) / 2;
            for (ox, oy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                for dy in 0..zoom {
                    for dx in 0..zoom {
                        let px = margin + (col as i32 + ox) * zoom + dx;
                        let py = margin + (row as i32 + oy) * zoom + dy;
                        put(px, py, 0xffffff, alpha);
                    }
                }
            }
        }
    }
    for row in 0..CURSOR_SIZE {
        for col in 0..CURSOR_SIZE {
            let fill = CURSOR_FILL[row][col] as u32 * 20 / 100;
            let stroke = CURSOR_STROKE[row][col] as u32;
            for dy in 0..zoom {
                for dx in 0..zoom {
                    let px = margin + col as i32 * zoom + dx;
                    let py = margin + row as i32 * zoom + dy;
                    if fill > 0 {
                        put(px, py, 0xd9d9d9, fill);
                    }
                    if stroke > 0 {
                        put(px, py, 0, stroke);
                    }
                }
            }
        }
    }
    margin + CURSOR_HOT.0 * zoom
}

/// Puts the pointer on the Radeon's cursor plane once the Linux display
/// driver drives the screen AerOS draws to; tried once.
#[cfg(feature = "linux-drivers")]
fn adopt_linux_cursor(frame: &FrameBuffer) {
    if LINUX_CURSOR_TRIED.load(Ordering::Relaxed) || crate::virtio_gpu::cursor_active() {
        return;
    }
    if crate::linux::display_address() != Some(frame.info().address as u64) {
        return;
    }
    LINUX_CURSOR_TRIED.store(true, Ordering::Relaxed);
    let zoom = cursor_zoom(frame);
    let needed = (CURSOR_SIZE as i32 + 2) * zoom;
    let size = if needed <= 64 { 64 } else { 128 };
    if needed > size {
        return;
    }
    let size = size as usize;
    let mut pixels = LINUX_CURSOR_PIXELS.lock();
    let hot = render_cursor_image(&mut pixels[..], size, zoom);
    let installed = crate::linux::cursor_image(&pixels[..size * size], size);
    drop(pixels);
    if installed {
        LINUX_CURSOR_HOT.store(hot, Ordering::Relaxed);
        LINUX_CURSOR.store(true, Ordering::Release);
    }
    serial::format(format_args!(
        "AEROS_GPU_CURSOR linux={installed} size={size} zoom={zoom}\n"
    ));
}

fn linux_cursor_set(at: Option<Point>, visible: bool) -> bool {
    #[cfg(feature = "linux-drivers")]
    {
        let (x, y) = match at {
            Some(at) => {
                LINUX_CURSOR_AT.store(
                    ((at.x as u32 as u64) << 32) | at.y as u32 as u64,
                    Ordering::Relaxed,
                );
                (at.x, at.y)
            }
            None => {
                let packed = LINUX_CURSOR_AT.load(Ordering::Relaxed);
                ((packed >> 32) as u32 as i32, packed as u32 as i32)
            }
        };
        let hot = LINUX_CURSOR_HOT.load(Ordering::Relaxed);
        if crate::linux::cursor_move(x - hot, y - hot, visible) {
            return true;
        }
        LINUX_CURSOR.store(false, Ordering::Release);
        serial::line("AEROS_GPU_CURSOR linux=lost");
    }
    let _ = (at, visible);
    false
}

/// Where desktop passes spend their time while Linux windows are up, to
/// find what holds the pointer back: an `AEROS_CURSOR_LAG` line in BOOT.LOG
/// every 5 seconds (the first 120).
mod lag {
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    pub const PASS: usize = 0;
    pub const REDRAW: usize = 1;
    pub const FAST: usize = 2;
    #[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
    pub const VBLANK: usize = 3;
    #[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
    pub const POLL: usize = 4;
    pub const POINTER: usize = 5;
    pub const MOVE: usize = 6;
    pub const GAP: usize = 7;
    pub const HALT: usize = 8;
    const KINDS: usize = 9;
    const NAMES: [&str; KINDS] = [
        "pass", "redraw", "fast", "vblank", "poll", "pointer", "move", "gap", "halt",
    ];

    static COUNT: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
    static SUM: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
    static MAX: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
    static SINCE: AtomicU64 = AtomicU64::new(0);
    static LINES: AtomicU64 = AtomicU64::new(0);
    static LAST_MOVE: AtomicU64 = AtomicU64::new(0);
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    pub fn now() -> u64 {
        crate::time::monotonic_nanoseconds()
    }

    pub fn note(kind: usize, nanoseconds: u64) {
        if !ACTIVE.load(Relaxed) {
            return;
        }
        let micros = nanoseconds / 1_000;
        if let (Some(count), Some(sum), Some(max)) = (COUNT.get(kind), SUM.get(kind), MAX.get(kind))
        {
            count.fetch_add(1, Relaxed);
            sum.fetch_add(micros, Relaxed);
            max.fetch_max(micros, Relaxed);
        }
    }

    pub fn since(kind: usize, start: u64) {
        note(kind, now().saturating_sub(start));
    }

    /// A pointer move reached the screen: the gap since the previous one
    /// counts when the pointer was moving all along (under half a second).
    pub fn moved(at: u64) {
        let previous = LAST_MOVE.swap(at, Relaxed);
        let gap = at.saturating_sub(previous);
        if previous != 0 && gap < 500_000_000 {
            note(GAP, gap);
        }
    }

    /// Called once per pass: starts or stops counting and writes the line.
    pub fn report(active: bool) {
        let now = now();
        let was = ACTIVE.swap(active, Relaxed);
        if !active || !was {
            for kind in 0..KINDS {
                COUNT[kind].store(0, Relaxed);
                SUM[kind].store(0, Relaxed);
                MAX[kind].store(0, Relaxed);
            }
            SINCE.store(now, Relaxed);
            return;
        }
        if now.saturating_sub(SINCE.load(Relaxed)) < 5_000_000_000 || LINES.load(Relaxed) >= 120 {
            return;
        }
        LINES.fetch_add(1, Relaxed);
        SINCE.store(now, Relaxed);
        let mut line = crate::shell::Text::<640>::new();
        let _ = core::fmt::Write::write_str(&mut line, "AEROS_CURSOR_LAG");
        for kind in 0..KINDS {
            let count = COUNT[kind].swap(0, Relaxed);
            let sum = SUM[kind].swap(0, Relaxed);
            let max = MAX[kind].swap(0, Relaxed);
            let _ = core::fmt::Write::write_fmt(
                &mut line,
                format_args!(
                    " {}={}/{}/{}us",
                    NAMES[kind],
                    count,
                    sum.checked_div(count).unwrap_or(0),
                    max
                ),
            );
        }
        crate::serial::line(line.as_str());
    }
}

/// Whether the GPU's cursor is on screen, so `pump_cursor` may move it.
static CURSOR_PUMP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static PUMPED_AT: AtomicU64 = AtomicU64::new(u64::MAX);

/// Moves the GPU's cursor to the pointer in the middle of a frame, so a slow
/// redraw (glass) doesn't hold the pointer back until the frame is done.
pub(crate) fn pump_cursor() {
    if !CURSOR_PUMP.load(Ordering::Relaxed) || !hw_cursor_active() || !crate::mouse::ready() {
        return;
    }
    let pointer = crate::mouse::state();
    let packed = (pointer.x as u32 as u64) << 32 | pointer.y as u32 as u64;
    if PUMPED_AT.swap(packed, Ordering::Relaxed) != packed
        && !move_hw_cursor(Point::new(pointer.x, pointer.y))
    {
        CURSOR_PUMP.store(false, Ordering::Relaxed);
    }
}

/// Moves the GPU's cursor; false when AerOS must draw the pointer itself.
fn move_hw_cursor(at: Point) -> bool {
    if crate::virtio_gpu::cursor_active() {
        crate::virtio_gpu::move_cursor(at.x, at.y);
        lag::moved(lag::now());
        return true;
    }
    let start = lag::now();
    let moved = LINUX_CURSOR.load(Ordering::Acquire) && linux_cursor_set(Some(at), true);
    let end = lag::now();
    lag::note(lag::MOVE, end.saturating_sub(start));
    if moved {
        lag::moved(end);
    }
    moved
}

/// Shows or hides the GPU's cursor (hidden while a guest draws its own).
fn hw_cursor_visible(visible: bool) {
    CURSOR_PUMP.store(visible, Ordering::Relaxed);
    crate::virtio_gpu::set_cursor_visible(visible);
    if LINUX_CURSOR.load(Ordering::Acquire) {
        linux_cursor_set(None, visible);
    }
}

impl CursorSprite {
    const fn new() -> Self {
        Self {
            x: 0,
            y: 0,
            visible: false,
            hidden: false,
        }
    }

    fn erase(&mut self, frame: &mut FrameBuffer) {
        if hw_cursor_active() {
            return;
        }
        if self.visible {
            let required = frame.info().stride.saturating_mul(frame.height());
            if required <= screen_capacity() {
                let zoom = cursor_zoom(frame);
                // The halo reaches one pointer pixel (`zoom` screen pixels)
                // past the outline.
                let margin = zoom + 1;
                frame.restore_region(
                    &screen_copy()[..required],
                    self.x - CURSOR_HOT.0 * zoom - margin,
                    self.y - CURSOR_HOT.1 * zoom - margin,
                    CURSOR_SIZE * zoom as usize + 2 * margin as usize,
                    CURSOR_SIZE * zoom as usize + 2 * margin as usize,
                );
            }
            self.visible = false;
        }
    }

    fn paint(&mut self, frame: &mut FrameBuffer, at: Point) {
        if self.hidden {
            return;
        }
        #[cfg(feature = "linux-drivers")]
        if !self.visible {
            adopt_linux_cursor(frame);
        }
        if hw_cursor_active() {
            let moved = !self.visible || self.x != at.x || self.y != at.y;
            if !moved || move_hw_cursor(at) {
                self.x = at.x;
                self.y = at.y;
                self.visible = true;
                CURSOR_PUMP.store(true, Ordering::Relaxed);
                return;
            }
            CURSOR_PUMP.store(false, Ordering::Relaxed);
        }
        self.x = at.x;
        self.y = at.y;
        draw_cursor_at(frame, at.x, at.y);
        self.visible = true;
    }
}

/// Saves the screen as a picture in `/home/Pictures` and says so.
fn save_screenshot(frame: &FrameBuffer, part: Option<Rect>) {
    match crate::screenshot::save(frame, part) {
        Ok(path) => {
            serial::format(format_args!("AEROS_SCREENSHOT_SAVED {}\n", path.as_str()));
            crate::notify::push(3, "Screenshot", "Saved to your Pictures folder");
        }
        Err(failure) => {
            serial::line("AEROS_SCREENSHOT_FAILED");
            let why = if failure == crate::screenshot::ScreenshotError::NoStorage {
                "There is no disk to keep it on."
            } else {
                "It could not be saved. Is the disk full?"
            };
            crate::notify::push(1, "Screenshot", why);
        }
    }
}

fn cursor_target(frame: &FrameBuffer) -> Point {
    if crate::mouse::ready() {
        let pointer = crate::mouse::state();
        Point::new(pointer.x, pointer.y)
    } else {
        Point::new(frame.width() as i32 / 2, frame.height() as i32 / 2)
    }
}

fn extract_html_element(
    document: &[u8],
    opening: &[u8],
    closing: &[u8],
    output: &mut [u8],
) -> usize {
    let Some(start) = document
        .windows(opening.len())
        .position(|window| window.eq_ignore_ascii_case(opening))
        .map(|position| position + opening.len())
    else {
        return 0;
    };
    let Some(length) = document[start..]
        .windows(closing.len())
        .position(|window| window.eq_ignore_ascii_case(closing))
    else {
        return 0;
    };
    let length = length.min(output.len());
    output[..length].copy_from_slice(&document[start..start + length]);
    length
}

/// `text` cut to what fits in `width` pixels, with dots where it was cut.
fn fitted_text(font: RasterFont, text: &str, size: i32, width: i32) -> shell::Text<96> {
    let mut shown: shell::Text<96> = shell::Text::new();
    if font.text_width(text, size) <= width && shown.push_str_checked(text) {
        return shown;
    }
    let room = width - font.text_width("...", size);
    let mut end = text.len().min(90);
    while end > 0
        && (!text.is_char_boundary(end)
            || text
                .get(..end)
                .is_none_or(|start| font.text_width(start, size) > room))
    {
        end -= 1;
    }
    let mut cut: shell::Text<96> = shell::Text::new();
    let _ = write!(cut, "{}...", text.get(..end).unwrap_or("").trim_end());
    cut
}

fn centered_text(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    value: &str,
    height: i32,
    color: Color,
) {
    let physical = layout.rect(bounds);
    let physical_height = layout.scale.logical(height);
    let width = font.text_width(value, physical_height);
    painter.text(
        font,
        Point::new(
            physical.x + physical.width.saturating_sub(width) / 2,
            physical.y + physical.height.saturating_sub(physical_height) / 2,
        ),
        value,
        physical_height,
        color,
    );
}

/// The feather as ASCII art (the Terminal's banner and the sign-in avatar).
const AEROS_LOGO: &str = r"                                                 .-+%@@#.     :#@#-.
                                            .-%@@@@@@@@=    :#@@@@@@%:.
                                        ..=@@@@@@@@@@@%.  .*@@@@@@@@@@@-.
                                      .=#@@@@@@@@@@@@@+ :*@@@@@@@@@@@@@@%-.
                                    .+@@@@@@@@@@@@@@@@:*@@@@@@@@@@@@@@@@@@%=.
                                  .*@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@#-.
                                 =@@@@@@@@@@@@@@@@@@@@@@@@@@@@@= .+@@@@@@@@@@@@@@@@%###%@@@@@@@%=
                               :%@@@@@@@@@@@@@@@@@@@@@@@@@@@@@+.  -%@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@-
                             .=@@@@@@@@@@@@@@@@%**@@@@@@@@@@@*.  .*@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@*
                            .*@@@@@@@@@@@@@@@@*.  -%@@@@@@@@%:   +@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@+
                           .*@@@@@@@@@@@@@@@@#:  .+@@@@@@@@@-   -@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@:
                           +@@@@@@@@@@@@@@@@%-   -@@@@@@@@@+   .@@@@@@@@@@@@@@@@@%=:-%@@@@@@@@@@@=
                          -@@@@@@@@@@@@@@@@@+   .@@@@@@@@@*   .#@@@@@@@@@@@@@#=.      =@@@@@@@@@+
                         .@@@@@@@@@@@@@@@@@#   .%@@@@@@@@%.  .*@@@@@@@@@#+-.          +@@@@@@@@=.
     .@@@@.              +@@@@@@@@@@@@@@@@%.  .*@@@@@@@@@-. .=@@@@%*=-.           .-+%@@@@@@@@=.
   @@@@.@@@@@@@@@@@@.   .#@@@@@@@@@@@@@@@@:   =@@@@@@@@@+.  .=-:..            .=#%@@@@@@@@@@%-
   @@           .....@-=+#%@@@@@@@@@@@@@@=.  -%@@@@%#+=:..                .-*@@@@@@@@@@@@@@@#.
   @@.                                                            ...-*@@@@@@@@@@@@@@@@@@@-
    @@@@@@@..                                                     .:=#%@@@@@@@@@@@@@@@@@*:
        ..@@@@@@@@@@@@..                           .:-=+*#%@@#+-.      .-+#@@@@@@@@@@@%-.
                  ...@@@-=%%%%%%%#######+:.      .:=#@@@@@@@@@@@@%#=.      .-%@@@@@@@=.
                          =@@@@@@@@@@@@@@@@@%=.      ..:*@@@@@@@@@@@@@@+:   :#@@@@@+.
                           =@@@@@@@@@@@@@@@@@@@@@+:..      .+%@@@@@@@@@@@@@@@@@@@+.
                           .=@@@@@@@@@@@@@@@@@@@@@@@@*-:.    :#@@@@@@@@@@@@@@@%=
                            .:#@@@@@@@@@@@=@@@@@@@@@@@@@@%+--*@@@@@@@@@@@@@@#-.
                              .-%@@@@@@@@*.+@@@@@@@@@@@@@@@@@@@#=%@@@@@@@%=.
                                .:*@@@@@@-..#@@@@@@@@@@@@@@@@@@@ .:#@@@=..
                                    :#@@%:  :%@@@@@@@@@@@@@@@@@@:
                                       ...  .=@@@@@@@@@@@@@%%*=:
                                              ...::::::..";

/// Draws ASCII art the way Figma renders it at a few pixels per character:
/// each character is a short dash (denser characters brighter), so its rows
/// read as fine stripes. `origin` is the art's top-left and `cell` a
/// character's width and line height, both in thousandths of a design unit;
/// `turn` is the rotation's cosine and sine in thousandths (clockwise);
/// `dash` the dash width in pixels.
fn draw_ascii_art(
    painter: &mut Painter<'_>,
    layout: Layout,
    origin: (i32, i32),
    cell: (i32, i32),
    turn: (i32, i32),
    dash: i32,
) {
    let base = layout.point(Point::new(0, 0));
    let to_pixels = |milli: i64| (milli * i64::from(layout.scale.logical(1000)) / 1_000_000) as i32;
    for (row, line) in AEROS_LOGO.lines().enumerate() {
        for (column, character) in line.bytes().enumerate() {
            let alpha = match character {
                b'@' => 255,
                b'%' | b'#' => 215,
                b'*' | b'+' | b'=' => 165,
                b'-' | b':' => 115,
                b'.' => 75,
                _ => continue,
            };
            let x = i64::from(column as i32 * cell.0 + cell.0 / 2);
            let y = i64::from(row as i32 * cell.1 + cell.1 * 6 / 10);
            let turned_x =
                i64::from(origin.0) + (x * i64::from(turn.0) - y * i64::from(turn.1)) / 1000;
            let turned_y =
                i64::from(origin.1) + (x * i64::from(turn.1) + y * i64::from(turn.0)) / 1000;
            painter.fill_rounded_rect(
                Rect::new(
                    base.x + to_pixels(turned_x),
                    base.y + to_pixels(turned_y),
                    dash,
                    1,
                ),
                CornerRadii::all(0),
                Rgba::new(255, 255, 255, alpha),
            );
        }
    }
}

/// White text with Figma's default inner shadow (a soft dark band along the
/// top of each letter), optionally inside a 1-pixel outline of `stroke`.
#[allow(clippy::too_many_arguments)]
fn shadowed_text(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    value: &str,
    height: i32,
    stroke: Option<Color>,
) {
    let physical = layout.rect(bounds);
    let size = layout.scale.logical(height);
    let origin = Point::new(
        physical.x + physical.width.saturating_sub(font.text_width(value, size)) / 2,
        physical.y + physical.height.saturating_sub(size) / 2,
    );
    if let Some(stroke) = stroke {
        for (dx, dy) in [
            (-1, 0),
            (1, 0),
            (0, -1),
            (0, 1),
            (-1, -1),
            (1, -1),
            (-1, 1),
            (1, 1),
        ] {
            painter.text(
                font,
                Point::new(origin.x + dx, origin.y + dy),
                value,
                size,
                stroke,
            );
        }
    }
    painter.text(font, origin, value, size, Color::rgb(192, 192, 192));
    painter.text(
        font,
        Point::new(origin.x, origin.y + (size / 24).max(1)),
        value,
        size,
        Color::rgb(255, 255, 255),
    );
}

impl DesktopState {
    /// "Forgot password?" appears on the sign-in screen after a wrong password.
    fn reset_link_shown(&self) -> bool {
        self.lockout.failures() > 0
    }
}
/// Text as Figma's Glass effect draws it on the lock screen: the scene behind
/// shows through a 10% white fill, a 1-pixel #838383 stroke runs outside
/// each letter, and the light (from the upper right) catches the edges.
fn glass_centered_text(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    value: &str,
    height: i32,
) {
    let physical = layout.rect(bounds);
    let size = layout.scale.logical(height);
    let width = font.text_width(value, size);
    let origin = Point::new(
        physical.x + physical.width.saturating_sub(width) / 2,
        physical.y + physical.height.saturating_sub(size) / 2,
    );
    let behind = painter
        .color_at(Point::new(
            physical.x + physical.width / 2,
            origin.y + size / 2,
        ))
        .unwrap_or(Color::rgb(120, 150, 160));
    let white = Color::rgb(255, 255, 255);
    let at = |dx: i32, dy: i32| Point::new(origin.x + dx, origin.y + dy);
    for (dx, dy) in [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ] {
        painter.text(font, at(dx, dy), value, size, Color::rgb(131, 131, 131));
    }
    painter.text(font, at(1, -1), value, size, mix_color(behind, white, 620));
    painter.text(font, at(0, 0), value, size, mix_color(behind, white, 130));
}

/// One row of a program's screen in the Terminal: runs of cells that share
/// attributes, reverse video as a light bar, the eight ANSI colours.
fn draw_screen_row(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    origin: Point,
    screen: &vt::Screen,
    row: usize,
) {
    const PALETTE: [(u8, u8, u8); 8] = [
        (120, 128, 136),
        (240, 110, 100),
        (120, 210, 140),
        (230, 200, 100),
        (110, 160, 240),
        (200, 130, 230),
        (100, 210, 220),
        (230, 233, 236),
    ];
    let size = layout.scale.logical(11);
    let origin = layout.point(origin);
    let (cells, attrs) = (&screen.cells[row], &screen.attrs[row]);
    // A reverse-video bar runs on past the text (a status line of blanks).
    let end = attrs
        .iter()
        .rposition(|&attribute| attribute & vt::REVERSE != 0)
        .map_or(0, |at| at + 1)
        .max(screen.line(row).len());
    let mut start = 0;
    while start < end {
        let attribute = attrs[start];
        let mut stop = start + 1;
        while stop < end && attrs[stop] == attribute {
            stop += 1;
        }
        let run = core::str::from_utf8(&cells[start..stop]).unwrap_or("");
        let before = core::str::from_utf8(&cells[..start]).unwrap_or("");
        let x = origin.x + font.text_width(before, size);
        let (red, green, blue) =
            vt::colour(attribute).map_or((206, 212, 218), |index| PALETTE[usize::from(index)]);
        let mut colour = if attribute & vt::BOLD != 0 {
            Color::rgb(
                red.saturating_add(30),
                green.saturating_add(30),
                blue.saturating_add(30),
            )
        } else {
            Color::rgb(red, green, blue)
        };
        if attribute & vt::REVERSE != 0 {
            painter.fill_rounded_rect(
                Rect::new(
                    x,
                    origin.y,
                    font.text_width(run, size),
                    layout.scale.logical(14),
                ),
                CornerRadii::all(0),
                Rgba::new(colour.red, colour.green, colour.blue, 235),
            );
            colour = Color::rgb(16, 19, 24);
        }
        painter.text(font, Point::new(x, origin.y), run, size, colour);
        start = stop;
    }
}

fn text(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    origin: Point,
    value: &str,
    height: i32,
    color: Color,
) {
    painter.text(
        font,
        layout.point(origin),
        value,
        layout.scale.logical(height),
        color,
    );
}

fn frost(
    painter: &mut Painter<'_>,
    layout: Layout,
    bounds: Rect,
    radii: CornerRadii,
    style: FrostStyle,
    seed: u32,
) -> FrostReport {
    frost_mode(
        painter,
        layout,
        bounds,
        radii,
        style,
        seed,
        MOTION_CHEAP.load(Ordering::Relaxed),
    )
}

/// Skips the per-pixel blur sampling and paints a flat tint instead. The blur
/// pass is the most expensive part of a redraw (a full box-blur over every
/// pixel under the shape), so mid-motion frames use this to stay near the
/// frame budget; the real frosted look reappears once motion settles.
fn frost_mode(
    painter: &mut Painter<'_>,
    layout: Layout,
    bounds: Rect,
    radii: CornerRadii,
    style: FrostStyle,
    seed: u32,
    cheap: bool,
) -> FrostReport {
    // At rest glass is worked out per pixel (2x2 blocks for big shapes);
    // coarser blocks scaled with the screen showed as pixelated glass on
    // HiDPI panels, so they are kept for frames in motion only.
    let large = bounds.width * bounds.height > 60_000;
    let step = if cheap {
        3 * hidpi_step(layout)
    } else if large {
        2
    } else {
        1
    };
    painter.frosted_rounded_rect_stepped(
        layout.rect(bounds),
        layout.radii(radii),
        layout.frost(style),
        seed,
        step,
    )
}

/// Frost block size grows with the layout scale: a 2x2 block at 1x is the
/// same size on screen as a 6x6 one at 3x, and the blur under it is smooth.
fn hidpi_step(layout: Layout) -> usize {
    (layout.scale.logical(1000) / 1000).clamp(1, 3) as usize
}

fn dock_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 14,
        saturation_percent: 100,
        brightness_percent: 100,
        tint: Rgba::new(0, 0, 0, 3),
        border: Rgba::new(110, 110, 110, 190),
        border_width: 1,
        inner_highlight: Rgba::new(255, 255, 255, 34),
        inner_shadow: Rgba::new(0, 0, 0, 64),
        inner_shadow_offset: Point::new(5, 5),
        inner_shadow_softness: 6,
        shadow: Rgba::transparent(),
        shadow_offset: Point::new(0, 0),
        shadow_spread: 0,
        shadow_softness: 0,
        noise_alpha: 4,
    }
}

fn time_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 9,
        saturation_percent: 110,
        brightness_percent: 103,
        tint: Rgba::new(73, 73, 73, 51),
        border: Rgba::transparent(),
        border_width: 0,
        inner_highlight: Rgba::new(255, 255, 255, 25),
        inner_shadow: Rgba::new(0, 0, 0, 28),
        inner_shadow_offset: Point::new(4, 4),
        inner_shadow_softness: 10,
        shadow: Rgba::transparent(),
        shadow_offset: Point::new(0, 0),
        shadow_spread: 0,
        shadow_softness: 0,
        noise_alpha: 4,
    }
}

fn window_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 18,
        saturation_percent: 108,
        brightness_percent: 108,
        tint: Rgba::new(188, 222, 232, 70),
        border: Rgba::new(230, 245, 249, 115),
        border_width: 1,
        inner_highlight: Rgba::new(255, 255, 255, 34),
        inner_shadow: Rgba::new(0, 0, 0, 35),
        inner_shadow_offset: Point::new(6, 6),
        inner_shadow_softness: 9,
        shadow: Rgba::new(0, 0, 0, 55),
        shadow_offset: Point::new(0, 5),
        shadow_spread: 1,
        shadow_softness: 10,
        noise_alpha: 5,
    }
}

static WALLPAPER_CACHE_KEY: AtomicU64 = AtomicU64::new(0);

/// `region`, when given, restricts the repaint to that sub-rectangle instead
/// of the full screen. Only safe to use once the wallpaper is already on
/// screen from a prior full paint (e.g. mid-animation) — a cold cache always
/// repaints everything regardless of `region`.
fn draw_wallpaper(frame: &mut FrameBuffer) {
    if !wallpaper_valid() || frame.width() == 0 || frame.height() == 0 {
        frame.vertical_gradient(Color::rgb(91, 174, 216), Color::rgb(17, 66, 76));
        return;
    }
    let info = frame.info();
    let required = info.stride.saturating_mul(info.height);
    if required <= screen_capacity() {
        let key = ((info.width as u64) << 40)
            ^ ((info.height as u64) << 20)
            ^ info.stride as u64
            ^ (wallpaper::frame_generation() << 52)
            ^ 1;
        let was_cached = WALLPAPER_CACHE_KEY.load(Ordering::Acquire) == key;
        if !was_cached {
            match live_background(frame, key) {
                LiveFrame::Ready(shown) => WALLPAPER_CACHE_KEY.store(shown, Ordering::Release),
                LiveFrame::Pending => {}
                LiveFrame::InPlace => {
                    render_wallpaper_into(frame, &mut wallpaper_buffer()[..required]);
                    WALLPAPER_CACHE_KEY.store(key, Ordering::Release);
                }
            }
        }
        let cache = wallpaper_buffer();
        // The same key always means the same picture in the same buffer.
        let shown =
            WALLPAPER_CACHE_KEY.load(Ordering::Acquire) ^ (cache.as_ptr() as u64).rotate_left(17);
        let _ = frame.restore_wallpaper(&cache[..required], shown);
        return;
    }
    render_wallpaper_direct(frame);
}

fn render_wallpaper_into(frame: &FrameBuffer, cache: &mut [u32]) {
    let info = frame.info();
    let source = wallpaper::source();
    let (start_x, start_y, visible_width, visible_height, width_divisor, height_divisor) =
        wallpaper_projection(&source, info.width, info.height);
    if let (Some(warp), wallpaper::Source::Picture(rgba, width, height)) =
        (wallpaper::warp(&source), &source)
        && info.width / LIVE_STEP + 2 <= wallpaper::LIVE_COLUMNS
    {
        let (picture, halved) = match wallpaper::half_picture() {
            Some(half) => (half, true),
            None => ((*rgba, *width, *height), false),
        };
        render_live_wallpaper(
            frame,
            cache,
            warp,
            picture,
            halved,
            (
                start_x,
                start_y,
                visible_width,
                visible_height,
                width_divisor,
                height_divisor,
            ),
            (0, info.height),
            0,
        );
        return;
    }
    for y in 0..info.height {
        let source_y = start_y + visible_height * y as u64 / height_divisor;
        let row = y * info.stride;
        for x in 0..info.width {
            let source_x = start_x + visible_width * x as u64 / width_divisor;
            let index = row + x;
            if index >= cache.len() {
                continue;
            }
            cache[index] = frame.pack_color(sample_wallpaper(&source, source_x, source_y));
        }
    }
}

/// Live wallpaper frames on a spare core: the desktop keeps showing the last
/// finished frame (and the pointer keeps moving) while the next one renders.
enum LiveFrame {
    /// A new frame was swapped in; it shows the wallpaper for this key.
    Ready(u64),
    /// One is being rendered: keep the last.
    Pending,
    /// Not a live frame, or no core / memory to spare: render it here.
    InPlace,
}

type LiveInput = (
    FrameBufferInfo,
    wallpaper::Warp,
    (&'static [u8], usize, usize),
    bool,
    (u64, u64, u64, u64, u64, u64),
);

struct LiveJobInput(core::cell::UnsafeCell<Option<LiveInput>>);
// SAFETY: written by the desktop only while no job runs (state 0), read by
// the job only while it runs (state 1).
unsafe impl Sync for LiveJobInput {}

static LIVE_JOB_INPUT: LiveJobInput = LiveJobInput(core::cell::UnsafeCell::new(None));
/// 0 idle, 1 rendering, 2 finished (the back buffer holds `LIVE_JOB_KEY`).
static LIVE_JOB_STATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static LIVE_JOB_KEY: AtomicU64 = AtomicU64::new(0);
static LIVE_JOB_CPU: AtomicUsize = AtomicUsize::new(0);
static LIVE_JOB_STARTED_NS: AtomicU64 = AtomicU64::new(0);
/// How many horizontal bands the current frame is split into, one per core.
static LIVE_BANDS: AtomicUsize = AtomicUsize::new(1);
/// Bands of the current frame still rendering.
static LIVE_PENDING: AtomicUsize = AtomicUsize::new(0);
/// Processors holding a band of the current frame (bit per CPU).
static LIVE_JOB_CPUS: AtomicU64 = AtomicU64::new(0);

/// Renders band `band` of `LIVE_BANDS` into the back buffer; the last band
/// to finish marks the frame done.
fn live_job(band: u64) {
    let band = band as usize;
    // SAFETY: see `LiveJobInput`.
    if let Some((info, warp, picture, halved, projection)) = unsafe { *LIVE_JOB_INPUT.0.get() } {
        let back = screen_slice(&SCREEN.wallpaper_back);
        let required = info.stride * info.height;
        if back.len() >= required {
            let target = FrameBufferInfo {
                address: back.as_mut_ptr(),
                size: required * core::mem::size_of::<u32>(),
                ..info
            };
            let frame = unsafe { FrameBuffer::new(target) };
            let bands = LIVE_BANDS.load(Ordering::Acquire).max(1);
            let per = info.height.div_ceil(bands).div_ceil(LIVE_STEP) * LIVE_STEP;
            let top = (band * per).min(info.height);
            let bottom = (top + per).min(info.height);
            if top < bottom {
                render_live_wallpaper(
                    &frame,
                    &mut back[..required],
                    warp,
                    picture,
                    halved,
                    projection,
                    (top, bottom),
                    band,
                );
            }
        }
    }
    if LIVE_PENDING.fetch_sub(1, Ordering::AcqRel) == 1 {
        LIVE_JOB_STATE.store(2, Ordering::Release);
    }
}

fn live_background(frame: &FrameBuffer, key: u64) -> LiveFrame {
    let source = wallpaper::source();
    let (Some(warp), &wallpaper::Source::Picture(rgba, width, height)) =
        (wallpaper::warp(&source), &source)
    else {
        return if LIVE_JOB_STATE.load(Ordering::Acquire) == 1 {
            LiveFrame::Pending
        } else {
            LiveFrame::InPlace
        };
    };
    if SCREEN.wallpaper_back.load(Ordering::Acquire) == 0
        || frame.width() / LIVE_STEP + 2 > wallpaper::LIVE_COLUMNS
    {
        return LiveFrame::InPlace;
    }
    match LIVE_JOB_STATE.load(Ordering::Acquire) {
        1 => return LiveFrame::Pending,
        2 => {
            // Show the finished frame: swap it with the one on screen.
            let used = LIVE_JOB_CPUS.swap(0, Ordering::AcqRel);
            for cpu in (0..64).filter(|cpu| used & (1 << cpu) != 0) {
                let _ = crate::smp::reap_job(cpu);
            }
            let front = SCREEN.wallpaper.load(Ordering::Acquire);
            let back = SCREEN.wallpaper_back.swap(front, Ordering::AcqRel);
            SCREEN.wallpaper.store(back, Ordering::Release);
            let shown = LIVE_JOB_KEY.load(Ordering::Acquire);
            LIVE_JOB_STATE.store(0, Ordering::Release);
            static FIRST: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(true);
            if FIRST.swap(false, Ordering::Relaxed) {
                serial::format(format_args!(
                    "AEROS_LIVE_WALLPAPER background cpu={}\n",
                    LIVE_JOB_CPU.load(Ordering::Relaxed)
                ));
            }
            return LiveFrame::Ready(shown);
        }
        _ => {}
    }
    let now = crate::time::monotonic_nanoseconds();
    let online = crate::smp::online_mask();
    let spare: u64 = (2..64)
        .filter(|cpu| online & (1 << cpu) != 0)
        .map(|cpu| 1u64 << cpu)
        .sum();
    let bands = (spare.count_ones() as usize).clamp(1, LIVE_MAX_BANDS);
    // Big panels pace frames so presenting them leaves the desktop core time
    // for input and the pointer: 30 a second when cores share the work.
    let big = frame.width() * frame.height() > 2_400_000;
    let pace = if bands > 1 { 33_000_000 } else { 50_000_000 };
    if big && now.saturating_sub(LIVE_JOB_STARTED_NS.load(Ordering::Relaxed)) < pace {
        return LiveFrame::Pending;
    }
    let info = frame.info();
    let (picture, halved) = match wallpaper::half_picture() {
        Some(half) => (half, true),
        None => ((rgba, width, height), false),
    };
    let projection = wallpaper_projection(&source, info.width, info.height);
    // SAFETY: no job is running (state 0).
    unsafe { *LIVE_JOB_INPUT.0.get() = Some((info, warp, picture, halved, projection)) };
    LIVE_JOB_KEY.store(key, Ordering::Release);
    LIVE_BANDS.store(bands, Ordering::Release);
    LIVE_PENDING.store(bands, Ordering::Release);
    LIVE_JOB_CPUS.store(0, Ordering::Release);
    LIVE_JOB_STATE.store(1, Ordering::Release);
    let remembered = LIVE_JOB_CPU.load(Ordering::Relaxed);
    let mut order = [0usize; 64];
    let mut count = 0;
    if remembered >= 2 && spare & (1 << remembered) != 0 {
        order[0] = remembered;
        count = 1;
    }
    for cpu in (2..64).rev() {
        if spare & (1 << cpu) != 0 && cpu != remembered {
            order[count] = cpu;
            count += 1;
        }
    }
    let mut next = 0;
    let mut started_any = false;
    for band in 0..bands {
        let mut started = false;
        while next < count && !started {
            let cpu = order[next];
            next += 1;
            // A finished job nobody collected (the boot-image hash) still
            // holds its processor's slot.
            let _ = crate::smp::reap_job(cpu);
            if crate::smp::start_job(cpu, live_job, band as u64) {
                started = true;
                LIVE_JOB_CPUS.fetch_or(1 << cpu, Ordering::AcqRel);
                if band == 0 {
                    LIVE_JOB_CPU.store(cpu, Ordering::Relaxed);
                }
            }
        }
        if started {
            started_any = true;
        } else if started_any {
            // No core left for this band: draw it here.
            live_job(band as u64);
        } else {
            break;
        }
    }
    if !started_any {
        static TOLD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        if !TOLD.swap(true, Ordering::Relaxed) {
            serial::line("AEROS_LIVE_WALLPAPER no spare core");
        }
        LIVE_JOB_STATE.store(0, Ordering::Release);
        return if big {
            LiveFrame::Pending
        } else {
            LiveFrame::InPlace
        };
    }
    LIVE_JOB_STARTED_NS.store(now, Ordering::Relaxed);
    LiveFrame::Pending
}

/// A finished background frame is waiting to be shown.
fn live_frame_waiting() -> bool {
    LIVE_JOB_STATE.load(Ordering::Acquire) == 2
}

const LIVE_STEP: usize = 8;
const LIVE_MAX_BANDS: usize = wallpaper::LIVE_WORKERS;
const LIVE_SHIFT: u32 = LIVE_STEP.trailing_zeros();

/// The live Silk wallpaper, rows `band.0..band.1` (a multiple of
/// `LIVE_STEP` apart), with the scratch rows of `worker`. The warp is worked
/// out every `LIVE_STEP` pixels and interpolated between; the picture is
/// sampled at every other pixel of every other row and smoothly doubled
/// (Silk has no sharp detail to lose).
#[allow(clippy::too_many_arguments)]
fn render_live_wallpaper(
    frame: &FrameBuffer,
    cache: &mut [u32],
    warp: wallpaper::Warp,
    (rgba, picture_width, picture_height): (&[u8], usize, usize),
    halved: bool,
    projection: (u64, u64, u64, u64, u64, u64),
    (band_top, band_bottom): (usize, usize),
    worker: usize,
) {
    let place = |value: i64| {
        if halved {
            ((value - 32_768) >> 1).max(0) as u64
        } else {
            value.max(0) as u64
        }
    };
    let (start_x, start_y, visible_width, visible_height, width_divisor, height_divisor) =
        projection;
    let info = frame.info();
    let (width, height, stride) = (info.width, info.height, info.stride);
    let band_bottom = band_bottom.min(height);
    if height == 0 || (height - 1) * stride + width > cache.len() || band_top >= band_bottom {
        return;
    }
    let columns = width / LIVE_STEP + 2;
    let half_width = width.div_ceil(2);
    let rows = wallpaper::live_rows(worker);
    let (top, rest) = rows.split_at_mut(wallpaper::LIVE_COLUMNS);
    let (bottom, line) = rest.split_at_mut(wallpaper::LIVE_COLUMNS);
    let (mut previous, mut current) = {
        let halves = wallpaper::live_half(worker);
        let (a, b) = halves.split_at_mut(wallpaper::LIVE_HALF);
        (a, b)
    };
    let evaluate = |out: &mut [[i64; 3]], y: usize| {
        let source_y = start_y + visible_height * y as u64 / height_divisor;
        for (column, slot) in out.iter_mut().enumerate().take(columns) {
            let source_x = start_x + visible_width * (column * LIVE_STEP) as u64 / width_divisor;
            let (x, y, light) = warp.apply(source_x, source_y);
            *slot = [x as i64, y as i64, (light as i64) << 16];
        }
    };
    let sample = |line: &[[i64; 3]], out: &mut [u32]| {
        for (half, slot) in out.iter_mut().enumerate().take(half_width) {
            let x = half * 2;
            let (left, right) = (line[x >> LIVE_SHIFT], line[(x >> LIVE_SHIFT) + 1]);
            let u = (x & (LIVE_STEP - 1)) as i64;
            let at = |k: usize| left[k] + (((right[k] - left[k]) * u) >> LIVE_SHIFT);
            let packed = sample_rgba(
                rgba,
                picture_width,
                picture_height,
                place(at(0)),
                place(at(1)),
            );
            let light = (at(2) >> 16).clamp(0, 255) as u32;
            let lift = |shift: u32| (((packed >> shift) & 0xff) + light).min(255) << shift;
            *slot = lift(0) | lift(8) | lift(16);
        }
        out[half_width] = out[half_width - 1];
    };
    let mut written = band_top;
    let mut block_top = band_top;
    while block_top < band_bottom {
        evaluate(top, block_top);
        evaluate(bottom, block_top + LIVE_STEP);
        let mut y = block_top;
        while y < (block_top + LIVE_STEP).min(band_bottom) {
            let t = (y - block_top) as i64;
            for column in 0..columns {
                for k in 0..3 {
                    line[column][k] =
                        top[column][k] + (((bottom[column][k] - top[column][k]) * t) >> LIVE_SHIFT);
                }
            }
            sample(line, current);
            live_row(
                frame,
                &mut cache[y * stride..y * stride + width],
                current,
                None,
            );
            if y > band_top {
                let row = (y - 1) * stride;
                live_row(frame, &mut cache[row..row + width], previous, Some(current));
            }
            written = y;
            core::mem::swap(&mut previous, &mut current);
            y += 2;
        }
        block_top += LIVE_STEP;
    }
    if written + 1 < band_bottom {
        let row = (band_bottom - 1) * stride;
        if band_bottom < height {
            // The last row of a band blends into the next band's first row.
            evaluate(line, band_bottom);
            sample(line, current);
            live_row(frame, &mut cache[row..row + width], previous, Some(current));
        } else {
            live_row(frame, &mut cache[row..row + width], previous, None);
        }
    }
}

/// One screen row from a half-width row of samples (or the blend of two).
fn live_row(frame: &FrameBuffer, out: &mut [u32], first: &[u32], second: Option<&[u32]>) {
    let average = |a: u32, b: u32| (a & b) + (((a ^ b) & 0x00fe_fefe) >> 1);
    let at = |half: usize, odd: bool| {
        let pick = |row: &[u32]| {
            if odd {
                average(row[half], row[half + 1])
            } else {
                row[half]
            }
        };
        match second {
            Some(other) => average(pick(first), pick(other)),
            None => pick(first),
        }
    };
    let shift_of = |color: Color| frame.pack_color(color).trailing_zeros();
    let (red, green, blue) = (
        shift_of(Color::rgb(1, 0, 0)),
        shift_of(Color::rgb(0, 1, 0)),
        shift_of(Color::rgb(0, 0, 1)),
    );
    let fast = red < 32 && green < 32 && blue < 32;
    for (x, pixel) in out.iter_mut().enumerate() {
        let value = at(x / 2, x & 1 == 1);
        *pixel = if fast {
            (value & 0xff) << red | ((value >> 8) & 0xff) << green | ((value >> 16) & 0xff) << blue
        } else {
            frame.pack_color(Color::rgb(
                value as u8,
                (value >> 8) as u8,
                (value >> 16) as u8,
            ))
        };
    }
}

/// Bilinear sample of an RGBA picture at 16.16 coordinates, as 0x00BBGGRR.
#[inline]
fn sample_rgba(rgba: &[u8], width: usize, height: usize, x: u64, y: u64) -> u32 {
    let x0 = ((x >> 16) as usize).min(width - 1);
    let y0 = ((y >> 16) as usize).min(height - 1);
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = ((x >> 8) & 0xff) as u32;
    let fy = ((y >> 8) & 0xff) as u32;
    let pixel = |x: usize, y: usize| {
        let at = (y * width + x) * 4;
        match rgba.get(at..at + 3) {
            Some(bytes) => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]),
            None => 0,
        }
    };
    let mix = |a: u32, b: u32, f: u32| {
        let inverse = 256 - f;
        let red_blue = (((a & 0xff_00ff) * inverse + (b & 0xff_00ff) * f) >> 8) & 0xff_00ff;
        let green = (((a & 0xff00) * inverse + (b & 0xff00) * f) >> 8) & 0xff00;
        red_blue | green
    };
    let top = mix(pixel(x0, y0), pixel(x1, y0), fx);
    let bottom = mix(pixel(x0, y1), pixel(x1, y1), fx);
    mix(top, bottom, fy)
}

/// Moves the live Silk wallpaper on towards the pointer. True when it moved
/// and the desktop needs presenting again.
fn live_wallpaper_tick(frame: &FrameBuffer, state: &mut DesktopState) -> bool {
    let source = wallpaper::source();
    let wallpaper::Source::Picture(_, _, picture_height) = source else {
        return false;
    };
    let info = frame.info();
    let (width, height) = (info.width.max(1) as i64, info.height.max(1) as i64);
    let pointer = crate::mouse::state();
    let (px, py) = (
        (pointer.x as i64).clamp(0, width - 1),
        (pointer.y as i64).clamp(0, height - 1),
    );
    let (start_x, start_y, visible_width, visible_height, width_divisor, height_divisor) =
        wallpaper_projection(&source, info.width, info.height);
    let mouse = (
        (start_x + visible_width * px as u64 / width_divisor) as i64,
        (start_y + visible_height * py as u64 / height_divisor) as i64,
    );
    let par = (
        ((px << 17) / width) - 65_536,
        ((py << 17) / height) - 65_536,
    );
    // Big panels render the warp on a spare core (`live_background`); without
    // one they keep the still picture, as the warp would stall the pointer.
    let affordable = info.width * info.height <= 2_400_000
        || crate::virtio_gpu::cursor_active()
        || SCREEN.wallpaper_back.load(Ordering::Acquire) != 0;
    let now = crate::time::monotonic_nanoseconds();
    let active = affordable
        && state.screen == Screen::Desktop
        && state.app == DesktopApp::None
        && state.overlay == Overlay::None
        && !state.bg_open
        && wallpaper::live_enabled()
        && wallpaper::current() < wallpaper::VALLEY
        // Nice to look at, not worth battery time.
        && !crate::battery::in_use(now);
    let moved = wallpaper::live_step(active, mouse, par, now, picture_height as i64);
    if moved {
        state.motion_until_ns = state.motion_until_ns.max(now + 120_000_000);
    }
    moved || live_frame_waiting()
}

fn wallpaper_size(source: &wallpaper::Source) -> (usize, usize) {
    match *source {
        wallpaper::Source::Valley => (WALLPAPER_WIDTH, WALLPAPER_HEIGHT),
        wallpaper::Source::Picture(_, width, height) => (width, height),
    }
}

fn wallpaper_projection(
    source: &wallpaper::Source,
    width: usize,
    height: usize,
) -> (u64, u64, u64, u64, u64, u64) {
    let (source_width, source_height) = wallpaper_size(source);
    let source_width = source_width as u64;
    let source_height = source_height as u64;
    let destination_width_u64 = width as u64;
    let destination_height_u64 = height as u64;
    let full_width = (source_width.saturating_sub(1)) << 16;
    let full_height = (source_height.saturating_sub(1)) << 16;
    let (start_x, start_y, visible_width, visible_height) =
        if destination_width_u64 * source_height > destination_height_u64 * source_width {
            let scaled = full_width * destination_height_u64 / destination_width_u64;
            (
                0,
                (full_height.saturating_sub(scaled)) / 2,
                full_width,
                scaled,
            )
        } else {
            let scaled = full_height * destination_width_u64 / destination_height_u64;
            (
                (full_width.saturating_sub(scaled)) / 2,
                0,
                scaled,
                full_height,
            )
        };
    (
        start_x,
        start_y,
        visible_width,
        visible_height,
        width.saturating_sub(1).max(1) as u64,
        height.saturating_sub(1).max(1) as u64,
    )
}

fn render_wallpaper_direct(frame: &mut FrameBuffer) {
    let destination_width = frame.width();
    let destination_height = frame.height();
    let source = wallpaper::source();
    let (start_x, start_y, visible_width, visible_height, width_divisor, height_divisor) =
        wallpaper_projection(&source, destination_width, destination_height);
    for y in 0..destination_height {
        let source_y = start_y + visible_height * y as u64 / height_divisor;
        for x in 0..destination_width {
            let source_x = start_x + visible_width * x as u64 / width_divisor;
            frame.pixel(
                x as i32,
                y as i32,
                sample_wallpaper(&source, source_x, source_y),
            );
        }
    }
}

fn sample_wallpaper(source: &wallpaper::Source, x: u64, y: u64) -> Color {
    let (width, height) = wallpaper_size(source);
    let x0 = ((x >> 16) as usize).min(width - 1);
    let y0 = ((y >> 16) as usize).min(height - 1);
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = (x & 0xffff) as u32;
    let fy = (y & 0xffff) as u32;
    let pick = |x: usize, y: usize| match *source {
        wallpaper::Source::Valley => source_color(x, y),
        wallpaper::Source::Picture(rgba, width, _) => {
            let at = (y * width + x) * 4;
            Color::rgb(rgba[at], rgba[at + 1], rgba[at + 2])
        }
    };
    let top = blend_color(pick(x0, y0), pick(x1, y0), fx);
    let bottom = blend_color(pick(x0, y1), pick(x1, y1), fx);
    blend_color(top, bottom, fy)
}

fn blend_color(first: Color, second: Color, amount: u32) -> Color {
    let inverse = 65_536u32.saturating_sub(amount);
    Color::rgb(
        ((first.red as u32 * inverse + second.red as u32 * amount) >> 16) as u8,
        ((first.green as u32 * inverse + second.green as u32 * amount) >> 16) as u8,
        ((first.blue as u32 * inverse + second.blue as u32 * amount) >> 16) as u8,
    )
}

fn source_color(x: usize, y: usize) -> Color {
    let offset = (y * WALLPAPER_WIDTH + x) * 2;
    let value = u16::from_le_bytes([WALLPAPER[offset], WALLPAPER[offset + 1]]);
    Color::rgb(
        (((value >> 11) & 0x1f) as u32 * 255 / 31) as u8,
        (((value >> 5) & 0x3f) as u32 * 255 / 63) as u8,
        ((value & 0x1f) as u32 * 255 / 31) as u8,
    )
}

fn wallpaper_valid() -> bool {
    if let wallpaper::Source::Picture(rgba, width, height) = wallpaper::source() {
        return rgba.len() >= width * height * 4;
    }
    WALLPAPER.len() == WALLPAPER_WIDTH * WALLPAPER_HEIGHT * 2
        && source_color(0, 0) != source_color(0, WALLPAPER_HEIGHT - 1)
        && source_color(WALLPAPER_WIDTH / 2, 0)
            != source_color(WALLPAPER_WIDTH / 2, WALLPAPER_HEIGHT - 1)
}

/// A Linux window between two AerOS ones: each comes over the other when it is
/// chosen, and has the keyboard then.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn linux_stack_self_test() -> bool {
    use StackedWindow::{AerOs, Linux};
    let order = |state: &DesktopState| -> Vec<StackedWindow> {
        state.stack().iter().map(|(_, window)| *window).collect()
    };
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.seamless.enabled = true;
    state.set_app(DesktopApp::Notes);
    state.seamless.slots[0].id = 7;
    state.linux_to_front(7);
    let over = state.app == DesktopApp::None
        && state.seamless.focus == 7
        && order(&state) == [AerOs(DesktopApp::Notes), Linux(7)];
    state.set_app(DesktopApp::Files);
    let under = state.seamless.focus == 0
        && order(&state) == [AerOs(DesktopApp::Notes), Linux(7)]
        && state.app == DesktopApp::Files;
    let files = window_base_rect(DesktopApp::Files);
    // One to one, so a place in the design is one on the screen.
    let layout = Layout {
        scale: Scale::ONE,
        offset: Point::new(0, 0),
    };
    let middle = Point::new(files.x + files.width / 2, files.y + files.height / 2);
    let linux = |state: &DesktopState| state.seamless.slot(7).map_or(0, |slot| slot.height);
    let kept = state.height_at(layout, middle) > linux(&state);
    state.app_close();
    let next = state.app == DesktopApp::None && state.seamless.focus == 7;
    state.set_app(DesktopApp::Notes);
    let forward = state.app == DesktopApp::Notes && order(&state) == [Linux(7)];
    state.linux_to_front(7);
    let away = state.height_at(layout, middle) < linux(&state);
    let before = order(&state);
    state.toggle_desktop();
    let hidden = state.app == DesktopApp::None
        && state.behind == [DesktopApp::None; BEHIND_MAX]
        && state.seamless.is_minimized(7)
        && state.seamless.focus == 0;
    state.toggle_desktop();
    let back =
        !state.seamless.is_minimized(7) && state.seamless.focus == 7 && order(&state) == before;
    over && under && kept && next && forward && away && hidden && back
}

/// Two apps at once: opening a second stacks the first behind it, a click on
/// the one behind brings it forward, its top edge drags it, and closing the
/// front window brings the next forward.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn windows_self_test() -> bool {
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.set_app(DesktopApp::Files);
    state.set_app(DesktopApp::Notes);
    let stacked = state.app == DesktopApp::Notes && state.behind[0] == DesktopApp::Files;
    let files = window_base_rect(DesktopApp::Files);
    let uncovered = Point::new(files.x + 6, files.y + files.height / 2);
    let reachable = !window_base_rect(DesktopApp::Notes).contains(uncovered);
    state.click(uncovered);
    let focused =
        reachable && state.app == DesktopApp::Files && state.behind[0] == DesktopApp::Notes;
    let dragged = window_handle(DesktopApp::Files).is_some_and(|handle| {
        let grab = Point::new(handle.x + 20, handle.y + 5);
        state.click(grab);
        state.drag_window(Point::new(grab.x + 50, grab.y + 30), true);
        state.drag_window(Point::new(grab.x + 50, grab.y + 30), false);
        let moved = window_base_rect(DesktopApp::Files);
        moved.x == files.x + 50 && moved.y == files.y + 30 && state.window_drag.is_none()
    });
    let home = window_home_rect(DesktopApp::Files);
    move_window(DesktopApp::Files, Point::new(home.x, home.y));
    state.app_close();
    let closed = state.app == DesktopApp::Notes && state.behind[0] == DesktopApp::None;
    let with_linux = linux_stack_self_test();
    serial::format(format_args!(
        "AEROS_WINDOWS_MULTI stacked={stacked} focus_behind={focused} top_edge_drag={dragged} close_brings_next={closed} with_linux={with_linux} verified={}
",
        stacked && focused && dragged && closed && with_linux
    ));
    stacked && focused && dragged && closed && with_linux
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn input_self_test() -> bool {
    let mut decoder = KeyDecoder::new();
    let tab = decoder.feed(0x0f) == Some(DesktopKey::Tab);
    let prefix = decoder.feed(0xe0).is_none();
    let right = decoder.feed(0x4d) == Some(DesktopKey::Right);
    let letter = decoder.feed(0x14) == Some(DesktopKey::Character('t'));
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let redraw =
        state.handle(DesktopKey::Apps) == DesktopAction::Redraw && state.overlay == Overlay::Apps;
    let launch = state.handle(DesktopKey::Activate) == DesktopAction::Redraw
        && state.app == DesktopApp::Terminal;
    // Enter opens what the dock has marked, and nothing when nothing is.
    let mut plain = DesktopState::new();
    plain.screen = Screen::Desktop;
    let launch = launch
        && plain.handle(DesktopKey::Activate) == DesktopAction::Idle
        && plain.overlay == Overlay::None;
    // Super+E shows a folder, as the dock's Files does.
    let launch = launch
        && super_shortcut(&mut plain, 0x12) == Some(true)
        && plain.app == DesktopApp::Files
        && !plain.files_path.as_str().is_empty();
    let mut windows = DesktopState::new();
    windows.screen = Screen::Desktop;
    windows.set_app(DesktopApp::Terminal);
    windows.set_app(DesktopApp::Files);
    let (_, open) = windows.open_app_list();
    let both_open = open == 2 && windows.app_is_open(DesktopApp::Terminal);
    let stepped = windows.switcher_step(false) && windows.switcher_open;
    let committed = windows.switcher_commit() && windows.app == DesktopApp::Terminal;
    windows.app_close();
    let (_, remaining) = windows.open_app_list();
    let closed = remaining == 1 && !windows.app_is_open(DesktopApp::Terminal);
    let switcher = both_open && stepped && committed && closed;
    let mut prefs = DesktopState::new();
    prefs.screen = Screen::Desktop;
    prefs.set_app(DesktopApp::Settings);
    let paged = prefs.handle(DesktopKey::Tab) == DesktopAction::Redraw && prefs.settings_page == 1;
    prefs.handle(DesktopKey::Tab);
    prefs.handle(DesktopKey::Tab);
    let before = prefs.settings_cursor;
    prefs.handle(DesktopKey::Tab);
    let listed = prefs.settings_page == 4
        && prefs.handle(DesktopKey::Down) == DesktopAction::Redraw
        && prefs.settings_cursor == before + 1;
    let settings = paged && listed;
    let flags = [
        tab && prefix && right && letter && redraw && launch && switcher && settings,
        files_ui::files_self_test(),
        files_ui::files_create_self_test(),
        windows_self_test(),
        {
            let fits = photos::self_test();
            crate::serial::format(format_args!(
                "AEROS_PHOTOS_WINDOW verified={fits}
"
            ));
            fits
        },
        {
            let mut seed = 0x9e37_79b9_7f4a_7c15u64;
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            let (file, desktop) = icons::self_test(&mut next);
            let desktop = webui::self_test(&mut next) && desktop;
            let desktop = webpages::self_test(&mut next) && desktop;
            let desktop = snap::self_test()
                && idle::self_test()
                && crate::battery::self_test()
                && opener::self_test()
                && crate::font::missing_letters_self_test()
                && folder::self_test()
                && drag::self_test()
                && jobs::self_test()
                && index::self_test()
                && typing::self_test()
                && snip::self_test()
                && timers::self_test(&mut next)
                && crate::rtc::self_test()
                && crate::scheduler::interrupts_self_test()
                && search::units_self_test()
                && clash::self_test()
                && zips::self_test()
                && undo::self_test()
                && trash::self_test()
                && desktop;
            file && desktop
        },
        url_parse_self_test(),
        session_self_test(),
        pointer_self_test(),
        unicode_input_self_test(),
        terminal_edit_self_test(),
        terminal_passwd_self_test(),
    ];
    let ok = flags.iter().all(|flag| *flag);
    if !ok {
        serial::format(format_args!(
            "AEROS_DESKTOP_INPUT_FAILED {flags:?}
"
        ));
    }
    ok
}

/// The real hardware-key path (`KeyDecoder::feed` in text mode, backed by
/// `keymap::translate`), not just `DesktopState::handle`, actually produces
/// and stores a typed non-ASCII character - the point of switching
/// `DesktopKey::Character` from `u8` to `char`. French AZERTY types 'e'
/// (0x03, no shift, no dead key) as a direct check with no dead-key timing
/// involved.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn unicode_input_self_test() -> bool {
    let previous_layout = crate::keymap::layout_index();
    let Some(french) = crate::keymap::find_layout("fr") else {
        return false;
    };
    crate::keymap::set_layout(french);
    let mut decoder = KeyDecoder::new();
    decoder.set_text_mode(true);
    let decoded = decoder.feed(0x03) == Some(DesktopKey::Character('é'));
    let mut state = DesktopState::new();
    let typed = state.push_terminal_input_char('é');
    let stored = typed && state.terminal_input_str() == "é" && state.terminal_input_len == 2;
    state.terminal_input_len = utf8_backspace(&state.terminal_input[..state.terminal_input_len]);
    state.terminal_back = 0;
    let erased_whole_character = state.terminal_input_len == 0;
    // Backspacing an ASCII character still removes exactly one byte.
    let _ = state.push_terminal_input_char('a');
    state.terminal_input_len = utf8_backspace(&state.terminal_input[..state.terminal_input_len]);
    state.terminal_back = 0;
    let ascii_backspace_unaffected = state.terminal_input_len == 0;
    crate::keymap::set_layout(previous_layout);
    decoded && stored && erased_whole_character && ascii_backspace_unaffected
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn terminal_edit_self_test() -> bool {
    let mut state = DesktopState::new();
    for ch in "abc".chars() {
        state.push_terminal_input_char(ch);
    }
    state.terminal_move(DesktopKey::Left);
    state.push_terminal_input_char('X');
    let inserted = state.terminal_input_str() == "abXc";
    state.terminal_backspace();
    let backspaced = state.terminal_input_str() == "abc";
    state.terminal_move(DesktopKey::Home);
    state.terminal_delete();
    let deleted = state.terminal_input_str() == "bc";
    state.terminal_move(DesktopKey::End);
    state.push_terminal_input_char('d');
    let appended = state.terminal_input_str() == "bcd";
    state.terminal_move(DesktopKey::Left);
    state.terminal_move(DesktopKey::Left);
    state.push_terminal_input_char('\u{e9}');
    let accented = state.terminal_input_str() == "b\u{e9}cd";
    state.terminal_backspace();
    state.terminal_move(DesktopKey::Home);
    state.terminal_backspace();
    let edge = state.terminal_input_str() == "bcd";
    inserted && backspaced && deleted && appended && accented && edge
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn pointer_self_test() -> bool {
    let mut launch = DesktopState::new();
    launch.screen = Screen::Desktop;
    let centre = |slot: usize| {
        let icon = dock_icon_rect(slot);
        Point::new(icon.x + icon.width / 2, icon.y + icon.height / 2)
    };
    let terminal =
        launch.click(centre(1)) == DesktopAction::Redraw && launch.app == DesktopApp::Terminal;
    let mut apps = DesktopState::new();
    apps.screen = Screen::Desktop;
    apps.click(centre(0));
    let opened = apps.overlay == Overlay::Apps;
    let mut wake = DesktopState::new();
    let ignored =
        wake.click(Point::new(120, 120)) == DesktopAction::Idle && wake.screen == Screen::Language;
    let advanced = wake.click(Point::new(376, 182)) == DesktopAction::Redraw
        && wake.screen == Screen::Keyboard;
    let scale = Scale::from_milli(1_700).unwrap_or(Scale::ONE);
    let round_trip = (scale.invert(scale.logical(200)) - 200).abs() <= 1;
    let corner = corner_self_test();
    let label = dock_label_self_test(centre(1), centre(2)) && dock_pinned_self_test();
    let flags = [
        terminal, opened, ignored, advanced, round_trip, corner, label,
    ];
    if flags.contains(&false) {
        serial::format(format_args!("AEROS_DESKTOP_POINTER_FAILED {flags:?}\n"));
    }
    !flags.contains(&false)
}

/// A dock icon's name comes after the pointer rested on it, never from the
/// keyboard's highlight, and that highlight ends when the pointer moves.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn dock_label_self_test(first: Point, second: Point) -> bool {
    let start = 10_000_000_000;
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.handle(DesktopKey::Tab);
    let keyboard = state.focus_visible && state.dock_label(start).is_none();
    state.hover_dock(first, start);
    let waits = !state.focus_visible && state.dock_label(start + DOCK_LABEL_NS - 1).is_none();
    let shows = state.dock_label(start + DOCK_LABEL_NS) == Some(1);
    let moved = start + 2 * DOCK_LABEL_NS;
    state.hover_dock(second, moved);
    let restarts =
        state.dock_label(moved).is_none() && state.dock_label(moved + DOCK_LABEL_NS) == Some(2);
    state.hover_dock(Point::new(120, 120), moved);
    let leaves = state.dock_label(moved + 2 * DOCK_LABEL_NS).is_none();
    state.handle(DesktopKey::Apps);
    state.set_overlay(Overlay::None);
    let launcher = !state.focus_visible;
    keyboard && waits && shows && restarts && leaves && launcher
}

/// An app kept in the dock is found under the pointer, floats up with its
/// neighbours and gets its name, as the built-in icons do.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn dock_pinned_self_test() -> bool {
    let icon = dock_pinned_rect(1);
    let at = Point::new(icon.x + icon.width / 2, icon.y + icon.height / 2);
    let second = DOCK_BUTTONS.len() + 1;
    let found = dock_place_at(at, 2) == Some(second) && dock_place_at(at, 0).is_none();
    let start = 10_000_000_000;
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.hover_index = second;
    state.hover_at_ns = start;
    let risen = start + 1_000_000_000;
    let (own, beside) = (
        state.dock_lift(second, risen),
        state.dock_lift(second - 1, risen),
    );
    let lifts = state.dock_lift(second, start) == 0
        && own == search::DOCK_LIFT
        && (1..own).contains(&beside)
        && state.dock_lift(1, risen) == 0;
    let named = state.dock_label(start + DOCK_LABEL_NS) == Some(second);
    found && lifts && named
}

/// The feather menu, the Parcel panel and the gear.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn corner_self_test() -> bool {
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let feather = Point::new(20, 20);
    let opens = state.click(feather) == DesktopAction::Redraw && state.menu_open;
    let closes = state.click(feather) == DesktopAction::Redraw && !state.menu_open;
    state.toggle_menu();
    state.handle(DesktopKey::Down);
    let by_key = state.menu_open && state.menu_focus == 0;
    state.handle(DesktopKey::Activate);
    let parcel = !state.menu_open && state.parcel_open;
    state.handle(DesktopKey::Escape);
    let parcel_closes = !state.parcel_open && state.app == DesktopApp::None;
    state.click(Point::new(DESIGN_WIDTH - 20, 20));
    let gear = state.overlay == Overlay::Quick;
    state.click(Point::new(DESIGN_WIDTH - 20, 20));
    let gear_toggles = state.overlay == Overlay::None;
    state.set_app(DesktopApp::Notes);
    let over_window = state.click(feather) == DesktopAction::Redraw && state.menu_open;
    state.click(feather);
    state.set_app(DesktopApp::None);
    // "Quit all apps" is the sixth row (the menu opens with no row chosen, so
    // the first Down picks the first); Notes is still open behind the desktop.
    let still_open = state.open_apps != 0;
    state.toggle_menu();
    for _ in 0..6 {
        state.handle(DesktopKey::Down);
    }
    state.handle(DesktopKey::Activate);
    let quits = still_open && state.open_apps == 0 && state.app == DesktopApp::None;
    let flags = [
        opens,
        closes,
        by_key,
        parcel,
        parcel_closes,
        gear,
        gear_toggles,
        over_window,
        quits,
    ];
    if flags.contains(&false) {
        serial::format(format_args!("AEROS_DESKTOP_CORNER_FAILED {flags:?}\n"));
    }
    !flags.contains(&false)
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn session_self_test() -> bool {
    let mut walk = DesktopState::new();
    // Setup cannot be walked through with empty fields.
    walk.handle(DesktopKey::Activate);
    let english_done = walk.screen == Screen::Keyboard;
    walk.handle(DesktopKey::Character('s'));
    walk.handle(DesktopKey::Character('w'));
    let mut hits = [0usize; 16];
    let filtered = flow::keyboard_matches(&walk, &mut hits) == 1 && walk.kb_search_len == 2;
    walk.handle(DesktopKey::Backspace);
    walk.handle(DesktopKey::Backspace);
    walk.handle(DesktopKey::Down);
    walk.handle(DesktopKey::Down);
    let moved = walk.kb_cursor == 2;
    walk.handle(DesktopKey::Up);
    walk.handle(DesktopKey::Activate);
    let language_done = english_done && filtered && moved && walk.screen == Screen::Username;
    let empty_name_blocked = walk.handle(DesktopKey::Activate) == DesktopAction::Redraw
        && walk.screen == Screen::Username;
    for ch in "aer".chars() {
        walk.handle(DesktopKey::Character(ch));
    }
    walk.handle(DesktopKey::Activate);
    let empty_password_blocked = walk.handle(DesktopKey::Activate) == DesktopAction::Redraw
        && walk.screen == Screen::Password;
    for ch in "abc".chars() {
        walk.handle(DesktopKey::Character(ch));
    }
    walk.handle(DesktopKey::Activate);
    let weak_blocked = walk.screen == Screen::Password;
    let click_blocked =
        walk.click(Point::new(120, 120)) == DesktopAction::Idle && walk.screen == Screen::Password;
    let escape_blocked = walk.handle(DesktopKey::Escape) == DesktopAction::Redraw
        && walk.screen == Screen::Password
        && walk.setup_password_len == 0;
    let hotkey_blocked =
        walk.handle(DesktopKey::Apps) == DesktopAction::Idle && walk.screen == Screen::Password;

    // Full setup with a mismatching confirmation, then a matching one.
    let mut real = DesktopState::new();
    real.kdf_iterations = 32;
    real.handle(DesktopKey::Activate);
    real.handle(DesktopKey::Activate);
    for ch in "aer".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    let username_captured = real.username_str() == "aer";
    real.handle(DesktopKey::Activate);
    for ch in "tr1cky-Pass".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let on_confirm = real.screen == Screen::Confirm;
    for ch in "tr1cky-Pasz".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let mismatch_blocked = real.screen == Screen::Confirm && real.confirm_len == 0;
    for ch in "tr1cky-Pass".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let welcomed = real.screen == Screen::Welcome;
    real.handle(DesktopKey::Activate);
    let hashed = welcomed
        && real.screen == Screen::Lock
        && real.credential.is_some()
        && real.setup_password_len == 0
        && real.setup_password_input == [0; MAX_NAME];
    real.handle(DesktopKey::Character('x'));
    let lock_wakes = real.screen == Screen::Login;
    // The waking key is the first character of a password; clear it so the
    // attempts below start from nothing.
    real.handle(DesktopKey::Escape);
    // A bare Enter and Escape must not sign in.
    let bare_enter_blocked =
        real.handle(DesktopKey::Activate) == DesktopAction::Redraw && real.screen == Screen::Login;
    let escape_no_bypass =
        real.handle(DesktopKey::Escape) == DesktopAction::Redraw && real.screen == Screen::Login;
    let click_does_not_sign_in =
        real.click(Point::new(376, 320)) == DesktopAction::Idle && real.screen == Screen::Login;
    for ch in "wrong".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let wrong_password_blocked = real.screen == Screen::Login && real.login_len == 0;
    for ch in "tr1cky-Pass".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let correct_password_signs_in = real.screen == Screen::Desktop;
    let relocks = real.lock_session() && real.screen == Screen::Login;
    // Typing the password straight onto the lock screen must not lose the
    // keys that wake it.
    real.set_screen(Screen::Lock);
    for ch in "tr1cky-Pass".chars() {
        real.handle(DesktopKey::Character(ch));
    }
    real.handle(DesktopKey::Activate);
    let types_through_lock = real.screen == Screen::Desktop;
    // Forgot-password recovery from the sign-in screen: asks first, then
    // clears the account and starts setup over.
    real.lock_session();
    let asks = real.handle(DesktopKey::Down) == DesktopAction::Redraw && real.reset_open;
    let cancels = real.handle(DesktopKey::Escape) == DesktopAction::Redraw
        && !real.reset_open
        && real.credential.is_some();
    real.handle(DesktopKey::Down);
    real.handle(DesktopKey::Right);
    real.handle(DesktopKey::Activate);
    let resets = real.screen == Screen::Language && real.credential.is_none();
    let recovery = asks && cancels && resets;

    let mut hotkey = DesktopState::new();
    hotkey.screen = Screen::Desktop;
    let dismissed = hotkey.handle(DesktopKey::Apps) == DesktopAction::Redraw
        && hotkey.screen == Screen::Desktop
        && hotkey.overlay == Overlay::Apps;
    let no_account_no_lock = !hotkey.lock_session();
    let flags = [
        language_done,
        empty_name_blocked,
        empty_password_blocked,
        weak_blocked,
        click_blocked,
        escape_blocked,
        hotkey_blocked,
        username_captured,
        on_confirm,
        mismatch_blocked,
        hashed,
        lock_wakes,
        bare_enter_blocked,
        escape_no_bypass,
        click_does_not_sign_in,
        wrong_password_blocked,
        correct_password_signs_in,
        relocks,
        types_through_lock,
        recovery,
        dismissed,
        no_account_no_lock,
    ];
    if let Some(first) = flags.iter().position(|ok| !ok) {
        serial::format(format_args!(
            "AEROS_SESSION_TEST_FAILED flag={first}
"
        ));
    }
    language_done
        && empty_name_blocked
        && empty_password_blocked
        && weak_blocked
        && click_blocked
        && escape_blocked
        && hotkey_blocked
        && username_captured
        && on_confirm
        && mismatch_blocked
        && hashed
        && lock_wakes
        && bare_enter_blocked
        && escape_no_bypass
        && click_does_not_sign_in
        && wrong_password_blocked
        && correct_password_signs_in
        && relocks
        && types_through_lock
        && recovery
        && dismissed
        && no_account_no_lock
        && crate::auth::self_test()
}

/// `passwd`'s three-stage masked capture (current/new/confirm), driven
/// directly against `terminal_submit_passwd_stage` - no `shell::Shell`
/// needed anywhere here (see that function's own doc comment: changing
/// the password never runs a shell command), so this needs nothing
/// heavier than a `DesktopState` walked through setup to a known
/// password, the same way `session_self_test` above builds `real`.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn terminal_passwd_self_test() -> bool {
    let mut state = DesktopState::new();
    state.kdf_iterations = 32;
    state.handle(DesktopKey::Activate);
    state.handle(DesktopKey::Activate);
    for ch in "aer".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    for ch in "tr1cky-Pass".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    for ch in "tr1cky-Pass".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    state.handle(DesktopKey::Activate);
    // Setup lands on Lock, not Desktop directly - wake it and sign in for
    // real, exactly like `session_self_test`'s own `real` does.
    state.handle(DesktopKey::Activate);
    for ch in "tr1cky-Pass".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    let ready = state.screen == Screen::Desktop && state.credential.is_some();

    // A wrong current password aborts back to the idle state without
    // touching the credential.
    state.terminal_passwd_stage = Some(PasswdStage::Current);
    for ch in "wrong-current".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let wrong_current_rejected = state.terminal_passwd_stage.is_none()
        && state
            .credential
            .is_some_and(|credential| credential.verify(b"tr1cky-Pass"));

    // Correct current password advances to New, then Confirm.
    state.terminal_passwd_stage = Some(PasswdStage::Current);
    for ch in "tr1cky-Pass".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let advanced_to_new = state.terminal_passwd_stage == Some(PasswdStage::New);
    for ch in "New-Pass2".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let advanced_to_confirm = state.terminal_passwd_stage == Some(PasswdStage::Confirm)
        && state.terminal_passwd_new_len == "New-Pass2".len();

    // A mismatched confirmation aborts without changing the credential.
    for ch in "New-Pass3".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let mismatch_rejected = state.terminal_passwd_stage.is_none()
        && state.terminal_passwd_new_len == 0
        && state
            .credential
            .is_some_and(|credential| credential.verify(b"tr1cky-Pass"));

    // A confirmed but policy-weak new password is rejected too.
    state.terminal_passwd_stage = Some(PasswdStage::Current);
    for ch in "tr1cky-Pass".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    for ch in "weak".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    for ch in "weak".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let weak_policy_rejected = state.terminal_passwd_stage.is_none()
        && state
            .credential
            .is_some_and(|credential| credential.verify(b"tr1cky-Pass"));

    // A correct current password, a policy-valid new password entered the
    // same both times, actually changes the credential and persists.
    state.terminal_passwd_stage = Some(PasswdStage::Current);
    for ch in "tr1cky-Pass".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    for ch in "New-Pass2".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    for ch in "New-Pass2".chars() {
        state.push_terminal_input_char(ch);
    }
    terminal_submit_passwd_stage(&mut state);
    let changed = state.terminal_passwd_stage.is_none()
        && state.terminal_passwd_new_len == 0
        && state
            .credential
            .is_some_and(|credential| credential.verify(b"New-Pass2"))
        && !state
            .credential
            .is_some_and(|credential| credential.verify(b"tr1cky-Pass"));

    ready
        && wrong_current_rejected
        && advanced_to_new
        && advanced_to_confirm
        && mismatch_rejected
        && weak_policy_rejected
        && changed
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn url_parse_self_test() -> bool {
    let simple = matches!(
        parse_url("example.com"),
        UrlParse::Http {
            host: "example.com",
            path: "/"
        }
    );
    let scheme_and_path = matches!(
        parse_url("http://aeros.dev/status"),
        UrlParse::Http {
            host: "aeros.dev",
            path: "/status"
        }
    );
    let secure = matches!(parse_url("https://example.com"), UrlParse::Https);
    let empty = matches!(parse_url(""), UrlParse::Invalid);
    let spaces = matches!(parse_url("no dots here"), UrlParse::Invalid);
    let bare = matches!(parse_url("localhost"), UrlParse::Invalid);
    let mut state = DesktopState::new();
    state.app = DesktopApp::Browser;
    state.url_active = true;
    let typed = state.push_url_byte(b'a') && !state.push_url_byte(0x07);
    let submit = {
        state.url_len = 0;
        for byte in b"aeros.dev/x" {
            state.push_url_byte(*byte);
        }
        FORCE_NATIVE_FETCH.store(true, core::sync::atomic::Ordering::Relaxed);
        state.submit_url();
        FORCE_NATIVE_FETCH.store(false, core::sync::atomic::Ordering::Relaxed);
        state.browser_pending
            && state.browser_phase == BrowserPhase::Loading
            && state.browser_host_str() == "aeros.dev"
            && state.browser_path_str() == "/x"
    };
    simple && scheme_and_path && secure && empty && spaces && bare && typed && submit
}

fn time_text() -> ClockBuffer {
    let current = crate::rtc::local_date_time();
    let mut result = ClockBuffer::new();
    let _ = write!(result, "{:02}:{:02}", current.hour, current.minute);
    result
}

fn date_text() -> ClockBuffer {
    let current = crate::rtc::local_date_time();
    let mut result = ClockBuffer::new();
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let _ = write!(
        result,
        "{} {} {}",
        weekday_text(),
        current.day,
        MONTHS[usize::from(current.month.clamp(1, 12)) - 1],
    );
    result
}

fn dock_layout_valid() -> bool {
    let dock = dock_rect();
    let clock = dock_clock();
    let now = crate::time::monotonic_nanoseconds();
    let first = dock_icon_rect(0);
    let last = dock_slot_rect(dock_slots_milli(now).saturating_sub(1000), now);
    dock.contains(Point::new(first.x, first.y))
        && dock.contains(Point::new(last.right() - 1, last.bottom() - 1))
        && dock.contains(Point::new(clock.x, clock.y))
        && dock.contains(Point::new(clock.right() - 1, clock.bottom() - 1))
        && last.intersect(clock).is_none()
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn empty_report(button: bool, input: bool) -> DesktopReport {
    DesktopReport {
        wallpaper: false,
        dock: false,
        app_switcher: false,
        quick_settings: false,
        window: false,
        button,
        input,
        verified: false,
    }
}

/// A fixed 56-byte text buffer for the Shield toast.
struct ClockBuffer56 {
    bytes: [u8; 56],
    len: usize,
}

impl ClockBuffer56 {
    const fn new() -> Self {
        Self {
            bytes: [0; 56],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for ClockBuffer56 {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        // Truncate rather than fail: a long name still shows its start.
        let room = self.bytes.len() - self.len;
        let take = value.len().min(room);
        self.bytes[self.len..self.len + take].copy_from_slice(&value.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

struct ClockBuffer {
    bytes: [u8; 24],
    len: usize,
}

impl ClockBuffer {
    const fn new() -> Self {
        Self {
            bytes: [0; 24],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for ClockBuffer {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        let end = self.len.checked_add(value.len()).ok_or(fmt::Error)?;
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(value.as_bytes());
        self.len = end;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Motion helpers, the music hub, the volume HUD and the lock/login screens.
// ---------------------------------------------------------------------------

const MUSIC_TRACKS: [(&str, &str); 4] = [
    ("Neon Drive", "AerOS Sessions"),
    ("Glass Horizon", "Frost Ensemble"),
    ("Low Orbit", "Kernel Panic"),
    ("Blue Hour", "Dock and Roll"),
];
const MUSIC_COLORS: [(u8, u8, u8); 4] = [
    (42, 159, 48),
    (66, 112, 208),
    (206, 86, 124),
    (222, 158, 56),
];
const MUSIC_EXPAND_NS: u64 = 4_500_000_000;
const MUSIC_PAUSE_LINGER_NS: u64 = 2_500_000_000;
const VOLUME_HUD_NS: u64 = 1_900_000_000;
const VOLUME_SLIDE_NS: u64 = 380_000_000;
/// Redraw interval for ambient (always moving) elements.
const AMBIENT_FRAME_NS: u64 = 45_000_000;

fn ease_out_back_milli(progress_milli: u32) -> i32 {
    motion::spring_curve(progress_milli, 550)
}

fn ease_in_out_milli(progress_milli: u32) -> i32 {
    let t = progress_milli.min(1000) as i64;
    (t * t * (3000 - 2 * t) / 1_000_000) as i32
}

/// Smooth periodic wave: phase in 0..1000, result in -1000..=1000.
fn wave_milli(phase_milli: u64) -> i32 {
    let p = (phase_milli % 1000) as i64;
    let t = if p < 500 { p * 2 } else { (1000 - p) * 2 };
    let s = t * t * (3000 - 2 * t) / 1_000_000;
    (s * 2 - 1000) as i32
}

fn lerp_i32(from: i32, to: i32, t_milli: i32) -> i32 {
    from + ((to - from) as i64 * t_milli as i64 / 1000) as i32
}

fn progress_of(now_ns: u64, start_ns: u64, duration_ns: u64) -> u32 {
    (now_ns.saturating_sub(start_ns).min(duration_ns) * 1000 / duration_ns) as u32
}

fn mix_color(from: Color, to: Color, t_milli: i32) -> Color {
    let t = t_milli.clamp(0, 1000);
    let mix = |a: u8, b: u8| lerp_i32(a as i32, b as i32, t) as u8;
    Color::rgb(
        mix(from.red, to.red),
        mix(from.green, to.green),
        mix(from.blue, to.blue),
    )
}

fn weekday_text() -> &'static str {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    NAMES[((crate::rtc::local_seconds() / 86_400 + 4) % 7) as usize]
}

/// A small eye glyph; blue while the password text is showing.
fn draw_eye(painter: &mut Painter<'_>, layout: Layout, bounds: Rect, on: bool) {
    let ink = if on {
        Rgba::new(46, 120, 232, 255)
    } else {
        Rgba::new(104, 116, 126, 255)
    };
    let cx = bounds.x + bounds.width / 2;
    let cy = bounds.y + bounds.height / 2;
    painter.stroke_rounded_rect(
        layout.rect(Rect::new(cx - 12, cy - 7, 24, 14)),
        layout.radii(CornerRadii::all(7)),
        2,
        ink,
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(cx - 3, cy - 3, 6, 6)),
        layout.radii(CornerRadii::all(3)),
        ink,
    );
}

const NOTE_FULL: &str = "This note is full (16 KB). Start a new note to keep writing.";
pub(super) const NOTE_TOO_BIG: &str = "too big for Notes (it opens text files up to 16 KB)";

/// Writes `bytes` as the whole of `path` without ever leaving it cut short:
/// they go to a temporary file first, which replaces `path` only once all of
/// it is written. Where a rename can't do that (`/data`), the file is
/// written in place and the length checked.
fn save_whole(path: &str, bytes: &[u8]) -> Result<(), vfs::VfsError> {
    let write_all = |target: &str| {
        let descriptor = vfs::open_file(target, true, false, true, 0o644, true)?;
        let written = vfs::write(descriptor, bytes, false);
        let closed = vfs::close(descriptor);
        match written {
            Ok(count) if count == bytes.len() => closed,
            Ok(_) => Err(vfs::VfsError::NodeLimit),
            Err(failure) => Err(failure),
        }
    };
    let mut temporary: shell::Text<260> = shell::Text::new();
    if temporary.push_str_checked(path) && temporary.push_str_checked(".saving") {
        match write_all(temporary.as_str()) {
            Ok(()) if vfs::rename(temporary.as_str(), path).is_ok() => return Ok(()),
            Ok(()) => {
                let _ = vfs::remove(temporary.as_str(), false);
            }
            Err(failure) => {
                let _ = vfs::remove(temporary.as_str(), false);
                return Err(failure);
            }
        }
    }
    write_all(path)
}

#[cfg(feature = "boot-test")]
pub(crate) fn linux_quoting_self_test() -> bool {
    linuxsh::quoting_self_test()
}

/// B2: a note is saved whole or not at all, and a file Notes can't show is
/// not opened (and so never overwritten with nothing).
#[cfg(feature = "boot-test")]
pub(crate) fn notes_self_test() -> (bool, bool) {
    let directory = notes_directory();
    let _ = vfs::create_directory(directory, 0o777);
    let mut path: shell::Text<256> = shell::Text::new();
    let _ = shell::normalize_path(directory, "selftest.txt", &mut path);
    let mut temporary: shell::Text<260> = shell::Text::new();
    let _ = temporary.push_str_checked(path.as_str());
    let _ = temporary.push_str_checked(".saving");
    let mut content = [b'a'; 10_000];
    content[9_999] = b'z';
    let mut back = [0u8; NOTE_MAX_BYTES];
    let whole = save_whole(path.as_str(), b"old").is_ok()
        && save_whole(path.as_str(), &content).is_ok()
        && shell::read_file(path.as_str(), &mut back) == Ok(content.len())
        && back[..content.len()] == content[..]
        && vfs::metadata(temporary.as_str()).is_err();
    let _ = save_whole(path.as_str(), b"bad\0bytes\xff");
    let mut state = DesktopState::new();
    state.notes_open("selftest.txt");
    let refused = state.notes_mode != NotesMode::Editing
        && shell::read_file(path.as_str(), &mut back) == Ok(10);
    let _ = vfs::remove(path.as_str(), false);
    (whole, refused)
}

/// What the forgot-password reset removes from `/data`: the account and
/// everything its password stood guard over.
const RESET_ERASES: [&str; 9] = [
    "/data/ACCOUNT.DAT",
    "/data/WIFI.DAT",
    "/data/LOCKED.DAT",
    "/data/DURESS.DAT",
    "/data/HIDDEN.DAT",
    "/data/BTKEYS.DAT",
    "/data/LOCKOUT.DAT",
    "/data/WALLPAPR.IMG",
    "/data/AEROMEM.DAT",
];

/// Erases the user's data for the forgot-password reset: the home volume is
/// marked blank (formatted empty at the next start) and the account's files
/// in `/data` are removed. Returns (home erased, files removed).
fn erase_account_data() -> (bool, usize) {
    vfs::as_system(|| {
        let home = crate::datafs::erase_home();
        let removed = RESET_ERASES
            .iter()
            .filter(|path| vfs::remove(path, false).is_ok())
            .count();
        (home, removed)
    })
}

const ACCOUNT_PATH: &str = "/data/ACCOUNT.DAT";
const ACCOUNT_MAGIC: &[u8; 4] = b"AEA1";
const LOCKOUT_PATH: &str = "/data/LOCKOUT.DAT";
const DURESS_PATH: &str = "/data/DURESS.DAT";
const DURESS_MAGIC: &[u8; 4] = b"AED1";
const LOCKOUT_MAGIC: &[u8; 4] = b"AEL1";

impl DesktopState {
    /// Keeps the account (name + salted password hash, never the password)
    /// on the data disk so setup only happens once.
    fn save_account(&self) {
        let Some(credential) = self.credential else {
            return;
        };
        if !self.persist_account {
            return;
        }
        let mut buffer = [0u8; 5 + MAX_NAME + crate::auth::Credential::STORED_LEN];
        buffer[..4].copy_from_slice(ACCOUNT_MAGIC);
        buffer[4] = self.username_len as u8;
        buffer[5..5 + self.username_len].copy_from_slice(&self.username_input[..self.username_len]);
        let mut length = 5 + self.username_len;
        buffer[length..length + crate::auth::Credential::STORED_LEN]
            .copy_from_slice(&credential.to_bytes());
        length += crate::auth::Credential::STORED_LEN;
        let saved = match vfs::open_file(ACCOUNT_PATH, true, false, true, 0o600, true) {
            Ok(descriptor) => {
                let written = vfs::write(descriptor, &buffer[..length], false).is_ok();
                let _ = vfs::close(descriptor);
                written
            }
            Err(_) => false,
        };
        serial::format(format_args!("AEROS_ACCOUNT saved={saved}\n"));
    }

    #[cfg_attr(feature = "boot-test", allow(dead_code))]
    fn load_account(&mut self) -> bool {
        let mut buffer = [0u8; 5 + MAX_NAME + crate::auth::Credential::STORED_LEN + 1];
        let Ok(descriptor) = vfs::open_file(ACCOUNT_PATH, false, false, false, 0, false) else {
            return false;
        };
        let read = vfs::read(descriptor, &mut buffer);
        let _ = vfs::close(descriptor);
        let Ok(length) = read else {
            return false;
        };
        let data = &buffer[..length];
        if data.len() < 5 || &data[..4] != ACCOUNT_MAGIC {
            return false;
        }
        let name_len = data[4] as usize;
        if name_len == 0
            || name_len > MAX_NAME
            || data.len() != 5 + name_len + crate::auth::Credential::STORED_LEN
        {
            return false;
        }
        let Some(credential) = crate::auth::Credential::from_bytes(&data[5 + name_len..]) else {
            return false;
        };
        self.username_input[..name_len].copy_from_slice(&data[5..5 + name_len]);
        self.username_len = name_len;
        self.credential = Some(credential);
        self.load_lockout();
        self.load_duress();
        true
    }

    fn save_duress(&self) {
        if !self.persist_account {
            return;
        }
        let Some(duress) = self.duress else {
            let _ = vfs::remove(DURESS_PATH, false);
            return;
        };
        let mut buffer = [0u8; 4 + crate::auth::Credential::STORED_LEN];
        buffer[..4].copy_from_slice(DURESS_MAGIC);
        buffer[4..].copy_from_slice(&duress.to_bytes());
        if let Ok(descriptor) = vfs::open_file(DURESS_PATH, true, false, true, 0o600, true) {
            let _ = vfs::write(descriptor, &buffer, false);
            let _ = vfs::close(descriptor);
        }
    }

    #[cfg_attr(feature = "boot-test", allow(dead_code))]
    fn load_duress(&mut self) {
        let Ok(descriptor) = vfs::open_file(DURESS_PATH, false, false, false, 0, false) else {
            return;
        };
        let mut buffer = [0u8; 4 + crate::auth::Credential::STORED_LEN + 1];
        let read = vfs::read(descriptor, &mut buffer).unwrap_or(0);
        let _ = vfs::close(descriptor);
        if read == buffer.len() - 1 && &buffer[..4] == DURESS_MAGIC {
            self.duress = crate::auth::Credential::from_bytes(&buffer[4..read]);
        }
    }

    /// The failed-sign-in count and any wait outlive a restart, so rebooting is
    /// not a way past the throttle.
    fn save_lockout(&self) {
        if !self.persist_account {
            return;
        }
        let now = crate::time::monotonic_nanoseconds();
        let mut buffer = [0u8; 16];
        buffer[..4].copy_from_slice(LOCKOUT_MAGIC);
        buffer[4..8].copy_from_slice(&self.lockout.failures().to_le_bytes());
        let unlock = crate::rtc::unix_seconds().saturating_add(self.lockout.seconds_left(now));
        buffer[8..16].copy_from_slice(&unlock.to_le_bytes());
        let path = LOCKOUT_PATH;
        if self.lockout.failures() == 0 {
            let _ = vfs::remove(path, false);
            return;
        }
        if let Ok(descriptor) = vfs::open_file(path, true, false, true, 0o600, true) {
            let _ = vfs::write(descriptor, &buffer, false);
            let _ = vfs::close(descriptor);
        }
    }

    #[cfg_attr(feature = "boot-test", allow(dead_code))]
    fn load_lockout(&mut self) {
        let Ok(descriptor) = vfs::open_file(LOCKOUT_PATH, false, false, false, 0, false) else {
            return;
        };
        let mut buffer = [0u8; 17];
        let read = vfs::read(descriptor, &mut buffer);
        let _ = vfs::close(descriptor);
        if read != Ok(16) || &buffer[..4] != LOCKOUT_MAGIC {
            return;
        }
        let failures = u32::from_le_bytes([buffer[4], buffer[5], buffer[6], buffer[7]]);
        let mut unlock = [0u8; 8];
        unlock.copy_from_slice(&buffer[8..16]);
        let remaining = u64::from_le_bytes(unlock).saturating_sub(crate::rtc::unix_seconds());
        self.lockout = crate::auth::Lockout::restored(
            failures,
            remaining,
            crate::time::monotonic_nanoseconds(),
        );
    }

    fn apply_volume(&self) {
        crate::audio::set_volume(if self.muted { 0 } else { self.volume });
    }

    fn music_visible(&self, now: u64) -> bool {
        self.music_out || !self.music_slide.settled(now)
    }

    fn music_expanded(&self, now: u64) -> bool {
        now < self.music_expand_until_ns
    }

    fn music_bump(&mut self, now: u64, expand: bool) {
        if expand {
            if !self.music_expanded(now) {
                self.music_expand_at_ns = now;
            }
            self.music_expand_until_ns = now + MUSIC_EXPAND_NS;
        }
        self.music_track_ns = now;
        self.motion_until_ns = self
            .motion_until_ns
            .max(self.music_expand_until_ns + 400_000_000)
            .max(now + 700_000_000);
    }

    fn music_toggle(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        if self.song_button("playpause", now) {
            return;
        }
        if self.music_playing {
            self.music_elapsed_ns = now.saturating_sub(self.music_started_ns);
            self.music_playing = false;
            self.music_pause_ns = now;
            crate::audio::stop();
        } else {
            self.music_active = true;
            self.music_playing = true;
            self.music_started_ns = now.saturating_sub(self.music_elapsed_ns);
            self.apply_volume();
            if self.music_elapsed_ns == 0 {
                crate::audio::play_song(self.music_track as usize);
            } else {
                crate::audio::resume();
            }
        }
        self.music_bump(now, true);
    }

    fn music_skip(&mut self, step: i32) {
        let now = crate::time::monotonic_nanoseconds();
        if self.song_button(if step > 0 { "next" } else { "previous" }, now) {
            return;
        }
        let count = MUSIC_TRACKS.len() as i32;
        self.music_track = (self.music_track as i32 + step).rem_euclid(count) as u8;
        self.music_active = true;
        self.music_playing = true;
        self.music_elapsed_ns = 0;
        self.music_started_ns = now;
        self.apply_volume();
        crate::audio::play_song(self.music_track as usize);
        self.music_bump(now, true);
    }

    fn volume_step(&mut self, delta: i32) {
        let now = crate::time::monotonic_nanoseconds();
        self.volume_prev = self.shown_volume(now);
        self.muted = false;
        self.volume = (self.volume as i32 + delta).clamp(0, 100) as u8;
        self.apply_volume();
        self.volume_event_ns = now;
        self.volume_hud_until_ns = now + VOLUME_HUD_NS;
        self.motion_until_ns = self.motion_until_ns.max(self.volume_hud_until_ns);
    }

    /// Mute from Settings: the on-screen indicator is only for the keys.
    fn toggle_mute_quietly(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        self.volume_prev = self.shown_volume(now);
        self.muted = !self.muted;
        self.apply_volume();
        self.volume_event_ns = now;
    }

    fn toggle_mute(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        self.volume_prev = self.shown_volume(now);
        self.muted = !self.muted;
        self.apply_volume();
        self.volume_event_ns = now;
        self.volume_hud_until_ns = now + VOLUME_HUD_NS;
        self.motion_until_ns = self.motion_until_ns.max(self.volume_hud_until_ns);
    }

    /// The level the HUD draws: eases from the previous level to the new one.
    fn shown_volume(&self, now: u64) -> u8 {
        let target = if self.muted { 0 } else { self.volume as i32 };
        let t = ease_out_milli(progress_of(now, self.volume_event_ns, 240_000_000));
        lerp_i32(self.volume_prev as i32, target, t as i32).clamp(0, 100) as u8
    }

    /// A card asks something: keys and clicks are for it, not for the window
    /// behind it.
    fn card_open(&self) -> bool {
        self.permission.is_some()
            || self.secret.is_some()
            || self.tasks.is_some()
            || self.snip.is_some()
    }

    /// Something floating above the desktop is on screen or moving, so the
    /// whole frame is repainted (no partial-region shortcuts).
    fn top_layers_active(&self, now: u64) -> bool {
        self.toast_visible(now)
            || self.notify_center_visible(now)
            || self.search_visible(now)
            || self.aero_visible(now)
            || self.card_open()
            || self.preview_wanted()
            || self.ctx_open
            || self.menu_open
            || self.parcel_open
            || self.switcher_open
            || now < self.brightness_hud_until_ns + VOLUME_SLIDE_NS
            || now < self.volume_hud_until_ns + VOLUME_SLIDE_NS
            || self.clip_open
    }

    /// The lock and sign-in screens only move for a moment after they open,
    /// a key is typed or a password is refused; the minute tick and the
    /// caret blink redraw them otherwise.
    fn lock_animating(&self, now: u64) -> bool {
        now.saturating_sub(self.screen_transition_at_ns) < 1_000_000_000
            || now < self.login_error_until_ns + 100_000_000
            || now.saturating_sub(self.login_typed_ns) < 300_000_000
    }

    fn ambient_active(&self, now: u64) -> bool {
        self.music_visible(now)
            || self.screen == Screen::Welcome
            || (matches!(self.screen, Screen::Lock | Screen::Login) && self.lock_animating(now))
            || self.power_action != shellui::PowerAction::None
            || now < self.volume_hud_until_ns + VOLUME_SLIDE_NS
    }

    /// Geometry of the music hub in design coordinates for this instant:
    /// (bounds, morph 0..=1000 where 1000 = fully expanded).
    fn music_hub_geometry(&self, now: u64) -> (Rect, i32) {
        let morph = if self.music_expanded(now) {
            ease_out_back_milli(progress_of(now, self.music_expand_at_ns, 520_000_000))
        } else {
            1000 - ease_out_milli(progress_of(now, self.music_expand_until_ns, 320_000_000)) as i32
        }
        .clamp(-120, 1120);
        let width = 192;
        let height = lerp_i32(27, 95, morph).max(20);
        let rise = 1_000 - self.music_slide.value(now);
        let y = -(height * rise.clamp(0, 1_200) / 1_000);
        (
            Rect::new(376 - width / 2, y, width, height),
            morph.clamp(0, 1000),
        )
    }

    /// A click anywhere outside the expanded hub folds it back up.
    fn music_click_away(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        if self.screen == Screen::Desktop && self.music_expanded(now) {
            self.music_expand_until_ns = now;
            self.motion_until_ns = self.motion_until_ns.max(now + 500_000_000);
        }
    }

    fn music_hub_click(&mut self, point: Point) -> Option<DesktopAction> {
        let now = crate::time::monotonic_nanoseconds();
        if !self.music_visible(now) {
            return None;
        }
        let (bounds, morph) = self.music_hub_geometry(now);
        if !bounds.contains(point) {
            return None;
        }
        if self.music_expanded(now) && morph > 700 {
            // Figma: previous 138-170, play 180-198, next 208-241 px.
            let edges = [80, 106, 124, 150];
            let button = |slot: usize| {
                Rect::new(
                    bounds.x + edges[slot],
                    bounds.y + 34,
                    edges[slot + 1] - edges[slot],
                    26,
                )
            };
            if button(0).contains(point) {
                self.music_skip(-1);
            } else if button(1).contains(point) {
                self.music_toggle();
            } else if button(2).contains(point) {
                self.music_skip(1);
            }
        } else {
            self.music_bump(now, true);
        }
        self.motion_until_ns = self.motion_until_ns.max(now + 700_000_000);
        Some(DesktopAction::Redraw)
    }
}

fn eq_level(playing: bool, now: u64, bar: u64) -> i32 {
    if playing {
        300 + 700 * (wave_milli(now / 3_000_000 + bar * 170) + 1000) / 2000
    } else {
        180
    }
}

/// The folded island's black.
const ISLAND: Rgba = Rgba::opaque(4, 6, 8);

fn draw_music_hub(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.music_visible(now) {
        return;
    }
    let (bounds, morph) = state.music_hub_geometry(now);
    if bounds.y + bounds.height <= 0 {
        return;
    }
    let bottom = lerp_i32(13, 30, morph);
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            bounds.x + 2,
            bounds.y,
            bounds.width - 4,
            bounds.height + 4,
        )),
        layout.radii(CornerRadii::new(0, 0, bottom + 2, bottom + 2)),
        Rgba::new(0, 0, 0, 34),
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            bounds.x,
            bounds.y - 8,
            bounds.width,
            bounds.height + 8,
        )),
        layout.radii(CornerRadii::new(0, 0, bottom, bottom)),
        ISLAND,
    );
    let (title, _, (r, g, b)) = state.music_track();
    let since_track = now.saturating_sub(state.music_track_ns);
    // Track changes make the art square pop.
    let pop = if since_track < 420_000_000 {
        ease_out_back_milli(progress_of(now, state.music_track_ns, 420_000_000)) - 1000
    } else {
        0
    };
    if morph < 500 {
        let art = 14 + pop / 120;
        let square = layout.rect(Rect::new(
            bounds.x + 9 - (art - 14) / 2,
            bounds.y + 7 - (art - 14) / 2,
            art,
            art,
        ));
        media::draw_art(
            painter,
            state,
            (square.x as i64 * 64, square.y as i64 * 64),
            (square.right() as i64 * 64, square.bottom() as i64 * 64),
            layout.scale.logical(4) as i64 * 64,
            0,
            Rgba::new(r, g, b, 255),
        );
        let shown = fitted_text(
            font,
            title,
            layout.scale.logical(9),
            layout.scale.logical(bounds.width - 30 - 40),
        );
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + 30, bounds.y + 9),
            shown.as_str(),
            9,
            Color::rgb(232, 236, 240),
        );
        media::draw_bars(painter, layout, state, bounds, now);
    } else {
        draw_music_expanded(painter, layout, font, state, bounds, morph, pop);
    }
}

/// Figma group 704:2 measures in Figma pixels; one is 0.608 design units.
/// Positions here are tenths of a Figma pixel, so nothing snaps to the
/// 2.5-pixel design grid.
fn figma_px(layout: Layout, tenths: i32) -> i64 {
    tenths as i64 * 608 * layout.scale.logical(1_000) as i64 / 10_000_000
}

/// The same in 1/64 device pixels, for the anti-aliased triangles.
fn figma_px64(layout: Layout, tenths: i32) -> i64 {
    tenths as i64 * 608 * layout.scale.logical(1_000) as i64 * 64 / 10_000_000
}

/// A triangle with rounded corners, anti-aliased from its signed distance.
/// `tip` and `base` are x in tenths of a Figma pixel; `inset` (same units)
/// shrinks the shape to leave an outline of that width.
#[allow(clippy::too_many_arguments)]
fn music_triangle(
    painter: &mut Painter<'_>,
    layout: Layout,
    origin: Point,
    tip: i32,
    base: i32,
    center_y: i32,
    half_height: i32,
    inset: i32,
    color: Rgba,
) {
    let ox = origin.x as i64 * 64;
    let oy = origin.y as i64 * 64;
    let at = |x: i32, y: i32| (ox + figma_px64(layout, x), oy + figma_px64(layout, y));
    let tip_point = at(tip, center_y);
    let top = at(base, center_y - half_height);
    let bottom = at(base, center_y + half_height);
    // Rounding = the triangle shrunk about its incentre, then grown back.
    let width = (base - tip).abs() as i64;
    let height = 2 * half_height as i64;
    let side = panels::isqrt(width * width + (height / 2) * (height / 2));
    let inradius_tenths = (width * height / (height + 2 * side).max(1)).max(1);
    let round_tenths = 55i64.min(inradius_tenths - 1);
    let direction = if base > tip { 1 } else { -1 };
    let incentre = at(base - direction * inradius_tenths as i32, center_y);
    let shrink = |p: (i64, i64)| {
        let keep = inradius_tenths - round_tenths;
        (
            incentre.0 + (p.0 - incentre.0) * keep / inradius_tenths,
            incentre.1 + (p.1 - incentre.1) * keep / inradius_tenths,
        )
    };
    let corners = [shrink(tip_point), shrink(top), shrink(bottom)];
    let round = figma_px64(layout, round_tenths as i32) - figma_px64(layout, inset);
    let left = (tip_point.0.min(top.0) / 64 - 1) as i32;
    let right = (tip_point.0.max(top.0) / 64 + 2) as i32;
    let first = (top.1 / 64 - 1) as i32;
    let last = (bottom.1 / 64 + 2) as i32;
    let point = |p: (i64, i64)| (p.0 as i32, p.1 as i32);
    let edges = [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[0]),
    ];
    for y in first..last {
        for x in left..right {
            let (px, py) = (x as i64 * 64 + 32, y as i64 * 64 + 32);
            let mut nearest = i64::MAX;
            let mut sign = 0i32;
            for (a, b) in edges {
                nearest = nearest.min(panels::segment_d2(px as i32, py as i32, point(a), point(b)));
                let cross = (b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0);
                sign += cross.signum() as i32;
            }
            let mut distance = panels::isqrt(nearest);
            if sign.abs() == 3 {
                distance = -distance;
            }
            let coverage = (32 - (distance - round)).clamp(0, 64);
            if coverage > 0 {
                let alpha = (color.alpha as i64 * coverage / 64) as u8;
                painter.blend_pixel(x, y, color.color(), alpha);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_music_expanded(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    bounds: Rect,
    morph: i32,
    pop: i32,
) {
    let (title, artist, (r, g, b)) = state.music_track();
    let origin = layout.point(Point::new(bounds.x, bounds.y));
    let shape = layout.rect(Rect::new(
        bounds.x,
        bounds.y - 8,
        bounds.width,
        bounds.height + 8,
    ));
    let bottom = lerp_i32(13, 30, morph);
    let radii = layout.radii(CornerRadii::new(0, 0, bottom, bottom));
    // The art's colour glows up from the bottom: black down to 40 Figma px,
    // full glow from 120, a little darker towards the sides.
    let full = figma_px(layout, 1_560).max(1);
    let device_height = layout.scale.logical(bounds.height) as i64;
    let glow = (
        r as i64 * 36 / 100,
        g as i64 * 49 / 100,
        b as i64 * 37 / 100,
    );
    let fade_from = figma_px(layout, 400);
    let fade_to = figma_px(layout, 1_200);
    let side = figma_px(layout, 400).max(1);
    let previous_clip = painter.clip();
    for row in shape.y..shape.bottom() {
        let y = (row - origin.y) as i64 * full / device_height.max(1);
        let t = ((y - fade_from) * 1_000 / (fade_to - fade_from).max(1)).clamp(0, 1_000);
        let t = t * t * (3_000 - 2 * t) / 1_000_000 * morph as i64 / 1_000;
        let Some(strip) = previous_clip.intersect(Rect::new(shape.x, row, shape.width, 1)) else {
            continue;
        };
        if t == 0 {
            painter.set_clip(strip);
            painter.fill_rounded_rect(shape, radii, Rgba::new(0, 0, 0, 255));
            continue;
        }
        // Three bands per row: darker edges, full middle.
        let edge = side.min(shape.width as i64 / 2) as i32;
        let steps = 8;
        for step in 0..steps {
            let band = edge * (step + 1) / steps - edge * step / steps;
            let shade = 870 + 130 * step as i64 / steps as i64;
            let color = |c: i64| (c * t * shade / 1_000_000) as u8;
            let rgba = Rgba::new(color(glow.0), color(glow.1), color(glow.2), 255);
            for x in [
                shape.x + edge * step / steps,
                shape.right() - edge * (step + 1) / steps,
            ] {
                if let Some(clip) = strip.intersect(Rect::new(x, row, band, 1)) {
                    painter.set_clip(clip);
                    painter.fill_rounded_rect(shape, radii, rgba);
                }
            }
        }
        let color = |c: i64| (c * t / 1_000) as u8;
        if let Some(clip) =
            strip.intersect(Rect::new(shape.x + edge, row, shape.width - 2 * edge, 1))
        {
            painter.set_clip(clip);
            painter.fill_rounded_rect(
                shape,
                radii,
                Rgba::new(color(glow.0), color(glow.1), color(glow.2), 255),
            );
        }
    }
    painter.set_clip(previous_clip);

    let at = |x: i32, y: i32| {
        Point::new(
            origin.x + figma_px(layout, x) as i32,
            origin.y + figma_px(layout, y) as i32,
        )
    };
    // Art: 99 x 99 at (26, 9), radius 35, 1 px white border.
    let grow = pop / 2;
    let ox = origin.x as i64 * 64;
    let oy = origin.y as i64 * 64;
    media::draw_art(
        painter,
        state,
        (
            ox + figma_px64(layout, 260 - grow / 2),
            oy + figma_px64(layout, 90 - grow / 2),
        ),
        (
            ox + figma_px64(layout, 1_250 + grow / 2),
            oy + figma_px64(layout, 1_080 + grow / 2),
        ),
        figma_px64(layout, 350),
        figma_px64(layout, 10),
        Rgba::new(r, g, b, 255),
    );
    // Title 15 px at (140, 20), artist 10 px at (142, 40), CH Dom Round.
    let white = Color::rgb(255, 255, 255);
    let size =
        |figma: i32| (figma as i64 * 760 * layout.scale.logical(1_000) as i64 / 1_000_000) as i32;
    let room = figma_px(layout, 1_600) as i32;
    let title = fitted_text(font, title, size(15), room);
    let artist = fitted_text(font, artist, size(10), room);
    painter.text(font, at(1_400, 200), title.as_str(), size(15), white);
    painter.text(font, at(1_420, 400), artist.as_str(), size(10), white);

    // Controls: grey rounded triangles, the front ones of each pair
    // outlined in black, centred 76.8 px down.
    let grey = Rgba::new(217, 217, 217, 255);
    let black = Rgba::new(0, 0, 0, 255);
    // Sharp outlines before rounding, fitted to the drawn shapes.
    let (cy, half) = (768, 120);
    music_triangle(painter, layout, origin, 1_470, 1_705, cy, half, 0, grey);
    music_triangle(painter, layout, origin, 1_325, 1_560, cy, half, 0, black);
    music_triangle(painter, layout, origin, 1_325, 1_560, cy, half, 15, grey);
    if state.music_playing {
        for x in [1_815, 1_915] {
            let from = at(x, cy - 88);
            let to = at(x + 60, cy + 88);
            painter.fill_rounded_rect(
                Rect::new(from.x, from.y, to.x - from.x, to.y - from.y),
                CornerRadii::all(figma_px(layout, 20) as i32),
                grey,
            );
        }
    } else {
        music_triangle(painter, layout, origin, 2_035, 1_800, cy, half, 0, grey);
    }
    music_triangle(painter, layout, origin, 2_315, 2_080, cy, half, 0, grey);
    music_triangle(painter, layout, origin, 2_470, 2_235, cy, half, 0, black);
    music_triangle(painter, layout, origin, 2_470, 2_235, cy, half, 15, grey);
}

fn draw_lock(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
    _cheap: bool,
) -> bool {
    let entered = now.saturating_sub(state.screen_transition_at_ns);
    let rise = 1000 - ease_out_milli(progress_of(entered, 0, 700_000_000)) as i32;
    let clock = time_text();
    let current = crate::rtc::local_date_time();
    // A new minute rolls up into place.
    let minute = current.hour as i32 * 60 + current.minute as i32;
    let roll = motion::entrance(motion::tween_key(11, 0), minute, now);
    // As designed, the clock grows out of the gap between the weekday and
    // the date into its place at the top (linear, 190 ms).
    let grown = progress_of(entered, 0, 190_000_000) as i32;
    let size = 30 + (152 - 30) * grown / 1000;
    let middle = 170 + (107 - 170) * grown / 1000;
    let slot = Rect::new(LOGIN_CARD.x, middle - size / 2, LOGIN_CARD.width, size);
    let previous_clip = painter.clip();
    painter.set_clip(layout.rect(Rect::new(slot.x, slot.y - 10, slot.width, slot.height + 30)));
    glass_centered_text(
        painter,
        layout,
        crate::font::clock_font().unwrap_or(font),
        Rect::new(
            slot.x,
            slot.y + (1_000 - roll) * 60 / 1_000,
            slot.width,
            slot.height,
        ),
        clock.as_str(),
        size,
    );
    painter.set_clip(previous_clip);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let suffix = match (current.day % 10, current.day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    let mut date = ClockBuffer::new();
    let _ = write!(
        date,
        "{}{suffix} {}",
        current.day,
        MONTHS[usize::from(current.month.clamp(1, 12)) - 1],
    );
    let date_y = 157 + rise * 34 / 1000;
    for (centre, value) in [(294, weekday_text()), (457, date.as_str())] {
        shadowed_text(
            painter,
            layout,
            font,
            Rect::new(centre - 80, date_y, 160, 27),
            value,
            27,
            None,
        );
    }
    true
}
/// The profile picture (white feather on a black disc), 512x512 run-length
/// coded as (count, alpha, grey) triples.
const PROFILE_PICTURE: &[u8] = include_bytes!("../../assets/avatar-leaf.rle");
const PROFILE_DIM: usize = 512;
static PROFILE_PIXELS: crate::sync::TicketLock<[[u8; 2]; PROFILE_DIM * PROFILE_DIM]> =
    crate::sync::TicketLock::new([[0; 2]; PROFILE_DIM * PROFILE_DIM]);
static PROFILE_READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
const PROFILE_SCALED_MAX: usize = 1024 * 1024;
#[allow(clippy::type_complexity)]
static PROFILE_SCALED: crate::sync::TicketLock<((usize, usize), [[u8; 2]; PROFILE_SCALED_MAX])> =
    crate::sync::TicketLock::new(((0, 0), [[0; 2]; PROFILE_SCALED_MAX]));

fn draw_profile_picture(painter: &mut Painter<'_>, layout: Layout, avatar: Rect) {
    let mut pixels = PROFILE_PIXELS.lock();
    if !PROFILE_READY.load(Ordering::Acquire) {
        let mut at = 0;
        for run in PROFILE_PICTURE.chunks_exact(3) {
            for _ in 0..run[0] {
                if at < pixels.len() {
                    pixels[at] = [run[1], run[2]];
                }
                at += 1;
            }
        }
        PROFILE_READY.store(true, Ordering::Release);
    }
    let area = layout.rect(avatar);
    if area.width <= 0 || area.height <= 0 {
        return;
    }
    // The scaled picture is kept, so redrawing the lock screen costs a blend
    // per pixel rather than two bilinear samples.
    let (w, h) = (area.width as usize, area.height as usize);
    let mut scaled = PROFILE_SCALED.lock();
    if w * h > scaled.1.len() {
        return;
    }
    if scaled.0 != (w, h) {
        let last = ((PROFILE_DIM - 1) << 8) as i64;
        let sample = |x: i64, y: i64, channel: usize| -> u8 {
            let (x0, y0) = ((x >> 8) as usize, (y >> 8) as usize);
            let (x1, y1) = ((x0 + 1).min(PROFILE_DIM - 1), (y0 + 1).min(PROFILE_DIM - 1));
            let (fx, fy) = ((x & 255) as u32, (y & 255) as u32);
            let at = |px: usize, py: usize| pixels[py * PROFILE_DIM + px][channel] as u32;
            let top = at(x0, y0) * (256 - fx) + at(x1, y0) * fx;
            let bottom = at(x0, y1) * (256 - fx) + at(x1, y1) * fx;
            ((top * (256 - fy) + bottom * fy) >> 16).min(255) as u8
        };
        for y in 0..h {
            let v = ((((y * 2 + 1) as i64 * PROFILE_DIM as i64) << 8) / (2 * h as i64) - 128)
                .clamp(0, last);
            for x in 0..w {
                let u = ((((x * 2 + 1) as i64 * PROFILE_DIM as i64) << 8) / (2 * w as i64) - 128)
                    .clamp(0, last);
                scaled.1[y * w + x] = [sample(u, v, 0), sample(u, v, 1)];
            }
        }
        scaled.0 = (w, h);
    }
    drop(pixels);
    for y in 0..h {
        for x in 0..w {
            let [alpha, grey] = scaled.1[y * w + x];
            if alpha == 0 {
                continue;
            }
            let (px, py) = (area.x + x as i32, area.y + y as i32);
            painter.blend_pixel(px, py, Color::rgb(0, 0, 0), alpha);
            if grey > 0 {
                painter.blend_pixel(px, py, Color::rgb(255, 255, 255), grey);
            }
        }
    }
}

fn draw_signin(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now_ns: u64,
    _cheap: bool,
) -> bool {
    let entered = now_ns.saturating_sub(state.screen_transition_at_ns);
    let rise = 1000 - ease_out_milli(progress_of(entered, 0, 600_000_000)) as i32;
    let pop = ease_out_back_milli(progress_of(entered, 60_000_000, 680_000_000)).max(0);
    shadowed_text(
        painter,
        layout,
        font,
        Rect::new(LOGIN_CARD.x, 25 + rise * 24 / 1000, LOGIN_CARD.width, 30),
        "Welcome back",
        30,
        None,
    );
    let size = (139 * pop / 1000).max(8);
    let avatar = Rect::new(376 - size / 2, 175 - size / 2, size, size);
    draw_profile_picture(painter, layout, avatar);
    shadowed_text(
        painter,
        layout,
        font,
        Rect::new(LOGIN_CARD.x, 300 + rise * 30 / 1000, LOGIN_CARD.width, 19),
        state.display_name(),
        19,
        None,
    );
    let error_active = now_ns < state.login_error_until_ns;
    let error_started = state.login_error_until_ns.saturating_sub(LOGIN_ERROR_NS);
    let shake = if error_active && now_ns.saturating_sub(error_started) < 520_000_000 {
        motion::shake(progress_of(now_ns, error_started, 520_000_000))
    } else {
        0
    };
    let grow = ease_out_back_milli(progress_of(entered, 220_000_000, 620_000_000)).max(0);
    let width = (234 * grow / 1000).max(40);
    let field = Rect::new(376 - width / 2 + shake, 345 + rise * 34 / 1000, width, 41);
    painter.fill_rounded_rect(
        layout.rect(field),
        layout.radii(CornerRadii::all(field.height / 2)),
        Rgba::opaque(255, 255, 255),
    );
    if error_active {
        let pop = ease_out_back_milli(progress_of(now_ns, error_started, 360_000_000)).max(0);
        panels::icon_cross(
            painter,
            layout,
            Point::new(field.right() - 26, field.y + field.height / 2),
            (12 * pop / 1000).max(3),
            Rgba::new(232, 30, 30, 255),
        );
    }
    // Typed characters appear as dots that pop in one by one (or as the
    // text itself while revealed).
    let dots = state.login_len.min(14) as i32;
    if state.reveal_password && state.login_len > 0 {
        let text_rect = Rect::new(field.x + 16, field.y, width - 60, field.height);
        centered_text(
            painter,
            layout,
            font,
            text_rect,
            core::str::from_utf8(&state.login_input[..state.login_len]).unwrap_or(""),
            18,
            Color::rgb(30, 42, 50),
        );
    } else if dots == 0 {
        let blink = (now_ns / 520_000_000).is_multiple_of(2);
        if blink && width > 100 {
            painter.fill_rounded_rect(
                layout.rect(Rect::new(field.x + width / 2 - 1, field.y + 11, 2, 19)),
                layout.radii(CornerRadii::all(1)),
                Rgba::new(70, 84, 92, 200),
            );
        }
    } else {
        let step = 13;
        let start = field.x + width / 2 - (dots * step) / 2 + step / 2;
        for index in 0..dots {
            let pop_dot = if index == dots - 1 {
                ease_out_back_milli(progress_of(now_ns, state.login_typed_ns, 220_000_000)).max(0)
            } else {
                1000
            };
            let size = (9 * pop_dot / 1000).max(2);
            painter.fill_rounded_rect(
                layout.rect(Rect::new(
                    start + index * step - size / 2,
                    field.y + field.height / 2 - size / 2,
                    size,
                    size,
                )),
                layout.radii(CornerRadii::all(size / 2)),
                Rgba::new(38, 52, 60, 255),
            );
        }
    }
    if state.reset_link_shown() {
        shadowed_text(
            painter,
            layout,
            font,
            flow::RESET_LINK,
            "Forgot password?",
            19,
            Some(Color::rgb(0x54, 0xbc, 0xe3)),
        );
    }
    true
}
/// Sized for the dock at the largest layout scale (4x).
struct DockCache(UnsafeCell<[u32; DOCK_CACHE_PIXELS]>);
const DOCK_CACHE_PIXELS: usize = 1_300_000;

unsafe impl Sync for DockCache {}

static DOCK_CACHE: DockCache = DockCache(UnsafeCell::new([0; DOCK_CACHE_PIXELS]));
static DOCK_BASE: DockCache = DockCache(UnsafeCell::new([0; DOCK_CACHE_PIXELS]));
const DOCK_SKIP: u32 = 0x5a01_02a5;
static DOCK_CACHE_KEY: AtomicU64 = AtomicU64::new(0);
/// The same for the dock over Linux windows, and since when its glass shows
/// an older picture of them (0: it is up to date).
static LINUX_DOCK_KEY: AtomicU64 = AtomicU64::new(0);
static LINUX_DOCK_STALE_NS: AtomicU64 = AtomicU64::new(0);
/// The glass follows once the window is still for this long, or at the
/// latest after the other.
const LINUX_DOCK_REST_NS: u64 = 200_000_000;
const LINUX_DOCK_MOST_NS: u64 = 2_000_000_000;

/// Whether a pixel is inside a rectangle with half-round ends.
fn in_capsule(bounds: Rect, x: i32, y: i32) -> bool {
    if !bounds.contains(Point::new(x, y)) {
        return false;
    }
    let radius = bounds.height / 2;
    let dx = (bounds.x + radius - x)
        .max(x - (bounds.right() - 1 - radius))
        .max(0);
    let dy = y - (bounds.y + radius);
    dx * dx + dy * dy <= radius * radius
}

fn dock_key_of(layout: Layout, region: Rect, state: &DesktopState) -> u64 {
    dock_cache_key(layout, region)
        ^ ((state.app as u64 + 1) << 8)
        ^ ((state.focus_visible as u64) << 20)
        ^ ((over_trash(state) as u64) << 21)
        ^ ((state.dock_focus as u64) << 24)
        ^ ((is_maximized(state.app) as u64) << 30)
        ^ ((state.hover_index.wrapping_add(1) as u64) << 34)
        ^ (u64::from(dock_slots_milli(crate::time::monotonic_nanoseconds())) << 42)
}
static DOCK_BASE_CACHE: DockCache = DockCache(UnsafeCell::new([0; DOCK_CACHE_PIXELS]));
static DOCK_UNDER: DockCache = DockCache(UnsafeCell::new([0; DOCK_CACHE_PIXELS]));
static DOCK_BASE_KEY: AtomicU64 = AtomicU64::new(0);

const PROF_WALLPAPER: usize = 0;
const PROF_WINDOW: usize = 1;
const PROF_PANELS: usize = 2;
const PROF_DOCK: usize = 3;
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
const PROF_VBLANK: usize = 4;
const PROF_PRESENT: usize = 5;
const PROF_BREATHE: usize = 6;
static PROFILE_NS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Adds the time since `since` to one of the per-frame profile slots logged
/// with `AEROS_DESKTOP_REDRAW`.
fn prof_add(slot: usize, since: u64) {
    let spent = crate::time::monotonic_nanoseconds().saturating_sub(since);
    PROFILE_NS[slot].fetch_add(spent, Ordering::Relaxed);
}

fn prof_take(slot: usize) -> u64 {
    PROFILE_NS[slot].swap(0, Ordering::Relaxed) / 1000
}

/// The dock is drawn from static art and the clock, so once its entrance and
/// press animations are over it looks identical from frame to frame.
fn dock_is_settled(state: &DesktopState, now: u64) -> bool {
    let entrance_end = state.dock_entrance_at_ns
        + DOCK_FALL_NS
        + DOCK_BUTTONS.len() as u64 * DOCK_FALL_STAGGER_NS
        + 200_000_000;
    now > entrance_end
        && now > state.hover_at_ns.saturating_add(460_000_000)
        && state
            .dock_release_ns
            .iter()
            .all(|release| now > release.saturating_add(400_000_000))
}

fn dock_cache_key(layout: Layout, region: Rect) -> u64 {
    let time = time_text();
    let date = date_text();
    let mut key: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |value: u64| {
        key ^= value;
        key = key.wrapping_mul(0x100_0000_01b3);
    };
    for byte in time.as_str().bytes().chain(date.as_str().bytes()) {
        mix(byte as u64);
    }
    mix(region.x as u64);
    mix(region.y as u64);
    mix(crate::aerui::glass_generation());
    mix(region.width as u64);
    mix(region.height as u64);
    mix(layout.offset.x as u64);
    mix(layout.offset.y as u64);
    mix(wallpaper_valid() as u64);
    mix(wallpaper::generation());
    key | 1
}

/// Big enough for a maximized window on a 2880x1800 panel.
struct WindowCache(UnsafeCell<[u32; 5_300_000]>);

unsafe impl Sync for WindowCache {}

static WINDOW_CACHE: WindowCache = WindowCache(UnsafeCell::new([0; 5_300_000]));
static WINDOW_CACHE_KEY: AtomicU64 = AtomicU64::new(0);

/// Drops every cached picture of the screen (respring).
fn forget_drawn_caches() {
    for key in [
        &BACKDROP_KEY,
        &WALLPAPER_CACHE_KEY,
        &DOCK_CACHE_KEY,
        &WINDOW_CACHE_KEY,
    ] {
        key.store(0, Ordering::Release);
    }
}

static PANEL_CACHE_KEY: AtomicU64 = AtomicU64::new(0);

fn frame_pixels(bounds: Rect) -> usize {
    (bounds.width.max(0) as usize) * (bounds.height.max(0) as usize)
}

/// True while an animation is running: frosted panels drop the blur for a flat
/// tint so each frame stays cheap (the real glass returns once motion ends).
static MOTION_CHEAP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
