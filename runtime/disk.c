/* Hard disks (IDE, SATA through AHCI, NVMe, and USB drives), their partition tables, and ejecting the CD. */
#include "disk.h"
#include "usb.h"
#if defined(__x86_64__) || defined(__i386__)
#define PC 1
#include "x86_io.h"
#endif

#define MAX_DISKS 4
enum { IDE = -1, NVME = -2 };
typedef struct {
    int port;       /* AHCI port, or one of the two below */
    int usb;        /* 1 + which USB drive, or 0 */
    u64 sectors;
} Disk;
static Disk disks[MAX_DISKS];
static int disk_total, looked, inside;

/* Cards move a whole run of sectors themselves; it goes through one buffer. */
__attribute__((section(".heap"), aligned(65536))) static u8 bounce[65536];

#ifdef PC
static u32 address(const void *p) { return (u32)(__UINTPTR_TYPE__)p; }

/* ----- IDE ----- */
static int wait_ide(u16 port, u8 want) {
    for (int i = 0; i < 1000000; i++) {
        u8 s = inb(port + 7);
        if (s == 0 || s == 0xFF || (s & 0x21)) return 0;
        if (!(s & 0x80) && (!want || (s & want))) return 1;
    }
    return 0;
}

static struct { u32 addr, size_and_end; } prd[1] __attribute__((aligned(16)));
static u16 dma; /* the controller's ports, or 0 */

/* The sector number and count; the high halves go first for numbers past 128 GB. */
static void ide_command(u64 lba, u32 count, u8 code, u8 code48) {
    int big = lba + count > 0x0FFFFFFF;
    outb(0x1F6, big ? 0x40 : 0xE0 | ((lba >> 24) & 15));
    if (big) {
        outb(0x1F2, count >> 8);
        outb(0x1F3, lba >> 24); outb(0x1F4, lba >> 32); outb(0x1F5, lba >> 40);
    }
    outb(0x1F2, count);
    outb(0x1F3, lba); outb(0x1F4, lba >> 8); outb(0x1F5, lba >> 16);
    outb(0x1F7, big ? code48 : code);
}

static int ide_dma(u64 lba, u32 count, int writing) {
    u8 direction = writing ? 0 : 8;
    prd[0].addr = address(bounce);
    prd[0].size_and_end = ((count * 512) & 0xFFFF) | 0x80000000; /* a size of 0 means 64 KiB */
    outb(dma, 0);
    outl(dma + 4, address(prd));
    outb(dma + 2, inb(dma + 2) | 6); /* clear "done" and "error" */
    outb(dma, direction);
    ide_command(lba, count, writing ? 0xCA : 0xC8, writing ? 0x35 : 0x25);
    __asm__ volatile("" : : : "memory");
    outb(dma, direction | 1);
    /* The "interrupt" flag stays clear where the firmware left interrupts off (UEFI), so
       also finish when the card has stopped moving data and the drive is idle. */
    u8 state = 1;
    int done = 0;
    for (u64 end = hw_us() + 5000000; !done && hw_us() < end;) {
        state = inb(dma + 2);
        done = (state & 6) || (!(state & 1) && !(inb(0x3F6) & 0x89));
    }
    outb(dma, 0);
    return done && !(state & 2) && wait_ide(0x1F0, 0);
}

static int ide_io(u64 lba, u32 count, int writing) {
    outb(0x1F6, 0xE0);
    if (!wait_ide(0x1F0, 0)) return 0;
    if (dma) {
        if (ide_dma(lba, count, writing)) return 1;
        dma = 0; /* not this disk: carry on the slow way */
        if (!wait_ide(0x1F0, 0)) return 0;
    }
    ide_command(lba, count, writing ? 0x30 : 0x20, writing ? 0x34 : 0x24);
    u8 *data = bounce;
    for (u32 s = 0; s < count; s++, data += 512) {
        if (!wait_ide(0x1F0, 8)) return 0;
        if (writing) outsw(0x1F0, data, 256);
        else insw(0x1F0, data, 256);
    }
    return !writing || wait_ide(0x1F0, 0);
}

static void ide_find(void) {
    static u16 identity[256];
    outb(0x1F6, 0xE0);
    outb(0x1F7, 0xEC); /* identify */
    if (!wait_ide(0x1F0, 8)) return;
    insw(0x1F0, identity, 256);
    u64 sectors = identity[60] | (u32)identity[61] << 16;
    if (identity[83] & 0x400) sectors = identity[100] | (u32)identity[101] << 16 | (u64)identity[102] << 32;
    disks[disk_total++] = (Disk){IDE, 0, sectors};
    for (u32 a = 0x80000000; a < 0x80000000 + (32 << 11); a += 0x100) {
        if (pci_read(a, 8) >> 16 != 0x0101) continue; /* class: IDE */
        u32 bar = pci_read(a, 0x20);
        if (!(bar & 1)) continue;
        u32 config = pci_read(a, 4);
        outl(0xCF8, a | 4);
        outl(0xCFC, (config & 0xFFFF) | 5);
        dma = bar & ~3;
        return;
    }
}

/* ----- SATA (AHCI) ----- */
typedef struct {
    u32 headers[32 * 8];            /* 1 KiB aligned */
    u8 answers[256];                /* 256 aligned */
    u8 command[64], packet[16], unused[48];
    u32 piece[4];
} __attribute__((aligned(1024))) Port;
#define PORTS 8
__attribute__((section(".heap"))) static Port memory[PORTS];
static volatile u32 *hba;
static int cd_ports[PORTS], cd_total;

static volatile u32 *registers(int port) { return hba + (0x100 + 0x80 * port) / 4; }
/* Waits for bits to clear; up to five seconds. */
static int wait_clear(volatile u32 *reg, u32 bits) {
    for (u64 end = hw_us() + 5000000; hw_us() < end;)
        if (!(*reg & bits)) return 1;
    return 0;
}

/* One command in slot 0. `packet` is for CD drives, `bytes` of 0 moves no data. */
static int ahci_command(int port, u8 code, u64 lba, u32 count, u32 bytes, int writing, const u8 *packet) {
    volatile u32 *r = registers(port);
    Port *m = &memory[port];
    memset(m->command, 0, sizeof m->command);
    m->command[0] = 0x27; m->command[1] = 0x80; m->command[2] = code;
    for (int i = 0; i < 3; i++) m->command[4 + i] = lba >> (8 * i), m->command[8 + i] = lba >> (24 + 8 * i);
    m->command[7] = 0x40;
    m->command[12] = count; m->command[13] = count >> 8;
    memset(m->packet, 0, sizeof m->packet);
    if (packet) memcpy(m->packet, packet, 12);
    m->piece[0] = address(bounce); m->piece[1] = 0; m->piece[2] = 0; m->piece[3] = bytes - 1;
    m->headers[0] = 5 | (writing ? 0x40 : 0) | (packet ? 0x20 : 0) | (bytes ? 1 << 16 : 0);
    m->headers[1] = 0;
    m->headers[2] = address(m->command); m->headers[3] = 0;
    if (!wait_clear(r + 0x20 / 4, 0x88)) return 0; /* busy, or data wanted */
    r[0x10 / 4] = 0xFFFFFFFF;
    __asm__ volatile("" : : : "memory");
    r[0x38 / 4] = 1;
    for (u64 end = hw_us() + 5000000; r[0x38 / 4] & 1;)
        if ((r[0x10 / 4] & 0x40000000) || hw_us() > end) break;
    __asm__ volatile("" : : : "memory");
    int ok = !(r[0x38 / 4] & 1) && !(r[0x10 / 4] & 0x40000000) && !(r[0x20 / 4] & 1);
    if (!ok) { /* restart the port, so that the next command can run */
        r[0x18 / 4] &= ~1u;
        wait_clear(r + 0x18 / 4, 0x8000);
        r[0x30 / 4] = 0xFFFFFFFF;
        r[0x18 / 4] |= 1;
    }
    return ok;
}

static void ahci_find(void) {
    u32 a = 0x80000000;
    for (;; a += 0x100) {
        if (a >= 0x80000000 + (8 << 16)) return;
        if (pci_read(a, 8) >> 8 == 0x010601) break; /* class: SATA, AHCI */
    }
    u32 config = pci_read(a, 4);
    outl(0xCF8, a | 4);
    outl(0xCFC, (config & 0xFFFF) | 6); /* memory and DMA */
    hba = (volatile u32 *)(__UINTPTR_TYPE__)(pci_read(a, 0x24) & ~15u);
    if (!hba) return;
    hba[1] |= 0x80000000; /* AHCI mode */
    u32 present = hba[3];
    for (int port = 0; port < PORTS; port++) {
        volatile u32 *r = registers(port);
        if (!(present & (1u << port)) || (r[0x28 / 4] & 15) != 3) continue;
        r[0x18 / 4] &= ~1u;
        if (!wait_clear(r + 0x18 / 4, 0x8000)) continue;
        r[0x18 / 4] &= ~0x10u;
        if (!wait_clear(r + 0x18 / 4, 0x4000)) continue;
        memset(&memory[port], 0, sizeof(Port));
        r[0] = address(memory[port].headers); r[1] = 0;
        r[2] = address(memory[port].answers); r[3] = 0;
        r[0x30 / 4] = 0xFFFFFFFF;
        r[0x18 / 4] |= 0x10;
        r[0x18 / 4] |= 1;
        u32 kind = r[0x24 / 4];
        if (kind == 0xEB140101) cd_ports[cd_total++] = port;
        else if (kind == 0x00000101 && disk_total < MAX_DISKS && ahci_command(port, 0xEC, 0, 0, 512, 0, 0)) {
            const u16 *identity = (const u16 *)bounce;
            u64 sectors = identity[100] | (u32)identity[101] << 16 | (u64)identity[102] << 32;
            disks[disk_total++] = (Disk){port, 0, sectors};
        }
    }
}

#endif

/* ----- what the rest of the kernel uses ----- */
int disk_count(void) {
    if (!looked) {
        looked = 1;
#ifdef PC
        ide_find();
        ahci_find();
        u64 sectors = disk_total < MAX_DISKS ? nvme_find() : 0;
        if (sectors) disks[disk_total++] = (Disk){NVME, 0, sectors};
#endif
        inside = disk_total;
    }
    /* USB last: the disks inside the machine come first. The list changes as drives come and go. */
    static int generation = -1;
    int drives = usb_drives();
    if (generation != usb_generation) {
        generation = usb_generation;
        disk_total = inside;
        for (int n = 0; n < drives && disk_total < MAX_DISKS; n++) disks[disk_total++] = (Disk){IDE, usb_id(n), usb_sectors(n)};
    }
    return disk_total;
}
u64 disk_sectors(int d) { return d < disk_count() ? disks[d].sectors : 0; }

/* At most 128 sectors at a time. */
static int disk_part(int d, u64 lba, u32 count, u8 *data, int writing) {
    u32 bytes = count * 512;
    if (writing) memcpy(bounce, data, bytes);
    int port = disks[d].port;
    int ok = 0;
    if (disks[d].usb) ok = usb_transfer(disks[d].usb, lba, count, bounce, writing);
#ifdef PC
    else if (port == NVME) ok = nvme_io(lba, count, bounce, writing);
    else ok = port == IDE ? ide_io(lba, count, writing) : ahci_command(port, writing ? 0x35 : 0x25, lba, count, bytes, writing, 0);
#endif
    if (ok && !writing) memcpy(data, bounce, bytes);
    return ok;
}
u32 disk_id(int d) { return d < disk_count() ? disks[d].usb : ~0u; }
int disk_io(int d, u64 lba, u32 count, void *data, int writing) {
    if (d >= disk_total || lba > disks[d].sectors || count > disks[d].sectors - lba) return 0;
    for (u8 *at = data; count;) {
        u32 n = count < 128 ? count : 128;
        if (!disk_part(d, lba, n, at, writing)) return 0;
        lba += n; count -= n; at += n * 512;
    }
    return 1;
}
void disk_flush(int d) {
    if (d >= disk_count()) return;
    if (disks[d].usb) usb_flush(disks[d].usb);
#ifdef PC
    else if (disks[d].port == NVME) nvme_flush();
    else if (disks[d].port >= 0) ahci_command(disks[d].port, 0xEA, 0, 0, 0, 0, 0);
    else { outb(0x1F6, 0xE0); outb(0x1F7, 0xE7); wait_ide(0x1F0, 0); }
#endif
}

/* ----- partition tables ----- */
static u64 le(const u8 *p, int bytes) {
    u64 v = 0;
    for (int i = bytes; i--;) v = v << 8 | p[i];
    return v;
}

u32 crc32(const void *data, u32 n) {
    static u32 table[256]; /* made on first use: a bit at a time is too slow for file contents */
    if (!table[1])
        for (u32 b = 0; b < 256; b++) {
            u32 c = b;
            for (int i = 0; i < 8; i++) c = c >> 1 ^ (0xEDB88320 & -(c & 1));
            table[b] = c;
        }
    u32 c = 0xFFFFFFFF;
    for (const u8 *p = data; n--;) c = c >> 8 ^ table[(c ^ *p++) & 255];
    return ~c;
}

/* A GPT is used only if both its checksums are right and everything it says fits
   the disk: a wrong number here would have the installer write over a partition. */
static int gpt_partitions(int d, Part *out, int max) {
    __attribute__((aligned(8))) static u8 b[512], entries[128 * 128];
    if (!disk_io(d, 1, 1, b, 0) || le(b, 8) != 0x5452415020494645ULL) return -1; /* "EFI PART" */
    u32 size = le(b + 12, 4), sum = le(b + 16, 4), count = le(b + 80, 4), table = (count + 3) / 4;
    if (size < 92 || size > 512) return -1;
    memset(b + 16, 0, 4);
    if (crc32(b, size) != sum) return -1;
    u64 disk = disk_sectors(d), other = le(b + 32, 8), first = le(b + 40, 8), last = le(b + 48, 8), at = le(b + 72, 8);
    if (le(b + 24, 8) != 1 || le(b + 84, 4) != 128 || !count || count > 128) return -1;
    /* In order: header, table, partitions, the spare table, the spare header. */
    if (at < 2 || first > disk || at > first || table > first - at || first > last || last >= other || table >= other - last || other >= disk) return -1;
    if (!disk_io(d, at, table, entries, 0) || crc32(entries, count * 128) != le(b + 88, 4)) return -1;
    int n = 0;
    for (u32 i = 0; i < count; i++) {
        const u8 *e = entries + 128 * i;
        if (!le(e, 8) && !le(e + 8, 8)) continue;
        u64 start = le(e + 32, 8), end = le(e + 40, 8);
        if (start < first || start > end || end > last || n >= max) return -1;
        for (int k = 0; k < n; k++)
            if (start < out[k].start + out[k].sectors && out[k].start <= end) return -1;
        out[n] = (Part){start, end - start + 1, i, 0, 1, {0}, {0}};
        memcpy(out[n].kind, e, 16);
        memcpy(out[n].id, e + 16, 16);
        n++;
    }
    return n;
}

/* Fills `out` with the partitions of a disk; -1 if it has no table that makes sense. */
int disk_partitions(int d, Part *out, int max) {
    __attribute__((aligned(8))) static u8 b[512];
    if (!disk_io(d, 0, 1, b, 0) || le(b + 510, 2) != 0xAA55 || le(b + 11, 2) == 512) return -1;
    for (int i = 0; i < 4; i++) {
        if (b[446 + 16 * i] & 0x7F) return -1;
        if (b[446 + 16 * i + 4] == 0xEE) return gpt_partitions(d, out, max);
    }
    int n = 0;
    for (int i = 0; i < 4 && n < max; i++) {
        const u8 *e = b + 446 + 16 * i;
        if (!e[4]) continue;
        u64 start = le(e + 8, 4), sectors = le(e + 12, 4);
        if (!start || !sectors || start >= disk_sectors(d) || sectors > disk_sectors(d) - start) return -1;
        for (int k = 0; k < n; k++)
            if (start < out[k].start + out[k].sectors && out[k].start < start + sectors) return -1;
        out[n++] = (Part){start, sectors, i, e[4], 0, {0}, {0}};
    }
    return n;
}

#ifdef PC
/* ----- the CD drive ----- */
static int ide_packet(u16 port, u8 code, u8 option) {
    u16 command[6] = {code, 0, option, 0, 0, 0};
    outb(port + 1, 0); outb(port + 4, 0); outb(port + 5, 8);
    outb(port + 7, 0xA0);
    if (!wait_ide(port, 8)) return 0;
    outsw(port, command, 6);
    for (int i = 0; i < 1000000; i++) {
        u8 s = inb(port + 7);
        if (!(s & 0x80)) return !(s & 1);
    }
    return 0;
}

/* Takes the install CD out, so that the next start is from the disk. */
void cd_eject(void) {
    static const u8 unlock[12] = {0x1E}, open[12] = {0x1B, 0, 0, 0, 2};
    static u16 identity[256];
    disk_count();
    for (int drive = 0; drive < 4; drive++) {
        u16 port = drive < 2 ? 0x1F0 : 0x170;
        outb(port + 6, drive & 1 ? 0xB0 : 0xA0);
        for (int i = 0; i < 4; i++) inb(port + 7); /* give the drive time to answer */
        outb(port + 7, 0xA1); /* only CD drives answer this */
        if (!wait_ide(port, 8)) continue;
        insw(port, identity, 256);
        /* A drive reports a changed disc by failing the first command, so try again. */
        for (int i = 0; i < 3 && !ide_packet(port, 0x1E, 0); i++) {}
        for (int i = 0; i < 3 && !ide_packet(port, 0x1B, 2); i++) {}
    }
    outb(0x1F6, 0xE0);
    for (int c = 0; c < cd_total; c++) {
        for (int i = 0; i < 3 && !ahci_command(cd_ports[c], 0xA0, 0, 0, 0, 0, unlock); i++) {}
        for (int i = 0; i < 3 && !ahci_command(cd_ports[c], 0xA0, 0, 0, 0, 0, open); i++) {}
    }
}
#endif
