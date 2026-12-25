//! What the system underneath has to be able to do. AerOS implements these two
//! traits over `aerui::Painter`; see README.md for the mapping.
use crate::geom::{Corners, Point, Rect, Rgba};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Weight {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// A font size in tenths, points in a view and pixels on a canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Font {
    pub tenths: i32,
    pub weight: Weight,
    pub mono: bool,
}

impl Font {
    pub const fn new(tenths: i32) -> Self {
        Self { tenths, weight: Weight::Regular, mono: false }
    }

    pub const fn weight(self, weight: Weight) -> Self {
        Self { weight, ..self }
    }

    pub const fn mono(self) -> Self {
        Self { mono: true, ..self }
    }
}

/// A picture the host keeps: a site's icon, a page's preview, an avatar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImageId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub colour: Rgba,
    pub radius: i32,
    pub down: i32,
}

pub trait Measure {
    fn text_width(&self, text: &str, font: Font) -> i32;

    /// The height of one line, in pixels.
    fn line_height(&self, font: Font) -> i32 {
        (font.tenths.saturating_mul(12) + 50) / 100
    }
}

/// Every colour has straight alpha, and every rectangle is in pixels.
pub trait Canvas: Measure {
    fn set_clip(&mut self, clip: Rect);
    fn fill(&mut self, rect: Rect, corners: Corners, colour: Rgba);
    /// A line of `width` just inside the rectangle's edge.
    fn stroke(&mut self, rect: Rect, corners: Corners, width: i32, colour: Rgba);
    /// `coverage` is one byte a pixel, `rect.width * rect.height` of them.
    fn mask(&mut self, rect: Rect, coverage: &[u8], colour: Rgba);
    /// `at` is the top left of the line's box.
    fn text(&mut self, at: Point, text: &str, font: Font, colour: Rgba);

    /// False if the host has no such picture; the letter is drawn instead.
    fn image(&mut self, _rect: Rect, _corners: Corners, _image: ImageId, _alpha: u8) -> bool {
        false
    }

    /// A surface of the host's glass. False if it has none; `tint` is filled instead.
    fn glass(&mut self, _rect: Rect, _corners: Corners, _tint: Rgba) -> bool {
        false
    }

    /// Rings around the shape, fainter outwards. A host with a real blur replaces this.
    fn shadow(&mut self, rect: Rect, corners: Corners, shadow: Shadow) {
        let reach = shadow.radius.clamp(0, 64);
        let step = (reach / 12).max(1);
        // Begins under the shape, so that what the drop uncovers is shaded too.
        let mut out = -(shadow.down.clamp(0, 64) + step) / step * step;
        while out < reach {
            let left = (reach - out.max(0)) as u32;
            let share = left * left * 550 / (reach * reach).max(1) as u32;
            let ring =
                Rect::new(rect.x, rect.y.saturating_add(shadow.down), rect.width, rect.height).inset(-out - step);
            let round = corners.map(|by| by + out + step);
            self.stroke(ring, round.fitting(ring), step, shadow.colour.at(share));
            out += step;
        }
    }
}
