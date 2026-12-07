//! CRC-32 (IEEE 802.3, reflected polynomial 0xEDB88320), as GPT, PNG, AerFS
//! and the mirror headers use it.

const TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                (value >> 1) ^ 0xedb8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// Runs a raw CRC register over `bytes`: start from `u32::MAX`, invert the
/// result.
pub fn update(mut value: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        value = TABLE[((value ^ u32::from(*byte)) & 0xff) as usize] ^ (value >> 8);
    }
    value
}

pub fn checksum(bytes: &[u8]) -> u32 {
    !update(u32::MAX, bytes)
}

/// The checksum of what gave `previous` followed by `bytes`.
pub fn extend(previous: u32, bytes: &[u8]) -> u32 {
    !update(!previous, bytes)
}

#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    checksum(b"123456789") == 0xcbf4_3926
        && checksum(&[]) == 0
        && extend(checksum(b"1234"), b"56789") == 0xcbf4_3926
}
