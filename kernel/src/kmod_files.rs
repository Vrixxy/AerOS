//! Linux drivers the user adds: `.KO` files directly in `/data` (the boot
//! partition's root). At boot each is checked without running any of it;
//! only those whose SHA-256 the user allowed in Settings > About are loaded
//! and started (rules 6 and 8: nothing found on disk runs on its own, and an
//! allowed file that changes is a different file). The allowed hashes live
//! in `/data/DRIVERS.DAT`, which only the system or an elevated user can
//! change.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::memory::FrameAllocator;
use crate::sync::TicketLock;

const ALLOWED_FILE: &[u8; 11] = b"DRIVERS DAT";
const MAX_FILES: usize = 16;
const MAX_ALLOWED: usize = 64;
const MAX_BYTES: u64 = 32 << 20;

#[derive(Clone)]
pub enum State {
    Running,
    /// Allowed in Settings; starts at the next restart.
    AllowedNextBoot,
    /// Linkable, waiting for the user's permission.
    NotAllowed,
    /// Needs Linux functions AerOS doesn't have yet: how many, and one.
    Missing(usize, String),
    WrongKernel,
    /// Not a usable module file (damaged, unreadable, too large).
    Unusable(String),
    /// Allowed, but it couldn't be loaded or its start-up failed.
    Failed(String),
}

#[derive(Clone)]
pub struct Found {
    /// The module's own name (`.modinfo`), or its file name.
    pub name: String,
    pub hash: [u8; 32],
    pub state: State,
}

static FOUND: TicketLock<Vec<Found>> = TicketLock::new(Vec::new());
/// The row whose Allow button was pressed once (confirming), or MAX.
static CONFIRMING: AtomicUsize = AtomicUsize::new(usize::MAX);

fn allowed() -> Vec<[u8; 32]> {
    let mut buffer = [0u8; 32 * MAX_ALLOWED];
    let length = crate::fat::read_root_file(ALLOWED_FILE, &mut buffer).unwrap_or(0);
    buffer
        .get(..length - length % 32)
        .unwrap_or(&[])
        .chunks_exact(32)
        .filter_map(|chunk| chunk.try_into().ok())
        .filter(|hash: &[u8; 32]| *hash != [0; 32])
        .collect()
}

/// Writes the allowed hashes; an empty list is stored as one all-zero
/// placeholder (never a real SHA-256), since a file can't be empty.
fn save_allowed(hashes: &[[u8; 32]]) -> bool {
    let mut bytes: Vec<u8> = hashes.iter().take(MAX_ALLOWED).flatten().copied().collect();
    if bytes.is_empty() {
        bytes.resize(32, 0);
    }
    let wanted: Vec<[u8; 32]> = hashes.iter().take(MAX_ALLOWED).copied().collect();
    let mut written = crate::fat::write_root_file(ALLOWED_FILE, &bytes);
    if !written {
        // Some FAT implementations refuse to replace a file in place; making
        // it afresh is safe here, since a cut in between only leaves nothing
        // allowed (nothing runs).
        crate::fat::delete_root_file(ALLOWED_FILE);
        written = crate::fat::write_root_file(ALLOWED_FILE, &bytes);
    }
    if written && allowed() != wanted {
        // Read at the next boot, which is when it counts; QEMU's emulated
        // FAT drive (the boot test's) returns stale data within one boot.
        crate::serial::line("AEROS_KMOD_ALLOW read-back differs until restart");
    }
    written
}

fn file_name(entry: &crate::fat::FatFileEntry) -> String {
    let base = core::str::from_utf8(&entry.name[..8])
        .unwrap_or("")
        .trim_end();
    alloc::format!("{base}.KO")
}

/// Finds, checks and (when allowed) starts the drivers in `/data`. Once,
/// at boot, while frames can still be handed out.
pub fn boot(frames: &mut FrameAllocator) {
    let mut entries = [crate::fat::FatFileEntry::EMPTY; 64];
    let count = crate::fat::list_root_files(&mut entries);
    let allowed = allowed();
    let mut found = Vec::new();
    for entry in entries
        .iter()
        .take(count)
        .filter(|entry| &entry.name[8..11] == b"KO ")
    {
        if found.len() >= MAX_FILES {
            break;
        }
        let file = file_name(entry);
        if u64::from(entry.bytes) > MAX_BYTES {
            found.push(Found {
                name: file,
                hash: [0; 32],
                state: State::Unusable(String::from("file too large")),
            });
            continue;
        }
        let mut image = alloc::vec![0u8; entry.bytes as usize];
        if crate::fat::read_root_file(&entry.name, &mut image) != Some(image.len()) {
            found.push(Found {
                name: file,
                hash: [0; 32],
                state: State::Unusable(String::from("couldn't be read")),
            });
            continue;
        }
        let hash = crate::auth::sha256(&image);
        let (name, state) = match super::kmod::check(&image) {
            Err(error) => (file, refusal(error, false)),
            Ok(name) if !allowed.contains(&hash) => (pick(name, file), State::NotAllowed),
            Ok(name) => {
                let name = pick(name, file);
                let state = match super::kmod::load(&image, frames) {
                    Err(error) => refusal(error, true),
                    Ok(module) => {
                        crate::serial::format(format_args!(
                            "AEROS_KMOD_FILE {} loaded at {:#x} ({} bytes)\n",
                            module.name, module.base, module.size
                        ));
                        match super::kmod::start(&module) {
                            0 => State::Running,
                            code => State::Failed(alloc::format!("its start-up returned {code}")),
                        }
                    }
                };
                (name, state)
            }
        };
        crate::serial::format(format_args!(
            "AEROS_KMOD_FILE {name} state={}\n",
            describe(&state)
        ));
        found.push(Found { name, hash, state });
    }
    *FOUND.lock() = found;
}

fn pick(name: String, file: String) -> String {
    if name.is_empty() { file } else { name }
}

fn refusal(error: super::kmod::Error, allowed: bool) -> State {
    match error {
        super::kmod::Error::Missing(count, names) => {
            State::Missing(count, names.into_iter().next().unwrap_or_default())
        }
        super::kmod::Error::WrongKernel => State::WrongKernel,
        other if allowed => State::Failed(alloc::format!("{other:?}")),
        other => State::Unusable(alloc::format!("{other:?}")),
    }
}

/// What Settings shows for a driver's state.
pub fn describe(state: &State) -> String {
    match state {
        State::Running => String::from("Running"),
        State::AllowedNextBoot => String::from("Allowed - starts after a restart"),
        State::NotAllowed => String::from("Not allowed to run"),
        State::Missing(count, first) => {
            alloc::format!("Needs {count} Linux functions AerOS lacks ({first}...)")
        }
        State::WrongKernel => {
            String::from("Built for another Linux kernel (needs 6.12.107 Debian)")
        }
        State::Unusable(why) => alloc::format!("Not a usable driver file: {why}"),
        State::Failed(why) => alloc::format!("Didn't start: {why}"),
    }
}

/// The drivers found at boot, for Settings.
pub fn found() -> Vec<Found> {
    FOUND.lock().clone()
}

/// The row whose Allow button is waiting for its confirming second press.
pub fn confirming() -> Option<usize> {
    Some(CONFIRMING.load(Ordering::Relaxed)).filter(|&row| row != usize::MAX)
}

/// The button of row `index` was pressed: Allow asks once more before it
/// takes effect; Remove takes the permission back. True when something
/// changed.
pub fn press(index: usize) -> bool {
    let mut found = FOUND.lock();
    let Some(entry) = found.get_mut(index) else {
        return false;
    };
    let mut hashes = allowed();
    match entry.state {
        State::NotAllowed if CONFIRMING.load(Ordering::Relaxed) != index => {
            CONFIRMING.store(index, Ordering::Relaxed);
            return true;
        }
        State::NotAllowed => {
            CONFIRMING.store(usize::MAX, Ordering::Relaxed);
            if !hashes.contains(&entry.hash) && hashes.len() < MAX_ALLOWED {
                hashes.push(entry.hash);
            }
            if save_allowed(&hashes) {
                entry.state = State::AllowedNextBoot;
                crate::audit::record("DRIVER", format_args!("allowed {}", entry.name));
            }
        }
        State::Running | State::AllowedNextBoot | State::Failed(_) => {
            hashes.retain(|hash| *hash != entry.hash);
            if save_allowed(&hashes) {
                entry.state = State::NotAllowed;
                crate::audit::record("DRIVER", format_args!("removed {}", entry.name));
            }
        }
        _ => return false,
    }
    true
}

/// The label of row `index`'s button, if it has one.
pub fn button_label(index: usize, state: &State) -> Option<&'static str> {
    match state {
        State::NotAllowed if confirming() == Some(index) => Some("Sure?"),
        State::NotAllowed => Some("Allow"),
        State::Running | State::AllowedNextBoot | State::Failed(_) => Some("Remove"),
        _ => None,
    }
}

/// Boot test, before `boot`: two drivers in /data, only the first allowed.
#[cfg(feature = "boot-test")]
pub fn self_test_prepare() -> bool {
    let hello = super::kmod::fuzz_seed();
    crate::fat::write_root_file(b"HELLO   KO ", hello)
        && crate::fat::write_root_file(b"COREMOD KO ", super::kmod::core_seed())
        && save_allowed(&[crate::auth::sha256(hello)])
}

/// Boot test, after `boot`: the allowed driver ran, the other didn't, and
/// Allow (twice) then Remove change what is allowed.
#[cfg(feature = "boot-test")]
pub fn self_test_check() -> bool {
    let found = found();
    let state_of = |name: &str| found.iter().position(|entry| entry.name == name);
    let (Some(hello), Some(core)) = (state_of("aeros_hello"), state_of("aeros_core")) else {
        return false;
    };
    let running = matches!(found[hello].state, State::Running);
    let waiting = matches!(found[core].state, State::NotAllowed);
    let size = || crate::fat::root_file_size(ALLOWED_FILE);
    let state = |index: usize| FOUND.lock().get(index).map(|entry| entry.state.clone());
    let asked = press(core) && confirming() == Some(core) && size() == Some(32);
    let allowed_now =
        press(core) && matches!(state(core), Some(State::AllowedNextBoot)) && size() == Some(64);
    let removed =
        press(core) && matches!(state(core), Some(State::NotAllowed)) && size() == Some(32);
    crate::serial::format(format_args!(
        "AEROS_KMOD_FILES running={running} waiting={waiting} asked={asked} allowed={allowed_now} removed={removed}\n"
    ));
    // The files stay until tools/test.ps1 clears them before the next run:
    // deleting on QEMU's emulated FAT drive can make it abort later.
    FOUND.lock().clear();
    running && waiting && asked && allowed_now && removed
}
