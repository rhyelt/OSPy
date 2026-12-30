/* kernel.tasks.exec(path): load a compiled .bin from the disk and run it. */
#include "runtime.h"

extern u8 _prog_start[], _prog_end[];

void k_tasks_exec(const Str *path, const char *file, int line) {
    static int running;
    if (running) py_fail("RuntimeError", "a program is already running", file, line);
    for (u8 *p = _prog_start; p < _prog_end; p++) *p = 0;
    if (!fs_load(path->data, _prog_start, _prog_end - _prog_start, file, line))
        py_fail("OSError", "program is empty", file, line);
#if defined(__x86_64__)
    __asm__ volatile("mfence");
#endif
    running = 1;
    Handler h;
    py_push(&h);
    if (py_setjmp(h.ctx) == 0) {
        ((void (*)(void))(u64)_prog_start)();
        py_pop();
        running = 0;
    } else {
        running = 0;
        py_throw(py_state.exc);
    }
}
