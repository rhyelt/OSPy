/* aarch64 "virt": PL011 serial console, PL031 clock, generic timer. */
#include "runtime.h"

#define UART ((volatile u32 *)0x09000000)
void hw_init(void) {}
void hw_putc(char c) { while (UART[6] & (1 << 5)) {} UART[0] = (u8)c; }
char hw_getc(int wait) {
    do {
        if (!(UART[6] & (1 << 4))) {
            char c = (char)UART[0];
            if (c == '\r') return '\n';
            return c == 127 ? '\b' : c;
        }
    } while (wait);
    return 0;
}
u64 hw_us(void) {
    u64 n, f;
    __asm__ volatile("isb; mrs %0, cntpct_el0" : "=r"(n));
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(f));
    return n / f * 1000000 + n % f * 1000000 / f;
}
i64 hw_epoch(void) { return *(volatile u32 *)0x09010000; }
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("wfe"); }
