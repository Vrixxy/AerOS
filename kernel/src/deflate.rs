//! DEFLATE compression: LZ77 matching (hash chains over a 32 KiB window) and
//! the fixed Huffman code, wrapped as a zlib stream. Fast and simple rather
//! than optimal; screenshots (large flat areas) compress well anyway.

// Picture library for the Photos/Files/Screenshot apps (their UI is pending).
#![allow(dead_code)]

use crate::inflate::adler32;
use crate::memory::PageBuffer;
use alloc::vec;
use alloc::vec::Vec;

const WINDOW: usize = 32_768;
const HASH_BITS: usize = 15;
const MAX_MATCH: usize = 258;
const MIN_MATCH: usize = 3;
const MAX_CHAIN: usize = 24;

struct BitWriter<'a> {
    out: &'a mut [u8],
    position: usize,
    buffer: u64,
    count: u32,
    failed: bool,
}

impl<'a> BitWriter<'a> {
    fn put(&mut self, value: u32, bits: u32) {
        self.buffer |= (value as u64) << self.count;
        self.count += bits;
        while self.count >= 8 {
            if self.position >= self.out.len() {
                self.failed = true;
                self.count = 0;
                self.buffer = 0;
                return;
            }
            self.out[self.position] = self.buffer as u8;
            self.position += 1;
            self.buffer >>= 8;
            self.count -= 8;
        }
    }

    /// Huffman codes go out most-significant bit first.
    fn put_code(&mut self, code: u32, bits: u32) {
        self.put(code.reverse_bits() >> (32 - bits), bits);
    }

    fn flush(&mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Writes a literal/length symbol with the fixed code.
fn put_symbol(writer: &mut BitWriter, symbol: u32) {
    match symbol {
        0..=143 => writer.put_code(0x30 + symbol, 8),
        144..=255 => writer.put_code(0x190 + symbol - 144, 9),
        256..=279 => writer.put_code(symbol - 256, 7),
        _ => writer.put_code(0xc0 + symbol - 280, 8),
    }
}

fn hash3(bytes: &[u8]) -> usize {
    let value = bytes[0] as u32 | (bytes[1] as u32) << 8 | (bytes[2] as u32) << 16;
    (value.wrapping_mul(0x9e37_79b1) >> (32 - HASH_BITS)) as usize
}

/// Compresses `input` as a zlib stream into `output`; returns its length, or
/// `None` when `output` is too small.
pub fn zlib_compress(input: &[u8], output: &mut [u8]) -> Option<usize> {
    let mut head = PageBuffer::new((1 << HASH_BITS) * 4)?;
    let mut previous = PageBuffer::new(WINDOW * 4)?;
    let head_table = unsafe {
        core::slice::from_raw_parts_mut(
            head.as_mut_slice().as_mut_ptr() as *mut u32,
            1 << HASH_BITS,
        )
    };
    let previous_table = unsafe {
        core::slice::from_raw_parts_mut(previous.as_mut_slice().as_mut_ptr() as *mut u32, WINDOW)
    };
    // Positions are stored +1 so 0 means "none".
    let mut writer = BitWriter {
        out: output,
        position: 0,
        buffer: 0,
        count: 0,
        failed: false,
    };
    writer.put(0x78, 8); // CMF: deflate, 32K window
    writer.put(0x9c, 8); // FLG: default compression, check bits
    writer.put(1, 1); // final block
    writer.put(1, 2); // fixed Huffman
    let mut position = 0usize;
    while position < input.len() {
        let mut best_length = 0usize;
        let mut best_distance = 0usize;
        if position + MIN_MATCH <= input.len() {
            let hash = hash3(&input[position..]);
            let mut candidate = head_table[hash] as usize;
            let mut chain = 0;
            let limit = (input.len() - position).min(MAX_MATCH);
            while candidate != 0 && chain < MAX_CHAIN {
                let at = candidate - 1;
                if position - at > WINDOW {
                    break;
                }
                let mut length = 0;
                while length < limit && input[at + length] == input[position + length] {
                    length += 1;
                }
                if length > best_length {
                    best_length = length;
                    best_distance = position - at;
                    if length == limit {
                        break;
                    }
                }
                candidate = previous_table[at % WINDOW] as usize;
                chain += 1;
            }
        }
        let advance = if best_length >= MIN_MATCH {
            let length_index = LENGTH_BASE
                .iter()
                .rposition(|base| *base as usize <= best_length)
                .unwrap_or(0);
            put_symbol(&mut writer, 257 + length_index as u32);
            writer.put(
                (best_length - LENGTH_BASE[length_index] as usize) as u32,
                LENGTH_EXTRA[length_index] as u32,
            );
            let distance_index = DISTANCE_BASE
                .iter()
                .rposition(|base| *base as usize <= best_distance)
                .unwrap_or(0);
            writer.put_code(distance_index as u32, 5);
            writer.put(
                (best_distance - DISTANCE_BASE[distance_index] as usize) as u32,
                DISTANCE_EXTRA[distance_index] as u32,
            );
            best_length
        } else {
            put_symbol(&mut writer, input[position] as u32);
            1
        };
        // Index every position we skipped over.
        for offset in 0..advance {
            let at = position + offset;
            if at + MIN_MATCH <= input.len() {
                let hash = hash3(&input[at..]);
                previous_table[at % WINDOW] = head_table[hash];
                head_table[hash] = at as u32 + 1;
            }
        }
        position += advance;
        if writer.failed {
            return None;
        }
    }
    put_symbol(&mut writer, 256);
    writer.flush();
    let checksum = adler32(input);
    for byte in checksum.to_be_bytes() {
        writer.put(byte as u32, 8);
    }
    if writer.failed {
        return None;
    }
    Some(writer.position)
}

/// What one `Packer::pack` takes; it fits a stored block.
pub const PIECE: usize = 64_512;
/// After a piece that doesn't shrink (pictures, films) this many are stored
/// without trying.
const STORED_AFTER: u32 = 7;
/// Longer chains find little more.
const CHAIN: usize = 48;
/// A match this long is taken without looking whether the next is longer.
const LONG_ENOUGH: usize = 32;
/// Three bytes from further back than this cost more than themselves.
const TOO_FAR: usize = 4096;
const LITERALS: usize = 286;
const DISTANCES: usize = 30;
const LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// DEFLATE in pieces: each becomes a block with codes made for it, or is
/// stored when it doesn't shrink. Matches reach into the pieces before.
pub struct Packer {
    /// Up to 32 KiB that were packed already, then the new piece.
    data: Vec<u8>,
    before: usize,
    store: u32,
    /// Where each hash was seen last, and before that; positions + 1.
    head: Vec<u32>,
    previous: Vec<u32>,
    /// A byte, or 1 << 31 | length << 16 | distance.
    tokens: Vec<u32>,
    out: Vec<u8>,
    hold: u64,
    held: u32,
}

/// Symbols' code lengths and the codes, first bit lowest.
struct Codes<const N: usize> {
    lengths: [u8; N],
    codes: [u16; N],
}

impl<const N: usize> Codes<N> {
    fn from_lengths(lengths: [u8; N]) -> Self {
        let mut count = [0u32; 16];
        for length in lengths.iter().filter(|length| **length != 0) {
            count[usize::from(*length & 15)] += 1;
        }
        let mut next = [0u32; 16];
        for length in 1..16 {
            next[length] = (next[length - 1] + count[length - 1]) << 1;
        }
        let mut codes = [0u16; N];
        for (code, length) in codes.iter_mut().zip(&lengths) {
            if *length != 0 {
                let next = &mut next[usize::from(*length & 15)];
                *code = (*next << (16 - u32::from(*length))) as u16;
                *code = code.reverse_bits();
                *next += 1;
            }
        }
        Self { lengths, codes }
    }

    /// The shortest codes for symbols that come up `counts` times, none
    /// longer than `most` bits. There are always two: some readers want that.
    fn for_counts(counts: &[u32; N], most: usize) -> Self {
        let mut used: Vec<(u32, u16)> = counts
            .iter()
            .zip(0u16..)
            .filter(|(count, _)| **count != 0)
            .map(|(count, symbol)| (*count, symbol))
            .collect();
        for symbol in 0..2 {
            if used.len() < 2 && !used.iter().any(|(_, other)| *other == symbol) {
                used.push((1, symbol));
            }
        }
        used.sort_unstable();
        // Huffman's tree from two queues: the symbols, and the pairs made.
        let leaves = used.len();
        let mut weight: Vec<u64> = used.iter().map(|(count, _)| u64::from(*count)).collect();
        let mut parent = vec![0usize; 2 * leaves - 1];
        let (mut leaf, mut pair) = (0, leaves);
        for made in leaves..2 * leaves - 1 {
            let mut sum = 0;
            for _ in 0..2 {
                let take_leaf = leaf < leaves && (pair >= made || weight[leaf] <= weight[pair]);
                let from = if take_leaf { &mut leaf } else { &mut pair };
                sum += weight[*from];
                parent[*from] = made;
                *from += 1;
            }
            weight.push(sum);
        }
        let mut depth = vec![0usize; 2 * leaves - 1];
        let mut count = [0u32; 64];
        for node in (0..2 * leaves - 2).rev() {
            depth[node] = depth[parent[node]] + 1;
            if node < leaves {
                count[depth[node].min(63)] += 1;
            }
        }
        // Codes that would be too long become `most` bits; others get longer
        // until all fit.
        let long: u32 = count[most + 1..].iter().sum();
        count[most] += long;
        let mut total: u32 = (1..=most).map(|bits| count[bits] << (most - bits)).sum();
        while total > 1 << most {
            count[most] -= 1;
            if let Some(bits) = (1..most).rev().find(|bits| count[*bits] != 0) {
                count[bits] -= 1;
                count[bits + 1] += 2;
            }
            total -= 1;
        }
        let mut lengths = [0u8; N];
        let mut rare = used.iter();
        for bits in (1..=most).rev() {
            for (_, symbol) in rare.by_ref().take(count[bits] as usize) {
                lengths[usize::from(*symbol)] = bits as u8;
            }
        }
        Self::from_lengths(lengths)
    }
}

/// The codes every reader knows. Two of the 288 are never used, but count.
fn fixed_codes() -> (Codes<LITERALS>, Codes<DISTANCES>) {
    let mut lengths = [8u8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    let all = Codes::from_lengths(lengths);
    let mut literal = Codes {
        lengths: [0; LITERALS],
        codes: [0; LITERALS],
    };
    literal.lengths.copy_from_slice(&all.lengths[..LITERALS]);
    literal.codes.copy_from_slice(&all.codes[..LITERALS]);
    (literal, Codes::from_lengths([5u8; DISTANCES]))
}

fn length_symbol(length: usize) -> usize {
    LENGTH_BASE
        .iter()
        .rposition(|base| usize::from(*base) <= length)
        .unwrap_or(0)
}

fn distance_symbol(distance: usize) -> usize {
    DISTANCE_BASE
        .iter()
        .rposition(|base| usize::from(*base) <= distance)
        .unwrap_or(0)
}

impl Packer {
    pub fn new() -> Option<Self> {
        fn table<T: Clone + Default>(size: usize) -> Option<Vec<T>> {
            let mut table = Vec::new();
            table.try_reserve_exact(size).ok()?;
            table.resize(size, T::default());
            Some(table)
        }
        let mut tokens = Vec::new();
        tokens.try_reserve_exact(PIECE).ok()?;
        let mut out = Vec::new();
        out.try_reserve_exact(PIECE + 1024).ok()?;
        Some(Self {
            data: table(WINDOW + PIECE)?,
            before: 0,
            store: 0,
            head: table(1 << HASH_BITS)?,
            previous: table(WINDOW + PIECE)?,
            tokens,
            out,
            hold: 0,
            held: 0,
        })
    }

    /// Forgets everything, for other data.
    pub fn restart(&mut self) {
        self.before = 0;
        self.store = 0;
        self.hold = 0;
        self.held = 0;
    }

    /// Where the next piece goes, at most `PIECE` bytes.
    pub fn room(&mut self) -> &mut [u8] {
        &mut self.data[self.before..self.before + PIECE]
    }

    fn put(&mut self, value: u32, bits: u32) {
        self.hold |= u64::from(value) << self.held;
        self.held += bits;
        while self.held >= 8 {
            self.out.push(self.hold as u8);
            self.hold >>= 8;
            self.held -= 8;
        }
    }

    fn align(&mut self) {
        if self.held != 0 {
            self.put(0, 8 - self.held);
        }
    }

    fn remember(&mut self, at: usize, end: usize) {
        if at + MIN_MATCH <= end {
            let hash = hash3(&self.data[at..end]);
            self.previous[at] = self.head[hash];
            self.head[hash] = at as u32 + 1;
        }
    }

    /// The longest match for what is at `at`: its length and how far back.
    fn longest(&self, at: usize, end: usize) -> (usize, usize) {
        if at + MIN_MATCH > end {
            return (0, 0);
        }
        let limit = (end - at).min(MAX_MATCH);
        let here = &self.data[at..at + limit];
        let mut best = (0, 0);
        let mut candidate = self.head[hash3(here)] as usize;
        for _ in 0..CHAIN {
            if candidate == 0 || at + 1 - candidate > WINDOW {
                break;
            }
            let there = &self.data[candidate - 1..candidate - 1 + limit];
            // Can it be longer at all? One look spares most comparisons.
            if there[best.0.min(limit - 1)] == here[best.0.min(limit - 1)] {
                let length = alike(here, there);
                if length > best.0 {
                    best = (length, at + 1 - candidate);
                    if length == limit {
                        break;
                    }
                }
            }
            candidate = self.previous[candidate - 1] as usize;
        }
        if best.0 < MIN_MATCH || (best.0 == MIN_MATCH && best.1 > TOO_FAR) {
            return (0, 0);
        }
        best
    }

    fn find_matches(&mut self, end: usize) {
        self.tokens.clear();
        self.head.fill(0);
        for at in 0..self.before {
            self.remember(at, end);
        }
        let mut at = self.before;
        while at < end {
            let (length, distance) = self.longest(at, end);
            self.remember(at, end);
            let better_next = length != 0
                && length < LONG_ENOUGH
                && at + 1 < end
                && self.longest(at + 1, end).0 > length;
            if length == 0 || better_next {
                self.tokens.push(u32::from(self.data[at]));
                at += 1;
                continue;
            }
            self.tokens
                .push(1 << 31 | (length as u32) << 16 | distance as u32);
            for inside in at + 1..at + length {
                self.remember(inside, end);
            }
            at += length;
        }
    }

    /// Packs the `length` bytes put into `room`; `last` ends the whole.
    pub fn pack(&mut self, length: usize, last: bool) -> &[u8] {
        self.out.clear();
        let length = length.min(PIECE);
        let end = self.before + length;
        if self.store != 0 {
            self.store -= 1;
            self.put_stored(end, last);
            return self.packed(end, last);
        }
        self.find_matches(end);
        let mut literals = [0u32; LITERALS];
        let mut distances = [0u32; DISTANCES];
        let mut extra = 0usize;
        literals[256] = 1;
        for token in &self.tokens {
            if token >> 31 == 0 {
                literals[*token as usize & 255] += 1;
                continue;
            }
            let (long, back) = (
                length_symbol((*token >> 16 & 0x1ff) as usize),
                distance_symbol((*token & 0xffff) as usize),
            );
            literals[257 + long] += 1;
            distances[back] += 1;
            extra += usize::from(LENGTH_EXTRA[long]) + usize::from(DISTANCE_EXTRA[back]);
        }
        let literal = Codes::for_counts(&literals, 15);
        let distance = Codes::for_counts(&distances, 15);
        let cost = |literal: &Codes<LITERALS>, distance: &Codes<DISTANCES>| {
            let sum = |counts: &[u32], lengths: &[u8]| -> usize {
                counts
                    .iter()
                    .zip(lengths)
                    .map(|(count, length)| *count as usize * usize::from(*length))
                    .sum()
            };
            extra + sum(&literals, &literal.lengths) + sum(&distances, &distance.lengths)
        };
        let fixed = fixed_codes();
        let (runs, run_codes, listed) = describe(&literal.lengths, &distance.lengths);
        let table: usize = 14
            + 3 * listed
            + runs
                .iter()
                .map(|(symbol, _, bits)| {
                    usize::from(run_codes.lengths[usize::from(*symbol)]) + *bits as usize
                })
                .sum::<usize>();
        let made = table + cost(&literal, &distance);
        let known = cost(&fixed.0, &fixed.1);
        if 40 + length * 8 <= made.min(known) {
            self.store = STORED_AFTER;
            self.put_stored(end, last);
        } else if known <= made {
            self.put(u32::from(last) | 1 << 1, 3);
            self.put_tokens(&fixed.0, &fixed.1);
        } else {
            self.put(u32::from(last) | 2 << 1, 3);
            self.put((LITERALS - 257) as u32, 5);
            self.put((DISTANCES - 1) as u32, 5);
            self.put((listed - 4) as u32, 4);
            for symbol in &LENGTH_ORDER[..listed] {
                self.put(u32::from(run_codes.lengths[*symbol]), 3);
            }
            for (symbol, value, bits) in &runs {
                let symbol = usize::from(*symbol);
                self.put(
                    u32::from(run_codes.codes[symbol]),
                    u32::from(run_codes.lengths[symbol]),
                );
                self.put(*value, *bits);
            }
            self.put_tokens(&literal, &distance);
        }
        self.packed(end, last)
    }

    /// The new piece as it is.
    fn put_stored(&mut self, end: usize, last: bool) {
        let length = (end - self.before) as u32;
        self.put(u32::from(last), 3);
        self.align();
        self.put(length, 16);
        self.put(length ^ 0xffff, 16);
        self.out.extend_from_slice(&self.data[self.before..end]);
    }

    /// Ends a piece: its last 32 KiB are what the next can look back to.
    fn packed(&mut self, end: usize, last: bool) -> &[u8] {
        if last {
            self.align();
        }
        let keep = end.min(WINDOW);
        self.data.copy_within(end - keep..end, 0);
        self.before = keep;
        &self.out
    }

    fn put_tokens(&mut self, literal: &Codes<LITERALS>, distance: &Codes<DISTANCES>) {
        let tokens = core::mem::take(&mut self.tokens);
        for token in &tokens {
            if token >> 31 == 0 {
                let byte = *token as usize & 255;
                self.put(
                    u32::from(literal.codes[byte]),
                    u32::from(literal.lengths[byte]),
                );
                continue;
            }
            let (length, back) = ((*token >> 16 & 0x1ff) as usize, (*token & 0xffff) as usize);
            let symbol = length_symbol(length);
            self.put(
                u32::from(literal.codes[257 + symbol]),
                u32::from(literal.lengths[257 + symbol]),
            );
            self.put(
                (length - usize::from(LENGTH_BASE[symbol])) as u32,
                u32::from(LENGTH_EXTRA[symbol]),
            );
            let symbol = distance_symbol(back);
            self.put(
                u32::from(distance.codes[symbol]),
                u32::from(distance.lengths[symbol]),
            );
            self.put(
                (back - usize::from(DISTANCE_BASE[symbol])) as u32,
                u32::from(DISTANCE_EXTRA[symbol]),
            );
        }
        self.tokens = tokens;
        self.put(
            u32::from(literal.codes[256]),
            u32::from(literal.lengths[256]),
        );
    }
}

/// How many bytes two equally long pieces have in common at their start.
fn alike(ours: &[u8], theirs: &[u8]) -> usize {
    let word = |bytes: &[u8]| bytes.try_into().map_or(0, u64::from_le_bytes);
    let mut length = 0;
    for (ours, theirs) in ours.chunks_exact(8).zip(theirs.chunks_exact(8)) {
        let differ = word(ours) ^ word(theirs);
        if differ != 0 {
            return length + differ.trailing_zeros() as usize / 8;
        }
        length += 8;
    }
    let rest = ours[length..].iter().zip(&theirs[length..]);
    length + rest.take_while(|(ours, theirs)| ours == theirs).count()
}

/// The code lengths written short: runs as (symbol, extra value, its bits),
/// the code for those symbols, and how many of its lengths are listed.
fn describe(literal: &[u8], distance: &[u8]) -> (Vec<(u8, u32, u32)>, Codes<19>, usize) {
    let all: Vec<u8> = literal.iter().chain(distance).copied().collect();
    let mut runs = Vec::new();
    let mut at = 0;
    while let Some(length) = all.get(at) {
        let run = all[at..]
            .iter()
            .take_while(|other| *other == length)
            .count();
        at += run;
        let mut left = run;
        if *length != 0 {
            runs.push((*length, 0, 0));
            left -= 1;
        }
        while left >= 3 {
            let taken = match *length {
                0 if left >= 11 => {
                    let taken = left.min(138);
                    runs.push((18, taken as u32 - 11, 7));
                    taken
                }
                0 => {
                    runs.push((17, left as u32 - 3, 3));
                    left
                }
                _ => {
                    let taken = left.min(6);
                    runs.push((16, taken as u32 - 3, 2));
                    taken
                }
            };
            left -= taken;
        }
        for _ in 0..left {
            runs.push((*length, 0, 0));
        }
    }
    let mut counts = [0u32; 19];
    for (symbol, _, _) in &runs {
        counts[usize::from(*symbol)] += 1;
    }
    let codes = Codes::for_counts(&counts, 7);
    let listed = LENGTH_ORDER
        .iter()
        .rposition(|symbol| codes.lengths[*symbol] != 0)
        .map_or(4, |last| (last + 1).max(4));
    (runs, codes, listed)
}
