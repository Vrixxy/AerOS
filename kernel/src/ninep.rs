//! A 9P2000.L file server for the Linux guest: the hypervisor's virtio-9p
//! device hands each request here, and Linux mounts the AerOS home folder
//! (Documents, Downloads, Pictures, ...) through it, so Linux apps open and
//! save the same files the AerOS apps see.
//!
//! Only `/home` on an installed system is shared, never `/data` (the
//! account, Wi-Fi and audit files live there). At the top of the share
//! dot-named entries (`.root`, the union root's store) and `Trash` don't
//! exist. Locked folders refuse to open; in a duress session locked
//! folders and every hidden item don't exist at all.
//!
//! A file Linux has open stays open here too (so a written file is scanned
//! once, when Linux closes it), but AerOS has few open-file slots, so at
//! most `MAX_HELD` are held; past that each read or write opens the file,
//! does its work and closes it again.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::sync::TicketLock;
use crate::vfs::{self, VfsError};

const HOME: &str = "/home";
const APP_USER: u32 = 1000;
pub const MAX_MSIZE: u32 = 128 * 1024 + 4096;
const MAX_FIDS: usize = 4096;
const MAX_ENTRIES: usize = 16384;
const MAX_HELD: usize = 8;

const EPERM: u32 = 1;
const ENOENT: u32 = 2;
const EBADF: u32 = 9;
const EACCES: u32 = 13;
const EBUSY: u32 = 16;
const EEXIST: u32 = 17;
const ENOTDIR: u32 = 20;
const EISDIR: u32 = 21;
const EINVAL: u32 = 22;
const EMFILE: u32 = 24;
const EFBIG: u32 = 27;
const ENOSPC: u32 = 28;
const ENAMETOOLONG: u32 = 36;
const ENOTEMPTY: u32 = 39;
const ELOOP: u32 = 40;
const EPROTO: u32 = 71;
const EOPNOTSUPP: u32 = 95;

const O_WRONLY: u32 = 1;
const O_RDWR: u32 = 2;
const O_EXCL: u32 = 0o200;
const O_TRUNC: u32 = 0o1000;
const AT_REMOVEDIR: u32 = 0x200;

#[derive(Clone, Copy, PartialEq)]
enum Opened {
    No,
    File { write: bool },
    Dir,
}

struct Fid {
    path: String,
    opened: Opened,
    entries: Vec<Entry>,
    handle: Option<u32>,
}

impl Fid {
    fn release(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = vfs::close(handle);
        }
    }
}

struct Entry {
    qid: [u8; 13],
    kind: u8,
    name: String,
}

struct Server {
    msize: u32,
    fids: BTreeMap<u32, Fid>,
}

static SERVER: TicketLock<Server> = TicketLock::new(Server {
    msize: 8192,
    fids: BTreeMap::new(),
});

/// The folder served: `/home`, or the boot test's scratch folder during its
/// fuzz round.
fn root() -> &'static str {
    #[cfg(feature = "boot-test")]
    if FUZZ_ROOT.load(core::sync::atomic::Ordering::Acquire) {
        return FUZZ_DIR;
    }
    HOME
}

#[cfg(feature = "boot-test")]
static FUZZ_ROOT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Where the boot test's fuzz round points the server.
#[cfg(feature = "boot-test")]
pub const FUZZ_DIR: &str = "/tmp/ninep-fuzz";

/// Serves `FUZZ_DIR` instead of `/home` while `on`, starting with no fids.
#[cfg(feature = "boot-test")]
pub fn fuzz_root(on: bool) {
    let mut server = SERVER.lock();
    server.clear();
    FUZZ_ROOT.store(on, core::sync::atomic::Ordering::Release);
}

/// Whether the home folder can be shared (an installed system with `/home`).
pub fn available() -> bool {
    root() != HOME || crate::datafs::route(HOME).is_some()
}

/// Forgets every fid (the guest reset the device).
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn reset() {
    SERVER.lock().clear();
}

/// Answers one request into `reply` (cleared first).
pub fn serve(request: &[u8], reply: &mut Vec<u8>) {
    reply.clear();
    let mut reader = Reader {
        bytes: request,
        at: 0,
    };
    let (Some(_size), Some(kind), Some(tag)) = (reader.u32(), reader.u8(), reader.u16()) else {
        return;
    };
    let mut out = Writer::new(reply, kind.wrapping_add(1), tag);
    let mut server = SERVER.lock();
    let outcome = vfs::as_user(true, || server.dispatch(kind, &mut reader, &mut out));
    if let Err(code) = outcome {
        out.restart(7);
        out.u32(code);
    }
    out.finish();
}

fn errno(error: VfsError) -> u32 {
    match error {
        VfsError::InvalidPath | VfsError::Traversal | VfsError::PersistNameUnsupported => EINVAL,
        VfsError::NameTooLong => ENAMETOOLONG,
        VfsError::DepthExceeded | VfsError::TooManyLinks => ELOOP,
        VfsError::NotFound => ENOENT,
        VfsError::NotDirectory => ENOTDIR,
        VfsError::IsDirectory => EISDIR,
        VfsError::Exists => EEXIST,
        VfsError::PermissionDenied => EACCES,
        VfsError::NodeLimit | VfsError::NoSpace => ENOSPC,
        VfsError::HandleLimit => EMFILE,
        VfsError::BadDescriptor => EBADF,
        VfsError::OffsetOverflow | VfsError::FileTooLarge => EFBIG,
        VfsError::NotEmpty => ENOTEMPTY,
        VfsError::Busy => EBUSY,
    }
}

fn decoy() -> bool {
    crate::desktop::decoy_session()
}

/// The folders every home has: before anyone has signed in they are all the
/// share shows, so Linux (started during the boot screen) can link them into
/// its home, and nothing inside them can be reached.
const STANDARD_FOLDERS: [&str; 7] = [
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Desktop",
    "Notes",
];

/// Whether `path` may be reached, and opened when `open` (a locked folder
/// itself can be looked at, not into).
fn check(path: &str, open: bool) -> Result<(), u32> {
    let rest = path.strip_prefix(root()).ok_or(EACCES)?;
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let top = parts.clone().next();
    if !crate::auth::session_open() {
        let deeper = parts.clone().nth(1).is_some();
        match top {
            None => {}
            Some(name) if STANDARD_FOLDERS.contains(&name) && !open && !deeper => {}
            Some(name) if STANDARD_FOLDERS.contains(&name) || open => return Err(EACCES),
            Some(_) => return Err(ENOENT),
        }
    }
    if let Some(top) = parts.next() {
        if top.starts_with('.') || top == "Trash" {
            return Err(ENOENT);
        }
        if decoy() && (top.starts_with('.') || parts.any(|part| part.starts_with('.'))) {
            return Err(ENOENT);
        }
    }
    if let Some(end) = crate::settings::locked_folder(path) {
        if decoy() {
            return Err(ENOENT);
        }
        if open || end < path.trim_end_matches('/').len() {
            return Err(EACCES);
        }
    }
    Ok(())
}

fn child(parent: &str, name: &str) -> Result<String, u32> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(EINVAL);
    }
    if name.len() > vfs::MAX_NAME {
        return Err(ENAMETOOLONG);
    }
    let mut path = String::with_capacity(parent.len() + 1 + name.len());
    path.push_str(parent);
    path.push('/');
    path.push_str(name);
    check(&path, false)?;
    Ok(path)
}

fn parent_of(path: &str) -> &str {
    let root = root();
    if path == root {
        return root;
    }
    match path.rfind('/') {
        Some(at) if at >= root.len() => &path[..at],
        _ => root,
    }
}

fn is_dir(mode: u32) -> bool {
    mode & 0o170000 == 0o040000
}

fn qid_for(path: &str, inode: u64, dir: bool, modified: u64) -> [u8; 13] {
    let id = if inode != 0 {
        inode
    } else {
        path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let mut qid = [0u8; 13];
    qid[0] = if dir { 0x80 } else { 0 };
    qid[1..5].copy_from_slice(&(modified as u32).to_le_bytes());
    qid[5..13].copy_from_slice(&id.to_le_bytes());
    qid
}

fn stat(path: &str) -> Result<(vfs::Metadata, [u8; 13]), u32> {
    let metadata = vfs::metadata(path).map_err(errno)?;
    let qid = qid_for(
        path,
        metadata.inode,
        is_dir(metadata.mode),
        metadata.modified,
    );
    Ok((metadata, qid))
}

fn read_entries(path: &str) -> Result<Vec<Entry>, u32> {
    let descriptor = vfs::open_directory(path).map_err(errno)?;
    let mut entries = Vec::new();
    let (_, here) = stat(path)?;
    let (_, up) = stat(parent_of(path))?;
    entries.push(Entry {
        qid: here,
        kind: 4,
        name: String::from("."),
    });
    entries.push(Entry {
        qid: up,
        kind: 4,
        name: String::from(".."),
    });
    let outcome = loop {
        match vfs::next_directory_entry(descriptor) {
            Ok(Some(entry)) => {
                let Ok(name) = core::str::from_utf8(&entry.name[..entry.name_len as usize]) else {
                    continue;
                };
                if name == "." || name == ".." {
                    continue;
                }
                let mut full = String::with_capacity(path.len() + 1 + name.len());
                full.push_str(path);
                full.push('/');
                full.push_str(name);
                if check(&full, false).is_err() {
                    continue;
                }
                if entries.len() >= MAX_ENTRIES {
                    break Ok(());
                }
                let dir = entry.kind == 4;
                entries.push(Entry {
                    qid: qid_for(&full, entry.inode, dir, 0),
                    kind: if dir { 4 } else { 8 },
                    name: String::from(name),
                });
            }
            Ok(None) => break Ok(()),
            Err(error) => break Err(errno(error)),
        }
    };
    let _ = vfs::close(descriptor);
    outcome.map(|()| entries)
}

impl Server {
    fn fid(&self, fid: u32) -> Result<&Fid, u32> {
        self.fids.get(&fid).ok_or(EBADF)
    }

    fn clear(&mut self) {
        for entry in self.fids.values_mut() {
            entry.release();
        }
        self.fids.clear();
    }

    fn insert(&mut self, fid: u32, path: String) -> Result<(), u32> {
        if self.fids.len() >= MAX_FIDS && !self.fids.contains_key(&fid) {
            return Err(EMFILE);
        }
        let fresh = Fid {
            path,
            opened: Opened::No,
            entries: Vec::new(),
            handle: None,
        };
        if let Some(mut old) = self.fids.insert(fid, fresh) {
            old.release();
        }
        Ok(())
    }

    /// Closes held files at or under `path` before it is removed or renamed.
    fn release_under(&mut self, path: &str) {
        for entry in self.fids.values_mut() {
            if within(&entry.path, path) {
                entry.release();
            }
        }
    }

    /// Points fids at or under `from` to their new place under `to`.
    fn moved(&mut self, from: &str, to: &str) {
        for entry in self.fids.values_mut() {
            if within(&entry.path, from) {
                entry.path = alloc::format!("{}{}", to, &entry.path[from.len()..]);
            }
        }
    }

    /// Keeps `handle` open for `fid` while there is room, else closes it.
    fn hold(&mut self, fid: u32, handle: u32) {
        let held = self
            .fids
            .values()
            .filter(|entry| entry.handle.is_some())
            .count();
        match self.fids.get_mut(&fid) {
            Some(entry) if held < MAX_HELD && entry.handle.is_none() => entry.handle = Some(handle),
            _ => {
                let _ = vfs::close(handle);
            }
        }
    }

    fn dispatch(&mut self, kind: u8, input: &mut Reader, out: &mut Writer) -> Result<(), u32> {
        match kind {
            100 => {
                let msize = input.u32().ok_or(EPROTO)?;
                let version = input.string().ok_or(EPROTO)?;
                self.clear();
                self.msize = msize.clamp(4096, MAX_MSIZE);
                out.u32(self.msize);
                out.string(if version.starts_with("9P2000.L") {
                    "9P2000.L"
                } else {
                    "unknown"
                });
            }
            104 => {
                let fid = input.u32().ok_or(EPROTO)?;
                if !available() {
                    return Err(ENOENT);
                }
                let (_, qid) = stat(root())?;
                self.insert(fid, String::from(root()))?;
                out.bytes(&qid);
            }
            110 => self.walk(input, out)?,
            24 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let path = &self.fid(fid)?.path;
                check(path, false)?;
                let (metadata, qid) = stat(path)?;
                let dir = is_dir(metadata.mode);
                let mode = if dir {
                    0o040755
                } else {
                    0o100000 | (metadata.mode & 0o777)
                };
                out.u64(0x7ff);
                out.bytes(&qid);
                out.u32(mode);
                // The ordinary user Linux apps run as (tools/aeros-run.py).
                out.u32(APP_USER);
                out.u32(APP_USER);
                out.u64(if dir { 2 } else { 1 });
                out.u64(0);
                out.u64(metadata.size);
                out.u64(4096);
                out.u64(metadata.size.div_ceil(512));
                for _ in 0..4 {
                    out.u64(metadata.modified);
                    out.u64(0);
                }
                out.u64(0);
                out.u64(0);
            }
            26 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let valid = input.u32().ok_or(EPROTO)?;
                let mode = input.u32().ok_or(EPROTO)?;
                let (_uid, _gid) = (input.u32().ok_or(EPROTO)?, input.u32().ok_or(EPROTO)?);
                let size = input.u64().ok_or(EPROTO)?;
                let path = self.fid(fid)?.path.clone();
                check(&path, true)?;
                if valid & 8 != 0 {
                    let entry = self.fid(fid)?;
                    let result = match (entry.handle, entry.opened) {
                        (Some(handle), Opened::File { write: true }) => {
                            vfs::truncate(handle, size as usize)
                        }
                        _ => {
                            let descriptor = vfs::open_file(&path, false, false, false, 0, true)
                                .map_err(errno)?;
                            let result = vfs::truncate(descriptor, size as usize);
                            let _ = vfs::close(descriptor);
                            result
                        }
                    };
                    result.map_err(errno)?;
                }
                if valid & 1 != 0 {
                    let _ = vfs::chmod(&path, (mode & 0o777) as u16);
                }
            }
            12 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let flags = input.u32().ok_or(EPROTO)?;
                let path = self.fid(fid)?.path.clone();
                check(&path, true)?;
                let (metadata, qid) = stat(&path)?;
                let opened = if is_dir(metadata.mode) {
                    let entries = read_entries(&path)?;
                    self.fids.get_mut(&fid).ok_or(EBADF)?.entries = entries;
                    Opened::Dir
                } else {
                    let write = flags & 3 == O_WRONLY || flags & 3 == O_RDWR;
                    let truncate = write && flags & O_TRUNC != 0;
                    // The realtime scan runs here, once, not on every read.
                    let descriptor =
                        vfs::open_file(&path, false, false, truncate, 0, write).map_err(errno)?;
                    self.hold(fid, descriptor);
                    Opened::File { write }
                };
                self.fids.get_mut(&fid).ok_or(EBADF)?.opened = opened;
                out.bytes(&qid);
                out.u32(0);
            }
            14 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let name = input.string().ok_or(EPROTO)?;
                let flags = input.u32().ok_or(EPROTO)?;
                let mode = input.u32().ok_or(EPROTO)?;
                let path = child(&self.fid(fid)?.path, name)?;
                check(&path, true)?;
                let exclusive = flags & O_EXCL != 0;
                let descriptor = vfs::open_file(
                    &path,
                    true,
                    exclusive,
                    flags & O_TRUNC != 0,
                    (mode & 0o777) as u16,
                    true,
                )
                .map_err(errno)?;
                let (_, qid) = match stat(&path) {
                    Ok(found) => found,
                    Err(code) => {
                        let _ = vfs::close(descriptor);
                        return Err(code);
                    }
                };
                let entry = self.fids.get_mut(&fid).ok_or(EBADF)?;
                entry.release();
                entry.path = path;
                entry.opened = Opened::File { write: true };
                self.hold(fid, descriptor);
                out.bytes(&qid);
                out.u32(0);
            }
            116 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let offset = input.u64().ok_or(EPROTO)?;
                let count = input.u32().ok_or(EPROTO)?.min(self.msize - 11) as usize;
                let entry = self.fid(fid)?;
                if entry.opened == Opened::Dir {
                    return Err(EISDIR);
                }
                if entry.opened == Opened::No {
                    return Err(EBADF);
                }
                let held = entry.handle;
                let descriptor = match held {
                    Some(handle) => handle,
                    None => vfs::open_file_raw(&entry.path).map_err(errno)?,
                };
                let at = out.reserve_u32();
                let start = out.len();
                out.grow(count);
                let mut done = 0usize;
                let result = loop {
                    if done == count {
                        break Ok(());
                    }
                    // The offset is the guest's: past the end of numbers is an error.
                    let Some(at) = offset.checked_add(done as u64) else {
                        break Err(EINVAL);
                    };
                    match vfs::read_at(descriptor, at as usize, out.tail(start + done)) {
                        Ok(0) => break Ok(()),
                        Ok(read) => done += read,
                        Err(error) => break Err(errno(error)),
                    }
                };
                if held.is_none() {
                    let _ = vfs::close(descriptor);
                }
                result?;
                out.truncate(start + done);
                out.patch_u32(at, done as u32);
            }
            118 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let offset = input.u64().ok_or(EPROTO)?;
                let count = input.u32().ok_or(EPROTO)? as usize;
                let data = input.take(count).ok_or(EPROTO)?;
                let entry = self.fid(fid)?;
                if entry.opened != (Opened::File { write: true }) {
                    return Err(EBADF);
                }
                let held = entry.handle;
                let descriptor = match held {
                    Some(handle) => handle,
                    None => {
                        vfs::open_file(&entry.path, false, false, false, 0, true).map_err(errno)?
                    }
                };
                let mut done = 0usize;
                let result = loop {
                    if done == data.len() {
                        break Ok(());
                    }
                    let Some(at) = offset.checked_add(done as u64) else {
                        break Err(EINVAL);
                    };
                    match vfs::write_at(descriptor, at as usize, &data[done..]) {
                        Ok(0) => break Err(ENOSPC),
                        Ok(written) => done += written,
                        Err(error) => break Err(errno(error)),
                    }
                };
                if held.is_none() {
                    let _ = vfs::close(descriptor);
                }
                if done == 0 {
                    result?;
                }
                out.u32(done as u32);
            }
            120 => {
                let fid = input.u32().ok_or(EPROTO)?;
                self.fids.remove(&fid).ok_or(EBADF)?.release();
            }
            122 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let mut entry = self.fids.remove(&fid).ok_or(EBADF)?;
                entry.release();
                check(&entry.path, true)?;
                if entry.path == root() {
                    return Err(EBUSY);
                }
                let (metadata, _) = stat(&entry.path)?;
                self.release_under(&entry.path);
                vfs::remove(&entry.path, is_dir(metadata.mode)).map_err(errno)?;
            }
            40 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let offset = input.u64().ok_or(EPROTO)? as usize;
                let count = input.u32().ok_or(EPROTO)?.min(self.msize - 11) as usize;
                let entry = self.fid(fid)?;
                if entry.opened != Opened::Dir {
                    return Err(EBADF);
                }
                let at = out.reserve_u32();
                let start = out.len();
                for (index, item) in entry.entries.iter().enumerate().skip(offset) {
                    let size = 13 + 8 + 1 + 2 + item.name.len();
                    if out.len() - start + size > count {
                        break;
                    }
                    out.bytes(&item.qid);
                    out.u64(index as u64 + 1);
                    out.u8(item.kind);
                    out.string(&item.name);
                }
                let written = out.len() - start;
                out.patch_u32(at, written as u32);
            }
            72 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let name = input.string().ok_or(EPROTO)?;
                let mode = input.u32().ok_or(EPROTO)?;
                let path = child(&self.fid(fid)?.path, name)?;
                check(&path, true)?;
                vfs::create_directory(&path, (mode & 0o777) as u16).map_err(errno)?;
                let (_, qid) = stat(&path)?;
                out.bytes(&qid);
            }
            76 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let name = input.string().ok_or(EPROTO)?;
                let flags = input.u32().ok_or(EPROTO)?;
                let path = child(&self.fid(fid)?.path, name)?;
                check(&path, true)?;
                self.release_under(&path);
                vfs::remove(&path, flags & AT_REMOVEDIR != 0).map_err(errno)?;
            }
            74 => {
                let old_dir = input.u32().ok_or(EPROTO)?;
                let old_name = input.string().ok_or(EPROTO)?;
                let new_dir = input.u32().ok_or(EPROTO)?;
                let new_name = input.string().ok_or(EPROTO)?;
                let from = child(&self.fid(old_dir)?.path, old_name)?;
                let to = child(&self.fid(new_dir)?.path, new_name)?;
                check(&from, true)?;
                check(&to, true)?;
                self.release_under(&from);
                self.release_under(&to);
                vfs::rename(&from, &to).map_err(errno)?;
                self.moved(&from, &to);
            }
            20 => {
                let fid = input.u32().ok_or(EPROTO)?;
                let dir = input.u32().ok_or(EPROTO)?;
                let name = input.string().ok_or(EPROTO)?;
                let from = self.fid(fid)?.path.clone();
                let to = child(&self.fid(dir)?.path, name)?;
                check(&from, true)?;
                check(&to, true)?;
                self.release_under(&from);
                self.release_under(&to);
                vfs::rename(&from, &to).map_err(errno)?;
                self.moved(&from, &to);
            }
            8 => {
                let fid = input.u32().ok_or(EPROTO)?;
                self.fid(fid)?;
                let (total, free) = crate::datafs::home_space().unwrap_or((0, 0));
                out.u32(0x0102_1997);
                out.u32(4096);
                out.u64(total / 4096);
                out.u64(free / 4096);
                out.u64(free / 4096);
                out.u64(0);
                out.u64(0);
                out.u64(0);
                out.u32(vfs::MAX_NAME as u32);
            }
            50 => {
                self.fid(input.u32().ok_or(EPROTO)?)?;
            }
            108 => {}
            52 => {
                self.fid(input.u32().ok_or(EPROTO)?)?;
                out.u8(0);
            }
            54 => {
                self.fid(input.u32().ok_or(EPROTO)?)?;
                let _kind = input.u8().ok_or(EPROTO)?;
                let start = input.u64().ok_or(EPROTO)?;
                let length = input.u64().ok_or(EPROTO)?;
                let process = input.u32().ok_or(EPROTO)?;
                let client = input.string().ok_or(EPROTO)?;
                out.u8(2);
                out.u64(start);
                out.u64(length);
                out.u32(process);
                out.string(client);
            }
            16 | 18 | 70 => return Err(EPERM),
            _ => return Err(EOPNOTSUPP),
        }
        Ok(())
    }

    fn walk(&mut self, input: &mut Reader, out: &mut Writer) -> Result<(), u32> {
        let fid = input.u32().ok_or(EPROTO)?;
        let new_fid = input.u32().ok_or(EPROTO)?;
        let count = input.u16().ok_or(EPROTO)?;
        if count > 16 {
            return Err(EINVAL);
        }
        let source = self.fid(fid)?;
        if source.opened != Opened::No {
            return Err(EBADF);
        }
        if new_fid != fid && self.fids.contains_key(&new_fid) {
            return Err(EBADF);
        }
        let mut path = source.path.clone();
        let at = out.len();
        out.u16(0);
        let mut walked = 0u16;
        for index in 0..count {
            let name = input.string().ok_or(EPROTO)?;
            let next = match name {
                ".." => Ok(String::from(parent_of(&path))),
                "." => Ok(path.clone()),
                name => child(&path, name),
            };
            let found = next.and_then(|next| {
                let (metadata, qid) = stat(&next)?;
                if index + 1 < count && !is_dir(metadata.mode) {
                    return Err(ENOTDIR);
                }
                Ok((next, qid))
            });
            match found {
                Ok((next, qid)) => {
                    path = next;
                    out.bytes(&qid);
                    walked += 1;
                }
                Err(code) if index == 0 => return Err(code),
                Err(_) => break,
            }
        }
        out.patch_u16(at, walked);
        if walked == count {
            if new_fid == fid {
                self.fids.get_mut(&fid).ok_or(EBADF)?.path = path;
            } else {
                self.insert(new_fid, path)?;
            }
        }
        Ok(())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.array().map(|[byte]| byte)
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn string(&mut self) -> Option<&'a str> {
        let length = self.u16()? as usize;
        core::str::from_utf8(self.take(length)?).ok()
    }
}

struct Writer<'a> {
    out: &'a mut Vec<u8>,
}

impl<'a> Writer<'a> {
    fn new(out: &'a mut Vec<u8>, kind: u8, tag: u16) -> Self {
        out.extend_from_slice(&[0, 0, 0, 0, kind]);
        out.extend_from_slice(&tag.to_le_bytes());
        Writer { out }
    }

    fn restart(&mut self, kind: u8) {
        self.out.truncate(7);
        self.out[4] = kind;
    }

    fn finish(&mut self) {
        let size = self.out.len() as u32;
        self.out[..4].copy_from_slice(&size.to_le_bytes());
    }

    fn len(&self) -> usize {
        self.out.len()
    }

    fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, value: &[u8]) {
        self.out.extend_from_slice(value);
    }

    fn string(&mut self, value: &str) {
        self.u16(value.len() as u16);
        self.bytes(value.as_bytes());
    }

    fn reserve_u32(&mut self) -> usize {
        let at = self.out.len();
        self.u32(0);
        at
    }

    fn patch_u16(&mut self, at: usize, value: u16) {
        self.out[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn patch_u32(&mut self, at: usize, value: u32) {
        self.out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn grow(&mut self, count: usize) {
        self.out.resize(self.out.len() + count, 0);
    }

    fn tail(&mut self, from: usize) -> &mut [u8] {
        &mut self.out[from..]
    }

    fn truncate(&mut self, length: usize) {
        self.out.truncate(length);
    }
}

fn within(path: &str, base: &str) -> bool {
    path == base || (path.starts_with(base) && path.as_bytes().get(base.len()) == Some(&b'/'))
}
