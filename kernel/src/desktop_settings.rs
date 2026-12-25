use super::*;

pub(super) const PAGES: [&str; 9] = [
    "Network",
    "Bluetooth",
    "Display",
    "Sound",
    "Keyboard",
    "Time",
    "Power",
    "Account",
    "About",
];
const PAGE_NETWORK: u8 = 0;
const PAGE_BLUETOOTH: u8 = 1;
const PAGE_DISPLAY: u8 = 2;
const PAGE_SOUND: u8 = 3;
const PAGE_KEYBOARD: u8 = 4;
const PAGE_TIME: u8 = 5;
const PAGE_POWER: u8 = 6;
const PAGE_ACCOUNT: u8 = 7;
pub(super) const PAGE_ABOUT: u8 = 8;

const ROW: i32 = 28;
const ROW_GAP: i32 = 4;
const INK: Color = Color::rgb(245, 245, 245);
const INK_SOFT: Color = Color::rgb(165, 165, 165);
const ACCENT: Rgba = Rgba::new(46, 120, 232, 255);
const OUTLINE: Rgba = Rgba::new(235, 235, 235, 255);
const ON: Rgba = Rgba::new(16, 170, 16, 255);

// Sizes from the Figma Settings frame (1237 px wide), scaled to the 752-unit
// design width.
const SETTING_ROW: Rect = Rect::new(0, 0, 152, 37);
const INFO_BOX: Rect = Rect::new(0, 0, 179, 108);
const SLIDER_ROW: Rect = Rect::new(0, 0, 239, 43);
const STACK_GAP: i32 = 12;
/// The two boxes and the two rows of the About page, which has the most to
/// show: together they end where the window does.
const ABOUT_BOX: i32 = 92;
const ABOUT_ROW: i32 = 27;

/// A rectangle from the Settings design (2000 x 1214 px) inside the window.
fn design(base: Rect, x: i32, y: i32, width: i32, height: i32) -> Rect {
    let (sx, sy) = (base.width * 1000 / 2000, base.height * 1000 / 1214);
    Rect::new(
        base.x + x * sx / 1000,
        base.y + y * sy / 1000,
        (width * sx / 1000).max(1),
        (height * sy / 1000).max(1),
    )
}

/// The pages the sidebar lists, in order (Bluetooth is a card on the overview).
const SIDEBAR: [u8; 8] = [
    PAGE_NETWORK,
    PAGE_DISPLAY,
    PAGE_SOUND,
    PAGE_KEYBOARD,
    PAGE_TIME,
    PAGE_POWER,
    PAGE_ACCOUNT,
    PAGE_ABOUT,
];

fn sidebar(base: Rect) -> Rect {
    design(base, 0, 0, 498, 1214)
}

pub(super) fn sidebar_row(base: Rect, index: usize) -> Rect {
    match SIDEBAR.iter().position(|&page| page as usize == index) {
        Some(slot) => design(base, 50, 124 + slot as i32 * 124, 420, 106),
        None => Rect::new(0, 0, 0, 0),
    }
}

fn pane(base: Rect) -> Rect {
    Rect::new(base.x + 162, base.y + 61, 390, (base.height - 75).max(100))
}

fn toggle_rect(pane: Rect, y: i32) -> Rect {
    Rect::new(pane.x, pane.y + y, SETTING_ROW.width, SETTING_ROW.height)
}

fn time_toggle(pane: Rect) -> Rect {
    Rect::new(pane.x, pane.y, SLIDER_ROW.width, SETTING_ROW.height)
}

fn info_rect(pane: Rect, y: i32) -> Rect {
    Rect::new(pane.x, pane.y + y, INFO_BOX.width, INFO_BOX.height)
}

fn slider_row(pane: Rect, y: i32) -> Rect {
    Rect::new(pane.x, pane.y + y, SLIDER_ROW.width, SLIDER_ROW.height)
}

fn slider_track(pane: Rect, y: i32) -> Rect {
    let row = slider_row(pane, y);
    Rect::new(row.x + 76, row.y + 19, 146, 4)
}

/// The glass colours the Display page offers, each at 25% opacity.
const GLASS_SWATCHES: [Rgba; 6] = [
    Rgba::new(255, 255, 255, 0),
    Rgba::new(0, 0, 0, 64),
    Rgba::new(120, 170, 255, 64),
    Rgba::new(185, 140, 255, 64),
    Rgba::new(255, 150, 200, 64),
    Rgba::new(140, 230, 180, 64),
];

/// The Display page: two columns of compact rows, laid out like Figma's
/// Glass panel (brightness first, then the glass's colour and optics).
const CELL_WIDTH: i32 = 188;
const CELL_HEIGHT: i32 = 34;
const CELL_PITCH: i32 = 41;

fn display_cell(pane: Rect, column: i32, row: i32) -> Rect {
    Rect::new(
        pane.x + column * (CELL_WIDTH + 12),
        pane.y + row * CELL_PITCH,
        CELL_WIDTH,
        CELL_HEIGHT,
    )
}

fn display_track(cell: Rect) -> Rect {
    Rect::new(cell.x + 82, cell.y + 15, cell.width - 98, 4)
}

fn glass_swatch(pane: Rect, index: usize) -> Rect {
    let row = Rect::new(
        pane.x,
        pane.y + CELL_PITCH,
        CELL_WIDTH * 2 + 12,
        CELL_HEIGHT,
    );
    Rect::new(row.x + 82 + index as i32 * 28, row.y + 7, 20, 20)
}

/// The glass sliders: label, (column, row), and how a 0..=100 position maps
/// to the material and back.
const GLASS_SLIDERS: [(&str, i32, i32); 9] = [
    ("Opacity", 1, 0),
    ("Light", 0, 2),
    ("Angle", 1, 2),
    ("Refraction", 0, 3),
    ("Depth", 1, 3),
    ("Dispersion", 0, 4),
    ("Splay", 1, 4),
    ("Frost", 0, 5),
    ("", 1, 5),
];

fn glass_slider_get(optics: crate::aerui::GlassOptics, index: usize) -> u8 {
    let value = match index {
        0 => optics.tint.alpha as u32 * 100 / 255,
        1 => optics.light as u32,
        2 => optics.light_angle as u32 * 100 / 359,
        3 => (optics.refraction as u32).saturating_sub(100) / 2,
        4 => optics.depth as u32 * 100 / 40,
        5 => optics.dispersion as u32 * 100 / 80,
        6 => optics.splay as u32 * 100 / 60,
        _ => optics.frost as u32 / 2,
    };
    value.min(100) as u8
}

fn glass_slider_set(optics: &mut crate::aerui::GlassOptics, index: usize, percent: u32) {
    let percent = percent.min(100);
    match index {
        0 => optics.tint.alpha = (percent * 255 / 100) as u8,
        1 => optics.light = percent as u8,
        2 => optics.light_angle = (percent * 359 / 100) as u16,
        3 => optics.refraction = (100 + percent * 2) as u16,
        4 => optics.depth = (percent * 40 / 100) as u8,
        5 => optics.dispersion = (percent * 80 / 100) as u8,
        6 => optics.splay = (percent * 60 / 100).max(1) as u8,
        _ => optics.frost = (percent * 2) as u8,
    }
}

fn slider_percent(track: Rect, x: i32) -> i32 {
    (x - track.x) * 100 / track.width.max(1)
}

/// Where the second item of a page's stack starts.
const fn below(height: i32) -> i32 {
    height + STACK_GAP
}

fn list_top(page: u8) -> i32 {
    if page == PAGE_TIME {
        below(SETTING_ROW.height)
    } else {
        0
    }
}

fn visible_rows(page: u8, pane: Rect) -> usize {
    (((pane.height - list_top(page)) / (ROW + ROW_GAP)).max(1) as usize).min(8)
}

fn list_row(pane: Rect, page: u8, slot: usize) -> Rect {
    Rect::new(
        pane.x,
        pane.y + list_top(page) + slot as i32 * (ROW + ROW_GAP),
        SLIDER_ROW.width,
        ROW,
    )
}

/// Settings > Power: the screen-time daily limit (click to step it).
fn screen_limit_button(pane: Rect) -> Rect {
    Rect::new(
        pane.x + SETTING_ROW.width + 24,
        pane.y + 141,
        INFO_BOX.width,
        POWER_PILL,
    )
}

/// The three pills under the boxes of Settings > Power end where the
/// buttons beside them do.
const POWER_PILL: i32 = 28;

fn screen_off_button(pane: Rect) -> Rect {
    let limit = screen_limit_button(pane);
    Rect::new(limit.x, limit.y + 32, limit.width, POWER_PILL)
}

const SCREEN_LIMIT_STEPS: [u64; 6] = [0, 60, 120, 180, 240, 360];

/// Settings > About: what Trash and temporary files take up, and the button
/// that clears them.
fn cleanup_row(pane: Rect) -> Rect {
    Rect::new(pane.x, pane.y + 194, SLIDER_ROW.width, ABOUT_ROW)
}

/// Settings > About: the Linux drivers column right of the System box.
const DRIVER_ROWS: usize = 2;

fn driver_row(pane: Rect, index: usize) -> Rect {
    Rect::new(pane.x + 250, pane.y + 18 + index as i32 * 36, 140, 32)
}

fn driver_button(row: Rect) -> Rect {
    Rect::new(row.right() - 50, row.y + 6, 44, 20)
}

/// A driver's state in a few words (the full reason is in BOOT.LOG).
fn driver_status(state: &crate::kmod_files::State) -> &'static str {
    use crate::kmod_files::State;
    match state {
        State::Running => "Running",
        State::AllowedNextBoot => "Restart to start",
        State::NotAllowed => "Not allowed",
        State::Missing(..) => "Needs more Linux",
        State::WrongKernel => "Wrong kernel",
        State::Unusable(_) => "Not a driver",
        State::Failed(_) => "Didn't start",
    }
}

fn draw_drivers(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, pane: Rect) {
    text(
        painter,
        layout,
        font,
        Point::new(pane.x + 252, pane.y + 2),
        "Linux drivers",
        10,
        INK_SOFT,
    );
    let drivers = crate::kmod_files::found();
    if drivers.is_empty() {
        text(
            painter,
            layout,
            font,
            Point::new(pane.x + 252, pane.y + 22),
            "Add .KO files to /data,",
            9,
            INK_SOFT,
        );
        text(
            painter,
            layout,
            font,
            Point::new(pane.x + 252, pane.y + 35),
            "then restart.",
            9,
            INK_SOFT,
        );
        return;
    }
    for (index, driver) in drivers.iter().take(DRIVER_ROWS).enumerate() {
        let row = driver_row(pane, index);
        painter.stroke_rounded_rect(
            layout.rect(row),
            layout.radii(CornerRadii::all(12)),
            1,
            OUTLINE,
        );
        let name: alloc::string::String = driver.name.chars().take(14).collect();
        text(
            painter,
            layout,
            font,
            Point::new(row.x + 10, row.y + 4),
            &name,
            10,
            INK,
        );
        text(
            painter,
            layout,
            font,
            Point::new(row.x + 10, row.y + 18),
            driver_status(&driver.state),
            9,
            INK_SOFT,
        );
        if let Some(label) = crate::kmod_files::button_label(index, &driver.state) {
            let button = driver_button(row);
            painter.stroke_rounded_rect(
                layout.rect(button),
                layout.radii(CornerRadii::all(button.height / 2)),
                1,
                OUTLINE,
            );
            centered_text(painter, layout, font, button, label, 9, INK);
        }
    }
}

fn cleanup_button(pane: Rect) -> Rect {
    Rect::new(
        pane.x + SLIDER_ROW.width + 12,
        cleanup_row(pane).y,
        120,
        ABOUT_ROW,
    )
}

/// Settings > About: the AerOS data partition, under Clean up.
fn data_row(pane: Rect) -> Rect {
    let above = cleanup_row(pane);
    Rect::new(above.x, above.y + ABOUT_ROW + 5, above.width, above.height)
}

fn data_button(pane: Rect) -> Rect {
    let above = cleanup_button(pane);
    Rect::new(above.x, data_row(pane).y, above.width, above.height)
}

fn data_button_label(status: crate::datapart::Status) -> Option<&'static str> {
    use crate::datapart::Status;
    match status {
        Status::None => None,
        Status::Offer(_) => Some("Use for AerOS"),
        Status::Mounted(_) => Some("Stop using"),
        Status::Missing => Some("Forget"),
    }
}

fn draw_data_disk(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, pane: Rect) {
    use crate::datapart::Status;
    let status = crate::datapart::status();
    let Some(label) = data_button_label(status) else {
        return;
    };
    let mut text = ClockBuffer56::new();
    match status {
        Status::Offer(candidate) => {
            let _ = write!(text, "{}, ", candidate.label_str());
            push_size(&mut text, candidate.bytes());
            let _ = text.write_str(", not used yet");
        }
        Status::Mounted(candidate) => {
            let _ = write!(text, "{}, ", candidate.label_str());
            let slot = crate::datafs::MOUNT_SLOTS - 1;
            if let Some(info) = crate::datafs::mount_info(slot) {
                push_size(&mut text, info.free_bytes);
                let _ = text.write_str(" free, in Files");
            }
        }
        Status::Missing => {
            let _ = text.write_str("Not found on this disk");
        }
        Status::None => {}
    }
    draw_info_box(
        painter,
        layout,
        font,
        data_row(pane),
        &[("Data disk", text.as_str())],
    );
    let button = data_button(pane);
    painter.stroke_rounded_rect(
        layout.rect(button),
        layout.radii(CornerRadii::all(button.height / 2)),
        1,
        OUTLINE,
    );
    centered_text(painter, layout, font, button, label, 12, INK);
}

/// What the cleaner removes from `/tmp`; folders and hidden files there
/// belong to running parts of the system.
fn temporary_files() -> impl Iterator<Item = DirEntryRow> {
    let (rows, _) = folder::every_item("/tmp", MOST_ITEMS, false);
    rows.into_iter().filter(|row| !row.is_dir)
}

/// (bytes, items) the cleaner would free; refreshed every few seconds.
static CLEANABLE: crate::sync::TicketLock<(u64, u64, usize)> =
    crate::sync::TicketLock::new((0, 0, 0));

fn cleanable(now: u64) -> (u64, usize) {
    let mut cache = CLEANABLE.lock();
    if cache.0 == 0 || now.saturating_sub(cache.0) > 3_000_000_000 {
        let (mut bytes, mut items) = trash::size();
        for row in temporary_files() {
            bytes += row.size;
            items += 1;
        }
        *cache = (now.max(1), bytes, items);
    }
    (cache.1, cache.2)
}

fn forget_cleanable() {
    CLEANABLE.lock().0 = 0;
}

/// Empties Trash and the temporary folder. Returns (bytes, items) freed.
pub(super) fn clean_up_storage() -> (u64, usize) {
    let (mut freed, mut removed) = trash::empty();
    for row in temporary_files() {
        let path = alloc::format!("/tmp/{}", row.name_str());
        if vfs::remove(&path, false).is_ok() {
            freed += row.size;
            removed += 1;
        }
    }
    crate::serial::format(format_args!(
        "AEROS_CLEANUP items={removed} bytes={freed}\n"
    ));
    (freed, removed)
}

fn push_size(out: &mut ClockBuffer56, bytes: u64) {
    if bytes >= 1024 * 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024 * 1024);
        let _ = write!(out, "{}.{} GB", tenths / 10, tenths % 10);
    } else if bytes >= 1024 * 1024 {
        let tenths = bytes * 10 / (1024 * 1024);
        let _ = write!(out, "{}.{} MB", tenths / 10, tenths % 10);
    } else {
        let _ = write!(out, "{} KB", bytes.div_ceil(1024));
    }
}

impl DesktopState {
    fn toggle_self_heal(&mut self) {
        let on = !crate::heal::enabled();
        let freed = crate::heal::used_bytes().unwrap_or(0);
        if !crate::heal::set_enabled(on) {
            crate::notify::push(
                1,
                "Self-heal",
                "Couldn't change the setting. The boot partition may be read-only.",
            );
        } else if on {
            crate::notify::push(
                1,
                "Self-heal on",
                "AerOS will save copies of its system files the next time it starts.",
            );
        } else {
            let mut body = ClockBuffer56::new();
            let _ = body.write_str("Copies deleted, ");
            push_size(&mut body, freed);
            let _ = body.write_str(" freed.");
            crate::notify::push(1, "Self-heal off", body.as_str());
        }
    }

    fn data_disk_press(&mut self, status: crate::datapart::Status) {
        use crate::datapart::Status;
        let result = match status {
            Status::Offer(candidate) => {
                crate::datapart::choose(&candidate).map(|()| "Ready. It is in Files as AerOS data.")
            }
            Status::Mounted(_) | Status::Missing => crate::datapart::stop()
                .map(|()| "AerOS stopped using it. Its files are still on it."),
            Status::None => return,
        };
        crate::notify::push(1, "Data disk", result.unwrap_or_else(|error| error));
    }

    pub(super) fn clean_up_now(&mut self) {
        let (bytes, items) = clean_up_storage();
        forget_cleanable();
        self.trash_reload();
        let mut body = ClockBuffer56::new();
        if items == 0 {
            let _ = body.write_str("Nothing to clean up.");
        } else {
            let _ = write!(body, "Removed {items} item(s), freed ");
            push_size(&mut body, bytes);
        }
        crate::notify::push(1, "Storage cleaned", body.as_str());
    }
}

fn power_button(pane: Rect, index: usize) -> Rect {
    Rect::new(
        pane.x,
        pane.y + index as i32 * below(SETTING_ROW.height),
        SETTING_ROW.width,
        SETTING_ROW.height,
    )
}

/// Settings > Power: the self-heal switch under the power buttons.
fn heal_toggle(pane: Rect) -> Rect {
    power_button(pane, 4)
}

fn heal_status(pane: Rect) -> Rect {
    Rect::new(
        pane.x + SETTING_ROW.width + 24,
        screen_off_button(pane).y + 32,
        INFO_BOX.width,
        POWER_PILL,
    )
}

fn account_button(pane: Rect, index: usize) -> Rect {
    Rect::new(
        pane.x,
        pane.y + below(INFO_BOX.height) + index as i32 * below(SETTING_ROW.height),
        SETTING_ROW.width,
        SETTING_ROW.height,
    )
}

fn list_len(page: u8) -> usize {
    match page {
        PAGE_KEYBOARD => crate::keymap::layout_count(),
        PAGE_TIME => crate::timezone::ZONES.len(),
        _ => 0,
    }
}

fn list_selected(page: u8) -> usize {
    match page {
        PAGE_KEYBOARD => crate::keymap::layout_index(),
        PAGE_TIME => crate::rtc::timezone_index(),
        _ => 0,
    }
}

fn list_label(page: u8, index: usize) -> &'static str {
    match page {
        PAGE_KEYBOARD => crate::keymap::layout_name(index),
        _ => crate::timezone::ZONES[index].name,
    }
}

impl DesktopState {
    fn settings_apply(&mut self, page: u8, index: usize) {
        match page {
            PAGE_KEYBOARD => crate::settings::set_keyboard_layout(index),
            PAGE_TIME => crate::settings::set_timezone(index),
            _ => {}
        }
    }

    /// Once per main-loop turn. The microphone is only on while its test is
    /// on screen: leaving the page, the app or the desktop turns it off.
    pub(super) fn mic_tick(&mut self, now: u64) {
        if !crate::acp_mic::running() {
            return;
        }
        if self.screen != Screen::Desktop
            || self.app != DesktopApp::Settings
            || self.settings_home
            || self.settings_page != PAGE_SOUND
        {
            crate::acp_mic::stop();
            return;
        }
        crate::acp_mic::note_progress(now);
        self.motion_until_ns = self.motion_until_ns.max(now + 200_000_000);
    }

    pub(super) fn settings_show_page(&mut self, page: u8) {
        self.settings_home = false;
        self.settings_page = page % PAGES.len() as u8;
        self.settings_cursor = list_selected(self.settings_page);
        self.settings_scroll = 0;
        let rows = visible_rows(
            self.settings_page,
            pane(window_base_rect(DesktopApp::Settings)),
        );
        if self.settings_cursor >= rows {
            self.settings_scroll = self.settings_cursor + 1 - rows;
        }
        if self.settings_page == PAGE_NETWORK && self.wifi && !self.airplane {
            let _ = crate::mt7921::scan();
        }
    }

    pub(super) fn settings_click(&mut self, point: Point) -> Option<DesktopAction> {
        let base = window_base_rect(DesktopApp::Settings);
        for index in 0..PAGES.len() {
            if sidebar_row(base, index).contains(point) {
                // The chosen page again goes back to the overview.
                if !self.settings_home && self.settings_page == index as u8 {
                    self.settings_home = true;
                } else {
                    self.settings_show_page(index as u8);
                }
                return Some(DesktopAction::Redraw);
            }
        }
        if self.settings_home {
            return self.settings_home_click(base, point);
        }
        let pane = pane(base);
        let page = self.settings_page;
        let now = crate::time::monotonic_nanoseconds();
        match page {
            PAGE_NETWORK if crate::mt7921::present() => return self.wifi_click(pane, point),
            PAGE_BLUETOOTH if wifi_refresh_button(pane).contains(point) => {
                let _ = crate::btusb::scan();
                return Some(DesktopAction::Redraw);
            }
            PAGE_BLUETOOTH => {
                if let Some(device) = bluetooth_row_at(pane, point) {
                    crate::btusb::connect(&device);
                    return Some(DesktopAction::Redraw);
                }
            }
            PAGE_NETWORK if toggle_rect(pane, 0).contains(point) => {
                self.wifi = !self.wifi;
                if self.wifi {
                    self.airplane = false;
                }
                return Some(DesktopAction::Redraw);
            }
            PAGE_DISPLAY => {
                let brightness = display_cell(pane, 0, 0);
                if brightness.contains(point) {
                    let raw = slider_percent(display_track(brightness), point.x);
                    self.set_brightness(raw.clamp(8, 100) as u8, now);
                    return Some(DesktopAction::Redraw);
                }
                let mut optics = crate::aerui::glass_optics();
                let mut changed = false;
                for (index, swatch) in GLASS_SWATCHES.iter().enumerate() {
                    if glass_swatch(pane, index).expand(3).contains(point) {
                        let alpha = if optics.tint.alpha == 0 {
                            swatch.alpha
                        } else {
                            optics.tint.alpha
                        };
                        optics.tint = Rgba::new(
                            swatch.red,
                            swatch.green,
                            swatch.blue,
                            if index == 0 { 0 } else { alpha },
                        );
                        changed = true;
                    }
                }
                for (index, (label, column, row)) in GLASS_SLIDERS.iter().enumerate() {
                    let cell = display_cell(pane, *column, *row);
                    if !cell.contains(point) {
                        continue;
                    }
                    if label.is_empty() {
                        optics = crate::aerui::GlassOptics::DEFAULT;
                    } else {
                        let raw = slider_percent(display_track(cell), point.x).clamp(0, 100);
                        glass_slider_set(&mut optics, index, raw as u32);
                    }
                    changed = true;
                }
                if changed {
                    crate::aerui::set_glass_optics(optics);
                    let _ = crate::settings::save();
                    return Some(DesktopAction::Redraw);
                }
            }
            PAGE_SOUND => {
                if slider_row(pane, 0).contains(point) {
                    let raw = slider_percent(slider_track(pane, 0), point.x);
                    self.set_volume_to(raw.clamp(0, 100) as u8);
                    return Some(DesktopAction::Redraw);
                }
                if toggle_rect(pane, below(SLIDER_ROW.height)).contains(point) {
                    self.toggle_mute_quietly();
                    return Some(DesktopAction::Redraw);
                }
                if crate::acp_mic::present() && mic_toggle(pane).contains(point) {
                    if crate::acp_mic::running() {
                        crate::acp_mic::stop();
                    } else {
                        crate::acp_mic::start();
                    }
                    return Some(DesktopAction::Redraw);
                }
            }
            PAGE_KEYBOARD | PAGE_TIME => {
                if page == PAGE_TIME && time_toggle(pane).contains(point) {
                    crate::settings::set_ntp_enabled(!crate::settings::ntp_enabled());
                    return Some(DesktopAction::Redraw);
                }
                let rows = visible_rows(page, pane);
                for slot in 0..rows {
                    let index = self.settings_scroll + slot;
                    if index < list_len(page) && list_row(pane, page, slot).contains(point) {
                        self.settings_cursor = index;
                        self.settings_apply(page, index);
                        return Some(DesktopAction::Redraw);
                    }
                }
            }
            PAGE_POWER => {
                if heal_toggle(pane).contains(point) {
                    self.toggle_self_heal();
                    return Some(DesktopAction::Redraw);
                }
                if screen_off_button(pane).contains(point) {
                    self.next_screen_off();
                    return Some(DesktopAction::Redraw);
                }
                if screen_limit_button(pane).contains(point) {
                    let now = SCREEN_LIMIT_MINUTES.load(core::sync::atomic::Ordering::Relaxed);
                    let next = SCREEN_LIMIT_STEPS
                        .iter()
                        .position(|&step| step == now)
                        .map_or(0, |index| (index + 1) % SCREEN_LIMIT_STEPS.len());
                    SCREEN_LIMIT_MINUTES.store(
                        SCREEN_LIMIT_STEPS[next],
                        core::sync::atomic::Ordering::Relaxed,
                    );
                    SCREEN_LIMIT_WARNED.store(false, core::sync::atomic::Ordering::Relaxed);
                    return Some(DesktopAction::Redraw);
                }
                for index in 0..4 {
                    if power_button(pane, index).contains(point) {
                        match index {
                            0 => {
                                self.lock_session();
                            }
                            1 => self.start_power_action(shellui::PowerAction::Sleep),
                            2 => self.start_power_action(shellui::PowerAction::Restart),
                            _ => self.start_power_action(shellui::PowerAction::Shutdown),
                        }
                        return Some(DesktopAction::Redraw);
                    }
                }
            }
            PAGE_ABOUT => {
                if cleanup_button(pane).contains(point) {
                    self.clean_up_now();
                    return Some(DesktopAction::Redraw);
                }
                let status = crate::datapart::status();
                if data_button_label(status).is_some() && data_button(pane).contains(point) {
                    self.data_disk_press(status);
                    return Some(DesktopAction::Redraw);
                }
                let drivers = crate::kmod_files::found();
                for (index, driver) in drivers.iter().take(DRIVER_ROWS).enumerate() {
                    let row = driver_row(pane, index);
                    if crate::kmod_files::button_label(index, &driver.state).is_some()
                        && driver_button(row).contains(point)
                        && crate::kmod_files::press(index)
                    {
                        return Some(DesktopAction::Redraw);
                    }
                }
            }
            PAGE_ACCOUNT => {
                if account_button(pane, 0).contains(point) {
                    self.lock_session();
                    return Some(DesktopAction::Redraw);
                }
                if account_button(pane, 1).contains(point) {
                    self.open_secret(false);
                    return Some(DesktopAction::Redraw);
                }
                if account_button(pane, 2).contains(point) {
                    self.open_secret(true);
                    return Some(DesktopAction::Redraw);
                }
            }
            _ => {}
        }
        None
    }

    fn settings_home_click(&mut self, base: Rect, point: Point) -> Option<DesktopAction> {
        if home_bluetooth_switch(base).expand(4).contains(point) {
            self.bluetooth = !self.bluetooth;
            return Some(DesktopAction::Redraw);
        }
        if home_sound_switch(base).expand(4).contains(point) {
            self.toggle_mute_quietly();
            return Some(DesktopAction::Redraw);
        }
        if home_wifi_switch(base).expand(4).contains(point) {
            self.wifi = !self.wifi;
            if self.wifi {
                self.airplane = false;
            }
            return Some(DesktopAction::Redraw);
        }
        let track = home_volume_track(base);
        if track.expand(6).contains(point) {
            let raw = slider_percent(track, point.x);
            self.set_volume_to(raw.clamp(0, 100) as u8);
            return Some(DesktopAction::Redraw);
        }
        let page = if home_device_card(base).contains(point) {
            PAGE_ABOUT
        } else if home_bluetooth_card(base).contains(point) {
            PAGE_BLUETOOTH
        } else if home_sound_card(base).contains(point) {
            PAGE_SOUND
        } else if home_wifi_card(base).contains(point) {
            PAGE_NETWORK
        } else {
            return None;
        };
        self.settings_show_page(page);
        Some(DesktopAction::Redraw)
    }

    pub(super) fn settings_home_hover(&self, point: Point) -> Option<usize> {
        if !self.settings_home {
            return None;
        }
        let base = window_base_rect(DesktopApp::Settings);
        [
            home_device_card(base),
            home_bluetooth_card(base),
            home_sound_card(base),
            home_wifi_card(base),
        ]
        .iter()
        .position(|card| card.contains(point))
    }

    pub(super) fn settings_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        self.settings_home = false;
        let page = self.settings_page;
        let now = crate::time::monotonic_nanoseconds();
        let base = window_base_rect(DesktopApp::Settings);
        if page == PAGE_NETWORK && self.wifi_choice.is_some() {
            return self.wifi_key(key);
        }
        match key {
            DesktopKey::Tab => {
                self.settings_show_page(page + 1);
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Left | DesktopKey::Right => {
                let step = if key == DesktopKey::Right { 5 } else { -5 };
                match page {
                    PAGE_DISPLAY => {
                        let now = crate::time::monotonic_nanoseconds();
                        self.set_brightness(
                            (self.brightness as i32 + step).clamp(8, 100) as u8,
                            now,
                        );
                    }
                    PAGE_SOUND => {
                        self.set_volume_to((self.volume as i32 + step).clamp(0, 100) as u8)
                    }
                    _ => {
                        let next = if key == DesktopKey::Right {
                            page + 1
                        } else {
                            page + PAGES.len() as u8 - 1
                        };
                        self.settings_show_page(next);
                    }
                }
                let _ = now;
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Up | DesktopKey::Down => {
                let len = list_len(page);
                if len == 0 {
                    return None;
                }
                let rows = visible_rows(page, pane(base));
                self.settings_cursor = if key == DesktopKey::Down {
                    (self.settings_cursor + 1).min(len - 1)
                } else {
                    self.settings_cursor.saturating_sub(1)
                };
                if self.settings_cursor < self.settings_scroll {
                    self.settings_scroll = self.settings_cursor;
                } else if self.settings_cursor >= self.settings_scroll + rows {
                    self.settings_scroll = self.settings_cursor + 1 - rows;
                }
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate => {
                match page {
                    PAGE_NETWORK => {
                        self.wifi = !self.wifi;
                        if self.wifi {
                            self.airplane = false;
                        }
                    }
                    PAGE_SOUND => self.toggle_mute_quietly(),
                    PAGE_KEYBOARD | PAGE_TIME => {
                        let index = self.settings_cursor;
                        if index < list_len(page) {
                            self.settings_apply(page, index);
                        }
                    }
                    _ => return None,
                }
                Some(DesktopAction::Redraw)
            }
            _ => None,
        }
    }
}

fn draw_toggle_row(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    label: &str,
    on: bool,
) {
    painter.stroke_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(bounds.height / 2)),
        1,
        OUTLINE,
    );
    let switch = Rect::new(bounds.right() - 69, bounds.y + 5, 65, 27);
    // Slides across with a little squash at speed, the track fading green.
    let key = label.bytes().fold(0x811c_9dc5u32, |hash, byte| {
        (hash ^ byte as u32).wrapping_mul(0x0100_0193)
    });
    let t = motion::tween_bool(
        motion::tween_key(1, key ^ (bounds.y as u32) << 20),
        on,
        crate::time::monotonic_nanoseconds(),
    );
    let off = Rgba::new(80, 80, 80, 255);
    let mix = |a: u8, b: u8| lerp_i32(a as i32, b as i32, t.clamp(0, 1_000)) as u8;
    painter.fill_rounded_rect(
        layout.rect(switch),
        layout.radii(CornerRadii::all(switch.height / 2)),
        Rgba::new(
            mix(off.red, ON.red),
            mix(off.green, ON.green),
            mix(off.blue, ON.blue),
            255,
        ),
    );
    let stretch = 6 * (500 - (t.clamp(0, 1_000) - 500).abs()) / 500;
    let knob = Rect::new(
        switch.x + 3 + 29 * t / 1_000 - stretch * t.clamp(0, 1_000) / 1_000,
        switch.y + 3,
        30 + stretch,
        21,
    );
    painter.fill_rounded_rect(
        layout.rect(knob),
        layout.radii(CornerRadii::all(knob.height / 2)),
        Rgba::new(255, 255, 255, 255),
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 12, bounds.y + 12),
        label,
        10,
        INK,
    );
}

fn draw_info_box(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    lines: &[(&str, &str)],
) {
    painter.stroke_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(18)),
        1,
        OUTLINE,
    );
    // Less air between the lines when the box is too low for all of them.
    let count = lines.len().max(1) as i32;
    let step = ((bounds.height - 14) / count).clamp(12, 17);
    let top = ((bounds.height - step * (count - 1) - 10) / 2).clamp(5, 13);
    for (index, (label, value)) in lines.iter().enumerate() {
        let y = bounds.y + top + index as i32 * step;
        // Values line up, except next to a name that needs more room.
        let name = layout
            .scale
            .invert(font.text_width(label, layout.scale.logical(10)));
        let indent = (18 + name + 8).max(78);
        let room = layout.scale.logical(bounds.width - indent - 12);
        let size = [10, 9, 8]
            .into_iter()
            .find(|&size| font.text_width(value, layout.scale.logical(size)) <= room)
            .unwrap_or(9);
        let value = fitted_text(font, value, layout.scale.logical(size), room);
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + 18, y),
            label,
            10,
            INK_SOFT,
        );
        text(
            painter,
            layout,
            font,
            Point::new(bounds.x + indent, y),
            value.as_str(),
            size,
            INK,
        );
    }
}

/// The microphone's switch in Settings > Sound, and what it hears.
const MIC_TOGGLE_Y: i32 = below(SLIDER_ROW.height) + below(SETTING_ROW.height);

fn mic_toggle(pane: Rect) -> Rect {
    Rect::new(
        pane.x,
        pane.y + MIC_TOGGLE_Y,
        SLIDER_ROW.width,
        SETTING_ROW.height,
    )
}

fn draw_mic_test(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, pane: Rect) {
    let running = crate::acp_mic::running();
    draw_toggle_row(
        painter,
        layout,
        font,
        mic_toggle(pane),
        "Test microphone",
        running,
    );
    let below_toggle = pane.y + MIC_TOGGLE_Y + below(SETTING_ROW.height);
    if !running {
        if crate::acp_mic::failure().is_some() {
            text(
                painter,
                layout,
                font,
                Point::new(pane.x + 12, below_toggle),
                "It didn't start. MIC.LOG on the AerOS partition says why.",
                9,
                INK,
            );
        }
        return;
    }
    let track = Rect::new(pane.x + 12, below_toggle + 4, SLIDER_ROW.width - 24, 8);
    let round = layout.radii(CornerRadii::all(4));
    painter.fill_rounded_rect(layout.rect(track), round, Rgba::new(255, 255, 255, 40));
    let heard = track.width * i32::from(crate::acp_mic::level()) / 100;
    if heard > 0 {
        painter.fill_rounded_rect(
            layout.rect(Rect::new(track.x, track.y, heard.max(8), track.height)),
            round,
            ON,
        );
    }
}

fn draw_slider_row(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    track: Rect,
    label: &str,
    percent: u8,
) {
    painter.stroke_rounded_rect(
        layout.rect(bounds),
        layout.radii(CornerRadii::all(bounds.height / 2)),
        1,
        OUTLINE,
    );
    text(
        painter,
        layout,
        font,
        Point::new(bounds.x + 12, bounds.y + 16),
        label,
        10,
        INK,
    );
    painter.fill_rounded_rect(
        layout.rect(track),
        layout.radii(CornerRadii::all(2)),
        Rgba::new(225, 225, 225, 255),
    );
    let filled = track.width * i32::from(percent.min(100)) / 100;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(track.x, track.y, filled.max(4), track.height)),
        layout.radii(CornerRadii::all(2)),
        Rgba::new(150, 150, 150, 255),
    );
    painter.fill_rounded_rect(
        layout.rect(Rect::new(track.x + filled - 10, track.y - 9, 21, 21)),
        layout.radii(CornerRadii::all(10)),
        Rgba::new(70, 70, 70, 255),
    );
}
/// The small blue icon at the left of sidebar row `page`.
fn draw_page_icon(painter: &mut Painter<'_>, layout: Layout, page: usize, row: Rect) {
    let x = row.x + 7;
    let y = row.y + row.height / 2;
    let part = |dx: i32, dy: i32, width: i32, height: i32| {
        layout.rect(Rect::new(x + dx, y + dy, width, height))
    };
    let round = |value: i32| layout.radii(CornerRadii::all(value));
    let thin = layout.scale.logical(2).max(1) as u8;
    let art = match page {
        0 => Some(9),
        1 => Some(10),
        2 => Some(15),
        3 => Some(14),
        4 => Some(16),
        5 => Some(17),
        6 => Some(18),
        7 => Some(19),
        8 => Some(20),
        _ => None,
    };
    let page = page.saturating_sub(1);
    if let Some(index) = art {
        painter.draw_rgba_scaled(
            layout.rect(Rect::new(row.x + 4, row.y + (row.height - 16) / 2, 16, 16)),
            desktop_icon(index),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        return;
    }
    match page {
        0 => {
            for (step, height) in [3, 6, 9].iter().enumerate() {
                painter.fill_rounded_rect(
                    part(step as i32 * 4, 5 - height, 3, *height),
                    round(1),
                    ACCENT,
                );
            }
        }
        1 => {
            painter.fill_rounded_rect(part(0, -6, 12, 9), round(2), ACCENT);
            painter.fill_rounded_rect(part(4, 4, 4, 2), round(1), ACCENT);
        }
        2 => {
            painter.fill_rounded_rect(part(0, -2, 4, 5), round(1), ACCENT);
            painter.fill_rounded_rect(part(3, -5, 4, 11), round(2), ACCENT);
            painter.fill_rounded_rect(part(9, -3, 2, 7), round(1), ACCENT);
        }
        3 => {
            painter.stroke_rounded_rect(part(0, -5, 13, 10), round(2), thin, ACCENT);
            painter.fill_rounded_rect(part(3, 0, 7, 2), round(1), ACCENT);
        }
        4 => {
            painter.stroke_rounded_rect(part(0, -6, 12, 12), round(6), thin, ACCENT);
            painter.fill_rounded_rect(part(5, -3, 2, 4), round(1), ACCENT);
            painter.fill_rounded_rect(part(5, 0, 4, 2), round(1), ACCENT);
        }
        5 => {
            painter.stroke_rounded_rect(part(0, -5, 12, 12), round(6), thin, ACCENT);
            painter.fill_rounded_rect(part(5, -7, 2, 7), round(1), ACCENT);
        }
        6 => {
            painter.fill_rounded_rect(part(3, -6, 6, 6), round(3), ACCENT);
            painter.fill_rounded_rect(part(0, 1, 12, 6), round(3), ACCENT);
        }
        _ => {
            painter.stroke_rounded_rect(part(0, -6, 12, 12), round(6), thin, ACCENT);
            painter.fill_rounded_rect(part(5, -3, 2, 2), round(1), ACCENT);
            painter.fill_rounded_rect(part(5, 0, 2, 4), round(1), ACCENT);
        }
    }
}

const CARD: Rgba = Rgba::opaque(29, 29, 29);
const SWITCH_ON: Rgba = Rgba::new(47, 140, 245, 255);

/// The sidebar: black at 81% over the window, which has soft light waves
/// under it.
fn draw_sidebar_backdrop(painter: &mut Painter<'_>, layout: Layout, base: Rect) {
    let side = layout.rect(sidebar(base));
    let corner = layout.scale.logical(30);
    painter.fill_rounded_rect(
        side,
        CornerRadii::new(corner, 0, 0, corner),
        Rgba::new(0, 0, 0, 207),
    );
    if side.width <= 0 || side.height <= 0 {
        return;
    }
    // Each wave: its height (in the 1214 px design) at the left and right edge.
    const WAVES: [(i32, i32, u8); 4] = [
        (462, 375, 9),
        (900, 590, 7),
        (1190, 790, 9),
        (1300, 1150, 6),
    ];
    let height = side.height as i64;
    let mut edges = [0i32; WAVES.len()];
    for x in 0..side.width {
        let t = x as i64 * 1000 / side.width as i64;
        let ease = t * (2000 - t) / 1000;
        for (edge, &(left, right, _)) in edges.iter_mut().zip(WAVES.iter()) {
            let y = left as i64 + (right - left) as i64 * ease / 1000;
            *edge = side.y + (y * height / 1214) as i32;
        }
        // Inside the window's rounded left corners.
        let inset = if x < corner {
            let dx = (corner - x) as i64;
            corner - (corner as i64 * corner as i64 - dx * dx).max(0).isqrt() as i32
        } else {
            0
        };
        let (top, bottom) = (side.y + inset, side.bottom() - inset);
        for band in 0..WAVES.len() {
            let from = edges[band].max(top);
            let to = edges.get(band + 1).copied().unwrap_or(bottom).min(bottom);
            if to > from {
                painter.fill_rounded_rect(
                    Rect::new(side.x + x, from, 1, to - from),
                    CornerRadii::all(0),
                    Rgba::new(255, 255, 255, WAVES[band].2),
                );
            }
        }
    }
}

fn draw_sidebar_icon(painter: &mut Painter<'_>, layout: Layout, page: usize, icon: Rect) {
    let art = match page {
        PAGE_NETWORK_USIZE => 9,
        2 => 15,
        4 => 16,
        5 => 17,
        6 => 18,
        7 => 19,
        8 => 20,
        3 => 14,
        _ => {
            let row = Rect::new(icon.x - 4, icon.y, icon.width, icon.height);
            draw_page_icon(painter, layout, page, row);
            return;
        }
    };
    painter.draw_rgba_scaled(
        layout.rect(icon),
        desktop_icon(art),
        DESKTOP_ICON_SIZE,
        DESKTOP_ICON_SIZE,
    );
}
const PAGE_NETWORK_USIZE: usize = PAGE_NETWORK as usize;

/// The design's switch: blue track when on, a white knob.
fn draw_switch(painter: &mut Painter<'_>, layout: Layout, bounds: Rect, on: bool, key: u32) {
    let t = motion::tween_bool(
        motion::tween_key(1, 0x5e70_0000 ^ key),
        on,
        crate::time::monotonic_nanoseconds(),
    )
    .clamp(0, 1_000);
    let off = Rgba::opaque(72, 72, 72);
    let mix = |a: u8, b: u8| lerp_i32(a as i32, b as i32, t) as u8;
    let track = layout.rect(bounds);
    painter.fill_rounded_rect(
        track,
        CornerRadii::all(track.height / 2),
        Rgba::new(
            mix(off.red, SWITCH_ON.red),
            mix(off.green, SWITCH_ON.green),
            mix(off.blue, SWITCH_ON.blue),
            255,
        ),
    );
    let pad = (track.height / 8).max(1);
    let size = track.height - pad * 2;
    let knob_x = track.x + pad + (track.width - size - pad * 2) * t / 1_000;
    painter.fill_rounded_rect(
        Rect::new(knob_x, track.y + pad, size, size),
        CornerRadii::all(size / 2),
        Rgba::opaque(255, 255, 255),
    );
}

fn home_device_card(base: Rect) -> Rect {
    design(base, 563, 503, 689, 165)
}
fn home_bluetooth_card(base: Rect) -> Rect {
    design(base, 563, 690, 337, 418)
}
fn home_bluetooth_switch(base: Rect) -> Rect {
    design(base, 797, 725, 71, 30)
}
fn home_sound_card(base: Rect) -> Rect {
    design(base, 917, 688, 335, 418)
}
fn home_sound_switch(base: Rect) -> Rect {
    design(base, 1145, 737, 70, 30)
}
fn home_volume_track(base: Rect) -> Rect {
    design(base, 1006, 802, 167, 8)
}
fn home_wifi_card(base: Rect) -> Rect {
    design(base, 1268, 503, 610, 605)
}
fn home_wifi_switch(base: Rect) -> Rect {
    design(base, 1704, 573, 106, 43)
}
const HOME_ROWS: usize = 5;

fn draw_card(painter: &mut Painter<'_>, layout: Layout, card: Rect, index: usize) {
    painter.fill_rounded_rect(layout.rect(card), layout.radii(CornerRadii::all(22)), CARD);
    hover_glow(painter, layout, 11, index, card, 22, 18);
}

/// The overview Settings opens on: who is signed in, this device, and quick
/// Bluetooth, sound and Wi-Fi cards (each opens its page).
fn draw_home(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    base: Rect,
) {
    let now = crate::time::monotonic_nanoseconds();
    let entering = motion::entrance(
        motion::tween_key(3, 1),
        state.window_launch_at_ns as i32,
        now,
    );
    let layout = shift_layout_y(layout, (1_000 - entering) * 14 / 1_000);
    let disc = design(base, 594, 147, 306, 0);
    let avatar = Rect::new(disc.x, disc.y, disc.width, disc.width);
    painter.stroke_rounded_rect(
        layout.rect(avatar.expand(1)),
        layout.radii(CornerRadii::all(avatar.width / 2 + 1)),
        1,
        Rgba::new(255, 255, 255, 46),
    );
    draw_profile_picture(painter, layout, avatar);
    let name = design(base, 960, 222, 0, 0);
    let name_text = state.username_str();
    text(
        painter,
        layout,
        font,
        Point::new(name.x, name.y),
        if name_text.is_empty() {
            "AerOS"
        } else {
            name_text
        },
        13,
        INK,
    );
    let role = design(base, 960, 286, 0, 0);
    text(
        painter,
        layout,
        font,
        Point::new(role.x, role.y),
        "Administrator",
        8,
        Color::rgb(120, 120, 120),
    );

    let device = home_device_card(base);
    draw_card(painter, layout, device, 0);
    let icon = design(base, 627, 553, 68, 0);
    painter.draw_rgba_scaled(
        layout.rect(Rect::new(
            icon.x,
            device.y + (device.height - icon.width) / 2,
            icon.width,
            icon.width,
        )),
        desktop_icon(15),
        DESKTOP_ICON_SIZE,
        DESKTOP_ICON_SIZE,
    );
    let label = design(base, 747, 0, 480, 0);
    text(
        painter,
        layout,
        font,
        Point::new(label.x, device.y + device.height / 2 - 8),
        "AerOS PC",
        13,
        INK,
    );

    let bluetooth = home_bluetooth_card(base);
    draw_card(painter, layout, bluetooth, 1);
    let title = design(base, 619, 731, 0, 0);
    text(
        painter,
        layout,
        font,
        Point::new(title.x, title.y),
        "Bluetooth",
        7,
        INK,
    );
    draw_switch(
        painter,
        layout,
        home_bluetooth_switch(base),
        state.bluetooth,
        1,
    );
    let mut devices = [crate::btusb::Device::EMPTY; 8];
    let count = if crate::btusb::present() {
        crate::btusb::devices(&mut devices)
    } else {
        0
    };
    let mut shown = 0;
    for device in devices[..count]
        .iter()
        .filter(|device| device.name_len > 0)
        .take(HOME_ROWS)
    {
        let row = design(base, 619, 790 + shown * 58, 250, 30);
        painter.draw_rgba_scaled(
            layout.rect(Rect::new(row.x, row.y, row.height, row.height)),
            desktop_icon(10),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        let name =
            core::str::from_utf8(&device.name[..device.name_len.min(32)]).unwrap_or("Device");
        let at = design(base, 672, 0, 0, 0);
        text(
            painter,
            layout,
            font,
            Point::new(at.x, row.y + 1),
            name,
            5,
            INK,
        );
        shown += 1;
    }
    if shown == 0 {
        let at = design(base, 619, 800, 0, 0);
        let note = if !crate::btusb::present() {
            "No Bluetooth adapter"
        } else if state.bluetooth {
            "No devices nearby yet"
        } else {
            "Bluetooth is off"
        };
        text(
            painter,
            layout,
            font,
            Point::new(at.x, at.y),
            note,
            5,
            INK_SOFT,
        );
    }

    let sound = home_sound_card(base);
    draw_card(painter, layout, sound, 2);
    let title = design(base, 960, 731, 0, 0);
    text(
        painter,
        layout,
        font,
        Point::new(title.x, title.y),
        "Sound",
        7,
        INK,
    );
    draw_switch(painter, layout, home_sound_switch(base), !state.muted, 2);
    let check = design(base, 960, 782, 30, 30);
    painter.fill_rounded_rect(
        layout.rect(check),
        layout.radii(CornerRadii::all(2)),
        Rgba::opaque(222, 222, 222),
    );
    let caption = design(base, 1008, 778, 0, 0);
    text(
        painter,
        layout,
        font,
        Point::new(caption.x, caption.y),
        "System",
        4,
        INK,
    );
    let track = home_volume_track(base);
    painter.fill_rounded_rect(
        layout.rect(track),
        layout.radii(CornerRadii::all(track.height / 2)),
        Rgba::opaque(255, 255, 255),
    );
    let level = if state.muted {
        0
    } else {
        state.volume.min(100) as i32
    };
    let filled = track.width * level / 100;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            track.x,
            track.y,
            filled.max(track.height),
            track.height,
        )),
        layout.radii(CornerRadii::all(track.height / 2)),
        Rgba::opaque(110, 110, 110),
    );
    let knob = design(base, 0, 0, 22, 0).width;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(
            track.x + filled - knob / 2,
            track.y + track.height / 2 - knob / 2,
            knob,
            knob,
        )),
        layout.radii(CornerRadii::all(knob / 2)),
        Rgba::opaque(110, 110, 110),
    );

    let wifi = home_wifi_card(base);
    draw_card(painter, layout, wifi, 3);
    let title = design(base, 1345, 566, 0, 0);
    text(
        painter,
        layout,
        font,
        Point::new(title.x, title.y),
        "WiFi",
        13,
        INK,
    );
    let wifi_on = state.wifi && !state.airplane;
    draw_switch(painter, layout, home_wifi_switch(base), wifi_on, 3);
    let mut networks = [crate::mt7921::Network::EMPTY; 6];
    let count = if crate::mt7921::present() && wifi_on {
        crate::mt7921::networks(&mut networks)
    } else {
        0
    };
    for (slot, network) in networks[..count].iter().enumerate() {
        let row = design(base, 1352, 688 + slot as i32 * 62, 400, 38);
        painter.draw_rgba_scaled(
            layout.rect(Rect::new(row.x, row.y, row.height, row.height)),
            desktop_icon(9),
            DESKTOP_ICON_SIZE,
            DESKTOP_ICON_SIZE,
        );
        let name =
            core::str::from_utf8(&network.ssid[..network.ssid_len.min(32)]).unwrap_or("Network");
        let at = design(base, 1452, 0, 0, 0);
        text(
            painter,
            layout,
            font,
            Point::new(at.x, row.y + 2),
            if name.is_empty() {
                "Hidden network"
            } else {
                name
            },
            6,
            INK,
        );
    }
    if count == 0 {
        let at = design(base, 1352, 700, 0, 0);
        let note = if !crate::mt7921::present() {
            "No Wi-Fi adapter"
        } else if wifi_on {
            "Looking for networks"
        } else {
            "Wi-Fi is off"
        };
        text(
            painter,
            layout,
            font,
            Point::new(at.x, at.y),
            note,
            6,
            INK_SOFT,
        );
    }
}

pub(super) fn draw_settings(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
) {
    let base = window_base_rect(DesktopApp::Settings);
    draw_sidebar_backdrop(painter, layout, base);
    let page = state.settings_page;
    let now = crate::time::monotonic_nanoseconds();
    if !state.settings_home {
        // A faint wash glides to the chosen page.
        let chosen = layout.rect(sidebar_row(base, page as usize));
        if chosen.width > 0 {
            let glide_y = motion::tween(motion::tween_key(2, 0), chosen.y, motion::QUICK, now);
            painter.fill_rounded_rect(
                Rect::new(chosen.x, glide_y, chosen.width, chosen.height),
                layout.radii(CornerRadii::all(14)),
                Rgba::new(255, 255, 255, 22),
            );
        }
    }
    for &index in SIDEBAR.iter() {
        let index = index as usize;
        let row = sidebar_row(base, index);
        if state.settings_home || index as u8 != page {
            hover_glow(painter, layout, 1, index, row, 14, 40);
        }
        let icon = design(base, 82, 0, 66, 66);
        let icon = Rect::new(
            icon.x,
            row.y + (row.height - icon.width) / 2,
            icon.width,
            icon.width,
        );
        draw_sidebar_icon(painter, layout, index, icon);
        let label = design(base, 200, 0, 280, 10);
        centered_text(
            painter,
            layout,
            font,
            Rect::new(label.x, row.y, label.width, row.height),
            PAGES[index],
            16,
            INK,
        );
    }
    if state.settings_home {
        draw_home(painter, layout, font, state, base);
        return;
    }
    let pane = pane(base);
    let entering = motion::entrance(
        motion::tween_key(3, 0),
        state.window_launch_at_ns as i32,
        now,
    );
    let travel = motion::slide(motion::tween_key(3, 2), page as i32, now);
    let layout = shift_layout_y(
        layout,
        (1_000 - entering) * 14 / 1_000 + travel * 18 / 1_000,
    );
    text(
        painter,
        layout,
        font,
        Point::new(pane.x, pane.y - 31),
        PAGES[page as usize % PAGES.len()],
        14,
        INK,
    );
    match page {
        PAGE_NETWORK if crate::mt7921::present() => draw_wifi(painter, layout, font, state, pane),
        PAGE_BLUETOOTH => draw_bluetooth(painter, layout, font, pane),
        PAGE_NETWORK => {
            draw_toggle_row(
                painter,
                layout,
                font,
                toggle_rect(pane, 0),
                "Wi-Fi",
                state.wifi,
            );
            let ready = crate::net::is_ready();
            let ip = crate::net::local_address();
            let mut address = ClockBuffer::new();
            let _ = write!(address, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
            draw_info_box(
                painter,
                layout,
                font,
                info_rect(pane, below(SETTING_ROW.height)),
                &[
                    ("Status", if ready { "Connected" } else { "Not connected" }),
                    ("Address", if ready { address.as_str() } else { "-" }),
                ],
            );
        }
        PAGE_DISPLAY => {
            let brightness = display_cell(pane, 0, 0);
            draw_slider_row(
                painter,
                layout,
                font,
                brightness,
                display_track(brightness),
                "Brightness",
                state.brightness,
            );
            let optics = crate::aerui::glass_optics();
            let row = Rect::new(
                pane.x,
                pane.y + CELL_PITCH,
                CELL_WIDTH * 2 + 12,
                CELL_HEIGHT,
            );
            painter.stroke_rounded_rect(
                layout.rect(row),
                layout.radii(CornerRadii::all(row.height / 2)),
                1,
                OUTLINE,
            );
            text(
                painter,
                layout,
                font,
                Point::new(row.x + 12, row.y + 13),
                "Glass",
                10,
                INK,
            );
            for (index, swatch) in GLASS_SWATCHES.iter().enumerate() {
                let dot = glass_swatch(pane, index);
                let chosen = if index == 0 {
                    optics.tint.alpha == 0
                } else {
                    optics.tint.alpha != 0
                        && (optics.tint.red, optics.tint.green, optics.tint.blue)
                            == (swatch.red, swatch.green, swatch.blue)
                };
                let shown = if index == 0 {
                    Rgba::new(236, 238, 242, 255)
                } else {
                    Rgba::new(swatch.red, swatch.green, swatch.blue, 255)
                };
                painter.fill_rounded_rect(
                    layout.rect(dot),
                    layout.radii(CornerRadii::all(10)),
                    shown,
                );
                painter.stroke_rounded_rect(
                    layout.rect(dot.expand(if chosen { 2 } else { 0 })),
                    layout.radii(CornerRadii::all(12)),
                    if chosen { 2 } else { 1 },
                    if chosen {
                        Rgba::new(255, 255, 255, 255)
                    } else {
                        Rgba::new(255, 255, 255, 70)
                    },
                );
            }
            for (index, (label, column, row)) in GLASS_SLIDERS.iter().enumerate() {
                let cell = display_cell(pane, *column, *row);
                if label.is_empty() {
                    painter.stroke_rounded_rect(
                        layout.rect(cell),
                        layout.radii(CornerRadii::all(cell.height / 2)),
                        1,
                        OUTLINE,
                    );
                    text(
                        painter,
                        layout,
                        font,
                        Point::new(cell.x + 48, cell.y + 13),
                        "Reset glass",
                        10,
                        INK,
                    );
                    continue;
                }
                draw_slider_row(
                    painter,
                    layout,
                    font,
                    cell,
                    display_track(cell),
                    label,
                    glass_slider_get(optics, index),
                );
            }
        }
        PAGE_SOUND => {
            draw_slider_row(
                painter,
                layout,
                font,
                slider_row(pane, 0),
                slider_track(pane, 0),
                "Volume",
                if state.muted { 0 } else { state.volume },
            );
            draw_toggle_row(
                painter,
                layout,
                font,
                toggle_rect(pane, below(SLIDER_ROW.height)),
                "Sound",
                !state.muted,
            );
            if crate::acp_mic::present() {
                draw_mic_test(painter, layout, font, pane);
            }
        }
        PAGE_KEYBOARD | PAGE_TIME => {
            if page == PAGE_TIME {
                draw_toggle_row(
                    painter,
                    layout,
                    font,
                    time_toggle(pane),
                    "Set time automatically",
                    crate::settings::ntp_enabled(),
                );
            }
            let rows = visible_rows(page, pane);
            let selected = list_selected(page);
            for slot in 0..rows {
                let index = state.settings_scroll + slot;
                if index >= list_len(page) {
                    break;
                }
                let row = list_row(pane, page, slot);
                if index == selected {
                    painter.fill_rounded_rect(
                        layout.rect(row),
                        layout.radii(CornerRadii::all(row.height / 2)),
                        Rgba::new(255, 255, 255, 40),
                    );
                }
                painter.stroke_rounded_rect(
                    layout.rect(row),
                    layout.radii(CornerRadii::all(row.height / 2)),
                    if index == state.settings_cursor { 2 } else { 1 },
                    if index == state.settings_cursor {
                        ACCENT
                    } else {
                        OUTLINE
                    },
                );
                text(
                    painter,
                    layout,
                    font,
                    Point::new(row.x + 14, row.y + 8),
                    list_label(page, index),
                    11,
                    INK,
                );
                if index == selected {
                    painter.fill_rounded_rect(
                        layout.rect(Rect::new(row.right() - 22, row.y + 10, 8, 8)),
                        layout.radii(CornerRadii::all(4)),
                        ON,
                    );
                }
            }
        }
        PAGE_POWER => {
            let mut charge = ClockBuffer::new();
            let battery = crate::battery::level(crate::time::monotonic_nanoseconds());
            crate::battery::describe(battery, &mut charge);
            let mut health = ClockBuffer::new();
            crate::battery::describe_health(battery, &mut health);
            draw_info_box(
                painter,
                layout,
                font,
                Rect::new(
                    pane.x + SETTING_ROW.width + 24,
                    pane.y,
                    INFO_BOX.width,
                    INFO_BOX.height * 2 / 3,
                ),
                &[
                    ("Battery", charge.as_str()),
                    ("Health", health.as_str()),
                    ("Saver", if state.battery_saver { "On" } else { "Off" }),
                ],
            );
            // Screen time: today's use, the app used most, and the daily limit.
            let mut today = ClockBuffer56::new();
            push_duration(&mut today, screen_time_total_ms());
            let mut most = ClockBuffer56::new();
            let top = SCREEN_TIME_APPS
                .iter()
                .map(|&(app, name)| {
                    (
                        SCREEN_TIME_MS[app as usize % SCREEN_TIME_MS.len()]
                            .load(core::sync::atomic::Ordering::Relaxed),
                        name,
                    )
                })
                .max_by_key(|&(used, _)| used)
                .filter(|&(used, _)| used >= 60_000);
            match top {
                Some((used, name)) => {
                    let _ = write!(most, "{name}, ");
                    push_duration(&mut most, used);
                }
                None => {
                    let _ = most.write_str("-");
                }
            }
            draw_info_box(
                painter,
                layout,
                font,
                Rect::new(
                    pane.x + SETTING_ROW.width + 24,
                    pane.y + 80,
                    INFO_BOX.width,
                    53,
                ),
                &[
                    ("Screen time", today.as_str()),
                    ("Most used", most.as_str()),
                ],
            );
            let limit_button = screen_limit_button(pane);
            painter.stroke_rounded_rect(
                layout.rect(limit_button),
                layout.radii(CornerRadii::all(limit_button.height / 2)),
                1,
                OUTLINE,
            );
            let mut limit_label = ClockBuffer56::new();
            match SCREEN_LIMIT_MINUTES.load(core::sync::atomic::Ordering::Relaxed) {
                0 => {
                    let _ = limit_label.write_str("Daily limit: off");
                }
                minutes => {
                    let _ = write!(limit_label, "Daily limit: {} h", minutes / 60);
                }
            }
            centered_text(
                painter,
                layout,
                font,
                limit_button,
                limit_label.as_str(),
                12,
                INK,
            );
            let off_button = screen_off_button(pane);
            painter.stroke_rounded_rect(
                layout.rect(off_button),
                layout.radii(CornerRadii::all(off_button.height / 2)),
                1,
                OUTLINE,
            );
            let mut off_label = ClockBuffer56::new();
            let choice = idle::CHOICES[state.idle.choice as usize % idle::CHOICES.len()].0;
            let _ = write!(off_label, "Screen off: {choice}");
            centered_text(
                painter,
                layout,
                font,
                off_button,
                off_label.as_str(),
                12,
                INK,
            );
            let heal_on = crate::heal::enabled();
            draw_toggle_row(
                painter,
                layout,
                font,
                heal_toggle(pane),
                "Self-heal",
                heal_on,
            );
            let mut copies = ClockBuffer56::new();
            match (heal_on, crate::heal::used_bytes()) {
                (false, _) => {
                    let _ = copies.write_str("Off");
                }
                _ if crate::heal::busy() => {
                    let _ = copies.write_str("Saving...");
                }
                (true, Some(bytes)) if bytes > 0 => push_size(&mut copies, bytes),
                (true, _) => {
                    let _ = copies.write_str("At next start");
                }
            }
            draw_info_box(
                painter,
                layout,
                font,
                heal_status(pane),
                &[("Copies", copies.as_str())],
            );
            for (index, label) in ["Lock", "Sleep", "Restart", "Shut down"].iter().enumerate() {
                let button = power_button(pane, index);
                painter.stroke_rounded_rect(
                    layout.rect(button),
                    layout.radii(CornerRadii::all(button.height / 2)),
                    1,
                    OUTLINE,
                );
                centered_text(painter, layout, font, button, label, 12, INK);
            }
        }
        PAGE_ACCOUNT => {
            draw_info_box(
                painter,
                layout,
                font,
                info_rect(pane, 0),
                &[
                    ("User name", state.username_str()),
                    ("Password", "Forgot it? Reset it at sign-in"),
                ],
            );
            for (index, label) in ["Lock now", "Change password", "Duress PIN"]
                .iter()
                .enumerate()
            {
                let button = account_button(pane, index);
                painter.stroke_rounded_rect(
                    layout.rect(button),
                    layout.radii(CornerRadii::all(button.height / 2)),
                    1,
                    OUTLINE,
                );
                centered_text(painter, layout, font, button, label, 12, INK);
            }
        }
        _ => {
            let cpu = crate::arch::CpuInfo::detect();
            let uptime_s = crate::time::monotonic_nanoseconds() / 1_000_000_000;
            let mut up = ClockBuffer::new();
            let _ = write!(
                up,
                "{}h {:02}m {:02}s",
                uptime_s / 3600,
                uptime_s / 60 % 60,
                uptime_s % 60
            );
            let (total, used) = crate::sysmon::memory();
            let mut memory = ClockBuffer::new();
            let gib = |bytes: u64| (bytes / (1 << 20) * 10 / 1024) as u32;
            let _ = write!(
                memory,
                "{}.{} of {}.{} GB",
                gib(used) / 10,
                gib(used) % 10,
                gib(total) / 10,
                gib(total) % 10
            );
            let processor = if cpu.brand().is_empty() {
                cpu.vendor()
            } else {
                cpu.brand()
            };
            draw_info_box(
                painter,
                layout,
                font,
                Rect::new(pane.x, pane.y, SLIDER_ROW.width, ABOUT_BOX),
                &[
                    ("System", "AerOS (x86-64, UEFI)"),
                    ("Processor", processor),
                    ("Memory", memory.as_str()),
                    ("Uptime", up.as_str()),
                    (
                        "Time zone",
                        crate::timezone::ZONES
                            [crate::rtc::timezone_index() % crate::timezone::ZONES.len()]
                        .name,
                    ),
                    ("Account", state.username_str()),
                ],
            );
            draw_hardware(
                painter,
                layout,
                font,
                Rect::new(pane.x, pane.y + ABOUT_BOX + 5, pane.width, ABOUT_BOX),
            );
            let (bytes, items) = cleanable(crate::time::monotonic_nanoseconds());
            let mut waste = ClockBuffer56::new();
            push_size(&mut waste, bytes);
            let _ = write!(waste, " in {items} item(s)");
            draw_info_box(
                painter,
                layout,
                font,
                cleanup_row(pane),
                &[("Trash and temp", waste.as_str())],
            );
            let button = cleanup_button(pane);
            painter.stroke_rounded_rect(
                layout.rect(button),
                layout.radii(CornerRadii::all(button.height / 2)),
                1,
                OUTLINE,
            );
            centered_text(painter, layout, font, button, "Clean up", 12, INK);
            draw_data_disk(painter, layout, font, pane);
            draw_drivers(painter, layout, font, pane);
        }
    }
    if entering < 1_000 {
        // Fades in from the window body as it rises into place.
        let cover = Rect::new(pane.x - 4, pane.y - 40, pane.width + 8, pane.height + 60);
        painter.fill_rounded_rect(
            layout.rect(cover),
            CornerRadii::all(0),
            Rgba::new(0, 0, 0, ((1_000 - entering) * 255 / 1_000) as u8),
        );
    }
}

pub(super) const WIFI_ROWS: usize = 6;
const WIFI_LIST_TOP: i32 = 49;
const WIFI_ROW_WIDTH: i32 = 360;

fn wifi_row(pane: Rect, slot: usize) -> Rect {
    Rect::new(
        pane.x,
        pane.y + WIFI_LIST_TOP + slot as i32 * (ROW + ROW_GAP),
        WIFI_ROW_WIDTH,
        ROW,
    )
}

fn wifi_forget_button(row: Rect) -> Rect {
    Rect::new(row.right() - 104, row.y + 4, 62, row.height - 8)
}

/// The saved password that would join `network`, if one fits it.
fn wifi_saved(network: &crate::mt7921::Network) -> Option<crate::wifi_known::Known> {
    let ssid = &network.ssid[..network.ssid_len.min(network.ssid.len())];
    let saved = crate::wifi_known::lookup(ssid)?;
    let fits = match network.security {
        crate::mt7921::Security::Open => saved.passphrase().is_empty(),
        crate::mt7921::Security::Wpa2 => saved.passphrase().len() >= 8,
        crate::mt7921::Security::Unsupported => false,
    };
    fits.then_some(saved)
}

fn wifi_joined(status: &crate::mt7921::Status, network: &crate::mt7921::Network) -> bool {
    status.link == crate::mt7921::Link::Connected
        && status.ssid_len == network.ssid_len
        && status.ssid == network.ssid
}

fn wifi_refresh_button(pane: Rect) -> Rect {
    Rect::new(pane.x + WIFI_ROW_WIDTH - 86, pane.y + 6, 86, 25)
}

fn wifi_field(pane: Rect) -> Rect {
    Rect::new(pane.x, pane.y + WIFI_LIST_TOP + 24, 280, 30)
}

fn wifi_reveal_button(pane: Rect) -> Rect {
    let field = wifi_field(pane);
    Rect::new(field.right() + 8, field.y + 2, 64, 26)
}

fn wifi_button(pane: Rect, index: usize) -> Rect {
    Rect::new(
        pane.x + index as i32 * 112,
        pane.y + WIFI_LIST_TOP + 68,
        100,
        30,
    )
}

impl DesktopState {
    /// Polls the card, follows the Wi-Fi switch, and refreshes the list.
    /// True when the screen should be redrawn.
    pub(super) fn wifi_tick(&mut self) -> bool {
        crate::mt7921::poll();
        crate::btusb::poll();
        let wanted = self.wifi && !self.airplane;
        if wanted != self.wifi_applied {
            self.wifi_applied = wanted;
            if wanted {
                let _ = crate::mt7921::scan();
            } else {
                self.wifi_choice = None;
                crate::mt7921::disconnect();
            }
        }
        let status = crate::mt7921::status();
        if self.wifi_choice.is_none() {
            let mut found = [crate::mt7921::Network::EMPTY; crate::mt7921::MAX_NETWORKS];
            let count = crate::mt7921::networks(&mut found).min(WIFI_ROWS);
            self.wifi_rows[..count].copy_from_slice(&found[..count]);
            self.wifi_row_count = if wanted { count } else { 0 };
        }
        let mut signature = status.link as u64
            ^ (u64::from(status.scanning) << 4)
            ^ ((status.message.as_ptr() as u64) << 8)
            ^ ((self.wifi_row_count as u64) << 40)
            ^ (u64::from(crate::net::is_ready()) << 48);
        for (index, network) in self.wifi_rows[..self.wifi_row_count].iter().enumerate() {
            signature = signature.rotate_left(7)
                ^ u64::from(network.ssid[0])
                ^ (u64::from(network.bars()) << 8)
                ^ ((index as u64) << 12);
        }
        let changed = signature != self.wifi_signature;
        self.wifi_signature = signature;
        let visible = (self.app == DesktopApp::Settings && self.settings_page == PAGE_NETWORK)
            || self.overlay == Overlay::Quick;
        let mut devices = [crate::btusb::Device::EMPTY; BT_ROWS];
        let bt = (crate::btusb::devices(&mut devices) as u64
            | (u64::from(crate::btusb::scanning()) << 32))
            ^ crate::btusb::link_signature() << 40;
        let bt_changed = BT_SIGNATURE.swap(bt, Ordering::Relaxed) != bt;
        let bt_visible = self.app == DesktopApp::Settings && self.settings_page == PAGE_BLUETOOTH;
        (changed && visible) || (bt_changed && bt_visible)
    }

    /// Joins a network this machine has joined before, without being asked:
    /// looks for one in the scan results (scanning now and then while there
    /// is none) and queues the connection with its saved password. Joining
    /// takes a few seconds in which nothing else moves, so it waits for a
    /// pause in the input (`idle_ns`), though not forever; after a few failed
    /// attempts it leaves the choice to the user.
    pub(super) fn wifi_auto(&mut self, now: u64, idle_ns: u64) {
        const RESCAN_NS: u64 = 20_000_000_000;
        const RETRY_NS: u64 = 30_000_000_000;
        const PAUSE_NS: u64 = 1_500_000_000;
        const PATIENCE_NS: u64 = 15_000_000_000;
        const ATTEMPTS: u8 = 3;
        let status = crate::mt7921::status();
        let wanted = self.wifi && !self.airplane && self.wifi_applied;
        if !wanted
            || status.link != crate::mt7921::Link::Idle
            || status.scanning
            || self.wifi_choice.is_some()
            || self.wifi_pending
            || self.wifi_auto_failures >= ATTEMPTS
            || now < self.wifi_auto_next_ns
            || !crate::wifi_known::any()
        {
            self.wifi_auto_ready_ns = 0;
            return;
        }
        let mut found = [crate::mt7921::Network::EMPTY; crate::mt7921::MAX_NETWORKS];
        let count = crate::mt7921::networks(&mut found);
        let known = found[..count]
            .iter()
            .find_map(|network| Some((*network, wifi_saved(network)?)));
        let Some((network, saved)) = known else {
            let _ = crate::mt7921::scan();
            self.wifi_auto_next_ns = now + RESCAN_NS;
            self.wifi_auto_ready_ns = 0;
            return;
        };
        if self.wifi_auto_ready_ns == 0 {
            self.wifi_auto_ready_ns = now;
        }
        if idle_ns < PAUSE_NS && now.saturating_sub(self.wifi_auto_ready_ns) < PATIENCE_NS {
            return;
        }
        let passphrase = saved.passphrase();
        self.wifi_password.fill(0);
        self.wifi_password[..passphrase.len()].copy_from_slice(passphrase);
        self.wifi_password_len = passphrase.len();
        self.wifi_choice = Some(network);
        self.wifi_pending = true;
        self.wifi_auto_attempt = true;
        self.wifi_auto_ready_ns = 0;
        self.wifi_auto_next_ns = now + RETRY_NS;
    }

    /// Warns once at 10% and once at 5% while the battery runs down; at 5%
    /// it also turns on battery saver and saves open work.
    pub(super) fn battery_tick(&mut self, now: u64) {
        use core::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
        static HEALTH_WARNED: AtomicBool = AtomicBool::new(false);
        static SLOW_READINGS: AtomicU8 = AtomicU8::new(0);
        let Some(level) = crate::battery::level(now) else {
            return;
        };
        // Once a session: a battery that holds under half its first charge.
        if let Some(health) = level.health
            && health < 50
            && !HEALTH_WARNED.swap(true, Relaxed)
        {
            let mut body = ClockBuffer56::new();
            let _ = write!(body, "It holds {health}% of its first charge.");
            crate::notify::push(1, "Battery health is low", body.as_str());
        }
        // Charging under 15 W on three readings in a row (they are 30 s
        // apart) while not nearly full: the charger or cable is probably
        // weak. Said once per plug-in.
        match level.charge_mw {
            Some(power) if level.charging && level.percent < 90 && power < 15_000 => {
                let readings = SLOW_READINGS.load(Relaxed);
                if readings < 3 {
                    SLOW_READINGS.store(readings + 1, Relaxed);
                    if readings + 1 == 3 {
                        let mut body = ClockBuffer56::new();
                        let _ = write!(
                            body,
                            "Only {} W. The charger or cable may be weak.",
                            power / 1000
                        );
                        crate::notify::push(1, "Charging slowly", body.as_str());
                    }
                }
            }
            _ if !level.charging => SLOW_READINGS.store(0, Relaxed),
            _ => {}
        }
        if level.charging || level.percent > 15 {
            self.battery_warned = 100;
            return;
        }
        let mut body = ClockBuffer56::new();
        if level.percent <= 5 && self.battery_warned > 5 {
            self.battery_warned = 5;
            if !self.battery_saver {
                self.set_battery_saver(true);
            }
            self.notes_autosave();
            self.prefs_flush();
            let _ = write!(body, "{}% left. Plug in now.", level.percent);
            crate::notify::push(0, "Battery very low", body.as_str());
        } else if level.percent <= 10 && self.battery_warned > 10 {
            self.battery_warned = 10;
            let _ = write!(body, "{}% left. Plug in your charger soon.", level.percent);
            crate::notify::push(0, "Battery low", body.as_str());
        }
    }

    fn current_prefs(&self) -> crate::settings::Prefs {
        crate::settings::Prefs {
            volume: self.volume,
            muted: self.muted,
            brightness: self.brightness,
            wifi: self.wifi,
            bluetooth: self.bluetooth,
            airplane: self.airplane,
            battery_saver: self.battery_saver,
            adblock_off: self.adblock_off,
            live_wallpaper: super::wallpaper::live_enabled(),
            screen_off: self.idle.choice,
            files_sort: self.files_sort as u8,
        }
    }

    /// Puts back the sound, brightness and switches of the last session.
    #[cfg_attr(feature = "boot-test", allow(dead_code))]
    pub(super) fn apply_saved_prefs(&mut self) {
        let Some(prefs) = crate::settings::prefs() else {
            return;
        };
        self.volume = prefs.volume;
        self.volume_prev = prefs.volume;
        self.muted = prefs.muted;
        self.apply_volume();
        self.brightness = prefs.brightness;
        self.brightness_prev = prefs.brightness;
        crate::framebuffer::set_brightness(prefs.brightness);
        self.wifi = prefs.wifi;
        self.bluetooth = prefs.bluetooth;
        self.airplane = prefs.airplane;
        self.adblock_off = prefs.adblock_off;
        self.idle.choice = prefs.screen_off.min(idle::CHOICES.len() as u8 - 1);
        self.files_sort = SortBy::from_saved(prefs.files_sort);
        super::wallpaper::set_live_enabled(prefs.live_wallpaper);
        if prefs.battery_saver {
            self.set_battery_saver(true);
        }
        self.prefs_saved = Some(prefs);
        serial::format(format_args!(
            "AEROS_PREFS restored=true volume={} muted={} brightness={} wifi={} bluetooth={} airplane={} battery_saver={}\n",
            prefs.volume,
            prefs.muted,
            prefs.brightness,
            prefs.wifi,
            prefs.bluetooth,
            prefs.airplane,
            prefs.battery_saver
        ));
    }

    /// Writes the preferences once a change has stood for a moment (a slider
    /// being dragged changes many times a second).
    pub(super) fn prefs_tick(&mut self, now: u64) {
        const SETTLE_NS: u64 = 1_500_000_000;
        if !self.persist_account || self.screen != Screen::Desktop {
            return;
        }
        let current = self.current_prefs();
        if self.prefs_saved == Some(current) {
            self.prefs_pending = None;
        } else if self.prefs_pending != Some(current) {
            self.prefs_pending = Some(current);
            self.prefs_changed_ns = now;
        } else if now.saturating_sub(self.prefs_changed_ns) >= SETTLE_NS {
            self.prefs_flush();
        }
    }

    /// Writes the preferences now if they differ from what is on disk.
    pub(super) fn prefs_flush(&mut self) {
        if !self.persist_account || self.screen != Screen::Desktop {
            return;
        }
        let current = self.current_prefs();
        if self.prefs_saved != Some(current) {
            let saved = crate::settings::set_prefs(current);
            if saved {
                self.prefs_saved = Some(current);
            }
            serial::format(format_args!(
                "AEROS_PREFS saved={saved} volume={} brightness={}\n",
                current.volume, current.brightness
            ));
        }
        self.prefs_pending = None;
    }

    /// Runs a connection the user asked for, after the "Connecting" frame is shown.
    pub(super) fn wifi_run_pending(&mut self) -> bool {
        if !self.wifi_pending {
            return false;
        }
        self.wifi_pending = false;
        let Some(network) = self.wifi_choice.take() else {
            return true;
        };
        let password =
            core::str::from_utf8(&self.wifi_password[..self.wifi_password_len]).unwrap_or("");
        let joined = crate::mt7921::connect(&network, password).is_ok();
        let automatic = core::mem::take(&mut self.wifi_auto_attempt);
        if joined {
            self.wifi_auto_failures = 0;
            if self.persist_account {
                let ssid = &network.ssid[..network.ssid_len.min(network.ssid.len())];
                crate::wifi_known::remember(ssid, password.as_bytes());
            }
        } else if automatic {
            self.wifi_auto_failures = self.wifi_auto_failures.saturating_add(1);
        }
        self.wifi_password.fill(0);
        self.wifi_password_len = 0;
        self.wifi_reveal = false;
        true
    }

    pub(super) fn wifi_pick(&mut self, network: crate::mt7921::Network) {
        let status = crate::mt7921::status();
        if wifi_joined(&status, &network) {
            crate::mt7921::disconnect();
            // Left on purpose: not joined again behind the user's back.
            self.wifi_auto_failures = u8::MAX;
            return;
        }
        self.wifi_choice = Some(network);
        self.wifi_password.fill(0);
        self.wifi_password_len = 0;
        if let Some(saved) = wifi_saved(&network) {
            let passphrase = saved.passphrase();
            self.wifi_password[..passphrase.len()].copy_from_slice(passphrase);
            self.wifi_password_len = passphrase.len();
            self.wifi_pending = true;
        } else if network.security != crate::mt7921::Security::Wpa2 {
            self.wifi_pending = true;
        }
    }

    fn wifi_click(&mut self, pane: Rect, point: Point) -> Option<DesktopAction> {
        if toggle_rect(pane, 0).contains(point) {
            self.wifi = !self.wifi;
            if self.wifi {
                self.airplane = false;
            }
            return Some(DesktopAction::Redraw);
        }
        if let Some(network) = self.wifi_choice {
            if network.security != crate::mt7921::Security::Wpa2 || self.wifi_pending {
                return None;
            }
            if wifi_reveal_button(pane).contains(point) {
                self.wifi_reveal = !self.wifi_reveal;
            } else if wifi_button(pane, 0).contains(point) {
                self.wifi_pending = self.wifi_password_len >= 8;
            } else if wifi_button(pane, 1).contains(point) {
                self.wifi_choice = None;
            } else {
                return None;
            }
            return Some(DesktopAction::Redraw);
        }
        if !self.wifi || self.airplane {
            return None;
        }
        if wifi_refresh_button(pane).contains(point) {
            let _ = crate::mt7921::scan();
            return Some(DesktopAction::Redraw);
        }
        let status = crate::mt7921::status();
        for slot in 0..self.wifi_row_count {
            let row = wifi_row(pane, slot);
            if row.contains(point) {
                let network = self.wifi_rows[slot];
                if !wifi_joined(&status, &network)
                    && wifi_forget_button(row).contains(point)
                    && wifi_saved(&network).is_some()
                {
                    let ssid = &network.ssid[..network.ssid_len.min(network.ssid.len())];
                    crate::wifi_known::forget(ssid);
                    return Some(DesktopAction::Redraw);
                }
                self.wifi_pick(network);
                return Some(DesktopAction::Redraw);
            }
        }
        None
    }

    fn wifi_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.wifi_pending {
            return Some(DesktopAction::Idle);
        }
        match key {
            DesktopKey::Escape => self.wifi_choice = None,
            DesktopKey::Activate => self.wifi_pending = self.wifi_password_len >= 8,
            DesktopKey::Backspace => {
                self.wifi_password_len = self.wifi_password_len.saturating_sub(1)
            }
            DesktopKey::Character(ch) if (' '..='~').contains(&ch) => {
                if self.wifi_password_len < 63 {
                    self.wifi_password[self.wifi_password_len] = ch as u8;
                    self.wifi_password_len += 1;
                }
            }
            _ => return Some(DesktopAction::Idle),
        }
        Some(DesktopAction::Redraw)
    }
}

const BT_ROWS: usize = 32;
static BT_SIGNATURE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How many named devices fit in the list (the rest are only counted).
fn bluetooth_rows(pane: Rect, devices: &[crate::btusb::Device]) -> usize {
    let named = devices.iter().filter(|device| device.name_len > 0).count();
    let unnamed = devices.len() - named;
    let room = ((pane.height - WIFI_LIST_TOP) / (ROW + ROW_GAP)).max(1) as usize
        - usize::from(unnamed > 0);
    named.min(room)
}

fn bluetooth_row_at(pane: Rect, point: Point) -> Option<crate::btusb::Device> {
    let mut devices = [crate::btusb::Device::EMPTY; BT_ROWS];
    let count = crate::btusb::devices(&mut devices);
    let shown = bluetooth_rows(pane, &devices[..count]);
    (0..shown)
        .find(|&slot| wifi_row(pane, slot).contains(point))
        .map(|slot| devices[slot])
}

/// Settings > Bluetooth: what the last scan heard, named devices first.
/// Unnamed ones (earbuds in their case, trackers, beacons) are only counted.
/// Clicking a keyboard or mouse pairs it.
fn draw_bluetooth(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, pane: Rect) {
    if !crate::btusb::present() {
        text(
            painter,
            layout,
            font,
            Point::new(pane.x, pane.y + 10),
            "No Bluetooth adapter found.",
            11,
            INK_SOFT,
        );
        return;
    }
    let scanning = crate::btusb::scanning();
    draw_button(
        painter,
        layout,
        font,
        wifi_refresh_button(pane),
        if scanning { "Looking..." } else { "Refresh" },
        false,
    );
    let mut line = [0u8; 96];
    let used = crate::btusb::link_line(&mut line);
    let header = match core::str::from_utf8(&line[..used]) {
        Ok(status) if !status.is_empty() => status,
        _ => "Click a keyboard or mouse to pair it.",
    };
    text(
        painter,
        layout,
        font,
        Point::new(pane.x, pane.y + 12),
        header,
        10,
        INK_SOFT,
    );
    let mut devices = [crate::btusb::Device::EMPTY; BT_ROWS];
    let count = crate::btusb::devices(&mut devices);
    let named = devices[..count]
        .iter()
        .filter(|device| device.name_len > 0)
        .count();
    let unnamed = count - named;
    let arriving = motion::entrance(
        motion::tween_key(12, 1),
        count as i32,
        crate::time::monotonic_nanoseconds(),
    );
    let shown_rows = bluetooth_rows(pane, &devices[..count]);
    for (slot, device) in devices[..shown_rows].iter().enumerate() {
        let shown = motion::stagger(arriving, slot);
        if shown == 0 {
            continue;
        }
        let mut row = wifi_row(pane, slot);
        row.x += (1_000 - shown) * 16 / 1_000;
        painter.stroke_rounded_rect(
            layout.rect(row),
            layout.radii(CornerRadii::all(row.height / 2)),
            1,
            OUTLINE,
        );
        text(
            painter,
            layout,
            font,
            Point::new(row.x + 14, row.y + 8),
            device.name(),
            11,
            INK,
        );
        text(
            painter,
            layout,
            font,
            Point::new(row.right() - 200, row.y + 9),
            crate::btusb::link_status(device.address).unwrap_or(
                if crate::btusb::paired(device.address) {
                    "Paired"
                } else {
                    match device.kind {
                        1 => "Keyboard",
                        2 => "Mouse",
                        3 => "Input device",
                        _ if device.low_energy => "Bluetooth LE",
                        _ => "Bluetooth",
                    }
                },
            ),
            9,
            INK_SOFT,
        );
        let bars = match device.rssi {
            -65..=0 => 3,
            -80..=-66 => 2,
            _ => 1,
        };
        draw_signal(
            painter,
            layout,
            Point::new(row.right() - 30, row.y + 7),
            bars,
        );
    }
    let below = shown_rows;
    let mut note = ClockBuffer56::new();
    let message = if count == 0 {
        if scanning {
            "Looking for devices..."
        } else {
            "Nothing found. Try Refresh."
        }
    } else if unnamed > 0 {
        let _ = write!(note, "{} more without a name nearby", unnamed,);
        note.as_str()
    } else {
        ""
    };
    text(
        painter,
        layout,
        font,
        Point::new(pane.x + 4, wifi_row(pane, below).y + 8),
        message,
        10,
        INK_SOFT,
    );
}

fn draw_signal(painter: &mut Painter<'_>, layout: Layout, at: Point, bars: u8) {
    for bar in 0..3u8 {
        let height = 5 + bar as i32 * 4;
        let rect = Rect::new(at.x + bar as i32 * 6, at.y + 13 - height, 4, height);
        painter.fill_rounded_rect(
            layout.rect(rect),
            layout.radii(CornerRadii::all(1)),
            if bar < bars {
                Rgba::new(245, 245, 245, 255)
            } else {
                Rgba::new(110, 110, 110, 255)
            },
        );
    }
}

fn draw_button(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    label: &str,
    filled: bool,
) {
    let radii = layout.radii(CornerRadii::all(bounds.height / 2));
    if filled {
        painter.fill_rounded_rect(layout.rect(bounds), radii, ACCENT);
    } else {
        painter.stroke_rounded_rect(layout.rect(bounds), radii, 1, OUTLINE);
    }
    centered_text(painter, layout, font, bounds, label, 11, INK);
}

fn wifi_status_line(state: &DesktopState, on: bool, line: &mut ClockBuffer) {
    use crate::mt7921::Link;
    let status = crate::mt7921::status();
    if !on {
        let _ = write!(line, "Wi-Fi is off");
    } else if state.wifi_pending || status.link == Link::Connecting {
        let _ = write!(line, "Connecting...");
    } else if status.link == Link::Connected && crate::net::is_ready() {
        let ip = crate::net::local_address();
        let _ = write!(line, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    } else if !status.message.is_empty() {
        let _ = write!(line, "{}", status.message);
    } else if status.scanning {
        let _ = write!(line, "Looking for networks...");
    }
}

fn draw_wifi(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    pane: Rect,
) {
    use crate::mt7921::Security;
    let on = state.wifi && !state.airplane;
    draw_toggle_row(painter, layout, font, toggle_rect(pane, 0), "Wi-Fi", on);
    let mut line = ClockBuffer::new();
    wifi_status_line(state, on, &mut line);
    text(
        painter,
        layout,
        font,
        Point::new(pane.x + SETTING_ROW.width + 12, pane.y + 13),
        line.as_str(),
        10,
        INK_SOFT,
    );
    if !on {
        return;
    }
    let status = crate::mt7921::status();
    if let Some(network) = state.wifi_choice {
        if network.security != Security::Wpa2 || state.wifi_pending {
            return;
        }
        let mut prompt = ClockBuffer::new();
        let _ = write!(prompt, "Password for {}", network.name());
        text(
            painter,
            layout,
            font,
            Point::new(pane.x, pane.y + WIFI_LIST_TOP + 4),
            prompt.as_str(),
            11,
            INK,
        );
        let field = wifi_field(pane);
        painter.stroke_rounded_rect(
            layout.rect(field),
            layout.radii(CornerRadii::all(field.height / 2)),
            2,
            ACCENT,
        );
        let len = state.wifi_password_len;
        let mut shown = [b'*'; 64];
        if state.wifi_reveal {
            shown[..len].copy_from_slice(&state.wifi_password[..len]);
        }
        let mut typed = ClockBuffer::new();
        let _ = write!(
            typed,
            "{}_",
            core::str::from_utf8(&shown[..len]).unwrap_or("")
        );
        text(
            painter,
            layout,
            font,
            Point::new(field.x + 14, field.y + 9),
            typed.as_str(),
            11,
            INK,
        );
        let reveal = if state.wifi_reveal { "Hide" } else { "Show" };
        draw_button(
            painter,
            layout,
            font,
            wifi_reveal_button(pane),
            reveal,
            false,
        );
        draw_button(
            painter,
            layout,
            font,
            wifi_button(pane, 0),
            "Connect",
            len >= 8,
        );
        draw_button(painter, layout, font, wifi_button(pane, 1), "Cancel", false);
        return;
    }
    let refresh = if status.scanning {
        "Looking..."
    } else {
        "Refresh"
    };
    draw_button(
        painter,
        layout,
        font,
        wifi_refresh_button(pane),
        refresh,
        false,
    );
    if state.wifi_row_count == 0 {
        let empty = if status.scanning {
            "Looking for networks..."
        } else {
            "No networks found. Try Refresh."
        };
        text(
            painter,
            layout,
            font,
            Point::new(pane.x, pane.y + WIFI_LIST_TOP + 8),
            empty,
            11,
            INK_SOFT,
        );
    }
    // Found networks cascade in as a scan delivers them.
    let arriving = motion::entrance(
        motion::tween_key(12, 0),
        state.wifi_row_count as i32,
        crate::time::monotonic_nanoseconds(),
    );
    for (slot, network) in state.wifi_rows[..state.wifi_row_count].iter().enumerate() {
        let shown = motion::stagger(arriving, slot);
        if shown == 0 {
            continue;
        }
        let mut row = wifi_row(pane, slot);
        row.x += (1_000 - shown) * 16 / 1_000;
        let radii = layout.radii(CornerRadii::all(row.height / 2));
        let joined = wifi_joined(&status, network);
        let saved = !joined && wifi_saved(network).is_some();
        if joined {
            painter.fill_rounded_rect(layout.rect(row), radii, Rgba::new(255, 255, 255, 40));
        }
        painter.stroke_rounded_rect(
            layout.rect(row),
            radii,
            1,
            if joined { ACCENT } else { OUTLINE },
        );
        text(
            painter,
            layout,
            font,
            Point::new(row.x + 14, row.y + 8),
            network.name(),
            11,
            INK,
        );
        let note = match (joined, network.security) {
            (true, _) => "Connected - click to disconnect",
            _ if saved => "Saved",
            (false, Security::Wpa2) => "Password",
            (false, Security::Open) => "Open",
            (false, Security::Unsupported) => "Not supported yet",
        };
        text(
            painter,
            layout,
            font,
            Point::new(row.right() - 200, row.y + 9),
            note,
            9,
            INK_SOFT,
        );
        if saved {
            draw_button(
                painter,
                layout,
                font,
                wifi_forget_button(row),
                "Forget",
                false,
            );
        }
        draw_signal(
            painter,
            layout,
            Point::new(row.right() - 30, row.y + 7),
            network.bars(),
        );
    }
}

/// What AerOS found and how it is doing: a quick hardware check.
fn draw_hardware(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, bounds: Rect) {
    let mut graphics = ClockBuffer56::new();
    #[cfg(feature = "linux-drivers")]
    let mode = crate::linux::display_mode();
    #[cfg(not(feature = "linux-drivers"))]
    let mode: Option<(u32, u32)> = None;
    match mode {
        Some((width, height)) => {
            let _ = write!(graphics, "Radeon (amdgpu), {width}x{height}");
        }
        None => {
            let _ = graphics.write_str("Firmware screen (no GPU driver)");
        }
    }
    let mut storage = ClockBuffer56::new();
    let nvme = crate::nvme::sectors() * crate::nvme::sector_bytes() as u64;
    if nvme > 0 {
        let _ = write!(storage, "NVMe SSD, {} GB", nvme / 1_000_000_000);
    } else if crate::ahci::disk_count() > 0 {
        let _ = write!(storage, "{} SATA disk(s)", crate::ahci::disk_count());
    } else {
        let _ = storage.write_str("No internal disk found");
    }
    let usb = crate::xhci::storage_sectors();
    if usb > 0 {
        let _ = write!(storage, ", USB drive {} GB", usb * 512 / 1_000_000_000);
    }
    let wifi = if crate::mt7921::present() {
        "MediaTek MT7921 / MT7961"
    } else {
        "No supported card found"
    };
    let mut battery = ClockBuffer56::new();
    match crate::battery::level(crate::time::monotonic_nanoseconds()) {
        Some(level) => {
            let _ = write!(battery, "{}%", level.percent);
            if let Some(health) = level.health {
                let _ = write!(battery, ", health {health}%");
            }
            if let Some(cycles) = level.cycles {
                let _ = write!(battery, ", {cycles} cycles");
            }
            if health_warning(level.health) {
                let _ = battery.write_str(" (worn)");
            }
        }
        None => {
            let _ = battery.write_str("None (desktop power)");
        }
    }
    let mut linux = ClockBuffer56::new();
    if crate::svm::linux_ready() {
        let _ = write!(
            linux,
            "{} cores, {} MB",
            crate::svm::linux_vcpu_count(),
            crate::svm::linux_memory_bytes() / (1024 * 1024)
        );
    } else {
        let _ = linux.write_str("Not started");
    }
    let mut input = ClockBuffer56::new();
    let _ = write!(
        input,
        "Touchscreen {}, {} USB input device(s)",
        crate::i2c_touch::status(),
        crate::xhci::input_devices()
    );
    draw_info_box(
        painter,
        layout,
        font,
        bounds,
        &[
            ("Graphics", graphics.as_str()),
            ("Storage", storage.as_str()),
            ("Wi-Fi", wifi),
            ("Battery", battery.as_str()),
            ("Input", input.as_str()),
            ("Linux", linux.as_str()),
        ],
    );
}

fn health_warning(health: Option<u8>) -> bool {
    health.is_some_and(|health| health < 50)
}
