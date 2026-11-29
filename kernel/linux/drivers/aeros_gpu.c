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
#include "aeros_gpu_kernels.h"

#define CODE_OFFSET 1024
/* Pixels each blur thread walks: BLUR_SPAN in gpu/glass.c. */
#define AEROS_BLUR_SPAN 64

/* Set once the self-test passed: the device glass is drawn on. */
static struct amdgpu_device *glass_device;
/* Present keeps going when only a glass job failed. */
static struct amdgpu_device *present_device;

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
	if ((r || time_after(jiffies, start + msecs_to_jiffies(30))) && logged < 40) {
		logged++;
		amdgpu_dpm_read_sensor(adev, AMDGPU_PP_SENSOR_GFX_SCLK, &sclk, &size);
		pr_info("gpu: a job of %u threads took %u ms%s (gfx was %s, %u MHz now)\n", threads,
			jiffies_to_msecs(jiffies - start), r ? ", gave up" : "", was_off ? "off" : "on",
			sclk / 100);
	}
	return r;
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
	}
	/* Keeps GFX powered for the job (it powers off after 100 ms idle). */
	was_off = adev->gfx.gfx_off_state;
	amdgpu_gfx_off_ctrl(adev, false);
	r = amdgpu_ib_schedule(ring, 1, &ib, NULL, &fence);
	if (!r)
		r = wait_fence(adev, ring, fence, was_off, threads);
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
		/* As amdkfd does while compute runs: the default profile left
		 * the clock at 200-600 MHz for the desktop's short jobs. */
		r = amdgpu_dpm_switch_power_profile(adev, PP_SMC_POWER_PROFILE_COMPUTE, true);
		pr_info("gpu compute: compute power profile %s (%d)\n", r ? "refused" : "on", r);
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
static u64 glass_gpu[4];
static void *glass_cpu[4];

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

	if (!adev || !glass_bo[3])
		return -ENODEV;
	if (job->frame) {
		/* In place: the background comes straight from the frame. */
		struct aeros_glass_args *args = (void *)((u8 *)glass_cpu[3] + 5 * 256);
		struct aeros_step *next = &steps[count++];

		*args = *job;
		args->out = glass_gpu[0];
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
				       plan[step][2] == 0 ? DIV_ROUND_UP(job->width, AEROS_BLUR_SPAN) * job->height :
				       DIV_ROUND_UP(job->height, AEROS_BLUR_SPAN) * job->width;
		struct aeros_step *next = &steps[count++];

		*args = *job;
		args->in = glass_gpu[plan[step][0]];
		args->out = glass_gpu[plan[step][1]];
		if (plan[step][2] == 0) {
			next->code = aeros_gpu_hblur_code, next->words = ARRAY_SIZE(aeros_gpu_hblur_code);
			next->rsrc1 = AEROS_GPU_HBLUR_RSRC1;
		} else if (plan[step][2] == 1) {
			next->code = aeros_gpu_vblur_code, next->words = ARRAY_SIZE(aeros_gpu_vblur_code);
			next->rsrc1 = AEROS_GPU_VBLUR_RSRC1;
		} else {
			next->code = aeros_gpu_glass_code, next->words = ARRAY_SIZE(aeros_gpu_glass_code);
			next->rsrc1 = AEROS_GPU_GLASS_RSRC1;
		}
		next->rsrc2 = AEROS_GPU_GLASS_RSRC2;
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

/* Copies a finished frame to the scanout buffer on the GPU. */
int aeros_gpu_present(unsigned long long source, unsigned int stride, unsigned int width,
		      unsigned int height)
{
	struct aeros_present_args *args;
	struct aeros_step step;
	int r;

	if (!present_device || !scanout_gpu || !glass_bo[3])
		return -ENODEV;
	args = (void *)((u8 *)glass_cpu[3] + 3072);
	args->in = source;
	args->out = scanout_gpu;
	args->in_stride = stride;
	args->out_stride = scanout_pitch / 4;
	args->width = width;
	args->height = height;
	step.code = aeros_gpu_present_code;
	step.words = ARRAY_SIZE(aeros_gpu_present_code);
	step.rsrc1 = AEROS_GPU_PRESENT_RSRC1;
	step.rsrc2 = AEROS_GPU_PRESENT_RSRC2;
	step.args = glass_gpu[3] + 3072;
	step.groups_x = DIV_ROUND_UP(width * height / 4, 64);
	step.groups_y = 1;
	mb();
	r = run_steps(present_device, &step, 1);
	mb();
	if (r) {
		pr_err("gpu present: failed (%d), AerOS copies frames itself\n", r);
		scanout_gpu = 0;
	}
	return r;
}
