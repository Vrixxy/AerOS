//! What a folder holds, for the lists of Files, Trash, Notes and the
//! desktop: whole names, in the order people expect, and how far a list is
//! scrolled.

use super::*;
use alloc::vec::Vec;
use core::cmp::Ordering as Order;

pub(super) type FileName = shell::Text<{ vfs::MAX_NAME }>;

/// Items read from one folder at most.
pub(super) const MOST_ITEMS: usize = 4_000;

#[derive(Clone, Copy)]
pub(super) struct DirEntryRow {
    name: FileName,
    pub is_dir: bool,
    pub size: u64,
    /// Last change, Unix seconds (0 when the drive doesn't record it).
    pub modified: u64,
    /// Picked together with others (Ctrl or Shift click, Ctrl+A).
    pub picked: bool,
    /// In the Trash: which drive's Trash holds it (`trash::folders`).
    pub place: u8,
}

impl DirEntryRow {
    pub fn name_str(&self) -> &str {
        self.name.as_str()
    }

    pub fn name(&self) -> FileName {
        self.name
    }
}

/// The items of `path`, at most `most`, and whether it holds more. Dot names
/// (system folders and what the user hid) stay out unless Ctrl+H shows them.
pub(super) fn list_directory(path: &str, most: usize) -> (Vec<DirEntryRow>, bool) {
    let hidden = SHOW_HIDDEN.load(Ordering::Relaxed) && !decoy();
    every_item(path, most, hidden)
}

/// `list_directory`, with dot names if `hidden`.
pub(super) fn every_item(path: &str, most: usize, hidden: bool) -> (Vec<DirEntryRow>, bool) {
    let mut rows = Vec::new();
    let Ok(descriptor) = vfs::open_directory(path) else {
        return (rows, false);
    };
    let mut more = false;
    let mut child: shell::Text<256> = shell::Text::new();
    while let Ok(Some(entry)) = vfs::next_directory_entry(descriptor) {
        let Some(name) = entry
            .name
            .get(..entry.name_len as usize)
            .and_then(|name| core::str::from_utf8(name).ok())
        else {
            continue;
        };
        if matches!(name, "" | "." | "..") || name.starts_with('.') && !hidden {
            continue;
        }
        if decoy()
            && shell::normalize_path(path, name, &mut child).is_ok()
            && crate::settings::locked_folder(child.as_str()).is_some()
        {
            continue;
        }
        if rows.len() == most {
            more = true;
            break;
        }
        let mut text = FileName::new();
        let _ = text.push_str_checked(name);
        rows.push(DirEntryRow {
            name: text,
            is_dir: entry.kind == 4,
            size: entry.size,
            modified: entry.modified,
            picked: false,
            place: 0,
        });
    }
    let _ = vfs::close(descriptor);
    (rows, more)
}

/// How Files orders a folder; folders always come first.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SortBy {
    Name,
    Newest,
    Largest,
    Kind,
}

impl SortBy {
    pub fn from_saved(value: u8) -> Self {
        match value & 3 {
            1 => Self::Newest,
            2 => Self::Largest,
            3 => Self::Kind,
            _ => Self::Name,
        }
    }

    pub fn next(self) -> Self {
        Self::from_saved(self as u8 + 1)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Sorted by name",
            Self::Newest => "Newest first",
            Self::Largest => "Largest first",
            Self::Kind => "Sorted by kind",
        }
    }
}

/// Names the way people read them: capitals don't matter and numbers count
/// ("page 2" before "page 10"). Names that read the same go by their bytes,
/// so the order is always the same.
fn by_name(left: &str, right: &str) -> Order {
    fn number(text: &str) -> (&str, &str) {
        let end = text
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(text.len());
        let (digits, rest) = text.split_at(end);
        (digits.trim_start_matches('0'), rest)
    }
    let (mut a, mut b) = (left, right);
    loop {
        let (Some(first), Some(second)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len()).then_with(|| left.cmp(right));
        };
        if first.is_ascii_digit() && second.is_ascii_digit() {
            let ((x, after_x), (y, after_y)) = (number(a), number(b));
            match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
                Order::Equal => (a, b) = (after_x, after_y),
                order => return order,
            }
            continue;
        }
        match first.to_lowercase().cmp(second.to_lowercase()) {
            Order::Equal => {
                a = &a[first.len_utf8()..];
                b = &b[second.len_utf8()..];
            }
            order => return order,
        }
    }
}

pub(super) fn sort(rows: &mut [DirEntryRow], by: SortBy) {
    rows.sort_unstable_by(|left, right| {
        let names = || by_name(left.name_str(), right.name_str());
        right.is_dir.cmp(&left.is_dir).then_with(|| match by {
            SortBy::Name => names(),
            SortBy::Newest => right.modified.cmp(&left.modified).then_with(names),
            SortBy::Largest => right.size.cmp(&left.size).then_with(names),
            SortBy::Kind => by_name(
                name_extension(left.name_str()),
                name_extension(right.name_str()),
            )
            .then_with(names),
        })
    });
}

/// How far a list is scrolled, in design units. What is drawn glides after
/// it (`drawn`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ListScroll(pub i32);

/// One notch of the wheel.
const WHEEL_STEP: i32 = 44;

impl ListScroll {
    /// Moves by `notches` of the wheel over a list `content` high seen
    /// through a window `view` high.
    pub fn wheel(&mut self, notches: i32, content: i32, view: i32) {
        self.0 = self.0.saturating_add(notches.saturating_mul(WHEEL_STEP));
        self.keep(content, view);
    }

    pub fn keep(&mut self, content: i32, view: i32) {
        self.0 = self.0.clamp(0, (content - view).max(0));
    }

    /// Scrolls just far enough to show `top..bottom`.
    pub fn reveal(&mut self, top: i32, bottom: i32, content: i32, view: i32) {
        self.0 = self.0.min(top).max(bottom - view);
        self.keep(content, view);
    }

    /// Where the list is drawn in this frame, in physical pixels. `list`
    /// names the list; another one starts where it is instead of gliding.
    pub fn drawn(self, layout: Layout, list: u32, now: u64) -> i32 {
        motion::tween(
            motion::tween_key(31, list),
            layout.scale.logical(self.0),
            motion::QUICK,
            now,
        )
    }
}

/// The thin bar at the right edge of a list that is longer than its window.
pub(super) fn draw_scrollbar(
    painter: &mut Painter<'_>,
    layout: Layout,
    track: Rect,
    content: i32,
    drawn: i32,
    color: Rgba,
) {
    if content <= track.height || track.height <= 0 {
        return;
    }
    let area = layout.rect(track);
    let whole = layout.scale.logical(content).max(1);
    let length = (i64::from(area.height) * i64::from(area.height) / i64::from(whole)) as i32;
    let length = length.max(layout.scale.logical(18)).min(area.height);
    let room = (whole - area.height).max(1);
    let at = (i64::from(area.height - length) * i64::from(drawn.clamp(0, room)) / i64::from(room))
        as i32;
    painter.fill_rounded_rect(
        Rect::new(area.x, area.y + at, area.width, length),
        CornerRadii::all((area.width / 2).max(1)),
        color,
    );
}

/// Names a list for `ListScroll::drawn`.
pub(super) fn list_id(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let row = |name: &str, is_dir: bool, size: u64, modified: u64| {
        let mut text = FileName::new();
        let _ = text.push_str_checked(name);
        DirEntryRow {
            name: text,
            is_dir,
            size,
            modified,
            picked: false,
            place: 0,
        }
    };
    let mut rows = [
        row("page 10.txt", false, 5, 30),
        row("Page 2.TXT", false, 9, 10),
        row("zoo", true, 0, 0),
        row("page 02.pdf", false, 1, 20),
        row("Äpfel", true, 0, 0),
    ];
    let mut reads = |by: SortBy, wanted: [&str; 5]| {
        sort(&mut rows, by);
        rows.iter().map(|row| row.name_str()).eq(wanted)
    };
    let sorted = reads(
        SortBy::Name,
        ["zoo", "Äpfel", "page 02.pdf", "Page 2.TXT", "page 10.txt"],
    ) && reads(
        SortBy::Newest,
        ["zoo", "Äpfel", "page 10.txt", "page 02.pdf", "Page 2.TXT"],
    ) && reads(
        SortBy::Largest,
        ["zoo", "Äpfel", "Page 2.TXT", "page 10.txt", "page 02.pdf"],
    ) && reads(
        SortBy::Kind,
        ["zoo", "Äpfel", "page 02.pdf", "Page 2.TXT", "page 10.txt"],
    );
    // A folder with more items than a screen, one with a name of 200 letters.
    const FOLDER: &str = "/tmp/FLIST";
    const LONG: &str = "Üb a name that goes on and on ";
    let _ = vfs::create_directory(FOLDER, 0o777);
    let mut long = alloc::string::String::new();
    while long.len() + LONG.len() < 200 {
        long.push_str(LONG);
    }
    let paths: Vec<_> = (0..20)
        .map(|index| alloc::format!("{FOLDER}/item {index}.txt"))
        .chain([alloc::format!("{FOLDER}/{long}.txt")])
        .collect();
    for path in &paths {
        let _ = save_whole(path, b"1234567");
    }
    let (listed, more) = list_directory(FOLDER, MOST_ITEMS);
    let whole = !more
        && listed.len() == paths.len()
        && listed.iter().all(|row| row.size == 7)
        && listed
            .iter()
            .any(|row| row.name_str().strip_suffix(".txt") == Some(long.as_str()));
    let capped = {
        let (some, more) = list_directory(FOLDER, 5);
        some.len() == 5 && more
    };
    for path in &paths {
        let _ = vfs::remove(path, false);
    }
    let _ = vfs::remove(FOLDER, true);
    let mut at = ListScroll(0);
    at.wheel(3, 1_000, 200);
    let mut scrolls = at.0 == 3 * WHEEL_STEP;
    at.wheel(1_000, 1_000, 200);
    scrolls &= at.0 == 800;
    at.reveal(100, 150, 1_000, 200);
    scrolls &= at.0 == 100;
    at.wheel(i32::MIN, 100, 200);
    scrolls &= at.0 == 0;
    let inside = names_stay_inside();
    let typed = any_letter_can_be_typed();
    let verified = sorted && whole && capped && scrolls && inside && typed;
    crate::serial::format(format_args!(
        "AEROS_FOLDER_LISTS sorted={sorted} whole_names={whole} capped={capped} scrolls={scrolls} names_inside={inside} names_typed={typed} verified={verified}\n"
    ));
    verified
}

/// Names scrolled half out of a list are cut at its edge: inside it they look
/// as they always do, outside nothing is drawn.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn names_stay_inside() -> bool {
    const SIDE: usize = 64;
    let Some(font) = FontCatalog::load().ui() else {
        return false;
    };
    let draw = |clip: Option<Rect>| {
        let mut pixels = alloc::vec![0u32; SIDE * SIDE];
        let info = FrameBufferInfo {
            address: pixels.as_mut_ptr(),
            size: pixels.len() * core::mem::size_of::<u32>(),
            width: SIDE,
            height: SIDE,
            stride: SIDE,
            format: crate::framebuffer::PixelFormat::Bgr,
        };
        // SAFETY: `pixels` is SIDE x SIDE pixels, and outlives the frame.
        let mut frame = unsafe { FrameBuffer::new(info) };
        let mut painter = Painter::new(&mut frame);
        if let Some(clip) = clip {
            painter.set_clip(clip);
        }
        let white = Color::rgb(255, 255, 255);
        painter.text(font, Point::new(-6, 2), "gÄgÄ\ngÄgÄ", 28, white);
        pixels
    };
    let clip = Rect::new(9, 11, 23, 30);
    let (whole, cut) = (draw(None), draw(Some(clip)));
    let within = |at: usize| clip.contains(Point::new((at % SIDE) as i32, (at / SIDE) as i32));
    whole
        .iter()
        .enumerate()
        .any(|(at, &pixel)| pixel != 0 && !within(at))
        && cut
            .iter()
            .enumerate()
            .all(|(at, &pixel)| pixel == if within(at) { whole[at] } else { 0 })
}

/// Names and searches take letters with accents whole; separators and
/// characters that would disguise a name are refused.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn any_letter_can_be_typed() -> bool {
    let mut state = DesktopState::new();
    let _ = state.name_input.push_str_checked("New.txt");
    state.name_select = true;
    let mut typed = "Žlutý 5€".chars().all(|ch| state.type_name_char(ch, false));
    typed &= !['/', '\\', '\n', '\u{202e}', '\u{200b}', '\u{feff}']
        .iter()
        .any(|ch| state.type_name_char(*ch, false));
    typed &= state.name_input.as_str() == "Žlutý 5€.txt";
    typed &= !state.type_name_char('é', true) && name_letter('e', true) == Some('E');
    state.search_open = true;
    typed &= "Üb".chars().all(|ch| state.push_search_char(ch));
    state.search_key(DesktopKey::Backspace);
    let search = state.search_input.get(..state.search_len) == Some("Ü".as_bytes());
    while state.push_search_char('é') {}
    typed
        && search
        && core::str::from_utf8(&state.search_input[..state.search_len]).is_ok()
        && contains_text("Übung ČESKY", "česky")
        && !contains_text("Ubung", "übung")
}
