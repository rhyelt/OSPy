/* x86-64: VGA text screen and serial port, PS/2 keyboard, CMOS clock, TSC timer. */
#include "x86_io.h"

#define VGA ((volatile u16 *)0xB8000)
static int row, col;
static u64 tsc_per_us, tsc_start;
static void move_cursor(void);

static u64 rdtsc(void) { u32 lo, hi; __asm__ volatile("rdtsc" : "=a"(lo), "=d"(hi)); return (u64)hi << 32 | lo; }

void hw_init(void) {
    outb(0x3F9, 0); outb(0x3FB, 0x80); outb(0x3F8, 1); outb(0x3F9, 0);
    outb(0x3FB, 3); outb(0x3FA, 0xC7); outb(0x3FC, 3);
    for (int i = 0; i < 80 * 25; i++) VGA[i] = 0x0720;
    move_cursor();
    /* Time the CPU's counter against a 10 ms shot of PIT channel 2. */
    outb(0x61, (inb(0x61) & ~2) | 1);
    outb(0x43, 0xB0); outb(0x42, 11932 & 255); outb(0x42, 11932 >> 8);
    u64 a = rdtsc();
    while (!(inb(0x61) & 0x20)) {}
    tsc_per_us = (rdtsc() - a) / 10000;
    if (!tsc_per_us) tsc_per_us = 1;
    tsc_start = rdtsc();
}
u64 hw_us(void) { return (rdtsc() - tsc_start) / tsc_per_us; }

/* Keeps the blinking cursor where the next character will appear. */
static void move_cursor(void) {
    u16 at = row * 80 + col;
    outb(0x3D4, 0x0F); outb(0x3D5, at & 255);
    outb(0x3D4, 0x0E); outb(0x3D5, at >> 8);
}

void hw_putc(char c) {
    for (int i = 0; i < 100000 && !(inb(0x3FD) & 0x20); i++) {}
    outb(0x3F8, (u8)c);
    if (c == '\n') { col = 0; row++; }
    else if (c == '\r') col = 0;
    else if (c == '\b') {
        if (col) col--;
        else if (row) { row--; col = 79; }
    }
    else {
        VGA[row * 80 + col] = 0x0700 | (u8)c;
        if (++col == 80) { col = 0; row++; }
    }
    if (row == 25) {
        for (int i = 0; i < 80 * 24; i++) VGA[i] = VGA[i + 80];
        for (int i = 80 * 24; i < 80 * 25; i++) VGA[i] = 0x0720;
        row = 24;
    }
    move_cursor();
}

static const char low[58]  = "\0\0331234567890-=\b\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
static const char high[58] = "\0\033!@#$%^&*()_+\b\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";
static int shift, caps;

char hw_getc(int wait) {
    do {
        u8 line = inb(0x3FD);
        if (line != 0xFF && (line & 1)) {
            char c = (char)inb(0x3F8);
            if (c == '\r') return '\n';
            return c == 127 ? '\b' : c;
        }
        u8 status = inb(0x64);
        if (!(status & 1)) continue;
        u8 code = inb(0x60);
        if (status & 0x20) continue; /* mouse data */
        if (code == 0x2A || code == 0x36) shift = 1;
        else if (code == 0xAA || code == 0xB6) shift = 0;
        else if (code == 0x3A) caps = !caps;
        else if (code < 58) {
            char c = shift ? high[code] : low[code];
            if (caps && c >= 'a' && c <= 'z') c -= 32;
            else if (caps && c >= 'A' && c <= 'Z') c += 32;
            if (c) return c;
        }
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
