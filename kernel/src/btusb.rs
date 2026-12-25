//! MediaTek MT7961 Bluetooth over USB: the firmware upload (WMT commands, as
//! Linux's btmtk does), HCI bring-up, and a scan for nearby devices (LE
//! advertising and classic inquiry). Every step is logged to `BT.LOG` on the
//! boot partition; a `BTOFF.TXT` there turns Bluetooth off.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::memory::FrameAllocator;
use crate::sync::TicketLock;

const FIRMWARE: &[u8; 11] = b"MT7961B BIN";
const FIRMWARE_PAGES: u64 = 160;
const LOG_BYTES: usize = 12 * 1024;
const EVENT_MAX: usize = 260;
const QUEUE: usize = 16;
pub const MAX_DEVICES: usize = 24;
const SCAN_MS: u64 = 12_000;

const WMT_PATCH_DOWNLOAD: u8 = 0x01;
const WMT_FUNC_CTRL: u8 = 0x06;
const EP_RESET_OPTION: u32 = 0x7401_1890;

const HCI_COMMAND: [u8; 8] = [0x20, 0, 0, 0, 0, 0, 0, 0];
const WMT_EVENT: [u8; 8] = [0xc0, 0x01, 0x30, 0x00, 0x00, 0x00, 0, 0];

static PRESENT: AtomicBool = AtomicBool::new(false);

// ---- log ------------------------------------------------------------------

struct Log {
    bytes: [u8; LOG_BYTES],
    len: usize,
}

static LOG: TicketLock<Log> = TicketLock::new(Log {
    bytes: [0; LOG_BYTES],
    len: 0,
});

struct Line {
    bytes: [u8; 192],
    len: usize,
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let take = text.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

fn note(arguments: core::fmt::Arguments<'_>) {
    let mut line = Line {
        bytes: [0; 192],
        len: 0,
    };
    let ms = now_ms();
    let _ = write!(line, "[{}.{:03}] ", ms / 1000, ms % 1000);
    let _ = line.write_fmt(arguments);
    let _ = line.write_str("\n");
    if let Ok(text) = core::str::from_utf8(&line.bytes[..line.len]) {
        crate::serial::format(format_args!("AEROS_BT {text}"));
    }
    let mut log = LOG.lock();
    if log.len + line.len > LOG_BYTES {
        log.len = 0;
    }
    let at = log.len;
    log.bytes[at..at + line.len].copy_from_slice(&line.bytes[..line.len]);
    log.len += line.len;
}

macro_rules! note {
    ($($argument:tt)*) => { note(format_args!($($argument)*)) };
}

pub fn save_log() {
    let log = LOG.lock();
    if log.len != 0 {
        let _ = crate::fat::write_root_file(b"BT      LOG", &log.bytes[..log.len]);
    }
}

fn now_ms() -> u64 {
    crate::time::monotonic_nanoseconds() / 1_000_000
}

fn pause_us(us: u64) {
    let end = crate::time::monotonic_nanoseconds() + us * 1000;
    while crate::time::monotonic_nanoseconds() < end {
        core::hint::spin_loop();
    }
}

fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

// ---- HCI events from the interrupt endpoint ----------------------------------

struct Events {
    partial: [u8; EVENT_MAX],
    partial_len: usize,
    queue: [[u8; EVENT_MAX]; QUEUE],
    lens: [usize; QUEUE],
    head: usize,
    count: usize,
}

static EVENTS: TicketLock<Events> = TicketLock::new(Events {
    partial: [0; EVENT_MAX],
    partial_len: 0,
    queue: [[0; EVENT_MAX]; QUEUE],
    lens: [0; QUEUE],
    head: 0,
    count: 0,
});

/// Bytes the controller sent on its event endpoint (called by the USB
/// driver); events may span several transfers.
pub fn event_bytes(chunk: &[u8]) {
    let mut events = EVENTS.lock();
    for &byte in chunk {
        let at = events.partial_len;
        if at < EVENT_MAX {
            events.partial[at] = byte;
            events.partial_len += 1;
        }
        let len = events.partial_len;
        if len >= 2 && len == 2 + events.partial[1] as usize {
            if events.count == QUEUE {
                events.head = (events.head + 1) % QUEUE;
                events.count -= 1;
            }
            let slot = (events.head + events.count) % QUEUE;
            let partial = events.partial;
            events.queue[slot][..len].copy_from_slice(&partial[..len]);
            events.lens[slot] = len;
            events.count += 1;
            events.partial_len = 0;
        }
    }
}

fn next_event(out: &mut [u8; EVENT_MAX]) -> Option<usize> {
    let mut events = EVENTS.lock();
    if events.count == 0 {
        return None;
    }
    let head = events.head;
    let len = events.lens[head];
    out[..len].copy_from_slice(&events.queue[head][..len]);
    events.head = (head + 1) % QUEUE;
    events.count -= 1;
    Some(len)
}

// ---- found devices --------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Device {
    pub address: [u8; 6],
    pub name: [u8; 32],
    pub name_len: usize,
    pub rssi: i8,
    pub low_energy: bool,
    /// LE address type (0 public, 1 random).
    pub addr_type: u8,
    /// 1 keyboard, 2 mouse, 3 other input device, 0 unknown.
    pub kind: u8,
    name_asked: bool,
}

impl Device {
    pub const EMPTY: Self = Self {
        address: [0; 6],
        name: [0; 32],
        name_len: 0,
        rssi: -127,
        low_energy: false,
        addr_type: 0,
        kind: 0,
        name_asked: false,
    };

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }
}

struct Radio {
    address: [u8; 6],
    scan_until: u64,
    devices: [Device; MAX_DEVICES],
    count: usize,
}

static RADIO: TicketLock<Radio> = TicketLock::new(Radio {
    address: [0; 6],
    scan_until: 0,
    devices: [Device::EMPTY; MAX_DEVICES],
    count: 0,
});

/// Records a device heard in a scan; `data` is advertising / EIR data.
fn heard(address: [u8; 6], addr_type: u8, rssi: i8, low_energy: bool, data: &[u8]) {
    let mut name: &[u8] = &[];
    let mut kind = 0u8;
    let mut at = 0;
    while at + 1 < data.len() {
        let len = data[at] as usize;
        if len == 0 || at + 1 + len > data.len() {
            break;
        }
        let field = &data[at + 2..at + 1 + len];
        if (data[at + 1] == 0x09 || (data[at + 1] == 0x08 && name.is_empty())) && len > 1 {
            name = field;
        }
        match data[at + 1] {
            0x19 if field.len() >= 2 => {
                kind = match le16(field, 0) {
                    0x03c1 => 1,
                    0x03c2 => 2,
                    0x03c0..=0x03cf => 3,
                    _ => kind,
                }
            }
            0x02 | 0x03
                if kind == 0 && field.chunks_exact(2).any(|uuid| le16(uuid, 0) == 0x1812) =>
            {
                kind = 3
            }
            _ => {}
        }
        at += 1 + len;
    }
    let mut radio = RADIO.lock();
    let count = radio.count;
    let index = match radio.devices[..count]
        .iter()
        .position(|device| device.address == address)
    {
        Some(index) => index,
        None if count < MAX_DEVICES => {
            radio.devices[count] = Device {
                address,
                low_energy,
                addr_type,
                ..Device::EMPTY
            };
            radio.count += 1;
            count
        }
        // Full (a busy place): a keyboard or mouse, a named device or a
        // nearer one takes the place of the least useful entry, so the
        // user's own device still shows up.
        None => {
            let worth = |kind: u8, named: bool, rssi: i8| {
                i32::from(kind != 0) * 1000 + i32::from(named) * 300 + i32::from(rssi)
            };
            let incoming = worth(kind, !name.is_empty(), rssi);
            let Some((weakest, score)) = radio.devices[..count]
                .iter()
                .enumerate()
                .map(|(index, device)| {
                    (index, worth(device.kind, device.name_len > 0, device.rssi))
                })
                .min_by_key(|(_, score)| *score)
            else {
                return;
            };
            if incoming <= score {
                return;
            }
            radio.devices[weakest] = Device {
                address,
                low_energy,
                addr_type,
                ..Device::EMPTY
            };
            weakest
        }
    };
    let device = &mut radio.devices[index];
    device.rssi = device.rssi.max(rssi);
    if kind != 0 {
        device.kind = kind;
    }
    if !name.is_empty() {
        // Cut on a character boundary, or `Device::name` shows nothing.
        let mut take = name.len().min(32);
        while take > 0 && core::str::from_utf8(&name[..take]).is_err() {
            take -= 1;
        }
        device.name[..take].copy_from_slice(&name[..take]);
        device.name_len = take;
    }
}

fn handle_event(event: &[u8]) {
    if event.len() < 2 {
        return;
    }
    match event[0] {
        // LE advertising reports.
        0x3e if event.len() > 3 && event[2] == 0x02 => {
            let mut at = 4;
            for _ in 0..event[3] {
                if at + 9 > event.len() {
                    break;
                }
                let mut address = [0u8; 6];
                address.copy_from_slice(&event[at + 2..at + 8]);
                let len = event[at + 8] as usize;
                let Some(data) = event.get(at + 9..at + 9 + len) else {
                    break;
                };
                let rssi = event.get(at + 9 + len).map_or(-127, |byte| *byte as i8);
                heard(address, event[at + 1], rssi, true, data);
                at += 10 + len;
            }
        }
        // Extended inquiry result (classic, with the device's name).
        0x2f if event.len() >= 17 => {
            let mut address = [0u8; 6];
            address.copy_from_slice(&event[3..9]);
            heard(address, 0, event[16] as i8, false, &event[17..]);
        }
        // Inquiry result with RSSI.
        0x22 if event.len() >= 17 => {
            let mut address = [0u8; 6];
            address.copy_from_slice(&event[3..9]);
            heard(address, 0, event[16] as i8, false, &[]);
        }
        0x3e if event.len() > 3 && matches!(event[2], 0x01 | 0x08 | 0x09) => link_event(event),
        0x05 | 0x08 => link_event(event),
        0x01 => {
            note!(
                "inquiry complete (status {})",
                event.get(2).copied().unwrap_or(0xff)
            );
            ask_next_name();
        }
        // Remote name request complete.
        0x07 if event.len() >= 9 => {
            let mut address = [0u8; 6];
            address.copy_from_slice(&event[3..9]);
            if event[2] == 0 {
                let raw = &event[9..];
                let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
                let mut radio = RADIO.lock();
                let count = radio.count;
                if let Some(device) = radio.devices[..count]
                    .iter_mut()
                    .find(|device| device.address == address)
                {
                    let mut take = end.min(32);
                    while take > 0 && core::str::from_utf8(&raw[..take]).is_err() {
                        take -= 1;
                    }
                    device.name[..take].copy_from_slice(&raw[..take]);
                    device.name_len = take;
                }
            }
            ask_next_name();
        }
        _ => {}
    }
}

/// Asks the next unnamed classic device for its name (one at a time; each
/// answer asks the next).
fn ask_next_name() {
    let address = {
        let mut radio = RADIO.lock();
        let count = radio.count;
        let Some(device) = radio.devices[..count]
            .iter_mut()
            .find(|device| !device.low_energy && device.name_len == 0 && !device.name_asked)
        else {
            return;
        };
        device.name_asked = true;
        device.address
    };
    let mut parameters = [0u8; 10];
    parameters[..6].copy_from_slice(&address);
    parameters[6] = 1;
    let _ = hci_send(0x0419, &parameters);
}

// ---- commands -------------------------------------------------------------------

fn hci_send(opcode: u16, parameters: &[u8]) -> bool {
    let mut packet = [0u8; 3 + 255];
    let len = parameters.len().min(255);
    packet[..2].copy_from_slice(&opcode.to_le_bytes());
    packet[2] = len as u8;
    packet[3..3 + len].copy_from_slice(&parameters[..len]);
    crate::xhci::bluetooth_control(HCI_COMMAND, &mut packet[..3 + len], false)
}

/// Sends an HCI command and waits for its completion. Returns the status
/// (0 = success) and copies the return parameters into `out`.
fn hci(opcode: u16, parameters: &[u8], out: &mut [u8]) -> Option<u8> {
    if !hci_send(opcode, parameters) {
        note!("command {:#06x} not sent", opcode);
        return None;
    }
    let end = now_ms() + 2000;
    let mut event = [0u8; EVENT_MAX];
    while now_ms() < end {
        crate::xhci::poll();
        while let Some(len) = next_event(&mut event) {
            let event = &event[..len];
            match event[0] {
                0x0e if len >= 6 && le16(event, 3) == opcode => {
                    let rest = &event[6..];
                    let take = rest.len().min(out.len());
                    out[..take].copy_from_slice(&rest[..take]);
                    return Some(event[5]);
                }
                0x0f if len >= 6 && le16(event, 4) == opcode => return Some(event[2]),
                _ => handle_event(event),
            }
        }
        pause_us(200);
    }
    note!("command {:#06x}: no answer", opcode);
    None
}

/// A WMT command (MediaTek's vendor channel inside HCI command 0xfc6f); the
/// answer comes back on a vendor control request, polled. Returns the event.
fn wmt(op: u8, flag: u8, data: &[u8]) -> Option<[u8; 64]> {
    let mut parameters = [0u8; 5 + 250];
    let len = data.len().min(250);
    parameters[0] = 1;
    parameters[1] = op;
    parameters[2..4].copy_from_slice(&((len + 1) as u16).to_le_bytes());
    parameters[4] = flag;
    parameters[5..5 + len].copy_from_slice(&data[..len]);
    if !hci_send(0xfc6f, &parameters[..5 + len]) {
        return None;
    }
    let end = now_ms() + 3000;
    loop {
        let mut reply = [0u8; 64];
        if crate::xhci::bluetooth_control(WMT_EVENT, &mut reply, true)
            && reply[0] == 0xe4
            && reply[3] == op
        {
            return Some(reply);
        }
        if now_ms() > end {
            return None;
        }
        pause_us(50);
    }
}

fn register_read(address: u32) -> Option<u32> {
    let mut value = [0u8; 4];
    let setup = [
        0xc0,
        0x63,
        (address >> 16) as u8,
        (address >> 24) as u8,
        address as u8,
        (address >> 8) as u8,
        0,
        0,
    ];
    crate::xhci::bluetooth_control(setup, &mut value, true).then(|| u32::from_le_bytes(value))
}

fn register_write(address: u32, value: u32) -> bool {
    let mut data = value.to_le_bytes();
    let setup = [
        0x5e,
        0x02,
        (address >> 16) as u8,
        (address >> 24) as u8,
        address as u8,
        (address >> 8) as u8,
        0,
        0,
    ];
    crate::xhci::bluetooth_control(setup, &mut data, false)
}

// ---- bring-up -----------------------------------------------------------------

fn upload_firmware(firmware: &[u8]) -> bool {
    if firmware.len() < 96 {
        note!("firmware too small");
        return false;
    }
    let sections = le32(firmware, 32 + 12) as usize;
    if sections == 0 || sections > 16 || 96 + 64 * sections > firmware.len() {
        note!("firmware layout not understood ({} sections)", sections);
        return false;
    }
    note!(
        "firmware built {}, {} sections",
        core::str::from_utf8(&firmware[..14]).unwrap_or("?"),
        sections
    );
    let started = now_ms();
    let mut sent = 0usize;
    for index in 0..sections {
        let map = &firmware[96 + 64 * index..96 + 64 * (index + 1)];
        let offset = le32(map, 4) as usize;
        let size = le32(map, 16) as usize;
        if size == 0 {
            continue;
        }
        if offset > firmware.len() || size > firmware.len() - offset {
            note!("section {} out of bounds", index);
            return false;
        }
        let mut command = [0u8; 53];
        command[1..].copy_from_slice(&map[12..64]);
        let mut state = 0u8;
        for _ in 0..20 {
            let Some(reply) = wmt(WMT_PATCH_DOWNLOAD, 0, &command) else {
                note!("section {}: no answer to the download request", index);
                return false;
            };
            state = reply[6];
            if state != 1 {
                break;
            }
            pause_us(100_000);
        }
        match state {
            2 => {
                note!("section {} already loaded", index);
                continue;
            }
            1 => {
                note!("section {} still busy", index);
                return false;
            }
            _ => {}
        }
        let body = &firmware[offset..offset + size];
        let chunks = body.len().div_ceil(250);
        for (number, chunk) in body.chunks(250).enumerate() {
            let flag = if number == 0 {
                1
            } else if number + 1 == chunks {
                3
            } else {
                2
            };
            match wmt(WMT_PATCH_DOWNLOAD, flag, chunk) {
                Some(reply) if reply[6] != 1 => sent += chunk.len(),
                Some(_) => {
                    note!("section {}: firmware busy at chunk {}", index, number);
                    return false;
                }
                None => {
                    note!(
                        "section {}: chunk {} of {} unanswered",
                        index,
                        number,
                        chunks
                    );
                    return false;
                }
            }
        }
        note!("section {} sent ({} bytes)", index, size);
    }
    pause_us(110_000);
    note!(
        "firmware upload done: {} bytes in {} ms",
        sent,
        now_ms() - started
    );
    true
}

/// The firmware in memory while `bring_up` sends it: address and size.
static FIRMWARE_AT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The processor `bring_up` runs on; 0 is the bootstrap processor, done.
static WORKER: AtomicU64 = AtomicU64::new(0);

/// Finds the Bluetooth controller and reads its firmware; `bring_up` does the
/// slow rest on a processor that has nothing to do yet, or here without one.
/// `finish` waits for it.
pub fn initialize(frames: &mut FrameAllocator) -> bool {
    if crate::fat::root_file_size(b"BTOFF   TXT").is_some() {
        note!("skipped: BTOFF.TXT is on the boot partition");
        save_log();
        return false;
    }
    let Some((vendor, product)) = crate::xhci::bluetooth_id() else {
        note!("no Bluetooth controller on USB");
        return false;
    };
    let chip = register_read(0x7001_0200).unwrap_or(0);
    let version = register_read(0x8002_1004).unwrap_or(0);
    let flavor = register_read(0x7001_0020).unwrap_or(0);
    note!(
        "controller {:04x}:{:04x} chip {:#x} firmware version {:#x} flavor {}",
        vendor,
        product,
        chip,
        version,
        (flavor >> 7) & 1
    );
    if chip & 0xffff != 0x7961 {
        note!("not an MT7961; left alone");
        save_log();
        return false;
    }
    if (flavor >> 7) & 1 != 0 || version & 0xff != 1 {
        note!("this chip wants a different firmware file than MT7961B.BIN; trying anyway");
    }
    let Some(size) = crate::fat::root_file_size(FIRMWARE).map(|size| size as usize) else {
        note!("MT7961B.BIN missing from the boot partition");
        save_log();
        return false;
    };
    if size as u64 > FIRMWARE_PAGES * 4096 {
        note!("firmware file too large: {}", size);
        save_log();
        return false;
    }
    let Some(memory) = frames.allocate_dma(FIRMWARE_PAGES, 1) else {
        note!("no memory for the firmware");
        save_log();
        return false;
    };
    let address = memory.address();
    let loaded = crate::fat::load_root_file(FIRMWARE, 0, address, FIRMWARE_PAGES * 4096)
        == Some(size as u64);
    if !loaded {
        frames.release_contiguous(address, FIRMWARE_PAGES);
        note!("firmware not loaded (read=false)");
        save_log();
        return false;
    }
    FIRMWARE_AT[0].store(address, Ordering::Release);
    FIRMWARE_AT[1].store(size as u64, Ordering::Release);
    // The last processor is the screen log's watchdog, the second one reads
    // the Linux guest's disk.
    let online = crate::smp::online_mask();
    let last = 63 - u64::from(online.leading_zeros().min(63));
    let spare = (2..last).rev().find(|cpu| online & (1 << cpu) != 0);
    if let Some(cpu) = spare {
        WORKER.store(cpu, Ordering::Release);
        if crate::smp::start_job(cpu as usize, bring_up, 0) {
            return true;
        }
        WORKER.store(0, Ordering::Release);
    }
    bring_up(0);
    finish(frames);
    present()
}

/// Waits for `bring_up` and gives its memory back.
pub fn finish(frames: &mut FrameAllocator) {
    const LIMIT_MS: u64 = 20_000;
    let cpu = WORKER.swap(0, Ordering::AcqRel) as usize;
    if cpu != 0 {
        let end = now_ms() + LIMIT_MS;
        while !crate::smp::reap_job(cpu) {
            if now_ms() > end {
                // It still reads the memory, so that stays its own.
                note!("bring-up did not finish");
                return;
            }
            core::hint::spin_loop();
        }
    }
    let address = FIRMWARE_AT[0].swap(0, Ordering::AcqRel);
    if address != 0 {
        frames.release_contiguous(address, FIRMWARE_PAGES);
        save_log();
    }
}

/// Sends the firmware, then sets the controller up and starts a scan.
fn bring_up(_argument: u64) {
    let (address, size) = (
        FIRMWARE_AT[0].load(Ordering::Acquire),
        FIRMWARE_AT[1].load(Ordering::Acquire),
    );
    // SAFETY: the DMA block `initialize` filled with `size` bytes; `finish`
    // frees it only after this has returned.
    let firmware =
        unsafe { core::slice::from_raw_parts(address as usize as *const u8, size as usize) };
    if !upload_firmware(firmware) {
        note!("firmware not loaded");
        return;
    }
    let reset_option = register_write(EP_RESET_OPTION, 0x0001_0001);
    let enabled = wmt(WMT_FUNC_CTRL, 0, &[1]);
    note!(
        "endpoint reset option={} enable={}",
        reset_option,
        enabled.map_or(-1, |reply| i32::from(u16::from_be_bytes([
            reply[7], reply[8]
        ])))
    );
    let mut out = [0u8; 16];
    let reset = hci(0x0c03, &[], &mut out);
    note!("reset status {:?}", reset);
    if reset != Some(0) {
        return;
    }
    if hci(0x1009, &[], &mut out) == Some(0) {
        let mut address = [0u8; 6];
        address.copy_from_slice(&out[..6]);
        RADIO.lock().address = address;
        note!(
            "address {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            address[5],
            address[4],
            address[3],
            address[2],
            address[1],
            address[0]
        );
    }
    if hci(0x1001, &[], &mut out) == Some(0) {
        note!(
            "HCI version {} revision {:#x}, LMP {} subversion {:#x}",
            out[0],
            le16(&out, 1),
            out[3],
            le16(&out, 6)
        );
    }
    load_bonds();
    // Includes extended inquiry results (bit 54) and LE meta events (bit 61).
    let _ = hci(0x0c01, &0x3dbf_f807_ffff_ffffu64.to_le_bytes(), &mut out);
    PRESENT.store(true, Ordering::Release);
    scan();
}

/// Starts a scan for nearby devices (LE advertising and classic inquiry).
pub fn scan() -> bool {
    if !present() {
        return false;
    }
    {
        let mut radio = RADIO.lock();
        radio.count = 0;
        radio.scan_until = now_ms() + SCAN_MS;
    }
    let mut out = [0u8; 8];
    let parameters = hci(0x200b, &[1, 0x30, 0x00, 0x30, 0x00, 0, 0], &mut out);
    let enabled = hci(0x200c, &[1, 1], &mut out);
    let _ = hci(0x0c45, &[2], &mut out);
    let inquiry = hci(0x0401, &[0x33, 0x8b, 0x9e, 8, 0], &mut out);
    note!(
        "scan started: le={:?}/{:?} classic={:?}",
        parameters,
        enabled,
        inquiry
    );
    true
}

pub fn scanning() -> bool {
    RADIO.lock().scan_until != 0
}

pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

/// Handles events; ends a scan when its time is up. Cheap when idle.
pub fn poll() {
    if !present() {
        return;
    }
    let mut event = [0u8; EVENT_MAX];
    while let Some(len) = next_event(&mut event) {
        handle_event(&event[..len]);
    }
    take_acl();
    advance_link();
    let until = RADIO.lock().scan_until;
    if until == 0 || now_ms() < until {
        return;
    }
    let mut out = [0u8; 8];
    let _ = hci(0x200c, &[0, 0], &mut out);
    let _ = hci(0x0402, &[], &mut out);
    let mut found = [Device::EMPTY; MAX_DEVICES];
    let count = devices(&mut found);
    RADIO.lock().scan_until = 0;
    note!("scan done: {} devices", count);
    for device in &found[..count] {
        let a = device.address;
        note!(
            "  {} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} {} dBm {}",
            if device.name_len == 0 {
                "(no name)"
            } else {
                device.name()
            },
            a[5],
            a[4],
            a[3],
            a[2],
            a[1],
            a[0],
            device.rssi,
            if device.low_energy { "LE" } else { "classic" }
        );
    }
    save_log();
}

/// The devices heard in the last scan, named ones first, strongest first.
pub fn devices(out: &mut [Device]) -> usize {
    let radio = RADIO.lock();
    let count = radio.count.min(out.len());
    out[..count].copy_from_slice(&radio.devices[..count]);
    out[..count]
        .sort_unstable_by_key(|device| (device.name_len == 0, core::cmp::Reverse(device.rssi)));
    count
}

// ---- LE connections: ACL, L2CAP, pairing, HID over GATT -------------------------
//
// One link at a time, as the central. Pairing is LE legacy "Just Works" (the
// controller does the AES through HCI LE Encrypt); keyboards and mice are run
// in boot protocol, whose reports have a fixed layout. Pairings are kept in
// BTKEYS.DAT on the boot partition and bonded devices are reconnected.

const ACL_MAX: usize = 520;
const ACL_QUEUE: usize = 16;
const PDU_MAX: usize = 512;
const CID_ATT: u16 = 4;
const CID_SMP: u16 = 6;
const BONDS: usize = 4;
const BOND_BYTES: usize = 68;
const BOND_FILE: &[u8; 11] = b"BTKEYS  DAT";
const BOND_MAGIC: &[u8; 4] = b"AEB1";
const CONNECT_MS: u64 = 20_000;
const FAILED_SHOWN_MS: u64 = 15_000;

struct AclQueue {
    partial: [u8; ACL_MAX],
    partial_len: usize,
    declared: usize,
    queue: [[u8; ACL_MAX]; ACL_QUEUE],
    lens: [usize; ACL_QUEUE],
    head: usize,
    count: usize,
}

static ACL: TicketLock<AclQueue> = TicketLock::new(AclQueue {
    partial: [0; ACL_MAX],
    partial_len: 0,
    declared: 0,
    queue: [[0; ACL_MAX]; ACL_QUEUE],
    lens: [0; ACL_QUEUE],
    head: 0,
    count: 0,
});

/// Bytes from the controller's ACL data endpoint (called by the USB driver).
pub fn acl_bytes(chunk: &[u8]) {
    let mut acl = ACL.lock();
    for &byte in chunk {
        let at = acl.partial_len;
        if at < ACL_MAX {
            acl.partial[at] = byte;
        }
        acl.partial_len += 1;
        if acl.partial_len == 4 {
            let declared = 4 + le16(&acl.partial, 2) as usize;
            acl.declared = declared;
        }
        if acl.partial_len >= 4 && acl.partial_len == acl.declared {
            let len = acl.partial_len;
            if len <= ACL_MAX {
                if acl.count == ACL_QUEUE {
                    acl.head = (acl.head + 1) % ACL_QUEUE;
                    acl.count -= 1;
                }
                let slot = (acl.head + acl.count) % ACL_QUEUE;
                let partial = acl.partial;
                acl.queue[slot][..len].copy_from_slice(&partial[..len]);
                acl.lens[slot] = len;
                acl.count += 1;
            }
            acl.partial_len = 0;
        }
    }
}

fn next_acl(out: &mut [u8; ACL_MAX]) -> Option<usize> {
    let mut acl = ACL.lock();
    if acl.count == 0 {
        return None;
    }
    let head = acl.head;
    let len = acl.lens[head];
    out[..len].copy_from_slice(&acl.queue[head][..len]);
    acl.head = (head + 1) % ACL_QUEUE;
    acl.count -= 1;
    Some(len)
}

// ---- pairings ---------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Bond {
    used: bool,
    address: [u8; 6],
    addr_type: u8,
    ltk: [u8; 16],
    ediv: u16,
    rand: [u8; 8],
    name: [u8; 32],
    name_len: u8,
}

impl Bond {
    const EMPTY: Self = Self {
        used: false,
        address: [0; 6],
        addr_type: 0,
        ltk: [0; 16],
        ediv: 0,
        rand: [0; 8],
        name: [0; 32],
        name_len: 0,
    };

    fn encode(&self, out: &mut [u8]) {
        out[0] = u8::from(self.used);
        out[1..7].copy_from_slice(&self.address);
        out[7] = self.addr_type;
        out[8..24].copy_from_slice(&self.ltk);
        out[24..26].copy_from_slice(&self.ediv.to_le_bytes());
        out[26..34].copy_from_slice(&self.rand);
        out[34] = self.name_len;
        out[35..67].copy_from_slice(&self.name);
    }

    fn decode(bytes: &[u8]) -> Self {
        let mut bond = Self::EMPTY;
        bond.used = bytes[0] == 1;
        bond.address.copy_from_slice(&bytes[1..7]);
        bond.addr_type = bytes[7];
        bond.ltk.copy_from_slice(&bytes[8..24]);
        bond.ediv = le16(bytes, 24);
        bond.rand.copy_from_slice(&bytes[26..34]);
        bond.name_len = bytes[34].min(32);
        bond.name.copy_from_slice(&bytes[35..67]);
        bond
    }
}

static BOND_TABLE: TicketLock<[Bond; BONDS]> = TicketLock::new([Bond::EMPTY; BONDS]);

fn load_bonds() {
    let mut bytes = [0u8; 4 + BONDS * BOND_BYTES];
    let Some(read) = crate::fat::read_root_file(BOND_FILE, &mut bytes) else {
        return;
    };
    if read < bytes.len() || &bytes[..4] != BOND_MAGIC {
        return;
    }
    let mut table = BOND_TABLE.lock();
    for (index, bond) in table.iter_mut().enumerate() {
        *bond = Bond::decode(&bytes[4 + index * BOND_BYTES..4 + (index + 1) * BOND_BYTES]);
    }
    let count = table.iter().filter(|bond| bond.used).count();
    drop(table);
    note!("{} paired device(s) remembered", count);
}

fn save_bonds() {
    let mut bytes = [0u8; 4 + BONDS * BOND_BYTES];
    bytes[..4].copy_from_slice(BOND_MAGIC);
    let table = *BOND_TABLE.lock();
    for (index, bond) in table.iter().enumerate() {
        bond.encode(&mut bytes[4 + index * BOND_BYTES..4 + (index + 1) * BOND_BYTES]);
    }
    if !crate::fat::write_root_file(BOND_FILE, &bytes) {
        note!("could not save pairings");
    }
}

fn bond_for(address: [u8; 6]) -> Option<Bond> {
    BOND_TABLE
        .lock()
        .iter()
        .copied()
        .find(|bond| bond.used && bond.address == address)
}

fn remember_bond(bond: Bond) {
    {
        let mut table = BOND_TABLE.lock();
        let slot = table
            .iter()
            .position(|known| known.used && known.address == bond.address)
            .or_else(|| table.iter().position(|known| !known.used))
            .unwrap_or(0);
        table[slot] = bond;
    }
    save_bonds();
}

fn forget_bond(address: [u8; 6]) {
    {
        let mut table = BOND_TABLE.lock();
        for bond in table.iter_mut().filter(|bond| bond.address == address) {
            *bond = Bond::EMPTY;
        }
    }
    save_bonds();
}

/// Whether this device has been paired.
pub fn paired(address: [u8; 6]) -> bool {
    bond_for(address).is_some()
}

// ---- the link ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Connecting,
    /// Connected; security (pairing or the saved key) starts next.
    Connected,
    Pairing,
    Encrypting,
    Discovering,
    Ready,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gatt {
    None,
    Service,
    Characteristics,
    Cccds,
    EnableKeyboard,
    EnableMouse,
    Done,
}

#[derive(Clone, Copy)]
struct Link {
    stage: Stage,
    /// A reconnection to a paired device (no time limit, no messages).
    background: bool,
    since: u64,
    handle: u16,
    address: [u8; 6],
    addr_type: u8,
    name: [u8; 32],
    name_len: usize,
    rx: [u8; PDU_MAX + 4],
    rx_len: usize,
    rx_need: usize,
    preq: [u8; 7],
    pres: [u8; 7],
    mrand: [u8; 16],
    sconfirm: [u8; 16],
    ltk: [u8; 16],
    got_ltk: bool,
    with_saved_key: bool,
    /// LE Secure Connections: both sides asked for it. The controller makes
    /// the P-256 key pair and the DHKey; `lesc` does the rest.
    sc: bool,
    local_key: [u8; 64],
    have_local: bool,
    peer_key: [u8; 64],
    have_peer: bool,
    dhkey: [u8; 32],
    have_dhkey: bool,
    nb: [u8; 16],
    have_nb: bool,
    mac_key: [u8; 16],
    check_sent: bool,
    gatt: Gatt,
    hid_start: u16,
    hid_end: u16,
    values: [u16; 16],
    value_count: usize,
    protocol: u16,
    keyboard: u16,
    mouse: u16,
    keyboard_cccd: u16,
    mouse_cccd: u16,
    previous: [u8; 8],
    note: &'static str,
}

impl Link {
    const EMPTY: Self = Self {
        stage: Stage::Idle,
        background: false,
        since: 0,
        handle: 0,
        address: [0; 6],
        addr_type: 0,
        name: [0; 32],
        name_len: 0,
        rx: [0; PDU_MAX + 4],
        rx_len: 0,
        rx_need: 0,
        preq: [0; 7],
        pres: [0; 7],
        mrand: [0; 16],
        sconfirm: [0; 16],
        ltk: [0; 16],
        got_ltk: false,
        with_saved_key: false,
        sc: false,
        local_key: [0; 64],
        have_local: false,
        peer_key: [0; 64],
        have_peer: false,
        dhkey: [0; 32],
        have_dhkey: false,
        nb: [0; 16],
        have_nb: false,
        mac_key: [0; 16],
        check_sent: false,
        gatt: Gatt::None,
        hid_start: 0,
        hid_end: 0,
        values: [0; 16],
        value_count: 0,
        protocol: 0,
        keyboard: 0,
        mouse: 0,
        keyboard_cccd: 0,
        mouse_cccd: 0,
        previous: [0; 8],
        note: "",
    };

    fn up(&self) -> bool {
        matches!(
            self.stage,
            Stage::Connected
                | Stage::Pairing
                | Stage::Encrypting
                | Stage::Discovering
                | Stage::Ready
        )
    }
}

static LINK: TicketLock<Link> = TicketLock::new(Link::EMPTY);

fn fail(note: &'static str) {
    let mut link = LINK.lock();
    link.stage = Stage::Failed;
    link.since = now_ms();
    link.note = note;
    drop(link);
    note!("link failed: {}", note);
    save_log();
}

/// Ends the link (the controller reports the disconnection).
fn hang_up(reason: u8) {
    let (up, handle) = {
        let link = LINK.lock();
        (link.up(), link.handle)
    };
    if up {
        let [low, high] = handle.to_le_bytes();
        let _ = hci_send(0x0406, &[low, high, reason]);
    }
}

fn l2cap_send(cid: u16, payload: &[u8]) -> bool {
    let handle = LINK.lock().handle;
    let len = payload.len().min(72);
    let mut packet = [0u8; 8 + 72];
    packet[..2].copy_from_slice(&(handle & 0x0fff).to_le_bytes());
    packet[2..4].copy_from_slice(&((4 + len) as u16).to_le_bytes());
    packet[4..6].copy_from_slice(&(len as u16).to_le_bytes());
    packet[6..8].copy_from_slice(&cid.to_le_bytes());
    packet[8..8 + len].copy_from_slice(&payload[..len]);
    crate::xhci::bluetooth_acl_send(&packet[..8 + len])
}

/// AES-128 by the controller (HCI LE Encrypt); key and block little-endian,
/// as SMP sends them.
fn encrypt(key: &[u8; 16], block: &[u8; 16]) -> Option<[u8; 16]> {
    let mut parameters = [0u8; 32];
    parameters[..16].copy_from_slice(key);
    parameters[16..].copy_from_slice(block);
    let mut out = [0u8; 16];
    (hci(0x2017, &parameters, &mut out) == Some(0)).then_some(out)
}

/// SMP's confirm value function c1.
#[allow(clippy::too_many_arguments)]
fn c1(
    k: &[u8; 16],
    r: &[u8; 16],
    preq: &[u8; 7],
    pres: &[u8; 7],
    iat: u8,
    ia: &[u8; 6],
    rat: u8,
    ra: &[u8; 6],
) -> Option<[u8; 16]> {
    let mut p1 = [0u8; 16];
    p1[0] = iat;
    p1[1] = rat;
    p1[2..9].copy_from_slice(preq);
    p1[9..16].copy_from_slice(pres);
    let mut p2 = [0u8; 16];
    p2[..6].copy_from_slice(ra);
    p2[6..12].copy_from_slice(ia);
    let mut block = [0u8; 16];
    for index in 0..16 {
        block[index] = r[index] ^ p1[index];
    }
    let mut block = encrypt(k, &block)?;
    for index in 0..16 {
        block[index] ^= p2[index];
    }
    encrypt(k, &block)
}

/// SMP's key generation function s1.
fn s1(k: &[u8; 16], r1: &[u8; 16], r2: &[u8; 16]) -> Option<[u8; 16]> {
    let mut block = [0u8; 16];
    block[..8].copy_from_slice(&r2[..8]);
    block[8..].copy_from_slice(&r1[..8]);
    encrypt(k, &block)
}

fn start_encryption(ltk: &[u8; 16], ediv: u16, rand: &[u8; 8]) -> bool {
    let handle = LINK.lock().handle;
    let mut parameters = [0u8; 28];
    parameters[..2].copy_from_slice(&handle.to_le_bytes());
    parameters[2..10].copy_from_slice(rand);
    parameters[10..12].copy_from_slice(&ediv.to_le_bytes());
    parameters[12..].copy_from_slice(ltk);
    let mut out = [0u8; 4];
    hci(0x2019, &parameters, &mut out) == Some(0)
}

fn create_connection(address: [u8; 6], addr_type: u8, name: &[u8], background: bool) -> bool {
    let mut parameters = [0u8; 25];
    parameters[..2].copy_from_slice(&0x0060u16.to_le_bytes());
    parameters[2..4].copy_from_slice(&0x0030u16.to_le_bytes());
    parameters[5] = addr_type & 1;
    parameters[6..12].copy_from_slice(&address);
    parameters[13..15].copy_from_slice(&0x0006u16.to_le_bytes());
    parameters[15..17].copy_from_slice(&0x000cu16.to_le_bytes());
    parameters[19..21].copy_from_slice(&0x01f4u16.to_le_bytes());
    {
        let mut link = LINK.lock();
        *link = Link::EMPTY;
        link.stage = Stage::Connecting;
        link.background = background;
        link.since = now_ms();
        link.address = address;
        link.addr_type = addr_type & 1;
        let take = name.len().min(32);
        link.name[..take].copy_from_slice(&name[..take]);
        link.name_len = take;
    }
    let mut out = [0u8; 4];
    let status = hci(0x200d, &parameters, &mut out);
    note!(
        "connecting to {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}{}: {:?}",
        address[5],
        address[4],
        address[3],
        address[2],
        address[1],
        address[0],
        if background {
            " (paired, waiting for it)"
        } else {
            ""
        },
        status
    );
    if status != Some(0) {
        fail("Could not start connecting");
        return false;
    }
    true
}

/// Pairs with (or reconnects to) a device from the scan list. Keyboards and
/// mice over Bluetooth LE.
pub fn connect(device: &Device) {
    if !present() {
        return;
    }
    let current = *LINK.lock();
    if current.address == device.address
        && (current.up() || (current.stage == Stage::Connecting && !current.background))
    {
        return;
    }
    if !device.low_energy {
        let mut link = LINK.lock();
        *link = Link::EMPTY;
        link.address = device.address;
        link.stage = Stage::Failed;
        link.since = now_ms();
        link.note = "Only Bluetooth LE keyboards and mice can pair so far";
        return;
    }
    let mut out = [0u8; 4];
    if current.up() {
        hang_up(0x13);
    } else if current.stage == Stage::Connecting {
        let _ = hci(0x200e, &[], &mut out);
    }
    if RADIO.lock().scan_until != 0 {
        let _ = hci(0x200c, &[0, 0], &mut out);
        let _ = hci(0x0402, &[], &mut out);
        RADIO.lock().scan_until = 0;
    }
    let _ = create_connection(
        device.address,
        device.addr_type,
        &device.name[..device.name_len],
        false,
    );
}

/// What the link is doing for this device, for Settings.
pub fn link_status(address: [u8; 6]) -> Option<&'static str> {
    let link = LINK.lock();
    if link.address != address {
        return None;
    }
    match link.stage {
        Stage::Idle => None,
        Stage::Connecting if link.background => None,
        Stage::Connecting => Some("Connecting..."),
        Stage::Connected | Stage::Pairing => Some("Pairing..."),
        Stage::Encrypting => Some("Securing..."),
        Stage::Discovering => Some("Setting up..."),
        Stage::Ready => Some("Connected"),
        Stage::Failed => Some("Didn't pair"),
    }
}

/// A line for Settings: the connected device, or why pairing failed.
pub fn link_line(out: &mut [u8; 96]) -> usize {
    let link = *LINK.lock();
    let mut line = crate::shell::Text::<96>::new();
    let name = core::str::from_utf8(&link.name[..link.name_len]).unwrap_or("");
    let name = if name.is_empty() { "The device" } else { name };
    match link.stage {
        Stage::Ready => {
            let _ = write!(line, "{name} is connected.");
        }
        Stage::Failed if !link.note.is_empty() => {
            let _ = write!(line, "{}", link.note);
        }
        _ => {}
    }
    let bytes = line.as_str().as_bytes();
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len()
}

/// Changes whenever the link moves on (so Settings redraws).
pub fn link_signature() -> u64 {
    let link = LINK.lock();
    link.stage as u64 | u64::from(link.address[0]) << 8 | u64::from(link.address[1]) << 16
}

/// LE Connection Complete, Disconnection Complete, Encryption Change.
fn link_event(event: &[u8]) {
    match event[0] {
        0x3e if event.len() >= 14 && event[2] == 0x01 => {
            let mut address = [0u8; 6];
            address.copy_from_slice(&event[8..14]);
            let status = event[3];
            let mut link = LINK.lock();
            // 0x02: a connection attempt that was cancelled.
            if link.stage != Stage::Connecting || link.address != address || status == 0x02 {
                return;
            }
            if status == 0 {
                link.handle = le16(event, 4) & 0x0fff;
                link.addr_type = event[7] & 1;
                link.stage = Stage::Connected;
                link.since = now_ms();
                drop(link);
                note!("connected (handle {:#x})", le16(event, 4) & 0x0fff);
            } else {
                let background = link.background;
                drop(link);
                if !background {
                    fail("Could not connect");
                } else {
                    LINK.lock().stage = Stage::Idle;
                }
            }
        }
        // Our P-256 public key for this pairing, made by the controller.
        0x3e if event.len() >= 68 && event[2] == 0x08 => {
            let mut link = LINK.lock();
            if link.stage != Stage::Pairing || !link.sc || link.have_local {
                return;
            }
            if event[3] != 0 {
                drop(link);
                refuse(0x08, "Pairing failed (the radio made no key)");
                return;
            }
            link.local_key.copy_from_slice(&event[4..68]);
            link.have_local = true;
            let mut message = [0u8; 65];
            message[0] = 0x0c;
            message[1..].copy_from_slice(&link.local_key);
            drop(link);
            let _ = l2cap_send(CID_SMP, &message);
        }
        // The shared DHKey from the device's public key.
        0x3e if event.len() >= 36 && event[2] == 0x09 => {
            let mut link = LINK.lock();
            if link.stage != Stage::Pairing || !link.sc || !link.have_peer || link.have_dhkey {
                return;
            }
            if event[3] != 0 {
                drop(link);
                // The controller refuses a key that isn't on the curve.
                refuse(0x08, "Pairing failed (the device's key was refused)");
                return;
            }
            link.dhkey.copy_from_slice(&event[4..36]);
            link.have_dhkey = true;
            let ready = link.have_nb;
            drop(link);
            if ready {
                send_dhkey_check();
            }
        }
        0x05 if event.len() >= 6 => {
            let handle = le16(event, 3) & 0x0fff;
            let reason = event[5];
            let link = *LINK.lock();
            if !link.up() || link.handle != handle {
                return;
            }
            note!("disconnected (reason {:#04x})", reason);
            match link.stage {
                Stage::Ready => {
                    let mut link = LINK.lock();
                    link.stage = Stage::Idle;
                    link.note = "";
                }
                _ if reason == 0x3d || reason == 0x06 => {
                    fail("The saved pairing didn't match. Try again.")
                }
                _ => fail("The device hung up while pairing"),
            }
            save_log();
        }
        0x08 if event.len() >= 6 => {
            let handle = le16(event, 3) & 0x0fff;
            let mut link = LINK.lock();
            if !link.up() || link.handle != handle {
                return;
            }
            if event[2] == 0 && event[5] != 0 {
                link.stage = Stage::Discovering;
                link.gatt = Gatt::None;
                let fresh_sc = link.sc && link.got_ltk && !link.with_saved_key;
                let copy = *link;
                drop(link);
                note!("link encrypted");
                if fresh_sc {
                    keep_bond(&copy, 0, [0; 8]);
                    note!("paired (Secure Connections) and remembered");
                }
            } else {
                let saved = link.with_saved_key;
                let address = link.address;
                drop(link);
                note!("encryption failed (status {:#04x})", event[2]);
                if saved {
                    forget_bond(address);
                    hang_up(0x05);
                    fail("The saved pairing was refused. Pair it again.");
                } else {
                    hang_up(0x05);
                    fail("The device refused to pair");
                }
            }
        }
        _ => {}
    }
}

/// Moves the link along: security after connecting, discovery after it,
/// time limits, reconnecting paired devices.
fn advance_link() {
    let link = *LINK.lock();
    let now = now_ms();
    match link.stage {
        Stage::Idle => {
            let bond = BOND_TABLE.lock().iter().copied().find(|bond| bond.used);
            if let Some(bond) = bond {
                let _ = create_connection(
                    bond.address,
                    bond.addr_type,
                    &bond.name[..bond.name_len as usize],
                    true,
                );
            }
        }
        Stage::Connecting if !link.background && now.saturating_sub(link.since) > CONNECT_MS => {
            let mut out = [0u8; 4];
            let _ = hci(0x200e, &[], &mut out);
            fail("No answer. Is it in pairing mode?");
        }
        Stage::Connected => {
            if let Some(bond) = bond_for(link.address) {
                {
                    let mut link = LINK.lock();
                    link.stage = Stage::Encrypting;
                    link.with_saved_key = true;
                }
                if !start_encryption(&bond.ltk, bond.ediv, &bond.rand) {
                    hang_up(0x13);
                    fail("Could not secure the link");
                }
            } else {
                // Pairing Request: no input/output, bonding and Secure
                // Connections, 16-byte keys; a device without Secure
                // Connections hands over its encryption key instead.
                let request = [0x01, 0x03, 0x00, 0x09, 16, 0x00, 0x01];
                {
                    let mut link = LINK.lock();
                    link.stage = Stage::Pairing;
                    link.preq = request;
                }
                let _ = l2cap_send(CID_SMP, &request);
            }
        }
        Stage::Pairing | Stage::Encrypting | Stage::Discovering
            if now.saturating_sub(link.since) > 30_000 =>
        {
            hang_up(0x13);
            fail("Pairing took too long");
        }
        Stage::Discovering if link.gatt == Gatt::None => {
            LINK.lock().gatt = Gatt::Service;
            let _ = l2cap_send(
                CID_ATT,
                &[0x06, 0x01, 0x00, 0xff, 0xff, 0x00, 0x28, 0x12, 0x18],
            );
        }
        Stage::Failed if now.saturating_sub(link.since) > FAILED_SHOWN_MS => {
            LINK.lock().stage = Stage::Idle;
        }
        _ => {}
    }
}

/// Puts ACL fragments back together; a whole L2CAP frame goes to its
/// channel.
fn take_acl() {
    let mut packet = [0u8; ACL_MAX];
    while let Some(len) = next_acl(&mut packet) {
        if len < 4 {
            continue;
        }
        let head = le16(&packet, 0);
        let data = &packet[4..len];
        let mut frame = [0u8; PDU_MAX];
        let complete = {
            let mut link = LINK.lock();
            if !link.up() || head & 0x0fff != link.handle {
                continue;
            }
            if head >> 12 & 3 == 0b01 {
                if link.rx_need == 0 {
                    continue;
                }
            } else {
                if data.len() < 4 {
                    continue;
                }
                link.rx_need = 4 + le16(data, 0) as usize;
                link.rx_len = 0;
                if link.rx_need > PDU_MAX + 4 {
                    link.rx_need = 0;
                    continue;
                }
            }
            let at = link.rx_len;
            let take = data.len().min(link.rx_need - at);
            link.rx[at..at + take].copy_from_slice(&data[..take]);
            link.rx_len += take;
            if link.rx_len < link.rx_need {
                None
            } else {
                let size = link.rx_need - 4;
                frame[..size].copy_from_slice(&link.rx[4..4 + size]);
                link.rx_need = 0;
                Some((le16(&link.rx, 2), size))
            }
        };
        match complete {
            Some((CID_SMP, size)) => smp(&frame[..size]),
            Some((CID_ATT, size)) => att(&frame[..size]),
            _ => {}
        }
    }
}

/// Saves the link's key for reconnecting.
fn keep_bond(link: &Link, ediv: u16, rand: [u8; 8]) {
    let mut bond = Bond::EMPTY;
    bond.used = true;
    bond.address = link.address;
    bond.addr_type = link.addr_type;
    bond.ltk = link.ltk;
    bond.ediv = ediv;
    bond.rand = rand;
    bond.name[..link.name_len].copy_from_slice(&link.name[..link.name_len]);
    bond.name_len = link.name_len as u8;
    remember_bond(bond);
}

/// Tells the device why pairing stopped, hangs up and shows `note`.
fn refuse(reason: u8, note: &'static str) {
    let _ = l2cap_send(CID_SMP, &[0x05, reason]);
    hang_up(0x05);
    fail(note);
}

/// An address as f5/f6 take it: type, then the address most significant
/// byte first (HCI carries it the other way round).
fn address_field(kind: u8, address: &[u8; 6]) -> [u8; 7] {
    let mut field = [0u8; 7];
    field[0] = kind;
    field[1..].copy_from_slice(&crate::lesc::reversed(address));
    field
}

/// Once the DHKey and the device's nonce are both in: derive the keys and
/// send our DHKey check.
fn send_dhkey_check() {
    let link = *LINK.lock();
    let own = RADIO.lock().address;
    if link.check_sent {
        return;
    }
    let (na, nb) = (
        crate::lesc::reversed(&link.mrand),
        crate::lesc::reversed(&link.nb),
    );
    let (a1, a2) = (
        address_field(0, &own),
        address_field(link.addr_type, &link.address),
    );
    let (mac, ltk) = crate::lesc::f5(&crate::lesc::reversed(&link.dhkey), &na, &nb, &a1, &a2);
    let io = [link.preq[3], link.preq[2], link.preq[1]];
    let check = crate::lesc::f6(&mac, &na, &nb, &[0; 16], &io, &a1, &a2);
    {
        let mut link = LINK.lock();
        link.mac_key = mac;
        link.ltk = crate::lesc::reversed(&ltk);
        link.dhkey = [0; 32];
        link.check_sent = true;
    }
    let mut message = [0u8; 17];
    message[0] = 0x0d;
    message[1..].copy_from_slice(&crate::lesc::reversed(&check));
    let _ = l2cap_send(CID_SMP, &message);
}

/// Keys may be handed over once the link a fresh pairing set up is encrypted.
fn key_distribution(link: &Link) -> bool {
    matches!(link.stage, Stage::Discovering | Stage::Ready) && !link.with_saved_key
}

/// The Security Manager, as the initiator of LE legacy pairing.
fn smp(pdu: &[u8]) {
    let Some(&code) = pdu.first() else {
        return;
    };
    let link = *LINK.lock();
    let own = RADIO.lock().address;
    match code {
        // Pairing Response: send our confirm value.
        0x02 if link.stage == Stage::Pairing && pdu.len() >= 7 => {
            // The short-term key is never shortened: a device that wants a
            // weaker key doesn't get paired.
            if pdu[4] < 16 {
                let _ = l2cap_send(CID_SMP, &[0x05, 0x06]);
                hang_up(0x05);
                fail("It only supports weak encryption keys");
                return;
            }
            let mut pres = [0u8; 7];
            pres.copy_from_slice(&pdu[..7]);
            let mut mrand = [0u8; 16];
            let _ = crate::random::fill(&mut mrand);
            if pres[3] & 0x08 != 0 && link.preq[3] & 0x08 != 0 {
                {
                    let mut link = LINK.lock();
                    link.pres = pres;
                    link.mrand = mrand;
                    link.sc = true;
                }
                // The controller answers with an LE event (`link_event`).
                let mut out = [0u8; 4];
                if hci(0x2025, &[], &mut out) != Some(0) {
                    refuse(0x08, "Pairing failed (the radio made no key)");
                }
                return;
            }
            let Some(confirm) = c1(
                &[0; 16],
                &mrand,
                &link.preq,
                &pres,
                0,
                &own,
                link.addr_type,
                &link.address,
            ) else {
                hang_up(0x05);
                fail("Pairing failed (encryption unavailable)");
                return;
            };
            {
                let mut link = LINK.lock();
                link.pres = pres;
                link.mrand = mrand;
            }
            let mut message = [0u8; 17];
            message[0] = 0x03;
            message[1..].copy_from_slice(&confirm);
            let _ = l2cap_send(CID_SMP, &message);
        }
        // The device's public key: the controller works out the DHKey.
        0x0c if link.stage == Stage::Pairing
            && link.sc
            && link.have_local
            && !link.have_peer
            && pdu.len() >= 65 =>
        {
            let mut peer = [0u8; 64];
            peer.copy_from_slice(&pdu[1..65]);
            // Our own key sent back would make the pairing worthless.
            if peer == link.local_key {
                refuse(0x08, "Pairing failed (bad key from the device)");
                return;
            }
            {
                let mut link = LINK.lock();
                link.peer_key = peer;
                link.have_peer = true;
            }
            let mut out = [0u8; 4];
            if hci(0x2026, &peer, &mut out) != Some(0) {
                refuse(0x08, "Pairing failed (the device's key was refused)");
            }
        }
        // Pairing Confirm with Secure Connections only after both keys.
        0x03 if link.sc && !link.have_peer => {}
        // Pairing Confirm from the device: send our random value.
        0x03 if link.stage == Stage::Pairing && pdu.len() >= 17 => {
            LINK.lock().sconfirm.copy_from_slice(&pdu[1..17]);
            let mut message = [0u8; 17];
            message[0] = 0x04;
            message[1..].copy_from_slice(&link.mrand);
            let _ = l2cap_send(CID_SMP, &message);
        }
        // Secure Connections: the device's nonce must match its confirm.
        0x04 if link.stage == Stage::Pairing && link.sc && link.have_peer && pdu.len() >= 17 => {
            let mut nb = [0u8; 16];
            nb.copy_from_slice(&pdu[1..17]);
            let peer_x: [u8; 32] = link.peer_key[..32].try_into().unwrap_or([0; 32]);
            let local_x: [u8; 32] = link.local_key[..32].try_into().unwrap_or([0; 32]);
            let check = crate::lesc::f4(
                &crate::lesc::reversed(&peer_x),
                &crate::lesc::reversed(&local_x),
                &crate::lesc::reversed(&nb),
                0,
            );
            if !crate::auth::constant_time_eq(&check, &crate::lesc::reversed(&link.sconfirm)) {
                refuse(0x04, "Pairing check failed");
                return;
            }
            let ready = {
                let mut link = LINK.lock();
                link.nb = nb;
                link.have_nb = true;
                link.have_dhkey
            };
            if ready {
                send_dhkey_check();
            }
        }
        // The device's DHKey check: both sides hold the same keys.
        0x0d if link.stage == Stage::Pairing && link.sc && link.check_sent && pdu.len() >= 17 => {
            let (na, nb) = (
                crate::lesc::reversed(&link.mrand),
                crate::lesc::reversed(&link.nb),
            );
            let (a1, a2) = (
                address_field(0, &own),
                address_field(link.addr_type, &link.address),
            );
            let io = [link.pres[3], link.pres[2], link.pres[1]];
            let expected = crate::lesc::f6(&link.mac_key, &nb, &na, &[0; 16], &io, &a2, &a1);
            if !crate::auth::constant_time_eq(&pdu[1..17], &crate::lesc::reversed(&expected)) {
                refuse(0x0b, "Pairing check failed");
                return;
            }
            let ltk = {
                let mut link = LINK.lock();
                link.got_ltk = true;
                link.mac_key = [0; 16];
                link.since = now_ms();
                link.ltk
            };
            if !start_encryption(&ltk, 0, &[0; 8]) {
                hang_up(0x05);
                fail("Could not secure the link");
            }
        }
        // Pairing Random from the device: check it, then encrypt with the
        // short-term key.
        0x04 if link.stage == Stage::Pairing && pdu.len() >= 17 => {
            let mut srand = [0u8; 16];
            srand.copy_from_slice(&pdu[1..17]);
            let check = c1(
                &[0; 16],
                &srand,
                &link.preq,
                &link.pres,
                0,
                &own,
                link.addr_type,
                &link.address,
            );
            if check != Some(link.sconfirm) {
                let _ = l2cap_send(CID_SMP, &[0x05, 0x04]);
                hang_up(0x05);
                fail("Pairing check failed");
                return;
            }
            let Some(stk) = s1(&[0; 16], &srand, &link.mrand) else {
                hang_up(0x05);
                fail("Pairing failed (encryption unavailable)");
                return;
            };
            LINK.lock().since = now_ms();
            if !start_encryption(&stk, 0, &[0; 8]) {
                hang_up(0x05);
                fail("Could not secure the link");
            }
        }
        0x05 => {
            note!(
                "pairing refused, reason {:#04x}",
                pdu.get(1).copied().unwrap_or(0)
            );
            hang_up(0x13);
            fail(match pdu.get(1) {
                Some(0x03) => "It wants a passkey; that isn't supported yet",
                Some(0x05) => "It refused pairing (not in pairing mode?)",
                _ => "It refused to pair",
            });
        }
        // Encryption Information: the device's long-term key. Only on a link
        // this pairing just encrypted, never before or on a saved-key one.
        0x06 if pdu.len() >= 17 && !link.sc && key_distribution(&link) => {
            let mut link = LINK.lock();
            link.ltk.copy_from_slice(&pdu[1..17]);
            link.got_ltk = true;
        }
        // Master Identification: with the key above, the pairing is kept.
        0x07 if pdu.len() >= 11 && !link.sc && link.got_ltk && key_distribution(&link) => {
            let mut rand = [0u8; 8];
            rand.copy_from_slice(&pdu[3..11]);
            keep_bond(&link, le16(pdu, 1), rand);
            note!("paired and remembered");
        }
        // Security Request from the device.
        0x0b if link.stage == Stage::Discovering || link.stage == Stage::Ready => {}
        _ => {}
    }
}

fn read_by_type(start: u16, end: u16, uuid: u16) {
    let mut request = [0x08, 0, 0, 0, 0, 0, 0];
    request[1..3].copy_from_slice(&start.to_le_bytes());
    request[3..5].copy_from_slice(&end.to_le_bytes());
    request[5..7].copy_from_slice(&uuid.to_le_bytes());
    let _ = l2cap_send(CID_ATT, &request);
}

fn write_request(handle: u16, value: &[u8]) {
    let mut request = [0u8; 8];
    request[0] = 0x12;
    request[1..3].copy_from_slice(&handle.to_le_bytes());
    let len = value.len().min(5);
    request[3..3 + len].copy_from_slice(&value[..len]);
    let _ = l2cap_send(CID_ATT, &request[..3 + len]);
}

/// The attribute protocol: the device's notifications, its requests to us
/// (we serve no attributes), and answers to our discovery.
fn att(pdu: &[u8]) {
    let Some(&op) = pdu.first() else {
        return;
    };
    match op {
        0x1b if pdu.len() >= 3 => report(le16(pdu, 1), &pdu[3..]),
        0x1d if pdu.len() >= 3 => {
            report(le16(pdu, 1), &pdu[3..]);
            let _ = l2cap_send(CID_ATT, &[0x1e]);
        }
        0x02 => {
            let _ = l2cap_send(CID_ATT, &[0x03, 23, 0]);
        }
        0x04 | 0x06 | 0x08 | 0x0a | 0x0c | 0x0e | 0x10 | 0x12 | 0x16 | 0x18 | 0x20 => {
            let handle = if pdu.len() >= 3 { le16(pdu, 1) } else { 0 };
            let code = if matches!(op, 0x04 | 0x06 | 0x08 | 0x10) {
                0x0a
            } else {
                0x06
            };
            let [low, high] = handle.to_le_bytes();
            let _ = l2cap_send(CID_ATT, &[0x01, op, low, high, code]);
        }
        _ => discovery(pdu),
    }
}

/// A notification: a boot mouse or keyboard report.
fn report(handle: u16, value: &[u8]) {
    let (mouse, keyboard, previous, encrypted) = {
        let link = LINK.lock();
        (
            link.mouse,
            link.keyboard,
            link.previous,
            matches!(link.stage, Stage::Discovering | Stage::Ready),
        )
    };
    // Input counts only over the encrypted link.
    if !encrypted {
        return;
    }
    if handle != 0 && handle == mouse && value.len() >= 3 {
        crate::mouse::inject_device_motion(
            value[0] & 7,
            value[1] as i8 as i32,
            value[2] as i8 as i32,
            value.get(3).map_or(0, |wheel| *wheel as i8 as i32),
        );
    } else if handle != 0 && handle == keyboard && value.len() >= 8 {
        let mut current = [0u8; 8];
        current.copy_from_slice(&value[..8]);
        crate::xhci::bluetooth_keyboard(current, previous);
        LINK.lock().previous = current;
    }
}

fn discovery(pdu: &[u8]) {
    let link = *LINK.lock();
    if link.stage != Stage::Discovering {
        return;
    }
    match (link.gatt, pdu[0]) {
        (Gatt::Service, 0x07) if pdu.len() >= 5 => {
            let (start, end) = (le16(pdu, 1), le16(pdu, 3));
            {
                let mut link = LINK.lock();
                link.hid_start = start;
                link.hid_end = end;
                link.gatt = Gatt::Characteristics;
            }
            note!("HID service {:#06x}..{:#06x}", start, end);
            read_by_type(start, end, 0x2803);
        }
        (Gatt::Service, _) => {
            hang_up(0x13);
            fail("That isn't a keyboard or mouse");
        }
        (Gatt::Characteristics, 0x09) if pdu.len() >= 2 && pdu[1] >= 7 => {
            let each = pdu[1] as usize;
            let mut next = 0u16;
            {
                let mut link = LINK.lock();
                for entry in pdu[2..].chunks_exact(each) {
                    let value = le16(entry, 3);
                    if link.value_count < link.values.len() {
                        let at = link.value_count;
                        link.values[at] = value;
                        link.value_count += 1;
                    }
                    if each == 7 {
                        match le16(entry, 5) {
                            0x2a4e => link.protocol = value,
                            0x2a22 => link.keyboard = value,
                            0x2a33 => link.mouse = value,
                            _ => {}
                        }
                    }
                    next = le16(entry, 0).wrapping_add(1);
                }
            }
            if next == 0 || next > link.hid_end {
                cccds();
            } else {
                read_by_type(next, link.hid_end, 0x2803);
            }
        }
        (Gatt::Characteristics, _) => cccds(),
        (Gatt::Cccds, 0x09) if pdu.len() >= 2 && pdu[1] >= 2 => {
            let each = pdu[1] as usize;
            let mut next = 0u16;
            {
                let mut link = LINK.lock();
                for entry in pdu[2..].chunks_exact(each) {
                    let handle = le16(entry, 0);
                    let owner = link.values[..link.value_count]
                        .iter()
                        .copied()
                        .filter(|&value| value < handle)
                        .max();
                    if owner == Some(link.keyboard) && link.keyboard != 0 {
                        link.keyboard_cccd = handle;
                    }
                    if owner == Some(link.mouse) && link.mouse != 0 {
                        link.mouse_cccd = handle;
                    }
                    next = handle.wrapping_add(1);
                }
            }
            if next == 0 || next > link.hid_end {
                switch_to_boot();
            } else {
                read_by_type(next, link.hid_end, 0x2902);
            }
        }
        (Gatt::Cccds, _) => switch_to_boot(),
        (Gatt::EnableKeyboard, 0x13 | 0x01) => enable_mouse(),
        (Gatt::EnableMouse, 0x13 | 0x01) => ready(),
        _ => {}
    }
}

fn cccds() {
    let link = *LINK.lock();
    note!(
        "protocol {:#06x} keyboard {:#06x} mouse {:#06x}",
        link.protocol,
        link.keyboard,
        link.mouse
    );
    if link.keyboard == 0 && link.mouse == 0 {
        hang_up(0x13);
        fail("It has no standard keyboard or mouse mode (not supported yet)");
        return;
    }
    LINK.lock().gatt = Gatt::Cccds;
    read_by_type(link.hid_start, link.hid_end, 0x2902);
}

fn switch_to_boot() {
    let link = {
        let mut link = LINK.lock();
        if link.keyboard != 0 && link.keyboard_cccd == 0 {
            // The device names the handles: 0xFFFF wraps to 0 (none).
            link.keyboard_cccd = link.keyboard.wrapping_add(1);
        }
        if link.mouse != 0 && link.mouse_cccd == 0 {
            link.mouse_cccd = link.mouse.wrapping_add(1);
        }
        *link
    };
    if link.protocol != 0 {
        let [low, high] = link.protocol.to_le_bytes();
        let _ = l2cap_send(CID_ATT, &[0x52, low, high, 0x00]);
    }
    if link.keyboard_cccd != 0 {
        LINK.lock().gatt = Gatt::EnableKeyboard;
        write_request(link.keyboard_cccd, &[0x01, 0x00]);
    } else {
        enable_mouse();
    }
}

fn enable_mouse() {
    let cccd = LINK.lock().mouse_cccd;
    if cccd != 0 {
        LINK.lock().gatt = Gatt::EnableMouse;
        write_request(cccd, &[0x01, 0x00]);
    } else {
        ready();
    }
}

fn ready() {
    {
        let mut link = LINK.lock();
        link.gatt = Gatt::Done;
        link.stage = Stage::Ready;
        link.note = "";
    }
    note!("ready: reports are on");
    save_log();
}
