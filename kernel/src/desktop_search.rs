use super::*;

pub(super) const SEARCH_MAX: usize = 24;
const OPEN_NS: u64 = 300_000_000;
const CLOSE_NS: u64 = 240_000_000;
pub(super) const SEARCH_PILL: Rect = Rect::new(167, 150, 419, 67);
/// The results card under the pill, as designed.
const SEARCH_PANEL: Rect = Rect::new(167, 232, 419, 181);
/// How long Enter waits for the rest of the files to be looked through.
const ENTER_WAITS_NS: u64 = 250_000_000;
const ROW_HEIGHT: i32 = 37;
const PANEL_ROWS: usize = 4;
/// What the pill and card grow out of.
const SEARCH_CENTRE: Point = Point::new(376, 281);

/// One Spotlight result.
#[derive(Clone, Copy)]
enum Hit {
    /// The typed text is arithmetic; the value in millionths.
    Calc(i64),
    /// A measure in another unit, in millionths, and the unit.
    Unit(i64, &'static str),
    Timer(timers::Wish),
    /// One of the running timers and alarms.
    Running(u8),
    Action(usize),
    App(usize),
    Setting(u8),
    Web,
    File(u8),
}

/// System actions Spotlight can run: the label (off, on) and the words that
/// find it.
const ACTIONS: [(&str, &str, &str); 21] = [
    ("Lock screen", "Lock screen", "lock"),
    ("Restart", "Restart", "restart reboot"),
    (
        "Shut down",
        "Shut down",
        "shut down shutdown power off turn off",
    ),
    ("Sleep", "Sleep", "sleep suspend"),
    (
        "Take a screenshot",
        "Take a screenshot",
        "screenshot screen shot capture print",
    ),
    (
        "Turn Wi-Fi on",
        "Turn Wi-Fi off",
        "wifi wi-fi wireless internet network",
    ),
    ("Turn Bluetooth on", "Turn Bluetooth off", "bluetooth"),
    ("Mute", "Unmute", "mute unmute sound volume audio"),
    (
        "Turn on battery saver",
        "Turn off battery saver",
        "battery saver power save",
    ),
    (
        "Turn on airplane mode",
        "Turn off airplane mode",
        "airplane flight mode",
    ),
    ("Show Linux apps", "Show Linux apps", "linux apps debian"),
    (
        "Turn on game mode",
        "Turn off game mode",
        "game mode gaming crosshair play",
    ),
    (
        "Next terminal theme",
        "Next terminal theme",
        "terminal theme colours colors style look",
    ),
    (
        "Lock USB drives",
        "Unlock USB drives",
        "usb lock unlock drives lockdown ports stick",
    ),
    (
        "Clean up storage",
        "Clean up storage",
        "clean cleanup storage space disk free trash temp junk",
    ),
    (
        "Turn on Work focus",
        "Turn off Work focus",
        "focus work concentrate study quiet do not disturb",
    ),
    (
        "Turn on Sleep focus",
        "Turn off Sleep focus",
        "focus sleep night bed bedtime dim quiet",
    ),
    (
        "Turn on live wallpaper",
        "Turn off live wallpaper",
        "live wallpaper animated moving silk motion background lag slow",
    ),
    (
        "Ask Aero",
        "Ask Aero",
        "aero assistant voice ask siri ai help talk",
    ),
    (
        "Task manager",
        "Task manager",
        "task manager processes programs memory cpu close quit stuck frozen",
    ),
    (
        "Capture a part of the screen",
        "Capture a part of the screen",
        "screenshot screen shot part region area snip capture",
    ),
];

/// Focus modes: 0 off, 1 Work (notifications held), 2 Sleep (held, dimmed,
/// battery saver). What was on before is put back when focus ends.
static FOCUS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static FOCUS_BEFORE: crate::sync::TicketLock<(bool, bool, u8)> =
    crate::sync::TicketLock::new((false, false, 100));

pub(super) fn focus() -> u8 {
    FOCUS.load(Ordering::Relaxed)
}

impl DesktopState {
    /// Opens the browser on a web search for `query`.
    pub(super) fn search_web(&mut self, query: &str) {
        let whole = web_entry().is_some() && crate::svm::linux_agent_ready();
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut url = [0u8; MAX_URL];
        let mut len = 0;
        let mut add = |bytes: &[u8]| {
            let place = url.get_mut(len..len + bytes.len())?;
            place.copy_from_slice(bytes);
            len += bytes.len();
            Some(())
        };
        // The text browser wants the plain page.
        let _ = add(if whole {
            b"https://duckduckgo.com/?q=".as_slice()
        } else {
            b"https://lite.duckduckgo.com/lite/?q="
        });
        for &byte in query.as_bytes() {
            let added = match byte {
                b' ' => add(b"+"),
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => add(&[byte]),
                _ => add(&[b'%', HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]),
            };
            if added.is_none() {
                break;
            }
        }
        if let (Some(to), Some(from)) = (self.url_input.get_mut(..len), url.get(..len)) {
            to.copy_from_slice(from);
            self.url_len = len;
        }
        self.set_overlay(Overlay::None);
        let address = url.get(..len).unwrap_or(&[]);
        if whole && self.open_page(core::str::from_utf8(address).unwrap_or("")) {
            return;
        }
        self.set_app(DesktopApp::Browser);
        self.url_active = false;
        self.start_load();
    }

    pub(super) fn set_focus(&mut self, mode: u8) {
        let before = FOCUS.swap(mode, Ordering::Relaxed);
        if before == mode {
            return;
        }
        let now = crate::time::monotonic_nanoseconds();
        if before == 0 {
            *FOCUS_BEFORE.lock() = (
                crate::notify::do_not_disturb(),
                self.battery_saver,
                self.brightness,
            );
        }
        let (quiet, saver, brightness) = *FOCUS_BEFORE.lock();
        if before == 2 {
            self.set_battery_saver(saver);
            self.set_brightness(brightness, now);
        }
        match mode {
            0 => {
                crate::notify::set_do_not_disturb(quiet);
                crate::notify::push(1, "Focus off", "Notifications are back.");
            }
            1 => {
                crate::notify::push(
                    1,
                    "Work focus on",
                    "Notifications wait in the list until you turn it off.",
                );
                crate::notify::set_do_not_disturb(true);
            }
            _ => {
                crate::notify::push(1, "Sleep focus on", "Quiet, dimmed and saving battery.");
                crate::notify::set_do_not_disturb(true);
                self.set_battery_saver(true);
                self.set_brightness(brightness.min(30), now);
            }
        }
    }
}

fn action_on(state: &DesktopState, index: usize) -> bool {
    match index {
        5 => state.wifi,
        6 => state.bluetooth,
        7 => state.muted,
        8 => state.battery_saver,
        9 => state.airplane,
        11 => game_mode(),
        13 => crate::xhci::usb_lockdown(),
        17 => super::wallpaper::live_enabled(),
        15 => focus() == 1,
        16 => focus() == 2,
        _ => false,
    }
}

fn action_label(state: &DesktopState, index: usize) -> &'static str {
    let (off, on, _) = ACTIONS[index];
    if action_on(state, index) { on } else { off }
}

/// Whether `needle` starts a word of `haystack` or appears in `label`.
/// The files the query names.
struct FoundFiles {
    query: [u8; SEARCH_MAX],
    query_len: usize,
    count: usize,
    paths: [shell::Text<256>; index::MOST_FOUND],
    folders: [bool; index::MOST_FOUND],
}

static FOUND: crate::sync::TicketLock<FoundFiles> = crate::sync::TicketLock::new(FoundFiles {
    query: [0; SEARCH_MAX],
    query_len: usize::MAX,
    count: 0,
    paths: [shell::Text::new(); index::MOST_FOUND],
    folders: [false; index::MOST_FOUND],
});

/// Finds the files the query names, in what is known of Home so far.
fn find_files(needle: &[u8]) {
    let query = core::str::from_utf8(needle).unwrap_or("");
    let places = if needle.len() < 2 {
        Vec::new()
    } else {
        index::INDEX.lock().find(query)
    };
    let mut found = FOUND.lock();
    found.query_len = usize::MAX;
    if let Some(place) = found.query.get_mut(..needle.len()) {
        place.copy_from_slice(needle);
        found.query_len = needle.len();
    }
    found.count = 0;
    for (slot, (path, folder)) in places.into_iter().take(index::MOST_FOUND).enumerate() {
        found.paths[slot] = path;
        found.folders[slot] = folder;
        found.count = slot + 1;
    }
}

/// A found file's row: its name and, if it is not in Home itself, the folder.
fn file_label(path: &str, folder: bool) -> String {
    let home = home_directory();
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or("");
    let kind = if folder { "Folder" } else { "Files" };
    match (path.strip_suffix(name), parts.next()) {
        (Some(place), Some(inside)) if place.trim_end_matches('/') != home => {
            alloc::format!("{kind}: {name}  ({inside})")
        }
        _ => alloc::format!("{kind}: {name}"),
    }
}

fn finds(needle: &[u8], label: &str, words: &str) -> bool {
    let contains = |text: &str| {
        text.as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
    };
    contains(label)
        || words.split(' ').any(|word| {
            word.len() >= needle.len()
                && word.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle)
        })
}

// ---- calculator: + - * / % ^ and parentheses over millionths ----

const ONE: i64 = 1_000_000;

struct Calc<'a> {
    text: &'a [u8],
    at: usize,
}

impl Calc<'_> {
    fn skip(&mut self) {
        while self.text.get(self.at) == Some(&b' ') {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip();
        self.text.get(self.at).copied()
    }

    fn sum(&mut self) -> Option<i64> {
        let mut value = self.product()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.at += 1;
                    value = value.checked_add(self.product()?)?;
                }
                Some(b'-') => {
                    self.at += 1;
                    value = value.checked_sub(self.product()?)?;
                }
                _ => return Some(value),
            }
        }
    }

    fn product(&mut self) -> Option<i64> {
        let mut value = self.power()?;
        loop {
            match self.peek() {
                Some(b'*' | b'x') => {
                    self.at += 1;
                    let right = self.power()?;
                    value = (value as i128 * right as i128 / ONE as i128)
                        .try_into()
                        .ok()?;
                }
                Some(b'/') => {
                    self.at += 1;
                    let right = self.power()?;
                    if right == 0 {
                        return None;
                    }
                    value = (value as i128 * ONE as i128 / right as i128)
                        .try_into()
                        .ok()?;
                }
                Some(b'%') => {
                    self.at += 1;
                    let right = self.power()?;
                    if right == 0 {
                        return None;
                    }
                    value %= right;
                }
                _ => return Some(value),
            }
        }
    }

    fn power(&mut self) -> Option<i64> {
        let base = self.unary()?;
        if self.peek() == Some(b'^') {
            self.at += 1;
            let exponent = self.power()?;
            if exponent % ONE != 0 || !(0..=64 * ONE).contains(&exponent) {
                return None;
            }
            let mut value = ONE;
            for _ in 0..exponent / ONE {
                value = (value as i128 * base as i128 / ONE as i128)
                    .try_into()
                    .ok()?;
            }
            return Some(value);
        }
        Some(base)
    }

    fn unary(&mut self) -> Option<i64> {
        match self.peek()? {
            b'-' => {
                self.at += 1;
                Some(-self.unary()?)
            }
            b'(' => {
                self.at += 1;
                let value = self.sum()?;
                (self.peek() == Some(b')')).then(|| self.at += 1)?;
                Some(value)
            }
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Option<i64> {
        self.skip();
        let (mut whole, mut fraction, mut scale, mut digits) = (0i64, 0i64, ONE, 0);
        let mut dot = false;
        while let Some(&byte) = self.text.get(self.at) {
            match byte {
                b'0'..=b'9' if !dot => {
                    whole = whole.checked_mul(10)?.checked_add((byte - b'0') as i64)?
                }
                b'0'..=b'9' => {
                    if scale > 1 {
                        scale /= 10;
                        fraction += (byte - b'0') as i64 * scale;
                    }
                }
                b'.' | b',' if !dot => dot = true,
                _ => break,
            }
            digits += 1;
            self.at += 1;
        }
        if digits == 0 {
            return None;
        }
        whole.checked_mul(ONE)?.checked_add(fraction)
    }
}

/// The value of `text` when it is arithmetic with at least one operator.
fn calculate(text: &[u8]) -> Option<i64> {
    let operator = text.iter().skip(1).any(|byte| b"+-*/%^x(".contains(byte));
    if !operator || !text.iter().any(u8::is_ascii_digit) {
        return None;
    }
    value_of(text)
}

/// The value of `text` when it is a number or arithmetic.
fn value_of(text: &[u8]) -> Option<i64> {
    let mut calc = Calc { text, at: 0 };
    let value = calc.sum()?;
    calc.skip();
    (calc.at == text.len()).then_some(value)
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn units_self_test() -> bool {
    units::self_test(|number| value_of(number.as_bytes()))
}

fn format_number(value: i64, out: &mut impl core::fmt::Write) {
    let negative = value < 0;
    let magnitude = value.unsigned_abs();
    let whole = magnitude / ONE as u64;
    let mut fraction = magnitude % ONE as u64;
    let _ = write!(out, "{}{}", if negative { "-" } else { "" }, whole);
    if fraction != 0 {
        let mut digits = 6;
        while fraction.is_multiple_of(10) {
            fraction /= 10;
            digits -= 1;
        }
        let _ = write!(out, ".{:0width$}", fraction, width = digits);
    }
}

/// Everything the typed text finds, best first: the sum, matching actions,
/// apps, settings pages, then a web search.
fn results(state: &DesktopState, out: &mut [Hit; 8]) -> usize {
    let needle = &state.search_input[..state.search_len];
    let mut count = 0;
    let mut add = |hit: Hit, count: &mut usize| {
        if *count < out.len() {
            out[*count] = hit;
            *count += 1;
        }
    };
    if let Some(value) = calculate(needle) {
        add(Hit::Calc(value), &mut count);
    }
    if let Ok(typed) = core::str::from_utf8(needle) {
        if let Some((value, unit)) = units::convert(typed, |number| value_of(number.as_bytes())) {
            add(Hit::Unit(value, unit), &mut count);
        }
        if let Some(wish) = timers::parse(typed) {
            add(Hit::Timer(wish), &mut count);
        }
    }
    if needle.len() >= 2 && !super::decoy() && finds(needle, "timer", "timers alarms clock stop") {
        for index in 0..timers::TIMERS.lock().count() {
            add(Hit::Running(index as u8), &mut count);
        }
    }
    let twin = web_entry();
    for index in (0..launcher_len()).filter(|&index| Some(index) != twin) {
        let name = launcher_name(index);
        let found = if crate::settings::app_hidden(name) {
            !super::decoy() && name.as_bytes().eq_ignore_ascii_case(needle)
        } else {
            needle.is_empty() || finds(needle, name, app_words(name))
        };
        if found {
            add(Hit::App(index), &mut count);
        }
    }
    {
        let found = FOUND.lock();
        if found.query_len == needle.len() && found.query[..needle.len()] == *needle {
            for slot in 0..found.count {
                add(Hit::File(slot as u8), &mut count);
            }
        }
    }
    if needle.len() >= 2 {
        for (page, name) in settings_ui::PAGES.iter().enumerate() {
            if finds(needle, name, "settings") {
                add(Hit::Setting(page as u8), &mut count);
            }
        }
    }
    if needle.len() >= 2 {
        for (index, action) in ACTIONS.iter().enumerate() {
            if finds(needle, action_label(state, index), action.2) {
                add(Hit::Action(index), &mut count);
            }
        }
    }
    if !needle.is_empty() && calculate(needle).is_none() {
        if count == 8 {
            count -= 1;
        }
        add(Hit::Web, &mut count);
    }
    count
}

/// The first result shown: the card holds `PANEL_ROWS` and follows focus.
fn first_shown(focus: usize) -> usize {
    focus.saturating_sub(PANEL_ROWS - 1)
}

/// Row `slot` of the card (0 = top row shown).
fn row_rect(slot: usize) -> Rect {
    Rect::new(
        SEARCH_PANEL.x + 24,
        SEARCH_PANEL.y + 20 + slot as i32 * ROW_HEIGHT,
        SEARCH_PANEL.width - 48,
        ROW_HEIGHT - 4,
    )
}

impl DesktopState {
    /// Adds a letter to the search text if it fits.
    pub(super) fn push_search_char(&mut self, letter: char) -> bool {
        let mut bytes = [0; 4];
        let bytes = letter.encode_utf8(&mut bytes).as_bytes();
        let end = self.search_len + bytes.len();
        let place = self.search_input.get_mut(self.search_len..end);
        let Some(place) = place.filter(|_| !letter.is_control()) else {
            return false;
        };
        place.copy_from_slice(bytes);
        self.search_len = end;
        self.search_focus = 0;
        true
    }

    pub(super) fn search_visible(&self, now: u64) -> bool {
        self.search_open || now < self.search_at_ns.saturating_add(CLOSE_NS)
    }

    pub(super) fn open_search(&mut self) {
        if self.search_open || self.screen != Screen::Desktop {
            return;
        }
        let now = crate::time::monotonic_nanoseconds();
        self.set_overlay(Overlay::None);
        self.close_popups();
        self.search_open = true;
        self.search_at_ns = now;
        self.search_len = 0;
        self.search_focus = 0;
        index::INDEX.lock().start(home_directory());
        self.motion_until_ns = self.motion_until_ns.max(now + OPEN_NS + 80_000_000);
    }

    pub(super) fn close_search(&mut self) {
        if !self.search_open {
            return;
        }
        let now = crate::time::monotonic_nanoseconds();
        self.search_open = false;
        self.search_at_ns = now;
        index::INDEX.lock().forget();
        self.motion_until_ns = self.motion_until_ns.max(now + CLOSE_NS + 60_000_000);
    }

    fn search_run(&mut self, hit: Hit) {
        self.close_search();
        let now = crate::time::monotonic_nanoseconds();
        match hit {
            Hit::Timer(wish) => wish.start(),
            Hit::Running(index) => timers::TIMERS.lock().stop(usize::from(index)),
            Hit::Calc(value) | Hit::Unit(value, _) => {
                let mut answer = ClockBuffer::new();
                format_number(value, &mut answer);
                crate::clipboard::get().push(answer.as_str().as_bytes());
                crate::notify::push(1, "Copied", answer.as_str());
            }
            Hit::App(entry) => self.launch_entry(entry),
            Hit::Setting(page) => {
                self.set_overlay(Overlay::None);
                self.set_app(DesktopApp::Settings);
                self.settings_show_page(page);
            }
            Hit::File(slot) => {
                let (path, folder) = {
                    let found = FOUND.lock();
                    (found.paths[slot as usize], found.folders[slot as usize])
                };
                let (parent, name) = match path.as_str().rfind('/') {
                    Some(cut) => (&path.as_str()[..cut], &path.as_str()[cut + 1..]),
                    None => ("/", path.as_str()),
                };
                if !folder && let Some(said) = self.open_by_kind(path.as_str()) {
                    crate::notify::push(1, name, said.as_str());
                    return;
                }
                self.open_files();
                self.files_leave_items();
                self.files_path.clear();
                let _ =
                    self.files_path
                        .push_str_checked(if folder { path.as_str() } else { parent });
                self.files_reload();
                if !folder {
                    let _ = self.files_select(name);
                }
            }
            Hit::Web => {
                let typed = self.search_input;
                let typed = typed.get(..self.search_len).unwrap_or(&[]);
                self.search_web(core::str::from_utf8(typed).unwrap_or(""));
            }
            Hit::Action(index) => match index {
                19 => self.open_tasks(crate::time::monotonic_nanoseconds()),
                0 => {
                    self.lock_session();
                }
                1 => self.start_power_action(shellui::PowerAction::Restart),
                2 => self.start_power_action(shellui::PowerAction::Shutdown),
                3 => self.start_power_action(shellui::PowerAction::Sleep),
                4 => self.screenshot_at_ns = now + 450_000_000,
                20 => self.snip_start(),
                5 => self.quick_toggle(0),
                6 => self.quick_toggle(1),
                7 => self.toggle_mute(),
                8 => self.set_battery_saver(!self.battery_saver),
                9 => self.quick_toggle(4),
                11 => set_game_mode(!game_mode()),
                12 => {
                    let next = (TERMINAL_THEME.load(Ordering::Relaxed) + 1) % TERMINAL_THEMES.len();
                    TERMINAL_THEME.store(next, Ordering::Relaxed);
                    crate::notify::push(1, "Terminal theme", TERMINAL_THEMES[next].name);
                }
                13 => crate::xhci::set_usb_lockdown(!crate::xhci::usb_lockdown()),
                14 => self.clean_up_now(),
                15 => self.set_focus(if focus() == 1 { 0 } else { 1 }),
                16 => self.set_focus(if focus() == 2 { 0 } else { 2 }),
                17 => {
                    let on = !super::wallpaper::live_enabled();
                    super::wallpaper::set_live_enabled(on);
                    crate::notify::push(
                        1,
                        if on {
                            "Live wallpaper on"
                        } else {
                            "Live wallpaper off"
                        },
                        if on {
                            "Silk follows the pointer. It costs speed on big screens."
                        } else {
                            "The wallpaper stays still."
                        },
                    );
                }
                18 => self.open_aero(),
                _ => self.show_linux_apps(),
            },
        }
    }

    /// Reads on in Home while Spotlight is open; true when a file more was
    /// found. A list the user is moving through stays as it is.
    pub(super) fn search_tick(&mut self) -> bool {
        if !self.search_open {
            return false;
        }
        let ticked = timers::TIMERS.lock().moved_on();
        if !index::INDEX.lock().read_slice() || self.search_focus != 0 {
            return ticked;
        }
        let before = FOUND.lock().count;
        find_files(self.search_input.get(..self.search_len).unwrap_or(&[]));
        ticked || FOUND.lock().count != before
    }

    pub(super) fn search_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if !self.search_open {
            return None;
        }
        if key == DesktopKey::Activate && self.search_focus == 0 {
            // Typed faster than Home was read: the file still comes first.
            let until = crate::time::monotonic_nanoseconds() + ENTER_WAITS_NS;
            if index::INDEX.lock().read(until) {
                find_files(self.search_input.get(..self.search_len).unwrap_or(&[]));
            }
        }
        let mut hits = [Hit::Web; 8];
        let count = results(self, &mut hits);
        match key {
            DesktopKey::Escape => self.close_search(),
            DesktopKey::Backspace => {
                let typed = self.search_input.get(..self.search_len).unwrap_or(&[]);
                self.search_len = core::str::from_utf8(typed)
                    .ok()
                    .and_then(|text| text.char_indices().last())
                    .map_or(0, |(at, _)| at);
                self.search_focus = 0;
                find_files(&self.search_input[..self.search_len]);
            }
            DesktopKey::Character(ch) if self.push_search_char(ch) => {
                find_files(&self.search_input[..self.search_len]);
                self.search_typed_ns = crate::time::monotonic_nanoseconds();
                self.motion_until_ns = self.motion_until_ns.max(self.search_typed_ns + 300_000_000);
            }
            DesktopKey::Down | DesktopKey::Tab if count > 0 => {
                self.search_focus = (self.search_focus + 1) % count;
            }
            DesktopKey::Up if count > 0 => {
                self.search_focus = (self.search_focus + count - 1) % count;
            }
            DesktopKey::Activate if count > 0 => {
                self.search_run(hits[self.search_focus.min(count - 1)]);
            }
            _ => {}
        }
        Some(DesktopAction::Redraw)
    }

    pub(super) fn search_click(&mut self, point: Point) -> Option<DesktopAction> {
        if !self.search_open {
            return None;
        }
        let mut hits = [Hit::Web; 8];
        let count = results(self, &mut hits);
        let first = first_shown(self.search_focus);
        for slot in 0..count.saturating_sub(first).min(PANEL_ROWS) {
            if row_rect(slot).contains(point) {
                self.search_run(hits[first + slot]);
                return Some(DesktopAction::Redraw);
            }
        }
        if !SEARCH_PILL.contains(point) && !SEARCH_PANEL.contains(point) {
            self.close_search();
        }
        Some(DesktopAction::Redraw)
    }
}

/// Spotlight as designed: a dark glass search pill over a results card,
/// both growing out of the middle of the screen on the design's spring
/// while the results fade in; the dock steps aside meanwhile.
pub(super) fn draw_search(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    state: &DesktopState,
    now: u64,
) {
    if !state.search_visible(now) {
        return;
    }
    let mut spring = motion::Motion::at(if state.search_open { 70 } else { 1_000 });
    spring.aim(
        if state.search_open { 1_000 } else { 0 },
        motion::POP,
        state.search_at_ns,
    );
    let grow = spring.value(now).clamp(0, 1_000);
    if grow < 30 {
        return;
    }
    let layout = grow_from(layout, SEARCH_CENTRE, grow);
    let age = now.saturating_sub(state.search_at_ns);
    let fade = if state.search_open {
        ease_out_milli(progress_of(age, 0, 1_000_000_000)) as i32
    } else {
        grow
    };
    let mut style = setup_field_style();
    style.tint = Rgba::new(0, 0, 0, 51);
    style.border = Rgba::new(0, 0, 0, 255);
    style.border_width = 1;
    style.inner_highlight = Rgba::new(255, 255, 255, 30);
    let moving = grow < 1_000;
    let pill = SEARCH_PILL;
    let _ = frost_mode(
        painter,
        layout,
        pill,
        CornerRadii::all(pill.height / 2),
        style,
        0xae72_0001,
        moving,
    );
    let _ = frost_mode(
        painter,
        layout,
        SEARCH_PANEL,
        CornerRadii::all(46),
        style,
        0xae72_0002,
        moving,
    );
    let mut line = ClockBuffer::new();
    let query = core::str::from_utf8(&state.search_input[..state.search_len]).unwrap_or("");
    if state.search_len == 0 {
        let _ = line.write_str("Search");
    } else {
        let _ = line.write_str(query);
    }
    if state.search_open && (now / 520_000_000).is_multiple_of(2) {
        let _ = line.write_str("_");
    }
    text(
        painter,
        layout,
        font,
        Point::new(pill.x + 42, pill.y + pill.height / 2 - 10),
        line.as_str(),
        20,
        if state.search_len == 0 {
            Color::rgb(190, 190, 196)
        } else {
            Color::rgb(255, 255, 255)
        },
    );
    let mut hits = [Hit::Web; 8];
    let count = results(state, &mut hits);
    let ink = |level: i32| {
        mix_color(
            Color::rgb(40, 40, 44),
            Color::rgb(255, 255, 255),
            fade * level / 1_000,
        )
    };
    if count == 0 {
        text(
            painter,
            layout,
            font,
            Point::new(SEARCH_PANEL.x + 66, SEARCH_PANEL.y + 28),
            "Nothing found",
            20,
            ink(800),
        );
        return;
    }
    let first = first_shown(state.search_focus);
    for slot in 0..count.saturating_sub(first).min(PANEL_ROWS) {
        let index = first + slot;
        let hit = hits[index];
        let row = row_rect(slot);
        if index == state.search_focus && state.search_open {
            let y = motion::tween(motion::tween_key(9, 0), row.y, motion::QUICK, now);
            painter.fill_rounded_rect(
                layout.rect(Rect::new(row.x, y, row.width, row.height)),
                layout.radii(CornerRadii::all(row.height / 2)),
                Rgba::new(255, 255, 255, (fade * 34 / 1_000) as u8),
            );
        }
        let mut label: shell::Text<96> = shell::Text::new();
        match hit {
            Hit::Calc(value) => {
                let _ = label.write_str("= ");
                format_number(value, &mut label);
                let _ = label.write_str("  (Enter copies)");
            }
            Hit::Unit(value, unit) => {
                let _ = label.write_str("= ");
                format_number(value, &mut label);
                let _ = write!(label, " {unit}  (Enter copies)");
            }
            Hit::Timer(wish) => {
                wish.describe(&mut label);
                let _ = label.write_str("  (Enter starts)");
            }
            Hit::Running(index) => timers::TIMERS
                .lock()
                .describe(usize::from(index), &mut label),
            Hit::Action(index) => {
                let _ = write!(label, "Actions: {}", action_label(state, index));
            }
            Hit::App(index) => {
                let _ = write!(label, "Apps: {}", launcher_name(index));
            }
            Hit::Setting(page) => {
                let _ = write!(label, "Settings: {}", settings_ui::PAGES[page as usize]);
            }
            Hit::File(slot) => {
                let (path, folder) = {
                    let found = FOUND.lock();
                    (found.paths[slot as usize], found.folders[slot as usize])
                };
                let whole = file_label(path.as_str(), folder);
                let size = layout.scale.logical(20);
                let room = layout
                    .scale
                    .logical(row.right() - 14 - (SEARCH_PANEL.x + 66));
                let _ = label.write_str(fitted_text(font, &whole, size, room).as_str());
            }
            Hit::Web => {
                let _ = label.write_str("Web: ");
                let query =
                    core::str::from_utf8(&state.search_input[..state.search_len]).unwrap_or("");
                let _ = label.write_str(query.get(..query.len().min(28)).unwrap_or(""));
            }
        }
        text(
            painter,
            layout,
            font,
            Point::new(SEARCH_PANEL.x + 66, row.y + row.height / 2 - 10),
            label.as_str(),
            20,
            ink(if index == state.search_focus {
                1_000
            } else {
                820
            }),
        );
    }
}

// ------------------------------------------------------------ dock hover

pub(super) fn dock_app(index: usize) -> DesktopApp {
    match index {
        1 => DesktopApp::Terminal,
        3 => DesktopApp::Files,
        4 => DesktopApp::Browser,
        5 => DesktopApp::Notes,
        DOCK_TRASH => DesktopApp::Trash,
        _ => DesktopApp::None,
    }
}

/// How far up (logical px) the icon under the pointer floats.
pub(super) const DOCK_LIFT: i32 = 8;

impl DesktopState {
    /// Called with the pointer position (design coordinates) when it moves.
    pub(super) fn hover_dock(&mut self, point: Point, now: u64) -> bool {
        if self.screen == Screen::Desktop && self.overlay == Overlay::Apps {
            let mut shown = [0; LAUNCHER_PAGE];
            let count = launcher_shown(self, &mut shown);
            let tile = (0..count)
                .find(|&slot| launcher_tile(slot).contains(point))
                .map(|slot| shown[slot]);
            let changed = match tile {
                Some(index) => !self.launcher_hover || self.app_focus != index,
                None => self.launcher_hover,
            };
            if let Some(index) = tile {
                self.app_focus = index;
            }
            self.launcher_hover = tile.is_some();
            if changed {
                self.focus_visible = false;
            }
            return changed;
        }
        self.launcher_hover = false;
        // The keyboard's highlight ends once the pointer is used.
        let highlighted = core::mem::replace(&mut self.focus_visible, false);
        let mut over = usize::MAX;
        if self.screen == Screen::Desktop && self.overlay == Overlay::None {
            let pinned = dock_pinned(&mut [0; crate::settings::DOCK_MAX]);
            over = dock_place_at(point, pinned).unwrap_or(usize::MAX);
        }
        if over == self.hover_index {
            return highlighted;
        }
        self.hover_prev = self.hover_index;
        self.hover_index = over;
        self.hover_at_ns = now;
        self.motion_until_ns = self.motion_until_ns.max(now + 700_000_000);
        true
    }

    /// How far (logical px) dock button `index` floats up for the pointer:
    /// the hovered one springs up, its neighbours follow a little, and the
    /// one the pointer just left settles back down.
    pub(super) fn dock_lift(&self, index: usize, now: u64) -> i32 {
        if self.overlay != Overlay::None
            || self.overlay_closing != Overlay::None
                && now < self.overlay_close_at_ns + OVERLAY_TRANSITION_NS
        {
            return 0;
        }
        let spring = |distance: usize, height: i32, forward: bool| -> i32 {
            let strength = match distance {
                0 => 1000,
                1 => 380,
                2 => 110,
                _ => 0,
            };
            let progress = if forward {
                ease_out_back_milli(progress_of(now, self.hover_at_ns, 320_000_000)).max(0)
            } else {
                1000 - ease_out_milli(progress_of(now, self.hover_at_ns, 260_000_000)) as i32
            };
            height * strength / 1000 * progress / 1000
        };
        let order = dock_order(index);
        let mut lift = 0;
        if self.hover_index != usize::MAX {
            lift = lift.max(spring(
                dock_order(self.hover_index).abs_diff(order),
                DOCK_LIFT,
                true,
            ));
        }
        if self.hover_prev != usize::MAX && self.hover_prev != self.hover_index {
            lift = lift.max(spring(
                dock_order(self.hover_prev).abs_diff(order),
                DOCK_LIFT,
                false,
            ));
        }
        lift
    }

    /// The dock button whose name shows: the pointer has rested on it for
    /// `DOCK_LABEL_NS` without a click, and no window preview is there.
    pub(super) fn dock_label(&self, now: u64) -> Option<usize> {
        let index = self.hover_index;
        let pressed = *self.dock_press_ns.get(index)?;
        let fullscreen = self.seamless.enabled && self.seamless.fullscreen() != 0;
        if self.screen != Screen::Desktop
            || self.overlay != Overlay::None
            || self.power_open
            || self.search_visible(now)
            || fullscreen
            || self.preview_wanted()
            || pressed > self.hover_at_ns
        {
            return None;
        }
        (now.saturating_sub(self.hover_at_ns) >= DOCK_LABEL_NS).then_some(index)
    }

    pub(super) fn preview_wanted(&self) -> bool {
        self.hover_index != usize::MAX
            && self.app != DesktopApp::None
            && dock_app(self.hover_index) == self.app
    }

    pub(super) fn preview_target(&self, now: u64) -> Option<(usize, i32)> {
        if self.hover_index == usize::MAX
            || self.screen != Screen::Desktop
            || self.overlay != Overlay::None
            || self.power_open
        {
            return None;
        }
        let app = dock_app(self.hover_index);
        if app == DesktopApp::None || self.app != app {
            return None;
        }
        let waited = now.saturating_sub(self.hover_at_ns);
        if waited < 260_000_000 {
            return None;
        }
        let pop = ease_out_back_milli(progress_of(waited, 260_000_000, 380_000_000));
        Some((self.hover_index, pop))
    }
}

/// A small live copy of the hovered app's window, floating above its dock
/// button.
pub(super) fn draw_dock_preview(
    painter: &mut Painter<'_>,
    layout: Layout,
    state: &DesktopState,
    now: u64,
) {
    let Some((index, pop)) = state.preview_target(now) else {
        return;
    };
    let window = layout.rect(window_base_rect(state.app));
    let cache = panel_buffer();
    let length = frame_pixels(window);
    if length == 0 || length > screen_capacity() {
        return;
    }
    if !painter.read_region(window, &mut cache[..length]) {
        return;
    }
    PANEL_CACHE_KEY.store(0, Ordering::Release);
    let width = 168 * pop.max(0) / 1000;
    let height = width * window.height / window.width.max(1);
    let center = dock_icon_rect(index).x + DOCK_ICON_SIZE / 2;
    let outer = Rect::new(
        center - width / 2 - 6,
        344 - height - 12,
        width + 12,
        height + 12,
    );
    if width < 24 {
        return;
    }
    let radii = layout.radii(CornerRadii::all(16));
    painter.fill_rounded_rect(
        layout.rect(Rect::new(outer.x, outer.y + 3, outer.width, outer.height)),
        radii,
        Rgba::new(0, 0, 0, 50),
    );
    painter.fill_rounded_rect(layout.rect(outer), radii, Rgba::new(226, 228, 230, 250));
    painter.stroke_rounded_rect(layout.rect(outer), radii, 1, Rgba::new(28, 30, 32, 120));
    let inner = layout.rect(Rect::new(outer.x + 6, outer.y + 6, width, height));
    unsafe {
        painter.blit_scaled(
            inner,
            cache.as_ptr(),
            window.width as usize,
            window.height as usize,
            window.width as usize,
        );
    }
}

/// Other words an app is looked for by.
fn app_words(name: &str) -> &'static str {
    match name {
        "AerDeb Terminal" => "linux debian command line shell",
        "AerOS Terminal" => "command line shell",
        _ => "",
    }
}
