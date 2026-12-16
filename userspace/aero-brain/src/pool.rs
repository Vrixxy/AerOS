//! A fixed set of worker threads that stay alive for the whole run, so a
//! matrix doesn't pay for starting threads (a token runs about 400 of them).
//! Between jobs the workers spin for a moment before sleeping: during
//! generation the next job comes within microseconds, and an OS wake-up
//! costs far more than that. While nobody sleeps a job makes no system call
//! at all: on AerOS each one may have to wait for the desktop to finish a
//! frame.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

type Task = dyn Fn(usize) + Sync;

/// Spins before a worker sleeps: some 30 ms, longer than the pauses between
/// the jobs of one answer (a row read from the file, a word printed).
const SPINS: u32 = 3_000_000;

struct Shared {
    /// Written by `run` before `generation` moves on, read by workers after.
    task: UnsafeCell<Option<*const Task>>,
    generation: AtomicU64,
    left: AtomicUsize,
    stop: AtomicBool,
    /// Workers asleep, or about to be.
    asleep: AtomicUsize,
    sleep: Mutex<()>,
    wake: Condvar,
}

// SAFETY: `task` is written only by `run` while no job is in flight and read
// by workers only after they observe the new generation (Release/Acquire).
unsafe impl Sync for Shared {}
// SAFETY: as above; the pointer is only used while `run` keeps it alive.
unsafe impl Send for Shared {}

pub struct Pool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

fn worker(shared: &Shared, index: usize) {
    let mut seen = 0u64;
    loop {
        let mut spins = 0;
        loop {
            if shared.stop.load(Ordering::Acquire) {
                return;
            }
            if shared.generation.load(Ordering::Acquire) != seen {
                break;
            }
            if spins < SPINS {
                spins += 1;
                std::hint::spin_loop();
                continue;
            }
            let guard = shared.sleep.lock().unwrap_or_else(|e| e.into_inner());
            // Counted before the last look at `generation`, while `run` moves
            // that on before it looks at the count: one of them sees the other.
            shared.asleep.fetch_add(1, Ordering::SeqCst);
            if shared.generation.load(Ordering::SeqCst) == seen
                && !shared.stop.load(Ordering::SeqCst)
            {
                drop(shared.wake.wait(guard).unwrap_or_else(|e| e.into_inner()));
            }
            shared.asleep.fetch_sub(1, Ordering::SeqCst);
        }
        seen = shared.generation.load(Ordering::Acquire);
        // SAFETY: see `Shared`; `run` waits for `left` to reach zero before
        // the task it points to goes away.
        if let Some(task) = unsafe { *shared.task.get() } {
            unsafe { (*task)(index) };
        }
        shared.left.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Pool {
    pub fn new(threads: usize) -> Self {
        let shared = Arc::new(Shared {
            task: UnsafeCell::new(None),
            generation: AtomicU64::new(0),
            left: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            asleep: AtomicUsize::new(0),
            sleep: Mutex::new(()),
            wake: Condvar::new(),
        });
        // The calling thread is worker 0 and does its share in `run`.
        let workers = (1..threads.max(1))
            .map(|index| {
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || worker(&shared, index))
            })
            .collect();
        Pool { shared, workers }
    }

    /// Workers, the calling thread among them.
    pub fn threads(&self) -> usize {
        self.workers.len() + 1
    }

    /// Runs `task(worker)` once on every worker and waits for all of them.
    pub fn run(&self, task: &(dyn Fn(usize) + Sync)) {
        // SAFETY: the lifetime is erased only for the duration of this call,
        // which returns after every worker is done with the pointer.
        let erased: *const Task =
            unsafe { std::mem::transmute(task as *const (dyn Fn(usize) + Sync)) };
        // SAFETY: no job is in flight (the previous `run` waited for all).
        unsafe { *self.shared.task.get() = Some(erased) };
        self.shared
            .left
            .store(self.workers.len(), Ordering::Release);
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        if self.shared.asleep.load(Ordering::SeqCst) > 0 {
            drop(self.shared.sleep.lock().unwrap_or_else(|e| e.into_inner()));
            self.shared.wake.notify_all();
        }
        task(0);
        let mut spins = 0u32;
        while self.shared.left.load(Ordering::Acquire) > 0 {
            if spins < SPINS * 50 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        // SAFETY: every worker has finished with the task.
        unsafe { *self.shared.task.get() = None };
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        drop(self.shared.sleep.lock().unwrap_or_else(|e| e.into_inner()));
        self.shared.wake.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Jobs reach every worker, whether it spins or sleeps when they come.
    #[test]
    fn every_worker_runs_every_job() {
        let pool = Pool::new(4);
        let count = AtomicUsize::new(0);
        for round in 0..300 {
            pool.run(&|_| {
                count.fetch_add(1, Ordering::Relaxed);
            });
            if round % 60 == 0 {
                // Long enough for them to fall asleep.
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
        assert_eq!(count.load(Ordering::Relaxed), 300 * 4);
    }
}
