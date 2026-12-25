use crate::datafs;
use crate::fat;
use crate::sync::TicketLock;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicU8, Ordering};

const MAX_NODES: usize = 2048;
const MAX_HANDLES: usize = 64;
/// Open-file slots each table keeps for the kernel and elevated programs.
pub(crate) const HANDLE_RESERVE: usize = 8;
/// Most open files one unelevated program may hold in each table.
pub(crate) const HANDLES_PER_PROGRAM: usize = 24;
pub const MAX_NAME: usize = 255;
/// The longest path an open file remembers.
pub const PATH_BYTES: usize = 255;
const MAX_DEPTH: usize = 16;
const ROOT_NODE: u16 = 0;
const READ_BITS: u16 = 0o444;
// Was 8; the quarantine store's at-rest encryption key (antivirus.rs) added
// one permanent consumer of this pool (previously only ever /tmp scratch
// files and quarantine entries, all transient), and self-tests that
// exercise encryption need their own scratch file on top of that. /proc and /sys keep
// about sixty generated files and links here (the fd links and the per-process
// files come and go), and real programs keep many small files in /tmp, so as
// many as a one-byte storage index allows (255 means static).
const MAX_MUTABLE_FILES: usize = 250;
const MUTABLE_FILE_BYTES: usize = 4096;
/// The most a file outside `/data` may hold; past `MUTABLE_FILE_BYTES` its
/// bytes live in the kernel heap, so in practice the heap (an eighth of the
/// memory) is the limit.
const TMP_FILE_BYTES: usize = 1 << 30;
/// A node whose name was removed while it was open: it goes when its last
/// handle closes.
const ORPHAN: u16 = u16::MAX;
const STATIC_STORAGE: u8 = u8::MAX;
/// How many symlink hops `resolve_following` will chase before giving up -
/// generous for any real use, tight enough that a cycle (`ln -s a b; ln -s
/// b a`) fails fast instead of spinning.
const MAX_SYMLINK_HOPS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Empty,
    Directory,
    File,
    /// A symbolic link. Its target string lives in the same `MUTABLE_FILES`
    /// pool a regular mutable file's content does (see `create_symlink`),
    /// capped at `MAX_NAME` bytes rather than the pool's full per-slot
    /// capacity - real symlink targets are always short paths. Only ever
    /// created in the in-memory tmpfs subtree (`/tmp`); `/data`, `/home` and
    /// `/media` refuse `symlink()` outright since FAT has no on-disk
    /// representation for one.
    Symlink,
}

#[derive(Clone, Copy)]
struct Node {
    kind: NodeKind,
    parent: u16,
    name: [u8; MAX_NAME],
    name_len: u8,
    mode: u16,
    data: &'static [u8],
    storage: u8,
    /// A hard link: the node holding this name's file (`NO_LINK` for none).
    link: u16,
    /// Last change, Unix seconds (0 for the image's own files, which report
    /// the boot time).
    modified: u32,
    /// A symlink a program that hasn't elevated made: the kernel and
    /// elevated programs don't follow it (Linux's `protected_symlinks`), so
    /// a link planted in `/tmp` can't aim their writes at system files.
    program_link: bool,
}

/// Now, in the Unix seconds a node records.
fn now_seconds() -> u32 {
    crate::rtc::unix_seconds() as u32
}

/// When this boot began, the time the image's own files report.
fn boot_seconds() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static BOOT: AtomicU64 = AtomicU64::new(0);
    match BOOT.load(Ordering::Relaxed) {
        0 => {
            let now = crate::rtc::unix_seconds()
                .saturating_sub(crate::time::monotonic_nanoseconds() / 1_000_000_000);
            BOOT.store(now, Ordering::Relaxed);
            now
        }
        seen => seen,
    }
}

const NO_LINK: u16 = u16::MAX;

impl Node {
    const EMPTY: Self = Self {
        kind: NodeKind::Empty,
        parent: ROOT_NODE,
        name: [0; MAX_NAME],
        name_len: 0,
        mode: 0,
        data: &[],
        storage: STATIC_STORAGE,
        link: NO_LINK,
        modified: 0,
        program_link: false,
    };

    const ROOT: Self = Self {
        kind: NodeKind::Directory,
        parent: ROOT_NODE,
        name: [0; MAX_NAME],
        name_len: 0,
        mode: 0o755,
        data: &[],
        storage: STATIC_STORAGE,
        link: NO_LINK,
        modified: 0,
        program_link: false,
    };

    fn named(kind: NodeKind, parent: u16, name: &str, mode: u16, data: &'static [u8]) -> Self {
        let mut stored = [0; MAX_NAME];
        stored[..name.len()].copy_from_slice(name.as_bytes());
        Self {
            kind,
            parent,
            name: stored,
            name_len: name.len() as u8,
            mode,
            data,
            storage: STATIC_STORAGE,
            link: NO_LINK,
            modified: 0,
            program_link: false,
        }
    }

    fn name_matches(&self, name: &str) -> bool {
        self.name_len as usize == name.len()
            && self.name[..self.name_len as usize] == *name.as_bytes()
    }

    fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }
}

fn short_name_char_ok(byte: u8) -> bool {
    byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
}

/// Maps a VFS file name to a FAT 8.3 short name. Deliberately an identity
/// mapping with no case-folding or truncation: since VFS names within one
/// directory are already unique, requiring the name to already be
/// short-name-shaped (and uppercase) guarantees two different VFS names can
/// never collide into the same on-disk short name.
fn vfs_name_to_short(name: &str) -> Option<[u8; 11]> {
    let bytes = name.as_bytes();
    let dot = bytes.iter().position(|byte| *byte == b'.')?;
    let (base, rest) = bytes.split_at(dot);
    let ext = &rest[1..];
    if base.is_empty() || base.len() > 8 || ext.is_empty() || ext.len() > 3 {
        return None;
    }
    if !base.iter().all(|b| short_name_char_ok(*b)) || !ext.iter().all(|b| short_name_char_ok(*b)) {
        return None;
    }
    let mut short = [b' '; 11];
    short[..base.len()].copy_from_slice(base);
    short[8..8 + ext.len()].copy_from_slice(ext);
    Some(short)
}

/// Inverse of [`vfs_name_to_short`]: reconstructs `BASE.EXT` from a raw
/// FAT directory-entry short name, rejecting anything that wouldn't have
/// been produced by our own mapping (so files created by something other
/// than the VFS's own persistent-storage mount are just left alone).
fn short_name_to_vfs(short: &[u8; 11]) -> Option<([u8; 12], usize)> {
    let base_len = short[..8]
        .iter()
        .rposition(|b| *b != b' ')
        .map_or(0, |index| index + 1);
    let ext_len = short[8..11]
        .iter()
        .rposition(|b| *b != b' ')
        .map_or(0, |index| index + 1);
    if base_len == 0 || ext_len == 0 {
        return None;
    }
    if !short[..base_len].iter().all(|b| short_name_char_ok(*b))
        || !short[8..8 + ext_len].iter().all(|b| short_name_char_ok(*b))
    {
        return None;
    }
    let mut out = [0u8; 12];
    out[..base_len].copy_from_slice(&short[..base_len]);
    out[base_len] = b'.';
    out[base_len + 1..base_len + 1 + ext_len].copy_from_slice(&short[8..8 + ext_len]);
    Some((out, base_len + 1 + ext_len))
}

/// Directory counterpart to `vfs_name_to_short`: directories conventionally
/// have no extension, so this is deliberately a *different, non-
/// overlapping* naming convention (no dot allowed at all) rather than
/// reusing the file mapping with an empty extension - keeping the two
/// separate means a name can never be ambiguous between "persisted file"
/// and "persisted directory" enumeration.
fn vfs_dir_name_to_short(name: &str) -> Option<[u8; 11]> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 8 || bytes.contains(&b'.') {
        return None;
    }
    if !bytes.iter().all(|b| short_name_char_ok(*b)) {
        return None;
    }
    let mut short = [b' '; 11];
    short[..bytes.len()].copy_from_slice(bytes);
    Some(short)
}

/// Inverse of `vfs_dir_name_to_short`. Only accepts a short name with a
/// fully blank extension field, so it can never collide with a name
/// `short_name_to_vfs` (the file mapping) would also accept.
fn short_dir_name_to_vfs(short: &[u8; 11]) -> Option<([u8; 8], usize)> {
    if short[8..11] != *b"   " {
        return None;
    }
    let base_len = short[..8]
        .iter()
        .rposition(|b| *b != b' ')
        .map_or(0, |index| index + 1);
    if base_len == 0 || !short[..base_len].iter().all(|b| short_name_char_ok(*b)) {
        return None;
    }
    let mut out = [0u8; 8];
    out[..base_len].copy_from_slice(&short[..base_len]);
    Some((out, base_len))
}

/// True for the top-level `/tmp` and `/data` mount points themselves (not
/// their contents) - both are writable subtrees, but the mounts can't be
/// removed, renamed or chmod'd out from under the rest of the kernel.
fn is_mutable_mount(node: &Node) -> bool {
    node.parent == ROOT_NODE && (node.name_matches("tmp") || node.name_matches("data"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Protection {
    None,
    /// Readable by anyone, changed only by the system or an elevated user.
    Changes,
    /// Not even readable by an unprivileged caller.
    Secret,
}

/// Everything directly in `/data` is the system's: readable by anyone and
/// changed only by the system or an elevated user, unless listed here (a
/// directory covers what is inside it).
const SECRET_DATA: [&str; 8] = [
    "ACCOUNT.DAT",
    "QUARKEY.DAT",
    "WIFI.DAT",
    "QUAR",
    "LOCKED.DAT",
    "DURESS.DAT",
    "BTKEYS.DAT",
    "AEROMEM.DAT",
];
/// The user's own folders when there is no home volume.
const USER_DATA: [&str; 5] = ["Notes", "Documents", "Downloads", "Desktop", ".trash"];

/// Boot-partition files the system owns whole (the home volume, the Linux
/// image, firmware): never shown in `/data`, never made or replaced through
/// it. Neither is any file too big for `/data` to hold, since a write
/// would cut it down.
const RESERVED_DATA: [&str; 6] = [
    "HOME",
    "ROOTFS",
    "VMLINUZ",
    "INITRD",
    "FIRMWARE.PAK",
    "INSTALL.CFG",
];

fn listed(list: &[&str], name: &str) -> bool {
    list.iter().any(|entry| entry.eq_ignore_ascii_case(name))
}

fn data_protection(name: &str) -> Protection {
    if listed(&SECRET_DATA, name) {
        Protection::Secret
    } else if listed(&USER_DATA, name) {
        Protection::None
    } else {
        Protection::Changes
    }
}

const SCOPE_RESTRICTED: u8 = 1;
const SCOPE_SYSTEM: u8 = 2;
/// `/proc`, `/sys` and `/dev` reading or writing their backing files.
const SCOPE_PROCFS: u8 = 4;

/// The guest's cores run no scheduler tasks, so their scope is the core's own;
/// everywhere else it belongs to the running task, so it follows the task
/// and never leaks to another task or core.
static CORE_SCOPE: [AtomicU8; 64] = [const { AtomicU8::new(0) }; 64];

fn guest_core() -> Option<usize> {
    let cpu = crate::smp::current_logical()?;
    let tick_only = crate::arch::interrupts::TICK_ONLY_CPUS.load(Ordering::Acquire);
    (cpu < 64 && tick_only & (1 << cpu) != 0).then_some(cpu)
}

fn current_scope() -> u8 {
    match guest_core() {
        Some(cpu) => CORE_SCOPE[cpu].load(Ordering::Acquire),
        None => crate::scheduler::file_scope(),
    }
}

fn with_scope<R>(change: impl FnOnce(u8) -> u8, body: impl FnOnce() -> R) -> R {
    let core = guest_core();
    let previous = current_scope();
    let scope = change(previous);
    match core {
        Some(cpu) => CORE_SCOPE[cpu].store(scope, Ordering::Release),
        None => {
            crate::scheduler::swap_file_scope(scope);
        }
    }
    let result = body();
    match core {
        Some(cpu) => CORE_SCOPE[cpu].store(previous, Ordering::Release),
        None => {
            crate::scheduler::swap_file_scope(previous);
        }
    }
    result
}

/// Runs `body` with this task's file operations counted as those of a user
/// who has not elevated (`restricted`), or not.
pub fn as_user<R>(restricted: bool, body: impl FnOnce() -> R) -> R {
    let bit = if restricted { SCOPE_RESTRICTED } else { 0 };
    with_scope(|scope| (scope & !SCOPE_RESTRICTED) | bit, body)
}

/// Runs `body` as the `/proc` view: only it may use the backing directories.
pub(crate) fn as_procfs<R>(body: impl FnOnce() -> R) -> R {
    with_scope(|scope| scope | SCOPE_PROCFS, body)
}

const BACKING_DIRECTORIES: [&str; 3] = [".proc", ".sys", ".dev"];

/// Whether `path` is in the hidden directories `/proc`, `/sys` and `/dev` are
/// rendered into. Programs never reach them directly, through a link or
/// with `..`: what is there is written for one reader at a time.
fn backing_path(path: &str) -> bool {
    let Some(normal) = normalize(path) else {
        return false;
    };
    let mut parts = normal.as_str().split('/').filter(|part| !part.is_empty());
    parts.next() == Some("tmp")
        && parts
            .next()
            .is_some_and(|part| BACKING_DIRECTORIES.contains(&part))
}

fn guard_backing(path: &str) -> Result<(), VfsError> {
    if current_scope() & (SCOPE_PROCFS | SCOPE_SYSTEM) == 0 && backing_path(path) {
        return Err(VfsError::NotFound);
    }
    Ok(())
}

/// `/proc/self` is rendered into a directory of the calling process's own, so
/// one process never reads what was written for another.
fn self_view(path: &str) -> Option<crate::shell::Text<256>> {
    const SELF: &str = "/tmp/.proc/self";
    let rest = path.strip_prefix(SELF)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let mut view = crate::shell::Text::new();
    let _ = write!(
        view,
        "/tmp/.proc/.self{}{}",
        crate::procfs::current_pid(),
        rest
    );
    Some(view)
}

/// Runs `body` as the system itself: bookkeeping the kernel does on behalf of
/// whoever set it off (quarantining a file, appending to the audit log).
pub fn as_system<R>(body: impl FnOnce() -> R) -> R {
    with_scope(|scope| scope | SCOPE_SYSTEM, body)
}

/// Paths outside `/data` that only the system or an elevated user may
/// change: the system image (through the union root those writes would
/// replace its programs), the union root's own store and the package
/// manager's trust store and installs.
fn system_path(path: &str) -> bool {
    let mut components = [""; 2];
    let mut depth = 0usize;
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => depth = depth.saturating_sub(1),
            name => {
                if depth < components.len() {
                    components[depth] = name;
                }
                depth += 1;
            }
        }
    }
    match components[0] {
        "" | "tmp" | "data" | "proc" | "sys" | "dev" | "media" => false,
        "home" => {
            depth > 1
                && (components[1].eq_ignore_ascii_case(".root")
                    || components[1].eq_ignore_ascii_case("pkg"))
        }
        _ => true,
    }
}

/// `path` with `.`, `..` and repeated slashes resolved; `None` when it is
/// not absolute or does not fit.
pub(crate) fn normalize(path: &str) -> Option<crate::shell::Text<256>> {
    if !path.starts_with('/') {
        return None;
    }
    let mut parts = [""; 64];
    let mut count = 0usize;
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => count = count.saturating_sub(1),
            name => {
                *parts.get_mut(count)? = name;
                count += 1;
            }
        }
    }
    let mut out = crate::shell::Text::new();
    if count == 0 {
        out.push_byte(b'/');
    }
    for part in &parts[..count] {
        if !out.push_byte(b'/') || !out.push_str_checked(part) {
            return None;
        }
    }
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// Looking at the entry itself (its metadata).
    Look,
    /// Opening it or anything below it, or changing it.
    Enter,
    /// Moving or deleting it, which takes any folder below along.
    Move,
}

/// Password-locked folders (`settings::locked_folder`). Only callers that
/// may override file protection (the desktop, which asks for the password
/// itself, the system, an elevated user) reach into one or move it; other
/// programs and Linux see no more than its name. In a decoy session they are
/// not there at all, except for the system.
fn guard_locked(path: &str, reach: Reach) -> Result<(), VfsError> {
    let Some(normal) = normalize(path) else {
        return if home(path).is_some() {
            Err(VfsError::InvalidPath)
        } else {
            Ok(())
        };
    };
    let path = normal.as_str();
    if home(path).is_none() || current_scope() & SCOPE_SYSTEM != 0 {
        return Ok(());
    }
    let decoy = crate::desktop::decoy_session();
    let restricted = caller_restricted();
    // The antivirus quarantine is the system's alone.
    if restricted && crate::settings::within(path, "/home/.quarantine") {
        return Err(VfsError::PermissionDenied);
    }
    if !decoy && !restricted {
        return Ok(());
    }
    if let Some(end) = crate::settings::locked_folder(path) {
        if decoy {
            return Err(VfsError::NotFound);
        }
        if reach != Reach::Look || end < path.trim_end_matches('/').len() {
            return Err(VfsError::PermissionDenied);
        }
    }
    if reach == Reach::Move && crate::settings::locked_under(path) {
        return Err(if decoy {
            VfsError::Busy
        } else {
            VfsError::PermissionDenied
        });
    }
    Ok(())
}

/// After a rename on a volume: folder locks move with their folders.
fn locks_follow(source: &str, destination: &str) {
    if home(source).is_none() || home(destination).is_none() {
        return;
    }
    if let (Some(from), Some(to)) = (normalize(source), normalize(destination)) {
        crate::settings::locked_folders_moved(from.as_str(), to.as_str());
    }
}

/// In a decoy session a directory listing on a volume leaves locked
/// folders out.
fn hidden_in_decoy(descriptor: u32, entry: &DirectoryEntry) -> bool {
    if !crate::desktop::decoy_session() || current_scope() & SCOPE_SYSTEM != 0 {
        return false;
    }
    let Some((bytes, length)) = datafs::descriptor_path(descriptor) else {
        return false;
    };
    let name = &entry.name[..entry.name_len as usize];
    let mut path: crate::shell::Text<256> = crate::shell::Text::new();
    let joined = core::str::from_utf8(&bytes[..length]).is_ok_and(|parent| {
        path.push_str_checked(parent.trim_end_matches('/'))
            && path.push_byte(b'/')
            && core::str::from_utf8(name).is_ok_and(|name| path.push_str_checked(name))
    });
    joined && crate::settings::locked_folder(path.as_str()).is_some()
}

/// Refuses an unprivileged caller a change under a `system_path`.
fn guard_path(path: &str) -> Result<(), VfsError> {
    if system_path(path) && caller_restricted() {
        return Err(VfsError::PermissionDenied);
    }
    Ok(())
}

/// True when the caller may not touch protected files: a program without
/// `CAP_DAC_OVERRIDE`, or the shell of a user who has not elevated.
/// Who a new open file counts against: an unelevated user program (by
/// process) or a restricted guest core; `None` for the kernel and elevated
/// programs, which are not limited.
pub(crate) fn handle_owner() -> Option<u64> {
    if let Some(core) = guest_core() {
        return caller_restricted().then_some(u64::MAX - core as u64);
    }
    let group = crate::scheduler::current_user_group()?;
    (!crate::syscall::caller_unlimited()).then_some(group)
}

/// Whether `owner` may take one more open-file slot from a table with `free`
/// slots left, of which it already holds `held`.
pub(crate) fn may_hold_handle(owner: Option<u64>, free: usize, held: usize) -> bool {
    owner.is_none() || (free > HANDLE_RESERVE && held < HANDLES_PER_PROGRAM)
}

/// Nodes and file slots of the in-memory tree that programs leave for the
/// system (rule 22): one program filling `/tmp` must not stop the kernel's
/// own files (`/proc` mirrors, the Linux agent's files, logs).
const NODE_RESERVE: usize = 64;
const FILE_RESERVE: usize = 16;

/// Whether the caller is held to the reserves: a program that hasn't
/// elevated, or the Linux guest through the file share. The kernel (system
/// scope or full capabilities) is not.
fn storage_limited() -> bool {
    if current_scope() & SCOPE_SYSTEM != 0 {
        return false;
    }
    handle_owner().is_some() || !crate::syscall::caller_unlimited()
}

/// An unelevated caller filling `/tmp` with files stops with the file
/// reserve still free; the kernel can then still create one. Returns (files
/// the program got, verified).
#[cfg(feature = "boot-test")]
pub fn storage_reserve_self_test() -> (usize, bool) {
    const DIRECTORY: &str = "/tmp/reserve-test";
    let free_files = || {
        MUTABLE_FILES
            .lock()
            .iter()
            .filter(|file| !file.used)
            .count()
    };
    let _ = create_directory(DIRECTORY, 0o777);
    let mut made = 0usize;
    let refused = crate::syscall::as_unelevated(|| {
        loop {
            let mut path = crate::shell::Text::<64>::new();
            let _ = core::fmt::Write::write_fmt(&mut path, format_args!("{DIRECTORY}/f{made}"));
            match open_file(path.as_str(), true, true, false, 0o600, true) {
                Ok(descriptor) => {
                    let _ = close(descriptor);
                    made += 1;
                }
                Err(VfsError::NodeLimit) => break true,
                Err(_) => break false,
            }
            if made > MAX_MUTABLE_FILES {
                break false;
            }
        }
    });
    let left = free_files();
    let kernel = open_file("/tmp/reserve-test/kernel", true, true, false, 0o600, true)
        .map(close)
        .is_ok();
    let _ = remove("/tmp/reserve-test/kernel", false);
    for index in 0..made {
        let mut path = crate::shell::Text::<64>::new();
        let _ = core::fmt::Write::write_fmt(&mut path, format_args!("{DIRECTORY}/f{index}"));
        let _ = remove(path.as_str(), false);
    }
    let _ = remove(DIRECTORY, true);
    (made, refused && left == FILE_RESERVE && kernel)
}

fn caller_restricted() -> bool {
    let scope = current_scope();
    if scope & SCOPE_SYSTEM != 0 {
        return false;
    }
    scope & SCOPE_RESTRICTED != 0
        || (guest_core().is_none() && !crate::syscall::may_override_file_protection())
}

#[derive(Clone, Copy)]
struct MutableFile {
    used: bool,
    length: usize,
    data: [u8; MUTABLE_FILE_BYTES],
    /// Where the bytes are once the file has outgrown `data` (a kernel heap
    /// block of `capacity` bytes); 0 while they are in `data`.
    big: usize,
    capacity: usize,
}

impl MutableFile {
    const EMPTY: Self = Self {
        used: false,
        length: 0,
        data: [0; MUTABLE_FILE_BYTES],
        big: 0,
        capacity: 0,
    };

    /// All the backing bytes (`length` of them are the file's).
    fn slice(&self) -> &[u8] {
        if self.big == 0 {
            &self.data
        } else {
            // SAFETY: `big` is a live heap block of `capacity` bytes owned by
            // this slot (see `reserve` and `release`).
            unsafe { core::slice::from_raw_parts(self.big as *const u8, self.capacity) }
        }
    }

    fn slice_mut(&mut self) -> &mut [u8] {
        if self.big == 0 {
            &mut self.data
        } else {
            // SAFETY: as in `slice`, and the slot is borrowed mutably.
            unsafe { core::slice::from_raw_parts_mut(self.big as *mut u8, self.capacity) }
        }
    }

    /// Makes room for `bytes`, moving the content to the kernel heap when
    /// `data` is too small. False when that is past `limit` or the heap is
    /// out of space.
    fn reserve(&mut self, bytes: usize, limit: usize) -> Result<(), VfsError> {
        let current = if self.big == 0 {
            MUTABLE_FILE_BYTES
        } else {
            self.capacity
        };
        if bytes <= current {
            return Ok(());
        }
        if bytes > limit {
            return Err(VfsError::FileTooLarge);
        }
        let mut capacity = current.max(MUTABLE_FILE_BYTES) * 2;
        while capacity < bytes {
            capacity *= 2;
        }
        capacity = capacity.min(limit).max(bytes);
        // When doubling does not fit, the exact size still might.
        let exact = bytes.next_multiple_of(4096).min(capacity);
        let Some((block, capacity)) = [capacity, exact].into_iter().find_map(|size| {
            if !heap_room_for(size) {
                return None;
            }
            let layout = core::alloc::Layout::from_size_align(size, 16).ok()?;
            Some((crate::heap::HEAP.allocate(layout)?, size))
        }) else {
            return Err(VfsError::NoSpace);
        };
        // SAFETY: a fresh block of `capacity` bytes; the old content (at most
        // `length` bytes of `slice()`) is copied into it before it is freed.
        unsafe {
            core::ptr::write_bytes(block.as_ptr(), 0, capacity);
            core::ptr::copy_nonoverlapping(self.slice().as_ptr(), block.as_ptr(), self.length);
        }
        self.release();
        self.big = block.as_ptr() as usize;
        self.capacity = capacity;
        Ok(())
    }

    /// Gives back the heap block, if there is one (the content is gone).
    fn release(&mut self) {
        if self.big != 0 {
            if let Some(block) = core::ptr::NonNull::new(self.big as *mut u8) {
                crate::heap::HEAP.deallocate(block);
            }
            self.big = 0;
            self.capacity = 0;
        }
    }

    /// Frees the slot.
    fn clear(&mut self) {
        self.release();
        *self = Self::EMPTY;
    }
}

#[derive(Clone, Copy)]
struct OpenHandle {
    node: u16,
    generation: u16,
    cursor: usize,
    open: bool,
    /// Written through this handle since it was opened (scanned on close).
    dirty: bool,
    /// `handle_owner` when it was opened, 0 for none.
    owner: u64,
}

impl OpenHandle {
    const EMPTY: Self = Self {
        node: 0,
        generation: 1,
        cursor: 0,
        open: false,
        dirty: false,
        owner: 0,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    InvalidPath,
    Traversal,
    NameTooLong,
    DepthExceeded,
    NotFound,
    NotDirectory,
    IsDirectory,
    Exists,
    PermissionDenied,
    NodeLimit,
    HandleLimit,
    BadDescriptor,
    OffsetOverflow,
    FileTooLarge,
    /// The memory a tmpfs file grows into ran out (`ENOSPC`).
    NoSpace,
    NotEmpty,
    Busy,
    /// A name under `/data` couldn't be mapped to a FAT 8.3 short name for
    /// persistence - distinct from `InvalidPath` so the caller can tell a
    /// user "name must be short and uppercase" instead of a generic
    /// "invalid path" that gives no clue what was actually wrong with an
    /// otherwise perfectly normal-looking name like `report.txt`.
    PersistNameUnsupported,
    /// A symlink chain exceeded `MAX_SYMLINK_HOPS` while being followed -
    /// either a genuine cycle or just a chain deeper than any legitimate
    /// use needs; either way, resolution stops instead of looping forever.
    TooManyLinks,
}

#[derive(Clone, Copy)]
pub struct InitramfsEntry {
    pub path: &'static str,
    pub data: &'static [u8],
    pub mode: u16,
}

#[derive(Clone, Copy)]
pub struct FileView {
    pub data: &'static [u8],
    pub mode: u16,
}

#[derive(Clone, Copy)]
pub struct Metadata {
    pub inode: u64,
    pub mode: u32,
    pub size: u64,
    /// Last modification, Unix seconds (0 when the filesystem doesn't record it).
    pub modified: u64,
}

#[derive(Clone, Copy)]
pub struct DirectoryEntry {
    pub inode: u64,
    pub kind: u8,
    pub name: [u8; MAX_NAME],
    pub name_len: u8,
    pub size: u64,
    /// Last modification, Unix seconds (0 when it isn't recorded).
    pub modified: u64,
}

#[derive(Clone, Copy)]
pub struct VfsStats {
    pub nodes: usize,
    pub directories: usize,
    pub files: usize,
    pub bytes: usize,
    pub open_handles: usize,
    pub mutable_files: usize,
    pub mutable_bytes: usize,
    pub verified: bool,
}

struct ParsedPath<'a> {
    components: [&'a str; MAX_DEPTH],
    count: usize,
}

impl ParsedPath<'_> {
    fn parse(path: &str) -> Result<ParsedPath<'_>, VfsError> {
        if !path.starts_with('/') || path.as_bytes().contains(&0) {
            return Err(VfsError::InvalidPath);
        }
        let mut parsed = ParsedPath {
            components: [""; MAX_DEPTH],
            count: 0,
        };
        for component in path.split('/') {
            if component.is_empty() || component == "." {
                continue;
            }
            if component == ".." {
                if parsed.count == 0 {
                    return Err(VfsError::Traversal);
                }
                parsed.count -= 1;
                continue;
            }
            if component.len() > MAX_NAME {
                return Err(VfsError::NameTooLong);
            }
            if component
                .as_bytes()
                .iter()
                .any(|byte| *byte < 0x20 || *byte == 0x7f)
            {
                return Err(VfsError::InvalidPath);
            }
            if parsed.count == MAX_DEPTH {
                return Err(VfsError::DepthExceeded);
            }
            parsed.components[parsed.count] = component;
            parsed.count += 1;
        }
        Ok(parsed)
    }
}

pub struct Vfs {
    nodes: [Node; MAX_NODES],
    node_count: usize,
    handles: [OpenHandle; MAX_HANDLES],
}

impl Vfs {
    const fn new() -> Self {
        let mut nodes = [Node::EMPTY; MAX_NODES];
        nodes[0] = Node::ROOT;
        Self {
            nodes,
            node_count: 1,
            handles: [OpenHandle::EMPTY; MAX_HANDLES],
        }
    }

    /// In place: the node table is too big to build as a temporary.
    fn reset(&mut self) {
        self.nodes.fill(Node::EMPTY);
        self.nodes[0] = Node::ROOT;
        self.node_count = 1;
        self.handles.fill(OpenHandle::EMPTY);
    }

    fn mount(
        &mut self,
        entries: &[InitramfsEntry],
        more: &[&[InitramfsEntry]],
    ) -> Result<(), VfsError> {
        for entry in entries.iter().chain(more.iter().copied().flatten()) {
            self.mount_file(entry.path, entry.data, entry.mode)?;
        }
        self.mount_directory("/tmp", 0o777)?;
        self.mount_directory("/data", 0o777)?;
        self.mount_directory("/home", 0o755)?;
        self.mount_directory("/media", 0o755)?;
        self.mount_directory(datafs::STORAGE, 0o755)?;
        for path in ["/var", "/opt", "/srv", "/root"] {
            self.mount_directory(path, 0o755)?;
        }
        self.load_persisted_files();
        Ok(())
    }

    /// Surfaces files a previous boot wrote under `/data` (via
    /// [`fat::write_root_file`]) as VFS nodes again, loading their content
    /// into a mutable-file slot so the existing read/write/seek code paths
    /// work unmodified. Runs once at mount time; if node or mutable-file
    /// slots run out partway through, the remaining on-disk files are
    /// simply left unlisted rather than failing the whole mount.
    fn load_persisted_files(&mut self) {
        let Some(data_node) = self.find_child(ROOT_NODE, "data") else {
            return;
        };
        let mut entries = [fat::FatFileEntry::EMPTY; MAX_MUTABLE_FILES];
        let count = fat::list_root_files(&mut entries);
        for entry in &entries[..count] {
            let Some((name_buf, name_len)) = short_name_to_vfs(&entry.name) else {
                continue;
            };
            let Ok(name) = core::str::from_utf8(&name_buf[..name_len]) else {
                continue;
            };
            if listed(&RESERVED_DATA, name)
                || entry.bytes as usize > MUTABLE_FILE_BYTES
                || self.find_child(data_node, name).is_some()
            {
                continue;
            }
            let slot = {
                let mut files = MUTABLE_FILES.lock();
                match files.iter().position(|file| !file.used) {
                    Some(slot) => {
                        files[slot] = MutableFile {
                            used: true,
                            ..MutableFile::EMPTY
                        };
                        slot
                    }
                    None => return,
                }
            };
            let Ok(node) = self.add_node(NodeKind::File, data_node, name, 0o644, &[]) else {
                MUTABLE_FILES.lock()[slot].clear();
                continue;
            };
            self.nodes[node as usize].storage = slot as u8;
            let want = (entry.bytes as usize).min(MUTABLE_FILE_BYTES);
            let mut files = MUTABLE_FILES.lock();
            let length =
                fat::read_root_file(&entry.name, &mut files[slot].data[..want]).unwrap_or(0);
            files[slot].length = length;
        }
        // Subdirectories persist as empty shells only - a prior session's
        // files placed *inside* one aren't tracked by this design (only
        // things directly under /data are), so there's nothing further to
        // repopulate here even though the directory itself comes back.
        let mut directories = [fat::FatFileEntry::EMPTY; 4];
        let directory_count = fat::list_root_directories(&mut directories);
        for entry in &directories[..directory_count] {
            let Some((name_buf, name_len)) = short_dir_name_to_vfs(&entry.name) else {
                continue;
            };
            let Ok(name) = core::str::from_utf8(&name_buf[..name_len]) else {
                continue;
            };
            if self.find_child(data_node, name).is_some() {
                continue;
            }
            let _ = self.add_node(NodeKind::Directory, data_node, name, 0o755, &[]);
        }
    }

    /// The FAT short name a write to this node should be mirrored to, or
    /// `None` if it isn't a `/data`-backed file (the common case).
    fn persisted_short_name(&self, node: &Node) -> Option<[u8; 11]> {
        let data_node = self.find_child(ROOT_NODE, "data")?;
        if node.parent != data_node {
            return None;
        }
        vfs_name_to_short(node.name_str())
    }

    /// Directory counterpart to `persisted_short_name`.
    fn persisted_dir_short_name(&self, node: &Node) -> Option<[u8; 11]> {
        let data_node = self.find_child(ROOT_NODE, "data")?;
        if node.parent != data_node {
            return None;
        }
        vfs_dir_name_to_short(node.name_str())
    }

    fn mount_directory(&mut self, path: &str, mode: u16) -> Result<(), VfsError> {
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::Exists);
        }
        let mut parent = ROOT_NODE;
        for component in &parsed.components[..parsed.count - 1] {
            parent = self
                .find_child(parent, component)
                .ok_or(VfsError::NotFound)?;
            if self.nodes[parent as usize].kind != NodeKind::Directory {
                return Err(VfsError::NotDirectory);
            }
        }
        let name = parsed.components[parsed.count - 1];
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        self.add_node(NodeKind::Directory, parent, name, mode & 0o777, &[])?;
        Ok(())
    }

    fn mount_file(&mut self, path: &str, data: &'static [u8], mode: u16) -> Result<(), VfsError> {
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::IsDirectory);
        }
        let mut parent = ROOT_NODE;
        for component in &parsed.components[..parsed.count - 1] {
            parent = match self.find_child(parent, component) {
                Some(index) if self.nodes[index as usize].kind == NodeKind::Directory => index,
                Some(_) => return Err(VfsError::NotDirectory),
                None => self.add_node(NodeKind::Directory, parent, component, 0o755, &[])?,
            };
        }
        let name = parsed.components[parsed.count - 1];
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        self.add_node(NodeKind::File, parent, name, mode & 0o777, data)?;
        Ok(())
    }

    fn add_node(
        &mut self,
        kind: NodeKind,
        parent: u16,
        name: &str,
        mode: u16,
        data: &'static [u8],
    ) -> Result<u16, VfsError> {
        if storage_limited() {
            let empty = (1..self.node_count)
                .filter(|index| self.nodes[*index].kind == NodeKind::Empty)
                .count();
            if MAX_NODES - self.node_count + empty <= NODE_RESERVE {
                return Err(VfsError::NodeLimit);
            }
        }
        let index = if let Some(index) =
            (1..self.node_count).find(|index| self.nodes[*index].kind == NodeKind::Empty)
        {
            index
        } else {
            if self.node_count == MAX_NODES {
                return Err(VfsError::NodeLimit);
            }
            let index = self.node_count;
            self.node_count += 1;
            index
        };
        self.nodes[index] = Node::named(kind, parent, name, mode, data);
        self.nodes[index].modified = now_seconds();
        Ok(index as u16)
    }

    fn create_directory(&mut self, path: &str, mode: u16) -> Result<(), VfsError> {
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::Exists);
        }
        let (parent, name) = self.resolve_parent(&parsed)?;
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        Self::guard(self.protection_of(parent, name), true)?;
        if !self.mutable_subtree(parent) || self.nodes[parent as usize].mode & 0o222 == 0 {
            return Err(VfsError::PermissionDenied);
        }
        let persist = self.find_child(ROOT_NODE, "data") == Some(parent);
        if persist && listed(&RESERVED_DATA, name) {
            return Err(VfsError::PermissionDenied);
        }
        if persist {
            let short = vfs_dir_name_to_short(name).ok_or(VfsError::PersistNameUnsupported)?;
            if !fat::create_root_directory(&short) {
                return Err(VfsError::PermissionDenied);
            }
        }
        match self.add_node(NodeKind::Directory, parent, name, mode & 0o777, &[]) {
            Ok(_) => Ok(()),
            Err(failure) => {
                if persist && let Some(short) = vfs_dir_name_to_short(name) {
                    fat::delete_root_directory(&short);
                }
                Err(failure)
            }
        }
    }

    fn remove(&mut self, path: &str, directory: bool) -> Result<(), VfsError> {
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::Busy);
        }
        let node = self.resolve(path)?;
        let stored = self.nodes[node as usize];
        if !self.mutable_subtree(node) || is_mutable_mount(&stored) {
            return Err(VfsError::PermissionDenied);
        }
        Self::guard(self.node_protection(node), true)?;
        if directory && stored.kind != NodeKind::Directory {
            return Err(VfsError::NotDirectory);
        }
        if !directory && stored.kind != NodeKind::File && stored.kind != NodeKind::Symlink {
            return Err(VfsError::IsDirectory);
        }
        if stored.kind == NodeKind::Directory
            && self.nodes[..self.node_count]
                .iter()
                .any(|entry| entry.kind != NodeKind::Empty && entry.parent == node)
        {
            return Err(VfsError::NotEmpty);
        }
        // A hard link's own name just goes; the file's node keeps its name
        // by handing it to one of its links, so the file and any handles
        // open on it stay.
        if stored.link != NO_LINK {
            self.nodes[node as usize] = Node::EMPTY;
            return Ok(());
        }
        if let Some(heir) = (0..self.node_count).find(|&index| {
            self.nodes[index].kind != NodeKind::Empty && self.nodes[index].link == node
        }) {
            let name = self.nodes[heir];
            let file = &mut self.nodes[node as usize];
            file.parent = name.parent;
            file.name = name.name;
            file.name_len = name.name_len;
            self.nodes[heir] = Node::EMPTY;
            return Ok(());
        }
        let in_use = self
            .handles
            .iter()
            .any(|handle| handle.open && handle.node == node);
        if in_use && stored.kind == NodeKind::Directory {
            return Err(VfsError::Busy);
        }
        if stored.kind == NodeKind::Directory {
            if let Some(short) = self.persisted_dir_short_name(&stored) {
                fat::delete_root_directory(&short);
            }
        } else if let Some(short) = self.persisted_short_name(&stored) {
            fat::delete_root_file(&short);
        }
        if in_use {
            // The name is gone at once; the file stays for whoever has it open.
            self.nodes[node as usize].parent = ORPHAN;
            self.nodes[node as usize].name_len = 0;
        } else {
            self.release_node(node);
        }
        Ok(())
    }

    fn rename(&mut self, source: &str, destination: &str) -> Result<(), VfsError> {
        self.rename_with(source, destination, false)
    }

    fn rename_noreplace(&mut self, source: &str, destination: &str) -> Result<(), VfsError> {
        self.rename_with(source, destination, true)
    }

    fn rename_with(
        &mut self,
        source: &str,
        destination: &str,
        noreplace: bool,
    ) -> Result<(), VfsError> {
        let source_parsed = ParsedPath::parse(source)?;
        let destination_parsed = ParsedPath::parse(destination)?;
        if source_parsed.count == 0 || destination_parsed.count == 0 {
            return Err(VfsError::Busy);
        }
        let source_node = self.resolve(source)?;
        let source_stored = self.nodes[source_node as usize];
        if !self.mutable_subtree(source_node) || is_mutable_mount(&source_stored) {
            return Err(VfsError::PermissionDenied);
        }
        let source_parent = source_stored.parent;
        if self.nodes[source_parent as usize].mode & 0o222 == 0 {
            return Err(VfsError::PermissionDenied);
        }
        let (destination_parent, destination_name) = self.resolve_parent(&destination_parsed)?;
        Self::guard(self.node_protection(source_node), true)?;
        Self::guard(
            self.protection_of(destination_parent, destination_name),
            true,
        )?;
        if !self.mutable_subtree(destination_parent)
            || self.nodes[destination_parent as usize].mode & 0o222 == 0
        {
            return Err(VfsError::PermissionDenied);
        }
        // Renaming a disk-persisted file would need its own on-disk rename
        // (delete old short name, write new one) kept in lockstep with the
        // VFS node - not yet implemented, so /data is excluded from rename
        // for now rather than risk the two staying out of sync.
        if self
            .find_child(ROOT_NODE, "data")
            .is_some_and(|data_node| source_parent == data_node || destination_parent == data_node)
        {
            return Err(VfsError::PermissionDenied);
        }
        let destination_node = self.find_child(destination_parent, destination_name);
        if destination_node == Some(source_node) {
            return Ok(());
        }
        if destination_node.is_some() && noreplace {
            return Err(VfsError::Exists);
        }
        if let Some(destination_node) = destination_node {
            let destination_stored = self.nodes[destination_node as usize];
            if source_stored.kind == NodeKind::Directory
                && destination_stored.kind != NodeKind::Directory
            {
                return Err(VfsError::NotDirectory);
            }
            if source_stored.kind != NodeKind::Directory
                && destination_stored.kind == NodeKind::Directory
            {
                return Err(VfsError::IsDirectory);
            }
            if destination_stored.kind == NodeKind::Directory
                && self.nodes[..self.node_count]
                    .iter()
                    .any(|entry| entry.kind != NodeKind::Empty && entry.parent == destination_node)
            {
                return Err(VfsError::NotEmpty);
            }
            if destination_stored.kind == NodeKind::Directory
                && self
                    .handles
                    .iter()
                    .any(|handle| handle.open && handle.node == destination_node)
            {
                return Err(VfsError::Busy);
            }
        }
        if source_stored.kind == NodeKind::Directory {
            let mut cursor = destination_parent;
            loop {
                if cursor == source_node {
                    return Err(VfsError::Traversal);
                }
                if cursor == ROOT_NODE {
                    break;
                }
                cursor = self.nodes[cursor as usize].parent;
            }
        }
        if let Some(destination_node) = destination_node {
            if self
                .handles
                .iter()
                .any(|handle| handle.open && handle.node == destination_node)
            {
                self.nodes[destination_node as usize].parent = ORPHAN;
                self.nodes[destination_node as usize].name_len = 0;
            } else {
                self.release_node(destination_node);
            }
        }
        let mut name = [0; MAX_NAME];
        name[..destination_name.len()].copy_from_slice(destination_name.as_bytes());
        self.nodes[source_node as usize].parent = destination_parent;
        self.nodes[source_node as usize].name = name;
        self.nodes[source_node as usize].name_len = destination_name.len() as u8;
        Ok(())
    }

    fn release_node(&mut self, node: u16) {
        let stored = self.nodes[node as usize];
        if stored.storage != STATIC_STORAGE {
            MUTABLE_FILES.lock()[stored.storage as usize].clear();
        }
        self.nodes[node as usize] = Node::EMPTY;
    }

    fn chmod(&mut self, path: &str, mode: u16) -> Result<(), VfsError> {
        let node = self.content(self.resolve(path)?);
        if !self.mutable_subtree(node) || is_mutable_mount(&self.nodes[node as usize]) {
            return Err(VfsError::PermissionDenied);
        }
        Self::guard(self.node_protection(node), true)?;
        self.nodes[node as usize].mode = mode & 0o777;
        Ok(())
    }

    fn fchmod(&mut self, descriptor: u32, mode: u16) -> Result<(), VfsError> {
        let node = self.handle_mut(descriptor)?.node;
        if !self.mutable_subtree(node) {
            return Err(VfsError::PermissionDenied);
        }
        Self::guard(self.node_protection(node), true)?;
        self.nodes[node as usize].mode = mode & 0o777;
        Ok(())
    }

    fn truncate(&mut self, descriptor: u32, length: usize) -> Result<(), VfsError> {
        if length > TMP_FILE_BYTES {
            return Err(VfsError::FileTooLarge);
        }
        let node = self.handle_mut(descriptor)?.node;
        let stored = self.nodes[node as usize];
        if stored.kind != NodeKind::File {
            return Err(VfsError::IsDirectory);
        }
        if stored.storage == STATIC_STORAGE {
            return Err(VfsError::PermissionDenied);
        }
        self.nodes[node as usize].modified = now_seconds();

        Self::guard(self.node_protection(node), true)?;
        let persist_name = self.persisted_short_name(&stored);
        {
            let mut files = MUTABLE_FILES.lock();
            let file = &mut files[stored.storage as usize];
            if !file.used {
                return Err(VfsError::BadDescriptor);
            }
            let limit = if persist_name.is_some() {
                MUTABLE_FILE_BYTES
            } else {
                TMP_FILE_BYTES
            };
            file.reserve(length, limit)?;
            let old = file.length;
            let bytes = file.slice_mut();
            if length > old {
                bytes[old..length].fill(0);
            } else {
                bytes[length..old].fill(0);
            }
            file.length = length;
        }
        if let Some(short) = persist_name {
            let files = MUTABLE_FILES.lock();
            fat::write_root_file(&short, &files[stored.storage as usize].slice()[..length]);
        }
        Ok(())
    }

    fn resolve_parent<'a>(&self, parsed: &ParsedPath<'a>) -> Result<(u16, &'a str), VfsError> {
        let mut parent = ROOT_NODE;
        for component in &parsed.components[..parsed.count - 1] {
            parent = self
                .find_child(parent, component)
                .ok_or(VfsError::NotFound)?;
            if self.nodes[parent as usize].kind != NodeKind::Directory {
                return Err(VfsError::NotDirectory);
            }
        }
        Ok((parent, parsed.components[parsed.count - 1]))
    }

    fn mutable_subtree(&self, node: u16) -> bool {
        let mut cursor = node;
        loop {
            let stored = self.nodes[cursor as usize];
            // A file whose name was removed while it was open came from a
            // writable place (only those can be removed from).
            if stored.parent == ORPHAN {
                return true;
            }
            if stored.parent == ROOT_NODE {
                return stored.kind == NodeKind::Directory && is_mutable_mount(&stored);
            }
            if cursor == ROOT_NODE || stored.kind == NodeKind::Empty {
                return false;
            }
            cursor = stored.parent;
        }
    }

    /// How protected an entry `name` in directory `parent` is (see
    /// `data_protection`), whether it exists yet or not.
    fn protection_of(&self, parent: u16, name: &str) -> Protection {
        let Some(data) = self.find_child(ROOT_NODE, "data") else {
            return Protection::None;
        };
        let (mut cursor, mut entry) = (parent, name);
        for _ in 0..MAX_DEPTH + 1 {
            if cursor == data {
                return data_protection(entry);
            }
            let stored = &self.nodes[cursor as usize];
            if cursor == ROOT_NODE || stored.parent == ORPHAN || stored.kind == NodeKind::Empty {
                return Protection::None;
            }
            entry = stored.name_str();
            cursor = stored.parent;
        }
        Protection::None
    }

    fn node_protection(&self, node: u16) -> Protection {
        let stored = &self.nodes[node as usize];
        if node == ROOT_NODE || stored.parent == ORPHAN {
            return Protection::None;
        }
        self.protection_of(stored.parent, stored.name_str())
    }

    /// Refuses an unprivileged caller a protected file: any change to one, or
    /// reading a secret one.
    fn guard(protection: Protection, change: bool) -> Result<(), VfsError> {
        let blocked = match protection {
            Protection::None => false,
            Protection::Changes => change,
            Protection::Secret => true,
        };
        if blocked && caller_restricted() {
            return Err(VfsError::PermissionDenied);
        }
        Ok(())
    }

    fn find_child(&self, parent: u16, name: &str) -> Option<u16> {
        self.nodes[..self.node_count]
            .iter()
            .enumerate()
            .find(|(_, node)| {
                node.kind != NodeKind::Empty && node.parent == parent && node.name_matches(name)
            })
            .map(|(index, _)| index as u16)
    }

    fn resolve(&self, path: &str) -> Result<u16, VfsError> {
        let parsed = ParsedPath::parse(path)?;
        let mut current = ROOT_NODE;
        for component in &parsed.components[..parsed.count] {
            if self.nodes[current as usize].kind != NodeKind::Directory {
                return Err(VfsError::NotDirectory);
            }
            current = self
                .find_child(current, component)
                .ok_or(VfsError::NotFound)?;
        }
        Ok(current)
    }

    fn file(&self, path: &str) -> Result<FileView, VfsError> {
        let node = self.nodes[self.resolve_following(path)? as usize];
        if node.kind != NodeKind::File {
            return Err(VfsError::IsDirectory);
        }
        Ok(FileView {
            data: node.data,
            mode: node.mode,
        })
    }

    fn metadata(&self, path: &str) -> Result<Metadata, VfsError> {
        let node = self.resolve_following(path)?;
        Ok(self.node_metadata(node))
    }

    fn symlink_metadata(&self, path: &str) -> Result<Metadata, VfsError> {
        let node = self.resolve(path)?;
        Ok(self.node_metadata(node))
    }

    fn descriptor_metadata(&mut self, descriptor: u32) -> Result<Metadata, VfsError> {
        let node = self.handle_mut(descriptor)?.node;
        Ok(self.node_metadata(node))
    }

    /// The node holding the file a name refers to (itself unless it is a
    /// hard link).
    fn content(&self, index: u16) -> u16 {
        match self.nodes[index as usize].link {
            NO_LINK => index,
            target => target,
        }
    }

    /// How many names file `inode` has (1 for anything without hard links).
    /// `utimensat`: sets the modification time of the file `path` names (or
    /// the open file `descriptor`).
    fn set_modified(
        &mut self,
        target: Result<u16, VfsError>,
        seconds: u64,
    ) -> Result<(), VfsError> {
        let node = self.content(target?);
        if !self.mutable_subtree(node) {
            return Err(VfsError::PermissionDenied);
        }
        self.nodes[node as usize].modified = seconds.min(u64::from(u32::MAX)) as u32;
        Ok(())
    }

    fn link_count(&self, inode: u64) -> u32 {
        let Some(index) = inode
            .checked_sub(1)
            .filter(|&index| (index as usize) < self.node_count)
        else {
            return 1;
        };
        1 + self.nodes[..self.node_count]
            .iter()
            .filter(|node| node.kind != NodeKind::Empty && u64::from(node.link) == index)
            .count() as u32
    }

    /// `link(source, destination)`: another name for an in-memory file.
    fn link(&mut self, source: &str, destination: &str) -> Result<(), VfsError> {
        let target = self.content(self.resolve(source)?);
        let stored = self.nodes[target as usize];
        if stored.kind != NodeKind::File
            || !self.mutable_subtree(target)
            || stored.storage == STATIC_STORAGE
            || self.persisted_short_name(&stored).is_some()
        {
            return Err(VfsError::PermissionDenied);
        }
        let parsed = ParsedPath::parse(destination)?;
        if parsed.count == 0 {
            return Err(VfsError::Exists);
        }
        let (parent, name) = self.resolve_parent(&parsed)?;
        if !self.mutable_subtree(parent)
            || self.nodes[parent as usize].mode & 0o222 == 0
            || self.find_child(ROOT_NODE, "data") == Some(parent)
        {
            return Err(VfsError::PermissionDenied);
        }
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        Self::guard(self.protection_of(parent, name), true)?;
        let node = self.add_node(NodeKind::File, parent, name, stored.mode, &[])?;
        self.nodes[node as usize].link = target;
        Ok(())
    }

    fn node_metadata(&self, index: u16) -> Metadata {
        let index = self.content(index);
        let node = self.nodes[index as usize];
        let kind = match node.kind {
            NodeKind::Directory => 0o040000,
            NodeKind::File => 0o100000,
            NodeKind::Symlink => 0o120000,
            NodeKind::Empty => 0,
        };
        Metadata {
            inode: index as u64 + 1,
            modified: match node.modified {
                0 => boot_seconds(),
                seconds => u64::from(seconds),
            },
            mode: kind | node.mode as u32,
            size: if node.storage == STATIC_STORAGE {
                node.data.len() as u64
            } else {
                MUTABLE_FILES.lock()[node.storage as usize].length as u64
            },
        }
    }

    fn open(&mut self, path: &str) -> Result<u32, VfsError> {
        self.open_kind(path, false)
    }

    fn open_file(
        &mut self,
        path: &str,
        create: bool,
        exclusive: bool,
        truncate: bool,
        mode: u16,
        write: bool,
    ) -> Result<u32, VfsError> {
        let node = match self.resolve_following(path) {
            Ok(_) if create && exclusive => return Err(VfsError::Exists),
            Ok(node) => node,
            Err(VfsError::NotFound) if create => self.create_file(path, mode)?,
            Err(failure) => return Err(failure),
        };
        let stored = self.nodes[node as usize];
        if stored.kind != NodeKind::File {
            return Err(VfsError::IsDirectory);
        }
        Self::guard(self.node_protection(node), write || truncate)?;
        if write && stored.storage == STATIC_STORAGE {
            return Err(VfsError::PermissionDenied);
        }
        if !write && stored.mode & READ_BITS == 0 {
            return Err(VfsError::PermissionDenied);
        }
        if truncate {
            if stored.storage == STATIC_STORAGE {
                return Err(VfsError::PermissionDenied);
            }
            let persist_name = self.persisted_short_name(&stored);
            {
                let mut files = MUTABLE_FILES.lock();
                let file = &mut files[stored.storage as usize];
                file.release();
                file.data.fill(0);
                file.length = 0;
            }
            if let Some(short) = persist_name {
                fat::write_root_file(&short, &[]);
            }
        }
        self.open_node(node)
    }

    fn create_file(&mut self, path: &str, mode: u16) -> Result<u16, VfsError> {
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::IsDirectory);
        }
        let mut parent = ROOT_NODE;
        for component in &parsed.components[..parsed.count - 1] {
            parent = self
                .find_child(parent, component)
                .ok_or(VfsError::NotFound)?;
            if self.nodes[parent as usize].kind != NodeKind::Directory {
                return Err(VfsError::NotDirectory);
            }
        }
        if self.nodes[parent as usize].mode & 0o222 == 0 {
            return Err(VfsError::PermissionDenied);
        }
        let name = parsed.components[parsed.count - 1];
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        Self::guard(self.protection_of(parent, name), true)?;
        let persist = self.find_child(ROOT_NODE, "data") == Some(parent);
        if persist && listed(&RESERVED_DATA, name) {
            return Err(VfsError::PermissionDenied);
        }
        let short_name = if persist {
            Some(vfs_name_to_short(name).ok_or(VfsError::PersistNameUnsupported)?)
        } else {
            None
        };
        let slot = {
            let mut files = MUTABLE_FILES.lock();
            if storage_limited() && files.iter().filter(|file| !file.used).count() <= FILE_RESERVE {
                return Err(VfsError::NodeLimit);
            }
            let Some(slot) = files.iter().position(|file| !file.used) else {
                return Err(VfsError::NodeLimit);
            };
            files[slot] = MutableFile {
                used: true,
                ..MutableFile::EMPTY
            };
            slot
        };
        if let Some(short) = short_name
            && !fat::write_root_file(&short, &[])
        {
            MUTABLE_FILES.lock()[slot].clear();
            return Err(VfsError::PermissionDenied);
        }
        match self.add_node(NodeKind::File, parent, name, mode & 0o666, &[]) {
            Ok(node) => {
                self.nodes[node as usize].storage = slot as u8;
                Ok(node)
            }
            Err(failure) => {
                MUTABLE_FILES.lock()[slot].clear();
                if let Some(short) = short_name {
                    fat::delete_root_file(&short);
                }
                Err(failure)
            }
        }
    }

    /// Creates a symlink at `path` whose target is the literal string
    /// `target`, unresolved and unvalidated (matching real `symlink()`: the
    /// target need not exist, and can be relative or absolute). Refused
    /// under `/data` since a symlink has no FAT on-disk form to persist it
    /// as - unlike a mutable file, there is no degraded fallback here, only
    /// silently losing the link across the next remount, so it is rejected
    /// up front instead.
    fn create_symlink(&mut self, path: &str, target: &str) -> Result<u16, VfsError> {
        if target.is_empty() || target.len() > MAX_NAME {
            return Err(VfsError::NameTooLong);
        }
        let parsed = ParsedPath::parse(path)?;
        if parsed.count == 0 {
            return Err(VfsError::IsDirectory);
        }
        let (parent, name) = self.resolve_parent(&parsed)?;
        if !self.mutable_subtree(parent) || self.nodes[parent as usize].mode & 0o222 == 0 {
            return Err(VfsError::PermissionDenied);
        }
        if self.find_child(ROOT_NODE, "data") == Some(parent) {
            return Err(VfsError::PermissionDenied);
        }
        if self.find_child(parent, name).is_some() {
            return Err(VfsError::Exists);
        }
        Self::guard(self.protection_of(parent, name), true)?;
        let slot = {
            let mut files = MUTABLE_FILES.lock();
            if storage_limited() && files.iter().filter(|file| !file.used).count() <= FILE_RESERVE {
                return Err(VfsError::NodeLimit);
            }
            let Some(slot) = files.iter().position(|file| !file.used) else {
                return Err(VfsError::NodeLimit);
            };
            let mut file = MutableFile {
                used: true,
                ..MutableFile::EMPTY
            };
            file.data[..target.len()].copy_from_slice(target.as_bytes());
            file.length = target.len();
            files[slot] = file;
            slot
        };
        match self.add_node(NodeKind::Symlink, parent, name, 0o777, &[]) {
            Ok(node) => {
                self.nodes[node as usize].storage = slot as u8;
                // /proc's own links are drawn for the asking program but
                // are the kernel's.
                self.nodes[node as usize].program_link =
                    caller_restricted() && current_scope() & SCOPE_PROCFS == 0;
                Ok(node)
            }
            Err(failure) => {
                MUTABLE_FILES.lock()[slot].clear();
                Err(failure)
            }
        }
    }

    /// The raw target string a symlink was created with - `path` itself
    /// must be the symlink (unlike `open_file`/`metadata`, this never
    /// follows), matching real `readlink()`.
    fn readlink(&self, path: &str, buffer: &mut [u8]) -> Result<usize, VfsError> {
        let node = self.resolve(path)?;
        let stored = self.nodes[node as usize];
        if stored.kind != NodeKind::Symlink {
            return Err(VfsError::InvalidPath);
        }
        let files = MUTABLE_FILES.lock();
        let file = &files[stored.storage as usize];
        let length = file.length.min(buffer.len());
        buffer[..length].copy_from_slice(&file.data[..length]);
        Ok(length)
    }

    /// Like `resolve`, but if the final component is a symlink, follows it
    /// (relative targets are joined against the symlink's own parent
    /// directory via `node_path`) up to `MAX_SYMLINK_HOPS` times. Symlinks
    /// named by a non-final path component are deliberately not followed,
    /// since `resolve`'s per-component loop already requires every component
    /// but the last to be a real `Directory`, so a symlink there surfaces as
    /// the existing `NotDirectory` error rather than silently working
    /// sometimes.
    fn resolve_following(&self, path: &str) -> Result<u16, VfsError> {
        let mut current = self.resolve(path)?;
        for _ in 0..MAX_SYMLINK_HOPS {
            let stored = self.nodes[current as usize];
            if stored.kind != NodeKind::Symlink {
                return Ok(self.content(current));
            }
            if stored.program_link && !caller_restricted() {
                return Err(VfsError::PermissionDenied);
            }
            let (target_buf, target_len) = {
                let files = MUTABLE_FILES.lock();
                let file = &files[stored.storage as usize];
                let mut buf = [0u8; MAX_NAME];
                buf[..file.length].copy_from_slice(&file.data[..file.length]);
                (buf, file.length)
            };
            let target = core::str::from_utf8(&target_buf[..target_len])
                .map_err(|_| VfsError::InvalidPath)?;
            let mut joined = [0u8; PATH_BYTES];
            let resolved = if target.starts_with('/') {
                target
            } else {
                // A symlink only ever exists under a writable mount (never
                // at the root itself), so `parent_len` is always a real,
                // non-empty path like "/tmp" here, never the 0 `node_path`
                // uses to mean "root" or "didn't fit".
                let parent_len = self.node_path(stored.parent, &mut joined);
                if parent_len == 0 {
                    return Err(VfsError::NameTooLong);
                }
                let bytes = target.as_bytes();
                if parent_len + 1 + bytes.len() > joined.len() {
                    return Err(VfsError::NameTooLong);
                }
                joined[parent_len] = b'/';
                joined[parent_len + 1..parent_len + 1 + bytes.len()].copy_from_slice(bytes);
                let len = parent_len + 1 + bytes.len();
                core::str::from_utf8(&joined[..len]).map_err(|_| VfsError::InvalidPath)?
            };
            guard_backing(resolved)?;
            current = self.resolve(resolved)?;
        }
        Err(VfsError::TooManyLinks)
    }

    fn open_directory(&mut self, path: &str) -> Result<u32, VfsError> {
        self.open_kind(path, true)
    }

    fn open_kind(&mut self, path: &str, directory: bool) -> Result<u32, VfsError> {
        let node_index = self.resolve_following(path)?;
        let node = self.nodes[node_index as usize];
        if directory && node.kind != NodeKind::Directory {
            return Err(VfsError::NotDirectory);
        }
        if !directory && node.kind != NodeKind::File {
            return Err(VfsError::IsDirectory);
        }
        if node.mode & READ_BITS == 0 {
            return Err(VfsError::PermissionDenied);
        }
        Self::guard(self.node_protection(node_index), false)?;
        self.open_node(node_index)
    }

    fn open_node(&mut self, node: u16) -> Result<u32, VfsError> {
        self.open_node_for(node, handle_owner())
    }

    fn open_node_for(&mut self, node: u16, owner: Option<u64>) -> Result<u32, VfsError> {
        let free = self.handles.iter().filter(|handle| !handle.open).count();
        let held = self
            .handles
            .iter()
            .filter(|handle| handle.open && Some(handle.owner) == owner)
            .count();
        if !may_hold_handle(owner, free, held) {
            return Err(VfsError::HandleLimit);
        }
        let slot = self
            .handles
            .iter()
            .position(|handle| !handle.open)
            .ok_or(VfsError::HandleLimit)?;
        let generation = self.handles[slot].generation.max(1);
        self.handles[slot] = OpenHandle {
            node,
            generation,
            cursor: 0,
            open: true,
            dirty: false,
            owner: owner.unwrap_or(0),
        };
        Ok(((generation as u32) << 16) | slot as u32)
    }

    fn next_directory_entry(
        &mut self,
        descriptor: u32,
    ) -> Result<Option<DirectoryEntry>, VfsError> {
        let (directory, cursor) = {
            let handle = self.handle_mut(descriptor)?;
            (handle.node, handle.cursor)
        };
        if self.nodes[directory as usize].kind != NodeKind::Directory {
            return Err(VfsError::NotDirectory);
        }
        let Some(index) = (cursor.max(1)..self.node_count).find(|index| {
            self.nodes[*index].kind != NodeKind::Empty && self.nodes[*index].parent == directory
        }) else {
            self.handle_mut(descriptor)?.cursor = self.node_count;
            return Ok(None);
        };
        self.handle_mut(descriptor)?.cursor = index + 1;
        let node = self.nodes[index];
        let metadata = self.node_metadata(index as u16);
        Ok(Some(DirectoryEntry {
            inode: self.content(index as u16) as u64 + 1,
            kind: match node.kind {
                NodeKind::Directory => 4,
                NodeKind::File => 8,
                NodeKind::Symlink => 10,
                NodeKind::Empty => 0,
            },
            name: node.name,
            name_len: node.name_len,
            size: metadata.size,
            modified: metadata.modified,
        }))
    }

    fn handle_mut(&mut self, descriptor: u32) -> Result<&mut OpenHandle, VfsError> {
        let slot = descriptor as usize & 0xffff;
        let generation = (descriptor >> 16) as u16;
        let Some(handle) = self.handles.get_mut(slot) else {
            return Err(VfsError::BadDescriptor);
        };
        if !handle.open || handle.generation != generation {
            return Err(VfsError::BadDescriptor);
        }
        Ok(handle)
    }

    fn read(&mut self, descriptor: u32, destination: &mut [u8]) -> Result<usize, VfsError> {
        let (node_index, cursor) = {
            let handle = self.handle_mut(descriptor)?;
            (handle.node, handle.cursor)
        };
        let node = self.nodes[node_index as usize];
        let count = if node.storage == STATIC_STORAGE {
            if cursor >= node.data.len() {
                return Ok(0);
            }
            let count = node
                .data
                .len()
                .saturating_sub(cursor)
                .min(destination.len());
            destination[..count].copy_from_slice(&node.data[cursor..cursor + count]);
            count
        } else {
            let files = MUTABLE_FILES.lock();
            let file = &files[node.storage as usize];
            if cursor >= file.length {
                return Ok(0);
            }
            let count = file.length.saturating_sub(cursor).min(destination.len());
            destination[..count].copy_from_slice(&file.slice()[cursor..cursor + count]);
            count
        };
        self.handle_mut(descriptor)?.cursor =
            cursor.checked_add(count).ok_or(VfsError::OffsetOverflow)?;
        Ok(count)
    }

    fn read_at(
        &mut self,
        descriptor: u32,
        offset: usize,
        destination: &mut [u8],
    ) -> Result<usize, VfsError> {
        let node = self.handle_mut(descriptor)?.node;
        let node = self.nodes[node as usize];
        if node.storage == STATIC_STORAGE {
            if offset >= node.data.len() {
                return Ok(0);
            }
            let count = node
                .data
                .len()
                .saturating_sub(offset)
                .min(destination.len());
            destination[..count].copy_from_slice(&node.data[offset..offset + count]);
            Ok(count)
        } else {
            let files = MUTABLE_FILES.lock();
            let file = &files[node.storage as usize];
            if offset >= file.length {
                return Ok(0);
            }
            let count = file.length.saturating_sub(offset).min(destination.len());
            destination[..count].copy_from_slice(&file.slice()[offset..offset + count]);
            Ok(count)
        }
    }

    fn write(&mut self, descriptor: u32, source: &[u8], append: bool) -> Result<usize, VfsError> {
        let (node, cursor) = {
            let handle = self.handle_mut(descriptor)?;
            (handle.node, handle.cursor)
        };
        let stored = self.nodes[node as usize];
        if stored.storage == STATIC_STORAGE {
            return Err(VfsError::PermissionDenied);
        }
        self.nodes[node as usize].modified = now_seconds();
        let persist_name = self.persisted_short_name(&stored);
        let end;
        let persisted_length;
        {
            let mut files = MUTABLE_FILES.lock();
            let file = &mut files[stored.storage as usize];
            if !file.used {
                return Err(VfsError::BadDescriptor);
            }
            let start = if append { file.length } else { cursor };
            end = start
                .checked_add(source.len())
                .ok_or(VfsError::OffsetOverflow)?;
            let limit = if persist_name.is_some() {
                MUTABLE_FILE_BYTES
            } else {
                TMP_FILE_BYTES
            };
            file.reserve(end, limit)?;
            let old = file.length;
            let bytes = file.slice_mut();
            if start > old {
                bytes[old..start].fill(0);
            }
            bytes[start..end].copy_from_slice(source);
            file.length = file.length.max(end);
            persisted_length = file.length;
        }
        if let Some(short) = persist_name {
            let files = MUTABLE_FILES.lock();
            fat::write_root_file(
                &short,
                &files[stored.storage as usize].slice()[..persisted_length],
            );
        }
        self.handle_mut(descriptor)?.cursor = end;
        Ok(source.len())
    }

    /// `pwrite`-style write at an explicit offset that leaves the handle's
    /// own cursor untouched, unlike [`Vfs::write`].
    fn write_at(
        &mut self,
        descriptor: u32,
        offset: usize,
        source: &[u8],
    ) -> Result<usize, VfsError> {
        let node = self.handle_mut(descriptor)?.node;
        let stored = self.nodes[node as usize];
        if stored.storage == STATIC_STORAGE {
            return Err(VfsError::PermissionDenied);
        }
        let persist_name = self.persisted_short_name(&stored);
        let persisted_length;
        {
            let mut files = MUTABLE_FILES.lock();
            let file = &mut files[stored.storage as usize];
            if !file.used {
                return Err(VfsError::BadDescriptor);
            }
            let end = offset
                .checked_add(source.len())
                .ok_or(VfsError::OffsetOverflow)?;
            let limit = if persist_name.is_some() {
                MUTABLE_FILE_BYTES
            } else {
                TMP_FILE_BYTES
            };
            file.reserve(end, limit)?;
            let old = file.length;
            let bytes = file.slice_mut();
            if offset > old {
                bytes[old..offset].fill(0);
            }
            bytes[offset..end].copy_from_slice(source);
            file.length = file.length.max(end);
            persisted_length = file.length;
        }
        if let Some(short) = persist_name {
            let files = MUTABLE_FILES.lock();
            fat::write_root_file(
                &short,
                &files[stored.storage as usize].slice()[..persisted_length],
            );
        }
        Ok(source.len())
    }

    fn seek(&mut self, descriptor: u32, offset: i64, whence: u64) -> Result<usize, VfsError> {
        let (node, cursor) = {
            let handle = self.handle_mut(descriptor)?;
            (handle.node, handle.cursor)
        };
        let base = match whence {
            0 => 0i128,
            1 => cursor as i128,
            2 => self.node_metadata(node).size as i128,
            _ => return Err(VfsError::InvalidPath),
        };
        let target = base + offset as i128;
        if target < 0 || target > usize::MAX as i128 {
            return Err(VfsError::OffsetOverflow);
        }
        let target = target as usize;
        self.handle_mut(descriptor)?.cursor = target;
        Ok(target)
    }

    fn mark_dirty(&mut self, descriptor: u32) {
        if let Ok(handle) = self.handle_mut(descriptor) {
            handle.dirty = true;
        }
    }

    /// Whether the handle's file lives in the read-only boot image.
    fn handle_is_static(&mut self, descriptor: u32) -> bool {
        match self.handle_mut(descriptor) {
            Ok(handle) => {
                let node = handle.node;
                self.nodes[node as usize].storage == STATIC_STORAGE
            }
            Err(_) => true,
        }
    }

    /// The absolute path of a node, written into `out`; returns its length
    /// (0 when it does not fit).
    fn node_path(&self, node: u16, out: &mut [u8; PATH_BYTES]) -> usize {
        let mut position = out.len();
        let mut current = node;
        while current != ROOT_NODE {
            let entry = &self.nodes[current as usize];
            if entry.parent == ORPHAN {
                return 0;
            }
            let name = &entry.name[..entry.name_len as usize];
            if position < name.len() + 1 {
                return 0;
            }
            position -= name.len();
            out[position..position + name.len()].copy_from_slice(name);
            position -= 1;
            out[position] = b'/';
            current = entry.parent;
        }
        let length = out.len() - position;
        out.copy_within(position.., 0);
        length
    }

    fn handle_path(&mut self, descriptor: u32) -> Option<([u8; PATH_BYTES], usize)> {
        let node = self.handle_mut(descriptor).ok()?.node;
        let mut buffer = [0u8; PATH_BYTES];
        let length = self.node_path(node, &mut buffer);
        Some(if node == ROOT_NODE {
            buffer[0] = b'/';
            (buffer, 1)
        } else {
            (buffer, length)
        })
    }

    /// If the handle was written to, clears that and returns the file's path.
    fn take_dirty_path(&mut self, descriptor: u32) -> Option<([u8; PATH_BYTES], usize)> {
        let handle = self.handle_mut(descriptor).ok()?;
        if !handle.dirty {
            return None;
        }
        handle.dirty = false;
        let node = handle.node;
        let mut buffer = [0u8; PATH_BYTES];
        let length = self.node_path(node, &mut buffer);
        (length > 0).then_some((buffer, length))
    }

    fn close(&mut self, descriptor: u32) -> Result<(), VfsError> {
        let handle = self.handle_mut(descriptor)?;
        let node = handle.node;
        handle.open = false;
        handle.cursor = 0;
        // Bit 15 stays clear so a descriptor never has its top bit set (that
        // marks the persistent mount's descriptors).
        handle.generation = (handle.generation.wrapping_add(1) & 0x3fff).max(1);
        if self.nodes[node as usize].parent == ORPHAN
            && !self
                .handles
                .iter()
                .any(|handle| handle.open && handle.node == node)
        {
            self.release_node(node);
        }
        Ok(())
    }

    fn stats(&self, verified: bool) -> VfsStats {
        let mut directories = 0;
        let mut files = 0;
        let mut bytes = 0;
        for node in &self.nodes[..self.node_count] {
            match node.kind {
                NodeKind::Directory => directories += 1,
                NodeKind::File => {
                    files += 1;
                    bytes += if node.storage == STATIC_STORAGE {
                        node.data.len()
                    } else {
                        MUTABLE_FILES.lock()[node.storage as usize].length
                    };
                }
                NodeKind::Symlink | NodeKind::Empty => {}
            }
        }
        let mutable = MUTABLE_FILES.lock();
        VfsStats {
            nodes: self.nodes[..self.node_count]
                .iter()
                .filter(|node| node.kind != NodeKind::Empty)
                .count(),
            directories,
            files,
            bytes,
            open_handles: self.handles.iter().filter(|handle| handle.open).count(),
            mutable_files: mutable.iter().filter(|file| file.used).count(),
            mutable_bytes: mutable.iter().map(|file| file.length).sum(),
            verified,
        }
    }

    fn self_test(&mut self) -> bool {
        let Ok(file) = self.file("//bin/./init") else {
            return false;
        };
        if file.data.get(..4) != Some(b"\x7fELF") || file.mode & READ_BITS == 0 {
            return false;
        }
        if self.resolve("/../../bin/init") != Err(VfsError::Traversal) {
            return false;
        }
        let Ok(descriptor) = self.open("/bin/../bin/init") else {
            return false;
        };
        let mut header = [0; 16];
        let read_valid = self.read(descriptor, &mut header) == Ok(header.len())
            && header[..4] == *b"\x7fELF"
            && self.seek(descriptor, 0, 0) == Ok(0)
            && self.read(descriptor, &mut header[..4]) == Ok(4);
        let close_valid = self.close(descriptor).is_ok()
            && self.read(descriptor, &mut header) == Err(VfsError::BadDescriptor);
        let baseline = self.stats(true);
        let mutation_valid = self.create_directory("/tmp/rename-test", 0o755).is_ok()
            && self
                .open_file("/tmp/rename-test/source", true, true, false, 0o644, true)
                .and_then(|handle| {
                    let written = self.write(handle, b"replacement", false)?;
                    self.close(handle)?;
                    Ok(written)
                })
                == Ok(11)
            && self
                .open_file("/tmp/rename-test/target", true, true, false, 0o644, true)
                .and_then(|handle| {
                    let written = self.write(handle, b"old", false)?;
                    self.close(handle)?;
                    Ok(written)
                })
                == Ok(3)
            && self.rename_noreplace("/tmp/rename-test/source", "/tmp/rename-test/target")
                == Err(VfsError::Exists)
            && self
                .rename("/tmp/rename-test/source", "/tmp/rename-test/target")
                .is_ok()
            && self
                .rename("/tmp/rename-test/target", "/tmp/rename-test/target")
                .is_ok();
        let replacement_valid = self.open("/tmp/rename-test/target").and_then(|handle| {
            let mut contents = [0u8; 11];
            let read = self.read(handle, &mut contents)?;
            self.close(handle)?;
            Ok(read == contents.len() && contents == *b"replacement")
        }) == Ok(true);
        let cleanup_valid = self.remove("/tmp/rename-test/target", false).is_ok()
            && self.remove("/tmp/rename-test", true).is_ok();
        let after = self.stats(true);
        read_valid
            && close_valid
            && mutation_valid
            && replacement_valid
            && cleanup_valid
            && after.nodes == baseline.nodes
            && after.directories == baseline.directories
            && after.files == baseline.files
            && after.bytes == baseline.bytes
            && after.open_handles == baseline.open_handles
            && after.mutable_files == baseline.mutable_files
            && after.mutable_bytes == baseline.mutable_bytes
    }
}

static FILESYSTEM: TicketLock<Vfs> = TicketLock::new(Vfs::new());
static MUTABLE_FILES: TicketLock<[MutableFile; MAX_MUTABLE_FILES]> =
    TicketLock::new([MutableFile::EMPTY; MAX_MUTABLE_FILES]);

pub fn initialize(entries: &[InitramfsEntry], more: &[&[InitramfsEntry]]) -> VfsStats {
    *MUTABLE_FILES.lock() = [MutableFile::EMPTY; MAX_MUTABLE_FILES];
    let mut filesystem = FILESYSTEM.lock();
    filesystem.reset();
    let mounted = filesystem.mount(entries, more).is_ok();
    let verified = mounted && filesystem.self_test();
    filesystem.stats(verified)
}

/// The mount (and the path inside it) a path lives on, when it is under a
/// live persistent mount (`/home`, `/media/<label>`).
fn home(path: &str) -> Option<(usize, &str)> {
    datafs::route(path)
}

fn is_mounted_descriptor(descriptor: u32) -> bool {
    descriptor & datafs::HANDLE_FLAG != 0
}

pub fn file(path: &str) -> Result<FileView, VfsError> {
    guard_backing(path)?;
    if home(path).is_some() || crate::overlay::replaced(path) {
        // Views of persistent files would have to be 'static; use open+read.
        return Err(VfsError::NotFound);
    }
    FILESYSTEM.lock().file(path)
}

/// True when a program at `path` has to be read through `with_home_file`
/// rather than viewed in place: it lives on a volume or in the upper layer.
/// Whether `path` is a regular file that may be run: it needs an execute bit,
/// except on a FAT volume, which has no modes (everything there is plain
/// 0644) and is scanned when it is run instead.
pub fn may_execute(path: &str) -> bool {
    let Ok(metadata) = metadata(path) else {
        return false;
    };
    if metadata.mode & 0o170000 != 0o100000 {
        return false;
    }
    metadata.mode & 0o111 != 0 || datafs::route(path).is_some()
}

pub fn needs_buffer(path: &str) -> bool {
    crate::datafs::route(path).is_some() || crate::overlay::replaced(path)
}

pub fn metadata(path: &str) -> Result<Metadata, VfsError> {
    if let Some(view) = self_view(path) {
        return metadata(view.as_str());
    }
    guard_backing(path)?;
    if let Some(mapped) = as_procfs(|| crate::procfs::resolve(path)) {
        return as_procfs(|| metadata(mapped.as_str()));
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return metadata(mapped.as_str());
    }
    guard_locked(path, Reach::Look)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::metadata(mount, rest);
    }
    if let Some(result) = crate::overlay::metadata(path) {
        return result;
    }
    FILESYSTEM.lock().metadata(path)
}

pub(crate) fn lower_metadata(path: &str) -> Result<Metadata, VfsError> {
    FILESYSTEM.lock().metadata(path)
}

/// Like `metadata`, but a final-component symlink is described, not followed.
pub fn symlink_metadata(path: &str) -> Result<Metadata, VfsError> {
    if let Some(view) = self_view(path) {
        return symlink_metadata(view.as_str());
    }
    guard_backing(path)?;
    if let Some(mapped) = as_procfs(|| crate::procfs::resolve(path)) {
        return as_procfs(|| symlink_metadata(mapped.as_str()));
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return symlink_metadata(mapped.as_str());
    }
    guard_locked(path, Reach::Look)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::metadata(mount, rest);
    }
    if let Some(result) = crate::overlay::metadata(path) {
        return result;
    }
    FILESYSTEM.lock().symlink_metadata(path)
}

pub fn descriptor_metadata(descriptor: u32) -> Result<Metadata, VfsError> {
    if crate::overlay::owns(descriptor) {
        return crate::overlay::descriptor_metadata(descriptor);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::descriptor_metadata(descriptor);
    }
    FILESYSTEM.lock().descriptor_metadata(descriptor)
}

/// The path an open descriptor was opened with, for `fstatfs`.
pub fn descriptor_path(descriptor: u32) -> Option<([u8; PATH_BYTES], usize)> {
    if crate::overlay::owns(descriptor) {
        return crate::overlay::descriptor_path(descriptor);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::descriptor_path(descriptor);
    }
    FILESYSTEM.lock().handle_path(descriptor)
}

pub fn open_file(
    path: &str,
    create: bool,
    exclusive: bool,
    truncate: bool,
    mode: u16,
    write: bool,
) -> Result<u32, VfsError> {
    if let Some(view) = self_view(path) {
        return open_file(view.as_str(), create, exclusive, truncate, mode, write);
    }
    guard_backing(path)?;
    if crate::procfs::is_virtual_path(path) {
        if create || truncate || write {
            return Err(VfsError::PermissionDenied);
        }
        let mapped = as_procfs(|| crate::procfs::resolve(path)).ok_or(VfsError::NotFound)?;
        return as_procfs(|| open_file(mapped.as_str(), false, false, false, 0, false));
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return open_file(mapped.as_str(), create, exclusive, truncate, mode, write);
    }
    if create || truncate || write {
        guard_path(path)?;
    }
    guard_locked(path, Reach::Enter)?;
    if let Some((mount, rest)) = home(path) {
        let descriptor = datafs::open_file(mount, rest, create, exclusive, truncate, write, path)?;
        if write || truncate {
            datafs::mark_dirty(descriptor);
        }
        // Realtime protection: a file is scanned before anyone reads it.
        if !create
            && !write
            && !truncate
            && !crate::antivirus::on_open(path, datafs::content_stamp(descriptor))
        {
            let _ = datafs::close(descriptor);
            return Err(VfsError::PermissionDenied);
        }
        return Ok(descriptor);
    }
    if let Some(result) = crate::overlay::open_file(path, create, exclusive, truncate, mode, write)
    {
        return result;
    }
    lower_open_file(path, create, exclusive, truncate, mode, write)
}

pub(crate) fn lower_open_file(
    path: &str,
    create: bool,
    exclusive: bool,
    truncate: bool,
    mode: u16,
    write: bool,
) -> Result<u32, VfsError> {
    let descriptor = FILESYSTEM
        .lock()
        .open_file(path, create, exclusive, truncate, mode, write)?;
    if truncate || write {
        FILESYSTEM.lock().mark_dirty(descriptor);
    }
    // Realtime protection: a writable file is scanned before anyone reads
    // it. (The read-only boot image is trusted and scanned at boot.)
    if !create && !write && !truncate && !FILESYSTEM.lock().handle_is_static(descriptor) {
        let readable = crate::antivirus::on_open(path, None);
        if !readable {
            let _ = FILESYSTEM.lock().close(descriptor);
            return Err(VfsError::PermissionDenied);
        }
    }
    Ok(descriptor)
}

/// Bounded scratch space for reading a whole persistent-volume file into
/// memory at once - used by `with_home_file` below. `/home`/`/media` have no
/// `'static` in-memory copy the way the initramfs and tmpfs do (their bytes
/// live in this process's own storage arrays already), so there is nothing
/// for `file()` to hand out a zero-copy view into; the bytes have to be read
/// off the FAT volume into *something* first.
const HOME_FILE_MAX: usize = 4 * 1024 * 1024;

struct HomeFileBuffer(core::cell::UnsafeCell<[u8; HOME_FILE_MAX]>);
// SAFETY: only touched while holding `HOME_FILE_LOCK`.
unsafe impl Sync for HomeFileBuffer {}

static HOME_FILE_BUFFER: HomeFileBuffer =
    HomeFileBuffer(core::cell::UnsafeCell::new([0; HOME_FILE_MAX]));
/// Serializes every use of `HOME_FILE_BUFFER`: held for the whole call below,
/// not just the read, so two callers (e.g. two CPUs both running programs
/// out of `/home`) can never see or overwrite each other's bytes.
static HOME_FILE_LOCK: TicketLock<()> = TicketLock::new(());

/// Reads the whole contents of a `/home` or `/media` file into a shared
/// scratch buffer and calls `action` with them plus the file's mode -
/// the persistent-volume equivalent of `file()`, for callers (running a
/// program, `execve`) that just need to look at the bytes once and are
/// happy with an ordinary borrowed lifetime rather than `file()`'s `'static`
/// one. Goes through the same realtime-protection open-time scan as any
/// other read of a `/home` path. `action` must not itself open another
/// `/home`/`/media` file (that would deadlock on `HOME_FILE_LOCK`).
pub fn with_home_file<R>(path: &str, action: impl FnOnce(&[u8], u16) -> R) -> Result<R, VfsError> {
    guard_backing(path)?;
    if let Some(mapped) = crate::mounts::resolve(path) {
        return with_home_file(mapped.as_str(), action);
    }
    if home(path).is_none() {
        return match crate::overlay::upper_file(path) {
            Some(upper) => with_home_file(upper.as_str(), action),
            None => Err(VfsError::NotFound),
        };
    }
    let _guard = HOME_FILE_LOCK.lock();
    let descriptor = open_file(path, false, false, false, 0, false)?;
    let mode = descriptor_metadata(descriptor)
        .map(|metadata| metadata.mode as u16)
        .unwrap_or(0o755);
    // SAFETY: `_guard` gives this call exclusive use of the buffer for as
    // long as it is held (through the end of `action`), and every other
    // accessor holds the same lock for as long as it touches the buffer.
    let buffer = unsafe { &mut *HOME_FILE_BUFFER.0.get() };
    let mut total = 0usize;
    let outcome = loop {
        match read(descriptor, &mut buffer[total..]) {
            Ok(0) => break Ok(()),
            Ok(count) => {
                total += count;
                if total >= buffer.len() {
                    break Err(VfsError::FileTooLarge);
                }
            }
            Err(failure) => break Err(failure),
        }
    };
    let _ = close(descriptor);
    outcome?;
    Ok(action(&buffer[..total], mode))
}

/// Opens a file for reading without realtime scanning: for the scanner's own
/// use, which must not recurse into itself.
pub fn open_file_raw(path: &str) -> Result<u32, VfsError> {
    if let Some(view) = self_view(path) {
        return open_file_raw(view.as_str());
    }
    guard_backing(path)?;
    if let Some(mapped) = crate::mounts::resolve(path) {
        return open_file_raw(mapped.as_str());
    }
    if let Some((mount, rest)) = home(path) {
        return datafs::open_file(mount, rest, false, false, false, false, path);
    }
    if let Some(result) = crate::overlay::open_raw(path) {
        return result;
    }
    lower_open_raw(path)
}

pub(crate) fn lower_open_raw(path: &str) -> Result<u32, VfsError> {
    FILESYSTEM
        .lock()
        .open_file(path, false, false, false, 0, false)
}

pub fn open_directory(path: &str) -> Result<u32, VfsError> {
    if let Some(view) = self_view(path) {
        return open_directory(view.as_str());
    }
    guard_backing(path)?;
    if let Some(mapped) = as_procfs(|| crate::procfs::resolve(path)) {
        return as_procfs(|| open_directory(mapped.as_str()));
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return open_directory(mapped.as_str());
    }
    guard_locked(path, Reach::Enter)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::open_directory(mount, rest);
    }
    if let Some(result) = crate::overlay::open_directory(path) {
        return result;
    }
    lower_open_directory(path)
}

pub(crate) fn lower_open_directory(path: &str) -> Result<u32, VfsError> {
    FILESYSTEM.lock().open_directory(path)
}

pub fn next_directory_entry(descriptor: u32) -> Result<Option<DirectoryEntry>, VfsError> {
    if crate::overlay::owns(descriptor) {
        return crate::overlay::next_entry(descriptor);
    }
    if is_mounted_descriptor(descriptor) {
        loop {
            let entry = datafs::next_directory_entry(descriptor)?;
            if !entry.is_some_and(|entry| hidden_in_decoy(descriptor, &entry)) {
                return Ok(entry);
            }
        }
    }
    let listing_proc = FILESYSTEM
        .lock()
        .handle_path(descriptor)
        .is_some_and(|(bytes, length)| &bytes[..length] == b"/tmp/.proc");
    loop {
        let entry = FILESYSTEM.lock().next_directory_entry(descriptor)?;
        match entry {
            Some(mut entry) if listing_proc => {
                // Each process's `/proc/self` is `.self<pid>` (`self_view`):
                // the caller's own shows as `self`, the others not at all.
                let name = &entry.name[..entry.name_len as usize];
                let Some(owner) = name.strip_prefix(b".self") else {
                    return Ok(Some(entry));
                };
                let mut own = crate::shell::Text::<24>::new();
                let _ = write!(own, "{}", crate::procfs::current_pid());
                if owner == own.as_str().as_bytes() {
                    entry.name[..4].copy_from_slice(b"self");
                    entry.name_len = 4;
                    return Ok(Some(entry));
                }
            }
            other => return Ok(other),
        }
    }
}

pub fn read(descriptor: u32, destination: &mut [u8]) -> Result<usize, VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::read(descriptor, destination);
    }
    FILESYSTEM.lock().read(descriptor, destination)
}

pub fn read_at(descriptor: u32, offset: usize, destination: &mut [u8]) -> Result<usize, VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::read_at(descriptor, offset, destination);
    }
    FILESYSTEM.lock().read_at(descriptor, offset, destination)
}

pub fn write_at(descriptor: u32, offset: usize, source: &[u8]) -> Result<usize, VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::write_at(descriptor, offset, source);
    }
    let result = FILESYSTEM.lock().write_at(descriptor, offset, source);
    if result.is_ok() {
        FILESYSTEM.lock().mark_dirty(descriptor);
    }
    result
}

pub fn write(descriptor: u32, source: &[u8], append: bool) -> Result<usize, VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::write(descriptor, source, append);
    }
    let result = FILESYSTEM.lock().write(descriptor, source, append);
    if result.is_ok() {
        FILESYSTEM.lock().mark_dirty(descriptor);
    }
    result
}

pub fn seek(descriptor: u32, offset: i64, whence: u64) -> Result<usize, VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::seek(descriptor, offset, whence);
    }
    FILESYSTEM.lock().seek(descriptor, offset, whence)
}

pub fn close(descriptor: u32) -> Result<(), VfsError> {
    if crate::overlay::owns(descriptor) {
        return crate::overlay::close(descriptor);
    }
    if is_mounted_descriptor(descriptor) {
        return datafs::close(descriptor);
    }
    let written = FILESYSTEM.lock().take_dirty_path(descriptor);
    let result = FILESYSTEM.lock().close(descriptor);
    // Realtime protection: scan a file when its writer is done with it.
    if let Some((buffer, length)) = written
        && let Ok(path) = core::str::from_utf8(&buffer[..length])
    {
        crate::antivirus::on_modified(path);
    }
    result
}

pub fn create_directory(path: &str, mode: u16) -> Result<(), VfsError> {
    if let Some(view) = self_view(path) {
        return create_directory(view.as_str(), mode);
    }
    guard_backing(path)?;
    if crate::mounts::is_mount_point(path) {
        return Err(VfsError::Exists);
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return create_directory(mapped.as_str(), mode);
    }
    guard_path(path)?;
    guard_locked(path, Reach::Enter)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::create_directory(mount, rest);
    }
    if let Some(result) = crate::overlay::create_directory(path) {
        return result;
    }
    FILESYSTEM.lock().create_directory(path, mode)
}

/// Creates a symlink at `path` pointing at `target`. `/home` and `/media`
/// are FAT-backed exactly like `/data` and refused for the same reason (see
/// `Filesystem::create_symlink`): only the in-memory tmpfs subtree (`/tmp`)
/// can hold one.
pub fn symlink(path: &str, target: &str) -> Result<(), VfsError> {
    if let Some(view) = self_view(path) {
        return symlink(view.as_str(), target);
    }
    guard_backing(path)?;
    if home(path).is_some() || crate::mounts::resolve(path).is_some() {
        return Err(VfsError::PermissionDenied);
    }
    FILESYSTEM.lock().create_symlink(path, target).map(|_| ())
}

/// The literal target string a symlink at `path` was created with - `path`
/// itself must name the symlink, since this never follows it.
pub fn readlink(path: &str, buffer: &mut [u8]) -> Result<usize, VfsError> {
    if let Some(view) = self_view(path) {
        return readlink(view.as_str(), buffer);
    }
    guard_backing(path)?;
    if let Some(mapped) = as_procfs(|| crate::procfs::resolve(path)) {
        return as_procfs(|| readlink(mapped.as_str(), buffer));
    }
    if home(path).is_some() || crate::mounts::resolve(path).is_some() {
        return Err(VfsError::NotFound);
    }
    FILESYSTEM.lock().readlink(path, buffer)
}

pub fn remove(path: &str, directory: bool) -> Result<(), VfsError> {
    if let Some(view) = self_view(path) {
        return remove(view.as_str(), directory);
    }
    guard_backing(path)?;
    if crate::mounts::is_mount_point(path) {
        return Err(VfsError::Busy);
    }
    if let Some(mapped) = crate::mounts::resolve(path) {
        return remove(mapped.as_str(), directory);
    }
    guard_path(path)?;
    guard_locked(path, Reach::Move)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::remove(mount, rest, directory);
    }
    if let Some(result) = crate::overlay::remove(path, directory) {
        return result;
    }
    FILESYSTEM.lock().remove(path, directory)
}

/// Whether both paths lie on the same drive, so moving between them is only
/// a new name.
pub fn same_volume(first: &str, second: &str) -> bool {
    let volume = |path: &str| match crate::mounts::resolve(path) {
        Some(mapped) => home(mapped.as_str()).map(|(mount, _)| mount),
        None => home(path).map(|(mount, _)| mount),
    };
    volume(first) == volume(second)
}

/// Copies a file between the in-memory tree and a mount, then deletes the
/// source (a rename that crosses mounts).
pub(crate) fn move_across(source: &str, destination: &str, replace: bool) -> Result<(), VfsError> {
    let metadata = metadata(source)?;
    if metadata.mode & 0o170000 == 0o040000 {
        return Err(VfsError::Busy);
    }
    if !replace && self::metadata(destination).is_ok() {
        return Err(VfsError::Exists);
    }
    let input = open_file_raw(source)?;
    let output = match open_file(destination, true, false, true, 0o644, true) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            let _ = close(input);
            return Err(error);
        }
    };
    let mut buffer = [0u8; 4096];
    let mut copied = crate::auth::Sha256::new();
    let mut failure = None;
    'copy: loop {
        match read(input, &mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                copied.update(&buffer[..count]);
                // A short write (a nearly full stick) is finished, not dropped.
                let mut done = 0;
                while done < count {
                    match write(output, &buffer[done..count], false) {
                        Ok(0) => {
                            failure = Some(VfsError::NoSpace);
                            break 'copy;
                        }
                        Ok(written) => done += written,
                        Err(error) => {
                            failure = Some(error);
                            break 'copy;
                        }
                    }
                }
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let _ = close(input);
    let _ = close(output);
    // The original goes only once the copy, written out (closed) and read
    // back, has the same bytes (rule 14).
    if failure.is_none() && file_digest(destination) != Some(copied.finish()) {
        failure = Some(VfsError::NoSpace);
    }
    if let Some(error) = failure {
        let _ = remove(destination, false);
        return Err(error);
    }
    remove(source, false)
}

/// SHA-256 of the file at `path` as read back now.
fn file_digest(path: &str) -> Option<[u8; 32]> {
    let handle = open_file_raw(path).ok()?;
    let mut hash = crate::auth::Sha256::new();
    let mut chunk = [0u8; 4096];
    let ok = loop {
        match read(handle, &mut chunk) {
            Ok(0) => break true,
            Ok(count) => hash.update(&chunk[..count]),
            Err(_) => break false,
        }
    };
    let _ = close(handle);
    ok.then(|| hash.finish())
}

/// A move between volumes gives the destination the source's exact bytes
/// and only then removes the source; one that can't finish leaves the
/// source alone.
#[cfg(feature = "boot-test")]
pub fn move_across_self_test() -> bool {
    const SOURCE: &str = "/tmp/move-test.bin";
    const TARGET: &str = "/home/move-test.bin";
    if crate::datafs::route(TARGET).is_none() {
        return true;
    }
    let mut pattern = [0u8; 10_000];
    for (index, byte) in pattern.iter_mut().enumerate() {
        *byte = (index * 31 % 251) as u8;
    }
    let _ = remove(TARGET, false);
    let written = open_file(SOURCE, true, true, true, 0o644, true).is_ok_and(|handle| {
        let ok = write(handle, &pattern, false) == Ok(pattern.len());
        let _ = close(handle);
        ok
    });
    let moved = written && rename(SOURCE, TARGET).is_ok();
    let mut back = [0u8; 10_001];
    let mut length = 0;
    if let Ok(handle) = open_file_raw(TARGET) {
        while let Ok(count) = read(handle, &mut back[length..]) {
            if count == 0 {
                break;
            }
            length += count;
        }
        let _ = close(handle);
    }
    let same = length == pattern.len() && back[..length] == pattern[..];
    let source_gone = metadata(SOURCE).is_err();
    let _ = remove(TARGET, false);
    let _ = remove(SOURCE, false);
    moved && same && source_gone
}

/// Rewrites a rename's paths through the bind table; `None` when neither is
/// under a bind. Errors when either is itself a mount point.
fn bound_rename_paths(
    source: &str,
    destination: &str,
) -> Result<Option<(crate::mounts::Mapped, crate::mounts::Mapped)>, VfsError> {
    if crate::mounts::is_mount_point(source) || crate::mounts::is_mount_point(destination) {
        return Err(VfsError::Busy);
    }
    let from = crate::mounts::resolve(source);
    let to = crate::mounts::resolve(destination);
    if from.is_none() && to.is_none() {
        return Ok(None);
    }
    let copy = |mapped: Option<crate::mounts::Mapped>, original: &str| {
        mapped.unwrap_or_else(|| crate::mounts::Mapped::of(original))
    };
    Ok(Some((copy(from, source), copy(to, destination))))
}

pub fn rename(source: &str, destination: &str) -> Result<(), VfsError> {
    guard_backing(source)?;
    guard_backing(destination)?;
    if let Some((from, to)) = bound_rename_paths(source, destination)? {
        return rename(from.as_str(), to.as_str());
    }
    guard_path(source)?;
    guard_path(destination)?;
    guard_locked(source, Reach::Move)?;
    guard_locked(destination, Reach::Move)?;
    if let Some(result) = crate::overlay::rename(source, destination, false) {
        return result;
    }
    let result = match (home(source), home(destination)) {
        (Some((from_mount, from)), Some((to_mount, to))) if from_mount == to_mount => {
            datafs::rename(from_mount, from, to, true)
        }
        (None, None) => FILESYSTEM.lock().rename(source, destination),
        _ => move_across(source, destination, true),
    };
    if result.is_ok() {
        locks_follow(source, destination);
    }
    result
}

pub fn rename_noreplace(source: &str, destination: &str) -> Result<(), VfsError> {
    guard_backing(source)?;
    guard_backing(destination)?;
    if let Some((from, to)) = bound_rename_paths(source, destination)? {
        return rename_noreplace(from.as_str(), to.as_str());
    }
    guard_path(source)?;
    guard_path(destination)?;
    guard_locked(source, Reach::Move)?;
    guard_locked(destination, Reach::Move)?;
    if let Some(result) = crate::overlay::rename(source, destination, true) {
        return result;
    }
    let result = match (home(source), home(destination)) {
        (Some((from_mount, from)), Some((to_mount, to))) if from_mount == to_mount => {
            datafs::rename(from_mount, from, to, false)
        }
        (None, None) => FILESYSTEM.lock().rename_noreplace(source, destination),
        _ => move_across(source, destination, false),
    };
    if result.is_ok() {
        locks_follow(source, destination);
    }
    result
}

/// Another name for a file (`link`); only in-memory files can have one.
pub fn link(source: &str, destination: &str) -> Result<(), VfsError> {
    guard_backing(source)?;
    guard_backing(destination)?;
    if let Some(mapped) = crate::mounts::resolve(source) {
        return link(mapped.as_str(), destination);
    }
    if let Some(mapped) = crate::mounts::resolve(destination) {
        return link(source, mapped.as_str());
    }
    guard_path(source)?;
    guard_path(destination)?;
    if home(source).is_some() || home(destination).is_some() {
        return Err(VfsError::PermissionDenied);
    }
    FILESYSTEM.lock().link(source, destination)
}

/// Sets the modification time of in-memory file `path`; other filesystems
/// keep theirs.
pub fn set_modified(path: &str, seconds: u64) -> Result<(), VfsError> {
    guard_backing(path)?;
    if let Some(mapped) = crate::mounts::resolve(path) {
        return set_modified(mapped.as_str(), seconds);
    }
    guard_path(path)?;
    if home(path).is_some() {
        return Ok(());
    }
    let mut filesystem = FILESYSTEM.lock();
    let target = filesystem.resolve_following(path);
    filesystem.set_modified(target, seconds)
}

/// `set_modified` for an open file.
pub fn set_modified_handle(descriptor: u32, seconds: u64) -> Result<(), VfsError> {
    let mut filesystem = FILESYSTEM.lock();
    let target = filesystem.handle_mut(descriptor).map(|handle| handle.node);
    filesystem.set_modified(target, seconds)
}

/// How many names in-memory file `inode` has.
pub fn link_count(inode: u64) -> u32 {
    FILESYSTEM.lock().link_count(inode)
}

pub fn chmod(path: &str, mode: u16) -> Result<(), VfsError> {
    guard_backing(path)?;
    if let Some(mapped) = crate::mounts::resolve(path) {
        return chmod(mapped.as_str(), mode);
    }
    guard_path(path)?;
    guard_locked(path, Reach::Enter)?;
    if let Some((mount, rest)) = home(path) {
        return datafs::chmod(mount, rest, mode);
    }
    if let Some(result) = crate::overlay::chmod(path, mode) {
        return result;
    }
    FILESYSTEM.lock().chmod(path, mode)
}

pub fn fchmod(descriptor: u32, mode: u16) -> Result<(), VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        guard_descriptor(descriptor)?;
        return datafs::fchmod(descriptor, mode);
    }
    FILESYSTEM.lock().fchmod(descriptor, mode)
}

/// `datafs::on_fast_disk`; false for a file that is not on a disk.
pub fn on_fast_disk(descriptor: u32) -> bool {
    is_mounted_descriptor(descriptor) && datafs::on_fast_disk(descriptor)
}

pub fn truncate(descriptor: u32, length: usize) -> Result<(), VfsError> {
    if crate::overlay::owns(descriptor) {
        return Err(VfsError::IsDirectory);
    }
    if is_mounted_descriptor(descriptor) {
        guard_descriptor(descriptor)?;
        let result = datafs::truncate(descriptor, length);
        if result.is_ok() {
            datafs::mark_dirty(descriptor);
        }
        return result;
    }
    let result = FILESYSTEM.lock().truncate(descriptor, length);
    if result.is_ok() {
        FILESYSTEM.lock().mark_dirty(descriptor);
    }
    result
}

/// `guard_path` for a file already open on a volume.
fn guard_descriptor(descriptor: u32) -> Result<(), VfsError> {
    match datafs::descriptor_path(descriptor) {
        Some((bytes, length)) => guard_path(core::str::from_utf8(&bytes[..length]).unwrap_or("/x")),
        None => Ok(()),
    }
}

/// The 2026-12-05 audit's file-protection fixes, checked at boot.
#[cfg(feature = "boot-test")]
pub struct HardeningTest {
    /// S35: the boot partition's own big files can't be made or seen in /data.
    pub reserved: bool,
    /// S2: /data is the system's unless listed; secrets stay unreadable.
    pub data_default: bool,
    /// S4: the restricted scope belongs to the task and is restored.
    pub scope: bool,
    /// S3: a locked folder is closed to programs, `..` included.
    pub locks: bool,
    /// S3: a locked folder's parent can't be moved by a program, and a
    /// move by the desktop takes the lock along.
    pub lock_moves: bool,
    /// S21: `/proc`'s backing files are out of reach, links and `..` included.
    pub proc_backing: bool,
    /// Rule 15: a link a program planted is not followed by the kernel.
    pub program_links: bool,
    pub verified: bool,
}

/// File contents may not take the kernel heap below a quarter of its size
/// (at least 4 MiB): a program filling `/tmp` would otherwise leave the
/// kernel's own allocations failing, which stops the system.
fn heap_room_for(size: usize) -> bool {
    let (most, free) = crate::heap::HEAP.reach();
    free.checked_sub(size)
        .is_some_and(|left| left >= (most / 4).max(4 << 20))
}

/// A `/tmp` file grown until refused leaves the heap floor free, and the
/// kernel can still allocate. Returns (MiB the file reached, verified).
#[cfg(feature = "boot-test")]
pub fn heap_floor_self_test() -> (usize, bool) {
    const PATH: &str = "/tmp/heap-floor-test";
    static ZERO: [u8; 64 * 1024] = [0; 64 * 1024];
    let _ = remove(PATH, false);
    let Ok(descriptor) = open_file(PATH, true, true, true, 0o600, true) else {
        return (0, false);
    };
    let mut written = 0usize;
    let refused = loop {
        match write(descriptor, &ZERO, false) {
            Ok(count) if count > 0 => written += count,
            Err(VfsError::NoSpace) => break true,
            _ => break false,
        }
        if written > TMP_FILE_BYTES {
            break false;
        }
    };
    let kept = heap_room_for(0);
    let mut probe = alloc::vec::Vec::<u8>::new();
    let kernel_ok = probe.try_reserve(1 << 20).is_ok();
    drop(probe);
    let _ = close(descriptor);
    let removed = remove(PATH, false).is_ok();
    (written >> 20, refused && kept && kernel_ok && removed)
}

/// B8: one unelevated program holds at most `HANDLES_PER_PROGRAM` open
/// files, all of them together leave `HANDLE_RESERVE` for the kernel.
/// Returns (first program, second, all programs, kernel, verified).
#[cfg(feature = "boot-test")]
pub fn handle_quota_self_test() -> (usize, usize, usize, usize, bool) {
    fn fill(
        fs: &mut Vfs,
        owner: Option<u64>,
        held: &mut [u32; MAX_HANDLES],
        count: &mut usize,
    ) -> usize {
        let start = *count;
        while *count < MAX_HANDLES {
            let Ok(descriptor) = fs.open_node_for(ROOT_NODE, owner) else {
                break;
            };
            held[*count] = descriptor;
            *count += 1;
        }
        *count - start
    }
    let mut fs = FILESYSTEM.lock();
    let free = fs.handles.iter().filter(|handle| !handle.open).count();
    let mut held = [0u32; MAX_HANDLES];
    let mut count = 0;
    let first = fill(&mut fs, Some(0xb8_0001), &mut held, &mut count);
    let second = fill(&mut fs, Some(0xb8_0002), &mut held, &mut count);
    let mut programs = first + second;
    for owner in 0xb8_0003..0xb8_0010 {
        programs += fill(&mut fs, Some(owner), &mut held, &mut count);
    }
    let kernel = fill(&mut fs, None, &mut held, &mut count);
    let closed = held[..count]
        .iter()
        .all(|&descriptor| fs.close(descriptor).is_ok());
    let verified = free > HANDLE_RESERVE + 2 * HANDLES_PER_PROGRAM
        && first == HANDLES_PER_PROGRAM
        && second == HANDLES_PER_PROGRAM
        && programs == free - HANDLE_RESERVE
        && kernel == HANDLE_RESERVE
        && closed
        && fs.handles.iter().filter(|handle| !handle.open).count() == free;
    (first, second, programs, kernel, verified)
}

#[cfg(feature = "boot-test")]
pub fn hardening_self_test() -> HardeningTest {
    use VfsError::{NotFound, PermissionDenied};
    let reserved = open_file("/data/HOME", true, false, true, 0o644, true) == Err(PermissionDenied)
        && create_directory("/data/VMLINUZ", 0o755) == Err(PermissionDenied)
        && metadata("/data/ROOTFS").err() == Some(NotFound)
        && metadata("/data/HOME").err() == Some(NotFound);

    // Checked without making or deleting boot-partition files.
    let data_default = matches!(data_protection("HARDEN.TXT"), Protection::Changes)
        && matches!(data_protection("WIFI.DAT"), Protection::Secret)
        && matches!(data_protection("locked.dat"), Protection::Secret)
        && matches!(data_protection("Notes"), Protection::None)
        && as_user(true, || {
            open_file("/data/NEWFILE.TXT", true, false, true, 0o644, true) == Err(PermissionDenied)
                && create_directory("/data/NEWDIR", 0o755) == Err(PermissionDenied)
                && open_file("/data/LOCKED.DAT", true, false, false, 0o600, false)
                    == Err(PermissionDenied)
        });

    let before = current_scope();
    let scope = !caller_restricted()
        && as_user(true, || {
            caller_restricted()
                && crate::scheduler::file_scope() == SCOPE_RESTRICTED
                && as_system(|| !caller_restricted())
                && as_user(false, || !caller_restricted())
                && caller_restricted()
        })
        && current_scope() == before
        && !caller_restricted();

    let folder = "/home/Documents/HardenLock";
    let inner = "/home/Documents/HardenLock/secret.txt";
    let _ = create_directory("/home/Documents", 0o755);
    let prepared = create_directory(folder, 0o755).is_ok()
        && open_file(inner, true, false, true, 0o644, true).is_ok_and(|descriptor| {
            write(descriptor, b"x", false).is_ok() && close(descriptor).is_ok()
        })
        && crate::settings::set_folder_locked(folder, true);
    let locks = prepared
        && as_user(true, || {
            open_file(inner, false, false, false, 0, false) == Err(PermissionDenied)
                && open_file(
                    "/home/Documents/../Documents/HardenLock/secret.txt",
                    false,
                    false,
                    false,
                    0,
                    false,
                ) == Err(PermissionDenied)
                && open_file(
                    "/home//documents/hardenlock/secret.txt",
                    false,
                    false,
                    false,
                    0,
                    false,
                ) == Err(PermissionDenied)
                && open_directory(folder) == Err(PermissionDenied)
                && metadata(folder).is_ok()
                && metadata(inner).err() == Some(PermissionDenied)
                && open_file(
                    "/home/Documents/HardenLock/new.txt",
                    true,
                    false,
                    true,
                    0o644,
                    true,
                ) == Err(PermissionDenied)
        })
        && open_file(inner, false, false, false, 0, false)
            .is_ok_and(|descriptor| close(descriptor).is_ok());
    let moved = "/home/Documents/HardenMoved";
    let lock_moves = locks
        && as_user(true, || {
            rename(folder, moved) == Err(PermissionDenied)
                && remove(folder, true) == Err(PermissionDenied)
        })
        && rename(folder, moved).is_ok()
        && crate::settings::locked_folder(moved) == Some(moved.len())
        && crate::settings::locked_folder(folder).is_none()
        && as_user(true, || {
            open_file(
                "/home/Documents/HardenMoved/secret.txt",
                false,
                false,
                false,
                0,
                false,
            ) == Err(PermissionDenied)
        });
    for path in [folder, moved] {
        crate::settings::set_folder_locked(path, false);
    }
    for path in [inner, "/home/Documents/HardenMoved/secret.txt"] {
        let _ = remove(path, false);
    }
    for path in [folder, moved] {
        let _ = remove(path, true);
    }
    let proc_readable = open_file("/proc/version", false, false, false, 0, false)
        .is_ok_and(|descriptor| close(descriptor).is_ok());
    let proc_backing = proc_readable
        && open_file("/tmp/.proc/version", false, false, false, 0, false) == Err(NotFound)
        && open_file("/tmp/x/../.proc/version", false, false, false, 0, false) == Err(NotFound)
        && open_file("/tmp/.dev/stdin", true, false, true, 0o644, true) == Err(NotFound)
        && remove("/tmp/.proc", true) == Err(NotFound)
        && symlink("/tmp/harden-link", "/tmp/.proc/version").is_ok()
        && open_file("/tmp/harden-link", false, false, false, 0, false) == Err(NotFound)
        && remove("/tmp/harden-link", false).is_ok()
        && as_user(true, || {
            open_file("/tmp/.proc/self/status", false, false, false, 0, false) == Err(NotFound)
        });
    // Leave /tmp as the later boot checks expect it.
    as_procfs(|| {
        let _ = remove("/tmp/.proc/version", false);
        let _ = remove("/tmp/.proc", true);
    });
    let target = "/tmp/harden-target";
    let readable = |path: &str| {
        open_file(path, false, false, false, 0, false)
            .is_ok_and(|descriptor| close(descriptor).is_ok())
    };
    let program_links = open_file(target, true, true, false, 0o644, true)
        .is_ok_and(|descriptor| close(descriptor).is_ok())
        && as_user(true, || symlink("/tmp/harden-planted", target).is_ok())
        && symlink("/tmp/harden-own", target).is_ok()
        && as_user(true, || readable("/tmp/harden-planted"))
        && open_file("/tmp/harden-planted", false, false, false, 0, false) == Err(PermissionDenied)
        && open_file("/tmp/harden-planted", true, false, true, 0o644, true)
            == Err(PermissionDenied)
        && readable("/tmp/harden-own");
    for path in ["/tmp/harden-planted", "/tmp/harden-own", target] {
        let _ = remove(path, false);
    }
    let verified =
        reserved && data_default && scope && locks && lock_moves && proc_backing && program_links;
    HardeningTest {
        reserved,
        data_default,
        scope,
        locks,
        lock_moves,
        proc_backing,
        program_links,
        verified,
    }
}

pub fn stats() -> VfsStats {
    FILESYSTEM.lock().stats(true)
}

/// Logs every file whose bytes live in the mutable pool (boot checks that
/// count them say which ones they found).
#[cfg(feature = "boot-test")]
pub fn log_mutable_files() {
    let filesystem = FILESYSTEM.lock();
    for (index, node) in filesystem.nodes[..filesystem.node_count].iter().enumerate() {
        if node.kind == NodeKind::File && node.storage != STATIC_STORAGE {
            let mut path = [0u8; PATH_BYTES];
            let length = filesystem.node_path(index as u16, &mut path);
            crate::serial::format(format_args!(
                "AEROS_TMPFS_FILE {} bytes={}\n",
                core::str::from_utf8(&path[..length]).unwrap_or("?"),
                MUTABLE_FILES.lock()[node.storage as usize].length
            ));
        }
    }
}
