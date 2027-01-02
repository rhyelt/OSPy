/* kernel.time */
#include "runtime.h"

const Str *k_time_now(const char *file, int line) {
    i64 t = hw_epoch(), days = t / 86400, secs = t % 86400;
    i64 z = days + 719468, era = z / 146097, doe = z - era * 146097;
    i64 yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    i64 doy = doe - (365 * yoe + yoe / 4 - yoe / 100), mp = (5 * doy + 2) / 153;
    i64 day = doy - (153 * mp + 2) / 5 + 1, month = mp < 10 ? mp + 3 : mp - 9;
    i64 v[6] = {yoe + era * 400 + (month <= 2), month, day, secs / 3600, secs / 60 % 60, secs % 60};
    char s[20] = "0000-00-00 00:00:00";
    static const int end[6] = {3, 6, 9, 12, 15, 18};
    for (int i = 0; i < 6; i++)
        for (i64 x = v[i], p = end[i]; x; x /= 10) s[p--] = '0' + x % 10;
    return py_str_new(s, 19, file, line);
}
i64 k_time_time(const char *file, int line) { return hw_epoch(); }

i64 k_time_ms(const char *file, int line) { return hw_us() / 1000; }

static void wait_us(u64 us) {
    for (u64 end = hw_us() + us; hw_us() < end;)
        py_wait();
}
void k_time_sleep(double seconds, const char *file, int line) {
    if (!(seconds >= 0 && seconds < 1e9)) py_fail("ValueError", "sleep length must be non-negative", file, line);
    wait_us((u64)(seconds * 1000000));
}
void k_time_sleep_ms(i64 ms, const char *file, int line) {
    if (ms < 0 || ms > 1000000000000LL) py_fail("ValueError", "sleep length must be non-negative", file, line);
    wait_us((u64)ms * 1000);
}
