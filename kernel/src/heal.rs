//! Self-healing system files. The boot partition keeps a known-good copy of
//! each system file in `/HEAL` with a SHA-256 manifest. At boot a spare
//! processor hashes the files (reads only); the desktop loop then does any
//! copying a few chunks per frame, on the same thread as every other write
//! to the boot partition. A damaged or missing file is put back from its
//! copy and verified. A new boot image means an update, so the copies and
//! manifest are taken again from the files as they are then.
//! User data (HOME, ROOTFS, settings, logs) is never touched.
//! Settings > Power can turn it off: `HEALOFF.TXT` at the partition root
//! marks it off and `/HEAL` is deleted to give the space back.

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use crate::auth::Sha256;
use crate::fatfs::{Fs, Node};
use crate::sync::TicketLock;

/// Smallest first: when the partition is short of room the big ones go
/// without a copy.
const FILES: [&[u8]; 6] = [
    b"MT7961P.BIN",
    b"MT7961B.BIN",
    b"MT7961R.BIN",
    b"FIRMWARE.PAK",
    b"VMLINUZ",
    b"INITRD",
];
/// Free space the copies always leave on the boot partition.
#[cfg_attr(feature = "boot-test", allow(dead_code))]
const RESERVE: u64 = 32 << 20;
const DIRECTORY: &[u8] = b"HEAL";
const MANIFEST: &[u8] = b"HEAL.DAT";
const OFF_FLAG: &[u8] = b"HEALOFF.TXT";
const OFF_FLAG_83: &[u8; 11] = b"HEALOFF TXT";
const MAGIC: &[u8; 4] = b"AHL1";
const ENTRY: usize = 1 + 8 + 32;
const HEADER: usize = 4 + 32 + 1;
const CHUNK: usize = 64 * 1024;
const CHUNKS_PER_TICK: usize = 8;
/// The desktop loop calls this every frame, so it stops early on a slow disk.
const TICK_BUDGET_NS: u64 = 6_000_000;
/// Where the last tick found free space, so the next one starts there.
static FREE_HINT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[derive(Clone, Copy)]
struct Item {
    index: u8,
    size: u64,
    digest: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    Copy,
    Verify,
}

struct Job {
    image: [u8; 32],
    /// Taking fresh copies (true) or putting damaged files back (false).
    baseline: bool,
    items: [Item; FILES.len()],
    count: usize,
    at: usize,
    phase: Phase,
    source: Option<Node>,
    target: Option<Node>,
    offset: u64,
    sha: Option<Sha256>,
    done: [bool; FILES.len()],
    checked: u8,
    broken: u8,
    first_broken: Option<u8>,
}

#[derive(Clone, Copy, Default)]
struct Outcome {
    repaired: u8,
    first_broken: Option<u8>,
}

static PLAN: TicketLock<Option<Job>> = TicketLock::new(None);
static JOB: TicketLock<Option<Job>> = TicketLock::new(None);
static BUFFER: TicketLock<[u8; CHUNK]> = TicketLock::new([0; CHUNK]);
/// 0 not read yet, 1 on, 2 off.
static STATE: AtomicU8 = AtomicU8::new(0);
/// Bytes the copies in `/HEAL` take; `u64::MAX` until known.
static USED: AtomicU64 = AtomicU64::new(u64::MAX);

fn name_of(index: u8) -> &'static str {
    core::str::from_utf8(FILES[index as usize]).unwrap_or("?")
}

#[cfg_attr(feature = "boot-test", allow(dead_code))]
fn hash(fs: &mut Fs, node: &mut Node, buffer: &mut [u8]) -> Option<[u8; 32]> {
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    loop {
        let count = fs.read_at(node, offset, buffer).ok()?;
        if count == 0 {
            return Some(sha.finish());
        }
        sha.update(&buffer[..count]);
        offset += count as u64;
    }
}

fn mount() -> Option<crate::fatfs::Box64> {
    let disk = crate::blockdev::boot_disk()?;
    let start = crate::fat::volume_start()?;
    Fs::mount(disk, start).ok()
}

#[cfg_attr(feature = "boot-test", allow(dead_code))]
fn blank_job(image: &[u8; 32], baseline: bool) -> Job {
    Job {
        image: *image,
        baseline,
        items: [Item {
            index: 0,
            size: 0,
            digest: [0; 32],
        }; FILES.len()],
        count: 0,
        at: 0,
        phase: Phase::Start,
        source: None,
        target: None,
        offset: 0,
        sha: None,
        done: [false; FILES.len()],
        checked: 0,
        broken: 0,
        first_broken: None,
    }
}

/// Reads and hashes the system files and decides what the desktop loop has
/// to copy. Runs on a spare processor at boot; writes nothing.
#[cfg_attr(feature = "boot-test", allow(dead_code))]
pub fn run(image: &[u8; 32]) {
    let Some(mut volume) = mount() else {
        crate::serial::format(format_args!("AEROS_HEAL failed: mount\n"));
        return;
    };
    let fs = volume.get();
    let root = fs.root().as_dir();
    if fs.find(root, OFF_FLAG).is_ok() {
        STATE.store(2, Ordering::Release);
        USED.store(0, Ordering::Release);
        crate::serial::format(format_args!("AEROS_HEAL off\n"));
        return;
    }
    let _ = STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
    let mut buffer = BUFFER.lock();
    let dir = fs
        .find(root, DIRECTORY)
        .ok()
        .filter(Node::is_directory)
        .map(|node| node.as_dir());
    let used = dir.map_or(0, |dir| {
        FILES
            .iter()
            .filter_map(|name| fs.find(dir, name).ok())
            .map(|node| node.size as u64)
            .sum::<u64>()
    });
    USED.store(used, Ordering::Release);
    let mut manifest = [0u8; HEADER + FILES.len() * ENTRY];
    let mut length = 0;
    if let Some(dir) = dir
        && let Ok(mut node) = fs.find(dir, MANIFEST)
    {
        length = fs.read_at(&mut node, 0, &mut manifest).unwrap_or(0);
    }
    let count = manifest[HEADER - 1] as usize;
    let valid = length >= HEADER
        && &manifest[..4] == MAGIC
        && count <= FILES.len()
        && length >= HEADER + count * ENTRY;
    let mut job;
    if let Some(dir) = dir
        && valid
        && &manifest[4..36] == image
    {
        job = blank_job(image, false);
        for entry in manifest[HEADER..HEADER + count * ENTRY].chunks_exact(ENTRY) {
            let index = entry[0];
            let Some(&name) = FILES.get(index as usize) else {
                continue;
            };
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&entry[9..41]);
            job.checked += 1;
            let live = fs
                .find(root, name)
                .ok()
                .and_then(|mut node| hash(fs, &mut node, &mut buffer[..]));
            if live == Some(digest) {
                continue;
            }
            let backup = fs
                .find(dir, name)
                .ok()
                .and_then(|mut node| hash(fs, &mut node, &mut buffer[..]));
            if backup == Some(digest) {
                job.items[job.count] = Item {
                    index,
                    size: 0,
                    digest,
                };
                job.count += 1;
            } else {
                job.broken += 1;
                job.first_broken.get_or_insert(index);
                crate::serial::format(format_args!(
                    "AEROS_HEAL {} damaged, no good copy\n",
                    name_of(index)
                ));
            }
        }
    } else {
        job = blank_job(image, true);
        let mut free = fs.info().map_or(0, |info| {
            info.free_clusters as u64 * info.bytes_per_cluster as u64
        });
        for (index, &name) in FILES.iter().enumerate() {
            let Ok(mut live) = fs.find(root, name) else {
                continue;
            };
            if live.is_directory() {
                continue;
            }
            let size = live.size as u64;
            let old_copy = dir
                .and_then(|dir| fs.find(dir, name).ok())
                .map_or(0, |node| node.size as u64);
            if free + old_copy < size + RESERVE {
                crate::serial::format(format_args!(
                    "AEROS_HEAL {} no room for a copy\n",
                    name_of(index as u8)
                ));
                continue;
            }
            free = free + old_copy - size;
            if let Some(digest) = hash(fs, &mut live, &mut buffer[..]) {
                job.items[job.count] = Item {
                    index: index as u8,
                    size,
                    digest,
                };
                job.count += 1;
            }
        }
    }
    crate::serial::format(format_args!(
        "AEROS_HEAL plan baseline={} copies={} checked={} broken={}\n",
        job.baseline, job.count, job.checked, job.broken
    ));
    *PLAN.lock() = Some(job);
}

fn replace(fs: &mut Fs, dir: u32, name: &[u8]) -> Option<Node> {
    if let Ok(old) = fs.find(dir, name)
        && fs.remove(&old).is_err()
    {
        return None;
    }
    fs.create_file(dir, name).ok()
}

fn heal_dir(fs: &mut Fs) -> Option<u32> {
    let root = fs.root().as_dir();
    match fs.find(root, DIRECTORY) {
        Ok(node) if node.is_directory() => Some(node.as_dir()),
        Ok(_) => None,
        Err(_) => fs
            .create_dir(root, DIRECTORY)
            .ok()
            .map(|node| node.as_dir()),
    }
}

fn next(job: &mut Job) {
    job.phase = Phase::Start;
    job.source = None;
    job.target = None;
    job.sha = None;
    job.at += 1;
}

/// One chunk of the current copy; false when the job can't go on.
fn step(fs: &mut Fs, job: &mut Job, buffer: &mut [u8]) -> bool {
    let item = job.items[job.at];
    let name = FILES[item.index as usize];
    match job.phase {
        Phase::Start => {
            let Some(dir) = heal_dir(fs) else {
                return false;
            };
            let root = fs.root().as_dir();
            let (from, to) = if job.baseline {
                (root, dir)
            } else {
                (dir, root)
            };
            let (Ok(source), Some(target)) = (fs.find(from, name), replace(fs, to, name)) else {
                next(job);
                return true;
            };
            job.source = Some(source);
            job.target = Some(target);
            job.offset = 0;
            job.phase = Phase::Copy;
        }
        Phase::Copy => {
            let (Some(mut source), Some(mut target)) = (job.source, job.target) else {
                return false;
            };
            let read = fs.read_at(&mut source, job.offset, buffer).unwrap_or(0);
            if read == 0 {
                job.phase = Phase::Verify;
                job.offset = 0;
                job.sha = Some(Sha256::new());
            } else if matches!(fs.write_at(&mut target, job.offset, &buffer[..read]), Ok(n) if n == read)
            {
                job.offset += read as u64;
            } else {
                next(job);
                return true;
            }
            job.source = Some(source);
            job.target = Some(target);
        }
        Phase::Verify => {
            let Some(mut target) = job.target else {
                return false;
            };
            let read = fs.read_at(&mut target, job.offset, buffer).unwrap_or(0);
            if let Some(sha) = job.sha.as_mut() {
                sha.update(&buffer[..read]);
            }
            job.offset += read as u64;
            job.target = Some(target);
            if read == 0 {
                let good = job
                    .sha
                    .take()
                    .is_some_and(|sha| sha.finish() == item.digest);
                job.done[job.at] = good;
                crate::serial::format(format_args!(
                    "AEROS_HEAL {} {}\n",
                    name_of(item.index),
                    match (job.baseline, good) {
                        (true, true) => "saved",
                        (false, true) => "repaired",
                        (_, false) => "copy failed",
                    }
                ));
                next(job);
            }
        }
    }
    true
}

fn finish(fs: &mut Fs, job: &Job) -> Outcome {
    let finished = |slot: &usize| job.done[*slot];
    if job.baseline {
        let mut bytes = [0u8; HEADER + FILES.len() * ENTRY];
        bytes[..4].copy_from_slice(MAGIC);
        bytes[4..36].copy_from_slice(&job.image);
        let mut saved = 0;
        for slot in (0..job.count).filter(finished) {
            let item = job.items[slot];
            let entry = &mut bytes[HEADER + saved * ENTRY..HEADER + (saved + 1) * ENTRY];
            entry[0] = item.index;
            entry[1..9].copy_from_slice(&item.size.to_le_bytes());
            entry[9..41].copy_from_slice(&item.digest);
            saved += 1;
        }
        bytes[HEADER - 1] = saved as u8;
        let length = HEADER + saved * ENTRY;
        let written = heal_dir(fs).and_then(|dir| replace(fs, dir, MANIFEST)).is_some_and(|mut node| {
            matches!(fs.write_at(&mut node, 0, &bytes[..length]), Ok(n) if n == length)
        });
        let bytes_saved = (0..job.count)
            .filter(finished)
            .map(|slot| job.items[slot].size)
            .sum::<u64>();
        USED.store(bytes_saved, Ordering::Release);
        crate::serial::format(format_args!(
            "AEROS_HEAL baseline files={saved} manifest={written}\n"
        ));
        return Outcome::default();
    }
    let repaired = (0..job.count).filter(finished).count() as u8;
    let first_broken = job.first_broken.or_else(|| {
        (0..job.count)
            .find(|slot| !finished(slot))
            .map(|slot| job.items[slot].index)
    });
    crate::serial::format(format_args!(
        "AEROS_HEAL checked={} repaired={repaired} broken={}\n",
        job.checked,
        job.broken as usize + job.count - repaired as usize
    ));
    Outcome {
        repaired,
        first_broken,
    }
}

/// From the desktop loop: copies a little of whatever the boot check asked
/// for, and tells the user once when it is done.
pub fn tick() {
    let mut slot = JOB.lock();
    if slot.is_none() {
        let Some(job) = PLAN.try_lock().and_then(|mut plan| plan.take()) else {
            return;
        };
        if !enabled() || (!job.baseline && job.count == 0 && job.broken == 0) {
            return;
        }
        *slot = Some(job);
    }
    let Some(job) = slot.as_mut() else {
        return;
    };
    let Some(mut volume) = mount() else {
        *slot = None;
        return;
    };
    let fs = volume.get();
    fs.set_free_hint(FREE_HINT.load(Ordering::Relaxed));
    let mut buffer = BUFFER.lock();
    let mut outcome = None;
    let started = crate::time::monotonic_nanoseconds();
    for _ in 0..CHUNKS_PER_TICK {
        if job.at >= job.count || !step(fs, job, &mut buffer[..]) {
            outcome = Some(finish(fs, job));
            break;
        }
        if crate::time::monotonic_nanoseconds().saturating_sub(started) > TICK_BUDGET_NS {
            break;
        }
    }
    FREE_HINT.store(fs.free_hint(), Ordering::Relaxed);
    drop(buffer);
    drop(volume);
    if let Some(disk) = crate::blockdev::boot_disk() {
        crate::block::invalidate_disk(disk);
    }
    crate::fat::invalidate_cache();
    if let Some(outcome) = outcome {
        *slot = None;
        drop(slot);
        announce(outcome);
    }
}

fn announce(outcome: Outcome) {
    if outcome.repaired > 0 {
        crate::audit::record(
            "HEAL",
            format_args!("repaired {} system file(s)", outcome.repaired),
        );
        crate::notify::push(
            1,
            "System files repaired",
            "AerOS found damaged system files and put back its safe copies.",
        );
    }
    if let Some(index) = outcome.first_broken {
        let name = name_of(index);
        crate::audit::record("HEAL", format_args!("{name} damaged, no good copy"));
        let mut body: crate::shell::Text<120> = crate::shell::Text::new();
        let _ = core::fmt::Write::write_fmt(
            &mut body,
            format_args!(
                "{name} is damaged and so is its safe copy. Run AerOS Setup again to fix it."
            ),
        );
        crate::notify::push(1, "System file damaged", body.as_str());
    }
}

pub fn enabled() -> bool {
    match STATE.load(Ordering::Acquire) {
        0 => {
            let on = crate::fat::root_file_size(OFF_FLAG_83).is_none();
            STATE.store(if on { 1 } else { 2 }, Ordering::Release);
            on
        }
        state => state == 1,
    }
}

/// Whether copies are being taken or put back right now.
pub fn busy() -> bool {
    JOB.try_lock().is_none_or(|job| job.is_some())
        || PLAN.try_lock().is_none_or(|plan| plan.is_some())
}

/// Bytes `/HEAL` takes, once the boot check has looked.
pub fn used_bytes() -> Option<u64> {
    let used = USED.load(Ordering::Acquire);
    (used != u64::MAX).then_some(used)
}

/// Settings > Power. Off deletes the copies; on takes them at the next start.
pub fn set_enabled(on: bool) -> bool {
    let mut job = JOB.lock();
    *job = None;
    PLAN.lock().take();
    let Some(mut volume) = mount() else {
        return false;
    };
    let fs = volume.get();
    let root = fs.root().as_dir();
    let done = if on {
        fs.find(root, OFF_FLAG)
            .map_or(true, |node| fs.remove(&node).is_ok())
    } else {
        let flagged = fs.find(root, OFF_FLAG).is_ok()
            || fs
                .create_file(root, OFF_FLAG)
                .is_ok_and(|mut node| fs.write_at(&mut node, 0, b"off\r\n").is_ok());
        if let Ok(heal) = fs.find(root, DIRECTORY)
            && heal.is_directory()
        {
            let dir = heal.as_dir();
            for name in FILES.iter().copied().chain([MANIFEST]) {
                if let Ok(node) = fs.find(dir, name) {
                    let _ = fs.remove(&node);
                }
            }
            let _ = fs.remove(&heal);
        }
        flagged
    };
    drop(volume);
    drop(job);
    if let Some(disk) = crate::blockdev::boot_disk() {
        crate::block::invalidate_disk(disk);
    }
    crate::fat::invalidate_cache();
    if done {
        STATE.store(if on { 1 } else { 2 }, Ordering::Release);
        if !on {
            USED.store(0, Ordering::Release);
        }
        crate::audit::record(
            "HEAL",
            format_args!("self-heal turned {}", if on { "on" } else { "off" }),
        );
    }
    done
}
