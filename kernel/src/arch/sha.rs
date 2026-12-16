//! SHA-256 with the processor's own instructions. The kernel is built without
//! vector registers, so this is one block of assembly that puts back every
//! register it borrows from the program that is running.

use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicU8, Ordering};

const BORROWED: usize = 11;
/// Blocks done with interrupts off at a time (4 KiB, a few microseconds).
const RUN: usize = 64;
const BYTE_ORDER: [u8; 16] = [3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12];

/// Whether the processor has the instructions and its registers are set up.
pub fn available() -> bool {
    static KNOWN: AtomicU8 = AtomicU8::new(0);
    match KNOWN.load(Ordering::Relaxed) {
        0 if super::fpu::context_state_bytes() == 0 => false,
        0 => {
            let (ssse3, sse41) = (1 << 9, 1 << 19);
            let has = __cpuid(1).ecx & (ssse3 | sse41) == ssse3 | sse41
                && __cpuid(0).eax >= 7
                && __cpuid_count(7, 0).ebx & 1 << 29 != 0;
            KNOWN.store(1 + u8::from(has), Ordering::Relaxed);
            has
        }
        known => known == 2,
    }
}

/// Four rounds: adds the round constants to the words in `$words`.
macro_rules! rounds {
    ($words:literal, $constants:literal) => {
        concat!(
            "movdqu xmm0, [{k} + ",
            $constants,
            " * 16]\n",
            "paddd xmm0, ",
            $words,
            "\n",
            "sha256rnds2 xmm2, xmm1\n",
            "pshufd xmm0, xmm0, 0x0e\n",
            "sha256rnds2 xmm1, xmm2\n",
        )
    };
}

/// Takes the next four words from the block.
macro_rules! first {
    ($words:literal, $index:literal) => {
        concat!(
            "movdqu ",
            $words,
            ", [{blocks} + ",
            $index,
            " * 16]\n",
            "pshufb ",
            $words,
            ", xmm10\n",
            rounds!($words, $index),
        )
    };
}

/// Works the next four words out of the last sixteen, over the oldest four.
macro_rules! next {
    ($a:literal, $b:literal, $c:literal, $d:literal, $constants:literal) => {
        concat!(
            "sha256msg1 ",
            $a,
            ", ",
            $b,
            "\n",
            "movdqa xmm7, ",
            $d,
            "\n",
            "palignr xmm7, ",
            $c,
            ", 4\n",
            "paddd ",
            $a,
            ", xmm7\n",
            "sha256msg2 ",
            $a,
            ", ",
            $d,
            "\n",
            rounds!($a, $constants),
        )
    };
}

/// Runs whole blocks through `state`. False, with nothing done, when the
/// processor can't or `blocks` is not whole blocks.
pub fn compress(state: &mut [u32; 8], blocks: &[u8], constants: &[u32; 64]) -> bool {
    if !available() || !blocks.len().is_multiple_of(64) {
        return false;
    }
    for run in blocks.chunks(RUN * 64) {
        let mut borrowed = [0u8; BORROWED * 16];
        let _off = super::InterruptsOff::new();
        // SAFETY: the instructions exist (`available`). Reads `run` (`count`
        // blocks of 64 bytes), `constants` and `BYTE_ORDER`, writes `state`
        // and `borrowed`; xmm0 to xmm10 are put back as they were.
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
                "movdqu [{save} + 128], xmm8",
                "movdqu [{save} + 144], xmm9",
                "movdqu [{save} + 160], xmm10",
                "movdqu xmm10, [{order}]",
                "movdqu xmm7, [{state}]",
                "movdqu xmm2, [{state} + 16]",
                "pshufd xmm7, xmm7, 0xb1",
                "pshufd xmm2, xmm2, 0x1b",
                "movdqa xmm1, xmm7",
                "palignr xmm1, xmm2, 8",
                "pblendw xmm2, xmm7, 0xf0",
                "2:",
                "movdqa xmm8, xmm1",
                "movdqa xmm9, xmm2",
                first!("xmm3", "0"),
                first!("xmm4", "1"),
                first!("xmm5", "2"),
                first!("xmm6", "3"),
                next!("xmm3", "xmm4", "xmm5", "xmm6", "4"),
                next!("xmm4", "xmm5", "xmm6", "xmm3", "5"),
                next!("xmm5", "xmm6", "xmm3", "xmm4", "6"),
                next!("xmm6", "xmm3", "xmm4", "xmm5", "7"),
                next!("xmm3", "xmm4", "xmm5", "xmm6", "8"),
                next!("xmm4", "xmm5", "xmm6", "xmm3", "9"),
                next!("xmm5", "xmm6", "xmm3", "xmm4", "10"),
                next!("xmm6", "xmm3", "xmm4", "xmm5", "11"),
                next!("xmm3", "xmm4", "xmm5", "xmm6", "12"),
                next!("xmm4", "xmm5", "xmm6", "xmm3", "13"),
                next!("xmm5", "xmm6", "xmm3", "xmm4", "14"),
                next!("xmm6", "xmm3", "xmm4", "xmm5", "15"),
                "paddd xmm1, xmm8",
                "paddd xmm2, xmm9",
                "add {blocks}, 64",
                "dec {count}",
                "jnz 2b",
                "pshufd xmm1, xmm1, 0x1b",
                "pshufd xmm2, xmm2, 0xb1",
                "movdqa xmm7, xmm1",
                "pblendw xmm7, xmm2, 0xf0",
                "palignr xmm2, xmm1, 8",
                "movdqu [{state}], xmm7",
                "movdqu [{state} + 16], xmm2",
                "movdqu xmm0, [{save}]",
                "movdqu xmm1, [{save} + 16]",
                "movdqu xmm2, [{save} + 32]",
                "movdqu xmm3, [{save} + 48]",
                "movdqu xmm4, [{save} + 64]",
                "movdqu xmm5, [{save} + 80]",
                "movdqu xmm6, [{save} + 96]",
                "movdqu xmm7, [{save} + 112]",
                "movdqu xmm8, [{save} + 128]",
                "movdqu xmm9, [{save} + 144]",
                "movdqu xmm10, [{save} + 160]",
                save = in(reg) borrowed.as_mut_ptr(),
                order = in(reg) BYTE_ORDER.as_ptr(),
                state = in(reg) state.as_mut_ptr(),
                blocks = inout(reg) run.as_ptr() => _,
                count = inout(reg) run.len() / 64 => _,
                k = in(reg) constants.as_ptr(),
                options(nostack),
            );
        }
    }
    true
}

/// Whether a run over several blocks leaves the borrowed registers alone.
#[cfg(feature = "boot-test")]
pub fn keeps_registers(constants: &[u32; 64]) -> bool {
    if !available() {
        return true;
    }
    let before = [0x5a5a_1234_8765_0f0fu64, 0x1122_3344_5566_7788];
    let (mut low, mut high) = ([0u64; 2], [0u64; 2]);
    let mut kept = [0u8; 32];
    let _off = super::InterruptsOff::new();
    // SAFETY: borrows xmm1 and xmm10 with interrupts off and puts them back;
    // the buffers are this function's own.
    unsafe {
        asm!(
            "movdqu [{kept}], xmm1", "movdqu [{kept} + 16], xmm10",
            "movdqu xmm1, [{value}]", "movdqu xmm10, [{value}]",
            kept = in(reg) kept.as_mut_ptr(), value = in(reg) before.as_ptr(),
            options(nostack, preserves_flags),
        );
    }
    let ran = compress(&mut [0; 8], &[7; 192], constants);
    // SAFETY: as above.
    unsafe {
        asm!(
            "movdqu [{low}], xmm1", "movdqu [{high}], xmm10",
            "movdqu xmm1, [{kept}]", "movdqu xmm10, [{kept} + 16]",
            low = in(reg) low.as_mut_ptr(), high = in(reg) high.as_mut_ptr(),
            kept = in(reg) kept.as_ptr(),
            options(nostack, preserves_flags),
        );
    }
    ran && low == before && high == before
}
