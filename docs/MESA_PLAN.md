# Real 3D: Mesa's Radeon driver on AerOS

AerOS already runs Linux's kernel GPU driver (amdgpu) through its adapter in
`kernel/linux`. The other half of the Linux graphics stack is Mesa, the
userspace driver that turns Vulkan/OpenGL calls and shaders into the command
buffers and machine code amdgpu runs. Mesa (RADV: C, with its ACO compiler in
C++; MIT licence) is loaded by each app and talks to amdgpu through
`/dev/dri/renderD128` ioctls. So the plan is a bridge, not a port:

1. **Build Mesa as an ordinary Linux library** (RADV + ACO, no LLVM, no X11
   or Wayland at first), static against musl so AerOS needs no C++ runtime of
   its own. Built in WSL Debian; needs build tools installed once:
   `sudo apt install g++ meson ninja-build python3-mako pkg-config git bison flex glslang-tools libdrm-dev`.
   Status 2026-12-01: Mesa 26.3.1 RADV builds in WSL Debian
   (`~/aeros-mesa`, build dir `~/aeros-mesa/build`):
   `PYTHONPATH=~/aeros-mesa/py meson setup ../build -Dallow-fallback-for=libdrm --force-fallback-for=libdrm -Dbuildtype=release -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms= -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled -Dopengl=false -Dgles1=disabled -Dgles2=disabled -Dvideo-codecs=`
   (PyYAML is a private checkout in `~/aeros-mesa/py`; Debian's libdrm
   2.4.124 is too old, so libdrm 2.4.133 is built as a subproject). Output:
   `src/amd/vulkan/libvulkan_radeon.so` (21 MB, glibc), needing libdrm,
   libdrm_amdgpu, zlib, expat (all built alongside), libstdc++, libm,
   libgcc_s, libc. AerOS runs only static-PIE Linux programs natively
   (compat.rs: a PT_INTERP or ET_EXEC goes to the Debian guest, which has no
   GPU), so RADV is linked into each program: `tools/mesa/build-vkprobe.sh`
   reuses ninja's link line for libvulkan_radeon.so with -static-pie and
   archives of the libdrm/zlib/expat objects. Debian's ld.bfd 2.44 crashes
   on it (elflink.c assertion; not the TLS dialect), so it links with Zig's
   lld (`tools/mesa/ld.lld`, `-fuse-ld=lld -B<dir>`; Mesa is now configured
   with -mtls-dialect=gnu). The static vkprobe links (ET_DYN, no
   interpreter) but segfaults at start in WSL, while a static-PIE hello
   world linked the same way runs (gdb is not installed; the user must apt
   install it). The glibc route is dropped. **musl works**: Zig 0.17.0
   (`~/aeros-mesa/zig-x86_64-linux-0.17.0`) compiles Mesa as static musl
   code with `tools/mesa/musl-cross.ini` (build dir `~/aeros-mesa/build-musl`,
   same options plus `--force-fallback-for=libdrm,zlib,expat`; only the
   unused libvulkan_radeon.so link fails, on the version script), and
   `tools/mesa/build-vkprobe-musl.sh` links vkprobe as static-PIE
   (`-static -fPIE -pie`; Zig's `-static-pie` makes ET_EXEC, which AerOS
   would send to the guest). In WSL it prints `vkCreateInstance 0` and 0
   devices, as expected without an amdgpu node.
   Steps 2 and 3 work in the VM (2026-12-02):
   `kernel/linux/lib/drm_bridge.c`, `report->drm_*` in ops.h (version 9),
   `DEVICE_DRM` in syscall.rs, and procfs.rs's `refresh_drm`, which fills
   `/dev/dri` and the `/sys/dev/char/226:N/device` files libdrm's
   drmGetDevices2 reads. `/bin/drmtest` (tools/mesa/drmtest.c) opened
   /dev/dri/card0 (the KMS self-test device), DRM_IOCTL_VERSION returned
   "aeros-kms-test 1.0.0" through the real DRM core, and bad and nested bad
   pointers gave EFAULT. Next: mmap of GEM buffers (step 4), fences, then
   vkprobe against amdgpu on the laptop.
2. **`/dev/dri/renderD128` in AerOS**: a new device kind in
   `kernel/src/syscall.rs` (next to `DEVICE_PTMX`, see `device_kind`,
   `install_device`), whose open creates a `drm_file` on amdgpu's render
   minor and whose ioctl/close/poll go to the module's `drm_ioctl`,
   `drm_release`, `drm_poll` through new LinuxOps entries.
3. **Safe user copies**: AerOS turns on SMAP and the shim's
   `copy_from_user`/`copy_to_user` are plain memcpy, so they must call
   `arch::user::copy_from_user`/`copy_to_user` (checked, SMAP-aware) when
   the address is in the user window. amdgpu's CS ioctl copies nested
   chunk arrays this way, so every copy goes through the check.
4. **mmap of GPU buffers**: `DRM_IOCTL_AMDGPU_GEM_MMAP` gives a fake offset;
   AerOS's mmap on the device fd must look it up (drm_vma_manager) and map
   the buffer's pages (GTT system pages or VRAM through the BAR) into the
   process.
   Design (2026-12-08, not started; needs a supervised session because it
   changes the process memory layer):
   - The trap: the module frees buffer pages with `page_free`, which drops
     the `PageBuffer` straight back to the allocator and ignores the
     per-frame counts (`FRAME_REFS` in arch/paging.rs) that shared mappings
     use. A process that still maps a freed buffer would then read and write
     memory reused by someone else, and munmap's `frame_release` on those
     pages would free them a second time.
   - So a GEM mapping never owns its frames. C side (drm_bridge.c):
     `aeros_drm_map(handle, offset, pages, frames, &kind)` looks the fake
     offset up in `dev->vma_offset_manager`, refuses a node the file may
     not use (`drm_vma_node_is_allowed`, EACCES), takes a GEM reference
     kept in a mapping record (cookie), runs `obj->funcs->mmap` on a stub
     `vm_area_struct`, then calls its `vm_ops->fault` for every page with
     `vmf_insert_pfn(_prot)` recording frame and caching into `frames`
     (everything faulted up front; AerOS has no lazy faults here). `kind`
     says RAM (GTT/system pages) or IO (VRAM through the BAR).
     `aeros_drm_unmap(cookie)` drops the reference.
   - Rust side: `linux_mmap` sends a `DEVICE_DRM` descriptor to
     `syscall::drm` before the read-only shared-file branch. The pages go in
     with a new `SOFT_FOREIGN` PTE bit: munmap, exit and exec skip
     `frame_release` for them, fork shares them (never copy-on-write),
     procfs/core-dump readers skip them, and IO pages get write-combining
     through PAT. A per-process table of (address, pages, cookie) calls
     `aeros_drm_unmap` when the last process mapping the range unmaps it
     (partial munmap of a GEM range is refused with EINVAL, as a first cut).
   - Limits: mapping records per program (rule 22), pages per mapping
     capped by the object size (rule 9), offsets checked with checked_*.
   - VM test: the KMS self-test device's dumb buffers move from kzalloc to
     `page_alloc` pages and gain `drm_gem_dumb_map_offset`; drmtest creates
     a dumb buffer, maps it, writes a pattern, and the kernel reads it back
     (`AEROS_DRM_MMAP`); also: unmap after the buffer's handle is closed,
     fork with the mapping, and a second process given a stolen offset
     (must get EACCES). Laptop: AMDGPU_GEM_CREATE in GTT + GEM_MMAP.
5. **Fences and sync**: syncobj ioctls already build (drm_syncobj.c);
   waits must not block the desktop loop that runs the module (it is
   single-threaded and cooperative): a waiting process yields until
   `linux::poll` signals the fence.
6. **First test**: `vulkaninfo`, then a small Vulkan triangle program, run
   as an AerOS process; then a 3D viewer app.

Locking: the module runs on the desktop core and has no lock of its own
today (only per-resource locks in linux.rs: DMA, DISPLAY, ...). Before
syscalls from other cores can call in, every entry into the module
(`linux::poll`, glass/present/cursor ops, the new DRM ops) needs one shared
module lock. Queueing ioctls to the desktop core does not work: user copies
(`arch::user::copy_*_user` check against ACTIVE_USER_START/END) only see the
calling process's window on the core running its syscall, and amdgpu's CS
ioctl follows nested user pointers. So the ioctl runs in the syscall,
under the lock, with a C-side "user call" flag set so copy_*_user,
get_user and put_user use the checked copies (plain memcpy otherwise, for
the kernel-side callers that exist today).
