/* 3D meshes on the GPU: `transform` projects each triangle and lights it
 * (one thread per triangle), `raster` finds the nearest triangle under each
 * pixel (one thread per pixel). Brute force per pixel, so no depth buffer is
 * needed; fine for the small models AerOS draws. Built by
 * tools/gpu-kernels.py; the argument block is aeros_mesh_args in aeros_gpu.c. */
typedef unsigned int u32;
typedef int i32;

struct mesh_args {
	const float *vertices;
	const u32 *indices;
	float *tris;
	u32 *target;
	u32 triangles, width, height, stride;
	u32 color, background;
	float mvp[16];
	float normal[9];
	float light[3];
};

#define TRI_FLOATS 12

static inline u32 thread_id(void)
{
	return __builtin_amdgcn_workgroup_id_x() * 64 + __builtin_amdgcn_workitem_id_x();
}

static inline float as_float(u32 v) { return __builtin_bit_cast(float, v); }
static inline u32 as_bits(float v) { return __builtin_bit_cast(u32, v); }

__attribute__((amdgpu_kernel)) void transform(const struct mesh_args a)
{
	u32 t = thread_id();
	if (t >= a.triangles)
		return;
	float *out = a.tris + t * TRI_FLOATS;
	float model[3][3], screen[3][3];
	int visible = 1;
	for (int k = 0; k < 3; k++) {
		const float *v = a.vertices + a.indices[t * 3 + k] * 3;
		float clip[4];
		for (int r = 0; r < 4; r++)
			clip[r] = a.mvp[r * 4] * v[0] + a.mvp[r * 4 + 1] * v[1] + a.mvp[r * 4 + 2] * v[2] + a.mvp[r * 4 + 3];
		if (clip[3] < 1e-4f)
			visible = 0;
		float w = clip[3] < 1e-4f ? 1e-4f : clip[3];
		screen[k][0] = (clip[0] / w * 0.5f + 0.5f) * (float)a.width;
		screen[k][1] = (0.5f - clip[1] / w * 0.5f) * (float)a.height;
		screen[k][2] = clip[2] / w;
		for (int c = 0; c < 3; c++)
			model[k][c] = v[c];
	}
	float e1[3], e2[3], n[3], world[3];
	for (int c = 0; c < 3; c++) {
		e1[c] = model[1][c] - model[0][c];
		e2[c] = model[2][c] - model[0][c];
	}
	n[0] = e1[1] * e2[2] - e1[2] * e2[1];
	n[1] = e1[2] * e2[0] - e1[0] * e2[2];
	n[2] = e1[0] * e2[1] - e1[1] * e2[0];
	for (int r = 0; r < 3; r++)
		world[r] = a.normal[r * 3] * n[0] + a.normal[r * 3 + 1] * n[1] + a.normal[r * 3 + 2] * n[2];
	float length = __builtin_sqrtf(world[0] * world[0] + world[1] * world[1] + world[2] * world[2]);
	float facing = length > 0.0f ? (world[0] * a.light[0] + world[1] * a.light[1] + world[2] * a.light[2]) / length : 0.0f;
	float shade = 0.25f + 0.75f * (facing > 0.0f ? facing : 0.0f);
	u32 color = 0;
	for (int s = 0; s < 24; s += 8) {
		float c = (float)(a.color >> s & 255) * shade + 0.5f;
		color |= (u32)(c > 255.0f ? 255.0f : c) << s;
	}
	float area = (screen[1][0] - screen[0][0]) * (screen[2][1] - screen[0][1]) -
		     (screen[2][0] - screen[0][0]) * (screen[1][1] - screen[0][1]);
	for (int k = 0; k < 3; k++)
		for (int c = 0; c < 3; c++)
			out[k * 3 + c] = screen[k][c];
	out[9] = area != 0.0f ? 1.0f / area : 0.0f;
	out[10] = as_float(color);
	out[11] = as_float(visible && area != 0.0f);
}

__attribute__((amdgpu_kernel)) void raster(const struct mesh_args a)
{
	u32 i = thread_id();
	if (i >= a.width * a.height)
		return;
	u32 x = i % a.width, y = i / a.width;
	float px = (float)x + 0.5f, py = (float)y + 0.5f;
	float nearest = 2.0f;
	u32 color = a.background;
	for (u32 t = 0; t < a.triangles; t++) {
		const float *tri = a.tris + t * TRI_FLOATS;
		if (!as_bits(tri[11]))
			continue;
		float inv = tri[9];
		float w0 = ((tri[3] - px) * (tri[7] - py) - (tri[6] - px) * (tri[4] - py)) * inv;
		float w1 = ((tri[6] - px) * (tri[1] - py) - (tri[0] - px) * (tri[7] - py)) * inv;
		float w2 = 1.0f - w0 - w1;
		if (w0 < 0.0f || w1 < 0.0f || w2 < 0.0f)
			continue;
		float z = w0 * tri[2] + w1 * tri[5] + w2 * tri[8];
		if (z >= -1.0f && z < nearest) {
			nearest = z;
			color = as_bits(tri[10]);
		}
	}
	if (nearest < 2.0f || !(a.background >> 24))
		a.target[y * a.stride + x] = color & 0xffffff;
}
