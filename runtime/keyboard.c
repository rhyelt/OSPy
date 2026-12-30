/* kernel.keyboard: single key presses. */
#include "runtime.h"

static const Str *name(u8 c, const char *file, int line) {
    static const char *const special[] = {"up", "down", "left", "right", "home", "end", "pageup", "pagedown", "insert", "delete",
        "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12"};
    if (c >= KEY_UP && c <= KEY_F12) return py_cstr(special[c - KEY_UP]);
    if (c == '\n') return py_cstr("enter");
    if (c == '\b') return py_cstr("backspace");
    if (c == '\t') return py_cstr("tab");
    if (c == 27) return py_cstr("esc");
    char one = (char)c;
    return py_str_new(&one, 1, file, line);
}
const Str *k_keyboard_key(const char *file, int line) {
    char c;
    while (!(c = hw_getc(py_idle == 0))) py_idle();
    return name((u8)c, file, line);
}
/* "" when no key is waiting. */
const Str *k_keyboard_poll(const char *file, int line) {
    char c = hw_getc(0);
    return c ? name((u8)c, file, line) : py_str_new("", 0, file, line);
}
