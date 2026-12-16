# Linux apps at full speed (plan, 2026-12-08)

The Debian guest is a complete Linux, held back by the virtual hardware AerOS's
hypervisor gives it. Goal: Linux apps and games run close to how Linux runs on
the same laptop, and nothing about them feels like a VM. Chosen by the user over
"rebuild Linux inside AerOS" (see the 2026-12-08 discussion): this is how
ChromeOS runs Steam and how WSL 2 works.

## What the guest gets today (kernel/src/svm.rs)

| Part | Today | Problem |
|---|---|---|
| CPU | 8 vCPUs on AMD-V + NPT | fine |
| Graphics | plain framebuffer (`fb0` VESA), host copies each seamless window by CPU | no GPU at all; games ~2 fps |
| Input | emulated i8042 PS/2 keyboard + relative mouse; host resyncs by slamming to a corner | jumpy pointer, misplaced clicks |
| RAM | `RAM_CANDIDATES` max 2048 MiB; `GUEST_LIMIT` = 4 GiB, NPT maps only the low 4 GiB | big apps and games want 8 GiB+ |
| Sound | none | silent |
| Disk, net, home share | legacy (pre-1.0) virtio-blk 00:01, virtio-net 00:02, virtio-9p 00:03 | fine |

## Milestones

1. **Modern virtio-pci transport** (virtio 1.x) in the hypervisor, shared by
   every new device: PCI capabilities (common, notify, ISR, device config)
   in an **I/O-port BAR** (Linux's `virtio_pci_find_capability` accepts
   `IORESOURCE_IO | IORESOURCE_MEM`), so they are handled on IOIO exits like
   the legacy devices and no MMIO instruction decoder is needed; split
   virtqueues with 1.x layout (separate desc/avail/used addresses), INTx
   first (MSI-X later). Only virtio-gpu's shared-memory region needs a memory
   BAR, and that is plain RAM mapped through the NPT, never trapped. virtio-input and virtio-gpu require
   `VIRTIO_F_VERSION_1`, so this comes first. Rule 7: every descriptor,
   length and address from the guest is checked; rule 12: a fuzz round for
   the queue parser.
2. **virtio-input tablet**: absolute pointer (`EV_ABS` X/Y + buttons + wheel)
   and a virtio keyboard. The host sends exact positions, so the corner
   resync and its glitches go away. Guest side: `virtio_input` module and a
   udev/libinput entry in tools/build-debian-rootfs.sh (the PS/2 hack there
   shows the pattern). First proof of the transport.
3. **Guest RAM above 4 GiB**: e820 entry for high memory, NPT beyond the low
   4 GiB, `CHUNKS` sized for it (pieces stay backed on demand, so a large
   size costs nothing until used). Size from free memory with a host margin;
   cap so AerOS itself can't be starved (rule "secure = robust").
4. **virtio-gpu, 2D + blob resources**: each Linux window gets its own
   buffer that the AerOS compositor reads directly (GPU texture, no per-frame
   CPU copy). Replaces the framebuffer crop and the agent's XComposite copy.
5. **amdgpu native context** (the ChromeOS/crosvm method): the guest's Mesa
   (radeonsi for OpenGL, RADV for Vulkan) sends amdgpu ioctls over virtio-gpu
   (`VIRTIO_GPU_CAPSET_DRM`, context type amdgpu); AerOS runs them on its own
   amdgpu instance (kernel/linux, the `/dev/dri` bridge already passes ioctls
   for native programs). Buffers are host-visible blob memory mapped into the
   guest through a shared-memory BAR. Needs: GEM mmap (docs/MESA_PLAN.md step
   4, its trap about `page_free` applies here too), fences signalled back to
   the guest, per-context limits (rule 22), and an IOMMU/VMID check so a guest
   context can only reach its own buffers.
3b. **Memory balloon with free-page reporting** (asked 2026-12-09: "lie to Linux that it has the free RAM and give it when it asks"). Backing on demand already gives pieces as Linux touches them; what's missing is getting them back, since Linux keeps touched memory as page cache. virtio-balloon on the modern transport with `VIRTIO_BALLOON_F_REPORTING` (Linux hands back freed pages, the host releases the pieces) and inflate requests when AerOS runs low (Linux drops cache first). Then the guest can be offered nearly all free RAM, as WSL 2 does.
6. **virtio-snd** to AerOS's HDA driver (playback first, then capture behind a
   permission prompt).
7. **Feels native**: Store installs through apt in the guest, icons in the
   launcher, notifications, file dialogs opening the user's folders, GPU-backed
   seamless frames.
   - **AerOS file dialogs for Linux apps** (asked for 2026-12-08: saving an
     image in Firefox should show AerOS's Files, not GTK's dialog). Linux apps
     ask for files through the xdg-desktop-portal FileChooser interface
     (Firefox: `widget.use-xdg-desktop-portal.file-picker=1`; GTK apps:
     `GTK_USE_PORTAL=1`). The guest runs xdg-desktop-portal on its session
     D-Bus with a small backend (`aeros-portal`) that passes OpenFile /
     SaveFile requests to the agent mailbox; AerOS opens a Files picker
     (folder + name field, the user's folders only), and the answer is a path
     under the 9p home share that the guest mounts. The guest only ever gets
     the one path the user chose (rule 7); a cancel or a timeout answers
     "cancelled".

## Limits to tell users

- Anti-cheat games often refuse to run in a VM; some will never work.
- The laptop's GPU is an integrated Radeon (Vega 7, Renoir): games run about
  as well as under Linux on the same laptop.

## Status

- 2026-12-08: milestones 1-2 written. Modern transport + tablet in kernel/src/svm_virtio.rs (self-test and fuzz `AEROS_VM_TABLET`), wired in svm.rs (00:04.0, I/O 0xc100, IRQ 9) and desktop.rs (`send_guest_pointer` uses `linux_tablet_feed`, PS/2 when the guest has no driver up). Guest: build-debian-rootfs.sh loads virtio_input, registers the tablet for libinput and adds it to the X layout. The laptop's root was patched in place (build/rootfs-laptop-root-new.img; backup build/rootfs-laptop-root-backup.img) instead of rebuilt, so only the root part of ROOTFS changes and the Store data area after it is kept.

- 2026-12-08 night: milestone 3 written (GUEST_LIMIT 16 GiB, NPT_PDS page directories, one contiguous RAM range past 4 GiB, `linux_ram_budget` = max(half of free, the old 2 GiB rule)). VM (12 GB QEMU): guest got 5120 MiB, e820 usable to 0x13fffffff, Linux saw 4.9 GB and pinged the router; X came up too slowly to see on the busy host, re-check pending.

## Order of work and testing

Milestones 1 and 2 together first (testable in the QEMU rig: a tablet
replaces the PS/2 mouse, `evtest` in the guest, clicks land exactly). Then 3
(VM: `free -m` in the guest), 4 (no CPU copy: DESKTOP.LOG cost), 5 (laptop
only: `vkcube`/`glxgears` in the guest, then a game), 6. Each step behind a
switch until it passes on the laptop, with the old path kept as the fallback.
