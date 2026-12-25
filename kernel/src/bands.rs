//! One piece of drawing cut into bands that idle processors help with. The
//! caller works too and never waits for a helper that hasn't started, so it
//! takes no longer than alone when every other processor is busy.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

use crate::sync::TicketLock;

/// Most bands of one piece of work, and most processors that help.
const BANDS: usize = 24;
const HELPERS: usize = 7;

type Work<'a> = &'a (dyn Fn(usize) + Sync);

/// Held while a piece of work is being shared.
static SHARING: TicketLock<()> = TicketLock::new(());
/// Address of the caller's `Work`; good while `OPEN` or while `INSIDE` counts
/// a helper that saw it open.
static WORK: AtomicUsize = AtomicUsize::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);
static INSIDE: AtomicUsize = AtomicUsize::new(0);

fn take_bands(work: Work<'_>) {
    loop {
        let band = NEXT.fetch_add(1, SeqCst);
        if band >= COUNT.load(SeqCst) {
            return;
        }
        work(band);
    }
}

/// What a helping processor runs. One that comes too late finds the work
/// closed and touches nothing of it.
fn help(_argument: u64) {
    INSIDE.fetch_add(1, SeqCst);
    if OPEN.load(SeqCst) {
        // SAFETY: `share` stored the address of its own `Work` before it
        // opened, and doesn't return before `INSIDE` is zero again.
        let work = unsafe { *(WORK.load(SeqCst) as *const Work<'_>) };
        take_bands(work);
    }
    INSIDE.fetch_sub(1, SeqCst);
}

/// Runs `work` for every band below `count` once, on this processor and on
/// idle ones. `work` may only use memory that is its band's own or that
/// nobody writes meanwhile.
pub fn share(count: usize, work: Work<'_>) {
    let idle = crate::scheduler::idle_processors();
    let alone = || (0..count).for_each(work);
    if count < 2 || idle == 0 {
        alone();
        return;
    }
    let Some(_sharing) = SHARING.try_lock() else {
        alone();
        return;
    };
    WORK.store(core::ptr::from_ref(&work) as usize, SeqCst);
    COUNT.store(count, SeqCst);
    NEXT.store(0, SeqCst);
    OPEN.store(true, SeqCst);
    // The second processor reads the Linux guest's disk.
    for cpu in (2..64)
        .filter(|cpu| idle & (1 << cpu) != 0)
        .take(HELPERS.min(count - 1))
    {
        crate::smp::reap_job(cpu);
        let _ = crate::smp::start_job(cpu, help, 0);
    }
    take_bands(work);
    OPEN.store(false, SeqCst);
    while INSIDE.load(SeqCst) != 0 {
        core::hint::spin_loop();
    }
}

/// Cuts `data`, rows of `row` elements, into bands and hands each to `work`
/// with the number of its first row.
pub fn share_rows<T: Send>(data: &mut [T], row: usize, work: &(dyn Fn(usize, &mut [T]) + Sync)) {
    if row == 0 || data.is_empty() {
        return;
    }
    let rows = (data.len() / row).div_ceil(BANDS).max(1);
    let mut parts = [const { TicketLock::new(None) }; BANDS];
    let mut count = 0;
    for (part, chunk) in parts.iter_mut().zip(data.chunks_mut(rows * row)) {
        *part = TicketLock::new(Some(chunk));
        count += 1;
    }
    share(count, &|band| {
        let chunk = parts.get(band).and_then(|part| part.lock().take());
        if let Some(chunk) = chunk {
            work(band * rows, chunk);
        }
    });
}

/// Every band runs exactly once, whoever takes it.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    use core::sync::atomic::AtomicU32;
    static RAN: [AtomicU32; BANDS] = [const { AtomicU32::new(0) }; BANDS];
    let rounds = 400;
    for round in 0..rounds {
        share(BANDS, &|band| {
            for _ in 0..(band * 37 + round) % 300 {
                core::hint::spin_loop();
            }
            RAN[band].fetch_add(1, SeqCst);
        });
    }
    let mut data = [0u32; 1_000];
    share_rows(&mut data, 10, &|first, chunk| {
        for (index, value) in chunk.iter_mut().enumerate() {
            *value += (first * 10 + index) as u32 + 1;
        }
    });
    RAN.iter().all(|ran| ran.load(SeqCst) == rounds as u32)
        && data
            .iter()
            .enumerate()
            .all(|(index, value)| *value == index as u32 + 1)
}
