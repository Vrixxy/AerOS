//! Copying in Files: a file or a whole folder is copied a slice per desktop
//! frame, with progress in the status bar, so a big copy never freezes the
//! desktop. On a full disk the copy stops and says so; what was copied so
//! far stays.

use super::*;

/// Bytes copied per desktop frame.
const SLICE: usize = 512 * 1024;
const CHUNK: usize = 64 * 1024;
/// Items found but not yet copied (a folder's contents wait here).
const PENDING: usize = 128;

struct Open {
    input: u32,
    output: u32,
    offset: usize,
}

struct Job {
    pending: [(shell::Text<256>, shell::Text<256>); PENDING],
    count: usize,
    current: Option<Open>,
    items: u64,
    bytes: u64,
    shown_mib: u64,
}

static JOB: crate::sync::TicketLock<Option<Job>> = crate::sync::TicketLock::new(None);
static BUFFER: crate::sync::TicketLock<[u8; CHUNK]> = crate::sync::TicketLock::new([0; CHUNK]);

pub(super) fn copying() -> bool {
    JOB.lock().is_some()
}

fn join(base: &str, name: &str) -> Option<shell::Text<256>> {
    let mut path: shell::Text<256> = shell::Text::new();
    (path.push_str_checked(base.trim_end_matches('/'))
        && path.push_byte(b'/')
        && path.push_str_checked(name))
    .then_some(path)
}

impl Job {
    fn push(&mut self, source: shell::Text<256>, target: shell::Text<256>) -> bool {
        if self.count == PENDING {
            return false;
        }
        self.pending[self.count] = (source, target);
        self.count += 1;
        true
    }

    /// Starts the next item: a folder is made and its contents queued, a
    /// file is opened for copying.
    fn next(&mut self) -> Result<bool, &'static str> {
        if self.count == 0 {
            return Ok(false);
        }
        self.count -= 1;
        let (source, target) = self.pending[self.count];
        let metadata = vfs::metadata(source.as_str()).map_err(shell::vfs_error)?;
        self.items += 1;
        if metadata.mode & 0o170000 == 0o040000 {
            vfs::create_directory(target.as_str(), 0o755).map_err(shell::vfs_error)?;
            let directory = vfs::open_directory(source.as_str()).map_err(shell::vfs_error)?;
            let mut result = Ok(true);
            while let Ok(Some(entry)) = vfs::next_directory_entry(directory) {
                let Ok(name) = core::str::from_utf8(&entry.name[..entry.name_len as usize]) else {
                    continue;
                };
                if name == "." || name == ".." {
                    continue;
                }
                let (Some(from), Some(to)) =
                    (join(source.as_str(), name), join(target.as_str(), name))
                else {
                    result = Err("a name in that folder is too long");
                    break;
                };
                if !self.push(from, to) {
                    result = Err("that folder holds too many items to copy at once");
                    break;
                }
            }
            let _ = vfs::close(directory);
            return result;
        }
        let input = vfs::open_file(source.as_str(), false, false, false, 0, false)
            .map_err(shell::vfs_error)?;
        let output = match vfs::open_file(target.as_str(), true, true, false, 0o644, true) {
            Ok(output) => output,
            Err(failure) => {
                let _ = vfs::close(input);
                return Err(shell::vfs_error(failure));
            }
        };
        self.current = Some(Open {
            input,
            output,
            offset: 0,
        });
        Ok(true)
    }

    /// Copies up to `SLICE` bytes; false once everything is done.
    fn step(&mut self) -> Result<bool, &'static str> {
        let mut moved = 0;
        let mut buffer = BUFFER.lock();
        while moved < SLICE {
            let Some(open) = self.current.as_mut() else {
                if !self.next()? {
                    return Ok(false);
                }
                continue;
            };
            let read = match vfs::read_at(open.input, open.offset, &mut buffer[..]) {
                Ok(read) => read,
                Err(failure) => return Err(shell::vfs_error(failure)),
            };
            if read == 0 {
                let _ = vfs::close(open.input);
                let _ = vfs::close(open.output);
                self.current = None;
                continue;
            }
            if vfs::write_at(open.output, open.offset, &buffer[..read]) != Ok(read) {
                return Err("there isn't enough room for the copy");
            }
            open.offset += read;
            moved += read;
            self.bytes += read as u64;
        }
        Ok(true)
    }

    fn close(&mut self) {
        if let Some(open) = self.current.take() {
            let _ = vfs::close(open.input);
            let _ = vfs::close(open.output);
        }
    }
}

impl DesktopState {
    /// Starts copying `source` (a file or a folder) to `target`.
    pub(super) fn files_start_copy(&mut self, source: &str, target: &str) {
        if copying() {
            self.files_set_status("A copy is already running.");
            return;
        }
        // A folder can't be copied into itself.
        if target
            .strip_prefix(source)
            .is_some_and(|rest| rest.starts_with('/'))
        {
            self.files_set_status("A folder can't be copied into itself.");
            return;
        }
        let mut job = Job {
            pending: [(shell::Text::new(), shell::Text::new()); PENDING],
            count: 0,
            current: None,
            items: 0,
            bytes: 0,
            shown_mib: u64::MAX,
        };
        let mut from: shell::Text<256> = shell::Text::new();
        let mut to: shell::Text<256> = shell::Text::new();
        if !from.push_str_checked(source) || !to.push_str_checked(target) {
            self.files_set_status("That path is too long to copy.");
            return;
        }
        job.push(from, to);
        *JOB.lock() = Some(job);
        self.files_set_status("Copying...");
    }

    /// One slice of a running copy; true when Files should be redrawn.
    pub(super) fn copy_tick(&mut self) -> bool {
        let mut slot = JOB.lock();
        let Some(job) = slot.as_mut() else {
            return false;
        };
        match job.step() {
            Ok(true) => {
                let mib = job.bytes >> 20;
                if mib == job.shown_mib {
                    return false;
                }
                job.shown_mib = mib;
                let mut message = ClockBuffer56::new();
                let _ = write!(message, "Copying... {} items, {} MB", job.items, mib);
                drop(slot);
                self.files_set_status(message.as_str());
                self.app == DesktopApp::Files
            }
            Ok(false) => {
                let items = job.items;
                *slot = None;
                drop(slot);
                let mut message = ClockBuffer56::new();
                let _ = write!(
                    message,
                    "Copied {items} item{}.",
                    if items == 1 { "" } else { "s" }
                );
                self.files_set_status(message.as_str());
                self.files_reload();
                true
            }
            Err(failure) => {
                job.close();
                *slot = None;
                drop(slot);
                let mut message: shell::Text<96> = shell::Text::new();
                let _ = write!(message, "Copy stopped: {failure}.");
                self.files_set_status(message.as_str());
                self.files_reload();
                true
            }
        }
    }
}
