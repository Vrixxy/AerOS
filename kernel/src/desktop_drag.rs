//! Dragging in Files: a box pulled out over empty space picks items, and
//! items that are held go into whatever they are let go over (a folder, a
//! place in the sidebar, the folder above, the desktop or the Trash).

use super::*;

/// How far the pointer goes before a press becomes a drag.
const SLOP: i32 = 4;
/// Near the top and bottom edge of the list a drag scrolls it.
const EDGE: i32 = 16;
const SCROLL_EVERY_NS: u64 = 110_000_000;
/// Only once the pointer stays there: crossing the edge is no reason to.
const SCROLL_AFTER_NS: u64 = 300_000_000;

#[derive(Clone)]
pub(super) struct FilesDrag {
    /// Where the button went down, in the scrolled list.
    start: Point,
    /// The pointer, in the window.
    at: Point,
    moved: bool,
    /// The item that is held; without one a box is pulled out.
    item: Option<usize>,
    /// The item was one of several picked ones: a plain click leaves only it.
    of_group: bool,
    /// What was picked before the box began.
    before: Arc<Vec<bool>>,
    sources: Arc<Vec<String>>,
    onto: Option<Onto>,
    scrolled_ns: u64,
    /// Since when the pointer is at an edge (0: it isn't).
    edge_ns: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Onto {
    Trash,
    Item(usize),
    Place(FilesPlace),
    Above,
    Desktop(Point),
}

impl DesktopState {
    /// A press in the list of Files: picks what is there and holds it, or
    /// begins a box.
    pub(super) fn files_press(&mut self, point: Point) -> DesktopAction {
        let add = CTRL_HELD.load(Ordering::Relaxed) || SHIFT_HELD.load(Ordering::Relaxed);
        let item = self.files_item_at(point);
        let of_group = !add
            && item
                .and_then(|index| self.files_entries.get(index))
                .is_some_and(|row| row.picked);
        let folder = self.files_path;
        let mut action = DesktopAction::Redraw;
        match item {
            Some(_) if of_group => {}
            Some(index) => action = self.files_click_item(index),
            None if add => {}
            None => {
                self.files_pick_none();
                self.files_selected = usize::MAX;
                self.files_status.clear();
            }
        }
        // The click may have opened a folder.
        if self.app == DesktopApp::Files && self.files_path.as_str() == folder.as_str() {
            self.files_drag = Some(FilesDrag {
                start: Point::new(point.x, point.y + self.files_scroll.0),
                at: point,
                moved: false,
                item,
                of_group,
                before: Arc::new(self.files_entries.iter().map(|row| row.picked).collect()),
                sources: Arc::default(),
                onto: None,
                scrolled_ns: 0,
                edge_ns: 0,
            });
        }
        action
    }

    /// Follows the pointer; true when something looks different.
    pub(super) fn files_drag_to(&mut self, point: Point, now: u64) -> bool {
        let Some(mut drag) = self.files_drag.take() else {
            return false;
        };
        if self.app != DesktopApp::Files
            || self.overlay != Overlay::None
            || self.files_mode != FilesMode::Browsing
        {
            return true;
        }
        let grid = files_layout(window_base_rect(DesktopApp::Files)).grid;
        let mut changed = drag.at != point;
        drag.at = point;
        let here = Point::new(point.x, point.y + self.files_scroll.0);
        if !drag.moved {
            let far = (here.x - drag.start.x)
                .abs()
                .max((here.y - drag.start.y).abs());
            if far < SLOP {
                self.files_drag = Some(drag);
                return false;
            }
            drag.moved = true;
            self.files_click_at_ns = 0;
            if drag.item.is_some() {
                drag.sources = self.files_picked_paths();
            }
        }
        let (content, view) = self.files_extent();
        let inside = grid.contains(point) || drag.item.is_none();
        let notches = if point.y < grid.y + EDGE {
            -1
        } else {
            i32::from(point.y >= grid.bottom() - EDGE)
        };
        if !inside || notches == 0 {
            drag.edge_ns = 0;
        } else if drag.edge_ns == 0 {
            drag.edge_ns = now.max(1);
        } else if now.saturating_sub(drag.edge_ns) >= SCROLL_AFTER_NS
            && now.saturating_sub(drag.scrolled_ns) >= SCROLL_EVERY_NS
        {
            let before = self.files_scroll.0;
            self.files_scroll.wheel(notches, content, view);
            drag.scrolled_ns = now;
            changed |= self.files_scroll.0 != before;
        }
        if drag.item.is_some() {
            let onto = self.files_onto(&drag);
            changed |= onto != drag.onto;
            drag.onto = onto;
        } else if changed {
            self.files_pick_boxed(&drag, grid);
        }
        self.files_drag = Some(drag);
        changed
    }

    /// The button is let go.
    pub(super) fn files_drop(&mut self) {
        let Some(drag) = self.files_drag.take() else {
            return;
        };
        match drag.item {
            Some(index) if !drag.moved && drag.of_group => {
                self.files_click_item(index);
            }
            Some(_) if !drag.moved => {}
            Some(_) => {
                // The list may have changed since the pointer last moved.
                let Some(onto) = self.files_onto(&drag) else {
                    return;
                };
                if onto == Onto::Trash {
                    self.files_trash(&drag.sources);
                } else if let Some(into) = self.files_onto_path(onto) {
                    let cut = moves(&drag.sources, into.as_str());
                    self.files_put(&drag.sources, into.as_str(), cut);
                }
            }
            None if self.files_picked_count() == 1 => {
                // One item boxed: it is the selection, as if clicked.
                let one = self.files_entries.iter().position(|row| row.picked);
                self.files_pick_none();
                self.files_selected = one.unwrap_or(usize::MAX);
                self.files_anchor = one.unwrap_or(0);
            }
            None => {}
        }
    }

    fn files_picked_paths(&self) -> Arc<Vec<String>> {
        Arc::new(
            self.files_picked()
                .iter()
                .map(|row| String::from(self.files_child_path(row.name_str()).as_str()))
                .collect(),
        )
    }

    fn files_pick_boxed(&mut self, drag: &FilesDrag, grid: Rect) {
        let end = Point::new(drag.at.x, drag.at.y + self.files_scroll.0);
        let area = between(drag.start, end);
        for (index, row) in Arc::make_mut(&mut self.files_entries)
            .iter_mut()
            .enumerate()
        {
            row.picked = drag.before.get(index).copied().unwrap_or(false)
                || files_cell(grid, index).intersect(area).is_some();
        }
        self.files_selected = usize::MAX;
    }

    /// What the held items would go into if they were let go now.
    fn files_onto(&self, drag: &FilesDrag) -> Option<Onto> {
        let point = drag.at;
        let window = window_base_rect(DesktopApp::Files);
        let parts = files_layout(window);
        let onto = if dock_trash_at(point) {
            return Some(Onto::Trash);
        } else if let Some(index) = self.files_item_at(point) {
            Onto::Item(index)
        } else if parts.back.contains(point) {
            Onto::Above
        } else if window.contains(point) {
            files_sidebar_rows(window)
                .into_iter()
                .find(|(row, place)| row.contains(point) && files_place_shown(self, *place))
                .map(|(_, place)| Onto::Place(place))?
        } else {
            let covered = self
                .behind
                .iter()
                .any(|app| *app != DesktopApp::None && window_base_rect(*app).contains(point));
            if covered || point.y >= DESK_BOTTOM {
                return None;
            }
            Onto::Desktop(point)
        };
        let into = self.files_onto_path(onto)?;
        let into = into.as_str().trim_end_matches('/');
        // Not into itself, and not to where it already is.
        let goes = drag.sources.iter().all(|source| {
            let parent = source.rsplit_once('/').map_or("", |(parent, _)| parent);
            source != into && parent != into
        });
        goes.then_some(onto)
    }

    fn files_onto_path(&self, onto: Onto) -> Option<shell::Text<256>> {
        let path_of = |path: &str| {
            let mut text = shell::Text::new();
            (path.starts_with('/') && text.push_str_checked(path)).then_some(text)
        };
        match onto {
            Onto::Trash => None,
            Onto::Item(index) => {
                let row = self.files_entries.get(index).filter(|row| row.is_dir)?;
                Some(self.files_child_path(row.name_str()))
            }
            Onto::Above => {
                let (parent, _) = self
                    .files_path
                    .as_str()
                    .trim_end_matches('/')
                    .rsplit_once('/')?;
                path_of(parent)
            }
            Onto::Place(FilesPlace::Recent(slot)) => path_of(self.files_recent.get(slot)?.as_str()),
            // Lists of drives, not folders to keep things in.
            Onto::Place(FilesPlace::Computer | FilesPlace::Drive) => None,
            Onto::Place(place) => path_of(files_place_path(place)),
            Onto::Desktop(point) => path_of(icons::get().place_at(point).as_str()),
        }
    }

    /// Whether the held items are over `onto` (it is lit then).
    pub(super) fn files_over(&self, onto: Onto) -> bool {
        self.files_drag.as_ref().and_then(|drag| drag.onto) == Some(onto)
    }

    /// The box being pulled out, where the list is scrolled to `scroll`.
    pub(super) fn files_box(&self) -> Option<Rect> {
        let drag = self.files_drag.as_ref()?;
        let start = Point::new(drag.start.x, drag.start.y - self.files_scroll.0);
        (drag.moved && drag.item.is_none()).then(|| between(start, drag.at))
    }
}

/// Items move within a drive and are copied to another one, or with Ctrl.
fn moves(sources: &[String], into: &str) -> bool {
    !CTRL_HELD.load(Ordering::Relaxed)
        && sources
            .iter()
            .all(|source| vfs::same_volume(source.as_str(), into))
}

fn between(a: Point, b: Point) -> Rect {
    Rect::new(
        a.x.min(b.x),
        a.y.min(b.y),
        (a.x - b.x).abs().max(1),
        (a.y - b.y).abs().max(1),
    )
}

/// What is held, beside the pointer: an icon with a line that says what
/// letting go does.
pub(super) fn draw_held(
    painter: &mut Painter<'_>,
    layout: Layout,
    ui_font: RasterFont,
    state: &DesktopState,
) {
    let Some(drag) = state
        .files_drag
        .as_ref()
        .filter(|drag| drag.moved && !drag.sources.is_empty())
    else {
        return;
    };
    let mut line: shell::Text<96> = shell::Text::new();
    let into = drag.onto.and_then(|onto| state.files_onto_path(onto));
    let _ = match (&drag.onto, &into) {
        (Some(Onto::Trash), _) => line.write_str("Move to Trash"),
        (Some(_), Some(into)) => {
            let verb = if moves(&drag.sources, into.as_str()) {
                "Move"
            } else {
                "Copy"
            };
            let name = into.as_str().trim_end_matches('/');
            let name = name.rsplit_once('/').map_or(name, |(_, name)| name);
            let name = if name.eq_ignore_ascii_case("home") {
                "Home"
            } else {
                name
            };
            write!(line, "{verb} to {name}")
        }
        _ => match drag.sources.as_slice() {
            [one] => line.write_str(one.rsplit_once('/').map_or(one, |(_, name)| name)),
            some => write!(line, "{} items", some.len()),
        },
    };
    let height = layout.scale.logical(11);
    let mut room = [0u8; 96];
    let label = fit_label(
        ui_font,
        line.as_str(),
        height,
        layout.scale.logical(150),
        &mut room,
    );
    let pointer = layout.point(drag.at);
    let gap = layout.scale.logical(8);
    let tall = layout.scale.logical(24);
    let icon = layout.scale.logical(14);
    let wide = ui_font.text_width(label, height) + icon + gap * 3;
    let edge = layout.point(Point::new(DESIGN_WIDTH, 0)).x - wide - gap;
    let card = Rect::new((pointer.x + gap * 2).min(edge), pointer.y + gap, wide, tall);
    let radii = CornerRadii::all(tall / 2);
    let lit = drag.onto.is_some();
    painter.fill_rounded_rect(
        card,
        radii,
        if lit {
            Rgba::new(0, 122, 214, 238)
        } else {
            Rgba::new(28, 28, 32, 232)
        },
    );
    painter.stroke_rounded_rect(card, radii, 1, Rgba::new(255, 255, 255, 60));
    let folder = state.files_entries.iter().any(|row| {
        row.is_dir
            && drag.sources.first().is_some_and(|path| {
                path.rsplit_once('/').map(|(_, name)| name) == Some(row.name_str())
            })
    });
    let spot = Rect::new(card.x + gap, card.y + (tall - icon) / 2, icon, icon);
    if folder {
        painter.draw_rgba_scaled(spot, desktop_icon(25), DESKTOP_ICON_SIZE, DESKTOP_ICON_SIZE);
    } else {
        let name = drag.sources.first().map_or("", |path| path.as_str());
        let colour = opener::tag_of(name).map_or(Rgba::opaque(235, 235, 235), |(_, colour)| colour);
        let page = Rect::new(spot.x + icon / 6, spot.y, icon * 2 / 3, icon);
        let radii = CornerRadii::all((icon / 8).max(1));
        painter.fill_rounded_rect(page, radii, colour);
        painter.stroke_rounded_rect(page, radii, 1, Rgba::new(255, 255, 255, 160));
    }
    painter.text(
        ui_font,
        Point::new(spot.right() + gap, card.y + (tall - height) / 2),
        label,
        height,
        Color::rgb(255, 255, 255),
    );
}

/// A box picks what it touches; a held item goes into the folder it is let
/// go over, nothing goes into itself, and a click on one of several items
/// leaves only that one.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    const FOLDER: &str = "/tmp/FDRAG";
    let inside = |path: &str| -> shell::Text<256> {
        let mut text = shell::Text::new();
        let _ = write!(text, "{FOLDER}{path}");
        text
    };
    let there = |path: &str| vfs::metadata(inside(path).as_str()).is_ok();
    let _ = vfs::create_directory(FOLDER, 0o777);
    let _ = vfs::create_directory(inside("/A").as_str(), 0o777);
    for name in ["/b.txt", "/c.txt", "/d.txt"] {
        let _ = save_whole(inside(name).as_str(), b"held");
    }
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.app = DesktopApp::Files;
    state.files_path = inside("");
    state.files_reload();
    let grid = files_layout(window_base_rect(DesktopApp::Files)).grid;
    let middle = |index: usize| {
        let cell = files_cell(grid, index);
        Point::new(cell.x + cell.width / 2, cell.y + cell.height / 2)
    };
    let names = |state: &DesktopState| -> Vec<String> {
        state
            .files_entries
            .iter()
            .filter(|row| row.picked)
            .map(|row| String::from(row.name_str()))
            .collect()
    };

    // A box from the empty space below the row up over b and c.
    let below = Point::new(middle(1).x, grid.y + files_pitch(grid).1 + 20);
    state.files_press(below);
    state.files_drag_to(Point::new(middle(2).x, middle(2).y), 1);
    let mut boxed = names(&state) == ["b.txt", "c.txt"] && state.files_box().is_some();
    state.files_drop();
    boxed &= names(&state) == ["b.txt", "c.txt"] && state.files_drag.is_none();

    // The two of them held over the folder, then over themselves.
    state.files_press(middle(1));
    let held = names(&state).len() == 2;
    state.files_drag_to(middle(3), 2);
    let mut target = state.files_drag.is_some() && !state.files_over(Onto::Item(3));
    state.files_drag_to(middle(0), 3);
    target &= state.files_over(Onto::Item(0));
    state.files_drop();
    let moved = there("/A/b.txt") && there("/A/c.txt") && !there("/b.txt") && !there("/c.txt");

    // A folder isn't put into itself, and a short press only selects.
    state.files_press(middle(0));
    state.files_drag_to(Point::new(middle(0).x + 9, middle(0).y), 4);
    let mut kept = !state.files_over(Onto::Item(0));
    state.files_drop();
    kept &= there("/A/b.txt");
    // Held over the dock's Trash, d.txt would go there.
    state.files_press(middle(1));
    let bin = dock_icon_rect(DOCK_TRASH);
    state.files_drag_to(Point::new(bin.x + bin.width / 2, bin.y + bin.height / 2), 5);
    target &= state.files_over(Onto::Trash) && over_trash(&state);
    state.files_drag = None;
    state.files_pick_all();
    state.files_press(middle(1));
    state.files_drop();
    let click = state.files_picked_count() == 0 && state.files_selected == 1;

    // Outside the window lies the desktop, a folder of its own.
    let bare = Onto::Desktop(Point::new(DESIGN_WIDTH - 2, 32));
    let desktop = state
        .files_onto_path(bare)
        .is_some_and(|path| path.as_str() == icons::folder());

    for path in ["/A/b.txt", "/A/c.txt", "/d.txt"] {
        let _ = vfs::remove(inside(path).as_str(), false);
    }
    let _ = vfs::remove(inside("/A").as_str(), true);
    let _ = vfs::remove(FOLDER, true);
    let target = target && held && desktop;
    let verified = boxed && target && moved && kept && click;
    crate::serial::format(format_args!(
        "AEROS_FILES_DRAG boxed={boxed} target={target} moved={moved} kept={kept} click={click} verified={verified}\n"
    ));
    verified
}
