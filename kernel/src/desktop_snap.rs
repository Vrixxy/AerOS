//! Linux windows in half of the screen, maximized or back at their own size:
//! with Super and an arrow key, or by dragging them to an edge.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

/// How a window sits on the screen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fit {
    /// Its own size, at its own place.
    Free,
    Half(Side),
    /// Everything above the dock.
    Full,
}

/// The frame of a window in one half of the space above the dock.
pub(super) fn half_rect(layout: Layout, side: Side) -> Rect {
    let area = seam_max_rect(layout, false);
    let gap = layout.scale.logical(3).max(1);
    let width = ((area.width - 3 * gap) / 2).max(1);
    let x = match side {
        Side::Left => gap,
        Side::Right => area.width - gap - width,
    };
    Rect::new(x, gap, width, (area.height - gap).max(1))
}

/// Where a window let go at `point` (physical) goes, if that is an edge.
pub(super) fn edge_at(layout: Layout, point: Point) -> Option<Fit> {
    let screen = seam_max_rect(layout, true);
    let reach = layout.scale.logical(2);
    if point.x <= reach {
        Some(Fit::Half(Side::Left))
    } else if point.x >= screen.width - 1 - reach {
        Some(Fit::Half(Side::Right))
    } else if point.y <= reach {
        Some(Fit::Full)
    } else {
        None
    }
}

/// The light that shows where the dragged window would go.
pub(super) fn draw_landing(painter: &mut Painter<'_>, layout: Layout, point: Point) {
    let place = match edge_at(layout, point) {
        Some(Fit::Half(side)) => half_rect(layout, side),
        Some(Fit::Full) => seam_max_rect(layout, false).expand(-layout.scale.logical(3)),
        _ => return,
    };
    let radii = layout.radii(CornerRadii::all(20));
    painter.fill_rounded_rect(place, radii, Rgba::new(255, 255, 255, 34));
    painter.stroke_rounded_rect(place, radii, 2, Rgba::new(255, 255, 255, 120));
}

impl Seamless {
    /// Whether a window of a Linux app is on the screen.
    pub(super) fn any_shown(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.id != 0 && !self.is_minimized(slot.id))
    }

    /// Whether a window covers the desktop's top left or top right corner.
    pub(super) fn covers_corner(&self, side: Side) -> bool {
        self.enabled
            && (self.covering() != 0
                || self.slots.iter().any(|slot| {
                    slot.id != 0 && slot.half == Some(side) && !self.is_minimized(slot.id)
                }))
    }
}

impl DesktopState {
    /// Super and an arrow key (its scancode) for the Linux window with the
    /// keyboard. False when that is not for a Linux window.
    pub(super) fn linux_window_key(&mut self, layout: Layout, code: u8) -> bool {
        if !self.seamless.enabled || self.app != DesktopApp::None || !crate::svm::linux_ready() {
            return false;
        }
        let id = self.seamless.focus;
        let Some(slot) = self.seamless.slot(id) else {
            // Up brings back what Down put away.
            let last = self.seamless.minimized.iter().rev().find(|id| **id != 0);
            let Some(&last) = last.filter(|_| code == 0x48) else {
                return false;
            };
            self.show_linux_window(last);
            return true;
        };
        let now = match slot.half {
            _ if slot.max => Fit::Full,
            Some(side) => Fit::Half(side),
            None => Fit::Free,
        };
        let wanted = match code {
            0x48 => Fit::Full,
            0x4b => Fit::Half(Side::Left),
            0x4d => Fit::Half(Side::Right),
            0x50 if now == Fit::Free => {
                self.seamless.minimize(id);
                self.promote_behind();
                return true;
            }
            0x50 => Fit::Free,
            _ => return false,
        };
        self.fit_linux_window(layout, id, if wanted == now { Fit::Free } else { wanted });
        true
    }

    /// Puts a Linux window somewhere and asks its app for the size of that.
    pub(super) fn fit_linux_window(&mut self, layout: Layout, id: u32, fit: Fit) {
        let Some(windows) = crate::svm::linux_windows() else {
            return;
        };
        let (Some(slot), Some(window)) = (
            self.seamless.slots.iter_mut().find(|slot| slot.id == id),
            windows.windows[..windows.count]
                .iter()
                .find(|window| window.id == id),
        ) else {
            return;
        };
        let (screen_w, screen_h) = (windows.screen_width, windows.screen_height);
        if !slot.max && slot.half.is_none() {
            slot.restore = (window.width, window.height);
        }
        slot.max = fit == Fit::Full;
        slot.manual = slot.max;
        slot.auto_max = false;
        slot.half = None;
        let margins = 2 * layout.scale.logical(6);
        let (frame, at, size) = match fit {
            Fit::Full => {
                // The guest window gets the shape of the space above the
                // dock, so it isn't stretched.
                let full = seam_max_rect(layout, true);
                let area = seam_max_rect(layout, false);
                let height = u64::from(screen_h) * area.height as u64 / full.height.max(1) as u64;
                (area, 0, (screen_w, height as u32))
            }
            Fit::Half(side) => {
                slot.half = Some(side);
                let frame = half_rect(layout, side);
                let width = ((frame.width - margins).max(1) as u32).min(screen_w);
                let at = match side {
                    Side::Left => 0,
                    Side::Right => screen_w - width,
                };
                (frame, at, (width, (frame.height - margins).max(1) as u32))
            }
            Fit::Free => {
                let origin = layout.point(Point::new(slot.x, slot.y));
                let (width, height) = slot.restore;
                let frame = Rect::new(
                    origin.x,
                    origin.y,
                    width.min(1 << 16) as i32 + margins,
                    height.min(1 << 16) as i32 + margins,
                );
                (frame, screen_w.saturating_sub(width) / 2, (width, height))
            }
        };
        // One pixel short of the screen: all of it means full screen.
        let height = size.1.clamp(80, screen_h.saturating_sub(1).max(80));
        crate::svm::linux_command(4, [id, at, 0, 0], b"");
        crate::svm::linux_command(5, [id, size.0.max(120), height, 0], b"");
        let now = crate::time::monotonic_nanoseconds();
        slot.glide.send(frame, now);
        self.motion_until_ns = self.motion_until_ns.max(now + SEAM_GLIDE_NS + 20_000_000);
        self.linux_to_front(id);
        self.seamless.hover = 0;
    }

    /// Pulls a window out of its half when it is dragged away from there.
    /// False while the pointer has hardly moved yet.
    pub(super) fn pull_from_half(&mut self, layout: Layout, id: u32, point: Point) -> bool {
        let Some(slot) = self.seamless.slot(id) else {
            return true;
        };
        let Some(side) = slot.half else {
            return true;
        };
        let start = half_rect(layout, side);
        let (grab_x, grab_y) = self.seamless.grab;
        let moved = (point.x - grab_x - start.x).abs() + (point.y - grab_y - start.y).abs();
        if moved <= layout.scale.logical(4) {
            return false;
        }
        self.fit_linux_window(layout, id, Fit::Free);
        // The title stays under the pointer, also when it is shorter now.
        let width = slot.restore.0.min(1 << 16) as i32;
        self.seamless.grab.0 = grab_x.min(width / 2);
        true
    }
}

/// Checks the places at a few screen sizes; prints `AEROS_LINUX_SNAP`.
pub(super) fn self_test() -> bool {
    let mut halves = true;
    let mut edges = true;
    let mut placed = true;
    for (width, height) in [(1_280, 720), (1_920, 1_080), (2_880, 1_800), (3_440, 1_440)] {
        let scale = Layout::full_scale(width as usize, height as usize);
        let layout = Layout {
            scale,
            offset: Point::new(
                (width - scale.logical(DESIGN_WIDTH)) / 2,
                (height - scale.logical(DESIGN_HEIGHT)) / 2,
            ),
        };
        let area = seam_max_rect(layout, false);
        let (left, right) = (
            half_rect(layout, Side::Left),
            half_rect(layout, Side::Right),
        );
        halves &= left.width == right.width
            && left.intersect(right).is_none()
            && left.x > 0
            && right.right() < area.width
            && right.bottom() <= area.bottom();
        let at = |x, y| edge_at(layout, Point::new(x, y));
        edges &= at(0, height / 2) == Some(Fit::Half(Side::Left))
            && at(width - 1, height / 2) == Some(Fit::Half(Side::Right))
            && at(width / 2, 0) == Some(Fit::Full)
            && at(width / 2, height / 2).is_none();
        placed &= new_windows_stay_on_screen(layout);
    }
    crate::serial::format(format_args!(
        "AEROS_LINUX_SNAP halves={halves} edges={edges} placed={placed} verified={}\n",
        halves && edges && placed
    ));
    halves && edges && placed
}

/// A window that opens small and then grows is in the middle again; one that
/// the user is moving stays where it is.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn new_windows_stay_on_screen(layout: Layout) -> bool {
    let area = seam_max_rect(layout, false);
    let mut windows = crate::svm::GuestWindows {
        page: None,
        count: 1,
        screen_width: area.width as u32,
        screen_height: area.height as u32 + 200,
        generation: 0,
        windows: [crate::svm::GuestWindow::EMPTY; crate::svm::GUEST_MAX_WINDOWS],
        popups: [crate::svm::GuestWindow::EMPTY; crate::svm::GUEST_MAX_POPUPS],
        popup_count: 0,
    };
    let set = |windows: &mut crate::svm::GuestWindows, share: u32| {
        let window = &mut windows.windows[0];
        window.id = 7;
        window.x = 1;
        window.width = area.width as u32 * share / 100;
        window.height = area.height as u32 * share / 100;
    };
    let mut seamless = Seamless::new();
    let place = |seamless: &Seamless| (seamless.slots[0].x, seamless.slots[0].y);
    set(&mut windows, 20);
    seamless.sync(layout, &windows);
    let small = place(&seamless);
    set(&mut windows, 80);
    seamless.sync(layout, &windows);
    let grown = place(&seamless);
    let frame = seam_geometry(layout, seamless.slots[0], &windows.windows[0]).chrome;
    seamless.drag = 7;
    set(&mut windows, 30);
    seamless.sync(layout, &windows);
    grown.0 < small.0
        && grown.1 < small.1
        && frame.x >= 0
        && frame.right() <= area.right()
        && frame.bottom() <= area.bottom()
        && place(&seamless) == grown
}
