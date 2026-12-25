//! A small tree of rows, columns and stacks, in place of SwiftUI's.
//!
//! Lengths are points; [`crate::layout`] turns them into pixels. A view is a box: margin,
//! then the edge with its fill and border, then padding, then the content.
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::action::{Action, Drag};
use crate::canvas::{Font, ImageId, Shadow, Weight};
use crate::geom::{Corners, Edges, Point, Rgba};
use crate::motion::{Enter, Key};

/// Titles and addresses come from pages; nothing on screen needs more than this.
pub const MOST_TEXT: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Centre,
    End,
}

/// Where something lies in the box it is over: across, then down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place(pub Align, pub Align);

impl Place {
    pub const TOP_LEFT: Self = Self(Align::Start, Align::Start);
    pub const TOP: Self = Self(Align::Centre, Align::Start);
    pub const TOP_RIGHT: Self = Self(Align::End, Align::Start);
    pub const LEFT: Self = Self(Align::Start, Align::Centre);
    pub const CENTRE: Self = Self(Align::Centre, Align::Centre);
    pub const RIGHT: Self = Self(Align::End, Align::Centre);
    pub const BOTTOM_LEFT: Self = Self(Align::Start, Align::End);
    pub const BOTTOM: Self = Self(Align::Centre, Align::End);
    pub const BOTTOM_RIGHT: Self = Self(Align::End, Align::End);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    Solid(Rgba),
    /// Towards `angle` degrees, 0 upwards and clockwise from there.
    Gradient {
        from: Rgba,
        to: Rgba,
        angle: u16,
    },
    /// The host's glass, or this tint where there is none.
    Glass(Rgba),
}

impl From<Rgba> for Fill {
    fn from(colour: Rgba) -> Self {
        Self::Solid(colour)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub font: Font,
    pub colour: Rgba,
}

/// A scrolling place, by which its position is remembered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScrollId(pub &'static str);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Text {
        spans: Vec<Span>,
        lines: u16,
        align: Align,
    },
    Icon {
        name: &'static str,
        size: i32,
        weight: Weight,
        colour: Rgba,
    },
    Image {
        image: ImageId,
        letter: String,
        size: i32,
        colour: Rgba,
    },
    /// A ring open by a quarter while something loads, or closed as far as it got.
    Ring {
        size: i32,
        done: Option<u8>,
        colour: Rgba,
    },
    Row {
        children: Vec<View>,
        gap: i32,
        align: Align,
    },
    Column {
        children: Vec<View>,
        gap: i32,
        align: Align,
    },
    Stack {
        children: Vec<View>,
        place: Place,
    },
    Grid {
        children: Vec<View>,
        columns: Columns,
        gap: i32,
    },
    /// A row that goes on to the next line.
    Flow {
        children: Vec<View>,
        gap: i32,
        align: Align,
    },
    Scroll {
        child: Box<View>,
        id: ScrollId,
        across: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    Count(u16),
    /// As many as fit, at least this wide.
    AtLeast(i32),
}

/// When a view is there, by whether the pointer is over the nearest [`View::hovers`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum When {
    #[default]
    Always,
    Hovered,
    NotHovered,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
    ResizeAcross,
    ResizeDown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub pad: Edges,
    pub margin: Edges,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub min_width: i32,
    pub max_width: Option<i32>,
    pub min_height: i32,
    pub max_height: Option<i32>,
    pub wide: bool,
    pub tall: bool,
    pub grow: bool,
    /// What it is known by when it moves, and how it comes and goes.
    pub key: Option<Key>,
    pub enter: Enter,
    /// How long it holds back before it comes, in milliseconds.
    pub wait: u16,
    /// Its own ground is one thing that glides between all that are given this key.
    pub glide: Option<Key>,
    /// Shrinks a little under a press.
    pub gives: bool,
    /// Words too long for it run to and fro under the pointer.
    pub sways: bool,
    /// How much of the room left over a view that grows takes beside the others; zero is one.
    pub weight: i32,
    pub fill: Option<Fill>,
    pub hover_fill: Option<Rgba>,
    pub hover_ink: Option<(Rgba, Rgba)>,
    pub border: Option<(Rgba, i32)>,
    pub corners: Corners,
    pub shadow: Option<Shadow>,
    /// How much of it is taken away, so that zero is a view as it comes.
    pub fade: u8,
    pub offset: Point,
    pub when: When,
    pub hovers: bool,
    pub solid: bool,
    pub clip: bool,
    /// Moves along rather than hang over the edge of the window.
    pub slides: bool,
    pub action: Option<Action>,
    pub double: Option<Action>,
    pub middle: Option<Action>,
    pub menu: Option<Action>,
    pub drag: Option<Drag>,
    pub cursor: Cursor,
    pub tip: String,
    pub overlays: Vec<(Place, View)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub kind: Kind,
    pub style: Box<Style>,
}

fn cut(text: &str) -> String {
    text.chars().take(MOST_TEXT).collect()
}

impl View {
    pub fn new(kind: Kind) -> Self {
        Self { kind, style: Box::default() }
    }

    fn with(mut self, change: impl FnOnce(&mut Style)) -> Self {
        change(&mut self.style);
        self
    }

    pub fn pad(self, by: i32) -> Self {
        self.with(|s| s.pad = Edges::all(by))
    }
    pub fn pad_x(self, by: i32) -> Self {
        self.with(|s| (s.pad.left, s.pad.right) = (by, by))
    }
    pub fn pad_y(self, by: i32) -> Self {
        self.with(|s| (s.pad.top, s.pad.bottom) = (by, by))
    }
    pub fn pad_top(self, by: i32) -> Self {
        self.with(|s| s.pad.top = by)
    }
    pub fn pad_bottom(self, by: i32) -> Self {
        self.with(|s| s.pad.bottom = by)
    }
    pub fn pad_left(self, by: i32) -> Self {
        self.with(|s| s.pad.left = by)
    }
    pub fn pad_right(self, by: i32) -> Self {
        self.with(|s| s.pad.right = by)
    }
    pub fn margin(self, top: i32, right: i32, bottom: i32, left: i32) -> Self {
        self.with(|s| s.margin = Edges { top, right, bottom, left })
    }
    pub fn width(self, by: i32) -> Self {
        self.with(|s| (s.width, s.wide) = (Some(by), false))
    }
    pub fn height(self, by: i32) -> Self {
        self.with(|s| (s.height, s.tall) = (Some(by), false))
    }
    pub fn size(self, width: i32, height: i32) -> Self {
        self.width(width).height(height)
    }
    pub fn min_width(self, by: i32) -> Self {
        self.with(|s| s.min_width = by)
    }
    pub fn max_width(self, by: i32) -> Self {
        self.with(|s| s.max_width = Some(by))
    }
    pub fn min_height(self, by: i32) -> Self {
        self.with(|s| s.min_height = by)
    }
    pub fn max_height(self, by: i32) -> Self {
        self.with(|s| s.max_height = Some(by))
    }
    pub fn slides(self) -> Self {
        self.with(|s| s.slides = true)
    }
    /// As wide as there is room for.
    pub fn wide(self) -> Self {
        self.with(|s| s.wide = true)
    }
    /// As high as what it lies in.
    pub fn tall(self) -> Self {
        self.with(|s| s.tall = true)
    }
    /// Grows, by this much against the others that do.
    pub fn share(self, weight: i32) -> Self {
        self.with(|s| (s.grow, s.weight) = (true, weight.clamp(1, 1000)))
    }

    /// Takes a share of what the others in its row or column leave.
    pub fn grow(self) -> Self {
        self.with(|s| s.grow = true)
    }
    pub fn fill(self, with: impl Into<Fill>) -> Self {
        let with = with.into();
        self.with(|s| s.fill = Some(with))
    }
    pub fn fill_if(self, on: bool, with: Rgba) -> Self {
        if on { self.fill(with) } else { self }
    }
    pub fn hover_fill(self, with: Rgba) -> Self {
        self.with(|s| s.hover_fill = Some(with))
    }
    /// Text and symbols of the first colour take the second under the pointer.
    pub fn hover_ink(self, from: Rgba, to: Rgba) -> Self {
        self.with(|s| s.hover_ink = Some((from, to)))
    }
    pub fn border(self, colour: Rgba) -> Self {
        self.with(|s| s.border = Some((colour, 1)))
    }
    pub fn border_of(self, colour: Rgba, width: i32) -> Self {
        self.with(|s| s.border = Some((colour, width)))
    }
    pub fn round(self, by: i32) -> Self {
        self.with(|s| s.corners = Corners::all(by))
    }
    pub fn corners(self, by: Corners) -> Self {
        self.with(|s| s.corners = by)
    }
    pub fn capsule(self) -> Self {
        self.corners(Corners::CAPSULE)
    }
    pub fn shadow(self, shadow: Shadow) -> Self {
        self.with(|s| s.shadow = Some(shadow))
    }
    /// In thousandths, as SwiftUI's opacity is in parts of one.
    pub fn opacity(self, thousandths: u32) -> Self {
        self.with(|s| s.fade = 255 - (thousandths.min(1000) * 255 / 1000) as u8)
    }
    pub fn dim_unless(self, on: bool, thousandths: u32) -> Self {
        if on { self } else { self.opacity(thousandths) }
    }
    pub fn offset(self, x: i32, y: i32) -> Self {
        self.with(|s| s.offset = Point::new(x, y))
    }
    /// The pointer over it shows what is marked [`View::on_hover`] inside.
    pub fn hovers(self) -> Self {
        self.with(|s| s.hovers = true)
    }
    pub fn on_hover(self) -> Self {
        self.with(|s| s.when = When::Hovered)
    }
    pub fn off_hover(self) -> Self {
        self.with(|s| s.when = When::NotHovered)
    }
    /// Takes the clicks that land on it, so nothing under it gets them.
    pub fn solid(self) -> Self {
        self.with(|s| s.solid = true)
    }
    pub fn clipped(self) -> Self {
        self.with(|s| s.clip = true)
    }
    pub fn does(self, action: Action) -> Self {
        self.with(|s| {
            s.action = Some(action);
            s.cursor = Cursor::Hand;
        })
    }
    pub fn does_maybe(self, action: Option<Action>) -> Self {
        match action {
            Some(action) => self.does(action),
            None => self,
        }
    }
    pub fn double(self, action: Action) -> Self {
        self.with(|s| s.double = Some(action))
    }
    pub fn middle(self, action: Action) -> Self {
        self.with(|s| s.middle = Some(action))
    }
    pub fn menu(self, action: Action) -> Self {
        self.with(|s| s.menu = Some(action))
    }
    pub fn drags(self, what: Drag, cursor: Cursor) -> Self {
        self.with(|s| {
            s.drag = Some(what);
            s.cursor = cursor;
        })
    }
    pub fn cursor(self, cursor: Cursor) -> Self {
        self.with(|s| s.cursor = cursor)
    }
    /// What it does, for a tooltip and for a screen reader.
    pub fn tip(self, tip: &str) -> Self {
        self.with(|s| s.tip = cut(tip))
    }
    pub fn over(self, place: Place, view: View) -> Self {
        self.with(|s| s.overlays.push((place, view)))
    }
    pub fn over_maybe(self, place: Place, view: Option<View>) -> Self {
        match view {
            Some(view) => self.over(place, view),
            None => self,
        }
    }
    /// Glides to its new place when that changes.
    pub fn key(self, key: Key) -> Self {
        self.with(|s| s.key = Some(key))
    }
    /// Known by this, and coming and leaving like so.
    pub fn comes(self, key: Key, enter: Enter) -> Self {
        self.with(|s| (s.key, s.enter) = (Some(key), enter))
    }
    pub fn after(self, ms: u16) -> Self {
        self.with(|s| s.wait = ms)
    }
    pub fn glides(self, key: Key) -> Self {
        self.with(|s| s.glide = Some(key))
    }
    pub fn gives(self) -> Self {
        self.with(|s| s.gives = true)
    }
    pub fn sways(self) -> Self {
        self.with(|s| s.sways = true)
    }
    /// Puts it in a box of its own, for a second fill, border or padding.
    pub fn boxed(self) -> Self {
        let (grow, weight) = (self.style.grow, self.style.weight);
        let wide = self.style.wide;
        let boxed = stack(Place::CENTRE, [self]);
        boxed.with(|s| (s.grow, s.weight, s.wide) = (grow, weight, wide))
    }

    pub fn lines(mut self, most: u16) -> Self {
        if let Kind::Text { lines, .. } = &mut self.kind {
            *lines = most;
        }
        self
    }
    pub fn centred(mut self) -> Self {
        if let Kind::Text { align, .. } = &mut self.kind {
            *align = Align::Centre;
        }
        self
    }
    fn fonts(mut self, change: impl Fn(Font) -> Font) -> Self {
        if let Kind::Text { spans, .. } = &mut self.kind {
            for span in spans {
                span.font = change(span.font);
            }
        }
        self
    }
    pub fn medium(self) -> Self {
        self.fonts(|f| f.weight(Weight::Medium))
    }
    pub fn semibold(self) -> Self {
        self.fonts(|f| f.weight(Weight::Semibold))
    }
    pub fn bold(self) -> Self {
        self.fonts(|f| f.weight(Weight::Bold))
    }
    pub fn mono(self) -> Self {
        self.fonts(Font::mono)
    }
    pub fn weighing(self, weight: Weight) -> Self {
        self.fonts(|f| f.weight(weight))
    }
}

pub fn empty() -> View {
    View::new(Kind::Empty)
}

pub fn spacer() -> View {
    empty().grow()
}

/// One line of text at a size in tenths of a point, cut short with an ellipsis.
pub fn text(what: &str, tenths: i32, colour: Rgba) -> View {
    let spans = alloc::vec![Span { text: cut(what), font: Font::new(tenths), colour }];
    View::new(Kind::Text { spans, lines: 1, align: Align::Start })
}

/// Text over as many lines as it needs.
pub fn words(what: &str, tenths: i32, colour: Rgba) -> View {
    text(what, tenths, colour).lines(u16::MAX)
}

/// Several styles in one paragraph.
pub fn spans<const N: usize>(all: [(&str, Font, Rgba); N]) -> View {
    let spans = all.into_iter().map(|(text, font, colour)| Span { text: cut(text), font, colour }).collect();
    View::new(Kind::Text { spans, lines: u16::MAX, align: Align::Start })
}

/// A symbol by its SF Symbols name, at a font size in tenths.
pub fn icon(name: &'static str, tenths: i32, weight: Weight, colour: Rgba) -> View {
    View::new(Kind::Icon { name, size: tenths, weight, colour })
}

pub fn row(gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Row { children: children.into_iter().collect(), gap, align: Align::Centre })
}

pub fn row_at(align: Align, gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Row { children: children.into_iter().collect(), gap, align })
}

pub fn column(gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Column { children: children.into_iter().collect(), gap, align: Align::Start })
}

pub fn column_at(align: Align, gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Column { children: children.into_iter().collect(), gap, align })
}

pub fn stack(place: Place, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Stack { children: children.into_iter().collect(), place })
}

pub fn grid(columns: Columns, gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Grid { children: children.into_iter().collect(), columns, gap })
}

pub fn flow(align: Align, gap: i32, children: impl IntoIterator<Item = View>) -> View {
    View::new(Kind::Flow { children: children.into_iter().collect(), gap, align })
}

pub fn scroll(id: &'static str, child: View) -> View {
    View::new(Kind::Scroll { child: Box::new(child), id: ScrollId(id), across: false })
}

pub fn scroll_across(id: &'static str, child: View) -> View {
    View::new(Kind::Scroll { child: Box::new(child), id: ScrollId(id), across: true })
}

/// A box of plain colour.
pub fn block(width: i32, height: i32, colour: Rgba) -> View {
    empty().size(width, height).fill(colour)
}
