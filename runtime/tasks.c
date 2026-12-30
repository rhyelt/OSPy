/* kernel.tasks: cooperative tasks. A task runs until it pauses, sleeps or waits for input. */
#include "runtime.h"

#define TASKS 16
#define STACK (256 * 1024)

static struct Task { Ctx ctx; ExcState exc; void (*fn)(void *); void *arg; int live, waiting; const u8 *low; } task[TASKS + 1];
/* Not in .bss: the collector looks only at the part each live task is using. */
__attribute__((section(".heap"), aligned(16))) static u8 stacks[TASKS][STACK];
static int current; /* 0 is the main program */

static void switch_next(void) {
    int next = current;
    do next = (next + 1) % (TASKS + 1); while (next && !task[next].live);
    if (next == current) return;
    task[current].exc = py_state;
    task[current].low = (const u8 *)__builtin_frame_address(0) - 256;
    if (py_setjmp(task[current].ctx) == 0) {
        current = next;
        py_state = task[next].exc;
        py_longjmp(task[next].ctx);
    }
}

const u8 *py_scan_tasks(const u8 *here, void (*each)(const u8 *, const u8 *)) {
    for (int i = 1; i <= TASKS; i++)
        {
        if (!task[i].live) continue;
        const u8 *low = i == current ? here : task[i].low ? task[i].low : stacks[i - 1] + STACK;
        /* Not on its own stack: it is inside a generator, so look at all of it. */
        if (low < stacks[i - 1] || low > stacks[i - 1] + STACK) low = stacks[i - 1];
        each(low, stacks[i - 1] + STACK);
    }
    return current ? task[0].low : 0;
}

static int all_waiting(void) {
    for (int i = 1; i <= TASKS; i++)
        if (task[i].live && !task[i].waiting) return 0;
    return 1;
}
/* A task with nothing to do yet. The CPU halts only when that is true of all of
   them, once per round (on the main program's turn). */
static void wait_switch(void) {
    task[current].waiting = 1;
    if (!current && all_waiting()) hw_idle();
    switch_next();
    task[current].waiting = 0;
}

static void start(void) {
    task[current].fn(task[current].arg);
    task[current].live = 0;
    switch_next();
    for (;;) {}
}

void k_tasks_spawn(void (*fn)(void *), void *arg, const char *file, int line) {
    for (int i = 1; i <= TASKS; i++) {
        if (task[i].live) continue;
        task[i] = (struct Task){.fn = fn, .arg = arg, .live = 1, .exc.stack = stacks[i - 1]};
        py_start_ctx(task[i].ctx, start, stacks[i - 1] + STACK);
        py_idle = wait_switch;
        return;
    }
    py_fail("RuntimeError", "too many tasks (the limit is 16)", file, line);
}
void k_tasks_pause(const char *file, int line) { (void)file; (void)line; switch_next(); }
void k_tasks_run(const char *file, int line) {
    if (current) py_fail("RuntimeError", "tasks.run() may only be called by the main program", file, line);
    for (;;) {
        int busy = 0;
        for (int i = 1; i <= TASKS; i++) busy |= task[i].live;
        if (!busy) break;
        if (all_waiting()) hw_idle();
        switch_next();
    }
    py_idle = 0;
}
