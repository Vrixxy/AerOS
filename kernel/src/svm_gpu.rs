// The laptop's graphics chip for the Linux guest (included into svm.rs's
// `linux` module): the guest's driver (tools/aeros-drm) passes each graphics
// ioctl on with VMMCALL, and AerOS runs it on its own amdgpu. Pointers in it
// stay the guest program's; they are read through the guest's page tables.

/// VMMCALL's RAX for these calls ("AERG").
const GPU_CALL: u64 = 0x4745_5241;
/// No single mapping is larger than a buffer may be (`GUEST_BUFFER_MAX`).
const GPU_MAP_PAGES: u64 = (512 << 20) / PAGE_SIZE;
/// AerOS keeps this much memory free of guest buffers.
const GPU_KEEP_FREE: u64 = 1 << 30;

/// One graphics call, copied out of the vCPU's registers.
#[derive(Clone, Copy)]
struct GpuCall {
    op: u64,
    args: [u64; 3],
    /// The calling program's page tables.
    cr3: u64,
}

use crate::linux::Share;

use super::gpu_space::{GPU_BASE, GPU_STEP, GpuMap, GpuWindow, copy_by_tables, gpu_steps};

static GPU_WINDOW: crate::sync::TicketLock<GpuWindow> =
    crate::sync::TicketLock::new(GpuWindow::new());

/// Set while a vCPU runs guest code (unlike `IN_GUEST`, only its own core
/// clears it, after the guest really stopped).
static GUEST_RUNS: [core::sync::atomic::AtomicBool; NUM_VCPUS] =
    [const { core::sync::atomic::AtomicBool::new(false) }; NUM_VCPUS];
/// The vCPU has to forget its address translations before it runs again.
static FORGET: [core::sync::atomic::AtomicBool; NUM_VCPUS] =
    [const { core::sync::atomic::AtomicBool::new(false) }; NUM_VCPUS];

/// The last-level nested page table for the window's 2 MiB piece `index`,
/// made (all entries empty) on first use.
fn gpu_table(window: &mut GpuWindow, npt: u64, index: usize) -> Option<u64> {
    let known = *window.tables.get(index)?;
    if known != 0 {
        return Some(known);
    }
    let gpa = GPU_BASE + index as u64 * PAGE_2M;
    let table = crate::memory::primary_allocate(1, 1)?;
    // SAFETY: a page just allocated for this; the directory entries written
    // are in the VM's own nested tables, above everything RAM uses.
    unsafe {
        zero_region(table, PAGE_SIZE);
        let slot = (gpa >> 30) * 8;
        let mut directory = read_u64(npt + PAGE_SIZE, slot) & 0x000f_ffff_ffff_f000;
        if directory == 0 {
            directory = crate::memory::primary_allocate(1, 1)?;
            zero_region(directory, PAGE_SIZE);
            write_u64(npt + PAGE_SIZE, slot, directory | 0b111);
        }
        write_u64(directory, ((gpa >> 21) & 0x1ff) * 8, table | 0b111);
    }
    if let Some(entry) = window.tables.get_mut(index) {
        *entry = table;
    }
    Some(table)
}

/// Copies between AerOS and the guest program whose page tables are at `cr3`.
/// Fails with the address the guest first has to bring in or may not use.
pub(super) fn guest_user_copy(
    cr3: u64,
    address: u64,
    buffer: *mut u8,
    length: usize,
    to_guest: bool,
) -> Result<(), u64> {
    // Only pieces of the guest's own RAM are ever in `CHUNKS`.
    let host_of = |gpa: u64| -> Option<u64> {
        match CHUNKS
            .get((gpa / PAGE_2M) as usize)?
            .load(core::sync::atomic::Ordering::Acquire)
        {
            0 => None,
            host => Some(host + gpa % PAGE_2M),
        }
    };
    // SAFETY: `host_of` only names the guest's own RAM; `buffer` is the
    // caller's, of `length` bytes.
    unsafe { copy_by_tables(cr3, address, buffer, length, to_guest, host_of) }
}

/// Points the guest's pages at nothing (`scratch`) and waits until no vCPU
/// can still reach what was there. False if one didn't stop in time.
fn gpu_take_back(npt: u64, scratch: u64, map: &GpuMap, window: &mut GpuWindow) -> bool {
    use core::sync::atomic::Ordering::SeqCst;
    for page in 0..map.pages {
        let gpa = map.first as u64 * GPU_STEP + page * PAGE_SIZE;
        if let Some(table) = gpu_table(window, npt, (gpa / PAGE_2M) as usize) {
            // SAFETY: an entry of the VM's own nested page table.
            unsafe { write_u64(table, (gpa >> 12 & 0x1ff) * 8, scratch | 0b111) };
        }
    }
    {
        let _engine = ENGINE.lock();
        for (index, forget) in FORGET.iter().enumerate().take(active_vcpus()) {
            forget.store(true, SeqCst);
            kick(index);
        }
    }
    let until = crate::time::monotonic_nanoseconds().saturating_add(100_000_000);
    for index in 0..active_vcpus() {
        while GUEST_RUNS[index].load(SeqCst) && FORGET[index].load(SeqCst) {
            if crate::time::monotonic_nanoseconds() > until {
                return false;
            }
            core::hint::spin_loop();
        }
    }
    true
}

fn gpu_unmap_where(npt: u64, scratch: u64, wanted: impl Fn(&GpuMap) -> bool) -> bool {
    let mut window = GPU_WINDOW.lock();
    let mut any = false;
    while let Some(at) = window.maps.iter().position(&wanted) {
        let map = window.maps.swap_remove(at);
        any = true;
        // A buffer a stuck vCPU might still see is never given back.
        if gpu_take_back(npt, scratch, &map, &mut window) {
            crate::linux::drm_unmap(map.cookie);
            window.mark(map.first, gpu_steps(map.pages), false);
        }
    }
    any
}

/// Runs one graphics call (nothing held): the values for RAX and RBX.
fn gpu_call(call: GpuCall, npt: u64, scratch: u64) -> (u64, u64) {
    const INVALID: i64 = -22;
    let [first, second, third] = call.args;
    let handle = i32::try_from(first).unwrap_or(-1);
    let owned = || crate::syscall::guest_drm_owns(handle);
    let number = |value: u64| u32::try_from(value).unwrap_or(u32::MAX);
    let mut extra = 0;
    let result = match call.op {
        // Which chip, or none.
        0 => gpu_identity().map_or(-19, |id| i64::from(id[0]) | i64::from(id[1]) << 16),
        1 => match crate::linux::render_minor() {
            Some(minor) => i64::from(crate::syscall::guest_drm_open(minor.minor)),
            None => -19,
        },
        2 if owned() => {
            gpu_unmap_where(npt, scratch, |map| map.handle == handle);
            crate::syscall::guest_drm_close(handle);
            0
        }
        3 if owned() => {
            let command = second as u32;
            // Number 0x40 of DRM's: a new buffer.
            if command & 0xffff == 0x6440 && crate::memory::free_bytes() < GPU_KEEP_FREE {
                note_low_memory();
                -12
            } else {
                let (result, missing) = crate::linux::guest_ioctl(call.cr3, handle, command, third);
                extra = missing;
                result
            }
        }
        4 if owned() => match gpu_map(npt, handle, second, third) {
            Ok((gpa, cached)) => {
                extra = u64::from(cached);
                gpa as i64
            }
            Err(error) => error,
        },
        5 => {
            let step = first.checked_sub(GPU_BASE).map(|at| (at / GPU_STEP) as usize);
            if step.is_some()
                && gpu_unmap_where(npt, scratch, |map| Some(map.first) == step)
            {
                0
            } else {
                INVALID
            }
        }
        // Buffers its programs pass to each other.
        6 | 7 if owned() => {
            let what = if call.op == 6 { Share::Give } else { Share::Take };
            let (result, size) = crate::linux::drm_share(what, handle, number(second));
            extra = size;
            result
        }
        8 => crate::linux::drm_share(Share::End, -1, number(first)).0,
        _ => INVALID,
    };
    (result as u64, extra)
}

/// Says once that buffers are refused to keep `GPU_KEEP_FREE`.
fn note_low_memory() {
    static NOTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if !NOTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        crate::linux::log_line(format_args!(
            "AEROS_GUEST_GPU new buffers refused: only {} MiB of memory free",
            crate::memory::free_bytes() >> 20
        ));
    }
}

fn gpu_map(npt: u64, handle: i32, offset: u64, pages: u64) -> Result<(u64, bool), i64> {
    if pages == 0 || pages > GPU_MAP_PAGES || !offset.is_multiple_of(PAGE_SIZE) {
        return Err(-22);
    }
    let mut frames = alloc::vec::Vec::new();
    frames.try_reserve_exact(pages as usize).map_err(|_| -12i64)?;
    frames.resize(pages as usize, 0u64);
    let (cookie, cached) = crate::linux::drm_map(handle, offset, &mut frames)?;
    let mut window = GPU_WINDOW.lock();
    let Some(first) = window.take(gpu_steps(pages)) else {
        crate::linux::drm_unmap(cookie);
        return Err(-12);
    };
    // Bit 3 is AerOS's write-combining (PAT entry 1), as for its own screen.
    let flags = if cached { 0b111 } else { 0b1111 };
    for (page, frame) in frames.iter().enumerate() {
        let at = first as u64 * GPU_STEP + page as u64 * PAGE_SIZE;
        let Some(table) = gpu_table(&mut window, npt, (at / PAGE_2M) as usize) else {
            // The guest was not told of these pages yet: nobody used them.
            window.mark(first, gpu_steps(pages), false);
            crate::linux::drm_unmap(cookie);
            return Err(-12);
        };
        // SAFETY: an entry of the VM's own nested page table.
        unsafe { write_u64(table, (at >> 12 & 0x1ff) * 8, frame | flags) };
    }
    window.maps.push(GpuMap {
        handle,
        first,
        pages,
        cookie,
    });
    Ok((GPU_BASE + first as u64 * GPU_STEP, cached))
}

/// Vendor and device number of the chip the guest may use.
fn gpu_identity() -> Option<[u16; 2]> {
    if !DEDICATED.load(core::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let minor = crate::linux::render_minor()?;
    Some([minor.vendor, minor.device])
}

/// PCI header of the chip as the guest sees it: its name only, no registers.
fn gpu_pci_read_byte(offset: u16) -> u8 {
    let Some(minor) = crate::linux::render_minor().filter(|_| gpu_identity().is_some()) else {
        return 0xff;
    };
    match offset {
        0..=1 => minor.vendor.to_le_bytes()[usize::from(offset)],
        2..=3 => minor.device.to_le_bytes()[usize::from(offset - 2)],
        8 => minor.revision as u8,
        10 => 0x80, // display controller, not VGA
        11 => 0x03,
        44..=45 => minor.subsystem_vendor.to_le_bytes()[usize::from(offset - 44)],
        46..=47 => minor.subsystem_device.to_le_bytes()[usize::from(offset - 46)],
        _ => 0,
    }
}

impl Machine {
    /// The graphics call the guest just made, if VMMCALL was one. Only its
    /// kernel may ask.
    fn gpu_request(&self) -> Option<GpuCall> {
        // SAFETY: a field of this vCPU's own VMCB page.
        let privilege = unsafe { read_u8(self.vmcb, 0x4cb) };
        (privilege == 0 && self.vmcb_read(0x5f8) == GPU_CALL).then(|| GpuCall {
            op: self.gpr[0],
            args: [self.gpr[1], self.gpr[2], self.gpr[3]],
            cr3: self.vmcb_read(0x550),
        })
    }
}
