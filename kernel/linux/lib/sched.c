/* Timers, work queues and interrupt handlers. Everything runs from
 * aeros_linux_poll, which AerOS calls from its main loop: one thread, so
 * a work item or timer never runs while another is running. */
#include <linux/interrupt.h>
#include <linux/workqueue.h>
#include <linux/hrtimer.h>
#include <linux/slab.h>
#include <linux/errno.h>
#include <linux/wait.h>
#include <linux/spinlock.h>
#include <linux/mutex.h>
#include <linux/list.h>
#include <linux/atomic.h>
#include <linux/completion.h>
#include <linux/rcupdate.h>
#include <linux/irq_work.h>
#include <aeros/ops.h>

#define MAX_IRQS 16

static struct timer_list *timers;
static struct work_struct *work_head, *work_tail;
static struct workqueue_struct system_queue = { "events" };
struct workqueue_struct *system_wq = &system_queue;

static struct {
	unsigned int irq;
	irq_handler_t handler;
	void *data;
} irqs[MAX_IRQS];

unsigned long aeros_jiffies(void)
{
	return (unsigned long)(aeros->nanoseconds() / 1000000);
}

void timer_setup(struct timer_list *timer, void (*function)(struct timer_list *), unsigned int flags)
{
	(void)flags;
	timer->next = 0;
	timer->function = function;
	timer->pending = false;
}

int del_timer(struct timer_list *timer)
{
	for (struct timer_list **link = &timers; *link; link = &(*link)->next) {
		if (*link == timer) {
			*link = timer->next;
			timer->pending = false;
			return 1;
		}
	}
	return 0;
}

int mod_timer(struct timer_list *timer, unsigned long expires)
{
	int was = del_timer(timer);

	timer->expires = expires;
	timer->pending = true;
	timer->next = timers;
	timers = timer;
	return was;
}

void add_timer(struct timer_list *timer)
{
	mod_timer(timer, timer->expires);
}

bool queue_work(struct workqueue_struct *queue, struct work_struct *work)
{
	if (work->pending)
		return false;
	work->queue = queue;
	work->pending = true;
	work->next = 0;
	if (work_tail)
		work_tail->next = work;
	else
		work_head = work;
	work_tail = work;
	return true;
}

void aeros_delayed_fire(struct timer_list *timer)
{
	struct delayed_work *work = container_of(timer, struct delayed_work, timer);

	queue_work(work->work.queue ? work->work.queue : system_wq, &work->work);
}

void aeros_init_delayed_work(struct delayed_work *work, work_func_t func)
{
	INIT_WORK(&work->work, func);
	timer_setup(&work->timer, aeros_delayed_fire, 0);
}

bool queue_delayed_work(struct workqueue_struct *queue, struct delayed_work *work,
			unsigned long delay)
{
	if (work->work.pending || work->timer.pending)
		return false;
	if (!delay)
		return queue_work(queue, &work->work);
	work->work.queue = queue;
	mod_timer(&work->timer, jiffies + delay);
	return true;
}

bool mod_delayed_work(struct workqueue_struct *queue, struct delayed_work *work,
		      unsigned long delay)
{
	bool was = cancel_delayed_work(work);

	queue_delayed_work(queue, work, delay);
	return was;
}

static bool unqueue(struct work_struct *work)
{
	struct work_struct *previous = 0;

	for (struct work_struct *at = work_head; at; previous = at, at = at->next) {
		if (at != work)
			continue;
		if (previous)
			previous->next = at->next;
		else
			work_head = at->next;
		if (work_tail == at)
			work_tail = previous;
		work->pending = false;
		return true;
	}
	return false;
}

bool cancel_work_sync(struct work_struct *work)
{
	return unqueue(work);
}

bool cancel_delayed_work(struct delayed_work *work)
{
	bool timer = del_timer(&work->timer) != 0;

	return unqueue(&work->work) || timer;
}

/* The work that runs now, and the ones that wait for something below it. */
struct active_work {
	struct work_struct *work;
	struct workqueue_struct *queue;
	struct active_work *outer;
};
static struct active_work *active;

static struct workqueue_struct *queue_of(struct work_struct *work)
{
	return work->queue ? work->queue : system_wq;
}

static void run_one(struct work_struct *work)
{
	struct active_work entry = { work, queue_of(work), active };

	active = &entry;
	work->func(work);
	active = entry.outer;
}

bool flush_work(struct work_struct *work)
{
	if (!unqueue(work))
		return false;
	run_one(work);
	return true;
}

struct work_struct *current_work(void)
{
	return active ? active->work : NULL;
}

/* The oldest work whose queue has none that runs or waits already. */
static struct work_struct *next_work(void)
{
	for (struct work_struct *work = work_head; work; work = work->next) {
		struct active_work *at = active;

		while (at && at->queue != queue_of(work))
			at = at->outer;
		if (!at)
			return work;
	}
	return NULL;
}

/* A work that waits lets those of other queues run, as Linux's threads do:
 * it may be waiting for one of them. Each queue is active once at most, which
 * keeps its order and bounds the stack. */
static void run_work(void)
{
	struct work_struct *work;
	unsigned int left = 0;

	/* At most as many as were queued before this pass, so work that
	 * requeues itself waits for the next poll. */
	for (work = work_head; work; work = work->next)
		left++;
	while (left-- && (work = next_work())) {
		unqueue(work);
		run_one(work);
	}
}

static struct {
	struct work_struct waiter, later, other;
	bool other_ran, later_ran, crossed, ordered;
} trial;

static void trial_wait(struct work_struct *work)
{
	(void)work;
	trial.crossed = wait_event_timeout(0, trial.other_ran, 50) != 0;
	trial.ordered = !trial.later_ran;
}

static void trial_later(struct work_struct *work)
{
	(void)work;
	trial.later_ran = true;
}

static void trial_other(struct work_struct *work)
{
	(void)work;
	trial.other_ran = true;
}

/* A waiting work must not hold up another queue, nor be overtaken in its own. */
void aeros_queue_selftest(void)
{
	struct workqueue_struct *first = alloc_ordered_workqueue("trial-first", 0);
	struct workqueue_struct *second = alloc_ordered_workqueue("trial-second", 0);
	bool verified;

	INIT_WORK(&trial.waiter, trial_wait);
	INIT_WORK(&trial.later, trial_later);
	INIT_WORK(&trial.other, trial_other);
	queue_work(first, &trial.waiter);
	queue_work(first, &trial.later);
	queue_work(second, &trial.other);
	run_work();
	run_work();
	verified = trial.crossed && trial.ordered && trial.later_ran;
	printk("AEROS_DRIVER_QUEUE crossed=%d ordered=%d later=%d verified=%s\n", trial.crossed, trial.ordered,
	       trial.later_ran, verified ? "true" : "false");
	kfree(first);
	kfree(second);
}

void flush_workqueue(struct workqueue_struct *queue)
{
	(void)queue;
	run_work();
}

struct workqueue_struct *alloc_workqueue(const char *name, unsigned int flags, int max_active, ...)
{
	struct workqueue_struct *queue = kzalloc(sizeof(*queue), GFP_KERNEL);

	(void)flags;
	(void)max_active;
	if (queue)
		queue->name = name;
	return queue;
}

static void run_timers(void)
{
	unsigned long now = jiffies;
	unsigned int left = 0;

	for (struct timer_list *at = timers; at; at = at->next)
		left += time_after_eq(now, at->expires);
	/* One at a time, oldest first: each may set or stop any other. */
	while (left--) {
		struct timer_list **due = 0, *timer;

		for (struct timer_list **link = &timers; *link; link = &(*link)->next)
			if (time_after_eq(now, (*link)->expires))
				due = link;
		if (!due)
			break;
		timer = *due;
		*due = timer->next;
		timer->next = 0;
		timer->pending = false;
		timer->function(timer);
	}
}

int request_irq(unsigned int irq, irq_handler_t handler, unsigned long flags, const char *name,
		void *data)
{
	(void)flags;
	(void)name;
	for (int i = 0; i < MAX_IRQS; i++) {
		if (!irqs[i].handler) {
			irqs[i].irq = irq;
			irqs[i].handler = handler;
			irqs[i].data = data;
			return 0;
		}
	}
	return -EBUSY;
}

void free_irq(unsigned int irq, void *data)
{
	for (int i = 0; i < MAX_IRQS; i++)
		if (irqs[i].handler && irqs[i].irq == irq && irqs[i].data == data)
			irqs[i].handler = 0;
}

/* No MSI or INTx delivery yet: every handler is called on each poll and
 * wait step and checks its own device, as on a shared line. */
static void run_irqs(void)
{
	static bool running;

	if (running)
		return;
	running = true;
	for (int i = 0; i < MAX_IRQS; i++)
		if (irqs[i].handler)
			irqs[i].handler((int)irqs[i].irq, irqs[i].data);
	running = false;
}

void aeros_lock_twice(const void *lock)
{
	printk("lock %p taken twice (the Linux side is single-threaded)\n", lock);
}

static struct irq_work *irq_works;
static struct rcu_head *rcu_callbacks;

bool irq_work_queue(struct irq_work *work)
{
	if (work->pending)
		return false;
	work->pending = true;
	work->next = irq_works;
	irq_works = work;
	return true;
}

static void run_irq_works(void)
{
	while (irq_works) {
		struct irq_work *work = irq_works;

		irq_works = work->next;
		work->pending = false;
		work->func(work);
	}
}

void irq_work_sync(struct irq_work *work)
{
	if (work->pending)
		run_irq_works();
}

void call_rcu(struct rcu_head *head, rcu_callback_t func)
{
	head->func = func;
	head->next = rcu_callbacks;
	rcu_callbacks = head;
}

void aeros_kfree_rcu(struct rcu_head *head, unsigned long offset)
{
	call_rcu(head, (rcu_callback_t)offset);
}

static void run_rcu(void)
{
	struct rcu_head *head = rcu_callbacks;

	rcu_callbacks = NULL;
	while (head) {
		struct rcu_head *next = head->next;

		if ((unsigned long)head->func < 4096)
			kfree((char *)head - (unsigned long)head->func);
		else
			head->func(head);
		head = next;
	}
}

void rcu_barrier(void)
{
	while (rcu_callbacks)
		run_rcu();
}

/* One step of a wait: interrupt handlers, timers, and queued work. */
void aeros_wait_step(void)
{
	run_irqs();
	run_irq_works();
	run_timers();
	run_work();
	__asm__ volatile("pause");
}

void aeros_linux_poll(void)
{
	run_irqs();
	run_irq_works();
	run_timers();
	run_work();
	run_rcu();
}

static void hrtimer_fire(struct timer_list *list)
{
	struct hrtimer *timer = container_of(list, struct hrtimer, timer);

	if (timer->function && timer->function(timer) == HRTIMER_RESTART)
		mod_timer(&timer->timer, jiffies + nsecs_to_jiffies(timer->expires > ktime_get() ?
								     timer->expires - ktime_get() : 0));
}

void hrtimer_init(struct hrtimer *timer, int clock_id, enum hrtimer_mode mode)
{
	(void)clock_id;
	(void)mode;
	timer->expires = 0;
	timer->function = NULL;
	timer_setup(&timer->timer, hrtimer_fire, 0);
}

void hrtimer_setup(struct hrtimer *timer, enum hrtimer_restart (*function)(struct hrtimer *), int clock_id,
		   enum hrtimer_mode mode)
{
	hrtimer_init(timer, clock_id, mode);
	timer->function = function;
}

void hrtimer_start(struct hrtimer *timer, ktime_t time, enum hrtimer_mode mode)
{
	ktime_t now = ktime_get();

	timer->expires = (mode & HRTIMER_MODE_REL) ? now + time : time;
	mod_timer(&timer->timer, jiffies + nsecs_to_jiffies(timer->expires > now ? timer->expires - now : 0));
}

int hrtimer_cancel(struct hrtimer *timer)
{
	return del_timer(&timer->timer);
}

u64 hrtimer_forward(struct hrtimer *timer, ktime_t now, ktime_t interval)
{
	u64 overruns = 0;

	if (interval <= 0 || timer->expires > now)
		return 0;
	overruns = (u64)((now - timer->expires) / interval) + 1;
	timer->expires += (ktime_t)overruns * interval;
	return overruns;
}
