//! The ACPI namespace: the firmware's DSDT and SSDTs run through the AML
//! interpreter, with port I/O, mapped memory and PCI configuration space
//! behind it. Used for the soft-off sleep type, PCI interrupt routing and
//! resource queries, and the `acpi` shell command.

use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::acpi::{self, AcpiInfo};
use crate::aml::{self, Aml, Hooks, NodeKind, Resource, Value};
use crate::arch;
use crate::ec;
use crate::sync::TicketLock;

const HOOKS: Hooks = Hooks {
    io_read,
    io_write,
    mem_read,
    mem_write,
    pci_read,
    pci_write,
    ec_read,
    ec_write,
    now_ns,
};

static AML: TicketLock<Aml> = TicketLock::new(Aml::new(HOOKS));

/// For the fuzz round: hooks that touch no hardware and a clock that races
/// ahead, so a firmware loop or sleep ends at once.
#[cfg(feature = "boot-test")]
static FUZZ_CLOCK: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "boot-test")]
const QUIET_HOOKS: Hooks = Hooks {
    io_read: |_, _| u64::MAX,
    io_write: |_, _, _| {},
    mem_read: |_, _| None,
    mem_write: |_, _, _| false,
    pci_read: |_, _, _, _, _| u64::MAX,
    pci_write: |_, _, _, _, _, _| {},
    ec_read: |_| None,
    ec_write: |_, _| false,
    now_ns: || FUZZ_CLOCK.fetch_add(50_000_000, core::sync::atomic::Ordering::Relaxed),
};
#[cfg(feature = "boot-test")]
static FUZZ_AML: TicketLock<Aml> = TicketLock::new(Aml::new(QUIET_HOOKS));
#[cfg(feature = "boot-test")]
static DSDT: TicketLock<(u64, usize)> = TicketLock::new((0, 0));
static REPORT: TicketLock<Report> = TicketLock::new(Report::EMPTY);

#[derive(Clone, Copy)]
pub struct Report {
    pub loaded: bool,
    pub tables: usize,
    pub nodes: usize,
    pub devices: usize,
    pub methods: usize,
    pub load_errors: u32,
    pub apic_mode: bool,
}

impl Report {
    const EMPTY: Self = Self {
        loaded: false,
        tables: 0,
        nodes: 0,
        devices: 0,
        methods: 0,
        load_errors: 0,
        apic_mode: false,
    };
}

fn io_read(port: u16, bytes: u8) -> u64 {
    // SAFETY: the firmware's own AML decides which ports it reads.
    unsafe {
        match bytes {
            1 => arch::inb(port) as u64,
            2 => arch::inw(port) as u64,
            _ => arch::inl(port) as u64,
        }
    }
}

fn io_write(port: u16, bytes: u8, value: u64) {
    // SAFETY: as above.
    unsafe {
        match bytes {
            1 => arch::outb(port, value as u8),
            2 => arch::outw(port, value as u16),
            _ => arch::outl(port, value as u32),
        }
    }
}

fn mem_read(address: u64, bytes: u8) -> Option<u64> {
    if !arch::paging::kernel_range_mapped(address, bytes as u64) {
        return None;
    }
    let pointer = address as usize;
    // SAFETY: the range is mapped; a device register or firmware table.
    arch::paging::with_kernel_tables(|| unsafe {
        Some(match bytes {
            1 => core::ptr::read_volatile(pointer as *const u8) as u64,
            2 => core::ptr::read_volatile(pointer as *const u16) as u64,
            4 => core::ptr::read_volatile(pointer as *const u32) as u64,
            _ => core::ptr::read_volatile(pointer as *const u64),
        })
    })
}

fn mem_write(address: u64, bytes: u8, value: u64) -> bool {
    if !arch::paging::kernel_range_mapped(address, bytes as u64) {
        return false;
    }
    let pointer = address as usize;
    // SAFETY: as above.
    arch::paging::with_kernel_tables(|| unsafe {
        match bytes {
            1 => core::ptr::write_volatile(pointer as *mut u8, value as u8),
            2 => core::ptr::write_volatile(pointer as *mut u16, value as u16),
            4 => core::ptr::write_volatile(pointer as *mut u32, value as u32),
            _ => core::ptr::write_volatile(pointer as *mut u64, value),
        }
    });
    true
}

fn pci_read(bus: u8, slot: u8, function: u8, offset: u16, bytes: u8) -> u64 {
    crate::pci::config_read(bus, slot, function, offset, bytes)
}

fn pci_write(bus: u8, slot: u8, function: u8, offset: u16, bytes: u8, value: u64) {
    crate::pci::config_write(bus, slot, function, offset, bytes, value);
}

fn now_ns() -> u64 {
    crate::time::monotonic_nanoseconds()
}

static EC_DATA: AtomicU32 = AtomicU32::new(0);
static EC_COMMAND: AtomicU32 = AtomicU32::new(0);
static EC_LOCK: TicketLock<()> = TicketLock::new(());

/// The embedded controller's ports, which AML reaches through its
/// `EmbeddedControl` operation regions.
pub fn set_embedded_controller(data: u16, command: u16) {
    EC_DATA.store(data as u32, Ordering::Release);
    EC_COMMAND.store(command as u32, Ordering::Release);
}

struct EcPorts {
    data: u16,
    command: u16,
}

impl ec::Bus for EcPorts {
    fn status(&mut self) -> u8 {
        // SAFETY: the controller's own ports, from its `_CRS`.
        unsafe { arch::inb(self.command) }
    }

    fn read_data(&mut self) -> u8 {
        // SAFETY: as above.
        unsafe { arch::inb(self.data) }
    }

    fn write_command(&mut self, value: u8) {
        // SAFETY: as above.
        unsafe { arch::outb(self.command, value) }
    }

    fn write_data(&mut self, value: u8) {
        // SAFETY: as above.
        unsafe { arch::outb(self.data, value) }
    }

    fn now_ns(&mut self) -> u64 {
        crate::time::monotonic_nanoseconds()
    }
}

fn ec_ports() -> Option<EcPorts> {
    let command = EC_COMMAND.load(Ordering::Acquire);
    (command != 0).then(|| EcPorts {
        data: EC_DATA.load(Ordering::Acquire) as u16,
        command: command as u16,
    })
}

fn ec_read(offset: u8) -> Option<u8> {
    let mut ports = ec_ports()?;
    let _serialized = EC_LOCK.lock();
    ec::read(&mut ports, offset)
}

fn ec_write(offset: u8, value: u8) -> bool {
    let Some(mut ports) = ec_ports() else {
        return false;
    };
    let _serialized = EC_LOCK.lock();
    ec::write(&mut ports, offset, value)
}

/// The next event the embedded controller is holding, if any.
pub fn ec_query() -> Option<u8> {
    let mut ports = ec_ports()?;
    let _serialized = EC_LOCK.lock();
    ec::query(&mut ports)
}

/// Runs `\_SB._INI` and the `_INI` method of every device the firmware says
/// is present, in load order. Laptop tables use them to record which
/// operating system they are talking to.
fn run_initialisers(aml: &mut Aml) {
    let system_bus = aml.find("\\_SB_");
    for index in 0..aml.node_count() {
        let node = index as u16;
        if aml.node_kind(node) != NodeKind::Device && Some(node) != system_bus {
            continue;
        }
        if let Some(status) = aml.child_node(node, b"_STA")
            && let Ok(value) = aml.evaluate_node(status, &[])
            && let Some(bits) = aml.integer(value)
            && bits & 0b1001 == 0
        {
            continue;
        }
        if let Some(initialiser) = aml.child_node(node, b"_INI") {
            let _ = aml.evaluate_node(initialiser, &[]);
        }
    }
}

/// Loads the DSDT and every SSDT and tells the firmware the system uses the
/// APIC (`_PIC`).
pub fn initialize(acpi: &AcpiInfo) -> Report {
    let mut aml = AML.lock();
    aml.reset();
    let mut tables = 0;
    if acpi.dsdt_address != 0 {
        let base = acpi.dsdt_address as usize as *const u8;
        // SAFETY: the FADT named this address; `validate_sdt` checks the table.
        if let Some(length) = unsafe { acpi::validate_sdt(base, Some(*b"DSDT")) }
            && aml.load(acpi.dsdt_address, length).is_ok()
        {
            tables += 1;
            #[cfg(feature = "boot-test")]
            {
                *DSDT.lock() = (acpi.dsdt_address, length);
            }
        }
    }
    // SAFETY: root-table entries are firmware tables, checked by `each_table`.
    unsafe {
        acpi::each_table(acpi, |signature, address, length| {
            if signature == *b"SSDT" && aml.load(address, length).is_ok() {
                tables += 1;
            }
        });
    }
    let apic_mode = tables != 0 && aml.evaluate("\\_PIC", &[1]).is_ok();
    if tables != 0 {
        run_initialisers(&mut aml);
    }
    let mut devices = 0;
    let mut methods = 0;
    for index in 0..aml.node_count() {
        match aml.node_kind(index as u16) {
            NodeKind::Device => devices += 1,
            NodeKind::Method => methods += 1,
            _ => {}
        }
    }
    let report = Report {
        loaded: tables != 0,
        tables,
        nodes: aml.node_count(),
        devices,
        methods,
        load_errors: aml.load_errors,
        apic_mode,
    };
    *REPORT.lock() = report;
    report
}

pub fn report() -> Report {
    *REPORT.lock()
}

/// The two `SLP_TYP` values of a sleep state, from its `\_Sx_` package.
pub fn sleep_type(state: u8) -> Option<(u8, u8)> {
    if !REPORT.lock().loaded {
        return None;
    }
    let name = [b'\\', b'_', b'S', b'0' + state, b'_'];
    let path = core::str::from_utf8(&name).ok()?;
    let mut aml = AML.lock();
    let package = aml.evaluate(path, &[]).ok()?;
    let first = aml.integer(aml.package_element(package, 0)?)?;
    let second = aml.integer(aml.package_element(package, 1)?)?;
    Some((first as u8, second as u8))
}

pub fn with<R>(visit: impl FnOnce(&mut Aml) -> R) -> R {
    visit(&mut AML.lock())
}

fn text_of(bytes: &[u8], out: &mut impl Write) {
    for byte in bytes {
        let shown = if (0x20..0x7f).contains(byte) {
            *byte as char
        } else {
            '.'
        };
        let _ = out.write_char(shown);
    }
}

fn write_value(aml: &Aml, value: Value, depth: usize, out: &mut impl Write) {
    if let Some(number) = aml.integer(value) {
        let _ = write!(out, "{number:#x}");
    } else if let Some(count) = aml.package_len(value) {
        if depth >= 2 {
            let _ = write!(out, "[{count} elements]");
            return;
        }
        let _ = write!(out, "[");
        for index in 0..count.min(16) {
            if index != 0 {
                let _ = write!(out, ", ");
            }
            if let Some(element) = aml.package_element(value, index) {
                write_value(aml, element, depth + 1, out);
            }
        }
        if count > 16 {
            let _ = write!(out, ", ... {count} in all");
        }
        let _ = write!(out, "]");
    } else if let Some(node) = aml.value_node(value) {
        let mut path = [0u8; 64];
        let length = aml.node_path(node, &mut path);
        text_of(&path[..length], out);
    } else if let Some(bytes) = aml.buffer(value) {
        match value {
            Value::Str(_) => {
                let _ = write!(out, "\"");
                text_of(bytes, out);
                let _ = write!(out, "\"");
            }
            _ => {
                let _ = write!(out, "buffer({}) ", bytes.len());
                for byte in bytes.iter().take(24) {
                    let _ = write!(out, "{byte:02x}");
                }
                if bytes.len() > 24 {
                    let _ = write!(out, "...");
                }
            }
        }
    } else {
        let _ = write!(out, "(no value)");
    }
}

pub fn describe_value(aml: &Aml, value: Value, out: &mut impl Write) {
    write_value(aml, value, 0, out);
}

/// Prints the resource descriptors of a `_CRS`-style buffer.
pub fn describe_resources(template: &[u8], out: &mut impl Write) {
    aml::resources(template, |resource| match resource {
        Resource::Irq { mask } => {
            let _ = write!(out, "irq mask {mask:#06x}; ");
        }
        Resource::Io {
            minimum,
            maximum,
            length,
        } => {
            let _ = write!(out, "io {minimum:#x}-{maximum:#x} len {length:#x}; ");
        }
        Resource::FixedIo { base, length } => {
            let _ = write!(out, "io {base:#x} len {length:#x}; ");
        }
        Resource::Memory { minimum, length } => {
            let _ = write!(out, "mem {minimum:#x} len {length:#x}; ");
        }
        Resource::ExtendedIrq { first, count } => {
            let _ = write!(out, "gsi {first} x{count}; ");
        }
    });
}

/// The path text a shell argument names: a leading `\` is optional.
pub fn absolute(argument: &str, out: &mut [u8; 96]) -> usize {
    let mut length = 0;
    if !argument.starts_with('\\') {
        out[0] = b'\\';
        length = 1;
    }
    for byte in argument.bytes() {
        if length < out.len() {
            out[length] = byte;
            length += 1;
        }
    }
    length
}

/// Everything the boot-test checks against QEMU's firmware.
#[cfg(feature = "boot-test")]
pub struct TestReport {
    pub s5: Option<(u8, u8)>,
    pub pci_root: bool,
    pub crs_ok: bool,
    pub prt_entries: usize,
    pub prt_links: bool,
    pub sta_ok: usize,
    pub sta_errors: usize,
    pub com1_ok: bool,
    pub link_crs_ok: bool,
}

/// `TST0` sleeps for 2^32-1 ms, `TST1` sleeps a second at a time forever.
#[cfg(feature = "boot-test")]
static WAIT_TABLE: [u8; 36 + 29] = {
    let mut table = [0u8; 36 + 29];
    let header = *b"SSDT";
    let mut index = 0;
    while index < 4 {
        table[index] = header[index];
        index += 1;
    }
    table[4] = 36 + 29;
    table[8] = 2;
    let body = [
        0x14, 0x0d, b'T', b'S', b'T', b'0', 0, 0x5b, 0x22, 0x0c, 0xff, 0xff, 0xff,
        0xff, // Sleep
        0x14, 0x0e, b'T', b'S', b'T', b'1', 0, 0xa2, 0x07, 0x01, 0x5b, 0x22, 0x0b, 0xe8,
        0x03, // While (One) { Sleep (1000) }
    ];
    let mut at = 0;
    while at < body.len() {
        table[36 + at] = body[at];
        at += 1;
    }
    table
};

/// Firmware that sleeps too long or forever can't hold up the caller: a
/// single Sleep is cut to a second and a loop ends after its time limit.
/// Returns the milliseconds each method took, and whether both were cut.
#[cfg(feature = "boot-test")]
pub fn waits_self_test() -> (u64, u64, bool) {
    let mut aml = AML.lock();
    let loaded = aml
        .load(WAIT_TABLE.as_ptr() as u64, WAIT_TABLE.len())
        .is_ok();
    let started = now_ns();
    let single = aml.evaluate("\\TST0", &[]).is_ok();
    let middle = now_ns();
    let endless = aml.evaluate("\\TST1", &[]).is_err();
    let ended = now_ns();
    let (first, second) = (
        middle.saturating_sub(started) / 1_000_000,
        ended.saturating_sub(middle) / 1_000_000,
    );
    (
        first,
        second,
        loaded && single && endless && first <= 1_100 && second <= 7_000,
    )
}

/// The most stack the firmware's methods have used so far, in bytes.
#[cfg(feature = "boot-test")]
pub fn deepest_stack() -> usize {
    AML.lock().deepest_stack
}

/// This machine's DSDT, for the fuzz round to start from.
#[cfg(feature = "boot-test")]
pub fn dsdt() -> Option<&'static [u8]> {
    let (address, length) = *DSDT.lock();
    if address == 0 {
        return None;
    }
    // SAFETY: firmware table memory that `validate_sdt` checked in
    // `initialize`; it is never freed.
    Some(unsafe { core::slice::from_raw_parts(address as usize as *const u8, length) })
}

/// Loads `code` (a whole definition block) into a scratch interpreter with
/// `QUIET_HOOKS`, runs the initialisers and then every method. For the fuzz
/// round (rule 12): nothing may panic or hang. Returns the methods run.
#[cfg(feature = "boot-test")]
pub fn fuzz_table(code: &[u8]) -> u32 {
    let mut aml = FUZZ_AML.lock();
    aml.reset();
    if aml.load(code.as_ptr() as u64, code.len()).is_err() {
        return 0;
    }
    run_initialisers(&mut aml);
    let mut ran = 0;
    for index in 0..aml.node_count() {
        let node = index as u16;
        if aml.node_kind(node) == NodeKind::Method {
            let _ = aml.evaluate_node(node, &[1, 2, 3]);
            ran += 1;
        }
    }
    ran
}

/// Twelve nested method calls (deeper than firmware goes) still fit the
/// stack budget: `\RECU(n)` returns `RECU(n - 1)` down to 0. Returns
/// whether it ran and the stack used.
#[cfg(feature = "boot-test")]
pub fn calls_self_test() -> (bool, usize) {
    static TABLE: [u8; 57] = {
        let mut table = [0u8; 57];
        let header = *b"SSDT";
        let mut index = 0;
        while index < 4 {
            table[index] = header[index];
            index += 1;
        }
        table[4] = 57;
        table[8] = 2;
        let body = [
            0x14, 0x14, b'R', b'E', b'C', b'U', 0x01, 0xa0, 0x0b, 0x68, 0xa4, b'R', b'E', b'C',
            b'U', 0x74, 0x68, 0x01, 0x00, 0xa4, 0x00,
        ];
        let mut at = 0;
        while at < body.len() {
            table[36 + at] = body[at];
            at += 1;
        }
        table
    };
    let mut aml = FUZZ_AML.lock();
    aml.reset();
    aml.deepest_stack = 0;
    let ran = aml.load(TABLE.as_ptr() as u64, TABLE.len()).is_ok()
        && aml
            .evaluate("\\RECU", &[12])
            .is_ok_and(|value| aml.integer(value) == Some(0));
    (ran, aml.deepest_stack)
}

/// `FindSetLeftBit` in a revision-1 table (32-bit integers), as older
/// firmware has: the bit position of 0x10 is 5, of 0x8000_0000 is 32. Its
/// arithmetic underflowed there and stopped the system.
#[cfg(feature = "boot-test")]
pub fn bits_self_test() -> bool {
    static TABLE: [u8; 47] = {
        let mut table = [0u8; 47];
        let header = *b"SSDT";
        let mut index = 0;
        while index < 4 {
            table[index] = header[index];
            index += 1;
        }
        table[4] = 47;
        table[8] = 1;
        let body = [
            0x14, 0x0a, b'B', b'I', b'T', b'S', 0x01, 0xa4, 0x81, 0x68, 0x00,
        ];
        let mut at = 0;
        while at < body.len() {
            table[36 + at] = body[at];
            at += 1;
        }
        table
    };
    let mut aml = FUZZ_AML.lock();
    aml.reset();
    if aml.load(TABLE.as_ptr() as u64, TABLE.len()).is_err() {
        return false;
    }
    [(0x10u64, 5u64), (0x8000_0000, 32), (1, 1), (0, 0)]
        .iter()
        .all(|&(number, position)| {
            aml.evaluate("\\BITS", &[number])
                .is_ok_and(|value| aml.integer(value) == Some(position))
        })
}

/// A table nested far deeper than any firmware's (an `If` whose predicate
/// is 9,000 nested `Add`s) fails cleanly within the interpreter's stack
/// budget instead of running off the end of the stack. Builds the table in
/// `buffer`; returns whether it held and the stack used.
#[cfg(feature = "boot-test")]
pub fn nesting_self_test(buffer: &mut [u8]) -> (bool, usize) {
    const LEVELS: usize = 9_000;
    let predicate = 3 * LEVELS + 1;
    let package = 4 + predicate;
    let total = 36 + 1 + package;
    let Some(table) = buffer.get_mut(..total) else {
        return (false, 0);
    };
    table.fill(0);
    table[..4].copy_from_slice(b"SSDT");
    table[4..8].copy_from_slice(&(total as u32).to_le_bytes());
    table[8] = 2;
    table[36] = 0xa0;
    table[37] = 0xc0 | (package & 0x0f) as u8;
    table[38] = (package >> 4) as u8;
    table[39] = (package >> 12) as u8;
    table[40] = (package >> 20) as u8;
    table[41..41 + LEVELS].fill(0x72);
    table[41 + LEVELS] = 0x01;
    for pair in table[42 + LEVELS..].chunks_exact_mut(2) {
        pair[0] = 0x01;
        pair[1] = 0x00;
    }
    let mut aml = FUZZ_AML.lock();
    aml.reset();
    aml.deepest_stack = 0;
    let refused = aml.load(table.as_ptr() as u64, total).is_err() && aml.load_errors == 1;
    let deepest = aml.deepest_stack;
    (refused && deepest <= aml::STACK_BUDGET + 8192, deepest)
}

#[cfg(feature = "boot-test")]
pub fn self_test() -> TestReport {
    let mut aml = AML.lock();
    let s5 = {
        let found = aml.evaluate("\\_S5_", &[]).ok();
        found.and_then(|package| {
            let first = aml.integer(aml.package_element(package, 0)?)?;
            let second = aml.integer(aml.package_element(package, 1)?)?;
            Some((first as u8, second as u8))
        })
    };
    let mut report = TestReport {
        s5,
        pci_root: false,
        crs_ok: false,
        prt_entries: 0,
        prt_links: false,
        sta_ok: 0,
        sta_errors: 0,
        com1_ok: false,
        link_crs_ok: false,
    };
    if let Some(node) = aml.find("\\_SB_.PCI0") {
        let mut id = [0u8; 8];
        report.pci_root = aml
            .device_id(node, b"_HID", &mut id)
            .is_some_and(|length| &id[..length] == b"PNP0A08");
    }
    if let Ok(value) = aml.evaluate("\\_SB_.PCI0._CRS", &[])
        && let Some(template) = aml.buffer(value)
    {
        let mut config_ports = false;
        aml::resources(template, |resource| {
            if let Resource::Io { minimum: 0xcf8, .. } = resource {
                config_ports = true;
            }
        });
        report.crs_ok = config_ports;
    }
    if let Ok(prt) = aml.evaluate("\\_SB_.PCI0._PRT", &[]) {
        let count = aml.package_len(prt).unwrap_or(0);
        report.prt_entries = count;
        report.prt_links = count > 0
            && (0..count).all(|index| {
                aml.package_element(prt, index)
                    .and_then(|entry| aml.package_element(entry, 2))
                    .and_then(|source| aml.value_node(source))
                    .is_some_and(|node| aml.node_kind(node) == NodeKind::Device)
            });
    }
    if let Ok(value) = aml.evaluate("\\_SB_.PCI0.SF8_.COM1._CRS", &[])
        && let Some(template) = aml.buffer(value)
    {
        let (mut port, mut irq) = (false, false);
        aml::resources(template, |resource| match resource {
            Resource::Io {
                minimum: 0x3f8,
                length: 8,
                ..
            } => port = true,
            Resource::Irq { mask: 0x10 } => irq = true,
            _ => {}
        });
        report.com1_ok = port && irq;
    }
    if let Ok(value) = aml.evaluate("\\_SB_.LNKA._CRS", &[])
        && let Some(template) = aml.buffer(value)
    {
        let mut irqs = 0;
        aml::resources(template, |resource| {
            if let Resource::Irq { .. } | Resource::ExtendedIrq { .. } = resource {
                irqs += 1;
            }
        });
        report.link_crs_ok = irqs != 0;
    }
    for index in 0..aml.node_count() {
        let node = index as u16;
        if aml.node_kind(node) == NodeKind::Method && &aml.node_name(node) == b"_STA" {
            match aml.evaluate_node(node, &[]) {
                Ok(_) => report.sta_ok += 1,
                Err(_) => report.sta_errors += 1,
            }
        }
    }
    report
}
