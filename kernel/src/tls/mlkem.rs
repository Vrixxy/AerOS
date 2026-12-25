//! ML-KEM-768 (FIPS 203) and the SHA-3 functions it is built on.
//!
//! The TLS client makes a key pair for each connection, sends the
//! encapsulation key in its X25519MLKEM768 key share and gets a ciphertext
//! back. `encapsulate` exists for the tests. Arithmetic on secret values has
//! no secret-dependent branch or index.

use core::slice::from_mut;

const Q: u32 = 3329;
const K: usize = 3;
const ETA: usize = 2;
const DU: u32 = 10;
const DV: u32 = 4;

pub const ENCAPSULATION_KEY_LEN: usize = 384 * K + 32;
pub const CIPHERTEXT_LEN: usize = 32 * (DU as usize * K + DV as usize);
pub const DECAPSULATION_KEY_LEN: usize = 768 * K + 96;

// ------------------------------------------------------------------ Keccak

const ROUND_CONSTANTS: [u64; 24] = [
    0x0000000000000001,
    0x0000000000008082,
    0x800000000000808a,
    0x8000000080008000,
    0x000000000000808b,
    0x0000000080000001,
    0x8000000080008081,
    0x8000000000008009,
    0x000000000000008a,
    0x0000000000000088,
    0x0000000080008009,
    0x000000008000000a,
    0x000000008000808b,
    0x800000000000008b,
    0x8000000000008089,
    0x8000000000008003,
    0x8000000000008002,
    0x8000000000000080,
    0x000000000000800a,
    0x800000008000000a,
    0x8000000080008081,
    0x8000000000008080,
    0x0000000080000001,
    0x8000000080008008,
];
const ROTATIONS: [u32; 25] = [
    0, 1, 62, 28, 27, 36, 44, 6, 55, 20, 3, 10, 43, 25, 39, 41, 45, 15, 21, 8, 18, 2, 61, 56, 14,
];

fn keccak_f(state: &mut [u64; 25]) {
    for constant in ROUND_CONSTANTS {
        let mut c = [0u64; 5];
        for x in 0..5 {
            c[x] = state[x] ^ state[x + 5] ^ state[x + 10] ^ state[x + 15] ^ state[x + 20];
        }
        for x in 0..5 {
            let d = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                state[x + 5 * y] ^= d;
            }
        }
        let mut b = [0u64; 25];
        for x in 0..5 {
            for y in 0..5 {
                b[y + 5 * ((2 * x + 3 * y) % 5)] =
                    state[x + 5 * y].rotate_left(ROTATIONS[x + 5 * y]);
            }
        }
        for x in 0..5 {
            for y in 0..5 {
                state[x + 5 * y] =
                    b[x + 5 * y] ^ (!b[(x + 1) % 5 + 5 * y] & b[(x + 2) % 5 + 5 * y]);
            }
        }
        state[0] ^= constant;
    }
}

/// A sponge: absorb everything, then squeeze as much as wanted.
pub struct Sponge {
    state: [u64; 25],
    rate: usize,
    at: usize,
    pad: u8,
    squeezing: bool,
}

impl Sponge {
    fn new(rate: usize, pad: u8) -> Self {
        Self {
            state: [0; 25],
            rate,
            at: 0,
            pad,
            squeezing: false,
        }
    }

    pub fn shake128() -> Self {
        Self::new(168, 0x1f)
    }

    pub fn shake256() -> Self {
        Self::new(136, 0x1f)
    }

    fn xor_byte(&mut self, index: usize, byte: u8) {
        self.state[index / 8] ^= u64::from(byte) << (8 * (index % 8));
    }

    pub fn absorb(&mut self, data: &[u8]) {
        for &byte in data {
            self.xor_byte(self.at, byte);
            self.at += 1;
            if self.at == self.rate {
                keccak_f(&mut self.state);
                self.at = 0;
            }
        }
    }

    pub fn squeeze(&mut self, out: &mut [u8]) {
        if !self.squeezing {
            self.xor_byte(self.at, self.pad);
            self.xor_byte(self.rate - 1, 0x80);
            keccak_f(&mut self.state);
            self.at = 0;
            self.squeezing = true;
        }
        for slot in out {
            if self.at == self.rate {
                keccak_f(&mut self.state);
                self.at = 0;
            }
            *slot = (self.state[self.at / 8] >> (8 * (self.at % 8))) as u8;
            self.at += 1;
        }
    }
}

pub fn sha3_256(parts: &[&[u8]]) -> [u8; 32] {
    let mut sponge = Sponge::new(136, 0x06);
    for part in parts {
        sponge.absorb(part);
    }
    let mut out = [0u8; 32];
    sponge.squeeze(&mut out);
    out
}

pub fn sha3_512(parts: &[&[u8]]) -> [u8; 64] {
    let mut sponge = Sponge::new(72, 0x06);
    for part in parts {
        sponge.absorb(part);
    }
    let mut out = [0u8; 64];
    sponge.squeeze(&mut out);
    out
}

// ------------------------------------------------------------- polynomials

type Poly = [u16; 256];

const fn bit_reverse7(value: usize) -> usize {
    let mut out = 0;
    let mut bit = 0;
    while bit < 7 {
        out |= ((value >> bit) & 1) << (6 - bit);
        bit += 1;
    }
    out
}

const fn power17(exponent: usize) -> u32 {
    let mut result = 1u32;
    let mut index = 0;
    while index < exponent {
        result = result * 17 % Q;
        index += 1;
    }
    result
}

const ZETAS: [u32; 128] = {
    let mut table = [0u32; 128];
    let mut index = 0;
    while index < 128 {
        table[index] = power17(bit_reverse7(index));
        index += 1;
    }
    table
};

const GAMMAS: [u32; 128] = {
    let mut table = [0u32; 128];
    let mut index = 0;
    while index < 128 {
        table[index] = power17(2 * bit_reverse7(index) + 1);
        index += 1;
    }
    table
};

fn reduce(value: u32) -> u16 {
    (value % Q) as u16
}

fn ntt(f: &mut Poly) {
    let mut k = 1;
    let mut len = 128;
    while len >= 2 {
        for start in (0..256).step_by(2 * len) {
            let zeta = ZETAS[k];
            k += 1;
            for j in start..start + len {
                let t = zeta * u32::from(f[j + len]) % Q;
                f[j + len] = reduce(u32::from(f[j]) + Q - t);
                f[j] = reduce(u32::from(f[j]) + t);
            }
        }
        len /= 2;
    }
}

fn inverse_ntt(f: &mut Poly) {
    let mut k = 127;
    let mut len = 2;
    while len <= 128 {
        for start in (0..256).step_by(2 * len) {
            let zeta = ZETAS[k];
            k -= 1;
            for j in start..start + len {
                let t = u32::from(f[j]);
                f[j] = reduce(t + u32::from(f[j + len]));
                f[j + len] = reduce(zeta * (u32::from(f[j + len]) + Q - t));
            }
        }
        len *= 2;
    }
    for value in f.iter_mut() {
        *value = reduce(u32::from(*value) * 3303);
    }
}

/// Adds the NTT-domain product `f * g` into `out`.
fn multiply_add(out: &mut Poly, f: &Poly, g: &Poly) {
    for index in 0..128 {
        let (a0, a1) = (u32::from(f[2 * index]), u32::from(f[2 * index + 1]));
        let (b0, b1) = (u32::from(g[2 * index]), u32::from(g[2 * index + 1]));
        let c0 = (a0 * b0 + (a1 * b1 % Q) * GAMMAS[index]) % Q;
        let c1 = (a0 * b1 + a1 * b0) % Q;
        out[2 * index] = reduce(u32::from(out[2 * index]) + c0);
        out[2 * index + 1] = reduce(u32::from(out[2 * index + 1]) + c1);
    }
}

fn add_into(out: &mut Poly, other: &Poly) {
    for (slot, value) in out.iter_mut().zip(other.iter()) {
        *slot = reduce(u32::from(*slot) + u32::from(*value));
    }
}

fn sample_ntt(rho: &[u8; 32], i: u8, j: u8) -> Poly {
    let mut xof = Sponge::shake128();
    xof.absorb(rho);
    xof.absorb(&[j, i]);
    let mut out = [0u16; 256];
    let mut filled = 0;
    let mut bytes = [0u8; 168];
    while filled < 256 {
        xof.squeeze(&mut bytes);
        for chunk in bytes.chunks_exact(3) {
            let d1 = u16::from(chunk[0]) | (u16::from(chunk[1] & 15) << 8);
            let d2 = u16::from(chunk[1] >> 4) | (u16::from(chunk[2]) << 4);
            for d in [d1, d2] {
                if u32::from(d) < Q && filled < 256 {
                    out[filled] = d;
                    filled += 1;
                }
            }
        }
    }
    out
}

fn sample_cbd(seed: &[u8; 32], nonce: u8) -> Poly {
    let mut prf = Sponge::shake256();
    prf.absorb(seed);
    prf.absorb(&[nonce]);
    let mut bytes = [0u8; 64 * ETA];
    prf.squeeze(&mut bytes);
    let mut out = [0u16; 256];
    for (index, slot) in out.iter_mut().enumerate() {
        let bit = |n: usize| u32::from((bytes[n / 8] >> (n % 8)) & 1);
        let base = 2 * index * ETA;
        let x = bit(base) + bit(base + 1);
        let y = bit(base + 2) + bit(base + 3);
        *slot = reduce(x + Q - y);
    }
    out
}

fn compress(value: u16, bits: u32) -> u32 {
    let scaled = (u64::from(value) << (bits + 1)) + u64::from(Q);
    ((scaled / (2 * u64::from(Q))) as u32) & ((1 << bits) - 1)
}

fn decompress(value: u32, bits: u32) -> u16 {
    ((u64::from(value) * u64::from(Q) * 2 + (1 << bits)) >> (bits + 1)) as u16
}

fn encode(poly: &Poly, bits: u32, out: &mut [u8]) {
    out.fill(0);
    let mut at = 0usize;
    for &value in poly {
        for bit in 0..bits {
            out[at / 8] |= (((u32::from(value)) >> bit) as u8 & 1) << (at % 8);
            at += 1;
        }
    }
}

fn decode(bytes: &[u8], bits: u32) -> Poly {
    let mut out = [0u16; 256];
    let mut at = 0usize;
    for slot in out.iter_mut() {
        let mut value = 0u16;
        for bit in 0..bits {
            value |= u16::from((bytes[at / 8] >> (at % 8)) & 1) << bit;
            at += 1;
        }
        *slot = value;
    }
    out
}

fn encode_compressed(poly: &Poly, bits: u32, out: &mut [u8]) {
    let mut squeezed = [0u16; 256];
    for (slot, value) in squeezed.iter_mut().zip(poly.iter()) {
        *slot = compress(*value, bits) as u16;
    }
    encode(&squeezed, bits, out);
}

fn decode_decompressed(bytes: &[u8], bits: u32) -> Poly {
    let mut poly = decode(bytes, bits);
    for value in poly.iter_mut() {
        *value = decompress(u32::from(*value), bits);
    }
    poly
}

// ----------------------------------------------------------------- K-PKE

fn pke_encrypt(ek: &[u8], message: &[u8; 32], coins: &[u8; 32], out: &mut [u8; CIPHERTEXT_LEN]) {
    let mut t = [[0u16; 256]; K];
    for (index, poly) in t.iter_mut().enumerate() {
        *poly = decode(&ek[384 * index..384 * (index + 1)], 12);
    }
    let mut rho = [0u8; 32];
    rho.copy_from_slice(&ek[384 * K..]);
    let mut y = [[0u16; 256]; K];
    let mut nonce = 0u8;
    for poly in y.iter_mut() {
        *poly = sample_cbd(coins, nonce);
        nonce += 1;
        ntt(poly);
    }
    for i in 0..K {
        let mut u = [0u16; 256];
        for (j, y_j) in y.iter().enumerate() {
            multiply_add(&mut u, &sample_ntt(&rho, j as u8, i as u8), y_j);
        }
        inverse_ntt(&mut u);
        add_into(&mut u, &sample_cbd(coins, nonce));
        nonce += 1;
        encode_compressed(&u, DU, &mut out[320 * i..320 * (i + 1)]);
    }
    let mut v = [0u16; 256];
    for (t_i, y_i) in t.iter().zip(y.iter()) {
        multiply_add(&mut v, t_i, y_i);
    }
    inverse_ntt(&mut v);
    add_into(&mut v, &sample_cbd(coins, nonce));
    add_into(&mut v, &decode_decompressed(message, 1));
    encode_compressed(&v, DV, &mut out[320 * K..]);
    wipe(&mut y);
    wipe(from_mut(&mut v));
}

/// The encapsulation key must decode to coefficients below q (FIPS 203
/// section 7.2).
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn check_encapsulation_key(ek: &[u8]) -> bool {
    if ek.len() != ENCAPSULATION_KEY_LEN {
        return false;
    }
    (0..K).all(|index| {
        decode(&ek[384 * index..384 * (index + 1)], 12)
            .iter()
            .all(|&value| u32::from(value) < Q)
    })
}

/// (shared secret, ciphertext) for `ek`, with `random` as the message seed.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn encapsulate(ek: &[u8], random: &[u8; 32]) -> Option<([u8; 32], [u8; CIPHERTEXT_LEN])> {
    if !check_encapsulation_key(ek) {
        return None;
    }
    let digest = sha3_512(&[random, &sha3_256(&[ek])]);
    let mut shared = [0u8; 32];
    let mut coins = [0u8; 32];
    shared.copy_from_slice(&digest[..32]);
    coins.copy_from_slice(&digest[32..]);
    let mut ciphertext = [0u8; CIPHERTEXT_LEN];
    pke_encrypt(ek, random, &coins, &mut ciphertext);
    Some((shared, ciphertext))
}

/// Clears numbers that were made from a secret.
fn wipe(polys: &mut [Poly]) {
    for value in polys.as_flattened_mut() {
        // SAFETY: `value` is a valid, exclusive reference.
        unsafe { core::ptr::write_volatile(value, 0) };
    }
}

/// Fills `dk` with the decapsulation key made from two random seeds.
pub fn key_pair(d: &[u8; 32], z: &[u8; 32], dk: &mut [u8; DECAPSULATION_KEY_LEN]) {
    let mut digest = sha3_512(&[d, &[K as u8]]);
    let mut rho = [0u8; 32];
    let mut sigma = [0u8; 32];
    rho.copy_from_slice(&digest[..32]);
    sigma.copy_from_slice(&digest[32..]);
    let mut s = [[0u16; 256]; K];
    let mut e = [[0u16; 256]; K];
    for (nonce, poly) in (0u8..).zip(s.iter_mut().chain(e.iter_mut())) {
        *poly = sample_cbd(&sigma, nonce);
        ntt(poly);
    }
    for (i, t) in e.iter_mut().enumerate() {
        for (j, s_j) in s.iter().enumerate() {
            multiply_add(t, &sample_ntt(&rho, i as u8, j as u8), s_j);
        }
        encode(t, 12, &mut dk[384 * (K + i)..384 * (K + i + 1)]);
        encode(&s[i], 12, &mut dk[384 * i..384 * (i + 1)]);
    }
    dk[768 * K..768 * K + 32].copy_from_slice(&rho);
    let hash = sha3_256(&[encapsulation_key(dk)]);
    dk[768 * K + 32..768 * K + 64].copy_from_slice(&hash);
    dk[768 * K + 64..].copy_from_slice(z);
    wipe(&mut s);
    crate::auth::wipe(&mut digest);
    crate::auth::wipe(&mut sigma);
}

/// The public half, which is part of the decapsulation key.
pub fn encapsulation_key(dk: &[u8; DECAPSULATION_KEY_LEN]) -> &[u8] {
    &dk[384 * K..768 * K + 32]
}

/// The shared secret in `ciphertext`. One that was altered gives a secret
/// nobody else knows (FIPS 203's implicit rejection), so the handshake fails.
pub fn decapsulate(
    dk: &[u8; DECAPSULATION_KEY_LEN],
    ciphertext: &[u8; CIPHERTEXT_LEN],
) -> [u8; 32] {
    let hash = &dk[768 * K + 32..768 * K + 64];
    let z = &dk[768 * K + 64..];
    let mut w = decode_decompressed(&ciphertext[320 * K..], DV);
    let mut product = [0u16; 256];
    for i in 0..K {
        let mut u = decode_decompressed(&ciphertext[320 * i..320 * (i + 1)], DU);
        ntt(&mut u);
        multiply_add(&mut product, &decode(&dk[384 * i..384 * (i + 1)], 12), &u);
    }
    inverse_ntt(&mut product);
    for (slot, value) in w.iter_mut().zip(product.iter()) {
        *slot = reduce(u32::from(*slot) + Q - u32::from(*value));
    }
    let mut message = [0u8; 32];
    encode_compressed(&w, 1, &mut message);
    let mut digest = sha3_512(&[&message, hash]);
    let mut coins = [0u8; 32];
    coins.copy_from_slice(&digest[32..]);
    let mut again = [0u8; CIPHERTEXT_LEN];
    pke_encrypt(encapsulation_key(dk), &message, &coins, &mut again);
    let mut rejection = Sponge::shake256();
    rejection.absorb(z);
    rejection.absorb(ciphertext);
    let mut fallback = [0u8; 32];
    rejection.squeeze(&mut fallback);
    let mut difference = 0u8;
    for (a, b) in again.iter().zip(ciphertext.iter()) {
        difference |= a ^ b;
    }
    let keep = 0u8.wrapping_sub(u8::from(core::hint::black_box(difference) == 0));
    let mut shared = [0u8; 32];
    for index in 0..32 {
        shared[index] = (digest[index] & keep) | (fallback[index] & !keep);
    }
    wipe(from_mut(&mut w));
    wipe(from_mut(&mut product));
    crate::auth::wipe(&mut message);
    crate::auth::wipe(&mut digest);
    crate::auth::wipe(&mut coins);
    shared
}

/// The same answers as OpenSSL 3.5 for the same seeds, also for a ciphertext
/// with one bit turned.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    const PUBLIC: &str = "a24e16d8f8f9383a95b77050f4d9fd2f5733eec1d63ef3c23ebf9918173669a7";
    const SEALED: &str = "b4cfbd24cef67afd3764276c6980e0f88f8e9ca57f59b7f12fe1a9c1e72f4710";
    const SHARED: &str = "9cddd089ffe70e3996e76f7c8d06746df34d07e8657bc0fcf2bb0e1c3084aea1";
    const ALTERED: &str = "1c772ae92ac17b627bba579392144e55b68dd1e9b0be48d709ee87cae64770fd";
    let seed = |from: u8| -> [u8; 32] { core::array::from_fn(|index| from + index as u8) };
    let same = super::selftest::matches;
    let mut dk = [0u8; DECAPSULATION_KEY_LEN];
    key_pair(&seed(0), &seed(32), &mut dk);
    let Some((shared, mut sealed)) = encapsulate(encapsulation_key(&dk), &seed(64)) else {
        return false;
    };
    let made = same(PUBLIC, &sha3_256(&[encapsulation_key(&dk)]))
        && same(SEALED, &sha3_256(&[&sealed]))
        && same(SHARED, &shared)
        && decapsulate(&dk, &sealed) == shared;
    sealed[700] ^= 1;
    let refused = same(ALTERED, &decapsulate(&dk, &sealed));
    // A key with a number that isn't below q is not one.
    let mut wrong = [0xffu8; ENCAPSULATION_KEY_LEN];
    wrong[384 * K..].fill(0);
    made && refused && encapsulate(&wrong, &seed(64)).is_none()
}
