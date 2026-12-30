/* Generators: each runs on a stack of its own, and `yield` switches back to
   whoever asked for the next value. */
#include "runtime.h"

#define STACK (48 * 1024)

struct Gen {
    Ctx in, out;
    ExcState exc, caller;
    void (*body)(Gen *);
    int state; /* NEW, PAUSED, RUNNING or DONE */
    u64 value;
    u64 *args;
    _Bool failed;
    u8 stack[STACK] __attribute__((aligned(16)));
};
enum { NEW, PAUSED, RUNNING, DONE };
static Gen *starting;

Gen *py_gen(void (*body)(Gen *), int args, const char *file, int line) {
    Gen *g = py_alloc(sizeof(Gen), file, line);
    g->body = body;
    g->args = py_alloc(args * 8 + 8, file, line);
    g->exc.stack = g->stack;
    return g;
}
u64 *py_gen_args(Gen *g) { return g->args; }
u64 py_gen_value(const Gen *g) { return g->value; }

/* The bottom frame of a generator's stack. An exception that gets this far is
   carried back to the caller. */
static void enter(void) {
    Gen *g = starting;
    Handler h;
    py_push(&h);
    if (py_setjmp(h.ctx) == 0) {
        g->body(g);
        py_pop();
    } else g->failed = 1;
    g->exc = py_state;
    g->state = DONE;
    py_longjmp(g->out);
}

/* Runs to the next `yield`. 0 when there are no more values. */
_Bool py_next(Gen *g, const char *file, int line) {
    if (g->state == DONE) return 0;
    if (g->state == RUNNING) py_fail("ValueError", "generator already executing", file, line);
    g->caller = py_state;
    if (py_setjmp(g->out) == 0) {
        int fresh = g->state == NEW;
        g->state = RUNNING;
        py_state = g->exc;
        if (fresh) {
            py_state.depth = g->caller.depth;
            starting = g;
            py_start_ctx(g->in, enter, g->stack + STACK);
        }
        py_longjmp(g->in);
    }
    Exc raised = g->exc.exc;
    py_state = g->caller;
    if (g->failed) {
        g->failed = 0;
        py_throw(raised);
    }
    return g->state != DONE;
}

void py_yield(Gen *g, u64 value) {
    g->value = value;
    g->exc = py_state;
    g->state = PAUSED;
    if (py_setjmp(g->in) == 0) py_longjmp(g->out);
}
