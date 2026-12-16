use super::*;

// Sizes from the Figma switcher (scaled to the 752-unit design width).
const CARD_WIDTH: i32 = 207;
const CARD_HEIGHT: i32 = 186;
const GAP: i32 = 70;
const PADDING: i32 = 50;
const TOP: i32 = 64;
const BOTTOM: i32 = 33;
const MAX_APPS: usize = 8;

const ALL_APPS: [DesktopApp; MAX_APPS] = [
    DesktopApp::Terminal,
    DesktopApp::Files,
    DesktopApp::Browser,
    DesktopApp::Notes,
    DesktopApp::Settings,
    DesktopApp::Store,
    DesktopApp::Trash,
    DesktopApp::Linux,
];

fn app_bit(app: DesktopApp) -> u16 {
    1 << (app as u8)
}

/// What Alt+Tab can switch to: an AerOS app, or a Linux app's window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SwitchItem {
    App(DesktopApp),
    Linux(u32),
}

const MAX_ITEMS: usize = MAX_APPS + 8;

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
        DesktopApp::Terminal => "Terminal",
        DesktopApp::Files => "Files",
        DesktopApp::Browser => "Browser",
        DesktopApp::Notes => "Notes",
        DesktopApp::Settings => "Settings",
        DesktopApp::Store => "Store",
        DesktopApp::Trash => "Trash",
        DesktopApp::Linux => "Linux",
        DesktopApp::Photos => "Photos",
        DesktopApp::None => "",
    }
}

/// The dock icon art an app uses, when it has one.
fn app_icon(app: DesktopApp) -> Option<usize> {
    match app {
        DesktopApp::Terminal => Some(1),
        DesktopApp::Files => Some(3),
        DesktopApp::Browser => Some(4),
        DesktopApp::Notes => Some(5),
        DesktopApp::Trash => Some(6),
        DesktopApp::Store => Some(8),
        DesktopApp::Linux => Some(9),
        _ => None,
    }
}

impl DesktopState {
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
    fn switch_list(&self) -> ([SwitchItem; MAX_ITEMS], usize) {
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
                self.set_overlay(Overlay::None);
                // The AerOS window in front steps behind the Linux one.
                let front = self.app;
                if front != DesktopApp::None {
                    self.push_behind(front);
                    self.set_app(DesktopApp::None);
                }
                self.seamless.restore_window(id);
                self.seamless.raise(id);
                self.seamless.focus = id;
                crate::svm::linux_command(2, [id, 0, 0, 0], b"");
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
    Rect::new((DESIGN_WIDTH - width) / 2, 58, width, height)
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
    state: &DesktopState,
    now: u64,
) {
    if !state.switcher_open {
        return;
    }
    let (list, count) = state.switch_list();
    if count == 0 {
        return;
    }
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
    painter.fill_rounded_rect(
        layout.rect(panel),
        layout.radii(CornerRadii::all(70.min(panel.height / 2))),
        Rgba::new(0, 0, 0, 51),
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
        let card = switcher_card(full, index, count).expand(swell * 5 / 1_000);
        text(
            painter,
            layout,
            font,
            Point::new(card.x + 8, card.y - 26),
            title,
            19,
            Color::rgb(255, 255, 255),
        );
        painter.fill_rounded_rect(
            layout.rect(card),
            layout.radii(CornerRadii::all(card.width / 5)),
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
    // The indicator glides under the chosen card.
    let chosen = switcher_card(full, state.switcher_index.min(count - 1), count);
    let target = layout.rect(Rect::new(
        chosen.x + chosen.width / 2 - 11,
        chosen.bottom() + 13,
        22,
        7,
    ));
    let x = motion::tween(motion::tween_key(14, 99), target.x, motion::QUICK, now);
    let pill = Rect::new(x, target.y, target.width, target.height);
    painter.fill_rounded_rect(
        pill,
        layout.radii(CornerRadii::all(3)),
        Rgba::opaque(0, 0, 0),
    );
    painter.fill_rounded_rect(
        pill.expand(-layout.scale.logical(1).max(1)),
        layout.radii(CornerRadii::all(3)),
        Rgba::opaque(0xd9, 0xd9, 0xd9),
    );
}
