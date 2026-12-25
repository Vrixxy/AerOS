//! Turns a tree of views into a [`Frame`]: what to draw, and where a pointer can land.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::action::{Action, Drag};
use crate::canvas::{Canvas, Font, ImageId, Measure, Shadow, Weight};
use crate::geom::{Corners, Point, Rect, Rgba, Scale, Size};
use crate::icon;
use crate::motion::{Enter, Key, Stage};
use crate::view::{Align, Columns, Cursor, Fill, Kind, Place, ScrollId, Span, Style, View, When};

/// More room than any screen has: the size of what scrolls.
const ENDLESS: i32 = i32::MAX / 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Draw {
    Fill(Corners, Fill),
    Stroke(Corners, i32, Rgba),
    Shadow(Corners, Shadow),
    Text(String, Font, Rgba),
    Icon(&'static str, Weight, Rgba),
    Image(Corners, ImageId, String, Font, Rgba),
    Ring(Option<u8>, Rgba),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Op {
    pub draw: Draw,
    pub rect: Rect,
    pub clip: Rect,
    pub alpha: u8,
    pub when: Seen,
    pub group: Option<usize>,
    /// The group its clip moves with.
    pub clip_group: Option<usize>,
    pub zone: Option<usize>,
}

/// Things that move together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub key: Option<Key>,
    pub parent: Option<usize>,
    pub zone: Option<usize>,
    pub rect: Rect,
    pub enter: Enter,
    pub wait: u16,
    /// What scrolls, which goes where it is put at once.
    pub rigid: bool,
    /// How far it runs to and fro, in pixels.
    pub sway: i32,
}

/// Whether something is there, given the zones the pointer is over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    pub over: Option<usize>,
    pub away: Option<usize>,
}

/// A place the pointer can be over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub rect: Rect,
    pub clip: Rect,
    pub parent: Option<usize>,
    pub action: Option<Action>,
    pub double: Option<Action>,
    pub middle: Option<Action>,
    pub menu: Option<Action>,
    pub drag: Option<Drag>,
    pub cursor: Cursor,
    pub tip: String,
    pub(crate) corners: Corners,
    pub(crate) gives: bool,
    seen: Seen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroller {
    pub id: ScrollId,
    pub rect: Rect,
    pub across: bool,
    /// How far it can go, in pixels.
    pub most: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub(crate) ops: Vec<Op>,
    pub(crate) groups: Vec<Group>,
    pub zones: Vec<Zone>,
    pub scrollers: Vec<Scroller>,
}

pub type Scrolls = BTreeMap<ScrollId, i32>;

#[derive(Clone, Copy)]
struct Context {
    clip: Rect,
    alpha: u8,
    parent: Option<usize>,
    group: Option<usize>,
    ink: Option<(usize, Rgba, Rgba)>,
    seen: Seen,
    moves: Option<usize>,
    clip_moves: Option<usize>,
    /// The round corners of the last thing that clips, which what fills it must keep to.
    rounded: (Rect, Corners),
    /// Where the ground of the nearest filled view ends: what glides goes there, under the rest.
    bed: usize,
}

struct Layout<'a> {
    measure: &'a dyn Measure,
    scale: Scale,
    scrolls: &'a Scrolls,
    frame: Frame,
}

struct Piece {
    text: String,
    font: Font,
    colour: Rgba,
    x: i32,
    width: i32,
}

#[derive(Default)]
struct Line {
    pieces: Vec<Piece>,
    width: i32,
    height: i32,
}

pub fn lay_out(view: &View, bounds: Rect, scale: Scale, measure: &dyn Measure, scrolls: &Scrolls) -> Frame {
    let mut layout = Layout { measure, scale, scrolls, frame: Frame::default() };
    let context = Context {
        clip: bounds,
        alpha: 255,
        parent: None,
        group: None,
        ink: None,
        seen: Seen::default(),
        moves: None,
        clip_moves: None,
        rounded: Default::default(),
        bed: 0,
    };
    layout.place(view, bounds, context);
    layout.frame
}

/// The size a view would like in this room, in pixels.
pub fn natural_size(view: &View, room: Size, scale: Scale, measure: &dyn Measure) -> Size {
    let scrolls = Scrolls::new();
    Layout { measure, scale, scrolls: &scrolls, frame: Frame::default() }.size(view, room.width, room.height)
}

impl Layout<'_> {
    fn px(&self, points: i32) -> i32 {
        self.scale.px(points)
    }

    fn font(&self, font: Font) -> Font {
        Font { tenths: self.scale.px(font.tenths), ..font }
    }

    /// Symbols are drawn in a square a little larger than their font size.
    fn icon_side(&self, tenths: i32) -> i32 {
        (self.scale.px(tenths).saturating_mul(12) + 50) / 100
    }

    fn size(&self, view: &View, room_x: i32, room_y: i32) -> Size {
        let style = &*view.style;
        let margin = self.scale.edges(style.margin);
        let pad = self.scale.edges(style.pad);
        let room_x = room_x.saturating_sub(margin.across()).max(0);
        let room_y = if style.slides { room_y } else { room_y.saturating_sub(margin.down()) }.max(0);
        let most_x = style.max_width.map_or(room_x, |w| self.px(w).min(room_x));
        let most_y = style.max_height.map_or(room_y, |h| self.px(h).min(room_y));
        let fixed_x = match style.width {
            Some(width) => Some(self.px(width).min(room_x)),
            None if style.wide && most_x < ENDLESS / 2 => Some(most_x),
            None => None,
        };
        let fixed_y = style.height.map(|height| self.px(height).min(room_y));
        let (width, height) = match (fixed_x, fixed_y) {
            (Some(width), Some(height)) => (width, height),
            _ => {
                let inner_x = fixed_x.unwrap_or(most_x).saturating_sub(pad.across()).max(0);
                let inner_y = fixed_y.unwrap_or(most_y).saturating_sub(pad.down()).max(0);
                let content = self.content(&view.kind, inner_x, inner_y);
                let width = content.width.saturating_add(pad.across()).max(self.px(style.min_width)).min(most_x);
                let height = content.height.saturating_add(pad.down()).max(self.px(style.min_height)).min(most_y);
                (fixed_x.unwrap_or(width), fixed_y.unwrap_or(height))
            }
        };
        Size::new(width.saturating_add(margin.across()), height.saturating_add(margin.down()))
    }

    fn content(&self, kind: &Kind, room_x: i32, room_y: i32) -> Size {
        match kind {
            Kind::Empty => Size::default(),
            Kind::Text { spans, lines, .. } => {
                let lines = self.break_lines(spans, room_x, *lines);
                Size::new(
                    lines.iter().map(|line| line.width).max().unwrap_or(0),
                    lines.iter().map(|line| line.height).sum(),
                )
            }
            Kind::Icon { size, .. } => {
                let side = self.icon_side(*size);
                Size::new(side, side)
            }
            Kind::Image { size, .. } | Kind::Ring { size, .. } => {
                let side = self.px(*size);
                Size::new(side, side)
            }
            Kind::Row { children, gap, .. } => {
                let sizes = self.row_sizes(children, *gap, room_x, room_y);
                Size::new(
                    total(sizes.iter().map(|s| s.width), self.px(*gap)),
                    sizes.iter().map(|s| s.height).max().unwrap_or(0),
                )
            }
            Kind::Column { children, gap, .. } => {
                let sizes = self.column_sizes(children, *gap, room_x, room_y);
                Size::new(
                    sizes.iter().map(|s| s.width).max().unwrap_or(0),
                    total(sizes.iter().map(|s| s.height), self.px(*gap)),
                )
            }
            Kind::Stack { children, .. } => {
                children.iter().map(|child| self.size(child, room_x, room_y)).fold(Size::default(), |most, size| {
                    Size::new(most.width.max(size.width), most.height.max(size.height))
                })
            }
            Kind::Grid { children, columns, gap } => {
                let (count, cell) = self.columns(*columns, *gap, room_x);
                let heights = children
                    .chunks(count)
                    .map(|line| line.iter().map(|c| self.size(c, cell, ENDLESS).height).max().unwrap_or(0));
                Size::new(room_x, total(heights, self.px(*gap)))
            }
            Kind::Flow { children, gap, .. } => {
                let lines = self.flow_lines(children, *gap, room_x);
                Size::new(
                    lines.iter().map(|line| line.width).max().unwrap_or(0),
                    total(lines.iter().map(|line| line.height), self.px(*gap)),
                )
            }
            Kind::Scroll { child, across, .. } => {
                let inner = if *across { self.size(child, ENDLESS, room_y) } else { self.size(child, room_x, ENDLESS) };
                Size::new(inner.width.min(room_x), inner.height.min(room_y))
            }
        }
    }

    fn row_sizes(&self, children: &[View], gap: i32, room_x: i32, room_y: i32) -> Vec<Size> {
        let mut left = room_x.saturating_sub(gaps(children.len(), self.px(gap)));
        let stretches = room_x < ENDLESS / 2;
        let mut sizes = alloc::vec![Size::default(); children.len()];
        let scrolls = |child: &View| matches!(child.kind, Kind::Scroll { across: true, .. });
        // What can scroll has to do with the room the others leave.
        for last in [false, true] {
            for (child, size) in children.iter().zip(&mut sizes) {
                if scrolls(child) == last && !(child.style.grow && stretches) {
                    *size = self.size(child, left.max(0), room_y);
                    left = left.saturating_sub(size.width);
                }
            }
        }
        let mut growing: i32 =
            children.iter().filter(|child| child.style.grow).map(|child| child.style.weight.max(1)).sum();
        if stretches {
            for (child, size) in children.iter().zip(&mut sizes).filter(|(child, _)| child.style.grow) {
                let weight = child.style.weight.max(1);
                let share = (i64::from(left.max(0)) * i64::from(weight) / i64::from(growing.max(1))) as i32;
                size.height = self.size(child, share, room_y).height;
                size.width = share;
                left = left.saturating_sub(share);
                growing -= weight;
            }
        }
        sizes
    }

    fn column_sizes(&self, children: &[View], gap: i32, room_x: i32, room_y: i32) -> Vec<Size> {
        let mut left = room_y.saturating_sub(gaps(children.len(), self.px(gap)));
        let stretches = room_y < ENDLESS / 2;
        let mut sizes: Vec<Size> = children
            .iter()
            .map(|child| {
                if child.style.grow && stretches {
                    return Size::default();
                }
                let size = self.size(child, room_x, left.max(0));
                left = left.saturating_sub(size.height);
                size
            })
            .collect();
        let mut growing: i32 =
            children.iter().filter(|child| child.style.grow).map(|child| child.style.weight.max(1)).sum();
        if stretches {
            for (child, size) in children.iter().zip(&mut sizes).filter(|(child, _)| child.style.grow) {
                let weight = child.style.weight.max(1);
                let share = (i64::from(left.max(0)) * i64::from(weight) / i64::from(growing.max(1))) as i32;
                size.width = self.size(child, room_x, share).width;
                size.height = share;
                left = left.saturating_sub(share);
                growing -= weight;
            }
        }
        sizes
    }

    fn columns(&self, columns: Columns, gap: i32, room: i32) -> (usize, i32) {
        let gap = self.px(gap);
        let count = match columns {
            Columns::Count(count) => i32::from(count).max(1),
            Columns::AtLeast(width) => {
                ((room.saturating_add(gap)) / self.px(width).saturating_add(gap).max(1)).clamp(1, 64)
            }
        };
        (count as usize, (room.saturating_sub(gap.saturating_mul(count - 1)) / count).max(0))
    }

    fn flow_lines(&self, children: &[View], gap: i32, room: i32) -> Vec<FlowLine> {
        let gap = self.px(gap);
        let mut lines: Vec<FlowLine> = Vec::new();
        for (at, child) in children.iter().enumerate() {
            let size = self.size(child, room, ENDLESS);
            match lines.last_mut() {
                Some(line) if line.width.saturating_add(gap).saturating_add(size.width) <= room => {
                    line.width += gap + size.width;
                    line.height = line.height.max(size.height);
                    line.sizes.push(size);
                }
                _ => {
                    lines.push(FlowLine { first: at, width: size.width, height: size.height, sizes: alloc::vec![size] })
                }
            }
        }
        lines
    }

    fn break_lines(&self, spans: &[Span], room: i32, most: u16) -> Vec<Line> {
        let most = usize::from(most.max(1));
        let mut lines = alloc::vec![Line::default()];
        let mut over = false;
        'all: for span in spans {
            let font = self.font(span.font);
            let height = self.measure.line_height(font);
            for (at, part) in span.text.split('\n').enumerate() {
                if at > 0 && most > 1 {
                    if lines.len() >= most {
                        over = true;
                        break 'all;
                    }
                    lines.push(Line { height, ..Line::default() });
                }
                for word in part.split_inclusive(' ') {
                    let full = self.measure.text_width(word, font);
                    let bare = self.measure.text_width(word.trim_end_matches(' '), font);
                    let used = lines.last().map_or(0, |line| line.width);
                    if used.saturating_add(bare) > room {
                        if lines.len() >= most {
                            add(&mut lines, word, font, span.colour, full, height);
                            over = true;
                            break 'all;
                        }
                        if used > 0 {
                            lines.push(Line::default());
                        }
                        if bare > room {
                            self.break_word(&mut lines, word, font, span.colour, room, most);
                            continue;
                        }
                    }
                    add(&mut lines, word, font, span.colour, full, height);
                }
                if let Some(line) = lines.last_mut() {
                    line.height = line.height.max(height);
                }
            }
        }
        if (over || lines.last().is_some_and(|line| line.width > room))
            && let Some(line) = lines.last_mut()
        {
            self.shorten(line, room);
        }
        lines
    }

    fn break_word(&self, lines: &mut Vec<Line>, word: &str, font: Font, colour: Rgba, room: i32, most: usize) {
        let height = self.measure.line_height(font);
        let mut held = [0u8; 4];
        for letter in word.chars() {
            let letter = letter.encode_utf8(&mut held);
            let width = self.measure.text_width(letter, font);
            let used = lines.last().map_or(0, |line| line.width);
            if used > 0 && used.saturating_add(width) > room && lines.len() < most {
                lines.push(Line::default());
            }
            add(lines, letter, font, colour, width, height);
        }
    }

    fn shorten(&self, line: &mut Line, room: i32) {
        while let Some(mut piece) = line.pieces.pop() {
            let dots = self.measure.text_width("…", piece.font);
            let left = room.saturating_sub(piece.x).saturating_sub(dots);
            if left < 0 {
                line.width = piece.x;
                continue;
            }
            let ends: Vec<usize> = piece.text.char_indices().map(|(at, _)| at).collect();
            let fits = ends.partition_point(|end| {
                self.measure.text_width(piece.text.get(..*end).unwrap_or(""), piece.font) <= left
            });
            let end = fits.checked_sub(1).and_then(|at| ends.get(at)).copied().unwrap_or(0);
            piece.text.truncate(end);
            let kept = piece.text.trim_end().len();
            piece.text.truncate(kept);
            piece.text.push('…');
            piece.width = self.measure.text_width(&piece.text, piece.font);
            line.width = piece.x.saturating_add(piece.width);
            line.pieces.push(piece);
            return;
        }
    }

    fn push(&mut self, mut draw: Draw, rect: Rect, mut context: Context) {
        if let (Some((zone, from, to)), Draw::Text(_, _, colour) | Draw::Icon(_, _, colour)) = (context.ink, &mut draw)
            && *colour == from
            && context.seen == Seen::default()
        {
            context.ink = None;
            let rest = Context { seen: Seen { away: Some(zone), over: None }, ..context };
            context.seen.over = Some(zone);
            let resting = draw.clone();
            if let Draw::Text(_, _, colour) | Draw::Icon(_, _, colour) = &mut draw {
                *colour = to;
            }
            self.push(resting, rect, rest);
        }
        if let Draw::Fill(corners, _) | Draw::Image(corners, ..) = &mut draw {
            *corners = keep_to(*corners, rect, context.rounded);
        }
        let clipped = rect.intersect(context.clip);
        let shows = !clipped.is_empty() || matches!(draw, Draw::Shadow(..));
        if shows && context.alpha > 0 {
            self.frame.ops.push(Op {
                draw,
                rect,
                clip: context.clip,
                alpha: context.alpha,
                when: context.seen,
                group: context.moves,
                clip_group: context.clip_moves,
                zone: context.parent,
            });
        }
    }

    fn place(&mut self, view: &View, outer: Rect, mut context: Context) {
        let style = &*view.style;
        let scale = self.scale;
        let mut edge =
            outer.shrink(scale.edges(style.margin)).moved(Point::new(self.px(style.offset.x), self.px(style.offset.y)));
        if style.slides {
            let (gap, clip) = (self.px(6), context.clip);
            edge.y = edge.y.min(clip.bottom() - edge.height - gap).max(clip.y);
        }
        let corners = style.corners.map(|by| scale.px(by)).fitting(edge);
        context.alpha = Rgba::BLACK.faded(context.alpha).faded(255 - style.fade).alpha;
        match style.when {
            When::Always => {}
            When::Hovered => context.seen.over = context.group,
            When::NotHovered => context.seen.away = context.group,
        }
        if style.key.is_some() {
            context.moves = Some(self.group(style.key, edge, style.enter, style.wait, context));
        }
        let before = self.frame.ops.len();
        let inside = context.moves;
        if style.glide.is_some() {
            context.moves = Some(self.group(style.glide, edge, Enter::Fade, 0, context));
        }
        if let Some(shadow) = style.shadow {
            let shadow = Shadow { radius: self.px(shadow.radius), down: self.px(shadow.down), ..shadow };
            self.push(Draw::Shadow(corners, shadow), edge, context);
        }
        if let Some(fill) = style.fill {
            self.push(Draw::Fill(corners, fill), edge, context);
        }
        if style.glide.is_some() {
            context.moves = inside;
            let ground = self.frame.ops.len() - before;
            if let Some(over) = self.frame.ops.get_mut(context.bed..) {
                over.rotate_right(ground.min(over.len()));
            }
        } else if style.fill.is_some() {
            context.bed = self.frame.ops.len();
        }
        if let Some(zone) = zone(style, edge, corners, context) {
            let at = self.frame.zones.len();
            self.frame.zones.push(zone);
            context.parent = Some(at);
            if style.hovers || style.hover_fill.is_some() || style.hover_ink.is_some() {
                context.group = Some(at);
            }
        }
        if let (Some(at), Some((from, to))) = (context.group, style.hover_ink) {
            context.ink = Some((at, from, to));
        }
        if let Some(fill) = style.hover_fill {
            let seen = Seen { over: context.group, ..context.seen };
            self.push(Draw::Fill(corners, fill.into()), edge, Context { seen, ..context });
        }
        if style.clip {
            context.clip = context.clip.intersect(edge);
            context.clip_moves = context.moves;
            if corners != Corners::default() {
                context.rounded = (edge, corners);
            }
        }
        self.place_content(&view.kind, edge.shrink(scale.edges(style.pad)), corners, context);
        if let Some((colour, width)) = style.border {
            self.push(Draw::Stroke(corners, scale.px(width), colour), edge, context);
        }
        context.bed = self.frame.ops.len();
        for (place, over) in &style.overlays {
            let size = self.size(over, edge.width.max(self.px(over.style.width.unwrap_or(0))), edge.height);
            let size = grown(over, size, edge);
            self.place(over, within(edge, size, *place), context);
        }
    }

    fn group(&mut self, key: Option<Key>, rect: Rect, enter: Enter, wait: u16, context: Context) -> usize {
        let (parent, zone) = (context.moves, context.group);
        self.frame.groups.push(Group { key, parent, zone, rect, enter, wait, rigid: false, sway: 0 });
        self.frame.groups.len() - 1
    }

    fn place_content(&mut self, kind: &Kind, room: Rect, corners: Corners, context: Context) {
        match kind {
            Kind::Empty => {}
            Kind::Text { spans, lines, align } => {
                let lines = self.break_lines(spans, room.width, *lines);
                let high: i32 = lines.iter().map(|line| line.height).sum();
                let mut y = room.y + ((room.height - high) / 2).max(0);
                for line in lines {
                    let x = room.x + along(*align, room.width, line.width);
                    for piece in line.pieces {
                        let rect = Rect::new(x + piece.x, y, piece.width, line.height);
                        self.push(Draw::Text(piece.text, piece.font, piece.colour), rect, context);
                    }
                    y = y.saturating_add(line.height);
                }
            }
            Kind::Icon { name, size, weight, colour } => {
                let side = self.icon_side(*size);
                let rect = within(room, Size::new(side, side), Place::CENTRE);
                self.push(Draw::Icon(name, *weight, *colour), rect, context);
            }
            Kind::Image { image, letter, size, colour } => {
                let side = self.px(*size);
                let rect = within(room, Size::new(side, side), Place::CENTRE);
                let font = Font::new(side * 56 / 10).weight(Weight::Medium);
                self.push(Draw::Image(corners, *image, letter.clone(), font, *colour), rect, context);
            }
            Kind::Ring { size, done, colour } => {
                let side = self.px(*size);
                let rect = within(room, Size::new(side, side), Place::CENTRE);
                self.push(Draw::Ring(*done, *colour), rect, context);
            }
            Kind::Row { children, gap, align } => {
                let sizes = self.row_sizes(children, *gap, room.width, room.height);
                let mut x = room.x;
                for (child, size) in children.iter().zip(sizes) {
                    let height = if child.style.tall { room.height } else { size.height };
                    let y = room.y + along(*align, room.height, height);
                    self.place(child, Rect::new(x, y, size.width, height), context);
                    x = x.saturating_add(size.width).saturating_add(self.px(*gap));
                }
            }
            Kind::Column { children, gap, align } => {
                let sizes = self.column_sizes(children, *gap, room.width, room.height);
                let mut y = room.y;
                for (child, size) in children.iter().zip(sizes) {
                    let x = room.x + along(*align, room.width, size.width);
                    self.place(child, Rect::new(x, y, size.width, size.height), context);
                    y = y.saturating_add(size.height).saturating_add(self.px(*gap));
                }
            }
            Kind::Stack { children, place } => {
                for child in children {
                    let size = grown(child, self.size(child, room.width, room.height), room);
                    self.place(child, within(room, size, *place), context);
                }
            }
            Kind::Grid { children, columns, gap } => {
                let (count, cell) = self.columns(*columns, *gap, room.width);
                let gap = self.px(*gap);
                let mut y = room.y;
                for line in children.chunks(count) {
                    let sizes: Vec<Size> = line.iter().map(|child| self.size(child, cell, ENDLESS)).collect();
                    let height = sizes.iter().map(|size| size.height).max().unwrap_or(0);
                    let mut x = room.x;
                    for (child, size) in line.iter().zip(sizes) {
                        let inside = Rect::new(x + (cell - size.width) / 2, y, size.width, size.height);
                        self.place(child, inside, context);
                        x += cell + gap;
                    }
                    y = y.saturating_add(height).saturating_add(gap);
                }
            }
            Kind::Flow { children, gap, align } => {
                let lines = self.flow_lines(children, *gap, room.width);
                let gap = self.px(*gap);
                let mut y = room.y;
                for line in lines {
                    let mut x = room.x + along(*align, room.width, line.width);
                    for (child, size) in children.iter().skip(line.first).zip(line.sizes) {
                        self.place(child, Rect::new(x, y, size.width, size.height), context);
                        x += size.width + gap;
                    }
                    y += line.height + gap;
                }
            }
            Kind::Scroll { child, id, across } => self.place_scroll(child, *id, *across, room, context),
        }
    }

    fn place_scroll(&mut self, child: &View, id: ScrollId, across: bool, room: Rect, mut context: Context) {
        let inner = if across { self.size(child, ENDLESS, room.height) } else { self.size(child, room.width, ENDLESS) };
        let most = if across { inner.width - room.width } else { inner.height - room.height }.max(0);
        let at = self.scrolls.get(&id).copied().unwrap_or(0).clamp(0, most);
        let sways = child.style.sways;
        let at = if sways { 0 } else { at };
        if !sways {
            self.frame.scrollers.push(Scroller { id, rect: room.intersect(context.clip), across, most });
        }
        context.clip = context.clip.intersect(room);
        context.clip_moves = context.moves;
        let rect = if across {
            Rect::new(room.x - at, room.y, inner.width, inner.height.max(room.height))
        } else {
            Rect::new(room.x, room.y - at, inner.width.max(room.width), inner.height)
        };
        let outer = context.moves;
        let moves = self.group(Some(Key { kind: "scroll", name: id.0, id: 0 }), rect, Enter::At, 0, context);
        if let Some(group) = self.frame.groups.get_mut(moves) {
            (group.rigid, group.sway) = (true, if sways { most } else { 0 });
        }
        context.moves = Some(moves);
        let over = self.frame.zones.len();
        self.frame.zones.push(Zone {
            rect: room,
            clip: context.clip,
            parent: context.parent,
            action: None,
            double: None,
            middle: None,
            menu: None,
            drag: None,
            cursor: Cursor::Arrow,
            tip: String::new(),
            corners: Corners::default(),
            gives: false,
            seen: context.seen,
        });
        context.parent = Some(over);
        self.place(child, rect, context);
        context.moves = outer;
        if most > 0 && !across {
            context.seen = Seen { over: Some(over), ..context.seen };
            let track = room.height.max(1);
            let whole = i64::from(inner.height.max(1));
            let thumb = ((i64::from(track) * i64::from(track) / whole) as i32).clamp(self.px(24).min(track), track);
            let y = room.y + (i64::from(track - thumb) * i64::from(at) / i64::from(most)) as i32;
            let width = self.px(4);
            let bar = Rect::new(room.right() - width - self.px(2), y, width, thumb);
            let colour = Fill::Solid(Rgba::grey(128).at(450));
            self.push(Draw::Fill(Corners::all(width / 2), colour), bar, context);
        }
    }
}

/// Rounds the corners that lie in a round corner of what is around them.
fn keep_to(own: Corners, rect: Rect, (outer, round): (Rect, Corners)) -> Corners {
    let (left, right) = (rect.x == outer.x, rect.right() == outer.right());
    let (top, bottom) = (rect.y == outer.y, rect.bottom() == outer.bottom());
    let kept = |here: bool, own: i32, round: i32| if here { own.max(round) } else { own };
    Corners {
        top_left: kept(top && left, own.top_left, round.top_left),
        top_right: kept(top && right, own.top_right, round.top_right),
        bottom_right: kept(bottom && right, own.bottom_right, round.bottom_right),
        bottom_left: kept(bottom && left, own.bottom_left, round.bottom_left),
    }
}

struct FlowLine {
    first: usize,
    width: i32,
    height: i32,
    sizes: Vec<Size>,
}

fn add(lines: &mut [Line], text: &str, font: Font, colour: Rgba, width: i32, height: i32) {
    let Some(line) = lines.last_mut() else { return };
    line.height = line.height.max(height);
    match line.pieces.last_mut() {
        Some(piece) if piece.font == font && piece.colour == colour => {
            piece.text.push_str(text);
            piece.width = piece.width.saturating_add(width);
        }
        _ => line.pieces.push(Piece { text: String::from(text), font, colour, x: line.width, width }),
    }
    line.width = line.width.saturating_add(width);
}

fn gaps(count: usize, gap: i32) -> i32 {
    gap.saturating_mul(i32::try_from(count.saturating_sub(1)).unwrap_or(i32::MAX))
}

fn total(sizes: impl Iterator<Item = i32>, gap: i32) -> i32 {
    let mut count = 0;
    let sum = sizes.fold(0i32, |sum, size| {
        count += 1;
        sum.saturating_add(size)
    });
    sum.saturating_add(gaps(count, gap))
}

fn along(align: Align, room: i32, size: i32) -> i32 {
    match align {
        Align::Start => 0,
        Align::Centre => (room - size) / 2,
        Align::End => room - size,
    }
}

fn within(room: Rect, size: Size, place: Place) -> Rect {
    Rect::new(
        room.x + along(place.0, room.width, size.width),
        room.y + along(place.1, room.height, size.height),
        size.width,
        size.height,
    )
}

fn grown(view: &View, size: Size, room: Rect) -> Size {
    let wide = view.style.wide && view.style.max_width.is_none();
    Size::new(if wide { room.width } else { size.width }, if view.style.tall { room.height } else { size.height })
}

fn zone(style: &Style, rect: Rect, corners: Corners, context: Context) -> Option<Zone> {
    let wanted = style.solid
        || style.gives
        || style.hovers
        || style.hover_fill.is_some()
        || style.hover_ink.is_some()
        || style.action.is_some()
        || style.double.is_some()
        || style.middle.is_some()
        || style.menu.is_some()
        || style.drag.is_some()
        || !style.tip.is_empty();
    wanted.then(|| Zone {
        rect,
        clip: context.clip,
        parent: context.parent,
        action: style.action.clone(),
        double: style.double.clone(),
        middle: style.middle.clone(),
        menu: style.menu.clone(),
        drag: style.drag,
        cursor: style.cursor,
        tip: style.tip.clone(),
        corners,
        gives: style.gives,
        seen: context.seen,
    })
}

impl Frame {
    /// The topmost zone at a point.
    pub fn zone_at(&self, at: Point) -> Option<usize> {
        let over =
            |index: usize| self.zones.get(index).is_some_and(|zone| zone.rect.contains(at) && zone.clip.contains(at));
        self.zones.iter().enumerate().rev().find_map(|(index, zone)| {
            let seen = zone.seen.over.is_none_or(over) && !zone.seen.away.is_some_and(over);
            (over(index) && seen).then_some(index)
        })
    }

    /// From a zone outwards to the zones it lies in.
    pub fn chain(&self, from: Option<usize>) -> impl Iterator<Item = (usize, &Zone)> {
        let mut next = from;
        core::iter::from_fn(move || {
            let index = next?;
            let zone = self.zones.get(index)?;
            // Parents always come first, so this ends.
            next = zone.parent.filter(|parent| *parent < index);
            Some((index, zone))
        })
    }

    /// Paints it at rest. [`crate::ui::Ui`] paints it on the move.
    pub fn paint(&self, canvas: &mut dyn Canvas, pointer: Option<Point>, focus: Option<usize>, ring: Rgba) {
        let mut still = Stage::default();
        still.tick(0, self, pointer, false);
        still.paint(self, canvas, focus, ring);
    }

    /// Every word on it, in the order it is drawn, for tests and a screen reader.
    pub fn words(&self) -> impl Iterator<Item = &str> {
        self.ops.iter().filter_map(|op| match &op.draw {
            Draw::Text(text, ..) => Some(text.as_str()),
            _ => None,
        })
    }
}

impl Op {
    pub fn paint(&self, canvas: &mut dyn Canvas, turn: i32) {
        let rect = self.rect;
        let fade = |colour: Rgba| colour.faded(self.alpha);
        match &self.draw {
            Draw::Fill(corners, Fill::Solid(colour)) => canvas.fill(rect, *corners, fade(*colour)),
            Draw::Fill(corners, Fill::Glass(tint)) => {
                if !canvas.glass(rect, *corners, fade(*tint)) {
                    canvas.fill(rect, *corners, fade(*tint));
                }
            }
            Draw::Fill(corners, Fill::Gradient { from, to, angle }) => {
                gradient(canvas, rect, self.clip, *corners, [fade(*from), fade(*to)], *angle);
            }
            Draw::Stroke(corners, width, colour) => canvas.stroke(rect, *corners, *width, fade(*colour)),
            Draw::Shadow(corners, shadow) => {
                canvas.shadow(rect, *corners, Shadow { colour: fade(shadow.colour), ..*shadow });
            }
            Draw::Text(text, font, colour) => {
                canvas.text(Point::new(rect.x, rect.y), text, *font, fade(*colour));
            }
            Draw::Icon(name, weight, colour) => {
                let side = rect.width.clamp(0, icon::MOST_SIDE);
                let coverage = icon::raster(icon::shape(name), side, *weight);
                canvas.mask(Rect::new(rect.x, rect.y, side, side), &coverage, fade(*colour));
            }
            Draw::Ring(done, colour) => {
                let side = rect.width.clamp(0, icon::MOST_SIDE);
                let coverage = icon::ring(side, *done, turn);
                canvas.mask(Rect::new(rect.x, rect.y, side, side), &coverage, fade(*colour));
            }
            Draw::Image(corners, image, letter, font, colour) => {
                if !canvas.image(rect, *corners, *image, self.alpha) {
                    let width = canvas.text_width(letter, *font);
                    let height = canvas.line_height(*font);
                    let at = Point::new(rect.x + (rect.width - width) / 2, rect.y + (rect.height - height) / 2);
                    canvas.text(at, letter, *font, fade(*colour));
                }
            }
        }
    }
}

/// `from` over all of it, then `to` in ever stronger lines.
fn gradient(canvas: &mut dyn Canvas, rect: Rect, clip: Rect, corners: Corners, [from, to]: [Rgba; 2], angle: u16) {
    let shown = rect.intersect(clip);
    if shown.is_empty() {
        return;
    }
    canvas.fill(rect, corners, from);
    let (sin, cos) = icon::sin_cos(i32::from(angle % 360) - 90);
    let (dx, dy) = (i64::from(cos), i64::from(sin));
    let (wide, high) = (i64::from(rect.width), i64::from(rect.height));
    let reach = (wide * dx.abs() + high * dy.abs()).max(1);
    let mut line = alloc::vec![0u8; usize::try_from(shown.width).unwrap_or(0)];
    for y in shown.y..shown.bottom() {
        for (x, share) in (shown.x..shown.right()).zip(line.iter_mut()) {
            let (px, py) = (i64::from(x - rect.x) * 2 + 1 - wide, i64::from(y - rect.y) * 2 + 1 - high);
            let along = ((px * dx + py * dy + reach) * 255 / (reach * 2)).clamp(0, 255);
            let cover = icon::rounded(rect, corners, x, y);
            *share = (along * i64::from(cover) / 255) as u8;
        }
        canvas.mask(Rect::new(shown.x, y, shown.width, 1), &line, to);
    }
}
