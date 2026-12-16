//! English text to the phonemes Aero's voice reads: misaki's US lexicon
//! (Apache 2.0) the way misaki uses it, CMUdict for names it lacks, and
//! the letters spelled out when nothing knows a word. No part-of-speech
//! tagger: words said differently by their role take their usual form.
//! Numbers and symbols are words already (`speech::for_speech`).

use std::collections::HashMap;
use std::io;

const PRIMARY: char = 'ˈ';
const SECONDARY: char = 'ˌ';
const VOWELS: &str = "AIOQWYaiuæɑɒɔəɛɜɪʊʌᵻ";
const CONSONANTS: &str = "bdfhjklmnpstvwzðŋɡɹɾʃʒʤʧθ";
const DIPHTHONGS: &str = "AIOQWYʤʧ";
const US_TAUS: &str = "AIOWYiuæɑəɛɪɹʊʌ";
/// Punctuation the voice pauses or changes its tune for.
const PUNCTUATION: &str = ";:,.!?—…\"“”";
const NOT_QUOTES: &str = ";:,.!?—…";

#[derive(Clone)]
enum Entry {
    Plain(String),
    /// By part of speech; `DEFAULT` first.
    Tagged(Vec<(String, Option<String>)>),
}

pub struct Lexicon {
    gold: HashMap<String, Entry>,
    silver: HashMap<String, Entry>,
    cmu: HashMap<String, String>,
}

fn is_vowel(c: char) -> bool {
    VOWELS.contains(c)
}

/// misaki's `apply_stress`.
fn apply_stress(ps: &str, stress: Option<f32>) -> String {
    let Some(stress) = stress else {
        return ps.to_string();
    };
    let has = |c: char| ps.contains(c);
    let restress = |ps: String| {
        // A stress mark moves to just before the vowel after it.
        let chars: Vec<char> = ps.chars().collect();
        let mut keyed: Vec<(f32, char)> = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| (i as f32, c))
            .collect();
        for (i, &c) in chars.iter().enumerate() {
            if (c == PRIMARY || c == SECONDARY)
                && let Some(j) = (i..chars.len()).find(|&j| is_vowel(chars[j]))
            {
                keyed[i].0 = j as f32 - 0.5;
            }
        }
        keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
        keyed.into_iter().map(|(_, c)| c).collect::<String>()
    };
    let any_vowel = ps.chars().any(is_vowel);
    if stress < -1.0 {
        ps.replace([PRIMARY, SECONDARY], "")
    } else if stress == -1.0 || ((stress == 0.0 || stress == -0.5) && has(PRIMARY)) {
        ps.replace(SECONDARY, "")
            .replace(PRIMARY, &SECONDARY.to_string())
    } else if (stress == 0.0 || stress == 0.5 || stress == 1.0) && !has(PRIMARY) && !has(SECONDARY)
    {
        if !any_vowel {
            return ps.to_string();
        }
        restress(format!("{SECONDARY}{ps}"))
    } else if stress >= 1.0 && !has(PRIMARY) && has(SECONDARY) {
        ps.replace(SECONDARY, &PRIMARY.to_string())
    } else if stress > 1.0 && !has(PRIMARY) && !has(SECONDARY) {
        if !any_vowel {
            return ps.to_string();
        }
        restress(format!("{PRIMARY}{ps}"))
    } else {
        ps.to_string()
    }
}

fn weight(ps: &str) -> usize {
    ps.chars()
        .map(|c| if DIPHTHONGS.contains(c) { 2 } else { 1 })
        .sum()
}

fn lexicon_letters(word: &str) -> bool {
    word.chars()
        .all(|c| c == '\'' || c == '-' || c.is_ascii_alphabetic())
}

impl Lexicon {
    /// Reads `lexicon.txt` (build/lexicon-export.py).
    pub fn load(path: &str) -> io::Result<Lexicon> {
        let text = std::fs::read_to_string(path)?;
        let mut lexicon = Lexicon {
            gold: HashMap::new(),
            silver: HashMap::new(),
            cmu: HashMap::new(),
        };
        let mut part = "";
        for line in text.lines() {
            if let Some(name) = line.strip_prefix('#') {
                part = if name == "gold" || name == "silver" || name == "cmu" {
                    name
                } else {
                    ""
                };
                continue;
            }
            let Some((word, value)) = line.split_once('\t') else {
                continue;
            };
            if word.len() > 64 || value.len() > 128 {
                continue;
            }
            let entry = if value.contains('=') && value.contains("DEFAULT=") {
                Entry::Tagged(
                    value
                        .split('|')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(tag, ps)| {
                            (tag.to_string(), (!ps.is_empty()).then(|| ps.to_string()))
                        })
                        .collect(),
                )
            } else {
                Entry::Plain(value.to_string())
            };
            match part {
                "gold" => {
                    lexicon.gold.insert(word.to_string(), entry);
                }
                "silver" => {
                    lexicon.silver.insert(word.to_string(), entry);
                }
                "cmu" => {
                    if let Entry::Plain(ps) = entry {
                        lexicon.cmu.insert(word.to_string(), ps);
                    }
                }
                _ => {}
            }
        }
        if lexicon.gold.len() < 1_000 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the word list is too short",
            ));
        }
        Ok(lexicon)
    }

    fn gold_plain(&self, word: &str) -> Option<String> {
        match self.gold.get(word)? {
            Entry::Plain(ps) => Some(ps.clone()),
            Entry::Tagged(forms) => forms
                .iter()
                .find(|(t, _)| t == "DEFAULT")
                .and_then(|(_, p)| p.clone()),
        }
    }

    fn is_known(&self, word: &str) -> bool {
        if self.gold.contains_key(word) || self.silver.contains_key(word) {
            return true;
        }
        if !word.chars().all(|c| c.is_alphabetic()) || !lexicon_letters(word) {
            return false;
        }
        if word.chars().count() == 1 {
            return true;
        }
        if word == word.to_uppercase() && self.gold.contains_key(&word.to_lowercase()) {
            return true;
        }
        let rest: String = word.chars().skip(1).collect();
        rest == rest.to_uppercase()
    }

    /// The letters said one by one ("NASA" when it isn't a word).
    fn spelled(&self, word: &str) -> Option<String> {
        let mut ps = String::new();
        for c in word.chars().filter(|c| c.is_alphabetic()) {
            ps.push_str(&self.gold_plain(&c.to_uppercase().to_string())?);
        }
        let ps = apply_stress(&ps, Some(0.0));
        Some(match ps.rfind(SECONDARY) {
            Some(at) => format!("{}{PRIMARY}{}", &ps[..at], &ps[at + SECONDARY.len_utf8()..]),
            None => ps,
        })
    }

    fn lookup(
        &self,
        word: &str,
        stress: Option<f32>,
        future_vowel: Option<bool>,
    ) -> Option<String> {
        let mut word = word.to_string();
        if word == word.to_uppercase() && !self.gold.contains_key(&word) {
            word = word.to_lowercase();
        }
        let entry = self.gold.get(&word).or_else(|| self.silver.get(&word));
        let ps = match entry {
            Some(Entry::Plain(ps)) => Some(ps.clone()),
            Some(Entry::Tagged(forms)) => {
                let wanted = if future_vowel.is_none() && forms.iter().any(|(t, _)| t == "None") {
                    "None"
                } else {
                    "DEFAULT"
                };
                forms
                    .iter()
                    .find(|(t, _)| t == wanted)
                    .and_then(|(_, p)| p.clone())
            }
            None => None,
        };
        match ps {
            Some(ps) => Some(apply_stress(&ps, stress)),
            None => self.spelled(&word),
        }
    }

    fn with_s(stem: &str) -> String {
        match stem.chars().last() {
            Some(c) if "ptkfθ".contains(c) => format!("{stem}s"),
            Some(c) if "szʃʒʧʤ".contains(c) => format!("{stem}ᵻz"),
            _ => format!("{stem}z"),
        }
    }

    fn with_ed(stem: &str) -> String {
        let chars: Vec<char> = stem.chars().collect();
        match chars.last() {
            Some(c) if "pkfθʃsʧ".contains(*c) => format!("{stem}t"),
            Some('d') => format!("{stem}ᵻd"),
            Some('t') if chars.len() >= 2 && US_TAUS.contains(chars[chars.len() - 2]) => {
                format!("{}ɾᵻd", &stem[..stem.len() - 1])
            }
            Some('t') => format!("{stem}ᵻd"),
            _ => format!("{stem}d"),
        }
    }

    fn with_ing(stem: &str) -> String {
        let chars: Vec<char> = stem.chars().collect();
        if chars.len() > 1
            && chars[chars.len() - 1] == 't'
            && US_TAUS.contains(chars[chars.len() - 2])
        {
            format!("{}ɾɪŋ", &stem[..stem.len() - 1])
        } else {
            format!("{stem}ɪŋ")
        }
    }

    fn stems(&self, word: &str, stress: Option<f32>, vowel: Option<bool>) -> Option<String> {
        let known = |w: &str| self.is_known(w);
        let n = word.len();
        let s_stem =
            if n > 2 && word.ends_with('s') && !word.ends_with("ss") && known(&word[..n - 1]) {
                Some(word[..n - 1].to_string())
            } else if (word.ends_with("'s") || (n > 4 && word.ends_with("es")))
                && known(&word[..n - 2])
            {
                Some(word[..n - 2].to_string())
            } else if n > 4 && word.ends_with("ies") && known(&format!("{}y", &word[..n - 3])) {
                Some(format!("{}y", &word[..n - 3]))
            } else {
                None
            };
        if let Some(stem) = s_stem {
            return self
                .lookup(&stem, stress, vowel)
                .map(|ps| Self::with_s(&ps));
        }
        let ed_stem = if word.ends_with('d') && !word.ends_with("dd") && known(&word[..n - 1]) {
            Some(&word[..n - 1])
        } else if word.ends_with("ed") && !word.ends_with("eed") && known(&word[..n - 2]) {
            Some(&word[..n - 2])
        } else {
            None
        };
        if let Some(stem) = ed_stem {
            return self
                .lookup(stem, stress, vowel)
                .map(|ps| Self::with_ed(&ps));
        }
        if word.ends_with("ing") && n > 4 {
            let bare = &word[..n - 3];
            let doubled = bare.len() >= 2 && {
                let b = bare.as_bytes();
                (b[b.len() - 1] == b[b.len() - 2] && b"bcdgklmnprstvxz".contains(&b[b.len() - 1]))
                    || bare.ends_with("ck")
            };
            let stem = if known(bare) {
                Some(bare.to_string())
            } else if known(&format!("{bare}e")) {
                Some(format!("{bare}e"))
            } else if doubled && known(&word[..n - 4]) {
                Some(word[..n - 4].to_string())
            } else {
                None
            };
            if let Some(stem) = stem {
                let stress = Some(stress.unwrap_or(0.5));
                return self
                    .lookup(&stem, stress, vowel)
                    .map(|ps| Self::with_ing(&ps));
            }
        }
        None
    }

    fn special(&self, word: &str, stress: Option<f32>, vowel: Option<bool>) -> Option<String> {
        Some(match word {
            "a" => "ɐ".into(),
            "am" | "Am" | "AM" => {
                if vowel.is_none() || word != "am" || stress.is_some_and(|s| s > 0.0) {
                    self.gold_plain("am")?
                } else {
                    "ɐm".into()
                }
            }
            "an" | "An" | "AN" => "ɐn".into(),
            "I" => format!("{SECONDARY}I"),
            "to" | "To" => match vowel {
                None => self.gold_plain("to")?,
                Some(false) => "tə".into(),
                Some(true) => "tʊ".into(),
            },
            "the" | "The" => if vowel == Some(true) { "ði" } else { "ðə" }.into(),
            _ => return None,
        })
    }

    /// One word (letters and apostrophes) as misaki says it, or `None`.
    fn word(&self, word: &str, vowel: Option<bool>) -> Option<String> {
        let stress = if word == word.to_lowercase() {
            None
        } else if word == word.to_uppercase() {
            Some(2.0)
        } else {
            Some(0.5)
        };
        let get = |word: &str, stress: Option<f32>| -> Option<String> {
            if let Some(ps) = self.special(word, stress, vowel) {
                return Some(ps);
            }
            if self.is_known(word) {
                return self.lookup(word, stress, vowel);
            }
            if let Some(stem) = word
                .strip_suffix("s'")
                .filter(|_| self.is_known(&format!("{}'s", &word[..word.len() - 2])))
            {
                return self.lookup(&format!("{stem}'s"), stress, vowel);
            }
            if let Some(stem) = word.strip_suffix('\'').filter(|w| self.is_known(w)) {
                return self.lookup(stem, stress, vowel);
            }
            self.stems(word, stress, vowel)
        };
        if let Some(ps) = get(word, stress) {
            return Some(ps);
        }
        if !lexicon_letters(word) {
            return None;
        }
        let rest: String = word.chars().skip(1).collect();
        if word != word.to_lowercase()
            && (word == word.to_uppercase() || rest == rest.to_lowercase())
            && let Some(ps) = get(&word.to_lowercase(), stress)
        {
            return Some(ps);
        }
        None
    }

    /// misaki has nothing: CMUdict (with its possessive), else the letters.
    fn fallback(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        if let Some(ps) = self.cmu.get(&lower) {
            return Some(ps.clone());
        }
        if let Some(stem) = lower.strip_suffix("'s").and_then(|s| self.cmu.get(s)) {
            return Some(Self::with_s(stem));
        }
        self.spelled(word)
    }

    /// A run of text without spaces: whole if known, else its parts joined
    /// with the lighter one's stress lowered (misaki's `resolve_tokens`).
    fn chunk(&self, chunk: &str, vowel: Option<bool>) -> String {
        if let Some(ps) = self.word(chunk, vowel) {
            return ps;
        }
        let parts: Vec<&str> = chunk.split(['-', '_']).filter(|p| !p.is_empty()).collect();
        if parts.len() < 2 {
            return self.fallback(chunk).unwrap_or_default();
        }
        let mut sounds: Vec<String> = Vec::new();
        let mut next_vowel = vowel;
        for part in parts.iter().rev() {
            let ps = self
                .word(part, next_vowel)
                .or_else(|| self.fallback(part))
                .unwrap_or_default();
            next_vowel = future_vowel(&ps, next_vowel);
            sounds.push(ps);
        }
        sounds.reverse();
        let mut ranked: Vec<(bool, usize, usize)> = sounds
            .iter()
            .enumerate()
            .filter(|(_, ps)| !ps.is_empty())
            .map(|(i, ps)| (ps.contains(PRIMARY), weight(ps), i))
            .collect();
        let stressed = ranked.iter().filter(|r| r.0).count();
        if ranked.len() == 2 && parts[ranked[0].2].chars().count() == 1 {
            let i = ranked[1].2;
            sounds[i] = apply_stress(&sounds[i], Some(-0.5));
        } else if ranked.len() >= 2 && stressed > ranked.len().div_ceil(2) {
            ranked.sort();
            for &(_, _, i) in ranked.iter().take(ranked.len() / 2) {
                sounds[i] = apply_stress(&sounds[i], Some(-0.5));
            }
        }
        sounds.concat()
    }

    /// Text to phonemes, punctuation kept.
    pub fn phonemes(&self, text: &str) -> String {
        // (text, is a word, the space after it)
        let mut pieces: Vec<(String, bool, bool)> = Vec::new();
        for raw in text.split_whitespace() {
            let raw = raw.replace(['‘', '’'], "'");
            let core_start = raw.find(|c: char| c.is_alphanumeric()).unwrap_or(raw.len());
            let core_end = raw
                .rfind(|c: char| c.is_alphanumeric())
                .map_or(core_start, |i| {
                    i + raw[i..].chars().next().map_or(1, char::len_utf8)
                });
            for c in raw[..core_start]
                .chars()
                .filter(|c| PUNCTUATION.contains(*c))
            {
                pieces.push((c.to_string(), false, false));
            }
            if core_start < core_end {
                let mut core = &raw[core_start..core_end];
                // A trailing possessive apostrophe belongs to the word.
                if raw[core_end..].starts_with('\'') && core.ends_with('s') {
                    core = &raw[core_start..core_end + 1];
                }
                pieces.push((core.to_string(), true, false));
            }
            for c in raw[core_end..].chars().filter(|c| PUNCTUATION.contains(*c)) {
                pieces.push((c.to_string(), false, false));
            }
            if let Some(last) = pieces.last_mut() {
                last.2 = true;
            }
        }
        // Back to front: "the" and "to" depend on the next sound.
        let mut vowel: Option<bool> = None;
        let mut said: Vec<String> = vec![String::new(); pieces.len()];
        for (i, (text, is_word, _)) in pieces.iter().enumerate().rev() {
            let ps = if *is_word {
                self.chunk(text, vowel)
            } else {
                text.clone()
            };
            vowel = future_vowel(&ps, vowel);
            said[i] = ps;
        }
        let mut out = String::new();
        for (i, (_, _, space)) in pieces.iter().enumerate() {
            out.push_str(&said[i]);
            if *space && i + 1 < pieces.len() {
                out.push(' ');
            }
        }
        out
    }
}

/// Whether what comes next starts with a vowel (`None` at punctuation).
fn future_vowel(ps: &str, current: Option<bool>) -> Option<bool> {
    for c in ps.chars() {
        if NOT_QUOTES.contains(c) {
            return None;
        }
        if is_vowel(c) {
            return Some(true);
        }
        if CONSONANTS.contains(c) {
            return Some(false);
        }
    }
    current
}

/// Compares with misaki's own output (`g2p-ref.txt`: text TAB phonemes).
pub fn compare(lexicon: &str, reference: &str) -> io::Result<()> {
    let lexicon = Lexicon::load(lexicon)?;
    let mut same = 0;
    let mut total = 0;
    for line in std::fs::read_to_string(reference)?.lines() {
        let Some((text, wanted)) = line.split_once('\t') else {
            continue;
        };
        let got = lexicon.phonemes(text);
        total += 1;
        if got == wanted {
            same += 1;
        } else {
            println!("text:   {text}\nmisaki: {wanted}\nours:   {got}\n");
        }
    }
    println!("{same} of {total} the same");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stress_moves_like_misaki() {
        assert_eq!(apply_stress("kˈæt", Some(-1.0)), "kˌæt");
        assert_eq!(apply_stress("kˈæt", Some(-2.0)), "kæt");
        assert_eq!(apply_stress("kæt", Some(2.0)), "kˈæt");
        assert_eq!(apply_stress("kˌæt", Some(1.0)), "kˈæt");
        assert_eq!(apply_stress("st", Some(2.0)), "st");
        assert_eq!(apply_stress("kˈæt", None), "kˈæt");
    }

    #[test]
    fn endings() {
        assert_eq!(Lexicon::with_s("kˈæt"), "kˈæts");
        assert_eq!(Lexicon::with_s("bˈʌs"), "bˈʌsᵻz");
        assert_eq!(Lexicon::with_s("dˈɔɡ"), "dˈɔɡz");
        assert_eq!(Lexicon::with_ed("wˈɔk"), "wˈɔkt");
        assert_eq!(Lexicon::with_ed("nˈid"), "nˈidᵻd");
        assert_eq!(Lexicon::with_ed("wˈAt"), "wˈAɾᵻd");
        assert_eq!(Lexicon::with_ing("sˈɪt"), "sˈɪɾɪŋ");
    }

    #[test]
    fn next_sound() {
        assert_eq!(future_vowel("ˈæpᵊl", None), Some(true));
        assert_eq!(future_vowel("kˈæt", Some(true)), Some(false));
        assert_eq!(future_vowel(",", Some(true)), None);
        assert_eq!(future_vowel("", Some(true)), Some(true));
    }
}
