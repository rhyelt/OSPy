/* kernel.filesys (fat32): files on a disk, or in memory on a CD that can install itself. */
#include "disk.h"
__attribute__((weak)) u32 py_volume, py_volume_end; /* only a PC has an install CD */
void *memcpy(void *, const void *, __SIZE_TYPE__);

static u32 info_sector;
static u32 fat_start, data_start, root_cluster, per_cluster, fat_size, fats, clusters;
static int mounted;
static u32 mounted_id; /* which drive it was */
Source fs_source;

/* Sectors of the file system. */
static int transfer(u32 lba, u32 count, u8 *data, int writing) {
    u64 at = fs_source.start + lba;
    if (lba >= fs_source.length || count > fs_source.length - lba) return 0;
    if (!fs_source.memory) return disk_io(fs_source.disk, at, count, data, writing);
    if (at + count > fs_source.sectors) return 0;
    u8 *there = fs_source.memory + at * 512;
    memcpy(writing ? there : data, writing ? data : there, count * 512);
    return 1;
}
static int read_sector(u32 lba, u8 *out) { return transfer(lba, 1, out, 0); }
static int write_sector(u32 lba, const u8 *in) { return transfer(lba, 1, (u8 *)in, 1); }
static void flush_disk(void) { if (!fs_source.memory) disk_flush(fs_source.disk); }

/* A stretch of the allocation table is kept in memory; chains are read from it. Only one of
   its sectors is ever waiting to be written, so the writes reach the disk in the order made. */
#define TABLE 8
__attribute__((aligned(8))) static u8 table[TABLE * 512]; /* read as words: ARM with no MMU insists */
static u32 table_at, table_len, dirty_at;
static int table_dirty;
static int table_flush(void);
static u32 free_hint = 2;

static u32 le16(const u8 *p) { return p[0] | p[1] << 8; }
static u32 le32(const u8 *p) { return le16(p) | le16(p + 2) << 16; }

int fs_mount(Source source) {
    __attribute__((aligned(8))) u8 b[512];
    table_flush();
    fs_source = source;
    mounted = 0;
    table_len = 0;
    if (!read_sector(0, b) || le16(b + 510) != 0xAA55 || le16(b + 11) != 512 || le16(b + 22)) return 0; /* FAT32 */
    /* A damaged disk must give an error, so every number here is checked before use. */
    u32 size = b[13], total = le16(b + 19) ? le16(b + 19) : le32(b + 32), at = le16(b + 14), copies = b[16], each = le32(b + 36), root = le32(b + 44);
    u64 data = at + (u64)copies * each;
    if (!size || (size & (size - 1)) || !at || !copies || copies > 2 || !each || total > fs_source.length || data >= total) return 0;
    u32 count = (total - (u32)data) / size;
    if (count > (u64)each * 128 - 2) count = (u64)each * 128 - 2;
    if (!count || count > 0x0FFFFFF0 || root < 2 || root - 2 >= count) return 0;
    per_cluster = size;
    fat_start = at;
    fats = copies;
    fat_size = each;
    data_start = data;
    clusters = count;
    root_cluster = root;
    info_sector = le16(b + 48) < at ? le16(b + 48) : 0;
    free_hint = 2;
    mounted_id = source.memory ? 0 : disk_id(source.disk);
    return mounted = 1;
}

/* A partition the build made carries the label "OSPY". */
int fs_is_ours(int disk, u64 start) {
    __attribute__((aligned(8))) u8 b[512];
    static const char label[] = "OSPY       ";
    if (!disk_io(disk, start, 1, b, 0) || le16(b + 510) != 0xAA55) return 0;
    for (int i = 0; i < 11; i++)
        if (b[71 + i] != label[i]) return 0;
    return 1;
}

/* An install CD's image, else an installed partition, else a disk that is all one file system. */
void fs_init(void) {
    if (py_volume) {
        u8 *image = (u8 *)(__UINTPTR_TYPE__)py_volume;
        fs_mount((Source){image, (py_volume_end - py_volume) / 512, 0, le32(image + 454), le32(image + 458)});
        return;
    }
    static Part parts[128];
    for (int d = 0; d < disk_count(); d++) {
        int n = disk_partitions(d, parts, 128);
        for (int i = 0; i < n; i++)
            if (fs_is_ours(d, parts[i].start)) { fs_mount((Source){0, 0, d, parts[i].start, parts[i].sectors}); return; }
    }
    for (int d = 0; d < disk_count(); d++)
        if (fs_mount((Source){0, 0, d, 0, disk_sectors(d)})) return;
}

static int valid(u32 c) { return c >= 2 && c - 2 < clusters; }
static void io_fail(const char *file, int line);
static u32 *entry_for(u32 c, const char *file, int line) {
    if (!valid(c)) py_fail("OSError", "the file system is damaged", file, line);
    u32 lba = fat_start + c / 128;
    if (lba - table_at >= table_len) {
        u32 n = fat_start + fat_size - lba < TABLE ? fat_start + fat_size - lba : TABLE;
        if (!table_flush()) io_fail(file, line);
        table_len = 0;
        /* A bad sector further on must not hide this one. */
        if (!transfer(lba, n, table, 0)) {
            n = 1;
            if (!read_sector(lba, table)) py_fail("OSError", "disk read failed", file, line);
        }
        table_at = lba;
        table_len = n;
    }
    return (u32 *)(table + (lba - table_at) * 512) + c % 128;
}
/* The cluster after c; a number that cannot be one ends the chain. */
static u32 next_cluster(u32 c, const char *file, int line) {
    u32 next = *entry_for(c, file, line) & 0x0FFFFFFF;
    return next && !valid(next) ? 0x0FFFFFFF : next;
}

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
/* A number that is no cluster gives a sector that is refused. */
static u32 sector_of(u32 cluster, u32 s) { return valid(cluster) ? data_start + (cluster - 2) * per_cluster + s : 0xFFFFFF00; }


static int table_flush(void) {
    if (!table_dirty) return 1;
    table_dirty = 0;
    for (u32 f = 0; f < fats; f++)
        if (!write_sector(dirty_at + f * fat_size, table + (dirty_at - table_at) * 512)) return 0;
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
        __attribute__((aligned(8))) u8 b[512];
        if (read_sector(info_sector, b) && le32(b) == 0x41615252) {
            for (int i = 488; i < 496; i++) b[i] = 0xFF;
            write_or_fail(info_sector, b, file, line);
        }
        info_sector = 0;
    }
    u32 *e = entry_for(c, file, line);
    u32 lba = fat_start + c / 128;
    if (table_dirty && dirty_at != lba && !table_flush()) io_fail(file, line);
    *e = (*e & 0xF0000000) | value;
    dirty_at = lba;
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
    while (valid(c)) {
        u32 next = next_cluster(c, file, line);
        set_fat(c, 0, file, line);
        if (c < free_hint) free_hint = c;
        c = next;
    }
}

/* Position of the i-th 32-byte entry of a folder; 0 when the folder ends first. */
static int slot(u32 dir, u32 i, u32 *lba, u32 *off, const char *file, int line) {
    u32 per = per_cluster * 16;
    if (i >= 65536) return 0; /* a folder holds no more, so this one goes in circles */
    for (; i >= per; i -= per) {
        dir = next_cluster(dir, file, line);
        if (!valid(dir)) return 0;
    }
    *lba = sector_of(dir, i / 16);
    *off = i % 16 * 32;
    return 1;
}

typedef struct {
    char name[261];
    u32 cluster, size, changed; /* `changed` is the time of the last change, as stored */
    int is_dir;
    u32 first, last; /* entry numbers: long-name parts, then the short entry */
} Entry;

static const int lfn_at[13] = {1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30};

/* Reads the next real entry at or after *i. */
static int next_entry(u32 dir, u32 *i, Entry *out, const char *file, int line) {
    __attribute__((aligned(8))) u8 b[512];
    int have_long = 0;
    u32 lba, off, loaded = 0;
    out->name[260] = 0;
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
        out->changed = le32(e + 22);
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
    /* A drive may have been pulled, and another put in its place: forget all about it. */
    if (mounted && !fs_source.memory && disk_id(fs_source.disk) != mounted_id) mounted = table_dirty = table_len = 0;
    if (!mounted) fs_init();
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
    __attribute__((aligned(8))) u8 b[512];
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
    __attribute__((aligned(8))) u8 b[512];
    /* Find `need` free entries in a row, growing the folder if there are none. */
    for (u32 i = 0;; i++) {
        if (!slot(dir, i, &lba, &off, file, line)) {
            u32 last = dir, next;
            for (u32 n = 0; n < clusters && valid(next = next_cluster(last, file, line)); n++) last = next;
            new_cluster(last, 1, file, line);
            if (!slot(dir, i, &lba, &off, file, line)) py_fail("OSError", "folder is full", file, line);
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
    __attribute__((aligned(8))) u8 b[512];
    for (u32 i = entry->first; i <= entry->last; i++) {
        if (!slot(dir, i, &lba, &off, file, line)) break;
        read_or_fail(lba, b, file, line);
        b[off] = 0xE5;
        write_or_fail(lba, b, file, line);
    }
}

/* ----- contents ----- */
/* Sectors in a row on disk are moved with one command. */
/* A file written by OSPy or the build has 8 bytes after its contents, where other systems do
   not look: their CRC-32, and a check over it, the size, first cluster and time of change, so
   that a change made elsewhere is not mistaken for damage. */
#define RECORD 8
static void record(u8 *out, u32 sum, u32 size, u32 cluster, u32 changed) {
    u32 key[5] = {0x5950534F /* "OSPY" */, sum, size, cluster, changed};
    u32 check = crc32(key, sizeof key);
    for (int i = 0; i < 4; i++) out[i] = sum >> (8 * i), out[4 + i] = check >> (8 * i);
}

/* Reads up to `size` bytes and returns how many the chain held. */
static u32 load(u32 cluster, u32 size, u8 *to, const char *file, int line) {
    u32 done = 0;
    __attribute__((aligned(8))) u8 b[512];
    while (done < size && valid(cluster)) {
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
    return done;
}

static const Str empty = {0, ""};

static const Str *contents(const Place *p, const char *file, int line) {
    u32 size = p->entry.size;
    char *data = py_alloc((i64)size + RECORD + 1, file, line);
    u32 got = size ? load(p->cluster, size + RECORD, (u8 *)data, file, line) : 0;
    u8 expected[RECORD];
    u32 sum = le32((u8 *)data + size);
    record(expected, sum, size, p->cluster, p->entry.changed);
    int matches = size && got > size;
    for (int i = 0; i < RECORD; i++) matches &= (u8)data[size + i] == expected[i];
    if (got < size || (matches && crc32(data, size) != sum)) py_fail("OSError", "the file is damaged", file, line);
    data[size] = 0;
    Str *s = py_alloc(sizeof(Str), file, line);
    s->len = size; s->data = data;
    return s;
}

/* Replaces a file's contents, creating it if needed. */
/* Whether `need` clusters are free. */
static int has_free(u64 need, const char *file, int line) {
    for (u32 n = 0; need && n < clusters; n++)
        if (!next_cluster(2 + (free_hint - 2 + n) % clusters, file, line)) need--;
    return !need;
}

/* A power cut leaves either the old contents or the new: the new ones are written
   beside the old, then the folder entry is switched over in one sector, and only
   then is the old space given back. */
static void save(const Str *path, const Str *s, const char *file, int line) {
    py_file_changes++;
    Place p;
    walk(path, &p, file, line);
    u32 lba, off;
    if (p.found && p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    if (!p.found && !p.parent) py_fail("FileNotFoundError", p.full->data, file, line);
    u64 bytes = per_cluster * 512, total = s->len ? s->len + RECORD : 0;
    u32 used = 0; /* clusters in the new chain */
    /* Room for the new copy (and for the folder to grow), found before anything changes. */
    if (total && !has_free((total + bytes - 1) / bytes + 2, file, line)) py_fail("OSError", "disk is full", file, line);
    u32 first = 0, last = 0, done = 0, start = 0, waiting = 0;
    __attribute__((aligned(8))) u8 b[512];
    while (done + waiting * 512 < s->len) {
        last = new_cluster(last, 0, file, line);
        used++;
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
    /* Room for the record, which may run past the last cluster of data. */
    if (used * bytes < total) last = new_cluster(last, 0, file, line);
    /* The entry's new time, which the record is tied to. */
    u8 now[32], sum[RECORD];
    stamp(now);
    if (s->len) {
        record(sum, crc32(s->data, s->len), s->len, first, le32(now + 22));
        u32 c = first, at = 0;
        for (u64 i = 0; i < RECORD;) {
            u64 pos = s->len + i;
            while (at + 1 <= pos / bytes) c = next_cluster(c, file, line), at++;
            u32 sector = sector_of(c, pos % bytes / 512);
            read_or_fail(sector, b, file, line);
            for (; i < RECORD && (s->len + i) / 512 == pos / 512; i++) b[(s->len + i) % 512] = sum[i];
            write_or_fail(sector, b, file, line);
        }
    }
    commit(file, line); /* the new copy is on the disk before anything points at it */
    if (p.found) {
        if (!slot(p.parent, p.entry.last, &lba, &off, file, line)) py_fail("OSError", "the file system is damaged", file, line);
    } else create(p.parent, p.name, p.name_len, 0x20, first, &lba, &off, file, line);
    read_or_fail(lba, b, file, line);
    u8 *e = b + off;
    e[26] = first; e[27] = first >> 8; e[20] = first >> 16; e[21] = first >> 24;
    for (int i = 0; i < 4; i++) e[28 + i] = (u32)s->len >> (8 * i);
    for (int i = 18; i < 20; i++) e[i] = now[i]; /* last used */
    for (int i = 22; i < 26; i++) e[i] = now[i]; /* last changed; when it was made stays */
    write_or_fail(lba, b, file, line);
    commit(file, line);
    if (p.found && p.cluster) {
        free_chain(p.cluster, file, line);
        commit(file, line);
    }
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
    __attribute__((aligned(8))) u8 b[512] = {0};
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
    commit(file, line);
    create(p.parent, p.name, p.name_len, 0x10, c, &lba, &off, file, line);
    commit(file, line);
}

void k_fs_rmfile(const Str *path, const char *file, int line) {
    py_file_changes++;
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (p.is_dir) py_fail("IsADirectoryError", p.full->data, file, line);
    erase(p.parent, &p.entry, file, line);
    flush_disk();
    free_chain(p.cluster, file, line);
    commit(file, line);
}

void k_fs_rmdir(const Str *path, const char *file, int line) {
    py_file_changes++;
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (!p.is_dir) py_fail("OSError", "not a folder", file, line);
    if (!p.parent) py_fail("OSError", "the root folder cannot be removed", file, line);
    Entry inside;
    u32 i = 0;
    if (next_entry(p.cluster, &i, &inside, file, line)) py_fail("OSError", "folder is not empty", file, line);
    erase(p.parent, &p.entry, file, line);
    flush_disk();
    free_chain(p.cluster, file, line);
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
    py_file_changes++;
    Place p;
    walk(path, &p, file, line);
    if (!p.found) py_fail("FileNotFoundError", p.full->data, file, line);
    if (!p.is_dir) py_fail("OSError", "not a folder", file, line);
    for (i64 i = 0; i <= p.full->len; i++) cwd[i] = p.full->data[i];
}
const Str *k_fs_cwd(const char *file, int line) { (void)file; (void)line; return py_cstr(cwd); }
_Bool k_fs_exists(const Str *path, const char *file, int line) { Place p; walk(path, &p, file, line); return p.found; }
_Bool k_fs_isdir(const Str *path, const char *file, int line) { Place p; walk(path, &p, file, line); return p.found && p.is_dir; }

/* ----- for the installer ----- */
/* Whether a file of this size, and a few folders for it, will still fit. */
int fs_room(u64 bytes) {
    return has_free(bytes / (per_cluster * 512) + 8, "boot", 0);
}
void fs_sync(const char *file, int line) { commit(file, line); }
int fs_exists(const Str *path) {
    Place p;
    walk(path, &p, "boot", 0);
    return p.found;
}
void fs_make_folder(const Str *path) {
    if (fs_exists(path)) return;
    i64 slash = path->len;
    while (slash && path->data[slash - 1] != '/') slash--;
    const Str *dir = py_str_new(path->data, slash, "boot", 0);
    k_fs_mkdir(dir, py_str_new(path->data + slash, path->len - slash, "boot", 0), "boot", 0);
}
