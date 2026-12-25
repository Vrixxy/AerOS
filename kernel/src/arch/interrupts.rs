use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::{arch, serial};

use super::{gdt::KERNEL_CODE_SELECTOR, user};

const IDT_ENTRIES: usize = 256;
static BREAKPOINT_HIT: AtomicBool = AtomicBool::new(false);
static TIMER_TICKS: AtomicU64 = AtomicU64::new(0);
static LOCAL_TIMER_TICKS: AtomicU64 = AtomicU64::new(0);
/// Processors whose local timer only interrupts (the Linux guest's cores),
/// one bit per logical CPU.
pub static TICK_ONLY_CPUS: AtomicU64 = AtomicU64::new(0);
static IPI_ACKS: AtomicU64 = AtomicU64::new(0);
static IOAPIC_TIMER_TICKS: AtomicU64 = AtomicU64::new(0);
/// Per-vector counts and where an NMI landed, for the boot watchdog
/// (`--features screen-log`).
#[cfg(feature = "screen-log")]
static VECTOR_COUNTS: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
#[cfg(feature = "screen-log")]
static NMI_WANTED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "screen-log")]
static NMI_RIP: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "screen-log")]
static NMI_FLAGS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "screen-log")]
static NMI_STACK: [AtomicU64; NMI_STACK_WORDS] = [const { AtomicU64::new(0) }; NMI_STACK_WORDS];
#[cfg(feature = "screen-log")]
pub const NMI_STACK_WORDS: usize = 160;

/// The top of the stack the armed NMI interrupted (return addresses among it).
#[cfg(feature = "screen-log")]
pub fn nmi_stack(out: &mut [u64]) {
    for (slot, value) in out.iter_mut().zip(&NMI_STACK) {
        *slot = value.load(Ordering::Acquire);
    }
}

#[cfg(feature = "screen-log")]
pub fn vector_counts(out: &mut [u64; 256]) {
    for (slot, count) in out.iter_mut().zip(&VECTOR_COUNTS) {
        *slot = count.load(Ordering::Relaxed);
    }
}

/// Makes the next NMI record where it landed instead of being fatal.
#[cfg(feature = "screen-log")]
pub fn arm_nmi_probe() {
    NMI_RIP.store(0, Ordering::Release);
    NMI_WANTED.store(true, Ordering::Release);
}

/// (instruction pointer, flags) the armed NMI caught, if it arrived.
#[cfg(feature = "screen-log")]
pub fn nmi_probe() -> Option<(u64, u64)> {
    let rip = NMI_RIP.load(Ordering::Acquire);
    (rip != 0).then(|| (rip, NMI_FLAGS.load(Ordering::Acquire)))
}

#[derive(Clone, Copy)]
#[repr(C)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const MISSING: Self = Self {
        offset_low: 0,
        selector: 0,
        ist: 0,
        attributes: 0,
        offset_middle: 0,
        offset_high: 0,
        reserved: 0,
    };

    fn interrupt(handler: u64, ist: u8, privilege: u8) -> Self {
        Self {
            offset_low: handler as u16,
            selector: KERNEL_CODE_SELECTOR,
            ist: ist & 0x07,
            attributes: 0x8e | ((privilege & 0x03) << 5),
            offset_middle: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

#[repr(align(16))]
struct IdtStorage(UnsafeCell<[IdtEntry; IDT_ENTRIES]>);

// SAFETY: written only by `init` on the bootstrap processor before any
// other processor loads the table; read by the processor afterwards.
unsafe impl Sync for IdtStorage {}

static IDT: IdtStorage = IdtStorage(UnsafeCell::new([IdtEntry::MISSING; IDT_ENTRIES]));

#[repr(C)]
pub struct InterruptFrame {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    r11: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdi: u64,
    rsi: u64,
    rbp: u64,
    rdx: u64,
    rcx: u64,
    rbx: u64,
    rax: u64,
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
}

impl InterruptFrame {
    /// The interrupted stack pointer: in 64-bit mode the processor always
    /// pushes ss and rsp after rflags, so it is word 20 of the frame.
    fn saved_rsp(&self) -> u64 {
        let base = self as *const InterruptFrame as *const u64;
        // SAFETY: every frame is the one `interrupt_common` builds on top of
        // the processor's own push, so word 20 exists.
        unsafe { core::ptr::read(base.add(20)) }
    }

    fn set_saved_rsp(&mut self, rsp: u64) {
        let base = self as *mut InterruptFrame as *mut u64;
        // SAFETY: as in `saved_rsp`; `iretq` loads it back.
        unsafe { core::ptr::write(base.add(20), rsp) };
    }

    pub fn fork_snapshot(&self) -> Option<user::ForkSnapshot> {
        if self.cs & 3 != 3 {
            return None;
        }
        let rsp = self.saved_rsp();
        Some(user::ForkSnapshot {
            r15: self.r15,
            r14: self.r14,
            r13: self.r13,
            r12: self.r12,
            r11: self.r11,
            r10: self.r10,
            r9: self.r9,
            r8: self.r8,
            rdi: self.rdi,
            rsi: self.rsi,
            rbp: self.rbp,
            rdx: self.rdx,
            rbx: self.rbx,
            rcx: self.rcx,
            rip: self.rip,
            rflags: self.rflags,
            rsp,
        })
    }

    /// The interrupted user context (None when the interrupt hit kernel code).
    fn user_regs(&self) -> Option<user::UserRegs> {
        if self.cs & 3 != 3 {
            return None;
        }
        Some(user::UserRegs {
            rax: self.rax,
            rbx: self.rbx,
            rcx: self.rcx,
            rdx: self.rdx,
            rbp: self.rbp,
            rsi: self.rsi,
            rdi: self.rdi,
            r8: self.r8,
            r9: self.r9,
            r10: self.r10,
            r11: self.r11,
            r12: self.r12,
            r13: self.r13,
            r14: self.r14,
            r15: self.r15,
            rip: self.rip,
            rflags: self.rflags,
            rsp: self.saved_rsp(),
        })
    }

    fn set_user_regs(&mut self, regs: &user::UserRegs) {
        self.rax = regs.rax;
        self.rbx = regs.rbx;
        self.rcx = regs.rcx;
        self.rdx = regs.rdx;
        self.rbp = regs.rbp;
        self.rsi = regs.rsi;
        self.rdi = regs.rdi;
        self.r8 = regs.r8;
        self.r9 = regs.r9;
        self.r10 = regs.r10;
        self.r11 = regs.r11;
        self.r12 = regs.r12;
        self.r13 = regs.r13;
        self.r14 = regs.r14;
        self.r15 = regs.r15;
        self.rip = regs.rip;
        self.rflags = regs.rflags;
        self.set_saved_rsp(regs.rsp);
    }

    /// Timer tick that interrupted a user process: hands it any pending
    /// signal handler. Nonzero means the process must exit (status set).
    fn deliver_user_signal(&mut self) -> u64 {
        let Some(mut regs) = self.user_regs() else {
            return 0;
        };
        match crate::syscall::deliver_async_signal(&mut regs) {
            None => {
                self.set_user_regs(&regs);
                0
            }
            Some(code) => {
                user::set_exit_code(code);
                1
            }
        }
    }

    /// A fault in user mode goes to the process's own handler for the signal
    /// it raises, when it has one. False when nothing was delivered.
    fn deliver_fault(&mut self, signal: u64, code: i32, address: u64) -> bool {
        let Some(mut regs) = self.user_regs() else {
            return false;
        };
        if crate::syscall::deliver_fault_signal(&mut regs, signal, code, address) {
            self.set_user_regs(&regs);
            true
        } else {
            false
        }
    }

    /// A trap or fault of a traced task in user mode goes to its tracer first.
    fn user_trap(&mut self, signal: u64, fault: bool) -> crate::syscall::Trap {
        let Some(mut regs) = self.user_regs() else {
            return crate::syscall::Trap::Fault;
        };
        let outcome = crate::syscall::debug_trap(&mut regs, signal, fault);
        if matches!(outcome, crate::syscall::Trap::Resume) {
            self.set_user_regs(&regs);
        }
        outcome
    }

    pub fn set_return(&mut self, rip: u64, rsp: u64) {
        self.rip = rip;
        self.set_saved_rsp(rsp);
    }
}

macro_rules! vector_without_error {
    ($name:ident, $vector:literal) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name() -> ! {
            naked_asm!(
                "push 0",
                "push {vector}",
                "jmp {common}",
                vector = const $vector,
                common = sym interrupt_common,
            )
        }
    };
}

macro_rules! vector_with_error {
    ($name:ident, $vector:literal) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name() -> ! {
            naked_asm!(
                "push {vector}",
                "jmp {common}",
                vector = const $vector,
                common = sym interrupt_common,
            )
        }
    };
}

#[unsafe(naked)]
/// # Safety
/// Only jumped to from the `vector_*` stubs, with the vector and an error
/// code (real or 0) pushed on top of the processor's frame.
unsafe extern "C" fn interrupt_common() -> ! {
    naked_asm!(
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rbp",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "cld",
        "mov rbx, rsp",
        "mov rcx, rsp",
        "and rsp, -16",
        "sub rsp, 32",
        "call {dispatch}",
        "test rax, rax",
        "jnz {user_return}",
        "mov rsp, rbx",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rbp",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        "add rsp, 16",
        "iretq",
        dispatch = sym aeros_interrupt_dispatch,
        user_return = sym user::return_from_user,
    )
}

vector_without_error!(vector_0, 0);
vector_without_error!(vector_1, 1);
vector_without_error!(vector_2, 2);
vector_without_error!(vector_3, 3);
vector_without_error!(vector_4, 4);
vector_without_error!(vector_5, 5);
vector_without_error!(vector_6, 6);
vector_without_error!(vector_7, 7);
vector_with_error!(vector_8, 8);
vector_without_error!(vector_9, 9);
vector_with_error!(vector_10, 10);
vector_with_error!(vector_11, 11);
vector_with_error!(vector_12, 12);
vector_with_error!(vector_13, 13);
vector_with_error!(vector_14, 14);
vector_without_error!(vector_15, 15);
vector_without_error!(vector_16, 16);
vector_with_error!(vector_17, 17);
vector_without_error!(vector_18, 18);
vector_without_error!(vector_19, 19);
vector_without_error!(vector_20, 20);
vector_with_error!(vector_21, 21);
vector_without_error!(vector_22, 22);
vector_without_error!(vector_23, 23);
vector_without_error!(vector_24, 24);
vector_without_error!(vector_25, 25);
vector_without_error!(vector_26, 26);
vector_without_error!(vector_27, 27);
vector_without_error!(vector_28, 28);
vector_with_error!(vector_29, 29);
vector_with_error!(vector_30, 30);
vector_without_error!(vector_31, 31);
vector_without_error!(vector_32, 32);
vector_without_error!(vector_33, 33);
vector_without_error!(vector_34, 34);
vector_without_error!(vector_35, 35);
vector_without_error!(vector_36, 36);
vector_without_error!(vector_37, 37);
vector_without_error!(vector_38, 38);
vector_without_error!(vector_39, 39);
vector_without_error!(vector_40, 40);
vector_without_error!(vector_41, 41);
vector_without_error!(vector_42, 42);
vector_without_error!(vector_43, 43);
vector_without_error!(vector_44, 44);
vector_without_error!(vector_45, 45);
vector_without_error!(vector_46, 46);
vector_without_error!(vector_47, 47);
vector_without_error!(vector_48, 48);
vector_without_error!(vector_49, 49);
vector_without_error!(vector_50, 50);
vector_without_error!(vector_51, 51);
vector_without_error!(vector_52, 52);
vector_without_error!(vector_53, 53);
vector_without_error!(vector_54, 54);
vector_without_error!(vector_55, 55);
vector_without_error!(vector_128, 128);
vector_without_error!(vector_default, 255);

pub fn init() {
    // SAFETY: runs once on the bootstrap processor before interrupts are on
    // and before any processor loads the table; the PIC ports are masked.
    unsafe {
        arch::outb(0x21, 0xff);
        arch::outb(0xa1, 0xff);
        let entries = &mut *IDT.0.get();
        let default = IdtEntry::interrupt(vector_default as *const () as usize as u64, 0, 0);
        for entry in entries.iter_mut() {
            *entry = default;
        }
        set(entries, 0, vector_0, 0, 0);
        set(entries, 1, vector_1, 0, 0);
        set(entries, 2, vector_2, 0, 0);
        set(entries, 3, vector_3, 0, 3);
        set(entries, 4, vector_4, 0, 3);
        set(entries, 5, vector_5, 0, 0);
        set(entries, 6, vector_6, 0, 0);
        set(entries, 7, vector_7, 0, 0);
        set(entries, 8, vector_8, 1, 0);
        set(entries, 9, vector_9, 0, 0);
        set(entries, 10, vector_10, 0, 0);
        set(entries, 11, vector_11, 0, 0);
        set(entries, 12, vector_12, 0, 0);
        set(entries, 13, vector_13, 0, 0);
        set(entries, 14, vector_14, 0, 0);
        set(entries, 15, vector_15, 0, 0);
        set(entries, 16, vector_16, 0, 0);
        set(entries, 17, vector_17, 0, 0);
        set(entries, 18, vector_18, 0, 0);
        set(entries, 19, vector_19, 0, 0);
        set(entries, 20, vector_20, 0, 0);
        set(entries, 21, vector_21, 0, 0);
        set(entries, 22, vector_22, 0, 0);
        set(entries, 23, vector_23, 0, 0);
        set(entries, 24, vector_24, 0, 0);
        set(entries, 25, vector_25, 0, 0);
        set(entries, 26, vector_26, 0, 0);
        set(entries, 27, vector_27, 0, 0);
        set(entries, 28, vector_28, 0, 0);
        set(entries, 29, vector_29, 0, 0);
        set(entries, 30, vector_30, 0, 0);
        set(entries, 31, vector_31, 0, 0);
        set(entries, 32, vector_32, 0, 0);
        set(entries, 33, vector_33, 0, 0);
        set(entries, 34, vector_34, 0, 0);
        set(entries, 35, vector_35, 0, 0);
        set(entries, 36, vector_36, 0, 0);
        set(entries, 37, vector_37, 0, 0);
        set(entries, 38, vector_38, 0, 0);
        set(entries, 39, vector_39, 0, 0);
        set(entries, 40, vector_40, 0, 0);
        set(entries, 41, vector_41, 0, 0);
        set(entries, 42, vector_42, 0, 0);
        set(entries, 43, vector_43, 0, 0);
        set(entries, 44, vector_44, 0, 0);
        set(entries, 45, vector_45, 0, 0);
        set(entries, 46, vector_46, 0, 0);
        set(entries, 47, vector_47, 0, 0);
        set(entries, 48, vector_48, 0, 0);
        set(entries, 49, vector_49, 0, 0);
        set(entries, 50, vector_50, 0, 0);
        set(entries, 51, vector_51, 0, 0);
        set(entries, 52, vector_52, 0, 0);
        set(entries, 53, vector_53, 0, 0);
        set(entries, 54, vector_54, 0, 0);
        set(entries, 55, vector_55, 0, 0);
        set(entries, 128, vector_128, 0, 3);
    }
    load();
}

pub fn load() {
    let pointer = DescriptorTablePointer {
        limit: (core::mem::size_of::<[IdtEntry; IDT_ENTRIES]>() - 1) as u16,
        base: IDT.0.get() as u64,
    };
    // SAFETY: the table is a static that `init` filled with valid gates.
    unsafe {
        asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
    }
}

pub fn self_test() -> bool {
    BREAKPOINT_HIT.store(false, Ordering::Release);
    // SAFETY: vector 3 has a handler that just records the hit.
    unsafe {
        asm!("int3", options(nomem, nostack));
    }
    BREAKPOINT_HIT.load(Ordering::Acquire)
}

extern "C" fn aeros_interrupt_dispatch(frame: *mut InterruptFrame) -> u64 {
    // SAFETY (here and in `interrupt_inner`): `interrupt_common` passes the
    // frame it just built on this processor's stack; it outlives the call.
    let from_user = unsafe { (*frame).cs } & 3 == 3;
    if !from_user || !crate::kernel_lock::active() {
        return interrupt_inner(frame);
    }
    // SAFETY: as above.
    if unsafe { (*frame).vector } == 48 && crate::scheduler::skip_tick() {
        LOCAL_TIMER_TICKS.fetch_add(1, Ordering::Release);
        crate::arch::apic::end_interrupt();
        return 0;
    }
    // A processor trapped out of user mode while user tasks run on several:
    // take the kernel lock and make its task the live one.
    let entry = crate::scheduler::enter_from_user();
    if entry.kill != 0 {
        // The task ends without the handler running, so the interrupt that
        // caught it must still be acknowledged or its line stays blocked.
        // SAFETY: as above.
        let vector = unsafe { (*frame).vector };
        match vector {
            32..=47 => end_legacy_interrupt(vector as u8),
            48..=254 => crate::arch::apic::end_interrupt(),
            _ => {}
        }
        user::set_exit_code(128 + u64::from(entry.kill));
        return 1;
    }
    let result = interrupt_inner(frame);
    if result == 0 {
        let killed = crate::scheduler::take_kill_pending();
        if killed != 0 {
            user::set_exit_code(128 + u64::from(killed));
            return 1;
        }
        crate::scheduler::leave_to_user();
    }
    result
}

fn interrupt_inner(frame: *mut InterruptFrame) -> u64 {
    // SAFETY: see `aeros_interrupt_dispatch`.
    let frame = unsafe { &mut *frame };
    #[cfg(feature = "screen-log")]
    {
        if let Some(count) = VECTOR_COUNTS.get(frame.vector as usize) {
            count.fetch_add(1, Ordering::Relaxed);
        }
        if frame.vector == 2 && NMI_WANTED.swap(false, Ordering::AcqRel) {
            let rsp = frame.saved_rsp();
            for (index, slot) in NMI_STACK.iter().enumerate() {
                let address = rsp.wrapping_add(index as u64 * 8);
                let value = if super::paging::kernel_range_mapped(address, 8) {
                    // SAFETY: checked mapped just above.
                    unsafe { core::ptr::read_volatile(address as *const u64) }
                } else {
                    0
                };
                slot.store(value, Ordering::Release);
            }
            NMI_FLAGS.store(frame.rflags, Ordering::Release);
            NMI_RIP.store(frame.rip, Ordering::Release);
            return 0;
        }
    }
    match frame.vector {
        1 | 3 if frame.cs & 3 == 3 && crate::scheduler::is_traced() => {
            match frame.user_trap(5, false) {
                crate::syscall::Trap::Exit(code) => {
                    user::set_exit_code(code);
                    1
                }
                _ => 0,
            }
        }
        3 => {
            BREAKPOINT_HIT.store(true, Ordering::Release);
            0
        }
        32 => {
            TIMER_TICKS.fetch_add(1, Ordering::Release);
            end_legacy_interrupt(32);
            if !crate::kernel_lock::active() || frame.cs & 3 == 3 {
                crate::scheduler::account_tick(frame.cs & 3 == 3);
                crate::scheduler::on_timer_tick();
            }
            crate::time::tick();
            crate::kmod_api::tick();
            frame.deliver_user_signal()
        }
        33..=47 => {
            end_legacy_interrupt(frame.vector as u8);
            0
        }
        48 => {
            #[cfg(feature = "serial-stamps")]
            crate::serial::sample(frame.rip);
            LOCAL_TIMER_TICKS.fetch_add(1, Ordering::Release);
            crate::arch::apic::end_interrupt();
            // The Linux guest's core: its tick only makes the guest exit so
            // the hypervisor can deliver interrupts; it must not schedule.
            // By APIC id: the guest rewrites TSC_AUX, which `this_cpu` reads.
            if crate::smp::current_logical().is_some_and(|cpu| {
                cpu < 64 && TICK_ONLY_CPUS.load(Ordering::Acquire) & (1 << cpu) != 0
            }) {
                return 0;
            }
            // With user tasks on several processors only the tick that caught
            // a task in user mode preempts (that processor holds the kernel
            // lock then), and only the bootstrap processor keeps the clock.
            if !crate::kernel_lock::active() || frame.cs & 3 == 3 {
                crate::scheduler::account_tick(frame.cs & 3 == 3);
                crate::scheduler::on_timer_tick();
            }
            if crate::kernel_lock::this_cpu() == 0 {
                crate::time::tick();
                crate::audio::tick();
            }
            frame.deliver_user_signal()
        }
        49 => {
            IPI_ACKS.fetch_add(1, Ordering::Release);
            crate::arch::apic::end_interrupt();
            0
        }
        50 => {
            IOAPIC_TIMER_TICKS.fetch_add(1, Ordering::Release);
            crate::arch::apic::end_interrupt();
            0
        }
        51 => {
            crate::arch::apic::end_interrupt();
            crate::smp::handle_work_ipi();
            if frame.cs & 3 == 3 && crate::kernel_lock::active() {
                frame.deliver_user_signal()
            } else {
                0
            }
        }
        52 => {
            crate::keyboard::handle_interrupt();
            crate::arch::apic::end_interrupt();
            0
        }
        53 => {
            crate::mouse::handle_interrupt();
            crate::arch::apic::end_interrupt();
            0
        }
        54 => {
            crate::acpi_events::handle_interrupt();
            crate::arch::apic::end_interrupt();
            0
        }
        // `apic::GUEST_KICK`: stopping the guest was all it was for.
        55 => {
            crate::arch::apic::end_interrupt();
            0
        }
        255 => 0,
        128 => {
            let arguments = [
                frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9,
            ];
            match crate::syscall::dispatch(frame.rax, arguments) {
                crate::syscall::BootstrapResult::Return(value) => {
                    frame.rax = value;
                    0
                }
                crate::syscall::BootstrapResult::Exit(code) => {
                    user::set_exit_code(code);
                    1
                }
                crate::syscall::BootstrapResult::Fork => {
                    let child = frame
                        .fork_snapshot()
                        .and_then(|snapshot| crate::scheduler::fork_current_user_task(&snapshot));
                    frame.rax = child.unwrap_or(u64::MAX);
                    0
                }
                crate::syscall::BootstrapResult::Exec { bytes, length } => {
                    match crate::scheduler::exec_current_user_task(&bytes[..length]) {
                        Some((entry, stack_top)) => {
                            frame.set_return(entry, stack_top);
                        }
                        None => {
                            frame.rax = 0u64.wrapping_sub(8);
                        }
                    }
                    0
                }
                crate::syscall::BootstrapResult::ExecPath { bytes, length } => {
                    let loaded = core::str::from_utf8(&bytes[..length])
                        .ok()
                        .and_then(|path| crate::vfs::file(path).ok().map(|file| (path, file)));
                    match loaded {
                        None => frame.rax = 0u64.wrapping_sub(2),
                        Some((path, file)) => {
                            match crate::scheduler::exec_current_user_task_path(file.data, path) {
                                Some((entry, stack_top)) => frame.set_return(entry, stack_top),
                                None => frame.rax = 0u64.wrapping_sub(8),
                            }
                        }
                    }
                    0
                }
                crate::syscall::BootstrapResult::Wait { pid } => {
                    frame.rax = match crate::scheduler::wait_for_child(pid) {
                        Some(status) => status,
                        None => 0u64.wrapping_sub(10),
                    };
                    0
                }
                crate::syscall::BootstrapResult::Kill { pid } => {
                    frame.rax = match crate::scheduler::kill_task(pid) {
                        Ok(()) => 0,
                        Err(()) => 0u64.wrapping_sub(3),
                    };
                    0
                }
                crate::syscall::BootstrapResult::CurrentId => {
                    frame.rax = crate::scheduler::current_task_id();
                    0
                }
                crate::syscall::BootstrapResult::ParentId => {
                    frame.rax = crate::scheduler::current_parent_id();
                    0
                }
                crate::syscall::BootstrapResult::Grow { pages } => {
                    frame.rax = match crate::scheduler::grow_current_heap(pages) {
                        Some(brk) => brk,
                        None => 0u64.wrapping_sub(12),
                    };
                    0
                }
                crate::syscall::BootstrapResult::Write { bytes, length } => {
                    for byte in &bytes[..length] {
                        crate::serial::byte(*byte);
                    }
                    frame.rax = length as u64;
                    0
                }
            }
        }
        _ => {
            let fault_address = if frame.vector == 14 { read_cr2() } else { 0 };
            if frame.vector == 14
                && frame.error & 1 == 0
                && (super::paging::handle_demand_fault(fault_address)
                    || crate::scheduler::handle_swap_fault_current(fault_address)
                    || crate::scheduler::handle_stack_growth_fault_current(fault_address))
            {
                return 0;
            }
            // Write to a present, read-only page: copy-on-write after fork().
            // Ring-0 writes (copy_to_user into a shared page) land here too.
            if frame.vector == 14
                && frame.error & 3 == 3
                && crate::scheduler::handle_cow_fault_current(fault_address)
            {
                return 0;
            }
            if frame.cs & 3 == 3 && frame.vector < 32 && crate::scheduler::is_traced() {
                let signal = match frame.vector {
                    0 | 16 | 19 => 8,
                    6 => 4,
                    17 => 7,
                    _ => 11,
                };
                match frame.user_trap(signal, true) {
                    crate::syscall::Trap::Resume => return 0,
                    crate::syscall::Trap::Exit(code) => {
                        user::set_exit_code(code);
                        return 1;
                    }
                    crate::syscall::Trap::Fault => {}
                }
            }
            if frame.cs & 3 == 3 && frame.vector < 32 {
                let (signal, code) = match frame.vector {
                    0 => (8, 1),
                    16 | 19 => (8, 0),
                    6 => (4, 1),
                    17 => (7, 1),
                    14 => (11, if frame.error & 1 == 0 { 1 } else { 2 }),
                    _ => (11, 0x80),
                };
                if frame.deliver_fault(signal, code, fault_address) {
                    return 0;
                }
                #[cfg(feature = "boot-test")]
                serial::format(format_args!(
                    "AEROS_USER_FAULT task={} vector={} error={:#x} address={:#x} rip={:#x}\n",
                    crate::scheduler::current_task_id(),
                    frame.vector,
                    frame.error,
                    fault_address,
                    frame.rip
                ));
                #[cfg(feature = "boot-test")]
                {
                    let skip = crate::trace::total().min(64).saturating_sub(6) as usize;
                    let mut index = 0usize;
                    crate::trace::for_each(|entry| {
                        if index >= skip {
                            serial::format(format_args!(
                                "AEROS_FAULT_TRACE pid={} {}({}) arg0={:#x}\n",
                                entry.task,
                                crate::syscall::linux_syscall_name(entry.number),
                                entry.number,
                                entry.argument
                            ));
                        }
                        index += 1;
                    });
                }
                crate::crash::record(
                    crate::scheduler::current_task_id(),
                    frame.vector,
                    frame.error,
                    fault_address,
                    frame.rip,
                );
                user::terminate_fault(frame.vector, frame.error, fault_address);
                return 1;
            }
            let saved_rsp = frame.saved_rsp();
            serial::format(format_args!(
                "AEROS_EXCEPTION vector={} error={:#x} rip={:#x} cs={:#x} rflags={:#x} cr2={:#x} rsp={:#x}\n",
                frame.vector,
                frame.error,
                frame.rip,
                frame.cs,
                frame.rflags,
                fault_address,
                saved_rsp
            ));
            // A few words of the interrupted stack: what called into here.
            // Only a mapped stack: a fault on a bad one must not fault again.
            if saved_rsp & 7 == 0 && super::paging::kernel_range_mapped(saved_rsp, 64) {
                let mut words = [0u64; 8];
                for (index, word) in words.iter_mut().enumerate() {
                    // SAFETY: the 64 bytes were checked mapped above.
                    *word = unsafe {
                        core::ptr::read_volatile((saved_rsp as usize as *const u64).add(index))
                    };
                }
                serial::format(format_args!(
                    "AEROS_EXCEPTION_STACK {words:x?}
"
                ));
            }
            serial::format(format_args!(
                "AEROS_EXCEPTION_CPU cpu={} apic={} task={} rax={:#x} rbx={:#x} rcx={:#x} rdx={:#x} rsi={:#x} rdi={:#x} rbp={:#x} r12={:#x} r15={:#x}\n",
                crate::kernel_lock::this_cpu(),
                crate::arch::apic::current_id(),
                crate::scheduler::current_task_id(),
                frame.rax,
                frame.rbx,
                frame.rcx,
                frame.rdx,
                frame.rsi,
                frame.rdi,
                frame.rbp,
                frame.r12,
                frame.r15
            ));
            // The panic handler puts the details on the screen.
            panic!(
                "CPU exception {} (error {:#x}) in the kernel at {:#x}, address {:#x}",
                frame.vector, frame.error, frame.rip, fault_address
            );
        }
    }
}

pub fn timer_self_test(frequency: u32, required_ticks: u64) -> Option<u64> {
    if required_ticks == 0 || !start_legacy_timer(frequency) {
        return None;
    }
    while TIMER_TICKS.load(Ordering::Acquire) < required_ticks {
        // SAFETY: the timer under test wakes the halt.
        unsafe {
            asm!("hlt", options(nomem, nostack));
        }
    }
    stop_legacy_timer();
    Some(TIMER_TICKS.load(Ordering::Acquire))
}

pub fn reset_local_timer_ticks() {
    LOCAL_TIMER_TICKS.store(0, Ordering::Release);
}

pub fn local_timer_ticks() -> u64 {
    LOCAL_TIMER_TICKS.load(Ordering::Acquire)
}

pub fn reset_ipi_acks() {
    IPI_ACKS.store(0, Ordering::Release);
}

pub fn ipi_acks() -> u64 {
    IPI_ACKS.load(Ordering::Acquire)
}

pub fn ioapic_timer_self_test(frequency: u32, required_ticks: u64) -> Option<u64> {
    if required_ticks == 0 || !(19..=1_193_182).contains(&frequency) {
        return None;
    }
    IOAPIC_TIMER_TICKS.store(0, Ordering::Release);
    let divisor = (1_193_182u32 / frequency).clamp(1, u16::MAX as u32) as u16;
    // SAFETY: the legacy PIC and PIT ports, which only this code drives.
    unsafe {
        arch::outb(0x21, 0xff);
        arch::outb(0xa1, 0xff);
        arch::outb(0x43, 0x36);
        arch::outb(0x40, divisor as u8);
        arch::outb(0x40, (divisor >> 8) as u8);
        asm!("sti", options(nomem, nostack, preserves_flags));
    }
    let start = crate::time::monotonic_nanoseconds();
    while IOAPIC_TIMER_TICKS.load(Ordering::Acquire) < required_ticks {
        if crate::time::monotonic_nanoseconds().wrapping_sub(start) > 500_000_000 {
            arch::disable_interrupts();
            return None;
        }
        // SAFETY: the timer under test wakes the halt.
        unsafe {
            asm!("hlt", options(nomem, nostack));
        }
    }
    arch::disable_interrupts();
    Some(IOAPIC_TIMER_TICKS.load(Ordering::Acquire))
}

pub fn start_legacy_timer(frequency: u32) -> bool {
    if !(19..=1_193_182).contains(&frequency) {
        return false;
    }
    let divisor = (1_193_182u32 / frequency).clamp(1, u16::MAX as u32) as u16;
    TIMER_TICKS.store(0, Ordering::Release);
    // SAFETY: as in `ioapic_timer_self_test`.
    unsafe {
        remap_legacy_pic();
        arch::outb(0x21, 0xfe);
        arch::outb(0xa1, 0xff);
        arch::outb(0x43, 0x36);
        arch::outb(0x40, divisor as u8);
        arch::outb(0x40, (divisor >> 8) as u8);
        asm!("sti", options(nomem, nostack, preserves_flags));
    }
    true
}

pub fn stop_legacy_timer() {
    // SAFETY: as in `ioapic_timer_self_test`.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
        arch::outb(0x21, 0xff);
    }
}

/// # Safety
/// `handler` must be an entry stub built by the `vector_*` macros.
unsafe fn set(
    entries: &mut [IdtEntry; IDT_ENTRIES],
    vector: usize,
    handler: unsafe extern "C" fn() -> !,
    ist: u8,
    privilege: u8,
) {
    entries[vector] = IdtEntry::interrupt(handler as *const () as usize as u64, ist, privilege);
}

fn end_legacy_interrupt(vector: u8) {
    // SAFETY: end-of-interrupt to the legacy PIC.
    unsafe {
        if vector >= 40 {
            arch::outb(0xa0, 0x20);
        }
        arch::outb(0x20, 0x20);
    }
}

/// # Safety
/// Moves the legacy PIC's vectors to 32..48; the caller has interrupts off.
unsafe fn remap_legacy_pic() {
    // SAFETY: the caller's.
    unsafe {
        arch::outb(0x20, 0x11);
        io_wait();
        arch::outb(0xa0, 0x11);
        io_wait();
        arch::outb(0x21, 0x20);
        io_wait();
        arch::outb(0xa1, 0x28);
        io_wait();
        arch::outb(0x21, 0x04);
        io_wait();
        arch::outb(0xa1, 0x02);
        io_wait();
        arch::outb(0x21, 0x01);
        io_wait();
        arch::outb(0xa1, 0x01);
        io_wait();
    }
}

/// # Safety
/// None beyond port 0x80 being the unused POST port.
unsafe fn io_wait() {
    // SAFETY: a write to the unused POST port, only to wait.
    unsafe {
        arch::outb(0x80, 0);
    }
}

fn read_cr2() -> u64 {
    let address: u64;
    // SAFETY: reading CR2 has no side effects.
    unsafe {
        asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags));
    }
    address
}
