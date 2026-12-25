// SPDX-License-Identifier: MIT
/* Runs AerOS's own compute programs on a GFX9 Radeon (the laptop's Cezanne).
 * The command buffer is the shape amdgpu itself uses for its GPR workaround:
 * set the compute registers, point at the program, dispatch, then wait for
 * the ring's fence. Programs come from kernel/linux/gpu via
 * tools/gpu-kernels.py; they read their arguments through user SGPRs 4-5. */
#include <linux/kernel.h>
#include <drm/drm_drv.h>
#include "amdgpu.h"
#include "soc15.h"
#include "soc15d.h"
#include "soc15_common.h"
#include "gc/gc_9_0_offset.h"
#include "gc/gc_9_0_sh_mask.h"
#include <aeros/ops.h>
#include "aeros_gpu_kernels.h"

#define CODE_OFFSET 2048
/* GPU clock stamps after each step, in the glass args page. */
#define STAMP_OFFSET 3584
/* Pixels each blur thread walks: BLUR_SPAN in gpu/glass.c. */
#define AEROS_BLUR_SPAN 64
/* glass.c's HBLUR_TILE and HBLUR_MAX_RADIUS. */
#define AEROS_HBLUR_TILE 512
#define AEROS_HBLUR_MAX_RADIUS 64

/* Set once the self-test passed: the device glass is drawn on. */
static struct amdgpu_device *glass_device;
/* Present keeps going when only a glass job failed. */
static struct amdgpu_device *present_device;

static u64 glass_gpu[4];
static void *glass_cpu[4];

static void set_sh(struct amdgpu_ib *ib, u32 reg, u32 value)
{
	ib->ptr[ib->length_dw++] = PACKET3(PACKET3_SET_SH_REG, 1);
	ib->ptr[ib->length_dw++] = reg - PACKET3_SET_SH_REG_START;
	ib->ptr[ib->length_dw++] = value;
}

struct aeros_step {
	const u32 *code;
	unsigned int words;
	u32 rsrc1, rsrc2;
	u64 args;
	u32 groups_x, groups_y;
};

/* Polls the ring for `fence`: AerOS can't wake a sleeper early, so sleeping
 * would cost a whole tick per wait. */
static int wait_fence(struct amdgpu_device *adev, struct amdgpu_ring *ring, struct dma_fence *fence,
		      bool was_off, u32 threads)
{
	static unsigned int logged;
	unsigned long start = jiffies, deadline = start + msecs_to_jiffies(2000);
	u32 sclk = 0, size = sizeof(sclk);
	int r = 0;

	while (!dma_fence_is_signaled(fence)) {
		amdgpu_fence_process(ring);
		if (dma_fence_is_signaled(fence))
			break;
		if (time_after(jiffies, deadline)) {
			r = -ETIMEDOUT;
			break;
		}
		cpu_relax();
	}
	{
		static u64 total_us, worst_us, jobs;
		u64 took = jiffies_to_msecs(jiffies - start) * 1000ull;

		total_us += took;
		worst_us = max(worst_us, took);
		if (++jobs == 300) {
			amdgpu_dpm_read_sensor(adev, AMDGPU_PP_SENSOR_GFX_SCLK, &sclk, &size);
			pr_info("gpu: 300 jobs, %llu ms on average, worst %llu ms, %u MHz now\n",
				total_us / 300 / 1000, worst_us / 1000, sclk / 100);
			total_us = worst_us = jobs = 0;
		}
	}
	if ((r || time_after(jiffies, start + msecs_to_jiffies(30))) && logged < 40) {
		logged++;
		amdgpu_dpm_read_sensor(adev, AMDGPU_PP_SENSOR_GFX_SCLK, &sclk, &size);
		pr_info("gpu: a job of %u threads took %u ms%s (gfx was %s, %u MHz now)\n", threads,
			jiffies_to_msecs(jiffies - start), r ? ", gave up" : "", was_off ? "off" : "on",
			sclk / 100);
	}
	return r;
}

/* Writes the GPU clock counter to stamp slot `slot` once earlier work is done. */
static void emit_stamp(struct amdgpu_ib *ib, int slot)
{
	u64 at = glass_gpu[3] + STAMP_OFFSET + slot * 8;

	ib->ptr[ib->length_dw++] = PACKET3(PACKET3_COPY_DATA, 4);
	ib->ptr[ib->length_dw++] = 9 | (5 << 8) | (1 << 16) | (1 << 20);
	ib->ptr[ib->length_dw++] = 0;
	ib->ptr[ib->length_dw++] = 0;
	ib->ptr[ib->length_dw++] = lower_32_bits(at);
	ib->ptr[ib->length_dw++] = upper_32_bits(at);
}

/* For slow jobs: how long each step took, from the stamps. */
static void log_steps(struct amdgpu_device *adev, const u64 *stamps, int count)
{
	static unsigned int logged;
	u64 khz = (u64)amdgpu_asic_get_xclk(adev) * 10;
	char line[160];
	int used = 0;

	if (!khz || logged >= 40 || stamps[count] <= stamps[0] ||
	    (stamps[count] - stamps[0]) * 1000 / khz < 20000)
		return;
	logged++;
	for (int i = 1; i <= count; i++)
		used += scnprintf(line + used, sizeof(line) - used, " %llu",
				  stamps[i] >= stamps[i - 1] ? (stamps[i] - stamps[i - 1]) * 1000 / khz : 0);
	pr_info("gpu: steps took%s us\n", line);
}

/* Runs `count` dispatches in one command buffer, each step's writes flushed
 * and made visible before the next starts, and waits once for all of them. */
static int run_steps(struct amdgpu_device *adev, const struct aeros_step *steps, int count)
{
	const unsigned int cp_coher_cntl = PACKET3_ACQUIRE_MEM_CP_COHER_CNTL_SH_ICACHE_ACTION_ENA(1) |
					   PACKET3_ACQUIRE_MEM_CP_COHER_CNTL_SH_KCACHE_ACTION_ENA(1) |
					   PACKET3_ACQUIRE_MEM_CP_COHER_CNTL_TC_ACTION_ENA(1) |
					   PACKET3_ACQUIRE_MEM_CP_COHER_CNTL_TCL1_ACTION_ENA(1) |
					   PACKET3_ACQUIRE_MEM_CP_COHER_CNTL_TC_WB_ACTION_ENA(1);
	struct amdgpu_ring *ring = &adev->gfx.compute_ring[0];
	struct dma_fence *fence = NULL;
	struct amdgpu_ib ib;
	u32 offsets[8];
	u32 code_bytes = 0, threads = 0;
	u64 *stamps;
	bool was_off;
	int r;

	if (!adev->gfx.num_compute_rings || !ring->sched.ready)
		return -ENODEV;
	if (count < 1 || count > (int)ARRAY_SIZE(offsets))
		return -EINVAL;
	for (int i = 0; i < count; i++) {
		offsets[i] = CODE_OFFSET + code_bytes;
		for (int j = 0; j < i; j++)
			if (steps[j].code == steps[i].code)
				offsets[i] = offsets[j];
		if (offsets[i] == CODE_OFFSET + code_bytes)
			code_bytes += ALIGN(steps[i].words * 4, 256);
	}
	memset(&ib, 0, sizeof(ib));
	r = amdgpu_ib_get(adev, NULL, CODE_OFFSET + code_bytes, AMDGPU_IB_POOL_DIRECT, &ib);
	if (r)
		return r;
	for (int i = 0; i < count; i++)
		memcpy((u8 *)ib.ptr + offsets[i], steps[i].code, steps[i].words * 4);
	ib.length_dw = 0;
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_RESOURCE_LIMITS), 0);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_NUM_THREAD_X), 64);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_NUM_THREAD_Y), 1);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_NUM_THREAD_Z), 1);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_STATIC_THREAD_MGMT_SE0), 0xffffffff);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_STATIC_THREAD_MGMT_SE1), 0xffffffff);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_STATIC_THREAD_MGMT_SE2), 0xffffffff);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_STATIC_THREAD_MGMT_SE3), 0xffffffff);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_0), 0);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_1), 0);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_2), 0);
	set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_3), 0);
	stamps = adev == glass_device && glass_cpu[3] ? (u64 *)((u8 *)glass_cpu[3] + STAMP_OFFSET) : NULL;
	if (stamps) {
		memset(stamps, 0, (count + 1) * sizeof(u64));
		emit_stamp(&ib, 0);
	}
	for (int i = 0; i < count; i++) {
		u64 program = (ib.gpu_addr + offsets[i]) >> 8;

		if (i) {
			ib.ptr[ib.length_dw++] = PACKET3(PACKET3_ACQUIRE_MEM, 5);
			ib.ptr[ib.length_dw++] = cp_coher_cntl;
			ib.ptr[ib.length_dw++] = 0xffffffff;
			ib.ptr[ib.length_dw++] = 0xffffff;
			ib.ptr[ib.length_dw++] = 0;
			ib.ptr[ib.length_dw++] = 0;
			ib.ptr[ib.length_dw++] = 0x0000000A;
		}
		set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_PGM_RSRC1), steps[i].rsrc1);
		set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_PGM_RSRC2), steps[i].rsrc2);
		set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_4), lower_32_bits(steps[i].args));
		set_sh(&ib, SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_USER_DATA_5), upper_32_bits(steps[i].args));
		ib.ptr[ib.length_dw++] = PACKET3(PACKET3_SET_SH_REG, 2);
		ib.ptr[ib.length_dw++] = SOC15_REG_OFFSET(GC, 0, mmCOMPUTE_PGM_LO) - PACKET3_SET_SH_REG_START;
		ib.ptr[ib.length_dw++] = lower_32_bits(program);
		ib.ptr[ib.length_dw++] = upper_32_bits(program);
		ib.ptr[ib.length_dw++] = PACKET3(PACKET3_DISPATCH_DIRECT, 3);
		ib.ptr[ib.length_dw++] = steps[i].groups_x;
		threads += steps[i].groups_x * steps[i].groups_y * 64;
		ib.ptr[ib.length_dw++] = steps[i].groups_y;
		ib.ptr[ib.length_dw++] = 1;
		ib.ptr[ib.length_dw++] = REG_SET_FIELD(0, COMPUTE_DISPATCH_INITIATOR, COMPUTE_SHADER_EN, 1);
		ib.ptr[ib.length_dw++] = PACKET3(PACKET3_EVENT_WRITE, 0);
		ib.ptr[ib.length_dw++] = EVENT_TYPE(7) | EVENT_INDEX(4);
		if (stamps)
			emit_stamp(&ib, i + 1);
	}
	/* Keeps GFX powered for the job (it powers off after 100 ms idle). */
	was_off = adev->gfx.gfx_off_state;
	amdgpu_gfx_off_ctrl(adev, false);
	r = amdgpu_ib_schedule(ring, 1, &ib, NULL, &fence);
	if (!r)
		r = wait_fence(adev, ring, fence, was_off, threads);
	if (!r && stamps)
		log_steps(adev, stamps, count);
	amdgpu_gfx_off_ctrl(adev, true);
	amdgpu_ib_free(adev, &ib, NULL);
	dma_fence_put(fence);
	return r;
}

/* Runs `code` on groups_x x groups_y groups of 64 threads, its arguments at
 * GPU address `args`, and waits (up to half a second) for it to finish. */
int aeros_gpu_dispatch(struct amdgpu_device *adev, const u32 *code, unsigned int words,
		       u32 rsrc1, u32 rsrc2, u64 args, u32 groups_x, u32 groups_y)
{
	struct aeros_step step = { code, words, rsrc1, rsrc2, args, groups_x, groups_y };

	return run_steps(adev, &step, 1);
}

/* 3D meshes (kernel/linux/gpu/mesh.c's struct mesh_args); floats are kept as
 * their bit patterns, AerOS's C side has no FPU use. */
struct aeros_mesh_args {
	u64 vertices, indices, tris, target;
	u32 triangles, width, height, stride;
	u32 color, background;
	u32 mvp[16];
	u32 normal[9];
	u32 light[3];
};

/* Projects and lights the triangles into `tris` (12 floats each), then fills
 * every pixel of the target with its nearest triangle. */
int aeros_gpu_mesh(struct amdgpu_device *adev, const struct aeros_mesh_args *args, u64 args_gpu)
{
	struct aeros_step steps[2] = {
		{ aeros_gpu_transform_code, ARRAY_SIZE(aeros_gpu_transform_code), AEROS_GPU_TRANSFORM_RSRC1,
		  AEROS_GPU_TRANSFORM_RSRC2, args_gpu, DIV_ROUND_UP(args->triangles, 64), 1 },
		{ aeros_gpu_raster_code, ARRAY_SIZE(aeros_gpu_raster_code), AEROS_GPU_RASTER_RSRC1,
		  AEROS_GPU_RASTER_RSRC2, args_gpu, DIV_ROUND_UP(args->width * args->height, 64), 1 },
	};

	if (!args->triangles || !args->width || !args->height)
		return -EINVAL;
	mb();
	return run_steps(adev, steps, 2);
}

/* A lit, rotated cube at 256x256 (numbers from a Python model of the same maths): about 26253
 * pixels covered in three shades. */
static void mesh_selftest(struct amdgpu_device *adev)
{
	static const u32 mvp[16] = { 0x3ffd2242, 0x00000000, 0x3fb13f08, 0x00000000, 0x3f15d0a2, 0x400c0887,
				     0xbf55f53c, 0x00000000, 0x3f22a6b2, 0xbf043b89, 0xbf684a38, 0x4078e38e,
				     0x3f051406, 0xbed8616c, 0xbf3e0e2e, 0x40a00000 };
	static const u32 normal[9] = { 0x3f51b3f3, 0x00000000, 0x3f12d5e8, 0x3e7838b9, 0x3f6803ca,
				       0xbeb13fa2, 0xbf051406, 0x3ed8616c, 0x3f3e0e2e };
	static const u32 light[3] = { 0x3ecbc89b, 0x3f18d674, 0x3f324f88 };
	static const u32 one = 0x3f800000, minus_one = 0xbf800000;
	static const u8 corners[8][3] = { { 0, 0, 0 }, { 1, 0, 0 }, { 1, 1, 0 }, { 0, 1, 0 },
					  { 0, 0, 1 }, { 1, 0, 1 }, { 1, 1, 1 }, { 0, 1, 1 } };
	static const u32 faces[36] = { 0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4,
				       3, 7, 6, 3, 6, 2, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5 };
	const u32 size = 256, target_at = 8192;
	struct amdgpu_bo *bo = NULL;
	struct aeros_mesh_args *args;
	unsigned long start;
	u32 shades[4] = { 0 }, covered = 0, kinds = 0, *pixels;
	u64 gpu = 0;
	u8 *cpu = NULL;
	int r;

	r = amdgpu_bo_create_kernel(adev, target_at + size * size * 4, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT, &bo,
				    &gpu, (void **)&cpu);
	if (r) {
		pr_err("gpu 3d: no buffer (%d)\n", r);
		return;
	}
	memset(cpu, 0, target_at + size * size * 4);
	for (int v = 0; v < 8; v++)
		for (int c = 0; c < 3; c++)
			((u32 *)cpu)[v * 3 + c] = corners[v][c] ? one : minus_one;
	memcpy(cpu + 256, faces, sizeof(faces));
	args = (void *)(cpu + 4096);
	args->vertices = gpu;
	args->indices = gpu + 256;
	args->tris = gpu + 1024;
	args->target = gpu + target_at;
	args->triangles = 12;
	args->width = args->height = args->stride = size;
	args->color = 0x3a7bd5;
	args->background = 0x000000;
	memcpy(args->mvp, mvp, sizeof(mvp));
	memcpy(args->normal, normal, sizeof(normal));
	memcpy(args->light, light, sizeof(light));
	start = jiffies;
	r = aeros_gpu_mesh(adev, args, gpu + 4096);
	mb();
	pixels = (u32 *)(cpu + target_at);
	for (u32 i = 0; !r && i < size * size; i++) {
		u32 p = pixels[i];
		int k;

		if (!p)
			continue;
		covered++;
		for (k = 0; k < (int)kinds && shades[k] != p; k++)
			;
		if (k == (int)kinds && kinds < ARRAY_SIZE(shades))
			shades[kinds++] = p;
	}
	pr_info("gpu 3d: cube drawn (%d) in %u ms, %u pixels covered (expected 26253), %u shades (%06x %06x %06x)\n",
		r, jiffies_to_msecs(jiffies - start), covered, kinds, shades[0], shades[1], shades[2]);
	amdgpu_bo_free_kernel(&bo, &gpu, (void **)&cpu);
}

/* Proves the path on real hardware: 256 threads each write one value into a
 * buffer in system memory, and every value is checked. */
void aeros_gpu_selftest(struct drm_device *ddev)
{
	struct amdgpu_device *adev = drm_to_adev(ddev);
	struct amdgpu_bo *bo = NULL;
	u64 gpu = 0;
	u32 *cpu = NULL;
	int r, good = 0;

	r = amdgpu_bo_create_kernel(adev, PAGE_SIZE, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT, &bo, &gpu, (void **)&cpu);
	if (r) {
		pr_err("gpu compute: no buffer (%d)\n", r);
		return;
	}
	memset(cpu, 0, PAGE_SIZE);
	/* Arguments at 0 (output pointer, value), output from byte 256. */
	*(u64 *)cpu = gpu + 256;
	cpu[2] = 0x1000;
	mb();
	r = aeros_gpu_dispatch(adev, aeros_gpu_fill_code, ARRAY_SIZE(aeros_gpu_fill_code),
			       AEROS_GPU_FILL_RSRC1, AEROS_GPU_FILL_RSRC2, gpu, 4, 1);
	mb();
	for (int i = 0; i < 256; i++)
		good += cpu[64 + i] == 0x1000u + i;
	pr_info("gpu compute: dispatch %d, %d/256 values right (first %#x, last %#x)\n", r, good,
		cpu[64], cpu[64 + 255]);
	if (!r && good == 256) {
		glass_device = adev;
		present_device = adev;
		/* The desktop's jobs are short bursts, so automatic clocking
		 * stayed at 200-400 MHz: run at the top clock while GFX is
		 * on (it still powers off after 100 ms idle). */
		r = amdgpu_dpm_switch_power_profile(adev, PP_SMC_POWER_PROFILE_COMPUTE, true);
		pr_info("gpu compute: compute power profile %s (%d)\n", r ? "refused" : "on", r);
		r = amdgpu_dpm_force_performance_level(adev, AMD_DPM_FORCED_LEVEL_HIGH);
		pr_info("gpu compute: top clock %s (%d)\n", r ? "refused" : "on", r);
		mesh_selftest(adev);
	}
	amdgpu_bo_free_kernel(&bo, &gpu, (void **)&cpu);
}

/* The glass job (kernel/linux/gpu/glass.c's struct glass_args, GlassArgs in
 * linux.rs): two blur passes each way between buffers A and B, then the
 * glass from A into C. */
struct aeros_glass_args {
	u64 in, out;
	s32 width, height, radius;
	s32 left, top;
	s32 ax, ay, aw, ah;
	s32 sx, sy, sw, sh;
	s32 r0, r1, r2, r3;
	s32 splay, bend, spread, gain, lift, rim, shade, light_x, light_y, intensity;
	s32 tint_r, tint_g, tint_b, tint_a, saturation, brightness, noise_alpha;
	u32 seed;
	s32 crystal_r, crystal_g, crystal_b, crystal_a;
	s32 pointer_x, pointer_y, pointer_amount, swell_reach, glow_reach;
	u64 frame;
	s32 frame_stride;
};

#define GLASS_PIXELS (3200u * 2048u)

static struct amdgpu_bo *glass_bo[4];
/* In-place glass blurs in video memory: the CPU never reads those buffers,
 * and the GPU reaches VRAM much faster than snooped system memory. */
static struct amdgpu_bo *scratch_bo[2];
static u64 scratch_gpu[2];
static bool scratch_tried;

/* The source and result buffers' CPU addresses (allocated on first use);
 * returns how many pixels each holds, 0 when the GPU can't do glass. */
unsigned int aeros_gpu_glass_buffers(u32 **source, u32 **result)
{
	if (!glass_device)
		return 0;
	for (int i = 0; i < 4; i++) {
		if (glass_bo[i])
			continue;
		size_t size = i == 3 ? PAGE_SIZE : GLASS_PIXELS * 4;
		int r = amdgpu_bo_create_kernel(glass_device, size, PAGE_SIZE, AMDGPU_GEM_DOMAIN_GTT,
						&glass_bo[i], &glass_gpu[i], &glass_cpu[i]);
		if (r) {
			pr_err("gpu glass: no buffer %d (%d)\n", i, r);
			glass_device = NULL;
			return 0;
		}
	}
	for (int i = 0; i < 2 && !scratch_tried; i++) {
		if (amdgpu_bo_create_kernel(glass_device, GLASS_PIXELS * 4, PAGE_SIZE, AMDGPU_GEM_DOMAIN_VRAM,
					    &scratch_bo[i], &scratch_gpu[i], NULL)) {
			pr_info("gpu glass: no video memory for scratch, blurring in system memory\n");
			scratch_gpu[0] = scratch_gpu[1] = 0;
			scratch_tried = true;
		} else if (i == 1) {
			pr_info("gpu glass: scratch in video memory\n");
			scratch_tried = true;
		}
	}
	*source = glass_cpu[0];
	*result = glass_cpu[2];
	return GLASS_PIXELS;
}

int aeros_gpu_glass(const struct aeros_glass_args *job)
{
	static const int plan[5][3] = { { 0, 1, 0 }, { 1, 0, 0 }, { 0, 1, 1 }, { 1, 0, 1 }, { 0, 2, 2 } };
	struct amdgpu_device *adev = glass_device;
	struct aeros_step steps[6];
	int count = 0, r;
	u64 buffer[3] = { glass_gpu[0], glass_gpu[1], glass_gpu[2] };

	if (!adev || !glass_bo[3])
		return -ENODEV;
	if (job->radius > AEROS_HBLUR_MAX_RADIUS)
		return -E2BIG;
	if (job->frame && scratch_gpu[1]) {
		buffer[0] = scratch_gpu[0];
		buffer[1] = scratch_gpu[1];
	}
	if (job->frame) {
		/* In place: the background comes straight from the frame. */
		struct aeros_glass_args *args = (void *)((u8 *)glass_cpu[3] + 5 * 256);
		struct aeros_step *next = &steps[count++];

		*args = *job;
		args->out = buffer[0];
		next->code = aeros_gpu_capture_code, next->words = ARRAY_SIZE(aeros_gpu_capture_code);
		next->rsrc1 = AEROS_GPU_CAPTURE_RSRC1;
		next->rsrc2 = AEROS_GPU_CAPTURE_RSRC2;
		next->args = glass_gpu[3] + 5 * 256;
		next->groups_x = DIV_ROUND_UP(job->width * job->height, 64);
		next->groups_y = 1;
	}
	for (int step = job->radius > 0 ? 0 : 4; step < 5; step++) {
		struct aeros_glass_args *args = (void *)((u8 *)glass_cpu[3] + step * 256);
		unsigned int threads = plan[step][2] == 2 ? job->aw * job->ah :
				       plan[step][2] == 0 ? DIV_ROUND_UP(job->width, AEROS_HBLUR_TILE) * job->height * 64 :
				       DIV_ROUND_UP(job->height, AEROS_BLUR_SPAN) * job->width;
		struct aeros_step *next = &steps[count++];

		*args = *job;
		args->in = buffer[plan[step][0]];
		args->out = buffer[plan[step][1]];
		if (plan[step][2] == 0) {
			next->code = aeros_gpu_hblur_code, next->words = ARRAY_SIZE(aeros_gpu_hblur_code);
			next->rsrc1 = AEROS_GPU_HBLUR_RSRC1;
			next->rsrc2 = AEROS_GPU_HBLUR_RSRC2;
		} else if (plan[step][2] == 1) {
			next->code = aeros_gpu_vblur_code, next->words = ARRAY_SIZE(aeros_gpu_vblur_code);
			next->rsrc1 = AEROS_GPU_VBLUR_RSRC1;
			next->rsrc2 = AEROS_GPU_VBLUR_RSRC2;
		} else {
			next->code = aeros_gpu_glass_code, next->words = ARRAY_SIZE(aeros_gpu_glass_code);
			next->rsrc1 = AEROS_GPU_GLASS_RSRC1;
			next->rsrc2 = AEROS_GPU_GLASS_RSRC2;
		}
		next->args = glass_gpu[3] + step * 256;
		next->groups_x = DIV_ROUND_UP(threads, 64);
		next->groups_y = 1;
	}
	mb();
	r = run_steps(adev, steps, count);
	mb();
	if (r) {
		pr_err("gpu glass: failed (%d) on %dx%d%s, back to the CPU\n", r, job->width, job->height,
		       job->frame ? " in place" : "");
		glass_device = NULL;
	}
	return r;
}

/* The buffer the display scans out, set once the display is taken over. */
static u64 scanout_gpu;
static u32 scanout_pitch;

void aeros_gpu_scanout(struct drm_gem_object *gem, u32 pitch)
{
	struct amdgpu_bo *bo = NULL;

	if (gem && gem->dev && gem->dev->driver && !strcmp(gem->dev->driver->name, "amdgpu"))
		bo = gem_to_amdgpu_bo(gem);
	if (!bo || !bo->tbo.pin_count) {
		pr_info("gpu present: scanout buffer not pinned, AerOS copies frames itself\n");
		return;
	}
	scanout_gpu = amdgpu_bo_gpu_offset(bo);
	scanout_pitch = pitch;
	pr_info("gpu present: scanout at %#llx, pitch %u\n", scanout_gpu, pitch);
}

static struct amdgpu_bo *frame_bo;
static u64 frame_gpu;
static void *frame_cpu;

/* A frame AerOS draws into that the GPU reads and writes too. */
int aeros_gpu_frame(unsigned int pixels, unsigned int **cpu, unsigned long long *gpu)
{
	u32 *source, *result;
	int r;

	if (!scanout_gpu || !aeros_gpu_glass_buffers(&source, &result))
		return -ENODEV;
	if (!frame_bo) {
		r = amdgpu_bo_create_kernel(glass_device, (unsigned long)pixels * 4, PAGE_SIZE,
					    AMDGPU_GEM_DOMAIN_GTT, &frame_bo, &frame_gpu, &frame_cpu);
		if (r) {
			pr_err("gpu present: no frame buffer (%d)\n", r);
			return r;
		}
		pr_info("gpu present: frame of %u pixels at %#llx\n", pixels, frame_gpu);
	}
	*cpu = frame_cpu;
	*gpu = frame_gpu;
	return 0;
}

struct aeros_present_args {
	u64 in, out;
	u32 in_stride, out_stride, width, height;
};

#define PRESENT_ARGS 3072
#define PRESENT_AREAS ((STAMP_OFFSET - PRESENT_ARGS) / 64)

/* Copies parts of a finished frame to the scanout buffer on the GPU. */
int aeros_gpu_present(unsigned long long source, unsigned int stride,
		      const struct aeros_area *areas, unsigned int count)
{
	struct aeros_step steps[PRESENT_AREAS];
	unsigned int pitch = scanout_pitch / 4;
	int r;

	BUILD_BUG_ON(sizeof(struct aeros_present_args) > 64);
	if (!present_device || !scanout_gpu || !glass_bo[3])
		return -ENODEV;
	if (count > PRESENT_AREAS)
		return -EINVAL;
	if (!count)
		return 0;
	for (unsigned int i = 0; i < count; i++) {
		struct aeros_present_args *args = (void *)((u8 *)glass_cpu[3] + PRESENT_ARGS + i * 64);
		const struct aeros_area *area = &areas[i];

		if (area->x + area->width > stride || area->x + area->width > pitch)
			return -EINVAL;
		args->in = source + ((u64)area->y * stride + area->x) * 4;
		args->out = scanout_gpu + ((u64)area->y * pitch + area->x) * 4;
		args->in_stride = stride;
		args->out_stride = pitch;
		args->width = area->width;
		args->height = area->height;
		steps[i].code = aeros_gpu_present_code;
		steps[i].words = ARRAY_SIZE(aeros_gpu_present_code);
		steps[i].rsrc1 = AEROS_GPU_PRESENT_RSRC1;
		steps[i].rsrc2 = AEROS_GPU_PRESENT_RSRC2;
		steps[i].args = glass_gpu[3] + PRESENT_ARGS + i * 64;
		steps[i].groups_x = DIV_ROUND_UP(area->width * area->height / 4, 64);
		steps[i].groups_y = 1;
	}
	mb();
	r = run_steps(present_device, steps, count);
	mb();
	if (r) {
		pr_err("gpu present: failed (%d), AerOS copies frames itself\n", r);
		scanout_gpu = 0;
	}
	return r;
}

/* Whether a buffer belongs to one address space for good (lib/drm_bridge.c). */
bool aeros_gpu_bound(struct drm_gem_object *object)
{
	return gem_to_amdgpu_bo(object)->flags & AMDGPU_GEM_CREATE_VM_ALWAYS_VALID;
}
