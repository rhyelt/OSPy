/* kernel.gui: pixel graphics. Drawing goes to a back buffer; gui.show() puts it on the screen.
 * The screen is the firmware's or a Bochs/VirtualBox adapter on a PC, and QEMU's "ramfb" elsewhere. */
#include "runtime.h"
#include "usb.h" /* PCI */
#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"
#define PC 1
#endif

#define MAXW 1920
#define MAXH 1200
#define GLYPH_W 32
#define GLYPH_H 64
/* The back buffer, and what the screen shows now, so that show() writes only what changed.
   On ramfb the second one is the screen itself. */
static u32 *back, *front;
static i64 room; /* pixels each holds */
static int redraw;
static u64 frame_us = 1000000 / 60, next_frame;
static volatile u32 *screen;
static int width, height;
/* Pixels from one screen row to the next. */
static int stride;
/* The characters 32 to 126: how much of each pixel is ink. */
__attribute__((section(".heap"))) static u8 glyphs[95 * GLYPH_W * GLYPH_H];
static int glyph_w = 8, glyph_h = 16;
/* Where print() writes next. */
static int print_x, print_y;

__attribute__((weak)) void mouse_bounds(int w, int h, int cell_x, int cell_y) { (void)w; (void)h; (void)cell_x; (void)cell_y; }
static void need(const char *file, int line) {
    if (!screen) py_fail("RuntimeError", "call gui.start() first", file, line);
}
static void copy(volatile u32 *to, const u32 *from, u32 words) {
#ifdef PC
    __asm__ volatile("rep movsl" : "+S"(from), "+D"(to), "+c"(words) : : "memory");
#else
    while (words--) *to++ = *from++;
#endif
}
static void spread(u32 *to, u32 c, u32 n) {
#ifdef PC
    __asm__ volatile("rep stosl" : "+D"(to), "+c"(n) : "a"(c) : "memory");
#else
    while (n--) *to++ = c;
#endif
}
/* Puts the changed rows of the back buffer on the screen. */
static void present(void) {
    for (int y = 0; y < height; y++) {
        u32 *row = back + y * width, *seen = front + y * width;
        int x = 0;
        while (!redraw && x < width && row[x] == seen[x]) x++;
        if (x == width) continue;
        copy(screen + y * stride + x, row + x, width - x);
        if (screen != front) copy(seen + x, row + x, width - x);
    }
    redraw = 0;
}
#ifdef PC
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

/* The text font lives in video memory plane 2: restore=0 reads it into `rom` and keeps a copy
   of the whole plane, restore=1 puts the plane back. */
static void font_copy(int restore, u8 (*rom)[16]) {
    __attribute__((section(".heap"))) static u8 plane[256 * 32];
    volatile u8 *mem = (volatile u8 *)0xA0000;
    vga(0x3C4, 2, 0x04); vga(0x3C4, 4, 0x07);
    vga(0x3CE, 4, 0x02); vga(0x3CE, 5, 0x00); vga(0x3CE, 6, 0x04);
    for (int i = 0; i < 256 * 32; i++) if (restore) mem[i] = plane[i]; else plane[i] = mem[i];
    vga(0x3C4, 2, 0x03); vga(0x3C4, 4, 0x03);
    vga(0x3CE, 4, 0x00); vga(0x3CE, 5, 0x10); vga(0x3CE, 6, 0x0E);
    if (rom)
        for (int c = 0; c < 95; c++)
            for (int r = 0; r < 16; r++) rom[c][r] = plane[(c + 32) * 32 + r];
}

#endif
static void default_font(void) {
    glyph_w = 8, glyph_h = 16;
    for (int c = 0; c < 95; c++)
        for (int r = 0; r < 16; r++) {
#ifdef PC
            static u8 rom[95][16]; /* a BIOS machine's own font, read before graphics replace it */
            static int read;
            if (!read && !framebuffer.base) { font_copy(0, rom); read = 1; }
            u8 bits = framebuffer.base ? py_font[c][r] : rom[c][r];
#else
            u8 bits = py_font[c][r];
#endif
            for (int x = 0; x < 8; x++) glyphs[c * 128 + r * 8 + x] = bits & (0x80 >> x) ? 255 : 0;
        }
}
static u32 blend(u32 under, u32 over, u32 a) {
    if (a >= 255) return over;
    u32 rb = ((over & 0xFF00FF) * a + (under & 0xFF00FF) * (255 - a)) >> 8;
    u32 g = ((over & 0x00FF00) * a + (under & 0x00FF00) * (255 - a)) >> 8;
    return (rb & 0xFF00FF) | (g & 0x00FF00);
}
static void glyph(i64 x, i64 y, u8 c, u32 color, int k) {
    if (c < 32 || c > 126) return;
    const u8 *ink = glyphs + (c - 32) * glyph_w * glyph_h;
    for (int r = 0; r < glyph_h; r++)
        for (int i = 0; i < glyph_w; i++) {
            u32 a = *ink++;
            if (!a) continue;
            i64 left = x + i * k, top = y + r * k;
            for (i64 v = top < 0 ? 0 : top; v < top + k && v < height; v++)
                for (i64 u = left < 0 ? 0 : left; u < left + k && u < width; u++)
                    back[v * width + u] = blend(back[v * width + u], color, a);
        }
}
static void fill(i64 x, i64 y, i64 w, i64 h, u32 c);
/* print() and input() while graphics are on: a plain console over whatever is drawn. */
static void print_char(char c) {
    if (c == '\n') print_x = 0, print_y += glyph_h;
    else if (c == '\r') print_x = 0;
    else if (c == '\b') print_x -= print_x >= glyph_w ? glyph_w : 0;
    else if (c == '\t') print_x += glyph_w * (8 - print_x / glyph_w % 8);
    else {
        if (print_x + glyph_w > width) print_x = 0, print_y += glyph_h;
    }
    int bottom = height - height % glyph_h; /* whole lines only, so scrolling cuts none in half */
    if (print_y + glyph_h > bottom) {
        int up = print_y + glyph_h - bottom;
        __builtin_memmove(back, back + (u64)up * width, (u64)(height - up) * width * 4);
        fill(0, height - up, width, up, 0);
        print_y -= up;
        present();
    }
    if ((u8)c < 32) return;
    fill(print_x, print_y, glyph_w, glyph_h, 0);
    glyph(print_x, print_y, c, 0xFFFFFF, 1);
    for (int r = 0; r < glyph_h; r++) {
        u64 at = (u64)(print_y + r) * width + print_x;
        copy(screen + (u64)(print_y + r) * stride + print_x, back + at, glyph_w);
        if (screen != front) copy(front + at, back + at, glyph_w);
    }
    print_x += glyph_w;
}
/* Both buffers, from the heap: they cost nothing until graphics are used. */
static void buffers(int w, int h, const char *file, int line) {
    if ((i64)w * h <= room) return;
    room = 0;
    back = py_alloc_pixels((i64)w * h * 4, file, line);
    front = py_alloc_pixels((i64)w * h * 4, file, line);
    room = (i64)w * h;
}
#ifdef PC
static int saved;
static void text_mode(void) {
    if (!screen) return;
    py_draw_char = 0;
    if (framebuffer.base) text_repaint();
    else {
        dispi(4, 0);
        registers(1);
        font_copy(1, 0);
    }
    screen = 0;
    py_before_crash = 0;
    mouse_bounds(640, 400, 8, 16);
    hw_clear();
}
/* Sets width, height and stride and returns the screen; 0 by 0 asks for all of it. */
static volatile u32 *display(int w, int h, const char *file, int line) {
    if (framebuffer.base) {
        /* UEFI already set the screen up; draw in the middle of it. */
        if (!w) w = framebuffer.width > MAXW ? MAXW : framebuffer.width, h = framebuffer.height > MAXH ? MAXH : framebuffer.height;
        if (framebuffer.bpp != 32 || (u32)w > framebuffer.width || (u32)h > framebuffer.height)
            py_fail("ValueError", "that size does not fit this screen", file, line);
        buffers(w, h, file, line);
        width = w; height = h; stride = framebuffer.pitch / 4;
        text_repaint();
        return (volatile u32 *)framebuffer.base + (framebuffer.height - height) / 2 * stride + (framebuffer.width - width) / 2;
    }
    if (!w) w = 1280, h = 800;
    if (w % 8) py_fail("ValueError", "the width must go in steps of 8", file, line);
    static const struct { u16 vendor, device; u8 bar; } cards[] = {{0x1234, 0x1111, 0x10}, {0x80EE, 0xBEEF, 0x10}, {0x15AD, 0x0405, 0x14}};
    u32 base = 0;
    for (int i = 0; i < 3 && !base; i++) {
        u32 pci = pci_find(cards[i].vendor, cards[i].device);
        if (pci) base = pci_read(pci, cards[i].bar) & ~15u;
    }
    if (!base) py_fail("OSError", "no supported display adapter for graphics", file, line);
    buffers(w, h, file, line);
    if (!saved) { registers(0); saved = 1; }
    default_font(); /* reads the BIOS font while text mode still holds it */
    width = stride = w; height = h;
    dispi(4, 0);
    dispi(1, width); dispi(2, height); dispi(3, 32);
    dispi(4, 0x41); /* enabled, linear frame buffer */
    return (volatile u32 *)(__UINTPTR_TYPE__)base;
}
#else
/* QEMU's "ramfb": a picture in ordinary memory, described to the machine through its fw_cfg device. */
#ifdef __riscv
#define FWCFG 0x10100000UL
#else
#define FWCFG 0x09020000UL
#endif
static u32 cfg(int bytes) {
    u32 v = 0;
    while (bytes--) v = v << 8 | *(volatile u8 *)FWCFG;
    return v;
}
static void cfg_select(u16 key) { *(volatile u16 *)(FWCFG + 8) = __builtin_bswap16(key); }
static int ramfb_key(void) {
    cfg_select(0);
    if (cfg(4) != 0x51454D55) return 0; /* "QEMU" */
    cfg_select(0x19);                   /* the list of files */
    for (u32 n = cfg(4); n--;) {
        cfg(4);
        int key = cfg(2), same = 1;
        cfg(2);
        for (int i = 0; i < 56; i++) {
            char c = cfg(1);
            if (i < 10) same &= c == "etc/ramfb"[i];
        }
        if (same) return key;
    }
    return 0;
}
/* A Bochs display on PCI: QEMU's "bochs-display", and its plain VGA cards. */
static volatile u32 *bochs(int w, int h, const char *file, int line) {
    static volatile u8 *pixels, *regs;
    if (!regs) {
        u32 pci = 0;
        while ((pci = pci_next(0x038000, pci)) && pci_get(pci, 0) != 0x11111234) {}
        if (!pci) { /* the VGA cards are of another class */
            while ((pci = pci_next(0x030000, pci)) && pci_get(pci, 0) != 0x11111234) {}
        }
        if (pci) pixels = pci_memory(pci, 0x10), regs = pci_memory(pci, 0x18);
    }
    if (!pixels || !regs) py_fail("OSError", "no display: start QEMU with -device ramfb", file, line);
    if (w % 8) py_fail("ValueError", "the width must go in steps of 8", file, line);
    buffers(w, h, file, line);
    width = stride = w; height = h;
    volatile u16 *dispi = (volatile u16 *)(regs + 0x500);
    dispi[4] = 0;
    dispi[1] = w; dispi[2] = h; dispi[3] = 32;
    dispi[4] = 0x41; /* enabled, linear frame buffer */
    regs[0x400] = 0x20; /* a VGA card shows nothing until this */
    return (volatile u32 *)pixels;
}
static volatile u32 *display(int w, int h, const char *file, int line) {
    if (!w) w = 1280, h = 800;
    int key = ramfb_key();
    if (!key) return bochs(w, h, file, line);
    buffers(w, h, file, line);
    width = stride = w; height = h;
    static struct __attribute__((packed, aligned(8))) { u64 address; u32 fourcc, flags, width, height, stride; } config;
    static volatile struct __attribute__((aligned(8))) { u32 control, length; u64 address; } dma;
    config.address = __builtin_bswap64((__UINTPTR_TYPE__)front);
    config.fourcc = __builtin_bswap32(0x34325258); /* XR24 */
    config.width = __builtin_bswap32(w);
    config.height = __builtin_bswap32(h);
    config.stride = __builtin_bswap32(w * 4);
    dma.control = __builtin_bswap32((u32)key << 16 | 0x18); /* choose it, then write */
    dma.length = __builtin_bswap32(28); /* without the padding at the end */
    dma.address = __builtin_bswap64((__UINTPTR_TYPE__)&config);
    u64 at = (__UINTPTR_TYPE__)&dma;
    __sync_synchronize();
    *(volatile u32 *)(FWCFG + 16) = __builtin_bswap32(at >> 32);
    *(volatile u32 *)(FWCFG + 20) = __builtin_bswap32((u32)at);
    while (__builtin_bswap32(dma.control) & ~1u) {}
    if (dma.control) py_fail("OSError", "the display did not take that size", file, line);
    return front;
}
/* The serial console stays as it was; only the picture stops being drawn on. */
static void text_mode(void) {
    py_draw_char = 0;
    screen = 0;
    mouse_bounds(640, 400, 8, 16);
}
#endif

void k_gui_start(i64 w, i64 h, const char *file, int line) {
    if ((w || h) && (w < 320 || h < 200 || w > MAXW || h > MAXH))
        py_fail("ValueError", "size must be 320x200 to 1920x1200, or 0 for the whole screen", file, line);
    py_draw_char = 0;
    screen = 0;
    volatile u32 *to = display((int)w, (int)h, file, line);
    default_font();
#ifdef PC
    py_before_crash = text_mode; /* crash messages must be readable */
#endif
    screen = to;
    redraw = 1;
    py_draw_char = print_char;
    mouse_bounds(width, height, 1, 1);
    k_gui_clear(0, file, line);
    k_gui_show(file, line);
}
void k_gui_stop(const char *file, int line) { text_mode(); }
void k_gui_show(const char *file, int line) {
    need(file, line);
    /* Hold the frame rate down, sleeping rather than spinning until the next frame is due. */
    while (hw_us() < next_frame) py_wait();
    u64 now = hw_us();
    next_frame = (now - next_frame < frame_us ? next_frame : now) + frame_us;
    present();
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
    spread(back + y * width + x0, c, (u32)(x1 - x0));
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
void k_gui_clear(i64 color, const char *file, int line) {
    need(file, line);
    fill(0, 0, width, height, (u32)color);
    print_x = print_y = 0; /* print() starts again at the top */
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
    i64 top = y0 < y1 ? y0 : y1, bottom = y0 > y1 ? y0 : y1;
    if (y2 < top) top = y2;
    if (y2 > bottom) bottom = y2;
    for (i64 y = top < 0 ? 0 : top; y <= bottom && y < height; y++) {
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
        if (s->data[i] == '\n') { at = x; y += glyph_h * k; continue; }
        if (at < width && y < height) glyph(at, y, s->data[i], (u32)color, k);
        at += glyph_w * k;
    }
}
/* How wide text() draws the longest line, and how tall it draws one. */
i64 k_gui_text_width(const Str *s, i64 scale, const char *file, int line) {
    int k = scale_of(scale, file, line);
    i64 longest = 0, n = 0;
    for (i64 i = 0; i < s->len; i++) {
        n = s->data[i] == '\n' ? 0 : n + 1;
        if (n > longest) longest = n;
    }
    return longest * glyph_w * k;
}
i64 k_gui_text_height(i64 scale, const char *file, int line) { return glyph_h * scale_of(scale, file, line); }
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
/* Pictures already read, until a file changes. */
static struct { const Str *path; u32 *pixels; int w, h; u32 changes; } pictures[16];
static const u32 *picture(const Str *path, int *w, int *h, const char *file, int line) {
    static int next;
    for (int i = 0; i < 16; i++)
        if (pictures[i].path && pictures[i].changes == py_file_changes && !py_str_cmp(pictures[i].path, path)) {
            *w = pictures[i].w, *h = pictures[i].h;
            return pictures[i].pixels;
        }
    u32 *pixels = py_picture(k_fs_read(path, file, line), w, h, file, line);
    /* What is kept stays under 8 MiB, apart from a single larger picture. */
    static i64 kept;
    if (kept + (i64)*w * *h > 2 << 20) {
        __builtin_memset(pictures, 0, sizeof pictures);
        kept = 0;
    }
    kept += (i64)*w * *h;
    int i = next++ % 16;
    pictures[i].path = path, pictures[i].pixels = pixels, pictures[i].w = *w, pictures[i].h = *h, pictures[i].changes = py_file_changes;
    return pixels;
}
/* Draws a PNG or BMP file; see-through parts of a PNG let the drawing below show. */
void k_gui_image(i64 x, i64 y, const Str *path, const char *file, int line) {
    need(file, line);
    sane(x, y, file, line);
    int w, h;
    const u32 *p = picture(path, &w, &h, file, line);
    /* Only the part that lands on the screen. */
    int left = x < 0 ? (int)-x : 0, right = width - x < w ? (int)(width - x) : w;
    /* Row pointers, so that nothing is reloaded or multiplied for each pixel. */
    for (i64 r = y < 0 ? -y : 0; r < h && y + r < height; r++) {
        const u32 *from = p + r * w + left, *end = p + r * w + right;
        for (u32 *to = back + (y + r) * width + x + left; from < end; from++, to++) {
            u32 q = *from, a = q >> 24;
            if (a == 255) *to = q & 0xFFFFFF;
            else if (a) *to = blend(*to, q & 0xFFFFFF, a);
        }
    }
}
/* A font is a picture of the characters 32 to 126 in 16 columns and 6 rows. The top left
   pixel is the paper; how far a pixel is from it is how much ink it has. "" is the built-in one. */
void k_gui_font(const Str *path, const char *file, int line) {
    need(file, line);
    if (!path->len) { default_font(); return; }
    int w, h;
    const u32 *p = picture(path, &w, &h, file, line);
    int gw = w / 16, gh = h / 6;
    if (w % 16 || h % 6 || gw < 1 || gh < 1 || gw > GLYPH_W || gh > GLYPH_H)
        py_fail("ValueError", "a font picture is 16 characters wide and 6 tall, each at most 32 by 64", file, line);
    u32 paper = p[0];
    int most = 1;
#define INK(v) ({ u32 q = (v); int n = 0; for (int s = 0; s < 32; s += 8) { int e = (int)(q >> s & 255) - (int)(paper >> s & 255); if (e < 0) e = -e; if (e > n) n = e; } n; })
    for (int i = 0; i < w * h; i++) if (INK(p[i]) > most) most = INK(p[i]);
    glyph_w = gw, glyph_h = gh;
    for (int c = 0; c < 95; c++)
        for (int r = 0; r < gh; r++)
            for (int i = 0; i < gw; i++) glyphs[(c * gh + r) * gw + i] = INK(p[(c / 16 * gh + r) * w + c % 16 * gw + i]) * 255 / most;
}
i64 k_gui_width(const char *file, int line) { need(file, line); return width; }
i64 k_gui_height(const char *file, int line) { need(file, line); return height; }
