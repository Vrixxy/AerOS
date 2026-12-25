use core::arch::asm;
use core::arch::x86_64::__cpuid_count;

use crate::memory::FrameAllocator;

const EFER_MSR: u32 = 0xc000_0080;
const EFER_SVME: u64 = 1 << 12;
const VM_CR_MSR: u32 = 0xc001_0114;
const VM_HSAVE_PA_MSR: u32 = 0xc001_0117;
const VM_CR_SVMDIS: u64 = 1 << 4;
const VM_CR_LOCK: u64 = 1 << 3;
const FS_BASE_MSR: u32 = 0xc000_0100;
const GS_BASE_MSR: u32 = 0xc000_0101;
const KERNEL_GS_BASE_MSR: u32 = 0xc000_0102;
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
const TSC_AUX_MSR: u32 = 0xc000_0103;

pub(crate) const PAGE_SIZE: u64 = 4096;

/// Whether `port` is in the `size`-port window at `base`. The guest programs
/// `base` (all ones during a BAR size probe), so `base + size` may not fit.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn port_in_window(port: u16, base: u32, size: u32) -> bool {
    (port as u32)
        .checked_sub(base)
        .is_some_and(|offset| offset < size)
}

/// A device window the guest moved to the top of the port space (a BAR size
/// probe writes all ones) holds no port and doesn't overflow.
#[cfg(feature = "boot-test")]
pub fn port_window_self_test() -> bool {
    port_in_window(0xc020, 0xc020, 0x20)
        && port_in_window(0xc03f, 0xc020, 0x20)
        && !port_in_window(0xc040, 0xc020, 0x20)
        && !port_in_window(0xc01f, 0xc020, 0x20)
        && !port_in_window(0xffff, 0xffff_ffe0, 0x20)
        && !port_in_window(0, 0xffff_ffe0, 0x20)
        && !port_in_window(0xffff, 0xffff_ffff, 0x20)
}
const PAGE_2M: u64 = 0x20_0000;
pub(crate) const GUEST_RAM_PAGES: u64 = 8192;
const NPT_PAGES: u64 = 3;
const IOPM_PAGES: u64 = 3;
const MSRPM_PAGES: u64 = 2;
pub(crate) const GUEST_ENTRY: u64 = 0x2000;
pub(crate) const GUEST_STACK: u64 = 0x1000;
pub(crate) const LONG_ENTRY: u64 = 0x2_0000;
pub(crate) const LONG_STACK: u64 = 0x8000;
pub(crate) const LONG_PML4: u64 = 0x1000;
const LONG_PDPT: u64 = 0x4000;
const LONG_PD: u64 = 0x5000;
pub(crate) const CR0_LONG: u64 = 0x8000_0031;
pub(crate) const CR4_PAE: u64 = 1 << 5;
pub(crate) const EFER_LME: u64 = 1 << 8;
pub(crate) const EFER_LMA: u64 = 1 << 10;
pub(crate) const GUEST_MARKER_ADDR: u64 = 0x9000;
pub(crate) const GUEST_MARKER: u32 = 0xae05_2d05;
pub(crate) const GUEST_HIGH_ADDR: u64 = 0x0140_0000;
pub(crate) const GUEST_HIGH_VALUE: u32 = 0xcafe_f00d;
pub(crate) const GUEST_HIGH_MARKER_ADDR: u64 = 0x9004;
pub(crate) const COM1: u16 = 0x3f8;
pub(crate) const MAX_EXITS: u32 = 4096;
pub(crate) const GUEST_LOG_MAX: usize = 64;

const EXIT_IOIO: u64 = 0x07b;
const EXIT_HLT: u64 = 0x078;
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
const EXIT_INTR: u64 = 0x060;
#[cfg(feature = "linux-guest")]
const EXIT_IRET: u64 = 0x074;
const EXIT_CPUID: u64 = 0x072;
const EXIT_MSR: u64 = 0x07c;
const EXIT_VMMCALL: u64 = 0x081;
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
const EXIT_PAUSE: u64 = 0x077;
/// The guest can take interrupts again (`ask_for_window`).
#[cfg(feature = "linux-guest")]
const EXIT_VINTR: u64 = 0x064;
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
const EXIT_SHUTDOWN: u64 = 0x07f;
const EXIT_NPF: u64 = 0x400;

/// Kinds of exit counted for GUEST.LOG's `AEROS_VM_PROFILE` line.
const PROFILE_KINDS: usize = 8;
const PROFILE_NAMES: [&str; PROFILE_KINDS] =
    ["io", "msr", "npf", "intr", "hlt", "pause", "cpuid", "other"];

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn profile_kind(exit: u64) -> usize {
    match exit {
        EXIT_IOIO => 0,
        EXIT_MSR => 1,
        EXIT_NPF => 2,
        EXIT_INTR => 3,
        EXIT_HLT => 4,
        EXIT_PAUSE => 5,
        EXIT_CPUID => 6,
        _ => 7,
    }
}

/// One line saying how often the guest stopped, why, and how long AerOS
/// spent on it (microseconds), so a slow guest can be diagnosed from a log.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn profile_line(
    counts: &[u64; PROFILE_KINDS],
    ticks: &[u64; PROFILE_KINDS],
    lock_wait: u64,
    tsc_hz: u64,
) -> alloc::string::String {
    use core::fmt::Write;
    let micros = |t: u64| (u128::from(t) * 1_000_000 / u128::from(tsc_hz.max(1))) as u64;
    let mut line = alloc::string::String::from("AEROS_VM_PROFILE");
    for ((name, count), spent) in PROFILE_NAMES.iter().zip(counts).zip(ticks) {
        let _ = write!(line, " {name}={count}/{}us", micros(*spent));
    }
    let _ = writeln!(line, " lock_wait={}us", micros(lock_wait));
    line
}

#[cfg(feature = "linux-guest")]
const INTERCEPT_INTR: u32 = 1 << 0;
#[cfg(feature = "linux-guest")]
const INTERCEPT_VINTR: u32 = 1 << 4;
const INTERCEPT_HLT: u32 = 1 << 24;
const INTERCEPT_IOIO_PROT: u32 = 1 << 27;
const INTERCEPT_CPUID: u32 = 1 << 18;
const INTERCEPT_MSR_PROT: u32 = 1 << 28;
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
const INTERCEPT_PAUSE: u32 = 1 << 23;
const INTERCEPT2_VMRUN: u32 = 1;
const INTERCEPT2_VMMCALL: u32 = 1 << 1;
/// VMLOAD, VMSAVE, STGI, CLGI and SKINIT: a guest that turns on EFER.SVME
/// would otherwise run them on host physical addresses and the host GIF.
const INTERCEPT2_SVM_INSTRUCTIONS: u32 = 0b11111 << 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GuestMode {
    Real,
    Long,
}

#[derive(Clone, Copy)]
pub struct VmReport {
    pub svm_supported: bool,
    pub npt_supported: bool,
    pub svm_enabled: bool,
    pub locked_off: bool,
    pub guest_ram_bytes: u64,
    pub exits: u32,
    pub io_writes: u32,
    pub cpuid_exits: u32,
    pub msr_exits: u32,
    pub last_exit_code: u64,
    pub halted: bool,
    pub console_len: usize,
    pub console_ok: bool,
    pub guest_marker: u32,
    pub high_marker: u32,
    pub verified: bool,
}

impl VmReport {
    const fn early(svm: bool, npt: bool, enabled: bool, locked: bool) -> Self {
        Self {
            svm_supported: svm,
            npt_supported: npt,
            svm_enabled: enabled,
            locked_off: locked,
            guest_ram_bytes: 0,
            exits: 0,
            io_writes: 0,
            cpuid_exits: 0,
            msr_exits: 0,
            last_exit_code: 0,
            halted: false,
            console_len: 0,
            console_ok: false,
            guest_marker: 0,
            high_marker: 0,
            verified: false,
        }
    }
}

fn svm_status() -> (bool, bool) {
    let extended = __cpuid_count(0x8000_0000, 0);
    let svm_supported =
        extended.eax >= 0x8000_0001 && __cpuid_count(0x8000_0001, 0).ecx & (1 << 2) != 0;
    let npt_supported =
        svm_supported && extended.eax >= 0x8000_000a && __cpuid_count(0x8000_000a, 0).edx & 1 != 0;
    (svm_supported, npt_supported)
}

fn prepare_svm() -> bool {
    let (svm_supported, npt_supported) = svm_status();
    if !svm_supported || !npt_supported {
        return false;
    }
    let vm_cr = read_msr(VM_CR_MSR);
    if vm_cr & VM_CR_SVMDIS != 0 && vm_cr & VM_CR_LOCK != 0 {
        return false;
    }
    if vm_cr & VM_CR_SVMDIS != 0 {
        // SAFETY: clears the firmware's SVM-disable bit (not locked, checked
        // above); nothing else in VM_CR changes.
        unsafe { write_msr(VM_CR_MSR, vm_cr & !VM_CR_SVMDIS) };
    }
    // SAFETY: only sets EFER.SVME, which enables the SVM instructions.
    unsafe { write_msr(EFER_MSR, read_msr(EFER_MSR) | EFER_SVME) };
    read_msr(EFER_MSR) & EFER_SVME != 0
}

pub fn self_test(frames: &mut FrameAllocator) -> VmReport {
    let (svm_supported, npt_supported) = svm_status();
    if !svm_supported || !npt_supported {
        return VmReport::early(svm_supported, npt_supported, false, false);
    }
    let vm_cr = read_msr(VM_CR_MSR);
    if vm_cr & VM_CR_SVMDIS != 0 && vm_cr & VM_CR_LOCK != 0 {
        return VmReport::early(true, npt_supported, false, true);
    }
    if !prepare_svm() {
        return VmReport::early(true, npt_supported, false, false);
    }

    let real = run_mode(frames, GuestMode::Real, npt_supported);
    let long = run_mode(frames, GuestMode::Long, npt_supported);
    crate::serial::format(format_args!(
        "AEROS_VM64 guest_ram_bytes={} exits={} io_writes={} cpuid_exits={} msr_exits={} last_exit_code={:#x} halted={} console_len={} console_ok={} high_marker={:#x} guest_marker={:#x} verified={}\n",
        long.guest_ram_bytes,
        long.exits,
        long.io_writes,
        long.cpuid_exits,
        long.msr_exits,
        long.last_exit_code,
        long.halted,
        long.console_len,
        long.console_ok,
        long.high_marker,
        long.guest_marker,
        long.verified,
    ));
    run_linux(frames);
    real
}

fn run_mode(frames: &mut FrameAllocator, mode: GuestMode, npt_supported: bool) -> VmReport {
    let Some(mut vm) = Vm::new(frames, mode) else {
        return VmReport::early(true, npt_supported, true, false);
    };
    vm.load_guest();

    let host_fs = read_msr(FS_BASE_MSR);
    let host_gs = read_msr(GS_BASE_MSR);
    let host_kernel_gs = read_msr(KERNEL_GS_BASE_MSR);
    // SAFETY: `vm.hsave` is this VM's own host-save page.
    unsafe { write_msr(VM_HSAVE_PA_MSR, vm.hsave) };
    match mode {
        GuestMode::Real => crate::serial::line("AEROS_VM_LAUNCH guest=aeros-smoke"),
        GuestMode::Long => crate::serial::line("AEROS_VM_LAUNCH guest=aeros-longmode"),
    }
    vm.run();
    let tag = match mode {
        GuestMode::Real => "AEROS_VM_CONSOLE",
        GuestMode::Long => "AEROS_VM64_CONSOLE",
    };
    crate::serial::format(format_args!("{} bytes={} text=", tag, vm.console_len));
    for &byte in &vm.console[..vm.console_len] {
        if byte == b'\n' {
            crate::serial::text("\\n");
        } else {
            crate::serial::byte(byte);
        }
    }
    crate::serial::text("\n");
    // SAFETY: puts back the host's own FS/GS bases, read before the run.
    unsafe {
        write_msr(FS_BASE_MSR, host_fs);
        write_msr(GS_BASE_MSR, host_gs);
        write_msr(KERNEL_GS_BASE_MSR, host_kernel_gs);
    }

    // SAFETY: inside the VM's own guest RAM (`GUEST_RAM_PAGES` pages).
    let marker = unsafe {
        core::ptr::read_volatile((vm.guest_ram + GUEST_MARKER_ADDR) as usize as *const u32)
    };
    // SAFETY: as above.
    let high_marker = unsafe {
        core::ptr::read_volatile((vm.guest_ram + GUEST_HIGH_MARKER_ADDR) as usize as *const u32)
    };
    let console_ok =
        vm.console_len == GUEST_MESSAGE.len() && vm.console[..vm.console_len] == GUEST_MESSAGE[..];
    let verified = vm.halted
        && console_ok
        && marker == GUEST_MARKER
        && high_marker == GUEST_HIGH_VALUE
        && vm.io_writes as usize >= GUEST_MESSAGE.len()
        && vm.cpuid_exits >= 1
        && vm.msr_exits >= 1;

    let report = VmReport {
        svm_supported: true,
        npt_supported,
        svm_enabled: true,
        locked_off: false,
        guest_ram_bytes: GUEST_RAM_PAGES * PAGE_SIZE,
        exits: vm.exits,
        io_writes: vm.io_writes,
        cpuid_exits: vm.cpuid_exits,
        msr_exits: vm.msr_exits,
        last_exit_code: vm.last_exit_code,
        halted: vm.halted,
        console_len: vm.console_len,
        console_ok,
        guest_marker: marker,
        high_marker,
        verified,
    };
    vm.release(frames);
    report
}

pub(crate) const LINUX_LOAD: u64 = 0x10_0000;
pub(crate) const LINUX_BOOT_PARAMS: u64 = 0x7000;
const LINUX_CMDLINE: u64 = 0x1_0000;
pub(crate) const LINUX_STACK: u64 = 0xf000;
pub(crate) const LINUX_MESSAGE: &[u8] = b"LINUX\n";
const LINUX_CMDLINE_TEXT: &[u8] = b"console=ttyS0,115200 earlyprintk=serial,ttyS0,115200\0";

pub(crate) static LINUX_PROBE: [u8; 2048] = make_linux_probe();

const fn make_linux_probe() -> [u8; 2048] {
    let mut img = [0u8; 2048];
    img[0x1f1] = 1;
    img[0x1fe] = 0x55;
    img[0x1ff] = 0xaa;
    img[0x202] = b'H';
    img[0x203] = b'd';
    img[0x204] = b'r';
    img[0x205] = b'S';
    img[0x206] = 0x0f;
    img[0x207] = 0x02;
    img[0x236] = 0x01;
    let payload: &[u8] = &[
        0xba, 0xf8, 0x03, 0x00, 0x00, 0xb0, b'L', 0xee, 0xb0, b'I', 0xee, 0xb0, b'N', 0xee, 0xb0,
        b'U', 0xee, 0xb0, b'X', 0xee, 0xb0, b'\n', 0xee, 0x48, 0xc7, 0xc0, 0x00, 0x90, 0x00, 0x00,
        0xc7, 0x00, 0x05, 0x2d, 0x05, 0xae, 0x0f, 0xb7, 0x86, 0xfe, 0x01, 0x00, 0x00, 0x48, 0xc7,
        0xc3, 0x04, 0x90, 0x00, 0x00, 0x89, 0x03, 0xf4,
    ];
    let start = 1024 + 0x200;
    let mut i = 0;
    while i < payload.len() {
        img[start + i] = payload[i];
        i += 1;
    }
    img
}

/// How the Linux guest's last starts went, kept in `/data/LINUXCPU.DAT`:
/// boots in a row where its agent never came up, and how many more boots
/// run it on two vCPUs.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct LinuxStartRecord {
    pub failures: u8,
    pub fallback_boots: u8,
}

const START_RECORD_PATH: &str = "/data/LINUXCPU.DAT";
const START_RECORD_MAGIC: &[u8; 2] = b"LC";
/// Boots on two vCPUs after two failed starts, before the full count is
/// tried again (so a fix, or a passing fault, is picked up by itself).
const FALLBACK_BOOTS: u8 = 5;

impl LinuxStartRecord {
    fn decode(bytes: &[u8]) -> Self {
        match bytes {
            [b'L', b'C', failures, fallback] => Self {
                failures: *failures,
                fallback_boots: (*fallback).min(FALLBACK_BOOTS),
            },
            _ => Self::default(),
        }
    }

    fn encode(self) -> [u8; 4] {
        [
            START_RECORD_MAGIC[0],
            START_RECORD_MAGIC[1],
            self.failures,
            self.fallback_boots,
        ]
    }
}

/// This boot's vCPU count (of `full`) and the record to keep until the
/// guest's agent comes up: two failed starts in a row put the guest on two
/// vCPUs for `FALLBACK_BOOTS` boots, then the full count is tried again.
pub fn linux_start_plan(record: LinuxStartRecord, full: usize) -> (usize, LinuxStartRecord) {
    let mut next = record;
    if next.fallback_boots == 0 && next.failures >= 2 {
        next.fallback_boots = FALLBACK_BOOTS;
        next.failures = 0;
    }
    let count = if next.fallback_boots > 0 {
        full.min(2)
    } else {
        full
    };
    next.fallback_boots = next.fallback_boots.saturating_sub(1);
    next.failures = next.failures.saturating_add(1);
    (count, next)
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn load_start_record() -> LinuxStartRecord {
    crate::vfs::as_system(|| {
        let mut bytes = [0u8; 5];
        let Ok(descriptor) =
            crate::vfs::open_file(START_RECORD_PATH, false, false, false, 0, false)
        else {
            return LinuxStartRecord::default();
        };
        let read = crate::vfs::read(descriptor, &mut bytes);
        let _ = crate::vfs::close(descriptor);
        read.ok()
            .and_then(|length| bytes.get(..length))
            .map_or_else(LinuxStartRecord::default, LinuxStartRecord::decode)
    })
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn save_start_record(record: LinuxStartRecord) {
    crate::vfs::as_system(|| {
        if let Ok(descriptor) =
            crate::vfs::open_file(START_RECORD_PATH, true, false, true, 0o644, true)
        {
            let _ = crate::vfs::write(descriptor, &record.encode(), false);
            let _ = crate::vfs::close(descriptor);
        }
    });
}

#[cfg(feature = "linux-guest")]
static START_FAILING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Whether the guest failed to come up the last time.
#[cfg(feature = "linux-guest")]
fn linux_start_failing() -> bool {
    START_FAILING.load(core::sync::atomic::Ordering::Relaxed)
}

/// How many vCPUs to give the guest this boot, out of `full`, after its
/// last starts; this start counts as failed until `linux_start_succeeded`.
#[cfg(feature = "linux-guest")]
pub fn linux_start_vcpus(full: usize) -> usize {
    let record = load_start_record();
    START_FAILING.store(record.failures > 0, core::sync::atomic::Ordering::Relaxed);
    let (count, next) = linux_start_plan(record, full);
    save_start_record(next);
    crate::serial::format(format_args!(
        "AEROS_VM_START failures={} fallback_boots={} vcpus={count} of {full}\n",
        record.failures, record.fallback_boots
    ));
    count
}

/// The guest's agent came up: its start record forgets the failures (once
/// per boot).
#[cfg(feature = "linux-guest")]
pub fn linux_start_succeeded() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let mut record = load_start_record();
    record.failures = 0;
    save_start_record(record);
}

/// Two failed starts put the guest on two vCPUs for five boots and then
/// back on all of them; a start that comes up clears the count; a damaged
/// record reads as a fresh one. `(plan, record)`.
pub fn start_fallback_self_test() -> (bool, bool) {
    let mut record = LinuxStartRecord::default();
    let mut counts = [0usize; 9];
    for (boot, count) in counts.iter_mut().enumerate() {
        let (planned, next) = linux_start_plan(record, 8);
        *count = planned;
        record = next;
        // Boots 0 and 1 fail; the fallback boots come up.
        if boot >= 2 {
            record.failures = 0;
        }
    }
    let plan = counts == [8, 8, 2, 2, 2, 2, 2, 8, 8];
    let (fresh, _) = linux_start_plan(
        LinuxStartRecord {
            failures: 1,
            fallback_boots: 0,
        },
        8,
    );
    let kept = LinuxStartRecord::decode(
        &LinuxStartRecord {
            failures: 3,
            fallback_boots: 2,
        }
        .encode(),
    );
    let parse = fresh == 8
        && kept
            == (LinuxStartRecord {
                failures: 3,
                fallback_boots: 2,
            })
        && LinuxStartRecord::decode(b"LC\x01\xff").fallback_boots == FALLBACK_BOOTS
        && LinuxStartRecord::decode(b"XX\x09\x01") == LinuxStartRecord::default()
        && LinuxStartRecord::decode(b"LC\x01") == LinuxStartRecord::default();
    (plan, parse)
}

/// The guest's CMOS clock registers for `unix` seconds (UTC), in BCD:
/// seconds, minutes, hours (24-hour), weekday (1 = Sunday), day, month,
/// year in the century, century.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub(crate) fn cmos_clock(unix: u64) -> [u8; 8] {
    let bcd = |value: u64| (((value / 10) % 10) << 4 | (value % 10)) as u8;
    let days = unix / 86_400;
    let rest = unix % 86_400;
    // Days to a civil date (proleptic Gregorian, H. Hinnant's method).
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted - era * 146_097;
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    // 1970-01-01 was a Thursday (5 when Sunday is 1).
    let weekday = (days + 4) % 7 + 1;
    [
        bcd(rest % 60),
        bcd(rest / 60 % 60),
        bcd(rest / 3_600),
        weekday as u8,
        bcd(day),
        bcd(month),
        bcd(year % 100),
        bcd(year / 100),
    ]
}

/// The guest's clock chip shows the real date: a September date, a winter
/// evening and a leap day, with the right weekdays.
/// How much RAM the Linux guest may be given when `free` bytes are free:
/// up to half (its pieces are backed as it touches them, and its page cache
/// would otherwise grow into what AerOS needs), and never less than the
/// 2 GiB-or-all-but-384-MiB it always had.
pub fn linux_ram_budget(free: u64) -> u64 {
    const MIB: u64 = 1024 * 1024;
    let classic = free.saturating_sub(384 * MIB).min(2048 * MIB);
    (free / 2).max(classic)
}

/// The guest RAM rule on a 4 GiB, a 16 GiB and a 6 GiB machine.
pub fn ram_budget_self_test() -> bool {
    const GIB: u64 = 1024 * 1024 * 1024;
    linux_ram_budget(3 * GIB + GIB / 5) == 2 * GIB
        && linux_ram_budget(14 * GIB) == 7 * GIB
        && linux_ram_budget(5 * GIB) == 5 * GIB / 2
        && linux_ram_budget(GIB) == GIB - 384 * 1024 * 1024
}

pub fn cmos_clock_self_test() -> bool {
    cmos_clock(1_788_685_200) == [0x00, 0x00, 0x09, 1, 0x06, 0x09, 0x26, 0x20]
        && cmos_clock(1_796_672_465) == [0x05, 0x41, 0x19, 2, 0x07, 0x12, 0x26, 0x20]
        && cmos_clock(951_868_799) == [0x59, 0x59, 0x23, 3, 0x29, 0x02, 0x00, 0x20]
}

/// Bytes of an SVM MSR permission map that cover its three MSR ranges.
const MSR_MAP_BYTES: usize = 0x1800;

/// MSRs the Linux guest may write itself: the processor keeps the guest's own
/// copy of each (VMRUN and #VMEXIT, VMLOAD and VMSAVE), so no such write
/// reaches AerOS. PRED_CMD keeps no state:
/// it only flushes branch predictors, the guest's own IBPB.
const GUEST_WRITABLE_MSRS: [u32; 12] = [
    0x49,
    0x174,
    0x175,
    0x176,
    0xc000_0080,
    0xc000_0081,
    0xc000_0082,
    0xc000_0083,
    0xc000_0084,
    0xc000_0100,
    0xc000_0101,
    0xc000_0102,
];

/// SVM and SMM control MSRs, which the guest may not even read.
const GUEST_UNREADABLE_MSRS: [u32; 6] = [
    0xc001_0112,
    0xc001_0113,
    0xc001_0114,
    0xc001_0116,
    0xc001_0117,
    0xc001_0118,
];

const PAT_MSR: u32 = 0x277;
/// The PAT after a reset, as the guest reads it until it sets its own.
const PAT_RESET: u64 = 0x0007_0406_0007_0406;
/// What the guest runs with whatever it sets: every type is write-back.
/// All its memory is ordinary RAM, its devices are AerOS's code, and Linux
/// maps a screen's memory uncached for apps, which made each picture take
/// about fifty times as long. A mapping of real device memory stays uncached
/// through its nested page.
const GUEST_PAT: u64 = 0x0606_0606_0606_0606;

/// Where `msr`'s two bits (read, write) sit in a permission map: the byte
/// and the read bit's shift. `None` outside the map's ranges (those MSRs
/// always exit).
fn msr_slot(msr: u32) -> Option<(usize, u32)> {
    let (base, index) = match msr {
        0..=0x1fff => (0usize, msr),
        0xc000_0000..=0xc000_1fff => (0x800, msr - 0xc000_0000),
        0xc001_0000..=0xc001_1fff => (0x1000, msr - 0xc001_0000),
        _ => return None,
    };
    Some((base + index as usize / 4, (index % 4) * 2))
}

/// Fills a guest MSR permission map, deny by default: every write exits (and
/// `handle_msr` drops or emulates it) except `GUEST_WRITABLE_MSRS`, since a
/// guest write to any other MSR would change AerOS's own processor state
/// (shadow stacks, XSS, TSC scaling, performance counters...). Reads stay
/// direct except the SVM and SMM controls.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn build_msr_permissions(map: &mut [u8; MSR_MAP_BYTES]) {
    map.fill(0xaa);
    for msr in GUEST_WRITABLE_MSRS {
        if let Some((byte, bit)) = msr_slot(msr) {
            map[byte] &= !(2 << bit);
        }
    }
    for msr in GUEST_UNREADABLE_MSRS.into_iter().chain([PAT_MSR]) {
        if let Some((byte, bit)) = msr_slot(msr) {
            map[byte] |= 3 << bit;
        }
    }
}

/// The guest's writes are refused unless listed: XSS, the CET MSRs, DEBUGCTL,
/// TSC_AUX (emulated), TSC scaling and the L3 counters exit; the
/// processor-kept ones don't; reads stay direct but for the SVM controls.
/// `(denied, allowed, reads)`.
pub fn msr_permission_self_test() -> (bool, bool, bool) {
    let mut map = [0u8; MSR_MAP_BYTES];
    build_msr_permissions(&mut map);
    let bits = |msr: u32| msr_slot(msr).map_or(3, |(byte, bit)| (map[byte] >> bit) & 3);
    let denied = [
        0xda0,
        0x6a0,
        0x6a2,
        0x6a4,
        0x1d9,
        0x10,
        0x48,
        0xe7,
        0xc000_0103,
        0xc000_0104,
        0xc001_0015,
        0xc001_0230,
    ]
    .iter()
    .all(|&msr| bits(msr) & 2 != 0);
    let allowed = GUEST_WRITABLE_MSRS.iter().all(|&msr| bits(msr) == 0);
    let reads =
        bits(0xc001_0117) == 3 && bits(PAT_MSR) == 3 && bits(0xda0) & 1 == 0 && bits(0x8b) & 1 == 0;
    (denied, allowed, reads)
}

/// The time-stamp counter's rate the guest is told and timed by: the one
/// AerOS measured, else 3.3 GHz.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn guest_tsc_hz() -> u64 {
    crate::time::tsc_hz()
        .filter(|hz| (100_000_000..=10_000_000_000).contains(hz))
        .unwrap_or(3_300_000_000)
}

/// The pvclock scale for a `hz` counter: nanoseconds are
/// `(ticks << shift) * mul >> 32`.
fn pvclock_scale(hz: u64) -> (u32, i8) {
    let mut mul = ((1u128 << 32) * 1_000_000_000 / u128::from(hz.max(1))) as u64;
    let mut shift = 0i8;
    while mul > u64::from(u32::MAX) && shift < 8 {
        mul >>= 1;
        shift += 1;
    }
    (mul.min(u64::from(u32::MAX)) as u32, shift)
}

/// The Linux guest's answer to CPUID `leaf`/`subleaf`, from the host's own
/// `raw` answer: for vCPU `vcpu` of `vcpus`, whose APIC ids number the core
/// in `core_bits` bits (`smp`: the monitor emulates their x2APICs), with a
/// time-stamp counter of `tsc_khz`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub(crate) fn linux_guest_cpuid(
    leaf: u32,
    subleaf: u32,
    raw: [u32; 4],
    vcpu: u32,
    vcpus: u32,
    core_bits: u32,
    smp: bool,
    tsc_khz: u32,
) -> [u32; 4] {
    let [mut a, mut b, mut c, mut d] = raw;
    match leaf {
        0x0 if a < 0x16 => a = 0x16,
        // Single-thread cores: each vCPU reports its APIC id and the
        // logical-processor count and HTT is off. The TSC-deadline timer is
        // emulated and reported whatever the processor has: with only the
        // counting timer Linux first checks it against the PIT, and when
        // that check is disturbed it does without precise timers (every
        // short sleep then takes up to 4 ms). Not when AerOS runs in a VM
        // itself: an exit costs so much there that precise timers would
        // take all of the guest's time.
        // x2APIC is reported whatever the host says: it is the only APIC
        // emulated (firmware that hides the host's left Linux on the
        // undecoded MMIO APIC: no IPIs, so no second CPU, and no timer).
        // The hypervisor bit sends Linux down its guest paths (kvmclock, no
        // microcode loading, x2APIC without interrupt remapping).
        0x1 => {
            c |= 1 << 31;
            if smp {
                b = (b & 0x0000_ffff) | (vcpu << 24) | (vcpus << 16);
                c |= 1 << 21;
                if raw[2] & (1 << 31) == 0 {
                    c |= 1 << 24;
                } else {
                    c &= !(1 << 24);
                }
                d &= !(1 << 28);
            }
        }
        0xb if smp => {
            let (level_a, level_b, level_c) = match subleaf {
                0 => (0, 1, 0x100),
                1 => (core_bits, vcpus, 0x201),
                other => (0, 0, other & 0xff),
            };
            a = level_a;
            b = level_b;
            c = level_c;
            d = vcpu;
        }
        0x8000_0001 if smp => c |= 1 << 1,
        0x8000_0008 if smp => c = (c & !0xf0ff) | (core_bits << 12) | vcpus.saturating_sub(1),
        0x8000_001e if smp => {
            a = vcpu;
            b = vcpu;
            c = 0;
            d = 0;
        }
        0x6 => a &= !(1 << 2),
        // No shadow stacks or supervisor XSAVE state: they live in MSRs
        // (CET, XSS) that the processor would share with AerOS.
        0x7 if subleaf == 0 => {
            c &= !(1 << 7);
            d &= !(1 << 20);
        }
        0xd if subleaf == 1 => (c, d) = (0, 0),
        0x15 => (a, b, c, d) = (0, 0, 0, 0),
        0x16 => (a, b, c, d) = (tsc_khz / 1000, tsc_khz / 1000, 100, 0),
        0x4000_0000 => (a, b, c, d) = (0x4000_0010, 0x4b4d_564b, 0x564b_4d56, 0x0000_004d),
        0x4000_0001 => (a, b, c, d) = ((1 << 0) | (1 << 3) | (1 << 24), 0, 0, 0),
        0x4000_0010 => (a, b, c, d) = (tsc_khz, 1_000_000, 0, 0),
        0x4000_0002..=0x4000_00ff => (a, b, c, d) = (0, 0, 0, 0),
        _ => {}
    }
    // The guest gets no SVM of its own (its instructions are intercepted).
    if leaf == 0x8000_0001 {
        c &= !(1 << 2);
    } else if leaf == 0x8000_000a {
        (a, b, c, d) = (0, 0, 0, 0);
    }
    [a, b, c, d]
}

/// The guest's CPUID on a host whose firmware hides x2APIC and that is not
/// itself a guest (the laptop's case): x2APIC, the TSC-deadline timer and the
/// hypervisor bit must be reported; SVM, shadow stacks and supervisor XSAVE
/// state hidden.
pub fn cpuid_self_test() -> (bool, bool, bool, bool) {
    let host = [
        0x00a5_0f00,
        0x0010_0800,
        0x7ed8_320b & !(1 << 21),
        0x178b_fbff,
    ];
    let [_, b, c, _] = linux_guest_cpuid(1, 0, host, 3, 8, 4, true, 3_293_870);
    let x2apic = c & (1 << 21) != 0 && b >> 24 == 3 && (b >> 16) & 0xff == 8;
    let hypervisor = c & (1 << 31) != 0 && c & (1 << 24) != 0;
    let [_, _, ext, _] = linux_guest_cpuid(
        0x8000_0001,
        0,
        [0, 0, 0x0040_0004, 0],
        3,
        8,
        4,
        true,
        3_293_870,
    );
    let svm = linux_guest_cpuid(0x8000_000a, 0, [1, 2, 3, 4], 3, 8, 4, true, 3_293_870);
    let [_, _, cet_c, cet_d] = linux_guest_cpuid(
        7,
        0,
        [0, 0, 0x0040_0684, 0x0010_0000],
        3,
        8,
        4,
        true,
        3_293_870,
    );
    let [_, _, xss_c, xss_d] =
        linux_guest_cpuid(0xd, 1, [0xf, 0x340, 0x1800, 0], 3, 8, 4, true, 3_293_870);
    let hidden = ext & (1 << 2) == 0
        && svm == [0; 4]
        && cet_c & (1 << 7) == 0
        && cet_d & (1 << 20) == 0
        && xss_c == 0
        && xss_d == 0;
    // The laptop's counter: the guest's clocks run at its measured rate.
    let [khz, _, _, _] = linux_guest_cpuid(0x4000_0010, 0, [0; 4], 3, 8, 4, true, 3_293_870);
    let [mhz, _, _, _] = linux_guest_cpuid(0x16, 0, [0; 4], 3, 8, 4, true, 3_293_870);
    let (mul, shift) = pvclock_scale(3_293_870_298);
    let one_second = ((3_293_870_298u128 << shift) * u128::from(mul)) >> 32;
    let (slow_mul, slow_shift) = pvclock_scale(500_000_000);
    let slow_second = ((500_000_000u128 << slow_shift) * u128::from(slow_mul)) >> 32;
    let clock = khz == 3_293_870
        && mhz == 3293
        && one_second.abs_diff(1_000_000_000) < 2
        && slow_second.abs_diff(1_000_000_000) < 4;
    (x2apic, hypervisor, hidden, clock)
}

pub(crate) fn linux_image() -> (&'static [u8], &'static str) {
    match crate::vfs::file("/boot/vmlinuz") {
        Ok(view) if view.data.len() >= 0x268 => (view.data, "/boot/vmlinuz"),
        _ => (&LINUX_PROBE, "embedded-probe"),
    }
}

fn run_linux(frames: &mut FrameAllocator) {
    let (image, source) = linux_image();
    let Some(mut vm) = Vm::new(frames, GuestMode::Long) else {
        crate::serial::line("AEROS_VM_LINUX source=none loaded=false verified=false");
        return;
    };
    let Some(pm_offset) = vm.load_linux(image) else {
        crate::serial::format(format_args!(
            "AEROS_VM_LINUX source={} bytes={} loaded=false verified=false\n",
            source,
            image.len()
        ));
        vm.release(frames);
        return;
    };

    let host_fs = read_msr(FS_BASE_MSR);
    let host_gs = read_msr(GS_BASE_MSR);
    let host_kernel_gs = read_msr(KERNEL_GS_BASE_MSR);
    // SAFETY: `vm.hsave` is this VM's own host-save page.
    unsafe { write_msr(VM_HSAVE_PA_MSR, vm.hsave) };
    crate::serial::line("AEROS_VM_LAUNCH guest=linux-boot-protocol");
    vm.run();
    // SAFETY: puts back the host's own FS/GS bases, read before the run.
    unsafe {
        write_msr(FS_BASE_MSR, host_fs);
        write_msr(GS_BASE_MSR, host_gs);
        write_msr(KERNEL_GS_BASE_MSR, host_kernel_gs);
    }

    // SAFETY: inside the VM's own guest RAM.
    let marker = unsafe {
        core::ptr::read_volatile((vm.guest_ram + GUEST_MARKER_ADDR) as usize as *const u32)
    };
    // SAFETY: as above.
    let boot_flag = unsafe {
        core::ptr::read_volatile((vm.guest_ram + GUEST_HIGH_MARKER_ADDR) as usize as *const u32)
    };
    let console_ok =
        vm.console_len == LINUX_MESSAGE.len() && vm.console[..vm.console_len] == LINUX_MESSAGE[..];
    let is_probe = source == "embedded-probe";
    let verified =
        is_probe && vm.halted && console_ok && marker == GUEST_MARKER && boot_flag == 0xaa55;
    crate::serial::format(format_args!(
        "AEROS_VM_LINUX source={} bytes={} pm_offset={} loaded=true exits={} halted={} console_len={} console_ok={} boot_flag={:#x} marker={:#x} verified={}\n",
        source,
        image.len(),
        pm_offset,
        vm.exits,
        vm.halted,
        vm.console_len,
        console_ok,
        boot_flag,
        marker,
        verified,
    ));
    vm.release(frames);
}

pub(crate) const GUEST_MESSAGE: &[u8] = b"AER-GUEST\n";
pub(crate) const COM1_END: u16 = COM1 + 7;

#[cfg(feature = "linux-guest")]
/// `screen` is AerOS's own size in pixels: Linux gets one just as large, so
/// nothing of it has to be stretched.
pub fn boot_linux(frames: &mut FrameAllocator, screen: (usize, usize)) {
    linux::set_screen(screen);
    linux::boot(frames);
}

/// One top-level X window of the Linux guest, as published by the guest-side
/// `aeros-agent` (tools/aeros-agent.c) through a mailbox in the shared
/// framebuffer region. Positions/sizes are in guest-screen pixels.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub struct GuestWindow {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub flags: u32,
    pub title: [u8; 60],
    /// Which app started it: `command_hash` of its start command (0 if
    /// not known). The guest says so, so it is a label, never a permission.
    pub app: u32,
}

/// The hash the agent gives a window of an app it started (FNV-1a of the
/// command, never 0).
pub fn command_hash(command: &[u8]) -> u32 {
    command.iter().fold(2_166_136_261u32, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    }) | 1
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
impl GuestWindow {
    /// Whether it is Linux's active window (the agent's flag 2).
    pub fn in_front(&self) -> bool {
        self.flags & 2 != 0
    }

    pub const EMPTY: Self = Self {
        id: 0,
        x: 0,
        y: 0,
        width: 0,
        height: 0,
        flags: 0,
        title: [0; 60],
        app: 0,
    };
}

pub const GUEST_MAX_WINDOWS: usize = 16;

/// X11's limit for coordinates and sizes. The guest's window table is kept
/// inside it (rule 7), so the desktop's window arithmetic can't overflow.
const GUEST_SIDE_MAX: u32 = 32767;

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn guest_coordinate(raw: u32) -> i32 {
    (raw as i32).clamp(-(GUEST_SIDE_MAX as i32) - 1, GUEST_SIDE_MAX as i32)
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
fn guest_side(raw: u32, least: u32) -> u32 {
    raw.clamp(least, GUEST_SIDE_MAX)
}

/// A hostile window table (a zero-sized screen, coordinates and sizes at the
/// ends of their range) comes out inside X11's limits, with a screen at
/// least one pixel wide (the desktop clamps pointers to `width - 1`).
pub fn guest_window_bounds_self_test() -> bool {
    let max = GUEST_SIDE_MAX as i32;
    let coordinates = [0u32, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, 40_000]
        .iter()
        .all(|&raw| (-max - 1..=max).contains(&guest_coordinate(raw)));
    let kept = guest_coordinate(1200) == 1200 && guest_coordinate(u32::MAX) == -1;
    let sides = guest_side(0, 1) == 1
        && guest_side(u32::MAX, 0) == GUEST_SIDE_MAX
        && guest_side(1920, 1) == 1920;
    coordinates && kept && sides
}

/// One guest window's own pixels (XRGB8888), kept by the agent in the
/// framebuffer region; `frame` moves on with every captured change.
#[derive(Clone, Copy)]
pub struct GuestSurface {
    pub pixels: *const u32,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub frame: u32,
}

#[derive(Clone, Copy)]
pub struct GuestWindows {
    pub count: usize,
    pub screen_width: u32,
    pub screen_height: u32,
    /// Bumps whenever the agent republished the table.
    pub generation: u32,
    pub windows: [GuestWindow; GUEST_MAX_WINDOWS],
    /// Open menus, drop-downs and tooltips, the newest last. They belong to
    /// a window and get no frame or place in any list of windows.
    pub popups: [GuestWindow; GUEST_MAX_POPUPS],
    pub popup_count: usize,
    /// The browser's page: AerOS's own browser window shows it, so it is in
    /// no list of windows (see `linux_page_window`).
    pub page: Option<GuestWindow>,
}

pub const GUEST_MAX_POPUPS: usize = 6;
/// The agent's mark for a popup (`FLAG_POPUP` in tools/aeros-agent.c).
const WINDOW_FLAG_POPUP: u32 = 4;

/// Starts the browser's engine; its window stays out of sight until the
/// engine has told which one it is.
pub const PAGES_COMMAND: &[u8] = b"aeros-run aeros-web-pages.desktop";

static PAGE_WINDOW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Says which X window the browser's engine shows its page in (0 for none).
pub fn linux_page_window(id: u32) {
    PAGE_WINDOW.store(id, core::sync::atomic::Ordering::Relaxed);
}

/// The most bytes of one message to the browser's engine, and of its reports.
pub const PAGES_ORDER: usize = 4096;
pub const PAGES_REPORT: usize = 22_000;

impl GuestWindows {
    /// Moves the popups out of the window list.
    fn sort_popups(&mut self) {
        let listed = self.windows;
        let count = self.count.min(listed.len());
        self.windows = [GuestWindow::EMPTY; GUEST_MAX_WINDOWS];
        (self.count, self.popup_count) = (0, 0);
        let page = PAGE_WINDOW.load(core::sync::atomic::Ordering::Relaxed);
        for window in &listed[..count] {
            let (list, used) = if window.flags & WINDOW_FLAG_POPUP != 0 {
                (&mut self.popups[..], &mut self.popup_count)
            } else if window.app == command_hash(PAGES_COMMAND) && page == 0 {
                continue;
            } else if window.id != 0 && window.id == page {
                self.page = Some(*window);
                continue;
            } else {
                (&mut self.windows[..], &mut self.count)
            };
            if let Some(slot) = list.get_mut(*used) {
                *slot = *window;
                *used += 1;
            }
        }
    }

    pub fn popups(&self) -> &[GuestWindow] {
        self.popups.get(..self.popup_count).unwrap_or(&[])
    }
}

/// A popup between two windows ends up in its own list and the windows keep
/// their order; more popups than there is room for are left out.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn guest_popup_self_test() -> bool {
    let mut table = GuestWindows {
        count: GUEST_MAX_WINDOWS,
        screen_width: 1,
        screen_height: 1,
        generation: 0,
        windows: [GuestWindow::EMPTY; GUEST_MAX_WINDOWS],
        popups: [GuestWindow::EMPTY; GUEST_MAX_POPUPS],
        popup_count: 0,
        page: None,
    };
    for (index, window) in table.windows.iter_mut().enumerate() {
        window.id = index as u32 + 1;
        window.flags = if index % 2 == 1 { WINDOW_FLAG_POPUP } else { 1 };
    }
    table.sort_popups();
    table.count == GUEST_MAX_WINDOWS / 2
        && table.windows[1].id == 3
        && table.popups().len() == GUEST_MAX_POPUPS
        && table.popups()[0].id == 2
}
/// What the desktop's Linux window needs from the hypervisor. Without the
/// `linux-guest` feature the guest doesn't exist and these are inert.
#[cfg(feature = "linux-guest")]
pub fn linux_ready() -> bool {
    linux::is_ready()
}

/// Runs the guest on the calling CPU (an SMP job) until it powers off.
#[cfg(feature = "linux-guest")]
pub fn linux_core(argument: u64) {
    linux::run_dedicated(argument);
}

/// Runs one guest vCPU (the argument) on the calling CPU, an SMP job.
#[cfg(feature = "linux-guest")]
pub fn linux_vcpu_core(argument: u64) {
    linux::run_vcpu_core(argument);
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_vcpu_count() -> usize {
    0
}

#[cfg(feature = "linux-guest")]
pub fn linux_vcpu_count() -> usize {
    linux::vcpu_count()
}

/// How many vCPUs to build the guest with (before `boot_linux`).
#[cfg(feature = "linux-guest")]
pub fn linux_set_vcpu_count(count: usize) {
    linux::set_vcpu_count(count);
}

#[cfg(feature = "linux-guest")]
pub fn linux_pump(budget_tsc: u64) -> bool {
    let start = crate::time::monotonic_nanoseconds();
    let alive = linux::pump(budget_tsc);
    crate::sysmon::add_guest(crate::time::monotonic_nanoseconds().saturating_sub(start));
    alive
}

/// Bytes of RAM the Linux guest owns.
#[cfg(feature = "linux-guest")]
#[allow(dead_code)]
pub fn linux_memory_bytes() -> u64 {
    linux::memory_bytes()
}

/// The Linux program playing sound right now (its executable's name, e.g.
/// `firefox-esr`), copied into `out`; its length, 0 when none is.
#[cfg(feature = "linux-guest")]
#[allow(dead_code)]
pub fn linux_audio_app(out: &mut [u8; 31]) -> usize {
    linux::audio_app(out)
}

/// Saves GUEST.LOG (the guest's console and a line per vCPU) on the boot
/// partition, for machines without a serial port.
#[cfg(feature = "screen-log")]
pub fn linux_save_console() {
    #[cfg(feature = "linux-guest")]
    linux::save_console();
}

/// Frames the guest's network card received, sent, and failed to send.
#[cfg(feature = "linux-guest")]
pub fn linux_net_counters() -> (u64, u64, u64) {
    linux::net_counters()
}

/// How the guest's network card is serviced: receive polls, polls that
/// delivered, longest gap between polls (us), polls that found frames but no
/// buffer, interrupts raised and delivered, and the wait from raised to
/// delivered (total and longest, us).
static NET_TIMING: [core::sync::atomic::AtomicU64; 8] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 8];

fn net_timing_add(index: usize, value: u64) {
    if let Some(count) = NET_TIMING.get(index) {
        count.fetch_add(value, core::sync::atomic::Ordering::Relaxed);
    }
}

fn net_timing_max(index: usize, value: u64) {
    if let Some(count) = NET_TIMING.get(index) {
        count.fetch_max(value, core::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(feature = "linux-guest")]
pub fn linux_net_timing() -> [u64; 8] {
    use core::sync::atomic::Ordering::Relaxed;
    let mut values = NET_TIMING.each_ref().map(|count| count.load(Relaxed));
    // The longest gap and wait are since the last report.
    values[2] = NET_TIMING[2].swap(0, Relaxed);
    values[7] = NET_TIMING[7].swap(0, Relaxed);
    values
}

fn tsc_to_us(ticks: u64) -> u64 {
    ticks.saturating_mul(1_000_000) / guest_tsc_hz().max(1)
}

/// Hands back the guest's boot-time reserve once the main allocator is in.
#[cfg(feature = "linux-guest")]
pub fn linux_release_early() {
    linux::release_early();
}

#[cfg(feature = "linux-guest")]
pub fn linux_feed_scancode(code: u8) {
    linux::feed_scancode(code);
}

#[cfg(feature = "linux-guest")]
pub fn linux_mouse_epoch() -> u32 {
    linux::mouse_epoch()
}

#[path = "svm_virtio.rs"]
pub mod virtio;

#[path = "svm_snd.rs"]
pub mod snd;

/// Sends the pointer to the guest's virtio tablet as an exact position on
/// its `screen`; false while the guest has no tablet driver up (then the
/// PS/2 mouse is used).
#[cfg(feature = "linux-guest")]
pub fn linux_tablet_feed(at: (i32, i32), screen: (i32, i32), buttons: u8, wheel: i32) -> bool {
    linux::tablet_feed(at, screen, buttons, wheel)
}

#[cfg(feature = "linux-guest")]
pub fn linux_mouse_wheel(buttons: u8, wheel: i32) {
    linux::mouse_wheel(buttons, wheel);
}

#[cfg(feature = "linux-guest")]
pub fn linux_mouse_feed(dx: i32, dy: i32, buttons: u8) {
    linux::mouse_feed(dx, dy, buttons);
}

#[cfg(feature = "linux-guest")]
pub fn linux_framebuffer() -> Option<(*const u32, usize, usize, usize)> {
    linux::framebuffer()
}

#[cfg(feature = "linux-guest")]
pub fn linux_windows() -> Option<GuestWindows> {
    linux::windows()
}

#[cfg(feature = "linux-guest")]
pub fn linux_surface(id: u32) -> Option<GuestSurface> {
    linux::surface(id)
}

/// Posts a command to the guest agent: 1 close(id), 2 focus(id), 3 spawn(text),
/// 6 offer(file below the home folder), 7 whole desktop on show(0 or 1),
/// 8 open a file(where this piece goes, bytes in all; "APP\nFILE" in pieces).
#[cfg(feature = "linux-guest")]
pub fn linux_command(op: u32, args: [u32; 4], text: &[u8]) {
    linux::command(op, args, text);
}

/// One installed Linux application, as the guest agent found it in the
/// .desktop files (NUL-terminated strings).
#[derive(Clone, Copy)]
pub struct LinuxApp {
    pub name: [u8; 48],
    pub exec: [u8; 112],
    pub category: [u8; 24],
}

impl LinuxApp {
    pub const EMPTY: Self = Self {
        name: [0; 48],
        exec: [0; 112],
        category: [0; 24],
    };

    fn text(bytes: &[u8]) -> &str {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        core::str::from_utf8(&bytes[..end]).unwrap_or("")
    }

    pub fn name_str(&self) -> &str {
        Self::text(&self.name)
    }

    pub fn exec_str(&self) -> &str {
        Self::text(&self.exec)
    }

    pub fn category_str(&self) -> &str {
        Self::text(&self.category)
    }
}

pub const LINUX_MAX_APPS: usize = 96;

/// An app a Linux browser downloaded, and how an install goes. It comes from
/// the guest, so it is only ever shown: the texts are cut to plain ASCII.
#[derive(Clone, Copy)]
pub struct LinuxOffer {
    /// Goes up with every download; 0 is none.
    pub number: u32,
    /// 1 an app to install, 2 one for another system (`name` says which), 3 a
    /// damaged file.
    pub kind: u32,
    pub megabytes: u32,
    pub percent: u32,
    /// Installs that are over, and whether the last one worked.
    pub ended: u32,
    pub good: bool,
    name: [u8; 48],
    file: [u8; 64],
    result: [u8; 96],
}

impl LinuxOffer {
    pub const BYTES: usize = 24 + 48 + 64 + 96;
    pub const EMPTY: Self = Self {
        number: 0,
        kind: 0,
        megabytes: 0,
        percent: 0,
        ended: 0,
        good: false,
        name: [0; 48],
        file: [0; 64],
        result: [0; 96],
    };

    /// Reads the agent's record (`struct offer` in tools/aeros-agent.c).
    pub fn decode(bytes: &[u8; Self::BYTES]) -> Self {
        let mut offer = Self::EMPTY;
        let mut words = [0u32; 6];
        for (word, part) in words.iter_mut().zip(bytes.chunks_exact(4)) {
            *word = part
                .iter()
                .rev()
                .fold(0, |sum, byte| sum << 8 | u32::from(*byte));
        }
        let [number, kind, megabytes, percent, ended, good] = words;
        offer.number = number;
        offer.kind = kind;
        offer.megabytes = megabytes.min(99_999);
        offer.percent = percent.min(100);
        offer.ended = ended;
        offer.good = good == 1;
        let mut rest = bytes.iter().skip(24);
        for field in [
            &mut offer.name[..],
            &mut offer.file[..],
            &mut offer.result[..],
        ] {
            plain_text(field, &mut rest);
        }
        offer
    }

    pub fn name_str(&self) -> &str {
        LinuxApp::text(&self.name)
    }

    pub fn file_str(&self) -> &str {
        LinuxApp::text(&self.file)
    }

    pub fn result_str(&self) -> &str {
        LinuxApp::text(&self.result)
    }
}

/// Takes the guest's text for `field`, up to the first byte that is not plain.
fn plain_text<'a>(field: &mut [u8], from: &mut impl Iterator<Item = &'a u8>) {
    let mut over = false;
    for slot in field.iter_mut() {
        let byte = from.next().copied().unwrap_or(0);
        over |= !(byte == b' ' || byte.is_ascii_graphic());
        *slot = if over { 0 } else { byte };
    }
}

/// How many pixels wide and high a song's cover is.
pub const SONG_COVER: usize = 256;

/// The song a Linux music app plays.
#[derive(Clone, Copy)]
pub struct LinuxSong {
    pub state: u32,
    /// Another number for each song.
    pub number: u32,
    pub cover: bool,
    title: [u8; 96],
    artist: [u8; 96],
}

impl LinuxSong {
    pub const NOTHING: u32 = 0;
    pub const PLAYING: u32 = 1;
    pub const PAUSED: u32 = 2;
    pub const BYTES: usize = 24 + 96 + 96;
    pub const EMPTY: Self = Self {
        state: Self::NOTHING,
        number: 0,
        cover: false,
        title: [0; 96],
        artist: [0; 96],
    };

    /// Reads the guest's record after its magic and sequence number
    /// (`struct record` in tools/aeros-media.c).
    pub fn decode(bytes: &[u8; Self::BYTES]) -> Self {
        let mut song = Self::EMPTY;
        let word = |at: usize| {
            bytes
                .iter()
                .skip(at)
                .take(4)
                .rev()
                .fold(0, |sum, byte| sum << 8 | u32::from(*byte))
        };
        song.state = match word(0) {
            state @ (Self::PLAYING | Self::PAUSED) => state,
            _ => Self::NOTHING,
        };
        song.number = word(4);
        song.cover = word(8) == 1;
        let mut rest = bytes.iter().skip(24);
        plain_text(&mut song.title, &mut rest);
        plain_text(&mut song.artist, &mut rest);
        song
    }

    pub fn title_str(&self) -> &str {
        LinuxApp::text(&self.title)
    }

    pub fn artist_str(&self) -> &str {
        LinuxApp::text(&self.artist)
    }
}

/// See `linux::pages_send`.
#[cfg(feature = "linux-guest")]
pub fn linux_pages_send(orders: &[u8]) -> bool {
    linux::pages_send(orders)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_pages_send(_orders: &[u8]) -> bool {
    false
}

/// See `linux::pages_take`.
#[cfg(feature = "linux-guest")]
pub fn linux_pages_take(seen: &mut u32, out: &mut [u8]) -> Option<(bool, usize)> {
    linux::pages_take(seen, out)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_pages_take(_seen: &mut u32, _out: &mut [u8]) -> Option<(bool, usize)> {
    None
}

/// The song playing in Linux and its cover, when they changed since `seen`.
#[cfg(feature = "linux-guest")]
pub fn linux_song(seen: &mut u32, cover: &mut [u32; SONG_COVER * SONG_COVER]) -> Option<LinuxSong> {
    linux::song_take(seen, cover)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_song(
    _seen: &mut u32,
    _cover: &mut [u32; SONG_COVER * SONG_COVER],
) -> Option<LinuxSong> {
    None
}

/// The newest offer and install result, when they changed since `seen`.
#[cfg(feature = "linux-guest")]
pub fn linux_offer(seen: &mut u32) -> Option<LinuxOffer> {
    linux::offer_take(seen)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_offer(_seen: &mut u32) -> Option<LinuxOffer> {
    None
}

/// Asks the guest to fetch `url` and render it as text `cols` characters wide.
#[cfg(feature = "linux-guest")]
pub fn linux_web_request(url: &[u8], cols: u32) -> bool {
    linux::web_request(url, cols)
}

/// The fetched page: `(status, length)` when the guest published something
/// new since `seen` (status 0 done, 1 failed, 2 still fetching); the text is
/// copied into `out`.
#[cfg(feature = "linux-guest")]
pub fn linux_web_take(seen: &mut u32, out: &mut [u8]) -> Option<(u32, usize)> {
    linux::web_take(seen, out)
}

/// The guest's installed applications, when the list changed since `seen`:
/// `(count, install_state)` (0 idle, 1 installing, 2 done, 3 failed).
#[cfg(feature = "linux-guest")]
pub fn linux_apps(seen: &mut u32, out: &mut [LinuxApp; LINUX_MAX_APPS]) -> Option<(usize, u32)> {
    linux::apps_take(seen, out)
}

/// Whether the guest's agent (web fetch, app list, ...) is up.
#[cfg(feature = "linux-guest")]
pub fn linux_agent_ready() -> bool {
    linux::agent_ready()
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_web_request(_url: &[u8], _cols: u32) -> bool {
    false
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_web_take(_seen: &mut u32, _out: &mut [u8]) -> Option<(u32, usize)> {
    None
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_apps(_seen: &mut u32, _out: &mut [LinuxApp; LINUX_MAX_APPS]) -> Option<(usize, u32)> {
    None
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_agent_ready() -> bool {
    false
}

/// Whether the guest has started and read its apps in, or won't: it isn't
/// there or has stopped.
#[cfg(feature = "linux-guest")]
pub fn linux_loaded() -> bool {
    linux::loaded()
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_loaded() -> bool {
    true
}

/// The guest's "AEROS_LINUX_APP_END app=NAME code=N after_s=N" (or signal=N):
/// whether the app failed, and after how many seconds.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn app_end_of(line: &[u8]) -> Option<(bool, u32)> {
    let line = core::str::from_utf8(line).ok()?;
    let fields = line.strip_prefix("AEROS_LINUX_APP_END ")?;
    let field = |name: &str| {
        fields.split_ascii_whitespace().find_map(|word| {
            let (key, value) = word.split_once('=')?;
            (key == name).then(|| value.parse::<u32>().ok())?
        })
    };
    let failed = field("code").map_or(field("signal").is_some(), |code| code != 0);
    Some((failed, field("after_s")?.min(86_400)))
}

/// Seconds the app that failed since the last call had run.
#[cfg(feature = "linux-guest")]
pub fn linux_app_failed() -> Option<u32> {
    linux::APP_FAILED
        .swap(0, core::sync::atomic::Ordering::Relaxed)
        .checked_sub(1)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_app_failed() -> Option<u32> {
    None
}

/// An app of the guest ended since the last call: GUEST.LOG is due.
#[cfg(all(feature = "linux-guest", feature = "screen-log"))]
pub fn linux_app_ended() -> bool {
    linux::APP_ENDED.swap(false, core::sync::atomic::Ordering::Relaxed)
}

#[cfg(all(not(feature = "linux-guest"), feature = "screen-log"))]
pub fn linux_app_ended() -> bool {
    false
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_start_succeeded() {}

/// Puts `text` on the guest's X clipboard (the agent takes it over).
#[cfg(feature = "linux-guest")]
pub fn linux_clipboard_set(text: &[u8]) {
    linux::clipboard_set(text);
}

/// Copies the guest's newest clipboard text into `out` when it changed since
/// `seen` (updated); returns the length.
#[cfg(feature = "linux-guest")]
/// New text the Linux side copied: its length in `out`, and whether it was
/// longer than `out` (cut to fit).
pub fn linux_clipboard_take(seen: &mut u32, out: &mut [u8]) -> Option<(usize, bool)> {
    linux::clipboard_take(seen, out)
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_clipboard_set(_text: &[u8]) {}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_clipboard_take(_seen: &mut u32, _out: &mut [u8]) -> Option<(usize, bool)> {
    None
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_windows() -> Option<GuestWindows> {
    None
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_surface(_id: u32) -> Option<GuestSurface> {
    None
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_command(_op: u32, _args: [u32; 4], _text: &[u8]) {}
#[cfg(not(feature = "linux-guest"))]
#[allow(dead_code)]
pub fn linux_memory_bytes() -> u64 {
    0
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_release_early() {}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_ready() -> bool {
    false
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_pump(_budget_tsc: u64) -> bool {
    false
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_feed_scancode(_code: u8) {}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_mouse_epoch() -> u32 {
    0
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_mouse_wheel(_buttons: u8, _wheel: i32) {}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_tablet_feed(_at: (i32, i32), _screen: (i32, i32), _buttons: u8, _wheel: i32) -> bool {
    false
}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_mouse_feed(_dx: i32, _dy: i32, _buttons: u8) {}

#[cfg(not(feature = "linux-guest"))]
pub fn linux_framebuffer() -> Option<(*const u32, usize, usize, usize)> {
    None
}

#[cfg(all(feature = "linux-guest", feature = "linux-drivers"))]
pub fn guest_user_copy(
    cr3: u64,
    address: u64,
    buffer: *mut u8,
    length: usize,
    to_guest: bool,
) -> Result<(), u64> {
    linux::guest_user_copy(cr3, address, buffer, length, to_guest)
}

#[cfg_attr(
    not(all(feature = "linux-guest", feature = "linux-drivers")),
    allow(dead_code)
)]
#[path = "svm_gpu_space.rs"]
pub mod gpu_space;

#[cfg(feature = "linux-guest")]
mod linux {
    use super::*;
    use crate::fat;

    const MIB: u64 = 1024 * 1024;
    const RAM_CANDIDATES: [u64; 15] = [
        8192, 6144, 5120, 4096, 3072, 2048, 1536, 1024, 768, 512, 384, 320, 288, 256, 224,
    ];

    const PML4: u64 = 0x1000;
    const PDPT: u64 = 0x2000;
    const PD_BASE: u64 = 0x3000;
    const ZERO_PAGE: u64 = 0x8000;
    const GDT: u64 = 0x9000;
    const CMDLINE: u64 = 0xa000;
    const STACK_TOP: u64 = 0x1_0000;
    const KERNEL_LOAD: u64 = 0x100_0000;
    const INITRD_LOAD: u64 = 0x600_0000;

    /// Two virtual CPUs (feature `linux-smp`): the local APIC is on, the
    /// legacy 8259 keeps routing device interrupts (`noapic`), the CPUs come
    /// from the MP table (`acpi=off`) and the TSC is trusted, which skips the
    /// cross-CPU TSC synchronisation test.
    #[cfg(feature = "linux-smp")]
    const CMDLINE_VERBOSE: &[u8] =
        b"console=ttyS0,115200 earlyprintk=serial,ttyS0,115200 keep_bootcon nokaslr no5lvl noapic acpi=off no_timer_check nmi_watchdog=0 tsc=reliable reboot=t panic=-1 debug ignore_loglevel video=vesafb:vremap:160 sysctl.net.ipv4.ip_local_port_range=\"32768 49151\" root=/dev/vda ro rootwait\0";
    /// The same without the kernel's running commentary. Every character on
    /// the console stops the guest, and printing took most of its start.
    #[cfg(feature = "linux-smp")]
    const CMDLINE_QUIET: &[u8] =
        b"console=ttyS0,115200 loglevel=4 nokaslr no5lvl noapic acpi=off no_timer_check nmi_watchdog=0 tsc=reliable reboot=t panic=-1 video=vesafb:vremap:160 sysctl.net.ipv4.ip_local_port_range=\"32768 49151\" root=/dev/vda ro rootwait\0";
    #[cfg(not(feature = "linux-smp"))]
    const CMDLINE_VERBOSE: &[u8] =
        b"console=ttyS0,115200 earlyprintk=serial,ttyS0,115200 keep_bootcon nokaslr no5lvl nolapic nosmp acpi=off no_timer_check nmi_watchdog=0 reboot=t panic=-1 debug ignore_loglevel video=vesafb:vremap:160 sysctl.net.ipv4.ip_local_port_range=\"32768 49151\" root=/dev/vda ro rootwait\0";
    #[cfg(not(feature = "linux-smp"))]
    const CMDLINE_QUIET: &[u8] = CMDLINE_VERBOSE;
    const SMP: bool = cfg!(feature = "linux-smp");

    /// The guest's command line: it says everything in the test that reads
    /// it, and after a start in which Linux never came up.
    fn command_line() -> &'static [u8] {
        if cfg!(feature = "linux-headless") || super::linux_start_failing() {
            CMDLINE_VERBOSE
        } else {
            CMDLINE_QUIET
        }
    }

    const EFER_NXE: u64 = 1 << 11;
    const CR0_LINUX: u64 = 0x8001_0031;
    const MAX_EXITS_LINUX: u64 = 4_000_000_000;
    #[cfg(feature = "linux-headless")]
    const MAX_RUN_TSC: u64 = 600_000_000_000;
    const TICK_TSC: u64 = 2_000_000;
    const HEARTBEAT_TSC: u64 = 30_000_000_000;
    const MSR_KVM_WALL_CLOCK: u32 = 0x4b56_4d00;
    const MSR_KVM_SYSTEM_TIME: u32 = 0x4b56_4d01;
    const MAX_SERIAL: u64 = 4 * 1024 * 1024;
    /// Top of the guest-physical space the nested page table covers. The
    /// guest has no memory-mapped devices, so its RAM is one range from 0
    /// that may run past 4 GiB.
    const GUEST_LIMIT: u64 = 0x4_0000_0000;
    /// One page-directory page per GiB of `GUEST_LIMIT`.
    const NPT_PDS: usize = (GUEST_LIMIT >> 30) as usize;
    /// Counter ticks per tick of the emulated 1.193182 MHz PIT.
    fn tsc_per_pit() -> u64 {
        (super::guest_tsc_hz() / 1_193_182).max(1)
    }

    // Legacy (pre-1.0) virtio-blk-pci: a single PCI function at 00:01.0,
    // I/O-port register bank (fits the same EXIT_IOIO trap already used for
    // the UART/PIT/PIC below - no MMIO/NPT device model needed), one
    // request virtqueue, backed by on-demand sector reads from the ROOTFS
    // file on the host ESP (never loaded wholesale into guest RAM).
    const ROOTFS_NAME: &[u8; 11] = b"ROOTFS     ";
    const VIRTIO_IO_BASE: u32 = 0xc000;
    const VIRTIO_IO_SIZE: u32 = 0x20;
    const VIRTIO_IRQ_LINE: u8 = 5;
    const UART_IRQ_LINE: u8 = 4;
    const KBD_IRQ_LINE: u8 = 1;
    const AUX_IRQ_LINE: u8 = 12;
    const KBD_QUEUE_SIZE: usize = 64;

    /// A pointer event waiting to be turned into PS/2 packets. The guest reads
    /// the controller one byte per interrupt, so a burst (the desktop's
    /// slam-to-corner plus move is ~20 packets on a big screen) can't be
    /// queued in one go; events wait here, in order, instead of being cut off
    /// half way - a truncated move used to leave the cursor in the wrong place.
    #[derive(Clone, Copy)]
    struct MouseEvent {
        dx: i32,
        dy: i32,
        buttons: u8,
        wheel: i32,
    }
    const MOUSE_EVENTS: usize = 32;

    // ---- Asynchronous disk reads -------------------------------------------
    // With a raw root disk and a second host CPU, virtio-blk reads are done by
    // that CPU: the request is parsed here, queued in `BLK_RING`, and the
    // worker (`blk_worker`, run from the work IPI on `BLK_CPU`) performs
    // the AHCI transfer straight into guest memory while the guest keeps
    // running. `blk_poll` completes finished requests in order. A synchronous
    // read blocked every vCPU for its whole duration (a big one for tens of
    // milliseconds), starving the guest's timers under heavy I/O.
    const BLK_SLOTS: usize = VIRTIO_QUEUE_SIZE as usize;
    const BLK_PIECES: usize = 4;

    #[derive(Clone, Copy)]
    struct BlkJob {
        sector: u64,
        /// The data's host runs (address, bytes), one per 2 MiB piece of
        /// guest RAM it crosses; unused entries have 0 bytes.
        pieces: [(u64, u32); BLK_PIECES],
        /// False for a request that failed validation: not sent to the disk.
        valid: bool,
        /// A write to the data area (else a read).
        write: bool,
    }

    #[derive(Clone, Copy)]
    struct BlkMeta {
        head: u16,
        status_addr: u64,
        data_len: u32,
        write: bool,
    }

    struct BlkRing(core::cell::UnsafeCell<[BlkJob; BLK_SLOTS]>);
    // SAFETY: a slot is written by this CPU before `BLK_PRODUCED` is bumped
    // (release) and only read by the worker after it observes the bump.
    unsafe impl Sync for BlkRing {}

    static BLK_RING: BlkRing = BlkRing(core::cell::UnsafeCell::new(
        [BlkJob {
            sector: 0,
            pieces: [(0, 0); BLK_PIECES],
            valid: false,
            write: false,
        }; BLK_SLOTS],
    ));
    /// Byte offset where the writable data area of the root disk begins
    /// (just past the read-only ext4 root); u64::MAX = the disk is read-only.
    static DATA_START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);
    static BLK_PRODUCED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    static BLK_DONE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    static BLK_ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    /// The processor whose job the worker is.
    const BLK_CPU: usize = 1;
    static BLK_OK: [core::sync::atomic::AtomicBool; BLK_SLOTS] =
        [const { core::sync::atomic::AtomicBool::new(false) }; BLK_SLOTS];
    static BLK_DISK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    /// The root is a contiguous ROOTFS file starting at this LBA of the boot
    /// disk (u64::MAX = it is the AHCI disk `BLK_DISK` instead).
    static BLK_BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);

    fn root_read(lba: u64, sectors: u32, phys: u64) -> bool {
        root_transfer(lba, sectors, phys, false)
    }

    fn root_write(lba: u64, sectors: u32, phys: u64) -> bool {
        root_transfer(lba, sectors, phys, true)
    }

    /// Reads or writes the Linux disk, whose end may lie in files on the data
    /// partition.
    fn root_transfer(lba: u64, sectors: u32, phys: u64, write: bool) -> bool {
        let mut done = 0;
        while done < sectors {
            let at = lba + u64::from(done);
            let Some((place, count)) = crate::linuxspace::locate(at, sectors - done) else {
                return false;
            };
            let phys = phys + u64::from(done) * 512;
            let ok = match place {
                crate::linuxspace::Place::Own => own_transfer(at, count, phys, write),
                crate::linuxspace::Place::File(lba) => boot_transfer(lba, count, phys, write),
            };
            if !ok {
                return false;
            }
            done += count;
        }
        true
    }

    fn own_transfer(lba: u64, sectors: u32, phys: u64, write: bool) -> bool {
        use core::sync::atomic::Ordering::Acquire;
        match BLK_BASE.load(Acquire) {
            u64::MAX => {
                let disk = BLK_DISK.load(Acquire);
                if !write {
                    return crate::ahci::read_disk(disk, lba, sectors, phys);
                }
                crate::block::invalidate(crate::block::Disk::Ahci(disk), lba, sectors as u64);
                crate::ahci::write_disk(disk, lba, sectors, phys)
            }
            base => boot_transfer(base + lba, sectors, phys, write),
        }
    }

    fn boot_transfer(lba: u64, sectors: u32, phys: u64, write: bool) -> bool {
        if !write {
            return crate::blockdev::read_into(lba, sectors, phys);
        }
        if let Some(disk) = crate::blockdev::boot_disk() {
            crate::block::invalidate(disk, lba, sectors as u64);
        }
        crate::blockdev::write_from(lba, sectors, phys)
    }

    /// Joins the files on the data partition to the Linux disk of `bytes`
    /// bytes, and returns its new size.
    fn with_more_space(bytes: u64) -> u64 {
        let start = DATA_START.load(core::sync::atomic::Ordering::Acquire);
        let mut superblock = [0u8; 512];
        if start == u64::MAX || !bytes.is_multiple_of(4096) || !start.is_multiple_of(4096) {
            return bytes;
        }
        let at = start / 512 + 2;
        let read = match BLK_BASE.load(core::sync::atomic::Ordering::Acquire) {
            u64::MAX => crate::ahci::read_disk_sector(
                BLK_DISK.load(core::sync::atomic::Ordering::Acquire),
                at,
                &mut superblock,
            ),
            base => crate::blockdev::read_sector(base + at, &mut superblock),
        };
        if !read {
            return bytes;
        }
        bytes + crate::linuxspace::attach(bytes / 512, start / 512, &superblock) * 512
    }

    /// Runs on the second host CPU: performs queued reads until none are left.
    fn blk_worker(_argument: u64) {
        use core::sync::atomic::Ordering::{Acquire, Release, SeqCst};
        loop {
            loop {
                let done = BLK_DONE.load(Acquire);
                if done == BLK_PRODUCED.load(Acquire) {
                    break;
                }
                let index = done as usize % BLK_SLOTS;
                // SAFETY: published by the release store of BLK_PRODUCED.
                let job = unsafe { (*BLK_RING.0.get())[index] };
                let mut ok = false;
                if job.valid {
                    ok = true;
                    let mut lba = job.sector;
                    for &(base, bytes) in job.pieces.iter().take_while(|piece| piece.1 != 0) {
                        let total = bytes / 512;
                        let mut sent = 0u32;
                        while ok && sent < total {
                            let batch = (total - sent).min(8192);
                            let phys = base + sent as u64 * 512;
                            ok = if job.write {
                                root_write(lba, batch, phys)
                            } else {
                                root_read(lba, batch, phys)
                            };
                            lba += batch as u64;
                            sent += batch;
                        }
                    }
                }
                BLK_OK[index].store(ok, Release);
                BLK_DONE.store(done.wrapping_add(1), SeqCst);
                kick(0);
            }
            // Going idle: a request queued right now must not be missed.
            BLK_ACTIVE.store(false, SeqCst);
            if BLK_DONE.load(SeqCst) == BLK_PRODUCED.load(SeqCst) {
                return;
            }
            if BLK_ACTIVE
                .compare_exchange(false, true, SeqCst, SeqCst)
                .is_err()
            {
                return; // the submitter restarted a worker
            }
        }
    }
    // The guest's framebuffer: a fixed 4 MiB window inside its RAM,
    // reserved in the e820 map and advertised through screen_info as a VESA
    // linear framebuffer, so the kernel's built-in vesafb/simplefb + fbcon
    // draw a real console there and the host just reads those bytes.
    const FB_BASE: u64 = 0x0900_0000;
    const CHUNK_COUNT: usize = (GUEST_LIMIT / PAGE_2M) as usize;
    /// The host memory behind each 2 MiB piece of guest RAM, 0 until the
    /// guest first touches it: Linux is told it has all of its RAM, but only
    /// the pieces it uses take memory from AerOS. Everything below the end
    /// of the framebuffer region is one block, backed from the start.
    static CHUNKS: [core::sync::atomic::AtomicU64; CHUNK_COUNT] =
        [const { core::sync::atomic::AtomicU64::new(0) }; CHUNK_COUNT];
    static RESIDENT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    /// The program the guest says is playing sound (`AEROS_LINUX_AUDIO
    /// app=NAME` on its console): up to 31 plain characters, empty if none.
    static AUDIO_APP: crate::sync::TicketLock<([u8; 31], usize)> =
        crate::sync::TicketLock::new(([0; 31], 0));
    const EARLY_CHUNKS: usize = 256;
    /// Pieces set aside when the guest is built, for what it touches before
    /// the main allocator is installed; the rest go back then.
    static EARLY: crate::sync::TicketLock<([u64; EARLY_CHUNKS], usize)> =
        crate::sync::TicketLock::new(([0; EARLY_CHUNKS], 0));

    pub fn release_early() {
        let mut early = EARLY.lock();
        let (list, count) = &mut *early;
        let mut returned = 0;
        for &host in &list[..*count] {
            returned += crate::memory::primary_release(host, PAGE_2M / PAGE_SIZE) as usize;
        }
        crate::serial::format(format_args!(
            "AEROS_VM_RAM early_left={} returned={}\n",
            *count, returned
        ));
        *count = 0;
    }

    fn take_early() -> Option<u64> {
        let mut early = EARLY.lock();
        let (list, count) = &mut *early;
        *count = count.checked_sub(1)?;
        Some(list[*count])
    }

    fn low_bytes(ram_bytes: u64) -> u64 {
        FB_BASE + fb_reserved(ram_bytes)
    }
    /// The screen, the agent's mailboxes and, with RAM to spare, a pool for
    /// each window's own pixels: room for seven windows as large as the
    /// screen (the kernel's `vremap` must cover it all).
    fn fb_reserved(ram_bytes: u64) -> u64 {
        if ram_bytes < 512 * MIB {
            0xC0_0000
        } else if fb_shift() == 0 {
            0x500_0000
        } else {
            0xA00_0000
        }
    }
    /// The guest's screen: width and height in pixels (`set_screen`).
    static FB_SIDES: [core::sync::atomic::AtomicU64; 2] = [
        core::sync::atomic::AtomicU64::new(2048),
        core::sync::atomic::AtomicU64::new(1152),
    ];
    /// Bytes of a screen that end below the mailboxes' usual place.
    const FB_PLAIN: u64 = 0xA0_0000;

    /// Before `boot`. Sizes outside what the region holds keep the usual one.
    pub fn set_screen((width, height): (usize, usize)) {
        if (800..=3840).contains(&width) && (600..=2400).contains(&height) {
            FB_SIDES[0].store(width as u64, core::sync::atomic::Ordering::Relaxed);
            FB_SIDES[1].store(height as u64, core::sync::atomic::Ordering::Relaxed);
        }
    }

    fn fb_width() -> u64 {
        FB_SIDES[0].load(core::sync::atomic::Ordering::Relaxed)
    }

    fn fb_height() -> u64 {
        FB_SIDES[1].load(core::sync::atomic::Ordering::Relaxed)
    }

    fn fb_pitch() -> u64 {
        fb_width() * 4
    }

    /// How far the mailboxes and the pool move up behind a large screen. The
    /// agent works it out the same way (`layout_shift` in aeros-agent.c).
    fn fb_shift() -> u64 {
        let beyond = (fb_pitch() * fb_height()).saturating_sub(FB_PLAIN);
        beyond.next_multiple_of(PAGE_2M)
    }
    const UART_RX_SIZE: usize = 64;
    const VIRTIO_QUEUE_SIZE: u16 = 32;
    const NET_IO_BASE: u32 = 0xc040;
    const NET_IRQ_LINE: u8 = 10;
    // Legacy virtio-9p at 00:03.0: AerOS's home folder for Linux apps
    // (`ninep`), mount tag "aeroshome", one request queue.
    const P9_IO_BASE: u32 = 0xc080;
    const TABLET_IO_BASE: u32 = 0xc100;
    const SOUND_IO_BASE: u32 = 0xc200;
    const P9_IRQ_LINE: u8 = 11;
    const P9_QUEUE_SIZE: u16 = 128;
    const P9_TAG: &[u8] = b"aeroshome";
    const NET_QUEUE_SIZE: u16 = 256;
    const NET_HDR_LEN: usize = 10;
    // VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS. No checksum/GSO offload is
    // offered, so the guest builds complete frames the NIC can send as-is.
    const NET_HOST_FEATURES: u32 = (1 << 5) | (1 << 16);
    const VIRTIO_BLK_T_IN: u32 = 0;
    const VIRTIO_BLK_T_OUT: u32 = 1;
    const VIRTIO_BLK_S_OK: u8 = 0;
    const VIRTIO_BLK_S_IOERR: u8 = 1;

    struct Machine {
        vmcb: u64,
        host_vmcb: u64,
        npt_pd: [u64; NPT_PDS],
        ram: u64,
        ram_bytes: u64,
        scratch: u64,
        gpr: [u64; 14],
        cpuid_exits: u64,
        npf_maps: u64,
        backing_failed: bool,
        pic: [u8; 2],
        pic_icw: u8,
        pic_base: u8,
        tick_pending: bool,
        reset: bool,
        pit_latch: u16,
        pit_start: u64,
        pit_wr_hi: bool,
        pit_rd_hi: bool,
        /// Channel 0 mode the guest last programmed (2/3 = periodic tick,
        /// 0 = one-shot / shut down).
        pit_mode: u8,
        port61: u8,
        cmos_index: u8,
        pci_addr: u32,
        exits: u64,
        /// Exits by kind (`profile_kind`), the TSC ticks spent handling
        /// them under the engine lock, and ticks spent waiting for it.
        profile: [u64; PROFILE_KINDS],
        profile_tsc: [u64; PROFILE_KINDS],
        lock_wait_tsc: u64,
        serial_bytes: u64,
        serial_line: [u8; 96],
        serial_line_len: usize,
        io_reads: u64,
        io_writes: u64,
        msr_exits: u64,
        ticks: u64,
        last_tick_tsc: u64,
        last_exit: u64,
        last_rip: u64,
        last_port: u16,
        npf_gpa: u64,
        rootfs_bytes: u64,
        /// AHCI disk index backing the virtio-blk device, or usize::MAX when
        /// the root is the ROOTFS file on the boot volume.
        /// The root is read and written by sector (a disk of its own, or a
        /// contiguous ROOTFS file), not through the FAT layer.
        root_direct: bool,
        pci_command: u16,
        bar0_raw: u32,
        virtio_guest_features: u32,
        virtio_queue_pfn: u32,
        virtio_queue_select: u16,
        virtio_status: u8,
        virtio_isr: u8,
        virtio_last_avail: u16,
        virtio_used_idx: u16,
        virtio_irq_pending: bool,
        blk_requests: u64,
        blk_errors: u64,
        // 8250 UART state beyond the byte sink: Linux's tty layer only
        // drains its transmit buffer from the THRE interrupt (IER bit 1),
        // and reads typed input from an RX interrupt (IER bit 0), so a
        // console that merely swallows THR writes shows kernel printk (which
        // polls) but nothing a userspace shell writes.
        uart_ier: u8,
        uart_lcr: u8,
        uart_thre_pending: bool,
        uart_irq_injected: bool,
        uart_rx: [u8; UART_RX_SIZE],
        uart_rx_len: usize,
        kbd_shift: bool,
        kbd_ctrl: bool,
        kbd_extended: bool,
        last_kbd_tsc: u64,
        /// Headless runs (boot-linux.ps1) read the host PS/2 controller
        /// themselves and type into the serial console; in desktop mode the
        /// Linux window forwards scancodes via `feed_scancode` instead.
        host_input: bool,
        dead: bool,
        /// Two-vCPU mode (feature `linux-smp`). `vmcb`/`gpr` above always
        /// belong to vCPU `cur`; the other vCPU's live in `vcpus`.
        smp: bool,
        cur: usize,
        slice_exits: u32,
        vcpus: [Vcpu; NUM_VCPUS],
        // Emulated i8042 + AT keyboard so the guest gets a real tty0 / fbcon
        // keyboard. Scancodes are the host controller's translated set 1,
        // which is what the guest expects while the controller's
        // translation bit (0x40 of the config byte) is left on.
        i8042_cfg: u8,
        i8042_cmd: u8,
        // Output buffer entries: low byte = data, bit 8 = came from the
        // auxiliary (mouse) port.
        kbd_out: [u16; KBD_QUEUE_SIZE],
        kbd_out_len: usize,
        mouse_events: [MouseEvent; MOUSE_EVENTS],
        mouse_event_len: usize,
        blk_meta: [BlkMeta; BLK_SLOTS],
        /// Requests already completed towards the guest (cursor into the
        /// monotonic BLK_PRODUCED/BLK_DONE counters).
        blk_finalized: u32,
        /// Since when the request after `blk_waits_for` has waited (0: none
        /// does), and how often that was reported.
        blk_waits_tsc: u64,
        blk_waits_for: u32,
        blk_stalls: u32,
        blk_rescues: u32,
        kbd_irq_injected: bool,
        kbd_dev_arg: u8,
        kbd_scanning: bool,
        mouse_reporting: bool,
        /// Bumped every time the guest (re)enables mouse reporting; the host
        /// resynchronises the pointer when it changes.
        mouse_epoch: u32,
        /// PS/2 device id: 0 = plain 3-byte mouse, 3 = IntelliMouse (wheel, 4-byte
        /// packets) once the guest has sent the 200/100/80 sample-rate sequence.
        mouse_id: u8,
        mouse_rates: [u8; 3],
        heartbeat_tsc: u64,
        mouse_packets: u64,
        mouse_arg: u8,
        aux_irq_injected: bool,
        // Legacy virtio-net at 00:02.0 (queue 0 = receive, 1 = transmit),
        // bridged onto the host's e1000: the guest transmits and receives
        // raw Ethernet frames through the same NIC AerOS itself uses, under
        // the NIC's own MAC (the hardware only accepts that MAC + broadcast).
        net_bar_raw: u32,
        net_pci_command: u16,
        net_status: u8,
        net_isr: u8,
        net_features: u32,
        net_queue_select: u16,
        net_queue_pfn: [u32; 2],
        net_last_avail: [u16; 2],
        net_used_idx: [u16; 2],
        net_irq_pending: bool,
        net_mac: [u8; 6],
        net_rx_frames: u64,
        net_tx_frames: u64,
        net_tx_dropped: u64,
        last_net_poll_tsc: u64,
        net_irq_since: u64,
        p9_bar_raw: u32,
        p9_pci_command: u16,
        p9_status: u8,
        p9_isr: u8,
        p9_features: u32,
        p9_queue_select: u16,
        p9_queue_pfn: u32,
        p9_last_avail: u16,
        p9_used_idx: u16,
        p9_irq_pending: bool,
        /// Modern virtio tablet at 00:04.0 (svm_virtio.rs).
        tablet: super::virtio::Tablet,
        /// Modern virtio sound card at 00:05.0 (svm_snd.rs).
        sound: super::snd::Sound,
        /// A graphics call to run once the shared lock is let go.
        #[cfg(feature = "linux-drivers")]
        gpu: Option<GpuCall>,
        last_sound_poll_tsc: u64,
        last_sound_log_tsc: u64,
        sound_log_lines: u32,
    }

    /// The one guest VM. It lives here between `pump()` slices so the
    /// desktop loop can run it a few milliseconds at a time.
    /// What the run loop does after an exit has been handled.
    enum Flow {
        /// Enter the guest again.
        Continue,
        /// Hand the CPU back to the caller (the guest is idle or its slice
        /// is over); it can run again.
        Yield,
        /// The guest has stopped for good.
        Stop,
    }

    static mut GUEST: Option<Machine> = None;
    /// Held while anything runs or changes the guest: the dedicated core
    /// between its slices, the desktop when it feeds input or commands.
    static ENGINE: crate::sync::TicketLock<()> = crate::sync::TicketLock::new(());
    /// Set while a core of its own runs the guest; the desktop then stops
    /// pumping it.
    static DEDICATED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    static CORE_HSAVE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    /// Per vCPU core: a host save area page and a host VMCB page after it.
    static VCPU_CORE_PAGES: [core::sync::atomic::AtomicU64; NUM_VCPUS] =
        [const { core::sync::atomic::AtomicU64::new(0) }; NUM_VCPUS];

    /// Per vCPU with a core of its own: that core's APIC id + 1 while it runs
    /// the guest, 0 while it doesn't or has been signalled already.
    static IN_GUEST: [core::sync::atomic::AtomicU32; NUM_VCPUS] =
        [const { core::sync::atomic::AtomicU32::new(0) }; NUM_VCPUS];
    /// How many signals were sent, for GUEST.LOG.
    static KICKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

    /// Makes vCPU `index` leave the guest now; nothing if it isn't in it.
    fn kick(index: usize) {
        use core::sync::atomic::Ordering::{Relaxed, SeqCst};
        let core = IN_GUEST.get(index).map_or(0, |core| core.swap(0, SeqCst));
        if core != 0 {
            KICKS.fetch_add(1, Relaxed);
            // The command register takes two writes on older controllers.
            let _off = crate::arch::InterruptsOff::new();
            crate::arch::apic::send_fixed(core - 1, crate::arch::apic::GUEST_KICK);
        }
    }

    pub fn vcpu_count() -> usize {
        active_vcpus()
    }

    /// How many vCPUs the guest is given (2 up to `NUM_VCPUS`); set before
    /// the guest is built, from the cores free to run them.
    pub fn set_vcpu_count(count: usize) {
        ACTIVE_VCPUS.store(
            count.clamp(2, NUM_VCPUS),
            core::sync::atomic::Ordering::Release,
        );
    }

    /// Runs vCPU `index` on the calling CPU until the guest stops: one core
    /// per vCPU, so the guest's CPUs run at the same time. The machine is
    /// shared, so everything but the guest's own execution happens under
    /// `ENGINE`: picking up interrupts before entry, handling the exit
    /// after it.
    pub fn run_vcpu_core(index: u64) {
        use core::sync::atomic::Ordering::{AcqRel, Acquire, Release};
        let index = index as usize;
        let pages = VCPU_CORE_PAGES
            .get(index)
            .map_or(0, |page| page.load(Acquire));
        let cpu = crate::smp::current_logical();
        if pages == 0 || cpu.is_none() || guest().is_none() || !super::prepare_svm() {
            crate::serial::format(format_args!(
                "AEROS_VM_VCPU_CORE vcpu={index} started=false\n"
            ));
            return;
        }
        let cpu = cpu.unwrap_or(0);
        let (hsave, host_vmcb) = (pages, pages + PAGE_SIZE);
        // SAFETY: `hsave` is this VM's own host-save page.
        unsafe { write_msr(VM_HSAVE_PA_MSR, hsave) };
        crate::arch::interrupts::TICK_ONLY_CPUS.fetch_or(1 << cpu, AcqRel);
        let ticking = crate::arch::apic::start_timer(1000);
        let core = crate::arch::apic::current_id().wrapping_add(1);
        let swap_aux = __cpuid_count(0x8000_0001, 0).edx & (1 << 27) != 0;
        let host_aux = if swap_aux { read_msr(TSC_AUX_MSR) } else { 0 };
        {
            let _engine = ENGINE.lock();
            let Some(machine) = guest() else {
                return;
            };
            // SAFETY: the vCPU's own FPU save area (allocated with it, right size and alignment).
            unsafe { crate::arch::fpu::restore_context(machine.vcpus[index].fpu as *const u8) };
            if index == 0 && machine.last_tick_tsc == 0 {
                machine.last_tick_tsc = rdtsc();
            }
            // A vCPU that spins waits for one on another core: stopping it
            // at every turn of the loop only slows both down.
            // SAFETY: a field of this vCPU's own VMCB page.
            unsafe {
                let vmcb = machine.vcpus[index].vmcb;
                write_u32(vmcb, 0x00c, read_u32(vmcb, 0x00c) & !INTERCEPT_PAUSE);
                // New to this processor: the first entry starts from an
                // empty TLB (`after_exit` keeps it from then on).
                write_u8(vmcb, 0x05c, 1);
            }
        }
        DEDICATED.store(true, Release);
        crate::serial::format(format_args!(
            "AEROS_VM_VCPU_CORE vcpu={index} cpu={cpu} tick={ticking} started=true\n"
        ));
        loop {
            // 1. Under the lock: this vCPU's turn and its pending interrupts.
            let entry = {
                let _engine = ENGINE.lock();
                let Some(machine) = guest() else {
                    break;
                };
                if machine.dead {
                    break;
                }
                if index == 0 {
                    flush_pending();
                }
                machine.cur = index;
                machine.vmcb = machine.vcpus[index].vmcb;
                machine.gpr = machine.vcpus[index].gpr;
                let now = rdtsc();
                machine.blk_poll();
                machine.net_poll_tick();
                machine.wake_vcpus(now);
                if index == 0
                    && !machine.vcpu_runnable(0)
                    && machine.pit_ticking()
                    && !machine.tick_pending
                    && !machine.virq_pending()
                    && now.wrapping_sub(machine.last_tick_tsc) >= machine.tick_period()
                {
                    machine.vcpus[0].halted = false;
                    machine.inject_timer();
                    machine.tick_pending = true;
                }
                if machine.vcpu_runnable(index) {
                    if machine.mouse_event_len > 0 {
                        machine.mouse_flush();
                    }
                    machine.maybe_tick();
                    // From here a signal has to stop the guest, even one that
                    // comes before it runs: off until `vmentry`, where a
                    // waiting one ends the run at once.
                    crate::arch::disable_interrupts();
                    if let Some(slot) = IN_GUEST.get(index) {
                        slot.store(core, core::sync::atomic::Ordering::SeqCst);
                    }
                    #[cfg(feature = "linux-drivers")]
                    {
                        use core::sync::atomic::Ordering::SeqCst;
                        GUEST_RUNS[index].store(true, SeqCst);
                        if FORGET[index].swap(false, SeqCst) {
                            // SAFETY: a field of this vCPU's own VMCB page.
                            unsafe { write_u8(machine.vmcb, 0x05c, 1) };
                        }
                    }
                    machine.kick_waiting();
                    crate::arch::apic::arm_timer(
                        machine.next_look(index, rdtsc()),
                        super::guest_tsc_hz(),
                    );
                    if index == 0 && machine.blk_finished() {
                        // A read finished after `blk_poll` looked.
                        kick(0);
                    }
                    Some((machine.vmcb, machine.gpr, machine.vcpus[index].tsc_aux))
                } else {
                    machine.kick_waiting();
                    None
                }
            };
            let Some((vmcb, mut gpr, guest_aux)) = entry else {
                // Nothing to run: wait ~50 us before taking the shared lock
                // again, so idle vCPUs don't keep AerOS's desktop (which
                // takes it to talk to Linux) waiting in line.
                let until = rdtsc().wrapping_add(super::guest_tsc_hz() / 20_000);
                while rdtsc() < until {
                    core::hint::spin_loop();
                }
                continue;
            };
            // 2. The guest runs with nothing held.
            if swap_aux {
                // SAFETY: this vCPU's own TSC_AUX value for the guest; the host's is put back after the run.
                unsafe { write_msr(TSC_AUX_MSR, guest_aux) };
            }
            // SAFETY: this vCPU's own VMCB, host-save page and registers (see `vmentry`).
            unsafe { vmentry(vmcb, host_vmcb, gpr.as_mut_ptr(), true) };
            if let Some(slot) = IN_GUEST.get(index) {
                slot.store(0, core::sync::atomic::Ordering::SeqCst);
            }
            #[cfg(feature = "linux-drivers")]
            GUEST_RUNS[index].store(false, core::sync::atomic::Ordering::SeqCst);
            let aux = if swap_aux { read_msr(TSC_AUX_MSR) } else { 0 };
            if swap_aux {
                // SAFETY: puts back the host's TSC_AUX, read before the run.
                unsafe { write_msr(TSC_AUX_MSR, host_aux) };
            }
            // 3. Under the lock again: why it stopped.
            let asked = rdtsc();
            let engine = ENGINE.lock();
            let Some(machine) = guest() else {
                break;
            };
            let got = rdtsc();
            machine.lock_wait_tsc = machine.lock_wait_tsc.wrapping_add(got.wrapping_sub(asked));
            machine.cur = index;
            machine.vmcb = vmcb;
            machine.gpr = gpr;
            machine.vcpus[index].tsc_aux = aux;
            machine.exits += 1;
            machine.vcpus[index].exits = machine.vcpus[index].exits.wrapping_add(1);
            machine.after_exit();
            let now = rdtsc();
            if machine.tick_pending
                && now.wrapping_sub(machine.last_tick_tsc) > 20 * machine.tick_period()
            {
                machine.tick_pending = false;
                machine.last_tick_tsc = now;
            }
            let flow = machine.handle_exit();
            let kind = profile_kind(machine.last_exit);
            if let (Some(count), Some(ticks)) = (
                machine.profile.get_mut(kind),
                machine.profile_tsc.get_mut(kind),
            ) {
                *count = count.wrapping_add(1);
                *ticks = ticks.wrapping_add(rdtsc().wrapping_sub(now));
            }
            machine.vcpus[index].gpr = machine.gpr;
            machine.kick_waiting();
            if let Flow::Stop = flow {
                machine.dead = true;
                break;
            }
            #[cfg(feature = "linux-drivers")]
            if let Some(call) = machine.gpu.take() {
                let (npt, scratch) = (machine.vmcb_read(0x0b0), machine.scratch);
                let fpu = machine.vcpus[index].fpu;
                drop(engine);
                // SAFETY: this vCPU's own FPU save area; its registers are
                // the guest's, and the driver uses them for itself.
                unsafe {
                    crate::arch::fpu::save_context(fpu as *mut u8);
                    crate::arch::fpu::reset_context();
                }
                let (result, extra) = gpu_call(call, npt, scratch);
                // SAFETY: as above.
                unsafe { crate::arch::fpu::restore_context(fpu as *const u8) };
                let _engine = ENGINE.lock();
                // SAFETY: a field of this vCPU's own VMCB page.
                unsafe { write_u64(vmcb, 0x5f8, result) };
                if let Some(machine) = guest() {
                    machine.vcpus[index].gpr[0] = extra;
                }
                continue;
            }
            #[cfg(not(feature = "linux-drivers"))]
            drop(engine);
        }
        crate::serial::format(format_args!(
            "AEROS_VM_VCPU_CORE vcpu={index} stopped=true\n"
        ));
    }
    /// How long the dedicated core runs the guest before letting the desktop
    /// at it (about a millisecond).
    const CORE_SLICE_TSC: u64 = 3_000_000;

    /// Runs the guest on the calling CPU until it powers off: started as an
    /// SMP job, so Linux has a whole core instead of the gaps between
    /// desktop frames.
    pub fn run_dedicated(_argument: u64) {
        let hsave = CORE_HSAVE.load(core::sync::atomic::Ordering::Acquire);
        if hsave == 0 || guest().is_none() || !super::prepare_svm() {
            crate::serial::line("AEROS_VM_CORE started=false");
            return;
        }
        // SAFETY: `hsave` is this VM's own host-save page.
        unsafe { write_msr(VM_HSAVE_PA_MSR, hsave) };
        // A 1 kHz tick on this core makes the guest exit at least every
        // millisecond: that is when its timers fire and pending interrupts
        // (a finished disk read) are injected. Without one, a guest spinning
        // without exits never got its completion.
        let Some(cpu) = crate::smp::current_logical() else {
            crate::serial::line("AEROS_VM_CORE started=false");
            return;
        };
        crate::arch::interrupts::TICK_ONLY_CPUS
            .fetch_or(1 << cpu, core::sync::atomic::Ordering::AcqRel);
        let ticking = crate::arch::apic::start_timer(1000);
        crate::serial::format(format_args!(
            "AEROS_VM_CORE_TICK started={ticking}
"
        ));
        DEDICATED.store(true, core::sync::atomic::Ordering::Release);
        crate::serial::line("AEROS_VM_CORE started=true");
        loop {
            let alive = {
                let _engine = ENGINE.lock();
                flush_pending();
                pump_raw(CORE_SLICE_TSC, false)
            };
            if !alive {
                break;
            }
            // A moment with the lock free, so the desktop's input gets in.
            for _ in 0..256 {
                core::hint::spin_loop();
            }
        }
        DEDICATED.store(false, core::sync::atomic::Ordering::Release);
        crate::serial::line("AEROS_VM_CORE stopped=true");
    }

    fn host_interrupts_enabled() -> bool {
        let flags: u64;
        unsafe {
            core::arch::asm!("pushfq; pop {}", out(reg) flags, options(nomem, preserves_flags));
        }
        flags & (1 << 9) != 0
    }

    impl super::virtio::GuestMemory for Machine {
        fn read(&self, gpa: u64, out: &mut [u8]) {
            self.read_guest(gpa, out);
        }
        fn write(&mut self, gpa: u64, data: &[u8]) {
            self.write_guest(gpa, data);
        }
    }

    fn guest() -> Option<&'static mut Machine> {
        unsafe { (*core::ptr::addr_of_mut!(GUEST)).as_mut() }
    }

    /// Headless mode (boot-linux.ps1): build the VM and run it to completion
    /// (or the run-time cap) before the desktop starts, logging to serial.
    #[cfg(feature = "linux-headless")]
    pub fn boot(frames: &mut FrameAllocator) {
        if !prepare(frames) {
            return;
        }
        crate::serial::line("---- linux serial ----");
        let alive = pump_raw(MAX_RUN_TSC, true);
        let _ = alive;
        crate::serial::line("");
        crate::serial::line("---- linux serial end ----");
        if let Some(machine) = guest() {
            crate::serial::format(format_args!(
                "AEROS_VM_LINUX_KERNEL stage=done reset={} exits={} serial_bytes={} io_reads={} io_writes={} cpuid_exits={} msr_exits={} npf_maps={} ticks={} pic_base={:#x} last_exit={:#x} last_rip={:#x} blk_requests={} blk_errors={}\n",
                machine.reset,
                machine.exits,
                machine.serial_bytes,
                machine.io_reads,
                machine.io_writes,
                machine.cpuid_exits,
                machine.msr_exits,
                machine.npf_maps,
                machine.ticks,
                machine.pic_base,
                machine.last_exit,
                machine.last_rip,
                machine.blk_requests,
                machine.blk_errors,
            ));
        }
    }

    /// Desktop mode: allocate and load the VM but do not run it; the Linux
    /// window drives it through `pump`.
    #[cfg(not(feature = "linux-headless"))]
    pub fn boot(frames: &mut FrameAllocator) {
        let _ = prepare(frames);
    }

    /// Runs the guest for about `budget_tsc` cycles. Returns false once the
    /// guest has powered off, reset or hit an unhandled exit.
    pub fn pump(budget_tsc: u64) -> bool {
        if DEDICATED.load(core::sync::atomic::Ordering::Acquire) {
            return is_ready();
        }
        let _engine = ENGINE.lock();
        flush_pending();
        pump_raw(budget_tsc, false)
    }

    /// Where the host's own FPU state is parked while the guest runs.
    #[repr(align(64))]
    struct FpuArea(#[allow(dead_code)] [u8; 4096]);
    static mut HOST_FPU: FpuArea = FpuArea([0; 4096]);

    fn pump_raw(budget_tsc: u64, host_input: bool) -> bool {
        let Some(machine) = guest() else {
            return false;
        };
        if machine.dead {
            return false;
        }
        machine.host_input = host_input;
        let host_fs = read_msr(FS_BASE_MSR);
        let host_gs = read_msr(GS_BASE_MSR);
        let host_kernel_gs = read_msr(KERNEL_GS_BASE_MSR);
        // The guest's FPU/SSE/AVX state lives in its own save area between
        // slices, so it can't be clobbered by (or clobber) host code that
        // runs in between; the host's registers are put back afterwards.
        let host_area = core::ptr::addr_of_mut!(HOST_FPU) as *mut u8;
        // SAFETY: `HOST_FPU` and each vCPU's area are FPU save areas of the
        // right size and alignment, used only by this core around a slice.
        unsafe {
            crate::arch::fpu::save_context(host_area);
            crate::arch::fpu::restore_context(machine.vcpus[machine.cur].fpu as *const u8);
        }
        let alive = machine.run_for(budget_tsc);
        // SAFETY: as above.
        unsafe {
            crate::arch::fpu::save_context(machine.vcpus[machine.cur].fpu as *mut u8);
            crate::arch::fpu::restore_context(host_area);
        }
        // SAFETY: puts back the host's own FS/GS bases, read before the run.
        unsafe {
            write_msr(FS_BASE_MSR, host_fs);
            write_msr(GS_BASE_MSR, host_gs);
            write_msr(KERNEL_GS_BASE_MSR, host_kernel_gs);
        }
        if !alive {
            machine.dead = true;
            crate::ninep::reset();
        }
        alive
    }

    // Above the 2048x1152x4 pixels (0x90_0000) at the top of the 12 MiB region.
    // The agent's mailboxes (window table, commands, clipboard, web, apps,
    // surfaces) all lie in guest RAM right behind the screen, inside the
    // contiguous host block `machine.ram ..+ low_bytes` that backs low guest
    // RAM from the start. Every access below relies on that. The guest can
    // change these bytes at any time, so each is read once (volatile) and
    // checked before use; offsets the guest supplies are bounds-checked.
    const TABLE_OFFSET: u64 = 0xA0_0000;
    const COMMAND_OFFSET: u64 = 0xA0_1000;
    const TABLE_MAGIC: u32 = 0x5457_4541;
    const COMMAND_MAGIC: u32 = 0x4357_4541;
    const COMMAND_SLOTS: u32 = 16;
    /// op, four arguments and 128 bytes of text.
    const COMMAND_STRIDE: u64 = 20 + 128;

    /// Reads the agent's window table (a seqlock: odd sequence = being
    /// written), retrying a few times if a publish races the copy.
    pub fn windows() -> Option<GuestWindows> {
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + TABLE_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != TABLE_MAGIC {
            return None;
        }
        for _ in 0..4 {
            let before = word(4);
            if before & 1 != 0 {
                continue;
            }
            let count = (word(8) as usize).min(GUEST_MAX_WINDOWS);
            let mut result = GuestWindows {
                count,
                screen_width: super::guest_side(word(12), 1),
                screen_height: super::guest_side(word(16), 1),
                generation: before,
                windows: [GuestWindow::EMPTY; GUEST_MAX_WINDOWS],
                popups: [GuestWindow::EMPTY; super::GUEST_MAX_POPUPS],
                popup_count: 0,
                page: None,
            };
            for (index, slot) in result.windows.iter_mut().take(count).enumerate() {
                let at = 32 + index as u64 * 88;
                slot.id = word(at);
                slot.x = super::guest_coordinate(word(at + 4));
                slot.y = super::guest_coordinate(word(at + 8));
                slot.width = super::guest_side(word(at + 12), 0);
                slot.height = super::guest_side(word(at + 16), 0);
                slot.flags = word(at + 20);
                for (i, byte) in slot.title.iter_mut().enumerate() {
                    // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
                    *byte = unsafe {
                        core::ptr::read_volatile((base + at + 24 + i as u64) as *const u8)
                    };
                }
                slot.title[59] = 0;
                slot.app = word(at + 84);
            }
            if word(4) == before {
                result.sort_popups();
                return Some(result);
            }
        }
        None
    }

    const SURFACE_OFFSET: u64 = 0xA6_0000;
    const SURFACE_MAGIC: u32 = 0x4653_4541;
    const SURFACE_POOL: u64 = 0x100_0000;

    /// Window `id`'s own buffer from the agent's surface table (a seqlock
    /// like the window table), checked to lie inside the pool.
    pub fn surface(id: u32) -> Option<super::GuestSurface> {
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + SURFACE_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != SURFACE_MAGIC {
            return None;
        }
        let limit = fb_reserved(machine.ram_bytes);
        for _ in 0..4 {
            let before = word(4);
            if before & 1 != 0 {
                continue;
            }
            let count = (word(8) as usize).min(GUEST_MAX_WINDOWS);
            let mut found = None;
            for index in 0..count as u64 {
                let at = 16 + index * 24;
                if word(at) != id {
                    continue;
                }
                let offset = word(at + 4) as u64;
                let (width, height, stride) = (
                    word(at + 8) as u64,
                    word(at + 12) as u64,
                    word(at + 16) as u64,
                );
                let end = stride
                    .checked_mul(height)
                    .and_then(|pixels| pixels.checked_mul(4))
                    .and_then(|bytes| bytes.checked_add(offset));
                if width == 0
                    || height == 0
                    || width > stride
                    || offset < SURFACE_POOL + fb_shift()
                    || !offset.is_multiple_of(4)
                    || end.is_none_or(|end| end > limit)
                {
                    break;
                }
                static SEEN: core::sync::atomic::AtomicBool =
                    core::sync::atomic::AtomicBool::new(false);
                if !SEEN.swap(true, core::sync::atomic::Ordering::Relaxed) {
                    crate::serial::format(format_args!(
                        "AEROS_VM_SURFACE first id={id:#x} {width}x{height} offset={offset:#x}
"
                    ));
                }
                found = Some(super::GuestSurface {
                    pixels: (machine.ram + FB_BASE + offset) as *const u32,
                    width: width as usize,
                    height: height as usize,
                    stride: stride as usize,
                    frame: word(at + 20),
                });
                break;
            }
            if word(4) == before {
                return found;
            }
        }
        None
    }

    /// Queues a command for the agent in the 16-slot ring: slot fields first,
    /// then the counter bump that publishes it. A full ring drops the new
    /// command (the agent drains it every ~60 ms).
    /// Commands given before the agent was up (an app launched while Linux
    /// is still starting), delivered in order once it is.
    #[derive(Clone, Copy)]
    struct Pending {
        op: u32,
        args: [u32; 4],
        text: [u8; 128],
    }
    const PENDING_SLOTS: usize = 4;
    static PENDING: crate::sync::TicketLock<([Option<Pending>; PENDING_SLOTS], usize)> =
        crate::sync::TicketLock::new(([None; PENDING_SLOTS], 0));

    pub fn command(op: u32, args: [u32; 4], text: &[u8]) {
        let _engine = ENGINE.lock();
        flush_pending();
        let mut pending = PENDING.lock();
        if pending.1 == 0 && deliver(op, args, text) {
            return;
        }
        if pending.1 < PENDING_SLOTS {
            let mut copy = [0u8; 128];
            let length = text.len().min(copy.len());
            copy[..length].copy_from_slice(&text[..length]);
            let index = pending.1;
            pending.0[index] = Some(Pending {
                op,
                args,
                text: copy,
            });
            pending.1 += 1;
        }
    }

    fn flush_pending() {
        let mut pending = PENDING.lock();
        while pending.1 > 0 {
            let Some(first) = pending.0[0] else {
                break;
            };
            if !deliver(first.op, first.args, &first.text) {
                break;
            }
            pending.0.copy_within(1.., 0);
            pending.0[PENDING_SLOTS - 1] = None;
            pending.1 -= 1;
        }
    }

    /// Puts one command in the agent's mailbox (false: no agent yet, or full).
    fn deliver(op: u32, args: [u32; 4], text: &[u8]) -> bool {
        let Some(machine) = guest() else {
            return false;
        };
        let base = machine.ram + FB_BASE + fb_shift() + COMMAND_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != COMMAND_MAGIC {
            return false;
        }
        let (queued, acked) = (word(4), word(8));
        if queued.wrapping_sub(acked) >= COMMAND_SLOTS {
            return false;
        }
        let slot = base + 16 + (queued % COMMAND_SLOTS) as u64 * COMMAND_STRIDE;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`); `slot` is one of `COMMAND_SLOTS`.
        let put = |offset: u64, value: u32| unsafe {
            core::ptr::write_volatile((slot + offset) as *mut u32, value)
        };
        put(0, op);
        for (index, arg) in args.iter().enumerate() {
            put(4 + 4 * index as u64, *arg);
        }
        for i in 0..128usize {
            let byte = text.get(i).copied().unwrap_or(0);
            // SAFETY: as above; `i` < 128, the slot's text field.
            unsafe { core::ptr::write_volatile((slot + 20 + i as u64) as *mut u8, byte) };
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::write_volatile((base + 4) as *mut u32, queued.wrapping_add(1)) };
        true
    }

    const WEB_REQ_OFFSET: u64 = 0xA3_0000;
    const WEB_RES_OFFSET: u64 = 0xA4_0000;
    const APPS_OFFSET: u64 = 0xA5_0000;
    const WEB_REQ_MAGIC: u32 = 0x5157_4541;
    const WEB_RES_MAGIC: u32 = 0x5357_4541;
    const APPS_MAGIC: u32 = 0x5041_4541;
    const OFFER_OFFSET: u64 = 0xA5_8000;
    const OFFER_MAGIC: u32 = 0x464f_4541;
    const WEB_MAX: usize = 64_000;

    /// The agent has created its mailboxes (it is running).
    pub fn agent_ready() -> bool {
        let Some(machine) = guest() else {
            return false;
        };
        let base = machine.ram + FB_BASE + fb_shift() + WEB_REQ_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::read_volatile(base as *const u32) == WEB_REQ_MAGIC }
    }

    pub fn web_request(url: &[u8], cols: u32) -> bool {
        let _engine = ENGINE.lock();
        let Some(machine) = guest() else {
            return false;
        };
        let base = machine.ram + FB_BASE + fb_shift() + WEB_REQ_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        if unsafe { core::ptr::read_volatile(base as *const u32) } != WEB_REQ_MAGIC {
            return false;
        }
        let mut padded = [0u8; 512];
        let len = url.len().min(511);
        padded[..len].copy_from_slice(&url[..len]);
        for (i, byte) in padded.iter().enumerate() {
            // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
            unsafe { core::ptr::write_volatile((base + 16 + i as u64) as *mut u8, *byte) };
        }
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::write_volatile((base + 12) as *mut u32, cols) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let seq = unsafe { core::ptr::read_volatile((base + 4) as *const u32) };
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::write_volatile((base + 4) as *mut u32, seq.wrapping_add(1)) };
        true
    }

    pub fn web_take(seen: &mut u32, out: &mut [u8]) -> Option<(u32, usize)> {
        let _engine = ENGINE.lock();
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + WEB_RES_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != WEB_RES_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let status = word(8);
        let len = (word(12) as usize).min(WEB_MAX).min(out.len());
        for (i, slot) in out[..len].iter_mut().enumerate() {
            // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
            *slot = unsafe { core::ptr::read_volatile((base + 16 + i as u64) as *const u8) };
        }
        if word(4) != before {
            return None;
        }
        *seen = before;
        Some((status, len))
    }

    pub fn apps_take(
        seen: &mut u32,
        out: &mut [super::LinuxApp; super::LINUX_MAX_APPS],
    ) -> Option<(usize, u32)> {
        let _engine = ENGINE.lock();
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + APPS_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != APPS_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let count = (word(8) as usize).min(super::LINUX_MAX_APPS);
        let state = word(12);
        for (index, app) in out.iter_mut().take(count).enumerate() {
            let at = base + 16 + index as u64 * 184;
            for (i, byte) in app.name.iter_mut().enumerate() {
                // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`), at a fixed record offset.
                *byte = unsafe { core::ptr::read_volatile((at + i as u64) as *const u8) };
            }
            for (i, byte) in app.exec.iter_mut().enumerate() {
                // SAFETY: as above.
                *byte = unsafe { core::ptr::read_volatile((at + 48 + i as u64) as *const u8) };
            }
            for (i, byte) in app.category.iter_mut().enumerate() {
                // SAFETY: as above.
                *byte = unsafe { core::ptr::read_volatile((at + 160 + i as u64) as *const u8) };
            }
        }
        if word(4) != before {
            return None;
        }
        *seen = before;
        Some((count, state))
    }

    pub fn offer_take(seen: &mut u32) -> Option<super::LinuxOffer> {
        let _engine = ENGINE.lock();
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + OFFER_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != OFFER_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let mut bytes = [0u8; super::LinuxOffer::BYTES];
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: as above; the record is smaller than the mailbox's 32 KiB.
            *byte = unsafe { core::ptr::read_volatile((base + 8 + index as u64) as *const u8) };
        }
        if word(4) != before {
            return None;
        }
        *seen = before;
        Some(super::LinuxOffer::decode(&bytes))
    }

    const PAGES_IN_OFFSET: u64 = 0xA5_9000;
    const PAGES_OUT_OFFSET: u64 = 0xA5_A800;
    const PAGES_IN_MAGIC: u32 = 0x4950_4541;
    const PAGES_OUT_MAGIC: u32 = 0x4f50_4541;

    /// Leaves orders for the browser's engine; false while the last ones
    /// have not been taken.
    pub fn pages_send(orders: &[u8]) -> bool {
        let _engine = ENGINE.lock();
        let Some(machine) = guest() else {
            return false;
        };
        let base = machine.ram + FB_BASE + fb_shift() + PAGES_IN_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        let seq = word(4);
        if word(0) != PAGES_IN_MAGIC || word(8) != seq || orders.len() > super::PAGES_ORDER {
            return false;
        }
        for (i, byte) in orders.iter().enumerate() {
            // SAFETY: as above; `orders` fits the mailbox's data.
            unsafe { core::ptr::write_volatile((base + 16 + i as u64) as *mut u8, *byte) };
        }
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile((base + 12) as *mut u32, orders.len() as u32) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile((base + 4) as *mut u32, seq.wrapping_add(1)) };
        true
    }

    /// The engine's newest report since `seen`: whether it runs, and how many
    /// bytes of `out` the report takes.
    pub fn pages_take(seen: &mut u32, out: &mut [u8]) -> Option<(bool, usize)> {
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + PAGES_OUT_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != PAGES_OUT_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let len = (word(8) as usize).min(super::PAGES_REPORT).min(out.len());
        let there = word(12) == 1;
        for (i, slot) in out.iter_mut().take(len).enumerate() {
            // SAFETY: as above; `len` is inside the mailbox's data.
            *slot = unsafe { core::ptr::read_volatile((base + 16 + i as u64) as *const u8) };
        }
        if word(4) != before {
            return None;
        }
        *seen = before;
        Some((there, len))
    }

    /// What tools/aeros-media.c writes: 0x41000 bytes, up to the end of the
    /// cover at +4096.
    const SONG_OFFSET: u64 = 0xA7_0000;
    const SONG_MAGIC: u32 = 0x554d_4541;

    pub fn song_take(
        seen: &mut u32,
        cover: &mut [u32; super::SONG_COVER * super::SONG_COVER],
    ) -> Option<super::LinuxSong> {
        let _engine = ENGINE.lock();
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + SONG_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != SONG_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let mut bytes = [0u8; super::LinuxSong::BYTES];
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: as above; the record ends before the cover.
            *byte = unsafe { core::ptr::read_volatile((base + 8 + index as u64) as *const u8) };
        }
        let song = super::LinuxSong::decode(&bytes);
        if song.cover {
            for (index, pixel) in cover.iter_mut().enumerate() {
                *pixel = word(4096 + index as u64 * 4);
            }
        }
        if word(4) != before {
            return None;
        }
        *seen = before;
        Some(song)
    }

    const CLIP_IN_OFFSET: u64 = 0xA1_0000;
    const CLIP_OUT_OFFSET: u64 = 0xA2_0000;
    const CLIP_IN_MAGIC: u32 = 0x4943_4541;
    const CLIP_OUT_MAGIC: u32 = 0x4f43_4541;
    const CLIP_MAX: usize = 60_000;

    /// Host -> guest clipboard: text, then the sequence bump the agent
    /// notices.
    pub fn clipboard_set(text: &[u8]) {
        let _engine = ENGINE.lock();
        let Some(machine) = guest() else {
            return;
        };
        let base = machine.ram + FB_BASE + fb_shift() + CLIP_IN_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        if unsafe { core::ptr::read_volatile(base as *const u32) } != CLIP_IN_MAGIC {
            return;
        }
        let len = text.len().min(CLIP_MAX);
        for (i, byte) in text[..len].iter().enumerate() {
            // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
            unsafe { core::ptr::write_volatile((base + 16 + i as u64) as *mut u8, *byte) };
        }
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::write_volatile((base + 12) as *mut u32, len as u32) };
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let seq = unsafe { core::ptr::read_volatile((base + 4) as *const u32) };
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        unsafe { core::ptr::write_volatile((base + 4) as *mut u32, seq.wrapping_add(1)) };
    }

    /// Guest -> host clipboard (a seqlock: odd = being written).
    pub fn clipboard_take(seen: &mut u32, out: &mut [u8]) -> Option<(usize, bool)> {
        let _engine = ENGINE.lock();
        let machine = guest()?;
        let base = machine.ram + FB_BASE + fb_shift() + CLIP_OUT_OFFSET;
        // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
        let word = |offset: u64| unsafe { core::ptr::read_volatile((base + offset) as *const u32) };
        if word(0) != CLIP_OUT_MAGIC {
            return None;
        }
        let before = word(4);
        if before & 1 != 0 || before == *seen {
            return None;
        }
        let sent = (word(8) as usize).min(CLIP_MAX);
        let len = sent.min(out.len());
        for (i, slot) in out[..len].iter_mut().enumerate() {
            // SAFETY: a mailbox in low guest RAM (see `TABLE_OFFSET`).
            *slot = unsafe { core::ptr::read_volatile((base + 16 + i as u64) as *const u8) };
        }
        if word(4) != before {
            return None; // raced a publish; try again next frame
        }
        *seen = before;
        (len > 0).then_some((len, sent > len))
    }
    pub fn is_ready() -> bool {
        guest().is_some_and(|machine| !machine.dead)
    }

    static LOADED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    /// How long the app that failed last had run, in seconds, plus one.
    pub static APP_FAILED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    pub static APP_ENDED: core::sync::atomic::AtomicBool =
        core::sync::atomic::AtomicBool::new(false);

    pub fn loaded() -> bool {
        LOADED.load(core::sync::atomic::Ordering::Relaxed) || !is_ready()
    }

    pub fn audio_app(out: &mut [u8; 31]) -> usize {
        let app = AUDIO_APP.lock();
        *out = app.0;
        app.1
    }

    /// The guest's console from its start, for GUEST.LOG: a laptop has no
    /// serial port, and the screen log's tail soon loses Linux's boot.
    #[cfg(feature = "screen-log")]
    const CONSOLE_BYTES: usize = 128 * 1024;
    #[cfg(feature = "screen-log")]
    static CONSOLE: crate::sync::TicketLock<([u8; CONSOLE_BYTES], usize)> =
        crate::sync::TicketLock::new(([0; CONSOLE_BYTES], 0));

    #[cfg(feature = "screen-log")]
    fn keep_console(bytes: &[u8]) {
        let mut console = CONSOLE.lock();
        let (buffer, length) = &mut *console;
        let take = bytes.len().min(CONSOLE_BYTES.saturating_sub(*length));
        if let (Some(to), Some(from)) = (buffer.get_mut(*length..*length + take), bytes.get(..take))
        {
            to.copy_from_slice(from);
            *length += take;
        }
    }

    /// A line per vCPU: started, halted, exits and where it is.
    #[cfg(feature = "screen-log")]
    fn report_vcpus() {
        let _engine = ENGINE.lock();
        let Some(machine) = guest() else {
            return;
        };
        for (index, vcpu) in machine.vcpus.iter().enumerate().take(active_vcpus()) {
            // SAFETY: fields of this vCPU's own VMCB page, read as data (a
            // vCPU running meanwhile only makes them a little stale).
            let (exit, rip, cr0, cs) = unsafe {
                (
                    read_u64(vcpu.vmcb, 0x070),
                    read_u64(vcpu.vmcb, 0x578),
                    read_u64(vcpu.vmcb, 0x558),
                    read_u16(vcpu.vmcb, 0x410),
                )
            };
            let line = alloc::format!(
                "AEROS_VM_AP vcpu={index} started={} halted={} sipi_wait={} sipis={} exits={} last_exit={exit:#x} rip={rip:#x} cr0={cr0:#x} cs={cs:#x}\n",
                vcpu.started,
                vcpu.halted,
                vcpu.sipi_wait,
                vcpu.sipis,
                vcpu.exits
            );
            crate::serial::text(&line);
            keep_console(line.as_bytes());
        }
        let line = profile_line(
            &machine.profile,
            &machine.profile_tsc,
            machine.lock_wait_tsc,
            super::guest_tsc_hz(),
        );
        crate::serial::text(&line);
        keep_console(line.as_bytes());
        let line = machine.sound.stats_line();
        crate::serial::text(&line);
        keep_console(line.as_bytes());
    }

    /// Writes GUEST.LOG on the boot partition: the guest's console so far,
    /// then the vCPU report.
    #[cfg(feature = "screen-log")]
    pub fn save_console() {
        report_vcpus();
        let mut out = alloc::vec::Vec::new();
        {
            let console = CONSOLE.lock();
            out.extend_from_slice(console.0.get(..console.1).unwrap_or(&[]));
        }
        let _ = fat::try_write_root_file(b"GUEST   LOG", &out);
    }

    pub fn net_counters() -> (u64, u64, u64) {
        guest().map_or((0, 0, 0), |m| {
            (m.net_rx_frames, m.net_tx_frames, m.net_tx_dropped)
        })
    }

    /// The guest's RAM as booted (0 before it is).
    pub fn memory_bytes() -> u64 {
        guest().map_or(0, |_| RESIDENT.load(core::sync::atomic::Ordering::Relaxed))
    }

    pub fn feed_scancode(code: u8) {
        let _engine = ENGINE.lock();
        if let Some(machine) = guest() {
            machine.kbd_feed(code);
            machine.kick_waiting();
        }
    }

    pub fn mouse_epoch() -> u32 {
        guest().map_or(0, |machine| machine.mouse_epoch)
    }

    pub fn mouse_feed(dx: i32, dy: i32, buttons: u8) {
        let _engine = ENGINE.lock();
        if let Some(machine) = guest() {
            machine.mouse_feed(dx, dy, buttons, 0);
            machine.kick_waiting();
        }
    }

    pub fn mouse_wheel(buttons: u8, wheel: i32) {
        let _engine = ENGINE.lock();
        if let Some(machine) = guest() {
            machine.mouse_feed(0, 0, buttons, wheel);
            machine.kick_waiting();
        }
    }

    pub fn tablet_feed(at: (i32, i32), screen: (i32, i32), buttons: u8, wheel: i32) -> bool {
        let _engine = ENGINE.lock();
        let Some(machine) = guest() else {
            return false;
        };
        if !machine.tablet.active() || screen.0 < 2 || screen.1 < 2 {
            return false;
        }
        machine.with_tablet(|tablet, memory| tablet.feed(at, screen, buttons, wheel, memory));
        machine.kick_waiting();
        true
    }

    /// (host pointer, width, height, stride in pixels) of the guest's linear
    /// framebuffer, in XRGB8888.
    pub fn framebuffer() -> Option<(*const u32, usize, usize, usize)> {
        let machine = guest()?;
        Some((
            (machine.ram + FB_BASE) as *const u32,
            fb_width() as usize,
            fb_height() as usize,
            (fb_pitch() / 4) as usize,
        ))
    }

    /// A disk other than the boot disk holding an ext4 filesystem labelled
    /// "aeros-root" (superblock magic 0xEF53 at byte 1080, label at 1144).
    /// Nothing else is ever used as the guest's root, so an unrelated data
    /// disk can't be picked up by accident.
    fn find_root_disk() -> Option<(usize, u64)> {
        for disk in 0..crate::ahci::disk_count() {
            if disk == crate::ahci::boot_disk() {
                continue;
            }
            let sectors = crate::ahci::disk_sectors(disk);
            if sectors < 131_072 {
                continue;
            }
            let mut block = [0u8; 512];
            // Superblock = bytes 1024..; magic at +56, volume name at +120.
            let read_ok = crate::ahci::read_disk_sector(disk, 2, &mut block);
            crate::serial::format(format_args!(
                "AEROS_VM_LINUX_ROOTDISK disk={} sectors={} read={} magic={:02x}{:02x} name={:?}\n",
                disk,
                sectors,
                read_ok,
                block[57],
                block[56],
                core::str::from_utf8(&block[120..130]).unwrap_or("?")
            ));
            if !read_ok {
                continue;
            }
            if block[56] == 0x53 && block[57] == 0xef && block[120..130] == *b"aeros-root" {
                note_data_area(&block, sectors * 512);
                return Some((disk, sectors * 512));
            }
        }
        None
    }

    /// The ext4 root's own size (blocks * block size) from its superblock
    /// sector; whatever follows it, up to `total_bytes`, is a writable data area.
    fn note_data_area(block: &[u8; 512], total_bytes: u64) {
        let blocks = u32::from_le_bytes([block[4], block[5], block[6], block[7]]) as u64;
        let log = u32::from_le_bytes([block[24], block[25], block[26], block[27]]) & 7;
        let root_bytes = blocks * (1024u64 << log);
        if root_bytes + 1024 * 1024 <= total_bytes {
            DATA_START.store(root_bytes, core::sync::atomic::Ordering::Release);
            crate::serial::format(format_args!(
                "AEROS_VM_LINUX_DATA start_bytes={} data_bytes={}\n",
                root_bytes,
                total_bytes - root_bytes
            ));
        }
    }

    fn prepare(frames: &mut FrameAllocator) -> bool {
        if !super::prepare_svm() {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=svm-unavailable");
            return false;
        }
        let Some(vmlinuz_bytes) = fat::root_file_size(b"VMLINUZ    ") else {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=image-absent file=VMLINUZ");
            #[cfg(feature = "screen-log")]
            fat::log_root_listing();
            return false;
        };
        let initrd_bytes = fat::root_file_size(b"INITRD     ").unwrap_or(0);
        if !(0x1000..=64 * MIB).contains(&vmlinuz_bytes) {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=image-implausible");
            return false;
        }
        // The root filesystem comes from a dedicated disk when one labelled
        // "aeros-root" is attached (no size limit - a full desktop image won't
        // fit the FAT boot volume), else from the ROOTFS file on the boot
        // volume.
        use core::sync::atomic::Ordering::{Acquire, Release};
        let (rootfs_disk, rootfs_bytes) = if let Some((disk, bytes)) = find_root_disk() {
            BLK_DISK.store(disk, Release);
            BLK_BASE.store(u64::MAX, Release);
            (disk, bytes)
        } else if let Some(bytes) = fat::root_file_size(ROOTFS_NAME) {
            // A ROOTFS file in one run (as the Windows installer writes it)
            // is used like a disk: by sector, asynchronously, and writable
            // past its ext4 root.
            let extent = fat::root_file_extent(ROOTFS_NAME);
            crate::serial::format(format_args!(
                "AEROS_VM_LINUX_ROOTFILE bytes={} contiguous={} lba={}\n",
                bytes,
                extent.is_some(),
                extent.map_or(0, |(lba, _)| lba)
            ));
            if let Some((lba, _)) = extent {
                let mut block = [0u8; 512];
                if crate::blockdev::read_sector(lba + 2, &mut block)
                    && block[56] == 0x53
                    && block[57] == 0xef
                {
                    note_data_area(&block, bytes);
                }
                BLK_BASE.store(lba, Release);
            }
            (usize::MAX, bytes)
        } else {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=image-absent file=ROOTFS");
            return false;
        };

        let direct = rootfs_disk != usize::MAX || BLK_BASE.load(Acquire) != u64::MAX;
        let rootfs_bytes = if direct {
            with_more_space(rootfs_bytes)
        } else {
            rootfs_bytes
        };

        if INITRD_LOAD + align_up(initrd_bytes, PAGE_2M) > FB_BASE {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=initrd-too-big");
            return false;
        }
        let budget = super::linux_ram_budget(frames.stats().free_pages * PAGE_SIZE);
        if budget < 1024 * MIB && fb_shift() != 0 {
            // Too little memory for a large screen and its windows.
            set_screen((2048, 1152));
        }
        let mut chosen = 0u64;
        let mut ram = 0u64;
        for candidate in RAM_CANDIDATES {
            let bytes = candidate * MIB;
            if bytes > budget || low_bytes(bytes) > bytes {
                continue;
            }
            if let Some(frame) = frames.allocate_contiguous(low_bytes(bytes) / PAGE_SIZE, 512) {
                chosen = bytes;
                ram = frame.address();
                break;
            }
        }
        if chosen == 0 {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=no-contiguous-ram");
            return false;
        }

        let Some(npt) = frames
            .allocate_contiguous(2 + NPT_PDS as u64, 1)
            .map(|f| f.address())
        else {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=npt-alloc");
            return false;
        };
        let Some(scratch) = frames.allocate_contiguous(512, 512).map(|f| f.address()) else {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=scratch-alloc");
            return false;
        };
        let Some(hsave) = frames.allocate_contiguous(1, 1).map(|f| f.address()) else {
            return false;
        };
        // The host save area is per CPU: the dedicated core gets its own,
        // and with a core per vCPU each of those a save area and a host
        // VMCB.
        if let Some(page) = frames.allocate_contiguous(1, 1).map(|f| f.address()) {
            // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
            unsafe { zero_region(page, PAGE_SIZE) };
            CORE_HSAVE.store(page, core::sync::atomic::Ordering::Release);
        }
        for pages in VCPU_CORE_PAGES.iter().take(NUM_VCPUS) {
            if let Some(block) = frames.allocate_contiguous(2, 1).map(|f| f.address()) {
                // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
                unsafe { zero_region(block, 2 * PAGE_SIZE) };
                pages.store(block, core::sync::atomic::Ordering::Release);
            }
        }
        let Some(host_vmcb) = frames.allocate_contiguous(1, 1).map(|f| f.address()) else {
            return false;
        };
        let Some(vmcb) = frames.allocate_contiguous(1, 1).map(|f| f.address()) else {
            return false;
        };
        let Some(iopm) = frames.allocate_contiguous(3, 1).map(|f| f.address()) else {
            return false;
        };
        let Some(msrpm) = frames.allocate_contiguous(2, 1).map(|f| f.address()) else {
            return false;
        };
        // The other vCPUs' VMCBs and every vCPU's FPU save area (an XSAVE
        // area needs 64-byte alignment; a page has it).
        let mut vmcbs = [0u64; NUM_VCPUS];
        let mut fpus = [0u64; NUM_VCPUS];
        vmcbs[0] = vmcb;
        for index in 0..NUM_VCPUS {
            let Some(fpu) = frames.allocate_contiguous(1, 1).map(|f| f.address()) else {
                return false;
            };
            // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
            unsafe { zero_region(fpu, PAGE_SIZE) };
            fpus[index] = fpu;
            if index > 0 {
                let Some(page) = frames.allocate_contiguous(1, 1).map(|f| f.address()) else {
                    return false;
                };
                // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
                unsafe { zero_region(page, PAGE_SIZE) };
                vmcbs[index] = page;
            }
        }

        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(npt, 6 * PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(hsave, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(host_vmcb, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(vmcb, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { fill_region(iopm, 3 * PAGE_SIZE, 0xff) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(msrpm, 2 * PAGE_SIZE) };
        protect_host_msrs(msrpm);
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(ram, 0x20_0000) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(scratch, PAGE_2M) };

        let low = low_bytes(chosen);
        for (index, chunk) in CHUNKS.iter().enumerate().take((low / PAGE_2M) as usize) {
            chunk.store(
                ram + index as u64 * PAGE_2M,
                core::sync::atomic::Ordering::Release,
            );
        }
        RESIDENT.store(low, core::sync::atomic::Ordering::Relaxed);
        {
            let mut early = EARLY.lock();
            let (list, count) = &mut *early;
            let wanted = ((chosen - low) / PAGE_2M).min(EARLY_CHUNKS as u64);
            while (*count as u64) < wanted {
                let Some(frame) =
                    frames.allocate_contiguous(PAGE_2M / PAGE_SIZE, PAGE_2M / PAGE_SIZE)
                else {
                    break;
                };
                list[*count] = frame.address();
                *count += 1;
            }
        }
        let staging_pages = align_up(vmlinuz_bytes, PAGE_SIZE) / PAGE_SIZE;
        let Some(staging) = frames
            .allocate_contiguous(staging_pages, 1)
            .map(|f| f.address())
        else {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=staging-alloc");
            return false;
        };
        if fat::load_root_file(b"VMLINUZ    ", 0, staging, vmlinuz_bytes) != Some(vmlinuz_bytes) {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=vmlinuz-read");
            return false;
        }

        // SAFETY: `staging` holds the kernel image just read into it (more
        // than one page).
        let boot_flag = unsafe { read_u16(staging, 0x1fe) };
        // SAFETY: as above.
        let hdrs = unsafe { read_u32(staging, 0x202) };
        if boot_flag != 0xaa55 || hdrs != u32::from_le_bytes(*b"HdrS") {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=bad-bzimage-header");
            return false;
        }
        let setup_sects = {
            // SAFETY: as above.
            let raw = unsafe { read_u8(staging, 0x1f1) };
            if raw == 0 { 4u64 } else { raw as u64 }
        };
        let pm_offset = (setup_sects + 1) * 512;
        if pm_offset >= vmlinuz_bytes {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=bad-setup-sects");
            return false;
        }
        let pm_bytes = vmlinuz_bytes - pm_offset;
        copy_guest(0, staging + pm_offset, ram + KERNEL_LOAD, pm_bytes);

        if initrd_bytes > 0
            && fat::load_root_file(b"INITRD     ", 0, ram + INITRD_LOAD, initrd_bytes)
                != Some(initrd_bytes)
        {
            crate::serial::line("AEROS_VM_LINUX_KERNEL stage=initrd-read");
            return false;
        }

        build_gdt(ram);
        build_page_tables(ram);
        build_zero_page(ram, staging, chosen, initrd_bytes);
        frames.release_contiguous(staging, staging_pages);
        for (index, byte) in command_line().iter().enumerate() {
            // SAFETY: the command-line page in the VM's own low RAM.
            unsafe { write_u8(ram, CMDLINE + index as u64, *byte) };
        }
        let npt_pd = build_linux_npt(npt, ram, low, chosen, scratch);
        build_vmcb(vmcb, npt, iopm, msrpm);
        // The other vCPUs share the BSP's control area (intercepts, nested
        // page table, permission maps) but each needs its own ASID: with one
        // shared ASID the TLB could hand one vCPU another's translations.
        for (index, other) in vmcbs.iter().enumerate().skip(1) {
            for offset in (0..0x400u64).step_by(8) {
                // SAFETY: both are this VM's own VMCB pages; `offset` stays inside them.
                unsafe { write_u64(*other, offset, read_u64(vmcb, offset)) };
            }
            // SAFETY: as above.
            unsafe { write_u32(*other, 0x058, index as u32 + 1) };
        }
        // Every vCPU starts from the host's current FPU state.
        for fpu in fpus {
            // SAFETY: the vCPU's own FPU save area, just allocated.
            unsafe { crate::arch::fpu::save_context(fpu as *mut u8) };
        }
        for (index, byte) in crate::guest_dmi::table().iter().enumerate() {
            // SAFETY: inside the VM's own low RAM, in the area its memory map reserves.
            unsafe { write_u8(ram, crate::guest_dmi::ADDRESS + index as u64, *byte) };
        }
        if SMP {
            intercept_apic_msrs(msrpm);
            build_mp_table(ram);
        }

        let mut machine = Machine {
            vmcb,
            host_vmcb,
            npt_pd,
            ram,
            ram_bytes: chosen,
            scratch,
            gpr: [0; 14],
            cpuid_exits: 0,
            npf_maps: 0,
            backing_failed: false,
            pic: [0xff, 0xff],
            pic_icw: 0,
            pic_base: 0x30,
            tick_pending: false,
            reset: false,
            pit_latch: 0xffff,
            pit_start: rdtsc(),
            pit_wr_hi: false,
            pit_rd_hi: false,
            pit_mode: 2,
            port61: 0,
            cmos_index: 0,
            pci_addr: 0,
            exits: 0,
            profile: [0; PROFILE_KINDS],
            profile_tsc: [0; PROFILE_KINDS],
            lock_wait_tsc: 0,
            serial_bytes: 0,
            serial_line: [0; 96],
            serial_line_len: 0,
            io_reads: 0,
            io_writes: 0,
            msr_exits: 0,
            ticks: 0,
            last_tick_tsc: 0,
            last_exit: 0,
            last_rip: 0,
            last_port: 0,
            npf_gpa: 0,
            rootfs_bytes,
            root_direct: rootfs_disk != usize::MAX
                || BLK_BASE.load(core::sync::atomic::Ordering::Acquire) != u64::MAX,
            pci_command: 0,
            bar0_raw: VIRTIO_IO_BASE,
            virtio_guest_features: 0,
            virtio_queue_pfn: 0,
            virtio_queue_select: 0,
            virtio_status: 0,
            virtio_isr: 0,
            virtio_last_avail: 0,
            virtio_used_idx: 0,
            virtio_irq_pending: false,
            blk_requests: 0,
            blk_errors: 0,
            uart_ier: 0,
            uart_lcr: 0x03,
            uart_thre_pending: false,
            uart_irq_injected: false,
            uart_rx: [0; UART_RX_SIZE],
            uart_rx_len: 0,
            kbd_shift: false,
            kbd_ctrl: false,
            kbd_extended: false,
            last_kbd_tsc: 0,
            host_input: false,
            dead: false,
            smp: SMP,
            cur: 0,
            slice_exits: 0,
            vcpus: core::array::from_fn(|index| Vcpu::new(index as u32, vmcbs[index], fpus[index])),
            i8042_cfg: 0x47,
            i8042_cmd: 0,
            kbd_out: [0; KBD_QUEUE_SIZE],
            kbd_out_len: 0,
            mouse_events: [MouseEvent {
                dx: 0,
                dy: 0,
                buttons: 0,
                wheel: 0,
            }; MOUSE_EVENTS],
            mouse_event_len: 0,
            blk_meta: [BlkMeta {
                head: 0,
                status_addr: 0,
                data_len: 0,
                write: false,
            }; BLK_SLOTS],
            blk_finalized: 0,
            blk_waits_tsc: 0,
            blk_waits_for: 0,
            blk_stalls: 0,
            blk_rescues: 0,
            kbd_irq_injected: false,
            kbd_dev_arg: 0,
            kbd_scanning: false,
            mouse_reporting: false,
            mouse_epoch: 0,
            mouse_id: 0,
            mouse_rates: [0; 3],
            heartbeat_tsc: 0,
            mouse_packets: 0,
            mouse_arg: 0,
            aux_irq_injected: false,
            net_bar_raw: NET_IO_BASE,
            net_pci_command: 0,
            net_status: 0,
            net_isr: 0,
            net_features: 0,
            net_queue_select: 0,
            net_queue_pfn: [0; 2],
            net_last_avail: [0; 2],
            net_used_idx: [0; 2],
            net_irq_pending: false,
            net_mac: crate::nic::mac_address().unwrap_or([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]),
            net_rx_frames: 0,
            net_tx_frames: 0,
            net_tx_dropped: 0,
            last_net_poll_tsc: 0,
            net_irq_since: 0,
            p9_bar_raw: P9_IO_BASE,
            p9_pci_command: 0,
            p9_status: 0,
            p9_isr: 0,
            p9_features: 0,
            p9_queue_select: 0,
            p9_queue_pfn: 0,
            p9_last_avail: 0,
            p9_used_idx: 0,
            p9_irq_pending: false,
            tablet: super::virtio::Tablet::new(TABLET_IO_BASE),
            sound: super::snd::Sound::new(SOUND_IO_BASE),
            #[cfg(feature = "linux-drivers")]
            gpu: None,
            last_sound_poll_tsc: 0,
            last_sound_log_tsc: 0,
            sound_log_lines: 0,
        };
        machine.gpr[3] = ZERO_PAGE;
        // vCPU 0's own copy too: a core per vCPU starts from that copy.
        machine.vcpus[0].gpr = machine.gpr;

        // SAFETY: `hsave` is this VM's own host-save page.

        unsafe { write_msr(VM_HSAVE_PA_MSR, hsave) };
        crate::serial::format(format_args!(
            "AEROS_VM_LINUX_KERNEL stage=launch ram_mib={} vmlinuz_bytes={} initrd_bytes={} setup_sects={} pm_bytes={} rootfs_bytes={}\n",
            chosen / MIB,
            vmlinuz_bytes,
            initrd_bytes,
            setup_sects,
            pm_bytes,
            rootfs_bytes,
        ));
        // A visible "no signal" colour until the guest's fbdev driver draws.
        for pixel in 0..(fb_pitch() * fb_height() / 4) {
            // SAFETY: the framebuffer in the VM's own low RAM (`pixel` < its size).
            unsafe { write_u32(ram, FB_BASE + pixel * 4, 0x0010_1418) };
        }
        unsafe { *core::ptr::addr_of_mut!(GUEST) = Some(machine) };
        true
    }

    include!("svm_apic.rs");
    #[cfg(feature = "linux-drivers")]
    include!("svm_gpu.rs");

    fn build_linux_npt(
        npt: u64,
        ram: u64,
        low: u64,
        ram_bytes: u64,
        scratch: u64,
    ) -> [u64; NPT_PDS] {
        let flags = 0b111u64;
        let mut pd = [0u64; NPT_PDS];
        unsafe {
            write_u64(npt, 0, (npt + PAGE_SIZE) | flags);
            for pdpt_index in 0..NPT_PDS as u64 {
                let table = npt + (2 + pdpt_index) * PAGE_SIZE;
                pd[pdpt_index as usize] = table;
                write_u64(npt + PAGE_SIZE, pdpt_index * 8, table | flags);
                for pd_index in 0..512u64 {
                    let gpa = pdpt_index * 0x4000_0000 + pd_index * PAGE_2M;
                    let entry = if gpa < low {
                        (ram + gpa) | flags | (1 << 7)
                    } else if gpa < ram_bytes {
                        0
                    } else {
                        scratch | flags | (1 << 7)
                    };
                    write_u64(table, pd_index * 8, entry);
                }
            }
        }
        pd
    }

    fn build_gdt(ram: u64) {
        unsafe {
            write_u64(ram, GDT, 0);
            write_u64(ram, GDT + 8, 0x00cf_9b00_0000_ffff);
            write_u64(ram, GDT + 16, 0x00af_9b00_0000_ffff);
            write_u64(ram, GDT + 24, 0x00cf_9300_0000_ffff);
            write_u64(ram, GDT + 32, 0x0000_8b00_0000_0067);
            write_u64(ram, GDT + 40, 0);
        }
    }

    fn build_page_tables(ram: u64) {
        let present = 0b11u64;
        unsafe {
            write_u64(ram, PML4, PDPT | present);
            for pdpt_index in 0..4u64 {
                let pd = PD_BASE + pdpt_index * PAGE_SIZE;
                write_u64(ram, PDPT + pdpt_index * 8, pd | present);
                for pd_index in 0..512u64 {
                    let addr = pdpt_index * 0x4000_0000 + pd_index * PAGE_2M;
                    write_u64(ram, pd + pd_index * 8, addr | present | (1 << 7));
                }
            }
        }
    }

    fn build_zero_page(ram: u64, staging: u64, ram_bytes: u64, initrd_bytes: u64) {
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(ram + ZERO_PAGE, PAGE_SIZE) };
        for offset in 0x1f1..0x270u64 {
            // SAFETY: the image's setup header in `staging` (offset < 0x270).
            let byte = unsafe { read_u8(staging, offset) };
            unsafe { write_u8(ram, ZERO_PAGE + offset, byte) };
        }
        // SAFETY: the zero page in the VM's own low RAM, written just above.
        let loadflags = (unsafe { read_u8(ram, ZERO_PAGE + 0x211) } | 0x01) & !0xa0;
        unsafe {
            write_u8(ram, ZERO_PAGE + 0x210, 0xff);
            write_u8(ram, ZERO_PAGE + 0x211, loadflags);
            write_u64(ram, ZERO_PAGE + 0x224, 0);
            write_u32(ram, ZERO_PAGE + 0x228, CMDLINE as u32);
            write_u32(ram, ZERO_PAGE + 0x218, INITRD_LOAD as u32);
            write_u32(ram, ZERO_PAGE + 0x21c, initrd_bytes as u32);
            write_u32(ram, ZERO_PAGE + 0x0c0, 0);
            write_u32(ram, ZERO_PAGE + 0x0c4, 0);
            let ext_mem = ((ram_bytes - MIB) / 1024).min(0xfc00) as u32;
            write_u32(ram, ZERO_PAGE + 0x1e0, ext_mem);
            write_u16(ram, ZERO_PAGE + 0x002, ext_mem.min(0xffff) as u16);

            let table = ZERO_PAGE + 0x2d0;
            let mut count = 0u64;
            let mut put = |addr: u64, size: u64, kind: u32| {
                let base = table + count * 20;
                write_u64(ram, base, addr);
                write_u64(ram, base + 8, size);
                write_u32(ram, base + 16, kind);
                count += 1;
            };
            put(0, 0x0009_fc00, 1);
            put(0x0009_fc00, 0x0006_0400, 2);
            put(0x0010_0000, FB_BASE - 0x0010_0000, 1);
            let reserved = fb_reserved(ram_bytes);
            put(FB_BASE, reserved, 2);
            put(FB_BASE + reserved, ram_bytes - FB_BASE - reserved, 1);
            write_u8(ram, ZERO_PAGE + 0x1e8, count as u8);

            // struct screen_info (boot_params offset 0): a VESA linear
            // framebuffer (orig_video_isVGA = VIDEO_TYPE_VLFB) at FB_BASE.
            write_u8(ram, ZERO_PAGE + 0x0f, 0x23);
            write_u16(ram, ZERO_PAGE + 0x12, fb_width() as u16);
            write_u16(ram, ZERO_PAGE + 0x14, fb_height() as u16);
            write_u16(ram, ZERO_PAGE + 0x16, 32);
            write_u32(ram, ZERO_PAGE + 0x18, FB_BASE as u32);
            write_u32(ram, ZERO_PAGE + 0x1c, (reserved / 0x1_0000) as u32);
            write_u16(ram, ZERO_PAGE + 0x24, fb_pitch() as u16);
            write_u8(ram, ZERO_PAGE + 0x26, 8);
            write_u8(ram, ZERO_PAGE + 0x27, 16);
            write_u8(ram, ZERO_PAGE + 0x28, 8);
            write_u8(ram, ZERO_PAGE + 0x29, 8);
            write_u8(ram, ZERO_PAGE + 0x2a, 8);
            write_u8(ram, ZERO_PAGE + 0x2b, 0);
            write_u8(ram, ZERO_PAGE + 0x2c, 8);
            write_u8(ram, ZERO_PAGE + 0x2d, 24);
        }
    }

    /// The guest's MSR permission map (see `build_msr_permissions`).
    fn protect_host_msrs(msrpm: u64) {
        let mut map = [0u8; MSR_MAP_BYTES];
        super::build_msr_permissions(&mut map);
        for (offset, byte) in map.iter().enumerate() {
            // SAFETY: the VM's own MSR permission map (two pages, more than
            // `MSR_MAP_BYTES`).
            unsafe { write_u8(msrpm, offset as u64, *byte) };
        }
    }

    fn build_vmcb(vmcb: u64, npt: u64, iopm: u64, msrpm: u64) {
        unsafe {
            write_u32(vmcb, 0x008, 1 << 8);
            write_u32(
                vmcb,
                0x00c,
                INTERCEPT_INTR
                    | INTERCEPT_HLT
                    | INTERCEPT_IOIO_PROT
                    | INTERCEPT_CPUID
                    | INTERCEPT_PAUSE
                    | INTERCEPT_MSR_PROT,
            );
            write_u32(
                vmcb,
                0x010,
                INTERCEPT2_VMRUN | INTERCEPT2_VMMCALL | INTERCEPT2_SVM_INSTRUCTIONS,
            );
            write_u64(vmcb, 0x040, iopm);
            write_u64(vmcb, 0x048, msrpm);
            write_u32(vmcb, 0x058, 1);
            write_u8(vmcb, 0x05c, 1);
            // V_INTR_MASKING (bit 24): the guest's EFLAGS.IF only gates the
            // guest's own virtual interrupts, never the host's - together
            // with INTERCEPT_INTR a host APIC/keyboard interrupt exits to
            // the host instead of being delivered through the guest's IDT.
            write_u64(vmcb, 0x060, 1 << 24);
            write_u64(vmcb, 0x090, 1);
            write_u64(vmcb, 0x0b0, npt);

            segment(vmcb, 0x400, 0x18, 0x0093, 0xffff_ffff, 0);
            segment(vmcb, 0x410, 0x10, 0x029b, 0xffff_ffff, 0);
            segment(vmcb, 0x420, 0x18, 0x0093, 0xffff_ffff, 0);
            segment(vmcb, 0x430, 0x18, 0x0093, 0xffff_ffff, 0);
            segment(vmcb, 0x440, 0x18, 0x0093, 0xffff_ffff, 0);
            segment(vmcb, 0x450, 0x18, 0x0093, 0xffff_ffff, 0);
            segment(vmcb, 0x460, 0, 0, 0x2f, GDT);
            segment(vmcb, 0x470, 0, 0, 0xffff, 0);
            segment(vmcb, 0x480, 0, 0, 0, 0);
            segment(vmcb, 0x490, 0x20, 0x008b, 0x67, 0);

            write_u8(vmcb, 0x4cb, 0);
            write_u64(vmcb, 0x4d0, EFER_SVME | EFER_LME | EFER_LMA | EFER_NXE);
            write_u64(vmcb, 0x548, CR4_PAE);
            write_u64(vmcb, 0x550, PML4);
            write_u64(vmcb, 0x558, CR0_LINUX);
            write_u64(vmcb, 0x560, 0x0000_0400);
            write_u64(vmcb, 0x568, 0xffff_0ff0);
            write_u64(vmcb, 0x570, 0x0000_0002);
            write_u64(vmcb, 0x578, KERNEL_LOAD + 0x200);
            write_u64(vmcb, 0x5d8, STACK_TOP);
            write_u64(vmcb, 0x5f8, 0);
            write_u64(vmcb, 0x640, 0);
            write_u64(vmcb, 0x668, super::GUEST_PAT);
        }
    }

    impl Machine {
        /// A 64-bit field of this VM's VMCB (0 past the page).
        fn vmcb_read(&self, offset: u64) -> u64 {
            if offset > PAGE_SIZE - 8 {
                return 0;
            }
            // SAFETY: `vmcb` is this VM's own VMCB page (identity-mapped, set
            // when it was built) and `offset` is inside it.
            unsafe { read_u64(self.vmcb, offset) }
        }

        /// Sets a 64-bit field of this VM's VMCB (nothing past the page).
        fn vmcb_write(&self, offset: u64, value: u64) {
            if offset > PAGE_SIZE - 8 {
                return;
            }
            // SAFETY: as in `vmcb_read`; the processor reads the VMCB only
            // during `vmentry`, which isn't running now.
            unsafe { write_u64(self.vmcb, offset, value) }
        }

        /// Runs the guest for roughly `budget_tsc` cycles. True means the
        /// slice ended normally (budget spent or the guest went idle in a
        /// HLT); false means the guest is finished (power-off, reset, or an
        /// exit this monitor doesn't handle).
        fn run_for(&mut self, budget_tsc: u64) -> bool {
            let start = rdtsc();
            let swap_aux = __cpuid_count(0x8000_0001, 0).edx & (1 << 27) != 0;
            let host_aux = if swap_aux { read_msr(TSC_AUX_MSR) } else { 0 };
            // The single-CPU guest restarts its (fast, fixed) tick clock on
            // every slice. In SMP mode the tick follows the guest's PIT
            // programming (4 ms at HZ=250), which is longer than a desktop
            // slice - resetting it each call would mean it never came due.
            if !self.smp || self.last_tick_tsc == 0 {
                self.last_tick_tsc = start;
            }
            if self.heartbeat_tsc == 0 {
                self.heartbeat_tsc = start;
            }
            let mut handled_at = start;
            while self.exits < MAX_EXITS_LINUX {
                // Host-side stall detector: an exit that took ~0.3 s or more
                // to handle (a blocked device model would look like a guest
                // hang from inside).
                let looped = rdtsc();
                if handled_at != start && looped.wrapping_sub(handled_at) > 900_000_000 {
                    crate::serial::format(format_args!(
                        "AEROS_VM_SLOW cycles={} exit={:#x} port={:#x} cur={} rip={:#x}\n",
                        looped.wrapping_sub(handled_at),
                        self.last_exit,
                        self.last_port,
                        self.cur,
                        self.last_rip
                    ));
                }
                if self.smp && !self.smp_schedule(rdtsc()) {
                    // Every vCPU is halted. Before the guest starts its own
                    // APIC timers the 8259/PIT keeps time (each idle wake-up
                    // is one tick, as in the single-CPU case); afterwards
                    // there is nothing to do until a timer or device fires.
                    let now = rdtsc();
                    if self.pit_ticking()
                        && !self.tick_pending
                        && !self.virq_pending()
                        && now.wrapping_sub(self.last_tick_tsc) >= self.tick_period()
                    {
                        if self.cur != 0 {
                            self.switch_vcpu(0);
                        }
                        self.vcpus[0].halted = false;
                        self.inject_timer();
                        self.tick_pending = true;
                    }
                    if !self.host_input || now.wrapping_sub(start) > budget_tsc {
                        // The desktop's slice is over: hand control back
                        // instead of spinning until the guest's next timer,
                        // which in a tickless idle can be seconds away and
                        // would freeze the host UI meanwhile.
                        return true;
                    }
                    core::hint::spin_loop();
                    continue;
                }
                self.maybe_tick();
                let ctx = self.gpr.as_mut_ptr();
                // The guest writes TSC_AUX (its CPU number), which the host
                // reads through RDTSCP to know which processor it is on.
                if swap_aux {
                    // SAFETY: this vCPU's own TSC_AUX value for the guest; the host's is put back after the run.
                    unsafe { write_msr(TSC_AUX_MSR, self.vcpus[self.cur].tsc_aux) };
                }
                // SAFETY: this VM's own VMCB, host-save page and registers (see `vmentry`).
                unsafe { vmentry(self.vmcb, self.host_vmcb, ctx, false) };
                self.after_exit();
                if swap_aux {
                    self.vcpus[self.cur].tsc_aux = read_msr(TSC_AUX_MSR);
                    // SAFETY: puts back the host's TSC_AUX, read before the run.
                    unsafe { write_msr(TSC_AUX_MSR, host_aux) };
                }
                self.exits += 1;
                self.slice_exits = self.slice_exits.saturating_add(1);
                let now = rdtsc();
                handled_at = now;
                if self.tick_pending
                    && now.wrapping_sub(self.last_tick_tsc) > 20 * self.tick_period()
                {
                    self.tick_pending = false;
                    self.last_tick_tsc = now;
                }
                if now.wrapping_sub(self.heartbeat_tsc) > HEARTBEAT_TSC {
                    self.heartbeat_tsc = now;
                    let rflags = self.vmcb_read(0x570);
                    let int_state = self.vmcb_read(0x068);
                    let vintr = self.vmcb_read(0x060);
                    crate::serial::format(format_args!(
                        "\n[aeros-vm exits={} rip={:#x} exit={:#x} port={:#x} ticks={} serial={} blk_requests={} blk_errors={} avail={} used={} irq_pending={} status={:#x} rflags_if={} int_shadow={} vintr={:#x} pic0={:#x} pic1={:#x} pic_icw={} net_rx={} net_tx={} net_drop={} mouse_reporting={} mouse_epoch={} mouse_packets={} out_len={} cfg={:#x} cur={} ap_started={} ap_halted={} ap_rip={:#x} bsp_halted={} bsp_irr={:?} bsp_isr={:?} bsp_lvt_timer={:#x} bsp_deadline_in={} bsp_sivr={:#x} bsp_tpr={}]\n",
                        self.exits,
                        self.last_rip,
                        self.last_exit,
                        self.last_port,
                        self.ticks,
                        self.serial_bytes,
                        self.blk_requests,
                        self.blk_errors,
                        self.virtio_last_avail,
                        self.virtio_used_idx,
                        self.virtio_irq_pending,
                        self.virtio_status,
                        rflags & (1 << 9) != 0,
                        int_state & 1,
                        vintr,
                        self.pic[0],
                        self.pic[1],
                        self.pic_icw,
                        self.net_rx_frames,
                        self.net_tx_frames,
                        self.net_tx_dropped,
                        self.mouse_reporting,
                        self.mouse_epoch,
                        self.mouse_packets,
                        self.kbd_out_len,
                        self.i8042_cfg,
                        self.cur,
                        self.vcpus[1].started,
                        self.vcpus[1].halted,
                        // SAFETY: a field of the second vCPU's own VMCB page.
                        unsafe { read_u64(self.vcpus[1].vmcb, 0x578) },
                        self.vcpus[0].halted,
                        Apic::highest(&self.vcpus[0].apic.irr),
                        Apic::highest(&self.vcpus[0].apic.isr),
                        self.vcpus[0].apic.lvt[1],
                        (self.vcpus[0].apic.timer_deadline as i64).wrapping_sub(now as i64),
                        self.vcpus[0].apic.sivr,
                        self.vcpus[0].apic.tpr,
                    ));
                }
                if now.wrapping_sub(start) > budget_tsc {
                    return true;
                }
                match self.handle_exit() {
                    Flow::Continue => {}
                    Flow::Yield => return true,
                    Flow::Stop => return false,
                }
            }
            false
        }

        /// A virtual interrupt is already waiting to be taken by the guest
        /// (V_IRQ). Injecting another one now would overwrite it - and for an
        /// APIC vector that has already been marked in service the guest would
        /// then never run its handler or acknowledge it.
        /// Handles the exit the current vCPU just took (its VMCB and
        /// registers are the machine's current ones).
        fn handle_exit(&mut self) -> Flow {
            let exit = self.vmcb_read(0x070);
            self.last_exit = exit;
            self.last_rip = self.vmcb_read(0x578);
            match exit {
                EXIT_IOIO => self.handle_io(),
                EXIT_CPUID => self.handle_cpuid(),
                EXIT_MSR => self.handle_msr(),
                // The IRET that ends an injected NMI's handler (intercepted
                // only while an NMI is being serviced): NMIs are deliverable
                // again. It is a trap - the IRET has already completed.
                EXIT_IRET => self.nmi_done(),
                EXIT_PAUSE => {
                    self.advance(2);
                    // A spinning vCPU is waiting for the other one.
                    if self.smp {
                        self.slice_exits = SMP_SLICE_EXITS;
                    }
                }
                // A host interrupt (APIC timer, keyboard...) forced this
                // exit; it is delivered to the HOST handler as soon as
                // host interrupts are enabled. In a headless run they
                // are off, so open a one-instruction window.
                EXIT_INTR => {
                    if self.smp {
                        self.slice_exits = SMP_SLICE_EXITS;
                    }
                    if !host_interrupts_enabled() {
                        crate::arch::enable_interrupts();
                        core::hint::spin_loop();
                        crate::arch::disable_interrupts();
                    }
                }
                // `after_exit` closed the window; the next entry delivers.
                EXIT_VINTR => {}
                EXIT_SHUTDOWN | 0x048 => {
                    self.reset = true;
                    return Flow::Stop;
                }
                EXIT_HLT => {
                    let rflags = self.vmcb_read(0x570);
                    if rflags & (1 << 9) == 0 {
                        // HLT with interrupts off never wakes: an AP going
                        // offline is fine, the BSP doing it is the end.
                        if self.smp && self.cur != 0 {
                            self.advance(1);
                            self.vcpus[self.cur].halted = true;
                            return Flow::Continue;
                        }
                        return Flow::Stop;
                    }
                    self.advance(1);
                    if self.smp {
                        // Clear the STI interrupt shadow (see below), park
                        // this vCPU until something wakes it, and let the
                        // scheduler pick who runs next.
                        let int_state = self.vmcb_read(0x068);
                        self.vmcb_write(0x068, int_state & !1);
                        self.vcpus[self.cur].halted = true;
                        return Flow::Continue;
                    }
                    // The STI that preceded this HLT left an interrupt shadow
                    // in the VMCB; the HLT is done now, so drop it or a
                    // pending device interrupt could never be injected.
                    let int_state = self.vmcb_read(0x068);
                    self.vmcb_write(0x068, int_state & !1);
                    // A device interrupt is waiting to be delivered (e.g. the
                    // next byte of a mouse packet): keep running so it goes
                    // in right away - drivers drop packets whose bytes
                    // straggle - and don't spend a timer tick on it.
                    if self.has_pending_irq() {
                        return Flow::Continue;
                    }
                    self.inject_timer();
                    // Idle guest in desktop mode: hand the CPU back to
                    // the desktop until its next tick instead of
                    // spinning through back-to-back HLT exits.
                    if !self.host_input {
                        return Flow::Yield;
                    }
                }
                EXIT_VMMCALL => {
                    #[cfg(feature = "linux-drivers")]
                    {
                        self.gpu = self.gpu_request();
                    }
                    self.vmcb_write(0x5f8, 2);
                    self.advance(3);
                }
                EXIT_NPF => {
                    let gpa = self.vmcb_read(0x080);
                    self.npf_gpa = gpa;
                    if !self.map_fault(gpa) {
                        return Flow::Stop;
                    }
                }
                _ => return Flow::Stop,
            }
            if self.reset {
                return Flow::Stop;
            }
            Flow::Continue
        }

        fn virq_pending(&self) -> bool {
            self.event_queued()
        }

        /// An event is set to be delivered at the next entry (EVENTINJ).
        fn event_queued(&self) -> bool {
            // SAFETY: a field of this vCPU's own VMCB page.
            unsafe { read_u32(self.vmcb, 0x0a8) & (1 << 31) != 0 }
        }

        /// The current vCPU has interrupts on and isn't right after an `sti`.
        fn takes_interrupts(&self) -> bool {
            self.vmcb_read(0x570) & (1 << 9) != 0 && self.vmcb_read(0x068) & 1 == 0
        }

        /// Makes the guest stop as soon as it can take an interrupt, when one
        /// waits that it can't take now (or only one fits at a time).
        fn ask_for_window(&mut self) {
            let wanted = self.smp && self.interrupt_waits(self.cur);
            self.vcpus[self.cur].window = wanted;
            if !wanted {
                return;
            }
            // V_IRQ with the highest priority, ignoring the task priority.
            let vintr = self.vmcb_read(0x060) & !0x0000_00ff_001f_0100;
            self.vmcb_write(0x060, vintr | 1 << 8 | 0xf << 16 | 1 << 20);
            // SAFETY: a field of this vCPU's own VMCB page.
            unsafe {
                let intercepts = read_u32(self.vmcb, 0x00c);
                write_u32(self.vmcb, 0x00c, intercepts | INTERCEPT_VINTR);
            }
        }

        /// Right after the guest stopped: closes the window and puts back an
        /// interrupt whose delivery the stop cut short.
        fn after_exit(&mut self) {
            self.vcpus[self.cur].window = false;
            let vintr = self.vmcb_read(0x060);
            self.vmcb_write(0x060, vintr & !(1 << 8));
            // SAFETY: fields of this vCPU's own VMCB page.
            unsafe {
                let intercepts = read_u32(self.vmcb, 0x00c);
                write_u32(self.vmcb, 0x00c, intercepts & !INTERCEPT_VINTR);
                let cut = read_u32(self.vmcb, 0x088);
                let kind = (cut >> 8) & 7;
                let again = cut & (1 << 31) != 0 && matches!(kind, 0 | 2);
                write_u32(self.vmcb, 0x0a8, if again { cut } else { 0 });
                // The entry emptied the TLB if it had to. Doing it every
                // time would make the guest walk its page tables anew after
                // each exit; pieces of RAM are only ever added.
                write_u8(self.vmcb, 0x05c, 0);
            }
        }

        /// Moves received frames into the guest's buffers, at most once per
        /// tick, from whichever vCPU passes by (halted ones included):
        /// waiting for an idle moment on the BSP left replies sitting for
        /// seconds.
        fn net_poll_tick(&mut self) {
            let now = rdtsc();
            if self.net_status & 4 != 0 && now.wrapping_sub(self.last_net_poll_tsc) >= TICK_TSC {
                if self.last_net_poll_tsc != 0 {
                    super::net_timing_max(
                        2,
                        super::tsc_to_us(now.wrapping_sub(self.last_net_poll_tsc)),
                    );
                }
                self.last_net_poll_tsc = now;
                self.net_poll_rx();
            }
            // The sound card takes the guest's next periods as AerOS plays.
            if self.sound.running() && now.wrapping_sub(self.last_sound_poll_tsc) >= TICK_TSC {
                self.last_sound_poll_tsc = now;
                self.with_sound(|sound, memory| sound.transmit(memory));
                // Keeps the output fed when the bootstrap processor's timer
                // does not (it is running a guest itself, or busy).
                crate::audio::tick();
            }
            if self.sound.active()
                && self.sound_log_lines < 40
                && now.wrapping_sub(self.last_sound_log_tsc) >= super::guest_tsc_hz() * 3
            {
                self.last_sound_log_tsc = now;
                self.sound_log_lines += 1;
                let line = self.sound.stats_line();
                crate::serial::text(&line);
                #[cfg(feature = "screen-log")]
                keep_console(line.as_bytes());
            }
        }

        fn maybe_tick(&mut self) {
            self.inject_next();
            self.ask_for_window();
        }

        fn inject_next(&mut self) {
            if self.mouse_event_len > 0 {
                self.mouse_flush();
            }
            self.blk_poll();
            self.net_poll_tick();
            if self.smp {
                if self.virq_pending() {
                    return;
                }
                if self.apic_inject() {
                    return;
                }
                // The legacy devices (8259, PIT, UART, keyboard, virtio)
                // belong to the BSP.
                if self.cur != 0 {
                    return;
                }
            }
            // SVM's V_INTR can only carry one pending vector at a time, so
            // on any exit where an injection window is actually open, only
            // ONE of {virtio completion, timer tick} can be delivered. The
            // periodic timer's own gate (`elapsed >= TICK_TSC`) is true on
            // almost every exit by construction, so if it were checked
            // first it would win every single open window and a pending
            // block completion would starve forever - which is exactly
            // what happened before this was reordered (virtio_irq_pending
            // stayed true for the rest of the guest's run). A block
            // completion is rarer and higher priority than one periodic
            // tick, so it goes first; the timer simply waits for the next
            // window, same as it already tolerates via `tick_pending`.
            if self.virtio_irq_pending {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(VIRTIO_IRQ_LINE);
                    self.virtio_irq_pending = false;
                    return;
                }
            }
            // The NIC's line is on the slave PIC (IRQ 10 = slave line 2).
            if self.net_irq_pending && self.pic[1] & (1 << 2) == 0 {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(NET_IRQ_LINE);
                    self.net_irq_pending = false;
                    let waited = super::tsc_to_us(rdtsc().wrapping_sub(self.net_irq_since));
                    super::net_timing_add(5, 1);
                    super::net_timing_add(6, waited);
                    super::net_timing_max(7, waited);
                    return;
                }
            }
            // The tablet's line is slave line 1 (IRQ 9).
            if self.tablet.irq_pending && self.pic[1] & (1 << 1) == 0 {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(super::virtio::IRQ_LINE);
                    self.tablet.irq_pending = false;
                    return;
                }
            }
            // The sound card's line is slave line 6 (IRQ 14).
            if self.sound.irq_pending && self.pic[1] & (1 << 6) == 0 {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(super::snd::IRQ_LINE);
                    self.sound.irq_pending = false;
                    return;
                }
            }
            if self.p9_irq_pending && self.pic[1] & (1 << 3) == 0 {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(P9_IRQ_LINE);
                    self.p9_irq_pending = false;
                    return;
                }
            }
            if self.host_input {
                self.poll_keyboard();
            }
            if self.kbd_wants_irq() && !self.kbd_irq_injected {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(KBD_IRQ_LINE);
                    self.kbd_irq_injected = true;
                    return;
                }
            }
            if self.aux_wants_irq() && !self.aux_irq_injected {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(AUX_IRQ_LINE);
                    self.aux_irq_injected = true;
                    return;
                }
            }
            if self.uart_wants_irq() && !self.uart_irq_injected {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_irq(UART_IRQ_LINE);
                    self.uart_irq_injected = true;
                    return;
                }
            }
            if !self.tick_pending
                && rdtsc().wrapping_sub(self.last_tick_tsc) >= self.tick_period()
                && self.pit_ticking()
            {
                let rflags = self.vmcb_read(0x570);
                let int_state = self.vmcb_read(0x068);
                if rflags & (1 << 9) != 0 && int_state & 1 == 0 {
                    self.inject_timer();
                    self.tick_pending = true;
                }
            }
        }

        /// A device interrupt `inject_next` would deliver right now if the
        /// bootstrap vCPU had its interrupts on.
        fn legacy_ready(&self) -> bool {
            let open = |line: u8| self.pic[1] & (1 << line) == 0;
            self.virtio_irq_pending
                || (self.net_irq_pending && open(2))
                || (self.tablet.irq_pending && open(1))
                || (self.sound.irq_pending && open(6))
                || (self.p9_irq_pending && open(3))
                || (self.kbd_wants_irq() && !self.kbd_irq_injected)
                || (self.aux_wants_irq() && !self.aux_irq_injected)
                || (self.uart_wants_irq() && !self.uart_irq_injected)
        }

        fn has_pending_irq(&self) -> bool {
            (self.kbd_wants_irq() && !self.kbd_irq_injected)
                || (self.aux_wants_irq() && !self.aux_irq_injected)
                || (self.uart_wants_irq() && !self.uart_irq_injected)
                || self.net_irq_pending
                || self.virtio_irq_pending
                || self.p9_irq_pending
                || self.tablet.irq_pending
                || self.sound.irq_pending
        }

        fn irq_unmasked(&self, line: u8) -> bool {
            self.pic[0] & (1 << line) == 0
        }

        fn kbd_push(&mut self, byte: u8) {
            self.out_push(byte as u16);
        }

        fn aux_push(&mut self, byte: u8) {
            self.out_push(byte as u16 | 0x100);
        }

        fn out_push(&mut self, entry: u16) {
            if self.kbd_out_len < KBD_QUEUE_SIZE {
                self.kbd_out[self.kbd_out_len] = entry;
                self.kbd_out_len += 1;
            }
        }

        fn drop_pending_aux(&mut self) {
            let mut kept = 0;
            for index in 0..self.kbd_out_len {
                let entry = self.kbd_out[index];
                if entry & 0x100 == 0 {
                    self.kbd_out[kept] = entry;
                    kept += 1;
                }
            }
            self.kbd_out_len = kept;
        }

        fn kbd_pop(&mut self) -> u8 {
            if self.kbd_out_len == 0 {
                return 0;
            }
            let entry = self.kbd_out[0];
            self.kbd_out.copy_within(1..self.kbd_out_len, 0);
            self.kbd_out_len -= 1;
            entry as u8
        }

        /// Status register: bit0 output buffer full, bit2 system flag, bit5
        /// set while the byte waiting came from the auxiliary port.
        fn i8042_status(&self) -> u32 {
            let aux = self.kbd_out_len > 0 && self.kbd_out[0] & 0x100 != 0;
            0x04 | (self.kbd_out_len > 0) as u32 | ((aux as u32) << 5)
        }

        fn kbd_wants_irq(&self) -> bool {
            self.kbd_out_len > 0
                && self.kbd_out[0] & 0x100 == 0
                && self.i8042_cfg & 1 != 0
                && self.irq_unmasked(KBD_IRQ_LINE)
        }

        fn aux_wants_irq(&self) -> bool {
            self.kbd_out_len > 0
                && self.kbd_out[0] & 0x100 != 0
                && self.i8042_cfg & 2 != 0
                && self.pic[1] & (1 << (AUX_IRQ_LINE - 8)) == 0
        }

        /// A host key event (translated set-1 scancode) for the guest's
        /// AT keyboard; ignored until the guest driver has enabled scanning.
        fn kbd_feed(&mut self, code: u8) {
            if self.kbd_scanning && self.i8042_cfg & 0x10 == 0 {
                self.kbd_push(code);
            }
        }

        /// Queues PS/2 mouse packets for a host pointer event: `dx`/`dy` in
        /// screen orientation (y grows downward), `buttons` bit0 left, bit1
        /// right, bit2 middle. Large motions are split into several packets
        /// (each axis is one signed byte); dropped if the guest hasn't
        /// enabled data reporting or the output buffer is full.
        fn mouse_feed(&mut self, dx: i32, dy: i32, buttons: u8, wheel: i32) {
            if !self.mouse_reporting || self.i8042_cfg & 0x20 != 0 {
                self.mouse_event_len = 0;
                return;
            }
            let event = MouseEvent {
                dx,
                dy,
                buttons,
                wheel,
            };
            if self.mouse_event_len == MOUSE_EVENTS {
                // Backlog full: fold into the newest event (motion adds up,
                // the latest button state wins).
                let last = &mut self.mouse_events[MOUSE_EVENTS - 1];
                last.dx += dx;
                last.dy += dy;
                last.wheel += wheel;
                last.buttons = buttons;
            } else {
                self.mouse_events[self.mouse_event_len] = event;
                self.mouse_event_len += 1;
            }
            self.mouse_flush();
        }

        /// Emits packets for the oldest waiting events while the controller's
        /// output buffer has room (with headroom kept for command ACKs).
        fn mouse_flush(&mut self) {
            let packet_len = if self.mouse_id == 3 { 4 } else { 3 };
            while self.mouse_event_len > 0 {
                if self.kbd_out_len + packet_len > KBD_QUEUE_SIZE - 16 {
                    return;
                }
                let event = &mut self.mouse_events[0];
                let step_x = event.dx.clamp(-255, 255);
                let step_y = (-event.dy).clamp(-255, 255); // PS/2 y grows upward
                event.dx -= step_x;
                event.dy += step_y;
                let flags = 0x08
                    | (event.buttons & 7)
                    | (((step_x < 0) as u8) << 4)
                    | (((step_y < 0) as u8) << 5);
                let wheel = core::mem::take(&mut event.wheel);
                let finished = event.dx == 0 && event.dy == 0;
                self.mouse_packets += 1;
                self.aux_push(flags);
                self.aux_push(step_x as u8);
                self.aux_push(step_y as u8);
                if packet_len == 4 {
                    // IntelliMouse wheel byte (signed; positive = scroll down).
                    self.aux_push(wheel.clamp(-8, 7) as i8 as u8);
                }
                if finished {
                    self.mouse_events.copy_within(1..self.mouse_event_len, 0);
                    self.mouse_event_len -= 1;
                }
            }
        }

        fn i8042_command(&mut self, command: u8) {
            match command {
                0x20 => self.kbd_push(self.i8042_cfg),
                0x60 | 0xd1 | 0xd3 | 0xd4 => self.i8042_cmd = command,
                0xaa => self.kbd_push(0x55),
                0xab => self.kbd_push(0x00),
                // Auxiliary interface test: pass.
                0xa9 => self.kbd_push(0x00),
                0xa7 => self.i8042_cfg |= 0x20,
                0xa8 => self.i8042_cfg &= !0x20,
                0xad => self.i8042_cfg |= 0x10,
                0xae => self.i8042_cfg &= !0x10,
                0xc0 => self.kbd_push(0x00),
                _ => {}
            }
        }

        fn i8042_data(&mut self, value: u8) {
            match core::mem::take(&mut self.i8042_cmd) {
                0x60 => self.i8042_cfg = value,
                // Output-port write: A20 etc, nothing to model.
                0xd1 => {}
                // Aux loopback: the byte comes straight back as aux data.
                0xd3 => self.aux_push(value),
                0xd4 => self.mouse_device_write(value),
                _ => self.kbd_device_write(value),
            }
        }

        /// The AT keyboard behind port 0x60: just enough of its command set
        /// (reset, identify, LEDs, scancode set, typematic, enable/disable
        /// scanning) for Linux's atkbd driver to bind and enable it.
        fn kbd_device_write(&mut self, value: u8) {
            match core::mem::take(&mut self.kbd_dev_arg) {
                0xf0 => {
                    self.kbd_push(0xfa);
                    if value == 0 {
                        self.kbd_push(0x02);
                    }
                    return;
                }
                0xed | 0xf3 => {
                    self.kbd_push(0xfa);
                    return;
                }
                _ => {}
            }
            match value {
                0xff => {
                    self.kbd_push(0xfa);
                    self.kbd_push(0xaa);
                }
                0xf2 => {
                    self.kbd_push(0xfa);
                    self.kbd_push(0xab);
                    self.kbd_push(0x83);
                }
                0xf4 => {
                    self.kbd_scanning = true;
                    self.kbd_push(0xfa);
                }
                0xf5 => {
                    self.kbd_scanning = false;
                    self.kbd_push(0xfa);
                }
                0xee => self.kbd_push(0xee),
                0xed | 0xf0 | 0xf3 => {
                    self.kbd_dev_arg = value;
                    self.kbd_push(0xfa);
                }
                _ => self.kbd_push(0xfa),
            }
        }

        /// A plain 3-byte PS/2 mouse behind the auxiliary port (reset,
        /// identify, status request, sample rate/resolution, enable
        /// reporting) - enough for Linux's psmouse to bind as a generic
        /// PS/2 mouse. Answers go to the output buffer tagged as aux data.
        fn mouse_device_write(&mut self, value: u8) {
            // A command supersedes any motion data still waiting to be read;
            // left in place it would bury (or, with a full buffer, drop) the
            // reply the driver is waiting for.
            self.drop_pending_aux();
            let pending = core::mem::take(&mut self.mouse_arg);
            if pending != 0 {
                if pending == 0xf3 {
                    // Sample-rate argument: 200, 100, 80 in a row is the
                    // IntelliMouse handshake that turns the wheel on.
                    self.mouse_rates = [self.mouse_rates[1], self.mouse_rates[2], value];
                    if self.mouse_rates == [200, 100, 80] {
                        self.mouse_id = 3;
                    }
                }
                self.aux_push(0xfa); // argument byte of 0xe8 / 0xf3
                return;
            }
            match value {
                0xff => {
                    self.mouse_reporting = false;
                    self.mouse_id = 0;
                    self.mouse_rates = [0; 3];
                    self.aux_push(0xfa);
                    self.aux_push(0xaa);
                    self.aux_push(0x00);
                }
                0xf2 => {
                    self.aux_push(0xfa);
                    self.aux_push(self.mouse_id);
                }
                0xe9 => {
                    self.aux_push(0xfa);
                    self.aux_push((self.mouse_reporting as u8) << 5);
                    self.aux_push(0x02);
                    self.aux_push(0x64);
                }
                0xf4 => {
                    self.mouse_reporting = true;
                    self.mouse_epoch = self.mouse_epoch.wrapping_add(1);
                    self.aux_push(0xfa);
                }
                0xf5 => {
                    self.mouse_reporting = false;
                    self.aux_push(0xfa);
                }
                0xe8 | 0xf3 => {
                    self.mouse_arg = value;
                    self.aux_push(0xfa);
                }
                _ => self.aux_push(0xfa),
            }
        }
        fn uart_wants_irq(&self) -> bool {
            self.irq_unmasked(UART_IRQ_LINE)
                && ((self.uart_ier & 1 != 0 && self.uart_rx_len > 0)
                    || (self.uart_ier & 2 != 0 && self.uart_thre_pending))
        }

        fn uart_pop_rx(&mut self) -> u8 {
            if self.uart_rx_len == 0 {
                return 0;
            }
            let byte = self.uart_rx[0];
            self.uart_rx.copy_within(1..self.uart_rx_len, 0);
            self.uart_rx_len -= 1;
            byte
        }

        fn uart_push_rx(&mut self, byte: u8) {
            if self.uart_rx_len < UART_RX_SIZE {
                self.uart_rx[self.uart_rx_len] = byte;
                self.uart_rx_len += 1;
            }
        }

        /// Forwards the host PS/2 keyboard into the guest's serial console:
        /// the guest has no keyboard controller of its own, but its console
        /// is ttyS0, so typed characters arrive as UART receive data. Polled
        /// at most once per timer period so the port reads don't tax every
        /// VM exit.
        fn poll_keyboard(&mut self) {
            let now = rdtsc();
            if now.wrapping_sub(self.last_kbd_tsc) < TICK_TSC {
                return;
            }
            self.last_kbd_tsc = now;
            crate::keyboard::handle_interrupt();
            while let Some(code) = crate::keyboard::pop_scancode() {
                if code == 0xe0 {
                    self.kbd_extended = true;
                    continue;
                }
                let extended = core::mem::take(&mut self.kbd_extended);
                let released = code & 0x80 != 0;
                let make = code & 0x7f;
                match make {
                    0x2a | 0x36 if !extended => self.kbd_shift = !released,
                    0x1d => self.kbd_ctrl = !released,
                    _ if released || extended => {}
                    0x1c => self.uart_push_rx(b'\r'),
                    0x0e => self.uart_push_rx(0x7f),
                    0x0f => self.uart_push_rx(b'\t'),
                    0x01 => self.uart_push_rx(0x1b),
                    0x39 => self.uart_push_rx(b' '),
                    _ => {
                        if let Some(character) =
                            crate::shell::scancode_character(make, self.kbd_shift, false)
                        {
                            let byte = if self.kbd_ctrl && character.is_ascii_alphabetic() {
                                character.to_ascii_lowercase() & 0x1f
                            } else {
                                character
                            };
                            self.uart_push_rx(byte);
                        }
                    }
                }
            }
        }

        /// Period of the legacy timer tick. In SMP mode it follows what the
        /// guest programmed into the PIT (jiffies must agree with the APIC
        /// timer the guest calibrates against them); the single-CPU guest
        /// keeps its fixed fast tick.
        fn tick_period(&self) -> u64 {
            if !self.smp {
                return TICK_TSC;
            }
            let latch = if self.pit_latch == 0 {
                0x1_0000u64
            } else {
                self.pit_latch as u64
            };
            (latch * tsc_per_pit()).max(2 * TICK_TSC)
        }

        /// Whether the legacy timer tick should still run. The single-CPU guest
        /// always gets it; in SMP mode it stops when the guest shuts channel 0
        /// down (it verifies its APIC timer against PIT-driven jiffies first,
        /// so it must keep ticking until then).
        fn pit_ticking(&self) -> bool {
            !self.smp || matches!(self.pit_mode, 2 | 3 | 6 | 7)
        }

        fn inject_timer(&mut self) {
            self.ticks += 1;
            self.inject_irq(0);
        }

        /// Injects a legacy 8259-routed interrupt: `irq_line` is the offset
        /// from the master PIC's programmed base vector (ICW2), the same
        /// scheme `inject_timer` used implicitly for IRQ0 before this was
        /// generalized to also carry virtio-blk's completion IRQ.
        /// Runs `body` on the tablet with this machine as its guest memory
        /// (the tablet is moved out for the call, so both can be borrowed).
        fn with_tablet<R>(
            &mut self,
            body: impl FnOnce(&mut super::virtio::Tablet, &mut Self) -> R,
        ) -> R {
            let mut tablet = core::mem::replace(&mut self.tablet, super::virtio::Tablet::new(0));
            let result = body(&mut tablet, self);
            self.tablet = tablet;
            result
        }

        /// `with_tablet` for the sound card.
        fn with_sound<R>(
            &mut self,
            body: impl FnOnce(&mut super::snd::Sound, &mut Self) -> R,
        ) -> R {
            let mut sound = core::mem::replace(&mut self.sound, super::snd::Sound::new(0));
            let result = body(&mut sound, self);
            self.sound = sound;
            result
        }

        fn inject_irq(&mut self, irq_line: u8) {
            self.inject_vector(self.pic_base.wrapping_add(irq_line));
        }

        /// Delivers interrupt `vector` to the current vCPU at its next entry
        /// (EVENTINJ); it must be able to take it (`takes_interrupts`).
        fn inject_vector(&mut self, vector: u8) {
            // SAFETY: a field of this vCPU's own VMCB page.
            unsafe { write_u32(self.vmcb, 0x0a8, 1 << 31 | u32::from(vector)) };
        }

        fn handle_cpuid(&mut self) {
            self.cpuid_exits += 1;
            let leaf = self.vmcb_read(0x5f8) as u32;
            let subleaf = self.gpr[1] as u32;
            let host = __cpuid_count(leaf, subleaf);
            let [a, b, mut c, d] = super::linux_guest_cpuid(
                leaf,
                subleaf,
                [host.eax, host.ebx, host.ecx, host.edx],
                self.cur as u32,
                active_vcpus() as u32,
                CORE_ID_BITS,
                self.smp,
                (super::guest_tsc_hz() / 1000) as u32,
            );
            if leaf == 1 && super::linux_start_failing() {
                // Linux didn't come up the last time: the timer it always had.
                c &= !(1 << 24);
            }
            self.vmcb_write(0x5f8, a as u64);
            self.gpr[0] = b as u64;
            self.gpr[1] = c as u64;
            self.gpr[2] = d as u64;
            self.advance(2);
        }

        fn handle_msr(&mut self) {
            self.msr_exits += 1;
            let info1 = self.vmcb_read(0x078);
            let msr = self.gpr[1] as u32;
            let rax = self.vmcb_read(0x5f8);
            if self.smp && is_apic_msr(msr) {
                if info1 & 1 != 0 {
                    let value = (self.gpr[2] << 32) | (rax & 0xffff_ffff);
                    self.apic_msr_write(msr, value);
                } else {
                    let value = self.apic_msr_read(msr);
                    self.vmcb_write(0x5f8, value & 0xffff_ffff);
                    self.gpr[2] = value >> 32;
                }
                self.advance(2);
                return;
            }
            if info1 & 1 != 0 {
                let value = (self.gpr[2] << 32) | (rax & 0xffff_ffff);
                match msr {
                    MSR_KVM_SYSTEM_TIME => self.pvclock_enable(value),
                    MSR_KVM_WALL_CLOCK => self.wallclock_write(value),
                    // The vCPU's own value, loaded around each of its runs.
                    TSC_AUX_MSR => self.vcpus[self.cur].tsc_aux = value & 0xffff_ffff,
                    super::PAT_MSR => self.vcpus[self.cur].pat = value,
                    _ => {}
                }
            } else {
                let value = if msr == super::PAT_MSR {
                    self.vcpus[self.cur].pat
                } else {
                    0
                };
                self.vmcb_write(0x5f8, value & 0xffff_ffff);
                self.gpr[2] = value >> 32;
            }
            self.advance(2);
        }

        fn pvclock_enable(&mut self, value: u64) {
            if value & 1 == 0 {
                return;
            }
            let gpa = value & !0x3;
            if gpa.checked_add(32).is_none_or(|end| end > self.ram_bytes)
                || gpa % PAGE_2M + 32 > PAGE_2M
            {
                return;
            }
            let Some(base) = self.backing(gpa) else {
                return;
            };
            let (mul, shift) = super::pvclock_scale(super::guest_tsc_hz());
            // SAFETY: the guest's pvclock page, inside its RAM (checked above).
            unsafe {
                write_u32(base, 0, 0);
                write_u32(base, 4, 0);
                write_u64(base, 8, rdtsc());
                write_u64(base, 16, 0);
                write_u32(base, 24, mul);
                write_u8(base, 28, shift as u8);
                write_u8(base, 29, 1);
                write_u8(base, 30, 0);
                write_u8(base, 31, 0);
                write_u32(base, 0, 2);
            }
        }

        fn wallclock_write(&mut self, value: u64) {
            let gpa = value & !0x3;
            if gpa.checked_add(12).is_none_or(|end| end > self.ram_bytes)
                || gpa % PAGE_2M + 12 > PAGE_2M
            {
                return;
            }
            let Some(base) = self.backing(gpa) else {
                return;
            };
            unsafe {
                write_u32(base, 0, 0);
                // Wall-clock seconds at guest boot: the host's real time, or TLS
                // certificates/OCSP responses look "from the future".
                write_u32(base, 4, crate::rtc::unix_seconds() as u32);
                write_u32(base, 8, 0);
                write_u32(base, 0, 2);
            }
        }

        fn advance(&self, insn_len: u64) {
            let rip = self.vmcb_read(0x578);
            let n_rip = self.vmcb_read(0x0c8);
            let next = if n_rip > rip { n_rip } else { rip + insn_len };
            self.vmcb_write(0x578, next);
        }

        fn map_fault(&mut self, gpa: u64) -> bool {
            if gpa < self.ram_bytes {
                // Backed now (or by another vCPU meanwhile); with nothing
                // free to back it yet, the guest faults again and retries.
                if self.backing(gpa).is_none() && !self.backing_failed {
                    self.backing_failed = true;
                    crate::serial::line("AEROS_VM_RAM backing=waiting");
                }
                return true;
            }
            if gpa >= GUEST_LIMIT || self.npf_maps > 4096 {
                return false;
            }
            let pdpt_index = (gpa >> 30) as usize % NPT_PDS;
            let pd_index = (gpa >> 21) & 0x1ff;
            let host = if gpa < self.ram_bytes {
                CHUNKS[(gpa / PAGE_2M) as usize].load(core::sync::atomic::Ordering::Acquire)
            } else {
                self.scratch
            };
            unsafe {
                write_u64(
                    self.npt_pd[pdpt_index],
                    pd_index * 8,
                    host | 0b111 | (1 << 7),
                );
            }
            self.npf_maps += 1;
            true
        }

        fn handle_io(&mut self) {
            let info1 = self.vmcb_read(0x078);
            let next_rip = self.vmcb_read(0x080);
            let is_in = info1 & 1 != 0;
            let port = ((info1 >> 16) & 0xffff) as u16;
            self.last_port = port;
            let size = if info1 & (1 << 4) != 0 {
                1
            } else if info1 & (1 << 5) != 0 {
                2
            } else {
                4
            };
            let rax = self.vmcb_read(0x5f8);
            if is_in {
                self.io_reads += 1;
                let value = self.pio_in(port, size);
                let mask = match size {
                    1 => 0xffu64,
                    2 => 0xffff,
                    _ => 0xffff_ffff,
                };
                self.vmcb_write(0x5f8, (rax & !mask) | (value as u64 & mask));
            } else {
                self.io_writes += 1;
                self.pio_out(port, rax as u32, size);
            }
            self.vmcb_write(0x578, next_rip);
        }

        /// Follows the guest's console for the name of the app that plays.
        fn watch_boot(&mut self, byte: u8) {
            if byte != 10 {
                if self.serial_line_len < self.serial_line.len() {
                    self.serial_line[self.serial_line_len] = byte;
                    self.serial_line_len += 1;
                }
                return;
            }
            let line = &self.serial_line[..self.serial_line_len];
            const AUDIO: &[u8] = b"AEROS_LINUX_AUDIO app=";
            if let Some(at) = line.windows(AUDIO.len()).position(|window| window == AUDIO) {
                // Guest text (rule 7): plain name characters only, capped.
                let name = line.get(at + AUDIO.len()..).unwrap_or(&[]);
                let mut app = ([0u8; 31], 0usize);
                for &byte in name.iter().take(31) {
                    if !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')) {
                        break;
                    }
                    app.0[app.1] = byte;
                    app.1 += 1;
                }
                *AUDIO_APP.lock() = app;
            }
            // The guest's word only ends a loading screen and saves a log.
            use core::sync::atomic::Ordering::Relaxed;
            if line.starts_with(b"AEROS_LINUX_LOADED") {
                LOADED.store(true, Relaxed);
            } else if let Some((failed, seconds)) = super::app_end_of(line) {
                APP_ENDED.store(true, Relaxed);
                if failed {
                    APP_FAILED.store(seconds + 1, Relaxed);
                }
            }
            self.serial_line_len = 0;
        }

        fn pio_out(&mut self, port: u16, value: u32, size: u8) {
            match port {
                0x3f8 | 0x3f9 if self.uart_lcr & 0x80 != 0 => {}
                0x3f8 => {
                    self.watch_boot(value as u8);
                    if self.serial_bytes < MAX_SERIAL {
                        #[cfg(feature = "screen-log")]
                        keep_console(&[value as u8]);
                        crate::serial::byte(value as u8);
                        self.serial_bytes += 1;
                    }
                    if self.uart_ier & 2 != 0 {
                        self.uart_thre_pending = true;
                    }
                }
                0x3f9 => {
                    let newly_enabled = value & 2 != 0 && self.uart_ier & 2 == 0;
                    self.uart_ier = value as u8 & 0x0f;
                    if newly_enabled {
                        self.uart_thre_pending = true;
                    }
                    self.uart_irq_injected = false;
                }
                0x3fb => self.uart_lcr = value as u8,
                0x20 if value & 0x10 != 0 => self.pic_icw = 1,
                0x20 if value & 0x20 != 0 && self.tick_pending => {
                    self.tick_pending = false;
                    self.last_tick_tsc = rdtsc();
                }
                0x20 | 0xa0 => {}
                0x21 => match self.pic_icw {
                    1 => {
                        self.pic_base = (value as u8) & 0xf8;
                        self.pic_icw = 2;
                    }
                    2 => self.pic_icw = 3,
                    3 => self.pic_icw = 0,
                    _ => self.pic[0] = value as u8,
                },
                0xa1 => self.pic[1] = value as u8,
                0x40 | 0x42 => {
                    if self.pit_wr_hi {
                        self.pit_latch = (self.pit_latch & 0x00ff) | ((value as u16) << 8);
                        self.pit_start = rdtsc();
                        self.pit_rd_hi = false;
                    } else {
                        self.pit_latch = (self.pit_latch & 0xff00) | (value as u16 & 0xff);
                    }
                    self.pit_wr_hi = !self.pit_wr_hi;
                }
                0x43 => {
                    let access = (value >> 4) & 3;
                    if access == 0 {
                        self.pit_rd_hi = false;
                    } else {
                        if value >> 6 == 0 {
                            self.pit_mode = ((value >> 1) & 7) as u8;
                        }
                        self.pit_wr_hi = false;
                        if self.pit_latch == 0 {
                            self.pit_latch = 0xffff;
                        }
                    }
                }
                0x61 => self.port61 = value as u8,
                0x64 if value & 0xfe == 0xfe => self.reset = true,
                0x64 => self.i8042_command(value as u8),
                0x60 => self.i8042_data(value as u8),
                0x70 => self.cmos_index = value as u8 & 0x7f,
                0x71 => {}
                0xcf9 if value & 0x04 != 0 => self.reset = true,
                0x80 | 0xed | 0xeb => {}
                0xcf8 => self.pci_addr = value,
                0xcfc..=0xcff => self.pci_cfg_write(port, value, size),
                p if self.virtio_port_in_range(p) => {
                    self.virtio_reg_write(p as u32 - self.virtio_io_base(), value, size)
                }
                p if self.net_port_in_range(p) => {
                    self.net_reg_write(p as u32 - self.net_io_base(), value, size)
                }
                p if self.tablet.owns_port(p) => {
                    self.with_tablet(|tablet, memory| tablet.io_write(p, value, size, memory));
                }
                p if self.sound.owns_port(p) => {
                    self.with_sound(|sound, memory| sound.io_write(p, value, size, memory));
                }
                p if self.p9_port_in_range(p) => {
                    for i in 0..size as u16 {
                        self.p9_reg_write_byte(
                            p - self.p9_io_base() as u16 + i,
                            (value >> (8 * i)) as u8,
                        );
                    }
                }
                _ => {}
            }
        }

        fn pio_in(&mut self, port: u16, size: u8) -> u32 {
            match port {
                // Linux's own probe for which PCI config mechanism is
                // present (`pci_check_type1`) writes 0x8000_0000 here and
                // requires reading the same value back before it will even
                // attempt to scan a bus - without this the whole PCI
                // subsystem disables itself before device enumeration ever
                // starts.
                0xcf8 => self.pci_addr,
                p if self.tablet.owns_port(p) => self.tablet.io_read(p, size),
                p if self.sound.owns_port(p) => self.sound.io_read(p, size),
                0x3f8 | 0x3f9 if self.uart_lcr & 0x80 != 0 => 0,
                0x3f8 => self.uart_pop_rx() as u32,
                0x3f9 => self.uart_ier as u32,
                0x3fa => {
                    // Reading IIR is what acknowledges a THRE interrupt; an
                    // RX interrupt stays asserted until the byte is read.
                    self.uart_irq_injected = false;
                    if self.uart_ier & 1 != 0 && self.uart_rx_len > 0 {
                        0x04
                    } else if self.uart_ier & 2 != 0 && self.uart_thre_pending {
                        self.uart_thre_pending = false;
                        0x02
                    } else {
                        0x01
                    }
                }
                0x3fb => self.uart_lcr as u32,
                0x3fc => 0x03,
                0x3fd => 0x60 | (self.uart_rx_len > 0) as u32,
                0x3fe => 0xb0,
                0x3ff => 0,
                0x21 => self.pic[0] as u32,
                0xa1 => self.pic[1] as u32,
                0x40 | 0x42 => {
                    let counter = self.pit_counter();
                    let hi = self.pit_rd_hi;
                    self.pit_rd_hi = !hi;
                    if hi {
                        (counter >> 8) as u32
                    } else {
                        (counter & 0xff) as u32
                    }
                }
                0x61 => {
                    let mut value = (self.port61 as u32) & 0x0f;
                    value |= (rdtsc() >> 13) as u32 & 0x10;
                    if self.pit_expired() {
                        value |= 0x20;
                    }
                    value
                }
                // i8042 status: bit0 output buffer full, bit2 system flag.
                0x64 => self.i8042_status(),
                0x60 => {
                    self.kbd_irq_injected = false;
                    self.aux_irq_injected = false;
                    self.kbd_pop() as u32
                }
                0x71 => self.cmos_read(),
                0xcfc..=0xcff => self.pci_cfg_read(port, size),
                p if self.virtio_port_in_range(p) => {
                    self.virtio_reg_read(p as u32 - self.virtio_io_base(), size)
                }
                p if self.net_port_in_range(p) => {
                    self.net_reg_read(p as u32 - self.net_io_base(), size)
                }
                p if self.p9_port_in_range(p) => {
                    let mut result = 0u32;
                    for i in 0..size as u16 {
                        result |= (self.p9_reg_read_byte(p - self.p9_io_base() as u16 + i) as u32)
                            << (8 * i);
                    }
                    result
                }
                0x92 => 0x02,
                _ => 0xff,
            }
        }

        /// The one PCI function this hypervisor exposes to the guest: a
        /// legacy (pre-1.0) virtio-blk device at 00:01.0, I/O-mapped so it
        /// reuses the EXIT_IOIO trap above instead of needing a real MMIO/
        /// NPT-backed device model. `bar0_raw` mirrors real BAR hardware:
        /// masking whatever was last written by the region size naturally
        /// reproduces both normal operation and the standard size-probe
        /// protocol (writing all-1s and reading back the size mask), with
        /// no separate "probing" state needed.
        fn effective_bar0(&self) -> u32 {
            (self.bar0_raw & !(VIRTIO_IO_SIZE - 1)) | 1
        }

        fn virtio_io_base(&self) -> u32 {
            self.effective_bar0() & !1
        }

        fn virtio_port_in_range(&self, port: u16) -> bool {
            super::port_in_window(port, self.virtio_io_base(), VIRTIO_IO_SIZE)
        }

        /// `None` when CONFIG_ADDRESS targets nothing this hypervisor
        /// models, else `(function, register)` - function 0 is a stub
        /// PCI-to-host bridge at 00:00.0 (present purely so older-style PCI
        /// sanity checks that scan bus 0 for a bridge/VGA class code before
        /// trusting Type-1 config access find one), function 1 is the real
        /// virtio-blk device at 00:01.0.
        fn pci_cfg_target(&self) -> Option<(u8, u16)> {
            if self.pci_addr & 0x8000_0000 == 0 {
                return None;
            }
            let bus = (self.pci_addr >> 16) & 0xff;
            let device = (self.pci_addr >> 11) & 0x1f;
            let function = (self.pci_addr >> 8) & 0x7;
            if bus != 0 || function != 0 || device > 6 {
                return None;
            }
            Some((device as u8, (self.pci_addr & 0xfc) as u16))
        }

        fn pci_cfg_write(&mut self, port: u16, value: u32, size: u8) {
            let Some((device, reg)) = self.pci_cfg_target() else {
                return;
            };
            if device == 0 {
                return; // the host-bridge stub is entirely read-only
            }
            let lane = port - 0xcfc;
            for i in 0..size as u16 {
                let byte = (value >> (8 * i)) as u8;
                match device {
                    1 => self.pci_cfg_write_byte(reg + lane + i, byte),
                    2 => self.net_pci_write_byte(reg + lane + i, byte),
                    3 => self.p9_pci_write_byte(reg + lane + i, byte),
                    4 => self.tablet.pci_write_byte(reg + lane + i, byte),
                    6 => {}
                    _ => self.sound.pci_write_byte(reg + lane + i, byte),
                }
            }
        }

        fn pci_cfg_read(&mut self, port: u16, size: u8) -> u32 {
            let Some((device, reg)) = self.pci_cfg_target() else {
                return 0xffff_ffff;
            };
            let lane = port - 0xcfc;
            let mut result = 0u32;
            for i in 0..size as u16 {
                let byte = match device {
                    0 => Self::host_bridge_read_byte(reg + lane + i),
                    1 => self.pci_cfg_read_byte(reg + lane + i),
                    2 => self.net_pci_read_byte(reg + lane + i),
                    3 => self.p9_pci_read_byte(reg + lane + i),
                    4 => self.tablet.pci_read_byte(reg + lane + i),
                    #[cfg(feature = "linux-drivers")]
                    6 => gpu_pci_read_byte(reg + lane + i),
                    #[cfg(not(feature = "linux-drivers"))]
                    6 => 0xff,
                    _ => self.sound.pci_read_byte(reg + lane + i),
                };
                result |= (byte as u32) << (8 * i);
            }
            result
        }

        /// Class 0x0600 (bridge/host) at revision 0, no BARs, no capabilities.
        fn host_bridge_read_byte(offset: u16) -> u8 {
            match offset {
                0 => 0x86,
                1 => 0x80, // vendor id 0x8086
                10 => 0x00,
                11 => 0x06, // class = bridge, subclass = host
                14 => 0x00, // header type: single-function
                _ => 0,
            }
        }

        /// Type-0 PCI config header for vendor 0x1af4 (virtio), device
        /// 0x1001 (legacy convention for "block"); Linux's legacy
        /// virtio-pci driver actually keys the device type off the
        /// Subsystem ID (offset 0x2e), set to 2 = VIRTIO_ID_BLOCK below.
        fn pci_cfg_read_byte(&self, offset: u16) -> u8 {
            match offset {
                0 => 0xf4,
                1 => 0x1a,
                2 => 0x01,
                3 => 0x10,
                4 => self.pci_command as u8,
                5 => (self.pci_command >> 8) as u8,
                10 => 0x80, // subclass: other mass storage controller
                11 => 0x01, // class: mass storage controller
                16..=19 => (self.effective_bar0() >> (8 * (offset - 16))) as u8,
                44 => 0xf4,
                45 => 0x1a,
                46 => 0x02, // subsystem id = VIRTIO_ID_BLOCK
                60 => VIRTIO_IRQ_LINE,
                61 => 0x01, // interrupt pin = INTA#
                _ => 0,
            }
        }

        fn pci_cfg_write_byte(&mut self, offset: u16, value: u8) {
            match offset {
                4 => self.pci_command = (self.pci_command & 0xff00) | value as u16,
                5 => self.pci_command = (self.pci_command & 0x00ff) | ((value as u16) << 8),
                16 => self.bar0_raw = (self.bar0_raw & 0xffff_ff00) | value as u32,
                17 => self.bar0_raw = (self.bar0_raw & 0xffff_00ff) | ((value as u32) << 8),
                18 => self.bar0_raw = (self.bar0_raw & 0xff00_ffff) | ((value as u32) << 16),
                19 => self.bar0_raw = (self.bar0_raw & 0x00ff_ffff) | ((value as u32) << 24),
                _ => {}
            }
        }

        fn virtio_reg_write(&mut self, offset: u32, value: u32, size: u8) {
            let offset = offset as u16;
            for i in 0..size as u16 {
                self.virtio_reg_write_byte(offset + i, (value >> (8 * i)) as u8);
            }
        }

        fn virtio_reg_read(&mut self, offset: u32, size: u8) -> u32 {
            let offset = offset as u16;
            let mut result = 0u32;
            for i in 0..size as u16 {
                result |= (self.virtio_reg_read_byte(offset + i) as u32) << (8 * i);
            }
            result
        }

        /// Legacy virtio-pci register layout (no MSI-X capability, so the
        /// device-specific config starts right at offset 20): features,
        /// queue address/size/select/notify, status, ISR, then the
        /// virtio_blk_config capacity field. Host feature bits are all
        /// zero - the guest driver runs entirely on legacy defaults (one
        /// queue, no indirect descriptors, no optional config fields).
        fn virtio_reg_read_byte(&mut self, offset: u16) -> u8 {
            match offset {
                0..=3 => 0,
                4..=7 => (self.virtio_guest_features >> (8 * (offset - 4))) as u8,
                8..=11 => (self.virtio_queue_pfn >> (8 * (offset - 8))) as u8,
                12 => VIRTIO_QUEUE_SIZE as u8,
                13 => (VIRTIO_QUEUE_SIZE >> 8) as u8,
                14 => self.virtio_queue_select as u8,
                15 => (self.virtio_queue_select >> 8) as u8,
                18 => self.virtio_status,
                19 => {
                    let isr = self.virtio_isr;
                    self.virtio_isr = 0;
                    isr
                }
                20..=27 => {
                    let sectors = self.rootfs_bytes / 512;
                    (sectors >> (8 * (offset - 20))) as u8
                }
                _ => 0,
            }
        }

        fn virtio_reg_write_byte(&mut self, offset: u16, value: u8) {
            match offset {
                4 => {
                    self.virtio_guest_features =
                        (self.virtio_guest_features & 0xffff_ff00) | value as u32
                }
                5 => {
                    self.virtio_guest_features =
                        (self.virtio_guest_features & 0xffff_00ff) | ((value as u32) << 8)
                }
                6 => {
                    self.virtio_guest_features =
                        (self.virtio_guest_features & 0xff00_ffff) | ((value as u32) << 16)
                }
                7 => {
                    self.virtio_guest_features =
                        (self.virtio_guest_features & 0x00ff_ffff) | ((value as u32) << 24)
                }
                8 => self.virtio_queue_pfn = (self.virtio_queue_pfn & 0xffff_ff00) | value as u32,
                9 => {
                    self.virtio_queue_pfn =
                        (self.virtio_queue_pfn & 0xffff_00ff) | ((value as u32) << 8)
                }
                10 => {
                    self.virtio_queue_pfn =
                        (self.virtio_queue_pfn & 0xff00_ffff) | ((value as u32) << 16)
                }
                11 => {
                    self.virtio_queue_pfn =
                        (self.virtio_queue_pfn & 0x00ff_ffff) | ((value as u32) << 24)
                }
                14 => self.virtio_queue_select = (self.virtio_queue_select & 0xff00) | value as u16,
                15 => {
                    self.virtio_queue_select =
                        (self.virtio_queue_select & 0x00ff) | ((value as u16) << 8)
                }
                16 | 17 => self.virtio_process_queue(),
                18 => {
                    self.virtio_status = value;
                    if value == 0 {
                        self.virtio_queue_pfn = 0;
                        self.virtio_guest_features = 0;
                        self.virtio_isr = 0;
                        self.blk_drain();
                        self.virtio_last_avail = 0;
                        self.virtio_used_idx = 0;
                        self.virtio_irq_pending = false;
                    }
                }
                _ => {}
            }
        }

        fn net_io_base(&self) -> u32 {
            self.net_bar_raw & !(VIRTIO_IO_SIZE - 1) & !1
        }

        fn net_port_in_range(&self, port: u16) -> bool {
            super::port_in_window(port, self.net_io_base(), VIRTIO_IO_SIZE)
        }

        /// PCI header for the virtio-net function: vendor 0x1af4, legacy
        /// device 0x1000, subsystem id 1 (= VIRTIO_ID_NET), class network.
        fn net_pci_read_byte(&self, offset: u16) -> u8 {
            match offset {
                0 => 0xf4,
                1 => 0x1a,
                2 => 0x00,
                3 => 0x10,
                4 => self.net_pci_command as u8,
                5 => (self.net_pci_command >> 8) as u8,
                10 => 0x00, // subclass: ethernet
                11 => 0x02, // class: network controller
                16..=19 => {
                    (((self.net_bar_raw & !(VIRTIO_IO_SIZE - 1)) | 1) >> (8 * (offset - 16))) as u8
                }
                44 => 0xf4,
                45 => 0x1a,
                46 => 0x01, // subsystem id = VIRTIO_ID_NET
                60 => NET_IRQ_LINE,
                61 => 0x01,
                _ => 0,
            }
        }

        fn net_pci_write_byte(&mut self, offset: u16, value: u8) {
            match offset {
                4 => self.net_pci_command = (self.net_pci_command & 0xff00) | value as u16,
                5 => self.net_pci_command = (self.net_pci_command & 0x00ff) | ((value as u16) << 8),
                16..=19 => {
                    let shift = 8 * (offset - 16) as u32;
                    self.net_bar_raw =
                        (self.net_bar_raw & !(0xff << shift)) | ((value as u32) << shift);
                }
                _ => {}
            }
        }

        fn net_reg_write(&mut self, offset: u32, value: u32, size: u8) {
            for i in 0..size as u16 {
                self.net_reg_write_byte(offset as u16 + i, (value >> (8 * i)) as u8);
            }
        }

        fn net_reg_read(&mut self, offset: u32, size: u8) -> u32 {
            let mut result = 0u32;
            for i in 0..size as u16 {
                result |= (self.net_reg_read_byte(offset as u16 + i) as u32) << (8 * i);
            }
            result
        }

        fn net_reg_read_byte(&mut self, offset: u16) -> u8 {
            let queue = self.net_queue_select as usize;
            match offset {
                0..=3 => (NET_HOST_FEATURES >> (8 * offset)) as u8,
                4..=7 => (self.net_features >> (8 * (offset - 4))) as u8,
                8..=11 => {
                    let pfn = self.net_queue_pfn.get(queue).copied().unwrap_or(0);
                    (pfn >> (8 * (offset - 8))) as u8
                }
                12 if queue < 2 => NET_QUEUE_SIZE as u8,
                13 if queue < 2 => (NET_QUEUE_SIZE >> 8) as u8,
                14 => self.net_queue_select as u8,
                15 => (self.net_queue_select >> 8) as u8,
                18 => self.net_status,
                19 => {
                    let isr = self.net_isr;
                    self.net_isr = 0;
                    isr
                }
                20..=25 => self.net_mac[(offset - 20) as usize],
                26 => 1, // virtio_net_config.status: VIRTIO_NET_S_LINK_UP
                _ => 0,
            }
        }

        fn net_reg_write_byte(&mut self, offset: u16, value: u8) {
            let queue = self.net_queue_select as usize;
            match offset {
                4..=7 => {
                    let shift = 8 * (offset - 4) as u32;
                    self.net_features =
                        (self.net_features & !(0xff << shift)) | ((value as u32) << shift);
                }
                8..=11 if queue < 2 => {
                    let shift = 8 * (offset - 8) as u32;
                    self.net_queue_pfn[queue] =
                        (self.net_queue_pfn[queue] & !(0xff << shift)) | ((value as u32) << shift);
                }
                14 => self.net_queue_select = (self.net_queue_select & 0xff00) | value as u16,
                15 => {
                    self.net_queue_select = (self.net_queue_select & 0x00ff) | ((value as u16) << 8)
                }
                16 => match value {
                    0 => self.net_poll_rx(),
                    1 => self.net_process_tx(),
                    _ => {}
                },
                18 => {
                    self.net_status = value;
                    if value == 0 {
                        self.net_features = 0;
                        self.net_queue_pfn = [0; 2];
                        self.net_last_avail = [0; 2];
                        self.net_used_idx = [0; 2];
                        self.net_isr = 0;
                        self.net_irq_pending = false;
                    }
                }
                _ => {}
            }
        }

        fn p9_io_base(&self) -> u32 {
            self.p9_bar_raw & !(VIRTIO_IO_SIZE - 1) & !1
        }

        fn p9_port_in_range(&self, port: u16) -> bool {
            super::port_in_window(port, self.p9_io_base(), VIRTIO_IO_SIZE)
        }

        /// Vendor 0x1af4, legacy device 0x1009, subsystem 9 (VIRTIO_ID_9P).
        fn p9_pci_read_byte(&self, offset: u16) -> u8 {
            match offset {
                0 => 0xf4,
                1 => 0x1a,
                2 => 0x09,
                3 => 0x10,
                4 => self.p9_pci_command as u8,
                5 => (self.p9_pci_command >> 8) as u8,
                10 => 0x80,
                11 => 0x01,
                16..=19 => {
                    (((self.p9_bar_raw & !(VIRTIO_IO_SIZE - 1)) | 1) >> (8 * (offset - 16))) as u8
                }
                44 => 0xf4,
                45 => 0x1a,
                46 => 0x09,
                60 => P9_IRQ_LINE,
                61 => 0x01,
                _ => 0,
            }
        }

        fn p9_pci_write_byte(&mut self, offset: u16, value: u8) {
            match offset {
                4 => self.p9_pci_command = (self.p9_pci_command & 0xff00) | value as u16,
                5 => self.p9_pci_command = (self.p9_pci_command & 0x00ff) | ((value as u16) << 8),
                16..=19 => {
                    let shift = 8 * (offset - 16) as u32;
                    self.p9_bar_raw =
                        (self.p9_bar_raw & !(0xff << shift)) | ((value as u32) << shift);
                }
                _ => {}
            }
        }

        fn p9_reg_read_byte(&mut self, offset: u16) -> u8 {
            match offset {
                0 => 1, // VIRTIO_9P_MOUNT_TAG
                4..=7 => (self.p9_features >> (8 * (offset - 4))) as u8,
                8..=11 if self.p9_queue_select == 0 => {
                    (self.p9_queue_pfn >> (8 * (offset - 8))) as u8
                }
                12 if self.p9_queue_select == 0 => P9_QUEUE_SIZE as u8,
                13 if self.p9_queue_select == 0 => (P9_QUEUE_SIZE >> 8) as u8,
                14 => self.p9_queue_select as u8,
                15 => (self.p9_queue_select >> 8) as u8,
                18 => self.p9_status,
                19 => core::mem::take(&mut self.p9_isr),
                20 => P9_TAG.len() as u8,
                21 => 0,
                offset if offset >= 22 => P9_TAG.get(offset as usize - 22).copied().unwrap_or(0),
                _ => 0,
            }
        }

        fn p9_reg_write_byte(&mut self, offset: u16, value: u8) {
            match offset {
                4..=7 => {
                    let shift = 8 * (offset - 4) as u32;
                    self.p9_features =
                        (self.p9_features & !(0xff << shift)) | ((value as u32) << shift);
                }
                8..=11 if self.p9_queue_select == 0 => {
                    let shift = 8 * (offset - 8) as u32;
                    self.p9_queue_pfn =
                        (self.p9_queue_pfn & !(0xff << shift)) | ((value as u32) << shift);
                }
                14 => self.p9_queue_select = (self.p9_queue_select & 0xff00) | value as u16,
                15 => {
                    self.p9_queue_select = (self.p9_queue_select & 0x00ff) | ((value as u16) << 8)
                }
                16 if value == 0 => self.p9_process(),
                18 => {
                    self.p9_status = value;
                    if value == 0 {
                        self.p9_features = 0;
                        self.p9_queue_pfn = 0;
                        self.p9_last_avail = 0;
                        self.p9_used_idx = 0;
                        self.p9_isr = 0;
                        self.p9_irq_pending = false;
                        crate::ninep::reset();
                    }
                }
                _ => {}
            }
        }

        /// Answers every posted 9p request: the chain's device-readable
        /// buffers hold the request, the reply goes into its writable ones.
        fn p9_process(&mut self) {
            if self.p9_queue_pfn == 0 {
                return;
            }
            let num = P9_QUEUE_SIZE as u64;
            let desc = (self.p9_queue_pfn as u64) << 12;
            let avail = desc + 16 * num;
            let used = align_up(avail + 2 * (3 + num), PAGE_SIZE);
            if used + 6 + 8 * num > self.ram_bytes {
                return;
            }
            let avail_idx = self.gread_u16(avail + 2);
            let mut request = alloc::vec::Vec::new();
            let mut reply = alloc::vec::Vec::new();
            let mut writable = alloc::vec::Vec::new();
            let mut served = 0u64;
            while self.p9_last_avail != avail_idx && served < num {
                let head = self
                    .gread_u16(avail + 4 + 2 * (self.p9_last_avail % P9_QUEUE_SIZE) as u64)
                    as u64;
                request.clear();
                writable.clear();
                let mut current = head;
                for _ in 0..num {
                    if current >= num {
                        break;
                    }
                    let entry = desc + 16 * current;
                    let (addr, len) = (self.gread_u64(entry), self.gread_u32(entry + 8));
                    let flags = self.gread_u16(entry + 12);
                    if flags & 2 != 0 {
                        writable.push((addr, len));
                    } else if request.len() + len as usize <= crate::ninep::MAX_MSIZE as usize + 64
                    {
                        let start = request.len();
                        request.resize(start + len as usize, 0);
                        self.read_guest(addr, &mut request[start..]);
                    }
                    if flags & 1 == 0 {
                        break;
                    }
                    current = self.gread_u16(entry + 14) as u64;
                }
                crate::ninep::serve(&request, &mut reply);
                let mut written = 0usize;
                for &(addr, len) in &writable {
                    let piece = (len as usize).min(reply.len() - written);
                    if piece == 0 {
                        break;
                    }
                    self.write_guest(addr, &reply[written..written + piece]);
                    written += piece;
                }
                let slot = (self.p9_used_idx % P9_QUEUE_SIZE) as u64;
                self.gwrite_u32(used + 4 + 8 * slot, head as u32);
                self.gwrite_u32(used + 8 + 8 * slot, written as u32);
                self.p9_used_idx = self.p9_used_idx.wrapping_add(1);
                self.gwrite_u16(used + 2, self.p9_used_idx);
                self.p9_last_avail = self.p9_last_avail.wrapping_add(1);
                served += 1;
            }
            if served > 0 {
                self.p9_isr |= 1;
                self.p9_irq_pending = true;
            }
        }

        fn write_guest(&mut self, gpa: u64, data: &[u8]) {
            if !self.in_ram(gpa, data.len() as u64) {
                return;
            }
            let mut done = 0usize;
            while done < data.len() {
                let at = gpa + done as u64;
                let piece = ((PAGE_2M - at % PAGE_2M) as usize).min(data.len() - done);
                let Some(host) = self.backing(at) else {
                    return;
                };
                unsafe {
                    core::ptr::copy_nonoverlapping(data.as_ptr().add(done), host as *mut u8, piece)
                };
                done += piece;
            }
        }

        /// (descriptor table, avail ring, used ring) guest addresses for
        /// net queue `queue`, once the driver has programmed it.
        fn net_ring(&self, queue: usize) -> Option<(u64, u64, u64)> {
            let pfn = *self.net_queue_pfn.get(queue)?;
            if pfn == 0 {
                return None;
            }
            let num = NET_QUEUE_SIZE as u64;
            let desc = (pfn as u64) << 12;
            let avail = desc + 16 * num;
            let used = align_up(avail + 2 * (3 + num), PAGE_SIZE);
            (used + 6 + 8 * num <= self.ram_bytes).then_some((desc, avail, used))
        }

        fn net_complete(&mut self, queue: usize, used: u64, head: u64, written: u32) {
            let slot = (self.net_used_idx[queue] % NET_QUEUE_SIZE) as u64;
            let elem = used + 4 + 8 * slot;
            self.gwrite_u32(elem, head as u32);
            self.gwrite_u32(elem + 4, written);
            self.net_used_idx[queue] = self.net_used_idx[queue].wrapping_add(1);
            self.gwrite_u16(used + 2, self.net_used_idx[queue]);
            self.net_last_avail[queue] = self.net_last_avail[queue].wrapping_add(1);
        }

        /// Guest -> wire: gathers each posted chain (10-byte virtio_net_hdr
        /// first, then the frame) and hands the frame to the host NIC.
        fn net_process_tx(&mut self) {
            let Some((desc, avail, used)) = self.net_ring(1) else {
                return;
            };
            let num = NET_QUEUE_SIZE as u64;
            let avail_idx = self.gread_u16(avail + 2);
            let mut processed = 0u64;
            while self.net_last_avail[1] != avail_idx && processed < num {
                processed += 1;
                let slot = (self.net_last_avail[1] % NET_QUEUE_SIZE) as u64;
                let head = self.gread_u16(avail + 4 + 2 * slot) as u64;
                let mut frame = [0u8; 1600];
                let mut len = 0usize;
                let mut skipped = 0usize;
                let mut cur = head;
                let mut guard = 0u64;
                loop {
                    guard += 1;
                    if guard > num + 4 || cur >= num {
                        break;
                    }
                    let entry = desc + 16 * cur;
                    let addr = self.gread_u64(entry);
                    let dlen = self.gread_u32(entry + 8) as u64;
                    let flags = self.gread_u16(entry + 12);
                    let next = self.gread_u16(entry + 14);
                    if addr.saturating_add(dlen) <= self.ram_bytes {
                        let mut offset = 0usize;
                        let mut remaining = dlen as usize;
                        if skipped < NET_HDR_LEN {
                            let skip = (NET_HDR_LEN - skipped).min(remaining);
                            skipped += skip;
                            offset = skip;
                            remaining -= skip;
                        }
                        let copy = remaining.min(frame.len() - len);
                        self.read_guest(
                            addr.wrapping_add(offset as u64),
                            &mut frame[len..len + copy],
                        );
                        len += copy;
                    }
                    if flags & 1 == 0 {
                        break;
                    }
                    cur = next as u64;
                }
                if len >= 14 && crate::nic::guest_transmit(&frame[..len]) {
                    self.net_tx_frames += 1;
                } else {
                    self.net_tx_dropped += 1;
                }
                self.net_complete(1, used, head, 0);
            }
            if processed > 0 {
                self.net_isr |= 1;
                self.raise_net_irq();
            }
        }

        /// Wire -> guest: while the guest has receive buffers posted, pulls
        /// frames the NIC has accepted and copies them (behind a zeroed
        /// virtio_net_hdr) into those buffers.
        fn raise_net_irq(&mut self) {
            if !self.net_irq_pending {
                super::net_timing_add(4, 1);
                self.net_irq_since = rdtsc();
            }
            self.net_irq_pending = true;
        }

        fn net_poll_rx(&mut self) {
            if self.net_status & 4 == 0 {
                return;
            }
            let Some((desc, avail, used)) = self.net_ring(0) else {
                return;
            };
            let num = NET_QUEUE_SIZE as u64;
            let mut delivered = false;
            super::net_timing_add(0, 1);
            for _ in 0..32 {
                if self.net_last_avail[0] == self.gread_u16(avail + 2) {
                    super::net_timing_add(3, 1);
                    break; // no receive buffer posted: leave the frame in the NIC
                }
                let mut frame = [0u8; 1600];
                let Some(len) = crate::nic::guest_try_receive(&mut frame) else {
                    break;
                };
                let slot = (self.net_last_avail[0] % NET_QUEUE_SIZE) as u64;
                let head = self.gread_u16(avail + 4 + 2 * slot) as u64;
                let total = NET_HDR_LEN + len;
                let mut written = 0usize;
                let mut cur = head;
                let mut guard = 0u64;
                loop {
                    guard += 1;
                    if guard > num + 4 || cur >= num || written >= total {
                        break;
                    }
                    let entry = desc + 16 * cur;
                    let addr = self.gread_u64(entry);
                    let dlen = self.gread_u32(entry + 8) as usize;
                    let flags = self.gread_u16(entry + 12);
                    let next = self.gread_u16(entry + 14);
                    let count = dlen.min(total - written);
                    if addr.saturating_add(count as u64) <= self.ram_bytes {
                        let mut at = 0usize;
                        if written < NET_HDR_LEN {
                            let zeros = (NET_HDR_LEN - written).min(count);
                            self.write_guest(addr, &[0u8; NET_HDR_LEN][..zeros]);
                            at = zeros;
                        }
                        if at < count {
                            let start = written + at - NET_HDR_LEN;
                            let end = start + (count - at);
                            if let Some(bytes) = frame.get(start..end) {
                                self.write_guest(addr.wrapping_add(at as u64), bytes);
                            }
                        }
                        written += count;
                    }
                    if flags & 1 == 0 {
                        break;
                    }
                    cur = next as u64;
                }
                self.net_complete(0, used, head, written as u32);
                self.net_rx_frames += 1;
                delivered = true;
            }
            if delivered {
                super::net_timing_add(1, 1);
                self.net_isr |= 1;
                self.raise_net_irq();
            }
        }

        /// Whether `size` bytes at guest address `gpa` are guest RAM. Every
        /// address here comes from the guest (ring and descriptor contents),
        /// so anything outside reads as zero and is never written.
        fn in_ram(&self, gpa: u64, size: u64) -> bool {
            gpa.checked_add(size)
                .is_some_and(|end| end <= self.ram_bytes)
        }

        /// The host address of guest RAM at `gpa`, backing its 2 MiB piece
        /// with zeroed memory first if the guest never touched it.
        fn backing(&self, gpa: u64) -> Option<u64> {
            use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
            if gpa >= self.ram_bytes {
                return None;
            }
            let index = (gpa / PAGE_2M) as usize;
            let mut host = CHUNKS[index].load(Acquire);
            if host == 0 {
                let pages = PAGE_2M / PAGE_SIZE;
                host = take_early().or_else(|| crate::memory::primary_allocate(pages, pages))?;
                // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
                unsafe { zero_region(host, PAGE_2M) };
                CHUNKS[index].store(host, Release);
                let resident = RESIDENT.fetch_add(PAGE_2M, Relaxed) + PAGE_2M;
                if resident.is_multiple_of(128 * MIB) {
                    crate::serial::format(format_args!(
                        "AEROS_VM_RAM resident_mib={}\n",
                        resident / MIB
                    ));
                }
                unsafe {
                    write_u64(
                        self.npt_pd[(gpa >> 30) as usize % NPT_PDS],
                        ((gpa >> 21) & 0x1ff) * 8,
                        host | 0b111 | (1 << 7),
                    );
                }
            }
            Some(host + gpa % PAGE_2M)
        }

        /// Like `backing`, but `None` for a piece the guest never touched
        /// (which reads as zeros).
        fn resident(&self, gpa: u64) -> Option<u64> {
            if gpa >= self.ram_bytes {
                return None;
            }
            match CHUNKS[(gpa / PAGE_2M) as usize].load(core::sync::atomic::Ordering::Acquire) {
                0 => None,
                host => Some(host + gpa % PAGE_2M),
            }
        }

        /// `len` bytes at `gpa` as host runs, one per 2 MiB piece crossed.
        fn backing_runs(&self, gpa: u64, len: u64) -> Option<[(u64, u32); BLK_PIECES]> {
            let mut runs = [(0u64, 0u32); BLK_PIECES];
            let mut count = 0;
            let mut done = 0u64;
            while done < len {
                let at = gpa.checked_add(done)?;
                let piece = (PAGE_2M - at % PAGE_2M).min(len - done);
                if count == BLK_PIECES {
                    return None;
                }
                runs[count] = (self.backing(at)?, piece as u32);
                count += 1;
                done += piece;
            }
            Some(runs)
        }

        fn read_guest(&self, gpa: u64, out: &mut [u8]) {
            // The address is the guest's: out of its memory reads as zeros
            // (checked first, so `gpa + done` below can't overflow).
            if !self.in_ram(gpa, out.len() as u64) {
                out.fill(0);
                return;
            }
            let mut done = 0usize;
            while done < out.len() {
                let at = gpa + done as u64;
                let piece = ((PAGE_2M - at % PAGE_2M) as usize).min(out.len() - done);
                match self.resident(at) {
                    // SAFETY: `host..+piece` lies inside one 2 MiB piece (`piece` stops at its end).
                    Some(host) => unsafe {
                        core::ptr::copy_nonoverlapping(
                            host as *const u8,
                            out.as_mut_ptr().add(done),
                            piece,
                        );
                    },
                    None => out[done..done + piece].fill(0),
                }
                done += piece;
            }
        }

        // The guest picks these addresses, unaligned ones included: one that
        // straddles two 2 MiB pieces must not run off the end of the first
        // piece's host memory, so every access goes through `read_guest` /
        // `write_guest`, which split at piece boundaries.
        fn gread_u16(&self, gpa: u64) -> u16 {
            let mut bytes = [0u8; 2];
            self.read_guest(gpa, &mut bytes);
            u16::from_le_bytes(bytes)
        }

        fn gread_u32(&self, gpa: u64) -> u32 {
            let mut bytes = [0u8; 4];
            self.read_guest(gpa, &mut bytes);
            u32::from_le_bytes(bytes)
        }

        fn gread_u64(&self, gpa: u64) -> u64 {
            let mut bytes = [0u8; 8];
            self.read_guest(gpa, &mut bytes);
            u64::from_le_bytes(bytes)
        }

        fn gwrite_u8(&mut self, gpa: u64, value: u8) {
            self.write_guest(gpa, &[value]);
        }

        fn gwrite_u16(&mut self, gpa: u64, value: u16) {
            self.write_guest(gpa, &value.to_le_bytes());
        }

        fn gwrite_u32(&mut self, gpa: u64, value: u32) {
            self.write_guest(gpa, &value.to_le_bytes());
        }

        /// Walks the avail ring for however many new requests are pending
        /// and services each synchronously (this whole hypervisor is
        /// single-threaded around `vmentry`, so there is no concurrent
        /// guest execution to race against while a request is handled).
        fn virtio_process_queue(&mut self) {
            if self.virtio_queue_pfn == 0 || self.virtio_queue_select != 0 {
                return;
            }
            let num = VIRTIO_QUEUE_SIZE as u64;
            let desc_addr = (self.virtio_queue_pfn as u64) << 12;
            let avail_addr = desc_addr + 16 * num;
            let used_addr = align_up(avail_addr + 2 * (3 + num), PAGE_SIZE);
            if desc_addr >= self.ram_bytes || used_addr + 6 + 8 * num > self.ram_bytes {
                return;
            }
            let asynchronous = self.root_direct && crate::smp::online_mask() & 2 != 0;

            let avail_idx = self.gread_u16(avail_addr + 2);
            let mut processed = 0u64;
            while self.virtio_last_avail != avail_idx && processed < num {
                let ring_slot = (self.virtio_last_avail % VIRTIO_QUEUE_SIZE) as u64;
                let desc_head = self.gread_u16(avail_addr + 4 + 2 * ring_slot);
                if asynchronous {
                    if !self.blk_submit(desc_addr, desc_head, num) {
                        break; // ring full (can't happen: same size as the queue)
                    }
                    self.virtio_last_avail = self.virtio_last_avail.wrapping_add(1);
                    continue;
                }
                processed += 1;
                let written = self.virtio_handle_request(desc_addr, desc_head as u64, num);
                self.virtio_complete(desc_head, written);
                self.virtio_last_avail = self.virtio_last_avail.wrapping_add(1);
            }
            if processed > 0 {
                self.virtio_isr |= 1;
                self.virtio_irq_pending = true;
            }
        }

        /// Publishes one finished request in the used ring.
        fn virtio_complete(&mut self, head: u16, written: u32) {
            let num = VIRTIO_QUEUE_SIZE as u64;
            let desc_addr = (self.virtio_queue_pfn as u64) << 12;
            let avail_addr = desc_addr + 16 * num;
            let used_addr = align_up(avail_addr + 2 * (3 + num), PAGE_SIZE);
            let used_slot = (self.virtio_used_idx % VIRTIO_QUEUE_SIZE) as u64;
            let elem = used_addr + 4 + 8 * used_slot;
            self.gwrite_u32(elem, head as u32);
            self.gwrite_u32(elem + 4, written);
            self.virtio_used_idx = self.virtio_used_idx.wrapping_add(1);
            self.gwrite_u16(used_addr + 2, self.virtio_used_idx);
        }

        /// Follows one request's descriptor chain: a 16-byte
        /// `virtio_blk_outhdr` (type, reserved, sector), one data buffer, then
        /// a 1-byte device-writable status descriptor. None when the chain is
        /// malformed.
        fn virtio_parse_request(
            &mut self,
            desc_table: u64,
            head: u64,
            num: u64,
        ) -> Option<(u32, u64, u64, u32, bool, u64)> {
            let mut cur = head;
            let mut first = true;
            let mut data_addr = 0u64;
            let mut data_len = 0u32;
            let mut data_write = false;
            let mut status_addr = 0u64;
            let mut req_type = u32::MAX;
            let mut sector = 0u64;
            let mut guard = 0u64;
            loop {
                guard += 1;
                if guard > num + 4 || cur >= num {
                    return None;
                }
                let entry = desc_table + 16 * cur;
                let addr = self.gread_u64(entry);
                let len = self.gread_u32(entry + 8);
                let flags = self.gread_u16(entry + 12);
                let next = self.gread_u16(entry + 14);
                let has_next = flags & 1 != 0;
                let is_write = flags & 2 != 0;
                if first {
                    first = false;
                    if len < 16 {
                        return None;
                    }
                    req_type = self.gread_u32(addr);
                    sector = self.gread_u64(addr.wrapping_add(8));
                } else if has_next {
                    data_addr = addr;
                    data_len = len;
                    data_write = is_write;
                } else {
                    status_addr = addr;
                }
                if !has_next {
                    break;
                }
                cur = next as u64;
            }
            Some((
                req_type,
                sector,
                data_addr,
                data_len,
                data_write,
                status_addr,
            ))
        }

        /// Only VIRTIO_BLK_T_IN (read) is implemented - the backing root is
        /// mounted `ro`, so write requests are never expected.
        fn virtio_handle_request(&mut self, desc_table: u64, head: u64, num: u64) -> u32 {
            self.blk_requests += 1;
            let Some((req_type, sector, data_addr, data_len, data_write, status_addr)) =
                self.virtio_parse_request(desc_table, head, num)
            else {
                self.blk_errors += 1;
                return 0;
            };
            let ok = if req_type == VIRTIO_BLK_T_OUT {
                !data_write && data_len > 0 && self.blk_write_sectors(sector, data_addr, data_len)
            } else {
                req_type == VIRTIO_BLK_T_IN
                    && data_write
                    && data_len > 0
                    && self.blk_read_sectors(sector, data_addr, data_len)
            };
            if !ok {
                self.blk_errors += 1;
            }
            if status_addr != 0 {
                self.gwrite_u8(
                    status_addr,
                    if ok {
                        VIRTIO_BLK_S_OK
                    } else {
                        VIRTIO_BLK_S_IOERR
                    },
                );
            }
            if ok { data_len + 1 } else { 1 }
        }

        /// Queues a request for the worker CPU.
        fn blk_submit(&mut self, desc_table: u64, head: u16, num: u64) -> bool {
            use core::sync::atomic::Ordering::{Relaxed, Release};
            let produced = BLK_PRODUCED.load(Relaxed);
            if produced.wrapping_sub(self.blk_finalized) >= BLK_SLOTS as u32 {
                return false;
            }
            if produced == 0 {
                crate::serial::line("AEROS_VM_BLK async=true worker_cpu=1");
            }
            self.blk_requests += 1;
            let parsed = self.virtio_parse_request(desc_table, head as u64, num);
            let (job, meta) = match parsed {
                Some((req_type, sector, data_addr, data_len, data_write, status_addr)) => {
                    let in_range = data_len != 0
                        && (data_len as u64).is_multiple_of(512)
                        && sector
                            .checked_mul(512)
                            .and_then(|start| start.checked_add(data_len as u64))
                            .is_some_and(|end| end <= self.rootfs_bytes)
                        && data_addr
                            .checked_add(data_len as u64)
                            .is_some_and(|end| end <= self.ram_bytes)
                        && data_addr.is_multiple_of(512);
                    let pieces = if in_range {
                        self.backing_runs(data_addr, data_len as u64)
                    } else {
                        None
                    };
                    let write = req_type == VIRTIO_BLK_T_OUT;
                    let allowed = if write {
                        !data_write && sector.saturating_mul(512) >= DATA_START.load(Relaxed)
                    } else {
                        req_type == VIRTIO_BLK_T_IN && data_write
                    };
                    (
                        BlkJob {
                            sector,
                            pieces: pieces.unwrap_or([(0, 0); BLK_PIECES]),
                            valid: allowed && pieces.is_some(),
                            write,
                        },
                        BlkMeta {
                            head,
                            status_addr,
                            data_len,
                            write,
                        },
                    )
                }
                None => (
                    BlkJob {
                        sector: 0,
                        pieces: [(0, 0); BLK_PIECES],
                        valid: false,
                        write: false,
                    },
                    BlkMeta {
                        head,
                        status_addr: 0,
                        data_len: 0,
                        write: false,
                    },
                ),
            };
            let index = produced as usize % BLK_SLOTS;
            // SAFETY: the worker only reads slots below BLK_PRODUCED.
            unsafe { (*BLK_RING.0.get())[index] = job };
            self.blk_meta[index] = meta;
            BLK_PRODUCED.store(produced.wrapping_add(1), Release);
            self.blk_kick();
            true
        }

        /// Makes sure the worker CPU is running when requests are waiting.
        fn blk_kick(&mut self) {
            use core::sync::atomic::Ordering::SeqCst;
            if BLK_ACTIVE.load(SeqCst) {
                return; // the running worker will see the new request
            }
            crate::smp::reap_job(BLK_CPU);
            if BLK_ACTIVE
                .compare_exchange(false, true, SeqCst, SeqCst)
                .is_ok()
                && !crate::smp::start_job(BLK_CPU, blk_worker, 0)
            {
                // The CPU is still winding down its previous job; the next
                // poll tries again.
                BLK_ACTIVE.store(false, SeqCst);
            }
        }

        /// Completes finished asynchronous reads towards the guest, in order,
        /// and restarts the worker if a request is waiting.
        fn blk_poll(&mut self) {
            use core::sync::atomic::Ordering::{Acquire, Relaxed, SeqCst};
            let done = BLK_DONE.load(Acquire);
            if BLK_PRODUCED.load(Relaxed) != done {
                if !BLK_ACTIVE.load(SeqCst) {
                    self.blk_kick();
                }
                self.blk_watch(done);
            } else {
                self.blk_waits_tsc = 0;
            }
            let mut completed = false;
            while self.blk_finalized != done {
                let index = self.blk_finalized as usize % BLK_SLOTS;
                let meta = self.blk_meta[index];
                let ok = BLK_OK[index].load(Acquire);
                if !ok {
                    self.blk_errors += 1;
                }
                if meta.status_addr != 0 {
                    self.gwrite_u8(
                        meta.status_addr,
                        if ok {
                            VIRTIO_BLK_S_OK
                        } else {
                            VIRTIO_BLK_S_IOERR
                        },
                    );
                }
                let written = if ok {
                    if meta.write { 1 } else { meta.data_len + 1 }
                } else if meta.status_addr != 0 {
                    1
                } else {
                    0
                };
                self.virtio_complete(meta.head, written);
                self.blk_finalized = self.blk_finalized.wrapping_add(1);
                completed = true;
            }
            if completed {
                self.virtio_isr |= 1;
                self.virtio_irq_pending = true;
            }
        }

        /// Does the disk's work here when the processor it was sent to hasn't
        /// started it after a millisecond, and says what that one is doing when a
        /// request waits for over a second: a guest whose disk stops
        /// answering hangs without a word.
        fn blk_watch(&mut self, done: u32) {
            use core::sync::atomic::Ordering::SeqCst;
            let now = rdtsc();
            if self.blk_waits_tsc == 0 || self.blk_waits_for != done {
                (self.blk_waits_tsc, self.blk_waits_for) = (now, done);
                return;
            }
            let hz = super::guest_tsc_hz();
            let waited = now.wrapping_sub(self.blk_waits_tsc);
            // While `BLK_ACTIVE` the job in that processor's slot is the
            // disk's; else another one keeps it from getting the slot.
            let ours = BLK_ACTIVE.load(SeqCst);
            if waited >= hz / 1_000 && (!ours || crate::smp::cancel_job(BLK_CPU)) {
                BLK_ACTIVE.store(true, SeqCst);
                blk_worker(0);
                self.blk_waits_tsc = 0;
                self.blk_rescues += 1;
                if self.blk_rescues.is_power_of_two() {
                    let line = alloc::format!("AEROS_VM_BLK rescues={}\n", self.blk_rescues);
                    crate::serial::text(&line);
                    #[cfg(feature = "screen-log")]
                    keep_console(line.as_bytes());
                }
                return;
            }
            if waited < hz || self.blk_stalls >= 20 {
                return;
            }
            self.blk_stalls += 1;
            self.blk_waits_tsc = now;
            #[cfg(feature = "screen-log")]
            let at = crate::smp::whereabouts(BLK_CPU);
            #[cfg(not(feature = "screen-log"))]
            let at: Option<(u64, u64)> = None;
            let line = alloc::format!(
                "AEROS_VM_BLK stalled produced={} done={done} active={} slot={} at={at:x?}\n",
                BLK_PRODUCED.load(SeqCst),
                BLK_ACTIVE.load(SeqCst),
                crate::smp::job_state(BLK_CPU)
            );
            crate::serial::text(&line);
            #[cfg(feature = "screen-log")]
            keep_console(line.as_bytes());
        }

        /// A request has finished that `blk_poll` hasn't handed over yet.
        fn blk_finished(&self) -> bool {
            self.blk_finalized != BLK_DONE.load(core::sync::atomic::Ordering::SeqCst)
        }

        /// Waits for every queued read to finish and discards the results (the
        /// guest reset the device).
        fn blk_drain(&mut self) {
            use core::sync::atomic::Ordering::SeqCst;
            let produced = BLK_PRODUCED.load(SeqCst);
            let mut spins = 0u64;
            while BLK_DONE.load(SeqCst) != produced && spins < 4_000_000_000 {
                self.blk_kick();
                core::hint::spin_loop();
                spins += 1;
            }
            self.blk_finalized = produced;
        }

        /// Services one read directly from the ROOTFS file on the host ESP
        /// via the same FAT+AHCI path used to load VMLINUZ/INITRD - the
        /// backing image is never staged wholesale into guest RAM.
        fn blk_read_sectors(&mut self, sector: u64, dest_gpa: u64, len: u32) -> bool {
            if len == 0 || !(len as u64).is_multiple_of(512) {
                return false;
            }
            let Some(skip) = sector.checked_mul(512) else {
                return false;
            };
            let Some(end) = skip.checked_add(len as u64) else {
                return false;
            };
            let Some(gpa_end) = dest_gpa.checked_add(len as u64) else {
                return false;
            };
            if end > self.rootfs_bytes || gpa_end > self.ram_bytes {
                return false;
            }
            if !dest_gpa.is_multiple_of(512) {
                return false;
            }
            let Some(pieces) = self.backing_runs(dest_gpa, len as u64) else {
                return false;
            };
            let mut offset = 0u64;
            for &(phys, bytes) in pieces.iter().take_while(|piece| piece.1 != 0) {
                if self.root_direct {
                    let total = bytes / 512;
                    let mut done = 0u32;
                    while done < total {
                        let batch = (total - done).min(8192);
                        let lba = sector + offset / 512 + done as u64;
                        if !root_read(lba, batch, phys + done as u64 * 512) {
                            return false;
                        }
                        done += batch;
                    }
                } else if fat::load_root_file(ROOTFS_NAME, skip + offset, phys, bytes as u64)
                    != Some(bytes as u64)
                {
                    return false;
                }
                offset += bytes as u64;
            }
            true
        }

        /// A write into the disk's data area (never the read-only root).
        fn blk_write_sectors(&mut self, sector: u64, src_gpa: u64, len: u32) -> bool {
            use core::sync::atomic::Ordering::Relaxed;
            if !self.root_direct
                || len == 0
                || !(len as u64).is_multiple_of(512)
                || sector.saturating_mul(512) < DATA_START.load(Relaxed)
            {
                return false;
            }
            let Some(end) = sector
                .checked_mul(512)
                .and_then(|start| start.checked_add(len as u64))
            else {
                return false;
            };
            let Some(gpa_end) = src_gpa.checked_add(len as u64) else {
                return false;
            };
            if end > self.rootfs_bytes || gpa_end > self.ram_bytes {
                return false;
            }
            if !src_gpa.is_multiple_of(512) {
                return false;
            }
            let Some(pieces) = self.backing_runs(src_gpa, len as u64) else {
                return false;
            };
            let mut lba = sector;
            for &(phys, bytes) in pieces.iter().take_while(|piece| piece.1 != 0) {
                let total = bytes / 512;
                let mut done = 0u32;
                while done < total {
                    let batch = (total - done).min(8192);
                    if !root_write(lba, batch, phys + done as u64 * 512) {
                        return false;
                    }
                    lba += batch as u64;
                    done += batch;
                }
            }
            true
        }

        fn pit_ticks(&self) -> u64 {
            rdtsc().wrapping_sub(self.pit_start) / tsc_per_pit()
        }

        fn pit_counter(&self) -> u16 {
            let latch = if self.pit_latch == 0 {
                0x1_0000u64
            } else {
                self.pit_latch as u64
            };
            let remaining = latch - 1 - (self.pit_ticks() % latch);
            remaining as u16
        }

        fn pit_expired(&self) -> bool {
            let latch = if self.pit_latch == 0 {
                0x1_0000u64
            } else {
                self.pit_latch as u64
            };
            self.pit_ticks() >= latch
        }

        fn cmos_read(&self) -> u32 {
            let clock = super::cmos_clock(crate::rtc::unix_seconds());
            let value = match self.cmos_index {
                0x00 => clock[0],
                0x02 => clock[1],
                0x04 => clock[2],
                0x06 => clock[3],
                0x07 => clock[4],
                0x08 => clock[5],
                0x09 => clock[6],
                0x32 => clock[7],
                0x0a => 0x26,
                0x0b => 0x02,
                0x0c => 0x00,
                0x0d => 0x80,
                0x50 => 0x20,
                _ => 0x00,
            };
            value as u32
        }
    }

    fn copy_guest(ram: u64, src_off: u64, dst_off: u64, len: u64) {
        let mut offset = 0u64;
        while offset + 8 <= len {
            // SAFETY: the one caller copies the protected-mode kernel from the
            // staging buffer it was read into to its load address in the VM's
            // own low RAM; both ranges are `len` bytes of identity-mapped memory.
            let word = unsafe { read_u64(ram, src_off + offset) };
            // SAFETY: as above.
            unsafe { write_u64(ram, dst_off + offset, word) };
            offset += 8;
        }
        while offset < len {
            // SAFETY: as for the words above.
            let byte = unsafe { read_u8(ram, src_off + offset) };
            // SAFETY: as above.
            unsafe { write_u8(ram, dst_off + offset, byte) };
            offset += 1;
        }
    }

    fn align_up(value: u64, align: u64) -> u64 {
        (value + align - 1) & !(align - 1)
    }

    fn rdtsc() -> u64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
        }
        (hi as u64) << 32 | lo as u64
    }
}

#[derive(Clone, Copy, Default)]
struct Uart {
    dll: u8,
    dlm: u8,
    ier: u8,
    fcr: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    rx: u8,
    rx_ready: bool,
}

impl Uart {
    fn dlab(&self) -> bool {
        self.lcr & 0x80 != 0
    }

    fn loopback(&self) -> bool {
        self.mcr & 0x10 != 0
    }

    fn read(&mut self, reg: u16) -> u8 {
        match reg {
            0 if self.dlab() => self.dll,
            0 => {
                self.rx_ready = false;
                core::mem::take(&mut self.rx)
            }
            1 if self.dlab() => self.dlm,
            1 => self.ier,
            2 => 0x01 | if self.fcr & 1 != 0 { 0xc0 } else { 0 },
            3 => self.lcr,
            4 => self.mcr,
            5 => 0x60 | if self.rx_ready { 1 } else { 0 },
            6 if self.loopback() => {
                ((self.mcr & 0x02) << 3)
                    | ((self.mcr & 0x01) << 5)
                    | ((self.mcr & 0x04) << 4)
                    | ((self.mcr & 0x08) << 4)
            }
            6 => 0xb0,
            7 => self.scr,
            _ => 0xff,
        }
    }
}

#[repr(C, align(16))]
struct Vm {
    gpr: [u64; 14],
    vmcb: u64,
    host_vmcb: u64,
    hsave: u64,
    npt: u64,
    iopm: u64,
    msrpm: u64,
    guest_ram: u64,
    mode: GuestMode,
    exits: u32,
    io_writes: u32,
    cpuid_exits: u32,
    msr_exits: u32,
    last_exit_code: u64,
    halted: bool,
    uart: Uart,
    console: [u8; GUEST_LOG_MAX],
    console_len: usize,
}

impl Vm {
    /// A 64-bit field of this VM's VMCB (0 past the page).
    fn vmcb_read(&self, offset: u64) -> u64 {
        if offset > PAGE_SIZE - 8 {
            return 0;
        }
        // SAFETY: `vmcb` is this VM's own VMCB page (identity-mapped, set
        // when it was built) and `offset` is inside it.
        unsafe { read_u64(self.vmcb, offset) }
    }

    /// Sets a 64-bit field of this VM's VMCB (nothing past the page).
    fn vmcb_write(&self, offset: u64, value: u64) {
        if offset > PAGE_SIZE - 8 {
            return;
        }
        // SAFETY: as in `vmcb_read`; the processor reads the VMCB only
        // during `vmentry`, which isn't running now.
        unsafe { write_u64(self.vmcb, offset, value) }
    }

    /// Gives the guest's memory and control pages back (the boot checks run
    /// three guests one after another, each needing 32 MiB in one piece).
    fn release(self, frames: &mut FrameAllocator) {
        for (start, pages) in [
            (self.hsave, 1),
            (self.host_vmcb, 1),
            (self.vmcb, 1),
            (self.npt, NPT_PAGES),
            (self.iopm, IOPM_PAGES),
            (self.msrpm, MSRPM_PAGES),
            (self.guest_ram, GUEST_RAM_PAGES),
        ] {
            let _ = frames.release_contiguous(start, pages);
        }
    }

    fn new(frames: &mut FrameAllocator, mode: GuestMode) -> Option<Self> {
        let hsave = frames.allocate_contiguous(1, 1)?.address();
        let host_vmcb = frames.allocate_contiguous(1, 1)?.address();
        let vmcb = frames.allocate_contiguous(1, 1)?.address();
        let npt = frames.allocate_contiguous(NPT_PAGES, 1)?.address();
        let iopm = frames.allocate_contiguous(IOPM_PAGES, 1)?.address();
        let msrpm = frames.allocate_contiguous(MSRPM_PAGES, 1)?.address();
        let guest_ram = frames.allocate_contiguous(GUEST_RAM_PAGES, 512)?.address();

        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(hsave, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(host_vmcb, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(vmcb, PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(npt, NPT_PAGES * PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { zero_region(guest_ram, GUEST_RAM_PAGES * PAGE_SIZE) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { fill_region(iopm, IOPM_PAGES * PAGE_SIZE, 0xff) };
        // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
        unsafe { fill_region(msrpm, MSRPM_PAGES * PAGE_SIZE, 0xff) };

        build_npt(npt, guest_ram, GUEST_RAM_PAGES * PAGE_SIZE);
        if mode == GuestMode::Long {
            build_guest_paging(guest_ram, GUEST_RAM_PAGES * PAGE_SIZE);
        }
        build_vmcb(vmcb, npt, iopm, msrpm, mode);

        Some(Self {
            gpr: [0; 14],
            vmcb,
            host_vmcb,
            hsave,
            npt,
            iopm,
            msrpm,
            guest_ram,
            mode,
            exits: 0,
            io_writes: 0,
            cpuid_exits: 0,
            msr_exits: 0,
            last_exit_code: 0,
            halted: false,
            uart: Uart::default(),
            console: [0; GUEST_LOG_MAX],
            console_len: 0,
        })
    }

    fn load_guest(&mut self) {
        match self.mode {
            GuestMode::Real => self.load_real_guest(),
            GuestMode::Long => self.load_long_guest(),
        }
    }

    fn load_linux(&mut self, image: &[u8]) -> Option<usize> {
        let pm_offset = load_linux_memory(self.guest_ram, image)?;
        // SAFETY: fields of this VM's own VMCB.
        unsafe {
            write_u64(self.vmcb, 0x578, LINUX_LOAD + 0x200);
            write_u64(self.vmcb, 0x5d8, LINUX_STACK);
        }
        self.gpr[3] = LINUX_BOOT_PARAMS;
        Some(pm_offset)
    }

    fn load_long_guest(&mut self) {
        let (code, written) = long_guest_code();
        for (offset, byte) in code.iter().take(written).enumerate() {
            // SAFETY: the guest's entry code, a few bytes into its own RAM.
            unsafe {
                core::ptr::write_volatile(
                    (self.guest_ram + LONG_ENTRY + offset as u64) as usize as *mut u8,
                    *byte,
                );
            }
        }
    }

    fn load_real_guest(&mut self) {
        let (code, written) = real_guest_code();
        for (offset, byte) in code.iter().take(written).enumerate() {
            // SAFETY: the guest's entry code, a few bytes into its own RAM.
            unsafe {
                core::ptr::write_volatile(
                    (self.guest_ram + GUEST_ENTRY + offset as u64) as usize as *mut u8,
                    *byte,
                );
            }
        }
    }

    fn run(&mut self) {
        while self.exits < MAX_EXITS {
            let ctx = self.gpr.as_mut_ptr();
            // SAFETY: this VM's own pages and registers (see `vmentry`).
            unsafe { vmentry(self.vmcb, self.host_vmcb, ctx, false) };
            self.exits += 1;
            let exit_code = self.vmcb_read(0x070);
            self.last_exit_code = exit_code;
            match exit_code {
                EXIT_HLT | EXIT_VMMCALL => {
                    self.halted = true;
                    return;
                }
                EXIT_IOIO => {
                    if !self.handle_io() {
                        return;
                    }
                }
                EXIT_CPUID => {
                    self.cpuid_exits += 1;
                    self.skip_instruction(2);
                }
                EXIT_MSR => {
                    self.msr_exits += 1;
                    self.skip_instruction(2);
                }
                EXIT_NPF => {
                    let fault = self.vmcb_read(0x080);
                    crate::serial::format(format_args!(
                        "AEROS_VM_NPF guest_physical={:#x}\n",
                        fault
                    ));
                    return;
                }
                _ => return,
            }
        }
    }

    fn handle_io(&mut self) -> bool {
        let info1 = self.vmcb_read(0x078);
        let next_rip = self.vmcb_read(0x080);
        let is_in = info1 & 1 != 0;
        let port = ((info1 >> 16) & 0xffff) as u16;
        let rax = self.vmcb_read(0x5f8);
        if is_in {
            let value = self.pio_in(port);
            self.vmcb_write(0x5f8, (rax & !0xff) | value as u64);
        } else {
            self.pio_out(port, rax as u8);
        }
        let guest_rip = next_rip.saturating_sub(self.guest_cs_base());
        self.vmcb_write(0x578, guest_rip);
        true
    }

    fn pio_in(&mut self, port: u16) -> u8 {
        match port {
            COM1..=COM1_END => self.uart.read(port - COM1),
            _ => 0xff,
        }
    }

    fn pio_out(&mut self, port: u16, value: u8) {
        if let COM1..=COM1_END = port {
            self.uart_write(port - COM1, value);
        }
    }

    fn uart_write(&mut self, reg: u16, value: u8) {
        match reg {
            0 if self.uart.dlab() => self.uart.dll = value,
            0 if self.uart.loopback() => {
                self.uart.rx = value;
                self.uart.rx_ready = true;
            }
            0 => {
                self.io_writes += 1;
                if self.console_len < GUEST_LOG_MAX {
                    self.console[self.console_len] = value;
                    self.console_len += 1;
                }
            }
            1 if self.uart.dlab() => self.uart.dlm = value,
            1 => self.uart.ier = value,
            2 => self.uart.fcr = value,
            3 => self.uart.lcr = value,
            4 => self.uart.mcr = value,
            7 => self.uart.scr = value,
            _ => {}
        }
    }

    fn guest_cs_base(&self) -> u64 {
        self.vmcb_read(0x410 + 8)
    }

    fn skip_instruction(&mut self, length: u64) {
        let rip = self.vmcb_read(0x578);
        self.vmcb_write(0x578, rip + length);
    }
}

/// The 64-bit smoke guest: prints a message on COM1, stores two markers
/// (one above 16 MiB), runs CPUID and RDMSR, then halts. Shared with the VT-x
/// backend.
pub(crate) fn long_guest_code() -> ([u8; 128], usize) {
    let mk = GUEST_MARKER;
    let high = GUEST_HIGH_VALUE;
    let hi_addr = GUEST_HIGH_ADDR as u32;
    let mut code = [0u8; 128];
    let written = {
        let mut n = 0usize;
        let mut put = |bytes: &[u8]| {
            for byte in bytes {
                code[n] = *byte;
                n += 1;
            }
        };
        put(&[0xba, 0xf8, 0x03, 0x00, 0x00]);
        for byte in GUEST_MESSAGE {
            put(&[0xb0, *byte, 0xee]);
        }
        put(&[0x48, 0xc7, 0xc0, 0x00, 0x90, 0x00, 0x00]);
        put(&[
            0xc7,
            0x00,
            mk as u8,
            (mk >> 8) as u8,
            (mk >> 16) as u8,
            (mk >> 24) as u8,
        ]);
        put(&[
            0x48,
            0xc7,
            0xc3,
            hi_addr as u8,
            (hi_addr >> 8) as u8,
            (hi_addr >> 16) as u8,
            (hi_addr >> 24) as u8,
        ]);
        put(&[
            0xc7,
            0x03,
            high as u8,
            (high >> 8) as u8,
            (high >> 16) as u8,
            (high >> 24) as u8,
        ]);
        put(&[0x8b, 0x0b]);
        put(&[0x48, 0xc7, 0xc0, 0x04, 0x90, 0x00, 0x00]);
        put(&[0x89, 0x08]);
        put(&[0xb8, 0x01, 0x00, 0x00, 0x00]);
        put(&[0x0f, 0xa2]);
        put(&[0xb9, 0x80, 0x00, 0x00, 0xc0]);
        put(&[0x0f, 0x32]);
        put(&[0xf4]);
        n
    };
    (code, written)
}

/// The real-mode smoke guest: the same program in 16-bit code. Shared with
/// the VT-x backend.
pub(crate) fn real_guest_code() -> ([u8; 128], usize) {
    let marker_lo = GUEST_MARKER_ADDR as u16;
    let marker_hi = marker_lo + 2;
    let mk = GUEST_MARKER;
    let mut code = [0u8; 128];
    let written = {
        let mut n = 0usize;
        let mut put = |bytes: &[u8]| {
            for byte in bytes {
                code[n] = *byte;
                n += 1;
            }
        };
        put(&[0xba, 0xf8, 0x03]);
        for byte in GUEST_MESSAGE {
            put(&[0xb0, *byte, 0xee]);
        }
        put(&[
            0xc7,
            0x06,
            marker_lo as u8,
            (marker_lo >> 8) as u8,
            mk as u8,
            (mk >> 8) as u8,
        ]);
        put(&[
            0xc7,
            0x06,
            marker_hi as u8,
            (marker_hi >> 8) as u8,
            (mk >> 16) as u8,
            (mk >> 24) as u8,
        ]);
        let high = GUEST_HIGH_VALUE;
        let addr = GUEST_HIGH_ADDR as u32;
        let mark = GUEST_HIGH_MARKER_ADDR as u16;
        put(&[
            0x66,
            0xb8,
            high as u8,
            (high >> 8) as u8,
            (high >> 16) as u8,
            (high >> 24) as u8,
        ]);
        put(&[
            0x67,
            0x66,
            0xa3,
            addr as u8,
            (addr >> 8) as u8,
            (addr >> 16) as u8,
            (addr >> 24) as u8,
        ]);
        put(&[
            0x67,
            0x66,
            0xa1,
            addr as u8,
            (addr >> 8) as u8,
            (addr >> 16) as u8,
            (addr >> 24) as u8,
        ]);
        put(&[0x66, 0xa3, mark as u8, (mark >> 8) as u8]);
        put(&[0x66, 0xb8, 0x01, 0x00, 0x00, 0x00]);
        put(&[0x0f, 0xa2]);
        put(&[0x66, 0xb9, 0x80, 0x00, 0x00, 0xc0]);
        put(&[0x0f, 0x32]);
        put(&[0xf4]);
        n
    };
    (code, written)
}

/// Copies a Linux boot-protocol image into guest RAM and fills in the boot
/// parameters; returns the protected-mode offset. Shared with the VT-x
/// backend.
pub(crate) fn load_linux_memory(ram: u64, image: &[u8]) -> Option<usize> {
    if image.len() < 0x268 || image[0x1fe] != 0x55 || image[0x1ff] != 0xaa {
        return None;
    }
    if image[0x202..0x206] != *b"HdrS" {
        return None;
    }
    let setup_sects = if image[0x1f1] == 0 {
        4usize
    } else {
        image[0x1f1] as usize
    };
    let pm_offset = (setup_sects + 1) * 512;
    // The kernel proper goes in at `LINUX_LOAD` and must fit the VM's RAM.
    let room = (GUEST_RAM_PAGES * PAGE_SIZE).saturating_sub(LINUX_LOAD) as usize;
    if pm_offset >= image.len() || image.len() - pm_offset > room {
        return None;
    }
    for (index, byte) in image[pm_offset..].iter().enumerate() {
        // SAFETY: inside the VM's own RAM (`ram`, `GUEST_RAM_PAGES` pages):
        // the image fits above `LINUX_LOAD` (checked at the top).
        unsafe { write_u8(ram, LINUX_LOAD + index as u64, *byte) };
    }
    // SAFETY: memory owned by this VM (allocated for it), identity-mapped, not otherwise in use.
    unsafe { zero_region(ram + LINUX_BOOT_PARAMS, PAGE_SIZE) };
    for (index, byte) in image.iter().enumerate().take(0x268).skip(0x1f1) {
        // SAFETY: the boot-parameter page in the VM's own low RAM.
        unsafe { write_u8(ram, LINUX_BOOT_PARAMS + index as u64, *byte) };
    }
    // SAFETY: as above, plus the command line and stack pages below 1 MiB.
    unsafe {
        write_u8(ram, LINUX_BOOT_PARAMS + 0x210, 0xff);
        write_u8(ram, LINUX_BOOT_PARAMS + 0x211, image[0x211] | 0x81);
        write_u32(ram, LINUX_BOOT_PARAMS + 0x228, LINUX_CMDLINE as u32);
        write_u8(ram, LINUX_BOOT_PARAMS + 0x1e8, 1);
        let entry = ram + LINUX_BOOT_PARAMS + 0x2d0;
        write_u64(entry, 0, 0);
        write_u64(entry, 8, GUEST_RAM_PAGES * PAGE_SIZE);
        write_u32(entry, 16, 1);
    }
    for (index, byte) in LINUX_CMDLINE_TEXT.iter().enumerate() {
        // SAFETY: the command-line page in the VM's own low RAM.
        unsafe { write_u8(ram, LINUX_CMDLINE + index as u64, *byte) };
    }
    build_guest_paging(ram, GUEST_RAM_PAGES * PAGE_SIZE);
    Some(pm_offset)
}

fn build_npt(npt: u64, guest_ram: u64, bytes: u64) {
    let pdpt = npt + PAGE_SIZE;
    let pd = pdpt + PAGE_SIZE;
    let flags = 0b111u64;
    let entries = bytes.div_ceil(PAGE_2M).min(512);
    // SAFETY: `npt` is the VM's own three table pages; at most 512 entries.
    unsafe {
        write_u64(npt, 0, pdpt | flags);
        write_u64(pdpt, 0, pd | flags);
        for index in 0..entries {
            write_u64(
                pd,
                index * 8,
                (guest_ram + index * PAGE_2M) | flags | (1 << 7),
            );
        }
    }
}

pub(crate) fn build_guest_paging(guest_ram: u64, bytes: u64) {
    let flags = 0b11u64;
    let entries = bytes.div_ceil(PAGE_2M).min(512);
    // SAFETY: the guest's own page tables, at fixed pages in its own RAM.
    unsafe {
        write_u64(guest_ram + LONG_PML4, 0, LONG_PDPT | flags);
        write_u64(guest_ram + LONG_PDPT, 0, LONG_PD | flags);
        for index in 0..entries {
            write_u64(
                guest_ram + LONG_PD,
                index * 8,
                (index * PAGE_2M) | flags | (1 << 7),
            );
        }
    }
}

fn build_vmcb(vmcb: u64, npt: u64, iopm: u64, msrpm: u64, mode: GuestMode) {
    // SAFETY: `vmcb` is the VM's own fresh VMCB page; every offset is a
    // field inside it.
    unsafe {
        write_u32(
            vmcb,
            0x00c,
            INTERCEPT_HLT | INTERCEPT_IOIO_PROT | INTERCEPT_CPUID | INTERCEPT_MSR_PROT,
        );
        write_u32(
            vmcb,
            0x010,
            INTERCEPT2_VMRUN | INTERCEPT2_VMMCALL | INTERCEPT2_SVM_INSTRUCTIONS,
        );
        write_u64(vmcb, 0x040, iopm);
        write_u64(vmcb, 0x048, msrpm);
        write_u32(vmcb, 0x058, 1);
        write_u8(vmcb, 0x05c, 1);
        write_u64(vmcb, 0x090, 1);
        write_u64(vmcb, 0x0b0, npt);

        let cs_attrib = match mode {
            GuestMode::Real => 0x009b,
            GuestMode::Long => 0x029b,
        };
        segment(vmcb, 0x400, 0, 0x0093, 0xffff_ffff, 0);
        segment(vmcb, 0x410, 0, cs_attrib, 0xffff_ffff, 0);
        segment(vmcb, 0x420, 0, 0x0093, 0xffff_ffff, 0);
        segment(vmcb, 0x430, 0, 0x0093, 0xffff_ffff, 0);
        segment(vmcb, 0x440, 0, 0x0093, 0xffff, 0);
        segment(vmcb, 0x450, 0, 0x0093, 0xffff, 0);
        segment(vmcb, 0x460, 0, 0, 0xffff, 0);
        segment(vmcb, 0x470, 0, 0x0082, 0xffff, 0);
        segment(vmcb, 0x480, 0, 0, 0xffff, 0);
        segment(vmcb, 0x490, 0, 0x008b, 0xffff, 0);

        let (efer, cr0, cr4, cr3, rip, rsp) = match mode {
            GuestMode::Real => (EFER_SVME, 0x6000_0010, 0, 0, GUEST_ENTRY, GUEST_STACK),
            GuestMode::Long => (
                EFER_SVME | EFER_LME | EFER_LMA,
                CR0_LONG,
                CR4_PAE,
                LONG_PML4,
                LONG_ENTRY,
                LONG_STACK,
            ),
        };
        write_u8(vmcb, 0x4cb, 0);
        write_u64(vmcb, 0x4d0, efer);
        write_u64(vmcb, 0x548, cr4);
        write_u64(vmcb, 0x550, cr3);
        write_u64(vmcb, 0x558, cr0);
        write_u64(vmcb, 0x560, 0x0000_0400);
        write_u64(vmcb, 0x568, 0xffff_0ff0);
        write_u64(vmcb, 0x570, 0x0000_0002);
        write_u64(vmcb, 0x578, rip);
        write_u64(vmcb, 0x5d8, rsp);
        write_u64(vmcb, 0x5f8, 0);
        write_u64(vmcb, 0x640, 0);
        write_u64(vmcb, 0x668, 0x0007_0406_0007_0406);
    }
}

/// # Safety
/// `vmcb` is a VMCB page the caller owns; `offset` names a segment field.
unsafe fn segment(vmcb: u64, offset: u64, selector: u16, attrib: u16, limit: u32, base: u64) {
    // SAFETY: the caller's.
    unsafe {
        write_u16(vmcb, offset, selector);
        write_u16(vmcb, offset + 2, attrib);
        write_u32(vmcb, offset + 4, limit);
        write_u64(vmcb, offset + 8, base);
    }
}

/// # Safety
/// `vmcb` and `host_vmcb` are this VM's VMCB and host-save pages (EFER.SVME
/// on, VM_HSAVE_PA set), and `ctx` points at its 14 saved guest registers.
#[inline(never)]
unsafe fn vmentry(vmcb: u64, host_vmcb: u64, ctx: *mut u64, unmask: bool) {
    // SAFETY: the caller's; the asm saves and restores every host register
    // `vmrun` changes.
    unsafe {
        asm!(
            "push rsi",
            "push rdx",
            "push rdi",
            "push rbx",
            "push rbp",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "mov rax, [rsp + 56]",
            "vmsave rax",
            "clgi",
            // Held back by the GIF until the guest runs, where a waiting one
            // makes it stop at once.
            "test r8, r8",
            "jz 2f",
            "sti",
            "2:",
            "mov rax, [rsp + 48]",
            "mov rbx, [rax + 0]",
            "mov rcx, [rax + 8]",
            "mov rdx, [rax + 16]",
            "mov rsi, [rax + 24]",
            "mov rdi, [rax + 32]",
            "mov rbp, [rax + 40]",
            "mov r8,  [rax + 48]",
            "mov r9,  [rax + 56]",
            "mov r10, [rax + 64]",
            "mov r11, [rax + 72]",
            "mov r12, [rax + 80]",
            "mov r13, [rax + 88]",
            "mov r14, [rax + 96]",
            "mov r15, [rax + 104]",
            "mov rax, [rsp + 64]",
            "vmload rax",
            "vmrun rax",
            "vmsave rax",
            "push rax",
            "mov rax, [rsp + 56]",
            "mov [rax + 0], rbx",
            "mov [rax + 8], rcx",
            "mov [rax + 16], rdx",
            "mov [rax + 24], rsi",
            "mov [rax + 32], rdi",
            "mov [rax + 40], rbp",
            "mov [rax + 48], r8",
            "mov [rax + 56], r9",
            "mov [rax + 64], r10",
            "mov [rax + 72], r11",
            "mov [rax + 80], r12",
            "mov [rax + 88], r13",
            "mov [rax + 96], r14",
            "mov [rax + 104], r15",
            "pop rax",
            "mov rax, [rsp + 56]",
            "vmload rax",
            "stgi",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop rbp",
            "pop rbx",
            "add rsp, 24",
            inout("rsi") vmcb => _,
            inout("rdx") host_vmcb => _,
            inout("rdi") ctx => _,
            out("rax") _,
            out("rcx") _,
            inout("r8") u64::from(unmask) => _,
            out("r9") _,
            out("r10") _,
            out("r11") _,
        );
    }
}

/// # Safety
/// `address..+bytes` is identity-mapped memory the caller owns and nothing
/// else uses meanwhile (the helpers below share this contract).
pub(crate) unsafe fn zero_region(address: u64, bytes: u64) {
    // SAFETY: the caller's.
    unsafe { fill_u64(address, bytes, 0) };
}

/// # Safety
/// As for `zero_region`.
unsafe fn fill_region(address: u64, bytes: u64, byte: u8) {
    let word = u64::from_ne_bytes([byte; 8]);
    // SAFETY: the caller's.
    unsafe { fill_u64(address, bytes, word) };
}

/// # Safety
/// As for `zero_region`.
unsafe fn fill_u64(address: u64, bytes: u64, value: u64) {
    for offset in (0..bytes).step_by(8) {
        // SAFETY: the caller's.
        unsafe { core::ptr::write_volatile((address + offset) as usize as *mut u64, value) };
    }
}

/// # Safety
/// As for `zero_region`, for `base + offset ..+ size_of::<u8>()`.
unsafe fn write_u8(base: u64, offset: u64, value: u8) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base + offset) as usize as *mut u8, value) };
}

/// # Safety
/// As for `zero_region`, for `base + offset ..+ size_of::<u16>()`.
unsafe fn write_u16(base: u64, offset: u64, value: u16) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base + offset) as usize as *mut u16, value) };
}

/// # Safety
/// As for `zero_region`, for `base + offset ..+ size_of::<u32>()`.
pub(crate) unsafe fn write_u32(base: u64, offset: u64, value: u32) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base + offset) as usize as *mut u32, value) };
}

/// # Safety
/// As for `zero_region`, for `base + offset ..+ size_of::<u64>()`.
pub(crate) unsafe fn write_u64(base: u64, offset: u64, value: u64) {
    // SAFETY: the caller's.
    unsafe { core::ptr::write_volatile((base + offset) as usize as *mut u64, value) };
}

/// # Safety
/// `base + offset ..+ 8` is identity-mapped memory the caller may read.
unsafe fn read_u64(base: u64, offset: u64) -> u64 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base + offset) as usize as *const u64) }
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
/// # Safety
/// As for `read_u64`, for `size_of::<u8>()` bytes.
unsafe fn read_u8(base: u64, offset: u64) -> u8 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base + offset) as usize as *const u8) }
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
/// # Safety
/// As for `read_u64`, for `size_of::<u16>()` bytes.
unsafe fn read_u16(base: u64, offset: u64) -> u16 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base + offset) as usize as *const u16) }
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
/// # Safety
/// As for `read_u64`, for `size_of::<u32>()` bytes.
unsafe fn read_u32(base: u64, offset: u64) -> u32 {
    // SAFETY: the caller's.
    unsafe { core::ptr::read_volatile((base + offset) as usize as *const u32) }
}

pub(crate) fn read_msr(register: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: callers name MSRs this processor has (checked by CPUID first
    // for the SVM ones).
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") register,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    low as u64 | (high as u64) << 32
}

/// # Safety
/// The caller knows what the new value of `register` does.
pub(crate) unsafe fn write_msr(register: u32, value: u64) {
    // SAFETY: the caller's.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") register,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
}
