//! Unpacks and makes ZIP files, a piece per step of the file work queue. What
//! is being made goes away again when it fails or is stopped (`jobs`).

use super::*;
use crate::{deflate, inflate, zip};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const ROOM: usize = 64 * 1024;
const BROKEN: &str = "a file in it is damaged";
const TOO_LARGE: &str = "it is too large for a ZIP file";

pub(super) fn is_zip(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ending)| !stem.is_empty() && ending.eq_ignore_ascii_case("zip"))
}

/// Whether an app of Linux may still open what we can't: it asks for a
/// password and knows rare packings.
pub(super) fn for_linux(failure: &str) -> bool {
    [zip::ZipError::Password, zip::ZipError::Method]
        .iter()
        .any(|reason| reason.message() == failure)
}

/// An open file; it closes itself when the work is given up.
struct File(u32);

impl File {
    fn open(path: &str) -> Result<Self, &'static str> {
        vfs::open_file(path, false, false, false, 0, false)
            .map(Self)
            .map_err(jobs::plain)
    }

    fn create(path: &str) -> Result<Self, vfs::VfsError> {
        vfs::open_file(path, true, true, false, 0o644, true).map(Self)
    }

    /// Reads until `room` is full or the file ends.
    fn read(&self, at: u64, room: &mut [u8]) -> Result<usize, &'static str> {
        let mut filled = 0;
        while let Some(rest) = room.get_mut(filled..).filter(|rest| !rest.is_empty()) {
            let place = usize::try_from(at).map_err(|_| BROKEN)?;
            match vfs::read_at(self.0, place + filled, rest).map_err(jobs::plain)? {
                0 => break,
                read => filled += read,
            }
        }
        Ok(filled)
    }

    fn read_all(&self, at: u64, room: &mut [u8]) -> Result<(), &'static str> {
        let wanted = room.len();
        (self.read(at, room)? == wanted)
            .then_some(())
            .ok_or(zip::ZipError::Damaged.message())
    }

    fn write(&self, at: u64, mut bytes: &[u8]) -> Result<(), &'static str> {
        let mut place = usize::try_from(at).map_err(|_| TOO_LARGE)?;
        while !bytes.is_empty() {
            match vfs::write_at(self.0, place, bytes).map_err(jobs::plain)? {
                0 => return Err("there isn't enough room"),
                wrote => {
                    place += wrote;
                    bytes = bytes.get(wrote..).unwrap_or(&[]);
                }
            }
        }
        Ok(())
    }

    fn close(self) -> Result<(), &'static str> {
        let descriptor = self.0;
        core::mem::forget(self);
        vfs::close(descriptor).map_err(jobs::plain)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = vfs::close(self.0);
    }
}

/// What the task and its work tell each other.
pub(super) struct Place<'a> {
    /// The ZIP file to unpack.
    pub(super) from: &'a str,
    /// The folder that gets the result, and the name wanted for it.
    pub(super) into: &'a str,
    pub(super) name: &'a str,
    /// What was made, once there is something, and whether it is a folder.
    pub(super) to: &'a mut String,
    pub(super) folder: &'a mut bool,
    /// All there is to do, and how much of it is done.
    pub(super) work: &'a mut u64,
    pub(super) done: &'a mut u64,
}

pub(super) enum Work {
    Unpack(Option<Box<Unpack>>),
    Pack(Box<Pack>),
}

impl Work {
    pub(super) fn unpack() -> Self {
        Self::Unpack(None)
    }

    pub(super) fn pack(sources: &[String]) -> Self {
        let mut items = Vec::new();
        for source in sources {
            items.push(Item {
                inside: String::from(clash::last_name(source)),
                path: source.clone(),
                folder: None,
            });
        }
        Self::Pack(Box::new(Pack {
            items,
            seen: 0,
            next: 0,
            out: None,
            at: 0,
            now: None,
            written: Vec::new(),
            packer: None,
        }))
    }

    /// Whether one of the items being packed is one that `which` picks.
    pub(super) fn reads(&self, which: impl Fn(&str) -> bool) -> bool {
        match self {
            Self::Unpack(_) => false,
            Self::Pack(pack) => pack.items.iter().any(|item| which(&item.path)),
        }
    }

    /// One piece of the work; false once all is done.
    pub(super) fn step(&mut self, place: &mut Place<'_>) -> Result<bool, &'static str> {
        match self {
            Self::Unpack(Some(unpack)) => unpack.step(place),
            Self::Unpack(start) => {
                *start = Some(Box::new(Unpack::begin(place)?));
                Ok(true)
            }
            Self::Pack(pack) => pack.step(place),
        }
    }
}

// ------------------------------------------------------------- unpacking

pub(super) struct Unpack {
    from: File,
    bytes: u64,
    entries: Vec<zip::Entry>,
    next: usize,
    /// How much of each path the name of what is made stands for.
    top: usize,
    now: Option<Unpacking>,
    /// The folder made last, as many files share one.
    parent: String,
    stream: inflate::Stream,
    buffer: Vec<u8>,
    have: usize,
}

struct Unpacking {
    out: File,
    path: String,
    /// The packed data not read yet: its place and length.
    at: u64,
    left: u64,
    written: u64,
    crc: u32,
}

/// The one folder all entries are in, if there is one.
fn common_folder(entries: &[zip::Entry]) -> Option<&str> {
    let first = entries.first()?;
    let top = first.path.split('/').next()?;
    let within = |entry: &zip::Entry| match entry.path.strip_prefix(top) {
        Some("") => entry.folder,
        Some(rest) => rest.starts_with('/'),
        None => false,
    };
    entries.iter().all(within).then_some(top)
}

impl Unpack {
    fn begin(place: &mut Place<'_>) -> Result<Self, &'static str> {
        let told = zip::ZipError::message;
        let damaged = zip::ZipError::Damaged.message();
        let from = File::open(place.from)?;
        let bytes = vfs::metadata(place.from).map_err(jobs::plain)?.size;
        let mut tail = vec![0u8; bytes.min(zip::TAIL as u64) as usize];
        let tail_at = bytes - tail.len() as u64;
        from.read_all(tail_at, &mut tail)?;
        let list = match zip::find_list(&tail, tail_at).map_err(told)? {
            zip::Found::List(list) => list,
            zip::Found::Far(at) => {
                let mut record = [0u8; zip::FAR_BYTES];
                from.read_all(at, &mut record)?;
                zip::far_list(&record).map_err(told)?
            }
        };
        if list
            .at
            .checked_add(list.bytes)
            .is_none_or(|end| end > bytes)
        {
            return Err(damaged);
        }
        let mut names = Vec::new();
        names
            .try_reserve_exact(list.bytes as usize)
            .map_err(|_| "there isn't enough memory")?;
        names.resize(list.bytes as usize, 0);
        from.read_all(list.at, &mut names)?;
        let entries = zip::entries(&names, &list).map_err(told)?;

        let sum = |part: fn(&zip::Entry) -> u64| {
            entries
                .iter()
                .fold(0u64, |sum, entry| sum.saturating_add(part(entry)))
        };
        jobs::room_for(place.into, sum(|entry| entry.size))?;
        *place.work =
            sum(|entry| entry.packed).saturating_add(entries.len() as u64 * jobs::ITEM_WORK);
        let common = common_folder(&entries);
        let top = match (common, entries.as_slice()) {
            (_, []) => return Err("there is nothing in it"),
            (Some(common), _) => common.len(),
            // One file alone needs no folder around it.
            (None, [one]) => one.path.len(),
            (None, _) => 0,
        };
        *place.folder = common.is_some() || entries.len() > 1;
        if *place.folder {
            let name = common.unwrap_or(place.name);
            let make = |path: &str| vfs::create_directory(path, 0o755);
            (*place.to, ()) = jobs::free_place(place.into, name, make)?;
        }
        Ok(Self {
            from,
            bytes,
            entries,
            next: 0,
            top,
            now: None,
            parent: String::new(),
            stream: inflate::Stream::new().ok_or("there isn't enough memory")?,
            buffer: vec![0; ROOM],
            have: 0,
        })
    }

    fn step(&mut self, place: &mut Place<'_>) -> Result<bool, &'static str> {
        if self.now.is_some() {
            self.piece(place)?;
            return Ok(true);
        }
        let Some(entry) = self.entries.get(self.next) else {
            return Ok(false);
        };
        // "/folder/name" below what is made.
        let rest = entry.path.get(self.top..).unwrap_or("");
        let rest = rest.trim_start_matches('/');
        let (parent, name) = match rest.rsplit_once('/') {
            _ if entry.folder => (rest, ""),
            Some((parent, name)) => (parent, name),
            None => ("", rest),
        };
        if !parent.is_empty() && parent != self.parent {
            make_folders(place.to, parent)?;
            self.parent = String::from(parent);
        }
        if entry.folder {
            self.next += 1;
            *place.done += jobs::ITEM_WORK;
            return Ok(true);
        }
        let mut header = [0u8; zip::LOCAL_BYTES];
        self.from.read_all(entry.at, &mut header)?;
        let at = zip::data_at(&header, entry.at).map_err(zip::ZipError::message)?;
        if at
            .checked_add(entry.packed)
            .is_none_or(|end| end > self.bytes)
        {
            return Err(zip::ZipError::Damaged.message());
        }
        let (path, out) = if !*place.folder {
            jobs::free_place(place.into, &entry.path, File::create)?
        } else if parent.is_empty() {
            jobs::free_place(place.to, name, File::create)?
        } else {
            let folder = alloc::format!("{}/{parent}", place.to);
            jobs::free_place(&folder, name, File::create)?
        };
        if !*place.folder {
            *place.to = path.clone();
        }
        self.stream.restart();
        self.have = 0;
        self.now = Some(Unpacking {
            out,
            path,
            at,
            left: entry.packed,
            written: 0,
            crc: 0,
        });
        Ok(true)
    }

    fn piece(&mut self, place: &mut Place<'_>) -> Result<(), &'static str> {
        let (Some(now), Some(entry)) = (&mut self.now, self.entries.get(self.next)) else {
            return Err(BROKEN);
        };
        let room = self.buffer.get_mut(self.have..).unwrap_or(&mut []);
        let wanted = room.len().min(usize::try_from(now.left).unwrap_or(ROOM));
        let room = room.get_mut(..wanted).unwrap_or(&mut []);
        self.from.read_all(now.at, room)?;
        now.at += wanted as u64;
        now.left -= wanted as u64;
        self.have += wanted;
        *place.done += wanted as u64;
        let input = self.buffer.get(..self.have).unwrap_or(&[]);
        let (used, data, done) = if entry.stored {
            (input.len(), input, now.left == 0)
        } else {
            let piece = self.stream.step(input, now.left == 0).map_err(|_| BROKEN)?;
            (piece.used, piece.data, piece.done)
        };
        // Nothing went in or came out, and there is no more: it ends early.
        if !done && now.left == 0 && used == 0 && data.is_empty() {
            return Err(BROKEN);
        }
        if now.written + data.len() as u64 > entry.size {
            return Err(BROKEN);
        }
        now.out.write(now.written, data)?;
        now.written += data.len() as u64;
        now.crc = zip::crc32(now.crc, data);
        self.buffer.copy_within(used..self.have, 0);
        self.have -= used;
        if !done {
            return Ok(());
        }
        if now.written != entry.size || now.crc != entry.crc {
            return Err(BROKEN);
        }
        let changed = crate::fatfs::fat_to_unix(entry.date, entry.time);
        if let Some(now) = self.now.take() {
            now.out.close()?;
            let _ = vfs::set_modified(&now.path, changed);
        }
        *place.done += jobs::ITEM_WORK;
        self.next += 1;
        Ok(())
    }
}

/// Makes `inside` ("a/b/c") and every folder above it below `base`.
fn make_folders(base: &str, inside: &str) -> Result<(), &'static str> {
    let ends = inside
        .match_indices('/')
        .map(|(at, _)| at)
        .chain([inside.len()]);
    for end in ends {
        let part = inside.get(..end).unwrap_or(inside);
        match vfs::create_directory(&alloc::format!("{base}/{part}"), 0o755) {
            Ok(()) | Err(vfs::VfsError::Exists) => {}
            Err(failure) => return Err(jobs::plain(failure)),
        }
    }
    Ok(())
}

// --------------------------------------------------------------- packing

struct Item {
    path: String,
    inside: String,
    /// Not known yet for what the user picked.
    folder: Option<bool>,
}

pub(super) struct Pack {
    items: Vec<Item>,
    /// Items whose folder was looked into, and those that are packed.
    seen: usize,
    next: usize,
    out: Option<File>,
    at: u64,
    now: Option<Packing>,
    written: Vec<zip::Entry>,
    packer: Option<deflate::Packer>,
}

struct Packing {
    from: File,
    entry: zip::Entry,
}

impl Pack {
    fn step(&mut self, place: &mut Place<'_>) -> Result<bool, &'static str> {
        if self.seen < self.items.len() {
            self.look(place)?;
        } else if self.out.is_none() {
            let (path, out) = jobs::free_place(place.into, place.name, File::create)?;
            *place.to = path;
            self.out = Some(out);
            self.packer = Some(deflate::Packer::new().ok_or("there isn't enough memory")?);
        } else if self.now.is_some() {
            self.piece(place)?;
        } else if self.next < self.items.len() {
            self.start()?;
        } else {
            self.finish()?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Finds out what the next item is, and what is in it.
    fn look(&mut self, place: &mut Place<'_>) -> Result<(), &'static str> {
        let index = self.seen;
        self.seen += 1;
        let Some(item) = self.items.get_mut(index) else {
            return Ok(());
        };
        let found = vfs::metadata(&item.path).map_err(jobs::plain)?;
        let folder = found.mode & 0o170000 == 0o040000;
        item.folder = Some(folder);
        *place.work += jobs::ITEM_WORK;
        if !folder {
            if found.size > u64::from(u32::MAX) {
                return Err(TOO_LARGE);
            }
            *place.work = place.work.saturating_add(found.size);
            return Ok(());
        }
        let (path, inside) = (item.path.clone(), item.inside.clone());
        let directory = vfs::open_directory(&path).map_err(jobs::plain)?;
        let mut result = Ok(());
        while result.is_ok() {
            let entry = match vfs::next_directory_entry(directory) {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(failure) => {
                    result = Err(jobs::plain(failure));
                    break;
                }
            };
            let name = entry
                .name
                .get(..usize::from(entry.name_len))
                .and_then(|name| core::str::from_utf8(name).ok());
            match name {
                Some("" | "." | "..") => {}
                Some(_) if self.items.len() as u64 == zip::MOST_ENTRIES => {
                    result = Err("it holds too many items");
                }
                Some(name) => self.items.push(Item {
                    path: alloc::format!("{path}/{name}"),
                    inside: alloc::format!("{inside}/{name}"),
                    folder: None,
                }),
                None => result = Err("a name in that folder can't be read"),
            }
        }
        let _ = vfs::close(directory);
        result
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        self.out
            .as_ref()
            .ok_or("it can't be written")?
            .write(self.at, bytes)?;
        self.at += bytes.len() as u64;
        Ok(())
    }

    fn start(&mut self) -> Result<(), &'static str> {
        let Some(item) = self.items.get(self.next) else {
            return Ok(());
        };
        let found = vfs::metadata(&item.path).map_err(jobs::plain)?;
        let folder = item.folder == Some(true);
        if self.at > u64::from(u32::MAX) {
            return Err(TOO_LARGE);
        }
        let (date, time) = crate::fatfs::unix_to_fat(found.modified);
        let entry = zip::Entry {
            path: item.inside.clone(),
            folder,
            size: 0,
            packed: 0,
            at: self.at,
            crc: 0,
            stored: folder,
            date,
            time,
        };
        let from = (!folder).then(|| File::open(&item.path)).transpose()?;
        self.put(&zip::header(&entry).ok_or(TOO_LARGE)?)?;
        match from {
            Some(from) => self.now = Some(Packing { from, entry }),
            None => {
                self.written.push(entry);
                self.next += 1;
            }
        }
        Ok(())
    }

    fn piece(&mut self, place: &mut Place<'_>) -> Result<(), &'static str> {
        let (Some(now), Some(packer), Some(out)) = (&mut self.now, &mut self.packer, &self.out)
        else {
            return Err("it can't be written");
        };
        let room = packer.room();
        let read = now.from.read(now.entry.size, room)?;
        now.entry.crc = zip::crc32(now.entry.crc, room.get(..read).unwrap_or(&[]));
        now.entry.size += read as u64;
        let last = read < deflate::PIECE;
        let packed = packer.pack(read, last);
        out.write(self.at, packed)?;
        self.at += packed.len() as u64;
        now.entry.packed += packed.len() as u64;
        *place.done += read as u64;
        if !last {
            return Ok(());
        }
        packer.restart();
        // The sizes are known now: they go into the header in front.
        let header = zip::header(&now.entry).ok_or(TOO_LARGE)?;
        out.write(now.entry.at, &header)?;
        if let Some(now) = self.now.take() {
            self.written.push(now.entry);
        }
        *place.done += jobs::ITEM_WORK;
        self.next += 1;
        Ok(())
    }

    /// The list of contents, and the end.
    fn finish(&mut self) -> Result<(), &'static str> {
        let begin = self.at;
        let mut list = Vec::new();
        for entry in &self.written {
            list.extend(zip::line(entry).ok_or(TOO_LARGE)?);
        }
        let end = zip::end(self.written.len(), begin, list.len() as u64).ok_or(TOO_LARGE)?;
        list.extend(end);
        self.put(&list)?;
        self.out.take().map_or(Ok(()), File::close)
    }
}

impl DesktopState {
    /// Unpacks the ZIP file at `path` next to it.
    pub(super) fn files_unpack(&mut self, path: &str) {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = if folder.is_empty() { "/" } else { folder };
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let _recording = undo::record(undo::Act::Extract);
        jobs::add_zip(jobs::Kind::Extract, path, folder, stem, Work::unpack());
    }

    /// Packs the picked items of the folder shown into one ZIP file there.
    pub(super) fn files_pack(&mut self) {
        let picked = self.files_picked();
        let sources: Vec<String> = picked
            .iter()
            .map(|row| String::from(self.files_child_path(row.name_str()).as_str()))
            .collect();
        let name = match picked.as_slice() {
            [] => {
                self.files_set_status("no item selected");
                return;
            }
            [one] => {
                let name = one.name_str();
                let stem = match name.rsplit_once('.') {
                    Some((stem, _)) if !one.is_dir && !stem.is_empty() => stem,
                    _ => name,
                };
                alloc::format!("{stem}.zip")
            }
            _ => String::from("Archive.zip"),
        };
        let folder = self.files_path;
        let from = alloc::format!("{}/{name}", folder.as_str().trim_end_matches('/'));
        let work = Work::pack(&sources);
        let _recording = undo::record(undo::Act::Compress);
        jobs::add_zip(jobs::Kind::Compress, &from, folder.as_str(), &name, work);
    }
}

/// Packs a small tree and unpacks it again, unpacks a file made by another
/// program, and refuses a damaged one without leaving anything behind.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    const FOREIGN: &[u8] = include_bytes!("../../assets/test/foreign.zip");
    /// Written in one go, with the records of a large file.
    const PIPED: &[u8] = include_bytes!("../../assets/test/piped.zip");
    let base = alloc::format!("{}/FZIP", home_directory());
    let path = |rest: &str| alloc::format!("{base}{rest}");
    let there = |rest: &str| vfs::metadata(&path(rest)).is_ok();
    let clear = || {
        jobs::add(
            jobs::Kind::Delete,
            &base,
            "",
            "",
            true,
            jobs::After::Nothing,
        );
        jobs::play(true)
    };
    if there("") {
        clear();
    }
    for folder in ["", "/Photos", "/Photos/in", "/Photos/in/empty"] {
        let _ = vfs::create_directory(&path(folder), 0o777);
    }
    let text: Vec<u8> = (0..150_000u32)
        .flat_map(|value| (value / 7).to_le_bytes())
        .take(200_000)
        .collect();
    let mut noise = vec![0u8; 90_000];
    let mut seed = 0x2545_f491u32;
    for byte in &mut noise {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *byte = seed as u8;
    }
    let files: [(&str, &[u8]); 4] = [
        ("/Photos/one ž.txt", &text),
        ("/Photos/in/noise.bin", &noise),
        ("/Photos/in/nothing", b""),
        ("/two.txt", b"two"),
    ];
    let holds = |place: &str, wanted: &[u8]| {
        let mut buffer = vec![0u8; wanted.len() + 1];
        shell::read_file(&path(place), &mut buffer)
            .is_ok_and(|length| buffer.get(..length) == Some(wanted))
    };
    let saved = files
        .iter()
        .all(|(name, bytes)| save_whole(&path(name), bytes).is_ok());
    let pack = |sources: &[&str], name: &str| {
        let sources: Vec<String> = sources.iter().map(|source| path(source)).collect();
        jobs::add_zip(
            jobs::Kind::Compress,
            &path(name),
            &base,
            name,
            Work::pack(&sources),
        );
        jobs::play(true)
    };
    let unpack = |name: &str, stem: &str, wanted: bool| {
        let work = Work::unpack();
        jobs::add_zip(jobs::Kind::Extract, &path(name), &base, stem, work);
        jobs::play(wanted)
    };
    // Two items: they get a folder with the ZIP file's name. One folder comes
    // back as itself, beside the one that is there.
    let packed = saved && pack(&["/Photos", "/two.txt"], "All.zip") && pack(&["/Photos"], "P.zip");
    let smaller = vfs::metadata(&path("/All.zip"))
        .is_ok_and(|found| found.size < (text.len() + noise.len()) as u64 * 3 / 4);
    let back = unpack("/All.zip", "All", true)
        && files
            .iter()
            .all(|(name, bytes)| holds(&alloc::format!("/All{name}"), bytes))
        && there("/All/Photos/in/empty")
        && unpack("/P.zip", "P", true)
        && holds("/Photos (2)/in/noise.bin", &noise)
        && !there("/P");
    let foreign = save_whole(&path("/foreign.zip"), FOREIGN).is_ok()
        && unpack("/foreign.zip", "foreign", true)
        && holds("/foreign/Grüße.txt", b"hello from outside")
        && holds("/foreign/sub/deep/plain.txt", b"stored as it is")
        && save_whole(&path("/piped.zip"), PIPED).is_ok()
        && unpack("/piped.zip", "piped", true)
        && holds("/-", b"through a pipe\n");
    // One changed byte in the data, and one in where the list is.
    let mut whole = vec![0u8; 400_000];
    let length = shell::read_file(&path("/P.zip"), &mut whole).unwrap_or(0);
    let refused = [length / 2, length.saturating_sub(10)].iter().all(|at| {
        let mut bad = whole.get(..length).unwrap_or(&[]).to_vec();
        if let Some(byte) = bad.get_mut(*at) {
            *byte ^= 0x10;
        }
        save_whole(&path("/bad.zip"), &bad).is_ok()
            && unpack("/bad.zip", "bad", false)
            && !there("/bad")
            && !there("/Photos (3)")
    });
    let outside = {
        let mut list = zip::line(&zip::Entry {
            path: String::from("a/../../b"),
            folder: false,
            size: 0,
            packed: 0,
            at: 0,
            crc: 0,
            stored: true,
            date: 0,
            time: 0,
        })
        .unwrap_or_default();
        let end = zip::end(1, 0, list.len() as u64).unwrap_or_default();
        let bytes = list.len();
        list.extend(end);
        match zip::find_list(&list, 0) {
            Ok(zip::Found::List(found)) => {
                zip::entries(list.get(..bytes).unwrap_or(&[]), &found)
                    == Err(zip::ZipError::Outside)
            }
            _ => false,
        }
    };
    let cleared = clear() && !there("");
    let verified = packed && smaller && back && foreign && refused && outside && cleared;
    crate::serial::format(format_args!(
        "AEROS_ZIP packed={packed} smaller={smaller} back={back} foreign={foreign} refused={refused} outside={outside} cleared={cleared} verified={verified}\n"
    ));
    verified
}
