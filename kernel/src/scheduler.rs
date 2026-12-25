use core::alloc::Layout;
use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::panic::Location;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::acpi::MAX_PROCESSORS;
use crate::{arch, heap, slab};

pub const MAX_TASKS: usize = 64;
/// Task slots user programs can never take, so services and the kernel's own
/// helpers can always start.
pub const KERNEL_RESERVE: usize = 8;
/// Most tasks unelevated programs may hold together (Linux's RLIMIT_NPROC).
pub const UNPRIVILEGED_TASKS: usize = 32;
const STACK_SIZE: usize = 64 * 1024;
const STACK_ALIGNMENT: usize = 16;
/// Syscalls and interrupts run on this stack, where `fork`, `execve` and the
/// process-creation paths build and copy `ProcessAddressSpace` values (about
/// 33 KiB each, by value), so it is deliberately large.
const INTERRUPT_STACK_SIZE: usize = 256 * 1024;
const RSP0_CPU: usize = 0;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum TaskState {
    Empty,
    Ready,
    Running,
    Exited,
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Context {
    rsp: u64,
}

/// What a tracer asked a stopped tracee to do next.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    Wait,
    Continue,
    Syscall,
    Step,
    Kill,
}

/// Debugger (ptrace) state of a task.
#[derive(Clone, Copy)]
pub struct Trace {
    /// The process watching this task (0: nobody).
    pub tracer: u64,
    pub stopped: bool,
    /// The stop has been reported to the tracer by `wait4`.
    pub reported: bool,
    /// The `wait4` status of the stop.
    pub status: u32,
    pub resume: Resume,
    /// The signal the tracer wants delivered when the tracee resumes.
    pub signal: u64,
    pub options: u32,
    /// The registers at the stop, in `user_regs_struct` order.
    pub regs: [u64; 27],
    pub dirty: bool,
    /// 0: a signal or event stop, 1: system call entry, 2: system call exit.
    pub kind: u8,
    /// The tracer asked for stops at system calls.
    pub syscall_stops: bool,
    /// The signal of the current stop.
    pub stop_signal: u64,
}

impl Trace {
    pub const NONE: Trace = Trace {
        tracer: 0,
        stopped: false,
        reported: false,
        status: 0,
        resume: Resume::Wait,
        signal: 0,
        options: 0,
        regs: [0; 27],
        dirty: false,
        kind: 0,
        syscall_stops: false,
        stop_signal: 0,
    };
}

#[derive(Clone, Copy)]
struct Task {
    id: u64,
    state: TaskState,
    context: Context,
    stack_base: usize,
    stack_size: usize,
    fpu_base: usize,
    fpu_size: usize,
    switches: u64,
    user_context: arch::user::UserTaskContext,
    user_entry: u64,
    user_stack: u64,
    user_start: u64,
    user_end: u64,
    interrupt_stack_base: usize,
    interrupt_stack_top: u64,
    cr3: u64,
    process_space: Option<arch::paging::ProcessAddressSpace>,
    fork_snapshot: Option<arch::user::ForkSnapshot>,
    parent_id: u64,
    /// POSIX process group and session ids. A freshly `spawn()`ed task
    /// starts as its own group leader and session leader (`pgid == sid ==
    /// id`, set in `spawn()` once `id` is known); `fork_current_user_task`
    /// overwrites both with the parent's, since a forked child inherits its
    /// parent's group/session rather than starting new ones (`setpgid`/
    /// `setsid` change them explicitly afterward, same as real POSIX).
    pgid: u64,
    sid: u64,
    process_state: crate::syscall::ProcessState,
    nice: i8,
    skipped: u8,
    /// Thread group id: the id of the task that started the process, 0 for a
    /// task that is not a thread (its own group).
    tgid: u64,
    /// The user-mode FS base (thread pointer), kept while the task is switched out.
    fs_base: u64,
    /// `CLONE_CHILD_CLEARTID` / `set_tid_address`: a word cleared and woken at exit.
    clear_child_tid: u64,
    /// `set_robust_list`: the head of the robust futex list.
    robust_list: u64,
    /// The status set by `exit_group` (the leader's slot holds it), `u64::MAX` until then.
    group_code: u64,
    trace: Trace,
    /// The processor that last ran the task in user mode (for the SMP test and `ps`).
    last_cpu: u8,
    /// A kill that reached the task while it was running on another processor;
    /// it ends itself at its next entry into the kernel.
    /// The signal that ended it there (0: none).
    kill_pending: u8,
    /// Stopped by a stop signal (job control): not run again until SIGCONT.
    job_stopped: bool,
    /// The leader's slot: a stop (its signal) and a continue the parent's
    /// `wait4` has not reported yet.
    stop_report: u8,
    continue_report: bool,
    /// `PR_SET_PDEATHSIG`: the signal this task gets when its parent exits.
    death_signal: u8,
    /// CPUs it may run on (sched_setaffinity), 0 for any.
    affinity: u64,
    /// `PR_SET_NAME` (0 bytes: the program's name).
    name: [u8; 16],
    name_length: u8,
    /// When the task first ran and when it ended (monotonic nanoseconds; SMP test).
    started_ns: u64,
    ended_ns: u64,
    /// CPU time the timer ticks charged to the process (leader's slot holds
    /// the sum of its threads), in nanoseconds.
    cpu_user_ns: u64,
    cpu_system_ns: u64,
    /// CPU time of the children this process has waited for (and theirs).
    children_user_ns: u64,
    children_system_ns: u64,
    /// The path the program was started or last exec'd from (`/proc/self/exe`).
    exe: [u8; 64],
    exe_length: u8,
    /// The parent has collected this task's exit status (`wait4`); until
    /// then an exited process stays a zombie while its parent lives.
    waited: bool,
    /// `vfs::as_user`/`as_system` scope of the code this task runs now.
    file_scope: u8,
}

impl Task {
    const EMPTY: Self = Self {
        id: 0,
        state: TaskState::Empty,
        context: Context { rsp: 0 },
        stack_base: 0,
        stack_size: 0,
        fpu_base: 0,
        fpu_size: 0,
        switches: 0,
        user_context: arch::user::UserTaskContext::EMPTY,
        user_entry: 0,
        user_stack: 0,
        user_start: 0,
        user_end: 0,
        interrupt_stack_base: 0,
        interrupt_stack_top: 0,
        cr3: 0,
        process_space: None,
        fork_snapshot: None,
        parent_id: 0,
        pgid: 0,
        sid: 0,
        process_state: crate::syscall::ProcessState::EMPTY,
        nice: 0,
        skipped: 0,
        tgid: 0,
        fs_base: 0,
        clear_child_tid: 0,
        robust_list: 0,
        group_code: u64::MAX,
        trace: Trace::NONE,
        last_cpu: 0,
        kill_pending: 0,
        job_stopped: false,
        stop_report: 0,
        continue_report: false,
        death_signal: 0,
        affinity: 0,
        name: [0; 16],
        name_length: 0,
        started_ns: 0,
        ended_ns: 0,
        cpu_user_ns: 0,
        cpu_system_ns: 0,
        children_user_ns: 0,
        children_system_ns: 0,
        exe: [0; 64],
        exe_length: 0,
        waited: false,
        file_scope: 0,
    };
}

struct Scheduler {
    tasks: [Task; MAX_TASKS],
    current: usize,
    next_id: u64,
    initialized: bool,
    context_switches: u64,
    fpu_template_base: usize,
    fpu_state_bytes: usize,
    fpu_switches: u64,
}

impl Scheduler {
    const fn empty() -> Self {
        Self {
            tasks: [Task::EMPTY; MAX_TASKS],
            current: 0,
            next_id: 1,
            initialized: false,
            context_switches: 0,
            fpu_template_base: 0,
            fpu_state_bytes: 0,
            fpu_switches: 0,
        }
    }

    /// `empty()` in place: the task table is too big for a temporary.
    fn reset(&mut self) {
        self.tasks.fill(Task::EMPTY);
        self.current = 0;
        self.next_id = 1;
        self.initialized = false;
        self.context_switches = 0;
        self.fpu_template_base = 0;
        self.fpu_state_bytes = 0;
        self.fpu_switches = 0;
    }

    fn initialize(&mut self, main_fpu: usize, template_fpu: usize, fpu_state_bytes: usize) {
        self.tasks.fill(Task::EMPTY);
        self.tasks[0] = Task {
            id: 0,
            state: TaskState::Running,
            context: Context { rsp: 0 },
            stack_base: 0,
            stack_size: 0,
            fpu_base: main_fpu,
            fpu_size: fpu_state_bytes,
            switches: 0,
            user_context: arch::user::UserTaskContext::EMPTY,
            user_entry: 0,
            user_stack: 0,
            user_start: 0,
            user_end: 0,
            interrupt_stack_base: 0,
            interrupt_stack_top: arch::gdt::default_ring0_stack(RSP0_CPU),
            cr3: 0,
            process_space: None,
            fork_snapshot: None,
            parent_id: 0,
            pgid: 0,
            sid: 0,
            process_state: crate::syscall::ProcessState::EMPTY,
            nice: 0,
            skipped: 0,
            tgid: 0,
            fs_base: 0,
            clear_child_tid: 0,
            robust_list: 0,
            group_code: u64::MAX,
            trace: Trace::NONE,
            last_cpu: 0,
            kill_pending: 0,
            job_stopped: false,
            stop_report: 0,
            continue_report: false,
            death_signal: 0,
            affinity: 0,
            name: [0; 16],
            name_length: 0,
            started_ns: 0,
            ended_ns: 0,
            cpu_user_ns: 0,
            cpu_system_ns: 0,
            children_user_ns: 0,
            children_system_ns: 0,
            exe: [0; 64],
            exe_length: 0,
            waited: false,
            file_scope: 0,
        };
        self.current = 0;
        self.next_id = 1;
        self.initialized = true;
        self.context_switches = 0;
        self.fpu_template_base = template_fpu;
        self.fpu_state_bytes = fpu_state_bytes;
        self.fpu_switches = 0;
        arch::gdt::set_ring0_stack(RSP0_CPU, self.tasks[0].interrupt_stack_top);
    }

    /// The thread group a task belongs to (its own id unless it is a thread).
    fn group(&self, slot: usize) -> u64 {
        let task = &self.tasks[slot];
        if task.tgid == 0 { task.id } else { task.tgid }
    }

    /// The slot of the task that started the process `slot` belongs to; it owns
    /// the address space and the stored shared state.
    fn leader_slot(&self, slot: usize) -> usize {
        let group = self.group(slot);
        self.tasks
            .iter()
            .position(|task| task.id == group && task.state != TaskState::Empty)
            .unwrap_or(slot)
    }

    /// Whether a user program may take another task slot. `unlimited` is the
    /// asking program's own standing; the others' comes from their saved
    /// state, except the running process `current`, whose live state is
    /// `current_unlimited`.
    fn user_room(&self, unlimited: bool, current: Option<(u64, bool)>) -> bool {
        let free = self
            .tasks
            .iter()
            .filter(|task| task.state == TaskState::Empty)
            .count();
        if free <= KERNEL_RESERVE {
            return false;
        }
        if unlimited {
            return true;
        }
        let limited = (0..MAX_TASKS)
            .filter(|&slot| {
                let task = &self.tasks[slot];
                if task.state == TaskState::Empty || task.cr3 == 0 {
                    return false;
                }
                let group = self.group(slot);
                match current {
                    Some((running, live)) if running == group => !live,
                    _ => !crate::syscall::state_unlimited(
                        &self.tasks[self.leader_slot(slot)].process_state,
                    ),
                }
            })
            .count();
        limited < UNPRIVILEGED_TASKS
    }

    /// Whether another task of the same process is still alive.
    fn group_has_others(&self, slot: usize) -> bool {
        let group = self.group(slot);
        self.tasks.iter().enumerate().any(|(index, task)| {
            index != slot
                && task.state != TaskState::Empty
                && task.state != TaskState::Exited
                && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        })
    }

    /// Whether any task of process `group` has not exited.
    fn group_live(&self, group: u64) -> bool {
        self.tasks.iter().any(|task| {
            task.state != TaskState::Empty
                && task.state != TaskState::Exited
                && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        })
    }

    /// Ends the other threads of `group` for the task in slot `current`: the
    /// ones not running are finished at once, the ones running on another
    /// processor are told to end themselves at their next entry into the
    /// kernel. Returns whether any of the latter remain.
    fn end_siblings(&mut self, current: usize, group: u64) -> bool {
        let mut pending = false;
        for index in 0..MAX_TASKS {
            let member = &mut self.tasks[index];
            if index == current
                || (if member.tgid == 0 {
                    member.id
                } else {
                    member.tgid
                }) != group
            {
                continue;
            }
            match member.state {
                TaskState::Ready => member.state = TaskState::Exited,
                TaskState::Running if crate::kernel_lock::active() => {
                    member.kill_pending = 9;
                    pending = true;
                    kick_task(index);
                }
                _ => {}
            }
        }
        pending
    }

    /// Moves the Linux process state across a context switch. Tasks of one
    /// process share everything but the signal mask, pending signals and
    /// alternate stack, so inside a process only those change hands; between
    /// processes the shared part goes to the leader's slot and comes from the
    /// next leader's. `discard` drops the departing task's state (it is gone).
    fn switch_state(&mut self, current: usize, next: usize, discard: bool) {
        let live = crate::syscall::save_process_state();
        self.tasks[current].process_state.copy_thread_from(&live);
        if self.group(current) == self.group(next) {
            crate::syscall::restore_thread_state(&self.tasks[next].process_state);
            return;
        }
        if !discard {
            let leader = self.leader_slot(current);
            self.tasks[leader].process_state.copy_shared_from(&live);
        }
        let leader_next = self.leader_slot(next);
        let mut incoming = self.tasks[leader_next].process_state;
        incoming.copy_thread_from(&self.tasks[next].process_state);
        crate::syscall::restore_process_state(&incoming);
    }

    /// nice value; a task passed over for long enough gains priority, so no
    /// ready task starves.
    fn next_ready(&mut self) -> Option<usize> {
        self.pick_ready(false)
    }

    /// Next task for one that gives up the CPU by itself (a blocked read, a
    /// wait, an exit). Real work comes first: the boot task idles with `hlt`
    /// and would sleep a whole timer tick if it were handed the CPU while
    /// another task could run. It still gets its turn when nothing else is
    /// ready, and the timer tick schedules it normally, so it is never
    /// starved.
    fn next_ready_for_yield(&mut self) -> Option<usize> {
        self.pick_ready(true).or_else(|| self.pick_ready(false))
    }

    fn pick_ready(&mut self, skip_boot_task: bool) -> Option<usize> {
        self.pick_with(skip_boot_task, None, None)
    }

    /// `pick_ready`, optionally for a given processor when user tasks run on
    /// several: the boot task belongs to the bootstrap processor, and a task
    /// whose process is already running on another processor must wait (an
    /// address space is active on one processor at a time).
    fn pick_with(
        &mut self,
        skip_boot_task: bool,
        cpu: Option<usize>,
        yielding: Option<usize>,
    ) -> Option<usize> {
        if cpu == Some(0) && !BSP_RUNS_TASKS.load(Ordering::Acquire) {
            return None;
        }
        let mut candidates = [(0usize, 0i8, 0u8); MAX_TASKS];
        let mut count = 0;
        for distance in 1..=MAX_TASKS {
            let index = (self.current + distance) % MAX_TASKS;
            if skip_boot_task && index == BOOT_TASK_SLOT {
                continue;
            }
            if let Some(cpu) = cpu
                && ((index == BOOT_TASK_SLOT && cpu != 0)
                    || (!PARALLEL_THREADS.load(Ordering::Acquire)
                        && self.process_running_elsewhere(index, yielding)))
            {
                continue;
            }
            let task = &self.tasks[index];
            if let Some(cpu) = cpu
                && !affinity_allows(task.affinity, cpu)
            {
                continue;
            }
            if task.state == TaskState::Ready && !task.job_stopped {
                candidates[count] = (index, task.nice, task.skipped);
                count += 1;
            }
        }
        let chosen = pick_weighted(&candidates[..count])?;
        for (index, _, _) in &candidates[..count] {
            let task = &mut self.tasks[*index];
            task.skipped = if *index == chosen {
                0
            } else {
                task.skipped.saturating_add(1)
            };
        }
        Some(chosen)
    }

    /// Whether another task of `candidate`'s process is running, apart from
    /// the one that is giving up its processor right now.
    fn process_running_elsewhere(&self, candidate: usize, yielding: Option<usize>) -> bool {
        let group = self.group(candidate);
        self.tasks.iter().enumerate().any(|(index, task)| {
            index != candidate
                && Some(index) != yielding
                && task.state == TaskState::Running
                && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        })
    }

    /// Makes `to` the task whose Linux process state is live in the statics:
    /// what a context switch does for those, without switching stacks. Used
    /// when a processor enters the kernel from the user task it was running.
    fn rebind(&mut self, to: usize) {
        let from = self.current;
        if from == to {
            return;
        }
        self.tasks[from].user_context = arch::user::save_task_context();
        self.switch_state(from, to, false);
        arch::user::restore_task_context(&self.tasks[to].user_context);
        self.current = to;
    }
}

/// The slot of the kernel's own boot context (the desktop loop), which waits
/// with `hlt` when idle.
const BOOT_TASK_SLOT: usize = 0;

const AGING_STEP: u8 = 4;

/// `(task index, nice, times passed over)` in round-robin order. The lowest
/// `nice - skipped / AGING_STEP` wins, the earliest in order on a tie.
pub(crate) fn pick_weighted(candidates: &[(usize, i8, u8)]) -> Option<usize> {
    candidates
        .iter()
        .min_by_key(|(_, nice, skipped)| i16::from(*nice) - i16::from(*skipped / AGING_STEP))
        .map(|(index, _, _)| *index)
}

pub fn set_nice(pid: u64, nice: i8) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    match scheduler
        .tasks
        .iter_mut()
        .find(|task| task.id == pid && task.id != 0 && task.state != TaskState::Empty)
    {
        Some(task) => {
            task.nice = nice.clamp(-20, 19);
            true
        }
        None => false,
    }
}

pub fn nice_of(pid: u64) -> Option<i8> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler
        .tasks
        .iter()
        .find(|task| task.id == pid && task.state != TaskState::Empty)
        .map(|task| task.nice)
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn priority_self_test() -> bool {
    let equal = pick_weighted(&[(3, 0, 0), (5, 0, 0), (1, 0, 0)]) == Some(3);
    let prefers_low_nice = pick_weighted(&[(3, 5, 0), (5, -3, 0), (1, 0, 0)]) == Some(5);
    let aging = pick_weighted(&[(3, 0, 0), (5, 3, 16)]) == Some(5);
    let not_yet = pick_weighted(&[(3, 0, 0), (5, 3, 8)]) == Some(3);
    let empty = pick_weighted(&[]).is_none();
    equal && prefers_low_nice && aging && not_yet && empty
}

#[repr(align(64))]
struct SchedulerStorage(UnsafeCell<Scheduler>);

// SAFETY: every access goes through `table`, under its rule.
unsafe impl Sync for SchedulerStorage {}

static SCHEDULER: SchedulerStorage = SchedulerStorage(UnsafeCell::new(Scheduler::empty()));
static BAD_ACCESSES: AtomicU64 = AtomicU64::new(0);
const BAD_SITES: usize = 24;
/// Distinct places that broke the rule: where, how often, and why (bit 0
/// interrupts on, bit 1 another processor).
static BAD_SITE: [AtomicPtr<Location<'static>>; BAD_SITES] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; BAD_SITES];
static BAD_SITE_COUNT: [AtomicU64; BAD_SITES] = [const { AtomicU64::new(0) }; BAD_SITES];
static BAD_SITE_WHY: [AtomicU32; BAD_SITES] = [const { AtomicU32::new(0) }; BAD_SITES];

/// The scheduler's table. The caller has interrupts off on this processor (so
/// the timer can't switch tasks mid-update) and is the only processor in the
/// kernel: the big kernel lock's holder, or the bootstrap processor while
/// user programs run on one. An access that breaks this is counted, and the
/// first one's place kept, for the boot test.
#[track_caller]
fn table() -> &'static mut Scheduler {
    check_access(Location::caller());
    // SAFETY: under the rule above no other processor and no interrupt
    // handler on this one touches the table while the caller uses it.
    unsafe { &mut *SCHEDULER.0.get() }
}

/// `table` for reading.
#[track_caller]
fn table_ref() -> &'static Scheduler {
    check_access(Location::caller());
    // SAFETY: as in `table`.
    unsafe { &*SCHEDULER.0.get() }
}

/// Whether this processor may use the table: it holds the kernel lock, or
/// the lock scheme is off and it is the bootstrap processor (the only one
/// that runs tasks then).
fn owns_table() -> bool {
    if crate::kernel_lock::active() {
        crate::kernel_lock::held_by_me()
    } else {
        crate::kernel_lock::this_cpu() == 0
    }
}

fn check_access(place: &'static Location<'static>) {
    let other_processor = !owns_table();
    let why = u32::from(arch::interrupts_enabled()) | (u32::from(other_processor) << 1);
    record_bad_access(place, why);
}

/// Notes a use of state that only the desktop loop may touch (the boot task
/// on the bootstrap processor: the clipboard, the Store and browser models).
/// A use from anywhere else is counted with the bad table accesses.
#[track_caller]
pub fn expect_desktop() {
    let place = Location::caller();
    let _off = arch::InterruptsOff::new();
    let on_desktop = crate::kernel_lock::this_cpu() == 0
        && (!crate::kernel_lock::active() || crate::kernel_lock::held_by_me())
        && {
            // SAFETY: interrupts are off and this processor owns the table
            // (checked just above), as `table` requires.
            let scheduler = unsafe { &*SCHEDULER.0.get() };
            !scheduler.initialized || scheduler.current == BOOT_TASK_SLOT
        };
    record_bad_access(place, if on_desktop { 0 } else { 4 });
}

fn record_bad_access(place: &'static Location<'static>, why: u32) {
    if why == 0 {
        return;
    }
    BAD_ACCESSES.fetch_add(1, Ordering::Relaxed);
    let wanted = place as *const Location<'static> as *mut Location<'static>;
    for index in 0..BAD_SITES {
        let claimed = match BAD_SITE[index].compare_exchange(
            core::ptr::null_mut(),
            wanted,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => true,
            Err(existing) => existing == wanted,
        };
        if claimed {
            BAD_SITE_COUNT[index].fetch_add(1, Ordering::Relaxed);
            BAD_SITE_WHY[index].fetch_or(why, Ordering::Relaxed);
            return;
        }
    }
}

/// How many scheduler-table accesses broke `table`'s rule.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn bad_accesses() -> u64 {
    BAD_ACCESSES.load(Ordering::Relaxed)
}

/// The `index`th distinct place that broke the rule: file, line, count, why.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn bad_access_site(index: usize) -> Option<(&'static str, u32, u64, u32)> {
    let place = BAD_SITE.get(index)?.load(Ordering::Acquire);
    // SAFETY: only ever set from `Location::caller()`, which lives forever.
    let place = unsafe { place.as_ref() }?;
    Some((
        place.file(),
        place.line(),
        BAD_SITE_COUNT[index].load(Ordering::Relaxed),
        BAD_SITE_WHY[index].load(Ordering::Relaxed),
    ))
}
static TASK_A_PHASE: AtomicU32 = AtomicU32::new(0);
static TASK_B_PHASE: AtomicU32 = AtomicU32::new(0);
static FPU_A_VALID: AtomicU32 = AtomicU32::new(0);
static FPU_B_VALID: AtomicU32 = AtomicU32::new(0);
static PREEMPT_A_PHASE: AtomicU32 = AtomicU32::new(0);
static PREEMPT_B_PHASE: AtomicU32 = AtomicU32::new(0);
static PREEMPT_A_WORK: AtomicU32 = AtomicU32::new(0);
static PREEMPT_B_WORK: AtomicU32 = AtomicU32::new(0);
static PREEMPT_FPU_A_VALID: AtomicU32 = AtomicU32::new(0);
static PREEMPT_FPU_B_VALID: AtomicU32 = AtomicU32::new(0);
static PREEMPT_TICKS: AtomicU32 = AtomicU32::new(0);
static PREEMPTION_ENABLED: AtomicU32 = AtomicU32::new(0);
static USER_TASK_EXIT: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(u64::MAX) }; MAX_TASKS];
static DEFAULT_CR3: AtomicU64 = AtomicU64::new(0);
static ACTIVE_CR3: AtomicU64 = AtomicU64::new(0);

pub fn set_default_cr3(root_physical: u64) {
    DEFAULT_CR3.store(root_physical, Ordering::Release);
    ACTIVE_CR3.store(root_physical, Ordering::Release);
}

/// The task whose user code this processor is running (or last ran) in user
/// mode, by slot; read when the processor enters the kernel again.
static CPU_TASK: [AtomicUsize; MAX_PROCESSORS] =
    [const { AtomicUsize::new(NO_TASK) }; MAX_PROCESSORS];
/// Where each application processor's idle loop waits while a task runs.
static IDLE_RSP: [AtomicU64; MAX_PROCESSORS] = [const { AtomicU64::new(0) }; MAX_PROCESSORS];
/// The address space each processor has loaded (to reload it when another
/// processor may have changed it since).
static CPU_CR3: [AtomicU64; MAX_PROCESSORS] = [const { AtomicU64::new(0) }; MAX_PROCESSORS];
static IDLE_MASK: AtomicU64 = AtomicU64::new(0);
/// Threads of one process may run on several processors at once.
static PARALLEL_THREADS: AtomicBool = AtomicBool::new(false);
/// Whether a processor is executing user code right now (set as it leaves the
/// kernel, cleared before it waits for the kernel lock on the way back in).
static IN_USER: [AtomicBool; MAX_PROCESSORS] = [const { AtomicBool::new(false) }; MAX_PROCESSORS];
/// A processor's cached translations of its address space went stale while it
/// ran something else (or sat in the kernel); it reloads before user code.
static FLUSH_PENDING: [AtomicBool; MAX_PROCESSORS] =
    [const { AtomicBool::new(false) }; MAX_PROCESSORS];
static BSP_RUNS_TASKS: AtomicBool = AtomicBool::new(false);
static AP_TIMERS: AtomicU64 = AtomicU64::new(0);
const AP_TICK_HZ: u32 = 250;
static DISPATCHES: [AtomicU64; MAX_PROCESSORS] = [const { AtomicU64::new(0) }; MAX_PROCESSORS];
const NO_TASK: usize = usize::MAX;

fn switch_cr3(target: &Task) {
    let root = if target.cr3 != 0 {
        target.cr3
    } else {
        DEFAULT_CR3.load(Ordering::Acquire)
    };
    if crate::kernel_lock::active() {
        let cpu = crate::kernel_lock::this_cpu();
        let stale = FLUSH_PENDING[cpu].swap(false, Ordering::AcqRel);
        if stale || CPU_CR3[cpu].load(Ordering::Acquire) != root {
            arch::paging::activate_root(root);
            CPU_CR3[cpu].store(root, Ordering::Release);
        }
        return;
    }
    if ACTIVE_CR3.load(Ordering::Acquire) != root {
        arch::paging::activate_root(root);
        ACTIVE_CR3.store(root, Ordering::Release);
    }
}

#[derive(Clone, Copy)]
pub struct SchedulerStats {
    pub tasks: usize,
    pub ready: usize,
    pub running: usize,
    pub exited: usize,
    pub context_switches: u64,
    pub stack_bytes: usize,
    pub fpu_tasks: usize,
    pub fpu_bytes: usize,
    pub fpu_switches: u64,
    pub fpu_isolation: bool,
    pub highest_task_id: u64,
}

fn release_fpu(pointer: NonNull<u8>) -> bool {
    Layout::from_size_align(
        arch::fpu::context_state_bytes(),
        arch::fpu::context_alignment(),
    )
    .is_ok_and(|layout| slab::deallocate(pointer, layout))
}

fn release_scheduler_memory(scheduler: &mut Scheduler) {
    for task in &scheduler.tasks {
        if task.stack_base != 0 {
            let released = NonNull::new(task.stack_base as *mut u8)
                .is_some_and(|pointer| heap::HEAP.deallocate(pointer));
            if !released {
                arch::halt_forever();
            }
        }
        if task.fpu_base != 0 {
            let released = NonNull::new(task.fpu_base as *mut u8).is_some_and(release_fpu);
            if !released {
                arch::halt_forever();
            }
        }
        if task.interrupt_stack_base != 0 {
            let released = NonNull::new(task.interrupt_stack_base as *mut u8)
                .is_some_and(|pointer| heap::HEAP.deallocate(pointer));
            if !released {
                arch::halt_forever();
            }
        }
        if let Some(space) = task.process_space.as_ref()
            && !arch::paging::destroy_process(space)
        {
            arch::halt_forever();
        }
    }
    if scheduler.fpu_template_base != 0 {
        let released =
            NonNull::new(scheduler.fpu_template_base as *mut u8).is_some_and(release_fpu);
        if !released {
            arch::halt_forever();
        }
    }
}

pub fn initialize() {
    arch::disable_interrupts();
    // Every self-test in this chain calls initialize() to start from a
    // clean scheduler, but that only resets the Task array -- it doesn't
    // touch syscall.rs's live Linux-ABI statics (fd table, cwd, signal
    // state), which task 0 (this very call site) will pick back up as its
    // own state on the very next context switch. Reset those too, so one
    // self-test's Linux-ABI syscalls (chdir, open, sigaction, ...) can't
    // leak into the next one's task 0.
    crate::syscall::reset_scheduled_process_state();
    let scheduler = table();
    release_scheduler_memory(scheduler);
    scheduler.reset();
    let fpu_state_bytes = arch::fpu::context_state_bytes();
    let Ok(fpu_layout) = Layout::from_size_align(fpu_state_bytes, arch::fpu::context_alignment())
    else {
        return;
    };
    let Some(main_fpu) = slab::allocate(fpu_layout) else {
        return;
    };
    let Some(template_fpu) = slab::allocate(fpu_layout) else {
        slab::deallocate(main_fpu, fpu_layout);
        return;
    };
    // SAFETY: both areas are fresh slab blocks of the size and alignment the
    // FPU save format needs.
    let initialized = unsafe {
        arch::fpu::save_context(main_fpu.as_ptr())
            && arch::fpu::reset_context()
            && arch::fpu::save_context(template_fpu.as_ptr())
            && arch::fpu::restore_context(main_fpu.as_ptr())
    };
    if !initialized {
        slab::deallocate(template_fpu, fpu_layout);
        slab::deallocate(main_fpu, fpu_layout);
        return;
    }
    scheduler.initialize(
        main_fpu.as_ptr() as usize,
        template_fpu.as_ptr() as usize,
        fpu_state_bytes,
    );
}

pub fn spawn(entry: extern "C" fn() -> !) -> Option<u64> {
    arch::disable_interrupts();
    let stack_layout = Layout::from_size_align(STACK_SIZE, STACK_ALIGNMENT).ok()?;
    let stack = heap::HEAP.allocate(stack_layout)?;
    let scheduler = table();
    if !scheduler.initialized {
        heap::HEAP.deallocate(stack);
        return None;
    }
    let Some(slot) = scheduler
        .tasks
        .iter()
        .position(|task| task.state == TaskState::Empty)
    else {
        heap::HEAP.deallocate(stack);
        return None;
    };
    // reap() leaves a freed slot's exit status behind; the new task starts clean.
    USER_TASK_EXIT[slot].store(u64::MAX, Ordering::Release);
    let Ok(fpu_layout) =
        Layout::from_size_align(scheduler.fpu_state_bytes, arch::fpu::context_alignment())
    else {
        heap::HEAP.deallocate(stack);
        return None;
    };
    let Some(fpu) = slab::allocate(fpu_layout) else {
        heap::HEAP.deallocate(stack);
        return None;
    };
    let Ok(interrupt_layout) = Layout::from_size_align(INTERRUPT_STACK_SIZE, STACK_ALIGNMENT)
    else {
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    let Some(interrupt_stack) = heap::HEAP.allocate(interrupt_layout) else {
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    let stack_base = stack.as_ptr() as usize;
    let Some(stack_end) = stack_base.checked_add(STACK_SIZE) else {
        heap::HEAP.deallocate(interrupt_stack);
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    let Some(fake_return) = stack_end.checked_sub(8) else {
        heap::HEAP.deallocate(interrupt_stack);
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    let Some(initial_rsp) = fake_return.checked_sub(72) else {
        heap::HEAP.deallocate(interrupt_stack);
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    let interrupt_stack_base = interrupt_stack.as_ptr() as usize;
    let Some(interrupt_stack_top) = interrupt_stack_base.checked_add(INTERRUPT_STACK_SIZE) else {
        heap::HEAP.deallocate(interrupt_stack);
        slab::deallocate(fpu, fpu_layout);
        heap::HEAP.deallocate(stack);
        return None;
    };
    // SAFETY: `fpu` and both stacks were just allocated for this task and
    // nothing else points into them; `initial_rsp..fake_return + 8` lies
    // inside the stack (checked above), and the template is
    // `fpu_state_bytes` long.
    unsafe {
        core::ptr::copy_nonoverlapping(
            scheduler.fpu_template_base as *const u8,
            fpu.as_ptr(),
            scheduler.fpu_state_bytes,
        );
        core::ptr::write_bytes(initial_rsp as *mut u8, 0, 64);
        core::ptr::write(
            (initial_rsp + 24) as *mut usize,
            entry as *const () as usize,
        );
        core::ptr::write(
            (initial_rsp + 64) as *mut usize,
            task_entry_trampoline as *const () as usize,
        );
        core::ptr::write(
            fake_return as *mut usize,
            task_return_guard as *const () as usize,
        );
    }
    let id = scheduler.next_id;
    scheduler.next_id = scheduler.next_id.wrapping_add(1).max(1);
    scheduler.tasks[slot] = Task {
        id,
        state: TaskState::Ready,
        context: Context {
            rsp: initial_rsp as u64,
        },
        stack_base,
        stack_size: STACK_SIZE,
        fpu_base: fpu.as_ptr() as usize,
        fpu_size: scheduler.fpu_state_bytes,
        switches: 0,
        user_context: arch::user::UserTaskContext::EMPTY,
        user_entry: 0,
        user_stack: 0,
        user_start: 0,
        user_end: 0,
        interrupt_stack_base,
        interrupt_stack_top: interrupt_stack_top as u64,
        cr3: 0,
        process_space: None,
        fork_snapshot: None,
        parent_id: 0,
        pgid: id,
        sid: id,
        process_state: crate::syscall::ProcessState::EMPTY,
        nice: 0,
        skipped: 0,
        tgid: 0,
        fs_base: 0,
        clear_child_tid: 0,
        robust_list: 0,
        group_code: u64::MAX,
        trace: Trace::NONE,
        last_cpu: 0,
        kill_pending: 0,
        job_stopped: false,
        stop_report: 0,
        continue_report: false,
        death_signal: 0,
        affinity: 0,
        name: [0; 16],
        name_length: 0,
        started_ns: 0,
        ended_ns: 0,
        cpu_user_ns: 0,
        cpu_system_ns: 0,
        children_user_ns: 0,
        children_system_ns: 0,
        exe: [0; 64],
        exe_length: 0,
        waited: false,
        file_scope: 0,
    };
    wake_idle_processors();
    Some(id)
}

pub fn spawn_user(entry: u64, stack: u64, user_start: u64, user_end: u64) -> Option<(u64, usize)> {
    let id = spawn(user_task_trampoline)?;
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let slot = scheduler.tasks.iter().position(|task| task.id == id)?;
    scheduler.tasks[slot].user_entry = entry;
    scheduler.tasks[slot].user_stack = stack;
    scheduler.tasks[slot].user_start = user_start;
    scheduler.tasks[slot].user_end = user_end;
    Some((id, slot))
}

pub fn spawn_process(
    state: &arch::paging::PagingState,
    code: &[u8],
) -> Option<(u64, usize, arch::paging::ProcessAddressSpace)> {
    spawn_process_with(state, code, "/bin/program", &[b"/bin/program"])
}

/// `spawn_process` with an explicit program name and argv (a real ELF gets
/// them on its initial stack; raw probes ignore both).
pub fn spawn_process_with(
    state: &arch::paging::PagingState,
    code: &[u8],
    path: &str,
    args: &[&[u8]],
) -> Option<(u64, usize, arch::paging::ProcessAddressSpace)> {
    spawn_process_capturing(
        state,
        code,
        path,
        args,
        None,
        None,
        crate::capability::Capabilities::FULL,
    )
}

/// `spawn_process_with`, with the program's output (descriptors 1 and 2)
/// going into the capture pipe `capture` (`syscall::capture_create`) and the
/// capability sets it starts with.
pub fn spawn_process_capturing(
    state: &arch::paging::PagingState,
    code: &[u8],
    path: &str,
    args: &[&[u8]],
    capture: Option<usize>,
    input: Option<usize>,
    capabilities: crate::capability::Capabilities,
) -> Option<(u64, usize, arch::paging::ProcessAddressSpace)> {
    // On-execute protection: a detected image never gets an address space.
    if crate::antivirus::blocks_exec(code) {
        return None;
    }
    // A dynamically linked program starts through its interpreter.
    let parsed = crate::elf::ElfImage::parse(code);
    let interpreter = match &parsed {
        Ok(image) => match image.interpreter() {
            Some(interpreter_path) => Some(crate::vfs::file(interpreter_path).ok()?),
            None => None,
        },
        Err(_) => None,
    };
    let mut space =
        arch::paging::create_process_with(state, code, interpreter.as_ref().map(|file| file.data))?;
    if !space.verified {
        arch::paging::destroy_process(&space);
        return None;
    }
    // Every existing self-test probe is a raw machine-code blob that fails
    // ELF parsing (see `create_process`'s own dispatch) and must keep its
    // hand-tuned stack layout untouched; a real ELF image, on the other
    // hand, needs the standard argc/argv/envp/auxv contract set up before
    // it runs, or any std-linked binary's runtime init segfaults reading
    // `AT_RANDOM` off what would otherwise be a zeroed stack.
    if let Ok(image) = parsed {
        let interpreter_base = if interpreter.is_some() {
            arch::paging::process_virtual_base(space.user_slot)
                + arch::paging::interpreter_bias(&image)
        } else {
            0
        };
        // A new process gets a minimal environment, as `init` would give it.
        // A Terminal job draws on the Terminal's VT100 screen.
        let terminal: &[u8] = if input.is_some() {
            b"TERM=vt100"
        } else {
            b"TERM=dumb"
        };
        let environment: [&[u8]; 3] = [b"PATH=/bin:/usr/bin", b"HOME=/tmp", terminal];
        if !crate::process::prepare_scheduled_process_stack_with(
            &mut space,
            &image,
            path,
            args,
            &environment,
            interpreter_base,
        ) {
            arch::paging::destroy_process(&space);
            return None;
        }
    }
    let user_start = arch::paging::process_virtual_base(space.user_slot);
    let user_end = arch::paging::process_reserved_end(user_start);
    if !room_for(crate::syscall::capabilities_unlimited(capabilities), None) {
        arch::paging::destroy_process(&space);
        return None;
    }
    let Some((id, slot)) = spawn_user(space.entry, space.stack_top, user_start, user_end) else {
        arch::paging::destroy_process(&space);
        return None;
    };
    arch::disable_interrupts();
    let scheduler = table();
    if let Some(pipe) = capture {
        crate::syscall::attach_capture_pipe(&mut scheduler.tasks[slot].process_state, pipe);
    }
    if let Some(pipe) = input {
        crate::syscall::attach_input_pipe(&mut scheduler.tasks[slot].process_state, pipe);
    }
    crate::syscall::set_state_capabilities(&mut scheduler.tasks[slot].process_state, capabilities);
    scheduler.tasks[slot].cr3 = space.root_physical;
    scheduler.tasks[slot].process_space = Some(space);
    set_exe(&mut scheduler.tasks[slot], path);
    Some((id, slot, space))
}

/// Whether the running program may start another process or thread (the
/// kernel reserve and the unelevated cap); `fork` and `clone` answer EAGAIN
/// when it may not.
pub fn user_task_room() -> bool {
    let _off = arch::InterruptsOff::new();
    // SAFETY: interrupts are off; only this processor switches its task.
    let scheduler = table_ref();
    let live = crate::syscall::caller_unlimited();
    scheduler.user_room(live, Some((scheduler.group(scheduler.current), live)))
}

fn room_for(unlimited: bool, current: Option<(u64, bool)>) -> bool {
    let _off = arch::InterruptsOff::new();
    // SAFETY: interrupts are off; only this processor switches its task.
    let scheduler = table_ref();
    scheduler.user_room(unlimited, current)
}

pub fn fork_current_user_task(snapshot: &arch::user::ForkSnapshot) -> Option<u64> {
    if !user_task_room() {
        return None;
    }
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let parent_task_id = scheduler.tasks[current].id;
    let owner = scheduler.leader_slot(current);
    if let Some(space) = scheduler.tasks[owner].process_space.as_mut() {
        arch::paging::process_swap_in_all(space);
    }
    let parent_space = scheduler.tasks[owner].process_space?;
    let user_start = scheduler.tasks[current].user_start;
    let user_end = scheduler.tasks[current].user_end;
    let parent_pgid = scheduler.tasks[current].pgid;
    let parent_sid = scheduler.tasks[current].sid;
    let parent_nice = scheduler.tasks[current].nice;
    let parent_affinity = scheduler.tasks[current].affinity;
    let parent_exe = (
        scheduler.tasks[owner].exe,
        scheduler.tasks[owner].exe_length,
    );
    // The parent is still "current", so its live Linux-ABI process state
    // (fd table, cwd, signal handlers) lives in syscall.rs's shared statics
    // right now, not in `scheduler.tasks[current].process_state` (that copy
    // is only refreshed on a context switch) -- snapshot it fresh here so
    // the child inherits an accurate, independent copy.
    let parent_process_state = crate::syscall::save_process_state();
    let child_space = arch::paging::fork_process(&parent_space)?;
    if !child_space.verified {
        arch::paging::destroy_process(&child_space);
        return None;
    }
    let Some(id) = spawn(forked_task_trampoline) else {
        arch::paging::destroy_process(&child_space);
        return None;
    };
    let scheduler = table();
    let Some(slot) = scheduler.tasks.iter().position(|task| task.id == id) else {
        arch::paging::destroy_process(&child_space);
        return None;
    };
    scheduler.tasks[slot].cr3 = child_space.root_physical;
    scheduler.tasks[slot].process_space = Some(child_space);
    scheduler.tasks[slot].fork_snapshot = Some(*snapshot);
    scheduler.tasks[slot].user_start = user_start;
    scheduler.tasks[slot].user_end = user_end;
    scheduler.tasks[slot].parent_id = parent_task_id;
    scheduler.tasks[slot].pgid = parent_pgid;
    scheduler.tasks[slot].sid = parent_sid;
    scheduler.tasks[slot].nice = parent_nice;
    scheduler.tasks[slot].affinity = parent_affinity;
    scheduler.tasks[slot].exe = parent_exe.0;
    scheduler.tasks[slot].exe_length = parent_exe.1;
    scheduler.tasks[slot].fs_base = arch::user::read_fs_base();
    scheduler.tasks[slot].process_state = parent_process_state;
    crate::syscall::clear_pending_signals(&mut scheduler.tasks[slot].process_state);
    Some(id)
}

/// What `clone` asks of a new thread.
pub struct ThreadRequest {
    /// The thread's stack pointer when it starts (0 keeps the caller's).
    pub stack: u64,
    pub tls: Option<u64>,
    pub clear_child_tid: u64,
}

/// Starts a new task in the running process: same address space, descriptor
/// table, handlers and directory, its own stack, registers (from `snapshot`,
/// with the caller's return value replaced by 0 in the child), thread pointer,
/// signal mask and kernel stack. Returns its thread id.
pub fn clone_thread(snapshot: &arch::user::ForkSnapshot, request: &ThreadRequest) -> Option<u64> {
    reap_exited_threads();
    if !user_task_room() {
        return None;
    }
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let leader = scheduler.leader_slot(current);
    scheduler.tasks[leader].process_space?;
    let group = scheduler.group(current);
    let (user_start, user_end) = (
        scheduler.tasks[current].user_start,
        scheduler.tasks[current].user_end,
    );
    let (cr3, pgid, sid) = (
        scheduler.tasks[leader].cr3,
        scheduler.tasks[leader].pgid,
        scheduler.tasks[leader].sid,
    );
    let nice = scheduler.tasks[current].nice;
    let live = crate::syscall::save_process_state();
    let id = spawn(forked_task_trampoline)?;
    let scheduler = table();
    let slot = scheduler.tasks.iter().position(|task| task.id == id)?;
    let mut child = *snapshot;
    if request.stack != 0 {
        child.rsp = request.stack;
    }
    let task = &mut scheduler.tasks[slot];
    task.tgid = group;
    task.cr3 = cr3;
    task.process_space = None;
    task.fork_snapshot = Some(child);
    task.user_start = user_start;
    task.user_end = user_end;
    task.parent_id = 0;
    task.pgid = pgid;
    task.sid = sid;
    task.nice = nice;
    task.fs_base = request.tls.unwrap_or_else(arch::user::read_fs_base);
    task.clear_child_tid = request.clear_child_tid;
    task.process_state = crate::syscall::ProcessState::EMPTY;
    task.process_state.copy_thread_from(&live);
    crate::syscall::clear_pending_signals(&mut task.process_state);
    Some(id)
}

/// Like the scheduler's other accessors this leaves interrupts off: kernel
/// code that asks counts on not being switched away from mid-operation.
/// Not for the guest's cores, which run no scheduler tasks (`vfs` keeps
/// their state per core instead).
pub fn current_task_id() -> u64 {
    let _off = arch::InterruptsOff::new();
    // SAFETY: only this processor switches its own current task, and not
    // while interrupts are off.
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].id
}

/// Swaps the running task's `vfs` file scope for `scope`, returning the old one.
/// Only for processors that run scheduler tasks (not the guest's cores).
pub fn swap_file_scope(scope: u8) -> u8 {
    let _off = arch::InterruptsOff::new();
    // SAFETY: as in `current_task_id`.
    let scheduler = table();
    let current = scheduler.current;
    core::mem::replace(&mut scheduler.tasks[current].file_scope, scope)
}

pub fn file_scope() -> u8 {
    let _off = arch::InterruptsOff::new();
    // SAFETY: as in `current_task_id`.
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].file_scope
}

/// Copy-on-write fault for the task that is running right now.
pub fn handle_cow_fault_current(address: u64) -> bool {
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let Some(space) = scheduler.tasks[owner].process_space.as_mut() else {
        return false;
    };
    arch::paging::process_cow_fault(space, address)
}

/// Brings an evicted page of the running process back from swap.
pub fn handle_swap_fault_current(address: u64) -> bool {
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let Some(space) = scheduler.tasks[owner].process_space.as_mut() else {
        return false;
    };
    arch::paging::process_swap_in(space, address)
}

static SWAP_CURSOR: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Writes up to `count` pages of processes that are not running to swap.
/// Returns how many were written.
pub fn swap_out_pages(count: usize) -> usize {
    if !crate::swap::active() {
        return 0;
    }
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let running = scheduler.group(scheduler.current);
    let mut done = 0;
    for index in 0..MAX_TASKS {
        if done == count {
            break;
        }
        let task = &scheduler.tasks[index];
        if task.id == 0
            || task.state != TaskState::Ready
            || (task.tgid != 0 && task.tgid != task.id)
            || task.id == running
        {
            continue;
        }
        let Some(space) = scheduler.tasks[index].process_space.as_mut() else {
            continue;
        };
        while done < count {
            let start = SWAP_CURSOR.load(Ordering::Relaxed);
            match arch::paging::process_swap_out(space, start) {
                Some(next) => {
                    SWAP_CURSOR.store(next, Ordering::Relaxed);
                    done += 1;
                }
                None => break,
            }
        }
    }
    done
}

/// On-demand user stack growth for the task running right now.
pub fn handle_stack_growth_fault_current(address: u64) -> bool {
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let Some(space) = scheduler.tasks[owner].process_space.as_mut() else {
        return false;
    };
    arch::paging::process_stack_fault(space, address)
}

/// Sends `signal` to another live task's stored process state.
pub fn signal_other_task(id: u64, signal: u64) -> Option<crate::syscall::RemoteSignal> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    if id == 0 || !(1..=64).contains(&signal) {
        return None;
    }
    let mut slot = scheduler
        .tasks
        .iter()
        .position(|task| task.id == id && task.state != TaskState::Empty)?;
    if scheduler.tasks[slot].state == TaskState::Exited {
        let group = scheduler.group(slot);
        slot = scheduler.tasks.iter().position(|task| {
            task.state != TaskState::Empty
                && task.state != TaskState::Exited
                && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        })?;
    }
    if slot == scheduler.current {
        return None;
    }
    let traced = scheduler.tasks[slot].trace.tracer != 0;
    let target = scheduler.tasks[slot].id;
    if signal == 18 {
        continue_process(target);
    }
    let delivered = crate::syscall::signal_stored_state(
        &mut scheduler.tasks[slot].process_state,
        signal,
        traced,
    );
    if matches!(delivered, crate::syscall::RemoteSignal::Stopped) {
        stop_process(target, signal as u8);
    } else if scheduler.tasks[slot].state == TaskState::Running {
        kick_task(slot);
    }
    Some(delivered)
}

/// Stops every thread of process `id` (a stop signal's default action): none
/// of them is picked to run again until SIGCONT, wherever it was. Returns
/// whether it was running.
pub fn stop_process(id: u64, signal: u8) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let Some(slot) = scheduler.tasks.iter().position(|task| {
        task.id == id && !matches!(task.state, TaskState::Empty | TaskState::Exited)
    }) else {
        return false;
    };
    let group = scheduler.group(slot);
    let current = scheduler.current;
    let mut stopped = false;
    for index in 0..MAX_TASKS {
        let task = &mut scheduler.tasks[index];
        if matches!(task.state, TaskState::Empty | TaskState::Exited)
            || (if task.tgid == 0 { task.id } else { task.tgid }) != group
            || task.job_stopped
        {
            continue;
        }
        task.job_stopped = true;
        stopped = true;
        if task.state == TaskState::Running && index != current {
            kick_task(index);
        }
    }
    if stopped && let Some(leader) = scheduler.tasks.iter_mut().find(|task| task.id == group) {
        leader.stop_report = signal;
        leader.continue_report = false;
    }
    stopped
}

/// SIGCONT for process `id`: its stopped threads run again. Returns whether
/// it was stopped.
pub fn continue_process(id: u64) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let Some(slot) = scheduler.tasks.iter().position(|task| {
        task.id == id && !matches!(task.state, TaskState::Empty | TaskState::Exited)
    }) else {
        return false;
    };
    let group = scheduler.group(slot);
    let mut resumed = false;
    for task in scheduler.tasks.iter_mut() {
        if task.job_stopped && (if task.tgid == 0 { task.id } else { task.tgid }) == group {
            task.job_stopped = false;
            resumed = true;
        }
    }
    if resumed && let Some(leader) = scheduler.tasks.iter_mut().find(|task| task.id == group) {
        leader.stop_report = 0;
        leader.continue_report = true;
    }
    if resumed {
        wake_idle_processors();
    }
    resumed
}

/// Whether process `id` is stopped.
pub fn process_stopped(id: u64) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler
        .tasks
        .iter()
        .any(|task| task.id == id && task.job_stopped && task.state != TaskState::Exited)
}

/// A stop (`untraced`, `WUNTRACED`) or continue (`continued`, `WCONTINUED`)
/// of the running process's child `child` not reported yet, as a `wait4`
/// status; taking it clears it.
pub fn take_job_report(child: u64, untraced: bool, continued: bool) -> Option<u32> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let parent = scheduler.group(scheduler.current);
    let task = scheduler.tasks.iter_mut().find(|task| {
        task.id == child
            && task.parent_id == parent
            && !matches!(task.state, TaskState::Empty | TaskState::Exited)
    })?;
    if untraced && task.stop_report != 0 {
        let signal = core::mem::take(&mut task.stop_report);
        return Some(u32::from(signal) << 8 | 0x7f);
    }
    if continued && core::mem::take(&mut task.continue_report) {
        return Some(0xffff);
    }
    None
}

/// True once the process `id` has ended (or was never there): it is gone
/// or exited and waiting to be reaped.
pub fn task_ended(id: u64) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    !scheduler.tasks.iter().any(|task| {
        task.id == id && task.state != TaskState::Empty && task.state != TaskState::Exited
    })
}

pub fn task_exists(id: u64) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    id != 0
        && scheduler
            .tasks
            .iter()
            .any(|task| task.id == id && task.state != TaskState::Empty)
}

/// Ids of the processes `parent` started (up to `out.len()`).
pub fn child_ids(parent: u64, out: &mut [u64]) -> usize {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let mut count = 0;
    for task in scheduler.tasks.iter() {
        let leader = task.tgid == 0 || task.tgid == task.id;
        if task.state != TaskState::Empty
            && leader
            && task.parent_id == parent
            && task.id != parent
            && count < out.len()
        {
            out[count] = task.id;
            count += 1;
        }
    }
    count
}

/// The process that started the process of task `id`.
pub fn parent_of(id: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let slot = scheduler
        .tasks
        .iter()
        .position(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)?;
    Some(scheduler.tasks[scheduler.leader_slot(slot)].parent_id)
}

/// Whether the running task may send a signal to task `id`. A kernel task
/// (the desktop, a driver) never takes one; with `any_process` (`CAP_KILL`)
/// every process may be signalled, otherwise only the caller's own process
/// and the processes it started, directly or not. An id that is no task is
/// let through (for the caller to report) only with `any_process`.
pub fn may_signal(id: u64, any_process: bool) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let Some(slot) = scheduler
        .tasks
        .iter()
        .position(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)
    else {
        return any_process;
    };
    let leader = scheduler.leader_slot(slot);
    let target = &scheduler.tasks[leader];
    if target.state == TaskState::Exited {
        return true;
    }
    if target.user_entry == 0 && target.process_space.is_none() {
        return false;
    }
    if any_process {
        return true;
    }
    let me = scheduler.group(scheduler.current);
    let mut cursor = leader;
    for _ in 0..MAX_TASKS {
        if scheduler.group(cursor) == me {
            return true;
        }
        let parent = scheduler.tasks[cursor].parent_id;
        let Some(next) = scheduler
            .tasks
            .iter()
            .position(|task| parent != 0 && task.id == parent && task.state != TaskState::Empty)
        else {
            return false;
        };
        cursor = scheduler.leader_slot(next);
    }
    false
}

/// A copy of the running task's address-space bookkeeping, `None` for a task
/// without one (the kernel context).
pub fn current_process_space() -> Option<arch::paging::ProcessAddressSpace> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.leader_slot(scheduler.current)].process_space
}

pub fn current_parent_id() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.leader_slot(scheduler.current)].parent_id
}

/// Real Linux-ABI `getpid()`/`getppid()` for the current task, mirroring
/// `linux_brk_for_current_task`'s fallback contract: `None` means "we are
/// not actually executing as a scheduler-managed `process_space` task
/// right now" (e.g. the boot-time single-shot `run()`/`run_image()` path,
/// which never calls `scheduler::initialize()` at all), so the caller
/// should fall back to the legacy `process::current_pid()` singleton those
/// callers already rely on instead. Gated on `process_space.is_some()`,
/// not just `scheduler.initialized`, because the bootstrap-ABI-only
/// concurrent-scheduling self-tests (`spawn_user`, no `process_space`)
/// have no Linux-ABI identity to report either.
pub fn current_task_pid_for_linux() -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    if !scheduler.initialized {
        return None;
    }
    let owner = &scheduler.tasks[scheduler.leader_slot(scheduler.current)];
    owner.process_space.is_some().then_some(owner.id)
}

/// The id of the running task itself (`gettid`): the process id for a task
/// that is not a thread.
pub fn current_tid() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].id
}

/// The real Linux-ABI `getppid()` counterpart to
/// `current_task_pid_for_linux` - same fallback contract.
pub fn current_parent_pid_for_linux() -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    if !scheduler.initialized {
        return None;
    }
    let owner = &scheduler.tasks[scheduler.leader_slot(scheduler.current)];
    owner.process_space.is_some().then_some(owner.parent_id)
}

pub fn pgid_of(pid: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler
        .tasks
        .iter()
        .find(|task| task.id == pid && task.state != TaskState::Empty)
        .map(|task| task.pgid)
}

/// Ids of the live processes in process group `pgid`, or of every live
/// process for `None` (up to `out.len()`).
pub fn group_members(pgid: Option<u64>, out: &mut [u64]) -> usize {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let mut count = 0;
    for task in &scheduler.tasks {
        if count < out.len()
            && pgid.is_none_or(|pgid| pgid != 0 && task.pgid == pgid)
            && task.tgid == 0
            && task.process_space.is_some()
            && !matches!(task.state, TaskState::Empty | TaskState::Exited)
        {
            out[count] = task.id;
            count += 1;
        }
    }
    count
}
pub fn sid_of(pid: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler
        .tasks
        .iter()
        .find(|task| task.id == pid && task.state != TaskState::Empty)
        .map(|task| task.sid)
}

#[derive(Clone, Copy)]
pub struct TaskSummary {
    pub id: u64,
    pub parent_id: u64,
    pub pgid: u64,
    pub sid: u64,
    pub running: bool,
    pub resident_pages: u64,
    /// User plus kernel CPU time, in milliseconds.
    pub cpu_ms: u64,
    pub nice: i8,
}

/// Every currently-live task (excluding the caller's own "self" kernel
/// context, id 0, which callers already show separately) for `ps`/`jobs`
/// - not just the aggregate counts `scheduler::stats()` reports.
pub fn list_tasks(mut visit: impl FnMut(TaskSummary)) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    for (index, task) in scheduler.tasks.iter().enumerate() {
        if task.id != 0
            && task.state != TaskState::Empty
            && task.state != TaskState::Exited
            && (task.tgid == 0 || task.tgid == task.id)
        {
            visit(TaskSummary {
                id: task.id,
                parent_id: task.parent_id,
                pgid: task.pgid,
                sid: task.sid,
                running: index == scheduler.current,
                resident_pages: task
                    .process_space
                    .as_ref()
                    .map_or(0, |space| space.resident_pages()),
                nice: task.nice,
                cpu_ms: (task.cpu_user_ns + task.cpu_system_ns) / 1_000_000,
            });
        }
    }
}

/// `setpgid(pid, pgid)` core (`pid == 0` already resolved to the caller by
/// the syscall wrapper): `pid` must be the caller itself or one of the
/// caller's direct children (real Linux allows both), and unless `pgid == 0`
/// (become a new group leader) the target group must already exist within
/// `pid`'s own session - a process can't be moved into a group that belongs
/// to a different session. Returns the errno to report on failure.
pub fn set_pgid_for(pid: u64, pgid: u64) -> Result<(), u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let caller_id = scheduler.tasks[scheduler.current].id;
    let Some(target_index) = scheduler
        .tasks
        .iter()
        .position(|task| task.id == pid && task.state != TaskState::Empty)
    else {
        return Err(3);
    };
    if pid != caller_id && scheduler.tasks[target_index].parent_id != caller_id {
        return Err(3);
    }
    let new_pgid = if pgid == 0 { pid } else { pgid };
    if new_pgid != pid {
        let session = scheduler.tasks[target_index].sid;
        let group_exists_in_session = scheduler.tasks.iter().any(|task| {
            task.state != TaskState::Empty && task.pgid == new_pgid && task.sid == session
        });
        if !group_exists_in_session {
            return Err(1);
        }
    }
    scheduler.tasks[target_index].pgid = new_pgid;
    Ok(())
}

/// `setsid()` core: fails (EPERM) if the caller is already a process group
/// leader (`pgid == id`) - real POSIX requires starting a genuinely new
/// process to begin a session, so an existing leader can never call this
/// successfully on itself.
pub fn set_new_session() -> Result<u64, u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let id = scheduler.tasks[current].id;
    if scheduler.tasks[current].pgid == id {
        return Err(1);
    }
    scheduler.tasks[current].pgid = id;
    scheduler.tasks[current].sid = id;
    Ok(id)
}

pub fn kill_task(target_id: u64) -> Result<(), ()> {
    kill_task_with(target_id, 9)
}

/// Ends process `target_id` as `signal` does by default: its wait status
/// says so (128 + `signal` as the task's exit code).
pub fn kill_task_with(target_id: u64, signal: u8) -> Result<(), ()> {
    if target_id == 0 {
        return Err(());
    }
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let Some(slot) = scheduler.tasks.iter().position(|task| task.id == target_id) else {
        return Err(());
    };
    let group = scheduler.group(slot);
    // With user tasks on several processors the target may be running right now
    // on another one; it then ends itself at its next entry into the kernel.
    let running_elsewhere =
        crate::kernel_lock::active() && scheduler.tasks[slot].state == TaskState::Running;
    let alive = scheduler.tasks[slot].state == TaskState::Ready
        || running_elsewhere
        || (scheduler.tasks[slot].state == TaskState::Exited && scheduler.group_live(group));
    if slot == scheduler.current || !alive || group != target_id {
        return Err(());
    }
    let current = scheduler.current;
    let mut pending = false;
    for index in 0..MAX_TASKS {
        let member = &mut scheduler.tasks[index];
        if index == current
            || (if member.tgid == 0 {
                member.id
            } else {
                member.tgid
            }) != group
        {
            continue;
        }
        match member.state {
            TaskState::Ready => member.state = TaskState::Exited,
            TaskState::Running if crate::kernel_lock::active() => {
                member.kill_pending = signal;
                pending = true;
                kick_task(index);
            }
            _ => {}
        }
    }
    if !pending {
        USER_TASK_EXIT[slot].store(128 + u64::from(signal), Ordering::Release);
    }
    Ok(())
}

/// The debugger state of the running task.
pub fn trace_current<R>(visit: impl FnOnce(&mut Trace) -> R) -> R {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    visit(&mut scheduler.tasks[current].trace)
}

/// The debugger state of task `id`.
pub fn trace_of<R>(id: u64, visit: impl FnOnce(&mut Trace) -> R) -> Option<R> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let task = scheduler
        .tasks
        .iter_mut()
        .find(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)?;
    Some(visit(&mut task.trace))
}

/// Calls `visit(id, trace, parent)` for every live task watched by process `tracer`.
pub fn for_each_tracee(tracer: u64, mut visit: impl FnMut(u64, &mut Trace, u64)) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    for index in 0..MAX_TASKS {
        let leader = scheduler.leader_slot(index);
        let parent = scheduler.tasks[leader].parent_id;
        let task = &mut scheduler.tasks[index];
        if task.state != TaskState::Empty && task.id != 0 && task.trace.tracer == tracer {
            visit(task.id, &mut task.trace, parent);
        }
    }
}

/// Whether the running task is being traced.
pub fn is_traced() -> bool {
    trace_current(|trace| trace.tracer != 0)
}

/// Releases everything the process `group` was tracing (it is going away).
pub fn detach_tracees(group: u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    for task in scheduler.tasks.iter_mut() {
        if task.state != TaskState::Empty && task.trace.tracer == group {
            let kill = task.trace.options & 0x10_0000 != 0;
            task.trace.tracer = 0;
            task.trace.syscall_stops = false;
            task.trace.resume = if kill { Resume::Kill } else { Resume::Continue };
            task.trace.stopped = false;
        }
    }
}

/// The parent process of the running process (for `PTRACE_TRACEME`).
pub fn parent_group() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.leader_slot(scheduler.current)].parent_id
}

/// Runs `visit` on the address space of the process task `id` belongs to.
pub fn with_task_space<R>(
    id: u64,
    visit: impl FnOnce(&mut arch::paging::ProcessAddressSpace) -> R,
) -> Option<R> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let slot = scheduler
        .tasks
        .iter()
        .position(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)?;
    let owner = scheduler.leader_slot(slot);
    scheduler.tasks[owner].process_space.as_mut().map(visit)
}

/// The saved floating-point state of a switched-out task (its first 512
/// bytes are an FXSAVE image) and its size.
pub fn fpu_area_of(id: u64) -> Option<(usize, usize)> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler
        .tasks
        .iter()
        .find(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)
        .map(|task| (task.fpu_base, task.fpu_size))
}

/// The status of an exited task, or `None` while it lives.
pub fn exit_status_of(id: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let slot = scheduler
        .tasks
        .iter()
        .position(|task| task.id == id && task.id != 0 && task.state != TaskState::Empty)?;
    let leader = scheduler.leader_slot(slot);
    if scheduler.tasks[slot].state != TaskState::Exited
        || scheduler.group_live(scheduler.group(slot))
    {
        return None;
    }
    let code = USER_TASK_EXIT[leader].load(Ordering::Acquire);
    (code != u64::MAX).then_some(code)
}

/// Whether `id` names a task that can still run.
pub fn task_is_live(id: u64) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    id != 0
        && scheduler.tasks.iter().any(|task| {
            task.id == id && matches!(task.state, TaskState::Ready | TaskState::Running)
        })
}

/// The process (thread group) task `tid` belongs to.
pub fn group_of_tid(tid: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let slot = scheduler
        .tasks
        .iter()
        .position(|task| task.id == tid && task.state != TaskState::Empty && task.id != 0)?;
    Some(scheduler.group(slot))
}

/// Ends every task of the running process except the caller (an `execve`
/// from a multithreaded process).
pub fn kill_other_threads() {
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let group = scheduler.group(current);
    if !scheduler.end_siblings(current, group) {
        return;
    }
    // Threads on other processors end when they next enter the kernel; the
    // new program must not start until they have.
    let start = crate::time::monotonic_nanoseconds();
    loop {
        relax_kernel();
        arch::disable_interrupts();
        let scheduler = table_ref();
        let running = scheduler.tasks.iter().enumerate().any(|(index, member)| {
            index != scheduler.current
                && member.state == TaskState::Running
                && (if member.tgid == 0 {
                    member.id
                } else {
                    member.tgid
                }) == group
        });
        if !running || crate::time::monotonic_nanoseconds().wrapping_sub(start) > 2_000_000_000 {
            return;
        }
    }
}

/// `exit_group`: ends every other task of the running process and records
/// the status the whole process will report.
pub fn exit_group(code: u64) {
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let leader = scheduler.leader_slot(current);
    let group = scheduler.group(current);
    scheduler.tasks[leader].group_code = code;
    scheduler.end_siblings(current, group);
}

/// Called when a task's program is over (before it leaves the scheduler).
/// The status of a process is reported when its last task is done; a task
/// killed by a fatal signal takes the rest of its process with it. Returns
/// whether this was the last task of the process.
pub fn task_finished(code: u64) -> bool {
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    if !scheduler.group_has_others(current) {
        let group = scheduler.group(current);
        detach_tracees(group);
    }
    let leader = scheduler.leader_slot(current);
    let group = scheduler.group(current);
    if scheduler.group_has_others(current) {
        // A thread ended because `exit_group` asked it to must not replace the
        // status that call recorded.
        if scheduler.tasks[leader].group_code != u64::MAX
            || !matches!(code, 132 | 134 | 135 | 136 | 137 | 139)
        {
            return false;
        }
        scheduler.tasks[leader].group_code = code;
        scheduler.end_siblings(current, group);
    }
    let status = match scheduler.tasks[leader].group_code {
        u64::MAX => code,
        recorded => recorded,
    };
    USER_TASK_EXIT[leader].store(status, Ordering::Release);
    let (child, parent) = (
        scheduler.tasks[leader].id,
        scheduler.tasks[leader].parent_id,
    );
    if parent != 0
        && let Some(slot) = scheduler
            .tasks
            .iter()
            .enumerate()
            .position(|(index, task)| {
                task.id == parent
                    && task.state != TaskState::Empty
                    && task.state != TaskState::Exited
                    && index != scheduler.current
            })
    {
        crate::syscall::notify_parent_of_exit(
            &mut scheduler.tasks[slot].process_state,
            child,
            status,
        );
        if scheduler.tasks[slot].state == TaskState::Running {
            kick_task(slot);
        }
    }
    // Children that asked for a signal when their parent goes (PDEATHSIG).
    let mut orphans = [(0u64, 0u8); 16];
    let mut count = 0;
    for task in &scheduler.tasks {
        if count < orphans.len()
            && task.parent_id == child
            && task.death_signal != 0
            && !matches!(task.state, TaskState::Empty | TaskState::Exited)
        {
            orphans[count] = (task.id, task.death_signal);
            count += 1;
        }
    }
    for &(orphan, signal) in &orphans[..count] {
        if matches!(
            signal_other_task(orphan, u64::from(signal)),
            Some(crate::syscall::RemoteSignal::Fatal)
        ) {
            let _ = kill_task_with(orphan, signal);
        }
    }
    true
}

/// `prctl(PR_SET_PDEATHSIG)` / `PR_GET_PDEATHSIG` for the running task.
pub fn set_death_signal(signal: u8) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].death_signal = signal;
}

pub fn death_signal() -> u8 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].death_signal
}

/// What a task has to undo before it goes: the word `CLONE_CHILD_CLEARTID`
/// asked to clear, the robust futex list, and the range of its program.
pub struct ExitHooks {
    pub tid: u64,
    pub clear_child_tid: u64,
    pub robust_list: u64,
    pub user_start: u64,
    pub user_end: u64,
}

pub fn exit_hooks() -> ExitHooks {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let task = &scheduler.tasks[scheduler.current];
    ExitHooks {
        tid: task.id,
        clear_child_tid: task.clear_child_tid,
        robust_list: task.robust_list,
        user_start: task.user_start,
        user_end: task.user_end,
    }
}

pub fn set_clear_child_tid(address: u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].clear_child_tid = address;
}

pub fn set_robust_list(address: u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].robust_list = address;
}

pub fn robust_list() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].robust_list
}

/// The process of the running task if it is a user program.
pub fn current_user_group() -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    // SAFETY: interrupts are off; only this processor switches its task.
    let scheduler = table_ref();
    (scheduler.tasks[scheduler.current].cr3 != 0).then(|| scheduler.group(scheduler.current))
}

/// The process (thread group) of the running task.
pub fn current_group() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.group(scheduler.current)
}

/// The nice value of a task, and a way to raise its priority for as long as
/// a higher-priority task waits on a lock it holds.
pub fn boost_nice(id: u64, nice: i8) -> Option<i8> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let task = scheduler
        .tasks
        .iter_mut()
        .find(|task| task.id == id && task.state != TaskState::Empty && task.id != 0)?;
    let previous = task.nice;
    if nice < task.nice {
        task.nice = nice;
    }
    Some(previous)
}

pub fn restore_nice(id: u64, nice: i8) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    if let Some(task) = scheduler
        .tasks
        .iter_mut()
        .find(|task| task.id == id && task.state != TaskState::Empty && task.id != 0)
    {
        task.nice = nice;
    }
}

/// `poll_child` without reaping (`waitid` with `WNOWAIT`): the child stays
/// waitable.
pub fn peek_child(child_id: u64) -> Option<Option<u64>> {
    let slot = slot_for_id(child_id)?;
    let exit_code = USER_TASK_EXIT[slot].load(Ordering::Acquire);
    Some((exit_code != u64::MAX).then_some(exit_code))
}
/// Non-blocking `wait_for_child`: `None` = no such task, `Some(None)` = still
/// running, `Some(Some(code))` = it had exited and has now been reaped.
pub fn poll_child(child_id: u64) -> Option<Option<u64>> {
    let slot = slot_for_id(child_id)?;
    let exit_code = USER_TASK_EXIT[slot].load(Ordering::Acquire);
    if exit_code == u64::MAX {
        return Some(None);
    }
    add_child_cpu_time(slot);
    mark_waited(slot);
    reap();
    Some(Some(exit_code))
}

fn mark_waited(slot: usize) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    scheduler.tasks[slot].waited = true;
}

/// Folds an exited child's CPU time (and its own waited-for children's) into
/// the caller's children totals, the way `wait4` reports it.
fn add_child_cpu_time(child_slot: usize) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let (user, system) = {
        let child = &scheduler.tasks[child_slot];
        (
            child.cpu_user_ns + child.children_user_ns,
            child.cpu_system_ns + child.children_system_ns,
        )
    };
    let leader = scheduler.leader_slot(scheduler.current);
    let parent = &mut scheduler.tasks[leader];
    parent.children_user_ns += user;
    parent.children_system_ns += system;
}

/// User and kernel CPU time of the children the running process has waited
/// for, in nanoseconds.
pub fn current_children_cpu_time() -> (u64, u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let leader = scheduler.leader_slot(scheduler.current);
    let task = &scheduler.tasks[leader];
    (task.children_user_ns, task.children_system_ns)
}

/// The exit status of a child that has ended (and is then reaped), without
/// waiting for it.
pub fn finished_child(child_id: u64) -> Option<u64> {
    let slot = slot_for_id(child_id)?;
    let exit_code = USER_TASK_EXIT[slot].load(Ordering::Acquire);
    if exit_code == u64::MAX {
        return None;
    }
    mark_waited(slot);
    reap();
    Some(exit_code)
}

pub fn wait_for_child(child_id: u64) -> Option<u64> {
    let slot = slot_for_id(child_id)?;
    loop {
        let exit_code = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if exit_code != u64::MAX {
            mark_waited(slot);
            reap();
            return Some(exit_code);
        }
        if !yield_now() {
            return None;
        }
    }
}

/// Real Linux-ABI brk(): `request` is an ABSOLUTE target address (0 = just
/// query the current brk), unlike `grow_current_heap`'s page-count delta.
/// Returns None when the current task has no `process_space` at all (the
/// bootstrap-ABI-only tasks from the concurrent-scheduling milestone, or
/// kernel-only tasks), signalling the caller to fall back to the original
/// singleton `arch::paging::user_brk` path used by the single-shot ELF
/// loader. Shrinking isn't supported (`process_brk` only ever grows) --
/// a request below the current brk just reports the current brk unchanged,
/// the same conservative scoping already used for close-on-exec handles.
pub fn linux_brk_for_current_task(request: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    let current_brk = arch::paging::process_brk(space, 0)?;
    if request == 0 || request <= current_brk {
        return Some(current_brk);
    }
    let additional_pages = (request - current_brk).div_ceil(4096) as usize;
    arch::paging::process_brk(space, additional_pages).or(Some(current_brk))
}

/// True if some OTHER live task (not the caller) has an fd table entry
/// `matches` accepts. This is what makes closing a real vfs handle safe
/// across `fork()`: within one process, `same_open_description` already
/// scans that process's own live fd table before actually releasing a
/// handle (a `dup()`'d fd doesn't invalidate its sibling); this extends the
/// exact same idea across processes, since a forked child's fd table
/// entries carry the SAME underlying vfs handle numbers as its parent's,
/// but each process's table only exists in `syscall.rs`'s shared statics
/// while that process is the one actually running - every other task's
/// copy sits in its own `Task::process_state`, snapshotted at the last
/// context switch away from it. `Exited` tasks are skipped: they no
/// longer meaningfully "hold" anything, matching `reap()` resetting them
/// to `Task::EMPTY` (whose fd table has no real vfs handles) anyway.
pub fn any_other_task_shares_fd(matches: impl Fn(&crate::syscall::ProcessFd) -> bool) -> bool {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let current_group = scheduler.group(scheduler.current);
    scheduler.tasks.iter().enumerate().any(|(index, task)| {
        let leader = task.tgid == 0 || task.tgid == task.id;
        leader
            && task.state != TaskState::Empty
            && scheduler.group(index) != current_group
            && (task.state != TaskState::Exited || scheduler.group_live(task.id))
            && {
                let fds = crate::syscall::process_state_fds(&task.process_state);
                fds.iter().any(&matches)
            }
    })
}

/// Real Linux-ABI anonymous mmap() for the current task, mirroring
/// `linux_brk_for_current_task`'s fallback contract: `None` means "this task
/// has no `process_space`, use the original singleton path instead."
pub fn linux_mmap_for_current_task(pages: usize, protection: u8) -> Option<Option<u64>> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_mmap(space, pages, protection))
}

/// `MAP_FIXED`: the mapping goes at `address` (replacing what is there when
/// `replace` is set).
pub fn linux_mmap_fixed_for_current_task(
    address: u64,
    pages: usize,
    protection: u8,
    replace: bool,
) -> Option<Option<u64>> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_mmap_fixed(
        space, address, pages, protection, replace,
    ))
}

/// A shared mapping (`MAP_SHARED`, System V `shmat`): `frames` are the
/// pages to map, or fresh zeroed ones when `None`.
pub fn linux_mmap_shared_for_current_task(
    pages: usize,
    protection: u8,
    frames: Option<&[u64]>,
    may_write: bool,
) -> Option<Option<u64>> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_mmap_shared(
        space, pages, protection, frames, may_write,
    ))
}

/// The physical address of `address` in the running process, when it lies
/// in a shared mapping.
pub fn shared_physical_current(address: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    if !scheduler.initialized {
        return None;
    }
    let owner = scheduler.leader_slot(scheduler.current);
    let space = scheduler.tasks[owner].process_space.as_ref()?;
    arch::paging::process_shared_physical(space, address)
}

/// The frame of the first page of the mapping at `address`.
pub fn linux_mmap_frame_for_current_task(address: u64) -> Option<Option<u64>> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_ref()?;
    Some(arch::paging::process_mmap_frame(space, address))
}

/// The file-backed half of the same contract: writes into an mmap region
/// this task already has mapped via `linux_mmap_for_current_task`.
pub fn linux_mmap_write_for_current_task(
    address: u64,
    offset: usize,
    source: &[u8],
) -> Option<bool> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_mmap_write(
        space, address, offset, source,
    ))
}

pub fn linux_mprotect_for_current_task(address: u64, pages: usize, protection: u8) -> Option<bool> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_mprotect(
        space, address, pages, protection,
    ))
}

pub fn linux_munmap_for_current_task(address: u64, pages: usize) -> Option<bool> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_munmap(space, address, pages))
}

pub fn linux_discard_for_current_task(address: u64, pages: usize) -> Option<bool> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    Some(arch::paging::process_discard(space, address, pages))
}
pub fn grow_current_heap(additional_pages: u64) -> Option<u64> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    arch::paging::process_brk(space, additional_pages as usize)
}

pub fn exec_current_user_task(program: &[u8]) -> Option<(u64, u64)> {
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let owner = scheduler.leader_slot(current);
    let space = scheduler.tasks[owner].process_space.as_mut()?;
    if !arch::paging::exec_process(space, program) {
        return None;
    }
    let (entry, stack_top, user_slot) = (space.entry, space.stack_top, space.user_slot);
    let user_start = arch::paging::process_virtual_base(user_slot);
    let user_end = arch::paging::process_reserved_end(user_start);
    scheduler.tasks[current].user_start = user_start;
    scheduler.tasks[current].user_end = user_end;
    arch::user::set_active_range(user_start, user_end);
    kill_other_threads();
    crate::syscall::exec_reset_process_state();
    Some((entry, stack_top))
}

/// Raw probe: Linux mmap of 100 pages (past the old 32-page limit), touches
/// the last page, exits 55 on success / 99 on failure.
pub const BIG_MMAP_PROBE: [u8; 69] = [
    0xb8, 0x09, 0x00, 0x00, 0x00, 0x31, 0xff, 0xbe, 0x00, 0x40, 0x06, 0x00, 0xba, 0x03, 0x00, 0x00,
    0x00, 0x41, 0xba, 0x22, 0x00, 0x00, 0x00, 0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, 0x45, 0x31,
    0xc9, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0xf0, 0xff, 0xff, 0x73, 0x11, 0xc7, 0x80, 0x00, 0x30, 0x06,
    0x00, 0x01, 0x00, 0x00, 0x00, 0xbf, 0x37, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x63, 0x00, 0x00,
    0x00, 0x31, 0xc0, 0xcd, 0x80,
];

/// Linux-ABI probe: fills its window with a `PROT_NONE` mapping, then asks for
/// 36 MiB, which has to come from the big area. Touches it, lets the kernel
/// write into it (`uname`) and past it (EFAULT), clears, protects and unmaps
/// parts, checks fork is refused and leaves 8 MiB for exit to clean up.
/// Exits 55, or the number of the step that failed.
#[cfg(feature = "boot-test")]
pub const BIG_AREA_PROBE: [u8; 583] = [
    0x41, 0xbd, 0x01, 0x00, 0x00, 0x00, 0x31, 0xff, 0xbe, 0x00, 0x00, 0x60, 0x0c, 0x31, 0xd2, 0x41,
    0xba, 0x22, 0x00, 0x00, 0x00, 0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, 0x45, 0x31, 0xc9, 0xb8,
    0x09, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0xf0, 0xff, 0xff, 0x0f, 0x87, 0x0b, 0x02,
    0x00, 0x00, 0x41, 0xff, 0xc5, 0x31, 0xff, 0xbe, 0x00, 0x10, 0x40, 0x02, 0xba, 0x03, 0x00, 0x00,
    0x00, 0x41, 0xba, 0x22, 0x00, 0x00, 0x00, 0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, 0x45, 0x31,
    0xc9, 0xb8, 0x09, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x3d, 0x00, 0xf0, 0xff, 0xff, 0x0f, 0x87,
    0xd9, 0x01, 0x00, 0x00, 0x48, 0x89, 0xc3, 0xf7, 0xc3, 0xff, 0xff, 0x1f, 0x00, 0x0f, 0x85, 0xca,
    0x01, 0x00, 0x00, 0x41, 0xff, 0xc5, 0x31, 0xc9, 0x48, 0x83, 0x3c, 0x0b, 0x00, 0x0f, 0x85, 0xba,
    0x01, 0x00, 0x00, 0x48, 0x8d, 0x14, 0x0b, 0x48, 0x89, 0x14, 0x0b, 0x48, 0x89, 0x94, 0x0b, 0xf8,
    0xff, 0x1f, 0x00, 0x48, 0x81, 0xc1, 0x00, 0x00, 0x20, 0x00, 0x48, 0x81, 0xf9, 0x00, 0x00, 0x00,
    0x02, 0x72, 0xd5, 0x31, 0xc9, 0x48, 0x8d, 0x14, 0x0b, 0x48, 0x39, 0x14, 0x0b, 0x0f, 0x85, 0x8a,
    0x01, 0x00, 0x00, 0x48, 0x39, 0x94, 0x0b, 0xf8, 0xff, 0x1f, 0x00, 0x0f, 0x85, 0x7c, 0x01, 0x00,
    0x00, 0x48, 0x81, 0xc1, 0x00, 0x00, 0x20, 0x00, 0x48, 0x81, 0xf9, 0x00, 0x00, 0x00, 0x02, 0x72,
    0xd4, 0x41, 0xff, 0xc5, 0x48, 0x8d, 0xbb, 0x00, 0x10, 0x20, 0x02, 0xb8, 0x3f, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x85, 0xc0, 0x0f, 0x85, 0x53, 0x01, 0x00, 0x00, 0x80, 0xbb, 0x00, 0x10, 0x20, 0x02,
    0x00, 0x0f, 0x84, 0x46, 0x01, 0x00, 0x00, 0x41, 0xff, 0xc5, 0x48, 0x8d, 0xbb, 0x00, 0x00, 0x80,
    0x02, 0xb8, 0x3f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x83, 0xf8, 0xf2, 0x0f, 0x85, 0x2c, 0x01, 0x00,
    0x00, 0x41, 0xff, 0xc5, 0xc7, 0x83, 0xfc, 0x0f, 0x40, 0x02, 0x07, 0x00, 0x00, 0x00, 0x41, 0xff,
    0xc5, 0x48, 0x89, 0xdf, 0xbe, 0x00, 0x10, 0x00, 0x00, 0xba, 0x04, 0x00, 0x00, 0x00, 0xb8, 0x1c,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x0f, 0x85, 0x00, 0x01, 0x00, 0x00, 0x48, 0x83, 0x3b,
    0x00, 0x0f, 0x85, 0xf6, 0x00, 0x00, 0x00, 0x48, 0x39, 0x9b, 0xf8, 0xff, 0x1f, 0x00, 0x0f, 0x85,
    0xe9, 0x00, 0x00, 0x00, 0x41, 0xff, 0xc5, 0x48, 0x89, 0xdf, 0xbe, 0x00, 0x00, 0x20, 0x00, 0xba,
    0x01, 0x00, 0x00, 0x00, 0xb8, 0x0a, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x0f, 0x85, 0xca,
    0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xb8, 0x3f, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x83, 0xf8, 0xf2,
    0x0f, 0x85, 0xb7, 0x00, 0x00, 0x00, 0x48, 0x89, 0xdf, 0xbe, 0x00, 0x00, 0x20, 0x00, 0xba, 0x03,
    0x00, 0x00, 0x00, 0xb8, 0x0a, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x0f, 0x85, 0x9b, 0x00,
    0x00, 0x00, 0xc7, 0x03, 0x05, 0x00, 0x00, 0x00, 0x41, 0xff, 0xc5, 0xb8, 0x39, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x85, 0xc0, 0x78, 0x05, 0xe9, 0x81, 0x00, 0x00, 0x00, 0x41, 0xff, 0xc5, 0x48,
    0x8d, 0xbb, 0x00, 0x00, 0x20, 0x00, 0xbe, 0x00, 0x00, 0x40, 0x00, 0xb8, 0x0b, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x85, 0xc0, 0x75, 0x67, 0x48, 0x8d, 0xbb, 0x00, 0x00, 0x20, 0x00, 0xb8, 0x3f, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x83, 0xf8, 0xf2, 0x75, 0x54, 0x48, 0x89, 0xdf, 0xbe, 0x00, 0x10, 0x40,
    0x02, 0xb8, 0x0b, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x41, 0x41, 0xff, 0xc5, 0x31,
    0xff, 0xbe, 0x00, 0x00, 0x80, 0x00, 0xba, 0x03, 0x00, 0x00, 0x00, 0x41, 0xba, 0x22, 0x00, 0x00,
    0x00, 0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, 0x45, 0x31, 0xc9, 0xb8, 0x09, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x48, 0x39, 0xd8, 0x75, 0x16, 0x48, 0x83, 0xb8, 0x00, 0x00, 0x40, 0x00, 0x00, 0x75,
    0x0c, 0xc7, 0x00, 0x01, 0x00, 0x00, 0x00, 0x41, 0xbd, 0x37, 0x00, 0x00, 0x00, 0x44, 0x89, 0xef,
    0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: fork(); child exit(22); parent wait4()s and exits 11
/// only if the status word is 22<<8.
pub const LINUX_FORK_WAIT_PROBE: [u8; 72] = [
    0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x0c, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0xbf, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x89, 0xc7, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2,
    0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x8b, 0x44, 0x24, 0xf0, 0x3d, 0x00,
    0x16, 0x00, 0x00, 0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00,
    0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: fork(); child spins; parent kill(child, SIGKILL) then
/// wait4()s and exits 11 only if kill returned 0 and the status is 9 (killed by SIGKILL).
pub const LINUX_KILL_PROBE: [u8; 82] = [
    0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x02, 0xeb, 0xfe, 0x89, 0xc3, 0x89,
    0xdf, 0xbe, 0x09, 0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75,
    0x25, 0x89, 0xdf, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x8b, 0x44, 0x24, 0xf0, 0x3d, 0x09, 0x00, 0x00, 0x00, 0x75, 0x07, 0xbf,
    0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0x0f, 0x05,
];

/// Linux-ABI probe: execve("/bin/aeros-init"); exit 99 if that fails.
pub const LINUX_EXECVE_PROBE: [u8; 46] = [
    0xb8, 0x3b, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x3d, 0x12, 0x00, 0x00, 0x00, 0x31, 0xf6, 0x31, 0xd2,
    0x0f, 0x05, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x2f, 0x62,
    0x69, 0x6e, 0x2f, 0x61, 0x65, 0x72, 0x6f, 0x73, 0x2d, 0x69, 0x6e, 0x69, 0x74, 0x00,
];

/// Linux-ABI probe: `seccomp(SECCOMP_SET_MODE_STRICT, 0, NULL)`, then
/// `write(1, "A", 1)` (allowed - proves strict mode doesn't also break the
/// syscalls it's supposed to permit), then `getpid()` (NOT allowed - must
/// destroy the process with SIGKILL right there). Only reaches its own
/// `exit(99)` if that enforcement is broken; a working kernel never gets
/// there; see `syscall::SECCOMP_STRICT`.
pub const SECCOMP_STRICT_PROBE: [u8; 54] = [
    0xb8, 0x3d, 0x01, 0x00, 0x00, 0x31, 0xff, 0x31, 0xf6, 0x31, 0xd2, 0x0f, 0x05, 0x6a, 0x41, 0xb8,
    0x01, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe6, 0xba, 0x01, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf,
    0x63, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: installs a seccomp filter that makes `getpid()` fail with
/// EPERM and allows everything else, then checks that `getpid()` returns -1,
/// that `getuid()` still works, and exits 21 (99 if either check fails).
#[cfg(feature = "boot-test")]
pub const SECCOMP_FILTER_PROBE: [u8; 120] = [
    0x48, 0x83, 0xec, 0x10, 0x66, 0xc7, 0x04, 0x24, 0x04, 0x00, 0x48, 0x8d, 0x05, 0x47, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0x08, 0xb8, 0x3d, 0x01, 0x00, 0x00, 0xbf, 0x01, 0x00, 0x00, 0x00,
    0x31, 0xf6, 0x48, 0x89, 0xe2, 0x0f, 0x05, 0xb8, 0x27, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x83,
    0xf8, 0xff, 0x75, 0x18, 0xb8, 0x66, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75, 0x0c,
    0xbf, 0x15, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x63, 0x00, 0x00,
    0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x15, 0x00, 0x00, 0x01, 0x27, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00,
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x7f,
];

/// Linux-ABI probe: drops `CAP_KILL` and `CAP_SYS_NICE` with `capset`, then
/// checks that raising its priority and signalling another process both fail
/// with EPERM while lowering its priority still works; exits 22 (99 on any
/// failed check).
#[cfg(feature = "boot-test")]
pub const CAPABILITY_PROBE: [u8; 176] = [
    0x48, 0x83, 0xec, 0x20, 0xc7, 0x04, 0x24, 0x22, 0x05, 0x08, 0x20, 0xc7, 0x44, 0x24, 0x04, 0x00,
    0x00, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x08, 0xdf, 0xff, 0x7f, 0xff, 0xc7, 0x44, 0x24, 0x0c, 0xdf,
    0xff, 0x7f, 0xff, 0xc7, 0x44, 0x24, 0x10, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x14, 0xff,
    0x01, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x18, 0xff, 0x01, 0x00, 0x00, 0xc7, 0x44, 0x24, 0x1c, 0x00,
    0x00, 0x00, 0x00, 0xb8, 0x7e, 0x00, 0x00, 0x00, 0x48, 0x89, 0xe7, 0x48, 0x8d, 0x74, 0x24, 0x08,
    0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75, 0x4d, 0xb8, 0x8d, 0x00, 0x00, 0x00, 0x31, 0xff, 0x31, 0xf6,
    0x48, 0xc7, 0xc2, 0xfb, 0xff, 0xff, 0xff, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0xff, 0x75, 0x35, 0xb8,
    0x3e, 0x00, 0x00, 0x00, 0xbf, 0xa0, 0x0f, 0x00, 0x00, 0x31, 0xf6, 0x0f, 0x05, 0x48, 0x83, 0xf8,
    0xff, 0x75, 0x21, 0xb8, 0x8d, 0x00, 0x00, 0x00, 0x31, 0xff, 0x31, 0xf6, 0xba, 0x05, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75, 0x0c, 0xbf, 0x16, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
];
/// Raw probe: SYS_EXEC_PATH("/bin/aeros-init"); exits 99 if exec fails.
pub const EXEC_PATH_PROBE: [u8; 41] = [
    0xb8, 0x0b, 0x00, 0x00, 0x00, 0xbf, 0x0f, 0x00, 0x00, 0x00, 0x48, 0xbe, 0x2f, 0x62, 0x69, 0x6e,
    0x2f, 0x61, 0x65, 0x72, 0x48, 0xba, 0x6f, 0x73, 0x2d, 0x69, 0x6e, 0x69, 0x74, 0x00, 0xcd, 0x80,
    0xbf, 0x63, 0x00, 0x00, 0x00, 0x31, 0xc0, 0xcd, 0x80,
];

/// execve by path: like `exec_current_user_task`, but a real ELF also gets
/// the argv/envp/auxv stack a compiled program expects.
pub fn exec_current_user_task_path(program: &[u8], path: &str) -> Option<(u64, u64)> {
    exec_current_user_task_path_with(program, path, &[path.as_bytes()], &[])
}

/// `execve` with an explicit argv/envp (already copied out of the old image).
pub fn exec_current_user_task_path_with(
    program: &[u8],
    path: &str,
    args: &[&[u8]],
    env: &[&[u8]],
) -> Option<(u64, u64)> {
    // On-execute protection: unlike `spawn_process_with`, this path (real
    // Linux `execve`) had no such gate at all until now - a detected image
    // was refused when spawned as a brand-new process, but not when an
    // already-running process tried to exec into it.
    if crate::antivirus::blocks_exec(program) {
        return None;
    }
    // A dynamically linked program is started through its interpreter,
    // which is loaded into the same window.
    let parsed = crate::elf::ElfImage::parse(program);
    let interpreter = match &parsed {
        Ok(image) => match image.interpreter() {
            Some(interpreter_path) => Some(crate::vfs::file(interpreter_path).ok()?),
            None => None,
        },
        Err(_) => None,
    };
    arch::disable_interrupts();
    let scheduler = table();
    let current = scheduler.current;
    let space = scheduler.tasks[current].process_space.as_mut()?;
    if !arch::paging::exec_process_with(space, program, interpreter.as_ref().map(|file| file.data))
    {
        return None;
    }
    if let Ok(image) = parsed {
        let interpreter_base = if interpreter.is_some() {
            arch::paging::process_virtual_base(space.user_slot)
                + arch::paging::interpreter_bias(&image)
        } else {
            0
        };
        if !crate::process::prepare_scheduled_process_stack_with(
            space,
            &image,
            path,
            args,
            env,
            interpreter_base,
        ) {
            return None;
        }
    }
    let entry = (space.entry, space.stack_top);
    // A fixed-address program moves the window: the bounds the kernel
    // checks user pointers against follow it.
    let user_start = arch::paging::process_virtual_base(space.user_slot);
    let user_end = arch::paging::process_reserved_end(user_start);
    scheduler.tasks[current].user_start = user_start;
    scheduler.tasks[current].user_end = user_end;
    arch::user::set_active_range(user_start, user_end);
    let leader = scheduler.leader_slot(current);
    set_exe(&mut scheduler.tasks[leader], path);
    crate::syscall::exec_reset_process_state();
    Some(entry)
}

fn set_exe(task: &mut Task, path: &str) {
    let count = path.len().min(task.exe.len());
    task.exe[..count].copy_from_slice(&path.as_bytes()[..count]);
    task.exe_length = count as u8;
    task.name_length = 0;
}

/// The name of task `id` (the running one for `None`) as `comm` and `ps`
/// show it: what `PR_SET_NAME` set, else its program's file name.
pub fn task_name(id: Option<u64>) -> ([u8; 16], usize) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let slot = match id {
        None => Some(scheduler.current),
        Some(id) => scheduler
            .tasks
            .iter()
            .position(|task| task.id == id && task.state != TaskState::Empty),
    };
    let mut name = [0u8; 16];
    let Some(slot) = slot else {
        return (name, 0);
    };
    let task = &scheduler.tasks[slot];
    if task.name_length > 0 {
        return (task.name, usize::from(task.name_length));
    }
    let leader = &scheduler.tasks[scheduler.leader_slot(slot)];
    let exe = &leader.exe[..usize::from(leader.exe_length)];
    let base = exe.rsplit(|&byte| byte == b'/').next().unwrap_or(&[]);
    let base: &[u8] = if base.is_empty() { b"aeros" } else { base };
    let count = base.len().min(15);
    name[..count].copy_from_slice(&base[..count]);
    (name, count)
}

/// How many live threads process `id` has (the running one's for `None`).
pub fn thread_count(id: Option<u64>) -> usize {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let group = match id {
        None => scheduler.group(scheduler.current),
        Some(id) => id,
    };
    scheduler
        .tasks
        .iter()
        .filter(|task| {
            !matches!(task.state, TaskState::Empty | TaskState::Exited)
                && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        })
        .count()
        .max(1)
}

/// The live threads of process `id` (the running one's for `None`): each
/// one's id and CPU time (user, system nanoseconds).
pub fn threads_of(id: Option<u64>, mut visit: impl FnMut(u64, u64, u64)) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let group = match id {
        None => scheduler.group(scheduler.current),
        Some(id) => id,
    };
    for task in &scheduler.tasks {
        if !matches!(task.state, TaskState::Empty | TaskState::Exited)
            && (if task.tgid == 0 { task.id } else { task.tgid }) == group
        {
            visit(task.id, task.cpu_user_ns, task.cpu_system_ns);
        }
    }
}

/// Whether a task with affinity `mask` may run on `cpu`. A mask naming no
/// processor that runs tasks (processor 0 may not) is not enforced, so a
/// task can never be left with nowhere to run.
fn affinity_allows(mask: u64, cpu: usize) -> bool {
    let mut usable = crate::smp::online_mask();
    if !BSP_RUNS_TASKS.load(Ordering::Acquire) {
        usable &= !1;
    }
    if !crate::smp::runs_programs(cpu) {
        return false;
    }
    if !crate::smp::runs_programs(1) {
        usable &= !2;
    }
    let effective = mask & usable;
    effective == 0 || cpu < 64 && effective & (1 << cpu) != 0
}

/// `sched_setaffinity` for the running task.
pub fn set_affinity(mask: u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].affinity = mask;
}

/// `sched_getaffinity` for the running task (0 when unrestricted).
pub fn affinity() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].affinity
}

/// `PR_SET_NAME` for the running task (up to 15 bytes).
pub fn set_current_name(name: &[u8]) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    let current = scheduler.current;
    let count = name.len().min(15);
    scheduler.tasks[current].name = [0; 16];
    scheduler.tasks[current].name[..count].copy_from_slice(&name[..count]);
    scheduler.tasks[current].name_length = count as u8;
}

/// The path of the running process's program, empty when unknown.
pub fn current_exe_path() -> ([u8; 64], usize) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let leader = scheduler.leader_slot(scheduler.current);
    let task = &scheduler.tasks[leader];
    (task.exe, task.exe_length as usize)
}

extern "C" fn forked_task_trampoline() -> ! {
    let (snapshot, user_start, user_end, fs_base) = {
        // The entry stub turned interrupts on; off while reading the table.
        let _off = arch::InterruptsOff::new();
        let scheduler = table_ref();
        let task = &scheduler.tasks[scheduler.current];
        (
            task.fork_snapshot,
            task.user_start,
            task.user_end,
            task.fs_base,
        )
    };
    let Some(snapshot) = snapshot else {
        panic!("a forked program lost its start state");
    };
    let exit_code = arch::user::resume_forked_child(&snapshot, user_start, user_end, fs_base);
    finish_user_task(exit_code)
}

/// The end of every user task: undo what a thread registered, report the
/// status once the whole process is done, and let go of the descriptors only
/// then.
fn finish_user_task(exit_code: u64) -> ! {
    let hooks = exit_hooks();
    if hooks.clear_child_tid != 0 || hooks.robust_list != 0 {
        arch::user::with_user_range(hooks.user_start, hooks.user_end, || {
            crate::syscall::thread_exit_cleanup(&hooks);
        });
    }
    if task_finished(exit_code) {
        crate::syscall::close_all_process_fds();
    }
    exit_current()
}

/// Gives the CPU to the next ready task in fair round-robin order (what the
/// timer tick does).
pub fn yield_now() -> bool {
    yield_with(false)
}

/// Like `yield_now` for a task that blocks: other work runs before the idle
/// boot task does.
pub fn yield_to_work() -> bool {
    yield_with(true)
}

fn yield_with(work_first: bool) -> bool {
    arch::disable_interrupts();
    if crate::kernel_lock::active() {
        return yield_smp(work_first);
    }
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    let next = if work_first {
        scheduler.next_ready_for_yield()
    } else {
        scheduler.next_ready()
    };
    let Some(next) = next else {
        return false;
    };
    let current = scheduler.current;
    if scheduler.tasks[current].state == TaskState::Running {
        scheduler.tasks[current].state = TaskState::Ready;
    }
    scheduler.tasks[next].state = TaskState::Running;
    scheduler.tasks[next].switches = scheduler.tasks[next].switches.saturating_add(1);
    scheduler.current = next;
    scheduler.context_switches = scheduler.context_switches.saturating_add(1);
    let old_rsp = &mut scheduler.tasks[current].context.rsp as *mut u64;
    let new_rsp = scheduler.tasks[next].context.rsp;
    let old_fpu = scheduler.tasks[current].fpu_base as *mut u8;
    let new_fpu = scheduler.tasks[next].fpu_base as *const u8;
    scheduler.fpu_switches = scheduler.fpu_switches.saturating_add(1);
    scheduler.tasks[current].user_context = arch::user::save_task_context();
    arch::user::restore_task_context(&scheduler.tasks[next].user_context);
    scheduler.tasks[current].fs_base = arch::user::read_fs_base();
    arch::user::write_fs_base(scheduler.tasks[next].fs_base);
    scheduler.switch_state(current, next, false);
    arch::gdt::set_ring0_stack(RSP0_CPU, scheduler.tasks[next].interrupt_stack_top);
    let next_has_space = scheduler.tasks[scheduler.leader_slot(next)]
        .process_space
        .is_some();
    arch::syscall_entry::set_syscall_stack(
        RSP0_CPU,
        next_has_space.then_some(scheduler.tasks[next].interrupt_stack_top),
    );
    switch_cr3(&scheduler.tasks[next]);
    // SAFETY: interrupts are off; both FPU areas and both stacks belong to
    // live tasks, and `prepare_switch` made `next` the current task.
    unsafe {
        if !arch::fpu::save_context(old_fpu) || !arch::fpu::restore_context(new_fpu) {
            panic!("a task's FPU state could not be switched");
        }
        switch_context(old_rsp, new_rsp);
    }
    true
}

pub fn exit_current() -> ! {
    arch::disable_interrupts();
    if crate::kernel_lock::active() {
        exit_smp();
    }
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].state = TaskState::Exited;
    let Some(next) = scheduler.next_ready_for_yield() else {
        panic!("the last task ended");
    };
    scheduler.tasks[next].state = TaskState::Running;
    scheduler.tasks[next].switches = scheduler.tasks[next].switches.saturating_add(1);
    scheduler.current = next;
    scheduler.context_switches = scheduler.context_switches.saturating_add(1);
    let abandoned_rsp = &mut scheduler.tasks[current].context.rsp as *mut u64;
    let new_rsp = scheduler.tasks[next].context.rsp;
    let abandoned_fpu = scheduler.tasks[current].fpu_base as *mut u8;
    let new_fpu = scheduler.tasks[next].fpu_base as *const u8;
    scheduler.fpu_switches = scheduler.fpu_switches.saturating_add(1);
    arch::user::restore_task_context(&scheduler.tasks[next].user_context);
    arch::user::write_fs_base(scheduler.tasks[next].fs_base);
    let discard = !scheduler.group_has_others(current);
    scheduler.switch_state(current, next, discard);
    arch::gdt::set_ring0_stack(RSP0_CPU, scheduler.tasks[next].interrupt_stack_top);
    let next_has_space = scheduler.tasks[scheduler.leader_slot(next)]
        .process_space
        .is_some();
    arch::syscall_entry::set_syscall_stack(
        RSP0_CPU,
        next_has_space.then_some(scheduler.tasks[next].interrupt_stack_top),
    );
    switch_cr3(&scheduler.tasks[next]);
    // SAFETY: as in `yield_with`; the abandoned stack is only written, never
    // resumed.
    unsafe {
        if !arch::fpu::save_context(abandoned_fpu) || !arch::fpu::restore_context(new_fpu) {
            panic!("a task's FPU state could not be switched");
        }
        switch_context(abandoned_rsp, new_rsp);
    }
    arch::halt_forever()
}

// ---------------------------------------------------------------------------
// User tasks on several processors. See `kernel_lock.rs` for the scheme: kernel
// mode runs under one lock, user mode runs wherever a task is dispatched, and
// the task that holds the lock is `Scheduler::current`.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    /// The running task gives its place to another.
    Yield,
    /// The running task is done and leaves its state behind.
    Exit,
    /// An idle processor starts a task; its registers belong to nobody.
    FromIdle,
}

impl Scheduler {
    /// Moves everything a switch carries besides the kernel stack itself and
    /// returns the next task's saved stack pointer and floating-point area.
    fn prepare_switch(
        &mut self,
        cpu: usize,
        current: usize,
        next: usize,
        mode: Switch,
    ) -> (u64, *const u8) {
        self.tasks[next].state = TaskState::Running;
        self.tasks[next].switches = self.tasks[next].switches.saturating_add(1);
        self.tasks[next].last_cpu = cpu as u8;
        if self.tasks[next].started_ns == 0 {
            self.tasks[next].started_ns = crate::time::monotonic_nanoseconds().max(1);
        }
        self.current = next;
        self.context_switches = self.context_switches.saturating_add(1);
        self.fpu_switches = self.fpu_switches.saturating_add(1);
        if mode != Switch::Exit {
            self.tasks[current].user_context = arch::user::save_task_context();
        }
        if mode == Switch::Yield {
            self.tasks[current].fs_base = arch::user::read_fs_base();
        }
        arch::user::restore_task_context(&self.tasks[next].user_context);
        arch::user::write_fs_base(self.tasks[next].fs_base);
        let discard = mode == Switch::Exit && !self.group_has_others(current);
        self.switch_state(current, next, discard);
        arch::gdt::set_ring0_stack(cpu, self.tasks[next].interrupt_stack_top);
        let has_space = self.tasks[self.leader_slot(next)].process_space.is_some();
        arch::syscall_entry::set_syscall_stack(
            cpu,
            has_space.then_some(self.tasks[next].interrupt_stack_top),
        );
        switch_cr3(&self.tasks[next]);
        DISPATCHES[cpu].fetch_add(1, Ordering::Relaxed);
        (
            self.tasks[next].context.rsp,
            self.tasks[next].fpu_base as *const u8,
        )
    }
}

/// Whether a kill reached the running task while it ran or waited on another
/// processor; clears the mark.
pub fn take_kill_pending() -> u8 {
    if !crate::kernel_lock::active() {
        return 0;
    }
    let scheduler = table();
    let current = scheduler.current;
    core::mem::take(&mut scheduler.tasks[current].kill_pending)
}

/// Saves the running task's floating-point registers where a debugger on
/// another processor looks. A stopped tracee keeps its processor, so they
/// would otherwise stay in the hardware.
pub fn save_fpu_here() {
    let scheduler = table_ref();
    let fpu = scheduler.tasks[scheduler.current].fpu_base as *mut u8;
    // SAFETY: the area belongs to the running task.
    if fpu.is_null() || !unsafe { arch::fpu::save_context(fpu) } {
        panic!("a task's FPU state could not be saved");
    }
}

/// Drops this processor's cached translations of the running address space.
/// A task that sat stopped here while a debugger changed its pages through
/// the kernel's own mapping must call this before it runs user code again.
pub fn flush_tlb_here() {
    if !crate::kernel_lock::active() {
        return;
    }
    let cpu = crate::kernel_lock::this_cpu();
    let root = CPU_CR3[cpu].load(Ordering::Acquire);
    if root != 0 {
        arch::paging::activate_root(root);
    }
    // The debugger may also have edited the saved floating-point registers.
    let scheduler = table_ref();
    let fpu = scheduler.tasks[scheduler.current].fpu_base as *const u8;
    // SAFETY: the area belongs to the running task and holds a saved state.
    if fpu.is_null() || !unsafe { arch::fpu::restore_context(fpu) } {
        panic!("a task's FPU state could not be loaded");
    }
}

/// Lets the other processors into the kernel for a moment, then takes the
/// lock back and makes the caller's task the live one again.
pub fn relax_kernel() {
    if !crate::kernel_lock::active() || !crate::kernel_lock::held_by_me() {
        return;
    }
    let me = table_ref().current;
    crate::kernel_lock::relax();
    table().rebind(me);
}

/// As `relax_kernel`, but while others need the kernel it stays theirs for up
/// to `limit_ns`, or until it was free for `quiet_ns`. The desktop calls it
/// between frames and between the layers of one: a program that makes many
/// short system calls would otherwise get one of them in per frame.
pub fn share_kernel(limit_ns: u64, quiet_ns: u64) {
    if !crate::kernel_lock::active() || !crate::kernel_lock::held_by_me() {
        return;
    }
    if crate::kernel_lock::has_waiters() {
        leave_kernel(limit_ns, quiet_ns);
    } else {
        relax_kernel();
    }
}

/// Stays out of the kernel for `time_ns` whoever needs it: the caller has
/// nothing to do in that time.
#[cfg(feature = "linux-drivers")]
pub fn lend_kernel(time_ns: u64) {
    if crate::kernel_lock::active() && crate::kernel_lock::held_by_me() {
        leave_kernel(time_ns, time_ns);
        return;
    }
    let start = crate::time::monotonic_nanoseconds();
    while crate::time::monotonic_nanoseconds().saturating_sub(start) < time_ns {
        core::hint::spin_loop();
    }
}

/// Runs `work` without the kernel lock. It may only use memory and devices
/// that are the caller's own or have a lock of their own, and must not wait
/// for a task or need the kernel lock itself.
pub fn outside_kernel(work: impl FnOnce()) {
    if !crate::kernel_lock::active() || !crate::kernel_lock::held_by_me() {
        work();
        return;
    }
    let me = {
        let _off = arch::InterruptsOff::new();
        table_ref().current
    };
    crate::kernel_lock::unlock();
    work();
    crate::kernel_lock::lock();
    let _off = arch::InterruptsOff::new();
    table().rebind(me);
}

/// The caller holds the kernel lock and no other.
fn leave_kernel(limit_ns: u64, quiet_ns: u64) {
    let me = {
        let _off = arch::InterruptsOff::new();
        table_ref().current
    };
    crate::kernel_lock::unlock();
    let start = crate::time::monotonic_nanoseconds();
    let mut needed = start;
    loop {
        for _ in 0..64 {
            core::hint::spin_loop();
        }
        let now = crate::time::monotonic_nanoseconds();
        if !crate::kernel_lock::idle() {
            needed = now;
        }
        if now.saturating_sub(start) >= limit_ns || now.saturating_sub(needed) >= quiet_ns {
            break;
        }
    }
    LENT_NS.fetch_add(
        crate::time::monotonic_nanoseconds().saturating_sub(start),
        Ordering::Relaxed,
    );
    crate::kernel_lock::lock();
    let _off = arch::InterruptsOff::new();
    table().rebind(me);
}

/// How long the desktop has left the kernel to programs since `take_lent`.
static LENT_NS: AtomicU64 = AtomicU64::new(0);

pub fn take_lent() -> u64 {
    LENT_NS.swap(0, Ordering::Relaxed)
}

/// Asking the scheduler something must leave interrupts as they were: left off,
/// the mouse and the keyboard stand still until the desktop next idles.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn interrupts_self_test() -> bool {
    let calls: [fn(); 8] = [
        || _ = current_task_id(),
        || _ = file_scope(),
        || _ = nice_of(current_task_id()),
        || _ = process_stopped(u64::MAX),
        || _ = task_exists(u64::MAX),
        || _ = current_group(),
        || _ = user_task_room(),
        || _ = stats(),
    ];
    let before = arch::interrupts_enabled();
    arch::enable_interrupts();
    let stay_on = calls.iter().all(|call| {
        call();
        arch::interrupts_enabled()
    });
    arch::disable_interrupts();
    let stay_off = calls.iter().all(|call| {
        call();
        !arch::interrupts_enabled()
    });
    if before {
        arch::enable_interrupts();
    }
    crate::serial::format(format_args!(
        "AEROS_INTERRUPTS_KEPT on={stay_on} off={stay_off} verified={}\n",
        stay_on && stay_off
    ));
    stay_on && stay_off
}

/// `sti; hlt` for the bootstrap processor's idle loop without keeping the
/// kernel lock while it sleeps.
pub fn idle_wait() {
    let me = {
        let _off = arch::InterruptsOff::new();
        table_ref().current
    };
    crate::kernel_lock::unlock();
    // SAFETY: interrupts wake the halt; nothing is held.
    unsafe { asm!("sti; hlt", options(nomem, nostack)) };
    crate::kernel_lock::lock();
    let _off = arch::InterruptsOff::new();
    table().rebind(me);
}

fn yield_smp(work_first: bool) -> bool {
    let cpu = crate::kernel_lock::this_cpu();
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    // Tasks that switch among themselves on this processor must not keep it
    // in the kernel for good: let a processor that is queued for the lock in.
    if crate::kernel_lock::has_waiters() {
        relax_kernel();
    }
    let scheduler = table();
    let current = scheduler.current;
    let next = if work_first {
        scheduler
            .pick_with(true, Some(cpu), Some(current))
            .or_else(|| scheduler.pick_with(false, Some(cpu), Some(current)))
    } else {
        scheduler.pick_with(false, Some(cpu), Some(current))
    };
    let Some(next) = next else {
        // Nothing for this processor to switch to. Others may still be running
        // the tasks a waiter is waiting for, so let them into the kernel.
        let others = scheduler.tasks.iter().enumerate().any(|(index, task)| {
            index != current
                && task.id != 0
                && matches!(task.state, TaskState::Ready | TaskState::Running)
        });
        relax_kernel();

        return others;
    };
    if scheduler.tasks[current].state == TaskState::Running {
        scheduler.tasks[current].state = TaskState::Ready;
    }
    let old_rsp = &mut scheduler.tasks[current].context.rsp as *mut u64;
    let old_fpu = scheduler.tasks[current].fpu_base as *mut u8;
    let (new_rsp, new_fpu) = scheduler.prepare_switch(cpu, current, next, Switch::Yield);
    // SAFETY: interrupts are off and the kernel lock held; both tasks are live.
    unsafe {
        if !arch::fpu::save_context(old_fpu) || !arch::fpu::restore_context(new_fpu) {
            panic!("a task's FPU state could not be switched");
        }
        switch_context(old_rsp, new_rsp);
    }
    true
}

fn exit_smp() -> ! {
    let cpu = crate::kernel_lock::this_cpu();
    let scheduler = table();
    let current = scheduler.current;
    scheduler.tasks[current].state = TaskState::Exited;
    scheduler.tasks[current].ended_ns = crate::time::monotonic_nanoseconds().max(1);
    CPU_TASK[cpu].store(NO_TASK, Ordering::Release);
    let next = scheduler
        .pick_with(true, Some(cpu), Some(current))
        .or_else(|| scheduler.pick_with(false, Some(cpu), Some(current)));
    let abandoned_rsp = &mut scheduler.tasks[current].context.rsp as *mut u64;
    let abandoned_fpu = scheduler.tasks[current].fpu_base as *mut u8;
    let (new_rsp, new_fpu) = match next {
        Some(next) => scheduler.prepare_switch(cpu, current, next, Switch::Exit),
        None => {
            if cpu == 0 {
                panic!("the last task ended");
            }
            // Back to this processor's idle loop, with the live state handed to
            // the boot task's slot so `current` never names a slot that is
            // about to be freed.
            let discard = !scheduler.group_has_others(current);
            scheduler.switch_state(current, BOOT_TASK_SLOT, discard);
            arch::user::restore_task_context(&scheduler.tasks[BOOT_TASK_SLOT].user_context);
            scheduler.current = BOOT_TASK_SLOT;
            arch::gdt::set_ring0_stack(cpu, arch::gdt::default_ring0_stack(cpu));
            arch::syscall_entry::set_syscall_stack(cpu, None);
            let default = DEFAULT_CR3.load(Ordering::Acquire);
            arch::paging::activate_root(default);
            CPU_CR3[cpu].store(default, Ordering::Release);
            (IDLE_RSP[cpu].load(Ordering::Acquire), core::ptr::null())
        }
    };
    // SAFETY: interrupts are off; the target stack is a live task's or this
    // processor's idle stack, and a null `new_fpu` is never restored.
    unsafe {
        let saved = if new_fpu.is_null() {
            arch::fpu::save_context(abandoned_fpu)
        } else {
            arch::fpu::save_context(abandoned_fpu) && arch::fpu::restore_context(new_fpu)
        };
        if !saved {
            panic!("a task's FPU state could not be switched");
        }
        switch_context(abandoned_rsp, new_rsp);
    }
    arch::halt_forever()
}

/// What an idle application processor found to do.
pub enum IdleStep {
    Ran,
    /// Someone is in the kernel; try again without sleeping.
    Busy,
    Nothing,
}

/// Goes up whenever a task becomes ready (`wake_idle_processors`).
static WORK: AtomicU64 = AtomicU64::new(1);
/// Per processor: `WORK` when it last looked and found nothing to run.
static LOOKED: [AtomicU64; MAX_PROCESSORS] = [const { AtomicU64::new(0) }; MAX_PROCESSORS];
/// Per processor: looks skipped in a row because the kernel was taken. After
/// `MAX_SKIPPED` it waits for its turn, in case a task became ready silently.
static SKIPPED: [AtomicU32; MAX_PROCESSORS] = [const { AtomicU32::new(0) }; MAX_PROCESSORS];
const MAX_SKIPPED: u32 = 4;

/// Called from an application processor's idle loop with interrupts off.
pub fn idle_step(cpu: usize) -> IdleStep {
    if !crate::kernel_lock::active() {
        return IdleStep::Nothing;
    }
    // The first time through, this processor starts its own tick: it
    // preempts the tasks it runs and wakes it from idle now and then.
    if AP_TIMERS.fetch_or(1 << cpu, Ordering::AcqRel) & (1 << cpu) == 0 {
        arch::apic::start_timer(AP_TICK_HZ);
        arch::disable_interrupts();
    }
    let work = WORK.load(Ordering::SeqCst);
    let (Some(looked), Some(skipped)) = (LOOKED.get(cpu), SKIPPED.get(cpu)) else {
        return IdleStep::Nothing;
    };
    if !crate::kernel_lock::try_lock() {
        // Waiting for the kernel only pays when there may be something to
        // run: the desktop holds it for whole frames, and every idle
        // processor would spin through them.
        if looked.load(Ordering::Relaxed) == work
            && skipped.fetch_add(1, Ordering::Relaxed) < MAX_SKIPPED
        {
            return IdleStep::Nothing;
        }
        return IdleStep::Busy;
    }
    skipped.store(0, Ordering::Relaxed);
    // `disable_smp` may have ended the scheme between the check above and
    // taking the lock; the table then belongs to the bootstrap processor.
    if !crate::kernel_lock::active() {
        crate::kernel_lock::unlock();
        return IdleStep::Nothing;
    }
    let ran = dispatch_from_idle(cpu);
    if !ran {
        looked.store(work, Ordering::Relaxed);
    }
    crate::kernel_lock::unlock();
    if ran {
        IdleStep::Ran
    } else {
        IdleStep::Nothing
    }
}

/// Starts a ready task on this idle processor. Returns when that task (or a
/// later one that took its place) hands the processor back, with the lock held.
fn dispatch_from_idle(cpu: usize) -> bool {
    let scheduler = table();
    if !scheduler.initialized {
        return false;
    }
    let Some(next) = scheduler.pick_with(true, Some(cpu), None) else {
        return false;
    };
    let current = scheduler.current;
    let (new_rsp, new_fpu) = scheduler.prepare_switch(cpu, current, next, Switch::FromIdle);
    // SAFETY: interrupts are off; the idle loop's own stack pointer is saved
    // into `IDLE_RSP`, which only this processor uses.
    unsafe {
        if !arch::fpu::restore_context(new_fpu) {
            panic!("a task's FPU state could not be switched");
        }
        switch_context(IDLE_RSP[cpu].as_ptr(), new_rsp);
    }
    true
}

/// Records that an application processor is (or is no longer) about to sleep,
/// so a new task can wake it.
pub fn mark_idle(cpu: usize, idle: bool) {
    if idle {
        IDLE_MASK.fetch_or(1 << cpu, Ordering::AcqRel);
    } else {
        IDLE_MASK.fetch_and(!(1 << cpu), Ordering::AcqRel);
    }
}

/// The application processors with nothing to do right now, a bit each. One
/// that went from its sleep into a long job (the Linux guest's cores) still
/// has its bit in the mask.
pub fn idle_processors() -> u64 {
    let mut idle = IDLE_MASK.load(Ordering::Acquire);
    for cpu in 0..MAX_PROCESSORS.min(64) {
        if idle & (1 << cpu) != 0 && matches!(crate::smp::job_state(cpu), 1 | 3) {
            idle &= !(1 << cpu);
        }
    }
    idle
}

/// A processor is being stopped for a sleep: it starts its own tick again
/// when it comes back.
pub fn cpu_parked(cpu: usize) {
    AP_TIMERS.fetch_and(!(1 << cpu), Ordering::AcqRel);
    IDLE_MASK.fetch_and(!(1 << cpu), Ordering::AcqRel);
}

/// True while an application processor is running a user task.
pub fn cpus_busy() -> bool {
    CPU_TASK
        .iter()
        .skip(1)
        .any(|slot| slot.load(Ordering::Acquire) != NO_TASK)
}

/// Wakes the sleeping application processors: a task is ready.
pub fn wake_idle_processors() {
    if !crate::kernel_lock::active() {
        return;
    }
    // Before the mask is read: a processor says it is idle, then reads this.
    WORK.fetch_add(1, Ordering::SeqCst);
    let mask = IDLE_MASK.load(Ordering::SeqCst);
    for cpu in 1..MAX_PROCESSORS {
        if mask & (1 << cpu) != 0 {
            crate::smp::wake(cpu);
        }
    }
}

/// Sends a processor into the kernel (the work interrupt) if it is running
/// task `slot` in user mode, so a pending kill or signal is noticed.
fn kick_task(slot: usize) {
    for (cpu, running) in CPU_TASK.iter().enumerate() {
        if running.load(Ordering::Acquire) == slot {
            crate::smp::wake(cpu);
        }
    }
}

/// What entering the kernel from user mode found.
pub struct Entry {
    /// The signal that killed the task while it ran elsewhere (0: none);
    /// it must end now.
    pub kill: u8,
}

/// Ticks a processor lets pass in a row while the kernel is busy (100 ms).
const TICKS_SKIPPED_MAX: u32 = AP_TICK_HZ / 10;
static TICKS_SKIPPED: [AtomicU32; MAX_PROCESSORS] = [const { AtomicU32::new(0) }; MAX_PROCESSORS];

/// Whether this processor's tick, which caught a program in user mode, may go
/// straight back to it. A tick only looks for another task or a signal; while
/// someone else is in the kernel (the desktop drawing a frame) the program
/// would stand still for longer than it ran. What can't wait comes by its own
/// interrupt. The bootstrap processor's ticks keep the clock: never skipped.
pub fn skip_tick() -> bool {
    let cpu = crate::kernel_lock::this_cpu();
    let Some(skipped) = TICKS_SKIPPED.get(cpu).filter(|_| cpu != 0) else {
        return false;
    };
    if crate::kernel_lock::idle() || skipped.load(Ordering::Relaxed) >= TICKS_SKIPPED_MAX {
        skipped.store(0, Ordering::Relaxed);
        return false;
    }
    skipped.fetch_add(1, Ordering::Relaxed);
    true
}

/// Takes the kernel lock for a processor that trapped out of user mode and
/// makes the task it was running the live one.
pub fn enter_from_user() -> Entry {
    if !crate::kernel_lock::active() {
        return Entry { kill: 0 };
    }
    // Before waiting for the lock: a processor stopping the others for a
    // page-table change must see this one is no longer running user code.
    IN_USER[crate::kernel_lock::this_cpu()].store(false, Ordering::SeqCst);
    crate::kernel_lock::lock();
    let cpu = crate::kernel_lock::this_cpu();
    crate::kernel_lock::note_entry(cpu);
    let scheduler = table();
    let task = CPU_TASK[cpu].load(Ordering::Acquire);
    if task < MAX_TASKS {
        scheduler.rebind(task);
    }
    let current = scheduler.current;
    let kill = scheduler.tasks[current].kill_pending;
    scheduler.tasks[current].kill_pending = 0;
    Entry { kill }
}

/// Gives the kernel lock up for the return to user mode.
pub fn leave_to_user() {
    let current = table_ref().current;
    let cpu = crate::kernel_lock::this_cpu();
    CPU_TASK[cpu].store(current, Ordering::Release);
    reload_if_stale(cpu);
    IN_USER[cpu].store(true, Ordering::SeqCst);
    crate::kernel_lock::unlock();
}

/// Reloads this processor's address space if another processor changed it
/// while this one was in the kernel or running something else.
fn reload_if_stale(cpu: usize) {
    if FLUSH_PENDING[cpu].swap(false, Ordering::AcqRel) {
        let root = CPU_CR3[cpu].load(Ordering::Acquire);
        if root != 0 {
            arch::paging::activate_root(root);
        }
    }
}

/// Before the running task's page tables lose or downgrade a mapping: stops
/// every other processor that has the address space loaded. Those running
/// user code are sent into the kernel and held there on the kernel lock (this
/// one holds it), so none can use a stale translation or a freed frame; all of
/// them reload the address space before they next leave the kernel. A no-op
/// unless user tasks run on several processors.
pub fn stop_siblings(root: u64) {
    if !crate::kernel_lock::active() || !PARALLEL_THREADS.load(Ordering::Acquire) {
        return;
    }
    let me = crate::kernel_lock::this_cpu();
    let mut targets = 0u64;
    for cpu in 0..MAX_PROCESSORS {
        if cpu != me && CPU_CR3[cpu].load(Ordering::Acquire) == root {
            FLUSH_PENDING[cpu].store(true, Ordering::SeqCst);
            targets |= 1 << cpu;
        }
    }
    let start = crate::time::monotonic_nanoseconds();
    loop {
        let mut running = false;
        for (cpu, in_user) in IN_USER.iter().enumerate() {
            if targets & (1 << cpu) != 0 && in_user.load(Ordering::SeqCst) {
                running = true;
                crate::smp::wake(cpu);
            }
        }
        if !running {
            return;
        }
        if crate::time::monotonic_nanoseconds().wrapping_sub(start) > 2_000_000_000 {
            crate::serial::line("AEROS_STOP_SIBLINGS_TIMEOUT");
            return;
        }
        core::hint::spin_loop();
    }
}

/// For the first entry into user mode of a task: the lock word the assembly
/// releases right after it has stored its return point, or null when user
/// tasks do not run on several processors.
pub fn user_entry_lock() -> *mut u32 {
    if !crate::kernel_lock::active() {
        return core::ptr::null_mut();
    }
    let current = {
        let _off = arch::InterruptsOff::new();
        table_ref().current
    };
    let cpu = crate::kernel_lock::this_cpu();
    CPU_TASK[cpu].store(current, Ordering::Release);
    reload_if_stale(cpu);
    IN_USER[cpu].store(true, Ordering::SeqCst);
    crate::kernel_lock::release_address()
}

/// Lets user tasks run on every processor. The caller (the bootstrap
/// processor) keeps the kernel lock from here on.
pub fn enable_smp(bsp_runs_tasks: bool) -> bool {
    arch::disable_interrupts();
    if crate::smp::online_mask().count_ones() < 2 {
        return false;
    }
    for slot in &CPU_TASK {
        slot.store(NO_TASK, Ordering::Release);
    }
    for slot in CPU_CR3.iter().chain(&DISPATCHES) {
        slot.store(0, Ordering::Release);
    }
    BSP_RUNS_TASKS.store(bsp_runs_tasks, Ordering::Release);
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    for slot in IN_USER.iter().chain(&FLUSH_PENDING) {
        slot.store(false, Ordering::Release);
    }
    PARALLEL_THREADS.store(true, Ordering::Release);
    crate::kernel_lock::enable();
    // The application processors are asleep; let them start looking for tasks.
    for cpu in 1..MAX_PROCESSORS {
        if crate::smp::online_mask() & (1 << cpu) != 0 {
            crate::smp::wake(cpu);
        }
    }
    true
}

/// Back to one processor running user tasks; the caller holds the lock.
#[cfg(feature = "boot-test")]
pub fn disable_smp() {
    PARALLEL_THREADS.store(false, Ordering::Release);
    crate::kernel_lock::disable();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    BSP_RUNS_TASKS.store(false, Ordering::Release);
}

pub fn dispatches(cpu: usize) -> u64 {
    DISPATCHES
        .get(cpu)
        .map_or(0, |count| count.load(Ordering::Acquire))
}

/// Frees the slots of threads that have exited, which nothing waits for.
pub fn reap_exited_threads() {
    let _off = arch::InterruptsOff::new();
    let scheduler = table();
    for index in 0..MAX_TASKS {
        let task = &scheduler.tasks[index];
        let thread = task.tgid != 0 && task.tgid != task.id;
        if thread && task.state == TaskState::Exited && task.stack_base != 0 {
            let released = NonNull::new(task.stack_base as *mut u8)
                .is_some_and(|pointer| heap::HEAP.deallocate(pointer))
                && NonNull::new(task.fpu_base as *mut u8).is_some_and(release_fpu)
                && (task.interrupt_stack_base == 0
                    || NonNull::new(task.interrupt_stack_base as *mut u8)
                        .is_some_and(|pointer| heap::HEAP.deallocate(pointer)));
            if !released {
                panic!("a finished thread could not be cleaned up");
            }
            scheduler.tasks[index] = Task::EMPTY;
        }
    }
}

/// Processes reaped since `/proc` last looked (their `/proc/self` views go).
static REAPED: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];

/// Hands out (and forgets) the ids of processes reaped since the last call.
pub fn take_reaped(mut each: impl FnMut(u64)) {
    for slot in &REAPED {
        let id = slot.swap(0, Ordering::AcqRel);
        if id != 0 {
            each(id);
        }
    }
}

fn note_reaped(id: u64) {
    let _ = REAPED.iter().find(|slot| {
        slot.compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    });
}

pub fn reap() -> usize {
    arch::disable_interrupts();
    let scheduler = table();
    let mut reaped = 0;
    for index in 0..MAX_TASKS {
        let (exited, base, leader_id, tgid) = {
            let task = &scheduler.tasks[index];
            (
                task.state == TaskState::Exited,
                task.stack_base,
                task.id,
                task.tgid,
            )
        };
        if !exited || base == 0 {
            continue;
        }
        if (tgid == 0 || tgid == leader_id) && scheduler.group_live(leader_id) {
            continue;
        }
        // A process whose parent is alive stays until the parent waits for it.
        let (parent, waited) = (
            scheduler.tasks[index].parent_id,
            scheduler.tasks[index].waited,
        );
        if parent != 0
            && !waited
            && (tgid == 0 || tgid == leader_id)
            && scheduler.tasks.iter().any(|other| {
                other.id == parent
                    && other.state != TaskState::Empty
                    && other.state != TaskState::Exited
            })
        {
            continue;
        }
        let task = &mut scheduler.tasks[index];
        let stack_released = NonNull::new(task.stack_base as *mut u8)
            .is_some_and(|pointer| heap::HEAP.deallocate(pointer));
        let fpu_released = NonNull::new(task.fpu_base as *mut u8).is_some_and(release_fpu);
        let interrupt_stack_released = task.interrupt_stack_base == 0
            || NonNull::new(task.interrupt_stack_base as *mut u8)
                .is_some_and(|pointer| heap::HEAP.deallocate(pointer));
        let process_released = task
            .process_space
            .as_ref()
            .is_none_or(arch::paging::destroy_process);
        if !stack_released || !fpu_released || !interrupt_stack_released || !process_released {
            panic!(
                "task {leader_id} could not be cleaned up (stack {stack_released}, fpu {fpu_released}, interrupt stack {interrupt_stack_released}, memory {process_released})"
            );
        }
        if task.process_space.is_some() {
            note_reaped(leader_id);
        }
        *task = Task::EMPTY;
        reaped += 1;
    }
    reaped
}

pub fn stats() -> SchedulerStats {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let mut stats = SchedulerStats {
        tasks: 0,
        ready: 0,
        running: 0,
        exited: 0,
        context_switches: scheduler.context_switches,
        stack_bytes: 0,
        fpu_tasks: 0,
        fpu_bytes: 0,
        fpu_switches: scheduler.fpu_switches,
        fpu_isolation: FPU_A_VALID.load(Ordering::Acquire) == 1
            && FPU_B_VALID.load(Ordering::Acquire) == 1,
        highest_task_id: 0,
    };
    for task in &scheduler.tasks {
        match task.state {
            TaskState::Empty => {}
            TaskState::Ready => {
                stats.tasks += 1;
                stats.ready += 1;
            }
            TaskState::Running => {
                stats.tasks += 1;
                stats.running += 1;
            }
            TaskState::Exited => {
                stats.tasks += 1;
                stats.exited += 1;
            }
        }
        if task.state != TaskState::Empty {
            stats.stack_bytes = stats.stack_bytes.saturating_add(task.stack_size);
            if task.fpu_base != 0 {
                stats.fpu_tasks += 1;
                stats.fpu_bytes = stats.fpu_bytes.saturating_add(task.fpu_size);
            }
            stats.highest_task_id = stats.highest_task_id.max(task.id);
        }
    }
    stats
}

pub fn self_test() -> bool {
    initialize();
    TASK_A_PHASE.store(0, Ordering::Release);
    TASK_B_PHASE.store(0, Ordering::Release);
    FPU_A_VALID.store(0, Ordering::Release);
    FPU_B_VALID.store(0, Ordering::Release);
    if spawn(self_test_task_a).is_none() || spawn(self_test_task_b).is_none() {
        return false;
    }
    for _ in 0..8 {
        if stats().tasks <= 1 {
            break;
        }
        yield_now();
    }
    let completed =
        TASK_A_PHASE.load(Ordering::Acquire) == 2 && TASK_B_PHASE.load(Ordering::Acquire) == 2;
    let fpu_isolated =
        FPU_A_VALID.load(Ordering::Acquire) == 1 && FPU_B_VALID.load(Ordering::Acquire) == 1;
    let reaped = reap();
    let final_stats = stats();
    completed
        && fpu_isolated
        && reaped == 2
        && final_stats.tasks == 1
        && final_stats.running == 1
        && final_stats.context_switches >= 6
}

pub fn preemption_self_test() -> bool {
    initialize();
    PREEMPT_A_PHASE.store(0, Ordering::Release);
    PREEMPT_B_PHASE.store(0, Ordering::Release);
    PREEMPT_A_WORK.store(0, Ordering::Release);
    PREEMPT_B_WORK.store(0, Ordering::Release);
    PREEMPT_FPU_A_VALID.store(0, Ordering::Release);
    PREEMPT_FPU_B_VALID.store(0, Ordering::Release);
    PREEMPT_TICKS.store(0, Ordering::Release);
    if spawn(preempt_task_a).is_none() || spawn(preempt_task_b).is_none() {
        return false;
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(200) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return false;
    }
    while PREEMPT_A_PHASE.load(Ordering::Acquire) != 2
        || PREEMPT_B_PHASE.load(Ordering::Acquire) != 2
    {
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    }
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let ticks = PREEMPT_TICKS.load(Ordering::Acquire);
    let work_a = PREEMPT_A_WORK.load(Ordering::Acquire);
    let work_b = PREEMPT_B_WORK.load(Ordering::Acquire);
    let fpu_isolated = preemption_fpu_isolation();
    let before_reap = stats();
    let reaped = reap();
    let after_reap = stats();
    ticks >= 8
        && work_a != 0
        && work_b != 0
        && fpu_isolated
        && before_reap.context_switches >= 8
        && reaped == 2
        && after_reap.tasks == 1
}

static LAST_TICK_NS: [AtomicU64; MAX_PROCESSORS] = [const { AtomicU64::new(0) }; MAX_PROCESSORS];

/// Charges the time since this processor's previous tick to the process it
/// is running, as user or kernel time by where the tick caught it. Sampled,
/// like the classic accounting: a task that runs between two ticks is charged
/// for the whole interval.
pub fn account_tick(user: bool) {
    // A helper processor's tick while it runs no task (the lock scheme off)
    // has nothing to charge, and must not touch the table under the
    // bootstrap processor's feet.
    if !owns_table() {
        return;
    }
    let cpu = crate::kernel_lock::this_cpu();
    let now = crate::time::monotonic_nanoseconds();
    let last = LAST_TICK_NS[cpu].swap(now, Ordering::AcqRel);
    if last == 0 || now <= last {
        return;
    }
    let delta = (now - last).min(100_000_000);
    let scheduler = table();
    let slot = if crate::kernel_lock::active() {
        let running = CPU_TASK[cpu].load(Ordering::Acquire);
        if running == NO_TASK {
            return;
        }
        running
    } else {
        scheduler.current
    };
    if slot >= scheduler.tasks.len() || scheduler.tasks[slot].state == TaskState::Empty {
        return;
    }
    let leader = scheduler.leader_slot(slot);
    let task = &mut scheduler.tasks[leader];
    if user {
        task.cpu_user_ns += delta;
    } else {
        task.cpu_system_ns += delta;
    }
}

/// User and kernel CPU time of the running process, in nanoseconds.
/// How many times the calling thread has been switched in.
pub fn current_switches() -> u64 {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks[scheduler.current].switches
}

pub fn current_cpu_time() -> (u64, u64) {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    let leader = scheduler.leader_slot(scheduler.current);
    let task = &scheduler.tasks[leader];
    (task.cpu_user_ns, task.cpu_system_ns)
}

pub fn on_timer_tick() {
    if PREEMPTION_ENABLED.load(Ordering::Acquire) == 0 {
        return;
    }
    PREEMPT_TICKS.fetch_add(1, Ordering::AcqRel);
    yield_now();
}

pub fn preemption_ticks() -> u32 {
    PREEMPT_TICKS.load(Ordering::Acquire)
}

pub fn preemption_work() -> (u32, u32) {
    (
        PREEMPT_A_WORK.load(Ordering::Acquire),
        PREEMPT_B_WORK.load(Ordering::Acquire),
    )
}

pub fn preemption_fpu_isolation() -> bool {
    PREEMPT_FPU_A_VALID.load(Ordering::Acquire) == 1
        && PREEMPT_FPU_B_VALID.load(Ordering::Acquire) == 1
}

#[cfg(feature = "boot-test")]
fn build_spin_probe(iterations: u32, exit_code: u32) -> [u8; 25] {
    let mut code = [0u8; 25];
    code[0] = 0x31;
    code[1] = 0xc9;
    code[2] = 0xba;
    code[3..7].copy_from_slice(&iterations.to_le_bytes());
    code[7] = 0xff;
    code[8] = 0xc1;
    code[9] = 0x39;
    code[10] = 0xd1;
    code[11] = 0x7c;
    code[12] = 0xfa;
    code[13] = 0xb8;
    code[18] = 0xbf;
    code[19..23].copy_from_slice(&exit_code.to_le_bytes());
    code[23] = 0xcd;
    code[24] = 0x80;
    code
}

extern "C" fn user_task_trampoline() -> ! {
    let task = {
        // The entry stub turned interrupts on; off while reading the table.
        let _off = arch::InterruptsOff::new();
        let scheduler = table_ref();
        scheduler.tasks[scheduler.current]
    };
    let exit_code = arch::user::run_scheduled_task(
        task.user_entry,
        task.user_stack,
        task.user_start,
        task.user_end,
    );
    finish_user_task(exit_code)
}

#[derive(Clone, Copy)]
#[cfg(feature = "boot-test")]
pub struct ConcurrentUserResult {
    pub exit_a: u64,
    pub exit_b: u64,
    pub switches: u64,
    pub reaped: usize,
    pub verified: bool,
}

#[cfg(feature = "boot-test")]
fn failed_concurrent_user_result() -> ConcurrentUserResult {
    ConcurrentUserResult {
        exit_a: 0,
        exit_b: 0,
        switches: 0,
        reaped: 0,
        verified: false,
    }
}

#[cfg(feature = "boot-test")]
pub fn concurrent_user_self_test(
    state: &crate::arch::paging::PagingState,
    frames: &mut crate::memory::FrameAllocator,
) -> ConcurrentUserResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let program_a = build_spin_probe(150_000_000, 77);
    let program_b = build_spin_probe(100_000_000, 88);
    let Some(mapping_a) = crate::arch::paging::map_probe_code(state, frames, &program_a) else {
        return failed_concurrent_user_result();
    };
    let Some(mapping_b) = crate::arch::paging::map_probe_code(state, frames, &program_b) else {
        return failed_concurrent_user_result();
    };
    if !mapping_a.verified || !mapping_b.verified {
        return failed_concurrent_user_result();
    }
    let user_end_a = mapping_a.entry + 3 * 4096;
    let user_end_b = mapping_b.entry + 3 * 4096;
    let Some((_, slot_a)) = spawn_user(
        mapping_a.entry,
        mapping_a.stack_top,
        mapping_a.entry,
        user_end_a,
    ) else {
        return failed_concurrent_user_result();
    };
    let Some((_, slot_b)) = spawn_user(
        mapping_b.entry,
        mapping_b.stack_top,
        mapping_b.entry,
        user_end_b,
    ) else {
        return failed_concurrent_user_result();
    };
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_concurrent_user_result();
    }
    while USER_TASK_EXIT[slot_a].load(Ordering::Acquire) == u64::MAX
        || USER_TASK_EXIT[slot_b].load(Ordering::Acquire) == u64::MAX
    {
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    }
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let switches = stats().context_switches;
    let exit_a = USER_TASK_EXIT[slot_a].load(Ordering::Acquire);
    let exit_b = USER_TASK_EXIT[slot_b].load(Ordering::Acquire);
    let reaped = reap();
    let after_reap = stats();
    let probe_reap_a = crate::arch::paging::destroy_user_probe(state, frames, &mapping_a);
    let probe_reap_b = crate::arch::paging::destroy_user_probe(state, frames, &mapping_b);
    ConcurrentUserResult {
        exit_a,
        exit_b,
        switches,
        reaped,
        verified: exit_a == 77
            && exit_b == 88
            && switches >= 4
            && reaped == 2
            && after_reap.tasks == 1
            && probe_reap_a.verified
            && probe_reap_b.verified,
    }
}

#[cfg(feature = "boot-test")]
pub struct TaskExhaustionResult {
    pub spawned_before_full: usize,
    /// Unelevated programs started before their cap said no.
    pub unprivileged: usize,
    /// Slots still free once user programs could take no more.
    pub reserve: usize,
    pub exhausted_cleanly: bool,
    pub reaped: usize,
    pub recovered: bool,
    pub verified: bool,
}

#[cfg(feature = "boot-test")]
fn failed_task_exhaustion_result() -> TaskExhaustionResult {
    TaskExhaustionResult {
        spawned_before_full: 0,
        unprivileged: 0,
        reserve: 0,
        exhausted_cleanly: false,
        reaped: 0,
        recovered: false,
        verified: false,
    }
}

/// Spawns concurrent probes until *something* says no. Originally this was
/// always `spawn()`'s 64 KB-per-task kernel stack allocation from
/// `heap::HEAP` (then a fixed 1 MiB, only ~9 stacks' worth) running out well
/// before the nominal `MAX_TASKS`-slot task table itself would; now that the
/// heap is 16 MiB (`map_heap` in main.rs), the pre-sized `entries` array
/// below (already capped at `MAX_TASKS - 1`) is expected to be the binding
/// limit instead, with `spawned` landing right at that cap rather than short
/// of it. Either way, this confirms that failure is a clean `None` from
/// `spawn_process` (already the contract every existing caller relies on)
/// rather than a panic or corrupted scheduler state. Then reaps everything
/// and spawns one more probe to prove the resource is genuinely reusable
/// afterward, not merely drained-but-poisoned.
///
/// Uses `spawn_process` (backed by the global physical-frame pool) rather
/// than the lower-level `map_probe_code` (backed by the small boot-time
/// `frames` arena `main` already mostly spends on earlier self-tests) so
/// this measures the same limit a real workload would hit, not an
/// artifact of a smaller, unrelated allocator running out first.
#[cfg(feature = "boot-test")]
pub fn task_exhaustion_self_test(state: &crate::arch::paging::PagingState) -> TaskExhaustionResult {
    initialize();
    if stats().tasks != 1 {
        return failed_task_exhaustion_result();
    }
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let program = build_spin_probe(1, 42);
    let mut entries: [Option<(usize, crate::arch::paging::ProcessAddressSpace)>; MAX_TASKS - 1] =
        [None; MAX_TASKS - 1];
    let mut unprivileged = 0usize;
    let mut spawned = 0usize;
    // Unelevated programs first: they stop at their cap, elevated ones then
    // stop at the kernel's reserve.
    for unlimited in [false, true] {
        let capabilities = if unlimited {
            crate::capability::Capabilities::FULL
        } else {
            crate::capability::Capabilities::UNPRIVILEGED
        };
        while let Some(entry) = entries.get_mut(spawned) {
            let Some((_, task_slot, space)) = spawn_process_capturing(
                state,
                &program,
                "/bin/program",
                &[b"/bin/program"],
                None,
                None,
                capabilities,
            ) else {
                break;
            };
            *entry = Some((task_slot, space));
            spawned += 1;
        }
        if !unlimited {
            unprivileged = spawned;
        }
    }
    let overflow_probe = spawn_process(state, &program);
    let overflow_rejected = overflow_probe.is_none();
    if let Some((_, _, space)) = overflow_probe {
        arch::paging::destroy_process(&space);
    }
    let reserve = MAX_TASKS - stats().tasks;

    PREEMPTION_ENABLED.store(1, Ordering::Release);
    let timer_ok = arch::apic::start_timer(1000);
    if timer_ok {
        // Bounded, not an unconditional wait: this is the first time the
        // task table has ever been driven to 100% occupancy (every other
        // self-test leaves headroom), so if round-robin scheduling has a
        // latent bug specific to that edge case, this must fail cleanly
        // rather than hang the whole boot-test run forever.
        let deadline = crate::time::monotonic_nanoseconds().saturating_add(5_000_000_000);
        while crate::time::monotonic_nanoseconds() < deadline
            && entries.iter().flatten().any(|(task_slot, _)| {
                USER_TASK_EXIT[*task_slot].load(Ordering::Acquire) == u64::MAX
            })
        {
            // SAFETY: interrupts wake the halt; nothing is held.
            unsafe {
                asm!("sti; hlt", options(nomem, nostack));
            }
        }
    }
    let all_exited = timer_ok
        && entries
            .iter()
            .flatten()
            .all(|(task_slot, _)| USER_TASK_EXIT[*task_slot].load(Ordering::Acquire) == 42);
    let reaped = reap();
    for (_, space) in entries.iter().flatten() {
        arch::paging::destroy_process(space);
    }

    let recovered = if timer_ok {
        // Every previous probe has already exited and been reaped by this
        // point - nothing else can be racing to write these slots - so it's
        // safe to reset them here, before spawning, rather than after
        // (spawning first and resetting after would race a fast probe that
        // finishes and records its real exit code before the reset lands,
        // permanently erasing it and hanging the wait loop below).
        for slot in USER_TASK_EXIT.iter() {
            slot.store(u64::MAX, Ordering::Release);
        }
        let recovery_program = build_spin_probe(1, 43);
        let recovery = spawn_process(state, &recovery_program);
        let ok = if let Some((_, task_slot, _)) = recovery {
            let deadline = crate::time::monotonic_nanoseconds().saturating_add(5_000_000_000);
            while crate::time::monotonic_nanoseconds() < deadline
                && USER_TASK_EXIT[task_slot].load(Ordering::Acquire) == u64::MAX
            {
                // SAFETY: interrupts wake the halt; nothing is held.
                unsafe {
                    asm!("sti; hlt", options(nomem, nostack));
                }
            }
            USER_TASK_EXIT[task_slot].load(Ordering::Acquire) == 43
        } else {
            false
        };
        let _ = reap();
        if let Some((_, _, space)) = recovery {
            arch::paging::destroy_process(&space);
        }
        ok
    } else {
        false
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);

    let after = stats();
    TaskExhaustionResult {
        spawned_before_full: spawned,
        unprivileged,
        reserve,
        // Inclusive of `MAX_TASKS - 1` (the `entries` array's own size, and
        // now the expected outcome with a 16 MiB heap - see the doc comment)
        // rather than requiring it be strictly short of that cap: whichever
        // resource is scarcest is allowed to be the task table itself now,
        // not necessarily the kernel stack heap.
        exhausted_cleanly: (1..=MAX_TASKS - 1).contains(&spawned) && overflow_rejected,
        reaped,
        recovered,
        verified: (1..=MAX_TASKS - 1).contains(&spawned)
            && unprivileged == UNPRIVILEGED_TASKS
            && reserve == KERNEL_RESERVE
            && overflow_rejected
            && all_exited
            && reaped == spawned
            && recovered
            && after.tasks == 1,
    }
}

/// Machine code for the growable-stack self-test: walks a pointer down
/// `pages` pages below `rsp` one page at a time (writing a marker at each),
/// which is exactly the "touch every guard page in order" pattern real
/// compiler-generated stack probes use - a single jump straight past
/// several unmapped guard pages is refused as a real overflow, by design,
/// so the probe must not do that either. Then exits with `exit_code`.
#[cfg(feature = "boot-test")]
fn stack_growth_probe(pages: u32, exit_code: u32) -> [u8; 36] {
    let exit_bytes = exit_code.to_le_bytes();
    [
        0x48,
        0x89,
        0xe0, // mov rax, rsp
        0xb9,
        pages.to_le_bytes()[0],
        pages.to_le_bytes()[1],
        pages.to_le_bytes()[2],
        pages.to_le_bytes()[3], // mov ecx, pages
        // loop_start:
        0x48,
        0x2d,
        0x00,
        0x10,
        0x00,
        0x00, // sub rax, 4096
        0xc7,
        0x00,
        0xcc,
        0xcc,
        0xcc,
        0xcc, // mov dword ptr [rax], 0xcccccccc
        0xff,
        0xc9, // dec ecx
        0x75,
        0xf0, // jnz loop_start
        0xb8,
        0x00,
        0x00,
        0x00,
        0x00, // mov eax, 0 (SYS_EXIT)
        0xbf,
        exit_bytes[0],
        exit_bytes[1],
        exit_bytes[2],
        exit_bytes[3], // mov edi, exit_code
        0xcd,
        0x80, // int 0x80
    ]
}

/// Runs one `stack_growth_probe` process to completion and returns its exit
/// code (or `None` if it never spawned).
#[cfg(feature = "boot-test")]
fn run_stack_growth_probe(
    state: &crate::arch::paging::PagingState,
    pages: u32,
    exit_code: u32,
) -> Option<(u64, usize)> {
    let code = stack_growth_probe(pages, exit_code);
    let (id, slot, _) = spawn_process(state, &code)?;
    // reap() never resets a freed slot's USER_TASK_EXIT entry, so a reused
    // slot (the common case here - this is the only task running) would
    // otherwise still show the *previous* occupant's exit code and this
    // loop would return instantly without this process having run at all.
    USER_TASK_EXIT[slot].store(u64::MAX, Ordering::Release);
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return None;
    }
    let exit = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let _ = id;
    Some((exit, slot))
}

#[derive(Clone, Copy)]
#[cfg(feature = "boot-test")]
pub struct StackGrowthSelfTestResult {
    pub grown_exit: u64,
    pub grown_pages: usize,
    pub overflow_exit: u64,
    pub verified: bool,
}

/// Proves growable user stacks two ways: a process that walks 40 pages below
/// its initial 16 KiB stack (well past it, comfortably inside the 256 KiB
/// growth budget) runs to completion and really did get fresh physical
/// pages mapped for each one it touched - and a second process that tries
/// to walk past the growth budget entirely does NOT get a clean exit,
/// proving growth is bounded, not silently unlimited.
#[cfg(feature = "boot-test")]
pub fn stack_growth_self_test(
    state: &crate::arch::paging::PagingState,
) -> StackGrowthSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let mut result = StackGrowthSelfTestResult {
        grown_exit: 0,
        grown_pages: 0,
        overflow_exit: 0,
        verified: false,
    };
    let Some((grown_exit, grown_slot)) = run_stack_growth_probe(state, 40, 33) else {
        return result;
    };
    result.grown_exit = grown_exit;
    let grown_space = table_ref().tasks[grown_slot].process_space;
    let Some(grown_space) = grown_space else {
        return result;
    };
    result.grown_pages = (0..64)
        .filter(|depth| grown_space.stack_grown_frame(*depth) != 0)
        .count();
    let _ = reap();
    let Some((overflow_exit, _)) = run_stack_growth_probe(
        state,
        arch::paging::PROCESS_STACK_MAX_GROWTH_PAGES as u32 + 20,
        33,
    ) else {
        return result;
    };
    result.overflow_exit = overflow_exit;
    let _ = reap();
    // The walk starts at `rsp` (near the top of the last already-mapped
    // page) and subtracts a page at a time, so its first 3 steps still land
    // inside the existing 4-page/16 KiB block - only steps 4..40 (37 of
    // them) actually cross into new, previously-unmapped territory.
    result.verified = result.grown_exit == 33
        && result.grown_pages == 37
        && result.overflow_exit != 33
        && result.overflow_exit != u64::MAX;
    result
}

fn slot_for_id(id: u64) -> Option<usize> {
    let _off = arch::InterruptsOff::new();
    let scheduler = table_ref();
    scheduler.tasks.iter().position(|task| task.id == id)
}

fn fork_probe() -> [u8; 52] {
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x14, // je child_path (+20)
        0xc7, 0x44, 0x24, 0xf8, 0xaa, 0xaa, 0xaa, 0xaa, // mov dword ptr [rsp-8], 0xaaaaaaaa
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x0b, 0x00, 0x00, 0x00, // mov edi, 11
        0xcd, 0x80, // int 0x80
        // child_path:
        0xc7, 0x44, 0x24, 0xf8, 0xbb, 0xbb, 0xbb, 0xbb, // mov dword ptr [rsp-8], 0xbbbbbbbb
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x16, 0x00, 0x00, 0x00, // mov edi, 22
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct ForkSelfTestResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub parent_stack_value: u32,
    pub child_stack_value: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_fork_result() -> ForkSelfTestResult {
    ForkSelfTestResult {
        parent_exit: 0,
        child_exit: 0,
        parent_stack_value: 0,
        child_stack_value: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn fork_self_test(state: &crate::arch::paging::PagingState) -> ForkSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = fork_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_fork_result();
    };
    if !parent_space.verified || !parent_space.owns_code {
        return failed_fork_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_fork_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_fork_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let child_space = table_ref().tasks[child_slot].process_space;
    let Some(child_space) = child_space else {
        return failed_fork_result();
    };
    const STACK_PROBE_OFFSET: u64 = crate::arch::paging::PROCESS_STACK_BYTES - 24;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let parent_value = unsafe {
        core::ptr::read_volatile(
            (parent_space.stack_physical + STACK_PROBE_OFFSET) as usize as *const u32,
        )
    };
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let child_value = unsafe {
        core::ptr::read_volatile(
            (child_space.stack_physical + STACK_PROBE_OFFSET) as usize as *const u32,
        )
    };
    let parent_code = parent_space.code_frame(0);
    let child_code = child_space.code_frame(0);
    let shared_refcount_before_reap = arch::paging::code_page_refcount(parent_code);
    let reaped = reap();
    let shared_refcount_after_reap = arch::paging::code_page_refcount(parent_code);
    let after = stats();
    ForkSelfTestResult {
        parent_exit,
        child_exit,
        parent_stack_value: parent_value,
        child_stack_value: child_value,
        reaped,
        verified: parent_exit == 11
            && child_exit == 22
            && parent_value == 0xaaaa_aaaa
            && child_value == 0xbbbb_bbbb
            && parent_space.owns_code
            && !child_space.owns_code
            && parent_code == child_code
            && parent_space.root_physical != child_space.root_physical
            // proves the shared code page is genuinely refcounted (2 while
            // both address spaces are still alive, 0 -- actually freed --
            // once both have been reaped), not just aliased with no bookkeeping.
            && shared_refcount_before_reap == 2
            && shared_refcount_after_reap == 0
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_fork_exec_probe() -> [u8; 116] {
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x14, // je child_path (+20)
        0xc7, 0x44, 0x24, 0xf8, 0xaa, 0xaa, 0xaa, 0xaa, // mov dword ptr [rsp-8], 0xaaaaaaaa
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x0b, 0x00, 0x00, 0x00, // mov edi, 11
        0xcd, 0x80, // int 0x80
        // child_path: grow this child's own heap by 1 page BEFORE execve()'ing,
        // to later prove execve() resets heap state instead of carrying it over
        0xb8, 0x08, 0x00, 0x00, 0x00, // mov eax, 8 (SYS_SBRK)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0xcd, 0x80, // int 0x80 (result ignored)
        // pack the 32-byte exec target program into rsi/rdx/r10/r8, then execve() it
        0x48, 0xbe, 0xb8, 0x08, 0x00, 0x00, 0x00, 0xbf, 0x01, 0x00, // movabs rsi, imm64
        0x48, 0xba, 0x00, 0x00, 0xcd, 0x80, 0xc7, 0x44, 0x24, 0xf8, // movabs rdx, imm64
        0x49, 0xba, 0xcc, 0xcc, 0xcc, 0xcc, 0xb8, 0x00, 0x00, 0x00, // movabs r10, imm64
        0x49, 0xb8, 0x00, 0xbf, 0x21, 0x00, 0x00, 0x00, 0xcd, 0x80, // movabs r8, imm64
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax, 3 (SYS_EXECVE)
        0xbf, 0x20, 0x00, 0x00, 0x00, // mov edi, 32 (program length)
        0xcd, 0x80, // int 0x80
        // only reached if execve() failed and control fell back to the old code
        0xc7, 0x44, 0x24, 0xf8, 0xbb, 0xbb, 0xbb, 0xbb, // mov dword ptr [rsp-8], 0xbbbbbbbb
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x16, 0x00, 0x00, 0x00, // mov edi, 22
        0xcd, 0x80, // int 0x80
    ]
}

// The exec target program packed into rsi/rdx/r10/r8 above, spelled out for
// reference (32 bytes): grow the (freshly exec'd, should-be-empty) heap by
// one more page, write a marker to the stack, exit(33).
//   mov eax, 8; mov edi, 1; int 0x80
//   mov dword ptr [rsp-8], 0xcccccccc
//   mov eax, 0; mov edi, 33; int 0x80

#[derive(Clone, Copy)]
pub struct ExecSelfTestResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub parent_stack_value: u32,
    pub child_stack_value: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_exec_result() -> ExecSelfTestResult {
    ExecSelfTestResult {
        parent_exit: 0,
        child_exit: 0,
        parent_stack_value: 0,
        child_stack_value: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn exec_self_test(state: &crate::arch::paging::PagingState) -> ExecSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_exec_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_exec_result();
    };
    if !parent_space.verified {
        return failed_exec_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_exec_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_exec_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let child_space = table_ref().tasks[child_slot].process_space;
    let Some(child_space) = child_space else {
        return failed_exec_result();
    };
    const STACK_PROBE_OFFSET: u64 = crate::arch::paging::PROCESS_STACK_BYTES - 24;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let parent_value = unsafe {
        core::ptr::read_volatile(
            (parent_space.stack_physical + STACK_PROBE_OFFSET) as usize as *const u32,
        )
    };
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let child_value = unsafe {
        core::ptr::read_volatile(
            (child_space.stack_physical + STACK_PROBE_OFFSET) as usize as *const u32,
        )
    };
    // The child's own execve() already released its reference to the
    // originally-shared page before either task was reaped, so the shared
    // page should show only the parent's reference here, and the child's
    // freshly exec'd page should show exactly its own.
    let parent_code = parent_space.code_frame(0);
    let child_code = child_space.code_frame(0);
    let shared_refcount_before_reap = arch::paging::code_page_refcount(parent_code);
    let exec_refcount_before_reap = arch::paging::code_page_refcount(child_code);
    let reaped = reap();
    let shared_refcount_after_reap = arch::paging::code_page_refcount(parent_code);
    let exec_refcount_after_reap = arch::paging::code_page_refcount(child_code);
    let after = stats();
    ExecSelfTestResult {
        parent_exit,
        child_exit,
        parent_stack_value: parent_value,
        child_stack_value: child_value,
        reaped,
        verified: parent_exit == 11
            && child_exit == 33
            && parent_value == 0xaaaa_aaaa
            && child_value == 0xcccc_cccc
            && child_code != parent_code
            // the child grew its heap by 1 page before execve(), and the
            // post-exec program grew it by 1 page again -- heap_mapped==1
            // (not 2) proves execve() actually reset the old heap instead
            // of letting the new program silently inherit it
            && child_space.heap_mapped == 1
            && shared_refcount_before_reap == 1
            && exec_refcount_before_reap == 1
            && shared_refcount_after_reap == 0
            && exec_refcount_after_reap == 0
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_fork_chain_probe() -> [u8; 60] {
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK) -- A forks B
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x0c, // je b_path (+12)
        // A (grandparent):
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0xcd, 0x80, // int 0x80
        // b_path:
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK) -- B forks C
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x0c, // je c_path (+12)
        // B (parent, child of A):
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x02, 0x00, 0x00, 0x00, // mov edi, 2
        0xcd, 0x80, // int 0x80
        // c_path: C (grandchild of A):
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi, 3
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct ForkChainSelfTestResult {
    pub exit_a: u64,
    pub exit_b: u64,
    pub exit_c: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_fork_chain_result() -> ForkChainSelfTestResult {
    ForkChainSelfTestResult {
        exit_a: 0,
        exit_b: 0,
        exit_c: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn fork_chain_self_test(state: &crate::arch::paging::PagingState) -> ForkChainSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_chain_probe();
    let Some((a_id, a_slot, a_space)) = spawn_process(state, &code) else {
        return failed_fork_chain_result();
    };
    if !a_space.verified {
        return failed_fork_chain_result();
    }
    // fork() ids come from one global monotonic counter regardless of which
    // task calls it, so this 3-task chain is fully deterministic: A is
    // whatever spawn_process handed out, B is A's fork (the first fork call
    // anywhere in this test), C is B's fork (the second).
    let b_id = a_id + 1;
    let c_id = a_id + 2;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_fork_chain_result();
    }
    // A, B and C are independent tasks: A can exit before B has even started
    // running, let alone forked C, so waiting for A's exit first and only
    // then looking up B/C's slots would race. Poll for A's exit and B's
    // existence together, then for B's exit and C's existence together.
    let (exit_a, b_slot) = loop {
        let a_value = USER_TASK_EXIT[a_slot].load(Ordering::Acquire);
        let a_done = (a_value != u64::MAX).then_some(a_value);
        let b_slot = slot_for_id(b_id);
        if let (Some(exit_a), Some(b_slot)) = (a_done, b_slot) {
            break (exit_a, b_slot);
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let (exit_b, c_slot) = loop {
        let b_value = USER_TASK_EXIT[b_slot].load(Ordering::Acquire);
        let b_done = (b_value != u64::MAX).then_some(b_value);
        let c_slot = slot_for_id(c_id);
        if let (Some(exit_b), Some(c_slot)) = (b_done, c_slot) {
            break (exit_b, c_slot);
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let exit_c = loop {
        let value = USER_TASK_EXIT[c_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let b_space = table_ref().tasks[b_slot].process_space;
    let c_space = table_ref().tasks[c_slot].process_space;
    let (Some(b_space), Some(c_space)) = (b_space, c_space) else {
        return failed_fork_chain_result();
    };
    // Every generation shares the exact same original code page (none of
    // them execve()), so the refcount should read 3 while all three are
    // still alive but unreaped -- proving fork()'s refcounting chains
    // correctly through a grandchild, not just a single parent/child pair.
    let codes = [
        a_space.code_frame(0),
        b_space.code_frame(0),
        c_space.code_frame(0),
    ];
    let shared_refcount_before_reap = arch::paging::code_page_refcount(codes[0]);
    let reaped = reap();
    let shared_refcount_after_reap = arch::paging::code_page_refcount(codes[0]);
    let after = stats();
    ForkChainSelfTestResult {
        exit_a,
        exit_b,
        exit_c,
        reaped,
        verified: exit_a == 1
            && exit_b == 2
            && exit_c == 3
            && codes[0] == codes[1]
            && codes[1] == codes[2]
            && a_space.root_physical != b_space.root_physical
            && b_space.root_physical != c_space.root_physical
            && a_space.root_physical != c_space.root_physical
            && shared_refcount_before_reap == 3
            && shared_refcount_after_reap == 0
            && reaped == 3
            && after.tasks == 1,
    }
}

fn build_fork_wait_probe() -> [u8; 54] {
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x16, // je child_path (+22)
        // parent path: eax = child task id from fork()
        0x89, 0xc7, // mov edi, eax  (wait4 arg0 = child pid)
        0xb8, 0x04, 0x00, 0x00, 0x00, // mov eax, 4 (SYS_WAIT4)
        0xcd, 0x80, // int 0x80  -> eax = child's real exit status
        0x89, 0xc7, // mov edi, eax
        0x89, 0x7c, 0x24, 0xf8, // mov dword ptr [rsp-8], edi
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80 (parent exits with the child's own status)
        // child_path:
        0xc7, 0x44, 0x24, 0xf8, 0xdd, 0xdd, 0xdd, 0xdd, // mov dword ptr [rsp-8], 0xdddddddd
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x2c, 0x00, 0x00, 0x00, // mov edi, 44
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct WaitSelfTestResult {
    pub parent_exit: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_wait_result() -> WaitSelfTestResult {
    WaitSelfTestResult {
        parent_exit: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn wait_self_test(state: &crate::arch::paging::PagingState) -> WaitSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_wait_probe();
    let Some((_parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_wait_result();
    };
    if !parent_space.verified {
        return failed_wait_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_wait_result();
    }
    // The parent's own code blocks in a real SYS_WAIT4 syscall until the child
    // exits, then re-exits with the child's own status (0x2C == 44) copied
    // straight through -- a value that appears nowhere in the parent's own
    // bytes, only the child's, so this can only be 44 if wait4() genuinely
    // forwarded the real child exit status. The kernel also reaps the child
    // synchronously inside that same wait4() call, before the parent's own
    // exit is even visible here.
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    WaitSelfTestResult {
        parent_exit,
        reaped,
        verified: parent_exit == 44 && reaped == 1 && after.tasks == 1,
    }
}

fn build_fork_kill_probe() -> [u8; 65] {
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x21, // je child_path (+33)
        // parent path: eax = child task id from fork()
        0x89, 0xc3, // mov ebx, eax  (keep child pid safe across syscalls)
        0x89, 0xdf, // mov edi, ebx  (kill arg0 = child pid)
        0xb8, 0x05, 0x00, 0x00, 0x00, // mov eax, 5 (SYS_KILL)
        0xcd, 0x80, // int 0x80 (result ignored)
        0x89, 0xdf, // mov edi, ebx  (wait4 arg0 = child pid)
        0xb8, 0x04, 0x00, 0x00, 0x00, // mov eax, 4 (SYS_WAIT4)
        0xcd, 0x80, // int 0x80 -> eax = child's real status (the kill's
        // synthetic 137, if the child genuinely never got to run)
        0x89, 0xc7, // mov edi, eax
        0x89, 0x7c, 0x24, 0xf8, // mov dword ptr [rsp-8], edi
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
        // child_path: should never execute if kill() genuinely prevented
        // this task from ever being scheduled
        0xc7, 0x44, 0x24, 0xf8, 0xee, 0xee, 0xee, 0xee, // mov dword ptr [rsp-8], 0xeeeeeeee
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0
        0xbf, 0x63, 0x00, 0x00, 0x00, // mov edi, 99
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct KillSelfTestResult {
    pub parent_exit: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_kill_result() -> KillSelfTestResult {
    KillSelfTestResult {
        parent_exit: 0,
        reaped: 0,
        verified: false,
    }
}

/// A timer tick can land between the probe's `fork` and `kill` and let the
/// child run first (it then exits 99); that window is a few instructions, so
/// only a repeated 99 counts as a failure.
pub fn kill_self_test(state: &crate::arch::paging::PagingState) -> KillSelfTestResult {
    let mut result = kill_attempt(state);
    for _ in 0..4 {
        if result.verified || result.parent_exit != 99 {
            break;
        }
        result = kill_attempt(state);
    }
    result
}

fn kill_attempt(state: &crate::arch::paging::PagingState) -> KillSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_kill_probe();
    let Some((_parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_kill_result();
    };
    if !parent_space.verified {
        return failed_kill_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_kill_result();
    }
    // The parent forks, then immediately (before yielding even once) kills
    // the child by task id and wait4()s it. If SYS_KILL genuinely prevents
    // the child from ever being scheduled, the child's own bytes (which
    // would write 0xeeeeeeee and exit(99)) never execute, and wait4() hands
    // back the synthetic kill status (137) instead -- which the parent then
    // re-exits with, so parent_exit == 137 is only possible if the whole
    // chain worked.
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    KillSelfTestResult {
        parent_exit,
        reaped,
        verified: parent_exit == 137 && reaped == 1 && after.tasks == 1,
    }
}

fn build_getpid_probe() -> [u8; 51] {
    [
        0xb8, 0x06, 0x00, 0x00, 0x00, // mov eax, 6 (SYS_GETPID)
        0xcd, 0x80, // int 0x80
        0x89, 0x44, 0x24, 0xf8, // mov dword ptr [rsp-8], eax  (parent's own pid)
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x0c, // je child_path (+12)
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x37, 0x00, 0x00, 0x00, // mov edi, 55
        0xcd, 0x80, // int 0x80
        // child_path:
        0xb8, 0x07, 0x00, 0x00, 0x00, // mov eax, 7 (SYS_GETPPID)
        0xcd, 0x80, // int 0x80
        0x89, 0xc7, // mov edi, eax  (exit code = this child's own getppid())
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct GetPidSelfTestResult {
    pub parent_pid_value: u32,
    pub child_exit: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_getpid_result() -> GetPidSelfTestResult {
    GetPidSelfTestResult {
        parent_pid_value: 0,
        child_exit: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn getpid_self_test(state: &crate::arch::paging::PagingState) -> GetPidSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_getpid_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_getpid_result();
    };
    if !parent_space.verified {
        return failed_getpid_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_getpid_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_getpid_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // parent_exit (55) just proves the parent's own path ran to completion;
    // the real proof is parent_pid_value (what the parent's own SYS_GETPID
    // returned, read back from its stack) matching the id spawn_process
    // handed out, and child_exit (the child's own SYS_GETPPID result)
    // matching that same parent id -- two independent tasks, two syscalls,
    // cross-checked against a value the kernel alone assigned.
    const STACK_PROBE_OFFSET: u64 = crate::arch::paging::PROCESS_STACK_BYTES - 24;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let parent_pid_value = unsafe {
        core::ptr::read_volatile(
            (parent_space.stack_physical + STACK_PROBE_OFFSET) as usize as *const u32,
        )
    };
    let reaped = reap();
    let after = stats();
    GetPidSelfTestResult {
        parent_pid_value,
        child_exit,
        reaped,
        verified: parent_exit == 55
            && parent_pid_value == parent_id as u32
            && child_exit == parent_id
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_heap_probe() -> [u8; 74] {
    [
        0xb8, 0x08, 0x00, 0x00, 0x00, // mov eax, 8 (SYS_SBRK)
        0xbf, 0x02, 0x00, 0x00, 0x00, // mov edi, 2 (grow heap by 2 pages)
        0xcd, 0x80, // int 0x80 -> rax = new brk (heap end), full 64 bits
        0xc7, 0x40, 0xf8, 0xaa, 0xaa, 0xaa, 0xaa, // mov dword ptr [rax-8], 0xaaaaaaaa
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x0c, // je child_path (+12)
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x0b, 0x00, 0x00, 0x00, // mov edi, 11
        0xcd, 0x80, // int 0x80
        // child_path: re-query its own (forked, independently-copied) brk
        0xb8, 0x08, 0x00, 0x00, 0x00, // mov eax, 8 (SYS_SBRK)
        0xbf, 0x00, 0x00, 0x00, 0x00, // mov edi, 0 (query current brk, no growth)
        0xcd, 0x80, // int 0x80 -> rax = child's own current brk
        0xc7, 0x40, 0xf8, 0xbb, 0xbb, 0xbb, 0xbb, // mov dword ptr [rax-8], 0xbbbbbbbb
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x16, 0x00, 0x00, 0x00, // mov edi, 22
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct HeapSelfTestResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub parent_heap_value: u32,
    pub child_heap_value: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_heap_result() -> HeapSelfTestResult {
    HeapSelfTestResult {
        parent_exit: 0,
        child_exit: 0,
        parent_heap_value: 0,
        child_heap_value: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn heap_self_test(state: &crate::arch::paging::PagingState) -> HeapSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_heap_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_heap_result();
    };
    if !parent_space.verified {
        return failed_heap_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_heap_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_heap_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let child_space = table_ref().tasks[child_slot].process_space;
    let Some(child_space) = child_space else {
        return failed_heap_result();
    };
    // `parent_space` (from `spawn_process`, above) is a snapshot taken before
    // the parent ever ran -- its heap fields are still all zero. Re-read the
    // parent's *live* process_space now that it has actually grown its heap.
    let live_parent_space = table_ref().tasks[parent_slot].process_space;
    let Some(live_parent_space) = live_parent_space else {
        return failed_heap_result();
    };
    // The parent grows its heap by 2 real pages via SYS_SBRK, writes a marker
    // into the second one, then forks. The child re-queries its own (forked,
    // independently-copied) brk and overwrites the SAME logical slot with a
    // different marker. Reading both processes' *physical* second heap page
    // directly proves the fork copied the page rather than sharing it: the
    // parent's copy must still read 0xaaaaaaaa after the child writes
    // 0xbbbbbbbb into what is, from either program's point of view, "the
    // same address".
    const HEAP_PAGE_OFFSET: u64 = 4096 - 8;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let parent_heap_value = unsafe {
        core::ptr::read_volatile(
            (live_parent_space.heap_frame(1) + HEAP_PAGE_OFFSET) as usize as *const u32,
        )
    };
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let child_heap_value = unsafe {
        core::ptr::read_volatile(
            (child_space.heap_frame(1) + HEAP_PAGE_OFFSET) as usize as *const u32,
        )
    };
    let distinct_pages = live_parent_space.heap_frame(1) != child_space.heap_frame(1);
    let reaped = reap();
    let after = stats();
    HeapSelfTestResult {
        parent_exit,
        child_exit,
        parent_heap_value,
        child_heap_value,
        reaped,
        verified: parent_exit == 11
            && child_exit == 22
            && parent_heap_value == 0xaaaa_aaaa
            && child_heap_value == 0xbbbb_bbbb
            && distinct_pages
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_write_probe() -> [u8; 54] {
    // Packs the ASCII string "AEROS_SYS_WRITE_OK" (18 bytes, padded with
    // trailing zeros to fill out the last register) into rsi/rdx/r10 and
    // writes it straight to the console via SYS_WRITE, then exits(1). The
    // literal string is grepped for directly in the serial log by
    // tools/test.ps1 -- independent, external proof that user-mode code
    // produced real output through the syscall, not just an exit code.
    [
        0x48, 0xbe, 0x41, 0x45, 0x52, 0x4f, 0x53, 0x5f, 0x53, 0x59, // movabs rsi, imm64
        0x48, 0xba, 0x53, 0x5f, 0x57, 0x52, 0x49, 0x54, 0x45, 0x5f, // movabs rdx, imm64
        0x49, 0xba, 0x4f, 0x4b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // movabs r10, imm64
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9 (SYS_WRITE)
        0xbf, 0x12, 0x00, 0x00, 0x00, // mov edi, 18 (length)
        0xcd, 0x80, // int 0x80
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct WriteSelfTestResult {
    pub exit_code: u64,
    pub verified: bool,
}

pub fn write_syscall_self_test(state: &crate::arch::paging::PagingState) -> WriteSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_write_probe();
    let Some((_id, slot, space)) = spawn_process(state, &code) else {
        return WriteSelfTestResult {
            exit_code: 0,
            verified: false,
        };
    };
    if !space.verified {
        return WriteSelfTestResult {
            exit_code: 0,
            verified: false,
        };
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return WriteSelfTestResult {
            exit_code: 0,
            verified: false,
        };
    }
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    WriteSelfTestResult {
        exit_code,
        verified: exit_code == 1 && reaped == 1 && after.tasks == 1,
    }
}

fn build_getrandom_probe() -> [u8; 36] {
    [
        0xb8, 0x0a, 0x00, 0x00, 0x00, // mov eax, 10 (SYS_GETRANDOM)
        0xcd, 0x80, // int 0x80 -> rax = random value #1
        0x48, 0x89, 0x44, 0x24, 0xf8, // mov qword ptr [rsp-8], rax
        0xb8, 0x0a, 0x00, 0x00, 0x00, // mov eax, 10 (SYS_GETRANDOM)
        0xcd, 0x80, // int 0x80 -> rax = random value #2
        0x48, 0x89, 0x44, 0x24, 0xf0, // mov qword ptr [rsp-16], rax
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct GetRandomSelfTestResult {
    pub exit_code: u64,
    pub value_a: u64,
    pub value_b: u64,
    pub verified: bool,
}

fn failed_getrandom_result() -> GetRandomSelfTestResult {
    GetRandomSelfTestResult {
        exit_code: 0,
        value_a: 0,
        value_b: 0,
        verified: false,
    }
}

pub fn getrandom_self_test(state: &crate::arch::paging::PagingState) -> GetRandomSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_getrandom_probe();
    let Some((_id, slot, space)) = spawn_process(state, &code) else {
        return failed_getrandom_result();
    };
    if !space.verified {
        return failed_getrandom_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_getrandom_result();
    }
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // Two back-to-back SYS_GETRANDOM calls, both stored to the stack and read
    // back from known physical offsets (same [rsp-8]/[rsp-16] convention used
    // throughout this test suite). Neither being zero and the two genuinely
    // differing is a simple, real proof this reaches the actual entropy
    // subsystem rather than a stub returning a fixed value.
    const VALUE_A_OFFSET: u64 = crate::arch::paging::PROCESS_STACK_BYTES - 24;
    const VALUE_B_OFFSET: u64 = crate::arch::paging::PROCESS_STACK_BYTES - 32;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let value_a = unsafe {
        core::ptr::read_volatile((space.stack_physical + VALUE_A_OFFSET) as usize as *const u64)
    };
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let value_b = unsafe {
        core::ptr::read_volatile((space.stack_physical + VALUE_B_OFFSET) as usize as *const u64)
    };
    let reaped = reap();
    let after = stats();
    GetRandomSelfTestResult {
        exit_code,
        value_a,
        value_b,
        verified: exit_code == 1
            && value_a != 0
            && value_b != 0
            && value_a != value_b
            && reaped == 1
            && after.tasks == 1,
    }
}

fn build_close_then_write_probe() -> [u8; 40] {
    // Real Linux ABI, via the raw `syscall` instruction (not the bootstrap
    // ABI's `int 0x80`) -- both entry paths are simultaneously available to
    // any ring3 code on this kernel, regardless of which scheduler task it
    // is. close(1) (LINUX_CLOSE=3), then write(1, NULL, 1) (LINUX_WRITE=1),
    // which should fail with -EBADF now that fd 1 is closed, since the
    // buffer is never even read once the fd lookup itself fails.
    [
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax, 3 (LINUX_CLOSE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x0f, 0x05, // syscall
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (LINUX_WRITE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x31, 0xf6, // xor esi, esi
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1
        0x0f, 0x05, // syscall
        0x89, 0xc7, // mov edi, eax (exit code = write()'s return value)
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT, bootstrap ABI)
        0xcd, 0x80, // int 0x80
    ]
}

fn build_write_only_probe() -> [u8; 33] {
    // A completely independent process that never touches fd 1 -- if the
    // Linux-ABI fd table were still a global singleton, running this AFTER
    // build_close_then_write_probe() above would see fd 1 already closed
    // and fail exactly the same way. With per-task fd tables, this process
    // has its own fresh fd 1 and write(1, &self, 1) should succeed (return
    // 1), regardless of what any earlier task did to ITS OWN fd 1.
    [
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (LINUX_WRITE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x48, 0x8d, 0x35, 0x00, 0x00, 0x00, 0x00, // lea rsi, [rip+0] (any readable byte)
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1
        0x0f, 0x05, // syscall
        0x89, 0xc7, // mov edi, eax (exit code = write()'s return value)
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct LinuxFdIsolationResult {
    pub exit_a: u64,
    pub exit_b: u64,
    pub verified: bool,
}

fn failed_linux_fd_isolation_result() -> LinuxFdIsolationResult {
    LinuxFdIsolationResult {
        exit_a: 0,
        exit_b: 0,
        verified: false,
    }
}

pub fn linux_fd_isolation_self_test(
    state: &crate::arch::paging::PagingState,
) -> LinuxFdIsolationResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code_a = build_close_then_write_probe();
    let Some((_a_id, a_slot, a_space)) = spawn_process(state, &code_a) else {
        return failed_linux_fd_isolation_result();
    };
    if !a_space.verified {
        return failed_linux_fd_isolation_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_fd_isolation_result();
    }
    let exit_a = loop {
        let value = USER_TASK_EXIT[a_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    if reap() != 1 {
        return failed_linux_fd_isolation_result();
    }
    // USER_TASK_EXIT is indexed by scheduler slot, not by task identity, and
    // reap() never clears it -- B is very likely to reuse A's just-freed
    // slot, so without this reset B's own wait loop below would read A's
    // stale exit code immediately, before B ever runs at all.
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    // Process A has fully exited and been reaped before B is even spawned,
    // so any ordering-dependent scheduling can't be blamed for the result --
    // this is purely about whether B's Linux-ABI fd table starts fresh.
    let code_b = build_write_only_probe();
    let Some((_b_id, b_slot, b_space)) = spawn_process(state, &code_b) else {
        return failed_linux_fd_isolation_result();
    };
    if !b_space.verified {
        return failed_linux_fd_isolation_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_fd_isolation_result();
    }
    let exit_b = loop {
        let value = USER_TASK_EXIT[b_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    LinuxFdIsolationResult {
        exit_a,
        exit_b,
        // -EBADF (9) truncated through `mov edi, eax` (32-bit) then
        // zero-extended into the 64-bit exit code.
        verified: exit_a == 0xffff_fff7 && exit_b == 1 && reaped == 1 && after.tasks == 1,
    }
}

fn build_fork_fd_probe() -> [u8; 85] {
    // fork(), then: parent writes to fd 1 (should succeed, return 1); child
    // closes ITS OWN fd 1 and then tries to write to it (should fail with
    // -EBADF). If fork() shared the Linux-ABI fd table instead of copying
    // it, the child's close() would also close the parent's fd 1.
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x21, // je child_path (+33)
        // parent path:
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (LINUX_WRITE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x48, 0x8d, 0x35, 0x00, 0x00, 0x00, 0x00, // lea rsi, [rip+0]
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1
        0x0f, 0x05, // syscall
        0x89, 0xc7, // mov edi, eax
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
        // child_path:
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax, 3 (LINUX_CLOSE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x0f, 0x05, // syscall
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (LINUX_WRITE)
        0xbf, 0x01, 0x00, 0x00, 0x00, // mov edi, 1
        0x31, 0xf6, // xor esi, esi
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1
        0x0f, 0x05, // syscall
        0x89, 0xc7, // mov edi, eax
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct LinuxForkFdResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_linux_fork_fd_result() -> LinuxForkFdResult {
    LinuxForkFdResult {
        parent_exit: 0,
        child_exit: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn linux_fork_fd_self_test(state: &crate::arch::paging::PagingState) -> LinuxForkFdResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_fd_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_linux_fork_fd_result();
    };
    if !parent_space.verified {
        return failed_linux_fork_fd_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_fork_fd_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_fork_fd_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    LinuxForkFdResult {
        parent_exit,
        child_exit,
        reaped,
        verified: parent_exit == 1 && child_exit == 0xffff_fff7 && reaped == 2 && after.tasks == 1,
    }
}

fn build_fork_brk_probe() -> [u8; 108] {
    // fork(), then both parent and child independently query their current
    // brk via the REAL Linux syscall (LINUX_BRK=12, request=0), grow it by
    // exactly one page, and write a distinct marker into the new page --
    // proving real syscall-convention brk() now works against the per-
    // process heap built earlier this session, with fork() giving each
    // side its own independent copy (not a shared page).
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x74, 0x30, // je child_path (+48)
        // parent path:
        0xb8, 0x0c, 0x00, 0x00, 0x00, // mov eax, 12 (LINUX_BRK)
        0x31, 0xff, // xor edi, edi (request=0, query)
        0x0f, 0x05, // syscall -> rax = current brk
        0x49, 0x89, 0xc4, // mov r12, rax
        0x49, 0x81, 0xc4, 0x00, 0x10, 0x00, 0x00, // add r12, 4096
        0xb8, 0x0c, 0x00, 0x00, 0x00, // mov eax, 12 (LINUX_BRK)
        0x4c, 0x89, 0xe7, // mov rdi, r12 (request = new target)
        0x0f, 0x05, // syscall -> rax = new brk
        0xc7, 0x40, 0xf8, 0xaa, 0xaa, 0xaa, 0xaa, // mov dword ptr [rax-8], 0xaaaaaaaa
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x0b, 0x00, 0x00, 0x00, // mov edi, 11
        0xcd, 0x80, // int 0x80
        // child_path:
        0xb8, 0x0c, 0x00, 0x00, 0x00, // mov eax, 12 (LINUX_BRK)
        0x31, 0xff, // xor edi, edi
        0x0f, 0x05, // syscall
        0x49, 0x89, 0xc4, // mov r12, rax
        0x49, 0x81, 0xc4, 0x00, 0x10, 0x00, 0x00, // add r12, 4096
        0xb8, 0x0c, 0x00, 0x00, 0x00, // mov eax, 12 (LINUX_BRK)
        0x4c, 0x89, 0xe7, // mov rdi, r12
        0x0f, 0x05, // syscall
        0xc7, 0x40, 0xf8, 0xbb, 0xbb, 0xbb, 0xbb, // mov dword ptr [rax-8], 0xbbbbbbbb
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT)
        0xbf, 0x16, 0x00, 0x00, 0x00, // mov edi, 22
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct LinuxBrkForkResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub parent_value: u32,
    pub child_value: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_linux_brk_fork_result() -> LinuxBrkForkResult {
    LinuxBrkForkResult {
        parent_exit: 0,
        child_exit: 0,
        parent_value: 0,
        child_value: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn linux_brk_fork_self_test(state: &crate::arch::paging::PagingState) -> LinuxBrkForkResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_brk_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_linux_brk_fork_result();
    };
    if !parent_space.verified {
        return failed_linux_brk_fork_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_brk_fork_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_brk_fork_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // Both `parent_space` and `child_space` (from spawn_process/task lookup)
    // must be read LIVE, after the heap actually grew -- a pre-run snapshot
    // would still show zero heap pages (this exact bug was caught and fixed
    // earlier this session in the plain sbrk() self-test).
    let live_parent_space = table_ref().tasks[parent_slot].process_space;
    let child_space = table_ref().tasks[child_slot].process_space;
    let (Some(live_parent_space), Some(child_space)) = (live_parent_space, child_space) else {
        return failed_linux_brk_fork_result();
    };
    const MARKER_OFFSET: u64 = 4096 - 8;
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let parent_value = unsafe {
        core::ptr::read_volatile(
            (live_parent_space.heap_frame(0) + MARKER_OFFSET) as usize as *const u32,
        )
    };
    // SAFETY: a frame of this test's own probe process, identity-mapped
    // and kept until the process is reaped.
    let child_value = unsafe {
        core::ptr::read_volatile((child_space.heap_frame(0) + MARKER_OFFSET) as usize as *const u32)
    };
    let distinct_pages = live_parent_space.heap_frame(0) != child_space.heap_frame(0);
    let reaped = reap();
    let after = stats();
    LinuxBrkForkResult {
        parent_exit,
        child_exit,
        parent_value,
        child_value,
        reaped,
        verified: parent_exit == 11
            && child_exit == 22
            && parent_value == 0xaaaa_aaaa
            && child_value == 0xbbbb_bbbb
            && distinct_pages
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_fork_mmap_probe() -> [u8; 271] {
    // fork(), then parent and child independently exercise the REAL Linux
    // mmap(2)/mprotect(2)/munmap(2) syscalls against their own per-process
    // mmap region:
    //   - parent: mmap's two pages (proving distinct slots), munmap's the
    //     first, then mmap's again (proving the freed slot is reused with a
    //     fresh mapping) -- verified by reading the marker each mmap wrote.
    //   - child: mmap's a page, writes a marker, mprotect's it to
    //     PROT_READ, then attempts to write again -- this must fault
    //     (proving mprotect actually changed the hardware page-table
    //     protection, not just a bookkeeping field), terminating the
    //     process with SIGSEGV (exit code 128+11=139) before it ever
    //     reaches its own fallback exit(99).
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax, 0
        0x0f, 0x84, 0xaa, 0x00, 0x00, 0x00, // je child_path (+170)
        // parent path:
        // mmap #1 (index 0) -> rbx
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9 (LINUX_MMAP)
        0x31, 0xff, // xor edi, edi (addr=0)
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096 (length)
        0xba, 0x03, 0x00, 0x00, 0x00, // mov edx, 3 (PROT_READ|PROT_WRITE)
        0x41, 0xba, 0x22, 0x00, 0x00, 0x00, // mov r10d, 0x22 (MAP_PRIVATE|MAP_ANONYMOUS)
        0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1 (fd, sign-extended)
        0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, // mov r9d, 0 (offset)
        0x0f, 0x05, // syscall -> rax = addr1
        0x48, 0x89, 0xc3, // mov rbx, rax
        0xc7, 0x03, 0x01, 0x00, 0xaa, 0xaa, // mov dword ptr [rbx], 0xaaaa0001
        // mmap #2 (index 1) -> r14
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9
        0x31, 0xff, // xor edi, edi
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
        0xba, 0x03, 0x00, 0x00, 0x00, // mov edx, 3
        0x41, 0xba, 0x22, 0x00, 0x00, 0x00, // mov r10d, 0x22
        0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1
        0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, // mov r9d, 0
        0x0f, 0x05, // syscall -> rax = addr2
        0x49, 0x89, 0xc6, // mov r14, rax
        0x41, 0xc7, 0x06, 0x02, 0x00, 0xaa, 0xaa, // mov dword ptr [r14], 0xaaaa0002
        // munmap(addr1, 4096) -- frees index 0
        0xb8, 0x0b, 0x00, 0x00, 0x00, // mov eax, 11 (LINUX_MUNMAP)
        0x48, 0x89, 0xdf, // mov rdi, rbx
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
        0x0f, 0x05, // syscall
        // mmap #3 -- should reuse freed index 0 -> r15
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9
        0x31, 0xff, // xor edi, edi
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
        0xba, 0x03, 0x00, 0x00, 0x00, // mov edx, 3
        0x41, 0xba, 0x22, 0x00, 0x00, 0x00, // mov r10d, 0x22
        0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1
        0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, // mov r9d, 0
        0x0f, 0x05, // syscall -> rax = addr3
        0x49, 0x89, 0xc7, // mov r15, rax
        0x41, 0xc7, 0x07, 0x03, 0x00, 0xaa, 0xaa, // mov dword ptr [r15], 0xaaaa0003
        // exit(51)
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_EXIT, bootstrap ABI)
        0xbf, 0x33, 0x00, 0x00, 0x00, // mov edi, 51
        0xcd, 0x80, // int 0x80
        // child_path:
        // mmap RW page -> rbx
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax, 9
        0x31, 0xff, // xor edi, edi
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
        0xba, 0x03, 0x00, 0x00, 0x00, // mov edx, 3
        0x41, 0xba, 0x22, 0x00, 0x00, 0x00, // mov r10d, 0x22
        0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1
        0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, // mov r9d, 0
        0x0f, 0x05, // syscall -> rax = addr
        0x48, 0x89, 0xc3, // mov rbx, rax
        0xc7, 0x03, 0x01, 0x00, 0xbb, 0xbb, // mov dword ptr [rbx], 0xbbbb0001
        // mprotect(addr, 4096, PROT_READ)
        0xb8, 0x0a, 0x00, 0x00, 0x00, // mov eax, 10 (LINUX_MPROTECT)
        0x48, 0x89, 0xdf, // mov rdi, rbx
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi, 4096
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx, 1 (PROT_READ)
        0x0f, 0x05, // syscall
        // illegal write -- must fault (SIGSEGV, exit 139)
        0xc7, 0x03, 0x02, 0x00, 0xbb, 0xbb, // mov dword ptr [rbx], 0xbbbb0002
        // unreachable if mprotect worked -- exit(99) as an obvious failure marker
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0
        0xbf, 0x63, 0x00, 0x00, 0x00, // mov edi, 99
        0xcd, 0x80, // int 0x80
    ]
}

#[derive(Clone, Copy)]
pub struct LinuxMmapForkResult {
    pub parent_exit: u64,
    pub child_exit: u64,
    pub parent_marker_second: u32,
    pub parent_marker_reused: u32,
    pub child_marker: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_linux_mmap_fork_result() -> LinuxMmapForkResult {
    LinuxMmapForkResult {
        parent_exit: 0,
        child_exit: 0,
        parent_marker_second: 0,
        parent_marker_reused: 0,
        child_marker: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn linux_mmap_fork_self_test(state: &crate::arch::paging::PagingState) -> LinuxMmapForkResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_mmap_probe();
    let Some((parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_linux_mmap_fork_result();
    };
    if !parent_space.verified {
        return failed_linux_mmap_fork_result();
    }
    let child_id = parent_id + 1;
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_mmap_fork_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    let Some(child_slot) = slot_for_id(child_id) else {
        arch::apic::stop_timer();
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_linux_mmap_fork_result();
    };
    let child_exit = loop {
        let value = USER_TASK_EXIT[child_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // Read the live per-process mmap-page contents BEFORE reap() runs
    // destroy_process and frees them, same rule the brk/fork test follows.
    let live_parent_space = table_ref().tasks[parent_slot].process_space;
    let child_space = table_ref().tasks[child_slot].process_space;
    let (Some(live_parent_space), Some(child_space)) = (live_parent_space, child_space) else {
        return failed_linux_mmap_fork_result();
    };
    let parent_marker_reused =
        // SAFETY: a frame of this test's own probe process, identity-mapped
        // and kept until the process is reaped.
        unsafe { core::ptr::read_volatile(live_parent_space.mmap_frame(0) as usize as *const u32) };
    let parent_marker_second =
        // SAFETY: a frame of this test's own probe process, identity-mapped
        // and kept until the process is reaped.
        unsafe { core::ptr::read_volatile(live_parent_space.mmap_frame(1) as usize as *const u32) };
    let child_marker =
        // SAFETY: a frame of this test's own probe process, identity-mapped
        // and kept until the process is reaped.
        unsafe { core::ptr::read_volatile(child_space.mmap_frame(0) as usize as *const u32) };
    let reaped = reap();
    let after = stats();
    LinuxMmapForkResult {
        parent_exit,
        child_exit,
        parent_marker_second,
        parent_marker_reused,
        child_marker,
        reaped,
        verified: parent_exit == 51
            && child_exit == 139
            && parent_marker_reused == 0xaaaa_0003
            && parent_marker_second == 0xaaaa_0002
            && child_marker == 0xbbbb_0001
            && reaped == 2
            && after.tasks == 1,
    }
}

fn build_fork_close_refcount_probe() -> [u8; 226] {
    // Opens a REAL vfs-backed file (not a standard fd), forks, and proves
    // the cross-process handle-refcounting machinery in `syscall.rs`
    // (`remove_process_fd`'s `scheduler::any_other_task_shares_fd` check,
    // `close_all_process_fds`) actually protects a live vfs handle end to
    // end: the child closes ONLY its own copy of fd 3 and exits (its real
    // close() result is folded into the parent's exit code below, via
    // wait4()'s return value); the parent - having wait4()'d the child, so
    // ordering is deterministic, not a race - writes to the SAME fd 3
    // again, which only succeeds if the real underlying vfs handle
    // survived the child's close(). The parent then closes its own (now
    // the LAST) reference and writes once more, which must now fail with
    // -EBADF, proving the handle really was torn down once nothing
    // referenced it anymore, not leaked open forever.
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax,2 (LINUX_OPEN)
        0x48, 0x8d, 0x3d, 0xc8, 0x00, 0x00, 0x00, // lea rdi,[rip+PATH]
        0xbe, 0x41, 0x02, 0x00, 0x00, // mov esi,0x241 (O_WRONLY|O_CREAT|O_TRUNC)
        0xba, 0xa4, 0x01, 0x00, 0x00, // mov edx,0x1A4 (mode 0644)
        0x0f, 0x05, // syscall -> fd 3 (fresh process: 0/1/2 are standard)
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax,1 (LINUX_WRITE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x48, 0x8d, 0x35, 0xb8, 0x00, 0x00, 0x00, // lea rsi,[rip+DUMMY]
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx,1
        0x0f, 0x05, // syscall
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax,2 (SYS_FORK)
        0xcd, 0x80, // int 0x80
        0x83, 0xf8, 0x00, // cmp eax,0
        0x75, 0x15, // jne L_parent
        // L_child (fall-through when eax==0): close only its own fd-table
        // copy, then exit with close()'s own result (0 on success) - the
        // parent's wait4() below receives this as its real return value.
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax,3 (LINUX_CLOSE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x0f, 0x05, // syscall
        0x89, 0xc7, // mov edi,eax
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax,0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
        // L_parent: eax = child task id from fork()
        0x89, 0xc7, // mov edi,eax (wait4 arg0 = child id)
        0xb8, 0x04, 0x00, 0x00, 0x00, // mov eax,4 (SYS_WAIT4)
        0xcd, 0x80, // int 0x80 (block+reap child; eax=child's close() result)
        // phase 0: the child's own close() of ITS fd-table copy must have
        // succeeded (proves the machinery didn't just refuse to close at
        // all - it has to actually work for the non-shared case too).
        0x83, 0xf8, 0x00, // cmp eax,0
        0x75, 0x54, // jne L_phase0_failed
        // phase 1: fd 3 must still be usable after the child's close().
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax,1 (LINUX_WRITE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x48, 0x8d, 0x35, 0x71, 0x00, 0x00, 0x00, // lea rsi,[rip+DUMMY]
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx,1
        0x0f, 0x05, // syscall
        0x83, 0xf8, 0x01, // cmp eax,1
        0x75, 0x3e, // jne L_phase1_failed
        // phase 2: close the parent's own (now last) reference.
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax,3 (LINUX_CLOSE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x0f, 0x05, // syscall
        0x83, 0xf8, 0x00, // cmp eax,0
        0x75, 0x34, // jne L_phase2_failed
        // phase 3: now fd 3 must be genuinely gone.
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax,1 (LINUX_WRITE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x48, 0x8d, 0x35, 0x43, 0x00, 0x00, 0x00, // lea rsi,[rip+DUMMY]
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx,1
        0x0f, 0x05, // syscall
        0x3d, 0xf7, 0xff, 0xff, 0xff, // cmp eax,-9 (EBADF)
        0x75, 0x1c, // jne L_phase3_failed
        0xbf, 0xc8, 0x00, 0x00, 0x00, // mov edi,200 (every phase passed)
        0xeb, 0x1a, // jmp L_exit
        0xbf, 0x6e, 0x00, 0x00, 0x00, // L_phase0_failed: mov edi,110
        0xeb, 0x13, // jmp L_exit
        0xbf, 0x6f, 0x00, 0x00, 0x00, // L_phase1_failed: mov edi,111
        0xeb, 0x0c, // jmp L_exit
        0xbf, 0x70, 0x00, 0x00, 0x00, // L_phase2_failed: mov edi,112
        0xeb, 0x05, // jmp L_exit
        0xbf, 0x71, 0x00, 0x00, 0x00, // L_phase3_failed: mov edi,113
        // L_exit (falls through from L_phase3_failed too):
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax,0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80 (parent exits)
        // PATH: "/tmp/FDSHARE" followed by a trailing NUL terminator
        0x2f, 0x74, 0x6d, 0x70, 0x2f, 0x46, 0x44, 0x53, 0x48, 0x41, 0x52, 0x45, 0x00,
        // DUMMY 'X' (write source; content is never checked)
        0x58,
    ]
}

#[derive(Clone, Copy)]
pub struct ForkCloseRefcountResult {
    /// Composite verdict from the hand-assembled parent program: 200 means
    /// every phase passed; 110/111/112/113 pinpoint which one didn't (see
    /// `build_fork_close_refcount_probe`'s L_phase*_failed labels).
    pub parent_exit: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_fork_close_refcount_result() -> ForkCloseRefcountResult {
    ForkCloseRefcountResult {
        parent_exit: 0,
        reaped: 0,
        verified: false,
    }
}

pub fn fork_close_refcount_self_test(
    state: &crate::arch::paging::PagingState,
) -> ForkCloseRefcountResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_fork_close_refcount_probe();
    let Some((_parent_id, parent_slot, parent_space)) = spawn_process(state, &code) else {
        return failed_fork_close_refcount_result();
    };
    if !parent_space.verified {
        return failed_fork_close_refcount_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_fork_close_refcount_result();
    }
    // The parent's own wait4() blocks until the child (which closes its OWN
    // fd-table copy of the shared handle and exits) is done and reaped, so
    // by the time this loop sees the parent's own exit, both the child's
    // close() and every phase of the parent's post-close probing already
    // ran, in that guaranteed order - no race.
    let parent_exit = loop {
        let value = USER_TASK_EXIT[parent_slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // wait4() already reaped the child; this reaps just the parent.
    let reaped = reap();
    let after = stats();
    ForkCloseRefcountResult {
        parent_exit,
        reaped,
        // 200 only happens if phase0 (child's own close() succeeded),
        // phase1 (parent's write survived the child's close()), phase2
        // (parent's own close() succeeded) and phase3 (a write after that
        // now genuinely fails with -EBADF) all passed, in that order -
        // `reaped==1` confirms wait4() already reaped the child by itself.
        verified: parent_exit == 200 && reaped == 1 && after.tasks == 1,
    }
}

fn build_file_mmap_probe() -> [u8; 163] {
    // Writes a real file, then maps it PROT_READ/MAP_PRIVATE through this
    // task's own `process_space` (the `linux_mmap_for_current_task` bridge
    // in scheduler.rs, wired into `syscall.rs`'s `linux_mmap` alongside the
    // anonymous case) - `linux_mmap_fork_self_test` above only ever
    // exercises MAP_ANONYMOUS, so this is the first proof the file-backed
    // half (`mmap_fill_from_file`/`process_mmap_write`) actually streams
    // real file bytes into the mapping, not just zeroed pages. The guest
    // only sanity-checks that mmap's return value isn't a negative errno
    // (`test eax,eax; js`) - the real proof is the host reading the
    // mapped page's physical content directly afterward.
    [
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax,2 (LINUX_OPEN)
        0x48, 0x8d, 0x3d, 0x89, 0x00, 0x00, 0x00, // lea rdi,[rip+PATH]
        0xbe, 0x41, 0x02, 0x00, 0x00, // mov esi,0x241 (O_WRONLY|O_CREAT|O_TRUNC)
        0xba, 0xa4, 0x01, 0x00, 0x00, // mov edx,0x1A4 (mode 0644)
        0x0f, 0x05, // syscall -> fd 3
        0xb8, 0x01, 0x00, 0x00, 0x00, // mov eax,1 (LINUX_WRITE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x48, 0x8d, 0x35, 0x68, 0x00, 0x00, 0x00, // lea rsi,[rip+DATA]
        0xba, 0x04, 0x00, 0x00, 0x00, // mov edx,4
        0x0f, 0x05, // syscall
        0xb8, 0x03, 0x00, 0x00, 0x00, // mov eax,3 (LINUX_CLOSE)
        0xbf, 0x03, 0x00, 0x00, 0x00, // mov edi,3
        0x0f, 0x05, // syscall
        0xb8, 0x02, 0x00, 0x00, 0x00, // mov eax,2 (LINUX_OPEN)
        0x48, 0x8d, 0x3d, 0x4d, 0x00, 0x00, 0x00, // lea rdi,[rip+PATH]
        0xbe, 0x00, 0x00, 0x00, 0x00, // mov esi,0 (O_RDONLY)
        0xba, 0x00, 0x00, 0x00, 0x00, // mov edx,0 (mode ignored)
        0x0f, 0x05, // syscall -> fd 3 (slot reused)
        0xb8, 0x09, 0x00, 0x00, 0x00, // mov eax,9 (LINUX_MMAP)
        0x31, 0xff, // xor edi,edi (addr=0)
        0xbe, 0x00, 0x10, 0x00, 0x00, // mov esi,0x1000 (length=4096)
        0xba, 0x01, 0x00, 0x00, 0x00, // mov edx,1 (PROT_READ)
        0x41, 0xba, 0x02, 0x00, 0x00, 0x00, // mov r10d,2 (MAP_PRIVATE, file-backed)
        0x41, 0xb8, 0x03, 0x00, 0x00, 0x00, // mov r8d,3 (fd)
        0x41, 0xb9, 0x00, 0x00, 0x00, 0x00, // mov r9d,0 (offset)
        0x0f, 0x05, // syscall -> rax=mapped address or -errno
        // All 64 bits: a mapping can sit above 2 GiB (randomized window).
        0x48, 0x85, 0xc0, // test rax,rax
        0x78, 0x07, // js L_failed
        0xbf, 0x37, 0x00, 0x00, 0x00, // mov edi,55 (success)
        0xeb, 0x05, // jmp L_exit
        0xbf, 0x42, 0x00, 0x00, 0x00, // L_failed: mov edi,66 (failure)
        // L_exit:
        0xb8, 0x00, 0x00, 0x00, 0x00, // mov eax,0 (SYS_EXIT)
        0xcd, 0x80, // int 0x80
        0x41, 0x42, 0x43, 0x44, // DATA "ABCD"
        0x2f, 0x74, 0x6d, 0x70, 0x2f, 0x4d, 0x4d, 0x41, 0x50, 0x46, 0x49, 0x4c, 0x45,
        0x00, // PATH "/tmp/MMAPFILE" + NUL terminator
    ]
}

#[derive(Clone, Copy)]
pub struct FileMmapSelfTestResult {
    pub exit_code: u64,
    /// The mapped page's first 4 bytes, read directly from physical
    /// memory before the process is reaped - the real proof, independent
    /// of whatever the guest program itself believed about its own mmap.
    pub mapped_bytes: [u8; 4],
    pub reaped: usize,
    pub verified: bool,
}

fn failed_file_mmap_result() -> FileMmapSelfTestResult {
    FileMmapSelfTestResult {
        exit_code: 0,
        mapped_bytes: [0; 4],
        reaped: 0,
        verified: false,
    }
}

pub fn file_mmap_self_test(state: &crate::arch::paging::PagingState) -> FileMmapSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let code = build_file_mmap_probe();
    let Some((_id, slot, space)) = spawn_process(state, &code) else {
        return failed_file_mmap_result();
    };
    if !space.verified {
        return failed_file_mmap_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_file_mmap_result();
    }
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // Read the mapped page's live physical content BEFORE reap() runs
    // destroy_process and frees it - same rule the anonymous mmap/brk
    // fork tests already follow.
    let live_space = table_ref().tasks[slot].process_space;
    let Some(live_space) = live_space else {
        return failed_file_mmap_result();
    };
    let mut mapped_bytes = [0u8; 4];
    if live_space.mmap_frame(0) != 0 {
        // SAFETY: a frame of this test's own probe process, identity-mapped
        // and kept until the process is reaped.
        unsafe {
            core::ptr::copy_nonoverlapping(
                live_space.mmap_frame(0) as usize as *const u8,
                mapped_bytes.as_mut_ptr(),
                4,
            );
        }
    }
    let reaped = reap();
    let after = stats();
    FileMmapSelfTestResult {
        exit_code,
        mapped_bytes,
        reaped,
        verified: exit_code == 55 && mapped_bytes == *b"ABCD" && reaped == 1 && after.tasks == 1,
    }
}

#[derive(Clone, Copy)]
pub struct RealElfSelfTestResult {
    pub exit_code: u64,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_real_elf_result() -> RealElfSelfTestResult {
    RealElfSelfTestResult {
        exit_code: 0,
        reaped: 0,
        verified: false,
    }
}

/// Every self-test above this line feeds `spawn_process` a tiny hand-
/// assembled machine-code blob (`create_process`'s `create_process_raw`
/// fallback, one page, no segments). This is the first one to feed it a
/// REAL, already-compiled, multi-segment ELF binary instead - by default
/// `/bin/aeros-init` (rust-static-pie, 3 real segments with distinct
/// executable/writable pages, the same file the OLD single-shot
/// `arch::user::run_image` path already runs earlier in `main.rs`'s boot
/// sequence) - so this proves the fork/exec-capable per-process-CR3
/// loader (`create_process_from_elf`, `process::prepare_scheduled_process
/// _stack`'s argv/envp/auxv setup) can carry a real ELF binary through the
/// scheduler end to end, not just the boot-time synchronous path.
/// `expected_exit` should be whatever exit code that same binary produces
/// through the OLD path, so a match here is proof this loader path is not
/// just "didn't crash" but ran the SAME real program to the SAME
/// conclusion.
/// (`/bin/aeros-std-smoke` also runs here now: the real blocker was mmap/brk
/// addressing from `space.entry` instead of the process base, not stack size.)
pub fn real_elf_self_test(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
    expected_exit: u64,
) -> RealElfSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let Some((_id, slot, space)) = spawn_process(state, code) else {
        return failed_real_elf_result();
    };
    if !space.verified {
        return failed_real_elf_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_real_elf_result();
    }
    // A real std-linked binary does meaningfully more work than the
    // hand-assembled probes above (filesystem syscalls, libc/runtime
    // init), so give it a generous number of ticks to finish rather than
    // reusing a tighter bound only ever validated against tiny probes.
    let mut ticks = 0u32;
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        ticks += 1;
        if ticks > 20_000 {
            break u64::MAX;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    RealElfSelfTestResult {
        exit_code,
        reaped,
        verified: exit_code == expected_exit && reaped == 1 && after.tasks == 1,
    }
}

/// Like `real_elf_self_test`, for a program that starts threads: the process
/// must report `expected_exit` and, once everything is reaped, nothing but
/// the kernel task may remain.
#[cfg(feature = "boot-test")]
pub fn threaded_elf_self_test(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
    expected_exit: u64,
) -> RealElfSelfTestResult {
    threaded_elf_self_test_with(state, code, expected_exit, || {})
}

/// `threaded_elf_self_test` that also runs `each_tick` every time the kernel
/// task wakes up while the program runs.
/// Runs `f` with user programs preempted on the timer, as they are on the
/// desktop (boot-time code otherwise runs them only from explicit yields).
#[cfg(feature = "boot-test")]
pub fn with_preemption<T>(f: impl FnOnce() -> T) -> Option<T> {
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return None;
    }
    let result = f();
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    Some(result)
}

/// Waits for the next interrupt (a timer tick at the latest).
#[cfg(feature = "boot-test")]
pub fn wait_tick() {
    unsafe { asm!("sti; hlt", options(nomem, nostack)) };
}

#[cfg(feature = "boot-test")]
pub fn threaded_elf_self_test_with(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
    expected_exit: u64,
    mut each_tick: impl FnMut(),
) -> RealElfSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let Some((_id, slot, space)) = spawn_process(state, code) else {
        return failed_real_elf_result();
    };
    if !space.verified {
        return failed_real_elf_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_real_elf_result();
    }
    let mut ticks = 0u32;
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        ticks += 1;
        if ticks > 120_000 {
            break u64::MAX;
        }
        each_tick();
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let reaped = reap();
    let after = stats();
    RealElfSelfTestResult {
        exit_code,
        reaped,
        verified: exit_code == expected_exit && reaped >= 1 && after.tasks == 1,
    }
}

#[derive(Clone, Copy)]
pub struct RealElfForkSelfTestResult {
    pub parent_exit: u64,
    pub marker: u32,
    pub reaped: usize,
    pub verified: bool,
}

fn failed_real_elf_fork_result() -> RealElfForkSelfTestResult {
    RealElfForkSelfTestResult {
        parent_exit: 0,
        marker: 0,
        reaped: 0,
        verified: false,
    }
}

/// `real_elf_self_test` proves a real compiled ELF can RUN under the
/// scheduler; this proves one can genuinely FORK there too - spawns
/// `/bin/aeros-fork-probe` (a tiny real toolchain-built binary, not hand
/// assembled, whose whole job is `fork()`/`wait4()`/write-a-marker; see
/// userspace/fork-probe/src/main.rs), which internally forks, has the
/// child exit(22), has the parent wait4() (forwarding the child's real
/// exit status) and only then write a marker onto ITS OWN fork-copied
/// stack before exiting(11). The host does NOT try to read the child's
/// memory (by the time the parent's own exit is visible here, wait4()
/// has already reaped the child internally and freed its pages, the same
/// timing `fork_close_refcount_self_test` above already had to work
/// around) - `parent_exit == 11` alone already proves wait4() forwarded
/// the real child status, since that is the only path to that exit code.
/// The marker is read back from a HOST-COMPUTED physical address
/// (`stack_physical + (stack_top - process_stack_base(user_slot)) - 8`) rather
/// than a hardcoded offset like the raw-blob probes use, because a real
/// ELF's `stack_top` comes from `prepare_scheduled_process_stack`'s
/// dynamic argv/auxv layout, not a fixed one.
pub fn real_elf_fork_self_test(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
) -> RealElfForkSelfTestResult {
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let Some((_id, slot, space)) = spawn_process(state, code) else {
        return failed_real_elf_fork_result();
    };
    if !space.verified {
        return failed_real_elf_fork_result();
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed_real_elf_fork_result();
    }
    let parent_exit = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    // Read the marker off the PARENT's own (still live) stack before the
    // outer reap() below frees it - same rule every other fork test here
    // follows for reading a physical page back.
    let live_space = table_ref().tasks[slot].process_space;
    let marker = live_space
        .filter(|space| space.stack_top >= arch::paging::process_stack_base(space.user_slot))
        .map(|space| {
            let byte_offset = space.stack_top - arch::paging::process_stack_base(space.user_slot);
            let address = space.stack_physical + byte_offset - 8;
            // SAFETY: a frame of this test's own probe process, identity-mapped
            // and kept until the process is reaped.
            unsafe { core::ptr::read_volatile(address as usize as *const u32) }
        })
        .unwrap_or(0);
    // wait4() already reaped the child; this reaps just the parent.
    let reaped = reap();
    let after = stats();
    RealElfForkSelfTestResult {
        parent_exit,
        marker,
        reaped,
        verified: parent_exit == 11 && marker == 0xaaaa_0001 && reaped == 1 && after.tasks == 1,
    }
}

/// Linux-ABI probe: grows the heap one page, writes 0xAAAA0001, forks; the
/// child overwrites it with 0xBBBB0001; the parent (after wait4) must still
/// read 0xAAAA0001 (copy-on-write) and exits 11 (else 125).
pub const LINUX_COW_PROBE: [u8; 107] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x01, 0x00, 0xaa, 0xaa,
    0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x12, 0xc7, 0x03, 0x01, 0x00, 0xbb,
    0xbb, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x89, 0xc7, 0x48,
    0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05,
    0x81, 0x3b, 0x01, 0x00, 0xaa, 0xaa, 0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf,
    0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Like `LINUX_COW_PROBE`, but the child's overwrite is done by the KERNEL
/// (getrandom() into the shared heap page), so the ring-0 write must also
/// take the copy-on-write fault instead of corrupting the parent's copy.
pub const LINUX_COW_KERNEL_PROBE: [u8; 138] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x01, 0x00, 0xaa, 0xaa,
    0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x27, 0x48, 0x89, 0xdf, 0xbe, 0x08,
    0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8, 0x3e, 0x01, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x16, 0x00, 0x00,
    0x00, 0x83, 0xf8, 0x08, 0x74, 0x05, 0xbf, 0x21, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x89, 0xc7, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x81, 0x7c, 0x24, 0xf0, 0x00, 0x16, 0x00, 0x00, 0x75, 0x0f, 0x81,
    0x3b, 0x01, 0x00, 0xaa, 0xaa, 0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d,
    0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: installs a SIGUSR1 handler (with sa_restorer), then
/// kill(getpid(), SIGUSR1); the handler stores 0x5151 in the heap page, so the
/// process exits 11 only if the handler really ran and rt_sigreturn resumed it.
pub const LINUX_SIGNAL_PROBE: [u8; 155] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x05, 0x6c, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48,
    0x8d, 0x05, 0x5e, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x27, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x89, 0xc7, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x81, 0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb,
    0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x51,
    0x51, 0x00, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: installs a SIGALRM handler, arms setitimer(ITIMER_REAL,
/// 20ms) and spins in user mode with no syscalls; only the timer firing and the
/// tick-return delivery can run the handler (which stores 0x5151); exits 11.
pub const LINUX_ITIMER_PROBE: [u8; 194] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x05, 0x93, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48,
    0x8d, 0x05, 0x85, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0x0e, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0x44,
    0x24, 0xa0, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0xa8, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x44, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0xb8, 0x20, 0x4e, 0x00,
    0x00, 0x31, 0xff, 0x48, 0x8d, 0x74, 0x24, 0xa0, 0x31, 0xd2, 0xb8, 0x26, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x81, 0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0xf8, 0x81, 0x3b, 0x51, 0x51, 0x00, 0x00, 0x75,
    0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x51, 0x51, 0x00, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00, 0x00,
    0x0f, 0x05,
];

/// Linux-ABI probe: like `LINUX_ITIMER_PROBE`, but instead of spinning it
/// calls nanosleep(2s): the 20ms SIGALRM must cut the sleep short with
/// EINTR after its handler ran (stores 0x5151); exits 11.
pub const LINUX_NANOSLEEP_PROBE: [u8; 224] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x05, 0xb1, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48,
    0x8d, 0x05, 0xa3, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0x0e, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0x44,
    0x24, 0xa0, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0xa8, 0x00, 0x00, 0x00, 0x00, 0x48,
    0xc7, 0x44, 0x24, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0xb8, 0x20, 0x4e, 0x00,
    0x00, 0x31, 0xff, 0x48, 0x8d, 0x74, 0x24, 0xa0, 0x31, 0xd2, 0xb8, 0x26, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0xc7, 0x44, 0x24, 0x80, 0x02, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x88, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x7c, 0x24, 0x80, 0x31, 0xf6, 0xb8, 0x23, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x48, 0x83, 0xf8, 0xfc, 0x75, 0x0f, 0x81, 0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0x07, 0xbf,
    0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0xc7, 0x03, 0x51, 0x51, 0x00, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Like `LINUX_SIGNAL_PROBE`, but SIGUSR1 is blocked first: the handler must
/// NOT run while blocked, and must run when the signal is unblocked.
pub const LINUX_SIGNAL_MASK_PROBE: [u8; 216] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x8d, 0x05, 0xa9, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48,
    0x8d, 0x05, 0x9b, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8,
    0x00, 0x00, 0x00, 0x00, 0xbf, 0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2,
    0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0x44,
    0x24, 0xe0, 0x00, 0x02, 0x00, 0x00, 0x31, 0xff, 0x48, 0x8d, 0x74, 0x24, 0xe0, 0x31, 0xd2, 0x41,
    0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x27, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x89, 0xc7, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x83, 0x3b, 0x00, 0x75, 0x28, 0xbf, 0x01, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xe0,
    0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00, 0x00, 0xb8, 0x0e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x81,
    0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d,
    0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x51, 0x51, 0x00, 0x00,
    0xc3, 0xb8, 0x0f, 0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: the child installs a SIGUSR1 handler and spins in
/// sched_yield until the handler stored 0x5151; the parent yields, then
/// kill(child, SIGUSR1) and wait4: the child must exit 22, not die of the signal.
pub const LINUX_SIGNAL_CHILD_PROBE: [u8; 227] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x85, 0xc0, 0x75, 0x5e, 0x48, 0x8d, 0x05, 0xa9, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24,
    0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48, 0x8d, 0x05, 0x9b, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8, 0x00, 0x00, 0x00, 0x00, 0xbf,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00,
    0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x81,
    0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0xf1, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf, 0x16, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x89, 0xc5, 0xb9, 0x20, 0x00, 0x00, 0x00, 0x51, 0xb8, 0x18, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x59, 0xff, 0xc9, 0x75, 0xf3, 0x89, 0xef, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xb8, 0x3e,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x89, 0xef, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x81, 0x7c, 0x24, 0xf0, 0x00, 0x16, 0x00, 0x00,
    0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x51, 0x51, 0x00, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00,
    0x00, 0x0f, 0x05,
];

/// Like `LINUX_SIGNAL_CHILD_PROBE`, but the child spins in USER mode (no
/// syscalls at all) with sentinels in rcx/r11 until its handler stored 0x5151:
/// the handler can only run via timer-return delivery, and the child exits 22
/// only if `rt_sigreturn` restored rcx, r11 and the flags exactly (else 99).
#[cfg(feature = "boot-test")]
pub const LINUX_SIGNAL_SPIN_PROBE: [u8; 259] = [
    0xb8, 0x0c, 0x00, 0x00, 0x00, 0x31, 0xff, 0x0f, 0x05, 0x48, 0x89, 0xc3, 0x48, 0x8d, 0xbb, 0x00,
    0x10, 0x00, 0x00, 0xb8, 0x0c, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f,
    0x05, 0x85, 0xc0, 0x75, 0x7e, 0x48, 0x8d, 0x05, 0xc9, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24,
    0xc0, 0x48, 0xc7, 0x44, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x04, 0x48, 0x8d, 0x05, 0xbb, 0x00, 0x00,
    0x00, 0x48, 0x89, 0x44, 0x24, 0xd0, 0x48, 0xc7, 0x44, 0x24, 0xd8, 0x00, 0x00, 0x00, 0x00, 0xbf,
    0x0a, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2, 0x41, 0xba, 0x08, 0x00, 0x00,
    0x00, 0xb8, 0x0d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0xc7, 0xc1, 0x44, 0x33, 0x22, 0x11, 0x49,
    0xc7, 0xc3, 0x88, 0x77, 0x66, 0x05, 0x81, 0x3b, 0x51, 0x51, 0x00, 0x00, 0x75, 0xf8, 0x48, 0x81,
    0xf9, 0x44, 0x33, 0x22, 0x11, 0x75, 0x10, 0x49, 0x81, 0xfb, 0x88, 0x77, 0x66, 0x05, 0x75, 0x07,
    0xbf, 0x16, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x89, 0xc5, 0xb9, 0x20, 0x00, 0x00, 0x00, 0x51, 0xb8, 0x18, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x59, 0xff, 0xc9, 0x75, 0xf3, 0x89, 0xef, 0xbe, 0x0a, 0x00, 0x00, 0x00, 0xb8, 0x3e,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0x89, 0xef, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x81, 0x7c, 0x24, 0xf0, 0x00, 0x16, 0x00, 0x00,
    0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c,
    0x00, 0x00, 0x00, 0x0f, 0x05, 0xc7, 0x03, 0x51, 0x51, 0x00, 0x00, 0xc3, 0xb8, 0x0f, 0x00, 0x00,
    0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: pipe(); the forked child yields once and writes one byte;
/// the parent's blocking read() has to wait (yielding inside the syscall) for it,
/// then wait4()s the child. Exits 11 on success.
pub const LINUX_PIPE_FORK_PROBE: [u8; 149] = [
    0x48, 0x8d, 0x7c, 0x24, 0xf0, 0xb8, 0x16, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x39, 0x00, 0x00,
    0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x2d, 0xb8, 0x18, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x8b, 0x7c,
    0x24, 0xf4, 0xc6, 0x44, 0x24, 0xe0, 0x58, 0x48, 0x8d, 0x74, 0x24, 0xe0, 0xba, 0x01, 0x00, 0x00,
    0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xb8, 0x3c, 0x00, 0x00, 0x00, 0xbf, 0x16, 0x00,
    0x00, 0x00, 0x0f, 0x05, 0x89, 0xc5, 0x8b, 0x7c, 0x24, 0xf0, 0x48, 0x8d, 0x74, 0x24, 0xd0, 0xba,
    0x01, 0x00, 0x00, 0x00, 0x31, 0xc0, 0x0f, 0x05, 0x48, 0x83, 0xf8, 0x01, 0x75, 0x2b, 0x80, 0x7c,
    0x24, 0xd0, 0x58, 0x75, 0x24, 0x89, 0xef, 0x48, 0x8d, 0x74, 0x24, 0xc0, 0x31, 0xd2, 0x45, 0x31,
    0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x81, 0x7c, 0x24, 0xc0, 0x00, 0x16, 0x00, 0x00,
    0x75, 0x07, 0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c,
    0x00, 0x00, 0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: wait4(WNOHANG) on a running child must return 0; after
/// kill(child, SIGKILL) a blocking wait4 must return its pid with status 9 (killed by SIGKILL).
pub const LINUX_WNOHANG_PROBE: [u8; 115] = [
    0xb8, 0x39, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x85, 0xc0, 0x75, 0x09, 0xb8, 0x18, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0xeb, 0xf7, 0x89, 0xc5, 0x89, 0xef, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0xba, 0x01, 0x00,
    0x00, 0x00, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75,
    0x36, 0x89, 0xef, 0xbe, 0x09, 0x00, 0x00, 0x00, 0xb8, 0x3e, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x89,
    0xef, 0x48, 0x8d, 0x74, 0x24, 0xf0, 0x31, 0xd2, 0x45, 0x31, 0xd2, 0xb8, 0x3d, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x39, 0xe8, 0x75, 0x11, 0x81, 0x7c, 0x24, 0xf0, 0x09, 0x00, 0x00, 0x00, 0x75, 0x07,
    0xbf, 0x0b, 0x00, 0x00, 0x00, 0xeb, 0x05, 0xbf, 0x7d, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00,
    0x00, 0x0f, 0x05,
];

/// Linux-ABI probe: execve("/bin/aeros-init", ["init", "hello"], NULL).
pub const LINUX_EXECVE_ARGS_PROBE: [u8; 93] = [
    0x48, 0x8d, 0x05, 0x4b, 0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xe0, 0x48, 0x8d, 0x05, 0x44,
    0x00, 0x00, 0x00, 0x48, 0x89, 0x44, 0x24, 0xe8, 0x48, 0xc7, 0x44, 0x24, 0xf0, 0x00, 0x00, 0x00,
    0x00, 0x48, 0x8d, 0x74, 0x24, 0xe0, 0x48, 0x8d, 0x3d, 0x15, 0x00, 0x00, 0x00, 0x31, 0xd2, 0xb8,
    0x3b, 0x00, 0x00, 0x00, 0x0f, 0x05, 0xbf, 0x63, 0x00, 0x00, 0x00, 0xb8, 0x3c, 0x00, 0x00, 0x00,
    0x0f, 0x05, 0x2f, 0x62, 0x69, 0x6e, 0x2f, 0x61, 0x65, 0x72, 0x6f, 0x73, 0x2d, 0x69, 0x6e, 0x69,
    0x74, 0x00, 0x69, 0x6e, 0x69, 0x74, 0x00, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x00,
];

#[derive(Clone, Copy)]
pub struct ExecArgsSelfTestResult {
    pub exit_code: u64,
    pub argc: u64,
    pub arg1_matches: bool,
    pub reaped: usize,
    pub verified: bool,
}

/// Runs `LINUX_EXECVE_ARGS_PROBE` (aeros-init exits 121 when argc != 1, which
/// proves the new image saw the two-entry argv) and reads the new image's argc/argv back
/// off its stack before it is reaped.
pub fn linux_execve_args_self_test(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
) -> ExecArgsSelfTestResult {
    let failed = ExecArgsSelfTestResult {
        exit_code: u64::MAX,
        argc: 0,
        arg1_matches: false,
        reaped: 0,
        verified: false,
    };
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    let Some((_id, slot, space)) = spawn_process(state, code) else {
        return failed;
    };
    if !space.verified {
        return failed;
    }
    PREEMPTION_ENABLED.store(1, Ordering::Release);
    if !arch::apic::start_timer(1000) {
        PREEMPTION_ENABLED.store(0, Ordering::Release);
        return failed;
    }
    let mut waited = 0u32;
    let exit_code = loop {
        let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
        if value != u64::MAX {
            break value;
        }
        waited += 1;
        if waited > 20_000 {
            break u64::MAX;
        }
        // SAFETY: interrupts wake the halt; nothing is held.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    };
    arch::apic::stop_timer();
    PREEMPTION_ENABLED.store(0, Ordering::Release);
    let live_space = table_ref().tasks[slot].process_space;
    let (argc, arg1_matches) = live_space
        .filter(|space| space.stack_top >= arch::paging::process_stack_base(space.user_slot))
        .map(|space| {
            let base = arch::paging::process_stack_base(space.user_slot);
            let top = space.stack_physical + (space.stack_top - base);
            // SAFETY: the stack page is still owned by this task until reap().
            let read = |offset: u64| unsafe {
                core::ptr::read_volatile((top + offset) as usize as *const u64)
            };
            let argc = read(0);
            let arg1 = read(16);
            let matches = arg1 >= base && {
                let physical = space.stack_physical + (arg1 - base);
                let mut text = [0u8; 6];
                for (index, byte) in text.iter_mut().enumerate() {
                    // SAFETY: a frame of this test's own probe process, identity-mapped
                    // and kept until the process is reaped.
                    *byte = unsafe {
                        core::ptr::read_volatile((physical + index as u64) as usize as *const u8)
                    };
                }
                &text == b"hello\0"
            };
            (argc, matches)
        })
        .unwrap_or((0, false));
    let reaped = reap();
    ExecArgsSelfTestResult {
        exit_code,
        argc,
        arg1_matches,
        reaped,
        verified: exit_code == 121 && argc == 2 && arg1_matches && reaped == 1,
    }
}

extern "C" fn self_test_task_a() -> ! {
    TASK_A_PHASE.store(1, Ordering::Release);
    let expected = [0x1122_3344_5566_7788u64, 0x99aa_bbcc_ddee_ff00];
    write_xmm15(&expected);
    yield_now();
    let observed = read_xmm15();
    FPU_A_VALID.store((observed == expected) as u32, Ordering::Release);
    TASK_A_PHASE.store(2, Ordering::Release);
    exit_current()
}

extern "C" fn self_test_task_b() -> ! {
    TASK_B_PHASE.store(1, Ordering::Release);
    let expected = [0x0f1e_2d3c_4b5a_6978u64, 0x8796_a5b4_c3d2_e1f0];
    write_xmm15(&expected);
    yield_now();
    let observed = read_xmm15();
    FPU_B_VALID.store((observed == expected) as u32, Ordering::Release);
    TASK_B_PHASE.store(2, Ordering::Release);
    exit_current()
}

extern "C" fn task_return_guard() -> ! {
    exit_current()
}

extern "C" fn preempt_task_a() -> ! {
    PREEMPT_A_PHASE.store(1, Ordering::Release);
    let expected = [
        0x0123_4567_89ab_cdefu64,
        0xfedc_ba98_7654_3210,
        0x1357_9bdf_2468_ace0,
        0x0eca_8642_fdb9_7531,
    ];
    write_vector14(&expected);
    write_x87_control(0x077f);
    while PREEMPT_TICKS.load(Ordering::Acquire) < 8 {
        PREEMPT_A_WORK.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
    let vector_valid = vector14_matches(read_vector14(), expected);
    let control_valid = read_x87_control() == 0x077f;
    PREEMPT_FPU_A_VALID.store((vector_valid && control_valid) as u32, Ordering::Release);
    PREEMPT_A_PHASE.store(2, Ordering::Release);
    exit_current()
}

extern "C" fn preempt_task_b() -> ! {
    PREEMPT_B_PHASE.store(1, Ordering::Release);
    let expected = [
        0x55aa_55aa_aa55_aa55u64,
        0xa55a_a55a_5aa5_5aa5,
        0x1122_3344_7788_99aa,
        0xbbcc_ddee_1020_3040,
    ];
    write_vector14(&expected);
    write_x87_control(0x0b7f);
    while PREEMPT_TICKS.load(Ordering::Acquire) < 8 {
        PREEMPT_B_WORK.fetch_add(1, Ordering::Relaxed);
        core::hint::spin_loop();
    }
    let vector_valid = vector14_matches(read_vector14(), expected);
    let control_valid = read_x87_control() == 0x0b7f;
    PREEMPT_FPU_B_VALID.store((vector_valid && control_valid) as u32, Ordering::Release);
    PREEMPT_B_PHASE.store(2, Ordering::Release);
    exit_current()
}

fn write_xmm15(value: &[u64; 2]) {
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        asm!("movdqu xmm15, [{}]", in(reg) value.as_ptr(), out("xmm15") _, options(nostack));
    }
}

fn read_xmm15() -> [u64; 2] {
    let mut value = [0u64; 2];
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        asm!("movdqu [{}], xmm15", in(reg) value.as_mut_ptr(), options(nostack));
    }
    value
}

fn write_vector14(value: &[u64; 4]) {
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        if arch::fpu::avx_context_enabled() {
            asm!("vmovdqu ymm14, [{}]", in(reg) value.as_ptr(), out("ymm14") _, options(nostack));
        } else {
            asm!("movdqu xmm14, [{}]", in(reg) value.as_ptr(), out("xmm14") _, options(nostack));
        }
    }
}

fn read_vector14() -> [u64; 4] {
    let mut value = [0u64; 4];
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        if arch::fpu::avx_context_enabled() {
            asm!("vmovdqu [{}], ymm14", in(reg) value.as_mut_ptr(), options(nostack));
        } else {
            asm!("movdqu [{}], xmm14", in(reg) value.as_mut_ptr(), options(nostack));
        }
    }
    value
}

fn vector14_matches(observed: [u64; 4], expected: [u64; 4]) -> bool {
    observed[0] == expected[0]
        && observed[1] == expected[1]
        && (!arch::fpu::avx_context_enabled()
            || observed[2] == expected[2] && observed[3] == expected[3])
}

fn write_x87_control(value: u16) {
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        asm!("fldcw [{}]", in(reg) &value, options(nostack));
    }
}

fn read_x87_control() -> u16 {
    let mut value = 0u16;
    // SAFETY: moves between a local buffer and an FPU register the
    // self-test owns; the asm names the register it clobbers.
    unsafe {
        asm!("fnstcw [{}]", in(reg) &mut value, options(nostack));
    }
    value
}

#[cfg(feature = "boot-test")]
fn build_getpid_loop_probe(count: u32, exit_code: u32) -> [u8; 30] {
    let mut code = [0u8; 30];
    // mov r12d, count
    code[0] = 0x41;
    code[1] = 0xbc;
    code[2..6].copy_from_slice(&count.to_le_bytes());
    // loop: mov eax, 39 (getpid); syscall; dec r12d; jnz loop
    code[6] = 0xb8;
    code[7..11].copy_from_slice(&39u32.to_le_bytes());
    code[11] = 0x0f;
    code[12] = 0x05;
    code[13] = 0x41;
    code[14] = 0xff;
    code[15] = 0xcc;
    code[16] = 0x75;
    code[17] = 0xf4;
    // mov eax, 0; mov edi, exit_code; int 0x80 (the bootstrap exit)
    code[18] = 0xb8;
    code[23] = 0xbf;
    code[24..28].copy_from_slice(&exit_code.to_le_bytes());
    code[28] = 0xcd;
    code[29] = 0x80;
    code
}

#[cfg(feature = "boot-test")]
#[derive(Clone, Copy, Default)]
pub struct SmpUserResult {
    pub enabled: bool,
    pub timed_out: bool,
    pub exit_a: u64,
    pub exit_b: u64,
    pub cpu_a: usize,
    pub cpu_b: usize,
    pub overlap_permille: u64,
    pub syscall_exit_c: u64,
    pub syscall_exit_d: u64,
    pub syscalls: u64,
    pub kernel_entries: u64,
    pub contended: u64,
    pub acquisitions: u64,
    pub spins: u64,
    pub relaxes: u64,
    pub try_failed: u64,
    pub dispatched: [u64; MAX_PROCESSORS],
    pub clean: bool,
    pub verified: bool,
}

/// Two processes that compute for a while and two that make a stream of system
/// calls run on different processors at once and finish with the right status.
#[cfg(feature = "boot-test")]
pub fn smp_user_self_test(state: &crate::arch::paging::PagingState) -> SmpUserResult {
    let mut result = SmpUserResult::default();
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    if !enable_smp(true) {
        // One processor: there is nothing to test.
        result.verified = crate::smp::online_mask().count_ones() < 2;
        return result;
    }
    result.enabled = true;
    let wait_for = |first: usize, second: usize| -> bool {
        let deadline = crate::time::monotonic_nanoseconds() + 120_000_000_000;
        while USER_TASK_EXIT[first].load(Ordering::Acquire) == u64::MAX
            || USER_TASK_EXIT[second].load(Ordering::Acquire) == u64::MAX
        {
            if crate::time::monotonic_nanoseconds() > deadline {
                return false;
            }
            yield_now();
        }
        true
    };
    let program_a = build_spin_probe(60_000_000, 71);
    let program_b = build_spin_probe(60_000_000, 72);
    let (Some((id_a, slot_a, _)), Some((id_b, slot_b, _))) = (
        spawn_process(state, &program_a),
        spawn_process(state, &program_b),
    ) else {
        disable_smp();
        return result;
    };
    if !wait_for(slot_a, slot_b) {
        result.timed_out = true;
        disable_smp();
        return result;
    }
    result.exit_a = USER_TASK_EXIT[slot_a].load(Ordering::Acquire);
    result.exit_b = USER_TASK_EXIT[slot_b].load(Ordering::Acquire);
    {
        let scheduler = table_ref();
        let (a, b) = (&scheduler.tasks[slot_a], &scheduler.tasks[slot_b]);
        result.cpu_a = a.last_cpu as usize;
        result.cpu_b = b.last_cpu as usize;
        let overlap = a
            .ended_ns
            .min(b.ended_ns)
            .saturating_sub(a.started_ns.max(b.started_ns));
        let shorter = a
            .ended_ns
            .saturating_sub(a.started_ns)
            .min(b.ended_ns.saturating_sub(b.started_ns))
            .max(1);
        result.overlap_permille = overlap * 1000 / shorter;
        let _ = (id_a, id_b);
    }
    reap();

    let calls_before = crate::syscall::stats().calls;
    let entries_before = crate::kernel_lock::stats().entries.iter().sum::<u64>();
    let program_c = build_getpid_loop_probe(25_000, 73);
    let program_d = build_getpid_loop_probe(25_000, 74);
    let (Some((_, slot_c, _)), Some((_, slot_d, _))) = (
        spawn_process(state, &program_c),
        spawn_process(state, &program_d),
    ) else {
        disable_smp();
        return result;
    };
    if !wait_for(slot_c, slot_d) {
        result.timed_out = true;
        disable_smp();
        return result;
    }
    result.syscall_exit_c = USER_TASK_EXIT[slot_c].load(Ordering::Acquire);
    result.syscall_exit_d = USER_TASK_EXIT[slot_d].load(Ordering::Acquire);
    result.syscalls = crate::syscall::stats().calls.saturating_sub(calls_before);
    let lock_stats = crate::kernel_lock::stats();
    result.kernel_entries = lock_stats.entries.iter().sum::<u64>() - entries_before;
    result.contended = lock_stats.contended;
    result.acquisitions = lock_stats.acquisitions;
    result.spins = lock_stats.spins;
    result.relaxes = lock_stats.relaxes;
    result.try_failed = lock_stats.try_failed;
    for (cpu, count) in result.dispatched.iter_mut().enumerate() {
        *count = dispatches(cpu);
    }
    reap();
    let after = stats();
    result.clean = after.tasks == 1 && after.running == 1;
    disable_smp();
    result.verified = result.exit_a == 71
        && result.exit_b == 72
        && result.cpu_a != result.cpu_b
        && result.overlap_permille >= 400
        && result.syscall_exit_c == 73
        && result.syscall_exit_d == 74
        && result.kernel_entries >= 50_000
        && result.clean;
    result
}

#[cfg(feature = "boot-test")]
#[derive(Clone, Copy, Default)]
pub struct SmpProgramsResult {
    pub enabled: bool,
    pub run: usize,
    pub passed: usize,
    pub first_failure: usize,
    pub first_failure_exit: u64,
    pub dispatched: [u64; MAX_PROCESSORS],
    pub verified: bool,
}

/// Real programs (threads, a tracer, std programs, forks) run the way the
/// shell runs them with user tasks on the application processors only, and
/// must end with the status they have on one processor.
#[cfg(feature = "boot-test")]
pub fn smp_programs_self_test(
    state: &crate::arch::paging::PagingState,
    programs: &[(&[u8], u64)],
) -> SmpProgramsResult {
    let mut result = SmpProgramsResult {
        first_failure: usize::MAX,
        ..SmpProgramsResult::default()
    };
    initialize();
    if !enable_smp(false) {
        result.verified = crate::smp::online_mask().count_ones() < 2;
        return result;
    }
    result.enabled = true;
    // Wait the way the desktop does: asleep between ticks, without the kernel
    // lock, so the application processors get the kernel to themselves.
    let ticking = arch::apic::start_timer(100);
    for (index, (code, expected)) in programs.iter().enumerate() {
        for slot in USER_TASK_EXIT.iter() {
            slot.store(u64::MAX, Ordering::Release);
        }
        result.run += 1;
        let Some((_, slot, space)) = spawn_process(state, code) else {
            if result.first_failure == usize::MAX {
                result.first_failure = index;
            }
            continue;
        };
        let deadline = crate::time::monotonic_nanoseconds() + 120_000_000_000;
        let mut dumps = 0;
        let mut next_dump = crate::time::monotonic_nanoseconds() + 40_000_000_000;
        let exit = loop {
            let value = USER_TASK_EXIT[slot].load(Ordering::Acquire);
            if value != u64::MAX {
                break value;
            }
            if !space.verified || crate::time::monotonic_nanoseconds() > deadline {
                break u64::MAX;
            }
            if dumps < 6 && crate::time::monotonic_nanoseconds() > next_dump {
                dumps += 1;
                next_dump += 20_000_000_000;
                crate::serial::format(format_args!(
                    "AEROS_WAIT exit={:#x} ticking={ticking} lapic_ticks={}\n",
                    USER_TASK_EXIT[slot].load(Ordering::Acquire),
                    arch::interrupts::local_timer_ticks()
                ));
                debug_dump();
            }
            if ticking {
                arch::wait_for_interrupt();
            } else {
                yield_now();
            }
        };
        reap();
        if exit == *expected {
            result.passed += 1;
        } else if result.first_failure == usize::MAX {
            result.first_failure = index;
            result.first_failure_exit = exit;
        }
        if exit == u64::MAX {
            // A program that never ends: stop here rather than pile up.
            break;
        }
    }
    for (cpu, count) in result.dispatched.iter_mut().enumerate() {
        *count = dispatches(cpu);
    }
    if ticking {
        arch::apic::stop_timer();
    }
    disable_smp();
    result.verified = result.passed == programs.len();
    result
}

/// Prints what every processor and task is doing, for a test that has stopped
/// making progress.
#[cfg(feature = "boot-test")]
fn debug_dump() {
    let scheduler = table_ref();
    crate::serial::format(format_args!(
        "AEROS_DUMP current={} idle_mask={:#x} lock_held_by_me={} lock={:?}\n",
        scheduler.current,
        IDLE_MASK.load(Ordering::Acquire),
        crate::kernel_lock::held_by_me(),
        crate::kernel_lock::snapshot()
    ));
    for cpu in 0..MAX_PROCESSORS.min(4) {
        crate::serial::format(format_args!(
            "AEROS_DUMP cpu={} in_user={} flush={} task={:#x} cr3={:#x}\n",
            cpu,
            IN_USER[cpu].load(Ordering::Acquire),
            FLUSH_PENDING[cpu].load(Ordering::Acquire),
            CPU_TASK[cpu].load(Ordering::Acquire),
            CPU_CR3[cpu].load(Ordering::Acquire)
        ));
    }
    for (index, task) in scheduler.tasks.iter().enumerate() {
        if task.state != TaskState::Empty {
            crate::serial::format(format_args!(
                "AEROS_DUMP slot={} id={} tgid={} state={} kill={} cpu={}\n",
                index, task.id, task.tgid, task.state as u8, task.kill_pending, task.last_cpu
            ));
        }
    }
}

#[cfg(feature = "boot-test")]
#[derive(Clone, Copy, Default)]
pub struct SmpThreadsResult {
    pub enabled: bool,
    pub exit: u64,
    pub timed_out: bool,
    pub clean: bool,
    pub verified: bool,
    pub elapsed_ms: u64,
}

/// A program whose threads run on several processors at once (the boot
/// processor takes tasks too, so two processors suffice) must end with
/// status 78: its page-table races held and its threads were seen together on
/// different processors.
#[cfg(feature = "boot-test")]
pub fn smp_threads_self_test(
    state: &crate::arch::paging::PagingState,
    code: &[u8],
) -> SmpThreadsResult {
    let mut result = SmpThreadsResult::default();
    initialize();
    for slot in USER_TASK_EXIT.iter() {
        slot.store(u64::MAX, Ordering::Release);
    }
    if !enable_smp(true) {
        result.verified = crate::smp::online_mask().count_ones() < 2;
        return result;
    }
    result.enabled = true;
    let Some((_, slot, _)) = spawn_process(state, code) else {
        disable_smp();
        return result;
    };
    let began = crate::time::monotonic_nanoseconds();
    let deadline = began + 60_000_000_000;
    let mut dumped = false;
    while USER_TASK_EXIT[slot].load(Ordering::Acquire) == u64::MAX {
        if crate::time::monotonic_nanoseconds() > deadline {
            result.timed_out = true;
            break;
        }
        if !dumped && crate::time::monotonic_nanoseconds() + 40_000_000_000 > deadline {
            dumped = true;
            debug_dump();
        }
        yield_now();
    }
    result.exit = USER_TASK_EXIT[slot].load(Ordering::Acquire);
    result.elapsed_ms = (crate::time::monotonic_nanoseconds() - began) / 1_000_000;
    reap();
    let after = stats();
    result.clean = after.tasks == 1 && after.running == 1;
    disable_smp();
    result.verified = !result.timed_out && result.exit == 78 && result.clean;
    result
}

/// # Safety
/// Only ever entered through `switch_context` onto a stack `spawn` laid out,
/// with the task's entry point in r12.
#[unsafe(naked)]
unsafe extern "C" fn task_entry_trampoline() -> ! {
    naked_asm!(
        "sti",
        "sub rsp, 40",
        "call r12",
        "add rsp, 40",
        "call {guard}",
        "ud2",
        guard = sym task_return_guard,
    )
}

/// Saves the callee-saved registers on this stack, stores its pointer in
/// `old_rsp` and resumes the stack at `new_rsp`.
///
/// # Safety
/// Interrupts off; `old_rsp` writable; `new_rsp` a stack saved by this
/// function or laid out by `spawn`.
#[unsafe(naked)]
unsafe extern "C" fn switch_context(old_rsp: *mut u64, new_rsp: u64) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push rsi",
        "push rdi",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rcx], rsp",
        "mov rsp, rdx",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rdi",
        "pop rsi",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}
