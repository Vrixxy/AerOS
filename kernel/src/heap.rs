use core::alloc::Layout;
use core::ptr::NonNull;

use crate::sync::TicketLock;

const PAGE: usize = 4096;
/// The heap grows by at least this much, in pieces of `GROW_PIECE` pages.
const GROW_STEP: usize = 16 << 20;
const GROW_PIECE: u64 = 1024;
const HEADER_CHECK: usize = 0xa3e0_7c51_96d2_4bf8;

#[repr(C)]
struct FreeNode {
    size: usize,
    next: *mut FreeNode,
}

#[repr(C)]
struct AllocationHeader {
    block_start: usize,
    block_size: usize,
    check: usize,
}

/// The heap's invariant, which every `unsafe` block below relies on: `head`
/// starts a list of `FreeNode`s, each written by `insert_region` inside
/// `base..end`, sorted by address, not overlapping and not overlapping any
/// live allocation; every live block starts with an `AllocationHeader`
/// carrying `HEADER_CHECK`. Only code holding the `KernelHeap` lock touches
/// any of it.
struct HeapState {
    head: *mut FreeNode,
    base: usize,
    end: usize,
    total: usize,
    free: usize,
    active: usize,
}

// SAFETY: the raw pointers only point into the heap region, which belongs to
// whoever holds the lock, not to a thread.
unsafe impl Send for HeapState {}

impl HeapState {
    const fn empty() -> Self {
        Self {
            head: core::ptr::null_mut(),
            base: 0,
            end: 0,
            total: 0,
            free: 0,
            active: 0,
        }
    }

    /// # Safety
    /// `base..+size` is mapped, writable and used by nothing else.
    unsafe fn initialize(&mut self, base: usize, size: usize) -> bool {
        let start = align_up(base, core::mem::align_of::<FreeNode>());
        let Some(raw_end) = base.checked_add(size) else {
            return false;
        };
        let end = align_down(raw_end, core::mem::align_of::<FreeNode>());
        if end <= start || end - start < core::mem::size_of::<FreeNode>() {
            return false;
        }
        self.head = core::ptr::null_mut();
        self.base = start;
        self.end = end;
        self.total = end - start;
        self.free = end - start;
        self.active = 0;
        // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
        unsafe {
            self.insert_region(start, end - start);
        }
        true
    }

    /// Adds `size` bytes right after the end of the heap.
    ///
    /// # Safety
    /// They are mapped, writable, wiped and used by nothing else, and the
    /// caller holds the heap lock.
    unsafe fn extend(&mut self, size: usize) {
        let start = self.end;
        self.end += size;
        self.total += size;
        self.free += size;
        // SAFETY: the new end of the heap, free by the caller's promise.
        unsafe { self.insert_region(start, size) };
    }

    /// # Safety
    /// The invariant on `HeapState` holds (the caller holds the heap lock).
    unsafe fn allocate(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        let requested = layout.size().max(1);
        let alignment = layout
            .align()
            .max(core::mem::align_of::<AllocationHeader>());
        let header_size = core::mem::size_of::<AllocationHeader>();
        let node_size = core::mem::size_of::<FreeNode>();
        let mut previous: *mut FreeNode = core::ptr::null_mut();
        let mut current = self.head;
        while !current.is_null() {
            let region_start = current as usize;
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            let region_size = unsafe { (*current).size };
            let region_end = region_start.checked_add(region_size)?;
            let user = align_up(region_start.checked_add(header_size)?, alignment);
            let header_address = user.checked_sub(header_size)?;
            let requested_end = user.checked_add(requested)?;
            if requested_end > region_end {
                previous = current;
                // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
                current = unsafe { (*current).next };
                continue;
            }
            let prefix = header_address - region_start;
            let block_start = if prefix >= node_size {
                header_address
            } else {
                region_start
            };
            let suffix = region_end - requested_end;
            let block_end = if suffix >= node_size {
                requested_end
            } else {
                region_end
            };
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            let next = unsafe { (*current).next };
            if previous.is_null() {
                self.head = next;
            } else {
                // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
                unsafe {
                    (*previous).next = next;
                }
            }
            if block_start > region_start {
                // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
                unsafe {
                    self.insert_region(region_start, block_start - region_start);
                }
            }
            if block_end < region_end {
                // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
                unsafe {
                    self.insert_region(block_end, region_end - block_end);
                }
            }
            let block_size = block_end - block_start;
            let header = header_address as *mut AllocationHeader;
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            unsafe {
                core::ptr::write(
                    header,
                    AllocationHeader {
                        block_start,
                        block_size,
                        check: user ^ block_start ^ block_size ^ HEADER_CHECK,
                    },
                );
            }
            self.free = self.free.saturating_sub(block_size);
            self.active = self.active.saturating_add(1);
            return NonNull::new(user as *mut u8);
        }
        None
    }

    /// # Safety
    /// The invariant on `HeapState` holds (the caller holds the heap lock).
    unsafe fn deallocate(&mut self, pointer: NonNull<u8>) -> bool {
        let user = pointer.as_ptr() as usize;
        let header_size = core::mem::size_of::<AllocationHeader>();
        if user < self.base.saturating_add(header_size) || user >= self.end {
            return false;
        }
        let header_address = user - header_size;
        // SAFETY: `user` is inside the heap (checked above), so the header
        // slot before it is heap memory; nothing in it is trusted until the
        // check word and bounds below match.
        let header = unsafe { &mut *(header_address as *mut AllocationHeader) };
        let expected = user ^ header.block_start ^ header.block_size ^ HEADER_CHECK;
        if header.check != expected
            || header.block_start < self.base
            || header.block_size < header_size
            || header
                .block_start
                .checked_add(header.block_size)
                .is_none_or(|end| end > self.end)
        {
            return false;
        }
        let block_start = header.block_start;
        let block_size = header.block_size;
        header.check = 0;
        // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
        if unsafe { self.overlaps_free(block_start, block_size) } {
            return false;
        }
        // Wipe the whole block before it goes back on the free list. Callers
        // hand this allocator process stacks, FPU save areas and other
        // buffers that can carry sensitive data (key material, password
        // bytes not yet reached by their own `wipe`, decrypted file
        // contents); without this, that data sits untouched in memory that
        // is nominally "free" until some unrelated future allocation
        // happens to land on top of it and overwrite it. `insert_region`
        // immediately writes its own `FreeNode { size, next }` over the
        // first 16 bytes of this range, which is fine - that's free-list
        // bookkeeping, not user data.
        // SAFETY: the block the checked header describes, inside `base..end`
        // and not on the free list (checked just above).
        unsafe {
            core::ptr::write_bytes(block_start as *mut u8, 0, block_size);
        }
        // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
        unsafe {
            self.insert_region(block_start, block_size);
        }
        self.free = self.free.saturating_add(block_size);
        self.active = self.active.saturating_sub(1);
        true
    }

    /// # Safety
    /// The invariant on `HeapState` holds (the caller holds the heap lock).
    unsafe fn insert_region(&mut self, start: usize, size: usize) {
        let node = start as *mut FreeNode;
        // SAFETY: `start..+size` is heap memory no live allocation or free
        // node uses (the caller's contract), big enough for a `FreeNode`.
        unsafe {
            core::ptr::write(
                node,
                FreeNode {
                    size,
                    next: core::ptr::null_mut(),
                },
            );
        }
        if self.head.is_null() || start < self.head as usize {
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            unsafe {
                (*node).next = self.head;
            }
            self.head = node;
        } else {
            let mut current = self.head;
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            unsafe {
                while !(*current).next.is_null() && ((*current).next as usize) < start {
                    current = (*current).next;
                }
                (*node).next = (*current).next;
                (*current).next = node;
            }
        }
        // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
        unsafe {
            self.coalesce();
        }
    }

    /// # Safety
    /// The invariant on `HeapState` holds (the caller holds the heap lock).
    unsafe fn coalesce(&mut self) {
        let mut current = self.head;
        while !current.is_null() {
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            let next = unsafe { (*current).next };
            if next.is_null() {
                break;
            }
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            let current_end = (current as usize).saturating_add(unsafe { (*current).size });
            if current_end == next as usize {
                unsafe {
                    (*current).size = (*current).size.saturating_add((*next).size);
                    (*current).next = (*next).next;
                }
            } else {
                current = next;
            }
        }
    }

    /// # Safety
    /// The invariant on `HeapState` holds (the caller holds the heap lock).
    unsafe fn overlaps_free(&self, start: usize, size: usize) -> bool {
        let Some(end) = start.checked_add(size) else {
            return true;
        };
        let mut current = self.head;
        while !current.is_null() {
            let free_start = current as usize;
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            let free_end = free_start.saturating_add(unsafe { (*current).size });
            if start < free_end && end > free_start {
                return true;
            }
            // SAFETY: free-list nodes and blocks inside `base..end`, per the invariant on `HeapState`.
            current = unsafe { (*current).next };
        }
        false
    }
}

#[derive(Clone, Copy)]
pub struct HeapStats {
    pub total_bytes: usize,
    pub free_bytes: usize,
    pub active_allocations: usize,
}

pub struct KernelHeap {
    state: TicketLock<HeapState>,
}

impl KernelHeap {
    pub const fn new() -> Self {
        Self {
            state: TicketLock::new(HeapState::empty()),
        }
    }

    /// # Safety
    /// `base..base + size` must be mapped, writable and used by nothing else
    /// for as long as the heap exists.
    pub unsafe fn initialize(&self, base: usize, size: usize) -> bool {
        // SAFETY: the caller's promise above.
        unsafe { self.state.lock().initialize(base, size) }
    }

    pub fn allocate(&self, layout: Layout) -> Option<NonNull<u8>> {
        // Another processor can take what one round added.
        for _ in 0..3 {
            // SAFETY: under the lock, with the invariant on `HeapState`.
            let found = unsafe { self.state.lock().allocate(layout) };
            if found.is_some() || !self.grow(layout) {
                return found;
            }
        }
        None
    }

    /// Adds memory for at least `layout` at the end of the heap; false when
    /// there is none or the heap has all it may have.
    fn grow(&self, layout: Layout) -> bool {
        let wanted = layout
            .size()
            .saturating_add(layout.align())
            .saturating_add(GROW_PIECE as usize * PAGE)
            .max(GROW_STEP);
        let mut gained = 0usize;
        while gained < wanted {
            let mut pages = GROW_PIECE;
            let piece = loop {
                match crate::memory::heap_piece(pages) {
                    Some(address) => break address,
                    None if pages > 16 => pages /= 4,
                    None => return gained > 0,
                }
            };
            let bytes = pages as usize * PAGE;
            let added = crate::acpi_events::without_interrupts(|| {
                let mut state = self.state.lock();
                let mapped = crate::arch::paging::extend_heap(state.end, piece, pages);
                if mapped {
                    // SAFETY: mapped just now, wiped by `heap_piece`, ours alone.
                    unsafe { state.extend(bytes) };
                }
                mapped
            });
            if !added {
                crate::memory::give_heap_piece_back(piece, pages);
                return gained > 0;
            }
            gained += bytes;
        }
        true
    }

    /// What the heap may have at most, and what of it is free or can still be
    /// had by growing.
    pub fn reach(&self) -> (usize, usize) {
        let now = self.stats();
        let most = crate::arch::paging::heap_limit().max(now.total_bytes);
        let more = (most - now.total_bytes).min(crate::memory::heap_supply());
        (most, now.free_bytes + more)
    }

    /// Asks for more than the whole heap holds, so it has to grow, and checks
    /// that every page of it is its own: what was kept, freed and counted.
    #[cfg(feature = "boot-test")]
    pub fn growth_test(&self) -> (bool, bool, bool) {
        const NONE: (bool, bool, bool) = (false, false, false);
        let before = self.stats();
        let Ok(layout) = Layout::from_size_align(before.total_bytes + PAGE, PAGE) else {
            return NONE;
        };
        let Some(block) = self.allocate(layout) else {
            return NONE;
        };
        let pages = layout.size() / PAGE;
        let words = PAGE / 8;
        // SAFETY: the block just allocated, `pages` whole pages, page-aligned.
        let all =
            unsafe { core::slice::from_raw_parts_mut(block.as_ptr().cast::<u64>(), pages * words) };
        for (index, word) in all.iter_mut().enumerate() {
            *word = index as u64 ^ 0x5a5a_0000_0000_a5a5;
        }
        let kept = all
            .iter()
            .enumerate()
            .all(|(index, word)| *word == index as u64 ^ 0x5a5a_0000_0000_a5a5);
        let freed = self.deallocate(block);
        let after = self.stats();
        let counted = after.total_bytes > before.total_bytes
            && after.active_allocations == before.active_allocations
            && after.total_bytes - after.free_bytes == before.total_bytes - before.free_bytes;
        (kept, freed, counted)
    }

    pub fn deallocate(&self, pointer: NonNull<u8>) -> bool {
        // SAFETY: under the lock; `deallocate` checks the header and the
        // free list before trusting `pointer`.
        unsafe { self.state.lock().deallocate(pointer) }
    }

    pub fn stats(&self) -> HeapStats {
        let state = self.state.lock();
        HeapStats {
            total_bytes: state.total,
            free_bytes: state.free,
            active_allocations: state.active,
        }
    }

    pub fn self_test(&self) -> bool {
        let before = self.stats();
        let Some(first) = self.allocate(Layout::from_size_align(37, 8).unwrap()) else {
            return false;
        };
        let Some(second) = self.allocate(Layout::from_size_align(4096, 4096).unwrap()) else {
            return false;
        };
        let Some(third) = self.allocate(Layout::from_size_align(113, 64).unwrap()) else {
            return false;
        };
        if first.as_ptr() as usize & 7 != 0
            || second.as_ptr() as usize & 4095 != 0
            || third.as_ptr() as usize & 63 != 0
        {
            return false;
        }
        // SAFETY: three live allocations of these sizes.
        unsafe {
            core::ptr::write_bytes(first.as_ptr(), 0xa3, 37);
            core::ptr::write_bytes(second.as_ptr(), 0x5c, 4096);
            core::ptr::write_bytes(third.as_ptr(), 0x71, 113);
        }
        let released = self.deallocate(second) && self.deallocate(first) && self.deallocate(third);
        let after = self.stats();
        // The user pointer always sits at least `size_of::<AllocationHeader>()`
        // (24 bytes) past the block's start, and `insert_region` only
        // overwrites the first 16 bytes of a freed block with its
        // `FreeNode` linkage - so if zero-on-free is working, the byte at
        // each returned pointer's own address must read back as 0 even
        // though we just filled it with a non-zero pattern above.
        // SAFETY: freed but still inside the heap region, which stays mapped.
        let wiped = unsafe {
            first.as_ptr().read() == 0 && second.as_ptr().read() == 0 && third.as_ptr().read() == 0
        };
        released
            && wiped
            && after.total_bytes == before.total_bytes
            && after.free_bytes == before.free_bytes
            && after.active_allocations == 0
    }
}

pub static HEAP: KernelHeap = KernelHeap::new();

fn align_up(value: usize, alignment: usize) -> usize {
    value.saturating_add(alignment - 1) & !(alignment - 1)
}

fn align_down(value: usize, alignment: usize) -> usize {
    value & !(alignment - 1)
}
