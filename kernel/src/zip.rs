//! The ZIP format: the list of contents at a file's end, and the records for
//! writing one. Everything read is untrusted; names come out as plain paths
//! that stay inside the folder they are unpacked into.

use alloc::string::String;
use alloc::vec::Vec;

/// How much of the file's end `find_list` needs to see.
pub const TAIL: usize = 22 + 65_535 + 20;
pub const LOCAL_BYTES: usize = 30;
pub const FAR_BYTES: usize = 56;
/// The longest list of contents that is read.
pub const LIST_MOST: u64 = 32 * 1024 * 1024;
pub const MOST_ENTRIES: u64 = 100_000;
const ENTRY_BYTES: usize = 46;
/// Names are UTF-8.
const UTF8: u16 = 1 << 11;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ZipError {
    NotZip,
    Damaged,
    Password,
    Method,
    TooMany,
    Outside,
}

impl ZipError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotZip => "this isn't a ZIP file, or part of it is missing",
            Self::Damaged => "this ZIP file is damaged",
            Self::Password => "this ZIP file has a password",
            Self::Method => "it is packed in a way AerOS can't open yet",
            Self::TooMany => "it holds too many items",
            Self::Outside => "it tries to put files outside its folder",
        }
    }
}

/// One file or folder in a ZIP file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    /// "folder/name", without a slash at either end.
    pub path: String,
    pub folder: bool,
    pub size: u64,
    pub packed: u64,
    /// Where its own header is.
    pub at: u64,
    pub crc: u32,
    /// Not compressed.
    pub stored: bool,
    /// FAT date and time.
    pub date: u16,
    pub time: u16,
}

/// Where the list of contents is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct List {
    pub count: u64,
    pub at: u64,
    pub bytes: u64,
    /// What stands before the ZIP file proper (a program that unpacks it).
    pub before: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Found {
    List(List),
    /// A large file: the place of the record `far_list` reads.
    Far(u64),
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    let part = bytes.get(at..at.checked_add(2)?)?;
    part.try_into().ok().map(u16::from_le_bytes)
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    let part = bytes.get(at..at.checked_add(4)?)?;
    part.try_into().ok().map(u32::from_le_bytes)
}

fn le64(bytes: &[u8], at: usize) -> Option<u64> {
    let part = bytes.get(at..at.checked_add(8)?)?;
    part.try_into().ok().map(u64::from_le_bytes)
}

const CRC: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = (value >> 1) ^ (0xedb8_8320 & (value & 1).wrapping_neg());
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// Goes on with a checksum; the first call gets 0.
pub fn crc32(sum: u32, bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!sum, |sum, byte| {
        CRC[(sum as u8 ^ byte) as usize] ^ (sum >> 8)
    })
}

/// Finds the list of contents. `tail` is the file's end and starts at `from`.
pub fn find_list(tail: &[u8], from: u64) -> Result<Found, ZipError> {
    let last = tail.len().checked_sub(22).ok_or(ZipError::NotZip)?;
    let end = (0..=last)
        .rev()
        .find(|at| {
            tail.get(*at..at + 4) == Some(b"PK\x05\x06")
                && le16(tail, at + 20).is_some_and(|note| at + 22 + usize::from(note) <= tail.len())
        })
        .ok_or(ZipError::NotZip)?;
    let field = |at: usize| le32(tail, end + at).ok_or(ZipError::Damaged);
    let count = le16(tail, end + 10).ok_or(ZipError::Damaged)?;
    let (bytes, at) = (field(12)?, field(16)?);
    // Some programs write the large record always, so the numbers don't tell.
    if let Some(locator) = end.checked_sub(20).and_then(|at| tail.get(at..at + 20))
        && locator.starts_with(b"PK\x06\x07")
    {
        return le64(locator, 8).map(Found::Far).ok_or(ZipError::Damaged);
    }
    let (at, bytes) = (u64::from(at), u64::from(bytes));
    let real = (from + end as u64)
        .checked_sub(bytes)
        .ok_or(ZipError::Damaged)?;
    let before = real.checked_sub(at).ok_or(ZipError::Damaged)?;
    checked(List {
        count: u64::from(count),
        at: real,
        bytes,
        before,
    })
    .map(Found::List)
}

/// Reads the record a large file has.
pub fn far_list(record: &[u8]) -> Result<List, ZipError> {
    if !record.starts_with(b"PK\x06\x06") {
        return Err(ZipError::Damaged);
    }
    let field = |at: usize| le64(record, at).ok_or(ZipError::Damaged);
    checked(List {
        count: field(32)?,
        bytes: field(40)?,
        at: field(48)?,
        before: 0,
    })
}

fn checked(list: List) -> Result<List, ZipError> {
    if list.count > MOST_ENTRIES || list.bytes > LIST_MOST {
        return Err(ZipError::TooMany);
    }
    Ok(list)
}

/// The old way to write names, as MS-DOS did: the upper half.
const OLD_LETTERS: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn letters(name: &[u8], utf8: bool) -> String {
    match core::str::from_utf8(name) {
        Ok(name) => String::from(name),
        Err(_) if utf8 => String::from_utf8_lossy(name).into_owned(),
        Err(_) => name
            .iter()
            .map(|byte| match byte.checked_sub(128) {
                None => char::from(*byte),
                Some(upper) => OLD_LETTERS.chars().nth(usize::from(upper)).unwrap_or('_'),
            })
            .collect(),
    }
}

/// A name from a ZIP file as a path below the folder it goes into. `None` for
/// what isn't worth unpacking.
fn path_of(name: &str) -> Result<Option<String>, ZipError> {
    let mut path = String::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err(ZipError::Outside),
            // What macOS adds for itself.
            "__MACOSX" | ".DS_Store" => return Ok(None),
            _ => {}
        }
        if !path.is_empty() {
            path.push('/');
        }
        let kept = part.trim_end_matches(['.', ' ']);
        if kept.is_empty() {
            path.push('_');
        }
        path.extend(kept.chars().map(|letter| match letter {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            letter if letter.is_control() => '_',
            letter => letter,
        }));
    }
    Ok((!path.is_empty()).then_some(path))
}

/// Reads the list of contents.
pub fn entries(bytes: &[u8], list: &List) -> Result<Vec<Entry>, ZipError> {
    let mut entries = Vec::new();
    let mut at = 0usize;
    for _ in 0..list.count {
        let head = at
            .checked_add(ENTRY_BYTES)
            .and_then(|end| bytes.get(at..end))
            .filter(|head| head.starts_with(b"PK\x01\x02"))
            .ok_or(ZipError::Damaged)?;
        let short = |at: usize| le16(head, at).ok_or(ZipError::Damaged);
        let long = |at: usize| le32(head, at).ok_or(ZipError::Damaged);
        let name_at = at + ENTRY_BYTES;
        let extra_at = name_at + usize::from(short(28)?);
        let end = extra_at + usize::from(short(30)?);
        let name = bytes.get(name_at..extra_at).ok_or(ZipError::Damaged)?;
        let extra = bytes.get(extra_at..end).ok_or(ZipError::Damaged)?;
        at = end + usize::from(short(32)?);

        let (mut packed, mut size) = (u64::from(long(20)?), u64::from(long(24)?));
        let mut place = u64::from(long(42)?);
        far_sizes(extra, [&mut size, &mut packed, &mut place])?;
        let name = letters(name, short(8)? & UTF8 != 0);
        let folder = name.ends_with(['/', '\\']);
        // A link from a Unix system: it may lead anywhere.
        if short(4)? >> 8 == 3 && long(38)? >> 16 & 0o170000 == 0o120000 {
            continue;
        }
        let Some(path) = path_of(&name)? else {
            continue;
        };
        if short(8)? & 1 != 0 {
            return Err(ZipError::Password);
        }
        let stored = match short(10)? {
            0 => true,
            8 => false,
            _ if folder => true,
            _ => return Err(ZipError::Method),
        };
        if stored && !folder && packed != size {
            return Err(ZipError::Damaged);
        }
        entries.try_reserve(1).map_err(|_| ZipError::TooMany)?;
        entries.push(Entry {
            path,
            folder,
            size: if folder { 0 } else { size },
            packed: if folder { 0 } else { packed },
            at: place.checked_add(list.before).ok_or(ZipError::Damaged)?,
            crc: long(16)?,
            stored,
            date: short(14)?,
            time: short(12)?,
        });
    }
    Ok(entries)
}

/// Sizes that need more than 32 bits stand in an extra field, in this order.
fn far_sizes(mut extra: &[u8], fields: [&mut u64; 3]) -> Result<(), ZipError> {
    let mut wanted: Vec<&mut u64> = fields
        .into_iter()
        .filter(|field| **field == u64::from(u32::MAX))
        .collect();
    while let (false, Some(kind), Some(length)) =
        (wanted.is_empty(), le16(extra, 0), le16(extra, 2))
    {
        let end = 4 + usize::from(length);
        if kind == 1 {
            let values = extra.get(4..end).ok_or(ZipError::Damaged)?;
            for (index, field) in wanted.drain(..).enumerate() {
                *field = le64(values, index * 8).ok_or(ZipError::Damaged)?;
            }
        }
        extra = extra.get(end..).unwrap_or(&[]);
    }
    Ok(())
}

/// Where the data of the entry begins whose own header this is.
pub fn data_at(header: &[u8], at: u64) -> Result<u64, ZipError> {
    if !header.starts_with(b"PK\x03\x04") {
        return Err(ZipError::Damaged);
    }
    let (Some(name), Some(extra)) = (le16(header, 26), le16(header, 28)) else {
        return Err(ZipError::Damaged);
    };
    at.checked_add(LOCAL_BYTES as u64 + u64::from(name) + u64::from(extra))
        .ok_or(ZipError::Damaged)
}

/// The fields an entry's own header and its line in the list share.
fn shared(entry: &Entry) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let name = entry.path.len() + usize::from(entry.folder);
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&UTF8.to_le_bytes());
    out.extend_from_slice(&(if entry.stored { 0u16 } else { 8 }).to_le_bytes());
    out.extend_from_slice(&entry.time.to_le_bytes());
    out.extend_from_slice(&entry.date.to_le_bytes());
    out.extend_from_slice(&entry.crc.to_le_bytes());
    out.extend_from_slice(&u32::try_from(entry.packed).ok()?.to_le_bytes());
    out.extend_from_slice(&u32::try_from(entry.size).ok()?.to_le_bytes());
    out.extend_from_slice(&u16::try_from(name).ok()?.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    Some(out)
}

fn put_name(out: &mut Vec<u8>, entry: &Entry) {
    out.extend_from_slice(entry.path.as_bytes());
    if entry.folder {
        out.push(b'/');
    }
}

/// The header in front of an entry's data. `None`: too large for a ZIP file.
pub fn header(entry: &Entry) -> Option<Vec<u8>> {
    let mut out = Vec::from(*b"PK\x03\x04");
    out.append(&mut shared(entry)?);
    put_name(&mut out, entry);
    Some(out)
}

/// The entry's line in the list of contents.
pub fn line(entry: &Entry) -> Option<Vec<u8>> {
    let mode: u32 = if entry.folder { 0o40755 } else { 0o100644 };
    let mut out = Vec::from(*b"PK\x01\x02");
    out.extend_from_slice(&[20, 3]);
    out.append(&mut shared(entry)?);
    // No note, first disk, no inner attributes.
    out.extend_from_slice(&[0; 6]);
    out.extend_from_slice(&(mode << 16 | u32::from(entry.folder) << 4).to_le_bytes());
    out.extend_from_slice(&u32::try_from(entry.at).ok()?.to_le_bytes());
    put_name(&mut out, entry);
    Some(out)
}

/// The record that ends a ZIP file.
pub fn end(count: usize, at: u64, bytes: u64) -> Option<Vec<u8>> {
    let count = u16::try_from(count)
        .ok()
        .filter(|count| *count < u16::MAX)?;
    let mut out = Vec::from(*b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&u32::try_from(bytes).ok()?.to_le_bytes());
    out.extend_from_slice(&u32::try_from(at).ok()?.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    Some(out)
}
