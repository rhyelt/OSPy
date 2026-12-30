/* 64-bit division and overflow checks that 32-bit CPUs need from a library. */
typedef unsigned long long u64;
typedef long long i64;

static u64 divide(u64 n, u64 d, u64 *rest) {
    u64 q = 0, r = 0;
    for (int i = 63; i >= 0; i--) {
        r = r << 1 | ((n >> i) & 1);
        if (r >= d) r -= d, q |= 1ULL << i;
    }
    if (rest) *rest = r;
    return q;
}
u64 __udivdi3(u64 n, u64 d) { return divide(n, d, 0); }
u64 __umoddi3(u64 n, u64 d) { u64 r; divide(n, d, &r); return r; }
static u64 size(i64 v) { return v < 0 ? 0 - (u64)v : (u64)v; }
i64 __divdi3(i64 n, i64 d) { u64 q = divide(size(n), size(d), 0); return (n < 0) != (d < 0) ? (i64)(0 - q) : (i64)q; }
i64 __moddi3(i64 n, i64 d) { u64 r; divide(size(n), size(d), &r); return n < 0 ? (i64)(0 - r) : (i64)r; }
i64 __mulodi4(i64 a, i64 b, int *overflow) {
    u64 x = size(a), y = size(b), limit = 0x7FFFFFFFFFFFFFFFULL + ((a < 0) != (b < 0));
    *overflow = y && x > divide(limit, y, 0);
    return (i64)((u64)a * (u64)b);
}
