//! The picture of the screen Aero asked to see: shrunk, held only until the
//! engine has read it, and never written to a disk.

use crate::framebuffer::FrameBuffer;
use crate::sync::TicketLock;

/// The largest picture: 16 by 10 of the 48-pixel cells Gemma sees in.
const WIDTH: usize = 768;
const HEIGHT: usize = 480;
const BYTES: usize = WIDTH * HEIGHT * 3;

struct Picture {
    rgb: [u8; BYTES],
    width: usize,
    height: usize,
    length: usize,
    sent: usize,
}

static PICTURE: TicketLock<Picture> = TicketLock::new(Picture {
    rgb: [0; BYTES],
    width: 0,
    height: 0,
    length: 0,
    sent: 0,
});

/// The size a screen is shrunk to: as large as fits, its shape kept.
fn fit(width: usize, height: usize) -> (usize, usize) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    if width * HEIGHT >= height * WIDTH {
        (WIDTH, (WIDTH * height / width).max(1))
    } else {
        ((HEIGHT * width / height).max(1), HEIGHT)
    }
}

/// Takes the picture: every pixel the average of those it stands for.
pub fn capture(frame: &FrameBuffer) -> bool {
    let (from_w, from_h) = (frame.width(), frame.height());
    let (width, height) = fit(from_w, from_h);
    let mut picture = PICTURE.lock();
    picture.sent = 0;
    picture.length = 0;
    if width == 0 {
        return false;
    }
    let pixels = picture.rgb.chunks_exact_mut(3).take(width * height);
    for (index, pixel) in pixels.enumerate() {
        let (x, y) = (index % width, index / width);
        let across = x * from_w / width..((x + 1) * from_w / width).max(x * from_w / width + 1);
        let down = y * from_h / height..((y + 1) * from_h / height).max(y * from_h / height + 1);
        let mut sum = [0u32; 3];
        let mut count = 0;
        for sy in down {
            for sx in across.clone() {
                if let Some(color) = frame.color_at(sx as i32, sy as i32) {
                    for (sum, part) in sum.iter_mut().zip([color.red, color.green, color.blue]) {
                        *sum += u32::from(part);
                    }
                    count += 1;
                }
            }
        }
        for (out, sum) in pixel.iter_mut().zip(sum) {
            *out = (sum / count.max(1)) as u8;
        }
    }
    (picture.width, picture.height) = (width, height);
    picture.length = width * height * 3;
    true
}

/// Hands the next bytes to `write`, which says how many it took, until it
/// takes none; true once all have gone (and the picture is wiped). `header`
/// is called first of all, with the size.
pub fn send(header: impl FnOnce(usize, usize), mut write: impl FnMut(&[u8]) -> usize) -> bool {
    let mut picture = PICTURE.lock();
    if picture.sent == 0 && picture.length != 0 {
        header(picture.width, picture.height);
    }
    while picture.sent < picture.length {
        let end = (picture.sent + 4_096).min(picture.length);
        let took = write(picture.rgb.get(picture.sent..end).unwrap_or(&[]));
        if took == 0 {
            return false;
        }
        picture.sent += took;
    }
    wipe(&mut picture);
    true
}

fn wipe(picture: &mut Picture) {
    picture.rgb.fill(0);
    picture.length = 0;
    picture.sent = 0;
}

/// Throws an unsent picture away. One partly sent has to go through, or the
/// engine would take the next question for the rest of it.
pub fn drop_unsent() {
    let mut picture = PICTURE.lock();
    if picture.sent == 0 {
        wipe(&mut picture);
    }
}

/// The engine is gone, and whatever it had read.
pub fn reset() {
    wipe(&mut PICTURE.lock());
}

pub fn waiting() -> bool {
    PICTURE.lock().length != 0
}

/// AEROS_AERO_LOOK: the sizes, and a picture sent through a narrow pipe.
#[cfg(feature = "boot-test")]
pub fn self_test(frame: &FrameBuffer) -> bool {
    let sizes = fit(2880, 1800) == (768, 480)
        && fit(1920, 1080) == (768, 432)
        && fit(1080, 1920) == (270, 480)
        && fit(1, 100_000).0 == 1
        && fit(0, 10) == (0, 0);
    let taken = capture(frame) && waiting();
    let (mut sum, mut total, mut headers, mut calls) = (0u64, 0usize, 0, 0);
    let mut done = false;
    for _ in 0..BYTES {
        let mut room = 5_000usize;
        done = send(
            |_, _| headers += 1,
            |bytes| {
                let took = bytes.len().min(room);
                room -= took;
                total += took;
                sum += bytes.iter().take(took).map(|&b| u64::from(b)).sum::<u64>();
                took
            },
        );
        calls += 1;
        if done {
            break;
        }
    }
    let sent = done
        && headers == 1
        && calls > 1
        && total == {
            let (w, h) = fit(frame.width(), frame.height());
            w * h * 3
        };
    let seen = sum > 0;
    let wiped = !waiting() && PICTURE.lock().rgb.iter().all(|&byte| byte == 0);
    let verified = sizes && taken && sent && seen && wiped;
    crate::serial::format(format_args!(
        "AEROS_AERO_LOOK sizes={sizes} taken={taken} sent={sent} seen={seen} wiped={wiped} verified={verified}\n"
    ));
    verified
}
