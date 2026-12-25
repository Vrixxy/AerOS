use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::sync::TicketLock;
use crate::{acpi::AcpiInfo, arch, ioapic};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;
const QUEUE_SIZE: usize = 128;

/// Scancodes waiting for the desktop (or the Linux guest's console). Pushed
/// from the keyboard and mouse interrupts, USB keyboards and the on-screen
/// keyboard, and taken on more than one processor, so the ring is only
/// touched under this lock, with interrupts off so an interrupt can't spin on
/// a lock its own processor holds. `READ`/`WRITE` stay atomics so
/// `has_pending` can peek without it.
static QUEUE: TicketLock<[u8; QUEUE_SIZE]> = TicketLock::new([0; QUEUE_SIZE]);
/// How many changes of the mouse buttons came before each byte.
static CLICKS_BEFORE: [AtomicU32; QUEUE_SIZE] = [const { AtomicU32::new(0) }; QUEUE_SIZE];
static READ: AtomicUsize = AtomicUsize::new(0);
static WRITE: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static READY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct KeyboardReport {
    pub controller: bool,
    pub routed: bool,
    pub queue_bytes: usize,
    pub dropped: u64,
    pub verified: bool,
}

pub fn initialize(acpi: &AcpiInfo, destination: u32) -> KeyboardReport {
    READY.store(false, Ordering::Release);
    READ.store(0, Ordering::Release);
    WRITE.store(0, Ordering::Release);
    DROPPED.store(0, Ordering::Release);
    let controller = configure_controller();
    let routed = ioapic::route_legacy_irq(acpi, 1, destination, 52);
    READY.store(controller && routed, Ordering::Release);
    report(controller, routed)
}

/// Programs the controller again after a sleep (its routing is restored with
/// the I/O APIC); queued scancodes are dropped.
pub fn resume() -> bool {
    let flags: u64;
    // SAFETY: reads RFLAGS through the stack; nothing else changes.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    arch::disable_interrupts();
    READ.store(0, Ordering::Release);
    WRITE.store(0, Ordering::Release);
    let controller = configure_controller();
    READY.store(controller, Ordering::Release);
    if flags & (1 << 9) != 0 {
        arch::enable_interrupts();
    }
    controller
}

pub fn handle_interrupt() {
    for _ in 0..QUEUE_SIZE {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        let status = unsafe { arch::inb(STATUS) };
        if status & 1 == 0 {
            return;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        let byte = unsafe { arch::inb(DATA) };
        if status & 0x20 != 0 {
            crate::mouse::feed_byte(byte);
        } else {
            push_scancode(byte);
        }
    }
}

pub fn push_scancode(byte: u8) {
    push_scancodes(&[byte]);
}

/// Queues `bytes` together or not at all, so a prefixed key (`0xe0`, code)
/// or a press and its release can't be split by another writer.
pub fn push_scancodes(bytes: &[u8]) {
    let _off = arch::InterruptsOff::new();
    let mut queue = QUEUE.lock();
    let write = WRITE.load(Ordering::Relaxed);
    let used = (write + QUEUE_SIZE - READ.load(Ordering::Acquire)) % QUEUE_SIZE;
    if used + bytes.len() >= QUEUE_SIZE {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let clicks = crate::mouse::changes_made();
    for (offset, byte) in bytes.iter().enumerate() {
        queue[(write + offset) % QUEUE_SIZE] = *byte;
        CLICKS_BEFORE[(write + offset) % QUEUE_SIZE].store(clicks, Ordering::Relaxed);
    }
    WRITE.store((write + bytes.len()) % QUEUE_SIZE, Ordering::Release);
}

/// A prefixed key comes out whole and in order, and keys that don't fit
/// are refused together while a single one that fits still goes in. Skipped
/// (true) when real keys are waiting or the keyboard isn't up.
#[cfg(feature = "boot-test")]
pub fn queue_self_test() -> bool {
    if !READY.load(Ordering::Acquire) || has_pending() {
        return true;
    }
    push_scancodes(&[0xe0, 0x48]);
    let pair = pop_scancode() == Some(0xe0) && pop_scancode() == Some(0x48);
    for _ in 0..QUEUE_SIZE - 2 {
        push_scancode(0x1e);
    }
    push_scancodes(&[0xe0, 0x4b]);
    push_scancode(0x9e);
    let mut count = 0;
    let mut last = None;
    while let Some(byte) = pop_scancode() {
        count += 1;
        last = Some(byte);
    }
    pair && count == QUEUE_SIZE - 1 && last == Some(0x9e)
}

pub fn has_pending() -> bool {
    READY.load(Ordering::Acquire) && READ.load(Ordering::Relaxed) != WRITE.load(Ordering::Acquire)
}

pub fn pop_scancode() -> Option<u8> {
    if !READY.load(Ordering::Acquire) {
        return None;
    }
    let _off = arch::InterruptsOff::new();
    let queue = QUEUE.lock();
    let read = READ.load(Ordering::Relaxed);
    if read == WRITE.load(Ordering::Acquire) {
        return None;
    }
    let byte = queue[read];
    READ.store((read + 1) % QUEUE_SIZE, Ordering::Release);
    Some(byte)
}

/// The next byte, unless a click that came before it still has to be taken:
/// what is typed after a click goes to the window that was clicked, however
/// long the desktop was busy.
pub fn pop_scancode_in_turn() -> Option<u8> {
    let next = READ.load(Ordering::Relaxed) % QUEUE_SIZE;
    if has_pending() && !crate::mouse::changes_taken(CLICKS_BEFORE[next].load(Ordering::Relaxed)) {
        return None;
    }
    pop_scancode()
}

/// A key, a click and a key that all came while the desktop was busy.
/// Skipped (true) when real keys are waiting or the keyboard isn't up.
#[cfg(feature = "boot-test")]
pub fn turns_self_test() -> bool {
    if !READY.load(Ordering::Acquire) || has_pending() {
        return true;
    }
    push_scancode(0x1e);
    crate::mouse::inject_motion(1, 0, 0, 0);
    crate::mouse::inject_motion(0, 0, 0, 0);
    push_scancode(0x30);
    let first = pop_scancode_in_turn() == Some(0x1e) && pop_scancode_in_turn().is_none();
    let press = crate::mouse::next_state().left && pop_scancode_in_turn().is_none();
    let release = !crate::mouse::next_state().left;
    first && press && release && pop_scancode_in_turn() == Some(0x30) && !has_pending()
}

/// Lights the keyboard's Caps Lock, Num Lock and Scroll Lock LEDs (PS/2
/// "set indicators"). Interrupts are held off so the keyboard's ACKs are read
/// here; a key that arrives meanwhile still goes into the queue.
pub fn set_leds(caps: bool, num: bool, scroll: bool) -> bool {
    if !READY.load(Ordering::Acquire) {
        return false;
    }
    let mask = (scroll as u8) | (num as u8) << 1 | (caps as u8) << 2;
    let flags: u64;
    // SAFETY: reads RFLAGS through the stack; nothing else changes.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    arch::disable_interrupts();
    let ok = send_keyboard(0xed) && send_keyboard(mask);
    if flags & (1 << 9) != 0 {
        arch::enable_interrupts();
    }
    ok
}

/// Sends one byte to the keyboard and waits for its ACK (resending once).
fn send_keyboard(byte: u8) -> bool {
    for _ in 0..2 {
        if !wait_write() {
            return false;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        unsafe { arch::outb(DATA, byte) };
        for _ in 0..8 {
            if !wait_read() {
                return false;
            }
            // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
            let status = unsafe { arch::inb(STATUS) };
            let reply = unsafe { arch::inb(DATA) };
            match reply {
                0xfa if status & 0x20 == 0 => return true,
                0xfe if status & 0x20 == 0 => break,
                _ if status & 0x20 != 0 => crate::mouse::feed_byte(reply),
                _ => push_scancode(reply),
            }
        }
    }
    false
}

fn report(controller: bool, routed: bool) -> KeyboardReport {
    let read = READ.load(Ordering::Acquire);
    let write = WRITE.load(Ordering::Acquire);
    KeyboardReport {
        controller,
        routed,
        queue_bytes: if write >= read {
            write - read
        } else {
            QUEUE_SIZE - read + write
        },
        dropped: DROPPED.load(Ordering::Acquire),
        verified: controller && routed,
    }
}

fn configure_controller() -> bool {
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(COMMAND, 0xad);
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    while unsafe { arch::inb(STATUS) } & 1 != 0 {
        unsafe {
            arch::inb(DATA);
        }
    }
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(COMMAND, 0x20);
    }
    if !wait_read() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    let configuration = unsafe { arch::inb(DATA) } | 1;
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(COMMAND, 0x60);
    }
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(DATA, configuration);
    }
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(COMMAND, 0xae);
    }
    true
}

fn wait_write() -> bool {
    for _ in 0..100_000 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        if unsafe { arch::inb(STATUS) } & 2 == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn wait_read() -> bool {
    for _ in 0..100_000 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        if unsafe { arch::inb(STATUS) } & 1 != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}
