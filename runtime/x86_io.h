#pragma once
#include "runtime.h"
/* A write to a port may start a device reading memory, so what was written there must be done. */
static inline void outb(u16 p, u8 v) { __asm__ volatile("outb %0, %1" : : "a"(v), "Nd"(p) : "memory"); }
static inline void outw(u16 p, u16 v) { __asm__ volatile("outw %0, %1" : : "a"(v), "Nd"(p) : "memory"); }
static inline void outl(u16 p, u32 v) { __asm__ volatile("outl %0, %1" : : "a"(v), "Nd"(p) : "memory"); }
static inline u8 inb(u16 p) { u8 v; __asm__ volatile("inb %1, %0" : "=a"(v) : "Nd"(p)); return v; }
static inline u16 inw(u16 p) { u16 v; __asm__ volatile("inw %1, %0" : "=a"(v) : "Nd"(p)); return v; }
/* String transfers move a whole block for one trip to the device. */
static inline void insw(u16 p, void *to, u32 words) { __asm__ volatile("rep insw" : "+D"(to), "+c"(words) : "d"(p) : "memory"); }
static inline void outsw(u16 p, const void *from, u32 words) { __asm__ volatile("rep outsw" : "+S"(from), "+c"(words) : "d"(p) : "memory"); }
static inline u32 inl(u16 p) { u32 v; __asm__ volatile("inl %1, %0" : "=a"(v) : "Nd"(p)); return v; }

/* Returns the PCI config address of a device, or 0. Also enables I/O, memory and DMA. */
static inline u32 pci_find(u16 vendor, u16 device) {
    for (u32 a = 0x80000000; a < 0x80000000 + (8 << 16); a += 0x100) {
        outl(0xCF8, a);
        if (inl(0xCFC) == ((u32)device << 16 | vendor)) {
            outl(0xCF8, a | 4);
            u32 cmd = inl(0xCFC);
            outl(0xCF8, a | 4);
            outl(0xCFC, cmd | 7);
            return a;
        }
    }
    return 0;
}
static inline u32 pci_read(u32 a, u8 off) { outl(0xCF8, a | off); return inl(0xCFC); }
/* The picture screen of a UEFI boot; base is 0 where there is a VGA text screen instead. */
typedef struct { u8 *base; u32 width, height, pitch; int bpp; } Framebuffer;
extern Framebuffer framebuffer;
void text_repaint(void);
/* Where the machine's ACPI tables start, as GRUB reports it; 0 if unknown. */
extern u32 acpi_rsdt;
extern int py_uefi;
extern u64 py_efi_system; /* 64-bit UEFI's table of services, or 0 */
/* Where a device's registers can be reached; 0 if they cannot. */
volatile u8 *hw_map(u64 address);
#include "disk.h"
