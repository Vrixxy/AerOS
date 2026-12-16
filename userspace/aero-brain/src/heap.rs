//! Memory for the engine's small objects. Reading the model's words makes
//! half a million small allocations, and musl asks the system for memory
//! thousands of times along the way; on AerOS every such call may wait for
//! the desktop to finish a frame. Small blocks come from 1 MiB pieces here
//! and go back to a list for their size; big ones go to the system.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

const PIECE: usize = 1 << 20;
const PIECE_LAYOUT: Layout = match Layout::from_size_align(PIECE, ALIGN) {
    Ok(layout) => layout,
    Err(_) => panic!("bad piece"),
};
/// Every size below is a multiple of this.
const ALIGN: usize = 16;
const SIZES: [usize; 22] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192,
    12288, 16384, 24576, 32768,
];

struct Lists {
    /// Freed blocks of each size; a free block holds the next one's address.
    free: [*mut u8; SIZES.len()],
    /// What is left of the current piece.
    at: *mut u8,
    left: usize,
}

pub struct Heap {
    busy: AtomicBool,
    lists: UnsafeCell<Lists>,
}

// SAFETY: `lists` is only touched between taking and giving back `busy`.
unsafe impl Sync for Heap {}

/// The size a request is rounded up to; `None` when it is not a small one.
fn class(layout: Layout) -> Option<usize> {
    (layout.align() <= ALIGN)
        .then(|| SIZES.iter().position(|size| *size >= layout.size()))
        .flatten()
}

impl Heap {
    pub const fn new() -> Heap {
        Heap {
            busy: AtomicBool::new(false),
            lists: UnsafeCell::new(Lists {
                free: [null_mut(); SIZES.len()],
                at: null_mut(),
                left: 0,
            }),
        }
    }

    fn with<T>(&self, work: impl FnOnce(&mut Lists) -> T) -> T {
        while self.busy.swap(true, Ordering::Acquire) {
            std::hint::spin_loop();
        }
        // SAFETY: `busy` keeps every other thread out until the store below.
        let result = work(unsafe { &mut *self.lists.get() });
        self.busy.store(false, Ordering::Release);
        result
    }
}

// SAFETY: a small block is a range of a piece given to one caller until it is
// freed (pieces are never given back); everything else is the system's own.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(class) = class(layout) else {
            return unsafe { System.alloc(layout) };
        };
        self.with(|lists| {
            let block = lists.free[class];
            if !block.is_null() {
                // SAFETY: a free block starts with the next one's address.
                lists.free[class] = unsafe { block.cast::<*mut u8>().read() };
                return block;
            }
            let size = SIZES[class];
            if lists.left < size {
                // SAFETY: the layout is not empty.
                let piece = unsafe { System.alloc(PIECE_LAYOUT) };
                if piece.is_null() {
                    return null_mut();
                }
                (lists.at, lists.left) = (piece, PIECE);
            }
            let block = lists.at;
            // SAFETY: `size` <= `left`, so this stays in (or at the end of)
            // the piece.
            lists.at = unsafe { block.add(size) };
            lists.left -= size;
            block
        })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if class(layout).is_none() {
            return unsafe { System.alloc_zeroed(layout) };
        }
        let block = unsafe { self.alloc(layout) };
        if !block.is_null() {
            // SAFETY: the block holds at least `layout.size()` bytes.
            unsafe { block.write_bytes(0, layout.size()) };
        }
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        match class(layout) {
            // SAFETY: the block is free now, aligned and at least 16 bytes.
            Some(class) => self.with(|lists| unsafe {
                block.cast::<*mut u8>().write(lists.free[class]);
                lists.free[class] = block;
            }),
            None => unsafe { System.dealloc(block, layout) },
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller's layout with another size that fits `isize`.
        let wanted = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        match (class(layout), class(wanted)) {
            (None, None) => unsafe { System.realloc(block, layout, size) },
            (Some(old), Some(new)) if old == new => block,
            _ => {
                let moved = unsafe { self.alloc(wanted) };
                if !moved.is_null() {
                    // SAFETY: both blocks hold the smaller of the two sizes.
                    unsafe {
                        moved.copy_from_nonoverlapping(block, layout.size().min(size));
                        self.dealloc(block, layout);
                    }
                }
                moved
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks of all sizes, grown, cut and freed from several threads, never
    /// overlap and keep what was written to them.
    #[test]
    fn blocks_keep_their_bytes() {
        static HEAP: Heap = Heap::new();
        let work = |seed: u32| {
            let mut next = seed;
            let mut random = || {
                next ^= next << 13;
                next ^= next >> 17;
                next ^= next << 5;
                next as usize
            };
            let mut blocks: Vec<(*mut u8, Layout, u8)> = Vec::new();
            for round in 0..20_000usize {
                let size = 1 + random() % [24, 300, 5_000, 70_000][round % 4];
                let mark = random() as u8;
                let layout = Layout::from_size_align(size, 8).unwrap();
                // SAFETY: each block is used within its layout and freed once.
                unsafe {
                    let whole = |block: *mut u8, layout: Layout, mark: u8| {
                        std::slice::from_raw_parts(block, layout.size())
                            .iter()
                            .all(|byte| *byte == mark)
                    };
                    if blocks.len() > 200 || random() % 3 == 0 {
                        if let Some(at) = random().checked_rem(blocks.len()) {
                            let (block, old, kept) = blocks.swap_remove(at);
                            assert!(whole(block, old, kept));
                            if random() % 2 == 0 {
                                HEAP.dealloc(block, old);
                            } else {
                                let moved = HEAP.realloc(block, old, size);
                                let both = old.size().min(size);
                                let part = Layout::from_size_align(both, 8).unwrap();
                                assert!(whole(moved, part, kept));
                                moved.write_bytes(mark, size);
                                blocks.push((moved, layout, mark));
                            }
                        }
                    } else {
                        let block = HEAP.alloc_zeroed(layout);
                        assert!(!block.is_null() && (block as usize).is_multiple_of(8));
                        assert!(whole(block, layout, 0));
                        block.write_bytes(mark, size);
                        blocks.push((block, layout, mark));
                    }
                }
            }
            for (block, layout, _) in blocks {
                // SAFETY: allocated above with this layout, freed once.
                unsafe { HEAP.dealloc(block, layout) };
            }
        };
        std::thread::scope(|scope| {
            for seed in 1..5 {
                scope.spawn(move || work(seed * 7919));
            }
        });
    }
}
