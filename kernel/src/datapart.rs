//! The AerOS data partition, mounted at `/storage`: a FAT partition on the
//! boot disk that the user picked in Settings. It is trusted only by its GPT
//! unique partition GUID, recorded in `DATAPART.DAT` on the boot partition
//! when the user picks it; its label is shown, never trusted (rule 5).

use crate::block::Disk;
use crate::sync::TicketLock;

const APPROVAL_FILE: &[u8; 11] = b"DATAPARTDAT";
const MAGIC: &[u8; 8] = b"AERODP01";
const APPROVAL_BYTES: usize = 24;
/// GPT "Microsoft basic data", the type Windows gives a FAT partition.
const BASIC_DATA: [u8; 16] = [
    0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7,
];
/// Partitions under 1 GiB are not offered.
const MIN_SECTORS: u64 = 2 * 1024 * 1024;
pub const MAX_CANDIDATES: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub guid: [u8; 16],
    pub first_lba: u64,
    pub sectors: u64,
    pub label: [u8; 11],
}

impl Candidate {
    pub fn bytes(&self) -> u64 {
        self.sectors.saturating_mul(512)
    }

    /// The volume label for display, or "Data" when it has none.
    pub fn label_str(&self) -> &str {
        let text = core::str::from_utf8(&self.label).unwrap_or("").trim_end();
        if text.is_empty() || text == "NO NAME" {
            "Data"
        } else {
            text
        }
    }
}

struct State {
    disk: Option<Disk>,
    candidates: [Option<Candidate>; MAX_CANDIDATES],
    approved: Option<[u8; 16]>,
}

static STATE: TicketLock<State> = TicketLock::new(State {
    disk: None,
    candidates: [None; MAX_CANDIDATES],
    approved: None,
});

/// What Settings shows.
#[derive(Clone, Copy)]
pub enum Status {
    /// No FAT data partition on this disk.
    None,
    /// A partition the user has not chosen yet.
    Offer(Candidate),
    /// Mounted at /storage.
    Mounted(Candidate),
    /// Chosen before, but no longer on the disk or no longer FAT.
    Missing,
}

fn le16(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..at + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u64)
}

fn le32(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
}

/// The label and size (sectors) of the FAT volume whose boot sector is
/// `first`; `None` unless it is a FAT boot sector.
pub(crate) fn fat_volume(first: &[u8; 512]) -> Option<([u8; 11], u64)> {
    if !crate::datafs::is_boot_sector(first) {
        return None;
    }
    let total = match le16(first, 19) {
        0 => le32(first, 32),
        small => small,
    };
    // FAT16 keeps the label at 43, FAT32 (no 16-bit FAT size) at 71.
    let at = if le16(first, 22) != 0 { 43 } else { 71 };
    let mut label = [0u8; 11];
    label.copy_from_slice(first.get(at..at + 11)?);
    if label.iter().any(|byte| !(0x20..0x7f).contains(byte)) {
        label = [b' '; 11];
    }
    Some((label, total))
}

/// FAT data partitions on `disk`: basic-data GPT entries other than the boot
/// partition, at least `min_sectors` long, holding a FAT volume that fits
/// inside the partition.
pub fn candidates_on(
    disk: Disk,
    boot_start: Option<u64>,
    min_sectors: u64,
) -> [Option<Candidate>; MAX_CANDIDATES] {
    let mut out = [None; MAX_CANDIDATES];
    let report = crate::partition::inspect_gpt_with(disk.sectors(), |lba, sector| {
        crate::fatfs::read_sector_raw(disk, lba, sector)
    });
    if !report.verified {
        return out;
    }
    let mut count = 0;
    for part in report.entries() {
        if count == MAX_CANDIDATES {
            break;
        }
        if part.type_guid != BASIC_DATA
            || Some(part.first_lba) == boot_start
            || part.sectors < min_sectors
        {
            continue;
        }
        let mut first = [0u8; 512];
        if !crate::fatfs::read_sector_raw(disk, part.first_lba, &mut first) {
            continue;
        }
        let Some((label, total)) = fat_volume(&first) else {
            continue;
        };
        if total == 0 || total > part.sectors {
            continue;
        }
        out[count] = Some(Candidate {
            guid: part.unique_guid,
            first_lba: part.first_lba,
            sectors: part.sectors,
            label,
        });
        count += 1;
    }
    out
}

fn read_approval() -> Option<[u8; 16]> {
    let mut buffer = [0u8; 64];
    let length = crate::fat::read_root_file(APPROVAL_FILE, &mut buffer)?;
    if length != APPROVAL_BYTES || buffer[..8] != MAGIC[..] {
        return None;
    }
    let mut guid = [0u8; 16];
    guid.copy_from_slice(&buffer[8..APPROVAL_BYTES]);
    Some(guid)
}

/// The candidate the user chose, if it is still on the disk.
fn chosen(
    candidates: &[Option<Candidate>; MAX_CANDIDATES],
    approved: Option<[u8; 16]>,
) -> Option<Candidate> {
    let approved = approved?;
    candidates
        .iter()
        .flatten()
        .find(|candidate| candidate.guid == approved)
        .copied()
}

/// Finds the data partitions on the boot disk and mounts the one the user
/// chose. Runs once at boot, after the home volume.
pub fn initialize() {
    let Some(disk) = crate::blockdev::boot_disk() else {
        return;
    };
    let candidates = candidates_on(disk, crate::uefi::boot_partition_start(), MIN_SECTORS);
    let approved = read_approval();
    let mounted = chosen(&candidates, approved)
        .is_some_and(|choice| crate::datafs::mount_data(disk, choice.first_lba).is_ok());
    {
        let mut state = STATE.lock();
        state.disk = Some(disk);
        state.candidates = candidates;
        state.approved = approved;
    }
    crate::serial::format(format_args!(
        "AEROS_DATAPART candidates={} chosen={} mounted={}\n",
        candidates.iter().flatten().count(),
        approved.is_some(),
        mounted
    ));
}

pub fn status() -> Status {
    let state = STATE.lock();
    if let Some(choice) = chosen(&state.candidates, state.approved) {
        return if crate::datafs::data_mounted() {
            Status::Mounted(choice)
        } else {
            Status::Missing
        };
    }
    if state.approved.is_some() {
        return Status::Missing;
    }
    state
        .candidates
        .iter()
        .flatten()
        .next()
        .map_or(Status::None, |candidate| Status::Offer(*candidate))
}

/// The user chose `candidate` in Settings: remember its GUID, then mount it.
pub fn choose(candidate: &Candidate) -> Result<(), &'static str> {
    let disk = {
        let state = STATE.lock();
        if !state.candidates.contains(&Some(*candidate)) {
            return Err("That partition is no longer on this disk.");
        }
        state.disk.ok_or("No disk.")?
    };
    let mut record = [0u8; APPROVAL_BYTES];
    record[..8].copy_from_slice(MAGIC);
    record[8..].copy_from_slice(&candidate.guid);
    if !crate::fat::write_root_file(APPROVAL_FILE, &record)
        || read_approval() != Some(candidate.guid)
    {
        return Err("Couldn't save the choice. The AerOS partition may be full.");
    }
    STATE.lock().approved = Some(candidate.guid);
    crate::datafs::mount_data(disk, candidate.first_lba).map_err(
        |_| "The partition couldn't be opened. Check it in Windows (Properties > Tools > Check).",
    )
}

/// The user stopped using the data partition: unmount it and forget the
/// choice. Its files stay on the partition.
pub fn stop() -> Result<(), &'static str> {
    crate::datafs::unmount_data().map_err(|_| "Close the files open on it first.")?;
    let _ = crate::fat::delete_root_file(APPROVAL_FILE);
    STATE.lock().approved = None;
    Ok(())
}

/// Builds a GPT disk on the RAM disk (partition 1: FAT `label`, `guid`;
/// partition 2: basic data with no FAT volume).
#[cfg(feature = "boot-test")]
fn build_test_disk(guid: [u8; 16], label: &[u8]) -> Option<(u64, u64)> {
    const FIRST: u64 = 2048;
    const SECTORS: u64 = 8192;
    let disk_sectors = crate::blockdev::RAM_DISK_SECTORS;
    let entries_lba = 2u64;
    let mut entries = [0u8; 128 * 4];
    let mut put = |index: usize, unique: [u8; 16], first: u64, last: u64| {
        let entry = &mut entries[index * 128..(index + 1) * 128];
        entry[..16].copy_from_slice(&BASIC_DATA);
        entry[16..32].copy_from_slice(&unique);
        entry[32..40].copy_from_slice(&first.to_le_bytes());
        entry[40..48].copy_from_slice(&last.to_le_bytes());
    };
    put(0, guid, FIRST, FIRST + SECTORS - 1);
    put(1, [0x5a; 16], FIRST + SECTORS, FIRST + SECTORS + 2047);
    let entries_crc = !crate::crc32::update(u32::MAX, &entries);
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(disk_sectors - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(disk_sectors - 34).to_le_bytes());
    header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    header[80..84].copy_from_slice(&4u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = !crate::crc32::update(u32::MAX, &header[..92]);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    let mut ok = crate::block::write(Disk::Ram, 1, 1, &header);
    ok &= crate::block::write(Disk::Ram, entries_lba, 1, &entries[..512]);
    ok &= crate::block::write(Disk::Ram, FIRST + SECTORS, 1, &[0u8; 512]);
    ok &= crate::fatfs::Fs::format(Disk::Ram, FIRST, SECTORS, label).is_ok();
    ok.then_some((FIRST, SECTORS))
}

/// AEROS_DATAPART_TRUST: a FAT partition is offered but not mounted until
/// chosen; only the chosen GUID mounts, whatever the labels say; a
/// basic-data partition without FAT is never offered.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let guid = [0x11; 16];
    let Some((first, _)) = build_test_disk(guid, b"AEROSHOME") else {
        crate::serial::line("AEROS_DATAPART_TRUST built=false verified=false");
        return false;
    };
    let found = candidates_on(Disk::Ram, None, 1);
    let offered = found.iter().flatten().count() == 1
        && found[0].is_some_and(|c| c.guid == guid && c.first_lba == first);
    let unchosen = chosen(&found, None).is_none();
    let other_guid = chosen(&found, Some([0x22; 16])).is_none();
    let picked = chosen(&found, Some(guid)).is_some_and(|c| c.first_lba == first);
    let not_fat = chosen(&found, Some([0x5a; 16])).is_none();
    let boot_skipped = candidates_on(Disk::Ram, Some(first), 1)
        .iter()
        .all(Option::is_none);
    let mounted = !crate::datafs::data_mounted() && storage_round_trip(first);
    let verified =
        offered && unchosen && other_guid && picked && not_fat && boot_skipped && mounted;
    crate::serial::format(format_args!(
        "AEROS_DATAPART_TRUST offered={offered} unchosen_unmounted={unchosen} other_guid_refused={other_guid} chosen_found={picked} non_fat_refused={not_fat} boot_skipped={boot_skipped} storage_works={mounted} verified={verified}\n"
    ));
    verified
}

/// Mounts the test volume at /storage, writes and reads a file through the
/// VFS, and unmounts it again.
#[cfg(feature = "boot-test")]
fn storage_round_trip(first: u64) -> bool {
    use crate::vfs;
    const PATH: &str = "/storage/probe.txt";
    const TEXT: &[u8] = b"AerOS data partition";
    if crate::datafs::mount_data(Disk::Ram, first).is_err() {
        return false;
    }
    let listed = crate::datafs::mount_info(crate::datafs::MOUNT_SLOTS - 1)
        .is_some_and(|mount| mount.path() == crate::datafs::STORAGE);
    let wrote = vfs::open_file(PATH, true, true, true, 0o644, true).is_ok_and(|handle| {
        let ok = vfs::write(handle, TEXT, false) == Ok(TEXT.len());
        vfs::close(handle).is_ok() && ok
    });
    let mut back = [0u8; 32];
    let read = vfs::open_file(PATH, false, false, false, 0, false).is_ok_and(|handle| {
        let count = vfs::read(handle, &mut back).unwrap_or(0);
        vfs::close(handle).is_ok() && back.get(..count) == Some(TEXT)
    });
    let space = crate::linuxspace::self_test();
    let unmounted = crate::datafs::unmount_data().is_ok()
        && crate::datafs::route(PATH).is_none()
        && !crate::datafs::data_mounted();
    listed && wrote && read && space && unmounted
}
