/* Heap with a conservative mark-and-sweep garbage collector. */
#include "runtime.h"

#define HEAP (48 * 1024 * 1024)
#define GRAIN 16
#define UNITS (HEAP / GRAIN)
#define MARKS 65536

/* A PC's heap is chosen when it starts, so that the boot loader needs room for the code only.
   Elsewhere the memory of the machine is known and it is part of the kernel. */
#if defined(__x86_64__) || defined(__i386__)
extern u8 *hw_heap(u64 *bytes); /* cuts *bytes down to what there is */
static u8 *heap;
#else
__attribute__((section(".heap"), aligned(16))) static u8 heap[HEAP];
#endif
static u32 units = UNITS;
/* Collector tables live outside .bss so that they are not scanned as roots. */
__attribute__((section(".heap"))) static u8 starts[UNITS / 8];
__attribute__((section(".heap"))) static u32 marks[MARKS];
extern u8 py_stack[];
extern u8 _roots_start[], _roots_end[];

/* Every block: 16 byte header {size in units, state} then the data. */
typedef struct Block { u32 units, state; struct Block *next; } Block;
enum { FREE, USED, MARKED };
static Block *free_list;
static int ready, top_mark, overflowed;

static Block *block_at(u32 unit) { return (Block *)(heap + (u64)unit * GRAIN); }
static void set_start(u32 u) { starts[u / 8] |= 1 << (u % 8); }

typedef unsigned long word; /* the size of a pointer */
static void mark_word(word w) {
    if (w < (word)heap || w - (word)heap >= (u64)units * GRAIN) return;
    u32 u = (u32)((w - (word)heap) / GRAIN);
    while (!(starts[u / 8] & (1 << (u % 8)))) {
        if (!u) return;
        if (!starts[u / 8] && u >= 8) u = (u / 8) * 8 - 1; else u--;
    }
    Block *b = block_at(u);
    if (b->state != USED) return;
    b->state = MARKED;
    if (top_mark < MARKS) marks[top_mark++] = u; else overflowed = 1;
}

static void scan(const u8 *from, const u8 *to) {
    for (const word *p = (const word *)(((word)from + sizeof(word) - 1) & ~(word)(sizeof(word) - 1)); (const u8 *)(p + 1) <= to; p++) mark_word(*p);
}
/* Pixel buffers are marked so: searching megabytes of colors would be slow and keep garbage. */
#define PIXELS ((Block *)1)
static void trace(Block *b) {
    if (b->next != PIXELS) scan((u8 *)b + GRAIN, (u8 *)b + (u64)b->units * GRAIN);
}
static void drain(void) {
    while (top_mark) {
        u32 u = marks[--top_mark];
        Block *b = block_at(u);
        trace(b);
    }
}

/* kernel.tasks has stacks of its own, outside the roots. */
__attribute__((weak)) const u8 *py_scan_tasks(const u8 *here, void (*each)(const u8 *, const u8 *)) {
    (void)here; (void)each;
    return 0;
}

static void collect(void) {
    Ctx regs;
    py_setjmp(regs); /* puts callee-saved registers on the stack, which lives in .bss */
    scan((const u8 *)regs, (const u8 *)regs + sizeof regs);
    /* The part of the main stack below here is dead; old pointers there would keep garbage alive. */
    const u8 *here = (const u8 *)regs;
    const u8 *low = py_scan_tasks(here, scan); /* how deep the main stack is, if a task is running */
    if (low < py_stack || low > py_stack + (1 << 20)) low = 0; /* inside a generator: scan everything */
    if (here > py_stack && here < py_stack + (1 << 20)) low = here;
    if (low) {
        scan(_roots_start, py_stack);
        scan(low, _roots_end);
    } else scan(_roots_start, _roots_end);
    drain();
    while (overflowed) {
        overflowed = 0;
        for (u32 u = 0; u < units; u += block_at(u)->units)
            if (block_at(u)->state == MARKED) {
                trace(block_at(u));
                drain();
            }
    }
    /* Sweep, joining neighbouring free blocks. */
    free_list = 0;
    Block *last = 0, **tail = &free_list; /* kept in address order, so low space fills first */
    for (u32 u = 0; u < units;) {
        Block *b = block_at(u);
        u32 n = b->units;
        if (b->state == MARKED) { b->state = USED; last = 0; }
        else if (last) { last->units += n; starts[u / 8] &= ~(1 << (u % 8)); }
        else { b->state = FREE; b->next = 0; *tail = b; tail = &b->next; last = b; }
        u += n;
    }
}

/* From this size (64 KiB) blocks come from the top of the heap, away from the small ones
   that would otherwise be left scattered through the room they need. */
#define LARGE 4096

static void *take(u32 need) {
    Block **found = 0;
    for (Block **link = &free_list; *link; link = &(*link)->next) {
        if ((*link)->units < need) continue;
        found = link;
        if (need < LARGE) break;
    }
    if (!found) return 0;
    Block *b = *found;
    if (b->units >= need + 2) {
        u32 at = (u32)(((u8 *)b - heap) / GRAIN), left = b->units - need;
        if (need < LARGE) { /* the start of the block is used, the rest stays free */
            Block *rest = block_at(at + need);
            rest->units = left;
            rest->state = FREE;
            rest->next = b->next;
            set_start(at + need);
            *found = rest;
            b->units = need;
        } else { /* the end of it is used */
            b->units = left;
            b = block_at(at + left);
            b->units = need;
            set_start(at + left);
        }
    } else *found = b->next;
    b->state = USED;
    b->next = 0;
    u8 *data = (u8 *)b + GRAIN;
    __builtin_memset(data, 0, (__SIZE_TYPE__)(b->units - 1) * GRAIN);
    return data;
}

void *py_alloc(i64 n, const char *file, int line) {
    if (!ready) {
        for (u64 i = 0; i < sizeof starts; i++) starts[i] = 0;
#if defined(__x86_64__) || defined(__i386__)
        u64 bytes = HEAP;
        heap = hw_heap(&bytes);
        units = bytes / GRAIN;
#endif
        free_list = block_at(0);
        free_list->units = units;
        free_list->state = FREE;
        free_list->next = 0;
        set_start(0);
        ready = 1;
    }
    if (n >= 0 && n < (i64)units * GRAIN - GRAIN) {
        u32 need = (u32)((n + GRAIN - 1) / GRAIN) + 1;
        if (need < 2) need = 2;
        void *p = take(need);
        if (!p) { collect(); p = take(need); }
        if (p) return p;
    }
    py_fail("MemoryError", "out of memory", file, line);
}
void *py_alloc_pixels(i64 n, const char *file, int line) {
    u8 *p = py_alloc(n, file, line);
    ((Block *)(p - GRAIN))->next = PIXELS;
    return p;
}
