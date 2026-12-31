/* kernel.usb: what is plugged in. */
#include "usb.h"

List *k_usb_devices(const char *file, int line) {
    static const char *const kinds[] = {"other", "keyboard", "mouse", "drive", "hub"};
    List *out = py_list(file, line);
    int kind;
    const char *name;
    for (int i = 0; (name = usb_describe(i, &kind)); i++)
        py_append(out, (u64)py_concat(py_concat(py_cstr(kinds[kind]), py_cstr(": "), file, line), py_cstr(name), file, line), file, line);
    return out;
}
