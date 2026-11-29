// SPDX-License-Identifier: MIT
/* Hands the screen to AerOS once a DRM driver with a display (amdgpu's
 * display core) has bound: an in-kernel DRM client sets every lit
 * connector's mode on one framebuffer, shows a test pattern for a moment so
 * a hardware test can see that the modeset worked, and then gives AerOS the
 * buffer to draw its desktop into. */
#include <linux/kernel.h>
#include <linux/slab.h>
#include <linux/delay.h>
#include <linux/iosys-map.h>
#include <drm/drm_client.h>
#include <drm/drm_device.h>
#include <drm/drm_framebuffer.h>
#include <drm/drm_fourcc.h>
#include <drm/drm_modes.h>
#include <aeros/ops.h>
#include <drm/drm_vblank.h>
#include <drm/drm_crtc.h>
#include <drm/drm_plane.h>
#include <drm/drm_modeset_lock.h>
#include <linux/backlight.h>

bool aeros_display_taken;
void aeros_gpu_scanout(struct drm_gem_object *gem, u32 pitch);
struct backlight_device *aeros_backlight;

/* AerOS's brightness setting, on the first registered panel backlight. */
int aeros_set_backlight(unsigned int percent)
{
	struct backlight_device *bd = aeros_backlight;

	if (!bd || bd->props.max_brightness <= 0)
		return -ENODEV;
	percent = min(percent, 100u);
	bd->props.brightness = DIV_ROUND_UP(bd->props.max_brightness * percent * percent, 10000);
	return backlight_update_status(bd);
}
static struct drm_client_dev client;
static struct drm_client_buffer *buffer;
static struct drm_crtc *scanout_crtc;
static int lit_screens;
static struct drm_client_buffer *cursor;
static bool cursor_shown;
static u32 *cursor_pixels;

/* Writes the saved image into the cursor buffer and counts what reads back. */
static int cursor_write(int *visible, bool *iomem)
{
	struct iosys_map map;
	u32 size = cursor->fb->width;
	int ret, count = 0;

	ret = drm_client_buffer_vmap(cursor, &map);
	if (ret)
		return ret;
	iosys_map_memcpy_to(&map, 0, cursor_pixels, size * size * 4);
	for (u32 i = 0; i < size * size; i++)
		if (iosys_map_rd(&map, i * 4, u32) >> 24)
			count++;
	*visible = count;
	*iomem = map.is_iomem;
	drm_client_buffer_vunmap(cursor);
	return 0;
}

static const struct drm_client_funcs client_funcs = {
	.owner = NULL,
};

/* Waits for the scanned-out CRTC's next vblank (at most 20 ms), so AerOS can
 * copy a frame in from the top while the panel is between refreshes. */
int aeros_display_wait_vblank(void)
{
	struct drm_crtc *crtc = scanout_crtc;
	u64 last;
	long left;

	if (!crtc || drm_crtc_vblank_get(crtc))
		return -ENODEV;
	last = drm_crtc_vblank_count(crtc);
	left = wait_event_timeout(crtc->dev->vblank[drm_crtc_index(crtc)].queue,
				  drm_crtc_vblank_count(crtc) != last, msecs_to_jiffies(20));
	drm_crtc_vblank_put(crtc);
	return left ? 0 : -ETIMEDOUT;
}

/* The pointer on the cursor plane, a size x size premultiplied ARGB image.
 * Only with one screen lit: the plane belongs to a single CRTC. */
int aeros_display_cursor_image(const u32 *argb, u32 size)
{
	struct drm_crtc *crtc = scanout_crtc;
	struct iosys_map map;
	u32 limit;
	int ret;

	if (!crtc || !crtc->cursor || lit_screens != 1)
		return -ENODEV;
	limit = crtc->dev->mode_config.cursor_width ?: 64;
	if (size > limit || size > (crtc->dev->mode_config.cursor_height ?: 64))
		return -E2BIG;
	if (!cursor) {
		cursor = drm_client_framebuffer_create(&client, size, size, DRM_FORMAT_ARGB8888);
		if (IS_ERR(cursor)) {
			ret = PTR_ERR(cursor);
			cursor = NULL;
			pr_err("display: no cursor buffer (%d)\n", ret);
			return ret;
		}
	}
	if (cursor->fb->width != size || cursor->pitch != size * 4) {
		pr_err("display: cursor buffer %ux%u, pitch %u\n", cursor->fb->width, size, cursor->pitch);
		return -EINVAL;
	}
	if (!cursor_pixels)
		cursor_pixels = kmalloc(size * size * 4, GFP_KERNEL);
	if (!cursor_pixels)
		return -ENOMEM;
	memcpy(cursor_pixels, argb, size * size * 4);
	/* Mapped only while writing: showing it moves it into VRAM, so it is
	 * written again once the plane has pinned it there. */
	ret = drm_client_buffer_vmap(cursor, &map);
	if (ret)
		return ret;
	iosys_map_memcpy_to(&map, 0, argb, size * size * 4);
	drm_client_buffer_vunmap(cursor);
	return 0;
}

/* Moves (or shows or hides) the cursor plane. A move of a shown cursor is
 * an async update: no validation, no wait for vblank. */
int aeros_display_cursor_move(int x, int y, int visible)
{
	struct drm_crtc *crtc = scanout_crtc;
	struct drm_plane *plane = crtc ? crtc->cursor : NULL;
	struct drm_modeset_acquire_ctx ctx;
	u32 size;
	int ret;

	if (!plane || !cursor)
		return -ENODEV;
	if (!visible && !cursor_shown)
		return 0;
	size = cursor->fb->width;
	drm_modeset_acquire_init(&ctx, 0);
retry:
	if (visible)
		ret = plane->funcs->update_plane(plane, crtc, cursor->fb, x, y, size, size, 0, 0,
						 size << 16, size << 16, &ctx);
	else
		ret = plane->funcs->disable_plane(plane, &ctx);
	if (ret == -EDEADLK) {
		ret = drm_modeset_backoff(&ctx);
		if (!ret)
			goto retry;
	}
	drm_modeset_drop_locks(&ctx);
	drm_modeset_acquire_fini(&ctx);
	if (ret) {
		pr_err("display: cursor plane %s failed (%d)\n", visible ? "update" : "disable", ret);
		return ret;
	}
	if (visible && !cursor_shown) {
		int lit = -1;
		bool iomem = false;

		ret = cursor_write(&lit, &iomem);
		pr_info("display: hardware cursor on, %ux%u, rewritten %d, %d pixels visible, %s\n",
			size, size, ret, lit, iomem ? "VRAM" : "system memory");
		if (ret || lit <= 0) {
			/* Nothing to see: AerOS draws the pointer itself instead. */
			cursor_shown = true;
			aeros_display_cursor_move(0, 0, 0);
			return -EIO;
		}
		ret = 0;
	}
	cursor_shown = visible;
	return 0;
}

int aeros_display_take_over(struct drm_device *dev)
{
	struct drm_mode_set *modeset;
	struct iosys_map map;
	unsigned int screen_width = 0, screen_height = 0;
	u32 width = 0, height = 0;
	int lit = 0;
	int ret;

	aeros->screen_size(&screen_width, &screen_height);
	ret = drm_client_init(dev, &client, "aeros", &client_funcs);
	if (ret) {
		pr_err("display: no DRM client (%d)\n", ret);
		return ret;
	}
	ret = drm_client_modeset_probe(&client, 0, 0);
	if (ret) {
		pr_err("display: probing connectors failed (%d)\n", ret);
		goto release;
	}
	mutex_lock(&client.modeset_mutex);
	drm_client_for_each_modeset(modeset, &client) {
		if (!modeset->mode || !modeset->num_connectors)
			continue;
		pr_info("display: %s: %dx%d@%d on %s\n", modeset->connectors[0]->name,
			modeset->mode->hdisplay, modeset->mode->vdisplay, drm_mode_vrefresh(modeset->mode),
			modeset->crtc->name);
		width = max_t(u32, width, modeset->mode->hdisplay);
		height = max_t(u32, height, modeset->mode->vdisplay);
		if (!lit)
			scanout_crtc = modeset->crtc;
		lit++;
	}
	mutex_unlock(&client.modeset_mutex);
	lit_screens = lit;
	if (!lit) {
		pr_err("display: no connector has a mode\n");
		ret = -ENODEV;
		goto release;
	}
	/* At least as big as the firmware's screen, which AerOS keeps drawing. */
	width = max_t(u32, width, screen_width);
	height = max_t(u32, height, screen_height);
	buffer = drm_client_framebuffer_create(&client, width, height, DRM_FORMAT_XRGB8888);
	if (IS_ERR(buffer)) {
		ret = PTR_ERR(buffer);
		buffer = NULL;
		pr_err("display: no %ux%u framebuffer (%d)\n", width, height, ret);
		goto release;
	}
	ret = drm_client_buffer_vmap(buffer, &map);
	if (ret) {
		pr_err("display: framebuffer can't be mapped (%d)\n", ret);
		goto free_buffer;
	}
	mutex_lock(&client.modeset_mutex);
	drm_client_for_each_modeset(modeset, &client) {
		if (modeset->mode)
			modeset->fb = buffer->fb;
	}
	mutex_unlock(&client.modeset_mutex);
	/* AerOS copies the firmware screen in first, so the switch is invisible. */
	ret = aeros->display(map.is_iomem ? (void *)map.vaddr_iomem : map.vaddr, width, height, buffer->pitch);
	if (ret) {
		pr_err("display: AerOS refused the framebuffer (%d)\n", ret);
		goto unmap;
	}
	ret = drm_client_modeset_commit(&client);
	if (ret) {
		pr_err("display: modeset failed (%d)\n", ret);
		aeros->display(NULL, 0, 0, 0);
		goto unmap;
	}
	pr_info("display: %d screen(s), %ux%u, pitch %u\n", lit, width, height, buffer->pitch);
	aeros_gpu_scanout(buffer->gem, buffer->pitch);
	aeros_display_taken = 1;
	pr_info("display: handed to AerOS (%d)\n", ret);
	drm_client_register(&client);
	return 0;

unmap:
	drm_client_buffer_vunmap(buffer);
free_buffer:
	drm_client_framebuffer_delete(buffer);
	buffer = NULL;
release:
	drm_client_release(&client);
	return ret;
}
