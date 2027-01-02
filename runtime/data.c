/* Lists, dicts and printing values; unused parts are dropped by the linker. */
#include "runtime.h"

List *py_list(const char *file, int line) { return py_alloc(sizeof(List), file, line); }
void py_grow(List *l, const char *file, int line) {
    i64 cap = l->cap ? l->cap * 2 : 4;
    u64 *items = py_alloc(cap * 8, file, line);
    for (i64 i = 0; i < l->len; i++) items[i] = l->items[i];
    l->items = items; l->cap = cap;
}
/* Anything that moves items makes the hash table stale. */
static void forget(List *l) { l->index = 0; l->slots = l->indexed = 0; }
static i64 pos(const List *l, i64 i, const char *file, int line) {
    if (i < 0) i += l->len;
    if (i < 0 || i >= l->len) py_fail("IndexError", "list index out of range", file, line);
    return i;
}
void py_set(List *l, i64 i, u64 v, const char *file, int line) { l->items[pos(l, i, file, line)] = v; forget(l); }
/* Room for `n` items in one block: growing by doubling would leave large dead ones behind. */
static void reserve(List *l, i64 n, const char *file, int line) {
    if (n <= l->cap) return;
    if (n < l->cap * 2) n = l->cap * 2;
    u64 *items = py_alloc(n * 8, file, line);
    for (i64 i = 0; i < l->len; i++) items[i] = l->items[i];
    l->items = items; l->cap = n;
}
void py_extend(List *l, const List *more, const char *file, int line) {
    i64 n = more->len;
    reserve(l, l->len + n, file, line);
    for (i64 i = 0; i < n; i++) py_append(l, more->items[i], file, line);
}
List *py_list_concat(const List *a, const List *b, const char *file, int line) {
    List *r = py_list(file, line);
    reserve(r, a->len + b->len, file, line);
    py_extend(r, a, file, line);
    py_extend(r, b, file, line);
    return r;
}
List *py_list_repeat(const List *a, i64 n, const char *file, int line) {
    List *r = py_list(file, line);
    if (n <= 0 || !a->len) return r;
    if (n > (1LL << 40) / a->len) py_fail("MemoryError", "out of memory", file, line);
    reserve(r, n * a->len, file, line);
    for (i64 i = 0; i < n; i++) py_extend(r, a, file, line);
    return r;
}
u64 py_pop_at(List *l, i64 i, const char *file, int line) {
    i = pos(l, i, file, line);
    u64 v = l->items[i];
    for (; i + 1 < l->len; i++) l->items[i] = l->items[i + 1];
    l->len--;
    forget(l);
    return v;
}
void py_insert(List *l, i64 i, u64 v, const char *file, int line) {
    if (i < 0) i += l->len;
    if (i < 0) i = 0;
    if (i > l->len) i = l->len;
    py_append(l, v, file, line);
    for (i64 j = l->len - 1; j > i; j--) l->items[j] = l->items[j - 1];
    l->items[i] = v;
    forget(l);
}
/* Reads an optional value: what it points at, for numbers. */
static u64 held(u64 v, const Desc *d) { return d->a->kind == D_INT || d->a->kind == D_FLOAT || d->a->kind == D_BOOL ? *(const u64 *)v : v; }
_Bool py_eq(u64 a, u64 b, const Desc *d) {
    switch (d->kind) {
    case D_OPT: return a && b ? py_eq(held(a, d), held(b, d), d->a) : a == b;
    case D_FLOAT: return py_s2f(a) == py_s2f(b);
    case D_STR: return py_str_cmp((const Str *)a, (const Str *)b) == 0;
    case D_TUPLE: {
        const List *x = (const List *)a, *y = (const List *)b;
        for (int i = 0; i < d->n; i++) if (!py_eq(x->items[i], y->items[i], d->items[i])) return 0;
        return 1;
    }
    case D_SET: {
        const List *x = (const List *)a, *y = (const List *)b;
        if (x->len != y->len) return 0;
        for (i64 i = 0; i < x->len; i++) if (py_find_hashed((List *)y, x->items[i], d->a) < 0) return 0;
        return 1;
    }
    case D_LIST: case D_STAR: {
        const List *x = (const List *)a, *y = (const List *)b;
        if (x->len != y->len) return 0;
        for (i64 i = 0; i < x->len; i++) if (!py_eq(x->items[i], y->items[i], d->a)) return 0;
        return 1;
    }
    case D_DICT: {
        const Dict *x = (const Dict *)a, *y = (const Dict *)b;
        if (x->keys.len != y->keys.len) return 0;
        for (i64 i = 0; i < x->keys.len; i++)
            if (!py_dict_has(y, x->keys.items[i], d->a) ||
                !py_eq(x->vals.items[i], py_dict_get_or(y, x->keys.items[i], 0, d->a), d->b)) return 0;
        return 1;
    }
    case D_OBJ: {
        const Desc *own = a && b ? *(const Desc *const *)a : 0;
        return own && own->eq ? own->eq((void *)a, (void *)b) : a == b;
    }
    default: return a == b;
    }
}
int py_order(u64 a, u64 b, const Desc *d) {
    if (d->kind == D_OPT) {
        if (!a || !b) py_fail("TypeError", "cannot order None", "?", 0);
        return py_order(held(a, d), held(b, d), d->a);
    }
    if (d->kind == D_STR) return py_str_cmp((const Str *)a, (const Str *)b);
    if (d->kind == D_OBJ) {
        const Desc *own = a && b ? *(const Desc *const *)a : 0;
        if (!own || !own->lt) py_fail("TypeError", "these objects need __lt__ to be ordered", "?", 0);
        return own->lt((void *)a, (void *)b) ? -1 : own->lt((void *)b, (void *)a);
    }
    if (d->kind == D_TUPLE || d->kind == D_LIST || d->kind == D_STAR) {
        const List *x = (const List *)a, *y = (const List *)b;
        for (i64 i = 0; i < x->len && i < y->len; i++) {
            int c = py_order(x->items[i], y->items[i], d->kind == D_TUPLE ? d->items[i] : d->a);
            if (c) return c;
        }
        return x->len < y->len ? -1 : x->len > y->len;
    }
    if (d->kind == D_FLOAT) return py_s2f(a) < py_s2f(b) ? -1 : py_s2f(a) > py_s2f(b);
    return (i64)a < (i64)b ? -1 : (i64)a > (i64)b;
}
i64 py_list_find(const List *l, u64 v, const Desc *d) {
    for (i64 i = 0; i < l->len; i++) if (py_eq(l->items[i], v, d)) return i;
    return -1;
}
static u64 mix(u64 x) {
    x ^= x >> 33; x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33; x *= 0xc4ceb9fe1a85ec53ULL;
    return x ^ (x >> 33);
}
/* Equal values give equal hashes; kinds that can't be hashed cheaply share one. */
static u64 hash(u64 v, const Desc *d) {
    switch (d->kind) {
    case D_OPT: return v ? hash(held(v, d), d->a) : 0;
    case D_STR: {
        const Str *s = (const Str *)v;
        u64 h = 1469598103934665603ULL;
        for (i64 i = 0; i < s->len; i++) h = (h ^ (u8)s->data[i]) * 1099511628211ULL;
        return h;
    }
    case D_FLOAT: return py_s2f(v) == 0 ? 0 : mix(v);
    case D_TUPLE: {
        const List *t = (const List *)v;
        u64 h = 17;
        for (int i = 0; i < d->n; i++) h = mix(h ^ hash(t->items[i], d->items[i]));
        return h;
    }
    case D_LIST: case D_STAR: case D_DICT: case D_SET: return 0;
    case D_OBJ: {
        const Desc *own = v ? *(const Desc *const *)v : 0;
        if (own && own->hash) return mix(own->hash((void *)v));
        return own && own->eq ? 0 : mix(v);
    }
    default: return mix(v);
    }
}
/* What `hash()` gives; equal values give equal numbers. */
i64 py_hash(u64 v, const Desc *d) { return d->kind == D_INT || d->kind == D_BOOL ? (i64)v : (i64)hash(v, d); }
static void put(List *l, i64 item, const Desc *d) {
    u64 at = hash(l->items[item], d) & (l->slots - 1);
    while (l->index[at]) at = (at + 1) & (l->slots - 1);
    l->index[at] = (u32)item + 1;
}
/* py_list_find for dicts and sets, whose items are unique and only appended or removed. */
i64 py_find_hashed(List *l, u64 v, const Desc *d) {
    if (l->len < 9) return py_list_find(l, v, d);
    if (l->indexed > l->len || l->len * 2 > l->slots) {
        i64 slots = 32;
        while (slots < l->len * 4) slots *= 2;
        l->index = py_alloc(slots * sizeof(u32), "?", 0);
        l->slots = slots;
        l->indexed = 0;
    }
    while (l->indexed < l->len) put(l, l->indexed++, d);
    for (u64 at = hash(v, d) & (l->slots - 1); l->index[at]; at = (at + 1) & (l->slots - 1)) {
        i64 i = l->index[at] - 1;
        if (i < l->len && py_eq(l->items[i], v, d)) return i;
    }
    return -1;
}
i64 py_list_index(const List *l, u64 v, const Desc *d, const char *file, int line) {
    i64 i = py_list_find(l, v, d);
    if (i < 0) py_fail("ValueError", "value is not in list", file, line);
    return i;
}
i64 py_list_count(const List *l, u64 v, const Desc *d) {
    i64 n = 0;
    for (i64 i = 0; i < l->len; i++) n += py_eq(l->items[i], v, d);
    return n;
}
void py_remove(List *l, u64 v, const Desc *d, const char *file, int line) {
    py_pop_at(l, py_list_index(l, v, d, file, line), file, line);
}
void py_reverse(List *l) {
    for (i64 i = 0, j = l->len - 1; i < j; i++, j--) { u64 t = l->items[i]; l->items[i] = l->items[j]; l->items[j] = t; }
    forget(l);
}
/* Stable merge sort, like Python's sort. */
static void merge(u64 *a, u64 *tmp, i64 n, const Desc *d, int sign) {
    if (n < 2) return;
    i64 m = n / 2, i = 0, j = m, k = 0;
    merge(a, tmp, m, d, sign);
    merge(a + m, tmp, n - m, d, sign);
    while (i < m && j < n) tmp[k++] = sign * py_order(a[j], a[i], d) < 0 ? a[j++] : a[i++];
    while (i < m) tmp[k++] = a[i++];
    for (i64 x = 0; x < k; x++) a[x] = tmp[x];
}
void py_sort(List *l, const Desc *d, _Bool reverse, const char *file, int line) {
    merge(l->items, py_alloc(l->len * 8 + 8, file, line), l->len, d, reverse ? -1 : 1);
    forget(l);
}
i64 py_sum(const List *l, const char *file, int line) {
    i64 s = 0;
    for (i64 i = 0; i < l->len; i++) s = py_add(s, (i64)l->items[i], file, line);
    return s;
}
double py_fsum(const List *l) {
    double s = 0;
    for (i64 i = 0; i < l->len; i++) s += py_s2f(l->items[i]);
    return s;
}
u64 py_extreme(const List *l, const Desc *d, int want, const char *file, int line) {
    if (!l->len) py_fail("ValueError", "min() or max() of an empty list", file, line);
    u64 best = l->items[0];
    for (i64 i = 1; i < l->len; i++) if (py_order(l->items[i], best, d) == want) best = l->items[i];
    return best;
}

Dict *py_dict(const char *file, int line) { return py_alloc(sizeof(Dict), file, line); }
_Bool py_dict_has(const Dict *m, u64 k, const Desc *kd) { return py_find_hashed((List *)&m->keys, k, kd) >= 0; }
void py_dict_set(Dict *m, u64 k, u64 v, const Desc *kd, const char *file, int line) {
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    if (i >= 0) m->vals.items[i] = v;
    else { py_append(&m->keys, k, file, line); py_append(&m->vals, v, file, line); }
}
u64 py_dict_setdefault(Dict *m, u64 k, u64 other, const Desc *kd, const char *file, int line) {
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    if (i >= 0) return m->vals.items[i];
    py_dict_set(m, k, other, kd, file, line);
    return other;
}
u64 py_dict_get(const Dict *m, u64 k, const Desc *kd, const char *file, int line) {
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    if (i < 0) py_raise("KeyError", py_show(k, kd, file, line), file, line);
    return m->vals.items[i];
}
u64 py_dict_get_or(const Dict *m, u64 k, u64 other, const Desc *kd) {
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    return i < 0 ? other : m->vals.items[i];
}
u64 *py_box(u64 v, const char *file, int line) {
    u64 *p = py_alloc(sizeof(u64), file, line);
    *p = v;
    return p;
}
void *py_some(const void *p, const char *file, int line) {
    if (!p) py_fail("TypeError", "value is None", file, line);
    return (void *)p;
}
u64 *py_dict_opt(const Dict *m, u64 k, const Desc *kd, const char *file, int line) {
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    return i < 0 ? 0 : py_box(m->vals.items[i], file, line);
}
u64 py_dict_pop(Dict *m, u64 k, const Desc *kd, const char *file, int line) {
    u64 v = py_dict_get(m, k, kd, file, line);
    i64 i = py_find_hashed((List *)&m->keys, k, kd);
    py_pop_at(&m->keys, i, file, line);
    py_pop_at(&m->vals, i, file, line);
    return v;
}

static const Str *text(const char *s, const char *file, int line) {
    i64 n = 0; while (s[n]) n++;
    return py_str_new(s, n, file, line);
}
/* A string as Python writes it in a program. */
const Str *py_quoted(const Str *s, const char *file, int line) {
    char quote = '\'';
    for (i64 i = 0; i < s->len; i++) if (s->data[i] == '\'') quote = '"';
    for (i64 i = 0; i < s->len; i++) if (s->data[i] == '"') quote = '\'';
    char *d = py_alloc(s->len * 4 + 3, file, line);
    i64 n = 0;
    d[n++] = quote;
    for (i64 i = 0; i < s->len; i++) {
        u8 c = s->data[i];
        char letter = c == '\n' ? 'n' : c == '\r' ? 'r' : c == '\t' ? 't' : c == '\\' || c == (u8)quote ? c : 0;
        if (letter) d[n++] = '\\', d[n++] = letter;
        else if (c < 32 || c == 127) d[n++] = '\\', d[n++] = 'x', d[n++] = "0123456789abcdef"[c >> 4], d[n++] = "0123456789abcdef"[c & 15];
        else d[n++] = c;
    }
    d[n++] = quote;
    return py_str_new(d, n, file, line);
}
/* repr(value), which is also how containers show what they hold. */
const Str *py_show(u64 v, const Desc *d, const char *file, int line) {
    if (d->kind == D_STR) return py_quoted((const Str *)v, file, line);
    if (d->kind == D_OPT && v) return py_show(held(v, d), d->a, file, line);
    if (d->kind == D_OBJ && v) {
        d = *(const Desc *const *)v;
        if (d->repr) return d->repr((void *)v);
        return py_concat(py_concat(text("<", file, line), text(d->name, file, line), file, line),
                         text(" object>", file, line), file, line);
    }
    return py_repr(v, d, file, line);
}
/* type(value).__name__, or with `full` what print(type(value)) shows. */
const Str *py_type(u64 v, const Desc *d, int full, const char *file, int line) {
    static const char *const names[] = {"int", "float", "bool", "str", "list", "dict", "", "NoneType", "tuple", "set", "function", "", "tuple"};
    if (d->kind == D_OPT && v) return py_type(held(v, d), d->a, full, file, line);
    int own = d->kind == D_OBJ && v;
    if (own) d = *(const Desc *const *)v;
    const Str *name = text(own ? d->name : d->kind == D_OPT || d->kind == D_OBJ ? "NoneType" : names[d->kind], file, line);
    if (!full) return name;
    name = py_concat(text(own ? "<class '__main__." : "<class '", file, line), name, file, line);
    return py_concat(name, text("'>", file, line), file, line);
}
/* str(value); strings inside lists and dicts are shown quoted. */
const Str *py_repr(u64 v, const Desc *d, const char *file, int line) {
    switch (d->kind) {
    case D_INT: return py_str_int((i64)v, file, line);
    case D_FLOAT: return py_str_float(py_s2f(v), file, line);
    case D_BOOL: return text(v ? "True" : "False", file, line);
    case D_STR: return (const Str *)v;
    case D_NONE: return text("None", file, line);
    case D_OPT: return v ? py_repr(held(v, d), d->a, file, line) : text("None", file, line);
    case D_FUNC: return text("<function>", file, line);
    case D_TUPLE: case D_STAR: {
        const List *t = (const List *)v;
        const Str *r = text("(", file, line);
        for (i64 i = 0; i < t->len; i++) {
            if (i) r = py_concat(r, text(", ", file, line), file, line);
            r = py_concat(r, py_show(t->items[i], d->kind == D_TUPLE ? d->items[i] : d->a, file, line), file, line);
        }
        return py_concat(r, text(t->len == 1 ? ",)" : ")", file, line), file, line);
    }
    case D_SET:
        if (!((const List *)v)->len) return text("set()", file, line);
        /* fall through to the list printer with braces */
        goto sequence;
    case D_OBJ:
        if (!v) return text("None", file, line);
        d = *(const Desc *const *)v; /* the object's real class */
        if (d->str) return d->str((void *)v);
        return py_concat(py_concat(text("<", file, line), text(d->name, file, line), file, line),
                         text(" object>", file, line), file, line);
    default: sequence: {
        int dict = d->kind == D_DICT, braces = dict || d->kind == D_SET;
        const List *keys = dict ? &((const Dict *)v)->keys : (const List *)v;
        const Str *r = text(braces ? "{" : "[", file, line);
        for (i64 i = 0; i < keys->len; i++) {
            if (i) r = py_concat(r, text(", ", file, line), file, line);
            r = py_concat(r, py_show(keys->items[i], d->a, file, line), file, line);
            if (dict) {
                r = py_concat(r, text(": ", file, line), file, line);
                r = py_concat(r, py_show(((const Dict *)v)->vals.items[i], d->b, file, line), file, line);
            }
        }
        return py_concat(r, text(braces ? "}" : "]", file, line), file, line);
    }
    }
}

void py_unpack(const List *l, i64 n, const char *file, int line) {
    if (l->len != n) py_fail("ValueError", "wrong number of values to unpack", file, line);
}
void py_set_add(List *s, u64 v, const Desc *d, const char *file, int line) {
    if (py_find_hashed(s, v, d) < 0) py_append(s, v, file, line);
}
void py_set_discard(List *s, u64 v, const Desc *d) {
    i64 i = py_find_hashed(s, v, d);
    if (i >= 0) py_pop_at(s, i, "?", 0);
}
/* op: '|' union, '&' intersection, '-' difference, '^' symmetric difference */
List *py_set_op(const List *a, const List *b, int op, const Desc *d, const char *file, int line) {
    List *r = py_list(file, line);
    for (i64 i = 0; i < a->len; i++) {
        int there = py_find_hashed((List *)b, a->items[i], d) >= 0;
        if (op == '|' || (op == '&') == there) py_append(r, a->items[i], file, line);
    }
    if (op == '|' || op == '^')
        for (i64 i = 0; i < b->len; i++)
            if (py_find_hashed((List *)a, b->items[i], d) < 0) py_append(r, b->items[i], file, line);
    return r;
}
static void merge_by(u64 *a, u64 *k, u64 *ta, u64 *tk, i64 n, const Desc *d, int sign) {
    if (n < 2) return;
    i64 m = n / 2, i = 0, j = m, x = 0;
    merge_by(a, k, ta, tk, m, d, sign);
    merge_by(a + m, k + m, ta, tk, n - m, d, sign);
    while (i < m && j < n) {
        i64 from = sign * py_order(k[j], k[i], d) < 0 ? j++ : i++;
        ta[x] = a[from]; tk[x++] = k[from];
    }
    while (i < m) { ta[x] = a[i]; tk[x++] = k[i++]; }
    for (i64 y = 0; y < x; y++) a[y] = ta[y], k[y] = tk[y];
}
/* sort(key=...): `keys` holds the key of each item and is reordered with it. */
void py_sort_by(List *l, const List *keys, const Desc *kd, _Bool reverse, const char *file, int line) {
    u64 *ta = py_alloc(l->len * 8 + 8, file, line), *tk = py_alloc(l->len * 8 + 8, file, line);
    merge_by(l->items, keys->items, ta, tk, l->len, kd, reverse ? -1 : 1);
    forget(l);
}
u64 py_extreme_by(const List *l, const List *keys, const Desc *kd, int want, const char *file, int line) {
    if (!l->len) py_fail("ValueError", "min() or max() of an empty list", file, line);
    i64 best = 0;
    for (i64 i = 1; i < l->len; i++) if (py_order(keys->items[i], keys->items[best], kd) == want) best = i;
    return l->items[best];
}
