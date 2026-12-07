/* The optical glass on the GPU: the same integer maths as aerui.rs's
 * optical_glass (box blur passes, then bend, dispersion, grade, tint and
 * light per pixel), so both paths draw the same pixels. One thread per
 * pixel; pixels are 0x00RRGGBB, results carry coverage in the top byte.
 * Built by tools/gpu-kernels.py; the argument block is aeros_glass_args in
 * aeros_gpu.c and GlassArgs in aerui.rs. */
typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
typedef long long i64;

struct glass_args {
	u32 *in;
	u32 *out;
	i32 width, height, radius;
	i32 left, top;
	i32 ax, ay, aw, ah;
	i32 sx, sy, sw, sh;
	i32 r0, r1, r2, r3;
	i32 splay, bend, spread, gain, lift, rim, shade, light_x, light_y, intensity;
	i32 tint_r, tint_g, tint_b, tint_a, saturation, brightness, noise_alpha;
	u32 seed;
	i32 crystal_r, crystal_g, crystal_b, crystal_a;
	i32 pointer_x, pointer_y, pointer_amount, swell_reach, glow_reach;
	u32 *frame;
	i32 frame_stride;
};

struct present_args {
	const u32 *in;
	u32 *out;
	u32 in_stride, out_stride, width, height;
};

static inline u32 thread_id(void)
{
	return __builtin_amdgcn_workgroup_id_x() * 64 + __builtin_amdgcn_workitem_id_x();
}

static inline i32 min_i(i32 a, i32 b) { return a < b ? a : b; }
static inline i32 max_i(i32 a, i32 b) { return a > b ? a : b; }
static inline i32 clamp_i(i32 v, i32 lo, i32 hi) { return v < lo ? lo : v > hi ? hi : v; }

/* Box blur as a sliding window: each thread walks BLUR_SPAN pixels of one
 * column (vblur), so a pixel costs a few loads whatever the radius. Same sums
 * and divisions as the CPU's horizontal_blur/vertical_blur. */
#define BLUR_SPAN 64

/* hblur: one 64-thread group per HBLUR_TILE pixels of a row. The row piece is
 * read into LDS side by side (a thread per pixel, so reads coalesce), then
 * each thread slides over HBLUR_RUN pixels of it; walking the row directly
 * put every thread on its own cache line and was 12x slower than vblur. */
#define HBLUR_RUN 8
#define HBLUR_TILE (64 * HBLUR_RUN)
#define HBLUR_MAX_RADIUS 64
#define HBLUR_SPAN (HBLUR_TILE + 2 * HBLUR_MAX_RADIUS)
#define HBLUR_SLOT(t) ((t) + ((t) >> 3))

static __attribute__((address_space(3), loader_uninitialized)) u32 hblur_row[HBLUR_SLOT(HBLUR_SPAN)];

__attribute__((amdgpu_kernel)) void hblur(const struct glass_args a)
{
	u32 tiles = (u32)(a.width + HBLUR_TILE - 1) / HBLUR_TILE;
	u32 group = __builtin_amdgcn_workgroup_id_x(), lane = __builtin_amdgcn_workitem_id_x();
	i32 y = group / tiles, base = (i32)(group % tiles) * HBLUR_TILE - a.radius;
	const u32 *row = a.in + y * a.width;
	u32 piece[HBLUR_SPAN / 64];

	/* Pixels past the row's ends are loaded clamped and never read. */
#pragma unroll
	for (i32 m = 0; m < HBLUR_SPAN / 64; m++)
		piece[m] = row[clamp_i(base + (i32)lane + 64 * m, 0, a.width - 1)];
#pragma unroll
	for (i32 m = 0; m < HBLUR_SPAN / 64; m++)
		hblur_row[HBLUR_SLOT((i32)lane + 64 * m)] = piece[m];
	__builtin_amdgcn_fence(__ATOMIC_RELEASE, "workgroup");
	__builtin_amdgcn_s_barrier();
	__builtin_amdgcn_fence(__ATOMIC_ACQUIRE, "workgroup");

	i32 from = base + a.radius + (i32)lane * HBLUR_RUN, to = min_i(from + HBLUR_RUN, a.width);
	if (y >= a.height || from >= to)
		return;
	u32 *out = a.out + y * a.width;
	i32 start = max_i(from - a.radius, 0), end = min_i(from + a.radius, a.width - 1);
	u32 r = 0, g = 0, b = 0;
	for (i32 k = start; k <= end; k++) {
		u32 p = hblur_row[HBLUR_SLOT(k - base)];
		r += p >> 16 & 255;
		g += p >> 8 & 255;
		b += p & 255;
	}
	for (i32 x = from; x < to; x++) {
		u32 n = end - start + 1;
		out[x] = (r / n) << 16 | (g / n) << 8 | (b / n);
		if (x + 1 == to)
			break;
		if (x + 1 - a.radius > start) {
			i32 t = start++ - base;
			u32 p = hblur_row[HBLUR_SLOT(t)];
			r -= p >> 16 & 255;
			g -= p >> 8 & 255;
			b -= p & 255;
		}
		if (x + 1 + a.radius <= a.width - 1) {
			i32 t = ++end - base;
			u32 p = hblur_row[HBLUR_SLOT(t)];
			r += p >> 16 & 255;
			g += p >> 8 & 255;
			b += p & 255;
		}
	}
}

__attribute__((amdgpu_kernel)) void vblur(const struct glass_args a)
{
	u32 spans = (u32)(a.height + BLUR_SPAN - 1) / BLUR_SPAN;
	u32 i = thread_id();
	if (i >= spans * (u32)a.width)
		return;
	i32 x = i % a.width, from = (i32)(i / a.width) * BLUR_SPAN, to = min_i(from + BLUR_SPAN, a.height);
	i32 start = max_i(from - a.radius, 0), end = min_i(from + a.radius, a.height - 1);
	u32 r = 0, g = 0, b = 0;
	for (i32 k = start; k <= end; k++) {
		u32 p = a.in[k * a.width + x];
		r += p >> 16 & 255;
		g += p >> 8 & 255;
		b += p & 255;
	}
	for (i32 y = from; y < to; y++) {
		u32 n = end - start + 1;
		a.out[y * a.width + x] = (r / n) << 16 | (g / n) << 8 | (b / n);
		if (y + 1 - a.radius > start) {
			u32 p = a.in[start++ * a.width + x];
			r -= p >> 16 & 255;
			g -= p >> 8 & 255;
			b -= p & 255;
		}
		if (y + 1 + a.radius <= a.height - 1) {
			u32 p = a.in[++end * a.width + x];
			r += p >> 16 & 255;
			g += p >> 8 & 255;
			b += p & 255;
		}
	}
}

static inline i32 channel(u32 p, i32 c)
{
	return c == 0 ? (i32)(p >> 16 & 255) : c == 1 ? (i32)(p >> 8 & 255) : (i32)(p & 255);
}

static i32 bilinear(const u32 *in, i32 width, i32 height, i32 x, i32 y, i32 c)
{
	x = clamp_i(x, 0, (width - 1) * 16);
	y = clamp_i(y, 0, (height - 1) * 16);
	i32 x0 = x >> 4, y0 = y >> 4, fx = x & 15, fy = y & 15;
	i32 x1 = min_i(x0 + 1, width - 1), y1 = min_i(y0 + 1, height - 1);
	i32 top = channel(in[y0 * width + x0], c) * (16 - fx) + channel(in[y0 * width + x1], c) * fx;
	i32 bottom = channel(in[y1 * width + x0], c) * (16 - fx) + channel(in[y1 * width + x1], c) * fx;
	return (top * (16 - fy) + bottom * fy + 128) / 256;
}

static u32 noise(i32 x, i32 y, u32 seed)
{
	u32 v = seed ^ (u32)x * 0x9e3779b9u ^ (u32)y * 0x85ebca6bu;
	v ^= v >> 16;
	v *= 0x7feb352du;
	v ^= v >> 15;
	v *= 0x846ca68bu;
	return (v ^ v >> 16) & 255;
}

static i64 isqrt(i64 v)
{
	if (v <= 0)
		return 0;
	i64 s = (i64)__builtin_sqrtf((float)v);
	while (s * s > v)
		s--;
	while ((s + 1) * (s + 1) <= v)
		s++;
	return s;
}

/* (1 - d²/r²)² x 1024, soft_falloff in aerui.rs */
static i64 soft_falloff(i64 distance2, i64 reach2)
{
	/* past the reach it is 0 anyway: skips a 64-bit division per pixel */
	if (distance2 >= reach2)
		return 0;
	i64 near = 1024 - distance2 * 1024 / (reach2 > 0 ? reach2 : 1);
	if (near < 0)
		near = 0;
	return near * near / 1024;
}

__attribute__((amdgpu_kernel)) void glass(const struct glass_args a)
{
	u32 i = thread_id();
	if (i >= (u32)(a.aw * a.ah))
		return;
	i32 x = a.ax + (i32)(i % a.aw), y = a.ay + (i32)(i / a.aw);
	i32 px = x * 16 + 8 - (a.sx * 16 + a.sw * 8);
	i32 py = y * 16 + 8 - (a.sy * 16 + a.sh * 8);
	i32 radius = (px < 0 ? (py < 0 ? a.r0 : a.r3) : (py < 0 ? a.r1 : a.r2)) * 16;
	i32 qx = (px < 0 ? -px : px) - (a.sw * 8 - radius);
	i32 qy = (py < 0 ? -py : py) - (a.sh * 8 - radius);
	i64 ox = max_i(qx, 0), oy = max_i(qy, 0);
	i32 outside = (i32)isqrt(ox * ox + oy * oy);
	i32 distance = -(outside + min_i(max_i(qx, qy), 0) - radius);
	i32 nx, ny;
	if (qx > 0 && qy > 0 && outside > 0) {
		nx = qx * 256 / outside;
		ny = qy * 256 / outside;
	} else if (qx > qy) {
		nx = 256;
		ny = 0;
	} else {
		nx = 0;
		ny = 256;
	}
	if (px < 0)
		nx = -nx;
	if (py < 0)
		ny = -ny;
	if (distance <= -8) {
		if (!a.frame)
			a.out[i] = 0;
		return;
	}
	i32 coverage = clamp_i((distance + 8) * 255 / 16, 0, 255);
	i32 lx = x - a.left, ly = y - a.top;
	/* under the pointer the glass swells like a soft magnifier */
	i32 swell_x = 0, swell_y = 0, glow = 0;
	if (a.pointer_amount > 0) {
		i64 dx = x - a.pointer_x, dy = y - a.pointer_y;
		i64 d2 = dx * dx + dy * dy;
		i64 k = soft_falloff(d2, (i64)a.swell_reach * a.swell_reach * 2) * a.pointer_amount / 1000;
		glow = (i32)(soft_falloff(d2, (i64)a.glow_reach * a.glow_reach * 2) * a.pointer_amount / 1000);
		swell_x = (i32)(-dx * k * 16 * 13 / 100 / 1024);
		swell_y = (i32)(-dy * k * 16 * 13 / 100 / 1024);
	}
	int flat = distance >= a.splay || a.bend == 0;
	i32 rgb[3];
	if (flat && swell_x == 0 && swell_y == 0) {
		u32 p = a.in[ly * a.width + lx];
		rgb[0] = p >> 16 & 255;
		rgb[1] = p >> 8 & 255;
		rgb[2] = p & 255;
	} else {
		i32 shift = 0;
		if (!flat) {
			i32 t = clamp_i((a.splay - distance) * 256 / a.splay, 0, 256);
			shift = a.bend * (256 - (i32)isqrt(65536 - t * t)) / 256;
		}
		i32 percent[3] = { 100 + a.spread, 100, 100 - a.spread };
		for (i32 c = 0; c < 3; c++) {
			i32 s = shift * percent[c] / 100;
			rgb[c] = bilinear(a.in, a.width, a.height, lx * 16 + nx * s / 256 + swell_x,
					  ly * 16 + ny * s / 256 + swell_y, c);
		}
	}
	for (i32 c = 0; c < 3; c++) {
		i32 v = rgb[c] * a.gain / 256;
		v += (255 - v) * a.lift / 255;
		rgb[c] = clamp_i(v, 0, 255);
	}
	i32 luma = (rgb[0] * 54 + rgb[1] * 183 + rgb[2] * 19) / 256;
	i32 tint[3] = { a.tint_r, a.tint_g, a.tint_b };
	i32 crystal[3] = { a.crystal_r, a.crystal_g, a.crystal_b };
	i32 grain = (i32)noise(x, y, a.seed) - 128;
	i32 facing = (nx * a.light_x + ny * a.light_y) / 256;
	/* specular rim facing the light, a weaker one opposite, a faint edge glow
	 * (shade is the glow's width); BACK_RIM and EDGE_GLOW in aerui.rs */
	i32 highlight = 0;
	if (distance < a.rim)
		highlight = a.intensity * facing / 256 * facing / 256 * (facing > 0 ? 256 : 205) / 256 * (a.rim - distance) / a.rim * 255 / 100;
	if (distance < a.shade) {
		i32 inside = (a.shade - distance) * 256 / a.shade;
		highlight += 13 * inside / 256 * inside / 256;
	}
	i32 out[3];
	for (i32 c = 0; c < 3; c++) {
		i32 v = luma + (rgb[c] - luma) * a.saturation / 100;
		v = v * a.brightness / 100;
		v = (v * (255 - a.tint_a) + tint[c] * a.tint_a) / 255;
		v += grain * a.noise_alpha / 255;
		out[c] = clamp_i(v, 0, 255);
	}
	if (glow > 0) {
		/* light poured into the glass: brighter, richer colour */
		i32 lit = (out[0] * 54 + out[1] * 183 + out[2] * 19) / 256;
		for (i32 c = 0; c < 3; c++) {
			out[c] = lit + (out[c] - lit) * (1024 + 287 * glow / 1024) / 1024;
			out[c] = out[c] * (1024 + 389 * glow / 1024) / 1024;
		}
		if (distance < a.rim * 2) {
			i32 near = (a.rim * 2 - distance) * 256 / (a.rim * 2);
			highlight += 192 * glow / 1024 * near / 256 * near / 256;
		}
	}
	highlight = min_i(highlight, 255);
	u32 result = (u32)coverage << 24;
	for (i32 c = 0; c < 3; c++) {
		i32 v = (out[c] * (255 - a.crystal_a) + crystal[c] * a.crystal_a) / 255;
		v = clamp_i(v, 0, 255);
		v += (255 - v) * highlight / 256;
		result |= (u32)clamp_i(v, 0, 255) << (16 - 8 * c);
	}
	if (a.frame) {
		/* in place: blend into the frame by coverage */
		u32 *pixel = &a.frame[y * a.frame_stride + x];
		if (coverage == 255) {
			*pixel = result & 0xffffff;
		} else if (coverage > 0) {
			u32 below = *pixel, mixed = 0;
			for (i32 shift = 0; shift < 24; shift += 8) {
				u32 old = below >> shift & 255, now = result >> shift & 255;
				mixed |= ((old * (255 - coverage) + now * coverage) / 255) << shift;
			}
			*pixel = mixed;
		}
		return;
	}
	a.out[i] = result;
}

/* The background under a glass panel, straight from the frame. */
__attribute__((amdgpu_kernel)) void capture(const struct glass_args a)
{
	u32 i = thread_id();
	if (i >= (u32)(a.width * a.height))
		return;
	i32 x = i % a.width, y = i / a.width;
	a.out[i] = a.frame[(a.top + y) * a.frame_stride + a.left + x] & 0xffffff;
}

/* A finished frame to the scanout buffer, four pixels per thread. */
__attribute__((amdgpu_kernel)) void present(const struct present_args a)
{
	u32 i = thread_id() * 4;
	if (i >= a.width * a.height)
		return;
	u32 y = i / a.width, x = i % a.width;
	for (u32 n = 0; n < 4 && x + n < a.width; n++)
		a.out[y * a.out_stride + x + n] = a.in[y * a.in_stride + x + n];
}
