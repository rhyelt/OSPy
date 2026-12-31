/* The screen and keyboard of a machine with a serial console: ARM and RISC-V "virt". */
#include "usb.h"

void serial_put(char c);
int serial_get(void); /* what has arrived, or -1 */

void hw_init(void) { usb_init(); }
/* The serial terminal does the screen work through ANSI escape codes. */
static int column, at_row;
static void emit(const char *s) { while (*s) serial_put(*s++); }
static void number(int n) { if (n >= 10) number(n / 10); serial_put('0' + n % 10); }
void hw_putc(char c) {
    serial_put(c);
    if (py_draw_char) py_draw_char(c);
    if (c == '\n') column = 0, at_row += at_row < 24;
    else if (c == '\b') column -= column > 0;
    else column++;
}
void hw_clear(void) { emit("\033[2J\033[H"); column = at_row = 0; }
void hw_color(int fg, int bg) {
    static const u8 order[8] = {0, 4, 2, 6, 1, 5, 3, 7}; /* VGA order to ANSI order */
    emit("\033["); number((fg & 8 ? 90 : 30) + order[fg & 7]); serial_put(';'); number((bg & 8 ? 100 : 40) + order[bg & 7]); serial_put('m');
}
void hw_goto(int x, int y) { column = x; at_row = y; emit("\033["); number(y + 1); serial_put(';'); number(x + 1); serial_put('H'); }
void hw_cursor(_Bool visible) { emit(visible ? "\033[?25h" : "\033[?25l"); }
int hw_column(void) { return column; }
int hw_row(void) { return at_row; }
char hw_getc(int wait) {
    int c;
    do { /* the serial line and a USB keyboard, whichever speaks first */
        usb_poll();
        int key = kbd_take();
        if (key >= 0) return (char)key;
        c = serial_get();
    } while (c < 0 && wait);
    if (c < 0) return 0;
    if (c == '\r') return '\n';
    if (c == 127) return '\b';
    if (c != 27) return (char)c;
    /* Arrow keys arrive as ESC [ A..D */
    u64 end = hw_us() + 20000;
    int a = -1, b = -1;
    while (hw_us() < end && a < 0) a = serial_get();
    if (a != '[') return 27;
    while (hw_us() < end && b < 0) b = serial_get();
    if (b == 'A') return (char)KEY_UP;
    if (b == 'B') return (char)KEY_DOWN;
    if (b == 'C') return (char)KEY_RIGHT;
    if (b == 'D') return (char)KEY_LEFT;
    return 27;
}
