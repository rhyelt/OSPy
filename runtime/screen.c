/* kernel.screen: text screen control. */
#include "runtime.h"

static int color(const Str *s, const char *file, int line) {
    static const char *const names[16] = {"black", "blue", "green", "cyan", "red", "magenta", "brown", "lightgray",
        "gray", "lightblue", "lightgreen", "lightcyan", "lightred", "pink", "yellow", "white"};
    for (int i = 0; i < 16; i++) {
        const char *n = names[i];
        i64 k = 0;
        while (k < s->len && n[k] == s->data[k]) k++;
        if (k == s->len && !n[k]) return i;
    }
    py_fail("ValueError", "unknown color name", file, line);
}
void k_screen_clear(const char *file, int line) { (void)file; (void)line; hw_clear(); }
void k_screen_color(const Str *fg, const Str *bg, const char *file, int line) { hw_color(color(fg, file, line), color(bg, file, line)); }
void k_screen_move(i64 x, i64 y, const char *file, int line) {
    if (x < 0 || x >= 80 || y < 0 || y >= 25) py_fail("ValueError", "the screen is 80 by 25", file, line);
    hw_goto((int)x, (int)y);
}
void k_screen_put(i64 x, i64 y, const Str *s, const char *file, int line) {
    k_screen_move(x, y, file, line);
    con_write(s->data, s->len);
}
i64 k_screen_width(const char *file, int line) { (void)file; (void)line; return 80; }
i64 k_screen_height(const char *file, int line) { (void)file; (void)line; return 25; }
i64 k_screen_x(const char *file, int line) { (void)file; (void)line; return hw_column(); }
i64 k_screen_y(const char *file, int line) { (void)file; (void)line; return hw_row(); }
void k_screen_cursor(_Bool visible, const char *file, int line) { (void)file; (void)line; hw_cursor(visible); }
