//! Photos: one picture in a window shaped like it (the user's Figma "photo
//! viewer UI", 2026-12-08). The window takes the picture's proportions within
//! a cap, so a big photo never fills the screen and a small one is shown at
//! its real size. The pencil renames the file.

use super::*;
use alloc::vec::Vec;

/// Title bar (Figma 47 x 0.608), corner radius (30 x 0.608) and the cap on
/// the picture area, all in logical units.
const TITLE: i32 = 29;
const RADIUS: i32 = 18;
const MAX_W: i32 = 420;
const MAX_H: i32 = 290;
const MIN_W: i32 = 180;
/// Pictures are shrunk to this edge when loaded (more than any screen shows).
const KEEP_EDGE: usize = 2048;
const MAX_FILE: usize = 64 * 1024 * 1024;

struct Photo {
    path: shell::Text<256>,
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    /// The last drawn size (physical) and the picture shrunk to it, with
    /// its bottom corners rounded.
    shown: (usize, usize),
    shown_rgba: Vec<u8>,
}

struct Slot(core::cell::UnsafeCell<Option<Photo>>);
// SAFETY: only the desktop loop (one task) touches the open photo.
unsafe impl Sync for Slot {}
static PHOTO: Slot = Slot(core::cell::UnsafeCell::new(None));
/// The screen's scale (physical pixels per 1000 logical units) when last
/// drawn, so a small picture opens at its real size.
static SCALE_MILLI: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(3_800);

fn photo() -> &'static mut Option<Photo> {
    crate::scheduler::expect_desktop();
    // SAFETY: see `Slot`; the desktop loop is the only caller.
    unsafe { &mut *PHOTO.0.get() }
}

/// Reads and decodes a picture, shrunk to `KEEP_EDGE` at most.
fn load(path: &str) -> Result<(usize, usize, Vec<u8>), &'static str> {
    let size = vfs::metadata(path)
        .map_err(|_| "can't open that picture")?
        .size as usize;
    if size == 0 || size > MAX_FILE {
        return Err("that picture is too big to show");
    }
    let mut data = alloc::vec![0u8; size];
    let descriptor = vfs::open_file_raw(path).map_err(|_| "can't open that picture")?;
    let mut done = 0;
    while done < size {
        match data
            .get_mut(done..)
            .map(|rest| vfs::read_at(descriptor, done, rest))
        {
            Some(Ok(read)) if read > 0 => done += read,
            _ => break,
        }
    }
    let _ = vfs::close(descriptor);
    if done != size {
        return Err("can't read that picture");
    }
    let image = crate::image::decode(&data).map_err(|_| "not a picture AerOS can show")?;
    let (width, height) = (image.width, image.height);
    let longest = width.max(height).max(1);
    if longest <= KEEP_EDGE {
        return Ok((width, height, image.rgba().to_vec()));
    }
    let (w, h) = (
        (width * KEEP_EDGE / longest).max(1),
        (height * KEEP_EDGE / longest).max(1),
    );
    Ok((w, h, shrink(image.rgba(), width, height, w, h)))
}

/// Box-filters `src` (`sw` x `sh` RGBA) down to `dw` x `dh`.
fn shrink(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = alloc::vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let (y0, y1) = (
            y * sh / dh,
            ((y + 1) * sh / dh).max(y * sh / dh + 1).min(sh),
        );
        for x in 0..dw {
            let (x0, x1) = (
                x * sw / dw,
                ((x + 1) * sw / dw).max(x * sw / dw + 1).min(sw),
            );
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    if let Some(pixel) = src.get((sy * sw + sx) * 4..(sy * sw + sx) * 4 + 4) {
                        for (total, value) in sum.iter_mut().zip(pixel) {
                            *total += u32::from(*value);
                        }
                        count += 1;
                    }
                }
            }
            if let Some(pixel) = out.get_mut((y * dw + x) * 4..(y * dw + x) * 4 + 4) {
                for (value, total) in pixel.iter_mut().zip(sum) {
                    *value = (total / count.max(1)) as u8;
                }
            }
        }
    }
    out
}

/// The window for the open photo: its picture area keeps the photo's
/// proportions, at most `MAX_W` x `MAX_H`, at most its real size, and at
/// least `MIN_W` wide; centred above the dock.
pub(super) fn window_rect() -> Rect {
    let (w, h) = photo()
        .as_ref()
        .map_or((300, 200), |photo| (photo.width, photo.height));
    let scale = SCALE_MILLI.load(core::sync::atomic::Ordering::Relaxed);
    let (width, height) = window_size(w, h, scale);
    Rect::new(
        (DESIGN_WIDTH - width) / 2,
        ((DOCK_RECT.y - height) / 2).max(8),
        width,
        height,
    )
}

/// Window size (logical) for a `w` x `h` picture at `scale` physical pixels
/// per 1000 logical units: real size, shrunk into the cap keeping its
/// proportions, never narrower than `MIN_W`; the title bar on top.
fn window_size(w: usize, h: usize, scale: u32) -> (i32, i32) {
    let scale = scale.clamp(500, 8000) as i64;
    let real = |side: usize| ((side.min(1 << 20) as i64 * 1000 / scale).max(1)) as i32;
    let (mut w, mut h) = (real(w), real(h));
    if w > MAX_W || h > MAX_H {
        let f = (MAX_W * 1000 / w).min(MAX_H * 1000 / h);
        w = (w * f / 1000).max(1);
        h = (h * f / 1000).max(1);
    }
    (w.max(MIN_W), h.max(60) + TITLE)
}

/// A 4000x3000 photo fits the cap at 4:3, a tall one keeps its shape, and a
/// small picture opens at its real size (but at least `MIN_W` wide).
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let (w, h) = window_size(4000, 3000, 3830);
    let wide = w <= MAX_W && h - TITLE <= MAX_H && (w * 3 - (h - TITLE) * 4).abs() <= 8;
    let (tw, th) = window_size(1500, 4000, 3830);
    let tall = th - TITLE <= MAX_H && tw < th - TITLE && tw >= MIN_W;
    let (sw, sh) = window_size(766, 383, 3830);
    let small = sw == MIN_W.max(200) && sh == 100 + TITLE;
    wide && tall && small
}

/// The picture's part of the window (logical): under the title, the photo
/// centred in it at its proportions.
fn picture_rect(outer: Rect) -> Rect {
    Rect::new(outer.x, outer.y + TITLE, outer.width, outer.height - TITLE)
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn draw(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    outer: Rect,
) {
    SCALE_MILLI.store(
        layout.scale.logical(1000).clamp(500, 8000) as u32,
        core::sync::atomic::Ordering::Relaxed,
    );
    let Some(photo) = photo().as_mut() else {
        return;
    };
    // Title bar: Figma D9D9D9 20% over the glass, 1 px #848484 inside.
    let bar = Rect::new(outer.x, outer.y, outer.width, TITLE);
    let bar_radii = layout.radii(CornerRadii::new(RADIUS, RADIUS, 0, 0));
    painter.fill_rounded_rect(layout.rect(bar), bar_radii, Rgba::new(217, 217, 217, 51));
    painter.stroke_rounded_rect(
        layout.rect(bar),
        bar_radii,
        1,
        Rgba::new(132, 132, 132, 255),
    );
    if state.photo_renaming {
        draw_name_editor(
            painter,
            layout,
            font,
            Rect::new(outer.x + 20, outer.y + 6, outer.width - 70, 17),
            state.name_input.as_str(),
            state.name_select,
            state.name_tail,
        );
    } else {
        text(
            painter,
            layout,
            font,
            Point::new(outer.x + 27, outer.y + 9),
            name_of(photo.path.as_str()),
            9,
            Color::rgb(255, 255, 255),
        );
    }
    draw_pencil(painter, layout, pencil_rect(outer));
    // Picture: shrunk once per size, bottom corners rounded like the window.
    let area = layout.rect(picture_rect(outer));
    let (aw, ah) = (area.width.max(1) as usize, area.height.max(1) as usize);
    let fit = (aw * 1000 / photo.width.max(1)).min(ah * 1000 / photo.height.max(1));
    let (dw, dh) = (
        (photo.width * fit / 1000).clamp(1, aw),
        (photo.height * fit / 1000).clamp(1, ah),
    );
    painter.fill_rounded_rect(
        area,
        layout.radii(CornerRadii::new(0, 0, RADIUS, RADIUS)),
        Rgba::opaque(10, 10, 10),
    );
    if photo.shown != (dw, dh) {
        photo.shown_rgba = shrink(&photo.rgba, photo.width, photo.height, dw, dh);
        photo.shown = (dw, dh);
        round_bottom(
            &mut photo.shown_rgba,
            dw,
            dh,
            (aw, ah),
            layout.scale.logical(RADIUS) as usize,
        );
    }
    let at = Rect::new(
        area.x + (aw - dw) as i32 / 2,
        area.y + (ah - dh) as i32 / 2,
        dw as i32,
        dh as i32,
    );
    painter.draw_rgba_scaled_alpha(at, &photo.shown_rgba, dw, dh, 255);
}

/// Clears the pixels outside the window's rounded bottom corners (the
/// picture is centred in an `area`-sized box, so only a picture that
/// reaches a bottom corner is cut).
fn round_bottom(rgba: &mut [u8], w: usize, h: usize, area: (usize, usize), radius: usize) {
    let (left, top) = ((area.0 - w) / 2, (area.1 - h) / 2);
    let radius = radius.max(1);
    for y in 0..h {
        let ay = top + y;
        if ay + radius < area.1 {
            continue;
        }
        let dy = (ay + radius + 1).saturating_sub(area.1);
        for x in 0..w {
            let ax = left + x;
            let dx = if ax < radius {
                radius - ax
            } else if ax + radius >= area.0 {
                ax + radius + 1 - area.0
            } else {
                continue;
            };
            if dx * dx + dy * dy > radius * radius
                && let Some(alpha) = rgba.get_mut((y * w + x) * 4 + 3)
            {
                *alpha = 0;
            }
        }
    }
}

fn pencil_rect(outer: Rect) -> Rect {
    Rect::new(outer.right() - 36, outer.y + 10, 9, 9)
}

/// A pencil: a white diagonal from bottom-left to top-right over a short
/// base line (the Figma icon's three white strokes).
fn draw_pencil(painter: &mut Painter<'_>, layout: Layout, at: Rect) {
    let white = Rgba::opaque(255, 255, 255);
    for step in 0..5 {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(
                at.x + 2 + step * 3 / 2,
                at.y + 6 - step * 3 / 2,
                2,
                2,
            )),
            layout.radii(CornerRadii::all(1)),
            white,
        );
    }
    painter.fill_rounded_rect(
        layout.rect(Rect::new(at.x, at.y + at.height - 1, 4, 1)),
        layout.radii(CornerRadii::all(0)),
        white,
    );
}

impl DesktopState {
    /// Opens a picture in Photos (from Files or the desktop).
    pub(super) fn photos_open(&mut self, path: &str) -> Result<(), &'static str> {
        let (width, height, rgba) = load(path)?;
        let mut kept: shell::Text<256> = shell::Text::new();
        if !kept.push_str_checked(path) {
            return Err("that picture's name is too long");
        }
        *photo() = Some(Photo {
            path: kept,
            width,
            height,
            rgba,
            shown: (0, 0),
            shown_rgba: Vec::new(),
        });
        self.photo_renaming = false;
        reset_window_shift(DesktopApp::Photos);
        self.set_app(DesktopApp::Photos);
        Ok(())
    }

    pub(super) fn photos_close(&mut self) {
        *photo() = None;
        self.photo_renaming = false;
    }

    /// A press in the Photos window: the pencil starts renaming; a press
    /// elsewhere ends it.
    pub(super) fn photos_click(&mut self, point: Point) -> Option<DesktopAction> {
        if self.app != DesktopApp::Photos {
            return None;
        }
        let outer = window_base_rect(DesktopApp::Photos);
        if pencil_rect(outer).contains(point) {
            let name = photo().as_ref().map(|photo| photo.path);
            if let Some(path) = name {
                self.name_input.clear();
                let _ = self.name_input.push_str_checked(name_of(path.as_str()));
                self.name_select = true;
                self.name_tail = 0;
                self.photo_renaming = true;
                self.seamless.focus = 0;
            }
            return Some(DesktopAction::Redraw);
        }
        if self.photo_renaming && outer.contains(point) {
            self.photos_commit_rename();
            return Some(DesktopAction::Redraw);
        }
        None
    }

    fn photos_commit_rename(&mut self) {
        self.photo_renaming = false;
        let mut name: shell::Text<NAME_INPUT_MAX> = shell::Text::new();
        let _ = name.push_str_checked(self.name_input.as_str());
        self.name_input.clear();
        self.name_select = false;
        self.name_tail = 0;
        let Some(photo) = photo().as_mut() else {
            return;
        };
        let new_name = name.as_str();
        let old = photo.path;
        let folder = old
            .as_str()
            .rsplit_once('/')
            .map_or("", |(folder, _)| folder);
        if new_name.is_empty()
            || new_name == name_of(old.as_str())
            || new_name == "."
            || new_name == ".."
            || new_name.contains(['/', '\\', '\0'])
        {
            return;
        }
        let mut to: shell::Text<256> = shell::Text::new();
        if !(to.push_str_checked(folder)
            && to.push_str_checked("/")
            && to.push_str_checked(new_name))
        {
            crate::notify::push(0, "Photos", "That name is too long.");
            return;
        }
        if vfs::rename_noreplace(old.as_str(), to.as_str()).is_ok() {
            photo.path = to;
        } else {
            crate::notify::push(0, "Photos", "That name is taken or not allowed here.");
        }
    }

    /// Keys while Photos is in front: typing a new name, or Escape to close.
    pub(super) fn photos_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.app != DesktopApp::Photos {
            return None;
        }
        if !self.photo_renaming {
            return match key {
                DesktopKey::Escape => {
                    self.app_close();
                    Some(DesktopAction::Redraw)
                }
                _ => None,
            };
        }
        Some(match key {
            DesktopKey::Escape => {
                self.photo_renaming = false;
                self.name_input.clear();
                self.name_select = false;
                self.name_tail = 0;
                DesktopAction::Redraw
            }
            DesktopKey::Activate => {
                self.photos_commit_rename();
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
                if ch.is_ascii() && self.type_name_byte(ch as u8, false) {
                    DesktopAction::Redraw
                } else {
                    DesktopAction::Idle
                }
            }
            _ => DesktopAction::Idle,
        })
    }
}
