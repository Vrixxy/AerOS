#ifndef _LINUX_UACCESS_H
#define _LINUX_UACCESS_H

#include <linux/kernel.h>
/* Kernel-side callers pass plain memory. While AerOS runs an ioctl for a
 * program (aeros_user_calls, lib/drm_bridge.c), "user" pointers are that
 * program's memory and go through AerOS's checked, SMAP-aware copies; a bad
 * pointer fails with the uncopied byte count, as on Linux. */
extern int aeros_user_calls;
unsigned long aeros_user_copy(void *to, const void *from, unsigned long n, int to_user);
static inline unsigned long copy_to_user(void __user *to, const void *from, unsigned long n)
{
	if (aeros_user_calls)
		return aeros_user_copy((void *)to, from, n, 1);
	memcpy((void *)to, from, n);
	return 0;
}
static inline unsigned long copy_from_user(void *to, const void __user *from, unsigned long n)
{
	if (aeros_user_calls)
		return aeros_user_copy(to, (const void *)from, n, 0);
	memcpy(to, (const void *)from, n);
	return 0;
}
static inline unsigned long clear_user(void __user *to, unsigned long n)
{
	static const char zeros[256];
	unsigned long done = 0;

	if (!aeros_user_calls) {
		memset((void *)to, 0, n);
		return 0;
	}
	while (done < n) {
		unsigned long step = n - done < sizeof(zeros) ? n - done : sizeof(zeros);

		if (copy_to_user((char __user *)to + done, zeros, step))
			return n - done;
		done += step;
	}
	return 0;
}
#define get_user(x, ptr) ({ __typeof_unqual__(*(ptr)) __v; int __r = copy_from_user(&__v, (ptr), sizeof(__v)) ? -EFAULT : 0; (x) = __r ? (__typeof__(*(ptr)))0 : __v; __r; })
#define put_user(x, ptr) ({ __typeof_unqual__(*(ptr)) __v = (x); copy_to_user((ptr), &__v, sizeof(__v)) ? -EFAULT : 0; })
#define access_ok(addr, size) 1
#define u64_to_user_ptr(x) ((void __user *)(uintptr_t)(x))
#define user_access_begin(ptr, len) 1
#define user_access_end() do { } while (0)
#define unsafe_put_user(x, ptr, label) do { if (put_user(x, ptr)) goto label; } while (0)
#define unsafe_get_user(x, ptr, label) do { if (get_user(x, ptr)) goto label; } while (0)

#include <linux/slab.h>
#include <linux/err.h>
#include <linux/overflow.h>
static inline void *memdup_user(const void __user *src, size_t len)
{
	void *p = kmalloc(len, GFP_KERNEL);

	if (!p)
		return ERR_PTR(-ENOMEM);
	if (copy_from_user(p, src, len)) {
		kfree(p);
		return ERR_PTR(-EFAULT);
	}
	return p;
}
#define vmemdup_user memdup_user
static inline void *memdup_array_user(const void __user *src, size_t n, size_t size)
{
	size_t bytes;

	if (check_mul_overflow(n, size, &bytes))
		return ERR_PTR(-EOVERFLOW);
	return memdup_user(src, bytes);
}
#define vmemdup_array_user memdup_array_user
#define untagged_addr(addr) (addr)
static inline int kstrtouint_from_user(const char __user *s, size_t count, unsigned int base, unsigned int *res)
{
	char buf[32];
	size_t n = count < sizeof(buf) - 1 ? count : sizeof(buf) - 1;

	if (copy_from_user(buf, s, n))
		return -EFAULT;
	buf[n] = 0;
	return kstrtouint(buf, base, res);
}

#endif
