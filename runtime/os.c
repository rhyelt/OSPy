/* kernel.os: turning the machine off and restarting it. */
#include "runtime.h"

/* Switching off takes the machine a moment. */
static void pause_briefly(void) { for (u64 end = hw_us() + 200000; hw_us() < end;) {} }

#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"

static const u8 *at(u32 address) { return (const u8 *)(__UINTPTR_TYPE__)address; }
static u32 word(const u8 *p) { return *(const u32 *)p; }
static int tagged(const u8 *p, const char *name) { return word(p) == word((const u8 *)name); }

/* Real machines say in their ACPI tables which port and value switch them off. */
static void acpi_off(void) {
    if (!acpi_rsdt) return;
    const u8 *rsdt = at(acpi_rsdt);
    for (u32 i = 36; i + 4 <= word(rsdt + 4); i += 4) {
        const u8 *fadt = at(word(rsdt + i));
        if (!tagged(fadt, "FACP")) continue;
        const u8 *dsdt = at(word(fadt + 40));
        u16 pm1a = word(fadt + 64), pm1b = word(fadt + 68);
        u32 command = word(fadt + 48);
        if (command && fadt[52] && !(inw(pm1a) & 1)) { /* take control from the firmware */
            outb(command, fadt[52]);
            for (u64 end = hw_us() + 1000000; hw_us() < end && !(inw(pm1a) & 1);) {}
        }
        /* The off state is a package called _S5_ in the machine's own code: two small numbers. */
        for (u32 n = 36; n + 12 < word(dsdt + 4); n++) {
            if (!tagged(dsdt + n, "_S5_") || dsdt[n + 4] != 0x12) continue;
            const u8 *p = dsdt + n + 5;
            p += (*p >> 6) + 2; /* the package's length and item count */
            u16 a = *p == 0x0A ? p[1] : *p;
            p += *p == 0x0A ? 2 : 1;
            u16 b = *p == 0x0A ? p[1] : *p;
            outw(pm1a, a << 10 | 0x2000);
            if (pm1b) outw(pm1b, b << 10 | 0x2000);
            return;
        }
    }
}
static void power_off(void) {
    acpi_off();
    pause_briefly();
    /* Virtual machines that did not listen: QEMU, Bochs, VirtualBox. */
    outw(0x604, 0x2000);
    outw(0xB004, 0x2000);
    outw(0x4004, 0x3400);
}
static void restart(void) {
    outb(0xCF9, 0x02);
    outb(0xCF9, 0x06);
    pause_briefly();
    outb(0x64, 0xFE); /* the keyboard controller's reset line */
    pause_briefly();
    /* A fault with no way to report it resets the processor. */
    struct __attribute__((packed)) { u16 limit; void *base; } none = {0, 0};
    __asm__ volatile("lidt %0; int3" : : "m"(none));
}
#elif defined(__riscv)
/* The "test" device of QEMU's virt machine. */
static void power_off(void) { *(volatile u32 *)0x100000 = 0x5555; }
static void restart(void) { *(volatile u32 *)0x100000 = 0x7777; }
#else
/* ARM: ask the firmware (PSCI). */
static void psci(u32 function) {
#ifdef __aarch64__
    register u64 x0 __asm__("x0") = function;
    __asm__ volatile("hvc #0" : "+r"(x0));
#else
    register u32 r0 __asm__("r0") = function;
    __asm__ volatile(".arch_extension virt\n hvc #0" : "+r"(r0));
#endif
}
static void power_off(void) { psci(0x84000008); }
static void restart(void) { psci(0x84000009); }
#endif

void k_os_shutdown(const char *file, int line) {
    (void)file; (void)line;
    power_off();
    pause_briefly();
    con_puts("\nIt is now safe to turn off the computer.\n");
    hw_halt();
}
void k_os_reboot(const char *file, int line) {
    (void)file; (void)line;
    restart();
    pause_briefly();
    con_puts("\nThe computer could not restart itself.\n");
    hw_halt();
}
