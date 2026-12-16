//! Linux `.ko` drivers loaded as they are. A module built for Debian's
//! 6.12.107+deb13-amd64 kernel (the one the Linux guest runs) is an ELF
//! relocatable object: its sections are placed in executable memory, its
//! relocations applied, and every kernel function it calls is resolved
//! against `export` - the part of the Linux kernel API AerOS provides. A
//! module that needs anything AerOS lacks is refused with the list of what
//! is missing, before any of its code runs. Module code runs with its own
//! per-CPU area in GS (stack protector canary at %gs:40), one call at a time.

use alloc::string::String;
use alloc::vec::Vec;

use crate::memory::FrameAllocator;
use crate::sync::TicketLock;

/// The kernel whose modules this loader accepts (`vermagic=` prefix):
/// struct layouts and calling conventions are only known for this one.
const VERMAGIC: &str = "6.12.107+deb13-amd64 ";
const MAX_IMAGE: usize = 32 << 20;
const MAX_SECTIONS: usize = 4096;
const MAX_SYMBOLS: usize = 1 << 18;
const MAX_LOADED: u64 = 64 << 20;
/// Missing symbol names kept for the report.
const MISSING_SHOWN: usize = 12;

const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_NOBITS: u32 = 8;
const SHF_ALLOC: u64 = 2;
const SHN_ABS: u16 = 0xfff1;
const SHN_COMMON: u16 = 0xfff2;

/// Why a module was refused; its fields are shown through `Debug` in the log.
#[derive(Debug)]
#[allow(dead_code)]
pub enum Error {
    /// Not an x86-64 ELF relocatable object, or a header is inconsistent.
    Malformed(&'static str),
    /// Built for a different kernel (its `vermagic`).
    WrongKernel,
    /// Calls kernel functions AerOS doesn't provide: how many, and the
    /// first few names.
    Missing(usize, Vec<String>),
    /// A relocation kind this loader doesn't handle.
    Relocation(u32),
    /// A relocated value doesn't fit its field (the module landed too far
    /// from what it calls).
    OutOfRange,
    NoMemory,
    NotExecutable,
    NoInit,
}

#[derive(Clone, Copy)]
struct Section {
    kind: u32,
    flags: u64,
    offset: usize,
    size: usize,
    link: u32,
    info: u32,
    align: u64,
    name: u32,
    /// Where it goes in the loaded image (allocated sections only).
    placed: Option<usize>,
}

/// What `inspect` learned from a module, before anything is loaded.
pub struct Plan {
    sections: Vec<Section>,
    symtab: usize,
    span: usize,
    pub name: String,
}

fn read<T: Copy>(bytes: &[u8], offset: usize) -> Option<T> {
    let end = offset.checked_add(core::mem::size_of::<T>())?;
    let slice = bytes.get(offset..end)?;
    // SAFETY: `slice` holds `size_of::<T>()` bytes; T is plain data.
    Some(unsafe { core::ptr::read_unaligned(slice.as_ptr() as *const T) })
}

fn c_string(bytes: &[u8], offset: usize) -> Option<&str> {
    let tail = bytes.get(offset..)?;
    let end = tail.iter().position(|&byte| byte == 0)?;
    core::str::from_utf8(tail.get(..end)?).ok()
}

/// Checks a module's headers, sections, symbols and `.modinfo`, and lays
/// out its allocated sections. Reads nothing outside `image`.
pub fn inspect(image: &[u8]) -> Result<Plan, Error> {
    let bad = Error::Malformed;
    if image.len() > MAX_IMAGE {
        return Err(bad("too large"));
    }
    if image.get(..4) != Some(b"\x7fELF") || image.get(4) != Some(&2) || image.get(5) != Some(&1) {
        return Err(bad("not a 64-bit little-endian ELF file"));
    }
    if read::<u16>(image, 16) != Some(1) || read::<u16>(image, 18) != Some(62) {
        return Err(bad("not an x86-64 relocatable object"));
    }
    let section_offset = read::<u64>(image, 40).ok_or(bad("header"))? as usize;
    let entry_size = read::<u16>(image, 58).ok_or(bad("header"))? as usize;
    let count = read::<u16>(image, 60).ok_or(bad("header"))? as usize;
    let names_index = read::<u16>(image, 62).ok_or(bad("header"))? as usize;
    if entry_size != 64 || count == 0 || count > MAX_SECTIONS || names_index >= count {
        return Err(bad("section table"));
    }
    let mut sections = Vec::with_capacity(count);
    for index in 0..count {
        let at = index
            .checked_mul(64)
            .and_then(|offset| offset.checked_add(section_offset))
            .ok_or(bad("section table"))?;
        let field = |offset: usize| read::<u64>(image, at + offset).ok_or(bad("section table"));
        let section = Section {
            name: read::<u32>(image, at).ok_or(bad("section table"))?,
            kind: read::<u32>(image, at + 4).ok_or(bad("section table"))?,
            flags: field(8)?,
            offset: field(24)? as usize,
            size: field(32)? as usize,
            link: read::<u32>(image, at + 40).ok_or(bad("section table"))?,
            info: read::<u32>(image, at + 44).ok_or(bad("section table"))?,
            align: field(48)?,
            placed: None,
        };
        if section.kind != SHT_NOBITS
            && section.size != 0
            && section
                .offset
                .checked_add(section.size)
                .is_none_or(|end| end > image.len())
        {
            return Err(bad("section outside the file"));
        }
        sections.push(section);
    }
    let names = sections[names_index];
    let section_name = |section: &Section| {
        c_string(image, names.offset.saturating_add(section.name as usize)).unwrap_or("")
    };
    let mut span = 0usize;
    for section in sections.iter_mut() {
        if section.flags & SHF_ALLOC == 0 || section.size == 0 {
            continue;
        }
        let align = section.align.clamp(1, 4096) as usize;
        if !align.is_power_of_two() {
            return Err(bad("section alignment"));
        }
        let start = span.checked_next_multiple_of(align).ok_or(bad("layout"))?;
        span = start.checked_add(section.size).ok_or(bad("layout"))?;
        if span as u64 > MAX_LOADED {
            return Err(bad("too large"));
        }
        section.placed = Some(start);
    }
    let symtab = sections
        .iter()
        .position(|section| section.kind == SHT_SYMTAB)
        .ok_or(bad("no symbol table"))?;
    let table = sections[symtab];
    if table.link as usize >= count || table.size / 24 > MAX_SYMBOLS {
        return Err(bad("symbol table"));
    }
    let mut vermagic = false;
    let mut name = String::new();
    if let Some(info) = sections
        .iter()
        .find(|section| section_name(section) == ".modinfo")
    {
        let bytes = image
            .get(info.offset..info.offset.saturating_add(info.size))
            .unwrap_or(&[]);
        for entry in bytes.split(|&byte| byte == 0) {
            let Ok(entry) = core::str::from_utf8(entry) else {
                continue;
            };
            if let Some(value) = entry.strip_prefix("vermagic=") {
                vermagic = value.starts_with(VERMAGIC);
            } else if let Some(value) = entry.strip_prefix("name=") {
                name = value.chars().take(56).collect();
            }
        }
    }
    if !vermagic {
        return Err(Error::WrongKernel);
    }
    Ok(Plan {
        sections,
        symtab,
        span,
        name,
    })
}

/// Resolves every symbol (undefined ones through `export`) to an address in
/// an image loaded at `base`; the missing names, if any.
fn resolve(image: &[u8], plan: &Plan, base: u64) -> Result<Vec<u64>, Error> {
    let bad = Error::Malformed;
    let table = plan.sections[plan.symtab];
    let strings = plan.sections[table.link as usize];
    let count = table.size / 24;
    let mut values = Vec::with_capacity(count);
    let mut missing = 0usize;
    let mut shown = Vec::new();
    for index in 0..count {
        let at = table.offset + index * 24;
        let name_offset = read::<u32>(image, at).ok_or(bad("symbol"))? as usize;
        let section = read::<u16>(image, at + 6).ok_or(bad("symbol"))?;
        let value = read::<u64>(image, at + 8).ok_or(bad("symbol"))?;
        let address = match section {
            0 if index == 0 => 0,
            0 => {
                let name = c_string(image, strings.offset.saturating_add(name_offset))
                    .ok_or(bad("symbol name"))?;
                match super::kmod_api::export(name) {
                    Some(address) => address,
                    None => {
                        missing += 1;
                        if shown.len() < MISSING_SHOWN {
                            shown.push(String::from(name));
                        }
                        0
                    }
                }
            }
            SHN_ABS => value,
            SHN_COMMON => return Err(bad("common symbol")),
            index => match plan
                .sections
                .get(index as usize)
                .and_then(|section| section.placed)
            {
                Some(start) => base
                    .checked_add(start as u64)
                    .and_then(|address| address.checked_add(value))
                    .ok_or(bad("symbol value"))?,
                // In a section that isn't loaded (debug info, .modinfo):
                // only an error if something loaded refers to it.
                None => u64::MAX,
            },
        };
        values.push(address);
    }
    if missing > 0 {
        return Err(Error::Missing(missing, shown));
    }
    Ok(values)
}

/// Applies the relocations of every loaded section to `memory` (the image
/// at `base`).
fn relocate(
    image: &[u8],
    plan: &Plan,
    values: &[u64],
    memory: &mut [u8],
    base: u64,
) -> Result<(), Error> {
    let bad = Error::Malformed;
    for rela in plan
        .sections
        .iter()
        .filter(|section| section.kind == SHT_RELA)
    {
        let Some(target) = plan.sections.get(rela.info as usize) else {
            return Err(bad("relocation target"));
        };
        let Some(start) = target.placed else {
            continue;
        };
        if rela.link as usize != plan.symtab {
            return Err(bad("relocation symbols"));
        }
        for entry in 0..rela.size / 24 {
            let at = rela.offset + entry * 24;
            let offset = read::<u64>(image, at).ok_or(bad("relocation"))? as usize;
            let info = read::<u64>(image, at + 8).ok_or(bad("relocation"))?;
            let addend = read::<i64>(image, at + 16).ok_or(bad("relocation"))?;
            let symbol = *values
                .get((info >> 32) as usize)
                .ok_or(bad("relocation symbol"))?;
            if symbol == u64::MAX {
                return Err(bad("relocation against an unloaded section"));
            }
            let kind = info as u32;
            let width = match kind {
                1 | 24 => 8,
                2 | 4 | 10 | 11 => 4,
                0 => continue,
                other => return Err(Error::Relocation(other)),
            };
            if offset
                .checked_add(width)
                .is_none_or(|end| end > target.size)
            {
                return Err(bad("relocation outside its section"));
            }
            let place = start + offset;
            let here = base + place as u64;
            let value = symbol.wrapping_add(addend as u64);
            let bytes: [u8; 8] = match kind {
                1 => value.to_le_bytes(),
                24 => value.wrapping_sub(here).to_le_bytes(),
                2 | 4 => {
                    let relative = value.wrapping_sub(here) as i64;
                    i32::try_from(relative).map_err(|_| Error::OutOfRange)?;
                    relative.to_le_bytes()
                }
                10 => {
                    u32::try_from(value).map_err(|_| Error::OutOfRange)?;
                    value.to_le_bytes()
                }
                _ => {
                    i32::try_from(value as i64).map_err(|_| Error::OutOfRange)?;
                    value.to_le_bytes()
                }
            };
            memory
                .get_mut(place..place + width)
                .ok_or(bad("relocation"))?
                .copy_from_slice(&bytes[..width]);
        }
    }
    Ok(())
}

/// Checks a module without loading it: well formed, built for this kernel
/// and every symbol it needs provided. Its `.modinfo` name.
pub fn check(image: &[u8]) -> Result<String, Error> {
    let plan = inspect(image)?;
    resolve(image, &plan, 0x4000_0000)?;
    Ok(plan.name)
}

/// A module placed in memory and linked, ready for its init function.
pub struct Loaded {
    pub name: String,
    pub base: u64,
    pub size: usize,
    init: u64,
}

/// Places, links and makes executable the module in `image`. Nothing in it
/// has run yet.
pub fn load(image: &[u8], frames: &mut FrameAllocator) -> Result<Loaded, Error> {
    let plan = inspect(image)?;
    let pages = (plan.span.max(1) as u64).div_ceil(4096);
    // Its own 2 MiB block, so making it executable opens nothing else.
    let base = frames
        .allocate_contiguous(pages.next_multiple_of(512), 512)
        .ok_or(Error::NoMemory)?
        .address();
    // `-mcmodel=kernel` code reaches what it calls with 32-bit fields.
    if base + plan.span as u64 >= 1 << 31 {
        return Err(Error::OutOfRange);
    }
    // SAFETY: fresh, identity-mapped frames that nothing else uses.
    let memory = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, plan.span) };
    memory.fill(0);
    for section in &plan.sections {
        if let (Some(start), true) = (section.placed, section.kind != SHT_NOBITS) {
            let source = image
                .get(section.offset..section.offset + section.size)
                .ok_or(Error::Malformed("section"))?;
            memory
                .get_mut(start..start + section.size)
                .ok_or(Error::Malformed("section"))?
                .copy_from_slice(source);
        }
    }
    let values = resolve(image, &plan, base)?;
    relocate(image, &plan, &values, memory, base)?;
    let init = find_init(image, &plan, &values).ok_or(Error::NoInit)?;
    crate::arch::paging::make_kernel_executable(frames, base, base + plan.span as u64)
        .ok_or(Error::NotExecutable)?;
    Ok(Loaded {
        name: plan.name,
        base,
        size: plan.span,
        init,
    })
}

fn find_init(image: &[u8], plan: &Plan, values: &[u64]) -> Option<u64> {
    let table = plan.sections[plan.symtab];
    let strings = plan.sections[table.link as usize];
    (0..table.size / 24).find_map(|index| {
        let at = table.offset + index * 24;
        let name = c_string(image, strings.offset + read::<u32>(image, at)? as usize)?;
        let section = read::<u16>(image, at + 6)?;
        if name != "init_module" || section == 0 {
            return None;
        }
        values
            .get(index)
            .copied()
            .filter(|&address| address != u64::MAX)
    })
}

/// Runs the module's init function in its Linux context; its result
/// (0 = the driver started).
pub fn start(module: &Loaded) -> i32 {
    // SAFETY: `init` is the relocated, executable `init_module` of a module
    // that resolved every symbol; it takes nothing and returns an int.
    let init: extern "sysv64" fn() -> i32 = unsafe { core::mem::transmute(module.init) };
    in_linux_context(|| init())
}

// --- Linux context: GS points at a per-CPU area while module code runs ---

const GS_BASE: u32 = 0xc000_0101;

#[repr(C, align(4096))]
struct PerCpu([u64; 512]);

static mut LINUX_PERCPU: PerCpu = PerCpu([0; 512]);
/// One caller at a time inside module code (it shares `LINUX_PERCPU`).
static CALLS: TicketLock<()> = TicketLock::new(());

fn read_msr(register: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: GS_BASE exists on every x86-64 CPU; reading it has no effect.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags));
    }
    (u64::from(high) << 32) | u64::from(low)
}

/// # Safety
/// `value` must be a GS base the kernel can run with until it is put back.
unsafe fn write_msr(register: u32, value: u64) {
    // SAFETY: the caller's contract.
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") register, in("eax") value as u32,
            in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
    }
}

/// Stands in for Linux's `current` task: zeroed, big enough for a
/// `task_struct`, so code that peeks at it reads zeros.
#[repr(C, align(64))]
struct FakeTask([u8; 16 << 10]);
static mut CURRENT_TASK: FakeTask = FakeTask([0; 16 << 10]);

pub(crate) fn current_task_address() -> u64 {
    core::ptr::addr_of!(CURRENT_TASK) as u64
}

fn in_linux_context<R>(call: impl FnOnce() -> R) -> R {
    let _one = CALLS.lock();
    let area = core::ptr::addr_of_mut!(LINUX_PERCPU);
    // SAFETY: only touched under `CALLS`; slot 5 is %gs:40, the stack
    // protector's canary, which must not change while module code runs;
    // `pcpu_hot.current_task` is the stand-in task.
    unsafe {
        if (*area).0[5] == 0 {
            (*area).0[5] = crate::random::next_u64() | 1;
        }
        (*area).0[super::kmod_api::PCPU_HOT as usize / 8] = current_task_address();
    }
    super::kmod_api::tick();
    let saved = read_msr(GS_BASE);
    // SAFETY: AerOS's kernel code doesn't use GS outside system call entry
    // (which never happens from here); the old base is put back below.
    unsafe { write_msr(GS_BASE, area as u64) };
    let result = call();
    // SAFETY: restores the base read above.
    unsafe { write_msr(GS_BASE, saved) };
    result
}

#[cfg(feature = "boot-test")]
static TEST_MODULE: &[u8] = include_bytes!("../../assets/kmod/hello.ko");
#[cfg(feature = "boot-test")]
static CORE_MODULE: &[u8] = include_bytes!("../../assets/kmod/aeros_core.ko");
#[cfg(feature = "boot-test")]
static PCI_MODULE: &[u8] = include_bytes!("../../assets/kmod/aeros_pci.ko");

/// The stand-in module (tools/kmod-test) built with Debian's flags loads,
/// links and runs: it allocates, prints, calls through a retpoline thunk
/// and stores 42.
#[cfg(feature = "boot-test")]
pub fn self_test(frames: &mut FrameAllocator) -> (bool, i32, u64) {
    let module = match load(TEST_MODULE, frames) {
        Ok(module) => module,
        Err(error) => {
            crate::serial::format(format_args!("AEROS_KMOD_LOAD error={error:?}\n"));
            return (false, i32::MIN, 0);
        }
    };
    let result = start(&module);
    crate::serial::format(format_args!(
        "AEROS_KMOD module={} bytes={}\n",
        module.name, module.size
    ));
    // The module's exported `aeros_kmod_test_result`, found by name.
    let address = symbol_address(TEST_MODULE, &module, "aeros_kmod_test_result").unwrap_or(0);
    // SAFETY: an int inside the loaded module's image.
    let stored = (address != 0).then(|| unsafe { (address as *const i32).read_volatile() });
    let refused = matches!(inspect(&TEST_MODULE[..64]), Err(Error::Malformed(_)));
    let core = run_core(frames);
    crate::serial::format(format_args!("AEROS_KMOD_CORE result={core:?}\n"));
    let pci = run_named(PCI_MODULE, "aeros_pci_result", frames);
    crate::serial::format(format_args!("AEROS_KMOD_PCI result={pci:?}\n"));
    (
        result == 0 && stored == Some(42) && refused && core == Some(67) && pci == Some(3),
        result,
        module.base,
    )
}

/// tools/kmod-test/kbuild/aeros_core.ko, built by Kbuild against Debian's
/// headers: lists, kzalloc, mutex, spinlock, msleep/udelay, jiffies,
/// snprintf/kstrdup/strcmp, a module parameter, a timer, work, delayed work,
/// a completion and a wait queue. 10 x its sum (6) + its events (7) if it ran.
#[cfg(feature = "boot-test")]
fn run_core(frames: &mut FrameAllocator) -> Option<i32> {
    run_named(CORE_MODULE, "aeros_core_result", frames)
}

/// Loads and starts `image`; its int `result` if its init succeeded.
/// tools/kmod-test/kbuild/aeros_pci.ko drives QEMU's `edu` device: probe,
/// BAR mapping, ID and liveness registers, remove (3 when all ran).
#[cfg(feature = "boot-test")]
fn run_named(image: &[u8], result: &str, frames: &mut FrameAllocator) -> Option<i32> {
    let module = match load(image, frames) {
        Ok(module) => module,
        Err(error) => {
            crate::serial::format(format_args!("AEROS_KMOD error={error:?}\n"));
            return None;
        }
    };
    let code = start(&module);
    let address = symbol_address(image, &module, result)?;
    crate::serial::format(format_args!("AEROS_KMOD {} init={code}\n", module.name));
    // SAFETY: an int inside the loaded module's image.
    (code == 0).then(|| unsafe { (address as *const i32).read_volatile() })
}

#[cfg(feature = "boot-test")]
fn symbol_address(image: &[u8], module: &Loaded, wanted: &str) -> Option<u64> {
    let plan = inspect(image).ok()?;
    let table = plan.sections[plan.symtab];
    let strings = plan.sections[table.link as usize];
    (0..table.size / 24).find_map(|index| {
        let at = table.offset + index * 24;
        let name = c_string(image, strings.offset + read::<u32>(image, at)? as usize)?;
        let section = plan.sections.get(read::<u16>(image, at + 6)? as usize)?;
        if name != wanted {
            return None;
        }
        Some(module.base + section.placed? as u64 + read::<u64>(image, at + 8)?)
    })
}

/// Fuzz round (rule 12): corrupted modules are refused, never a panic.
#[cfg(feature = "boot-test")]
pub fn fuzz_inspect(bytes: &[u8]) {
    if let Ok(plan) = inspect(bytes) {
        let _ = resolve(bytes, &plan, 0x4000_0000);
    }
}

#[cfg(feature = "boot-test")]
pub fn fuzz_seed() -> &'static [u8] {
    TEST_MODULE
}

#[cfg(feature = "boot-test")]
pub fn core_seed() -> &'static [u8] {
    CORE_MODULE
}
