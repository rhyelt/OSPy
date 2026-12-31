/* The OS folder held in memory, used when no filesystem type is declared.
   Changes last until the machine is turned off. */
#include "runtime.h"

extern const u8 _ramfs[]; /* the files the build packed into the kernel */
void *memcpy(void *, const void *, __SIZE_TYPE__);

typedef struct { const Str *path, *data; int folder; } Node; /* path == 0: removed */
static Node *nodes;
static i64 count, room;
static const Str *cwd;
static const Str empty = {0, ""};

static const Str *view(const char *data, i64 len) {
    Str *s = py_alloc(sizeof(Str), "boot", 0);
    s->len = len;
    s->data = data;
    return s;
}

static Node *add(const Str *path, const Str *data, int folder, const char *file, int line) {
    for (i64 i = 0; i < count; i++)
        if (!nodes[i].path) { nodes[i] = (Node){path, data, folder}; return &nodes[i]; }
    if (count == room) {
        room = room ? room * 2 : 64;
        Node *bigger = py_alloc(room * sizeof(Node), file, line);
        if (count) memcpy(bigger, nodes, count * sizeof(Node));
        nodes = bigger;
    }
    nodes[count] = (Node){path, data, folder};
    return &nodes[count++];
}

void fs_init(void) {
    const u8 *p = _ramfs;
    cwd = py_cstr("/");
    for (;;) {
        u32 path_len, folder;
        u64 size;
        memcpy(&path_len, p, 4);
        memcpy(&folder, p + 4, 4);
        memcpy(&size, p + 8, 8);
        if (!path_len) break;
        const char *path = (const char *)p + 16;
        p += 16 + ((path_len + 8) & ~7u);
        add(view(path, path_len), view((const char *)p, size), folder, "boot", 0);
        p += (size + 8) & ~7ull;
    }
}

/* Makes an absolute path without ".", ".." or repeated slashes. */
static const Str *absolute(const Str *path, const char *file, int line) {
    char out[512];
    i64 n = 0;
    const Str *full = path;
    if (!path->len || path->data[0] != '/') full = py_concat(py_concat(cwd, py_cstr("/"), file, line), path, file, line);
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

static char lower(char c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; }

static Node *find(const Str *full) {
    for (i64 i = 0; i < count; i++) {
        const Str *p = nodes[i].path;
        if (!p || p->len != full->len) continue;
        i64 k = 0;
        while (k < p->len && lower(p->data[k]) == lower(full->data[k])) k++;
        if (k == p->len) return &nodes[i];
    }
    return 0;
}
static int is_folder(const Str *full) {
    Node *n = find(full);
    return full->len == 1 || (n && n->folder);
}
static const Str *parent(const Str *full, const char *file, int line) {
    i64 n = full->len;
    while (n > 1 && full->data[n - 1] != '/') n--;
    return py_str_new(full->data, n > 1 ? n - 1 : 1, file, line);
}
/* The existing file or folder at `path`. */
static Node *existing(const Str *path, const char *file, int line) {
    const Str *full = absolute(path, file, line);
    Node *n = find(full);
    if (!n) py_fail("FileNotFoundError", full->data, file, line);
    return n;
}

static void save(const Str *path, const Str *data, const char *file, int line) {
    py_file_changes++;
    const Str *full = absolute(path, file, line);
    Node *n = find(full);
    if (full->len == 1 || (n && n->folder)) py_fail("IsADirectoryError", full->data, file, line);
    if (n) n->data = data;
    else {
        if (!is_folder(parent(full, file, line))) py_fail("FileNotFoundError", full->data, file, line);
        add(full, data, 0, file, line);
    }
}

File *py_open(const Str *path, const Str *mode, const char *file, int line) {
    char m = mode->len ? mode->data[0] : 'r';
    if ((m != 'r' && m != 'w' && m != 'a') || mode->len > 2 || (mode->len == 2 && mode->data[1] != 't'))
        py_fail("ValueError", "file mode must be \"r\", \"w\" or \"a\"", file, line);
    const Str *full = absolute(path, file, line);
    Node *n = find(full);
    if (full->len == 1 || (n && n->folder)) py_fail("IsADirectoryError", full->data, file, line);
    if (!n && (m == 'r' || !is_folder(parent(full, file, line)))) py_fail("FileNotFoundError", full->data, file, line);
    File *f = py_alloc(sizeof(File), file, line);
    f->path = full;
    f->mode = m;
    f->content = n && m != 'w' ? n->data : &empty;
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
void py_close(File *f) {
    if (!f->closed && f->mode != 'r') save(f->path, f->content, "close()", 0);
    f->closed = 1;
}

/* ----- kernel.filesys ----- */
static const Str *fresh(const Str *dir, const Str *name, const char *file, int line) {
    for (i64 i = 0; i < name->len; i++)
        if (name->data[i] == '/') py_fail("ValueError", "the name cannot contain '/'; put folders in the first argument", file, line);
    if (!name->len) py_fail("ValueError", "the name is empty", file, line);
    const Str *full = absolute(py_concat(py_concat(dir, py_cstr("/"), file, line), name, file, line), file, line);
    if (find(full)) py_fail("FileExistsError", full->data, file, line);
    if (!is_folder(parent(full, file, line))) py_fail("FileNotFoundError", full->data, file, line);
    return full;
}
void k_fs_mkfile(const Str *dir, const Str *name, const char *file, int line) { add(fresh(dir, name, file, line), &empty, 0, file, line); }
void k_fs_mkdir(const Str *dir, const Str *name, const char *file, int line) { add(fresh(dir, name, file, line), &empty, 1, file, line); }

void k_fs_rmfile(const Str *path, const char *file, int line) {
    py_file_changes++;
    Node *n = existing(path, file, line);
    if (n->folder) py_fail("IsADirectoryError", n->path->data, file, line);
    n->path = 0;
}
/* Whether `p` is directly inside the folder `dir`. */
static int inside(const Str *p, const Str *dir) {
    i64 n = dir->len == 1 ? 0 : dir->len;
    if (p->len <= n + 1 || p->data[n] != '/') return 0;
    for (i64 i = 0; i < n; i++) if (lower(p->data[i]) != lower(dir->data[i])) return 0;
    for (i64 i = n + 1; i < p->len; i++) if (p->data[i] == '/') return 0;
    return 1;
}
void k_fs_rmdir(const Str *path, const char *file, int line) {
    py_file_changes++;
    const Str *full = absolute(path, file, line);
    if (full->len == 1) py_fail("OSError", "the root folder cannot be removed", file, line);
    Node *n = existing(path, file, line);
    if (!n->folder) py_fail("OSError", "not a folder", file, line);
    for (i64 i = 0; i < count; i++)
        if (nodes[i].path && inside(nodes[i].path, full)) py_fail("OSError", "folder is not empty", file, line);
    n->path = 0;
}
List *k_fs_ls(const Str *path, const char *file, int line) {
    const Str *full = absolute(path, file, line);
    if (!is_folder(full)) py_fail(find(full) ? "OSError" : "FileNotFoundError", full->data, file, line);
    List *names = py_list(file, line);
    for (i64 i = 0; i < count; i++) {
        const Str *p = nodes[i].path;
        if (!p || !inside(p, full)) continue;
        i64 at = p->len;
        while (p->data[at - 1] != '/') at--;
        py_append(names, (u64)(__UINTPTR_TYPE__)py_str_new(p->data + at, p->len - at, file, line), file, line);
    }
    return names;
}
void k_fs_write(const Str *path, const Str *content, const char *file, int line) { save(path, content, file, line); }
const Str *k_fs_read(const Str *path, const char *file, int line) {
    const Str *full = absolute(path, file, line);
    Node *n = find(full);
    if (full->len == 1 || (n && n->folder)) py_fail("IsADirectoryError", full->data, file, line);
    if (!n) py_fail("FileNotFoundError", full->data, file, line);
    return n->data;
}
void k_fs_cd(const Str *path, const char *file, int line) {
    py_file_changes++;
    const Str *full = absolute(path, file, line);
    if (!is_folder(full)) py_fail(find(full) ? "OSError" : "FileNotFoundError", full->data, file, line);
    cwd = full;
}
const Str *k_fs_cwd(const char *file, int line) { (void)file; (void)line; return cwd; }
_Bool k_fs_exists(const Str *path, const char *file, int line) {
    const Str *full = absolute(path, file, line);
    return full->len == 1 || find(full) != 0;
}
_Bool k_fs_isdir(const Str *path, const char *file, int line) { return is_folder(absolute(path, file, line)); }
