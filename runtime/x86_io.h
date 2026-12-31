#pragma once
#include "runtime.h"
static inline void outb(u16 p, u8 v) { __asm__ volatile("outb %0, %1" : : "a"(v), "Nd"(p)); }
static inline void outw(u16 p, u16 v) { __asm__ volatile("outw %0, %1" : : "a"(v), "Nd"(p)); }
static inline void outl(u16 p, u32 v) { __asm__ volatile("outl %0, %1" : : "a"(v), "Nd"(p)); }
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
extern const u8 py_font[95][16];
void text_repaint(void);
/* Where the machine's ACPI tables start, as GRUB reports it; 0 if unknown. */
extern u32 acpi_rsdt;
/* The disk image GRUB loaded beside the kernel, for an OS that can install itself; 0 if none. */
extern u32 py_volume, py_volume_end;
extern int py_uefi;
extern u64 py_efi_system; /* 64-bit UEFI's table of services, or 0 */

/* ----- disks (disk.c) ----- */
typedef struct {
    u64 start, sectors;
    int index;           /* place in the table, from 0 */
    int type, gpt;       /* the type byte of an old style table */
    u8 kind[16], id[16]; /* GPT's type and identity */
} Part;
int disk_count(void);
u64 disk_sectors(int d);
int disk_io(int d, u64 lba, u32 count, void *data, int writing);
void disk_flush(int d);
int disk_partitions(int d, Part *out, int max);
u32 crc32(const void *data, u32 n);
void cd_eject(void);

/* ----- the file system (filesys.c) ----- */
typedef struct {
    u8 *memory;          /* a disk image held in memory, or 0 for a real disk */
    u64 sectors;         /* how much of it is there */
    int disk;
    u64 start;           /* where the file system begins */
    u64 length;          /* its partition's size: nothing outside is ever touched */
} Source;
extern Source fs_source;
int fs_mount(Source source);
int fs_room(u64 bytes);
void fs_sync(const char *file, int line);
int fs_exists(const Str *path);
void fs_make_folder(const Str *path);
int fs_is_ours(int disk, u64 start);

