// SPDX-License-Identifier: MIT
/* picture-speed: how long whole pictures take to the X server: through the
 * connection as Linux makes it, through one with little room, and as shared
 * memory. */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ipc.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <time.h>

static double now(void)
{
	struct timespec time;

	clock_gettime(CLOCK_MONOTONIC, &time);
	return time.tv_sec * 1e3 + time.tv_nsec / 1e6;
}

/* Milliseconds a picture takes until the server has it. */
static double pictures(Display *display, Window window, GC gc, XImage *image, const char *fresh, int shared)
{
	double start = now(), passed;
	int count = 0;

	do {
		if (shared) {
			memcpy(image->data, fresh, (size_t)image->bytes_per_line * image->height);
			XShmPutImage(display, window, gc, image, 0, 0, 0, 0, image->width, image->height, False);
		} else {
			XPutImage(display, window, gc, image, 0, 0, 0, 0, image->width, image->height);
		}
		XSync(display, False);
		count++;
		passed = now() - start;
	} while (passed < 600);
	return passed / count;
}

static void one_size(int width, int height)
{
	Display *display = XOpenDisplay(NULL);
	size_t size = (size_t)width * height * 4;
	XShmSegmentInfo segment = { 0 };
	int screen, small = 106496;
	double usual, narrow, shared;
	XImage *image, *own;
	Window window;
	char *data;
	GC gc;

	if (!display)
		return;
	screen = DefaultScreen(display);
	window = XCreateSimpleWindow(display, RootWindow(display, screen), 0, 0, width, height, 0, 0, 0);
	XMapRaised(display, window);
	gc = XCreateGC(display, window, 0, NULL);
	data = malloc(size);
	memset(data, 90, size);
	own = XCreateImage(display, DefaultVisual(display, screen), DefaultDepth(display, screen), ZPixmap, 0, data, width,
			   height, 32, 0);
	usual = pictures(display, window, gc, own, NULL, 0);
	image = XShmCreateImage(display, DefaultVisual(display, screen), DefaultDepth(display, screen), ZPixmap, NULL,
				&segment, width, height);
	segment.shmid = shmget(IPC_PRIVATE, size, IPC_CREAT | 0600);
	segment.shmaddr = image->data = shmat(segment.shmid, NULL, 0);
	shmctl(segment.shmid, IPC_RMID, NULL);
	if (segment.shmaddr == (char *)-1)
		return;
	XShmAttach(display, &segment);
	XSync(display, False);
	shared = pictures(display, window, gc, image, data, 1);
	/* Linux doubles this: its own usual size. */
	setsockopt(ConnectionNumber(display), SOL_SOCKET, SO_SNDBUF, &small, sizeof(small));
	narrow = pictures(display, window, gc, own, NULL, 0);
	printf("%dx%d: usual %.2f little-room %.2f shared %.2f ms\n", width, height, usual, narrow, shared);
	fflush(stdout);
	XCloseDisplay(display);
}

int main(void)
{
	one_size(500, 500);
	one_size(2400, 1400);
	return 0;
}
