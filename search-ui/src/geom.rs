//! Whole-pixel geometry, with the same shapes as AerOS's `aerui`.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub const fn contains(self, at: Point) -> bool {
        at.x >= self.x && at.y >= self.y && at.x < self.right() && at.y < self.bottom()
    }

    pub fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()).saturating_sub(x).max(0);
        let height = self.bottom().min(other.bottom()).saturating_sub(y).max(0);
        Self { x, y, width, height }
    }

    pub const fn inset(self, by: i32) -> Self {
        self.shrink(Edges::all(by))
    }

    pub const fn shrink(self, by: Edges) -> Self {
        let width = self.width.saturating_sub(by.across());
        let height = self.height.saturating_sub(by.down());
        Self {
            x: self.x.saturating_add(by.left),
            y: self.y.saturating_add(by.top),
            width: if width < 0 { 0 } else { width },
            height: if height < 0 { 0 } else { height },
        }
    }

    pub const fn moved(self, by: Point) -> Self {
        Self { x: self.x.saturating_add(by.x), y: self.y.saturating_add(by.y), ..self }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Edges {
    pub const fn all(by: i32) -> Self {
        Self { top: by, right: by, bottom: by, left: by }
    }

    pub const fn across(self) -> i32 {
        self.left.saturating_add(self.right)
    }

    pub const fn down(self) -> i32 {
        self.top.saturating_add(self.bottom)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Corners {
    pub top_left: i32,
    pub top_right: i32,
    pub bottom_right: i32,
    pub bottom_left: i32,
}

impl Corners {
    pub const SQUARE: Self = Self::all(0);
    /// Rounder than any box; brought down to half the height when drawn.
    pub const CAPSULE: Self = Self::all(1 << 16);

    pub const fn all(by: i32) -> Self {
        Self { top_left: by, top_right: by, bottom_right: by, bottom_left: by }
    }

    pub fn map(self, f: impl Fn(i32) -> i32) -> Self {
        Self {
            top_left: f(self.top_left),
            top_right: f(self.top_right),
            bottom_right: f(self.bottom_right),
            bottom_left: f(self.bottom_left),
        }
    }

    pub fn fitting(self, rect: Rect) -> Self {
        let most = (rect.width.min(rect.height) / 2).max(0);
        self.map(|by| by.clamp(0, most))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Rgba {
    pub const CLEAR: Self = Self::new(0, 0, 0, 0);
    pub const WHITE: Self = Self::grey(255);
    pub const BLACK: Self = Self::grey(0);

    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self { red, green, blue, alpha }
    }

    pub const fn grey(white: u8) -> Self {
        Self::new(white, white, white, 255)
    }

    pub const fn hex(rgb: u32) -> Self {
        Self::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255)
    }

    /// The colour at a share of its own opacity, in thousandths.
    pub const fn at(self, thousandths: u32) -> Self {
        let share = if thousandths > 1000 { 1000 } else { thousandths };
        Self { alpha: ((self.alpha as u32 * share + 500) / 1000) as u8, ..self }
    }

    /// This far towards another colour, of 255.
    pub fn toward(self, to: Self, along: u8) -> Self {
        let mix = |a: u8, b: u8| {
            ((u32::from(a) * (255 - u32::from(along)) + u32::from(b) * u32::from(along) + 127) / 255) as u8
        };
        Self::new(mix(self.red, to.red), mix(self.green, to.green), mix(self.blue, to.blue), mix(self.alpha, to.alpha))
    }

    pub const fn faded(self, alpha: u8) -> Self {
        Self { alpha: ((self.alpha as u32 * alpha as u32 + 127) / 255) as u8, ..self }
    }
}

/// Points to pixels, 1024 to the point, as in `aerui`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale(u32);

impl Scale {
    pub const ONE: Self = Self(1024);

    /// Kept between a half and eight times.
    pub const fn new(per_1024: u32) -> Self {
        Self(if per_1024 < 512 {
            512
        } else if per_1024 > 8192 {
            8192
        } else {
            per_1024
        })
    }

    pub fn px(self, points: i32) -> i32 {
        if points == 0 {
            return 0;
        }
        let scaled = (i64::from(points) * i64::from(self.0) + 512) >> 10;
        let scaled = scaled.clamp(i64::from(i32::MIN / 4), i64::from(i32::MAX / 4)) as i32;
        // A hairline stays visible at every scale.
        if points > 0 { scaled.max(1) } else { scaled }
    }

    pub fn edges(self, by: Edges) -> Edges {
        Edges { top: self.px(by.top), right: self.px(by.right), bottom: self.px(by.bottom), left: self.px(by.left) }
    }
}
