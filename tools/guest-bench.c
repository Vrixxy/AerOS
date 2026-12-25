/* How fast AerOS's virtual machine is, seen from its Linux: prints a few
 * AEROS_LINUX_BENCH lines. Takes about a fifth of a second. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define THREADS 16

static atomic_int stop, word;

static double microseconds(void)
{
	struct timespec now;

	clock_gettime(CLOCK_MONOTONIC, &now);
	return now.tv_sec * 1e6 + now.tv_nsec / 1e3;
}

static void pin(int cpu)
{
	cpu_set_t set;

	CPU_ZERO(&set);
	CPU_SET(cpu, &set);
	sched_setaffinity(0, sizeof(set), &set);
}

static void futex(int operation, int value)
{
	syscall(SYS_futex, &word, operation, value, NULL, NULL, 0);
}

static void *busy(void *cpu)
{
	pin((int)(long)cpu);
	while (!stop)
		;
	return NULL;
}

static void *answer(void *rounds)
{
	pin(1);
	for (long i = 0; i < (long)rounds; i++) {
		while (word != 1)
			futex(FUTEX_WAIT, 0);
		word = 0;
		futex(FUTEX_WAKE, 1);
	}
	return NULL;
}

int main(void)
{
	const int reads = 200, unmaps = 300;
	const long rounds = 1000;
	int cpus = sysconf(_SC_NPROCESSORS_ONLN), disk = open("/dev/vda", O_RDONLY | O_DIRECT);
	pthread_t thread[THREADS];
	void *buffer;
	double start;

	if (cpus > THREADS)
		cpus = THREADS;
	if (disk >= 0 && !posix_memalign(&buffer, 4096, 1 << 20)) {
		start = microseconds();
		for (int i = 0; i < reads; i++)
			if (pread(disk, buffer, 4096, (off_t)(rand() % 300000) * 4096) < 0)
				break;
		printf("AEROS_LINUX_BENCH disk_4k_us=%.1f\n", (microseconds() - start) / reads);
		start = microseconds();
		for (int i = 0; i < 64; i++)
			if (pread(disk, buffer, 1 << 20, (off_t)i << 20) < 0)
				break;
		printf("AEROS_LINUX_BENCH disk_mb_s=%.0f\n", 64e6 / (microseconds() - start));
	}
	if (cpus < 2)
		return 0;
	pin(0);
	for (long cpu = 1; cpu < cpus; cpu++)
		pthread_create(&thread[cpu], NULL, busy, (void *)cpu);
	usleep(10000);
	start = microseconds();
	for (int i = 0; i < unmaps; i++) {
		char *page = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);

		if (page == MAP_FAILED)
			break;
		*page = 1;
		munmap(page, 4096);
	}
	printf("AEROS_LINUX_BENCH unmap_shared_us=%.1f\n", (microseconds() - start) / unmaps);
	stop = 1;
	for (int cpu = 1; cpu < cpus; cpu++)
		pthread_join(thread[cpu], NULL);
	pthread_create(&thread[1], NULL, answer, (void *)rounds);
	start = microseconds();
	for (long i = 0; i < rounds; i++) {
		word = 1;
		futex(FUTEX_WAKE, 1);
		while (word != 0)
			futex(FUTEX_WAIT, 1);
	}
	pthread_join(thread[1], NULL);
	printf("AEROS_LINUX_BENCH thread_round_trip_us=%.1f\n", (microseconds() - start) / rounds);
	start = microseconds();
	for (int i = 0; i < 100; i++)
		usleep(100);
	printf("AEROS_LINUX_BENCH sleep_100us_takes=%.0f\n", (microseconds() - start) / 100);
	return 0;
}
