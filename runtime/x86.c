/* x86-64: VGA text screen and serial port, PS/2 keyboard, CMOS clock, TSC timer. */
#include "x86_io.h"
#include "usb.h"
#include "disk.h"

/* The VGA text buffer, or on a picture screen a buffer of our own that is drawn from. */
static volatile u16 *VGA = (volatile u16 *)0xB8000;
Framebuffer framebuffer;
u32 acpi_rsdt, py_volume, py_volume_end;
int py_uefi;
u64 py_efi_system;
static int row, col, ink = 7, paper = 0;
/* The cursor shows only while input() waits, or after screen.cursor(True). */
static int cursor_on, typing;
void (*ps2_mouse)(u8 byte); /* set by kernel.mouse */
static u64 tsc_per_us, tsc_start;
static void move_cursor(void);
/* The text buffer holds many screens; scrolling just moves where the card starts reading. */
#define CELLS 16384
static int origin, batching;
#define CELL(at) VGA[origin + (at)]
static void set_origin(int o) {
    origin = o;
    outb(0x3D4, 0x0C); outb(0x3D5, o >> 8);
    outb(0x3D4, 0x0D); outb(0x3D5, o & 255);
}

/* What each place on the picture screen shows now: the cell, and whether the cursor is on it. */
static u32 shown[80 * 25];
__attribute__((section(".heap"), aligned(16))) static u16 cells[CELLS];

/* Draws the cells that changed since the last time. */
static void paint(int cursor) {
    static const u32 rgb[16] = {0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA,
        0x555555, 0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF};
    int scale = framebuffer.width / 640 < framebuffer.height / 400 ? framebuffer.width / 640 : framebuffer.height / 400;
    int bytes = framebuffer.bpp / 8;
    u8 *corner = framebuffer.base + (framebuffer.height - 400 * scale) / 2 * framebuffer.pitch + (framebuffer.width - 640 * scale) / 2 * bytes;
    for (int at = 0; at < 80 * 25; at++) {
        u16 cell = CELL(at);
        u32 want = cell | (u32)(at == cursor) << 16 | 1u << 17;
        if (shown[at] == want) continue;
        shown[at] = want;
        u8 c = cell & 255;
        u32 ink_rgb = rgb[cell >> 8 & 15], paper_rgb = rgb[cell >> 12];
        for (int y = 0; y < 16 * scale; y++) {
            u8 bits = c >= 32 && c < 127 ? py_font[c - 32][y / scale] : 0;
            if (at == cursor && y / scale >= 14) bits = 0xFF;
            u8 *to = corner + (u64)(at / 80 * 16 * scale + y) * framebuffer.pitch + at % 80 * 8 * scale * bytes;
            for (int x = 0; x < 8 * scale; x++, to += bytes) {
                u32 color = bits & 0x80 >> x / scale ? ink_rgb : paper_rgb;
                to[0] = color; to[1] = color >> 8; to[2] = color >> 16;
                if (bytes == 4) to[3] = 0;
            }
        }
    }
}

static void blank_picture(void) {
    __builtin_memset(framebuffer.base, 0, (u64)framebuffer.pitch * framebuffer.height);
    __builtin_memset(shown, 0, sizeof shown);
}

static const u32 *memory_map;

/* The memory after the kernel that nothing else is in: the first stretch with room for
   `*bytes`, else the largest. What GRUB put there (its notes, and the installer's disk image)
   is stepped over. */
u8 *hw_heap(u64 *bytes) {
    extern u32 py_boot_info;
    extern u8 _image_end[];
    const u8 *info = (const u8 *)(__UINTPTR_TYPE__)py_boot_info;
    u64 at = ((__UINTPTR_TYPE__)_image_end + 4095) & ~4095ULL, want = *bytes, best = 0, most = 0;
    while (most < want) {
        u64 end = 0, next = 0xFFFFFFFF;
        for (u32 i = 16; memory_map && i + memory_map[2] <= memory_map[1]; i += memory_map[2]) {
            const u32 *e = memory_map + i / 4; /* base, length, kind */
            u64 base = e[0] | (u64)e[1] << 32, top = base + (e[2] | (u64)e[3] << 32);
            if (e[4] != 1) continue;
            if (base <= at && at < top) end = top < 0xFFFFFFFF ? top : 0xFFFFFFFF;
            else if (base > at && base < next) next = base;
        }
        u64 from = end, to = end;
        if (end) { /* the lowest thing in the way */
            u64 start = (__UINTPTR_TYPE__)info, stop = start + *(const u32 *)info;
            if (stop > at && start < from) from = start, to = stop;
            for (u32 i = 8; i + 8 <= *(const u32 *)info;) {
                const u32 *tag = (const u32 *)(info + i);
                if (!tag[0]) break;
                if (tag[0] == 3 && tag[3] > at && tag[2] < from) from = tag[2], to = tag[3];
                i += (tag[1] + 7) & ~7u;
            }
        } else if (next != 0xFFFFFFFF) to = next;
        else break;
        if (from > at && from - at > most) best = at, most = from - at;
        at = (to + 4095) & ~4095ULL;
    }
    if (most < 1 << 20) hw_halt();
    *bytes = most < want ? most : want;
    return (u8 *)(__UINTPTR_TYPE__)best;
}

/* GRUB says what kind of screen it set up. */
static void find_screen(void) {
    extern u32 py_boot_info;
    const u8 *info = (const u8 *)(__UINTPTR_TYPE__)py_boot_info;
    if (!info) return;
    for (u32 at = 8; at + 8 <= *(const u32 *)info;) {
        const u32 *tag = (const u32 *)(info + at);
        if (!tag[0]) break;
        if (tag[0] == 8) {
            u64 base = tag[2] | (u64)tag[3] << 32;
            u8 bpp = info[at + 28], type = info[at + 29];
            if (type == 1 && base >> 32 == 0 && tag[5] >= 640 && tag[6] >= 400 && (bpp == 32 || bpp == 24)) {
                framebuffer = (Framebuffer){(u8 *)(__UINTPTR_TYPE__)base, tag[5], tag[6], tag[4], bpp};
                VGA = cells;
            }
        }
        if (tag[0] == 1) { /* the command line: "nousb" leaves USB to the firmware */
            for (const char *c = (const char *)(tag + 2); *c; c++)
                if (c[0] == 'n' && c[1] == 'o' && c[2] == 'u' && c[3] == 's' && c[4] == 'b') usb_off = 1;
        }
        if (tag[0] == 6) memory_map = tag;
        if (tag[0] == 3 && !py_volume) py_volume = tag[2], py_volume_end = tag[3];
        if (tag[0] == 11 || tag[0] == 12) py_uefi = 1; /* the firmware's table */
        if (tag[0] == 12) py_efi_system = tag[2] | (u64)tag[3] << 32;
        /* A copy of the ACPI root pointer, old or new style. */
        if (tag[0] == 14 || tag[0] == 15) acpi_rsdt = tag[2 + 4];
        at += (tag[1] + 7) & ~7u;
    }
}

static u64 rdtsc(void) { u32 lo, hi; __asm__ volatile("rdtsc" : "=a"(lo), "=d"(hi)); return (u64)hi << 32 | lo; }

/* A 1 kHz timer exists only to wake the CPU from `hlt`. Interrupts stay off
   except inside hw_idle(), so nothing else ever has to expect one. */
void irq_timer(void);
void irq_spurious(void);
#ifdef __x86_64__
__asm__(".text\nirq_timer: push %rax\n mov $0x20, %al\n out %al, $0x20\n pop %rax\n iretq\nirq_spurious: iretq\n");
typedef struct { u16 low, cs; u8 ist, type; u16 mid; u32 high, zero; } Gate;
#else
__asm__(".text\nirq_timer: push %eax\n mov $0x20, %al\n out %al, $0x20\n pop %eax\n iret\nirq_spurious: iret\n");
typedef struct { u16 low, cs; u8 zero, type; u16 mid; } Gate;
#endif
static Gate idt[48];

static void gate(int n, void (*handler)(void)) {
    unsigned long at = (unsigned long)handler;
    u16 cs;
    __asm__ volatile("mov %%cs, %0" : "=r"(cs));
    idt[n] = (Gate){.low = at, .cs = cs, .type = 0x8E, .mid = at >> 16};
#ifdef __x86_64__
    idt[n].high = at >> 32;
#endif
}

static void timer_init(void) {
    gate(32, irq_timer);
    gate(39, irq_spurious);
    struct __attribute__((packed)) { u16 limit; void *base; } table = {sizeof idt - 1, idt};
    __asm__ volatile("lidt %0" : : "m"(table));
    /* Move the interrupt controller off the CPU's exception numbers; let only the timer through. */
    outb(0x20, 0x11); outb(0xA0, 0x11);
    outb(0x21, 32); outb(0xA1, 40);
    outb(0x21, 4); outb(0xA1, 2);
    outb(0x21, 1); outb(0xA1, 1);
    outb(0x21, 0xFE); outb(0xA1, 0xFF);
    outb(0x43, 0x34); outb(0x40, 1193 & 255); outb(0x40, 1193 >> 8);
}

/* Sleeps the CPU until the next tick, at most 1 ms. */
void hw_idle(void) { __asm__ volatile("sti; hlt; cli" : : : "memory"); }

static u16 pit_count(void) {
    outb(0x43, 0x80); /* latch channel 2 */
    u8 low = inb(0x42);
    return low | inb(0x42) << 8;
}

#ifdef __x86_64__
/* The first 4 GiB are mapped at boot. A device placed above that gets its
   gigabyte mapped here, uncached; there is room for four. */
__attribute__((section(".pagetables"), aligned(4096))) static u64 high_table[512], high_pages[4][512];
volatile u8 *hw_map(u64 address) {
    if (address < 0x100000000ULL) return (volatile u8 *)address;
    u64 *pml4, gigabyte = address >> 30, top = address >> 39;
    static int used, table_used;
    if (top >= 512 || (address & 0x3FFFFFFF) > 0x3FF00000) return 0;
    __asm__ volatile("mov %%cr3, %0" : "=r"(pml4));
    if (!(pml4[top] & 1)) {
        if (table_used) return 0;
        table_used = 1;
        pml4[top] = (u64)high_table | 3;
    }
    u64 *table = (u64 *)(pml4[top] & ~0xFFFULL);
    if (!(table[gigabyte & 511] & 1)) {
        if (used == 4) return 0;
        for (u64 i = 0; i < 512; i++) high_pages[used][i] = (gigabyte << 30 | i << 21) | 0x9B;
        table[gigabyte & 511] = (u64)high_pages[used++] | 3;
        __asm__ volatile("mov %%cr3, %%rax\n mov %%rax, %%cr3" : : : "rax", "memory");
    }
    return (volatile u8 *)address;
}
#else
volatile u8 *hw_map(u64 address) { return address < 0x100000000ULL ? (volatile u8 *)(u32)address : 0; }
#endif

void hw_init(void) {
    find_screen();
    if (framebuffer.base) blank_picture();
    timer_init();
    outb(0x3F9, 0); outb(0x3FB, 0x80); outb(0x3F8, 1); outb(0x3F9, 0);
    outb(0x3FB, 3); outb(0x3FA, 0xC7); outb(0x3FC, 3);
    set_origin(0);
    for (int i = 0; i < 80 * 25; i++) VGA[i] = 0x0720;
    move_cursor();
    /* Time the CPU's counter against PIT channel 2, by reading how far it has counted:
       the "shot finished" bit is not reliable in every virtual machine. */
    outb(0x61, (inb(0x61) & ~2) | 1);
    outb(0x43, 0xB4); outb(0x42, 0); outb(0x42, 0);
    u16 last = pit_count();
    u64 a = rdtsc();
    u32 passed = 0; /* 1193182 counts a second, so this is 30 ms */
    for (u32 tries = 0; passed < 35795 && tries < 10000000; tries++) {
        u16 now = pit_count();
        passed += (u16)(last - now);
        last = now;
    }
    tsc_per_us = (rdtsc() - a) / 30000;
    if (!tsc_per_us) tsc_per_us = 1;
    tsc_start = rdtsc();
    usb_init();
}
u64 hw_us(void) { return (rdtsc() - tsc_start) / tsc_per_us; }

/* Keeps the blinking cursor where the next character will appear. */
static void move_cursor(void) {
    if (py_draw_char) return; /* graphics have the screen */
    if (framebuffer.base) {
        paint(cursor_on || typing ? row * 80 + col : -1);
        return;
    }
    u16 at = origin + (cursor_on || typing ? row * 80 + col : 80 * 25); /* off screen hides it */
    outb(0x3D4, 0x0F); outb(0x3D5, at & 255);
    outb(0x3D4, 0x0E); outb(0x3D5, at >> 8);
}

static void serial_put(u8 c) {
    static int room, absent;
    if (absent) return;
    if (!room) { /* the FIFO takes 16 bytes each time it reports empty */
        int i = 0;
        u8 status;
        while (!((status = inb(0x3FD)) & 0x20) && ++i < 100000) {}
        if (status == 0xFF) { absent = 1; return; }
        room = 16;
    }
    room--;
    outb(0x3F8, c);
}

static void scroll(void) {
    u16 blank = (paper << 12 | ink << 8) | ' ';
    if (origin + 80 * 26 <= CELLS) set_origin(origin + 80);
    else { /* out of room: move the screen back to the start of the buffer */
        for (int i = 0; i < 80 * 24; i++) VGA[i] = VGA[origin + 80 + i];
        set_origin(0);
    }
    for (int i = 80 * 24; i < 80 * 25; i++) CELL(i) = blank;
    row = 24;
}

void hw_putc(char c) {
    serial_put((u8)c);
    if (py_draw_char) { py_draw_char(c); return; }
    if (c == '\n') { col = 0; row++; }
    else if (c == '\r') col = 0;
    else if (c == '\t') {
        do CELL(row * 80 + col) = (paper << 12 | ink << 8) | ' '; while (++col % 8);
        if (col == 80) { col = 0; row++; }
    }
    else if (c == '\b') {
        if (col) col--;
        else if (row) { row--; col = 79; }
    }
    else {
        CELL(row * 80 + col) = (paper << 12 | ink << 8) | (u8)c;
        if (++col == 80) { col = 0; row++; }
    }
    if (row == 25) scroll();
    if (!batching) move_cursor();
}

/* A whole string moves the cursor once: each move costs several slow port writes. */
void con_write(const char *s, i64 n) {
    batching = 1;
    for (i64 i = 0; i < n; i++) hw_putc(s[i]);
    batching = 0;
    move_cursor();
}

/* Puts the text back after graphics. */
void text_repaint(void) {
    if (framebuffer.base) blank_picture();
}

void hw_clear(void) {
    set_origin(0);
    for (int i = 0; i < 80 * 25; i++) VGA[i] = (paper << 12 | ink << 8) | ' ';
    row = col = 0;
    move_cursor();
}
void hw_color(int fg, int bg) { ink = fg; paper = bg; }
void hw_goto(int x, int y) { col = x < 0 ? 0 : x > 79 ? 79 : x; row = y < 0 ? 0 : y > 24 ? 24 : y; move_cursor(); }
void hw_cursor(_Bool visible) { cursor_on = visible; move_cursor(); }
void hw_typing(int delta) { typing += delta; move_cursor(); }
int hw_column(void) { return col; }
int hw_row(void) { return row; }

/* Reads whatever the keyboard controller has waiting, keys and mouse alike. */
void ps2_pump(void) {
    for (int i = 0; i < 64; i++) {
        u8 status = inb(0x64);
        if (status == 0xFF || !(status & 1)) return;
        u8 byte = inb(0x60);
        if (status & 0x20) { if (ps2_mouse) ps2_mouse(byte); }
        else kbd_scancode(byte);
    }
}

char hw_getc(int wait) {
    do {
        u8 line = inb(0x3FD);
        if (line != 0xFF && (line & 1)) {
            char c = (char)inb(0x3F8);
            if (c == '\r') return '\n';
            return c == 127 ? '\b' : c;
        }
        ps2_pump();
        usb_poll();
        int key = kbd_take();
        if (key >= 0) return (char)key;
        if (wait) hw_idle();
    } while (wait);
    return 0;
}

static u8 cmos(u8 reg) { outb(0x70, reg); return inb(0x71); }
i64 hw_epoch(void) {
    static const u8 regs[6] = {9, 8, 7, 4, 2, 0};
    int t[6], again;
    do {
        while (cmos(0x0A) & 0x80) {}
        for (int i = 0; i < 6; i++) t[i] = cmos(regs[i]);
        again = 0;
        for (int i = 0; i < 6; i++) if (t[i] != cmos(regs[i])) again = 1;
    } while (again);
    u8 b = cmos(0x0B);
    int pm = t[3] & 0x80;
    t[3] &= 0x7F;
    if (!(b & 4)) for (int i = 0; i < 6; i++) t[i] = (t[i] & 15) + (t[i] >> 4) * 10;
    if (!(b & 2)) t[3] = t[3] % 12 + (pm ? 12 : 0);
    i64 y = 2000 + t[0] - (t[1] <= 2), era = y / 400, yoe = y - era * 400;
    i64 doy = (153 * (t[1] > 2 ? t[1] - 3 : t[1] + 9) + 2) / 5 + t[2] - 1;
    i64 days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    return days * 86400 + t[3] * 3600 + t[4] * 60 + t[5];
}
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("cli; hlt"); }
