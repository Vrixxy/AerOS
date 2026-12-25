use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::{acpi::AcpiInfo, arch, ioapic};

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;
const VECTOR: u8 = 53;

const VMMOUSE_MAGIC: u32 = 0x564d_5868;
const VMMOUSE_PORT: u16 = 0x5658;
const VMMOUSE_GETVERSION: u32 = 10;
const VMMOUSE_DATA: u32 = 39;
const VMMOUSE_STATUS: u32 = 40;
const VMMOUSE_COMMAND: u32 = 41;
const VMMOUSE_CMD_ENABLE: u32 = 0x4541_4552;
const VMMOUSE_CMD_REQUEST_ABSOLUTE: u32 = 0x5342_4152;
const VMMOUSE_VERSION: u32 = 0x3442_554a;
const VMMOUSE_ERROR: u32 = 0xffff_0000;
const VMMOUSE_RELATIVE: u32 = 0x0001_0000;
const VMMOUSE_LEFT: u32 = 0x20;
const VMMOUSE_RIGHT: u32 = 0x10;
const VMMOUSE_MIDDLE: u32 = 0x08;

static ABSOLUTE: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
static POS_X: AtomicI32 = AtomicI32::new(900);
static POS_Y: AtomicI32 = AtomicI32::new(250);
static BUTTONS: AtomicU8 = AtomicU8::new(0);
static BOUNDS: AtomicU32 = AtomicU32::new((1280 << 16) | 800);
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The changes of the buttons the desktop has not seen yet, with their
/// places, so a tap that begins and ends between two frames is still seen (a
/// fingertip is often that short).
const CHANGE_SLOTS: usize = 32;
static CHANGES: [AtomicU64; CHANGE_SLOTS] = [const { AtomicU64::new(0) }; CHANGE_SLOTS];
static CHANGE_WRITE: AtomicU32 = AtomicU32::new(0);
static CHANGE_READ: AtomicU32 = AtomicU32::new(0);
static PACKETS: AtomicU64 = AtomicU64::new(0);
/// Wheel movement not yet consumed (positive = scroll down), accumulated
/// from the absolute (vmmouse) packets' z field.
static WHEEL: AtomicI32 = AtomicI32::new(0);

static mut PACKET: [u8; 4] = [0; 4];
static PACKET_INDEX: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy)]
pub struct MouseReport {
    pub present: bool,
    pub routed: bool,
    pub reporting: bool,
    pub absolute: bool,
    pub verified: bool,
}

#[derive(Clone, Copy)]
pub struct MouseState {
    pub x: i32,
    pub y: i32,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
    pub generation: u64,
}

pub fn initialize(acpi: &AcpiInfo, destination: u32) -> MouseReport {
    READY.store(false, Ordering::Release);
    PACKET_INDEX.store(0, Ordering::Release);
    let present = configure_controller();
    let routed = ioapic::route_legacy_irq(acpi, 12, destination, VECTOR);
    let reporting = present && enable_reporting();
    let absolute = reporting && enable_vmmouse();
    ABSOLUTE.store(absolute, Ordering::Release);
    let verified = present && routed && reporting;
    READY.store(verified, Ordering::Release);
    MouseReport {
        present,
        routed,
        reporting,
        absolute,
        verified,
    }
}

/// Starts the pointing device again after a sleep (the routing is restored
/// with the I/O APIC).
pub fn resume() -> bool {
    let flags: u64;
    // SAFETY: reads RFLAGS through the stack; nothing else changes.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    // The interrupt handler must not take the acknowledge bytes, and bytes
    // already waiting (packets from a device that never lost its state) must
    // not be mistaken for one.
    arch::disable_interrupts();
    PACKET_INDEX.store(0, Ordering::Release);
    for _ in 0..64 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        if unsafe { arch::inb(STATUS) } & 1 == 0 {
            break;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        let _ = unsafe { arch::inb(DATA) };
    }
    let present = configure_controller();
    let reporting = present && enable_reporting();
    let absolute = reporting && enable_vmmouse();
    ABSOLUTE.store(absolute, Ordering::Release);
    READY.store(present && reporting, Ordering::Release);
    if flags & (1 << 9) != 0 {
        arch::enable_interrupts();
    }
    present && reporting
}

pub fn set_bounds(width: usize, height: usize) {
    if width == 0 || height == 0 {
        return;
    }
    let packed = ((width as u32) << 16) | (height as u32 & 0xffff);
    BOUNDS.store(packed, Ordering::Release);
    let (max_x, max_y) = (width as i32 - 1, height as i32 - 1);
    POS_X.store(
        POS_X.load(Ordering::Relaxed).clamp(0, max_x),
        Ordering::Relaxed,
    );
    POS_Y.store(
        POS_Y.load(Ordering::Relaxed).clamp(0, max_y),
        Ordering::Relaxed,
    );
}

pub fn state() -> MouseState {
    let buttons = BUTTONS.load(Ordering::Acquire);
    with_buttons(
        buttons,
        POS_X.load(Ordering::Acquire),
        POS_Y.load(Ordering::Acquire),
    )
}

fn with_buttons(buttons: u8, x: i32, y: i32) -> MouseState {
    MouseState {
        x,
        y,
        left: buttons & 1 != 0,
        right: buttons & 2 != 0,
        middle: buttons & 4 != 0,
        generation: GENERATION.load(Ordering::Acquire),
    }
}

/// Returns (and clears) the wheel movement accumulated since the last call.
pub fn take_wheel() -> i32 {
    // A device can report any amount; a frame's worth of real scrolling is
    // far less, and the callers multiply it.
    WHEEL.swap(0, Ordering::AcqRel).clamp(-64, 64)
}

fn set_buttons(buttons: u8, x: i32, y: i32) {
    if BUTTONS.swap(buttons, Ordering::AcqRel) == buttons {
        return;
    }
    let write = CHANGE_WRITE.load(Ordering::Relaxed);
    let change = (buttons as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64;
    CHANGES[write as usize % CHANGE_SLOTS].store(change, Ordering::Relaxed);
    CHANGE_WRITE.store(write.wrapping_add(1), Ordering::Release);
}

/// How many changes of the buttons there have been.
pub fn changes_made() -> u32 {
    CHANGE_WRITE.load(Ordering::Acquire)
}

/// Whether the desktop has taken the first `count` of them.
pub fn changes_taken(count: u32) -> bool {
    CHANGE_READ.load(Ordering::Relaxed).wrapping_sub(count) as i32 >= 0
}

/// The pointer as the desktop takes it: every change of a button in its
/// turn, one for each call, then the present state.
pub fn next_state() -> MouseState {
    let now = state();
    let write = CHANGE_WRITE.load(Ordering::Acquire);
    let mut read = CHANGE_READ.load(Ordering::Relaxed);
    if read == write {
        return now;
    }
    if write.wrapping_sub(read) as usize > CHANGE_SLOTS {
        read = write.wrapping_sub(CHANGE_SLOTS as u32);
    }
    let change = CHANGES[read as usize % CHANGE_SLOTS].load(Ordering::Relaxed);
    read = read.wrapping_add(1);
    CHANGE_READ.store(read, Ordering::Relaxed);
    let later = 1 + u64::from(write.wrapping_sub(read));
    MouseState {
        // Each its own number, or the next one would not count as a move.
        generation: now.generation.wrapping_sub(later),
        ..with_buttons(
            (change >> 32) as u8,
            (change >> 16) as u16 as i32,
            change as u16 as i32,
        )
    }
}

/// A click, a right click and a double click that all came and went between
/// two frames, taken one by one.
#[cfg(feature = "boot-test")]
pub fn quick_clicks_self_test() -> bool {
    let place = (POS_X.load(Ordering::Relaxed), POS_Y.load(Ordering::Relaxed));
    let sent = [1u8, 0, 2, 0, 1, 0, 1, 0];
    for buttons in sent {
        inject_motion(buttons, i32::from(buttons), 0, 0);
    }
    let mut last = u64::MAX;
    let mut right = true;
    for buttons in sent {
        let seen = next_state();
        right &= seen.left == (buttons & 1 != 0) && seen.right == (buttons & 2 != 0);
        right &= seen.generation != last;
        last = seen.generation;
    }
    let settled = next_state();
    right &= !settled.left && !settled.right && settled.generation != last;
    // More of them than there is room for: the newest count, none is made up.
    for _ in 0..CHANGE_SLOTS {
        inject_motion(1, 0, 0, 0);
        inject_motion(0, 0, 0, 0);
    }
    let presses = (0..CHANGE_SLOTS * 2).filter(|_| next_state().left).count();
    right &= presses == CHANGE_SLOTS / 2 && !next_state().left;
    POS_X.store(place.0, Ordering::Relaxed);
    POS_Y.store(place.1, Ordering::Relaxed);
    right
}

pub fn ready() -> bool {
    READY.load(Ordering::Acquire) || DEVICE_SEEN.load(Ordering::Acquire)
}

/// Set once a USB pointer has reported: laptops without a PS/2 mouse are
/// otherwise never "ready" and the pointer would stay in the middle.
static DEVICE_SEEN: AtomicBool = AtomicBool::new(false);
static REMAINDER_X: AtomicI32 = AtomicI32::new(0);
static REMAINDER_Y: AtomicI32 = AtomicI32::new(0);

/// Pointer gain in 1/256 steps: wider screens move proportionally faster.
/// No acceleration by report size: a report that piled up while a frame was
/// drawn is not a fast flick, and scaling it up made the pointer jump.
fn gain(_delta_x: i32, _delta_y: i32) -> i32 {
    let width = (BOUNDS.load(Ordering::Relaxed) >> 16) as i32;
    (width * 256 / 1920).clamp(256, 640)
}

fn scaled(delta: i32, gain: i32, remainder: &AtomicI32) -> i32 {
    let total = delta * gain + remainder.load(Ordering::Relaxed);
    let whole = total / 256;
    remainder.store(total - whole * 256, Ordering::Relaxed);
    whole
}

/// A relative report from a USB mouse: like `inject_motion`, with pointer
/// acceleration.
pub fn inject_device_motion(buttons: u8, delta_x: i32, dy_down: i32, wheel: i32) {
    DEVICE_SEEN.store(true, Ordering::Release);
    let gain = gain(delta_x, dy_down);
    let x = scaled(delta_x, gain, &REMAINDER_X);
    let y = scaled(dy_down, gain, &REMAINDER_Y);
    inject_motion(buttons, x, y, wheel);
}

pub fn handle_interrupt() {
    for _ in 0..64 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        let status = unsafe { arch::inb(STATUS) };
        if status & 1 == 0 {
            return;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        let byte = unsafe { arch::inb(DATA) };
        if status & 0x20 != 0 {
            feed_byte(byte);
        } else {
            crate::keyboard::push_scancode(byte);
        }
    }
}

static LAST_BYTE_NS: AtomicU64 = AtomicU64::new(0);
static PS2_REMAINDER_X: AtomicI32 = AtomicI32::new(0);
static PS2_REMAINDER_Y: AtomicI32 = AtomicI32::new(0);

pub fn feed_byte(byte: u8) {
    if ABSOLUTE.load(Ordering::Acquire) {
        drain_vmmouse();
        return;
    }
    // After half a second of silence a byte starts a new packet (as Linux
    // does), so a lost byte can't shift packets for long. A shorter limit
    // split real packets whenever a slow frame delayed this interrupt, and
    // the delta then read as flags sent the pointer back the way it came.
    let now = crate::time::monotonic_nanoseconds();
    if now.saturating_sub(LAST_BYTE_NS.swap(now, Ordering::Relaxed)) > 500_000_000 {
        PACKET_INDEX.store(0, Ordering::Relaxed);
    }
    let index = PACKET_INDEX.load(Ordering::Relaxed) as usize;
    if index == 0 && byte & 0x08 == 0 {
        return;
    }
    // SAFETY: `PACKET` is written only by this interrupt handler, which runs on one processor at a time.
    unsafe {
        core::ptr::write_volatile(core::ptr::addr_of_mut!(PACKET[index]), byte);
    }
    if index < 2 {
        PACKET_INDEX.store((index + 1) as u8, Ordering::Release);
        return;
    }
    PACKET_INDEX.store(0, Ordering::Release);
    // SAFETY: `PACKET` is written only by this interrupt handler, which runs on one processor at a time.
    let flags = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PACKET[0])) };
    let raw_x = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PACKET[1])) };
    let raw_y = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(PACKET[2])) };
    // An overflowed axis is a very fast swipe: take it at full range rather
    // than dropping the packet (which stalled the pointer mid-flick).
    let axis = |raw: u8, negative: bool, overflow: bool| {
        if overflow {
            if negative { -255 } else { 255 }
        } else {
            sign_extend(raw, negative)
        }
    };
    let delta_x = axis(raw_x, flags & 0x10 != 0, flags & 0x40 != 0);
    let delta_y = axis(raw_y, flags & 0x20 != 0, flags & 0x80 != 0);
    // Each PS/2 packet is one sample, so its size is the finger's speed:
    // slow moves stay precise, quick ones cover the screen.
    let speed = delta_x.abs().max(delta_y.abs());
    let gain = gain(delta_x, delta_y) * (256 + ((speed - 2).max(0) * 28).min(384)) / 256;
    let x = scaled(delta_x, gain, &PS2_REMAINDER_X);
    // PS/2 reports "up" as positive; the pointer math below wants "down".
    let y = scaled(-delta_y, gain, &PS2_REMAINDER_Y);
    inject_motion(flags & 0x07, x, y, 0);
}

/// One relative pointer report (PS/2 or USB HID): `buttons` bit 0 = left,
/// 1 = right, 2 = middle; `dy_down` positive moves the pointer down; a
/// positive `wheel` is a scroll away from the user (up).
pub fn inject_motion(buttons: u8, delta_x: i32, dy_down: i32, wheel: i32) {
    PACKETS.fetch_add(1, Ordering::Relaxed);
    if wheel != 0 {
        WHEEL.fetch_add(wheel.saturating_neg(), Ordering::AcqRel);
    }
    if delta_x == 0 && dy_down == 0 {
        set_buttons(
            buttons & 0x07,
            POS_X.load(Ordering::Relaxed),
            POS_Y.load(Ordering::Relaxed),
        );
        return;
    }
    let packed = BOUNDS.load(Ordering::Acquire);
    let max_x = ((packed >> 16) as i32 - 1).max(0);
    let max_y = ((packed & 0xffff) as i32 - 1).max(0);
    let next_x = POS_X
        .load(Ordering::Relaxed)
        .saturating_add(delta_x)
        .clamp(0, max_x);
    let next_y = POS_Y
        .load(Ordering::Relaxed)
        .saturating_add(dy_down)
        .clamp(0, max_y);
    POS_X.store(next_x, Ordering::Release);
    POS_Y.store(next_y, Ordering::Release);
    set_buttons(buttons & 0x07, next_x, next_y);
    GENERATION.fetch_add(1, Ordering::Release);
}

/// One absolute pointer report (USB tablet): `x`/`y` are 0..=0xffff across the
/// screen; buttons and wheel as in `inject_motion`.
pub fn inject_absolute(buttons: u8, x: u32, y: u32, wheel: i32) {
    DEVICE_SEEN.store(true, Ordering::Release);
    PACKETS.fetch_add(1, Ordering::Relaxed);
    if wheel != 0 {
        WHEEL.fetch_add(wheel.saturating_neg(), Ordering::AcqRel);
    }
    let packed = BOUNDS.load(Ordering::Acquire);
    let max_x = ((packed >> 16) as i32 - 1).max(0);
    let max_y = ((packed & 0xffff) as i32 - 1).max(0);
    let next_x = (x.min(0xffff) as u64 * max_x as u64 / 0xffff) as i32;
    let next_y = (y.min(0xffff) as u64 * max_y as u64 / 0xffff) as i32;
    POS_X.store(next_x, Ordering::Release);
    POS_Y.store(next_y, Ordering::Release);
    set_buttons(buttons & 0x07, next_x, next_y);
    GENERATION.fetch_add(1, Ordering::Release);
}

fn sign_extend(value: u8, negative: bool) -> i32 {
    if negative {
        value as i32 - 256
    } else {
        value as i32
    }
}

fn vmmouse_backdoor(command: u32, argument: u32) -> (u32, u32, u32, u32) {
    let mut eax: u32 = VMMOUSE_MAGIC;
    let mut ebx: u64 = argument as u64;
    let mut ecx: u32 = command;
    let mut edx: u32 = VMMOUSE_PORT as u32;
    // SAFETY: the VMware mouse backdoor port: one `in` that only changes the
    // registers named here (rbx is saved around it); elsewhere it reads a
    // value that fails the magic check.
    unsafe {
        core::arch::asm!(
            "xchg rbx, {bx}",
            "in eax, dx",
            "xchg rbx, {bx}",
            bx = inout(reg) ebx,
            inout("eax") eax,
            inout("ecx") ecx,
            inout("edx") edx,
            options(nostack),
        );
    }
    (eax, ebx as u32, ecx, edx)
}

fn enable_vmmouse() -> bool {
    let (version, magic, _, _) = vmmouse_backdoor(VMMOUSE_GETVERSION, 0);
    if magic != VMMOUSE_MAGIC || version == 0xffff_ffff {
        return false;
    }
    vmmouse_backdoor(VMMOUSE_COMMAND, VMMOUSE_CMD_ENABLE);
    let (status, _, _, _) = vmmouse_backdoor(VMMOUSE_STATUS, 0);
    if status & 0xffff == 0 || status & VMMOUSE_ERROR == VMMOUSE_ERROR {
        return false;
    }
    let (data_version, _, _, _) = vmmouse_backdoor(VMMOUSE_DATA, 1);
    if data_version != VMMOUSE_VERSION {
        return false;
    }
    vmmouse_backdoor(VMMOUSE_COMMAND, VMMOUSE_CMD_REQUEST_ABSOLUTE);
    true
}

fn drain_vmmouse() {
    for _ in 0..64 {
        let (status, _, _, _) = vmmouse_backdoor(VMMOUSE_STATUS, 0);
        if status & VMMOUSE_ERROR == VMMOUSE_ERROR {
            ABSOLUTE.store(enable_vmmouse(), Ordering::Release);
            return;
        }
        if status & 0xffff < 4 {
            return;
        }
        let (flags, x, y, z) = vmmouse_backdoor(VMMOUSE_DATA, 4);
        if z != 0 {
            WHEEL.fetch_add((z as i32).clamp(-8, 8), Ordering::AcqRel);
        }
        apply_vmmouse_packet(flags, x, y);
    }
}

fn apply_vmmouse_packet(flags: u32, x: u32, y: u32) {
    let mut buttons = 0u8;
    if flags & VMMOUSE_LEFT != 0 {
        buttons |= 1;
    }
    if flags & VMMOUSE_RIGHT != 0 {
        buttons |= 2;
    }
    if flags & VMMOUSE_MIDDLE != 0 {
        buttons |= 4;
    }
    let packed = BOUNDS.load(Ordering::Acquire);
    let max_x = ((packed >> 16) as i32 - 1).max(0);
    let max_y = ((packed & 0xffff) as i32 - 1).max(0);
    let (next_x, next_y) = if flags & VMMOUSE_RELATIVE != 0 {
        (
            POS_X.load(Ordering::Relaxed) + x as i32,
            POS_Y.load(Ordering::Relaxed) - y as i32,
        )
    } else {
        (
            (x as u64 * max_x as u64 / 0xffff) as i32,
            (y as u64 * max_y as u64 / 0xffff) as i32,
        )
    };
    POS_X.store(next_x.clamp(0, max_x), Ordering::Release);
    POS_Y.store(next_y.clamp(0, max_y), Ordering::Release);
    set_buttons(buttons, next_x.clamp(0, max_x), next_y.clamp(0, max_y));
    PACKETS.fetch_add(1, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Release);
}

fn configure_controller() -> bool {
    if !wait_write() {
        return false;
    }
    // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
    unsafe {
        arch::outb(COMMAND, 0xa8);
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
    let configuration = (unsafe { arch::inb(DATA) } | 0x02) & !0x20;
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
    true
}

fn enable_reporting() -> bool {
    aux_command(0xf6) && aux_command(0xf4)
}

fn aux_command(command: u8) -> bool {
    for _ in 0..3 {
        if !wait_write() {
            return false;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        unsafe {
            arch::outb(COMMAND, 0xd4);
        }
        if !wait_write() {
            return false;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        unsafe {
            arch::outb(DATA, command);
        }
        if !wait_read() {
            return false;
        }
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        match unsafe { arch::inb(DATA) } {
            0xfa => return true,
            0xfe => continue,
            _ => return false,
        }
    }
    false
}

fn wait_write() -> bool {
    for _ in 0..200_000 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        if unsafe { arch::inb(STATUS) } & 2 == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn wait_read() -> bool {
    for _ in 0..2_000_000 {
        // SAFETY: the PS/2 controller's ports (0x60/0x64), which only this driver drives.
        if unsafe { arch::inb(STATUS) } & 1 != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}
