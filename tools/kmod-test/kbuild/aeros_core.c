// AerOS's .ko self-test, built like any Debian 6.12 module: it uses the
// core kernel API (printing, memory, strings, locks, time, lists, module
// parameters) and leaves its result in aeros_core_result.
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/mutex.h>
#include <linux/spinlock.h>
#include <linux/delay.h>
#include <linux/jiffies.h>
#include <linux/list.h>
#include <linux/timer.h>
#include <linux/workqueue.h>
#include <linux/completion.h>
#include <linux/wait.h>

static int rounds = 3;
module_param(rounds, int, 0444);

static DEFINE_MUTEX(lock);
static DEFINE_SPINLOCK(spin);

struct item {
	struct list_head node;
	int value;
};

int aeros_core_result;
EXPORT_SYMBOL(aeros_core_result);

/* The runtime: a timer, plain and delayed work, a completion and a wait
 * queue, each adding its bit to `events`. */
static int events;
static struct timer_list timer;
static struct work_struct work;
static struct delayed_work later;
static DECLARE_COMPLETION(done);
static DECLARE_WAIT_QUEUE_HEAD(queue);

static void timer_fired(struct timer_list *unused)
{
	events |= 1;
	wake_up(&queue);
}

static void work_ran(struct work_struct *unused)
{
	events |= 2;
	queue_delayed_work(system_wq, &later, msecs_to_jiffies(5));
}

static void later_ran(struct work_struct *unused)
{
	events |= 4;
	complete(&done);
}

static int __init aeros_core_init(void)
{
	LIST_HEAD(items);
	struct item *item, *next;
	unsigned long flags, start = jiffies;
	char text[32];
	char *copy;
	int sum = 0, i;

	for (i = 0; i < rounds; i++) {
		item = kzalloc(sizeof(*item), GFP_KERNEL);
		if (!item)
			return -ENOMEM;
		item->value = i + 1;
		list_add_tail(&item->node, &items);
	}
	mutex_lock(&lock);
	spin_lock_irqsave(&spin, flags);
	list_for_each_entry(item, &items, node)
		sum += item->value;
	spin_unlock_irqrestore(&spin, flags);
	mutex_unlock(&lock);
	list_for_each_entry_safe(item, next, &items, node) {
		list_del(&item->node);
		kfree(item);
	}
	msleep(20);
	udelay(50);
	snprintf(text, sizeof(text), "sum=%d", sum);
	copy = kstrdup(text, GFP_KERNEL);
	if (!copy || strcmp(copy, "sum=6") || time_before(jiffies, start + msecs_to_jiffies(10)))
		return -EINVAL;
	pr_info("aeros_core: %s after %u ms\n", copy, jiffies_to_msecs(jiffies - start));
	kfree(copy);

	timer_setup(&timer, timer_fired, 0);
	mod_timer(&timer, jiffies + msecs_to_jiffies(10));
	if (!wait_event_timeout(queue, events & 1, msecs_to_jiffies(500)))
		return -ETIMEDOUT;
	INIT_WORK(&work, work_ran);
	INIT_DELAYED_WORK(&later, later_ran);
	schedule_work(&work);
	if (!wait_for_completion_timeout(&done, msecs_to_jiffies(500)))
		return -ETIMEDOUT;
	timer_delete_sync(&timer);
	cancel_delayed_work_sync(&later);
	pr_info("aeros_core: timer, work, delayed work and completion ran (events=%d)\n", events);
	aeros_core_result = sum * 10 + events;
	return 0;
}

static void __exit aeros_core_exit(void)
{
}

module_init(aeros_core_init);
module_exit(aeros_core_exit);
MODULE_LICENSE("GPL");
MODULE_DESCRIPTION("AerOS .ko loader core API self-test");
