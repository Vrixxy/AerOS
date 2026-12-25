//! Between the host's events and the views: which zone is held, focused and scrolled.
use alloc::string::String;

use crate::action::{Action, Drag, Dragged, Edit, Field};
use crate::canvas::{Canvas, Measure};
use crate::geom::{Point, Rect, Rgba, Scale};
use crate::layout::{self, Frame, Scrolls, Zone};
use crate::motion::{Key as Name, Pace, Stage};
use crate::view::{Cursor, View};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Primary,
    Secondary,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Space,
    Tab,
    BackTab,
    Escape,
    Backspace,
    Char(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    PointerMoved(Point),
    PointerPressed { position: Point, button: Button },
    PointerReleased { position: Point, button: Button },
    DoublePressed(Point),
    PointerLeft,
    Scrolled { position: Point, by: Point },
    Key(Key),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub action: Option<Action>,
    pub redraw: bool,
}

impl Response {
    fn act(action: Option<Action>) -> Self {
        Self { action, redraw: true }
    }

    fn redraw(redraw: bool) -> Self {
        Self { action: None, redraw }
    }
}

/// A press is a drag once it has gone this far, in pixels.
const SLOP: i32 = 4;

#[derive(Clone, Copy, Debug)]
struct Hold {
    zone: usize,
    from: Point,
    button: Button,
    dragging: bool,
}

#[derive(Debug, Default)]
pub struct Ui {
    pub frame: Frame,
    scrolls: Scrolls,
    pointer: Option<Point>,
    hold: Option<Hold>,
    focus: Option<usize>,
    stage: Stage,
    bounds: Rect,
    /// Where typed letters go.
    pub typing: Option<Field>,
}

impl Ui {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lays the view out afresh. Call it when the state, the size or a scroll changed.
    pub fn lay_out(&mut self, view: &View, bounds: Rect, scale: Scale, measure: &dyn Measure) {
        let frame = layout::lay_out(view, bounds, scale, measure, &self.scrolls);
        if frame.zones.len() != self.frame.zones.len() {
            self.focus = None;
        }
        let by_hand =
            self.hold.filter(|hold| hold.dragging).and_then(|hold| self.zone(hold.zone)).and_then(|zone| zone.drag);
        let sizing =
            matches!(by_hand, Some(Drag::SidebarEdge | Drag::SidePanelEdge | Drag::SplitEdge | Drag::Slider(_)));
        if bounds != self.bounds || sizing {
            self.stage.rest();
        } else {
            self.stage.turn(&self.frame, &frame, scale.px(1024));
        }
        self.bounds = bounds;
        self.frame = frame;
        for scroller in &self.frame.scrollers {
            if let Some(at) = self.scrolls.get_mut(&scroller.id) {
                *at = (*at).clamp(0, scroller.most);
            }
        }
    }

    pub fn paint(&self, canvas: &mut dyn Canvas, ring: Rgba) {
        self.stage.paint(&self.frame, canvas, self.focus, ring);
    }

    /// Moves everything on by so many milliseconds. Paint again after it, and call it for the
    /// next frame too while it says true. After a false it can rest until something happens.
    pub fn tick(&mut self, ms: u32) -> bool {
        self.stage.tick(ms, &self.frame, self.pointer, self.hold.is_some_and(|hold| !hold.dragging))
    }

    pub fn set_pace(&mut self, pace: Pace) {
        self.stage.pace = pace;
    }

    /// Where a part is at this moment, for a page the host draws itself.
    pub fn place_of(&self, name: Name) -> Option<Rect> {
        self.stage.place_of(&self.frame, name)
    }

    /// Sends a file flying from a press to the downloads button.
    pub fn fly(&mut self, from: Point, icon: &'static str, colour: Rgba, scale: Scale) {
        if let Some(to) = self.place_of(Name::new("downloads")) {
            let to = Point::new(to.x + to.width / 2, to.y + to.height / 2);
            self.stage.fly(from, to, icon, scale.px(32), scale.px(90), colour);
        }
    }

    fn find(&self, at: Point, wanted: impl Fn(&Zone) -> bool) -> Option<usize> {
        self.frame.chain(self.frame.zone_at(at)).find(|(_, zone)| wanted(zone)).map(|(index, _)| index)
    }

    fn zone(&self, index: usize) -> Option<&Zone> {
        self.frame.zones.get(index)
    }

    pub fn cursor(&self) -> Cursor {
        let at = self.pointer.and_then(|at| self.find(at, |zone| zone.cursor != Cursor::Arrow));
        at.and_then(|index| self.zone(index)).map_or(Cursor::Arrow, |zone| zone.cursor)
    }

    /// What to say beside the pointer, and what it is about.
    pub fn tip(&self) -> Option<(&str, Rect)> {
        let index = self.pointer.and_then(|at| self.find(at, |zone| !zone.tip.is_empty()))?;
        self.zone(index).map(|zone| (zone.tip.as_str(), zone.rect))
    }

    pub fn event(&mut self, event: Event) -> Response {
        match event {
            Event::PointerMoved(at) => self.moved(at),
            Event::PointerPressed { position, button } => self.pressed(position, button),
            Event::PointerReleased { position, button } => self.released(position, button),
            Event::DoublePressed(at) => {
                let zone = self.find(at, |zone| zone.double.is_some()).and_then(|index| self.zone(index));
                Response::act(zone.and_then(|zone| zone.double.clone()))
            }
            Event::PointerLeft => {
                self.pointer = None;
                Response::redraw(true)
            }
            Event::Scrolled { position, by } => self.scrolled(position, by),
            Event::Key(key) => self.key(key),
        }
    }

    fn moved(&mut self, at: Point) -> Response {
        let before = self.pointer.and_then(|at| self.frame.zone_at(at));
        self.pointer = Some(at);
        if let Some(hold) = &mut self.hold {
            let far = (at.x - hold.from.x).abs().max((at.y - hold.from.y).abs());
            hold.dragging |= far >= SLOP;
            let hold = *hold;
            if hold.dragging && hold.button == Button::Primary {
                return Response::act(self.dragged(hold, at, false));
            }
        }
        Response::redraw(before != self.frame.zone_at(at))
    }

    fn dragged(&self, hold: Hold, at: Point, over: bool) -> Option<Action> {
        let (_, zone) = self.frame.chain(Some(hold.zone)).find(|(_, zone)| zone.drag.is_some())?;
        let along = (i64::from(at.x) - i64::from(zone.rect.x)) * 1000 / i64::from(zone.rect.width.max(1));
        let by = Point::new(at.x.saturating_sub(hold.from.x), at.y.saturating_sub(hold.from.y));
        zone.drag.map(|what| Action::Drag(what, Dragged { by, at, along: along.clamp(0, 1000) as u16, over }))
    }

    fn pressed(&mut self, at: Point, button: Button) -> Response {
        self.pointer = Some(at);
        self.focus = None;
        let Some(zone) = self.frame.zone_at(at) else {
            self.typing = None;
            return Response::act(Some(Action::Outside));
        };
        if button == Button::Secondary {
            let zone = self.find(at, |zone| zone.menu.is_some()).and_then(|index| self.zone(index));
            return Response::act(zone.and_then(|zone| zone.menu.clone()));
        }
        let hold = Hold { zone, from: at, button, dragging: false };
        self.hold = Some(hold);
        let gives = self.frame.chain(Some(zone)).find(|(_, zone)| zone.gives || zone.action.is_some());
        self.stage.hold(gives.filter(|(_, zone)| zone.gives).map(|(index, _)| index));
        // A slider goes to where it is pressed.
        let slides = self.find(at, |zone| zone.drag.is_some()).and_then(|index| self.zone(index));
        if slides.is_some_and(|zone| matches!(zone.drag, Some(Drag::Slider(_)))) {
            return Response::act(self.dragged(hold, at, false));
        }
        Response::redraw(true)
    }

    fn released(&mut self, at: Point, button: Button) -> Response {
        self.pointer = Some(at);
        let Some(hold) = self.hold.take().filter(|hold| hold.button == button) else {
            return Response::default();
        };
        if hold.dragging && button == Button::Primary {
            let action = self.dragged(hold, at, true);
            if action.is_some() {
                return Response::act(action);
            }
        }
        let wants = |zone: &Zone| match button {
            Button::Middle => zone.middle.is_some(),
            _ => zone.action.is_some(),
        };
        let down = self.frame.chain(Some(hold.zone)).find(|(_, zone)| wants(zone)).map(|(index, _)| index);
        let up = self.find(at, wants);
        let zone = up.filter(|_| up == down).and_then(|index| self.zone(index));
        let action = zone.and_then(|zone| match button {
            Button::Middle => zone.middle.clone(),
            _ => zone.action.clone(),
        });
        self.act(action)
    }

    fn act(&mut self, action: Option<Action>) -> Response {
        self.typing = match &action {
            Some(Action::Field(field, Edit::Focus | Edit::Clear)) => Some(*field),
            Some(Action::Field(..)) => self.typing,
            _ => None,
        };
        Response::act(action)
    }

    fn scrolled(&mut self, at: Point, by: Point) -> Response {
        let reached = self.frame.scrollers.iter().rev().find(|scroller| {
            let moves = if scroller.across { by.x != 0 || by.y != 0 } else { by.y != 0 };
            scroller.rect.contains(at) && scroller.most > 0 && moves
        });
        let Some(scroller) = reached else { return Response::default() };
        let by = if scroller.across && by.x != 0 { by.x } else { by.y };
        let was = self.scrolls.get(&scroller.id).copied().unwrap_or(0);
        let now = was.saturating_add(by).clamp(0, scroller.most);
        self.scrolls.insert(scroller.id, now);
        Response::redraw(was != now)
    }

    fn key(&mut self, key: Key) -> Response {
        if let Some(field) = self.typing {
            let edit = match key {
                Key::Char(letter) if !letter.is_control() => Edit::Type(String::from(letter)),
                Key::Space => Edit::Type(String::from(' ')),
                Key::Backspace => Edit::Backspace,
                Key::Enter => Edit::Submit,
                Key::Escape => {
                    self.typing = None;
                    return Response::act(Some(Action::Outside));
                }
                _ => return self.walk(key),
            };
            return Response::act(Some(Action::Field(field, edit)));
        }
        self.walk(key)
    }

    fn walk(&mut self, key: Key) -> Response {
        match key {
            Key::Tab | Key::BackTab => {
                let zones = self.frame.zones.iter().enumerate();
                let mut stops =
                    zones.filter(|(_, zone)| zone.action.is_some() && !zone.rect.intersect(zone.clip).is_empty());
                let now = self.focus;
                let next = if key == Key::Tab {
                    stops.find(|(index, _)| now.is_none_or(|now| *index > now))
                } else {
                    stops.rfind(|(index, _)| now.is_none_or(|now| *index < now))
                };
                self.focus = next.map(|(index, _)| index);
                Response::redraw(true)
            }
            Key::Enter | Key::Space => {
                let action = self.focus.and_then(|index| self.zone(index)).and_then(|zone| zone.action.clone());
                if action.is_some() { self.act(action) } else { Response::default() }
            }
            Key::Escape => Response::act(Some(Action::Outside)),
            _ => Response::default(),
        }
    }
}
