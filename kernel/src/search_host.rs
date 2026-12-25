//! Search's interface on AerOS. Goes into `kernel/src/`; search-ui's README.md says how.
use search_ui::action::{Action, Ask, Edit, Field};
use search_ui::canvas::{Canvas, Font, ImageId, Measure, Weight};
use search_ui::geom as ui;
use search_ui::model::{Model, Tab};
use search_ui::motion::Key;
use search_ui::parts::Cx;
use search_ui::state::State;
use search_ui::theme::Theme;
use search_ui::ui::{Event as UiEvent, Ui};
use search_ui::view::{View, column, empty, text, words};
use search_ui::window::{Host, PAGE, window};

use crate::aerui::{CornerRadii, FrostStyle, Painter, Point, Rect, Rgba};
use crate::font::{FontCatalog, RasterFont};
use crate::framebuffer::Color;

/// How high AerOS's letters are drawn for a font of 100.
const LETTER_PERCENT: i32 = 120;

/// A picture as RGBA bytes, its width and its height.
pub type Picture<'a> = (&'a [u8], usize, usize);

struct Letters {
    ui: RasterFont,
    mono: RasterFont,
}

impl Letters {
    fn load() -> Option<Self> {
        let fonts = FontCatalog::load();
        Some(Self {
            ui: fonts.ui()?,
            mono: fonts.mono()?,
        })
    }

    fn face(&self, font: Font) -> RasterFont {
        if font.mono { self.mono } else { self.ui }
    }
}

fn height(font: Font) -> i32 {
    (font.tenths.saturating_mul(LETTER_PERCENT) / 1000).clamp(1, 512)
}

/// There is one weight of letters, so a heavy one is drawn twice, a pixel apart.
fn heavy(font: Font) -> bool {
    matches!(font.weight, Weight::Semibold | Weight::Bold)
}

impl Measure for Letters {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        self.face(font)
            .text_width(text, height(font))
            .saturating_add(i32::from(heavy(font)))
    }
}

/// The colour that stands for the web page: nothing else in the interface has
/// it, and where it is painted `Search::paint`'s `page` draws instead.
const PAGE_INK: ui::Rgba = ui::Rgba::new(1, 2, 3, 255);

/// Draws the page into a rectangle of the screen with round corners; false
/// when there is none.
pub type PageDrawer<'a> = &'a dyn Fn(&mut Painter<'_>, Rect, i32) -> bool;

struct Screen<'p, 'f, 'a> {
    painter: &'p mut Painter<'f>,
    letters: &'p Letters,
    origin: Point,
    bounds: Rect,
    frost: FrostStyle,
    pictures: &'p dyn Fn(ImageId) -> Option<Picture<'a>>,
    page: PageDrawer<'p>,
    empty: ui::Rgba,
    /// Nothing of the clip is on the screen, so nothing is drawn.
    shut: bool,
}

impl Screen<'_, '_, '_> {
    fn on_screen(&self, rect: ui::Rect) -> Rect {
        let (x, y) = (
            rect.x.saturating_add(self.origin.x),
            rect.y.saturating_add(self.origin.y),
        );
        Rect::new(x, y, rect.width, rect.height)
    }
}

fn radii(corners: ui::Corners) -> CornerRadii {
    CornerRadii::new(
        corners.top_left,
        corners.top_right,
        corners.bottom_right,
        corners.bottom_left,
    )
}

fn colour(from: ui::Rgba) -> Rgba {
    Rgba::new(from.red, from.green, from.blue, from.alpha)
}

/// The kernel's letters are opaque, so faint ink is mixed with what is behind it.
fn over(ink: ui::Rgba, ground: Color) -> Color {
    let alpha = u32::from(ink.alpha);
    let mix = |ink: u8, ground: u8| {
        ((u32::from(ink) * alpha + u32::from(ground) * (255 - alpha)) / 255) as u8
    };
    Color::rgb(
        mix(ink.red, ground.red),
        mix(ink.green, ground.green),
        mix(ink.blue, ground.blue),
    )
}

impl Measure for Screen<'_, '_, '_> {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        self.letters.text_width(text, font)
    }
}

impl Canvas for Screen<'_, '_, '_> {
    fn set_clip(&mut self, clip: ui::Rect) {
        let clip = self.on_screen(clip).intersect(self.bounds);
        self.shut = !clip.is_some_and(|clip| self.painter.set_clip(clip));
    }

    fn fill(&mut self, rect: ui::Rect, corners: ui::Corners, with: ui::Rgba) {
        if self.shut {
            return;
        }
        let at = self.on_screen(rect);
        let page =
            (with.red, with.green, with.blue) == (PAGE_INK.red, PAGE_INK.green, PAGE_INK.blue);
        let with = if page { self.empty } else { with };
        if !page || !(self.page)(self.painter, at, corners.top_left) {
            self.painter
                .fill_rounded_rect(at, radii(corners), colour(with));
        }
    }

    fn stroke(&mut self, rect: ui::Rect, corners: ui::Corners, width: i32, with: ui::Rgba) {
        if !self.shut {
            let width = width.clamp(0, 255) as u8;
            self.painter.stroke_rounded_rect(
                self.on_screen(rect),
                radii(corners),
                width,
                colour(with),
            );
        }
    }

    fn mask(&mut self, rect: ui::Rect, coverage: &[u8], with: ui::Rgba) {
        let Ok(width) = usize::try_from(rect.width) else {
            return;
        };
        if self.shut || width == 0 {
            return;
        }
        let at = self.on_screen(rect);
        let ink = Color::rgb(with.red, with.green, with.blue);
        for (y, line) in (at.y..at.bottom()).zip(coverage.chunks_exact(width)) {
            for (x, cover) in (at.x..).zip(line) {
                let alpha = (u32::from(*cover) * u32::from(with.alpha) / 255) as u8;
                if alpha > 0 {
                    self.painter.blend_pixel(x, y, ink, alpha);
                }
            }
        }
    }

    fn text(&mut self, at: ui::Point, text: &str, font: Font, with: ui::Rgba) {
        if self.shut || with.alpha == 0 {
            return;
        }
        let high = height(font);
        let down = (self.line_height(font) - high) / 2;
        let at = Point::new(
            at.x.saturating_add(self.origin.x),
            at.y.saturating_add(self.origin.y + down),
        );
        let ground = self
            .painter
            .color_at(Point::new(at.x, at.y + high / 2))
            .unwrap_or(Color::rgb(255, 255, 255));
        let ink = over(with, ground);
        for by in 0..=i32::from(heavy(font)) {
            self.painter.text(
                self.letters.face(font),
                Point::new(at.x + by, at.y),
                text,
                high,
                ink,
            );
        }
    }

    fn image(&mut self, rect: ui::Rect, _corners: ui::Corners, image: ImageId, alpha: u8) -> bool {
        let Some((pixels, width, height)) = (self.pictures)(image) else {
            return false;
        };
        if !self.shut {
            self.painter
                .draw_rgba_scaled_alpha(self.on_screen(rect), pixels, width, height, alpha);
        }
        true
    }

    fn glass(&mut self, rect: ui::Rect, corners: ui::Corners, _tint: ui::Rgba) -> bool {
        if !self.shut {
            self.painter
                .frosted_rounded_rect(self.on_screen(rect), radii(corners), self.frost, 0);
        }
        true
    }
}

/// What stands where a web page will be.
fn placeholder(tab: &Tab, said: &'static str, theme: Theme) -> View {
    column(
        10,
        [
            text(&tab.title, 280, theme.ink).semibold().lines(1),
            text(&tab.address, 140, theme.muted).lines(1),
            words(said, 130, theme.muted),
        ],
    )
    .pad(60)
    .wide()
    .tall()
}

pub struct Search {
    pub model: Model,
    pub state: State,
    pub dark: bool,
    /// The room for the window's own buttons, in points.
    pub lights: i32,
    /// The page's picture is there; until then the tab's name and `said` are.
    pub page_shown: bool,
    pub said: &'static str,
    ui: Ui,
    letters: Letters,
    size: ui::Size,
    scale: ui::Scale,
    pointer: ui::Point,
    menu_at: ui::Point,
}

impl Search {
    /// None without the system's fonts.
    pub fn new(model: Model) -> Option<Self> {
        Some(Self {
            model,
            state: State::new(),
            dark: false,
            lights: 0,
            page_shown: false,
            said: "",
            ui: Ui::new(),
            letters: Letters::load()?,
            size: ui::Size::new(0, 0),
            scale: ui::Scale::new(1024),
            pointer: ui::Point::new(0, 0),
            menu_at: ui::Point::new(0, 0),
        })
    }

    /// The window's size in pixels, and 1024 for a scale of 100 %.
    pub fn resize(&mut self, width: i32, height: i32, scale: u32) {
        self.size = ui::Size::new(width, height);
        self.scale = ui::Scale::new(scale);
        self.lay_out();
    }

    /// Call it after every change to the model or the state.
    pub fn lay_out(&mut self) {
        let one = self.scale.px(1024).max(1);
        let points = |pixels: i32| (i64::from(pixels) * 1024 / i64::from(one)) as i32;
        let theme = Theme::new(self.dark);
        let (shown, said) = (self.page_shown, self.said);
        let page = |tab: &Tab| {
            if shown {
                empty().wide().tall().fill(PAGE_INK)
            } else {
                placeholder(tab, said, theme)
            }
        };
        let host = Host {
            width: points(self.size.width),
            height: points(self.size.height),
            lights: self.lights,
            page: &page,
            notes: &[],
            menu_at: ui::Point::new(points(self.menu_at.x), points(self.menu_at.y)),
        };
        let view = window(Cx::new(&self.model, &self.state, theme), &host);
        self.ui.lay_out(
            &view,
            ui::Rect::new(0, 0, self.size.width, self.size.height),
            self.scale,
            &self.letters,
        );
    }

    /// `event` counts from the window's corner. The interface has already done its own part of
    /// what comes back; the browser does the rest.
    pub fn send(&mut self, event: UiEvent) -> (Option<Action>, bool) {
        let mut slid = false;
        if let UiEvent::PointerMoved(at) | UiEvent::PointerPressed { position: at, .. } = event {
            self.pointer = at;
            slid = self.state.edge(self.points(at.x));
            if slid {
                self.lay_out();
            }
        }
        let answer = self.ui.event(event);
        if let Some(action) = &answer.action {
            if matches!(action, Action::Menu(_)) {
                self.menu_at = self.pointer;
            }
            self.state.apply(&mut self.model, action);
            // An address or a search is mostly replaced by the next one.
            if let Action::Field(field @ (Field::Address | Field::Find), Edit::Focus) = *action {
                self.state
                    .apply(&mut self.model, &Action::Field(field, Edit::All));
            }
        }
        if answer.redraw {
            self.lay_out();
        }
        (answer.action, answer.redraw || slid)
    }

    /// Changes `field` as its keys do, for shortcuts and pasting.
    pub fn edit(&mut self, field: Field, edit: Edit) -> Action {
        let action = Action::Field(field, edit);
        self.state.apply(&mut self.model, &action);
        self.lay_out();
        action
    }

    /// Where typed letters go.
    pub fn typing(&self) -> Option<Field> {
        self.ui.typing
    }

    /// Puts the caret into `field`, or nowhere.
    pub fn type_in(&mut self, field: Option<Field>) {
        self.ui.typing = field;
        self.state.focus = field;
        self.lay_out();
    }

    /// Pixels of the window as points.
    pub fn points(&self, pixels: i32) -> i32 {
        (i64::from(pixels) * 1024 / i64::from(self.scale.px(1024).max(1))) as i32
    }

    pub fn pixels(&self, points: i32) -> i32 {
        self.scale.px(points)
    }

    /// Moves the animations on. True while the next frame is needed too.
    pub fn tick(&mut self, ms: u32) -> bool {
        self.ui.tick(ms)
    }

    /// Where the web page goes now, from the window's corner; it glides with the sidebar.
    pub fn page(&self) -> Option<Rect> {
        self.ui
            .place_of(PAGE)
            .map(|at| Rect::new(at.x, at.y, at.width, at.height))
    }

    /// Where the bars, the news and the questions over the page are.
    pub fn over_page(&self) -> impl Iterator<Item = ui::Rect> {
        ["find", "toast"]
            .into_iter()
            .map(Key::new)
            .chain([Key::of("ask", Ask::Location as u64)])
            .filter_map(|key| self.ui.place_of(key))
    }

    pub fn paint(
        &self,
        painter: &mut Painter,
        origin: Point,
        frost: FrostStyle,
        pictures: &dyn Fn(ImageId) -> Option<Picture<'static>>,
        page: PageDrawer<'_>,
    ) {
        let before = painter.clip();
        let bounds = Rect::new(origin.x, origin.y, self.size.width, self.size.height);
        let Some(bounds) = bounds.intersect(before) else {
            return;
        };
        let letters = &self.letters;
        let mut screen = Screen {
            painter,
            letters,
            origin,
            bounds,
            frost,
            pictures,
            page,
            empty: Theme::new(self.dark).ground,
            shut: false,
        };
        self.ui.paint(&mut screen, ui::Rgba::hex(0x007aff));
        painter.set_clip(before);
    }
}
