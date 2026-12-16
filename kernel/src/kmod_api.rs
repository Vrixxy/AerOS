//! The part of the Linux 6.12 kernel API that AerOS provides to `.ko`
//! modules (`export`). Structures a module owns (mutexes, spinlocks, lists)
//! are used only within the size Linux gives them (`kmod_layout`). Module
//! code runs one call at a time (see `kmod::in_linux_context`), so locks
//! guard against its interrupt handlers, not other cores.

use alloc::string::String;
use core::sync::atomic::{AtomicU64, Ordering};

/// Linux's tick rate in Debian's build, and `jiffies`' starting value
/// (INITIAL_JIFFIES: wraps 5 minutes after boot, catching bad comparisons).
const HZ: u64 = 250;
const INITIAL_JIFFIES: u64 = (-300i64 * HZ as i64) as u32 as u64;
/// `jiffies`, read by modules straight from memory; kept current by the
/// timer interrupt (`tick`).
static JIFFIES: AtomicU64 = AtomicU64::new(INITIAL_JIFFIES);

/// From the timer interrupt and before module code runs.
pub fn tick() {
    let now = crate::time::monotonic_nanoseconds() / (1_000_000_000 / HZ);
    JIFFIES.store(INITIAL_JIFFIES.wrapping_add(now), Ordering::Relaxed);
}

/// Offset of `pcpu_hot` (its first field is `current_task`) in the per-CPU
/// area GS points at while module code runs; `kmod` fills it.
pub const PCPU_HOT: u64 = 0x100;

// --- Varargs: the six integer argument registers are spilled and handed,
// --- with where the caller's stack arguments start, to a Rust function.

macro_rules! varargs {
    ($($name:ident => $target:ident),* $(,)?) => {
        $(core::arch::global_asm!(
            concat!(stringify!($name), ":"),
            "sub rsp, 56",
            "mov [rsp], rdi",
            "mov [rsp + 8], rsi",
            "mov [rsp + 16], rdx",
            "mov [rsp + 24], rcx",
            "mov [rsp + 32], r8",
            "mov [rsp + 40], r9",
            "mov rdi, rsp",
            "lea rsi, [rsp + 64]",
            concat!("call {", stringify!($target), "}"),
            "add rsp, 56",
            "ret",
            $target = sym $target,
        );)*
        unsafe extern "sysv64" {
            $(fn $name();)*
        }
    };
}

varargs!(
    kmod_alloc_workqueue => alloc_workqueue_entry,
    kmod_printk => printk_entry,
    kmod_dev_printk => dev_printk_entry,
    kmod_snprintf => snprintf_entry,
    kmod_scnprintf => scnprintf_entry,
    kmod_sprintf => sprintf_entry,
    kmod_kasprintf => kasprintf_entry,
);

core::arch::global_asm!("kmod_ret:", "ret", "kmod_ret_zero:", "xor eax, eax", "ret",);

unsafe extern "sysv64" {
    fn kmod_ret();
    fn kmod_ret_zero();
}

/// Where a format's arguments come from: spilled registers then the stack,
/// or a SysV `va_list`.
enum Arguments {
    Spilled {
        registers: *const u64,
        stack: *const u64,
        next: usize,
    },
    List(*mut VaList),
}

#[repr(C)]
struct VaList {
    gp_offset: u32,
    fp_offset: u32,
    overflow: *const u64,
    saved: *const u8,
}

const MAX_ARGUMENTS: usize = 32;

impl Arguments {
    fn spilled(registers: *const u64, stack: *const u64, first: usize) -> Self {
        Arguments::Spilled {
            registers,
            stack,
            next: first,
        }
    }

    fn next(&mut self) -> u64 {
        match self {
            Arguments::Spilled {
                registers,
                stack,
                next,
            } => {
                let index = *next;
                *next += 1;
                // SAFETY: six spilled registers, then the caller's stack
                // arguments; a module reads only what its format names
                // (capped at MAX_ARGUMENTS).
                unsafe {
                    if index < 6 {
                        *registers.add(index)
                    } else if index < MAX_ARGUMENTS {
                        *stack.add(index - 6)
                    } else {
                        0
                    }
                }
            }
            // SAFETY: a module's `va_list`, laid out by its compiler.
            Arguments::List(list) => unsafe {
                let list = &mut **list;
                if list.gp_offset < 48 {
                    let value = *(list.saved.add(list.gp_offset as usize) as *const u64);
                    list.gp_offset += 8;
                    value
                } else {
                    let value = *list.overflow;
                    list.overflow = list.overflow.add(1);
                    value
                }
            },
        }
    }
}

/// # Safety
/// `pointer` must be readable up to its NUL or `limit` bytes.
pub(crate) unsafe fn c_str<'a>(pointer: *const u8, limit: usize) -> &'a [u8] {
    if pointer.is_null() {
        return b"(null)";
    }
    let mut length = 0;
    // SAFETY: the caller's contract.
    while length < limit && unsafe { *pointer.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: the `length` bytes just read.
    unsafe { core::slice::from_raw_parts(pointer, length) }
}

/// Linux's printf: `%d %i %u %x %X %o %s %c %p %%`, `h`/`l`/`ll`/`z`/`t`
/// sizes, `-`/`0`/`+`/` `/`#` flags, widths and precisions (`*` too);
/// `%p` extensions are consumed and printed as the plain pointer.
fn format(format: &[u8], arguments: &mut Arguments) -> String {
    let mut out = String::new();
    let mut bytes = format.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte as char);
            continue;
        }
        let (mut left, mut zero, mut plus, mut alternate) = (false, false, false, false);
        let mut width = 0usize;
        let mut precision: Option<usize> = None;
        let mut size = 0u8;
        while let Some(&flag) = bytes.peek() {
            match flag {
                b'-' => left = true,
                b'0' => zero = true,
                b'+' | b' ' => plus = flag == b'+',
                b'#' => alternate = true,
                _ => break,
            }
            bytes.next();
        }
        while let Some(&digit) = bytes.peek() {
            match digit {
                b'0'..=b'9' => width = (width * 10 + (digit - b'0') as usize).min(256),
                b'*' => width = (arguments.next() as i32).unsigned_abs().min(256) as usize,
                _ => break,
            }
            bytes.next();
        }
        if bytes.peek() == Some(&b'.') {
            bytes.next();
            let mut value = 0usize;
            while let Some(&digit) = bytes.peek() {
                match digit {
                    b'0'..=b'9' => value = (value * 10 + (digit - b'0') as usize).min(4096),
                    b'*' => value = (arguments.next() as i32).clamp(0, 4096) as usize,
                    _ => break,
                }
                bytes.next();
            }
            precision = Some(value);
        }
        while let Some(&modifier) = bytes.peek() {
            match modifier {
                b'h' => size = if size == 1 { 2 } else { 1 },
                b'l' | b'z' | b't' | b'j' => size = 8,
                _ => break,
            }
            bytes.next();
        }
        let sign_extend = |value: u64| match size {
            1 => value as i16 as i64,
            2 => value as i8 as i64,
            8 => value as i64,
            _ => value as i32 as i64,
        };
        let truncate = |value: u64| match size {
            1 => value as u16 as u64,
            2 => value as u8 as u64,
            8 => value,
            _ => value as u32 as u64,
        };
        let text = match bytes.next() {
            Some(b'd') | Some(b'i') => {
                let value = sign_extend(arguments.next());
                if plus && value >= 0 {
                    alloc::format!("+{value}")
                } else {
                    alloc::format!("{value}")
                }
            }
            Some(b'u') => alloc::format!("{}", truncate(arguments.next())),
            Some(b'x') if alternate => alloc::format!("{:#x}", truncate(arguments.next())),
            Some(b'x') => alloc::format!("{:x}", truncate(arguments.next())),
            Some(b'X') => alloc::format!("{:X}", truncate(arguments.next())),
            Some(b'o') => alloc::format!("{:o}", truncate(arguments.next())),
            Some(b'c') => String::from(arguments.next() as u8 as char),
            Some(b'p') => {
                while bytes
                    .peek()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric())
                {
                    bytes.next();
                }
                alloc::format!("{:#x}", arguments.next())
            }
            Some(b's') => {
                let pointer = arguments.next() as *const u8;
                let limit = precision.unwrap_or(1024).min(1024);
                // SAFETY: a module's %s argument is a C string; capped.
                String::from_utf8_lossy(unsafe { c_str(pointer, limit) }).into_owned()
            }
            Some(b'%') => String::from("%"),
            _ => String::new(),
        };
        let pad = width.saturating_sub(text.chars().count());
        if !left {
            out.extend(core::iter::repeat_n(if zero { '0' } else { ' ' }, pad));
        }
        out.push_str(&text);
        if left {
            out.extend(core::iter::repeat_n(' ', pad));
        }
    }
    out
}

/// Strips a KERN_<LEVEL> prefix ("\x01" and one character).
fn without_level(format: &[u8]) -> &[u8] {
    match format {
        [1, _, rest @ ..] => rest,
        other => other,
    }
}

fn log(prefix: &str, text: &str) {
    let text = text.trim_end_matches('\n');
    crate::serial::format(format_args!("AEROS_KO {prefix}{text}\n"));
}

/// # Safety (all `*_entry`): `registers`/`stack` come from the `varargs`
/// thunk; the format pointer is the module's.
extern "sysv64" fn printk_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: argument 0 is the format.
    let format_text = unsafe { c_str(*registers as *const u8, 1024) };
    let text = format(
        without_level(format_text),
        &mut Arguments::spilled(registers, stack, 1),
    );
    log("", &text);
    text.len() as i64
}

/// `_dev_err`/`_dev_info`/...: (device, format, ...), printed with the
/// device's name.
extern "sysv64" fn dev_printk_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: arguments 0 and 1 are the device and the format; a device's
    // name is the first field of its kobject, at `KOBJECT_NAME`.
    let (name, format_text) = unsafe {
        let device = *registers as *const u8;
        let name = if device.is_null() {
            &b"(no device)"[..]
        } else {
            c_str(
                *(device.add(super::kmod_layout::KOBJECT_NAME) as *const *const u8),
                64,
            )
        };
        (name, c_str(*registers.add(1) as *const u8, 1024))
    };
    let text = format(
        without_level(format_text),
        &mut Arguments::spilled(registers, stack, 2),
    );
    log(
        &alloc::format!("{}: ", String::from_utf8_lossy(name)),
        &text,
    );
    0
}

/// Writes `text` into a C buffer of `size` bytes (NUL-terminated, cut to
/// fit).
///
/// # Safety
/// `buffer` must be writable for `size` bytes.
unsafe fn write_c(buffer: *mut u8, size: usize, text: &str) -> usize {
    if size == 0 || buffer.is_null() {
        return 0;
    }
    let length = text.len().min(size - 1);
    // SAFETY: the caller's contract; `length + 1 <= size`.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), buffer, length);
        *buffer.add(length) = 0;
    }
    length
}

extern "sysv64" fn snprintf_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: (buffer, size, format, ...).
    unsafe {
        let format_text = c_str(*registers.add(2) as *const u8, 1024);
        let text = format(format_text, &mut Arguments::spilled(registers, stack, 3));
        write_c(*registers as *mut u8, *registers.add(1) as usize, &text);
        text.len() as i64
    }
}

extern "sysv64" fn scnprintf_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: (buffer, size, format, ...).
    unsafe {
        let format_text = c_str(*registers.add(2) as *const u8, 1024);
        let text = format(format_text, &mut Arguments::spilled(registers, stack, 3));
        write_c(*registers as *mut u8, *registers.add(1) as usize, &text) as i64
    }
}

extern "sysv64" fn sprintf_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: (buffer, format, ...); sprintf's buffer is the caller's to size.
    unsafe {
        let format_text = c_str(*registers.add(1) as *const u8, 1024);
        let text = format(format_text, &mut Arguments::spilled(registers, stack, 2));
        write_c(*registers as *mut u8, text.len() + 1, &text) as i64
    }
}

extern "sysv64" fn kasprintf_entry(registers: *const u64, stack: *const u64) -> i64 {
    // SAFETY: (gfp, format, ...).
    unsafe {
        let format_text = c_str(*registers.add(1) as *const u8, 1024);
        let text = format(format_text, &mut Arguments::spilled(registers, stack, 2));
        let copy = kmalloc(text.len() + 1, 0);
        write_c(copy, text.len() + 1, &text);
        copy as i64
    }
}

extern "sysv64" fn vsnprintf(
    buffer: *mut u8,
    size: usize,
    format_text: *const u8,
    list: *mut VaList,
) -> i32 {
    // SAFETY: a module's buffer, format and va_list.
    unsafe {
        let text = format(c_str(format_text, 1024), &mut Arguments::List(list));
        write_c(buffer, size, &text);
        text.len() as i32
    }
}

extern "sysv64" fn vscnprintf(
    buffer: *mut u8,
    size: usize,
    format_text: *const u8,
    list: *mut VaList,
) -> i32 {
    // SAFETY: as `vsnprintf`.
    unsafe {
        let text = format(c_str(format_text, 1024), &mut Arguments::List(list));
        write_c(buffer, size, &text) as i32
    }
}

// --- Memory ---

const GFP_ZERO: u32 = 0x100;
const KMALLOC_MAX: usize = 64 << 20;
const KMALLOC_HEADER: usize = 16;

pub(crate) extern "sysv64" fn kmalloc(size: usize, flags: u32) -> *mut u8 {
    if size == 0 {
        return 16 as *mut u8; // ZERO_SIZE_PTR
    }
    if size > KMALLOC_MAX {
        return core::ptr::null_mut();
    }
    let Ok(layout) = core::alloc::Layout::from_size_align(size + KMALLOC_HEADER, 16) else {
        return core::ptr::null_mut();
    };
    // SAFETY: a non-zero layout.
    let block = unsafe {
        if flags & GFP_ZERO != 0 {
            alloc::alloc::alloc_zeroed(layout)
        } else {
            alloc::alloc::alloc(layout)
        }
    };
    if block.is_null() {
        return block;
    }
    // SAFETY: the block starts with KMALLOC_HEADER bytes for its size.
    unsafe {
        (block as *mut usize).write(size);
        block.add(KMALLOC_HEADER)
    }
}

/// The usable size of a `kmalloc` block (0 for NULL / ZERO_SIZE_PTR).
fn ksize(pointer: *const u8) -> usize {
    if (pointer as usize) <= 16 {
        return 0;
    }
    // SAFETY: `pointer` came from `kmalloc`.
    unsafe { (pointer.sub(KMALLOC_HEADER) as *const usize).read() }
}

extern "sysv64" fn kmalloc_cache(_cache: *const u8, flags: u32, size: usize) -> *mut u8 {
    kmalloc(size, flags)
}

extern "sysv64" fn kmalloc_node(size: usize, flags: u32, _node: i32) -> *mut u8 {
    kmalloc(size, flags)
}

extern "sysv64" fn kmalloc_cache_node(
    _cache: *const u8,
    flags: u32,
    _node: i32,
    size: usize,
) -> *mut u8 {
    kmalloc(size, flags)
}

pub(crate) extern "sysv64" fn kfree(pointer: *mut u8) {
    if (pointer as usize) <= 16 {
        return;
    }
    // SAFETY: `pointer` came from `kmalloc` (a module frees only what it
    // allocated), so its size sits just before it.
    unsafe {
        let block = pointer.sub(KMALLOC_HEADER);
        let size = (block as *const usize).read();
        let layout = core::alloc::Layout::from_size_align_unchecked(size + KMALLOC_HEADER, 16);
        alloc::alloc::dealloc(block, layout);
    }
}

extern "sysv64" fn krealloc(pointer: *mut u8, size: usize, flags: u32) -> *mut u8 {
    let old = ksize(pointer);
    if size == 0 {
        kfree(pointer);
        return 16 as *mut u8;
    }
    if size <= old {
        return pointer;
    }
    let new = kmalloc(size, flags);
    if !new.is_null() && old > 0 {
        // SAFETY: both blocks are at least `old` bytes.
        unsafe { core::ptr::copy_nonoverlapping(pointer, new, old) };
        kfree(pointer);
    }
    new
}

extern "sysv64" fn kmemdup(source: *const u8, length: usize, flags: u32) -> *mut u8 {
    let copy = kmalloc(length, flags & !GFP_ZERO);
    if !copy.is_null() && length > 0 {
        // SAFETY: `source` is `length` readable bytes; `copy` as many.
        unsafe { core::ptr::copy_nonoverlapping(source, copy, length) };
    }
    copy
}

extern "sysv64" fn kstrdup(source: *const u8, flags: u32) -> *mut u8 {
    if source.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: a module's C string.
    let length = unsafe { c_str(source, 1 << 20) }.len();
    let copy = kmemdup(source, length + 1, flags);
    if !copy.is_null() {
        // SAFETY: `length + 1` bytes.
        unsafe { *copy.add(length) = 0 };
    }
    copy
}

/// `devm_kmalloc`: freed with its device in Linux; AerOS keeps the device
/// for as long as the module runs, so the block simply lives as long.
extern "sysv64" fn devm_kmalloc(_device: *mut u8, size: usize, flags: u32) -> *mut u8 {
    kmalloc(size, flags)
}

extern "sysv64" fn devm_kfree(_device: *mut u8, pointer: *mut u8) {
    kfree(pointer);
}

// --- Strings ---

extern "sysv64" fn memcpy(to: *mut u8, from: *const u8, length: usize) -> *mut u8 {
    // SAFETY: the module's buffers; C semantics.
    unsafe { core::ptr::copy(from, to, length) };
    to
}

extern "sysv64" fn memset(to: *mut u8, value: i32, length: usize) -> *mut u8 {
    // SAFETY: as `memcpy`.
    unsafe { core::ptr::write_bytes(to, value as u8, length) };
    to
}

extern "sysv64" fn memcmp(a: *const u8, b: *const u8, length: usize) -> i32 {
    for index in 0..length {
        // SAFETY: as `memcpy`.
        let (x, y) = unsafe { (*a.add(index), *b.add(index)) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

extern "sysv64" fn strlen(text: *const u8) -> usize {
    // SAFETY: a module's C string.
    unsafe { c_str(text, usize::MAX) }.len()
}

extern "sysv64" fn strnlen(text: *const u8, limit: usize) -> usize {
    // SAFETY: as `strlen`, at most `limit` bytes.
    unsafe { c_str(text, limit) }.len()
}

extern "sysv64" fn strncmp(a: *const u8, b: *const u8, limit: usize) -> i32 {
    for index in 0..limit {
        // SAFETY: C strings, read up to their NUL.
        let (x, y) = unsafe { (*a.add(index), *b.add(index)) };
        if x != y {
            return x as i32 - y as i32;
        }
        if x == 0 {
            return 0;
        }
    }
    0
}

extern "sysv64" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    strncmp(a, b, usize::MAX)
}

extern "sysv64" fn strchr(text: *const u8, wanted: i32) -> *const u8 {
    let mut at = text;
    loop {
        // SAFETY: a C string, read up to its NUL.
        let byte = unsafe { *at };
        if byte == wanted as u8 {
            return at;
        }
        if byte == 0 {
            return core::ptr::null();
        }
        // SAFETY: still inside the string.
        at = unsafe { at.add(1) };
    }
}

/// `strscpy`: copies with truncation; the length, or -E2BIG when cut.
extern "sysv64" fn sized_strscpy(to: *mut u8, from: *const u8, size: usize) -> isize {
    if size == 0 {
        return -7;
    }
    // SAFETY: a C string and a `size`-byte buffer.
    let source = unsafe { c_str(from, size) };
    let length = source.len().min(size - 1);
    // SAFETY: `length + 1 <= size`.
    unsafe {
        core::ptr::copy(source.as_ptr(), to, length);
        *to.add(length) = 0;
    }
    if source.len() >= size {
        -7
    } else {
        length as isize
    }
}

// --- Locks (spinlock = 4-byte qspinlock, `locked` in byte 0; mutex owner
// --- in its first word, nonzero while held) ---

extern "sysv64" fn spin_lock(lock: *mut u32) {
    // SAFETY: a module's raw_spinlock_t.
    let lock = unsafe { &*(lock as *const core::sync::atomic::AtomicU32) };
    while lock
        .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
}

extern "sysv64" fn spin_unlock(lock: *mut u32) {
    // SAFETY: a module's raw_spinlock_t it holds.
    unsafe { &*(lock as *const core::sync::atomic::AtomicU32) }.store(0, Ordering::Release);
}

extern "sysv64" fn spin_trylock(lock: *mut u32) -> i32 {
    // SAFETY: as `spin_lock`.
    let lock = unsafe { &*(lock as *const core::sync::atomic::AtomicU32) };
    lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_ok() as i32
}

fn flags_and_disable() -> u64 {
    let flags: u64;
    // SAFETY: reads RFLAGS and clears IF; `restore` puts IF back.
    unsafe { core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    flags
}

fn restore(flags: u64) {
    if flags & (1 << 9) != 0 {
        // SAFETY: interrupts were on when the matching lock was taken.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    }
}

extern "sysv64" fn spin_lock_irqsave(lock: *mut u32) -> u64 {
    let flags = flags_and_disable();
    spin_lock(lock);
    flags
}

extern "sysv64" fn spin_unlock_irqrestore(lock: *mut u32, flags: u64) {
    spin_unlock(lock);
    restore(flags);
}

extern "sysv64" fn spin_lock_irq(lock: *mut u32) {
    let _ = flags_and_disable();
    spin_lock(lock);
}

extern "sysv64" fn spin_unlock_irq(lock: *mut u32) {
    spin_unlock(lock);
    restore(1 << 9);
}

/// Mutexes: module code runs one call at a time, so a held mutex is held
/// by the same caller (a module bug in Linux too); it is reported once
/// instead of hanging AerOS.
extern "sysv64" fn mutex_lock(mutex: *mut u64) {
    // SAFETY: a module's struct mutex (owner word first).
    let owner = unsafe { &*(mutex as *const AtomicU64) };
    if owner
        .compare_exchange(0, current_task(), Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        log(
            "",
            "mutex taken twice by the same caller (would deadlock in Linux)",
        );
        owner.store(current_task(), Ordering::Release);
    }
}

extern "sysv64" fn mutex_lock_interruptible(mutex: *mut u64) -> i32 {
    mutex_lock(mutex);
    0
}

extern "sysv64" fn mutex_trylock(mutex: *mut u64) -> i32 {
    // SAFETY: as `mutex_lock`.
    let owner = unsafe { &*(mutex as *const AtomicU64) };
    owner
        .compare_exchange(0, current_task(), Ordering::Acquire, Ordering::Relaxed)
        .is_ok() as i32
}

extern "sysv64" fn mutex_unlock(mutex: *mut u64) {
    // SAFETY: as `mutex_lock`.
    unsafe { &*(mutex as *const AtomicU64) }.store(0, Ordering::Release);
}

extern "sysv64" fn mutex_init(mutex: *mut u8, _name: *const u8, _key: *const u8) {
    // SAFETY: a module's struct mutex: owner 0, an empty wait list.
    unsafe {
        core::ptr::write_bytes(mutex, 0, super::kmod_layout::SIZE_MUTEX);
        let list = mutex.add(super::kmod_layout::SIZE_MUTEX - 16) as *mut u64;
        list.write(list as u64);
        list.add(1).write(list as u64);
    }
}

/// The task pointer in `pcpu_hot.current_task` (a zeroed stand-in task).
fn current_task() -> u64 {
    super::kmod::current_task_address()
}

// --- Time ---

extern "sysv64" fn jiffies_to_msecs(jiffies: u64) -> u32 {
    (jiffies * 1000 / HZ) as u32
}

extern "sysv64" fn jiffies_to_usecs(jiffies: u64) -> u32 {
    (jiffies * 1_000_000 / HZ) as u32
}

extern "sysv64" fn msecs_to_jiffies(milliseconds: u32) -> u64 {
    (milliseconds as u64 * HZ).div_ceil(1000)
}

fn wait_nanoseconds(nanoseconds: u64) {
    let end = crate::time::monotonic_nanoseconds().saturating_add(nanoseconds);
    while crate::time::monotonic_nanoseconds() < end {
        core::hint::spin_loop();
    }
    tick();
}

extern "sysv64" fn msleep(milliseconds: u32) {
    wait_nanoseconds(milliseconds as u64 * 1_000_000);
}

extern "sysv64" fn msleep_interruptible(milliseconds: u32) -> u64 {
    msleep(milliseconds);
    0
}

extern "sysv64" fn usleep_range_state(minimum: u64, _maximum: u64, _state: u32) {
    wait_nanoseconds(minimum.saturating_mul(1000));
}

/// `udelay(n)` compiles to `__const_udelay(n * 0x10c7)` (2^32 / 10^6).
extern "sysv64" fn const_udelay(loops: u64) {
    wait_nanoseconds(loops.saturating_mul(1000) / 0x10c7);
}

extern "sysv64" fn udelay(microseconds: u64) {
    wait_nanoseconds(microseconds.saturating_mul(1000));
}

extern "sysv64" fn ndelay(nanoseconds: u64) {
    wait_nanoseconds(nanoseconds);
}

extern "sysv64" fn ktime_get() -> i64 {
    crate::time::monotonic_nanoseconds() as i64
}

// --- Lists (CONFIG_LIST_HARDENED's out-of-line checks) ---

/// `__list_add_valid_or_report(new, prev, next)`: prev->next == next and
/// next->prev == prev, and `new` isn't one of them.
extern "sysv64" fn list_add_valid(new: *const u64, previous: *const u64, next: *const u64) -> bool {
    // SAFETY: list_heads of the module's own lists.
    let ok = unsafe { *previous == next as u64 && *next.add(1) == previous as u64 }
        && new != previous
        && new != next;
    if !ok {
        log("", "list corruption on add");
    }
    ok
}

extern "sysv64" fn list_del_valid(entry: *const u64) -> bool {
    // SAFETY: a list_head of the module's own list.
    let ok = unsafe {
        let next = *entry as *const u64;
        let previous = *entry.add(1) as *const u64;
        !next.is_null()
            && !previous.is_null()
            && *previous == entry as u64
            && *next.add(1) == entry as u64
    };
    if !ok {
        log("", "list corruption on delete");
    }
    ok
}

// --- Runtime: timers, work, waits. Module code is the only thing running
// --- in its context, so a wait runs due timers and queued work itself
// --- (`run_pending`) until what it waits for has happened.

use super::kmod_layout as layout;
use crate::sync::TicketLock;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Per-module-system limits (rule 22): a module can't fill memory with
/// timers or work items.
const MAX_TIMERS: usize = 4096;
const MAX_WORK: usize = 4096;
/// Work items run per `run_pending` pass, so one that requeues itself
/// can't keep a wait from returning.
const WORK_PER_PASS: usize = 256;
const MAX_SCHEDULE_TIMEOUT: i64 = i64::MAX;
const WORK_PENDING: u64 = 1;

struct Runtime {
    /// `struct timer_list` addresses with a pending expiry.
    timers: Vec<usize>,
    /// `struct work_struct` addresses waiting to run.
    work: VecDeque<usize>,
}

static RUNTIME: TicketLock<Runtime> = TicketLock::new(Runtime {
    timers: Vec::new(),
    work: VecDeque::new(),
});
static DEPTH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// What `timer_list.entry.pprev` points at while a timer is pending
/// (`timer_pending()` only checks it for NULL).
static PENDING_MARK: u64 = 0;

/// # Safety
/// `base + offset` must be a field of a module's structure.
unsafe fn field<T>(base: usize, offset: usize) -> *mut T {
    (base + offset) as *mut T
}

fn jiffies_now() -> u64 {
    tick();
    JIFFIES.load(Ordering::Relaxed)
}

/// Runs timers that are due and the queued work items (bounded), from
/// module context.
pub fn run_pending() {
    if DEPTH.fetch_add(1, Ordering::Relaxed) >= 4 {
        DEPTH.fetch_sub(1, Ordering::Relaxed);
        return;
    }
    let now = jiffies_now();
    let mut due = Vec::new();
    {
        let mut runtime = RUNTIME.lock();
        runtime.timers.retain(|&timer| {
            // SAFETY: a pending timer_list of a loaded module.
            let expires = unsafe { *field::<u64>(timer, layout::TIMER_LIST__EXPIRES) };
            if (now.wrapping_sub(expires) as i64) >= 0 {
                due.push(timer);
                false
            } else {
                true
            }
        });
    }
    for timer in due {
        // SAFETY: the timer was pending: clear it, then call its function
        // (`void (*)(struct timer_list *)`) as Linux's timer softirq does.
        unsafe {
            *field::<u64>(timer, 8) = 0;
            let function = *field::<u64>(timer, layout::TIMER_LIST__FUNCTION);
            if function != 0 {
                let function: extern "sysv64" fn(usize) = core::mem::transmute(function);
                function(timer);
            }
        }
    }
    for _ in 0..WORK_PER_PASS {
        let Some(work) = RUNTIME.lock().work.pop_front() else {
            break;
        };
        // SAFETY: a queued work_struct: clear PENDING, then call its
        // function (`void (*)(struct work_struct *)`).
        unsafe {
            let data = &*field::<AtomicU64>(work, layout::WORK_STRUCT__DATA);
            data.fetch_and(!WORK_PENDING, Ordering::AcqRel);
            let function = *field::<u64>(work, layout::WORK_STRUCT__FUNC);
            if function != 0 {
                let function: extern "sysv64" fn(usize) = core::mem::transmute(function);
                function(work);
            }
        }
    }
    super::kmod_pci::poll_irqs();
    DEPTH.fetch_sub(1, Ordering::Relaxed);
}

/// Waits about one jiffy, running what is due before and after.
fn pause() {
    run_pending();
    let start = crate::time::monotonic_nanoseconds();
    while crate::time::monotonic_nanoseconds() - start < 1_000_000_000 / HZ {
        core::hint::spin_loop();
    }
    run_pending();
}

extern "sysv64" fn init_timer_key(
    timer: usize,
    function: u64,
    flags: u32,
    _name: *const u8,
    _key: *const u8,
) {
    // SAFETY: a module's timer_list: not pending, with its function.
    unsafe {
        *field::<u64>(timer, 0) = 0;
        *field::<u64>(timer, 8) = 0;
        *field::<u64>(timer, layout::TIMER_LIST__FUNCTION) = function;
        *field::<u32>(timer, layout::TIMER_LIST__FLAGS) = flags;
    }
}

fn timer_remove(timer: usize) -> bool {
    let mut runtime = RUNTIME.lock();
    let before = runtime.timers.len();
    runtime.timers.retain(|&known| known != timer);
    // SAFETY: a module's timer_list.
    unsafe { *field::<u64>(timer, 8) = 0 };
    runtime.timers.len() != before
}

extern "sysv64" fn mod_timer(timer: usize, expires: u64) -> i32 {
    let mut runtime = RUNTIME.lock();
    let pending = runtime.timers.contains(&timer);
    if !pending {
        if runtime.timers.len() >= MAX_TIMERS {
            drop(runtime);
            log("", "too many timers; one was not started");
            return 0;
        }
        runtime.timers.push(timer);
    }
    // SAFETY: a module's timer_list, now pending.
    unsafe {
        *field::<u64>(timer, layout::TIMER_LIST__EXPIRES) = expires;
        *field::<u64>(timer, 8) = core::ptr::addr_of!(PENDING_MARK) as u64;
    }
    pending as i32
}

extern "sysv64" fn add_timer(timer: usize) {
    // SAFETY: a module's timer_list with `expires` set.
    let expires = unsafe { *field::<u64>(timer, layout::TIMER_LIST__EXPIRES) };
    mod_timer(timer, expires);
}

extern "sysv64" fn timer_delete(timer: usize) -> i32 {
    timer_remove(timer) as i32
}

fn queue_work(work: usize) -> bool {
    // SAFETY: a module's work_struct.
    let data = unsafe { &*field::<AtomicU64>(work, layout::WORK_STRUCT__DATA) };
    if data.fetch_or(WORK_PENDING, Ordering::AcqRel) & WORK_PENDING != 0 {
        return false;
    }
    let mut runtime = RUNTIME.lock();
    if runtime.work.len() >= MAX_WORK {
        data.fetch_and(!WORK_PENDING, Ordering::AcqRel);
        drop(runtime);
        log("", "too much queued work; one item was dropped");
        return false;
    }
    runtime.work.push_back(work);
    true
}

extern "sysv64" fn queue_work_on(_cpu: i32, _queue: usize, work: usize) -> bool {
    queue_work(work)
}

/// A delayed work item's timer ran out: its work goes in the queue.
extern "sysv64" fn delayed_work_timer_fn(timer: usize) {
    let work = timer - layout::DELAYED_WORK__TIMER;
    let mut runtime = RUNTIME.lock();
    if runtime.work.len() < MAX_WORK {
        runtime.work.push_back(work);
    }
}

extern "sysv64" fn queue_delayed_work_on(cpu: i32, queue: usize, work: usize, delay: u64) -> bool {
    if delay == 0 {
        return queue_work(work);
    }
    // SAFETY: a module's delayed_work (work_struct first).
    let data = unsafe { &*field::<AtomicU64>(work, layout::WORK_STRUCT__DATA) };
    if data.fetch_or(WORK_PENDING, Ordering::AcqRel) & WORK_PENDING != 0 {
        return false;
    }
    // SAFETY: as above.
    unsafe {
        *field::<u64>(work, layout::DELAYED_WORK__WQ) = queue as u64;
        *field::<i32>(work, layout::DELAYED_WORK__CPU) = cpu;
    }
    mod_timer(
        work + layout::DELAYED_WORK__TIMER,
        jiffies_now().wrapping_add(delay),
    );
    true
}

fn work_cancel(work: usize) -> bool {
    let mut runtime = RUNTIME.lock();
    let before = runtime.work.len();
    runtime.work.retain(|&known| known != work);
    let queued = runtime.work.len() != before;
    drop(runtime);
    // SAFETY: a module's work_struct.
    let data = unsafe { &*field::<AtomicU64>(work, layout::WORK_STRUCT__DATA) };
    data.fetch_and(!WORK_PENDING, Ordering::AcqRel) & WORK_PENDING != 0 || queued
}

extern "sysv64" fn cancel_work_sync(work: usize) -> bool {
    work_cancel(work)
}

extern "sysv64" fn cancel_delayed_work(work: usize) -> bool {
    let timer = timer_remove(work + layout::DELAYED_WORK__TIMER);
    work_cancel(work) || timer
}

extern "sysv64" fn mod_delayed_work_on(cpu: i32, queue: usize, work: usize, delay: u64) -> bool {
    let pending = cancel_delayed_work(work);
    queue_delayed_work_on(cpu, queue, work, delay);
    pending
}

/// Runs `work` now if it is queued (or its delay is pending).
extern "sysv64" fn flush_work(work: usize) -> bool {
    let timer = timer_remove(work + layout::DELAYED_WORK__TIMER);
    if !work_cancel(work) && !timer {
        return false;
    }
    // SAFETY: a module's work_struct, no longer queued.
    unsafe {
        let function = *field::<u64>(work, layout::WORK_STRUCT__FUNC);
        if function != 0 {
            let function: extern "sysv64" fn(usize) = core::mem::transmute(function);
            function(work);
        }
    }
    true
}

extern "sysv64" fn flush_plain_work(work: usize) -> bool {
    if !work_cancel(work) {
        return false;
    }
    // SAFETY: as `flush_work`.
    unsafe {
        let function = *field::<u64>(work, layout::WORK_STRUCT__FUNC);
        if function != 0 {
            let function: extern "sysv64" fn(usize) = core::mem::transmute(function);
            function(work);
        }
    }
    true
}

extern "sysv64" fn flush_workqueue(_queue: usize) {
    run_pending();
}

/// Every workqueue is AerOS's one queue; this is what their pointers name.
static WORKQUEUE: [u64; 64] = [0; 64];
static SYSTEM_WQ: AtomicU64 = AtomicU64::new(0);

fn workqueue() -> u64 {
    let address = core::ptr::addr_of!(WORKQUEUE) as u64;
    SYSTEM_WQ.store(address, Ordering::Relaxed);
    address
}

extern "sysv64" fn alloc_workqueue_entry(_registers: *const u64, _stack: *const u64) -> i64 {
    workqueue() as i64
}

extern "sysv64" fn destroy_workqueue(_queue: usize) {
    run_pending();
}

/// `__init_waitqueue_head` / `__init_swait_queue_head`: unlocked, an
/// empty list. Waiters poll their condition, so nothing is ever on it.
extern "sysv64" fn init_wait_head(head: usize, _name: *const u8, _key: *const u8) {
    // SAFETY: a module's wait_queue_head (lock, then list_head).
    unsafe {
        *field::<u32>(head, 0) = 0;
        let list = head + layout::WAIT_QUEUE_HEAD__HEAD;
        *field::<usize>(list, 0) = list;
        *field::<usize>(list, 8) = list;
    }
}

extern "sysv64" fn init_wait_entry(_entry: usize, _flags: i32) {}

extern "sysv64" fn prepare_to_wait_event(_head: usize, _entry: usize, _state: i32) -> i64 {
    0
}

extern "sysv64" fn wake_up(_head: usize, _mode: u32, _count: i32, _key: usize) -> i32 {
    0
}

/// `schedule_timeout(t)`: one pause; what is left of `t`.
extern "sysv64" fn schedule_timeout(timeout: i64) -> i64 {
    let start = jiffies_now();
    pause();
    if timeout == MAX_SCHEDULE_TIMEOUT {
        return timeout;
    }
    let elapsed = jiffies_now().wrapping_sub(start) as i64;
    (timeout - elapsed.max(1)).max(0)
}

extern "sysv64" fn schedule() {
    pause();
}

extern "sysv64" fn complete(completion: usize) {
    // SAFETY: a module's struct completion (`done` first).
    let done =
        unsafe { &*field::<core::sync::atomic::AtomicU32>(completion, layout::COMPLETION__DONE) };
    let _ = done.fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
        (value != u32::MAX).then_some(value + 1)
    });
}

extern "sysv64" fn complete_all(completion: usize) {
    // SAFETY: as `complete`.
    unsafe { &*field::<core::sync::atomic::AtomicU32>(completion, layout::COMPLETION__DONE) }
        .store(u32::MAX, Ordering::Release);
}

/// Takes one completion if there is one.
fn try_take(completion: usize) -> bool {
    // SAFETY: as `complete`.
    let done =
        unsafe { &*field::<core::sync::atomic::AtomicU32>(completion, layout::COMPLETION__DONE) };
    done.fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| match value {
        0 => None,
        u32::MAX => Some(u32::MAX),
        other => Some(other - 1),
    })
    .is_ok()
}

extern "sysv64" fn wait_for_completion_timeout(completion: usize, timeout: u64) -> u64 {
    let end = jiffies_now().wrapping_add(timeout);
    loop {
        if try_take(completion) {
            return (end.wrapping_sub(jiffies_now()) as i64).max(1) as u64;
        }
        if (jiffies_now().wrapping_sub(end) as i64) >= 0 {
            return 0;
        }
        pause();
    }
}

/// Without a timeout Linux could wait forever; AerOS gives up after a
/// minute and says so instead of hanging the desktop.
extern "sysv64" fn wait_for_completion(completion: usize) {
    if wait_for_completion_timeout(completion, 60 * HZ) == 0 {
        log(
            "",
            "a module waited a minute for something that never happened",
        );
    }
}

extern "sysv64" fn wait_for_completion_interruptible(completion: usize) -> i32 {
    wait_for_completion(completion);
    0
}

// --- Misc ---

extern "sysv64" fn stack_check_failed() {
    log("", "stack protector tripped: a module corrupted its stack");
    crate::arch::halt_forever();
}

extern "sysv64" fn refcount_warn_saturate(_counter: *mut u32, _kind: i32) {
    log("", "refcount over- or underflow");
}

extern "sysv64" fn ratelimit(_state: *mut u8, _function: *const u8) -> i32 {
    1
}

/// `kmalloc_caches`: modules pass an entry back to the allocator, which
/// only uses the size; the table only has to be readable.
static KMALLOC_CACHES: [u64; 1024] = [0; 1024];
/// `struct kernel_param_ops` objects named by module parameters. AerOS
/// doesn't parse parameters yet, so modules keep their defaults.
static PARAM_OPS: [u64; 4] = [0; 4];

/// `__x86_indirect_thunk_<register>`: a retpoline-built module calls these
/// instead of `call *%reg`; a plain jump does the same.
macro_rules! thunks {
    ($($register:ident),*) => {
        $(core::arch::global_asm!(
            concat!("kmod_thunk_", stringify!($register), ":"),
            concat!("jmp ", stringify!($register)),
        );)*
        fn thunk(name: &str) -> Option<u64> {
            $(if name == concat!("__x86_indirect_thunk_", stringify!($register)) {
                let address: u64;
                // SAFETY: only takes the address of the stub defined above.
                unsafe {
                    core::arch::asm!(
                        concat!("lea {}, [rip + kmod_thunk_", stringify!($register), "]"),
                        out(reg) address,
                        options(nomem, nostack, preserves_flags),
                    );
                }
                return Some(address);
            })*
            None
        }
    };
}

thunks!(
    rax, rbx, rcx, rdx, rsi, rdi, rbp, r8, r9, r10, r11, r12, r13, r14, r15
);

macro_rules! address {
    ($function:expr) => {
        Some($function as *const () as u64)
    };
}

/// The address of the kernel function or object `name` AerOS provides to
/// modules, if it does.
pub fn export(name: &str) -> Option<u64> {
    match name {
        "__fentry__"
        | "__x86_return_thunk"
        | "__SCT__might_resched"
        | "__might_sleep"
        | "__might_fault"
        | "__dynamic_dev_dbg"
        | "__dynamic_pr_debug"
        | "__dynamic_netdev_dbg" => address!(kmod_ret),
        "__SCT__cond_resched" | "__cond_resched" => address!(kmod_ret_zero),
        "_printk" | "__warn_printk" => address!(kmod_printk),
        "_dev_err" | "_dev_warn" | "_dev_info" | "_dev_notice" | "_dev_crit" | "_dev_alert"
        | "_dev_emerg" => address!(kmod_dev_printk),
        "snprintf" => address!(kmod_snprintf),
        "scnprintf" => address!(kmod_scnprintf),
        "sprintf" => address!(kmod_sprintf),
        "kasprintf" => address!(kmod_kasprintf),
        "vsnprintf" => address!(vsnprintf),
        "vscnprintf" => address!(vscnprintf),
        "__kmalloc_noprof" => address!(kmalloc),
        "__kmalloc_cache_noprof" => address!(kmalloc_cache),
        "__kmalloc_node_noprof" | "__kvmalloc_node_noprof" => address!(kmalloc_node),
        "__kmalloc_cache_node_noprof" => address!(kmalloc_cache_node),
        "kfree" | "kvfree" | "kfree_sensitive" => address!(kfree),
        "krealloc_noprof" => address!(krealloc),
        "kmemdup_noprof" => address!(kmemdup),
        "kstrdup" => address!(kstrdup),
        "devm_kmalloc" => address!(devm_kmalloc),
        "devm_kfree" => address!(devm_kfree),
        "memcpy" | "memmove" | "__memcpy" => address!(memcpy),
        "memset" | "__memset" => address!(memset),
        "memcmp" | "bcmp" => address!(memcmp),
        "strlen" => address!(strlen),
        "strnlen" => address!(strnlen),
        "strcmp" => address!(strcmp),
        "strncmp" => address!(strncmp),
        "strchr" => address!(strchr),
        "sized_strscpy" => address!(sized_strscpy),
        "_raw_spin_lock" | "_raw_spin_lock_bh" => address!(spin_lock),
        "_raw_spin_unlock" | "_raw_spin_unlock_bh" => address!(spin_unlock),
        "_raw_spin_trylock" => address!(spin_trylock),
        "_raw_spin_lock_irqsave" => address!(spin_lock_irqsave),
        "_raw_spin_unlock_irqrestore" => address!(spin_unlock_irqrestore),
        "_raw_spin_lock_irq" => address!(spin_lock_irq),
        "_raw_spin_unlock_irq" => address!(spin_unlock_irq),
        "mutex_lock" => address!(mutex_lock),
        "mutex_lock_interruptible" | "mutex_lock_killable" => address!(mutex_lock_interruptible),
        "mutex_trylock" => address!(mutex_trylock),
        "mutex_unlock" => address!(mutex_unlock),
        "__mutex_init" => address!(mutex_init),
        "jiffies" | "jiffies_64" => Some(core::ptr::addr_of!(JIFFIES) as u64),
        "jiffies_to_msecs" => address!(jiffies_to_msecs),
        "jiffies_to_usecs" => address!(jiffies_to_usecs),
        "__msecs_to_jiffies" => address!(msecs_to_jiffies),
        "msleep" => address!(msleep),
        "msleep_interruptible" => address!(msleep_interruptible),
        "usleep_range_state" => address!(usleep_range_state),
        "__const_udelay" => address!(const_udelay),
        "__udelay" => address!(udelay),
        "__ndelay" => address!(ndelay),
        "ktime_get" => address!(ktime_get),
        "schedule_timeout"
        | "schedule_timeout_uninterruptible"
        | "schedule_timeout_interruptible" => address!(schedule_timeout),
        "schedule" | "io_schedule" | "yield" => address!(schedule),
        "init_timer_key" => address!(init_timer_key),
        "mod_timer" => address!(mod_timer),
        "add_timer" => address!(add_timer),
        "timer_delete"
        | "timer_delete_sync"
        | "del_timer"
        | "del_timer_sync"
        | "try_to_del_timer_sync"
        | "timer_shutdown_sync" => address!(timer_delete),
        "queue_work_on" => address!(queue_work_on),
        "queue_delayed_work_on" => address!(queue_delayed_work_on),
        "mod_delayed_work_on" => address!(mod_delayed_work_on),
        "delayed_work_timer_fn" => address!(delayed_work_timer_fn),
        "cancel_work_sync" | "cancel_work" => address!(cancel_work_sync),
        "cancel_delayed_work" | "cancel_delayed_work_sync" => address!(cancel_delayed_work),
        "flush_work" => address!(flush_plain_work),
        "flush_delayed_work" => address!(flush_work),
        "__flush_workqueue" | "drain_workqueue" => address!(flush_workqueue),
        "alloc_workqueue" => address!(kmod_alloc_workqueue),
        "destroy_workqueue" => address!(destroy_workqueue),
        "system_wq"
        | "system_highpri_wq"
        | "system_long_wq"
        | "system_unbound_wq"
        | "system_freezable_wq"
        | "system_power_efficient_wq"
        | "system_freezable_power_efficient_wq"
        | "system_bh_wq" => {
            workqueue();
            Some(core::ptr::addr_of!(SYSTEM_WQ) as u64)
        }
        "__init_waitqueue_head" | "__init_swait_queue_head" => address!(init_wait_head),
        "init_wait_entry" => address!(init_wait_entry),
        "prepare_to_wait_event" => address!(prepare_to_wait_event),
        "finish_wait"
        | "prepare_to_wait"
        | "prepare_to_wait_exclusive"
        | "add_wait_queue"
        | "remove_wait_queue"
        | "__rcu_read_lock"
        | "__rcu_read_unlock"
        | "synchronize_rcu" => {
            address!(kmod_ret)
        }
        "__wake_up" | "wake_up_process" => address!(wake_up),
        "complete" => address!(complete),
        "complete_all" => address!(complete_all),
        "wait_for_completion_timeout"
        | "wait_for_completion_interruptible_timeout"
        | "wait_for_completion_killable_timeout" => address!(wait_for_completion_timeout),
        "wait_for_completion" => address!(wait_for_completion),
        "wait_for_completion_interruptible" | "wait_for_completion_killable" => {
            address!(wait_for_completion_interruptible)
        }
        "__list_add_valid_or_report" => address!(list_add_valid),
        "__list_del_entry_valid_or_report" => address!(list_del_valid),
        "__stack_chk_fail" | "__fortify_panic" => address!(stack_check_failed),
        "refcount_warn_saturate" => address!(refcount_warn_saturate),
        "___ratelimit" => address!(ratelimit),
        "kmalloc_caches" => Some(KMALLOC_CACHES.as_ptr() as u64),
        "param_ops_int" | "param_ops_uint" | "param_ops_bool" | "param_ops_charp"
        | "param_ops_ushort" | "param_ops_ulong" | "param_ops_byte" => {
            Some(PARAM_OPS.as_ptr() as u64)
        }
        // Per-CPU variables: their "address" is the offset in the GS area.
        "pcpu_hot" | "const_pcpu_hot" => Some(PCPU_HOT),
        _ => thunk(name).or_else(|| super::kmod_pci::export(name)),
    }
}
