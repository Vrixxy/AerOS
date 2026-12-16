/* A stand-in for a Debian 6.12 driver, for AerOS's .ko loader self-test:
 * built with the same code-generation flags Debian's kernel uses (fentry
 * calls, return/indirect-branch thunks, stack protector on %gs:40), it
 * allocates, prints, calls through a pointer and writes a result. */
extern int _printk(const char *fmt, ...);
extern void *__kmalloc_noprof(unsigned long size, unsigned int flags);
extern void kfree(const void *pointer);

int aeros_kmod_test_result;
static int base = 40;

static int __attribute__((noinline)) add_two(int value) { return value + 2; }
int (*volatile adder)(int) = add_two;

static int __attribute__((section(".init.text"))) hello_init(void)
{
	char name[24];
	int *slot = __kmalloc_noprof(sizeof(*slot), 0xcc0 | 0x100);
	if (!slot || *slot != 0)
		return -12;
	*slot = adder(base);
	for (int i = 0; i < 5; i++)
		name[i] = "hello"[i];
	name[5] = 0;
	_printk("\0016%s from a .ko: %d (%x) %s\n", name, *slot, 255u, "ok");
	aeros_kmod_test_result = *slot;
	kfree(slot);
	return 0;
}

int init_module(void) __attribute__((alias("hello_init")));

static const char vermagic[] __attribute__((section(".modinfo"), used)) =
	"vermagic=6.12.107+deb13-amd64 SMP preempt mod_unload modversions ";
static const char modname[] __attribute__((section(".modinfo"), used)) = "name=aeros_hello";
