//! The task manager: what is open, with a button to close it, what AerOS's
//! own programs use, and how busy the computer is. Opened from the power menu.

use super::switcher::SwitchItem;
use super::*;

const CARD: Rect = Rect::new(146, 40, 460, 340);
const BAR_Y: i32 = 58;
const LIST_Y: i32 = 112;
const ROW: i32 = 30;
const ROWS: usize = 6;
const DONE: Rect = Rect::new(CARD.x + CARD.width - 120, CARD.y + CARD.height - 46, 96, 32);
/// How often the numbers are measured again.
const REFRESH_NS: u64 = 1_000_000_000;
const INK: Color = Color::rgb(245, 245, 247);
const SOFT: Color = Color::rgb(150, 152, 158);

#[derive(Clone, Copy)]
enum Row {
    Open(SwitchItem),
    /// A program of AerOS's own: its number, memory pages and running time.
    Program(u64, u64, u64),
}

#[derive(Clone, Copy)]
pub(super) struct TaskCard {
    rows: [Option<Row>; ROWS],
    more: usize,
    cpu_permille: u32,
    memory: (u64, u64),
    read_ns: u64,
    focus: u8,
}

fn row_rect(index: usize) -> Rect {
    Rect::new(
        CARD.x + 24,
        CARD.y + LIST_Y + index as i32 * ROW,
        CARD.width - 48,
        ROW - 4,
    )
}

fn close_rect(index: usize) -> Rect {
    let row = row_rect(index);
    Rect::new(row.right() - 62, row.y + 2, 60, row.height - 4)
}

impl DesktopState {
    pub(super) fn open_tasks(&mut self, now: u64) {
        let mut card = TaskCard {
            rows: [None; ROWS],
            more: 0,
            cpu_permille: 0,
            memory: (0, 0),
            read_ns: 0,
            focus: 0,
        };
        self.read_tasks(&mut card, now);
        self.tasks = Some(card);
        serial::line("AEROS_TASKS_OPEN");
    }

    fn read_tasks(&self, card: &mut TaskCard, now: u64) {
        let (items, count) = self.switch_list();
        let mut programs = [None; ROWS];
        let mut running = 0;
        crate::scheduler::list_tasks(|task| {
            if let Some(slot) = programs.get_mut(running) {
                *slot = Some(Row::Program(task.id, task.resident_pages, task.cpu_ms));
            }
            running += 1;
        });
        card.rows = [None; ROWS];
        let rows = items
            .iter()
            .take(count)
            .map(|item| Row::Open(*item))
            .chain(programs.into_iter().flatten());
        for (slot, row) in card.rows.iter_mut().zip(rows) {
            *slot = Some(row);
        }
        let last = card.rows.iter().flatten().count().saturating_sub(1);
        card.focus = card.focus.min(last as u8);
        card.more = (count + running).saturating_sub(ROWS);
        let measured = crate::sysmon::snapshot();
        card.cpu_permille = measured.cpu_permille.min(1_000);
        card.memory = (measured.memory_used, measured.memory_total);
        card.read_ns = now;
    }

    /// Measures again once a second while the card is open.
    pub(super) fn tasks_tick(&mut self, now: u64) -> bool {
        let Some(mut card) = self.tasks else {
            return false;
        };
        if now.saturating_sub(card.read_ns) < REFRESH_NS {
            return false;
        }
        self.read_tasks(&mut card, now);
        self.tasks = Some(card);
        true
    }

    fn close_task(&mut self, index: usize, now: u64) {
        let Some(Some(Row::Open(item))) = self.tasks.and_then(|card| card.rows.get(index).copied())
        else {
            return;
        };
        self.close_item(item);
        serial::line("AEROS_TASK_CLOSED");
        if let Some(mut card) = self.tasks {
            self.read_tasks(&mut card, now);
            self.tasks = Some(card);
        }
    }

    pub(super) fn tasks_key(&mut self, key: DesktopKey, now: u64) -> Option<DesktopAction> {
        let card = self.tasks.as_mut()?;
        let last = card.rows.iter().flatten().count().saturating_sub(1) as u8;
        match key {
            DesktopKey::Escape => self.tasks = None,
            DesktopKey::Down | DesktopKey::Tab => {
                card.focus = if card.focus >= last {
                    0
                } else {
                    card.focus + 1
                };
            }
            DesktopKey::Up => {
                card.focus = if card.focus == 0 {
                    last
                } else {
                    card.focus - 1
                };
            }
            DesktopKey::Delete | DesktopKey::Activate => {
                let index = card.focus as usize;
                self.close_task(index, now);
            }
            _ => {}
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn tasks_click(&mut self, point: Point, now: u64) -> Option<DesktopAction> {
        self.tasks.as_ref()?;
        if DONE.contains(point) || !CARD.contains(point) {
            self.tasks = None;
        } else if let Some(index) = (0..ROWS).find(|&index| close_rect(index).contains(point)) {
            self.close_task(index, now);
        }
        Some(DesktopAction::Redraw)
    }
}

pub(super) fn draw_tasks(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
) {
    let Some(card) = state.tasks.as_ref() else {
        return;
    };
    flow::draw_sheet(painter, layout, CARD);
    let left = |painter: &mut Painter<'_>, area: Rect, text: &str, size: i32, color: Color| {
        let area = layout.rect(area);
        let size = layout.scale.logical(size);
        let shown = fitted_text(font, text, size, area.width);
        let at = Point::new(area.x, area.y + (area.height - size) / 2);
        painter.text(font, at, shown.as_str(), size, color);
    };
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x, CARD.y + 18, CARD.width, 28),
        "Task manager",
        19,
        INK,
    );
    let (used, total) = card.memory;
    let memory_permille = (used * 1_000).checked_div(total).unwrap_or(0) as u32;
    let gib = |bytes: u64| (bytes >> 20) * 10 / 1_024;
    let mut memory: shell::Text<48> = shell::Text::new();
    let _ = write!(
        memory,
        "Memory  {}.{} of {}.{} GB",
        gib(used) / 10,
        gib(used) % 10,
        gib(total) / 10,
        gib(total) % 10
    );
    let mut processor: shell::Text<48> = shell::Text::new();
    let _ = write!(processor, "Desktop processor  {}%", card.cpu_permille / 10);
    let half = (CARD.width - 48 - 20) / 2;
    for (index, (label, permille)) in [
        (processor.as_str(), card.cpu_permille),
        (memory.as_str(), memory_permille),
    ]
    .iter()
    .enumerate()
    {
        let x = CARD.x + 24 + index as i32 * (half + 20);
        left(
            painter,
            Rect::new(x, CARD.y + BAR_Y, half, 16),
            label,
            11,
            SOFT,
        );
        let track = Rect::new(x, CARD.y + BAR_Y + 22, half, 6);
        let round = layout.radii(CornerRadii::all(3));
        painter.fill_rounded_rect(layout.rect(track), round, Rgba::new(255, 255, 255, 36));
        let filled = (track.width * (*permille).min(1_000) as i32 / 1_000).max(6);
        painter.fill_rounded_rect(
            layout.rect(Rect::new(track.x, track.y, filled, track.height)),
            round,
            Rgba::new(46, 120, 232, 255),
        );
    }
    if card.rows.iter().all(Option::is_none) {
        centered_text(
            painter,
            layout,
            font,
            row_rect(1),
            "Nothing is open",
            13,
            SOFT,
        );
    }
    for (index, row) in card.rows.iter().enumerate() {
        let Some(row) = row else { continue };
        let area = row_rect(index);
        if card.focus as usize == index {
            painter.fill_rounded_rect(
                layout.rect(area),
                layout.radii(CornerRadii::all(10)),
                Rgba::new(255, 255, 255, 18),
            );
        }
        let name = Rect::new(area.x + 10, area.y, 220, area.height);
        let detail = Rect::new(area.x + 236, area.y, 108, area.height);
        match row {
            Row::Open(item) => {
                state.with_item_name(*item, |text| left(painter, name, text, 13, INK));
                let kind = match item {
                    SwitchItem::App(_) => "AerOS app",
                    SwitchItem::Linux(_) => "Linux app",
                };
                left(painter, detail, kind, 11, SOFT);
                flow::draw_sheet_button(painter, layout, font, close_rect(index), "Close", false);
            }
            Row::Program(id, pages, cpu_ms) => {
                let mut text: shell::Text<48> = shell::Text::new();
                let _ = write!(text, "Program {id}");
                left(painter, name, text.as_str(), 13, INK);
                let mut text: shell::Text<48> = shell::Text::new();
                let _ = write!(text, "{} MB, {} s", pages / 256, cpu_ms / 1_000);
                left(painter, detail, text.as_str(), 11, SOFT);
            }
        }
    }
    if card.more > 0 {
        let mut text: shell::Text<48> = shell::Text::new();
        let _ = write!(text, "and {} more", card.more);
        let y = CARD.y + CARD.height - 46;
        left(
            painter,
            Rect::new(CARD.x + 34, y, 200, 32),
            text.as_str(),
            11,
            SOFT,
        );
    }
    flow::draw_sheet_button(painter, layout, font, DONE, "Done", false);
}
