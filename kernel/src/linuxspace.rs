//! More room for Linux's apps: files on the data partition the user chose
//! (`/storage/LINUX01.IMG`, `LINUX02.IMG`, ...), joined to the end of the
//! disk Linux sees. Linux grows its app area over them, so giving it more
//! is one more file and nothing has to move.
//!
//! A file only counts when its first sector names the app area it was made
//! for, its turn, and where in the area it goes on; the app area would be
//! scrambled otherwise. `datafs` keeps every program away from the files.

use crate::fatfs::FsError;
use crate::sync::TicketLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"AERLNX01";
/// Sectors before a file's part of the disk.
const HEADER_SECTORS: u64 = 2048;
pub const PIECES: u32 = 16;
/// Runs of sectors one file may lie in.
const FILE_RUNS: usize = 64;

/// Sectors of the Linux disk and where they are on the boot disk.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Run {
    from: u64,
    lba: u64,
    sectors: u64,
}

/// The first sector of the Linux disk that is in a file; `u64::MAX`: none is.
static FIRST: AtomicU64 = AtomicU64::new(u64::MAX);
static RUNS: TicketLock<Vec<Run>> = TicketLock::new(Vec::new());

/// What the ext4 superblock of the app area says.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Area {
    uuid: [u8; 16],
    sectors: u64,
}

fn number<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn area(superblock: &[u8; 512]) -> Option<Area> {
    if number(superblock, 56)? != [0x53, 0xef] {
        return None;
    }
    let low = u32::from_le_bytes(number(superblock, 4)?);
    let shift = u32::from_le_bytes(number(superblock, 24)?);
    let wide = u32::from_le_bytes(number(superblock, 96)?) & 0x80 != 0;
    let high = if wide {
        u32::from_le_bytes(number(superblock, 336)?)
    } else {
        0
    };
    if shift > 6 {
        return None;
    }
    let blocks = u64::from(high) << 32 | u64::from(low);
    Some(Area {
        uuid: number(superblock, 104)?,
        sectors: blocks.checked_mul(2 << shift)?,
    })
}

/// The sectors a file adds, from its first one: `None` unless it is the
/// `turn`th file of the area `uuid` and goes on after `after` sectors of it.
fn piece(
    header: &[u8; 512],
    uuid: &[u8; 16],
    turn: u32,
    after: u64,
    file_bytes: u64,
) -> Option<u64> {
    if &number::<8>(header, 0)? != MAGIC
        || &number::<16>(header, 8)? != uuid
        || u32::from_le_bytes(number(header, 24)?) != turn
        || u64::from_le_bytes(number(header, 32)?) != after
    {
        return None;
    }
    let sectors = u64::from_le_bytes(number(header, 40)?);
    let end = sectors.checked_add(HEADER_SECTORS)?.checked_mul(512)?;
    (sectors != 0 && sectors.is_multiple_of(8) && end <= file_bytes).then_some(sectors)
}

/// Adds the file's runs without its header to `out`, from sector `from` of
/// the Linux disk. False when they hold fewer than `sectors`.
fn join(out: &mut Vec<Run>, file: &[(u64, u64)], mut from: u64, sectors: u64) -> bool {
    let (mut skip, mut left) = (HEADER_SECTORS, sectors);
    for &(lba, length) in file {
        let skipped = skip.min(length);
        skip -= skipped;
        let taken = (length - skipped).min(left);
        if taken != 0 {
            let Some(lba) = lba.checked_add(skipped) else {
                return false;
            };
            out.push(Run {
                from,
                lba,
                sectors: taken,
            });
            from += taken;
            left -= taken;
        }
    }
    left == 0
}

fn find(runs: &[Run], sector: u64, sectors: u32) -> Option<(u64, u32)> {
    let run = runs
        .iter()
        .find(|run| sector >= run.from && sector - run.from < run.sectors)?;
    let into = sector - run.from;
    let here = (run.sectors - into).min(u64::from(sectors)) as u32;
    Some((run.lba + into, here))
}

/// Where part of a request lies.
pub enum Place {
    /// The Linux disk itself.
    Own,
    /// That sector of the boot disk.
    File(u64),
}

/// Where the request's first sectors lie, and how many of them lie there in
/// one go. `None` past the end.
pub fn locate(sector: u64, sectors: u32) -> Option<(Place, u32)> {
    let first = FIRST.load(Ordering::Acquire);
    if sector < first {
        return Some((Place::Own, (first - sector).min(u64::from(sectors)) as u32));
    }
    find(&RUNS.lock(), sector, sectors).map(|(lba, here)| (Place::File(lba), here))
}

/// The name of the `turn`th file, from 1.
fn name_of(turn: u32) -> [u8; 11] {
    let mut name = *b"LINUX00.IMG";
    name[5] += (turn / 10 % 10) as u8;
    name[6] += (turn % 10) as u8;
    name
}

/// Whether `rest` (a path inside `/storage`) is a name kept for these files.
pub fn is_reserved(rest: &str) -> bool {
    // `..` counts too: the path comes as the program wrote it.
    let (mut depth, mut name) = (0usize, "");
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => depth = depth.saturating_sub(1),
            part => {
                if depth == 0 {
                    name = part;
                }
                depth += 1;
            }
        }
    }
    let name = name.trim_end_matches(['.', ' ']).as_bytes();
    depth == 1
        && name.len() == 11
        && name[..5].eq_ignore_ascii_case(b"LINUX")
        && name[5..7].iter().all(u8::is_ascii_digit)
        && name[7..].eq_ignore_ascii_case(b".IMG")
}

/// Joins the files to a Linux disk of `own` sectors whose app area has the
/// superblock sector `superblock` and starts at sector `start`. Returns the
/// sectors they add.
pub fn attach(own: u64, start: u64, superblock: &[u8; 512]) -> u64 {
    FIRST.store(u64::MAX, Ordering::Release);
    let Some(area) = area(superblock) else {
        return 0;
    };
    let mut runs = Vec::new();
    let mut end = own;
    let mut files = 0;
    let mut refused = false;
    for turn in 1..=PIECES {
        let mut file = [(0, 0); FILE_RUNS];
        let (bytes, count) = match crate::datafs::data_file_runs(&name_of(turn), &mut file) {
            Ok(found) => found,
            Err(FsError::NotFound) => break,
            Err(_) => {
                refused = true;
                break;
            }
        };
        let file = file.get(..count).unwrap_or(&[]);
        let mut header = [0u8; 512];
        let joined = file
            .first()
            .filter(|run| crate::blockdev::read_sector(run.0, &mut header))
            .and_then(|_| piece(&header, &area.uuid, turn, end - start, bytes))
            .filter(|&sectors| join(&mut runs, file, end, sectors));
        let Some(sectors) = joined else {
            refused = true;
            runs.retain(|run| run.from < end);
            break;
        };
        end += sectors;
        files = turn;
    }
    let short = area.sectors > end - start;
    crate::serial::format(format_args!(
        "AEROS_LINUX_SPACE own_mib={} files={files} runs={} added_mib={} area_mib={} refused={refused} short={short}\n",
        (own - start) / 2048,
        runs.len(),
        (end - own) / 2048,
        area.sectors / 2048,
    ));
    if short || refused {
        crate::notify::push(
            1,
            "Linux apps",
            "A LINUX file on the data drive is missing or damaged. Nothing was deleted.",
        );
    }
    if files != 0 {
        *RUNS.lock() = runs;
        FIRST.store(own, Ordering::Release);
    }
    end - own
}

#[cfg(feature = "boot-test")]
fn header_for(uuid: &[u8; 16], turn: u32, after: u64, sectors: u64) -> [u8; 512] {
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(MAGIC);
    header[8..24].copy_from_slice(uuid);
    header[24..28].copy_from_slice(&turn.to_le_bytes());
    header[32..40].copy_from_slice(&after.to_le_bytes());
    header[40..48].copy_from_slice(&sectors.to_le_bytes());
    header
}

/// Only the right file joins, every sector is found where it lies, and the
/// names are kept from programs. The caller has `/storage` mounted.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    use crate::vfs;
    let uuid = [7; 16];
    let bytes = (HEADER_SECTORS + 800) * 512;
    let good = header_for(&uuid, 2, 4096, 800);
    let header = piece(&good, &uuid, 2, 4096, bytes) == Some(800)
        && piece(&good, &[8; 16], 2, 4096, bytes).is_none()
        && piece(&good, &uuid, 1, 4096, bytes).is_none()
        && piece(&good, &uuid, 2, 4088, bytes).is_none()
        && piece(&good, &uuid, 2, 4096, bytes - 1).is_none()
        && piece(
            &header_for(&uuid, 2, 4096, u64::MAX - 7),
            &uuid,
            2,
            4096,
            bytes,
        )
        .is_none();

    let mut runs = Vec::new();
    // The header ends inside the second run.
    let file = [(10_000, 2000), (50_000, 100), (70_000, 748)];
    let joined = join(&mut runs, &file, 1000, 800)
        && !join(&mut Vec::new(), &file, 1000, 801)
        && runs.iter().map(|run| run.sectors).sum::<u64>() == 800;
    let map = joined
        && find(&runs, 1000, 8) == Some((50_048, 8))
        && find(&runs, 1050, 8) == Some((50_098, 2))
        && find(&runs, 1052, 9000) == Some((70_000, 748))
        && find(&runs, 1800, 1).is_none()
        && find(&runs, 999, 1).is_none();

    // Where the volume says a file lies is where its bytes are.
    let mut place = [(0, 0); 4];
    let text = [0x5a; 1500];
    let wrote =
        vfs::open_file("/storage/place.bin", true, true, true, 0o644, true).is_ok_and(|file| {
            let written = vfs::write(file, &text, false) == Ok(text.len());
            vfs::close(file).is_ok() && written
        });
    let mut sector = [0u8; 512];
    let on_disk = wrote
        && crate::datafs::data_file_runs(b"PLACE.BIN", &mut place).is_ok_and(|(bytes, count)| {
            bytes == 1500
                && count >= 1
                && crate::fatfs::read_sector_raw(crate::block::Disk::Ram, place[0].0, &mut sector)
                && sector == [0x5a; 512]
        });

    let refused = |path: &str| {
        vfs::open_file(path, false, true, false, 0o644, true).is_err()
            && vfs::open_file(path, false, false, false, 0, false).is_err()
            && vfs::rename("/storage/place.bin", path).is_err()
    };
    let kept = refused("/storage/LINUX01.IMG")
        && refused("/storage/linux07.img")
        && refused("/storage/folder/../LINUX01.IMG")
        && is_reserved("/a/b/../.././linux01.IMG")
        && !is_reserved("/LINUX1.IMG")
        && !is_reserved("/folder/LINUX01.IMG")
        && vfs::metadata("/storage/place.bin").is_ok();
    let verified = header && map && on_disk && kept;
    crate::serial::format(format_args!(
        "AEROS_LINUX_SPACE_TEST header={header} map={map} on_disk={on_disk} kept={kept} verified={verified}\n"
    ));
    verified
}

/// Broken first sectors: none is taken for a file of the area, none panics.
pub fn fuzz(header: &[u8; 512]) -> bool {
    let _ = area(header);
    piece(header, &[7; 16], 2, 4096, 1 << 32).is_none_or(|sectors| {
        header.starts_with(MAGIC) && sectors <= (1 << 32) / 512 - HEADER_SECTORS
    })
}
