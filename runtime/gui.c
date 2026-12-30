/* kernel.gui: pixel graphics on the Bochs/VirtualBox display adapter.
 * Drawing goes to a back buffer; gui.show() puts it on the screen. */
#include "x86_io.h"

#define MAXW 1280
#define MAXH 1024
__attribute__((section(".heap"), aligned(16))) static u32 back[MAXW * MAXH];
/* What the screen currently shows, so show() writes only the rows that changed. */
__attribute__((section(".heap"), aligned(16))) static u32 front[MAXW * MAXH];
static int redraw;
static u64 frame_us = 1000000 / 60, next_frame;
__attribute__((section(".heap"))) static u8 font[256 * 32];
static volatile u32 *screen;
static int width, height, saved;

__attribute__((weak)) void mouse_bounds(int w, int h, int cell_x, int cell_y) { (void)w; (void)h; (void)cell_x; (void)cell_y; }

static void dispi(u16 reg, u16 value) { outw(0x1CE, reg); outw(0x1CF, value); }
static void vga(u16 port, u8 index, u8 value) { outb(port, index); outb(port + 1, value); }

/* Text mode is a set of VGA registers, which switching to graphics overwrites. */
static u8 misc, seq[5], crtc[25], gfx[9], attr[21];

static u8 vga_get(u16 port, u8 index) { outb(port, index); return inb(port + 1); }

static void registers(int restore) {
    if (!restore) {
        misc = inb(0x3CC);
        for (int i = 0; i < 5; i++) seq[i] = vga_get(0x3C4, i);
        for (int i = 0; i < 25; i++) crtc[i] = vga_get(0x3D4, i);
        for (int i = 0; i < 9; i++) gfx[i] = vga_get(0x3CE, i);
        for (int i = 0; i < 21; i++) { inb(0x3DA); outb(0x3C0, i); attr[i] = inb(0x3C1); }
    } else {
        outb(0x3C2, misc);
        for (int i = 0; i < 5; i++) vga(0x3C4, i, seq[i]);
        vga(0x3D4, 0x11, crtc[0x11] & 0x7F); /* unlock the first CRTC registers */
        for (int i = 0; i < 25; i++) vga(0x3D4, i, crtc[i]);
        for (int i = 0; i < 9; i++) vga(0x3CE, i, gfx[i]);
        for (int i = 0; i < 21; i++) { inb(0x3DA); outb(0x3C0, i); outb(0x3C0, attr[i]); }
    }
    inb(0x3DA);
    outb(0x3C0, 0x20); /* turn the picture back on */
}

/* The text font lives in video memory plane 2; keep a copy to draw with and to restore. */
static void font_copy(int restore) {
    volatile u8 *mem = (volatile u8 *)0xA0000;
    vga(0x3C4, 2, 0x04); vga(0x3C4, 4, 0x07);
    vga(0x3CE, 4, 0x02); vga(0x3CE, 5, 0x00); vga(0x3CE, 6, 0x04);
    for (int i = 0; i < 256 * 32; i++) if (restore) mem[i] = font[i]; else font[i] = mem[i];
    vga(0x3C4, 2, 0x03); vga(0x3C4, 4, 0x03);
    vga(0x3CE, 4, 0x00); vga(0x3CE, 5, 0x10); vga(0x3CE, 6, 0x0E);
}

static void text_mode(void) {
    if (!screen) return;
    dispi(4, 0);
    registers(1);
    font_copy(1);
    screen = 0;
    py_before_crash = 0;
    mouse_bounds(640, 400, 8, 16);
    hw_clear();
}
static void need(const char *file, int line) {
    if (!screen) py_fail("RuntimeError", "call gui.start() first", file, line);
}

void k_gui_start(i64 w, i64 h, const char *file, int line) {
    if (w < 320 || h < 200 || w > MAXW || h > MAXH || w % 8) py_fail("ValueError", "size must be 320x200 to 1280x1024, width in steps of 8", file, line);
    static const struct { u16 vendor, device; u8 bar; } cards[] = {{0x1234, 0x1111, 0x10}, {0x80EE, 0xBEEF, 0x10}, {0x15AD, 0x0405, 0x14}};
    u32 base = 0;
    for (int i = 0; i < 3 && !base; i++) {
        u32 pci = pci_find(cards[i].vendor, cards[i].device);
        if (pci) base = pci_read(pci, cards[i].bar) & ~15u;
    }
    if (!base) py_fail("OSError", "no supported display adapter for graphics", file, line);
    if (!saved) { registers(0); font_copy(0); saved = 1; }
    width = (int)w; height = (int)h;
    dispi(4, 0);
    dispi(1, width); dispi(2, height); dispi(3, 32);
    dispi(4, 0x41); /* enabled, linear frame buffer */
    screen = (volatile u32 *)(__UINTPTR_TYPE__)base;
    redraw = 1;
    py_before_crash = text_mode; /* crash messages must be readable */
    mouse_bounds(width, height, 1, 1);
    k_gui_clear(0, file, line);
    k_gui_show(file, line);
}
void k_gui_stop(const char *file, int line) { (void)file; (void)line; text_mode(); }
void k_gui_show(const char *file, int line) {
    need(file, line);
    /* Hold the frame rate down, sleeping rather than spinning until the next frame is due. */
    while (hw_us() < next_frame) py_wait();
    u64 now = hw_us();
    next_frame = (now - next_frame < frame_us ? next_frame : now) + frame_us;
    for (int y = 0; y < height; y++) {
        u32 *row = back + y * width, *seen = front + y * width;
        int x = 0;
        while (!redraw && x < width && row[x] == seen[x]) x++;
        if (x == width) continue;
        u32 words = width - x;
        const u32 *from = row + x;
        volatile u32 *to = screen + y * width + x;
        for (int i = x; i < width; i++) seen[i] = row[i];
        __asm__ volatile("rep movsl" : "+S"(from), "+D"(to), "+c"(words) : : "memory");
    }
    redraw = 0;
}
void k_gui_fps(i64 limit, const char *file, int line) {
    if (limit < 0 || limit > 1000) py_fail("ValueError", "fps must be 0 (no limit) to 1000", file, line);
    frame_us = limit ? 1000000 / limit : 0;
    next_frame = 0;
}
static void dot(i64 x, i64 y, u32 c) { if (x >= 0 && y >= 0 && x < width && y < height) back[y * width + x] = c; }
void k_gui_pixel(i64 x, i64 y, i64 color, const char *file, int line) { need(file, line); dot(x, y, (u32)color); }
void k_gui_rect(i64 x, i64 y, i64 w, i64 h, i64 color, const char *file, int line) {
    need(file, line);
    i64 x1 = x + w > width ? width : x + w, y1 = y + h > height ? height : y + h;
    for (i64 j = y < 0 ? 0 : y; j < y1; j++)
        for (i64 i = x < 0 ? 0 : x; i < x1; i++) back[j * width + i] = (u32)color;
}
void k_gui_clear(i64 color, const char *file, int line) { need(file, line); k_gui_rect(0, 0, width, height, color, file, line); }
static void sane(i64 a, i64 b, const char *file, int line) {
    if (a < -100000 || a > 100000 || b < -100000 || b > 100000) py_fail("ValueError", "coordinates are far off the screen", file, line);
}
void k_gui_line(i64 x0, i64 y0, i64 x1, i64 y1, i64 color, const char *file, int line) {
    need(file, line);
    sane(x0, y0, file, line);
    sane(x1, y1, file, line);
    int x = (int)x0, y = (int)y0;
    int dx = x1 > x0 ? (int)(x1 - x0) : (int)(x0 - x1), dy = y1 > y0 ? (int)(y0 - y1) : (int)(y1 - y0);
    int sx = x0 < x1 ? 1 : -1, sy = y0 < y1 ? 1 : -1, err = dx + dy;
    for (;;) {
        dot(x, y, (u32)color);
        if (x == x1 && y == y1) break;
        int e = 2 * err;
        if (e >= dy) err += dy, x += sx;
        if (e <= dx) err += dx, y += sy;
    }
}
/* Filled circle. */
void k_gui_circle(i64 cx, i64 cy, i64 r, i64 color, const char *file, int line) {
    need(file, line);
    sane(cx, cy, file, line);
    if (r < 0 || r > 2000) py_fail("ValueError", "radius must be 0 to 2000", file, line);
    int n = (int)r;
    for (int y = -n; y <= n; y++)
        for (int x = -n; x <= n; x++)
            if (x * x + y * y <= n * n) dot(cx + x, cy + y, (u32)color);
}
void k_gui_text(i64 x, i64 y, const Str *s, i64 color, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    for (i64 i = 0; i < s->len; i++)
        for (int r = 0; r < 16; r++) {
            u8 bits = font[(u8)s->data[i] * 32 + r];
            for (int c = 0; c < 8; c++) if (bits & (0x80 >> c)) dot(x + i * 8 + c, y + r, (u32)color);
        }
}
i64 k_gui_width(const char *file, int line) { need(file, line); return width; }
i64 k_gui_height(const char *file, int line) { need(file, line); return height; }
