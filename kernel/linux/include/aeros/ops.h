/* The functions AerOS hands the Linux driver module at load time. Matches
 * `LinuxOps` in kernel/src/linux.rs (System V calling convention). */
#ifndef AEROS_OPS_H
#define AEROS_OPS_H

#define AEROS_OPS_VERSION 12

/* What drm_share does. */
enum { AEROS_SHARE, AEROS_TAKE, AEROS_UNSHARE };

struct aeros_pci_info {
	unsigned char bus, slot, function, revision;
	unsigned short vendor, device;
	unsigned short subsystem_vendor, subsystem_device;
	unsigned int class_code; /* class << 16 | subclass << 8 | interface */
	unsigned int irq_line;
	unsigned long long bars[6];      /* physical base, 0 if unused */
	unsigned long long bar_sizes[6];
	unsigned int bar_flags[6];       /* bit 0 I/O, bit 1 64-bit, bit 2 prefetch */
};

struct aeros_ops {
	unsigned long version;
	void (*log)(const char *text, unsigned long length);
	void *(*alloc)(unsigned long size, unsigned long align);
	void (*free)(void *pointer);
	unsigned long long (*nanoseconds)(void);
	unsigned long (*pci_count)(void);
	int (*pci_get)(unsigned long index, struct aeros_pci_info *info);
	unsigned int (*pci_read)(unsigned int bdf, unsigned int offset, unsigned int bytes);
	void (*pci_write)(unsigned int bdf, unsigned int offset, unsigned int bytes,
			  unsigned int value);
	void *(*map_mmio)(unsigned long long physical, unsigned long long length);
	unsigned long long (*virt_to_phys)(const void *address);
	const void *(*acpi_table)(const char *signature, unsigned long *length);
	int (*framebuffer)(unsigned long long *base, unsigned long long *size);
	void *(*dma_alloc)(unsigned long size, unsigned long long *physical);
	void (*dma_free)(void *cpu);
	int (*dma_allow)(unsigned long long physical, unsigned long size);
	const void *(*firmware)(const char *name, unsigned long *size);
	/* Zeroed pages the GPU may reach; returns a token (0 on failure). */
	unsigned long long (*page_alloc)(unsigned long long pages);
	void (*page_free)(unsigned long long token, unsigned long long pages);
	unsigned long long (*options)(void);
	/* vmap: the pages at one kernel address (NULL when out of room). */
	void *(*map_pages)(const unsigned long long *physical, unsigned long count, int uncached);
	void (*unmap_pages)(void *address);
	/* The firmware screen AerOS draws on, and handing it a new one
	 * (XRGB8888) once a display driver has set a mode: 0 when taken. */
	void (*screen_size)(unsigned int *width, unsigned int *height);
	int (*display)(void *pixels, unsigned int width, unsigned int height, unsigned int pitch);
	/* A program's memory during an ioctl: checked copy, 0 when it worked. */
	int (*user_copy)(void *to, const void *from, unsigned long n, int to_user);
	/* The computer's memory, in pages. */
	unsigned long (*ram_pages)(void);
};

/* One DRM minor (lib/drm_bridge.c aeros_drm_minors). */
struct aeros_drm_minor {
	unsigned int minor, type, pci, bus, devfn;
	unsigned short vendor, device, subsystem_vendor, subsystem_device;
	unsigned int revision;
	char driver[32];
};

/* What the module reports back to AerOS. */
/* Part of the screen, in pixels; `width` is a multiple of 4. */
struct aeros_area {
	unsigned int x, y, width, height;
};

struct aeros_linux_report {
	unsigned int initcalls;
	unsigned int initcall_failures;
	unsigned int drivers;
	unsigned int bound;
	void (*poll)(void);
	int (*backlight)(unsigned int percent);
	long long (*vblank)(int hold);
	unsigned int (*gpu_glass_buffers)(unsigned int **source, unsigned int **result);
	int (*gpu_glass)(const void *job);
	int (*gpu_frame)(unsigned int pixels, unsigned int **cpu, unsigned long long *gpu);
	int (*gpu_present)(unsigned long long source, unsigned int stride,
			   const struct aeros_area *areas, unsigned int count);
	int (*cursor_image)(const unsigned int *argb, unsigned int size);
	int (*cursor_move)(int x, int y, int visible);
	/* /dev/dri for programs (lib/drm_bridge.c). */
	int (*drm_open)(unsigned int minor);
	long (*drm_ioctl)(int handle, unsigned int cmd, unsigned long arg);
	int (*drm_close)(int handle);
	int (*drm_minors)(struct aeros_drm_minor *out, int max);
	/* The same for the Linux guest, which is not trusted. */
	long (*guest_ioctl)(int handle, unsigned int cmd, unsigned long arg);
	int (*drm_map)(int handle, unsigned long long offset, unsigned long pages,
		       unsigned long long *frames, int *cached);
	void (*drm_unmap)(int cookie);
	int (*drm_share)(int what, int handle, unsigned int number, unsigned long long *size);
};

extern const struct aeros_ops *aeros;

/* A self-test: runs in the boot test only, where its result is read. */
#define selftest_init(test) \
	static int __init test##_if_testing(void) { return aeros->options() & 4 ? test() : 0; } \
	module_init(test##_if_testing)

#endif
