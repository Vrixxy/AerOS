//! Linux drivers in AerOS. The C side (kernel/linux: Linux-shaped headers and
//! the functions behind them, plus the drivers) is built by build.rs into one
//! position-independent ELF module. It is loaded here at boot and handed
//! `LinuxOps`, the few AerOS services everything on the C side is built on.

use crate::driver_lock::{self, locked, locked_for};
use core::alloc::Layout;
use core::cell::UnsafeCell;

use crate::memory::FrameAllocator;
use crate::pci::{PciDevice, PciInventory};
use crate::serial;

static MODULE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/aeros-linux.elf"));

const OPS_VERSION: usize = 12;
const MAX_DMA_BUFFERS: usize = 256;
const LOG_BYTES: usize = 128 * 1024;
const MAX_DEVICES: usize = 64;

#[repr(C)]
struct LinuxOps {
    version: usize,
    log: extern "sysv64" fn(*const u8, usize),
    alloc: extern "sysv64" fn(usize, usize) -> *mut u8,
    free: extern "sysv64" fn(*mut u8),
    nanoseconds: extern "sysv64" fn() -> u64,
    pci_count: extern "sysv64" fn() -> usize,
    pci_get: extern "sysv64" fn(usize, *mut PciInfo) -> i32,
    pci_read: extern "sysv64" fn(u32, u32, u32) -> u32,
    pci_write: extern "sysv64" fn(u32, u32, u32, u32),
    map_mmio: extern "sysv64" fn(u64, u64) -> *mut u8,
    virt_to_phys: extern "sysv64" fn(*const u8) -> u64,
    acpi_table: extern "sysv64" fn(*const u8, *mut usize) -> *const u8,
    framebuffer: extern "sysv64" fn(*mut u64, *mut u64) -> i32,
    dma_alloc: extern "sysv64" fn(usize, *mut u64) -> *mut u8,
    dma_free: extern "sysv64" fn(*mut u8),
    dma_allow: extern "sysv64" fn(u64, usize) -> i32,
    firmware: extern "sysv64" fn(*const u8, *mut usize) -> *const u8,
    page_alloc: extern "sysv64" fn(u64) -> u64,
    page_free: extern "sysv64" fn(u64, u64),
    options: extern "sysv64" fn() -> u64,
    map_pages: extern "sysv64" fn(*const u64, usize, i32) -> *mut u8,
    unmap_pages: extern "sysv64" fn(*mut u8),
    screen_size: extern "sysv64" fn(*mut u32, *mut u32),
    display: extern "sysv64" fn(*mut u8, u32, u32, u32) -> i32,
    user_copy: extern "sysv64" fn(*mut u8, *const u8, usize, i32) -> i32,
    ram_pages: extern "sysv64" fn() -> u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PciInfo {
    bus: u8,
    slot: u8,
    function: u8,
    revision: u8,
    vendor: u16,
    device: u16,
    subsystem_vendor: u16,
    subsystem_device: u16,
    class_code: u32,
    irq_line: u32,
    bars: [u64; 6],
    bar_sizes: [u64; 6],
    bar_flags: [u32; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Report {
    pub initcalls: u32,
    pub initcall_failures: u32,
    pub drivers: u32,
    pub bound: u32,
    poll: Option<extern "sysv64" fn()>,
    backlight: Option<extern "sysv64" fn(u32) -> i32>,
    vblank: Option<extern "sysv64" fn(i32) -> i64>,
    gpu_glass_buffers: Option<extern "sysv64" fn(*mut *mut u32, *mut *mut u32) -> u32>,
    gpu_glass: Option<extern "sysv64" fn(*const GlassArgs) -> i32>,
    gpu_frame: Option<extern "sysv64" fn(u32, *mut *mut u32, *mut u64) -> i32>,
    gpu_present: Option<extern "sysv64" fn(u64, u32, *const Area, u32) -> i32>,
    cursor_image: Option<extern "sysv64" fn(*const u32, u32) -> i32>,
    cursor_move: Option<extern "sysv64" fn(i32, i32, i32) -> i32>,
    drm_open: Option<extern "sysv64" fn(u32) -> i32>,
    drm_ioctl: Option<extern "sysv64" fn(i32, u32, u64) -> i64>,
    drm_close: Option<extern "sysv64" fn(i32) -> i32>,
    drm_minors: Option<extern "sysv64" fn(*mut DrmMinor, i32) -> i32>,
    guest_ioctl: Option<extern "sysv64" fn(i32, u32, u64) -> i64>,
    drm_map: Option<MapFn>,
    drm_unmap: Option<extern "sysv64" fn(i32)>,
    drm_share: Option<ShareFn>,
}

type ShareFn = extern "sysv64" fn(i32, i32, u32, *mut u64) -> i32;
type MapFn = extern "sysv64" fn(i32, u64, u64, *mut u64, *mut i32) -> i32;

/// One registered DRM minor (lib/drm_bridge.c `aeros_drm_minor`): type 0 is
/// a primary node (cardN), 2 a render node (renderD128+N).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DrmMinor {
    pub minor: u32,
    pub kind: u32,
    pub pci: u32,
    pub bus: u32,
    pub devfn: u32,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u32,
    pub driver: [u8; 32],
}

impl DrmMinor {
    pub const EMPTY: Self = Self {
        minor: 0,
        kind: 0,
        pci: 0,
        bus: 0,
        devfn: 0,
        vendor: 0,
        device: 0,
        subsystem_vendor: 0,
        subsystem_device: 0,
        revision: 0,
        driver: [0; 32],
    };

    pub fn driver_name(&self) -> &str {
        let end = self
            .driver
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.driver.len());
        core::str::from_utf8(&self.driver[..end]).unwrap_or("")
    }
}

/// One glass job for the GPU (kernel/linux/gpu/glass.c's `glass_args`):
/// the capture is `width` x `height` pixels from (`left`, `top`), the result
/// covers the area (`ax`, `ay`, `aw`, `ah`) in frame coordinates.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GlassArgs {
    pub input: u64,
    pub output: u64,
    pub width: i32,
    pub height: i32,
    pub radius: i32,
    pub left: i32,
    pub top: i32,
    pub ax: i32,
    pub ay: i32,
    pub aw: i32,
    pub ah: i32,
    pub sx: i32,
    pub sy: i32,
    pub sw: i32,
    pub sh: i32,
    pub radii: [i32; 4],
    pub splay: i32,
    pub bend: i32,
    pub spread: i32,
    pub gain: i32,
    pub lift: i32,
    pub rim: i32,
    pub shade: i32,
    pub light_x: i32,
    pub light_y: i32,
    pub intensity: i32,
    pub tint: [i32; 4],
    pub saturation: i32,
    pub brightness: i32,
    pub noise_alpha: i32,
    pub seed: u32,
    pub crystal: [i32; 4],
    pub pointer: [i32; 3],
    pub swell_reach: i32,
    pub glow_reach: i32,
    /// The frame's GPU address when the glass is drawn in place (0: into
    /// the result buffer), and its stride in pixels.
    pub frame: u64,
    pub frame_stride: i32,
}

static GPU_GLASS_BUFFERS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static GPU_GLASS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The GPU's glass source and result buffers, when the Radeon draws glass.
pub fn gpu_glass_buffers() -> Option<(&'static mut [u32], &'static mut [u32])> {
    let address = GPU_GLASS_BUFFERS.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 {
        return None;
    }
    // SAFETY: the module's `aeros_gpu_glass_buffers`, set by `initialize`.
    let buffers: extern "sysv64" fn(*mut *mut u32, *mut *mut u32) -> u32 =
        unsafe { core::mem::transmute(address) };
    let (mut source, mut result) = (core::ptr::null_mut(), core::ptr::null_mut());
    let pixels = locked(0, || buffers(&mut source, &mut result)) as usize;
    if pixels == 0 || source.is_null() || result.is_null() {
        GPU_GLASS_BUFFERS.store(0, core::sync::atomic::Ordering::Release);
        return None;
    }
    // SAFETY: two separate GPU buffers of `pixels` words each, mapped for the
    // CPU, used only on the desktop thread between glass jobs.
    Some(unsafe {
        (
            core::slice::from_raw_parts_mut(source, pixels),
            core::slice::from_raw_parts_mut(result, pixels),
        )
    })
}

/// `/dev/dri` for programs: the module's open/ioctl/close.
struct DrmFns([core::sync::atomic::AtomicUsize; 4]);

impl DrmFns {
    fn store(&self, open: usize, ioctl: usize, close: usize, minors: usize) {
        for (slot, value) in self.0.iter().zip([open, ioctl, close, minors]) {
            slot.store(value, core::sync::atomic::Ordering::Release);
        }
    }

    fn get(&self, index: usize) -> usize {
        self.0[index].load(core::sync::atomic::Ordering::Acquire)
    }
}

static DRM_FNS: DrmFns = DrmFns([
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
    core::sync::atomic::AtomicUsize::new(0),
]);

/// The registered DRM minors (up to `out.len()`); how many were written.
pub fn drm_minors(out: &mut [DrmMinor]) -> usize {
    let address = DRM_FNS.get(3);
    if address == 0 {
        return 0;
    }
    // SAFETY: the module's `aeros_drm_minors`, set by `initialize`.
    let list: extern "sysv64" fn(*mut DrmMinor, i32) -> i32 =
        unsafe { core::mem::transmute(address) };
    let count = locked(0, || list(out.as_mut_ptr(), out.len() as i32));
    (count.max(0) as usize).min(out.len())
}

/// Opens DRM minor `minor` (card N = N, renderD128+N = 128 + N) for a
/// program: a handle, or a negative errno.
pub fn drm_open(minor: u32) -> i32 {
    let address = DRM_FNS.get(0);
    if address == 0 {
        return -19;
    }
    // SAFETY: the module's `aeros_drm_open`, set by `initialize`.
    let open: extern "sysv64" fn(u32) -> i32 = unsafe { core::mem::transmute(address) };
    locked_for(1, -16, || open(minor))
}

/// Runs a DRM ioctl for the calling program (its memory is the user side
/// of every copy); the result or a negative errno.
pub fn drm_ioctl(handle: i32, command: u32, argument: u64) -> i64 {
    let address = DRM_FNS.get(1);
    if address == 0 {
        return -9;
    }
    // SAFETY: the module's `aeros_drm_ioctl`, set by `initialize`.
    let ioctl: extern "sysv64" fn(i32, u32, u64) -> i64 = unsafe { core::mem::transmute(address) };
    locked_for(command, -16, || ioctl(handle, command, argument))
}

pub fn drm_close(handle: i32) {
    let address = DRM_FNS.get(2);
    if address != 0 {
        // SAFETY: the module's `aeros_drm_close`, set by `initialize`.
        let close: extern "sysv64" fn(i32) -> i32 = unsafe { core::mem::transmute(address) };
        locked_for(2, 0, || close(handle));
    }
}

/// The same for the Linux guest (lib/drm_bridge.c `aeros_guest_ioctl`).
struct GuestFns {
    ioctl: extern "sysv64" fn(i32, u32, u64) -> i64,
    map: MapFn,
    unmap: extern "sysv64" fn(i32),
    share: ShareFn,
}

/// What a guest call told `user_copy`: only touched with `ENTRY` held.
struct GuestCall {
    /// The program's page tables; 0 while no guest call runs.
    cr3: core::sync::atomic::AtomicU64,
    /// The address a copy failed at.
    missing: core::sync::atomic::AtomicU64,
}

static GUEST_FNS: crate::sync::TicketLock<Option<GuestFns>> = crate::sync::TicketLock::new(None);
static GUEST_CALL: GuestCall = GuestCall {
    cr3: core::sync::atomic::AtomicU64::new(0),
    missing: core::sync::atomic::AtomicU64::new(0),
};

/// The guest should ask again shortly: AerOS is using the chip itself.
const GUEST_BUSY: i64 = -512;

/// The laptop chip's render node, once its driver runs.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn render_minor() -> Option<DrmMinor> {
    static FOUND: crate::sync::TicketLock<Option<DrmMinor>> = crate::sync::TicketLock::new(None);
    let mut found = FOUND.lock();
    if found.is_none() && GUEST_FNS.lock().is_some() {
        let mut minors = [DrmMinor::default(); 8];
        let count = drm_minors(&mut minors);
        *found = minors[..count]
            .iter()
            .find(|minor| minor.kind == 2 && minor.pci == 1)
            .copied();
    }
    *found
}

/// Runs an ioctl for a program of the guest, whose page tables are at `cr3`:
/// the result, and the address the guest has to bring in when it is -EFAULT.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn guest_ioctl(cr3: u64, handle: i32, command: u32, argument: u64) -> (i64, u64) {
    let Some(ioctl) = GUEST_FNS.lock().as_ref().map(|fns| fns.ioctl) else {
        return (-19, 0);
    };
    let _held = match driver_lock::try_for(command) {
        Ok(held) => held,
        Err(true) => return (-5, 0),
        Err(false) => return (GUEST_BUSY, 0),
    };
    GUEST_CALL.missing.store(0, Relaxed);
    GUEST_CALL.cr3.store(cr3, Relaxed);
    let result = ioctl(handle, command, argument);
    GUEST_CALL.cr3.store(0, Relaxed);
    let missing = GUEST_CALL.missing.load(Relaxed);
    note_refusal(command, result, missing);
    (result, missing)
}

/// Logs the first refused guest requests. Time running out (-62) and memory
/// to bring in first are everyday answers.
fn note_refusal(command: u32, result: i64, missing: u64) {
    static NOTED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if result >= 0 || result == -62 || (result == -14 && missing != 0) {
        return;
    }
    if NOTED.fetch_add(1, Relaxed) < 40 {
        log_line(format_args!(
            "AEROS_GUEST_GPU request={command:#x} result={result}"
        ));
    }
}

/// Pins the buffer at `offset` and writes where its pages are into `frames`:
/// a cookie for `drm_unmap` and whether it is cached memory.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn drm_map(handle: i32, offset: u64, frames: &mut [u64]) -> Result<(i32, bool), i64> {
    let map = GUEST_FNS.lock().as_ref().map(|fns| fns.map).ok_or(-19i64)?;
    let mut cached = 0;
    let pages = frames.len() as u64;
    let cookie = locked_for(4, -16, || {
        map(handle, offset, pages, frames.as_mut_ptr(), &mut cached)
    });
    if cookie < 0 {
        return Err(i64::from(cookie));
    }
    Ok((cookie, cached != 0))
}

#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn drm_unmap(cookie: i32) {
    if let Some(unmap) = GUEST_FNS.lock().as_ref().map(|fns| fns.unmap) {
        locked_for(5, (), || unmap(cookie));
    }
}

/// What `drm_share` does (lib/drm_bridge.c `aeros_drm_share`).
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
#[derive(Clone, Copy)]
pub enum Share {
    /// Keeps a buffer of one open under a number for the others.
    Give = 0,
    /// A handle for the buffer with this number.
    Take = 1,
    /// Lets the buffer with this number go.
    End = 2,
}

/// Passes a buffer between the guest's programs: the number or handle, and
/// the size of a buffer given.
#[cfg_attr(not(feature = "linux-guest"), allow(dead_code))]
pub fn drm_share(what: Share, handle: i32, number: u32) -> (i64, u64) {
    let Some(share) = GUEST_FNS.lock().as_ref().map(|fns| fns.share) else {
        return (-19, 0);
    };
    let mut size = 0;
    let result = locked_for(6, -16, || share(what as i32, handle, number, &mut size));
    (i64::from(result), size)
}

/// The module's copy_to_user/copy_from_user during a program's ioctl:
/// checked against the calling process's window (SMAP-aware), or against the
/// guest program's page tables.
extern "sysv64" fn user_copy(to: *mut u8, from: *const u8, length: usize, to_user: i32) -> i32 {
    if length == 0 {
        return 0;
    }
    #[cfg(feature = "linux-guest")]
    {
        let cr3 = GUEST_CALL.cr3.load(Relaxed);
        if cr3 != 0 {
            let (address, buffer) = if to_user != 0 {
                (to as u64, from.cast_mut())
            } else {
                (from as u64, to)
            };
            return match crate::svm::guest_user_copy(cr3, address, buffer, length, to_user != 0) {
                Ok(()) => 0,
                Err(missing) => {
                    GUEST_CALL.missing.store(missing, Relaxed);
                    -14
                }
            };
        }
    }
    let done = if to_user != 0 {
        // SAFETY: `from` is the module's own buffer of `length` bytes.
        let source = unsafe { core::slice::from_raw_parts(from, length) };
        crate::arch::user::copy_to_user(to as u64, source)
    } else {
        // SAFETY: `to` is the module's own buffer of `length` bytes.
        let destination = unsafe { core::slice::from_raw_parts_mut(to, length) };
        crate::arch::user::copy_from_user(from as u64, destination)
    };
    if done { 0 } else { -14 }
}

static GPU_FRAME_FN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static GPU_PRESENT_FN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
/// The frame shared with the GPU: CPU address, GPU address.
static GPU_FRAME_AT: crate::sync::TicketLock<(usize, u64)> = crate::sync::TicketLock::new((0, 0));

/// A `pixels`-pixel frame the GPU can read and write, once the display is
/// the Radeon's: its CPU and GPU addresses.
pub fn gpu_frame(pixels: usize) -> Option<(*mut u32, u64)> {
    let address = GPU_FRAME_FN.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 || pixels > u32::MAX as usize {
        return None;
    }
    // SAFETY: the module's `aeros_gpu_frame`, set by `initialize`.
    let frame: extern "sysv64" fn(u32, *mut *mut u32, *mut u64) -> i32 =
        unsafe { core::mem::transmute(address) };
    let (mut cpu, mut gpu) = (core::ptr::null_mut(), 0u64);
    if locked(-1, || frame(pixels as u32, &mut cpu, &mut gpu)) != 0 || cpu.is_null() || gpu == 0 {
        return None;
    }
    *GPU_FRAME_AT.lock() = (cpu as usize, gpu);
    Some((cpu, gpu))
}

/// The GPU address of the shared frame when `cpu` is its start.
pub fn gpu_frame_address(cpu: *const u32) -> Option<u64> {
    let (start, gpu) = *GPU_FRAME_AT.lock();
    (start != 0 && start == cpu as usize).then_some(gpu)
}

/// The GPU copies a finished frame to the screen; false (and AerOS copies
/// frames itself from then on) when it can't.
pub fn gpu_present(source: u64, stride: usize, areas: &[Area]) -> bool {
    let address = GPU_PRESENT_FN.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 {
        return false;
    }
    // SAFETY: the module's `aeros_gpu_present`, set by `initialize`.
    let present: extern "sysv64" fn(u64, u32, *const Area, u32) -> i32 =
        unsafe { core::mem::transmute(address) };
    let count = areas.len() as u32;
    if locked(-1, || present(source, stride as u32, areas.as_ptr(), count)) == 0 {
        return true;
    }
    GPU_PRESENT_FN.store(0, core::sync::atomic::Ordering::Release);
    false
}

static CURSOR_IMAGE_FN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static CURSOR_MOVE_FN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Puts a `size`x`size` premultiplied ARGB pointer on the display's cursor
/// plane; false when there is none (or more than one screen is lit).
pub fn cursor_image(argb: &[u32], size: usize) -> bool {
    let address = CURSOR_IMAGE_FN.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 || argb.len() < size * size {
        return false;
    }
    // SAFETY: the module's `aeros_display_cursor_image`, set by `initialize`.
    let image: extern "sysv64" fn(*const u32, u32) -> i32 =
        unsafe { core::mem::transmute(address) };
    let result = locked(-1, || image(argb.as_ptr(), size as u32));
    if result != 0 {
        log_line(format_args!("display: no hardware cursor ({result})"));
    }
    result == 0
}

/// Moves the cursor plane's top-left corner; false (and no more cursor
/// plane) when the commit fails.
pub fn cursor_move(x: i32, y: i32, visible: bool) -> bool {
    let address = CURSOR_MOVE_FN.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 {
        return false;
    }
    // SAFETY: the module's `aeros_display_cursor_move`, set by `initialize`.
    let set: extern "sysv64" fn(i32, i32, i32) -> i32 = unsafe { core::mem::transmute(address) };
    if locked(-1, || set(x, y, visible as i32)) == 0 {
        return true;
    }
    CURSOR_MOVE_FN.store(0, core::sync::atomic::Ordering::Release);
    false
}

static TAKEN_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Where the screen the desktop took over from the display driver lives.
pub fn display_address() -> Option<u64> {
    let address = TAKEN_AT.load(core::sync::atomic::Ordering::Acquire);
    (address != 0).then_some(address)
}

/// Draws glass on the CPU from now on.
pub fn disable_gpu_glass() {
    GPU_GLASS_BUFFERS.store(0, core::sync::atomic::Ordering::Release);
    GPU_GLASS.store(0, core::sync::atomic::Ordering::Release);
}

/// Runs a glass job on the GPU; false (and the GPU path off) on failure.
pub fn gpu_glass(args: &GlassArgs) -> bool {
    let address = GPU_GLASS.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 {
        return false;
    }
    // SAFETY: the module's `aeros_gpu_glass`, set by `initialize`.
    let run: extern "sysv64" fn(*const GlassArgs) -> i32 = unsafe { core::mem::transmute(address) };
    if locked(-1, || run(args)) == 0 {
        return true;
    }
    GPU_GLASS_BUFFERS.store(0, core::sync::atomic::Ordering::Release);
    false
}

static POLL: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static BACKLIGHT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static VBLANK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static VBLANK_MISSES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The first vblank seen (its count and time), and pictures per second.
static VBLANK_FIRST: crate::sync::TicketLock<(i64, u64)> = crate::sync::TicketLock::new((0, 0));
static REFRESH_HZ: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// How often the screen shows a new picture each second, once measured.
pub fn refresh_hz() -> Option<u32> {
    Some(REFRESH_HZ.load(Relaxed)).filter(|hz| (24..=500).contains(hz))
}

fn measure_refresh(count: i64) {
    const SPAN_NS: u64 = 1_000_000_000;
    if REFRESH_HZ.load(Relaxed) != 0 {
        return;
    }
    let now = crate::time::monotonic_nanoseconds();
    let mut first = VBLANK_FIRST.lock();
    let span = now.saturating_sub(first.1);
    if first.1 == 0 || count < first.0 || span > 4 * SPAN_NS {
        *first = (count, now);
    } else if span >= SPAN_NS {
        let shown = (count - first.0) as u64;
        let hz = (shown.saturating_mul(SPAN_NS) + span / 2) / span;
        REFRESH_HZ.store(hz.min(1_000) as u32, Relaxed);
    }
}

/// Waits for the taken-over screen's next vblank, so a frame copied in from
/// the top stays ahead of the scanout. Gives up after repeated timeouts.
/// `meanwhile` runs between looks at the screen, outside the module.
pub fn wait_vblank(mut meanwhile: impl FnMut()) -> bool {
    const TIMEOUT_NS: u64 = 20_000_000;
    let (address, poll) = (
        VBLANK.load(core::sync::atomic::Ordering::Acquire),
        POLL.load(core::sync::atomic::Ordering::Acquire),
    );
    if address == 0 || poll == 0 || VBLANK_MISSES.load(Relaxed) >= 5 {
        return false;
    }
    // SAFETY: the module's `aeros_display_vblank`, set by `initialize`.
    let vblank: extern "sysv64" fn(i32) -> i64 = unsafe { core::mem::transmute(address) };
    // SAFETY: the module's `aeros_linux_poll`, set by `initialize`.
    let poll: extern "sysv64" fn() = unsafe { core::mem::transmute(poll) };
    let first = locked(-1, || vblank(1));
    if first < 0 {
        return false;
    }
    let started = crate::time::monotonic_nanoseconds();
    let came = loop {
        // The counter moves when the module handles its interrupt.
        let count = locked(first, || {
            poll();
            vblank(0)
        });
        if count != first {
            measure_refresh(count);
            break true;
        }
        if crate::time::monotonic_nanoseconds().saturating_sub(started) > TIMEOUT_NS {
            break false;
        }
        meanwhile();
    };
    locked(0, || vblank(-1));
    if came {
        VBLANK_MISSES.store(0, Relaxed);
    } else if VBLANK_MISSES.fetch_add(1, Relaxed) == 4 {
        log_line(format_args!(
            "display: vblank waits time out, presenting unsynced"
        ));
    }
    came
}

/// Sets a Linux display driver's panel backlight; false when none has one.
pub fn set_backlight(percent: u32) -> bool {
    let address = BACKLIGHT.load(core::sync::atomic::Ordering::Acquire);
    if address == 0 {
        return false;
    }
    // SAFETY: the module's `aeros_set_backlight`, set by `initialize`.
    let set: extern "sysv64" fn(u32) -> i32 = unsafe { core::mem::transmute(address) };
    locked(-1, || set(percent)) == 0
}

/// Runs the Linux side's due timers, queued work and interrupt handlers;
/// the desktop loop calls this every pass.
pub fn poll() {
    let address = POLL.load(core::sync::atomic::Ordering::Acquire);
    if address != 0 {
        // SAFETY: the module's `aeros_linux_poll`, set by `initialize`.
        let poll: extern "sysv64" fn() = unsafe { core::mem::transmute(address) };
        locked((), || poll());
        let now = crate::time::monotonic_nanoseconds();
        if now.saturating_sub(SAVED_AT.load(Relaxed)) >= 2_000_000_000 {
            SAVED_AT.store(now, Relaxed);
            save_log();
        }
    }
}

use core::sync::atomic::Ordering::Relaxed;

/// While amdgpu is allowed to run, its lines are written to LINUX.LOG as it
/// goes, so a run on real hardware that hangs still leaves its last ones.
static SAVE_EACH_LINE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// A write per line made the driver's start a good deal slower.
const SAVE_WHILE_STARTING_NS: u64 = 250_000_000;
static SAVED_LENGTH: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static SAVED_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SAVE_FAILED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn save_log() {
    let log = LOG.lock();
    let (buffer, length) = &*log;
    if *length != 0 && *length != SAVED_LENGTH.load(Relaxed) {
        let saved = crate::fat::write_root_file(b"LINUX   LOG", &buffer[..*length]);
        if saved {
            SAVED_LENGTH.store(*length, Relaxed);
        } else if !SAVE_FAILED.swap(true, Relaxed) {
            serial::line("AEROS_LINUX_LOG saved=false");
        }
    }
}

struct Devices(UnsafeCell<([PciInfo; MAX_DEVICES], usize)>);

// SAFETY: filled once at boot, before the module runs, and only read after.
unsafe impl Sync for Devices {}

/// Everything the module printed, saved as LINUX.LOG on the boot partition
/// so a run on real hardware can be read back.
/// Written by the module (inside `locked`) and by AerOS's own lines (outside
/// it), so it has its own lock.
static LOG: crate::sync::TicketLock<([u8; LOG_BYTES], usize)> =
    crate::sync::TicketLock::new(([0; LOG_BYTES], 0));

/// The firmware framebuffer: address and size in bytes.
static SCREEN: crate::sync::TicketLock<(u64, u64)> = crate::sync::TicketLock::new((0, 0));

static ACPI: core::sync::atomic::AtomicPtr<crate::acpi::AcpiInfo> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

fn keep(bytes: &[u8]) {
    let mut log = LOG.lock();
    let (buffer, length) = &mut *log;
    let take = bytes.len().min(LOG_BYTES - *length);
    buffer[*length..*length + take].copy_from_slice(&bytes[..take]);
    *length += take;
}

static DEVICES: Devices = Devices(UnsafeCell::new(([PciInfo::ZERO; MAX_DEVICES], 0)));

impl PciInfo {
    const ZERO: Self = Self {
        bus: 0,
        slot: 0,
        function: 0,
        revision: 0,
        vendor: 0,
        device: 0,
        subsystem_vendor: 0,
        subsystem_device: 0,
        class_code: 0,
        irq_line: 0,
        bars: [0; 6],
        bar_sizes: [0; 6],
        bar_flags: [0; 6],
    };
}

/// Part of the screen for `gpu_present` (`struct aeros_area`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Area {
    pub fn new(x: usize, y: usize, width: usize, height: usize) -> Self {
        Self {
            x: x as u32,
            y: y as u32,
            width: width as u32,
            height: height as u32,
        }
    }
}

/// Where the module is in memory: its start and size.
#[cfg_attr(not(feature = "screen-log"), allow(dead_code))]
pub fn module_range() -> (u64, u64) {
    (MODULE_AT[0].load(Relaxed), MODULE_AT[1].load(Relaxed))
}

static MODULE_AT: [core::sync::atomic::AtomicU64; 2] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 2];

/// Adds one of AerOS's own lines to LINUX.LOG (saved with the next save).
pub fn log_line(arguments: core::fmt::Arguments<'_>) {
    let mut text: crate::shell::Text<160> = crate::shell::Text::new();
    let _ = core::fmt::Write::write_fmt(&mut text, arguments);
    keep(text.as_str().as_bytes());
    keep(b"\r\n");
}

extern "sysv64" fn log(text: *const u8, length: usize) {
    // SAFETY: the module passes a buffer of `length` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(text, length) };
    let line = core::str::from_utf8(bytes)
        .unwrap_or("<not utf-8>")
        .trim_end();
    serial::text("linux: ");
    serial::text(line);
    serial::text("\n");
    let ms = crate::time::monotonic_nanoseconds() / 1_000_000;
    let mut stamp: crate::shell::Text<24> = crate::shell::Text::new();
    let _ = core::fmt::Write::write_fmt(&mut stamp, format_args!("[{ms}] "));
    keep(stamp.as_str().as_bytes());
    keep(line.as_bytes());
    keep(b"\r\n");
    let now = crate::time::monotonic_nanoseconds();
    if SAVE_EACH_LINE.load(Relaxed)
        && now.saturating_sub(SAVED_AT.load(Relaxed)) >= SAVE_WHILE_STARTING_NS
    {
        SAVED_AT.store(now, Relaxed);
        save_log();
    }
}

extern "sysv64" fn alloc(size: usize, align: usize) -> *mut u8 {
    Layout::from_size_align(size.max(1), align.max(8))
        .ok()
        .and_then(|layout| crate::heap::HEAP.allocate(layout))
        .map_or(core::ptr::null_mut(), |pointer| pointer.as_ptr())
}

extern "sysv64" fn free(pointer: *mut u8) {
    if let Some(pointer) = core::ptr::NonNull::new(pointer) {
        let _ = crate::heap::HEAP.deallocate(pointer);
    }
}

extern "sysv64" fn nanoseconds() -> u64 {
    crate::time::monotonic_nanoseconds()
}

extern "sysv64" fn pci_count() -> usize {
    // SAFETY: see `Devices`.
    unsafe { (*DEVICES.0.get()).1 }
}

extern "sysv64" fn pci_get(index: usize, info: *mut PciInfo) -> i32 {
    // SAFETY: see `Devices`; the module passes room for one `PciInfo`.
    let (devices, count) = unsafe { &*DEVICES.0.get() };
    if index >= *count || info.is_null() {
        return 0;
    }
    unsafe { *info = devices[index] };
    1
}

fn split(bdf: u32) -> (u8, u8, u8) {
    ((bdf >> 8) as u8, ((bdf >> 3) & 0x1f) as u8, (bdf & 7) as u8)
}

/// PCI Express memory-mapped config space (the ACPI MCFG table): base,
/// first and last bus. Reaches all 4 KiB of a function's config space,
/// where amdgpu finds its extended capabilities.
static ECAM: crate::sync::TicketLock<Option<(u64, u8, u8)>> = crate::sync::TicketLock::new(None);

fn find_ecam(acpi: &crate::acpi::AcpiInfo) -> Option<(u64, u8, u8)> {
    // SAFETY: `find_table` checks the table; entries are read within it.
    let (address, length) = unsafe { crate::acpi::find_table(acpi, *b"MCFG") }?;
    let table = unsafe { core::slice::from_raw_parts(address as usize as *const u8, length) };
    let mut at = 44;
    while at + 16 <= length {
        let base = read::<u64>(table, at)?;
        let segment = read::<u16>(table, at + 8)?;
        let (first, last) = (table[at + 10], table[at + 11]);
        let size = (u64::from(last.saturating_sub(first)) + 1) << 20;
        if segment == 0 && crate::arch::paging::kernel_range_mapped(base, size) {
            return Some((base, first, last));
        }
        at += 16;
    }
    None
}

fn ecam_address(bdf: u32, offset: u32, bytes: u32) -> Option<*mut u8> {
    let (base, first, last) = (*ECAM.lock())?;
    let bus = (bdf >> 8) as u8;
    if bus < first || bus > last || offset + bytes > 4096 || !offset.is_multiple_of(bytes) {
        return None;
    }
    let address = base + (((bus - first) as u64) << 20) + (((bdf & 0xff) as u64) << 12);
    Some((address + offset as u64) as usize as *mut u8)
}

extern "sysv64" fn pci_read(bdf: u32, offset: u32, bytes: u32) -> u32 {
    if let Some(address) = ecam_address(bdf, offset, bytes) {
        // SAFETY: inside the mapped MCFG window, aligned to its size.
        return unsafe {
            match bytes {
                1 => core::ptr::read_volatile(address) as u32,
                2 => core::ptr::read_volatile(address as *const u16) as u32,
                _ => core::ptr::read_volatile(address as *const u32),
            }
        };
    }
    if offset >= 0x100 {
        return u32::MAX;
    }
    let (bus, slot, function) = split(bdf);
    crate::pci::config_read(bus, slot, function, offset as u16, bytes as u8) as u32
}

extern "sysv64" fn pci_write(bdf: u32, offset: u32, bytes: u32, value: u32) {
    if let Some(address) = ecam_address(bdf, offset, bytes) {
        // SAFETY: as in `pci_read`.
        unsafe {
            match bytes {
                1 => core::ptr::write_volatile(address, value as u8),
                2 => core::ptr::write_volatile(address as *mut u16, value as u16),
                _ => core::ptr::write_volatile(address as *mut u32, value),
            }
        }
        return;
    }
    if offset >= 0x100 {
        return;
    }
    let (bus, slot, function) = split(bdf);
    crate::pci::config_write(
        bus,
        slot,
        function,
        offset as u16,
        bytes as u8,
        value as u64,
    );
}

/// `ioremap`: an uncached mapping in the `vmap` window. The kernel's
/// identity map caches RAM, and an APU's "VRAM" is RAM set aside by the
/// firmware, which the GPU and its security processor read and write
/// without snooping the CPU's caches. Falls back to the identity map.
extern "sysv64" fn map_mmio(physical: u64, length: u64) -> *mut u8 {
    let offset = physical & 0xfff;
    let pages = (offset + length).div_ceil(4096) as usize;
    if length != 0 {
        let first = physical - offset;
        let frames: alloc::vec::Vec<u64> =
            (0..pages as u64).map(|page| first + page * 4096).collect();
        if let Some(address) = crate::arch::paging::vmap(&frames, true) {
            return (address + offset) as usize as *mut u8;
        }
    }
    physical as usize as *mut u8
}

extern "sysv64" fn virt_to_phys(address: *const u8) -> u64 {
    address as u64
}

extern "sysv64" fn acpi_table(signature: *const u8, length: *mut usize) -> *const u8 {
    let info = ACPI.load(core::sync::atomic::Ordering::Acquire);
    if info.is_null() || signature.is_null() {
        return core::ptr::null();
    }
    // SAFETY: the module passes a four-byte signature; `info` is the boot
    // ACPI description, which lives as long as the kernel.
    let name = unsafe { core::ptr::read_unaligned(signature as *const [u8; 4]) };
    match unsafe { crate::acpi::find_table(&*info, name) } {
        Some((address, size)) => {
            if !length.is_null() {
                unsafe { *length = size };
            }
            address as usize as *const u8
        }
        None => core::ptr::null(),
    }
}

extern "sysv64" fn framebuffer(base: *mut u64, size: *mut u64) -> i32 {
    let (address, length) = *SCREEN.lock();
    if address == 0 {
        return 0;
    }
    // SAFETY: the module passes room for both values.
    unsafe {
        *base = address;
        *size = length;
    }
    1
}

/// Memory handed out by `dma_alloc_coherent`, kept until it is freed.
static DMA: crate::sync::TicketLock<[Option<crate::memory::PageBuffer>; MAX_DMA_BUFFERS]> =
    crate::sync::TicketLock::new([const { None }; MAX_DMA_BUFFERS]);

extern "sysv64" fn dma_alloc(size: usize, physical: *mut u64) -> *mut u8 {
    let mut buffers = DMA.lock();
    let Some(slot) = buffers.iter_mut().find(|slot| slot.is_none()) else {
        return core::ptr::null_mut();
    };
    let Some(buffer) = crate::memory::PageBuffer::new(size) else {
        return core::ptr::null_mut();
    };
    let address = buffer.physical();
    if !crate::iommu::allow(address, size.div_ceil(4096) as u64) {
        return core::ptr::null_mut();
    }
    *slot = Some(buffer);
    if !physical.is_null() {
        // SAFETY: the module passes room for the address.
        unsafe { *physical = address };
    }
    address as usize as *mut u8
}

extern "sysv64" fn dma_free(cpu: *mut u8) {
    let mut buffers = DMA.lock();
    if let Some(slot) = buffers.iter_mut().find(|slot| {
        slot.as_ref()
            .is_some_and(|buffer| buffer.physical() == cpu as u64)
    }) {
        *slot = None;
    }
}

extern "sysv64" fn dma_allow(physical: u64, size: usize) -> i32 {
    let first = physical & !0xfff;
    let pages = (physical + size as u64 - first).div_ceil(4096);
    crate::iommu::allow(first, pages) as i32
}

/// Zeroed, device-reachable pages for `alloc_pages`, untracked here: the
/// token is the physical address with bit 0 saying which frame pool it
/// came from, and the module hands it back with the count to free it.
/// Pages the drivers hold: the graphics chip's buffers and their own.
static DRIVER_PAGES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn driver_bytes() -> u64 {
    DRIVER_PAGES.load(core::sync::atomic::Ordering::Relaxed) * 4096
}

extern "sysv64" fn page_alloc(pages: u64) -> u64 {
    let pages = pages.max(1);
    let Some(buffer) = crate::memory::PageBuffer::new((pages * 4096) as usize) else {
        return 0;
    };
    if !crate::iommu::allow(buffer.physical(), pages) {
        return 0;
    }
    let (address, _, primary) = buffer.into_raw();
    DRIVER_PAGES.fetch_add(pages, core::sync::atomic::Ordering::Relaxed);
    address | primary as u64
}

extern "sysv64" fn page_free(token: u64, pages: u64) {
    DRIVER_PAGES.fetch_sub(pages.max(1), core::sync::atomic::Ordering::Relaxed);
    // SAFETY: the token and count are what page_alloc returned and was given.
    drop(unsafe {
        crate::memory::PageBuffer::from_raw(token & !0xfff, pages.max(1), token & 1 != 0)
    });
}

/// FIRMWARE.PAK from the boot partition, read on the first request.
static FIRMWARE: crate::sync::TicketLock<(bool, Option<crate::memory::PageBuffer>)> =
    crate::sync::TicketLock::new((false, None));

extern "sysv64" fn firmware(name: *const u8, size: *mut usize) -> *const u8 {
    let mut pack = FIRMWARE.lock();
    if !pack.0 {
        pack.0 = true;
        pack.1 = crate::fat::root_file_size(b"FIRMWAREPAK").and_then(|length| {
            let mut buffer = crate::memory::PageBuffer::new(length as usize)?;
            crate::fat::read_root_file(b"FIRMWAREPAK", buffer.as_mut_slice())?;
            Some(buffer)
        });
    }
    let Some(buffer) = pack.1.as_ref() else {
        return core::ptr::null();
    };
    // SAFETY: the module passes a NUL-terminated name.
    let wanted = unsafe { core::ffi::CStr::from_ptr(name as *const core::ffi::c_char) }.to_bytes();
    let bytes = buffer.as_slice();
    if bytes.get(..4) != Some(b"AEFW") {
        return core::ptr::null();
    }
    let count = read::<u32>(bytes, 4).unwrap_or(0) as usize;
    for index in 0..count {
        let at = 8 + 64 * index;
        let Some(entry) = bytes.get(at..at + 64) else {
            break;
        };
        let length = entry[..56].iter().position(|&byte| byte == 0).unwrap_or(56);
        if &entry[..length] != wanted {
            continue;
        }
        let offset = read::<u32>(entry, 56).unwrap_or(0) as usize;
        let file_size = read::<u32>(entry, 60).unwrap_or(0) as usize;
        if offset
            .checked_add(file_size)
            .is_none_or(|end| end > bytes.len())
        {
            return core::ptr::null();
        }
        if !size.is_null() {
            // SAFETY: the module passes room for the size.
            unsafe { *size = file_size };
        }
        return bytes[offset..].as_ptr();
    }
    core::ptr::null()
}

/// Bit 0: amdgpu may drive the GPU (an `AMDGPU.ON` file on the boot
/// partition); bit 1: and its display core may take the screen over
/// (`AMDGPU.DC` as well); bit 2: the display self-test may take it when no GPU
/// did, onto a screen nobody sees (boot-test builds only).
extern "sysv64" fn options() -> u64 {
    let mut files = [crate::fat::FatFileEntry::EMPTY; 64];
    let count = crate::fat::list_root_files(&mut files);
    let has = |name: &[u8; 11]| files[..count].iter().any(|file| &file.name == name);
    let on = has(b"AMDGPU  ON ");
    u64::from(on)
        | (u64::from(on && has(b"AMDGPU  DC ")) << 1)
        | (u64::from(cfg!(feature = "boot-test")) << 2)
}

extern "sysv64" fn ram_pages() -> u64 {
    crate::sysmon::total_ram() / 4096
}

/// Linux's `vmap`: scattered pages at one address in a kernel window.
extern "sysv64" fn map_pages(frames: *const u64, count: usize, uncached: i32) -> *mut u8 {
    if frames.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: the module passes an array of `count` physical addresses.
    let frames = unsafe { core::slice::from_raw_parts(frames, count) };
    crate::arch::paging::vmap(frames, uncached != 0)
        .map_or(core::ptr::null_mut(), |address| address as usize as *mut u8)
}

extern "sysv64" fn unmap_pages(address: *mut u8) {
    let _ = crate::arch::paging::vunmap(address as u64);
}

/// The firmware screen's size, which the desktop keeps drawing at.
static SCREEN_SIZE: crate::sync::TicketLock<(u32, u32)> = crate::sync::TicketLock::new((0, 0));

/// A framebuffer a Linux display driver set a mode on, waiting for the
/// desktop to move to it: address, width, height, pitch in bytes.
static DISPLAY: crate::sync::TicketLock<Option<(u64, u32, u32, u32)>> =
    crate::sync::TicketLock::new(None);

extern "sysv64" fn screen_size(width: *mut u32, height: *mut u32) {
    let (w, h) = *SCREEN_SIZE.lock();
    // SAFETY: the module passes two writable u32s.
    unsafe {
        *width = w;
        *height = h;
    }
}

/// The firmware screen's row length in pixels, when it is XRGB8888.
static SCREEN_STRIDE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

extern "sysv64" fn display(pixels: *mut u8, width: u32, height: u32, pitch: u32) -> i32 {
    if pixels.is_null() {
        *DISPLAY.lock() = None;
        return 0;
    }
    let (w, h) = *SCREEN_SIZE.lock();
    if pixels.is_null() || width < w || height < h || !pitch.is_multiple_of(4) || pitch < width * 4
    {
        serial::format(format_args!(
            "AEROS_LINUX_DISPLAY taken=false {width}x{height} pitch={pitch} screen={w}x{h}\n"
        ));
        return -22;
    }
    *DISPLAY.lock() = Some((pixels as u64, width, height, pitch));
    let combined =
        crate::arch::paging::vmap_write_combine(pixels as u64, pitch as u64 * height as u64);
    let (firmware, _) = *SCREEN.lock();
    let stride = SCREEN_STRIDE.load(Relaxed);
    if firmware != 0 && stride >= w as usize {
        for row in 0..h as usize {
            // SAFETY: both screens hold at least `h` rows of `w` pixels.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (firmware as *const u32).add(row * stride),
                    pixels.add(row * pitch as usize) as *mut u32,
                    w as usize,
                );
            }
        }
    }
    serial::format(format_args!(
        "AEROS_LINUX_DISPLAY taken=true {width}x{height} pitch={pitch} screen={w}x{h} wc_pages={combined}\n"
    ));
    0
}

/// The screen a Linux display driver took over, once: the desktop draws
/// into it from then on (same size as before, XRGB8888).
pub fn take_display(
    current: crate::framebuffer::FrameBufferInfo,
) -> Option<crate::framebuffer::FrameBufferInfo> {
    let (address, _, height, pitch) = DISPLAY.lock().take()?;
    TAKEN_AT.store(address, core::sync::atomic::Ordering::Release);
    Some(crate::framebuffer::FrameBufferInfo {
        address: address as usize as *mut u32,
        size: pitch as usize * height as usize,
        width: current.width,
        height: current.height,
        stride: pitch as usize / 4,
        format: crate::framebuffer::PixelFormat::Bgr,
    })
}

static OPS: LinuxOps = LinuxOps {
    version: OPS_VERSION,
    log,
    alloc,
    free,
    nanoseconds,
    pci_count,
    pci_get,
    pci_read,
    pci_write,
    map_mmio,
    virt_to_phys,
    acpi_table,
    framebuffer,
    dma_alloc,
    dma_free,
    dma_allow,
    firmware,
    page_alloc,
    page_free,
    options,
    map_pages,
    unmap_pages,
    screen_size,
    display,
    user_copy,
    ram_pages,
};

/// A BAR's size, found the way the PCI spec says (write all ones, read the
/// mask back) with decoding switched off meanwhile.
fn bar_size(device: &PciDevice, index: usize) -> (u64, u32) {
    let (bus, slot, function) = (device.bus, device.slot, device.function);
    let offset = 0x10 + 4 * index as u16;
    let raw = device.bars[index];
    let io = raw & 1 != 0;
    let wide = !io && raw & 0b110 == 0b100;
    let flags = io as u32 | (wide as u32) << 1 | ((!io && raw & 8 != 0) as u32) << 2;
    let command = crate::pci::config_read(bus, slot, function, 4, 2);
    crate::pci::config_write(bus, slot, function, 4, 2, command & !3);
    crate::pci::config_write(bus, slot, function, offset, 4, 0xffff_ffff);
    let low = crate::pci::config_read(bus, slot, function, offset, 4);
    crate::pci::config_write(bus, slot, function, offset, 4, raw as u64);
    let mut mask = low & if io { !3 } else { !0xf };
    if wide {
        let high_raw = device.bars[index + 1] as u64;
        crate::pci::config_write(bus, slot, function, offset + 4, 4, 0xffff_ffff);
        let high = crate::pci::config_read(bus, slot, function, offset + 4, 4);
        crate::pci::config_write(bus, slot, function, offset + 4, 4, high_raw);
        mask |= high << 32;
    } else {
        mask |= 0xffff_ffff_0000_0000;
    }
    crate::pci::config_write(bus, slot, function, 4, 2, command);
    let size = if mask & 0xffff_ffff == 0 {
        0
    } else {
        (!mask).wrapping_add(1) & if wide { u64::MAX } else { 0xffff_ffff }
    };
    (size, flags)
}

fn collect(pci: &PciInventory) {
    // SAFETY: see `Devices`; the module isn't running yet.
    let (devices, count) = unsafe { &mut *DEVICES.0.get() };
    *count = 0;
    for device in pci.devices() {
        if *count == MAX_DEVICES || device.header_type & 0x7f != 0 {
            continue;
        }
        let subsystem = crate::pci::config_read(device.bus, device.slot, device.function, 0x2c, 4);
        let mut info = PciInfo {
            bus: device.bus,
            slot: device.slot,
            function: device.function,
            revision: device.revision,
            vendor: device.vendor,
            device: device.device,
            subsystem_vendor: subsystem as u16,
            subsystem_device: (subsystem >> 16) as u16,
            class_code: (device.class as u32) << 16
                | (device.subclass as u32) << 8
                | device.programming_interface as u32,
            irq_line: device.interrupt_line as u32,
            ..PciInfo::ZERO
        };
        let mut index = 0;
        while index < 6 {
            let raw = device.bars[index];
            let (size, flags) = if raw == 0 {
                (0, 0)
            } else {
                bar_size(device, index)
            };
            info.bars[index] = if flags & 1 != 0 {
                (raw & !3) as u64
            } else {
                crate::pci::bar_address(device, index as u8, 0).unwrap_or(0)
            };
            info.bar_sizes[index] = size;
            info.bar_flags[index] = flags;
            index += if flags & 2 != 0 { 2 } else { 1 };
        }
        devices[*count] = info;
        *count += 1;
    }
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const R_X86_64_RELATIVE: u32 = 8;

fn read<T: Copy>(bytes: &[u8], offset: usize) -> Option<T> {
    let end = offset.checked_add(core::mem::size_of::<T>())?;
    let slice = bytes.get(offset..end)?;
    // SAFETY: `slice` holds `size_of::<T>()` bytes; T is plain data.
    Some(unsafe { core::ptr::read_unaligned(slice.as_ptr() as *const T) })
}

/// Copies the module into fresh memory, applies its relocations and makes
/// it runnable. Returns the load base and the entry point.
fn place(frames: &mut FrameAllocator) -> Option<(u64, u64)> {
    let image = MODULE;
    if image.get(..4)? != b"\x7fELF" || read::<u16>(image, 16)? != 3 {
        return None;
    }
    let entry = read::<u64>(image, 24)?;
    let header_offset = read::<u64>(image, 32)? as usize;
    let header_count = read::<u16>(image, 56)? as usize;
    let mut span = 0u64;
    for index in 0..header_count {
        let at = header_offset + 56 * index;
        if read::<u32>(image, at)? == PT_LOAD {
            let end = read::<u64>(image, at + 16)?.checked_add(read::<u64>(image, at + 40)?)?;
            span = span.max(end);
        }
    }
    let pages = span.div_ceil(4096);
    // Its own 2 MiB-aligned block, so making it executable doesn't open up
    // anything else that shares a large page with it.
    let base = frames
        .allocate_contiguous(pages.next_multiple_of(512), 512)?
        .address();
    // SAFETY: fresh, identity-mapped frames that nothing else uses.
    let memory = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, span as usize) };
    memory.fill(0);
    let mut dynamic = None;
    for index in 0..header_count {
        let at = header_offset + 56 * index;
        let kind = read::<u32>(image, at)?;
        let offset = read::<u64>(image, at + 8)? as usize;
        let address = read::<u64>(image, at + 16)? as usize;
        let file_size = read::<u64>(image, at + 32)? as usize;
        if kind == PT_LOAD {
            memory
                .get_mut(address..address + file_size)?
                .copy_from_slice(image.get(offset..offset + file_size)?);
        } else if kind == PT_DYNAMIC {
            dynamic = Some(address);
        }
    }
    let (mut rela, mut rela_size, mut rela_entry) = (0usize, 0usize, 24usize);
    if let Some(mut at) = dynamic {
        loop {
            let tag = read::<u64>(memory, at)?;
            let value = read::<u64>(memory, at + 8)? as usize;
            match tag {
                0 => break,
                DT_RELA => rela = value,
                DT_RELASZ => rela_size = value,
                DT_RELAENT => rela_entry = value,
                _ => {}
            }
            at += 16;
        }
    }
    let mut at = rela;
    while at < rela + rela_size {
        let target = read::<u64>(memory, at)? as usize;
        let kind = read::<u64>(memory, at + 8)? as u32;
        let addend = read::<i64>(memory, at + 16)?;
        if kind != R_X86_64_RELATIVE {
            serial::format(format_args!(
                "AEROS_LINUX_DRIVERS unsupported relocation {kind}\n"
            ));
            return None;
        }
        let value = (base as i64).wrapping_add(addend) as u64;
        memory
            .get_mut(target..target + 8)?
            .copy_from_slice(&value.to_le_bytes());
        at += rela_entry;
    }
    match crate::arch::paging::make_kernel_executable(frames, base, base + span) {
        None => {
            serial::line("AEROS_LINUX_DRIVERS executable=false");
            return None;
        }
        Some(opened) if opened > 2 * 1024 * 1024 => serial::format(format_args!(
            "AEROS_LINUX_DRIVERS opened_page={opened:#x}
"
        )),
        Some(_) => {}
    }
    MODULE_AT[0].store(base, Relaxed);
    MODULE_AT[1].store(span, Relaxed);
    Some((base, base + entry))
}

/// Loads the Linux driver module and runs its drivers' init functions,
/// which bind to the PCI devices they support.
pub fn initialize(
    acpi: &crate::acpi::AcpiInfo,
    pci: &PciInventory,
    frames: &mut FrameAllocator,
    screen: crate::framebuffer::FrameBufferInfo,
) -> Option<Report> {
    *SCREEN.lock() = (screen.address as u64, screen.size as u64);
    *SCREEN_SIZE.lock() = (screen.width as u32, screen.height as u32);
    if matches!(screen.format, crate::framebuffer::PixelFormat::Bgr) {
        SCREEN_STRIDE.store(screen.stride, Relaxed);
    }
    ACPI.store(
        acpi as *const _ as *mut crate::acpi::AcpiInfo,
        core::sync::atomic::Ordering::Release,
    );
    *ECAM.lock() = find_ecam(acpi);
    SAVE_EACH_LINE.store(options() & 1 != 0, Relaxed);
    let vmap = crate::arch::paging::boot_state()
        .is_some_and(|state| crate::arch::paging::vmap_init(&state, frames))
        && crate::arch::paging::vmap_self_test();
    serial::format(format_args!("AEROS_LINUX_VMAP verified={vmap}\n"));
    collect(pci);
    let Some((base, entry)) = place(frames) else {
        serial::line("AEROS_LINUX_DRIVERS loaded=false");
        return None;
    };
    // SAFETY: `entry` is the module's `aeros_linux_entry`, now relocated
    // and executable; it follows the System V calling convention.
    let entry: extern "sysv64" fn(*const LinuxOps, *mut Report) -> i32 =
        unsafe { core::mem::transmute(entry as usize) };
    let mut report = Report::default();
    let result = entry(&OPS, &mut report);
    serial::format(format_args!(
        "AEROS_LINUX_DRIVERS loaded=true base={base:#x} size={} ecam={} result={result} initcalls={} failed={} drivers={} bound={}\n",
        MODULE.len(),
        ECAM.lock().is_some(),
        report.initcalls,
        report.initcall_failures,
        report.drivers,
        report.bound
    ));
    if result == 0
        && let Some(poll) = report.poll
    {
        POLL.store(poll as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let Some(backlight) = report.backlight
    {
        BACKLIGHT.store(backlight as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let Some(vblank) = report.vblank
    {
        VBLANK.store(vblank as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let (Some(buffers), Some(run)) = (report.gpu_glass_buffers, report.gpu_glass)
    {
        GPU_GLASS_BUFFERS.store(buffers as usize, core::sync::atomic::Ordering::Release);
        GPU_GLASS.store(run as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let (Some(frame), Some(present)) = (report.gpu_frame, report.gpu_present)
    {
        GPU_FRAME_FN.store(frame as usize, core::sync::atomic::Ordering::Release);
        GPU_PRESENT_FN.store(present as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let (Some(image), Some(set)) = (report.cursor_image, report.cursor_move)
    {
        CURSOR_IMAGE_FN.store(image as usize, core::sync::atomic::Ordering::Release);
        CURSOR_MOVE_FN.store(set as usize, core::sync::atomic::Ordering::Release);
    }
    if result == 0
        && let (Some(open), Some(ioctl), Some(close), Some(minors)) = (
            report.drm_open,
            report.drm_ioctl,
            report.drm_close,
            report.drm_minors,
        )
    {
        DRM_FNS.store(
            open as usize,
            ioctl as usize,
            close as usize,
            minors as usize,
        );
    }
    if result == 0
        && let (Some(ioctl), Some(map), Some(unmap), Some(share)) = (
            report.guest_ioctl,
            report.drm_map,
            report.drm_unmap,
            report.drm_share,
        )
    {
        *GUEST_FNS.lock() = Some(GuestFns {
            ioctl,
            map,
            unmap,
            share,
        });
    }
    SAVE_EACH_LINE.store(false, Relaxed);
    save_log();
    (result == 0).then_some(report)
}

/// The resolution of the screen the display driver took over, if it did.
pub fn display_mode() -> Option<(u32, u32)> {
    DISPLAY.lock().map(|(_, width, height, _)| (width, height))
}
