use super::*;

// ---------------------------------------------------------------- icons

pub(super) fn isqrt(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    let mut low = 0i64;
    let mut high = 1i64 << 31;
    while low < high {
        let mid = (low + high + 1) / 2;
        if mid * mid <= value {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

pub(super) fn segment_d2(u: i32, v: i32, a: (i32, i32), b: (i32, i32)) -> i64 {
    let (dx, dy) = ((b.0 - a.0) as i64, (b.1 - a.1) as i64);
    let (px, py) = ((u - a.0) as i64, (v - a.1) as i64);
    let length = dx * dx + dy * dy;
    let t = if length == 0 {
        0
    } else {
        ((px * dx + py * dy) * 1024 / length).clamp(0, 1024)
    };
    let (ex, ey) = (px - dx * t / 1024, py - dy * t / 1024);
    ex * ex + ey * ey
}

/// Paints a shape given as a point test in -1000..=1000 icon space, with
/// 4x4 samples a pixel, into a square `half` logical pixels each way.
pub(super) fn paint_shape(
    painter: &mut Painter<'_>,
    layout: Layout,
    center: Point,
    half: i32,
    ink: Rgba,
    inside: &dyn Fn(i32, i32) -> bool,
) {
    let middle = layout.point(center);
    let extent = layout.scale.logical(half).max(4);
    let samples = |offset: i32| [1, 3, 5, 7].map(|part| (offset * 8 + part) * 1000 / (8 * extent));
    for y in middle.y - extent..middle.y + extent {
        let down = samples(y - middle.y);
        for x in middle.x - extent..middle.x + extent {
            let across = samples(x - middle.x);
            let corners = [
                inside(across[0], down[0]),
                inside(across[3], down[0]),
                inside(across[0], down[3]),
                inside(across[3], down[3]),
            ];
            // Only where an edge passes are the samples between them needed.
            let hits = if corners == [corners[0]; 4] {
                u32::from(corners[0]) * 16
            } else {
                down.iter()
                    .flat_map(|&v| across.iter().map(move |&u| (u, v)))
                    .filter(|&(u, v)| inside(u, v))
                    .count() as u32
            };
            if hits > 0 {
                painter.blend_pixel(x, y, ink.color(), (ink.alpha as u32 * hits / 16) as u8);
            }
        }
    }
}

fn arc_hit(dx: i32, dy: i32, radius: i32, thickness: i32) -> bool {
    let square = |value: i32| i64::from(value) * i64::from(value);
    let distance = square(dx) + square(dy);
    // The same as rounding the distance down, without a root for each sample.
    distance >= square((radius - thickness / 2).max(0))
        && distance < square(radius + thickness / 2 + 1)
}

pub(super) fn icon_cross(
    painter: &mut Painter<'_>,
    layout: Layout,
    center: Point,
    half: i32,
    ink: Rgba,
) {
    paint_shape(painter, layout, center, half, ink, &|u, v| {
        segment_d2(u, v, (-720, -720), (720, 720)) <= 170 * 170
            || segment_d2(u, v, (-720, 720), (720, -720)) <= 170 * 170
    });
}

pub(super) fn icon_sun(
    painter: &mut Painter<'_>,
    layout: Layout,
    center: Point,
    half: i32,
    ink: Rgba,
) {
    paint_shape(painter, layout, center, half, ink, &|u, v| {
        if u * u + v * v <= 330 * 330 {
            return true;
        }
        // Eight rays, all the same in this eighth of the circle.
        let (long, short) = (u.abs().max(v.abs()), u.abs().min(v.abs()));
        segment_d2(long, short, (560, 0), (900, 0)) <= 70 * 70
            || segment_d2(long, short, (396, 396), (636, 636)) <= 70 * 70
    });
}

pub(super) fn icon_speaker(
    painter: &mut Painter<'_>,
    layout: Layout,
    center: Point,
    half: i32,
    ink: Rgba,
    level: i32,
    muted: bool,
) {
    paint_shape(painter, layout, center, half, ink, &|u, v| {
        if (-820..=-420).contains(&u) && v.abs() <= 260 {
            return true;
        }
        if (-420..=120).contains(&u) && v.abs() <= 260 + (u + 420) * 420 / 540 {
            return true;
        }
        if muted {
            return segment_d2(u, v, (240, -300), (900, 300)) <= 70 * 70
                || segment_d2(u, v, (240, 300), (900, -300)) <= 70 * 70;
        }
        let (dx, dy) = (u - 160, v);
        dx > 60
            && dy.abs() <= dx
            && ((level > 0 && arc_hit(dx, dy, 300, 110))
                || (level > 40 && arc_hit(dx, dy, 540, 110))
                || (level > 75 && arc_hit(dx, dy, 780, 110)))
    });
}

// ------------------------------------------------------- control center

/// The control center as designed, at the top right: a Wi-Fi pill, a column of
/// round buttons (Bluetooth, power, battery saver), two upright sliders (volume,
/// brightness) and an airplane-mode pill. Focus numbers: 0 Wi-Fi, 1 Bluetooth,
/// 2 power, 3 battery saver, 4 airplane mode, 5 volume, 6 brightness.
pub(super) const QUICK_PANEL: Rect = Rect::new(584, 38, 164, 216);
const QUICK_WIFI: Rect = Rect::new(588, 41, 145, 48);
const QUICK_AIRPLANE: Rect = Rect::new(644, 202, 92, 46);
const QUICK_SLIDERS: [Rect; 2] = [Rect::new(647, 100, 43, 97), Rect::new(693, 100, 43, 98)];
const QUICK_COUNT: usize = 7;

fn quick_circle(index: usize) -> Rect {
    Rect::new(593, 100 + (index as i32 - 1) * 51, 46, 46)
}

/// The networks list that drops over the buttons when the Wi-Fi pill is
/// clicked, as designed.
const WIFI_MENU: Rect = Rect::new(588, 100, 147, 141);
const WIFI_MENU_ROWS: usize = 6;
static WIFI_MENU_OPEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn wifi_menu_row(row: usize) -> Rect {
    Rect::new(
        WIFI_MENU.x + 10,
        WIFI_MENU.y + 10 + row as i32 * 20,
        WIFI_MENU.width - 20,
        19,
    )
}

/// The strongest networks heard, strongest first.
fn wifi_menu_networks(out: &mut [crate::mt7921::Network; 24]) -> usize {
    let count = crate::mt7921::networks(out);
    out[..count].sort_unstable_by_key(|device| core::cmp::Reverse(device.rssi));
    count.min(WIFI_MENU_ROWS)
}

fn draw_wifi_menu(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let open = WIFI_MENU_OPEN.load(Ordering::Relaxed) && state.overlay == Overlay::Quick;
    let shown = motion::tween(
        motion::tween_key(24, 0),
        if open { 1_000 } else { 0 },
        motion::POP,
        now,
    );
    if shown < 30 {
        return;
    }
    let layout = grow_from(
        layout,
        Point::new(WIFI_MENU.x + WIFI_MENU.width / 2, WIFI_MENU.y),
        shown.clamp(0, 1_000),
    );
    let mut style = FrostStyle::CLEAR;
    style.blur_radius = 14;
    style.tint = Rgba::new(120, 120, 128, 120);
    style.border = Rgba::new(255, 255, 255, 60);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 40);
    style.noise_alpha = 3;
    let _ = frost(
        painter,
        layout,
        WIFI_MENU,
        CornerRadii::all(22),
        style,
        0x9c71_0001,
    );
    let mut networks = [crate::mt7921::Network::EMPTY; 24];
    let count = wifi_menu_networks(&mut networks);
    let white = Color::rgb(255, 255, 255);
    if count == 0 {
        text(
            painter,
            layout,
            font,
            Point::new(WIFI_MENU.x + 18, WIFI_MENU.y + 16),
            "Looking for networks...",
            9,
            white,
        );
        return;
    }
    let status = crate::mt7921::status();
    for (row, network) in networks[..count].iter().enumerate() {
        let bounds = wifi_menu_row(row);
        let joined = status.link == crate::mt7921::Link::Connected
            && status.ssid_len == network.ssid_len
            && status.ssid == network.ssid;
        if joined {
            painter.fill_rounded_rect(
                layout.rect(bounds),
                layout.radii(CornerRadii::all(bounds.height / 2)),
                Rgba::new(0, 145, 255, 220),
            );
        }
        let bars = match network.rssi {
            -60..=0 => 3,
            -72..=-61 => 2,
            _ => 1,
        };
        for bar in 0..3 {
            let height = 3 + bar * 2;
            painter.fill_rounded_rect(
                layout.rect(Rect::new(
                    bounds.x + 8 + bar * 3,
                    bounds.y + 14 - height,
                    2,
                    height,
                )),
                layout.radii(CornerRadii::all(1)),
                Rgba::new(255, 255, 255, if bar < bars { 255 } else { 90 }),
            );
        }
        let name = network.name();
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + 22, bounds.y + 5),
            name.get(..name.len().min(20)).unwrap_or(name),
            9,
            white,
        );
    }
}

/// The menu that pops out to the left while the pointer rests on the power
/// button, as designed: Shutdown, Restart, Respring (the interface only),
/// Sleep.
pub(super) const POWER_MENU: Rect = Rect::new(424, 149, 144, 102);
pub(super) const POWER_ITEMS: [&str; 4] = ["Shutdown", "Restart", "Respring", "Sleep"];
/// Kept open by a click on the power button or the power key, not just hover.
static POWER_PINNED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static POWER_FOCUS: core::sync::atomic::AtomicUsize =
    core::sync::atomic::AtomicUsize::new(usize::MAX);

pub(super) fn pin_power_menu(pinned: bool, focus: Option<usize>) {
    POWER_PINNED.store(pinned, Ordering::Relaxed);
    POWER_FOCUS.store(focus.unwrap_or(usize::MAX), Ordering::Relaxed);
}

fn power_pinned() -> bool {
    POWER_PINNED.load(Ordering::Relaxed)
}

pub(super) fn power_menu_row(row: usize) -> Rect {
    Rect::new(
        POWER_MENU.x + 14,
        POWER_MENU.y + 13 + row as i32 * 19,
        92,
        17,
    )
}

/// Where the pointer keeps the menu open: the menu and the gap to the button.
pub(super) fn power_menu_zone() -> Rect {
    let button = quick_circle(2);
    Rect::new(
        POWER_MENU.x,
        POWER_MENU.y,
        button.x - POWER_MENU.x,
        POWER_MENU.height,
    )
}

fn draw_power_menu(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, now: u64) {
    let open = power_menu_open();
    let shown = motion::tween(
        motion::tween_key(23, 0),
        if open { 1_000 } else { 0 },
        motion::POP,
        now,
    );
    if shown < 30 {
        return;
    }
    let button = quick_circle(2);
    let layout = grow_from(
        layout,
        Point::new(button.x, button.y + button.height / 2),
        shown.clamp(0, 1_000),
    );
    let mut style = FrostStyle::CLEAR;
    style.blur_radius = 14;
    style.tint = Rgba::new(12, 13, 17, 200);
    style.border = Rgba::new(255, 255, 255, 40);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 30);
    style.noise_alpha = 3;
    let _ = frost(
        painter,
        layout,
        POWER_MENU,
        CornerRadii::all(16),
        style,
        0x9c70_0001,
    );
    for (row, label) in POWER_ITEMS.iter().enumerate() {
        let bounds = power_menu_row(row);
        let focused = POWER_FOCUS.load(Ordering::Relaxed) == row && power_pinned();
        let lit = if focused {
            1_000
        } else {
            hover_amount(6, 20 + row)
        };
        if lit > 0 {
            painter.fill_rounded_rect(
                layout.rect(pressed_rect(bounds, 6, 20 + row)),
                layout.radii(CornerRadii::all(bounds.height / 2)),
                Rgba::new(69, 155, 248, (lit * 255 / 1_000) as u8),
            );
        }
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + 12, bounds.y + 3),
            label,
            11,
            Color::rgb(255, 255, 255),
        );
    }
}

/// True while the pointer is on the power button or inside its menu, or
/// while a click or the power key keeps it open.
pub(super) fn power_menu_open() -> bool {
    let current = HOVER_ID.load(Ordering::Relaxed);
    power_pinned()
        || (!WIFI_MENU_OPEN.load(Ordering::Relaxed)
            && current >> 16 == 6
            && ((current & 0xffff) == 2 || (current & 0xffff) >= 19))
}

pub(super) fn quick_bounds(index: usize) -> Rect {
    match index {
        0 => QUICK_WIFI,
        1..=3 => quick_circle(index),
        4 => QUICK_AIRPLANE,
        _ => QUICK_SLIDERS[index - 5],
    }
}

fn shown_toggle(state: &DesktopState, index: usize, on: bool, now: u64) -> i32 {
    let t = ease_out_milli(progress_of(now, state.quick_toggle_ns[index], 300_000_000)) as i32;
    if on { t } else { 1000 - t }
}

/// One of the designed quick-settings icons (`desktop_icon(index)`) in a
/// square of `side` around `center`, faded while its toggle is off.
fn quick_art(
    painter: &mut Painter<'_>,
    layout: Layout,
    index: usize,
    center: Point,
    side: i32,
    on: i32,
) {
    painter.draw_rgba_scaled_kept(
        layout.rect(Rect::new(
            center.x - side / 2,
            center.y - side / 2,
            side,
            side,
        )),
        desktop_icon(index),
        DESKTOP_ICON_SIZE,
        DESKTOP_ICON_SIZE,
        (120 + on.clamp(0, 1000) * 135 / 1000) as u8,
    );
}

pub(super) fn draw_quick(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) -> bool {
    let dark = Color::rgb(14, 24, 30);
    // Dark glass: the wallpaper frosted under a 20% black fill.
    let glass = |painter: &mut Painter<'_>, bounds: Rect, _alpha: u8| {
        let mut style = FrostStyle::CLEAR;
        style.blur_radius = 14;
        style.tint = Rgba::new(0, 0, 0, 51);
        style.border = Rgba::new(255, 255, 255, 46);
        style.border_width = 1;
        style.inner_highlight = Rgba::new(255, 255, 255, 30);
        style.noise_alpha = 3;
        let radii = CornerRadii::all(bounds.height.min(bounds.width) / 2);
        if let Some(index) = (0..7).find(|&index| quick_bounds(index) == bounds) {
            light_glass_for(6, index);
        }
        let _ = frost(
            painter,
            layout,
            bounds,
            radii,
            style,
            0x9c00_0000 ^ bounds.x as u32,
        );
        crate::aerui::set_glass_pointer(None);
    };
    let ring = |painter: &mut Painter<'_>, bounds: Rect, index: usize| {
        if state.focus_visible && state.quick_focus == index {
            painter.stroke_rounded_rect(
                layout.rect(bounds.expand(3)),
                layout.radii(CornerRadii::all(bounds.height.min(bounds.width) / 2 + 3)),
                2,
                Rgba::new(
                    255,
                    255,
                    255,
                    (190 + wave_milli(now / 4_000_000) * 60 / 1000) as u8,
                ),
            );
        }
    };
    let pop_of = |index: usize| {
        let age = now.saturating_sub(state.quick_toggle_ns[index]);
        if age < 320_000_000 {
            wave_milli(age / 640_000 + 250).max(0) * 6 / 1000
        } else {
            0
        }
    };

    // Wi-Fi: a glass capsule with a round button and the connection's state.
    let wifi_on = state.wifi && !state.airplane;
    let t = shown_toggle(state, 0, wifi_on, now);
    let pop = pop_of(0);
    let bounds = QUICK_WIFI;
    glass(painter, bounds, 120);
    let button = Rect::new(
        bounds.x + 8 - pop / 2,
        bounds.y + 6 - pop / 2,
        bounds.height - 12 + pop,
        bounds.height - 12 + pop,
    );
    painter.fill_rounded_rect(
        layout.rect(button),
        layout.radii(CornerRadii::all(button.height / 2)),
        {
            let fill = mix_color(Color::rgb(170, 186, 194), Color::rgb(250, 252, 253), t);
            Rgba::new(fill.red, fill.green, fill.blue, 255)
        },
    );
    quick_art(
        painter,
        layout,
        9,
        Point::new(button.x + button.width / 2, button.y + button.height / 2),
        28,
        t,
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 56, bounds.y + 11),
        "Wi-Fi",
        13,
        Color::rgb(236, 246, 249),
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 56, bounds.y + 28),
        if !wifi_on {
            "Off"
        } else if crate::mt7921::connected() {
            "Connected"
        } else if crate::mt7921::present() {
            "Not connected"
        } else if crate::net::is_ready() {
            "Connected"
        } else {
            "No network"
        },
        10,
        Color::rgb(200, 220, 226),
    );
    ring(painter, bounds, 0);

    // The round buttons.
    for index in 1..=3 {
        let on = match index {
            1 => state.bluetooth && !state.airplane,
            3 => state.battery_saver,
            _ => true,
        };
        let t = if index == 2 {
            1000
        } else {
            shown_toggle(state, index, on, now)
        };
        let pop = pop_of(index);
        let base = quick_circle(index);
        let bounds = Rect::new(
            base.x - pop / 2,
            base.y - pop / 2,
            base.width + pop,
            base.height + pop,
        );
        let fill = mix_color(Color::rgb(170, 186, 194), Color::rgb(250, 252, 253), t);
        painter.fill_rounded_rect(
            layout.rect(bounds),
            layout.radii(CornerRadii::all(bounds.height / 2)),
            Rgba::new(fill.red, fill.green, fill.blue, 255),
        );
        let middle = Point::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
        match index {
            1 => quick_art(painter, layout, 10, middle, 28, t),
            2 => quick_art(painter, layout, 11, middle, 32, t),
            _ => quick_art(painter, layout, 12, middle, 32, t),
        }
        ring(painter, bounds, index);
    }

    // The two upright sliders: volume, then brightness.
    let levels = [
        state.shown_volume(now) as i32,
        state.shown_brightness(now) as i32,
    ];
    for (slot, track) in QUICK_SLIDERS.into_iter().enumerate() {
        glass(painter, track, 100);
        let level = levels[slot].clamp(0, 100);
        let fill_h = (track.height * level / 100).max(track.width.min(8));
        let fill = Rect::new(track.x, track.bottom() - fill_h, track.width, fill_h);
        let radii = layout.radii(CornerRadii::all(track.width / 2));
        if painter.set_clip(layout.rect(fill)) {
            painter.fill_rounded_rect(layout.rect(track), radii, Rgba::new(236, 244, 247, 188));
        }
        painter.reset_clip();
        let middle = Point::new(track.x + track.width / 2, track.bottom() - 22);
        let ink = Rgba::new(120, 150, 160, 255);
        if slot == 0 {
            icon_speaker(painter, layout, middle, 13, ink, level, state.muted);
        } else {
            icon_sun(painter, layout, middle, 12, ink);
        }
        ring(painter, track, 5 + slot);
    }

    // Airplane mode.
    let t = shown_toggle(state, 4, state.airplane, now);
    let pop = pop_of(4);
    let base = QUICK_AIRPLANE;
    let bounds = Rect::new(
        base.x - pop,
        base.y - pop / 2,
        base.width + pop * 2,
        base.height + pop,
    );
    let fill = mix_color(Color::rgb(170, 186, 194), Color::rgb(250, 252, 253), t);
    let radii = layout.radii(CornerRadii::all(bounds.height / 2));
    painter.fill_rounded_rect(
        layout.rect(bounds),
        radii,
        Rgba::new(
            fill.red,
            fill.green,
            fill.blue,
            (150 + t * 105 / 1000) as u8,
        ),
    );
    painter.stroke_rounded_rect(layout.rect(bounds), radii, 1, Rgba::new(255, 255, 255, 110));
    quick_art(
        painter,
        layout,
        13,
        Point::new(bounds.x + 22, bounds.y + bounds.height / 2),
        28,
        t,
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 44, bounds.y + 11),
        "Airplane",
        11,
        dark,
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 44, bounds.y + 25),
        "mode",
        11,
        dark,
    );
    ring(painter, bounds, 4);
    // The solid buttons are lit from the pointer too (the glass ones light
    // up inside the glass).
    for index in 1..=4 {
        let item = quick_bounds(index);
        pointer_light(
            painter,
            layout,
            6,
            index,
            item,
            item.height.min(item.width) / 2,
        );
    }
    draw_power_menu(painter, layout, font, now);
    if state.overlay != Overlay::Quick {
        WIFI_MENU_OPEN.store(false, Ordering::Relaxed);
    }
    draw_wifi_menu(painter, layout, font, state, now);
    true
}

impl DesktopState {
    pub(super) fn shown_brightness(&self, now: u64) -> u8 {
        let t = ease_out_milli(progress_of(now, self.brightness_event_ns, 260_000_000));
        lerp_i32(
            self.brightness_prev as i32,
            self.brightness as i32,
            t as i32,
        )
        .clamp(0, 100) as u8
    }

    pub(super) fn brightness_step(&mut self, delta: i32) {
        let now = crate::time::monotonic_nanoseconds();
        self.set_brightness((self.brightness as i32 + delta).clamp(8, 100) as u8, now);
        if self.overlay != Overlay::Quick {
            self.brightness_hud_until_ns = now + VOLUME_HUD_NS;
            self.motion_until_ns = self.motion_until_ns.max(self.brightness_hud_until_ns);
        }
    }

    pub(super) fn set_brightness(&mut self, value: u8, now: u64) {
        self.brightness_prev = self.shown_brightness(now);
        self.brightness = value.clamp(8, 100);
        crate::framebuffer::set_brightness(self.brightness);
        self.brightness_event_ns = now;
        self.motion_until_ns = self.motion_until_ns.max(now + 300_000_000);
    }

    pub(super) fn set_volume_to(&mut self, value: u8) {
        let now = crate::time::monotonic_nanoseconds();
        self.volume_prev = self.shown_volume(now);
        self.muted = false;
        self.volume = value.min(100);
        self.apply_volume();
        self.volume_event_ns = now;
        self.motion_until_ns = self.motion_until_ns.max(now + 300_000_000);
    }

    /// Battery saver: every processor at its slowest performance state (where
    /// the OS sets the clock; under a hypervisor the host does), and back to
    /// the fastest allowed one when it is switched off.
    pub(super) fn set_battery_saver(&mut self, on: bool) {
        self.battery_saver = on;
        if !crate::acpi_ns::report().loaded {
            return;
        }
        let table = crate::acpi_ns::with(|aml| crate::cpufreq::find(aml).map(|(_, table)| table));
        if let Some(table) = table {
            let _ = crate::pstate::set(if on {
                table.count - 1
            } else {
                table.first_allowed
            });
        }
    }

    /// The buttons: 0 Wi-Fi, 1 Bluetooth, 2 power menu, 3 battery saver,
    /// 4 airplane mode (which switches the radios off and back).
    pub(super) fn quick_toggle(&mut self, index: usize) {
        let now = crate::time::monotonic_nanoseconds();
        match index {
            0 => {
                self.wifi = !self.wifi;
                if self.wifi {
                    self.airplane = false;
                }
            }
            1 => {
                self.bluetooth = !self.bluetooth;
                if self.bluetooth {
                    self.airplane = false;
                }
            }
            2 => {
                let pinned = !power_pinned();
                pin_power_menu(pinned, None);
                if pinned {
                    WIFI_MENU_OPEN.store(false, Ordering::Relaxed);
                }
            }
            3 => {
                self.set_battery_saver(!self.battery_saver);
                self.quick_toggle_ns[3] = now;
            }
            _ => {
                if self.airplane {
                    self.airplane = false;
                    (self.wifi, self.bluetooth) = self.airplane_stash;
                } else {
                    self.airplane_stash = (self.wifi, self.bluetooth);
                    self.airplane = true;
                    self.wifi = false;
                    self.bluetooth = false;
                }
                self.quick_toggle_ns[0] = now;
                self.quick_toggle_ns[1] = now;
            }
        }
        self.quick_toggle_ns[index.min(4)] = now;
        self.motion_until_ns = self.motion_until_ns.max(now + 420_000_000);
    }

    fn quick_slider_step(&mut self, slot: usize, delta: i32) {
        if slot == 0 {
            self.set_volume_to((self.volume as i32 + delta).clamp(0, 100) as u8);
        } else {
            self.brightness_step(delta);
        }
    }

    pub(super) fn quick_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.overlay != Overlay::Quick {
            return None;
        }
        if power_pinned() {
            let row = POWER_FOCUS.load(Ordering::Relaxed);
            let count = POWER_ITEMS.len();
            match key {
                DesktopKey::Down | DesktopKey::Tab => POWER_FOCUS.store(
                    if row >= count { 0 } else { (row + 1) % count },
                    Ordering::Relaxed,
                ),
                DesktopKey::Up => POWER_FOCUS.store(
                    if row >= count {
                        count - 1
                    } else {
                        (row + count - 1) % count
                    },
                    Ordering::Relaxed,
                ),
                DesktopKey::Activate if row < count => {
                    self.set_overlay(Overlay::None);
                    self.start_power_action(match row {
                        0 => shellui::PowerAction::Shutdown,
                        1 => shellui::PowerAction::Restart,
                        2 => shellui::PowerAction::Respring,
                        _ => shellui::PowerAction::Sleep,
                    });
                }
                DesktopKey::Escape | DesktopKey::Left => pin_power_menu(false, None),
                _ => return None,
            }
            return Some(DesktopAction::Redraw);
        }
        let focus = self.quick_focus;
        self.focus_visible = true;
        let slider = focus >= 5;
        match key {
            DesktopKey::Up | DesktopKey::Right if slider => self.quick_slider_step(focus - 5, 6),
            DesktopKey::Down | DesktopKey::Left if slider => self.quick_slider_step(focus - 5, -6),
            DesktopKey::Right => {
                self.quick_focus = if focus == 4 {
                    6
                } else if focus >= 1 {
                    5
                } else {
                    4
                };
            }
            DesktopKey::Left => {
                self.quick_focus = if focus == 4 { 0 } else { focus.min(3) };
            }
            DesktopKey::Down | DesktopKey::Tab => self.quick_focus = (focus + 1) % QUICK_COUNT,
            DesktopKey::Up => self.quick_focus = (focus + QUICK_COUNT - 1) % QUICK_COUNT,
            DesktopKey::Activate => {
                if focus < 5 {
                    self.quick_toggle(focus);
                }
            }
            _ => return None,
        }
        Some(DesktopAction::Redraw)
    }

    /// A click inside the control center (or its power menu).
    pub(super) fn quick_click(&mut self, point: Point) -> DesktopAction {
        let now = crate::time::monotonic_nanoseconds();
        if power_menu_open()
            && let Some(row) =
                (0..POWER_ITEMS.len()).find(|&row| power_menu_row(row).expand(2).contains(point))
        {
            self.set_overlay(Overlay::None);
            self.start_power_action(match row {
                0 => shellui::PowerAction::Shutdown,
                1 => shellui::PowerAction::Restart,
                2 => shellui::PowerAction::Respring,
                _ => shellui::PowerAction::Sleep,
            });
            return DesktopAction::Redraw;
        }
        if power_menu_zone().contains(point) {
            return DesktopAction::Idle;
        }
        if power_pinned() && !quick_bounds(2).contains(point) {
            pin_power_menu(false, None);
        }
        if WIFI_MENU_OPEN.load(Ordering::Relaxed) {
            if WIFI_MENU.contains(point) {
                let mut networks = [crate::mt7921::Network::EMPTY; 24];
                let count = wifi_menu_networks(&mut networks);
                if let Some(row) = (0..count).find(|&row| wifi_menu_row(row).contains(point)) {
                    WIFI_MENU_OPEN.store(false, Ordering::Relaxed);
                    self.wifi_pick(networks[row]);
                    if self.wifi_choice.is_some() && !self.wifi_pending {
                        // It needs a password: Settings asks for it.
                        self.set_overlay(Overlay::None);
                        self.set_app(DesktopApp::Settings);
                        self.settings_show_page(0);
                    }
                }
                return DesktopAction::Redraw;
            }
            WIFI_MENU_OPEN.store(false, Ordering::Relaxed);
            if !QUICK_WIFI.contains(point) {
                return DesktopAction::Redraw;
            }
        }
        let wifi_button = Rect::new(
            QUICK_WIFI.x + 8,
            QUICK_WIFI.y + 6,
            QUICK_WIFI.height - 12,
            QUICK_WIFI.height - 12,
        );
        if QUICK_WIFI.contains(point) && !wifi_button.expand(2).contains(point) {
            // The pill opens the list; its round button switches Wi-Fi.
            self.quick_focus = 0;
            WIFI_MENU_OPEN.store(true, Ordering::Relaxed);
            if crate::mt7921::present() {
                let _ = crate::mt7921::scan();
            }
            return DesktopAction::Redraw;
        }
        for index in 0..5 {
            if quick_bounds(index).contains(point) {
                self.quick_focus = index;
                self.quick_toggle(index);
                return DesktopAction::Redraw;
            }
        }
        for (slot, track) in QUICK_SLIDERS.into_iter().enumerate() {
            if track.expand(5).contains(point) {
                let value = ((track.bottom() - point.y) * 100 / track.height).clamp(0, 100);
                self.quick_focus = 5 + slot;
                if slot == 0 {
                    self.set_volume_to(value as u8);
                } else {
                    self.set_brightness(value.max(8) as u8, now);
                }
                return DesktopAction::Redraw;
            }
        }
        DesktopAction::Idle
    }
}

// ------------------------------------------------------------------ HUD

/// The designed speaker: a light body and two darker waves (fewer as the
/// level drops, a cross when muted).
fn hud_speaker(painter: &mut Painter<'_>, layout: Layout, center: Point, level: i32, muted: bool) {
    let body = |u: i32, v: i32| {
        let in_box = (-1000..=-200).contains(&u) && v.abs() <= 470;
        let corner = (u < -880 && v.abs() > 350) && {
            let (dx, dy) = (u + 880, v.abs() - 350);
            dx * dx + dy * dy > 120 * 120
        };
        let in_cone = (-220..=200).contains(&u) && v.abs() <= 470 + (u + 220) * 200 / 420;
        let cone_tip = u > 110 && v.abs() > 560 && {
            let (dx, dy) = (u - 110, v.abs() - 560);
            dx * dx + dy * dy > 90 * 90
        };
        (in_box && !corner) || (in_cone && !cone_tip)
    };
    paint_shape(
        painter,
        layout,
        center,
        19,
        Rgba::new(217, 217, 217, 255),
        &body,
    );
    let waves = |u: i32, v: i32| {
        if muted {
            return segment_d2(u, v, (380, -300), (900, 300)) <= 75 * 75
                || segment_d2(u, v, (380, 300), (900, -300)) <= 75 * 75;
        }
        let (dx, dy) = (u - 260, v);
        let near = dx > 0 && dy.abs() * 1000 <= dx * 1150;
        let round_end = |radius: i32| {
            let edge = radius * 655 / 1000;
            let tip = radius * 755 / 1000;
            segment_d2(dx, dy.abs(), (edge, tip), (edge, tip)) <= 72 * 72
        };
        (level > 0 && ((near && arc_hit(dx, dy, 330, 145)) || round_end(330)))
            || (level > 50 && ((near && arc_hit(dx, dy, 660, 150)) || round_end(660)))
    };
    paint_shape(
        painter,
        layout,
        center,
        19,
        Rgba::new(160, 160, 164, 255),
        &waves,
    );
}

/// The designed brightness mark: a sun drawn as a round core with eight
/// rounded petals.
fn hud_sun(painter: &mut Painter<'_>, layout: Layout, center: Point) {
    const PETALS: [(i32, i32); 8] = [
        (1000, 0),
        (707, 707),
        (0, 1000),
        (-707, 707),
        (-1000, 0),
        (-707, -707),
        (0, -1000),
        (707, -707),
    ];
    paint_shape(
        painter,
        layout,
        center,
        17,
        Rgba::new(217, 217, 217, 255),
        &|u, v| {
            if u * u + v * v <= 560 * 560 {
                return true;
            }
            PETALS.iter().any(|&(dx, dy)| {
                let (cx, cy) = (dx * 640 / 1000, dy * 640 / 1000);
                (u - cx) * (u - cx) + (v - cy) * (v - cy) <= 300 * 300
            })
        },
    );
}

/// The volume (right) or brightness (left) indicator from the design: a
/// dark glass pill, the level as a lighter glass fill rising from the
/// bottom with a flat top, and the mark near the bottom.
#[allow(clippy::too_many_arguments)]
fn hud_bar(
    painter: &mut Painter<'_>,
    layout: Layout,
    left: bool,
    level: i32,
    event_ns: u64,
    until_ns: u64,
    now: u64,
    muted: bool,
) {
    if event_ns == 0 || now >= until_ns + VOLUME_SLIDE_NS {
        return;
    }
    let entering = ease_out_back_milli(progress_of(now, event_ns, VOLUME_SLIDE_NS));
    let leaving = if now > until_ns {
        ease_in_out_milli(progress_of(now, until_ns, VOLUME_SLIDE_NS))
    } else {
        0
    };
    let slide = ((1000 - entering.min(1000)) + leaving).clamp(0, 1300);
    let width = 61;
    let x = if left {
        32 - 100 * slide / 1000
    } else {
        DESIGN_WIDTH - 32 - width + 100 * slide / 1000
    };
    let pill = Rect::new(x, 112, width, 154);
    let round = width / 2;
    let mut style = FrostStyle::CLEAR;
    style.blur_radius = 14;
    style.tint = Rgba::new(0, 0, 0, 51);
    style.border = Rgba::new(255, 255, 255, 40);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 34);
    style.noise_alpha = 3;
    let _ = frost(
        painter,
        layout,
        pill,
        CornerRadii::all(round),
        style,
        0x4d00_0000 ^ left as u32,
    );
    let fill_h = pill.height * level.clamp(0, 100) / 100;
    if fill_h > 0 {
        let top = pill.y + pill.height - fill_h;
        let level_rect = Rect::new(pill.x, top, pill.width, fill_h);
        let grey = Rgba::new(192, 192, 192, 51);
        if painter.set_clip(layout.rect(level_rect)) {
            painter.fill_rounded_rect(
                layout.rect(pill),
                layout.radii(CornerRadii::all(round)),
                grey,
            );
            if fill_h < pill.height - 2 {
                painter.fill_rounded_rect(
                    layout.rect(Rect::new(pill.x, top, pill.width, 1)),
                    layout.radii(CornerRadii::all(0)),
                    Rgba::new(255, 255, 255, 46),
                );
            }
        }
        painter.reset_clip();
    }
    let center = Point::new(pill.x + width / 2 + 1, pill.y + 112);
    if left {
        hud_sun(painter, layout, center);
    } else {
        hud_speaker(painter, layout, center, level, muted || level == 0);
    }
}

pub(super) fn draw_hud(painter: &mut Painter<'_>, layout: Layout, state: &DesktopState, now: u64) {
    hud_bar(
        painter,
        layout,
        true,
        state.shown_brightness(now) as i32,
        state.brightness_event_ns,
        state.brightness_hud_until_ns,
        now,
        false,
    );
    hud_bar(
        painter,
        layout,
        false,
        state.shown_volume(now) as i32,
        state.volume_event_ns,
        state.volume_hud_until_ns,
        now,
        state.muted,
    );
}

// -------------------------------------------------------- notifications

pub(super) const TOAST_NS: u64 = 5_200_000_000;
pub(super) const TOAST_SLIDE_NS: u64 = 520_000_000;
pub(super) const TOAST_RECT: Rect = Rect::new(263, 16, 226, 64);
pub(super) const STACK_FRONT_Y: i32 = 62;
pub(super) const STACK_PEEK: i32 = 22;
/// The Do not disturb switch under the open notification stack.
pub(super) const DND_PILL: Rect = Rect::new(TOAST_RECT.x + 38, STACK_FRONT_Y + 72, 150, 24);
const NOTIFY_STACK_NS: u64 = 400_000_000;

/// How much of `text` fits in `width` physical pixels: (byte length, cut).
fn fit_line(font: RasterFont, text: &str, height: i32, width: i32) -> (usize, bool) {
    if font.text_width(text, height) <= width {
        return (text.len(), false);
    }
    let mut end = 0;
    for (index, _) in text.char_indices() {
        if font.text_width(&text[..index], height) > width {
            break;
        }
        end = index;
    }
    (end, true)
}

fn card(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    item: &crate::notify::Notification,
    full: bool,
) {
    let radii = layout.radii(CornerRadii::all(26));
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            bounds.x,
            bounds.y + 3,
            bounds.width,
            bounds.height,
        )),
        radii,
        Rgba::new(0, 0, 0, 34),
    );
    painter.fill_rounded_rect(layout.rect(bounds), radii, Rgba::new(219, 221, 223, 252));
    painter.stroke_rounded_rect(layout.rect(bounds), radii, 1, Rgba::new(28, 30, 32, 120));
    painter.fill_rounded_rect(
        layout.rect(Rect::new(bounds.x + 14, bounds.y + 14, 28, 28)),
        layout.radii(CornerRadii::all(9)),
        Rgba::new(8, 8, 9, 255),
    );
    let mut title = ClockBuffer56::new();
    let _ = write!(title, "Notification from {}", item.title());
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 52, bounds.y + 15),
        title.as_str(),
        10,
        Color::rgb(22, 24, 26),
    );
    let mut time = ClockBuffer::new();
    let _ = write!(time, "{:02}:{:02}", item.hour, item.minute);
    let time_w = font.text_width(time.as_str(), layout.scale.logical(9)) * 100
        / layout.scale.logical(100).max(1);
    text(
        painter,
        layout,
        font,
        Point::new(bounds.right() - 16 - time_w, bounds.y + 15),
        time.as_str(),
        9,
        Color::rgb(70, 74, 78),
    );
    if !full {
        return;
    }
    let body = item.body();
    let max_w = layout.scale.logical(bounds.width - 52 - 16);
    let (end, cut) = fit_line(font, body, layout.scale.logical(10), max_w);
    let first = if cut {
        body[..end].rfind(' ').unwrap_or(end)
    } else {
        end
    };
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 52, bounds.y + 32),
        &body[..first],
        10,
        Color::rgb(36, 38, 40),
    );
    if cut {
        let rest = body[first..].trim_start();
        let dots = font.text_width("...", layout.scale.logical(10));
        let (rest_end, rest_cut) = fit_line(font, rest, layout.scale.logical(10), max_w);
        let mut line: shell::Text<120> = shell::Text::new();
        let _ = if rest_cut {
            let end = fit_line(font, rest, layout.scale.logical(10), max_w - dots).0;
            write!(line, "{}...", &rest[..end.min(rest_end)])
        } else {
            line.write_str(rest)
        };
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + 52, bounds.y + 46),
            line.as_str(),
            10,
            Color::rgb(36, 38, 40),
        );
    }
}

impl DesktopState {
    pub(super) fn toast_visible(&self, now: u64) -> bool {
        self.toast_at_ns != 0 && now < self.toast_at_ns + TOAST_NS + TOAST_SLIDE_NS
    }

    pub(super) fn notice_arrived(&mut self, now: u64) {
        self.toast_at_ns = now;
        self.motion_until_ns = self.motion_until_ns.max(now + TOAST_NS + TOAST_SLIDE_NS);
        crate::audio::play_effect(crate::sfx::Effect::Notification);
    }

    /// It rings again and is still there, without sliding in once more.
    pub(super) fn notice_stays(&mut self, now: u64) {
        self.toast_at_ns = now.saturating_sub(TOAST_SLIDE_NS);
        self.motion_until_ns = self.motion_until_ns.max(now + TOAST_NS);
        crate::audio::play_effect(crate::sfx::Effect::Notification);
    }

    pub(super) fn notify_center_visible(&self, now: u64) -> bool {
        self.notif_open || now < self.notif_at_ns.saturating_add(NOTIFY_STACK_NS)
    }

    pub(super) fn toggle_notify_center(&mut self) {
        if !self.notif_open {
            self.set_overlay(Overlay::None);
            self.close_popups();
        }
        let now = crate::time::monotonic_nanoseconds();
        self.notif_open = !self.notif_open;
        self.notif_at_ns = now;
        self.toast_at_ns = 0;
        self.motion_until_ns = self.motion_until_ns.max(now + NOTIFY_STACK_NS + 60_000_000);
    }

    /// Keys while the notification stack is up.
    pub(super) fn notify_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if !self.notif_open {
            return None;
        }
        match key {
            DesktopKey::Escape => self.toggle_notify_center(),
            DesktopKey::Character('d') | DesktopKey::Character('D') => {
                crate::notify::set_do_not_disturb(!crate::notify::do_not_disturb());
            }
            DesktopKey::Backspace => {
                crate::notify::clear();
                self.notif_seen = crate::notify::generation();
                self.toggle_notify_center();
            }
            _ => return None,
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn notify_click(&mut self, point: Point) -> Option<DesktopAction> {
        let now = crate::time::monotonic_nanoseconds();
        if self.notif_open && DND_PILL.contains(point) {
            crate::notify::set_do_not_disturb(!crate::notify::do_not_disturb());
            return Some(DesktopAction::Redraw);
        }
        if self.notif_open {
            let mut items = [crate::notify::Notification::EMPTY; crate::notify::CAPACITY];
            let count = crate::notify::snapshot(&mut items).min(3);
            let hit = (0..count).any(|index| {
                Rect::new(
                    TOAST_RECT.x,
                    STACK_FRONT_Y - STACK_PEEK * index as i32,
                    TOAST_RECT.width,
                    TOAST_RECT.height,
                )
                .contains(point)
            });
            if hit {
                crate::notify::clear();
                self.notif_seen = crate::notify::generation();
            }
            self.toggle_notify_center();
            return Some(DesktopAction::Redraw);
        }
        if self.toast_visible(now) && TOAST_RECT.expand(4).contains(point) {
            self.toggle_notify_center();
            return Some(DesktopAction::Redraw);
        }
        None
    }
}

pub(super) fn draw_toast(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.toast_visible(now) || state.notif_open {
        return;
    }
    let mut items = [crate::notify::Notification::EMPTY; crate::notify::CAPACITY];
    if crate::notify::snapshot(&mut items) == 0 {
        return;
    }
    let entering = ease_out_back_milli(progress_of(now, state.toast_at_ns, TOAST_SLIDE_NS));
    let leave_at = state.toast_at_ns + TOAST_NS;
    let leaving = if now > leave_at {
        ease_in_out_milli(progress_of(now, leave_at, TOAST_SLIDE_NS))
    } else {
        0
    };
    let rise = (1000 - entering) + leaving;
    let mut bounds = TOAST_RECT;
    bounds.y = TOAST_RECT.y - (TOAST_RECT.y + TOAST_RECT.height + 8) * rise.clamp(0, 1400) / 1000;
    let grow = (entering - 1000).max(0) / 40;
    bounds = Rect::new(
        bounds.x - grow,
        bounds.y,
        bounds.width + grow * 2,
        bounds.height,
    );
    card(painter, layout, font, bounds, &items[0], true);
}

pub(super) fn draw_notify_stack(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.notify_center_visible(now) {
        return;
    }
    let mut items = [crate::notify::Notification::EMPTY; crate::notify::CAPACITY];
    let count = crate::notify::snapshot(&mut items).min(3);
    let opening = state.notif_open;
    for index in (0..count).rev() {
        let delay = (count - 1 - index) as u64 * 50_000_000;
        let progress = if opening {
            ease_out_back_milli(progress_of(
                now.saturating_sub(delay),
                state.notif_at_ns,
                460_000_000,
            ))
        } else {
            1000 - ease_in_out_milli(progress_of(
                now,
                state.notif_at_ns,
                NOTIFY_STACK_NS - 60_000_000,
            ))
        };
        let rise = 1000 - progress;
        let y = STACK_FRONT_Y - STACK_PEEK * index as i32 - 130 * rise.clamp(-300, 1000) / 1000;
        let bounds = Rect::new(TOAST_RECT.x, y, TOAST_RECT.width, TOAST_RECT.height);
        card(painter, layout, font, bounds, &items[index], index == 0);
    }
    if count == 0 {
        let bounds = Rect::new(TOAST_RECT.x, STACK_FRONT_Y, TOAST_RECT.width, 44);
        let radii = layout.radii(CornerRadii::all(22));
        painter.fill_rounded_rect(layout.rect(bounds), radii, Rgba::new(219, 221, 223, 250));
        centered_text(
            painter,
            layout,
            font,
            bounds,
            "No notifications",
            12,
            Color::rgb(40, 44, 48),
        );
    }
    if state.notif_open {
        let on = crate::notify::do_not_disturb();
        let radii = layout.radii(CornerRadii::all(DND_PILL.height / 2));
        painter.fill_rounded_rect(
            layout.rect(DND_PILL),
            radii,
            if on {
                Rgba::new(46, 120, 232, 240)
            } else {
                Rgba::new(219, 221, 223, 240)
            },
        );
        centered_text(
            painter,
            layout,
            font,
            DND_PILL,
            if on {
                "Do not disturb: On"
            } else {
                "Do not disturb: Off"
            },
            11,
            if on {
                Color::rgb(255, 255, 255)
            } else {
                Color::rgb(40, 44, 48)
            },
        );
    }
}

// --------------------------------------------------------- context menu

pub(super) const CONTEXT_LABELS: [&str; 4] = [
    "New Folder",
    "New File",
    "Refresh",
    "Open Terminal to this path",
];

/// Files' right-click menus, as designed: one for an item, one for the
/// empty space, and the item's "More options".
const FILES_ITEM_MENU: [&str; 6] = [
    "Open",
    "Properties",
    "Scan with Shield",
    "Copy",
    "Cut",
    "More options",
];
const FILES_SPACE_MENU: [&str; 8] = [
    "",
    "New folder",
    "New file",
    "Paste",
    "Open in terminal",
    "",
    "",
    "Refresh",
];
/// For several items of Files picked together.
const FILES_GROUP_MENU: [&str; 6] = [
    "Copy",
    "Cut",
    "New folder with items",
    "Compress",
    "Scan with Shield",
    "Delete all",
];
const FILES_MORE_MENU: [&str; 5] = ["Rename", "Delete", "", "Compress", "Copy path"];
/// A desktop item's menu.
const DESK_ITEM_MENU: [&str; 5] = ["Open", "Copy", "Cut", "Rename", "Delete"];
/// For several desktop items picked together.
const DESK_GROUP_MENU: [&str; 4] = ["Copy", "Cut", "New folder with items", "Delete all"];
const FILES_MENU_WIDTH: i32 = 124;
const FILES_MENU_PITCH: i32 = 18;

pub(super) fn context_rows(state: &DesktopState) -> usize {
    match state.ctx_files {
        1 => FILES_ITEM_MENU.len(),
        2 => FILES_SPACE_MENU.len() + usize::from(undo::label().is_some()),
        3 => FILES_MORE_MENU.len(),
        4 => DESK_ITEM_MENU.len(),
        8 => DESK_GROUP_MENU.len(),
        9 => FILES_GROUP_MENU.len(),
        5..=7 => app_menu_items(state).1,
        _ if state.ctx_app.is_some() => 2,
        _ => CONTEXT_LABELS.len() + desk_extras(state).count(),
    }
}

/// What the empty desktop's menu also offers when there is something to paste
/// or to take back.
fn desk_extras(state: &DesktopState) -> impl Iterator<Item = &'static str> + use<> {
    let paste = (!state.files_clip.is_empty()).then_some(PASTE);
    paste.into_iter().chain(undo::label())
}

const PASTE: &str = "Paste";

fn files_menu_label(state: &DesktopState, index: usize) -> &'static str {
    match (state.ctx_files, index) {
        (1, 0)
            if state
                .files_entries
                .get(state.files_selected)
                .is_some_and(|row| !row.is_dir && zips::is_zip(row.name_str())) =>
        {
            "Extract"
        }
        (1, _) => FILES_ITEM_MENU[index],
        (5..=7, _) => {
            let (items, count) = app_menu_items(state);
            items[..count].get(index).map_or("", |item| item.label())
        }
        (4, _) => DESK_ITEM_MENU.get(index).copied().unwrap_or(""),
        (8, _) => DESK_GROUP_MENU.get(index).copied().unwrap_or(""),
        (2, 0) if SHOW_HIDDEN.load(Ordering::Relaxed) => "Hide hidden items",
        (2, 0) => "Show hidden items",
        (2, 5) => {
            let path = state.files_path.as_str().trim_end_matches('/');
            if crate::settings::locked_folder(path) == Some(path.len()) {
                "Remove password lock"
            } else {
                "Lock with password"
            }
        }
        (2, 6) => state.files_sort.label(),
        (2, _) => match FILES_SPACE_MENU.get(index) {
            Some(label) => label,
            None => undo::label().unwrap_or(""),
        },
        (9, _) => FILES_GROUP_MENU.get(index).copied().unwrap_or(""),
        (_, 2) => {
            let hidden = state
                .files_entries
                .get(state.files_selected)
                .is_some_and(|row| row.name_str().starts_with('.'));
            if hidden { "Unhide" } else { "Hide" }
        }
        (_, _) => FILES_MORE_MENU[index],
    }
}

fn menu_panel(state: &DesktopState) -> Rect {
    let rows = context_rows(state);
    if state.ctx_files == 0 {
        return context_panel(state.ctx_origin, rows);
    }
    let height = FILES_MENU_PITCH * rows as i32 + 22;
    Rect::new(
        (state.ctx_origin.x + 4).clamp(8, DESIGN_WIDTH - FILES_MENU_WIDTH - 8),
        state.ctx_origin.y.clamp(8, DESIGN_HEIGHT - height - 8),
        FILES_MENU_WIDTH,
        height,
    )
}

/// The context-menu row under the pointer, if any.
pub(super) fn context_hover(state: &DesktopState, point: Point) -> Option<usize> {
    let panel = menu_panel(state);
    (0..context_rows(state)).find(|&index| menu_row(state, panel, index).contains(point))
}

fn menu_row(state: &DesktopState, panel: Rect, index: usize) -> Rect {
    if state.ctx_files == 0 {
        return context_row(panel, index);
    }
    Rect::new(
        panel.x + 9,
        panel.y + 11 + index as i32 * FILES_MENU_PITCH,
        panel.width - 18,
        16,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppItem {
    Close,
    Open,
    Pin,
    Unpin,
    OpenAgain,
    Hide,
    Show,
    Delete,
    DeleteSure,
    Keep,
}

impl AppItem {
    fn label(self) -> &'static str {
        match self {
            AppItem::Close => "Close App",
            AppItem::Open => "Open",
            AppItem::Pin => "Pin to Dock",
            AppItem::Unpin => "Unpin from Dock",
            AppItem::OpenAgain => "Open this app again",
            AppItem::Hide => "Hide app",
            AppItem::Show => "Show app",
            AppItem::Delete => "Delete",
            AppItem::DeleteSure => "Delete it for good",
            AppItem::Keep => "Keep it",
        }
    }
}

/// The AerOS app behind a built-in launcher entry. The Browser has two
/// windows: the one for web pages from Linux, and a plain one without Linux.
fn builtin_app(index: usize) -> Option<DesktopApp> {
    if index == LAUNCHER_BROWSER && web_entry().is_some() {
        return Some(DesktopApp::Web);
    }
    Some(match index {
        0 => DesktopApp::Terminal,
        1 => DesktopApp::Files,
        2 => DesktopApp::Browser,
        3 => DesktopApp::Notes,
        4 => DesktopApp::Settings,
        5 => DesktopApp::Store,
        6 => DesktopApp::Trash,
        7 => DesktopApp::Linux,
        _ => return None,
    })
}

/// The dock icon of the app that started a Linux window, or Apps when it has
/// none there.
pub(super) fn dock_place(app: u32) -> Rect {
    let mut pinned = [0; crate::settings::DOCK_MAX];
    let count = dock_pinned(&mut pinned);
    if app != 0 && linux_app_tag(LAUNCHER_BROWSER) == Some(app) && in_dock(LAUNCHER_BROWSER) {
        return dock_icon_rect(dock_index_of(LAUNCHER_BROWSER).unwrap_or(0));
    }
    pinned[..count]
        .iter()
        .position(|&index| app != 0 && linux_app_tag(index) == Some(app))
        .map_or_else(|| dock_icon_rect(0), dock_pinned_rect)
}

/// The mark the guest puts on windows of launcher entry `index`.
fn linux_app_tag(index: usize) -> Option<u32> {
    let app = crate::store::get().app(linux_app_of(index)?)?;
    let command = app.exec_str().as_bytes();
    Some(crate::svm::command_hash(
        command.get(..127).unwrap_or(command),
    ))
}

/// The Linux windows of launcher app `index`: those the agent tagged with
/// the hash of the command AerOS started the app with (not their titles).
pub(super) fn linux_windows_of(index: usize) -> [Option<u32>; 8] {
    let mut found = [None; 8];
    let Some(tag) = linux_app_tag(index) else {
        return found;
    };
    let Some(windows) = crate::svm::linux_windows() else {
        return found;
    };
    let mine = windows.windows[..windows.count]
        .iter()
        .filter(|window| window.app == tag);
    for (slot, window) in found.iter_mut().zip(mine) {
        *slot = Some(window.id);
    }
    found
}

fn app_running(state: &DesktopState, index: usize) -> bool {
    match builtin_app(index) {
        Some(app) => state.app_is_open(app),
        None => linux_windows_of(index)[0].is_some(),
    }
}

/// The app menu's rows for `state.ctx_app`, and how many.
/// Launcher entry `index` has an icon in the dock (built in or pinned).
fn in_dock(index: usize) -> bool {
    match dock_index_of(index) {
        Some(dock) => !dock_off(dock),
        None => crate::settings::app_docked(launcher_name(index)),
    }
}

fn app_menu_items(state: &DesktopState) -> ([AppItem; 5], usize) {
    let mut items = [AppItem::Open; 5];
    let Some(index) = state.ctx_app else {
        return (items, 0);
    };
    let mut count = 0;
    let mut add = |item| {
        items[count] = item;
        count += 1;
    };
    if state.ctx_files == 7 {
        add(AppItem::DeleteSure);
        add(AppItem::Keep);
        return (items, count);
    }
    let running = app_running(state, index);
    add(if running {
        AppItem::Close
    } else {
        AppItem::Open
    });
    add(if in_dock(index) {
        AppItem::Unpin
    } else {
        AppItem::Pin
    });
    if running {
        add(AppItem::OpenAgain);
    }
    if state.ctx_files == 5 {
        add(if launcher_hidden(index) {
            AppItem::Show
        } else {
            AppItem::Hide
        });
        if crate::store::get().removable(index.wrapping_sub(LAUNCHER_BUILTINS.len())) {
            add(AppItem::Delete);
        }
    }
    (items, count)
}

fn context_label(state: &DesktopState, index: usize) -> &'static str {
    if state.ctx_files != 0 {
        return files_menu_label(state, index);
    }
    match state.ctx_app {
        Some(_) if index == 0 => "Open",
        Some(app) if launcher_hidden(app) => "Show app",
        Some(_) => "Hide app",
        None => CONTEXT_LABELS
            .iter()
            .copied()
            .chain(desk_extras(state))
            .nth(index)
            .unwrap_or(""),
    }
}

pub(super) fn context_panel(origin: Point, rows: usize) -> Rect {
    let height = 43 * rows as i32 + 17;
    Rect::new(
        (origin.x + 20).clamp(8, DESIGN_WIDTH - 147),
        (origin.y + 3).clamp(8, DOCK_TOP - 20 - height),
        139,
        height,
    )
}

pub(super) fn context_row(panel: Rect, index: usize) -> Rect {
    Rect::new(panel.x + 13, panel.y + 13 + index as i32 * 43, 112, 32)
}

impl DesktopState {
    pub(super) fn open_context_menu(&mut self, at: Point) {
        self.close_popups();
        let now = crate::time::monotonic_nanoseconds();
        self.ctx_open = true;
        self.ctx_at_ns = now;
        self.ctx_origin = at;
        self.ctx_focus = usize::MAX;
        self.ctx_app = None;
        self.ctx_files = 0;
        self.motion_until_ns = self.motion_until_ns.max(now + 360_000_000);
    }

    /// Right-click in Files: the item menu on an item (selecting it), the
    /// folder menu on empty space.
    pub(super) fn open_files_menu(&mut self, at: Point) -> bool {
        let parts = files_layout(window_base_rect(DesktopApp::Files));
        if !parts.grid.contains(at) {
            return false;
        }
        let item = self.files_item_at(at);
        self.open_context_menu(at);
        self.files_searching = false;
        self.files_path_editing = false;
        match item {
            Some(index) => {
                if !self.files_entries[index].picked {
                    self.files_pick_none();
                }
                self.files_selected = index;
                self.ctx_files = if self.files_picked_count() > 1 { 9 } else { 1 };
            }
            None => self.ctx_files = 2,
        }
        true
    }

    /// Shift+F10: the menu for the selected item, or for the folder.
    pub(super) fn open_files_menu_keyboard(&mut self) {
        let parts = files_layout(window_base_rect(DesktopApp::Files));
        let at = if self.files_selected < self.files_entries.len() {
            let cell = files_cell(parts.grid, self.files_selected);
            let y = cell.y + cell.height / 2 - self.files_scroll.0;
            Point::new(cell.x + cell.width / 2, y)
        } else {
            Point::new(parts.grid.x + 20, parts.grid.y + 20)
        };
        let _ = self.open_files_menu(at);
    }

    fn files_menu_activate(&mut self, menu: u8, index: usize) {
        match (menu, index) {
            (1, 0) => {
                let _ = self.files_open_selected();
            }
            (1, 1) => self.files_properties(),
            (1, 2) => self.files_scan_selected(),
            (1, 3) => self.files_copy_selected(false),
            (1, 4) => self.files_copy_selected(true),
            (1, _) => {
                let now = crate::time::monotonic_nanoseconds();
                self.ctx_open = true;
                self.ctx_files = 3;
                self.ctx_focus = usize::MAX;
                self.ctx_at_ns = now;
                self.motion_until_ns = self.motion_until_ns.max(now + 360_000_000);
            }
            (2, 0) => self.files_toggle_show_hidden(),
            (2, 1) => self.files_create_new(true),
            (2, 2) => self.files_create_new(false),
            (2, 3) => self.files_paste(),
            (2, 4) => {
                self.terminal_cd = self.files_path;
                self.set_app(DesktopApp::Terminal);
            }
            (2, 5) => self.files_toggle_folder_lock(),
            (2, 6) => self.files_next_sort(),
            (2, 7) => self.files_reload(),
            (2, _) => self.files_undo(false),
            (4, _) => {
                let Some(item) = super::icons::get().selected else {
                    return;
                };
                match index {
                    0 => self.desk_open(item),
                    1 | 2 => self.desk_copy(index == 2),
                    3 => self.desk_begin_rename(item),
                    _ => super::icons::get().delete_selected(),
                }
            }
            (8, 0 | 1) => self.desk_copy(index == 1),
            (8, 2) => self.desk_gather(),
            (8, _) => super::icons::get().delete_selected(),
            (9, 0) => self.files_copy_selected(false),
            (9, 1) => self.files_copy_selected(true),
            (9, 2) => self.files_gather(),
            (9, 3) => self.files_pack(),
            (9, 4) => self.files_scan_selected(),
            (9, _) => self.files_delete_selected(),
            (5..=7, _) => self.app_menu_activate(menu, index),
            (_, 0) => self.files_begin_rename(),
            (_, 1) => self.files_delete_selected(),
            (_, 2) => self.files_toggle_hidden_selected(),
            (_, 3) => self.files_pack(),
            (_, _) => self.files_copy_path(),
        }
    }

    /// Right-click on a launcher tile: the app's menu (with Hide or Show).
    pub(super) fn open_app_menu(&mut self, at: Point) -> bool {
        let mut shown = [0; LAUNCHER_PAGE];
        let count = launcher_shown(self, &mut shown);
        let Some(slot) = (0..count).find(|&slot| launcher_tile(slot).contains(at)) else {
            return false;
        };
        self.open_context_menu(at);
        self.ctx_app = Some(shown[slot]);
        self.ctx_files = 5;
        true
    }

    /// Right-click on a dock icon: the app's menu, just above the dock.
    pub(super) fn open_dock_menu(&mut self, at: Point) -> bool {
        let Some((index, icon)) = dock_app_at(at) else {
            return false;
        };
        self.open_context_menu(at);
        self.ctx_app = Some(index);
        self.ctx_files = 6;
        let height = FILES_MENU_PITCH * context_rows(self) as i32 + 22;
        self.ctx_origin = Point::new(icon.x, dock_rect().y - height - 6);
        true
    }

    fn app_menu_activate(&mut self, menu: u8, row: usize) {
        let Some(index) = self.ctx_app else {
            return;
        };
        // The rows as they were shown (the launcher's menu has one more).
        self.ctx_files = menu;
        let (items, count) = app_menu_items(self);
        self.ctx_app = None;
        self.ctx_files = 0;
        let Some(&item) = items[..count].get(row) else {
            return;
        };
        let name = launcher_name(index);
        match item {
            AppItem::Open | AppItem::OpenAgain => {
                self.set_overlay(Overlay::None);
                self.app_focus = index;
                if item == AppItem::OpenAgain && linux_app_of(index).is_some() {
                    self.start_linux_app(index);
                } else {
                    self.launch_entry(index);
                }
            }
            AppItem::Close => match builtin_app(index) {
                Some(app) => self.close_one_app(app),
                None => {
                    for id in linux_windows_of(index).into_iter().flatten() {
                        crate::svm::linux_command(1, [id, 0, 0, 0], b"");
                    }
                }
            },
            AppItem::Pin | AppItem::Unpin => {
                let pin = item == AppItem::Pin;
                if !pin && dock_icon_count() <= DOCK_LEAST {
                    crate::notify::push(1, "The dock keeps 3 apps", "Pin another app first.");
                    return;
                }
                let saved = match dock_index_of(index) {
                    Some(dock) => crate::settings::set_builtin_off_dock(DOCK_NAMES[dock], !pin),
                    None => crate::settings::set_app_docked(name, pin),
                };
                if !saved {
                    crate::notify::push(
                        1,
                        "The dock is full",
                        "It holds up to 12 more apps. Unpin one first.",
                    );
                    return;
                }
                let now = crate::time::monotonic_nanoseconds();
                self.motion_until_ns = self.motion_until_ns.max(now + DOCK_SLIDE_NS + 80_000_000);
            }
            AppItem::Hide | AppItem::Show => self.toggle_app_hidden(index),
            AppItem::Delete => {
                // Asked once more, in the same place.
                let at = self.ctx_origin;
                self.open_context_menu(at);
                self.ctx_app = Some(index);
                self.ctx_files = 7;
            }
            AppItem::DeleteSure => {
                let now = crate::time::monotonic_nanoseconds();
                if !crate::store::get().remove(index - LAUNCHER_BUILTINS.len(), now) {
                    crate::notify::push(
                        1,
                        "Can't delete it now",
                        "Wait for the install or delete that is running.",
                    );
                }
            }
            AppItem::Keep => {}
        }
    }

    fn toggle_app_hidden(&mut self, index: usize) {
        let name = launcher_name(index);
        let hide = !launcher_hidden(index);
        if !crate::settings::set_app_hidden(name, hide) {
            crate::notify::push(1, "Could not hide the app", "Up to 32 apps can be hidden.");
            return;
        }
        let mut title = ClockBuffer56::new();
        let _ = write!(title, "{name} {}", if hide { "hidden" } else { "shown" });
        crate::notify::push(
            1,
            title.as_str(),
            if hide {
                "Type its full name to find it."
            } else {
                "It is back in the launcher."
            },
        );
        if hide {
            self.launcher_query.clear();
            self.launcher_typing = false;
            let last = launcher_visible_len().saturating_sub(1);
            self.app_focus = launcher_at(launcher_slot_of(index).min(last));
        }
    }

    fn context_activate(&mut self, index: usize) {
        self.ctx_open = false;
        let files = core::mem::replace(&mut self.ctx_files, 0);
        if files != 0 {
            self.files_menu_activate(files, index);
            return;
        }
        if let Some(app) = self.ctx_app.take() {
            if index == 0 {
                self.app_focus = app;
                self.launch_entry(app);
            } else {
                self.toggle_app_hidden(app);
            }
            return;
        }
        match index {
            0 => self.desk_create(true, self.ctx_origin),
            1 => self.desk_create(false, self.ctx_origin),
            2 => {
                self.files_reload();
                self.notes_reload();
            }
            3 => self.set_app(DesktopApp::Terminal),
            _ => match desk_extras(self).nth(index - CONTEXT_LABELS.len()) {
                Some(PASTE) => self.desk_paste(),
                Some(_) => self.files_undo(false),
                None => {}
            },
        }
    }

    pub(super) fn context_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if !self.ctx_open {
            return None;
        }
        match key {
            DesktopKey::Escape => {
                self.ctx_open = false;
                self.ctx_files = 0;
            }
            DesktopKey::Down | DesktopKey::Tab => {
                let rows = context_rows(self);
                self.ctx_focus = if self.ctx_focus >= rows {
                    0
                } else {
                    (self.ctx_focus + 1) % rows
                }
            }
            DesktopKey::Up => {
                let rows = context_rows(self);
                self.ctx_focus = if self.ctx_focus >= rows {
                    rows - 1
                } else {
                    (self.ctx_focus + rows - 1) % rows
                }
            }
            DesktopKey::Activate if self.ctx_focus < context_rows(self) => {
                let index = self.ctx_focus;
                self.context_activate(index);
            }
            DesktopKey::Activate => return Some(DesktopAction::Idle),
            _ => return None,
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn context_click(&mut self, point: Point) -> Option<DesktopAction> {
        if !self.ctx_open {
            return None;
        }
        let panel = menu_panel(self);
        for index in 0..context_rows(self) {
            if menu_row(self, panel, index).contains(point) {
                self.context_activate(index);
                return Some(DesktopAction::Redraw);
            }
        }
        if self.ctx_files != 0 && panel.contains(point) {
            return Some(DesktopAction::Idle);
        }
        self.ctx_open = false;
        self.ctx_files = 0;
        Some(DesktopAction::Redraw)
    }
}

pub(super) fn draw_context(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.ctx_open {
        return;
    }
    if state.ctx_files != 0 {
        draw_files_menu(painter, layout, font, state, now);
        return;
    }
    let full = context_panel(state.ctx_origin, context_rows(state));
    let pop = ease_out_back_milli(progress_of(now, state.ctx_at_ns, 300_000_000)).max(0);
    let width = (full.width * pop / 1000).max(12);
    let height = (full.height * pop / 1000).max(12);
    let panel = Rect::new(full.x, full.y, width, height);
    painter.fill_rounded_rect(
        layout.rect(panel),
        layout.radii(CornerRadii::all(18)),
        Rgba::new(217, 217, 217, 51),
    );
    if pop < 800 {
        return;
    }
    for index in 0..context_rows(state) {
        let label = context_label(state, index);
        let row = context_row(full, index);
        let keyed = state.ctx_focus == index;
        let focused = keyed || hover_amount(10, index) > 500;
        let delay = index as u64 * 40_000_000;
        let arrive = ease_out_milli(progress_of(
            now.saturating_sub(delay),
            state.ctx_at_ns + 120_000_000,
            240_000_000,
        )) as i32;
        let inset = (1000 - arrive) * 22 / 1000;
        let shown = Rect::new(row.x + inset, row.y, row.width - inset * 2, row.height);
        painter.fill_rounded_rect(
            layout.rect(shown),
            layout.radii(CornerRadii::all(row.height / 2)),
            if focused {
                Rgba::new(208, 228, 252, 255)
            } else {
                Rgba::new(252, 252, 252, 255)
            },
        );
        if keyed {
            painter.stroke_rounded_rect(
                layout.rect(shown.expand(2)),
                layout.radii(CornerRadii::all(row.height / 2 + 2)),
                2,
                Rgba::new(46, 120, 232, 220),
            );
        }
        centered_text(
            painter,
            layout,
            font,
            shown,
            label,
            if index == 3 { 8 } else { 11 },
            Color::rgb(24, 26, 28),
        );
    }
}

fn draw_files_menu(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let panel = menu_panel(state);
    let pop = ease_out_milli(progress_of(now, state.ctx_at_ns, 220_000_000)) as i32;
    if pop < 30 {
        return;
    }
    let layout = grow_from(layout, Point::new(panel.x, panel.y), pop.clamp(0, 1_000));
    let mut style = FrostStyle::CLEAR;
    style.blur_radius = 14;
    style.tint = Rgba::new(44, 44, 46, 200);
    style.border = Rgba::new(255, 255, 255, 70);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 24);
    style.noise_alpha = 3;
    let _ = frost(
        painter,
        layout,
        panel,
        CornerRadii::all(19),
        style,
        0x9c72_0001,
    );
    let white = Color::rgb(255, 255, 255);
    for index in 0..context_rows(state) {
        let row = menu_row(state, panel, index);
        let lit = if index == state.ctx_focus {
            1_000
        } else {
            hover_amount(10, index)
        };
        if lit > 0 {
            painter.fill_rounded_rect(
                layout.rect(row),
                layout.radii(CornerRadii::all(row.height / 2)),
                Rgba::new(69, 155, 248, (lit * 255 / 1_000) as u8),
            );
        }
        text(
            painter,
            layout,
            font,
            Point::new(row.x + 7, row.y + 3),
            context_label(state, index),
            10,
            white,
        );
        if state.ctx_files == 1 && index == FILES_ITEM_MENU.len() - 1 {
            text(
                painter,
                layout,
                font,
                Point::new(row.right() - 12, row.y + 3),
                ">",
                10,
                white,
            );
        }
    }
}

// ------------------------------------------------------------- clipboard

pub(super) fn draw_clipboard_panel(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let count = crate::clipboard::get().len();
    let pop = ease_out_back_milli(progress_of(now, state.clip_at_ns, 420_000_000)).max(0);
    let full = Rect::new(60, 72, 214, 278);
    let width = (full.width * pop / 1000).max(16);
    let height = (full.height * pop / 1000).max(16);
    let panel = Rect::new(full.x, full.y + (full.height - height) / 2, width, height);
    painter.fill_rounded_rect(
        layout.rect(panel),
        layout.radii(CornerRadii::all(42)),
        Rgba::new(217, 217, 217, 51),
    );
    if pop < 750 {
        return;
    }
    text(
        painter,
        layout,
        font,
        Point::new(full.x + 35, full.y + 14),
        "Clipboard",
        11,
        Color::rgb(255, 255, 255),
    );
    let visible = 3usize;
    let first = if state.clip_selected >= visible {
        state.clip_selected + 1 - visible
    } else {
        0
    };
    if count == 0 {
        centered_text(
            painter,
            layout,
            font,
            Rect::new(full.x, full.y + 60, full.width, 30),
            "Nothing copied yet",
            12,
            Color::rgb(70, 74, 78),
        );
    }
    for slot in 0..visible {
        let index = first + slot;
        if index >= count {
            break;
        }
        let delay = slot as u64 * 45_000_000;
        let arrive = ease_out_milli(progress_of(
            now.saturating_sub(delay),
            state.clip_at_ns + 160_000_000,
            240_000_000,
        )) as i32;
        let row = Rect::new(
            full.x + 23 + (1000 - arrive) * 26 / 1000,
            full.y + 40 + slot as i32 * 75,
            164,
            56,
        );
        let selected = index == state.clip_selected;
        painter.fill_rounded_rect(
            layout.rect(row),
            layout.radii(CornerRadii::all(28)),
            if selected {
                Rgba::new(208, 228, 252, 255)
            } else {
                Rgba::new(252, 252, 252, 255)
            },
        );
        if selected {
            painter.stroke_rounded_rect(
                layout.rect(row.expand(2)),
                layout.radii(CornerRadii::all(30)),
                2,
                Rgba::new(46, 120, 232, 230),
            );
        }
        let mut label = ClockBuffer56::new();
        for &byte in crate::clipboard::get().entry(index) {
            if label.len >= 22 {
                break;
            }
            let ch = if byte.is_ascii_graphic() || byte == b' ' {
                byte
            } else if byte == b'\n' || byte == b'\r' || byte == b'\t' {
                b' '
            } else {
                continue;
            };
            let _ = label.write_str(core::str::from_utf8(&[ch]).unwrap_or(" "));
        }
        centered_text(
            painter,
            layout,
            font,
            row,
            label.as_str(),
            11,
            Color::rgb(24, 26, 28),
        );
    }
    if count > visible {
        let travel = 3 * 75 - 19 - 61;
        let y = full.y + 40 + travel * first as i32 / (count - visible).max(1) as i32;
        painter.fill_rounded_rect(
            layout.rect(Rect::new(full.right() - 20, y, 20, 61)),
            layout.radii(CornerRadii::all(10)),
            Rgba::new(255, 255, 255, 230),
        );
    }
}
