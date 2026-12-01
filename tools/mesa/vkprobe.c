/* First Mesa test for AerOS: Mesa's Radeon Vulkan driver (RADV) linked
 * straight into one static program (AerOS runs static Linux programs
 * natively; ones that load shared libraries go to the Debian guest, which
 * has no GPU). Lists the Vulkan devices RADV finds.
 *
 *     tools/mesa/build-vkprobe.sh   (in WSL Debian, after the Mesa build)
 */
#include <stdio.h>
#include <vulkan/vulkan.h>

PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance instance, const char *name);

int main(void)
{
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
