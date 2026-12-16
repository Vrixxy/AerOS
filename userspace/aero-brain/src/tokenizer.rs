//! Gemma 4's tokenizer: SentencePiece-style BPE. Spaces become U+2581,
//! text is split only at newline runs, merges apply in rank order, and
//! characters without a token fall back to byte tokens `<0xXX>`.

use std::collections::HashMap;
use std::io;

use crate::gguf::{Gguf, Value};

const SPACE: char = '\u{2581}';
const CONTROL: i64 = 3;
const USER_DEFINED: i64 = 4;

pub struct Tokenizer {
    pieces: Vec<String>,
    ids: HashMap<String, u32>,
    ranks: HashMap<(String, String), usize>,
    /// Control and user-defined pieces, longest first, matched literally.
    specials: Vec<(String, u32)>,
    pub bos: u32,
    pub eos: u32,
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

impl Tokenizer {
    pub fn from_gguf(model: &Gguf) -> io::Result<Self> {
        let pieces: Vec<String> = model
            .get("tokenizer.ggml.tokens")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("no vocabulary"))?
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        let kinds: Vec<i64> = model
            .get("tokenizer.ggml.token_type")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|v| match v {
                        Value::I32(k) => *k as i64,
                        other => other.as_u64().map_or(0, |k| k as i64),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut ids = HashMap::with_capacity(pieces.len());
        let mut specials = Vec::new();
        for (id, piece) in pieces.iter().enumerate() {
            let id = u32::try_from(id).map_err(|_| bad("vocabulary too big"))?;
            ids.entry(piece.clone()).or_insert(id);
            let kind = kinds.get(id as usize).copied().unwrap_or(0);
            if (kind == CONTROL || kind == USER_DEFINED) && !piece.is_empty() {
                specials.push((piece.clone(), id));
            }
        }
        specials.sort_by_key(|(piece, _)| std::cmp::Reverse(piece.len()));
        let mut ranks = HashMap::new();
        if let Some(merges) = model.get("tokenizer.ggml.merges").and_then(Value::as_array) {
            for (rank, merge) in merges.iter().enumerate() {
                if let Some((left, right)) = merge.as_str().and_then(|m| m.split_once(' ')) {
                    ranks
                        .entry((left.to_string(), right.to_string()))
                        .or_insert(rank);
                }
            }
        }
        let id_of = |key: &str| {
            model
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        };
        Ok(Tokenizer {
            bos: id_of("tokenizer.ggml.bos_token_id").unwrap_or(2),
            eos: id_of("tokenizer.ggml.eos_token_id").unwrap_or(1),
            pieces,
            ids,
            ranks,
            specials,
        })
    }

    pub fn id(&self, piece: &str) -> Option<u32> {
        self.ids.get(piece).copied()
    }

    /// Token ids for `text`; special pieces written in the text become their token.
    pub fn encode(&self, text: &str, out: &mut Vec<u32>) {
        let mut rest = text;
        while !rest.is_empty() {
            let next = self
                .specials
                .iter()
                .filter_map(|(piece, id)| {
                    rest.find(piece.as_str()).map(|at| (at, piece.len(), *id))
                })
                .min_by_key(|&(at, len, _)| (at, std::cmp::Reverse(len)));
            match next {
                Some((at, len, id)) => {
                    self.encode_plain(&rest[..at], out);
                    out.push(id);
                    rest = &rest[at + len..];
                }
                None => {
                    self.encode_plain(rest, out);
                    break;
                }
            }
        }
    }

    /// Token ids for `text` with no control tokens, whatever it contains.
    pub fn encode_text(&self, text: &str, out: &mut Vec<u32>) {
        self.encode_plain(text, out);
    }

    fn encode_plain(&self, text: &str, out: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let text: String = text
            .chars()
            .map(|c| if c == ' ' { SPACE } else { c })
            .collect();
        let mut start = 0;
        let bytes = text.as_bytes();
        while start < bytes.len() {
            let newline = bytes[start] == b'\n';
            let mut end = start;
            while end < bytes.len() && (bytes[end] == b'\n') == newline {
                end += 1;
            }
            let word = &text[start..end];
            match (newline, self.id(word)) {
                (true, Some(id)) => out.push(id),
                _ => self.bpe(word, out),
            }
            start = end;
        }
    }

    fn bpe(&self, word: &str, out: &mut Vec<u32>) {
        let mut symbols: Vec<String> = word.chars().map(String::from).collect();
        loop {
            let best = symbols
                .windows(2)
                .enumerate()
                .filter_map(|(i, pair)| {
                    self.ranks
                        .get(&(pair[0].clone(), pair[1].clone()))
                        .map(|&rank| (rank, i))
                })
                .min();
            let Some((_, i)) = best else { break };
            let right = symbols.remove(i + 1);
            symbols[i].push_str(&right);
        }
        for symbol in symbols {
            match self.id(&symbol) {
                Some(id) => out.push(id),
                None => {
                    for byte in symbol.bytes() {
                        if let Some(id) = self.id(&format!("<0x{byte:02X}>")) {
                            out.push(id);
                        }
                    }
                }
            }
        }
    }

    /// Bytes token `id` stands for (byte tokens give their one byte).
    pub fn decode(&self, id: u32, out: &mut Vec<u8>) {
        let Some(piece) = self.pieces.get(id as usize) else {
            return;
        };
        if piece.len() == 6
            && piece.starts_with("<0x")
            && piece.ends_with('>')
            && let Ok(byte) = u8::from_str_radix(&piece[3..5], 16)
        {
            out.push(byte);
            return;
        }
        for c in piece.chars() {
            if c == SPACE {
                out.push(b' ');
            } else {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
}
