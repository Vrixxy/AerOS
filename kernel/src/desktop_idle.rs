//! The screen when nobody is there: dimmed first, then off. Off is black,
//! for which an OLED panel switches its pixels off.

use super::*;
use core::sync::atomic::AtomicBool;

const SECOND: u64 = 1_000_000_000;
/// Dimmed for this long before it goes off.
const DIM_NS: u64 = 20 * SECOND;
/// The sign-in screens have nothing to read, so they never stay on longer.
const SIGN_IN_NS: u64 = 120 * SECOND;
/// A shut lid; not at once, so a sensor that is stuck can't lock anyone out.
const LID_NS: u64 = 3 * SECOND;
/// A film without a touch keeps the screen on for this long.
const WATCH_NS: u64 = 2 * 3600 * SECOND;
/// Going dim takes this long.
const FADE_NS: u64 = 600_000_000;

/// The choices in Settings > Power, with their minutes.
pub(super) const CHOICES: [(&str, u64); 6] = [
    ("automatic", 0),
    ("after 2 min", 2),
    ("after 5 min", 5),
    ("after 10 min", 10),
    ("after 30 min", 30),
    ("never", u64::MAX),
];

/// The screen holds a black frame: there is nothing to draw until it wakes.
static BLACK: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    On,
    Dim,
    Off,
}

#[derive(Clone, Copy)]
pub(super) struct ScreenIdle {
    stage: Stage,
    /// Index in `CHOICES`.
    pub(super) choice: u8,
    /// The brightness now, on its way to dim.
    level: u8,
    faded_ns: u64,
    screen: Screen,
    screen_since_ns: u64,
    /// The press that woke the screen isn't a click on what was behind.
    swallow: bool,
    lid_shut: bool,
}

impl ScreenIdle {
    pub(super) const fn new() -> Self {
        Self {
            stage: Stage::On,
            choice: 0,
            level: 100,
            faded_ns: 0,
            screen: Screen::Lock,
            screen_since_ns: 0,
            swallow: false,
            lid_shut: false,
        }
    }

    pub(super) fn dark(&self) -> bool {
        matches!(self.stage, Stage::Off)
    }

    /// Follows the lid; true when it was just opened, which wakes the screen.
    pub(super) fn lid_opened(&mut self, shut: bool) -> bool {
        core::mem::replace(&mut self.lid_shut, shut) && !shut
    }

    /// Takes the buttons out of `pointer` while the screen is off or the
    /// press that woke it lasts. Returns whether a button is down.
    pub(super) fn wake_press(&mut self, pointer: &mut crate::mouse::MouseState) -> bool {
        let down = pointer.left || pointer.right || pointer.middle;
        self.swallow = self.dark() || down && self.swallow;
        if self.swallow {
            (pointer.left, pointer.right, pointer.middle) = (false, false, false);
        }
        down
    }
}

/// Volume and player keys (behind an 0xe0 prefix) work with the screen off.
pub(super) fn is_media_key(extended: bool, code: u8) -> bool {
    extended && matches!(code, 0x10 | 0x19 | 0x20 | 0x22 | 0x24 | 0x2e | 0x30)
}

/// What the screen does after `idle` when it goes off after `limit`.
fn stage_after(idle: u64, limit: Option<u64>) -> Stage {
    match limit {
        Some(limit) if idle >= limit => Stage::Off,
        Some(limit) if limit > DIM_NS && idle >= limit - DIM_NS => Stage::Dim,
        _ => Stage::On,
    }
}

/// How long the screen stays on without a touch. `alone`: the sign-in
/// screen, which didn't come up by itself after the desktop sat idle.
fn limit_of(choice: u8, on_battery: bool, alone: bool) -> Option<u64> {
    let minutes = match CHOICES.get(choice as usize).map_or(0, |choice| choice.1) {
        u64::MAX => return None,
        0 if on_battery => 5,
        0 => 10,
        minutes => minutes,
    };
    let limit = minutes * 60 * SECOND;
    Some(if alone { limit.min(SIGN_IN_NS) } else { limit })
}

/// Whether the black frame is on the screen already.
pub(super) fn is_black() -> bool {
    BLACK.load(Ordering::Acquire)
}

/// Draws the screen that is off.
pub(super) fn draw_black(frame: &mut FrameBuffer) {
    let screen = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
    Painter::new(frame).fill_rounded_rect(screen, CornerRadii::all(0), Rgba::opaque(0, 0, 0));
    BLACK.store(true, Ordering::Release);
}

impl DesktopState {
    /// A film or a video call: a Linux window that covers the screen, or one
    /// that plays sound which isn't just music.
    pub(super) fn watching(&self, now: u64, last_input_ns: u64) -> bool {
        self.screen == Screen::Desktop
            && self.seamless.enabled
            && now.saturating_sub(last_input_ns) < WATCH_NS
            && (self.seamless.covering() != 0
                || self.seamless.any_shown()
                    && crate::audio::guest_playing()
                    && !(self.music_from_linux && self.music_playing))
    }

    /// Dims the screen, turns it off and wakes it. True when it has to be
    /// drawn again.
    pub(super) fn idle_tick(&mut self, now: u64, last_input_ns: u64) -> bool {
        if self.idle.screen != self.screen {
            self.idle.screen = self.screen;
            self.idle.screen_since_ns = now;
        }
        let idle = now.saturating_sub(last_input_ns);
        let limit = if self.idle.lid_shut {
            Some(LID_NS)
        } else if idle < SIGN_IN_NS - DIM_NS
            || self.power_action != shellui::PowerAction::None
            || !matches!(self.screen, Screen::Desktop | Screen::Lock | Screen::Login)
            || self.watching(now, last_input_ns)
        {
            None
        } else {
            let alone = self.screen != Screen::Desktop
                && last_input_ns + 2 * SECOND >= self.idle.screen_since_ns;
            let on_battery = crate::battery::in_use(now);
            limit_of(self.idle.choice, on_battery, alone)
        };
        let stage = stage_after(idle, limit);
        let before = self.idle.stage;
        self.idle.stage = stage;
        if stage != before {
            self.idle.faded_ns = now;
        }
        match stage {
            Stage::Dim => {
                let dim = (self.brightness / 3).max(8).min(self.brightness);
                let t = progress_of(now, self.idle.faded_ns, FADE_NS) as i32;
                let level = lerp_i32(i32::from(self.brightness), i32::from(dim), t) as u8;
                if level == self.idle.level {
                    return false;
                }
                self.idle.level = level;
                crate::framebuffer::set_brightness(level);
                crate::framebuffer::software_dimming()
            }
            _ if stage == before => false,
            Stage::Off => {
                BLACK.store(false, Ordering::Release);
                serial::line("AEROS_SCREEN off");
                true
            }
            Stage::On => {
                BLACK.store(false, Ordering::Release);
                self.idle.level = self.brightness;
                crate::framebuffer::set_brightness(self.brightness);
                if before == Stage::Off {
                    serial::line("AEROS_SCREEN on");
                }
                true
            }
        }
    }

    pub(super) fn next_screen_off(&mut self) {
        self.idle.choice = (self.idle.choice + 1) % CHOICES.len() as u8;
    }
}

/// Checks the timing; prints `AEROS_SCREEN_IDLE`.
pub(super) fn self_test() -> bool {
    let minutes = |count: u64| Some(count * 60 * SECOND);
    let limits = limit_of(0, true, false) == minutes(5)
        && limit_of(0, false, false) == minutes(10)
        && limit_of(4, true, false) == minutes(30)
        && limit_of(4, true, true) == Some(SIGN_IN_NS)
        && limit_of(5, true, true).is_none()
        && limit_of(200, false, false) == minutes(10);
    let five = minutes(5);
    let stages = stage_after(0, five) == Stage::On
        && stage_after(five.unwrap_or(0) - DIM_NS, five) == Stage::Dim
        && stage_after(five.unwrap_or(0), five) == Stage::Off
        && stage_after(u64::MAX, None) == Stage::On
        && stage_after(0, Some(LID_NS)) == Stage::On;
    let mut idle = ScreenIdle::new();
    idle.stage = Stage::Off;
    let mut pointer = crate::mouse::state();
    pointer.left = true;
    let first = idle.wake_press(&mut pointer) && !pointer.left;
    idle.stage = Stage::On;
    pointer.left = true;
    let held = idle.wake_press(&mut pointer) && !pointer.left;
    pointer.left = false;
    let released = !idle.wake_press(&mut pointer);
    pointer.left = true;
    let mut press = first && held && released && idle.wake_press(&mut pointer) && pointer.left;
    // A tap that is over before the next look at the pointer.
    idle.stage = Stage::Off;
    pointer.left = false;
    press &= !idle.wake_press(&mut pointer) && idle.swallow;
    idle.stage = Stage::On;
    press &= !idle.wake_press(&mut pointer) && !idle.swallow;
    let lid = !idle.lid_opened(false)
        && !idle.lid_opened(true)
        && !idle.lid_opened(true)
        && idle.lid_opened(false)
        && !idle.lid_opened(false);
    crate::serial::format(format_args!(
        "AEROS_SCREEN_IDLE limits={limits} stages={stages} waking_press_kept_back={press} lid={lid} verified={}\n",
        limits && stages && press && lid
    ));
    limits && stages && press && lid
}
