//! What the browser window and its engine tell each other. WebKit runs in
//! Linux (`aeros-web --inside`, tools/aeros-web.c) and draws only the pages.
//! Its reports are the guest's word: shown, never trusted, and read with
//! limits on everything.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use search_ui::action::{EntryId, TabId};
use search_ui::model::{Download, Entry, Fetch, Mark, Safety, Sound, Suggestion, Tab, Trouble};

pub(super) const MAX_TABS: usize = 200;
pub(super) const MAX_ADDRESS: usize = 2048;
const MAX_ROWS: usize = 100;
const MAX_WORDS: usize = 300;
/// A report that doesn't know of the last order is held back this long: it
/// would undo on the screen what was just done.
const PATIENCE_NS: u64 = 10_000_000_000;

#[derive(Default)]
pub(super) struct Report {
    pub done: u32,
    /// The X window with the page in front.
    pub window: u32,
    pub whole: bool,
    pub tabs: Vec<Tab>,
    pub active: TabId,
    pub back: bool,
    pub forward: bool,
    pub marked: bool,
    pub link: String,
    pub message: (u32, String),
    pub question: String,
    pub call: (u32, String),
    pub found: Option<u32>,
    pub downloads: Vec<Download>,
    /// Suggestions, history and bookmarks with their addresses.
    pub offers: Vec<(Suggestion, String)>,
    pub rows: Vec<(Entry, String)>,
}

/// Text from the guest without control characters and those that turn the
/// writing direction, which can make one address look like another.
fn clean(text: &str, most: usize) -> String {
    text.chars()
        .filter(|letter| {
            !letter.is_control()
                && !matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .take(most)
        .collect()
}

pub(super) fn mark_of(site: &str) -> Mark {
    let letter = site.chars().next().unwrap_or('?').to_ascii_uppercase();
    Mark {
        image: None,
        letter: String::from(letter),
    }
}

fn number(words: &mut core::str::SplitAsciiWhitespace) -> Option<u32> {
    words.next()?.parse().ok()
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes / 100_000;
    alloc::format!("{}.{} MB", tenths / 10, tenths % 10)
}

impl Report {
    /// Reads a report; a line that makes no sense is left out.
    pub fn read(bytes: &[u8]) -> Self {
        let mut report = Self::default();
        let mut address = String::new();
        for line in String::from_utf8_lossy(bytes).lines() {
            let _ = report.line(line, &mut address);
        }
        if let Some(tab) = report.tabs.iter_mut().find(|tab| tab.id == report.active) {
            tab.address = address;
        }
        report
    }

    fn line(&mut self, line: &str, address: &mut String) -> Option<()> {
        let kind = line.chars().next()?;
        let rest = line.get(kind.len_utf8()..)?;
        let mut parts = rest.split('\t');
        let first = parts.next()?;
        let mut numbers = first.split_ascii_whitespace();
        match kind {
            'A' => self.done = number(&mut numbers)?,
            'P' => {
                self.window = number(&mut numbers)?;
                self.whole = number(&mut numbers)? == 1;
            }
            'U' => *address = clean(rest, MAX_ADDRESS),
            'N' => {
                self.back = number(&mut numbers)? == 1;
                self.forward = number(&mut numbers)? == 1;
                self.marked = number(&mut numbers)? == 1;
            }
            'T' if self.tabs.len() < MAX_TABS => {
                let id = TabId(number(&mut numbers)?);
                let flags = number(&mut numbers)?;
                let _progress = number(&mut numbers)?;
                let zoom = number(&mut numbers)?.min(1000) as u16;
                let on = |bit: u32| flags & bit != 0;
                let site = clean(parts.next()?, 80);
                let title = clean(parts.next()?, 90);
                if id == TabId::default() || self.tabs.iter().any(|tab| tab.id == id) {
                    return None;
                }
                if on(1) {
                    self.active = id;
                }
                self.tabs.push(Tab {
                    id,
                    mark: mark_of(&site),
                    title: if title.is_empty() {
                        site.clone()
                    } else {
                        title
                    },
                    site,
                    loading: on(2),
                    private: on(4),
                    zoom,
                    safety: match (on(8), on(16)) {
                        (true, _) => Safety::Secure,
                        (_, true) => Safety::Plain,
                        _ => Safety::None,
                    },
                    trouble: on(32).then_some(Trouble::Crashed),
                    sound: match (on(128), on(64)) {
                        (true, _) => Sound::Muted,
                        (_, true) => Sound::Playing,
                        _ => Sound::None,
                    },
                    ..Tab::default()
                });
            }
            'L' => self.link = clean(rest, MAX_WORDS),
            'M' => self.message = (number(&mut numbers)?, clean(parts.next()?, MAX_WORDS)),
            'Q' => self.question = clean(rest, MAX_WORDS),
            'E' => self.call = (number(&mut numbers)?, clean(parts.next()?, 16)),
            'F' => self.found = Some(number(&mut numbers)?),
            'D' if self.downloads.len() < MAX_ROWS => {
                let state = number(&mut numbers)?;
                let percent = number(&mut numbers)?.min(100) as u8;
                let bytes = numbers.next()?.parse().ok()?;
                self.downloads.push(Download {
                    id: EntryId(self.downloads.len() as u32),
                    name: clean(parts.next()?, 90),
                    detail: megabytes(bytes),
                    state: match state {
                        0 => Fetch::Downloading,
                        1 => Fetch::Done,
                        _ => Fetch::Failed,
                    },
                    done: (state == 0).then_some(percent),
                    ..Download::default()
                });
            }
            'S' | 'H' | 'B' if self.rows.len() + self.offers.len() < MAX_ROWS => {
                let title = clean(parts.next()?, 80);
                let address = clean(parts.next()?, 400);
                let id = EntryId((self.rows.len() + self.offers.len()) as u32 + 1);
                let site = super::webui::site_shown(&address);
                if kind == 'S' {
                    let offer = Suggestion {
                        id,
                        lead: title,
                        after: String::from(site),
                        mark: mark_of(site),
                        ..Suggestion::default()
                    };
                    self.offers.push((offer, address));
                } else {
                    let row = Entry {
                        id,
                        title,
                        detail: String::from(site),
                        mark: mark_of(site),
                        on: true,
                        ..Entry::default()
                    };
                    self.rows.push((row, address));
                }
            }
            _ => return None,
        }
        Some(())
    }
}

/// The orders on their way to the engine and the reports that come back.
#[derive(Default)]
pub(super) struct Line {
    sent: u32,
    sent_ns: u64,
    pub waiting: VecDeque<String>,
    seen: u32,
    held: Option<Report>,
    asked_ns: Option<u64>,
    pub there: bool,
}

impl Line {
    /// `rest` is one line at most: what would start another order is cut.
    pub fn order(&mut self, what: &str, rest: &str) {
        self.sent = self.sent.wrapping_add(1);
        self.sent_ns = crate::time::monotonic_nanoseconds();
        let rest = rest.split(['\n', '\r', '\0']).next().unwrap_or("");
        let mut line = String::new();
        let _ = writeln!(line, "{} {what} {rest}", self.sent);
        if line.len() <= crate::svm::PAGES_ORDER && self.waiting.len() < 64 {
            self.waiting.push_back(line);
        }
    }

    /// Whether `report` was made after the last order was done.
    pub fn current(&self, report: &Report) -> bool {
        report.done == self.sent
    }

    /// Starts the engine when it is not there, sends what waits and takes the
    /// newest report.
    pub fn tend(&mut self, now: u64) -> Option<Report> {
        if !crate::svm::linux_agent_ready() {
            return None;
        }
        let mut bytes = alloc::vec![0u8; crate::svm::PAGES_REPORT];
        if let Some((there, len)) = crate::svm::linux_pages_take(&mut self.seen, &mut bytes) {
            if there != self.there {
                crate::serial::format(format_args!("AEROS_WEB_ENGINE there={there}\n"));
            }
            self.there = there;
            let report = Report::read(bytes.get(..len).unwrap_or(&[]));
            self.held = Some(report);
        }
        if !self.there
            && self
                .asked_ns
                .is_none_or(|asked| now.saturating_sub(asked) > 90_000_000_000)
        {
            self.asked_ns = Some(now);
            crate::serial::format(format_args!("AEROS_WEB_ENGINE starting\n"));
            crate::svm::linux_command(3, [0; 4], crate::svm::PAGES_COMMAND);
        }
        if self.there
            && let Some(first) = self.waiting.front()
            && crate::svm::linux_pages_send(first.as_bytes())
        {
            self.waiting.pop_front();
        }
        let late = now.saturating_sub(self.sent_ns) > PATIENCE_NS;
        let current = |report: &Report| self.current(report) || late || !self.there;
        if self.held.as_ref().is_some_and(current) {
            self.held.take()
        } else {
            None
        }
    }
}

/// A report is read as it was meant, and random or cut ones never panic nor
/// get past the limits.
pub(super) fn self_test(next: &mut dyn FnMut() -> u64) -> bool {
    const REPORT: &str = "A7\nP4194311 0\nUhttps://example.com/a\nN1 0 1\nT3 11 40 100\texample.com\tExample \u{202e}Domain\nT4 16 100 125\tplain.example\t\nT4 1 1 1\tx\ty\nTbad\nQLet example.com see where you are?\nM2\tBookmarked\nE1\tfind\nD0 50 2500000\tfile.zip\nS0\tNews\thttps://news.example/x\nH9\tMail\thttps://mail.example/\n\u{1F600}\n";
    let report = Report::read(REPORT.as_bytes());
    let read = report.done == 7
        && report.window == 4_194_311
        && report.tabs.len() == 2
        && report.active == TabId(3)
        && report.tabs[0].title == "Example Domain"
        && report.tabs[0].address == "https://example.com/a"
        && report.tabs[0].safety == Safety::Secure
        && report.tabs[1].title == "plain.example"
        && report.tabs[1].safety == Safety::Plain
        && (report.back, report.forward, report.marked) == (true, false, true)
        && report.downloads[0].detail == "2.5 MB"
        && report.offers[0].1 == "https://news.example/x"
        && report.rows[0].0.detail == "mail.example"
        && report.call.1 == "find";
    let mut fuzzed = true;
    for _ in 0..200 {
        let mut bytes = Vec::from(REPORT.as_bytes());
        for _ in 0..next() % 24 {
            let at = next() as usize % bytes.len();
            bytes[at] = next() as u8;
        }
        bytes.truncate(next() as usize % (bytes.len() + 1));
        let report = Report::read(&bytes);
        fuzzed &= report.tabs.len() <= MAX_TABS && report.rows.len() <= MAX_ROWS;
    }
    let many: String = (1..=300)
        .map(|id| alloc::format!("T{id} 1 0 100\ta\tb\nH0\ta\tb\n"))
        .collect();
    let many = Report::read(many.as_bytes());
    let bounded = many.tabs.len() == MAX_TABS && many.rows.len() == MAX_ROWS;
    let mut line = Line::default();
    line.order("open", "https://a.example/\n2 clear");
    let one = line.waiting.len() == 1 && line.waiting[0] == "1 open https://a.example/\n";
    crate::serial::format(format_args!(
        "AEROS_WEB_PAGES read={read} fuzzed={fuzzed} bounded={bounded} orders={one} verified={}\n",
        read && fuzzed && bounded && one
    ));
    read && fuzzed && bounded && one
}
