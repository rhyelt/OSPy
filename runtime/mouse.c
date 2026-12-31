/* kernel.mouse: a PS/2 or USB mouse, polled. */
#include "usb.h"
#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"
extern void (*ps2_mouse)(u8 byte);
void ps2_pump(void);
#endif

static int px = 320, py = 200, buttons, width = 640, height = 400, cx = 8, cy = 16;
static int ready;

/* kernel.gui switches between pixels and text cells. */
void mouse_bounds(int w, int h, int cell_x, int cell_y) {
    width = w; height = h; cx = cell_x; cy = cell_y;
    px = w / 2; py = h / 2;
}

/* A USB mouse moves down where a PS/2 one moves up. */
static void moved(int pressed, int dx, int dy) {
    buttons = pressed;
    px += dx;
    py += dy;
    if (px < 0) px = 0;
    if (py < 0) py = 0;
    if (px >= width) px = width - 1;
    if (py >= height) py = height - 1;
}

#if defined(__x86_64__) || defined(__i386__)
static u8 packet[3];
static int have;
static void byte(u8 b) {
    if (have == 0 && !(b & 8)) return; /* out of step: wait for a first byte */
    packet[have++] = b;
    if (have < 3) return;
    have = 0;
    buttons = packet[0] & 7;
    if (packet[0] & 0xC0) return; /* overflow */
    px += packet[1] - ((packet[0] << 4) & 0x100);
    py -= packet[2] - ((packet[0] << 3) & 0x100);
    if (px < 0) px = 0;
    if (py < 0) py = 0;
    if (px >= width) px = width - 1;
    if (py >= height) py = height - 1;
}

static void wait_in(void) { for (int i = 0; i < 100000 && (inb(0x64) & 2); i++) {} }
static void wait_out(void) { for (int i = 0; i < 100000 && !(inb(0x64) & 1); i++) {} }

static void ps2_start(void) {
    wait_in(); outb(0x64, 0xA8);                  /* enable the mouse port */
    wait_in(); outb(0x64, 0x20); wait_out();
    u8 config = (inb(0x60) & ~0x20) & ~2;         /* clock on, no interrupt */
    wait_in(); outb(0x64, 0x60); wait_in(); outb(0x60, config);
    wait_in(); outb(0x64, 0xD4); wait_in(); outb(0x60, 0xF4); /* start reporting */
    wait_out(); inb(0x60);                        /* acknowledgement */
    ps2_mouse = byte;
}
#endif

static void poll(void) {
    if (!ready) {
#if defined(__x86_64__) || defined(__i386__)
        ps2_start();
#endif
        usb_mouse = moved;
        ready = 1;
    }
#if defined(__x86_64__) || defined(__i386__)
    ps2_pump();
#endif
    usb_poll();
    if (py_idle) py_idle();
}
#define GETTER(name, type, value) type name(const char *file, int line) { (void)file; (void)line; poll(); return value; }
GETTER(k_mouse_x, i64, px / cx)
GETTER(k_mouse_y, i64, py / cy)
GETTER(k_mouse_left, _Bool, buttons & 1)
GETTER(k_mouse_right, _Bool, (buttons & 2) != 0)
GETTER(k_mouse_middle, _Bool, (buttons & 4) != 0)
