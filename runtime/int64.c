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
static u64 size(i64 v) { return v < 0 ? 0 - (u64)v : (u64)v; }
#ifndef __arm__
u64 __udivdi3(u64 n, u64 d) { return divide(n, d, 0); }
u64 __umoddi3(u64 n, u64 d) { u64 r; divide(n, d, &r); return r; }
i64 __divdi3(i64 n, i64 d) { u64 q = divide(size(n), size(d), 0); return (n < 0) != (d < 0) ? (i64)(0 - q) : (i64)q; }
i64 __moddi3(i64 n, i64 d) { u64 r; divide(size(n), size(d), &r); return n < 0 ? (i64)(0 - r) : (i64)r; }
#endif
i64 __mulodi4(i64 a, i64 b, int *overflow) {
    u64 x = size(a), y = size(b), limit = 0x7FFFFFFFFFFFFFFFULL + ((a < 0) != (b < 0));
    *overflow = y && x > divide(limit, y, 0);
    return (i64)((u64)a * (u64)b);
}

#ifndef __i386__
/* 64-bit integers to and from double, which these CPUs cannot do by themselves. */
static double from_u64(u64 x) { return (double)(unsigned)(x >> 32) * 4294967296.0 + (double)(unsigned)x; }
static u64 to_u64(double d) {
    if (!(d > 0)) return 0;
    unsigned high = (unsigned)(d / 4294967296.0);
    return (u64)high << 32 | (unsigned)(d - (double)high * 4294967296.0);
}
static double from_i64(i64 x) { return x < 0 ? -from_u64(0 - (u64)x) : from_u64((u64)x); }
static i64 to_i64(double d) { return d < 0 ? (i64)(0 - to_u64(-d)) : (i64)to_u64(d); }
#endif

#ifdef __riscv
double __floatdidf(i64 x) { return from_i64(x); }
double __floatundidf(u64 x) { return from_u64(x); }
i64 __fixdfdi(double d) { return to_i64(d); }
u64 __fixunsdfdi(double d) { return to_u64(d); }
#endif

#ifdef __arm__
#define AAPCS __attribute__((pcs("aapcs")))
AAPCS double __aeabi_l2d(i64 x) { return from_i64(x); }
AAPCS double __aeabi_ul2d(u64 x) { return from_u64(x); }
AAPCS i64 __aeabi_d2lz(double d) { return to_i64(d); }
AAPCS u64 __aeabi_d2ulz(double d) { return to_u64(d); }
/* The ARM division helpers give the quotient and the remainder back in four registers. */
u64 py_udiv(u64 n, u64 d, u64 *rest) { return divide(n, d, rest); }
i64 py_sdiv(i64 n, i64 d, i64 *rest) {
    u64 r, q = divide(size(n), size(d), &r);
    *rest = n < 0 ? (i64)(0 - r) : (i64)r;
    return (n < 0) != (d < 0) ? (i64)(0 - q) : (i64)q;
}
#define DIVMOD(name, helper) __attribute__((naked)) void name(void) { \
    __asm__("push {r4, lr}\n sub sp, sp, #16\n add r4, sp, #8\n str r4, [sp]\n bl " #helper "\n" \
            "ldr r2, [sp, #8]\n ldr r3, [sp, #12]\n add sp, sp, #16\n pop {r4, pc}"); }
DIVMOD(__aeabi_uldivmod, py_udiv)
DIVMOD(__aeabi_ldivmod, py_sdiv)
/* clang calls these names for its own copies; memset's last two arguments are swapped. */
void *memcpy(void *d, const void *s, unsigned n);
void *memmove(void *d, const void *s, unsigned n);
void *memset(void *d, int c, unsigned n);
#define COPY(name, to) void name(void *d, const void *s, unsigned n) { to(d, s, n); }
COPY(__aeabi_memcpy, memcpy) COPY(__aeabi_memcpy4, memcpy) COPY(__aeabi_memcpy8, memcpy)
COPY(__aeabi_memmove, memmove) COPY(__aeabi_memmove4, memmove) COPY(__aeabi_memmove8, memmove)
void __aeabi_memset(void *d, unsigned n, int c) { memset(d, c, n); }
void __aeabi_memset4(void *d, unsigned n, int c) { memset(d, c, n); }
void __aeabi_memset8(void *d, unsigned n, int c) { memset(d, c, n); }
void __aeabi_memclr(void *d, unsigned n) { memset(d, 0, n); }
void __aeabi_memclr4(void *d, unsigned n) { memset(d, 0, n); }
void __aeabi_memclr8(void *d, unsigned n) { memset(d, 0, n); }
#endif
