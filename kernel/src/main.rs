#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]
// Newer clippy versions know the second one.
#![allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]

mod ac97;
mod acp_mic;
mod acpi;
mod acpi_devices;
mod acpi_events;
mod acpi_ns;
mod aerfs;
#[cfg(feature = "boot-test")]
mod aerfs_test;
mod aero_commands;
mod aero_look;
mod aero_memory;
pub mod aerui;
mod ahci;
mod aml;
mod antivirus;
mod arch;
mod aslr;
mod audio;
mod audit;
mod auth;
mod bands;
mod battery;
mod bench;
mod block;
mod blockdev;
#[cfg(feature = "screen-log")]
mod bootscreen;
mod brain;
mod bthci;
mod btusb;
pub mod button;
mod capability;
mod clipboard;
mod compat;
mod cpufreq;
mod crash;
mod crc32;
mod datafs;
mod datapart;
mod deflate;
mod desktop;
mod driver_lock;
mod e1000;
mod ec;
mod ed25519;
mod elf;
mod fat;
#[cfg(feature = "boot-test")]
mod fat_crash;
mod fatfs;
#[cfg(feature = "boot-test")]
mod fatfs_crash;
mod firewall;
mod font;
mod framebuffer;
#[cfg(feature = "boot-test")]
mod fuzz;
mod guest_dmi;
mod hda;
mod heal;
mod heap;
mod i2c_touch;
mod image;
mod inflate;
mod initramfs;
mod initramfs_fonts;
mod initramfs_gnu;
mod initramfs_perl;
mod initramfs_python;
mod initramfs_terminfo;
mod installer;
mod ioapic;
mod iommu;
mod ip;
mod ipv6;
mod jpeg;
mod kernel_lock;
mod keyboard;
mod keymap;
mod kmod;
mod kmod_api;
mod kmod_files;
mod kmod_layout;
mod kmod_pci;
mod lesc;
#[cfg(feature = "linux-drivers")]
mod linux;
mod linuxspace;
mod loading;
mod logo;
mod measure;
mod memory;
mod microcode;
mod mounts;
mod mouse;
mod mt7921;
mod net;
mod nic;
#[cfg(any(feature = "linux-guest", feature = "boot-test"))]
mod ninep;
mod notify;
mod ntp;
mod nvme;
mod oom;
mod overlay;
mod partition;
mod pci;
#[cfg(feature = "boot-test")]
mod perf;
mod pkg;
#[cfg(feature = "boot-test")]
mod pkg_vectors;
mod png;
mod power;
mod process;
mod procfs;
mod pstate;
mod raid;
mod random;
mod rtc;
mod rtl8139;
mod rtl8168;
mod scheduler;
mod screenshot;
mod sdhci;
mod search_host;
mod seccomp;
mod serial;
mod services;
mod settings;
mod sfx;
mod shell;
mod slab;
mod sleep;
mod smp;
mod smpsched;
mod sockopt;
mod spell;
mod stackguard;
mod store;
mod svm;
mod swap;
mod sync;
mod syscall;
#[cfg(feature = "boot-test")]
mod syscall_fuzz_probe;
mod sysmon;
mod tcp;
mod tcpnet;
mod time;
mod timezone;
mod tls;
mod tlsnet;
mod tpm;
mod tpm_device;
mod trace;
mod truetype;
mod ucode;
mod udp;
mod uefi;
mod ui;
mod update;
mod vfs;
mod virtio;
mod virtio_blk;
mod virtio_gpu;
mod virtio_input;
mod virtio_modern;
mod virtio_net;
mod virtio_rng;
#[cfg(feature = "boot-test")]
mod vmx;
#[cfg(feature = "boot-test")]
mod vmx_logic;
mod volume;
mod web;
mod wifi_known;
mod wpa;
mod xhci;
mod zip;

use core::panic::PanicInfo;

extern crate alloc;

/// Routes `alloc` to the kernel heap.
struct KernelAllocator;

unsafe impl core::alloc::GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        heap::HEAP
            .allocate(layout)
            .map_or(core::ptr::null_mut(), |pointer| pointer.as_ptr())
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: core::alloc::Layout) {
        if let Some(pointer) = core::ptr::NonNull::new(pointer) {
            let _ = heap::HEAP.deallocate(pointer);
        }
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: KernelAllocator = KernelAllocator;

use arch::CpuInfo;
use framebuffer::FrameBuffer;
use memory::FrameAllocator;
use sync::TicketLock;
use uefi::{Handle, Status, SystemTable};

const VERSION: &str = env!("CARGO_PKG_VERSION");
static BOOT_PHASE: TicketLock<u8> = TicketLock::new(0);

/// Boot progress marker with the time since the kernel started.
fn stage(label: &str) {
    serial::format(format_args!(
        "AEROS_STAGE {} ms={}\n",
        label,
        time::monotonic_nanoseconds() / 1_000_000
    ));
    #[cfg(feature = "screen-log")]
    save_boot_log();
}

/// The latest serial output as BOOT.LOG on the boot partition, so a machine
/// that hangs without a serial port still shows how far it got.
#[cfg(feature = "screen-log")]
fn save_boot_log() {
    save_log(b"BOOT    LOG");
}

/// The latest serial output (up to 192 KiB) as `name` on the boot partition.
#[cfg(feature = "screen-log")]
fn save_log(name: &[u8; 11]) {
    static BUFFER: TicketLock<[u8; 192 * 1024]> = TicketLock::new([0; 192 * 1024]);
    let Some(mut buffer) = BUFFER.try_lock() else {
        return;
    };
    let length = serial::log_tail(&mut buffer[..]);
    let _ = fat::try_write_root_file(name, &buffer[..length]);
}

#[cfg(feature = "screen-log")]
static DESKTOP_STARTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Bumped by every pass of the desktop loop.
#[cfg(feature = "screen-log")]
pub static DESKTOP_HEARTBEAT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Runs on a spare processor for good. During boot, when the log stays
/// quiet for 15 seconds, and once the desktop runs, when its loop stops for
/// 15 seconds, it records which interrupts fired meanwhile and, through an
/// NMI, where the boot processor is, then saves BOOT.LOG.
#[cfg(feature = "screen-log")]
fn boot_watchdog(bsp_apic_id: u64) {
    use core::sync::atomic::Ordering;
    // Asleep between looks: a processor that spins for good takes battery,
    // and speed from the one it shares a core with.
    let ticking = smp::current_logical().is_some_and(|cpu| {
        arch::interrupts::TICK_ONLY_CPUS.fetch_or(1 << cpu, Ordering::AcqRel);
        arch::apic::start_timer(20)
    });
    let wait = |nanoseconds: u64| {
        let start = time::monotonic_nanoseconds();
        while time::monotonic_nanoseconds().wrapping_sub(start) < nanoseconds {
            if ticking {
                // SAFETY: waits for this processor's next interrupt; its timer runs.
                unsafe { core::arch::asm!("sti; hlt", options(nomem, nostack)) };
            } else {
                core::hint::spin_loop();
            }
        }
    };
    let base = uefi::image_base(efi_main as *const () as usize).unwrap_or(0);
    let progress = || {
        if DESKTOP_STARTED.load(Ordering::Acquire) {
            DESKTOP_HEARTBEAT.load(Ordering::Acquire)
        } else {
            serial::total_bytes()
        }
    };
    let mut last_bytes = progress();
    let mut saved_bytes = last_bytes;
    let mut quiet_since = time::monotonic_nanoseconds();
    let mut before = [0u64; 256];
    arch::interrupts::vector_counts(&mut before);
    let mut desktop_seconds = 0u32;
    loop {
        wait(1_000_000_000);
        let desktop = DESKTOP_STARTED.load(Ordering::Acquire);
        // One snapshot a minute into the desktop: what the devices did after
        // sign-in (pointer, battery, Wi-Fi) without waiting for a hang.
        if desktop {
            desktop_seconds += 1;
            if desktop_seconds == 60 {
                save_log(b"DESKTOP LOG");
            }
            if matches!(desktop_seconds, 20 | 60 | 120 | 240 | 480 | 900) || svm::linux_app_ended()
            {
                svm::linux_save_console();
            }
        }
        let bytes = progress();
        if bytes != last_bytes {
            last_bytes = bytes;
            quiet_since = time::monotonic_nanoseconds();
            arch::interrupts::vector_counts(&mut before);
            continue;
        }
        let quiet = time::monotonic_nanoseconds().wrapping_sub(quiet_since);
        // Three quiet seconds of boot: keep the newest output on disk, in case
        // this is a hang (stage saves alone miss whatever came after the
        // last). Not on the desktop, which writes its own files.
        if !desktop && quiet >= 3_000_000_000 && saved_bytes != bytes {
            save_boot_log();
            saved_bytes = bytes;
        }
        if quiet < 15_000_000_000 {
            continue;
        }
        arch::interrupts::arm_nmi_probe();
        let _ = arch::apic::send_nmi(bsp_apic_id as u32);
        wait(200_000_000);
        let (rip, flags) = arch::interrupts::nmi_probe().unwrap_or((0, 0));
        let mut counts = [0u64; 256];
        arch::interrupts::vector_counts(&mut counts);
        let mut top = [(0usize, 0u64); 5];
        for (vector, (now, then)) in counts.iter().zip(&before).enumerate() {
            let delta = now.wrapping_sub(*then);
            if let Some(slot) = top.iter().position(|(_, best)| delta > *best) {
                top.copy_within(slot..4, slot + 1);
                top[slot] = (vector, delta);
            }
        }
        serial::format(format_args!(
            "AEROS_WATCHDOG during={} quiet_s={} base={:#x} bsp_rip={:#x} bsp_if={} irqs={}:{} {}:{} {}:{} {}:{} {}:{}\n",
            if desktop { "desktop" } else { "boot" },
            quiet / 1_000_000_000,
            base,
            rip,
            (flags >> 9) & 1,
            top[0].0,
            top[0].1,
            top[1].0,
            top[1].1,
            top[2].0,
            top[2].1,
            top[3].0,
            top[3].1,
            top[4].0,
            top[4].1
        ));
        let mut stack = [0u64; 24];
        arch::interrupts::nmi_stack(&mut stack);
        serial::text("AEROS_WATCHDOG_STACK");
        for value in stack {
            if value > base as u64 && value < base as u64 + 0x40_0000 {
                serial::format(format_args!(" {value:#x}"));
            }
        }
        serial::text("\n");
        save_log(if desktop {
            b"DESKTOP LOG"
        } else {
            b"BOOT    LOG"
        });
        last_bytes = progress();
        quiet_since = time::monotonic_nanoseconds();
        before = counts;
    }
}

/// The framebuffer, recorded at boot so a panic can say what happened on
/// the screen (a machine without a serial port shows nothing otherwise).
struct PanicScreen(core::cell::UnsafeCell<Option<framebuffer::FrameBufferInfo>>);

// SAFETY: written once during single-threaded boot, read only by the panic
// handler.
unsafe impl Sync for PanicScreen {}

static PANIC_SCREEN: PanicScreen = PanicScreen(core::cell::UnsafeCell::new(None));

struct PanicText {
    bytes: [u8; 1024],
    len: usize,
}

impl core::fmt::Write for PanicText {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let take = text.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + take].copy_from_slice(&text.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

/// Paints the panic screen: the feather, what happened in plain words, the
/// error, and what to do next, all centered on black. Runs inside the panic
/// handler, so it takes no lock it cannot give up and needs no allocation.
fn show_panic_screen(info: &PanicInfo<'_>) {
    use core::fmt::Write;
    use core::sync::atomic::{AtomicBool, Ordering};
    static ENTERED: AtomicBool = AtomicBool::new(false);
    if ENTERED.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: see `PanicScreen`.
    let Some(screen) = (unsafe { *PANIC_SCREEN.0.get() }) else {
        return;
    };
    let mut frame = unsafe { FrameBuffer::new(screen) };
    frame.clear(framebuffer::Color::rgb(0, 0, 0));
    let (width, height) = (frame.width() as i32, frame.height() as i32);
    let logo_w = width * 17 / 100;
    let logo_h = logo::height_for(logo_w);
    aerui::Painter::new(&mut frame).draw_rgba_scaled(
        aerui::Rect::new(
            (width - logo_w) / 2,
            height * 21 / 100 - logo_h / 2,
            logo_w,
            logo_h,
        ),
        logo::rgba(),
        logo::WIDTH,
        logo::HEIGHT,
    );
    let fonts = font::FontCatalog::load();
    let Some(font) = fonts.ui().or(fonts.mono()) else {
        virtio_gpu::publish_panic(&frame);
        return;
    };
    let mut error = PanicText {
        bytes: [0; 1024],
        len: 0,
    };
    let _ = write!(error, "Error: {}", info.message());
    let error = match core::str::from_utf8(&error.bytes[..error.len]) {
        Ok(text) => text,
        Err(fault) => core::str::from_utf8(&error.bytes[..fault.valid_up_to()]).unwrap_or(""),
    };
    let mut place = PanicText {
        bytes: [0; 1024],
        len: 0,
    };
    if let Some(location) = info.location() {
        let _ = write!(place, "{}:{}", location.file(), location.line());
    }
    let place = core::str::from_utf8(&place.bytes[..place.len]).unwrap_or("");
    let title = (width / 40).clamp(16, 44);
    let body = (width / 54).clamp(13, 32);
    let white = framebuffer::Color::rgb(255, 255, 255);
    let dim = framebuffer::Color::rgb(150, 150, 150);
    let gap = height * 8 / 100;
    let mut y = height * 37 / 100;
    for offset in [0, 1] {
        let x = (width - font.text_width("AerOS ran into a problem", title)) / 2 + offset;
        font.draw(&mut frame, x, y, "AerOS ran into a problem", title, white);
    }
    y += gap;
    let paragraphs: [(&str, framebuffer::Color); 3] = [
        (
            "Something went wrong and AerOS had to stop. Anything you hadn't saved may be lost.",
            white,
        ),
        (error, white),
        (place, dim),
    ];
    let limit = width * 84 / 100;
    for (paragraph, color) in paragraphs {
        let mut rest = paragraph.trim();
        let mut lines = 0;
        while !rest.is_empty() && lines < 3 {
            let mut take = rest.len();
            while font.text_width(&rest[..take], body) > limit {
                take = rest[..take]
                    .rfind(' ')
                    .filter(|&space| space > 0)
                    .unwrap_or_else(|| {
                        let mut cut = take - 1;
                        while !rest.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        cut
                    });
            }
            if let Some(newline) = rest[..take].find('\n') {
                take = newline.max(1);
            }
            let line = rest[..take].trim_end();
            font.draw(
                &mut frame,
                (width - font.text_width(line, body)) / 2,
                y,
                line,
                body,
                color,
            );
            y += body * 3 / 2;
            lines += 1;
            rest = rest[take..].trim_start_matches([' ', '\n']);
        }
        if lines > 0 {
            y += gap - body * 3 / 2;
        }
    }
    for line in ["Your saved files should be safe.", "You may reboot now"] {
        font.draw(
            &mut frame,
            (width - font.text_width(line, body)) / 2,
            y,
            line,
            body,
            white,
        );
        y += gap;
    }
    virtio_gpu::publish_panic(&frame);
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    serial::format(format_args!("AEROS_PANIC {info}\n"));
    show_panic_screen(info);
    arch::halt_forever()
}

/// The SBAT record shim requires before it starts AerOS from its own boot
/// entry. Raise the `aeros` generation to revoke every older signed kernel.
#[used]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".sbat")]
pub static AEROS_SBAT: [u8; SBAT.len()] = *SBAT;
const SBAT: &[u8; 130] = b"sbat,1,SBAT Version,sbat,1,https://github.com/rhboot/shim/blob/main/SBAT.md\naeros,1,AerOS,aeros,1,https://github.com/Vrixxy/AerOS\n";

/// The bootstrap processor's kernel stack. `efi_main` runs the whole boot
/// sequence in one very large function, and the firmware's own stack (sized
/// for firmware, and mapped read-only just below it on some machines)
/// overflowed on it depending on the CPU count.
const BOOT_STACK_SIZE: usize = 8 * 1024 * 1024;

#[repr(align(4096))]
#[allow(dead_code)]
struct BootStack(core::cell::UnsafeCell<[u8; BOOT_STACK_SIZE]>);

unsafe impl Sync for BootStack {}

static BOOT_STACK: BootStack = BootStack(core::cell::UnsafeCell::new([0; BOOT_STACK_SIZE]));

/// Turns the IOMMU on, and leaves it on only if the boot disk reads back the
/// same sector through it.
fn enable_iommu() -> bool {
    if !iommu::present() {
        return false;
    }
    // Only proven under QEMU so far: on a real AMD laptop turning it on cut
    // the NVMe disk off (reads and writes failed until the next boot).
    let virtualized = core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0;
    if !virtualized {
        serial::line("AEROS_IOMMU_SKIPPED reason=real-hardware");
        return false;
    }
    let mut before = [0u8; 512];
    let readable = blockdev::read_sector(0, &mut before);
    if !iommu::enable() {
        return false;
    }
    let mut after = [0u8; 512];
    if readable && !(blockdev::read_sector(0, &mut after) && after == before) {
        iommu::disable();
        return false;
    }
    true
}

/// UEFI entry point: moves to `BOOT_STACK` and continues in `kernel_entry`
/// (both take the same two arguments in the Microsoft x64 convention).
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "efiapi" fn efi_main(_image: Handle, _table: *mut SystemTable) -> Status {
    core::arch::naked_asm!(
        "lea rax, [rip + {stack}]",
        "add rax, {size}",
        "and rax, -16",
        "mov rsp, rax",
        "sub rsp, 32",
        "call {entry}",
        "ud2",
        stack = sym BOOT_STACK,
        size = const BOOT_STACK_SIZE,
        entry = sym kernel_entry,
    )
}

/// This pointer is only right in a copied image if the copy's relocations
/// were applied: the boot report checks it.
static RELOCATION_MARKER: u8 = 0xa5;
static RELOCATION_SELF: &u8 = &RELOCATION_MARKER;

extern "efiapi" fn kernel_entry(image: Handle, table: *mut SystemTable) -> Status {
    // First of all, before anything has used the image data: move to a
    // random place and carry on from there.
    if let Some(entry) = unsafe { uefi::relocate(table, efi_main as *const () as usize) } {
        unsafe {
            core::arch::asm!(
                "jmp {entry}",
                entry = in(reg) entry,
                in("rcx") image,
                in("rdx") table,
                options(noreturn)
            );
        }
    }
    stackguard::randomize();
    *BOOT_PHASE.lock() = 1;
    serial::init();
    serial::format(format_args!("AEROS_BOOT version={VERSION}\n"));
    #[cfg(feature = "screen-log")]
    unsafe {
        uefi::console_print(table, "AerOS is starting...\r\n")
    };
    let relocation = uefi::relocation_report();
    let base = uefi::image_base(efi_main as *const () as usize).unwrap_or(0);
    let pointers_fixed = core::ptr::eq(RELOCATION_SELF, &RELOCATION_MARKER);
    serial::format(format_args!(
        "AEROS_KASLR relocated={} origin={:#x} base={:#x} aligned={} slots={} relocations={} entropy={} reason={} pointers_fixed={} verified={}\n",
        relocation.moved,
        relocation.origin,
        base,
        base.is_multiple_of(0x20_0000),
        relocation.slots,
        relocation.relocations,
        relocation.entropy,
        relocation.reason,
        pointers_fixed,
        pointers_fixed
            && (!relocation.moved || (base != relocation.origin && base.is_multiple_of(0x20_0000)))
    ));
    let shim_ready = (base != 0)
        .then(|| {
            // SAFETY: the first page of the running image (its headers).
            let headers = unsafe { core::slice::from_raw_parts(base as *const u8, 4096) };
            let pe = aslr::parse(headers)?;
            let sbat = pe.section(b".sbat")?;
            if sbat.rva.saturating_add(sbat.virtual_size) > pe.size_of_image {
                return Some(false);
            }
            // SAFETY: the .sbat section of the running image, inside it (checked above).
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    (base + sbat.rva) as *const u8,
                    sbat.virtual_size.min(64),
                )
            };
            Some(pe.shim_ready(bytes))
        })
        .flatten()
        .unwrap_or(false);
    serial::format(format_args!(
        "AEROS_SHIM_READY sbat_and_reloc={shim_ready} verified={shim_ready}\n"
    ));

    let fonts = font::FontCatalog::load();
    if let Some(mut phase) = BOOT_PHASE.try_lock() {
        *phase = 2;
    }
    serial::format(format_args!(
        "AEROS_FONTS ch_dom_round={} roboto_mono={}\n",
        fonts.ui_ready(),
        fonts.mono_ready()
    ));

    let boot = match unsafe { uefi::take_control(image, table) } {
        Ok(state) => state,
        Err(error) => {
            serial::format(format_args!(
                "AEROS_BOOT_ERROR stage={} status={:#x}\n",
                error.stage.as_str(),
                error.status
            ));
            return error.status;
        }
    };
    *BOOT_PHASE.lock() = 3;
    // SAFETY: single-threaded boot; the panic handler only reads it.
    unsafe { *PANIC_SCREEN.0.get() = Some(boot.framebuffer) };
    #[cfg(feature = "screen-log")]
    bootscreen::start(boot.framebuffer, fonts.mono().or(fonts.ui()));

    arch::disable_interrupts();
    let descriptors = arch::gdt::init();
    arch::interrupts::init();
    let interrupts_valid = arch::interrupts::self_test();
    let timer_ticks = arch::interrupts::timer_self_test(100, 4).unwrap_or(0);
    serial::format(format_args!(
        "AEROS_ARCH gdt={} idt={} kernel_cs={:#x} kernel_ds={:#x} user_cs={:#x} user_ds={:#x} tss={:#x}\n",
        descriptors.loaded,
        interrupts_valid,
        descriptors.kernel_code,
        descriptors.kernel_data,
        descriptors.user_code,
        descriptors.user_data,
        descriptors.task
    ));
    serial::format(format_args!(
        "AEROS_TIMER source=pit frequency_hz=100 ticks={} valid={}\n",
        timer_ticks,
        timer_ticks >= 4
    ));
    if !descriptors.loaded || !interrupts_valid || timer_ticks < 4 {
        serial::line("AEROS_ARCH_FAILURE");
        arch::halt_forever();
    }
    let cpu = CpuInfo::detect();
    kernel_lock::init_cpu_id(0, cpu.rdtscp);
    let fpu = arch::fpu::initialize(&cpu);
    if !fpu.verified {
        serial::line("AEROS_FPU_FAILURE");
        arch::halt_forever();
    }
    let syscall_entry = arch::syscall_entry::init(&cpu);
    if !syscall_entry.verified {
        serial::line("AEROS_SYSCALL_ENTRY_FAILURE");
        arch::halt_forever();
    }
    let acpi = unsafe { acpi::inspect(boot.rsdp) };
    sleep::configure(&acpi);
    let time = time::initialize(acpi.hpet_address);
    if !acpi.hpet_valid || !time.verified {
        serial::format(format_args!(
            "AEROS_HPET_DISCOVERY table={:#x} address={:#x} space={} width={} acpi_valid={} timer_valid={}\n",
            acpi.hpet_table,
            acpi.hpet_address,
            acpi.hpet_address_space,
            acpi.hpet_bit_width,
            acpi.hpet_valid,
            time.verified
        ));
        serial::line("AEROS_HPET_FAILURE");
        arch::halt_forever();
    }
    match time::tsc_hz() {
        Some(hz) => serial::format(format_args!("AEROS_CLOCK source=tsc hz={hz}\n")),
        None => serial::line("AEROS_CLOCK source=hpet hz=0"),
    }
    #[cfg(feature = "boot-test")]
    {
        let test = stackguard::self_test();
        let verified =
            test.cookie_random && test.instrumented && test.intact_passes && test.smash_detected;
        serial::format(format_args!(
            "AEROS_STACK_PROTECTOR cookie_random={} instrumented={} intact_passes={} smash_detected={} verified={}\n",
            test.cookie_random,
            test.instrumented,
            test.intact_passes,
            test.smash_detected,
            verified
        ));
        if !verified {
            serial::line("AEROS_STACK_PROTECTOR_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    let namespace = acpi_ns::initialize(&acpi);
    stage("acpi-namespace");
    let rtc = rtc::initialize();
    if !rtc.verified {
        serial::line("AEROS_RTC_FAILURE");
        arch::halt_forever();
    }
    let entropy = random::initialize(&cpu);
    if !entropy.verified {
        serial::line("AEROS_ENTROPY_FAILURE");
        arch::halt_forever();
    }
    let apic = arch::apic::initialize(acpi.local_apic_address);
    if !apic.verified {
        serial::line("AEROS_APIC_FAILURE");
        arch::halt_forever();
    }
    let ioapic = ioapic::initialize(&acpi, apic.id);
    if !ioapic.verified {
        serial::format(format_args!(
            "AEROS_IOAPIC_DIAGNOSTIC present={} address={:#x} redirections={} gsi_base={} timer_gsi={} ticks={}\n",
            ioapic.present,
            ioapic.address,
            ioapic.redirections,
            ioapic.gsi_base,
            ioapic.timer_gsi,
            ioapic.ticks
        ));
        serial::line("AEROS_IOAPIC_FAILURE");
        // Only the legacy timer's route is in doubt; devices still get theirs.
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let mut frames = FrameAllocator::from_map(&boot.memory);
    frames.track();
    sysmon::set_total_ram((boot.memory.usable_pages() + boot.memory.reclaimable_pages()) * 4096);
    let allocator_check = frames.self_test();
    let paging = match arch::paging::initialize(&mut frames, &cpu) {
        Some(state) => state,
        None => {
            serial::line("AEROS_PAGING_FAILURE");
            arch::halt_forever();
        }
    };
    scheduler::set_default_cr3(paging.root_physical);
    arch::paging::set_boot_state(&paging);
    let (loader_given, loader_kept) =
        arch::paging::take_loader_memory(&paging, &mut frames, &boot.memory);
    serial::format(format_args!(
        "AEROS_LOADER_MEMORY given_mib={} kept_mib={} verified={}\n",
        loader_given >> 8,
        loader_kept >> 8,
        loader_given > 0
    ));
    arch::paging::enable_write_combining();
    let framebuffer_write_combined = arch::paging::write_combine_framebuffer(
        boot.framebuffer.address as u64,
        boot.framebuffer.size as u64,
        &mut frames,
    );
    serial::format(format_args!(
        "AEROS_FRAMEBUFFER base={:#x} bytes={} {}x{} write_combined={framebuffer_write_combined}\n",
        boot.framebuffer.address as u64,
        boot.framebuffer.size,
        boot.framebuffer.width,
        boot.framebuffer.height
    ));
    // The desktop draws through its own write-combining mapping of the
    // screen; the cycle counts compare it with the identity map's speed.
    let desktop_framebuffer = {
        let mut info = boot.framebuffer;
        let mapped = arch::paging::map_write_combining(
            &paging,
            boot.framebuffer.address as u64,
            boot.framebuffer.size as u64,
            &mut frames,
        );
        let rows = 32.min(info.height);
        let first = (info.height - rows) * info.stride;
        let pixels = rows * info.stride;
        let time_writes = |base: *mut u32| {
            let start = unsafe { core::arch::x86_64::_rdtsc() };
            for index in first..first + pixels {
                unsafe { core::ptr::write_volatile(base.add(index), 0) };
            }
            unsafe { core::arch::x86_64::_mm_sfence() };
            unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(start)
        };
        let identity_cycles = time_writes(boot.framebuffer.address);
        let mapped_cycles = mapped.map_or(0, |address| time_writes(address as usize as *mut u32));
        serial::format(format_args!(
            "AEROS_FRAMEBUFFER_SPEED pixels={pixels} identity_cycles={identity_cycles} wc_cycles={mapped_cycles} mapped={}\n",
            mapped.is_some()
        ));
        if let Some(address) = mapped {
            info.address = address as usize as *mut u32;
        }
        info
    };
    let demand_paging_ready = arch::paging::demand_init(&paging, &mut frames);
    // Every process's pages (and the shared libraries a dynamically linked
    // program maps) come from this pool: a quarter of the memory, leaving at
    // least 128 MiB of what the frame allocator has to everything else (the
    // kernel heap, the hypervisor's guests), at least 16 MiB and at most
    // 1 GiB, gathered from as few blocks as the memory map allows.
    let usable_pages = boot.memory.usable_pages() + boot.memory.reclaimable_pages();
    let target = (usable_pages / 4)
        .min(frames.stats().free_pages.saturating_sub(32768))
        .clamp(4096, memory::POOL_MAX_PAGES as u64);
    let mut demand_pool_pages = 0u64;
    let mut chunk = 65536u64;
    while demand_pool_pages < target && chunk >= 1024 {
        let pages = chunk.min(target - demand_pool_pages);
        match frames.allocate_contiguous(pages, 1) {
            Some(block) if memory::add_global_block(block.address(), pages) => {
                demand_pool_pages += pages;
            }
            Some(block) => {
                frames.release_contiguous(block.address(), pages);
                break;
            }
            None => chunk /= 2,
        }
    }
    let demand_pool_installed = demand_pool_pages >= 4096;
    let demand_paging =
        demand_paging_ready && demand_pool_installed && arch::paging::demand_self_test();
    let demand_stats = arch::paging::demand_stats();
    serial::format(format_args!(
        "AEROS_DEMAND_PAGING ready={} pool_pages={} reserved={} committed={} faults={} verified={}\n",
        demand_paging_ready,
        demand_pool_pages,
        demand_stats.reserved_pages,
        demand_stats.committed_pages,
        demand_stats.faults_handled,
        demand_paging
    ));
    if !demand_paging {
        serial::line("AEROS_DEMAND_PAGING_FAILURE");
        arch::halt_forever();
    }
    let smp = smp::initialize(&acpi, &paging, boot.ap_trampoline);
    stage("smp");
    let syscall_cpu_mask = arch::syscall_entry::ready_mask();
    let syscall_per_cpu = syscall_cpu_mask == smp::online_mask();
    if !smp.verified || !syscall_per_cpu {
        serial::format(format_args!(
            "AEROS_SMP_DIAGNOSTIC discovered={} applications={} online={} bsp_id={} last_ap_id={} trampoline={:#x} stage={} gdt_stage={} work={} idle={} ipi_acks={} queue_dispatches={} queue_completions={} work_queue={} verified={}\n",
            smp.discovered,
            smp.applications_started,
            smp.online,
            smp.bsp_id,
            smp.last_ap_id,
            smp.trampoline,
            smp.stage,
            smp.gdt_stage,
            smp.work,
            smp.idle,
            smp.ipi_acks,
            smp.queue_dispatches,
            smp.queue_completions,
            smp.work_queue,
            smp.verified
        ));
        serial::line("AEROS_SMP_FAILURE");
        arch::halt_forever();
    }
    #[cfg(feature = "s3-early")]
    {
        let sleep = sleep::self_test();
        serial::format(format_args!(
            "AEROS_S3 supported={} slept={} processors={}/{} clock={} timer={} ioapic={} job={} verified={}\n",
            sleep.supported,
            sleep.slept,
            sleep.processors,
            sleep.expected,
            sleep.clock,
            sleep.timer,
            sleep.ioapic,
            sleep.job,
            sleep.verified
        ));
        unsafe { arch::debug_exit(0x10) };
    }
    // 4096 pages = 16 MiB - up from the original 1 MiB, now that `map_heap`
    // builds a real multi-page-table region instead of squeezing into the
    // handful of spare slots in the paging probe's single leaf table (see
    // its doc comment). Concretely unblocks `spawn()`'s 64 KB-per-task
    // kernel-stack allocations (`heap::HEAP`) well past the ~9-task ceiling
    // the old 1 MiB heap hit in `AEROS_TASK_EXHAUSTION` earlier this session.
    // An eighth of the usable memory, 16 to 256 MiB: the tmpfs keeps files
    // bigger than a page here, so this is what all of `/tmp` can hold. On a
    // small machine it is held to half of what the frame allocator still has.
    let heap_pages = (boot.memory.usable_pages() / 8)
        .min(frames.stats().free_pages / 2)
        .clamp(4096, 65536) as usize;
    // It starts with a quarter of that and grows when it is full.
    let first_pages = (heap_pages / 4).max(4096);
    let heap_mapping = match arch::paging::map_heap(&paging, &mut frames, first_pages, heap_pages) {
        Some(mapping) => mapping,
        None => {
            serial::format(format_args!(
                "AEROS_HEAP_MAPPING_FAILURE pages={heap_pages} free={}\n",
                frames.stats().free_pages
            ));
            arch::halt_forever();
        }
    };
    let heap_initialized =
        unsafe { heap::HEAP.initialize(heap_mapping.virtual_base as usize, heap_mapping.size) };
    let heap_valid = heap_initialized && heap::HEAP.self_test();
    #[cfg(feature = "boot-test")]
    {
        let verified = slab::self_test();
        serial::format(format_args!("AEROS_SLAB verified={}\n", verified));
        if !verified {
            serial::line("AEROS_SLAB_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let (kept, freed, counted) = heap::HEAP.growth_test();
        serial::format(format_args!(
            "AEROS_HEAP_GROWTH kept={kept} freed={freed} counted={counted} verified={}\n",
            kept && freed && counted
        ));
    }
    let heap_stats = heap::HEAP.stats();
    let pci = pci::PciInventory::scan();
    let pci_summary = pci.summary();
    let iommu_report = iommu::initialize(&acpi, &pci, &mut frames);
    stage("iommu-scan");
    let ahci = ahci::initialize(&pci, &mut frames);
    stage("ahci");
    let nvme = nvme::initialize(&pci, &mut frames);
    stage("nvme");
    let audio = ac97::initialize(&pci, &mut frames);
    let hda_audio = hda::initialize(&pci, &mut frames);
    acp_mic::initialize(&pci, &mut frames);
    stage("hda");
    let usb = xhci::initialize(&pci, &mut frames);
    stage("xhci");
    let sd = sdhci::initialize(&pci);
    stage("sdhci");
    let virtio_disk = virtio_blk::initialize(&pci, &mut frames);
    let virtio_nic = virtio_net::initialize(&pci, &mut frames);
    let virtio_touch = virtio_input::initialize(&pci, &mut frames);
    let virtio_gpu = virtio_gpu::initialize(&pci, &mut frames);
    let virtio_rng = virtio_rng::initialize(&pci, &mut frames);
    stage("virtio");
    let partitions = partition::inspect(if ahci.sectors != 0 {
        ahci.sectors
    } else {
        blockdev::boot_sectors()
    });
    if ahci.sectors != 0 {
        for partition in partitions.entries().iter().filter(|part| part.kind == 0x82) {
            if swap::configure_partition(
                block::Disk::Ahci(ahci::boot_disk()),
                partition.first_lba,
                partition.sectors,
            ) != 0
            {
                break;
            }
        }
    }
    let fat = fat::inspect(&partitions);
    #[cfg(feature = "screen-log")]
    {
        let last = 63 - smp::online_mask().leading_zeros() as usize;
        if last > 0 {
            let _ = smp::start_job(last, boot_watchdog, u64::from(apic.id));
        }
    }
    let install = installer::install(installer::unattended_request(), &mut frames);
    let mut network = e1000::initialize(&pci, &mut frames);
    let rtl8139_nic = rtl8139::initialize(&pci, &mut frames);
    let rtl8168_nic = rtl8168::initialize(&pci, &mut frames);
    let _ = mt7921::initialize(&pci, &mut frames);
    // Goes on beside the drivers below, until `btusb::finish`.
    let _ = btusb::initialize(&mut frames);
    stage("bluetooth");
    #[cfg(all(feature = "linux-drivers", feature = "screen-log"))]
    bootscreen::stop();
    #[cfg(feature = "linux-drivers")]
    let _ = linux::initialize(&acpi, &pci, &mut frames, boot.framebuffer);
    kmod_pci::set_devices(pci.devices());
    #[cfg(feature = "boot-test")]
    {
        let (verified, init, base) = kmod::self_test(&mut frames);
        serial::format(format_args!(
            "AEROS_KMOD_LOAD init={init} base={base:#x} verified={verified}\n"
        ));
    }
    // The boot test adds its drivers after the /data count (`AEROS_TMPFS`).
    #[cfg(not(feature = "boot-test"))]
    kmod_files::boot(&mut frames);
    stage("drivers");
    btusb::finish(&mut frames);
    stage("bluetooth-done");
    nic::select_primary(network.verified, &rtl8139_nic, &rtl8168_nic);
    stage("iommu-start");
    let iommu_active = enable_iommu();
    stage("iommu");
    #[cfg(feature = "boot-test")]
    {
        let test = iommu::self_test(&pci);
        let status = iommu::status();
        let verified = !iommu_report.present || (iommu_active && test.verified());
        serial::format(format_args!(
            "AEROS_IOMMU present={} base={:#x} devices={} unity={} enabled={} mapped_pages={} edu={} mapped={} blocked_write={} blocked_read={} revoked={} faults={} other_events={} last_fault={:#x}/{:#x} verified={}\n",
            iommu_report.present,
            iommu_report.base,
            iommu_report.devices,
            iommu_report.unity_ranges,
            iommu_active,
            status.mapped_pages,
            test.edu,
            test.mapped,
            test.blocked_write,
            test.blocked_read,
            test.revoked,
            status.faults,
            status.other_events,
            status.last_fault.raw[0],
            status.last_fault.raw[1],
            verified
        ));
        if !verified {
            serial::line("AEROS_IOMMU_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_IOMMU_UNIT present={} base={:#x} devices={} unity={} enabled={}\n",
        iommu_report.present,
        iommu_report.base,
        iommu_report.devices,
        iommu_report.unity_ranges,
        iommu_active
    ));
    if !network.verified {
        // No Intel NIC: the stack runs on the first Realtek one that reached
        // the default gateway.
        if rtl8139_nic.verified && rtl8139_nic.gateway == [10, 0, 2, 2] {
            network = e1000::NetworkReport::from_nic(&rtl8139_nic, "rtl8139");
        } else if rtl8168_nic.verified && rtl8168_nic.gateway == [10, 0, 2, 2] {
            network = e1000::NetworkReport::from_nic(&rtl8168_nic, "rtl8168");
        }
    }
    // Early, so `tools/test.ps1` isn't needed to see them fail.
    #[cfg(feature = "boot-test")]
    {
        let (pixels, shapes, damage, shared) = (
            arch::pixels::self_test(),
            aerui::drawing_self_test(),
            framebuffer::damage::self_test(),
            bands::self_test(),
        );
        serial::format(format_args!(
            "AEROS_FAST_DRAWING pixels={pixels} shapes={shapes} damage={damage} bands={shared} verified={}\n",
            pixels && shapes && damage && shared
        ));
        serial::format(format_args!(
            "AEROS_SECRET_CARD verified={}\n",
            desktop::secret_self_test()
        ));
    }
    let internet = net::self_test(&network);
    stage("network");
    #[cfg(feature = "boot-test")]
    {
        // The host side of this connects in over a QEMU hostfwd rule
        // (tools/test.ps1) and exchanges real bytes - the only way to prove
        // a genuine passive-open TCP server, not just the existing client.
        serial::line("AEROS_TCP_LISTENING");
        let server = net::tcp_server_self_test(17_654, 12_000_000_000);
        serial::format(format_args!(
            "AEROS_TCP_SERVER syn_received={} handshake_completed={} echoed_bytes={} closed_cleanly={} verified={}\n",
            server.syn_received,
            server.handshake_completed,
            server.echoed_bytes,
            server.closed_cleanly,
            server.verified
        ));
        if !server.verified {
            serial::line("AEROS_TCP_SERVER_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        serial::line("AEROS_TCP_NET_LISTENING");
        let (accepted, echoed, closed) = syscall::tcp_net_echo_self_test(17_655, 20_000_000_000);
        serial::format(format_args!(
            "AEROS_TCP_NET accepted={} echoed_bytes={} closed={} verified={}\n",
            accepted,
            echoed,
            closed,
            accepted && echoed > 0 && closed
        ));
        if !(accepted && echoed > 0 && closed) {
            serial::line("AEROS_TCP_NET_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        tcpnet::reset();
        let mut response = [0u8; 8192];
        let http = net::http_get_port(
            ip::v4([10, 0, 2, 2]),
            18_080,
            "10.0.2.2",
            "/big",
            &mut response,
        );
        let body_start = response[..http.bytes]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map_or(0, |position| position + 4);
        let body = &response[body_start..http.bytes];
        let body_ok = body.len() == 6_000
            && body
                .iter()
                .enumerate()
                .all(|(index, byte)| *byte == b'a' + (index % 26) as u8);
        serial::format(format_args!(
            "AEROS_HTTP_CLIENT connected={} status={} bytes={} body_ok={} verified={}\n",
            http.connected,
            http.status,
            http.bytes,
            body_ok,
            http.connected && http.status == 200 && body_ok
        ));
        if !(http.connected && http.status == 200 && body_ok) {
            serial::line("AEROS_HTTP_CLIENT_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        tcpnet::reset();
        let tls_kat = tls::selftest::run();
        serial::format(format_args!(
            "AEROS_TLS_KAT hashes={} key_schedule={} x25519={} mlkem={} aead={} signatures={} rejects_bad={} verified={}\n",
            tls_kat.hashes,
            tls_kat.key_schedule,
            tls_kat.x25519,
            tls_kat.mlkem,
            tls_kat.aead,
            tls_kat.signatures,
            tls_kat.rejects_bad_signatures,
            tls_kat.verified()
        ));
        if !tls_kat.verified() {
            serial::line("AEROS_TLS_KAT_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let tls_net = tlsnet::self_test();
        serial::format(format_args!(
            "AEROS_TLS_NET roots={} rsa_chacha={} ec_aes={} wrong_host_refused={} untrusted_refused={} verified={}\n",
            tls_net.roots,
            tls_net.rsa_chacha,
            tls_net.ec_aes,
            tls_net.wrong_host_refused,
            tls_net.untrusted_refused,
            tls_net.verified()
        ));
        if !tls_net.verified() {
            serial::line("AEROS_TLS_NET_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        for host in [
            "example.com",
            "www.google.com",
            "github.com",
            "www.wikipedia.org",
            "aws.amazon.com",
            "www.microsoft.com",
        ] {
            match tlsnet::internet_probe(host) {
                Ok(status) => serial::format(format_args!(
                    "AEROS_TLS_INTERNET host={host} status={status} certificate=verified\n"
                )),
                Err(reason) => serial::format(format_args!(
                    "AEROS_TLS_INTERNET host={host} failed={reason}\n"
                )),
            }
        }
        tcpnet::reset();
    }
    let firewall_report = firewall::self_test();
    serial::format(format_args!(
        "AEROS_FIREWALL empty_passes={} port_match_blocks={} port_mismatch_passes={} protocol_mismatch_passes={} any_port_blocks_all={} cleared_passes_again={} dropped_counted={} verified={}\n",
        firewall_report.empty_passes,
        firewall_report.port_match_blocks,
        firewall_report.port_mismatch_passes,
        firewall_report.protocol_mismatch_passes,
        firewall_report.any_port_blocks_all,
        firewall_report.cleared_passes_again,
        firewall_report.dropped_counted,
        firewall_report.verified
    ));
    if !firewall_report.verified {
        serial::line("AEROS_FIREWALL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let initramfs_entries = initramfs::entries();
    let vfs_stats = vfs::initialize(
        &initramfs_entries,
        &[
            &initramfs_gnu::GNU,
            &initramfs_perl::PERL_FILES,
            &initramfs_python::PYTHON_FILES,
            &initramfs_terminfo::TERMINFO_FILES,
            &initramfs_fonts::FONT_FILES,
        ],
    );
    stage("vfs");
    let home = datafs::initialize();
    datapart::initialize();
    stage("home");
    let assembled_volumes = raid::assemble();
    if assembled_volumes != 0 {
        serial::format(format_args!(
            "AEROS_RAID_ASSEMBLED volumes={assembled_volumes}\n"
        ));
    }
    #[cfg(not(feature = "boot-test"))]
    settings::load();
    #[cfg(feature = "boot-test")]
    {
        serial::format(format_args!(
            "AEROS_HOME present={} formatted={} fat32={} clusters={} free_clusters={} verified={}\n",
            home.present,
            home.formatted,
            home.fat32,
            home.clusters,
            home.free_clusters,
            home.verified
        ));
        if home.present {
            let result = datafs::self_test();
            serial::format(format_args!(
                "AEROS_HOME_VFS tree={} file_io={} listing={} rename_paths={} cross_mount={} read_only={} remount={} verified={}\n",
                result.tree,
                result.file_io,
                result.listing,
                result.rename_paths,
                result.cross_mount,
                result.read_only,
                result.remount,
                result.verified
            ));
            if !home.verified || !result.verified {
                serial::line("AEROS_HOME_INVARIANT_FAILURE");
                arch::halt_forever();
            }
            if !datafs::long_runs_self_test("/home") {
                serial::line("AEROS_LONG_RUNS_INVARIANT_FAILURE");
                arch::halt_forever();
            }
            let (shared, detached, renamed, consistent) = datafs::open_files_self_test();
            serial::format(format_args!(
                "AEROS_OPEN_FILES shared={shared} detached={detached} renamed={renamed} consistent={consistent} verified={}\n",
                shared && detached && renamed && consistent
            ));
            let (notes_whole, notes_refused) = desktop::notes_self_test();
            serial::format(format_args!(
                "AEROS_NOTES_SAVE whole={notes_whole} refused={notes_refused} verified={}\n",
                notes_whole && notes_refused
            ));
            serial::format(format_args!(
                "AEROS_LINUXSH_QUOTE verified={}\n",
                desktop::linux_quoting_self_test()
            ));
            serial::format(format_args!(
                "AEROS_NTP_BOUNDS verified={}\n",
                ntp::bounds_self_test()
            ));
            let harden = vfs::hardening_self_test();
            serial::format(format_args!(
                "AEROS_HARDEN reserved={} data_default={} scope={} locks={} lock_moves={} proc_backing={} program_links={} removable_home={} verified={}\n",
                harden.reserved,
                harden.data_default,
                harden.scope,
                harden.locks,
                harden.lock_moves,
                harden.proc_backing,
                harden.program_links,
                datafs::removable_never_home(),
                harden.verified && datafs::removable_never_home()
            ));
            serial::format(format_args!(
                "AEROS_CRC32 verified={}\n",
                crc32::self_test()
            ));
            serial::format(format_args!("AEROS_LESC verified={}\n", lesc::self_test()));
            serial::format(format_args!(
                "AEROS_MOVE_ACROSS verified={}\n",
                vfs::move_across_self_test()
            ));
            let (reserve_files, reserve_kept) = vfs::storage_reserve_self_test();
            serial::format(format_args!(
                "AEROS_STORAGE_RESERVE files={} verified={}\n",
                reserve_files, reserve_kept
            ));
            let (heap_file_mib, heap_floor_kept) = vfs::heap_floor_self_test();
            serial::format(format_args!(
                "AEROS_HEAP_FLOOR file_mib={} verified={}\n",
                heap_file_mib, heap_floor_kept
            ));
            serial::format(format_args!(
                "AEROS_VM_PORT_WINDOW verified={}\n",
                svm::port_window_self_test()
            ));
            let (pipes, shared) = syscall::shared_tables_self_test();
            serial::format(format_args!(
                "AEROS_SHARED_TABLES pipes={} verified={}\n",
                pipes, shared
            ));
            let (futex_waits, futex_shared) = syscall::futex_share_self_test();
            serial::format(format_args!(
                "AEROS_FUTEX_SHARE waits={} verified={}\n",
                futex_waits, futex_shared
            ));
            let (ptys, pty_shared) = syscall::pty_share_self_test();
            serial::format(format_args!(
                "AEROS_PTY_SHARE taken={} verified={}\n",
                ptys, pty_shared
            ));
            let (drm_handles, drm_shared) = syscall::drm_share_self_test();
            serial::format(format_args!(
                "AEROS_DRM_SHARE taken={} verified={}\n",
                drm_handles, drm_shared
            ));
            let quota = vfs::handle_quota_self_test();
            serial::format(format_args!(
                "AEROS_HANDLE_QUOTA first={} second={} programs={} kernel={} verified={}\n",
                quota.0, quota.1, quota.2, quota.3, quota.4
            ));
            let mounts = mounts::self_test();
            serial::format(format_args!(
                "AEROS_MOUNTS bound={} same_file={} listing={} rename={} protected={} refused={} unbind={} persists={} etc={} verified={}\n",
                mounts.bound,
                mounts.same_file,
                mounts.listing,
                mounts.rename_inside,
                mounts.protected,
                mounts.refused,
                mounts.unbind,
                mounts.persists,
                mounts.etc,
                mounts.verified
            ));
            if !mounts.verified {
                serial::line("AEROS_MOUNTS_INVARIANT_FAILURE");
                arch::halt_forever();
            }
            let union = overlay::self_test();
            serial::format(format_args!(
                "AEROS_OVERLAY enabled={} created={} listed={} copy_up={} image_intact={} whiteout={} recreate={} rename={} persists={} reset={} verified={}\n",
                union.enabled,
                union.created,
                union.listed,
                union.copy_up,
                union.image_intact,
                union.whiteout,
                union.recreate,
                union.rename,
                union.persists,
                union.reset,
                union.verified
            ));
            if !union.verified {
                serial::line("AEROS_OVERLAY_INVARIANT_FAILURE");
                arch::halt_forever();
            }
        }
    }
    #[cfg(not(feature = "boot-test"))]
    let _ = &home;
    let init_file = match vfs::file("/bin/init") {
        Ok(file) => file,
        Err(_) => {
            serial::line("AEROS_INIT_NOT_FOUND");
            arch::halt_forever();
        }
    };
    let init_image = match elf::ElfImage::parse(init_file.data) {
        Ok(image) => image,
        Err(_) => {
            serial::line("AEROS_ELF_VALIDATION_FAILURE");
            arch::halt_forever();
        }
    };
    let elf_valid = init_image.self_test();
    let compatibility = compat::inspect(init_file.data);
    if !compatibility.verified {
        serial::line("AEROS_COMPATIBILITY_FAILURE");
        arch::halt_forever();
    }
    stage("pre-svm");
    let svm = svm::self_test(&mut frames);
    stage("svm");
    serial::format(format_args!(
        "AEROS_SVM svm_supported={} npt_supported={} svm_enabled={} locked_off={} guest_ram_bytes={} exits={} io_writes={} cpuid_exits={} msr_exits={} last_exit_code={:#x} halted={} console_len={} console_ok={} high_marker={:#x} guest_marker={:#x} verified={}\n",
        svm.svm_supported,
        svm.npt_supported,
        svm.svm_enabled,
        svm.locked_off,
        svm.guest_ram_bytes,
        svm.exits,
        svm.io_writes,
        svm.cpuid_exits,
        svm.msr_exits,
        svm.last_exit_code,
        svm.halted,
        svm.console_len,
        svm.console_ok,
        svm.high_marker,
        svm.guest_marker,
        svm.verified
    ));
    {
        let (x2apic, hypervisor, hidden, clock) = svm::cpuid_self_test();
        serial::format(format_args!(
            "AEROS_VM_CPUID x2apic={} hypervisor={} hidden={} clock={} verified={}\n",
            x2apic,
            hypervisor,
            hidden,
            clock,
            x2apic && hypervisor && hidden && clock
        ));
        serial::format(format_args!(
            "AEROS_GUEST_WINDOW_BOUNDS verified={}\n",
            svm::guest_window_bounds_self_test()
        ));
        serial::format(format_args!(
            "AEROS_GPU_GLASS_RULE verified={}\n",
            aerui::gpu_glass_rule_self_test()
        ));
        serial::format(format_args!(
            "AEROS_VM_RAM_RULE verified={}\n",
            svm::ram_budget_self_test()
        ));
        #[cfg(feature = "boot-test")]
        {
            let (tablet_events, tablet_ok) = svm::virtio::self_test();
            serial::format(format_args!(
                "AEROS_VM_TABLET events={} verified={}\n",
                tablet_events, tablet_ok
            ));
            let (sound_samples, sound_ok) = svm::snd::self_test();
            serial::format(format_args!(
                "AEROS_VM_SOUND samples={} verified={}\n",
                sound_samples, sound_ok
            ));
        }
        let clock = svm::cmos_clock_self_test();
        serial::format(format_args!(
            "AEROS_VM_CMOS_CLOCK real_date={} verified={}
",
            clock, clock
        ));
        let (plan, parse) = svm::start_fallback_self_test();
        serial::format(format_args!(
            "AEROS_VM_START_FALLBACK plan={} parse={} verified={}\n",
            plan,
            parse,
            plan && parse
        ));
        let (denied, allowed, reads) = svm::msr_permission_self_test();
        serial::format(format_args!(
            "AEROS_VM_MSR_WRITES denied={} allowed={} reads={} verified={}\n",
            denied,
            allowed,
            reads,
            denied && allowed && reads
        ));
    }
    // Boot-test builds only: the backend has not run on Intel hardware yet,
    // so an ordinary boot must not depend on it (see docs/VTX.md).
    #[cfg(feature = "boot-test")]
    {
        let vmx = vmx::self_test(&mut frames);
        if vmx.skipped() {
            serial::line("AEROS_VMX supported=false verified=skipped");
        } else {
            serial::format(format_args!(
                "AEROS_VMX supported=true locked_off={} enabled={} ept={} unrestricted_guest={} real_mode_ok={} long_mode_ok={} linux_probe_ok={} exits={} instruction_error={} last_exit={:#x} qualification={:#x} verified={}\n",
                vmx.locked_off,
                vmx.enabled,
                vmx.ept,
                vmx.unrestricted_guest,
                vmx.real_mode_ok,
                vmx.long_mode_ok,
                vmx.linux_probe_ok,
                vmx.exits,
                vmx.instruction_error,
                vmx.last_exit,
                vmx.qualification,
                vmx.verified
            ));
        }
    }
    #[cfg(feature = "linux-guest")]
    {
        // Linux gets a core of its own from the start: CPU 0 is the
        // desktop's, CPU 1 the guest disk's worker and the last one the
        // screen-log watchdog's.
        let online = smp::online_mask();
        let watchdog = if cfg!(feature = "screen-log") {
            63 - online.leading_zeros() as usize
        } else {
            usize::MAX
        };
        // One core per guest vCPU when there are enough; otherwise the whole
        // guest on one core.
        let mut free = [0usize; 16];
        let mut count = 0;
        for cpu in 2..64 {
            if online & (1 << cpu) != 0 && cpu != watchdog && count < free.len() {
                free[count] = cpu;
                count += 1;
            }
        }
        // Two processors of one core share its speed: those on a core of
        // their own first, so the guest gets whole ones while it can.
        let mut cores = [smp::core_of(0); 16];
        let mut whole = 0;
        for index in 0..count {
            let core = smp::core_of(free[index]);
            if !cores[..=whole].contains(&core) && whole + 1 < cores.len() {
                whole += 1;
                cores[whole] = core;
                free[whole - 1..=index].rotate_right(1);
            }
        }
        // Half of the free cores for Linux, the rest for AerOS's own programs
        // (Aero's engine uses as many as it gets), at least the two the guest
        // has always had.
        let wanted = count / 2;
        // Two starts in a row where Linux never came up drop it to two
        // vCPUs for a few boots, so a fault there can't keep Linux out.
        svm::linux_set_vcpu_count(svm::linux_start_vcpus(wanted.max(2)));
        svm::boot_linux(
            &mut frames,
            (boot.framebuffer.width, boot.framebuffer.height),
        );
        let vcpus = svm::linux_vcpu_count();
        if count >= vcpus {
            for (vcpu, cpu) in free[..vcpus].iter().enumerate() {
                let submitted = smp::start_job(*cpu, svm::linux_vcpu_core, vcpu as u64);
                serial::format(format_args!(
                    "AEROS_VM_CORE vcpu={vcpu} cpu={cpu} submitted={submitted}\n"
                ));
            }
        } else if count > 0 {
            let core = free[0];
            let submitted = smp::start_job(core, svm::linux_core, 0);
            serial::format(format_args!(
                "AEROS_VM_CORE cpu={core} submitted={submitted}\n"
            ));
        }
        smp::keep_second_free();
    }
    stage("linux-vm");
    process::initialize();
    stage("process");
    let process_frames_before = frames.stats();
    let user_mapping = match arch::paging::map_user_probe(&paging, &mut frames) {
        Some(mapping) => mapping,
        None => {
            serial::line("AEROS_USER_MAPPING_FAILURE");
            arch::halt_forever();
        }
    };
    stage("user-probe-start");
    let user_probe = arch::user::run_probe(&user_mapping, &cpu);
    stage("user-probe");
    let user_reap = arch::paging::destroy_user_probe(&paging, &mut frames, &user_mapping);
    let mut init_mapping = match arch::paging::map_user_image(&paging, &mut frames, &init_image) {
        Some(mapping) => mapping,
        None => {
            serial::line("AEROS_PROCESS_MAPPING_FAILURE");
            arch::halt_forever();
        }
    };
    let process_stack = process::prepare_linux_stack(&mut init_mapping, &init_image, "/bin/init");
    if !process_stack.verified {
        serial::line("AEROS_PROCESS_STACK_FAILURE");
        arch::halt_forever();
    }
    let init_token = match process::spawn("/bin/init", 0) {
        Some(token) if process::activate(&token) => token,
        _ => {
            serial::line("AEROS_PROCESS_TABLE_FAILURE");
            arch::halt_forever();
        }
    };
    let init_process = arch::user::run_image(&init_mapping, &cpu, 73);
    stage("run-init");
    let init_exited = process::mark_exit(&init_token, init_process.exit_code);
    let init_reap = arch::paging::destroy_user_image(&paging, &mut frames, &init_mapping);
    let init_lifecycle = init_exited && process::reap(&init_token);
    let compiled_file = match vfs::file("/bin/aeros-init") {
        Ok(file) => file,
        Err(_) => {
            serial::line("AEROS_COMPILED_INIT_NOT_FOUND");
            arch::halt_forever();
        }
    };
    let compiled_image = match elf::ElfImage::parse(compiled_file.data) {
        Ok(image) => image,
        Err(_) => {
            serial::line("AEROS_COMPILED_ELF_FAILURE");
            arch::halt_forever();
        }
    };
    let mut compiled_mapping =
        match arch::paging::map_user_image(&paging, &mut frames, &compiled_image) {
            Some(mapping) => mapping,
            None => {
                serial::line("AEROS_COMPILED_MAPPING_FAILURE");
                arch::halt_forever();
            }
        };
    let compiled_stack =
        process::prepare_linux_stack(&mut compiled_mapping, &compiled_image, "/bin/aeros-init");
    if !compiled_stack.verified {
        serial::line("AEROS_COMPILED_STACK_FAILURE");
        arch::halt_forever();
    }
    let compiled_token = match process::spawn("/bin/aeros-init", 0) {
        Some(token) if process::activate(&token) => token,
        _ => {
            serial::line("AEROS_COMPILED_PROCESS_FAILURE");
            arch::halt_forever();
        }
    };
    let compiled_process = arch::user::run_image(&compiled_mapping, &cpu, 74);
    stage("run-compiled");
    let compiled_exited = process::mark_exit(&compiled_token, compiled_process.exit_code);
    let compiled_reap = arch::paging::destroy_user_image(&paging, &mut frames, &compiled_mapping);
    let compiled_lifecycle = compiled_exited && process::reap(&compiled_token);
    let std_file = match vfs::file("/bin/aeros-std-smoke") {
        Ok(file) => file,
        Err(_) => {
            serial::line("AEROS_STD_SMOKE_NOT_FOUND");
            arch::halt_forever();
        }
    };
    let std_image = match elf::ElfImage::parse(std_file.data) {
        Ok(image) => image,
        Err(_) => {
            serial::line("AEROS_STD_ELF_FAILURE");
            arch::halt_forever();
        }
    };
    let mut std_mapping = match arch::paging::map_user_image(&paging, &mut frames, &std_image) {
        Some(mapping) => mapping,
        None => {
            serial::line("AEROS_STD_MAPPING_FAILURE");
            arch::halt_forever();
        }
    };
    let std_stack =
        process::prepare_linux_stack(&mut std_mapping, &std_image, "/bin/aeros-std-smoke");
    if !std_stack.verified {
        serial::line("AEROS_STD_STACK_FAILURE");
        arch::halt_forever();
    }
    let std_token = match process::spawn("/bin/aeros-std-smoke", 0) {
        Some(token) if process::activate(&token) => token,
        _ => {
            serial::line("AEROS_STD_PROCESS_FAILURE");
            arch::halt_forever();
        }
    };
    let std_process = arch::user::run_image(&std_mapping, &cpu, 75);
    stage("run-std");
    let std_exited = process::mark_exit(&std_token, std_process.exit_code);
    let std_reap = arch::paging::destroy_user_image(&paging, &mut frames, &std_mapping);
    let std_lifecycle = std_exited && process::reap(&std_token);
    let fault_file = match vfs::file("/bin/fault-probe") {
        Ok(file) => file,
        Err(_) => {
            serial::line("AEROS_FAULT_PROBE_NOT_FOUND");
            arch::halt_forever();
        }
    };
    let fault_image = match elf::ElfImage::parse(fault_file.data) {
        Ok(image) => image,
        Err(_) => {
            serial::line("AEROS_FAULT_ELF_FAILURE");
            arch::halt_forever();
        }
    };
    let fault_mapping = match arch::paging::map_user_image(&paging, &mut frames, &fault_image) {
        Some(mapping) => mapping,
        None => {
            serial::line("AEROS_FAULT_MAPPING_FAILURE");
            arch::halt_forever();
        }
    };
    let fault_token = match process::spawn("/bin/fault-probe", 0) {
        Some(token) if process::activate(&token) => token,
        _ => {
            serial::line("AEROS_FAULT_PROCESS_TABLE_FAILURE");
            arch::halt_forever();
        }
    };
    let fault_process = arch::user::run_image(&fault_mapping, &cpu, 132);
    stage("run-fault");
    let fault_exited = process::mark_exit(&fault_token, fault_process.exit_code);
    let fault_reap = arch::paging::destroy_user_image(&paging, &mut frames, &fault_mapping);
    let fault_lifecycle = fault_exited && process::reap(&fault_token);
    let fault_stats = arch::user::fault_stats();
    let syscall_stats = syscall::stats();
    vfs::as_procfs(procfs::forget_ended);
    let runtime_vfs = vfs::stats();
    let tmpfs_valid = runtime_vfs.verified
        && runtime_vfs.nodes == runtime_vfs.directories + runtime_vfs.files
        && runtime_vfs.directories == 99 + 3 * usize::from(!initramfs_fonts::FONT_FILES.is_empty())
        && runtime_vfs.files
            == initramfs::entries().len()
                + initramfs_gnu::GNU.len()
                + initramfs_perl::PERL_FILES.len()
                + initramfs_python::PYTHON_FILES.len()
                + initramfs_terminfo::TERMINFO_FILES.len()
                + initramfs_fonts::FONT_FILES.len()
                + 2
        // /tmp/probe, and the folder-lock list (just its 4-byte header) the hardening check left.
        && runtime_vfs.mutable_files == 2
        && runtime_vfs.mutable_bytes == 10
        && runtime_vfs.open_handles == 0;
    #[cfg(feature = "boot-test")]
    if !tmpfs_valid {
        vfs::log_mutable_files();
    }
    let process_table = process::stats();
    let process_generations = process::distinct_generation(&init_token, &compiled_token)
        && process::distinct_generation(&init_token, &std_token)
        && process::distinct_generation(&compiled_token, &fault_token)
        && process::distinct_generation(&compiled_token, &std_token)
        && process::distinct_generation(&std_token, &fault_token)
        && process::distinct_generation(&init_token, &fault_token);
    let process_frames_after = frames.stats();
    let process_released_pages = user_reap
        .released_pages
        .saturating_add(init_reap.released_pages)
        .saturating_add(compiled_reap.released_pages)
        .saturating_add(std_reap.released_pages)
        .saturating_add(fault_reap.released_pages);
    let process_reap_valid = user_reap.verified
        && init_reap.verified
        && compiled_reap.verified
        && std_reap.verified
        && fault_reap.verified
        && process_frames_after.free_pages == process_frames_before.free_pages
        && process_frames_after.allocated_pages == process_frames_before.allocated_pages
        && init_lifecycle
        && compiled_lifecycle
        && std_lifecycle
        && fault_lifecycle
        && process_generations
        && process_table.verified
        && process_table.spawned == 4
        && process_table.reaped == 4;
    let scheduler_valid = scheduler::self_test();
    stage("sched");
    let preemption_valid = scheduler_valid && scheduler::preemption_self_test();
    stage("preempt");
    let pipe_blocking_valid = scheduler_valid && syscall::pipe_blocking_self_test();
    stage("pipe");
    let scheduler_stats = scheduler::stats();
    let preemption_ticks = scheduler::preemption_ticks();
    let (preempt_work_a, preempt_work_b) = scheduler::preemption_work();
    let preempt_fpu_isolation = scheduler::preemption_fpu_isolation();
    let keyboard = keyboard::initialize(&acpi, apic.id);
    stage("kbd");
    let mouse = mouse::initialize(&acpi, apic.id);
    stage("mouse");
    let events = acpi_events::initialize(&acpi, apic.id);
    stage("acpi-events");
    let tpm_present = tpm_device::initialize(&acpi);
    stage("tpm");
    let shell_info = shell::SystemInfo {
        version: VERSION,
        cpu: &cpu,
        memory: &boot.memory,
        allocator: frames.stats(),
        pci: &pci,
        storage: ahci,
        fat,
        network,
        internet,
        cpu_count: smp.online as usize,
    };
    #[cfg(feature = "boot-test")]
    let commands = shell::self_test(shell_info);
    stage("shell");
    let ui_core = aerui::self_test();
    stage("aerui");

    serial::format(format_args!(
        "AEROS_CPU vendor={} max_leaf={:#x} nx={} syscall={} page1g={} smep={} smap={} x2apic={} invariant_tsc={} rdrand={} rdseed={}\n",
        cpu.vendor(),
        cpu.max_basic_leaf,
        cpu.nx,
        cpu.syscall,
        cpu.one_gib_pages,
        cpu.smep,
        cpu.smap,
        cpu.x2apic,
        cpu.invariant_tsc,
        cpu.rdrand,
        cpu.rdseed
    ));
    serial::format(format_args!(
        "AEROS_COMPAT guest=debian13-amd64 vmx={} svm={} npt={} nested={} hardware_acceleration={} software_emulation={} static={} dynamic={} script={} malformed={} readonly_base={} per_app_overlay={} host_files_default_deny={} devices_default_deny={} bridge_protocol={} verified={}\n",
        compatibility.vmx,
        compatibility.svm,
        compatibility.npt,
        compatibility.under_hypervisor,
        compatibility.hardware_acceleration,
        compatibility.software_emulation,
        compatibility.static_route.name(),
        compatibility.dynamic_route.name(),
        compatibility.script_route.name(),
        compatibility.malformed_route.name(),
        compatibility.read_only_base,
        compatibility.per_app_overlay,
        compatibility.host_files_default_deny,
        compatibility.devices_default_deny,
        compatibility.bridge_protocol,
        compatibility.verified
    ));
    serial::format(format_args!(
        "AEROS_FPU fxsave={} sse={} xsave={} avx={} xcr0={:#x} state_bytes={} simd={} per_cpu={} verified={}\n",
        fpu.fxsave,
        fpu.sse,
        fpu.xsave,
        fpu.avx,
        fpu.xcr0,
        fpu.state_bytes,
        fpu.simd,
        smp.online == smp.discovered,
        fpu.verified && smp.verified
    ));
    serial::format(format_args!(
        "AEROS_SYSCALL_ENTRY supported={} sce={} target={} flags_masked={} cpu_mask={:#x} per_cpu={} swapgs=true verified={}\n",
        syscall_entry.supported,
        syscall_entry.sce,
        syscall_entry.target_valid,
        syscall_entry.flags_masked,
        syscall_cpu_mask,
        syscall_per_cpu,
        syscall_entry.verified && syscall_per_cpu
    ));
    serial::format(format_args!(
        "AEROS_APIC enabled={} x2apic={} id={} version={:#x} max_lvt={} counts_per_100hz={} test_ticks={} verified={}\n",
        apic.enabled,
        apic.x2apic,
        apic.id,
        apic.version,
        apic.max_lvt,
        apic.counts_per_100hz,
        apic.test_ticks,
        apic.verified
    ));
    serial::format(format_args!(
        "AEROS_IOAPIC present={} address={:#x} id={} version={:#x} redirections={} gsi_base={} timer_gsi={} vector={} active_low={} level={} ticks={} pic_masked=true verified={}\n",
        ioapic.present,
        ioapic.address,
        ioapic.id,
        ioapic.version,
        ioapic.redirections,
        ioapic.gsi_base,
        ioapic.timer_gsi,
        ioapic.timer_vector,
        ioapic.active_low,
        ioapic.level_triggered,
        ioapic.ticks,
        ioapic.verified
    ));
    serial::format(format_args!(
        "AEROS_SMP discovered={} applications={} online={} bsp_id={} last_ap_id={} trampoline={:#x} stage={} gdt_stage={} work={} idle={} ipi_acks={} queue_dispatches={} queue_completions={} work_queue={} isolated_stacks=true verified={}\n",
        smp.discovered,
        smp.applications_started,
        smp.online,
        smp.bsp_id,
        smp.last_ap_id,
        smp.trampoline,
        smp.stage,
        smp.gdt_stage,
        smp.work,
        smp.idle,
        smp.ipi_acks,
        smp.queue_dispatches,
        smp.queue_completions,
        smp.work_queue,
        smp.verified
    ));
    serial::format(format_args!(
        "AEROS_HPET present={} base={:#x} period_fs={} counter64={} timers={} start={} end={} elapsed_ns={} verified={}\n",
        time.present,
        time.base,
        time.period_fs,
        time.counter_64,
        time.timers,
        time.start,
        time.end,
        time.nanoseconds,
        time.verified
    ));
    serial::format(format_args!(
        "AEROS_RTC year={} month={} day={} hour={} minute={} second={} unix_seconds={} verified={}\n",
        rtc.year,
        rtc.month,
        rtc.day,
        rtc.hour,
        rtc.minute,
        rtc.second,
        rtc.unix_seconds,
        rtc.verified
    ));
    let chacha20_verified = random::chacha20_self_test();
    let aslr_verified = arch::paging::aslr_self_test(&paging, &mut frames);
    let process_aslr_verified = arch::paging::scheduled_process_aslr_self_test(&paging);
    serial::format(format_args!(
        "AEROS_ENTROPY rdrand={} rdseed={} hardware_words={} sample_a_nonzero={} sample_b_nonzero={} distinct={} chacha20={} aslr={} process_aslr={} verified={}\n",
        entropy.rdrand,
        entropy.rdseed,
        entropy.hardware_words,
        entropy.sample_a != 0,
        entropy.sample_b != 0,
        entropy.sample_a != entropy.sample_b,
        chacha20_verified,
        aslr_verified,
        process_aslr_verified,
        entropy.verified && chacha20_verified && aslr_verified && process_aslr_verified
    ));
    if !chacha20_verified {
        serial::line("AEROS_ENTROPY_CHACHA20_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    if !aslr_verified {
        serial::line("AEROS_ENTROPY_ASLR_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    if !process_aslr_verified {
        serial::format(format_args!(
            "AEROS_ENTROPY_PROCESS_ASLR_REASON {}\n",
            arch::paging::ASLR_TEST_FAILURE.load(core::sync::atomic::Ordering::Relaxed)
        ));
        serial::line("AEROS_ENTROPY_PROCESS_ASLR_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // Whether a fixed-address program's window (virtual 0..128 MiB) may shadow
    // the identity map there: below 128 MiB only plain memory, and firmware
    // memory the kernel reaches through its own tables (`with_kernel_tables`,
    // ACPI NVS) or never (reserved); the legacy area under 1 MiB is not used
    // once the kernel runs, and the kernel image must lie above.
    let low_end = arch::paging::LOW_WINDOW_END;
    let low_clean = boot.memory.regions().iter().all(|region| {
        let start = region.start.max(0x10_0000);
        let end = region
            .start
            .saturating_add(region.pages.saturating_mul(4096))
            .min(low_end);
        start >= end
            || matches!(
                region.kind,
                memory::MemoryKind::Usable
                    | memory::MemoryKind::BootReclaimable
                    | memory::MemoryKind::Loader
                    | memory::MemoryKind::AcpiNvs
                    | memory::MemoryKind::Reserved
                    | memory::MemoryKind::Unusable
            )
    }) && arch::paging::kernel_image_range()
        .is_none_or(|(base, size)| base >= low_end || base.saturating_add(size) <= 0x10_0000);
    arch::paging::set_low_window_clean(low_clean);
    if !low_clean {
        for region in boot.memory.regions().iter().filter(|region| {
            let start = region.start.max(0x10_0000);
            let end = region
                .start
                .saturating_add(region.pages.saturating_mul(4096))
                .min(low_end);
            start < end
                && !matches!(
                    region.kind,
                    memory::MemoryKind::Usable
                        | memory::MemoryKind::BootReclaimable
                        | memory::MemoryKind::Loader
                        | memory::MemoryKind::AcpiNvs
                        | memory::MemoryKind::Reserved
                        | memory::MemoryKind::Unusable
                )
        }) {
            serial::format(format_args!(
                "AEROS_LOW_WINDOW_BLOCKER start={:#x} pages={} kind={}\n",
                region.start, region.pages, region.kind as u8
            ));
        }
        if let Some((base, size)) = arch::paging::kernel_image_range() {
            serial::format(format_args!(
                "AEROS_LOW_WINDOW_IMAGE base={base:#x} size={size:#x}
"
            ));
        }
    }
    serial::format(format_args!(
        "AEROS_LOW_WINDOW clean={low_clean}
"
    ));
    serial::format(format_args!(
        "AEROS_MEMORY regions={} usable_pages={} reclaimable_pages={} dropped={} free_pages={} allocator_test={}\n",
        boot.memory.region_count(),
        boot.memory.usable_pages(),
        boot.memory.reclaimable_pages(),
        boot.memory.dropped_regions(),
        frames.stats().free_pages,
        allocator_check
    ));
    serial::format(format_args!(
        "AEROS_PAGING root={:#x} previous={:#x} probe_virtual={:#x} probe_physical={:#x} nx={} wp={} verified={}\n",
        paging.root_physical,
        paging.previous_root,
        paging.probe_virtual,
        paging.probe_physical,
        paging.nx_enabled,
        paging.write_protect_enabled,
        paging.verified
    ));
    if !paging.verified || !paging.write_protect_enabled || (cpu.nx && !paging.nx_enabled) {
        serial::line("AEROS_PAGING_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_HEAP virtual={:#x} physical={:#x} bytes={} free={} active={} verified={}\n",
        heap_mapping.virtual_base,
        heap_mapping.physical_base,
        heap_stats.total_bytes,
        heap_stats.free_bytes,
        heap_stats.active_allocations,
        heap_valid
    ));
    if !heap_valid {
        serial::line("AEROS_HEAP_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    let clipboard_valid = clipboard::self_test();
    serial::format(format_args!("AEROS_CLIPBOARD verified={clipboard_valid}\n"));
    if !clipboard_valid {
        serial::line("AEROS_CLIPBOARD_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let (prefs, wifi) = (settings::self_test(), wifi_known::self_test());
        serial::format(format_args!(
            "AEROS_SAVED_SETTINGS prefs={prefs} wifi={wifi} verified={}\n",
            prefs && wifi
        ));
        if !(prefs && wifi) {
            serial::line("AEROS_SAVED_SETTINGS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_VFS nodes={} directories={} files={} bytes={} handles={} mutable_files={} mutable_bytes={} readonly_root=true verified={}\n",
        vfs_stats.nodes,
        vfs_stats.directories,
        vfs_stats.files,
        vfs_stats.bytes,
        vfs_stats.open_handles,
        vfs_stats.mutable_files,
        vfs_stats.mutable_bytes,
        vfs_stats.verified
    ));
    if !vfs_stats.verified {
        serial::line("AEROS_VFS_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_ELF type=pie machine=x86_64 segments={} file_bytes={} memory_bytes={} entry={:#x} wx=false verified={}\n",
        init_image.segments().len(),
        init_file.data.len(),
        init_image.memory_bytes(),
        init_image.entry(),
        elf_valid
    ));
    if !elf_valid {
        serial::line("AEROS_ELF_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_USER entry={:#x} stack={:#x} code_physical={:#x} stack_physical={:#x} exit={} smep={} smap={} mapped={} verified={}\n",
        user_mapping.entry,
        user_mapping.stack_top,
        user_mapping.code_physical,
        user_mapping.stack_physical,
        user_probe.exit_code,
        user_probe.smep_enabled,
        user_probe.smap_enabled,
        user_mapping.verified,
        user_probe.verified
    ));
    serial::format(format_args!(
        "AEROS_PROCESS path=/bin/init load_bias={:#x} entry={:#x} stack={:#x} guard={:#x} pages={} executable={} writable={} stack_pages={} exit={} verified={}\n",
        init_mapping.load_bias,
        init_mapping.entry,
        init_mapping.stack_top,
        init_mapping.guard_page,
        init_mapping.mapped_pages,
        init_mapping.executable_pages,
        init_mapping.writable_pages,
        init_mapping.stack_pages,
        init_process.exit_code,
        init_process.verified
    ));
    serial::format(format_args!(
        "AEROS_PROCESS_STACK abi=linux pointer={:#x} argc={} aux_entries={} bytes={} aligned={} random={} phdr={:#x} verified={}\n",
        process_stack.stack_pointer,
        process_stack.argc,
        process_stack.aux_entries,
        process_stack.bytes_used,
        process_stack.aligned,
        process_stack.random_nonzero,
        init_mapping.load_bias + 64,
        process_stack.verified
    ));
    serial::format(format_args!(
        "AEROS_COMPILED_USERSPACE path=/bin/aeros-init format=rust-static-pie segments={} file_bytes={} pages={} executable={} writable={} stack_aligned={} exit={} verified={}\n",
        compiled_image.segments().len(),
        compiled_file.data.len(),
        compiled_mapping.mapped_pages,
        compiled_mapping.executable_pages,
        compiled_mapping.writable_pages,
        compiled_stack.aligned,
        compiled_process.exit_code,
        compiled_image.self_test()
            && compiled_stack.verified
            && compiled_process.verified
            && compiled_lifecycle
            && compiled_reap.verified
    ));
    serial::format(format_args!(
        "AEROS_STD_USERSPACE path=/bin/aeros-std-smoke runtime=rust-std-musl segments={} file_bytes={} pages={} executable={} writable={} stack_aligned={} exit={} verified={}\n",
        std_image.segments().len(),
        std_file.data.len(),
        std_mapping.mapped_pages,
        std_mapping.executable_pages,
        std_mapping.writable_pages,
        std_stack.aligned,
        std_process.exit_code,
        std_image.self_test()
            && std_stack.verified
            && std_process.verified
            && std_lifecycle
            && std_reap.verified
    ));
    serial::format(format_args!(
        "AEROS_ISOLATION path=/bin/fault-probe vector={} error={:#x} address={:#x} faults={} exit={} kernel_survived=true verified={}\n",
        fault_stats.last_vector,
        fault_stats.last_error,
        fault_stats.last_address,
        fault_stats.faults,
        fault_process.exit_code,
        fault_process.verified
            && fault_image.self_test()
            && fault_stats.faults == 1
            && fault_stats.last_vector == 6
    ));
    serial::format(format_args!(
        "AEROS_REAP mappings=5 released_pages={} free_before={} free_after={} address_spaces_removed={} scrubbed={} verified={}\n",
        process_released_pages,
        process_frames_before.free_pages,
        process_frames_after.free_pages,
        user_reap.address_space_removed
            && init_reap.address_space_removed
            && compiled_reap.address_space_removed
            && std_reap.address_space_removed
            && fault_reap.address_space_removed,
        user_reap.scrubbed
            && init_reap.scrubbed
            && compiled_reap.scrubbed
            && std_reap.scrubbed
            && fault_reap.scrubbed,
        process_reap_valid
    ));
    serial::format(format_args!(
        "AEROS_PROCESSES spawned={} reaped={} highest_pid={} ready={} running={} zombies={} generations={} init_exit={} compiled_exit={} std_exit={} fault_exit={} verified={}\n",
        process_table.spawned,
        process_table.reaped,
        process_table.highest_pid,
        process_table.ready,
        process_table.running,
        process_table.zombies,
        process_generations,
        init_process.exit_code,
        compiled_process.exit_code,
        std_process.exit_code,
        fault_process.exit_code,
        process_reap_valid
    ));
    serial::format(format_args!(
        "AEROS_TMPFS path=/tmp nodes={} directories={} files={} mutable_files={} mutable_bytes={} handles={} verified={}\n",
        runtime_vfs.nodes,
        runtime_vfs.directories,
        runtime_vfs.files,
        runtime_vfs.mutable_files,
        runtime_vfs.mutable_bytes,
        runtime_vfs.open_handles,
        tmpfs_valid
    ));
    #[cfg(feature = "boot-test")]
    {
        let prepared = kmod_files::self_test_prepare();
        kmod_files::boot(&mut frames);
        serial::format(format_args!(
            "AEROS_KMOD_FILES prepared={prepared} verified={}\n",
            prepared && kmod_files::self_test_check()
        ));
    }
    serial::format(format_args!(
        "AEROS_SYSCALL abi={:#x} calls={} bootstrap={} linux={} exits={} unknown={} opens={} reads={} writes={} closes={} io_bytes={} clocks={} random_calls={} random_bytes={} compat_calls={} memory_calls={} mmaps={} file_mmaps={} mprotects={} munmaps={} metadata={} seeks={} paths={} resources={} rseq={} futex={} fd_calls={} dup_calls={} last_fd={} signals={} runtime={} directories={} sockets={} datagrams={} network_bytes={} vectored={} positional={} access={} statx={} wall_clock={} sleeps={} chdir={} relative_paths={} polls={} creates={} renames={} removes={} syncs={} truncates={} chmods={} verified={}\n",
        syscall::ABI_VERSION,
        syscall_stats.calls,
        syscall_stats.bootstrap_calls,
        syscall_stats.linux_calls,
        syscall_stats.exits,
        syscall_stats.unknown,
        syscall_stats.opens,
        syscall_stats.reads,
        syscall_stats.writes,
        syscall_stats.closes,
        syscall_stats.io_bytes,
        syscall_stats.clock_calls,
        syscall_stats.random_calls,
        syscall_stats.random_bytes,
        syscall_stats.compat_calls,
        syscall_stats.memory_calls,
        syscall_stats.mmaps,
        syscall_stats.file_mmaps,
        syscall_stats.mprotects,
        syscall_stats.munmaps,
        syscall_stats.metadata_calls,
        syscall_stats.seek_calls,
        syscall_stats.path_calls,
        syscall_stats.resource_calls,
        syscall_stats.rseq_calls,
        syscall_stats.futex_calls,
        syscall_stats.fd_calls,
        syscall_stats.dup_calls,
        syscall_stats.last_open_fd,
        syscall_stats.signal_calls,
        syscall_stats.runtime_calls,
        syscall_stats.directory_calls,
        syscall_stats.socket_calls,
        syscall_stats.datagrams,
        syscall_stats.network_bytes,
        syscall_stats.vectored_calls,
        syscall_stats.positional_calls,
        syscall_stats.access_calls,
        syscall_stats.statx_calls,
        syscall_stats.wall_clock_calls,
        syscall_stats.sleep_calls,
        syscall_stats.chdir_calls,
        syscall_stats.relative_path_calls,
        syscall_stats.poll_calls,
        syscall_stats.create_calls,
        syscall_stats.rename_calls,
        syscall_stats.remove_calls,
        syscall_stats.sync_calls,
        syscall_stats.truncate_calls,
        syscall_stats.chmod_calls,
        syscall_stats.calls == 161
            && syscall_stats.bootstrap_calls == 2
            && syscall_stats.linux_calls == 159
            && syscall_stats.exits == 4
            && syscall_stats.unknown == 0
            && syscall_stats.opens == 13
            && syscall_stats.reads == 12
            && syscall_stats.writes == 10
            && syscall_stats.closes == 17
            && syscall_stats.io_bytes == 264
            && syscall_stats.clock_calls == 1
            && syscall_stats.random_calls == 1
            && syscall_stats.random_bytes == 32
            && syscall_stats.compat_calls == 73
            && syscall_stats.memory_calls == 16
            && syscall_stats.mmaps == 6
            && syscall_stats.file_mmaps == 1
            && syscall_stats.mprotects == 2
            && syscall_stats.munmaps == 4
            && syscall_stats.metadata_calls == 9
            && syscall_stats.seek_calls == 2
            && syscall_stats.path_calls == 12
            && syscall_stats.resource_calls == 1
            && syscall_stats.rseq_calls == 1
            && syscall_stats.futex_calls == 1
            && syscall_stats.fd_calls == 10
            && syscall_stats.dup_calls == 4
            && syscall_stats.last_open_fd == 3
            && syscall_stats.signal_calls == 12
            && syscall_stats.runtime_calls == 8
            && syscall_stats.directory_calls == 1
            && syscall_stats.socket_calls == 4
            && syscall_stats.datagrams == 2
            && syscall_stats.network_bytes > 27
            && syscall_stats.vectored_calls == 2
            && syscall_stats.positional_calls == 1
            && syscall_stats.access_calls == 1
            && syscall_stats.statx_calls == 1
            && syscall_stats.wall_clock_calls == 2
            && syscall_stats.sleep_calls == 2
            && syscall_stats.chdir_calls == 1
            && syscall_stats.relative_path_calls == 5
            && syscall_stats.poll_calls == 1
            && syscall_stats.create_calls == 2
            && syscall_stats.rename_calls == 2
            && syscall_stats.remove_calls == 5
            && syscall_stats.sync_calls == 2
            && syscall_stats.truncate_calls == 1
            && syscall_stats.chmod_calls == 1
    ));
    if !user_probe.verified
        || !init_process.verified
        || !process_stack.verified
        || !compiled_image.self_test()
        || !compiled_stack.verified
        || !compiled_process.verified
        || !std_image.self_test()
        || !std_stack.verified
        || !std_process.verified
        || !fault_process.verified
        || !process_reap_valid
        || !tmpfs_valid
        || !fault_image.self_test()
        || fault_stats.faults != 1
        || fault_stats.last_vector != 6
        || syscall_stats.calls != 161
        || syscall_stats.bootstrap_calls != 2
        || syscall_stats.linux_calls != 159
        || syscall_stats.exits != 4
        || syscall_stats.unknown != 0
        || syscall_stats.opens != 13
        || syscall_stats.reads != 12
        || syscall_stats.writes != 10
        || syscall_stats.closes != 17
        || syscall_stats.io_bytes != 264
        || syscall_stats.clock_calls != 1
        || syscall_stats.random_calls != 1
        || syscall_stats.random_bytes != 32
        || syscall_stats.compat_calls != 73
        || syscall_stats.memory_calls != 16
        || syscall_stats.mmaps != 6
        || syscall_stats.file_mmaps != 1
        || syscall_stats.mprotects != 2
        || syscall_stats.munmaps != 4
        || syscall_stats.metadata_calls != 9
        || syscall_stats.seek_calls != 2
        || syscall_stats.path_calls != 12
        || syscall_stats.resource_calls != 1
        || syscall_stats.rseq_calls != 1
        || syscall_stats.futex_calls != 1
        || syscall_stats.fd_calls != 10
        || syscall_stats.dup_calls != 4
        || syscall_stats.last_open_fd != 3
        || syscall_stats.signal_calls != 12
        || syscall_stats.runtime_calls != 8
        || syscall_stats.directory_calls != 1
        || syscall_stats.socket_calls != 4
        || syscall_stats.datagrams != 2
        || syscall_stats.network_bytes <= 27
        || syscall_stats.vectored_calls != 2
        || syscall_stats.positional_calls != 1
        || syscall_stats.access_calls != 1
        || syscall_stats.statx_calls != 1
        || syscall_stats.wall_clock_calls != 2
        || syscall_stats.sleep_calls != 2
        || syscall_stats.chdir_calls != 1
        || syscall_stats.relative_path_calls != 5
        || syscall_stats.poll_calls != 1
        || syscall_stats.create_calls != 2
        || syscall_stats.rename_calls != 2
        || syscall_stats.remove_calls != 5
        || syscall_stats.sync_calls != 2
        || syscall_stats.truncate_calls != 1
        || syscall_stats.chmod_calls != 1
    {
        // Only a test boot sets up what these count; elsewhere the line above says it.
        #[cfg(feature = "boot-test")]
        {
            serial::line("AEROS_USER_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_PCI devices={} dropped={} storage={} network={} display={} usb={} bridges={} virtio={} capabilities={} verified={}\n",
        pci_summary.devices,
        pci_summary.dropped,
        pci_summary.storage,
        pci_summary.network,
        pci_summary.display,
        pci_summary.usb,
        pci_summary.bridges,
        pci_summary.virtio,
        pci_summary.capabilities,
        pci_summary.verified
    ));
    pci.log_devices();
    if !pci_summary.verified {
        serial::line("AEROS_PCI_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_AHCI present={} abar={:#x} version={:#x} implemented={} active={} sata={} disks={} slots={} dma64={} identify={} read={} write_probe={} sectors={} sector_bytes={} boot_crc32={:08x} model={} verified={}\n",
        ahci.present,
        ahci.abar,
        ahci.version,
        ahci.implemented_ports,
        ahci.active_ports,
        ahci.sata_devices,
        ahci.disks,
        ahci.command_slots,
        ahci.dma64,
        ahci.identify,
        ahci.read,
        ahci.write_probe,
        ahci.sectors,
        ahci.sector_bytes,
        ahci.boot_crc32,
        ahci.model(),
        ahci.verified
    ));
    serial::format(format_args!(
        "AEROS_NVME present={} base={:#x} version={:#x} max_queue={} identify={} io_queue={} read={} write_probe={} sectors={} sector_bytes={} model={} verified={}\n",
        nvme.present,
        nvme.base,
        nvme.version,
        nvme.queue_entries_max,
        nvme.identify,
        nvme.io_queue,
        nvme.read,
        nvme.write_probe,
        nvme.sectors,
        nvme.sector_bytes,
        core::str::from_utf8(&nvme.model[..nvme.model_length]).unwrap_or("?"),
        nvme.verified
    ));
    #[cfg(feature = "boot-test")]
    if nvme.present && !nvme.verified {
        serial::line("AEROS_NVME_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_AC97 present={} nam={:#x} nabm={:#x} codec_ready={} buffers_played={} verified={}\n",
        audio.present,
        audio.nam,
        audio.nabm,
        audio.codec_ready,
        audio.buffers_played,
        audio.verified
    ));
    #[cfg(feature = "boot-test")]
    if audio.present && !audio.verified {
        serial::line("AEROS_AC97_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_HDA present={} base={:#x} codecs={} dac={} pin={} path_found={} bytes_played={} verified={}\n",
        hda_audio.present,
        hda_audio.base,
        hda_audio.codecs,
        hda_audio.dac,
        hda_audio.pin,
        hda_audio.path_found,
        hda_audio.bytes_played,
        hda_audio.verified
    ));
    #[cfg(feature = "boot-test")]
    if hda_audio.present && !hda_audio.verified {
        serial::line("AEROS_HDA_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_XHCI present={} base={:#x} version={:#x} ports={} slots={} devices={} keyboards={} mice={} tablets={} hubs={} disks={} disk_sectors={} disk_read={} disk_write={} verified={}\n",
        usb.present,
        usb.base,
        usb.version,
        usb.ports,
        usb.slots,
        usb.devices,
        usb.keyboards,
        usb.mice,
        usb.tablets,
        usb.hubs,
        usb.disks,
        usb.disk_sectors,
        usb.disk_read,
        usb.disk_write,
        usb.verified
    ));
    #[cfg(feature = "boot-test")]
    if usb.present && !usb.verified {
        serial::line("AEROS_XHCI_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_SDHCI present={} mmio={:#x} spec={} card={} sdhc={} sectors={} read={} write_probe={} verified={}\n",
        sd.present,
        sd.mmio,
        sd.version,
        sd.card,
        sd.high_capacity,
        sd.sectors,
        sd.read,
        sd.write_probe,
        sd.verified
    ));
    #[cfg(feature = "boot-test")]
    if sd.present && sd.card && !sd.verified {
        serial::line("AEROS_SDHCI_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    // Filesystem engine self-test on a scratch region of the USB (or SD) test disk.
    #[cfg(feature = "boot-test")]
    {
        let scratch = if usb.disks > 0 {
            Some((fatfs::Disk::Usb, xhci::storage_sectors()))
        } else if sd.card {
            Some((fatfs::Disk::Sd, sdhci::sectors()))
        } else {
            None
        };
        if let Some((disk, sectors)) = scratch {
            let result = fatfs::self_test(disk, 64, sectors - 64);
            serial::format(format_args!(
                "AEROS_FATFS formatted={} fat32={} directories={} long_names={} big_file={} rename_move={} truncate={} delete_frees={} remount={} verified={}\n",
                result.formatted,
                result.fat32,
                result.directories,
                result.long_names,
                result.big_file,
                result.rename_move,
                result.truncate,
                result.delete_frees,
                result.remount,
                result.verified
            ));
            if !result.verified {
                serial::line("AEROS_FATFS_INVARIANT_FAILURE");
                arch::halt_forever();
            }
        }
    }
    #[cfg(feature = "boot-test")]
    if usb.disks > 0 {
        let media = datafs::media_self_test();
        serial::format(format_args!(
            "AEROS_MEDIA_VFS mounted={} listed={} data={} write={} verified={}\n",
            media.mounted, media.listed, media.data, media.write, media.verified
        ));
        if !media.verified || !datafs::long_runs_self_test("/media/aerostest") {
            serial::line("AEROS_MEDIA_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let snapshot = sysmon::snapshot();
        let sane = snapshot.cpu_count >= 1
            && snapshot.memory_total > 0
            && snapshot.memory_used + snapshot.memory_free == snapshot.memory_total
            && snapshot.cpu_permille <= 1000
            && snapshot.heap_used <= snapshot.heap_total
            && snapshot.process_count >= 1
            && snapshot.processes[0].name() == "AerOS Desktop";
        serial::format(format_args!(
            "AEROS_SYSMON cpus={} memory_mib={} used_mib={} heap_kib={} processes={} verified={}\n",
            snapshot.cpu_count,
            snapshot.memory_total / 1024 / 1024,
            snapshot.memory_used / 1024 / 1024,
            snapshot.heap_total / 1024,
            snapshot.process_count,
            sane
        ));
        if !sane {
            serial::line("AEROS_SYSMON_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let zones = timezone::self_test();
        serial::format(format_args!(
            "AEROS_TIMEZONE zones={} verified={}\n",
            timezone::ZONES.len(),
            zones.verified
        ));
        if !zones.verified {
            serial::line("AEROS_TIMEZONE_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        // Network time: needs the internet, so an unreachable server isn't a failure.
        let before = rtc::unix_seconds();
        let sync = ntp::sync();
        let drift = if sync.synced {
            sync.unix_seconds as i64 - before as i64
        } else {
            0
        };
        serial::format(format_args!(
            "AEROS_NTP result={} drift_seconds={}\n",
            if sync.synced { "ok" } else { "unavailable" },
            drift
        ));
        let (slowest, ended) = ntp::steps_self_test();
        serial::format(format_args!(
            "AEROS_NTP_STEPS slowest_us={} ended={} verified={}\n",
            slowest / 1000,
            ended,
            ended && slowest < 50_000_000
        ));
        if sync.synced && drift.abs() > 30 {
            serial::line("AEROS_NTP_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_VIRTIO_BLK present={} io={:#x} sectors={} read={} write_probe={} verified={}\n",
        virtio_disk.present,
        virtio_disk.io,
        virtio_disk.sectors,
        virtio_disk.read,
        virtio_disk.write_probe,
        virtio_disk.verified
    ));
    serial::format(format_args!(
        "AEROS_VIRTIO_NET present={} io={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} arp_reply={} verified={}\n",
        virtio_nic.present,
        virtio_nic.io,
        virtio_nic.mac[0],
        virtio_nic.mac[1],
        virtio_nic.mac[2],
        virtio_nic.mac[3],
        virtio_nic.mac[4],
        virtio_nic.mac[5],
        virtio_nic.arp_reply,
        virtio_nic.verified
    ));
    serial::format(format_args!(
        "AEROS_VIRTIO_INPUT present={} queue_ready={} abs_x_span={} abs_y_span={} verified={}\n",
        virtio_touch.present,
        virtio_touch.queue_ready,
        virtio_touch.abs_x_span,
        virtio_touch.abs_y_span,
        virtio_touch.verified
    ));
    serial::format(format_args!(
        "AEROS_VIRTIO_GPU present={} queue_ready={} display_width={} display_height={} resource_created={} backing_attached={} transfer_ok={} flush_ok={} verified={}\n",
        virtio_gpu.present,
        virtio_gpu.queue_ready,
        virtio_gpu.display_width,
        virtio_gpu.display_height,
        virtio_gpu.resource_created,
        virtio_gpu.backing_attached,
        virtio_gpu.transfer_ok,
        virtio_gpu.flush_ok,
        virtio_gpu.verified
    ));
    serial::format(format_args!(
        "AEROS_VIRTIO_RNG present={} queue_ready={} bytes={} verified={}\n",
        virtio_rng.present, virtio_rng.queue_ready, virtio_rng.bytes, virtio_rng.verified
    ));
    #[cfg(feature = "boot-test")]
    if (virtio_disk.present && !virtio_disk.verified)
        || (virtio_nic.present && !virtio_nic.verified)
        || !virtio_touch.verified
        || !virtio_gpu.verified
        || !virtio_rng.verified
    {
        serial::line("AEROS_VIRTIO_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_INSTALL attempted={} target_disk={} target_sectors={} target_blank={} existing_table={} preserved={} refusal={:?} stage={} source_bytes={} gpt={} formatted={} kernel_written={} marker_written={} readback_ok={} verified={}\n",
        install.attempted,
        install.target_disk,
        install.target_sectors,
        install.target_blank,
        install.existing_table,
        install.preserved,
        install.refusal,
        install.stage,
        install.source_bytes,
        install.gpt,
        install.formatted,
        install.kernel_written,
        install.marker_written,
        install.readback_ok,
        install.verified,
    ));
    #[cfg(feature = "boot-test")]
    {
        let verified = installer::self_test();
        serial::format(format_args!("AEROS_INSTALLER verified={}\n", verified));
        if !verified {
            serial::line("AEROS_INSTALLER_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    // An NVMe-only PC has no SATA disk at all; the boot disk checks below
    // still stop a machine whose own volume can't be read.
    if !ahci.verified {
        serial::line("AEROS_AHCI_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_PARTITIONS mbr={} gpt={} protective={} count={} fat={} bootable={} first_lba={} covered_sectors={} verified={}\n",
        partitions.mbr,
        partitions.gpt,
        partitions.protective,
        partitions.partitions,
        partitions.fat_candidates,
        partitions.bootable,
        partitions.first_lba,
        partitions.covered_sectors,
        partitions.verified
    ));
    if !partitions.verified {
        serial::line("AEROS_PARTITION_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_FAT mounted={} bits={} partition_lba={} volume_sectors={} sectors_per_cluster={} clusters={} fat_sectors={} root_entries={} efi={} boot={} bootx64={} bootx64_bytes={} pe={} verified={}\n",
        fat.mounted,
        fat.fat_bits,
        fat.partition_lba,
        fat.volume_sectors,
        fat.sectors_per_cluster,
        fat.clusters,
        fat.fat_sectors,
        fat.root_entries,
        fat.efi_directory,
        fat.boot_directory,
        fat.boot_file,
        fat.boot_file_bytes,
        fat.pe_image,
        fat.verified
    ));
    if !fat.verified {
        serial::line("AEROS_FAT_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    // An installed system's partition is the user's: the write probes would
    // leave their files in it.
    if fat::root_file_size(b"INSTALL TXT").is_some() {
        serial::line("AEROS_FAT_WRITE skipped=installed");
    } else {
        let fat_write_payload = b"AerOS persistent storage self-test payload\n";
        let fat_write_supported = fat.fat_bits == 16 || fat.fat_bits == 32;
        let fat_write_created =
            fat_write_supported && fat::write_root_file(b"AEROSFS TXT", fat_write_payload);
        let mut fat_read_buffer = [0u8; 128];
        let fat_read_len = if fat_write_created {
            fat::read_root_file(b"AEROSFS TXT", &mut fat_read_buffer).unwrap_or(0)
        } else {
            0
        };
        let fat_roundtrip = fat_read_len == fat_write_payload.len()
            && fat_read_buffer[..fat_read_len] == *fat_write_payload;
        let fat_write_verified = !fat_write_supported || (fat_write_created && fat_roundtrip);
        serial::format(format_args!(
            "AEROS_FAT_WRITE supported={} created={} bytes={} roundtrip={} verified={}\n",
            fat_write_supported,
            fat_write_created,
            fat_write_payload.len(),
            fat_roundtrip,
            fat_write_verified
        ));
        if !fat_write_verified {
            // Only a test boot sets up what these count; elsewhere the line above says it.
            #[cfg(feature = "boot-test")]
            {
                serial::line("AEROS_FAT_WRITE_INVARIANT_FAILURE");
                arch::halt_forever();
            }
        }
        let persist_payload = b"vfs persistence self-test\n";
        let persist_created =
            vfs::open_file("/data/PERSIST.TXT", true, true, false, 0o644, true).ok();
        let persist_written = match persist_created {
            Some(descriptor) => {
                let written =
                    vfs::write(descriptor, persist_payload, false) == Ok(persist_payload.len());
                let _ = vfs::close(descriptor);
                written
            }
            None => false,
        };
        let mut persist_read_buffer = [0u8; 64];
        let persist_readback = if persist_written {
            match vfs::open_file("/data/PERSIST.TXT", false, false, false, 0, false) {
                Ok(descriptor) => {
                    let read_len = vfs::read(descriptor, &mut persist_read_buffer).unwrap_or(0);
                    let _ = vfs::close(descriptor);
                    read_len == persist_payload.len()
                        && persist_read_buffer[..read_len] == *persist_payload
                }
                Err(_) => false,
            }
        } else {
            false
        };
        let mut persist_disk_buffer = [0u8; 64];
        let persist_disk_len =
            fat::read_root_file(b"PERSIST TXT", &mut persist_disk_buffer).unwrap_or(0);
        let persist_on_disk = persist_disk_len == persist_payload.len()
            && persist_disk_buffer[..persist_disk_len] == *persist_payload;
        let persist_verified = persist_written && persist_readback && persist_on_disk;
        serial::format(format_args!(
            "AEROS_VFS_PERSIST created={} written={} readback={} on_disk={} verified={}\n",
            persist_created.is_some(),
            persist_written,
            persist_readback,
            persist_on_disk,
            persist_verified
        ));
        if !persist_verified {
            // Only a test boot sets up what these count; elsewhere the line above says it.
            #[cfg(feature = "boot-test")]
            {
                serial::line("AEROS_VFS_PERSIST_INVARIANT_FAILURE");
                arch::halt_forever();
            }
        }
        // Proves cross-reboot rediscovery, not just same-boot create+read: if a
        // prior boot already created and left this directory, load_persisted_
        // files() (run once, early, during vfs::initialize()) will have already
        // recreated it as a VFS node by the time this runs - so success here
        // *without* this boot creating it first is the actual evidence.
        let dir_rediscovered = vfs::open_directory("/data/TESTDIR").is_ok();
        let dir_create_result = if dir_rediscovered {
            Ok(())
        } else {
            vfs::create_directory("/data/TESTDIR", 0o755)
        };
        let dir_present = dir_create_result.is_ok() || dir_rediscovered;
        let mut dir_listing = [fat::FatFileEntry::EMPTY; 4];
        let dir_listing_count = fat::list_root_directories(&mut dir_listing);
        let dir_on_disk = dir_listing[..dir_listing_count]
            .iter()
            .any(|entry| entry.name == *b"TESTDIR    ");
        let dir_verified = dir_present && dir_on_disk;
        serial::format(format_args!(
            "AEROS_VFS_PERSIST_DIR rediscovered={} present={} on_disk={} verified={}\n",
            dir_rediscovered, dir_present, dir_on_disk, dir_verified
        ));
        if !dir_verified {
            serial::line("AEROS_VFS_PERSIST_DIR_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    let pwrite_created = vfs::open_file("/tmp/PWRITE_TEST", true, true, false, 0o644, true).ok();
    let pwrite_verified = match pwrite_created {
        Some(descriptor) => {
            let write_ok = vfs::write_at(descriptor, 5, b"XYZ") == Ok(3);
            let mut buffer = [0u8; 8];
            let read_len = vfs::read_at(descriptor, 0, &mut buffer).unwrap_or(0);
            let _ = vfs::close(descriptor);
            write_ok && read_len == buffer.len() && buffer == *b"\0\0\0\0\0XYZ"
        }
        None => false,
    };
    serial::format(format_args!(
        "AEROS_PWRITE created={} verified={}\n",
        pwrite_created.is_some(),
        pwrite_verified
    ));
    if !pwrite_verified {
        serial::line("AEROS_PWRITE_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let pipe_verified = syscall::pipe_self_test();
    serial::format(format_args!("AEROS_PIPE verified={}\n", pipe_verified));
    if !pipe_verified {
        serial::line("AEROS_PIPE_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let tcp = tcp::self_test();
        serial::format(format_args!(
            "AEROS_TCP_ENGINE clean={} lossy={} burst_loss={} slow_reader={} refused={} unreachable={} hostile={} sack_receiver={} sack_recovery={} nagle={} retransmits={} fast_retransmits={} peak_cwnd={} verified={}\n",
            tcp.clean,
            tcp.lossy,
            tcp.burst_loss,
            tcp.slow_reader,
            tcp.refused,
            tcp.unreachable,
            tcp.hostile,
            tcp.sack_receiver,
            tcp.sack_recovery,
            tcp.nagle,
            tcp.retransmits,
            tcp.fast_retransmits,
            tcp.peak_cwnd,
            tcp.verified
        ));
        serial::format(format_args!(
            "AEROS_TCP_PORTS verified={}\n",
            tcp::port_choice_self_test()
        ));
        let (reset_kept, reset_challenged, reset_closed) = tcp::blind_reset_self_test();
        serial::format(format_args!(
            "AEROS_TCP_BLIND_RESET kept={} challenged={} exact_closes={} verified={}\n",
            reset_kept,
            reset_challenged,
            reset_closed,
            reset_kept && reset_challenged && reset_closed
        ));
        let (half_open, flood_ok) = tcp::syn_flood_self_test();
        serial::format(format_args!(
            "AEROS_TCP_SYN_FLOOD half_open={} verified={}\n",
            half_open, flood_ok
        ));
        if !tcp.verified {
            serial::line("AEROS_TCP_ENGINE_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let pkg_verified = pkg::self_test();
        serial::format(format_args!("AEROS_PKG verified={}\n", pkg_verified));
        if !pkg_verified {
            serial::line("AEROS_PKG_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let table_verified = udp::self_test();
        let socket_verified = syscall::udp_socket_self_test();
        serial::format(format_args!(
            "AEROS_UDP table={} sockets={} verified={}\n",
            table_verified,
            socket_verified,
            table_verified && socket_verified
        ));
        if !(table_verified && socket_verified) {
            serial::line("AEROS_UDP_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    let maps_verified = arch::paging::regions_self_test(&paging);
    serial::format(format_args!("AEROS_PROC_MAPS verified={}\n", maps_verified));
    if !maps_verified {
        serial::line("AEROS_PROC_MAPS_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let report = block::self_test();
        serial::format(format_args!(
            "AEROS_BLOCK fifo_seek={} elevator_seek={} fifo_commands={} elevator_commands={} merged={} barrier={} hazard={} intact={} cache_hit={} write_through={} failed_write={} eviction={} readahead={} reclaimed={} verified={}\n",
            report.fifo_seek,
            report.elevator_seek,
            report.fifo_commands,
            report.elevator_commands,
            report.merged,
            report.barrier_order,
            report.hazard_order,
            report.data_intact,
            report.cache_hit,
            report.write_through,
            report.failed_write,
            report.eviction,
            report.readahead,
            report.reclaimed,
            report.verified
        ));
        if !report.verified {
            serial::line("AEROS_BLOCK_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let report = smpsched::self_test();
        serial::format(format_args!(
            "AEROS_SMP_SCHED cpus={} placement={} stealing={} priority_order={} affinity={} refused={} balanced={} work_stolen={} steals={} verified={}\n",
            report.cpus,
            report.placement,
            report.stealing,
            report.priority_order,
            report.affinity,
            report.refused,
            report.balanced,
            report.work_stolen,
            smpsched::steals(),
            report.verified
        ));
        if !report.verified {
            serial::line("AEROS_SMP_SCHED_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        serial::format(format_args!(
            "AEROS_JOB_WHILE_WAITING verified={}\n",
            smp::waiting_job_self_test()
        ));
        serial::format(format_args!(
            "AEROS_SEAM_POINTER verified={}\n",
            desktop::seam_pointer_self_test()
        ));
        serial::format(format_args!(
            "AEROS_GUEST_INPUT verified={}\n",
            desktop::guestinput::self_test()
        ));
    }
    let procfs_verified = procfs::self_test();
    serial::format(format_args!("AEROS_PROCFS verified={}\n", procfs_verified));
    if !procfs_verified {
        serial::line("AEROS_PROCFS_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let tcp_socket_verified = syscall::tcp_socket_self_test();
    serial::format(format_args!(
        "AEROS_TCP_SOCKET verified={}\n",
        tcp_socket_verified
    ));
    if !tcp_socket_verified {
        serial::line("AEROS_TCP_SOCKET_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let verified = syscall::socket_options_self_test();
        serial::format(format_args!("AEROS_SOCKOPT verified={}\n", verified));
        if !verified {
            serial::line("AEROS_SOCKOPT_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    let misc_syscalls_verified = syscall::misc_syscalls_self_test();
    serial::format(format_args!(
        "AEROS_SYSCALL_MISC verified={}\n",
        misc_syscalls_verified
    ));
    if !misc_syscalls_verified {
        serial::line("AEROS_SYSCALL_MISC_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let epoll_verified = syscall::epoll_self_test();
    serial::format(format_args!("AEROS_EPOLL verified={}\n", epoll_verified));
    if !epoll_verified {
        serial::line("AEROS_EPOLL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let unix_socketpair_verified = syscall::unix_socketpair_self_test();
    serial::format(format_args!(
        "AEROS_UNIX_SOCKETPAIR verified={}\n",
        unix_socketpair_verified
    ));
    if !unix_socketpair_verified {
        serial::line("AEROS_UNIX_SOCKETPAIR_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let unix_domain_socket_verified = syscall::unix_domain_socket_self_test();
    serial::format(format_args!(
        "AEROS_UNIX_DOMAIN_SOCKET verified={}\n",
        unix_domain_socket_verified
    ));
    if !unix_domain_socket_verified {
        serial::line("AEROS_UNIX_DOMAIN_SOCKET_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let rlimit_nofile_verified = syscall::rlimit_nofile_self_test();
        serial::format(format_args!(
            "AEROS_RLIMIT_NOFILE verified={}\n",
            rlimit_nofile_verified
        ));
        if !rlimit_nofile_verified {
            serial::line("AEROS_RLIMIT_NOFILE_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let crash = fat_crash::run();
        serial::format(format_args!(
            "AEROS_FAT_CRASH cases={} elapsed_ms={} dangling={} cross_linked={} short={} torn={} lost={} verified={}\n",
            crash.cases,
            crash.elapsed_ms,
            crash.dangling,
            crash.cross_linked,
            crash.short,
            crash.torn,
            crash.lost,
            crash.verified
        ));
        if !crash.verified {
            serial::line("AEROS_FAT_CRASH_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let home_crash = fatfs_crash::run();
        serial::format(format_args!(
            "AEROS_FATFS_CRASH cases={} structural={} torn={} leaks_repaired={} repair_failures={} verified={}\n",
            home_crash.cases,
            home_crash.structural,
            home_crash.torn,
            home_crash.leaks_repaired,
            home_crash.repair_failures,
            home_crash.verified
        ));
        if !home_crash.verified {
            serial::line("AEROS_FATFS_CRASH_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let (deep, lost_kept, freed, parents) = fatfs_crash::mend();
        let verified = deep && lost_kept && freed && parents;
        serial::format(format_args!(
            "AEROS_FATFS_MEND deep={deep} lost_kept={lost_kept} freed={freed} parents={parents} verified={verified}\n"
        ));
        if !verified {
            serial::line("AEROS_FATFS_MEND_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let aerfs_crash = aerfs_test::crash();
        serial::format(format_args!(
            "AEROS_AERFS_CRASH cases={} mount_failures={} fsck_failures={} torn={} verified={}\n",
            aerfs_crash.cases,
            aerfs_crash.mount_failures,
            aerfs_crash.fsck_failures,
            aerfs_crash.torn,
            aerfs_crash.verified
        ));
        if !aerfs_crash.verified {
            serial::line("AEROS_AERFS_CRASH_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let aerfs_vfs = aerfs_test::through_vfs();
        serial::format(format_args!(
            "AEROS_AERFS_VFS written={} read_back={} listing={} renamed={} truncated={} fsck_clean={} persists={} verified={}\n",
            aerfs_vfs.written,
            aerfs_vfs.read_back,
            aerfs_vfs.listing,
            aerfs_vfs.renamed,
            aerfs_vfs.truncated,
            aerfs_vfs.fsck_clean,
            aerfs_vfs.persists,
            aerfs_vfs.verified
        ));
        if !aerfs_vfs.verified {
            serial::line("AEROS_AERFS_VFS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let aerfs_home = aerfs_test::as_home();
        serial::format(format_args!(
            "AEROS_AERFS_HOME adopted={} folders={} system_directories={} written={} fsck_clean={} persists={} restored={} verified={}\n",
            aerfs_home.adopted,
            aerfs_home.folders,
            aerfs_home.system_directories,
            aerfs_home.written,
            aerfs_home.fsck_clean,
            aerfs_home.persists,
            aerfs_home.restored,
            aerfs_home.verified
        ));
        if !aerfs_home.verified {
            serial::line("AEROS_AERFS_HOME_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        if !datapart::self_test() {
            serial::line("AEROS_DATAPART_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        if !fatfs::jump_test(fatfs::Disk::Ram, 0, blockdev::RAM_DISK_SECTORS) {
            serial::line("AEROS_FAT_JUMPS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        if !acp_mic::self_test() {
            serial::line("AEROS_MIC_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        if !aero_memory::self_test() {
            arch::halt_forever();
        }
        if !aero_commands::self_test() {
            serial::line("AEROS_AERO_COMMANDS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        if !brain::self_test() {
            serial::line("AEROS_AERO_PIPE_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        perf::run();
        let fuzz = fuzz::run();
        serial::format(format_args!(
            "AEROS_FUZZ iterations={} elapsed_ms={} verified={}\n",
            fuzz.iterations, fuzz.elapsed_ms, fuzz.verified
        ));
    }
    let oom_verified = oom::self_test();
    serial::format(format_args!(
        "AEROS_OOM pressure={} verified={}\n",
        oom::pressure().label(),
        oom_verified
    ));
    if !oom_verified {
        serial::line("AEROS_OOM_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let services_verified = services::self_test();
    serial::format(format_args!(
        "AEROS_SERVICES verified={}\n",
        services_verified
    ));
    if !services_verified {
        serial::line("AEROS_SERVICES_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let kernel_log_verified = serial::log_self_test();
    serial::format(format_args!(
        "AEROS_KERNEL_LOG verified={}\n",
        kernel_log_verified
    ));
    if !kernel_log_verified {
        serial::line("AEROS_KERNEL_LOG_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let ed25519_started = time::monotonic_nanoseconds();
    let ed25519_verified = ed25519::self_test();
    serial::format(format_args!(
        "AEROS_ED25519 vectors=3 elapsed_ms={} verified={}\n",
        (time::monotonic_nanoseconds() - ed25519_started) / 1_000_000,
        ed25519_verified
    ));
    if !ed25519_verified {
        serial::line("AEROS_ED25519_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let statfs_verified = syscall::statfs_self_test();
    serial::format(format_args!("AEROS_STATFS verified={}\n", statfs_verified));
    if !statfs_verified {
        serial::line("AEROS_STATFS_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let select_verified = syscall::select_self_test();
    serial::format(format_args!("AEROS_SELECT verified={}\n", select_verified));
    if !select_verified {
        serial::line("AEROS_SELECT_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let socket_api_verified = syscall::socket_helpers_self_test();
    serial::format(format_args!(
        "AEROS_SOCKET_API verified={}\n",
        socket_api_verified
    ));
    if !socket_api_verified {
        serial::line("AEROS_SOCKET_API_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let symlink_syscall_verified = syscall::symlink_syscall_self_test();
    serial::format(format_args!(
        "AEROS_SYMLINK_SYSCALL verified={}\n",
        symlink_syscall_verified
    ));
    if !symlink_syscall_verified {
        serial::line("AEROS_SYMLINK_SYSCALL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let process_group_verified = syscall::process_group_self_test();
    serial::format(format_args!(
        "AEROS_PROCESS_GROUP verified={}\n",
        process_group_verified
    ));
    if !process_group_verified {
        serial::line("AEROS_PROCESS_GROUP_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let sysinfo_verified = syscall::sysinfo_self_test();
    serial::format(format_args!(
        "AEROS_SYSINFO verified={}\n",
        sysinfo_verified
    ));
    if !sysinfo_verified {
        serial::line("AEROS_SYSINFO_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_NETWORK driver={} present={} mmio={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} link={} speed_mbps={} duplex={} tx={} rx={} rx_bytes={} arp_gateway={} verified={}\n",
        network.driver,
        network.present,
        network.mmio,
        network.mac[0],
        network.mac[1],
        network.mac[2],
        network.mac[3],
        network.mac[4],
        network.mac[5],
        network.link,
        network.speed_mbps,
        network.full_duplex,
        network.tx,
        network.rx,
        network.rx_bytes,
        network.arp_reply,
        network.verified
    ));
    if !network.verified {
        serial::line("AEROS_NETWORK_DEGRADED");
    }
    for (name, nic_report) in [("RTL8139", &rtl8139_nic), ("RTL8168", &rtl8168_nic)] {
        serial::format(format_args!(
            "AEROS_{} present={} mmio={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} link={} tx={} arp_reply={} gateway={}.{}.{}.{} verified={}\n",
            name,
            nic_report.present,
            nic_report.mmio,
            nic_report.mac[0],
            nic_report.mac[1],
            nic_report.mac[2],
            nic_report.mac[3],
            nic_report.mac[4],
            nic_report.mac[5],
            nic_report.link,
            nic_report.tx,
            nic_report.arp_reply,
            nic_report.gateway[0],
            nic_report.gateway[1],
            nic_report.gateway[2],
            nic_report.gateway[3],
            nic_report.verified
        ));
        #[cfg(feature = "boot-test")]
        if nic_report.present && !nic_report.verified {
            serial::format(format_args!("AEROS_{}_INVARIANT_FAILURE\n", name));
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_DHCP discover={} request={} ack={} address={}.{}.{}.{} gateway={}.{}.{}.{} dns={}.{}.{}.{} lease_seconds={} verified={}\n",
        internet.dhcp_discover,
        internet.dhcp_request,
        internet.dhcp_ack,
        internet.local_ip[0],
        internet.local_ip[1],
        internet.local_ip[2],
        internet.local_ip[3],
        internet.gateway_ip[0],
        internet.gateway_ip[1],
        internet.gateway_ip[2],
        internet.gateway_ip[3],
        internet.dns_ip[0],
        internet.dns_ip[1],
        internet.dns_ip[2],
        internet.dns_ip[3],
        internet.lease_seconds,
        internet.dhcp_verified
    ));
    #[cfg(feature = "boot-test")]
    if internet.dhcp_verified {
        serial::format(format_args!(
            "AEROS_NEIGHBORS verified={}\n",
            net::neighbor_self_test()
        ));
        serial::format(format_args!(
            "AEROS_DHCP_RENEW_PINNED verified={}\n",
            net::renewal_keeps_router_self_test()
        ));
        serial::format(format_args!(
            "AEROS_DHCP_SERVER verified={}\n",
            net::dhcp_server_self_test()
        ));
        serial::format(format_args!(
            "AEROS_E1000_BAD_FRAME verified={}\n",
            e1000::bad_frame_self_test()
        ));
    }
    serial::format(format_args!(
        "AEROS_IPV4 local={}.{}.{}.{} gateway={}.{}.{}.{} tx={} rx={} reply_bytes={} ip_checksum={} icmp_checksum={} echo_reply={} verified={}\n",
        internet.local_ip[0],
        internet.local_ip[1],
        internet.local_ip[2],
        internet.local_ip[3],
        internet.gateway_ip[0],
        internet.gateway_ip[1],
        internet.gateway_ip[2],
        internet.gateway_ip[3],
        internet.ipv4_tx,
        internet.ipv4_rx,
        internet.reply_bytes,
        internet.header_checksum,
        internet.icmp_checksum,
        internet.echo_reply,
        internet.verified
    ));
    #[cfg(feature = "boot-test")]
    if internet.verified {
        let (loopback, gateway) = net::echo_socket_self_test(internet.gateway_ip);
        serial::format(format_args!(
            "AEROS_PING_SOCKET loopback={loopback} gateway={gateway} verified={}\n",
            loopback && gateway
        ));
    }
    serial::format(format_args!(
        "AEROS_UDP_DNS server={}.{}.{}.{} tx={} rx={} udp_checksum={} response={} answers={} address={}.{}.{}.{} verified={}\n",
        internet.dns_ip[0],
        internet.dns_ip[1],
        internet.dns_ip[2],
        internet.dns_ip[3],
        internet.udp_tx,
        internet.udp_rx,
        internet.udp_checksum,
        internet.dns_response,
        internet.dns_answers,
        internet.dns_address[0],
        internet.dns_address[1],
        internet.dns_address[2],
        internet.dns_address[3],
        internet.dns_verified
    ));
    if !internet.dhcp_verified || !internet.verified {
        serial::line("AEROS_IPV4_DEGRADED");
    }
    if !internet.dns_verified {
        serial::line("AEROS_DNS_DEGRADED");
    }
    let ipv6 = net::ipv6_self_test(&network);
    serial::format(format_args!(
        "AEROS_IPV6 link_local={:x?} router_solicited={} router_advertised={} router_ip={:x?} neighbor_solicited={} neighbor_resolved={} echo_tx={} echo_rx={} prefix_found={} global={:x?} global_echo_rx={} verified={}\n",
        ipv6.link_local,
        ipv6.router_solicited,
        ipv6.router_advertised,
        ipv6.router_ip,
        ipv6.neighbor_solicited,
        ipv6.neighbor_resolved,
        ipv6.echo_tx,
        ipv6.echo_rx,
        ipv6.prefix_found,
        ipv6.global_address,
        ipv6.global_echo_rx,
        ipv6.verified
    ));
    if !ipv6.verified {
        // Real exchanges over a real network: on a machine without IPv6 the
        // boot goes on and the harness is what insists on success.
        serial::line("AEROS_IPV6_DEGRADED");
    }
    #[cfg(feature = "boot-test")]
    {
        let offline = ip::self_test() && ipv6::offline_self_test();
        let _ = ipv6::router_pinned_self_test();
        let _ = nic::guest_route_self_test();
        let _ = nic::guest_egress_self_test();
        let sockets = syscall::inet6_socket_self_test();
        serial::format(format_args!(
            "AEROS_IPV6_OFFLINE addresses_and_frames={} sockets={} verified={}\n",
            offline,
            sockets,
            offline && sockets
        ));
        if !(offline && sockets) {
            serial::line("AEROS_IPV6_OFFLINE_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        tcpnet::reset();
        if ipv6.verified {
            let mut gateway = ipv6.global_address;
            gateway[8..].fill(0);
            gateway[15] = 2;
            let mut response = [0u8; 8192];
            let http = net::http_get_port(gateway, 18_081, "[fec0::2]", "/big6", &mut response);
            let body_start = response[..http.bytes]
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map_or(0, |position| position + 4);
            let body = &response[body_start..http.bytes];
            let body_ok = body.len() == 6_000
                && body
                    .iter()
                    .enumerate()
                    .all(|(index, byte)| *byte == b'a' + (index % 26) as u8);
            serial::format(format_args!(
                "AEROS_HTTP6 connected={} status={} bytes={} body_ok={} verified={}\n",
                http.connected,
                http.status,
                http.bytes,
                body_ok,
                http.connected && http.status == 200 && body_ok
            ));
            if !(http.connected && http.status == 200 && body_ok) {
                serial::line("AEROS_HTTP6_INVARIANT_FAILURE");
                arch::halt_forever();
            }
            tcpnet::reset();
            let aaaa = net::resolve6("localhost");
            serial::format(format_args!(
                "AEROS_DNS6 found={} address={:x?}\n",
                aaaa.is_some(),
                aaaa.unwrap_or([0; 16])
            ));
        }
    }
    serial::format(format_args!(
        "AEROS_SCHEDULER tasks={} ready={} running={} exited={} switches={} stack_bytes={} fpu_tasks={} fpu_bytes={} fpu_switches={} fpu_isolation={} highest_id={} verified={}\n",
        scheduler_stats.tasks,
        scheduler_stats.ready,
        scheduler_stats.running,
        scheduler_stats.exited,
        scheduler_stats.context_switches,
        scheduler_stats.stack_bytes,
        scheduler_stats.fpu_tasks,
        scheduler_stats.fpu_bytes,
        scheduler_stats.fpu_switches,
        scheduler_stats.fpu_isolation,
        scheduler_stats.highest_task_id,
        scheduler_valid && scheduler_stats.fpu_isolation
    ));
    if !scheduler_valid || !scheduler_stats.fpu_isolation {
        serial::line("AEROS_SCHEDULER_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_PREEMPT source=lapic ticks={} work_a={} work_b={} fpu_isolation={} verified={}\n",
        preemption_ticks,
        preempt_work_a,
        preempt_work_b,
        preempt_fpu_isolation,
        preemption_valid && preempt_fpu_isolation
    ));
    if !preemption_valid || !preempt_fpu_isolation {
        serial::line("AEROS_PREEMPT_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_PIPE_BLOCKING verified={}\n",
        pipe_blocking_valid
    ));
    if !pipe_blocking_valid {
        serial::line("AEROS_PIPE_BLOCKING_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let concurrent_user = scheduler::concurrent_user_self_test(&paging, &mut frames);
        serial::format(format_args!(
            "AEROS_CONCURRENT_USER exit_a={} exit_b={} switches={} reaped={} verified={}\n",
            concurrent_user.exit_a,
            concurrent_user.exit_b,
            concurrent_user.switches,
            concurrent_user.reaped,
            concurrent_user.verified
        ));
        if !concurrent_user.verified {
            serial::line("AEROS_CONCURRENT_USER_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let task_exhaustion = scheduler::task_exhaustion_self_test(&paging);
        serial::format(format_args!(
            "AEROS_TASK_EXHAUSTION spawned={} unprivileged={} reserve={} exhausted_cleanly={} reaped={} recovered={} verified={}\n",
            task_exhaustion.spawned_before_full,
            task_exhaustion.unprivileged,
            task_exhaustion.reserve,
            task_exhaustion.exhausted_cleanly,
            task_exhaustion.reaped,
            task_exhaustion.recovered,
            task_exhaustion.verified
        ));
        if !task_exhaustion.verified {
            serial::line("AEROS_TASK_EXHAUSTION_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    let fork_result = scheduler::fork_self_test(&paging);
    serial::format(format_args!(
        "AEROS_FORK parent_exit={} child_exit={} parent_stack={:#x} child_stack={:#x} reaped={} verified={}\n",
        fork_result.parent_exit,
        fork_result.child_exit,
        fork_result.parent_stack_value,
        fork_result.child_stack_value,
        fork_result.reaped,
        fork_result.verified
    ));
    if !fork_result.verified {
        serial::line("AEROS_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let stack_growth_result = scheduler::stack_growth_self_test(&paging);
        serial::format(format_args!(
            "AEROS_STACK_GROWTH grown_exit={} grown_pages={} overflow_exit={} verified={}\n",
            stack_growth_result.grown_exit,
            stack_growth_result.grown_pages,
            stack_growth_result.overflow_exit,
            stack_growth_result.verified
        ));
        if !stack_growth_result.verified {
            serial::line("AEROS_STACK_GROWTH_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    let fork_chain_result = scheduler::fork_chain_self_test(&paging);
    serial::format(format_args!(
        "AEROS_FORK_CHAIN exit_a={} exit_b={} exit_c={} reaped={} verified={}\n",
        fork_chain_result.exit_a,
        fork_chain_result.exit_b,
        fork_chain_result.exit_c,
        fork_chain_result.reaped,
        fork_chain_result.verified
    ));
    if !fork_chain_result.verified {
        serial::line("AEROS_FORK_CHAIN_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let exec_result = scheduler::exec_self_test(&paging);
    serial::format(format_args!(
        "AEROS_EXECVE parent_exit={} child_exit={} parent_stack={:#x} child_stack={:#x} reaped={} verified={}\n",
        exec_result.parent_exit,
        exec_result.child_exit,
        exec_result.parent_stack_value,
        exec_result.child_stack_value,
        exec_result.reaped,
        exec_result.verified
    ));
    if !exec_result.verified {
        serial::line("AEROS_EXECVE_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let wait_result = scheduler::wait_self_test(&paging);
    serial::format(format_args!(
        "AEROS_WAIT4 parent_exit={} reaped={} verified={}\n",
        wait_result.parent_exit, wait_result.reaped, wait_result.verified
    ));
    if !wait_result.verified {
        serial::line("AEROS_WAIT4_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let kill_result = scheduler::kill_self_test(&paging);
    serial::format(format_args!(
        "AEROS_KILL parent_exit={} reaped={} verified={}\n",
        kill_result.parent_exit, kill_result.reaped, kill_result.verified
    ));
    if !kill_result.verified {
        serial::line("AEROS_KILL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let getpid_result = scheduler::getpid_self_test(&paging);
    serial::format(format_args!(
        "AEROS_GETPID parent_pid={} child_getppid={} reaped={} verified={}\n",
        getpid_result.parent_pid_value,
        getpid_result.child_exit,
        getpid_result.reaped,
        getpid_result.verified
    ));
    if !getpid_result.verified {
        serial::line("AEROS_GETPID_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let heap_result = scheduler::heap_self_test(&paging);
    serial::format(format_args!(
        "AEROS_HEAP_SBRK parent_exit={} child_exit={} parent_heap={:#x} child_heap={:#x} reaped={} verified={}\n",
        heap_result.parent_exit,
        heap_result.child_exit,
        heap_result.parent_heap_value,
        heap_result.child_heap_value,
        heap_result.reaped,
        heap_result.verified
    ));
    if !heap_result.verified {
        serial::line("AEROS_HEAP_SBRK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let write_result = scheduler::write_syscall_self_test(&paging);
    serial::format(format_args!(
        "AEROS_WRITE_SYSCALL exit={} verified={}\n",
        write_result.exit_code, write_result.verified
    ));
    if !write_result.verified {
        serial::line("AEROS_WRITE_SYSCALL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let getrandom_result = scheduler::getrandom_self_test(&paging);
    serial::format(format_args!(
        "AEROS_GETRANDOM_SYSCALL exit={} distinct={} verified={}\n",
        getrandom_result.exit_code,
        getrandom_result.value_a != getrandom_result.value_b,
        getrandom_result.verified
    ));
    if !getrandom_result.verified {
        serial::line("AEROS_GETRANDOM_SYSCALL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let fd_isolation_result = scheduler::linux_fd_isolation_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_FD_ISOLATION exit_a={:#x} exit_b={} verified={}\n",
        fd_isolation_result.exit_a, fd_isolation_result.exit_b, fd_isolation_result.verified
    ));
    if !fd_isolation_result.verified {
        serial::line("AEROS_LINUX_FD_ISOLATION_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let fork_fd_result = scheduler::linux_fork_fd_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_FORK_FD parent_exit={} child_exit={:#x} reaped={} verified={}\n",
        fork_fd_result.parent_exit,
        fork_fd_result.child_exit,
        fork_fd_result.reaped,
        fork_fd_result.verified
    ));
    if !fork_fd_result.verified {
        serial::line("AEROS_LINUX_FORK_FD_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let brk_fork_result = scheduler::linux_brk_fork_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_BRK_FORK parent_exit={} child_exit={} parent_value={:#x} child_value={:#x} reaped={} verified={}\n",
        brk_fork_result.parent_exit,
        brk_fork_result.child_exit,
        brk_fork_result.parent_value,
        brk_fork_result.child_value,
        brk_fork_result.reaped,
        brk_fork_result.verified
    ));
    if !brk_fork_result.verified {
        serial::line("AEROS_LINUX_BRK_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let mmap_fork_result = scheduler::linux_mmap_fork_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_MMAP_FORK parent_exit={} child_exit={} parent_marker_second={:#x} parent_marker_reused={:#x} child_marker={:#x} reaped={} verified={}\n",
        mmap_fork_result.parent_exit,
        mmap_fork_result.child_exit,
        mmap_fork_result.parent_marker_second,
        mmap_fork_result.parent_marker_reused,
        mmap_fork_result.child_marker,
        mmap_fork_result.reaped,
        mmap_fork_result.verified
    ));
    if !mmap_fork_result.verified {
        serial::line("AEROS_LINUX_MMAP_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let fd_refcount_result = scheduler::fork_close_refcount_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_FD_REFCOUNT parent_exit={} reaped={} verified={}\n",
        fd_refcount_result.parent_exit, fd_refcount_result.reaped, fd_refcount_result.verified
    ));
    if !fd_refcount_result.verified {
        serial::line("AEROS_LINUX_FD_REFCOUNT_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let file_mmap_result = scheduler::file_mmap_self_test(&paging);
    serial::format(format_args!(
        "AEROS_LINUX_FILE_MMAP exit={} bytes={:?} reaped={} verified={}\n",
        file_mmap_result.exit_code,
        file_mmap_result.mapped_bytes,
        file_mmap_result.reaped,
        file_mmap_result.verified
    ));
    if !file_mmap_result.verified {
        serial::line("AEROS_LINUX_FILE_MMAP_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // Every scheduler self-test up to this point only ever spawns a tiny
    // hand-assembled probe; this is the first one to run a REAL,
    // already-loaded multi-segment ELF (the same /bin/aeros-init the
    // boot-time single-shot path above already ran: rust-static-pie, 3
    // real segments, distinct executable/writable pages) through the
    // fork/exec-capable per-process scheduler path instead.
    let real_elf_result = scheduler::real_elf_self_test(&paging, compiled_file.data, 74);
    serial::format(format_args!(
        "AEROS_SCHEDULED_REAL_ELF exit={} reaped={} verified={}\n",
        real_elf_result.exit_code, real_elf_result.reaped, real_elf_result.verified
    ));
    if !real_elf_result.verified {
        serial::line("AEROS_SCHEDULED_REAL_ELF_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // The big std-linked binary needs a multi-page stack (argv/auxv plus
    // musl start-up); it segfaulted under the scheduler with one page.
    let std_elf_result = scheduler::real_elf_self_test(&paging, std_file.data, 75);
    serial::format(format_args!(
        "AEROS_SCHEDULED_STD_ELF exit={} reaped={} verified={}\n",
        std_elf_result.exit_code, std_elf_result.reaped, std_elf_result.verified
    ));
    if !std_elf_result.verified {
        serial::line("AEROS_SCHEDULED_STD_ELF_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let threads_result = match vfs::file("/bin/aeros-threads") {
            Ok(file) => scheduler::threaded_elf_self_test(&paging, file.data, 76),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 76),
        };
        serial::format(format_args!(
            "AEROS_THREADS exit={} reaped={} verified={}\n",
            threads_result.exit_code, threads_result.reaped, threads_result.verified
        ));
        if !threads_result.verified {
            serial::line("AEROS_THREADS_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let ptrace_result = match vfs::file("/bin/aeros-ptrace") {
            Ok(file) => scheduler::threaded_elf_self_test(&paging, file.data, 77),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 77),
        };
        serial::format(format_args!(
            "AEROS_PTRACE exit={} reaped={} verified={}\n",
            ptrace_result.exit_code, ptrace_result.reaped, ptrace_result.verified
        ));
        if !ptrace_result.verified {
            serial::line("AEROS_PTRACE_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let sysx_result = match vfs::file("/bin/aeros-sysx") {
            Ok(file) => scheduler::threaded_elf_self_test(&paging, file.data, 89),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 89),
        };
        serial::format(format_args!(
            "AEROS_SYSX exit={} reaped={} verified={}\n",
            sysx_result.exit_code, sysx_result.reaped, sysx_result.verified
        ));
        if !sysx_result.verified {
            serial::line("AEROS_SYSX_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    // Real third-party programs (BusyBox, Debian's bash, Perl, Python, git...)
    // run as processes; the lines say which ran and how each ended. They take
    // minutes, so an ordinary boot leaves them to the boot test.
    // Aero's engine, without a model: it starts, says how it is used and
    // ends with 1.
    #[cfg(feature = "boot-test")]
    {
        let result = match vfs::file("/bin/aero-brain") {
            Ok(file) => scheduler::real_elf_self_test(&paging, file.data, 1),
            Err(_) => scheduler::real_elf_self_test(&paging, &[], 1),
        };
        serial::format(format_args!(
            "AEROS_AERO_STARTS exit={} reaped={} verified={}\n",
            result.exit_code, result.reaped, result.verified
        ));
        if !result.verified {
            serial::line("AEROS_AERO_STARTS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let apps_result = match vfs::file("/bin/aeros-apps") {
            Ok(file) => scheduler::threaded_elf_self_test(&paging, file.data, 90),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 90),
        };
        serial::format(format_args!(
            "AEROS_APPS exit={} reaped={} verified={}\n",
            apps_result.exit_code, apps_result.reaped, apps_result.verified
        ));
        if !apps_result.verified {
            serial::line("AEROS_APPS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let tty = syscall::tty::self_test();
        serial::format(format_args!("AEROS_TTY verified={tty}\n"));
        if !tty {
            serial::line("AEROS_TTY_FAILURE");
            arch::halt_forever();
        }
        let screen = desktop::screen_self_test();
        serial::format(format_args!("AEROS_TERMINAL_SCREEN verified={screen}\n"));
        if !screen {
            serial::line("AEROS_TERMINAL_SCREEN_FAILURE");
            arch::halt_forever();
        }
        let jobs = shell::foreground_job_self_test(shell_info);
        serial::format(format_args!("AEROS_TERMINAL_JOBS verified={jobs}\n"));
        if !jobs {
            serial::line("AEROS_TERMINAL_JOBS_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let before = swap::stats();
        let was_active = swap::active();
        let slots = swap::configure_partition(block::Disk::Virtio, 4096, 12288);
        let mut evicted = 0;
        let result = match vfs::file("/bin/aeros-swap") {
            Ok(file) => scheduler::threaded_elf_self_test_with(&paging, file.data, 88, || {
                evicted += scheduler::swap_out_pages(8)
            }),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 88),
        };
        let stats = swap::stats();
        swap::configure(block::Disk::Virtio, 0, 0);
        let verified = slots >= 1000
            && result.verified
            && evicted > 0
            && stats.written > before.written
            && stats.read > before.read
            && stats.in_use == 0
            && stats.failures == 0;
        serial::format(format_args!(
            "AEROS_SWAP slots={slots} exit={} reaped={} evicted={evicted} written={} read={} in_use={} failures={} verified={verified}\n",
            result.exit_code,
            result.reaped,
            stats.written - before.written,
            stats.read - before.read,
            stats.in_use,
            stats.failures
        ));
        let _ = was_active;
        if !verified {
            serial::line("AEROS_SWAP_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let result = match vfs::file("/bin/aeros-bench") {
            Ok(file) => scheduler::threaded_elf_self_test(&paging, file.data, 0),
            Err(_) => scheduler::threaded_elf_self_test(&paging, &[], 0),
        };
        serial::format(format_args!(
            "AEROS_BENCH_RESULT exit={} reaped={} verified={}\n",
            result.exit_code, result.reaped, result.verified
        ));
        if !result.verified {
            serial::line("AEROS_BENCH_RESULT_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    let big_mmap_result = scheduler::real_elf_self_test(&paging, &scheduler::BIG_MMAP_PROBE, 55);
    serial::format(format_args!(
        "AEROS_BIG_MMAP exit={} reaped={} verified={}\n",
        big_mmap_result.exit_code, big_mmap_result.reaped, big_mmap_result.verified
    ));
    if !big_mmap_result.verified {
        serial::line("AEROS_BIG_MMAP_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let linux_fw_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_FORK_WAIT_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_FORK_WAIT exit={} reaped={} verified={}\n",
        linux_fw_result.exit_code, linux_fw_result.reaped, linux_fw_result.verified
    ));
    if !linux_fw_result.verified {
        serial::line("AEROS_LINUX_FORK_WAIT_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let linux_exec_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_EXECVE_PROBE, 74);
    serial::format(format_args!(
        "AEROS_LINUX_EXECVE exit={} reaped={} verified={}\n",
        linux_exec_result.exit_code, linux_exec_result.reaped, linux_exec_result.verified
    ));
    if !linux_exec_result.verified {
        serial::line("AEROS_LINUX_EXECVE_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let linux_kill_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_KILL_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_KILL exit={} reaped={} verified={}\n",
        linux_kill_result.exit_code, linux_kill_result.reaped, linux_kill_result.verified
    ));
    if !linux_kill_result.verified {
        serial::line("AEROS_LINUX_KILL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let seccomp_result =
        scheduler::real_elf_self_test(&paging, &scheduler::SECCOMP_STRICT_PROBE, 137);
    serial::format(format_args!(
        "AEROS_SECCOMP_STRICT exit={} reaped={} verified={}\n",
        seccomp_result.exit_code, seccomp_result.reaped, seccomp_result.verified
    ));
    if !seccomp_result.verified {
        serial::line("AEROS_SECCOMP_STRICT_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let seccomp_filter_result =
            scheduler::real_elf_self_test(&paging, &scheduler::SECCOMP_FILTER_PROBE, 21);
        serial::format(format_args!(
            "AEROS_SECCOMP_FILTER exit={} reaped={} bpf={} verified={}\n",
            seccomp_filter_result.exit_code,
            seccomp_filter_result.reaped,
            seccomp::self_test(),
            seccomp_filter_result.verified && seccomp::self_test()
        ));
        if !(seccomp_filter_result.verified && seccomp::self_test()) {
            serial::line("AEROS_SECCOMP_FILTER_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let capability_result =
            scheduler::real_elf_self_test(&paging, &scheduler::CAPABILITY_PROBE, 22);
        let capability_pure =
            capability::self_test() && syscall::capability_enforcement_self_test();
        serial::format(format_args!(
            "AEROS_CAPABILITY exit={} reaped={} pure={} verified={}\n",
            capability_result.exit_code,
            capability_result.reaped,
            capability_pure,
            capability_result.verified && capability_pure
        ));
        if !(capability_result.verified && capability_pure) {
            serial::line("AEROS_CAPABILITY_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let started = time::monotonic_nanoseconds();
        let fuzz_probe =
            scheduler::real_elf_self_test(&paging, &syscall_fuzz_probe::SYSCALL_FUZZ_PROBE, 0);
        serial::format(format_args!(
            "AEROS_SYSCALL_FUZZ exit={} reaped={} elapsed_ms={} verified={}\n",
            fuzz_probe.exit_code,
            fuzz_probe.reaped,
            (time::monotonic_nanoseconds() - started) / 1_000_000,
            fuzz_probe.verified
        ));
        if !fuzz_probe.verified {
            // The calls it made last show where it stopped.
            trace::for_each(|entry| {
                serial::format(format_args!(
                    "AEROS_SYSCALL_FUZZ_LAST seq={} nr={} {} arg0={:#x}\n",
                    entry.sequence,
                    entry.number,
                    syscall::linux_syscall_name(entry.number),
                    entry.argument
                ));
            });
            serial::line("AEROS_SYSCALL_FUZZ_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    let exec_args_result =
        scheduler::linux_execve_args_self_test(&paging, &scheduler::LINUX_EXECVE_ARGS_PROBE);
    serial::format(format_args!(
        "AEROS_LINUX_EXECVE_ARGS exit={} argc={} arg1={} reaped={} verified={}\n",
        exec_args_result.exit_code,
        exec_args_result.argc,
        exec_args_result.arg1_matches,
        exec_args_result.reaped,
        exec_args_result.verified
    ));
    if !exec_args_result.verified {
        serial::line("AEROS_LINUX_EXECVE_ARGS_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let cow_before = arch::paging::cow_stats();
    let cow_probe = scheduler::real_elf_self_test(&paging, &scheduler::LINUX_COW_PROBE, 11);
    let cow_after = arch::paging::cow_stats();
    let cow_probe_ok =
        cow_probe.verified && cow_after.0 > cow_before.0 && cow_after.1 > cow_before.1;
    serial::format(format_args!(
        "AEROS_COW_FORK exit={} faults_delta={} copies_delta={} verified={}\n",
        cow_probe.exit_code,
        cow_after.0 - cow_before.0,
        cow_after.1 - cow_before.1,
        cow_probe_ok
    ));
    if !cow_probe_ok {
        serial::line("AEROS_COW_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let cow_k_before = arch::paging::cow_stats();
    let cow_k_probe =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_COW_KERNEL_PROBE, 11);
    let cow_k_after = arch::paging::cow_stats();
    let cow_k_ok = cow_k_probe.verified && cow_k_after.0 > cow_k_before.0;
    serial::format(format_args!(
        "AEROS_COW_KERNEL exit={} faults_delta={} verified={}\n",
        cow_k_probe.exit_code,
        cow_k_after.0 - cow_k_before.0,
        cow_k_ok
    ));
    if !cow_k_ok {
        serial::line("AEROS_COW_KERNEL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let signal_result = scheduler::real_elf_self_test(&paging, &scheduler::LINUX_SIGNAL_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_SIGNAL exit={} reaped={} verified={}\n",
        signal_result.exit_code, signal_result.reaped, signal_result.verified
    ));
    if !signal_result.verified {
        serial::line("AEROS_LINUX_SIGNAL_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let signal_mask_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_SIGNAL_MASK_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_SIGNAL_MASK exit={} reaped={} verified={}\n",
        signal_mask_result.exit_code, signal_mask_result.reaped, signal_mask_result.verified
    ));
    if !signal_mask_result.verified {
        serial::line("AEROS_LINUX_SIGNAL_MASK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let signal_child_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_SIGNAL_CHILD_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_SIGNAL_CHILD exit={} reaped={} verified={}\n",
        signal_child_result.exit_code, signal_child_result.reaped, signal_child_result.verified
    ));
    if !signal_child_result.verified {
        serial::line("AEROS_LINUX_SIGNAL_CHILD_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let async_before = syscall::async_signal_count();
        let signal_spin_result =
            scheduler::real_elf_self_test(&paging, &scheduler::LINUX_SIGNAL_SPIN_PROBE, 11);
        let async_signals = syscall::async_signal_count() - async_before;
        serial::format(format_args!(
            "AEROS_LINUX_SIGNAL_ASYNC exit={} reaped={} async={} verified={}\n",
            signal_spin_result.exit_code,
            signal_spin_result.reaped,
            async_signals,
            signal_spin_result.verified && async_signals > 0
        ));
        if !signal_spin_result.verified || async_signals == 0 {
            serial::line("AEROS_LINUX_SIGNAL_ASYNC_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    let itimer_before = syscall::async_signal_count();
    let itimer_result = scheduler::real_elf_self_test(&paging, &scheduler::LINUX_ITIMER_PROBE, 11);
    let itimer_signals = syscall::async_signal_count() - itimer_before;
    serial::format(format_args!(
        "AEROS_LINUX_ITIMER exit={} reaped={} async={} verified={}\n",
        itimer_result.exit_code,
        itimer_result.reaped,
        itimer_signals,
        itimer_result.verified && itimer_signals > 0
    ));
    if !itimer_result.verified || itimer_signals == 0 {
        serial::line("AEROS_LINUX_ITIMER_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let nanosleep_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_NANOSLEEP_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_NANOSLEEP exit={} reaped={} verified={}\n",
        nanosleep_result.exit_code, nanosleep_result.reaped, nanosleep_result.verified
    ));
    if !nanosleep_result.verified {
        serial::line("AEROS_LINUX_NANOSLEEP_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let pipe_fork_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_PIPE_FORK_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_PIPE_FORK exit={} reaped={} verified={}\n",
        pipe_fork_result.exit_code, pipe_fork_result.reaped, pipe_fork_result.verified
    ));
    if !pipe_fork_result.verified {
        serial::line("AEROS_LINUX_PIPE_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    let wnohang_result =
        scheduler::real_elf_self_test(&paging, &scheduler::LINUX_WNOHANG_PROBE, 11);
    serial::format(format_args!(
        "AEROS_LINUX_WNOHANG exit={} reaped={} verified={}\n",
        wnohang_result.exit_code, wnohang_result.reaped, wnohang_result.verified
    ));
    if !wnohang_result.verified {
        serial::line("AEROS_LINUX_WNOHANG_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // fork() shares pages copy-on-write: the fork tests above must have
    // triggered write faults that each produced a private copy.
    let (cow_faults, cow_copies) = arch::paging::cow_stats();
    serial::format(format_args!(
        "AEROS_COW faults={} copies={} verified={}\n",
        cow_faults,
        cow_copies,
        cow_faults >= 1 && cow_copies >= 1
    ));
    if !(cow_faults >= 1 && cow_copies >= 1) {
        serial::line("AEROS_COW_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // execve by VFS path: a raw probe replaces itself with the real
    // /bin/aeros-init ELF (exit 74 proves the new image ran with a valid
    // argv/auxv stack).
    let exec_path_result = scheduler::real_elf_self_test(&paging, &scheduler::EXEC_PATH_PROBE, 74);
    serial::format(format_args!(
        "AEROS_EXEC_PATH exit={} reaped={} verified={}\n",
        exec_path_result.exit_code, exec_path_result.reaped, exec_path_result.verified
    ));
    if !exec_path_result.verified {
        serial::line("AEROS_EXEC_PATH_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // A real compiled ELF that calls fork() itself (unlike /bin/aeros-init
    // or /bin/aeros-std-smoke, which never fork), proving
    // create_process_from_elf + fork_process genuinely work together for
    // a toolchain-built multi-segment binary, not just hand-assembled
    // single-page probes.
    let fork_probe_file = match vfs::file("/bin/aeros-fork-probe") {
        Ok(file) => file,
        Err(_) => {
            serial::line("AEROS_FORK_PROBE_NOT_FOUND");
            arch::halt_forever();
        }
    };
    let real_elf_fork_result = scheduler::real_elf_fork_self_test(&paging, fork_probe_file.data);
    serial::format(format_args!(
        "AEROS_SCHEDULED_REAL_ELF_FORK parent_exit={} marker={:#x} reaped={} verified={}\n",
        real_elf_fork_result.parent_exit,
        real_elf_fork_result.marker,
        real_elf_fork_result.reaped,
        real_elf_fork_result.verified
    ));
    if !real_elf_fork_result.verified {
        serial::line("AEROS_SCHEDULED_REAL_ELF_FORK_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // `run`/execve can also load a program straight from a persistent
    // volume (`/home`), not just the embedded `/bin/*` binaries: the same
    // real fork-capable ELF above, planted on `/home` and read back through
    // `vfs::with_home_file` instead of a `'static` slice. Skipped (treated
    // as passing) when no home volume is mounted.
    let (home_exec_planted, home_exec_ran) = if datafs::route("/home").is_some() {
        let planted = vfs::open_file("/home/EXECTEST", true, true, true, 0o755, true)
            .ok()
            .is_some_and(|descriptor| {
                let ok = vfs::write(descriptor, fork_probe_file.data, false)
                    == Ok(fork_probe_file.data.len());
                let _ = vfs::close(descriptor);
                ok
            });
        let ran = planted
            && vfs::with_home_file("/home/EXECTEST", |data, _mode| {
                scheduler::spawn_process_with(&paging, data, "/home/EXECTEST", &[b"/home/EXECTEST"])
            })
            .ok()
            .flatten()
            .is_some_and(|(id, _slot, _space)| scheduler::wait_for_child(id).is_some());
        let _ = vfs::remove("/home/EXECTEST", false);
        (planted, ran)
    } else {
        (true, true)
    };
    let home_exec_verified = home_exec_planted && home_exec_ran;
    serial::format(format_args!(
        "AEROS_HOME_EXEC planted={} ran={} verified={}\n",
        home_exec_planted, home_exec_ran, home_exec_verified
    ));
    if !home_exec_verified {
        serial::line("AEROS_HOME_EXEC_INVARIANT_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    // A separate, pre-existing gap noticed while adding /home exec support
    // above: the real Linux `execve` path had no antivirus gate at all
    // (unlike spawning a brand-new process, which already refused a
    // detected image) - an already-running process could `execve()` into
    // malware. `exec_current_user_task_path` refuses a detected image
    // before it ever touches scheduler state, so this is safe to call here
    // without a real running task to exec from.
    #[cfg(feature = "boot-test")]
    {
        let execve_blocked =
            scheduler::exec_current_user_task_path(&antivirus::eicar(), "/tmp/x").is_none();
        serial::format(format_args!(
            "AEROS_EXECVE_AV_GATE blocked={}\n",
            execve_blocked
        ));
        if !execve_blocked {
            serial::line("AEROS_EXECVE_AV_GATE_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        serial::format(format_args!(
            "AEROS_COMMANDS count={} shell=aersh elevation=ear unique={} parser={} privilege={} filesystem={} reauth={} redirection={} startup={} symlinks={} background_jobs={} firewall_command={} dmesg_command={} service_command={} text_tools={} priority_command={} crashes_command={} bench_command={} sigcheck_command={} pipelines={} strace_command={} fsck_command={} verified={}\n",
            commands.commands,
            commands.unique,
            commands.parser,
            commands.privilege,
            commands.filesystem,
            commands.reauth,
            commands.redirection,
            commands.startup,
            commands.symlinks,
            commands.background_jobs,
            commands.firewall_command,
            commands.dmesg_command,
            commands.service_command,
            commands.text_tools,
            commands.priority_command,
            commands.crashes_command,
            commands.bench_command,
            commands.sigcheck_command,
            commands.pipelines,
            commands.strace_command,
            commands.fsck_command,
            commands.verified
        ));
        if !commands.verified {
            serial::line("AEROS_COMMAND_INVARIANT_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    serial::format(format_args!(
        "AEROS_UI_CORE geometry={} scaling={} interaction={} frost={} max_frost_pixels={} verified={}\n",
        ui_core.geometry,
        ui_core.scaling,
        ui_core.interaction,
        ui_core.frost,
        aerui::MAX_FROST_PIXELS,
        ui_core.verified
    ));
    if !ui_core.verified {
        serial::line("AEROS_UI_CORE_FAILURE");
        #[cfg(feature = "boot-test")]
        arch::halt_forever();
    }
    serial::format(format_args!(
        "AEROS_KEYBOARD controller={} routed={} vector=52 queued={} dropped={} verified={}\n",
        keyboard.controller,
        keyboard.routed,
        keyboard.queue_bytes,
        keyboard.dropped,
        keyboard.verified
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_KEY_QUEUE verified={}\n",
        keyboard::queue_self_test()
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_QUICK_CLICKS keys_in_turn={} verified={}\n",
        keyboard::turns_self_test(),
        mouse::quick_clicks_self_test()
    ));
    serial::format(format_args!(
        "AEROS_MOUSE present={} routed={} vector=53 reporting={} absolute={} verified={}\n",
        mouse.present, mouse.routed, mouse.reporting, mouse.absolute, mouse.verified
    ));
    serial::format(format_args!(
        "AEROS_ACPI_EVENTS sci={} acpi_mode={} routed={} power_button={} gpe_handlers={} gpes_enabled={} ec={}\n",
        events.sci,
        events.acpi_mode,
        events.routed,
        events.power_button,
        events.handlers,
        events.enabled_gpes,
        events.embedded_controller
    ));
    let microcode_loaded = match ucode::load(ucode::BOOT_BLOB) {
        Ok(done) => done.failed == 0,
        Err(_) => false,
    };
    serial::format(format_args!(
        "AEROS_MICROCODE virtualised={} loaded={}\n",
        microcode::virtualised(),
        microcode_loaded
    ));
    serial::format(format_args!(
        "AEROS_PROTOCOLS wpa={} bluetooth={} tpm={}\n",
        wpa::self_test(),
        bthci::self_test(),
        if tpm_present { "present" } else { "absent" }
    ));
    serial::format(format_args!(
        "AEROS_PLATFORM framebuffer={}x{} stride={} rsdp={:#x} acpi_revision={} acpi_root={:#x} acpi_valid={}\n",
        boot.framebuffer.width,
        boot.framebuffer.height,
        boot.framebuffer.stride,
        boot.rsdp,
        acpi.revision,
        acpi.root_table,
        acpi.valid
    ));
    serial::format(format_args!(
        "AEROS_ACPI tables={} madt={:#x} madt_valid={} hpet={:#x} hpet_valid={} lapic={:#x} processors={} enabled={} ioapics={} overrides={}\n",
        acpi.table_count,
        acpi.madt_address,
        acpi.madt_valid,
        acpi.hpet_address,
        acpi.hpet_valid,
        acpi.local_apic_address,
        acpi.processor_count,
        acpi.enabled_processor_count,
        acpi.io_apic_count,
        acpi.interrupt_override_count
    ));
    if !acpi.valid || !acpi.madt_valid || !smp.verified {
        serial::line("AEROS_ACPI_INVARIANT_FAILURE");
        arch::halt_forever();
    }
    let power_report = power::inspect(&acpi);
    serial::format(format_args!(
        "AEROS_AML loaded={} tables={} nodes={} devices={} methods={} load_errors={} apic_mode={} s5_interpreted={}\n",
        namespace.loaded,
        namespace.tables,
        namespace.nodes,
        namespace.devices,
        namespace.methods,
        namespace.load_errors,
        namespace.apic_mode,
        power_report.s5_interpreted
    ));
    #[cfg(feature = "boot-test")]
    {
        let test = acpi_ns::self_test();
        let scan_matches = test.s5 == Some((power_report.slp_typ_a, power_report.slp_typ_b));
        let verified = namespace.loaded
            && namespace.load_errors == 0
            && namespace.apic_mode
            && test.pci_root
            && test.crs_ok
            && test.prt_entries >= 16
            && test.prt_links
            && test.com1_ok
            && test.link_crs_ok
            && test.sta_errors == 0
            && test.sta_ok > 0
            && scan_matches
            && power_report.s5_interpreted;
        serial::format(format_args!(
            "AEROS_AML_QUERIES s5={:?} matches_scan={} pci_root={} crs_ok={} prt_entries={} prt_links={} com1_ok={} link_crs_ok={} sta_ok={} sta_errors={} verified={}\n",
            test.s5,
            scan_matches,
            test.pci_root,
            test.crs_ok,
            test.prt_entries,
            test.prt_links,
            test.com1_ok,
            test.link_crs_ok,
            test.sta_ok,
            test.sta_errors,
            verified
        ));
        if !verified {
            serial::line("AEROS_AML_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        serial::format(format_args!(
            "AEROS_AML_STACK deepest={} budget={} verified={}\n",
            acpi_ns::deepest_stack(),
            aml::STACK_BUDGET,
            acpi_ns::deepest_stack() < aml::STACK_BUDGET / 2
        ));
        let (sleep_ms, loop_ms, waits) = acpi_ns::waits_self_test();
        serial::format(format_args!(
            "AEROS_AML_WAITS sleep_ms={} loop_ms={} verified={}\n",
            sleep_ms, loop_ms, waits
        ));
    }
    serial::format(format_args!(
        "AEROS_POWER fadt={} dsdt={} s5_found={} slp_typ_a={} slp_typ_b={} pm1a_cnt={:#x} pm1b_cnt={:#x} ready={}\n",
        power_report.fadt_present,
        power_report.dsdt_present,
        power_report.s5_found,
        power_report.slp_typ_a,
        power_report.slp_typ_b,
        power_report.pm1a_control_block,
        power_report.pm1b_control_block,
        power_report.ready
    ));
    power::set(power_report);
    // A normal boot hashes the boot image on a spare processor (the one below
    // the boot watchdog's) and the desktop loop checks it when it is done.
    #[cfg(not(feature = "boot-test"))]
    let background_measure = {
        let last = 63 - smp::online_mask().leading_zeros() as usize;
        let spare = if cfg!(feature = "screen-log") {
            last.saturating_sub(1)
        } else {
            last
        };
        measure::measure_boot_in_background(spare)
    };
    #[cfg(feature = "boot-test")]
    let background_measure = false;
    let image_measured = !background_measure && measure::measure_boot();
    let measured_status = if background_measure {
        measure::Status::NoReference
    } else {
        measure::compare(measure::REFERENCE_PATH)
    };
    if !background_measure {
        serial::format(format_args!(
            "AEROS_MEASURE entries=2 image_measured={image_measured} status={} register={}\n",
            measured_status.label(),
            measure::hex_text(&measure::register()).as_str()
        ));
        if measured_status == measure::Status::Changed {
            audit::record(
                "MEASURE",
                format_args!("ALERT: the boot image differs from the sealed one"),
            );
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let test = measure::self_test(image_measured);
        let verified = test.entries == 2
            && test.image_measured
            && test.register_chain
            && test.file_hash
            && test.seal_matches
            && test.tamper_detected
            && test.no_reference
            && measured_status != measure::Status::Changed;
        serial::format(format_args!(
            "AEROS_MEASURE_TEST entries={} image_measured={} register_chain={} file_hash={} seal_matches={} tamper_detected={} no_reference={} verified={verified}\n",
            test.entries,
            test.image_measured,
            test.register_chain,
            test.file_hash,
            test.seal_matches,
            test.tamper_detected,
            test.no_reference
        ));
        let update = update::self_test();
        let verified = update.applied
            && update.previous_kept
            && update.bad_signature_rejected
            && update.tampered_rejected
            && update.untrusted_rejected
            && update.rollback
            && update.torn == 0
            && update.crash_cases >= 10;
        serial::format(format_args!(
            "AEROS_UPDATE applied={} previous_kept={} bad_signature_rejected={} tampered_rejected={} untrusted_rejected={} rollback={} crash_cases={} torn={} verified={verified}\n",
            update.applied,
            update.previous_kept,
            update.bad_signature_rejected,
            update.tampered_rejected,
            update.untrusted_rejected,
            update.rollback,
            update.crash_cases,
            update.torn
        ));
        serial::format(format_args!(
            "AEROS_UPDATE_RACE refused={} verified={}\n",
            update.race_refused, update.race_refused
        ));
        if !verified {
            serial::line("AEROS_UPDATE_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }

    // AerOS Shield: load any signature updates left on the data volume
    // (absent on a fresh install; never fails the boot either way), then
    // primitives, a real scan -> quarantine -> restore round trip through
    // the VFS, and a scan of the whole filesystem.
    if let Some(loaded) = antivirus::load_default_signatures() {
        serial::format(format_args!(
            "AEROS_AV_SIGNATURES loaded={} skipped={} path={}\n",
            loaded.added,
            loaded.skipped,
            antivirus::DEFAULT_SIGNATURE_PATH
        ));
    }
    #[cfg(feature = "boot-test")]
    {
        stage("pre-av");
        if !auth::sha_self_test() {
            serial::line("AEROS_SHA_FAILURE");
            arch::halt_forever();
        }
        let av_self = antivirus::self_test();
        // The manual flow below needs the realtime hooks out of the way.
        antivirus::set_realtime(false);
        let av_flow = {
            let test = antivirus::eicar();
            let created = vfs::open_file("/tmp/AVTEST", true, true, false, 0o644, true).ok();
            let wrote = created.is_some_and(|descriptor| {
                let ok = vfs::write(descriptor, &test, false) == Ok(test.len());
                let _ = vfs::close(descriptor);
                ok
            });
            let mut report = antivirus::Report::new();
            antivirus::scan_path("/tmp/AVTEST", true, &mut report);
            let found = report.threats == 1;
            let moved = report.findings[0].is_some_and(|finding| finding.quarantined.is_some())
                && vfs::metadata("/tmp/AVTEST").is_err();
            let id = report.findings[0].and_then(|finding| finding.quarantined);
            let restored = id.is_some_and(|id| antivirus::restore(id).is_ok())
                && vfs::metadata("/tmp/AVTEST").is_ok();
            let _ = vfs::remove("/tmp/AVTEST", false);
            wrote && found && moved && restored
        };
        antivirus::set_realtime(true);
        // Realtime: writing a known-bad file and closing it gets it quarantined
        // on the spot, with no scan asked for.
        let av_realtime = {
            let created = vfs::open_file("/tmp/RT_TEST", true, true, false, 0o644, true).ok();
            let events_before = antivirus::event_seq();
            let wrote = created.is_some_and(|descriptor| {
                let ok = vfs::write(descriptor, &antivirus::eicar(), false) == Ok(68);
                let _ = vfs::close(descriptor);
                ok
            });
            let gone = vfs::metadata("/tmp/RT_TEST").is_err();
            let logged = antivirus::event_seq() > events_before;
            let mut found_id = None;
            antivirus::quarantine_list(|entry| {
                if entry.original.as_str() == "/tmp/RT_TEST" {
                    found_id = Some(entry.id);
                }
            });
            let leftover = found_id.is_some();
            if let Some(id) = found_id {
                let _ = antivirus::delete(id);
            }
            wrote && gone && logged && leftover
        };
        // The same realtime check, but through a real mounted /home volume
        // (datafs), which used to bypass every antivirus hook entirely - a
        // descriptor whose top bit is set (see `vfs::is_mounted_descriptor`)
        // returned early out of `vfs::open_file`/`write_at`/`close` before any
        // of the scanning code was reached. Skipped when no home volume is
        // mounted (e.g. real hardware with no second disk).
        let av_home_realtime = if datafs::route("/home").is_some() {
            let created = vfs::open_file("/home/RT_HOME_TEST", true, true, false, 0o644, true).ok();
            let events_before = antivirus::event_seq();
            let wrote = created.is_some_and(|descriptor| {
                let ok = vfs::write(descriptor, &antivirus::eicar(), false) == Ok(68);
                let _ = vfs::close(descriptor);
                ok
            });
            let gone = vfs::metadata("/home/RT_HOME_TEST").is_err();
            let logged = antivirus::event_seq() > events_before;
            let mut found_id = None;
            antivirus::quarantine_list(|entry| {
                if entry.original.as_str() == "/home/RT_HOME_TEST" {
                    found_id = Some(entry.id);
                }
            });
            let leftover = found_id.is_some();
            if let Some(id) = found_id {
                let _ = antivirus::delete(id);
            }
            wrote && gone && logged && leftover
        } else {
            true
        };
        let av_passed = antivirus::passed_self_test();
        let wallpaper_kept = desktop::wallpaper_self_test();
        let volume_passed = audio::volume_self_test();
        let delete_passed = store::delete_self_test();
        let gpu_guest_passed = svm::gpu_space::self_test();
        let gpu_stuck_passed = driver_lock::stuck_self_test();
        // `av delete` is supposed to make a quarantined file's bytes actually
        // gone, not just unlink the directory entry while the content sits
        // recoverable in its old disk sectors - checks that directly by
        // shredding a known non-zero payload and reading it back.
        let av_shred = {
            let path = "/tmp/AV_SHRED_TEST";
            // tmpfs (where /tmp lives) caps a single file at MUTABLE_FILE_BYTES
            // (4096) - this is the largest payload that fits, and it exactly
            // fills `shred`'s own 4096-byte zero buffer, so the write-in-place
            // path is exercised right up to that boundary.
            let payload = [0xa5u8; 4096];
            let created = vfs::open_file(path, true, true, false, 0o644, true).ok();
            let wrote = created.is_some_and(|descriptor| {
                let ok = vfs::write(descriptor, &payload, false) == Ok(payload.len());
                let _ = vfs::close(descriptor);
                ok
            });
            antivirus::shred(path);
            let zeroed = vfs::open_file_raw(path).is_ok_and(|descriptor| {
                let mut buffer = [0xffu8; 4096];
                let mut total = 0usize;
                while total < buffer.len() {
                    match vfs::read(descriptor, &mut buffer[total..]) {
                        Ok(0) => break,
                        Ok(count) => total += count,
                        Err(_) => break,
                    }
                }
                let _ = vfs::close(descriptor);
                total == buffer.len() && buffer.iter().all(|&byte| byte == 0)
            });
            let _ = vfs::remove(path, false);
            wrote && zeroed
        };
        let av_quarantine_encrypted = antivirus::quarantine_encryption_self_test();
        let mut av_report = antivirus::Report::new();
        antivirus::scan_path("/", false, &mut av_report);
        serial::format(format_args!(
            "AEROS_AV signatures={} self_test={} quarantine_flow={} quarantine_encrypted={} realtime={} home_realtime={} shred={} scanned_files={} threats={} unreadable={} verified={}\n",
            antivirus::signature_count(),
            av_self,
            av_flow,
            av_quarantine_encrypted,
            av_realtime,
            av_home_realtime,
            av_shred,
            av_report.files,
            av_report.threats,
            av_report.errors,
            av_self
                && av_flow
                && av_quarantine_encrypted
                && av_realtime
                && av_home_realtime
                && av_shred
                && av_report.threats == 0
        ));
        for finding in av_report.findings.iter().flatten() {
            serial::format(format_args!(
                "AEROS_AV_FINDING class={} name={} path={}\n",
                finding.detection.class.label(),
                finding.detection.name,
                finding.path.as_str()
            ));
        }
        if !(av_self
            && av_flow
            && av_quarantine_encrypted
            && av_realtime
            && av_home_realtime
            && av_passed
            && wallpaper_kept
            && volume_passed
            && delete_passed
            && gpu_guest_passed
            && gpu_stuck_passed
            && av_shred)
        {
            serial::line("AEROS_AV_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
    }
    #[cfg(not(feature = "boot-test"))]
    antivirus::set_realtime(true);

    #[cfg(feature = "boot-test")]
    {
        let audit_verified = audit::self_test();
        serial::format(format_args!("AEROS_AUDIT verified={}\n", audit_verified));
        if !audit_verified {
            serial::line("AEROS_AUDIT_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }

    let mut framebuffer = unsafe { FrameBuffer::new(desktop_framebuffer) };
    // SAFETY: single-threaded boot; the panic handler only reads it.
    unsafe { *PANIC_SCREEN.0.get() = Some(framebuffer.info()) };
    {
        let info = framebuffer.info();
        let allocated =
            desktop::allocate_screen_buffers(&mut frames, info.stride.saturating_mul(info.height));
        serial::format(format_args!(
            "AEROS_SCREEN_BUFFERS pixels={} allocated={}\n",
            info.stride.saturating_mul(info.height),
            allocated
        ));
    }
    #[cfg(feature = "boot-test")]
    {
        let ui_render = aerui::render_self_test(&mut framebuffer);
        serial::format(format_args!(
            "AEROS_UI_RENDER pixels={} captured={} changed={} corner_clipped={} verified={}\n",
            ui_render.pixels,
            ui_render.captured,
            ui_render.changed,
            ui_render.corner_clipped,
            ui_render.verified
        ));
        if !ui_render.verified {
            serial::line("AEROS_UI_RENDER_FAILURE");
            #[cfg(feature = "boot-test")]
            arch::halt_forever();
        }
        let desktop_render = desktop::render_self_test(&mut framebuffer, &fonts);
        serial::format(format_args!(
            "AEROS_DESKTOP wallpaper={} dock={} app_switcher={} quick_settings={} window={} button={} input={} verified={}\n",
            desktop_render.wallpaper,
            desktop_render.dock,
            desktop_render.app_switcher,
            desktop_render.quick_settings,
            desktop_render.window,
            desktop_render.button,
            desktop_render.input,
            desktop_render.verified
        ));
        if !desktop_render.verified {
            serial::line("AEROS_DESKTOP_FAILURE");
            arch::halt_forever();
        }
        let window_animation = desktop::window_animation_self_test();
        serial::format(format_args!(
            "AEROS_WINDOW_ANIMATION mirror=true monotonic=true centered=true verified={}\n",
            window_animation
        ));
        if !window_animation {
            serial::line("AEROS_WINDOW_ANIMATION_FAILURE");
            arch::halt_forever();
        }
        let text_processing_valid = desktop::text_processing_self_test();
        serial::format(format_args!(
            "AEROS_TEXT_WRAP verified={}\n",
            text_processing_valid
        ));
        if !text_processing_valid {
            serial::line("AEROS_TEXT_WRAP_FAILURE");
            arch::halt_forever();
        }
    }
    let health = ui::BootHealth {
        cpu: &cpu,
        memory: &boot.memory,
        allocator: frames.stats(),
        acpi_valid: acpi.valid,
        topology_valid: acpi.madt_valid,
        allocator_valid: allocator_check,
        architecture_valid: descriptors.loaded && interrupts_valid && smp.verified,
        timer_valid: timer_ticks >= 4 && apic.verified && ioapic.verified && time.verified,
        paging_valid: paging.verified && paging.write_protect_enabled,
        heap_valid,
        user_valid: user_probe.verified
            && init_process.verified
            && compiled_process.verified
            && std_process.verified
            && fault_process.verified
            && fault_stats.faults == 1
            && process_reap_valid,
        vfs_valid: vfs_stats.verified
            && tmpfs_valid
            && elf_valid
            && compiled_image.self_test()
            && std_image.self_test(),
        pci_valid: pci_summary.verified,
        storage_valid: ahci.verified && partitions.verified && fat.verified,
        network_valid: network.verified
            && internet.dhcp_verified
            && internet.verified
            && internet.dns_verified,
        scheduler_valid: scheduler_valid && preemption_valid,
    };
    ui::draw_boot_complete(&mut framebuffer, &fonts, health);

    // Harmless to do even in a `test.ps1` boot-test run (which exits via
    // `debug_exit` below before `desktop::run` is ever reached, so nothing
    // further checks the result there) - keeping this call unconditional
    // avoids needing a `#[cfg]` split just to dodge a dead-code warning on
    // the `bind`/`SET_SCANOUT` path in that build.
    virtio_gpu::bind(&framebuffer, &mut frames);
    desktop::install_hardware_cursor(&mut frames);

    memory::install_primary(frames);
    memory::tend_pool(true);
    svm::linux_release_early();
    let (pool, in_use) = memory::pool_pages();
    serial::format(format_args!(
        "AEROS_POOL_AFTER_START pages={pool} in_use={in_use} firmware_left={} verified={}\n",
        boot.memory.firmware_pages(),
        memory::pool_self_test()
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_POOL_GROWTH verified={}\n",
        memory::pool_growth_test()
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_HEAP_PIECE verified={}\n",
        memory::heap_piece_test()
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_GUEST_DMI verified={}\n",
        guest_dmi::self_test()
    ));
    #[cfg(feature = "boot-test")]
    serial::format(format_args!(
        "AEROS_MEMORY_BORDER verified={}\n",
        memory::border_test()
    ));
    #[cfg(feature = "boot-test")]
    image::self_test();
    #[cfg(feature = "boot-test")]
    keymap::self_test();
    #[cfg(feature = "boot-test")]
    font::truetype_self_test();
    #[cfg(feature = "boot-test")]
    system_fonts_self_test();
    #[cfg(feature = "boot-test")]
    screenshot::self_test(&framebuffer);
    #[cfg(feature = "boot-test")]
    logo::self_test();
    #[cfg(feature = "boot-test")]
    {
        let started = time::monotonic_nanoseconds();
        let lines = shell::fuzz_commands(shell_info, 2_500);
        serial::format(format_args!(
            "AEROS_SHELL_FUZZ lines={} elapsed_ms={} verified={}\n",
            lines,
            (time::monotonic_nanoseconds() - started) / 1_000_000,
            lines == 2_500
        ));
    }
    #[cfg(feature = "boot-test")]
    {
        if !arch::paging::shared_fault_self_test(&paging) {
            serial::line("AEROS_SHARED_FAULT_FAILURE");
            arch::halt_forever();
        }
        let area = arch::paging::bigarea::self_test(&paging);
        let free = || memory::TRACKED_FREE_PAGES.load(core::sync::atomic::Ordering::Relaxed);
        let before = free();
        let result = scheduler::real_elf_self_test(&paging, &scheduler::BIG_AREA_PROBE, 55);
        let returned = free() == before;
        serial::format(format_args!(
            "AEROS_BIG_AREA_PROGRAM exit={} reaped={} returned={returned} verified={}\n",
            result.exit_code,
            result.reaped,
            result.verified && returned
        ));
        if !(area && result.verified && returned) {
            serial::line("AEROS_BIG_AREA_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let smp_user = scheduler::smp_user_self_test(&paging);
        serial::format(format_args!(
            "AEROS_SMP_USER enabled={} timed_out={} exit_a={} exit_b={} cpu_a={} cpu_b={} overlap_permille={} syscall_exit_c={} syscall_exit_d={} syscalls={} kernel_entries={} contended={} acquisitions={} spins={} relaxes={} try_failed={} dispatched={:?} clean={} verified={}\n",
            smp_user.enabled,
            smp_user.timed_out,
            smp_user.exit_a,
            smp_user.exit_b,
            smp_user.cpu_a,
            smp_user.cpu_b,
            smp_user.overlap_permille,
            smp_user.syscall_exit_c,
            smp_user.syscall_exit_d,
            smp_user.syscalls,
            smp_user.kernel_entries,
            smp_user.contended,
            smp_user.acquisitions,
            smp_user.spins,
            smp_user.relaxes,
            smp_user.try_failed,
            smp_user.dispatched,
            smp_user.clean,
            smp_user.verified
        ));
        if !smp_user.verified {
            serial::line("AEROS_SMP_USER_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let program = |path: &str| vfs::file(path).map_or(&[][..], |file| file.data);
        let parallel = scheduler::smp_threads_self_test(&paging, program("/bin/aeros-parallel"));
        serial::format(format_args!(
            "AEROS_SMP_THREADS enabled={} exit={} timed_out={} clean={} verified={} elapsed_ms={}\n",
            parallel.enabled,
            parallel.exit,
            parallel.timed_out,
            parallel.clean,
            parallel.verified,
            parallel.elapsed_ms
        ));
        if !parallel.verified {
            serial::line("AEROS_SMP_THREADS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let programs: [(&[u8], u64); 6] = [
            (program("/bin/aeros-init"), 74),
            (program("/bin/aeros-std-smoke"), 75),
            (program("/bin/aeros-threads"), 76),
            (program("/bin/aeros-ptrace"), 77),
            (&scheduler::LINUX_PIPE_FORK_PROBE, 11),
            (program("/bin/aeros-bench"), 0),
        ];
        let smp_programs = scheduler::smp_programs_self_test(&paging, &programs);
        serial::format(format_args!(
            "AEROS_SMP_PROGRAMS enabled={} run={} passed={} first_failure={} first_failure_exit={} dispatched={:?} verified={}\n",
            smp_programs.enabled,
            smp_programs.run,
            smp_programs.passed,
            smp_programs.first_failure as isize,
            smp_programs.first_failure_exit,
            smp_programs.dispatched,
            smp_programs.verified
        ));
        if !smp_programs.verified {
            serial::line("AEROS_SMP_PROGRAMS_INVARIANT_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    acpi_events::power_button_test();
    #[cfg(feature = "boot-test")]
    {
        let (stack_used, stack_fits) = smp::stack_use();
        serial::format(format_args!(
            "AEROS_AP_STACK used={stack_used} verified={stack_fits}\n"
        ));
        if !stack_fits {
            serial::line("AEROS_AP_STACK_INVARIANT_FAILURE");
            arch::halt_forever();
        }
        let completion = shell::completion_self_test(shell_info);
        serial::format(format_args!("AEROS_SHELL_COMPLETE verified={completion}\n"));
        if !completion {
            serial::line("AEROS_SHELL_COMPLETE_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let restored = pci::restore_self_test();
        serial::format(format_args!("AEROS_PCI_RESTORE verified={restored}\n"));
        if !restored {
            serial::line("AEROS_PCI_RESTORE_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    {
        let raid = raid::self_test();
        serial::format(format_args!(
            "AEROS_RAID linear={} stripe={} mirror={} degraded={} resync={} block_layer={} refused={} headers={} verified={}\n",
            raid.linear,
            raid.stripe,
            raid.mirror,
            raid.degraded,
            raid.resync,
            raid.block_layer,
            raid.refused,
            raid.headers,
            raid.verified
        ));
        if !raid.verified {
            serial::line("AEROS_RAID_FAILURE");
            arch::halt_forever();
        }
    }
    #[cfg(feature = "boot-test")]
    if !sleep::driver_self_test() {
        serial::line("AEROS_DRIVER_RESUME_FAILURE");
        arch::halt_forever();
    }
    #[cfg(feature = "boot-test")]
    {
        let bad = scheduler::bad_accesses();
        let mut index = 0;
        while let Some((file, line, count, why)) = scheduler::bad_access_site(index) {
            serial::format(format_args!(
                "AEROS_SCHED_ACCESS_SITE {}:{} count={} interrupts_on={} other_cpu={} not_desktop={}\n",
                file,
                line,
                count,
                why & 1 != 0,
                why & 2 != 0,
                why & 4 != 0
            ));
            index += 1;
        }
        serial::format(format_args!(
            "AEROS_SCHED_ACCESS bad={} verified={}\n",
            bad,
            bad == 0
        ));
    }
    stage("ready");
    if cfg!(feature = "panic-demo") {
        panic!("demonstration panic: the screen shows this text, the location and a title");
    }
    serial::line("AEROS_READY");

    #[cfg(feature = "boot-test")]
    unsafe {
        arch::debug_exit(0x10);
    }

    #[cfg(not(feature = "boot-test"))]
    {
        // With another processor online, user programs run on it while the
        // bootstrap processor keeps the desktop going.
        scheduler::initialize();
        let enabled = scheduler::enable_smp(cfg!(feature = "linux-guest"));
        serial::format(format_args!("AEROS_SMP_TASKS enabled={enabled}\n"));
    }

    #[cfg(feature = "screen-log")]
    {
        bootscreen::stop();
        DESKTOP_STARTED.store(true, core::sync::atomic::Ordering::Release);
    }
    desktop::run(&mut framebuffer, &fonts, shell_info)
}

/// The fonts in the system image (all of initramfs_fonts, none in a copy
/// without them)
/// parse with the kernel's TrueType decoder, map Latin and Western European
/// characters, and rasterize.
#[cfg(feature = "boot-test")]
fn system_fonts_self_test() {
    let mut bitmap = truetype::GlyphBitmap::empty();
    let (mut fonts, mut readable) = (0, 0);
    for entry in initramfs_fonts::FONT_FILES.iter() {
        if !entry.path.ends_with(".ttf") {
            continue;
        }
        fonts += 1;
        let Some(font) = truetype::TrueType::parse(entry.data) else {
            continue;
        };
        let mapped = ['A', 'g', 'ß', '€']
            .iter()
            .all(|&character| font.glyph_index(character as u32).is_some());
        let drawn = font.glyph_index('A' as u32).is_some_and(|glyph| {
            font.rasterize(glyph, 24, &mut bitmap) && bitmap.width > 0 && bitmap.height > 0
        });
        if mapped && drawn {
            readable += 1;
        }
    }
    let verified =
        fonts == initramfs_fonts::FONT_FILES.len().saturating_sub(1) && readable == fonts;
    serial::format(format_args!(
        "AEROS_SYSTEM_FONTS fonts={fonts} readable={readable} verified={verified}\n"
    ));
    if !verified {
        serial::line("AEROS_SYSTEM_FONTS_FAILURE");
        arch::halt_forever();
    }
}
