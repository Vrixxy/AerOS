//! The table Linux programs read the computer's maker and model from (SMBIOS
//! 3, `/sys/class/dmi`). It says what the guest runs on, a virtual machine of
//! AerOS, and nothing about the real computer.

/// Where the guest finds it: in the BIOS area, behind the MP table.
pub const ADDRESS: u64 = 0xf_1000;
pub const BYTES: usize = 512;
const HEADER: usize = 32;
const PRODUCT: &str = "AerOS Virtual Machine";

struct Writer {
    bytes: [u8; BYTES],
    at: usize,
    handle: u8,
}

impl Writer {
    /// One structure: its fields after the header, then its strings.
    fn add(&mut self, kind: u8, fields: &[u8], strings: &[&str]) {
        self.put(&[kind, fields.len() as u8 + 4, self.handle, 0]);
        self.put(fields);
        for string in strings {
            self.put(string.as_bytes());
            self.put(&[0]);
        }
        self.put(if strings.is_empty() { &[0, 0] } else { &[0] });
        self.handle += 1;
    }

    fn put(&mut self, bytes: &[u8]) {
        if let Some(room) = self.bytes.get_mut(self.at..self.at + bytes.len()) {
            room.copy_from_slice(bytes);
            self.at += bytes.len();
        }
    }
}

pub fn table() -> [u8; BYTES] {
    let version = env!("CARGO_PKG_VERSION");
    let mut out = Writer {
        bytes: [0; BYTES],
        at: HEADER,
        handle: 0,
    };
    // BIOS: maker, version, date; the last bytes say "this is a virtual machine".
    let mut bios = [0u8; 20];
    bios[..5].copy_from_slice(&[1, 2, 0, 0xf0, 3]);
    bios[6] = 1 << 3;
    bios[15] = 1 << 4;
    bios[16..].fill(0xff);
    out.add(0, &bios, &["AerOS", version, "01/01/2026"]);
    // System: no serial number, an id of zeros ("not set"), woken by its switch.
    let mut system = [0u8; 23];
    system[..3].copy_from_slice(&[1, 2, 3]);
    system[20] = 6;
    out.add(1, &system, &["AerOS", PRODUCT, version]);
    out.add(2, &[1, 2, 3, 0], &["AerOS", PRODUCT, version]);
    // Case: kind "other", states "safe".
    out.add(3, &[1, 1, 0, 0, 0, 3, 3, 3, 2], &["AerOS"]);
    out.add(127, &[], &[]);

    let length = (out.at - HEADER) as u32;
    let mut entry = [0u8; 24];
    entry[..5].copy_from_slice(b"_SM3_");
    entry[6] = 24;
    entry[7] = 3;
    entry[10] = 1;
    entry[12..16].copy_from_slice(&length.to_le_bytes());
    entry[16..].copy_from_slice(&(ADDRESS + HEADER as u64).to_le_bytes());
    let sum = entry.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    entry[5] = sum.wrapping_neg();
    out.bytes[..24].copy_from_slice(&entry);
    out.bytes
}

/// Reads the table back the way Linux does.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let table = table();
    let entry = &table[..24];
    let sum = entry.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    let length = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
    if sum != 0 || !entry.starts_with(b"_SM3_") || !ADDRESS.is_multiple_of(16) {
        return false;
    }
    let Some(mut rest) = table.get(HEADER..HEADER + length) else {
        return false;
    };
    let (mut seen, mut named) = (0u32, false);
    while let [kind, size, _, _, ..] = *rest {
        let size = usize::from(size);
        let Some(strings) = rest.get(size..) else {
            return false;
        };
        let Some(end) = strings.windows(2).position(|pair| pair == [0, 0]) else {
            return false;
        };
        if kind == 127 {
            return seen == 0b1111 && named && strings.len() == 2;
        }
        seen |= 1u32.checked_shl(u32::from(kind)).unwrap_or(0);
        if kind == 1 {
            let mut names = strings[..end].split(|byte| *byte == 0);
            named = names.next() == Some(b"AerOS") && names.next() == Some(PRODUCT.as_bytes());
        }
        rest = &strings[end + 2..];
    }
    false
}
