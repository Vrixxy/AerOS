// SPDX-License-Identifier: MIT
/* gpu-check: asks the graphics chip for one thing after the other, down to
 * writing a number into memory by itself, and says how each went. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <drm/amdgpu_drm.h>
#include <drm/drm.h>

static int node, failures;

static int step(const char *name, int bad)
{
	int error = errno;

	printf("step=%s ok=%s", name, bad ? "false" : "true");
	if (bad)
		printf(" error=%d (%s)", error, strerror(error));
	putchar('\n');
	fflush(stdout);
	failures += !!bad;
	return bad;
}

static int info(uint32_t query, void *out, uint32_t size)
{
	struct drm_amdgpu_info ask = { .return_pointer = (uintptr_t)out, .return_size = size, .query = query };

	return ioctl(node, DRM_IOCTL_AMDGPU_INFO, &ask);
}

static uint32_t *buffer(const char *kind, uint64_t domain, uint64_t flags, uint64_t address, uint32_t *handle)
{
	union drm_amdgpu_gem_create create = { .in = { .bo_size = 65536, .alignment = 65536, .domains = domain, .domain_flags = flags } };
	union drm_amdgpu_gem_mmap where = { 0 };
	struct drm_amdgpu_gem_va va = { .operation = AMDGPU_VA_OP_MAP, .va_address = address, .map_size = 65536,
		.flags = AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE | AMDGPU_VM_PAGE_EXECUTABLE };
	char name[40];
	uint32_t *memory;
	int bad = 0;

	snprintf(name, sizeof(name), "%s-create", kind);
	if (step(name, ioctl(node, DRM_IOCTL_AMDGPU_GEM_CREATE, &create)))
		return NULL;
	*handle = va.handle = where.in.handle = create.out.handle;
	snprintf(name, sizeof(name), "%s-place", kind);
	step(name, ioctl(node, DRM_IOCTL_AMDGPU_GEM_VA, &va));
	snprintf(name, sizeof(name), "%s-map", kind);
	if (step(name, ioctl(node, DRM_IOCTL_AMDGPU_GEM_MMAP, &where)))
		return NULL;
	memory = mmap(NULL, 65536, PROT_READ | PROT_WRITE, MAP_SHARED, node, where.out.addr_ptr);
	snprintf(name, sizeof(name), "%s-share", kind);
	if (step(name, memory == MAP_FAILED))
		return NULL;
	for (int i = 0; i < 16384; i++)
		memory[i] = i * 7;
	for (int i = 0; i < 16384; i++)
		bad += memory[i] != (uint32_t)i * 7;
	errno = EIO;
	snprintf(name, sizeof(name), "%s-touch", kind);
	step(name, bad);
	return memory;
}

/* The chip writes `value` to `to` from the commands in `commands`. */
static void chip_writes(const char *name, uint32_t ring, uint32_t context, uint32_t *commands, uint64_t at,
			volatile uint32_t *target, uint64_t to, uint32_t value, uint32_t list)
{
	uint32_t packet[] = { 0xc0033700, 5 << 8 | 1 << 20, (uint32_t)to, to >> 32, value };
	struct drm_amdgpu_cs_chunk_ib ib = { .va_start = at, .ib_bytes = 16 * 4, .ip_type = ring };
	struct drm_amdgpu_cs_chunk chunk = { .chunk_id = AMDGPU_CHUNK_ID_IB, .length_dw = sizeof(ib) / 4, .chunk_data = (uintptr_t)&ib };
	uint64_t chunks = (uintptr_t)&chunk;
	union drm_amdgpu_cs cs = { .in = { .ctx_id = context, .bo_list_handle = list, .num_chunks = 1, .chunks = (uintptr_t)&chunks } };
	union drm_amdgpu_wait_cs wait = { 0 };
	char text[40];

	memcpy(commands, packet, sizeof(packet));
	for (int i = 5; i < 16; i++)
		commands[i] = 0xffff1000;
	*target = 0;
	__sync_synchronize();
	snprintf(text, sizeof(text), "%s-send", name);
	if (step(text, ioctl(node, DRM_IOCTL_AMDGPU_CS, &cs)))
		return;
	wait.in.handle = cs.out.handle;
	wait.in.ip_type = ring;
	wait.in.ctx_id = context;
	wait.in.timeout = ~0ull >> 1;
	alarm(10);
	snprintf(text, sizeof(text), "%s-wait", name);
	step(text, ioctl(node, DRM_IOCTL_AMDGPU_WAIT_CS, &wait));
	alarm(0);
	errno = EIO;
	snprintf(text, sizeof(text), "%s-wrote", name);
	step(text, wait.out.status || *target != value);
}

/* Another open of the chip must see the same buffer, also once the file that
 * carried it is closed. */
static void shared(uint32_t handle, volatile uint32_t *memory)
{
	struct drm_prime_handle give = { .handle = handle, .flags = DRM_CLOEXEC | DRM_RDWR }, take = { 0 }, again;
	union drm_amdgpu_gem_mmap place = { { 0 } };
	int other = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
	volatile uint32_t *seen;

	if (step("share", ioctl(node, DRM_IOCTL_PRIME_HANDLE_TO_FD, &give)))
		return;
	step("share-size", lseek(give.fd, 0, SEEK_END) < 4096);
	take.fd = give.fd;
	if (step("take", ioctl(other, DRM_IOCTL_PRIME_FD_TO_HANDLE, &take)))
		return;
	again = take;
	again.handle = 0;
	step("take-again", ioctl(other, DRM_IOCTL_PRIME_FD_TO_HANDLE, &again) || again.handle != take.handle);
	close(give.fd);
	place.in.handle = take.handle;
	if (step("take-place", ioctl(other, DRM_IOCTL_AMDGPU_GEM_MMAP, &place)))
		return;
	seen = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, other, place.out.addr_ptr);
	if (step("take-map", seen == MAP_FAILED))
		return;
	memory[512] = 0xae205003;
	seen[513] = 0xae205004;
	__sync_synchronize();
	errno = EIO;
	step("share-same", seen[512] != 0xae205003 || memory[513] != 0xae205004);
	munmap((void *)seen, 4096);
	close(other);
}

static double now(void)
{
	struct timespec time;

	clock_gettime(CLOCK_MONOTONIC, &time);
	return time.tv_sec * 1e3 + time.tv_nsec / 1e6;
}

/* How long a buffer for one large picture takes: to make, to fill, to read
 * back (what showing it does) and to give up. */
static void speed(const char *kind, uint64_t flags)
{
	const size_t size = 2400 * 1400 * 4;
	union drm_amdgpu_gem_create create = { .in = { .bo_size = size, .alignment = 65536, .domains = AMDGPU_GEM_DOMAIN_GTT, .domain_flags = flags } };
	union drm_amdgpu_gem_mmap where = { { 0 } };
	struct drm_gem_close done = { 0 };
	double at[6] = { now() };
	static uint8_t copy[2400 * 1400 * 4];
	void *memory;

	memset(copy, 1, size);
	at[0] = now();
	if (ioctl(node, DRM_IOCTL_AMDGPU_GEM_CREATE, &create))
		return;
	done.handle = where.in.handle = create.out.handle;
	ioctl(node, DRM_IOCTL_AMDGPU_GEM_MMAP, &where);
	memory = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, node, where.out.addr_ptr);
	at[1] = now();
	if (memory != MAP_FAILED) {
		memcpy(memory, copy, size);
		at[2] = now();
		memcpy(copy, memory, size);
		at[3] = now();
		munmap(memory, size);
		at[4] = now();
		ioctl(node, DRM_IOCTL_GEM_CLOSE, &done);
		at[5] = now();
		printf("speed %s: make %.1f fill %.1f read %.1f unmap %.1f free %.1f ms\n", kind, at[1] - at[0],
		       at[2] - at[1], at[3] - at[2], at[4] - at[3], at[5] - at[4]);
	}
}

int main(void)
{
	char text[64] = "";
	struct drm_version version = { .name_len = sizeof(text) - 1, .name = text };
	struct drm_get_cap cap = { .capability = DRM_CAP_SYNCOBJ_TIMELINE };
	struct drm_amdgpu_info_device device = { 0 };
	union drm_amdgpu_ctx context = { .in = { .op = AMDGPU_CTX_OP_ALLOC_CTX } };
	struct stat there;
	uint32_t works = 0, handles[2] = { 0 }, *memory, *video;

	step("node", stat("/sys/dev/char/226:128/device/drm", &there));
	node = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
	if (step("open", node < 0))
		return 1;
	step("version", ioctl(node, DRM_IOCTL_VERSION, &version));
	printf("driver=%s %d.%d\n", text, version.version_major, version.version_minor);
	step("timeline", ioctl(node, DRM_IOCTL_GET_CAP, &cap));
	step("works", info(AMDGPU_INFO_ACCEL_WORKING, &works, sizeof(works)));
	step("device", info(AMDGPU_INFO_DEV_INFO, &device, sizeof(device)));
	printf("chip=%x family=%u works=%u\n", device.device_id, device.family, works);
	step("context", ioctl(node, DRM_IOCTL_AMDGPU_CTX, &context));
	memory = buffer("memory", AMDGPU_GEM_DOMAIN_GTT, AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED, 0x100000000ull, &handles[0]);
	video = buffer("video", AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED, 0x100100000ull, &handles[1]);
	if (memory && video) {
		struct drm_amdgpu_bo_list_entry entries[2] = { { handles[0], 0 }, { handles[1], 0 } };
		union drm_amdgpu_bo_list list = { .in = { .operation = AMDGPU_BO_LIST_OP_CREATE, .bo_number = 2,
			.bo_info_size = sizeof(entries[0]), .bo_info_ptr = (uintptr_t)entries } };

		step("list", ioctl(node, DRM_IOCTL_AMDGPU_BO_LIST, &list));
		chip_writes("compute", AMDGPU_HW_IP_COMPUTE, context.out.alloc.ctx_id, memory, 0x100000000ull, memory + 1024,
			    0x100001000ull, 0xae205001, list.out.list_handle);
		chip_writes("graphics", AMDGPU_HW_IP_GFX, context.out.alloc.ctx_id, memory, 0x100000000ull, video + 1024,
			    0x100101000ull, 0xae205002, list.out.list_handle);
	}
	if (memory)
		shared(handles[0], memory);
	speed("cached", AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED);
	speed("asked-uncached", AMDGPU_GEM_CREATE_CPU_ACCESS_REQUIRED | AMDGPU_GEM_CREATE_CPU_GTT_USWC);
	printf("failures=%d\n", failures);
	return failures != 0;
}
