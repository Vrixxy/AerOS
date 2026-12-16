//! Fast dot products: the input vector is quantised to 8-bit blocks once,
//! then each Q4_0 / Q8_0 weight block is multiplied with integer AVX2
//! instructions (32 values at a time), as llama.cpp does. A scalar version
//! of the same maths is used when AVX2 is missing and checks the fast one.

use crate::quant::{Q4_0_BLOCK, Q8_0_BLOCK, f16_to_f32};

/// One block of 32 inputs: a scale and the values as -127..=127.
#[derive(Clone, Copy)]
pub struct Q8Block {
    pub scale: f32,
    /// Eight times the sum of `values`: what storing weights as 0..=15
    /// instead of -8..=7 adds to every product.
    offset: i32,
    pub values: [i8; 32],
}

/// Quantises `x` (a multiple of 32 long) into 8-bit blocks.
pub fn quantize(x: &[f32], out: &mut Vec<Q8Block>) {
    out.clear();
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: AVX2 and FMA were detected on this CPU.
        out.extend(
            x.chunks_exact(32)
                .map(|chunk| unsafe { avx2::quantize(chunk) }),
        );
        return;
    }
    for chunk in x.chunks_exact(32) {
        let top = chunk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let scale = top / 127.0;
        let inverse = if scale > 0.0 { 1.0 / scale } else { 0.0 };
        let mut values = [0i8; 32];
        for (q, v) in values.iter_mut().zip(chunk) {
            *q = (v * inverse).round().clamp(-127.0, 127.0) as i8;
        }
        let offset = 8 * values.iter().map(|&v| v as i32).sum::<i32>();
        out.push(Q8Block {
            scale,
            offset,
            values,
        });
    }
}

fn scalar_q4_0(row: &[u8], x: &[Q8Block]) -> f32 {
    let mut total = 0.0f32;
    for (block, q) in row.chunks_exact(Q4_0_BLOCK).zip(x) {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let mut sum = 0i32;
        for (i, &byte) in block[2..].iter().enumerate() {
            sum += ((byte & 0x0f) as i32 - 8) * q.values[i] as i32;
            sum += ((byte >> 4) as i32 - 8) * q.values[i + 16] as i32;
        }
        total += sum as f32 * scale * q.scale;
    }
    total
}

fn scalar_q8_0(row: &[u8], x: &[Q8Block]) -> f32 {
    let mut total = 0.0f32;
    for (block, q) in row.chunks_exact(Q8_0_BLOCK).zip(x) {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let sum: i32 = block[2..]
            .iter()
            .zip(&q.values)
            .map(|(&w, &v)| w as i8 as i32 * v as i32)
            .sum();
        total += sum as f32 * scale * q.scale;
    }
    total
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use super::{HEAD, PACK, PACKED_BLOCK, PACKED_BLOCK_8, Q4_0_BLOCK, Q8_0_BLOCK, Q8Block};
    use std::arch::x86_64::*;

    /// 32 values as one 8-bit block.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn quantize(chunk: &[f32]) -> Q8Block {
        let mut x = [0.0f32; 32];
        x.iter_mut().zip(chunk).for_each(|(x, v)| *x = *v);
        // SAFETY: four loads of 8 values each from the 32 of `x`, and one
        // store into the 32 bytes of `values`.
        unsafe {
            let parts: [__m256; 4] =
                std::array::from_fn(|i| _mm256_loadu_ps(x.as_ptr().add(i * 8)));
            let sign = _mm256_set1_ps(-0.0);
            let mut top = _mm256_setzero_ps();
            for part in parts {
                top = _mm256_max_ps(top, _mm256_andnot_ps(sign, part));
            }
            let mut lanes = [0.0f32; 8];
            _mm256_storeu_ps(lanes.as_mut_ptr(), top);
            let top = lanes.iter().copied().fold(0.0, f32::max);
            let scale = top / 127.0;
            let inverse = _mm256_set1_ps(if scale > 0.0 { 1.0 / scale } else { 0.0 });
            let [a, b, c, d] = parts.map(|part| _mm256_cvtps_epi32(_mm256_mul_ps(part, inverse)));
            let bytes = _mm256_packs_epi16(_mm256_packs_epi32(a, b), _mm256_packs_epi32(c, d));
            // The packs work within halves; this puts the fours in order.
            let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
            let bytes = _mm256_max_epi8(
                _mm256_permutevar8x32_epi32(bytes, order),
                _mm256_set1_epi8(-127),
            );
            let mut values = [0i8; 32];
            _mm256_storeu_si256(values.as_mut_ptr() as *mut __m256i, bytes);
            let offset = 8 * values.iter().map(|&v| v as i32).sum::<i32>();
            Q8Block {
                scale,
                offset,
                values,
            }
        }
    }

    /// `PACK` rows of packed Q4_0 (see `pack_q4_0`) against `N` inputs. The
    /// weights are 0..=15 here, so eight byte products fit in 16 bits
    /// (8 * 2 * 15 * 127 = 30480) and one widening serves all eight rows.
    /// Callers check every input has one block per packed block.
    #[target_feature(enable = "avx2,fma,f16c")]
    pub unsafe fn packed_group<const N: usize>(
        strip: &[u8],
        xs: &[&[Q8Block]; N],
    ) -> [[f32; PACK]; N] {
        let low = _mm256_set1_epi8(0x0f);
        let ones = _mm256_set1_epi16(1);
        let mut acc = [_mm256_setzero_ps(); N];
        for (b, block) in strip.chunks_exact(PACKED_BLOCK).enumerate() {
            // SAFETY: a packed block is 16 bytes of scales and 4 x 32 of weights.
            let (scales, w) = unsafe {
                let scales = _mm256_cvtph_ps(_mm_loadu_si128(block.as_ptr() as *const __m128i));
                let raw: [__m256i; 4] = std::array::from_fn(|j| {
                    _mm256_loadu_si256(block.as_ptr().add(16 + 32 * j) as *const __m256i)
                });
                let w: [__m256i; 8] = std::array::from_fn(|k| {
                    let part = raw[k % 4];
                    let part = if k < 4 {
                        part
                    } else {
                        _mm256_srli_epi16(part, 4)
                    };
                    _mm256_and_si256(part, low)
                });
                (scales, w)
            };
            for t in 0..N {
                let q = &xs[t][b];
                let mut sums = _mm256_setzero_si256();
                for (k, w) in w.iter().enumerate() {
                    // SAFETY: `values` is 32 bytes; this reads 4 at 4 * k, k < 8.
                    let four =
                        unsafe { (q.values.as_ptr().add(4 * k) as *const i32).read_unaligned() };
                    let pairs = _mm256_maddubs_epi16(*w, _mm256_set1_epi32(four));
                    sums = _mm256_add_epi16(sums, pairs);
                }
                let sums =
                    _mm256_sub_epi32(_mm256_madd_epi16(sums, ones), _mm256_set1_epi32(q.offset));
                let scale = _mm256_mul_ps(scales, _mm256_set1_ps(q.scale));
                acc[t] = _mm256_fmadd_ps(scale, _mm256_cvtepi32_ps(sums), acc[t]);
            }
        }
        acc.map(|sum| {
            let mut out = [0.0f32; PACK];
            // SAFETY: `out` is 8 values.
            unsafe { _mm256_storeu_ps(out.as_mut_ptr(), sum) };
            out
        })
    }

    /// `packed_group` for packed Q8_0. The weights are signed here, so the
    /// sign moves to the input and every product is widened on its own.
    #[target_feature(enable = "avx2,fma,f16c")]
    pub unsafe fn packed_group_8<const N: usize>(
        strip: &[u8],
        xs: &[&[Q8Block]; N],
    ) -> [[f32; PACK]; N] {
        let ones = _mm256_set1_epi16(1);
        let mut acc = [_mm256_setzero_ps(); N];
        for (b, block) in strip.chunks_exact(PACKED_BLOCK_8).enumerate() {
            // SAFETY: a packed block is 16 bytes of scales and 8 x 32 of weights.
            let (scales, w) = unsafe {
                let scales = _mm256_cvtph_ps(_mm_loadu_si128(block.as_ptr() as *const __m128i));
                let w: [__m256i; 8] = std::array::from_fn(|k| {
                    _mm256_loadu_si256(block.as_ptr().add(16 + 32 * k) as *const __m256i)
                });
                (scales, w)
            };
            for t in 0..N {
                let q = &xs[t][b];
                let mut sums = _mm256_setzero_si256();
                for (k, w) in w.iter().enumerate() {
                    // SAFETY: `values` is 32 bytes; this reads 4 at 4 * k, k < 8.
                    let four =
                        unsafe { (q.values.as_ptr().add(4 * k) as *const i32).read_unaligned() };
                    let x = _mm256_sign_epi8(_mm256_set1_epi32(four), *w);
                    let pairs = _mm256_maddubs_epi16(_mm256_abs_epi8(*w), x);
                    sums = _mm256_add_epi32(sums, _mm256_madd_epi16(pairs, ones));
                }
                let scale = _mm256_mul_ps(scales, _mm256_set1_ps(q.scale));
                acc[t] = _mm256_fmadd_ps(scale, _mm256_cvtepi32_ps(sums), acc[t]);
            }
        }
        acc.map(|sum| {
            let mut out = [0.0f32; PACK];
            // SAFETY: `out` is 8 values.
            unsafe { _mm256_storeu_ps(out.as_mut_ptr(), sum) };
            out
        })
    }

    /// A query against keys in panels (see `super::Keys`), 64 keys at a time.
    /// `panels` is whole panels and `out` has room for all their keys.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn score(query: &[f32; HEAD], panels: &[f32], out: &mut [f32]) {
        const PANEL: usize = HEAD * 8;
        for (group, out) in panels.chunks(PANEL * 8).zip(out.chunks_mut(64)) {
            let count = group.len() / PANEL;
            let mut acc = [_mm256_setzero_ps(); 8];
            for (d, q) in query.iter().enumerate() {
                let q = _mm256_set1_ps(*q);
                for (p, acc) in acc.iter_mut().enumerate().take(count) {
                    // SAFETY: p < count panels of HEAD * 8 values, d < HEAD.
                    let keys = unsafe { _mm256_loadu_ps(group.as_ptr().add(p * PANEL + d * 8)) };
                    *acc = _mm256_fmadd_ps(q, keys, *acc);
                }
            }
            for (out, acc) in out.chunks_exact_mut(8).zip(acc) {
                // SAFETY: `out` is 8 values.
                unsafe { _mm256_storeu_ps(out.as_mut_ptr(), acc) };
            }
        }
    }

    /// The sum of `values` (rows of `HEAD`), each times its share.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn blend(shares: &[f32], values: &[f32], out: &mut [f32; HEAD]) {
        let mut acc = [_mm256_setzero_ps(); HEAD / 8];
        for (share, row) in shares.iter().zip(values.chunks_exact(HEAD)) {
            let share = _mm256_set1_ps(*share);
            for (i, acc) in acc.iter_mut().enumerate() {
                // SAFETY: `row` is HEAD values and i < HEAD / 8.
                let part = unsafe { _mm256_loadu_ps(row.as_ptr().add(i * 8)) };
                *acc = _mm256_fmadd_ps(share, part, *acc);
            }
        }
        for (out, acc) in out.chunks_exact_mut(8).zip(acc) {
            // SAFETY: `out` is 8 values.
            unsafe { _mm256_storeu_ps(out.as_mut_ptr(), acc) };
        }
    }

    /// `exp` of every value (at most 0), to about 1 part in 10^6.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn exp(values: &mut [f32]) {
        for part in values.chunks_exact_mut(8) {
            // SAFETY: `part` is 8 values.
            let x = unsafe { _mm256_loadu_ps(part.as_ptr()) };
            let x = _mm256_max_ps(x, _mm256_set1_ps(-87.0));
            // 2^n * e^r with r within half of ln 2.
            let n = _mm256_round_ps(
                _mm256_mul_ps(x, _mm256_set1_ps(std::f32::consts::LOG2_E)),
                _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC,
            );
            let r = _mm256_fnmadd_ps(n, _mm256_set1_ps(std::f32::consts::LN_2), x);
            let mut p = _mm256_set1_ps(1.0 / 720.0);
            for c in [1.0 / 120.0, 1.0 / 24.0, 1.0 / 6.0, 0.5, 1.0, 1.0] {
                p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(c));
            }
            let power = _mm256_slli_epi32(
                _mm256_add_epi32(_mm256_cvtps_epi32(n), _mm256_set1_epi32(127)),
                23,
            );
            // SAFETY: as above.
            unsafe {
                _mm256_storeu_ps(
                    part.as_mut_ptr(),
                    _mm256_mul_ps(p, _mm256_castsi256_ps(power)),
                )
            };
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn sum_i8_pairs(w: __m256i, x: __m256i) -> __m256 {
        // |w| * sign(x by w) is a signed product that maddubs can take.
        let aw = _mm256_sign_epi8(w, w);
        let sx = _mm256_sign_epi8(x, w);
        let pairs = _mm256_maddubs_epi16(aw, sx);
        _mm256_cvtepi32_ps(_mm256_madd_epi16(pairs, _mm256_set1_epi16(1)))
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn horizontal(v: __m256) -> f32 {
        let low = _mm256_castps256_ps128(v);
        let high = _mm256_extractf128_ps(v, 1);
        let sum = _mm_add_ps(low, high);
        let sum = _mm_add_ps(sum, _mm_movehl_ps(sum, sum));
        let sum = _mm_add_ss(sum, _mm_shuffle_ps(sum, sum, 1));
        _mm_cvtss_f32(sum)
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn q4_0_block(block: &[u8], q: &Q8Block, table: &[f32]) -> (__m256, __m256) {
        let bits = u16::from_le_bytes([block[0], block[1]]) as usize;
        let scale = table.get(bits).copied().unwrap_or(0.0) * q.scale;
        // SAFETY: each Q4_0 block is 18 bytes, so bytes 2..18 are 16 readable bytes.
        let packed = unsafe { _mm_loadu_si128(block.as_ptr().add(2) as *const __m128i) };
        let both = _mm256_set_m128i(_mm_srli_epi16(packed, 4), packed);
        let w = _mm256_sub_epi8(
            _mm256_and_si256(both, _mm256_set1_epi8(0x0f)),
            _mm256_set1_epi8(8),
        );
        // SAFETY: `values` is 32 i8, exactly one 256-bit load.
        let v = unsafe { _mm256_loadu_si256(q.values.as_ptr() as *const __m256i) };
        (_mm256_set1_ps(scale), unsafe { sum_i8_pairs(w, v) })
    }

    /// Two blocks per pass into two sums, so the multiply-adds don't wait
    /// on each other.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn q4_0(row: &[u8], x: &[Q8Block], table: &[f32]) -> f32 {
        let mut even = _mm256_setzero_ps();
        let mut odd = _mm256_setzero_ps();
        let mut blocks = row.chunks_exact(Q4_0_BLOCK).zip(x);
        while let Some((block, q)) = blocks.next() {
            let (scale, sums) = unsafe { q4_0_block(block, q, table) };
            even = _mm256_fmadd_ps(scale, sums, even);
            let Some((block, q)) = blocks.next() else {
                break;
            };
            let (scale, sums) = unsafe { q4_0_block(block, q, table) };
            odd = _mm256_fmadd_ps(scale, sums, odd);
        }
        unsafe { horizontal(_mm256_add_ps(even, odd)) }
    }

    /// One Q4_0 row against exactly `N` inputs: each weight block is
    /// unpacked once and used for every input. `N` is fixed at compile time
    /// so the sums stay in registers. Callers check every input has one
    /// block per weight block.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn q4_0_group<const N: usize>(
        row: &[u8],
        xs: &[&[Q8Block]; N],
        table: &[f32],
    ) -> [f32; N] {
        let mut acc = [_mm256_setzero_ps(); N];
        let low = _mm256_set1_epi8(0x0f);
        let eight = _mm256_set1_epi8(8);
        let ones = _mm256_set1_epi16(1);
        for (b, block) in row.chunks_exact(Q4_0_BLOCK).enumerate() {
            let bits = u16::from_le_bytes([block[0], block[1]]) as usize;
            let scale = table.get(bits).copied().unwrap_or(0.0);
            // SAFETY: each Q4_0 block is 18 bytes, so bytes 2..18 are 16 readable bytes.
            let packed = unsafe { _mm_loadu_si128(block.as_ptr().add(2) as *const __m128i) };
            let both = _mm256_set_m128i(_mm_srli_epi16(packed, 4), packed);
            let w = _mm256_sub_epi8(_mm256_and_si256(both, low), eight);
            let aw = _mm256_sign_epi8(w, w);
            for t in 0..N {
                let q = &xs[t][b];
                // SAFETY: `values` is 32 i8, exactly one 256-bit load.
                let v = unsafe { _mm256_loadu_si256(q.values.as_ptr() as *const __m256i) };
                let pairs = _mm256_maddubs_epi16(aw, _mm256_sign_epi8(v, w));
                let sums = _mm256_cvtepi32_ps(_mm256_madd_epi16(pairs, ones));
                acc[t] = _mm256_fmadd_ps(_mm256_set1_ps(scale * q.scale), sums, acc[t]);
            }
        }
        let mut out = [0.0f32; N];
        for t in 0..N {
            out[t] = unsafe { horizontal(acc[t]) };
        }
        out
    }

    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn q8_0(row: &[u8], x: &[Q8Block], table: &[f32]) -> f32 {
        let mut acc = _mm256_setzero_ps();
        for (block, q) in row.chunks_exact(Q8_0_BLOCK).zip(x) {
            let bits = u16::from_le_bytes([block[0], block[1]]) as usize;
            let scale = table.get(bits).copied().unwrap_or(0.0) * q.scale;
            // SAFETY: each Q8_0 block is 34 bytes, so bytes 2..34 are 32 readable bytes.
            let w = unsafe { _mm256_loadu_si256(block.as_ptr().add(2) as *const __m256i) };
            // SAFETY: `values` is 32 i8, exactly one 256-bit load.
            let v = unsafe { _mm256_loadu_si256(q.values.as_ptr() as *const __m256i) };
            let sums = unsafe { sum_i8_pairs(w, v) };
            acc = _mm256_fmadd_ps(_mm256_set1_ps(scale), sums, acc);
        }
        unsafe { horizontal(acc) }
    }
}

pub fn has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *CHECK.get_or_init(|| is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Rows packed together, and the bytes their blocks of one column take.
pub const PACK: usize = 8;
const PACKED_BLOCK: usize = PACK * Q4_0_BLOCK;
const PACKED_BLOCK_8: usize = PACK * Q8_0_BLOCK;

/// Whether packed Q4_0 weights can be used here (there is no plain version).
pub fn can_pack() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        has_avx2() && is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Values in one head of the picture model.
pub const HEAD: usize = 64;

/// One head's keys in panels of eight (value 0 of eight keys, then value 1 of
/// them, ...), and its values row by row: every patch of a picture looks at
/// every other, so this is laid out for that.
pub struct Keys {
    panels: Vec<f32>,
    values: Vec<f32>,
    count: usize,
}

impl Keys {
    /// Head `head` of rows that hold all heads one after another.
    pub fn new(keys: &[Vec<f32>], values: &[Vec<f32>], head: usize) -> Option<Keys> {
        let at = head * HEAD..(head + 1) * HEAD;
        let count = keys.len();
        let mut panels = vec![0.0f32; count.div_ceil(8) * 8 * HEAD];
        for (k, row) in keys.iter().enumerate() {
            let panel = panels.get_mut(k / 8 * 8 * HEAD..)?;
            for (d, v) in row.get(at.clone())?.iter().enumerate() {
                *panel.get_mut(d * 8 + k % 8)? = *v;
            }
        }
        let mut flat = Vec::with_capacity(count * HEAD);
        for row in values {
            flat.extend_from_slice(row.get(at.clone())?);
        }
        (values.len() == count).then_some(Keys {
            panels,
            values: flat,
            count,
        })
    }

    /// What `query` finds: the values, each by how well its key fits.
    /// `scores` is scratch space.
    pub fn look_up(&self, query: &[f32; HEAD], scores: &mut Vec<f32>) -> [f32; HEAD] {
        let mut out = [0.0f32; HEAD];
        scores.clear();
        scores.resize(self.count.div_ceil(8) * 8, 0.0);
        #[cfg(target_arch = "x86_64")]
        let fast = has_avx2();
        #[cfg(not(target_arch = "x86_64"))]
        let fast = false;
        if fast {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 and FMA were detected; `new` made whole panels.
            unsafe {
                avx2::score(query, &self.panels, scores)
            };
        } else {
            for (panel, scores) in self
                .panels
                .chunks_exact(HEAD * 8)
                .zip(scores.chunks_exact_mut(8))
            {
                for (q, keys) in query.iter().zip(panel.chunks_exact(8)) {
                    scores.iter_mut().zip(keys).for_each(|(s, k)| *s += q * k);
                }
            }
        }
        scores.truncate(self.count);
        let top = scores.iter().copied().fold(f32::MIN, f32::max);
        scores.iter_mut().for_each(|s| *s -= top);
        softmax(scores);
        if fast {
            #[cfg(target_arch = "x86_64")]
            // SAFETY: AVX2 and FMA were detected on this CPU.
            unsafe {
                avx2::blend(scores, &self.values, &mut out)
            };
        } else {
            for (share, row) in scores.iter().zip(self.values.chunks_exact(HEAD)) {
                out.iter_mut().zip(row).for_each(|(o, v)| *o += share * v);
            }
        }
        out
    }
}

/// Scores (at most 0) to shares of their sum.
pub fn softmax(scores: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    let done = if has_avx2() {
        // SAFETY: AVX2 and FMA were detected on this CPU.
        unsafe { avx2::exp(scores) };
        scores.len() / 8 * 8
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    scores.iter_mut().skip(done).for_each(|s| *s = s.exp());
    let total: f32 = scores.iter().sum();
    let scale = if total > 0.0 { 1.0 / total } else { 0.0 };
    scores.iter_mut().for_each(|s| *s *= scale);
}

/// Interleaves `PACK` rows in place, so one instruction works on all of
/// them: for each block column the eight scales, then four bytes of each row
/// in turn. A block is 2 bytes of scale and `BLOCK - 2` of weights, for Q4_0
/// and Q8_0 alike. `copy` is scratch space.
pub fn pack_rows<const BLOCK: usize>(strip: &mut [u8], copy: &mut Vec<u8>) {
    copy.clear();
    copy.extend_from_slice(strip);
    let row_bytes = strip.len() / PACK;
    for (b, block) in strip.chunks_exact_mut(PACK * BLOCK).enumerate() {
        for r in 0..PACK {
            let from = r * row_bytes + b * BLOCK;
            let Some(row) = copy.get(from..from + BLOCK) else {
                return;
            };
            block[r * 2..r * 2 + 2].copy_from_slice(&row[..2]);
            for j in 0..(BLOCK - 2) / 4 {
                let to = 16 + 32 * j + 4 * r;
                block[to..to + 4].copy_from_slice(&row[2 + 4 * j..6 + 4 * j]);
            }
        }
    }
}

/// Row `r` of a strip from `pack_rows`, as it was.
pub fn unpack_row<const BLOCK: usize>(strip: &[u8], r: usize) -> Vec<u8> {
    let mut row = Vec::with_capacity(strip.len() / PACK);
    for block in strip.chunks_exact(PACK * BLOCK) {
        row.extend_from_slice(&block[r * 2..r * 2 + 2]);
        for j in 0..(BLOCK - 2) / 4 {
            let from = 16 + 32 * j + 4 * r;
            row.extend_from_slice(&block[from..from + 4]);
        }
    }
    row
}

/// A packed strip against several quantised inputs (at most `GROUP`): for
/// each input its `PACK` results. Nothing is written when a size is wrong.
/// `bits8`: the strip is Q8_0, not Q4_0.
pub fn dot_packed(strip: &[u8], bits8: bool, xs: &[&[Q8Block]], out: &mut [[f32; PACK]; GROUP]) {
    let blocks = strip.len() / if bits8 { PACKED_BLOCK_8 } else { PACKED_BLOCK };
    if !can_pack() || xs.iter().any(|x| x.len() != blocks) {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    {
        macro_rules! group {
            ($($n:literal)*) => {
                match xs.len() {
                    $($n => if let Ok(xs) = <&[&[Q8Block]; $n]>::try_from(xs) {
                        // SAFETY: AVX2, FMA and F16C were detected on this CPU.
                        let sums = unsafe {
                            if bits8 {
                                avx2::packed_group_8::<$n>(strip, xs)
                            } else {
                                avx2::packed_group::<$n>(strip, xs)
                            }
                        };
                        out.iter_mut().zip(sums).for_each(|(o, s)| *o = s);
                    })*
                    _ => {}
                }
            };
        }
        group!(1 2 3 4 5 6 7 8);
    }
}

/// Inputs handled together by `dot_q4_0_multi` (kept in registers).
pub const GROUP: usize = 8;

fn group_of<const N: usize>(row: &[u8], xs: &[&[Q8Block]], out: &mut [f32]) {
    let Ok(group) = <&[&[Q8Block]; N]>::try_from(xs) else {
        return;
    };
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: AVX2 and FMA were detected on this CPU.
        let sums = unsafe { avx2::q4_0_group::<N>(row, group, crate::quant::f16_table()) };
        out.iter_mut().zip(sums).for_each(|(o, s)| *o = s);
        return;
    }
    for (slot, x) in out.iter_mut().zip(group) {
        *slot = scalar_q4_0(row, x);
    }
}

/// One Q4_0 row against several quantised inputs (at most `GROUP`), one
/// result per input into `out`. Every input must have one block per weight
/// block; otherwise nothing is written.
pub fn dot_q4_0_multi(row: &[u8], xs: &[&[Q8Block]], out: &mut [f32]) {
    let blocks = row.len() / Q4_0_BLOCK;
    if xs.iter().any(|x| x.len() != blocks) || out.len() < xs.len() {
        return;
    }
    match xs.len() {
        1 => group_of::<1>(row, xs, out),
        2 => group_of::<2>(row, xs, out),
        3 => group_of::<3>(row, xs, out),
        4 => group_of::<4>(row, xs, out),
        5 => group_of::<5>(row, xs, out),
        6 => group_of::<6>(row, xs, out),
        7 => group_of::<7>(row, xs, out),
        8 => group_of::<8>(row, xs, out),
        _ => {}
    }
}

/// Q4_0 row · quantised input. Callers check the row is `x.len()` blocks.
pub fn dot_q4_0(row: &[u8], x: &[Q8Block]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: AVX2 and FMA were detected on this CPU.
        return unsafe { avx2::q4_0(row, x, crate::quant::f16_table()) };
    }
    scalar_q4_0(row, x)
}

/// Q8_0 row · quantised input. Callers check the row is `x.len()` blocks.
pub fn dot_q8_0(row: &[u8], x: &[Q8Block]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: AVX2 and FMA were detected on this CPU.
        return unsafe { avx2::q8_0(row, x, crate::quant::f16_table()) };
    }
    scalar_q8_0(row, x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pseudo(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    #[test]
    fn packed_rows_match_plain_ones() {
        if !can_pack() {
            return;
        }
        let mut seed = 0x0bad_cafeu32;
        let blocks = 5;
        let mut plain = Vec::new();
        for _ in 0..PACK * blocks {
            let scale = 0x2c00u16 + (pseudo(&mut seed) % 0x400) as u16;
            plain.extend_from_slice(&scale.to_le_bytes());
            // Runs of the largest weights too: the sums must not overflow.
            let extreme = pseudo(&mut seed) % 3;
            for _ in 0..16 {
                plain.push(match extreme {
                    0 => 0xff,
                    1 => 0x00,
                    _ => pseudo(&mut seed) as u8,
                });
            }
        }
        let inputs: Vec<Vec<Q8Block>> = (0..GROUP)
            .map(|t| {
                let x: Vec<f32> = (0..blocks * 32)
                    .map(|_| match t {
                        0 => 1.0,
                        1 => -1.0,
                        _ => (pseudo(&mut seed) % 2000) as f32 / 1000.0 - 1.0,
                    })
                    .collect();
                let mut q = Vec::new();
                quantize(&x, &mut q);
                q
            })
            .collect();
        let mut packed = plain.clone();
        pack_rows::<Q4_0_BLOCK>(&mut packed, &mut Vec::new());
        let row_bytes = blocks * Q4_0_BLOCK;
        for n in 1..=GROUP {
            let xs: Vec<&[Q8Block]> = inputs[..n].iter().map(Vec::as_slice).collect();
            let mut out = [[0.0f32; PACK]; GROUP];
            dot_packed(&packed, false, &xs, &mut out);
            for (r, row) in plain.chunks_exact(row_bytes).enumerate() {
                assert_eq!(unpack_row::<Q4_0_BLOCK>(&packed, r), row);
                for t in 0..n {
                    let exact = scalar_q4_0(row, xs[t]);
                    assert!(
                        (out[t][r] - exact).abs() < 1e-3 * exact.abs().max(1.0),
                        "row {r} input {t}: {} vs {exact}",
                        out[t][r]
                    );
                }
            }
        }
    }

    #[test]
    fn packed_bytes_match_plain_ones() {
        if !can_pack() {
            return;
        }
        let mut seed = 0x5eed_0001u32;
        let blocks = 4;
        let mut plain = Vec::new();
        for b in 0..PACK * blocks {
            plain.extend_from_slice(&(0x2c00u16 + (b * 7) as u16).to_le_bytes());
            let extreme = pseudo(&mut seed) % 3;
            for _ in 0..32 {
                plain.push(match extreme {
                    0 => 0x80,
                    1 => 0x7f,
                    _ => pseudo(&mut seed) as u8,
                });
            }
        }
        let inputs: Vec<Vec<Q8Block>> = (0..GROUP)
            .map(|t| {
                let x: Vec<f32> = (0..blocks * 32)
                    .map(|_| match t {
                        0 => 1.0,
                        1 => -1.0,
                        _ => (pseudo(&mut seed) % 2000) as f32 / 1000.0 - 1.0,
                    })
                    .collect();
                let mut q = Vec::new();
                quantize(&x, &mut q);
                q
            })
            .collect();
        let mut packed = plain.clone();
        pack_rows::<Q8_0_BLOCK>(&mut packed, &mut Vec::new());
        let xs: Vec<&[Q8Block]> = inputs.iter().map(Vec::as_slice).collect();
        let mut out = [[0.0f32; PACK]; GROUP];
        dot_packed(&packed, true, &xs, &mut out);
        for (r, row) in plain.chunks_exact(blocks * Q8_0_BLOCK).enumerate() {
            assert_eq!(unpack_row::<Q8_0_BLOCK>(&packed, r), row);
            for t in 0..GROUP {
                let exact = scalar_q8_0(row, xs[t]);
                assert!(
                    (out[t][r] - exact).abs() < 1e-3 * exact.abs().max(1.0),
                    "row {r} input {t}: {} vs {exact}",
                    out[t][r]
                );
            }
        }
    }

    #[test]
    fn looking_up_matches_the_plain_sum() {
        let mut seed = 0x7e57_0003u32;
        let mut row = |scale: f32| -> Vec<f32> {
            (0..HEAD * 2)
                .map(|_| ((pseudo(&mut seed) % 2000) as f32 / 1000.0 - 1.0) * scale)
                .collect()
        };
        for count in [1, 7, 8, 65, 130] {
            let keys: Vec<Vec<f32>> = (0..count).map(|_| row(0.6)).collect();
            let values: Vec<Vec<f32>> = (0..count).map(|_| row(1.0)).collect();
            let query = row(0.6);
            let query: &[f32; HEAD] = query[HEAD..].try_into().unwrap();
            let found = Keys::new(&keys, &values, 1)
                .unwrap()
                .look_up(query, &mut Vec::new());
            let fit: Vec<f64> = keys
                .iter()
                .map(|k| {
                    let dot: f32 = k[HEAD..].iter().zip(query).map(|(k, q)| k * q).sum();
                    f64::from(dot).exp()
                })
                .collect();
            let total: f64 = fit.iter().sum();
            for (d, f) in found.iter().enumerate() {
                let want: f64 = fit
                    .iter()
                    .zip(&values)
                    .map(|(s, v)| s / total * f64::from(v[HEAD + d]))
                    .sum();
                assert!((f64::from(*f) - want).abs() < 1e-4, "{count} {d}");
            }
        }
        assert!(Keys::new(&[vec![0.0; 10]], &[vec![0.0; 10]], 0).is_none());
    }

    #[test]
    fn softmax_matches_the_plain_one() {
        let scores: Vec<f32> = (0..37)
            .map(|i| -(i as f32) * 0.73)
            .chain([-500.0])
            .collect();
        let total: f64 = scores.iter().map(|s| f64::from(*s).exp()).sum();
        let mut fast = scores.clone();
        softmax(&mut fast);
        for (f, s) in fast.iter().zip(&scores) {
            let want = f64::from(*s).exp() / total;
            assert!(
                (f64::from(*f) - want).abs() < 2e-6 * want.max(1e-3),
                "{s}: {f} vs {want}"
            );
        }
        softmax(&mut []);
    }

    #[test]
    fn fast_matches_scalar_and_float() {
        let mut seed = 0x1234_5678u32;
        let n = 256;
        let x: Vec<f32> = (0..n)
            .map(|_| (pseudo(&mut seed) % 2000) as f32 / 1000.0 - 1.0)
            .collect();
        let mut q = Vec::new();
        quantize(&x, &mut q);
        let mut q4 = Vec::new();
        let mut q8 = Vec::new();
        for _ in 0..n / 32 {
            q4.extend_from_slice(&0x2c00u16.to_le_bytes());
            q8.extend_from_slice(&0x2c00u16.to_le_bytes());
            for _ in 0..16 {
                q4.push(pseudo(&mut seed) as u8);
            }
            for _ in 0..32 {
                q8.push(pseudo(&mut seed) as u8);
            }
        }
        let exact4 = crate::quant::dot_q4_0(&q4, &x).unwrap();
        let exact8 = crate::quant::dot_row(crate::gguf::DType::Q8_0, &q8, &x).unwrap();
        for (fast, slow, exact) in [
            (dot_q4_0(&q4, &q), scalar_q4_0(&q4, &q), exact4),
            (dot_q8_0(&q8, &q), scalar_q8_0(&q8, &q), exact8),
        ] {
            assert!(
                (fast - slow).abs() < 1e-3 * slow.abs().max(1.0),
                "{fast} vs {slow}"
            );
            assert!(
                (fast - exact).abs() < 0.02 * exact.abs().max(1.0),
                "{fast} vs {exact}"
            );
        }
        let inputs: Vec<&[Q8Block]> = vec![&q, &q, &q];
        let mut many = [0.0f32; 3];
        dot_q4_0_multi(&q4, &inputs, &mut many);
        let single = dot_q4_0(&q4, &q);
        assert!(
            many.iter()
                .all(|m| (m - single).abs() < 1e-3 * single.abs().max(1.0))
        );
    }
}
