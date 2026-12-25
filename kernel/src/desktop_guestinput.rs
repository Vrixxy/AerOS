//! What Linux has been told about keys, buttons and the window in front, so
//! that AerOS taking over in the middle of a shortcut or a click leaves
//! nothing held down and nothing in the wrong window.

const EXTENDED: u8 = 0xe0;
const PAUSE: u8 = 0xe1;

/// The keys that are down in Linux, by scancode (extended ones 128 higher).
pub(super) struct Keys {
    down: [u64; 4],
}

impl Keys {
    pub(super) const fn new() -> Self {
        Self { down: [0; 4] }
    }

    fn index(code: u8, extended: bool) -> usize {
        usize::from(code & 0x7f) | usize::from(extended) << 7
    }

    /// A key was let go: Linux learns it when it knows the key as down,
    /// whoever has the keyboard by now. Returns whether it did.
    pub(super) fn release(&mut self, code: u8, extended: bool, send: &mut impl FnMut(u8)) -> bool {
        let index = Self::index(code, extended);
        let bit = 1 << (index % 64);
        if self.down[index / 64] & bit == 0 {
            return false;
        }
        self.down[index / 64] &= !bit;
        if extended {
            send(EXTENDED);
        }
        send(code | 0x80);
        true
    }

    /// A scancode while Linux has the keyboard. The 0xe0 in front of a key is
    /// sent with the key: AerOS may still take that for itself.
    pub(super) fn press(&mut self, scancode: u8, extended: bool, send: &mut impl FnMut(u8)) {
        if scancode == PAUSE {
            send(scancode);
        }
        if scancode & 0x80 != 0 {
            return;
        }
        let index = Self::index(scancode, extended);
        self.down[index / 64] |= 1 << (index % 64);
        if extended {
            send(EXTENDED);
        }
        send(scancode);
    }
}

/// How long a click waits for Linux to bring its window forward, and how long
/// it then stays down at least.
const WAIT_NS: u64 = 150_000_000;
const HOLD_NS: u64 = 40_000_000;

/// A click on a window that Linux doesn't have in front yet: held back until
/// it does, or the click would land in the window that is.
#[derive(Clone, Copy)]
pub(super) struct Click {
    waiting: bool,
    until: u64,
    owed: u8,
}

impl Click {
    pub(super) const fn new() -> Self {
        Self {
            waiting: false,
            until: 0,
            owed: 0,
        }
    }

    /// The buttons Linux is to see now. `held`: those it has seen last;
    /// `in_front`: the window under the pointer is its active one.
    pub(super) fn buttons(&mut self, pressed: u8, held: u8, in_front: bool, now: u64) -> u8 {
        if !self.waiting && self.owed == 0 && pressed != 0 && held == 0 && !in_front {
            self.waiting = true;
            self.until = now + WAIT_NS;
        }
        if self.waiting {
            self.owed |= pressed;
            if !in_front && now < self.until {
                return 0;
            }
            self.waiting = false;
            self.until = now + HOLD_NS;
        }
        if now >= self.until {
            self.owed = 0;
        }
        pressed | self.owed
    }

    /// The pointer left Linux's windows.
    pub(super) fn forget(&mut self) {
        *self = Self::new();
    }
}

#[cfg(feature = "boot-test")]
pub(crate) fn self_test() -> bool {
    let mut keys = Keys::new();
    let mut sent = [0u8; 16];
    let mut count = 0;
    let mut send = |byte: u8| {
        if let Some(place) = sent.get_mut(count) {
            *place = byte;
        }
        count += 1;
    };
    // Alt+Tab away from Linux: it gets Alt, not Tab, and Alt's release.
    keys.press(0x38, false, &mut send);
    let tab = keys.release(0x0f, false, &mut send);
    let alt = keys.release(0x38, false, &mut send);
    let twice = keys.release(0x38, false, &mut send);
    // Super+Space: the same with a key of two bytes; right Alt isn't left Alt.
    keys.press(0x5b, true, &mut send);
    let other = keys.release(0x5b, false, &mut send);
    let meta = keys.release(0x5b, true, &mut send);
    keys.press(0xf0, false, &mut send);
    let shortcuts = !tab && alt && !twice && !other && meta && count == 6;
    let bytes = sent[..6] == [0x38, 0xb8, 0xe0, 0x5b, 0xe0, 0xdb];

    const MS: u64 = 1_000_000;
    let mut click = Click::new();
    // In front already: at once, and up again at once.
    let direct = click.buttons(1, 0, true, MS) == 1 && click.buttons(0, 1, true, 2 * MS) == 0;
    // Behind another: a short tap is kept until the window is in front.
    let kept = click.buttons(1, 0, false, 10 * MS) == 0
        && click.buttons(0, 0, false, 20 * MS) == 0
        && click.buttons(0, 0, true, 60 * MS) == 1
        && click.buttons(0, 1, true, 70 * MS) == 1
        && click.buttons(0, 1, true, 101 * MS) == 0;
    // A window that never gets in front is clicked all the same.
    let late = click.buttons(2, 0, false, 200 * MS) == 0
        && click.buttons(2, 0, false, 360 * MS) == 2
        && click.buttons(2, 2, false, 500 * MS) == 2
        && click.buttons(0, 2, false, 510 * MS) == 0;
    shortcuts && bytes && direct && kept && late
}
