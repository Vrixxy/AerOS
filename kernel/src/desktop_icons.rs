//! The Desktop folder's items on the wallpaper: folders, pictures (their own
//! thumbnail) and files, placed freely by dragging (no grid; overlapping is
//! fine) and remembered in `/data/DESKPOS.DAT`. Double-click opens, the
//! right-click menu opens, renames or deletes, and a new folder or file
//! appears where the desktop was right-clicked with its name being edited.
//! Several items picked with a box, Ctrl-click or Ctrl+A move, go into a
//! folder and are deleted together.

use super::*;
use alloc::vec::Vec;

pub(super) const MAX_ITEMS: usize = 48;
/// An item's cell in design units: the 40x40 icon box centred at the top,
/// the name under it.
const CELL_W: i32 = 80;
const CELL_H: i32 = 62;
/// Where new items go when nothing was placed there: the first cell and the
/// step between cells, row by row.
const FIRST: Point = Point::new(37, 58);
const STEP_X: i32 = 80;
const STEP_Y: i32 = 70;
/// Where an item may sit: below the corner buttons, above the dock.
const AREA: Rect = Rect::new(0, 30, DESIGN_WIDTH, DOCK_TOP - 64);
const POSITIONS_PATH: &str = "/data/DESKPOS.DAT";
const POSITIONS_MAGIC: &[u8; 3] = b"DP1";
pub(super) const MAX_POSITIONS: usize = 64;
/// Pictures larger than this are shown with a plain tile instead of a
/// thumbnail.
const THUMB_MAX_BYTES: usize = 8 * 1024 * 1024;
const THUMB_W: usize = 160;
const THUMB_H: usize = 120;
/// The designs' corner radius: 18 of the folder's 130.
const ROUND_PER_130: i32 = 18;
/// A press that moves less than this (design units) is a click, not a drag.
const DRAG_SLOP: i32 = 3;
const REFRESH_NS: u64 = 1_500_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Folder,
    Picture,
    File,
}

#[derive(Clone, Copy)]
pub(super) struct Item {
    pub name: FileName,
    pub kind: Kind,
    /// The top-left of the item's cell, in design units.
    pub at: Point,
    size: u64,
}

impl Item {
    const EMPTY: Self = Self {
        name: shell::Text::new(),
        kind: Kind::File,
        at: Point::new(0, 0),
        size: 0,
    };

    fn cell(&self) -> Rect {
        Rect::new(self.at.x, self.at.y, CELL_W, CELL_H)
    }

    fn icon(&self) -> Rect {
        Rect::new(self.at.x + 20, self.at.y, 40, 40)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    start: Point,
    moved: bool,
}

/// What the pointer is over while items are dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Folder(usize),
    Trash,
}

struct Thumb {
    name: FileName,
    size: u64,
    /// Empty when the picture could not be read; a plain tile is shown.
    rgba: Vec<u8>,
}

pub(super) struct Icons {
    items: [Item; MAX_ITEMS],
    pub count: usize,
    pub selected: Option<usize>,
    pub renaming: Option<usize>,
    drag: Option<Drag>,
    /// Where each item was when the drag began.
    origins: [Point; MAX_ITEMS],
    target: Option<Target>,
    /// The selection box being dragged out on the empty desktop: where it
    /// started and where the pointer is (design units).
    marquee: Option<(Point, Point)>,
    /// Items picked together: in the selection box, or one by one with Ctrl
    /// (bit per item).
    marked: u64,
    /// What was picked before the selection box was started with Ctrl.
    marked_before: u64,
    last_click: (usize, u64),
    refreshed_ns: u64,
    signature: u64,
    positions: Vec<(FileName, Point)>,
    positions_read: bool,
    thumbs: Vec<Thumb>,
}

struct Global(core::cell::UnsafeCell<Icons>);

// SAFETY: only the desktop loop touches the desktop items.
unsafe impl Sync for Global {}

static ICONS: Global = Global(core::cell::UnsafeCell::new(Icons {
    items: [Item::EMPTY; MAX_ITEMS],
    count: 0,
    selected: None,
    renaming: None,
    drag: None,
    origins: [Point::new(0, 0); MAX_ITEMS],
    target: None,
    marquee: None,
    marked: 0,
    marked_before: 0,
    last_click: (usize::MAX, 0),
    refreshed_ns: 0,
    signature: 0,
    positions: Vec::new(),
    positions_read: false,
    thumbs: Vec::new(),
}));

#[track_caller]
pub(super) fn get() -> &'static mut Icons {
    crate::scheduler::expect_desktop();
    // SAFETY: single user (the desktop loop).
    unsafe { &mut *ICONS.0.get() }
}

/// The folder the desktop shows.
pub(super) fn folder() -> &'static str {
    files_place_path(FilesPlace::Desktop)
}

fn path_of(name: &str) -> shell::Text<256> {
    let mut joined: shell::Text<256> = shell::Text::new();
    let _ = shell::normalize_path(folder(), name, &mut joined);
    joined
}

/// The default cell `slot` (row by row from the top left).
fn slot_cell(slot: usize) -> Point {
    let columns = ((AREA.width - FIRST.x) / STEP_X).max(1) as usize;
    let column = (slot % columns) as i32;
    let row = (slot / columns) as i32;
    Point::new(FIRST.x + column * STEP_X, FIRST.y + row * STEP_Y)
}

/// Keeps a cell inside the area items may use.
fn clamp_cell(at: Point) -> Point {
    Point::new(
        at.x.clamp(AREA.x, AREA.right() - CELL_W),
        at.y.clamp(AREA.y, AREA.bottom() - CELL_H),
    )
}

/// An item of the desktop got another name, here or in Files: it keeps its
/// place.
pub(super) fn renamed(from: &str, to: &str) {
    fn name(path: &str) -> Option<&str> {
        let name = path.strip_prefix(folder())?.strip_prefix('/')?;
        (!name.contains('/')).then_some(name)
    }
    let (Some(old), Some(new)) = (name(from), name(to)) else {
        return;
    };
    let icons = get();
    if !icons.positions_read {
        icons.read_positions();
    }
    let place = icons
        .positions
        .iter()
        .find(|(known, _)| known.as_str() == old);
    if let Some(at) = place.map(|(_, at)| *at) {
        icons.place(new, at);
        icons.refresh();
        icons.save_positions();
    }
}

/// The positions file: magic, a count, then per item its cell's x and y
/// (little-endian i16) and its name (a length byte and the bytes).
pub(super) fn encode_positions(entries: &[(FileName, Point)], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(POSITIONS_MAGIC);
    let count = entries.len().min(MAX_POSITIONS);
    out.push(count as u8);
    for (name, at) in entries.iter().take(count) {
        out.extend_from_slice(&(at.x.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_le_bytes());
        out.extend_from_slice(&(at.y.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_le_bytes());
        let bytes = name.as_str().as_bytes();
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
}

/// Reads a positions file (it came from disk): entries with a valid name,
/// at most `MAX_POSITIONS`, cells inside the desktop; `None` if it is not
/// one.
pub(super) fn decode_positions(bytes: &[u8]) -> Option<Vec<(FileName, Point)>> {
    if bytes.get(..3)? != POSITIONS_MAGIC {
        return None;
    }
    let count = (*bytes.get(3)? as usize).min(MAX_POSITIONS);
    let mut entries = Vec::new();
    let mut at = 4usize;
    for _ in 0..count {
        let x = i16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]);
        let y = i16::from_le_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]);
        let length = *bytes.get(at + 4)? as usize;
        let name = bytes.get(at + 5..at + 5 + length)?;
        at += 5 + length;
        let Ok(name) = core::str::from_utf8(name) else {
            continue;
        };
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            continue;
        }
        let mut text = FileName::new();
        if text.push_str_checked(name) {
            entries.push((text, clamp_cell(Point::new(x as i32, y as i32))));
        }
    }
    Some(entries)
}

impl Icons {
    pub(super) fn item(&self, index: usize) -> Option<&Item> {
        self.items.get(index).filter(|_| index < self.count)
    }

    fn read_positions(&mut self) {
        self.positions_read = true;
        let mut buffer = alloc::vec![0u8; 4 + MAX_POSITIONS * (5 + vfs::MAX_NAME)];
        if let Ok(length) = shell::read_file(POSITIONS_PATH, &mut buffer)
            && let Some(entries) = buffer.get(..length).and_then(decode_positions)
        {
            self.positions = entries;
        }
    }

    fn save_positions(&mut self) {
        self.positions = (0..self.count)
            .map(|index| (self.items[index].name, self.items[index].at))
            .collect();
        let mut bytes = Vec::new();
        encode_positions(&self.positions, &mut bytes);
        if let Ok(descriptor) = vfs::open_file(POSITIONS_PATH, true, false, true, 0o644, true) {
            let _ = vfs::write(descriptor, &bytes, false);
            let _ = vfs::close(descriptor);
        }
    }

    /// Remembers where `name` goes (a new item, or one renamed).
    fn place(&mut self, name: &str, at: Point) {
        self.positions.retain(|(known, _)| known.as_str() != name);
        let mut text = FileName::new();
        if text.push_str_checked(name) {
            self.positions.push((text, clamp_cell(at)));
        }
    }

    /// Lists the Desktop folder again: items keep their places, new ones
    /// take the first free default cell. Returns whether anything changed.
    pub(super) fn refresh(&mut self) -> bool {
        if !self.positions_read {
            self.read_positions();
        }
        let (rows, _) = list_directory(folder(), MAX_ITEMS);
        let mut signature = 0xcbf2_9ce4_8422_2325u64;
        let mut items = [Item::EMPTY; MAX_ITEMS];
        let mut used = 0;
        for row in &rows {
            let name = row.name_str();
            if name.starts_with('.') && !SHOW_HIDDEN.load(Ordering::Relaxed) {
                continue;
            }
            let mut text = FileName::new();
            if !text.push_str_checked(name) || used >= MAX_ITEMS {
                continue;
            }
            let kind = if row.is_dir {
                Kind::Folder
            } else if wallpaper::is_picture(name) {
                Kind::Picture
            } else {
                Kind::File
            };
            items[used] = Item {
                name: text,
                kind,
                at: Point::new(i32::MIN, 0),
                size: row.size,
            };
            used += 1;
        }
        for item in items.iter_mut().take(used) {
            if let Some((_, at)) = self
                .positions
                .iter()
                .find(|(known, _)| known.as_str() == item.name.as_str())
            {
                item.at = *at;
            }
        }
        for index in 0..used {
            if items[index].at.x != i32::MIN {
                continue;
            }
            let free = (0..MAX_ITEMS * 2).map(slot_cell).find(|cell| {
                let rect = Rect::new(cell.x, cell.y, CELL_W, CELL_H);
                !items[..used]
                    .iter()
                    .any(|other| other.at.x != i32::MIN && other.cell().intersect(rect).is_some())
            });
            items[index].at = clamp_cell(free.unwrap_or(FIRST));
        }
        for item in items.iter().take(used) {
            for byte in item.name.as_str().bytes() {
                signature = (signature ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
            signature ^= (item.at.x as u64) << 20 ^ (item.at.y as u64) << 40 ^ item.size;
            signature = signature.rotate_left(7);
        }
        let changed = signature != self.signature || used != self.count;
        if changed {
            // A selection or edit follows its item by name.
            let keep = |index: Option<usize>, old: &[Item]| {
                let name = index.and_then(|index| old.get(index)).map(|item| item.name);
                name.and_then(|name| {
                    items[..used]
                        .iter()
                        .position(|item| item.name.as_str() == name.as_str())
                })
            };
            let old = self.items;
            self.selected = keep(self.selected, &old[..self.count]);
            self.marked = (0..self.count)
                .filter(|&index| self.marked & (1 << index) != 0)
                .filter_map(|index| keep(Some(index), &old[..self.count]))
                .fold(0, |bits, index| bits | 1 << index);
            let same = used == self.count
                && old[..used]
                    .iter()
                    .zip(&items[..used])
                    .all(|(old, new)| old.name.as_str() == new.name.as_str());
            if !same {
                // The numbers a drag holds are the old list's.
                self.drag = None;
                self.target = None;
            }
            self.renaming = keep(self.renaming, &old[..self.count]);
            self.items = items;
            self.count = used;
            self.signature = signature;
            self.thumbs.retain(|thumb| {
                items[..used].iter().any(|item| {
                    item.name.as_str() == thumb.name.as_str() && item.size == thumb.size
                })
            });
        }
        changed
    }

    /// Lists the folder again now and then (Files or Linux may change it).
    pub(super) fn tick(&mut self, now: u64) -> bool {
        if now.saturating_sub(self.refreshed_ns) < REFRESH_NS {
            return false;
        }
        self.refreshed_ns = now;
        self.refresh()
    }

    /// Reads the folder again at the next tick.
    pub(super) fn look_again(&mut self) {
        self.refreshed_ns = 0;
    }

    /// The folder something let go at `point` goes into: the one there, or
    /// the desktop's own.
    pub(super) fn place_at(&self, point: Point) -> shell::Text<256> {
        self.hit(point)
            .and_then(|index| self.items.get(index))
            .filter(|item| item.kind == Kind::Folder)
            .map_or_else(
                || {
                    let mut desktop = shell::Text::new();
                    let _ = desktop.push_str_checked(folder());
                    desktop
                },
                |item| path_of(item.name.as_str()),
            )
    }

    /// The topmost item whose cell holds `point`.
    pub(super) fn hit(&self, point: Point) -> Option<usize> {
        (0..self.count).rev().find(|&index| {
            let item = &self.items[index];
            let label = Rect::new(item.at.x, item.at.y + 40, CELL_W, 17);
            item.icon().contains(point) || label.contains(point)
        })
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some() || self.marquee.is_some()
    }

    /// Item `index` is selected, alone or with others.
    fn is_selected(&self, index: usize) -> bool {
        self.selected == Some(index) || (index < MAX_ITEMS && self.marked & (1 << index) != 0)
    }

    /// How many items are selected.
    pub(super) fn selected_count(&self) -> usize {
        (0..self.count)
            .filter(|&index| self.is_selected(index))
            .count()
    }

    fn selected_names(&self) -> Vec<FileName> {
        (0..self.count)
            .filter(|&index| self.is_selected(index))
            .map(|index| self.items[index].name)
            .collect()
    }

    pub(super) fn select_none(&mut self) {
        self.selected = None;
        self.marked = 0;
    }

    /// Makes item `index` the selection, unless it is part of one already.
    pub(super) fn select_for_menu(&mut self, index: usize) {
        if !self.is_selected(index) {
            self.marked = 0;
        }
        self.selected = Some(index);
    }

    /// Whether dragged items would go in the Trash if let go now.
    pub(super) fn over_trash(&self) -> bool {
        self.target == Some(Target::Trash)
    }

    fn target_at(&self, point: Point) -> Option<Target> {
        if dock_trash_at(point) {
            return Some(Target::Trash);
        }
        (0..self.count)
            .rev()
            .filter(|&index| self.items[index].kind == Kind::Folder && !self.is_selected(index))
            .find(|&index| self.items[index].icon().contains(point))
            .map(Target::Folder)
    }

    /// The selection box, if one is being dragged out.
    fn marquee_rect(&self) -> Option<Rect> {
        let (start, end) = self.marquee?;
        let (left, top) = (start.x.min(end.x), start.y.min(end.y));
        Some(Rect::new(
            left,
            top,
            (start.x - end.x).abs(),
            (start.y - end.y).abs(),
        ))
    }

    /// Follows the pointer while an item is held or a selection box is
    /// dragged out; true when something moved.
    pub(super) fn drag_to(&mut self, point: Point) -> bool {
        if let Some((start, end)) = self.marquee {
            if end == point {
                return false;
            }
            self.marquee = Some((start, point));
            let Some(area) = self.marquee_rect() else {
                return false;
            };
            self.marked = (0..self.count)
                .filter(|&index| {
                    let item = &self.items[index];
                    Rect::new(item.at.x + 20, item.at.y, 40, 57)
                        .intersect(area)
                        .is_some()
                })
                .fold(self.marked_before, |bits, index| bits | 1 << index);
            return true;
        }
        let Some(mut drag) = self.drag else {
            return false;
        };
        if !drag.moved
            && (point.x - drag.start.x)
                .abs()
                .max((point.y - drag.start.y).abs())
                < DRAG_SLOP
        {
            return false;
        }
        drag.moved = true;
        self.drag = Some(drag);
        let target = self.target_at(point);
        let mut changed = target != self.target;
        self.target = target;
        // The whole group stops at the desktop's edges, keeping its shape.
        let edges = (0..self.count)
            .filter(|&index| self.is_selected(index))
            .map(|index| self.origins[index])
            .map(|at| Rect::new(at.x, at.y, CELL_W, CELL_H))
            .reduce(|all, cell| {
                let (x, y) = (all.x.min(cell.x), all.y.min(cell.y));
                Rect::new(
                    x,
                    y,
                    all.right().max(cell.right()) - x,
                    all.bottom().max(cell.bottom()) - y,
                )
            });
        let Some(edges) = edges else {
            return changed;
        };
        let by = Point::new(
            (point.x - drag.start.x)
                .min(AREA.right() - edges.right())
                .max(AREA.x - edges.x),
            (point.y - drag.start.y)
                .min(AREA.bottom() - edges.bottom())
                .max(AREA.y - edges.y),
        );
        for index in 0..self.count {
            let from = self.origins[index];
            let at = clamp_cell(Point::new(from.x + by.x, from.y + by.y));
            if self.is_selected(index) && self.items[index].at != at {
                self.items[index].at = at;
                changed = true;
            }
        }
        changed
    }

    /// What was held is let go: a move is remembered, a drop on the Trash
    /// moves the items there. Returns what was dropped on a folder, and it.
    pub(super) fn drop_drag(&mut self) -> Option<(Arc<Vec<String>>, shell::Text<256>)> {
        if self.marquee.take().is_some() && self.marked.count_ones() == 1 {
            // One item boxed: it is the selection, as if clicked.
            self.selected = Some(self.marked.trailing_zeros() as usize);
            self.marked = 0;
        }
        let target = self.target.take();
        let drag = self.drag.take()?;
        if !drag.moved {
            // A plain click on one of several leaves only that one.
            self.marked = 0;
            self.selected = Some(drag.index);
            return None;
        }
        if target.is_some() {
            for index in 0..self.count {
                if self.is_selected(index) {
                    self.items[index].at = self.origins[index];
                }
            }
        }
        match target {
            Some(Target::Folder(index)) => {
                let into = path_of(self.item(index)?.name.as_str());
                let items = self.selected_names();
                let items = items
                    .iter()
                    .map(|name| String::from(path_of(name.as_str()).as_str()));
                let items = Arc::new(items.collect());
                self.select_none();
                return Some((items, into));
            }
            Some(Target::Trash) => self.delete_selected(),
            None => self.save_positions(),
        }
        None
    }

    /// Moves the selected items into `directory` (a free name is made for
    /// one that is taken there).
    fn move_selected(&mut self, directory: &str) {
        for name in self.selected_names() {
            let from = path_of(name.as_str());
            if jobs::uses(from.as_str()) {
                tell_about(name.as_str(), jobs::IN_USE);
            } else if let Err(failure) = move_unique(from.as_str(), directory, name.as_str()) {
                tell_about(name.as_str(), shell::vfs_error(failure));
            }
        }
        self.moved_away();
    }

    /// Moves the selected items to the Trash.
    pub(super) fn delete_selected(&mut self) {
        let _recording = undo::record(undo::Act::Delete);
        for name in self.selected_names() {
            let path = path_of(name.as_str());
            if jobs::uses(path.as_str()) {
                tell_about(name.as_str(), jobs::IN_USE);
            } else if let Err(failure) = move_to_trash(path.as_str(), name.as_str()) {
                tell_about(name.as_str(), shell::vfs_error(failure));
            }
        }
        self.moved_away();
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        (0..self.count).find(|&index| self.items[index].name.as_str() == name)
    }

    fn moved_away(&mut self) {
        self.select_none();
        self.refresh();
        self.save_positions();
    }

    fn thumbnail(&mut self, index: usize) -> Option<&[u8]> {
        let item = *self.items.get(index)?;
        if !self
            .thumbs
            .iter()
            .any(|thumb| thumb.name.as_str() == item.name.as_str())
        {
            let rgba = make_thumbnail(path_of(item.name.as_str()).as_str()).unwrap_or_default();
            self.thumbs.push(Thumb {
                name: item.name,
                size: item.size,
                rgba,
            });
        }
        let thumb = self
            .thumbs
            .iter()
            .find(|thumb| thumb.name.as_str() == item.name.as_str())?;
        (!thumb.rgba.is_empty()).then_some(thumb.rgba.as_slice())
    }
}

/// Says what went wrong with a desktop item, as a notification.
fn tell(message: &str) {
    crate::notify::push(0, "Desktop", message);
}

/// Says what went wrong with the item called `name`.
fn tell_about(name: &str, message: &str) {
    let mut text: shell::Text<160> = shell::Text::new();
    let _ = write!(text, "{name}: {message}");
    tell(text.as_str());
}

/// A picture file's thumbnail: `THUMB_W` x `THUMB_H` RGBA, the middle of
/// the picture filling it, corners rounded as the designs'.
fn make_thumbnail(path: &str) -> Option<Vec<u8>> {
    let size = vfs::metadata(path).ok()?.size as usize;
    if size == 0 || size > THUMB_MAX_BYTES {
        return None;
    }
    let mut data = alloc::vec![0u8; size];
    let descriptor = vfs::open_file_raw(path).ok()?;
    let mut done = 0;
    while done < size {
        match vfs::read_at(descriptor, done, data.get_mut(done..)?) {
            Ok(0) | Err(_) => break,
            Ok(read) => done += read,
        }
    }
    let _ = vfs::close(descriptor);
    if done != size {
        return None;
    }
    let (width, height) = crate::image::dimensions(&data)?;
    if width.checked_mul(height)? > 32 * 1024 * 1024 {
        return None;
    }
    let image = crate::image::decode(&data).ok()?;
    drop(data);
    let (width, height) = (image.width, image.height);
    let source = image.rgba();
    // The largest 4:3 middle of the picture.
    let (crop_w, crop_h) = if width * THUMB_H > height * THUMB_W {
        (height * THUMB_W / THUMB_H, height)
    } else {
        (width, width * THUMB_H / THUMB_W)
    };
    let (left, top) = ((width - crop_w) / 2, (height - crop_h) / 2);
    let mut out = alloc::vec![0u8; THUMB_W * THUMB_H * 4];
    for y in 0..THUMB_H {
        let y0 = top + y * crop_h / THUMB_H;
        let y1 = (top + (y + 1) * crop_h / THUMB_H).max(y0 + 1).min(height);
        for x in 0..THUMB_W {
            let x0 = left + x * crop_w / THUMB_W;
            let x1 = (left + (x + 1) * crop_w / THUMB_W).max(x0 + 1).min(width);
            let mut sum = [0u32; 4];
            let mut samples = 0u32;
            // At most 8x8 samples per thumbnail pixel keeps big photos quick.
            let step_y = ((y1 - y0) / 8).max(1);
            let step_x = ((x1 - x0) / 8).max(1);
            for sy in (y0..y1).step_by(step_y) {
                for sx in (x0..x1).step_by(step_x) {
                    let at = (sy * width + sx) * 4;
                    if let Some(pixel) = source.get(at..at + 4) {
                        for channel in 0..4 {
                            sum[channel] += pixel[channel] as u32;
                        }
                        samples += 1;
                    }
                }
            }
            let at = (y * THUMB_W + x) * 4;
            for channel in 0..4 {
                out[at + channel] = (sum[channel] / samples.max(1)) as u8;
            }
        }
    }
    round_corners(
        &mut out,
        THUMB_W,
        THUMB_H,
        THUMB_W * ROUND_PER_130 as usize / 130,
    );
    Some(out)
}

/// Makes the corners outside a `radius` arc transparent, the edge pixels
/// partly (4x4 samples each).
fn round_corners(rgba: &mut [u8], width: usize, height: usize, radius: usize) {
    let r4 = (radius * 4) as i64;
    for y in 0..height {
        for x in 0..width {
            let corner_x = if x < radius {
                Some(radius)
            } else if x >= width - radius {
                Some(width - radius)
            } else {
                None
            };
            let corner_y = if y < radius {
                Some(radius)
            } else if y >= height - radius {
                Some(height - radius)
            } else {
                None
            };
            let (Some(cx), Some(cy)) = (corner_x, corner_y) else {
                continue;
            };
            let mut inside = 0u32;
            for sy in 0..4i64 {
                for sx in 0..4i64 {
                    let dx = (x as i64 * 4 + sx) - cx as i64 * 4;
                    let dy = (y as i64 * 4 + sy) - cy as i64 * 4;
                    inside += (dx * dx + dy * dy <= r4 * r4) as u32;
                }
            }
            let at = (y * width + x) * 4 + 3;
            if let Some(alpha) = rgba.get_mut(at) {
                *alpha = (*alpha as u32 * inside / 16) as u8;
            }
        }
    }
}

/// Draws the items under everything else on the desktop; `clip` (physical)
/// is the part of the wallpaper redrawn this frame.
pub(super) fn draw(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
) {
    let icons = get();
    let carried = icons.drag.is_some_and(|drag| drag.moved);
    // What is carried passes over everything else.
    let count = icons.count;
    let order = [false, true]
        .into_iter()
        .flat_map(|on_top| (0..count).map(move |index| (on_top, index)));
    for (on_top, index) in order {
        let item = icons.items[index];
        let cell = layout.rect(item.cell());
        if (carried && icons.is_selected(index)) != on_top
            || painter.clip().intersect(cell.expand(4)).is_none()
        {
            continue;
        }
        let chosen = icons.is_selected(index) || icons.target == Some(Target::Folder(index));
        let wide = layout.rect(Rect::new(item.at.x + 20, item.at.y + 5, 40, 30));
        let round = |width: i32| CornerRadii::all((width * ROUND_PER_130 / 130).max(1));
        match item.kind {
            Kind::Folder => {
                let tab = Rect::new(wide.x, wide.y, wide.width * 73 / 130, wide.height * 40 / 97);
                painter.fill_rounded_rect(tab, round(wide.width), Rgba::opaque(0, 125, 202));
                let lift = wide.height * 14 / 97;
                let body = Rect::new(wide.x, wide.y + lift, wide.width, wide.height - lift);
                painter.fill_rounded_rect(body, round(wide.width), Rgba::opaque(0, 157, 255));
            }
            Kind::Picture => {
                painter.fill_rounded_rect(wide, round(wide.width), Rgba::opaque(128, 128, 128));
                let inset = (wide.width * 2 / 130).max(1);
                let inner = Rect::new(
                    wide.x + inset,
                    wide.y + inset,
                    wide.width - 2 * inset,
                    wide.height - 2 * inset,
                );
                match icons.thumbnail(index) {
                    Some(rgba) => {
                        painter.draw_rgba_scaled_alpha(inner, rgba, THUMB_W, THUMB_H, 255)
                    }
                    None => painter.fill_rounded_rect(
                        inner,
                        round(inner.width),
                        Rgba::opaque(48, 49, 57),
                    ),
                }
            }
            Kind::File => {
                let tall = layout.rect(Rect::new(item.at.x + 25, item.at.y, 30, 40));
                painter.fill_rounded_rect(
                    tall,
                    CornerRadii::all((tall.width * ROUND_PER_130 / 97).max(1)),
                    Rgba::opaque(217, 217, 217),
                );
            }
        }
        if chosen {
            // Selected (Figma): a blue outline round the icon, a blue name.
            let (shape, radius) = match item.kind {
                Kind::File => {
                    let tall = layout.rect(Rect::new(item.at.x + 25, item.at.y, 30, 40));
                    (tall, (tall.width * ROUND_PER_130 / 97).max(1))
                }
                _ => (wide, (wide.width * ROUND_PER_130 / 130).max(1)),
            };
            let line = layout.scale.logical(1).max(1);
            painter.stroke_rounded_rect(
                shape.expand(line),
                CornerRadii::all(radius + line),
                line as u8,
                SELECT_BLUE,
            );
        }
        let label_box = Rect::new(item.at.x, item.at.y + 43, CELL_W, 14);
        if icons.renaming == Some(index) {
            draw_name_editor(
                painter,
                layout,
                font,
                Rect::new(item.at.x - 4, item.at.y + 42, CELL_W + 8, 17),
                state.name_input.as_str(),
                state.name_select,
                state.name_tail,
            );
            continue;
        }
        let mut label: shell::Text<24> = shell::Text::new();
        let full = item.name.as_str();
        if full.len() > 15 {
            let mut end = 13;
            while !full.is_char_boundary(end) {
                end -= 1;
            }
            let _ = label.push_str_checked(&full[..end]);
            let _ = label.push_str_checked("...");
        } else {
            let _ = label.push_str_checked(full);
        }
        // A soft shadow keeps white names readable on a light wallpaper.
        centered_text(
            painter,
            layout,
            font,
            Rect::new(
                label_box.x,
                label_box.y + 1,
                label_box.width,
                label_box.height,
            ),
            label.as_str(),
            10,
            Color::rgb(0, 0, 0),
        );
        centered_text(
            painter,
            layout,
            font,
            label_box,
            label.as_str(),
            10,
            if chosen {
                Color::rgb(0x00, 0x9d, 0xff)
            } else {
                Color::rgb(255, 255, 255)
            },
        );
    }
    // The selection box (Figma): #009DFF at 10% inside, a solid edge.
    if let Some(area) = icons.marquee_rect() {
        let area = layout.rect(area);
        painter.fill_rounded_rect(area, CornerRadii::all(0), Rgba::new(0x00, 0x9d, 0xff, 26));
        painter.stroke_rounded_rect(
            area,
            CornerRadii::all(0),
            layout.scale.logical(1).max(1) as u8,
            SELECT_BLUE,
        );
    }
}

const SELECT_BLUE: Rgba = Rgba::opaque(0x00, 0x9d, 0xff);

impl DesktopState {
    /// A press on the desktop's own surface: selects, starts a drag, or
    /// (a second press soon after) opens. `None` when no item is there.
    pub(super) fn desk_click(&mut self, point: Point) -> Option<DesktopAction> {
        let icons = get();
        if let Some(editing) = icons.renaming {
            let on_editor = icons
                .item(editing)
                .is_some_and(|item| item.cell().contains(point));
            if !on_editor {
                self.desk_commit_rename();
            }
        }
        let icons = get();
        let adding = CTRL_HELD.load(Ordering::Relaxed);
        if adding {
            // The one selected so far joins the ones picked with Ctrl.
            if let Some(index) = icons.selected.take() {
                icons.marked |= 1 << index;
            }
        }
        let Some(index) = icons.hit(point) else {
            // Empty desktop: a selection box starts here.
            if !adding {
                icons.select_none();
            }
            icons.marked_before = icons.marked;
            icons.marquee = Some((point, point));
            return Some(DesktopAction::Redraw);
        };
        if adding {
            icons.marked ^= 1 << index;
            icons.last_click = (usize::MAX, 0);
            return Some(DesktopAction::Redraw);
        }
        if !icons.is_selected(index) {
            icons.marked = 0;
        }
        let now = crate::time::monotonic_nanoseconds();
        let again = icons.last_click.0 == index
            && now.saturating_sub(icons.last_click.1) < files_ui::DOUBLE_CLICK_NS;
        icons.last_click = (index, now);
        icons.selected = Some(index);
        if again {
            icons.drag = None;
            icons.marked = 0;
            self.desk_open(index);
            return Some(DesktopAction::Redraw);
        }
        icons.origins = core::array::from_fn(|index| icons.items[index].at);
        icons.drag = Some(Drag {
            index,
            start: point,
            moved: false,
        });
        Some(DesktopAction::Redraw)
    }

    /// Opens an item: a folder in Files, a file the way Files opens it.
    pub(super) fn desk_open(&mut self, index: usize) {
        let Some(item) = get().item(index).copied() else {
            return;
        };
        if item.kind == Kind::Picture {
            if let Err(message) = self.photos_open(path_of(item.name.as_str()).as_str()) {
                tell(message);
            }
            return;
        }
        if item.kind != Kind::Folder
            && let Some(said) = self.open_by_kind(path_of(item.name.as_str()).as_str())
        {
            tell(said.as_str());
            return;
        }
        self.open_files();
        if item.kind == Kind::Folder {
            self.files_open_path(path_of(item.name.as_str()).as_str());
            return;
        }
        self.files_open_path(folder());
        if self.files_select(item.name.as_str()) {
            let _ = self.files_open_selected();
        }
    }

    /// Starts editing an item's name in place.
    pub(super) fn desk_begin_rename(&mut self, index: usize) {
        let icons = get();
        let Some(item) = icons.item(index).copied() else {
            return;
        };
        self.name_input.clear();
        if !self.name_input.push_str_checked(item.name.as_str()) {
            return;
        }
        self.name_select = true;
        self.name_tail = 0;
        icons.selected = Some(index);
        icons.renaming = Some(index);
        // Typing goes to the name, not to a Linux app that had the keyboard.
        self.seamless.focus = 0;
    }

    /// Ends editing a name, renaming the item to it.
    pub(super) fn desk_commit_rename(&mut self) {
        let icons = get();
        let Some(index) = icons.renaming.take() else {
            return;
        };
        let mut name: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
        let _ = name.push_str_checked(self.name_input.as_str());
        self.name_input.clear();
        self.name_select = false;
        self.name_tail = 0;
        let Some(item) = icons.item(index).copied() else {
            return;
        };
        let new_name = name.as_str();
        if new_name.is_empty()
            || new_name == item.name.as_str()
            || new_name == "."
            || new_name == ".."
            || new_name.contains(['/', '\\', '\0'])
        {
            return;
        }
        let from = path_of(item.name.as_str());
        let to = path_of(new_name);
        if jobs::uses(from.as_str()) {
            tell_about(item.name.as_str(), jobs::IN_USE);
        } else if vfs::rename_noreplace(from.as_str(), to.as_str()).is_ok() {
            let _recording = undo::record(undo::Act::Rename);
            undo::moved(from.as_str(), to.as_str());
            renamed(from.as_str(), to.as_str());
            let icons = get();
            icons.selected = icons.index_of(new_name);
        } else {
            tell("That name is taken or not allowed here.");
        }
    }

    /// Keys while an item's name is edited on the desktop.
    pub(super) fn desk_rename_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        get().renaming?;
        Some(match key {
            DesktopKey::Escape => {
                get().renaming = None;
                self.name_input.clear();
                self.name_select = false;
                self.name_tail = 0;
                DesktopAction::Redraw
            }
            DesktopKey::Activate => {
                self.desk_commit_rename();
                DesktopAction::Redraw
            }
            DesktopKey::Backspace => {
                if core::mem::take(&mut self.name_select) {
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
                if self.type_name_char(ch, short_names_only(folder())) {
                    DesktopAction::Redraw
                } else {
                    DesktopAction::Idle
                }
            }
            _ => DesktopAction::Idle,
        })
    }

    /// Makes "New folder" or "New file.txt" in the Desktop folder with its
    /// cell where the desktop was right-clicked, and starts naming it.
    pub(super) fn desk_create(&mut self, is_folder: bool, at: Point) {
        let _ = vfs::create_directory(folder(), 0o755);
        let short = short_names_only(folder());
        for number in 1..100u32 {
            let mut name: shell::Text<40> = shell::Text::new();
            let _ = match (short, is_folder, number) {
                (true, true, _) => write!(name, "NEWFOLD{}", number.min(9)),
                (true, false, _) => write!(name, "NEWFILE{}.TXT", number.min(9)),
                (false, true, 1) => write!(name, "New folder"),
                (false, true, _) => write!(name, "New folder ({number})"),
                (false, false, 1) => write!(name, "New file.txt"),
                (false, false, _) => write!(name, "New file ({number}).txt"),
            };
            let target = path_of(name.as_str());
            let made = if is_folder {
                vfs::create_directory(target.as_str(), 0o777)
            } else {
                vfs::open_file(target.as_str(), true, true, false, 0o644, true).and_then(vfs::close)
            };
            match made {
                Ok(()) => {
                    let _recording = undo::record(undo::Act::Create);
                    undo::made(target.as_str());
                    let icons = get();
                    icons.place(name.as_str(), Point::new(at.x - CELL_W / 2, at.y - 20));
                    icons.refresh();
                    icons.save_positions();
                    if let Some(index) =
                        (0..icons.count).find(|&i| icons.items[i].name.as_str() == name.as_str())
                    {
                        self.desk_begin_rename(index);
                    }
                    return;
                }
                Err(vfs::VfsError::Exists) => continue,
                Err(failure) => {
                    tell(shell::vfs_error(failure));
                    return;
                }
            }
        }
    }

    /// Puts the selected items in a new folder, where the first of them was,
    /// and starts naming it.
    pub(super) fn desk_gather(&mut self) {
        let icons = get();
        let _recording = undo::record(undo::Act::Create);
        let names = icons.selected_names();
        let Some(at) = (0..icons.count)
            .find(|&index| icons.is_selected(index))
            .map(|index| icons.items[index].at)
        else {
            return;
        };
        self.desk_create(true, Point::new(at.x + CELL_W / 2, at.y + 20));
        let icons = get();
        let Some(folder) = icons.renaming.and_then(|index| icons.item(index)).copied() else {
            return;
        };
        icons.marked = (0..icons.count)
            .filter(|&index| {
                let name = icons.items[index].name;
                names.iter().any(|other| other.as_str() == name.as_str())
            })
            .fold(0, |bits, index| bits | 1 << index);
        icons.selected = None;
        icons.move_selected(path_of(folder.name.as_str()).as_str());
        if let Some(index) =
            (0..icons.count).find(|&i| icons.items[i].name.as_str() == folder.name.as_str())
        {
            self.desk_begin_rename(index);
        }
    }

    /// Remembers the selected items for a paste, here or in Files.
    pub(super) fn desk_copy(&mut self, cut: bool) {
        let names = get().selected_names();
        if names.is_empty() {
            return;
        }
        let paths = names.iter().map(|name| path_of(name.as_str()));
        self.files_clip = Arc::new(paths.map(|path| String::from(path.as_str())).collect());
        self.files_clip_cut = cut;
    }

    /// Puts the remembered items on the desktop.
    pub(super) fn desk_paste(&mut self) {
        let sources = self.files_clip.clone();
        if !sources.is_empty() {
            self.files_put(&sources, folder(), self.files_clip_cut);
            get().look_again();
        }
    }

    /// Keys for selected desktop items: Enter opens, Delete deletes, F2
    /// renames, Escape lets go of them.
    pub(super) fn desk_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.screen != Screen::Desktop
            || self.app != DesktopApp::None
            || self.overlay != Overlay::None
            || self.focus_visible
        {
            return None;
        }
        let icons = get();
        if let DesktopKey::Character(ch) = key {
            let found = self.type_ahead.take(
                ch,
                icons.items[..icons.count]
                    .iter()
                    .map(|item| item.name.as_str()),
                icons.selected,
                crate::time::monotonic_nanoseconds(),
            )?;
            icons.select_none();
            icons.selected = Some(found);
            return Some(DesktopAction::Redraw);
        }
        match (key, icons.selected_count(), icons.selected) {
            (_, 0, _) => return None,
            (DesktopKey::Delete, ..) => icons.delete_selected(),
            (DesktopKey::Escape, ..) => icons.select_none(),
            (DesktopKey::Activate, 1, Some(index)) => self.desk_open(index),
            (DesktopKey::Rename, 1, Some(index)) => self.desk_begin_rename(index),
            _ => return None,
        }
        Some(DesktopAction::Redraw)
    }

    /// Ctrl+A on the desktop.
    pub(super) fn desk_select_all(&mut self) {
        let icons = get();
        icons.selected = None;
        icons.marked = (0..icons.count).fold(0, |bits, index| bits | 1 << index);
    }
}

/// Positions files round-trip; damaged ones never panic, never give more
/// than `MAX_POSITIONS` entries, a name with `/` or a cell off the desktop.
/// Then a new folder made at a right-click lands there, takes a typed name
/// and keeps a dragged place across a fresh read. `(file, desktop)`.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test(rng: &mut dyn FnMut() -> u64) -> (bool, bool) {
    let mut entries = Vec::new();
    for (name, x, y) in [
        ("Projects", 37, 58),
        ("photo.jpg", 400, 200),
        ("notes.txt", -50, 900),
    ] {
        let mut text = FileName::new();
        let _ = text.push_str_checked(name);
        entries.push((text, Point::new(x, y)));
    }
    let mut blob = Vec::new();
    encode_positions(&entries, &mut blob);
    let round_trip = decode_positions(&blob).is_some_and(|back| {
        back.len() == 3
            && back[0].1 == Point::new(37, 58)
            && back[1].0.as_str() == "photo.jpg"
            && back[2].1 == clamp_cell(Point::new(-50, 900))
    });
    let mut survived = true;
    let mut scratch = [0u8; 256];
    for _ in 0..2_000 {
        let length = blob.len().min(scratch.len());
        scratch[..length].copy_from_slice(&blob[..length]);
        for _ in 0..1 + rng() % 4 {
            let at = (rng() as usize) % length.max(1);
            scratch[at] = rng() as u8;
        }
        let cut = length - (rng() as usize % 4).min(length);
        if let Some(back) = decode_positions(&scratch[..cut]) {
            survived &= back.len() <= MAX_POSITIONS
                && back.iter().all(|(name, at)| {
                    !name.as_str().contains('/') && AREA.contains(*at) && *at == clamp_cell(*at)
                });
        }
    }
    let file = round_trip && survived;

    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let _ = vfs::create_directory(folder(), 0o755);
    for name in ["stuff", "New folder"] {
        let _ = vfs::remove(path_of(name).as_str(), true);
    }
    state.desk_create(true, Point::new(300, 150));
    let icons = get();
    let made = icons.renaming.and_then(|index| icons.item(index).copied());
    let placed = made.is_some_and(|item| item.at == clamp_cell(Point::new(260, 130)));
    for _ in 0.."New folder".len() {
        state.desk_rename_key(DesktopKey::Backspace);
    }
    // Typed as scancodes through the desktop's decoder.
    let mut decoder = super::KeyDecoder::new();
    for code in [0x1fu8, 0x14, 0x16, 0x21, 0x21, 0x1c] {
        decoder.set_text_mode(state.text_input_active());
        if let Some(key) = decoder.feed(code) {
            state.handle(key);
        }
        let _ = decoder.feed(code | 0x80);
    }
    let renamed = vfs::metadata(path_of("stuff").as_str()).is_ok()
        && vfs::metadata(path_of("New folder").as_str()).is_err();
    let icons = get();
    let index = icons.index_of("stuff");
    let renamed = renamed && index.is_some() && icons.selected == index;
    let mut dragged = false;
    if let Some(index) = index {
        let at = icons.items[index].at;
        let grab = Point::new(at.x + 40, at.y + 20);
        state.desk_click(grab);
        let icons = get();
        icons.drag_to(Point::new(grab.x + 100, grab.y + 40));
        let _ = icons.drop_drag();
        icons.positions.clear();
        icons.read_positions();
        icons.signature = 0;
        icons.refresh();
        dragged = (0..icons.count).any(|i| {
            icons.items[i].name.as_str() == "stuff"
                && icons.items[i].at == clamp_cell(Point::new(at.x + 100, at.y + 40))
        });
    }
    // Under another name and back it stays where it is.
    let place = |name: &str| get().index_of(name).map(|index| get().items[index].at);
    let was = place("stuff");
    if vfs::rename_noreplace(path_of("stuff").as_str(), path_of("other").as_str()).is_ok() {
        self::renamed(path_of("stuff").as_str(), path_of("other").as_str());
        dragged &= was.is_some() && place("other") == was;
        let _ = vfs::rename_noreplace(path_of("other").as_str(), path_of("stuff").as_str());
        self::renamed(path_of("other").as_str(), path_of("stuff").as_str());
        dragged &= place("stuff") == was;
    }
    let icons = get();
    icons.select_none();
    icons.selected = icons.index_of("stuff");
    state.desk_copy(false);
    state.desk_paste();
    let pasted = jobs::play(true)
        && ["stuff", "stuff (2)"]
            .iter()
            .all(|name| vfs::metadata(path_of(name).as_str()).is_ok());
    for name in ["stuff", "stuff (2)"] {
        let _ = vfs::remove(path_of(name).as_str(), true);
    }
    let (moved, dropped) = group_self_test(&mut state);
    get().refresh();
    get().save_positions();
    let group = moved && dropped;
    crate::serial::format(format_args!(
        "AEROS_DESKTOP_ICONS positions_file={file} placed_at_click={placed} renamed={renamed} drag_kept={dragged} pasted={pasted} group_moved={moved} group_dropped={dropped} verified={}\n",
        file && placed && renamed && dragged && pasted && group
    ));
    (file, placed && renamed && dragged && pasted && group)
}

/// Two items picked with Ctrl keep their distance while dragged, then go
/// into the folder they are dropped on together: `(moved, dropped)`.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn group_self_test(state: &mut DesktopState) -> (bool, bool) {
    let names = ["pick-a", "pick-b", "pick-in"];
    let places = [
        Point::new(100, 100),
        Point::new(200, 100),
        Point::new(300, 200),
    ];
    let icons = get();
    for (name, at) in names.into_iter().zip(places) {
        let _ = vfs::create_directory(path_of(name).as_str(), 0o755);
        icons.place(name, at);
    }
    icons.refresh();
    let at = |name: &str| {
        let icons = get();
        (0..icons.count)
            .find(|&index| icons.items[index].name.as_str() == name)
            .map(|index| icons.items[index].at)
    };
    let middle = |cell: Point| Point::new(cell.x + CELL_W / 2, cell.y + 20);
    CTRL_HELD.store(true, Ordering::Relaxed);
    state.desk_click(middle(places[0]));
    state.desk_click(middle(places[1]));
    CTRL_HELD.store(false, Ordering::Relaxed);
    let picked = get().selected_count() == 2;
    state.desk_click(middle(places[0]));
    let start = middle(places[0]);
    get().drag_to(Point::new(start.x + 50, start.y + 30));
    let _ = get().drop_drag();
    let moved = picked
        && at(names[0]) == Some(Point::new(150, 130))
        && at(names[1]) == Some(Point::new(250, 130))
        && at(names[2]) == Some(places[2]);
    get().last_click = (usize::MAX, 0);
    state.desk_click(middle(Point::new(150, 130)));
    get().drag_to(middle(places[2]));
    let dropped = get().drop_drag();
    if let Some((items, into)) = dropped {
        state.files_put(&items, into.as_str(), true);
    }
    let inside = |name: &str| {
        let mut path: shell::Text<256> = shell::Text::new();
        let _ = shell::normalize_path(path_of(names[2]).as_str(), name, &mut path);
        path
    };
    let dropped = names[..2].iter().all(|name| {
        vfs::metadata(inside(name).as_str()).is_ok()
            && vfs::metadata(path_of(name).as_str()).is_err()
    });
    for name in &names[..2] {
        let _ = vfs::remove(inside(name).as_str(), true);
        let _ = vfs::remove(path_of(name).as_str(), true);
    }
    let _ = vfs::remove(path_of(names[2]).as_str(), true);
    (moved, dropped)
}
