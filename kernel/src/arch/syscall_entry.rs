use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::CpuInfo;

use super::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use super::user;

const EFER: u32 = 0xc000_0080;
const STAR: u32 = 0xc000_0081;
const LSTAR: u32 = 0xc000_0082;
const FMASK: u32 = 0xc000_0084;
const EFER_SCE: u64 = 1;
const KERNEL_CODE: u64 = 0x08;
const USER_STAR_BASE: u64 = 0x13;
const MASKED_FLAGS: u64 = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 18);
const SYSCALL_STACK_SIZE: usize = 32 * 1024;
const MAX_CPUS: usize = crate::acpi::MAX_PROCESSORS;
const FS_BASE: u32 = 0xc000_0100;
const GS_BASE: u32 = 0xc000_0101;
const KERNEL_GS_BASE: u32 = 0xc000_0102;

#[repr(align(16))]
struct SyscallStack(UnsafeCell<[u8; SYSCALL_STACK_SIZE]>);

#[repr(C, align(64))]
struct CpuLocal {
    kernel_rsp: UnsafeCell<u64>,
    user_rsp: UnsafeCell<u64>,
    logical: UnsafeCell<u64>,
    /// Registers for the `iretq` return (syscall return code 2): rcx, r11,
    /// rip, rsp, rflags, at gs offsets 24..64.
    iret: [UnsafeCell<u64>; 5],
}

// SAFETY: each processor only uses its own entry (indexed by its logical
// number), from its own syscall path or while it is being brought up.
unsafe impl Sync for SyscallStack {}
// SAFETY: as for `SyscallStack`.
unsafe impl Sync for CpuLocal {}

static SYSCALL_STACKS: [SyscallStack; MAX_CPUS] =
    [const { SyscallStack(UnsafeCell::new([0; SYSCALL_STACK_SIZE])) }; MAX_CPUS];
static CPU_LOCALS: [CpuLocal; MAX_CPUS] = [const {
    CpuLocal {
        kernel_rsp: UnsafeCell::new(0),
        user_rsp: UnsafeCell::new(0),
        logical: UnsafeCell::new(0),
        iret: [const { UnsafeCell::new(0) }; 5],
    }
}; MAX_CPUS];
static READY: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub struct SyscallEntryState {
    pub supported: bool,
    pub sce: bool,
    pub target_valid: bool,
    pub flags_masked: bool,
    pub verified: bool,
}

pub fn init(cpu: &CpuInfo) -> SyscallEntryState {
    init_for_cpu(0, cpu)
}

pub fn init_for_cpu(logical: usize, cpu: &CpuInfo) -> SyscallEntryState {
    if !cpu.syscall {
        return SyscallEntryState {
            supported: false,
            sce: false,
            target_valid: false,
            flags_masked: false,
            verified: false,
        };
    }
    if logical >= MAX_CPUS {
        return SyscallEntryState {
            supported: true,
            sce: false,
            target_valid: false,
            flags_masked: false,
            verified: false,
        };
    }
    // SAFETY: only the address is taken; `add` stays one past the array.
    let stack_top = unsafe {
        (*SYSCALL_STACKS[logical].0.get())
            .as_ptr()
            .add(SYSCALL_STACK_SIZE) as u64
    } & !15;
    // SAFETY: this processor's own entry, before its `syscall` path is armed.
    unsafe {
        *CPU_LOCALS[logical].kernel_rsp.get() = stack_top;
        *CPU_LOCALS[logical].user_rsp.get() = 0;
        *CPU_LOCALS[logical].logical.get() = logical as u64;
    }
    let star = (USER_STAR_BASE << 48) | (KERNEL_CODE << 32);
    // SAFETY: points `syscall` at `syscall_entry` with this processor's own
    // `CpuLocal` in KERNEL_GS_BASE, which the entry swaps in first.
    unsafe {
        write_msr(GS_BASE, 0);
        write_msr(
            KERNEL_GS_BASE,
            &CPU_LOCALS[logical] as *const CpuLocal as u64,
        );
        write_msr(EFER, read_msr(EFER) | EFER_SCE);
        write_msr(STAR, star);
        write_msr(LSTAR, syscall_entry as *const () as usize as u64);
        write_msr(FMASK, MASKED_FLAGS);
    }
    let efer = read_msr(EFER);
    let observed_star = read_msr(STAR);
    let observed_target = read_msr(LSTAR);
    let observed_mask = read_msr(FMASK);
    let sce = efer & EFER_SCE != 0;
    let target_valid =
        observed_star == star && observed_target == syscall_entry as *const () as usize as u64;
    let flags_masked = observed_mask & MASKED_FLAGS == MASKED_FLAGS;
    let gs_valid = read_msr(GS_BASE) == 0
        && read_msr(KERNEL_GS_BASE) == &CPU_LOCALS[logical] as *const CpuLocal as u64;
    let verified = sce && target_valid && flags_masked && gs_valid;
    if verified {
        READY.fetch_or(1 << logical, Ordering::AcqRel);
    }
    SyscallEntryState {
        supported: true,
        sce,
        target_valid,
        flags_masked,
        verified,
    }
}

/// Points this CPU's `syscall` entry at a task-private kernel stack (or back
/// at the default one for `None`), so a task that blocks inside a syscall
/// keeps its saved frame intact while other tasks run their own syscalls.
pub fn set_syscall_stack(logical: usize, top: Option<u64>) {
    if logical >= MAX_CPUS {
        return;
    }
    // SAFETY: only the address is taken, as in `init_for_cpu`.
    let top = top.unwrap_or_else(|| unsafe {
        (*SYSCALL_STACKS[logical].0.get())
            .as_ptr()
            .add(SYSCALL_STACK_SIZE) as u64
    }) & !15;
    // SAFETY: called by this processor for itself, with interrupts off, so its
    // syscall entry isn't reading the slot.
    unsafe {
        *CPU_LOCALS[logical].kernel_rsp.get() = top;
    }
}

/// Queues a full-register return to user mode for the syscall that is
/// finishing on this CPU (the dispatcher then returns 2): `sysret` can't
/// restore rcx/r11, so an asynchronously interrupted context comes back
/// through `iretq` instead. Only valid inside a syscall (kernel GS active).
pub fn set_iret_return(rcx: u64, r11: u64, rip: u64, rsp: u64, rflags: u64) {
    let logical: u64;
    // SAFETY: inside the syscall entry, GS holds this CPU's `CpuLocal`, whose
    // slot 2 is its logical index.
    unsafe {
        asm!("mov {}, gs:[16]", out(reg) logical, options(nostack, preserves_flags));
    }
    let Some(local) = CPU_LOCALS.get(logical as usize) else {
        return;
    };
    for (slot, value) in local.iret.iter().zip([rcx, r11, rip, rsp, rflags]) {
        // SAFETY: this processor's own entry, read only by its own return path.
        unsafe { *slot.get() = value };
    }
}

pub fn ready_mask() -> u64 {
    READY.load(Ordering::Acquire)
}

pub fn set_user_gs_base(address: u64) {
    // SAFETY: the user's GS base sits in KERNEL_GS_BASE while in the kernel;
    // `swapgs` on the way out makes it live.
    unsafe {
        write_msr(KERNEL_GS_BASE, address);
    }
}

pub fn user_gs_base() -> u64 {
    read_msr(KERNEL_GS_BASE)
}

pub fn reset_user_bases() {
    // SAFETY: the kernel doesn't use FS, and GS is 0 while in the kernel.
    unsafe {
        write_msr(FS_BASE, 0);
        write_msr(GS_BASE, 0);
    }
}

/// # Safety
/// Only entered by the `syscall` instruction (LSTAR), from user mode.
#[unsafe(naked)]
unsafe extern "C" fn syscall_entry() -> ! {
    naked_asm!(
        "swapgs",
        "mov qword ptr gs:[8], rsp",
        "mov rsp, qword ptr gs:[0]",
        "push r11",
        "push rcx",
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "push r9",
        "push r8",
        "push r10",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rax",
        "mov rbx, rsp",
        "mov rcx, rsp",
        "and rsp, -16",
        "sub rsp, 32",
        "call {dispatch}",
        "cmp rax, 2",
        "je 2f",
        "test rax, rax",
        "jnz {process_exit}",
        "mov rsp, rbx",
        "pop rax",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop r10",
        "pop r8",
        "pop r9",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "pop rcx",
        "pop r11",
        "mov rsp, qword ptr gs:[8]",
        "swapgs",
        "sysretq",
        "2:",
        "mov rsp, rbx",
        "pop rax",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop r10",
        "pop r8",
        "pop r9",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "add rsp, 16",
        "push {user_data}",
        "push qword ptr gs:[48]",
        "push qword ptr gs:[56]",
        "push {user_code}",
        "push qword ptr gs:[40]",
        "mov rcx, qword ptr gs:[24]",
        "mov r11, qword ptr gs:[32]",
        "swapgs",
        "iretq",
        user_data = const USER_DATA_SELECTOR,
        user_code = const USER_CODE_SELECTOR,
        dispatch = sym crate::syscall::aeros_linux_syscall_dispatch,
        process_exit = sym syscall_process_exit,
    )
}

/// # Safety
/// Only jumped to from `syscall_entry`, with the user's GS still live.
#[unsafe(naked)]
unsafe extern "C" fn syscall_process_exit() -> ! {
    naked_asm!("swapgs", "jmp {}", sym user::return_from_user)
}

fn read_msr(register: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: only called with MSRs every x86-64 processor has.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") register,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    low as u64 | (high as u64) << 32
}

/// # Safety
/// The caller knows what the new value of `register` does to the processor.
unsafe fn write_msr(register: u32, value: u64) {
    // SAFETY: the caller's.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") register,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nostack, preserves_flags)
        );
    }
}
