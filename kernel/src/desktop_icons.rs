//! The Desktop folder's items on the wallpaper: folders, pictures (their own
//! thumbnail) and files, placed freely by dragging (no grid; overlapping is
//! fine) and remembered in `/data/DESKPOS.DAT`. Double-click opens, the
//! right-click menu opens, renames or deletes, and a new folder or file
//! appears where the desktop was right-clicked with its name being edited.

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
const AREA: Rect = Rect::new(0, 30, DESIGN_WIDTH, 312);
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
    pub name: shell::Text<64>,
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
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    grab: Point,
    start: Point,
    moved: bool,
}

struct Thumb {
    name: shell::Text<64>,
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
    last_click: (usize, u64),
    refreshed_ns: u64,
    signature: u64,
    positions: Vec<(shell::Text<64>, Point)>,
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

/// The positions file: magic, a count, then per item its cell's x and y
/// (little-endian i16) and its name (a length byte and the bytes).
pub(super) fn encode_positions(entries: &[(shell::Text<64>, Point)], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(POSITIONS_MAGIC);
    let count = entries.len().min(MAX_POSITIONS);
    out.push(count as u8);
    for (name, at) in entries.iter().take(count) {
        out.extend_from_slice(&(at.x.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_le_bytes());
        out.extend_from_slice(&(at.y.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_le_bytes());
        let bytes = name.as_str().as_bytes();
        out.push(bytes.len().min(63) as u8);
        out.extend_from_slice(bytes.get(..63).unwrap_or(bytes));
    }
}

/// Reads a positions file (it came from disk): entries with a valid name,
/// at most `MAX_POSITIONS`, cells inside the desktop; `None` if it is not
/// one.
pub(super) fn decode_positions(bytes: &[u8]) -> Option<Vec<(shell::Text<64>, Point)>> {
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
        let mut text: shell::Text<64> = shell::Text::new();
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
        let mut buffer = [0u8; 4 + MAX_POSITIONS * 68];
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
        let mut text: shell::Text<64> = shell::Text::new();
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
        let mut rows = [DirEntryRow::EMPTY; MAX_ITEMS];
        let (count, _) = list_directory(folder(), &mut rows);
        let mut signature = 0xcbf2_9ce4_8422_2325u64;
        let mut items = [Item::EMPTY; MAX_ITEMS];
        let mut used = 0;
        for row in rows.iter().take(count) {
            let name = row.name_str();
            if name.starts_with('.') && !SHOW_HIDDEN.load(Ordering::Relaxed) {
                continue;
            }
            let mut text: shell::Text<64> = shell::Text::new();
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

    /// The topmost item whose cell holds `point`.
    pub(super) fn hit(&self, point: Point) -> Option<usize> {
        (0..self.count).rev().find(|&index| {
            let item = &self.items[index];
            let icon = Rect::new(item.at.x + 20, item.at.y, 40, 40);
            let label = Rect::new(item.at.x, item.at.y + 41, CELL_W, 16);
            icon.contains(point) || label.contains(point)
        })
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Follows the pointer while an item is held; true when it moved.
    pub(super) fn drag_to(&mut self, point: Point) -> bool {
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
        let Some(item) = self.items.get_mut(drag.index) else {
            return false;
        };
        let at = clamp_cell(Point::new(point.x - drag.grab.x, point.y - drag.grab.y));
        if at == item.at {
            return false;
        }
        item.at = at;
        true
    }

    /// The item was let go: a move is remembered.
    pub(super) fn drop_drag(&mut self) {
        if let Some(drag) = self.drag.take()
            && drag.moved
        {
            self.save_positions();
        }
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
    clip: Option<Rect>,
) {
    let icons = get();
    if icons.count == 0 {
        return;
    }
    let previous = painter.clip();
    if let Some(region) = clip
        && !painter.set_clip(region)
    {
        return;
    }
    for index in 0..icons.count {
        let item = icons.items[index];
        let cell = layout.rect(item.cell());
        if painter.clip().intersect(cell.expand(4)).is_none() {
            continue;
        }
        if icons.selected == Some(index) {
            painter.fill_rounded_rect(
                layout.rect(Rect::new(
                    item.at.x + 2,
                    item.at.y - 3,
                    CELL_W - 4,
                    CELL_H + 1,
                )),
                layout.radii(CornerRadii::all(8)),
                Rgba::new(255, 255, 255, 46),
            );
        }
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
            Color::rgb(255, 255, 255),
        );
    }
    painter.set_clip(previous);
}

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
        let Some(index) = icons.hit(point) else {
            let had = icons.selected.take().is_some();
            return had.then_some(DesktopAction::Redraw);
        };
        let now = crate::time::monotonic_nanoseconds();
        let again = icons.last_click.0 == index
            && now.saturating_sub(icons.last_click.1) < files_ui::DOUBLE_CLICK_NS;
        icons.last_click = (index, now);
        icons.selected = Some(index);
        if again {
            icons.drag = None;
            self.desk_open(index);
            return Some(DesktopAction::Redraw);
        }
        let at = icons.items[index].at;
        icons.drag = Some(Drag {
            index,
            grab: Point::new(point.x - at.x, point.y - at.y),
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
        self.open_files();
        if item.kind == Kind::Folder {
            self.files_open_path(path_of(item.name.as_str()).as_str());
            return;
        }
        self.files_open_path(folder());
        if let Some(row) = (0..self.files_entry_count)
            .find(|&i| self.files_entries[i].name_str() == item.name.as_str())
        {
            self.files_selected = row;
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
        self.name_select =
            item.kind != Kind::Folder || !name_extension(item.name.as_str()).is_empty();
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
        if vfs::rename_noreplace(from.as_str(), to.as_str()).is_ok() {
            icons.place(new_name, item.at);
            icons.refresh();
            icons.save_positions();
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
                if ch.is_ascii() && self.type_name_byte(ch as u8, short_names_only(folder())) {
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

    /// Moves an item to the Trash.
    pub(super) fn desk_delete(&mut self, index: usize) {
        let icons = get();
        let Some(item) = icons.item(index).copied() else {
            return;
        };
        let path = path_of(item.name.as_str());
        if let Err(failure) = move_to_trash(path.as_str(), item.name.as_str()) {
            tell(shell::vfs_error(failure));
        }
        icons.selected = None;
        icons.refresh();
        icons.save_positions();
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
        let mut text: shell::Text<64> = shell::Text::new();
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
    // Typed as scancodes through the desktop's decoder: s, t and f are app
    // shortcuts unless renaming switches it to text.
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
    let index = (0..icons.count).find(|&i| icons.items[i].name.as_str() == "stuff");
    let mut dragged = false;
    if let Some(index) = index {
        let at = icons.items[index].at;
        let grab = Point::new(at.x + 40, at.y + 20);
        state.desk_click(grab);
        let icons = get();
        icons.drag_to(Point::new(grab.x + 100, grab.y + 40));
        icons.drop_drag();
        icons.positions.clear();
        icons.read_positions();
        icons.signature = 0;
        icons.refresh();
        dragged = (0..icons.count).any(|i| {
            icons.items[i].name.as_str() == "stuff"
                && icons.items[i].at == clamp_cell(Point::new(at.x + 100, at.y + 40))
        });
    }
    let _ = vfs::remove(path_of("stuff").as_str(), true);
    get().refresh();
    get().save_positions();
    crate::serial::format(format_args!(
        "AEROS_DESKTOP_ICONS positions_file={file} placed_at_click={placed} renamed={renamed} drag_kept={dragged} verified={}\n",
        file && placed && renamed && dragged
    ));
    (file, placed && renamed && dragged)
}
