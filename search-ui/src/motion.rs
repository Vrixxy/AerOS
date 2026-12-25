//! How the interface moves. Each new [`Frame`] is held against the one before it: what is
//! on both glides, what is new comes in, what is gone leaves. The host only passes the time.
use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::action::Action;
use crate::canvas::{Canvas, Font, Weight};
use crate::geom::{Point, Rect, Rgba};
use crate::icon;
use crate::layout::{Draw, Frame, Group, Op};
use crate::theme::motion::{FOLD_IN, FOLD_OUT, GLIDE, LIGHT, PRESS, QUICK_MS, SETTLE, Spring};
use crate::view::{Align, Fill, Place};

const ONE: i64 = 1 << 16;
/// The longest step taken at once; a host that slept longer than this only loses the rest.
const LONGEST_MS: u32 = 100;
const MOST_GHOSTS: usize = 48;
const LOOP_MS: u32 = 900;

/// What a thing on screen is known by from one frame to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub kind: &'static str,
    pub name: &'static str,
    pub id: u64,
}

impl Key {
    pub const fn new(kind: &'static str) -> Self {
        Self { kind, name: "", id: 0 }
    }

    pub const fn of(kind: &'static str, id: u64) -> Self {
        Self { kind, name: "", id }
    }

    /// The control an action belongs to, if it can be told from others.
    pub fn control(kind: &'static str, act: &Action) -> Option<Self> {
        let (name, id) = match act {
            Action::Setting(id, _) => (*id, 0),
            Action::Choose(of, _) => ("choose", *of as u64),
            Action::Entry(list, id, _) => ("entry", ((*list as u64) << 32) | u64::from(id.0)),
            _ => return None,
        };
        Some(Self { kind, name, id })
    }
}

/// How something comes, and leaves the same way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Enter {
    #[default]
    At,
    Fade,
    /// From this many thousandths of its size, held at a corner or edge.
    Scale(u16, Place),
    /// From so many points away.
    Shift(Point),
    /// In from the window's edge on this side.
    Edge(Place),
    /// Beside what it takes the place of, by so many points; none is its own width.
    Turn(i32),
}

/// How much is moved at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pace {
    #[default]
    Full,
    /// Short moves, for a machine low on power.
    Light,
    None,
}

/// A distance on its way to nothing, in 65536ths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Drift {
    at: i64,
    /// A millisecond, in 2^40ths.
    speed: i64,
}

impl Drift {
    fn add(&mut self, by: i64) {
        self.at = self.at.saturating_add(by).clamp(-(32_000 * ONE), 32_000 * ONE);
    }

    fn step(&mut self, ms: u32, spring: Spring) {
        let response = i64::from(spring.response_ms.max(1));
        let stiff = 39_478_418 * (1 << 24) / (response * response * 1_000_000);
        let damp = 2 * i64::from(spring.damping) * 6283 * ONE / (1_000_000 * response);
        for _ in 0..ms.min(LONGEST_MS) {
            self.speed -= self.at * stiff;
            self.speed -= (self.speed >> 16) * damp;
            self.at += self.speed >> 24;
        }
        if self.at.abs() < ONE / 512 && (self.speed >> 24).abs() < 64 {
            *self = Self::default();
        }
    }

    fn rests(self) -> bool {
        self == Self::default()
    }
}

/// One coordinate of a cubic curve from 0 to 1 over its two handles, all in 1024ths.
fn curve(a: i64, b: i64, t: i64) -> i64 {
    let u = 1024 - t;
    (3 * u * u * t * a + 3 * u * t * t * b + t * t * t * 1024) >> 30
}

/// A timing curve, as CSS and SwiftUI have them, in 1024ths.
pub fn bezier([x1, y1, x2, y2]: [i64; 4], along: i64) -> i64 {
    let (mut low, mut high) = (0, 1024);
    for _ in 0..11 {
        let middle = (low + high) / 2;
        if curve(x1, x2, middle) < along { low = middle } else { high = middle }
    }
    curve(
        y1,
        y2,
        if along >= 1024 {
            1024
        } else if along <= 0 {
            0
        } else {
            high
        },
    )
}

const EASE_OUT: [i64; 4] = [0, 0, 594, 1024];
const EASE_BOTH: [i64; 4] = [788, 0, 179, 1024];

/// How far an ease-out of `whole` milliseconds is after `ms`, of 255.
fn eased(ms: u32, whole: u16) -> i64 {
    bezier(EASE_OUT, i64::from(ms) * 1024 / i64::from(whole.max(1))) * 255 / 1024
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pose {
    scale: i64,
    x: i64,
    y: i64,
    alpha: i64,
}

impl Pose {
    const STILL: Self = Self { scale: ONE, x: 0, y: 0, alpha: 255 };

    fn scaled_about(scale: i64, x: i64, y: i64) -> Self {
        Self { scale, x: x - ((x * scale) >> 16), y: y - ((y * scale) >> 16), alpha: 255 }
    }

    fn moved(self, x: i64, y: i64) -> Self {
        Self { x: self.x + x, y: self.y + y, ..self }
    }

    /// This one inside `outer`.
    fn within(self, outer: Self) -> Self {
        Self {
            scale: (outer.scale * self.scale) >> 16,
            x: ((outer.scale * self.x) >> 16) + outer.x,
            y: ((outer.scale * self.y) >> 16) + outer.y,
            alpha: outer.alpha * self.alpha / 255,
        }
    }

    fn length(self, by: i32) -> i32 {
        ((i64::from(by) * self.scale + ONE / 2) >> 16) as i32
    }

    fn rect(self, rect: Rect) -> Rect {
        let x = (i64::from(rect.x) * self.scale + self.x + ONE / 2) >> 16;
        let y = (i64::from(rect.y) * self.scale + self.y + ONE / 2) >> 16;
        Rect::new(x as i32, y as i32, self.length(rect.width), self.length(rect.height))
    }

    fn op(self, clip: Self, op: &Op) -> Cow<'_, Op> {
        if self == Self::STILL && clip == Self::STILL {
            return Cow::Borrowed(op);
        }
        let mut op = op.clone();
        op.rect = self.rect(op.rect);
        op.clip = clip.rect(op.clip);
        op.alpha = (i64::from(op.alpha) * self.alpha / 255) as u8;
        if self.scale != ONE {
            match &mut op.draw {
                Draw::Fill(corners, _) | Draw::Stroke(corners, ..) | Draw::Shadow(corners, _) => {
                    *corners = corners.map(|by| self.length(by))
                }
                Draw::Text(_, font, _) => font.tenths = self.length(font.tenths),
                Draw::Image(corners, _, _, font, _) => {
                    *corners = corners.map(|by| self.length(by));
                    font.tenths = self.length(font.tenths);
                }
                Draw::Icon(..) | Draw::Ring(..) => {}
            }
        }
        Cow::Owned(op)
    }
}

/// How far in something is, from 0 to 65536, as it is seen.
fn stand(enter: Enter, rect: Rect, part: i64, ms: u32, back: bool, scale: impl Fn(i32) -> i32) -> Pose {
    let alpha = eased(ms, QUICK_MS);
    let away = |by: i32| i64::from(by) * part;
    let pose = match enter {
        Enter::At | Enter::Fade => Pose::STILL,
        Enter::Scale(from, place) => {
            let size = ONE - (1000 - i64::from(from)) * part / 1000;
            let at = |align, from: i32, by: i32| {
                i64::from(from) * ONE
                    + i64::from(by)
                        * match align {
                            Align::Start => 0,
                            Align::Centre => ONE / 2,
                            Align::End => ONE,
                        }
            };
            Pose::scaled_about(size, at(place.0, rect.x, rect.width), at(place.1, rect.y, rect.height))
        }
        Enter::Shift(by) => Pose::STILL.moved(away(scale(by.x)), away(scale(by.y))),
        Enter::Edge(place) => {
            let side = |align, by: i32| match align {
                Align::Start => away(-by),
                Align::Centre => 0,
                Align::End => away(by),
            };
            Pose::STILL.moved(side(place.0, rect.width), side(place.1, rect.height))
        }
        Enter::Turn(by) => {
            let by = if by == 0 { rect.width } else { scale(by) };
            Pose::STILL.moved(away(if back { -by } else { by }), 0)
        }
    };
    let solid = matches!(enter, Enter::At | Enter::Edge(_) | Enter::Turn(0));
    Pose { alpha: if solid { 255 } else { alpha }, ..pose }
}

#[derive(Clone, Debug, Default)]
struct Going {
    /// How far it still is from where it belongs, and from its size.
    away: [Drift; 4],
    /// What is left of its way in.
    part: Drift,
    /// Since it came.
    ms: u32,
    wait: u32,
    back: bool,
    colours: Vec<Rgba>,
    colour_ms: u32,
}

impl Going {
    fn rests(&self) -> bool {
        self.away.iter().all(|one| one.rests())
            && self.part.rests()
            && self.ms >= u32::from(QUICK_MS)
            && self.colours.is_empty()
    }
}

/// Something that is gone and still leaving.
#[derive(Clone, Debug)]
struct Ghost {
    key: Key,
    ops: Vec<Op>,
    rect: Rect,
    enter: Enter,
    part: Drift,
    ms: u32,
    back: bool,
    /// Drawn right after this one of the frame's.
    after: Option<usize>,
}

impl Ghost {
    fn pose(&self, scale: impl Fn(i32) -> i32) -> Pose {
        let pose = stand(self.enter, self.rect, ONE - self.part.at, 0, self.back, scale);
        let solid = matches!(self.enter, Enter::Edge(_) | Enter::Turn(0));
        Pose { alpha: if solid { 255 } else { 255 - eased(self.ms, QUICK_MS) }, ..pose }
    }

    fn folds(&self) -> bool {
        matches!(self.enter, Enter::Edge(_))
    }

    fn gone(&self) -> bool {
        match self.enter {
            Enter::Edge(_) | Enter::Turn(0) => self.part.rests(),
            _ => self.ms >= u32::from(QUICK_MS),
        }
    }
}

/// A file on its way to the downloads button.
#[derive(Clone, Copy, Debug)]
struct Flight {
    from: Point,
    to: Point,
    name: &'static str,
    side: i32,
    lift: i32,
    colour: Rgba,
    ms: u32,
}

pub const FLIGHT_MS: u32 = 600;

/// Where a flight is at `t` of 1024: the point, its size in 1024ths and how solid it is of 255.
pub fn flight(from: Point, to: Point, lift: i32, t: i64) -> (Point, i64, i64) {
    let t = t.clamp(0, 1024);
    let cube = |of: i64| (((of * of) >> 10) * of) >> 10;
    let e = if t < 512 { 4 * cube(t) } else { 1024 - 4 * cube(1024 - t) };
    let u = 1024 - e;
    let path = |a: i32, bend: i32, b: i32| {
        ((u * u * i64::from(a) + 2 * u * e * i64::from(bend) + e * e * i64::from(b)) >> 20) as i32
    };
    let roof = from.y.min(to.y).saturating_sub(lift.saturating_mul(2)).max(6);
    let at = Point::new(path(from.x, (from.x + to.x) / 2, to.x), path(from.y, roof, to.y));
    let swell = i64::from(icon::sin_cos(((t * 1178 / 1024).min(1024) * 180 / 1024) as i32).0);
    let size = (1024 - t / 2) * (1024 + 563 * swell / 1024) / 1024;
    let missing = 1024 - (t * 5).min(1024);
    let coming = 1024 - missing * missing / 1024;
    let going = ((1024 - t) * 1024 / 123).min(1024);
    (at, size, coming.min(going).max(0) * 255 / 1024)
}

/// Everything under way between one frame and the next.
#[derive(Debug, Default)]
pub struct Stage {
    pub pace: Pace,
    going: BTreeMap<Key, Going>,
    ghosts: Vec<Ghost>,
    flights: Vec<Flight>,
    heat: Vec<u8>,
    held: Option<usize>,
    give: u8,
    /// Runs on, for what turns without end.
    clock: u32,
    rested: u32,
    per_1024: i32,
}

/// The first group of each name.
fn known(frame: &Frame) -> BTreeMap<Key, usize> {
    let mut known = BTreeMap::new();
    for (at, group) in frame.groups.iter().enumerate() {
        if let Some(key) = group.key {
            known.entry(key).or_insert(at);
        }
    }
    known
}

fn group(frame: &Frame, at: Option<usize>) -> Option<&Group> {
    at.and_then(|at| frame.groups.get(at))
}

/// Whether a group is another or lies in it.
fn lies_in(frame: &Frame, mut at: Option<usize>, outer: usize) -> bool {
    while let Some(now) = at {
        if now == outer {
            return true;
        }
        at = group(frame, at).and_then(|group| group.parent).filter(|parent| *parent < now);
    }
    false
}

fn colours(frame: &Frame, of: usize) -> Vec<Rgba> {
    let own = frame.ops.iter().filter(|op| op.group == Some(of) && op.when.over.is_none());
    own.filter_map(|op| match op.draw {
        Draw::Fill(_, Fill::Solid(colour)) => Some(colour),
        _ => None,
    })
    .take(16)
    .collect()
}

impl Stage {
    fn points(&self) -> impl Fn(i32) -> i32 + use<> {
        let scale = self.per_1024.max(1);
        move |by| by.saturating_mul(scale) / 1024
    }

    /// Puts everything where it belongs at once.
    pub fn rest(&mut self) {
        self.going.clear();
        self.ghosts.clear();
    }

    /// Sets off from one frame to the next. `per_1024` is the scale the points are drawn at.
    pub fn turn(&mut self, old: &Frame, new: &Frame, per_1024: i32) {
        self.per_1024 = per_1024;
        if self.pace == Pace::None || old.ops.is_empty() {
            return self.rest();
        }
        let (was, is) = (known(old), known(new));
        let poses = self.poses(old);
        self.leave(old, new, &was, &is, &poses);
        let mut going = BTreeMap::new();
        let mut coming = BTreeSet::new();
        for (key, at) in &is {
            let Some(now) = new.groups.get(*at) else { continue };
            let held = self.going.remove(key);
            match was.get(key).and_then(|before| old.groups.get(*before).map(|group| (*before, group))) {
                Some((before, then)) => {
                    let mut held = held.unwrap_or_else(|| Going { ms: LOOP_MS, ..Going::default() });
                    if !now.rigid {
                        self.carry(&mut held, (old, before, then), (new, *at, now));
                    }
                    if !held.rests() {
                        going.insert(*key, held);
                    }
                }
                None if now.enter != Enter::At => {
                    coming.insert(*at);
                    // What comes inside something that comes is brought by it.
                    let mut parent = now.parent;
                    while let Some(at) = parent.filter(|at| !coming.contains(at)) {
                        parent = new.groups.get(at).and_then(|group| group.parent).filter(|up| *up < at);
                    }
                    if parent.is_some() {
                        continue;
                    }
                    let other = was
                        .keys()
                        .find(|other| other.kind == key.kind && other.name == key.name && !is.contains_key(other));
                    if matches!(now.enter, Enter::Turn(_)) && other.is_none() {
                        continue;
                    }
                    let back = other.is_some_and(|other| other.id > key.id);
                    let mut one = Going { wait: u32::from(now.wait), back, ..Going::default() };
                    one.part.add(ONE);
                    going.insert(*key, one);
                }
                None => {}
            }
        }
        self.going = going;
        if old.zones.len() != new.zones.len() {
            self.heat.clear();
            self.held = None;
        }
    }

    fn carry(
        &self,
        held: &mut Going,
        (old, before, then): (&Frame, usize, &Group),
        (new, at, now): (&Frame, usize, &Group),
    ) {
        let parents = (group(old, then.parent), group(new, now.parent));
        let same = matches!(parents, (Some(a), Some(b)) if a.key == b.key);
        let from = |parent: Option<&Group>| {
            parent.filter(|_| same).map_or(Point::default(), |parent| Point::new(parent.rect.x, parent.rect.y))
        };
        let (a, b) = (from(parents.0), from(parents.1));
        let by = [
            (then.rect.x - a.x) - (now.rect.x - b.x),
            (then.rect.y - a.y) - (now.rect.y - b.y),
            then.rect.width - now.rect.width,
            then.rect.height - now.rect.height,
        ];
        for (drift, by) in held.away.iter_mut().zip(by) {
            drift.add(i64::from(by) * ONE);
        }
        let (worn, wears) = (colours(old, before), colours(new, at));
        if worn != wears && worn.len() == wears.len() {
            held.colours = worn;
            held.colour_ms = 0;
        }
    }

    fn leave(
        &mut self,
        old: &Frame,
        new: &Frame,
        was: &BTreeMap<Key, usize>,
        is: &BTreeMap<Key, usize>,
        poses: &[Pose],
    ) {
        self.ghosts.retain(|ghost| !is.contains_key(&ghost.key));
        for (key, at) in was.iter().filter(|(key, _)| !is.contains_key(key)) {
            let Some(gone) = old.groups.get(*at).filter(|gone| gone.enter != Enter::At) else { continue };
            // Gone with what it lay in.
            let mut parent = group(old, gone.parent);
            let mut brought = false;
            while let Some(outer) = parent {
                brought |= outer.key.is_some_and(|key| !is.contains_key(&key));
                parent = group(old, outer.parent);
            }
            if brought || self.ghosts.len() >= MOST_GHOSTS {
                continue;
            }
            let next =
                is.keys().find(|other| other.kind == key.kind && other.name == key.name && !was.contains_key(other));
            if matches!(gone.enter, Enter::Turn(_)) && next.is_none() {
                continue;
            }
            let own = |op: &&Op| lies_in(old, op.group, *at) && op.when.over.is_none();
            let ops = old.ops.iter().filter(own).map(|op| {
                let pose = |at: Option<usize>| at.and_then(|at| poses.get(at)).copied().unwrap_or(Pose::STILL);
                Op {
                    group: None,
                    // Whether its clip leaves with it.
                    clip_group: op.clip_group.filter(|_| lies_in(old, op.clip_group, *at)),
                    when: Default::default(),
                    ..pose(op.group).op(pose(op.clip_group), op).into_owned()
                }
            });
            let ops: Vec<Op> = ops.collect();
            let home = group(old, gone.parent).and_then(|parent| parent.key).and_then(|key| is.get(&key)).copied();
            let after = home.and_then(|home| new.ops.iter().rposition(|op| lies_in(new, op.group, home)));
            let mut part = Drift::default();
            part.add(ONE);
            let back = next.is_none_or(|next| next.id >= key.id);
            self.ghosts.push(Ghost { key: *key, ops, rect: gone.rect, enter: gone.enter, part, ms: 0, back, after });
        }
        for ghost in &mut self.ghosts {
            ghost.after = ghost.after.filter(|after| *after < new.ops.len());
        }
    }

    /// Sends a file from a press to the downloads button. `side` and `lift` are in pixels.
    pub fn fly(&mut self, from: Point, to: Point, name: &'static str, side: i32, lift: i32, colour: Rgba) {
        if self.pace != Pace::None && self.flights.len() < 8 {
            self.flights.push(Flight { from, to, name, side, lift, colour, ms: 0 });
        }
    }

    pub(crate) fn hold(&mut self, zone: Option<usize>) {
        if zone.is_some() {
            self.held = zone;
            self.give = self.give.max(1);
        } else if self.held.is_some() {
            // Let go: `give` runs back down with the zone kept until it is at rest.
            self.give = self.give.max(1);
        }
    }

    /// Moves on by so many milliseconds. True while there is more to come.
    pub fn tick(&mut self, ms: u32, frame: &Frame, pointer: Option<Point>, pressed: bool) -> bool {
        let ms = ms.min(LONGEST_MS);
        self.clock = self.clock.wrapping_add(ms);
        let spring = |full| if self.pace == Pace::Light { LIGHT } else { full };
        for going in self.going.values_mut() {
            let spent = ms.min(going.wait);
            going.wait -= spent;
            let ms = ms - spent;
            for drift in &mut going.away {
                drift.step(ms, spring(GLIDE));
            }
            going.part.step(ms, spring(SETTLE));
            going.ms = going.ms.saturating_add(ms);
            going.colour_ms += ms;
            if going.colour_ms >= u32::from(QUICK_MS) {
                going.colours.clear();
            }
        }
        self.going.retain(|_, going| going.wait > 0 || !going.rests());
        for ghost in &mut self.ghosts {
            let pace = if matches!(ghost.enter, Enter::Edge(_)) { FOLD_IN } else { spring(SETTLE) };
            ghost.part.step(ms, pace);
            ghost.ms += ms;
        }
        self.ghosts.retain(|ghost| !ghost.gone());
        for flight in &mut self.flights {
            flight.ms += ms;
        }
        self.flights.retain(|flight| flight.ms < FLIGHT_MS);
        let warm = self.warm(ms, frame, pointer);
        let step = if self.pace == Pace::None { 255 } else { (ms * 255 / 120).min(255) as u8 };
        self.give = if pressed { self.give.saturating_add(step) } else { self.give.saturating_sub(step) };
        if self.give == 0 {
            self.held = None;
        }
        let gives = self.held.is_some() && (!pressed || self.give < 255);
        let turns = self.pace != Pace::None && frame.ops.iter().any(|op| matches!(op.draw, Draw::Ring(None, _)));
        let sways =
            self.pace != Pace::None && frame.groups.iter().any(|group| group.sway > 0 && self.heat_of(group.zone) > 0);
        !self.going.is_empty() || !self.ghosts.is_empty() || !self.flights.is_empty() || warm || gives || turns || sways
    }

    fn warm(&mut self, ms: u32, frame: &Frame, pointer: Option<Point>) -> bool {
        let over: Vec<usize> = frame.chain(pointer.and_then(|at| frame.zone_at(at))).map(|(at, _)| at).collect();
        let fresh = self.heat.len() != frame.zones.len();
        let step =
            if fresh || self.pace == Pace::None { 255 } else { (ms * 255 / u32::from(QUICK_MS)).clamp(1, 255) as u8 };
        self.heat.resize(frame.zones.len(), 0);
        let (mut moves, mut turned) = (false, false);
        for (at, heat) in self.heat.iter_mut().enumerate() {
            let hot = over.contains(&at);
            let before = *heat;
            *heat = if hot { heat.saturating_add(step) } else { heat.saturating_sub(step) };
            moves |= *heat != if hot { 255 } else { 0 };
            turned |= before == 0 && *heat > 0;
        }
        if turned {
            self.rested = self.clock;
        }
        moves
    }

    fn heat_of(&self, zone: Option<usize>) -> i64 {
        zone.and_then(|zone| self.heat.get(zone)).map_or(0, |heat| i64::from(*heat))
    }

    fn poses(&self, frame: &Frame) -> Vec<Pose> {
        let known = known(frame);
        let mut poses: Vec<Pose> = Vec::with_capacity(frame.groups.len());
        for (at, group) in frame.groups.iter().enumerate() {
            let outer = group.parent.and_then(|parent| poses.get(parent)).copied().unwrap_or(Pose::STILL);
            let going = group.key.filter(|key| known.get(key) == Some(&at)).and_then(|key| self.going.get(&key));
            let mut own = Pose::STILL;
            if let Some(going) = going {
                let came = going.part.rests() && going.ms >= u32::from(QUICK_MS);
                if !came {
                    own = stand(group.enter, group.rect, going.part.at, going.ms, going.back, self.points());
                }
                let [x, y, ..] = going.away;
                own = own.moved(x.at, y.at);
            }
            if group.sway > 0 && self.heat_of(group.zone) > 0 && self.pace != Pace::None {
                let whole = i64::from(self.points()(1024)).max(1);
                let way = (i64::from(group.sway) * 1024 * 1000 / (30 * whole)).max(1100);
                let now = i64::from(self.clock.wrapping_sub(self.rested)) % (way * 2);
                let along = if now < way { now } else { way * 2 - now };
                own = own.moved(-i64::from(group.sway) * bezier(EASE_BOTH, along * 1024 / way) * ONE / 1024, 0);
            }
            poses.push(own.within(outer));
        }
        poses
    }

    /// Where something is right now, for what the host draws itself, such as a page.
    pub fn place_of(&self, frame: &Frame, key: Key) -> Option<Rect> {
        let at = *known(frame).get(&key)?;
        let mut rect = frame.groups.get(at)?.rect;
        if let Some(going) = self.going.get(&key) {
            let [_, _, width, height] = going.away;
            rect.width = rect.width.saturating_add((width.at >> 16) as i32).max(0);
            rect.height = rect.height.saturating_add((height.at >> 16) as i32).max(0);
        }
        self.poses(frame).get(at).map(|pose| pose.rect(rect))
    }

    /// The op as it is worn on the way: its size and its colour.
    fn worn<'a>(&self, frame: &Frame, op: &'a Op, nth: &mut BTreeMap<Key, usize>) -> Cow<'a, Op> {
        let Some(group) = group(frame, op.group) else { return Cow::Borrowed(op) };
        let Some((key, going)) = group.key.and_then(|key| self.going.get(&key).map(|going| (key, going))) else {
            return Cow::Borrowed(op);
        };
        let mut worn = Cow::Borrowed(op);
        let [_, _, width, height] = going.away;
        let frames = matches!(op.draw, Draw::Fill(..) | Draw::Stroke(..) | Draw::Shadow(..));
        if frames && op.rect == group.rect && !(width.rests() && height.rests()) {
            let worn = worn.to_mut();
            worn.rect.width = worn.rect.width.saturating_add((width.at >> 16) as i32).max(0);
            worn.rect.height = worn.rect.height.saturating_add((height.at >> 16) as i32).max(0);
        }
        if let (Draw::Fill(corners, Fill::Solid(to)), None) = (&op.draw, op.when.over) {
            let at = nth.entry(key).or_default();
            if let Some(from) = going.colours.get(*at) {
                worn.to_mut().draw =
                    Draw::Fill(*corners, Fill::Solid(from.toward(*to, eased(going.colour_ms, QUICK_MS) as u8)));
            }
            *at += 1;
        }
        worn
    }

    pub fn paint(&self, frame: &Frame, canvas: &mut dyn Canvas, focus: Option<usize>, ring: Rgba) {
        let poses = self.poses(frame);
        let pose = |at: Option<usize>| at.and_then(|at| poses.get(at)).copied().unwrap_or(Pose::STILL);
        let given =
            self.held.filter(|_| self.give > 0).and_then(|held| frame.zones.get(held).map(|zone| (held, zone.rect)));
        let press = ONE - (1000 - i64::from(PRESS)) * eased(u32::from(self.give), 255) * ONE / 255_000;
        let turn = (self.clock % LOOP_MS * 360 / LOOP_MS) as i32;
        let mut nth = BTreeMap::new();
        // What folds away goes over the bare ground of the window and under all that stands on it.
        let bare = frame.ops.iter().take_while(|op| op.group.is_none() && matches!(op.draw, Draw::Fill(..))).count();
        for (index, op) in frame.ops.iter().enumerate() {
            if index == bare {
                for ghost in self.ghosts.iter().filter(|ghost| ghost.after.is_none() && ghost.folds()) {
                    self.paint_ghost(ghost, canvas, turn);
                }
            }
            let heat =
                op.when.over.map_or(255, |over| self.heat_of(Some(over))) * (255 - self.heat_of(op.when.away)) / 255;
            let worn = self.worn(frame, op, &mut nth);
            if heat > 0 {
                let mut stood = pose(op.group);
                if let Some((held, rect)) = given
                    && frame.chain(op.zone).any(|(at, _)| at == held)
                {
                    let middle = |from: i32, by: i32| (i64::from(from) * 2 + i64::from(by)) * ONE / 2;
                    stood = Pose::scaled_about(press, middle(rect.x, rect.width), middle(rect.y, rect.height))
                        .within(stood);
                }
                stood.alpha = stood.alpha * heat / 255;
                let shown = stood.op(pose(op.clip_group), &worn);
                canvas.set_clip(shown.clip);
                shown.paint(canvas, turn);
            }
            for ghost in self.ghosts.iter().filter(|ghost| ghost.after == Some(index)) {
                self.paint_ghost(ghost, canvas, turn);
            }
        }
        for ghost in self.ghosts.iter().filter(|ghost| ghost.after.is_none() && !ghost.folds()) {
            self.paint_ghost(ghost, canvas, turn);
        }
        for one in &self.flights {
            let (at, size, alpha) = flight(one.from, one.to, one.lift, i64::from(one.ms) * 1024 / i64::from(FLIGHT_MS));
            let side = (i64::from(one.side) * size / 1024) as i32;
            let rect = Rect::new(at.x - side / 2, at.y - side / 2, side, side);
            canvas.set_clip(rect);
            let coverage = icon::raster(icon::shape(one.name), side.clamp(0, icon::MOST_SIDE), Weight::Regular);
            let side = side.clamp(0, icon::MOST_SIDE);
            canvas.mask(Rect::new(rect.x, rect.y, side, side), &coverage, one.colour.faded(alpha as u8));
        }
        if let Some(zone) = focus.and_then(|index| frame.zones.get(index)) {
            canvas.set_clip(zone.clip);
            canvas.stroke(zone.rect, zone.corners, 2, ring);
        }
    }

    fn paint_ghost(&self, ghost: &Ghost, canvas: &mut dyn Canvas, turn: i32) {
        let pose = ghost.pose(self.points());
        for op in &ghost.ops {
            let shown = pose.op(if op.clip_group.is_some() { pose } else { Pose::STILL }, op);
            canvas.set_clip(shown.clip);
            shown.paint(canvas, turn);
        }
    }
}

/// The size of text on its way from one size to another, for a host that draws its own.
pub fn between(from: Font, to: Font, along: u16) -> Font {
    let along = i32::from(along.min(1000));
    Font { tenths: from.tenths + (to.tenths - from.tenths).saturating_mul(along) / 1000, ..to }
}

/// How the sidebar comes out and goes back.
pub const fn fold(out: bool) -> Spring {
    if out { FOLD_OUT } else { FOLD_IN }
}
