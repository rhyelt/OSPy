/* Lists, dicts and printing values; unused parts are dropped by the linker. */
#include "runtime.h"

List *py_list(const char *file, int line) { return py_alloc(sizeof(List), file, line); }
void py_append(List *l, u64 v, const char *file, int line) {
    if (l->len == l->cap) {
        i64 cap = l->cap ? l->cap * 2 : 4;
        u64 *items = py_alloc(cap * 8, file, line);
        for (i64 i = 0; i < l->len; i++) items[i] = l->items[i];
        l->items = items; l->cap = cap;
    }
    l->items[l->len++] = v;
}
static i64 pos(const List *l, i64 i, const char *file, int line) {
    if (i < 0) i += l->len;
    if (i < 0 || i >= l->len) py_fail("IndexError", "list index out of range", file, line);
    return i;
}
u64 py_get(const List *l, i64 i, const char *file, int line) { return l->items[pos(l, i, file, line)]; }
void py_set(List *l, i64 i, u64 v, const char *file, int line) { l->items[pos(l, i, file, line)] = v; }
void py_extend(List *l, const List *more, const char *file, int line) {
    i64 n = more->len;
    for (i64 i = 0; i < n; i++) py_append(l, more->items[i], file, line);
}
List *py_list_concat(const List *a, const List *b, const char *file, int line) {
    List *r = py_list(file, line);
    py_extend(r, a, file, line);
    py_extend(r, b, file, line);
    return r;
}
List *py_list_repeat(const List *a, i64 n, const char *file, int line) {
    List *r = py_list(file, line);
    for (i64 i = 0; i < n && a->len; i++) py_extend(r, a, file, line);
    return r;
}
u64 py_pop_at(List *l, i64 i, const char *file, int line) {
    i = pos(l, i, file, line);
    u64 v = l->items[i];
    for (; i + 1 < l->len; i++) l->items[i] = l->items[i + 1];
    l->len--;
    return v;
}
void py_insert(List *l, i64 i, u64 v, const char *file, int line) {
    if (i < 0) i += l->len;
    if (i < 0) i = 0;
    if (i > l->len) i = l->len;
    py_append(l, v, file, line);
    for (i64 j = l->len - 1; j > i; j--) l->items[j] = l->items[j - 1];
    l->items[i] = v;
}
_Bool py_eq(u64 a, u64 b, const Desc *d) {
    switch (d->kind) {
    case D_FLOAT: return py_s2f(a) == py_s2f(b);
    case D_STR: return py_str_cmp((const Str *)a, (const Str *)b) == 0;
    case D_LIST: {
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
    default: return a == b;
    }
}
int py_order(u64 a, u64 b, const Desc *d) {
    if (d->kind == D_STR) return py_str_cmp((const Str *)a, (const Str *)b);
    if (d->kind == D_FLOAT) return py_s2f(a) < py_s2f(b) ? -1 : py_s2f(a) > py_s2f(b);
    return (i64)a < (i64)b ? -1 : (i64)a > (i64)b;
}
i64 py_list_find(const List *l, u64 v, const Desc *d) {
    for (i64 i = 0; i < l->len; i++) if (py_eq(l->items[i], v, d)) return i;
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

static const Str *quoted(u64 v, const Desc *d, const char *file, int line);
Dict *py_dict(const char *file, int line) { return py_alloc(sizeof(Dict), file, line); }
_Bool py_dict_has(const Dict *m, u64 k, const Desc *kd) { return py_list_find(&m->keys, k, kd) >= 0; }
void py_dict_set(Dict *m, u64 k, u64 v, const Desc *kd, const char *file, int line) {
    i64 i = py_list_find(&m->keys, k, kd);
    if (i >= 0) m->vals.items[i] = v;
    else { py_append(&m->keys, k, file, line); py_append(&m->vals, v, file, line); }
}
u64 py_dict_get(const Dict *m, u64 k, const Desc *kd, const char *file, int line) {
    i64 i = py_list_find(&m->keys, k, kd);
    if (i < 0) py_raise("KeyError", quoted(k, kd, file, line), file, line);
    return m->vals.items[i];
}
u64 py_dict_get_or(const Dict *m, u64 k, u64 other, const Desc *kd) {
    i64 i = py_list_find(&m->keys, k, kd);
    return i < 0 ? other : m->vals.items[i];
}
u64 py_dict_pop(Dict *m, u64 k, const Desc *kd, const char *file, int line) {
    u64 v = py_dict_get(m, k, kd, file, line);
    i64 i = py_list_find(&m->keys, k, kd);
    py_pop_at(&m->keys, i, file, line);
    py_pop_at(&m->vals, i, file, line);
    return v;
}

static const Str *text(const char *s, const char *file, int line) {
    i64 n = 0; while (s[n]) n++;
    return py_str_new(s, n, file, line);
}
static const Str *quoted(u64 v, const Desc *d, const char *file, int line) {
    const Str *s = py_repr(v, d, file, line);
    if (d->kind != D_STR) return s;
    return py_concat(py_concat(text("'", file, line), s, file, line), text("'", file, line), file, line);
}
/* str(value); strings inside lists and dicts are shown quoted. */
const Str *py_repr(u64 v, const Desc *d, const char *file, int line) {
    switch (d->kind) {
    case D_INT: return py_str_int((i64)v, file, line);
    case D_FLOAT: return py_str_float(py_s2f(v), file, line);
    case D_BOOL: return text(v ? "True" : "False", file, line);
    case D_STR: return (const Str *)v;
    case D_NONE: return text("None", file, line);
    case D_OBJ:
        if (d->str) return d->str((void *)v);
        return py_concat(py_concat(text("<", file, line), text(d->name, file, line), file, line),
                         text(" object>", file, line), file, line);
    default: {
        int dict = d->kind == D_DICT;
        const List *keys = dict ? &((const Dict *)v)->keys : (const List *)v;
        const Str *r = text(dict ? "{" : "[", file, line);
        for (i64 i = 0; i < keys->len; i++) {
            if (i) r = py_concat(r, text(", ", file, line), file, line);
            r = py_concat(r, quoted(keys->items[i], d->a, file, line), file, line);
            if (dict) {
                r = py_concat(r, text(": ", file, line), file, line);
                r = py_concat(r, quoted(((const Dict *)v)->vals.items[i], d->b, file, line), file, line);
            }
        }
        return py_concat(r, text(dict ? "}" : "]", file, line), file, line);
    }
    }
}
