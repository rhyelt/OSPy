/* kernel.math. The polynomials are fdlibm's (public domain terms of Sun's library). */
#include "runtime.h"

#define PI 3.14159265358979311600e+00
#define DOMAIN py_fail("ValueError", "math domain error", file, line)
#define INF __builtin_inf()

static double range(double r, double from, const char *file, int line) {
    if (__builtin_isinf(r) && __builtin_isfinite(from)) py_fail("OverflowError", "math range error", file, line);
    return r;
}
static double magnitude(double x) { return __builtin_fabs(x); }

/* sin and cos of x+y, for |x| under a quarter turn. */
static double ksin(double x, double y) {
    double z = x * x, w = z * z, v = z * x;
    double r = 8.33333333332248946124e-03 + z * (-1.98412698298579493134e-04 + z * 2.75573137070700676789e-06) +
               z * w * (-2.50507602534068634195e-08 + z * 1.58969099521155010221e-10);
    return x - ((z * (0.5 * y - v * r) - y) - v * -1.66666666666666324348e-01);
}
static double kcos(double x, double y) {
    double z = x * x, w = z * z, half = 0.5 * z, top = 1.0 - half;
    double r = z * (4.16666666666666019037e-02 + z * (-1.38888888888741095749e-03 + z * 2.48015872894767294178e-05)) +
               w * w * (-2.75573143513906633035e-07 + z * (2.08757232129817482790e-09 + z * -1.13596475577881948265e-11));
    return top + (((1.0 - top) - half) + (z * r - x * y));
}
/* sin (turn 0) or cos (turn 1). A quarter turn is taken off in three pieces to keep the low digits. */
static double wave(double x, int turn, const char *file, int line) {
    if (__builtin_isinf(x)) DOMAIN;
    if (x != x) return x;
    if (magnitude(x) > 1e6) x -= (double)(i64)(x / (2 * PI)) * (2 * PI); /* less exact out here */
    if (magnitude(x) > 1e6) x = 0;
    static const double part[3][2] = {{1.57079632673412561417e+00, 6.07710050650619224932e-11},
        {6.07710050630396597660e-11, 2.02226624879595063154e-21}, {2.02226624871116645580e-21, 8.47842766036889956997e-32}};
    i64 n = (i64)(x * 6.36619772367581382433e-01 + (x < 0 ? -0.5 : 0.5));
    double fn = (double)n, r = x - fn * part[0][0], w = fn * part[0][1];
    /* Further pieces only where the subtraction lost many digits; elsewhere they would lose some. */
    for (int i = 1; i < 3 && (int)(py_f2s(x) >> 52 & 0x7ff) - (int)(py_f2s(r - w) >> 52 & 0x7ff) > (i == 1 ? 16 : 49); i++) {
        double t = r;
        w = fn * part[i][0];
        r = t - w;
        w = fn * part[i][1] - ((t - r) - w);
    }
    double y = r - w, low = (r - y) - w;
    int quarter = (int)(n + turn) & 3;
    double v = quarter & 1 ? kcos(y, low) : ksin(y, low);
    return quarter & 2 ? -v : v;
}
double k_math_sin(double x, const char *file, int line) { return x == 0 ? x : wave(x, 0, file, line); }
double k_math_cos(double x, const char *file, int line) { return wave(x, 1, file, line); }
double k_math_tan(double x, const char *file, int line) { return x == 0 ? x : wave(x, 0, file, line) / wave(x, 1, file, line); }

static double arctan(double x) {
    static const double high[4] = {4.63647609000806093515e-01, 7.85398163397448278999e-01, 9.82793723247329054082e-01, 1.57079632679489655800e+00};
    static const double low[4] = {2.26987774529616870924e-17, 3.06161699786838301793e-17, 1.39033110312309984516e-17, 6.12323399573676603587e-17};
    static const double a[11] = {3.33333333333329318027e-01, -1.99999999998764832476e-01, 1.42857142725034663711e-01, -1.11111104054623557880e-01,
        9.09088713343650656196e-02, -7.69187620504482999495e-02, 6.66107313738753120669e-02, -5.83357013379057348645e-02,
        4.97687799461593236017e-02, -3.65315727442169155270e-02, 1.62858201153657823623e-02};
    if (x != x) return x;
    double v = magnitude(x);
    int id = -1;
    if (v > 1e19) return __builtin_copysign(high[3], x);
    if (v >= 2.4375) id = 3, v = -1 / v;
    else if (v >= 1.1875) id = 2, v = (v - 1.5) / (1 + 1.5 * v);
    else if (v >= 0.6875) id = 1, v = (v - 1) / (v + 1);
    else if (v >= 0.4375) id = 0, v = (2 * v - 1) / (2 + v);
    double z = v * v, w = z * z;
    double s = z * (a[0] + w * (a[2] + w * (a[4] + w * (a[6] + w * (a[8] + w * a[10]))))) +
               w * (a[1] + w * (a[3] + w * (a[5] + w * (a[7] + w * a[9]))));
    double out = id < 0 ? v - v * s : high[id] - ((v * s - low[id]) - v);
    return __builtin_signbit(x) ? -out : out;
}
double k_math_atan(double x, const char *file, int line) { return arctan(x); }
static double arctan2(double y, double x) {
    if (x != x || y != y) return x + y;
    double r;
    if (__builtin_isinf(x) && __builtin_isinf(y)) r = x > 0 ? PI / 4 : 3 * PI / 4;
    else if (y == 0) r = __builtin_signbit(x) ? PI : 0;
    else if (x == 0) r = PI / 2;
    else {
        r = arctan(magnitude(y / x));
        if (x < 0) r = PI - (r - 1.2246467991473531772e-16);
    }
    return __builtin_signbit(y) ? -r : r;
}
double k_math_atan2(double y, double x, const char *file, int line) { return arctan2(y, x); }
double k_math_asin(double x, const char *file, int line) {
    if (magnitude(x) > 1) DOMAIN;
    return arctan2(x, __builtin_sqrt((1 - x) * (1 + x)));
}
double k_math_acos(double x, const char *file, int line) {
    if (magnitude(x) > 1) DOMAIN;
    return arctan2(__builtin_sqrt((1 - x) * (1 + x)), x);
}

double k_math_sqrt(double x, const char *file, int line) {
    if (x < 0) DOMAIN;
    return __builtin_sqrt(x);
}
double k_math_hypot(double x, double y, const char *file, int line) {
    double a = magnitude(x), b = magnitude(y), big = a > b ? a : b, small = a > b ? b : a;
    if (__builtin_isinf(a) || __builtin_isinf(b)) return INF;
    if (big == 0) return 0;
    if (big < 1e150 && big > 1e-150) return __builtin_sqrt(a * a + b * b);
    double r = small / big;
    return range(big * __builtin_sqrt(1 + r * r), big, file, line);
}
double k_math_exp(double x, const char *file, int line) { return range(py_exp(x), x, file, line); }
double k_math_log(double x, double base, const char *file, int line) {
    if (x <= 0) DOMAIN;
    double v = py_log(x, 0);
    if (base != base) return v; /* no base given */
    if (base <= 0) DOMAIN;
    return py_fdiv(v, py_log(base, 0), file, line);
}
double k_math_log2(double x, const char *file, int line) { if (x <= 0) DOMAIN; return py_log(x, 2); }
double k_math_log10(double x, const char *file, int line) { if (x <= 0) DOMAIN; return py_log(x, 10); }
double k_math_pow(double a, double b, const char *file, int line) {
    if (a == 0 && b < 0) DOMAIN;
    return range(py_fpow(a, b, file, line), __builtin_isfinite(a) && __builtin_isfinite(b) ? 0 : INF, file, line);
}
double k_math_fabs(double x, const char *file, int line) { return magnitude(x); }
double k_math_fmod(double a, double b, const char *file, int line) {
    if (__builtin_isinf(a) || b == 0) DOMAIN;
    if (a != a || b != b) return a + b;
    /* Long division in binary: every subtraction is exact. */
    double r = magnitude(a), m = magnitude(b);
    while (r >= m) {
        double d = m;
        while (d <= r / 2) d *= 2;
        r -= d;
    }
    return __builtin_copysign(r, a);
}
double k_math_degrees(double x, const char *file, int line) { return x * (180 / PI); }
double k_math_radians(double x, const char *file, int line) { return x * (PI / 180); }
_Bool k_math_isnan(double x, const char *file, int line) { return x != x; }
_Bool k_math_isinf(double x, const char *file, int line) { return __builtin_isinf(x); }
_Bool k_math_isfinite(double x, const char *file, int line) { return __builtin_isfinite(x); }

i64 k_math_trunc(double x, const char *file, int line) { return py_int_float(x, file, line); }
i64 k_math_floor(double x, const char *file, int line) {
    i64 n = py_int_float(x, file, line);
    return n - ((double)n > x);
}
i64 k_math_ceil(double x, const char *file, int line) {
    i64 n = py_int_float(x, file, line);
    return n + ((double)n < x);
}
i64 k_math_isqrt(i64 n, const char *file, int line) {
    if (n < 0) py_fail("ValueError", "isqrt() argument must be nonnegative", file, line);
    i64 r = (i64)__builtin_sqrt((double)n);
    while (r > 3037000499LL || r * r > n) r--;
    while (r < 3037000499LL && (r + 1) * (r + 1) <= n) r++;
    return r;
}
static u64 common(u64 a, u64 b) {
    while (b) { u64 t = a % b; a = b; b = t; }
    return a;
}
static u64 size(i64 n) { return n < 0 ? -(u64)n : (u64)n; }
static i64 fits(u64 v, const char *file, int line) {
    if (v >> 63) py_fail("OverflowError", "integer does not fit in 64 bits", file, line);
    return (i64)v;
}
i64 k_math_gcd(i64 a, i64 b, const char *file, int line) { return fits(common(size(a), size(b)), file, line); }
i64 k_math_lcm(i64 a, i64 b, const char *file, int line) {
    if (!a || !b) return 0;
    return py_mul(fits(size(a) / common(size(a), size(b)), file, line), fits(size(b), file, line), file, line);
}
i64 k_math_factorial(i64 n, const char *file, int line) {
    if (n < 0) py_fail("ValueError", "factorial() not defined for negative values", file, line);
    i64 r = 1;
    for (i64 i = 2; i <= n; i++) r = py_mul(r, i, file, line);
    return r;
}
