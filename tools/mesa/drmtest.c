/* Checks AerOS's /dev/dri bridge from a program: the node listing, stat's
 * device number, the /sys files libdrm reads, DRM_IOCTL_VERSION through
 * the Linux driver, and that a bad pointer gives EFAULT instead of a crash.
 *
 *     zig cc -target x86_64-linux-musl -static -fPIE -pie -O2 drmtest.c -o drmtest
 */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

struct drm_version {
	int version_major, version_minor, version_patchlevel;
	size_t name_len;
	char *name;
	size_t date_len;
	char *date;
	size_t desc_len;
	char *desc;
};
#define DRM_IOCTL_VERSION _IOWR('d', 0x00, struct drm_version)

static void show(const char *path)
{
	char text[256];
	int fd = open(path, O_RDONLY);
	ssize_t n = fd >= 0 ? read(fd, text, sizeof(text) - 1) : -1;

	if (fd >= 0)
		close(fd);
	text[n > 0 ? n : 0] = 0;
	printf("drmtest: %s: %s%s", path, n >= 0 ? text : strerror(errno), n > 0 && text[n - 1] == '\n' ? "" : "\n");
}

int main(int argc, char **argv)
{
	char path[128], link[128];
	int failures = 0, nodes = 0;
	DIR *dir;
	struct dirent *entry;

	/* drmtest <file>: report into a file, unbuffered, so a hang still leaves the lines before it. */
	if (argc > 1 && !freopen(argv[1], "w", stdout))
		return 2;
	setvbuf(stdout, NULL, _IONBF, 0);
	printf("drmtest: start\n");
	dir = opendir("/dev/dri");
	if (!dir) {
		printf("drmtest: no /dev/dri (%s)\n", strerror(errno));
		return 1;
	}
	while ((entry = readdir(dir))) {
		struct stat st;
		struct drm_version version;
		char name[64] = "", desc[128] = "";
		int fd;

		if (entry->d_name[0] == '.')
			continue;
		nodes++;
		snprintf(path, sizeof(path), "/dev/dri/%s", entry->d_name);
		if (stat(path, &st)) {
			printf("drmtest: stat %s: %s\n", path, strerror(errno));
			failures++;
			continue;
		}
		printf("drmtest: %s char=%d rdev=%u:%u\n", path, S_ISCHR(st.st_mode), major(st.st_rdev), minor(st.st_rdev));
		snprintf(path, sizeof(path), "/sys/dev/char/%u:%u/device/drm", major(st.st_rdev), minor(st.st_rdev));
		printf("drmtest: %s %s\n", path, access(path, F_OK) ? "missing" : "present");
		snprintf(path, sizeof(path), "/sys/dev/char/%u:%u/device/subsystem", major(st.st_rdev), minor(st.st_rdev));
		ssize_t length = readlink(path, link, sizeof(link) - 1);
		link[length > 0 ? length : 0] = 0;
		printf("drmtest: %s -> %s\n", path, length > 0 ? link : "(none)");
		snprintf(path, sizeof(path), "/sys/dev/char/%u:%u/device/uevent", major(st.st_rdev), minor(st.st_rdev));
		show(path);
		snprintf(path, sizeof(path), "/sys/dev/char/%u:%u/device/vendor", major(st.st_rdev), minor(st.st_rdev));
		show(path);
		snprintf(path, sizeof(path), "/dev/dri/%s", entry->d_name);
		fd = open(path, O_RDWR | O_CLOEXEC);
		if (fd < 0) {
			printf("drmtest: open %s: %s\n", path, strerror(errno));
			failures++;
			continue;
		}
		memset(&version, 0, sizeof(version));
		version.name = name;
		version.name_len = sizeof(name) - 1;
		version.desc = desc;
		version.desc_len = sizeof(desc) - 1;
		if (ioctl(fd, DRM_IOCTL_VERSION, &version)) {
			printf("drmtest: DRM_IOCTL_VERSION: %s\n", strerror(errno));
			failures++;
		} else {
			printf("drmtest: driver %s %d.%d.%d (%s)\n", name, version.version_major, version.version_minor,
			       version.version_patchlevel, desc);
		}
		errno = 0;
		if (ioctl(fd, DRM_IOCTL_VERSION, (void *)16) == 0 || errno != EFAULT) {
			printf("drmtest: bad pointer gave %s, wanted EFAULT\n", strerror(errno));
			failures++;
		} else {
			printf("drmtest: bad pointer -> EFAULT\n");
		}
		version.name = (char *)16;
		version.name_len = 8;
		errno = 0;
		if (ioctl(fd, DRM_IOCTL_VERSION, &version) == 0 || errno != EFAULT) {
			printf("drmtest: bad nested pointer gave %s, wanted EFAULT\n", strerror(errno));
			failures++;
		} else {
			printf("drmtest: bad nested pointer -> EFAULT\n");
		}
		close(fd);
	}
	closedir(dir);
	printf("drmtest: %d node(s), %d failure(s)\n", nodes, failures);
	return failures ? 1 : 0;
}
