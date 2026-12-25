use core::arch::{asm, x86_64::__cpuid};

pub mod apic;
pub mod fpu;
pub mod gdt;
pub mod interrupts;
pub mod paging;
pub mod pixels;
pub mod sha;
pub mod syscall_entry;
pub mod user;

#[derive(Clone, Copy)]
pub struct CpuInfo {
    vendor: [u8; 12],
    pub max_basic_leaf: u32,
    pub nx: bool,
    pub syscall: bool,
    pub one_gib_pages: bool,
    pub x2apic: bool,
    pub smep: bool,
    pub smap: bool,
    pub invariant_tsc: bool,
    pub rdtscp: bool,
    pub rdrand: bool,
    pub rdseed: bool,
    pub fxsave: bool,
    pub sse: bool,
    pub xsave: bool,
    pub avx: bool,
    brand: [u8; 48],
}

impl CpuInfo {
    pub fn detect() -> Self {
        let basic = __cpuid(0);
        let mut vendor = [0u8; 12];
        vendor[0..4].copy_from_slice(&basic.ebx.to_le_bytes());
        vendor[4..8].copy_from_slice(&basic.edx.to_le_bytes());
        vendor[8..12].copy_from_slice(&basic.ecx.to_le_bytes());

        let leaf1 = if basic.eax >= 1 {
            __cpuid(1)
        } else {
            __cpuid(0)
        };
        let leaf7 = if basic.eax >= 7 {
            __cpuid(7)
        } else {
            __cpuid(0)
        };
        let extended = __cpuid(0x8000_0000);
        let leaf_ext1 = if extended.eax >= 0x8000_0001 {
            __cpuid(0x8000_0001)
        } else {
            __cpuid(0)
        };
        let leaf_ext7 = if extended.eax >= 0x8000_0007 {
            __cpuid(0x8000_0007)
        } else {
            __cpuid(0)
        };

        let mut brand = [0u8; 48];
        if extended.eax >= 0x8000_0004 {
            for (index, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
                let regs = __cpuid(leaf);
                for (slot, value) in [regs.eax, regs.ebx, regs.ecx, regs.edx].iter().enumerate() {
                    let at = index * 16 + slot * 4;
                    brand[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }

        Self {
            vendor,
            brand,
            max_basic_leaf: basic.eax,
            nx: leaf_ext1.edx & (1 << 20) != 0,
            syscall: leaf_ext1.edx & (1 << 11) != 0,
            one_gib_pages: leaf_ext1.edx & (1 << 26) != 0,
            x2apic: leaf1.ecx & (1 << 21) != 0,
            smep: leaf7.ebx & (1 << 7) != 0,
            smap: leaf7.ebx & (1 << 20) != 0,
            invariant_tsc: leaf_ext7.edx & (1 << 8) != 0,
            rdtscp: leaf_ext1.edx & (1 << 27) != 0,
            rdrand: leaf1.ecx & (1 << 30) != 0,
            rdseed: leaf7.ebx & (1 << 18) != 0,
            fxsave: leaf1.edx & (1 << 24) != 0,
            sse: leaf1.edx & (1 << 25) != 0,
            xsave: leaf1.ecx & (1 << 26) != 0,
            avx: leaf1.ecx & (1 << 28) != 0,
        }
    }

    /// The marketing name from CPUID (empty when the CPU has none).
    pub fn brand(&self) -> &str {
        let end = self.brand.iter().position(|b| *b == 0).unwrap_or(48);
        core::str::from_utf8(&self.brand[..end])
            .unwrap_or("")
            .trim()
    }

    pub fn vendor(&self) -> &str {
        core::str::from_utf8(&self.vendor).unwrap_or("unknown")
    }
}

pub fn disable_interrupts() {
    // SAFETY: only clears this processor's interrupt flag.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
    }
}

/// Interrupts off on this processor until dropped, then back as they were.
pub struct InterruptsOff {
    were_on: bool,
}

impl InterruptsOff {
    pub fn new() -> Self {
        let were_on = interrupts_enabled();
        disable_interrupts();
        Self { were_on }
    }
}

impl Default for InterruptsOff {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InterruptsOff {
    fn drop(&mut self) {
        if self.were_on {
            enable_interrupts();
        }
    }
}

/// Whether this processor takes interrupts now (RFLAGS.IF).
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: pushes RFLAGS and pops it into a register; nothing else changes.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags & (1 << 9) != 0
}

pub fn enable_interrupts() {
    // SAFETY: only sets this processor's interrupt flag; every vector has a handler.
    unsafe {
        asm!("sti", options(nomem, nostack, preserves_flags));
    }
}

pub fn wait_for_interrupt() {
    let start = crate::time::monotonic_nanoseconds();
    if crate::kernel_lock::active() && crate::kernel_lock::held_by_me() {
        crate::scheduler::idle_wait();
    } else {
        // SAFETY: waits for the next interrupt; every vector has a handler.
        unsafe {
            asm!("sti; hlt", options(nomem, nostack));
        }
    }
    crate::sysmon::add_idle(crate::time::monotonic_nanoseconds().saturating_sub(start));
}

/// Tries the FADT reset register, then the keyboard controller's reset line,
/// then the chipset's reset port (0xcf9): many laptops ignore one of them.
pub fn reboot() -> ! {
    disable_interrupts();
    let settle = || {
        for _ in 0..50_000_000 {
            core::hint::spin_loop();
        }
    };
    if let Some((space, address, value)) = crate::acpi::reset_register() {
        match space {
            // SAFETY: the firmware's reset register, checked mapped just above.
            0 if paging::kernel_range_mapped(address, 1) => unsafe {
                core::ptr::write_volatile(address as usize as *mut u8, value);
            },
            // SAFETY: the firmware's reset port (I/O space), as the FADT names it.
            1 => unsafe { outb(address as u16, value) },
            2 => crate::pci::config_write(
                0,
                (address >> 32) as u8,
                (address >> 16) as u8,
                address as u16,
                1,
                u64::from(value),
            ),
            _ => {}
        }
        settle();
    }
    for _ in 0..100_000 {
        // SAFETY: restarting the machine: the keyboard controller's and chipset's reset ports.
        if unsafe { inb(0x64) } & 2 == 0 {
            unsafe {
                outb(0x64, 0xfe);
            }
            break;
        }
        core::hint::spin_loop();
    }
    settle();
    // SAFETY: restarting the machine: the keyboard controller's and chipset's reset ports.
    unsafe {
        outb(0xcf9, 0x02);
        for _ in 0..1000 {
            core::hint::spin_loop();
        }
        outb(0xcf9, 0x06);
    }
    halt_forever()
}

pub fn halt_forever() -> ! {
    loop {
        // SAFETY: stops this processor for good.
        unsafe {
            asm!("cli; hlt", options(nomem, nostack));
        }
    }
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: the caller's.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: the caller's.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: the caller's.
    unsafe {
        asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: the caller's.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn outl(port: u16, value: u32) {
    // SAFETY: the caller's.
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags));
    }
}

/// # Safety
/// Port I/O changes hardware state: the caller owns the device behind `port`.
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: the caller's.
    unsafe {
        asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack, preserves_flags));
    }
    value
}

#[cfg(feature = "boot-test")]
/// # Safety
/// Ends a QEMU run through its debug-exit port; on real hardware the port is unused.
pub unsafe fn debug_exit(value: u32) {
    // SAFETY: the caller's.
    unsafe { outl(0xf4, value) }
}
