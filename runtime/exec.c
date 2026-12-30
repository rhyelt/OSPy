/* run(path): load a compiled .bin from the filesystem and run it. Every .bin is
   linked for its own slot, so programs can run one another. */
#include "runtime.h"

extern u8 _prog_start[], _prog_end[];
extern const u32 py_build_id;

#define DEPTH 32
static const u8 *active[DEPTH];
static int depth;

void py_run(const Str *path, const char *file, int line) {
    const Str *bin = k_fs_read(path, file, line);
    const u8 *d = (const u8 *)bin->data;
    u32 magic = 0, build = 0;
    u64 at = 0;
    if (bin->len >= 16) {
        __builtin_memcpy(&magic, d, 4);
        __builtin_memcpy(&build, d + 4, 4);
        __builtin_memcpy(&at, d + 8, 8);
    }
    if (magic != 0x5950534F) py_fail("OSError", "not a compiled .bin file", file, line);
    u8 *to = (u8 *)(__UINTPTR_TYPE__)at;
    i64 size = bin->len - 16;
    if (build != py_build_id || to < _prog_start || to + size > _prog_end)
        py_fail("OSError", "this .bin belongs to another build of the OS", file, line);
    for (int i = 0; i < depth; i++)
        if (active[i] == to) py_fail("RuntimeError", "this program is already running", file, line);
    if (depth == DEPTH) py_fail("RecursionError", "too many programs running inside each other", file, line);
    __builtin_memcpy(to, d + 16, size);
#if defined(__x86_64__)
    __asm__ volatile("mfence");
#elif defined(__aarch64__)
    __asm__ volatile("dsb ish; ic iallu; dsb ish; isb");
#elif defined(__arm__)
    __asm__ volatile("dsb; mcr p15, 0, %0, c7, c5, 0; dsb; isb" : : "r"(0));
#elif defined(__riscv)
    __asm__ volatile("fence.i");
#endif
    active[depth++] = to;
    Handler h;
    py_push(&h);
    if (py_setjmp(h.ctx) == 0) {
        ((void (*)(void))to)();
        py_pop();
        depth--;
    } else {
        depth--;
        py_throw(py_state.exc);
    }
}
