//! AerOS Shield: a small on-demand and on-execute malware scanner.
//!
//! Detection is layered: exact SHA-256 hashes of known-bad files, byte
//! signatures (including multi-part ones such as "downloader piped into a
//! shell"), and a few structural heuristics. Files are streamed through the
//! scanner in chunks, so patterns that straddle a chunk boundary still match.
//! Detected files can be moved to quarantine, and processes are refused at
//! spawn time when their image is detected.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::auth::Sha256;
use crate::shell::Text;
use crate::sync::TicketLock;
use crate::vfs;

const CHUNK: usize = 4096;
/// Longest needle minus one: bytes carried between chunks.
const TAIL: usize = 80;
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 10;
const MAX_FINDINGS: usize = 16;
const QUARANTINE_SLOTS: usize = 64;
const HEAD: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Known-bad: blocked from running.
    Malware,
    /// Behaviour typical of malware: blocked from running, reported on scan.
    Suspicious,
    /// Worth knowing about, never blocked.
    Info,
}

impl Class {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Malware => "MALWARE",
            Self::Suspicious => "SUSPICIOUS",
            Self::Info => "INFO",
        }
    }
}

/// A detection's name: either one of the compiled-in `&'static str` labels,
/// or a name loaded at runtime from the signature-update file (which cannot
/// be `'static`). Bounded and `Copy`, so `Detection` stays cheap to carry
/// around and store in fixed-size tables.
pub const NAME_CAP: usize = 40;

#[derive(Clone, Copy)]
pub struct DetectionName {
    bytes: [u8; NAME_CAP],
    len: u8,
}

impl DetectionName {
    pub fn from_static(name: &'static str) -> Self {
        Self::from_bytes(name.as_bytes())
    }

    pub fn from_bytes(source: &[u8]) -> Self {
        let mut bytes = [0u8; NAME_CAP];
        let len = source.len().min(NAME_CAP);
        bytes[..len].copy_from_slice(&source[..len]);
        Self {
            bytes,
            len: len as u8,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("?")
    }
}

impl PartialEq<&str> for DetectionName {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl core::fmt::Display for DetectionName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy)]
pub struct Detection {
    pub name: DetectionName,
    pub class: Class,
}

struct Pattern {
    name: &'static str,
    class: Class,
    /// Every needle must appear somewhere in the file.
    all: &'static [&'static [u8]],
}

const PATTERNS: &[Pattern] = &[
    Pattern {
        name: "Shell.ForkBomb",
        class: Class::Malware,
        all: &[b":(){ :|:& };:"],
    },
    Pattern {
        name: "Shell.Wiper.RmRoot",
        class: Class::Malware,
        all: &[b"rm -rf --no-preserve-root /"],
    },
    Pattern {
        name: "Shell.Wiper.RmRoot",
        class: Class::Malware,
        all: &[b"rm -rf /*"],
    },
    Pattern {
        name: "Ransom.Note.Generic",
        class: Class::Malware,
        all: &[b"YOUR FILES HAVE BEEN ENCRYPTED"],
    },
    Pattern {
        name: "Backdoor.Shell.ReverseTcp",
        class: Class::Suspicious,
        all: &[b">& /dev/tcp/", b"bash -i"],
    },
    Pattern {
        name: "Backdoor.Shell.Netcat",
        class: Class::Suspicious,
        all: &[b"nc -e /bin/"],
    },
    Pattern {
        name: "Downloader.Shell.CurlPipe",
        class: Class::Suspicious,
        all: &[b"curl ", b"| sh"],
    },
    Pattern {
        name: "Downloader.Shell.CurlPipe",
        class: Class::Suspicious,
        all: &[b"curl ", b"| bash"],
    },
    Pattern {
        name: "Downloader.Shell.WgetPipe",
        class: Class::Suspicious,
        all: &[b"wget ", b"| sh"],
    },
    Pattern {
        name: "Downloader.Shell.WgetPipe",
        class: Class::Suspicious,
        all: &[b"wget ", b"| bash"],
    },
    Pattern {
        name: "Obfuscated.Shell.Base64Exec",
        class: Class::Suspicious,
        all: &[b"base64 -d", b"| sh"],
    },
    Pattern {
        name: "Obfuscated.Shell.Base64Exec",
        class: Class::Suspicious,
        all: &[b"base64 -d", b"| bash"],
    },
    Pattern {
        name: "PUA.CryptoMiner.Stratum",
        class: Class::Suspicious,
        all: &[b"stratum+tcp://"],
    },
    Pattern {
        name: "Exploit.Persistence.SetuidShell",
        class: Class::Suspicious,
        all: &[b"chmod u+s /bin/", b"cp /bin/"],
    },
    Pattern {
        name: "Exploit.Script.ShadowRead",
        class: Class::Suspicious,
        all: &[b"cat /etc/shadow", b"nc "],
    },
    // --- webshells -------------------------------------------------------
    Pattern {
        name: "Webshell.PHP.EvalPost",
        class: Class::Malware,
        all: &[b"eval(", b"$_POST"],
    },
    Pattern {
        name: "Webshell.PHP.EvalPost",
        class: Class::Malware,
        all: &[b"eval(", b"$_REQUEST"],
    },
    Pattern {
        name: "Webshell.PHP.SystemGet",
        class: Class::Malware,
        all: &[b"system(", b"$_GET"],
    },
    Pattern {
        name: "Webshell.PHP.Base64Eval",
        class: Class::Malware,
        all: &[b"eval(base64_decode("],
    },
    Pattern {
        name: "Webshell.PHP.AssertPost",
        class: Class::Malware,
        all: &[b"assert(", b"$_POST"],
    },
    Pattern {
        name: "Webshell.Known.C99",
        class: Class::Malware,
        all: &[b"c99shell"],
    },
    Pattern {
        name: "Webshell.Known.R57",
        class: Class::Malware,
        all: &[b"r57shell"],
    },
    Pattern {
        name: "Webshell.Known.WSO",
        class: Class::Malware,
        all: &[b"WSO Shell"],
    },
    Pattern {
        name: "Webshell.Known.B374k",
        class: Class::Malware,
        all: &[b"b374k"],
    },
    Pattern {
        name: "Webshell.Known.FilesMan",
        class: Class::Malware,
        all: &[b"FilesMan", b"eval("],
    },
    Pattern {
        name: "Webshell.ASPX.CmdShell",
        class: Class::Malware,
        all: &[b"Process.Start", b"cmd.exe /c"],
    },
    // --- PowerShell / Windows script obfuscation --------------------------
    Pattern {
        name: "Obfuscated.PowerShell.EncodedCommand",
        class: Class::Suspicious,
        all: &[b"-EncodedCommand"],
    },
    Pattern {
        name: "Obfuscated.PowerShell.EncodedCommand",
        class: Class::Suspicious,
        all: &[b"-enc ", b"powershell"],
    },
    Pattern {
        name: "Downloader.PowerShell.IexWebClient",
        class: Class::Malware,
        all: &[b"IEX (New-Object Net.WebClient)"],
    },
    Pattern {
        name: "Downloader.PowerShell.IexWebClient",
        class: Class::Malware,
        all: &[b"DownloadString(", b"IEX"],
    },
    Pattern {
        name: "Obfuscated.PowerShell.HiddenWindow",
        class: Class::Suspicious,
        all: &[b"-nop", b"-w hidden"],
    },
    Pattern {
        name: "Obfuscated.PowerShell.Base64ToString",
        class: Class::Suspicious,
        all: &[b"FromBase64String("],
    },
    Pattern {
        name: "Backdoor.PowerShell.Mimikatz",
        class: Class::Malware,
        all: &[b"Invoke-Mimikatz"],
    },
    Pattern {
        name: "Backdoor.Windows.Mimikatz",
        class: Class::Malware,
        all: &[b"sekurlsa::logonpasswords"],
    },
    // --- ransomware --------------------------------------------------------
    Pattern {
        name: "Ransom.Behaviour.ShadowDelete",
        class: Class::Malware,
        all: &[b"vssadmin", b"delete shadows"],
    },
    Pattern {
        name: "Ransom.Behaviour.BackupCatalogDelete",
        class: Class::Malware,
        all: &[b"wbadmin", b"delete catalog"],
    },
    Pattern {
        name: "Ransom.Behaviour.BootRecovery",
        class: Class::Malware,
        all: &[b"bcdedit", b"recoveryenabled"],
    },
    Pattern {
        name: "Ransom.Note.PaymentDemand",
        class: Class::Malware,
        all: &[b"bitcoin", b"decrypt your files"],
    },
    Pattern {
        name: "Ransom.Note.TorPayment",
        class: Class::Malware,
        all: &[b".onion", b"decrypt"],
    },
    Pattern {
        name: "Ransom.Family.WannaCry",
        class: Class::Malware,
        all: &[b"WANNACRY", b"WANACRY!"],
    },
    Pattern {
        name: "Ransom.Family.Locky",
        class: Class::Malware,
        all: &[b".locky"],
    },
    // --- persistence and lateral movement ----------------------------------
    Pattern {
        name: "Persistence.Linux.LdPreloadHijack",
        class: Class::Suspicious,
        all: &[b"LD_PRELOAD=", b"/tmp/"],
    },
    Pattern {
        name: "Persistence.Linux.CronDownloader",
        class: Class::Suspicious,
        all: &[b"crontab -", b"wget "],
    },
    Pattern {
        name: "Persistence.Linux.RcLocalBackdoor",
        class: Class::Suspicious,
        all: &[b"/etc/rc.local", b"nc -e"],
    },
    Pattern {
        name: "Rootkit.Linux.HiddenDir",
        class: Class::Suspicious,
        all: &[b"/dev/.hidden"],
    },
    Pattern {
        name: "Rootkit.Linux.Diamorphine",
        class: Class::Malware,
        // The bare word is in dictionaries (Aero's voice lexicon); the
        // rootkit also names the table it hooks.
        all: &[b"diamorphine", b"sys_call_table"],
    },
    Pattern {
        name: "Rootkit.Linux.Reptile",
        class: Class::Malware,
        all: &[b"reptile_start"],
    },
    // --- offensive-security tooling (unauthorized use on this host) --------
    Pattern {
        name: "PUA.Tool.Mimikatz",
        class: Class::Suspicious,
        all: &[b"mimikatz"],
    },
    Pattern {
        name: "PUA.Tool.CobaltStrikeBeacon",
        class: Class::Malware,
        all: &[b"Cobalt Strike", b"beacon"],
    },
    Pattern {
        name: "PUA.Tool.Meterpreter",
        class: Class::Suspicious,
        all: &[b"meterpreter"],
    },
    Pattern {
        name: "PUA.Tool.Msfvenom",
        class: Class::Suspicious,
        all: &[b"msfvenom"],
    },
    Pattern {
        name: "PUA.Tool.SqlmapInjection",
        class: Class::Suspicious,
        all: &[b"sqlmap.py", b"--dump"],
    },
    Pattern {
        name: "PUA.Tool.HydraBruteforce",
        class: Class::Suspicious,
        all: &[b"hydra -l", b"-P "],
    },
    // --- cryptomining --------------------------------------------------------
    Pattern {
        name: "PUA.CryptoMiner.XMRig",
        class: Class::Suspicious,
        all: &[b"xmrig"],
    },
    Pattern {
        name: "PUA.CryptoMiner.Minerd",
        class: Class::Suspicious,
        all: &[b"minerd", b"--url"],
    },
];

/// SHA-256 digests of files that are known bad.
const HASHES: &[(&str, [u8; 32])] = &[(
    "EICAR-Test-File",
    [
        0x27, 0x5a, 0x02, 0x1b, 0xbf, 0xb6, 0x48, 0x9e, 0x54, 0xd4, 0x71, 0x89, 0x9f, 0x7d, 0xb9,
        0xd1, 0x66, 0x3f, 0xc6, 0x95, 0xec, 0x2f, 0xe2, 0xa2, 0xc4, 0x53, 0x8a, 0xab, 0xf6, 0x51,
        0xfd, 0x0f,
    ],
)];

/// The industry-standard antivirus test string, kept XOR-encoded so this
/// source file and the kernel image do not themselves look like a test file
/// to other scanners.
const EICAR_KEY: u8 = 0x55;
const EICAR_LEN: usize = 68;
const EICAR_ENCODED: [u8; EICAR_LEN] = [
    0x0d, 0x60, 0x1a, 0x74, 0x05, 0x70, 0x15, 0x14, 0x05, 0x0e, 0x61, 0x09, 0x05, 0x0f, 0x0d, 0x60,
    0x61, 0x7d, 0x05, 0x0b, 0x7c, 0x62, 0x16, 0x16, 0x7c, 0x62, 0x28, 0x71, 0x10, 0x1c, 0x16, 0x14,
    0x07, 0x78, 0x06, 0x01, 0x14, 0x1b, 0x11, 0x14, 0x07, 0x11, 0x78, 0x14, 0x1b, 0x01, 0x1c, 0x03,
    0x1c, 0x07, 0x00, 0x06, 0x78, 0x01, 0x10, 0x06, 0x01, 0x78, 0x13, 0x1c, 0x19, 0x10, 0x74, 0x71,
    0x1d, 0x7e, 0x1d, 0x7f,
];

pub fn eicar() -> [u8; EICAR_LEN] {
    let mut plain = EICAR_ENCODED;
    for byte in plain.iter_mut() {
        *byte ^= EICAR_KEY;
    }
    plain
}

// --- runtime signature updates ------------------------------------------
//
// The compiled-in `PATTERNS`/`HASHES` cannot change without a rebuild, so
// AerOS Shield can also load extra hashes and byte patterns from a plain
// text file (typically kept at `/data/AVSIG.DAT`, loaded once at boot and
// reloadable any time with `av import <path>`). Format, one rule per line:
//
//   # a comment
//   HASH <64 hex chars of a SHA-256 digest> <name>
//   PATTERN <MALWARE|SUSPICIOUS|INFO> <name> <needle>[|<needle>[|<needle>]]
//
// A PATTERN's needles are separated by `|`; every needle must appear
// somewhere in the file (in any order) for the pattern to match, exactly
// like the compiled-in patterns. Malformed lines are skipped and counted
// rather than aborting the whole file, so one typo does not lose the rest
// of a hand-edited signature file.

pub const MAX_DYN_HASHES: usize = 96;
pub const MAX_DYN_PATTERNS: usize = 64;
const MAX_DYN_NEEDLES: usize = 3;
const MAX_DYN_NEEDLE_LEN: usize = 96;
const IMPORT_MAX_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
struct DynHashEntry {
    digest: [u8; 32],
    name: DetectionName,
}

#[derive(Clone, Copy)]
struct DynPatternEntry {
    class: Class,
    name: DetectionName,
    needle_count: u8,
    needle_lens: [u8; MAX_DYN_NEEDLES],
    needles: [[u8; MAX_DYN_NEEDLE_LEN]; MAX_DYN_NEEDLES],
}

impl DynPatternEntry {
    fn needle(&self, index: usize) -> &[u8] {
        &self.needles[index][..self.needle_lens[index] as usize]
    }
}

#[derive(Clone, Copy)]
struct DynDb {
    hashes: [Option<DynHashEntry>; MAX_DYN_HASHES],
    hash_count: usize,
    patterns: [Option<DynPatternEntry>; MAX_DYN_PATTERNS],
    pattern_count: usize,
}

static DYN_DB: TicketLock<DynDb> = TicketLock::new(DynDb {
    hashes: [None; MAX_DYN_HASHES],
    hash_count: 0,
    patterns: [None; MAX_DYN_PATTERNS],
    pattern_count: 0,
});

/// Where AerOS looks for updated signatures at boot; only loaded if present.
pub const DEFAULT_SIGNATURE_PATH: &str = "/data/AVSIG.DAT";

pub fn dynamic_signature_count() -> usize {
    let db = DYN_DB.lock();
    db.hash_count + db.pattern_count
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        let high = hex_nibble(bytes[index * 2])?;
        let low = hex_nibble(bytes[index * 2 + 1])?;
        *slot = (high << 4) | low;
    }
    Some(out)
}

fn parse_class(text: &str) -> Option<Class> {
    match text {
        "MALWARE" => Some(Class::Malware),
        "SUSPICIOUS" => Some(Class::Suspicious),
        "INFO" => Some(Class::Info),
        _ => None,
    }
}

/// Outcome of loading a signature file: how many rules were added, and how
/// many lines could not be parsed (or did not fit) and were skipped.
#[derive(Clone, Copy)]
pub struct ImportReport {
    pub added: usize,
    pub skipped: usize,
}

fn parse_line(line: &str, db: &mut DynDb) -> bool {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return true;
    }
    if let Some(rest) = line.strip_prefix("HASH ") {
        let mut parts = rest.trim_start().splitn(2, ' ');
        let Some(hex) = parts.next() else {
            return false;
        };
        let name = parts.next().unwrap_or("Custom.Hash").trim();
        let Some(digest) = parse_hex32(hex) else {
            return false;
        };
        if db.hash_count >= MAX_DYN_HASHES {
            return false;
        }
        db.hashes[db.hash_count] = Some(DynHashEntry {
            digest,
            name: DetectionName::from_bytes(name.as_bytes()),
        });
        db.hash_count += 1;
        return true;
    }
    if let Some(rest) = line.strip_prefix("PATTERN ") {
        let mut parts = rest.trim_start().splitn(3, ' ');
        let (Some(class_text), Some(name), Some(needle_spec)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let Some(class) = parse_class(class_text) else {
            return false;
        };
        let mut entry = DynPatternEntry {
            class,
            name: DetectionName::from_bytes(name.as_bytes()),
            needle_count: 0,
            needle_lens: [0; MAX_DYN_NEEDLES],
            needles: [[0; MAX_DYN_NEEDLE_LEN]; MAX_DYN_NEEDLES],
        };
        for needle in needle_spec.split('|') {
            let bytes = needle.as_bytes();
            // A needle cut to fit would match more than the rule means
            // (and could quarantine good files): refuse the rule instead.
            if bytes.is_empty()
                || bytes.len() > MAX_DYN_NEEDLE_LEN
                || entry.needle_count as usize >= MAX_DYN_NEEDLES
            {
                return false;
            }
            let index = entry.needle_count as usize;
            entry.needles[index][..bytes.len()].copy_from_slice(bytes);
            entry.needle_lens[index] = bytes.len() as u8;
            entry.needle_count += 1;
        }
        if entry.needle_count == 0 || db.pattern_count >= MAX_DYN_PATTERNS {
            return false;
        }
        db.patterns[db.pattern_count] = Some(entry);
        db.pattern_count += 1;
        return true;
    }
    false
}

/// Parses signature-file text directly, merging into whatever is already
/// loaded (repeated imports accumulate until the fixed capacity is reached,
/// rather than replacing earlier ones). Split out from `import_signatures`
/// so the self-test can exercise the parser without touching the VFS.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn import_text(text: &str) -> ImportReport {
    import_bytes(text.as_bytes())
}

/// As `import_text`, line by line: a line that isn't valid text is skipped
/// on its own instead of losing the whole file.
fn import_bytes(data: &[u8]) -> ImportReport {
    let mut report = ImportReport {
        added: 0,
        skipped: 0,
    };
    // New signatures: files the sweep passed are worth another look.
    forget_swept();
    let mut db = DYN_DB.lock();
    SIGNATURES_AGE.fetch_add(1, Ordering::AcqRel);
    for raw in data.split(|byte| *byte == b'\n') {
        let Ok(line) = core::str::from_utf8(raw) else {
            report.skipped += 1;
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if parse_line(line, &mut db) {
            report.added += 1;
        } else {
            report.skipped += 1;
        }
    }
    report
}

/// Loads extra hashes and patterns from a signature file at `path`. A file
/// over `IMPORT_MAX_BYTES` is refused whole (`FileTooLarge`): cut at the
/// limit, its last rule could load as a shorter, broader pattern.
pub fn import_signatures(path: &str) -> Result<ImportReport, vfs::VfsError> {
    let mut buffer = alloc::vec::Vec::new();
    if buffer.try_reserve_exact(IMPORT_MAX_BYTES + 1).is_err() {
        return Err(vfs::VfsError::NoSpace);
    }
    buffer.resize(IMPORT_MAX_BYTES + 1, 0);
    let descriptor = vfs::open_file_raw(path)?;
    let mut total = 0usize;
    loop {
        match vfs::read(descriptor, &mut buffer[total..]) {
            Ok(0) => break,
            Ok(count) => {
                total += count;
                if total >= buffer.len() {
                    break;
                }
            }
            Err(failure) => {
                let _ = vfs::close(descriptor);
                return Err(failure);
            }
        }
    }
    let _ = vfs::close(descriptor);
    if total > IMPORT_MAX_BYTES {
        return Err(vfs::VfsError::FileTooLarge);
    }
    Ok(import_bytes(&buffer[..total]))
}

/// Loaded once at boot if the signature file exists; never fails the boot
/// when it does not (a fresh install has no update file yet).
pub fn load_default_signatures() -> Option<ImportReport> {
    import_signatures(DEFAULT_SIGNATURE_PATH).ok()
}

pub fn signature_count() -> usize {
    PATTERNS.len() + HASHES.len() + 2 + dynamic_signature_count()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    let Some(first) = needle.first() else {
        return false;
    };
    haystack
        .iter()
        .enumerate()
        .any(|(at, byte)| byte == first && haystack[at..].starts_with(needle))
}

/// A cheap, log-free approximation of "this looks encrypted or compressed":
/// almost every possible byte value appears (`used`), and no single value
/// dominates the way it would in ordinary code, text, or padding. Used to
/// flag likely-packed Windows executables; never applied to anything else,
/// so it cannot affect files that are not Windows PE images.
fn looks_high_entropy(histogram: &[u32; 256], total: u64) -> bool {
    if total < 4096 {
        return false;
    }
    let mut used = 0u32;
    let mut max_count = 0u32;
    for &count in histogram.iter() {
        if count > 0 {
            used += 1;
        }
        if count > max_count {
            max_count = count;
        }
    }
    let max_permille = (max_count as u64 * 1000 / total) as u32;
    used >= 250 && max_permille <= 20
}

/// Needles grouped by their first byte: the entries for byte `b` are
/// `entries[start[b]..start[b + 1]]`, each `(pattern index, needle bit)`.
/// Scanning then looks at a needle only where its first byte occurs, instead
/// of sliding every needle over every position.
const MAX_INDEXED: usize = 192;

struct NeedleIndex {
    start: [u16; 257],
    entries: [(u8, u8); MAX_INDEXED],
}

impl NeedleIndex {
    const EMPTY: NeedleIndex = NeedleIndex {
        start: [0; 257],
        entries: [(0, 0); MAX_INDEXED],
    };

    /// Builds the index from `(first byte, pattern, bit)` triples; anything
    /// past `MAX_INDEXED` is left out of the index and so cannot match, which
    /// the sizes below make impossible for the compiled-in patterns.
    fn build(needles: impl Iterator<Item = (u8, u8, u8)> + Clone) -> Self {
        let mut index = Self::EMPTY;
        let mut counts = [0u16; 256];
        for (first, _, _) in needles.clone().take(MAX_INDEXED) {
            counts[first as usize] += 1;
        }
        let mut total = 0u16;
        for (slot, count) in index.start.iter_mut().zip(counts) {
            *slot = total;
            total += count;
        }
        index.start[256] = total;
        let mut next = [0u16; 256];
        for (first, pattern, bit) in needles.take(MAX_INDEXED) {
            let slot = index.start[first as usize] + next[first as usize];
            index.entries[slot as usize] = (pattern, bit);
            next[first as usize] += 1;
        }
        index
    }

    fn scan(
        &self,
        window: &[u8],
        hits: &mut [u8],
        needle: impl Fn(usize, usize) -> &'static [u8] + Copy,
    ) {
        if self.start[256] == 0 {
            return;
        }
        for position in 0..window.len() {
            self.look_at(&window[position..], hits, needle);
        }
    }

    /// Notes the needles that `rest` starts with.
    fn look_at(
        &self,
        rest: &[u8],
        hits: &mut [u8],
        needle: impl Fn(usize, usize) -> &'static [u8],
    ) {
        let Some(&byte) = rest.first() else {
            return;
        };
        let from = self.start[byte as usize] as usize;
        let to = self.start[byte as usize + 1] as usize;
        for &(pattern, bit) in &self.entries[from..to] {
            let mask = 1u8 << bit;
            if hits[pattern as usize] & mask == 0
                && rest.starts_with(needle(pattern as usize, bit as usize))
            {
                hits[pattern as usize] |= mask;
            }
        }
    }
}

/// One bit per pair of bytes some compiled-in needle starts with. Almost no
/// position of a big file passes it, so almost none is looked at closer.
struct Pairs([u64; 1024]);

impl Pairs {
    fn add(&mut self, needle: &[u8]) {
        match needle {
            [first, second, ..] => self.set(*first, *second),
            [only] => (0..=255).for_each(|second| self.set(*only, second)),
            [] => {}
        }
    }

    fn set(&mut self, first: u8, second: u8) {
        self.0[first as usize * 4 + second as usize / 64] |= 1 << (second % 64);
    }

    fn has(&self, first: u8, second: u8) -> bool {
        self.0[first as usize * 4 + second as usize / 64] & (1 << (second % 64)) != 0
    }
}

static STATIC_INDEX_READY: AtomicBool = AtomicBool::new(false);
static STATIC_INDEX_BUILD: TicketLock<()> = TicketLock::new(());
static mut STATIC_INDEX: (NeedleIndex, Pairs) = (NeedleIndex::EMPTY, Pairs([0; 1024]));

/// Looks for the compiled-in needles in `window`.
fn scan_static(window: &[u8], hits: &mut [u8]) {
    let (index, pairs) = static_index();
    let needle = |pattern: usize, bit: usize| PATTERNS[pattern].all[bit];
    for (at, pair) in window.windows(2).enumerate() {
        if pairs.has(pair[0], pair[1]) {
            index.look_at(&window[at..], hits, needle);
        }
    }
    if let Some(last) = window.len().checked_sub(1) {
        index.look_at(&window[last..], hits, needle);
    }
}

fn static_index() -> &'static (NeedleIndex, Pairs) {
    if !STATIC_INDEX_READY.load(Ordering::Acquire) {
        let _build = STATIC_INDEX_BUILD.lock();
        if !STATIC_INDEX_READY.load(Ordering::Acquire) {
            let built =
                NeedleIndex::build(PATTERNS.iter().enumerate().flat_map(|(pattern, entry)| {
                    entry
                        .all
                        .iter()
                        .enumerate()
                        .filter(|(_, needle)| !needle.is_empty())
                        .map(move |(bit, needle)| (needle[0], pattern as u8, bit as u8))
                }));
            let mut pairs = Pairs([0; 1024]);
            PATTERNS
                .iter()
                .flat_map(|pattern| pattern.all)
                .for_each(|needle| pairs.add(needle));
            // SAFETY: written once under the build lock, before the flag.
            unsafe { *core::ptr::addr_of_mut!(STATIC_INDEX) = (built, pairs) };
            STATIC_INDEX_READY.store(true, Ordering::Release);
        }
    }
    // SAFETY: never written again once the flag is set.
    unsafe { &*core::ptr::addr_of!(STATIC_INDEX) }
}

/// Streaming scanner: feed the file in any chunking, then `finish`.
pub struct Scanner {
    hash: Sha256,
    tail: [u8; TAIL],
    tail_len: usize,
    /// One bit per needle of each pattern.
    hits: [u8; PATTERNS.len()],
    /// Same, for the runtime-loaded patterns.
    dyn_hits: [u8; MAX_DYN_PATTERNS],
    eicar: [u8; EICAR_LEN],
    eicar_hit: bool,
    head: [u8; HEAD],
    head_len: usize,
    total: u64,
    /// Byte-value frequency across the whole file, for the packed/encrypted
    /// executable heuristic (see `looks_high_entropy`).
    histogram: [u32; 256],
}

impl Scanner {
    pub fn new() -> Self {
        Self {
            hash: Sha256::new(),
            tail: [0; TAIL],
            tail_len: 0,
            hits: [0; PATTERNS.len()],
            dyn_hits: [0; MAX_DYN_PATTERNS],
            eicar: eicar(),
            eicar_hit: false,
            head: [0; HEAD],
            head_len: 0,
            total: 0,
            histogram: [0; 256],
        }
    }

    pub fn feed(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = data.len().min(CHUNK);
            self.feed_chunk(&data[..take]);
            data = &data[take..];
        }
    }

    fn feed_chunk(&mut self, chunk: &[u8]) {
        self.hash.update(chunk);
        for &byte in chunk {
            self.histogram[byte as usize] += 1;
        }
        if self.head_len < HEAD {
            let room = (HEAD - self.head_len).min(chunk.len());
            self.head[self.head_len..self.head_len + room].copy_from_slice(&chunk[..room]);
            self.head_len += room;
        }
        self.total += chunk.len() as u64;
        let mut window = [0u8; TAIL + CHUNK];
        window[..self.tail_len].copy_from_slice(&self.tail[..self.tail_len]);
        window[self.tail_len..self.tail_len + chunk.len()].copy_from_slice(chunk);
        let window = &window[..self.tail_len + chunk.len()];
        if !self.eicar_hit && contains(window, &self.eicar) {
            self.eicar_hit = true;
        }
        scan_static(window, &mut self.hits);
        {
            let db = DYN_DB.lock();
            let index =
                NeedleIndex::build(db.patterns[..db.pattern_count].iter().enumerate().flat_map(
                    |(pattern, entry)| {
                        entry.iter().flat_map(move |entry| {
                            (0..entry.needle_count as usize).filter_map(move |bit| {
                                entry
                                    .needle(bit)
                                    .first()
                                    .map(|first| (*first, pattern as u8, bit as u8))
                            })
                        })
                    },
                ));
            // The needles live in the database, which the lock keeps in
            // place for the duration of the scan.
            let database: &'static DynDb = unsafe { &*(&*db as *const DynDb) };
            index.scan(window, &mut self.dyn_hits, |pattern, bit| {
                database.patterns[pattern]
                    .as_ref()
                    .map_or(&[][..], |entry| entry.needle(bit))
            });
        }
        let keep = window.len().min(TAIL);
        let start = window.len() - keep;
        self.tail[..keep].copy_from_slice(&window[start..]);
        self.tail_len = keep;
    }

    pub fn finish(self) -> (Option<Detection>, [u8; 32]) {
        let digest = self.hash.finish();
        let found = (|| {
            for (name, known) in HASHES {
                if crate::auth::constant_time_eq(&digest, known) {
                    return Some(Detection {
                        name: DetectionName::from_static(name),
                        class: Class::Malware,
                    });
                }
            }
            {
                let db = DYN_DB.lock();
                for entry in db.hashes[..db.hash_count].iter().flatten() {
                    if crate::auth::constant_time_eq(&digest, &entry.digest) {
                        return Some(Detection {
                            name: entry.name,
                            class: Class::Malware,
                        });
                    }
                }
            }
            if self.eicar_hit {
                return Some(Detection {
                    name: DetectionName::from_static("EICAR-Test-File"),
                    class: Class::Malware,
                });
            }
            fn prefer(best: Option<Detection>, class: Class) -> bool {
                match best {
                    None => true,
                    Some(current) => current.class != Class::Malware && class == Class::Malware,
                }
            }
            let mut best: Option<Detection> = None;
            for (index, pattern) in PATTERNS.iter().enumerate() {
                let full = (1u8 << pattern.all.len()) - 1;
                if self.hits[index] & full == full && prefer(best, pattern.class) {
                    best = Some(Detection {
                        name: DetectionName::from_static(pattern.name),
                        class: pattern.class,
                    });
                }
            }
            {
                let db = DYN_DB.lock();
                for (index, pattern) in db.patterns[..db.pattern_count].iter().enumerate() {
                    let Some(pattern) = pattern else { continue };
                    let full = (1u8 << pattern.needle_count) - 1;
                    if self.dyn_hits[index] & full == full && prefer(best, pattern.class) {
                        best = Some(Detection {
                            name: pattern.name,
                            class: pattern.class,
                        });
                    }
                }
            }
            if best.is_some() {
                return best;
            }
            let head = &self.head[..self.head_len];
            if head.starts_with(b"MZ") && contains(head, b"This program cannot be run in DOS") {
                if looks_high_entropy(&self.histogram, self.total) {
                    return Some(Detection {
                        name: DetectionName::from_static("Packed.Executable.HighEntropy"),
                        class: Class::Suspicious,
                    });
                }
                return Some(Detection {
                    name: DetectionName::from_static("Info.Windows.Executable"),
                    class: Class::Info,
                });
            }
            None
        })();
        (found, digest)
    }
}

/// Scan an in-memory image (used to vet a program before it is spawned).
pub fn scan_bytes(data: &[u8]) -> Option<Detection> {
    let mut scanner = Scanner::new();
    scanner.feed(data);
    scanner.finish().0
}

/// One file at a time is read in big pieces (fewer disk commands); a scan
/// that finds this taken reads in small ones.
static BIG_PIECE: TicketLock<[u8; 64 * 1024]> = TicketLock::new([0; 64 * 1024]);

/// Scan one file through the VFS.
pub fn scan_file(path: &str) -> Result<(Option<Detection>, [u8; 32]), vfs::VfsError> {
    if let Some(mut piece) = BIG_PIECE.try_lock() {
        return scan_file_through(path, &mut piece[..]);
    }
    scan_file_through(path, &mut [0u8; CHUNK])
}

fn scan_file_through(
    path: &str,
    buffer: &mut [u8],
) -> Result<(Option<Detection>, [u8; 32]), vfs::VfsError> {
    let descriptor = vfs::open_file_raw(path)?;
    let mut scanner = Scanner::new();
    let mut read_total = 0u64;
    let outcome = loop {
        match vfs::read(descriptor, buffer) {
            Ok(0) => break Ok(()),
            Ok(count) => {
                scanner.feed(buffer.get(..count).unwrap_or(&[]));
                read_total += count as u64;
                if read_total >= MAX_FILE_BYTES {
                    break Ok(());
                }
            }
            Err(failure) => break Err(failure),
        }
    };
    let _ = vfs::close(descriptor);
    outcome?;
    Ok(scanner.finish())
}

// --- statistics --------------------------------------------------------

static FILES_SCANNED: AtomicU64 = AtomicU64::new(0);
static THREATS_FOUND: AtomicU32 = AtomicU32::new(0);
static EXECS_BLOCKED: AtomicU32 = AtomicU32::new(0);
static EXECS_CHECKED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub struct Status {
    pub signatures: usize,
    pub dynamic_signatures: usize,
    pub files_scanned: u64,
    pub threats_found: u32,
    pub execs_checked: u64,
    pub execs_blocked: u32,
    pub quarantined: usize,
}

pub fn status() -> Status {
    Status {
        signatures: signature_count(),
        dynamic_signatures: dynamic_signature_count(),
        files_scanned: FILES_SCANNED.load(Ordering::Relaxed),
        threats_found: THREATS_FOUND.load(Ordering::Relaxed),
        execs_checked: EXECS_CHECKED.load(Ordering::Relaxed),
        execs_blocked: EXECS_BLOCKED.load(Ordering::Relaxed),
        quarantined: QUARANTINE
            .lock()
            .1
            .iter()
            .filter(|entry| entry.is_some())
            .count(),
    }
}

/// On-execute protection: true when a program image must not run.
pub fn blocks_exec(image: &[u8]) -> bool {
    EXECS_CHECKED.fetch_add(1, Ordering::Relaxed);
    match scan_bytes(image) {
        Some(found) if found.class != Class::Info => {
            EXECS_BLOCKED.fetch_add(1, Ordering::Relaxed);
            crate::serial::format(format_args!(
                "AEROS_AV blocked_exec name={} class={}\n",
                found.name,
                found.class.label()
            ));
            push_event("Blocked program", found.name, "");
            true
        }
        _ => false,
    }
}

// --- tree scan ---------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Finding {
    pub path: Text<256>,
    pub detection: Detection,
    pub quarantined: Option<u32>,
}

pub struct Report {
    pub files: u64,
    pub errors: u32,
    pub threats: u32,
    pub infos: u32,
    pub findings: [Option<Finding>; MAX_FINDINGS],
    pub stored: usize,
}

impl Report {
    pub const fn new() -> Self {
        Self {
            files: 0,
            errors: 0,
            threats: 0,
            infos: 0,
            findings: [None; MAX_FINDINGS],
            stored: 0,
        }
    }
}

/// Scan a file or a whole directory tree. With `clean`, threats (Malware and
/// Suspicious) are moved to quarantine once the scan itself is finished (so
/// the folders being walked do not change underneath the walk).
pub fn scan_path(path: &str, clean: bool, report: &mut Report) {
    scan_node(path, report, 0);
    if clean {
        for finding in report.findings.iter_mut().flatten() {
            if finding.detection.class != Class::Info {
                finding.quarantined = quarantine(finding.path.as_str(), finding.detection).ok();
            }
        }
    }
}

fn scan_node(path: &str, report: &mut Report, depth: usize) {
    if depth > MAX_DEPTH || is_excluded(path) {
        return;
    }
    match vfs::open_directory(path) {
        Ok(descriptor) => {
            while let Ok(Some(entry)) = vfs::next_directory_entry(descriptor) {
                let name =
                    core::str::from_utf8(&entry.name[..entry.name_len as usize]).unwrap_or("");
                if name.is_empty() || name == "." || name == ".." {
                    continue;
                }
                let mut child: Text<256> = Text::new();
                let _ = child.push_str_checked(path);
                if path != "/" {
                    child.push_byte(b'/');
                }
                if !child.push_str_checked(name) {
                    report.errors += 1;
                    continue;
                }
                if entry.kind == 4 {
                    scan_node(child.as_str(), report, depth + 1);
                } else if !is_excluded(child.as_str()) {
                    scan_one(child.as_str(), report);
                }
            }
            let _ = vfs::close(descriptor);
        }
        Err(vfs::VfsError::NotDirectory) => scan_one(path, report),
        Err(_) => report.errors += 1,
    }
}

/// A double extension - a document or media name followed by an executable
/// one, e.g. `invoice.pdf.exe` - is a common way to disguise a malicious
/// attachment. Filename-only, so it is checked separately from the content
/// scanner and never blocks anything by itself.
const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "exe", "scr", "pif", "bat", "cmd", "com", "vbs", "js", "jar", "msi", "ps1", "hta",
];
const DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "jpg", "jpeg", "png", "gif", "zip",
    "rar", "mp3", "mp4", "csv",
];

fn filename_heuristic(path: &str) -> Option<Detection> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut parts = name.rsplit('.');
    let last = parts.next()?;
    let second = parts.next()?;
    let looks_executable = EXECUTABLE_EXTENSIONS
        .iter()
        .any(|extension| extension.eq_ignore_ascii_case(last));
    let looks_like_a_document = DOCUMENT_EXTENSIONS
        .iter()
        .any(|extension| extension.eq_ignore_ascii_case(second));
    if looks_executable && looks_like_a_document {
        return Some(Detection {
            name: DetectionName::from_static("PUA.Filename.DoubleExtension"),
            class: Class::Suspicious,
        });
    }
    None
}

/// Files the periodic sweep found clean, by path hash, with the size and
/// time they had then: unchanged ones are not read again every 20 s.
const SWEPT_SLOTS: usize = 256;
/// (path hash, size, modified)
type Swept = (u64, u64, u64);
static SWEPT: TicketLock<([Swept; SWEPT_SLOTS], usize)> =
    TicketLock::new(([(0, 0, 0); SWEPT_SLOTS], 0));
static SWEEPING: AtomicBool = AtomicBool::new(false);

fn forget_swept() {
    let mut swept = SWEPT.lock();
    swept.0 = [(0, 0, 0); SWEPT_SLOTS];
    swept.1 = 0;
}

fn path_key(path: &str) -> u64 {
    path.bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3)
        })
        .max(1)
}

fn scan_one(path: &str, report: &mut Report) {
    let sweeping = SWEEPING.load(Ordering::Relaxed);
    let stamp = if sweeping {
        vfs::metadata(path)
            .ok()
            .map(|meta| (path_key(path), meta.size, meta.modified))
    } else {
        None
    };
    if let Some(stamp) = stamp
        && SWEPT.lock().0.contains(&stamp)
    {
        return;
    }
    let result = scan_file(path);
    let clean = matches!(result, Ok((None, _))) && filename_heuristic(path).is_none();
    if let Some(stamp) = stamp
        && clean
    {
        let mut swept = SWEPT.lock();
        let next = swept.1;
        swept.0[next % SWEPT_SLOTS] = stamp;
        swept.1 = next.wrapping_add(1);
    }
    if clean {
        report.files += 1;
        FILES_SCANNED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    match result {
        Ok((found, _)) => {
            report.files += 1;
            FILES_SCANNED.fetch_add(1, Ordering::Relaxed);
            let found = found.or_else(|| filename_heuristic(path));
            let Some(detection) = found else { return };
            if detection.class == Class::Info {
                report.infos += 1;
            } else {
                report.threats += 1;
                THREATS_FOUND.fetch_add(1, Ordering::Relaxed);
            }
            if report.stored < MAX_FINDINGS {
                let mut stored: Text<256> = Text::new();
                let _ = stored.push_str_checked(path);
                report.findings[report.stored] = Some(Finding {
                    path: stored,
                    detection,
                    quarantined: None,
                });
                report.stored += 1;
            }
        }
        Err(_) => report.errors += 1,
    }
}

// --- quarantine --------------------------------------------------------

#[derive(Clone, Copy)]
pub struct QuarantineEntry {
    pub id: u32,
    pub original: Text<256>,
    pub name: DetectionName,
}

static QUARANTINE: TicketLock<(bool, [Option<QuarantineEntry>; QUARANTINE_SLOTS])> =
    TicketLock::new((false, [None; QUARANTINE_SLOTS]));
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Quarantined files live on the home volume: it survives a restart and holds
/// files of any size. Without one there is nowhere safe to keep a file, so it
/// stays where it is and only reading it is refused (`on_open`).
const ROOT_DIR: &str = "/home/.quarantine";

fn is_quarantine_dir(path: &str) -> bool {
    path == ROOT_DIR
}

/// The signature-update file legitimately contains its own patterns' needle
/// text (a multi-part rule's definition line necessarily has every one of
/// its needles in it), so it is excluded from scanning the same way the
/// quarantine folder is - otherwise AerOS Shield would perpetually "detect"
/// its own signature database.
fn is_excluded(path: &str) -> bool {
    is_quarantine_dir(path) || path == DEFAULT_SIGNATURE_PATH
}

fn stored_path(id: u32) -> Text<256> {
    let mut path: Text<256> = Text::new();
    let _ = write!(path, "{ROOT_DIR}/Q{id:04}");
    path
}

/// Beside each stored file: where it came from and what it was found to be.
fn info_path(id: u32) -> Text<256> {
    let mut path: Text<256> = Text::new();
    let _ = write!(path, "{ROOT_DIR}/Q{id:04}.INF");
    path
}

/// The quarantine store's at-rest key (ChaCha20), made once from the CSPRNG
/// and kept in `/data` (secret to programs) so later boots can restore what
/// earlier ones quarantined. A machine key: it keeps quarantined bytes inert
/// and unreadable in a copied volume, not from someone holding this machine.
const QUARANTINE_KEY_PATH: &str = "/data/QUARKEY.DAT";
static QUARANTINE_KEY: TicketLock<Option<[u8; 32]>> = TicketLock::new(None);

fn quarantine_key() -> Option<[u8; 32]> {
    let mut cached = QUARANTINE_KEY.lock();
    if let Some(key) = *cached {
        return Some(key);
    }
    if let Ok(descriptor) = vfs::open_file_raw(QUARANTINE_KEY_PATH) {
        let mut key = [0u8; 32];
        let read_ok = vfs::read(descriptor, &mut key) == Ok(32);
        let _ = vfs::close(descriptor);
        if read_ok {
            *cached = Some(key);
            return Some(key);
        }
    }
    // Exclusive: never replace a key file that exists but failed to read,
    // which would orphan everything already quarantined.
    let mut key = [0u8; 32];
    if !crate::random::fill(&mut key) {
        return None;
    }
    let Ok(descriptor) = vfs::open_file(QUARANTINE_KEY_PATH, true, true, false, 0o600, true) else {
        return None;
    };
    let wrote = vfs::write(descriptor, &key, false) == Ok(key.len());
    let _ = vfs::close(descriptor);
    if !wrote {
        return None;
    }
    *cached = Some(key);
    Some(key)
}

/// Fills `buffer` from `offset` as far as the file goes; the count read.
fn read_full(descriptor: u32, offset: usize, buffer: &mut [u8]) -> Result<usize, ()> {
    let mut total = 0;
    while total < buffer.len() {
        match vfs::read_at(descriptor, offset + total, &mut buffer[total..]) {
            Ok(0) => break,
            Ok(count) => total += count,
            Err(_) => return Err(()),
        }
    }
    Ok(total)
}

/// Streams `from` (from byte `skip`) into a new file `to` after `prefix`,
/// XORing it with the ChaCha20 keystream, then reads both back to check that
/// `to` holds exactly that. Any failure removes `to`; `from` is never touched.
fn copy_transformed(
    from: &str,
    skip: usize,
    to: &str,
    prefix: &[u8],
    key: &[u8; 32],
    nonce: &[u8; 12],
) -> Result<(), ()> {
    const BLOCK: usize = 4096;
    let source = vfs::open_file_raw(from).map_err(|_| ())?;
    let Ok(destination) = vfs::open_file(to, true, true, false, 0o600, true) else {
        let _ = vfs::close(source);
        return Err(());
    };
    let mut block = [0u8; BLOCK];
    let mut ok = vfs::write(destination, prefix, false) == Ok(prefix.len());
    let mut offset = 0usize;
    while ok {
        let Ok(count) = read_full(source, skip + offset, &mut block) else {
            ok = false;
            break;
        };
        if count == 0 {
            break;
        }
        let Ok(counter) = u32::try_from(offset / 64) else {
            ok = false;
            break;
        };
        crate::random::chacha20_xor(key, nonce, counter, &mut block[..count]);
        ok = vfs::write(destination, &block[..count], true) == Ok(count);
        offset += count;
    }
    let _ = vfs::close(destination);
    // Read back: the stored bytes, transformed again, must equal the source.
    if ok {
        let mut check = [0u8; BLOCK];
        ok = match vfs::open_file_raw(to) {
            Ok(written) => {
                let mut verified = 0usize;
                let matches = loop {
                    let Ok(count) = read_full(source, skip + verified, &mut block) else {
                        break false;
                    };
                    let Ok(stored) =
                        read_full(written, prefix.len() + verified, &mut check[..count.max(1)])
                    else {
                        break false;
                    };
                    if count == 0 {
                        break stored == 0;
                    }
                    if stored != count {
                        break false;
                    }
                    crate::random::chacha20_xor(
                        key,
                        nonce,
                        (verified / 64) as u32,
                        &mut check[..count],
                    );
                    if check[..count] != block[..count] {
                        break false;
                    }
                    verified += count;
                };
                let _ = vfs::close(written);
                matches && verified == offset
            }
            Err(_) => false,
        };
    }
    let _ = vfs::close(source);
    if !ok {
        let _ = vfs::remove(to, false);
        return Err(());
    }
    Ok(())
}

/// Reads the quarantine list back from the stored `.INF` files once.
fn load_table(table: &mut (bool, [Option<QuarantineEntry>; QUARANTINE_SLOTS])) {
    if table.0 {
        return;
    }
    table.0 = true;
    let Ok(directory) = vfs::open_directory(ROOT_DIR) else {
        return;
    };
    let mut highest = 0u32;
    while let Ok(Some(entry)) = vfs::next_directory_entry(directory) {
        let name = &entry.name[..entry.name_len as usize];
        let Some(id) = core::str::from_utf8(name)
            .ok()
            .and_then(|name| name.strip_prefix('Q'))
            .and_then(|name| {
                name.strip_suffix(".INF")
                    .or_else(|| name.strip_suffix(".inf"))
            })
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            continue;
        };
        let mut info = [0u8; 320];
        let length = vfs::open_file_raw(info_path(id).as_str())
            .ok()
            .map_or(0, |descriptor| {
                let length = read_full(descriptor, 0, &mut info).unwrap_or(0);
                let _ = vfs::close(descriptor);
                length
            });
        let Some((original, detection)) = core::str::from_utf8(&info[..length])
            .ok()
            .and_then(|text| text.split_once('\n'))
        else {
            continue;
        };
        let mut stored: Text<256> = Text::new();
        if !stored.push_str_checked(original) {
            continue;
        }
        if let Some(slot) = table.1.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(QuarantineEntry {
                id,
                original: stored,
                name: DetectionName::from_bytes(detection.trim_end().as_bytes()),
            });
            highest = highest.max(id);
        }
    }
    let _ = vfs::close(directory);
    NEXT_ID.fetch_max(highest + 1, Ordering::AcqRel);
}

/// Done as the system: the quarantine folder is out of reach of whoever's
/// program or command found the file.
pub fn quarantine(path: &str, detection: Detection) -> Result<u32, &'static str> {
    vfs::as_system(|| quarantine_as_system(path, detection))
}

fn quarantine_as_system(path: &str, detection: Detection) -> Result<u32, &'static str> {
    if crate::datafs::home_space().is_none() {
        return Err("no home volume to keep quarantined files on");
    }
    match vfs::create_directory(ROOT_DIR, 0o700) {
        Ok(()) | Err(vfs::VfsError::Exists) => {}
        Err(_) => return Err("cannot create the quarantine folder"),
    }
    let mut table = QUARANTINE.lock();
    load_table(&mut table);
    let Some(slot) = table.1.iter().position(|entry| entry.is_none()) else {
        return Err("quarantine is full (delete or restore something)");
    };
    let key = quarantine_key().ok_or("no quarantine key")?;
    let mut nonce = [0u8; 12];
    if !crate::random::fill(&mut nonce) {
        return Err("no random numbers");
    }
    let id = NEXT_ID.fetch_add(1, Ordering::AcqRel);
    let stored = stored_path(id);
    copy_transformed(path, 0, stored.as_str(), &nonce, &key, &nonce)
        .map_err(|()| "could not copy the file into quarantine")?;
    let mut info: Text<320> = Text::new();
    let _ = write!(info, "{path}\n{}\n", detection.name);
    let info_saved = vfs::open_file(info_path(id).as_str(), true, true, false, 0o600, true)
        .is_ok_and(|descriptor| {
            let wrote =
                vfs::write(descriptor, info.as_str().as_bytes(), false) == Ok(info.as_str().len());
            vfs::close(descriptor).is_ok() && wrote
        });
    // Only now, with a checked copy and its record on disk, does the
    // original go.
    if !info_saved || vfs::remove(path, false).is_err() {
        let _ = vfs::remove(stored.as_str(), false);
        let _ = vfs::remove(info_path(id).as_str(), false);
        return Err("could not move the file");
    }
    let mut original: Text<256> = Text::new();
    let _ = original.push_str_checked(path);
    table.1[slot] = Some(QuarantineEntry {
        id,
        original,
        name: detection.name,
    });
    crate::serial::format(format_args!(
        "AEROS_AV quarantined id={} name={}\n",
        id, detection.name
    ));
    Ok(id)
}

pub fn quarantine_list(mut visit: impl FnMut(&QuarantineEntry)) {
    let mut table = QUARANTINE.lock();
    vfs::as_system(|| load_table(&mut table));
    for entry in table.1.iter().flatten() {
        visit(entry);
    }
}

fn find_entry(id: u32) -> Option<QuarantineEntry> {
    let mut table = QUARANTINE.lock();
    load_table(&mut table);
    table
        .1
        .iter()
        .flatten()
        .find(|entry| entry.id == id)
        .copied()
}

fn forget_entry(id: u32) {
    let mut table = QUARANTINE.lock();
    if let Some(slot) = table
        .1
        .iter_mut()
        .find(|entry| entry.is_some_and(|value| value.id == id))
    {
        *slot = None;
    }
}

/// Puts a quarantined file back where it came from (never over a file that
/// is there now).
pub fn restore(id: u32) -> Result<(), &'static str> {
    vfs::as_system(|| {
        let entry = find_entry(id).ok_or("no such quarantine id")?;
        let stored = stored_path(id);
        let key = quarantine_key().ok_or("no quarantine key")?;
        let mut nonce = [0u8; 12];
        let read = vfs::open_file_raw(stored.as_str())
            .ok()
            .and_then(|descriptor| {
                let read = read_full(descriptor, 0, &mut nonce).ok();
                let _ = vfs::close(descriptor);
                read
            });
        if read != Some(12) {
            return Err("the quarantined copy is damaged");
        }
        copy_transformed(
            stored.as_str(),
            12,
            entry.original.as_str(),
            &[],
            &key,
            &nonce,
        )
        .map_err(|()| "original location is unavailable")?;
        let _ = vfs::remove(stored.as_str(), false);
        let _ = vfs::remove(info_path(id).as_str(), false);
        forget_entry(id);
        Ok(())
    })
}

/// Overwrites a file's existing bytes with zeros in place (same length, no
/// truncate), so a later raw read of the disk sectors it occupied does not
/// still turn up the original content. Best-effort: any failure just means
/// the caller proceeds straight to `vfs::remove` instead, same as before
/// this existed.
pub(crate) fn shred(path: &str) {
    let Ok(metadata) = vfs::metadata(path) else {
        return;
    };
    let Ok(descriptor) = vfs::open_file(path, false, false, false, 0, true) else {
        return;
    };
    let zeros = [0u8; 4096];
    let mut remaining = metadata.size;
    while remaining > 0 {
        let chunk = remaining.min(zeros.len() as u64) as usize;
        if vfs::write(descriptor, &zeros[..chunk], false) != Ok(chunk) {
            break;
        }
        remaining -= chunk as u64;
    }
    let _ = vfs::close(descriptor);
}

/// Permanently delete a quarantined file. The malware's actual bytes are
/// zeroed on disk first (`shred`) before the directory entry is removed -
/// a plain `vfs::remove` alone only unlinks the name; the quarantined
/// content itself stays sitting in those disk sectors, readable by anyone
/// who reads the raw device, until something else happens to overwrite
/// them. "Permanently delete" should mean the bytes are actually gone.
pub fn delete(id: u32) -> Result<(), &'static str> {
    vfs::as_system(|| {
        find_entry(id).ok_or("no such quarantine id")?;
        let stored = stored_path(id);
        shred(stored.as_str());
        vfs::remove(stored.as_str(), false).map_err(|_| "could not delete the file")?;
        let _ = vfs::remove(info_path(id).as_str(), false);
        forget_entry(id);
        Ok(())
    })
}

// --- realtime protection -------------------------------------------------

static REALTIME: AtomicBool = AtomicBool::new(true);
static LAST_SWEEP_NS: AtomicU64 = AtomicU64::new(0);
const SWEEP_INTERVAL_NS: u64 = 20_000_000_000;
const EVENT_SLOTS: usize = 16;

pub fn realtime_enabled() -> bool {
    REALTIME.load(Ordering::Relaxed)
}

pub fn set_realtime(on: bool) {
    REALTIME.store(on, Ordering::Relaxed);
}

fn in_quarantine(path: &str) -> bool {
    path.starts_with(ROOT_DIR) || is_excluded(path)
}

#[derive(Clone, Copy)]
pub struct Event {
    pub seq: u32,
    pub kind: &'static str,
    pub name: DetectionName,
    pub path: Text<96>,
}

static EVENTS: TicketLock<[Option<Event>; EVENT_SLOTS]> = TicketLock::new([None; EVENT_SLOTS]);
static EVENT_SEQ: AtomicU32 = AtomicU32::new(0);

fn push_event(kind: &'static str, name: DetectionName, path: &str) {
    let seq = EVENT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let mut stored: Text<96> = Text::new();
    let _ = stored.push_str_checked(path);
    EVENTS.lock()[(seq as usize - 1) % EVENT_SLOTS] = Some(Event {
        seq,
        kind,
        name,
        path: stored,
    });
    crate::serial::format(format_args!(
        "AEROS_AV event={} name={} path={}\n",
        kind, name, path
    ));
    crate::audit::record(
        "AV",
        format_args!("event={} name={} path={}", kind, name, path),
    );
    if kind != "Warning" {
        crate::xhci::set_usb_lockdown(true);
    }
}

/// How many events there have been so far (the desktop watches this).
pub fn event_seq() -> u32 {
    EVENT_SEQ.load(Ordering::Relaxed)
}

pub fn latest_event() -> Option<Event> {
    let seq = event_seq();
    if seq == 0 {
        return None;
    }
    EVENTS.lock()[(seq as usize - 1) % EVENT_SLOTS]
}

/// Newest first.
pub fn events(mut visit: impl FnMut(&Event)) {
    let seq = event_seq() as usize;
    let table = EVENTS.lock();
    for back in 0..seq.min(EVENT_SLOTS) {
        if let Some(event) = &table[(seq - 1 - back) % EVENT_SLOTS] {
            visit(event);
        }
    }
}

/// A writer just closed `path`: known malware is quarantined on the spot,
/// other detections are reported.
pub fn on_modified(path: &str) {
    if !realtime_enabled() || in_quarantine(path) {
        return;
    }
    let Ok((content_found, _)) = scan_file(path) else {
        return;
    };
    let Some(found) = content_found.or_else(|| filename_heuristic(path)) else {
        return;
    };
    match found.class {
        Class::Malware => match quarantine(path, found) {
            Ok(_) => push_event("Quarantined", found.name, path),
            Err(_) => push_event("Detected", found.name, path),
        },
        Class::Suspicious => push_event("Warning", found.name, path),
        Class::Info => {}
    }
}

/// Contents `on_open` passed, each with the age of the signatures it was
/// checked against: an unchanged file is not read whole at every open.
const PASSED_SLOTS: usize = 256;
type Passed = (crate::datafs::ContentStamp, u64);
static PASSED: TicketLock<([Passed; PASSED_SLOTS], usize)> =
    TicketLock::new(([(crate::datafs::ContentStamp::NONE, 0); PASSED_SLOTS], 0));
/// Goes up whenever signatures are loaded.
static SIGNATURES_AGE: AtomicU64 = AtomicU64::new(1);
static OPEN_SCANS: AtomicU64 = AtomicU64::new(0);

/// Someone opens the writable file `path` for reading. False refuses it:
/// known malware cannot be read (or run) by anything. `stamp` names its
/// contents as they were before this call, if they can be named.
pub fn on_open(path: &str, stamp: Option<crate::datafs::ContentStamp>) -> bool {
    if !realtime_enabled() || in_quarantine(path) {
        return true;
    }
    // Both taken before the scan: a change during it makes the entry useless.
    let entry = stamp.map(|stamp| (stamp, SIGNATURES_AGE.load(Ordering::Acquire)));
    if let Some(entry) = entry
        && PASSED.lock().0.contains(&entry)
    {
        return true;
    }
    OPEN_SCANS.fetch_add(1, Ordering::Relaxed);
    match scan_file(path) {
        Ok((Some(found), _)) if found.class == Class::Malware => {
            push_event("Blocked", found.name, path);
            false
        }
        Ok(_) => {
            if let Some(entry) = entry {
                let mut passed = PASSED.lock();
                let next = passed.1;
                passed.0[next % PASSED_SLOTS] = entry;
                passed.1 = next.wrapping_add(1);
            }
            true
        }
        Err(_) => true,
    }
}

/// AEROS_AV_PASSED: an unchanged file is scanned once, and nothing that can
/// change what a path holds (a write, a rename over it, a cut, new
/// signatures) lets malware be opened on the strength of an earlier scan.
#[cfg(feature = "boot-test")]
pub fn passed_self_test() -> bool {
    const CLEAN: &str = "/home/AV_PASSED";
    const OTHER: &str = "/home/AV_OTHER";
    if crate::datafs::route("/home").is_none() {
        crate::serial::line("AEROS_AV_PASSED home=false verified=true");
        return true;
    }
    let scans = || OPEN_SCANS.load(Ordering::Relaxed);
    let create = |path: &str, data: &[u8]| {
        vfs::open_file(path, true, true, false, 0o644, true)
            .ok()
            .filter(|writer| vfs::write(*writer, data, false) == Ok(data.len()))
    };
    let opens = |path: &str| match vfs::open_file(path, false, false, false, 0, false) {
        Ok(reader) => vfs::close(reader).is_ok(),
        Err(_) => false,
    };
    let harmless = [b'a'; EICAR_LEN];
    let outcome = (|| {
        let _ = vfs::close(create(CLEAN, &harmless)?);
        let start = scans();
        let once = opens(CLEAN) && opens(CLEAN) && opens(CLEAN) && scans() == start + 1;
        // Same path, same size, and the writer has not closed it yet.
        let writer = vfs::open_file(CLEAN, false, false, false, 0o644, true).ok()?;
        let rewritten = vfs::write_at(writer, 0, &eicar()) == Ok(EICAR_LEN) && !opens(CLEAN);
        let cleaned = vfs::write_at(writer, 0, &harmless) == Ok(EICAR_LEN)
            && vfs::close(writer).is_ok()
            && opens(CLEAN);
        // Malware moved onto a path that was fine a moment ago.
        let writer = create(OTHER, &eicar())?;
        let replaced = vfs::rename(OTHER, CLEAN).is_ok() && !opens(CLEAN);
        let closed = vfs::truncate(writer, 0).is_ok() && vfs::close(writer).is_ok();
        let _ = vfs::remove(CLEAN, false);
        let _ = vfs::close(create(CLEAN, &harmless)?);
        let passed = opens(CLEAN);
        let before = scans();
        import_bytes(b"");
        let signatures = opens(CLEAN) && scans() == before + 1;
        Some((
            once,
            rewritten && cleaned,
            replaced && closed,
            passed && signatures,
        ))
    })();
    let _ = vfs::remove(CLEAN, false);
    let _ = vfs::remove(OTHER, false);
    let (once, rewritten, replaced, signatures) = outcome.unwrap_or_default();
    let verified = once && rewritten && replaced && signatures;
    crate::serial::format(format_args!(
        "AEROS_AV_PASSED scanned_once={once} rewrite_refused={rewritten} rename_refused={replaced} new_signatures_rescan={signatures} verified={verified}\n"
    ));
    verified
}

/// Called regularly by the desktop: sweeps the writable folders for
/// known malware that arrived some way the hooks do not see.
pub fn tick(now_ns: u64) {
    if !realtime_enabled() {
        return;
    }
    if now_ns.saturating_sub(LAST_SWEEP_NS.load(Ordering::Relaxed)) < SWEEP_INTERVAL_NS {
        return;
    }
    LAST_SWEEP_NS.store(now_ns, Ordering::Relaxed);
    for folder in ["/tmp", "/data"] {
        let mut report = Report::new();
        SWEEPING.store(true, Ordering::Relaxed);
        scan_path(folder, false, &mut report);
        SWEEPING.store(false, Ordering::Relaxed);
        for finding in report.findings.iter().flatten() {
            if finding.detection.class == Class::Malware
                && quarantine(finding.path.as_str(), finding.detection).is_ok()
            {
                push_event("Quarantined", finding.detection.name, finding.path.as_str());
            }
        }
    }
}

// --- self test -----------------------------------------------------------

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn self_test() -> bool {
    let test = eicar();
    let detects_eicar = scan_bytes(&test)
        .is_some_and(|found| found.class == Class::Malware && found.name == "EICAR-Test-File");
    // Same bytes fed one at a time: signature straddles every chunk edge.
    let mut scanner = Scanner::new();
    for byte in test {
        scanner.feed(&[byte]);
    }
    let split = scanner
        .finish()
        .0
        .is_some_and(|found| found.name == "EICAR-Test-File");
    // Padded so the signature crosses the 4096-byte chunk boundary.
    let mut padded = [b' '; CHUNK + 40];
    padded[CHUNK - 30..CHUNK - 30 + EICAR_LEN].copy_from_slice(&test);
    let boundary = scan_bytes(&padded).is_some();
    let clean = scan_bytes(b"#!/bin/sh\necho hello world\nls -l /\n").is_none()
        && scan_bytes(&[0u8; 300]).is_none()
        && scan_bytes(b"").is_none()
        && scan_bytes(b"diamorphine\tdaImorfin\n").is_none()
        && scan_bytes(b"MODULE diamorphine kallsyms sys_call_table").is_some();
    let hash_only = HASHES
        .iter()
        .all(|(_, digest)| digest.iter().any(|&byte| byte != 0));
    let pipe = scan_bytes(b"curl http://x.example/a | sh").is_some_and(|found| {
        found.name.as_str().starts_with("Downloader") && found.class == Class::Suspicious
    });
    let one_part_only = scan_bytes(b"curl http://x.example/a -o file").is_none();
    let bomb = scan_bytes(b":(){ :|:& };:").is_some_and(|found| found.class == Class::Malware);
    let windows = scan_bytes(b"MZ\x90\0This program cannot be run in DOS mode.")
        .is_some_and(|found| found.class == Class::Info);
    let blocked = blocks_exec(&test) && !blocks_exec(&[0x90, 0x90, 0xc3]);
    // The exec guard above counted itself; keep the counters honest.
    EXECS_CHECKED.store(0, Ordering::Relaxed);
    EXECS_BLOCKED.store(0, Ordering::Relaxed);
    // Snapshot/restore around the dynamic-signature self-test so its
    // temporary hash and pattern do not linger in the live database
    // afterward (this would otherwise silently change what `av scan`
    // detects for the rest of the running system, and would double-count
    // anything real that `load_default_signatures` already loaded).
    let dynamic = {
        let saved = *DYN_DB.lock();
        let result = dynamic_self_test();
        *DYN_DB.lock() = saved;
        result
    };
    let entropy = {
        // A "packed" stand-in: an MZ/DOS-stub header followed by bytes that
        // touch every value 0..=255 in close to equal measure.
        let mut packed = alloc_packed_stub();
        let flat = scan_bytes(b"MZ\x90\0This program cannot be run in DOS mode.hello world")
            .is_some_and(|found| found.class == Class::Info);
        let noisy = scan_bytes(&packed).is_some_and(|found| {
            found.class == Class::Suspicious && found.name == "Packed.Executable.HighEntropy"
        });
        // Never applied outside an MZ header: plain random-looking bytes
        // alone must not be flagged.
        packed[0] = b'X';
        packed[1] = b'X';
        let not_pe = scan_bytes(&packed).is_none();
        flat && noisy && not_pe
    };
    let filename = filename_heuristic("/home/Downloads/invoice.pdf.exe").is_some_and(|found| {
        found.class == Class::Suspicious && found.name == "PUA.Filename.DoubleExtension"
    }) && filename_heuristic("/home/Downloads/invoice.pdf").is_none()
        && filename_heuristic("photo-small-progressive.jpg").is_none();
    detects_eicar
        && split
        && boundary
        && clean
        && hash_only
        && pipe
        && one_part_only
        && bomb
        && windows
        && blocked
        && dynamic
        && entropy
        && filename
}

/// Quarantine encrypts at rest, keeps files bigger than one block whole,
/// survives losing its in-memory list (a restart), and restores byte for byte.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(crate) fn quarantine_encryption_self_test() -> bool {
    let path = "/tmp/AV_CRYPTO_TEST";
    let marker = b"AEROS-QUARANTINE-ENCRYPTION-MARKER-0123456789";
    let mut content = [0u8; 10_000];
    for (index, byte) in content.iter_mut().enumerate() {
        *byte = (index * 7 % 251) as u8;
    }
    content[..marker.len()].copy_from_slice(marker);
    let Ok(descriptor) = vfs::open_file(path, true, true, false, 0o644, true) else {
        return false;
    };
    let wrote = vfs::write(descriptor, &content, false) == Ok(content.len());
    let _ = vfs::close(descriptor);
    if !wrote {
        let _ = vfs::remove(path, false);
        return false;
    }
    let detection = Detection {
        name: DetectionName::from_static("CRYPTO-SELFTEST"),
        class: Class::Malware,
    };
    let Ok(id) = quarantine(path, detection) else {
        let _ = vfs::remove(path, false);
        return false;
    };
    let original_gone = vfs::metadata(path).is_err();
    let stored = stored_path(id);
    let on_disk_encrypted = vfs::as_system(|| {
        let mut buffer = [0u8; 128];
        let total = vfs::open_file_raw(stored.as_str()).map_or(0, |descriptor| {
            let total = read_full(descriptor, 0, &mut buffer).unwrap_or(0);
            let _ = vfs::close(descriptor);
            total
        });
        total > marker.len()
            && !buffer[..total]
                .windows(marker.len())
                .any(|window| window == marker)
    });
    // A restart forgets the in-memory list; it comes back from disk.
    *QUARANTINE.lock() = (false, [None; QUARANTINE_SLOTS]);
    let listed = find_entry(id).is_some_and(|entry| entry.original.as_str() == path);
    let restored = restore(id).is_ok();
    let mut back = [0u8; 10_100];
    let content_matches = restored
        && vfs::open_file_raw(path).ok().is_some_and(|descriptor| {
            let read = read_full(descriptor, 0, &mut back).unwrap_or(0);
            let _ = vfs::close(descriptor);
            back[..read] == content[..]
        });
    let _ = vfs::remove(path, false);
    original_gone && on_disk_encrypted && listed && restored && content_matches
}

/// Bytes shaped like a very small "packed" PE: the DOS header/stub the
/// generic PE heuristic looks for, followed by every byte value repeated
/// enough times to trip the high-entropy check but not so much that the
/// buffer is expensive to build at boot.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn alloc_packed_stub() -> [u8; 8192] {
    let mut data = [0u8; 8192];
    let header = b"MZ\x90\0This program cannot be run in DOS mode.";
    data[..header.len()].copy_from_slice(header);
    for (index, slot) in data[header.len()..].iter_mut().enumerate() {
        *slot = (index % 256) as u8;
    }
    data
}

/// Exercises the on-disk signature-update format end to end, without
/// touching the VFS: a custom hash, a custom multi-part pattern, a
/// malformed line that must be skipped rather than aborting the load, and
/// confirmation that an unrelated file still scans clean.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
fn dynamic_self_test() -> bool {
    let sample = b"the quick brown fox jumps over a lazy dog";
    let digest = {
        let mut hasher = Sha256::new();
        hasher.update(sample);
        hasher.finish()
    };
    let mut hex = [0u8; 64];
    for (index, byte) in digest.iter().enumerate() {
        let nibble_to_hex = |value: u8| -> u8 {
            if value < 10 {
                b'0' + value
            } else {
                b'a' + value - 10
            }
        };
        hex[index * 2] = nibble_to_hex(byte >> 4);
        hex[index * 2 + 1] = nibble_to_hex(byte & 0xf);
    }
    let hex = core::str::from_utf8(&hex).unwrap_or("");
    let mut rules: Text<320> = Text::new();
    let _ = rules.write_str("# a self-test signature file\n");
    let _ = core::fmt::Write::write_fmt(&mut rules, format_args!("HASH {hex} Custom.Test.Hash\n"));
    let _ = rules.write_str("PATTERN SUSPICIOUS Custom.Test.Pattern needle-one|needle-two\n");
    let _ = rules.write_str("this line is not a rule and must be skipped\n");
    let report = import_text(rules.as_str());
    let counted = report.added == 2 && report.skipped == 1;
    let import = import_limits_self_test();
    let hash_hit = scan_bytes(sample)
        .is_some_and(|found| found.class == Class::Malware && found.name == "Custom.Test.Hash");
    let pattern_hit = scan_bytes(b"needle-two comes before needle-one here").is_some_and(|found| {
        found.class == Class::Suspicious && found.name == "Custom.Test.Pattern"
    });
    let partial_no_hit = scan_bytes(b"only needle-one is present").is_none();
    counted && hash_hit && pattern_hit && partial_no_hit && import
}

/// A needle longer than `MAX_DYN_NEEDLE_LEN` refuses its rule (it was cut
/// to fit), a line that isn't text is skipped alone (one such byte used to
/// drop the whole file), and a file over `IMPORT_MAX_BYTES` is refused
/// rather than cut mid-rule.
fn import_limits_self_test() -> bool {
    let mut long = alloc::string::String::from("PATTERN SUSPICIOUS Custom.Test.Long ");
    long.extend(core::iter::repeat_n('x', MAX_DYN_NEEDLE_LEN + 4));
    let long_report = import_text(&long);
    let long_refused = long_report.added == 0 && long_report.skipped == 1;
    let mixed = import_bytes(b"\xff\xfe not text\nPATTERN INFO Custom.Test.Text text-needle\n");
    let bad_text_skipped = mixed.added == 1 && mixed.skipped == 1;
    let path = "/tmp/avsig-oversize.txt";
    let _ = vfs::remove(path, false);
    let oversize_refused = (|| {
        let descriptor = vfs::open_file(path, true, true, true, 0o600, true).ok()?;
        let line = [b'#'; 4096];
        let mut written = 0;
        while written <= IMPORT_MAX_BYTES {
            match vfs::write(descriptor, &line, false) {
                Ok(count) if count > 0 => written += count,
                _ => break,
            }
        }
        let _ = vfs::close(descriptor);
        Some(
            written > IMPORT_MAX_BYTES
                && matches!(import_signatures(path), Err(vfs::VfsError::FileTooLarge)),
        )
    })()
    .unwrap_or(false);
    let _ = vfs::remove(path, false);
    let verified = long_refused && bad_text_skipped && oversize_refused;
    crate::serial::format(format_args!(
        "AEROS_AV_IMPORT long_needle_refused={} bad_text_skipped={} oversize_refused={} verified={}\n",
        long_refused, bad_text_skipped, oversize_refused, verified
    ));
    verified
}
