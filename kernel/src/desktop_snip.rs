//! A picture of a part of the screen (Super+Shift+S): the screen goes darker,
//! the mouse draws the part, letting go saves it.

use super::*;

/// The part is saved once the darkening is off the screen.
const SETTLE_NS: u64 = 150_000_000;
/// Smaller than this (in pixels) was a click, not a part.
const LEAST: i32 = 8;

#[derive(Clone, Copy)]
pub(super) struct Snip {
    /// The click that opened this is over: the next one draws.
    ready: bool,
    /// Where the button went down, in pixels of the screen.
    from: Option<Point>,
    to: Point,
}

impl Snip {
    fn area(&self) -> Option<Rect> {
        let from = self.from?;
        let (x, y) = (from.x.min(self.to.x), from.y.min(self.to.y));
        Some(Rect::new(
            x,
            y,
            (from.x - self.to.x).abs(),
            (from.y - self.to.y).abs(),
        ))
    }
}

impl DesktopState {
    pub(super) fn snip_start(&mut self) {
        self.snip = Some(Snip {
            // From the keyboard there is no such click: a press in the same
            // frame already draws.
            ready: !crate::mouse::state().left,
            from: None,
            to: Point::new(0, 0),
        });
    }

    /// The pointer while a part is chosen: true when it belongs to that.
    pub(super) fn snip_pointer(&mut self, at: Point, held: bool, now: u64) -> bool {
        if self.screen != Screen::Desktop {
            self.snip = None;
        }
        let Some(snip) = self.snip.as_mut() else {
            return false;
        };
        if !snip.ready {
            snip.ready = !held;
            return true;
        }
        // Letting go counts too: a slow frame may see nothing in between.
        snip.to = at;
        if held {
            snip.from.get_or_insert(at);
            return true;
        }
        let area = snip.area();
        snip.from = None;
        if let Some(area) = area.filter(|area| area.width >= LEAST && area.height >= LEAST) {
            self.snip_take(Some(area), now);
        }
        true
    }

    fn snip_take(&mut self, part: Option<Rect>, now: u64) {
        self.snip = None;
        self.screenshot_part = part;
        self.screenshot_at_ns = now + SETTLE_NS;
    }

    /// Enter takes the whole screen, Escape nothing.
    pub(super) fn snip_key(&mut self, key: DesktopKey, now: u64) -> Option<DesktopAction> {
        self.snip.as_ref()?;
        match key {
            DesktopKey::Escape => self.snip = None,
            DesktopKey::Activate => self.snip_take(None, now),
            _ => return Some(DesktopAction::Idle),
        }
        Some(DesktopAction::Redraw)
    }
}

pub(super) fn draw_snip(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    screen: Rect,
    state: &DesktopState,
) {
    let Some(snip) = state.snip.as_ref() else {
        return;
    };
    let square = layout.radii(CornerRadii::all(0));
    let part = snip.area().and_then(|area| area.intersect(screen));
    let hole = part.unwrap_or(Rect::new(0, 0, 0, 0));
    let (right, bottom) = (hole.x + hole.width, hole.y + hole.height);
    for dark in [
        Rect::new(0, 0, screen.width, hole.y),
        Rect::new(0, hole.y, hole.x, hole.height),
        Rect::new(right, hole.y, screen.width - right, hole.height),
        Rect::new(0, bottom, screen.width, screen.height - bottom),
    ] {
        if dark.width > 0 && dark.height > 0 {
            painter.fill_rounded_rect(dark, square, Rgba::new(0, 0, 0, 120));
        }
    }
    let mut label: shell::Text<48> = shell::Text::new();
    let place = match part {
        Some(area) => {
            let line = layout.scale.logical(1).max(1);
            painter.stroke_rounded_rect(
                area.expand(line),
                square,
                line as u8,
                Rgba::new(255, 255, 255, 230),
            );
            let _ = write!(label, "{} x {}", area.width, area.height);
            let below = layout.to_logical(Point::new(area.x + area.width / 2, bottom));
            Rect::new(
                (below.x - 44).clamp(8, DESIGN_WIDTH - 96),
                (below.y + 6).min(DESIGN_HEIGHT - 28),
                88,
                20,
            )
        }
        None => {
            let _ = label.write_str("Drag over a part. Enter: all, Esc: cancel");
            Rect::new(DESIGN_WIDTH / 2 - 130, DESIGN_HEIGHT / 2 - 13, 260, 26)
        }
    };
    painter.fill_rounded_rect(
        layout.rect(place),
        layout.radii(CornerRadii::all(place.height / 2)),
        Rgba::new(20, 20, 22, 235),
    );
    centered_text(
        painter,
        layout,
        font,
        place,
        label.as_str(),
        11,
        Color::rgb(255, 255, 255),
    );
}

/// A part drawn in either direction is the same, a click takes nothing and
/// Escape ends it.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let (low, high) = (Point::new(10, 20), Point::new(110, 70));
    let mut draw = |from: Point, to: Point| {
        state.snip_start();
        // Still the click on "Capture a part of the screen".
        if let Some(snip) = state.snip.as_mut() {
            snip.ready = false;
        }
        state.snip_pointer(Point::new(500, 400), true, 5);
        state.screenshot_at_ns = 0;
        state.screenshot_part = None;
        let mine = state.snip_pointer(from, false, 5)
            && state.snip_pointer(from, true, 5)
            && state.snip_pointer(to, true, 5)
            && state.snip_pointer(to, false, 5);
        (mine, state.screenshot_part, state.snip.is_some())
    };
    let wanted = Some(Rect::new(10, 20, 100, 50));
    let area = draw(low, high) == (true, wanted, false) && draw(high, low) == (true, wanted, false);
    let click = draw(low, low) == (true, None, true);
    let quick = state.snip_pointer(low, true, 5)
        && state.snip_pointer(high, false, 5)
        && state.snip.is_none()
        && state.screenshot_part == wanted;
    state.screenshot_at_ns = 0;
    state.snip_start();
    let free = state.handle(DesktopKey::Escape) == DesktopAction::Redraw
        && state.snip.is_none()
        && state.screenshot_at_ns == 0
        && !state.snip_pointer(low, true, 5);
    let ok = area && click && quick && free;
    serial::format(format_args!(
        "AEROS_SCREEN_PART area={area} click={click} quick={quick} cancel={free} verified={ok}\n"
    ));
    ok
}
