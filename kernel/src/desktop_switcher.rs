use super::*;
use alloc::vec::Vec;

// Sizes from the Figma switcher (773 x 389 there, x 0.608 to design units).
const CARD_WIDTH: i32 = 157;
const CARD_HEIGHT: i32 = 146;
const GAP: i32 = 67;
const PADDING: i32 = 44;
const TOP: i32 = 53;
const BOTTOM: i32 = 37;
const PANEL_Y: i32 = 85;
const PANEL_RADIUS: i32 = 38;
/// The design's glass: light -45 degrees 80%, refraction 80, depth 100,
/// dispersion 97, frost 35, splay 0 (in AerOS's units, as for the prompt).
const SWITCHER_GLASS: crate::aerui::GlassOptics = crate::aerui::GlassOptics {
    depth: 16,
    refraction: 180,
    splay: 1,
    dispersion: 58,
    frost: 35,
    light_angle: 135,
    light: 80,
    tint: Rgba::new(0, 0, 0, 0),
    adaptive: true,
};
const MAX_APPS: usize = 9;

const ALL_APPS: [DesktopApp; MAX_APPS] = [
    DesktopApp::Terminal,
    DesktopApp::Files,
    DesktopApp::Browser,
    DesktopApp::Notes,
    DesktopApp::Settings,
    DesktopApp::Store,
    DesktopApp::Trash,
    DesktopApp::Linux,
    DesktopApp::Web,
];

fn app_bit(app: DesktopApp) -> u16 {
    1 << (app as u8)
}

/// What Alt+Tab can switch to: an AerOS app, or a Linux app's window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SwitchItem {
    App(DesktopApp),
    Linux(u32),
}

const MAX_ITEMS: usize = MAX_APPS + 8;

/// A picture of an item's window, as large as its card on the screen.
struct Preview {
    item: SwitchItem,
    size: (i32, i32),
    /// The Linux window's frame it shows, or when the switcher was opened.
    version: u64,
    at_ns: u64,
    /// XRGB with the rounded card's coverage in the top byte.
    pixels: Vec<u32>,
}

static PREVIEWS: crate::sync::TicketLock<Vec<Preview>> = crate::sync::TicketLock::new(Vec::new());
/// Linux windows' pictures follow them at most this often.
const PREVIEW_EVERY_NS: u64 = 80_000_000;
/// Drawing pictures takes at most about this long per frame.
const PREVIEW_BUDGET_NS: u64 = 6_000_000;
/// What shows where a window has no pixels.
const PREVIEW_BACK: u32 = 0x001c_1c20;

fn preview_buffer((width, height): (i32, i32)) -> Option<Vec<u32>> {
    let pixels = usize::try_from(width).ok()? * usize::try_from(height).ok()?;
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(pixels).ok()?;
    buffer.resize(pixels, PREVIEW_BACK);
    Some(buffer)
}

/// The top middle of a Linux picture shrunk to fill `size`: each pixel is
/// the average of up to 3 x 3 spread over what it covers.
fn shrink(surface: crate::svm::GuestSurface, size: (i32, i32)) -> Option<Vec<u32>> {
    let (from_w, from_h) = (surface.width, surface.height);
    let (to_w, to_h) = (size.0.max(1) as usize, size.1.max(1) as usize);
    if surface.pixels.is_null() || from_w == 0 || from_h == 0 || surface.stride < from_w {
        return None;
    }
    let mut buffer = preview_buffer(size)?;
    // The top left of the window, where an app is known by, in the
    // card's shape (x1024 per card pixel).
    let step = (from_w * 1024 / to_w).min(from_h * 1024 / to_h).max(1);
    let taps = (step / 1024).clamp(1, 3);
    for (row, line) in buffer.chunks_mut(to_w).enumerate() {
        for (column, out) in line.iter_mut().enumerate() {
            let mut sum = [0u32; 3];
            for tap in 0..taps * taps {
                let (across, down) = (tap % taps, tap / taps);
                let x = (step * column + step * (across * 2 + 1) / (taps * 2)) / 1024;
                let y = (step * row + step * (down * 2 + 1) / (taps * 2)) / 1024;
                let at = y.min(from_h - 1) * surface.stride + x.min(from_w - 1);
                // SAFETY: inside the surface, which `linux_surface` checked
                // against the guest's memory; the guest may write it meanwhile.
                let pixel = unsafe { surface.pixels.add(at).read_volatile() };
                for (sum, shift) in sum.iter_mut().zip([16, 8, 0]) {
                    *sum += pixel >> shift & 0xff;
                }
            }
            let [red, green, blue] = sum.map(|sum| sum / (taps * taps) as u32);
            *out = red << 16 | green << 8 | blue;
        }
    }
    Some(buffer)
}

/// The top left of an AerOS app's window, drawn at the card's size.
fn app_picture(
    state: &DesktopState,
    app: DesktopApp,
    fonts: (RasterFont, RasterFont),
    size: (i32, i32),
    now: u64,
) -> Option<Vec<u32>> {
    let base = window_base_rect(app);
    let fill = (size.0 * 1_000 / base.width.max(1)).max(size.1 * 1_000 / base.height.max(1));
    let scale = Scale::from_milli(fill.clamp(500, 4_000) as u16)?;
    let small = Layout {
        scale,
        offset: Point::new(-scale.logical(base.x), -scale.logical(base.y)),
    };
    let mut buffer = preview_buffer(size)?;
    let info = FrameBufferInfo {
        address: buffer.as_mut_ptr(),
        size: buffer.len() * core::mem::size_of::<u32>(),
        width: size.0 as usize,
        height: size.1 as usize,
        stride: size.0 as usize,
        format: crate::framebuffer::PixelFormat::Bgr,
    };
    // SAFETY: `buffer` is `size` pixels, and outlives the frame.
    let mut frame = unsafe { FrameBuffer::new(info) };
    let mut shown = state.clone();
    shown.app = app;
    shown.window_open_at_ns = 0;
    shown.app_closing = DesktopApp::None;
    let _ = draw_window(
        &mut Painter::new(&mut frame),
        small,
        fonts.0,
        fonts.1,
        &shown,
        now,
        false,
    );
    Some(buffer)
}

/// Draws the pictures that are missing or out of date, a few per frame.
fn refresh_previews(
    state: &DesktopState,
    list: &[SwitchItem],
    fonts: (RasterFont, RasterFont),
    layout: Layout,
) {
    let started = crate::time::monotonic_nanoseconds();
    let panel = switcher_panel(list.len());
    for (index, &item) in list.iter().enumerate() {
        let now = crate::time::monotonic_nanoseconds();
        if index > 0 && now.saturating_sub(started) > PREVIEW_BUDGET_NS {
            return;
        }
        let card = switcher_card(panel, index, list.len());
        let bounds = layout.rect(card);
        let size = (bounds.width, bounds.height);
        let surface = match item {
            SwitchItem::Linux(id) => crate::svm::linux_surface(id),
            SwitchItem::App(DesktopApp::Linux) => {
                crate::svm::linux_framebuffer().map(|(pixels, width, height, stride)| {
                    crate::svm::GuestSurface {
                        pixels,
                        width,
                        height,
                        stride,
                        frame: 0,
                    }
                })
            }
            SwitchItem::App(_) => None,
        };
        let version = match (item, surface) {
            (SwitchItem::Linux(_), Some(surface)) => u64::from(surface.frame),
            _ => state.switcher_at_ns,
        };
        let known = PREVIEWS
            .lock()
            .iter()
            .find(|known| known.item == item && known.size == size)
            .map(|known| (known.version, known.at_ns));
        if known.is_some_and(|(shown, at)| {
            shown == version || now.saturating_sub(at) < PREVIEW_EVERY_NS
        }) {
            continue;
        }
        let picture = match (item, surface) {
            (_, Some(surface)) => shrink(surface, size),
            (SwitchItem::App(app), None) if app != DesktopApp::Linux => {
                app_picture(state, app, fonts, size, now)
            }
            _ => None,
        };
        let Some(mut pixels) = picture else {
            continue;
        };
        crate::aerui::round_picture(&mut pixels, size.0, size.1, layout.radii(card_radii(card)));
        let mut kept = PREVIEWS.lock();
        kept.retain(|known| known.item != item && list.contains(&known.item));
        if kept.try_reserve(1).is_ok() {
            kept.push(Preview {
                item,
                size,
                version,
                at_ns: now,
                pixels,
            });
        }
    }
}

fn card_radii(card: Rect) -> CornerRadii {
    CornerRadii::all(card.width * 45 / 157)
}

/// A Linux window's title (up to its NUL), or a plain name.
fn linux_title(id: u32) -> crate::shell::Text<64> {
    let mut title = crate::shell::Text::new();
    if let Some(windows) = crate::svm::linux_windows()
        && let Some(window) = windows.windows[..windows.count].iter().find(|w| w.id == id)
    {
        let end = window
            .title
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(window.title.len());
        if let Ok(text) = core::str::from_utf8(&window.title[..end]) {
            let _ = title.push_str_checked(text.trim());
        }
    }
    if title.as_str().is_empty() {
        let _ = title.push_str_checked("Linux app");
    }
    title
}

fn app_title(app: DesktopApp) -> &'static str {
    match app {
        DesktopApp::Terminal => "AerOS Terminal",
        DesktopApp::Files => "Files",
        DesktopApp::Browser => "Browser",
        DesktopApp::Notes => "Notes",
        DesktopApp::Settings => "Settings",
        DesktopApp::Store => "Store",
        DesktopApp::Trash => "Trash",
        DesktopApp::Linux => "Linux",
        DesktopApp::Photos => "Photos",
        DesktopApp::Web => "Browser",
        DesktopApp::None => "",
    }
}

/// The dock icon art an app uses, when it has one.
fn app_icon(app: DesktopApp) -> Option<usize> {
    match app {
        DesktopApp::Terminal => Some(1),
        DesktopApp::Files => Some(3),
        DesktopApp::Browser | DesktopApp::Web => Some(4),
        DesktopApp::Notes => Some(5),
        DesktopApp::Trash => Some(6),
        DesktopApp::Store => Some(8),
        DesktopApp::Linux => Some(9),
        _ => None,
    }
}

impl DesktopState {
    /// Closes one AerOS app: its window and its place in Alt+Tab.
    pub(super) fn close_one_app(&mut self, app: DesktopApp) {
        self.open_apps &= !app_bit(app);
        if self.app == app {
            self.set_app(DesktopApp::None);
        }
    }

    pub(super) fn app_is_open(&self, app: DesktopApp) -> bool {
        app != DesktopApp::None && self.open_apps & app_bit(app) != 0
    }

    /// The apps that were opened and not closed, in a fixed order.
    pub(super) fn open_app_list(&self) -> ([DesktopApp; MAX_APPS], usize) {
        let mut list = [DesktopApp::None; MAX_APPS];
        let mut count = 0;
        for app in ALL_APPS {
            if self.open_apps & app_bit(app) != 0 {
                list[count] = app;
                count += 1;
            }
        }
        (list, count)
    }

    /// The open AerOS apps, then the Linux apps' windows.
    pub(super) fn switch_list(&self) -> ([SwitchItem; MAX_ITEMS], usize) {
        let mut list = [SwitchItem::App(DesktopApp::None); MAX_ITEMS];
        let (apps, mut count) = self.open_app_list();
        for (slot, app) in list.iter_mut().zip(&apps[..count]) {
            *slot = SwitchItem::App(*app);
        }
        if self.seamless.enabled
            && let Some(windows) = crate::svm::linux_windows()
        {
            for window in &windows.windows[..windows.count] {
                if count < MAX_ITEMS && self.seamless.slot(window.id).is_some() {
                    list[count] = SwitchItem::Linux(window.id);
                    count += 1;
                }
            }
        }
        (list, count)
    }

    fn current_item(&self) -> SwitchItem {
        if self.seamless.enabled && self.seamless.focus != 0 {
            SwitchItem::Linux(self.seamless.focus)
        } else {
            SwitchItem::App(self.app)
        }
    }

    /// Alt+F4: closes the Linux window that has the keyboard (as its own
    /// close button would), or else the AerOS window in front.
    pub(super) fn close_front(&mut self) -> bool {
        if self.seamless.enabled && self.seamless.focus != 0 {
            crate::svm::linux_command(1, [self.seamless.focus, 0, 0, 0], b"");
            return true;
        }
        if self.app != DesktopApp::None {
            self.app_close();
            return true;
        }
        false
    }

    /// Closes an open app or a Linux app's window, wherever it is.
    pub(super) fn close_item(&mut self, item: SwitchItem) {
        match item {
            SwitchItem::Linux(id) => crate::svm::linux_command(1, [id, 0, 0, 0], b""),
            SwitchItem::App(app) if app == self.app => self.app_close(),
            SwitchItem::App(app) => {
                self.open_apps &= !app_bit(app);
                for slot in &mut self.behind {
                    if *slot == app {
                        *slot = DesktopApp::None;
                    }
                }
                self.behind.sort_by_key(|other| *other == DesktopApp::None);
            }
        }
    }

    /// Hands `show` the name people know the item by.
    pub(super) fn with_item_name(&self, item: SwitchItem, show: impl FnOnce(&str)) {
        match item {
            SwitchItem::App(app) => show(match app {
                DesktopApp::Browser => "Browser",
                DesktopApp::Settings => "Settings",
                DesktopApp::Files => "Files",
                DesktopApp::Notes => "Notes",
                DesktopApp::Trash => "Trash",
                DesktopApp::Terminal => "AerOS Terminal",
                DesktopApp::Store => "Store",
                DesktopApp::Photos => "Photos",
                DesktopApp::Web => "Browser",
                DesktopApp::Linux => "Linux desktop",
                DesktopApp::None => "",
            }),
            SwitchItem::Linux(id) => {
                let windows = crate::svm::linux_windows();
                let title = windows.as_ref().and_then(|windows| {
                    windows
                        .windows
                        .iter()
                        .take(windows.count)
                        .find(|window| window.id == id)
                });
                // Guest text (rule 7): shown as it is, never interpreted.
                let bytes = title.map_or(&b""[..], |window| &window.title[..]);
                let length = bytes
                    .iter()
                    .position(|&byte| byte == 0)
                    .unwrap_or(bytes.len());
                let name = core::str::from_utf8(&bytes[..length]).unwrap_or("");
                show(if name.is_empty() { "Linux app" } else { name });
            }
        }
    }

    pub(super) fn app_close(&mut self) {
        if self.app == DesktopApp::Photos {
            self.photos_close();
        }
        self.open_apps &= !app_bit(self.app);
        self.set_app(DesktopApp::None);
        self.promote_behind();
    }

    /// Alt+Tab: opens the switcher on the next app, or moves along it.
    pub(super) fn switcher_step(&mut self, back: bool) -> bool {
        let (list, count) = self.switch_list();
        if count == 0 {
            return false;
        }
        let now = crate::time::monotonic_nanoseconds();
        if !self.switcher_open {
            let front = self.current_item();
            let current = list[..count].iter().position(|item| *item == front);
            self.switcher_index = match (current, back) {
                (Some(index), false) => (index + 1) % count,
                (Some(index), true) => (index + count - 1) % count,
                (None, _) => 0,
            };
            self.switcher_open = true;
            self.switcher_at_ns = now;
            self.motion_until_ns = self.motion_until_ns.max(now + 360_000_000);
            return true;
        }
        self.switcher_index = if back {
            (self.switcher_index + count - 1) % count
        } else {
            (self.switcher_index + 1) % count
        };
        true
    }

    /// Releasing Alt (or Enter) switches to the highlighted app.
    pub(super) fn switcher_commit(&mut self) -> bool {
        if !self.switcher_open {
            return false;
        }
        self.switcher_open = false;
        let (list, count) = self.switch_list();
        if count == 0 {
            return true;
        }
        match list[self.switcher_index.min(count - 1)] {
            SwitchItem::App(target) => {
                if target != self.app {
                    self.set_overlay(Overlay::None);
                    self.set_app(target);
                }
            }
            SwitchItem::Linux(id) => {
                self.show_linux_window(id);
            }
        }
        true
    }

    pub(super) fn switcher_cancel(&mut self) -> bool {
        let was_open = self.switcher_open;
        self.switcher_open = false;
        was_open
    }

    pub(super) fn switcher_click(&mut self, point: Point) -> Option<DesktopAction> {
        if !self.switcher_open {
            return None;
        }
        let (_, count) = self.switch_list();
        let panel = switcher_panel(count);
        for index in 0..count {
            if switcher_card(panel, index, count).contains(point) {
                self.switcher_index = index;
                self.switcher_commit();
                return Some(DesktopAction::Redraw);
            }
        }
        self.switcher_cancel();
        Some(DesktopAction::Redraw)
    }
}

/// How much the cards shrink (in thousandths) so `count` of them fit.
fn card_scale(count: usize) -> i32 {
    let count = count.max(1) as i32;
    let natural = count * CARD_WIDTH + (count - 1) * GAP;
    ((DESIGN_WIDTH - 40 - PADDING * 2) * 1000 / natural).min(1000)
}

fn switcher_panel(count: usize) -> Rect {
    let scale = card_scale(count);
    let count = count.max(1) as i32;
    let width = PADDING * 2 + (count * CARD_WIDTH + (count - 1) * GAP) * scale / 1000;
    let height = TOP + BOTTOM + CARD_HEIGHT * scale / 1000;
    Rect::new((DESIGN_WIDTH - width) / 2, PANEL_Y, width, height)
}

fn switcher_card(panel: Rect, index: usize, count: usize) -> Rect {
    let scale = card_scale(count);
    Rect::new(
        panel.x + PADDING + index as i32 * (CARD_WIDTH + GAP) * scale / 1000,
        panel.y + TOP,
        CARD_WIDTH * scale / 1000,
        CARD_HEIGHT * scale / 1000,
    )
}

pub(super) fn draw_switcher(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    mono_font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.switcher_open {
        // Pictures of what was open are not kept around.
        PREVIEWS.lock().clear();
        return;
    }
    let (list, count) = state.switch_list();
    if count == 0 {
        return;
    }
    refresh_previews(state, &list[..count], (font, mono_font), layout);
    let pop = ease_out_back_milli(progress_of(now, state.switcher_at_ns, 300_000_000)).max(0);
    let full = switcher_panel(count);
    let width = (full.width * (700 + pop * 3 / 10) / 1000).clamp(40, full.width + 12);
    let height = (full.height * (700 + pop * 3 / 10) / 1000).clamp(30, full.height + 8);
    let panel = Rect::new(
        full.x + (full.width - width) / 2,
        full.y + (full.height - height) / 2,
        width,
        height,
    );
    // Black at 52% through the design's glass.
    let mut style = aero::card_style();
    style.blur_radius = 14;
    style.tint = Rgba::new(0, 0, 0, 133);
    style.border = Rgba::new(255, 255, 255, 40);
    painter.frosted_with(
        layout.rect(panel),
        layout.radii(CornerRadii::all(PANEL_RADIUS.min(panel.height / 2))),
        layout.frost(style),
        0x5e17,
        if pop < 1_000 { 2 } else { 1 },
        SWITCHER_GLASS,
    );
    if pop < 800 {
        return;
    }
    let now = crate::time::monotonic_nanoseconds();
    for (index, item) in list[..count].iter().enumerate() {
        let selected = index == state.switcher_index.min(count - 1);
        let linux_name = match item {
            SwitchItem::Linux(id) => Some(linux_title(*id)),
            SwitchItem::App(_) => None,
        };
        let (title, icon_kind) = match item {
            SwitchItem::App(app) => (app_title(*app), app_icon(*app)),
            SwitchItem::Linux(_) => (
                linux_name
                    .as_ref()
                    .map_or("Linux app", |name| name.as_str()),
                app_icon(DesktopApp::Linux),
            ),
        };
        // The chosen card swells a little; the others settle back.
        let swell = motion::tween(
            motion::tween_key(14, index as u32),
            if selected { 1_000 } else { 0 },
            motion::SNAPPY,
            now,
        );
        let card = switcher_card(full, index, count);
        let name = fitted_text(
            font,
            title,
            layout.scale.logical(17),
            layout.scale.logical(card.width + GAP / 2),
        );
        centered_text(
            painter,
            layout,
            font,
            Rect::new(card.x - GAP / 4, card.y - 32, card.width + GAP / 2, 22),
            name.as_str(),
            17,
            Color::rgb(255, 255, 255),
        );
        if swell > 0 {
            // The chosen preview gets a white ring.
            let ring = 1 + swell * 3 / 1_000;
            painter.stroke_rounded_rect(
                layout.rect(card.expand(ring)),
                layout.radii(CornerRadii::all(card.width * 45 / 157 + ring)),
                layout.scale.logical(2).max(1) as u8,
                Rgba::new(255, 255, 255, (swell.clamp(0, 1_000) * 230 / 1_000) as u8),
            );
        }
        let bounds = layout.rect(card);
        if let Some(preview) = PREVIEWS
            .lock()
            .iter()
            .find(|known| known.item == *item && known.size == (bounds.width, bounds.height))
        {
            painter.draw_picture(bounds, &preview.pixels);
            continue;
        }
        // No picture (yet): the app's icon on a plain card.
        painter.fill_rounded_rect(
            bounds,
            layout.radii(card_radii(card)),
            Rgba::opaque(0xd9, 0xd9, 0xd9),
        );
        let side = (card.width * 31 / 100).max(24);
        let icon = Rect::new(
            card.x + (card.width - side) / 2,
            card.y + (card.height - side) / 2,
            side,
            side,
        );
        match icon_kind {
            Some(kind) => draw_icon(painter, layout, kind, icon),
            None => centered_text(
                painter,
                layout,
                font,
                icon,
                title.get(..1).unwrap_or("?"),
                30,
                Color::rgb(0, 0, 0),
            ),
        }
    }
}
