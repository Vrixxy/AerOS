//! Gemma 4's eyes: a picture cut into 16 x 16 patches, read by a small
//! transformer, every 3 x 3 patches averaged into one "word" the language
//! model takes like any other (docs/AERO_BRAIN.md, "Pictures").

use std::io;
use std::sync::Arc;

use crate::kernels::{HEAD, Keys};
use crate::model::{Model, Rows2, rms_norm, rope_speeds};
use crate::pool::Pool;

const PATCH: usize = 16;
/// Patches averaged into one word, along each side.
const MERGE: usize = 3;
const CELL: usize = PATCH * MERGE;
const WIDTH: usize = 768;
const HEADS: usize = 12;
const EPS: f32 = 1e-6;
const ROPE_BASE: f32 = 100.0;
/// Positions along one side that the model knows.
const POSITIONS: usize = 10_240;
/// Words one picture may become (the model was trained on 70 to 1120).
const WORDS_MIN: usize = 70;
const WORDS_MAX: usize = 1120;
/// Longest side of a picture taken in.
pub const SIDE_MAX: usize = 4096;

/// 8-bit RGB, row by row from the top.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl Picture {
    pub fn new(width: usize, height: usize, rgb: Vec<u8>) -> io::Result<Picture> {
        let sides = 1..=SIDE_MAX;
        if !sides.contains(&width) || !sides.contains(&height) || rgb.len() != width * height * 3 {
            return Err(bad("the picture's size is wrong"));
        }
        Ok(Picture { width, height, rgb })
    }

    /// A binary PPM (P6, 8 bits), for tests from the command line.
    pub fn from_ppm(bytes: &[u8]) -> io::Result<Picture> {
        let mut at = 0;
        let mut fields = Vec::new();
        while fields.len() < 4 {
            let start = at
                + bytes[at.min(bytes.len())..]
                    .iter()
                    .position(|b| !b.is_ascii_whitespace())
                    .ok_or_else(|| bad("not a PPM picture"))?;
            let len = bytes[start..]
                .iter()
                .position(u8::is_ascii_whitespace)
                .ok_or_else(|| bad("not a PPM picture"))?;
            fields.push(String::from_utf8_lossy(&bytes[start..start + len]).into_owned());
            at = start + len;
        }
        let number = |i: usize| fields[i].parse::<usize>().unwrap_or(0);
        if fields[0] != "P6" || number(3) != 255 {
            return Err(bad("not an 8-bit P6 picture"));
        }
        let data = bytes.get(at + 1..).unwrap_or(&[]).to_vec();
        Picture::new(number(1), number(2), data)
    }
}

/// Cells across and down for a picture worth at most `words` words, its shape
/// kept as well as whole cells allow.
fn cells(width: usize, height: usize, words: usize) -> (usize, usize) {
    let words = words.clamp(WORDS_MIN, WORDS_MAX);
    let (w, h) = (width as f32 / CELL as f32, height as f32 / CELL as f32);
    let near = |v: f32| (v.round() as usize).max(1);
    let (columns, rows) = (near(w), near(h));
    if columns * rows > words {
        let shrink = (w * h / words as f32).sqrt();
        let fit = |v: f32| ((v / shrink) as usize).clamp(1, words);
        let (columns, rows) = (fit(w), fit(h));
        // A very long thin picture: one side is a single cell.
        (columns.min(words / rows), rows)
    } else if columns * rows < WORDS_MIN {
        let grow = (WORDS_MIN as f32 / (w * h)).sqrt();
        let fit = |v: f32| ((v * grow).ceil() as usize).clamp(1, WORDS_MAX);
        let (columns, rows) = (fit(w), fit(h));
        (columns.min(WORDS_MAX / rows).max(1), rows)
    } else {
        (columns, rows)
    }
}

/// For each of `to` samples: the first of the `from` it is made of and their
/// weights (a triangle, widened when shrinking, so nothing is skipped).
fn taps(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = from as f32 / to as f32;
    let reach = scale.max(1.0);
    (0..to)
        .map(|i| {
            let centre = (i as f32 + 0.5) * scale;
            let first = (centre - reach).floor().max(0.0) as usize;
            let last = ((centre + reach).ceil() as usize).min(from);
            let mut weights: Vec<f32> = (first..last)
                .map(|p| (1.0 - ((p as f32 + 0.5 - centre) / reach).abs()).max(0.0))
                .collect();
            let sum: f32 = weights.iter().sum();
            weights.iter_mut().for_each(|w| *w /= sum.max(1e-6));
            (first, weights)
        })
        .collect()
}

/// The picture at `width` x `height` as -1..=1, three values to a pixel.
fn resize(picture: &Picture, width: usize, height: usize) -> Vec<f32> {
    let across = taps(picture.width, width);
    let mut rows = vec![0.0f32; picture.height * width * 3];
    for (row, out) in picture
        .rgb
        .chunks_exact(picture.width * 3)
        .zip(rows.chunks_exact_mut(width * 3))
    {
        for ((first, weights), pixel) in across.iter().zip(out.chunks_exact_mut(3)) {
            for (source, weight) in row[first * 3..].chunks_exact(3).zip(weights) {
                for (p, s) in pixel.iter_mut().zip(source) {
                    *p += f32::from(*s) * weight;
                }
            }
        }
    }
    let mut out = vec![0.0f32; width * height * 3];
    let line = width * 3;
    for ((first, weights), row) in taps(picture.height, height)
        .iter()
        .zip(out.chunks_exact_mut(line))
    {
        for (source, weight) in rows[first * line..].chunks_exact(line).zip(weights) {
            row.iter_mut()
                .zip(source)
                .for_each(|(o, s)| *o += s * weight);
        }
        row.iter_mut()
            .for_each(|v| *v = (*v / 127.5 - 1.0).clamp(-1.0, 1.0));
    }
    out
}

pub struct Eyes {
    model: Model,
    pool: Arc<Pool>,
    layers: usize,
}

impl Eyes {
    pub fn load(path: &str, pool: Arc<Pool>) -> io::Result<Eyes> {
        let mut model = Model::load_eyes(path, pool.clone())?;
        let layers = model.config.n_layer;
        let sizes = [
            ("v.patch_embd.weight", PATCH * PATCH * 3 * WIDTH),
            ("v.position_embd.weight", WIDTH * POSITIONS * 2),
        ];
        for (name, size) in sizes {
            if model.vector(name)?.len() != size {
                return Err(bad("the picture model has another shape"));
            }
        }
        model.wake()?;
        Ok(Eyes {
            model,
            pool,
            layers,
        })
    }

    /// `W x` with the inputs and results held to the range the layer was
    /// trained with.
    fn linear(&self, name: &str, mut xs: Rows2) -> io::Result<Rows2> {
        let limit = |end: &str| {
            self.model
                .vector(&format!("{name}.{end}"))
                .ok()
                .and_then(|v| v.first().copied())
        };
        let hold = |rows: &mut Rows2, ends: (Option<f32>, Option<f32>)| {
            if let (Some(low), Some(high)) = ends
                && low <= high
            {
                rows.iter_mut()
                    .flatten()
                    .for_each(|v| *v = v.clamp(low, high));
            }
        };
        hold(&mut xs, (limit("input_min"), limit("input_max")));
        let mut ys = self.model.matmul(&format!("{name}.weight"), &xs)?;
        hold(&mut ys, (limit("output_min"), limit("output_max")));
        Ok(ys)
    }

    fn normed(&self, xs: &Rows2, name: &str) -> io::Result<Rows2> {
        let weight = self.model.vector(name)?;
        let mut out = xs.clone();
        out.iter_mut().for_each(|x| rms_norm(x, Some(weight), EPS));
        Ok(out)
    }

    /// Every patch looks at every other, head by head.
    fn attend(&self, q: &Rows2, k: &Rows2, v: &Rows2) -> io::Result<Rows2> {
        /// Patches a worker takes at a time.
        const SOME: usize = 32;
        let heads: Option<Vec<Keys>> = (0..HEADS).map(|head| Keys::new(k, v, head)).collect();
        let heads = heads.ok_or_else(|| bad("picture rows of the wrong width"))?;
        let mut out = vec![vec![0.0f32; WIDTH]; q.len()];
        let work = std::sync::Mutex::new(out.chunks_mut(SOME).zip(q.chunks(SOME)));
        self.pool.run(&|_| {
            let mut scores = Vec::new();
            loop {
                let next = work.lock().unwrap_or_else(|e| e.into_inner()).next();
                let Some((out, q)) = next else {
                    break;
                };
                for (keys, head) in heads.iter().zip(0..) {
                    let at = head * HEAD..(head + 1) * HEAD;
                    for (out, q) in out.iter_mut().zip(q) {
                        if let Some(Ok(query)) = q.get(at.clone()).map(<&[f32; HEAD]>::try_from) {
                            out[at.clone()].copy_from_slice(&keys.look_up(query, &mut scores));
                        }
                    }
                }
            }
        });
        Ok(out)
    }

    /// The picture as at most `words` rows for the language model.
    pub fn see(&self, picture: &Picture, words: usize) -> io::Result<Rows2> {
        let (columns, rows) = cells(picture.width, picture.height, words);
        let (across, down) = (columns * MERGE, rows * MERGE);
        let pixels = resize(picture, across * PATCH, down * PATCH);
        let patch = self.model.vector("v.patch_embd.weight")?;
        let place = self.model.vector("v.position_embd.weight")?;
        let (place_x, place_y) = place.split_at(WIDTH * POSITIONS);
        let mut xs: Rows2 = Vec::with_capacity(across * down);
        let mut flat = vec![0.0f32; PATCH * PATCH * 3];
        for row in 0..down {
            for column in 0..across {
                // The weights are stored colour by colour.
                for y in 0..PATCH {
                    let at = ((row * PATCH + y) * across + column) * PATCH * 3;
                    for (x, pixel) in pixels[at..at + PATCH * 3].chunks_exact(3).enumerate() {
                        for (c, v) in pixel.iter().enumerate() {
                            flat[(c * PATCH + y) * PATCH + x] = *v;
                        }
                    }
                }
                let px = &place_x[column * WIDTH..(column + 1) * WIDTH];
                let py = &place_y[row * WIDTH..(row + 1) * WIDTH];
                xs.push(
                    patch
                        .chunks_exact(flat.len())
                        .zip(px.iter().zip(py))
                        .map(|(w, (x, y))| crate::voice::dot(w, &flat) + x + y)
                        .collect(),
                );
            }
        }
        // Half of each head turns with the column, half with the row. Every
        // head and layer turns alike, so the angles are worked out once.
        let speeds = rope_speeds(HEAD / 2, ROPE_BASE);
        let angles: Vec<Vec<(f32, f32)>> = (0..across.max(down))
            .map(|at| speeds.iter().map(|s| (at as f32 * s).sin_cos()).collect())
            .collect();
        let turn_half = |half: &mut [f32], at: usize| {
            let (a, b) = half.split_at_mut(HEAD / 4);
            for ((a, b), (sin, cos)) in a.iter_mut().zip(b).zip(&angles[at]) {
                (*a, *b) = (*a * cos - *b * sin, *a * sin + *b * cos);
            }
        };
        let turn = |rows: &mut Rows2, norm: Option<&[f32]>| {
            for (i, row) in rows.iter_mut().enumerate() {
                for head in row.chunks_exact_mut(HEAD) {
                    rms_norm(head, norm, EPS);
                    let (x, y) = head.split_at_mut(HEAD / 2);
                    turn_half(x, i % across);
                    turn_half(y, i / across);
                }
            }
        };
        for layer in 0..self.layers {
            let b = |name: &str| format!("v.blk.{layer}.{name}");
            let h = self.normed(&xs, &b("ln1.weight"))?;
            let mut q = self.linear(&b("attn_q"), h.clone())?;
            let mut k = self.linear(&b("attn_k"), h.clone())?;
            let mut v = self.linear(&b("attn_v"), h)?;
            turn(&mut q, Some(self.model.vector(&b("attn_q_norm.weight"))?));
            turn(&mut k, Some(self.model.vector(&b("attn_k_norm.weight"))?));
            for head in v.iter_mut().flat_map(|row| row.chunks_exact_mut(HEAD)) {
                rms_norm(head, None, EPS);
            }
            let seen = self.attend(&q, &k, &v)?;
            let out = self.linear(&b("attn_out"), seen)?;
            let out = self.normed(&out, &b("attn_post_norm.weight"))?;
            add(&mut xs, &out);
            let h = self.normed(&xs, &b("ln2.weight"))?;
            let gate = self.linear(&b("ffn_gate"), h.clone())?;
            let up = self.linear(&b("ffn_up"), h)?;
            let mid = self.model.gelu_times(gate, &up);
            let out = self.linear(&b("ffn_down"), mid)?;
            let out = self.normed(&out, &b("ffn_post_norm.weight"))?;
            add(&mut xs, &out);
        }
        let mut merged: Rows2 = vec![vec![0.0; WIDTH]; columns * rows];
        let share = (WIDTH as f32).sqrt() / (MERGE * MERGE) as f32;
        for (i, x) in xs.iter().enumerate() {
            let cell = i / across / MERGE * columns + i % across / MERGE;
            crate::voice::axpy(&mut merged[cell], x, share);
        }
        merged.iter_mut().for_each(|x| rms_norm(x, None, EPS));
        self.linear("mm.input_projection", merged)
    }
}

fn add(xs: &mut Rows2, more: &Rows2) {
    for (x, m) in xs.iter_mut().zip(more) {
        x.iter_mut().zip(m).for_each(|(x, m)| *x += m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_stay_in_bounds() {
        assert_eq!(cells(2880, 1800, 280), (21, 13));
        for (w, h) in [
            (1, 1),
            (4096, 1),
            (1, 4096),
            (4096, 4096),
            (640, 480),
            (48, 48),
        ] {
            for words in [0, 70, 140, 280, 5000] {
                let (columns, rows) = cells(w, h, words);
                assert!(columns >= 1 && rows >= 1, "{w}x{h} at {words}");
                assert!(columns * rows <= WORDS_MAX, "{w}x{h} at {words}");
            }
        }
    }

    #[test]
    fn resizing_keeps_colours() {
        let rgb = [200u8, 100, 0].repeat(50 * 30);
        let picture = Picture::new(50, 30, rgb).unwrap();
        for (w, h) in [(48, 48), (7, 5), (200, 100)] {
            for pixel in resize(&picture, w, h).chunks_exact(3) {
                for (v, want) in pixel.iter().zip([200.0, 100.0, 0.0]) {
                    assert!((v - (want / 127.5 - 1.0)).abs() < 1e-3);
                }
            }
        }
    }

    #[test]
    fn bad_pictures_are_refused() {
        assert!(Picture::new(2, 2, vec![0; 11]).is_err());
        assert!(Picture::new(0, 0, Vec::new()).is_err());
        assert!(Picture::new(SIDE_MAX + 1, 1, vec![0; (SIDE_MAX + 1) * 3]).is_err());
        for bytes in [
            &b""[..],
            b"P6",
            b"P6 1 1 255",
            b"P5 1 1 255 x",
            b"P6 9 9 255 abc",
        ] {
            assert!(Picture::from_ppm(bytes).is_err());
        }
        assert!(Picture::from_ppm(b"P6\n1 1\n255\nabc").is_ok());
    }
}
