/* kernel.filesys (fat32): files on the first ATA disk, or in memory on a CD that can install itself. */
#include "x86_io.h"
void *memcpy(void *, const void *, __SIZE_TYPE__);

static u32 info_sector;
static u32 fat_start, data_start, root_cluster, per_cluster, fat_size, fats, clusters;
static int mounted;
static u8 *volume;          /* a whole disk in memory, used instead of the real one */
static u32 volume_sectors;
static u32 partition;       /* where the file system starts */

static int wait_disk(int data) {
    for (int i = 0; i < 1000000; i++) {
        u8 s = inb(0x1F7);
        if (s == 0xFF || (s & 0x21)) return 0;
        if (!(s & 0x80) && (!data || (s & 8))) return 1;
    }
    return 0;
}

static void command(u32 lba, u32 count, u8 code) {
    outb(0x1F6, 0xE0 | ((lba >> 24) & 15));
    outb(0x1F2, count);
    outb(0x1F3, lba); outb(0x1F4, lba >> 8); outb(0x1F5, lba >> 16);
    outb(0x1F7, code);
}

/* With a bus-mastering controller the card moves a whole run of sectors itself.
   It goes through one buffer. A single piece may not cross a 64 KiB boundary, so
   the buffer is handed over in two parts. */
__attribute__((section(".heap"), aligned(4096))) static u8 bounce[65536];
static struct { u32 addr, size_and_end; } prd[2] __attribute__((aligned(16)));
static u16 dma; /* the controller's ports, or 0 */

static void dma_init(void) {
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

static int transfer_dma(u32 lba, u32 count, u8 *data, int writing) {
    u32 bytes = count * 512;
    u8 direction = writing ? 0 : 8;
    if (writing) memcpy(bounce, data, bytes);
    u32 at = (u32)(__UINTPTR_TYPE__)bounce, first = 0x10000 - (at & 0xFFFF);
    if (first > bytes) first = bytes;
    /* A size of 0 means 64 KiB; the top bit marks the last part. */
    prd[0].addr = at;
    prd[0].size_and_end = (first & 0xFFFF) | (first == bytes ? 0x80000000 : 0);
    prd[1].addr = at + first;
    prd[1].size_and_end = ((bytes - first) & 0xFFFF) | 0x80000000;
    outb(dma, 0);
    outl(dma + 4, (u32)(__UINTPTR_TYPE__)prd);
    outb(dma + 2, inb(dma + 2) | 6); /* clear "done" and "error" */
    outb(dma, direction);
    command(lba, count, writing ? 0xCA : 0xC8);
    __asm__ volatile("" : : : "memory");
    outb(dma, direction | 1);
    u8 state = 0;
    for (u64 end = hw_us() + 5000000; !(state & 6) && hw_us() < end;) state = inb(dma + 2);
    outb(dma, 0);
    if ((state & 2) || !(state & 4) || !wait_disk(0)) return 0;
    __asm__ volatile("" : : : "memory");
    if (!writing) memcpy(data, bounce, bytes);
    return 1;
}

static int disk_transfer(u32 lba, u32 count, u8 *data, int writing) {
    if (!wait_disk(0)) return 0;
    if (dma) {
        if (transfer_dma(lba, count, data, writing)) return 1;
        dma = 0; /* not this disk: carry on the slow way */
        if (!wait_disk(0)) return 0;
    }
    command(lba, count, writing ? 0x30 : 0x20);
    for (u32 s = 0; s < count; s++, data += 512) {
        if (!wait_disk(1)) return 0;
        if (writing) outsw(0x1F0, data, 256);
        else insw(0x1F0, data, 256);
    }
    return !writing || wait_disk(0);
}
/* Sectors of the file system. */
static int transfer(u32 lba, u32 count, u8 *data, int writing) {
    lba += partition;
    if (!volume) return disk_transfer(lba, count, data, writing);
    if (lba > volume_sectors || count > volume_sectors - lba) return 0;
    u8 *at = volume + (u64)lba * 512;
    memcpy(writing ? at : data, writing ? data : at, count * 512);
    return 1;
}
static int read_sector(u32 lba, u8 *out) { return transfer(lba, 1, out, 0); }
static int write_sector(u32 lba, const u8 *in) { return transfer(lba, 1, (u8 *)in, 1); }
static void flush_disk(void) { outb(0x1F7, 0xE7); wait_disk(0); }

/* One sector of the allocation table is kept in memory; chains are read from it. */
static u8 table[512];
static u32 table_at;
static int table_dirty;
static int table_flush(void);

static u32 le16(const u8 *p) { return p[0] | p[1] << 8; }
static u32 le32(const u8 *p) { return le16(p) | le16(p + 2) << 16; }

void fs_init(void) {
    u8 b[512];
    dma_init();
    if (py_volume) {
        volume = (u8 *)(__UINTPTR_TYPE__)py_volume;
        volume_sectors = (py_volume_end - py_volume) / 512;
    }
    if (!read_sector(0, b) || le16(b + 510) != 0xAA55) return;
    if (le16(b + 11) != 512 && b[450] == 0x0C) { /* a partition table: the files are in the first partition */
        partition = le32(b + 454);
        if (!read_sector(0, b)) return;
    }
    if (le16(b + 510) != 0xAA55 || le16(b + 11) != 512) return;
    per_cluster = b[13];
    fat_start = le16(b + 14);
    fats = b[16];
    fat_size = le32(b + 36);
    data_start = fat_start + fats * fat_size;
    clusters = per_cluster ? (le32(b + 32) - data_start) / per_cluster : 0;
    root_cluster = le32(b + 44);
    info_sector = le16(b + 48);
    mounted = per_cluster != 0;
}

static u32 *entry_for(u32 c, const char *file, int line) {
    u32 lba = fat_start + c / 128;
    if (lba != table_at) {
        if (!table_flush() || !read_sector(lba, table)) py_fail("OSError", "disk read failed", file, line);
        table_at = lba;
    }
    return (u32 *)table + c % 128;
}
static u32 next_cluster(u32 c, const char *file, int line) { return *entry_for(c, file, line) & 0x0FFFFFFF; }

static char lower(char c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; }

static int same_name(const char *a, const char *b, i64 n) {
    for (i64 i = 0; i < n; i++) if (!a[i] || lower(a[i]) != lower(b[i])) return 0;
    return a[n] == 0;
}

#define EOC 0x0FFFFFF8

static void io_fail(const char *file, int line) { py_fail("OSError", "disk write failed", file, line); }
static void read_or_fail(u32 lba, u8 *b, const char *file, int line) {
    if (!read_sector(lba, b)) py_fail("OSError", "disk read failed", file, line);
}
static void write_or_fail(u32 lba, const u8 *b, const char *file, int line) {
    if (!write_sector(lba, b)) io_fail(file, line);
}
static u32 sector_of(u32 cluster, u32 s) { return data_start + (cluster - 2) * per_cluster + s; }

static u32 free_hint = 2;

static int table_flush(void) {
    if (!table_dirty) return 1;
    table_dirty = 0;
    for (u32 f = 0; f < fats; f++)
        if (!write_sector(table_at + f * fat_size, table)) return 0;
    return 1;
}
/* Every operation that changed the table ends here. */
static void commit(const char *file, int line) {
    if (!table_flush()) io_fail(file, line);
    flush_disk();
}

static void set_fat(u32 c, u32 value, const char *file, int line) {
    /* The volume's cached free-space count goes stale once we write: mark it unknown. */
    if (info_sector) {
        u8 b[512];
        if (read_sector(info_sector, b) && le32(b) == 0x41615252) {
            for (int i = 488; i < 496; i++) b[i] = 0xFF;
            write_or_fail(info_sector, b, file, line);
        }
        info_sector = 0;
    }
    u32 *e = entry_for(c, file, line);
    *e = (*e & 0xF0000000) | value;
    table_dirty = 1;
}

/* `clear` zeroes the new cluster, which folders need. */
static u32 new_cluster(u32 after, int clear, const char *file, int line) {
    static const u8 zero[512];
    for (u32 n = 0; n < clusters; n++) {
        u32 c = 2 + (free_hint - 2 + n) % clusters;
        if (next_cluster(c, file, line)) continue;
        set_fat(c, 0x0FFFFFFF, file, line);
        if (after) set_fat(after, c, file, line);
        for (u32 s = 0; clear && s < per_cluster; s++) write_or_fail(sector_of(c, s), zero, file, line);
        free_hint = c + 1;
        return c;
    }
    py_fail("OSError", "disk is full", file, line);
}

static void free_chain(u32 c, const char *file, int line) {
    while (c >= 2 && c < EOC) {
        u32 next = next_cluster(c, file, line);
        set_fat(c, 0, file, line);
        if (c < free_hint) free_hint = c;
        c = next;
    }
}

/* Position of the i-th 32-byte entry of a folder; 0 when the folder ends first. */
static int slot(u32 dir, u32 i, u32 *lba, u32 *off, const char *file, int line) {
    u32 per = per_cluster * 16;
    for (; i >= per; i -= per) {
        dir = next_cluster(dir, file, line);
        if (dir < 2 || dir >= EOC) return 0;
    }
    *lba = sector_of(dir, i / 16);
    *off = i % 16 * 32;
    return 1;
}

typedef struct {
    char name[261];
    u32 cluster, size;
    int is_dir;
    u32 first, last; /* entry numbers: long-name parts, then the short entry */
} Entry;

static const int lfn_at[13] = {1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30};

/* Reads the next real entry at or after *i. */
static int next_entry(u32 dir, u32 *i, Entry *out, const char *file, int line) {
    u8 b[512];
    int have_long = 0;
    u32 lba, off, loaded = 0;
    for (; slot(dir, *i, &lba, &off, file, line); (*i)++) {
        if (lba != loaded) { read_or_fail(lba, b, file, line); loaded = lba; }
        u8 *e = b + off;
        if (e[0] == 0) return 0;
        if (e[0] == 0xE5) { have_long = 0; continue; }
        if (e[11] == 0x0F) {
            int seq = (e[0] & 0x1F) - 1;
            if (seq < 0 || seq >= 20) continue;
            if (e[0] & 0x40) { out->name[(seq + 1) * 13] = 0; out->first = *i; have_long = 1; }
            for (int k = 0; k < 13; k++) out->name[seq * 13 + k] = (char)e[lfn_at[k]];
            continue;
        }
        if ((e[11] & 8) || e[0] == '.') { have_long = 0; continue; }
        if (!have_long) {
            int n = 0;
            for (int k = 0; k < 8 && e[k] != ' '; k++) out->name[n++] = e[k] >= 'A' && e[k] <= 'Z' && (e[12] & 8) ? e[k] + 32 : e[k];
            if (e[8] != ' ') {
                out->name[n++] = '.';
                for (int k = 8; k < 11 && e[k] != ' '; k++) out->name[n++] = e[k] >= 'A' && e[k] <= 'Z' && (e[12] & 16) ? e[k] + 32 : e[k];
            }
            out->name[n] = 0;
            out->first = *i;
        }
        out->cluster = le16(e + 26) | le16(e + 20) << 16;
        out->size = le32(e + 28);
        out->is_dir = (e[11] & 0x10) != 0;
        out->last = (*i)++;
        return 1;
    }
    return 0;
}

static int find(u32 dir, const char *name, i64 len, Entry *out, const char *file, int line) {
    for (u32 i = 0; next_entry(dir, &i, out, file, line);)
        if (same_name(out->name, name, len)) return 1;
    return 0;
}

/* ----- paths ----- */
static char cwd[512] = "/";

/* Makes an absolute path without ".", ".." or repeated slashes. */
static const Str *absolute(const Str *path, const char *file, int line) {
    char out[512];
    i64 n = 0;
    const Str *full = path;
    if (!path->len || path->data[0] != '/') full = py_concat(py_concat(py_cstr(cwd), py_cstr("/"), file, line), path, file, line);
    for (i64 i = 0; i < full->len;) {
        if (full->data[i] == '/') { i++; continue; }
        i64 j = i;
        while (j < full->len && full->data[j] != '/') j++;
        if (j - i == 2 && full->data[i] == '.' && full->data[i + 1] == '.') {
            while (n && out[--n] != '/') {}
        } else if (!(j - i == 1 && full->data[i] == '.')) {
            if (n + (j - i) + 2 > (i64)sizeof out) py_fail("OSError", "path is too long", file, line);
            out[n++] = '/';
            while (i < j) out[n++] = full->data[i++];
        }
        i = j;
    }
    if (!n) out[n++] = '/';
    return py_str_new(out, n, file, line);
}

typedef struct {
    int found, is_dir;
    u32 parent;          /* folder holding the last part; 0 if a folder on the way is missing */
    u32 cluster;
    const char *name;    /* last part */
    i64 name_len;
    Entry entry;
    const Str *full;
} Place;

static void walk(const Str *path, Place *p, const char *file, int line) {
    if (!mounted) py_fail("OSError", "no FAT32 disk attached", file, line);
    p->full = absolute(path, file, line);
    const char *s = p->full->data;
    i64 len = p->full->len;
    p->found = 1; p->is_dir = 1; p->cluster = root_cluster; p->parent = 0; p->name = s; p->name_len = 0;
    for (i64 i = 1; i < len;) {
        i64 j = i;
        while (j < len && s[j] != '/') j++;
        u32 dir = p->cluster;
        if (!p->found || !p->is_dir) { p->found = 0; p->parent = 0; return; }
        p->parent = dir; p->name = s + i; p->name_len = j - i;
        if (find(dir, s + i, j - i, &p->entry, file, line)) {
            p->is_dir = p->entry.is_dir;
            p->cluster = p->entry.is_dir && !p->entry.cluster ? root_cluster : p->entry.cluster;
        } else {
            p->found = 0;
            if (j < len) p->parent = 0;
        }
        i = j + 1;
    }
}

/* ----- creating and removing entries ----- */
static int short_ok(char c) {
    return (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '~';
}

static int short_taken(u32 dir, const u8 *name, const char *file, int line) {
    u8 b[512];
    u32 lba, off, loaded = 0;
    for (u32 i = 0; slot(dir, i, &lba, &off, file, line); i++) {
        if (lba != loaded) { read_or_fail(lba, b, file, line); loaded = lba; }
        if (!b[off]) return 0;
        if (b[off] == 0xE5 || b[off + 11] == 0x0F) continue;
        int k = 0;
        while (k < 11 && b[off + k] == name[k]) k++;
        if (k == 11) return 1;
    }
    return 0;
}

/* The computer's clock in the form FAT stores it. */
static void stamp(u8 *e) {
    i64 t = hw_epoch(), days = t / 86400, secs = t % 86400;
    i64 z = days + 719468, era = z / 146097, doe = z - era * 146097;
    i64 yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    i64 doy = doe - (365 * yoe + yoe / 4 - yoe / 100), mp = (5 * doy + 2) / 153;
    i64 day = doy - (153 * mp + 2) / 5 + 1, month = mp < 10 ? mp + 3 : mp - 9;
    u16 date = (u16)((yoe + era * 400 + (month <= 2) - 1980) << 9 | month << 5 | day);
    u16 time = (u16)(secs / 3600 << 11 | secs / 60 % 60 << 5 | secs % 60 / 2);
    e[14] = e[22] = time; e[15] = e[23] = time >> 8;
    e[16] = e[18] = e[24] = date; e[17] = e[19] = e[25] = date >> 8;
}

/* Adds `name` to a folder, with a long-name record so that any name keeps its spelling. */
static void create(u32 dir, const char *name, i64 len, int attr, u32 cluster, u32 *out_lba, u32 *out_off,
                   const char *file, int line) {
    if (len < 1 || len > 255) py_fail("OSError", "name must be 1 to 255 characters", file, line);
    for (i64 i = 0; i < len; i++) {
        char c = name[i];
        if ((u8)c < 32 || c == '/' || c == '\\' || c == ':' || c == '*' || c == '?' || c == '"' || c == '<' || c == '>' || c == '|')
            py_fail("OSError", "name contains a character that is not allowed", file, line);
    }
    if (name[len - 1] == '.' || name[len - 1] == ' ') py_fail("OSError", "name cannot end with a dot or space", file, line);

    u8 alias[11];
    for (int i = 0; i < 11; i++) alias[i] = ' ';
    i64 dot = len - 1;
    while (dot > 0 && name[dot] != '.') dot--;
    int n = 0;
    for (i64 i = 0; i < (dot > 0 ? dot : len) && n < 6; i++) {
        char c = name[i] >= 'a' && name[i] <= 'z' ? name[i] - 32 : name[i];
        if (short_ok(c)) alias[n++] = c;
    }
    if (!n) alias[n++] = 'F';
    if (dot > 0)
        for (i64 i = dot + 1, e = 8; i < len && e < 11; i++) {
            char c = name[i] >= 'a' && name[i] <= 'z' ? name[i] - 32 : name[i];
            if (short_ok(c)) alias[e++] = c;
        }
    u8 base[6];
    for (int i = 0; i < 6; i++) base[i] = alias[i];
    for (u32 number = 1;; number++) {
        char digits[7]; int d = 0;
        for (u32 v = number; v; v /= 10) digits[d++] = '0' + v % 10;
        int keep = n < 7 - d ? n : 7 - d;
        for (int i = 0; i < 8; i++) alias[i] = ' ';
        for (int i = 0; i < keep; i++) alias[i] = base[i];
        alias[keep] = '~';
        for (int i = 0; i < d; i++) alias[keep + 1 + i] = digits[d - 1 - i];
        if (!short_taken(dir, alias, file, line)) break;
        if (number > 999999) py_fail("OSError", "too many similar names", file, line);
    }
    u8 check = 0;
    for (int i = 0; i < 11; i++) check = (u8)((check >> 1) + (check << 7) + alias[i]);

    int parts = (int)((len + 12) / 13), need = parts + 1, run = 0;
    u32 lba, off, at = 0;
    u8 b[512];
    /* Find `need` free entries in a row, growing the folder if there are none. */
    for (u32 i = 0;; i++) {
        if (!slot(dir, i, &lba, &off, file, line)) {
            u32 last = dir, next;
            while ((next = next_cluster(last, file, line)) >= 2 && next < EOC) last = next;
            new_cluster(last, 1, file, line);
            slot(dir, i, &lba, &off, file, line);
        }
        read_or_fail(lba, b, file, line);
        if (b[off] == 0 || b[off] == 0xE5) {
            if (!run) at = i;
            if (++run == need) break;
        } else run = 0;
    }
    for (int k = 0; k < need; k++) {
        slot(dir, at + k, &lba, &off, file, line);
        read_or_fail(lba, b, file, line);
        u8 *e = b + off;
        for (int i = 0; i < 32; i++) e[i] = 0;
        if (k < parts) {
            int seq = parts - k;
            e[0] = seq | (k == 0 ? 0x40 : 0);
            e[11] = 0x0F;
            e[13] = check;
            for (int c = 0; c < 13; c++) {
                i64 p = (seq - 1) * 13 + c;
                u16 ch = p < len ? (u8)name[p] : p == len ? 0 : 0xFFFF;
                e[lfn_at[c]] = ch; e[lfn_at[c] + 1] = ch >> 8;
            }
        } else {
            for (int i = 0; i < 11; i++) e[i] = alias[i];
            e[11] = attr;
            stamp(e);
            e[26] = cluster; e[27] = cluster >> 8; e[20] = cluster >> 16; e[21] = cluster >> 24;
            *out_lba = lba; *out_off = off;
        }
        write_or_fail(lba, b, file, line);
    }
}

static void erase(u32 dir, const Entry *entry, const char *file, int line) {
    u32 lba, off;
    u8 b[512];
    for (u32 i = entry->first; i <= entry->last; i++) {
        if (!slot(dir, i, &lba, &off, file, line)) break;
        read_or_fail(lba, b, file, line);
        b[off] = 0xE5;
        write_or_fail(lba, b, file, line);
    }
}

/* ----- contents ----- */
/* Sectors in a row on disk are moved with one command. */
static void load(u32 cluster, u32 size, u8 *to, const char *file, int line) {
    u32 done = 0;
    u8 b[512];
    while (done < size && cluster >= 2 && cluster < EOC) {
        u32 first = cluster, run = 1, next = next_cluster(cluster, file, line);
        while (next == first + run && (run + 1) * per_cluster <= 128) next = next_cluster(first + run++, file, line);
        u32 sectors = run * per_cluster, whole = (size - done) / 512;
        if (whole > sectors) whole = sectors;
        if (whole && !transfer(sector_of(first, 0), whole, to + done, 0)) py_fail("OSError", "disk read failed", file, line);
        done += whole * 512;
        if (whole < sectors && done < size) {
            read_or_fail(sector_of(first, 0) + whole, b, file, line);
            memcpy(to + done, b, size - done);
            done = size;
        }
        cluster = next;
    }
}

static const Str empty = {0, ""};

static const Str *contents(const Place *p, const char *file, int line) {
    char *data = py_alloc((i64)p->entry.size + 1, file, line);
    load(p->cluster, p->entry.size, (u8 *)data, file, line);
    Str *s = py_alloc(sizeof(Str), file, line);
    s->len = p->entry.size; s->data = data;
    return s;
}

/* Replaces a file's contents, creating it if needed. */
static void save(const Str *path, const Str *s, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    u32 lba, off;
    if (p.found && p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    if (p.found) {
        slot(p.parent, p.entry.last, &lba, &off, file, line);
        free_chain(p.cluster, file, line);
    } else {
        if (!p.parent) py_fail("FileNotFoundError", p.full->data, file, line);
        create(p.parent, p.name, p.name_len, 0x20, 0, &lba, &off, file, line);
    }
    u32 first = 0, last = 0, done = 0, start = 0, waiting = 0;
    u8 b[512];
    while (done + waiting * 512 < s->len) {
        last = new_cluster(last, 0, file, line);
        if (!first) first = last;
        u32 lba_now = sector_of(last, 0);
        if (waiting && (lba_now != start + waiting || waiting + per_cluster > 128)) {
            if (!transfer(start, waiting, (u8 *)s->data + done, 1)) io_fail(file, line);
            done += waiting * 512;
            waiting = 0;
        }
        for (u32 sec = 0; sec < per_cluster && done + waiting * 512 < s->len; sec++) {
            if (s->len - done - waiting * 512 >= 512) {
                if (!waiting) start = lba_now + sec;
                waiting++;
            } else { /* the last, partly filled sector */
                if (waiting && !transfer(start, waiting, (u8 *)s->data + done, 1)) io_fail(file, line);
                done += waiting * 512;
                waiting = 0;
                for (u32 i = 0; i < 512; i++) b[i] = done < s->len ? (u8)s->data[done++] : 0;
                write_or_fail(sector_of(last, sec), b, file, line);
            }
        }
    }
    if (waiting && !transfer(start, waiting, (u8 *)s->data + done, 1)) io_fail(file, line);
    read_or_fail(lba, b, file, line);
    u8 *e = b + off;
    e[26] = first; e[27] = first >> 8; e[20] = first >> 16; e[21] = first >> 24;
    for (int i = 0; i < 4; i++) e[28 + i] = (u32)s->len >> (8 * i);
    u8 born[6] = {e[14], e[15], e[16], e[17]};
    stamp(e);
    for (int i = 0; i < 4; i++) e[14 + i] = born[i];
    write_or_fail(lba, b, file, line);
    commit(file, line);
}

File *py_open(const Str *path, const Str *mode, const char *file, int line) {
    char m = mode->len ? mode->data[0] : 'r';
    if ((m != 'r' && m != 'w' && m != 'a') || mode->len > 2 || (mode->len == 2 && mode->data[1] != 't'))
        py_fail("ValueError", "file mode must be \"r\", \"w\" or \"a\"", file, line);
    Place p;
    walk(path, &p, file, line);
    if (p.found && p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    if (!p.found && (m == 'r' || !p.parent)) py_fail("FileNotFoundError", p.full->data, file, line);
    File *f = py_alloc(sizeof(File), file, line);
    f->path = p.full; f->mode = m; f->content = &empty;
    if (p.found && m != 'w') f->content = contents(&p, file, line);
    return f;
}

const Str *py_read(File *f, const char *file, int line) {
    if (f->closed) py_fail("ValueError", "I/O operation on closed file", file, line);
    if (f->mode != 'r') py_fail("OSError", "file is not open for reading", file, line);
    const Str *r = f->content;
    f->content = &empty;
    return r;
}
void py_write(File *f, const Str *s, const char *file, int line) {
    if (f->closed) py_fail("ValueError", "I/O operation on closed file", file, line);
    if (f->mode == 'r') py_fail("OSError", "file is not open for writing", file, line);
    /* Grow by doubling, so many small writes stay cheap. */
    i64 len = f->content->len;
    Str *c = (Str *)f->content;
    if (len + s->len > f->cap) {
        i64 cap = f->cap ? f->cap : 512;
        while (cap < len + s->len) cap *= 2;
        char *data = py_alloc(cap + 1, file, line);
        memcpy(data, c->data, len);
        c = py_alloc(sizeof(Str), file, line);
        c->data = data;
        f->content = c;
        f->cap = cap;
    }
    memcpy((char *)c->data + len, s->data, s->len);
    c->len = len + s->len;
}
/* Written data reaches the disk here. */
void py_close(File *f) {
    if (!f->closed && f->mode != 'r') save(f->path, f->content, "close()", 0);
    f->closed = 1;
}

/* ----- kernel.filesys ----- */
static const Str *join(const Str *dir, const Str *name, const char *file, int line) {
    for (i64 i = 0; i < name->len; i++)
        if (name->data[i] == '/') py_fail("ValueError", "the name cannot contain '/'; put folders in the first argument", file, line);
    if (!name->len) py_fail("ValueError", "the name is empty", file, line);
    return py_concat(py_concat(dir, py_cstr("/"), file, line), name, file, line);
}
static void fresh(const Str *dir, const Str *name, Place *p, const char *file, int line) {
    walk(join(dir, name, file, line), p, file, line);
    if (p->found) py_fail("FileExistsError", p->full->data, file, line);
    if (!p->parent) py_fail("FileNotFoundError", p->full->data, file, line);
}

void k_fs_mkfile(const Str *dir, const Str *name, const char *file, int line) {
    Place p;
    u32 lba, off;
    fresh(dir, name, &p, file, line);
    create(p.parent, p.name, p.name_len, 0x20, 0, &lba, &off, file, line);
    commit(file, line);
}

void k_fs_mkdir(const Str *dir, const Str *name, const char *file, int line) {
    Place p;
    u32 lba, off;
    fresh(dir, name, &p, file, line);
    u32 c = new_cluster(0, 1, file, line);
    u8 b[512] = {0};
    u32 up = p.parent == root_cluster ? 0 : p.parent;
    for (int k = 0; k < 2; k++) { /* "." and ".." */
        u8 *e = b + 32 * k;
        for (int i = 0; i < 11; i++) e[i] = i <= k ? '.' : ' ';
        e[11] = 0x10;
        stamp(e);
        u32 to = k ? up : c;
        e[26] = to; e[27] = to >> 8; e[20] = to >> 16; e[21] = to >> 24;
    }
    write_or_fail(sector_of(c, 0), b, file, line);
    create(p.parent, p.name, p.name_len, 0x10, c, &lba, &off, file, line);
    commit(file, line);
}

void k_fs_rmfile(const Str *path, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    free_chain(p.cluster, file, line);
    erase(p.parent, &p.entry, file, line);
    commit(file, line);
}

void k_fs_rmdir(const Str *path, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (!p.is_dir) py_fail("OSError", "not a folder", file, line);
    if (!p.parent) py_fail("OSError", "the root folder cannot be removed", file, line);
    Entry inside;
    u32 i = 0;
    if (next_entry(p.cluster, &i, &inside, file, line)) py_fail("OSError", "folder is not empty", file, line);
    free_chain(p.cluster, file, line);
    erase(p.parent, &p.entry, file, line);
    commit(file, line);
}

List *k_fs_ls(const Str *path, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (!p.is_dir) py_fail("OSError", "not a folder", file, line);
    List *names = py_list(file, line);
    Entry e;
    for (u32 i = 0; next_entry(p.cluster, &i, &e, file, line);) {
        i64 n = 0;
        while (e.name[n]) n++;
        py_append(names, (u64)(__UINTPTR_TYPE__)py_str_new(e.name, n, file, line), file, line);
    }
    return names;
}

void k_fs_write(const Str *path, const Str *content, const char *file, int line) { save(path, content, file, line); }

const Str *k_fs_read(const Str *path, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    return contents(&p, file, line);
}

void k_fs_cd(const Str *path, const char *file, int line) {
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (!p.is_dir) py_fail("OSError", "not a folder", file, line);
    for (i64 i = 0; i <= p.full->len; i++) cwd[i] = p.full->data[i];
}
const Str *k_fs_cwd(const char *file, int line) { (void)file; (void)line; return py_cstr(cwd); }
_Bool k_fs_exists(const Str *path, const char *file, int line) { Place p; walk(path, &p, file, line); return p.found; }
_Bool k_fs_isdir(const Str *path, const char *file, int line) { Place p; walk(path, &p, file, line); return p.found && p.is_dir; }

/* ----- kernel.os: installing onto the disk ----- */
/* Waits until the drive at `port` is not busy, and for data if `want` is set. */
static int wait_cd(u16 port, u8 want) {
    for (int i = 0; i < 1000000; i++) {
        u8 s = inb(port + 7);
        if (s == 0 || s == 0xFF) return 0;
        if (!(s & 0x80) && ((s & 1) || !want || (s & want))) return !(s & 1);
    }
    return 0;
}

static int packet(u16 port, u8 code, u8 option) {
    u16 command[6] = {code, 0, option, 0, 0, 0};
    outb(port + 1, 0); outb(port + 4, 0); outb(port + 5, 8);
    outb(port + 7, 0xA0);
    if (!wait_cd(port, 8)) return 0;
    outsw(port, command, 6);
    return wait_cd(port, 0);
}

/* Takes the install CD out, so that the next start is from the disk. */
static void eject_cd(void) {
    static u16 identity[256];
    for (int drive = 0; drive < 4; drive++) {
        u16 port = drive < 2 ? 0x1F0 : 0x170;
        outb(port + 6, drive & 1 ? 0xB0 : 0xA0);
        for (int i = 0; i < 4; i++) inb(port + 7); /* give the drive time to answer */
        outb(port + 7, 0xA1); /* only CD drives answer this */
        if (!wait_cd(port, 8)) continue;
        insw(port, identity, 256);
        /* A drive reports a changed disc by failing the first command, so try again. */
        for (int i = 0; i < 3 && !packet(port, 0x1E, 0); i++) {} /* unlock the tray */
        for (int i = 0; i < 3 && !packet(port, 0x1B, 2); i++) {} /* open it */
    }
    outb(0x1F6, 0xE0);
}

_Bool k_os_installed(const char *file, int line) {
    (void)file; (void)line;
    return !volume && partition;
}

void k_os_install(_Bool erase, const char *file, int line) {
    static u8 first[512];
    if (!volume) py_fail("OSError", partition ? "this OS is already installed" : "install from the CD the build made", file, line);
    if (py_uefi) py_fail("OSError", "installing needs a BIOS boot, not UEFI", file, line);
    outb(0x1F6, 0xE0);
    outb(0x1F7, 0xEC); /* identify */
    u8 status = inb(0x1F7);
    if (!status || status == 0xFF || !wait_disk(1)) py_fail("OSError", "no hard disk to install on", file, line);
    static u16 identity[256];
    insw(0x1F0, identity, 256);
    /* The partition is bigger than what the CD holds of it. */
    if ((identity[60] | (u32)identity[61] << 16) < le32(volume + 454) + le32(volume + 458)) py_fail("OSError", "the hard disk is too small", file, line);
    /* A disk with anything at its start is in use. */
    for (u32 lba = 0; !erase && lba < 64; lba++) {
        if (!disk_transfer(lba, 1, first, 0)) py_fail("OSError", "disk read failed", file, line);
        for (int i = 0; i < 512; i++)
            if (first[i]) py_fail("OSError", "the disk has data on it; install(erase=True) would destroy all of it", file, line);
    }
    if (!table_flush()) py_fail("OSError", "disk write failed", file, line);
    /* The first sectors go last, so that a disk half written does not look bootable. */
    for (u32 done = 128; done < volume_sectors + 128; done += 128) {
        u32 lba = done < volume_sectors ? done : 0;
        u32 count = volume_sectors - lba < 128 ? volume_sectors - lba : 128;
        if (!disk_transfer(lba, count, volume + (u64)lba * 512, 1)) py_fail("OSError", "disk write failed", file, line);
    }
    flush_disk();
    eject_cd();
}
