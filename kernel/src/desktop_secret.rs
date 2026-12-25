//! Changing the password or the duress PIN on a card over the desktop, so
//! nobody has to answer a prompt in the Terminal for it.

use super::*;

const CARD: Rect = Rect::new(196, 52, 360, 300);
const TITLE_Y: i32 = 18;
const FIELD_Y: i32 = 58;
const FIELD_STEP: i32 = 46;
const FIELD_HEIGHT: i32 = 36;
const NOTE_Y: i32 = 198;
const CANCEL: Rect = Rect::new(CARD.x + 24, CARD.y + 240, 148, 40);
const SAVE: Rect = Rect::new(CARD.x + 188, CARD.y + 240, 148, 40);
/// How far the card moves up for the on-screen keyboard.
const RAISE: i32 = 50;
const FIELDS: usize = 3;
const ON_CANCEL: u8 = 3;
const ON_SAVE: u8 = 4;
/// How long "Saved" stays before the card goes.
const DONE_NS: u64 = 1_400_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Typing,
    /// Drawn once as "Checking", then worked out: that takes a moment.
    Asked,
    Done(u64),
}

#[derive(Clone, Copy)]
pub(super) struct SecretCard {
    duress: bool,
    text: [[u8; MAX_NAME]; FIELDS],
    length: [usize; FIELDS],
    focus: u8,
    note: &'static str,
    failed: bool,
    step: Step,
}

impl SecretCard {
    fn wipe(&mut self) {
        for field in &mut self.text {
            crate::auth::wipe(field);
        }
        self.length = [0; FIELDS];
    }

    fn field(&self, index: usize) -> &[u8] {
        match (self.text.get(index), self.length.get(index)) {
            (Some(text), Some(&length)) => text.get(..length).unwrap_or(&[]),
            _ => &[],
        }
    }
}

fn field_rect(index: usize) -> Rect {
    Rect::new(
        CARD.x + 24,
        CARD.y + FIELD_Y + index as i32 * FIELD_STEP,
        CARD.width - 48,
        FIELD_HEIGHT,
    )
}

impl DesktopState {
    pub(super) fn open_secret(&mut self, duress: bool) {
        self.secret = Some(SecretCard {
            duress,
            text: [[0; MAX_NAME]; FIELDS],
            length: [0; FIELDS],
            focus: 0,
            note: if duress {
                "Signing in with this PIN opens a decoy. Empty removes it."
            } else {
                "You sign in with the new one from now on."
            },
            failed: false,
            step: Step::Typing,
        });
    }

    fn close_secret(&mut self) {
        if let Some(card) = self.secret.as_mut() {
            card.wipe();
        }
        self.secret = None;
    }

    pub(super) fn secret_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        let card = self.secret.as_mut()?;
        if card.step != Step::Typing {
            return Some(DesktopAction::Idle);
        }
        let field = card.focus as usize;
        match key {
            DesktopKey::Escape => self.close_secret(),
            DesktopKey::Tab | DesktopKey::Down => card.focus = (card.focus + 1) % (ON_SAVE + 1),
            DesktopKey::Up => card.focus = (card.focus + ON_SAVE) % (ON_SAVE + 1),
            DesktopKey::Left | DesktopKey::Right if card.focus >= ON_CANCEL => {
                card.focus = ON_CANCEL + ON_SAVE - card.focus;
            }
            DesktopKey::Activate => match card.focus {
                ON_CANCEL => self.close_secret(),
                ON_SAVE => card.step = Step::Asked,
                2 => card.step = Step::Asked,
                _ => card.focus += 1,
            },
            DesktopKey::Backspace => {
                if let (Some(text), Some(length)) =
                    (card.text.get_mut(field), card.length.get_mut(field))
                    && *length > 0
                {
                    *length -= 1;
                    text[*length] = 0;
                }
            }
            DesktopKey::Character(character) if character.is_ascii() && !character.is_control() => {
                if let (Some(text), Some(length)) =
                    (card.text.get_mut(field), card.length.get_mut(field))
                    && let Some(slot) = text.get_mut(*length)
                {
                    *slot = character as u8;
                    *length += 1;
                    card.failed = false;
                }
            }
            _ => {}
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn secret_click(&mut self, point: Point) -> Option<DesktopAction> {
        let lift = if self.osk_open { RAISE } else { 0 };
        let point = Point::new(point.x, point.y + lift);
        let card = self.secret.as_mut()?;
        if card.step != Step::Typing {
            return Some(DesktopAction::Idle);
        }
        if let Some(index) = (0..FIELDS).find(|&index| field_rect(index).contains(point)) {
            card.focus = index as u8;
        } else if SAVE.contains(point) {
            card.focus = ON_SAVE;
            card.step = Step::Asked;
        } else if CANCEL.contains(point) || !CARD.contains(point) {
            self.close_secret();
        }
        Some(DesktopAction::Redraw)
    }

    /// Works out what was asked for once "Checking" is on screen, and closes
    /// the card when it is done. True when it has to be drawn again.
    pub(super) fn secret_tick(&mut self, now: u64, shown: bool) -> bool {
        let Some(card) = self.secret else {
            return false;
        };
        match card.step {
            Step::Typing => false,
            Step::Asked if !shown => false,
            Step::Asked => {
                let outcome = self.change_secret(&card, now);
                if let Some(card) = self.secret.as_mut() {
                    card.wipe();
                    card.focus = 0;
                    card.failed = outcome.is_err();
                    card.step = if outcome.is_ok() {
                        Step::Done(now)
                    } else {
                        Step::Typing
                    };
                    card.note = match outcome {
                        Ok(note) | Err(note) => note,
                    };
                }
                true
            }
            Step::Done(at) if now.saturating_sub(at) < DONE_NS => false,
            Step::Done(_) => {
                self.close_secret();
                true
            }
        }
    }

    /// The same rules as `passwd` in the Terminal: the current password
    /// first, wrong ones count towards the lockout, the new one is checked.
    fn change_secret(&mut self, card: &SecretCard, now: u64) -> Result<&'static str, &'static str> {
        let (current, new, again) = (card.field(0), card.field(1), card.field(2));
        if self.lockout.is_locked(now) {
            return Err("Too many tries. Wait a little, then try again.");
        }
        if current.is_empty() {
            return Err("Type your current password first.");
        }
        let correct = !decoy()
            && self
                .credential
                .is_some_and(|credential| credential.verify(current));
        if !correct {
            self.lockout.record_failure(now);
            self.save_lockout();
            return Err("That isn't your current password.");
        }
        self.lockout.record_success();
        self.save_lockout();
        if new.len() != again.len() || !crate::auth::constant_time_eq(new, again) {
            return Err("The two new ones aren't the same.");
        }
        if card.duress {
            if new.is_empty() {
                self.duress = None;
                self.save_duress();
                return Ok("The duress PIN is gone.");
            }
            if new.len() < 4 {
                return Err("Use at least 4 characters.");
            }
            if crate::auth::constant_time_eq(new, current) {
                return Err("It has to differ from your password.");
            }
            self.duress = Some(crate::auth::Credential::new(new, self.kdf_iterations));
            self.save_duress();
            return Ok("Your duress PIN is set.");
        }
        crate::auth::check_password(new, self.username_str().as_bytes())?;
        self.credential = Some(crate::auth::Credential::new(new, self.kdf_iterations));
        self.save_account();
        Ok("Your password is changed.")
    }
}

pub(super) fn draw_secret(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    let Some(card) = state.secret.as_ref() else {
        return;
    };
    let layout = if state.osk_open {
        shift_layout_y(layout, -RAISE)
    } else {
        layout
    };
    flow::draw_sheet(painter, layout, CARD);
    let title = if card.duress {
        "Duress PIN"
    } else {
        "Change password"
    };
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x, CARD.y + TITLE_Y, CARD.width, 28),
        title,
        19,
        Color::rgb(245, 245, 247),
    );
    let labels = if card.duress {
        ["Current password", "New PIN", "New PIN again"]
    } else {
        ["Current password", "New password", "New password again"]
    };
    for (index, label) in labels.iter().enumerate() {
        flow::draw_secret_field(
            painter,
            layout,
            font,
            field_rect(index),
            card.field(index).len(),
            label,
            card.focus as usize == index && card.step == Step::Typing,
            now,
        );
    }
    let (note, color) = match card.step {
        Step::Asked => ("Checking...", Color::rgb(150, 152, 158)),
        Step::Done(_) => (card.note, Color::rgb(120, 210, 140)),
        Step::Typing if card.failed => (card.note, Color::rgb(240, 110, 100)),
        Step::Typing => (card.note, Color::rgb(150, 152, 158)),
    };
    centered_text(
        painter,
        layout,
        font,
        Rect::new(CARD.x + 12, CARD.y + NOTE_Y, CARD.width - 24, 22),
        note,
        12,
        color,
    );
    for (bounds, label, at) in [(CANCEL, "Cancel", ON_CANCEL), (SAVE, "Save", ON_SAVE)] {
        flow::draw_sheet_button(painter, layout, font, bounds, label, card.focus == at);
    }
}

/// AEROS_SECRET_CARD: refuses a wrong password, two different new ones and a
/// weak one, changes it for the right answers, and leaves nothing typed.
#[cfg(feature = "boot-test")]
pub(super) fn self_test(state: &mut DesktopState) -> bool {
    state.kdf_iterations = 32;
    state.credential = Some(crate::auth::Credential::new(b"First#Pass1", 32));
    let mut attempt = |answers: [&str; 3], duress: bool| {
        state.open_secret(duress);
        for (index, answer) in answers.iter().enumerate() {
            for character in answer.chars() {
                let _ = state.secret_key(DesktopKey::Character(character));
            }
            if index < 2 {
                let _ = state.secret_key(DesktopKey::Tab);
            }
        }
        let _ = state.secret_key(DesktopKey::Activate);
        let now = crate::time::monotonic_nanoseconds();
        let early = state.secret_tick(now, false);
        let _ = state.secret_tick(now, true);
        let card = state.secret;
        let wiped = card.is_some_and(|card| card.text == [[0; MAX_NAME]; FIELDS]);
        let done = card.is_some_and(|card| matches!(card.step, Step::Done(_)));
        state.close_secret();
        (done, wiped && !early)
    };
    let wrong = attempt(["nope", "Second#Pass2", "Second#Pass2"], false);
    let unequal = attempt(["First#Pass1", "Second#Pass2", "Second#Pass3"], false);
    let weak = attempt(["First#Pass1", "a", "a"], false);
    let changed = attempt(["First#Pass1", "Second#Pass2", "Second#Pass2"], false);
    let old = attempt(["First#Pass1", "Third#Pass33", "Third#Pass33"], false);
    let pin = attempt(["Second#Pass2", "4711", "4711"], true);
    let refused = [wrong, unequal, weak, old]
        .iter()
        .all(|&(done, clean)| !done && clean);
    let accepted = changed == (true, true) && pin == (true, true);
    let stored = state
        .credential
        .is_some_and(|credential| credential.verify(b"Second#Pass2"));
    refused && accepted && stored
}
