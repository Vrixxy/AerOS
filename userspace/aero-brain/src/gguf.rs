//! GGUF model files (the format llama.cpp writes): header, metadata and the
//! tensor table. Model files come from the network, so every count and
//! length is capped before it sizes anything, and a bad file is an error,
//! never a panic.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Seek, SeekFrom};

const MAGIC: u32 = 0x4655_4747; // "GGUF"
const MAX_STRING: u64 = 1 << 20;
const MAX_ARRAY: u64 = 1 << 22;
const MAX_TENSORS: u64 = 1 << 16;
const MAX_KEYS: u64 = 1 << 16;
const MAX_DIMS: u32 = 4;

#[derive(Debug, Clone)]
pub enum Value {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    Str(String),
    U64(u64),
    I64(i64),
    F64(f64),
    Array(Vec<Value>),
}

impl Value {
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::U8(v) => Some(v as u64),
            Value::U16(v) => Some(v as u64),
            Value::U32(v) => Some(v as u64),
            Value::U64(v) => Some(v),
            Value::I8(v) => u64::try_from(v).ok(),
            Value::I16(v) => u64::try_from(v).ok(),
            Value::I32(v) => u64::try_from(v).ok(),
            Value::I64(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Value::F32(v) => Some(v),
            Value::F64(v) => Some(v as f32),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// ggml element types this engine knows the block layout of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DType {
    F32,
    F16,
    Q4_0,
    Q8_0,
    BF16,
    Other(u32),
}

impl DType {
    fn from_raw(raw: u32) -> Self {
        match raw {
            0 => DType::F32,
            1 => DType::F16,
            2 => DType::Q4_0,
            8 => DType::Q8_0,
            30 => DType::BF16,
            other => DType::Other(other),
        }
    }

    /// (values per block, bytes per block), or None if unsupported.
    pub fn block(self) -> Option<(u64, u64)> {
        match self {
            DType::F32 => Some((1, 4)),
            DType::F16 | DType::BF16 => Some((1, 2)),
            DType::Q4_0 => Some((32, 18)),
            DType::Q8_0 => Some((32, 34)),
            DType::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tensor {
    pub name: String,
    pub dims: Vec<u64>,
    pub dtype: DType,
    /// Offset from the start of the data section.
    pub offset: u64,
    /// Bytes, when the type is known.
    pub size: Option<u64>,
}

impl Tensor {
    pub fn elements(&self) -> Option<u64> {
        self.dims
            .iter()
            .try_fold(1u64, |acc, &d| acc.checked_mul(d))
    }
}

pub struct Gguf {
    pub version: u32,
    pub meta: BTreeMap<String, Value>,
    pub tensors: Vec<Tensor>,
    /// File offset where tensor data starts.
    pub data_start: u64,
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

struct Reader<R> {
    inner: R,
}

impl<R: Read> Reader<R> {
    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut buf = [0u8; N];
        self.inner.read_exact(&mut buf)?;
        Ok(buf)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn string(&mut self) -> io::Result<String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(bad("string too long"));
        }
        let mut buf = vec![0u8; len as usize];
        self.inner.read_exact(&mut buf)?;
        String::from_utf8(buf).map_err(|_| bad("string is not UTF-8"))
    }

    fn value(&mut self, kind: u32, depth: u8) -> io::Result<Value> {
        Ok(match kind {
            0 => Value::U8(self.bytes::<1>()?[0]),
            1 => Value::I8(self.bytes::<1>()?[0] as i8),
            2 => Value::U16(u16::from_le_bytes(self.bytes()?)),
            3 => Value::I16(i16::from_le_bytes(self.bytes()?)),
            4 => Value::U32(self.u32()?),
            5 => Value::I32(i32::from_le_bytes(self.bytes()?)),
            6 => Value::F32(f32::from_le_bytes(self.bytes()?)),
            7 => Value::Bool(self.bytes::<1>()?[0] != 0),
            8 => Value::Str(self.string()?),
            9 => {
                if depth > 0 {
                    return Err(bad("nested arrays"));
                }
                let inner = self.u32()?;
                let count = self.u64()?;
                if count > MAX_ARRAY {
                    return Err(bad("array too long"));
                }
                let mut items = Vec::with_capacity(count as usize);
                for _ in 0..count {
                    items.push(self.value(inner, depth + 1)?);
                }
                Value::Array(items)
            }
            10 => Value::U64(self.u64()?),
            11 => Value::I64(i64::from_le_bytes(self.bytes()?)),
            12 => Value::F64(f64::from_le_bytes(self.bytes()?)),
            _ => return Err(bad("unknown value type")),
        })
    }
}

impl Gguf {
    /// Reads the header, metadata and tensor table; tensor data is not read.
    pub fn read<R: BufRead + Seek>(source: R, file_len: u64) -> io::Result<Self> {
        let mut r = Reader { inner: source };
        if r.u32()? != MAGIC {
            return Err(bad("not a GGUF file"));
        }
        let version = r.u32()?;
        if !(2..=3).contains(&version) {
            return Err(bad("unsupported GGUF version"));
        }
        let tensor_count = r.u64()?;
        let key_count = r.u64()?;
        if tensor_count > MAX_TENSORS || key_count > MAX_KEYS {
            return Err(bad("too many tensors or keys"));
        }
        let mut meta = BTreeMap::new();
        for _ in 0..key_count {
            let key = r.string()?;
            let kind = r.u32()?;
            let value = r.value(kind, 0)?;
            meta.insert(key, value);
        }
        let mut tensors = Vec::with_capacity(tensor_count as usize);
        for _ in 0..tensor_count {
            let name = r.string()?;
            let n_dims = r.u32()?;
            if n_dims == 0 || n_dims > MAX_DIMS {
                return Err(bad("bad tensor rank"));
            }
            let mut dims = Vec::with_capacity(n_dims as usize);
            for _ in 0..n_dims {
                dims.push(r.u64()?);
            }
            let dtype = DType::from_raw(r.u32()?);
            let offset = r.u64()?;
            let mut tensor = Tensor {
                name,
                dims,
                dtype,
                offset,
                size: None,
            };
            if let (Some((per, bytes)), Some(count)) = (dtype.block(), tensor.elements()) {
                if !count.is_multiple_of(per) {
                    return Err(bad("tensor size is not a whole number of blocks"));
                }
                tensor.size = (count / per).checked_mul(bytes);
            }
            tensors.push(tensor);
        }
        let alignment = meta
            .get("general.alignment")
            .and_then(Value::as_u64)
            .unwrap_or(32);
        if alignment == 0 || alignment > 1 << 16 || !alignment.is_power_of_two() {
            return Err(bad("bad alignment"));
        }
        let here = r.inner.stream_position()?;
        let data_start = here
            .checked_add(alignment - 1)
            .ok_or_else(|| bad("file too large"))?
            / alignment
            * alignment;
        for tensor in &tensors {
            if !tensor.offset.is_multiple_of(alignment) {
                return Err(bad("tensor not aligned"));
            }
            if let Some(size) = tensor.size {
                let end = data_start
                    .checked_add(tensor.offset)
                    .and_then(|start| start.checked_add(size))
                    .ok_or_else(|| bad("tensor past the end"))?;
                if end > file_len {
                    return Err(bad("tensor past the end of the file"));
                }
            }
        }
        r.inner.seek(SeekFrom::Start(data_start))?;
        Ok(Gguf {
            version,
            meta,
            tensors,
            data_start,
        })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.meta.get(key)
    }
}
