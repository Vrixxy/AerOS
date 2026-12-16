//! Number formats in the model file and dot products over them. Scalar
//! versions first; they are the reference the fast ones get checked against.

use crate::gguf::DType;

/// Q4_0: 32 values per 18-byte block, an f16 scale then 16 bytes of 4-bit
/// values (low nibbles are values 0..16, high nibbles 16..32), each minus 8.
pub const Q4_0_BLOCK: usize = 18;
pub const Q8_0_BLOCK: usize = 34;

pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exponent = ((bits >> 10) & 0x1f) as u32;
    let mantissa = (bits & 0x3ff) as u32;
    let value = match exponent {
        0 if mantissa == 0 => sign,
        0 => {
            // Subnormal: normalise it.
            let shift = mantissa.leading_zeros() - 21;
            let mantissa = (mantissa << shift) & 0x3ff;
            sign | ((127 - 15 + 1 - shift) << 23) | (mantissa << 13)
        }
        0x1f => sign | 0x7f80_0000 | (mantissa << 13),
        _ => sign | ((exponent + 127 - 15) << 23) | (mantissa << 13),
    };
    f32::from_bits(value)
}

/// `f16_to_f32` for every bit pattern, built once (256 KiB): the dot
/// products convert one scale per block, and a lookup beats the branches.
pub fn f16_table() -> &'static [f32] {
    static TABLE: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| (0..=u16::MAX).map(f16_to_f32).collect())
}

/// Nearest f16 (round half to even; overflow saturates to infinity).
pub fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 0xff {
        return sign | 0x7c00 | if mantissa != 0 { 0x200 } else { 0 };
    }
    let e = exponent - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mantissa | 0x80_0000) >> (1 - e);
        let round = (m & 0x1fff) > 0x1000 || ((m & 0x1fff) == 0x1000 && (m & 0x2000) != 0);
        return sign | ((m >> 13) as u16 + round as u16);
    }
    let round =
        (mantissa & 0x1fff) > 0x1000 || ((mantissa & 0x1fff) == 0x1000 && (mantissa & 0x2000) != 0);
    let half = ((e as u32) << 10 | (mantissa >> 13)) + round as u32;
    sign | half as u16
}

/// Appends `x` (whole blocks of 32) as Q8_0 blocks.
pub fn quantize_q8_0(x: &[f32], out: &mut Vec<u8>) {
    for chunk in x.chunks_exact(32) {
        let top = chunk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let scale = top / 127.0;
        let stored = f16_to_f32(f32_to_f16(scale));
        let inverse = if stored > 0.0 { 1.0 / stored } else { 0.0 };
        out.extend_from_slice(&f32_to_f16(scale).to_le_bytes());
        for v in chunk {
            out.push((v * inverse).round().clamp(-127.0, 127.0) as i8 as u8);
        }
    }
}

pub fn bf16_to_f32(bits: u16) -> f32 {
    f32::from_bits((bits as u32) << 16)
}

/// Bytes one row of `n` values takes in `dtype`, if `n` is whole blocks.
pub fn row_bytes(dtype: DType, n: usize) -> Option<usize> {
    let (per, bytes) = dtype.block()?;
    let (per, bytes) = (per as usize, bytes as usize);
    if !n.is_multiple_of(per) {
        return None;
    }
    (n / per).checked_mul(bytes)
}

/// Unpacks one row into `out` (its length is the row's value count).
pub fn dequantize_row(dtype: DType, row: &[u8], out: &mut [f32]) -> bool {
    if row_bytes(dtype, out.len()) != Some(row.len()) {
        return false;
    }
    match dtype {
        DType::F32 => {
            for (value, bytes) in out.iter_mut().zip(row.chunks_exact(4)) {
                *value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            }
        }
        DType::F16 => {
            for (value, bytes) in out.iter_mut().zip(row.chunks_exact(2)) {
                *value = f16_to_f32(u16::from_le_bytes([bytes[0], bytes[1]]));
            }
        }
        DType::BF16 => {
            for (value, bytes) in out.iter_mut().zip(row.chunks_exact(2)) {
                *value = bf16_to_f32(u16::from_le_bytes([bytes[0], bytes[1]]));
            }
        }
        DType::Q4_0 => {
            for (values, block) in out.chunks_exact_mut(32).zip(row.chunks_exact(Q4_0_BLOCK)) {
                let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                for (i, &byte) in block[2..].iter().enumerate() {
                    values[i] = ((byte & 0x0f) as i32 - 8) as f32 * scale;
                    values[i + 16] = ((byte >> 4) as i32 - 8) as f32 * scale;
                }
            }
        }
        DType::Q8_0 => {
            for (values, block) in out.chunks_exact_mut(32).zip(row.chunks_exact(Q8_0_BLOCK)) {
                let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                for (value, &q) in values.iter_mut().zip(&block[2..]) {
                    *value = q as i8 as f32 * scale;
                }
            }
        }
        DType::Other(_) => return false,
    }
    true
}

/// Dot product of a Q4_0 row with `x` (same length); None on a size mismatch.
pub fn dot_q4_0(row: &[u8], x: &[f32]) -> Option<f32> {
    if row_bytes(DType::Q4_0, x.len()) != Some(row.len()) {
        return None;
    }
    let mut total = 0.0f32;
    for (xs, block) in x.chunks_exact(32).zip(row.chunks_exact(Q4_0_BLOCK)) {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let mut sum = 0.0f32;
        for (i, &byte) in block[2..].iter().enumerate() {
            sum += ((byte & 0x0f) as i32 - 8) as f32 * xs[i];
            sum += ((byte >> 4) as i32 - 8) as f32 * xs[i + 16];
        }
        total += sum * scale;
    }
    Some(total)
}

/// Dot product of one row in `dtype` with `x`; None on a size mismatch or
/// an unsupported type.
pub fn dot_row(dtype: DType, row: &[u8], x: &[f32]) -> Option<f32> {
    if row_bytes(dtype, x.len()) != Some(row.len()) {
        return None;
    }
    Some(match dtype {
        DType::Q4_0 => return dot_q4_0(row, x),
        DType::Q8_0 => {
            let mut total = 0.0f32;
            for (xs, block) in x.chunks_exact(32).zip(row.chunks_exact(Q8_0_BLOCK)) {
                let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                let mut sum = 0.0f32;
                for (&q, &v) in block[2..].iter().zip(xs) {
                    sum += q as i8 as f32 * v;
                }
                total += sum * scale;
            }
            total
        }
        DType::BF16 => row
            .chunks_exact(2)
            .zip(x)
            .map(|(b, &v)| bf16_to_f32(u16::from_le_bytes([b[0], b[1]])) * v)
            .sum(),
        DType::F16 => row
            .chunks_exact(2)
            .zip(x)
            .map(|(b, &v)| f16_to_f32(u16::from_le_bytes([b[0], b[1]])) * v)
            .sum(),
        DType::F32 => row
            .chunks_exact(4)
            .zip(x)
            .map(|(b, &v)| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * v)
            .sum(),
        DType::Other(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_values() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert!((f16_to_f32(0x0001) - 5.960_464_5e-8).abs() < 1e-12);
    }

    #[test]
    fn q4_0_dot_matches_dequantized() {
        let mut row = Vec::new();
        for block in 0..4u8 {
            row.extend_from_slice(&0x3800u16.to_le_bytes()); // 0.5
            for i in 0..16u8 {
                row.push(i.wrapping_mul(7).wrapping_add(block));
            }
        }
        let x: Vec<f32> = (0..128).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut full = vec![0.0f32; 128];
        assert!(dequantize_row(DType::Q4_0, &row, &mut full));
        let reference: f32 = full.iter().zip(&x).map(|(a, b)| a * b).sum();
        let fast = dot_q4_0(&row, &x).unwrap();
        assert!((reference - fast).abs() < 1e-3, "{reference} vs {fast}");
    }

    #[test]
    fn f16_round_trip() {
        for v in [0.0f32, 1.0, -2.5, 0.000_123, 65504.0, 3.25] {
            let back = f16_to_f32(f32_to_f16(v));
            assert!((back - v).abs() <= v.abs() / 1024.0 + 1e-7, "{v} -> {back}");
        }
        let x: Vec<f32> = (0..64).map(|i| (i as f32 * 0.21).cos()).collect();
        let mut packed = Vec::new();
        quantize_q8_0(&x, &mut packed);
        let mut back = vec![0.0f32; 64];
        assert!(dequantize_row(DType::Q8_0, &packed, &mut back));
        assert!(x.iter().zip(&back).all(|(a, b)| (a - b).abs() < 0.01));
    }

    #[test]
    fn wrong_sizes_are_refused() {
        assert!(dot_q4_0(&[0u8; 17], &[0.0; 32]).is_none());
        let mut out = [0.0f32; 31];
        assert!(!dequantize_row(DType::Q4_0, &[0u8; 18], &mut out));
    }
}
