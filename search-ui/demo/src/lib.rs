//! The interface alive in a web page. The fonts are the ones of this computer, so keep the result here.
#[path = "../../examples/support/mod.rs"]
#[allow(dead_code)]
mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use search_ui::action::Action;
use search_ui::canvas::{Canvas, Font, Measure, Weight};
use search_ui::geom::{Corners, Point, Rect, Rgba, Scale};
use search_ui::icon;
use search_ui::model::{Model, Tab};
use search_ui::parts::Cx;
use search_ui::state::State;
use search_ui::theme::Theme;
use search_ui::ui::{Button, Event, Key, Ui};
use search_ui::view::{Cursor, View, column, text};
use search_ui::window::{Host, window};

static FACES: [&[u8]; 5] = [
    include_bytes!("C:/Windows/Fonts/segoeui.ttf"),
    include_bytes!("C:/Windows/Fonts/seguisb.ttf"),
    include_bytes!("C:/Windows/Fonts/segoeuib.ttf"),
    include_bytes!("C:/Windows/Fonts/consola.ttf"),
    include_bytes!("C:/Windows/Fonts/seguisym.ttf"),
];

type Glyph = Rc<(fontdue::Metrics, Vec<u8>)>;

struct Fonts {
    faces: Vec<fontdue::Font>,
    glyphs: RefCell<HashMap<(usize, i32, char), Glyph>>,
}

impl Fonts {
    fn load() -> Self {
        let face = |bytes: &&[u8]| fontdue::Font::from_bytes(*bytes, Default::default()).expect("a font");
        Self { faces: FACES.iter().map(face).collect(), glyphs: RefCell::default() }
    }

    fn glyph(&self, font: Font, letter: char) -> Glyph {
        let face = match (font.mono, font.weight) {
            (true, _) => 3,
            (_, Weight::Regular) => 0,
            (_, Weight::Bold) => 2,
            _ => 1,
        };
        let face = if self.faces[face].lookup_glyph_index(letter) == 0 { 4 } else { face };
        let mut glyphs = self.glyphs.borrow_mut();
        if glyphs.len() > 20_000 {
            glyphs.clear();
        }
        let made = || Rc::new(self.faces[face].rasterize(letter, font.tenths as f32 / 10.0));
        glyphs.entry((face, font.tenths, letter)).or_insert_with(made).clone()
    }
}

impl Measure for Fonts {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        text.chars().map(|letter| self.glyph(font, letter).0.advance_width).sum::<f32>().ceil() as i32
    }
}

struct Screen<'a> {
    fonts: &'a Fonts,
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
    clip: Rect,
}

impl Screen<'_> {
    /// Blends one row from `from` to `to`, both already on the screen.
    fn run(&mut self, y: i32, from: i32, to: i32, colour: Rgba, cover: impl Fn(i32) -> u8) {
        if from >= to {
            return;
        }
        let start = (y * self.width + from) as usize * 4;
        let end = (y * self.width + to) as usize * 4;
        for (x, under) in (from..to).zip(self.pixels[start..end].chunks_exact_mut(4)) {
            let alpha = u32::from(colour.alpha) * u32::from(cover(x)) / 255;
            if alpha == 0 {
                continue;
            }
            for (under, over) in under.iter_mut().zip([colour.red, colour.green, colour.blue]) {
                *under = ((u32::from(*under) * (255 - alpha) + u32::from(over) * alpha + 127) / 255) as u8;
            }
        }
    }

    /// A row that is whole but for its two ends, `band` wide.
    fn ends(&mut self, y: i32, seen: Rect, rect: Rect, band: i32, colour: Rgba, cover: impl Fn(i32) -> u8) {
        let left = (rect.x + band).clamp(seen.x, seen.right());
        let right = (rect.right() - band).clamp(left, seen.right());
        self.run(y, seen.x, left, colour, &cover);
        self.whole(y, left, right, colour);
        self.run(y, right, seen.right(), colour, &cover);
    }

    /// `run` where every pixel is covered whole.
    fn whole(&mut self, y: i32, from: i32, to: i32, colour: Rgba) {
        if from >= to {
            return;
        }
        let at = |x: i32| (y * self.width + x) as usize * 4;
        let row = &mut self.pixels[at(from)..at(to)];
        let ink = [colour.red, colour.green, colour.blue];
        if colour.alpha == 255 {
            let ink = [ink[0], ink[1], ink[2], 255];
            row.chunks_exact_mut(4).for_each(|under| under.copy_from_slice(&ink));
            return;
        }
        let (alpha, left) = (u32::from(colour.alpha), 255 - u32::from(colour.alpha));
        let over = ink.map(|part| u32::from(part) * alpha + 127);
        for under in row.chunks_exact_mut(4) {
            for (under, over) in under.iter_mut().zip(over) {
                *under = ((u32::from(*under) * left + over) / 255) as u8;
            }
        }
    }

    fn seen(&self, rect: Rect) -> Rect {
        rect.intersect(self.clip).intersect(Rect::new(0, 0, self.width, self.height))
    }
}

fn widest(corners: Corners) -> i32 {
    corners.top_left.max(corners.top_right).max(corners.bottom_left).max(corners.bottom_right)
}

impl Measure for Screen<'_> {
    fn text_width(&self, text: &str, font: Font) -> i32 {
        self.fonts.text_width(text, font)
    }
}

impl Canvas for Screen<'_> {
    fn set_clip(&mut self, clip: Rect) {
        self.clip = clip;
    }

    fn fill(&mut self, rect: Rect, corners: Corners, colour: Rgba) {
        let (seen, round) = (self.seen(rect), widest(corners));
        for y in seen.y..seen.bottom() {
            if y >= rect.y + round && y < rect.bottom() - round {
                self.whole(y, seen.x, seen.right(), colour);
            } else {
                self.ends(y, seen, rect, round, colour, |x| icon::rounded(rect, corners, x, y));
            }
        }
    }

    fn stroke(&mut self, rect: Rect, corners: Corners, width: i32, colour: Rgba) {
        let seen = self.seen(rect);
        let inner = rect.inset(width);
        let round = corners.map(|by| (by - width).max(0));
        let band = widest(corners).max(width) + 1;
        for y in seen.y..seen.bottom() {
            let cover = |x| icon::rounded(rect, corners, x, y).saturating_sub(icon::rounded(inner, round, x, y));
            if y >= rect.y + band && y < rect.bottom() - band {
                let left = (rect.x + width).min(seen.right());
                self.run(y, seen.x, left, colour, cover);
                self.run(y, (rect.right() - width).max(seen.x).max(left), seen.right(), colour, cover);
            } else {
                let edge = y < rect.y + width || y >= rect.bottom() - width;
                if edge {
                    self.ends(y, seen, rect, band, colour, cover);
                } else {
                    let left = (rect.x + band).clamp(seen.x, seen.right());
                    let right = (rect.right() - band).clamp(left, seen.right());
                    self.run(y, seen.x, left, colour, cover);
                    self.run(y, right, seen.right(), colour, cover);
                }
            }
        }
    }

    fn mask(&mut self, rect: Rect, coverage: &[u8], colour: Rgba) {
        let seen = self.seen(rect);
        for y in seen.y..seen.bottom() {
            let line = ((y - rect.y) * rect.width) as usize;
            self.run(y, seen.x, seen.right(), colour, |x| {
                coverage.get(line + (x - rect.x) as usize).copied().unwrap_or(0)
            });
        }
    }

    fn text(&mut self, at: Point, text: &str, font: Font, colour: Rgba) {
        let size = font.tenths as f32 / 10.0;
        let base = at.y as f32 + self.line_height(font) as f32 / 2.0 + size * 0.36;
        let mut pen = at.x as f32;
        for letter in text.chars() {
            let glyph = self.fonts.glyph(font, letter);
            let (shape, bits) = &*glyph;
            let left = (pen + shape.xmin as f32).round() as i32;
            let top = (base - shape.ymin as f32 - shape.height as f32).round() as i32;
            self.mask(Rect::new(left, top, shape.width as i32, shape.height as i32), bits, colour);
            pen += shape.advance_width;
        }
    }
}

struct App {
    model: Model,
    state: State,
    ui: Ui,
    fonts: Fonts,
    pixels: Vec<u8>,
    size: (i32, i32),
    scale: Scale,
    dark: bool,
    pointer: Point,
    menu_at: Point,
}

fn page(tab: &Tab) -> View {
    let ink = Rgba::hex(0x888888);
    let words = "The web page goes here.";
    column(12, [text(&tab.title, 300, ink).medium(), text(&tab.address, 140, ink), text(words, 130, ink)])
        .pad(60)
        .wide()
        .tall()
}

impl App {
    fn lay_out(&mut self) {
        let one = i64::from(self.scale.px(1024).max(1));
        let points = |pixels: i32| (i64::from(pixels) * 1024 / one) as i32;
        let host = Host {
            width: points(self.size.0),
            height: points(self.size.1),
            lights: 0,
            page: &page,
            notes: &[],
            menu_at: Point::new(points(self.menu_at.x), points(self.menu_at.y)),
        };
        let view = window(Cx::new(&self.model, &self.state, Theme::new(self.dark)), &host);
        self.ui.lay_out(&view, Rect::new(0, 0, self.size.0, self.size.1), self.scale, &self.fonts);
    }

    fn send(&mut self, event: Event) {
        let answer = self.ui.event(event);
        if let Some(action) = &answer.action {
            if matches!(action, Action::Menu(_)) {
                self.menu_at = self.pointer;
            }
            self.state.apply(&mut self.model, action);
        }
        if answer.redraw {
            self.lay_out();
        }
    }
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App {
        model: support::full(),
        state: State::new(),
        ui: Ui::new(),
        fonts: Fonts::load(),
        pixels: Vec::new(),
        size: (0, 0),
        scale: Scale::new(1024),
        dark: false,
        pointer: Point::new(0, 0),
        menu_at: Point::new(0, 0),
    });
}

fn with<T>(act: impl FnOnce(&mut App) -> T) -> T {
    APP.with(|app| act(&mut app.borrow_mut()))
}

#[unsafe(no_mangle)]
pub extern "C" fn resize(width: i32, height: i32, scale: u32) {
    with(|app| {
        app.size = (width.clamp(1, 8192), height.clamp(1, 8192));
        app.scale = Scale::new(scale);
        app.pixels = vec![255; (app.size.0 * app.size.1 * 4) as usize];
        app.lay_out();
    });
}

/// 0 the full window, 1 the plain one; and whether it is dark.
#[unsafe(no_mangle)]
pub extern "C" fn start(plain: u32, dark: u32) {
    with(|app| {
        (app.model, app.state, app.ui) =
            (if plain == 1 { support::plain() } else { support::full() }, State::new(), Ui::new());
        app.dark = dark == 1;
        app.lay_out();
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn paint_dark(dark: u32) {
    with(|app| {
        app.dark = dark == 1;
        app.lay_out();
    });
}

/// 0 moved, 1 pressed, 2 let go, 3 pressed twice, 4 left.
#[unsafe(no_mangle)]
pub extern "C" fn pointer(what: u32, x: i32, y: i32, button: u32) {
    let position = Point::new(x, y);
    let button = [Button::Primary, Button::Middle, Button::Secondary].get(button as usize).copied();
    let button = button.unwrap_or(Button::Primary);
    with(|app| {
        app.pointer = position;
        let points = i64::from(x) * 1024 / i64::from(app.scale.px(1024).max(1));
        if app.state.edge(if what == 4 { i32::MAX } else { points as i32 }) {
            app.lay_out();
        }
        app.send(match what {
            0 => Event::PointerMoved(position),
            1 => Event::PointerPressed { position, button },
            2 => Event::PointerReleased { position, button },
            3 => Event::DoublePressed(position),
            _ => Event::PointerLeft,
        });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn scroll(x: i32, y: i32, across: i32, down: i32) {
    with(|app| app.send(Event::Scrolled { position: Point::new(x, y), by: Point::new(across, down) }));
}

/// Under 32 the keys without a letter, from there on the letter itself.
#[unsafe(no_mangle)]
pub extern "C" fn key(code: u32) {
    let key = match code {
        1 => Key::Enter,
        2 => Key::Tab,
        3 => Key::BackTab,
        4 => Key::Escape,
        5 => Key::Backspace,
        32 => Key::Space,
        _ => match char::from_u32(code) {
            Some(letter) if code > 32 => Key::Char(letter),
            _ => return,
        },
    };
    with(|app| app.send(Event::Key(key)));
}

#[unsafe(no_mangle)]
pub extern "C" fn fold() {
    with(|app| {
        app.state.apply(&mut app.model, &Action::Run("view.fold"));
        app.lay_out();
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn tick(ms: u32) -> u32 {
    with(|app| u32::from(app.ui.tick(ms.min(64))))
}

#[unsafe(no_mangle)]
pub extern "C" fn hand() -> u32 {
    with(|app| match app.ui.cursor() {
        Cursor::Arrow => 0,
        Cursor::Text => 1,
        Cursor::ResizeAcross => 2,
        _ => 3,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn paint() -> *const u8 {
    with(|app| {
        let (width, height) = app.size;
        let clip = Rect::new(0, 0, width, height);
        let mut screen = Screen { fonts: &app.fonts, pixels: &mut app.pixels, width, height, clip };
        app.ui.paint(&mut screen, Rgba::hex(0x007aff));
        app.pixels.as_ptr()
    })
}
