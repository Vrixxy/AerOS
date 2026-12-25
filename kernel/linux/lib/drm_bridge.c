// SPDX-License-Identifier: MIT
/* /dev/dri for AerOS programs: AerOS opens a DRM minor (card N = minor N,
 * renderD128+N = minor 128+N) and passes ioctls straight through, the way
 * Linux's char device does (drm_stub_open). While an ioctl runs,
 * aeros_user_calls is set, so copy_*_user/get_user/put_user go through
 * AerOS's checked user copies. AerOS holds its module lock around every call. */
#include <linux/kernel.h>
#include <linux/fs.h>
#include <linux/file.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/anon_inodes.h>
#include <linux/xarray.h>
#include <linux/device.h>
#include <linux/pci.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/drm_file.h>
#include <drm/drm_ioctl.h>
#include <drm/drm_gem.h>
#include <drm/ttm/ttm_bo.h>
#include <drm/ttm/ttm_tt.h>
#include <uapi/drm/amdgpu_drm.h>
#include <aeros/ops.h>

int aeros_user_calls;

extern struct xarray drm_minors_xa;
struct drm_minor *drm_minor_acquire(struct xarray *minors_xa, unsigned int minor_id);
void drm_minor_release(struct drm_minor *minor);

#define BRIDGE_FILES 64
static struct file *bridge_files[BRIDGE_FILES];

/* The guest's ioctl that runs (cmd 0: none). Its wait time and buffer size are
 * set in our copy of its request: the guest can change its own at any time. */
static struct {
	unsigned int cmd;
	unsigned long arg;
	u64 size, domains; /* of the buffer it asks for */
} guest_call;

#define GUEST_BUFFER_MAX (512ull << 20)

static void guest_check(void *copy, const void *from, unsigned long n)
{
	unsigned long at;

	if (!guest_call.cmd || (unsigned long)from != guest_call.arg)
		return;
	switch (_IOC_NR(guest_call.cmd)) {
	/* A wait would hold up AerOS's own screen: only a look, the guest asks again. */
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_CS:
		at = offsetof(union drm_amdgpu_wait_cs, in.timeout);
		break;
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_FENCES:
		at = offsetof(union drm_amdgpu_wait_fences, in.timeout_ns);
		break;
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_WAIT_IDLE:
		at = offsetof(union drm_amdgpu_gem_wait_idle, in.timeout);
		break;
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_WAIT):
		at = offsetof(struct drm_syncobj_wait, timeout_nsec);
		break;
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT):
		at = offsetof(struct drm_syncobj_timeline_wait, timeout_nsec);
		break;
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_CREATE:
		/* Size 0 is refused by amdgpu. */
		if (n < sizeof(struct drm_amdgpu_gem_create_in))
			return;
		guest_call.size = ((struct drm_amdgpu_gem_create_in *)copy)->bo_size;
		guest_call.domains = ((struct drm_amdgpu_gem_create_in *)copy)->domains;
		if (guest_call.size > GUEST_BUFFER_MAX)
			((struct drm_amdgpu_gem_create_in *)copy)->bo_size = 0;
		return;
	default:
		return;
	}
	if (n >= at + sizeof(u64))
		memset((char *)copy + at, 0, sizeof(u64));
}

unsigned long aeros_user_copy(void *to, const void *from, unsigned long n, int to_user)
{
	if (!n)
		return 0;
	if (aeros->user_copy(to, from, n, to_user))
		return n;
	if (!to_user)
		guest_check(to, from, n);
	return 0;
}

/* Returns a handle (>= 0) or -errno. */
int aeros_drm_open(unsigned int minor_id)
{
	struct drm_minor *minor;
	struct inode *inode;
	struct file *file;
	int slot, r;

	for (slot = 0; slot < BRIDGE_FILES && bridge_files[slot]; slot++)
		;
	if (slot == BRIDGE_FILES)
		return -EMFILE;
	minor = drm_minor_acquire(&drm_minors_xa, minor_id);
	if (IS_ERR(minor))
		return PTR_ERR(minor);
	inode = alloc_anon_inode(NULL);
	if (IS_ERR(inode)) {
		drm_minor_release(minor);
		return PTR_ERR(inode);
	}
	inode->i_rdev = MKDEV(DRM_MAJOR, minor_id);
	file = anon_inode_getfile("drm", minor->dev->driver->fops, NULL, O_RDWR);
	if (IS_ERR(file)) {
		kfree(inode);
		drm_minor_release(minor);
		return PTR_ERR(file);
	}
	file->f_inode = inode;
	file->f_mapping = inode->i_mapping;
	file->f_mode = FMODE_READ | FMODE_WRITE;
	r = file->f_op && file->f_op->open ? file->f_op->open(inode, file) : -ENODEV;
	drm_minor_release(minor);
	if (r) {
		kfree(file);
		kfree(inode);
		return r;
	}
	bridge_files[slot] = file;
	return slot;
}

static struct file *bridge_file(int handle)
{
	return handle >= 0 && handle < BRIDGE_FILES ? bridge_files[handle] : NULL;
}

long aeros_drm_ioctl(int handle, unsigned int cmd, unsigned long arg)
{
	struct file *file = bridge_file(handle);
	long r;

	if (!file || !file->f_op->unlocked_ioctl)
		return -EBADF;
	aeros_user_calls++;
	r = file->f_op->unlocked_ioctl(file, cmd, arg);
	aeros_user_calls--;
	return r;
}

/* What the guest may ask for. Left out: its own memory as a buffer (USERPTR),
 * everything that makes or takes file descriptors, and the display. */
static bool guest_may(unsigned int cmd)
{
	if (_IOC_TYPE(cmd) != DRM_IOCTL_BASE)
		return false;
	switch (_IOC_NR(cmd)) {
	case _IOC_NR(DRM_IOCTL_VERSION):
	case _IOC_NR(DRM_IOCTL_GEM_CLOSE):
	case _IOC_NR(DRM_IOCTL_GET_CAP):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_CREATE):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_DESTROY):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_WAIT):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_RESET):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_SIGNAL):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_QUERY):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_TRANSFER):
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL):
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_CREATE:
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_MMAP:
	case DRM_COMMAND_BASE + DRM_AMDGPU_CTX:
	case DRM_COMMAND_BASE + DRM_AMDGPU_BO_LIST:
	case DRM_COMMAND_BASE + DRM_AMDGPU_CS:
	case DRM_COMMAND_BASE + DRM_AMDGPU_INFO:
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_METADATA:
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_WAIT_IDLE:
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_VA:
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_CS:
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_OP:
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_FENCES:
	case DRM_COMMAND_BASE + DRM_AMDGPU_VM:
		return true;
	default:
		return false;
	}
}

void aeros_wait_step(void);

#define BRIDGE_MAPS 4096
static struct bridge_map *bridge_maps[BRIDGE_MAPS];
#define BRIDGE_SHARES 1024
static struct drm_gem_object *bridge_shares[BRIDGE_SHARES];

/* What the open that was refused a buffer holds. */
static void note_held(struct drm_file *user)
{
	struct drm_gem_object *object;
	unsigned long long bytes = 0;
	unsigned int count = 0, planes = 0, shares = 0, maps = 0, slot;
	int id;

	spin_lock(&user->table_lock);
	idr_for_each_entry(&user->object_idr, object, id) {
		count++;
		bytes += object->size;
		planes += object->size == 2048 << 10;
	}
	spin_unlock(&user->table_lock);
	for (slot = 0; slot < BRIDGE_SHARES; slot++)
		shares += !!bridge_shares[slot];
	for (slot = 0; slot < BRIDGE_MAPS; slot++)
		maps += !!bridge_maps[slot];
	pr_info("guest buffers held: %u, %llu MiB, %u of 2 MiB; all programs: %u shared, %u mapped\n",
		count, bytes >> 20, planes, shares, maps);
}

static void note_refused_buffer(struct drm_file *user, long why)
{
	static unsigned int noted;

	if (user && noted % 8 == 0 && noted < 40)
		note_held(user);
	if (noted++ < 20)
		pr_info("guest buffer refused: %llu KiB, domains %llx, result %ld\n",
			guest_call.size >> 10, guest_call.domains, why);
}

long aeros_guest_ioctl(int handle, unsigned int cmd, unsigned long arg)
{
	long r;

	if (!guest_may(cmd))
		return -EACCES;
	/* Finished work is noticed here, not only when the screen is drawn. */
	aeros_wait_step();
	guest_call.cmd = cmd;
	guest_call.arg = arg;
	r = aeros_drm_ioctl(handle, cmd, arg);
	guest_call.cmd = 0;
	if (r && r != -EFAULT && _IOC_NR(cmd) == DRM_COMMAND_BASE + DRM_AMDGPU_GEM_CREATE)
		note_refused_buffer(bridge_file(handle) ? bridge_file(handle)->private_data : NULL, r);
	/* What was handed in goes to the chip at once. */
	if (_IOC_NR(cmd) == DRM_COMMAND_BASE + DRM_AMDGPU_CS)
		aeros_wait_step();
	return r;
}

/* Buffers the guest has in its address space. Each is pinned, so its pages
 * stay the same until aeros_drm_unmap. */
#define MAP_START 0x10000000ul
struct bridge_map {
	struct vm_area_struct vma;
	struct ttm_buffer_object *bo;
};
static struct {
	struct vm_area_struct *vma;
	unsigned long long *frames;
} mapping;

int aeros_vm_insert(struct vm_area_struct *vma, unsigned long addr, unsigned long pfn)
{
	if (!mapping.vma || vma != mapping.vma || addr < vma->vm_start || addr >= vma->vm_end)
		return -EFAULT;
	mapping.frames[(addr - vma->vm_start) >> PAGE_SHIFT] = (unsigned long long)pfn << PAGE_SHIFT;
	return 0;
}

static int map_page(struct bridge_map *map, unsigned long page)
{
	struct vm_fault fault = {
		.vma = &map->vma,
		.address = map->vma.vm_start + (page << PAGE_SHIFT),
		.flags = FAULT_FLAG_WRITE,
		.pgoff = map->vma.vm_pgoff + page,
	};
	int again;

	for (again = 0; again < 8 && !mapping.frames[page]; again++)
		if (map->vma.vm_ops->fault(&fault) & VM_FAULT_ERROR)
			return -EFAULT;
	return mapping.frames[page] ? 0 : -EAGAIN;
}

/* The pages of the buffer at `offset` (from GEM_MMAP) go to `frames`; returns
 * a cookie for aeros_drm_unmap, or -errno. */
int aeros_drm_map(int handle, unsigned long long offset, unsigned long pages,
		  unsigned long long *frames, int *cached)
{
	struct file *file = bridge_file(handle);
	struct bridge_map *map;
	unsigned long page;
	int slot, r;

	if (!file)
		return -EBADF;
	if (!file->f_op->mmap)
		return -ENODEV;
	for (slot = 0; slot < BRIDGE_MAPS && bridge_maps[slot]; slot++)
		;
	if (slot == BRIDGE_MAPS)
		return -ENOMEM;
	map = kzalloc(sizeof(*map), GFP_KERNEL);
	if (!map)
		return -ENOMEM;
	map->vma.vm_start = MAP_START;
	map->vma.vm_end = MAP_START + (pages << PAGE_SHIFT);
	map->vma.vm_pgoff = offset >> PAGE_SHIFT;
	map->vma.vm_flags = VM_READ | VM_WRITE | VM_SHARED;
	map->vma.vm_page_prot = PAGE_KERNEL;
	map->vma.vm_file = file;
	r = file->f_op->mmap(file, &map->vma);
	if (r)
		goto free;
	if (!map->vma.vm_ops || !map->vma.vm_ops->fault || !map->vma.vm_ops->close) {
		r = -ENODEV;
		goto free;
	}
	memset(frames, 0, pages * sizeof(*frames));
	mapping.vma = &map->vma;
	mapping.frames = frames;
	/* The first page brings the buffer to where the processor can reach it;
	 * from then on it may not move. */
	r = map_page(map, 0);
	if (r)
		goto close;
	map->bo = map->vma.vm_private_data;
	dma_resv_lock(map->bo->base.resv, NULL);
	ttm_bo_pin(map->bo);
	dma_resv_unlock(map->bo->base.resv);
	memset(frames, 0, pages * sizeof(*frames));
	for (page = 0; page < pages && !r; page++)
		if (!frames[page])
			r = map_page(map, page);
	if (r)
		goto unpin;
	mapping.vma = NULL;
	*cached = map->bo->resource->bus.is_iomem ? map->bo->resource->bus.caching == ttm_cached :
						    map->bo->ttm->caching == ttm_cached;
	bridge_maps[slot] = map;
	return slot;
unpin:
	dma_resv_lock(map->bo->base.resv, NULL);
	ttm_bo_unpin(map->bo);
	dma_resv_unlock(map->bo->base.resv);
close:
	mapping.vma = NULL;
	map->vma.vm_ops->close(&map->vma);
free:
	kfree(map);
	return r;
}

void aeros_drm_unmap(int cookie)
{
	struct bridge_map *map;

	if (cookie < 0 || cookie >= BRIDGE_MAPS || !bridge_maps[cookie])
		return;
	map = bridge_maps[cookie];
	bridge_maps[cookie] = NULL;
	dma_resv_lock(map->bo->base.resv, NULL);
	ttm_bo_unpin(map->bo);
	dma_resv_unlock(map->bo->base.resv);
	map->vma.vm_ops->close(&map->vma);
	kfree(map);
}

/* Buffers the guest's programs pass to each other (its dma-bufs). An entry
 * keeps the buffer; the guest only gets the entry's number. */
bool aeros_gpu_bound(struct drm_gem_object *object);

static int share_buffer(struct drm_file *user, unsigned int buffer, unsigned long long *size)
{
	struct drm_gem_object *object;
	int slot;

	for (slot = 0; slot < BRIDGE_SHARES && bridge_shares[slot]; slot++)
		;
	if (slot == BRIDGE_SHARES)
		return -EMFILE;
	object = drm_gem_object_lookup(user, buffer);
	if (!object)
		return -ENOENT;
	/* Bound to its program's address space, as in amdgpu_gem_prime_export. */
	if (aeros_gpu_bound(object)) {
		drm_gem_object_put(object);
		return -EPERM;
	}
	bridge_shares[slot] = object;
	*size = object->size;
	return slot;
}

/* The buffer's handle in this open: the one it has there already, if any. */
static int take_buffer(struct drm_file *user, struct drm_gem_object *object)
{
	struct drm_gem_object *known;
	unsigned int handle = 0;
	int id, r;

	spin_lock(&user->table_lock);
	idr_for_each_entry(&user->object_idr, known, id) {
		if (known == object) {
			handle = id;
			break;
		}
	}
	spin_unlock(&user->table_lock);
	if (handle)
		return handle;
	r = drm_gem_handle_create(user, object, &handle);
	return r ? r : (int)handle;
}

/* AEROS_SHARE: buffer `number` of `handle` becomes an entry, whose number is
 * returned. AEROS_TAKE: a handle for entry `number`. AEROS_UNSHARE: ends it. */
int aeros_drm_share(int what, int handle, unsigned int number, unsigned long long *size)
{
	struct file *file;

	if (what != AEROS_SHARE && (number >= BRIDGE_SHARES || !bridge_shares[number]))
		return -ENOENT;
	if (what == AEROS_UNSHARE) {
		drm_gem_object_put(bridge_shares[number]);
		bridge_shares[number] = NULL;
		return 0;
	}
	file = bridge_file(handle);
	if (!file)
		return -EBADF;
	return what == AEROS_SHARE ? share_buffer(file->private_data, number, size) :
				     take_buffer(file->private_data, bridge_shares[number]);
}

int aeros_drm_close(int handle)
{
	struct file *file = bridge_file(handle);
	struct inode *inode;

	if (!file)
		return -EBADF;
	bridge_files[handle] = NULL;
	inode = file->f_inode;
	if (file->f_op->release)
		file->f_op->release(inode, file);
	kfree(file);
	kfree(inode);
	return 0;
}

/* The registered DRM minors, for AerOS's /dev/dri and /sys/dev/char files. */
int aeros_drm_minors(struct aeros_drm_minor *out, int max)
{
	struct drm_minor *minor;
	unsigned long index;
	int count = 0;

	xa_for_each(&drm_minors_xa, index, minor) {
		struct aeros_drm_minor *entry;

		if (count >= max)
			break;
		if (IS_ERR_OR_NULL(minor) || !minor->dev || drm_dev_is_unplugged(minor->dev))
			continue;
		entry = &out[count++];
		memset(entry, 0, sizeof(*entry));
		entry->minor = minor->index;
		entry->type = minor->type;
		strscpy(entry->driver, minor->dev->driver->name, sizeof(entry->driver));
		if (dev_is_pci(minor->dev->dev)) {
			struct pci_dev *pdev = to_pci_dev(minor->dev->dev);

			entry->pci = 1;
			entry->bus = pdev->bus ? pdev->bus->number : 0;
			entry->devfn = pdev->devfn;
			entry->vendor = pdev->vendor;
			entry->device = pdev->device;
			entry->subsystem_vendor = pdev->subsystem_vendor;
			entry->subsystem_device = pdev->subsystem_device;
			entry->revision = pdev->revision;
		}
	}
	return count;
}
