/* ARM "virt", 32 and 64-bit: PL011 serial console, PL031 clock, generic timer. */
#include "runtime.h"

#define UART ((volatile u32 *)0x09000000)
void serial_put(char c) { while (UART[6] & (1 << 5)) {} UART[0] = (u8)c; }
int serial_get(void) { return UART[6] & (1 << 4) ? -1 : (u8)UART[0]; }
u64 hw_us(void) {
    u64 n, f;
#ifdef __aarch64__
    __asm__ volatile("isb; mrs %0, cntpct_el0" : "=r"(n));
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(f));
#else
    u32 hz;
    __asm__ volatile("isb; mrrc p15, 0, %Q0, %R0, c14" : "=r"(n));
    __asm__ volatile("mrc p15, 0, %0, c14, c0, 0" : "=r"(hz));
    f = hz;
#endif
    return n / f * 1000000 + n % f * 1000000 / f;
}
i64 hw_epoch(void) { return *(volatile u32 *)0x09010000; }
_Noreturn void hw_halt(void) { for (;;) __asm__ volatile("wfe"); }
