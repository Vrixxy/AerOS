//! Search's colours, sizes and motion, from Palette, Greys, Metrics and Motion.
use crate::canvas::Shadow;
use crate::geom::Rgba;

const fn black(ten_thousandths: u32) -> Rgba {
    Rgba::new(0, 0, 0, ((ten_thousandths * 255 + 5000) / 10_000) as u8)
}

const fn white(ten_thousandths: u32) -> Rgba {
    Rgba::new(255, 255, 255, ((ten_thousandths * 255 + 5000) / 10_000) as u8)
}

/// The greys rows and tabs wear, which depend on the ground under them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Greys {
    pub wash: Rgba,
    pub hover: Rgba,
    pub tile: Rgba,
    pub pin_live: Rgba,
    pub mark_live: Rgba,
    pub wash_on_tile: Rgba,
    pub hover_on_tile: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    pub hairline: Rgba,
}

const fn greys(v: [u32; 10], dark: bool) -> Greys {
    const fn pick(v: u32, dark: bool) -> Rgba {
        if dark { white(v) } else { black(v) }
    }
    let [wash, hover, tile, pin_live, mark_live, wash_on_tile, hover_on_tile, muted, faint, hairline] = v;
    Greys {
        wash: pick(wash, dark),
        hover: pick(hover, dark),
        tile: pick(tile, dark),
        pin_live: pick(pin_live, dark),
        mark_live: pick(mark_live, dark),
        wash_on_tile: pick(wash_on_tile, dark),
        hover_on_tile: pick(hover_on_tile, dark),
        muted: pick(muted, dark),
        faint: pick(faint, dark),
        hairline: pick(hairline, dark),
    }
}

/// Which ground the tabs lie on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ground {
    /// The page's own white.
    #[default]
    White,
    /// The frame around a page drawn as a card.
    Frame,
    /// Colour, a picture or glass, which needs stronger greys.
    Bold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    pub ground: Rgba,
    pub ink: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    pub hairline: Rgba,
    pub wash: Rgba,
    pub hover: Rgba,
    pub frame: Rgba,
    pub resting: Rgba,
    pub safe: Rgba,
    pub unsafe_: Rgba,
    pub danger: Rgba,
    pub accent: Rgba,
    pub greys: Greys,
}

impl Theme {
    pub const LIGHT: Self = Self {
        dark: false,
        ground: Rgba::grey(255),
        ink: Rgba::grey(23),
        muted: Rgba::grey(140),
        faint: Rgba::grey(212),
        hairline: Rgba::grey(232),
        wash: Rgba::grey(239),
        hover: Rgba::grey(246),
        frame: Rgba::grey(244),
        resting: Rgba::grey(204),
        safe: Rgba::new(20, 128, 61, 255),
        unsafe_: Rgba::new(181, 84, 10, 255),
        danger: Rgba::hex(0xff3b30),
        accent: Rgba::hex(0x007aff),
        greys: greys([630, 350, 347, 1000, 630, 294, 40, 4500, 1700, 900], false),
    };

    pub const DARK: Self = Self {
        dark: true,
        ground: Rgba::grey(28),
        ink: Rgba::grey(237),
        muted: Rgba::grey(148),
        faint: Rgba::grey(82),
        hairline: Rgba::grey(51),
        wash: Rgba::grey(45),
        hover: Rgba::grey(38),
        frame: Rgba::grey(19),
        resting: Rgba::grey(77),
        safe: Rgba::new(74, 222, 128, 255),
        unsafe_: Rgba::new(250, 191, 36, 255),
        danger: Rgba::hex(0xff453a),
        accent: Rgba::hex(0x0a84ff),
        greys: greys([730, 450, 402, 1120, 1120, 342, 50, 5281, 2360, 1000], true),
    };

    pub const fn new(dark: bool) -> Self {
        if dark { Self::DARK } else { Self::LIGHT }
    }

    pub const fn on(self, ground: Ground) -> Self {
        let greys = match (ground, self.dark) {
            (Ground::White, _) => return self,
            (Ground::Frame, false) => greys([628, 419, 314, 995, 628, 324, 108, 4241, 1309, 900], false),
            (Ground::Frame, true) => greys([865, 595, 432, 1243, 1243, 452, 169, 5459, 2649, 1000], true),
            (Ground::Bold, false) => greys([1000, 600, 700, 1600, 1200, 500, 300, 6600, 4200, 1400], false),
            (Ground::Bold, true) => greys([2800, 1600, 2000, 4200, 3200, 1400, 800, 8200, 6200, 2400], true),
        };
        Self { greys, ..self }
    }

    /// Ink at a share of its opacity, in thousandths.
    pub const fn ink_at(&self, thousandths: u32) -> Rgba {
        self.ink.at(thousandths)
    }
}

pub const fn shadow(thousandths: u32, radius: i32, down: i32) -> Shadow {
    Shadow { colour: Rgba::BLACK.at(thousandths), radius, down }
}

/// The colours a space or a group can have; the first is none.
pub const SPACE_COLOURS: [(&str, Rgba); 6] = [
    ("None", Rgba::new(115, 120, 133, 255)),
    ("Blue", Rgba::new(66, 133, 245, 255)),
    ("Green", Rgba::new(51, 168, 115, 255)),
    ("Orange", Rgba::new(245, 158, 51, 255)),
    ("Red", Rgba::new(230, 84, 102, 255)),
    ("Violet", Rgba::new(158, 102, 230, 255)),
];

pub fn space_colour(index: u8) -> Option<Rgba> {
    if index == 0 { None } else { SPACE_COLOURS.get(usize::from(index)).map(|(_, colour)| *colour) }
}

/// Sizes in points.
pub mod metrics {
    pub const STRIP: i32 = 52;
    pub const STRIP_COMPACT: i32 = 36;
    pub const CARD_GAP: i32 = 8;
    pub const CARD_RADIUS: i32 = 10;
    pub const LIGHTS: i32 = 100;
    pub const SIDE_LIGHTS: i32 = 80;
    pub const TAB_WIDTH: i32 = 186;
    pub const TAB_MIN_WIDTH: i32 = 36;
    pub const TAB_LEAD: i32 = 11;
    pub const TAB_TRAIL: i32 = 7;
    pub const TAB_MARK: i32 = 15;
    pub const TAB_SPACING: i32 = 6;
    pub const TAB_CLOSE_SLOT: i32 = 15;
    pub const TAB_SIGN: i32 = 17;
    pub const TAB_GLYPH: i32 = 12;
    pub const TAB_GAP: i32 = 2;
    pub const PIN_WIDTH: i32 = 30;
    pub const PLUS_WIDTH: i32 = 30;
    pub const FIELD_WIDTH: i32 = 560;
    pub const SIDE: i32 = 232;
    pub const SIDE_MIN: i32 = 120;
    pub const SIDE_MAX: i32 = 440;
    pub const ICON_COLUMN: i32 = 52;
    pub const ICON_TILE: i32 = 32;
    pub const PIN_SQUARE: i32 = 34;
    pub const PIN_GAP: i32 = 4;
    pub const SETTINGS_COLUMN: i32 = 600;
}

/// The springs and times things move with; [`crate::motion`] runs them.
pub mod motion {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Spring {
        pub response_ms: u16,
        /// Thousandths of critical damping.
        pub damping: u16,
    }

    pub const GLIDE: Spring = Spring { response_ms: 340, damping: 820 };
    pub const SETTLE: Spring = Spring { response_ms: 300, damping: 860 };
    pub const QUICK_MS: u16 = 140;
    pub const FOLD_OUT: Spring = Spring { response_ms: 140, damping: 860 };
    pub const FOLD_IN: Spring = Spring { response_ms: 130, damping: 1000 };
    /// In place of the others when the machine is short of power.
    pub const LIGHT: Spring = Spring { response_ms: 160, damping: 1000 };
    /// How far a button shrinks under a press, in thousandths.
    pub const PRESS: u16 = 970;
}
