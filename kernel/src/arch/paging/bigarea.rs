//! A process's big area: memory for programs that need more than their
//! 256 MiB window (Aero's model is 4.6 GB). It sits in the free 1 GiB slots
//! next to the window in the process's own PDPT and is made of 2 MiB chunks
//! from the main allocator, because the pool behind the window holds at most
//! 1 GiB for every program together.
//!
//! The memory is taken when the mapping is made, so a program learns there
//! is not enough of it from `mmap`, not by dying later; it is cleared when
//! first touched. Nothing here is shared or swapped, and a process that uses
//! the area cannot fork.
//!
//! Small requests come here only when the window is full. They share chunks:
//! a chunk has one protection, so `mprotect` on one of them alone is refused.

use super::{
    ADDRESS_MASK, ENTRY_COUNT, PAGE_SIZE, PRESENT, ProcessAddressSpace, RESERVED, USER, WRITABLE,
    canonical_base, invalidate, slot_pdpt, slot_root, soft_protection, translate_protection,
    with_protection,
};
use core::sync::atomic::Ordering;

const CHUNK_PAGES: usize = ENTRY_COUNT;
const CHUNK_BYTES: u64 = CHUNK_PAGES as u64 * PAGE_SIZE;
const GIB: u64 = ENTRY_COUNT as u64 * CHUNK_BYTES;
/// The most one program may have here, in GiB (one directory each).
const DIRECTORIES: usize = 8;
const CHUNKS: usize = DIRECTORIES * ENTRY_COUNT;
pub const BIG_AREA_BYTES: u64 = DIRECTORIES as u64 * GIB;
/// Requests from this size on skip the window once a program uses the area,
/// which leaves the window to its small ones.
const LARGE_PAGES: usize = 256;
/// This part of all memory is never given out here, so the desktop and
/// other programs keep working beside a big one.
const KEEP_FREE_DIVISOR: u64 = 8;

const HUGE: u64 = 1 << 7;
const CHUNK_MASK: u64 = ADDRESS_MASK & !(CHUNK_BYTES - 1);
/// The chunk's memory has been cleared for this process.
const CLEARED: u64 = 1 << 56;

/// A directory is followed by one bit per 4 KiB page of its GiB: which pages
/// the program has mapped, so unmapping part of a chunk is exact.
const LIVE_WORDS: usize = CHUNK_PAGES / 64;
const LIVE_PAGES: u64 = (ENTRY_COUNT * LIVE_WORDS * 8) as u64 / PAGE_SIZE;
const DIRECTORY_PAGES: u64 = 1 + LIVE_PAGES;

/// First PDPT entry of the area for a window at PDPT entry `window`: right
/// after it, or right before when it is too close to the end.
fn first_entry(window: usize) -> usize {
    if window + 1 + DIRECTORIES <= ENTRY_COUNT {
        window + 1
    } else {
        window - DIRECTORIES
    }
}

/// The area's addresses for the window starting at `window_start`; a
/// fixed-address program (window at 0) has none.
pub fn range_for_window(window_start: u64) -> Option<(u64, u64)> {
    if window_start == 0 || window_start >> 47 != 0 {
        return None;
    }
    let root = (window_start >> 39) as usize & (ENTRY_COUNT - 1);
    let window = (window_start >> 30) as usize & (ENTRY_COUNT - 1);
    let start = canonical_base(root) + first_entry(window) as u64 * GIB;
    Some((start, start + BIG_AREA_BYTES))
}

/// A range of 4 KiB pages inside the area.
#[derive(Clone, Copy)]
struct Pages {
    first: usize,
    count: usize,
}

impl Pages {
    /// The chunks it touches, each with the bits of the pages inside it.
    fn chunks(self) -> impl Iterator<Item = (usize, [u64; LIVE_WORDS])> {
        let end = self.first + self.count;
        (self.first / CHUNK_PAGES..end.div_ceil(CHUNK_PAGES)).map(move |chunk| {
            let base = chunk * CHUNK_PAGES;
            let from = self.first.max(base) - base;
            let to = end.min(base + CHUNK_PAGES) - base;
            let mut bits = [0u64; LIVE_WORDS];
            for (word, slot) in bits.iter_mut().enumerate() {
                let low = from.max(word * 64);
                let high = to.min(word * 64 + 64);
                if low < high {
                    *slot = (u64::MAX >> (64 - (high - low))) << (low - word * 64);
                }
            }
            (chunk, bits)
        })
    }
}

struct Area {
    base: u64,
    /// The area's first entry in the process's PDPT.
    entries: *mut u64,
    nx_enabled: bool,
}

impl Area {
    fn of(space: &ProcessAddressSpace) -> Option<Self> {
        if space.user_slot == 0 {
            return None;
        }
        let first = first_entry(slot_pdpt(space.user_slot));
        let pdpt = (space.allocation_base + PAGE_SIZE) as usize as *mut u64;
        Some(Self {
            base: canonical_base(slot_root(space.user_slot)) + first as u64 * GIB,
            // SAFETY: the process's own PDPT; `first + DIRECTORIES` <= 512.
            entries: unsafe { pdpt.add(first) },
            nx_enabled: space.nx_enabled,
        })
    }

    fn directory(&self, index: usize) -> Option<*mut u64> {
        if index >= DIRECTORIES {
            return None;
        }
        // SAFETY: one of the area's `DIRECTORIES` PDPT entries.
        let entry = unsafe { core::ptr::read_volatile(self.entries.add(index)) };
        (entry & PRESENT != 0).then_some((entry & ADDRESS_MASK) as usize as *mut u64)
    }

    fn ensure_directory(&self, index: usize) -> bool {
        if self.directory(index).is_some() {
            return true;
        }
        if index >= DIRECTORIES {
            return false;
        }
        let Some(block) = crate::memory::allocate_global_contiguous(DIRECTORY_PAGES, 1) else {
            return false;
        };
        // SAFETY: the block was just allocated and is identity-mapped; the
        // entry is one of the area's.
        unsafe {
            core::ptr::write_bytes(
                block.address() as usize as *mut u8,
                0,
                (DIRECTORY_PAGES * PAGE_SIZE) as usize,
            );
            core::ptr::write_volatile(
                self.entries.add(index),
                block.address() | PRESENT | WRITABLE | USER,
            );
        }
        true
    }

    fn entry(&self, chunk: usize) -> u64 {
        self.directory(chunk / ENTRY_COUNT)
            // SAFETY: an entry of one of the area's directories.
            .map_or(0, |table| unsafe {
                core::ptr::read_volatile(table.add(chunk % ENTRY_COUNT))
            })
    }

    fn set_entry(&self, chunk: usize, entry: u64) {
        if let Some(table) = self.directory(chunk / ENTRY_COUNT) {
            // SAFETY: as in `entry`.
            unsafe { core::ptr::write_volatile(table.add(chunk % ENTRY_COUNT), entry) };
            invalidate(self.base + chunk as u64 * CHUNK_BYTES);
        }
    }

    fn live(&self, chunk: usize) -> [u64; LIVE_WORDS] {
        self.live_pointer(chunk).map_or([0; LIVE_WORDS], |live| {
            // SAFETY: see `live_pointer`.
            unsafe { live.read() }
        })
    }

    fn set_live(&self, chunk: usize, bits: [u64; LIVE_WORDS]) {
        if let Some(live) = self.live_pointer(chunk) {
            // SAFETY: see `live_pointer`.
            unsafe { live.write(bits) };
        }
    }

    /// The chunk's page bits, in the `LIVE_PAGES` after its directory.
    fn live_pointer(&self, chunk: usize) -> Option<*mut [u64; LIVE_WORDS]> {
        let table = self.directory(chunk / ENTRY_COUNT)?;
        // SAFETY: the block is `DIRECTORY_PAGES` long and the bits of entry
        // `chunk % 512` lie inside it.
        Some(unsafe {
            table
                .add(ENTRY_COUNT)
                .cast::<[u64; LIVE_WORDS]>()
                .add(chunk % ENTRY_COUNT)
        })
    }

    fn release_chunk(&self, chunk: usize) {
        let entry = self.entry(chunk);
        if entry == 0 {
            return;
        }
        // The translation goes before the memory does.
        self.set_entry(chunk, 0);
        self.set_live(chunk, [0; LIVE_WORDS]);
        if !crate::memory::primary_release(entry & CHUNK_MASK, CHUNK_PAGES as u64) {
            crate::serial::line("AEROS_BIG_AREA_RELEASE_FAILED");
        }
    }

    /// `pages` pages from `address` on; `None` when they leave the area.
    fn pages(&self, address: u64, pages: usize) -> Option<Pages> {
        let offset = address.checked_sub(self.base)?;
        let first = usize::try_from(offset / PAGE_SIZE).ok()?;
        let end = first.checked_add(pages)?;
        (pages != 0 && offset.is_multiple_of(PAGE_SIZE) && end <= CHUNKS * CHUNK_PAGES).then_some(
            Pages {
                first,
                count: pages,
            },
        )
    }

    fn chunk_of(&self, address: u64) -> Option<usize> {
        let chunk = usize::try_from(address.checked_sub(self.base)? / CHUNK_BYTES).ok()?;
        (chunk < CHUNKS).then_some(chunk)
    }

    fn free_run(&self, chunks: usize) -> Option<usize> {
        let mut run = 0;
        for chunk in 0..CHUNKS {
            run = if self.entry(chunk) == 0 { run + 1 } else { 0 };
            if run == chunks {
                return Some(chunk + 1 - chunks);
            }
        }
        None
    }

    /// Room for `pages` more pages in a chunk with this protection.
    fn shared_room(&self, pages: usize, protection: u8) -> Option<(usize, usize)> {
        (0..CHUNKS).find_map(|chunk| {
            let entry = self.entry(chunk);
            if entry == 0 || soft_protection(entry) != protection & 7 {
                return None;
            }
            let live = self.live(chunk);
            let used: u32 = live.iter().map(|word| word.count_ones()).sum();
            if used as usize + pages > CHUNK_PAGES {
                return None;
            }
            let mut run = 0;
            (0..CHUNK_PAGES).find_map(|page| {
                run = if live[page / 64] & (1 << (page % 64)) == 0 {
                    run + 1
                } else {
                    0
                };
                (run == pages).then(|| (chunk, page + 1 - pages))
            })
        })
    }

    /// Gives out free pages of a chunk that is in use already.
    fn share(&self, chunk: usize, page: usize, pages: usize) -> Option<u64> {
        let range = Pages {
            first: chunk * CHUNK_PAGES + page,
            count: pages,
        };
        let (_, bits) = range.chunks().next()?;
        let entry = self.entry(chunk);
        if entry & CLEARED != 0 {
            // What an earlier mapping left there.
            for page in page..page + pages {
                // SAFETY: a page of the chunk's own identity-mapped memory,
                // mapped by nothing in the program.
                unsafe { super::zero_page((entry & CHUNK_MASK) + page as u64 * PAGE_SIZE) };
            }
        }
        let mut live = self.live(chunk);
        live.iter_mut()
            .zip(bits)
            .for_each(|(live, bits)| *live |= bits);
        self.set_live(chunk, live);
        Some(self.base + range.first as u64 * PAGE_SIZE)
    }

    fn map_at(&self, start: usize, pages: usize, protection: u8) -> bool {
        let chunks = pages.div_ceil(CHUNK_PAGES);
        let directories = start / ENTRY_COUNT..(start + chunks).div_ceil(ENTRY_COUNT);
        if !directories.into_iter().all(|d| self.ensure_directory(d)) {
            return false;
        }
        let range = Pages {
            first: start * CHUNK_PAGES,
            count: pages,
        };
        for (chunk, bits) in range.chunks() {
            let Some(memory) =
                crate::memory::primary_allocate(CHUNK_PAGES as u64, CHUNK_PAGES as u64)
            else {
                (start..chunk).for_each(|taken| self.release_chunk(taken));
                return false;
            };
            self.set_entry(chunk, RESERVED | memory | with_protection(protection));
            self.set_live(chunk, bits);
        }
        true
    }

    /// The entry of a chunk whose memory is ready to use.
    fn ready_entry(&self, memory: u64, protection: u8) -> u64 {
        let access = if protection & 7 == 0 {
            RESERVED
        } else {
            translate_protection(protection, self.nx_enabled) | HUGE
        };
        memory | access | CLEARED | with_protection(protection)
    }

    /// Makes the chunk present, clearing its memory the first time.
    fn populate(&self, chunk: usize) -> bool {
        let entry = self.entry(chunk);
        if entry & PRESENT != 0 {
            return true;
        }
        let protection = soft_protection(entry);
        if entry & RESERVED == 0 || protection & 7 == 0 {
            return false;
        }
        let memory = entry & CHUNK_MASK;
        if entry & CLEARED == 0 {
            // SAFETY: the chunk's own identity-mapped memory, not yet
            // visible to the program.
            unsafe { core::ptr::write_bytes(memory as usize as *mut u8, 0, CHUNK_BYTES as usize) };
        }
        self.set_entry(chunk, self.ready_entry(memory, protection));
        true
    }
}

fn covers(outer: [u64; LIVE_WORDS], inner: [u64; LIVE_WORDS]) -> bool {
    outer
        .iter()
        .zip(inner)
        .all(|(outer, inner)| inner & !outer == 0)
}

/// Whether `address` lies in the process's big area.
pub fn contains(space: &ProcessAddressSpace, address: u64) -> bool {
    Area::of(space).is_some_and(|area| area.chunk_of(address).is_some())
}

/// Whether a request should come here although the window may have room.
pub fn preferred(space: &ProcessAddressSpace, pages: usize) -> bool {
    pages >= LARGE_PAGES
        && Area::of(space)
            .is_some_and(|area| (0..DIRECTORIES).any(|index| area.directory(index).is_some()))
}

/// Maps `pages` private zeroed pages, or `None` when the request is too big
/// for the area or would leave too little memory.
pub fn map(space: &ProcessAddressSpace, pages: usize, protection: u8) -> Option<u64> {
    if !(1..=CHUNKS * CHUNK_PAGES).contains(&pages) || protection & 7 == 0 {
        return None;
    }
    let area = Area::of(space)?;
    if pages < LARGE_PAGES
        && let Some((chunk, page)) = area.shared_room(pages, protection)
    {
        return area.share(chunk, page, pages);
    }
    let chunks = pages.div_ceil(CHUNK_PAGES);
    let free = crate::memory::TRACKED_FREE_PAGES.load(Ordering::Relaxed);
    let keep = crate::memory::TRACKED_TOTAL_PAGES.load(Ordering::Relaxed) / KEEP_FREE_DIVISOR;
    if free < (chunks * CHUNK_PAGES) as u64 + keep {
        return None;
    }
    let start = area.free_run(chunks)?;
    area.map_at(start, pages, protection)
        .then(|| area.base + start as u64 * CHUNK_BYTES)
}

/// First touch of a chunk (or a kernel access to one that is not ready).
pub fn populate(space: &ProcessAddressSpace, address: u64) -> bool {
    Area::of(space).is_some_and(|area| {
        area.chunk_of(address)
            .is_some_and(|chunk| area.populate(chunk))
    })
}

/// Unmaps a range; a chunk's memory goes back with its last mapped page.
pub fn unmap(space: &ProcessAddressSpace, address: u64, pages: usize) -> bool {
    let Some(area) = Area::of(space) else {
        return false;
    };
    let Some(range) = area.pages(address, pages) else {
        return false;
    };
    for (chunk, bits) in range.chunks() {
        if area.entry(chunk) == 0 {
            continue;
        }
        let mut live = area.live(chunk);
        live.iter_mut()
            .zip(bits)
            .for_each(|(live, bits)| *live &= !bits);
        if live == [0; LIVE_WORDS] {
            area.release_chunk(chunk);
        } else {
            area.set_live(chunk, live);
        }
    }
    true
}

/// `madvise(MADV_DONTNEED)`: the range reads as zero from now on.
pub fn discard(space: &ProcessAddressSpace, address: u64, pages: usize) -> bool {
    let Some(area) = Area::of(space) else {
        return false;
    };
    let Some(range) = area.pages(address, pages) else {
        return false;
    };
    for (chunk, bits) in range.chunks() {
        let entry = area.entry(chunk);
        if entry & CLEARED == 0 {
            continue;
        }
        let memory = entry & CHUNK_MASK;
        for page in (0..CHUNK_PAGES).filter(|page| bits[page / 64] & (1 << (page % 64)) != 0) {
            // SAFETY: a page of the chunk's own identity-mapped memory.
            unsafe { super::zero_page(memory + page as u64 * PAGE_SIZE) };
        }
    }
    true
}

/// Changes the protection of whole chunks; a range that would leave mapped
/// pages of a chunk with another protection is refused.
pub fn protect(space: &ProcessAddressSpace, address: u64, pages: usize, protection: u8) -> bool {
    let Some(area) = Area::of(space) else {
        return false;
    };
    let Some(range) = area.pages(address, pages) else {
        return false;
    };
    let allowed = range.chunks().all(|(chunk, bits)| {
        let live = area.live(chunk);
        covers(live, bits)
            && (covers(bits, live) || soft_protection(area.entry(chunk)) == protection & 7)
    });
    if !allowed {
        return false;
    }
    for (chunk, _) in range.chunks() {
        let entry = area.entry(chunk);
        let memory = entry & CHUNK_MASK;
        area.set_entry(
            chunk,
            if entry & CLEARED != 0 {
                area.ready_entry(memory, protection)
            } else {
                RESERVED | memory | with_protection(protection)
            },
        );
    }
    true
}

/// The physical address behind `address`, when its chunk is ready.
pub fn translate(space: &ProcessAddressSpace, address: u64) -> Option<u64> {
    let area = Area::of(space)?;
    let entry = area.entry(area.chunk_of(address)?);
    (entry & PRESENT != 0).then(|| (entry & CHUNK_MASK) + address % CHUNK_BYTES)
}

/// Copies `source` to `address` (file contents going into a new mapping).
pub fn write(space: &ProcessAddressSpace, address: u64, source: &[u8]) -> bool {
    let mut written = 0;
    while let Some(rest) = source.get(written..).filter(|rest| !rest.is_empty()) {
        let Some(at) = address.checked_add(written as u64) else {
            return false;
        };
        if !populate(space, at) {
            return false;
        }
        let Some(physical) = translate(space, at) else {
            return false;
        };
        let count = rest.len().min((CHUNK_BYTES - at % CHUNK_BYTES) as usize);
        // SAFETY: `count` bytes inside one present chunk of the process.
        unsafe {
            core::ptr::copy_nonoverlapping(rest.as_ptr(), physical as usize as *mut u8, count)
        };
        written += count;
    }
    true
}

/// Pages of memory the area holds.
pub fn held_pages(space: &ProcessAddressSpace) -> u64 {
    Area::of(space).map_or(0, |area| {
        (0..CHUNKS).filter(|chunk| area.entry(*chunk) != 0).count() as u64 * CHUNK_PAGES as u64
    })
}

/// Calls `visit(start, end, protection)` for each mapped run, ascending.
pub fn regions(space: &ProcessAddressSpace, visit: &mut dyn FnMut(u64, u64, u8)) {
    let Some(area) = Area::of(space) else {
        return;
    };
    let mut run: Option<(u64, u64, u8)> = None;
    for chunk in (0..CHUNKS).filter(|chunk| area.entry(*chunk) != 0) {
        let live = area.live(chunk);
        let base = area.base + chunk as u64 * CHUNK_BYTES;
        let protection = soft_protection(area.entry(chunk));
        for page in (0..CHUNK_PAGES).filter(|page| live[page / 64] & (1 << (page % 64)) != 0) {
            let at = base + page as u64 * PAGE_SIZE;
            match run.as_mut() {
                Some((_, end, same)) if *end == at && *same == protection => *end += PAGE_SIZE,
                _ => {
                    if let Some((start, end, protection)) = run.take() {
                        visit(start, end, protection);
                    }
                    run = Some((at, at + PAGE_SIZE, protection));
                }
            }
        }
    }
    if let Some((start, end, protection)) = run {
        visit(start, end, protection);
    }
}

/// Gives everything back: the chunks, then the directories.
pub fn release_all(space: &ProcessAddressSpace) {
    let Some(area) = Area::of(space) else {
        return;
    };
    for index in 0..DIRECTORIES {
        let Some(table) = area.directory(index) else {
            continue;
        };
        (index * ENTRY_COUNT..(index + 1) * ENTRY_COUNT)
            .for_each(|chunk| area.release_chunk(chunk));
        // SAFETY: the area's own PDPT entry; the directory is empty now.
        unsafe { core::ptr::write_volatile(area.entries.add(index), 0) };
        invalidate(area.base + index as u64 * GIB);
        crate::memory::release_global_contiguous_unwiped(table as usize as u64, DIRECTORY_PAGES);
    }
}

/// Maps across a 1 GiB boundary, unmaps in parts and checks that refusals
/// and teardown give back every page.
#[cfg(feature = "boot-test")]
pub fn self_test(state: &super::PagingState) -> bool {
    let free = || crate::memory::TRACKED_FREE_PAGES.load(Ordering::Relaxed);
    let before = free();
    let program: [u8; 7] = [0xb8, 0x00, 0x00, 0x00, 0x00, 0xcd, 0x80];
    let Some(space) = super::create_process(state, &program) else {
        return false;
    };
    let outcome = (|| {
        let area = Area::of(&space)?;
        let (start, end) = range_for_window(super::process_virtual_base(space.user_slot))?;
        let window = super::process_virtual_base(space.user_slot);
        let apart = end <= window || start >= super::process_reserved_end(window);
        // Two whole chunks and 10 pages, the second in the next directory.
        let pages = 2 * CHUNK_PAGES + 10;
        let crossing = area.map_at(ENTRY_COUNT - 1, pages, 3);
        let address = area.base + (ENTRY_COUNT as u64 - 1) * CHUNK_BYTES;
        let lazy = translate(&space, address).is_none();
        let last = address + (pages as u64 - 1) * PAGE_SIZE;
        let written = write(&space, address + CHUNK_BYTES - 2, &[1, 2, 3, 4])
            && write(&space, last, &[9]);
        let byte = |at: u64| {
            // SAFETY: `translate` gives memory the process holds.
            translate(&space, at)
                .map(|at| unsafe { core::ptr::read_volatile(at as usize as *const u8) })
        };
        let read_back = byte(address + CHUNK_BYTES - 1) == Some(2)
            && byte(address + CHUNK_BYTES) == Some(3)
            && byte(address) == Some(0)
            && byte(last) == Some(9);
        let mut runs = 0;
        let mut spanned = 0;
        regions(&space, &mut |from, to, _| {
            runs += 1;
            spanned += (to - from) / PAGE_SIZE;
        });
        let listed = runs == 1 && spanned == pages as u64;
        // Half a chunk stays, the other half takes the memory with it.
        let half = CHUNK_PAGES / 2;
        let held = held_pages(&space);
        let kept = unmap(&space, address, half) && held_pages(&space) == held;
        let gone = unmap(&space, address + half as u64 * PAGE_SIZE, half)
            && held_pages(&space) == held - CHUNK_PAGES as u64
            && translate(&space, address).is_none()
            && !populate(&space, address);
        let guarded = !protect(&space, last, 1, 1)
            && protect(&space, address + 2 * CHUNK_BYTES, 10, 1)
            && soft_protection(area.entry(ENTRY_COUNT + 1)) == 1;
        // Small requests share one chunk, and a page given out again is clean.
        let held = held_pages(&space);
        let small = map(&space, 3, 3)?;
        let next = map(&space, 2, 3)?;
        let one_chunk = held_pages(&space) == held + CHUNK_PAGES as u64
            && next == small + 3 * PAGE_SIZE
            && preferred(&space, LARGE_PAGES)
            && !preferred(&space, LARGE_PAGES - 1);
        let dirtied = write(&space, small + PAGE_SIZE, &[7; 16])
            && write(&space, next, &[8])
            && unmap(&space, small, 3);
        let again = map(&space, 2, 3) == Some(small)
            && byte(small + PAGE_SIZE) == Some(0)
            && byte(next) == Some(8)
            // Another protection needs its own chunk.
            && map(&space, 1, 1).is_some_and(|at| at / CHUNK_BYTES != small / CHUNK_BYTES);
        let shared = one_chunk && dirtied && again;
        let refused = map(&space, CHUNKS * CHUNK_PAGES + 1, 3).is_none()
            && map(&space, usize::try_from(free()).ok()?.max(LARGE_PAGES), 3).is_none()
            && map(&space, 0, 3).is_none()
            && !unmap(&space, end - PAGE_SIZE, 2);
        let no_fork = super::fork_process(&space).is_none();
        crate::serial::format(format_args!(
            "AEROS_BIG_AREA apart={apart} crosses_gib={crossing} lazy={lazy} written={written} read_back={read_back} listed={listed} partial_unmap={kept} freed={gone} protect={guarded} small_shared={shared} limits={refused} fork_refused={no_fork}"
        ));
        Some(
            apart
                && crossing
                && lazy
                && written
                && read_back
                && listed
                && kept
                && gone
                && guarded
                && shared
                && refused
                && no_fork,
        )
    })()
    .unwrap_or(false);
    let destroyed = super::destroy_process(&space);
    let returned = free() == before;
    crate::serial::format(format_args!(
        " returned={returned} verified={}\n",
        outcome && destroyed && returned
    ));
    outcome && destroyed && returned
}
