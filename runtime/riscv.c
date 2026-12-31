/* riscv "virt", 32 and 64-bit: 16550 serial console, goldfish clock, CLINT timer (10 MHz). */
#include "runtime.h"

#define UART ((volatile u8 *)0x10000000)
void serial_put(char c) { while (!(UART[5] & 0x20)) {} UART[0] = (u8)c; }
int serial_get(void) { return UART[5] & 1 ? UART[0] : -1; }
u64 hw_us(void) {
#if __riscv_xlen == 64
    return *(volatile u64 *)0x0200BFF8 / 10;
#else
    volatile u32 *mtime = (volatile u32 *)0x0200BFF8;
    u32 high, low;
    do high = mtime[1], low = mtime[0]; while (high != mtime[1]);
    return ((u64)high << 32 | low) / 10;
#endif
}
i64 hw_epoch(void) {
    volatile u32 *rtc = (volatile u32 *)0x00101000;
    u64 lo = rtc[0];
    u64 hi = rtc[1];
    return (i64)((hi << 32 | lo) / 1000000000ULL);
}
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("wfi"); }
