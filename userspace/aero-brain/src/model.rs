//! Gemma 4 forward pass, one token at a time (docs/AERO_BRAIN.md has the
//! maths and where it comes from). Weights stay in the file's formats and
//! are unpacked on the fly inside the dot products.

use std::collections::HashMap;
use std::io::{self, Write};

use crate::gguf::{DType, Gguf, Value};
use crate::kernels::{self, Q8Block};
use crate::pool::Pool;
use crate::quant;
use crate::voice::{axpy, dot};
use std::sync::Arc;

const CACHE_MAGIC: &[u8; 8] = b"AEROKV01";

/// `len` zero bytes, or `None` when there is no room. Fresh memory is zero
/// already, so gigabytes of it are not written twice (nor, on AerOS, touched
/// page by page) before the file is read into them.
fn zeroed(len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    let layout = std::alloc::Layout::array::<u8>(len).ok()?;
    // SAFETY: the layout is not empty; the memory is `len` initialised bytes
    // from the global allocator with the layout `Vec<u8>` frees them by.
    unsafe {
        let bytes = std::alloc::alloc_zeroed(layout);
        (!bytes.is_null()).then(|| Vec::from_raw_parts(bytes, len, len))
    }
}

/// FNV-1a over 8-byte words: tells a damaged file, nothing more.
pub fn checksum(bytes: &[u8]) -> u64 {
    bytes.chunks(8).fold(0xcbf2_9ce4_8422_2325, |sum, part| {
        let mut word = [0u8; 8];
        word.iter_mut().zip(part).for_each(|(w, b)| *w = *b);
        (sum ^ u64::from_le_bytes(word)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn bad(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// A weight matrix: `rows` rows of `cols` values each.
#[derive(Clone, Copy)]
pub struct Matrix<'a> {
    bytes: &'a [u8],
    rows: usize,
    cols: usize,
    dtype: DType,
    row_bytes: usize,
    /// Rows are interleaved in strips of `kernels::PACK`.
    packed: bool,
}

impl Matrix<'_> {
    fn strip(&self, index: usize) -> Option<&[u8]> {
        let len = self.row_bytes.checked_mul(kernels::PACK)?;
        let start = index.checked_mul(len)?;
        self.bytes.get(start..start.checked_add(len)?)
    }

    fn row(&self, index: usize) -> Option<&[u8]> {
        let start = index.checked_mul(self.row_bytes)?;
        self.bytes.get(start..start.checked_add(self.row_bytes)?)
    }

    /// Row `index` unpacked into `out` (length `cols`).
    fn take_row(&self, index: usize, out: &mut [f32]) -> bool {
        if self.packed {
            let r = index % kernels::PACK;
            return self.strip(index / kernels::PACK).is_some_and(|strip| {
                let row = match self.dtype {
                    DType::Q8_0 => kernels::unpack_row::<{ quant::Q8_0_BLOCK }>(strip, r),
                    _ => kernels::unpack_row::<{ quant::Q4_0_BLOCK }>(strip, r),
                };
                quant::dequantize_row(self.dtype, &row, out)
            });
        }
        out.len() == self.cols
            && self
                .row(index)
                .is_some_and(|row| quant::dequantize_row(self.dtype, row, out))
    }
}

pub struct Config {
    pub n_embd: usize,
    pub n_layer: usize,
    pub n_head: usize,
    pub n_head_kv: usize,
    pub head_global: usize,
    pub head_swa: usize,
    pub n_swa: usize,
    pub kv_layers: usize,
    pub ple: usize,
    pub eps: f32,
    pub base_global: f32,
    pub base_swa: f32,
    pub softcap: f32,
    pub swa: Vec<bool>,
}

/// The per-layer embeddings: a third of the file, of which a word needs one
/// row, so rows are read from the file when they are needed.
const SPARSE: &str = "per_layer_token_embd.weight";

pub struct Model {
    /// Stretches of the file in memory, and where each starts; none while
    /// the model sleeps.
    segments: Vec<(usize, Vec<u8>)>,
    /// The Q4_0 and Q8_0 weights in `segments` are interleaved (see `kernels::pack_rows`).
    packed: bool,
    file: std::sync::Mutex<crate::split::Parts>,
    file_len: usize,
    /// Rows of `SPARSE` read so far: the same words come again and again.
    rows: std::sync::Mutex<HashMap<usize, Vec<u8>>>,
    data_start: usize,
    tensors: HashMap<String, (usize, usize, Vec<usize>, DType)>,
    pub config: Config,
    /// Every F32 tensor (norms, scales, RoPE factors), unpacked once.
    vectors: HashMap<String, Vec<f32>>,
    /// 16-bit float matrices re-packed as Q8_0 at load, so they take the
    /// integer kernels too.
    repacked: HashMap<String, Vec<u8>>,
    pool: Arc<Pool>,
}

/// The output of a matrix, written by the workers in disjoint row ranges.
struct Rows(*mut f32);
// SAFETY: each worker writes only its own range of rows (see `matvec`).
unsafe impl Sync for Rows {}

/// One vector per token: logits or hidden states.
pub type Rows2 = Vec<Vec<f32>>;

pub struct Cache {
    /// Per layer with its own keys and values: K then V rows per position.
    keys: Vec<Vec<f32>>,
    values: Vec<Vec<f32>>,
    pub len: usize,
}

pub static PROFILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static TIMES: std::sync::Mutex<std::collections::BTreeMap<String, f64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Rows of `SPARSE` kept in memory (about 6 KB each).
const ROWS_KEPT: usize = 1024;

/// Read at a time while going through a model's header.
pub const READ_AHEAD: usize = 1024 * 1024;

/// Picture rows read in one pass.
const ROWS_AT_ONCE: usize = 64;

/// Rows a matmul worker takes at a time.
const ROW_CHUNK: usize = 32;

fn note_time(kind: &str, since: std::time::Instant) {
    if PROFILE.load(std::sync::atomic::Ordering::Relaxed)
        && let Ok(mut times) = TIMES.lock()
    {
        *times.entry(kind.to_string()).or_default() += since.elapsed().as_secs_f64();
    }
}

pub fn rms_norm(x: &mut [f32], weight: Option<&[f32]>, eps: f32) {
    let mean = x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32;
    let scale = 1.0 / (mean + eps).sqrt();
    match weight {
        Some(w) => x.iter_mut().zip(w).for_each(|(v, w)| *v *= scale * w),
        None => x.iter_mut().for_each(|v| *v *= scale),
    }
}

fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + (0.797_884_6 * (x + 0.044_715 * x * x * x)).tanh())
}

/// NEOX-style rotary position: pairs (i, i + n/2).
/// Rotation speeds for a head of `d` values: `base^(-2i/d)`, worked out
/// once per layer instead of once per head and token.
pub fn rope_speeds(d: usize, base: f32) -> Vec<f32> {
    (0..d / 2)
        .map(|i| base.powf(-2.0 * i as f32 / d as f32))
        .collect()
}

fn rope(v: &mut [f32], pos: usize, speeds: &[f32], factors: Option<&[f32]>) {
    let half = v.len() / 2;
    for (i, &speed) in speeds.iter().enumerate().take(half) {
        let mut theta = pos as f32 * speed;
        if let Some(f) = factors.and_then(|f| f.get(i)) {
            theta /= f;
        }
        let (sin, cos) = theta.sin_cos();
        let (a, b) = (v[i], v[i + half]);
        v[i] = a * cos - b * sin;
        v[i + half] = a * sin + b * cos;
    }
}

impl Model {
    /// Loads a model; `arch` is the key prefix ("gemma4", or
    /// "gemma4-assistant" for the drafter, which has no keys and values of
    /// its own). Models running together share one pool.
    pub fn load(path: &str, pool: Arc<Pool>, arch: &str) -> io::Result<Self> {
        let (file, file_len) = crate::split::open(path)?;
        let header = Gguf::read(io::BufReader::with_capacity(READ_AHEAD, file), file_len)?;
        let get = |key: &str| header.get(&format!("{arch}.{key}")).and_then(Value::as_u64);
        let getf = |key: &str| header.get(&format!("{arch}.{key}")).and_then(Value::as_f32);
        let need = |v: Option<u64>, key: &str| {
            v.map(|v| v as usize)
                .ok_or_else(|| bad(format!("model has no {key}")))
        };
        let n_layer = need(get("block_count"), "block_count")?;
        let swa: Vec<bool> = header
            .get(&format!("{arch}.attention.sliding_window_pattern"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|v| matches!(v, Value::Bool(true)))
                    .collect()
            })
            .unwrap_or_default();
        if swa.len() != n_layer {
            return Err(bad("sliding window pattern doesn't match the layers".into()));
        }
        let shared = get("attention.shared_kv_layers").unwrap_or(0) as usize;
        let config = Config {
            n_embd: need(get("embedding_length"), "embedding_length")?,
            n_layer,
            n_head: need(get("attention.head_count"), "head_count")?,
            n_head_kv: need(get("attention.head_count_kv"), "head_count_kv")?,
            head_global: need(get("attention.key_length"), "key_length")?,
            head_swa: need(get("attention.key_length_swa"), "key_length_swa")?,
            n_swa: need(get("attention.sliding_window"), "sliding_window")?,
            kv_layers: n_layer
                .checked_sub(shared)
                .filter(|&k| k >= 2 || arch != "gemma4")
                .ok_or_else(|| bad("bad shared KV layer count".into()))?,
            ple: get("embedding_length_per_layer_input").unwrap_or(0) as usize,
            eps: getf("attention.layer_norm_rms_epsilon").unwrap_or(1e-6),
            base_global: getf("rope.freq_base").unwrap_or(1e6),
            base_swa: getf("rope.freq_base_swa").unwrap_or(1e4),
            softcap: getf("final_logit_softcapping").unwrap_or(0.0),
            swa,
        };
        if config.n_head_kv == 0 || !config.n_head.is_multiple_of(config.n_head_kv) {
            return Err(bad("bad head counts".into()));
        }
        Self::open(path, &header, file_len, config, pool, |_| true)
    }

    /// The part of a Gemma 4 "mmproj" file that sees; its hearing is left out.
    pub fn load_eyes(path: &str, pool: Arc<Pool>) -> io::Result<Self> {
        let (file, file_len) = crate::split::open(path)?;
        let header = Gguf::read(io::BufReader::with_capacity(READ_AHEAD, file), file_len)?;
        let get = |key: &str| header.get(&format!("clip.vision.{key}"));
        let number = |key: &str| get(key).and_then(Value::as_u64).unwrap_or(0) as usize;
        let known = matches!(get("projector_type"), Some(Value::Str(name)) if name == "gemma4v");
        let n_layer = number("block_count");
        if !known
            || !(1..=64).contains(&n_layer)
            || number("embedding_length") != 768
            || number("attention.head_count") != 12
            || number("patch_size") != 16
        {
            return Err(bad("not the picture model for Gemma 4 E4B".into()));
        }
        let config = Config {
            n_embd: 768,
            n_layer,
            n_head: 12,
            n_head_kv: 12,
            head_global: 64,
            head_swa: 64,
            n_swa: 0,
            kv_layers: 0,
            ple: 0,
            eps: 1e-6,
            base_global: 100.0,
            base_swa: 100.0,
            softcap: 0.0,
            swa: Vec::new(),
        };
        Self::open(path, &header, file_len, config, pool, |name| {
            name.starts_with("v.") || name.starts_with("mm.input_projection.")
        })
    }

    /// The tensors `wanted` names, the small ones read in.
    fn open(
        path: &str,
        header: &Gguf,
        file_len: u64,
        config: Config,
        pool: Arc<Pool>,
        wanted: impl Fn(&str) -> bool,
    ) -> io::Result<Self> {
        let mut tensors = HashMap::new();
        for t in header.tensors.iter().filter(|t| wanted(&t.name)) {
            let size = t
                .size
                .ok_or_else(|| bad(format!("{} has an unknown type", t.name)))?;
            let dims = t.dims.iter().map(|&d| d as usize).collect();
            tensors.insert(
                t.name.clone(),
                (t.offset as usize, size as usize, dims, t.dtype),
            );
        }
        let mut model = Model {
            segments: Vec::new(),
            packed: false,
            file: std::sync::Mutex::new(crate::split::open(path)?.0),
            file_len: file_len as usize,
            rows: Default::default(),
            data_start: header.data_start as usize,
            tensors,
            config,
            vectors: HashMap::new(),
            repacked: HashMap::new(),
            pool,
        };
        // In file order: a disk reads forwards best.
        let mut names: Vec<(usize, String)> = model
            .tensors
            .iter()
            .filter(|(_, (_, _, _, dtype))| *dtype == DType::F32)
            .map(|(name, (offset, ..))| (*offset, name.clone()))
            .collect();
        names.sort_unstable();
        for (_, name) in names {
            model.fetch(&name)?;
            let m = model.matrix(&name)?;
            let mut out = vec![0.0; m.cols * m.rows];
            for (r, chunk) in out.chunks_exact_mut(m.cols).enumerate() {
                if !m.take_row(r, chunk) {
                    return Err(bad(format!("{name}: can't read")));
                }
            }
            model.vectors.insert(name, out);
        }
        let wide: Vec<String> = model
            .tensors
            .iter()
            .filter(|(_, (_, _, dims, dtype))| {
                matches!(dtype, DType::BF16 | DType::F16) && dims.len() == 2 && dims[0] % 32 == 0
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in wide {
            model.fetch(&name)?;
            let m = model.matrix(&name)?;
            let mut row = vec![0.0f32; m.cols];
            let mut packed = Vec::with_capacity(m.rows * m.cols / 32 * quant::Q8_0_BLOCK);
            for r in 0..m.rows {
                if !m.take_row(r, &mut row) {
                    return Err(bad(format!("{name}: can't read")));
                }
                quant::quantize_q8_0(&row, &mut packed);
            }
            model.repacked.insert(name, packed);
        }
        model.sleep();
        Ok(model)
    }

    fn read_file(&self, start: usize, out: &mut [u8]) -> io::Result<()> {
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        file.read_exact_at(start as u64, out)
    }

    fn segment(&self, start: usize, len: usize) -> io::Result<(usize, Vec<u8>)> {
        let end = start.checked_add(len).filter(|&end| end <= self.file_len);
        if end.is_none() {
            return Err(bad("the model file is too short".into()));
        }
        let mut bytes = zeroed(len).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::OutOfMemory,
                "not enough memory for the model",
            )
        })?;
        self.read_file(start, &mut bytes)?;
        Ok((start, bytes))
    }

    /// Puts one tensor alone in memory.
    fn fetch(&mut self, name: &str) -> io::Result<()> {
        let (offset, size) = self
            .tensors
            .get(name)
            .map(|t| (t.0, t.1))
            .ok_or_else(|| bad(format!("model has no {name}")))?;
        self.packed = false;
        self.segments.clear();
        self.segments = vec![self.segment(self.data_start + offset, size)?];
        Ok(())
    }

    /// Gives the weights' memory back; `wake` reads them again.
    pub fn sleep(&mut self) {
        self.packed = false;
        self.segments = Vec::new();
    }

    /// Reads the weights in, all but `SPARSE`.
    pub fn wake(&mut self) -> io::Result<()> {
        if !self.segments.is_empty() {
            return Ok(());
        }
        let (gap, gap_len) = self
            .tensors
            .get(SPARSE)
            .map_or((self.file_len, 0), |t| (self.data_start + t.0, t.1));
        // Only as far as this model's tensors reach.
        let first = self.tensors.values().map(|t| t.0).min().unwrap_or(0);
        let last = self.tensors.values().map(|t| t.0 + t.1).max().unwrap_or(0);
        let (first, last) = (self.data_start + first, self.data_start + last);
        let mut segments = Vec::new();
        for (start, end) in [(first, gap.min(last)), (gap + gap_len, last)] {
            if start < end {
                segments.push(self.segment(start, end - start)?);
            }
        }
        self.segments = segments;
        self.pack();
        Ok(())
    }

    fn packs(name: &str, dims: &[usize], dtype: DType) -> bool {
        matches!(dtype, DType::Q4_0 | DType::Q8_0)
            && name != SPARSE
            && dims.len() == 2
            && dims[0].is_multiple_of(32)
            && dims[1].is_multiple_of(kernels::PACK)
    }

    /// Interleaves the weights where they lie, split over the workers.
    fn pack(&mut self) {
        if !kernels::can_pack() {
            return;
        }
        for (name, (offset, size, dims, dtype)) in &self.tensors {
            if !Self::packs(name, dims, *dtype) {
                continue;
            }
            let Some(len) = quant::row_bytes(*dtype, dims[0]).map(|row| row * kernels::PACK) else {
                continue;
            };
            let start = self.data_start + offset;
            let tensor = self.segments.iter_mut().find_map(|(at, bytes)| {
                let from = start.checked_sub(*at)?;
                bytes.get_mut(from..from.checked_add(*size)?)
            });
            let strips = std::sync::Mutex::new(tensor.unwrap_or_default().chunks_exact_mut(len));
            self.pool.run(&|_| {
                let mut copy = Vec::new();
                loop {
                    let some: Vec<_> = strips
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .by_ref()
                        .take(8)
                        .collect();
                    if some.is_empty() {
                        break;
                    }
                    some.into_iter().for_each(|strip| match dtype {
                        DType::Q8_0 => {
                            kernels::pack_rows::<{ quant::Q8_0_BLOCK }>(strip, &mut copy)
                        }
                        _ => kernels::pack_rows::<{ quant::Q4_0_BLOCK }>(strip, &mut copy),
                    });
                }
            });
        }
        self.packed = true;
    }

    /// Row `token` of the per-layer embeddings, unpacked into `out`.
    fn sparse_row(&self, token: usize, out: &mut [f32]) -> io::Result<()> {
        let (offset, size, dims, dtype) = self
            .tensors
            .get(SPARSE)
            .ok_or_else(|| bad(format!("model has no {SPARSE}")))?;
        let cols = *dims.first().unwrap_or(&0);
        let row = quant::row_bytes(*dtype, cols)
            .filter(|row| token.checked_mul(*row).is_some_and(|at| at + row <= *size))
            .filter(|_| out.len() == cols)
            .ok_or_else(|| bad("per-layer embedding out of range".into()))?;
        let mut rows = self.rows.lock().unwrap_or_else(|e| e.into_inner());
        if !rows.contains_key(&token) {
            let mut bytes = vec![0u8; row];
            self.read_file(self.data_start + offset + token * row, &mut bytes)?;
            if rows.len() >= ROWS_KEPT {
                rows.clear();
            }
            rows.insert(token, bytes);
        }
        if rows
            .get(&token)
            .is_some_and(|bytes| quant::dequantize_row(*dtype, bytes, out))
        {
            Ok(())
        } else {
            Err(bad("per-layer embedding can't be read".into()))
        }
    }

    /// Values one position takes in layer `il`'s keys (and in its values).
    fn cache_stride(&self, il: usize) -> usize {
        let c = &self.config;
        let swa = c.swa.get(il).copied().unwrap_or(false);
        c.n_head_kv * if swa { c.head_swa } else { c.head_global }
    }

    /// Saves what the model made of the tokens read so far. `tag` names them
    /// (and the model), so a file made for others is never used.
    pub fn save_cache(&self, cache: &Cache, path: &str, tag: u64) -> io::Result<()> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(CACHE_MAGIC);
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&(cache.len as u64).to_le_bytes());
        for row in cache
            .keys
            .iter()
            .zip(&cache.values)
            .flat_map(|(k, v)| [k, v])
        {
            row.iter()
                .for_each(|v| bytes.extend_from_slice(&v.to_le_bytes()));
        }
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        let temporary = format!("{path}.new");
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        let _ = std::fs::remove_file(path);
        std::fs::rename(&temporary, path)
    }

    /// The cache `save_cache` wrote for the same `tag`; `None` for any other
    /// or a damaged file.
    pub fn load_cache(&self, path: &str, tag: u64) -> Option<Cache> {
        let per_position: usize = (0..self.config.kv_layers)
            .map(|il| 2 * self.cache_stride(il))
            .sum();
        let size = std::fs::metadata(path).ok()?.len();
        if size > 1 << 30 {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let (body, sum) = bytes.split_at_checked(bytes.len().checked_sub(8)?)?;
        if checksum(body).to_le_bytes() != sum {
            return None;
        }
        let (head, values) = body.split_at_checked(24)?;
        let word = |at: usize| Some(u64::from_le_bytes(head.get(at..at + 8)?.try_into().ok()?));
        let len = usize::try_from(word(16)?).ok()?;
        if head.get(..8)? != CACHE_MAGIC
            || word(8)? != tag
            || len.checked_mul(per_position)?.checked_mul(4)? != values.len()
        {
            return None;
        }
        let mut floats = values
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let mut cache = self.new_cache();
        for il in 0..self.config.kv_layers {
            let count = len * self.cache_stride(il);
            *cache.keys.get_mut(il)? = floats.by_ref().take(count).collect();
            *cache.values.get_mut(il)? = floats.by_ref().take(count).collect();
        }
        cache.len = len;
        Some(cache)
    }

    /// A name for this model's file, for `save_cache`'s tag.
    pub fn tag(&self) -> u64 {
        self.file_len as u64
    }

    fn matrix(&self, name: &str) -> io::Result<Matrix<'_>> {
        if let (Some(bytes), Some((_, _, dims, _))) =
            (self.repacked.get(name), self.tensors.get(name))
        {
            let cols = *dims.first().unwrap_or(&0);
            let row_bytes = cols / 32 * quant::Q8_0_BLOCK;
            return Ok(Matrix {
                bytes,
                rows: bytes.len() / row_bytes.max(1),
                cols,
                dtype: DType::Q8_0,
                row_bytes,
                packed: false,
            });
        }
        let (offset, size, dims, dtype) = self
            .tensors
            .get(name)
            .ok_or_else(|| bad(format!("model has no {name}")))?;
        let cols = *dims.first().unwrap_or(&0);
        let rows = dims.iter().skip(1).product::<usize>();
        let row_bytes =
            quant::row_bytes(*dtype, cols).ok_or_else(|| bad(format!("{name}: bad row")))?;
        let start = self.data_start + offset;
        let bytes = self
            .segments
            .iter()
            .find_map(|(at, bytes)| {
                let from = start.checked_sub(*at)?;
                bytes.get(from..from.checked_add(*size)?)
            })
            .ok_or_else(|| bad(format!("{name} is not in memory")))?;
        if row_bytes.checked_mul(rows) != Some(*size) {
            return Err(bad(format!("{name}: size doesn't match its shape")));
        }
        Ok(Matrix {
            bytes,
            rows,
            cols,
            dtype: *dtype,
            row_bytes,
            packed: self.packed && Self::packs(name, dims, *dtype),
        })
    }

    pub fn vector(&self, name: &str) -> io::Result<&[f32]> {
        self.vectors
            .get(name)
            .map(Vec::as_slice)
            .ok_or_else(|| bad(format!("model has no {name}")))
    }

    /// `y = W x`, rows split over the worker threads. Q4_0 and Q8_0
    /// weights take the input quantised to 8 bits (integer AVX2 maths).
    /// `y_t = W x_t` for every input in `xs`, reading the weights once for
    /// all of them (the weights, not the maths, are the cost). Rows are
    /// split over the worker threads. Q4_0 and Q8_0 weights take the inputs
    /// quantised to 8 bits (integer AVX2 maths).
    pub fn matmul(&self, name: &str, xs: &[Vec<f32>]) -> io::Result<Vec<Vec<f32>>> {
        let timer = std::time::Instant::now();
        let result = self.matmul_inner(name, xs);
        if PROFILE.load(std::sync::atomic::Ordering::Relaxed) {
            let kind = name.trim_end_matches(".weight");
            let kind = kind.rsplit('.').next().unwrap_or(kind).to_string();
            if let Ok(mut times) = TIMES.lock() {
                *times.entry(kind).or_default() += timer.elapsed().as_secs_f64();
            }
        }
        result
    }

    fn matmul_inner(&self, name: &str, xs: &[Vec<f32>]) -> io::Result<Vec<Vec<f32>>> {
        let m = self.matrix(name)?;
        if let Some(x) = xs.iter().find(|x| x.len() != m.cols) {
            return Err(bad(format!(
                "{name}: input is {} long, wants {}",
                x.len(),
                m.cols
            )));
        }
        let n = xs.len();
        let integer = matches!(m.dtype, DType::Q4_0 | DType::Q8_0) && m.cols % 32 == 0;
        let quantized: Vec<Vec<Q8Block>> = if integer {
            xs.iter()
                .map(|x| {
                    let mut q = Vec::new();
                    kernels::quantize(x, &mut q);
                    q
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut y = vec![0.0f32; m.rows * n];
        // Rows are handed out in small chunks as workers ask, so a worker the
        // OS pauses delays only its own chunk, not the whole matrix.
        let next = std::sync::atomic::AtomicUsize::new(0);
        let failed = std::sync::atomic::AtomicBool::new(false);
        let out = Rows(y.as_mut_ptr());
        let quantized = &quantized;
        // Inputs in groups for the multi-input kernel, built once (not per row).
        let groups: Vec<Vec<&[Q8Block]>> = quantized
            .chunks(kernels::GROUP)
            .map(|chunk| chunk.iter().map(Vec::as_slice).collect())
            .collect();
        let groups = &groups;
        let bits8 = m.dtype == DType::Q8_0;
        self.pool.run(&|_| {
            let out = &out;
            loop {
                let start = next.fetch_add(ROW_CHUNK, std::sync::atomic::Ordering::Relaxed);
                if start >= m.rows {
                    break;
                }
                let end = (start + ROW_CHUNK).min(m.rows);
                if m.packed {
                    for s in start / kernels::PACK..end / kernels::PACK {
                        let Some(strip) = m.strip(s) else {
                            failed.store(true, std::sync::atomic::Ordering::Relaxed);
                            continue;
                        };
                        let mut results = [[0.0f32; kernels::PACK]; kernels::GROUP];
                        for (g, group) in groups.iter().enumerate() {
                            kernels::dot_packed(strip, bits8, group, &mut results);
                            for (i, sums) in results.iter().take(group.len()).enumerate() {
                                let at = (g * kernels::GROUP + i) * m.rows + s * kernels::PACK;
                                // SAFETY: at + PACK <= y.len(), and the chunk start..end was handed to this worker alone.
                                unsafe {
                                    std::ptr::copy_nonoverlapping(
                                        sums.as_ptr(),
                                        out.0.add(at),
                                        kernels::PACK,
                                    )
                                };
                            }
                        }
                    }
                    continue;
                }
                for r in start..end {
                    let Some(row) = m.row(r) else {
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        continue;
                    };
                    if integer && m.dtype == DType::Q4_0 && n > 1 {
                        let mut results = [0.0f32; kernels::GROUP];
                        for (g, group) in groups.iter().enumerate() {
                            let first = g * kernels::GROUP;
                            kernels::dot_q4_0_multi(row, group, &mut results);
                            for (i, &v) in results.iter().take(group.len()).enumerate() {
                                // SAFETY: (first + i) * rows + r < y.len(), and the chunk start..end was handed to this worker alone.
                                unsafe { *out.0.add((first + i) * m.rows + r) = v };
                            }
                        }
                        continue;
                    }
                    for t in 0..n {
                        let value = if integer && m.dtype == DType::Q4_0 {
                            Some(kernels::dot_q4_0(row, &quantized[t]))
                        } else if integer {
                            Some(kernels::dot_q8_0(row, &quantized[t]))
                        } else {
                            quant::dot_row(m.dtype, row, &xs[t])
                        };
                        match value {
                            // SAFETY: t * rows + r < y.len(), and the chunk start..end was handed to this worker alone.
                            Some(v) => unsafe { *out.0.add(t * m.rows + r) = v },
                            None => failed.store(true, std::sync::atomic::Ordering::Relaxed),
                        }
                    }
                }
            }
        });
        if failed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(bad(format!("{name}: bad weights")));
        }
        Ok(y.chunks_exact(m.rows.max(1)).map(<[f32]>::to_vec).collect())
    }

    /// Attention for each query in `qs` (`n_head` heads of `d`) over the
    /// cached positions in its span (`first..end`), split by (query, head)
    /// over the worker threads.
    fn attend(
        &self,
        qs: &[Vec<f32>],
        keys: &[f32],
        values: &[f32],
        (n_head, n_head_kv, d): (usize, usize, usize),
        spans: &[(usize, usize)],
    ) -> io::Result<Rows2> {
        let timer = std::time::Instant::now();
        let width = n_head * d;
        let count = qs.len();
        let mut flat = vec![0.0f32; count * width];
        let out = Rows(flat.as_mut_ptr());
        let stride = n_head_kv * d;
        let group = (n_head / n_head_kv.max(1)).max(1);
        let items = count * n_head;
        let next = std::sync::atomic::AtomicUsize::new(0);
        let failed = std::sync::atomic::AtomicBool::new(false);
        self.pool.run(&|_| {
            let out = &out;
            let mut scores = Vec::new();
            let mut acc = vec![0.0f32; d];
            loop {
                let item = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if item >= items {
                    break;
                }
                let (t, head) = (item / n_head, item % n_head);
                let kv = head / group;
                let query = qs.get(t).and_then(|q| q.get(head * d..(head + 1) * d));
                let (Some(q), Some(&(first, end))) = (query, spans.get(t)) else {
                    failed.store(true, std::sync::atomic::Ordering::Relaxed);
                    continue;
                };
                scores.clear();
                for p in first..end {
                    let at = p * stride + kv * d;
                    match keys.get(at..at + d) {
                        Some(k) => scores.push(dot(q, k)),
                        None => failed.store(true, std::sync::atomic::Ordering::Relaxed),
                    }
                }
                let top = scores.iter().copied().fold(f32::MIN, f32::max);
                scores.iter_mut().for_each(|s| *s -= top);
                kernels::softmax(&mut scores);
                acc.fill(0.0);
                for (s, p) in scores.iter().zip(first..end) {
                    // Too small to change a sum of these.
                    if *s < 1e-7 {
                        continue;
                    }
                    let at = p * stride + kv * d;
                    if let Some(v) = values.get(at..at + d) {
                        axpy(&mut acc, v, *s);
                    }
                }
                // SAFETY: t * width + head * d + d <= flat.len(), and each (t, head) item is written by one worker only.
                unsafe {
                    std::ptr::copy_nonoverlapping(acc.as_ptr(), out.0.add(t * width + head * d), d)
                };
            }
        });
        note_time("attention", timer);
        if failed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(bad("attention outside the cache".into()));
        }
        Ok(flat
            .chunks_exact(width.max(1))
            .map(<[f32]>::to_vec)
            .collect())
    }

    /// `gelu(gate) * up` for every value, split over the worker threads.
    pub fn gelu_times(&self, mut gates: Rows2, ups: &Rows2) -> Rows2 {
        const CHUNK: usize = 1024;
        for (gate, up) in gates.iter_mut().zip(ups) {
            let len = gate.len().min(up.len());
            let out = Rows(gate.as_mut_ptr());
            let next = std::sync::atomic::AtomicUsize::new(0);
            self.pool.run(&|_| {
                let out = &out;
                loop {
                    let start = next.fetch_add(CHUNK, std::sync::atomic::Ordering::Relaxed);
                    if start >= len {
                        break;
                    }
                    let end = (start + CHUNK).min(len);
                    for (i, u) in (start..end).zip(up.get(start..end).unwrap_or(&[])) {
                        // SAFETY: i < len <= gate.len(), and the chunk start..end was handed to this worker alone.
                        unsafe {
                            let g = out.0.add(i);
                            *g = gelu(*g) * u;
                        }
                    }
                }
            });
        }
        gates
    }

    pub fn new_cache(&self) -> Cache {
        Cache {
            keys: vec![Vec::new(); self.config.kv_layers],
            values: vec![Vec::new(); self.config.kv_layers],
            len: 0,
        }
    }

    /// Runs `tokens` at the next positions in one pass over the weights.
    /// Returns logits for every token when `every` is set, else for the
    /// last one only.
    pub fn forward(
        &self,
        tokens: &[u32],
        cache: &mut Cache,
        every: bool,
    ) -> io::Result<(Rows2, Rows2)> {
        let total = std::time::Instant::now();
        let result = self.forward_inner(tokens, None, cache, every);
        note_time("~whole pass", total);
        result
    }

    /// Reads rows made from a picture as the next positions.
    pub fn forward_rows(&self, rows: &[Vec<f32>], cache: &mut Cache) -> io::Result<()> {
        if rows.iter().any(|row| row.len() != self.config.n_embd) {
            return Err(bad("picture rows of the wrong width".into()));
        }
        for part in rows.chunks(ROWS_AT_ONCE) {
            // Token 0 (padding) stands in where only a word will do.
            self.forward_inner(&vec![0; part.len()], Some(part), cache, false)?;
        }
        Ok(())
    }

    fn forward_inner(
        &self,
        tokens: &[u32],
        given: Option<&[Vec<f32>]>,
        cache: &mut Cache,
        every: bool,
    ) -> io::Result<(Rows2, Rows2)> {
        let c = &self.config;
        let n = c.n_embd;
        let count = tokens.len();
        if count == 0 {
            return Ok((Vec::new(), Vec::new()));
        }
        let first_pos = cache.len;
        let embd = self.matrix("token_embd.weight")?;
        let mut xs = vec![vec![0.0f32; n]; count];
        for (x, &token) in xs.iter_mut().zip(tokens) {
            if !embd.take_row(token as usize, x) {
                return Err(bad("token out of range".into()));
            }
            x.iter_mut().for_each(|v| *v *= (n as f32).sqrt());
        }
        if let Some(rows) = given {
            xs.clone_from_slice(rows);
        }

        // Per-layer inputs.
        let mut per_layer = vec![vec![0.0f32; c.ple * c.n_layer]; count];
        if c.ple > 0 {
            for (slot, &token) in per_layer.iter_mut().zip(tokens) {
                self.sparse_row(token as usize, slot)?;
            }
            let mut projs = self.matmul("per_layer_model_proj.weight", &xs)?;
            let norm = self.vector("per_layer_proj_norm.weight")?;
            let half = std::f32::consts::FRAC_1_SQRT_2;
            let tok_scale = (c.ple as f32).sqrt() * half;
            for (inputs, proj) in per_layer.iter_mut().zip(projs.iter_mut()) {
                for (slot, part) in inputs
                    .chunks_exact_mut(c.ple)
                    .zip(proj.chunks_exact_mut(c.ple))
                {
                    rms_norm(part, Some(norm), c.eps * n as f32);
                    for (s, p) in slot.iter_mut().zip(part.iter()) {
                        *s = *s * tok_scale + p * half;
                    }
                }
            }
        }

        let rope_factors = self.vector("rope_freqs.weight").ok();
        for il in 0..c.n_layer {
            let b = |name: &str| format!("blk.{il}.{name}.weight");
            let swa = c.swa[il];
            let d = if swa { c.head_swa } else { c.head_global };
            let base = if swa { c.base_swa } else { c.base_global };
            let factors = if swa { None } else { rope_factors };
            let speeds = rope_speeds(d, base);

            let attn_norm = self.vector(&b("attn_norm"))?;
            let hs: Vec<Vec<f32>> = xs
                .iter()
                .map(|x| {
                    let mut h = x.clone();
                    rms_norm(&mut h, Some(attn_norm), c.eps);
                    h
                })
                .collect();
            let mut qs = self.matmul(&b("attn_q"), &hs)?;
            let q_norm = self.vector(&b("attn_q_norm"))?;
            let rope_timer = std::time::Instant::now();
            for (t, q) in qs.iter_mut().enumerate() {
                for head in q.chunks_exact_mut(d) {
                    rms_norm(head, Some(q_norm), c.eps);
                    rope(head, first_pos + t, &speeds, factors);
                }
            }
            note_time("rope q", rope_timer);
            let source = if il < c.kv_layers {
                let mut ks = self.matmul(&b("attn_k"), &hs)?;
                let mut vs = match self.matmul(&b("attn_v"), &hs) {
                    Ok(v) => v,
                    Err(_) => ks.clone(),
                };
                let k_norm = self.vector(&b("attn_k_norm"))?;
                for (t, (k, v)) in ks.iter_mut().zip(vs.iter_mut()).enumerate() {
                    for head in k.chunks_exact_mut(d) {
                        rms_norm(head, Some(k_norm), c.eps);
                        rope(head, first_pos + t, &speeds, factors);
                    }
                    for head in v.chunks_exact_mut(d) {
                        rms_norm(head, None, c.eps);
                    }
                    cache.keys[il].extend_from_slice(k);
                    cache.values[il].extend_from_slice(v);
                }
                il
            } else {
                c.kv_layers - if swa { 2 } else { 1 }
            };
            let spans: Vec<(usize, usize)> = (first_pos..first_pos + count)
                .map(|pos| {
                    let first = if swa {
                        (pos + 1).saturating_sub(c.n_swa)
                    } else {
                        0
                    };
                    (first, pos + 1)
                })
                .collect();
            let attns = self.attend(
                &qs,
                &cache.keys[source],
                &cache.values[source],
                (c.n_head, c.n_head_kv, d),
                &spans,
            )?;
            let mut outs = self.matmul(&b("attn_output"), &attns)?;
            let post = self.vector(&b("post_attention_norm"))?;
            for (x, a) in xs.iter_mut().zip(outs.iter_mut()) {
                rms_norm(a, Some(post), c.eps);
                x.iter_mut().zip(a.iter()).for_each(|(x, a)| *x += a);
            }

            let ffn_norm = self.vector(&b("ffn_norm"))?;
            let fs: Vec<Vec<f32>> = xs
                .iter()
                .map(|x| {
                    let mut f = x.clone();
                    rms_norm(&mut f, Some(ffn_norm), c.eps);
                    f
                })
                .collect();
            let gates = self.matmul(&b("ffn_gate"), &fs)?;
            let ups = self.matmul(&b("ffn_up"), &fs)?;
            let gelu_timer = std::time::Instant::now();
            let mids = self.gelu_times(gates, &ups);
            note_time("gelu", gelu_timer);
            let mut downs = self.matmul(&b("ffn_down"), &mids)?;
            let post = self.vector(&b("post_ffw_norm"))?;
            for (x, d) in xs.iter_mut().zip(downs.iter_mut()) {
                rms_norm(d, Some(post), c.eps);
                x.iter_mut().zip(d.iter()).for_each(|(x, d)| *x += d);
            }

            if c.ple > 0 {
                let mut gs = self.matmul(&b("inp_gate"), &xs)?;
                for (g, inputs) in gs.iter_mut().zip(&per_layer) {
                    let input = &inputs[il * c.ple..(il + 1) * c.ple];
                    g.iter_mut().zip(input).for_each(|(g, i)| *g = gelu(*g) * i);
                }
                let mut ps = self.matmul(&b("proj"), &gs)?;
                let post = self.vector(&b("post_norm"))?;
                for (x, p) in xs.iter_mut().zip(ps.iter_mut()) {
                    rms_norm(p, Some(post), c.eps);
                    x.iter_mut().zip(p.iter()).for_each(|(x, p)| *x += p);
                }
            }
            if let Ok(scale) = self.vector(&b("layer_output_scale"))
                && let Some(&s) = scale.first()
            {
                xs.iter_mut().flatten().for_each(|v| *v *= s);
            }
        }
        cache.len += count;
        let wanted: Vec<Vec<f32>> = if every { xs } else { xs.split_off(count - 1) };
        let norm = self.vector("output_norm.weight")?;
        let normed: Vec<Vec<f32>> = wanted
            .into_iter()
            .map(|mut x| {
                rms_norm(&mut x, Some(norm), c.eps);
                x
            })
            .collect();
        let head = if self.tensors.contains_key("output.weight") {
            "output.weight"
        } else {
            "token_embd.weight"
        };
        let mut logits = self.matmul(head, &normed)?;
        if c.softcap > 0.0 {
            logits
                .iter_mut()
                .flatten()
                .for_each(|l| *l = c.softcap * (*l / c.softcap).tanh());
        }
        Ok((logits, normed))
    }

    /// Drops cached positions past `len` (rejected draft tokens).
    pub fn truncate(&self, cache: &mut Cache, len: usize) {
        let c = &self.config;
        for il in 0..c.kv_layers {
            let d = if c.swa[il] { c.head_swa } else { c.head_global };
            let keep = len * c.n_head_kv * d;
            cache.keys[il].truncate(keep);
            cache.values[il].truncate(keep);
        }
        cache.len = cache.len.min(len);
    }

    /// Back to the first `len` positions, giving the memory of the rest back.
    pub fn release(&self, cache: &mut Cache, len: usize) {
        self.truncate(cache, len);
        for rows in cache.keys.iter_mut().chain(&mut cache.values) {
            rows.shrink_to_fit();
        }
    }

    /// One drafter step (this model is the "gemma4-assistant"): from the
    /// token just chosen and a hidden state (the target's final one, or this
    /// drafter's previous output), guesses the token after it. It reads the
    /// target's cached keys and values (its last own-KV layer of the same
    /// kind) and, as in Gemma's reference, every guess uses the position the
    /// chosen token will take. Returns (guess logits, next hidden state).
    pub fn draft(
        &self,
        target: &Model,
        cache: &Cache,
        token: u32,
        h: &[f32],
    ) -> io::Result<(Vec<f32>, Vec<f32>)> {
        let c = &self.config;
        let t = &target.config;
        let pos = cache.len;
        let embd = target.matrix("token_embd.weight")?;
        let mut xh = vec![0.0f32; t.n_embd * 2];
        if h.len() != t.n_embd || !embd.take_row(token as usize, &mut xh[..t.n_embd]) {
            return Err(bad("draft input out of range".into()));
        }
        xh[..t.n_embd]
            .iter_mut()
            .for_each(|v| *v *= (t.n_embd as f32).sqrt());
        xh[t.n_embd..].copy_from_slice(h);
        let mut x = self
            .matmul("nextn.pre_projection.weight", &[xh])?
            .pop()
            .unwrap_or_default();
        let rope_factors = self.vector("rope_freqs.weight").ok();
        for il in 0..c.n_layer {
            let b = |name: &str| format!("blk.{il}.{name}.weight");
            let swa = c.swa[il];
            let d = if swa { c.head_swa } else { c.head_global };
            let base = if swa { c.base_swa } else { c.base_global };
            let factors = if swa { None } else { rope_factors };
            let speeds = rope_speeds(d, base);
            let mut hn = x.clone();
            rms_norm(&mut hn, Some(self.vector(&b("attn_norm"))?), c.eps);
            let mut q = self.matmul(&b("attn_q"), &[hn])?.pop().unwrap_or_default();
            let q_norm = self.vector(&b("attn_q_norm"))?;
            for head in q.chunks_exact_mut(d) {
                rms_norm(head, Some(q_norm), c.eps);
                rope(head, pos, &speeds, factors);
            }
            let source = t.kv_layers - if swa { 2 } else { 1 };
            let td = if t.swa[source] {
                t.head_swa
            } else {
                t.head_global
            };
            if td != d || t.n_head_kv != c.n_head_kv {
                return Err(bad("drafter doesn't match the model".into()));
            }
            let first = if swa { pos.saturating_sub(c.n_swa) } else { 0 };
            let attn = self
                .attend(
                    &[q],
                    &cache.keys[source],
                    &cache.values[source],
                    (c.n_head, c.n_head_kv, d),
                    &[(first, pos)],
                )?
                .pop()
                .unwrap_or_default();
            let mut a = self
                .matmul(&b("attn_output"), &[attn])?
                .pop()
                .unwrap_or_default();
            rms_norm(&mut a, Some(self.vector(&b("post_attention_norm"))?), c.eps);
            x.iter_mut().zip(&a).for_each(|(x, a)| *x += a);
            let mut f = x.clone();
            rms_norm(&mut f, Some(self.vector(&b("ffn_norm"))?), c.eps);
            let gate = self
                .matmul(&b("ffn_gate"), std::slice::from_ref(&f))?
                .pop()
                .unwrap_or_default();
            let up = self.matmul(&b("ffn_up"), &[f])?.pop().unwrap_or_default();
            let mid: Vec<f32> = gate.iter().zip(&up).map(|(g, u)| gelu(*g) * u).collect();
            let mut down = self
                .matmul(&b("ffn_down"), &[mid])?
                .pop()
                .unwrap_or_default();
            rms_norm(&mut down, Some(self.vector(&b("post_ffw_norm"))?), c.eps);
            x.iter_mut().zip(&down).for_each(|(x, d)| *x += d);
            if let Ok(scale) = self.vector(&b("layer_output_scale"))
                && let Some(&s) = scale.first()
            {
                x.iter_mut().for_each(|v| *v *= s);
            }
        }
        rms_norm(&mut x, Some(self.vector("output_norm.weight")?), c.eps);
        let logits = self
            .matmul("token_embd.weight", std::slice::from_ref(&x))?
            .pop()
            .unwrap_or_default();
        let next = self
            .matmul("nextn.post_projection.weight", &[x])?
            .pop()
            .unwrap_or_default();
        Ok((logits, next))
    }
}
