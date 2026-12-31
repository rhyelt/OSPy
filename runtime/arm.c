/* ARM "virt", 32 and 64-bit: PL011 serial console, PL031 clock, generic timer. */
#include "usb.h"

#define UART ((volatile u32 *)0x09000000)
void hw_init(void) { usb_init(); }
static void raw_put(char c) { while (UART[6] & (1 << 5)) {} UART[0] = (u8)c; }

/* The serial terminal does the screen work through ANSI escape codes. */
static int column, at_row;
static void emit(const char *s) { while (*s) raw_put(*s++); }
static void number(int n) { if (n >= 10) number(n / 10); raw_put('0' + n % 10); }
void hw_putc(char c) {
    raw_put(c);
    if (c == '\n') column = 0, at_row += at_row < 24;
    else if (c == '\b') column -= column > 0;
    else column++;
}
void hw_clear(void) { emit("\033[2J\033[H"); column = at_row = 0; }
void hw_color(int fg, int bg) {
    static const u8 order[8] = {0, 4, 2, 6, 1, 5, 3, 7}; /* VGA order to ANSI order */
    emit("\033["); number((fg & 8 ? 90 : 30) + order[fg & 7]); raw_put(';'); number((bg & 8 ? 100 : 40) + order[bg & 7]); raw_put('m');
}
void hw_goto(int x, int y) { column = x; at_row = y; emit("\033["); number(y + 1); raw_put(';'); number(x + 1); raw_put('H'); }
void hw_cursor(_Bool visible) { emit(visible ? "\033[?25h" : "\033[?25l"); }
int hw_column(void) { return column; }
int hw_row(void) { return at_row; }
static int next_raw(int wait);
char hw_getc(int wait) {
    int c;
    do { /* the serial line and a USB keyboard, whichever speaks first */
        usb_poll();
        int key = kbd_take();
        if (key >= 0) return (char)key;
        c = next_raw(0);
    } while (c < 0 && wait);
    if (c < 0) return 0;
    if (c == '\r') return '\n';
    if (c == 127) return '\b';
    if (c != 27) return (char)c;
    /* Arrow keys arrive as ESC [ A..D */
    u64 end = hw_us() + 20000;
    int a = -1, b = -1;
    while (hw_us() < end && a < 0) a = next_raw(0);
    if (a != '[') return 27;
    while (hw_us() < end && b < 0) b = next_raw(0);
    if (b == 'A') return (char)KEY_UP;
    if (b == 'B') return (char)KEY_DOWN;
    if (b == 'C') return (char)KEY_RIGHT;
    if (b == 'D') return (char)KEY_LEFT;
    return 27;
}
static int next_raw(int wait) {
    do {
        if (!(UART[6] & (1 << 4))) return (u8)UART[0];
    } while (wait);
    return -1;
}
u64 hw_us(void) {
    u64 n, f;
#ifdef __aarch64__
    __asm__ volatile("isb; mrs %0, cntpct_el0" : "=r"(n));
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(f));
#else
    u32 hz;
    __asm__ volatile("isb; mrrc p15, 0, %Q0, %R0, c14" : "=r"(n));
    __asm__ volatile("mrc p15, 0, %0, c14, c0, 0" : "=r"(hz));
    f = hz;
#endif
    return n / f * 1000000 + n % f * 1000000 / f;
}
i64 hw_epoch(void) { return *(volatile u32 *)0x09010000; }
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("wfe"); }
