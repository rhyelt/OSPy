/* riscv64 "virt": 16550 serial console, goldfish clock, CLINT timer (10 MHz). */
#include "runtime.h"

#define UART ((volatile u8 *)0x10000000)
void hw_init(void) {}
void hw_putc(char c) { while (!(UART[5] & 0x20)) {} UART[0] = (u8)c; }
char hw_getc(int wait) {
    do {
        if (UART[5] & 1) {
            char c = (char)UART[0];
            if (c == '\r') return '\n';
            return c == 127 ? '\b' : c;
        }
    } while (wait);
    return 0;
}
u64 hw_us(void) { return *(volatile u64 *)0x0200BFF8 / 10; }
i64 hw_epoch(void) {
    volatile u32 *rtc = (volatile u32 *)0x00101000;
    u64 lo = rtc[0];
    u64 hi = rtc[1];
    return (i64)((hi << 32 | lo) / 1000000000ULL);
}
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("wfi"); }
