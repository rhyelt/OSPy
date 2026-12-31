/* kernel.os: installing onto a disk, alone or beside another system, and the bootloader. */
#include "x86_io.h"
void *memcpy(void *, const void *, __SIZE_TYPE__);
void *memset(void *, int, __SIZE_TYPE__);
static int memcmp(const void *a, const void *b, int n) {
    const u8 *x = a, *y = b;
    for (int i = 0; i < n; i++)
        if (x[i] != y[i]) return 1;
    return 0;
}

#define OSERROR(text) py_fail("OSError", text, file, line)

static const u8 EFI_SYSTEM[16] = {0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B};
static const u8 BIOS_BOOT[16] = {0x48, 0x61, 0x68, 0x21, 0x49, 0x64, 0x6F, 0x6E, 0x74, 0x4E, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49};
static const u8 BASIC_DATA[16] = {0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7};

static u32 le32(const u8 *p) { return p[0] | p[1] << 8 | (u32)p[2] << 16 | (u32)p[3] << 24; }
static u64 le64(const u8 *p) { return le32(p) | (u64)le32(p + 4) << 32; }
static void put(u8 *p, u64 v, int bytes) {
    for (int i = 0; i < bytes; i++) p[i] = v >> (8 * i);
}
static void write(int d, u64 lba, u32 count, void *data, const char *file, int line) {
    if (!disk_io(d, lba, count, data, 1)) OSERROR("disk write failed");
}
static void read(int d, u64 lba, u32 count, void *data, const char *file, int line) {
    if (!disk_io(d, lba, count, data, 0)) OSERROR("disk read failed");
}

#define PARTS 128
static Part parts[PARTS];
static u8 entries[128 * 128];

/* Where a new partition of `need` sectors fits, on a 1 MiB boundary. */
static u64 gap(int n, u64 first, u64 end, u64 need) {
    u64 at = (first + 2047) / 2048 * 2048;
    for (int again = 1; again;) {
        again = 0;
        for (int i = 0; i < n; i++)
            if (at < parts[i].start + parts[i].sectors && parts[i].start < at + need) {
                at = (parts[i].start + parts[i].sectors + 2047) / 2048 * 2048;
                again = 1;
            }
    }
    return at + need <= end ? at : 0;
}

/* Adds the partition to a GPT, keeping both copies of the table right. */
static void gpt_add(int d, u64 start, u64 sectors, u8 *id, const char *file, int line) {
    static u8 head[512], backup[512];
    read(d, 1, 1, head, file, line);
    u32 count = le32(head + 80), size = le32(head + 12), table = (count + 3) / 4;
    read(d, le64(head + 72), table, entries, file, line);
    u32 slot = 0;
    while (slot < count && (le64(entries + 128 * slot) || le64(entries + 128 * slot + 8))) slot++;
    if (slot == count) OSERROR("the disk's partition table is full");
    u8 *e = entries + 128 * slot;
    memset(e, 0, 128);
    memcpy(e, BASIC_DATA, 16);
    memcpy(e + 16, id, 16);
    put(e + 32, start, 8);
    put(e + 40, start + sectors - 1, 8);
    for (int i = 0; i < 4; i++) e[56 + 2 * i] = "OSPy"[i];
    u32 sum = crc32(entries, count * 128);
    u64 other = le64(head + 32);
    memcpy(backup, head, 512);
    put(backup + 24, other, 8);
    put(backup + 32, 1, 8);
    put(backup + 72, other - table, 8);
    put(head + 88, sum, 4);
    put(backup + 88, sum, 4);
    put(head + 16, 0, 4);
    put(head + 16, crc32(head, size), 4);
    put(backup + 16, 0, 4);
    put(backup + 16, crc32(backup, size), 4);
    write(d, other - table, table, entries, file, line);
    write(d, other, 1, backup, file, line);
    write(d, le64(head + 72), table, entries, file, line);
    write(d, 1, 1, head, file, line);
}

/* ----- the firmware's boot menu (64-bit UEFI) ----- */
#ifdef __x86_64__
typedef u64 (__attribute__((ms_abi)) *GetVariable)(const u16 *, const u8 *, u32 *, u64 *, void *);
typedef u64 (__attribute__((ms_abi)) *SetVariable)(const u16 *, const u8 *, u32, u64, const void *);
static const u8 GLOBAL[16] = {0x61, 0xDF, 0xE4, 0x8B, 0xCA, 0x93, 0xD2, 0x11, 0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C};

/* Puts "ospy" first in the firmware's list. Where this fails, the loader is still on the disk. */
static void boot_entry(const Part *p, u32 mbr_id, const char *loader) {
    if (!py_efi_system) return;
    const u8 *services = *(const u8 **)(__UINTPTR_TYPE__)(py_efi_system + 88);
    GetVariable get = *(const GetVariable *)(services + 72);
    SetVariable set = *(const SetVariable *)(services + 88);
    static u8 option[256], old[512];
    static u16 order[128];
    memset(option, 0, sizeof option);
    put(option, 1, 4); /* active */
    u8 *at = option + 6;
    for (const char *s = "ospy"; *s; s++) at[0] = *s, at += 2;
    at += 2;
    u8 *path = at;
    at[0] = 4; at[1] = 1; put(at + 2, 42, 2); /* a partition */
    put(at + 4, p->index + 1, 4);
    put(at + 8, p->start, 8);
    put(at + 16, p->sectors, 8);
    if (p->gpt) memcpy(at + 24, p->id, 16);
    else put(at + 24, mbr_id, 4);
    at[40] = at[41] = p->gpt ? 2 : 1;
    at += 42;
    int length = 0;
    while (loader[length]) length++;
    at[0] = 4; at[1] = 4; put(at + 2, 4 + 2 * (length + 1), 2); /* a file */
    for (int i = 0; i < length; i++) at[4 + 2 * i] = loader[i];
    at += 4 + 2 * (length + 1);
    at[0] = 0x7F; at[1] = 0xFF; at[2] = 4; at += 4;
    put(option + 4, at - path, 2);
    /* Reuse our entry from an earlier install, or take a free number. */
    u16 name[9] = {'B', 'o', 'o', 't', '0', '0', '0', '0', 0};
    int number = -1, spare = -1;
    for (int i = 0; i < 64 && number < 0; i++) {
        name[6] = "0123456789ABCDEF"[i >> 4];
        name[7] = "0123456789ABCDEF"[i & 15];
        u64 size = sizeof old;
        u64 status = get(name, GLOBAL, 0, &size, old);
        if (status == 0x800000000000000EULL && spare < 0) spare = i; /* not found */
        else if (status == 0 && size > 16 && !memcmp(old + 6, option + 6, 10)) number = i;
    }
    if (number < 0) number = spare;
    if (number < 0) return;
    name[6] = "0123456789ABCDEF"[number >> 4];
    name[7] = "0123456789ABCDEF"[number & 15];
    if (set(name, GLOBAL, 7, at - option, option)) return;
    static const u16 boot_order[] = {'B', 'o', 'o', 't', 'O', 'r', 'd', 'e', 'r', 0};
    u64 size = sizeof order - 2;
    u64 status = get(boot_order, GLOBAL, 0, &size, order + 1);
    if (status == 0x800000000000000EULL) size = 0; /* there is none yet */
    else if (status || size > sizeof order - 2) return; /* never drop a list that cannot be read */
    int n = 1;
    for (u64 i = 0; i < size / 2; i++)
        if (order[i + 1] != number) order[n++] = order[i + 1];
    order[0] = number;
    set(boot_order, GLOBAL, 7, 2 * n, order);
}
#else
static void boot_entry(const Part *p, u32 mbr_id, const char *loader) { (void)p; (void)mbr_id; (void)loader; }
#endif

/* ----- installing ----- */
/* A stick holding a CD image is what we were started from, or someone's installer. */
static int is_cd_image(int d) {
    static u8 b[512];
    return disk_io(d, 64, 1, b, 0) && !memcmp(b + 1, "CD001", 5);
}
/* The first disk that is not one of those, or -1. */
static int target(void) {
    for (int d = 0; d < disk_count(); d++)
        if (!is_cd_image(d)) return d;
    return -1;
}

_Bool k_os_installed(const char *file, int line) {
    (void)file; (void)line;
    return !fs_source.memory && fs_source.start;
}

/* The loader for UEFI, as the build put it in the image; 0 if the build had none. */
static const Str *efi_loader(void) {
    const Str *path = py_cstr("/EFI/BOOT/BOOTX64.EFI");
    return fs_exists(path) ? k_fs_read(path, "boot", 0) : 0;
}

static void whole_disk(int d, _Bool erase, const char *file, int line) {
    u8 *image = fs_source.memory;
    static u8 first[512], zero[33 * 512];
    u64 first_part = le32(image + 454), end = first_part + le32(image + 458), loaded = fs_source.sectors;
    if (disk_sectors(d) < end) OSERROR("the hard disk is too small");
    /* A disk with anything where tables and file systems begin is in use: its first
       megabyte (some file systems start 64 KiB in) and the spare table at its end. */
    for (u64 lba = 0; !erase && lba < 2048 + 33; lba += 1) {
        u64 at = lba < 2048 ? lba : disk_sectors(d) - 33 + (lba - 2048);
        if (at >= disk_sectors(d)) continue;
        read(d, at, 1, first, file, line);
        for (int i = 0; i < 512; i++)
            if (first[i]) OSERROR("the disk has data on it; install(erase=True) would destroy all of it");
    }
    const Str *loader = py_uefi ? efi_loader() : 0;
    if (py_uefi && !loader) OSERROR("this build has no UEFI loader");
    put(image + 440, hw_us() * 2654435761u | 1, 4); /* the disk's identity */
    /* A leftover second copy of an old table would confuse other systems. */
    if (disk_sectors(d) > end + 33) write(d, disk_sectors(d) - 33, 33, zero, file, line);
    /* The first sectors go last, so that a disk half written does not look bootable. */
    if (loaded > 128) write(d, 128, loaded - 128, image + 128 * 512, file, line);
    write(d, 0, loaded < 128 ? loaded : 128, image, file, line);
    disk_flush(d);
    if (py_uefi) {
        Part p = {first_part, end - first_part, 0, 0x0C, 0, {0}, {0}};
        boot_entry(&p, le32(image + 440), "\\EFI\\BOOT\\BOOTX64.EFI");
    }
}

static void beside(int d, _Bool bootloader, const char *file, int line) {
    u8 *image = fs_source.memory;
    Source cd = fs_source;
    u64 offset = le32(image + 454), need = le32(image + 458);
    static u8 mbr[512];
    int n = disk_partitions(d, parts, PARTS);
    if (n < 0) OSERROR("the disk has no partition table to add to");
    read(d, 0, 1, mbr, file, line);
    int gpt = 0, slot = -1;
    for (int i = 0; i < 4; i++) {
        if (mbr[446 + 16 * i + 4] == 0xEE) gpt = 1;
        else if (!mbr[446 + 16 * i + 4] && slot < 0) slot = i;
    }
    for (int i = 0; i < n; i++)
        if (fs_is_ours(d, parts[i].start)) OSERROR("this disk already has OSPy");

    u64 first = 2048, end = disk_sectors(d);
    static u8 head[512];
    if (gpt) {
        read(d, 1, 1, head, file, line);
        first = le64(head + 40) > first ? le64(head + 40) : first;
        end = le64(head + 48) + 1;
    } else {
        if (slot < 0) OSERROR("all four partitions are in use");
        if (end > 0xFFFFFFFFULL) end = 0xFFFFFFFFULL;
    }
    u64 at = gap(n, first, end, need);
    if (!at) OSERROR("not enough unpartitioned space; shrink a partition first");

    /* Check everything about the bootloader before anything is written. */
    u64 core_sectors = 0, core_at = 1;
    const Part *esp = 0;
    const Str *loader = 0;
    if (bootloader && py_uefi) {
        for (int i = 0; i < n; i++)
            if (parts[i].gpt ? !memcmp(parts[i].kind, EFI_SYSTEM, 16) : parts[i].type == 0xEF) esp = &parts[i];
        if (!esp) OSERROR("no EFI system partition; use install(alongside=True, bootloader=False)");
        loader = efi_loader();
        if (!loader) OSERROR("this build has no UEFI loader");
        int fat = fs_mount((Source){0, 0, d, esp->start, esp->sectors});
        int room = fat && fs_room(loader->len);
        fs_mount(cd);
        if (!fat) OSERROR("the EFI system partition is not FAT32");
        if (!room) OSERROR("the EFI system partition is full");
    } else if (bootloader) {
        u64 last = offset * 512;
        while (last > 512 && !image[last - 1]) last--;
        core_sectors = (last - 512 + 511) / 512;
        u64 room = 0;
        if (gpt) {
            for (int i = 0; i < n; i++)
                if (!memcmp(parts[i].kind, BIOS_BOOT, 16)) core_at = parts[i].start, room = parts[i].sectors;
        } else {
            room = 2047;
            for (int i = 0; i < n; i++)
                if (parts[i].start <= room) room = parts[i].start - 1;
        }
        if (room < core_sectors) OSERROR("no room for the bootloader; use install(alongside=True, bootloader=False)");
    }

    /* The files go into free space, then what points at them. */
    put(image + offset * 512 + 28, at, 4);
    write(d, at, cd.sectors - offset, image + offset * 512, file, line);
    Part mine = {at, need, slot, 0x0C, 0, {0}, {0}};
    if (esp) {
        /* Whatever goes wrong there, come back to the CD's files before saying so. */
        Handler back;
        py_push(&back);
        if (py_setjmp(back.ctx)) {
            fs_mount(cd);
            py_throw(py_state.exc);
        }
        fs_mount((Source){0, 0, d, esp->start, esp->sectors});
        fs_make_folder(py_cstr("/EFI"));
        fs_make_folder(py_cstr("/EFI/ospy"));
        k_fs_write(py_cstr("/EFI/ospy/grubx64.efi"), loader, file, line);
        py_pop();
        fs_mount(cd);
    }
    if (gpt) {
        u64 seed = hw_us() * 0x9E3779B97F4A7C15ULL ^ (u64)hw_epoch();
        for (int i = 0; i < 16; i++) mine.id[i] = (seed >> (i % 8 * 8)) + i * 37;
        gpt_add(d, at, need, mine.id, file, line);
        /* The firmware counts entries from the slot, so find which one was taken. */
        int m = disk_partitions(d, parts, PARTS);
        for (int i = 0; i < m; i++)
            if (parts[i].start == at) mine = parts[i];
    } else {
        u8 *e = mbr + 446 + 16 * slot;
        static const u8 whole[8] = {0, 0xFE, 0xFF, 0xFF, 0x0C, 0xFE, 0xFF, 0xFF};
        memcpy(e, whole, 8);
        put(e + 8, at, 4);
        put(e + 12, need, 4);
        if (!le32(mbr + 440)) put(mbr + 440, hw_us() * 2654435761u | 1, 4);
        write(d, 0, 1, mbr, file, line);
    }
    if (core_sectors) {
        /* GRUB's first sector says where the rest is, and the rest says where it goes on. */
        put(image + 512 + 0x1F4, core_at + 1, 8);
        write(d, core_at, core_sectors, image + 512, file, line);
        memcpy(mbr, image, 440);
        put(mbr + 0x5C, core_at, 8);
        write(d, 0, 1, mbr, file, line);
        put(image + 512 + 0x1F4, 2, 8);
    }
    disk_flush(d);
    if (esp) boot_entry(&mine, le32(mbr + 440), "\\EFI\\ospy\\grubx64.efi");
}

void k_os_install(_Bool erase, _Bool alongside, _Bool bootloader, const char *file, int line) {
    if (!fs_source.memory) OSERROR(fs_source.start ? "this OS is already installed" : "install from the CD the build made");
    int d = target();
    if (d < 0) OSERROR("no hard disk to install on");
    if (erase && alongside) OSERROR("erase and alongside cannot be used together");
    fs_sync(file, line);
    if (alongside) beside(d, bootloader, file, line);
    else whole_disk(d, erase, file, line);
    cd_eject();
}

/* What to add to another system's GRUB so that it offers this OS. */
const Str *k_os_grub_entry(const char *file, int line) {
    (void)file; (void)line;
    return py_cstr("menuentry \"ospy\" {\n"
                   "    insmod part_gpt\n"
                   "    insmod part_msdos\n"
                   "    insmod fat\n"
                   "    search --no-floppy --file --set=root /boot/ospy/menu.cfg\n"
                   "    configfile ($root)/boot/ospy/menu.cfg\n"
                   "}\n");
}
