//! A minimal, append-only security/audit trail: `record()` keeps the most
//! recent entries in a bounded in-memory ring (always available, even before
//! `/data` is mounted) and best-effort appends the same line to
//! `/data/audit.log` so the trail survives a reboot. Persistence is
//! best-effort - a `record()` call that races early boot (before the data
//! filesystem is mounted) or a full disk should still keep the in-memory
//! copy rather than losing the event entirely or failing whatever triggered
//! it (a login attempt, an AV detection, ...).

use core::fmt::Write as _;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::shell::Text;
use crate::sync::TicketLock;
use crate::vfs;

// `/data` persists names as literal FAT 8.3 short names (see
// `vfs::vfs_name_to_short`): uppercase-only, <=8 base chars, <=3 extension
// chars, no case-folding - "audit.log" would be silently rejected.
const LOG_PATH: &str = "/data/AUDIT.LOG";
const RING_CAPACITY: usize = 32;
const LINE_CAPACITY: usize = 128;

#[derive(Clone, Copy)]
struct Entry {
    used: bool,
    sequence: u64,
    line: Text<LINE_CAPACITY>,
}

impl Entry {
    const EMPTY: Self = Self {
        used: false,
        sequence: 0,
        line: Text::new(),
    };
}

static RING: TicketLock<[Entry; RING_CAPACITY]> = TicketLock::new([Entry::EMPTY; RING_CAPACITY]);
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Records a security-relevant event under `category` (e.g. `"LOGIN"`,
/// `"AV"`): never include a password or other secret in `detail`, since this
/// is written to disk and kept in memory indefinitely.
pub fn record(category: &str, detail: core::fmt::Arguments) {
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1;
    let mut line: Text<LINE_CAPACITY> = Text::new();
    let _ = write!(
        line,
        "[{}] t={} {} ",
        sequence,
        crate::rtc::unix_seconds(),
        category
    );
    let _ = line.write_fmt(detail);
    let _ = line.push_byte(b'\n');

    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % RING_CAPACITY;
    RING.lock()[slot] = Entry {
        used: true,
        sequence,
        line,
    };

    vfs::as_system(|| append(line.as_str().as_bytes()));
}

/// What the log file may hold (a `/data` file's limit).
const FILE_BYTES: usize = 4096;

/// Adds `line` to the file; when it would not fit, the oldest lines go first
/// so the newest events are always kept.
fn append(line: &[u8]) {
    let Ok(descriptor) = vfs::open_file(LOG_PATH, true, false, false, 0o600, true) else {
        return;
    };
    let size = vfs::descriptor_metadata(descriptor).map_or(0, |meta| meta.size as usize);
    if size + line.len() <= FILE_BYTES {
        let _ = vfs::write(descriptor, line, true);
        let _ = vfs::close(descriptor);
        return;
    }
    let mut kept = [0u8; FILE_BYTES];
    let mut length = 0;
    while length < kept.len() {
        match vfs::read_at(descriptor, length, &mut kept[length..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => length += count,
        }
    }
    // Drop whole lines from the front until half the file is free.
    let mut start = 0;
    while length - start + line.len() > FILE_BYTES / 2 {
        match kept[start..length].iter().position(|&byte| byte == b'\n') {
            Some(end) => start += end + 1,
            None => {
                start = length;
                break;
            }
        }
    }
    let _ = vfs::truncate(descriptor, 0);
    let _ = vfs::write_at(descriptor, 0, &kept[start..length]);
    let _ = vfs::write(descriptor, line, true);
    let _ = vfs::close(descriptor);
}

/// Visits every currently-held in-memory entry, oldest first.
pub fn recent(mut visit: impl FnMut(u64, &str)) {
    let ring = *RING.lock();
    let mut entries: [Option<Entry>; RING_CAPACITY] = [None; RING_CAPACITY];
    for (slot, entry) in ring.into_iter().enumerate() {
        entries[slot] = entry.used.then_some(entry);
    }
    entries.sort_unstable_by_key(|entry| entry.map(|entry| entry.sequence).unwrap_or(u64::MAX));
    for entry in entries.into_iter().flatten() {
        visit(entry.sequence, entry.line.as_str());
    }
}

/// Records a couple of events, then proves both the in-memory ring AND the
/// on-disk log (a real, separate read back from `/data/audit.log`) reflect
/// them - the persistence half is what actually survives a reboot, so it's
/// worth confirming independently of the in-memory copy.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(crate) fn self_test() -> bool {
    record("SELFTEST", format_args!("marker=AEROS_AUDIT_ALPHA"));
    record("SELFTEST", format_args!("marker=AEROS_AUDIT_BETA"));

    let mut saw_alpha = false;
    let mut saw_beta = false;
    recent(|_sequence, line| {
        if line.contains("AEROS_AUDIT_ALPHA") {
            saw_alpha = true;
        }
        if line.contains("AEROS_AUDIT_BETA") {
            saw_beta = true;
        }
    });

    let persisted = read_log_contains("AEROS_AUDIT_ALPHA") && read_log_contains("AEROS_AUDIT_BETA");

    saw_alpha && saw_beta && persisted
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn read_log_contains(needle: &str) -> bool {
    let Ok(descriptor) = vfs::open_file_raw(LOG_PATH) else {
        return false;
    };
    let mut contents = [0u8; 4096];
    let mut total = 0usize;
    while let Ok(read) = vfs::read(descriptor, &mut contents[total..]) {
        if read == 0 {
            break;
        }
        total += read;
        if total >= contents.len() {
            break;
        }
    }
    let _ = vfs::close(descriptor);
    core::str::from_utf8(&contents[..total])
        .unwrap_or("")
        .contains(needle)
}
