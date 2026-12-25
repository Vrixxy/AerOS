//! Deterministic mutation fuzzing of the kernel's untrusted-input parsers.
//! Every input is derived from a fixed seed, so a failure is reproducible; the
//! check is that nothing panics or hangs, and a panic in the kernel halts the
//! boot, which fails the boot-test.

use crate::sync::TicketLock;

const PNG_CORPUS: &[u8] = include_bytes!("../../assets/test/png-corpus.bin");
const JPEG_SEED: &[u8] = include_bytes!("../../assets/test/photo-small.jpg");
/// A leaf (RSA, signed by the CA), an EC P-256 CA and a self-signed Ed25519
/// certificate, each as `u32` length, 4 bytes padding, DER.
const X509_CORPUS: &[u8] = include_bytes!("../../assets/test/x509-corpus.bin");
const ELF_SEEDS: [&[u8]; 2] = [
    include_bytes!("../../assets/userspace/aeros-init"),
    include_bytes!("../../assets/userspace/aeros-fork-probe"),
];

const SCRATCH_BYTES: usize = 40 * 1024;
static SCRATCH: TicketLock<[u8; SCRATCH_BYTES]> = TicketLock::new([0; SCRATCH_BYTES]);

pub struct FuzzReport {
    pub iterations: u32,
    pub elapsed_ms: u64,
    pub verified: bool,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }
}

/// Copies `seed` into `buffer`, corrupts a few bytes (mostly near the start,
/// where headers live) and sometimes truncates it. Returns the new length.
fn mutate(rng: &mut Rng, seed: &[u8], buffer: &mut [u8]) -> usize {
    let length = seed.len().min(buffer.len());
    buffer[..length].copy_from_slice(&seed[..length]);
    for _ in 0..1 + rng.below(6) {
        let window = if rng.below(10) < 7 {
            length.min(128)
        } else {
            length
        };
        let at = rng.below(window);
        buffer[at] = match rng.below(4) {
            0 => 0,
            1 => 0xff,
            2 => buffer[at] ^ (1 << rng.below(8)),
            _ => rng.next() as u8,
        };
    }
    if rng.below(10) < 3 {
        rng.below(length + 1)
    } else {
        length
    }
}

fn png_cases() -> impl Iterator<Item = &'static [u8]> {
    let mut at = 0usize;
    core::iter::from_fn(move || {
        if at + 8 > PNG_CORPUS.len() {
            return None;
        }
        let length = u32::from_le_bytes([
            PNG_CORPUS[at],
            PNG_CORPUS[at + 1],
            PNG_CORPUS[at + 2],
            PNG_CORPUS[at + 3],
        ]) as usize;
        let file = PNG_CORPUS.get(at + 8..at + 8 + length)?;
        at += 8 + length;
        Some(file)
    })
}

pub fn run() -> FuzzReport {
    let started = crate::time::monotonic_nanoseconds();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut iterations = 0u32;
    let mut scratch = SCRATCH.lock();

    for _ in 0..30_000 {
        let seed = ELF_SEEDS[rng.below(ELF_SEEDS.len())];
        let length = mutate(&mut rng, seed, &mut scratch[..]);
        let _ = crate::elf::ElfImage::parse(&scratch[..length]);
        let _ = crate::compat::inspect(&scratch[..length]);
        iterations += 1;
    }

    let mut cases = [&[][..]; 64];
    let mut case_count = 0;
    for case in png_cases() {
        if case_count < cases.len() {
            cases[case_count] = case;
            case_count += 1;
        }
    }
    for _ in 0..3000 {
        if case_count == 0 {
            break;
        }
        let seed = cases[rng.below(case_count)];
        let length = mutate(&mut rng, seed, &mut scratch[..]);
        let _ = crate::image::decode(&scratch[..length]);
        iterations += 1;
    }

    for _ in 0..100 {
        let length = mutate(&mut rng, JPEG_SEED, &mut scratch[..]);
        let _ = crate::image::decode(&scratch[..length]);
        iterations += 1;
    }
    // The seed's quantisation, frame, Huffman and scan headers sit at
    // 100..720, past `mutate`'s usual window: aim there, and mostly cut the
    // scan short so each round stays quick.
    for _ in 0..400 {
        let keep = if rng.below(4) == 0 {
            JPEG_SEED.len()
        } else {
            720 + rng.below(4096)
        };
        let length = keep.min(JPEG_SEED.len()).min(scratch.len());
        scratch[..length].copy_from_slice(&JPEG_SEED[..length]);
        for _ in 0..1 + rng.below(4) {
            let at = 100 + rng.below(620);
            scratch[at] = match rng.below(4) {
                0 => 0,
                1 => 0xff,
                2 => scratch[at] ^ (1 << rng.below(8)),
                _ => rng.next() as u8,
            };
        }
        let _ = crate::image::decode(&scratch[..length]);
        iterations += 1;
    }

    // BMP: 4x3 top-down at 8 bits with a two-colour palette; the header's
    // sizes and offsets are the target, and the depth is often swapped so
    // every row reader runs.
    let mut bmp = [0u8; 74];
    bmp[..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&74u32.to_le_bytes());
    bmp[10..14].copy_from_slice(&62u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&4i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&(-3i32).to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&8u16.to_le_bytes());
    bmp[46..50].copy_from_slice(&2u32.to_le_bytes());
    bmp[58..62].copy_from_slice(&[255, 255, 255, 0]);
    bmp[62..74].copy_from_slice(&[0, 1, 0, 1, 1, 0, 1, 0, 0, 0, 1, 1]);
    for _ in 0..3_000 {
        let length = mutate(&mut rng, &bmp, &mut scratch[..]);
        if rng.below(2) == 0 {
            scratch[28] = [1, 4, 8, 16, 24, 32][rng.below(6)];
            scratch[29] = 0;
        }
        let _ = crate::image::decode(&scratch[..length]);
        iterations += 1;
    }

    // ZIP files: the list of contents, and the data of what it names.
    let zip_seed = include_bytes!("../../assets/test/foreign.zip");
    if let Some(mut stream) = crate::inflate::Stream::new() {
        for _ in 0..6_000 {
            let length = mutate(&mut rng, zip_seed, &mut scratch[..]);
            let bytes = &scratch[..length];
            let _ = crate::zip::far_list(bytes);
            stream.restart();
            while let Ok(piece) = stream.step(bytes, true) {
                if piece.done || piece.data.is_empty() {
                    break;
                }
            }
            iterations += 1;
            let Ok(crate::zip::Found::List(list)) = crate::zip::find_list(bytes, 0) else {
                continue;
            };
            let names = usize::try_from(list.at).ok().and_then(|at| bytes.get(at..));
            for entry in crate::zip::entries(names.unwrap_or(&[]), &list).unwrap_or_default() {
                let header = usize::try_from(entry.at)
                    .ok()
                    .and_then(|at| bytes.get(at..));
                let _ = crate::zip::data_at(header.unwrap_or(&[]), entry.at);
            }
        }
    }

    // Aero's commands: letters and spaces mostly, so words come out.
    for _ in 0..20_000 {
        let length = rng.below(120);
        for byte in scratch[..length].iter_mut() {
            *byte = b"abcdefghijklmnopqrstuvwxyz    0123456789%'-.?"[rng.below(45)];
        }
        if let Ok(text) = core::str::from_utf8(&scratch[..length])
            && let Some(sentence) = crate::aero_commands::Sentence::new(text)
        {
            let _ = sentence.command();
        }
        iterations += 1;
    }

    for _ in 0..20_000 {
        let length = 1 + rng.below(512);
        for byte in scratch[..length].iter_mut() {
            *byte = rng.next() as u8;
        }
        let _ = crate::antivirus::scan_bytes(&scratch[..length]);
        let _ = crate::image::decode(&scratch[..length]);
        iterations += 1;
    }

    for _ in 0..80_000 {
        let length = rng.below(160);
        for byte in scratch[..length].iter_mut() {
            *byte = rng.next() as u8;
        }
        if length >= 38 && rng.below(4) != 0 {
            scratch[12] = 0x08;
            scratch[13] = 0x00;
            scratch[14] = 0x40 | (rng.next() as u8 & 0x0f);
            scratch[23] = [6, 17, 1][rng.below(3)];
        }
        let _ = crate::firewall::blocks(&scratch[..length]);
        iterations += 1;
    }

    // GPT and FAT boot sectors as the data-partition scan reads them.
    for _ in 0..3000 {
        let mut disk = [0u8; 8 * 512];
        let header = 512;
        disk[header..header + 8].copy_from_slice(b"EFI PART");
        disk[header + 12..header + 16].copy_from_slice(&92u32.to_le_bytes());
        disk[header + 24..header + 32].copy_from_slice(&1u64.to_le_bytes());
        disk[header + 32..header + 40].copy_from_slice(&7u64.to_le_bytes());
        disk[header + 40..header + 48].copy_from_slice(&3u64.to_le_bytes());
        disk[header + 48..header + 56].copy_from_slice(&6u64.to_le_bytes());
        disk[header + 72..header + 80].copy_from_slice(&2u64.to_le_bytes());
        disk[header + 80..header + 84].copy_from_slice(&4u32.to_le_bytes());
        disk[header + 84..header + 88].copy_from_slice(&128u32.to_le_bytes());
        for byte in disk[1024..1536].iter_mut() {
            *byte = rng.next() as u8;
        }
        for _ in 0..1 + rng.below(8) {
            let at = 512 + rng.below(1024);
            disk[at] = rng.next() as u8;
        }
        if rng.below(2) == 0 {
            let entries = !crate::crc32::update(u32::MAX, &disk[1024..1536]);
            disk[header + 88..header + 92].copy_from_slice(&entries.to_le_bytes());
            disk[header + 16..header + 20].fill(0);
            let crc = !crate::crc32::update(u32::MAX, &disk[header..header + 92]);
            disk[header + 16..header + 20].copy_from_slice(&crc.to_le_bytes());
        }
        let _ = crate::partition::inspect_gpt_with(8, |lba, out| {
            let start = (lba as usize).saturating_mul(512);
            match disk.get(start..start.saturating_add(512)) {
                Some(bytes) => {
                    out.copy_from_slice(bytes);
                    true
                }
                None => false,
            }
        });
        let mut sector = [0u8; 512];
        for byte in sector.iter_mut() {
            *byte = rng.next() as u8;
        }
        sector[510] = 0x55;
        sector[511] = 0xaa;
        sector[11..13].copy_from_slice(&512u16.to_le_bytes());
        sector[13] = 1 << rng.below(8);
        sector[16] = 1 + rng.below(4) as u8;
        let _ = crate::datapart::fat_volume(&sector);
        iterations += 1;
    }

    for _ in 0..5000 {
        let mut program = [crate::seccomp::Instruction::EMPTY; crate::seccomp::MAX_INSTRUCTIONS];
        let length = 1 + rng.below(crate::seccomp::MAX_INSTRUCTIONS);
        for slot in program[..length].iter_mut() {
            let code = [
                0x00u16, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x15, 0x20, 0x25, 0x35, 0x45,
                0x54, 0x61, 0x64, 0x74, 0x94, 0xa4, 0x16, 0x87, 0x07, 0x80,
            ][rng.below(23)];
            *slot = crate::seccomp::Instruction {
                code: code
                    | if rng.below(4) == 0 {
                        rng.next() as u16 & 0xf8
                    } else {
                        0
                    },
                jt: rng.below(6) as u8,
                jf: rng.below(6) as u8,
                k: if rng.below(3) == 0 {
                    rng.next() as u32
                } else {
                    rng.below(70) as u32
                },
            };
        }
        if rng.below(2) == 0 {
            program[length - 1].code = 0x06;
        }
        if let Some(filter) = crate::seccomp::Filter::new(&program[..length]) {
            let data = crate::seccomp::data_bytes(
                rng.next() as u32,
                rng.next(),
                &[
                    rng.next(),
                    rng.next(),
                    rng.next(),
                    rng.next(),
                    rng.next(),
                    rng.next(),
                ],
            );
            let _ = crate::seccomp::run(&filter, &data);
        }
        iterations += 1;
    }

    const LINE_ALPHABET: &[u8] = b"abcXYZ019 /._-~'\"\\|<>$*?;&=\t#";
    let mut line = [0u8; 96];
    for _ in 0..30_000 {
        let length = rng.below(line.len());
        for byte in line[..length].iter_mut() {
            *byte = LINE_ALPHABET[rng.below(LINE_ALPHABET.len())];
        }
        if let Ok(text) = core::str::from_utf8(&line[..length]) {
            let _ = crate::shell::fuzz_line(text);
            let _ = crate::vfs::metadata(text);
            let _ = crate::vfs::symlink_metadata(text);
        }
        iterations += 1;
    }

    for _ in 0..40 {
        let mut key = [0u8; 32];
        let mut signature = [0u8; 64];
        for byte in key.iter_mut().chain(signature.iter_mut()) {
            *byte = rng.next() as u8;
        }
        let length = rng.below(300);
        for byte in scratch[..length].iter_mut() {
            *byte = rng.next() as u8;
        }
        let _ = crate::ed25519::verify(&key, &scratch[..length], &signature);
        iterations += 1;
    }

    use crate::pkg_vectors as vectors;
    let package_seeds: [&[u8]; 5] = [
        vectors::V1,
        vectors::V2,
        vectors::V3,
        vectors::BAD_HASH,
        vectors::TRAVERSAL,
    ];
    for _ in 0..6_000 {
        let seed = package_seeds[rng.below(package_seeds.len())];
        let length = mutate(&mut rng, seed, &mut scratch[..]);
        crate::pkg::fuzz_header(&scratch[..length]);
        iterations += 1;
    }

    let mut proc_ok = true;
    let alphabet = b"/proc/self/sys/kernel/vm.0123456789meminfo-";
    let mut path = [0u8; 48];
    for _ in 0..1_500 {
        let length = 1 + rng.below(path.len() - 5);
        let start = if rng.below(2) == 0 { 5 } else { 0 };
        path[..5].copy_from_slice(if rng.below(4) == 0 {
            b"/sys/"
        } else {
            b"/proc"
        });
        for byte in path[start..start + length].iter_mut() {
            *byte = alphabet[rng.below(alphabet.len())];
        }
        let text = core::str::from_utf8(&path[..start + length]).unwrap_or("/");
        let mapped = crate::procfs::resolve(text);
        match mapped {
            Some(mapped) => {
                let target = mapped.as_str();
                proc_ok &= crate::procfs::is_virtual_path(text)
                    && (target.is_empty()
                        || (target.starts_with("/tmp/.proc") || target.starts_with("/tmp/.sys"))
                            && !target.split('/').any(|part| part == ".."));
            }
            None => proc_ok &= !crate::procfs::is_virtual_path(text),
        }
        iterations += 1;
    }

    // A USB device writes its own descriptors: a HID mouse report descriptor
    // and a configuration (interface, HID, endpoint), mutated.
    const HID_SEEDS: [&[u8]; 2] = [
        &[
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
            0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
            0x75, 0x05, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81,
            0x25, 0x7f, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xc0, 0xc0,
        ],
        &[
            0x09, 0x02, 0x22, 0x00, 0x01, 0x01, 0x00, 0xa0, 0x32, 0x09, 0x04, 0x00, 0x00, 0x01,
            0x03, 0x00, 0x00, 0x00, 0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x34, 0x00, 0x07,
            0x05, 0x81, 0x03, 0x04, 0x00, 0x0a,
        ],
    ];
    let mut report = [0u8; 64];
    for _ in 0..20_000 {
        let length = if rng.below(4) == 0 {
            let length = rng.below(256);
            for byte in scratch[..length].iter_mut() {
                *byte = rng.next() as u8;
            }
            length
        } else {
            let seed = HID_SEEDS[rng.below(2)];
            mutate(&mut rng, seed, &mut scratch[..])
        };
        for byte in report.iter_mut() {
            *byte = rng.next() as u8;
        }
        scratch[length..length + 16].fill(0);
        crate::xhci::fuzz_descriptors(&scratch[..length + 16], &report);
        iterations += 1;
    }

    crate::net::fuzz_parse_tcp(|| rng.next(), 8_000);
    iterations += 8_000;

    iterations += fuzz_answers(&mut rng, &mut scratch[..], 2_000);
    let (beacons, beacon_seed_ok) = fuzz_beacons(&mut rng, &mut scratch[..], 4_000);
    iterations += beacons;

    const PAGE: &[u8] = b"<html><head><title>A &amp; B</title><style>p{}</style></head><body><h1>Head</h1>\
<p>Some <b>text</b> that wraps over a few lines.<script>x()</script></p><br>&lt;end&gt;</body></html>";
    for _ in 0..2_000 {
        let length = mutate(&mut rng, PAGE, &mut scratch[..]);
        crate::desktop::fuzz_page(&scratch[..length]);
        iterations += 1;
    }

    const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
4\r\nWiki\r\n5;ext=1\r\npedia\r\n10\r\n<p>a page</p>xyz\r\n0\r\n\r\n";
    for _ in 0..2_000 {
        let length = mutate(&mut rng, RESPONSE, &mut scratch[..]);
        crate::desktop::fuzz_page(&scratch[..length]);
        iterations += 1;
    }

    for _ in 0..3_000 {
        let seed = crate::kmod::fuzz_seed();
        let length = mutate(&mut rng, seed, &mut scratch[..]);
        crate::kmod::fuzz_inspect(&scratch[..length]);
        iterations += 1;
    }

    iterations += crate::syscall::fuzz_syscalls(&mut || rng.next(), 30_000);

    iterations += fuzz_aerfs(&mut rng, 120);
    iterations += fuzz_fatfs(&mut rng, 150);
    iterations += fuzz_boot_fat(&mut rng, 150);
    let (gate_closed, gate_opened) = ninep_sign_in_gate();
    crate::serial::format(format_args!(
        "AEROS_NINEP_SIGNIN before_sign_in_closed={} after_sign_in_open={} verified={}\n",
        gate_closed,
        gate_opened,
        gate_closed && gate_opened
    ));
    let ninep = fuzz_ninep(&mut rng, &mut scratch[..], 300);
    let (cache_round_trip, cache_survived) = fuzz_store_cache(&mut rng, &mut scratch[..], 2_000);
    crate::serial::format(format_args!(
        "AEROS_STORE_CACHE_FUZZ round_trip={} survived={} verified={}\n",
        cache_round_trip,
        cache_survived,
        cache_round_trip && cache_survived
    ));
    iterations += 2_000;
    let offers = fuzz_linux_offer(&mut rng, 2_000) && fuzz_linux_space(&mut rng, 4_000);
    crate::serial::format(format_args!("AEROS_LINUX_OFFER_FUZZ verified={offers}\n"));
    let ends = fuzz_linux_app_end(&mut rng, 2_000);
    crate::serial::format(format_args!("AEROS_LINUX_APP_END_FUZZ verified={ends}\n"));
    let songs = fuzz_linux_song(&mut rng, 2_000);
    crate::serial::format(format_args!("AEROS_LINUX_SONG_FUZZ verified={songs}\n"));
    iterations += 4_000;
    let aml_started = crate::time::monotonic_nanoseconds();
    let (aml_tables, aml_methods) = fuzz_aml(&mut rng, &mut scratch[..], 300);
    let (aml_nesting, aml_stack) = crate::acpi_ns::nesting_self_test(&mut scratch[..]);
    let (aml_calls, aml_calls_stack) = crate::acpi_ns::calls_self_test();
    let aml_bits = crate::acpi_ns::bits_self_test();
    crate::serial::format(format_args!(
        "AEROS_AML_BITS find_set_left_32bit={} verified={}\n",
        aml_bits, aml_bits
    ));
    let aml_ok = aml_tables == 300 && aml_nesting && aml_calls && aml_bits;
    crate::serial::format(format_args!(
        "AEROS_AML_FUZZ tables={} methods={} ms={} nesting_refused={} nesting_stack={} calls_12={} calls_stack={} budget={} verified={}\n",
        aml_tables,
        aml_methods,
        (crate::time::monotonic_nanoseconds() - aml_started) / 1_000_000,
        aml_nesting,
        aml_stack,
        aml_calls,
        aml_calls_stack,
        crate::aml::STACK_BUDGET,
        aml_ok
    ));
    iterations += aml_tables;
    let (wpa_completed, wpa_refused) = crate::wpa::handshake_fuzz(&mut || rng.next(), 3_000);
    crate::serial::format(format_args!(
        "AEROS_WPA_FUZZ handshake={} forgeries_refused={} verified={}\n",
        wpa_completed,
        wpa_refused,
        wpa_completed && wpa_refused
    ));
    iterations += 3_000;
    let x509 = fuzz_x509(&mut rng, &mut scratch[..], 3_000);
    crate::serial::format(format_args!(
        "AEROS_X509_FUZZ certificates={} chains={} real_chain={} only_signed={} verified={}\n",
        x509.certificates,
        x509.chains,
        x509.real_chain,
        x509.only_signed,
        x509.real_chain && x509.only_signed
    ));
    iterations += x509.certificates;
    let (handshakes, reached_decrypt) = fuzz_tls_server(&mut rng, &mut scratch[..], 200);
    crate::serial::format(format_args!(
        "AEROS_TLS_FUZZ handshakes={} reached_decrypt={} verified={}\n",
        handshakes, reached_decrypt, reached_decrypt
    ));
    iterations += handshakes;
    crate::serial::format(format_args!(
        "AEROS_NINEP_FUZZ messages={} session={} contained={} verified={}\n",
        ninep.messages, ninep.session, ninep.contained, ninep.verified
    ));
    iterations += ninep.messages;
    let slots_ok = filesystem_slots_refused();
    crate::serial::format(format_args!("AEROS_FAT_SLOTS verified={}\n", slots_ok));
    let cyclic_ok = cyclic_directory_terminates() && bad_first_cluster_refused() && slots_ok;
    FuzzReport {
        iterations,
        elapsed_ms: (crate::time::monotonic_nanoseconds() - started) / 1_000_000,
        verified: cyclic_ok
            && aml_ok
            && wpa_completed
            && wpa_refused
            && beacon_seed_ok
            && proc_ok
            && ninep.verified
            && gate_closed
            && gate_opened
            && cache_round_trip
            && cache_survived
            && x509.real_chain
            && x509.only_signed
            && reached_decrypt,
    }
}

/// Rule 12 for the ACPI interpreter: mutated copies of this machine's DSDT
/// (bytes anywhere past the header, sometimes cut short), loaded and every
/// method run. Returns the tables tried and the methods run.
fn fuzz_aml(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> (u32, u32) {
    let Some(seed) = crate::acpi_ns::dsdt() else {
        return (0, 0);
    };
    let (mut tables, mut methods) = (0, 0);
    for _ in 0..rounds {
        let length = seed.len().min(scratch.len());
        scratch[..length].copy_from_slice(&seed[..length]);
        let code = length.saturating_sub(36);
        for _ in 0..1 + rng.below(8) {
            let at = 36 + rng.below(code);
            if let Some(byte) = scratch.get_mut(at) {
                *byte = match rng.below(4) {
                    0 => 0,
                    1 => 0xff,
                    2 => *byte ^ (1 << rng.below(8)),
                    _ => rng.next() as u8,
                };
            }
        }
        let length = if rng.below(10) < 2 {
            36 + rng.below(code + 1)
        } else {
            length
        };
        methods += crate::acpi_ns::fuzz_table(&scratch[..length.min(scratch.len())]);
        tables += 1;
    }
    (tables, methods)
}

fn corpus_cases(corpus: &'static [u8]) -> impl Iterator<Item = &'static [u8]> {
    let mut at = 0usize;
    core::iter::from_fn(move || {
        let length = corpus
            .get(at..at.checked_add(4)?)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map(u32::from_le_bytes)? as usize;
        let start = at.checked_add(8)?;
        let file = corpus.get(start..start.checked_add(length)?)?;
        at = start + length;
        Some(file)
    })
}

static TLS_SESSION: TicketLock<crate::tls::client::Session> =
    TicketLock::new(crate::tls::client::Session::new());

/// A server that sends fixed bytes, a few at a time, and takes anything.
struct ReplayServer<'a> {
    bytes: &'a [u8],
    at: usize,
    step: usize,
}

impl crate::tls::client::Transport for ReplayServer<'_> {
    fn send(&mut self, _data: &[u8]) -> Result<(), crate::tls::client::Error> {
        Ok(())
    }

    fn receive(&mut self, buffer: &mut [u8]) -> Result<usize, crate::tls::client::Error> {
        let left = self.bytes.get(self.at..).unwrap_or(&[]);
        let count = left.len().min(buffer.len()).min(self.step);
        buffer[..count].copy_from_slice(&left[..count]);
        self.at += count;
        Ok(count)
    }
}

/// A server's first flight: a ServerHello (TLS 1.3, AES-128-GCM, an x25519
/// share or an X25519MLKEM768 one, echoing the session id a client with all-0x5a randomness sends),
/// a ChangeCipherSpec and an encrypted record that can't be opened.
fn tls_server_flight(quantum_safe: bool) -> alloc::vec::Vec<u8> {
    let mut hello = alloc::vec::Vec::new();
    hello.extend_from_slice(&[0x03, 0x03]);
    hello.extend_from_slice(&[0x42; 32]);
    hello.push(32);
    hello.extend_from_slice(&[0x5a; 32]);
    hello.extend_from_slice(&[0x13, 0x01, 0x00]);
    let mut share = alloc::vec::Vec::new();
    if quantum_safe {
        share.resize(crate::tls::mlkem::CIPHERTEXT_LEN, 0x6b);
    }
    share.push(9);
    share.extend_from_slice(&[0; 31]);
    let group: u16 = if quantum_safe { 0x11ec } else { 0x001d };
    let mut extensions = alloc::vec![0x00, 0x2b, 0x00, 0x02, 0x03, 0x04, 0x00, 0x33];
    extensions.extend_from_slice(&(share.len() as u16 + 4).to_be_bytes());
    extensions.extend_from_slice(&group.to_be_bytes());
    extensions.extend_from_slice(&(share.len() as u16).to_be_bytes());
    extensions.extend_from_slice(&share);
    hello.extend_from_slice(&(extensions.len() as u16).to_be_bytes());
    hello.extend_from_slice(&extensions);
    let mut message = alloc::vec![2, 0, (hello.len() >> 8) as u8, hello.len() as u8];
    message.extend_from_slice(&hello);
    let mut flight = alloc::vec![0x16, 0x03, 0x03];
    flight.extend_from_slice(&(message.len() as u16).to_be_bytes());
    flight.extend_from_slice(&message);
    flight.extend_from_slice(&[0x14, 0x03, 0x03, 0x00, 0x01, 0x01]);
    flight.extend_from_slice(&[0x17, 0x03, 0x03, 0x00, 0x20]);
    flight.extend_from_slice(&[0xc3; 32]);
    flight
}

/// TLS records come from any server or anyone in the middle (rule 6): the
/// client meets a mutated first flight, delivered in random-sized pieces.
/// The real flight must get as far as decrypting (so the round reaches the
/// record layer, the handshake reassembly and the ServerHello checks).
fn fuzz_tls_server(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> (u32, bool) {
    use crate::tls::client::{Config, Error};
    let config = Config {
        host: "example.com",
        now: 1_800_000_000,
        anchors: &[],
        random: |bytes| bytes.fill(0x5a),
    };
    let mut session = TLS_SESSION.lock();
    let mut handshakes = 0;
    let mut reached = true;
    for quantum_safe in [false, true] {
        let flight = tls_server_flight(quantum_safe);
        let mut server = ReplayServer {
            bytes: &flight,
            at: 0,
            step: 7,
        };
        reached &= session.connect(&mut server, &config).err() == Some(Error::Decrypt)
            && session.quantum_safe() == quantum_safe;
        handshakes += 1;
        for _ in 0..rounds / 2 {
            let length = mutate(rng, &flight, scratch);
            let mut server = ReplayServer {
                bytes: &scratch[..length],
                at: 0,
                step: 1 + rng.below(64),
            };
            let _ = session.connect(&mut server, &config);
            handshakes += 1;
        }
    }
    (handshakes, reached)
}

/// Wi-Fi beacons come from anyone in range (rule 6): a WPA2 access point's
/// beacon (SSID, rates, DS channel, TIM, RSN, HT, VHT, WMM) must parse, then
/// mutated ones may be dropped but never panic.
fn fuzz_beacons(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> (u32, bool) {
    let mut beacon = alloc::vec![0x80, 0, 0, 0];
    beacon.extend_from_slice(&[0xff; 6]);
    beacon.extend_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    beacon.extend_from_slice(&[0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    beacon.extend_from_slice(&[0x10, 0x00]);
    beacon.extend_from_slice(&[0; 8]);
    beacon.extend_from_slice(&[0x64, 0x00, 0x11, 0x04]);
    beacon.extend_from_slice(&[0, 6, b'A', b'e', b'r', b'O', b'S', b'!']);
    beacon.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
    beacon.extend_from_slice(&[3, 1, 6, 5, 4, 0, 1, 0, 0]);
    beacon.extend_from_slice(&[48, 20, 1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4]);
    beacon.extend_from_slice(&[1, 0, 0x00, 0x0f, 0xac, 2, 0x0c, 0x00]);
    beacon.extend_from_slice(&[45, 26, 0xef, 0x01, 0x17, 0xff, 0xff]);
    beacon.extend_from_slice(&[0; 21]);
    beacon.extend_from_slice(&[61, 22, 6, 0x05]);
    beacon.extend_from_slice(&[0; 20]);
    beacon.extend_from_slice(&[
        191, 12, 0x91, 0x59, 0x82, 0x0f, 0xea, 0xff, 0, 0, 0xea, 0xff, 0, 0,
    ]);
    beacon.extend_from_slice(&[192, 5, 1, 42, 0, 0, 0]);
    beacon.extend_from_slice(&[221, 7, 0x00, 0x50, 0xf2, 0x02, 0x01, 0x01, 0x00]);
    beacon.extend_from_slice(&[50, 4, 0x30, 0x48, 0x60, 0x6c]);
    let seed_ok = crate::mt7921::fuzz_beacon(&beacon);
    for _ in 0..rounds {
        let length = mutate(rng, &beacon, scratch);
        let _ = crate::mt7921::fuzz_beacon(&scratch[..length]);
    }
    (rounds, seed_ok)
}

struct X509Fuzz {
    certificates: u32,
    chains: u32,
    real_chain: bool,
    only_signed: bool,
}

/// Certificates come from any server or anyone in the middle (rule 6). The
/// real chain must verify (and refuse a wrong host); then mutated
/// certificates are parsed, matched and checked, and some put in a chain:
/// a chain may only verify if the leaf's signed part is the real one.
fn fuzz_x509(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> X509Fuzz {
    use crate::tls::x509::{self, Certificate, Error, TrustAnchor};
    let mut seeds = [&[][..]; 3];
    for (slot, case) in seeds.iter_mut().zip(corpus_cases(X509_CORPUS)) {
        *slot = case;
    }
    let [leaf, ca, ed] = seeds;
    let mut report = X509Fuzz {
        certificates: 0,
        chains: 0,
        real_chain: false,
        only_signed: true,
    };
    let (Ok(real_leaf), Ok(real_ca)) = (Certificate::parse(leaf), Certificate::parse(ca)) else {
        return report;
    };
    let anchors = [TrustAnchor {
        subject: real_ca.subject,
        spki: real_ca.spki,
    }];
    let now = real_leaf.not_before.saturating_add(60);
    report.real_chain = x509::verify_chain(&[leaf, ca], "example.com", now, &anchors).is_ok()
        && x509::verify_chain(&[leaf, ca], "www.example.org", now, &anchors).is_ok()
        && x509::verify_chain(&[leaf, ca], "10.0.0.1", now, &anchors).is_ok()
        && x509::verify_chain(&[leaf, ca], "example.net", now, &anchors).err()
            == Some(Error::HostName)
        && x509::verify_chain(
            &[leaf],
            "example.com",
            real_ca.not_before.saturating_sub(1),
            &anchors,
        )
        .is_err()
        && x509::verify_chain(&[ed], "ed.example.net", now, &anchors).err()
            == Some(Error::Untrusted)
        && Certificate::parse(ed).is_ok_and(|certificate| {
            x509::verify_signature(
                &certificate.key,
                certificate.algorithm,
                certificate.tbs,
                certificate.signature,
            )
        });

    for round in 0..rounds {
        let which = rng.below(seeds.len());
        let length = mutate(rng, seeds[which], scratch);
        let certificate = &scratch[..length];
        report.certificates += 1;
        if let Ok(parsed) = Certificate::parse(certificate) {
            let _ = parsed.check_time(now);
            let _ = parsed.matches_host("example.com");
            let _ = parsed.matches_host("a.example.org");
            let _ = parsed.matches_host("10.0.0.1");
            let _ = x509::parse_spki(parsed.spki);
            if round % 32 == 0 {
                let _ = x509::verify_signature(
                    &parsed.key,
                    parsed.algorithm,
                    parsed.tbs,
                    parsed.signature,
                );
            }
        }
        // Signature checks are slow; a few chains are enough.
        if which == 0 && round % 16 == 0 {
            report.chains += 1;
            if let Ok(verified) =
                x509::verify_chain(&[certificate, ca], "example.com", now, &anchors)
            {
                report.only_signed &=
                    verified.tbs == real_leaf.tbs && verified.signature == real_leaf.signature;
            }
        }
    }
    report
}

struct NinepFuzz {
    messages: u32,
    session: bool,
    contained: bool,
    verified: bool,
}

/// A 9P request, built field by field (little-endian, as on the wire).
struct NinepMessage(alloc::vec::Vec<u8>);

impl NinepMessage {
    fn new(kind: u8) -> Self {
        NinepMessage(alloc::vec![0, 0, 0, 0, kind, 0x21, 0x43])
    }

    fn n16(mut self, value: u16) -> Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn n32(mut self, value: u32) -> Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn n64(mut self, value: u64) -> Self {
        self.0.extend_from_slice(&value.to_le_bytes());
        self
    }

    fn text(self, value: &str) -> Self {
        let mut message = self.n16(value.len() as u16);
        message.0.extend_from_slice(value.as_bytes());
        message
    }

    fn data(mut self, value: &[u8]) -> Self {
        self = self.n32(value.len() as u32);
        self.0.extend_from_slice(value);
        self
    }

    fn done(mut self) -> alloc::vec::Vec<u8> {
        let size = self.0.len() as u32;
        self.0[..4].copy_from_slice(&size.to_le_bytes());
        self.0
    }
}

/// One whole guest session: make a folder and a file, write, read, resize,
/// list, rename, walk `..` at the top, delete. Fids: 0 the top, 1 the file,
/// 2 the folder, 3 a second walk.
fn ninep_session() -> [alloc::vec::Vec<u8>; 19] {
    type M = NinepMessage;
    [
        M::new(100).n32(8192).text("9P2000.L").done(),
        M::new(104)
            .n32(0)
            .n32(!0)
            .text("aeros")
            .text("")
            .n32(1000)
            .done(),
        M::new(72).n32(0).text("d").n32(0o755).n32(0).done(),
        M::new(110).n32(0).n32(2).n16(1).text("d").done(),
        M::new(110).n32(2).n32(1).n16(0).done(),
        M::new(14).n32(1).text("f").n32(2).n32(0o644).n32(0).done(),
        M::new(118).n32(1).n64(0).data(b"hello").done(),
        M::new(116).n32(1).n64(0).n32(64).done(),
        M::new(24).n32(1).n64(0x7ff).done(),
        M::new(26)
            .n32(1)
            .n32(8)
            .n32(0)
            .n32(0)
            .n32(0)
            .n64(2)
            .n64(0)
            .n64(0)
            .n64(0)
            .n64(0)
            .done(),
        M::new(12).n32(2).n32(0).done(),
        M::new(40).n32(2).n64(0).n32(4096).done(),
        M::new(74).n32(2).text("f").n32(2).text("g").done(),
        M::new(110)
            .n32(0)
            .n32(3)
            .n16(3)
            .text("..")
            .text("..")
            .text("d")
            .done(),
        M::new(8).n32(0).done(),
        M::new(76).n32(2).text("g").n32(0).done(),
        M::new(120).n32(1).done(),
        M::new(120).n32(3).done(),
        M::new(122).n32(2).done(),
    ]
}

/// A reply is well formed: its size field is its length, it answers the
/// request's tag with the matching reply kind or an error, and it fits the
/// largest message size the server ever offers.
fn ninep_reply_ok(request: &[u8], reply: &[u8]) -> bool {
    let (Some(kind), Some(tag)) = (request.get(4), request.get(5..7)) else {
        return reply.is_empty();
    };
    reply.len() >= 7
        && reply.len() <= crate::ninep::MAX_MSIZE as usize
        && reply.get(..4) == Some(&(reply.len() as u32).to_le_bytes()[..])
        && reply.get(5..7) == Some(tag)
        && reply
            .get(4)
            .is_some_and(|&reply_kind| reply_kind == 7 || reply_kind == kind.wrapping_add(1))
}

/// Keeps a mutated write offset or resize length that would make a scratch
/// file of megabytes small, so the round does not fill the heap that other
/// tests share; lengths past 1 GiB (always refused) stay as they are.
fn ninep_tame(message: &mut [u8]) {
    let at = match message.get(4) {
        Some(118) => 11,
        Some(26) => 27,
        _ => return,
    };
    let Some(field) = message.get_mut(at..at + 8) else {
        return;
    };
    let Ok(bytes) = <[u8; 8]>::try_from(&*field) else {
        return;
    };
    let value = u64::from_le_bytes(bytes);
    if (1 << 20..1 << 31).contains(&value) {
        field.copy_from_slice(&(value % (1 << 20)).to_le_bytes());
    }
}

fn tmp_names() -> alloc::vec::Vec<alloc::string::String> {
    let mut names = alloc::vec::Vec::new();
    if let Ok(descriptor) = crate::vfs::open_directory("/tmp") {
        while let Ok(Some(entry)) = crate::vfs::next_directory_entry(descriptor) {
            if let Some(name) = entry.name.get(..entry.name_len as usize) {
                names.push(alloc::string::String::from_utf8_lossy(name).into_owned());
            }
        }
        let _ = crate::vfs::close(descriptor);
    }
    names.sort();
    names
}

/// Empties `path` (and removes it unless `keep`), at most `depth` levels down.
fn remove_tree(path: &str, depth: u32, keep: bool) {
    use crate::vfs;
    let mut children = alloc::vec::Vec::new();
    if let Ok(descriptor) = vfs::open_directory(path) {
        while let Ok(Some(entry)) = vfs::next_directory_entry(descriptor) {
            let Some(name) = entry.name.get(..entry.name_len as usize) else {
                continue;
            };
            if name == b"." || name == b".." {
                continue;
            }
            if let Ok(name) = core::str::from_utf8(name) {
                children.push((alloc::format!("{}/{}", path, name), entry.kind == 4));
            }
        }
        let _ = vfs::close(descriptor);
    }
    for (child, directory) in children {
        if directory && depth > 0 {
            remove_tree(&child, depth - 1, false);
        } else {
            let _ = vfs::remove(&child, false);
        }
    }
    if !keep {
        let _ = vfs::remove(path, true);
    }
}

fn read_small(path: &str, out: &mut [u8]) -> Option<usize> {
    let descriptor = crate::vfs::open_file_raw(path).ok()?;
    let read = crate::vfs::read(descriptor, out).ok();
    let _ = crate::vfs::close(descriptor);
    read
}

/// First sectors of the files that give Linux more room.
fn fuzz_linux_space(rng: &mut Rng, rounds: u32) -> bool {
    let mut header = [0u8; 512];
    (0..rounds).all(|round| {
        for byte in header.iter_mut() {
            *byte = rng.next() as u8;
        }
        // Half of them get past the first checks.
        if round % 2 == 0 {
            header[..8].copy_from_slice(b"AERLNX01");
            header[8..24].fill(7);
            header[24..28].copy_from_slice(&2u32.to_le_bytes());
            header[32..40].copy_from_slice(&4096u64.to_le_bytes());
            header[56..58].copy_from_slice(&[0x53, 0xef]);
        }
        crate::linuxspace::fuzz(&header)
    })
}

/// The guest's offers (`svm::LinuxOffer`): a good one reads right, and any
/// bytes give plain text and numbers in range.
fn fuzz_linux_offer(rng: &mut Rng, rounds: u32) -> bool {
    use crate::svm::LinuxOffer;
    let mut record = [0u8; LinuxOffer::BYTES];
    for (slot, word) in record.chunks_exact_mut(4).zip([7u32, 1, 144, 40, 2, 1]) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    record[24..37].copy_from_slice(b"Google Chrome");
    record[72..78].copy_from_slice(b"a.deb\x07");
    let good = LinuxOffer::decode(&record);
    let mut verified = good.number == 7
        && good.kind == 1
        && good.megabytes == 144
        && good.percent == 40
        && good.ended == 2
        && good.good
        && good.name_str() == "Google Chrome"
        && good.file_str() == "a.deb"
        && good.result_str().is_empty();
    for _ in 0..rounds {
        for byte in record.iter_mut() {
            *byte = rng.next() as u8;
        }
        let offer = LinuxOffer::decode(&record);
        verified &= offer.percent <= 100
            && offer.megabytes <= 99_999
            && [offer.name_str(), offer.file_str(), offer.result_str()]
                .iter()
                .all(|text| text.bytes().all(|byte| (0x20..0x7f).contains(&byte)));
    }
    verified
}

/// How the guest says an app ended: the real lines are understood, broken
/// ones never crash it.
fn fuzz_linux_app_end(rng: &mut Rng, rounds: u32) -> bool {
    use crate::svm::app_end_of;
    let good = b"AEROS_LINUX_APP_END app=aeros-run code=1 after_s=3";
    let known = app_end_of(good) == Some((true, 3))
        && app_end_of(b"AEROS_LINUX_APP_END app=vlc code=0 after_s=90") == Some((false, 90))
        && app_end_of(b"AEROS_LINUX_APP_END app=gimp signal=11 after_s=2") == Some((true, 2))
        && app_end_of(b"AEROS_LINUX_APP_END app=x code=1").is_none()
        && app_end_of(b"x AEROS_LINUX_APP_END app=x code=1 after_s=1").is_none();
    for _ in 0..rounds {
        let mut line = *good;
        for _ in 0..1 + rng.below(6) {
            line[rng.below(good.len())] = rng.next() as u8;
        }
        let _ = app_end_of(&line[..rng.below(good.len() + 1)]);
    }
    known
}

/// The guest's songs (`svm::LinuxSong`), in the same way.
fn fuzz_linux_song(rng: &mut Rng, rounds: u32) -> bool {
    use crate::svm::LinuxSong;
    let mut record = [0u8; LinuxSong::BYTES];
    for (slot, word) in record.chunks_exact_mut(4).zip([1u32, 9, 1]) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    record[24..32].copy_from_slice(b"Low Tide");
    record[120..126].copy_from_slice(b"Name\x1bx");
    let good = LinuxSong::decode(&record);
    let mut verified = good.state == LinuxSong::PLAYING
        && good.number == 9
        && good.cover
        && good.title_str() == "Low Tide"
        && good.artist_str() == "Name";
    for _ in 0..rounds {
        for byte in record.iter_mut() {
            *byte = rng.next() as u8;
        }
        let song = LinuxSong::decode(&record);
        verified &= song.state <= LinuxSong::PAUSED
            && [song.title_str(), song.artist_str()]
                .iter()
                .all(|text| text.bytes().all(|byte| (0x20..0x7f).contains(&byte)));
    }
    verified
}

/// The saved Linux app list comes from disk (and from the guest before
/// that): a list round-trips, and `rounds` mutated files never panic, never
/// give more than the maximum and always leave each text field ended.
/// `(round_trip, survived)`.
fn fuzz_store_cache(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> (bool, bool) {
    use crate::store;
    use crate::svm::{LINUX_MAX_APPS, LinuxApp};
    let mut apps = [LinuxApp::EMPTY; 3];
    for (index, (name, exec)) in [
        ("Firefox", "aeros-firefox"),
        ("Mousepad", "mousepad"),
        ("Files", "thunar"),
    ]
    .iter()
    .enumerate()
    {
        apps[index].name[..name.len()].copy_from_slice(name.as_bytes());
        apps[index].exec[..exec.len()].copy_from_slice(exec.as_bytes());
    }
    let mut blob = alloc::vec::Vec::new();
    store::encode_cache(&apps, &mut blob);
    let mut out = [LinuxApp::EMPTY; LINUX_MAX_APPS];
    let round_trip = store::decode_cache(&blob, &mut out) == Some(3)
        && out[0].name_str() == "Firefox"
        && out[2].exec_str() == "thunar"
        && store::decode_cache(&blob[..blob.len() - 1], &mut out).is_none();
    let mut survived = true;
    for _ in 0..rounds {
        let length = mutate(rng, &blob, scratch);
        let mut out = [LinuxApp::EMPTY; LINUX_MAX_APPS];
        if let Some(count) = store::decode_cache(&scratch[..length], &mut out) {
            survived &= count <= LINUX_MAX_APPS
                && out[..count].iter().all(|app| {
                    app.name.last() == Some(&0)
                        && app.exec.last() == Some(&0)
                        && app.category.last() == Some(&0)
                });
        }
    }
    (round_trip, survived)
}

/// The reply kind (7 = refused) and, for a walk, how many names it got through.
fn ninep_ask(request: &[u8], reply: &mut alloc::vec::Vec<u8>) -> (u8, u16) {
    crate::ninep::serve(request, reply);
    let walked = reply
        .get(7..9)
        .map_or(0, |bytes| u16::from_le_bytes([bytes[0], bytes[1]]));
    (reply.get(4).copied().unwrap_or(0), walked)
}

/// Linux starts during the boot screen, before anyone signs in. Until then
/// the share shows only the standard folders, nothing inside them and no
/// other name, and creates nothing; after sign-in it serves the same files.
/// `(closed, opened)`.
fn ninep_sign_in_gate() -> (bool, bool) {
    use crate::{ninep, vfs};
    type M = NinepMessage;
    let dir = ninep::FUZZ_DIR;
    let secret = alloc::format!("{dir}/Documents/secret.txt");
    let closed_at_start = !crate::auth::session_open();
    let prepared = vfs::as_system(|| {
        remove_tree(dir, 8, false);
        vfs::create_directory(dir, 0o777).is_ok()
            && vfs::create_directory(&alloc::format!("{dir}/Documents"), 0o777).is_ok()
            && vfs::create_directory(&alloc::format!("{dir}/Private"), 0o777).is_ok()
            && vfs::open_file(&secret, true, true, false, 0o644, true).is_ok_and(|descriptor| {
                let written = vfs::write(descriptor, b"secret", false);
                let _ = vfs::close(descriptor);
                written == Ok(6)
            })
    });
    ninep::fuzz_root(true);
    let mut reply = alloc::vec::Vec::new();
    let reply = &mut reply;
    let mut closed = prepared && closed_at_start;
    closed &= ninep_ask(&M::new(100).n32(8192).text("9P2000.L").done(), reply).0 == 101;
    let attach = M::new(104).n32(0).n32(!0).text("aeros").text("").n32(1000);
    closed &= ninep_ask(&attach.done(), reply).0 == 105;
    let walk_documents = M::new(110).n32(0).n32(1).n16(1).text("Documents").done();
    closed &= ninep_ask(&walk_documents, reply) == (111, 1);
    let walk_secret = M::new(110)
        .n32(0)
        .n32(2)
        .n16(2)
        .text("Documents")
        .text("secret.txt")
        .done();
    closed &= ninep_ask(&walk_secret, reply).1 < 2;
    let walk_private = M::new(110).n32(0).n32(3).n16(1).text("Private").done();
    closed &= ninep_ask(&walk_private, reply).0 == 7;
    closed &= ninep_ask(&M::new(12).n32(1).n32(0).done(), reply).0 == 7;
    closed &= ninep_ask(
        &M::new(72).n32(0).text("New").n32(0o755).n32(0).done(),
        reply,
    )
    .0 == 7;
    closed &= ninep_ask(&M::new(110).n32(0).n32(5).n16(0).done(), reply).0 == 111;
    closed &= ninep_ask(&M::new(12).n32(5).n32(0).done(), reply).0 == 13;
    closed &= ninep_ask(&M::new(40).n32(5).n64(0).n32(4096).done(), reply).0 == 41;
    let has = |reply: &[u8], name: &[u8]| reply.windows(name.len()).any(|window| window == name);
    closed &= has(&reply[..], b"Documents") && !has(&reply[..], b"Private");
    closed &= vfs::metadata(&alloc::format!("{dir}/New")).is_err();

    crate::auth::open_session();
    let walk_again = M::new(110)
        .n32(0)
        .n32(4)
        .n16(2)
        .text("Documents")
        .text("secret.txt")
        .done();
    let mut opened = ninep_ask(&walk_again, reply) == (111, 2);
    opened &= ninep_ask(&M::new(12).n32(4).n32(0).done(), reply).0 == 13;
    opened &= ninep_ask(&M::new(116).n32(4).n64(0).n32(64).done(), reply).0 == 117;
    opened &= reply.get(11..) == Some(&b"secret"[..]);
    opened &= ninep_ask(&walk_private, reply).0 == 111;
    for fid in [1u32, 4, 5, 3] {
        let _ = ninep_ask(&M::new(120).n32(fid).done(), reply);
    }
    ninep::fuzz_root(false);
    vfs::as_system(|| remove_tree(dir, 8, false));
    (closed, opened)
}

/// The 9P file server faces the Linux guest (rule 7): a whole session runs
/// against a scratch folder, then `rounds` more with messages mutated. Nothing
/// may panic, every reply is well formed, and nothing outside the folder
/// changes (a file beside it keeps its bytes, `/tmp` keeps its names).
fn fuzz_ninep(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> NinepFuzz {
    use crate::{ninep, vfs};
    const CANARY: &str = "/tmp/ninep-canary";
    const CANARY_BYTES: &[u8] = b"outside the share";
    let prepared = vfs::as_system(|| {
        remove_tree(ninep::FUZZ_DIR, 8, false);
        let _ = vfs::remove(CANARY, false);
        vfs::create_directory(ninep::FUZZ_DIR, 0o777).is_ok()
            && vfs::open_file(CANARY, true, true, false, 0o644, true).is_ok_and(|descriptor| {
                let written = vfs::write(descriptor, CANARY_BYTES, false);
                let _ = vfs::close(descriptor);
                written == Ok(CANARY_BYTES.len())
            })
    });
    let before = tmp_names();
    let session = ninep_session();
    let mut reply = alloc::vec::Vec::new();
    let mut messages = 0u32;
    let mut well_formed = true;

    ninep::fuzz_root(true);
    let mut session_ok = prepared;
    for request in &session {
        ninep::serve(request, &mut reply);
        messages += 1;
        well_formed &= ninep_reply_ok(request, &reply);
        session_ok &= reply.get(4).copied() == request.get(4).map(|kind| kind.wrapping_add(1));
        if request.get(4) == Some(&116) {
            session_ok &= reply.get(11..) == Some(&b"hello"[..]);
        }
    }
    session_ok &= tmp_names() == before;
    session_ok &= vfs::metadata(&alloc::format!("{}/d", ninep::FUZZ_DIR)).is_err();

    for _ in 0..rounds {
        for request in &session {
            let length = if rng.below(3) == 0 {
                let length = mutate(rng, request, scratch);
                ninep_tame(&mut scratch[..length]);
                length
            } else {
                let length = request.len().min(scratch.len());
                scratch[..length].copy_from_slice(&request[..length]);
                length
            };
            let message = &scratch[..length];
            ninep::serve(message, &mut reply);
            messages += 1;
            well_formed &= ninep_reply_ok(message, &reply);
        }
        ninep::fuzz_root(false);
        vfs::as_system(|| remove_tree(ninep::FUZZ_DIR, 16, true));
        ninep::fuzz_root(true);
    }
    ninep::fuzz_root(false);

    let mut canary = [0u8; 32];
    let contained = prepared
        && tmp_names() == before
        && read_small(CANARY, &mut canary) == Some(CANARY_BYTES.len())
        && canary.get(..CANARY_BYTES.len()) == Some(CANARY_BYTES);
    vfs::as_system(|| {
        remove_tree(ninep::FUZZ_DIR, 16, false);
        let _ = vfs::remove(CANARY, false);
    });
    NinepFuzz {
        messages,
        session: session_ok,
        contained,
        verified: well_formed && session_ok && contained,
    }
}

/// Answers from the network, each mutated from a well-formed one: DNS,
/// DHCP, NTP and Wi-Fi key frames. They may be refused, never panic.
fn fuzz_answers(rng: &mut Rng, scratch: &mut [u8], rounds: u32) -> u32 {
    const QUESTION: &[u8] = b"\x04time\x03aer\x00\x00\x01\x00\x01";
    let mut dns = [0u8; 12 + QUESTION.len() + 16];
    dns[..12].copy_from_slice(&[0x12, 0x34, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
    dns[12..12 + QUESTION.len()].copy_from_slice(QUESTION);
    dns[12 + QUESTION.len()..]
        .copy_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4, 10, 0, 2, 3]);
    let mut dhcp = [0u8; 300];
    dhcp[0] = 2;
    dhcp[16..20].copy_from_slice(&[10, 0, 2, 15]);
    dhcp[236..240].copy_from_slice(&[99, 130, 83, 99]);
    dhcp[240..274].copy_from_slice(&[
        53, 1, 5, 1, 4, 255, 255, 255, 0, 3, 4, 10, 0, 2, 2, 6, 4, 10, 0, 2, 3, 51, 4, 0, 0, 14,
        16, 54, 4, 10, 0, 2, 2, 255,
    ]);
    let nonce = [7u8; 8];
    let mut ntp = [0u8; 48];
    ntp[0] = 0x24;
    ntp[1] = 2;
    ntp[24..32].copy_from_slice(&nonce);
    ntp[40..44].copy_from_slice(&0xed00_0000u32.to_be_bytes());
    let mut key = [0u8; 4 + 95 + 22];
    key[..4].copy_from_slice(&[2, 3, 0, 95 + 22]);
    key[4] = 2;
    key[5..7].copy_from_slice(&0x008au16.to_be_bytes());
    key[97..99].copy_from_slice(&22u16.to_be_bytes());
    key[99..101].copy_from_slice(&[0xdd, 20]);
    for round in 0..rounds {
        match round % 4 {
            0 => {
                let length = mutate(rng, &dns, scratch);
                let _ = crate::net::parse_dns(&scratch[..length], 0x1234, QUESTION);
            }
            1 => {
                let length = mutate(rng, &dhcp, scratch);
                let _ = crate::net::parse_dhcp_options(&scratch[..length]);
            }
            2 => {
                let length = mutate(rng, &ntp, scratch);
                let _ = crate::ntp::read_reply(&scratch[..length], &nonce);
            }
            _ => {
                let length = mutate(rng, &key, scratch);
                let _ = crate::wpa::parse_key_frame(&scratch[..length]);
            }
        }
    }
    rounds
}

/// Builds a small FAT16 volume on the RAM disk, flips random bytes in its
/// metadata (boot sector, FATs, root directory, first clusters), then mounts,
/// lists, reads, truncates, removes and checks it. A hostile or damaged disk
/// may produce errors but must never panic or hang the kernel.
fn fuzz_fatfs(rng: &mut Rng, rounds: u32) -> u32 {
    use crate::fatfs::{Disk, Fs};
    let mut done = 0;
    for _ in 0..rounds {
        if Fs::format(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS, b"FUZZVOL").is_err() {
            break;
        }
        if let Ok(mut fs) = Fs::mount(Disk::Ram, 0) {
            let root = fs.root().as_dir();
            let data = [0x5au8; 3000];
            if let Ok(mut node) = fs.create_file(root, b"A.BIN") {
                let _ = fs.write_at(&mut node, 0, &data);
            }
            if let Ok(directory) = fs.create_dir(root, b"SUB") {
                for name in [&b"Long file name one.txt"[..], b"B.BIN", b"C.BIN"] {
                    if let Ok(mut node) = fs.create_file(directory.as_dir(), name) {
                        let _ = fs.write_at(&mut node, 0, &data[..1500]);
                    }
                }
            }
        }
        for _ in 0..1 + rng.below(12) {
            let lba = rng.below(130) as u64;
            let mut sector = [0u8; 512];
            if crate::blockdev::ram_read(lba, &mut sector) {
                sector[rng.below(512)] = rng.next() as u8;
                let _ = crate::blockdev::ram_write(lba, &sector);
            }
        }
        if let Ok(mut fs) = Fs::mount(Disk::Ram, 0) {
            let root = fs.root().as_dir();
            let mut cursor = 0;
            for _ in 0..64 {
                let Ok(Some(listed)) = fs.list_next(root, &mut cursor) else {
                    break;
                };
                let mut node = listed.node;
                let mut buffer = [0u8; 600];
                if node.is_directory() {
                    let mut inner = 0;
                    for _ in 0..32 {
                        let Ok(Some(_)) = fs.list_next(node.as_dir(), &mut inner) else {
                            break;
                        };
                    }
                } else {
                    let _ = fs.read_at(&mut node, 0, &mut buffer);
                    let _ = fs.truncate(&mut node, 700);
                }
            }
            if let Ok(node) = fs.find(root, b"A.BIN") {
                let _ = fs.remove(&node);
            }
            let _ = fs.create_file(root, b"NEW.TXT");
            let _ = fs.fsck(false);
            let _ = fs.fsck(true);
            let _ = fs.fsck(false);
        }
        done += 1;
    }
    done
}

/// An AerFS volume on the RAM disk with a few blocks damaged, half the time in
/// a superblock whose checksum is then made valid again (so the fields behind
/// it are used): mounting, listing, reading, writing, removing and checking
/// must finish without panicking or hanging.
fn fuzz_aerfs(rng: &mut Rng, rounds: u32) -> u32 {
    use crate::fatfs::Disk;
    use crate::volume::Volume;
    let mut done = 0;
    for _ in 0..rounds {
        let Ok(mut volume) =
            Volume::format_aerfs(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS, b"FUZZ")
        else {
            break;
        };
        let data = [0x3cu8; 5000];
        if let Ok(mut node) = volume.create_file(1, b"a.bin") {
            let _ = volume.write_at(&mut node, 0, &data);
        }
        if let Ok(directory) = volume.create_dir(1, b"sub") {
            for name in [&b"one"[..], b"two", b"three"] {
                if let Ok(mut node) = volume.create_file(directory.as_dir(), name) {
                    let _ = volume.write_at(&mut node, 0, &data[..1200]);
                }
            }
        }
        drop(volume);
        for _ in 0..1 + rng.below(6) {
            let superblock = rng.below(2) == 0;
            let lba = if superblock {
                rng.below(2) as u64
            } else {
                rng.below(200) as u64
            };
            let mut sector = [0u8; 512];
            if !crate::blockdev::ram_read(lba, &mut sector) {
                continue;
            }
            let at = if superblock {
                12 + rng.below(56)
            } else {
                rng.below(512)
            };
            sector[at] = rng.next() as u8;
            if superblock {
                let crc = crate::crc32::checksum(&sector[..508]);
                sector[508..512].copy_from_slice(&crc.to_le_bytes());
            }
            let _ = crate::blockdev::ram_write(lba, &sector);
        }
        if let Ok(mut volume) = Volume::mount_aerfs(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS)
        {
            let mut cursor = 0;
            for _ in 0..32 {
                let Ok(Some(listed)) = volume.list_next(1, &mut cursor) else {
                    break;
                };
                let mut node = listed.node;
                let mut buffer = [0u8; 700];
                if node.is_directory() {
                    let mut inner = 0;
                    for _ in 0..16 {
                        let Ok(Some(_)) = volume.list_next(node.as_dir(), &mut inner) else {
                            break;
                        };
                    }
                } else {
                    let _ = volume.read_at(&mut node, 0, &mut buffer);
                    let _ = volume.write_at(&mut node, 4000, &buffer[..300]);
                    let _ = volume.truncate(&mut node, 900);
                }
            }
            if let Ok(node) = volume.resolve(b"/a.bin") {
                let _ = volume.remove(&node);
            }
            let _ = volume.create_file(1, b"new");
            let _ = volume.fsck(false);
        }
        done += 1;
    }
    done
}

/// A directory whose only cluster has no end marker and whose FAT entry points
/// back at itself would list forever without a bound. Builds that damage and
/// requires listing, creating a file and checking the volume to all finish.
/// A directory entry naming a cluster outside the volume (1, or past the
/// end) makes reading the file fail; it used to underflow and panic.
/// FAT filesystems open at once are limited; one too many (another stick
/// while the slots are full) is refused with an error, never a panic, and a
/// freed slot can be used again.
fn filesystem_slots_refused() -> bool {
    use crate::fatfs::{Disk, Fs, FsError};
    if Fs::format(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS, b"SLOTSVOL").is_err() {
        return false;
    }
    let mut open = alloc::vec::Vec::new();
    let refusal = loop {
        match Fs::mount(Disk::Ram, 0) {
            Ok(fs) if open.len() < 16 => open.push(fs),
            Ok(_) => break None,
            Err(error) => break Some(error),
        }
    };
    let held = open.len();
    drop(open);
    held >= 1 && refusal == Some(FsError::NoSpace) && Fs::mount(Disk::Ram, 0).is_ok()
}

fn bad_first_cluster_refused() -> bool {
    use crate::fatfs::{Disk, Fs};
    if Fs::format(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS, b"BADCLVOL").is_err() {
        return false;
    }
    {
        let Ok(mut fs) = Fs::mount(Disk::Ram, 0) else {
            return false;
        };
        let root = fs.root().as_dir();
        let Ok(mut file) = fs.create_file(root, b"A.TXT") else {
            return false;
        };
        if fs.write_at(&mut file, 0, b"hello").is_err() {
            return false;
        }
    }
    let mut sector = [0u8; 512];
    let mut found = None;
    for lba in 0..400u64 {
        if crate::blockdev::ram_read(lba, &mut sector)
            && let Some(slot) = sector
                .chunks_exact(32)
                .position(|entry| &entry[..11] == b"A       TXT")
        {
            found = Some((lba, slot * 32));
            break;
        }
    }
    let Some((lba, at)) = found else {
        return false;
    };
    [1u16, 0xfff0].iter().all(|&cluster| {
        sector[at + 26..at + 28].copy_from_slice(&cluster.to_le_bytes());
        if !crate::blockdev::ram_write(lba, &sector) {
            return false;
        }
        let Ok(mut fs) = Fs::mount(Disk::Ram, 0) else {
            return false;
        };
        let root = fs.root().as_dir();
        let Ok(mut file) = fs.find(root, b"A.TXT") else {
            return false;
        };
        let mut out = [0u8; 16];
        fs.read_at(&mut file, 0, &mut out).is_err()
    })
}

fn cyclic_directory_terminates() -> bool {
    use crate::fatfs::{Disk, Fs};
    if Fs::format(Disk::Ram, 0, crate::blockdev::RAM_DISK_SECTORS, b"CYCLEVOL").is_err() {
        return false;
    }
    let first_cluster = {
        let Ok(mut fs) = Fs::mount(Disk::Ram, 0) else {
            return false;
        };
        let root = fs.root().as_dir();
        let Ok(directory) = fs.create_dir(root, b"LOOP") else {
            return false;
        };
        directory.as_dir()
    };
    let mut sector = [0u8; 512];
    let mut found = None;
    for lba in 0..400u64 {
        if crate::blockdev::ram_read(lba, &mut sector) && sector[0] == b'.' && sector[1] == b' ' {
            found = Some(lba);
            break;
        }
    }
    let Some(directory_lba) = found else {
        return false;
    };
    for entry in sector.chunks_exact_mut(32) {
        entry.fill(0x41);
        entry[0] = 0xe5;
    }
    let looped = crate::blockdev::ram_write(directory_lba, &sector);
    let mut fat_sector = [0u8; 512];
    let fat_lba = 1 + u64::from(first_cluster) * 2 / 512;
    let at = (u64::from(first_cluster) * 2 % 512) as usize;
    let linked = crate::blockdev::ram_read(fat_lba, &mut fat_sector) && {
        fat_sector[at..at + 2].copy_from_slice(&(first_cluster as u16).to_le_bytes());
        crate::blockdev::ram_write(fat_lba, &fat_sector)
    };
    if !looped || !linked {
        return false;
    }
    let Ok(mut fs) = Fs::mount(Disk::Ram, 0) else {
        return false;
    };
    let mut cursor = 0;
    let mut listed = 0u32;
    while let Ok(Some(_)) = fs.list_next(first_cluster, &mut cursor) {
        listed += 1;
        if listed > 70_000 {
            return false;
        }
    }
    let created = fs.create_file(first_cluster, b"X.TXT");
    let _ = fs.fsck(false);
    created.is_err() || listed == 0
}

/// The boot-disk FAT code (`fat.rs`) on a formatted RAM volume whose metadata
/// has been randomly corrupted: mounting, listing, reading, writing, deleting
/// and chain checking must finish without panicking or hanging.
fn fuzz_boot_fat(rng: &mut Rng, rounds: u32) -> u32 {
    use crate::fat;
    let name = *b"FUZZ    BIN";
    let mut done = 0;
    crate::blockdev::use_ram_disk(true);
    for _ in 0..rounds {
        if !crate::fat_crash::format_ram_disk() {
            break;
        }
        let _ = fat::with_ram_volume(|| {
            let data = [0x33u8; 2500];
            let _ = fat::write_root_file(&name, &data);
            let _ = fat::write_root_file(b"OTHER   TXT", &data[..700]);
        });
        for _ in 0..1 + rng.below(10) {
            let lba = rng.below(110) as u64;
            let mut sector = [0u8; 512];
            if crate::blockdev::read_sector(lba, &mut sector) {
                sector[rng.below(512)] = rng.next() as u8;
                let _ = crate::blockdev::write_boot_sector(lba, &sector);
            }
        }
        let _ = fat::with_ram_volume(|| {
            let mut listing = [fat::FatFileEntry::EMPTY; 16];
            let _ = fat::list_root_files(&mut listing);
            let _ = fat::list_root_directories(&mut listing);
            let mut buffer = [0u8; 3000];
            let _ = fat::read_root_file(&name, &mut buffer);
            let _ = fat::root_file_size(&name);
            let _ = fat::write_root_file(&name, &buffer[..1800]);
            let _ = fat::create_root_directory(b"FUZZDIR    ");
            let _ = fat::delete_root_file(b"OTHER   TXT");
            if let Some(volume) = fat::Fat::mounted() {
                fat::reset_check_baseline();
                let _ = fat::check_root_chains(&volume, &name);
            }
        });
        done += 1;
    }
    crate::blockdev::use_ram_disk(false);
    done
}
