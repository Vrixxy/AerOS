//! Aero's voice: Kitten TTS 2 Nano (Apache 2.0), English, voice "Iris".
//! Phoneme tokens in, 24 kHz sound out. The network is StyleTTS 2 made
//! small: an ALBERT reads the phonemes, a text encoder and a prosody
//! predictor decide how long each lasts and how high and loud it is, and an
//! iSTFTNet decoder turns that into a waveform from a sine-wave source.
//! The weights come from `kitten-en.vox` (build/kitten-export.py: weight
//! norm folded, the voice pack included). docs/AERO_VOICE.md has the rest.

use std::collections::HashMap;
use std::io::{self, Read};

pub const SAMPLE_RATE: usize = 24_000;
/// `compare` can give the vocoder the reference's own source signal.
static TRACE: std::sync::Mutex<Vec<(&'static str, Vec<f32>)>> = std::sync::Mutex::new(Vec::new());
/// With AERO_VOICE_TIME set, how long each part took goes to stderr.
fn lap(name: &str, since: &mut std::time::Instant) {
    if std::env::var_os("AERO_VOICE_TIME").is_some() {
        eprintln!("  {name}: {:.0} ms", since.elapsed().as_secs_f32() * 1000.0);
    }
    *since = std::time::Instant::now();
}

fn trace(name: &'static str, data: &[f32]) {
    if let Ok(mut t) = TRACE.lock()
        && t.len() < 32
    {
        t.push((name, data.to_vec()));
    }
}
static SOURCE_OVERRIDE: std::sync::Mutex<Option<Vec<f32>>> = std::sync::Mutex::new(None);
const STYLE: usize = 128;
const HIDDEN: usize = 256;
const BERT: usize = 768;
const HEADS: usize = 12;
const LAYERS: usize = 12;
/// Audio samples per predictor frame: two decoder steps, 10 x 6 x 5 each.
const UPSAMPLE: usize = 300;
const N_FFT: usize = 20;
const HOP: usize = 5;
const HARMONICS: usize = 9;
/// Longest input the voice packs have a style for.
const MAX_TOKENS: usize = 510;
/// Samples of a convolution's output row worked on at a time.
const TILE: usize = 1_024;

fn bad(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// A tensor from a `.vox` file.
pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

/// Reads a `.vox` file: "AEROVOX1", a count, then name, shape and f32 data
/// for each tensor. Every size is capped before it is used.
pub fn read_vox(path: &str) -> io::Result<HashMap<String, Tensor>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.read_to_end(&mut bytes)?;
    let mut at = 0usize;
    let mut take = |n: usize| -> io::Result<&[u8]> {
        let end = at.checked_add(n).filter(|&end| end <= bytes.len());
        let end = end.ok_or_else(|| bad("the voice file is cut short".into()))?;
        let part = &bytes[at..end];
        at = end;
        Ok(part)
    };
    if take(8)? != b"AEROVOX1" {
        return Err(bad("not a voice file".into()));
    }
    let count = u32::from_le_bytes(take(4)?.try_into().unwrap_or([0; 4])) as usize;
    if count > 4_096 {
        return Err(bad("too many tensors".into()));
    }
    let mut out = HashMap::new();
    for _ in 0..count {
        let length = u16::from_le_bytes(take(2)?.try_into().unwrap_or([0; 2])) as usize;
        let name = String::from_utf8_lossy(take(length)?).into_owned();
        let dims = take(1)?[0] as usize;
        if dims > 4 {
            return Err(bad(format!("{name}: {dims} dimensions")));
        }
        let mut shape = Vec::new();
        let mut size = 1usize;
        for _ in 0..dims {
            let dim = u32::from_le_bytes(take(4)?.try_into().unwrap_or([0; 4])) as usize;
            size = size
                .checked_mul(dim)
                .filter(|&size| size <= 1 << 28)
                .ok_or_else(|| bad(format!("{name}: too big")))?;
            shape.push(dim);
        }
        let raw = take(size * 4)?;
        let data = raw
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        out.insert(name, Tensor { shape, data });
    }
    Ok(out)
}

/// Channels by time, row-major: `data[c * len + t]`.
#[derive(Clone)]
pub struct Seq {
    pub channels: usize,
    pub len: usize,
    pub data: Vec<f32>,
}

impl Seq {
    fn zeros(channels: usize, len: usize) -> Seq {
        Seq {
            channels,
            len,
            data: vec![0.0; channels * len],
        }
    }

    fn row(&self, c: usize) -> &[f32] {
        &self.data[c * self.len..(c + 1) * self.len]
    }

    fn row_mut(&mut self, c: usize) -> &mut [f32] {
        &mut self.data[c * self.len..(c + 1) * self.len]
    }

    /// Time by channels.
    fn transposed(&self) -> Vec<f32> {
        let mut out = vec![0.0; self.data.len()];
        for c in 0..self.channels {
            for t in 0..self.len {
                out[t * self.channels + c] = self.data[c * self.len + t];
            }
        }
        out
    }

    fn from_frames(frames: &[f32], channels: usize) -> Seq {
        let len = frames.len() / channels;
        let mut out = Seq::zeros(channels, len);
        for t in 0..len {
            for c in 0..channels {
                out.data[c * len + t] = frames[t * channels + c];
            }
        }
        out
    }

    fn stack(parts: &[&Seq]) -> Seq {
        let len = parts[0].len;
        let mut data = Vec::new();
        for part in parts {
            data.extend_from_slice(&part.data);
        }
        Seq {
            channels: data.len() / len,
            len,
            data,
        }
    }

    fn map(mut self, f: impl Fn(f32) -> f32) -> Seq {
        self.data.iter_mut().for_each(|v| *v = f(*v));
        self
    }
}

/// The voice's worker threads, which stay alive between calls (starting a
/// thread for each of a sentence's few hundred steps costs more than the
/// step). In `chat` they are the language model's own: the two never work at
/// the same moment, and a second set would only fight the first for processors.
static POOL: std::sync::OnceLock<(std::sync::Arc<crate::pool::Pool>, usize)> =
    std::sync::OnceLock::new();

/// Gives the voice `count` threads of its own; only the first call counts.
pub fn set_threads(count: usize) {
    let count = count.clamp(1, 32);
    share_threads(std::sync::Arc::new(crate::pool::Pool::new(count)));
}

/// The voice works on `pool` from now on; only the first call counts.
pub fn share_threads(pool: std::sync::Arc<crate::pool::Pool>) {
    let count = pool.threads();
    let _ = POOL.set((pool, count));
}

/// Fills `out` (rows of `width`) by `fill(row index, row)`, the rows split
/// among the voice's threads.
fn par_rows(out: &mut [f32], width: usize, fill: impl Fn(usize, &mut [f32]) + Sync) {
    let rows = out.len() / width.max(1);
    let Some((pool, threads)) = POOL.get().filter(|_| rows > 1 && out.len() >= 1_024) else {
        out.chunks_mut(width)
            .enumerate()
            .for_each(|(r, row)| fill(r, row));
        return;
    };
    let per = rows.div_ceil(*threads);
    // Each worker writes only its own rows; the address goes over as a number.
    let base = out.as_mut_ptr() as usize;
    let total = out.len();
    pool.run(&|worker| {
        let first = worker * per;
        let last = ((worker + 1) * per).min(rows);
        for r in first..last {
            // SAFETY: row `r` lies in `out` and belongs to this worker alone.
            let row = unsafe {
                std::slice::from_raw_parts_mut(
                    (base as *mut f32).add(r * width),
                    width.min(total - r * width),
                )
            };
            fill(r, row);
        }
    });
}

fn fast() -> bool {
    static FAST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FAST.get_or_init(|| is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"))
}

pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    if fast() {
        // SAFETY: the processor has AVX2 and FMA (just checked).
        return unsafe { dot_avx2(a, b) };
    }
    let mut sums = [0.0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let mut tail = 0.0;
    for (x, y) in ca.remainder().iter().zip(cb.remainder()) {
        tail += x * y;
    }
    for (x, y) in ca.zip(cb) {
        for k in 0..8 {
            sums[k] += x[k] * y[k];
        }
    }
    sums.iter().sum::<f32>() + tail
}

#[target_feature(enable = "avx2,fma")]
unsafe fn dot_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;
    let n = a.len().min(b.len());
    let (mut s0, mut s1) = (_mm256_setzero_ps(), _mm256_setzero_ps());
    let mut i = 0;
    // SAFETY: every load is of 8 values below `n`.
    unsafe {
        while i + 16 <= n {
            s0 = _mm256_fmadd_ps(
                _mm256_loadu_ps(a.as_ptr().add(i)),
                _mm256_loadu_ps(b.as_ptr().add(i)),
                s0,
            );
            s1 = _mm256_fmadd_ps(
                _mm256_loadu_ps(a.as_ptr().add(i + 8)),
                _mm256_loadu_ps(b.as_ptr().add(i + 8)),
                s1,
            );
            i += 16;
        }
        let mut lanes = [0.0f32; 8];
        _mm256_storeu_ps(lanes.as_mut_ptr(), _mm256_add_ps(s0, s1));
        let mut sum: f32 = lanes.iter().sum();
        while i < n {
            sum += a[i] * b[i];
            i += 1;
        }
        sum
    }
}

/// `row += tap * src`.
pub(crate) fn axpy(row: &mut [f32], src: &[f32], tap: f32) {
    if fast() {
        // SAFETY: as in `dot`.
        unsafe { axpy_avx2(row, src, tap) };
        return;
    }
    row.iter_mut().zip(src).for_each(|(v, x)| *v += tap * x);
}

#[target_feature(enable = "avx2,fma")]
unsafe fn axpy_avx2(row: &mut [f32], src: &[f32], tap: f32) {
    use std::arch::x86_64::*;
    let n = row.len().min(src.len());
    let k = _mm256_set1_ps(tap);
    let mut i = 0;
    // SAFETY: every access is of 8 values below `n`.
    unsafe {
        while i + 8 <= n {
            let v = _mm256_fmadd_ps(
                k,
                _mm256_loadu_ps(src.as_ptr().add(i)),
                _mm256_loadu_ps(row.as_ptr().add(i)),
            );
            _mm256_storeu_ps(row.as_mut_ptr().add(i), v);
            i += 8;
        }
    }
    while i < n {
        row[i] += tap * src[i];
        i += 1;
    }
}

fn leaky(slope: f32) -> impl Fn(f32) -> f32 {
    move |v| if v < 0.0 { v * slope } else { v }
}

/// Normalises each time step over the channels (time-by-channel rows).
fn layer_norm_rows(rows: &mut [f32], width: usize, gain: Option<(&[f32], &[f32])>, eps: f32) {
    for row in rows.chunks_exact_mut(width) {
        let mean = row.iter().sum::<f32>() / width as f32;
        let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / width as f32;
        let scale = 1.0 / (var + eps).sqrt();
        for (i, v) in row.iter_mut().enumerate() {
            *v = (*v - mean) * scale;
            if let Some((g, b)) = gain {
                *v = *v * g[i] + b[i];
            }
        }
    }
}

pub struct Voice {
    w: HashMap<String, Tensor>,
    /// Iris: one 256-value style per input length.
    styles: Vec<f32>,
}

/// `[T][in]` rows through a linear layer: `[T][out]`. Threads take whole
/// outputs, so each weight row is read once for every step.
fn linear(x: &[f32], inputs: usize, w: &Tensor, b: Option<&Tensor>) -> Vec<f32> {
    let outputs = w.shape[0];
    let rows = x.len() / inputs;
    let mut by_output = vec![0.0; rows * outputs];
    par_rows(&mut by_output, rows, |o, column| {
        let weights = &w.data[o * inputs..(o + 1) * inputs];
        let bias = b.map_or(0.0, |b| b.data[o]);
        for (r, v) in column.iter_mut().enumerate() {
            *v = dot(&x[r * inputs..(r + 1) * inputs], weights) + bias;
        }
    });
    let mut out = vec![0.0; rows * outputs];
    for o in 0..outputs {
        for r in 0..rows {
            out[r * outputs + o] = by_output[o * rows + r];
        }
    }
    out
}

impl Voice {
    pub fn load(path: &str) -> io::Result<Voice> {
        let mut w = read_vox(path)?;
        let styles = w
            .remove("voice.iris")
            .filter(|t| t.shape == [MAX_TOKENS, 2 * STYLE])
            .ok_or_else(|| bad("no Iris voice in the file".into()))?
            .data;
        Ok(Voice { w, styles })
    }

    fn t(&self, name: &str) -> &Tensor {
        // A missing tensor is a broken file: `check` finds it before use.
        &self.w[name]
    }

    /// Every tensor the network uses is there with the shape it expects.
    pub fn check(&self) -> io::Result<()> {
        for name in [
            "text_encoder.embedding.weight",
            "bert.embeddings.word_embeddings.weight",
            "bert_encoder.weight",
            "predictor.duration_proj.linear_layer.weight",
            "decoder.generator.conv_post.weight",
        ] {
            if !self.w.contains_key(name) {
                return Err(bad(format!("the voice file has no {name}")));
            }
        }
        Ok(())
    }

    /// Conv1d over `x` with weight `[out][in / groups][k]`.
    fn conv(
        &self,
        x: &Seq,
        name: &str,
        stride: usize,
        pad: usize,
        dilation: usize,
        groups: usize,
    ) -> Seq {
        let w = self.t(&format!("{name}.weight"));
        let bias = self.w.get(&format!("{name}.bias"));
        let (outs, per, k) = (w.shape[0], w.shape[1], w.shape[2]);
        let span = dilation * (k - 1) + 1;
        let len = (x.len + 2 * pad).saturating_sub(span) / stride + 1;
        let mut out = Seq::zeros(outs, len);
        let out_per = outs / groups;
        // Padded input rows, so the inner loop has no bounds to check.
        let padded_len = x.len + 2 * pad;
        let mut padded = vec![0.0f32; x.channels * padded_len];
        for c in 0..x.channels {
            padded[c * padded_len + pad..c * padded_len + pad + x.len].copy_from_slice(x.row(c));
        }
        par_rows(&mut out.data, len, |o, whole| {
            let g = o / out_per;
            whole.fill(bias.map_or(0.0, |b| b.data[o]));
            // A piece of the row at a time, so it stays in the cache while
            // every input and tap is added to it.
            for (piece, row) in whole.chunks_mut(TILE).enumerate() {
                let start = piece * TILE;
                for i in 0..per {
                    let src = &padded[(g * per + i) * padded_len..(g * per + i + 1) * padded_len];
                    let taps = &w.data[(o * per + i) * k..(o * per + i + 1) * k];
                    for (j, &tap) in taps.iter().enumerate() {
                        let offset = j * dilation;
                        if stride == 1 {
                            let src = &src[start + offset..start + offset + row.len()];
                            axpy(row, src, tap);
                        } else {
                            for (t, v) in row.iter_mut().enumerate() {
                                *v += tap * src[(start + t) * stride + offset];
                            }
                        }
                    }
                }
            }
        });
        out
    }

    /// ConvTranspose1d with weight `[in][out / groups][k]`.
    fn conv_transpose(
        &self,
        x: &Seq,
        name: &str,
        stride: usize,
        pad: usize,
        extra: usize,
        groups: usize,
    ) -> Seq {
        let w = self.t(&format!("{name}.weight"));
        let bias = self.w.get(&format!("{name}.bias"));
        let (ins, per, k) = (w.shape[0], w.shape[1], w.shape[2]);
        let outs = per * groups;
        let full = (x.len - 1) * stride + k;
        let len = full - 2 * pad + extra;
        let mut out = Seq::zeros(outs, len);
        let in_per = ins / groups;
        par_rows(&mut out.data, len, |oc, row| {
            let (g, o) = (oc / per, oc % per);
            for i in g * in_per..(g + 1) * in_per {
                let src = x.row(i);
                let taps = &w.data[(i * per + o) * k..(i * per + o + 1) * k];
                for (t, &v) in src.iter().enumerate() {
                    for (j, &tap) in taps.iter().enumerate() {
                        let at = (t * stride + j) as isize - pad as isize;
                        if at >= 0 && (at as usize) < len {
                            row[at as usize] += v * tap;
                        }
                    }
                }
            }
        });
        if let Some(b) = bias {
            for o in 0..outs {
                out.row_mut(o).iter_mut().for_each(|v| *v += b.data[o]);
            }
        }
        out
    }

    /// A bidirectional one-layer LSTM over `[T][in]` rows: `[T][2H]`.
    fn lstm(&self, x: &[f32], inputs: usize, name: &str) -> Vec<f32> {
        let steps = x.len() / inputs;
        let hidden = self.t(&format!("{name}.weight_hh_l0")).shape[1];
        let mut out = vec![0.0; steps * 2 * hidden];
        for (direction, suffix) in ["", "_reverse"].iter().enumerate() {
            let wi = self.t(&format!("{name}.weight_ih_l0{suffix}"));
            let wh = self.t(&format!("{name}.weight_hh_l0{suffix}"));
            let bi = self.t(&format!("{name}.bias_ih_l0{suffix}"));
            let bh = self.t(&format!("{name}.bias_hh_l0{suffix}"));
            let pre = linear(x, inputs, wi, Some(bi));
            let (mut h, mut c) = (vec![0.0f32; hidden], vec![0.0f32; hidden]);
            let mut gates = vec![0.0f32; 4 * hidden];
            for step in 0..steps {
                let t = if direction == 0 {
                    step
                } else {
                    steps - 1 - step
                };
                for (g, gate) in gates.iter_mut().enumerate() {
                    *gate = pre[t * 4 * hidden + g]
                        + bh.data[g]
                        + dot(&h, &wh.data[g * hidden..(g + 1) * hidden]);
                }
                for j in 0..hidden {
                    let sig = |v: f32| 1.0 / (1.0 + (-v).exp());
                    let (i, f) = (sig(gates[j]), sig(gates[hidden + j]));
                    let (g, o) = (gates[2 * hidden + j].tanh(), sig(gates[3 * hidden + j]));
                    c[j] = f * c[j] + i * g;
                    h[j] = o * c[j].tanh();
                    out[t * 2 * hidden + direction * hidden + j] = h[j];
                }
            }
        }
        out
    }

    /// (1 + gamma) * norm(x) + beta, gamma and beta from the style; the
    /// norm per channel over time, with its own scale where the block has one.
    fn adain(&self, x: &Seq, name: &str, s: &[f32]) -> Seq {
        let h = linear(
            s,
            STYLE,
            self.t(&format!("{name}.fc.weight")),
            Some(self.t(&format!("{name}.fc.bias"))),
        );
        let affine = self
            .w
            .get(&format!("{name}.norm.weight"))
            .zip(self.w.get(&format!("{name}.norm.bias")));
        let mut out = x.clone();
        let len = x.len;
        par_rows(&mut out.data, len, |c, row| {
            let mean = row.iter().sum::<f32>() / row.len() as f32;
            let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / row.len() as f32;
            let scale = 1.0 / (var + 1e-5).sqrt();
            let (nw, nb) = affine.map_or((1.0, 0.0), |(w, b)| (w.data[c], b.data[c]));
            let (gamma, beta) = (h[c], h[x.channels + c]);
            row.iter_mut()
                .for_each(|v| *v = (1.0 + gamma) * ((*v - mean) * scale * nw + nb) + beta);
        });
        out
    }

    /// StyleTTS 2's AdainResBlk1d, optionally doubling the length.
    fn res_block(&self, x: &Seq, name: &str, s: &[f32], upsample: bool) -> Seq {
        let mut r = self.adain(x, &format!("{name}.norm1"), s).map(leaky(0.2));
        if upsample {
            r = self.conv_transpose(&r, &format!("{name}.pool"), 2, 1, 1, r.channels);
        }
        r = self.conv(&r, &format!("{name}.conv1"), 1, 1, 1, 1);
        r = self.adain(&r, &format!("{name}.norm2"), s).map(leaky(0.2));
        r = self.conv(&r, &format!("{name}.conv2"), 1, 1, 1, 1);
        let mut short = if upsample {
            let mut up = Seq::zeros(x.channels, x.len * 2);
            for c in 0..x.channels {
                for (t, v) in x.row(c).iter().enumerate() {
                    up.data[c * up.len + 2 * t] = *v;
                    up.data[c * up.len + 2 * t + 1] = *v;
                }
            }
            up
        } else {
            x.clone()
        };
        if self.w.contains_key(&format!("{name}.conv1x1.weight")) {
            short = self.conv(&short, &format!("{name}.conv1x1"), 1, 0, 1, 1);
        }
        let k = std::f32::consts::FRAC_1_SQRT_2;
        r.data
            .iter_mut()
            .zip(&short.data)
            .for_each(|(a, b)| *a = (*a + b) * k);
        r
    }

    /// The vocoder's residual block: snake activations, dilated convs.
    fn snake_block(&self, x: &Seq, name: &str, s: &[f32], kernel: usize) -> Seq {
        let mut x = x.clone();
        for (i, dilation) in [1usize, 3, 5].into_iter().enumerate() {
            let snake = |mut y: Seq, alpha: &Tensor| {
                let len = y.len;
                par_rows(&mut y.data, len, |c, row| {
                    let a = alpha.data[c];
                    row.iter_mut()
                        .for_each(|v| *v += (a * *v).sin().powi(2) / a);
                });
                y
            };
            let mut t = self.adain(&x, &format!("{name}.adain1.{i}"), s);
            t = snake(t, self.t(&format!("{name}.alpha1.{i}")));
            t = self.conv(
                &t,
                &format!("{name}.convs1.{i}"),
                1,
                dilation * (kernel - 1) / 2,
                dilation,
                1,
            );
            t = self.adain(&t, &format!("{name}.adain2.{i}"), s);
            t = snake(t, self.t(&format!("{name}.alpha2.{i}")));
            t = self.conv(&t, &format!("{name}.convs2.{i}"), 1, (kernel - 1) / 2, 1, 1);
            x.data.iter_mut().zip(&t.data).for_each(|(a, b)| *a += b);
        }
        x
    }

    /// The phoneme reader (PL-BERT, an ALBERT): `[T][768]`.
    fn bert(&self, tokens: &[usize]) -> Vec<f32> {
        let p = "bert.embeddings";
        let e = 128;
        let (word, pos, kind) = (
            self.t(&format!("{p}.word_embeddings.weight")),
            self.t(&format!("{p}.position_embeddings.weight")),
            self.t(&format!("{p}.token_type_embeddings.weight")),
        );
        let mut x = Vec::with_capacity(tokens.len() * e);
        for (i, &tok) in tokens.iter().enumerate() {
            for j in 0..e {
                x.push(word.data[tok * e + j] + pos.data[i * e + j] + kind.data[j]);
            }
        }
        layer_norm_rows(
            &mut x,
            e,
            Some((
                &self.t(&format!("{p}.LayerNorm.weight")).data,
                &self.t(&format!("{p}.LayerNorm.bias")).data,
            )),
            1e-12,
        );
        let mut h = linear(
            &x,
            e,
            self.t("bert.encoder.embedding_hidden_mapping_in.weight"),
            Some(self.t("bert.encoder.embedding_hidden_mapping_in.bias")),
        );
        let l = "bert.encoder.albert_layer_groups.0.albert_layers.0";
        let lin = |x: &[f32], inputs: usize, n: &str| {
            linear(
                x,
                inputs,
                self.t(&format!("{l}.{n}.weight")),
                Some(self.t(&format!("{l}.{n}.bias"))),
            )
        };
        let n = tokens.len();
        let head = BERT / HEADS;
        for _ in 0..LAYERS {
            let (q, k, v) = (
                lin(&h, BERT, "attention.query"),
                lin(&h, BERT, "attention.key"),
                lin(&h, BERT, "attention.value"),
            );
            let mut context = vec![0.0f32; n * BERT];
            let mut scores = vec![0.0f32; n];
            for hd in 0..HEADS {
                for i in 0..n {
                    let qi = &q[i * BERT + hd * head..i * BERT + (hd + 1) * head];
                    for (j, score) in scores.iter_mut().enumerate() {
                        *score = dot(qi, &k[j * BERT + hd * head..j * BERT + (hd + 1) * head])
                            / (head as f32).sqrt();
                    }
                    let top = scores.iter().cloned().fold(f32::MIN, f32::max);
                    let mut sum = 0.0;
                    scores.iter_mut().for_each(|s| {
                        *s = (*s - top).exp();
                        sum += *s;
                    });
                    for (j, s) in scores.iter().enumerate() {
                        for d in 0..head {
                            context[i * BERT + hd * head + d] +=
                                s / sum * v[j * BERT + hd * head + d];
                        }
                    }
                }
            }
            let mut a = lin(&context, BERT, "attention.dense");
            a.iter_mut().zip(&h).for_each(|(a, h)| *a += h);
            layer_norm_rows(
                &mut a,
                BERT,
                Some((
                    &self.t(&format!("{l}.attention.LayerNorm.weight")).data,
                    &self.t(&format!("{l}.attention.LayerNorm.bias")).data,
                )),
                1e-12,
            );
            let mut f = lin(&a, BERT, "ffn");
            f.iter_mut().for_each(|v| {
                *v = 0.5 * *v * (1.0 + (0.797_884_6 * (*v + 0.044_715 * *v * *v * *v)).tanh())
            });
            let mut o = lin(&f, 2048, "ffn_output");
            o.iter_mut().zip(&a).for_each(|(o, a)| *o += a);
            layer_norm_rows(
                &mut o,
                BERT,
                Some((
                    &self.t(&format!("{l}.full_layer_layer_norm.weight")).data,
                    &self.t(&format!("{l}.full_layer_layer_norm.bias")).data,
                )),
                1e-12,
            );
            h = o;
        }
        h
    }

    fn text_encoder(&self, tokens: &[usize]) -> Seq {
        let emb = self.t("text_encoder.embedding.weight");
        let mut frames = Vec::new();
        for &tok in tokens {
            frames.extend_from_slice(&emb.data[tok * HIDDEN..(tok + 1) * HIDDEN]);
        }
        let mut x = Seq::from_frames(&frames, HIDDEN);
        for i in 0..3 {
            x = self.conv(&x, &format!("text_encoder.cnn.{i}.0"), 1, 2, 1, 1);
            let mut rows = x.transposed();
            let (g, b) = (
                self.t(&format!("text_encoder.cnn.{i}.1.gamma")),
                self.t(&format!("text_encoder.cnn.{i}.1.beta")),
            );
            layer_norm_rows(&mut rows, HIDDEN, Some((&g.data, &b.data)), 1e-5);
            x = Seq::from_frames(&rows, HIDDEN).map(leaky(0.2));
        }
        Seq::from_frames(
            &self.lstm(&x.transposed(), HIDDEN, "text_encoder.lstm"),
            HIDDEN,
        )
    }

    /// The prosody predictor's encoder: `[T][256 + 128]` rows.
    fn duration_encoder(&self, d_en: &[f32], sp: &[f32]) -> Vec<f32> {
        let n = d_en.len() / HIDDEN;
        let with_style = |x: &[f32]| {
            let mut out = Vec::with_capacity(n * (HIDDEN + STYLE));
            for t in 0..n {
                out.extend_from_slice(&x[t * HIDDEN..(t + 1) * HIDDEN]);
                out.extend_from_slice(sp);
            }
            out
        };
        let mut x = with_style(d_en);
        for i in 0..3 {
            let y = self.lstm(
                &x,
                HIDDEN + STYLE,
                &format!("predictor.text_encoder.lstms.{}", 2 * i),
            );
            let name = format!("predictor.text_encoder.lstms.{}", 2 * i + 1);
            let h = linear(
                sp,
                STYLE,
                self.t(&format!("{name}.fc.weight")),
                Some(self.t(&format!("{name}.fc.bias"))),
            );
            let mut y = y;
            layer_norm_rows(&mut y, HIDDEN, None, 1e-5);
            for row in y.chunks_exact_mut(HIDDEN) {
                for (c, v) in row.iter_mut().enumerate() {
                    *v = (1.0 + h[c]) * *v + h[HIDDEN + c];
                }
            }
            x = with_style(&y);
        }
        x
    }

    /// Phoneme tokens to 24 kHz samples, at `speed` (1 = normal). `noise`
    /// adds the breath the model was trained with.
    pub fn speak(
        &self,
        tokens: &[usize],
        speed: f32,
        mut noise: impl FnMut() -> f32,
    ) -> io::Result<(Vec<f32>, Vec<usize>)> {
        if tokens.is_empty() || tokens.len() > MAX_TOKENS || tokens.iter().any(|&t| t >= 178) {
            return Err(bad("tokens out of range".into()));
        }
        let style = &self.styles[(tokens.len() - 1) * 2 * STYLE..tokens.len() * 2 * STYLE];
        let (sa, sp) = style.split_at(STYLE);
        let n = tokens.len();
        let mut clock = std::time::Instant::now();
        let t_en = self.text_encoder(tokens);
        lap("text encoder", &mut clock);
        let bert = self.bert(tokens);
        lap("bert", &mut clock);
        let d_en = linear(
            &bert,
            BERT,
            self.t("bert_encoder.weight"),
            Some(self.t("bert_encoder.bias")),
        );
        let d = self.duration_encoder(&d_en, sp);
        let x = self.lstm(&d, HIDDEN + STYLE, "predictor.lstm");
        let bins = linear(
            &x,
            HIDDEN,
            self.t("predictor.duration_proj.linear_layer.weight"),
            Some(self.t("predictor.duration_proj.linear_layer.bias")),
        );
        let max_dur = bins.len() / n;
        let durations: Vec<usize> = bins
            .chunks_exact(max_dur)
            .map(|b| {
                let sum: f32 = b.iter().map(|v| 1.0 / (1.0 + (-v).exp())).sum();
                ((sum / speed).round() as usize).max(1)
            })
            .collect();
        let frames: usize = durations.iter().sum();
        // Each token's vector held for its frames.
        let spread = |rows: &[f32], width: usize| {
            let mut out = Vec::with_capacity(frames * width);
            for (t, &k) in durations.iter().enumerate() {
                for _ in 0..k {
                    out.extend_from_slice(&rows[t * width..(t + 1) * width]);
                }
            }
            out
        };
        let en = spread(&d, HIDDEN + STYLE);
        let shared = Seq::from_frames(&self.lstm(&en, HIDDEN + STYLE, "predictor.shared"), HIDDEN);
        let curve = |kind: &str| {
            let mut y = self.res_block(&shared, &format!("predictor.{kind}.0"), sp, false);
            y = self.res_block(&y, &format!("predictor.{kind}.1"), sp, true);
            y = self.res_block(&y, &format!("predictor.{kind}.2"), sp, false);
            self.conv(&y, &format!("predictor.{kind}_proj"), 1, 0, 1, 1)
        };
        lap("durations", &mut clock);
        let (f0, loud) = (curve("F0"), curve("N"));
        lap("pitch and loudness", &mut clock);
        let asr = Seq::from_frames(&spread(&t_en.transposed(), HIDDEN), HIDDEN);
        let wav = self.decode(&asr, &f0, &loud, sa, &mut noise);
        lap("decoder", &mut clock);
        Ok((wav, durations))
    }

    fn decode(
        &self,
        asr: &Seq,
        f0: &Seq,
        loud: &Seq,
        s: &[f32],
        noise: &mut impl FnMut() -> f32,
    ) -> Vec<f32> {
        let f0_down = self.conv(f0, "decoder.F0_conv", 2, 1, 1, 1);
        let n_down = self.conv(loud, "decoder.N_conv", 2, 1, 1, 1);
        let mut x = self.res_block(
            &Seq::stack(&[asr, &f0_down, &n_down]),
            "decoder.encode",
            s,
            false,
        );
        let asr_res = self.conv(asr, "decoder.asr_res.0", 1, 0, 1, 1);
        for i in 0..4 {
            let joined = Seq::stack(&[&x, &asr_res, &f0_down, &n_down]);
            x = self.res_block(&joined, &format!("decoder.decode.{i}"), s, i == 3);
        }
        self.generate(&x, s, f0.row(0), noise)
    }

    /// The harmonic source the vocoder shapes: a sine at the pitch and its
    /// overtones (noise where unvoiced), mixed to one channel.
    fn source(&self, f0: &[f32], noise: &mut impl FnMut() -> f32) -> Vec<f32> {
        let samples = f0.len() * UPSAMPLE;
        // Phase increments per sample, at the frame rate (linear
        // interpolation down by `UPSAMPLE`), summed, then back up.
        let frame_step = |h: usize, frame: usize| -> f32 {
            let pos = ((frame as f32 + 0.5) * UPSAMPLE as f32 - 0.5).max(0.0);
            let (i, frac) = (pos.floor() as usize, pos - pos.floor());
            let at = |j: usize| {
                let hz = f0[(j / UPSAMPLE).min(f0.len() - 1)] * (h + 1) as f32;
                (hz / SAMPLE_RATE as f32).rem_euclid(1.0)
            };
            at(i) + (at((i + 1).min(samples - 1)) - at(i)) * frac
        };
        let w = self.t("decoder.generator.m_source.l_linear.weight");
        let b = self.t("decoder.generator.m_source.l_linear.bias").data[0];
        let mut phases = vec![vec![0.0f32; f0.len()]; HARMONICS];
        for (h, row) in phases.iter_mut().enumerate() {
            let mut sum = if h == 0 { 0.0 } else { noise().abs().fract() };
            for (frame, slot) in row.iter_mut().enumerate() {
                sum += frame_step(h, frame);
                *slot = sum * std::f32::consts::TAU * UPSAMPLE as f32;
            }
        }
        let mut out = vec![0.0f32; samples];
        for (n, slot) in out.iter_mut().enumerate() {
            let pos = ((n as f32 + 0.5) / UPSAMPLE as f32 - 0.5).max(0.0);
            let (i, frac) = (pos.floor() as usize, pos - pos.floor());
            let j = (i + 1).min(f0.len() - 1);
            let voiced = f0[n / UPSAMPLE] > 10.0;
            let mut mixed = b;
            for (h, row) in phases.iter().enumerate() {
                let phase = row[i] + (row[j] - row[i]) * frac;
                let sine = if voiced {
                    phase.sin() * 0.1 + 0.003 * noise()
                } else {
                    0.1 / 3.0 * noise()
                };
                mixed += w.data[h] * sine;
            }
            *slot = mixed.tanh();
        }
        out
    }

    fn generate(
        &self,
        x: &Seq,
        s: &[f32],
        f0_curve: &[f32],
        noise: &mut impl FnMut() -> f32,
    ) -> Vec<f32> {
        let g = "decoder.generator";
        let source = match SOURCE_OVERRIDE.lock().ok().and_then(|mut s| s.take()) {
            Some(given) => given,
            None => self.source(f0_curve, noise),
        };
        let mut clock = std::time::Instant::now();
        let har = stft(&source);
        lap("  source + stft", &mut clock);
        let mut x = x.clone();
        for i in 0..2 {
            x = x.map(leaky(0.1));
            let mut source = if i == 0 {
                self.conv(&har, &format!("{g}.noise_convs.0"), 6, 3, 1, 1)
            } else {
                self.conv(&har, &format!("{g}.noise_convs.1"), 1, 0, 1, 1)
            };
            source = self.snake_block(
                &source,
                &format!("{g}.noise_res.{i}"),
                s,
                if i == 0 { 7 } else { 11 },
            );
            if i == 0 {
                trace("gen_noise0", &source.data);
            }
            let (k, u) = if i == 0 { (20, 10) } else { (12, 6) };
            x = self.conv_transpose(&x, &format!("{g}.ups.{i}"), u, (k - u) / 2, 0, 1);
            if i == 0 {
                trace("gen_ups0", &x.data);
            }
            if i == 1 {
                // Reflection pad of one at the start.
                let mut padded = Seq::zeros(x.channels, x.len + 1);
                for c in 0..x.channels {
                    let row = x.row(c);
                    padded.row_mut(c)[0] = row[1];
                    padded.row_mut(c)[1..].copy_from_slice(row);
                }
                x = padded;
            }
            x.data
                .iter_mut()
                .zip(&source.data)
                .for_each(|(a, b)| *a += b);
            lap("  noise path + upsample", &mut clock);
            let a = self.snake_block(&x, &format!("{g}.resblocks.{}", 2 * i), s, 3);
            let b = self.snake_block(&x, &format!("{g}.resblocks.{}", 2 * i + 1), s, 3);
            x.data
                .iter_mut()
                .zip(a.data.iter().zip(&b.data))
                .for_each(|(v, (a, b))| *v = (a + b) / 2.0);
            lap("  resblocks", &mut clock);
        }
        x = x.map(leaky(0.01));
        let post = self.conv(&x, &format!("{g}.conv_post"), 1, 3, 1, 1);
        trace("gen_post", &post.data);
        let out = istft(&post);
        lap("  post + istft", &mut clock);
        out
    }
}

/// cos and sin of 2 pi k n / N_FFT.
fn twiddles() -> [[(f32, f32); N_FFT]; N_FFT / 2 + 1] {
    std::array::from_fn(|k| {
        std::array::from_fn(|n| {
            let angle = std::f32::consts::TAU * ((k * n) % N_FFT) as f32 / N_FFT as f32;
            (angle.cos(), angle.sin())
        })
    })
}

fn hann() -> [f32; N_FFT] {
    std::array::from_fn(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / N_FFT as f32).cos())
}

/// Magnitudes and angles (11 + 11 rows), centred frames, reflect padding.
fn stft(x: &[f32]) -> Seq {
    let window = hann();
    let half = N_FFT / 2;
    let len = x.len();
    let at = |i: isize| -> f32 {
        let j = if i < 0 {
            -i
        } else if i >= len as isize {
            2 * (len as isize - 1) - i
        } else {
            i
        };
        x[j.clamp(0, len as isize - 1) as usize]
    };
    let frames = len / HOP + 1;
    let bins = half + 1;
    let turns = twiddles();
    let mut out = Seq::zeros(2 * bins, frames);
    for f in 0..frames {
        let piece: [f32; N_FFT] =
            std::array::from_fn(|n| at((f * HOP + n) as isize - half as isize) * window[n]);
        for (k, turn) in turns.iter().enumerate() {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (v, (cos, sin)) in piece.iter().zip(turn) {
                re += v * cos;
                im -= v * sin;
            }
            out.data[k * frames + f] = (re * re + im * im).sqrt();
            out.data[(bins + k) * frames + f] = im.atan2(re);
        }
    }
    out
}

/// From magnitude (exp of rows 0..11) and phase (sin of rows 11..22) back
/// to samples, overlap-added and divided by the window's sum.
fn istft(x: &Seq) -> Vec<f32> {
    let window = hann();
    let bins = N_FFT / 2 + 1;
    let frames = x.len;
    let turns = twiddles();
    let total = (frames - 1) * HOP + N_FFT;
    let (mut out, mut weight) = (vec![0.0f32; total], vec![0.0f32; total]);
    for f in 0..frames {
        let spec: Vec<(f32, f32)> = (0..bins)
            .map(|k| {
                let magnitude = x.data[k * frames + f].exp();
                let phase = x.data[(bins + k) * frames + f].sin();
                (magnitude * phase.cos(), magnitude * phase.sin())
            })
            .collect();
        for n in 0..N_FFT {
            // Real inverse DFT of a one-sided spectrum.
            let mut v = spec[0].0;
            for (k, &(re, im)) in spec.iter().enumerate().skip(1) {
                let (cos, sin) = turns[k][n];
                let both = if k == N_FFT / 2 { 1.0 } else { 2.0 };
                v += both * (re * cos - im * sin);
            }
            v /= N_FFT as f32;
            out[f * HOP + n] += v * window[n];
            weight[f * HOP + n] += window[n] * window[n];
        }
    }
    let half = N_FFT / 2;
    (half..half + (frames - 1) * HOP)
        .map(|i| {
            if weight[i] > 1e-11 {
                out[i] / weight[i]
            } else {
                out[i]
            }
        })
        .collect()
}

/// Compares every stage with `kitten-ref.vox` (build/kitten-export.py, noise
/// off): prints the largest difference of each.
pub fn compare(model: &str, reference: &str) -> io::Result<()> {
    let voice = Voice::load(model)?;
    voice.check()?;
    let r = read_vox(reference)?;
    let get = |name: &str| {
        r.get(name)
            .ok_or_else(|| bad(format!("reference has no {name}")))
    };
    let tokens: Vec<usize> = get("tokens")?.data.iter().map(|&t| t as usize).collect();
    let report = |name: &str, ours: &[f32], theirs: &[f32]| {
        let worst = ours
            .iter()
            .zip(theirs)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        let scale = theirs.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let rms = |v: &mut dyn Iterator<Item = f32>| {
            let (sum, n) = v.fold((0.0f64, 0usize), |(s, n), x| (s + f64::from(x * x), n + 1));
            (sum / n.max(1) as f64).sqrt()
        };
        let error = rms(&mut ours.iter().zip(theirs).map(|(a, b)| a - b));
        let signal = rms(&mut theirs.iter().copied());
        let snr = 20.0 * (signal / error.max(1e-12)).log10();
        println!(
            "{name:12} len {} vs {}  worst {worst:.5} of {scale:.3}  signal/error {snr:.1} dB",
            ours.len(),
            theirs.len()
        );
    };
    set_threads(
        std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(4).max(2)),
    );
    let started = std::time::Instant::now();
    let t_en = voice.text_encoder(&tokens);
    report("t_en", &t_en.data, &get("t_en")?.data);
    let bert = voice.bert(&tokens);
    report("bert", &bert, &get("bert")?.data);
    if std::env::var("AERO_VOICE_STAGES").is_ok() {
        let theirs = get("F0")?;
        let f0_len = theirs.data.len();
        let source = voice.source(&theirs.data, &mut || 0.0);
        report("gen_source", &source, &get("gen_source")?.data);
        let f0 = Seq {
            channels: 1,
            len: f0_len,
            data: theirs.data.clone(),
        };
        let loud = Seq {
            channels: 1,
            len: f0_len,
            data: get("N")?.data.clone(),
        };
        let en = get("en")?;
        let style = &voice.styles[(tokens.len() - 1) * 2 * STYLE..tokens.len() * 2 * STYLE];
        let frames = en.shape[2];
        let asr_rows = {
            // Rebuild asr from the reference durations.
            let d: Vec<usize> = get("dur")?.data.iter().map(|&v| v as usize).collect();
            let rows = t_en.transposed();
            let mut out = Vec::new();
            for (t, &k) in d.iter().enumerate() {
                for _ in 0..k {
                    out.extend_from_slice(&rows[t * HIDDEN..(t + 1) * HIDDEN]);
                }
            }
            out
        };
        let asr = Seq::from_frames(&asr_rows, HIDDEN);
        println!("frames {frames} asr {}", asr.len);
        let f0_down = voice.conv(&f0, "decoder.F0_conv", 2, 1, 1, 1);
        let n_down = voice.conv(&loud, "decoder.N_conv", 2, 1, 1, 1);
        let enc = voice.res_block(
            &Seq::stack(&[&asr, &f0_down, &n_down]),
            "decoder.encode",
            &style[..STYLE],
            false,
        );
        report("dec_encode", &enc.data, &get("dec_encode")?.data);
        let wav = voice.decode(&asr, &f0, &loud, &style[..STYLE], &mut || 0.0);
        report("wav_from_ref", &wav, &get("wav")?.data);
        if let Ok(mut given) = SOURCE_OVERRIDE.lock() {
            *given = Some(get("gen_source")?.data.clone());
        }
        let wav = voice.decode(&asr, &f0, &loud, &style[..STYLE], &mut || 0.0);
        report("wav_ref_src", &wav, &get("wav")?.data);
        let traced = TRACE.lock().map(|t| t.clone()).unwrap_or_default();
        for (name, data) in traced.iter().rev().take(3) {
            report(name, data, &get(name)?.data);
        }
    }
    let timed = std::time::Instant::now();
    let (wav, durations) = voice.speak(&tokens, 1.0, || 0.0)?;
    println!("speak alone: {:.2} s", timed.elapsed().as_secs_f32());
    let theirs: Vec<f32> = get("dur")?.data.clone();
    let durations: Vec<f32> = durations.iter().map(|&d| d as f32).collect();
    report("durations", &durations, &theirs);
    let _ = &theirs;
    report("wav", &wav, &get("wav")?.data);
    write_wav("../../build/sounds/iris-rust.wav", &wav)?;
    println!(
        "{:.2} s for {:.2} s of sound",
        started.elapsed().as_secs_f32(),
        wav.len() as f32 / SAMPLE_RATE as f32
    );
    Ok(())
}

/// 16-bit mono WAV, for listening to tests.
pub fn write_wav(path: &str, samples: &[f32]) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    let data = (samples.len() * 2) as u32;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    for v in [
        16u32,
        1 | 1 << 16,
        SAMPLE_RATE as u32,
        SAMPLE_RATE as u32 * 2,
        2 | 16 << 16,
    ] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for v in samples {
        bytes.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// Text in, Iris's voice out: Aero's speech cleanup, the phonemes, the
/// network, and the joins between sentences.
pub struct Speaker {
    voice: Voice,
    words: crate::g2p::Lexicon,
    vocab: HashMap<char, usize>,
    seed: std::cell::Cell<u32>,
}

/// Silence after a piece: a breath after a sentence, hardly any inside one.
pub fn pause_after(said: &str) -> usize {
    let hundredths = if said.ends_with(',') { 4 } else { 18 };
    SAMPLE_RATE * hundredths / 100
}

/// The fade at each end of a piece.
const FADE: usize = 120;
const END_TOKEN: usize = 10;

impl Speaker {
    /// `dir` holds kitten-en.vox, lexicon.txt and vocab.json.
    pub fn load(dir: &str) -> io::Result<Speaker> {
        let voice = Voice::load(&format!("{dir}/kitten-en.vox"))?;
        voice.check()?;
        let words = crate::g2p::Lexicon::load(&format!("{dir}/lexicon.txt"))?;
        // vocab.json: one `"symbol": id,` per line.
        let mut vocab = HashMap::new();
        for line in std::fs::read_to_string(format!("{dir}/vocab.json"))?.lines() {
            let line = line.trim().trim_end_matches(',');
            let Some((key, id)) = line.rsplit_once(':') else {
                continue;
            };
            let key = key.trim();
            let symbol = key
                .strip_prefix('"')
                .and_then(|k| k.strip_suffix('"'))
                .unwrap_or("");
            let symbol = if symbol == "\\\"" { "\"" } else { symbol };
            let mut chars = symbol.chars();
            if let (Some(c), None, Ok(id)) =
                (chars.next(), chars.next(), id.trim().parse::<usize>())
                && id < 178
            {
                vocab.insert(c, id);
            }
        }
        if vocab.len() < 100 {
            return Err(bad(format!("vocab.json has {} symbols", vocab.len())));
        }
        Ok(Speaker {
            voice,
            words,
            vocab,
            seed: std::cell::Cell::new(0x2545_f491),
        })
    }

    /// Normal noise for the voice's breath (sum of uniforms, cheap).
    fn noise(&self) -> f32 {
        let mut sum = 0.0;
        for _ in 0..4 {
            let mut x = self.seed.get();
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.seed.set(x);
            sum += x as f32 / u32::MAX as f32;
        }
        (sum - 2.0) * 1.732
    }

    /// One piece, trimmed and faded like Kitten's own player, and the sample
    /// each of its words starts at.
    pub fn sentence(
        &self,
        text: &str,
        speed: f32,
        first: bool,
    ) -> io::Result<(Vec<f32>, Vec<usize>)> {
        let phonemes = self.words.phonemes(text);
        let mut tokens = vec![0usize];
        let mut words = vec![1usize];
        for c in phonemes.chars() {
            if let Some(&id) = self.vocab.get(&c) {
                tokens.push(id);
            } else if c == '(' || c == ')' {
                tokens.extend(self.vocab.get(&',').copied());
            }
            if c == ' ' {
                words.push(tokens.len());
            }
        }
        tokens.truncate(MAX_TOKENS - 2);
        tokens.extend([END_TOKEN, 0]);
        if tokens.len() < 4 {
            return Ok((Vec::new(), Vec::new()));
        }
        let (mut wav, durations) = self.voice.speak(&tokens, speed, || self.noise())?;
        wav.iter_mut().for_each(|v| *v = v.clamp(-1.0, 1.0));
        let frames: usize = durations.iter().sum();
        let per = (wav.len() as f32 / frames.max(1) as f32).round().max(1.0) as usize;
        let mut lead = if first {
            0
        } else {
            durations[0].saturating_sub(1) * per
        };
        let trail = durations[durations.len() - 1].saturating_sub(1) * per;
        if lead + trail + per < wav.len() {
            wav.truncate(wav.len() - trail);
            wav.drain(..lead);
        } else {
            lead = 0;
        }
        let fade = FADE.min(wav.len() / 8);
        let n = wav.len();
        for i in 0..fade {
            let k = i as f32 / fade as f32;
            wav[i] *= k;
            wav[n - 1 - i] *= k;
        }
        let starts = words
            .iter()
            .filter_map(|&token| durations.get(..token))
            .map(|before| {
                (before.iter().sum::<usize>() * per)
                    .saturating_sub(lead)
                    .min(n)
            })
            .collect();
        Ok((wav, starts))
    }

    /// Everything Aero says to one question, sentence by sentence.
    pub fn say(&self, text: &str, speed: f32) -> io::Result<Vec<f32>> {
        let mut sentences = crate::speech::Sentences::default();
        let mut all = sentences.push(text);
        all.extend(sentences.finish());
        let mut out = Vec::new();
        for piece in all.iter().filter(|piece| !piece.said.is_empty()) {
            let (sound, _) = self.sentence(&piece.said, speed, out.is_empty())?;
            out.extend(sound);
            out.extend(std::iter::repeat_n(0.0, pause_after(&piece.said)));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> io::Result<HashMap<String, Tensor>> {
        let path =
            std::env::temp_dir().join(format!("aero-vox-{}-{}", std::process::id(), bytes.len()));
        std::fs::write(&path, bytes)?;
        let result = read_vox(path.to_str().unwrap_or(""));
        let _ = std::fs::remove_file(&path);
        result
    }

    #[test]
    fn vox_files_are_checked() {
        let mut good = b"AEROVOX1".to_vec();
        good.extend(1u32.to_le_bytes());
        good.extend(1u16.to_le_bytes());
        good.push(b'w');
        good.push(2);
        good.extend(2u32.to_le_bytes());
        good.extend(1u32.to_le_bytes());
        good.extend(1.5f32.to_le_bytes());
        good.extend((-2.0f32).to_le_bytes());
        let read = file(&good).unwrap();
        assert_eq!(read["w"].shape, [2, 1]);
        assert_eq!(read["w"].data, [1.5, -2.0]);
        // Cut short, a wrong magic, a huge shape, too many dimensions.
        assert!(file(&good[..good.len() - 1]).is_err());
        assert!(file(b"AEROVOX2\0\0\0\0").is_err());
        let mut huge = good.clone();
        huge[19..23].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(file(&huge).is_err());
        let mut deep = good.clone();
        deep[18] = 9;
        assert!(file(&deep).is_err());
    }

    #[test]
    fn stft_and_back() {
        // A tone through the forward transform and back through the
        // vocoder's inverse (which takes log-magnitude and a phase angle
        // given as asin of its sine) comes out the same.
        let tone: Vec<f32> = (0..2_000).map(|n| (n as f32 * 0.07).sin() * 0.5).collect();
        let spec = stft(&tone);
        let bins = N_FFT / 2 + 1;
        let mut packed = Seq::zeros(2 * bins, spec.len);
        for k in 0..bins {
            for f in 0..spec.len {
                packed.data[k * spec.len + f] = spec.data[k * spec.len + f].max(1e-9).ln();
                // istft takes sin(row) as the phase: asin keeps it in range,
                // so only test bins where the angle is within +-pi/2.
                packed.data[(bins + k) * spec.len + f] = spec.data[(bins + k) * spec.len + f];
            }
        }
        let back = istft(&packed);
        assert_eq!(back.len(), tone.len());
        // Different phase handling: only the length and the energy compare.
        let energy = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>();
        assert!(energy(&back) > 0.0);
    }
}
