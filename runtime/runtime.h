#pragma once
typedef long long i64;
typedef unsigned long long u64;
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;

typedef struct { i64 len; const char *data; } Str;
typedef struct { const Str *content; const Str *path; int mode, closed; } File;
typedef struct { i64 len, cap; u64 *items; } List;
typedef struct Desc Desc;
struct Desc {
    int kind;                 /* one of D_* */
    const Desc *a, *b;        /* list element, or dict key and value */
    const char *name;         /* class name */
    const Str *(*str)(void *);/* class __str__ */
};
enum { D_INT, D_FLOAT, D_BOOL, D_STR, D_LIST, D_DICT, D_OBJ, D_NONE };
typedef struct { List keys, vals; } Dict; /* ponytail: linear lookup; hash when dicts get big */

/* ----- provided by the CPU specific file ----- */
void hw_init(void);
void hw_putc(char c);
char hw_getc(int wait);       /* 0 when nothing is waiting and wait == 0 */
u64 hw_us(void);              /* microseconds since boot */
i64 hw_epoch(void);           /* seconds since 1970, from the computer's clock */
_Noreturn void hw_halt(void);
typedef u64 Ctx[32];
int py_setjmp(Ctx ctx) __attribute__((returns_twice));
_Noreturn void py_longjmp(Ctx ctx);
void py_start_ctx(Ctx ctx, void (*entry)(void), void *stack_top);

/* ----- errors and exceptions ----- */
typedef struct Handler { Ctx ctx; struct Handler *prev; int depth; } Handler;
typedef struct { const char *type; const Str *msg; const char *file; int line; } Exc;
typedef struct { Handler *top; int depth; Exc exc; u8 *stack; /* lowest address; 0 means the main stack */ } ExcState;
extern ExcState py_state;
void py_push(Handler *h);
void py_pop(void);
int py_exc_in(const char *const *names);
_Noreturn void py_throw(Exc e);
_Noreturn void py_raise(const char *type, const Str *msg, const char *file, int line);
_Noreturn void py_fail(const char *type, const char *msg, const char *file, int line);
_Noreturn void py_halt(void);
void py_need(_Bool set, const char *name, const char *file, int line);
void py_enter(const char *file, int line);
void py_leave(void);
extern void (*py_idle)(void); /* set by kernel.tasks so that waiting runs other tasks */

/* ----- console ----- */
void con_write(const char *s, i64 n);
void con_puts(const char *s);
static inline void con_putc(char c) { con_write(&c, 1); }

/* ----- memory ----- */
void *py_alloc(i64 n, const char *file, int line);

/* ----- strings ----- */
const Str *py_cstr(const char *s);
const Str *py_str_new(const char *data, i64 n, const char *file, int line);
const Str *py_concat(const Str *a, const Str *b, const char *file, int line);
const Str *py_repeat(const Str *a, i64 n, const char *file, int line);
const Str *py_index(const Str *a, i64 i, const char *file, int line);
const Str *py_slice(const Str *a, i64 lo, i64 hi, const char *file, int line);
/* a[lo:hi:step]; `given` has bit 1 for lo and bit 2 for hi. */
const Str *py_slice_step(const Str *a, i64 lo, i64 hi, i64 step, int given, const char *file, int line);
List *py_list_step(const List *l, i64 lo, i64 hi, i64 step, int given, const char *file, int line);
int py_str_cmp(const Str *a, const Str *b);
i64 py_find(const Str *hay, const Str *needle);
i64 py_count(const Str *hay, const Str *needle);
_Bool py_startswith(const Str *a, const Str *b);
_Bool py_endswith(const Str *a, const Str *b);
_Bool py_isdigit(const Str *a);
_Bool py_isalpha(const Str *a);
const Str *py_upper(const Str *a, const char *file, int line);
const Str *py_lower(const Str *a, const char *file, int line);
const Str *py_strip(const Str *a, int sides, const char *file, int line);
const Str *py_replace(const Str *a, const Str *old, const Str *neu, const char *file, int line);
List *py_split(const Str *a, const Str *sep, const char *file, int line);
const Str *py_join(const Str *sep, const List *l, const char *file, int line);

/* ----- numbers ----- */
const Str *py_str_int(i64 v, const char *file, int line);
const Str *py_str_float(double v, const char *file, int line);
const Str *py_fixed(double v, int places, const char *file, int line);
i64 py_int_str(const Str *s, const char *file, int line);
double py_float_str(const Str *s, const char *file, int line);
i64 py_int_float(double v, const char *file, int line);
i64 py_round(double v, const char *file, int line);
i64 py_ord(const Str *s, const char *file, int line);
const Str *py_chr(i64 v, const char *file, int line);
i64 py_add(i64 a, i64 b, const char *file, int line);
i64 py_sub(i64 a, i64 b, const char *file, int line);
i64 py_mul(i64 a, i64 b, const char *file, int line);
i64 py_div(i64 a, i64 b, const char *file, int line);
i64 py_mod(i64 a, i64 b, const char *file, int line);
i64 py_pow(i64 a, i64 b, const char *file, int line);
i64 py_shl(i64 a, i64 b, const char *file, int line);
i64 py_shr(i64 a, i64 b, const char *file, int line);
double py_fdiv(double a, double b, const char *file, int line);
double py_ffloordiv(double a, double b, const char *file, int line);
double py_fmod(double a, double b, const char *file, int line);
double py_fpow(double a, double b, const char *file, int line);
static inline u64 py_f2s(double d) { union { double d; u64 u; } x = {.d = d}; return x.u; }
static inline double py_s2f(u64 u) { union { double d; u64 u; } x = {.u = u}; return x.d; }

/* ----- lists and dicts ----- */
List *py_list(const char *file, int line);
void py_append(List *l, u64 v, const char *file, int line);
u64 py_get(const List *l, i64 i, const char *file, int line);
void py_set(List *l, i64 i, u64 v, const char *file, int line);
List *py_list_slice(const List *l, i64 lo, i64 hi, const char *file, int line);
List *py_list_concat(const List *a, const List *b, const char *file, int line);
List *py_list_repeat(const List *a, i64 n, const char *file, int line);
void py_extend(List *l, const List *more, const char *file, int line);
u64 py_pop_at(List *l, i64 i, const char *file, int line);
void py_insert(List *l, i64 i, u64 v, const char *file, int line);
i64 py_list_find(const List *l, u64 v, const Desc *d);
i64 py_list_index(const List *l, u64 v, const Desc *d, const char *file, int line);
i64 py_list_count(const List *l, u64 v, const Desc *d);
void py_remove(List *l, u64 v, const Desc *d, const char *file, int line);
void py_reverse(List *l);
void py_sort(List *l, const Desc *d, _Bool reverse, const char *file, int line);
i64 py_sum(const List *l, const char *file, int line);
double py_fsum(const List *l);
u64 py_extreme(const List *l, const Desc *d, int want, const char *file, int line);
_Bool py_eq(u64 a, u64 b, const Desc *d);
int py_order(u64 a, u64 b, const Desc *d);
const Str *py_repr(u64 v, const Desc *d, const char *file, int line);
Dict *py_dict(const char *file, int line);
void py_dict_set(Dict *m, u64 k, u64 v, const Desc *kd, const char *file, int line);
u64 py_dict_get(const Dict *m, u64 k, const Desc *kd, const char *file, int line);
u64 py_dict_get_or(const Dict *m, u64 k, u64 other, const Desc *kd);
_Bool py_dict_has(const Dict *m, u64 k, const Desc *kd);
u64 py_dict_pop(Dict *m, u64 k, const Desc *kd, const char *file, int line);

/* ----- optional modules ----- */
const Str *py_input(const Str *prompt, const char *file, int line);
const Str *k_time_now(const char *file, int line);
i64 k_time_time(const char *file, int line);
void k_time_sleep(double seconds, const char *file, int line);
void k_time_sleep_ms(i64 ms, const char *file, int line);
void fs_init(void);
File *py_open(const Str *path, const Str *mode, const char *file, int line);
const Str *py_read(File *f, const char *file, int line);
void py_write(File *f, const Str *s, const char *file, int line);
void py_close(File *f);
int fs_load(const char *path, u8 *to, i64 max, const char *file, int line);
void k_sound_beep(i64 freq, i64 ms, const char *file, int line);
void k_sound_play(const Str *path, const char *file, int line);
const Str *k_http_get(const Str *url, const char *file, int line);
const Str *k_http_post(const Str *url, const Str *body, const char *file, int line);
void k_tasks_spawn(void (*fn)(void *), void *arg, const char *file, int line);
void k_tasks_run(const char *file, int line);
void k_tasks_pause(const char *file, int line);
void k_tasks_exec(const Str *path, const char *file, int line);
