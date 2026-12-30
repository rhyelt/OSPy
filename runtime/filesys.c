/* kernel.filesys (fat32): read files from the first ATA disk. */
#include "x86_io.h"

static u32 info_sector;
static u32 fat_start, data_start, root_cluster, per_cluster, fat_size, fats, clusters;
static int mounted;

static int wait_disk(int data) {
    for (int i = 0; i < 1000000; i++) {
        u8 s = inb(0x1F7);
        if (s == 0xFF || (s & 0x21)) return 0;
        if (!(s & 0x80) && (!data || (s & 8))) return 1;
    }
    return 0;
}

static int read_sector(u32 lba, u8 *out) {
    if (!wait_disk(0)) return 0;
    outb(0x1F6, 0xE0 | ((lba >> 24) & 15));
    outb(0x1F2, 1);
    outb(0x1F3, lba); outb(0x1F4, lba >> 8); outb(0x1F5, lba >> 16);
    outb(0x1F7, 0x20);
    if (!wait_disk(1)) return 0;
    for (int i = 0; i < 256; i++) ((u16 *)out)[i] = inw(0x1F0);
    return 1;
}

static int write_sector(u32 lba, const u8 *in) {
    if (!wait_disk(0)) return 0;
    outb(0x1F6, 0xE0 | ((lba >> 24) & 15));
    outb(0x1F2, 1);
    outb(0x1F3, lba); outb(0x1F4, lba >> 8); outb(0x1F5, lba >> 16);
    outb(0x1F7, 0x30);
    if (!wait_disk(1)) return 0;
    for (int i = 0; i < 256; i++) outw(0x1F0, ((const u16 *)in)[i]);
    outb(0x1F7, 0xE7); /* flush */
    return wait_disk(0);
}

static u32 le16(const u8 *p) { return p[0] | p[1] << 8; }
static u32 le32(const u8 *p) { return le16(p) | le16(p + 2) << 16; }

void fs_init(void) {
    u8 b[512];
    if (!read_sector(0, b) || le16(b + 510) != 0xAA55 || le16(b + 11) != 512) return;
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

static u32 next_cluster(u32 c, const char *file, int line) {
    u8 b[512];
    if (!read_sector(fat_start + c / 128, b)) py_fail("OSError", "disk read failed", file, line);
    return le32(b + (c % 128) * 4) & 0x0FFFFFFF;
}

static char lower(char c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; }

static int same_name(const char *a, const char *b, i64 n) {
    for (i64 i = 0; i < n; i++) if (!a[i] || lower(a[i]) != lower(b[i])) return 0;
    return a[n] == 0;
}

/* Find one path part in a directory. Handles long file names. */
static u32 found_lba, found_off;

static int find(u32 dir, const char *name, i64 len, u32 *cluster, u32 *size, int *is_dir,
                const char *file, int line) {
    static const int at[13] = {1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30};
    char lfn[261];
    int have_lfn = 0;
    u8 b[512];
    for (; dir >= 2 && dir < 0x0FFFFFF8; dir = next_cluster(dir, file, line)) {
        for (u32 s = 0; s < per_cluster; s++) {
            if (!read_sector(data_start + (dir - 2) * per_cluster + s, b))
                py_fail("OSError", "disk read failed", file, line);
            for (u8 *e = b; e < b + 512; e += 32) {
                if (e[0] == 0) return 0;
                if (e[0] == 0xE5) { have_lfn = 0; continue; }
                if (e[11] == 0x0F) {
                    int seq = (e[0] & 0x1F) - 1;
                    if (seq < 0 || seq >= 20) continue;
                    if (e[0] & 0x40) lfn[(seq + 1) * 13] = 0;
                    for (int i = 0; i < 13; i++) lfn[seq * 13 + i] = (char)e[at[i]];
                    have_lfn = 1;
                    continue;
                }
                char shortname[13];
                int n = 0;
                for (int i = 0; i < 8 && e[i] != ' '; i++) shortname[n++] = (char)e[i];
                if (e[8] != ' ') {
                    shortname[n++] = '.';
                    for (int i = 8; i < 11 && e[i] != ' '; i++) shortname[n++] = (char)e[i];
                }
                shortname[n] = 0;
                int hit = (have_lfn && same_name(lfn, name, len)) || same_name(shortname, name, len);
                have_lfn = 0;
                if (hit && !(e[11] & 8)) {
                    found_lba = data_start + (dir - 2) * per_cluster + s;
                    found_off = (u32)(e - b);
                    *cluster = le16(e + 26) | le16(e + 20) << 16;
                    *size = le32(e + 28);
                    *is_dir = (e[11] & 0x10) != 0;
                    return 1;
                }
            }
        }
    }
    return 0;
}

#define EOC 0x0FFFFFF8

static void io_fail(const char *file, int line) { py_fail("OSError", "disk write failed", file, line); }

static void set_fat(u32 c, u32 value, const char *file, int line) {
    u8 b[512];
    /* The volume's cached free-space count goes stale once we write: mark it unknown. */
    if (info_sector) {
        if (read_sector(info_sector, b) && le32(b) == 0x41615252) {
            for (int i = 488; i < 496; i++) b[i] = 0xFF;
            if (!write_sector(info_sector, b)) io_fail(file, line);
        }
        info_sector = 0;
    }
    if (!read_sector(fat_start + c / 128, b)) io_fail(file, line);
    u32 *e = (u32 *)b + c % 128;
    *e = (*e & 0xF0000000) | value;
    for (u32 f = 0; f < fats; f++)
        if (!write_sector(fat_start + f * fat_size + c / 128, b)) io_fail(file, line);
}

static u32 new_cluster(u32 after, const char *file, int line) {
    u8 b[512], zero[512] = {0};
    for (u32 c = 2; c < clusters + 2; c++) {
        if (!(c == 2 || c % 128 == 0) ? 0 : !read_sector(fat_start + c / 128, b)) io_fail(file, line);
        if (((u32 *)b)[c % 128] & 0x0FFFFFFF) continue;
        set_fat(c, 0x0FFFFFFF, file, line);
        if (after) set_fat(after, c, file, line);
        for (u32 s = 0; s < per_cluster; s++)
            if (!write_sector(data_start + (c - 2) * per_cluster + s, zero)) io_fail(file, line);
        return c;
    }
    py_fail("OSError", "disk is full", file, line);
}

/* Follows a path; returns 0 if the last part is missing (then *parent is its folder). */
static int walk(const char *path, i64 len, u32 *cluster, u32 *size, int *is_dir,
                u32 *parent, i64 *name_at, const char *file, int line) {
    *cluster = root_cluster; *size = 0; *is_dir = 1; *parent = 0;
    for (i64 i = 0; i < len;) {
        if (path[i] == '/') { i++; continue; }
        i64 j = i;
        while (j < len && path[j] != '/') j++;
        if (!*is_dir) return 0;
        u32 dir = *cluster;
        if (!find(dir, path + i, j - i, cluster, size, is_dir, file, line)) {
            if (j == len) { *parent = dir; *name_at = i; }
            return 0;
        }
        i = j;
    }
    return 1;
}

static u8 *load(u32 cluster, u32 size, u8 *to, const char *file, int line) {
    u32 done = 0;
    u8 b[512];
    for (; done < size && cluster >= 2 && cluster < EOC; cluster = next_cluster(cluster, file, line))
        for (u32 s = 0; s < per_cluster && done < size; s++) {
            if (!read_sector(data_start + (cluster - 2) * per_cluster + s, b))
                py_fail("OSError", "disk read failed", file, line);
            for (int i = 0; i < 512 && done < size; i++) to[done++] = b[i];
        }
    return to;
}

int fs_load(const char *path, u8 *to, i64 max, const char *file, int line) {
    if (!mounted) py_fail("OSError", "no FAT32 disk attached", file, line);
    u32 cluster, size, parent; int is_dir; i64 at, len = 0;
    while (path[len]) len++;
    if (!walk(path, len, &cluster, &size, &is_dir, &parent, &at, file, line) || is_dir)
        py_fail("FileNotFoundError", path, file, line);
    if (size > max) py_fail("OSError", "file is too big", file, line);
    load(cluster, size, to, file, line);
    return (int)size;
}

/* Creates a short (8.3) directory entry. */
static void create(u32 dir, const char *name, const char *file, int line) {
    u8 entry[11], b[512];
    for (int i = 0; i < 11; i++) entry[i] = ' ';
    int n = 0, limit = 8;
    for (const char *p = name; *p; p++) {
        if (*p == '.' && limit == 8 && p != name) { n = 8; limit = 11; continue; }
        if (n >= limit || *p == '.' || *p == ' ' || *p == '/')
            py_fail("OSError", "new file names must fit 8.3, like notes.txt", file, line);
        entry[n++] = *p >= 'a' && *p <= 'z' ? *p - 32 : *p;
    }
    for (u32 c = dir;;) {
        for (u32 s = 0; s < per_cluster; s++) {
            u32 lba = data_start + (c - 2) * per_cluster + s;
            if (!read_sector(lba, b)) io_fail(file, line);
            for (u32 o = 0; o < 512; o += 32) {
                if (b[o] != 0 && b[o] != 0xE5) continue;
                for (int i = 0; i < 32; i++) b[o + i] = i < 11 ? entry[i] : 0;
                b[o + 11] = 0x20;
                if (!write_sector(lba, b)) io_fail(file, line);
                found_lba = lba; found_off = o;
                return;
            }
        }
        u32 next = next_cluster(c, file, line);
        c = next >= EOC ? new_cluster(c, file, line) : next;
    }
}

/* Replaces a file's contents. */
static void save(File *f, const char *file, int line) {
    u32 cluster, size, parent; int is_dir; i64 at;
    const char *path = f->path->data;
    if (!walk(path, f->path->len, &cluster, &size, &is_dir, &parent, &at, file, line)) {
        if (!parent) py_fail("FileNotFoundError", path, file, line);
        create(parent, path + at, file, line);
        cluster = 0;
    } else if (is_dir) py_fail("IsADirectoryError", path, file, line);
    u32 lba = found_lba, off = found_off;
    for (u32 c = cluster; c >= 2 && c < EOC;) {
        u32 next = next_cluster(c, file, line);
        set_fat(c, 0, file, line);
        c = next;
    }
    const Str *s = f->content;
    u32 first = 0, last = 0, done = 0;
    u8 b[512];
    while (done < s->len) {
        last = new_cluster(last, file, line);
        if (!first) first = last;
        for (u32 sec = 0; sec < per_cluster && done < s->len; sec++) {
            for (int i = 0; i < 512; i++) b[i] = done < s->len ? (u8)s->data[done++] : 0;
            if (!write_sector(data_start + (last - 2) * per_cluster + sec, b)) io_fail(file, line);
        }
    }
    if (!read_sector(lba, b)) io_fail(file, line);
    u8 *e = b + off;
    e[26] = first; e[27] = first >> 8; e[20] = first >> 16; e[21] = first >> 24;
    for (int i = 0; i < 4; i++) e[28 + i] = (u32)s->len >> (8 * i);
    if (!write_sector(lba, b)) io_fail(file, line);
}

static const Str empty = {0, ""};

File *py_open(const Str *path, const Str *mode, const char *file, int line) {
    if (!mounted) py_fail("OSError", "no FAT32 disk attached", file, line);
    char m = mode->len ? mode->data[0] : 'r';
    if ((m != 'r' && m != 'w' && m != 'a') || mode->len > 2 || (mode->len == 2 && mode->data[1] != 't'))
        py_fail("ValueError", "file mode must be \"r\", \"w\" or \"a\"", file, line);
    File *f = py_alloc(sizeof(File), file, line);
    f->path = path; f->mode = m; f->content = &empty;
    u32 cluster, size, parent; int is_dir; i64 at;
    int found = walk(path->data, path->len, &cluster, &size, &is_dir, &parent, &at, file, line);
    if (found && is_dir) py_fail("IsADirectoryError", path->data, file, line);
    if (!found && (m == 'r' || !parent)) py_fail("FileNotFoundError", path->data, file, line);
    if (found && m != 'w') {
        Str *c = py_alloc(sizeof(Str), file, line);
        char *data = py_alloc((i64)size + 1, file, line);
        load(cluster, size, (u8 *)data, file, line);
        c->len = size; c->data = data;
        f->content = c;
    }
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
    f->content = py_concat(f->content, s, file, line);
}
/* Written data reaches the disk here. */
void py_close(File *f) {
    if (!f->closed && f->mode != 'r') save(f, "close()", 0);
    f->closed = 1;
}
