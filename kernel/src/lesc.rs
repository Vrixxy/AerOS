//! Bluetooth LE Secure Connections key functions (Core spec Vol 3 Part H
//! 2.2): AES-CMAC (RFC 4493) and f4, f5, f6 on the TLS code's constant-time
//! AES. Values are most significant byte first, as the specification writes
//! them; SMP packets and HCI carry them the other way round (`reversed`).

fn aes(key: &[u8; 16], block: &mut [u8; 16]) {
    crate::tls::aead::aes128_block(key, block);
}

/// The subkey step: shift left one bit, folding the top bit back in.
fn double(value: [u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for index in 0..16 {
        let next = value.get(index + 1).map_or(0, |byte| byte >> 7);
        out[index] = value[index] << 1 | next;
    }
    if value[0] & 0x80 != 0 {
        out[15] ^= 0x87;
    }
    out
}

pub fn cmac(key: &[u8; 16], message: &[u8]) -> [u8; 16] {
    let mut subkey = [0u8; 16];
    aes(key, &mut subkey);
    let first = double(subkey);
    let second = double(first);
    let blocks = message.len().div_ceil(16).max(1);
    let complete = !message.is_empty() && message.len().is_multiple_of(16);
    let mut state = [0u8; 16];
    for (index, chunk) in message.chunks(16).enumerate() {
        let last = index + 1 == blocks;
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        if last {
            if complete {
                block
                    .iter_mut()
                    .zip(first)
                    .for_each(|(byte, key)| *byte ^= key);
            } else {
                block[chunk.len()] = 0x80;
                block
                    .iter_mut()
                    .zip(second)
                    .for_each(|(byte, key)| *byte ^= key);
            }
        }
        state
            .iter_mut()
            .zip(block)
            .for_each(|(byte, input)| *byte ^= input);
        aes(key, &mut state);
    }
    if message.is_empty() {
        state = [0u8; 16];
        state[0] = 0x80;
        state
            .iter_mut()
            .zip(second)
            .for_each(|(byte, key)| *byte ^= key);
        aes(key, &mut state);
    }
    state
}

/// The confirm value: f4(U, V, X, Z).
pub fn f4(u: &[u8; 32], v: &[u8; 32], x: &[u8; 16], z: u8) -> [u8; 16] {
    let mut message = [0u8; 65];
    message[..32].copy_from_slice(u);
    message[32..64].copy_from_slice(v);
    message[64] = z;
    cmac(x, &message)
}

/// The key generation function: (MacKey, LTK) from the DHKey `w`.
pub fn f5(
    w: &[u8; 32],
    n1: &[u8; 16],
    n2: &[u8; 16],
    a1: &[u8; 7],
    a2: &[u8; 7],
) -> ([u8; 16], [u8; 16]) {
    const SALT: [u8; 16] = [
        0x6c, 0x88, 0x83, 0x91, 0xaa, 0xf5, 0xa5, 0x38, 0x60, 0x37, 0x0b, 0xdb, 0x5a, 0x60, 0x83,
        0xbe,
    ];
    let mut key = cmac(&SALT, w);
    let mut message = [0u8; 53];
    message[1..5].copy_from_slice(b"btle");
    message[5..21].copy_from_slice(n1);
    message[21..37].copy_from_slice(n2);
    message[37..44].copy_from_slice(a1);
    message[44..51].copy_from_slice(a2);
    message[51..53].copy_from_slice(&256u16.to_be_bytes());
    let mac = cmac(&key, &message);
    message[0] = 1;
    let ltk = cmac(&key, &message);
    crate::auth::wipe(&mut key);
    (mac, ltk)
}

/// The DHKey check value.
pub fn f6(
    w: &[u8; 16],
    n1: &[u8; 16],
    n2: &[u8; 16],
    r: &[u8; 16],
    io: &[u8; 3],
    a1: &[u8; 7],
    a2: &[u8; 7],
) -> [u8; 16] {
    let mut message = [0u8; 65];
    message[..16].copy_from_slice(n1);
    message[16..32].copy_from_slice(n2);
    message[32..48].copy_from_slice(r);
    message[48..51].copy_from_slice(io);
    message[51..58].copy_from_slice(a1);
    message[58..65].copy_from_slice(a2);
    cmac(w, &message)
}

/// Byte order flipped (packets and HCI are least significant byte first).
pub fn reversed<const N: usize>(value: &[u8; N]) -> [u8; N] {
    let mut out = *value;
    out.reverse();
    out
}

/// RFC 4493 and Core spec Appendix D sample data.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    fn hex<const N: usize>(text: &str) -> [u8; N] {
        let mut out = [0u8; N];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(text.get(index * 2..index * 2 + 2).unwrap_or("00"), 16)
                .unwrap_or(0);
        }
        out
    }
    let rfc: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c");
    let cmac_ok = cmac(&rfc, &[]) == hex::<16>("bb1d6929e95937287fa37d129b756746")
        && cmac(&rfc, &hex::<16>("6bc1bee22e409f96e93d7e117393172a"))
            == hex::<16>("070a16b46b4d4144f79bdd9dd04a287c");
    let u = hex("20b003d2f297be2c5e2c83a7e9f9a5b9eff49111acf4fddbcc0301480e359de6");
    let v = hex("55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd");
    let n1 = hex("d5cb8454d177733effffb2ec712baeab");
    let f4_ok = f4(&u, &v, &n1, 0) == hex::<16>("f2c916f107a9bd1cf1eda1bea974872d");
    let w = hex("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698");
    let n2 = hex("a6e8e7cc25a75f6e216583f7ff3dc4cf");
    let a1 = hex("0056123737bfce");
    let a2 = hex("00a713702dcfc1");
    let (mac, ltk) = f5(&w, &n1, &n2, &a1, &a2);
    let f5_ok = mac == hex::<16>("2965f176a1084a02fd3f6a20ce636e20")
        && ltk == hex::<16>("6986791169d7cd23980522b594750a38");
    let r = hex("12a3343bb453bb5408da42d20c2d0fc8");
    let f6_ok = f6(&mac, &n1, &n2, &r, &hex("010102"), &a1, &a2)
        == hex::<16>("e3c473989cd0e8c5d26c0b09da958f61");
    cmac_ok && f4_ok && f5_ok && f6_ok
}
