#include "runtime.h"

const Str *py_input(const Str *prompt, const char *file, int line) {
    char buf[256]; int n = 0;
    con_write(prompt->data, prompt->len);
    hw_typing(1);
    for (;;) {
        char c = hw_getc(py_idle == 0);
        if (!c) { py_idle(); continue; }
        if (c == '\n') break;
        if (c == '\b') { if (n) { n--; con_puts("\b \b"); } }
        else if ((u8)c >= 32 && (u8)c < 127 && n < 256) { buf[n++] = c; con_putc(c); }
    }
    hw_typing(-1);
    con_putc('\n');
    return py_str_new(buf, n, file, line);
}
