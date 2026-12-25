// SPDX-License-Identifier: GPL-2.0
/*
 * /dev/dri/renderD128 in AerOS's Linux: every graphics request goes on to
 * AerOS, which runs it on its own amdgpu (kernel/src/svm_gpu.rs). Pointers in
 * a request stay as they are: AerOS reads them through this program's page
 * tables, and names the address that has to be brought in first.
 */
#include <linux/cdev.h>
#include <linux/delay.h>
#include <linux/device.h>
#include <linux/dma-buf.h>
#include <linux/dma-fence.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/ktime.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/module.h>
#include <linux/pagemap.h>
#include <linux/pci.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/sync_file.h>
#include <linux/uaccess.h>
#include <drm/drm.h>
#include <drm/amdgpu_drm.h>

#define AEROS_CALL 0x47455241ul
#define AEROS_BUSY (-512)
#define MINOR_NUMBER 128
#define NODE MKDEV(DRM_MAJOR, MINOR_NUMBER)
#define DRM_MAJOR 226

enum { OP_CHIP, OP_OPEN, OP_CLOSE, OP_IOCTL, OP_MAP, OP_UNMAP, OP_SHARE, OP_TAKE, OP_UNSHARE };

static long aeros_call(unsigned long op, unsigned long a, unsigned long b, unsigned long c, unsigned long *extra)
{
	unsigned long result = AEROS_CALL, more = op;

	asm volatile("vmmcall" : "+a"(result), "+b"(more) : "c"(a), "d"(b), "S"(c) : "memory", "cc");
	if (extra)
		*extra = more;
	return (long)result;
}

/* Where a waiting request has its time limit (the last field with `now` as an
 * absolute time in ns), or -1. AerOS only looks, so the waiting is done here. */
static int wait_field(unsigned int cmd)
{
	switch (_IOC_NR(cmd)) {
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_CS:
		return offsetof(union drm_amdgpu_wait_cs, in.timeout);
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_FENCES:
		return offsetof(union drm_amdgpu_wait_fences, in.timeout_ns);
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_WAIT_IDLE:
		return offsetof(union drm_amdgpu_gem_wait_idle, in.timeout);
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_WAIT):
		return offsetof(struct drm_syncobj_wait, timeout_nsec);
	case _IOC_NR(DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT):
		return offsetof(struct drm_syncobj_timeline_wait, timeout_nsec);
	}
	return -1;
}

/* Whether a look found the work still going on. */
static bool not_done(unsigned int cmd, long result, const void *reply)
{
	switch (_IOC_NR(cmd)) {
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_CS:
		return !result && ((const union drm_amdgpu_wait_cs *)reply)->out.status;
	case DRM_COMMAND_BASE + DRM_AMDGPU_WAIT_FENCES:
		return !result && !((const union drm_amdgpu_wait_fences *)reply)->out.status;
	case DRM_COMMAND_BASE + DRM_AMDGPU_GEM_WAIT_IDLE:
		return !result && ((const union drm_amdgpu_gem_wait_idle *)reply)->out.status;
	}
	return result == -ETIME;
}

static long one_request(long handle, unsigned int cmd, unsigned long arg)
{
	int tries;

	for (tries = 0; tries < 20000; tries++) {
		unsigned long missing = 0;
		long result = aeros_call(OP_IOCTL, handle, cmd, arg, &missing);

		if (result == AEROS_BUSY) {
			if (fatal_signal_pending(current))
				return -EINTR;
			usleep_range(20, 60);
			continue;
		}
		if (result != -EFAULT || !missing)
			return result;
		/* Not in memory yet, or still shared with a parent process. */
		if (fault_in_safe_writeable((char __user *)missing, 1) && fault_in_readable((char __user *)missing, 1))
			return -EFAULT;
		cond_resched();
		if (tries > 4000)
			return -EFAULT;
	}
	return -EBUSY;
}

static long node_ioctl(struct file *file, unsigned int cmd, unsigned long arg);

/* One request about syncobj `handle`, from a page of the program's own:
 * AerOS reads requests from there only. */
static long ask_syncobj(struct file *file, unsigned int cmd, u32 handle)
{
	struct {
		u32 handle, spare;
		union {
			struct drm_syncobj_wait wait;
			struct drm_syncobj_array array;
		};
	} ask = { .handle = handle };
	unsigned long page = vm_mmap(NULL, 0, PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, 0);
	long result = -EFAULT;

	if (IS_ERR_VALUE(page))
		return (long)page;
	if (cmd == DRM_IOCTL_SYNCOBJ_WAIT) {
		ask.wait.handles = page;
		ask.wait.count_handles = 1;
		ask.wait.timeout_nsec = S64_MAX;
	} else {
		ask.array.handles = page;
		ask.array.count_handles = 1;
	}
	if (!copy_to_user((void __user *)page, &ask, sizeof(ask)))
		result = node_ioctl(file, cmd, page + offsetof(typeof(ask), wait));
	vm_munmap(page, PAGE_SIZE);
	return result;
}

/* "Finished" signals as files (sync files) are this Linux's, not AerOS's: to
 * make one, the work is waited for first; to take one in, the file is. */
static long sync_file_request(struct file *file, unsigned int cmd, void __user *arg)
{
	struct drm_syncobj_handle ask;
	struct sync_file *signal;
	struct dma_fence *fence;
	long result;

	if (_IOC_SIZE(cmd) < sizeof(ask) || copy_from_user(&ask, arg, sizeof(ask)))
		return -EFAULT;
	if (cmd == DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE) {
		if (ask.flags != DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE)
			return -EACCES;
		fence = sync_file_get_fence(ask.fd);
		if (!fence)
			return -EINVAL;
		result = dma_fence_wait(fence, true);
		dma_fence_put(fence);
		return result ? result : ask_syncobj(file, DRM_IOCTL_SYNCOBJ_SIGNAL, ask.handle);
	}
	if (ask.flags != DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE)
		return -EACCES;
	result = ask_syncobj(file, DRM_IOCTL_SYNCOBJ_WAIT, ask.handle);
	if (result)
		return result;
	ask.fd = get_unused_fd_flags(O_CLOEXEC);
	if (ask.fd < 0)
		return ask.fd;
	fence = dma_fence_get_stub();
	signal = sync_file_create(fence);
	dma_fence_put(fence);
	if (!signal || copy_to_user(arg, &ask, sizeof(ask))) {
		if (signal)
			fput(signal->file);
		put_unused_fd(ask.fd);
		return signal ? -EFAULT : -ENOMEM;
	}
	fd_install(ask.fd, signal->file);
	return 0;
}

/* A buffer passed to another program is a dma-buf here, which holds the
 * number AerOS keeps the buffer under. Only the chip can use it. */
static unsigned long shared_number(const struct dma_buf *buffer)
{
	return (unsigned long)buffer->priv - 1;
}

static struct sg_table *shared_pages(struct dma_buf_attachment *attachment, enum dma_data_direction direction)
{
	return ERR_PTR(-EOPNOTSUPP);
}

static void shared_pages_done(struct dma_buf_attachment *attachment, struct sg_table *table,
			      enum dma_data_direction direction)
{
}

static void shared_gone(struct dma_buf *buffer)
{
	aeros_call(OP_UNSHARE, shared_number(buffer), 0, 0, NULL);
}

static const struct dma_buf_ops shared_ops = {
	.map_dma_buf = shared_pages,
	.unmap_dma_buf = shared_pages_done,
	.release = shared_gone,
};

static long give_buffer(long handle, struct drm_prime_handle *ask, void __user *arg)
{
	DEFINE_DMA_BUF_EXPORT_INFO(info);
	unsigned long size = 0;
	struct dma_buf *buffer;
	long share;

	if (ask->flags & ~(DRM_CLOEXEC | DRM_RDWR))
		return -EINVAL;
	share = aeros_call(OP_SHARE, handle, ask->handle, 0, &size);
	if (share < 0)
		return share;
	info.ops = &shared_ops;
	info.size = size;
	info.flags = ask->flags;
	/* Not the number itself: Linux refuses a dma-buf without data (0). */
	info.priv = (void *)(share + 1);
	buffer = dma_buf_export(&info);
	if (IS_ERR(buffer)) {
		aeros_call(OP_UNSHARE, share, 0, 0, NULL);
		return PTR_ERR(buffer);
	}
	ask->fd = get_unused_fd_flags(ask->flags & DRM_CLOEXEC);
	if (ask->fd < 0 || copy_to_user(arg, ask, sizeof(*ask))) {
		if (ask->fd >= 0)
			put_unused_fd(ask->fd);
		dma_buf_put(buffer);
		return ask->fd < 0 ? ask->fd : -EFAULT;
	}
	fd_install(ask->fd, buffer->file);
	return 0;
}

static long buffer_request(struct file *file, unsigned int cmd, void __user *arg)
{
	long handle = (long)file->private_data, taken;
	struct drm_prime_handle ask;
	struct dma_buf *buffer;

	if (copy_from_user(&ask, arg, sizeof(ask)))
		return -EFAULT;
	if (cmd == DRM_IOCTL_PRIME_HANDLE_TO_FD)
		return give_buffer(handle, &ask, arg);
	buffer = dma_buf_get(ask.fd);
	if (IS_ERR(buffer))
		return PTR_ERR(buffer);
	taken = buffer->ops == &shared_ops ?
			aeros_call(OP_TAKE, handle, shared_number(buffer), 0, NULL) : -EINVAL;
	dma_buf_put(buffer);
	if (taken < 0)
		return taken;
	ask.handle = taken;
	return copy_to_user(arg, &ask, sizeof(ask)) ? -EFAULT : 0;
}

static long node_ioctl(struct file *file, unsigned int cmd, unsigned long arg)
{
	long handle = (long)file->private_data, result;
	unsigned int size = _IOC_SIZE(cmd);
	int field = wait_field(cmd);
	char asked[64], reply[64];
	s64 until;
	unsigned int step = 20;

	if (cmd == DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD || cmd == DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE)
		return sync_file_request(file, cmd, (void __user *)arg);
	if (cmd == DRM_IOCTL_PRIME_HANDLE_TO_FD || cmd == DRM_IOCTL_PRIME_FD_TO_HANDLE)
		return buffer_request(file, cmd, (void __user *)arg);
	/* AerOS answers into the request itself: that has to be writable. Not
	 * fault_in_writeable: it tries by writing a 0 over the first byte. */
	if (size && (_IOC_DIR(cmd) & _IOC_READ) && fault_in_safe_writeable((char __user *)arg, size))
		return -EFAULT;
	if (field < 0)
		return one_request(handle, cmd, arg);
	if (size > sizeof(asked) || size < field + sizeof(until) || copy_from_user(asked, (void __user *)arg, size))
		return -EFAULT;
	memcpy(&until, asked + field, sizeof(until));
	for (;;) {
		result = one_request(handle, cmd, arg);
		if (copy_from_user(reply, (void __user *)arg, size))
			return -EFAULT;
		if (!not_done(cmd, result, reply))
			return result;
		/* A negative limit means for ever. */
		if (until >= 0 && ktime_get_ns() >= until)
			return result;
		if (signal_pending(current))
			return -ERESTARTSYS;
		usleep_range(step, step + step / 2);
		step = min(step + step / 4, 500u);
		if (copy_to_user((void __user *)arg, asked, size))
			return -EFAULT;
	}
}

static int put_page_entry(pte_t *pte, unsigned long address, void *data)
{
	struct vm_area_struct *vma = data;
	unsigned long frame = ((unsigned long)vma->vm_private_data + (address - vma->vm_start)) >> PAGE_SHIFT;

	/* How the memory is cached is set in AerOS's tables, not here. */
	set_pte_at(vma->vm_mm, address, pte, pte_mkspecial(pfn_pte(frame, vma->vm_page_prot)));
	return 0;
}

static void area_close(struct vm_area_struct *vma)
{
	aeros_call(OP_UNMAP, (unsigned long)vma->vm_private_data, 0, 0, NULL);
}

static int area_split(struct vm_area_struct *vma, unsigned long address)
{
	return -EINVAL;
}

static int area_moved(struct vm_area_struct *vma)
{
	return -EINVAL;
}

static const struct vm_operations_struct area_ops = {
	.close = area_close,
	.may_split = area_split,
	.mremap = area_moved,
};

static int node_mmap(struct file *file, struct vm_area_struct *vma)
{
	long place;

	if (!(vma->vm_flags & VM_SHARED))
		return -EINVAL;
	place = aeros_call(OP_MAP, (long)file->private_data, (unsigned long)vma->vm_pgoff << PAGE_SHIFT,
			   vma_pages(vma), NULL);
	if (place < 0)
		return place;
	vma->vm_private_data = (void *)place;
	vm_flags_set(vma, VM_PFNMAP | VM_IO | VM_DONTEXPAND | VM_DONTDUMP | VM_DONTCOPY);
	if (apply_to_page_range(vma->vm_mm, vma->vm_start, vma->vm_end - vma->vm_start, put_page_entry, vma)) {
		aeros_call(OP_UNMAP, place, 0, 0, NULL);
		return -ENOMEM;
	}
	vma->vm_ops = &area_ops;
	return 0;
}

static int node_open(struct inode *inode, struct file *file)
{
	long handle = aeros_call(OP_OPEN, 0, 0, 0, NULL);

	if (handle < 0)
		return handle;
	file->private_data = (void *)handle;
	return 0;
}

static int node_release(struct inode *inode, struct file *file)
{
	aeros_call(OP_CLOSE, (long)file->private_data, 0, 0, NULL);
	return 0;
}

static const struct file_operations node_ops = {
	.owner = THIS_MODULE,
	.open = node_open,
	.release = node_release,
	.unlocked_ioctl = node_ioctl,
	.mmap = node_mmap,
	.llseek = noop_llseek,
};

static char *node_name(const struct device *device, umode_t *mode)
{
	if (mode)
		*mode = 0666;
	return kasprintf(GFP_KERNEL, "dri/%s", dev_name(device));
}

static struct class node_class = { .name = "drm", .devnode = node_name };
static struct cdev node;

static int chip_found(struct pci_dev *chip, const struct pci_device_id *id)
{
	struct device *device;
	long answer = aeros_call(OP_CHIP, 0, 0, 0, NULL);
	int error;

	/* Only AerOS's stand-in for the chip, which has no registers. */
	if (answer != (chip->vendor | (long)chip->device << 16) || pci_resource_len(chip, 0))
		return -ENODEV;
	cdev_init(&node, &node_ops);
	node.owner = THIS_MODULE;
	error = cdev_add(&node, NODE, 1);
	if (error)
		return error;
	device = device_create(&node_class, &chip->dev, NODE, NULL, "renderD%d", MINOR_NUMBER);
	if (IS_ERR(device)) {
		cdev_del(&node);
		return PTR_ERR(device);
	}
	dev_info(&chip->dev, "AEROS_LINUX_GPU ready\n");
	return 0;
}

static void chip_gone(struct pci_dev *chip)
{
	device_destroy(&node_class, NODE);
	cdev_del(&node);
}

static const struct pci_device_id chips[] = {
	{ PCI_DEVICE(PCI_VENDOR_ID_ATI, PCI_ANY_ID), .class = PCI_CLASS_DISPLAY_OTHER << 8, .class_mask = 0xffff00 },
	{}
};
MODULE_DEVICE_TABLE(pci, chips);

static struct pci_driver chip_driver = { .name = "aeros-drm", .id_table = chips, .probe = chip_found, .remove = chip_gone };

static int __init aeros_drm_start(void)
{
	int error = class_register(&node_class);

	if (error)
		return error;
	error = register_chrdev_region(NODE, 1, "drm");
	if (error)
		goto no_class;
	error = pci_register_driver(&chip_driver);
	if (error)
		goto no_region;
	return 0;
no_region:
	unregister_chrdev_region(NODE, 1);
no_class:
	class_unregister(&node_class);
	return error;
}

static void __exit aeros_drm_stop(void)
{
	pci_unregister_driver(&chip_driver);
	unregister_chrdev_region(NODE, 1);
	class_unregister(&node_class);
}

module_init(aeros_drm_start);
module_exit(aeros_drm_stop);
MODULE_DESCRIPTION("AerOS graphics for Linux apps");
MODULE_LICENSE("GPL");
MODULE_IMPORT_NS(DMA_BUF);
