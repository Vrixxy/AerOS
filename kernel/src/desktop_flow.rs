use super::*;

pub(super) const CARD: Rect = Rect::new(126, 18, 500, 408);
pub(super) const BACK: Rect = Rect::new(144, 38, 103, 42);
pub(super) const NEXT: Rect = Rect::new(511, 38, 103, 42);
/// The show/hide-password eye inside the password field.
pub(super) const EYE: Rect = Rect::new(478, 214, 32, 30);
/// The name and password steps (Figma files 16 and 17): a bordered card
/// holding the question and a white pill with a black cursor bar.
const CREDENTIALS_CARD: Rect = Rect::new(202, 98, 390, 278);
const CREDENTIALS_FIELD: Rect = Rect::new(281, 196, 237, 66);
/// "Forgot password?" under the sign-in pill, and its confirmation card.
pub(super) const RESET_LINK: Rect = Rect::new(276, 399, 200, 19);
const RESET_CARD: Rect = Rect::new(206, 112, 340, 230);

pub(super) const fn reset_card() -> Rect {
    RESET_CARD
}
pub(super) const RESET_CANCEL: Rect = Rect::new(226, 276, 140, 44);
pub(super) const RESET_OK: Rect = Rect::new(386, 276, 140, 44);
const INK: Color = Color::rgb(245, 245, 247);
const INK_SOFT: Color = Color::rgb(150, 152, 158);
/// Figma setup: #111 card and panels with a faint white hairline.
const PANEL: Rgba = Rgba::new(21, 21, 21, 255);
const HAIRLINE: Rgba = Rgba::new(255, 255, 255, 46);
pub(super) const WELCOME_NS: u64 = 3_600_000_000;
const SLIDE_NS: u64 = 420_000_000;
const KB_SCROLL_NS: u64 = 280_000_000;
pub(super) const KB_ROW_PITCH: i32 = 52;
pub(super) const KB_ROW_HEIGHT: i32 = 44;
pub(super) const KB_VISIBLE: i32 = 4;
pub(super) const KB_LIST: Rect = Rect::new(216, 178, 320, KB_ROW_PITCH * KB_VISIBLE);
pub(super) const KB_SEARCH_MAX: usize = 12;

pub(super) const LANGUAGE_ENGLISH: Rect = Rect::new(226, 156, 300, 54);

pub(super) fn shift_layout_x(layout: Layout, logical_dx: i32) -> Layout {
    let mut shifted = layout;
    shifted.offset.x = shifted
        .offset
        .x
        .saturating_add(layout.scale.logical(logical_dx));
    shifted
}

fn light_pill(painter: &mut Painter<'_>, layout: Layout, bounds: Rect, tint: Rgba) {
    let radii = layout.radii(CornerRadii::all(bounds.height / 2));
    painter.fill_rounded_rect(layout.rect(bounds), radii, tint);
    painter.stroke_rounded_rect(layout.rect(bounds), radii, 1, Rgba::new(255, 255, 255, 120));
}

fn field_pill(painter: &mut Painter<'_>, layout: Layout, bounds: Rect) {
    light_pill(painter, layout, bounds, Rgba::new(14, 14, 14, 255));
}

fn caret_on(now: u64) -> bool {
    (now / 520_000_000).is_multiple_of(2)
}

fn field_text(bytes: &[u8], masked: bool, now: u64) -> ClockBuffer {
    let mut result = ClockBuffer::new();
    if masked {
        for _ in 0..bytes.len().min(MAX_NAME) {
            let _ = result.write_str("*");
        }
    } else {
        let _ = result.write_str(core::str::from_utf8(bytes).unwrap_or(""));
    }
    let _ = result.write_str(if caret_on(now) { "_" } else { " " });
    result
}

/// How far (logical px) the current step's content still has to slide in
/// from the right; overshoots slightly and settles.
fn slide_in(state: &DesktopState, now: u64) -> i32 {
    let progress = progress_of(now, state.screen_transition_at_ns, SLIDE_NS);
    let eased = ease_out_back_milli(progress);
    (1000 - eased) * 110 / 1000
}

fn chrome(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    heading: &str,
    back: bool,
    next: &str,
) {
    let button = |painter: &mut Painter<'_>, bounds: Rect, label: &str, index: usize| {
        field_pill(painter, layout, bounds);
        hover_glow(painter, layout, 8, index, bounds, bounds.height / 2, 34);
        centered_text(painter, layout, font, bounds, label, 14, INK);
    };
    if back {
        button(painter, BACK, "Back", 0);
    }
    if !next.is_empty() {
        button(painter, NEXT, next, 1);
    }
    centered_text(
        painter,
        layout,
        font,
        Rect::new(
            BACK.right() + 6,
            BACK.y,
            NEXT.x - BACK.right() - 12,
            BACK.height,
        ),
        heading,
        17,
        INK,
    );
}

fn hint(painter: &mut Painter<'_>, layout: Layout, font: RasterFont, value: &str, alpha: i32) {
    let tone = mix_color(Color::rgb(168, 176, 184), INK_SOFT, alpha.clamp(0, 1000));
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x, 396, CARD.width, 22),
        value,
        12,
        tone,
    );
}

fn breathe(now: u64) -> i32 {
    600 + wave_milli(now / 4_000_000) * 400 / 1000
}

pub(super) fn draw_language(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) -> bool {
    let layout = shift_layout_x(layout, slide_in(state, now));
    chrome(painter, layout, font, "Select your language", false, "Next");
    let glow = breathe(now);
    field_pill(painter, layout, LANGUAGE_ENGLISH);
    painter.stroke_rounded_rect(
        layout.rect(LANGUAGE_ENGLISH.expand(3)),
        layout.radii(CornerRadii::all(LANGUAGE_ENGLISH.height / 2 + 3)),
        2,
        Rgba::new(46, 120, 232, (90 + glow * 120 / 1000) as u8),
    );
    centered_text(painter, layout, font, LANGUAGE_ENGLISH, "English", 17, INK);
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x, 232, CARD.width, 24),
        "More languages coming soon",
        13,
        INK_SOFT,
    );
    hint(painter, layout, font, "Press Enter to continue", glow);
    true
}

pub(super) fn keyboard_matches(state: &DesktopState, out: &mut [usize; 16]) -> usize {
    let needle = &state.kb_search[..state.kb_search_len];
    let mut count = 0;
    for index in 0..crate::keymap::layout_count().min(16) {
        let name = crate::keymap::layout_name(index).as_bytes();
        let matches = needle.is_empty()
            || name
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle));
        if matches {
            out[count] = index;
            count += 1;
        }
    }
    count
}

/// The list's scroll position in thousandths of a row, animated.
pub(super) fn keyboard_scroll_milli(state: &DesktopState, now: u64) -> i32 {
    let target = state.kb_scroll_target * 1000;
    let t = ease_out_milli(progress_of(now, state.kb_scroll_at_ns, KB_SCROLL_NS)) as i32;
    lerp_i32(state.kb_scroll_from, target, t)
}

pub(super) fn draw_keyboard(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) -> bool {
    let layout = shift_layout_x(layout, slide_in(state, now));
    chrome(
        painter,
        layout,
        font,
        "Select your keyboard layout",
        true,
        "Next",
    );
    let panel = Rect::new(198, 100, 356, 294);
    let panel_radii = layout.radii(CornerRadii::all(23));
    painter.fill_rounded_rect(layout.rect(panel), panel_radii, PANEL);
    painter.stroke_rounded_rect(layout.rect(panel), panel_radii, 1, HAIRLINE);
    let search = Rect::new(216, 112, 320, 46);
    field_pill(painter, layout, search);
    let query = field_text(&state.kb_search[..state.kb_search_len], false, now);
    if state.kb_search_len == 0 {
        centered_text(painter, layout, font, search, "Search", 15, INK_SOFT);
    } else {
        centered_text(painter, layout, font, search, query.as_str(), 15, INK);
    }
    let mut matches = [0usize; 16];
    let count = keyboard_matches(state, &mut matches);
    let scroll = keyboard_scroll_milli(state, now);
    let clip = layout.rect(Rect::new(
        KB_LIST.x - 6,
        KB_LIST.y - 2,
        KB_LIST.width + 12,
        KB_LIST.height + 4,
    ));
    if painter.set_clip(clip) {
        for (position, &index) in matches[..count].iter().enumerate() {
            let y = KB_LIST.y + position as i32 * KB_ROW_PITCH - scroll * KB_ROW_PITCH / 1000;
            if y + KB_ROW_HEIGHT < KB_LIST.y - 4 || y > KB_LIST.bottom() + 4 {
                continue;
            }
            let row = Rect::new(KB_LIST.x, y, KB_LIST.width, KB_ROW_HEIGHT);
            let selected = position == state.kb_cursor;
            if selected {
                painter.fill_rounded_rect(
                    layout.rect(row),
                    layout.radii(CornerRadii::all(KB_ROW_HEIGHT / 2)),
                    Rgba::new(255, 255, 255, 26),
                );
                painter.stroke_rounded_rect(
                    layout.rect(row.expand(2)),
                    layout.radii(CornerRadii::all(KB_ROW_HEIGHT / 2 + 2)),
                    2,
                    Rgba::new(46, 120, 232, (120 + breathe(now) * 110 / 1000) as u8),
                );
            }
            if row.y < KB_LIST.y || row.bottom() > KB_LIST.bottom() {
                continue;
            }
            centered_text(
                painter,
                layout,
                font,
                row,
                crate::keymap::layout_name(index),
                14,
                INK,
            );
            if index == crate::keymap::layout_index() {
                painter.fill_rounded_rect(
                    layout.rect(Rect::new(row.x + 16, row.y + KB_ROW_HEIGHT / 2 - 3, 6, 6)),
                    layout.radii(CornerRadii::all(3)),
                    Rgba::new(46, 120, 232, 255),
                );
            }
        }
        if count == 0 {
            centered_text(
                painter,
                layout,
                font,
                KB_LIST,
                "No matching layouts",
                14,
                INK_SOFT,
            );
        }
    }
    painter.reset_clip();
    if count as i32 > KB_VISIBLE {
        let track = Rect::new(KB_LIST.right() + 12, KB_LIST.y, 8, KB_LIST.height);
        painter.fill_rounded_rect(
            layout.rect(track),
            layout.radii(CornerRadii::all(4)),
            Rgba::new(255, 255, 255, 24),
        );
        let total = count as i32 * KB_ROW_PITCH;
        let thumb_h = (track.height * KB_VISIBLE * KB_ROW_PITCH / total).max(24);
        let travel = track.height - thumb_h;
        let max_scroll = (count as i32 - KB_VISIBLE).max(1) * 1000;
        let thumb_y = track.y + travel * scroll.clamp(0, max_scroll) / max_scroll;
        painter.fill_rounded_rect(
            layout.rect(Rect::new(track.x, thumb_y, 8, thumb_h)),
            layout.radii(CornerRadii::all(4)),
            Rgba::new(235, 235, 238, 235),
        );
    }
    hint(
        painter,
        layout,
        font,
        "Type to search, arrows to choose, Enter to continue",
        breathe(now),
    );
    true
}

pub(super) fn draw_credentials(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) -> bool {
    let layout = shift_layout_x(layout, slide_in(state, now));
    let (heading, next) = match state.screen {
        Screen::Username => ("What should we call you?", "Next"),
        Screen::Password => ("Set a password", "Next"),
        _ => ("Confirm your password", "Finish"),
    };
    chrome(painter, layout, font, heading, true, next);
    let card = CREDENTIALS_CARD;
    let card_radii = layout.radii(CornerRadii::all(23));
    painter.fill_rounded_rect(layout.rect(card), card_radii, PANEL);
    painter.stroke_rounded_rect(layout.rect(card), card_radii, 1, HAIRLINE);
    let label = match state.screen {
        Screen::Username => "Username",
        Screen::Password => "Password",
        _ => "Verify password",
    };
    painter.text(
        font,
        layout.point(Point::new(CREDENTIALS_FIELD.x + 14, 160)),
        label,
        layout.scale.logical(15),
        INK,
    );
    let field = CREDENTIALS_FIELD;
    field_pill(painter, layout, field);
    let (bytes, masked) = match state.screen {
        Screen::Password => (
            &state.setup_password_input[..state.setup_password_len],
            !state.reveal_password,
        ),
        Screen::Confirm => (
            &state.confirm_input[..state.confirm_len],
            !state.reveal_password,
        ),
        _ => (&state.username_input[..state.username_len], false),
    };
    let mut shown = ClockBuffer::new();
    if masked {
        for _ in 0..bytes.len().min(MAX_NAME) {
            let _ = shown.write_str("*");
        }
    } else {
        let _ = shown.write_str(core::str::from_utf8(bytes).unwrap_or(""));
    }
    let size = layout.scale.logical(18);
    let room = layout.scale.logical(EYE.x - 6 - 317);
    let mut value = shown.as_str();
    while font.text_width(value, size) > room && !value.is_empty() {
        value = &value[value
            .char_indices()
            .nth(1)
            .map_or(value.len(), |(at, _)| at)..];
    }
    let text_origin = layout.point(Point::new(317, field.y + 22));
    painter.text(font, text_origin, value, size, INK);
    if caret_on(now) {
        let width = font.text_width(value, size);
        let gap = if value.is_empty() {
            0
        } else {
            layout.scale.logical(3)
        };
        let bar = layout.rect(Rect::new(317, 210, 8, 37));
        painter.fill_rounded_rect(
            Rect::new(bar.x + width + gap, bar.y, bar.width, bar.height),
            layout.radii(CornerRadii::all(4)),
            Rgba::opaque(245, 245, 247),
        );
    }
    if matches!(state.screen, Screen::Password | Screen::Confirm) {
        draw_eye(painter, layout, EYE, state.reveal_password);
    }
    let since_typed = now.saturating_sub(state.setup_typed_ns);
    if since_typed < 240_000_000 {
        let pulse = 240_000_000 - since_typed;
        painter.stroke_rounded_rect(
            layout.rect(field.expand((pulse / 40_000_000) as i32 + 1)),
            layout.radii(CornerRadii::all(field.height / 2 + 4)),
            2,
            Rgba::new(46, 120, 232, (pulse * 190 / 240_000_000) as u8),
        );
    }
    let (message, tone) = if !state.setup_error.is_empty() {
        (state.setup_error, Color::rgb(255, 105, 97))
    } else {
        (
            match state.screen {
                _ if state.caps_lock => "Caps Lock is on",
                Screen::Password => "8+ characters, not a common password",
                Screen::Confirm => "Type the same password again",
                _ => "Letters and numbers only",
            },
            INK_SOFT,
        )
    };
    let shake = if state.setup_error.is_empty() {
        0
    } else {
        motion::shake(progress_of(now, state.setup_error_ns, 420_000_000))
    };
    centered_text(
        painter,
        shift_layout_x(layout, shake),
        font,
        Rect::new(card.x, 284, card.width, 24),
        message,
        13,
        tone,
    );
    hint(
        painter,
        layout,
        font,
        "Press Enter to continue",
        breathe(now),
    );
    true
}

/// The confirmation shown over the sign-in screen.
pub(super) fn draw_reset(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
) {
    draw_card(
        painter,
        layout,
        font,
        "Erase and start over?",
        &[
            "Without the password nothing can be kept:",
            "files, Wi-Fi passwords and locked folders",
            "are erased, then AerOS restarts into setup.",
        ],
        "Erase",
        state.reset_focus,
    );
}

/// A dark card over the dimmed screen, for the dialogs.
pub(super) fn draw_sheet(painter: &mut Painter<'_>, layout: Layout, card: Rect) {
    painter.fill_rounded_rect(
        layout.rect(Rect::new(-60, -120, DESIGN_WIDTH + 120, 458 + 240)),
        CornerRadii::all(0),
        Rgba::new(0, 0, 0, 90),
    );
    let radii = layout.radii(CornerRadii::all(34));
    painter.fill_rounded_rect(layout.rect(card), radii, Rgba::new(17, 17, 17, 255));
    painter.stroke_rounded_rect(layout.rect(card), radii, 1, HAIRLINE);
}

pub(super) fn draw_sheet_button(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    label: &str,
    focused: bool,
) {
    field_pill(painter, layout, bounds);
    if focused {
        painter.stroke_rounded_rect(
            layout.rect(bounds.expand(3)),
            layout.radii(CornerRadii::all(bounds.height / 2 + 3)),
            2,
            Rgba::new(255, 255, 255, 220),
        );
    }
    let size = (bounds.height * 2 / 5).clamp(10, 14);
    centered_text(painter, layout, font, bounds, label, size, INK);
}

/// A field for something secret: its name while empty, dots once typed in.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_secret_field(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    bounds: Rect,
    typed: usize,
    label: &str,
    focused: bool,
    now: u64,
) {
    field_pill(painter, layout, bounds);
    if focused {
        painter.stroke_rounded_rect(
            layout.rect(bounds.expand(2)),
            layout.radii(CornerRadii::all(bounds.height / 2 + 2)),
            1,
            Rgba::new(46, 120, 232, 255),
        );
    }
    let mut shown = ClockBuffer::new();
    for _ in 0..typed.min(MAX_NAME) {
        let _ = shown.write_str("*");
    }
    if focused && caret_on(now) {
        let _ = shown.write_str("|");
    }
    if typed == 0 && !(focused && caret_on(now)) {
        centered_text(painter, layout, font, bounds, label, 13, INK_SOFT);
    } else {
        centered_text(painter, layout, font, bounds, shown.as_str(), 14, INK);
    }
}

/// A centred question with Cancel and a red confirming button (`RESET_OK`),
/// over a dimmed screen; `focus` 1 is the confirming button.
pub(super) fn draw_card(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    title: &str,
    lines: &[&str],
    confirm: &str,
    focus: u8,
) {
    let buttons = [
        (RESET_CANCEL, "Cancel", Rgba::new(14, 14, 14, 255)),
        (RESET_OK, confirm, Rgba::new(92, 24, 20, 255)),
    ];
    let look = Question {
        card: RESET_CARD,
        title,
        lines,
        buttons: &buttons,
    };
    draw_question(painter, layout, font, &look, usize::from(focus));
}

/// A card with a title, some lines and its buttons: place, words, tint.
pub(super) struct Question<'a> {
    pub(super) card: Rect,
    pub(super) title: &'a str,
    pub(super) lines: &'a [&'a str],
    pub(super) buttons: &'a [(Rect, &'a str, Rgba)],
}

/// Draws a question over a dimmed screen; `focus` is the button Enter means.
pub(super) fn draw_question(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    question: &Question<'_>,
    focus: usize,
) {
    let card = question.card;
    painter.fill_rounded_rect(
        layout.rect(Rect::new(-60, -60, DESIGN_WIDTH + 120, 458 + 120)),
        CornerRadii::all(0),
        Rgba::new(0, 0, 0, 90),
    );
    painter.fill_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(34)),
        Rgba::new(17, 17, 17, 255),
    );
    painter.stroke_rounded_rect(
        layout.rect(card),
        layout.radii(CornerRadii::all(34)),
        1,
        HAIRLINE,
    );
    centered_text(
        painter,
        layout,
        font,
        Rect::new(card.x, card.y + 22, card.width, 28),
        question.title,
        19,
        INK,
    );
    for (index, line) in question.lines.iter().take(4).enumerate() {
        centered_text(
            painter,
            layout,
            font,
            Rect::new(card.x, card.y + 62 + index as i32 * 22, card.width, 22),
            line,
            13,
            INK_SOFT,
        );
    }
    for (index, (bounds, label, tint)) in question.buttons.iter().enumerate() {
        light_pill(painter, layout, *bounds, *tint);
        if focus == index {
            painter.stroke_rounded_rect(
                layout.rect(bounds.expand(3)),
                layout.radii(CornerRadii::all(bounds.height / 2 + 3)),
                2,
                Rgba::new(46, 120, 232, 255),
            );
        }
        centered_text(painter, layout, font, *bounds, label, 15, INK);
    }
}

pub(super) fn draw_welcome(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) -> bool {
    let age = now.saturating_sub(state.screen_transition_at_ns);
    let pop = ease_out_back_milli(progress_of(now, state.screen_transition_at_ns, 900_000_000));
    let rise = (1000
        - ease_out_milli(progress_of(now, state.screen_transition_at_ns, 700_000_000)) as i32)
        * 30
        / 1000;
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x, 52 + rise, CARD.width, 46),
        "Welcome to AerOS",
        36,
        INK,
    );
    let bob = wave_milli(now / 3_200_000) * 5 / 1000;
    let base_w = 250 * pop.max(0) / 1000;
    let width = base_w.max(8);
    let height = crate::logo::height_for(width);
    let center = Point::new(376, 236 + bob);
    let halo_phase = ((now / 2_600_000) % 1000) as i32;
    let halo = 12 + halo_phase * 46 / 1000;
    let halo_alpha = (60 - halo_phase * 60 / 1000).max(0) as u8;
    let ring = Rect::new(
        center.x - width / 2 - halo,
        center.y - height / 2 - halo,
        width + halo * 2,
        height + halo * 2,
    );
    painter.stroke_rounded_rect(
        layout.rect(ring),
        layout.radii(CornerRadii::all(ring.height / 2)),
        2,
        Rgba::new(46, 120, 232, halo_alpha),
    );
    let tile_w = width * 13 / 10;
    let tile = Rect::new(center.x - tile_w / 2, center.y - tile_w / 2, tile_w, tile_w);
    painter.fill_rounded_rect(
        layout.rect(tile),
        layout.radii(CornerRadii::all(tile_w * 27 / 100)),
        Rgba::new(22, 22, 24, (age * 255 / 500_000_000).min(255) as u8),
    );
    let target = layout.rect(Rect::new(
        center.x - width / 2,
        center.y - height / 2,
        width,
        height,
    ));
    let opacity = (age * 255 / 500_000_000).min(255) as u8;
    painter.draw_rgba_scaled_alpha(
        target,
        crate::logo::rgba(),
        crate::logo::WIDTH,
        crate::logo::HEIGHT,
        opacity,
    );
    hint(
        painter,
        layout,
        font,
        "Setting things up for you",
        breathe(now),
    );
    true
}

fn dim_rgba(color: Rgba, alpha: u8) -> Rgba {
    Rgba::new(
        color.red,
        color.green,
        color.blue,
        (color.alpha as u32 * alpha as u32 / 255) as u8,
    )
}

/// The new feather (Figma), 546 x 457 straight-alpha RGBA.
const BOOT_FEATHER: &[u8] = include_bytes!("../../assets/boot-feather.rgba");
const BOOT_FEATHER_W: usize = 546;
const BOOT_FEATHER_H: usize = 457;

/// The full-screen black start / restart / shutdown screen (Figma): the
/// feather on black, popping in and breathing, with a white pill bar filling
/// in #A1A1A1 (`progress` = Some) or a caption under it.
/// `alpha` fades the whole screen in or out.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_boot_screen(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    screen: Rect,
    elapsed_ms: u64,
    progress: Option<u16>,
    caption: &str,
    alpha: u8,
) {
    painter.fill_rounded_rect(screen, CornerRadii::all(0), Rgba::new(0, 0, 0, alpha));
    let age = elapsed_ms.min(4_000) * 1_000_000;
    let pop = ease_out_back_milli(progress_of(age, 0, 720_000_000)).max(0);
    let breath = wave_milli(elapsed_ms * 1_000_000 / 3_400_000) * 15 / 1000;
    let fade = (elapsed_ms.min(600) * alpha as u64 / 600).min(255) as u8;
    // Feather: 20.5% of the screen wide, centred at 42% of its height.
    let width = (screen.width as i64 * 205 / 1000 * (pop + breath) as i64 / 1000) as i32;
    let height = width * BOOT_FEATHER_H as i32 / BOOT_FEATHER_W as i32;
    let center_x = screen.x + screen.width / 2;
    let center_y = screen.y + screen.height * 42 / 100;
    painter.draw_rgba_scaled_alpha(
        Rect::new(center_x - width / 2, center_y - height / 2, width, height),
        BOOT_FEATHER,
        BOOT_FEATHER_W,
        BOOT_FEATHER_H,
        fade,
    );
    if let Some(progress) = progress {
        // 46% of the screen wide, 3.1% high, centred at 74% down.
        let bar_w = screen.width * 46 / 100;
        let bar_h = (screen.height * 31 / 1000).max(4);
        let bar = Rect::new(
            center_x - bar_w / 2,
            screen.y + screen.height * 74 / 100 - bar_h / 2,
            bar_w,
            bar_h,
        );
        let pill = CornerRadii::all(bar_h / 2);
        painter.fill_rounded_rect(bar, pill, dim_rgba(Rgba::new(255, 255, 255, 255), fade));
        let fill_w = ((bar_w as i64 * progress as i64 / 1000) as i32).max(bar_h);
        let fill = Rect::new(bar.x, bar.y, fill_w, bar_h);
        painter.fill_rounded_rect(fill, pill, dim_rgba(Rgba::new(161, 161, 161, 255), fade));
    }
    if !caption.is_empty() {
        // Sized so the caption spans 29% of the screen, as designed.
        let probe = layout.scale.logical(22).max(1);
        let probe_w = font.text_width(caption, probe).max(1);
        let height = (probe as i64 * (screen.width as i64 * 29 / 100) / probe_w as i64) as i32;
        let width = font.text_width(caption, height);
        painter.text(
            font,
            Point::new(center_x - width / 2, screen.y + screen.height * 64 / 100),
            caption,
            height,
            mix_color(
                Color::rgb(0, 0, 0),
                Color::rgb(240, 240, 242),
                fade as i32 * 1000 / 255,
            ),
        );
    }
}
