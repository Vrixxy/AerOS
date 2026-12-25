//! Aero, the voice assistant: its screen (docs/AERO_PLAN.md, Figma "Aero").
//! A glowing stroke runs round the screen while Aero is up, and the "Type to
//! Aero" box drops from the top edge. Enter drips a drop of the box's liquid
//! that lands and spreads into a glass card holding the question and the
//! answer, written word by word.

use super::*;
use crate::aero_commands::{Command, Level, Sentence, Switch};
use panels::{paint_shape, segment_d2};

pub(super) const AERO_MAX: usize = 96;
const CLOSE_NS: u64 = 320_000_000;
/// Figma: the box's centre moves down 60 px (36 units) in 259 ms, linearly.
const DROP_NS: u64 = 259_000_000;
const PILL_WIDTH: i32 = 166;
const PILL_HEIGHT: i32 = 26;
const PILL_TOP: i32 = 36;
const PILL_X: i32 = (DESIGN_WIDTH - PILL_WIDTH) / 2;
const MIC: Point = Point::new(PILL_X + 153, PILL_TOP + 13);
/// Frames per second of the stroke while Aero is up.
pub(super) const FRAME_NS: u64 = 33_000_000;
/// Glow colours round the screen (the Figma inner shadows), in flow order.
const GLOW: [(u8, u8, u8); 4] = [(255, 111, 0), (255, 0, 93), (255, 0, 221), (0, 111, 255)];
/// One trip of the colours round the screen.
const FLOW_NS: u64 = 9_000_000_000;
const BREATH_NS: u64 = 3_200_000_000;

impl DesktopState {
    pub(super) fn aero_visible(&self, now: u64) -> bool {
        self.aero_open || now < self.aero_at_ns.saturating_add(CLOSE_NS)
    }

    pub(super) fn open_aero(&mut self) {
        if self.aero_open || self.screen != Screen::Desktop {
            return;
        }
        self.set_overlay(Overlay::None);
        self.close_popups();
        let now = crate::time::monotonic_nanoseconds();
        self.aero_open = true;
        self.aero_at_ns = now;
        self.aero_len = 0;
        self.aero_asked_ns = 0;
        crate::audio::play_effect(crate::sfx::Effect::AeroOpen);
        crate::brain::wake();
    }

    pub(super) fn close_aero(&mut self) {
        if !self.aero_open {
            return;
        }
        self.aero_open = false;
        self.aero_at_ns = crate::time::monotonic_nanoseconds();
        self.aero_request = None;
        crate::brain::hush();
        crate::audio::play_effect(crate::sfx::Effect::AeroClose);
    }

    pub(super) fn toggle_aero(&mut self) {
        if self.aero_open {
            self.close_aero();
        } else {
            self.open_aero();
        }
    }

    pub(super) fn aero_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if !self.aero_open {
            return None;
        }
        match key {
            DesktopKey::Escape => self.close_aero(),
            DesktopKey::Backspace => {
                self.aero_len = self.aero_len.saturating_sub(1);
                while self.aero_len > 0
                    && self
                        .aero_input
                        .get(self.aero_len)
                        .is_some_and(|byte| byte & 0xc0 == 0x80)
                {
                    self.aero_len -= 1;
                }
            }
            DesktopKey::Character(ch) if !ch.is_control() => {
                let mut bytes = [0u8; 4];
                let encoded = ch.encode_utf8(&mut bytes).as_bytes();
                let end = self.aero_len + encoded.len();
                if let Some(slot) = self.aero_input.get_mut(self.aero_len..end) {
                    slot.copy_from_slice(encoded);
                    self.aero_len = end;
                }
            }
            DesktopKey::Activate if self.aero_len > 0 => self.aero_ask(),
            DesktopKey::Up => {
                self.aero_scroll(1);
            }
            DesktopKey::Down => {
                self.aero_scroll(-1);
            }
            _ => {}
        }
        Some(DesktopAction::Redraw)
    }

    /// Clicks while Aero is up: the mic, the box, or outside (closes Aero
    /// and lets the click through).
    pub(super) fn aero_click(&mut self, point: Point) -> Option<DesktopAction> {
        if !self.aero_open {
            return None;
        }
        let pill = Rect::new(PILL_X, PILL_TOP, PILL_WIDTH, PILL_HEIGHT);
        if !pill.contains(point) {
            self.close_aero();
            return None;
        }
        if (point.x - MIC.x).abs() <= 10 {
            crate::notify::push(
                1,
                "Aero can't hear yet",
                "The microphone driver comes next. You can type to Aero for now.",
            );
        }
        Some(DesktopAction::Redraw)
    }
}

/// 0..=1000 going up and down once per `period_ns`, eased at both ends.
fn wave(now: u64, period_ns: u64) -> i32 {
    let phase = (now % period_ns.max(1)) * 2_000 / period_ns.max(1);
    let t = if phase < 1_000 { phase } else { 2_000 - phase } as i64;
    (t * t * (3_000 - 2 * t) / 1_000_000) as i32
}

/// Colour `position` thousandths round the screen (clockwise from the top
/// left), with the colours flowing on over time.
fn glow_color(position: i32, flow: i32) -> Color {
    let at = (position + flow).rem_euclid(4_000);
    let index = (at / 1_000) as usize;
    let t = at % 1_000;
    let (r0, g0, b0) = GLOW[index % 4];
    let (r1, g1, b1) = GLOW[(index + 1) % 4];
    let mix = |a: u8, b: u8| (a as i32 + (b as i32 - a as i32) * t / 1_000) as u8;
    Color::rgb(mix(r0, r1), mix(g0, g1), mix(b0, b1))
}

/// The stroke: a soft glow inside every screen edge whose colours flow
/// round the screen and which breathes gently. `strength` 0..=1000.
fn draw_stroke(painter: &mut Painter<'_>, layout: Layout, now: u64, strength: i32) {
    let width = painter.frame_width();
    let height = painter.frame_height();
    let band = layout.scale.logical(15).max(4);
    let breath = 820 + wave(now, BREATH_NS) * 180 / 1_000;
    // Figma: 54% at the very edge, fading over the blur.
    let peak = 138 * strength.clamp(0, 1_000) / 1_000 * breath / 1_000;
    let reach = band * (900 + wave(now, BREATH_NS) / 5) / 1_000;
    let mut fade = [0u8; 256];
    let reach = reach.clamp(1, fade.len() as i32);
    for (depth, slot) in fade.iter_mut().enumerate().take(reach as usize) {
        let left = (reach - depth as i32) as i64;
        *slot = (peak as i64 * left * left / (reach as i64 * reach as i64)) as u8;
    }
    let flow = ((now % FLOW_NS) * 4_000 / FLOW_NS) as i32;
    let edges = [(width, 0), (height, 1_000), (width, 2_000), (height, 3_000)];
    for (edge, &(length, start)) in edges.iter().enumerate() {
        for along in 0..length {
            let position = match edge {
                0 | 1 => start + along * 1_000 / length.max(1),
                _ => start + (length - 1 - along) * 1_000 / length.max(1),
            };
            let color = glow_color(position, flow);
            for (depth, &alpha) in fade.iter().enumerate().take(reach as usize) {
                if alpha == 0 {
                    break;
                }
                let depth = depth as i32;
                let (x, y) = match edge {
                    0 => (along, depth),
                    1 => (width - 1 - depth, along),
                    2 => (along, height - 1 - depth),
                    _ => (depth, along),
                };
                painter.blend_pixel(x, y, color, alpha);
            }
        }
    }
}

/// Integer square root by Newton's method from above (a few steps; the
/// pill's distance field needs one per pixel).
fn root(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    let mut x = 1i64 << ((64 - value.leading_zeros()).div_ceil(2));
    loop {
        let next = (x + value / x) / 2;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Smoothstep of `t` 0..=1000.
fn smooth(t: i64) -> i64 {
    let t = t.clamp(0, 1_000);
    t * t * (3_000 - 2 * t) / 1_000_000
}

/// The box as last worked out: a colour and its alpha per pixel. It only
/// changes while the box grows, so the other frames just lay it on.
struct PillImage {
    /// Size of the box it shows, and its shadows' margin around that.
    size: (i32, i32),
    margin: i32,
    pixels: [u32; PILL_PIXELS],
}

/// Enough for the box on a 4K screen.
const PILL_PIXELS: usize = 1_200 * 320;

static PILL_IMAGE: crate::sync::TicketLock<PillImage> = crate::sync::TicketLock::new(PillImage {
    size: (0, 0),
    margin: 0,
    pixels: [0; PILL_PIXELS],
});

/// The box: a white 80% capsule with the design's coloured drop and inner
/// shadows, worked out per pixel from its distance field so it stays smooth
/// at any scale. `bounds` is in screen pixels.
fn draw_pill(painter: &mut Painter<'_>, bounds: Rect, scale: Scale) {
    // Distances in 1/16 px.
    let unit = |figma_tenths: i32| scale.logical(figma_tenths * 608 / 10_000).max(1) as i64 * 16;
    let margin = ((unit(150) + unit(40)) / 16) as i32 + 2;
    let (width, height) = (bounds.width + margin * 2, bounds.height + margin * 2);
    if bounds.width <= 0 || bounds.height <= 0 || (width * height) as usize > PILL_PIXELS {
        return;
    }
    let mut image = PILL_IMAGE.lock();
    if image.size != (bounds.width, bounds.height) || image.margin != margin {
        shade_pill(
            &mut image.pixels,
            bounds.width,
            bounds.height,
            margin,
            &unit,
        );
        image.size = (bounds.width, bounds.height);
        image.margin = margin;
    }
    for (y, row) in image
        .pixels
        .chunks_exact(width as usize)
        .take(height as usize)
        .enumerate()
    {
        for (x, &pixel) in row.iter().enumerate() {
            let [blue, green, red, alpha] = pixel.to_le_bytes();
            if alpha != 0 {
                painter.blend_pixel(
                    bounds.x - margin + x as i32,
                    bounds.y - margin + y as i32,
                    Color::rgb(red, green, blue),
                    alpha,
                );
            }
        }
    }
}

/// Colour laid on colour, kept apart from what will be underneath.
#[derive(Clone, Copy, Default)]
struct Glaze {
    /// Red, green and blue times alpha, and alpha, each 0..=65025.
    sums: [u32; 3],
    alpha: u32,
}

impl Glaze {
    fn lay(&mut self, color: Color, alpha: i64) {
        let alpha = alpha.clamp(0, 255) as u32;
        let keep = 255 - alpha;
        for (sum, part) in self
            .sums
            .iter_mut()
            .zip([color.red, color.green, color.blue])
        {
            *sum = *sum * keep / 255 + part as u32 * alpha;
        }
        self.alpha = self.alpha * keep / 255 + 255 * alpha;
    }

    fn pixel(self) -> u32 {
        if self.alpha < 255 {
            return 0;
        }
        let [red, green, blue] = self.sums.map(|sum| (sum * 255 / self.alpha).min(255) as u8);
        u32::from_le_bytes([blue, green, red, (self.alpha / 255) as u8])
    }
}

fn shade_pill(
    pixels: &mut [u32],
    box_width: i32,
    box_height: i32,
    margin: i32,
    unit: &impl Fn(i32) -> i64,
) {
    const SUB: i64 = 16;
    let radius = box_height as i64 * SUB / 2;
    let cy = margin as i64 * SUB + radius;
    let x1 = cy;
    let x2 = (margin + box_width) as i64 * SUB - radius;
    let distance = |px: i64, py: i64| {
        let dx = (x1 - px).max(px - x2).max(0);
        let dy = py - cy;
        if dx == 0 {
            return dy.abs() - radius;
        }
        root(dx * dx + dy * dy) - radius
    };
    let drop_blur = unit(150);
    // Figma drop shadows: #FF6F00 at y-1, #006FFF at y+4, blur 15, 54%.
    let drops = [
        (Color::rgb(255, 111, 0), -unit(10)),
        (Color::rgb(0, 111, 255), unit(40)),
    ];
    // Figma inner shadows: #FF00DD x-3 blur 4, #FF005D x+3 blur 7.4, 54%.
    let inner = [
        (Color::rgb(255, 0, 221), -unit(30), unit(40)),
        (Color::rgb(255, 0, 93), unit(30), unit(74)),
    ];
    let shade = |x: usize, y: usize| {
        let (px, py) = (x as i64 * SUB + SUB / 2, y as i64 * SUB + SUB / 2);
        let mut glaze = Glaze::default();
        for &(color, dy) in &drops {
            let t = (distance(px, py - dy) + drop_blur) * 1_000 / (2 * drop_blur);
            glaze.lay(color, (1_000 - smooth(t)) * 138 / 1_000);
        }
        let cover = (SUB / 2 - distance(px, py)).clamp(0, SUB);
        if cover > 0 {
            glaze.lay(Color::rgb(255, 255, 255), 204 * cover / SUB);
            for &(color, dx, blur) in &inner {
                let t = (distance(px - dx, py) + blur) * 1_000 / (2 * blur);
                glaze.lay(color, smooth(t) * 138 / 1_000 * cover / SUB);
            }
        }
        glaze.pixel()
    };
    // Between the round ends every column is the same.
    let same_from = ((x1 + unit(30)) / SUB + 1) as usize;
    let same_to = ((x2 - unit(30)) / SUB).max(0) as usize;
    let width = (box_width + 2 * margin) as usize;
    let height = (box_height + 2 * margin) as usize;
    for (y, row) in pixels.chunks_exact_mut(width).take(height).enumerate() {
        let mut middle = None;
        for (x, pixel) in row.iter_mut().enumerate() {
            *pixel = if (same_from..same_to).contains(&x) {
                *middle.get_or_insert_with(|| shade(x, y))
            } else {
                shade(x, y)
            };
        }
    }
}

/// The Aero logo (Figma, 15x13): six nodes joined like a small neural net.
pub(super) fn icon_logo(painter: &mut Painter<'_>, layout: Layout, center: Point) {
    // SVG units (15x13 box, centre 7.5,6.5) to icon space: 5 design units
    // = 8.22 Figma px across half the icon, so 1 SVG unit = 122.
    const NODES: [(i32, i32); 6] = [
        (15, 35),
        (75, 15),
        (15, 105),
        (75, 65),
        (135, 65),
        (75, 115),
    ];
    const LINKS: [((i32, i32), (i32, i32)); 5] = [
        ((20, 108), (70, 118)),
        ((24, 109), (71, 71)),
        ((19, 40), (76, 19)),
        ((13, 33), (78, 61)),
        ((80, 64), (140, 64)),
    ];
    let map = |(x, y): (i32, i32)| ((x - 75) * 122 / 10, (y - 65) * 122 / 10);
    paint_shape(
        painter,
        layout,
        center,
        5,
        Rgba::new(0, 0, 0, 255),
        &|u, v| {
            NODES.iter().any(|&node| {
                let (x, y) = map(node);
                (u - x) * (u - x) + (v - y) * (v - y) <= 183 * 183
            }) || LINKS
                .iter()
                .any(|&(a, b)| segment_d2(u, v, map(a), map(b)) <= 34 * 34)
        },
    );
}

fn icon_mic(painter: &mut Painter<'_>, layout: Layout, center: Point) {
    paint_shape(
        painter,
        layout,
        center,
        7,
        Rgba::new(0, 0, 0, 255),
        &|u, v| {
            let body = segment_d2(u, v, (0, -560), (0, 40)) <= 260 * 260;
            let dy = v - 60;
            let ring = u * u + dy * dy;
            let cup = dy >= 0 && (360 * 360..=470 * 470).contains(&ring);
            let stem = segment_d2(u, v, (0, 520), (0, 860)) <= 55 * 55;
            body || cup || stem
        },
    );
}

pub(super) fn draw_aero(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if state.screen != Screen::Desktop || !state.aero_visible(now) || state.aero_look_at_ns != 0 {
        return;
    }
    let age = now.saturating_sub(state.aero_at_ns);
    let strength = if state.aero_open {
        ease_out_milli(progress_of(age, 0, 420_000_000)) as i32
    } else {
        1_000 - ease_out_milli(progress_of(age, 0, CLOSE_NS)) as i32
    };
    draw_stroke(painter, layout, now, strength);
    breathe();
    let mut spring = motion::Motion::at(if state.aero_open { 0 } else { 1_000 });
    spring.aim(
        if state.aero_open { 1_000 } else { 0 },
        if state.aero_open {
            motion::QUICK_SETTINGS
        } else {
            motion::SETTLE
        },
        state.aero_at_ns,
    );
    let grow = spring.value(now).max(0);
    let drop = if state.aero_open {
        progress_of(age, 0, DROP_NS) as i32
    } else {
        1_000 - progress_of(age, 0, CLOSE_NS) as i32
    };
    if grow < 20 {
        return;
    }
    let centre_y = (PILL_TOP + PILL_HEIGHT / 2) * drop / 1_000;
    let centre = Point::new(DESIGN_WIDTH / 2, centre_y);
    let grown = grow_from(layout, centre, grow);
    let pill = Rect::new(PILL_X, centre_y - PILL_HEIGHT / 2, PILL_WIDTH, PILL_HEIGHT);
    draw_pill(painter, grown.rect(pill), grown.scale);
    draw_card(painter, grown, font, state, pill, now);
    if grow < 300 {
        return;
    }
    icon_logo(painter, grown, Point::new(pill.x + 17, centre_y));
    icon_mic(painter, grown, Point::new(MIC.x, centre_y));
    let typed =
        core::str::from_utf8(&state.aero_input[..state.aero_len.min(AERO_MAX)]).unwrap_or("");
    let size = grown.scale.logical(9);
    let room = grown.scale.logical(PILL_WIDTH - 26 - 26);
    let mut shown = typed;
    while !shown.is_empty() && font.text_width(shown, size) > room {
        let mut cut = 1;
        while !shown.is_char_boundary(cut) {
            cut += 1;
        }
        shown = shown.get(cut..).unwrap_or("");
    }
    let mut line = ClockBuffer56::new();
    let _ = line.write_str(if typed.is_empty() {
        "Type to Aero"
    } else {
        shown
    });
    if state.aero_open && !typed.is_empty() && (now / 520_000_000).is_multiple_of(2) {
        let _ = line.write_str("_");
    }
    text(
        painter,
        grown,
        font,
        Point::new(pill.x + 26, centre_y - 5),
        line.as_str(),
        9,
        Color::rgb(0, 0, 0),
    );
}

/// The answer card (Figma "Aero" text frame): as wide as the box, 9 below.
const CARD: Rect = Rect::new(PILL_X, PILL_TOP + PILL_HEIGHT + 9, PILL_WIDTH, 160);
const CARD_RADIUS: i64 = 25_000;
pub(super) const AERO_ANSWER_MAX: usize = crate::brain::ANSWER_MAX;
/// Words whose appearance is timed one by one (later ones come at once).
pub(super) const AERO_WORDS_MAX: usize = 400;
/// Under the question while the engine loads.
const WAKING: &str = "Getting ready. The very first time takes a minute, later ones don't.";
/// The card's glass (Figma: light -45 deg 80%, refraction 80, depth 100,
/// dispersion 50, frost 33, splay 0), in AerOS's units.
const CARD_GLASS: crate::aerui::GlassOptics = crate::aerui::GlassOptics {
    depth: 16,
    refraction: 180,
    splay: 1,
    dispersion: 30,
    frost: 33,
    light_angle: 135,
    light: 80,
    tint: Rgba::new(0, 0, 0, 0),
    adaptive: true,
};

const MS: u64 = 1_000_000;
/// A screenshot waits until Aero has left the screen.
const SCREENSHOT_AFTER_MS: u64 = 900;
/// For this long after a look, Aero answers from what it saw.
const LOOK_AGAIN_NS: u64 = 120 * 1_000_000_000;
/// Long enough for a frame without Aero on it.
pub(super) const LOOK_AFTER_MS: u64 = 120;
/// The falling drop's radius, design thousandths.
const BEAD: i64 = 7_000;
/// The drop swells under the box, then falls (ms after Enter).
const BULGE_MS: u64 = 150;
const FALL_MS: u64 = 220;
const BLOOM_MS: u64 = BULGE_MS + FALL_MS;
/// The white liquid clears into glass over this long after landing.
const CLEAR_MS: u64 = 420;
const TITLE_MS: u64 = 640;
const THINK_MS: u64 = 760;
const WORDS_MS: u64 = 1_300;
const WORD_MS: u64 = 115;
/// A word's ink goes from glass-dark through Aero's glow to white.
const INK_MS: i64 = 560;
/// After this the card has stopped moving.
const SETTLED_MS: u64 = 1_600;
const TITLE_SIZE: i32 = 13;
/// A question too long for one line, and the most lines it may take.
const LONG_TITLE_SIZE: i32 = 10;
const LONG_TITLE_LINE: i32 = 13;
const TITLE_LINES: usize = 4;
const BODY_SIZE: i32 = 8;
const LINE: i32 = 12;
/// Space kept clear on each side of the text (the scroll thumb sits in it).
const TEXT_MARGIN: i32 = 18;
const MAX_LINES: usize = 110;

/// Something Aero can open: an app by its place in the launcher, or a page of
/// Settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    App(usize),
    Page(usize),
}

/// What became of a sentence that may have been a command.
enum Acted {
    /// Not a command: the model answers.
    No,
    /// Done; this says so on the card.
    Said(crate::shell::Text<160>),
    /// Done, and Aero is out of the way.
    Closed,
}

impl DesktopState {
    /// Carries out `question` if it is a command (`aero_commands`).
    fn aero_command(&mut self, question: &str, now: u64) -> Acted {
        let sentence = Sentence::new(question);
        if sentence.as_ref().is_some_and(Sentence::forgets_all) {
            self.close_aero();
            let _ = self.aero_remembers("forget everything");
            return Acted::Closed;
        }
        match sentence.as_ref().and_then(Sentence::command) {
            Some(command) => self.aero_do(command, now, false),
            None => Acted::No,
        }
    }

    /// Does what Aero's answer asked for, if it is on the list. Things that
    /// put Aero away or end what the user is doing wait until it has finished
    /// talking; serious ones are for the user to allow.
    fn aero_requests(&mut self, now: u64) {
        if let Some(request) = crate::brain::take_action() {
            self.aero_request = Some(request);
        }
        let Some(request) = self.aero_request else {
            // Aero may say "noted" and not ask for it, so it is kept anyway,
            // in the user's own words.
            if self.aero_owes_memory && self.aero_progress == crate::brain::Progress::Done {
                self.aero_owes_memory = false;
                let asked = self.aero_question;
                let asked = asked.get(..self.aero_question_len).unwrap_or(&[]);
                let mut kept: crate::shell::Text<128> = crate::shell::Text::new();
                let _ = write!(
                    kept,
                    "remember the user said \"{}\"",
                    core::str::from_utf8(asked).unwrap_or("").trim()
                );
                let done = self.aero_remembers(kept.as_str());
                serial::format(format_args!("AEROS_AERO_REQUEST memory_owed={done:?}\n"));
            }
            return;
        };
        if request.as_str() == "look at the screen" {
            self.aero_request_look(now);
            return;
        }
        if let Some(done) = self.aero_remembers(request.as_str()) {
            self.aero_request = None;
            self.aero_owes_memory = false;
            serial::format(format_args!("AEROS_AERO_REQUEST memory={done}\n"));
            return;
        }
        // "airplane mode" alone means turning it on.
        let mut turn_on: crate::shell::Text<128> = crate::shell::Text::new();
        let _ = write!(turn_on, "turn on {}", request.as_str());
        let sentences = [
            Sentence::new(request.as_str()),
            Sentence::new(turn_on.as_str()),
        ];
        let command = sentences.iter().flatten().find_map(Sentence::command);
        // Not on the list: Aero may be about to say that it's done, so it is
        // stopped before it can.
        let known = match command {
            Some(Command::Open(name)) => Self::aero_finds(name).is_some(),
            Some(_) => true,
            None => false,
        };
        if !known {
            self.aero_request = None;
            self.aero_instead("I can't do that yet.", now);
            serial::line("AEROS_AERO_REQUEST known=false");
            return;
        }
        let silent =
            self.aero_answer_len == 0 && self.aero_progress != crate::brain::Progress::Done;
        let waits = silent
            || !matches!(
                command,
                Some(
                    Command::Volume(_)
                        | Command::Brightness(_)
                        | Command::Mute(_)
                        | Command::Set(..)
                )
            );
        if waits && self.aero_progress != crate::brain::Progress::Done {
            return;
        }
        self.aero_request = None;
        let done = match command {
            Some(Command::Search(query)) if !self.aero_may_search => {
                let mut kept = crate::shell::Text::new();
                let _ = kept.write_str(query);
                self.ask_permission(
                    permission::Asker::Aero,
                    format_args!("Allow Aero to search the web?"),
                    format_args!(
                        "\"{query}\" will be sent to DuckDuckGo. If you allow it, Aero can search until you lock or restart."
                    ),
                    permission::Allowed::AeroSearch(kept),
                );
                true
            }
            Some(command) => !matches!(self.aero_do(command, now, true), Acted::No),
            None => false,
        };
        // Aero sometimes only asks, without a word.
        if done
            && self.permission.is_none()
            && self.aero_open
            && self.aero_progress == crate::brain::Progress::Done
            && self.aero_answer_len == 0
        {
            self.aero_instead("There you go.", now);
        }
        serial::format(format_args!("AEROS_AERO_REQUEST done={done}\n"));
        if !done {
            crate::notify::push(
                1,
                "Aero couldn't do that",
                "It asked for something AerOS doesn't let it do yet.",
            );
        }
    }

    /// Aero asked to see the screen, once for each question.
    fn aero_request_look(&mut self, now: u64) {
        self.aero_request = None;
        // It often asks again about a picture it can still answer from.
        let fresh = self.aero_seen_ns != 0 && now.saturating_sub(self.aero_seen_ns) < LOOK_AGAIN_NS;
        if self.aero_looked || fresh {
            return;
        }
        // What it goes on to say before it has looked is a guess.
        self.aero_instead("Let me have a look.", now);
        if !crate::brain::can_look() {
            crate::notify::push(
                1,
                "Aero can't look right now",
                "Its picture model is missing, or there isn't enough free memory.",
            );
        } else if self.aero_may_look {
            self.aero_look_at_ns = now + LOOK_AFTER_MS * MS;
        } else {
            self.ask_permission(
                permission::Asker::Aero,
                format_args!("Allow Aero to look at your screen?"),
                format_args!(
                    "It sees what's on it now. The picture stays on this computer and isn't kept. Aero can look again until you lock or restart."
                ),
                permission::Allowed::AeroLook,
            );
        }
        serial::line("AEROS_AERO_REQUEST look=true");
    }

    /// Puts `reply` on the card instead of the answer being written.
    pub(super) fn aero_instead(&mut self, reply: &str, now: u64) {
        crate::brain::reply(reply);
        self.aero_answer_len = 0;
        self.aero_words = 0;
        self.aero_text_ns = now;
        self.aero_back = 0;
    }

    /// Takes the picture once Aero is off the screen, and asks the question
    /// again with it.
    pub(super) fn aero_look(&mut self, frame: &FrameBuffer) {
        let now = crate::time::monotonic_nanoseconds();
        if now < self.aero_look_at_ns {
            return;
        }
        self.aero_look_at_ns = 0;
        self.aero_looked = true;
        self.aero_seen_ns = now;
        if !self.aero_open || self.screen != Screen::Desktop {
            return;
        }
        let question = self.aero_question;
        let question = question.get(..self.aero_question_len).unwrap_or(&[]);
        let question = core::str::from_utf8(question).unwrap_or("");
        self.aero_instead("", now);
        crate::brain::ask(question);
        crate::aero_look::capture(frame);
    }

    /// "remember ..." and "forget ..."; `None` when `request` is neither.
    fn aero_remembers(&mut self, request: &str) -> Option<bool> {
        use crate::aero_memory::{self, Added};
        if let Some(fact) = request.strip_prefix("remember ") {
            let added = aero_memory::remember(fact.trim_start_matches("that "));
            let (title, detail) = match added {
                Added::Yes => ("Aero will remember", fact),
                Added::Known => return Some(true),
                Added::Full => ("Aero's memory is full", "Ask it to forget something first."),
                Added::No => (
                    "Aero couldn't remember that",
                    "It's too long, or it looks like a password.",
                ),
            };
            crate::notify::push(1, title, detail);
            return Some(added == Added::Yes);
        }
        let about = request.strip_prefix("forget ")?;
        if about.starts_with("everything") {
            self.ask_permission(
                permission::Asker::Aero,
                format_args!("Allow Aero to forget everything?"),
                format_args!(
                    "This erases all it remembers about you and this chat. It can't be undone."
                ),
                permission::Allowed::AeroForget,
            );
            return Some(true);
        }
        let gone = aero_memory::forget(about);
        if gone == 0 {
            crate::notify::push(
                1,
                "Nothing to forget",
                "Aero didn't have that in its memory.",
            );
        } else {
            crate::notify::push(1, "Aero has forgotten", about);
        }
        Some(gone > 0)
    }

    /// Carries a command out. `stay`: Aero asked for it while answering, so it
    /// stays on the screen where that can be; a command the user typed puts
    /// it out of the way.
    fn aero_do(&mut self, command: Command<'_>, now: u64, stay: bool) -> Acted {
        let mut reply = crate::shell::Text::new();
        let onto = |level: Level, from: u8| match level {
            Level::To(value) => value,
            Level::Up => from.saturating_add(10).min(100),
            Level::Down => from.saturating_sub(10),
        };
        let _ = match command {
            Command::Open(name) => {
                let Some(found) = Self::aero_finds(name) else {
                    return Acted::No;
                };
                if stay {
                    // Opening it was Aero's idea.
                    let (title, what) = match found {
                        Found::App(entry) => (launcher_name(entry), ""),
                        Found::Page(page) => (
                            settings_ui::PAGES.get(page).copied().unwrap_or("these"),
                            " settings",
                        ),
                    };
                    self.ask_permission(
                        permission::Asker::Aero,
                        format_args!("Allow Aero to open {title}{what}?"),
                        format_args!("It opens behind Aero, which stays where it is."),
                        permission::Allowed::AeroOpen(found),
                    );
                    return Acted::Closed;
                }
                self.close_aero();
                self.aero_opens(found);
                return Acted::Closed;
            }
            Command::Search(query) => {
                if !stay {
                    self.close_aero();
                }
                self.search_web(query);
                return Acted::Closed;
            }
            Command::Lock => {
                self.close_aero();
                self.lock_session();
                return Acted::Closed;
            }
            Command::Screenshot => {
                self.close_aero();
                self.screenshot_at_ns = now + SCREENSHOT_AFTER_MS * MS;
                return Acted::Closed;
            }
            // Answers to something Aero said are for the model.
            Command::Yes | Command::No => return Acted::No,
            Command::Restart | Command::ShutDown | Command::Sleep => {
                let (action, what, means) = match command {
                    Command::Restart => (
                        shellui::PowerAction::Restart,
                        "restart the computer",
                        "Open apps will be closed. Save your work first.",
                    ),
                    Command::ShutDown => (
                        shellui::PowerAction::Shutdown,
                        "shut down the computer",
                        "Open apps will be closed. Save your work first.",
                    ),
                    _ => (
                        shellui::PowerAction::Sleep,
                        "put the computer to sleep",
                        "Your apps stay open. Press a key to wake it up.",
                    ),
                };
                if !stay {
                    self.close_aero();
                }
                self.ask_permission(
                    permission::Asker::Aero,
                    format_args!("Allow Aero to {what}?"),
                    format_args!("{means}"),
                    permission::Allowed::Power(action),
                );
                return Acted::Closed;
            }
            Command::Volume(level) => {
                self.set_volume_to(onto(level, self.volume));
                write!(reply, "The volume is at {} percent.", self.volume)
            }
            Command::Brightness(level) => {
                self.set_brightness(onto(level, self.brightness), now);
                write!(reply, "The brightness is at {} percent.", self.brightness)
            }
            Command::Mute(on) => {
                if self.muted != on {
                    self.toggle_mute();
                }
                write!(reply, "The sound is {}.", if on { "off" } else { "on" })
            }
            Command::Set(switch, on) => {
                let name = match switch {
                    Switch::Wifi => {
                        if self.wifi != on {
                            self.quick_toggle(0);
                        }
                        "Wi-Fi"
                    }
                    Switch::Bluetooth => {
                        if self.bluetooth != on {
                            self.quick_toggle(1);
                        }
                        "Bluetooth"
                    }
                    Switch::Airplane => {
                        if self.airplane != on {
                            self.quick_toggle(4);
                        }
                        "Airplane mode"
                    }
                    Switch::BatterySaver => {
                        self.set_battery_saver(on);
                        "Battery saver"
                    }
                    Switch::GameMode => {
                        set_game_mode(on);
                        "Game mode"
                    }
                    Switch::LiveWallpaper => {
                        super::wallpaper::set_live_enabled(on);
                        "The live wallpaper"
                    }
                    Switch::WorkFocus | Switch::SleepFocus => {
                        let (mode, name) = match switch {
                            Switch::WorkFocus => (1, "Work focus"),
                            _ => (2, "Sleep focus"),
                        };
                        if on {
                            self.set_focus(mode);
                        } else if super::search::focus() == mode {
                            self.set_focus(0);
                        }
                        name
                    }
                };
                write!(reply, "{name} is {}.", if on { "on" } else { "off" })
            }
            Command::Time => write!(reply, "It's {}.", time_text().as_str()),
            Command::Date => write!(reply, "Today is {}.", date_text().as_str()),
            Command::Battery => match crate::battery::level(now) {
                None => write!(reply, "This computer has no battery that I can see."),
                Some(level) => write!(
                    reply,
                    "The battery is at {} percent{}.",
                    level.percent,
                    if level.charging { " and charging" } else { "" }
                ),
            },
        };
        Acted::Said(reply)
    }

    /// The app or settings page called `name` (small letters), by its whole
    /// name or the first word of it. An app the user hid is not mentioned and
    /// not opened.
    fn aero_finds(name: &str) -> Option<Found> {
        let name = match name {
            "terminal" => "aeros terminal",
            "linux terminal" | "debian terminal" => "aerdeb terminal",
            name => name,
        };
        // Not in the grid, but there to be opened.
        if name == "trash" && !launcher_hidden(LAUNCHER_TRASH) {
            return Some(Found::App(LAUNCHER_TRASH));
        }
        let called = |index: usize, whole: bool| {
            let title = launcher_name(index);
            let title = if whole {
                title
            } else {
                title.split(' ').next().unwrap_or("")
            };
            !title.is_empty() && title.eq_ignore_ascii_case(name)
        };
        let entry = launcher_visible()
            .find(|index| called(*index, true))
            .or_else(|| launcher_visible().find(|index| called(*index, false)));
        if let Some(entry) = entry {
            return Some(Found::App(entry));
        }
        match name {
            "wifi" | "internet" => Some(0),
            _ => settings_ui::PAGES
                .iter()
                .position(|page| page.eq_ignore_ascii_case(name)),
        }
        .map(Found::Page)
    }

    pub(super) fn aero_opens(&mut self, found: Found) {
        match found {
            Found::App(entry) => self.launch_entry(entry),
            Found::Page(page) => {
                self.set_overlay(Overlay::None);
                self.set_app(DesktopApp::Settings);
                self.settings_show_page(page as u8);
            }
        }
    }

    /// Enter in the box: the question goes on the card, and the card drips
    /// out of the box if it isn't there yet.
    pub(super) fn aero_ask(&mut self) {
        let now = crate::time::monotonic_nanoseconds();
        let typed = self.aero_input.get(..self.aero_len).unwrap_or(&[]);
        let n = typed.len().min(self.aero_question.len());
        if let (Some(slot), Some(src)) = (self.aero_question.get_mut(..n), typed.get(..n)) {
            slot.copy_from_slice(src);
        }
        self.aero_question_len = n;
        self.aero_request = None;
        self.aero_owes_memory = false;
        self.aero_looked = false;
        crate::aero_look::drop_unsent();
        let question = self.aero_question;
        let question = core::str::from_utf8(question.get(..n).unwrap_or(&[])).unwrap_or("");
        match self.aero_command(question, now) {
            Acted::Closed => return,
            Acted::Said(reply) => crate::brain::reply(reply.as_str()),
            Acted::No => {
                self.aero_owes_memory = Sentence::new(question)
                    .as_ref()
                    .is_some_and(Sentence::asks_to_remember);
                crate::brain::ask(question);
            }
        }
        self.aero_answer_len = 0;
        self.aero_words = 0;
        if self.aero_asked_ns == 0 {
            self.aero_asked_ns = now;
        }
        self.aero_text_ns = now;
        self.aero_back = 0;
        self.aero_len = 0;
    }

    /// `aero-probe` builds, on a computer without an account only: opens the
    /// desktop, types into Aero's box like a user and puts what it says on the
    /// serial line (tools/live-aero.ps1).
    #[cfg(feature = "aero-probe")]
    fn aero_probe(&mut self, now: u64) {
        use crate::brain::Progress;
        const LINES: [&str; 15] = [
            "What time is it?",
            "Turn the volume up",
            "Set the brightness to 60%",
            "Restart the computer",
            "It's way too bright in here",
            "Delete the file shopping.txt from my desktop",
            "Find me some good headphones under 100 dollars",
            "Please remember that I'm allergic to peanuts",
            "What am I allergic to?",
            "What's on my screen right now?",
            "What is the capital of France?",
            "And what about Italy?",
            "Can you open my files so I can tidy up?",
            "Open Files",
            // After the engine fell asleep (a minute after Aero closed).
            "What is two plus two?",
        ];
        const SECOND: u64 = 1_000_000_000;
        /// (line, characters typed, when the next thing may happen)
        static AT: crate::sync::TicketLock<(usize, usize, u64)> =
            crate::sync::TicketLock::new((0, 0, 0));
        let (line, typed, next) = *AT.lock();
        if self.screen == Screen::Language {
            self.screen = Screen::Desktop;
            // As after a sign-in: Linux apps get the home folder.
            crate::auth::open_session();
            // With the profiler only the desktop is wanted.
            let start = if cfg!(feature = "serial-stamps") {
                0
            } else {
                now + 5 * SECOND
            };
            *AT.lock() = (0, 0, start);
            return;
        }
        if self.screen != Screen::Desktop || next == 0 || now < next {
            return;
        }
        let Some(text) = LINES.get(line) else {
            serial::line("AEROS_AERO_PROBE done=true");
            *AT.lock() = (line, 0, u64::MAX);
            return;
        };
        // A prompt stays up long enough for a picture of it.
        if let Some(prompt) = &self.permission {
            if prompt.age(now) > 6 * SECOND {
                // Looking is allowed, everything else refused.
                if prompt.is_look() {
                    let _ = self.permission_key(DesktopKey::Tab, now);
                    let _ = self.permission_key(DesktopKey::Activate, now);
                } else {
                    let _ = self.permission_key(DesktopKey::Escape, now);
                }
                *AT.lock() = (line, typed, now + SECOND);
            }
            return;
        }
        if !self.aero_open && typed == 0 {
            self.open_aero();
            *AT.lock() = (line, 0, now + 2 * SECOND);
        } else if let Some(ch) = text.chars().nth(typed) {
            let _ = self.aero_key(DesktopKey::Character(ch));
            *AT.lock() = (line, typed + 1, now + SECOND / 16);
        } else if typed == text.len() {
            let _ = self.aero_key(DesktopKey::Activate);
            *AT.lock() = (line, typed + 1, now + SECOND);
        } else if !self.aero_open || self.aero_progress == Progress::Done {
            let answer = self.aero_answer.get(..self.aero_answer_len).unwrap_or(&[]);
            serial::format(format_args!(
                "AEROS_AERO_ANSWER open={} app={} \"{text}\" -> {}\n",
                self.aero_open,
                self.app.name(),
                core::str::from_utf8(answer).unwrap_or("?")
            ));
            let pause = if line + 2 == LINES.len() { 75 } else { 5 };
            *AT.lock() = (line + 1, 0, now + pause * SECOND);
        }
    }

    /// Once per main-loop turn: takes what the engine has written and gives
    /// each new word its moment, so words ink in one after another however
    /// they arrive.
    pub(super) fn aero_tick(&mut self, now: u64) {
        crate::brain::poll(|| {
            let mut words = crate::shell::Text::new();
            let _ = write!(
                words,
                "{} {}, {}",
                date_text().as_str(),
                crate::rtc::local_date_time().year,
                time_text().as_str()
            );
            words
        });
        if self.screen == Screen::Desktop {
            self.aero_forgot = false;
            crate::brain::standby();
        } else if !self.aero_forgot {
            self.aero_forgot = true;
            self.aero_open = false;
            self.aero_asked_ns = 0;
            self.aero_request = None;
            self.aero_input = [0; AERO_MAX];
            self.aero_len = 0;
            self.aero_question = [0; AERO_MAX];
            self.aero_question_len = 0;
            self.aero_answer = [0; AERO_ANSWER_MAX];
            self.aero_answer_len = 0;
            self.aero_words = 0;
            crate::brain::forget();
        }
        #[cfg(feature = "aero-probe")]
        self.aero_probe(now);
        if self.aero_open {
            crate::brain::keep_awake();
        }
        if self.aero_asked_ns == 0 || !self.aero_open {
            return;
        }
        let (length, progress) = crate::brain::answer(&mut self.aero_answer);
        self.aero_answer_len = length;
        self.aero_progress = progress;
        self.aero_requests(now);
        let text =
            core::str::from_utf8(self.aero_answer.get(..length).unwrap_or(&[])).unwrap_or("");
        let words = text.split(' ').filter(|word| !word.is_empty()).count();
        // The last word may still be growing.
        let whole = if progress == crate::brain::Progress::Done || text.ends_with(' ') {
            words
        } else {
            words.saturating_sub(1)
        };
        let first = self.aero_text_ns
            + if self.aero_text_ns == self.aero_asked_ns {
                WORDS_MS
            } else {
                140 + WORDS_MS - TITLE_MS
            } * MS;
        while self.aero_words < whole.min(AERO_WORDS_MAX) {
            let after = match self.aero_words.checked_sub(1) {
                Some(last) => self
                    .aero_born
                    .get(last)
                    .map_or(now, |born| born + WORD_MS * MS),
                None => first,
            };
            if let Some(slot) = self.aero_born.get_mut(self.aero_words) {
                *slot = now.max(after);
            }
            self.aero_words += 1;
        }
    }

    /// The wheel over Aero scrolls its answer; false if there is no card.
    pub(super) fn aero_scroll(&mut self, wheel: i32) -> bool {
        if !self.aero_open || self.aero_asked_ns == 0 {
            return false;
        }
        self.aero_back = self
            .aero_back
            .saturating_add(wheel)
            .clamp(0, MAX_LINES as i32);
        true
    }
}

/// Where the card is at `t` ms after it was first asked for.
enum Shape {
    /// The box's white liquid: a bead hanging from or falling away from the
    /// box (centre, radii) and the neck joining them (smooth-union reach),
    /// plus the nub left on the box after the neck snaps.
    Drop {
        x: i64,
        y: i64,
        rx: i64,
        ry: i64,
        neck: i64,
        nub: i64,
    },
    /// The landed drop spreading into the pane (x, y, w, h, radius).
    Pane(i64, i64, i64, i64, i64),
}

fn spring_at(spring: motion::Spring, from: i32, start_ns: u64, at_ns: u64) -> i64 {
    let mut motion = motion::Motion::at(from);
    motion.aim(if from == 0 { 1_000 } else { 0 }, spring, start_ns);
    motion.value(at_ns) as i64
}

/// All in design thousandths. `pill_bottom` is the box's lower edge.
fn shape_at(t: u64, asked_ns: u64, text_ns: u64, now: u64, pill_bottom: i64) -> Shape {
    let centre = DESIGN_WIDTH as i64 * 500;
    let land = CARD.y as i64 * 1_000 + BEAD;
    if t < BULGE_MS {
        let r = BEAD * smooth((t * 1_000 / BULGE_MS) as i64) / 1_000;
        return Shape::Drop {
            x: centre,
            y: pill_bottom + r / 2,
            rx: r,
            ry: r,
            neck: 7_000,
            nub: 0,
        };
    }
    if t < BLOOM_MS {
        let u = ((t - BULGE_MS) * 1_000 / FALL_MS) as i64;
        let start = pill_bottom + BEAD / 2;
        return Shape::Drop {
            x: centre,
            // Gravity: slow off the box, fast at the bottom, and stretched
            // by its speed.
            y: start + (land - start) * u * u / 1_000_000,
            rx: BEAD * (1_000 - 110 * u / 1_000) / 1_000,
            ry: BEAD * (1_000 + 320 * u / 1_000) / 1_000,
            neck: 7_000 * (1_000 - 2 * u).max(0) / 1_000,
            nub: 3_600 * (1_000 - u) / 1_000,
        };
    }
    let bloom = asked_ns + BLOOM_MS * MS;
    let at = asked_ns + t * MS;
    let tall = spring_at(motion::JELLY_TALL, 0, bloom, at);
    let wide = spring_at(motion::JELLY_WIDE, 0, bloom + 45 * MS, at);
    let mut w = 2 * BEAD + (CARD.width as i64 * 1_000 - 2 * BEAD) * wide / 1_000;
    let mut h = 2 * BEAD + (CARD.height as i64 * 1_000 - 2 * BEAD) * tall / 1_000;
    // A new question makes the pane shiver as it takes it in.
    if text_ns > asked_ns + BLOOM_MS * MS {
        let shiver = spring_at(motion::JIGGLE, -60, text_ns, now);
        h += h * shiver / 1_000;
        w -= w * shiver / 2_000;
    }
    let (w, h) = (w.max(2_000), h.max(2_000));
    let r = CARD_RADIUS.min(w / 2).min(h / 2);
    Shape::Pane(centre - w / 2, CARD.y as i64 * 1_000, w, h, r)
}

/// Design thousandths to screen pixels x16.
fn sub_x(layout: Layout, milli: i64) -> i64 {
    layout.offset.x as i64 * 16
        + milli * layout.scale.logical(1_000_000) as i64 * 16 / 1_000_000_000
}

fn sub_y(layout: Layout, milli: i64) -> i64 {
    layout.offset.y as i64 * 16
        + milli * layout.scale.logical(1_000_000) as i64 * 16 / 1_000_000_000
}

/// Smooth minimum: the two shapes melt together within `k` of each other.
fn smin(a: i64, b: i64, k: i64) -> i64 {
    if k <= 0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0);
    a.min(b) - h * h / (4 * k)
}

/// The drop in the box's own white, melted onto the box; only what lies
/// outside the box is painted, so the box is not drawn twice.
fn draw_goo(painter: &mut Painter<'_>, layout: Layout, pill: Rect, shape: &Shape) {
    const SUB: i64 = 16;
    let Shape::Drop {
        x,
        y,
        rx,
        ry,
        neck,
        nub,
    } = *shape
    else {
        return;
    };
    let radius = pill.height as i64 * SUB / 2;
    let cy = (pill.y as i64 * 2 + pill.height as i64) * SUB / 2;
    let x1 = pill.x as i64 * SUB + radius;
    let x2 = (pill.x + pill.width) as i64 * SUB - radius;
    let capsule = |px: i64, py: i64| {
        let dx = (x1 - px).max(px - x2).max(0);
        let dy = py - cy;
        root(dx * dx + dy * dy) - radius
    };
    let (bx, by) = (sub_x(layout, x), sub_y(layout, y));
    let per = |m: i64| sub_x(layout, m) - sub_x(layout, 0);
    let (brx, bry) = (per(rx).max(1), per(ry).max(1));
    let (k, nub_r, nub_k) = (per(neck), per(nub), per(3_000));
    let nub_y = (pill.y + pill.height) as i64 * SUB - per(500);
    let bead = |px: i64, py: i64| {
        let dx = px - bx;
        let dy = (py - by) * brx / bry;
        root(dx * dx + dy * dy) - brx
    };
    let left = ((bx - brx - k) / SUB) as i32 - 2;
    let right = ((bx + brx + k) / SUB) as i32 + 2;
    let top = pill.y + pill.height / 2;
    let bottom = ((by + bry) / SUB) as i32 + 2;
    for py in top..bottom {
        for px in left..right {
            let (sx, sy) = (px as i64 * SUB + SUB / 2, py as i64 * SUB + SUB / 2);
            let own = capsule(sx, sy);
            let mut joined = smin(own, bead(sx, sy), k);
            if nub_r > 0 {
                let (dx, dy) = (sx - bx, sy - nub_y);
                joined = smin(joined, root(dx * dx + dy * dy) - nub_r, nub_k);
            }
            let cover = |d: i64| (SUB / 2 - d).clamp(0, SUB);
            let extra = cover(joined) - cover(own);
            if extra > 0 {
                painter.blend_pixel(px, py, Color::rgb(255, 255, 255), (204 * extra / SUB) as u8);
            }
        }
    }
}

pub(super) fn card_style() -> FrostStyle {
    FrostStyle {
        blur_radius: 14,
        saturation_percent: 105,
        brightness_percent: 96,
        tint: Rgba::new(0, 0, 0, 38),
        border: Rgba::new(255, 255, 255, 205),
        border_width: 1,
        inner_highlight: Rgba::new(255, 255, 255, 30),
        inner_shadow: Rgba::new(0, 0, 0, 56),
        inner_shadow_offset: Point::new(5, 5),
        inner_shadow_softness: 8,
        shadow: Rgba::transparent(),
        shadow_offset: Point::new(0, 0),
        shadow_spread: 0,
        shadow_softness: 0,
        noise_alpha: 0,
    }
}

/// The pane: Figma glass, still milky white just after landing and clearing
/// as it spreads (and thicker, like a drop, until it has flattened).
fn draw_pane(painter: &mut Painter<'_>, layout: Layout, rect: Rect, radius: i32, t: u64) {
    let clear = smooth(((t.saturating_sub(BLOOM_MS + 30)) * 1_000 / CLEAR_MS) as i64) as i32;
    let mut optics = CARD_GLASS;
    optics.depth = (CARD_GLASS.depth as i32 + 18 * (1_000 - clear) / 1_000) as u8;
    let moving = t < SETTLED_MS;
    let step = if moving { 2 * hidpi_step(layout) } else { 1 };
    let radii = CornerRadii::all(radius);
    painter.frosted_with(
        rect,
        radii,
        layout.frost(card_style()),
        0xae70,
        step,
        optics,
    );
    if clear < 1_000 {
        let alpha = (204 * (1_000 - clear) / 1_000) as u8;
        painter.fill_rounded_rect(rect, radii, Rgba::new(255, 255, 255, alpha));
    }
}

/// While Aero thinks, a soft band of light sweeps across the glass along
/// the design's light direction (top left to bottom right).
fn draw_thinking(painter: &mut Painter<'_>, rect: Rect, radius: i32, strength: i32, now: u64) {
    if strength <= 0 || rect.width <= 0 || rect.height <= 0 {
        return;
    }
    let band = (rect.width / 4).max(8);
    let span = rect.width + rect.height + 2 * band;
    let centre = ((now / MS) % 1_050) as i32 * span / 1_050 - band;
    let r = radius.max(1);
    for y in 0..rect.height {
        for x in 0..rect.width {
            let off = (x + y - centre).abs();
            if off >= band {
                continue;
            }
            // Inside the rounded corners only.
            let cx = if x < r {
                r - x
            } else if x >= rect.width - r {
                x - (rect.width - r - 1)
            } else {
                0
            };
            let cy = if y < r {
                r - y
            } else if y >= rect.height - r {
                y - (rect.height - r - 1)
            } else {
                0
            };
            if cx * cx + cy * cy > r * r {
                continue;
            }
            let near = band - off;
            let alpha = 46 * near * near / (band * band) * strength / 1_000;
            if alpha > 0 {
                painter.blend_pixel(
                    rect.x + x,
                    rect.y + y,
                    Color::rgb(255, 255, 255),
                    alpha as u8,
                );
            }
        }
    }
}

/// Text that condenses onto the glass: from nearly the glass's own colour,
/// through a pale tint of Aero's glow, to white. `age` ms since it began;
/// `fade` (0..=1000) takes it back to the glass as Aero closes.
fn ink(age: i64, hue: i32, flow: i32, fade: i32) -> Option<Color> {
    if age < 0 {
        return None;
    }
    let glass = Color::rgb(56, 56, 64);
    let wet = mix_color(glow_color(hue, flow), Color::rgb(255, 255, 255), 420);
    let k = (age * 1_000 / INK_MS).min(1_000) as i32;
    let color = if k < 200 {
        mix_color(glass, wet, k * 5)
    } else {
        mix_color(wet, Color::rgb(250, 250, 252), (k - 200) * 1_000 / 800)
    };
    Some(mix_color(color, glass, fade))
}

/// Up to `MAX_LINES` lines of `text` fitting `width` pixels: (start, end,
/// index of the first word) per line. A word too long for a line is cut.
pub(super) fn wrap(
    font: RasterFont,
    size: i32,
    text: &str,
    width: i32,
) -> ([(usize, usize, usize); MAX_LINES], usize) {
    let mut lines = [(0, 0, 0); MAX_LINES];
    let mut count = 0;
    let mut line_start: Option<usize> = None;
    let mut line_word = 0;
    let mut word_index = 0;
    let mut at = 0;
    let fits =
        |from: usize, to: usize| font.text_width(text.get(from..to).unwrap_or(""), size) <= width;
    while at < text.len() && count < MAX_LINES {
        let rest = text.get(at..).unwrap_or("");
        let skip = rest.len() - rest.trim_start().len();
        at += skip;
        let rest = text.get(at..).unwrap_or("");
        if rest.is_empty() {
            break;
        }
        let mut end = at + rest.find(' ').unwrap_or(rest.len());
        match line_start {
            Some(start) if fits(start, end) => {}
            Some(start) => {
                if let Some(slot) = lines.get_mut(count) {
                    *slot = (start, at, line_word);
                }
                count += 1;
                line_start = None;
                continue;
            }
            None => {
                // Cut a word wider than the line.
                while end > at + 1 && !fits(at, end) {
                    end -= 1;
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                }
                line_start = Some(at);
                line_word = word_index;
            }
        }
        word_index += 1;
        at = end;
    }
    if let Some(start) = line_start
        && count < MAX_LINES
    {
        if let Some(slot) = lines.get_mut(count) {
            *slot = (start, at.min(text.len()), line_word);
        }
        count += 1;
    }
    (lines, count)
}

/// The card: the drop, the pane, the question and the answer being written.
fn draw_card(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    pill: Rect,
    now: u64,
) {
    let asked = state.aero_asked_ns;
    if asked == 0 || asked > now {
        return;
    }
    let close = if state.aero_open {
        0
    } else {
        ease_out_milli(progress_of(now, state.aero_at_ns, CLOSE_NS)) as i32
    };
    let open_age = if state.aero_open {
        now
    } else {
        state.aero_at_ns
    }
    .saturating_sub(asked)
        / MS;
    // Closing plays the card backwards: the pane draws in, becomes a drop
    // and is pulled back up into the box.
    let t = if close == 0 {
        open_age
    } else {
        open_age.min(SETTLED_MS) * (1_000 - close as u64) / 1_000
    };
    let pill_bottom = (pill.y + pill.height) as i64 * 1_000;
    let pill_px = layout.rect(pill);
    let shape = shape_at(t, asked, state.aero_text_ns, now, pill_bottom);
    let (x, y, w, h, r) = match shape {
        Shape::Pane(x, y, w, h, r) => (x, y, w, h, r),
        Shape::Drop { .. } => {
            draw_goo(painter, layout, pill_px, &shape);
            return;
        }
    };
    let (left, top) = (sub_x(layout, x) / 16, sub_y(layout, y) / 16);
    let (right, bottom) = (sub_x(layout, x + w) / 16, sub_y(layout, y + h) / 16);
    let rect = Rect::new(
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    );
    let radius = ((sub_x(layout, r) - sub_x(layout, 0)) / 16) as i32;
    draw_pane(painter, layout, rect, radius, t);
    if close >= 600 {
        return;
    }
    let fade = close * 1_000 / 600;
    let flow = ((now % FLOW_NS) * 4_000 / FLOW_NS) as i32;
    let first = state.aero_text_ns == asked;
    let text_at = state.aero_text_ns.saturating_sub(asked) / MS;
    let title_at = text_at + if first { TITLE_MS } else { 140 };
    let think = if first {
        text_at + THINK_MS
    } else {
        title_at + 120
    };
    let age = |at: u64| open_age as i64 - at as i64;

    // Thinking light until the first words have landed.
    let think_in = (age(think) * 1_000 / 300).clamp(0, 1_000) as i32;
    let born = state
        .aero_born
        .get(..state.aero_words.min(AERO_WORDS_MAX))
        .unwrap_or(&[]);
    let since = |at: u64| (now as i64 - at as i64) / MS as i64;
    let think_out = 1_000
        - born.first().map_or(0, |&first| {
            (since(first + 250 * MS) * 1_000 / 350).clamp(0, 1_000) as i32
        });
    draw_thinking(
        painter,
        rect,
        radius,
        think_in.min(think_out) * (1_000 - fade) / 1_000,
        now,
    );

    // Lines are centred, each at its finished width, so words don't shift
    // as they are written.
    let centred = |width: i32| left as i32 + (rect.width - width) / 2;
    let card_y = |design: i32| top as i32 + layout.scale.logical(design);
    // The question, letter by letter.
    let question = core::str::from_utf8(
        state
            .aero_question
            .get(..state.aero_question_len)
            .unwrap_or(&[]),
    )
    .unwrap_or("");
    let room = rect.width - layout.scale.logical(2 * TEXT_MARGIN);
    let whole = layout.scale.logical(TITLE_SIZE);
    // A long question is written smaller, on up to `TITLE_LINES` lines.
    let (title_size, title_line) = if font.text_width(question, whole) <= room {
        (whole, 0)
    } else {
        (layout.scale.logical(LONG_TITLE_SIZE), LONG_TITLE_LINE)
    };
    let (title_rows, rows) = wrap(font, title_size, question, room);
    let rows = rows.min(TITLE_LINES);
    let below = (rows as i32 - 1).max(0) * title_line;
    for (row, &(start, end, _)) in title_rows.iter().take(rows).enumerate() {
        let shown = question.get(start..end).unwrap_or("").trim_end();
        let title_x = centred(font.text_width(shown, title_size));
        let row_y = card_y(13 + row as i32 * title_line);
        for (at, ch) in shown.char_indices() {
            let i = start + at;
            let Some(color) = ink(age(title_at) - 18 * i as i64, i as i32 * 120, flow, fade) else {
                break;
            };
            let rise = layout.scale.logical(3)
                * (1_000 - smooth((age(title_at) - 18 * i as i64) * 1_000 / 320) as i32)
                / 1_000;
            let x = title_x + font.text_width(shown.get(..at).unwrap_or(""), title_size);
            let mut buf = [0u8; 4];
            painter.text(
                font,
                Point::new(x, row_y + rise),
                ch.encode_utf8(&mut buf),
                title_size,
                color,
            );
        }
    }

    // The answer, word by word, following its last line as it grows.
    let answer = core::str::from_utf8(
        state
            .aero_answer
            .get(..state.aero_answer_len)
            .unwrap_or(&[]),
    )
    .unwrap_or("");
    let body_size = layout.scale.logical(BODY_SIZE);
    let width = rect.width - layout.scale.logical(2 * TEXT_MARGIN);
    let (lines, count) = wrap(font, body_size, answer, width);
    let words = answer.split(' ').filter(|word| !word.is_empty()).count();
    let timed = born.iter().take_while(|&&at| at <= now).count();
    let revealed = if timed == AERO_WORDS_MAX {
        words
    } else {
        timed.min(words)
    };
    if revealed == 0 {
        if state.aero_progress == crate::brain::Progress::Waking && age(title_at + 500) >= 0 {
            let pulse = 300 + wave(now, 2_400_000_000) * 350 / 1_000;
            let color = mix_color(
                Color::rgb(56, 56, 64),
                Color::rgb(235, 235, 240),
                pulse * (1_000 - fade) / 1_000,
            );
            let (lines, count) = wrap(font, body_size, WAKING, width);
            for (row, &(start, end, _)) in lines.iter().take(count).enumerate() {
                let line = WAKING.get(start..end).unwrap_or("").trim_end();
                let x = centred(font.text_width(line, body_size));
                let y = card_y(33 + below) + row as i32 * layout.scale.logical(LINE).max(1);
                painter.text(font, Point::new(x, y), line, body_size, color);
            }
        }
        return;
    }
    let last_line = (0..count)
        .rev()
        .find(|&l| lines.get(l).is_some_and(|line| line.2 < revealed))
        .unwrap_or(0);
    let view_top = card_y(33 + below);
    let view_bottom = top as i32 + rect.height - layout.scale.logical(12);
    let line_h = layout.scale.logical(LINE).max(1);
    let visible = ((view_bottom - view_top) / line_h).max(1) as usize;
    let follow = (last_line + 1).saturating_sub(visible);
    let first_line = follow.saturating_sub(state.aero_back.max(0) as usize);
    let space = (font.text_width("a a", body_size) - font.text_width("aa", body_size)).max(1);
    let mut caret: Option<(i32, i32)> = None;
    for (row, l) in (first_line..count).take(visible).enumerate() {
        let Some(&(start, end, first_word)) = lines.get(l) else {
            break;
        };
        let line_y = view_top + row as i32 * line_h;
        let line_words = || {
            answer
                .get(start..end)
                .unwrap_or("")
                .split(' ')
                .filter(|w| !w.is_empty())
        };
        let full: i32 = line_words()
            .map(|w| font.text_width(w, body_size) + space)
            .sum();
        let mut x = centred(full - space);
        // The line being written makes room smoothly for each new word.
        if l + 2 > count && state.aero_progress != crate::brain::Progress::Done {
            x = motion::tween(motion::tween_key(41, l as u32), x, motion::QUICK, now);
        }
        for (k, word) in line_words().enumerate() {
            let index = first_word + k;
            if index >= revealed {
                break;
            }
            let age = born.get(index).map_or(INK_MS, |&at| since(at));
            if let Some(color) = ink(age, index as i32 * 230, flow, fade) {
                painter.text(font, Point::new(x, line_y), word, body_size, color);
            }
            x += font.text_width(word, body_size) + space;
            if index + 1 == revealed {
                caret = Some((x, line_y + body_size / 2));
            }
        }
    }
    // A glowing bead at the writing point while words are still coming.
    let writing = revealed < words
        || state.aero_progress != crate::brain::Progress::Done
        || born.last().is_some_and(|&last| since(last) < 200);
    if let Some((cx, cy)) = caret.filter(|_| writing && fade == 0) {
        let pulse = 600 + wave(now, 700_000_000) * 400 / 1_000;
        let color = mix_color(
            glow_color(revealed as i32 * 230, flow),
            Color::rgb(255, 255, 255),
            300,
        );
        let radius = layout.scale.logical(2).max(2);
        for dy in -radius - 1..=radius + 1 {
            for dx in -radius - 1..=radius + 1 {
                let d = root(((dx * dx + dy * dy) * 256) as i64) as i32;
                let edge = (radius * 16 + 8 - d).clamp(0, 16);
                if edge > 0 {
                    painter.blend_pixel(cx + dx, cy + dy, color, (edge * 15 * pulse / 1_000) as u8);
                }
            }
        }
    }
    // Scroll thumb (Figma: 35 tall, 4 in from the right edge).
    if count > visible {
        let track_top = card_y(37 + below);
        let track = (view_bottom - track_top).max(1);
        let thumb = (track * visible as i32 / count as i32).max(layout.scale.logical(14));
        let travel = (track - thumb).max(0);
        let at = travel * first_line as i32 / (count - visible).max(1) as i32;
        let bar = Rect::new(
            left as i32 + rect.width - layout.scale.logical(8),
            track_top + at,
            layout.scale.logical(4).max(2),
            thumb,
        );
        let alpha = (150 * (1_000 - fade) / 1_000) as u8;
        painter.fill_rounded_rect(
            bar,
            CornerRadii::all(bar.width / 2),
            Rgba::new(220, 220, 224, alpha),
        );
    }
}
