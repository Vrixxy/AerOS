//! Pixel runs through SSE2. The kernel's target has no vector instructions of
//! its own, so the compiler can't use them in the loops every frame is made
//! of. Like `arch::sha`, each run borrows the registers it needs with
//! interrupts off and puts them back: they hold a program's values.

use core::arch::asm;

/// Pixels per run, so interrupts are off for a microsecond or so at a time.
const RUN: usize = 1024;

/// Sets every pixel of `row`.
pub fn fill(row: &mut [u32], value: u32) {
    // SAFETY: writes exactly `row`; SSE registers are not touched.
    unsafe {
        asm!(
            "rep stosd",
            inout("rcx") row.len() => _,
            inout("rdi") row.as_mut_ptr() => _,
            in("eax") value,
            options(nostack, preserves_flags),
        );
    }
}

/// Blends one colour (8-bit channels in the low three bytes) over `row`:
/// `(pixel * (255 - alpha) + color * alpha) / 255` per channel, rounded down.
pub fn blend(row: &mut [u32], color: u32, alpha: u8) {
    let alpha = u64::from(alpha);
    let inverse = (255 - alpha) * 0x0000_0001_0001_0001;
    let channel = |shift: u32| u64::from(color >> shift & 0xff) * alpha;
    let added = channel(0) | channel(8) << 16 | channel(16) << 32;
    for run in row.chunks_mut(RUN) {
        let whole = run.len() & !3;
        let (wide, rest) = run.split_at_mut(whole);
        if !wide.is_empty() {
            let mut borrowed = [0u8; 7 * 16];
            let _off = super::InterruptsOff::new();
            // SAFETY: SSE2 is part of x86-64. Reads and writes `wide` (a
            // multiple of four pixels); xmm0 to xmm6 are put back.
            unsafe {
                asm!(
                    "movdqu [{save}], xmm0",
                    "movdqu [{save} + 16], xmm1",
                    "movdqu [{save} + 32], xmm2",
                    "movdqu [{save} + 48], xmm3",
                    "movdqu [{save} + 64], xmm4",
                    "movdqu [{save} + 80], xmm5",
                    "movdqu [{save} + 96], xmm6",
                    "movq xmm0, {added}",
                    "punpcklqdq xmm0, xmm0",
                    "movq xmm1, {inverse}",
                    "punpcklqdq xmm1, xmm1",
                    "pcmpeqw xmm2, xmm2",
                    "psrlw xmm2, 15",
                    "pxor xmm3, xmm3",
                    "2:",
                    "movdqu xmm4, [{at}]",
                    "movdqa xmm5, xmm4",
                    "punpcklbw xmm4, xmm3",
                    "punpckhbw xmm5, xmm3",
                    "pmullw xmm4, xmm1",
                    "pmullw xmm5, xmm1",
                    "paddw xmm4, xmm0",
                    "paddw xmm5, xmm0",
                    // x / 255 = (x + 1 + (x >> 8)) >> 8 for every x here.
                    "movdqa xmm6, xmm4",
                    "psrlw xmm6, 8",
                    "paddw xmm4, xmm6",
                    "paddw xmm4, xmm2",
                    "psrlw xmm4, 8",
                    "movdqa xmm6, xmm5",
                    "psrlw xmm6, 8",
                    "paddw xmm5, xmm6",
                    "paddw xmm5, xmm2",
                    "psrlw xmm5, 8",
                    "packuswb xmm4, xmm5",
                    "movdqu [{at}], xmm4",
                    "add {at}, 16",
                    "sub {left}, 4",
                    "jnz 2b",
                    "movdqu xmm0, [{save}]",
                    "movdqu xmm1, [{save} + 16]",
                    "movdqu xmm2, [{save} + 32]",
                    "movdqu xmm3, [{save} + 48]",
                    "movdqu xmm4, [{save} + 64]",
                    "movdqu xmm5, [{save} + 80]",
                    "movdqu xmm6, [{save} + 96]",
                    save = in(reg) borrowed.as_mut_ptr(),
                    added = in(reg) added,
                    inverse = in(reg) inverse,
                    at = inout(reg) wide.as_mut_ptr() => _,
                    left = inout(reg) whole => _,
                    options(nostack),
                );
            }
        }
        for pixel in rest {
            *pixel = over(*pixel, color, alpha as u32);
        }
    }
}

/// Blends `values` (0xAARRGGBB, the top byte being coverage) over `row`.
/// False, with nothing done, when the lengths differ.
pub fn blend_covered(row: &mut [u32], values: &[u32]) -> bool {
    if row.len() != values.len() {
        return false;
    }
    for (run, values) in row.chunks_mut(RUN).zip(values.chunks(RUN)) {
        let whole = run.len() & !3;
        let (wide, rest) = run.split_at_mut(whole);
        if !wide.is_empty() {
            let mut borrowed = [0u8; 8 * 16];
            let _off = super::InterruptsOff::new();
            // SAFETY: SSE2 is part of x86-64. Reads `values`, reads and
            // writes `wide` (both `whole` pixels); xmm0 to xmm7 are put back.
            unsafe {
                asm!(
                    "movdqu [{save}], xmm0",
                    "movdqu [{save} + 16], xmm1",
                    "movdqu [{save} + 32], xmm2",
                    "movdqu [{save} + 48], xmm3",
                    "movdqu [{save} + 64], xmm4",
                    "movdqu [{save} + 80], xmm5",
                    "movdqu [{save} + 96], xmm6",
                    "movdqu [{save} + 112], xmm7",
                    "pxor xmm7, xmm7",
                    "2:",
                    "movdqu xmm0, [{from}]",
                    // Four pixels outside the shape are common: next.
                    "movdqa xmm1, xmm0",
                    "psrld xmm1, 24",
                    "pcmpeqd xmm1, xmm7",
                    "pmovmskb {mask:e}, xmm1",
                    "cmp {mask:e}, 0xffff",
                    "je 3f",
                    "movdqu xmm2, [{at}]",
                    "movdqa xmm1, xmm0",
                    "movdqa xmm3, xmm2",
                    "punpcklbw xmm0, xmm7",
                    "punpckhbw xmm1, xmm7",
                    "punpcklbw xmm2, xmm7",
                    "punpckhbw xmm3, xmm7",
                    "pshuflw xmm4, xmm0, 0xff",
                    "pshufhw xmm4, xmm4, 0xff",
                    "pshuflw xmm5, xmm1, 0xff",
                    "pshufhw xmm5, xmm5, 0xff",
                    "pmullw xmm0, xmm4",
                    "pmullw xmm1, xmm5",
                    "pcmpeqw xmm6, xmm6",
                    "psrlw xmm6, 8",
                    "pxor xmm4, xmm6",
                    "pxor xmm5, xmm6",
                    "pmullw xmm2, xmm4",
                    "pmullw xmm3, xmm5",
                    "paddw xmm0, xmm2",
                    "paddw xmm1, xmm3",
                    "psrlw xmm6, 7",
                    "movdqa xmm2, xmm0",
                    "psrlw xmm2, 8",
                    "paddw xmm0, xmm2",
                    "paddw xmm0, xmm6",
                    "psrlw xmm0, 8",
                    "movdqa xmm3, xmm1",
                    "psrlw xmm3, 8",
                    "paddw xmm1, xmm3",
                    "paddw xmm1, xmm6",
                    "psrlw xmm1, 8",
                    "packuswb xmm0, xmm1",
                    "pslld xmm0, 8",
                    "psrld xmm0, 8",
                    "movdqu [{at}], xmm0",
                    "3:",
                    "add {at}, 16",
                    "add {from}, 16",
                    "sub {left}, 4",
                    "jnz 2b",
                    "movdqu xmm0, [{save}]",
                    "movdqu xmm1, [{save} + 16]",
                    "movdqu xmm2, [{save} + 32]",
                    "movdqu xmm3, [{save} + 48]",
                    "movdqu xmm4, [{save} + 64]",
                    "movdqu xmm5, [{save} + 80]",
                    "movdqu xmm6, [{save} + 96]",
                    "movdqu xmm7, [{save} + 112]",
                    save = in(reg) borrowed.as_mut_ptr(),
                    from = inout(reg) values.as_ptr() => _,
                    at = inout(reg) wide.as_mut_ptr() => _,
                    left = inout(reg) whole => _,
                    mask = out(reg) _,
                    options(nostack),
                );
            }
        }
        for (pixel, value) in rest.iter_mut().zip(values.iter().skip(whole)) {
            if value >> 24 != 0 {
                *pixel = over(*pixel, *value, value >> 24);
            }
        }
    }
    true
}

/// One pixel of `blend`, the way the vector loops must round it.
pub fn over(pixel: u32, color: u32, alpha: u32) -> u32 {
    let inverse = 255 - alpha;
    let channel = |shift: u32| {
        (((pixel >> shift & 0xff) * inverse + (color >> shift & 0xff) * alpha) / 255) << shift
    };
    channel(0) | channel(8) | channel(16)
}

/// The vector loops against the plain arithmetic: every alpha, odd lengths.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    let noise = |index: u32| index.wrapping_mul(0x9e37_79b9) ^ index.rotate_left(13);
    let mut kept = true;
    let mut base = [0u32; 1031];
    let mut colors = [0u32; 1031];
    for (index, (pixel, color)) in base.iter_mut().zip(colors.iter_mut()).enumerate() {
        *pixel = noise(index as u32 + 1) & 0xff_ffff;
        *color = noise(index as u32 + 5_000);
    }
    for alpha in 0..=255u8 {
        let mut row = base;
        let length = base.len() - usize::from(alpha & 7);
        blend(&mut row[..length], colors[0] & 0xff_ffff, alpha);
        kept &= row
            .iter()
            .zip(&base)
            .enumerate()
            .all(|(index, (now, was))| {
                *now == if index < length {
                    over(*was, colors[0], u32::from(alpha))
                } else {
                    *was
                }
            });
    }
    let mut row = base;
    kept &= blend_covered(&mut row, &colors);
    kept &= row
        .iter()
        .zip(base.iter().zip(&colors))
        .all(|(now, (was, color))| *now == over(*was, *color, color >> 24));
    fill(&mut row[3..900], 0x12_3456);
    kept && row[2] != 0x12_3456
        && row[3..900].iter().all(|pixel| *pixel == 0x12_3456)
        && row[900] != 0x12_3456
}
