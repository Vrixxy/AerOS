/* Runs a program under ptrace and, if it dies on a signal, prints the
 * faulting instruction as an offset into the program's file (for addr2line)
 * plus a few return addresses from the stack. A stand-in for gdb.
 *
 *     cc -O2 crashat.c -o crashat && ./crashat ./program [args]
 */
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <unistd.h>

static unsigned long base_of(pid_t pid, const char *path, unsigned long *end)
{
	char maps[64], line[512], real[256];
	unsigned long base = 0;
	FILE *file;

	if (!realpath(path, real))
		return 0;
	snprintf(maps, sizeof(maps), "/proc/%d/maps", pid);
	file = fopen(maps, "r");
	while (file && fgets(line, sizeof(line), file)) {
		unsigned long from, to;

		if (strstr(line, real) && sscanf(line, "%lx-%lx", &from, &to) == 2) {
			if (!base)
				base = from;
			*end = to;
		}
	}
	if (file)
		fclose(file);
	return base;
}

int main(int argc, char **argv)
{
	pid_t pid;
	int status;

	if (argc < 2)
		return 2;
	pid = fork();
	if (!pid) {
		ptrace(PTRACE_TRACEME, 0, 0, 0);
		execv(argv[1], argv + 1);
		_exit(127);
	}
	waitpid(pid, &status, 0);
	for (;;) {
		ptrace(PTRACE_CONT, pid, 0, 0);
		if (waitpid(pid, &status, 0) < 0 || WIFEXITED(status)) {
			printf("crashat: exited %d\n", WEXITSTATUS(status));
			return 0;
		}
		if (!WIFSTOPPED(status))
			continue;
		int signal = WSTOPSIG(status);
		if (signal != SIGSEGV && signal != SIGBUS && signal != SIGILL && signal != SIGFPE && signal != SIGABRT)
			continue;
		struct user_regs_struct regs;
		unsigned long end = 0, base;

		ptrace(PTRACE_GETREGS, pid, 0, &regs);
		base = base_of(pid, argv[1], &end);
		printf("crashat: signal %d, rip offset %#llx, rsp %#llx, fault-ish rdi %#llx rax %#llx\n", signal,
		       regs.rip - base, regs.rsp, regs.rdi, regs.rax);
		printf("crashat: stack return addresses:");
		for (int i = 0; i < 256; i++) {
			unsigned long word = ptrace(PTRACE_PEEKDATA, pid, regs.rsp + i * 8, 0);
			if (word >= base && word < end)
				printf(" %#lx", word - base);
		}
		printf("\n");
		kill(pid, SIGKILL);
		return 1;
	}
}
