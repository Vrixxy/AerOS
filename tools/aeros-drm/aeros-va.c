/* radeonsi_drv_video.so for AerOS's Linux. OpenGL goes through zink there
 * (MESA_LOADER_DRIVER_OVERRIDE, see aeros-run), but video needs AMD's own
 * driver: this starts it, from the same Mesa library, without that setting. */
#include <dlfcn.h>
#include <glob.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define SETTING "MESA_LOADER_DRIVER_OVERRIDE"
#define FAILED 0x7fffffff

static void *mesa(void)
{
	void *library = dlopen(GALLIUM, RTLD_NOW | RTLD_GLOBAL);
	glob_t found;

	/* Mesa was updated: its name has the version in it. */
	if (!library && !glob("/usr/lib/x86_64-linux-gnu/libgallium-*.so", 0, NULL, &found)) {
		library = dlopen(found.gl_pathv[found.gl_pathc - 1], RTLD_NOW | RTLD_GLOBAL);
		globfree(&found);
	}
	return library;
}

__attribute__((visibility("default"))) int __vaDriverInit_1_22(void *context)
{
	void *library = mesa();
	int (*start)(void *) = NULL;
	char name[32], *setting = getenv(SETTING);
	int minor, result;

	for (minor = 40; library && !start && minor >= 0; minor--) {
		snprintf(name, sizeof(name), "__vaDriverInit_1_%d", minor);
		start = (int (*)(void *))dlsym(library, name);
		if (start == __vaDriverInit_1_22)
			start = NULL;
	}
	if (!start)
		return FAILED;
	setting = setting ? strdup(setting) : NULL;
	unsetenv(SETTING);
	result = start(context);
	if (setting)
		setenv(SETTING, setting, 1);
	free(setting);
	return result;
}
