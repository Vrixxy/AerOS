//! The Linux guest's view of the graphics chip's memory: where buffers are
//! placed, and how a guest program's own memory is reached (svm_gpu.rs).

use super::PAGE_SIZE;

/// Where buffers appear in the guest's physical memory: behind all RAM.
pub const GPU_BASE: u64 = 0x4_0000_0000;
const GPU_BYTES: u64 = 4 << 30;
/// Buffers are placed in steps of 64 KiB.
pub const GPU_STEP: u64 = 64 * 1024;
const GPU_STEPS: usize = (GPU_BYTES / GPU_STEP) as usize;
const GPU_TABLES: usize = (GPU_BYTES / 0x20_0000) as usize;
pub struct GpuMap {
    pub handle: i32,
    pub first: usize,
    pub pages: u64,
    pub cookie: i32,
}

pub struct GpuWindow {
    pub used: [u64; GPU_STEPS / 64],
    pub next: usize,
    pub tables: [u64; GPU_TABLES],
    pub maps: alloc::vec::Vec<GpuMap>,
}

impl GpuWindow {
    pub const fn new() -> Self {
        Self {
            used: [0; GPU_STEPS / 64],
            next: 0,
            tables: [0; GPU_TABLES],
            maps: alloc::vec::Vec::new(),
        }
    }

    fn is_used(&self, step: usize) -> bool {
        self.used
            .get(step / 64)
            .is_none_or(|word| word & (1 << (step % 64)) != 0)
    }

    pub fn mark(&mut self, first: usize, count: usize, used: bool) {
        for step in first..first.saturating_add(count) {
            if let Some(word) = self.used.get_mut(step / 64) {
                if used {
                    *word |= 1 << (step % 64);
                } else {
                    *word &= !(1 << (step % 64));
                }
            }
        }
    }

    /// Takes `count` free steps in a row.
    pub fn take(&mut self, count: usize) -> Option<usize> {
        if count == 0 || count > GPU_STEPS {
            return None;
        }
        for (start, end) in [(self.next, GPU_STEPS), (0, GPU_STEPS)] {
            let mut run = 0;
            for step in start..end {
                run = if self.is_used(step) { 0 } else { run + 1 };
                if run == count {
                    let first = step + 1 - count;
                    self.mark(first, count, true);
                    self.next = (step + 1) % GPU_STEPS;
                    return Some(first);
                }
            }
        }
        None
    }
}

pub const fn gpu_steps(pages: u64) -> usize {
    pages.div_ceil(GPU_STEP / PAGE_SIZE) as usize
}

/// Copies `length` bytes between `buffer` and `address` of a guest program,
/// page by page through its page tables at `cr3` and with their rights.
/// `host_of` finds guest memory. Fails with the address that is not there.
///
/// # Safety
/// `buffer` holds `length` bytes, and `host_of` answers only for memory of
/// the guest, good up to the end of the page asked for.
pub unsafe fn copy_by_tables(
    cr3: u64,
    address: u64,
    buffer: *mut u8,
    length: usize,
    to_guest: bool,
    host_of: impl Fn(u64) -> Option<u64>,
) -> Result<(), u64> {
    let end = address.checked_add(length as u64).ok_or(address)?;
    if end > 1 << 47 {
        return Err(address);
    }
    let need = if to_guest { 0b111 } else { 0b101 };
    let mut done = 0usize;
    while done < length {
        let at = address + done as u64;
        let mut table = cr3 & 0x000f_ffff_ffff_f000;
        let mut level = 3u32;
        let gpa = loop {
            let shift = 12 + 9 * level;
            let host = host_of(table + ((at >> shift) & 0x1ff) * 8).ok_or(at)?;
            // SAFETY: eight aligned bytes of the guest's RAM; it may change
            // them at any time, so they are read once.
            let entry = unsafe { core::ptr::read_volatile(host as *const u64) };
            if entry & need != need {
                return Err(at);
            }
            let next = entry & 0x000f_ffff_ffff_f000;
            if level == 0 {
                break next + at % PAGE_SIZE;
            }
            if entry & (1 << 7) != 0 {
                if level == 3 {
                    return Err(at);
                }
                let size = 1u64 << shift;
                break (next & !(size - 1)) + at % size;
            }
            table = next;
            level -= 1;
        };
        let piece = ((PAGE_SIZE - at % PAGE_SIZE) as usize).min(length - done);
        let host = host_of(gpa).ok_or(at)?;
        // SAFETY: `piece` bytes inside one page of the guest's RAM, and of
        // the caller's buffer of `length` bytes.
        unsafe {
            if to_guest {
                core::ptr::copy_nonoverlapping(buffer.add(done), host as *mut u8, piece);
            } else {
                core::ptr::copy_nonoverlapping(host as *const u8, buffer.add(done), piece);
            }
        }
        done += piece;
    }
    Ok(())
}

/// AEROS_VM_GPU: buffer places are handed out once, and a guest program's
/// memory is reached only through its page tables, with their rights.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let mut window = alloc::boxed::Box::new(GpuWindow::new());
    window.next = GPU_STEPS - 3;
    let tail = window.take(3);
    let front = window.take(5);
    let placed =
        tail == Some(GPU_STEPS - 3) && front == Some(0) && window.take(GPU_STEPS).is_none();
    window.mark(0, 5, false);
    let again = window.take(GPU_STEPS - 3) == Some(0) && window.take(1).is_none();

    // Guest memory of eight pages: four levels of tables at 0 to 3, then two
    // data pages, one only the guest's kernel may use and one for reading.
    const PAGE: usize = PAGE_SIZE as usize;
    let Some(memory) = crate::memory::PageBuffer::new(8 * PAGE) else {
        return false;
    };
    let base = memory.physical();
    let word = |page: usize, slot: usize, value: u64| {
        // SAFETY: inside the eight pages just allocated.
        unsafe { ((base as usize + page * PAGE + slot * 8) as *mut u64).write_volatile(value) }
    };
    for level in 0..3 {
        word(level, 0, ((level as u64 + 1) << 12) | 0b111);
    }
    word(3, 0, 4 << 12 | 0b111);
    word(3, 1, 5 << 12 | 0b111);
    word(3, 2, 6 << 12 | 0b011);
    word(3, 3, 7 << 12 | 0b101);
    word(3, 4, 0x7fff_0000 | 0b111);
    let host_of = |gpa: u64| (gpa < 8 * PAGE_SIZE).then_some(base + gpa);
    let copy = |at: u64, bytes: &mut [u8], to_guest: bool| {
        // SAFETY: `host_of` names only the pages above; the slice's own length.
        unsafe { copy_by_tables(0, at, bytes.as_mut_ptr(), bytes.len(), to_guest, host_of) }
    };
    let mut text = *b"across two pages";
    let mut back = [0u8; 16];
    let across = copy(PAGE_SIZE - 7, &mut text, true).is_ok()
        && copy(PAGE_SIZE - 7, &mut back, false).is_ok()
        && back == text;
    let refused = copy(2 * PAGE_SIZE, &mut back, false) == Err(2 * PAGE_SIZE)
        && copy(3 * PAGE_SIZE, &mut back, false).is_ok()
        && copy(3 * PAGE_SIZE, &mut back, true) == Err(3 * PAGE_SIZE)
        && copy(4 * PAGE_SIZE, &mut back, false) == Err(4 * PAGE_SIZE)
        && copy(5 * PAGE_SIZE, &mut back, true) == Err(5 * PAGE_SIZE)
        && [u64::MAX - 4, 1 << 47, 0xffff_8000_0000_0000]
            .iter()
            .all(|&at| copy(at, &mut back, false).is_err());
    let verified = placed && again && across && refused;
    crate::serial::format(format_args!(
        "AEROS_VM_GPU placed={placed} again={again} across={across} refused={refused} verified={verified}\n"
    ));
    verified
}
