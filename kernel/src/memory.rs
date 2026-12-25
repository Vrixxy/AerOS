use crate::sync::TicketLock;

const PAGE_SIZE: u64 = 4096;
/// Memory below this is never handed out. Besides the legacy area, it is the
/// part of the identity map a fixed-address (`ET_EXEC`) program's window
/// replaces in its own page tables (see `paging::LOW_WINDOW_END`), so nothing
/// the kernel allocates may live there.
const LOW_MEMORY_LIMIT: u64 = crate::arch::paging::LOW_WINDOW_END;
const MAX_MEMORY_REGIONS: usize = 256;
const MAX_FREE_RANGES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryKind {
    Usable,
    BootReclaimable,
    /// Taken by whoever started this kernel (and by the kernel's own image).
    Loader,
    Runtime,
    AcpiReclaimable,
    AcpiNvs,
    Mmio,
    Persistent,
    Unusable,
    Reserved,
}

#[derive(Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub pages: u64,
    pub kind: MemoryKind,
}

impl MemoryRegion {
    const EMPTY: Self = Self {
        start: 0,
        pages: 0,
        kind: MemoryKind::Reserved,
    };

    pub fn end(self) -> Option<u64> {
        self.pages
            .checked_mul(PAGE_SIZE)
            .and_then(|size| self.start.checked_add(size))
    }
}

#[derive(Clone, Copy)]
pub struct BootMemoryMap {
    regions: [MemoryRegion; MAX_MEMORY_REGIONS],
    count: usize,
    usable_pages: u64,
    reclaimable_pages: u64,
    /// The firmware's share of `reclaimable_pages`; the rest is the loader's.
    firmware_pages: u64,
    dropped: usize,
}

impl BootMemoryMap {
    pub const fn empty() -> Self {
        Self {
            regions: [MemoryRegion::EMPTY; MAX_MEMORY_REGIONS],
            count: 0,
            usable_pages: 0,
            reclaimable_pages: 0,
            firmware_pages: 0,
            dropped: 0,
        }
    }

    pub fn push_uefi(&mut self, raw_kind: u32, start: u64, pages: u64) {
        if pages == 0 || start & (PAGE_SIZE - 1) != 0 {
            self.dropped += 1;
            return;
        }
        let kind = match raw_kind {
            1 | 2 => MemoryKind::Loader,
            3 | 4 => MemoryKind::BootReclaimable,
            5 | 6 => MemoryKind::Runtime,
            7 => MemoryKind::Usable,
            8 => MemoryKind::Unusable,
            9 => MemoryKind::AcpiReclaimable,
            10 => MemoryKind::AcpiNvs,
            11 | 12 => MemoryKind::Mmio,
            14 => MemoryKind::Persistent,
            _ => MemoryKind::Reserved,
        };
        if kind == MemoryKind::Usable {
            self.usable_pages = self.usable_pages.saturating_add(pages);
        }
        if matches!(kind, MemoryKind::BootReclaimable | MemoryKind::Loader) {
            self.reclaimable_pages = self.reclaimable_pages.saturating_add(pages);
            if kind == MemoryKind::BootReclaimable {
                self.firmware_pages = self.firmware_pages.saturating_add(pages);
            }
        }
        if self.count > 0 {
            let previous = &mut self.regions[self.count - 1];
            if previous.kind == kind && previous.end() == Some(start) {
                previous.pages = previous.pages.saturating_add(pages);
                return;
            }
        }
        if self.count == MAX_MEMORY_REGIONS {
            self.dropped += 1;
            return;
        }
        self.regions[self.count] = MemoryRegion { start, pages, kind };
        self.count += 1;
    }

    pub fn regions(&self) -> &[MemoryRegion] {
        &self.regions[..self.count]
    }

    pub fn region_count(&self) -> usize {
        self.count
    }

    pub fn usable_pages(&self) -> u64 {
        self.usable_pages
    }

    pub fn reclaimable_pages(&self) -> u64 {
        self.reclaimable_pages
    }

    pub fn firmware_pages(&self) -> u64 {
        self.firmware_pages
    }

    pub fn dropped_regions(&self) -> usize {
        self.dropped
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PhysFrame(u64);

impl PhysFrame {
    pub fn address(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy)]
struct Range {
    start: u64,
    end: u64,
}

impl Range {
    const EMPTY: Self = Self { start: 0, end: 0 };

    fn contains(self, address: u64) -> bool {
        address >= self.start && address < self.end
    }
}

#[derive(Clone, Copy)]
pub struct AllocatorStats {
    pub free_pages: u64,
    pub allocated_pages: u64,
    pub free_ranges: usize,
    pub managed_regions: usize,
}

pub struct FrameAllocator {
    managed: [Range; MAX_MEMORY_REGIONS],
    managed_count: usize,
    free: [Range; MAX_FREE_RANGES],
    free_count: usize,
    free_pages: u64,
    allocated_pages: u64,
    /// Mirrors its free-page count into `TRACKED_FREE_PAGES` (the main allocator).
    tracked: bool,
}

/// Free pages of the tracked (main) allocator, readable from anywhere.
pub static TRACKED_FREE_PAGES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);
/// Total pages the tracked allocator manages (free plus allocated at `track`).
pub static TRACKED_TOTAL_PAGES: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

impl FrameAllocator {
    /// Makes this allocator the one the system monitor reports on.
    pub fn track(&mut self) {
        self.tracked = true;
        TRACKED_TOTAL_PAGES.store(
            self.free_pages + self.allocated_pages,
            core::sync::atomic::Ordering::Relaxed,
        );
        self.publish();
    }

    fn publish(&self) {
        if self.tracked {
            TRACKED_FREE_PAGES.store(self.free_pages, core::sync::atomic::Ordering::Relaxed);
        }
    }

    /// The (start, end) byte ranges of RAM this allocator manages.
    pub fn managed_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.managed[..self.managed_count]
            .iter()
            .map(|range| (range.start, range.end))
    }

    const EMPTY: Self = Self {
        managed: [Range::EMPTY; MAX_MEMORY_REGIONS],
        managed_count: 0,
        free: [Range::EMPTY; MAX_FREE_RANGES],
        free_count: 0,
        free_pages: 0,
        allocated_pages: 0,
        tracked: false,
    };

    /// Notes a new range as ours, as one with those it touches: free memory
    /// is joined across such a border, and a block that lies on it has to be
    /// taken back too. The caller made sure there is room.
    fn manage(&mut self, mut range: Range) {
        while let Some(index) = self.managed[..self.managed_count]
            .iter()
            .position(|known| known.end == range.start || known.start == range.end)
        {
            let known = self.managed[index];
            range.start = range.start.min(known.start);
            range.end = range.end.max(known.end);
            self.managed_count -= 1;
            self.managed[index] = self.managed[self.managed_count];
        }
        self.managed[self.managed_count] = range;
        self.managed_count += 1;
    }

    pub fn from_map(map: &BootMemoryMap) -> Self {
        let mut allocator = Self::EMPTY;
        for region in map.regions() {
            if region.kind != MemoryKind::Usable {
                continue;
            }
            let start = align_up(region.start.max(LOW_MEMORY_LIMIT), PAGE_SIZE);
            let Some(end) = region.end().map(|value| align_down(value, PAGE_SIZE)) else {
                continue;
            };
            if start >= end
                || allocator.managed_count == MAX_MEMORY_REGIONS
                || allocator.free_count == MAX_FREE_RANGES
            {
                continue;
            }
            let range = Range { start, end };
            allocator.manage(range);
            allocator.free[allocator.free_count] = range;
            allocator.free_count += 1;
            allocator.free_pages = allocator
                .free_pages
                .saturating_add((end - start) / PAGE_SIZE);
        }
        allocator.sort_free();
        allocator.coalesce_free();
        allocator
    }

    /// Adds memory nobody uses any more. False when it overlaps what is
    /// managed already, or there is no room to note it.
    pub fn adopt(&mut self, start: u64, end: u64) -> bool {
        if start < LOW_MEMORY_LIMIT
            || start >= end
            || (start | end) & (PAGE_SIZE - 1) != 0
            || self.managed_count == MAX_MEMORY_REGIONS
            || self.free_count == MAX_FREE_RANGES
            || self
                .managed_ranges()
                .any(|(from, to)| start < to && end > from)
        {
            return false;
        }
        let pages = (end - start) / PAGE_SIZE;
        self.manage(Range { start, end });
        self.allocated_pages = self.allocated_pages.saturating_add(pages);
        if self.tracked {
            TRACKED_TOTAL_PAGES.fetch_add(pages, core::sync::atomic::Ordering::Relaxed);
        }
        self.give_back(start, pages, false)
    }

    #[track_caller]
    pub fn allocate(&mut self) -> Option<PhysFrame> {
        self.allocate_contiguous(1, 1)
    }

    /// Like `allocate_contiguous`, for memory a device will read or write: the
    /// IOMMU is told to let devices reach it.
    #[track_caller]
    pub fn allocate_dma(&mut self, pages: u64, alignment_pages: u64) -> Option<PhysFrame> {
        let frame = self.allocate_contiguous(pages, alignment_pages)?;
        if crate::iommu::allow(frame.address(), pages) {
            return Some(frame);
        }
        self.release_contiguous(frame.address(), pages);
        None
    }

    #[track_caller]
    pub fn allocate_contiguous(&mut self, pages: u64, alignment_pages: u64) -> Option<PhysFrame> {
        let frame = self.take(pages, alignment_pages)?;
        if let Some(taker) = TAKERS.get(place_of(&TAKERS, core::panic::Location::caller())) {
            taker
                .pages
                .fetch_add(pages, core::sync::atomic::Ordering::Relaxed);
        }
        Some(frame)
    }

    fn take(&mut self, pages: u64, alignment_pages: u64) -> Option<PhysFrame> {
        if pages == 0 || !alignment_pages.is_power_of_two() {
            return None;
        }
        let bytes = pages.checked_mul(PAGE_SIZE)?;
        let alignment = alignment_pages.checked_mul(PAGE_SIZE)?;
        for index in 0..self.free_count {
            let range = self.free[index];
            let start = align_up(range.start, alignment);
            let end = start.checked_add(bytes)?;
            if end > range.end {
                continue;
            }
            if start > range.start && end < range.end && self.free_count == MAX_FREE_RANGES {
                continue;
            }
            self.consume_range(index, range, start, end);
            self.free_pages = self.free_pages.saturating_sub(pages);
            self.allocated_pages = self.allocated_pages.saturating_add(pages);
            self.publish();
            return Some(PhysFrame(start));
        }
        None
    }

    pub fn release(&mut self, frame: PhysFrame) -> bool {
        self.release_contiguous(frame.address(), 1)
    }

    pub fn release_contiguous(&mut self, start: u64, pages: u64) -> bool {
        self.give_back(start, pages, true)
    }

    fn give_back(&mut self, start: u64, pages: u64, wipe: bool) -> bool {
        if pages == 0 || start & (PAGE_SIZE - 1) != 0 {
            return false;
        }
        let Some(bytes) = pages.checked_mul(PAGE_SIZE) else {
            return false;
        };
        let Some(end) = start.checked_add(bytes) else {
            return false;
        };
        if !self.managed[..self.managed_count]
            .iter()
            .any(|range| range.contains(start) && end <= range.end)
            || self.free[..self.free_count]
                .iter()
                .any(|range| start < range.end && end > range.start)
        {
            return false;
        }
        let Some(free_pages) = self.free_pages.checked_add(pages) else {
            return false;
        };
        let Some(allocated_pages) = self.allocated_pages.checked_sub(pages) else {
            return false;
        };
        // Every frame handed back here comes from a process address space
        // being torn down (`destroy_process`/exec-rollback in paging.rs) -
        // its code, heap, anonymous-mmap or stack pages can hold anything
        // that process had in memory (decrypted file contents, terminal
        // input, key material). `allocate_contiguous` already zeroes fresh
        // frames before handing them to a *new* owner, but that still
        // leaves a window where a dead process's data sits untouched in
        // "free" physical RAM until something happens to reuse that exact
        // frame. Every caller only releases a frame once it has already
        // unmapped it (the `frame_release`/`frame_share` refcounting in
        // paging.rs guarantees a shared frame only reaches here from its
        // last owner), so nothing can still be reading through this
        // physical address - safe to wipe it right now instead of waiting.
        if wipe {
            // SAFETY: managed, identity-mapped RAM that nobody has (see above).
            unsafe {
                core::ptr::write_bytes(start as usize as *mut u8, 0, bytes as usize);
            }
        }
        let left = self.free[..self.free_count]
            .iter()
            .position(|range| range.end == start);
        let right = self.free[..self.free_count]
            .iter()
            .position(|range| range.start == end);
        match (left, right) {
            (Some(left), Some(right)) => {
                self.free[left].end = self.free[right].end;
                self.remove_free(right);
            }
            (Some(left), None) => self.free[left].end = end,
            (None, Some(right)) => self.free[right].start = start,
            (None, None) => {
                if self.free_count == MAX_FREE_RANGES {
                    return false;
                }
                self.free[self.free_count] = Range { start, end };
                self.free_count += 1;
            }
        }
        self.free_pages = free_pages;
        self.allocated_pages = allocated_pages;
        self.publish();
        self.sort_free();
        self.coalesce_free();
        true
    }

    pub fn stats(&self) -> AllocatorStats {
        AllocatorStats {
            free_pages: self.free_pages,
            allocated_pages: self.allocated_pages,
            free_ranges: self.free_count,
            managed_regions: self.managed_count,
        }
    }

    pub fn self_test(&mut self) -> bool {
        let before = self.stats();
        let Some(first) = self.allocate() else {
            return false;
        };
        let Some(second) = self.allocate() else {
            return false;
        };
        if first == second || first.address() & (PAGE_SIZE - 1) != 0 {
            return false;
        }
        unsafe {
            core::ptr::write_bytes(
                first.address() as usize as *mut u8,
                0xa5,
                PAGE_SIZE as usize,
            );
        }
        if !self.release(first) {
            return false;
        }
        // `allocate`/`allocate_contiguous` don't zero on their own (callers
        // in paging.rs do that explicitly for a *new* owner) - reading the
        // physical byte back right here, before anything reallocates this
        // exact frame, is what actually proves `release_contiguous` did.
        let wiped = unsafe { core::ptr::read_volatile(first.address() as usize as *const u8) } == 0;
        let reused = self.allocate();
        let first_stage =
            wiped && reused == Some(first) && self.release(second) && self.release(first);
        let Some(block) = self.allocate_contiguous(4, 4) else {
            return false;
        };
        let second_stage = block.address() & (PAGE_SIZE * 4 - 1) == 0
            && self.release_contiguous(block.address(), 4);
        let after = self.stats();
        first_stage
            && second_stage
            && after.free_pages == before.free_pages
            && after.allocated_pages == before.allocated_pages
    }

    fn consume_range(&mut self, index: usize, range: Range, start: u64, end: u64) {
        match (start > range.start, end < range.end) {
            (false, false) => self.remove_free(index),
            (false, true) => self.free[index].start = end,
            (true, false) => self.free[index].end = start,
            (true, true) => {
                self.free[index].end = start;
                self.insert_free(
                    index + 1,
                    Range {
                        start: end,
                        end: range.end,
                    },
                );
            }
        }
    }

    fn insert_free(&mut self, index: usize, range: Range) {
        for position in (index..self.free_count).rev() {
            self.free[position + 1] = self.free[position];
        }
        self.free[index] = range;
        self.free_count += 1;
    }

    fn remove_free(&mut self, index: usize) {
        for position in index..self.free_count - 1 {
            self.free[position] = self.free[position + 1];
        }
        self.free_count -= 1;
        self.free[self.free_count] = Range::EMPTY;
    }

    fn sort_free(&mut self) {
        for outer in 1..self.free_count {
            let value = self.free[outer];
            let mut inner = outer;
            while inner > 0 && self.free[inner - 1].start > value.start {
                self.free[inner] = self.free[inner - 1];
                inner -= 1;
            }
            self.free[inner] = value;
        }
    }

    fn coalesce_free(&mut self) {
        let mut index = 0;
        while index + 1 < self.free_count {
            if self.free[index].end >= self.free[index + 1].start {
                self.free[index].end = self.free[index].end.max(self.free[index + 1].end);
                self.remove_free(index + 1);
            } else {
                index += 1;
            }
        }
    }
}

fn align_up(value: u64, alignment: u64) -> u64 {
    value.saturating_add(alignment - 1) & !(alignment - 1)
}

fn align_down(value: u64, alignment: u64) -> u64 {
    value & !(alignment - 1)
}

/// The most memory the process pool can hold: 1 GiB.
pub const POOL_MAX_PAGES: usize = 1 << 18;
const POOL_BLOCKS: usize = 32;
/// What the pool takes from the main allocator when it runs low (64 MiB), and
/// the least worth taking when that is not to be had in one piece.
const POOL_STEP: usize = 1 << 14;
const POOL_LEAST_STEP: usize = 1 << 10;
/// Free pages the pool keeps at hand, and how many are too many.
const POOL_LOW: usize = 1 << 13;
const POOL_HIGH: usize = 1 << 14;

/// A run of RAM in the pool; its pages have the bits from `first` on.
#[derive(Clone, Copy)]
struct Block {
    start: u64,
    pages: usize,
    first: usize,
    used: usize,
    /// A word (of its own) to start looking for a free page from.
    hint: usize,
}

/// The pool every process's pages come from: a few blocks of RAM and one
/// bit per page, so a page is always given back however fragmented the pool
/// is (a free list of ranges can run out of entries).
struct PagePool {
    blocks: [Block; POOL_BLOCKS],
    block_count: usize,
    used: [u64; POOL_MAX_PAGES / 64],
    pages: usize,
    /// As many pages as it may grow to.
    limit: usize,
    allocated: usize,
}

static POOL: TicketLock<PagePool> = TicketLock::new(PagePool::new());
/// Free pages in the pool, readable without its lock.
static POOL_FREE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn with_pool<R>(body: impl FnOnce(&mut PagePool) -> R) -> R {
    let mut pool = POOL.lock();
    let result = body(&mut pool);
    POOL_FREE.store(pool.free(), core::sync::atomic::Ordering::Relaxed);
    result
}

impl PagePool {
    const fn new() -> Self {
        const NONE: Block = Block {
            start: 0,
            pages: 0,
            first: 0,
            used: 0,
            hint: 0,
        };
        Self {
            blocks: [NONE; POOL_BLOCKS],
            block_count: 0,
            used: [0; POOL_MAX_PAGES / 64],
            pages: 0,
            limit: 0,
            allocated: 0,
        }
    }

    fn is_used(&self, bit: usize) -> bool {
        self.used[bit / 64] & (1 << (bit % 64)) != 0
    }

    fn set(&mut self, bit: usize, used: bool) {
        if used {
            self.used[bit / 64] |= 1 << (bit % 64);
        } else {
            self.used[bit / 64] &= !(1 << (bit % 64));
        }
    }

    /// The block with `address` in it and the page's place in that block.
    fn find(&self, address: u64) -> Option<(usize, usize)> {
        self.blocks[..self.block_count]
            .iter()
            .enumerate()
            .find(|(_, block)| {
                address >= block.start && address < block.start + block.pages as u64 * PAGE_SIZE
            })
            .map(|(index, block)| (index, ((address - block.start) / PAGE_SIZE) as usize))
    }

    /// The first bit (a multiple of 64) that `pages` bits nobody has follow.
    fn free_bits(&self, pages: usize) -> Option<usize> {
        let blocks = &self.blocks[..self.block_count];
        let mut first = 0;
        while let Some(block) = blocks
            .iter()
            .find(|block| first < block.first + block.pages && block.first < first + pages)
        {
            first = (block.first + block.pages).next_multiple_of(64);
        }
        (first + pages <= POOL_MAX_PAGES).then_some(first)
    }

    fn add(&mut self, start: u64, pages: usize) -> bool {
        if pages == 0
            || pages > POOL_MAX_PAGES - self.pages
            || self.block_count == POOL_BLOCKS
            || start & (PAGE_SIZE - 1) != 0
        {
            return false;
        }
        let Some(first) = self.free_bits(pages) else {
            return false;
        };
        self.blocks[self.block_count] = Block {
            start,
            pages,
            first,
            used: 0,
            hint: 0,
        };
        self.block_count += 1;
        self.pages += pages;
        self.limit = self.limit.max(self.pages);
        true
    }

    fn allocate_one(&mut self) -> Option<u64> {
        for index in 0..self.block_count {
            let block = self.blocks[index];
            if block.used == block.pages {
                continue;
            }
            let words = block.pages.div_ceil(64);
            for step in 0..words {
                let word = (block.hint + step) % words;
                let free = !self.used[block.first / 64 + word];
                let page = word * 64 + free.trailing_zeros() as usize;
                if free == 0 || page >= block.pages {
                    continue;
                }
                self.set(block.first + page, true);
                self.allocated += 1;
                self.blocks[index].used += 1;
                self.blocks[index].hint = word;
                return Some(block.start + page as u64 * PAGE_SIZE);
            }
        }
        None
    }

    /// `pages` pages in a row, inside one block, starting at a multiple of
    /// `alignment` pages (physically).
    fn allocate_run(&mut self, pages: usize, alignment: u64) -> Option<u64> {
        for index in 0..self.block_count {
            let block = self.blocks[index];
            let mut page = 0;
            while page + pages <= block.pages {
                let address = block.start + page as u64 * PAGE_SIZE;
                if !(address / PAGE_SIZE).is_multiple_of(alignment) {
                    page += 1;
                    continue;
                }
                match (0..pages).find(|offset| self.is_used(block.first + page + offset)) {
                    Some(offset) => page += offset + 1,
                    None => {
                        for offset in 0..pages {
                            self.set(block.first + page + offset, true);
                        }
                        self.allocated += pages;
                        self.blocks[index].used += pages;
                        return Some(address);
                    }
                }
            }
        }
        None
    }

    fn release(&mut self, address: u64, pages: usize, wipe: bool) -> bool {
        let Some((index, page)) = self.find(address) else {
            return false;
        };
        let block = self.blocks[index];
        let first = block.first + page;
        // The whole run must be in one block and allocated.
        if page.checked_add(pages).is_none_or(|end| end > block.pages)
            || (0..pages).any(|offset| !self.is_used(first + offset))
        {
            return false;
        }
        // A dead process's pages can hold anything it had in memory (file
        // contents, input, keys): wiped now rather than when they are reused.
        if wipe {
            // SAFETY: the pool's own identity-mapped RAM, given back by its last owner.
            unsafe {
                core::ptr::write_bytes(address as usize as *mut u8, 0, pages * PAGE_SIZE as usize)
            };
        }
        for offset in 0..pages {
            self.set(first + offset, false);
        }
        self.allocated -= pages;
        self.blocks[index].used -= pages;
        true
    }

    fn free(&self) -> usize {
        self.pages - self.allocated
    }

    /// Cuts unused pages off the end of a block, as long as `keep` free ones
    /// are left: where they are and how many.
    fn cut(&mut self, keep: usize) -> Option<(u64, u64)> {
        let spare = self.free().checked_sub(keep)?;
        for index in (0..self.block_count).rev() {
            let block = self.blocks[index];
            let taken = self.used[block.first / 64..(block.first + block.pages).div_ceil(64)]
                .iter()
                .rposition(|word| *word != 0)
                .map_or(0, |word| (word + 1) * 64);
            let empty = block.pages.saturating_sub(taken);
            let pages = empty.min(spare) / POOL_LEAST_STEP * POOL_LEAST_STEP;
            if pages == 0 {
                continue;
            }
            self.pages -= pages;
            if pages == block.pages {
                self.block_count -= 1;
                self.blocks[index] = self.blocks[self.block_count];
            } else {
                self.blocks[index].pages -= pages;
                self.blocks[index].hint = 0;
            }
            return Some((
                block.start + (block.pages - pages) as u64 * PAGE_SIZE,
                pages as u64,
            ));
        }
        None
    }
}

/// Adds a block of RAM to the process pool; false when the pool is full.
pub fn add_global_block(start: u64, pages: u64) -> bool {
    with_pool(|pool| pool.add(start, usize::try_from(pages).unwrap_or(0)))
}

/// `PRIMARY_FRAMES`, unless it stays taken for 2 ms: a page fault can come
/// while the program it interrupted holds it on the same processor.
fn primary_soon() -> Option<crate::sync::TicketGuard<'static, Option<FrameAllocator>>> {
    let until = crate::time::monotonic_nanoseconds().saturating_add(2_000_000);
    loop {
        if let Some(guard) = PRIMARY_FRAMES.try_lock() {
            return Some(guard);
        }
        if crate::time::monotonic_nanoseconds() > until {
            return None;
        }
        core::hint::spin_loop();
    }
}

/// A piece for the kernel heap to grow by, wiped: from the main allocator, or
/// off the end of the pool before there is one (a piece from its middle would
/// keep the pool from ever shrinking).
pub fn heap_piece(pages: u64) -> Option<u64> {
    let start = crate::acpi_events::without_interrupts(|| {
        let mut primary = primary_soon()?;
        match primary.as_mut() {
            Some(frames) => Some(frames.allocate_contiguous(pages, 1)?.address()),
            None => with_pool(|pool| {
                let keep = pool.free().checked_sub(pages as usize)?;
                let (start, got) = pool.cut(keep)?;
                if got != pages {
                    pool.add(start, got as usize);
                    return None;
                }
                Some(start)
            }),
        }
    })?;
    // SAFETY: pages just allocated for the caller, identity-mapped.
    unsafe {
        core::ptr::write_bytes(start as usize as *mut u8, 0, (pages * PAGE_SIZE) as usize);
    }
    Some(start)
}

/// Bytes `heap_piece` can still find.
pub fn heap_supply() -> usize {
    let free = PRIMARY_FRAMES
        .lock()
        .as_ref()
        .map(|frames| frames.stats().free_pages as usize);
    free.unwrap_or_else(|| POOL_FREE.load(core::sync::atomic::Ordering::Relaxed))
        * PAGE_SIZE as usize
}

/// Takes back a `heap_piece` the heap had no use for.
pub fn give_heap_piece_back(address: u64, pages: u64) {
    if !primary_release(address, pages) {
        add_global_block(address, pages);
    }
}

/// A piece from the main allocator and back: as many free pages as before.
#[cfg(feature = "boot-test")]
pub fn heap_piece_test() -> bool {
    let free = || TRACKED_FREE_PAGES.load(core::sync::atomic::Ordering::Relaxed);
    let before = free();
    let Some(piece) = heap_piece(POOL_LEAST_STEP as u64) else {
        return false;
    };
    let taken = before - free() == POOL_LEAST_STEP as u64;
    give_heap_piece_back(piece, POOL_LEAST_STEP as u64);
    taken && free() == before
}

/// Moves memory from the main allocator to the pool, at least `least` pages
/// in one piece. False when there is none or the pool has all it may have.
fn grow_pool(least: usize) -> bool {
    // A page fault on this processor would wait for these locks for ever.
    crate::acpi_events::without_interrupts(|| grow_pool_now(least))
}

fn grow_pool_now(least: usize) -> bool {
    let room = {
        let pool = POOL.lock();
        pool.limit.saturating_sub(pool.pages)
    };
    let mut pages = POOL_STEP.max(least).min(room);
    let least = least.max(POOL_LEAST_STEP);
    while pages >= least {
        let Some(mut primary) = primary_soon() else {
            return false;
        };
        let Some(frames) = primary.as_mut() else {
            return false;
        };
        if let Some(block) = frames.allocate_contiguous(pages as u64, 1) {
            let added = with_pool(|pool| pool.add(block.address(), pages));
            if !added {
                frames.give_back(block.address(), pages as u64, false);
            }
            return added;
        }
        pages /= 2;
    }
    false
}

/// Keeps some free memory in the pool, and not much more: called over and
/// over by the desktop. At the end of start-up, `all` gives the rest back at
/// once.
pub fn tend_pool(all: bool) {
    while crate::acpi_events::without_interrupts(|| give_spare_back(all)) && all {}
    let free = POOL_FREE.load(core::sync::atomic::Ordering::Relaxed);
    if free < POOL_LOW {
        grow_pool(1);
    }
}

/// Gives one piece the pool can spare back; whether there was one.
fn give_spare_back(all: bool) -> bool {
    // Up to a step more than it keeps is soon needed again.
    let spare = POOL_HIGH + if all { 0 } else { POOL_STEP };
    if POOL_FREE.load(core::sync::atomic::Ordering::Relaxed) <= spare {
        return false;
    }
    // The same order as in `grow_pool`.
    let Some(mut primary) = PRIMARY_FRAMES.try_lock() else {
        return false;
    };
    let Some(frames) = primary.as_mut() else {
        return false;
    };
    let Some((start, pages)) = with_pool(|pool| pool.cut(POOL_HIGH)) else {
        return false;
    };
    // Pages a program had were wiped when it gave them back.
    let given = frames.give_back(start, pages, false);
    if !given {
        with_pool(|pool| pool.add(start, pages as usize));
    }
    given
}

/// A block across the borders of ranges that came one by one is taken back
/// whole. Only numbers: none of this memory is touched.
#[cfg(feature = "boot-test")]
pub fn border_test() -> bool {
    const BASE: u64 = 0x10_0000_0000;
    const PART: u64 = 8 * PAGE_SIZE;
    let mut frames = alloc::boxed::Box::new(FrameAllocator::EMPTY);
    let parts = [0, 2, 1];
    let adopted = parts
        .iter()
        .all(|part| frames.adopt(BASE + part * PART, BASE + (part + 1) * PART));
    let Some(block) = frames.allocate_contiguous(20, 1) else {
        return false;
    };
    adopted
        && frames.free_pages == 4
        && frames.give_back(block.address(), 20, false)
        && !frames.give_back(block.address(), 20, false)
        && !frames.adopt(BASE + PART, BASE + 4 * PART)
        && (frames.free_pages, frames.allocated_pages) == (24, 0)
        && (frames.managed_count, frames.free_count) == (1, 1)
}

/// Takes more than the pool holds, so it has to grow, and gives it all back:
/// both allocators end as they were.
#[cfg(feature = "boot-test")]
pub fn pool_growth_test() -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    const RUN: u64 = 1024;
    let before = (pool_pages(), TRACKED_FREE_PAGES.load(Relaxed));
    let mut runs = [0u64; POOL_MAX_PAGES / RUN as usize];
    let mut taken = 0;
    while pool_pages().0 <= before.0.0 && taken < runs.len() {
        let Some(run) = allocate_global_contiguous(RUN, 1) else {
            break;
        };
        runs[taken] = run.address();
        taken += 1;
    }
    let grown = pool_pages().0 - before.0.0;
    let took = before.1.checked_sub(TRACKED_FREE_PAGES.load(Relaxed)) == Some(grown as u64);
    // Never touched, so there is nothing to wipe.
    let returned = runs[..taken]
        .iter()
        .all(|run| release_global_contiguous_unwiped(*run, RUN));
    tend_pool(true);
    let after = (pool_pages(), TRACKED_FREE_PAGES.load(Relaxed));
    let ok = grown != 0 && took && returned && before == after;
    if !ok {
        crate::serial::format(format_args!(
            "AEROS_POOL_GROWTH_WHY grown={grown} took={took} returned={returned} before={before:?} after={after:?}\n"
        ));
    }
    ok
}

/// The same blocks and pages through growing, cutting and filling up again
/// (once, at start-up).
pub fn pool_self_test() -> bool {
    static TEST: TicketLock<PagePool> = TicketLock::new(PagePool::new());
    const BASE: u64 = 0x10_0000_0000;
    let mut pool = TEST.lock();
    // Only numbers here: none of this memory is touched.
    let mut ok = pool.add(BASE, 4096) && pool.add(BASE * 2, 2048) && !pool.add(BASE * 3 + 1, 64);
    let first = pool.allocate_one();
    let run = pool.allocate_run(4096 - 64, 1);
    ok &= first == Some(BASE) && run == Some(BASE + PAGE_SIZE);
    let above = pool.allocate_run(100, 4);
    ok &= above == Some(BASE * 2);
    // The second block's first pages are taken: only its end may go.
    let cut = pool.cut(64);
    ok &= cut == Some((BASE * 2 + 1024 * PAGE_SIZE, 1024)) && pool.pages == 4096 + 1024;
    ok &= pool.find(BASE * 2 + 1024 * PAGE_SIZE).is_none();
    let more = pool.free() + 1;
    ok &= pool.cut(more).is_none();
    ok &= pool.release(BASE * 2, 100, false) && !pool.release(BASE * 2, 1, false);
    ok &= pool.cut(0) == Some((BASE * 2, 1024)) && pool.block_count == 1;
    ok &= pool.cut(0).is_none();
    // What was cut off comes back, with bits of its own, and is all usable.
    ok &= pool.add(BASE * 4, 1000) && pool.add(BASE * 5, 1024);
    let mut taken = 0;
    while let Some(address) = pool.allocate_one() {
        taken += 1;
        ok &= pool.find(address).is_some() && address != BASE;
    }
    ok &= taken == 63 + 1000 + 1024 && pool.free() == 0;
    ok &= pool.blocks[..pool.block_count]
        .iter()
        .all(|block| block.used == block.pages);
    ok &= pool.release(BASE + PAGE_SIZE, 4096 - 64, false) && pool.allocated == 64 + 2024;
    ok
}

pub fn allocate_global() -> Option<PhysFrame> {
    with_pool(PagePool::allocate_one)
        .or_else(|| grow_pool(1).then(|| with_pool(PagePool::allocate_one))?)
        .map(PhysFrame)
}

pub fn release_global_address(address: u64) -> bool {
    with_pool(|pool| pool.release(address, 1, true))
}

pub fn allocate_global_contiguous(pages: u64, alignment_pages: u64) -> Option<PhysFrame> {
    if pages == 0 || !alignment_pages.is_power_of_two() {
        return None;
    }
    let pages = usize::try_from(pages).ok()?;
    if pages == 1 && alignment_pages == 1 {
        return allocate_global();
    }
    let run = || with_pool(|pool| pool.allocate_run(pages, alignment_pages));
    let least = pages.checked_add(usize::try_from(alignment_pages).ok()? - 1)?;
    run().or_else(|| grow_pool(least).then(run)?).map(PhysFrame)
}

pub fn release_global_contiguous(address: u64, pages: u64) -> bool {
    match usize::try_from(pages) {
        Ok(pages) if pages != 0 && address & (PAGE_SIZE - 1) == 0 => {
            with_pool(|pool| pool.release(address, pages, true))
        }
        _ => false,
    }
}

/// `release_global_contiguous` for memory that holds nothing of a process's
/// (its page tables), which is not wiped first.
pub fn release_global_contiguous_unwiped(address: u64, pages: u64) -> bool {
    match usize::try_from(pages) {
        Ok(pages) if pages != 0 && address & (PAGE_SIZE - 1) == 0 => {
            with_pool(|pool| pool.release(address, pages, false))
        }
        _ => false,
    }
}

pub fn global_stats() -> Option<AllocatorStats> {
    let pool = POOL.lock();
    // What it may still grow by counts as free.
    (pool.pages != 0).then(|| AllocatorStats {
        free_pages: (pool.limit - pool.allocated) as u64,
        allocated_pages: pool.allocated as u64,
        free_ranges: 0,
        managed_regions: pool.block_count,
    })
}

/// (pages in the pool, pages of them in use).
pub fn pool_pages() -> (usize, usize) {
    let pool = POOL.lock();
    (pool.pages, pool.allocated)
}

/// The main allocator, installed once boot setup is done, for big buffers
/// (image decoding, screenshots, ...).
static PRIMARY_FRAMES: TicketLock<Option<FrameAllocator>> = TicketLock::new(None);

/// Pages taken from the main allocator during start-up.
pub static TAKEN_AT_START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn install_primary(allocator: FrameAllocator) {
    TAKEN_AT_START.store(
        allocator.allocated_pages,
        core::sync::atomic::Ordering::Relaxed,
    );
    *PRIMARY_FRAMES.lock() = Some(allocator);
}

pub fn primary_release(address: u64, pages: u64) -> bool {
    PRIMARY_FRAMES
        .lock()
        .as_mut()
        .is_some_and(|frames| frames.release_contiguous(address, pages))
}

/// Memory nobody uses.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn free_bytes() -> u64 {
    PRIMARY_FRAMES
        .lock()
        .as_ref()
        .map_or(0, |frames| frames.stats().free_pages * PAGE_SIZE)
}

/// Physical pages from the main allocator (`None` before it is installed).
pub fn primary_allocate(pages: u64, alignment_pages: u64) -> Option<u64> {
    PRIMARY_FRAMES
        .lock()
        .as_mut()?
        .allocate_contiguous(pages, alignment_pages)
        .map(|frame| frame.address())
}

/// What the code that asked for `PageBuffer`s holds now, by the line that
/// asked, for the memory report.
struct Holder {
    line: core::sync::atomic::AtomicPtr<core::panic::Location<'static>>,
    pages: core::sync::atomic::AtomicU64,
}

type Holders = [Holder; 64];

const fn no_holders() -> Holders {
    [const {
        Holder {
            line: core::sync::atomic::AtomicPtr::new(core::ptr::null_mut()),
            pages: core::sync::atomic::AtomicU64::new(0),
        }
    }; 64]
}

static HOLDERS: Holders = no_holders();
/// The same for all memory ever taken from a `FrameAllocator`. What was given
/// back since isn't taken off: that comes without saying who took it.
static TAKERS: Holders = no_holders();

/// The entry for `line`; one past the end when the table is full.
fn place_of(table: &Holders, line: &'static core::panic::Location<'static>) -> usize {
    use core::sync::atomic::Ordering::Relaxed;
    let wanted = core::ptr::from_ref(line).cast_mut();
    table
        .iter()
        .position(|holder| {
            let known = holder.line.load(Relaxed);
            known == wanted
                || known.is_null()
                    && holder
                        .line
                        .compare_exchange(known, wanted, Relaxed, Relaxed)
                        .map_or_else(|now| now == wanted, |_| true)
        })
        .unwrap_or(table.len())
}

pub type Biggest = [(&'static str, u32, u64); 12];

/// The biggest holders: file, line and bytes, biggest first.
pub fn biggest_holders() -> Biggest {
    biggest(&HOLDERS)
}

/// Who took the most since the start, given back or not.
pub fn biggest_takers() -> Biggest {
    biggest(&TAKERS)
}

fn biggest(table: &Holders) -> Biggest {
    use core::sync::atomic::Ordering::Relaxed;
    let mut most = [("", 0, 0); 12];
    for holder in table {
        let line = holder.line.load(Relaxed);
        if line.is_null() {
            continue;
        }
        // SAFETY: `place_of` only stores `&'static Location`s.
        let line = unsafe { &*line };
        let entry = (
            line.file(),
            line.line(),
            holder.pages.load(Relaxed) * PAGE_SIZE,
        );
        if let Some(at) = most.iter().position(|known| entry.2 > known.2) {
            most[at..].rotate_right(1);
            most[at] = entry;
        }
    }
    most
}

/// A run of physical pages (identity-mapped) freed when dropped. Comes from
/// the primary allocator when installed, else from the global demand pool.
pub struct PageBuffer {
    address: u64,
    pages: u64,
    bytes: usize,
    from_primary: bool,
    /// Its place in `HOLDERS`.
    holder: usize,
}

impl PageBuffer {
    /// Allocates at least `bytes` zeroed bytes.
    #[track_caller]
    pub fn new(bytes: usize) -> Option<Self> {
        let pages = (bytes as u64).div_ceil(PAGE_SIZE).max(1);
        let primary = PRIMARY_FRAMES
            .lock()
            .as_mut()
            .and_then(|frames| frames.allocate_contiguous(pages, 1));
        let (frame, from_primary) = match primary {
            Some(frame) => (frame, true),
            None => (allocate_global_contiguous(pages, 1)?, false),
        };
        let address = frame.address();
        // SAFETY: the pages were just allocated and are identity-mapped RAM.
        unsafe {
            core::ptr::write_bytes(address as usize as *mut u8, 0, (pages * PAGE_SIZE) as usize)
        };
        let holder = place_of(&HOLDERS, core::panic::Location::caller());
        if let Some(entry) = HOLDERS.get(holder) {
            entry
                .pages
                .fetch_add(pages, core::sync::atomic::Ordering::Relaxed);
        }
        Some(Self {
            address,
            pages,
            bytes,
            from_primary,
            holder,
        })
    }

    pub fn len(&self) -> usize {
        self.bytes
    }

    fn forget_holder(&self) {
        if let Some(entry) = HOLDERS.get(self.holder) {
            entry
                .pages
                .fetch_sub(self.pages, core::sync::atomic::Ordering::Relaxed);
        }
    }

    #[cfg(any(feature = "boot-test", feature = "linux-drivers"))]
    pub fn physical(&self) -> u64 {
        self.address
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: owned, allocated pages.
        unsafe { core::slice::from_raw_parts(self.address as usize as *const u8, self.bytes) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: owned, allocated pages.
        unsafe { core::slice::from_raw_parts_mut(self.address as usize as *mut u8, self.bytes) }
    }
}

#[cfg(feature = "linux-drivers")]
impl PageBuffer {
    /// Gives up ownership without freeing; `from_raw` takes it back.
    pub fn into_raw(self) -> (u64, u64, bool) {
        let parts = (self.address, self.pages, self.from_primary);
        self.forget_holder();
        core::mem::forget(self);
        parts
    }

    /// # Safety
    /// The parts must come from one `into_raw` and be used only once.
    pub unsafe fn from_raw(address: u64, pages: u64, from_primary: bool) -> Self {
        Self {
            address,
            pages,
            bytes: (pages * PAGE_SIZE) as usize,
            from_primary,
            holder: HOLDERS.len(),
        }
    }
}

impl Drop for PageBuffer {
    fn drop(&mut self) {
        self.forget_holder();
        if self.from_primary {
            if let Some(frames) = PRIMARY_FRAMES.lock().as_mut() {
                frames.release_contiguous(self.address, self.pages);
            }
        } else {
            release_global_contiguous(self.address, self.pages);
        }
    }
}
