//! What the model writes, turned into words the voice reads naturally:
//! "~25%" becomes "about twenty-five percent", markdown and emoji go, and
//! numbers, times, money and units are spelled out.

/// Speakable text for `text`.
pub fn for_speech(text: &str) -> String {
    tidy(&words(&plain(text)))
}

/// Cuts streamed model text into speakable pieces (sentences, or the clauses
/// of a longer one), so the voice can start on the first while the rest is
/// still being written.
#[derive(Default)]
pub struct Sentences {
    pending: String,
}

/// Text as written, and as the voice reads it (empty when nothing is read).
#[derive(Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    pub said: String,
}

/// A clause is only a piece of its own from this many words on: shorter ones
/// sound chopped.
const CLAUSE_WORDS: usize = 8;

/// A piece longer than this with no sentence end is cut at a comma or space.
const MAX_CHUNK: usize = 400;

impl Sentences {
    /// Adds model text; returns the pieces it completed.
    pub fn push(&mut self, text: &str) -> Vec<Piece> {
        self.pending.push_str(text);
        let mut ready = Vec::new();
        loop {
            let whole = cut_point(&self.pending);
            let Some(cut) = whole.or_else(|| clause_end(&self.pending)) else {
                break;
            };
            // The space after it goes along: without one AerOS takes the last
            // word for unfinished and keeps it off the screen.
            let after = self.pending.get(cut..).unwrap_or("");
            let spaces = after.len() - after.trim_start_matches(' ').len();
            let rest = self.pending.split_off(cut + spaces);
            ready.push(piece(
                std::mem::replace(&mut self.pending, rest),
                whole.is_none(),
            ));
        }
        ready
    }

    /// What is left once the model has finished.
    pub fn finish(&mut self) -> Option<Piece> {
        let rest = std::mem::take(&mut self.pending);
        (!rest.is_empty()).then(|| piece(rest, false))
    }
}

/// `clause`: more of the same sentence follows.
fn piece(text: String, clause: bool) -> Piece {
    let mut said = for_speech(&text);
    if !has_words(&said) {
        said.clear();
    }
    // Then the voice stays up, not down as at the full stop tidying adds.
    if clause && said.ends_with('.') {
        said.pop();
        said.push(',');
    }
    Piece { text, said }
}

/// Byte offset of a place to breathe inside a sentence, with enough words
/// before it and the next word begun: after a comma, semicolon or colon, or
/// before a joining word. Lines that may be lists, tables or code wait for
/// their end.
fn clause_end(text: &str) -> Option<usize> {
    const JOINTS: [&str; 5] = ["and", "but", "because", "so", "which"];
    if text.contains(['`', '|', '\n', '#']) || text.trim_start().starts_with(['-', '*', '+', '~']) {
        return None;
    }
    let mut words = 0;
    let mut at = 0;
    let mut parts = text.split_inclusive(' ').peekable();
    while let Some(part) = parts.next() {
        let word = part.trim_end();
        // The last part may still be growing.
        let next = parts.peek()?;
        at += part.len();
        words += usize::from(!word.is_empty());
        let joint = next.ends_with(' ') && JOINTS.contains(&next.trim_end());
        if words >= CLAUSE_WORDS && (word.ends_with([',', ';', ':']) || joint) {
            return Some(at - (part.len() - word.len()));
        }
    }
    None
}

fn has_words(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

fn cut_point(text: &str) -> Option<usize> {
    let mut fence = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let complete = line.ends_with('\n');
        let trimmed = line.trim();
        let line_end = offset + line.len();
        if is_fence(trimmed) {
            if !complete {
                return None;
            }
            if fence {
                return Some(line_end);
            }
            if offset > 0 {
                return Some(offset);
            }
            fence = true;
        } else if !fence {
            if let Some(end) = sentence_end(line) {
                return Some(offset + end);
            }
            if complete {
                return Some(line_end);
            }
        }
        offset = line_end;
    }
    (!fence && text.len() > MAX_CHUNK).then(|| soft_cut(text))
}

fn is_fence(line: &str) -> bool {
    line.starts_with("```") || line.starts_with("~~~")
}

/// Byte offset just after the first finished sentence in `line`, if the
/// text after it has started (so "3." in "3.5" or "Mr." is never a cut).
fn sentence_end(line: &str) -> Option<usize> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (k, &(at, ch)) in chars.iter().enumerate() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let mut j = k + 1;
        while chars
            .get(j)
            .is_some_and(|&(_, c)| matches!(c, '"' | '\'' | ')' | '\u{201d}' | '\u{2019}' | '*'))
        {
            j += 1;
        }
        let Some(&(end, space)) = chars.get(j) else {
            continue;
        };
        if space != ' ' && space != '\t' {
            continue;
        }
        let mut m = j;
        while chars.get(m).is_some_and(|&(_, c)| c == ' ' || c == '\t') {
            m += 1;
        }
        let Some(&(_, after)) = chars.get(m) else {
            continue;
        };
        if after == '\n' || after == '\r' || after.is_lowercase() {
            continue;
        }
        if ch == '.' && !ends_sentence(line.get(..at).unwrap_or("")) {
            continue;
        }
        return Some(end);
    }
    None
}

fn ends_sentence(before: &str) -> bool {
    let trimmed = before.trim();
    if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let word = trimmed
        .rsplit(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if [
        "e.g", "i.e", "mr", "mrs", "ms", "dr", "vs", "approx", "st", "no", "a.m", "p.m",
    ]
    .contains(&word.as_str())
    {
        return false;
    }
    let mut letters = word.chars();
    !matches!((letters.next(), letters.next()), (Some(c), None) if c.is_alphabetic())
}

fn soft_cut(text: &str) -> usize {
    let mut limit = MAX_CHUNK.min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let head = text.get(..limit).unwrap_or("");
    head.rfind(", ")
        .map(|p| p + 1)
        .or_else(|| head.rfind(' '))
        .filter(|&p| p > 0)
        .unwrap_or(limit.max(1))
}

/// Markdown to plain sentences: list items and headings end with a stop,
/// table rows become comma lists, code blocks are not read out.
fn plain(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::new();
    let mut code = false;
    let mut said_code = false;
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if is_fence(line) {
            if !code && !said_code {
                out.push_str(" The code is on screen. ");
                said_code = true;
            }
            code = !code;
            continue;
        }
        if code || line.is_empty() || is_rule(line) {
            continue;
        }
        if line.starts_with('|') {
            if !line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
                let cells: Vec<&str> = line
                    .split('|')
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .collect();
                out.push_str(&inline(&cells.join(", ")));
                out.push_str(". ");
            }
            continue;
        }
        let (body, marked) = unmark(line);
        out.push_str(&inline(body));
        let next_breaks = lines.get(index + 1).is_none_or(|next| {
            let next = next.trim();
            next.is_empty() || unmark(next).1 || next.starts_with('|') || is_fence(next)
        });
        let ended = out.trim_end().ends_with(['.', '!', '?', ':', ';', ',']);
        if (marked || next_breaks) && !ended {
            out.push('.');
        }
        out.push(' ');
    }
    out
}

fn is_rule(line: &str) -> bool {
    line.len() >= 3 && line.chars().all(|c| matches!(c, '-' | '*' | '_' | ' '))
}

/// The line without quote, heading and list markers; true if it had one.
fn unmark(line: &str) -> (&str, bool) {
    let mut rest = line;
    let mut marked = false;
    loop {
        let before = rest.len();
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix('>') {
            rest = r;
        } else if rest.starts_with('#') {
            let r = rest.trim_start_matches('#');
            if r.is_empty() || r.starts_with(' ') {
                rest = r;
            }
        } else if let Some(r) = ["- ", "* ", "+ ", "\u{2022} "]
            .iter()
            .find_map(|m| rest.strip_prefix(m))
        {
            rest = r;
        } else {
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            if (1..=3).contains(&digits)
                && let Some(r) = rest
                    .get(digits..)
                    .and_then(|r| r.strip_prefix(". ").or_else(|| r.strip_prefix(") ")))
            {
                rest = r;
            }
        }
        if rest.len() == before {
            return (rest, marked);
        }
        marked = true;
    }
}

/// Inline markdown: links keep their text, emphasis and code marks go.
fn inline(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(&ch) = c.get(i) {
        let prev = i.checked_sub(1).and_then(|p| c.get(p)).copied();
        let next = c.get(i + 1).copied();
        match ch {
            '!' if next == Some('[') => {}
            '[' => {
                if let Some((label, end)) = link_at(&c, i) {
                    out.push_str(&inline(&label));
                    i = end;
                    continue;
                }
                out.push(' ');
            }
            '*' if prev == Some(' ') && next == Some(' ') => out.push('\u{d7}'),
            '*' | '`' => {}
            '_' => out.push(' '),
            _ => out.push(ch),
        }
        i += 1;
    }
    out
}

/// `[label](target)` at `start`: the label and the index after `)`.
fn link_at(c: &[char], start: usize) -> Option<(String, usize)> {
    let close = (start + 1..c.len()).find(|&k| c.get(k) == Some(&']'))?;
    if c.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = (close + 2..c.len()).find(|&k| c.get(k) == Some(&')'))?;
    Some((c.get(start + 1..close)?.iter().collect(), end + 1))
}

/// Symbols, numbers and abbreviations to words.
fn words(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() * 2);
    let mut i = 0;
    while let Some(&ch) = c.get(i) {
        let prev = i.checked_sub(1).and_then(|p| c.get(p)).copied();
        let next = c.get(i + 1).copied();
        let word_start = !prev.is_some_and(char::is_alphanumeric);
        if word_start && let Some((said, len)) = phrase_at(&c, i) {
            say(&mut out, said);
            i += len;
            if said == "and so on" && sentence_follows(&c, i) {
                out.push('.');
            }
            continue;
        }
        if word_start && let Some(end) = url_at(&c, i) {
            say(&mut out, &url_words(c.get(i..end).unwrap_or(&[])));
            i = end;
            continue;
        }
        if ch.is_ascii_digit() || (is_currency(ch) && next.is_some_and(|n| n.is_ascii_digit())) {
            i = number(&c, i, &mut out);
            continue;
        }
        if ch.is_alphabetic() {
            while let Some(&w) = c.get(i) {
                if w.is_alphabetic() {
                    out.push(w);
                } else if matches!(w, '\'' | '\u{2019}')
                    && c.get(i + 1).is_some_and(|n| n.is_alphabetic())
                {
                    out.push('\'');
                } else {
                    break;
                }
                i += 1;
            }
            continue;
        }
        i = symbol(&c, i, &mut out);
    }
    out
}

fn say(out: &mut String, words: &str) {
    out.push(' ');
    out.push_str(words);
    out.push(' ');
}

fn sentence_follows(c: &[char], from: usize) -> bool {
    c.get(from..)
        .unwrap_or(&[])
        .iter()
        .find(|ch| !ch.is_whitespace())
        .is_none_or(|ch| ch.is_uppercase())
}

const PHRASES: &[(&str, &str)] = &[
    ("e.g.", "for example"),
    ("i.e.", "that is"),
    ("etc.", "and so on"),
    ("etc", "and so on"),
    ("vs.", "versus"),
    ("vs", "versus"),
    ("approx.", "about"),
    ("w/o", "without"),
    ("w/", "with"),
    ("a.m.", "A M"),
    ("p.m.", "P M"),
    ("24/7", "twenty-four seven"),
    ("c++", "C plus plus"),
    ("c#", "C sharp"),
    ("f#", "F sharp"),
    ("aeros", "Air O S"),
    ("ok", "okay"),
];

fn phrase_at(c: &[char], i: usize) -> Option<(&'static str, usize)> {
    PHRASES.iter().find_map(|&(pattern, said)| {
        let len = pattern.chars().count();
        let found = c.get(i..i + len)?;
        let same = found
            .iter()
            .zip(pattern.chars())
            .all(|(a, b)| a.to_ascii_lowercase() == b);
        let after = c.get(i + len).copied();
        (same && !after.is_some_and(char::is_alphanumeric)).then_some((said, len))
    })
}

fn url_at(c: &[char], i: usize) -> Option<usize> {
    let starts = |prefix: &str| {
        prefix
            .chars()
            .enumerate()
            .all(|(k, p)| c.get(i + k).is_some_and(|ch| ch.to_ascii_lowercase() == p))
    };
    if !(starts("http://") || starts("https://") || starts("www.")) {
        return None;
    }
    let mut end = i;
    while c
        .get(end)
        .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, ')' | '>' | ']' | '"' | '\''))
    {
        end += 1;
    }
    while end > i
        && c.get(end - 1)
            .is_some_and(|ch| matches!(ch, '.' | ',' | '!' | '?' | ';' | ':'))
    {
        end -= 1;
    }
    Some(end)
}

/// A web address said as its site name: "https://www.github.com/x" is
/// "github dot com".
fn url_words(url: &[char]) -> String {
    let text: String = url.iter().collect::<String>().to_ascii_lowercase();
    let text = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .unwrap_or(&text);
    let text = text.strip_prefix("www.").unwrap_or(text);
    let host = text.split(['/', ':', '?', '#']).next().unwrap_or("");
    host.split('.')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" dot ")
}

fn is_currency(ch: char) -> bool {
    matches!(ch, '$' | '\u{20ac}' | '\u{a3}' | '\u{20b9}' | '\u{a5}')
}

/// Singular, plural, and the hundredth unit's singular and plural.
fn currency_names(ch: char) -> (&'static str, &'static str, &'static str, &'static str) {
    match ch {
        '\u{20ac}' => ("euro", "euros", "cent", "cents"),
        '\u{a3}' => ("pound", "pounds", "penny", "pence"),
        '\u{20b9}' => ("rupee", "rupees", "paisa", "paise"),
        '\u{a5}' => ("yen", "yen", "sen", "sen"),
        _ => ("dollar", "dollars", "cent", "cents"),
    }
}

/// Unit after a number: written form, singular, plural.
const UNITS: &[(&str, &str, &str)] = &[
    ("km/h", "kilometer per hour", "kilometers per hour"),
    ("MB/s", "megabyte per second", "megabytes per second"),
    ("GB/s", "gigabyte per second", "gigabytes per second"),
    ("Mbps", "megabit per second", "megabits per second"),
    ("Gbps", "gigabit per second", "gigabits per second"),
    ("kph", "kilometer per hour", "kilometers per hour"),
    ("mph", "mile per hour", "miles per hour"),
    ("kWh", "kilowatt hour", "kilowatt hours"),
    ("mAh", "milliamp hour", "milliamp hours"),
    ("GHz", "gigahertz", "gigahertz"),
    ("MHz", "megahertz", "megahertz"),
    ("kHz", "kilohertz", "kilohertz"),
    ("GiB", "gigabyte", "gigabytes"),
    ("MiB", "megabyte", "megabytes"),
    ("KiB", "kilobyte", "kilobytes"),
    ("TiB", "terabyte", "terabytes"),
    ("fps", "frame per second", "frames per second"),
    ("Hz", "hertz", "hertz"),
    ("GB", "gigabyte", "gigabytes"),
    ("MB", "megabyte", "megabytes"),
    ("KB", "kilobyte", "kilobytes"),
    ("kB", "kilobyte", "kilobytes"),
    ("TB", "terabyte", "terabytes"),
    ("km", "kilometer", "kilometers"),
    ("cm", "centimeter", "centimeters"),
    ("mm", "millimeter", "millimeters"),
    ("kg", "kilogram", "kilograms"),
    ("mg", "milligram", "milligrams"),
    ("lbs", "pound", "pounds"),
    ("lb", "pound", "pounds"),
    ("ft", "foot", "feet"),
    ("ms", "millisecond", "milliseconds"),
    ("mins", "minute", "minutes"),
    ("min", "minute", "minutes"),
    ("hrs", "hour", "hours"),
    ("hr", "hour", "hours"),
    ("sec", "second", "seconds"),
    ("kW", "kilowatt", "kilowatts"),
    ("dB", "decibel", "decibels"),
    ("W", "watt", "watts"),
    ("V", "volt", "volts"),
    ("USD", "US dollar", "US dollars"),
    ("EUR", "euro", "euros"),
    ("GBP", "pound", "pounds"),
    ("INR", "rupee", "rupees"),
];

struct Num {
    int: String,
    frac: Option<String>,
    dotted: Vec<String>,
    grouped: bool,
}

fn digits_at(c: &[char], mut i: usize, into: &mut String) -> usize {
    while let Some(&d) = c.get(i).filter(|d| d.is_ascii_digit()) {
        into.push(d);
        i += 1;
    }
    i
}

fn parse_number(c: &[char], start: usize) -> (Num, usize) {
    let mut int = String::new();
    let mut grouped = false;
    let mut i = digits_at(c, start, &mut int);
    while c.get(i) == Some(&',')
        && (1..=3).all(|k| c.get(i + k).is_some_and(char::is_ascii_digit))
        && !c.get(i + 4).is_some_and(char::is_ascii_digit)
    {
        grouped = true;
        i = digits_at(c, i + 1, &mut int);
    }
    let mut groups = Vec::new();
    while c.get(i) == Some(&'.') && c.get(i + 1).is_some_and(char::is_ascii_digit) {
        let mut group = String::new();
        i = digits_at(c, i + 1, &mut group);
        groups.push(group);
    }
    let (frac, dotted) = match groups.len() {
        0 => (None, Vec::new()),
        1 => (groups.pop(), Vec::new()),
        _ => {
            let mut all = vec![int.clone()];
            all.extend(groups);
            (None, all)
        }
    };
    (
        Num {
            int,
            frac,
            dotted,
            grouped,
        },
        i,
    )
}

/// Reads the number (with currency, unit, range, time or fraction) at `start`.
fn number(c: &[char], start: usize, out: &mut String) -> usize {
    let currency = c.get(start).copied().filter(|&ch| is_currency(ch));
    let begin = start + usize::from(currency.is_some());
    if currency.is_none()
        && let Some(end) = iso_date(c, begin, out)
    {
        return end;
    }
    if currency.is_none()
        && let Some(end) = code(c, begin, out)
    {
        return end;
    }
    let (num, mut i) = parse_number(c, begin);
    if !num.dotted.is_empty() {
        let parts: Vec<String> = num.dotted.iter().map(|p| cardinal_text(p)).collect();
        say(out, &parts.join(" dot "));
        return i;
    }
    if currency.is_none()
        && num.frac.is_none()
        && num.int.len() <= 2
        && c.get(i) == Some(&':')
        && let Some(end) = time(c, &num.int, i, out)
    {
        return end;
    }
    if let Some(sym) = currency {
        i = money(c, sym, &num, i, out);
    } else if c.get(i) == Some(&'/') && c.get(i + 1).is_some_and(char::is_ascii_digit) {
        i = slashed(c, &num, i, out);
    } else {
        i = plain_number(c, &num, i, out);
    }
    if matches!(c.get(i), Some('-' | '\u{2013}' | '\u{2014}'))
        && c.get(i + 1)
            .is_some_and(|&n| n.is_ascii_digit() || is_currency(n))
    {
        say(out, "to");
        i += 1;
    }
    i
}

fn value(digits: &str) -> Option<u64> {
    if digits.len() > 15 {
        return None;
    }
    digits.parse().ok()
}

/// "2026-12-14" as "December fourteenth, twenty twenty-six".
fn iso_date(c: &[char], i: usize, out: &mut String) -> Option<usize> {
    let shape = [4usize, 2, 2];
    let mut parts = Vec::new();
    let mut at = i;
    for (k, &len) in shape.iter().enumerate() {
        let mut part = String::new();
        let end = digits_at(c, at, &mut part);
        if part.len() != len {
            return None;
        }
        parts.push(value(&part)?);
        at = end;
        if k < 2 {
            if c.get(at) != Some(&'-') {
                return None;
            }
            at += 1;
        }
    }
    let (&year, &month, &day) = (parts.first()?, parts.get(1)?, parts.get(2)?);
    let name = MONTHS.get(usize::try_from(month).ok()?.checked_sub(1)?)?;
    if !(1..=31).contains(&day) {
        return None;
    }
    say(
        out,
        &format!(
            "{name} {}, {}",
            ordinal(&cardinal(day)),
            year_or_cardinal(year)
        ),
    );
    Some(at)
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Digit groups joined by dashes (phone numbers, codes): read digit by digit.
fn code(c: &[char], i: usize, out: &mut String) -> Option<usize> {
    let mut groups = Vec::new();
    let mut at = i;
    loop {
        let mut group = String::new();
        let end = digits_at(c, at, &mut group);
        if group.is_empty() {
            return None;
        }
        groups.push(group);
        at = end;
        if c.get(at) == Some(&'-') && c.get(at + 1).is_some_and(char::is_ascii_digit) {
            at += 1;
        } else {
            break;
        }
    }
    if groups.len() < 3 {
        return None;
    }
    let spoken: Vec<String> = groups.iter().map(|g| digit_by_digit(g)).collect();
    say(out, &spoken.join(", "));
    Some(at)
}

fn time(c: &[char], hour: &str, colon: usize, out: &mut String) -> Option<usize> {
    let mut minute = String::new();
    let end = digits_at(c, colon + 1, &mut minute);
    if minute.len() != 2 {
        return None;
    }
    let (h, m) = (value(hour)?, value(&minute)?);
    if h > 24 || m > 59 {
        return None;
    }
    let (marker, end) = am_pm(c, end);
    let mut said = cardinal(h);
    if m == 0 {
        if marker.is_none() {
            said.push_str(" o'clock");
        }
    } else if m < 10 {
        said.push_str(" oh ");
        said.push_str(&cardinal(m));
    } else {
        said.push(' ');
        said.push_str(&cardinal(m));
    }
    if let Some(marker) = marker {
        said.push(' ');
        said.push_str(marker);
    }
    say(out, &said);
    Some(end)
}

fn am_pm(c: &[char], i: usize) -> (Option<&'static str>, usize) {
    let at = if c.get(i) == Some(&' ') { i + 1 } else { i };
    for (forms, said) in [(["a.m.", "am"], "A M"), (["p.m.", "pm"], "P M")] {
        for form in forms {
            let len = form.len();
            let matches = form
                .chars()
                .enumerate()
                .all(|(k, f)| c.get(at + k).is_some_and(|ch| ch.to_ascii_lowercase() == f));
            if matches && !c.get(at + len).is_some_and(|n| n.is_alphanumeric()) {
                return (Some(said), at + len);
            }
        }
    }
    (None, i)
}

fn money(c: &[char], sym: char, num: &Num, mut i: usize, out: &mut String) -> usize {
    let (one, many, small_one, small_many) = currency_names(sym);
    let mut scale = match c.get(i) {
        Some('k' | 'K') if !c.get(i + 1).is_some_and(|n| n.is_alphabetic()) => Some("thousand"),
        Some('M') if !c.get(i + 1).is_some_and(|n| n.is_alphabetic()) => Some("million"),
        Some('B') if !c.get(i + 1).is_some_and(|n| n.is_alphabetic()) => Some("billion"),
        _ => None,
    };
    if scale.is_some() {
        i += 1;
    } else if c.get(i) == Some(&' ') {
        for word in ["thousand", "million", "billion", "trillion"] {
            let len = word.len();
            let found: String = c.get(i + 1..i + 1 + len).unwrap_or(&[]).iter().collect();
            if found.eq_ignore_ascii_case(word)
                && !c.get(i + 1 + len).is_some_and(|n| n.is_alphabetic())
            {
                scale = Some(word);
                i += 1 + len;
                break;
            }
        }
    }
    let whole = cardinal_text(&num.int);
    let said = match (&num.frac, scale) {
        (frac, Some(scale)) => {
            let point = frac.as_deref().map(point_digits).unwrap_or_default();
            format!("{whole}{point} {scale} {many}")
        }
        (Some(cents), None) if cents.len() == 2 => {
            let count = value(cents).unwrap_or(0);
            let small = if count == 1 { small_one } else { small_many };
            let cents = cardinal(count);
            match value(&num.int) {
                Some(0) => format!("{cents} {small}"),
                Some(1) => format!("one {one} and {cents} {small}"),
                _ => format!("{whole} {many} and {cents} {small}"),
            }
        }
        (Some(frac), None) => format!("{whole}{} {many}", point_digits(frac)),
        (None, None) if value(&num.int) == Some(1) => format!("one {one}"),
        (None, None) => format!("{whole} {many}"),
    };
    say(out, &said);
    i
}

/// "3/4" is "three quarters", "8/10" is "eight out of ten"; three parts
/// (a date) are read as numbers.
fn slashed(c: &[char], first: &Num, slash: usize, out: &mut String) -> usize {
    let (second, mut i) = parse_number(c, slash + 1);
    if c.get(i) == Some(&'/') && c.get(i + 1).is_some_and(char::is_ascii_digit) {
        let (third, end) = parse_number(c, i + 1);
        i = end;
        let year = value(&third.int).map_or_else(|| cardinal_text(&third.int), year_or_cardinal);
        say(
            out,
            &format!(
                "{} {} {year}",
                cardinal_text(&first.int),
                cardinal_text(&second.int)
            ),
        );
        return i;
    }
    let (top, bottom) = (value(&first.int), value(&second.int));
    let said = match (top, bottom, &first.frac, &second.frac) {
        (Some(top), Some(bottom @ 2..=4), None, None) if top <= 20 => {
            let plural = top != 1;
            let name = match (bottom, plural) {
                (2, false) => "half".to_string(),
                (2, true) => "halves".to_string(),
                (4, false) => "quarter".to_string(),
                (4, true) => "quarters".to_string(),
                (_, false) => "third".to_string(),
                (_, true) => "thirds".to_string(),
            };
            format!("{} {name}", cardinal(top))
        }
        _ => format!(
            "{} out of {}",
            decimal(&first.int, first.frac.as_deref()),
            decimal(&second.int, second.frac.as_deref())
        ),
    };
    say(out, &said);
    i
}

fn plain_number(c: &[char], num: &Num, i: usize, out: &mut String) -> usize {
    let next = c.get(i).copied();
    let after = |k: usize| c.get(i + k).copied();
    let letter_free = |k: usize| !after(k).is_some_and(char::is_alphabetic);
    let n = value(&num.int);
    let whole = || decimal(&num.int, num.frac.as_deref());
    let singular = num.frac.is_none() && n == Some(1);
    match next {
        Some('%') => {
            say(out, &format!("{} percent", whole()));
            return i + 1;
        }
        Some('\u{b0}' | '\u{ba}') => {
            let (scale, len) = match after(1) {
                Some('C') if letter_free(2) => (" Celsius", 2),
                Some('F') if letter_free(2) => (" Fahrenheit", 2),
                _ => ("", 1),
            };
            let unit = if singular { "degree" } else { "degrees" };
            say(out, &format!("{} {unit}{scale}", whole()));
            return i + len;
        }
        Some('x' | '\u{d7}') if letter_free(1) => {
            say(out, &format!("{} times", whole()));
            return i + 1;
        }
        Some('k') if letter_free(1) => {
            say(out, &format!("{} thousand", whole()));
            return i + 1;
        }
        Some('M') if letter_free(1) => {
            say(out, &format!("{} million", whole()));
            return i + 1;
        }
        _ => {}
    }
    if num.frac.is_none() && !num.grouped {
        let suffix: String = c
            .get(i..i + 2)
            .unwrap_or(&[])
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if ["st", "nd", "rd", "th"].contains(&suffix.as_str()) && letter_free(2) {
            say(out, &ordinal(&cardinal_text(&num.int)));
            return i + 2;
        }
        if next == Some('s')
            && letter_free(1)
            && num.int.len() == 4
            && num.int.ends_with('0')
            && let Some(year) = n.filter(|y| (1100..=2099).contains(y))
        {
            say(out, &plural(&year_words(year)));
            return i + 1;
        }
    }
    let gap = usize::from(next == Some(' '));
    for &(unit, one, many) in UNITS {
        let len = unit.chars().count();
        let found = c.get(i + gap..i + gap + len);
        if found.is_some_and(|f| f.iter().copied().eq(unit.chars())) && letter_free(gap + len) {
            let name = if singular { one } else { many };
            say(out, &format!("{} {name}", whole()));
            return i + gap + len;
        }
    }
    let four = num.int.len() == 4 && !num.grouped && num.frac.is_none();
    // Model numbers are said in pairs: "5600H" is "fifty-six hundred H",
    // "RTX 4090" is "RTX forty ninety".
    let model_number = four
        && !num.int.starts_with('0')
        && (next.is_some_and(char::is_alphabetic)
            || after_capitals(c, i.saturating_sub(num.int.len())));
    let said = match n {
        Some(year @ 1100..=2099) if four => year_words(year),
        Some(code) if model_number => year_words(code),
        _ => whole(),
    };
    say(out, &said);
    i
}

/// True if `start` follows a word of two or more capitals ("RTX 4090").
fn after_capitals(c: &[char], start: usize) -> bool {
    let Some(before) = start.checked_sub(1).and_then(|end| c.get(..end)) else {
        return false;
    };
    if start.checked_sub(1).and_then(|k| c.get(k)) != Some(&' ') {
        return false;
    }
    let word: Vec<char> = before
        .iter()
        .rev()
        .take_while(|ch| ch.is_alphabetic())
        .copied()
        .collect();
    word.len() >= 2 && word.iter().all(|ch| ch.is_uppercase())
}

fn symbol(c: &[char], i: usize, out: &mut String) -> usize {
    let Some(&ch) = c.get(i) else {
        return i + 1;
    };
    let prev = i.checked_sub(1).and_then(|p| c.get(p)).copied();
    let next = c.get(i + 1).copied();
    let digit_next = next.is_some_and(|n| n.is_ascii_digit() || is_currency(n));
    let spaced = prev == Some(' ') && next == Some(' ');
    let alpha = |ch: Option<char>| ch.is_some_and(char::is_alphabetic);
    match (ch, next) {
        ('-' | '=', Some('>')) => say(out, "to"),
        ('<', Some('=')) => say(out, "at most"),
        ('>', Some('=')) => say(out, "at least"),
        ('!', Some('=')) => say(out, "is not"),
        ('=', Some('=')) => say(out, "equals"),
        ('<', Some('-')) => out.push(' '),
        _ => {
            match ch {
                '~' | '\u{2248}' if digit_next => say(out, "about"),
                '-' | '\u{2212}' if digit_next && !prev.is_some_and(char::is_alphanumeric) => {
                    say(out, "minus");
                }
                '-' if spaced => out.push_str(", "),
                '\u{2013}' | '\u{2014}' => out.push_str(", "),
                '&' => say(out, "and"),
                '+' => say(out, "plus"),
                '=' => say(out, "equals"),
                '<' if spaced => say(out, "less than"),
                '>' if spaced => say(out, "greater than"),
                '\u{2192}' | '\u{21d2}' | '\u{279c}' | '\u{27f6}' => say(out, "to"),
                '\u{2265}' => say(out, "at least"),
                '\u{2264}' => say(out, "at most"),
                '\u{2260}' => say(out, "is not"),
                '\u{d7}' => say(out, "times"),
                '\u{f7}' => say(out, "divided by"),
                '\u{b1}' => say(out, "plus or minus"),
                '@' if alpha(prev) && next.is_some_and(char::is_alphanumeric) => say(out, "at"),
                '#' if digit_next => say(out, "number"),
                '%' => say(out, "percent"),
                '\u{b0}' => say(out, "degrees"),
                '^' if prev.is_some_and(|p| p.is_ascii_digit()) && digit_next => {
                    say(out, "to the power of");
                }
                '/' if prev.is_some_and(char::is_lowercase)
                    && next.is_some_and(char::is_lowercase) =>
                {
                    say(out, "or");
                }
                '.' if next.is_some_and(|n| n.is_ascii_digit())
                    && !prev.is_some_and(char::is_alphanumeric) =>
                {
                    let mut digits = String::new();
                    let end = digits_at(c, i + 1, &mut digits);
                    say(out, point_digits(&digits).trim());
                    return end;
                }
                '.' if alpha(prev) && alpha(next) => {
                    let left = c
                        .get(..i)
                        .unwrap_or(&[])
                        .iter()
                        .rev()
                        .take_while(|ch| ch.is_alphabetic())
                        .count();
                    let right = c
                        .get(i + 1..)
                        .unwrap_or(&[])
                        .iter()
                        .take_while(|ch| ch.is_alphabetic())
                        .count();
                    let dot_at = |k: Option<usize>| k.and_then(|k| c.get(k)) == Some(&'.');
                    let initials = (left == 1 && dot_at(i.checked_sub(2)))
                        || (right == 1 && dot_at(Some(i + 2)));
                    if initials && left == 1 && right == 1 {
                        out.push(' ');
                    } else {
                        say(out, "dot");
                    }
                }
                // The stop after initials ("U.S. team") is not a sentence end.
                '.' if alpha(prev)
                    && i.checked_sub(2).and_then(|k| c.get(k)) == Some(&'.')
                    && c.get(i + 1..)
                        .unwrap_or(&[])
                        .iter()
                        .find(|n| !n.is_whitespace())
                        .is_some_and(|n| n.is_lowercase()) =>
                {
                    out.push(' ');
                }
                '.' | ',' | '!' | '?' => out.push(ch),
                '\u{2026}' => out.push('.'),
                ';' | ':' | '(' | ')' | '|' => out.push_str(", "),
                _ => out.push(' '),
            }
            return i + 1;
        }
    }
    i + 2
}

const SMALL: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn below_thousand(n: u64, out: &mut Vec<String>) {
    let hundreds = n / 100;
    let rest = n % 100;
    if hundreds > 0 {
        out.push(format!(
            "{} hundred",
            SMALL.get(hundreds as usize).unwrap_or(&"")
        ));
    }
    if rest >= 20 {
        let tens = TENS.get((rest / 10) as usize).unwrap_or(&"");
        match rest % 10 {
            0 => out.push((*tens).to_string()),
            unit => out.push(format!(
                "{tens}-{}",
                SMALL.get(unit as usize).unwrap_or(&"")
            )),
        }
    } else if rest > 0 {
        out.push((*SMALL.get(rest as usize).unwrap_or(&"")).to_string());
    }
}

/// `n` in words: 1205 is "one thousand two hundred five".
pub fn cardinal(n: u64) -> String {
    if n == 0 {
        return "zero".into();
    }
    let mut parts = Vec::new();
    let scales = [
        (1_000_000_000_000, "trillion"),
        (1_000_000_000, "billion"),
        (1_000_000, "million"),
        (1_000, "thousand"),
    ];
    let mut rest = n;
    for (size, name) in scales {
        if rest >= size {
            below_thousand(rest / size, &mut parts);
            parts.push(name.to_string());
            rest %= size;
        }
    }
    below_thousand(rest, &mut parts);
    parts.join(" ")
}

/// A digit string in words; leading zeros and very long numbers are read
/// digit by digit.
fn cardinal_text(digits: &str) -> String {
    match value(digits) {
        Some(n) if !(digits.len() > 1 && digits.starts_with('0')) => cardinal(n),
        _ => digit_by_digit(digits),
    }
}

fn digit_by_digit(digits: &str) -> String {
    digits
        .chars()
        .filter_map(|d| d.to_digit(10))
        .map(|d| *SMALL.get(d as usize).unwrap_or(&""))
        .collect::<Vec<_>>()
        .join(" ")
}

fn point_digits(frac: &str) -> String {
    format!(" point {}", digit_by_digit(frac))
}

fn decimal(int: &str, frac: Option<&str>) -> String {
    let mut said = cardinal_text(int);
    if let Some(frac) = frac {
        said.push_str(&point_digits(frac));
    }
    said
}

fn year_or_cardinal(n: u64) -> String {
    if (1100..=2099).contains(&n) {
        year_words(n)
    } else {
        cardinal(n)
    }
}

/// 1999 is "nineteen ninety-nine", 2005 "two thousand five", 2026
/// "twenty twenty-six".
fn year_words(n: u64) -> String {
    if (2000..=2009).contains(&n) {
        return cardinal(n);
    }
    let (high, low) = (n / 100, n % 100);
    match low {
        0 => format!("{} hundred", cardinal(high)),
        1..=9 => format!("{} oh {}", cardinal(high), cardinal(low)),
        _ => format!("{} {}", cardinal(high), cardinal(low)),
    }
}

fn last_word_split(words: &str) -> (&str, &str) {
    match words.rfind([' ', '-']) {
        Some(at) => (
            words.get(..=at).unwrap_or(""),
            words.get(at + 1..).unwrap_or(""),
        ),
        None => ("", words),
    }
}

/// "twenty-one" to "twenty-first".
fn ordinal(words: &str) -> String {
    let (head, last) = last_word_split(words);
    let changed = match last {
        "one" => "first".to_string(),
        "two" => "second".to_string(),
        "three" => "third".to_string(),
        "five" => "fifth".to_string(),
        "eight" => "eighth".to_string(),
        "nine" => "ninth".to_string(),
        "twelve" => "twelfth".to_string(),
        w if w.ends_with('y') => format!("{}ieth", w.get(..w.len() - 1).unwrap_or("")),
        w => format!("{w}th"),
    };
    format!("{head}{changed}")
}

/// "nineteen ninety" to "nineteen nineties".
fn plural(words: &str) -> String {
    let (head, last) = last_word_split(words);
    let changed = match last.strip_suffix('y') {
        Some(stem) => format!("{stem}ies"),
        None => format!("{last}s"),
    };
    format!("{head}{changed}")
}

/// Spaces and punctuation cleaned up: no space before a mark, one mark
/// where several met (the strongest wins), no mark at the start.
fn tidy(text: &str) -> String {
    let rank = |c: char| match c {
        ',' => 0,
        '.' => 1,
        '!' => 2,
        _ => 3,
    };
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if matches!(ch, '.' | ',' | '!' | '?') {
            match out.chars().last() {
                None => {}
                Some(last) if matches!(last, '.' | ',' | '!' | '?') && rank(ch) > rank(last) => {
                    out.pop();
                    out.push(ch);
                }
                Some('.' | ',' | '!' | '?') => {}
                Some(_) => out.push(ch),
            }
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    if out.ends_with(',') {
        out.pop();
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compares without the final stop (a last line always gets one).
    #[track_caller]
    fn check(input: &str, spoken: &str) {
        let said = for_speech(input);
        assert_eq!(
            said.trim_end_matches('.'),
            spoken.trim_end_matches('.'),
            "input: {input:?}"
        );
    }

    #[test]
    fn symbols_become_words() {
        check("~25%", "about twenty-five percent");
        check(
            "It's ~25% faster.",
            "It's about twenty-five percent faster.",
        );
        check("Salt & pepper", "Salt and pepper");
        check("5-10 min", "five to ten minutes");
        check(
            "It's 22°C outside.",
            "It's twenty-two degrees Celsius outside.",
        );
        check("x > 5", "x greater than five");
        check("Open Settings -> Sound.", "Open Settings to Sound.");
        check("and/or", "and or or");
        check("Press Super+Space.", "Press Super plus Space.");
        check("-5 degrees", "minus five degrees");
        check("3x faster", "three times faster");
    }

    #[test]
    fn markdown_and_emoji_are_dropped() {
        check("**Bold** and *soft* 😀", "Bold and soft");
        check("# Title\nSome text", "Title. Some text");
        check(
            "Steps:\n1. Open Files\n2. Click Drive",
            "Steps, Open Files. Click Drive.",
        );
        check("See [the docs](https://x.org/a).", "See the docs.");
        check("Use `ls` here", "Use ls here");
        check(
            "Run this:\n```\nrm -rf /\n```\nDone.",
            "Run this, The code is on screen. Done.",
        );
        check(
            "| Name | Size |\n|---|---|\n| a | 5 GB |",
            "Name, Size. a, five gigabytes.",
        );
    }

    #[test]
    fn numbers_money_and_time() {
        check("1,250 people", "one thousand two hundred fifty people");
        check("3.14", "three point one four");
        check("$5", "five dollars");
        check("$1", "one dollar");
        check("$4.99", "four dollars and ninety-nine cents");
        check("$2M", "two million dollars");
        check("$3.5 billion", "three point five billion dollars");
        check("\u{20ac}20", "twenty euros");
        check("5:30 pm", "five thirty P M");
        check("7:00", "seven o'clock");
        check("9:05 a.m.", "nine oh five A M");
        check(
            "In 1999 and 2026.",
            "In nineteen ninety-nine and twenty twenty-six.",
        );
        check("the 1990s", "the nineteen nineties");
        check("2005", "two thousand five");
        check("21st", "twenty-first");
        check("3/4 cup", "three quarters cup");
        check("8/10", "eight out of ten");
        check("2026-12-14", "December fourteenth, twenty twenty-six");
        check(
            "555-123-4567",
            "five five five, one two three, four five six seven",
        );
        check("16 GB", "sixteen gigabytes");
        check("1 GB", "one gigabyte");
        check(
            "192.168.1.1",
            "one hundred ninety-two dot one hundred sixty-eight dot one dot one",
        );
        check("007", "zero zero seven");
        check("100 km/h", "one hundred kilometers per hour");
        check("#1 pick", "number one pick");
        check("Ryzen 5 5600H", "Ryzen five fifty-six hundred H");
        check("RTX 4090", "RTX forty ninety");
        check("over 5000 people", "over five thousand people");
        check("7800X3D", "seventy-eight hundred X three D");
    }

    #[test]
    fn abbreviations_and_addresses() {
        check("Fruit, e.g. apples.", "Fruit, for example apples.");
        check("Apples, pears, etc. Then", "Apples, pears, and so on. Then");
        check("Go to https://www.github.com/x/y.", "Go to github dot com.");
        check(
            "Mail me at a.b@mail.com",
            "Mail me at a dot b at mail dot com",
        );
        check("The U.S. team", "The U S team");
        check("AerOS is OK", "Air O S is okay");
        check("I use C++ and C#", "I use C plus plus and C sharp");
        check("open 24/7", "open twenty-four seven");
    }

    #[test]
    fn sentences_stream_in_pieces() {
        let mut s = Sentences::default();
        let mut got = Vec::new();
        for piece in [
            "It is ",
            "3.5 km",
            " away. Mr. Smith ",
            "lives there! It",
            "'s ~25%",
        ] {
            got.extend(s.push(piece));
        }
        got.extend(s.finish());
        let got: Vec<String> = got.into_iter().map(|piece| piece.said).collect();
        assert_eq!(
            got,
            [
                "It is three point five kilometers away.",
                "Mr. Smith lives there!",
                "It's about twenty-five percent.",
            ]
        );
    }

    #[test]
    fn code_blocks_wait_until_closed() {
        let mut s = Sentences::default();
        let mut got = Vec::new();
        for piece in [
            "Try this:\n```\nlet x = 1;\n",
            "x.y();\n```\n",
            "That's it.",
        ] {
            got.extend(s.push(piece));
        }
        got.extend(s.finish());
        let got: Vec<String> = got.into_iter().map(|piece| piece.said).collect();
        assert_eq!(got, ["Try this.", "The code is on screen.", "That's it."]);
    }

    #[test]
    fn long_text_without_stops_is_cut() {
        let mut s = Sentences::default();
        let long = "word, ".repeat(120);
        let got = s.push(&long);
        assert!(!got.is_empty());
        assert!(got.iter().all(|g| g.text.len() <= MAX_CHUNK));
    }

    /// Clauses come out on their own, short ones wait, and the written text
    /// comes back whole.
    #[test]
    fn clauses_are_pieces() {
        let text = "Well, honestly, the sky is blue because of the air, and the sun \
                    costs 1,000 dollars. Right? Yes, it does";
        let mut s = Sentences::default();
        let mut got = Vec::new();
        for ch in text.chars() {
            got.extend(s.push(&ch.to_string()));
        }
        got.extend(s.finish());
        let written: String = got.iter().map(|piece| piece.text.as_str()).collect();
        assert_eq!(written, text);
        assert_eq!(
            got[0].said,
            "Well, honestly, the sky is blue because of the air,"
        );
        assert_eq!(got[1].said, "and the sun costs one thousand dollars.");
        assert_eq!(got[2].said, "Right?");
        let mut joined = Sentences::default();
        let cut = joined
            .push("Something about their calm and quiet nature makes me smile and they know it");
        assert_eq!(cut.len(), 1);
        assert_eq!(
            cut[0].said,
            "Something about their calm and quiet nature makes me smile,"
        );
        assert_eq!(got.len(), 4);
        let (_, before_last) = got.split_last().unwrap();
        assert!(before_last.iter().all(|piece| piece.text.ends_with(' ')));
    }

    #[test]
    fn nothing_panics_on_odd_input() {
        for input in [
            "",
            ".",
            "$",
            "$.",
            "1/",
            "1/0",
            "99:99",
            "12:",
            "-",
            "->",
            "°",
            "1°",
            "[",
            "[a](",
            "```",
            "|",
            "a.",
            ".5",
            "9999999999999999999999",
            "1,2,3",
            "3.",
            "0/0/0",
            "e.g",
            "\u{301}\u{200d}",
            "１２",
            "٣",
        ] {
            let _ = for_speech(input);
            let mut s = Sentences::default();
            let _ = s.push(input);
            let _ = s.finish();
        }
    }
}
