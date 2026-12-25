//! Real persistent storage behind the VFS: FAT volumes mounted into the
//! tree. `/home` is the user's own volume (a disk labelled `AEROSHOME`);
//! USB sticks and SD cards that carry a FAT volume appear under
//! `/media/<label>` as they are plugged in. The VFS routes any path below a
//! mount point here; descriptors from this module have the top bit set so
//! they can't be confused with the in-memory tree's.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::fatfs::{self, Disk, FsError, Node};
use crate::sync::TicketLock;
use crate::vfs::{DirectoryEntry, Metadata, VfsError};
use crate::volume::Volume;

pub const HANDLE_FLAG: u32 = 0x8000_0000;
/// Open files across all volumes; the Linux share may hold up to 8 of them.
const MAX_HANDLES: usize = 64;
/// Mount 0 is /home, 1..DATA_MOUNT are removable media, and DATA_MOUNT is
/// the data partition at /storage.
const MOUNTS: usize = 5;
pub const MOUNT_SLOTS: usize = MOUNTS;
const HOME_MOUNT: usize = 0;
const DATA_MOUNT: usize = 4;
pub const STORAGE: &str = "/storage";
/// Pseudo mount number for the `/media` directory itself.
pub const MEDIA_ROOT: usize = usize::MAX;
const HOME_LABEL: &[u8; 9] = b"AEROSHOME";
const BLANK_MARKER: &[u8; 16] = b"AEROS-DATA-BLANK";
const NAME_BYTES: usize = 24;
use crate::vfs::PATH_BYTES;

/// Set when a removable disk appeared or vanished; `poll` then rescans.
pub static MEDIA_DIRTY: AtomicBool = AtomicBool::new(false);
static EPOCH: AtomicU32 = AtomicU32::new(1);
/// Where the home volume starts on its disk.
static HOME_START: AtomicU64 = AtomicU64::new(0);

struct Mount {
    used: bool,
    disk: Disk,
    epoch: u32,
    name: [u8; NAME_BYTES],
    name_len: usize,
    fs: Option<Volume>,
}

const EMPTY_MOUNT: Mount = Mount {
    used: false,
    disk: Disk::Usb,
    epoch: 0,
    name: [0; NAME_BYTES],
    name_len: 0,
    fs: None,
};

struct Handle {
    used: bool,
    generation: u16,
    mount: usize,
    epoch: u32,
    node: Node,
    directory: bool,
    /// The `/media` listing itself (entries are the mounts).
    media_root: bool,
    /// File position, or the next directory entry index.
    cursor: u64,
    writable: bool,
    /// Written since it was opened (realtime protection scans it on close).
    dirty: bool,
    /// The full VFS path this was opened with (e.g. `/home/Notes/todo.txt`),
    /// for that same realtime-protection scan - FAT nodes do not otherwise
    /// carry enough to reconstruct a path from just the handle.
    path: [u8; PATH_BYTES],
    path_len: u8,
    /// Non-zero once the file's name was removed while open: the id shared by
    /// every handle still on it; its data goes when the last one closes.
    orphan: u32,
    /// `vfs::handle_owner` when it was opened, 0 for none.
    owner: u64,
}

const EMPTY_HANDLE: Handle = Handle {
    used: false,
    generation: 1,
    mount: 0,
    epoch: 0,
    node: Node::EMPTY,
    directory: false,
    media_root: false,
    cursor: 0,
    writable: false,
    dirty: false,
    path: [0; PATH_BYTES],
    path_len: 0,
    orphan: 0,
    owner: 0,
};

/// Changes to file contents, counted in buckets of files: what the virus
/// scanner found out about a file holds only while its count stands still.
static CHANGES: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];

fn changes_of(epoch: u32, first_cluster: u32) -> &'static AtomicU64 {
    let mixed = (first_cluster ^ epoch.rotate_left(16)).wrapping_mul(0x9e37_79b1);
    &CHANGES[(mixed >> 24) as usize % CHANGES.len()]
}

/// One state of one file's contents: writing to the file, cutting it or
/// mounting the volume again makes another.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ContentStamp {
    epoch: u32,
    first_cluster: u32,
    size: u32,
    changes: u64,
}

impl ContentStamp {
    pub const NONE: Self = Self {
        epoch: 0,
        first_cluster: 0,
        size: 0,
        changes: 0,
    };
}

/// Whether the file is on the NVMe drive, where a few megabytes take a
/// couple of milliseconds (from a USB stick they take a fifth of a second).
pub fn on_fast_disk(descriptor: u32) -> bool {
    let mut state = STATE.lock();
    let Ok(mount) = lookup(&mut state, descriptor).map(|handle| handle.mount) else {
        return false;
    };
    state
        .mounts
        .get(mount)
        .is_some_and(|mount| mount.used && mount.disk == Disk::Nvme)
}

/// The contents `descriptor` is open on; `None` for an empty file.
pub fn content_stamp(descriptor: u32) -> Option<ContentStamp> {
    let mut state = STATE.lock();
    let handle = lookup(&mut state, descriptor).ok()?;
    let (epoch, node) = (handle.epoch, handle.node);
    (!handle.directory && node.first_cluster != 0).then(|| ContentStamp {
        epoch,
        first_cluster: node.first_cluster,
        size: node.size,
        changes: changes_of(epoch, node.first_cluster).load(Ordering::Acquire),
    })
}

/// The contents of `node` changed (called with the state locked).
fn contents_changed(state: &State, mount: usize, node: &Node) {
    let epoch = state.mounts.get(mount).map_or(0, |mount| mount.epoch);
    changes_of(epoch, node.first_cluster).fetch_add(1, Ordering::AcqRel);
}

static NEXT_ORPHAN: AtomicU32 = AtomicU32::new(1);

struct State {
    mounts: [Mount; MOUNTS],
    handles: [Handle; MAX_HANDLES],
    /// Disks the user ejected: not mounted again until they are unplugged.
    ejected: [Option<Disk>; 2],
}

static STATE: TicketLock<State> = TicketLock::new(State {
    mounts: [EMPTY_MOUNT; MOUNTS],
    handles: [EMPTY_HANDLE; MAX_HANDLES],
    ejected: [None; 2],
});

/// What mounting the home volume did.
#[derive(Clone, Copy)]
pub struct HomeReport {
    pub present: bool,
    pub formatted: bool,
    pub fat32: bool,
    pub clusters: u32,
    pub free_clusters: u32,
    pub verified: bool,
}

fn map_error(error: FsError) -> VfsError {
    match error {
        FsError::NotFound => VfsError::NotFound,
        FsError::Exists => VfsError::Exists,
        FsError::NotDirectory => VfsError::NotDirectory,
        FsError::IsDirectory => VfsError::IsDirectory,
        FsError::NotEmpty => VfsError::NotEmpty,
        FsError::ReadOnly => VfsError::PermissionDenied,
        FsError::NoSpace => VfsError::NodeLimit,
        FsError::InvalidName | FsError::Unsupported => VfsError::InvalidPath,
        FsError::TooLarge => VfsError::FileTooLarge,
        FsError::Io | FsError::Corrupt => VfsError::Busy,
    }
}

fn names_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// Which mount a path belongs to and the path inside it (`/` for its root).
/// `/media` alone routes to [`MEDIA_ROOT`].
pub fn route(path: &str) -> Option<(usize, &str)> {
    let state = STATE.lock();
    let below = |prefix: &str| -> Option<&str> {
        let rest = path.strip_prefix(prefix)?;
        match rest.as_bytes().first() {
            None => Some("/"),
            Some(b'/') => Some(rest),
            _ => None,
        }
    };
    if let Some(rest) = below("/home") {
        return state.mounts[HOME_MOUNT].used.then_some((HOME_MOUNT, rest));
    }
    if let Some(rest) = below(STORAGE) {
        return state.mounts[DATA_MOUNT].used.then_some((DATA_MOUNT, rest));
    }
    let rest = below("/media")?;
    let trimmed = rest.trim_start_matches('/');
    if trimmed.is_empty() {
        return state.mounts[1..DATA_MOUNT]
            .iter()
            .any(|mount| mount.used)
            .then_some((MEDIA_ROOT, "/"));
    }
    let (name, inside) = match trimmed.find('/') {
        Some(at) => (&trimmed[..at], &trimmed[at..]),
        None => (trimmed, "/"),
    };
    state.mounts[..DATA_MOUNT]
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, mount)| {
            mount.used && names_equal(&mount.name[..mount.name_len], name.as_bytes())
        })
        .map(|(index, _)| (index, inside))
}

/// Candidate disks for the home volume when the boot partition has no `HOME`
/// file (a development machine): internal disks other than the boot disk.
/// Never a USB stick or SD card: whoever plugs one in would otherwise
/// replace the user's files, system programs and trust store at the next
/// start.
fn candidates() -> [Option<Disk>; 8] {
    let mut list = [None; 8];
    let mut count = 0;
    let mut add = |disk: Disk| {
        if count < list.len() && disk.sectors() > 0 {
            list[count] = Some(disk);
            count += 1;
        }
    };
    for index in 0..crate::ahci::disk_count() {
        if index != crate::ahci::boot_disk() {
            add(Disk::Ahci(index));
        }
    }
    add(Disk::Nvme);
    add(Disk::Virtio);
    list
}

/// S31: removable disks are never home candidates.
#[cfg(feature = "boot-test")]
pub fn removable_never_home() -> bool {
    !candidates()
        .iter()
        .any(|disk| matches!(disk, Some(Disk::Usb) | Some(Disk::Sd)))
}

fn disk_read(disk: Disk, lba: u64, out: &mut [u8; 512]) -> bool {
    fatfs::read_sector_raw(disk, lba, out)
}

/// Whether sector 0 is a FAT boot sector (a "superfloppy" volume).
pub(crate) fn is_boot_sector(sector: &[u8; 512]) -> bool {
    sector[510] == 0x55
        && sector[511] == 0xaa
        && u16::from_le_bytes([sector[11], sector[12]]) == 512
        && sector[13].is_power_of_two()
        && (1..=4).contains(&sector[16])
}

/// Where the FAT volume on a disk starts: 0 for a bare volume, else the
/// first FAT partition of an MBR.
fn volume_start(sector: &[u8; 512]) -> Option<u64> {
    if is_boot_sector(sector) {
        return Some(0);
    }
    if sector[510] != 0x55 || sector[511] != 0xaa {
        return None;
    }
    (0..4).find_map(|entry| {
        let at = 446 + entry * 16;
        let kind = sector[at + 4];
        let first = u32::from_le_bytes([
            sector[at + 8],
            sector[at + 9],
            sector[at + 10],
            sector[at + 11],
        ]);
        (matches!(
            kind,
            0x04 | 0x06 | 0x0b | 0x0c | 0x0e | 0x14 | 0x16 | 0x1b | 0x1c | 0x1e
        ) && first > 0)
            .then_some(first as u64)
    })
}

/// Looks for the home volume and mounts it (formatting one that carries the
/// blank-disk marker), then mounts any removable media. An installed system
/// only ever uses the `HOME` file on its own boot partition.
pub fn initialize() -> HomeReport {
    let mut report = HomeReport {
        present: false,
        formatted: false,
        fat32: false,
        clusters: 0,
        free_clusters: 0,
        verified: false,
    };
    let installed = crate::fat::root_file_size(b"HOME       ").is_some();
    if installed {
        adopt_home_file(&mut report);
    } else {
        candidates()
            .into_iter()
            .flatten()
            .any(|disk| adopt_home(disk, &mut report));
    }
    scan_media();
    report
}

/// Marks the home volume blank and drops it, so the next start formats it
/// empty (the forgot-password reset). False when there is none.
pub fn erase_home() -> bool {
    let (used, disk) = {
        let state = STATE.lock();
        (state.mounts[HOME_MOUNT].used, state.mounts[HOME_MOUNT].disk)
    };
    if !used {
        return false;
    }
    let start = HOME_START.load(Ordering::Acquire);
    unmount(HOME_MOUNT);
    let mut sector = [0u8; 512];
    sector[..BLANK_MARKER.len()].copy_from_slice(BLANK_MARKER);
    crate::block::write(disk, start, 1, &sector)
}

/// An installed system keeps its home in `HOME`, a contiguous file on its own
/// boot partition (made by AerOS Setup with the blank-disk marker).
fn adopt_home_file(report: &mut HomeReport) -> bool {
    let Some(disk) = crate::blockdev::boot_disk() else {
        return false;
    };
    let size = crate::fat::root_file_size(b"HOME       ");
    let extent = crate::fat::root_file_extent(b"HOME       ");
    let adopted =
        extent.is_some_and(|(start, bytes)| adopt_home_region(disk, start, bytes / 512, report));
    if size.is_some() {
        crate::serial::format(format_args!(
            "AEROS_HOME_FILE bytes={} contiguous={} mounted={} formatted={}\n",
            size.unwrap_or(0),
            extent.is_some(),
            adopted,
            report.formatted
        ));
    }
    adopted
}

/// Tries `disk` as the home volume: a blank-marked disk (formatted as FAT), a
/// FAT volume labelled `AEROSHOME`, or an AerFS volume with that label.
pub(crate) fn adopt_home(disk: Disk, report: &mut HomeReport) -> bool {
    adopt_home_region(disk, 0, disk.sectors(), report)
}

/// `adopt_home` for the `sectors` sectors at `start` on `disk`.
fn adopt_home_region(disk: Disk, start: u64, sectors: u64, report: &mut HomeReport) -> bool {
    let mut first = [0u8; 512];
    if sectors < 2048 || !disk_read(disk, start, &mut first) {
        return false;
    }
    if Volume::sniff_aerfs(&first) {
        return adopt_aerfs_home(disk, start, sectors, report);
    }
    let blank = first[..16] == BLANK_MARKER[..];
    let fat_label = if is_boot_sector(&first) {
        // FAT16 keeps the label at 43, FAT32 at 71.
        let at = if u16::from_le_bytes([first[22], first[23]]) != 0 {
            43
        } else {
            71
        };
        first[at..at + 9] == HOME_LABEL[..]
    } else {
        false
    };
    if !blank && !fat_label {
        return false;
    }
    report.present = true;
    if blank {
        if fatfs::Fs::format(disk, start, sectors, HOME_LABEL).is_err() {
            return false;
        }
        report.formatted = true;
    }
    let Ok(mut fs) = fatfs::Fs::mount(disk, start) else {
        return false;
    };
    if let Ok(info) = fs.info() {
        report.fat32 = info.fat32;
        report.clusters = info.clusters;
        report.free_clusters = info.free_clusters;
    }
    check_home(&mut fs);
    HOME_START.store(start, Ordering::Release);
    install(HOME_MOUNT, disk, b"home", Volume::Fat(fs));
    finish_home();
    report.verified = true;
    true
}

fn adopt_aerfs_home(disk: Disk, start: u64, sectors: u64, report: &mut HomeReport) -> bool {
    let Ok(volume) = Volume::mount_aerfs(disk, start, sectors) else {
        return false;
    };
    if volume.label()[..9] != HOME_LABEL[..] {
        return false;
    }
    report.present = true;
    HOME_START.store(start, Ordering::Release);
    install(HOME_MOUNT, disk, b"home", volume);
    finish_home();
    report.verified = true;
    true
}

/// The usual folders exist from the first run, and the persistent system
/// directories are bound over the read-only image's.
fn finish_home() {
    for folder in [
        "/home/Documents",
        "/home/Downloads",
        "/home/Notes",
        "/home/Pictures",
        "/home/Music",
        "/home/Trash",
    ] {
        let _ = crate::vfs::create_directory(folder, 0o755);
    }
    crate::mounts::persistent_root();
}

/// Checks the home volume as it is mounted and repairs it if it is damaged
/// (leaked clusters alone are harmless and are left for `fsck --repair`).
fn check_home(fs: &mut fatfs::Fs) {
    let Ok(found) = fs.fsck(false) else {
        return;
    };
    crate::serial::format(format_args!(
        "AEROS_HOME_FSCK files={} directories={} orphans={} damaged={}\n",
        found.files,
        found.directories,
        found.orphan_clusters,
        found.damaged()
    ));
    if found.damaged()
        && let Ok(after) = fs.mend()
    {
        crate::serial::format(format_args!(
            "AEROS_HOME_FSCK repaired broken_chains={} duplicates={} size_mismatches={} cross_linked={}\n",
            after.broken_chains, after.duplicates, after.size_mismatches, after.cross_linked
        ));
    }
}

fn install(slot: usize, disk: Disk, name: &[u8], fs: Volume) {
    let mut state = STATE.lock();
    let mount = &mut state.mounts[slot];
    mount.used = true;
    mount.disk = disk;
    mount.epoch = EPOCH.fetch_add(1, Ordering::AcqRel);
    let length = name.len().min(NAME_BYTES);
    mount.name[..length].copy_from_slice(&name[..length]);
    mount.name_len = length;
    mount.fs = Some(fs);
}

/// Drops a mount; its open descriptors stop working.
pub(crate) fn unmount(slot: usize) {
    let mut state = STATE.lock();
    let epoch = state.mounts[slot].epoch;
    for handle in state.handles.iter_mut() {
        if handle.used && handle.mount == slot && handle.epoch == epoch {
            handle.used = false;
        }
    }
    state.mounts[slot] = EMPTY_MOUNT;
}

/// A mount name from a volume label (lower-case letters, digits, `_`, `-`),
/// made unique among the current mounts.
fn unique_media_name(label: &[u8], disk: Disk) -> ([u8; NAME_BYTES], usize) {
    let mut name = [0u8; NAME_BYTES];
    let mut length = 0;
    for byte in label.iter().take_while(|byte| **byte != 0) {
        if length < NAME_BYTES - 3
            && (byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-')
        {
            name[length] = byte.to_ascii_lowercase();
            length += 1;
        }
    }
    if length == 0 {
        let fallback: &[u8] = if disk == Disk::Sd { b"sd" } else { b"usb" };
        name[..fallback.len()].copy_from_slice(fallback);
        length = fallback.len();
    }
    // Make the name unique among the mounts.
    let taken = |candidate: &[u8]| {
        STATE
            .lock()
            .mounts
            .iter()
            .any(|mount| mount.used && names_equal(&mount.name[..mount.name_len], candidate))
    };
    let base = length;
    let mut suffix = 2u8;
    while taken(&name[..length]) && suffix < 10 {
        length = base;
        name[length] = b'-';
        name[length + 1] = b'0' + suffix;
        length += 2;
        suffix += 1;
    }
    (name, length)
}

/// Mounts removable FAT disks that appeared and drops those that vanished.
pub fn scan_media() {
    // Vanished disks first.
    for slot in 1..DATA_MOUNT {
        let gone = {
            let state = STATE.lock();
            state.mounts[slot].used && state.mounts[slot].disk.sectors() == 0
        };
        if gone {
            unmount(slot);
        }
    }
    // An ejected disk that was unplugged may be mounted again next time.
    {
        let mut state = STATE.lock();
        for slot in 0..state.ejected.len() {
            if state.ejected[slot].is_some_and(|disk| disk.sectors() == 0) {
                state.ejected[slot] = None;
            }
        }
    }
    for disk in [Disk::Usb, Disk::Sd] {
        if disk.sectors() == 0 || STATE.lock().ejected.contains(&Some(disk)) {
            continue;
        }
        let known = STATE
            .lock()
            .mounts
            .iter()
            .any(|mount| mount.used && mount.disk == disk);
        if known {
            continue;
        }
        let mut first = [0u8; 512];
        if !disk_read(disk, 0, &mut first) {
            continue;
        }
        let volume = if let Some(start) = volume_start(&first) {
            let Ok(fs) = fatfs::Fs::mount(disk, start) else {
                continue;
            };
            Volume::Fat(fs)
        } else if Volume::sniff_aerfs(&first) {
            let Ok(volume) = Volume::mount_aerfs(disk, 0, disk.sectors()) else {
                continue;
            };
            volume
        } else {
            continue;
        };
        // A stick labelled like the home volume is still only removable media.
        let label = *volume.label();
        let (name, length) = unique_media_name(&label, disk);
        let free = STATE.lock().mounts[1..DATA_MOUNT]
            .iter()
            .position(|mount| !mount.used);
        if let Some(index) = free {
            install(index + 1, disk, &name[..length], volume);
            crate::serial::format(format_args!(
                "AEROS_MEDIA mounted /media/{}\n",
                core::str::from_utf8(&name[..length]).unwrap_or("?")
            ));
        }
    }
}

/// Mounts the FAT volume at `start` on `disk` as /storage. The caller
/// (`datapart`) has already matched the partition against the user's choice.
pub(crate) fn mount_data(disk: Disk, start: u64) -> Result<(), VfsError> {
    if STATE.lock().mounts[DATA_MOUNT].used {
        return Err(VfsError::Busy);
    }
    let fs = fatfs::Fs::mount(disk, start).map_err(map_error)?;
    install(DATA_MOUNT, disk, b"storage", Volume::Fat(fs));
    Ok(())
}

/// Drops /storage; refused while a file on it is open.
pub(crate) fn unmount_data() -> Result<(), VfsError> {
    {
        let state = STATE.lock();
        let mount = &state.mounts[DATA_MOUNT];
        if !mount.used {
            return Ok(());
        }
        if state
            .handles
            .iter()
            .any(|handle| handle.used && handle.mount == DATA_MOUNT && handle.epoch == mount.epoch)
        {
            return Err(VfsError::Busy);
        }
    }
    unmount(DATA_MOUNT);
    Ok(())
}

/// The size of the file `name` in the root of `/storage` and the runs of
/// sectors it lies in on the boot disk, for the Linux disk.
pub(crate) fn data_file_runs(name: &[u8], out: &mut [(u64, u64)]) -> Result<(u64, usize), FsError> {
    let mut state = STATE.lock();
    let fs = state.mounts[DATA_MOUNT]
        .fs
        .as_mut()
        .ok_or(FsError::NotFound)?;
    let node = fs.resolve(name)?;
    if node.is_directory() {
        return Err(FsError::IsDirectory);
    }
    Ok((u64::from(node.size), fs.runs(&node, out)?))
}

/// Files that are part of the disk Linux runs on: no program reads or
/// changes them.
fn kept_for_linux(mount: usize, rest: &str) -> bool {
    mount == DATA_MOUNT && crate::linuxspace::is_reserved(rest)
}

pub fn data_mounted() -> bool {
    STATE.lock().mounts[DATA_MOUNT].used
}

/// Called from the main loop: acts on removable-media changes.
pub fn poll() {
    if MEDIA_DIRTY.swap(false, Ordering::AcqRel) {
        scan_media();
    }
}

fn with_fs<T>(
    mount: usize,
    operation: impl FnOnce(&mut Volume) -> Result<T, FsError>,
) -> Result<T, VfsError> {
    let mut state = STATE.lock();
    let Some(fs) = state
        .mounts
        .get_mut(mount)
        .and_then(|mount| mount.fs.as_mut())
    else {
        return Err(VfsError::NotFound);
    };
    operation(fs).map_err(map_error)
}

fn allocate(
    state: &mut State,
    mount: usize,
    node: Node,
    directory: bool,
    writable: bool,
    path: &str,
) -> Result<u32, VfsError> {
    let owner = crate::vfs::handle_owner();
    let free = state.handles.iter().filter(|handle| !handle.used).count();
    let held = state
        .handles
        .iter()
        .filter(|handle| handle.used && Some(handle.owner) == owner)
        .count();
    if !crate::vfs::may_hold_handle(owner, free, held) {
        return Err(VfsError::HandleLimit);
    }
    let slot = state
        .handles
        .iter()
        .position(|handle| !handle.used)
        .ok_or(VfsError::HandleLimit)?;
    let generation = state.handles[slot].generation.max(1);
    let epoch = state.mounts.get(mount).map_or(0, |mount| mount.epoch);
    // A path cut short would name another file when it is scanned on close.
    let mut path_buffer = [0u8; PATH_BYTES];
    let path_len = path.len();
    path_buffer
        .get_mut(..path_len)
        .ok_or(VfsError::NameTooLong)?
        .copy_from_slice(path.as_bytes());
    state.handles[slot] = Handle {
        used: true,
        generation,
        mount,
        epoch,
        node,
        directory,
        media_root: mount == MEDIA_ROOT,
        cursor: 0,
        writable,
        dirty: false,
        path: path_buffer,
        path_len: path_len as u8,
        orphan: 0,
        owner: owner.unwrap_or(0),
    };
    Ok(HANDLE_FLAG | (generation as u32 & 0x7fff) << 16 | slot as u32)
}

fn lookup(state: &mut State, descriptor: u32) -> Result<&mut Handle, VfsError> {
    let slot = descriptor as usize & 0xffff;
    let generation = ((descriptor >> 16) & 0x7fff) as u16;
    let mounts = &state.mounts;
    match state.handles.get_mut(slot) {
        Some(handle)
            if handle.used
                && handle.generation & 0x7fff == generation
                && (handle.media_root
                    || mounts
                        .get(handle.mount)
                        .is_some_and(|mount| mount.used && mount.epoch == handle.epoch)) =>
        {
            Ok(handle)
        }
        _ => Err(VfsError::BadDescriptor),
    }
}

/// What identifies a file among the open handles: its directory entry on
/// FAT, its inode on AerFS (an orphan by its orphan id).
fn file_key(state: &State, mount: usize, node: &Node, orphan: u32) -> (u32, u32, u32) {
    let fat = state
        .mounts
        .get(mount)
        .and_then(|mount| mount.fs.as_ref())
        .is_some_and(Volume::is_fat);
    if orphan != 0 {
        (u32::MAX, u32::MAX, orphan)
    } else if fat {
        (node.dir, node.index, 0)
    } else {
        (u32::MAX, node.first_cluster, 0)
    }
}

/// The open file handles on the file `node` of `mount`.
fn handles_on(state: &State, mount: usize, node: &Node, orphan: u32) -> [bool; MAX_HANDLES] {
    let key = file_key(state, mount, node, orphan);
    let epoch = state.mounts.get(mount).map_or(0, |mount| mount.epoch);
    core::array::from_fn(|slot| {
        let handle = &state.handles[slot];
        handle.used
            && !handle.directory
            && !handle.media_root
            && handle.mount == mount
            && handle.epoch == epoch
            && handle.orphan == orphan
            && file_key(state, mount, &handle.node, handle.orphan) == key
    })
}

/// Every handle on one file sees the same size and clusters: after one of
/// them changed the file, the others take its view (each keeps its cursor).
fn share(state: &mut State, descriptor: u32) {
    let slot = descriptor as usize & 0xffff;
    let Some(source) = state.handles.get(slot) else {
        return;
    };
    let (mount, node, orphan) = (source.mount, source.node, source.orphan);
    let on = handles_on(state, mount, &node, orphan);
    for (index, handle) in state.handles.iter_mut().enumerate() {
        if on[index] && index != slot {
            handle.node = node;
        }
    }
}

/// Takes the name away from `node`, which is open: its handles keep the data
/// as an orphan until the last closes. Busy where the volume can't.
fn detach_open(state: &mut State, mount: usize, node: &Node) -> Result<(), VfsError> {
    let on = handles_on(state, mount, node, 0);
    if !with_handle_fs(state, mount, |fs| fs.unlink(node))? {
        return Err(VfsError::Busy);
    }
    let orphan = NEXT_ORPHAN.fetch_add(1, Ordering::AcqRel).max(1);
    for (index, handle) in state.handles.iter_mut().enumerate() {
        if on[index] {
            handle.orphan = orphan;
            handle.node.detach();
        }
    }
    Ok(())
}

/// Runs a filesystem operation for the mount a handle belongs to.
fn with_handle_fs<T>(
    state: &mut State,
    mount: usize,
    operation: impl FnOnce(&mut Volume) -> Result<T, FsError>,
) -> Result<T, VfsError> {
    let Some(fs) = state
        .mounts
        .get_mut(mount)
        .and_then(|mount| mount.fs.as_mut())
    else {
        return Err(VfsError::NotFound);
    };
    operation(fs).map_err(map_error)
}

pub fn open_file(
    mount: usize,
    rest: &str,
    create: bool,
    exclusive: bool,
    truncate: bool,
    write: bool,
    full_path: &str,
) -> Result<u32, VfsError> {
    if mount == MEDIA_ROOT {
        return Err(VfsError::IsDirectory);
    }
    if kept_for_linux(mount, rest) {
        return Err(VfsError::PermissionDenied);
    }
    let mut state = STATE.lock();
    let node = with_handle_fs(&mut state, mount, |fs| {
        let path = rest.as_bytes();
        let mut node = match fs.resolve(path) {
            Ok(node) => {
                if create && exclusive {
                    return Err(FsError::Exists);
                }
                node
            }
            Err(FsError::NotFound) if create => {
                let (parent, name) = fs.resolve_parent(path)?;
                fs.create_file(parent.as_dir(), name)?
            }
            Err(error) => return Err(error),
        };
        if node.is_directory() {
            return Err(FsError::IsDirectory);
        }
        if (write || truncate) && node.read_only() {
            return Err(FsError::ReadOnly);
        }
        if truncate && node.size > 0 {
            fs.truncate(&mut node, 0)?;
        }
        Ok(node)
    })?;
    let descriptor = allocate(&mut state, mount, node, false, write || truncate, full_path)?;
    if truncate {
        share(&mut state, descriptor);
    }
    Ok(descriptor)
}

pub fn open_directory(mount: usize, rest: &str) -> Result<u32, VfsError> {
    let mut state = STATE.lock();
    if mount == MEDIA_ROOT {
        return allocate(&mut state, MEDIA_ROOT, Node::EMPTY, true, false, "");
    }
    let node = with_handle_fs(&mut state, mount, |fs| fs.resolve(rest.as_bytes()))?;
    if !node.is_directory() {
        return Err(VfsError::NotDirectory);
    }
    allocate(&mut state, mount, node, true, false, "")
}

pub fn next_directory_entry(descriptor: u32) -> Result<Option<DirectoryEntry>, VfsError> {
    let mut state = STATE.lock();
    let (directory, media_root, mount, node, mut cursor) = {
        let handle = lookup(&mut state, descriptor)?;
        (
            handle.directory,
            handle.media_root,
            handle.mount,
            handle.node,
            handle.cursor as u32,
        )
    };
    if !directory {
        return Err(VfsError::NotDirectory);
    }
    if media_root {
        // Entries are the mounted media, one per call.
        let mut index = (cursor as usize).max(1);
        while index < DATA_MOUNT && !state.mounts[index].used {
            index += 1;
        }
        if index >= DATA_MOUNT {
            lookup(&mut state, descriptor)?.cursor = DATA_MOUNT as u64;
            return Ok(None);
        }
        lookup(&mut state, descriptor)?.cursor = index as u64 + 1;
        let mut name = [0u8; crate::vfs::MAX_NAME];
        let length = state.mounts[index].name_len;
        name[..length].copy_from_slice(&state.mounts[index].name[..length]);
        return Ok(Some(DirectoryEntry {
            inode: 0x7000 + index as u64,
            kind: 4,
            name,
            name_len: length as u8,
            size: 0,
            modified: 0,
        }));
    }
    let listed = with_handle_fs(&mut state, mount, |fs| {
        fs.list_next(node.as_dir(), &mut cursor)
    })?;
    lookup(&mut state, descriptor)?.cursor = cursor as u64;
    let Some(entry) = listed else {
        return Ok(None);
    };
    let mut name = [0u8; crate::vfs::MAX_NAME];
    let length = entry.name_len.min(name.len());
    name[..length].copy_from_slice(&entry.name()[..length]);
    Ok(Some(DirectoryEntry {
        inode: entry.node.first_cluster as u64 | (entry.node.index as u64) << 32,
        kind: if entry.node.is_directory() { 4 } else { 8 },
        name,
        name_len: length as u8,
        size: entry.node.size as u64,
        modified: fatfs::fat_to_unix(entry.node.date, entry.node.time),
    }))
}

pub fn read_at(descriptor: u32, offset: usize, out: &mut [u8]) -> Result<usize, VfsError> {
    let mut state = STATE.lock();
    let (mut node, mount) = {
        let handle = lookup(&mut state, descriptor)?;
        if handle.directory {
            return Err(VfsError::IsDirectory);
        }
        (handle.node, handle.mount)
    };
    let read = with_handle_fs(&mut state, mount, |fs| {
        fs.read_at(&mut node, offset as u64, out)
    })?;
    lookup(&mut state, descriptor)?.node = node;
    Ok(read)
}

pub fn read(descriptor: u32, out: &mut [u8]) -> Result<usize, VfsError> {
    let cursor = {
        let mut state = STATE.lock();
        lookup(&mut state, descriptor)?.cursor as usize
    };
    let read = read_at(descriptor, cursor, out)?;
    let mut state = STATE.lock();
    lookup(&mut state, descriptor)?.cursor = (cursor + read) as u64;
    Ok(read)
}

pub fn write_at(descriptor: u32, offset: usize, source: &[u8]) -> Result<usize, VfsError> {
    let mut state = STATE.lock();
    let (mut node, mount) = {
        let handle = lookup(&mut state, descriptor)?;
        if handle.directory {
            return Err(VfsError::IsDirectory);
        }
        if !handle.writable {
            return Err(VfsError::PermissionDenied);
        }
        (handle.node, handle.mount)
    };
    let written = with_handle_fs(&mut state, mount, |fs| {
        fs.write_at(&mut node, offset as u64, source)
    });
    // Even a failed write may have grown the file part of the way.
    contents_changed(&state, mount, &node);
    lookup(&mut state, descriptor)?.node = node;
    share(&mut state, descriptor);
    written
}

pub fn write(descriptor: u32, source: &[u8], append: bool) -> Result<usize, VfsError> {
    let cursor = {
        let mut state = STATE.lock();
        let handle = lookup(&mut state, descriptor)?;
        if append {
            handle.node.size as usize
        } else {
            handle.cursor as usize
        }
    };
    let written = write_at(descriptor, cursor, source)?;
    let mut state = STATE.lock();
    lookup(&mut state, descriptor)?.cursor = (cursor + written) as u64;
    Ok(written)
}

pub fn seek(descriptor: u32, offset: i64, whence: u64) -> Result<usize, VfsError> {
    let mut state = STATE.lock();
    let handle = lookup(&mut state, descriptor)?;
    let base = match whence {
        0 => 0i128,
        1 => handle.cursor as i128,
        2 => handle.node.size as i128,
        _ => return Err(VfsError::InvalidPath),
    };
    let target = base + offset as i128;
    if target < 0 || target > u32::MAX as i128 {
        return Err(VfsError::OffsetOverflow);
    }
    handle.cursor = target as u64;
    Ok(target as usize)
}

pub fn truncate(descriptor: u32, length: usize) -> Result<(), VfsError> {
    let mut state = STATE.lock();
    let (mut node, mount) = {
        let handle = lookup(&mut state, descriptor)?;
        if !handle.writable {
            return Err(VfsError::PermissionDenied);
        }
        (handle.node, handle.mount)
    };
    let result = with_handle_fs(&mut state, mount, |fs| {
        fs.truncate(&mut node, length as u64)
    });
    contents_changed(&state, mount, &node);
    lookup(&mut state, descriptor)?.node = node;
    share(&mut state, descriptor);
    result
}

/// Marks the handle written since it was opened, so `close` scans it.
pub fn mark_dirty(descriptor: u32) {
    let mut state = STATE.lock();
    if let Ok(handle) = lookup(&mut state, descriptor) {
        handle.dirty = true;
    }
}

pub fn close(descriptor: u32) -> Result<(), VfsError> {
    // Realtime protection: a file written through this handle is scanned
    // once its writer is done with it - the same policy as the in-memory
    // filesystem (vfs.rs), just applied here since a `/home`/`/media`
    // descriptor never reaches that code path. The scan must happen after
    // `state`'s lock is released: it opens the file again to read it,
    // which takes this same lock.
    let scan_path = {
        let mut state = STATE.lock();
        let slot = descriptor as usize & 0xffff;
        lookup(&mut state, descriptor)?;
        let handle = &mut state.handles[slot];
        handle.used = false;
        handle.generation = (handle.generation.wrapping_add(1) & 0x7fff).max(1);
        let (mount, node, orphan) = (handle.mount, handle.node, handle.orphan);
        let scan = (handle.dirty && handle.path_len > 0 && orphan == 0)
            .then_some((handle.path, handle.path_len));
        if orphan != 0 && !handles_on(&state, mount, &node, orphan).contains(&true) {
            let _ = with_handle_fs(&mut state, mount, |fs| fs.release(&node));
        }
        scan
    };
    if let Some((buffer, length)) = scan_path
        && let Ok(path) = core::str::from_utf8(&buffer[..length as usize])
    {
        crate::antivirus::on_modified(path);
    }
    Ok(())
}

fn node_metadata(node: &Node) -> Metadata {
    let kind = if node.is_directory() {
        0o040000
    } else {
        0o100000
    };
    let permissions = match (node.is_directory(), node.read_only()) {
        (true, false) => 0o755,
        (true, true) => 0o555,
        (false, false) => 0o644,
        (false, true) => 0o444,
    };
    Metadata {
        inode: node.first_cluster as u64 | (node.index as u64) << 32 | 1 << 62,
        mode: kind | permissions,
        size: node.size as u64,
        modified: fatfs::fat_to_unix(node.date, node.time),
    }
}

pub fn metadata(mount: usize, rest: &str) -> Result<Metadata, VfsError> {
    if mount == MEDIA_ROOT {
        return Ok(Metadata {
            inode: 0x7000,
            mode: 0o040755,
            size: 0,
            modified: 0,
        });
    }
    with_fs(mount, |fs| fs.resolve(rest.as_bytes())).map(|node| node_metadata(&node))
}

pub fn descriptor_metadata(descriptor: u32) -> Result<Metadata, VfsError> {
    let mut state = STATE.lock();
    let handle = lookup(&mut state, descriptor)?;
    Ok(node_metadata(&handle.node))
}

pub fn descriptor_path(descriptor: u32) -> Option<([u8; PATH_BYTES], usize)> {
    let mut state = STATE.lock();
    let handle = lookup(&mut state, descriptor).ok()?;
    let mut buffer = [0u8; PATH_BYTES];
    if handle.media_root {
        buffer[..6].copy_from_slice(b"/media");
        return Some((buffer, 6));
    }
    let length = handle.path_len as usize;
    buffer[..length].copy_from_slice(&handle.path[..length]);
    Some((buffer, length))
}

pub fn create_directory(mount: usize, rest: &str) -> Result<(), VfsError> {
    if mount == MEDIA_ROOT {
        return Err(VfsError::PermissionDenied);
    }
    if kept_for_linux(mount, rest) {
        return Err(VfsError::PermissionDenied);
    }
    with_fs(mount, |fs| {
        let (parent, name) = fs.resolve_parent(rest.as_bytes())?;
        fs.create_dir(parent.as_dir(), name).map(|_| ())
    })
}

pub fn remove(mount: usize, rest: &str, directory: bool) -> Result<(), VfsError> {
    if mount == MEDIA_ROOT {
        return Err(VfsError::PermissionDenied);
    }
    if kept_for_linux(mount, rest) {
        return Err(VfsError::PermissionDenied);
    }
    let mut state = STATE.lock();
    let node = with_handle_fs(&mut state, mount, |fs| {
        let node = fs.resolve(rest.as_bytes())?;
        if node.is_directory() != directory {
            return Err(if directory {
                FsError::NotDirectory
            } else {
                FsError::IsDirectory
            });
        }
        if node.dir == 0 && node.index == 0 && node.first_index == 0 && node.first_cluster == 0 {
            return Err(FsError::InvalidName); // the root itself
        }
        Ok(node)
    })?;
    // A file still open somewhere loses its name now and its data later.
    if !directory && handles_on(&state, mount, &node, 0).contains(&true) {
        return detach_open(&mut state, mount, &node);
    }
    with_handle_fs(&mut state, mount, |fs| fs.remove(&node))
}

/// Renames within one mount.
pub fn rename(
    mount: usize,
    source: &str,
    destination: &str,
    replace: bool,
) -> Result<(), VfsError> {
    if mount == MEDIA_ROOT {
        return Err(VfsError::PermissionDenied);
    }
    if kept_for_linux(mount, source) || kept_for_linux(mount, destination) {
        return Err(VfsError::PermissionDenied);
    }
    let mut state = STATE.lock();
    let (node, existing) = with_handle_fs(&mut state, mount, |fs| {
        let node = fs.resolve(source.as_bytes())?;
        Ok((node, fs.resolve(destination.as_bytes()).ok()))
    })?;
    // A file being replaced while open keeps its data for its readers.
    if replace
        && let Some(existing) = existing
        && !existing.is_directory()
        && file_key(&state, mount, &existing, 0) != file_key(&state, mount, &node, 0)
        && handles_on(&state, mount, &existing, 0).contains(&true)
    {
        detach_open(&mut state, mount, &existing)?;
    }
    let moving = handles_on(&state, mount, &node, 0);
    let moved = with_handle_fs(&mut state, mount, |fs| {
        let (parent, name) = fs.resolve_parent(destination.as_bytes())?;
        fs.rename(&node, parent.as_dir(), name, replace)
    })?;
    // Handles on the file follow it to its new directory entry.
    for (index, handle) in state.handles.iter_mut().enumerate() {
        if moving[index] {
            handle.node.dir = moved.dir;
            handle.node.index = moved.index;
            handle.node.first_index = moved.first_index;
        }
    }
    Ok(())
}

pub fn chmod(mount: usize, rest: &str, mode: u16) -> Result<(), VfsError> {
    if mount == MEDIA_ROOT {
        return Err(VfsError::PermissionDenied);
    }
    if kept_for_linux(mount, rest) {
        return Err(VfsError::PermissionDenied);
    }
    let mut state = STATE.lock();
    let node = with_handle_fs(&mut state, mount, |fs| {
        let mut node = fs.resolve(rest.as_bytes())?;
        fs.set_read_only(&mut node, mode & 0o222 == 0)?;
        Ok(node)
    })?;
    // Open handles would otherwise write the old attributes back.
    let on = handles_on(&state, mount, &node, 0);
    for (index, handle) in state.handles.iter_mut().enumerate() {
        if on[index] {
            handle.node.attributes = node.attributes;
        }
    }
    Ok(())
}

pub fn fchmod(descriptor: u32, mode: u16) -> Result<(), VfsError> {
    let mut state = STATE.lock();
    let (mut node, mount) = {
        let handle = lookup(&mut state, descriptor)?;
        (handle.node, handle.mount)
    };
    with_handle_fs(&mut state, mount, |fs| {
        fs.set_read_only(&mut node, mode & 0o222 == 0)
    })?;
    lookup(&mut state, descriptor)?.node = node;
    share(&mut state, descriptor);
    Ok(())
}

/// One mounted persistent volume, for `df`/`mount` and the Files/Settings apps.
#[derive(Clone, Copy)]
pub struct MountInfo {
    pub path: [u8; 32],
    pub path_len: usize,
    pub device: &'static str,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub fat32: bool,
    /// `vfat` or `aerfs`, as `/proc/mounts` shows it.
    pub kind: &'static str,
}

impl MountInfo {
    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("?")
    }
}

/// Human name of the device a disk is, in the usual Linux style.
pub fn device_name(disk: Disk) -> &'static str {
    match disk {
        Disk::Ahci(0) => "sda",
        Disk::Ahci(1) => "sdb",
        Disk::Ahci(_) => "sdc",
        Disk::Nvme => "nvme0n1",
        Disk::Usb => "sdu",
        Disk::Sd => "mmcblk0",
        Disk::Virtio => "vda",
        Disk::Volume(0) => "md0",
        Disk::Volume(_) => "md1",
        #[cfg(feature = "boot-test")]
        Disk::Ram => "ram0",
    }
}

/// Whether a filesystem on `disk` is mounted.
pub fn disk_mounted(disk: Disk) -> bool {
    STATE
        .lock()
        .mounts
        .iter()
        .any(|mount| mount.used && mount.disk == disk)
}

/// Details of the `index`-th mount slot (0 = /home, then media), if used.
pub fn mount_info(index: usize) -> Option<MountInfo> {
    let mut state = STATE.lock();
    let mount = state.mounts.get_mut(index)?;
    if !mount.used {
        return None;
    }
    let mut path = [0u8; 32];
    let prefix: &[u8] = match index {
        HOME_MOUNT => b"/home",
        DATA_MOUNT => STORAGE.as_bytes(),
        _ => b"/media/",
    };
    path[..prefix.len()].copy_from_slice(prefix);
    let name: &[u8] = if index == HOME_MOUNT || index == DATA_MOUNT {
        b""
    } else {
        &mount.name[..mount.name_len]
    };
    path[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
    let length = prefix.len() + name.len();
    let device = device_name(mount.disk);
    let kind = mount.fs.as_ref()?.type_name();
    let info = mount.fs.as_mut()?.info().ok()?;
    let cluster = info.bytes_per_cluster as u64;
    Some(MountInfo {
        path,
        path_len: length,
        device,
        total_bytes: info.clusters as u64 * cluster,
        free_bytes: info.free_clusters as u64 * cluster,
        fat32: info.fat32,
        kind,
    })
}

/// Safely removes a `/media/<name>` volume (nothing may be open on it). The
/// disk stays unmounted until it is unplugged.
pub fn eject(name: &str) -> Result<(), VfsError> {
    let mut state = STATE.lock();
    let Some(slot) = state.mounts[..DATA_MOUNT]
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, mount)| {
            mount.used && names_equal(&mount.name[..mount.name_len], name.as_bytes())
        })
        .map(|(index, _)| index)
    else {
        return Err(VfsError::NotFound);
    };
    let epoch = state.mounts[slot].epoch;
    if state
        .handles
        .iter()
        .any(|handle| handle.used && handle.mount == slot && handle.epoch == epoch)
    {
        return Err(VfsError::Busy);
    }
    let disk = state.mounts[slot].disk;
    state.mounts[slot] = EMPTY_MOUNT;
    if let Some(entry) = state.ejected.iter_mut().find(|entry| entry.is_none()) {
        *entry = Some(disk);
    }
    Ok(())
}

/// The disk a device name such as `sdu` or `nvme0n1` stands for.
pub fn disk_by_name(name: &str) -> Option<Disk> {
    [
        Disk::Ahci(0),
        Disk::Ahci(1),
        Disk::Ahci(2),
        Disk::Nvme,
        Disk::Usb,
        Disk::Sd,
        Disk::Virtio,
        Disk::Volume(0),
        Disk::Volume(1),
    ]
    .into_iter()
    .find(|disk| device_name(*disk) == name)
}

/// Formats a whole disk as AerFS and mounts it under `/media`. Refuses the
/// boot disk, a disk that is already mounted, and one too small to hold it.
/// Returns the mount name.
pub fn format_aerfs(disk: Disk, label: &[u8]) -> Result<([u8; NAME_BYTES], usize), VfsError> {
    if disk.sectors() < 128 {
        return Err(VfsError::NotFound);
    }
    if crate::blockdev::boot_disk() == Some(disk)
        || STATE
            .lock()
            .mounts
            .iter()
            .any(|mount| mount.used && mount.disk == disk)
    {
        return Err(VfsError::Busy);
    }
    let volume = Volume::format_aerfs(disk, 0, disk.sectors(), label).map_err(map_error)?;
    attach_media(disk, volume)
}

/// Mounts the AerFS volume that is already on `disk` under `/media`.
pub fn mount_aerfs(disk: Disk) -> Result<([u8; NAME_BYTES], usize), VfsError> {
    if STATE
        .lock()
        .mounts
        .iter()
        .any(|mount| mount.used && mount.disk == disk)
    {
        return Err(VfsError::Busy);
    }
    let volume = Volume::mount_aerfs(disk, 0, disk.sectors()).map_err(map_error)?;
    attach_media(disk, volume)
}

/// Mounts `volume` under `/media/<name>` in a free slot.
fn attach_media(disk: Disk, volume: Volume) -> Result<([u8; NAME_BYTES], usize), VfsError> {
    let label = *volume.label();
    // A volume labelled like the home volume becomes `/home` when there is none.
    if label[..9] == HOME_LABEL[..] && !STATE.lock().mounts[HOME_MOUNT].used {
        install(HOME_MOUNT, disk, b"home", volume);
        finish_home();
        let mut name = [0u8; NAME_BYTES];
        name[..4].copy_from_slice(b"home");
        return Ok((name, 4));
    }
    let (name, length) = unique_media_name(&label, disk);
    let free = STATE.lock().mounts[1..DATA_MOUNT]
        .iter()
        .position(|mount| !mount.used)
        .ok_or(VfsError::NodeLimit)?;
    install(free + 1, disk, &name[..length], volume);
    Ok((name, length))
}

/// Checks (and with `repair` fixes) the filesystem of mount slot `mount`.
pub fn fsck(mount: usize, repair: bool) -> Result<fatfs::FsckReport, VfsError> {
    with_fs(mount, |fs| fs.fsck(repair))
}

/// (total, free) bytes of a mounted volume, for the Files app / storage settings.
#[allow(dead_code)]
pub fn space(mount: usize) -> Option<(u64, u64)> {
    let mut state = STATE.lock();
    let fs = state.mounts.get_mut(mount)?.fs.as_mut()?;
    let info = fs.info().ok()?;
    let cluster = info.bytes_per_cluster as u64;
    Some((
        info.clusters as u64 * cluster,
        info.free_clusters as u64 * cluster,
    ))
}

/// (total, free) bytes of the home volume.
pub fn home_space() -> Option<(u64, u64)> {
    space(HOME_MOUNT)
}

/// B1: several handles on one file, and removing, replacing or renaming a
/// file while it is open, keep the volume consistent.
#[cfg(feature = "boot-test")]
pub fn open_files_self_test() -> (bool, bool, bool, bool) {
    use crate::vfs;
    let read_all = |path: &str, out: &mut [u8]| -> usize {
        vfs::open_file(path, false, false, false, 0, false).map_or(0, |descriptor| {
            let mut total = 0;
            while let Ok(count) = vfs::read(descriptor, &mut out[total..]) {
                if count == 0 {
                    break;
                }
                total += count;
            }
            let _ = vfs::close(descriptor);
            total
        })
    };
    let free_before = home_space().map_or(0, |(_, free)| free);
    let path = "/home/OpenTest.txt";
    let moved = "/home/OpenMoved.txt";
    let _ = vfs::remove(path, false);
    let _ = vfs::remove(moved, false);
    let mut buffer = [0u8; 64];

    // Two handles: the second's append lands after the first's write.
    let first = vfs::open_file(path, true, false, true, 0o644, true);
    let second = vfs::open_file(path, false, false, false, 0, true);
    let shared = match (first, second) {
        (Ok(a), Ok(b)) => {
            let ok = vfs::write(a, b"hello", false) == Ok(5)
                && vfs::write(b, b"world", true) == Ok(5)
                && vfs::descriptor_metadata(a).is_ok_and(|meta| meta.size == 10);
            let _ = vfs::close(a);
            let _ = vfs::close(b);
            ok && read_all(path, &mut buffer) == 10 && &buffer[..10] == b"helloworld"
        }
        _ => false,
    };

    // Removed while open: the name goes, the open handle keeps its data, a
    // new file of the same name is untouched by it.
    let orphan = vfs::open_file(path, false, false, false, 0, true);
    let detached = orphan.is_ok_and(|handle| {
        let removed = vfs::remove(path, false).is_ok() && vfs::metadata(path).is_err();
        let replaced = vfs::open_file(path, true, true, false, 0o644, true).is_ok_and(|fresh| {
            vfs::write(fresh, b"new", false) == Ok(3) && vfs::close(fresh).is_ok()
        });
        let grows = vfs::write(handle, &[b'x'; 40], true) == Ok(40);
        let mut kept = [0u8; 64];
        let readable = vfs::read_at(handle, 0, &mut kept) == Ok(50) && &kept[..10] == b"helloworld";
        let closed = vfs::close(handle).is_ok();
        removed
            && replaced
            && grows
            && readable
            && closed
            && read_all(path, &mut buffer) == 3
            && &buffer[..3] == b"new"
    });

    // Renamed while open: the handle follows; replaced while open: the old
    // data stays readable through its handle.
    let renamed = vfs::open_file(path, false, false, false, 0, true).is_ok_and(|handle| {
        let ok = vfs::rename(path, moved).is_ok()
            && vfs::write(handle, b"-more", true) == Ok(5)
            && vfs::close(handle).is_ok();
        ok && read_all(moved, &mut buffer) == 8 && &buffer[..8] == b"new-more"
    }) && vfs::open_file(path, true, true, false, 0o644, true).is_ok_and(|fresh| {
        vfs::write(fresh, b"other", false) == Ok(5) && vfs::close(fresh).is_ok()
    }) && vfs::open_file(moved, false, false, false, 0, false).is_ok_and(|reader| {
        let replaced = vfs::rename(path, moved).is_ok();
        let mut kept = [0u8; 16];
        let old = vfs::read_at(reader, 0, &mut kept) == Ok(8) && &kept[..8] == b"new-more";
        let _ = vfs::close(reader);
        replaced && old
    }) && read_all(moved, &mut buffer) == 5
        && &buffer[..5] == b"other";

    let _ = vfs::remove(path, false);
    let _ = vfs::remove(moved, false);
    let free_after = home_space().map_or(1, |(_, free)| free);
    let consistent = free_after == free_before
        && fsck(HOME_MOUNT, false)
            .is_ok_and(|report| !report.damaged() && report.orphan_clusters == 0);
    (shared, detached, renamed, consistent)
}

#[cfg(feature = "boot-test")]
/// Result of the VFS-level test of the home mount.
pub struct HomeTest {
    pub tree: bool,
    pub file_io: bool,
    pub listing: bool,
    pub rename_paths: bool,
    pub cross_mount: bool,
    pub read_only: bool,
    pub remount: bool,
    pub verified: bool,
}

#[cfg(feature = "boot-test")]
fn pattern_byte(index: usize) -> u8 {
    (index as u32)
        .wrapping_mul(40503)
        .wrapping_add(17)
        .to_le_bytes()[1]
}

/// Whether long writes and reads in `folder` move the same bytes as short
/// ones, also in a file that lies in pieces, and take few commands.
#[cfg(feature = "boot-test")]
pub fn long_runs_self_test(folder: &str) -> bool {
    use crate::vfs;
    use alloc::vec::Vec;
    const LONG: usize = 256 * 1024;
    const PIECE: usize = 12_000;
    const NAMES: [&str; 3] = ["LONG1.BIN", "LONG2.BIN", "LONG3.BIN"];
    let bytes = |seed: u32, from: usize, length: usize| -> Vec<u8> {
        (from..from + length)
            .map(|index| crate::fatfs::pattern(seed, index))
            .collect()
    };
    let commands = || {
        (0..16)
            .map(|disk| crate::block::stats(disk).writes)
            .sum::<u64>()
    };
    let path = |name: &str| alloc::format!("{folder}/{name}");
    let [Ok(pieces), Ok(between), Ok(whole)] =
        NAMES.map(|name| vfs::open_file(&path(name), true, true, false, 0o644, true))
    else {
        return false;
    };
    let mut right = true;
    // Two files that grow in turn lie in each other's gaps.
    for turn in 0..6 {
        for (file, seed) in [(pieces, 1), (between, 2)] {
            let part = bytes(seed, turn * PIECE, PIECE);
            right &= vfs::write_at(file, turn * PIECE, &part) == Ok(PIECE);
        }
    }
    right &= vfs::write_at(pieces, 700, &bytes(3, 700, LONG)) == Ok(LONG);
    let before = commands();
    right &= vfs::write_at(whole, 0, &bytes(4, 0, LONG)) == Ok(LONG);
    let used = commands() - before;
    let holds = |file: u32, seed: u32, from: usize, length: usize| {
        let wanted = bytes(seed, from, length);
        let mut long = alloc::vec![0u8; length];
        let mut short = [0u8; 1000];
        vfs::read_at(file, from, &mut long) == Ok(length)
            && long == wanted
            && wanted
                .chunks(short.len())
                .zip((from..).step_by(short.len()))
                .all(|(part, at)| {
                    vfs::read_at(file, at, &mut short[..part.len()]) == Ok(part.len())
                        && short[..part.len()] == *part
                })
    };
    right &= holds(pieces, 1, 0, 700)
        && holds(pieces, 3, 700, LONG)
        && holds(between, 2, 0, 6 * PIECE)
        && holds(whole, 4, 0, LONG);
    for (file, name) in [pieces, between, whole].into_iter().zip(NAMES) {
        right &= vfs::close(file).is_ok() && vfs::remove(&path(name), false).is_ok();
    }
    let verified = right && used <= 24;
    crate::serial::format(format_args!(
        "AEROS_LONG_RUNS folder={folder} right={right} commands={used} verified={verified}\n"
    ));
    verified
}

#[cfg(feature = "boot-test")]
/// Drives the mount only through the public `vfs` API, the way programs do:
/// nested folders, a multi-cluster file with a long name, listing, renames
/// (within the mount and across to the RAM tree), read-only files, delete,
/// then unmount + mount again from the disk and read the data back.
pub fn self_test() -> HomeTest {
    use crate::vfs;
    let mut report = HomeTest {
        tree: false,
        file_io: false,
        listing: false,
        rename_paths: false,
        cross_mount: false,
        read_only: false,
        remount: false,
        verified: false,
    };
    let folder = "/home/Documents/Test Folder";
    report.tree = vfs::create_directory(folder, 0o755).is_ok()
        && vfs::create_directory(folder, 0o755) == Err(VfsError::Exists)
        && vfs::metadata(folder).is_ok_and(|m| m.mode & 0o170000 == 0o040000);

    let file = "/home/Documents/Test Folder/hello, world & friends.txt";
    let length = 90_000usize;
    let mut written = false;
    if let Ok(descriptor) = vfs::open_file(file, true, true, false, 0o644, true) {
        let mut chunk = [0u8; 700];
        let mut done = 0;
        written = true;
        while done < length {
            let count = (length - done).min(chunk.len());
            for (offset, byte) in chunk[..count].iter_mut().enumerate() {
                *byte = pattern_byte(done + offset);
            }
            written &= vfs::write(descriptor, &chunk[..count], false) == Ok(count);
            done += count;
        }
        written &= vfs::close(descriptor).is_ok();
    }
    let mut read_back = false;
    if let Ok(descriptor) = vfs::open_file(file, false, false, false, 0, false) {
        let mut chunk = [0u8; 999];
        let mut done = 0;
        read_back = true;
        while let Ok(count) = vfs::read(descriptor, &mut chunk) {
            if count == 0 {
                break;
            }
            read_back &= chunk[..count]
                .iter()
                .enumerate()
                .all(|(offset, byte)| *byte == pattern_byte(done + offset));
            done += count;
        }
        read_back &= done == length;
        // Seek + positioned read.
        let mut probe = [0u8; 8];
        read_back &= vfs::seek(descriptor, 12_345, 0) == Ok(12_345)
            && vfs::read(descriptor, &mut probe) == Ok(8)
            && probe
                .iter()
                .enumerate()
                .all(|(i, b)| *b == pattern_byte(12_345 + i));
        let _ = vfs::close(descriptor);
    }
    report.file_io = written
        && read_back
        && vfs::metadata(file).is_ok_and(|m| {
            m.size == length as u64 && m.mode & 0o170000 == 0o100000 && m.modified > 1_700_000_000
        });

    // Directory listing shows the long name intact.
    let mut found = false;
    if let Ok(descriptor) = vfs::open_directory(folder) {
        while let Ok(Some(entry)) = vfs::next_directory_entry(descriptor) {
            if &entry.name[..entry.name_len as usize] == b"hello, world & friends.txt" {
                found = entry.kind == 8;
            }
        }
        let _ = vfs::close(descriptor);
    }
    report.listing = found;

    // Rename within the mount (to another folder), then across to /tmp and back.
    let moved = "/home/Notes/Moved Note.txt";
    report.rename_paths = vfs::rename(file, moved).is_ok()
        && matches!(vfs::metadata(file), Err(VfsError::NotFound))
        && vfs::metadata(moved).is_ok_and(|m| m.size == length as u64);
    // Across mounts: a small file (the RAM tree holds 4 KiB files) goes to
    // /tmp and back.
    let small = "/home/Notes/Small Note.txt";
    let scratch = "/tmp/from-home.txt";
    let mut cross = false;
    if let Ok(descriptor) = vfs::open_file(small, true, true, false, 0o644, true) {
        cross = vfs::write(descriptor, &[0x5a; 3000], false) == Ok(3000);
        cross &= vfs::close(descriptor).is_ok();
    }
    report.cross_mount = cross
        && vfs::rename(small, scratch).is_ok()
        && vfs::metadata(scratch).is_ok_and(|m| m.size == 3000)
        && matches!(vfs::metadata(small), Err(VfsError::NotFound))
        && vfs::rename(scratch, "/home/Notes/Back Home.txt").is_ok()
        && vfs::metadata("/home/Notes/Back Home.txt").is_ok_and(|m| m.size == 3000)
        && vfs::remove("/home/Notes/Back Home.txt", false).is_ok();

    // Read-only files refuse writes.
    let target = moved;
    let locked = vfs::chmod(target, 0o444).is_ok()
        && vfs::open_file(target, false, false, false, 0, true) == Err(VfsError::PermissionDenied)
        && vfs::chmod(target, 0o644).is_ok()
        && vfs::open_file(target, false, false, false, 0, true)
            .is_ok_and(|d| vfs::close(d).is_ok());
    report.read_only = locked;

    // Persistence: unmount, mount again from the disk, read it all back.
    unmount(HOME_MOUNT);
    let again = initialize();
    let mut survived = again.verified && !again.formatted;
    if survived {
        survived &= vfs::metadata(target).is_ok_and(|m| m.size == length as u64);
        if let Ok(descriptor) = vfs::open_file(target, false, false, false, 0, false) {
            let mut chunk = [0u8; 1000];
            let mut done = 0;
            while let Ok(count) = vfs::read(descriptor, &mut chunk) {
                if count == 0 {
                    break;
                }
                survived &= chunk[..count]
                    .iter()
                    .enumerate()
                    .all(|(offset, byte)| *byte == pattern_byte(done + offset));
                done += count;
            }
            survived &= done == length;
            let _ = vfs::close(descriptor);
        } else {
            survived = false;
        }
    }
    report.remount = survived;

    // Clean up.
    let cleaned = vfs::remove(target, false).is_ok()
        && vfs::remove(folder, true).is_ok()
        && matches!(
            vfs::open_directory("/home/Documents/Test Folder"),
            Err(VfsError::NotFound)
        );
    report.verified = report.tree
        && report.file_io
        && report.listing
        && report.rename_paths
        && report.cross_mount
        && report.read_only
        && report.remount
        && cleaned;
    report
}

#[cfg(feature = "boot-test")]
pub struct MediaTest {
    pub mounted: bool,
    pub listed: bool,
    pub data: bool,
    pub write: bool,
    pub verified: bool,
}

/// The USB disk left behind by the filesystem self-test (an MBR + FAT16
/// volume labelled AEROSTEST holding a 70000-byte pattern file) must appear
/// under /media, be readable and writable through the normal VFS calls.
#[cfg(feature = "boot-test")]
pub fn media_self_test() -> MediaTest {
    use crate::vfs;
    let mut report = MediaTest {
        mounted: false,
        listed: false,
        data: false,
        write: false,
        verified: false,
    };
    scan_media();
    report.mounted = route("/media/aerostest").is_some();
    if let Ok(descriptor) = vfs::open_directory("/media") {
        while let Ok(Some(entry)) = vfs::next_directory_entry(descriptor) {
            if &entry.name[..entry.name_len as usize] == b"aerostest" {
                report.listed = entry.kind == 4;
            }
        }
        let _ = vfs::close(descriptor);
    }
    let file = "/media/AEROSTEST/Persisted Folder/remember me please.dat";
    if let Ok(descriptor) = vfs::open_file(file, false, false, false, 0, false) {
        let mut chunk = [0u8; 1000];
        let mut done = 0usize;
        let mut good = true;
        while let Ok(count) = vfs::read(descriptor, &mut chunk) {
            if count == 0 {
                break;
            }
            good &= chunk[..count]
                .iter()
                .enumerate()
                .all(|(offset, byte)| *byte == crate::fatfs::pattern(5, done + offset));
            done += count;
        }
        report.data = good && done == 70_000;
        let _ = vfs::close(descriptor);
    }
    let created = "/media/aerostest/Written From AerOS.txt";
    if let Ok(descriptor) = vfs::open_file(created, true, true, false, 0o644, true) {
        let wrote = vfs::write(descriptor, &[0x41; 5000], false) == Ok(5000);
        let _ = vfs::close(descriptor);
        report.write = wrote
            && vfs::metadata(created).is_ok_and(|m| m.size == 5000)
            && vfs::remove(created, false).is_ok();
    }
    report.verified = report.mounted && report.listed && report.data && report.write;
    report
}
