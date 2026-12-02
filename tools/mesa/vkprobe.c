/* First Mesa test for AerOS: Mesa's Radeon Vulkan driver (RADV) linked
 * straight into one static program (AerOS runs static Linux programs
 * natively; ones that load shared libraries go to the Debian guest, which
 * has no GPU). Lists the Vulkan devices RADV finds.
 *
 *     tools/mesa/build-vkprobe.sh   (in WSL Debian, after the Mesa build)
 */
#define _GNU_SOURCE
#ifdef __GLIBC__
#include <execinfo.h>
#endif
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <ucontext.h>
#include <unistd.h>
#include <vulkan/vulkan.h>

PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance instance, const char *name);
extern const char __ehdr_start;

/* A crash prints where it happened as offsets into this file, for
 * `addr2line -f -e vkprobe <offset>...` (no debugger needed). */
static void crashed(int signal, siginfo_t *info, void *context)
{
	unsigned long base = (unsigned long)&__ehdr_start;
	unsigned long rip = ((ucontext_t *)context)->uc_mcontext.gregs[REG_RIP];
	void *frames[32];
#ifdef __GLIBC__
	int count = backtrace(frames, 32);
#else
	int count = 0;
#endif

	fprintf(stderr, "vkprobe: signal %d at %#lx (address %p), offsets:", signal, rip - base, info->si_addr);
	for (int i = 0; i < count; i++)
		fprintf(stderr, " %#lx", (unsigned long)frames[i] - base);
	fprintf(stderr, "\n");
	_exit(128 + signal);
}

/* Before Mesa's own constructors, so a crash in them is reported too. */
__attribute__((constructor(101))) static void watch_crashes(void)
{
	struct sigaction action = { .sa_sigaction = crashed, .sa_flags = SA_SIGINFO };

	sigaction(SIGSEGV, &action, NULL);
	sigaction(SIGBUS, &action, NULL);
	sigaction(SIGILL, &action, NULL);
	write(2, "vkprobe: constructors\n", 22);
}

int main(void)
{
	setvbuf(stdout, NULL, _IONBF, 0);
	printf("vkprobe: start\n");
	PFN_vkCreateInstance create = (PFN_vkCreateInstance)vk_icdGetInstanceProcAddr(NULL, "vkCreateInstance");
	VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "vkprobe",
				  .apiVersion = VK_API_VERSION_1_3 };
	VkInstanceCreateInfo info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
	VkInstance instance;
	VkResult r;

	if (!create) {
		printf("vkprobe: RADV has no vkCreateInstance\n");
		return 1;
	}
	r = create(&info, NULL, &instance);
	printf("vkprobe: vkCreateInstance %d\n", r);
	if (r != VK_SUCCESS)
		return 1;
	PFN_vkEnumeratePhysicalDevices enumerate =
		(PFN_vkEnumeratePhysicalDevices)vk_icdGetInstanceProcAddr(instance, "vkEnumeratePhysicalDevices");
	PFN_vkGetPhysicalDeviceProperties properties =
		(PFN_vkGetPhysicalDeviceProperties)vk_icdGetInstanceProcAddr(instance, "vkGetPhysicalDeviceProperties");
	VkPhysicalDevice devices[4];
	uint32_t count = 4;

	r = enumerate(instance, &count, devices);
	printf("vkprobe: %u device(s) (%d)\n", count, r);
	for (uint32_t i = 0; i < count; i++) {
		VkPhysicalDeviceProperties p;

		properties(devices[i], &p);
		printf("vkprobe: %s, Vulkan %u.%u\n", p.deviceName, VK_VERSION_MAJOR(p.apiVersion),
		       VK_VERSION_MINOR(p.apiVersion));
	}
	return 0;
}
