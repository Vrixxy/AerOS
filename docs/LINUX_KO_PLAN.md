# Linux `.ko` drivers in AerOS

Goal: put a Linux driver (`.ko`) into AerOS and it works, without porting.

## How

AerOS loads the module file itself (`kernel/src/kmod.rs`). A `.ko` is an ELF relocatable object; the loader:

1. checks it is x86-64, well formed (every byte bounds-checked, fuzzed at boot) and built for **Debian 6.12.107+deb13-amd64** (`vermagic`), the kernel the Linux guest already runs. Other kernels are refused: their internal structure layouts differ.
2. places its sections in executable memory below 2 GiB (`-mcmodel=kernel` code reaches what it calls through 32-bit fields).
3. resolves every kernel function the module calls against `export()`: the part of the Linux kernel API AerOS implements. A module needing anything missing is refused before any of its code runs, and the log lists what is missing.
4. applies its relocations (64, PC32, PLT32, 32, 32S, PC64).
5. runs `init_module` with a Linux per-CPU area in GS (stack-protector canary at `%gs:40`), one call at a time.

Already provided: `__fentry__`, the return and retpoline thunks, `_printk` (with formatting), `kmalloc`/`kfree` and their 6.12 names, `kmalloc_caches`, the stack-protector and fortify stubs. A stand-in module built with Debian's exact code-generation flags (`tools/kmod-test`) is loaded and run by the boot test (`AEROS_KMOD_LOAD`).

## How far it is

`tools/ko-report.py` reads all 4,229 modules of Debian's `linux-image-6.12.107+deb13-amd64-unsigned` and counts what they call (December 2026):

| AerOS provides | Modules that link |
|---|---|
| today (24 symbols) | 22 |
| top 100 kernel-core symbols | 529 |
| top 500 | 1,410 |
| top 1,000 | 1,956 |
| top 4,000 | 3,340 |
| all 7,382 | 4,229 |

15,499 more symbols are exported by other modules, so those modules load as dependencies (as `modprobe` does) instead of being written by hand.

"Links" is not yet "works": a symbol like `__pci_register_driver` takes a `struct pci_driver` in Linux 6.12's exact layout, so AerOS's implementation has to read and fill Linux's structures exactly. That, per driver class, is the real work.

## Status (2026-12-12)

- Loader, core API (printing, memory, strings, locks, `jiffies`/delays, timers, work queues, wait queues, completions) and PCI (driver registration, `pci_dev` in 6.12's layout, config space, BAR mapping, port/MMIO access, polled interrupts, DMA masks) work. Structure layouts come from Debian's headers (`tools/kmod-test/kbuild/build.sh` -> `kernel/src/kmod_layout.rs`).
- Boot test: `aeros_core.ko` (runtime) and `aeros_pci.ko` (drives QEMU's `edu` card: probe, BAR 0, ID and liveness registers, remove), both built by Kbuild against `linux-headers-6.12.107+deb13-amd64`.
- 212 symbols provided; 44 of 4,229 Debian modules link as they are. Next most-needed: `page_offset_base`/`vmemmap_base`/`phys_base`, I2C and platform drivers, user copies, `skb_*` (network), `dma_alloc_attrs`, firmware loading, `sysfs_emit`, USB.

## Milestones

1. **Loader** (done): parse, place, link, run; missing-symbol report; boot self-test and fuzz round.
2. **Core API** (done, growing): the ~100 most-used symbols - `_dev_*` printing, mutexes and spinlocks, `jiffies`/`msleep`/`udelay`, timers, workqueues, wait queues, `devm_kmalloc`, `snprintf`/string helpers, module parameters, `pcpu_hot` (`current`).
3. **Dependencies**: load modules a `.ko` needs from the same folder (its `depends=` in `.modinfo`), in order.
4. **Plug and play from the GUI** (done: `/data/*.KO`, Settings > About > Linux drivers, `/data/DRIVERS.DAT` hash list, boot test `AEROS_KMOD_FILES`): `.ko` files dropped in a `DRIVERS` folder (or chosen in Files) show in Settings with what they are and what they need; nothing runs until the user allows it there (rules 6 and 8: removable/downloaded code never runs on its own; the allowed file's SHA-256 is pinned).
5. **Bus glue**: PCI (done: registration, BARs, config, polled interrupts; still to do: MSI, DMA buffers through the IOMMU), then USB, input, sound and network classes, each bridged to AerOS's own subsystems.

## Security

A `.ko` runs in AerOS's kernel with full power, so only files the user explicitly allows ever run, each pinned by hash, and every DMA buffer goes through the IOMMU. Debian signs its modules with RSA; checking that needs an RSA verifier AerOS doesn't have yet (rule 20: no homemade crypto), so for now the user's approval plus the pinned hash is the gate.
