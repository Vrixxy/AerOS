//! Models bigger than FAT32's 4 GiB file limit are stored in parts,
//! `<name>.000`, `<name>.001`, ..., read back to back as one file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAX_PARTS: usize = 64;

fn missing(path: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{path} not found (nor {path}.000)"),
    )
}

/// The files holding `path`: the file itself, or its numbered parts.
pub fn parts(path: &str) -> io::Result<Vec<PathBuf>> {
    let whole = Path::new(path);
    if whole.is_file() {
        return Ok(vec![whole.to_path_buf()]);
    }
    let list: Vec<PathBuf> = (0..MAX_PARTS)
        .map(|index| PathBuf::from(format!("{path}.{index:03}")))
        .take_while(|part| part.is_file())
        .collect();
    if list.is_empty() {
        return Err(missing(path));
    }
    Ok(list)
}

pub fn exists(path: &str) -> bool {
    parts(path).is_ok()
}

/// Reads (and seeks in) the parts as one file.
pub struct Parts {
    parts: Vec<Part>,
    total: u64,
    position: u64,
}

/// A part stays open once it has been read from: reading jumps between parts.
struct Part {
    path: PathBuf,
    /// Where it starts in the whole.
    start: u64,
    /// The open file and how far into it the next read is.
    file: Option<(File, u64)>,
}

/// `read` at a place, in one system call.
fn read_place(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, offset);
}

impl Parts {
    /// Fills `buf` from `position` on.
    pub fn read_exact_at(&mut self, position: u64, buf: &mut [u8]) -> io::Result<()> {
        let index = self
            .parts
            .iter()
            .rposition(|part| part.start <= position)
            .unwrap_or(0);
        if let Some(Part {
            start,
            file: Some((file, at)),
            ..
        }) = self.parts.get_mut(index)
        {
            // Windows moves the file's own position along, so it is unknown.
            *at = u64::MAX;
            if read_place(file, buf, position - *start)? == buf.len() {
                return Ok(());
            }
        }
        // Not open yet, or across two parts.
        self.seek(SeekFrom::Start(position))?;
        self.read_exact(buf)
    }
}

impl Read for Parts {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.position < self.total && !buf.is_empty() {
            let position = self.position;
            let Some(index) = self.parts.iter().rposition(|part| part.start <= position) else {
                return Ok(0);
            };
            let next = self.parts.get(index + 1).map_or(self.total, |p| p.start);
            let part = &mut self.parts[index];
            let offset = position - part.start;
            let (file, at) = match &mut part.file {
                Some(open) => open,
                closed => closed.insert((File::open(&part.path)?, 0)),
            };
            if *at != offset {
                file.seek(SeekFrom::Start(offset))?;
                *at = offset;
            }
            let count = file.read(buf)? as u64;
            if count > 0 {
                *at += count;
                self.position += count;
                return Ok(count as usize);
            }
            // The part is shorter than it was: skip to the next one.
            if next <= position {
                return Ok(0);
            }
            self.position = next;
        }
        Ok(0)
    }
}

impl Seek for Parts {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(delta) => self.total.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.position = target;
        Ok(target)
    }
}

/// A reader over the whole model and its total length.
pub fn open(path: &str) -> io::Result<(Parts, u64)> {
    let mut start = 0u64;
    let mut list = Vec::new();
    for part in parts(path)? {
        let len = part.metadata()?.len();
        list.push(Part {
            path: part,
            start,
            file: None,
        });
        start = start
            .checked_add(len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "model too large"))?;
    }
    Ok((
        Parts {
            parts: list,
            total: start,
            position: 0,
        },
        start,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> io::Result<Vec<u8>> {
        let (mut file, total) = open(path)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        assert_eq!(data.len() as u64, total);
        Ok(data)
    }

    #[test]
    fn parts_read_back_as_one_file() {
        let dir = std::env::temp_dir().join(format!("aero-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("model.gguf");
        let base = base.to_str().unwrap();
        let bytes: Vec<u8> = (0..10_000u32).map(|i| (i * 7) as u8).collect();
        for (index, chunk) in bytes.chunks(4096).enumerate() {
            std::fs::write(format!("{base}.{index:03}"), chunk).unwrap();
        }
        assert_eq!(parts(base).unwrap().len(), 3);
        assert_eq!(read(base).unwrap(), bytes);
        let (mut reader, total) = open(base).unwrap();
        let mut streamed = Vec::new();
        reader.read_to_end(&mut streamed).unwrap();
        assert_eq!((streamed, total), (bytes.clone(), bytes.len() as u64));
        reader.seek(SeekFrom::Start(4090)).unwrap();
        let mut across = [0u8; 12];
        reader.read_exact(&mut across).unwrap();
        assert_eq!(&across, &bytes[4090..4102]);
        assert_eq!(reader.seek(SeekFrom::Current(-2)).unwrap(), 4100);
        // Back into a part that is open already, then on from there.
        for start in [10u64, 8_300, 4_000, 11, 4_097, 0] {
            reader.seek(SeekFrom::Start(start)).unwrap();
            let mut piece = [0u8; 700];
            reader.read_exact(&mut piece).unwrap();
            assert_eq!(piece, bytes[start as usize..start as usize + 700]);
            reader.read_exact_at(8_300 - start, &mut piece).unwrap();
            assert_eq!(piece, bytes[8_300 - start as usize..9_000 - start as usize]);
        }
        std::fs::write(base, b"whole").unwrap();
        assert_eq!(read(base).unwrap(), b"whole");
        assert!(read(&format!("{base}-none")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
