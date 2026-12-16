//! A modern virtio sound card for the Linux guest (virtio-snd, device 25):
//! four output streams (one per Linux app playing; Linux shows them as
//! substreams of one device), 48 kHz 16-bit stereo, mixed into AerOS's own
//! audio output (`audio::guest_push`). Linux's `virtio_snd` driver sends
//! each period of sound as a message on the TX queue; a message is taken
//! only once that stream's ring in AerOS has room for it, so the guest is
//! paced by real playback.
//!
//! Same transport as the tablet (svm_virtio.rs): an I/O BAR with the four
//! virtio capabilities. Everything in guest memory is untrusted (rule 7):
//! descriptor chains are capped, lengths are capped, and indexes are
//! reduced modulo the queue size.

#![cfg_attr(not(feature = "linux-guest"), allow(dead_code))]

use super::virtio::{GuestMemory, Queue, common_field, complete};

pub const IO_SIZE: u32 = 0x100;
pub const IRQ_LINE: u8 = 14;

const COMMON: u16 = 0x00;
const COMMON_LEN: u16 = 0x40;
const DEVICE: u16 = 0x40;
const DEVICE_LEN: u16 = 0x10;
const NOTIFY: u16 = 0xd0;
const ISR: u16 = 0xd4;

const QUEUES: usize = 4;
const CONTROL: usize = 0;
const TX: usize = 2;
const QUEUE_MAX: u16 = 256;
/// Descriptors followed in one chain before it is treated as malformed.
const CHAIN_MAX: usize = 24;
/// The largest single period accepted (bigger ones are cut).
const PERIOD_MAX: u32 = 64 * 1024;

const R_JACK_INFO: u32 = 0x0001;
const R_PCM_INFO: u32 = 0x0100;
const R_PCM_SET_PARAMS: u32 = 0x0101;
const R_PCM_PREPARE: u32 = 0x0102;
const R_PCM_RELEASE: u32 = 0x0103;
const R_PCM_START: u32 = 0x0104;
const R_PCM_STOP: u32 = 0x0105;
const R_CHMAP_INFO: u32 = 0x0200;
const S_OK: u32 = 0x8000;
const S_BAD_MSG: u32 = 0x8001;
const S_NOT_SUPP: u32 = 0x8002;

const FORMAT_S16: u8 = 5;
const RATE_48000: u8 = 7;
const PCM_INFO_SIZE: usize = 32;
/// The largest stream info entry the guest may ask for (padded with zeros).
const PCM_INFO_MAX: usize = 64;
const STREAMS: usize = crate::audio::GUEST_STREAMS;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Stream {
    #[default]
    Idle,
    Set,
    Prepared,
    Running,
    /// Stopped or paused: its periods wait for a start or a release.
    Stopped,
}

/// TX messages taken from the guest's ring but not played yet, one line
/// per stream, so a stream waiting for its start never holds up another.
#[derive(Clone, Copy)]
struct Waiting {
    heads: [u16; QUEUE_MAX as usize],
    first: usize,
    len: usize,
}

impl Waiting {
    const EMPTY: Self = Self {
        heads: [0; QUEUE_MAX as usize],
        first: 0,
        len: 0,
    };

    fn push(&mut self, head: u16) -> bool {
        let at = (self.first + self.len) % self.heads.len();
        match self.heads.get_mut(at) {
            Some(slot) if self.len < QUEUE_MAX as usize => {
                *slot = head;
                self.len += 1;
                true
            }
            _ => false,
        }
    }

    fn front(&self) -> Option<u16> {
        if self.len == 0 {
            return None;
        }
        self.heads.get(self.first).copied()
    }

    fn pop(&mut self) {
        if self.len > 0 {
            self.first = (self.first + 1) % self.heads.len();
            self.len -= 1;
        }
    }
}

pub struct Sound {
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
    streams: [Stream; STREAMS],
    waiting: [Waiting; STREAMS],
    /// Bytes of sound taken from the guest since the card was created.
    pub played_bytes: u64,
    /// Messages refused (bad stream id, wrong format) or cut.
    pub refused: u32,
    /// Requests seen: info, set, prepare, start, stop, release, TX kicks,
    /// periods taken, waits for room.
    counts: [u32; 9],
    tx_avail: u16,
    tx_taken: u16,
    /// Descriptors and readable bytes of the last TX message looked at.
    last_chain: (u32, u32),
    /// The last requests, as letters: s/p/g/t/r = set, prepare, start,
    /// stop, release (then the stream), k = TX kick, x = period taken (then
    /// the stream's state: i/s/p/r/t/?).
    trace: [u8; 64],
    trace_len: usize,
}

impl Sound {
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
            streams: [Stream::Idle; STREAMS],
            waiting: [Waiting::EMPTY; STREAMS],
            played_bytes: 0,
            refused: 0,
            counts: [0; 9],
            tx_avail: 0,
            tx_taken: 0,
            last_chain: (0, 0),
            trace: [0; 64],
            trace_len: 0,
        }
    }

    fn note(&mut self, letters: &[u8]) {
        for &letter in letters {
            if self.trace_len == self.trace.len() {
                self.trace.copy_within(1.., 0);
                self.trace_len -= 1;
            }
            self.trace[self.trace_len] = letter;
            self.trace_len += 1;
        }
    }

    fn count(&mut self, index: usize) {
        if let Some(slot) = self.counts.get_mut(index) {
            *slot = slot.saturating_add(1);
        }
    }

    /// One log line: what the guest asked for and what was played.
    pub fn stats_line(&self) -> alloc::string::String {
        let [
            info,
            set,
            prepare,
            start,
            stop,
            release,
            kicks,
            periods,
            waits,
        ] = self.counts;
        let (ring, mixed, misses) = crate::audio::guest_stats();
        let (ready, stream_on, fills) = crate::hda::stats();
        alloc::format!(
            "AEROS_VM_SOUND_STATS streams={:?} info={info} set={set} prepare={prepare} start={start} stop={stop} release={release} kicks={kicks} periods={periods} waits={waits} played={} refused={} ring={ring} mixed={mixed} misses={misses} hda_ready={ready} hda_on={stream_on} fills={fills} tx_enabled={} tx_avail={} tx_taken={} chain={}/{} trace={}\n",
            self.streams,
            self.played_bytes,
            self.refused,
            self.queues.get(TX).is_some_and(|q| q.enabled),
            self.tx_avail,
            self.tx_taken,
            self.last_chain.0,
            self.last_chain.1,
            core::str::from_utf8(&self.trace[..self.trace_len]).unwrap_or("?")
        )
    }

    fn reset(&mut self) {
        let (command, bar) = (self.command, self.bar);
        let (played, refused, counts) = (self.played_bytes, self.refused, self.counts);
        for (stream, state) in self.streams.iter().enumerate() {
            if *state == Stream::Running {
                crate::audio::guest_stop(stream);
            }
        }
        *self = Self::new(0);
        self.command = command;
        self.bar = bar;
        self.played_bytes = played;
        self.refused = refused;
        self.counts = counts;
    }

    pub fn io_base(&self) -> u32 {
        self.bar & 0xffff_fffc
    }

    pub fn owns_port(&self, port: u16) -> bool {
        let base = self.io_base();
        self.command & 1 != 0
            && base != 0
            && u32::from(port) >= base
            && u32::from(port) < base.saturating_add(IO_SIZE)
    }

    /// The guest's driver has set the card up (its TX queue is on).
    pub fn active(&self) -> bool {
        self.queues.get(TX).is_some_and(|q| q.enabled)
    }

    /// The guest is playing (a stream started and not stopped).
    pub fn running(&self) -> bool {
        self.streams.contains(&Stream::Running)
    }

    /// Type-0 header for a modern virtio sound device (0x1af4:0x1059,
    /// class 04/01 multimedia audio), an I/O BAR and its capabilities.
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
            2 => Some(0x59),
            3 => Some(0x10),
            4 => Some(self.command as u8),
            5 => Some((self.command >> 8) as u8),
            6 => Some(0x10),
            8 => Some(1),
            10 => Some(0x01),
            11 => Some(0x04),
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
                8..=11 => word(u32::from(start), 8),
                12..=15 => word(u32::from(length), 12),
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
            match (value & 0xffff) as usize {
                CONTROL => self.control(memory),
                TX => {
                    self.count(6);
                    self.note(b"k");
                    self.transmit(memory);
                }
                _ => {}
            }
            return;
        }
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            self.common_write(offset, value, size);
        }
    }

    fn read_byte(&self, offset: u16) -> u8 {
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            let (field, at) = common_field(offset);
            let queue = self.queues.get(usize::from(self.queue_select));
            let value: u64 = match field {
                0x00 => u64::from(self.device_select),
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
                0x16 => u64::from(self.queue_select),
                0x18 => queue.map_or(0, |queue| u64::from(queue.size)),
                0x1a => 0xffff,
                0x1c => queue.map_or(0, |queue| u64::from(queue.enabled)),
                0x1e => 0,
                0x20 => queue.map_or(0, |queue| queue.desc),
                0x28 => queue.map_or(0, |queue| queue.driver),
                0x30 => queue.map_or(0, |queue| queue.device),
                _ => 0,
            };
            return (value >> (8 * u32::from(at))) as u8;
        }
        if offset == ISR {
            return self.isr;
        }
        // Config: no jacks, `STREAMS` streams, no channel maps.
        match offset.checked_sub(DEVICE) {
            Some(4) => STREAMS as u8,
            _ => 0,
        }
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
                let Some(queue) = self.queues.get_mut(usize::from(self.queue_select)) else {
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

    fn signal(&mut self) {
        self.isr |= 1;
        self.irq_pending = true;
    }

    /// Answers every waiting control request.
    fn control(&mut self, memory: &mut impl GuestMemory) {
        let Some(mut queue) = self.queues.get(CONTROL).copied().filter(|q| q.enabled) else {
            return;
        };
        let mut any = false;
        for _ in 0..queue.size {
            let Some(head) = peek(&queue, memory) else {
                break;
            };
            queue.last_avail = queue.last_avail.wrapping_add(1);
            let chain = Chain::walk(&queue, memory, head);
            let mut request = [0u8; 32];
            chain.read(memory, 0, &mut request);
            let word = |at: usize| {
                u32::from_le_bytes([
                    request[at],
                    request[at + 1],
                    request[at + 2],
                    request[at + 3],
                ])
            };
            let mut reply = [0u8; 4 + STREAMS * PCM_INFO_MAX];
            let mut length = 4;
            let stream = word(4) as usize;
            match word(0) {
                R_PCM_INFO => self.count(0),
                R_PCM_SET_PARAMS => self.count(1),
                R_PCM_PREPARE => self.count(2),
                R_PCM_START => self.count(3),
                R_PCM_STOP => self.count(4),
                R_PCM_RELEASE => self.count(5),
                _ => {}
            }
            let status = match word(0) {
                R_PCM_INFO if chain.readable >= 16 => {
                    let (count, size) = (word(8) as usize, word(12) as usize);
                    let fits = stream.checked_add(count).is_some_and(|end| end <= STREAMS);
                    if count == 0 || !fits || !(PCM_INFO_SIZE..=PCM_INFO_MAX).contains(&size) {
                        S_BAD_MSG
                    } else {
                        for entry in 0..count {
                            let at = 4 + entry * size;
                            if let Some(info) = reply.get_mut(at..at + PCM_INFO_SIZE) {
                                // hda_fn_nid 0 for all: one device, several substreams.
                                info[8] = 1 << FORMAT_S16; // formats (le64)
                                info[16] = 1 << RATE_48000; // rates (le64)
                                info[24] = 0; // output
                                info[25] = 2; // channels_min
                                info[26] = 2; // channels_max
                            }
                        }
                        length = 4 + count * size;
                        S_OK
                    }
                }
                R_PCM_SET_PARAMS if chain.readable >= 24 => {
                    let (channels, format, rate) = (request[20], request[21], request[22]);
                    if stream >= STREAMS {
                        S_BAD_MSG
                    } else if channels != 2 || format != FORMAT_S16 || rate != RATE_48000 {
                        self.refused = self.refused.saturating_add(1);
                        S_NOT_SUPP
                    } else {
                        if self.streams[stream] == Stream::Running {
                            crate::audio::guest_stop(stream);
                        }
                        self.streams[stream] = Stream::Set;
                        self.note(&[b's', b'0' + (stream as u8 % 10)]);
                        S_OK
                    }
                }
                code @ (R_PCM_PREPARE | R_PCM_RELEASE | R_PCM_START | R_PCM_STOP)
                    if chain.readable >= 8 =>
                {
                    if stream >= STREAMS {
                        S_BAD_MSG
                    } else {
                        self.pcm_command(code, stream, memory);
                        S_OK
                    }
                }
                R_JACK_INFO | R_CHMAP_INFO => S_BAD_MSG,
                _ => S_NOT_SUPP,
            };
            reply[..4].copy_from_slice(&status.to_le_bytes());
            let written = chain.write(memory, reply.get(..length).unwrap_or(&reply[..4]));
            complete(&mut queue, memory, head, written);
            any = true;
        }
        self.queues[CONTROL] = queue;
        if any {
            self.signal();
        }
    }

    fn pcm_command(&mut self, code: u32, stream: usize, memory: &mut impl GuestMemory) {
        let letter = match code {
            R_PCM_PREPARE => b'p',
            R_PCM_START => b'g',
            R_PCM_STOP => b't',
            _ => b'r',
        };
        self.note(&[letter, b'0' + (stream as u8 % 10)]);
        let Some(state) = self.streams.get_mut(stream) else {
            return;
        };
        let was_running = *state == Stream::Running;
        *state = match code {
            R_PCM_PREPARE => Stream::Prepared,
            R_PCM_START => Stream::Running,
            R_PCM_STOP => Stream::Stopped,
            _ => Stream::Idle,
        };
        if code == R_PCM_START {
            crate::audio::guest_start(stream);
        } else if was_running {
            crate::audio::guest_stop(stream);
        }
        // A start plays what waits; a release hands it back.
        self.transmit(memory);
        if code == R_PCM_STOP {
            crate::serial::text(&self.stats_line());
        }
    }

    /// Moves every message the guest offered into its stream's line, then
    /// plays each running stream's line in order while its ring has room.
    /// Prepared and stopped streams keep theirs (handing them back stalls
    /// the app); released streams' messages go back unplayed.
    /// Called when the guest kicks the TX queue and about every millisecond.
    pub fn transmit(&mut self, memory: &mut impl GuestMemory) {
        let Some(mut queue) = self.queues.get(TX).copied().filter(|q| q.enabled) else {
            return;
        };
        let mut any = false;
        let mut avail = [0u8; 2];
        if let Some(at) = queue.driver.checked_add(2) {
            memory.read(at, &mut avail);
        }
        self.tx_avail = u16::from_le_bytes(avail);
        self.tx_taken = queue.last_avail;
        for _ in 0..queue.size {
            let Some(head) = peek(&queue, memory) else {
                break;
            };
            let chain = Chain::walk(&queue, memory, head);
            self.last_chain = (chain.count as u32, chain.readable);
            let mut header = [0u8; 4];
            chain.read(memory, 0, &mut header);
            let stream = u32::from_le_bytes(header) as usize;
            if let Some(line) = self.waiting.get_mut(stream) {
                if !line.push(head) {
                    break;
                }
            } else {
                self.refused = self.refused.saturating_add(1);
                let written = chain.write(memory, &status_bytes(S_BAD_MSG));
                complete(&mut queue, memory, head, written);
                any = true;
            }
            queue.last_avail = queue.last_avail.wrapping_add(1);
        }
        for stream in 0..STREAMS {
            let state = self.streams.get(stream).copied().unwrap_or_default();
            let playing = state == Stream::Running;
            while let Some(head) = self.waiting.get(stream).and_then(Waiting::front) {
                if matches!(state, Stream::Prepared | Stream::Stopped) {
                    self.count(8);
                    break;
                }
                let chain = Chain::walk(&queue, memory, head);
                let bytes = chain.readable.saturating_sub(4).min(PERIOD_MAX);
                let needed = (bytes as usize / 2).min(crate::audio::guest_period_limit());
                if playing && bytes > 0 && crate::audio::guest_room(stream) < needed {
                    self.count(8);
                    break; // still playing what came before: try again later
                }
                if let Some(line) = self.waiting.get_mut(stream) {
                    line.pop();
                }
                self.count(7);
                let letter = match state {
                    Stream::Idle => b'i',
                    Stream::Set => b's',
                    Stream::Prepared => b'p',
                    Stream::Running => b'r',
                    Stream::Stopped => b't',
                };
                self.note(&[b'x', letter]);
                if chain.readable > PERIOD_MAX + 4 {
                    self.refused = self.refused.saturating_add(1);
                }
                if playing {
                    let mut offset = 4;
                    let mut chunk = [0u8; 2048];
                    while offset < 4 + bytes {
                        let take = (4 + bytes - offset).min(chunk.len() as u32) & !1;
                        if take == 0 {
                            break;
                        }
                        let part = &mut chunk[..take as usize];
                        chain.read(memory, offset, part);
                        let mut samples = [0i16; 1024];
                        for (sample, pair) in samples.iter_mut().zip(part.chunks_exact(2)) {
                            *sample = i16::from_le_bytes([pair[0], pair[1]]);
                        }
                        crate::audio::guest_push(stream, &samples[..part.len() / 2]);
                        offset += take;
                    }
                    self.played_bytes = self.played_bytes.saturating_add(u64::from(bytes));
                }
                let written = chain.write(memory, &status_bytes(S_OK));
                complete(&mut queue, memory, head, written);
                any = true;
            }
        }
        self.queues[TX] = queue;
        if any {
            self.signal();
        }
    }
}

fn status_bytes(status: u32) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&status.to_le_bytes());
    bytes
}

/// The head of the next buffer the guest offered, without taking it.
fn peek(queue: &Queue, memory: &impl GuestMemory) -> Option<u16> {
    if queue.size == 0 {
        return None;
    }
    let mut word = [0u8; 2];
    memory.read(queue.driver.checked_add(2)?, &mut word);
    if u16::from_le_bytes(word) == queue.last_avail {
        return None;
    }
    let slot = u64::from(queue.last_avail % queue.size);
    memory.read(queue.driver.checked_add(4 + slot * 2)?, &mut word);
    Some(u16::from_le_bytes(word) % queue.size)
}

/// A descriptor chain: the device-readable part, then the writable part.
struct Chain {
    parts: [(u64, u32, bool); CHAIN_MAX],
    count: usize,
    /// Total device-readable bytes.
    readable: u32,
}

impl Chain {
    fn walk(queue: &Queue, memory: &impl GuestMemory, head: u16) -> Self {
        let mut chain = Self {
            parts: [(0, 0, false); CHAIN_MAX],
            count: 0,
            readable: 0,
        };
        let mut index = head;
        while chain.count < CHAIN_MAX && queue.size != 0 {
            let mut descriptor = [0u8; 16];
            let Some(at) = queue.desc.checked_add(u64::from(index % queue.size) * 16) else {
                break;
            };
            memory.read(at, &mut descriptor);
            let mut address = [0u8; 8];
            address.copy_from_slice(&descriptor[..8]);
            let address = u64::from_le_bytes(address);
            let length =
                u32::from_le_bytes([descriptor[8], descriptor[9], descriptor[10], descriptor[11]]);
            let flags = u16::from_le_bytes([descriptor[12], descriptor[13]]);
            let writable = flags & 2 != 0;
            chain.parts[chain.count] = (address, length, writable);
            chain.count += 1;
            if !writable {
                chain.readable = chain.readable.saturating_add(length);
            }
            if flags & 1 == 0 {
                break;
            }
            index = u16::from_le_bytes([descriptor[14], descriptor[15]]);
        }
        chain
    }

    /// Copies readable bytes starting `offset` bytes into the request.
    fn read(&self, memory: &impl GuestMemory, offset: u32, out: &mut [u8]) {
        out.fill(0);
        let mut skip = offset;
        let mut filled = 0usize;
        for &(address, length, writable) in &self.parts[..self.count] {
            if writable || filled >= out.len() {
                continue;
            }
            if skip >= length {
                skip -= length;
                continue;
            }
            let take = ((length - skip) as usize).min(out.len() - filled);
            if let Some(at) = address.checked_add(u64::from(skip)) {
                memory.read(at, &mut out[filled..filled + take]);
            }
            filled += take;
            skip = 0;
        }
    }

    /// Writes `data` across the writable descriptors; bytes written.
    fn write(&self, memory: &mut impl GuestMemory, data: &[u8]) -> u32 {
        let mut written = 0usize;
        for &(address, length, writable) in &self.parts[..self.count] {
            if !writable || written >= data.len() {
                continue;
            }
            let take = (length as usize).min(data.len() - written);
            memory.write(address, &data[written..written + take]);
            written += take;
        }
        written as u32
    }
}

/// Brings the card up as Linux's driver does, asks for the stream's info,
/// sets 48 kHz stereo, starts it, sends one period and checks it reaches
/// AerOS's guest ring with an OK status; a wrong format is refused. Then
/// fuzzes the rings (no panic, nothing written outside the test memory).
/// Returns (samples received, verified).
#[cfg(feature = "boot-test")]
pub fn self_test() -> (usize, bool) {
    use super::virtio::TestMemory;
    let mut memory = TestMemory([0; 0x10000]);
    let base = 0xc200u16;
    let mut card = Sound::new(u32::from(base));
    card.pci_write_byte(4, 1);
    let identity = card.pci_read_byte(2) == 0x59 && card.pci_read_byte(11) == 0x04;
    card.io_write(base + 0x08, 1, 4, &mut memory);
    card.io_write(base + 0x0c, 1, 4, &mut memory);
    card.io_write(base + 0x14, 1 | 2 | 8, 1, &mut memory);
    let features_ok = card.io_read(base + 0x14, 1) & 8 != 0;
    let streams = card.io_read(base + DEVICE + 4, 4) == STREAMS as u32;
    // Control queue at 0x1000.., TX queue at 0x5000..
    let setup = |card: &mut Sound, memory: &mut TestMemory, index: u16, at: u64| {
        card.io_write(base + 0x16, u32::from(index), 2, memory);
        card.io_write(base + 0x18, 8, 2, memory);
        for (field, value) in [(0x20u16, at), (0x28, at + 0x200), (0x30, at + 0x400)] {
            card.io_write(base + field, value as u32, 4, memory);
            card.io_write(base + field + 4, 0, 4, memory);
        }
        card.io_write(base + 0x1c, 1, 2, memory);
    };
    setup(&mut card, &mut memory, 0, 0x1000);
    setup(&mut card, &mut memory, 2, 0x5000);
    card.io_write(base + 0x14, 1 | 2 | 4 | 8, 1, &mut memory);
    // One request at a time: descriptor 0 = readable `request` at 0x2000,
    // descriptor 1 = writable reply at 0x2800.
    let mut sent = 0u16;
    let mut ask = |card: &mut Sound, memory: &mut TestMemory, request: &[u8], reply: u32| {
        memory.write(0x2000, request);
        memory.write(0x2800, &[0xff; 4]);
        let mut first = [0u8; 16];
        first[..8].copy_from_slice(&0x2000u64.to_le_bytes());
        first[8..12].copy_from_slice(&(request.len() as u32).to_le_bytes());
        first[12..14].copy_from_slice(&1u16.to_le_bytes());
        first[14..16].copy_from_slice(&1u16.to_le_bytes());
        let mut second = [0u8; 16];
        second[..8].copy_from_slice(&0x2800u64.to_le_bytes());
        second[8..12].copy_from_slice(&reply.to_le_bytes());
        second[12..14].copy_from_slice(&2u16.to_le_bytes());
        memory.write(0x1000, &first);
        memory.write(0x1010, &second);
        memory.write(0x1200 + 4 + u64::from(sent % 8) * 2, &0u16.to_le_bytes());
        sent = sent.wrapping_add(1);
        memory.write(0x1202, &sent.to_le_bytes());
        card.io_write(base + NOTIFY, 0, 2, memory);
        let mut status = [0u8; 4];
        memory.read(0x2800, &mut status);
        u32::from_le_bytes(status)
    };
    let mut info = [0u8; 16];
    info[..4].copy_from_slice(&R_PCM_INFO.to_le_bytes());
    info[8..12].copy_from_slice(&1u32.to_le_bytes());
    info[12..16].copy_from_slice(&32u32.to_le_bytes());
    let info_ok = ask(&mut card, &mut memory, &info, 36) == S_OK && {
        let mut bytes = [0u8; 32];
        memory.read(0x2804, &mut bytes);
        bytes[8] == 1 << FORMAT_S16 && bytes[16] == 1 << RATE_48000 && bytes[26] == 2
    };
    let mut params = [0u8; 24];
    params[..4].copy_from_slice(&R_PCM_SET_PARAMS.to_le_bytes());
    params[8..12].copy_from_slice(&16384u32.to_le_bytes());
    params[12..16].copy_from_slice(&4096u32.to_le_bytes());
    params[20] = 2;
    params[21] = 3; // S8: refused
    params[22] = RATE_48000;
    let refused = ask(&mut card, &mut memory, &params, 4) == S_NOT_SUPP;
    params[21] = FORMAT_S16;
    let set = ask(&mut card, &mut memory, &params, 4) == S_OK;
    let mut command = [0u8; 8];
    command[..4].copy_from_slice(&R_PCM_PREPARE.to_le_bytes());
    let prepared = ask(&mut card, &mut memory, &command, 4) == S_OK;
    crate::audio::guest_test_reset();
    // One period on TX before the start (as apps do): header, 256 samples
    // (a ramp), status. It must wait for the start, then play.
    let mut period = [0u8; 512];
    for (index, pair) in period.chunks_exact_mut(2).enumerate() {
        pair.copy_from_slice(&((index as i16) * 100).to_le_bytes());
    }
    memory.write(0x6000, &0u32.to_le_bytes());
    memory.write(0x6100, &period);
    for (index, (address, length, flags, next)) in [
        (0x6000u64, 4u32, 1u16, 1u16),
        (0x6100, 512, 1, 2),
        (0x6800, 8, 2, 0),
    ]
    .iter()
    .enumerate()
    {
        let mut descriptor = [0u8; 16];
        descriptor[..8].copy_from_slice(&address.to_le_bytes());
        descriptor[8..12].copy_from_slice(&length.to_le_bytes());
        descriptor[12..14].copy_from_slice(&flags.to_le_bytes());
        descriptor[14..16].copy_from_slice(&next.to_le_bytes());
        memory.write(0x5000 + index as u64 * 16, &descriptor);
    }
    memory.write(0x5204, &0u16.to_le_bytes());
    memory.write(0x5202, &1u16.to_le_bytes());
    memory.write(0x6800, &[0xff; 8]);
    card.io_write(base + NOTIFY, TX as u32, 2, &mut memory);
    let mut status = [0u8; 4];
    memory.read(0x6800, &mut status);
    let held = u32::from_le_bytes(status) == u32::MAX;
    command[..4].copy_from_slice(&R_PCM_START.to_le_bytes());
    let started = ask(&mut card, &mut memory, &command, 4) == S_OK && card.running();
    memory.read(0x6800, &mut status);
    let tx_ok = u32::from_le_bytes(status) == S_OK;
    let mut ring = [0i16; 256];
    let received = crate::audio::guest_test_take(0, &mut ring);
    let exact = received == 256 && ring.iter().enumerate().all(|(i, s)| *s == i as i16 * 100);
    // A second app prepared but not started must not hold up the first:
    // its period (first on TX) waits, the running stream's one plays, and
    // its release hands the waiting one back unplayed.
    params[4..8].copy_from_slice(&1u32.to_le_bytes());
    command[4..8].copy_from_slice(&1u32.to_le_bytes());
    command[..4].copy_from_slice(&R_PCM_PREPARE.to_le_bytes());
    let second = ask(&mut card, &mut memory, &params, 4) == S_OK
        && ask(&mut card, &mut memory, &command, 4) == S_OK;
    for (first, header, stream, data, status_at) in [
        (1u16, 0x7000u64, 1u32, 0x7100u64, 0x7800u64),
        (4, 0x7200, 0, 0x7300, 0x7a00),
    ] {
        memory.write(header, &stream.to_le_bytes());
        memory.write(data, &period[..256]);
        memory.write(status_at, &[0xff; 8]);
        for (index, (address, length, flags, next)) in [
            (header, 4u32, 1u16, first + 1),
            (data, 256, 1, first + 2),
            (status_at, 8, 2, 0),
        ]
        .iter()
        .enumerate()
        {
            let mut descriptor = [0u8; 16];
            descriptor[..8].copy_from_slice(&address.to_le_bytes());
            descriptor[8..12].copy_from_slice(&length.to_le_bytes());
            descriptor[12..14].copy_from_slice(&flags.to_le_bytes());
            descriptor[14..16].copy_from_slice(&next.to_le_bytes());
            memory.write(
                0x5000 + u64::from(first) * 16 + index as u64 * 16,
                &descriptor,
            );
        }
    }
    memory.write(0x5206, &1u16.to_le_bytes());
    memory.write(0x5208, &4u16.to_le_bytes());
    memory.write(0x5202, &3u16.to_le_bytes());
    card.io_write(base + NOTIFY, TX as u32, 2, &mut memory);
    let status_of = |memory: &TestMemory, at: u64| {
        let mut word = [0u8; 4];
        memory.read(at, &mut word);
        u32::from_le_bytes(word)
    };
    let other_held = status_of(&memory, 0x7800) == u32::MAX;
    let not_blocked =
        status_of(&memory, 0x7a00) == S_OK && crate::audio::guest_test_take(0, &mut ring) == 128;
    command[..4].copy_from_slice(&R_PCM_RELEASE.to_le_bytes());
    let handed_back = ask(&mut card, &mut memory, &command, 4) == S_OK
        && status_of(&memory, 0x7800) == S_OK
        && crate::audio::guest_test_take(1, &mut ring) == 0;
    let independent = second && other_held && not_blocked && handed_back;
    command[4..8].copy_from_slice(&0u32.to_le_bytes());
    command[..4].copy_from_slice(&R_PCM_STOP.to_le_bytes());
    let stopped = ask(&mut card, &mut memory, &command, 4) == S_OK && !card.running();
    // Paused (stopped, not released): a period sent meanwhile waits and
    // plays on resume. Handing it back unplayed left Linux's position stale
    // and the app waiting forever.
    memory.write(0x7a00, &[0xff; 8]);
    memory.write(0x520a, &4u16.to_le_bytes());
    memory.write(0x5202, &4u16.to_le_bytes());
    card.io_write(base + NOTIFY, TX as u32, 2, &mut memory);
    let paused_held = status_of(&memory, 0x7a00) == u32::MAX;
    command[..4].copy_from_slice(&R_PCM_START.to_le_bytes());
    let resumed = ask(&mut card, &mut memory, &command, 4) == S_OK
        && status_of(&memory, 0x7a00) == S_OK
        && crate::audio::guest_test_take(0, &mut ring) == 128;
    command[..4].copy_from_slice(&R_PCM_STOP.to_le_bytes());
    let pause_ok = paused_held && resumed && ask(&mut card, &mut memory, &command, 4) == S_OK;
    // Hostile rings.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    card.streams = [Stream::Running; STREAMS];
    for _ in 0..2000 {
        let at = (next() % 0x10000) as usize;
        if let Some(byte) = memory.0.get_mut(at) {
            *byte = next() as u8;
        }
        if next() % 16 == 0 {
            let field = [0x18u16, 0x20, 0x28, 0x30, 0x1c, 0x16][(next() % 6) as usize];
            card.io_write(base + field, next() as u32, 4, &mut memory);
        }
        card.io_write(base + NOTIFY, (next() % 4) as u32, 2, &mut memory);
        let _ = card.io_read(base + (next() % 0x100) as u16, 4);
        crate::audio::guest_test_reset();
    }
    for stream in 0..STREAMS {
        crate::audio::guest_stop(stream);
    }
    crate::audio::guest_test_reset();
    let verified = identity
        && features_ok
        && streams
        && info_ok
        && refused
        && set
        && prepared
        && held
        && started
        && tx_ok
        && exact
        && independent
        && stopped
        && pause_ok;
    (received, verified)
}
