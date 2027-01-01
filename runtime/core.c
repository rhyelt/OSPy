/* Always linked: console, exceptions, strings, numbers. */
#include "runtime.h"

typedef __SIZE_TYPE__ usize;
void *memcpy(void *d, const void *s, usize n) {
    u8 *a = d;
    const u8 *b = s;
#if defined(__x86_64__) || defined(__i386__)
    __asm__ volatile("rep movsb" : "+D"(a), "+S"(b), "+c"(n) : : "memory");
#else
    while (n--) *a++ = *b++;
#endif
    return d;
}
void *memset(void *d, int c, usize n) {
    u8 *a = d;
#if defined(__x86_64__) || defined(__i386__)
    __asm__ volatile("rep stosb" : "+D"(a), "+c"(n) : "a"(c) : "memory");
#else
    while (n--) *a++ = (u8)c;
#endif
    return d;
}
void *memmove(void *d, const void *s, usize n) {
    u8 *a = d; const u8 *b = s;
    if (a < b) memcpy(d, s, n);
    else { a += n; b += n; while (n--) *--a = *--b; }
    return d;
}

__attribute__((weak)) void con_write(const char *s, i64 n) { for (i64 i = 0; i < n; i++) hw_putc(s[i]); }
void con_puts(const char *s) { while (*s) hw_putc(*s++); }

void (*py_idle)(void);
/* Machines without a wake-up timer just keep polling. */
__attribute__((weak)) void hw_idle(void) {}
/* A serial terminal keeps its own cursor. */
__attribute__((weak)) void hw_typing(int delta) { (void)delta; }
void py_wait(void) {
    if (py_idle) py_idle();
    else hw_idle();
}
void (*py_before_crash)(void);
void (*py_draw_char)(char);
u32 py_file_changes;
ExcState py_state;

_Noreturn void py_halt(void) { hw_halt(); }
void py_push(Handler *h) { h->prev = py_state.top; h->depth = py_state.depth; py_state.top = h; }
void py_pop(void) { py_state.top = py_state.top->prev; }

_Noreturn void py_throw(Exc e) {
    py_state.exc = e;
    Handler *h = py_state.top;
    if (h) {
        py_state.top = h->prev;
        py_state.depth = h->depth;
        py_longjmp(h->ctx);
    }
    if (py_before_crash) py_before_crash();
    char num[12]; int n = 0, line = e.line;
    do { num[n++] = '0' + line % 10; line /= 10; } while (line);
    con_puts("\n"); con_puts(e.file); con_puts(":");
    while (n) con_putc(num[--n]);
    con_puts(": "); con_puts(e.type);
    if (e.msg && e.msg->len) { con_puts(": "); con_write(e.msg->data, e.msg->len); }
    con_puts("\nSystem halted.\n");
    hw_halt();
}

_Noreturn void py_raise(const char *type, const Str *msg, const char *file, int line) {
    py_throw((Exc){type, msg, file, line});
}

_Noreturn void py_fail(const char *type, const char *msg, const char *file, int line) {
    /* No allocation when memory ran out. */
    static Str fixed;
    i64 n = 0; while (msg[n]) n++;
    fixed.len = n; fixed.data = msg;
    const Str *s = type[0] == 'M' ? &fixed : py_str_new(msg, n, file, line);
    py_raise(type, s, file, line);
}

int py_exc_in(const char *const *names) {
    for (; *names; names++) {
        const char *a = *names, *b = py_state.exc.type;
        while (*a && *a == *b) a++, b++;
        if (*a == *b) return 1;
    }
    return 0;
}

/* ----- strings ----- */
static const Str *wrap(char *d, i64 n, const char *file, int line) {
    Str *s = py_alloc(sizeof(Str), file, line);
    s->len = n; s->data = d;
    return s;
}
/* A new string of n characters to be filled in: its header and text share one block. */
static char *room(i64 n, const char *file, int line) {
    Str *s = py_alloc(sizeof(Str) + n + 1, file, line);
    s->len = n; s->data = (char *)(s + 1);
    return (char *)(s + 1);
}
#define STRING(text) ((const Str *)(text) - 1)
const Str *py_str_new(const char *data, i64 n, const char *file, int line) {
    char *d = room(n, file, line);
    memcpy(d, data, n);
    return STRING(d);
}
const Str *py_cstr(const char *s) {
    i64 n = 0; while (s[n]) n++;
    return py_str_new(s, n, "?", 0);
}
const Str *py_concat(const Str *a, const Str *b, const char *file, int line) {
    char *d = room(a->len + b->len, file, line);
    memcpy(d, a->data, a->len);
    memcpy(d + a->len, b->data, b->len);
    return STRING(d);
}
const Str *py_cat(const Str *const *parts, int n, const char *file, int line) {
    i64 length = 0;
    for (int i = 0; i < n; i++) length += parts[i]->len;
    char *d = room(length, file, line), *to = d;
    for (int i = 0; i < n; i++) {
        memcpy(to, parts[i]->data, parts[i]->len);
        to += parts[i]->len;
    }
    return STRING(d);
}
const Str *py_repeat(const Str *a, i64 n, const char *file, int line) {
    if (n < 0 || a->len == 0) n = 0;
    if (n && a->len > (1LL << 30) / n) py_fail("MemoryError", "string too large", file, line);
    char *d = py_alloc(a->len * n + 1, file, line);
    for (i64 i = 0; i < n; i++) memcpy(d + i * a->len, a->data, a->len);
    return wrap(d, a->len * n, file, line);
}
const Str *py_index(const Str *a, i64 i, const char *file, int line) {
    if (i < 0) i += a->len;
    if (i < 0 || i >= a->len) py_fail("IndexError", "string index out of range", file, line);
    return py_str_new(a->data + i, 1, file, line);
}
static void bounds(i64 len, i64 *lo, i64 *hi) {
    if (*lo < 0) *lo += len;
    if (*hi < 0) *hi += len;
    if (*lo < 0) *lo = 0;
    if (*hi > len) *hi = len;
    if (*lo > len) *lo = len;
    if (*hi < *lo) *hi = *lo;
}
const Str *py_slice(const Str *a, i64 lo, i64 hi, const char *file, int line) {
    bounds(a->len, &lo, &hi);
    return py_str_new(a->data + lo, hi - lo, file, line);
}
List *py_list_slice(const List *l, i64 lo, i64 hi, const char *file, int line) {
    bounds(l->len, &lo, &hi);
    List *r = py_list(file, line);
    for (i64 i = lo; i < hi; i++) py_append(r, l->items[i], file, line);
    return r;
}
/* Python's rules for the first index and the number of items of a stepped slice. */
static i64 stepped(i64 len, i64 *lo, i64 hi, i64 step, int given, const char *file, int line) {
    if (!step) py_fail("ValueError", "slice step cannot be zero", file, line);
    if (step > len) step = len + 1;
    if (step < -len) step = -len - 1;
    i64 low = step < 0 ? -1 : 0, high = step < 0 ? len - 1 : len;
    i64 a = step < 0 ? high : low, b = step < 0 ? low : high;
    if (given & 1) { a = *lo < 0 ? *lo + len : *lo; a = a < low ? low : a > high ? high : a; }
    if (given & 2) { b = hi < 0 ? hi + len : hi; b = b < low ? low : b > high ? high : b; }
    *lo = a;
    if (step > 0) return b > a ? (b - a - 1) / step + 1 : 0;
    return a > b ? (a - b - 1) / -step + 1 : 0;
}
const Str *py_slice_step(const Str *a, i64 lo, i64 hi, i64 step, int given, const char *file, int line) {
    i64 n = stepped(a->len, &lo, hi, step, given, file, line);
    char *d = py_alloc(n + 1, file, line);
    for (i64 i = 0; i < n; i++) d[i] = a->data[lo + i * step];
    return wrap(d, n, file, line);
}
List *py_list_step(const List *l, i64 lo, i64 hi, i64 step, int given, const char *file, int line) {
    i64 n = stepped(l->len, &lo, hi, step, given, file, line);
    List *r = py_list(file, line);
    for (i64 i = 0; i < n; i++) py_append(r, l->items[lo + i * step], file, line);
    return r;
}
/* l[lo:hi:step] = from */
void py_list_put(List *l, i64 lo, i64 hi, i64 step, int given, const List *from, const char *file, int line) {
    from = py_list_slice(from, 0, from->len, file, line); /* it may be l itself */
    if (step != 1) {
        i64 n = stepped(l->len, &lo, hi, step, given, file, line);
        if (from->len != n) {
            const Str *m = py_concat(py_str_new("attempt to assign sequence of size ", 35, file, line), py_str_int(from->len, file, line), file, line);
            m = py_concat(m, py_str_new(" to extended slice of size ", 27, file, line), file, line);
            py_fail("ValueError", py_concat(m, py_str_int(n, file, line), file, line)->data, file, line);
        }
        for (i64 i = 0; i < n; i++) l->items[lo + i * step] = from->items[i];
    } else {
        bounds(l->len, &lo, &hi);
        const List *tail = py_list_slice(l, hi, l->len, file, line);
        l->len = lo;
        for (i64 i = 0; i < from->len; i++) py_append(l, from->items[i], file, line);
        for (i64 i = 0; i < tail->len; i++) py_append(l, tail->items[i], file, line);
    }
    l->index = 0;
    l->slots = l->indexed = 0;
}
int py_str_cmp(const Str *a, const Str *b) {
    for (i64 i = 0; i < a->len && i < b->len; i++)
        if (a->data[i] != b->data[i]) return (u8)a->data[i] < (u8)b->data[i] ? -1 : 1;
    return a->len < b->len ? -1 : a->len > b->len;
}
static int at(const Str *hay, i64 i, const Str *needle) {
    if (i < 0 || i + needle->len > hay->len) return 0;
    for (i64 j = 0; j < needle->len; j++) if (hay->data[i + j] != needle->data[j]) return 0;
    return 1;
}
i64 py_find(const Str *hay, const Str *needle) {
    for (i64 i = 0; i + needle->len <= hay->len; i++) if (at(hay, i, needle)) return i;
    return -1;
}
i64 py_index_of(const Str *hay, const Str *needle, const char *file, int line) {
    i64 i = py_find(hay, needle);
    if (i < 0) py_fail("ValueError", "substring not found", file, line);
    return i;
}
i64 py_rfind(const Str *hay, const Str *needle) {
    for (i64 i = hay->len - needle->len; i >= 0; i--) if (at(hay, i, needle)) return i;
    return -1;
}
i64 py_count(const Str *hay, const Str *needle) {
    i64 n = 0;
    if (!needle->len) return hay->len + 1;
    for (i64 i = 0; i < hay->len;) if (at(hay, i, needle)) n++, i += needle->len; else i++;
    return n;
}
_Bool py_startswith(const Str *a, const Str *b) { return at(a, 0, b); }
_Bool py_endswith(const Str *a, const Str *b) { return at(a, a->len - b->len, b); }
_Bool py_isdigit(const Str *a) {
    for (i64 i = 0; i < a->len; i++) if (a->data[i] < '0' || a->data[i] > '9') return 0;
    return a->len > 0;
}
_Bool py_isalpha(const Str *a) {
    for (i64 i = 0; i < a->len; i++) { char c = a->data[i] | 32; if (c < 'a' || c > 'z') return 0; }
    return a->len > 0;
}
static const Str *recase(const Str *a, char from, int shift, const char *file, int line) {
    char *d = py_alloc(a->len + 1, file, line);
    for (i64 i = 0; i < a->len; i++) {
        char c = a->data[i];
        d[i] = c >= from && c < from + 26 ? c + shift : c;
    }
    return wrap(d, a->len, file, line);
}
const Str *py_upper(const Str *a, const char *file, int line) { return recase(a, 'a', -32, file, line); }
const Str *py_lower(const Str *a, const char *file, int line) { return recase(a, 'A', 32, file, line); }
static int space(char c) { return c == ' ' || (c >= '\t' && c <= '\r'); }
const Str *py_strip(const Str *a, int sides, const char *file, int line) {
    i64 i = 0, j = a->len;
    if (sides & 1) while (i < j && space(a->data[i])) i++;
    if (sides & 2) while (j > i && space(a->data[j - 1])) j--;
    return py_str_new(a->data + i, j - i, file, line);
}
/* sep == 0 splits on runs of spaces, as Python does. */
List *py_split(const Str *a, const Str *sep, const char *file, int line) {
    List *r = py_list(file, line);
    if (sep && !sep->len) py_fail("ValueError", "empty separator", file, line);
    i64 start = 0;
    if (!sep) {
        for (i64 i = 0; i <= a->len; i++)
            if (i == a->len || space(a->data[i])) {
                if (i > start) py_append(r, (u64)py_str_new(a->data + start, i - start, file, line), file, line);
                start = i + 1;
            }
        return r;
    }
    for (i64 i = 0; i < a->len;)
        if (at(a, i, sep)) {
            py_append(r, (u64)py_str_new(a->data + start, i - start, file, line), file, line);
            i += sep->len; start = i;
        } else i++;
    py_append(r, (u64)py_str_new(a->data + start, a->len - start, file, line), file, line);
    return r;
}
const Str *py_join(const Str *sep, const List *l, const char *file, int line) {
    i64 n = 0;
    for (i64 i = 0; i < l->len; i++) n += ((const Str *)l->items[i])->len + (i ? sep->len : 0);
    char *d = py_alloc(n + 1, file, line), *p = d;
    for (i64 i = 0; i < l->len; i++) {
        const Str *s = (const Str *)l->items[i];
        if (i) memcpy(p, sep->data, sep->len), p += sep->len;
        memcpy(p, s->data, s->len), p += s->len;
    }
    return wrap(d, n, file, line);
}
const Str *py_replace(const Str *a, const Str *old, const Str *neu, const char *file, int line) {
    if (!old->len) py_fail("ValueError", "replace() needs a non-empty old string", file, line);
    return py_join(neu, py_split(a, old, file, line), file, line);
}
/* Only the first `most` of them; a negative number means all. */
const Str *py_replace_some(const Str *a, const Str *old, const Str *neu, i64 most, const char *file, int line) {
    if (most < 0 || !old->len) return py_replace(a, old, neu, file, line);
    i64 end = 0;
    for (i64 i = 0; most && i + old->len <= a->len;)
        if (at(a, i, old)) end = i += old->len, most--;
        else i++;
    const Str *head = py_replace(py_str_new(a->data, end, file, line), old, neu, file, line);
    return py_concat(head, py_str_new(a->data + end, a->len - end, file, line), file, line);
}

/* ----- numbers ----- */
const Str *py_str_int(i64 v, const char *file, int line) {
    char buf[24]; int n = 24;
    u64 u = v < 0 ? 0 - (u64)v : (u64)v;
    do { buf[--n] = '0' + u % 10; u /= 10; } while (u);
    if (v < 0) buf[--n] = '-';
    return py_str_new(buf + n, 24 - n, file, line);
}
const Str *py_format(const Str *s, int width, char fill, char align, int flags, const char *file, int line) {
    i64 sign = s->len && s->data[0] == '-', digits = sign;
    while (digits < s->len && s->data[digits] >= '0' && s->data[digits] <= '9') digits++;
    i64 whole = digits - sign, commas = (flags & 1) && whole ? (whole - 1) / 3 : 0;
    char plus = (flags & 2) && !sign ? '+' : 0;
    i64 length = s->len + commas + (plus != 0), pad = width > length ? width - length : 0;
    i64 before = align == '>' ? pad : align == '^' ? pad / 2 : 0, after = align == '<' ? pad : align == '^' ? pad - before : 0;
    char *d = py_alloc(length + pad + 1, file, line), *p = d;
    while (before--) *p++ = fill;
    if (sign) *p++ = '-';
    if (plus) *p++ = plus;
    if (align == '=') while (pad--) *p++ = fill;
    for (i64 i = sign; i < s->len; i++) {
        if (commas && i > sign && i < digits && (digits - i) % 3 == 0) *p++ = ',';
        *p++ = s->data[i];
    }
    while (after--) *p++ = fill;
    return wrap(d, p - d, file, line);
}
static double ten(int e) { double r = 1; for (int i = 0; i < (e < 0 ? -e : e); i++) r *= 10; return e < 0 ? 1 / r : r; }

/* The exact decimal digits of m * 2^e. Returns how many; `point` of them are before the dot. */
static int exact(u64 m, int e, char *out, int *point) {
    u32 limb[96];
    int n = 0;
    for (; m; m /= 1000000000) limb[n++] = m % 1000000000;
    /* 2^-e is 5^-e shifted -e places, so only multiplication is ever needed. */
    for (int left = e < 0 ? -e : e; left;) {
        int step = e < 0 ? (left > 13 ? 13 : left) : (left > 30 ? 30 : left);
        u64 by = 1, carry = 0;
        for (int i = 0; i < step; i++) by *= e < 0 ? 5 : 2;
        for (int i = 0; i < n; i++) {
            u64 x = limb[i] * by + carry;
            limb[i] = x % 1000000000;
            carry = x / 1000000000;
        }
        for (; carry; carry /= 1000000000) limb[n++] = carry % 1000000000;
        left -= step;
    }
    int len = 0;
    for (int i = n - 1; i >= 0; i--)
        for (u32 d = 100000000, x = limb[i]; d; d /= 10)
            if (len || x / d % 10) out[len++] = '0' + x / d % 10;
    *point = len + (e < 0 ? e : 0);
    return len;
}
/* The digit worth 10^-place, where the number's own dot follows `point` digits. */
static int digit(const char *d, int len, int point, int at) { at += point; return at >= 0 && at < len ? d[at] - '0' : 0; }
/* Compares the digits `a` (first one worth 10^(top-1)) with another number. */
static int compare(const char *a, int na, int top, const char *d, int len, int point) {
    int first = top > point ? top : point, last = na - top > len - point ? na - top : len - point;
    for (int at = -first; at < last; at++) {
        int x = digit(a, na, top, at), y = digit(d, len, point, at);
        if (x != y) return x - y;
    }
    return 0;
}

/* As CPython: the fewest digits that read back as the same number. */
const Str *py_str_float(double v, const char *file, int line) {
    if (v != v) return py_str_new("nan", 3, file, line);
    if (v > 1.7976931348623157e308) return py_str_new("inf", 3, file, line);
    if (v < -1.7976931348623157e308) return py_str_new("-inf", 4, file, line);
    char out[48]; int n = 0;
    if (__builtin_signbit(v)) out[n++] = '-', v = -v;
    if (v == 0) { memcpy(out + n, "0.0", 3); return py_str_new(out, n + 3, file, line); }
    u64 bits = py_f2s(v), m = bits & 0xFFFFFFFFFFFFFULL;
    int power = bits >> 52;
    if (power) m |= 1ULL << 52;
    int e = (power ? power : 1) - 1075;
    /* Any decimal between the halfway points to the neighbouring numbers reads back as v;
       below a power of two the neighbour is twice as close. */
    int narrow = power > 1 && m == 1ULL << 52;
    char value[800], low[800], high[800];
    int vp, lp, hp;
    int vn = exact(m, e, value, &vp);
    int ln = narrow ? exact(4 * m - 1, e - 2, low, &lp) : exact(2 * m - 1, e - 1, low, &lp);
    int hn = exact(2 * m + 1, e - 1, high, &hp);
    int even = !(m & 1);
    char dig[20]; int len = 0, top = vp;
    for (int keep = 1; keep <= 17; keep++) {
        top = vp;
        for (int i = 0; i < keep; i++) dig[i] = i < vn ? value[i] : '0';
        int next = keep < vn ? value[keep] - '0' : 0, rest = 0;
        for (int i = keep + 1; i < vn; i++) rest |= value[i] != '0';
        if (next > 5 || (next == 5 && (rest || (dig[keep - 1] & 1)))) {
            int i = keep - 1;
            while (i >= 0 && dig[i] == '9') dig[i--] = '0';
            if (i >= 0) dig[i]++;
            else { dig[0] = '1'; top++; }
        }
        len = keep;
        int above = compare(dig, len, top, low, ln, lp), below = compare(dig, len, top, high, hn, hp);
        if ((above > 0 || (even && above == 0)) && (below < 0 || (even && below == 0))) break;
    }
    while (len > 1 && dig[len - 1] == '0') len--;
    int exp = top - 1;
    if (exp >= 16 || exp < -4) {
        out[n++] = dig[0];
        if (len > 1) { out[n++] = '.'; for (int i = 1; i < len; i++) out[n++] = dig[i]; }
        out[n++] = 'e'; out[n++] = exp < 0 ? '-' : '+';
        int a = exp < 0 ? -exp : exp;
        if (a >= 100) out[n++] = '0' + a / 100;
        out[n++] = '0' + a / 10 % 10; out[n++] = '0' + a % 10;
    } else if (exp < 0) {
        out[n++] = '0'; out[n++] = '.';
        for (int i = -1; i > exp; i--) out[n++] = '0';
        for (int i = 0; i < len; i++) out[n++] = dig[i];
    } else {
        for (int i = 0; i <= exp; i++) out[n++] = i < len ? dig[i] : '0';
        out[n++] = '.';
        if (len <= exp + 1) out[n++] = '0';
        for (int i = exp + 1; i < len; i++) out[n++] = dig[i];
    }
    return py_str_new(out, n, file, line);
}
/* Dekker's method: the exact value of a*b minus its rounded product p. */
static double product_error(double a, double b, double p) {
    double t = 134217729.0 * a, ah = t - (t - a), al = a - ah;
    double u = 134217729.0 * b, bh = u - (u - b), bl = b - bh;
    return ((ah * bh - p) + ah * bl + al * bh) + al * bl;
}
const Str *py_fixed(double v, int places, const char *file, int line) {
    double a = v < 0 ? -v : v, scaled = a * ten(places);
    if (!(scaled < 9e18)) return py_str_float(v, file, line);
    u64 m = (u64)scaled;
    double rest = scaled - (double)m;
    if (rest == 0.5) {
        /* a * ten() was itself rounded: the lost part decides, as in CPython. */
        double lost = product_error(a, ten(places), scaled);
        if (lost > 0 || (lost == 0 && (m & 1))) m++;
    } else if (rest > 0.5) m++;
    char out[64]; int n = 64, i = 0;
    do {
        if (i == places && places) out[--n] = '.';
        out[--n] = '0' + m % 10; m /= 10; i++;
    } while (m || i <= places);
    if (__builtin_signbit(v)) out[--n] = '-';
    return py_str_new(out + n, 64 - n, file, line);
}
/* "message: 'text'" */
static _Noreturn void refuse(const char *message, const Str *s, const char *file, int line) {
    i64 n = 0; while (message[n]) n++;
    const Str *m = py_concat(py_str_new(message, n, file, line), py_quoted(s, file, line), file, line);
    py_fail("ValueError", m->data, file, line);
}
i64 py_int_str(const Str *s, const char *file, int line) {
    i64 i = 0, end = s->len, v = 0; int neg = 0, digits = 0;
    while (i < end && space(s->data[i])) i++;
    while (end > i && space(s->data[end - 1])) end--;
    if (i < end && (s->data[i] == '-' || s->data[i] == '+')) neg = s->data[i++] == '-';
    for (; i < end; i++, digits++) {
        if (s->data[i] < '0' || s->data[i] > '9') { digits = 0; break; }
        i64 d = s->data[i] - '0';
        if (__builtin_mul_overflow(v, 10, &v) || __builtin_sub_overflow(v, d, &v))
            py_fail("OverflowError", "number does not fit in 64 bits", file, line);
    }
    if (!digits) refuse("invalid literal for int() with base 10: ", s, file, line);
    return neg ? v : py_sub(0, v, file, line);
}
/* int(text, base), with the 0x, 0o or 0b that the base allows. */
i64 py_int_base(const Str *s, i64 base, const char *file, int line) {
    if (base < 2 || base > 36) py_fail("ValueError", "int() base must be 2 to 36", file, line);
    i64 i = 0, end = s->len, v = 0; int neg = 0, digits = 0;
    while (i < end && space(s->data[i])) i++;
    while (end > i && space(s->data[end - 1])) end--;
    if (i < end && (s->data[i] == '-' || s->data[i] == '+')) neg = s->data[i++] == '-';
    char mark = base == 16 ? 'x' : base == 8 ? 'o' : base == 2 ? 'b' : 0;
    if (mark && i + 1 < end && s->data[i] == '0' && (s->data[i + 1] | 32) == mark) i += 2;
    for (; i < end; i++, digits++) {
        char c = s->data[i];
        int d = c >= '0' && c <= '9' ? c - '0' : (c | 32) >= 'a' && (c | 32) <= 'z' ? (c | 32) - 'a' + 10 : 36;
        if (d >= base) { digits = 0; break; }
        if (__builtin_mul_overflow(v, base, &v) || __builtin_sub_overflow(v, d, &v))
            py_fail("OverflowError", "number does not fit in 64 bits", file, line);
    }
    if (!digits) {
        const Str *m = py_concat(py_str_new("invalid literal for int() with base ", 36, file, line), py_str_int(base, file, line), file, line);
        m = py_concat(m, py_str_new(": ", 2, file, line), file, line);
        refuse(m->data, s, file, line);
    }
    return neg ? v : py_sub(0, v, file, line);
}
/* hex(), oct(), bin() and the formats like them; `prefix` adds the 0x, 0o or 0b. */
const Str *py_radix(i64 v, int base, int prefix, const char *file, int line) {
    char out[68]; int n = sizeof out, shift = base == 16 ? 4 : base == 8 ? 3 : 1;
    u64 u = v < 0 ? 0 - (u64)v : (u64)v;
    do { out[--n] = "0123456789abcdef"[u & (base - 1)]; u >>= shift; } while (u);
    if (prefix) {
        out[--n] = base == 16 ? 'x' : base == 8 ? 'o' : 'b';
        out[--n] = '0';
    }
    if (v < 0) out[--n] = '-';
    return py_str_new(out + n, (int)sizeof out - n, file, line);
}
double py_float_str(const Str *s, const char *file, int line) {
    const Str *t = py_strip(s, 3, file, line);
    const char *p = t->data;
    double v = 0, scale = 1; int neg = 0, digits = 0, e = 0, eneg = 0;
    if (*p == '-' || *p == '+') neg = *p++ == '-';
    static const char *const words[] = {"inf", "infinity", "nan"}; /* in any mix of cases */
    for (int w = 0; w < 3; w++) {
        const char *word = words[w], *q = p;
        while (*word && (*q | 32) == *word) word++, q++;
        if (*word || q != t->data + t->len) continue;
        v = w == 2 ? __builtin_nan("") : __builtin_inf();
        return neg ? -v : v;
    }
    for (; *p >= '0' && *p <= '9'; p++, digits++) v = v * 10 + (*p - '0');
    if (*p == '.') for (p++; *p >= '0' && *p <= '9'; p++, digits++) v = v * 10 + (*p - '0'), scale *= 10;
    if (digits && (*p == 'e' || *p == 'E')) {
        p++;
        if (*p == '-' || *p == '+') eneg = *p++ == '-';
        for (; *p >= '0' && *p <= '9'; p++) if (e < 400) e = e * 10 + (*p - '0');
    }
    if (!digits || p != t->data + t->len) refuse("could not convert string to float: ", s, file, line);
    v = v / scale * ten(eneg ? -e : e);
    return neg ? -v : v;
}
i64 py_int_float(double v, const char *file, int line) {
    if (!(v > -9.2e18 && v < 9.2e18)) py_fail("OverflowError", "float does not fit in 64 bits", file, line);
    return (i64)v;
}
i64 py_round(double v, const char *file, int line) {
    i64 n = py_int_float(v, file, line);
    double rest = v - (double)n;
    if (rest > 0.5 || (rest == 0.5 && (n & 1))) n++;
    if (rest < -0.5 || (rest == -0.5 && (n & 1))) n--;
    return n;
}
i64 py_ord(const Str *s, const char *file, int line) {
    if (s->len != 1) py_fail("TypeError", "ord() expects one character", file, line);
    return (u8)s->data[0];
}
const Str *py_chr(i64 v, const char *file, int line) {
    if (v < 0 || v > 127) py_fail("ValueError", "chr() supports only 0 to 127", file, line);
    char c = (char)v;
    return py_str_new(&c, 1, file, line);
}
#define ZERO py_fail("ZeroDivisionError", "division by zero", file, line)
double py_fdiv(double a, double b, const char *file, int line) { if (b == 0) ZERO; return a / b; }
static double ffloor(double v) {
    if (!(v > -4.5e15 && v < 4.5e15)) return v;
    double t = (double)(i64)v;
    return t > v ? t - 1 : t;
}
double py_ffloordiv(double a, double b, const char *file, int line) { if (b == 0) ZERO; return ffloor(a / b); }
double py_fmod(double a, double b, const char *file, int line) { if (b == 0) ZERO; return a - ffloor(a / b) * b; }

/* log (base 0), log2 or log10, as fdlibm: exact for powers of the base. */
double py_log(double x, int base) {
    if (__builtin_isinf(x) || x != x) return x;
    u64 u = py_f2s(x);
    int k = 0;
    if (u >> 52 == 0) k -= 54, u = py_f2s(x * 18014398509481984.0);
    u32 high = (u >> 32) + (0x3ff00000 - 0x3fe6a09e); /* x = 2^k * m, with m near 1 */
    k += (int)(high >> 20) - 0x3ff;
    high = (high & 0x000fffff) + 0x3fe6a09e;
    double f = py_s2f((u64)high << 32 | (u & 0xffffffff)) - 1.0;
    double half = 0.5 * f * f, s = f / (2.0 + f), z = s * s, w = z * z, dk = k;
    double r = w * (3.999999999940941908e-01 + w * (2.222219843214978396e-01 + w * 1.531383769920937332e-01)) +
               z * (6.666666666666735130e-01 + w * (2.857142874366239149e-01 + w * (1.818357216161805012e-01 + w * 1.479819860511658591e-01)));
    if (!base) return s * (half + r) + dk * 1.90821492927058770002e-10 - half + f + dk * 6.93147180369123816490e-01;
    double top = py_s2f(py_f2s(f - half) & 0xffffffff00000000ULL), rest = f - top - half + s * (half + r);
    if (base == 2) {
        double v = top * 1.44269504072144627571e+00, low = (rest + top) * 1.67517131648865118353e-10 + rest * 1.44269504072144627571e+00;
        double sum = dk + v;
        return low + ((dk - sum) + v) + sum;
    }
    double v = top * 4.34294481878168880939e-01, y = dk * 3.01029995663611771306e-01;
    double low = dk * 3.69423907715893000616e-13 + (rest + top) * 2.50829467116452752298e-11 + rest * 4.34294481878168880939e-01;
    double sum = y + v;
    return low + ((y - sum) + v) + sum;
}
double py_exp(double x) {
    if (x != x) return x;
    if (x > 709.782712893383973) return __builtin_inf();
    if (x < -745.13321910194110842) return 0;
    int k = (int)(1.44269504088896338700 * x + (x < 0 ? -0.5 : 0.5));
    double high = x - k * 6.93147180369123816490e-01, low = k * 1.90821492927058770002e-10, r = high - low, q = r * r;
    double c = r - q * (1.66666666666666019037e-01 + q * (-2.77777777770154933936e-03 + q * (6.61375632143793436117e-05 +
               q * (-1.65339022054652515390e-06 + q * 4.13813679705723846039e-08))));
    double y = 1 + (r * c / (2 - c) - low + high);
    if (k > 1000) return y * py_s2f((u64)(1023 + k - 1000) << 52) * py_s2f((u64)2023 << 52);
    if (k < -1000) return y * py_s2f((u64)(1023 + k + 1000) << 52) * py_s2f((u64)23 << 52);
    return y * py_s2f((u64)(1023 + k) << 52);
}
double py_fpow(double a, double b, const char *file, int line) {
    if (b == ffloor(b) && b > -1e6 && b < 1e6) {
        double r = 1, base = a;
        for (i64 n = (i64)(b < 0 ? -b : b); n; n >>= 1, base *= base) if (n & 1) r *= base;
        if (b < 0) { if (a == 0) ZERO; return 1 / r; }
        return r;
    }
    if (a < 0) py_fail("ValueError", "complex results are not supported", file, line);
    if (a == 0) { if (b < 0) ZERO; return 0; }
    if (b == 0.5) return __builtin_sqrt(a);
    return py_exp(b * py_log(a, 0));
}
