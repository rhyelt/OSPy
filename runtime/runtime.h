#pragma once
typedef long long i64;
typedef unsigned long long u64;
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;

typedef struct { i64 len; const char *data; } Str;
typedef struct { const Str *content; const Str *path; int mode, closed; i64 cap; } File;
/* index: hash table over items, kept only by dicts and sets. */
typedef struct { i64 len, cap; u64 *items; u32 *index; i64 slots, indexed; } List;
static inline void py_clear(List *l) { l->len = l->indexed = l->slots = 0; l->index = 0; }
typedef struct Desc Desc;
struct Desc {
    int kind;                 /* one of D_* */
    const Desc *a, *b;        /* list element, or dict key and value */
    const char *name;         /* class name */
    const Str *(*str)(void *);/* class __str__ */
    const Desc *const *items; /* tuple element types */
    int n;
    const Str *(*repr)(void *);/* class __repr__ */
    _Bool (*eq)(void *, void *), (*lt)(void *, void *), (*truth)(void *); /* __eq__, __lt__, __bool__ */
    i64 (*len)(void *);
    i64 (*hash)(void *);       /* __len__ */
};
enum { D_INT, D_FLOAT, D_BOOL, D_STR, D_LIST, D_DICT, D_OBJ, D_NONE, D_TUPLE, D_SET, D_FUNC, D_OPT, D_STAR }; /* D_STAR: *args, a list that prints as a tuple */
/* A function value: its code, then the variables it captured. */
typedef struct { void *fn; u64 cap[]; } Closure;
typedef struct { List keys, vals; } Dict; /* ponytail: linear lookup; hash when dicts get big */

/* An optional number is a pointer to its value, other optional values are the value; None is 0. */
u64 *py_box(u64 v, const char *file, int line);
void *py_some(const void *p, const char *file, int line);
u64 *py_dict_opt(const Dict *m, u64 k, const Desc *kd, const char *file, int line);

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

/* Generators (gen.c). */
typedef struct Gen Gen;
Gen *py_gen(void (*body)(Gen *), int args, const char *file, int line);
u64 *py_gen_args(Gen *g);
u64 py_gen_value(const Gen *g);
_Bool py_next(Gen *g, const char *file, int line);
_Bool py_send(Gen *g, u64 sent, const char *file, int line);
u64 py_gen_sent(const Gen *g);
u64 py_gen_result(const Gen *g);
void py_gen_return(Gen *g, u64 value);
_Bool py_gen_returned(Gen *g);
i64 py_hash(u64 v, const Desc *d);
void py_yield(Gen *g, u64 value);
void py_push(Handler *h);
void py_pop(void);
int py_exc_in(const char *const *names);
_Noreturn void py_throw(Exc e);
_Noreturn void py_raise(const char *type, const Str *msg, const char *file, int line);
_Noreturn void py_fail(const char *type, const char *msg, const char *file, int line);
_Noreturn void py_halt(void);
extern void (*py_idle)(void); /* set by kernel.tasks so that waiting runs other tasks */
void hw_idle(void); /* halt until the next timer tick */
void py_wait(void); /* one step of any wait: run another task, or idle the CPU */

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
/* Several strings joined at once, for f-strings. */
const Str *py_cat(const Str *const *parts, int n, const char *file, int line);
const Str *py_repeat(const Str *a, i64 n, const char *file, int line);
const Str *py_index(const Str *a, i64 i, const char *file, int line);
const Str *py_slice(const Str *a, i64 lo, i64 hi, const char *file, int line);
/* a[lo:hi:step]; `given` has bit 1 for lo and bit 2 for hi. */
const Str *py_slice_step(const Str *a, i64 lo, i64 hi, i64 step, int given, const char *file, int line);
List *py_list_step(const List *l, i64 lo, i64 hi, i64 step, int given, const char *file, int line);
int py_str_cmp(const Str *a, const Str *b);
i64 py_find(const Str *hay, const Str *needle);
i64 py_rfind(const Str *hay, const Str *needle);
i64 py_index_of(const Str *hay, const Str *needle, const char *file, int line);
i64 py_count(const Str *hay, const Str *needle);
_Bool py_startswith(const Str *a, const Str *b);
_Bool py_endswith(const Str *a, const Str *b);
_Bool py_isdigit(const Str *a);
_Bool py_isalpha(const Str *a);
const Str *py_upper(const Str *a, const char *file, int line);
const Str *py_lower(const Str *a, const char *file, int line);
const Str *py_strip(const Str *a, int sides, const char *file, int line);
const Str *py_replace(const Str *a, const Str *old, const Str *neu, const char *file, int line);
const Str *py_replace_some(const Str *a, const Str *old, const Str *neu, i64 most, const char *file, int line);
List *py_split(const Str *a, const Str *sep, const char *file, int line);
const Str *py_join(const Str *sep, const List *l, const char *file, int line);

/* ----- numbers ----- */
const Str *py_str_int(i64 v, const char *file, int line);
/* The rest of an f-string format: flags 1 = thousands commas, 2 = show '+'. */
const Str *py_format(const Str *s, int width, char fill, char align, int flags, const char *file, int line);
const Str *py_str_float(double v, const char *file, int line);
const Str *py_fixed(double v, int places, const char *file, int line);
i64 py_int_str(const Str *s, const char *file, int line);
i64 py_int_base(const Str *s, i64 base, const char *file, int line);
const Str *py_radix(i64 v, int base, int prefix, const char *file, int line);
const Str *py_quoted(const Str *s, const char *file, int line);
const Str *py_show(u64 v, const Desc *d, const char *file, int line);
const Str *py_type(u64 v, const Desc *d, int full, const char *file, int line);
void py_list_put(List *l, i64 lo, i64 hi, i64 step, int given, const List *from, const char *file, int line);
double py_float_str(const Str *s, const char *file, int line);
i64 py_int_float(double v, const char *file, int line);
i64 py_round(double v, const char *file, int line);
i64 py_ord(const Str *s, const char *file, int line);
const Str *py_chr(i64 v, const char *file, int line);
double py_fdiv(double a, double b, const char *file, int line);
double py_ffloordiv(double a, double b, const char *file, int line);
double py_fmod(double a, double b, const char *file, int line);
double py_fpow(double a, double b, const char *file, int line);
double py_log(double x, int base); /* base 0 (natural), 2 or 10 */
double py_exp(double x);
static inline u64 py_f2s(double d) { union { double d; u64 u; } x = {.d = d}; return x.u; }
static inline double py_s2f(u64 u) { union { double d; u64 u; } x = {.u = u}; return x.d; }

/* ----- objects with special methods ----- */
static inline _Bool py_true(void *p) {
    if (!p) return 0;
    const Desc *d = *(const Desc *const *)p;
    return d->truth ? d->truth(p) : d->len ? d->len(p) != 0 : 1;
}
static inline i64 py_len(void *p, const char *file, int line) {
    const Desc *d = p ? *(const Desc *const *)p : 0;
    if (!d || !d->len) py_fail("TypeError", "object has no len()", file, line);
    i64 n = d->len(p);
    if (n < 0) py_fail("ValueError", "__len__() should return >= 0", file, line);
    return n;
}

/* ----- lists and dicts ----- */
List *py_list(const char *file, int line);
void py_set(List *l, i64 i, u64 v, const char *file, int line);
List *py_list_slice(const List *l, i64 lo, i64 hi, const char *file, int line);
List *py_list_concat(const List *a, const List *b, const char *file, int line);
List *py_list_repeat(const List *a, i64 n, const char *file, int line);
void py_extend(List *l, const List *more, const char *file, int line);
u64 py_pop_at(List *l, i64 i, const char *file, int line);
void py_insert(List *l, i64 i, u64 v, const char *file, int line);
i64 py_list_find(const List *l, u64 v, const Desc *d);
i64 py_find_hashed(List *l, u64 v, const Desc *d);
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
u64 py_dict_setdefault(Dict *m, u64 k, u64 other, const Desc *kd, const char *file, int line);
u64 py_dict_get(const Dict *m, u64 k, const Desc *kd, const char *file, int line);
u64 py_dict_get_or(const Dict *m, u64 k, u64 other, const Desc *kd);
_Bool py_dict_has(const Dict *m, u64 k, const Desc *kd);
u64 py_dict_pop(Dict *m, u64 k, const Desc *kd, const char *file, int line);

void py_unpack(const List *l, i64 n, const char *file, int line);
void py_set_add(List *s, u64 v, const Desc *d, const char *file, int line);
void py_set_discard(List *s, u64 v, const Desc *d);
List *py_set_op(const List *a, const List *b, int op, const Desc *d, const char *file, int line);
void py_sort_by(List *l, const List *keys, const Desc *kd, _Bool reverse, const char *file, int line);
u64 py_extreme_by(const List *l, const List *keys, const Desc *kd, int want, const char *file, int line);

/* ----- screen hooks, provided by the CPU specific file ----- */
void hw_clear(void);
void hw_color(int fg, int bg);
void hw_goto(int x, int y);
void hw_cursor(_Bool visible);
void hw_typing(int delta); /* input() started (+1) or finished (-1) */
int hw_column(void);
int hw_row(void);
extern void (*py_before_crash)(void);

/* special keys returned by hw_getc */
enum { KEY_UP = 0x80, KEY_DOWN, KEY_LEFT, KEY_RIGHT, KEY_HOME, KEY_END, KEY_PAGEUP, KEY_PAGEDOWN, KEY_INSERT, KEY_DELETE,
       KEY_F1, KEY_F12 = KEY_F1 + 11 };

/* ----- optional modules ----- */
const Str *py_input(const Str *prompt, const char *file, int line);
const Str *k_time_now(const char *file, int line);
i64 k_time_time(const char *file, int line);
void k_time_sleep(double seconds, const char *file, int line);
void k_time_sleep_ms(i64 ms, const char *file, int line);
i64 k_time_ms(const char *file, int line);
void k_net_connect(const Str *host, i64 port, double timeout, const char *file, int line);
void k_net_send(const Str *data, const char *file, int line);
const Str *k_net_recv(double timeout, const char *file, int line);
_Bool k_net_ready(const char *file, int line);
void k_net_close(const char *file, int line);
void fs_init(void);
File *py_open(const Str *path, const Str *mode, const char *file, int line);
const Str *py_read(File *f, const char *file, int line);
void py_write(File *f, const Str *s, const char *file, int line);
void py_close(File *f);
void k_fs_mkdir(const Str *dir, const Str *name, const char *file, int line);
void k_fs_mkfile(const Str *dir, const Str *name, const char *file, int line);
void k_fs_rmdir(const Str *path, const char *file, int line);
void k_fs_rmfile(const Str *path, const char *file, int line);
List *k_fs_ls(const Str *path, const char *file, int line);
void k_fs_write(const Str *path, const Str *content, const char *file, int line);
const Str *k_fs_read(const Str *path, const char *file, int line);
void k_fs_cd(const Str *path, const char *file, int line);
const Str *k_fs_cwd(const char *file, int line);
_Bool k_fs_exists(const Str *path, const char *file, int line);
_Bool k_fs_isdir(const Str *path, const char *file, int line);
void k_os_shutdown(const char *file, int line);
void k_os_reboot(const char *file, int line);
List *k_usb_devices(const char *file, int line);
void k_os_install(_Bool erase, _Bool alongside, _Bool bootloader, const char *file, int line);
const Str *k_os_grub_entry(const char *file, int line);
_Bool k_os_installed(const char *file, int line);
void k_screen_clear(const char *file, int line);
void k_screen_color(const Str *fg, const Str *bg, const char *file, int line);
void k_screen_move(i64 x, i64 y, const char *file, int line);
void k_screen_put(i64 x, i64 y, const Str *s, const char *file, int line);
i64 k_screen_width(const char *file, int line);
i64 k_screen_height(const char *file, int line);
i64 k_screen_x(const char *file, int line);
i64 k_screen_y(const char *file, int line);
void k_screen_cursor(_Bool visible, const char *file, int line);
const Str *k_keyboard_key(const char *file, int line);
const Str *k_keyboard_poll(const char *file, int line);
i64 k_mouse_x(const char *file, int line);
i64 k_mouse_y(const char *file, int line);
_Bool k_mouse_left(const char *file, int line);
_Bool k_mouse_right(const char *file, int line);
_Bool k_mouse_middle(const char *file, int line);
void mouse_bounds(int width, int height, int cell_x, int cell_y);
void k_gui_fps(i64 limit, const char *file, int line);
void k_gui_start(i64 width, i64 height, const char *file, int line);
void k_gui_stop(const char *file, int line);
void k_gui_clear(i64 color, const char *file, int line);
void k_gui_pixel(i64 x, i64 y, i64 color, const char *file, int line);
void k_gui_rect(i64 x, i64 y, i64 w, i64 h, i64 color, const char *file, int line);
void k_gui_line(i64 x0, i64 y0, i64 x1, i64 y1, i64 color, const char *file, int line);
void k_gui_circle(i64 x, i64 y, i64 r, i64 color, const char *file, int line);
void k_gui_text(i64 x, i64 y, const Str *s, i64 color, i64 scale, const char *file, int line);
i64 k_gui_text_width(const Str *s, i64 scale, const char *file, int line);
i64 k_gui_text_height(i64 scale, const char *file, int line);
void k_gui_font(const Str *path, const char *file, int line);
i64 k_gui_get(i64 x, i64 y, const char *file, int line);
i64 k_gui_rgb(i64 r, i64 g, i64 b, const char *file, int line);
void k_gui_frame(i64 x, i64 y, i64 w, i64 h, i64 color, const char *file, int line);
void k_gui_triangle(i64 x0, i64 y0, i64 x1, i64 y1, i64 x2, i64 y2, i64 color, const char *file, int line);
void k_gui_ring(i64 x, i64 y, i64 r, i64 color, const char *file, int line);
void k_gui_sprite(i64 x, i64 y, const List *rows, i64 color, i64 scale, const char *file, int line);
void k_gui_image(i64 x, i64 y, const Str *path, const char *file, int line);
void k_gui_show(const char *file, int line);
i64 k_gui_width(const char *file, int line);
i64 k_gui_height(const char *file, int line);
void k_sound_beep(i64 freq, i64 ms, const char *file, int line);
void k_sound_play(const Str *path, const char *file, int line);
const Str *k_http_get(const Str *url, const char *file, int line);
const Str *k_http_post(const Str *url, const Str *body, const char *file, int line);
void k_tasks_spawn(void (*fn)(void *), void *arg, const char *file, int line);
void k_tasks_run(const char *file, int line);
void k_tasks_pause(const char *file, int line);
double k_math_sin(double x, const char *file, int line);
double k_math_cos(double x, const char *file, int line);
double k_math_tan(double x, const char *file, int line);
double k_math_atan(double x, const char *file, int line);
double k_math_asin(double x, const char *file, int line);
double k_math_acos(double x, const char *file, int line);
double k_math_sqrt(double x, const char *file, int line);
double k_math_exp(double x, const char *file, int line);
double k_math_log2(double x, const char *file, int line);
double k_math_log10(double x, const char *file, int line);
double k_math_fabs(double x, const char *file, int line);
double k_math_degrees(double x, const char *file, int line);
double k_math_radians(double x, const char *file, int line);
double k_math_atan2(double a, double b, const char *file, int line);
double k_math_hypot(double a, double b, const char *file, int line);
double k_math_pow(double a, double b, const char *file, int line);
double k_math_fmod(double a, double b, const char *file, int line);
double k_math_log(double x, double base, const char *file, int line);
_Bool k_math_isnan(double x, const char *file, int line);
_Bool k_math_isinf(double x, const char *file, int line);
_Bool k_math_isfinite(double x, const char *file, int line);
i64 k_math_trunc(double x, const char *file, int line);
i64 k_math_floor(double x, const char *file, int line);
i64 k_math_ceil(double x, const char *file, int line);
i64 k_math_isqrt(i64 n, const char *file, int line);
i64 k_math_factorial(i64 n, const char *file, int line);
i64 k_math_gcd(i64 a, i64 b, const char *file, int line);
i64 k_math_lcm(i64 a, i64 b, const char *file, int line);
void k_random_seed(i64 n, const char *file, int line);
double k_random_random(const char *file, int line);
double k_random_uniform(double a, double b, const char *file, int line);
i64 k_random_randint(i64 a, i64 b, const char *file, int line);
i64 k_random_randrange(i64 start, i64 stop, i64 step, const char *file, int line);
u64 k_random_choice(const List *l, const char *file, int line);
const Str *k_random_letter(const Str *s, const char *file, int line);
void k_random_shuffle(List *l, const char *file, int line);
List *k_random_sample(const List *l, i64 k, const char *file, int line);
void py_run(const Str *path, const char *file, int line); /* load and run a .bin */

/* ----- what compiled code does constantly, kept inline ----- */
static inline void py_need(_Bool set, const char *name, const char *file, int line) {
    if (!set) py_fail("NameError", name, file, line);
}
extern u8 py_stack[];
static inline void py_enter(const char *file, int line) {
    /* Stop before the stack runs into other memory, keeping room to report it. */
    u8 *low = py_state.stack ? py_state.stack : py_stack;
    if (++py_state.depth > 1000 || (u8 *)__builtin_frame_address(0) < low + 16384) py_fail("RecursionError", "maximum recursion depth exceeded", file, line);
}
static inline void py_leave(void) { py_state.depth--; }
void py_grow(List *l, const char *file, int line);
static inline void py_append(List *l, u64 v, const char *file, int line) {
    if (l->len == l->cap) py_grow(l, file, line);
    l->items[l->len++] = v;
}
static inline u64 py_get(const List *l, i64 i, const char *file, int line) {
    if (i < 0) i += l->len;
    if ((u64)i >= (u64)l->len) py_fail("IndexError", "list index out of range", file, line);
    return l->items[i];
}

/* ----- integer maths with Python's rules ----- */
#define OVERFLOW py_fail("OverflowError", "integer does not fit in 64 bits", file, line)
static inline i64 py_add(i64 a, i64 b, const char *file, int line) { i64 r; if (__builtin_add_overflow(a, b, &r)) OVERFLOW; return r; }
static inline i64 py_sub(i64 a, i64 b, const char *file, int line) { i64 r; if (__builtin_sub_overflow(a, b, &r)) OVERFLOW; return r; }
static inline i64 py_mul(i64 a, i64 b, const char *file, int line) { i64 r; if (__builtin_mul_overflow(a, b, &r)) OVERFLOW; return r; }
#define PY_ZERO py_fail("ZeroDivisionError", "division by zero", file, line)
static inline i64 py_div(i64 a, i64 b, const char *file, int line) {
    if (!b) PY_ZERO;
    if (b == -1) return py_sub(0, a, file, line);
    i64 q = a / b;
    return (a % b && (a < 0) != (b < 0)) ? q - 1 : q;
}
static inline i64 py_mod(i64 a, i64 b, const char *file, int line) {
    if (!b) PY_ZERO;
    if (b == -1) return 0;
    i64 r = a % b;
    return (r && (r < 0) != (b < 0)) ? r + b : r;
}
static inline i64 py_pow(i64 a, i64 b, const char *file, int line) {
    if (b < 0) py_fail("ValueError", "negative exponents need a float", file, line);
    i64 r = 1;
    while (b) {
        if (b & 1) r = py_mul(r, a, file, line);
        if (b >>= 1) a = py_mul(a, a, file, line);
    }
    return r;
}
static inline i64 py_shl(i64 a, i64 b, const char *file, int line) {
    if (b < 0) py_fail("ValueError", "negative shift count", file, line);
    if (!a) return 0;
    if (b > 62) OVERFLOW;
    return py_mul(a, 1LL << b, file, line);
}
static inline i64 py_shr(i64 a, i64 b, const char *file, int line) {
    if (b < 0) py_fail("ValueError", "negative shift count", file, line);
    return a >> (b > 63 ? 63 : b);
}
#undef OVERFLOW
#undef PY_ZERO

/* Attribute access on an object that may be None. */
static inline void *py_obj(const void *p, const char *message, const char *file, int line) {
    if (!p) py_fail("AttributeError", message, file, line);
    return (void *)p;
}

/* ----- graphics ----- */
extern const u8 py_font[95][16];
extern void (*py_draw_char)(char); /* set while graphics are on: print() draws with it */
extern u32 py_file_changes;        /* goes up whenever a file or the current folder changes */
void *py_alloc_pixels(i64 n, const char *file, int line); /* never searched for pointers */
u32 *py_picture(const Str *data, int *w, int *h, const char *file, int line); /* a PNG or BMP as 0xAARRGGBB */
void k_gui_clear(i64 color, const char *file, int line);
void k_gui_show(const char *file, int line);
