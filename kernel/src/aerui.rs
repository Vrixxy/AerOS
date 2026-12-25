use crate::font::RasterFont;
use crate::framebuffer::{Color, FrameBuffer};
use crate::sync::TicketLock;

pub const MAX_FROST_PIXELS: usize = 1_048_576;
const MAX_BLUR_RADIUS: u8 = 64;
/// Below this many pixels the CPU blur is cheaper than a GPU round trip.
const GPU_FROST_MIN_PIXELS: usize = 3_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }

    pub fn valid(self) -> bool {
        self.width >= 0 && self.height >= 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_origin_size(origin: Point, size: Size) -> Self {
        Self::new(origin.x, origin.y, size.width, size.height)
    }

    pub fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub fn contains(self, point: Point) -> bool {
        self.width > 0
            && self.height > 0
            && point.x >= self.x
            && point.y >= self.y
            && point.x < self.right()
            && point.y < self.bottom()
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > left && bottom > top).then_some(Self::new(left, top, right - left, bottom - top))
    }

    pub fn inset(self, insets: Insets) -> Option<Self> {
        let width = self
            .width
            .checked_sub(insets.left)?
            .checked_sub(insets.right)?;
        let height = self
            .height
            .checked_sub(insets.top)?
            .checked_sub(insets.bottom)?;
        (width >= 0 && height >= 0).then_some(Self::new(
            self.x.checked_add(insets.left)?,
            self.y.checked_add(insets.top)?,
            width,
            height,
        ))
    }

    pub fn expand(self, amount: i32) -> Self {
        Self::new(
            self.x.saturating_sub(amount),
            self.y.saturating_sub(amount),
            self.width.saturating_add(amount.saturating_mul(2)),
            self.height.saturating_add(amount.saturating_mul(2)),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Insets {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Insets {
    pub const fn all(value: i32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    pub const fn symmetric(vertical: i32, horizontal: i32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CornerRadii {
    pub top_left: i32,
    pub top_right: i32,
    pub bottom_right: i32,
    pub bottom_left: i32,
}

impl CornerRadii {
    pub const fn all(value: i32) -> Self {
        Self {
            top_left: value,
            top_right: value,
            bottom_right: value,
            bottom_left: value,
        }
    }

    pub const fn new(top_left: i32, top_right: i32, bottom_right: i32, bottom_left: i32) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    pub fn fit(self, bounds: Rect) -> Self {
        if bounds.width <= 0 || bounds.height <= 0 {
            return Self::all(0);
        }
        let mut radii = [
            self.top_left.max(0),
            self.top_right.max(0),
            self.bottom_right.max(0),
            self.bottom_left.max(0),
        ];
        let horizontal = (radii[0] + radii[1]).max(radii[3] + radii[2]).max(1);
        let vertical = (radii[0] + radii[3]).max(radii[1] + radii[2]).max(1);
        let numerator = if horizontal > bounds.width || vertical > bounds.height {
            (bounds.width as i64 * 1_000 / horizontal as i64)
                .min(bounds.height as i64 * 1_000 / vertical as i64)
                .clamp(0, 1_000)
        } else {
            1_000
        };
        for radius in &mut radii {
            *radius = (*radius as i64 * numerator / 1_000) as i32;
        }
        Self::new(radii[0], radii[1], radii[2], radii[3])
    }

    pub fn inset(self, amount: i32) -> Self {
        Self::new(
            self.top_left.saturating_sub(amount).max(0),
            self.top_right.saturating_sub(amount).max(0),
            self.bottom_right.saturating_sub(amount).max(0),
            self.bottom_left.saturating_sub(amount).max(0),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    pub const fn opaque(red: u8, green: u8, blue: u8) -> Self {
        Self::new(red, green, blue, 255)
    }

    pub const fn transparent() -> Self {
        Self::new(0, 0, 0, 0)
    }

    pub fn color(self) -> Color {
        Color::rgb(self.red, self.green, self.blue)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Scale(u16);

impl Scale {
    pub const ONE: Self = Self(1_024);

    pub fn from_milli(value: u16) -> Option<Self> {
        (500..=4_000)
            .contains(&value)
            .then_some(Self(((value as u32 * 1_024 + 500) / 1_000) as u16))
    }

    /// This scale times `milli` / 1000, for things growing in or out.
    pub fn scaled_by(self, milli: i32) -> Self {
        Self((self.0 as i64 * milli.max(1) as i64 / 1_000).clamp(1, u16::MAX as i64) as u16)
    }

    pub fn logical(self, value: i32) -> i32 {
        let scaled = value as i64 * self.0 as i64;
        if scaled >= 0 {
            ((scaled + 512) / 1_024) as i32
        } else {
            ((scaled - 512) / 1_024) as i32
        }
    }

    pub fn invert(self, value: i32) -> i32 {
        let divisor = self.0.max(1) as i64;
        let scaled = value as i64 * 1_024;
        if scaled >= 0 {
            ((scaled + divisor / 2) / divisor) as i32
        } else {
            ((scaled - divisor / 2) / divisor) as i32
        }
    }

    pub fn size(self, value: Size) -> Size {
        Size::new(self.logical(value.width), self.logical(value.height))
    }

    pub fn rect(self, value: Rect) -> Rect {
        Rect::new(
            self.logical(value.x),
            self.logical(value.y),
            self.logical(value.width),
            self.logical(value.height),
        )
    }

    pub fn radii(self, value: CornerRadii) -> CornerRadii {
        CornerRadii::new(
            self.logical(value.top_left),
            self.logical(value.top_right),
            self.logical(value.bottom_right),
            self.logical(value.bottom_left),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FrostStyle {
    pub blur_radius: u8,
    pub saturation_percent: u16,
    pub brightness_percent: u16,
    pub tint: Rgba,
    pub border: Rgba,
    pub border_width: u8,
    pub inner_highlight: Rgba,
    pub inner_shadow: Rgba,
    pub inner_shadow_offset: Point,
    pub inner_shadow_softness: u8,
    pub shadow: Rgba,
    pub shadow_offset: Point,
    pub shadow_spread: u8,
    pub shadow_softness: u8,
    pub noise_alpha: u8,
}

impl FrostStyle {
    pub const CLEAR: Self = Self {
        blur_radius: 0,
        saturation_percent: 100,
        brightness_percent: 100,
        tint: Rgba::transparent(),
        border: Rgba::transparent(),
        border_width: 0,
        inner_highlight: Rgba::transparent(),
        inner_shadow: Rgba::transparent(),
        inner_shadow_offset: Point::new(0, 0),
        inner_shadow_softness: 0,
        shadow: Rgba::transparent(),
        shadow_offset: Point::new(0, 0),
        shadow_spread: 0,
        shadow_softness: 0,
        noise_alpha: 0,
    };

    pub fn valid(self) -> bool {
        self.blur_radius <= MAX_BLUR_RADIUS
            && (0..=300).contains(&self.saturation_percent)
            && (0..=300).contains(&self.brightness_percent)
            && self.border_width <= 16
            && self.inner_shadow_softness <= 32
            && self.shadow_spread <= 32
            && self.shadow_softness <= 32
    }

    pub fn scaled(mut self, scale: Scale) -> Self {
        GLASS_SCALE.store(scale.0 as u32, core::sync::atomic::Ordering::Relaxed);
        self.blur_radius = scale
            .logical(self.blur_radius as i32)
            .clamp(0, MAX_BLUR_RADIUS as i32) as u8;
        self.border_width = scale.logical(self.border_width as i32).clamp(0, 16) as u8;
        self.inner_shadow_offset = Point::new(
            scale.logical(self.inner_shadow_offset.x),
            scale.logical(self.inner_shadow_offset.y),
        );
        self.inner_shadow_softness = scale
            .logical(self.inner_shadow_softness as i32)
            .clamp(0, 32) as u8;
        self.shadow_offset = Point::new(
            scale.logical(self.shadow_offset.x),
            scale.logical(self.shadow_offset.y),
        );
        self.shadow_spread = scale.logical(self.shadow_spread as i32).clamp(0, 32) as u8;
        self.shadow_softness = scale.logical(self.shadow_softness as i32).clamp(0, 32) as u8;
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Primary,
    Secondary,
    Middle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Space,
    Tab,
    Escape,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    PointerMoved(Point),
    PointerPressed {
        position: Point,
        button: PointerButton,
    },
    PointerReleased {
        position: Point,
        button: PointerButton,
    },
    PointerLeft,
    FocusChanged(bool),
    KeyPressed(Key),
    KeyReleased(Key),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InteractionResponse {
    pub activated: bool,
    pub redraw: bool,
    pub capture_pointer: bool,
    pub release_pointer: bool,
}

impl InteractionResponse {
    const NONE: Self = Self {
        activated: false,
        redraw: false,
        capture_pointer: false,
        release_pointer: false,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ButtonInteraction {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
    pointer_armed: bool,
    keyboard_armed: bool,
}

impl ButtonInteraction {
    pub const fn new() -> Self {
        Self {
            hovered: false,
            pressed: false,
            focused: false,
            disabled: false,
            pointer_armed: false,
            keyboard_armed: false,
        }
    }

    pub fn set_disabled(&mut self, disabled: bool) -> bool {
        let changed = self.disabled != disabled;
        self.disabled = disabled;
        if disabled {
            self.hovered = false;
            self.pressed = false;
            self.pointer_armed = false;
            self.keyboard_armed = false;
        }
        changed
    }

    pub fn handle(&mut self, bounds: Rect, event: Event) -> InteractionResponse {
        if self.disabled {
            return InteractionResponse::NONE;
        }
        match event {
            Event::PointerMoved(position) => {
                let hovered = bounds.contains(position);
                let pressed = self.pointer_armed && hovered;
                let redraw = hovered != self.hovered || pressed != self.pressed;
                self.hovered = hovered;
                self.pressed = pressed;
                InteractionResponse {
                    redraw,
                    ..InteractionResponse::NONE
                }
            }
            Event::PointerPressed {
                position,
                button: PointerButton::Primary,
            } if bounds.contains(position) => {
                self.hovered = true;
                self.pressed = true;
                self.pointer_armed = true;
                InteractionResponse {
                    redraw: true,
                    capture_pointer: true,
                    ..InteractionResponse::NONE
                }
            }
            Event::PointerReleased {
                position,
                button: PointerButton::Primary,
            } if self.pointer_armed => {
                let activated = bounds.contains(position);
                self.hovered = activated;
                self.pressed = false;
                self.pointer_armed = false;
                InteractionResponse {
                    activated,
                    redraw: true,
                    release_pointer: true,
                    ..InteractionResponse::NONE
                }
            }
            Event::PointerLeft => {
                let redraw = self.hovered || self.pressed;
                self.hovered = false;
                self.pressed = false;
                InteractionResponse {
                    redraw,
                    ..InteractionResponse::NONE
                }
            }
            Event::FocusChanged(focused) => {
                let redraw = focused != self.focused || !focused && self.pressed;
                self.focused = focused;
                if !focused {
                    self.keyboard_armed = false;
                    if !self.pointer_armed {
                        self.pressed = false;
                    }
                }
                InteractionResponse {
                    redraw,
                    ..InteractionResponse::NONE
                }
            }
            Event::KeyPressed(Key::Enter | Key::Space) if self.focused => {
                let redraw = !self.keyboard_armed || !self.pressed;
                self.keyboard_armed = true;
                self.pressed = true;
                InteractionResponse {
                    redraw,
                    ..InteractionResponse::NONE
                }
            }
            Event::KeyReleased(Key::Enter | Key::Space) if self.focused && self.keyboard_armed => {
                self.keyboard_armed = false;
                self.pressed = false;
                InteractionResponse {
                    activated: true,
                    redraw: true,
                    ..InteractionResponse::NONE
                }
            }
            _ => InteractionResponse::NONE,
        }
    }
}

impl Default for ButtonInteraction {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct FrostPixel {
    red: u8,
    green: u8,
    blue: u8,
}

impl FrostPixel {
    const BLACK: Self = Self {
        red: 0,
        green: 0,
        blue: 0,
    };

    fn color(self) -> Color {
        Color::rgb(self.red, self.green, self.blue)
    }
}

/// Nanoseconds spent per glass stage since the last `frost_profile_take`:
/// shadow, GPU glass, CPU capture, CPU blur, CPU shading + write.
static FROST_PROFILE: [core::sync::atomic::AtomicU64; 5] = [
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
    core::sync::atomic::AtomicU64::new(0),
];

fn frost_prof(slot: usize, since: u64) -> u64 {
    let now = crate::time::monotonic_nanoseconds();
    FROST_PROFILE[slot].fetch_add(
        now.saturating_sub(since),
        core::sync::atomic::Ordering::Relaxed,
    );
    now
}

pub fn frost_profile_take() -> [u64; 5] {
    let mut out = [0u64; 5];
    for (slot, value) in FROST_PROFILE.iter().enumerate() {
        out[slot] = value.swap(0, core::sync::atomic::Ordering::Relaxed) / 1000;
    }
    out
}

/// Says once per size in LINUX.LOG which glass the processor had to draw and
/// why: on a large screen each piece costs tens of milliseconds.
fn slow_glass(area: Rect, why: &str) {
    #[cfg(feature = "linux-drivers")]
    {
        const KEPT: usize = 24;
        static SEEN: TicketLock<([(i32, i32); KEPT], usize)> = TicketLock::new(([(0, 0); KEPT], 0));
        let mut seen = SEEN.lock();
        let (sizes, count) = &mut *seen;
        let size = (area.width, area.height);
        if sizes.iter().take(*count).any(|s| *s == size) {
            return;
        }
        let Some(slot) = sizes.get_mut(*count) else {
            return;
        };
        *slot = size;
        *count += 1;
        crate::linux::log_line(format_args!(
            "glass on the processor ({why}): {}x{} at {},{}",
            area.width, area.height, area.x, area.y
        ));
        crate::serial::format(format_args!(
            "AEROS_GLASS_SLOW {}x{} at {},{}: {why}\n",
            area.width, area.height, area.x, area.y
        ));
    }
    #[cfg(not(feature = "linux-drivers"))]
    let _ = (area, why);
}

struct FrostScratch {
    source: [FrostPixel; MAX_FROST_PIXELS],
    horizontal: [FrostPixel; MAX_FROST_PIXELS],
}

static FROST_SCRATCH: TicketLock<FrostScratch> = TicketLock::new(FrostScratch {
    source: [FrostPixel::BLACK; MAX_FROST_PIXELS],
    horizontal: [FrostPixel::BLACK; MAX_FROST_PIXELS],
});

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FrostReport {
    pub pixels: usize,
    pub blur_radius: u8,
    pub captured: bool,
    pub clipped: bool,
}

/// The largest wxh-aspect rectangle that fits inside dest, centred.
pub fn fit_rect(dest: Rect, source_width: usize, source_height: usize) -> Rect {
    if source_width == 0 || source_height == 0 {
        return Rect::new(dest.x, dest.y, 0, 0);
    }
    let fit_width = dest
        .width
        .min((dest.height as i64 * source_width as i64 / source_height as i64) as i32);
    let fit_height = dest
        .height
        .min((dest.width as i64 * source_height as i64 / source_width as i64) as i32);
    Rect::new(
        dest.x + (dest.width - fit_width) / 2,
        dest.y + (dest.height - fit_height) / 2,
        fit_width,
        fit_height,
    )
}

pub struct Painter<'a> {
    frame: &'a mut FrameBuffer,
    clip: Rect,
}

impl<'a> Painter<'a> {
    pub fn new(frame: &'a mut FrameBuffer) -> Self {
        let clip = Rect::new(0, 0, frame.width() as i32, frame.height() as i32);
        Self { frame, clip }
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    pub fn set_clip(&mut self, clip: Rect) -> bool {
        let screen = Rect::new(0, 0, self.frame.width() as i32, self.frame.height() as i32);
        let Some(clipped) = screen.intersect(clip) else {
            return false;
        };
        self.clip = clipped;
        true
    }

    pub fn screen(&self) -> Rect {
        Rect::new(0, 0, self.frame.width() as i32, self.frame.height() as i32)
    }

    pub fn reset_clip(&mut self) {
        self.clip = Rect::new(0, 0, self.frame.width() as i32, self.frame.height() as i32);
    }

    /// Draws an XRGB8888 image (another machine's framebuffer) into `dest`,
    /// scaled to fit while keeping its aspect ratio and centred. Shrinking
    /// averages each 2x2 source block so small text stays legible.
    ///
    /// # Safety
    /// source must point to at least source_stride * source_height`n    /// readable u32s.
    pub unsafe fn blit_scaled(
        &mut self,
        dest: Rect,
        source: *const u32,
        source_width: usize,
        source_height: usize,
        source_stride: usize,
    ) {
        if source_width == 0 || source_height == 0 {
            return;
        }
        let fitted = fit_rect(dest, source_width, source_height);
        // SAFETY: as the caller promises.
        unsafe {
            self.blit_stretched(fitted, source, source_width, source_height, source_stride);
        }
    }

    /// `blit_scaled`, but filling `fitted` whatever the picture's shape.
    ///
    /// # Safety
    /// As for `blit_scaled`.
    pub unsafe fn blit_stretched(
        &mut self,
        fitted: Rect,
        source: *const u32,
        source_width: usize,
        source_height: usize,
        source_stride: usize,
    ) {
        if source.is_null() || source_width == 0 || source_height == 0 {
            return;
        }
        if fitted.width <= 0 || fitted.height <= 0 {
            return;
        }
        let Some(area) = fitted.intersect(self.clip) else {
            return;
        };
        if fitted.width as usize == source_width
            && fitted.height as usize == source_height
            && area.x >= 0
            && area.y >= 0
        {
            let offset =
                (area.y - fitted.y) as usize * source_stride + (area.x - fitted.x) as usize;
            let copied = unsafe {
                self.frame.copy_xrgb_rows(
                    area.x as usize,
                    area.y as usize,
                    area.width as usize,
                    area.height as usize,
                    source.add(offset),
                    source_stride,
                )
            };
            if copied {
                return;
            }
        }
        // Near 1:1 (or enlarging): plain sampling keeps text sharp; only a real
        // reduction needs the 2x2 average.
        let smooth = (fitted.width as usize) * 10 < source_width * 9;
        const MAP: usize = 4096;
        if !smooth
            && source_width <= 65_536
            && source_height <= 65_536
            && area.x >= 0
            && area.y >= 0
            && (area.width as usize) <= MAP
            && (area.height as usize) <= MAP
        {
            let mut columns = [0u16; MAP];
            let mut rows = [0u16; MAP];
            let (width, height) = (area.width as usize, area.height as usize);
            for (index, column) in columns[..width].iter_mut().enumerate() {
                let x = (area.x - fitted.x) as usize + index;
                *column = (x * source_width / fitted.width as usize).min(source_width - 1) as u16;
            }
            for (index, row) in rows[..height].iter_mut().enumerate() {
                let y = (area.y - fitted.y) as usize + index;
                *row = (y * source_height / fitted.height as usize).min(source_height - 1) as u16;
            }
            let copied = unsafe {
                self.frame.copy_xrgb_mapped(
                    area.x as usize,
                    area.y as usize,
                    source,
                    source_stride,
                    &columns[..width],
                    &rows[..height],
                )
            };
            if copied {
                return;
            }
        }
        let read = |x: usize, y: usize| -> u32 {
            let x = x.min(source_width - 1);
            let y = y.min(source_height - 1);
            unsafe { core::ptr::read_volatile(source.add(y * source_stride + x)) }
        };
        for y in area.y..area.bottom() {
            let sy = (y - fitted.y) as usize * source_height / fitted.height as usize;
            for x in area.x..area.right() {
                let sx = (x - fitted.x) as usize * source_width / fitted.width as usize;
                let taps: &[(usize, usize)] = if smooth {
                    &[(0, 0), (1, 0), (0, 1), (1, 1)]
                } else {
                    &[(0, 0)]
                };
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for &(dx, dy) in taps {
                    let pixel = read(sx + dx, sy + dy);
                    r += (pixel >> 16) & 0xff;
                    g += (pixel >> 8) & 0xff;
                    b += pixel & 0xff;
                }
                let count = taps.len() as u32;
                self.frame.pixel(
                    x,
                    y,
                    Color::rgb((r / count) as u8, (g / count) as u8, (b / count) as u8),
                );
            }
        }
    }

    /// Blends one pixel (respecting the clip).
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Color, alpha: u8) {
        if x >= self.clip.x && x < self.clip.right() && y >= self.clip.y && y < self.clip.bottom() {
            self.frame.blend(x, y, color, alpha);
        }
    }

    pub fn frame_width(&self) -> i32 {
        self.frame.width() as i32
    }

    pub fn frame_height(&self) -> i32 {
        self.frame.height() as i32
    }

    /// Draws an `sw` x `sh` straight-alpha RGBA bitmap scaled into `dest`
    /// with bilinear sampling (alpha-weighted so transparent edges stay clean).
    ///
    /// Icons are drawn at the same few sizes frame after frame, so small ones
    /// are kept scaled.
    pub fn draw_rgba_scaled(&mut self, dest: Rect, src: &[u8], sw: usize, sh: usize) {
        self.draw_rgba_scaled_kept(dest, src, sw, sh, 255);
    }

    /// `draw_rgba_scaled` with an extra overall opacity (0..=255).
    pub fn draw_rgba_scaled_kept(
        &mut self,
        dest: Rect,
        src: &[u8],
        sw: usize,
        sh: usize,
        opacity: u8,
    ) {
        let Some(area) = dest.intersect(self.clip) else {
            return;
        };
        let pixels = frame_area(dest);
        if pixels == 0 || pixels > SCALED_PIXELS || src.len() < sw * sh * 4 || sw < 2 || sh < 2 {
            self.draw_rgba_scaled_alpha(dest, src, sw, sh, opacity);
            return;
        }
        // By content: a bitmap's memory is reused for others.
        let mut key = (dest.width as u64) << 32 | dest.height as u64;
        for word in src[..sw * sh * 4].chunks_exact(8) {
            key = (key
                ^ word
                    .iter()
                    .rev()
                    .fold(0, |sum, &byte| sum << 8 | u64::from(byte)))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15);
            key ^= key >> 29;
        }
        let mut kept = SCALED.lock();
        let slot = if let Some(found) = kept.iter().position(|entry| entry.0 == key) {
            found
        } else {
            let mut scaled = alloc::vec::Vec::new();
            // A size seen once may be a step of an animation: keeping those
            // would push out the pictures every frame needs.
            if !SCALED_SEEN.lock().again(key) || scaled.try_reserve_exact(pixels).is_err() {
                drop(kept);
                self.draw_rgba_scaled_alpha(dest, src, sw, sh, opacity);
                return;
            }
            scale_rgba(dest, dest, src, (sw, sh), 255, |_, _, color, alpha| {
                scaled.push(
                    u32::from(alpha) << 24
                        | u32::from(color.red) << 16
                        | u32::from(color.green) << 8
                        | u32::from(color.blue),
                );
            });
            if kept.len() >= SCALED_KEPT {
                kept.remove(0);
            }
            kept.push((key, scaled));
            kept.len() - 1
        };
        let Some((_, scaled)) = kept.get(slot) else {
            return;
        };
        let left = (area.x - dest.x) as usize;
        for y in area.y..area.bottom() {
            let start = (y - dest.y) as usize * dest.width as usize + left;
            let Some(row) = scaled.get(start..start + area.width as usize) else {
                continue;
            };
            if opacity == 255 {
                self.frame.put_coverage_row(area.x, y, row);
                continue;
            }
            for (value, x) in row.iter().zip(area.x..) {
                let alpha = ((value >> 24) * u32::from(opacity) / 255) as u8;
                if alpha != 0 {
                    let color = Color::rgb((value >> 16) as u8, (value >> 8) as u8, *value as u8);
                    self.frame.blend(x, y, color, alpha);
                }
            }
        }
        // The one just used goes last, so the first is the one to drop.
        kept[slot..].rotate_left(1);
    }

    /// Draws a picture as large as `bounds`, its coverage in the top bytes
    /// (see `round_picture`).
    pub fn draw_picture(&mut self, bounds: Rect, pixels: &[u32]) {
        let Some(area) = bounds.intersect(self.clip) else {
            return;
        };
        let left = (area.x - bounds.x) as usize;
        for y in area.y..area.bottom() {
            let start = (y - bounds.y) as usize * bounds.width as usize + left;
            if let Some(row) = pixels.get(start..start + area.width as usize) {
                self.frame.put_coverage_row(area.x, y, row);
            }
        }
    }

    /// `draw_rgba_scaled` with an extra overall opacity (0..=255).
    pub fn draw_rgba_scaled_alpha(
        &mut self,
        dest: Rect,
        src: &[u8],
        sw: usize,
        sh: usize,
        opacity: u8,
    ) {
        if opacity == 0 {
            return;
        }
        if dest.width <= 0 || dest.height <= 0 || src.len() < sw * sh * 4 || sw < 2 || sh < 2 {
            return;
        }
        let Some(area) = dest.intersect(self.clip) else {
            return;
        };
        let frame = &mut *self.frame;
        scale_rgba(dest, area, src, (sw, sh), opacity, |x, y, color, alpha| {
            if alpha != 0 {
                frame.blend(x, y, color, alpha);
            }
        });
    }

    /// Copies a screen rectangle out to `dst` (row-major, `width * height`
    /// pixels). Used to cache expensive, unchanging surfaces such as the dock.
    pub fn read_region(&self, bounds: Rect, dst: &mut [u32]) -> bool {
        let info = self.frame.info();
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            usize::try_from(bounds.x),
            usize::try_from(bounds.y),
            usize::try_from(bounds.width),
            usize::try_from(bounds.height),
        ) else {
            return false;
        };
        if x + w > info.width || y + h > info.height || w * h > dst.len() {
            return false;
        }
        for row in 0..h {
            let start = (y + row) * info.stride + x;
            // SAFETY: both runs were checked against their buffer's size.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    info.address.add(start),
                    dst[row * w..(row + 1) * w].as_mut_ptr(),
                    w,
                );
            }
        }
        true
    }

    /// Writes back a rectangle saved with `read_region`.
    pub fn write_region(&mut self, bounds: Rect, src: &[u32]) -> bool {
        let info = self.frame.info();
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            usize::try_from(bounds.x),
            usize::try_from(bounds.y),
            usize::try_from(bounds.width),
            usize::try_from(bounds.height),
        ) else {
            return false;
        };
        if x + w > info.width || y + h > info.height || w * h > src.len() {
            return false;
        }
        self.frame
            .note(bounds.x, bounds.y, bounds.width, bounds.height);
        for row in 0..h {
            let start = (y + row) * info.stride + x;
            // SAFETY: both runs were checked against their buffer's size.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    src[row * w..(row + 1) * w].as_ptr(),
                    info.address.add(start),
                    w,
                );
            }
        }
        true
    }

    /// Makes the whole screen show `src` (known by `key`), copying only what
    /// was painted over it when it already did in the last frame.
    pub fn show_base(&mut self, src: &[u32], key: u64) -> bool {
        self.frame.restore_wallpaper(src, key)
    }

    /// `write_region`, leaving the pixels saved as `skip` as they are.
    /// `write_region_keyed` for the part of `bounds` inside `area` only.
    pub fn write_region_keyed_in(&mut self, bounds: Rect, src: &[u32], skip: u32, area: Rect) {
        let info = self.frame.info();
        let screen = Rect::new(0, 0, info.width as i32, info.height as i32);
        let inside = bounds
            .intersect(area)
            .and_then(|part| part.intersect(screen));
        let Some(part) = inside else {
            return;
        };
        self.frame.note(part.x, part.y, part.width, part.height);
        let (x, width) = (part.x as usize, part.width as usize);
        for y in part.y as usize..part.bottom() as usize {
            let from = (y as i32 - bounds.y) as usize * bounds.width as usize
                + (part.x - bounds.x) as usize;
            let Some(row) = src.get(from..from + width) else {
                return;
            };
            for (column, &pixel) in row.iter().enumerate() {
                if pixel != skip {
                    // SAFETY: `part` is inside the screen (intersected above).
                    unsafe {
                        core::ptr::write_volatile(
                            info.address.add(y * info.stride + x + column),
                            pixel,
                        );
                    }
                }
            }
        }
    }

    pub fn write_region_keyed(&mut self, bounds: Rect, src: &[u32], skip: u32) -> bool {
        let info = self.frame.info();
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (
            usize::try_from(bounds.x),
            usize::try_from(bounds.y),
            usize::try_from(bounds.width),
            usize::try_from(bounds.height),
        ) else {
            return false;
        };
        if x + w > info.width || y + h > info.height || w * h > src.len() {
            return false;
        }
        self.frame
            .note(bounds.x, bounds.y, bounds.width, bounds.height);
        for row in 0..h {
            let start = (y + row) * info.stride + x;
            for (col, &pixel) in src[row * w..row * w + w].iter().enumerate() {
                if pixel != skip {
                    // SAFETY: bounds were checked against the framebuffer size.
                    unsafe { core::ptr::write_volatile(info.address.add(start + col), pixel) };
                }
            }
        }
        true
    }

    pub fn fill_rounded_rect(&mut self, bounds: Rect, radii: CornerRadii, color: Rgba) {
        let Some(area) = bounds.intersect(self.clip) else {
            return;
        };
        let radii = radii.fit(bounds);
        // Rows between the corner bands are fully covered, so they skip the
        // per-pixel corner test (most of a large panel).
        let band_top = bounds.y + radii.top_left.max(radii.top_right);
        let band_bottom = bounds.bottom() - radii.bottom_left.max(radii.bottom_right);
        // Columns that no corner square reaches are plain fill on every row.
        let plain_left = bounds.x + radii.top_left.max(radii.bottom_left);
        let plain_right = bounds.right() - radii.top_right.max(radii.bottom_right);
        for y in area.y..area.bottom() {
            if y >= band_top && y < band_bottom {
                self.frame
                    .blend_span(area.x, y, area.width, color.color(), color.alpha);
                continue;
            }
            let span_left = plain_left.max(area.x);
            let span_right = plain_right.min(area.right());
            if span_left < span_right {
                self.frame.blend_span(
                    span_left,
                    y,
                    span_right - span_left,
                    color.color(),
                    color.alpha,
                );
            }
            self.fill_corner_row(
                bounds,
                radii,
                color,
                y,
                area.x,
                plain_left.min(area.right()),
            );
            self.fill_corner_row(
                bounds,
                radii,
                color,
                y,
                plain_right.max(plain_left).max(area.x),
                area.right(),
            );
        }
    }

    /// Row `y` of a rounded fill from `from` to `to`, all of it on one side of
    /// the shape's middle: there the coverage only rises or only falls, so
    /// the curve is found by halving and what lies inside it is a plain run.
    fn fill_corner_row(
        &mut self,
        bounds: Rect,
        radii: CornerRadii,
        color: Rgba,
        y: i32,
        from: i32,
        to: i32,
    ) {
        if from >= to {
            return;
        }
        let cover = |x: i32| rounded_coverage(bounds, radii, Point::new(x, y));
        let rising = cover(to - 1) >= cover(from);
        let (solid_from, solid_to, edge_from, edge_to) = if rising {
            let solid = first_where(from, to, |x| cover(x) == 255);
            (solid, to, first_where(from, to, |x| cover(x) != 0), solid)
        } else {
            let edge = first_where(from, to, |x| cover(x) != 255);
            (from, edge, edge, first_where(from, to, |x| cover(x) == 0))
        };
        self.frame.blend_span(
            solid_from,
            y,
            solid_to - solid_from,
            color.color(),
            color.alpha,
        );
        for x in edge_from..edge_to {
            self.frame
                .blend(x, y, color.color(), multiply_alpha(color.alpha, cover(x)));
        }
    }

    /// Paints `color` over the corners of `bounds` that lie outside its
    /// rounded shape, so whatever is already drawn there gets round corners.
    pub fn cover_corners(&mut self, bounds: Rect, radii: CornerRadii, color: Rgba) {
        let radii = radii.fit(bounds);
        let corners = [
            (bounds.x, bounds.y, radii.top_left),
            (bounds.right() - radii.top_right, bounds.y, radii.top_right),
            (
                bounds.x,
                bounds.bottom() - radii.bottom_left,
                radii.bottom_left,
            ),
            (
                bounds.right() - radii.bottom_right,
                bounds.bottom() - radii.bottom_right,
                radii.bottom_right,
            ),
        ];
        for (x0, y0, size) in corners {
            let Some(area) = Rect::new(x0, y0, size, size).intersect(self.clip) else {
                continue;
            };
            for y in area.y..area.bottom() {
                for x in area.x..area.right() {
                    let outside = 255 - rounded_coverage(bounds, radii, Point::new(x, y));
                    if outside != 0 {
                        self.frame
                            .blend(x, y, color.color(), multiply_alpha(color.alpha, outside));
                    }
                }
            }
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        bounds: Rect,
        radii: CornerRadii,
        width: u8,
        color: Rgba,
    ) {
        if width == 0 || color.alpha == 0 {
            return;
        }
        let Some(area) = bounds.intersect(self.clip) else {
            return;
        };
        let radii = radii.fit(bounds);
        let inner = bounds.inset(Insets::all(width as i32));
        let inner_radii = radii.inset(width as i32);
        let edge = width as i32;
        let band_top = bounds.y + radii.top_left.max(radii.top_right).max(edge);
        let band_bottom = bounds.bottom() - radii.bottom_left.max(radii.bottom_right).max(edge);
        let plain_left = bounds.x + radii.top_left.max(radii.bottom_left);
        let plain_right = bounds.right() - radii.top_right.max(radii.bottom_right);
        for y in area.y..area.bottom() {
            if y >= band_top && y < band_bottom && plain_left <= plain_right {
                // Straight sides: only the two edge strips are inked.
                for x in area.x..area.right().min(bounds.x + edge) {
                    self.frame.blend(x, y, color.color(), color.alpha);
                }
                for x in area.x.max(bounds.right() - edge)..area.right() {
                    self.frame.blend(x, y, color.color(), color.alpha);
                }
                continue;
            }
            // Between the corner squares only the top and bottom edge strips
            // are inked.
            if y < bounds.y + edge || y >= bounds.bottom() - edge {
                let (from, to) = (plain_left.max(area.x), plain_right.min(area.right()));
                self.frame
                    .blend_span(from, y, to - from, color.color(), color.alpha);
            }
            // Beside them only the ring between the two outlines is: it
            // starts where the outer one does and ends inside the inner one.
            let outside = |x: i32| rounded_coverage(bounds, radii, Point::new(x, y)) == 0;
            let within = |x: i32| {
                inner.is_some_and(|inner| {
                    rounded_coverage(inner, inner_radii, Point::new(x, y)) == 255
                })
            };
            let (left_end, right_start) = (
                plain_left.min(area.right()).max(area.x),
                plain_right.max(plain_left).clamp(area.x, area.right()),
            );
            let left = first_where(area.x, left_end, |x| !outside(x))
                ..first_where(area.x, left_end, within);
            let right = first_where(right_start, area.right(), |x| !within(x))
                ..first_where(right_start, area.right(), outside);
            for x in left.chain(right) {
                let point = Point::new(x, y);
                let outer_coverage = rounded_coverage(bounds, radii, point);
                let inner_coverage = inner
                    .map(|inner| rounded_coverage(inner, inner_radii, point))
                    .unwrap_or(0);
                let coverage = outer_coverage.saturating_sub(inner_coverage);
                if coverage != 0 {
                    self.frame
                        .blend(x, y, color.color(), multiply_alpha(color.alpha, coverage));
                }
            }
        }
    }

    pub fn text(
        &mut self,
        font: RasterFont,
        origin: Point,
        value: &str,
        height: i32,
        color: Color,
    ) {
        font.draw_inside(self.frame, self.clip, origin, value, height, color);
    }

    /// What is already drawn at `point`.
    pub fn color_at(&self, point: Point) -> Option<Color> {
        self.frame.color_at(point.x, point.y)
    }

    pub fn frosted_rounded_rect(
        &mut self,
        bounds: Rect,
        radii: CornerRadii,
        style: FrostStyle,
        noise_seed: u32,
    ) -> FrostReport {
        self.frosted_rounded_rect_stepped(bounds, radii, style, noise_seed, 1)
    }

    /// Like `frosted_rounded_rect`, but the per-pixel colour work (saturation,
    /// noise, tint) is done once per `step` x `step` block. The blur itself is
    /// smooth, so at 2-3 pixels the difference is hard to see, while the cost
    /// drops by `step` squared: for panels that are moving.
    pub fn frosted_rounded_rect_stepped(
        &mut self,
        bounds: Rect,
        radii: CornerRadii,
        style: FrostStyle,
        noise_seed: u32,
        step: usize,
    ) -> FrostReport {
        self.frosted_with(bounds, radii, style, noise_seed, step, glass_optics())
    }

    /// Like `frosted_rounded_rect_stepped`, with this surface's own glass
    /// (a design that sets its own refraction, depth, frost and light).
    pub fn frosted_with(
        &mut self,
        bounds: Rect,
        radii: CornerRadii,
        style: FrostStyle,
        noise_seed: u32,
        step: usize,
        optics: GlassOptics,
    ) -> FrostReport {
        let step = step.max(1);
        let clipped = bounds.intersect(self.clip);
        let Some(area) = clipped else {
            return FrostReport {
                pixels: 0,
                blur_radius: style.blur_radius,
                captured: false,
                clipped: true,
            };
        };
        if !style.valid() {
            return FrostReport {
                pixels: 0,
                blur_radius: style.blur_radius,
                captured: false,
                clipped: area != bounds,
            };
        }
        let pixels = area.width as usize * area.height as usize;
        if optics.optical() {
            let fitted = radii.fit(bounds);
            if step == 1 {
                let t0 = crate::time::monotonic_nanoseconds();
                self.paint_shadow(bounds, fitted, style);
                frost_prof(0, t0);
            }
            if self.optical_glass(area, bounds, fitted, style, noise_seed, optics) {
                self.stroke_rounded_rect(bounds, fitted, style.border_width, style.border);
                return FrostReport {
                    pixels,
                    blur_radius: style.blur_radius,
                    captured: true,
                    clipped: area != bounds,
                };
            }
        }
        slow_glass(area, "plain frost");
        if pixels > MAX_FROST_PIXELS {
            self.fill_rounded_rect(bounds, radii, style.tint);
            self.stroke_rounded_rect(bounds, radii, style.border_width, style.border);
            return FrostReport {
                pixels,
                blur_radius: style.blur_radius,
                captured: false,
                clipped: area != bounds,
            };
        }
        let fitted = radii.fit(bounds);
        // The drop shadow is up to 16 full-size blended layers - by far the
        // costliest part for a big panel - so a moving panel (step > 1) goes
        // without it and gets it back when it settles.
        let t0 = crate::time::monotonic_nanoseconds();
        if step == 1 {
            self.paint_shadow(bounds, fitted, style);
        }
        let t1 = frost_prof(0, t0);
        if pixels >= GPU_FROST_MIN_PIXELS
            && crate::virtio_gpu::frost_available()
            && self.frost_on_gpu(area, bounds, fitted, style)
        {
            self.frost_edges(bounds, fitted, style);
            return FrostReport {
                pixels,
                blur_radius: style.blur_radius,
                captured: true,
                clipped: area != bounds,
            };
        }
        let mut scratch = FROST_SCRATCH.lock();
        capture(self.frame, area, &mut scratch.source[..pixels]);
        let t2 = frost_prof(1, t1);
        {
            let FrostScratch { source, horizontal } = &mut *scratch;
            horizontal_blur(
                &source[..pixels],
                &mut horizontal[..pixels],
                area.width as usize,
                area.height as usize,
                style.blur_radius as usize,
            );
        }
        let t3 = frost_prof(2, t2);
        let width = area.width as usize;
        let height = area.height as usize;
        let radius = style.blur_radius as usize;
        let corner = fitted
            .top_left
            .max(fitted.top_right)
            .max(fitted.bottom_right)
            .max(fitted.bottom_left);
        for local_x in (0..width).step_by(step) {
            let mut start = 0usize;
            let mut end = radius.min(height - 1);
            let mut red = 0u32;
            let mut green = 0u32;
            let mut blue = 0u32;
            for sample_y in start..=end {
                let pixel = scratch.horizontal[sample_y * width + local_x];
                red += pixel.red as u32;
                green += pixel.green as u32;
                blue += pixel.blue as u32;
            }
            for local_y in 0..height {
                if local_y % step == 0 {
                    // One colour for the whole step x step block; each pixel
                    // still gets its own edge coverage.
                    let samples = (end - start + 1) as u32;
                    let mut block_color = None;
                    for offset_y in 0..step.min(height - local_y) {
                        for offset_x in 0..step.min(width - local_x) {
                            let x = area.x + (local_x + offset_x) as i32;
                            let y = area.y + (local_y + offset_y) as i32;
                            let coverage = if (x >= bounds.x + corner
                                && x < bounds.right() - corner)
                                || (y >= bounds.y + corner && y < bounds.bottom() - corner)
                            {
                                255 // inside the straight part of the shape
                            } else {
                                rounded_coverage(bounds, fitted, Point::new(x, y))
                            };
                            if coverage == 0 {
                                continue;
                            }
                            let color = *block_color.get_or_insert_with(|| {
                                let pixel = FrostPixel {
                                    red: (red / samples) as u8,
                                    green: (green / samples) as u8,
                                    blue: (blue / samples) as u8,
                                };
                                transform_frost(pixel, style, x, y, noise_seed).color()
                            });
                            if coverage == 255 {
                                self.frame.pixel(x, y, color);
                            } else {
                                self.frame.blend(x, y, color, coverage);
                            }
                        }
                    }
                }
                if local_y + 1 == height {
                    continue;
                }
                let next = local_y + 1;
                let next_start = next.saturating_sub(radius);
                let next_end = next.saturating_add(radius).min(height - 1);
                if next_start > start {
                    let pixel = scratch.horizontal[start * width + local_x];
                    red -= pixel.red as u32;
                    green -= pixel.green as u32;
                    blue -= pixel.blue as u32;
                }
                if next_end > end {
                    let pixel = scratch.horizontal[next_end * width + local_x];
                    red += pixel.red as u32;
                    green += pixel.green as u32;
                    blue += pixel.blue as u32;
                }
                start = next_start;
                end = next_end;
            }
        }

        drop(scratch);
        let t4 = frost_prof(3, t3);
        self.frost_edges(bounds, fitted, style);
        frost_prof(4, t4);
        FrostReport {
            pixels,
            blur_radius: style.blur_radius,
            captured: true,
            clipped: area != bounds,
        }
    }

    /// The inner shadow, border and highlight painted over a frosted shape.
    fn frost_edges(&mut self, bounds: Rect, fitted: CornerRadii, style: FrostStyle) {
        self.paint_inner_shadow(bounds, fitted, style);
        self.stroke_rounded_rect(bounds, fitted, style.border_width, style.border);
        if style.inner_highlight.alpha != 0 {
            self.stroke_rounded_rect(
                bounds
                    .inset(Insets::all(style.border_width as i32))
                    .unwrap_or(bounds),
                fitted.inset(style.border_width as i32),
                1,
                style.inner_highlight,
            );
        }
    }

    /// The whole frosted fill (blur, grade, shape edge) on the GPU, written
    /// straight from the GPU's rows. False, with the frame untouched, when
    /// the GPU cannot do it.
    fn frost_on_gpu(
        &mut self,
        area: Rect,
        bounds: Rect,
        fitted: CornerRadii,
        style: FrostStyle,
    ) -> bool {
        let width = area.width as usize;
        let height = area.height as usize;
        let grade = crate::virtio_gpu::Grade {
            saturation: style.saturation_percent as f32 / 100.0,
            brightness: style.brightness_percent as f32 / 100.0,
            tint: [
                style.tint.red as f32 / 255.0,
                style.tint.green as f32 / 255.0,
                style.tint.blue as f32 / 255.0,
                style.tint.alpha as f32 / 255.0,
            ],
        };
        let corner = fitted
            .top_left
            .max(fitted.top_right)
            .max(fitted.bottom_right)
            .max(fitted.bottom_left);
        if area.x < 0
            || area.y < 0
            || area.right() > self.frame.width() as i32
            || area.bottom() > self.frame.height() as i32
        {
            return false;
        }
        let frame_pointer: *mut FrameBuffer = &mut *self.frame;
        let (x0, y0) = (area.x as usize, area.y as usize);
        crate::virtio_gpu::frost_pass(
            width as u32,
            height as u32,
            style.blur_radius as u32,
            grade,
            &mut |bytes, stride| {
                // SAFETY: the pointer is to the frame this painter holds;
                // the two closures run one after the other.
                let frame = unsafe { &*frame_pointer };
                frame.read_bgra_region(x0, y0, width, height, bytes, stride);
            },
            &mut |bytes, stride| {
                let frame = unsafe { &mut *frame_pointer };
                let straight_left = (bounds.x + corner).max(area.x);
                let straight_right = (bounds.right() - corner).min(area.right());
                for local_y in 0..height {
                    let y = area.y + local_y as i32;
                    let row = &bytes[local_y * stride..local_y * stride + width * 4];
                    let in_band = y >= bounds.y + corner && y < bounds.bottom() - corner;
                    if in_band {
                        frame.write_bgra_row(x0, y as usize, row);
                        continue;
                    }
                    let mid_start = (straight_left - area.x).clamp(0, width as i32) as usize;
                    let mid_end = (straight_right - area.x).clamp(0, width as i32) as usize;
                    let (mid_start, mid_end) = if mid_end > mid_start {
                        (mid_start, mid_end)
                    } else {
                        (width, width)
                    };
                    for local_x in (0..mid_start).chain(mid_end..width) {
                        let x = area.x + local_x as i32;
                        let coverage = rounded_coverage(bounds, fitted, Point::new(x, y));
                        if coverage == 0 {
                            continue;
                        }
                        let at = local_x * 4;
                        let color = Color::rgb(row[at + 2], row[at + 1], row[at]);
                        if coverage == 255 {
                            frame.pixel(x, y, color);
                        } else {
                            frame.blend(x, y, color, coverage);
                        }
                    }
                    if mid_end > mid_start {
                        frame.write_bgra_row(
                            x0 + mid_start,
                            y as usize,
                            &row[mid_start * 4..mid_end * 4],
                        );
                    }
                }
            },
        )
    }

    /// The drop shadow: what stacking `shadow_softness` growing copies of the
    /// panel would give, worked out once per pixel from its distance to the
    /// (offset) panel instead of by filling the whole stack.
    fn paint_shadow(&mut self, bounds: Rect, radii: CornerRadii, style: FrostStyle) {
        if style.shadow.alpha == 0 {
            return;
        }
        let layers = style.shadow_softness.clamp(1, 16) as i32;
        let layer_alpha = (style.shadow.alpha as u32 / layers as u32).max(1);
        let spread = style.shadow_spread as i32;
        // table[n]: the alpha of n translucent layers laid over each other.
        let mut table = [0u8; 17];
        let mut keep = 255u32;
        for entry in table.iter_mut().take(layers as usize + 1).skip(1) {
            keep = keep * (255 - layer_alpha) / 255;
            *entry = (255 - keep) as u8;
        }
        let shape = Rect::new(
            bounds.x + style.shadow_offset.x,
            bounds.y + style.shadow_offset.y,
            bounds.width,
            bounds.height,
        );
        let reach = spread + layers;
        let Some(area) = shape.expand(reach).intersect(self.clip) else {
            return;
        };
        let corner = radii
            .top_left
            .max(radii.top_right)
            .max(radii.bottom_right)
            .max(radii.bottom_left);
        let color = style.shadow.color();
        let strength = |x: i32, y: i32| {
            let count = if x >= shape.x + corner
                && x < shape.right() - corner
                && y >= shape.y
                && y < shape.bottom()
                || y >= shape.y + corner
                    && y < shape.bottom() - corner
                    && x >= shape.x
                    && x < shape.right()
            {
                layers
            } else {
                let distance = outside_distance(shape, radii, Point::new(x, y));
                (layers - (distance - spread).max(0)).clamp(0, layers)
            };
            table[count as usize]
        };
        for y in area.y..area.bottom() {
            // Between the corners the whole row has one strength; beside
            // them, where the sides are straight, it reaches the edges.
            let inset = if y >= shape.y + corner && y < shape.bottom() - corner {
                0
            } else {
                corner
            };
            let left = (shape.x + inset).clamp(area.x, area.right());
            let right = (shape.right() - inset).clamp(left, area.right());
            if left < right {
                self.frame
                    .blend_span(left, y, right - left, color, strength(left, y));
            }
            for x in (area.x..left).chain(right..area.right()) {
                let alpha = strength(x, y);
                if alpha != 0 {
                    self.frame.blend(x, y, color, alpha);
                }
            }
        }
    }

    fn paint_inner_shadow(&mut self, bounds: Rect, radii: CornerRadii, style: FrostStyle) {
        if style.inner_shadow.alpha == 0 || style.inner_shadow_softness == 0 {
            return;
        }
        let previous = self.clip;
        let Some(mask) = previous.intersect(bounds) else {
            return;
        };
        self.clip = mask;
        let softness = style.inner_shadow_softness.clamp(1, 32) as i32;
        let denominator = (softness * softness) as u32;
        // Only a band along the edges gets any shadow (a pixel whose shifted
        // position is `softness` or more from every edge is skipped below), so
        // the interior rectangle is not even visited.
        // (Kept clear of the rounded corners too, where the distance to the
        // arc can be smaller than the distance to the straight edges.)
        let corner = radii
            .top_left
            .max(radii.top_right)
            .max(radii.bottom_right)
            .max(radii.bottom_left);
        let inset = softness.max(corner);
        let interior_x0 = bounds.x + inset + style.inner_shadow_offset.x;
        let interior_x1 = bounds.right() - inset + style.inner_shadow_offset.x;
        let interior_y0 = bounds.y + inset + style.inner_shadow_offset.y;
        let interior_y1 = bounds.bottom() - inset + style.inner_shadow_offset.y;
        // Along the straight middle of each side only the `softness` strip
        // next to that side is shaded (a pill's ends are all corner, so the
        // rectangle above covers nothing of it).
        let reach = softness.max(corner);
        let offset = style.inner_shadow_offset;
        let band_x0 = bounds.x + reach + offset.x.max(0);
        let band_x1 = bounds.right() - reach + offset.x.min(0);
        let band_y0 = bounds.y + reach + offset.y.max(0);
        let band_y1 = bounds.bottom() - reach + offset.y.min(0);
        let quiet_y0 = bounds.y + softness + offset.y;
        let quiet_y1 = bounds.bottom() - softness + offset.y;
        let quiet_x0 = bounds.x + softness + offset.x;
        let quiet_x1 = bounds.right() - softness + offset.x;
        for y in mask.y..mask.bottom() {
            let mut x = mask.x;
            while x < mask.right() {
                if y >= interior_y0 && y < interior_y1 && x >= interior_x0 && x < interior_x1 {
                    x = interior_x1.min(mask.right());
                    continue;
                }
                if y >= quiet_y0 && y < quiet_y1 && x >= band_x0 && x < band_x1 {
                    x = band_x1.min(mask.right());
                    continue;
                }
                if y >= band_y0 && y < band_y1 && x >= quiet_x0 && x < quiet_x1 {
                    x = quiet_x1.min(mask.right());
                    continue;
                }
                let px = x;
                x += 1;
                let x = px;
                let point = Point::new(x, y);
                let shifted = Point::new(
                    x.saturating_sub(style.inner_shadow_offset.x),
                    y.saturating_sub(style.inner_shadow_offset.y),
                );
                let straight = |p: Point| {
                    bounds.contains(p)
                        && ((p.x >= bounds.x + corner && p.x < bounds.right() - corner)
                            || (p.y >= bounds.y + corner && p.y < bounds.bottom() - corner))
                };
                let (coverage, distance) = if straight(point) && straight(shifted) {
                    let edge = (shifted.x - bounds.x)
                        .min(bounds.right() - 1 - shifted.x)
                        .min(shifted.y - bounds.y)
                        .min(bounds.bottom() - 1 - shifted.y)
                        .max(0);
                    (255u8, edge.min(softness))
                } else {
                    let coverage = rounded_coverage(bounds, radii, point);
                    if coverage == 0 {
                        continue;
                    }
                    (
                        coverage,
                        rounded_edge_distance(bounds, radii, shifted).min(softness),
                    )
                };
                let remaining = softness - distance;
                if remaining == 0 {
                    continue;
                }
                let falloff = (remaining * remaining) as u32;
                let alpha = (style.inner_shadow.alpha as u32 * falloff / denominator) as u8;
                self.frame.blend(
                    x,
                    y,
                    style.inner_shadow.color(),
                    multiply_alpha(alpha, coverage),
                );
            }
        }
        self.clip = previous;
    }
}

/// Pixels of the largest bitmap kept scaled, and how many are.
const SCALED_PIXELS: usize = 360 * 360;
const SCALED_KEPT: usize = 48;

/// The last sizes asked for that weren't kept.
struct SeenKeys {
    keys: [u64; 64],
    next: usize,
}

impl SeenKeys {
    /// Whether `key` was asked for before; remembers it if not.
    fn again(&mut self, key: u64) -> bool {
        if self.keys.contains(&key) {
            return true;
        }
        if let Some(slot) = self.keys.get_mut(self.next) {
            *slot = key;
        }
        self.next = (self.next + 1) % self.keys.len();
        false
    }
}

static SCALED_SEEN: TicketLock<SeenKeys> = TicketLock::new(SeenKeys {
    keys: [0; 64],
    next: 0,
});
/// Bitmaps at a size they were drawn at (0xAARRGGBB), by what they show.
#[allow(clippy::type_complexity)]
static SCALED: TicketLock<alloc::vec::Vec<(u64, alloc::vec::Vec<u32>)>> =
    TicketLock::new(alloc::vec::Vec::new());

fn frame_area(bounds: Rect) -> usize {
    bounds.width.max(0) as usize * bounds.height.max(0) as usize
}

/// Scales the `sw` x `sh` straight-alpha RGBA bitmap `src` to `dest` with
/// alpha-weighted bilinear sampling and hands every pixel of `area` (inside
/// `dest`) to `put` as position, colour and opacity.
fn scale_rgba(
    dest: Rect,
    area: Rect,
    src: &[u8],
    (sw, sh): (usize, usize),
    opacity: u8,
    mut put: impl FnMut(i32, i32, Color, u8),
) {
    let max_x = (sw as i64 - 1) * 256;
    let max_y = (sh as i64 - 1) * 256;
    for y in area.y..area.bottom() {
        let v = ((((y - dest.y) * 2 + 1) as i64 * sh as i64 * 128) / dest.height as i64 - 128)
            .clamp(0, max_y);
        let (y0, fy) = ((v >> 8) as usize, v & 255);
        let y1 = (y0 + 1).min(sh - 1);
        let (Some(upper), Some(lower)) = (
            src.get(y0 * sw * 4..(y0 + 1) * sw * 4),
            src.get(y1 * sw * 4..(y1 + 1) * sw * 4),
        ) else {
            return;
        };
        // Where the column lies in the bitmap, stepped instead of divided
        // out for every pixel: `at` + `rest` / width.
        let width = dest.width as i64;
        let step = sw as i64 * 256;
        let first = ((area.x - dest.x) as i64 * 2 + 1) * sw as i64 * 128;
        let (mut at, mut rest) = (first / width, first % width);
        for x in area.x..area.right() {
            let u = (at - 128).clamp(0, max_x);
            at += step / width;
            rest += step % width;
            if rest >= width {
                rest -= width;
                at += 1;
            }
            let (x0, fx) = ((u >> 8) as usize, (u & 255) as u32);
            let x1 = (x0 + 1).min(sw - 1);
            let fy = fy as u32;
            let taps = [
                (upper, x0, (256 - fx) * (256 - fy)),
                (upper, x1, fx * (256 - fy)),
                (lower, x0, (256 - fx) * fy),
                (lower, x1, fx * fy),
            ];
            // The weights add up to 65536, so the largest sum is
            // 65536 * 255 * 255 and fits.
            let (mut sum_a, mut sum_r, mut sum_g, mut sum_b) = (0u32, 0u32, 0u32, 0u32);
            for (row, column, weight) in taps {
                let Some(&[red, green, blue, alpha]) = row.get(column * 4..column * 4 + 4) else {
                    continue;
                };
                let wa = weight * u32::from(alpha);
                sum_a += wa;
                sum_r += wa * u32::from(red);
                sum_g += wa * u32::from(green);
                sum_b += wa * u32::from(blue);
            }
            if sum_a == 0 {
                put(x, y, Color::rgb(0, 0, 0), 0);
                continue;
            }
            let alpha = ((sum_a >> 16).min(255) * u32::from(opacity) / 255) as u8;
            let color = Color::rgb(
                (sum_r / sum_a) as u8,
                (sum_g / sum_a) as u8,
                (sum_b / sum_a) as u8,
            );
            put(x, y, color, alpha);
        }
    }
}

/// The first of `from..to` for which `test` holds, given that it then holds
/// for all later ones; `to` when it never does.
fn first_where(from: i32, to: i32, test: impl Fn(i32) -> bool) -> i32 {
    let (mut low, mut high) = (from, to.max(from));
    while low < high {
        let middle = low + (high - low) / 2;
        if test(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// Gives a `width` x `height` XRGB picture rounded corners: each pixel's
/// coverage goes in its top byte.
pub fn round_picture(pixels: &mut [u32], width: i32, height: i32, radii: CornerRadii) {
    let bounds = Rect::new(0, 0, width, height);
    let radii = radii.fit(bounds);
    for (row, y) in pixels.chunks_mut(width.max(1) as usize).zip(0..) {
        for (pixel, x) in row.iter_mut().zip(0..) {
            let coverage = rounded_coverage(bounds, radii, Point::new(x, y));
            *pixel = u32::from(coverage) << 24 | *pixel & 0x00ff_ffff;
        }
    }
}

fn rounded_coverage(bounds: Rect, radii: CornerRadii, point: Point) -> u8 {
    if !bounds.contains(point) {
        return 0;
    }
    let corners = [
        (
            Rect::new(bounds.x, bounds.y, radii.top_left, radii.top_left),
            Point::new(bounds.x + radii.top_left, bounds.y + radii.top_left),
            radii.top_left,
        ),
        (
            Rect::new(
                bounds.right() - radii.top_right,
                bounds.y,
                radii.top_right,
                radii.top_right,
            ),
            Point::new(bounds.right() - radii.top_right, bounds.y + radii.top_right),
            radii.top_right,
        ),
        (
            Rect::new(
                bounds.right() - radii.bottom_right,
                bounds.bottom() - radii.bottom_right,
                radii.bottom_right,
                radii.bottom_right,
            ),
            Point::new(
                bounds.right() - radii.bottom_right,
                bounds.bottom() - radii.bottom_right,
            ),
            radii.bottom_right,
        ),
        (
            Rect::new(
                bounds.x,
                bounds.bottom() - radii.bottom_left,
                radii.bottom_left,
                radii.bottom_left,
            ),
            Point::new(
                bounds.x + radii.bottom_left,
                bounds.bottom() - radii.bottom_left,
            ),
            radii.bottom_left,
        ),
    ];
    for (corner, center, radius) in corners {
        if radius > 0 && corner.contains(point) {
            let mut samples = 0u16;
            let center_x = center.x as i64 * 8;
            let center_y = center.y as i64 * 8;
            let radius = radius as i64 * 8;
            let radius_squared = radius * radius;
            // Nearly every pixel is wholly inside or outside: its sample
            // nearest to the centre and the one farthest from it decide.
            let span = |at: i32, from: i64| {
                let (first, last) = (at as i64 * 8 + 1 - from, at as i64 * 8 + 7 - from);
                let near = if first > 0 { first } else { last.min(0) };
                (near * near, first.abs().max(last.abs()).pow(2))
            };
            let (near_x, far_x) = span(point.x, center_x);
            let (near_y, far_y) = span(point.y, center_y);
            if far_x + far_y <= radius_squared {
                return 255;
            }
            if near_x + near_y > radius_squared {
                return 0;
            }
            for offset_y in [1i64, 3, 5, 7] {
                for offset_x in [1i64, 3, 5, 7] {
                    let dx = point.x as i64 * 8 + offset_x - center_x;
                    let dy = point.y as i64 * 8 + offset_y - center_y;
                    if dx * dx + dy * dy <= radius_squared {
                        samples += 1;
                    }
                }
            }
            return ((samples * 255 + 8) / 16) as u8;
        }
    }
    255
}

fn rounded_edge_distance(bounds: Rect, radii: CornerRadii, point: Point) -> i32 {
    if !bounds.contains(point) || rounded_coverage(bounds, radii, point) == 0 {
        return 0;
    }
    let mut distance = (point.x - bounds.x)
        .min(bounds.right() - 1 - point.x)
        .min(point.y - bounds.y)
        .min(bounds.bottom() - 1 - point.y)
        .max(0);
    let corners = [
        (
            Point::new(bounds.x + radii.top_left, bounds.y + radii.top_left),
            radii.top_left,
            point.x < bounds.x + radii.top_left && point.y < bounds.y + radii.top_left,
        ),
        (
            Point::new(bounds.right() - radii.top_right, bounds.y + radii.top_right),
            radii.top_right,
            point.x >= bounds.right() - radii.top_right && point.y < bounds.y + radii.top_right,
        ),
        (
            Point::new(
                bounds.right() - radii.bottom_right,
                bounds.bottom() - radii.bottom_right,
            ),
            radii.bottom_right,
            point.x >= bounds.right() - radii.bottom_right
                && point.y >= bounds.bottom() - radii.bottom_right,
        ),
        (
            Point::new(
                bounds.x + radii.bottom_left,
                bounds.bottom() - radii.bottom_left,
            ),
            radii.bottom_left,
            point.x < bounds.x + radii.bottom_left
                && point.y >= bounds.bottom() - radii.bottom_left,
        ),
    ];
    for (center, radius, active) in corners {
        if active && radius > 0 {
            let dx = (point.x - center.x) as i64;
            let dy = (point.y - center.y) as i64;
            let radial = integer_sqrt((dx * dx + dy * dy) as u64) as i32;
            distance = distance.min(radius.saturating_sub(radial).max(0));
        }
    }
    distance
}

/// Pixels between `point` and the rounded rectangle (0 inside or on it).
fn outside_distance(bounds: Rect, radii: CornerRadii, point: Point) -> i32 {
    let dx = (bounds.x - point.x)
        .max(point.x - (bounds.right() - 1))
        .max(0);
    let dy = (bounds.y - point.y)
        .max(point.y - (bounds.bottom() - 1))
        .max(0);
    let corners = [
        (
            radii.top_left,
            bounds.x + radii.top_left,
            bounds.y + radii.top_left,
            point.x < bounds.x + radii.top_left && point.y < bounds.y + radii.top_left,
        ),
        (
            radii.top_right,
            bounds.right() - radii.top_right,
            bounds.y + radii.top_right,
            point.x >= bounds.right() - radii.top_right && point.y < bounds.y + radii.top_right,
        ),
        (
            radii.bottom_right,
            bounds.right() - radii.bottom_right,
            bounds.bottom() - radii.bottom_right,
            point.x >= bounds.right() - radii.bottom_right
                && point.y >= bounds.bottom() - radii.bottom_right,
        ),
        (
            radii.bottom_left,
            bounds.x + radii.bottom_left,
            bounds.bottom() - radii.bottom_left,
            point.x < bounds.x + radii.bottom_left
                && point.y >= bounds.bottom() - radii.bottom_left,
        ),
    ];
    for (radius, center_x, center_y, active) in corners {
        if active && radius > 0 {
            let ox = (point.x - center_x) as i64;
            let oy = (point.y - center_y) as i64;
            let radial = integer_sqrt((ox * ox + oy * oy) as u64) as i32;
            return (radial - radius).max(0);
        }
    }
    dx.max(dy)
}

fn integer_sqrt(value: u64) -> u64 {
    if value < 2 {
        return value;
    }
    let mut current = value;
    let mut next = current.div_ceil(2);
    while next < current {
        current = next;
        next = (current + value / current) / 2;
    }
    current
}

fn multiply_alpha(first: u8, second: u8) -> u8 {
    ((first as u16 * second as u16 + 127) / 255) as u8
}

fn capture(frame: &FrameBuffer, area: Rect, destination: &mut [FrostPixel]) {
    let width = area.width as usize;
    let mut chunk = [0u32; 256];
    for y in 0..area.height as usize {
        let mut x = 0;
        while x < width {
            let n = (width - x).min(chunk.len());
            frame.read_xrgb_row(area.x + x as i32, area.y + y as i32, &mut chunk[..n]);
            for (offset, value) in chunk[..n].iter().enumerate() {
                destination[y * width + x + offset] = FrostPixel {
                    red: (value >> 16) as u8,
                    green: (value >> 8) as u8,
                    blue: *value as u8,
                };
            }
            x += n;
        }
    }
}

fn horizontal_blur(
    source: &[FrostPixel],
    destination: &mut [FrostPixel],
    width: usize,
    height: usize,
    radius: usize,
) {
    let destination = &mut destination[..width * height];
    crate::bands::share_rows(destination, width, &|first, rows| {
        let from = first * width;
        blur_rows(&source[from..from + rows.len()], rows, width, radius);
    });
}

/// `horizontal_blur` for some of the rows.
fn blur_rows(source: &[FrostPixel], destination: &mut [FrostPixel], width: usize, radius: usize) {
    for y in 0..destination.len() / width.max(1) {
        let mut start = 0usize;
        let mut end = radius.min(width - 1);
        let mut red = 0u32;
        let mut green = 0u32;
        let mut blue = 0u32;
        for sample_x in start..=end {
            let pixel = source[y * width + sample_x];
            red += pixel.red as u32;
            green += pixel.green as u32;
            blue += pixel.blue as u32;
        }
        for x in 0..width {
            let samples = (end - start + 1) as u32;
            destination[y * width + x] = FrostPixel {
                red: (red / samples) as u8,
                green: (green / samples) as u8,
                blue: (blue / samples) as u8,
            };
            if x + 1 == width {
                continue;
            }
            let next = x + 1;
            let next_start = next.saturating_sub(radius);
            let next_end = next.saturating_add(radius).min(width - 1);
            if next_start > start {
                let pixel = source[y * width + start];
                red -= pixel.red as u32;
                green -= pixel.green as u32;
                blue -= pixel.blue as u32;
            }
            if next_end > end {
                let pixel = source[y * width + next_end];
                red += pixel.red as u32;
                green += pixel.green as u32;
                blue += pixel.blue as u32;
            }
            start = next_start;
            end = next_end;
        }
    }
}

fn transform_frost(pixel: FrostPixel, style: FrostStyle, x: i32, y: i32, seed: u32) -> FrostPixel {
    let luma = (pixel.red as i32 * 54 + pixel.green as i32 * 183 + pixel.blue as i32 * 19) / 256;
    let saturation = style.saturation_percent as i32;
    let brightness = style.brightness_percent as i32;
    let tint_alpha = style.tint.alpha as i32;
    let mut channels = [pixel.red as i32, pixel.green as i32, pixel.blue as i32];
    let tint = [
        style.tint.red as i32,
        style.tint.green as i32,
        style.tint.blue as i32,
    ];
    let noise = noise(x, y, seed) as i32 - 128;
    for (index, channel) in channels.iter_mut().enumerate() {
        *channel = luma + (*channel - luma) * saturation / 100;
        *channel = *channel * brightness / 100;
        *channel = (*channel * (255 - tint_alpha) + tint[index] * tint_alpha) / 255;
        *channel += noise * style.noise_alpha as i32 / 255;
        *channel = (*channel).clamp(0, 255);
    }
    FrostPixel {
        red: channels[0] as u8,
        green: channels[1] as u8,
        blue: channels[2] as u8,
    }
}

fn noise(x: i32, y: i32, seed: u32) -> u8 {
    let mut value =
        seed ^ (x as u32).wrapping_mul(0x9e37_79b9) ^ (y as u32).wrapping_mul(0x85eb_ca6b);
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846c_a68b);
    (value ^ value >> 16) as u8
}

#[derive(Clone, Copy)]
pub struct UiCoreReport {
    pub geometry: bool,
    pub scaling: bool,
    pub interaction: bool,
    pub frost: bool,
    pub verified: bool,
}

#[derive(Clone, Copy)]
pub struct UiRenderReport {
    pub pixels: usize,
    pub captured: bool,
    pub changed: bool,
    pub corner_clipped: bool,
    pub verified: bool,
}

/// The quick ways of drawing rounded shapes, outlines and scaled pictures
/// against their plain per-pixel rules, on shapes at random.
#[cfg(feature = "boot-test")]
pub fn drawing_self_test() -> bool {
    const SIDE: usize = 112;
    static PIXELS: TicketLock<[[u32; SIDE * SIDE]; 2]> = TicketLock::new([[0; SIDE * SIDE]; 2]);
    let mut pixels = PIXELS.lock();
    let [drawn, expected] = &mut *pixels;
    let info = |address: *mut u32| crate::framebuffer::FrameBufferInfo {
        address,
        size: SIDE * SIDE * 4,
        width: SIDE,
        height: SIDE,
        stride: SIDE,
        format: crate::framebuffer::PixelFormat::Bgr,
    };
    // Every one of the 16 samples, as `rounded_coverage` counts them.
    let plain = |bounds: Rect, radius: i32, x: i32, y: i32| -> u8 {
        if !bounds.contains(Point::new(x, y)) {
            return 0;
        }
        let axis = |at: i32, low: i32, high: i32| {
            if at < low + radius {
                Some(low + radius)
            } else if at >= high - radius {
                Some(high - radius)
            } else {
                None
            }
        };
        let (Some(cx), Some(cy)) = (
            axis(x, bounds.x, bounds.right()),
            axis(y, bounds.y, bounds.bottom()),
        ) else {
            return 255;
        };
        let inside = (0..16)
            .filter(|sample| {
                let dx = (x - cx) * 8 + 1 + 2 * (sample % 4);
                let dy = (y - cy) * 8 + 1 + 2 * (sample / 4);
                dx * dx + dy * dy <= radius * radius * 64
            })
            .count();
        ((inside * 255 + 8) / 16) as u8
    };
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |limit: i32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        ((seed >> 20) as u32 % limit.max(1) as u32) as i32
    };
    let mut kept = true;
    for round in 0..240 {
        for (index, (a, b)) in drawn.iter_mut().zip(expected.iter_mut()).enumerate() {
            *a = (index as u32).wrapping_mul(0x0001_0f3d) & 0xff_ffff;
            *b = *a;
        }
        let bounds = Rect::new(next(40) - 10, next(40) - 10, 14 + next(90), 14 + next(90));
        let radius = next(bounds.width.min(bounds.height) / 2 + 1);
        let color = Rgba::new(
            next(256) as u8,
            next(256) as u8,
            next(256) as u8,
            next(256) as u8,
        );
        let clip = Rect::new(next(20), next(20), 60 + next(52), 60 + next(52));
        // SAFETY: each describes its own static buffer.
        let (mut frame, mut plainly) = unsafe {
            (
                FrameBuffer::new(info(drawn.as_mut_ptr())),
                FrameBuffer::new(info(expected.as_mut_ptr())),
            )
        };
        let mut painter = Painter::new(&mut frame);
        let _ = painter.set_clip(clip);
        let clip = painter.clip();
        let width = 1 + round % 3;
        let outline = round % 2 == 1;
        if outline {
            painter.stroke_rounded_rect(bounds, CornerRadii::all(radius), width as u8, color);
        } else {
            painter.fill_rounded_rect(bounds, CornerRadii::all(radius), color);
        }
        let inner = Rect::new(
            bounds.x + width,
            bounds.y + width,
            bounds.width - 2 * width,
            bounds.height - 2 * width,
        );
        for y in clip.y..clip.bottom() {
            for x in clip.x..clip.right() {
                let mut cover = plain(bounds, radius, x, y);
                if outline {
                    cover = cover.saturating_sub(plain(inner, (radius - width).max(0), x, y));
                }
                if cover != 0 {
                    plainly.blend(x, y, color.color(), multiply_alpha(color.alpha, cover));
                }
            }
        }
        if kept && drawn != expected {
            let at = drawn.iter().zip(expected.iter()).position(|(a, b)| a != b);
            crate::serial::format(format_args!(
                "AEROS_DRAWING_DIFFERS outline={outline} width={width} {}x{} at {},{} radius={radius} clip={},{} {}x{} first={},{}\n",
                bounds.width,
                bounds.height,
                bounds.x,
                bounds.y,
                clip.x,
                clip.y,
                clip.width,
                clip.height,
                at.unwrap_or(0) % SIDE,
                at.unwrap_or(0) / SIDE
            ));
        }
        kept &= drawn == expected;
    }
    // A kept picture is drawn like one scaled on the spot.
    let mut picture = [0u8; 24 * 24 * 4];
    for byte in picture.iter_mut() {
        *byte = next(256) as u8;
    }
    let mut place = (Rect::new(0, 0, 1, 1), 255);
    for round in 0..72 {
        drawn.fill(0x20_4060);
        expected.fill(0x20_4060);
        // Each size three times: it is kept from the second one on.
        if round % 3 == 0 {
            place = (
                Rect::new(next(30) - 12, next(30) - 12, 8 + next(80), 8 + next(80)),
                if round % 2 == 0 { 255 } else { next(256) as u8 },
            );
        }
        let (dest, opacity) = place;
        // SAFETY: as above.
        let (mut frame, mut plainly) = unsafe {
            (
                FrameBuffer::new(info(drawn.as_mut_ptr())),
                FrameBuffer::new(info(expected.as_mut_ptr())),
            )
        };
        Painter::new(&mut frame).draw_rgba_scaled_kept(dest, &picture, 24, 24, opacity);
        Painter::new(&mut plainly).draw_rgba_scaled_alpha(dest, &picture, 24, 24, opacity);
        kept &= drawn == expected;
    }
    kept
}

pub fn render_self_test(frame: &mut FrameBuffer) -> UiRenderReport {
    if frame.width() < 64 || frame.height() < 64 {
        return UiRenderReport {
            pixels: 0,
            captured: false,
            changed: false,
            corner_clipped: false,
            verified: false,
        };
    }
    frame.clear(Color::rgb(8, 16, 28));
    for y in 8..40 {
        for x in 8..56 {
            let color = if (x / 4 + y / 4) & 1 == 0 {
                Color::rgb(34, 91, 168)
            } else {
                Color::rgb(184, 71, 122)
            };
            frame.pixel(x, y, color);
        }
    }
    let bounds = Rect::new(8, 8, 48, 32);
    let corner_before = frame.color_at(8, 8);
    let center_before = frame.color_at(32, 24);
    let style = FrostStyle {
        blur_radius: 4,
        saturation_percent: 125,
        brightness_percent: 108,
        tint: Rgba::new(170, 210, 255, 72),
        border: Rgba::new(240, 248, 255, 130),
        border_width: 1,
        inner_highlight: Rgba::new(255, 255, 255, 80),
        noise_alpha: 3,
        ..FrostStyle::CLEAR
    };
    let report = {
        let mut painter = Painter::new(frame);
        painter.frosted_rounded_rect(bounds, CornerRadii::new(12, 6, 14, 3), style, 0xaec0_0001)
    };
    let changed = frame.color_at(32, 24) != center_before;
    let corner_clipped = frame.color_at(8, 8) == corner_before;
    UiRenderReport {
        pixels: report.pixels,
        captured: report.captured,
        changed,
        corner_clipped,
        verified: report.captured && report.pixels == 48 * 32 && changed && corner_clipped,
    }
}

/// Blurred glass that differs by this many levels (of 255) or less can't
/// be told apart; the Radeon's rounding differs from the CPU's by up to 5.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
const GLASS_VISIBLE_GAP: i32 = 8;
/// A broken GPU result (wrong shader, garbage memory) is off by far more.
const GLASS_BROKEN_GAP: i32 = 32;

/// Whether the Radeon's glass may replace the CPU's: at most 2% of the
/// covered pixels differ visibly and none is off by more than a broken
/// result would be.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
fn gpu_glass_matches(covered: usize, differ: usize, worst: i32) -> bool {
    differ.saturating_mul(50) <= covered.max(1) && worst <= GLASS_BROKEN_GAP
}

/// The laptop's real check (half the pixels off by 4-5 levels, counted as
/// 0 visible) keeps the Radeon; garbage or a widespread visible shift doesn't.
pub fn gpu_glass_rule_self_test() -> bool {
    gpu_glass_matches(130_132, 0, 5)
        && !gpu_glass_matches(130_132, 0, 200)
        && !gpu_glass_matches(130_132, 10_000, 20)
        && gpu_glass_matches(130_132, 100, 12)
}

pub fn self_test() -> UiCoreReport {
    let bounds = Rect::new(10, 20, 200, 80);
    let geometry = bounds.contains(Point::new(10, 20))
        && bounds.contains(Point::new(209, 99))
        && !bounds.contains(Point::new(210, 100))
        && bounds
            .inset(Insets::symmetric(10, 20))
            .is_some_and(|value| value == Rect::new(30, 30, 160, 60))
        && CornerRadii::new(100, 100, 100, 100).fit(bounds) == CornerRadii::all(40);
    let scaling = Scale::from_milli(1_500).is_some_and(|scale| {
        scale.logical(10) == 15 && scale.size(Size::new(100, 40)) == Size::new(150, 60)
    });
    let mut state = ButtonInteraction::new();
    let pressed = state.handle(
        bounds,
        Event::PointerPressed {
            position: Point::new(50, 40),
            button: PointerButton::Primary,
        },
    );
    let released = state.handle(
        bounds,
        Event::PointerReleased {
            position: Point::new(50, 40),
            button: PointerButton::Primary,
        },
    );
    state.handle(bounds, Event::FocusChanged(true));
    state.handle(bounds, Event::KeyPressed(Key::Space));
    let keyboard = state.handle(bounds, Event::KeyReleased(Key::Space));
    state.set_disabled(true);
    let disabled = state.handle(
        bounds,
        Event::PointerPressed {
            position: Point::new(50, 40),
            button: PointerButton::Primary,
        },
    );
    let interaction = pressed.capture_pointer
        && released.release_pointer
        && released.activated
        && keyboard.activated
        && !disabled.activated
        && !state.pressed;
    let mut blur_source = [FrostPixel::BLACK; 3];
    blur_source[1].red = 255;
    let mut blur_output = [FrostPixel::BLACK; 3];
    horizontal_blur(&blur_source, &mut blur_output, 3, 1, 1);
    let frost = FrostStyle::CLEAR.valid()
        && !FrostStyle {
            blur_radius: MAX_BLUR_RADIUS + 1,
            ..FrostStyle::CLEAR
        }
        .valid()
        && blur_output[0].red == 127
        && blur_output[1].red == 85
        && blur_output[2].red == 127
        && noise(10, 20, 30) != noise(11, 20, 30);
    UiCoreReport {
        geometry,
        scaling,
        interaction,
        frost,
        verified: geometry && scaling && interaction && frost,
    }
}

// ------------------------------------------------------------ optical glass

/// The glass material every frosted surface is made of: a lens with
/// thickness and an index of refraction, frost, dispersion, a light, and a
/// colour laid over it like a fill layer (alpha = its opacity, 25% for the
/// picker's colours). Logical pixels; `refraction` is the index x 100.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GlassOptics {
    pub depth: u8,
    pub refraction: u16,
    pub splay: u8,
    pub dispersion: u8,
    pub frost: u8,
    pub light_angle: u16,
    pub light: u8,
    pub tint: Rgba,
    pub adaptive: bool,
}

impl GlassOptics {
    /// Thin liquid glass: a clear middle, a rounded lens edge that bends the
    /// background steeply at the rim, light from the top left.
    pub const DEFAULT: Self = Self {
        depth: 15,
        refraction: 200,
        splay: 19,
        dispersion: 12,
        frost: 25,
        light_angle: 135,
        light: 100,
        tint: Rgba::new(255, 255, 255, 0),
        adaptive: true,
    };

    fn optical(self) -> bool {
        self.depth != 0 || self.light != 0 || self.tint.alpha != 0 || self.adaptive
    }
}

static GLASS: TicketLock<GlassOptics> = TicketLock::new(GlassOptics::DEFAULT);
/// One strip of finished glass (colour, coverage in the top byte), held back
/// until the next strip has captured the untouched background above it.
static GLASS_HELD: TicketLock<[u32; MAX_FROST_PIXELS]> = TicketLock::new([0; MAX_FROST_PIXELS]);
static GLASS_SCALE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1024);
/// The pointer over the glass being drawn (physical x, y, hover 0..=1000).
static GLASS_POINTER: TicketLock<Option<(i32, i32, i32)>> = TicketLock::new(None);

/// Lights the next glass drawn from the pointer (None turns it off again).
pub fn set_glass_pointer(pointer: Option<(i32, i32, i32)>) {
    *GLASS_POINTER.lock() = pointer.filter(|p| p.2 > 0);
}

/// Far-side rim strength and inner edge glow of the liquid glass (x256).
const BACK_RIM: i32 = 205;
const EDGE_GLOW: i32 = 13;

/// How far the background is pulled in at `t` (0..=256, inner edge of the
/// splay band to the rim): a rounded edge, flat inside, steep at the rim.
fn lens_profile(t: i32) -> i32 {
    let t = t.clamp(0, 256);
    256 - (65_536 - t * t).isqrt()
}

/// (1 - d²/r²)² x 1024.
fn soft_falloff(distance2: i64, reach2: i64) -> i64 {
    let near = (1024 - distance2 * 1024 / reach2.max(1)).max(0);
    near * near / 1024
}

pub fn glass_optics() -> GlassOptics {
    *GLASS.lock()
}

/// Set once the first GPU glass job has been compared with the CPU's.
#[cfg(feature = "linux-drivers")]
static GPU_GLASS_CHECKED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static GLASS_GENERATION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn set_glass_optics(optics: GlassOptics) {
    *GLASS.lock() = optics;
    GLASS_GENERATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// Bumps whenever the material changes, for caches of drawn glass.
pub fn glass_generation() -> u64 {
    GLASS_GENERATION.load(core::sync::atomic::Ordering::Relaxed)
}

/// sin of `degrees` x 256 (Bhaskara I approximation, within 0.2%).
fn sin256(degrees: i32) -> i32 {
    let d = degrees.rem_euclid(360);
    let (x, sign) = if d > 180 { (d - 180, -1) } else { (d, 1) };
    let p = x * (180 - x);
    sign * 256 * 4 * p / (40_500 - p)
}

/// Signed distance into a rounded rectangle at pixel (x, y) centre in
/// 1/16 px (positive inside) and the outward normal x 256.
fn rounded_sdf(bounds: Rect, radii: CornerRadii, x: i32, y: i32) -> (i32, i32, i32) {
    let px = x * 16 + 8 - (bounds.x * 16 + bounds.width * 8);
    let py = y * 16 + 8 - (bounds.y * 16 + bounds.height * 8);
    let radius = match (px < 0, py < 0) {
        (true, true) => radii.top_left,
        (false, true) => radii.top_right,
        (false, false) => radii.bottom_right,
        (true, false) => radii.bottom_left,
    } * 16;
    let qx = px.abs() - (bounds.width * 8 - radius);
    let qy = py.abs() - (bounds.height * 8 - radius);
    let (ox, oy) = (qx.max(0) as i64, qy.max(0) as i64);
    let outside = (ox * ox + oy * oy).isqrt() as i32;
    let distance = -(outside + qx.max(qy).min(0) - radius);
    let (nx, ny) = if qx > 0 && qy > 0 && outside > 0 {
        (qx * 256 / outside, qy * 256 / outside)
    } else if qx > qy {
        (256, 0)
    } else {
        (0, 256)
    };
    (
        distance,
        if px < 0 { -nx } else { nx },
        if py < 0 { -ny } else { ny },
    )
}

fn channel(pixel: FrostPixel, index: usize) -> i32 {
    match index {
        0 => pixel.red as i32,
        1 => pixel.green as i32,
        _ => pixel.blue as i32,
    }
}

/// Bilinear sample of one channel at (x, y) in 1/16 px of the buffer.
fn bilinear(
    buffer: &[FrostPixel],
    width: usize,
    height: usize,
    x: i32,
    y: i32,
    index: usize,
) -> i32 {
    let x = x.clamp(0, (width as i32 - 1) * 16);
    let y = y.clamp(0, (height as i32 - 1) * 16);
    let (x0, y0) = ((x >> 4) as usize, (y >> 4) as usize);
    let (fx, fy) = (x & 15, y & 15);
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let at = |sx: usize, sy: usize| channel(buffer[sy * width + sx], index);
    let top = at(x0, y0) * (16 - fx) + at(x1, y0) * fx;
    let bottom = at(x0, y1) * (16 - fx) + at(x1, y1) * fx;
    (top * (16 - fy) + bottom * fy + 128) / 256
}

fn vertical_blur(
    source: &[FrostPixel],
    destination: &mut [FrostPixel],
    width: usize,
    height: usize,
    radius: usize,
) {
    /// The destination, written by several processors, each its own columns.
    struct Cells(*mut FrostPixel, usize);
    // SAFETY: only `put` uses the pointer, and no two bands share a column.
    unsafe impl Sync for Cells {}
    impl Cells {
        fn put(&self, index: usize, pixel: FrostPixel) {
            if index < self.1 {
                // SAFETY: inside the destination, in a column of this band.
                unsafe { *self.0.add(index) = pixel };
            }
        }
    }
    const COLUMNS: usize = 128;
    let cells = Cells(destination.as_mut_ptr(), destination.len());
    let cells = &cells;
    let columns = |from: usize, to: usize| {
        blur_columns(
            source,
            &|index, pixel| cells.put(index, pixel),
            width,
            height,
            radius,
            from..to,
        );
    };
    crate::bands::share(width.div_ceil(COLUMNS), &|band| {
        columns(band * COLUMNS, ((band + 1) * COLUMNS).min(width));
    });
}

/// `vertical_blur` for some of the columns.
fn blur_columns(
    source: &[FrostPixel],
    put: &dyn Fn(usize, FrostPixel),
    width: usize,
    height: usize,
    radius: usize,
    columns: core::ops::Range<usize>,
) {
    for x in columns {
        let (mut start, mut end) = (0usize, radius.min(height - 1));
        let mut sum = [0u32; 3];
        for y in start..=end {
            let p = source[y * width + x];
            sum[0] += p.red as u32;
            sum[1] += p.green as u32;
            sum[2] += p.blue as u32;
        }
        for y in 0..height {
            let samples = (end - start + 1) as u32;
            put(
                y * width + x,
                FrostPixel {
                    red: (sum[0] / samples) as u8,
                    green: (sum[1] / samples) as u8,
                    blue: (sum[2] / samples) as u8,
                },
            );
            if y + 1 == height {
                break;
            }
            let next_start = (y + 1).saturating_sub(radius);
            let next_end = (y + 1 + radius).min(height - 1);
            if next_start > start {
                let p = source[start * width + x];
                sum[0] -= p.red as u32;
                sum[1] -= p.green as u32;
                sum[2] -= p.blue as u32;
            }
            if next_end > end {
                let p = source[next_end * width + x];
                sum[0] += p.red as u32;
                sum[1] += p.green as u32;
                sum[2] += p.blue as u32;
            }
            start = next_start;
            end = next_end;
        }
    }
}

impl Painter<'_> {
    /// Frosted glass as a lens: the background is blurred (two box passes
    /// each way, close to a Gaussian), bent outward near the rim by the
    /// depth and refraction over the splay band, each colour by a slightly
    /// different amount (dispersion), graded, held to a legible brightness,
    /// filtered through the tinted crystal and lit from one direction: a
    /// specular rim facing the light, shade on the far side. Works in strips,
    /// so a full-screen sheet needs no more memory than a small panel.
    /// False when the material is switched off.
    fn optical_glass(
        &mut self,
        area: Rect,
        bounds: Rect,
        radii: CornerRadii,
        style: FrostStyle,
        seed: u32,
        optics: GlassOptics,
    ) -> bool {
        if !optics.optical() {
            return false;
        }
        let scale = GLASS_SCALE.load(core::sync::atomic::Ordering::Relaxed) as i32;
        let physical = |logical: i32| (logical * scale + 512) / 1024;
        let splay = (physical(optics.splay as i32) * 16).max(16);
        let bend =
            physical(optics.depth as i32) * 16 * (optics.refraction.max(100) as i32 - 100) / 50;
        let spread = optics.dispersion as i32;
        let blur = (style.blur_radius as usize * optics.frost as usize / 100)
            .min(MAX_BLUR_RADIUS as usize);
        let pass = if blur == 0 { 0 } else { (blur * 3 / 5).max(1) };
        let margin = (blur + 2) as i32 + bend * (100 + spread) / 1600;
        let (frame_w, frame_h) = (self.frame.width() as i32, self.frame.height() as i32);
        let left = (area.x - margin).max(0);
        let right = (area.right() + margin).min(frame_w);
        let width = (right - left).max(0) as usize;
        if width == 0 {
            return true;
        }
        let pointer = *GLASS_POINTER.lock();
        let mut light_x = sin256(optics.light_angle as i32 + 90);
        let mut light_y = -sin256(optics.light_angle as i32);
        if let Some((px, py, amount)) = pointer {
            // The light swings toward the pointer.
            let vx = (px - (bounds.x + bounds.width / 2)) as i64;
            let vy = (py - (bounds.y + bounds.height / 2)) as i64;
            let length = (vx * vx + vy * vy).isqrt().max(1);
            let weight = 870 * amount as i64 / 1000;
            let bx = (light_x as i64 * (1000 - weight) + vx * 256 / length * weight) / 1000;
            let by = (light_y as i64 * (1000 - weight) + vy * 256 / length * weight) / 1000;
            let norm = (bx * bx + by * by).isqrt().max(1);
            light_x = (bx * 256 / norm) as i32;
            light_y = (by * 256 / norm) as i32;
        }
        let intensity = optics.light as i32;
        let rim = (physical(28) * 16 / 10).max(16);
        let shade = (physical(7) * 16).max(16);
        let style = FrostStyle {
            tint: Rgba::new(
                style.tint.red,
                style.tint.green,
                style.tint.blue,
                style.tint.alpha / 2,
            ),
            noise_alpha: 0,
            ..style
        };
        let crystal = optics.tint;
        let filter = [
            crystal.red as i32,
            crystal.green as i32,
            crystal.blue as i32,
        ];
        let tint_luma = (style.tint.red as i32 * 54
            + style.tint.green as i32 * 183
            + style.tint.blue as i32 * 19)
            / 256;
        let dark_glass = style.tint.alpha < 40 || tint_luma < 128;
        let reach = splay.max(shade) / 16 + 8;
        let mut shape = bounds;
        if bounds.x <= 0 {
            shape.x -= reach;
            shape.width += reach;
        }
        if bounds.y <= 0 {
            shape.y -= reach;
            shape.height += reach;
        }
        if bounds.right() >= frame_w {
            shape.width += reach;
        }
        if bounds.bottom() >= frame_h {
            shape.height += reach;
        }
        crate::desktop::pump_cursor();
        #[cfg(feature = "linux-drivers")]
        let checking = !GPU_GLASS_CHECKED.load(core::sync::atomic::Ordering::Relaxed);
        #[cfg(feature = "linux-drivers")]
        let gpu_started = crate::time::monotonic_nanoseconds();
        #[cfg(feature = "linux-drivers")]
        let gpu_ran = self.gpu_glass(
            area,
            shape,
            radii,
            style,
            seed,
            [left, right, margin],
            [splay, bend, spread, rim, shade, light_x, light_y, intensity],
            pass,
            optics,
            dark_glass,
            checking,
            pointer.map(|(x, y, amount)| [x, y, amount, physical(55), physical(70)]),
        );
        #[cfg(not(feature = "linux-drivers"))]
        let gpu_ran = false;
        #[cfg(feature = "linux-drivers")]
        frost_prof(1, gpu_started);
        #[cfg(feature = "linux-drivers")]
        if gpu_ran && !checking {
            crate::desktop::pump_cursor();
            return true;
        }
        // Only the processor works in strips: a wide sheet with a big blur
        // leaves none, but the GPU above takes it whole.
        let rows = (MAX_FROST_PIXELS / width) as i32 - 2 * margin;
        slow_glass(
            area,
            if gpu_ran {
                "first check"
            } else if rows < 4 {
                "GPU refused, too wide for strips"
            } else {
                "GPU refused"
            },
        );
        if rows < 4 {
            return false;
        }
        let mut contrast: Option<(i32, i32)> = None;
        let mut scratch = FROST_SCRATCH.lock();
        let mut held = GLASS_HELD.lock();
        let mut held_rows: Option<(i32, i32)> = None;
        let mut strip = area.y;
        while strip < area.bottom() {
            crate::desktop::pump_cursor();
            let strip_end = (strip + rows).min(area.bottom());
            let top = (strip - margin).max(0);
            let bottom = (strip_end + margin).min(frame_h);
            let height = (bottom - top) as usize;
            let count = width * height;
            let t_capture = crate::time::monotonic_nanoseconds();
            capture(
                self.frame,
                Rect::new(left, top, width as i32, height as i32),
                &mut scratch.source[..count],
            );
            let t_blur = frost_prof(2, t_capture);
            if let Some((from, to)) = held_rows.take() {
                self.flush_held(&held[..], area, from, to);
            }
            let FrostScratch { source, horizontal } = &mut *scratch;
            if pass > 0 {
                horizontal_blur(
                    &source[..count],
                    &mut horizontal[..count],
                    width,
                    height,
                    pass,
                );
                horizontal_blur(
                    &horizontal[..count],
                    &mut source[..count],
                    width,
                    height,
                    pass,
                );
                vertical_blur(
                    &source[..count],
                    &mut horizontal[..count],
                    width,
                    height,
                    pass,
                );
                vertical_blur(
                    &horizontal[..count],
                    &mut source[..count],
                    width,
                    height,
                    pass,
                );
            }
            let t_shade = frost_prof(3, t_blur);
            let blurred = &source[..count];
            let (gain, lift) = *contrast.get_or_insert_with(|| {
                if !optics.adaptive {
                    return (256, 0);
                }
                let (mut total, mut samples) = (0i64, 0i64);
                for y in ((strip - top) as usize..(strip_end - top) as usize).step_by(9) {
                    for x in ((area.x - left) as usize..(area.right() - left) as usize).step_by(9) {
                        let p = blurred[y * width + x];
                        total +=
                            (p.red as i64 * 54 + p.green as i64 * 183 + p.blue as i64 * 19) / 256;
                        samples += 1;
                    }
                }
                let mean = (total / samples.max(1)) as i32;
                if dark_glass {
                    (if mean > 118 { 118 * 256 / mean } else { 256 }, 0)
                } else {
                    (256, (150 - mean).max(0))
                }
            });
            let shade_rows = |first: usize, held: &mut [u32]| {
                for (index, held) in held.chunks_mut(area.width as usize).enumerate() {
                    let y = strip + (first + index) as i32;
                    let local_y = y - top;
                    for x in area.x..area.right() {
                        let slot = (x - area.x) as usize;
                        let (distance, nx, ny) = rounded_sdf(shape, radii, x, y);
                        if distance <= -8 {
                            held[slot] = 0;
                            continue;
                        }
                        let coverage = ((distance + 8) * 255 / 16).clamp(0, 255) as u8;
                        let local_x = x - left;
                        // Under the pointer the glass swells like a soft magnifier.
                        let (swell_x, swell_y, glow) = match pointer {
                            Some((px, py, amount)) => {
                                let (dx, dy) = ((x - px) as i64, (y - py) as i64);
                                let d2 = dx * dx + dy * dy;
                                let reach = physical(55) as i64;
                                let k = soft_falloff(d2, reach * reach * 2) * amount as i64 / 1000;
                                let light = physical(70) as i64;
                                let g = soft_falloff(d2, light * light * 2) * amount as i64 / 1000;
                                (
                                    (-dx * k * 16 * 13 / 100 / 1024) as i32,
                                    (-dy * k * 16 * 13 / 100 / 1024) as i32,
                                    g as i32,
                                )
                            }
                            None => (0, 0, 0),
                        };
                        let flat = distance >= splay || bend == 0;
                        let mut rgb = if flat && swell_x == 0 && swell_y == 0 {
                            let p = blurred[local_y as usize * width + local_x as usize];
                            [p.red as i32, p.green as i32, p.blue as i32]
                        } else {
                            let shift = if flat {
                                0
                            } else {
                                bend * lens_profile((splay - distance) * 256 / splay) / 256
                            };
                            let sample = |percent: i32, index: usize| {
                                let s = shift * percent / 100;
                                bilinear(
                                    blurred,
                                    width,
                                    height,
                                    local_x * 16 + nx * s / 256 + swell_x,
                                    local_y * 16 + ny * s / 256 + swell_y,
                                    index,
                                )
                            };
                            [
                                sample(100 + spread, 0),
                                sample(100, 1),
                                sample(100 - spread, 2),
                            ]
                        };
                        for value in rgb.iter_mut() {
                            *value = *value * gain / 256;
                            *value += (255 - *value) * lift / 255;
                        }
                        let graded = transform_frost(
                            FrostPixel {
                                red: rgb[0].clamp(0, 255) as u8,
                                green: rgb[1].clamp(0, 255) as u8,
                                blue: rgb[2].clamp(0, 255) as u8,
                            },
                            style,
                            x,
                            y,
                            seed,
                        );
                        let mut out = [graded.red as i32, graded.green as i32, graded.blue as i32];
                        let facing = (nx * light_x + ny * light_y) / 256;
                        // Specular rim facing the light, a weaker one on the far side.
                        let mut highlight = if distance < rim {
                            let side = if facing > 0 { 256 } else { BACK_RIM };
                            intensity * facing / 256 * facing / 256 * side / 256 * (rim - distance)
                                / rim
                                * 255
                                / 100
                        } else {
                            0
                        };
                        if distance < shade {
                            let inside = (shade - distance) * 256 / shade;
                            highlight += EDGE_GLOW * inside / 256 * inside / 256;
                        }
                        if glow > 0 {
                            // Light poured into the glass: brighter, richer colour.
                            let luma = (out[0] * 54 + out[1] * 183 + out[2] * 19) / 256;
                            for value in out.iter_mut() {
                                *value = luma + (*value - luma) * (1024 + 287 * glow / 1024) / 1024;
                                *value = *value * (1024 + 389 * glow / 1024) / 1024;
                            }
                            if distance < rim * 2 {
                                let near = (rim * 2 - distance) * 256 / (rim * 2);
                                highlight += 192 * glow / 1024 * near / 256 * near / 256;
                            }
                        }
                        let highlight = highlight.min(255);
                        for (index, value) in out.iter_mut().enumerate() {
                            *value = (*value * (255 - crystal.alpha as i32)
                                + filter[index] * crystal.alpha as i32)
                                / 255;
                            *value = (*value).clamp(0, 255);
                            *value += (255 - *value) * highlight / 256;
                        }
                        held[slot] = (coverage as u32) << 24
                            | (out[0].clamp(0, 255) as u32) << 16
                            | (out[1].clamp(0, 255) as u32) << 8
                            | out[2].clamp(0, 255) as u32;
                    }
                }
            };
            let area_rows = (strip_end - strip) as usize * area.width as usize;
            crate::bands::share_rows(&mut held[..area_rows], area.width as usize, &shade_rows);
            held_rows = Some((strip, strip_end));
            strip = strip_end;
            frost_prof(4, t_shade);
        }
        if let Some((from, to)) = held_rows {
            self.flush_held(&held[..], area, from, to);
        }
        #[cfg(feature = "linux-drivers")]
        if checking
            && gpu_ran
            && !GPU_GLASS_CHECKED.swap(true, core::sync::atomic::Ordering::Relaxed)
            && let Some((_, result)) = crate::linux::gpu_glass_buffers()
        {
            self.compare_gpu_glass(&result[..], area);
        }
        true
    }

    /// The first GPU glass job is also drawn on the CPU: logs how many fully
    /// covered pixels differ visibly and by how much at most.
    #[cfg(feature = "linux-drivers")]
    fn compare_gpu_glass(&self, result: &[u32], area: Rect) {
        let (mut differ, mut worst, mut covered) = (0usize, 0i32, 0usize);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let value =
                    result[(y - area.y) as usize * area.width as usize + (x - area.x) as usize];
                if value >> 24 != 255 {
                    continue;
                }
                covered += 1;
                let Some(cpu) = self.frame.color_at(x, y) else {
                    continue;
                };
                let gap = (cpu.red as i32 - (value >> 16 & 255) as i32)
                    .abs()
                    .max((cpu.green as i32 - (value >> 8 & 255) as i32).abs())
                    .max((cpu.blue as i32 - (value & 255) as i32).abs());
                if gap > GLASS_VISIBLE_GAP {
                    differ += 1;
                }
                worst = worst.max(gap);
            }
        }
        crate::serial::format(format_args!(
            "AEROS_GPU_GLASS_CHECK area={}x{} covered={covered} differ={differ} worst={worst}\n",
            area.width, area.height
        ));
        crate::linux::log_line(format_args!(
            "gpu glass check: {}x{}, {covered} pixels, {differ} visibly differ (worst by {worst})",
            area.width, area.height
        ));
        if !gpu_glass_matches(covered, differ, worst) {
            crate::linux::log_line(format_args!(
                "gpu glass: doesn't match the CPU, drawing glass on the CPU"
            ));
            crate::linux::disable_gpu_glass();
        }
    }

    /// The same glass on the Radeon (kernel/linux/gpu/glass.c): the whole
    /// capture in one go, blurred and shaded there, written back here (not
    /// when `checking`: the CPU then draws it too, to compare).
    #[cfg(feature = "linux-drivers")]
    #[allow(clippy::too_many_arguments)]
    fn gpu_glass(
        &mut self,
        area: Rect,
        shape: Rect,
        radii: CornerRadii,
        style: FrostStyle,
        seed: u32,
        [left, right, margin]: [i32; 3],
        [splay, bend, spread, rim, shade, light_x, light_y, intensity]: [i32; 8],
        pass: usize,
        optics: GlassOptics,
        dark_glass: bool,
        checking: bool,
        pointer: Option<[i32; 5]>,
    ) -> bool {
        let Some((source, result)) = crate::linux::gpu_glass_buffers() else {
            return false;
        };
        let top = (area.y - margin).max(0);
        let bottom = (area.bottom() + margin).min(self.frame.height() as i32);
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        if width * height > source.len() || (area.width * area.height) as usize > result.len() {
            return false;
        }
        let (mut total, mut samples) = (0i64, 0i64);
        let info = self.frame.info();
        // In the shared frame the GPU reads the background and writes the
        // glass itself (not for the check, which compares with the CPU).
        let in_place = if checking {
            None
        } else {
            crate::linux::gpu_frame_address(info.address)
        };
        if in_place.is_none() {
            for y in 0..height {
                self.frame.read_xrgb_row(
                    left,
                    top + y as i32,
                    &mut source[y * width..(y + 1) * width],
                );
            }
        }
        if optics.adaptive {
            for y in ((area.y - top) as usize..(area.bottom() - top) as usize).step_by(9) {
                for x in ((area.x - left) as usize..(area.right() - left) as usize).step_by(9) {
                    let p = if in_place.is_some() {
                        self.frame
                            .color_at(left + x as i32, top + y as i32)
                            .map_or(0, |c| {
                                (c.red as u32) << 16 | (c.green as u32) << 8 | c.blue as u32
                            })
                    } else {
                        source[y * width + x]
                    };
                    total += ((p >> 16 & 255) as i64 * 54
                        + (p >> 8 & 255) as i64 * 183
                        + (p & 255) as i64 * 19)
                        / 256;
                    samples += 1;
                }
            }
        }
        let mean = (total / samples.max(1)) as i32;
        let (gain, lift) = if !optics.adaptive {
            (256, 0)
        } else if dark_glass {
            (if mean > 118 { 118 * 256 / mean } else { 256 }, 0)
        } else {
            (256, (150 - mean).max(0))
        };
        let args = crate::linux::GlassArgs {
            width: width as i32,
            height: height as i32,
            radius: pass as i32,
            left,
            top,
            ax: area.x,
            ay: area.y,
            aw: area.width,
            ah: area.height,
            sx: shape.x,
            sy: shape.y,
            sw: shape.width,
            sh: shape.height,
            radii: [
                radii.top_left,
                radii.top_right,
                radii.bottom_right,
                radii.bottom_left,
            ],
            splay,
            bend,
            spread,
            gain,
            lift,
            rim,
            shade,
            light_x,
            light_y,
            intensity,
            tint: [
                style.tint.red as i32,
                style.tint.green as i32,
                style.tint.blue as i32,
                style.tint.alpha as i32,
            ],
            saturation: style.saturation_percent as i32,
            brightness: style.brightness_percent as i32,
            noise_alpha: style.noise_alpha as i32,
            seed,
            crystal: [
                optics.tint.red as i32,
                optics.tint.green as i32,
                optics.tint.blue as i32,
                optics.tint.alpha as i32,
            ],
            pointer: pointer.map_or([0; 3], |p| [p[0], p[1], p[2]]),
            swell_reach: pointer.map_or(0, |p| p[3]),
            glow_reach: pointer.map_or(0, |p| p[4]),
            frame: in_place.unwrap_or(0),
            frame_stride: info.stride as i32,
            ..Default::default()
        };
        if !crate::linux::gpu_glass(&args) {
            return false;
        }
        if in_place.is_some() {
            self.frame.note(area.x, area.y, area.width, area.height);
        }
        if !checking && in_place.is_none() {
            self.flush_held(&result[..], area, area.y, area.bottom());
        }
        true
    }

    /// Writes a held strip of glass (rows `from..to` of `area`) to the frame.
    fn flush_held(&mut self, held: &[u32], area: Rect, from: i32, to: i32) {
        let width = area.width as usize;
        for y in from..to {
            let start = (y - from) as usize * width;
            self.frame
                .put_coverage_row(area.x, y, &held[start..start + width]);
        }
    }
}
