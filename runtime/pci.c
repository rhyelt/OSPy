/* PCI. A PC's firmware has placed every device; on ARM and RISC-V it is done here. */
#include "usb.h"
#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"

u32 pci_get(u32 device, u8 offset) { return pci_read(device, offset); }
void pci_set(u32 device, u8 offset, u32 value) { outl(0xCF8, device | offset); outl(0xCFC, value); }
static u32 first(void) { return 0x80000000; }
static u32 end(void) { return 0x80000000 + (8 << 16); }
static void prepare(void) {}

volatile u8 *pci_memory(u32 device, u8 offset) {
    u32 low = pci_get(device, offset);
    u64 base = low & ~15u;
    if ((low & 6) == 4) base |= (u64)pci_get(device, offset + 4) << 32;
    if ((low & 1) || !base) return 0;
    pci_set(device, 4, (pci_get(device, 4) & 0xFFFF) | 6); /* memory and DMA */
    return hw_map(base);
}
#else
/* Where QEMU's "virt" machines put PCI: the configuration space and a window for devices. */
#ifdef __riscv
#define CONFIG 0x30000000UL
#define WINDOW 0x40000000UL
#else
#define CONFIG config_at
#define WINDOW 0x10000000UL
static unsigned long config_at = 0x3F000000UL;
#endif
static unsigned long free_at = WINDOW;

/* A device is 1 << 31 | device << 11 | function << 8, on the first bus. */
static volatile u32 *config(u32 device, u8 offset) { return (volatile u32 *)(CONFIG + ((device & 0xFF00) << 4) + (offset & ~3)); }
u32 pci_get(u32 device, u8 offset) { return *config(device, offset); }
void pci_set(u32 device, u8 offset, u32 value) { *config(device, offset) = value; }
static u32 first(void) { return 0x80000000; }
static u32 end(void) { return 0x80000000 + (32 << 11); }
#ifndef __riscv
extern u32 py_probe(unsigned long address); /* all ones if reading there faults */
#endif
#ifdef __arm__
/* The high configuration space is above 4 GB, which needs address translation: everything
   stays where it is, uncached, and the last gigabyte shows what is at 256 GB. */
static void reach_high(void) {
    static u64 table[4] __attribute__((aligned(32)));
    const u64 block = 1 | 1 << 10;                            /* present, accessed */
    const u64 device = block | 1ULL << 54, ram = block | 1 << 2 | 3 << 8;
    table[0] = device;
    table[1] = 0x40000000ULL | ram;
    table[2] = 0x80000000ULL | ram;
    table[3] = 0x4000000000ULL | device;
    u32 control;
    __asm__ volatile("mcr p15, 0, %0, c10, c2, 0" : : "r"(0x4400));    /* device, plain memory */
    __asm__ volatile("mcr p15, 0, %0, c2, c0, 2" : : "r"(1u << 31));   /* long descriptors */
    __asm__ volatile("mcrr p15, 0, %0, %1, c2" : : "r"((u32)(__UINTPTR_TYPE__)table), "r"(0));
    __asm__ volatile("dsb; mcr p15, 0, %0, c8, c7, 0; dsb; isb" : : "r"(0));
    __asm__ volatile("mrc p15, 0, %0, c1, c0, 0" : "=r"(control));
    __asm__ volatile("mcr p15, 0, %0, c1, c0, 0; isb" : : "r"(control | 1));
    config_at = 0xC0000000UL + 0x10000000UL;
}
#endif
static void prepare(void) {
#ifndef __riscv
    /* The configuration space is either low or high in memory, as the machine was set up.
       Asking the wrong place faults, so look carefully. */
    static int done;
    if (done) return;
    done = 1;
#ifdef __aarch64__
    if (py_probe(0x4010000000UL) != 0xFFFFFFFF) config_at = 0x4010000000UL;
#else
    if (py_probe(0x3F000000) == 0xFFFFFFFF) reach_high();
#endif
#endif
}

volatile u8 *pci_memory(u32 device, u8 offset) {
    u32 old = pci_get(device, offset);
    if (old & 1) return 0;
    pci_set(device, offset, 0xFFFFFFFF);
    u32 size = ~(pci_get(device, offset) & ~15u) + 1;
    if (!size) return 0;
    free_at = (free_at + size - 1) & ~(unsigned long)(size - 1);
    pci_set(device, offset, (u32)free_at);
    if ((old & 6) == 4) pci_set(device, offset + 4, 0);
    volatile u8 *at = (volatile u8 *)free_at;
    free_at += size;
    pci_set(device, 4, (pci_get(device, 4) & 0xFFFF) | 6);
    return at;
}
#endif

u32 pci_next(u32 class_code, u32 last) {
    prepare();
    for (u32 a = last ? last + 0x100 : first(); a < end(); a += 0x100) {
        u32 id = pci_get(a, 0);
        if (id != 0xFFFFFFFF && id != 0 && pci_get(a, 8) >> 8 == class_code) return a;
    }
    return 0;
}
