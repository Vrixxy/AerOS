//! One caller at a time in the Linux drivers' module, and no endless wait for
//! a program's request that never finishes there.
#![cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]

use crate::serial;
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

/// Held around every call into the module: its C code assumes one caller at
/// a time (no locks of its own), and program ioctls arrive from any core.
static ENTRY: crate::sync::TicketLock<()> = crate::sync::TicketLock::new(());

/// The program's or guest's request that holds `ENTRY`: when it began (0:
/// none), on which core, and what it is.
struct Request {
    since: AtomicU64,
    core: AtomicU32,
    what: AtomicU32,
    /// It took longer than `REQUEST_LIMIT_NS`: nobody waits for it any more.
    lost: AtomicBool,
}

static REQUEST: Request = Request {
    since: AtomicU64::new(0),
    core: AtomicU32::new(0),
    what: AtomicU32::new(0),
    lost: AtomicBool::new(false),
};
const REQUEST_LIMIT_NS: u64 = 4_000_000_000;

/// The latest requests, for the report of one that never ends.
static HISTORY: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
static REQUESTS: AtomicU32 = AtomicU32::new(0);

/// Marks the holder of `ENTRY` as working for a program until dropped.
struct RequestMark;

impl RequestMark {
    fn new(what: u32) -> Self {
        REQUEST.core.store(crate::arch::apic::current_id(), Relaxed);
        REQUEST.what.store(what, Relaxed);
        let at = REQUESTS.fetch_add(1, Relaxed) as usize % HISTORY.len();
        HISTORY[at].store(what, Relaxed);
        REQUEST
            .since
            .store(crate::time::monotonic_nanoseconds().max(1), Release);
        Self
    }
}

impl Drop for RequestMark {
    fn drop(&mut self) {
        REQUEST.since.store(0, Release);
        REQUEST.lost.store(false, Relaxed);
    }
}

/// Waits for `ENTRY`, but not for a program's request that never ends: the
/// screen must go on without the chip then.
fn enter() -> Option<crate::sync::TicketGuard<'static, ()>> {
    loop {
        if let Some(entry) = ENTRY.try_lock() {
            return Some(entry);
        }
        if REQUEST.lost.load(Relaxed) {
            return None;
        }
        let since = REQUEST.since.load(Acquire);
        if since != 0
            && crate::time::monotonic_nanoseconds().saturating_sub(since) > REQUEST_LIMIT_NS
            && !REQUEST.lost.swap(true, Relaxed)
        {
            report_stuck();
        }
        core::hint::spin_loop();
    }
}

/// One line for the serial log and LINUX.LOG, which reaches the disk within
/// seconds.
fn report(arguments: core::fmt::Arguments<'_>) {
    serial::format(format_args!("{arguments}\n"));
    #[cfg(feature = "linux-drivers")]
    crate::linux::log_line(arguments);
}

/// Logs what the request that never ends is, the ones before it, and where
/// in the module (`m`) or the kernel (`k`) it is, a few times over.
fn report_stuck() {
    let core = REQUEST.core.load(Relaxed);
    report(format_args!(
        "AEROS_GPU_STUCK request={:#x} core={core}",
        REQUEST.what.load(Relaxed)
    ));
    let count = REQUESTS.load(Relaxed);
    for back in (0..HISTORY.len() as u32).rev() {
        let at = count.wrapping_sub(back + 1) as usize % HISTORY.len();
        report(format_args!(
            "AEROS_GPU_STUCK_BEFORE -{back} {:#x}",
            HISTORY[at].load(Relaxed)
        ));
    }
    #[cfg(all(feature = "screen-log", feature = "linux-drivers"))]
    if core != crate::arch::apic::current_id() {
        use crate::arch::interrupts;
        const TEXT: u64 = 0x80_0000;
        let base = crate::uefi::image_base(report_stuck as *const () as usize).unwrap_or(0) as u64;
        let (module, size) = crate::linux::module_range();
        let place = |value: u64| {
            if (1..size).contains(&value.wrapping_sub(module)) {
                Some(('m', value - module))
            } else if (1..TEXT).contains(&value.wrapping_sub(base)) {
                Some(('k', value - base))
            } else {
                None
            }
        };
        for sample in 0..6 {
            interrupts::arm_nmi_probe();
            let _ = crate::arch::apic::send_nmi(core);
            let until = crate::time::monotonic_nanoseconds().saturating_add(20_000_000);
            while crate::time::monotonic_nanoseconds() < until {
                core::hint::spin_loop();
            }
            let Some((rip, _)) = interrupts::nmi_probe() else {
                continue;
            };
            let (kind, at) = place(rip).unwrap_or(('?', rip));
            report(format_args!("AEROS_GPU_STUCK_AT {sample} {kind}{at:#x}"));
            let mut stack = [0u64; interrupts::NMI_STACK_WORDS];
            interrupts::nmi_stack(&mut stack);
            for (depth, value) in stack.into_iter().enumerate() {
                if let Some((kind, at)) = place(value) {
                    report(format_args!(
                        "AEROS_GPU_STUCK_FROM {sample} {depth} {kind}{at:#x}"
                    ));
                }
            }
        }
    }
}

/// `lost` is the answer when a program's request keeps the module for ever.
pub fn locked<R>(lost: R, call: impl FnOnce() -> R) -> R {
    match enter() {
        Some(_entry) => call(),
        None => lost,
    }
}

/// `locked`, for a program: others stop waiting for it after a while.
pub fn locked_for<R>(what: u32, lost: R, call: impl FnOnce() -> R) -> R {
    locked(lost, || {
        let _mark = RequestMark::new(what);
        call()
    })
}

/// The module for a program without waiting. `Err(true)`: an earlier request
/// never ended; `Err(false)`: ask again shortly.
pub fn try_for(what: u32) -> Result<Held, bool> {
    if REQUEST.lost.load(Relaxed) {
        return Err(true);
    }
    let entry = ENTRY.try_lock().ok_or(false)?;
    Ok(Held {
        _mark: RequestMark::new(what),
        _entry: entry,
    })
}

/// The mark goes before the lock does.
pub struct Held {
    _mark: RequestMark,
    _entry: crate::sync::TicketGuard<'static, ()>,
}

/// A request that never ends must not hold up the desktop, and one that ends
/// late gives the chip back.
pub fn stuck_self_test() -> bool {
    let entry = ENTRY.lock();
    let mark = RequestMark::new(0);
    REQUEST.since.store(1, Release);
    REQUEST.core.store(crate::arch::apic::current_id(), Relaxed);
    let skipped = locked(true, || false);
    drop(mark);
    drop(entry);
    let back = locked(false, || true);
    let verified = skipped && back;
    serial::format(format_args!(
        "AEROS_DRIVER_STUCK skipped={skipped} back={back} verified={verified}\n"
    ));
    verified
}
