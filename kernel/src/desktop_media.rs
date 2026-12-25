//! The music island at the top of the screen: AerOS's own songs, or what a
//! Linux music app is playing (tools/aeros-media.c).

use super::*;
use crate::svm::{LinuxSong, SONG_COVER};

/// The Linux song's cover and its colour.
struct Cover {
    pixels: [u32; SONG_COVER * SONG_COVER],
    tint: (u8, u8, u8),
}

static COVER: crate::sync::TicketLock<Cover> = crate::sync::TicketLock::new(Cover {
    pixels: [0; SONG_COVER * SONG_COVER],
    tint: PLAIN_TINT,
});
const PLAIN_TINT: (u8, u8, u8) = (120, 124, 132);
/// How long the island looks out over a window that covers its place.
const PEEK_NS: u64 = 5_000_000_000;
/// The folded island and its shadow.
const FOLDED: Rect = Rect::new(376 - 96, 0, 192, 27 + 4);

/// The picture's colour, as bright as the design's own.
fn tint_of(pixels: &[u32]) -> (u8, u8, u8) {
    let mut sum = [0u64; 3];
    let mut weight = 1;
    for pixel in pixels.iter().step_by(7) {
        let rgb = [pixel >> 16 & 0xff, pixel >> 8 & 0xff, pixel & 0xff].map(u64::from);
        let most = rgb.iter().copied().max().unwrap_or(0);
        // Colourful parts count more than grey ones.
        let vivid = 8 + most - rgb.iter().copied().min().unwrap_or(0);
        for (sum, value) in sum.iter_mut().zip(rgb) {
            *sum += value * vivid;
        }
        weight += vivid;
    }
    let mean = sum.map(|sum| sum / weight);
    let most = mean.iter().copied().max().unwrap_or(0).max(1);
    let [red, green, blue] = mean.map(|value| (value * 190 / most).min(255) as u8);
    (red, green, blue)
}

/// The cover's colour at (x, y) of a drawing `size` across, averaged over
/// what one drawn pixel covers.
fn cover_at(pixels: &[u32], x: i64, y: i64, size: i64) -> Color {
    let size = size.max(1);
    let taps = (SONG_COVER as i64 / size + 1).min(5);
    let mut sum = [0u32; 3];
    for tap in 0..taps * taps {
        let place = |at: i64, tap: i64| {
            ((at * taps + tap) * SONG_COVER as i64 / (size * taps)).clamp(0, SONG_COVER as i64 - 1)
                as usize
        };
        let at = place(y, tap / taps) * SONG_COVER + place(x, tap % taps);
        let pixel = pixels.get(at).copied().unwrap_or(0);
        for (sum, shift) in sum.iter_mut().zip([16, 8, 0]) {
            *sum += pixel >> shift & 0xff;
        }
    }
    let [red, green, blue] = sum.map(|sum| (sum / (taps * taps) as u32) as u8);
    Color::rgb(red, green, blue)
}

impl DesktopState {
    /// Follows the song a Linux app plays.
    fn song_news(&mut self, now: u64) {
        let mut cover = COVER.lock();
        let Some(song) = crate::svm::linux_song(&mut self.song_seen, &mut cover.pixels) else {
            return;
        };
        cover.tint = if song.cover {
            tint_of(&cover.pixels)
        } else {
            PLAIN_TINT
        };
        drop(cover);
        let another = song.number != self.song.number;
        self.song = song;
        if song.state == LinuxSong::PLAYING {
            if self.music_playing && !self.music_from_linux {
                self.music_elapsed_ns = now.saturating_sub(self.music_started_ns);
                crate::audio::stop();
            }
            if another || !self.music_playing {
                self.music_track_ns = now;
                self.music_peek_until_ns = now + PEEK_NS;
            }
            self.music_from_linux = true;
            self.music_active = true;
            self.music_playing = true;
        } else if self.music_from_linux {
            if self.music_playing {
                self.music_pause_ns = now;
            }
            self.music_playing = false;
            // An app that was closed leaves nothing to resume.
            self.music_active &= song.state == LinuxSong::PAUSED;
        }
        self.motion_until_ns = self.motion_until_ns.max(now + 700_000_000);
    }

    /// Hands a button of the island to the Linux app whose song it shows.
    pub(super) fn song_button(&mut self, button: &str, now: u64) -> bool {
        if !self.music_from_linux || self.song.state == LinuxSong::NOTHING {
            self.music_from_linux = false;
            return false;
        }
        let mut command: shell::Text<40> = shell::Text::new();
        let _ = write!(command, "aeros-media {button}");
        crate::svm::linux_command(3, [0; 4], command.as_str().as_bytes());
        self.music_bump(now, true);
        true
    }

    /// Something is where the folded island goes: it stays away, apart from
    /// a look when the song changes or the pointer touches the edge there.
    fn island_covered(&self) -> bool {
        if self.screen != Screen::Desktop {
            return false;
        }
        if self.app != DesktopApp::None {
            return window_base_rect(self.app).intersect(FOLDED).is_some();
        }
        self.seamless.covers_corner(snap::Side::Left)
            || self.seamless.covers_corner(snap::Side::Right)
    }

    /// Slides the island in and out. True when the screen has to change.
    pub(super) fn music_tick(&mut self, pointer: Point, now: u64) -> bool {
        self.song_news(now);
        let zone = Rect::new(
            FOLDED.x,
            0,
            FOLDED.width,
            if self.music_out { 27 } else { 1 },
        );
        if self.music_active && self.island_covered() && zone.contains(pointer) {
            self.music_peek_until_ns = self.music_peek_until_ns.max(now + 700_000_000);
        }
        let full = self.app == DesktopApp::None
            && self.seamless.enabled
            && self.seamless.fullscreen() != 0;
        let out = self.music_active
            && (self.music_playing
                || now < self.music_pause_ns.saturating_add(MUSIC_PAUSE_LINGER_NS))
            && (self.music_expanded(now)
                || !full && !self.island_covered()
                || !full && now < self.music_peek_until_ns);
        if out == self.music_out {
            return false;
        }
        self.music_out = out;
        let (target, spring) = if out {
            (1_000, motion::SNAPPY)
        } else {
            (0, motion::SETTLE)
        };
        self.music_slide.aim(target, spring, now);
        self.motion_until_ns = self.motion_until_ns.max(now + 700_000_000);
        true
    }

    /// Where the island is when nothing of it moves but the bars.
    pub(super) fn island_resting(&self, now: u64) -> Option<Rect> {
        (self.music_out
            && self.music_slide.settled(now)
            && !self.music_expanded(now)
            && now >= self.music_expand_until_ns + 400_000_000
            && now >= self.music_track_ns + 450_000_000)
            .then_some(FOLDED)
    }

    /// The title, who plays it, and the colour that goes with it.
    pub(super) fn music_track(&self) -> (&str, &str, (u8, u8, u8)) {
        if self.music_from_linux {
            return (
                self.song.title_str(),
                self.song.artist_str(),
                COVER.lock().tint,
            );
        }
        let index = self.music_track as usize % MUSIC_TRACKS.len();
        let (title, artist) = MUSIC_TRACKS[index];
        (title, artist, MUSIC_COLORS[index % MUSIC_COLORS.len()])
    }

    fn has_cover(&self) -> bool {
        self.music_from_linux && self.song.cover
    }
}

/// The art square: a rounded square with the cover, or in `fill`, and a white
/// border, both edges anti-aliased from the signed distance (all sizes in
/// 1/64 pixels).
pub(super) fn draw_art(
    painter: &mut Painter<'_>,
    state: &DesktopState,
    from: (i64, i64),
    to: (i64, i64),
    radius: i64,
    border: i64,
    fill: Rgba,
) {
    let cover = state.has_cover().then(|| COVER.lock());
    let centre = ((from.0 + to.0) / 2, (from.1 + to.1) / 2);
    let half = ((to.0 - from.0) / 2, (to.1 - from.1) / 2);
    let white = Color::rgb(255, 255, 255);
    let size = (to.0 - from.0) / 64;
    for y in (from.1 / 64) as i32..=(to.1 / 64) as i32 {
        for x in (from.0 / 64) as i32..=(to.0 / 64) as i32 {
            let qx = (x as i64 * 64 + 32 - centre.0).abs() - (half.0 - radius);
            let qy = (y as i64 * 64 + 32 - centre.1).abs() - (half.1 - radius);
            let outside = panels::isqrt(qx.max(0) * qx.max(0) + qy.max(0) * qy.max(0));
            let distance = outside + qx.max(qy).min(0) - radius;
            let outer = (32 - distance).clamp(0, 64);
            if outer == 0 {
                continue;
            }
            if border > 0 {
                painter.blend_pixel(x, y, white, (255 * outer / 64) as u8);
            }
            let inner = (32 - (distance + border)).clamp(0, 64);
            if inner > 0 {
                let color = cover.as_ref().map_or(fill.color(), |cover| {
                    let (dx, dy) = (x as i64 - from.0 / 64, y as i64 - from.1 / 64);
                    cover_at(&cover.pixels, dx, dy, size)
                });
                let alpha = (fill.alpha as i64 * inner / 64) as u8;
                painter.blend_pixel(x, y, color, alpha);
            }
        }
    }
}

/// The dancing bars at the folded island's right end.
pub(super) fn draw_bars(
    painter: &mut Painter<'_>,
    layout: Layout,
    state: &DesktopState,
    bounds: Rect,
    now: u64,
) {
    let (_, _, (r, g, b)) = state.music_track();
    for bar in 0..4u64 {
        // In device pixels, so they don't step by whole design units.
        let foot = layout.rect(Rect::new(
            bounds.x + bounds.width - 30 + bar as i32 * 5,
            bounds.y + 6,
            3,
            13,
        ));
        let height =
            foot.height * (230 + 770 * eq_level(state.music_playing, now, bar) / 1_000) / 1_000;
        painter.fill_rounded_rect(
            Rect::new(foot.x, foot.bottom() - height, foot.width, height),
            layout.radii(CornerRadii::all(1)),
            Rgba::new(r, g, b, 255),
        );
    }
}

/// Moves the resting island's bars without drawing the rest of the screen
/// again. False if something else is moving or lies over them.
pub(super) fn present_bars(frame: &mut FrameBuffer, state: &DesktopState, now: u64) -> bool {
    if state.island_resting(now).is_none()
        || state.screen != Screen::Desktop
        || state.overlay != Overlay::None
        || !state.overlay_motion.settled(now)
        || state.power_visible(now)
        || state.power_action != shellui::PowerAction::None
        || state.top_layers_active(now)
        || now < state.motion_until_ns
        || state.osk_open
        || state.bg_open
    {
        return false;
    }
    let layout = Layout::new(frame);
    let (bounds, _) = state.music_hub_geometry(now);
    let area = layout.rect(Rect::new(bounds.right() - 32, bounds.y + 5, 22, 15));
    draw_over_desktop(frame, area, |painter| {
        painter.fill_rounded_rect(area, CornerRadii::all(0), ISLAND);
        draw_bars(painter, layout, state, bounds, now);
    })
}
