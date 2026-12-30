/* x86-64: VGA text screen and serial port, PS/2 keyboard, CMOS clock, TSC timer. */
#include "x86_io.h"

#define VGA ((volatile u16 *)0xB8000)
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

void hw_init(void) {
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
}
u64 hw_us(void) { return (rdtsc() - tsc_start) / tsc_per_us; }

/* Keeps the blinking cursor where the next character will appear. */
static void move_cursor(void) {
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

static const char low[58]  = "\0\0331234567890-=\b\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
static const char high[58] = "\0\033!@#$%^&*()_+\b\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";
static int shift, caps, extended;
static u8 queue[32];
static u32 head, tail;

static void push_key(u8 k) { if (head - tail < sizeof queue) queue[head++ % sizeof queue] = k; }

static void scancode(u8 code) {
    if (code == 0xE0) { extended = 1; return; }
    int ext = extended;
    extended = 0;
    if (code == 0x2A || code == 0x36) shift = 1;
    else if (code == 0xAA || code == 0xB6) shift = 0;
    else if (code == 0x3A) caps = !caps;
    else if (ext) {
        static const u8 codes[] = {0x48, 0x50, 0x4B, 0x4D, 0x47, 0x4F, 0x49, 0x51, 0x52, 0x53};
        for (int i = 0; i < 10; i++) if (code == codes[i]) push_key(KEY_UP + i);
        if (code == 0x1C) push_key('\n');
        if (code == 0x35) push_key('/');
    } else if (code >= 0x47 && code <= 0x53) {
        static const char pad[] = "789-456+1230."; /* the number pad */
        push_key(pad[code - 0x47]);
    } else if (code >= 0x3B && code <= 0x44) push_key(KEY_F1 + code - 0x3B);
    else if (code == 0x57 || code == 0x58) push_key(KEY_F1 + 10 + code - 0x57);
    else if (code < 58) {
        char c = shift ? high[code] : low[code];
        if (caps && c >= 'a' && c <= 'z') c -= 32;
        else if (caps && c >= 'A' && c <= 'Z') c += 32;
        if (c) push_key(c);
    }
}

/* Reads whatever the keyboard controller has waiting, keys and mouse alike. */
void ps2_pump(void) {
    for (int i = 0; i < 64; i++) {
        u8 status = inb(0x64);
        if (status == 0xFF || !(status & 1)) return;
        u8 byte = inb(0x60);
        if (status & 0x20) { if (ps2_mouse) ps2_mouse(byte); }
        else scancode(byte);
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
        if (head != tail) return (char)queue[tail++ % sizeof queue];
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
