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
/* Pixels from one screen row to the next. */
static int stride;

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
    if (framebuffer.base) text_repaint();
    else {
        dispi(4, 0);
        registers(1);
        font_copy(1);
    }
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
    if (framebuffer.base) {
        /* UEFI already set the screen up; draw in the middle of it. */
        if (framebuffer.bpp != 32 || (u32)w > framebuffer.width || (u32)h > framebuffer.height)
            py_fail("ValueError", "that size does not fit this screen", file, line);
        width = (int)w; height = (int)h; stride = framebuffer.pitch / 4;
        for (int c = 32; c < 127; c++) for (int r = 0; r < 16; r++) font[c * 32 + r] = py_font[c - 32][r];
        text_repaint();
        screen = (volatile u32 *)framebuffer.base + (framebuffer.height - height) / 2 * stride + (framebuffer.width - width) / 2;
    } else {
        static const struct { u16 vendor, device; u8 bar; } cards[] = {{0x1234, 0x1111, 0x10}, {0x80EE, 0xBEEF, 0x10}, {0x15AD, 0x0405, 0x14}};
        u32 base = 0;
        for (int i = 0; i < 3 && !base; i++) {
            u32 pci = pci_find(cards[i].vendor, cards[i].device);
            if (pci) base = pci_read(pci, cards[i].bar) & ~15u;
        }
        if (!base) py_fail("OSError", "no supported display adapter for graphics", file, line);
        if (!saved) { registers(0); font_copy(0); saved = 1; }
        width = stride = (int)w; height = (int)h;
        dispi(4, 0);
        dispi(1, width); dispi(2, height); dispi(3, 32);
        dispi(4, 0x41); /* enabled, linear frame buffer */
        screen = (volatile u32 *)(__UINTPTR_TYPE__)base;
    }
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
        volatile u32 *to = screen + y * stride + x;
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
/* Fills the pixels from x0 up to x1 on one row, as far as they are on the screen. */
static void span(i64 x0, i64 x1, i64 y, u32 c) {
    if (y < 0 || y >= height) return;
    if (x0 < 0) x0 = 0;
    if (x1 > width) x1 = width;
    if (x0 >= x1) return;
    u32 *to = back + y * width + x0, n = (u32)(x1 - x0);
    __asm__ volatile("rep stosl" : "+D"(to), "+c"(n) : "a"(c) : "memory");
}
static void fill(i64 x, i64 y, i64 w, i64 h, u32 c) {
    i64 y1 = y + h > height ? height : y + h;
    for (i64 j = y < 0 ? 0 : y; j < y1; j++) span(x, x + w, j, c);
}
static void sane(i64 a, i64 b, const char *file, int line) {
    if (a < -100000 || a > 100000 || b < -100000 || b > 100000) py_fail("ValueError", "coordinates are far off the screen", file, line);
}
static int scale_of(i64 scale, const char *file, int line) {
    if (scale < 1 || scale > 32) py_fail("ValueError", "scale must be 1 to 32", file, line);
    return (int)scale;
}
void k_gui_pixel(i64 x, i64 y, i64 color, const char *file, int line) { need(file, line); dot(x, y, (u32)color); }
i64 k_gui_get(i64 x, i64 y, const char *file, int line) {
    need(file, line);
    return x >= 0 && y >= 0 && x < width && y < height ? back[y * width + x] & 0xFFFFFF : 0;
}
i64 k_gui_rgb(i64 r, i64 g, i64 b, const char *file, int line) {
    (void)file; (void)line;
    r = r < 0 ? 0 : r > 255 ? 255 : r;
    g = g < 0 ? 0 : g > 255 ? 255 : g;
    b = b < 0 ? 0 : b > 255 ? 255 : b;
    return r << 16 | g << 8 | b;
}
void k_gui_rect(i64 x, i64 y, i64 w, i64 h, i64 color, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    sane(w, h, file, line);
    fill(x, y, w, h, (u32)color);
}
/* The outline of a rectangle. */
void k_gui_frame(i64 x, i64 y, i64 w, i64 h, i64 color, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    sane(w, h, file, line);
    if (w <= 0 || h <= 0) return;
    fill(x, y, w, 1, (u32)color);
    fill(x, y + h - 1, w, 1, (u32)color);
    fill(x, y, 1, h, (u32)color);
    fill(x + w - 1, y, 1, h, (u32)color);
}
void k_gui_clear(i64 color, const char *file, int line) { need(file, line); fill(0, 0, width, height, (u32)color); }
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
static void triangle_edge(i64 ax, i64 ay, i64 bx, i64 by, i64 y, i64 *low, i64 *high) {
    if (y < (ay < by ? ay : by) || y > (ay > by ? ay : by)) return;
    i64 a = ax, b = bx; /* a flat edge covers both ends */
    if (ay != by) a = b = ax + (bx - ax) * (y - ay) / (by - ay);
    if (a < *low) *low = a;
    if (b < *low) *low = b;
    if (a > *high) *high = a;
    if (b > *high) *high = b;
}
/* Filled triangle. */
void k_gui_triangle(i64 x0, i64 y0, i64 x1, i64 y1, i64 x2, i64 y2, i64 color, const char *file, int line) {
    need(file, line);
    sane(x0, y0, file, line);
    sane(x1, y1, file, line);
    sane(x2, y2, file, line);
    for (i64 y = 0; y < height; y++) {
        i64 low = 1000000, high = -1000000;
        triangle_edge(x0, y0, x1, y1, y, &low, &high);
        triangle_edge(x1, y1, x2, y2, y, &low, &high);
        triangle_edge(x2, y2, x0, y0, y, &low, &high);
        if (low <= high) span(low, high + 1, y, (u32)color);
    }
}
static int radius_of(i64 cx, i64 cy, i64 r, const char *file, int line) {
    sane(cx, cy, file, line);
    if (r < 0 || r > 2000) py_fail("ValueError", "radius must be 0 to 2000", file, line);
    return (int)r;
}
/* Filled circle. */
void k_gui_circle(i64 cx, i64 cy, i64 r, i64 color, const char *file, int line) {
    need(file, line);
    int n = radius_of(cx, cy, r, file, line);
    for (int y = -n, x = 0; y <= n; y++) {
        while (x * x + y * y <= n * n) x++;
        while (x * x + y * y > n * n) x--;
        span(cx - x, cx + x + 1, cy + y, (u32)color);
    }
}
/* The outline of a circle. */
void k_gui_ring(i64 cx, i64 cy, i64 r, i64 color, const char *file, int line) {
    need(file, line);
    int x = radius_of(cx, cy, r, file, line), y = 0, err = 1 - x;
    while (x >= y) {
        for (int i = 0; i < 8; i++) {
            int a = i & 4 ? y : x, b = i & 4 ? x : y;
            dot(cx + (i & 1 ? -a : a), cy + (i & 2 ? -b : b), (u32)color);
        }
        y++;
        if (err < 0) err += 2 * y + 1;
        else x--, err += 2 * (y - x) + 1;
    }
}
void k_gui_text(i64 x, i64 y, const Str *s, i64 color, i64 scale, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    int k = scale_of(scale, file, line);
    i64 at = x;
    for (i64 i = 0; i < s->len; i++) {
        if (s->data[i] == '\n') { at = x; y += 16 * k; continue; }
        if (at < width && y < height)
            for (int r = 0; r < 16; r++) {
                u8 bits = font[(u8)s->data[i] * 32 + r];
                for (int c = 0; c < 8; c++) if (bits & (0x80 >> c)) fill(at + c * k, y + r * k, k, k, (u32)color);
            }
        at += 8 * k;
    }
}
/* How wide text() draws the longest line. */
i64 k_gui_text_width(const Str *s, i64 scale, const char *file, int line) {
    int k = scale_of(scale, file, line);
    i64 longest = 0, n = 0;
    for (i64 i = 0; i < s->len; i++) {
        n = s->data[i] == '\n' ? 0 : n + 1;
        if (n > longest) longest = n;
    }
    return longest * 8 * k;
}
/* A picture written as rows of characters: spaces and dots are see-through. */
void k_gui_sprite(i64 x, i64 y, const List *rows, i64 color, i64 scale, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    int k = scale_of(scale, file, line);
    for (i64 r = 0; r < rows->len && y + r * k < height; r++) {
        const Str *row = (const Str *)(__UINTPTR_TYPE__)rows->items[r];
        for (i64 c = 0; c < row->len && x + c * k < width; c++)
            if (row->data[c] != ' ' && row->data[c] != '.') fill(x + c * k, y + r * k, k, k, (u32)color);
    }
}
static u32 le32(const u8 *p) { return p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24; }
/* Draws a 24 or 32 bit uncompressed BMP file. */
void k_gui_image(i64 x, i64 y, const Str *path, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    const Str *data = k_fs_read(path, file, line);
    const u8 *d = (const u8 *)data->data;
    if (data->len < 54 || d[0] != 'B' || d[1] != 'M') py_fail("ValueError", "not a BMP file", file, line);
    u32 start = le32(d + 10), packed = le32(d + 30), bytes = d[28] / 8;
    int w = (int)le32(d + 18), h = (int)le32(d + 22), bottom_up = h > 0;
    if (h < 0) h = -h;
    if ((bytes != 3 && bytes != 4) || d[29] || (packed && !(packed == 3 && bytes == 4)) || w < 1 || h < 1 || w > 8192 || h > 8192)
        py_fail("ValueError", "only 24 or 32 bit uncompressed BMP is supported", file, line);
    u32 stride = (w * bytes + 3) & ~3u;
    if (start > (u64)data->len || (u64)stride * h > (u64)data->len - start) py_fail("ValueError", "BMP file is cut short", file, line);
    for (int r = 0; r < h; r++) {
        const u8 *p = d + start + (u64)stride * (bottom_up ? h - 1 - r : r);
        for (int c = 0; c < w; c++, p += bytes) dot(x + c, y + r, p[0] | p[1] << 8 | p[2] << 16);
    }
}
i64 k_gui_width(const char *file, int line) { need(file, line); return width; }
i64 k_gui_height(const char *file, int line) { need(file, line); return height; }
