//! A modern (virtio 1.x) virtio-pci tablet for the Linux guest: absolute
//! pointer position, three buttons and a wheel, so the guest's pointer sits
//! exactly where AerOS's is (docs/LINUX_GPU_PLAN.md milestones 1-2).
//!
//! Its registers live in an I/O-port BAR (Linux's modern driver accepts I/O
//! BARs), handled on IOIO exits like the legacy devices. Everything the
//! guest writes (queue addresses, sizes, descriptor contents) is untrusted
//! (rule 7): guest memory is reached only through [`GuestMemory`], whose
//! out-of-range reads come back as zeros, and every index is reduced modulo
//! the queue size before use.

#![cfg_attr(not(feature = "linux-guest"), allow(dead_code))]

/// The guest's memory as the device sees it.
pub trait GuestMemory {
    fn read(&self, gpa: u64, out: &mut [u8]);
    fn write(&mut self, gpa: u64, data: &[u8]);
}

pub const IO_SIZE: u32 = 0x100;
pub const IRQ_LINE: u8 = 9;

const COMMON: u16 = 0x00;
const COMMON_LEN: u16 = 0x40;
const DEVICE: u16 = 0x40;
const DEVICE_LEN: u16 = 0x88;
const NOTIFY: u16 = 0xd0;
const ISR: u16 = 0xd4;

const QUEUES: usize = 2;
const QUEUE_MAX: u16 = 64;
const EVENTS: usize = 128;
/// Absolute axes run 0..=ABS_MAX across the guest screen.
pub const ABS_MAX: u32 = 32767;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const BTN_LEFT: u16 = 0x110;
const REL_WHEEL: u16 = 8;
const NAME: &[u8] = b"AerOS Tablet";

#[derive(Clone, Copy, Default)]
pub(super) struct Queue {
    pub(super) size: u16,
    pub(super) enabled: bool,
    pub(super) desc: u64,
    pub(super) driver: u64,
    pub(super) device: u64,
    pub(super) last_avail: u16,
    pub(super) used: u16,
}

#[derive(Clone, Copy, Default)]
struct Event {
    kind: u16,
    code: u16,
    value: u32,
}

pub struct Tablet {
    command: u16,
    bar: u32,
    device_select: u32,
    driver_select: u32,
    driver_features: [u32; 2],
    status: u8,
    queue_select: u16,
    queues: [Queue; QUEUES],
    isr: u8,
    pub irq_pending: bool,
    config_select: u8,
    config_subsel: u8,
    events: [Event; EVENTS],
    count: usize,
    sent: (u32, u32, u8),
    dropped: bool,
}

impl Tablet {
    pub const fn new(io_base: u32) -> Self {
        Self {
            command: 0,
            bar: io_base | 1,
            device_select: 0,
            driver_select: 0,
            driver_features: [0; 2],
            status: 0,
            queue_select: 0,
            queues: [Queue {
                size: QUEUE_MAX,
                enabled: false,
                desc: 0,
                driver: 0,
                device: 0,
                last_avail: 0,
                used: 0,
            }; QUEUES],
            isr: 0,
            irq_pending: false,
            config_select: 0,
            config_subsel: 0,
            events: [Event {
                kind: 0,
                code: 0,
                value: 0,
            }; EVENTS],
            count: 0,
            sent: (0, 0, 0),
            dropped: false,
        }
    }

    fn reset(&mut self) {
        let (command, bar) = (self.command, self.bar);
        *self = Self::new(0);
        self.command = command;
        self.bar = bar;
    }

    pub fn io_base(&self) -> u32 {
        self.bar & 0xffff_fffc
    }

    /// The I/O window is live: decoding enabled and a real address set.
    pub fn owns_port(&self, port: u16) -> bool {
        let base = self.io_base();
        self.command & 1 != 0
            && base != 0
            && u32::from(port) >= base
            && u32::from(port) < base.saturating_add(IO_SIZE)
    }

    /// The guest's driver is up and has an event queue to fill.
    pub fn active(&self) -> bool {
        self.status & 4 != 0 && self.queues[0].enabled
    }

    /// Type-0 header for a modern virtio input device (0x1af4:0x1052), an
    /// I/O BAR, and the four vendor capabilities that point into it.
    pub fn pci_read_byte(&self, offset: u16) -> u8 {
        const CAPS: [(u8, u8, u16, u16); 4] = [
            (0x40, 1, COMMON, COMMON_LEN),
            (0x50, 2, NOTIFY, 4),
            (0x64, 3, ISR, 1),
            (0x74, 4, DEVICE, DEVICE_LEN),
        ];
        let header = match offset {
            0 => Some(0xf4),
            1 => Some(0x1a),
            2 => Some(0x52),
            3 => Some(0x10),
            4 => Some(self.command as u8),
            5 => Some((self.command >> 8) as u8),
            6 => Some(0x10), // a capability list follows
            8 => Some(1),    // revision 1: modern only
            10 => Some(0x80),
            11 => Some(0x09), // input device controller
            16..=19 => Some((self.bar >> (8 * (offset - 16))) as u8),
            44 => Some(0xf4),
            45 => Some(0x1a),
            46 => Some(0x00),
            47 => Some(0x11),
            52 => Some(0x40),
            60 => Some(IRQ_LINE),
            61 => Some(1),
            _ => None,
        };
        if let Some(byte) = header {
            return byte;
        }
        for (index, &(at, kind, start, length)) in CAPS.iter().enumerate() {
            let size: u16 = if kind == 2 { 20 } else { 16 };
            let Some(field) = offset
                .checked_sub(u16::from(at))
                .filter(|field| *field < size)
            else {
                continue;
            };
            let next = CAPS.get(index + 1).map_or(0, |next| next.0);
            let word = |value: u32, at: u16| (value >> (8 * (field - at))) as u8;
            return match field {
                0 => 0x09,
                1 => next,
                2 => size as u8,
                3 => kind,
                4 => 0, // BAR 0
                8..=11 => word(u32::from(start), 8),
                12..=15 => word(u32::from(length), 12),
                16..=19 => 0, // notify_off_multiplier: one address for all queues
                _ => 0,
            };
        }
        0
    }

    pub fn pci_write_byte(&mut self, offset: u16, value: u8) {
        let shift = |at: u16| 8 * u32::from(offset - at);
        match offset {
            4 => self.command = (self.command & 0xff00) | u16::from(value),
            5 => self.command = (self.command & 0x00ff) | (u16::from(value) << 8),
            16..=19 => {
                let mask = 0xffu32 << shift(16);
                let raw = (self.bar & !mask) | (u32::from(value) << shift(16));
                // Size probing: only the bits above the window's size stick.
                self.bar = (raw & !(IO_SIZE - 1) & 0xffff) | 1;
            }
            _ => {}
        }
    }

    pub fn io_read(&mut self, port: u16, size: u8) -> u32 {
        let offset = (u32::from(port).wrapping_sub(self.io_base())) as u16;
        let mut value = 0u32;
        for lane in 0..u16::from(size.min(4)) {
            value |= u32::from(self.read_byte(offset.saturating_add(lane))) << (8 * lane);
        }
        if offset == ISR {
            self.isr = 0;
        }
        value
    }

    pub fn io_write(&mut self, port: u16, value: u32, size: u8, memory: &mut impl GuestMemory) {
        let offset = (u32::from(port).wrapping_sub(self.io_base())) as u16;
        if offset == NOTIFY {
            match value & 0xffff {
                0 => self.fill(memory),
                1 => self.drain_status(memory),
                _ => {}
            }
            return;
        }
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            self.common_write(offset, value, size);
        } else if offset == DEVICE {
            self.config_select = value as u8;
            if size >= 2 {
                self.config_subsel = (value >> 8) as u8;
            }
        } else if offset == DEVICE + 1 {
            self.config_subsel = value as u8;
        }
    }

    fn queue(&self) -> Option<&Queue> {
        self.queues.get(usize::from(self.queue_select))
    }

    fn read_byte(&self, offset: u16) -> u8 {
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            let (field, at) = common_field(offset);
            let value: u64 = match field {
                0x00 => u64::from(self.device_select),
                // VIRTIO_F_VERSION_1 (bit 32) is the only feature.
                0x04 => u64::from(self.device_select == 1),
                0x08 => u64::from(self.driver_select),
                0x0c => u64::from(
                    *self
                        .driver_features
                        .get(self.driver_select as usize)
                        .unwrap_or(&0),
                ),
                0x10 => 0xffff,
                0x12 => QUEUES as u64,
                0x14 => u64::from(self.status),
                0x15 => 0,
                0x16 => u64::from(self.queue_select),
                0x18 => self.queue().map_or(0, |queue| u64::from(queue.size)),
                0x1a => 0xffff,
                0x1c => self.queue().map_or(0, |queue| u64::from(queue.enabled)),
                0x1e => 0,
                0x20 => self.queue().map_or(0, |queue| queue.desc),
                0x28 => self.queue().map_or(0, |queue| queue.driver),
                0x30 => self.queue().map_or(0, |queue| queue.device),
                _ => 0,
            };
            return (value >> (8 * u32::from(at))) as u8;
        }
        if offset == ISR {
            return self.isr;
        }
        if let Some(field) = offset
            .checked_sub(DEVICE)
            .filter(|field| *field < DEVICE_LEN)
        {
            let (size, data) = input_config(self.config_select, self.config_subsel);
            return match field {
                0 => self.config_select,
                1 => self.config_subsel,
                2 => size,
                3..=7 => 0,
                _ => *data.get(usize::from(field - 8)).unwrap_or(&0),
            };
        }
        0
    }

    fn common_write(&mut self, offset: u16, value: u32, size: u8) {
        let (field, at) = common_field(offset);
        let shift = 8 * u32::from(at);
        let mask = match size {
            1 => 0xffu64,
            2 => 0xffff,
            _ => 0xffff_ffff,
        } << shift;
        let set = |old: u64| (old & !mask) | ((u64::from(value) << shift) & mask);
        match field {
            0x00 => self.device_select = set(u64::from(self.device_select)) as u32,
            0x08 => self.driver_select = set(u64::from(self.driver_select)) as u32,
            0x0c => {
                let select = self.driver_select as usize;
                if let Some(slot) = self.driver_features.get_mut(select) {
                    *slot = set(u64::from(*slot)) as u32;
                }
            }
            0x14 => {
                let status = set(u64::from(self.status)) as u8;
                if status == 0 {
                    self.reset();
                } else {
                    // FEATURES_OK only if the driver took VERSION_1.
                    let wants_ok = status & 8 != 0;
                    self.status = if wants_ok && self.driver_features[1] & 1 == 0 {
                        status & !8
                    } else {
                        status
                    };
                }
            }
            0x16 => self.queue_select = set(u64::from(self.queue_select)) as u16,
            _ => {
                let select = usize::from(self.queue_select);
                let Some(queue) = self.queues.get_mut(select) else {
                    return;
                };
                match field {
                    0x18 => {
                        let wanted = set(u64::from(queue.size)) as u16;
                        queue.size = if wanted.is_power_of_two() && wanted <= QUEUE_MAX {
                            wanted
                        } else {
                            0
                        };
                    }
                    0x1c => {
                        queue.enabled = set(u64::from(queue.enabled)) & 1 != 0 && queue.size != 0
                    }
                    0x20 => queue.desc = set(queue.desc),
                    0x28 => queue.driver = set(queue.driver),
                    0x30 => queue.device = set(queue.device),
                    _ => {}
                }
            }
        }
    }

    /// The host pointer: `(x, y)` on a guest screen of `width` x `height`,
    /// buttons (bit 0 left, 1 right, 2 middle), wheel steps (positive =
    /// towards the user, as AerOS's mouse reports it).
    pub fn feed(
        &mut self,
        (x, y): (i32, i32),
        (width, height): (i32, i32),
        buttons: u8,
        wheel: i32,
        memory: &mut impl GuestMemory,
    ) {
        if !self.active() {
            return;
        }
        let scale = |at: i32, side: i32| -> u32 {
            let side = side.max(2) as u64 - 1;
            let at = at.clamp(0, side as i32) as u64;
            ((at * u64::from(ABS_MAX)) / side) as u32
        };
        let (ax, ay) = (scale(x, width), scale(y, height));
        let mut report = [Event::default(); 7];
        let mut length = 0;
        let mut push = |kind: u16, code: u16, value: u32| {
            if let Some(slot) = report.get_mut(length) {
                *slot = Event { kind, code, value };
                length += 1;
            }
        };
        let resync = core::mem::take(&mut self.dropped);
        if resync || ax != self.sent.0 {
            push(EV_ABS, 0, ax);
        }
        if resync || ay != self.sent.1 {
            push(EV_ABS, 1, ay);
        }
        for bit in 0..3u8 {
            let down = buttons & (1 << bit) != 0;
            if resync || down != (self.sent.2 & (1 << bit) != 0) {
                push(EV_KEY, BTN_LEFT + u16::from(bit), u32::from(down));
            }
        }
        if wheel != 0 {
            push(EV_REL, REL_WHEEL, wheel.saturating_neg() as u32);
        }
        push(EV_SYN, 0, 0);
        if length <= 1 {
            return;
        }
        self.sent = (ax, ay, buttons & 7);
        let motion_only = report[..length - 1]
            .iter()
            .all(|event| event.kind == EV_ABS);
        if motion_only && self.merge_motion(ax, ay) {
            self.fill(memory);
            return;
        }
        if self.count + length > EVENTS {
            // The guest isn't taking events: drop this report and send the
            // whole state with the next one, so no button stays held.
            self.dropped = true;
            return;
        }
        for event in &report[..length] {
            self.events[self.count] = *event;
            self.count += 1;
        }
        self.fill(memory);
    }

    /// A move while the previous queued report is also only a move: update
    /// it in place instead of growing the queue.
    fn merge_motion(&mut self, ax: u32, ay: u32) -> bool {
        let queued = &mut self.events[..self.count];
        let Some(start) = queued
            .iter()
            .rposition(|event| event.kind == EV_SYN)
            .and_then(|end| {
                queued[..end]
                    .iter()
                    .rposition(|event| event.kind == EV_SYN)
                    .map_or(Some(0), |previous| Some(previous + 1))
            })
        else {
            return false;
        };
        let last = &mut queued[start..];
        let Some((syn, axes)) = last.split_last_mut() else {
            return false;
        };
        // Only a report with both axes and nothing else can take the move.
        if syn.kind != EV_SYN
            || axes.iter().any(|event| event.kind != EV_ABS)
            || !axes.iter().any(|event| event.code == 0)
            || !axes.iter().any(|event| event.code == 1)
        {
            return false;
        }
        for event in axes.iter_mut() {
            event.value = if event.code == 0 { ax } else { ay };
        }
        true
    }

    /// Moves queued events into the guest's event buffers.
    fn fill(&mut self, memory: &mut impl GuestMemory) {
        let Some(queue) = self.queues.first().copied().filter(|queue| queue.enabled) else {
            return;
        };
        let mut queue = queue;
        let mut delivered = 0;
        while delivered < self.count {
            let Some((head, address, length)) = next_buffer(&mut queue, memory) else {
                break;
            };
            let event = self.events[delivered];
            if length >= 8 {
                let mut bytes = [0u8; 8];
                bytes[..2].copy_from_slice(&event.kind.to_le_bytes());
                bytes[2..4].copy_from_slice(&event.code.to_le_bytes());
                bytes[4..].copy_from_slice(&event.value.to_le_bytes());
                memory.write(address, &bytes);
            }
            complete(&mut queue, memory, head, if length >= 8 { 8 } else { 0 });
            delivered += 1;
        }
        if delivered > 0 {
            self.events.copy_within(delivered..self.count, 0);
            self.count -= delivered;
            self.isr |= 1;
            self.irq_pending = true;
        }
        self.queues[0] = queue;
    }

    /// The status queue carries LED changes; they are taken and ignored.
    fn drain_status(&mut self, memory: &mut impl GuestMemory) {
        let Some(mut queue) = self.queues.get(1).copied().filter(|queue| queue.enabled) else {
            return;
        };
        let mut any = false;
        for _ in 0..queue.size {
            let Some((head, _, _)) = next_buffer(&mut queue, memory) else {
                break;
            };
            complete(&mut queue, memory, head, 0);
            any = true;
        }
        if any {
            self.isr |= 1;
            self.irq_pending = true;
        }
        self.queues[1] = queue;
    }
}

/// Which 8-byte-aligned-or-smaller common field `offset` falls in, and the
/// byte inside it.
pub(super) fn common_field(offset: u16) -> (u16, u16) {
    const STARTS: [u16; 20] = [
        0x00, 0x04, 0x08, 0x0c, 0x10, 0x12, 0x14, 0x15, 0x16, 0x18, 0x1a, 0x1c, 0x1e, 0x20, 0x28,
        0x30, 0x38, 0x3a, 0x3c, 0x3e,
    ];
    let start = STARTS
        .iter()
        .rev()
        .copied()
        .find(|start| *start <= offset)
        .unwrap_or(0);
    (start, offset - start)
}

/// The next buffer the guest offered: (head index, address, length) of its
/// first descriptor. `None` when the ring is empty or malformed.
fn next_buffer(queue: &mut Queue, memory: &impl GuestMemory) -> Option<(u16, u64, u32)> {
    if queue.size == 0 {
        return None;
    }
    let mut word = [0u8; 2];
    memory.read(queue.driver.checked_add(2)?, &mut word);
    let available = u16::from_le_bytes(word);
    if available == queue.last_avail {
        return None;
    }
    let slot = u64::from(queue.last_avail % queue.size);
    memory.read(queue.driver.checked_add(4 + slot * 2)?, &mut word);
    queue.last_avail = queue.last_avail.wrapping_add(1);
    let head = u16::from_le_bytes(word) % queue.size;
    let mut descriptor = [0u8; 16];
    memory.read(
        queue.desc.checked_add(u64::from(head) * 16)?,
        &mut descriptor,
    );
    let address = u64::from_le_bytes(descriptor[..8].try_into().ok()?);
    let length = u32::from_le_bytes(descriptor[8..12].try_into().ok()?);
    Some((head, address, length))
}

pub(super) fn complete(queue: &mut Queue, memory: &mut impl GuestMemory, head: u16, length: u32) {
    if queue.size == 0 {
        return;
    }
    let slot = u64::from(queue.used % queue.size);
    let mut element = [0u8; 8];
    element[..4].copy_from_slice(&u32::from(head).to_le_bytes());
    element[4..].copy_from_slice(&length.to_le_bytes());
    if let Some(at) = queue.device.checked_add(4 + slot * 8) {
        memory.write(at, &element);
    }
    queue.used = queue.used.wrapping_add(1);
    if let Some(at) = queue.device.checked_add(2) {
        memory.write(at, &queue.used.to_le_bytes());
    }
}

/// virtio-input config answers: (size, payload) for `select`/`subsel`.
fn input_config(select: u8, subsel: u8) -> (u8, [u8; 40]) {
    let mut data = [0u8; 40];
    let size = match (select, subsel) {
        (0x01, _) => {
            data[..NAME.len()].copy_from_slice(NAME);
            NAME.len()
        }
        (0x03, _) => {
            // BUS_VIRTUAL, vendor 0x0627, product 0x0003, version 1.
            data[..8].copy_from_slice(&[0x06, 0, 0x27, 0x06, 0x03, 0, 1, 0]);
            8
        }
        (0x11, 1) => {
            data[(BTN_LEFT / 8) as usize] = 0x07;
            (BTN_LEFT / 8) as usize + 1
        }
        (0x11, 2) => {
            data[(REL_WHEEL / 8) as usize] = 1 << (REL_WHEEL % 8);
            (REL_WHEEL / 8) as usize + 1
        }
        (0x11, 3) => {
            data[0] = 0x03;
            1
        }
        (0x12, 0 | 1) => {
            data[4..8].copy_from_slice(&ABS_MAX.to_le_bytes());
            20
        }
        _ => 0,
    };
    (size as u8, data)
}

/// Guest memory for tests: 64 KiB, out-of-range reads are zeros.
#[cfg(feature = "boot-test")]
pub(super) struct TestMemory(pub(super) [u8; 0x10000]);

#[cfg(feature = "boot-test")]
impl GuestMemory for TestMemory {
    fn read(&self, gpa: u64, out: &mut [u8]) {
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = usize::try_from(gpa)
                .ok()
                .and_then(|at| at.checked_add(index))
                .and_then(|at| self.0.get(at))
                .copied()
                .unwrap_or(0);
        }
    }
    fn write(&mut self, gpa: u64, data: &[u8]) {
        for (index, byte) in data.iter().enumerate() {
            if let Some(slot) = usize::try_from(gpa)
                .ok()
                .and_then(|at| at.checked_add(index))
                .and_then(|at| self.0.get_mut(at))
            {
                *slot = *byte;
            }
        }
    }
}

/// Brings the tablet up the way Linux's driver does (features, queue 0),
/// offers four buffers, sends a move and a click, and checks the guest gets
/// ABS_X/ABS_Y/BTN_LEFT/SYN at the exact scaled position; then fuzzes the
/// ring with random descriptors and indexes (no panic, no write outside the
/// test memory). Returns (events delivered, verified).
#[cfg(feature = "boot-test")]
pub fn self_test() -> (usize, bool) {
    let mut memory = TestMemory([0; 0x10000]);
    let mut tablet = Tablet::new(0xc100);
    let base = 0xc100u16;
    tablet.pci_write_byte(4, 1);
    let named = (0..NAME.len()).all(|index| {
        tablet.io_write(base + DEVICE, 0x01, 1, &mut memory);
        tablet.io_read(base + DEVICE + 8 + index as u16, 1) as u8 == NAME[index]
    });
    let identity = tablet.pci_read_byte(2) == 0x52 && tablet.pci_read_byte(0x40) == 0x09;
    tablet.io_write(base + 0x08, 1, 4, &mut memory);
    tablet.io_write(base + 0x0c, 1, 4, &mut memory);
    tablet.io_write(base + 0x14, 1 | 2 | 8, 1, &mut memory);
    let features_ok = tablet.io_read(base + 0x14, 1) & 8 != 0;
    let (desc, driver, device) = (0x1000u64, 0x2000u64, 0x3000u64);
    tablet.io_write(base + 0x16, 0, 2, &mut memory);
    tablet.io_write(base + 0x18, 8, 2, &mut memory);
    for (at, value) in [(0x20u16, desc), (0x28, driver), (0x30, device)] {
        tablet.io_write(base + at, value as u32, 4, &mut memory);
        tablet.io_write(base + at + 4, (value >> 32) as u32, 4, &mut memory);
    }
    tablet.io_write(base + 0x1c, 1, 2, &mut memory);
    tablet.io_write(base + 0x14, 1 | 2 | 4 | 8, 1, &mut memory);
    let offer = |memory: &mut TestMemory, count: u16| {
        for index in 0..count {
            let mut descriptor = [0u8; 16];
            descriptor[..8].copy_from_slice(&(0x4000u64 + u64::from(index) * 8).to_le_bytes());
            descriptor[8..12].copy_from_slice(&8u32.to_le_bytes());
            descriptor[12..14].copy_from_slice(&2u16.to_le_bytes());
            memory.write(desc + u64::from(index) * 16, &descriptor);
            memory.write(driver + 4 + u64::from(index) * 2, &index.to_le_bytes());
        }
        memory.write(driver + 2, &count.to_le_bytes());
    };
    offer(&mut memory, 8);
    tablet.feed((960, 540), (1921, 1081), 0, 0, &mut memory);
    tablet.feed((960, 540), (1921, 1081), 1, 0, &mut memory);
    let mut used = [0u8; 2];
    memory.read(device + 2, &mut used);
    let delivered = u16::from_le_bytes(used) as usize;
    let event = |index: u64| {
        let mut bytes = [0u8; 8];
        memory.read(0x4000 + index * 8, &mut bytes);
        (
            u16::from_le_bytes([bytes[0], bytes[1]]),
            u16::from_le_bytes([bytes[2], bytes[3]]),
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        )
    };
    let half = ABS_MAX / 2;
    let exact = event(0) == (EV_ABS, 0, half)
        && event(1) == (EV_ABS, 1, half)
        && event(2) == (EV_SYN, 0, 0)
        && event(3) == (EV_KEY, BTN_LEFT, 1)
        && event(4) == (EV_SYN, 0, 0);
    // Hostile rings: random addresses, sizes, indexes and descriptors.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..2000 {
        let at = (next() % 0x10000) as usize;
        let value = next() as u8;
        if let Some(byte) = memory.0.get_mut(at) {
            *byte = value;
        }
        if next() % 16 == 0 {
            let field = [0x18u16, 0x20, 0x28, 0x30, 0x1c, 0x16][(next() % 6) as usize];
            tablet.io_write(base + field, next() as u32, 4, &mut memory);
        }
        let buttons = (next() % 8) as u8;
        tablet.feed(
            ((next() % 4000) as i32 - 1000, (next() % 4000) as i32 - 1000),
            ((next() % 3000) as i32, (next() % 3000) as i32),
            buttons,
            (next() % 5) as i32 - 2,
            &mut memory,
        );
        let _ = tablet.io_read(base + (next() % 0x100) as u16, 4);
    }
    let verified =
        named && identity && features_ok && delivered == 5 && exact && tablet.count <= EVENTS;
    (delivered, verified)
}
