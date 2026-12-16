//! PCI for `.ko` drivers: `pci_register_driver` matches the driver's ID
//! table against the machine's devices, builds a Linux 6.12 `struct
//! pci_dev` (`kmod_layout`) for each match and calls its `probe`. Only
//! device classes on `OPEN_CLASSES` are ever offered (rule 2): storage,
//! network, display, bridges, USB controllers and system devices stay with
//! AerOS's own drivers.

use alloc::vec::Vec;

use super::kmod_layout as layout;
use crate::pci::PciDevice;
use crate::sync::TicketLock;

/// PCI base classes a module may drive: unclassified (QEMU's `edu`),
/// multimedia, communication, input, signal processing.
const OPEN_CLASSES: [u8; 5] = [0x00, 0x04, 0x07, 0x09, 0x11];
const MAX_BOUND: usize = 64;
const PCI_ANY_ID: u32 = 0xffff_ffff;
const IORESOURCE_IO: u64 = 0x100;
const IORESOURCE_MEM: u64 = 0x200;
const IORESOURCE_PREFETCH: u64 = 0x2000;
const IORESOURCE_MEM_64: u64 = 0x10_0000;
/// `pci_iomap` hands out port BARs as PIO_OFFSET + port, like Linux.
const PIO_OFFSET: u64 = 0x1_0000;
const PIO_END: u64 = 0x2_0000;

struct Bound {
    pdev: usize,
    driver: usize,
}

struct State {
    devices: Vec<PciDevice>,
    bound: Vec<Bound>,
    /// (irq, handler, thread_fn, dev_id) from `request_threaded_irq`.
    irqs: Vec<(u32, u64, u64, u64)>,
}

static STATE: TicketLock<State> = TicketLock::new(State {
    devices: Vec::new(),
    bound: Vec::new(),
    irqs: Vec::new(),
});

/// The machine's PCI functions, from the boot scan.
pub fn set_devices(devices: &[PciDevice]) {
    STATE.lock().devices = devices.to_vec();
}

/// # Safety
/// `base + offset` must be a field of a structure the caller owns.
unsafe fn put<T>(base: usize, offset: usize, value: T) {
    // SAFETY: the caller's contract.
    unsafe { ((base + offset) as *mut T).write_unaligned(value) }
}

/// # Safety
/// As `put`.
unsafe fn get<T: Copy>(base: usize, offset: usize) -> T {
    // SAFETY: the caller's contract.
    unsafe { ((base + offset) as *const T).read_unaligned() }
}

fn config(device: &PciDevice, offset: u16, bytes: u8) -> u64 {
    crate::pci::config_read(device.bus, device.slot, device.function, offset, bytes)
}

fn config_set(device: &PciDevice, offset: u16, bytes: u8, value: u64) {
    crate::pci::config_write(
        device.bus,
        device.slot,
        device.function,
        offset,
        bytes,
        value,
    )
}

/// A BAR's (start, length, IORESOURCE flags), sized with decoding off.
fn bar(device: &PciDevice, index: usize) -> Option<(u64, u64, u64)> {
    let offset = 0x10 + 4 * index as u16;
    let low = config(device, offset, 4);
    if low == 0 {
        return None;
    }
    let command = config(device, 0x04, 2);
    config_set(device, 0x04, 2, command & !3);
    let result = if low & 1 != 0 {
        config_set(device, offset, 4, 0xffff_ffff);
        let mask = config(device, offset, 4) & 0xffff_fffc;
        config_set(device, offset, 4, low);
        let size = (!(mask as u32)).wrapping_add(1) & 0xffff;
        Some((low & 0xffff_fffc, size as u64, IORESOURCE_IO))
    } else {
        let wide = (low >> 1) & 3 == 2;
        let high = if wide {
            config(device, offset + 4, 4)
        } else {
            0
        };
        config_set(device, offset, 4, 0xffff_ffff);
        let mut mask = config(device, offset, 4) & 0xffff_fff0;
        config_set(device, offset, 4, low);
        if wide {
            config_set(device, offset + 4, 4, 0xffff_ffff);
            mask |= config(device, offset + 4, 4) << 32;
            config_set(device, offset + 4, 4, high);
        } else {
            mask |= 0xffff_ffff_0000_0000;
        }
        let mut flags = IORESOURCE_MEM;
        if low & 8 != 0 {
            flags |= IORESOURCE_PREFETCH;
        }
        if wide {
            flags |= IORESOURCE_MEM_64;
        }
        Some((
            (low & 0xffff_fff0) | (high << 32),
            (!mask).wrapping_add(1),
            flags,
        ))
    };
    config_set(device, 0x04, 2, command);
    result.filter(|&(start, length, _)| start != 0 && length != 0)
}

/// Builds the `struct pci_dev` (zeroed, then the fields drivers read).
fn make_pdev(device: &PciDevice, driver: usize) -> Option<usize> {
    let pdev = super::kmod_api::kmalloc(layout::SIZE_PCI_DEV, 0x100) as usize;
    let bus = super::kmod_api::kmalloc(4096, 0x100) as usize;
    let name = super::kmod_api::kmalloc(16, 0x100) as usize;
    if pdev == 0 || bus == 0 || name == 0 {
        return None;
    }
    let text = alloc::format!(
        "0000:{:02x}:{:02x}.{}",
        device.bus,
        device.slot,
        device.function
    );
    let dev = pdev + layout::PCI_DEV__DEV;
    // SAFETY: freshly allocated, zeroed blocks of the sizes Linux gives
    // these structures; every offset is from `kmod_layout`.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), name as *mut u8, text.len().min(15));
        put::<u64>(pdev, layout::PCI_DEV__BUS, bus as u64);
        put::<u32>(
            pdev,
            layout::PCI_DEV__DEVFN,
            (device.slot as u32) << 3 | device.function as u32,
        );
        put::<u16>(pdev, layout::PCI_DEV__VENDOR, device.vendor);
        put::<u16>(pdev, layout::PCI_DEV__DEVICE, device.device);
        put::<u16>(
            pdev,
            layout::PCI_DEV__SUBSYSTEM_VENDOR,
            config(device, 0x2c, 2) as u16,
        );
        put::<u16>(
            pdev,
            layout::PCI_DEV__SUBSYSTEM_DEVICE,
            config(device, 0x2e, 2) as u16,
        );
        put::<u32>(
            pdev,
            layout::PCI_DEV__CLASS,
            (device.class as u32) << 16
                | (device.subclass as u32) << 8
                | device.programming_interface as u32,
        );
        put::<u8>(pdev, layout::PCI_DEV__REVISION, device.revision);
        put::<u8>(pdev, layout::PCI_DEV__HDR_TYPE, device.header_type & 0x7f);
        put::<u8>(pdev, layout::PCI_DEV__PIN, config(device, 0x3d, 1) as u8);
        put::<u64>(pdev, layout::PCI_DEV__DRIVER, driver as u64);
        put::<u64>(pdev, layout::PCI_DEV__DMA_MASK, 0xffff_ffff);
        put::<u32>(pdev, layout::PCI_DEV__IRQ, device.interrupt_line as u32);
        put::<u64>(dev, layout::KOBJECT_NAME, name as u64);
        put::<u64>(dev, layout::DEVICE__INIT_NAME, name as u64);
        put::<u64>(
            dev,
            layout::DEVICE__DMA_MASK,
            (pdev + layout::PCI_DEV__DMA_MASK) as u64,
        );
        put::<u64>(dev, layout::DEVICE__COHERENT_DMA_MASK, 0xffff_ffff);
        let mut index = 0;
        while index < 6 {
            let resource = pdev + layout::PCI_DEV__RESOURCE + index * layout::SIZE_RESOURCE;
            let wide = bar(device, index).inspect(|&(start, length, flags)| {
                put::<u64>(resource, layout::RESOURCE__START, start);
                put::<u64>(resource, layout::RESOURCE__END, start + length - 1);
                put::<u64>(resource, layout::RESOURCE__NAME, name as u64);
                put::<u64>(resource, layout::RESOURCE__FLAGS, flags);
            });
            index += if wide.is_some_and(|(_, _, flags)| flags & IORESOURCE_MEM_64 != 0) {
                2
            } else {
                1
            };
        }
    }
    Some(pdev)
}

/// The first entry of the driver's ID table that matches `device`.
fn matching_id(table: usize, device: &PciDevice) -> Option<usize> {
    let class = (device.class as u32) << 16
        | (device.subclass as u32) << 8
        | device.programming_interface as u32;
    let subvendor = config(device, 0x2c, 2) as u32;
    let subdevice = config(device, 0x2e, 2) as u32;
    let matches = |want: u32, have: u32| want == PCI_ANY_ID || want == have;
    for index in 0..1024 {
        let entry = table + index * layout::SIZE_PCI_DEVICE_ID;
        // SAFETY: a module's zero-terminated pci_device_id array.
        let (vendor, product, sub_vendor, sub_device, want_class, class_mask) = unsafe {
            (
                get::<u32>(entry, layout::PCI_DEVICE_ID__VENDOR),
                get::<u32>(entry, layout::PCI_DEVICE_ID__DEVICE),
                get::<u32>(entry, layout::PCI_DEVICE_ID__SUBVENDOR),
                get::<u32>(entry, layout::PCI_DEVICE_ID__SUBDEVICE),
                get::<u32>(entry, layout::PCI_DEVICE_ID__CLASS),
                get::<u32>(entry, layout::PCI_DEVICE_ID__CLASS_MASK),
            )
        };
        if vendor == 0 && product == 0 && sub_vendor == 0 && class_mask == 0 {
            return None;
        }
        if matches(vendor, device.vendor as u32)
            && matches(product, device.device as u32)
            && matches(sub_vendor, subvendor)
            && matches(sub_device, subdevice)
            && (want_class ^ class) & class_mask == 0
        {
            return Some(entry);
        }
    }
    None
}

/// `__pci_register_driver(driver, owner, name)`: probes every open device
/// the driver's table names. 0, as Linux returns even when nothing bound.
extern "sysv64" fn register_driver(driver: usize, _owner: usize, _name: *const u8) -> i32 {
    // SAFETY: a module's struct pci_driver.
    let (table, probe) = unsafe {
        (
            get::<u64>(driver, layout::PCI_DRIVER__ID_TABLE) as usize,
            get::<u64>(driver, layout::PCI_DRIVER__PROBE),
        )
    };
    if table == 0 || probe == 0 {
        return -22;
    }
    let devices = STATE.lock().devices.clone();
    for device in devices
        .iter()
        .filter(|device| OPEN_CLASSES.contains(&device.class))
    {
        let taken = STATE.lock().bound.iter().any(|bound| {
            // SAFETY: a pci_dev AerOS built.
            let devfn = unsafe { get::<u32>(bound.pdev, layout::PCI_DEV__DEVFN) };
            devfn == ((device.slot as u32) << 3 | device.function as u32)
        });
        let Some(id) = (!taken).then(|| matching_id(table, device)).flatten() else {
            continue;
        };
        if STATE.lock().bound.len() >= MAX_BOUND {
            break;
        }
        let Some(pdev) = make_pdev(device, driver) else {
            continue;
        };
        // SAFETY: the driver's probe: `int (*)(struct pci_dev *, const
        // struct pci_device_id *)`.
        let probe: extern "sysv64" fn(usize, usize) -> i32 = unsafe { core::mem::transmute(probe) };
        let result = probe(pdev, id);
        crate::serial::format(format_args!(
            "AEROS_KMOD_PCI probe {:04x}:{:04x} at {:02x}:{:02x}.{} result={result}\n",
            device.vendor, device.device, device.bus, device.slot, device.function
        ));
        if result == 0 {
            STATE.lock().bound.push(Bound { pdev, driver });
        }
    }
    0
}

extern "sysv64" fn unregister_driver(driver: usize) {
    let mine: Vec<usize> = {
        let mut state = STATE.lock();
        let mine = state
            .bound
            .iter()
            .filter(|bound| bound.driver == driver)
            .map(|bound| bound.pdev)
            .collect();
        state.bound.retain(|bound| bound.driver != driver);
        mine
    };
    // SAFETY: a module's struct pci_driver.
    let remove = unsafe { get::<u64>(driver, layout::PCI_DRIVER__REMOVE) };
    for pdev in mine {
        if remove != 0 {
            // SAFETY: `void (*)(struct pci_dev *)`, on a device it probed.
            let remove: extern "sysv64" fn(usize) = unsafe { core::mem::transmute(remove) };
            remove(pdev);
        }
    }
}

/// The scanned device behind a `pci_dev` AerOS built.
fn device_of(pdev: usize) -> Option<PciDevice> {
    // SAFETY: a pci_dev AerOS built (modules only get those).
    let (devfn, vendor) = unsafe {
        (
            get::<u32>(pdev, layout::PCI_DEV__DEVFN),
            get::<u16>(pdev, layout::PCI_DEV__VENDOR),
        )
    };
    STATE.lock().devices.iter().copied().find(|device| {
        (device.slot as u32) << 3 | device.function as u32 == devfn && device.vendor == vendor
    })
}

fn read_config(pdev: usize, offset: i32, bytes: u8, value: usize) -> i32 {
    let Some(device) = device_of(pdev).filter(|_| (0..4096).contains(&offset)) else {
        return -22;
    };
    let read = config(&device, offset as u16, bytes);
    // SAFETY: the module's output variable of `bytes` bytes.
    unsafe {
        match bytes {
            1 => put::<u8>(value, 0, read as u8),
            2 => put::<u16>(value, 0, read as u16),
            _ => put::<u32>(value, 0, read as u32),
        }
    }
    0
}

fn write_config(pdev: usize, offset: i32, bytes: u8, value: u64) -> i32 {
    let Some(device) = device_of(pdev).filter(|_| (0..4096).contains(&offset)) else {
        return -22;
    };
    config_set(&device, offset as u16, bytes, value);
    0
}

extern "sysv64" fn read_config8(pdev: usize, offset: i32, value: usize) -> i32 {
    read_config(pdev, offset, 1, value)
}
extern "sysv64" fn read_config16(pdev: usize, offset: i32, value: usize) -> i32 {
    read_config(pdev, offset, 2, value)
}
extern "sysv64" fn read_config32(pdev: usize, offset: i32, value: usize) -> i32 {
    read_config(pdev, offset, 4, value)
}
extern "sysv64" fn write_config8(pdev: usize, offset: i32, value: u8) -> i32 {
    write_config(pdev, offset, 1, value as u64)
}
extern "sysv64" fn write_config16(pdev: usize, offset: i32, value: u16) -> i32 {
    write_config(pdev, offset, 2, value as u64)
}
extern "sysv64" fn write_config32(pdev: usize, offset: i32, value: u32) -> i32 {
    write_config(pdev, offset, 4, value as u64)
}

fn command(pdev: usize, set: u64, clear: u64) -> i32 {
    let Some(device) = device_of(pdev) else {
        return -19;
    };
    let value = config(&device, 0x04, 2);
    config_set(&device, 0x04, 2, (value | set) & !clear);
    0
}

/// `pci_enable_device`: memory and I/O decoding on.
extern "sysv64" fn enable_device(pdev: usize) -> i32 {
    command(pdev, 3, 0)
}
extern "sysv64" fn disable_device(pdev: usize) {
    command(pdev, 0, 4);
}
extern "sysv64" fn set_master(pdev: usize) {
    command(pdev, 4, 0);
}
extern "sysv64" fn clear_master(pdev: usize) {
    command(pdev, 0, 4);
}
extern "sysv64" fn nothing() {}

extern "sysv64" fn success() -> i32 {
    0
}

/// `pci_iomap(pdev, bar, max)`: memory BARs are identity-mapped; port BARs
/// become PIO_OFFSET + port for `ioread*`/`iowrite*`.
extern "sysv64" fn iomap(pdev: usize, index: i32, _max: u64) -> u64 {
    if !(0..6).contains(&index) {
        return 0;
    }
    let resource = pdev + layout::PCI_DEV__RESOURCE + index as usize * layout::SIZE_RESOURCE;
    // SAFETY: a pci_dev AerOS built.
    let (start, flags) = unsafe {
        (
            get::<u64>(resource, layout::RESOURCE__START),
            get::<u64>(resource, layout::RESOURCE__FLAGS),
        )
    };
    if flags & IORESOURCE_IO != 0 {
        PIO_OFFSET + start
    } else if flags & IORESOURCE_MEM != 0 {
        start
    } else {
        0
    }
}

extern "sysv64" fn ioremap(address: u64, _size: u64) -> u64 {
    address
}

extern "sysv64" fn iounmap(_pdev: usize, _address: u64) {}

fn port(address: u64) -> Option<u16> {
    (PIO_OFFSET..PIO_END)
        .contains(&address)
        .then(|| (address - PIO_OFFSET) as u16)
}

extern "sysv64" fn ioread8(address: u64) -> u8 {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::inb(port) },
        // SAFETY: a module's mapped register.
        None => unsafe { core::ptr::read_volatile(address as *const u8) },
    }
}
extern "sysv64" fn ioread16(address: u64) -> u16 {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::inw(port) },
        // SAFETY: as `ioread8`.
        None => unsafe { core::ptr::read_volatile(address as *const u16) },
    }
}
extern "sysv64" fn ioread32(address: u64) -> u32 {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::inl(port) },
        // SAFETY: as `ioread8`.
        None => unsafe { core::ptr::read_volatile(address as *const u32) },
    }
}
extern "sysv64" fn iowrite8(value: u8, address: u64) {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::outb(port, value) },
        // SAFETY: as `ioread8`.
        None => unsafe { core::ptr::write_volatile(address as *mut u8, value) },
    }
}
extern "sysv64" fn iowrite16(value: u16, address: u64) {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::outw(port, value) },
        // SAFETY: as `ioread8`.
        None => unsafe { core::ptr::write_volatile(address as *mut u16, value) },
    }
}
extern "sysv64" fn iowrite32(value: u32, address: u64) {
    match port(address) {
        // SAFETY: a port BAR of the module's device.
        Some(port) => unsafe { crate::arch::outl(port, value) },
        // SAFETY: as `ioread8`.
        None => unsafe { core::ptr::write_volatile(address as *mut u32, value) },
    }
}

/// `dma_set_mask(dev, mask)`: recorded in the device; DMA goes through the
/// IOMMU, which only lets it reach memory lent for it.
extern "sysv64" fn dma_set_mask(device: usize, mask: u64) -> i32 {
    // SAFETY: a struct device inside a pci_dev AerOS built.
    unsafe {
        let pointer = get::<u64>(device, layout::DEVICE__DMA_MASK);
        if pointer != 0 {
            put::<u64>(pointer as usize, 0, mask);
        }
    }
    0
}

extern "sysv64" fn dma_set_coherent_mask(device: usize, mask: u64) -> i32 {
    // SAFETY: as `dma_set_mask`.
    unsafe { put::<u64>(device, layout::DEVICE__COHERENT_DMA_MASK, mask) };
    0
}

const MAX_IRQS: usize = 64;

extern "sysv64" fn request_threaded_irq(
    irq: u32,
    handler: u64,
    thread: u64,
    _flags: u64,
    _name: *const u8,
    dev_id: u64,
) -> i32 {
    let mut state = STATE.lock();
    if state.irqs.len() >= MAX_IRQS {
        return -28;
    }
    state.irqs.push((irq, handler, thread, dev_id));
    0
}

extern "sysv64" fn free_irq(irq: u32, dev_id: u64) -> u64 {
    STATE
        .lock()
        .irqs
        .retain(|&(known, _, _, id)| !(known == irq && id == dev_id));
    0
}

/// Calls every registered interrupt handler once (they check their device
/// and return IRQ_NONE when it didn't interrupt), and the threaded half
/// when one asks for it. From `run_pending`, in module context.
pub fn poll_irqs() {
    let irqs = STATE.lock().irqs.clone();
    for (irq, handler, thread, dev_id) in irqs {
        if handler == 0 {
            continue;
        }
        // SAFETY: `irqreturn_t (*)(int, void *)` registered by the module.
        let handler: extern "sysv64" fn(u32, u64) -> u32 = unsafe { core::mem::transmute(handler) };
        if handler(irq, dev_id) == 2 && thread != 0 {
            // SAFETY: as above, its threaded half.
            let thread: extern "sysv64" fn(u32, u64) -> u32 =
                unsafe { core::mem::transmute(thread) };
            thread(irq, dev_id);
        }
    }
}

extern "sysv64" fn irq_vector(pdev: usize, _index: u32) -> i32 {
    // SAFETY: a pci_dev AerOS built.
    unsafe { get::<u32>(pdev, layout::PCI_DEV__IRQ) as i32 }
}

/// `pci_alloc_irq_vectors(pdev, min, max, flags)`: one legacy interrupt.
extern "sysv64" fn alloc_irq_vectors(
    _pdev: usize,
    minimum: u32,
    _maximum: u32,
    _flags: u32,
) -> i32 {
    if minimum > 1 { -28 } else { 1 }
}

macro_rules! address {
    ($function:expr) => {
        Some($function as *const () as u64)
    };
}

pub fn export(name: &str) -> Option<u64> {
    match name {
        "__pci_register_driver" => address!(register_driver),
        "pci_unregister_driver" => address!(unregister_driver),
        "pci_read_config_byte" => address!(read_config8),
        "pci_read_config_word" => address!(read_config16),
        "pci_read_config_dword" => address!(read_config32),
        "pci_write_config_byte" => address!(write_config8),
        "pci_write_config_word" => address!(write_config16),
        "pci_write_config_dword" => address!(write_config32),
        "pci_enable_device" | "pci_enable_device_mem" | "pcim_enable_device" => {
            address!(enable_device)
        }
        "pci_disable_device" => address!(disable_device),
        "pci_set_master" => address!(set_master),
        "pci_clear_master" => address!(clear_master),
        "pci_request_regions"
        | "pci_request_region"
        | "pcim_iomap_regions"
        | "pci_request_selected_regions" => address!(success),
        "pci_release_regions"
        | "pci_release_region"
        | "pci_release_selected_regions"
        | "pci_free_irq_vectors" => address!(nothing),
        "pci_iomap" | "pcim_iomap" => address!(iomap),
        "pci_iounmap" | "pcim_iounmap" => address!(iounmap),
        "ioremap" | "ioremap_wc" | "ioremap_uc" | "ioremap_cache" => address!(ioremap),
        "iounmap" => address!(nothing),
        "ioread8" => address!(ioread8),
        "ioread16" => address!(ioread16),
        "ioread32" => address!(ioread32),
        "iowrite8" => address!(iowrite8),
        "iowrite16" => address!(iowrite16),
        "iowrite32" => address!(iowrite32),
        "dma_set_mask" => address!(dma_set_mask),
        "dma_set_coherent_mask" => address!(dma_set_coherent_mask),
        "request_threaded_irq" => address!(request_threaded_irq),
        "free_irq" => address!(free_irq),
        "pci_irq_vector" => address!(irq_vector),
        "pci_alloc_irq_vectors" => address!(alloc_irq_vectors),
        _ => None,
    }
}
