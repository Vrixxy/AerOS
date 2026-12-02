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
#include <aeros/ops.h>

int aeros_user_calls;

extern struct xarray drm_minors_xa;
struct drm_minor *drm_minor_acquire(struct xarray *minors_xa, unsigned int minor_id);
void drm_minor_release(struct drm_minor *minor);

#define BRIDGE_FILES 64
static struct file *bridge_files[BRIDGE_FILES];

unsigned long aeros_user_copy(void *to, const void *from, unsigned long n, int to_user)
{
	if (!n)
		return 0;
	return aeros->user_copy(to, from, n, to_user) ? n : 0;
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
