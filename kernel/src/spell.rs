//! English spellcheck over the SCOWL word list (American + British spellings),
//! built by tools/make_dict.py: sorted lowercase words, front-coded in blocks
//! of 32 (see that script for the format).

use crate::sync::TicketLock;

static WORDS: &[u8] = include_bytes!("../../assets/dict/words.bin");
const BLOCK_MAX: usize = 4096;
const WORD_MAX: usize = 31;

static BLOCKS: TicketLock<(usize, [u32; BLOCK_MAX])> = TicketLock::new((0, [0; BLOCK_MAX]));

fn blocks() -> crate::sync::TicketGuard<'static, (usize, [u32; BLOCK_MAX])> {
    let mut index = BLOCKS.lock();
    if index.0 == 0 {
        let mut at = 0;
        let mut count = 0;
        while at < WORDS.len() && index.0 < BLOCK_MAX {
            if count % 32 == 0 {
                let slot = index.0;
                index.1[slot] = at as u32;
                index.0 += 1;
            }
            while at < WORDS.len() && WORDS[at] != b'\n' {
                at += 1;
            }
            at += 1;
            count += 1;
        }
    }
    index
}

fn first_word(offset: usize) -> &'static [u8] {
    let start = offset + 1;
    let end = WORDS[start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(WORDS.len(), |n| start + n);
    &WORDS[start..end]
}

fn lookup(target: &[u8]) -> bool {
    let index = blocks();
    let starts = &index.1[..index.0];
    let block = match starts.binary_search_by(|&offset| first_word(offset as usize).cmp(target)) {
        Ok(_) => return true,
        Err(0) => return false,
        Err(next) => next - 1,
    };
    let mut at = starts[block] as usize;
    let end = starts.get(block + 1).map_or(WORDS.len(), |&o| o as usize);
    let mut word = [0u8; WORD_MAX + 1];
    while at < end {
        let mut len = (WORDS[at] & 0x7f) as usize;
        at += 1;
        while at < WORDS.len() && WORDS[at] != b'\n' {
            if len < word.len() {
                word[len] = WORDS[at];
                len += 1;
            }
            at += 1;
        }
        at += 1;
        match word[..len].cmp(target) {
            core::cmp::Ordering::Equal => return true,
            core::cmp::Ordering::Greater => return false,
            core::cmp::Ordering::Less => {}
        }
    }
    false
}

fn lower(word: &str, out: &mut [u8; WORD_MAX + 1]) -> Option<usize> {
    let bytes = word.as_bytes();
    if bytes.len() > WORD_MAX {
        return None;
    }
    for (slot, &b) in out.iter_mut().zip(bytes) {
        *slot = b.to_ascii_lowercase();
    }
    Some(bytes.len())
}

/// Whether a word (letters and apostrophes, as `words` yields them) should
/// be flagged. Short words, acronyms and words with digits pass.
pub fn misspelled(word: &str) -> bool {
    let word = word.trim_matches('\'');
    let bytes = word.as_bytes();
    if bytes.len() < 2 || !bytes.iter().all(|b| b.is_ascii_alphabetic() || *b == b'\'') {
        return false;
    }
    if bytes.iter().all(|b| b.is_ascii_uppercase()) {
        return false;
    }
    let mut buffer = [0u8; WORD_MAX + 1];
    let Some(len) = lower(word, &mut buffer) else {
        return false;
    };
    if lookup(&buffer[..len]) {
        return false;
    }
    for suffix in [&b"'s"[..], b"s'"] {
        if len > 2 && buffer[..len].ends_with(suffix) {
            let base = if suffix == b"s'" { len - 1 } else { len - 2 };
            if lookup(&buffer[..base]) {
                return false;
            }
        }
    }
    true
}

/// The words in `text` with their byte offsets.
pub fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut at = 0;
    core::iter::from_fn(move || {
        while at < bytes.len() && !bytes[at].is_ascii_alphanumeric() {
            at += 1;
        }
        if at >= bytes.len() {
            return None;
        }
        let start = at;
        while at < bytes.len()
            && (bytes[at].is_ascii_alphanumeric()
                || (bytes[at] == b'\'' && bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic)))
        {
            at += 1;
        }
        Some((start, &text[start..at]))
    })
}

/// The closest known word one edit away (swap, drop, change or add a
/// letter), with the first letter's case kept.
pub fn suggest(word: &str, out: &mut [u8; WORD_MAX + 1]) -> Option<usize> {
    let mut source = [0u8; WORD_MAX + 1];
    let len = lower(word, &mut source)?;
    let source = &source[..len];
    let mut candidate = [0u8; WORD_MAX + 1];
    let mut found = None;
    let mut check = |candidate: &[u8]| {
        if found.is_none() && candidate.len() > 1 && lookup(candidate) {
            out[..candidate.len()].copy_from_slice(candidate);
            found = Some(candidate.len());
        }
    };
    for at in 0..len.saturating_sub(1) {
        candidate[..len].copy_from_slice(source);
        candidate.swap(at, at + 1);
        check(&candidate[..len]);
    }
    for at in 0..len {
        for letter in b'a'..=b'z' {
            if letter != source[at] {
                candidate[..len].copy_from_slice(source);
                candidate[at] = letter;
                check(&candidate[..len]);
            }
        }
    }
    for at in 0..len {
        candidate[..at].copy_from_slice(&source[..at]);
        candidate[at..len - 1].copy_from_slice(&source[at + 1..]);
        check(&candidate[..len - 1]);
    }
    if len < WORD_MAX {
        for at in 0..=len {
            for letter in b'a'..=b'z' {
                candidate[..at].copy_from_slice(&source[..at]);
                candidate[at] = letter;
                candidate[at + 1..len + 1].copy_from_slice(&source[at..]);
                check(&candidate[..len + 1]);
            }
        }
    }
    let found = found?;
    if word.as_bytes()[0].is_ascii_uppercase() {
        out[0] = out[0].to_ascii_uppercase();
    }
    Some(found)
}
