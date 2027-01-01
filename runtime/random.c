/* kernel.random: splitmix64, seeded from the clock. Not for secrets. */
#include "runtime.h"

static u64 state;
static int seeded;

static u64 next(void) {
    if (!seeded) {
        seeded = 1;
        state = (u64)hw_epoch() * 0x9E3779B97F4A7C15ULL + hw_us();
#if defined(__x86_64__) || defined(__i386__)
        state ^= __builtin_ia32_rdtsc();
#endif
    }
    u64 z = state += 0x9E3779B97F4A7C15ULL;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}
/* 0 to n-1, each as likely; n of 0 means any 64-bit number. */
static u64 below(u64 n) {
    if (!n) return next();
    u64 skip = -n % n, v;
    while ((v = next()) < skip) {}
    return v % n;
}
static double unit(void) { return (double)(next() >> 11) * (1.0 / 9007199254740992.0); }

void k_random_seed(i64 n, const char *file, int line) { seeded = 1; state = (u64)n; }
double k_random_random(const char *file, int line) { return unit(); }
double k_random_uniform(double a, double b, const char *file, int line) { return a + (b - a) * unit(); }
i64 k_random_randint(i64 a, i64 b, const char *file, int line) {
    if (a > b) py_fail("ValueError", "empty range for randint()", file, line);
    return (i64)((u64)a + below((u64)b - (u64)a + 1));
}
i64 k_random_randrange(i64 start, i64 stop, i64 step, const char *file, int line) {
    if (stop == -9223372036854775807LL - 1) stop = start, start = 0; /* only one number given */
    if (!step) py_fail("ValueError", "zero step for randrange()", file, line);
    u64 width = step > 0 ? (u64)stop - (u64)start : (u64)start - (u64)stop;
    u64 by = step > 0 ? (u64)step : -(u64)step;
    if (step > 0 ? start >= stop : start <= stop) py_fail("ValueError", "empty range for randrange()", file, line);
    u64 count = (width - 1) / by + 1;
    return (i64)((u64)start + below(count) * (u64)step);
}
static i64 pick(i64 n, const char *file, int line) {
    if (!n) py_fail("IndexError", "Cannot choose from an empty sequence", file, line);
    return (i64)below(n);
}
u64 k_random_choice(const List *l, const char *file, int line) { return l->items[pick(l->len, file, line)]; }
const Str *k_random_letter(const Str *s, const char *file, int line) { return py_index(s, pick(s->len, file, line), file, line); }
static void swap(u64 *items, i64 a, i64 b) { u64 t = items[a]; items[a] = items[b]; items[b] = t; }
void k_random_shuffle(List *l, const char *file, int line) {
    for (i64 i = l->len - 1; i > 0; i--) swap(l->items, i, below(i + 1));
}
List *k_random_sample(const List *l, i64 k, const char *file, int line) {
    if (k < 0 || k > l->len) py_fail("ValueError", "sample larger than population or is negative", file, line);
    List *out = py_list_slice(l, 0, l->len, file, line);
    for (i64 i = 0; i < k; i++) swap(out->items, i, i + below(l->len - i));
    out->len = k;
    return out;
}
