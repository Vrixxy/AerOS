//! The permission prompt: a glass card in the middle of the screen asking
//! whether something may happen, "Don't Allow" first. One at a time; while it
//! is up nothing else gets keys or clicks, and only its buttons answer it.

use super::*;

type Line = crate::shell::Text<96>;
type Detail = crate::shell::Text<200>;

/// Who is asking, for the icon.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asker {
    Aero,
    /// An app by its icon (see `draw_icon`).
    App(usize),
}

/// What happens once it is allowed.
#[derive(Clone, Copy)]
pub(super) enum Allowed {
    Power(shellui::PowerAction),
    AeroOpen(aero::Found),
    /// Let Aero see the screen, now and for the rest of this session.
    AeroLook,
    /// Erase everything Aero remembers.
    AeroForget,
    /// Install the app Linux offers under this number (a download).
    Install(u32),
    /// Look this up on the web, now and for the rest of this session.
    AeroSearch(crate::shell::Text<{ crate::brain::ACTION_MAX }>),
}

#[derive(Clone, Copy)]
pub(super) struct Permission {
    asker: Asker,
    title: Line,
    detail: Detail,
    then: Allowed,
    at_ns: u64,
    /// 0 = Don't Allow, 1 = Allow.
    focus: u8,
}

#[cfg(feature = "aero-probe")]
impl Permission {
    pub(super) fn is_look(&self) -> bool {
        matches!(self.then, Allowed::AeroLook)
    }

    pub(super) fn age(&self, now: u64) -> u64 {
        now.saturating_sub(self.at_ns)
    }
}

/// Keys and clicks this soon after the prompt appears were meant for what was
/// there before, so they don't answer it.
const DEAF_NS: u64 = 500_000_000;
const OPEN_NS: u64 = 240_000_000;

// The design is drawn 1560 wide; this screen is 752.
const CARD_WIDTH: i32 = 268;
const CARD_HEIGHT: i32 = 140;
const CARD: Rect = Rect::new(
    (DESIGN_WIDTH - CARD_WIDTH) / 2,
    114,
    CARD_WIDTH,
    CARD_HEIGHT,
);
const CARD_RADIUS: i32 = 33;
const ICON: Rect = Rect::new(CARD.x + 20, CARD.y + 18, 44, 44);
const BADGE: Rect = Rect::new(ICON.x + 30, ICON.y + 31, 17, 17);
const TEXT_X: i32 = CARD.x + 86;
const TEXT_WIDTH: i32 = CARD_WIDTH - 86 - 18;
const BUTTON_WIDTH: i32 = 83;
const BUTTON_HEIGHT: i32 = 33;
const BUTTON_Y: i32 = CARD.y + 90;
const DENY: Rect = Rect::new(CARD.x + 25, BUTTON_Y, BUTTON_WIDTH, BUTTON_HEIGHT);
const ALLOW: Rect = Rect::new(
    CARD.x + CARD_WIDTH - 25 - BUTTON_WIDTH,
    BUTTON_Y,
    BUTTON_WIDTH,
    BUTTON_HEIGHT,
);

/// The design's glass in AerOS's units: light -45 degrees 80%, refraction 80,
/// depth 100, dispersion 50, frost 100, splay 0. The buttons have depth 20.
const CARD_GLASS: crate::aerui::GlassOptics = crate::aerui::GlassOptics {
    depth: 16,
    refraction: 180,
    splay: 1,
    dispersion: 30,
    frost: 100,
    light_angle: 135,
    light: 80,
    tint: Rgba::new(0, 0, 0, 0),
    adaptive: true,
};
const BUTTON_GLASS: crate::aerui::GlassOptics = crate::aerui::GlassOptics {
    depth: 3,
    ..CARD_GLASS
};

/// assets/permission/stop.svg, drawn by tools/make-permission-badge.py.
const BADGE_ART: &[u8] = include_bytes!("../../assets/permission/stop.rgba");
const BADGE_SIZE: usize = 112;

impl DesktopState {
    /// Puts the prompt up (over an older one, which then counts as refused).
    pub(super) fn ask_permission(
        &mut self,
        asker: Asker,
        title: core::fmt::Arguments<'_>,
        detail: core::fmt::Arguments<'_>,
        then: Allowed,
    ) {
        let now = crate::time::monotonic_nanoseconds();
        let mut prompt = Permission {
            asker,
            title: Line::new(),
            detail: Detail::new(),
            then,
            at_ns: now,
            focus: 0,
        };
        let _ = prompt.title.write_fmt(title);
        let _ = prompt.detail.write_fmt(detail);
        self.permission = Some(prompt);
        #[cfg(feature = "aero-probe")]
        serial::line("AEROS_PERMISSION_ASKED");
        self.set_overlay(Overlay::None);
        self.motion_until_ns = self.motion_until_ns.max(now + OPEN_NS + 100_000_000);
    }

    pub(super) fn permission_key(&mut self, key: DesktopKey, now: u64) -> Option<DesktopAction> {
        let prompt = self.permission.as_mut()?;
        match key {
            DesktopKey::Left | DesktopKey::Right | DesktopKey::Tab => prompt.focus ^= 1,
            DesktopKey::Escape => self.permission_refused(now),
            DesktopKey::Activate => {
                let allow = prompt.focus == 1;
                self.permission_answer(allow, now);
            }
            _ => {}
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn permission_click(&mut self, point: Point, now: u64) -> Option<DesktopAction> {
        self.permission.as_ref()?;
        if DENY.contains(point) {
            self.permission_answer(false, now);
        } else if ALLOW.contains(point) {
            self.permission_answer(true, now);
        }
        Some(DesktopAction::Redraw)
    }

    fn permission_refused(&mut self, now: u64) {
        let refused = self.permission.take();
        if let Some(Allowed::Install(_)) = refused.map(|prompt| prompt.then) {
            let store = crate::store::get();
            store.refused = store.refused.saturating_add(1);
            crate::notify::push(
                1,
                crate::store::NAME,
                "Not installed. To do it later, open the file in Downloads.",
            );
            return;
        }
        // Aero may have said already that it would.
        let reply = match refused.map(|prompt| prompt.then) {
            _ if !self.aero_open => return,
            Some(Allowed::AeroLook) => "Okay, I won't look.",
            Some(Allowed::AeroOpen(_)) => "Okay, I won't open it.",
            Some(Allowed::AeroSearch(_)) => "Okay, I won't search for it.",
            Some(Allowed::AeroForget | Allowed::Power(_)) => "Okay, I won't.",
            Some(Allowed::Install(_)) | None => return,
        };
        self.aero_instead(reply, now);
    }

    fn permission_answer(&mut self, allow: bool, now: u64) {
        let Some(prompt) = self.permission else {
            return;
        };
        if now.saturating_sub(prompt.at_ns) < DEAF_NS {
            return;
        }
        if !allow {
            self.permission_refused(now);
            return;
        }
        self.permission = None;
        match prompt.then {
            Allowed::Power(action) => self.start_power_action(action),
            Allowed::Install(number) => {
                crate::store::get().install_offer(number, now);
                crate::notify::push(
                    1,
                    crate::store::NAME,
                    "Installing. You can go on working; AerOS says when it's ready.",
                );
            }
            Allowed::AeroOpen(found) => {
                self.aero_opens(found);
                if self.aero_open && self.aero_answer_len == 0 {
                    self.aero_instead("There you go.", now);
                }
            }
            Allowed::AeroLook => {
                self.aero_may_look = true;
                // The prompt has to be gone from the screen first, too.
                self.aero_look_at_ns = now.max(1) + aero::LOOK_AFTER_MS * 1_000_000;
            }
            Allowed::AeroForget => {
                let done = crate::aero_memory::forget_all();
                crate::brain::forget_talk();
                crate::notify::push(
                    1,
                    "Aero",
                    if done {
                        "I've forgotten everything about you."
                    } else {
                        "My memory couldn't be erased. Try again after a restart."
                    },
                );
            }
            Allowed::AeroSearch(query) => {
                self.aero_may_search = true;
                self.search_web(query.as_str());
            }
        }
    }
}

pub(super) fn draw_permission(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let Some(prompt) = state.permission.as_ref() else {
        return;
    };
    let open = ease_out_milli(progress_of(now, prompt.at_ns, OPEN_NS)) as i32;
    let centre = Point::new(CARD.x + CARD.width / 2, CARD.y + CARD.height / 2);
    let layout = grow_from(layout, centre, 900 + open / 10);
    let glass = |painter: &mut Painter<'_>, rect: Rect, radius: i32, edge: u8, fill: u8, optics| {
        let mut style = aero::card_style();
        style.blur_radius = 22;
        style.border = Rgba::new(255, 255, 255, edge);
        if fill > 0 {
            style.tint = Rgba::new(255, 255, 255, fill);
            style.inner_shadow = Rgba::transparent();
        }
        painter.frosted_with(
            layout.rect(rect),
            layout.radii(CornerRadii::all(radius)),
            layout.frost(style),
            0xae71,
            if open < 1_000 { 2 } else { 1 },
            optics,
        );
    };
    glass(painter, CARD, CARD_RADIUS, 235, 0, CARD_GLASS);
    breathe();

    let tile = layout.radii(CornerRadii::all(12));
    painter.fill_rounded_rect(layout.rect(ICON), tile, Rgba::opaque(217, 217, 217));
    match prompt.asker {
        Asker::Aero => {
            let centre = Point::new(ICON.x + ICON.width / 2, ICON.y + ICON.height / 2);
            aero::icon_logo(painter, grow_from(layout, centre, 2_600), centre);
        }
        Asker::App(kind) => draw_icon(painter, layout, kind, ICON),
    }
    painter.draw_rgba_scaled(layout.rect(BADGE), BADGE_ART, BADGE_SIZE, BADGE_SIZE);

    let left = layout.point(Point::new(TEXT_X, 0)).x;
    let width = layout.scale.logical(TEXT_WIDTH);
    let mut y = CARD.y + 23;
    let mut paragraph = |text: &str, size: i32, line: i32, most: usize, color: Color| {
        let height = layout.scale.logical(size);
        let (lines, count) = aero::wrap(font, height, text, width);
        for &(start, end, _) in lines.iter().take(count.min(most)) {
            let shown = text.get(start..end).unwrap_or("").trim_end();
            let top = layout.point(Point::new(0, y)).y;
            painter.text(font, Point::new(left, top), shown, height, color);
            y += line;
        }
    };
    paragraph(prompt.title.as_str(), 12, 15, 2, Color::rgb(255, 255, 255));
    paragraph(prompt.detail.as_str(), 8, 10, 4, Color::rgb(150, 150, 156));

    let labels = match prompt.then {
        Allowed::Install(_) => ["Not Now", "Install"],
        _ => ["Don't Allow", "Allow"],
    };
    for (index, (rect, label)) in [DENY, ALLOW].iter().zip(labels).enumerate() {
        let edge = if prompt.focus as usize == index {
            150
        } else {
            55
        };
        glass(painter, *rect, BUTTON_HEIGHT / 2, edge, 26, BUTTON_GLASS);
        let size = layout.scale.logical(11);
        let area = layout.rect(*rect);
        let at = Point::new(
            area.x + (area.width - font.text_width(label, size)) / 2,
            area.y + (area.height - size) / 2,
        );
        painter.text(font, at, label, size, Color::rgb(255, 255, 255));
    }
}

/// AEROS_PERMISSION: the prompt starts on Don't Allow, isn't answered by keys
/// or clicks meant for something else, keeps other clicks out, and does what
/// was asked only when allowed.
#[cfg(feature = "boot-test")]
pub(super) fn self_test(state: &mut DesktopState) -> bool {
    let centre = |rect: Rect| Point::new(rect.x + rect.width / 2, rect.y + rect.height / 2);
    let ask = |state: &mut DesktopState| {
        state.power_action = shellui::PowerAction::Shutdown;
        state.ask_permission(
            Asker::Aero,
            format_args!("Allow Aero to restart?"),
            format_args!("Test"),
            Allowed::Power(shellui::PowerAction::Restart),
        );
        state.permission.map_or(0, |prompt| prompt.at_ns)
    };
    let restarted = |state: &DesktopState| state.power_action == shellui::PowerAction::Restart;
    let later = DEAF_NS + 1;
    let at = ask(state);
    let _ = state.permission_click(centre(ALLOW), at + DEAF_NS / 2);
    let early = state.permission.is_some() && !restarted(state);
    let kept = state
        .permission_click(Point::new(2, 2), at + later)
        .is_some();
    let modal = kept && state.permission.is_some();
    let _ = state.permission_key(DesktopKey::Activate, at + later);
    let denied = state.permission.is_none() && !restarted(state);
    let at = ask(state);
    let _ = state.permission_key(DesktopKey::Escape, at + later);
    let escape = state.permission.is_none() && !restarted(state);
    let at = ask(state);
    let _ = state.permission_key(DesktopKey::Tab, at + later);
    let _ = state.permission_key(DesktopKey::Activate, at + later);
    let allowed = state.permission.is_none() && restarted(state);
    state.power_action_at_ns = 0;
    let verified = early && modal && denied && escape && allowed;
    serial::format(format_args!(
        "AEROS_PERMISSION early_ignored={early} modal={modal} denied_by_default={denied} escape={escape} allowed={allowed} verified={verified}\n"
    ));
    verified
}
