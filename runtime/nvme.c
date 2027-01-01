/* NVMe drives, polled: one controller, its first namespace, one command at a time. */
#include "usb.h"
#include "disk.h"

#define ENTRIES 8
typedef struct { u32 command, space; u64 unused, metadata, first, second; u32 arg[6]; } Command;
typedef struct { u32 result, unused; u16 head, queue, id, status; } Done;
typedef struct { Command *send; volatile Done *done; u32 tail, head, phase; int number; } Queue;

/* Two queues of each kind, what identify returns, and a list of pages. Each starts on a page. */
__attribute__((section(".heap"), aligned(4096))) static u8 pages[6][4096];
static volatile u8 *card;
static u32 stride, space, most;
static Queue admin, io;

static volatile u32 *reg(u32 offset) { return (volatile u32 *)(card + offset); }
static u64 address(const void *p) { return (__UINTPTR_TYPE__)p; }

static int submit(Queue *q, Command c) {
    if (!card) return 0;
    q->send[q->tail] = c;
    q->tail = (q->tail + 1) % ENTRIES;
    __asm__ volatile("" : : : "memory");
    *reg(0x1000 + 2 * q->number * stride) = q->tail;
    for (u64 end = hw_us() + 10000000; (q->done[q->head].status & 1) != q->phase;)
        if (hw_us() > end) { card = 0; return 0; } /* a late answer would be taken for the next one's */
    int ok = !(q->done[q->head].status >> 1);
    q->head = (q->head + 1) % ENTRIES;
    if (!q->head) q->phase ^= 1;
    *reg(0x1000 + (2 * q->number + 1) * stride) = q->head;
    __asm__ volatile("" : : : "memory");
    return ok;
}

static int identify(u32 what, u32 name) {
    return submit(&admin, (Command){.command = 6, .space = name, .first = address(pages[4]), .arg = {what}});
}

static int ready(u32 wanted, u64 us) {
    for (u64 end = hw_us() + us; (*reg(0x1C) & 1) != wanted;)
        if (hw_us() > end || (wanted && (*reg(0x1C) & 2))) return 0;
    return 1;
}

/* The size in 512 byte sectors of the first drive; 0 if there is none that can be used. */
u64 nvme_find(void) {
    u32 device = pci_next(0x010802, 0);
    if (!device || !(card = pci_memory(device, 0x10))) return 0;
    u32 low = *reg(0), high = *reg(4);
    u64 patience = ((low >> 24) + 1) * 500000ULL;
    stride = 4 << (high & 15);
    if ((high >> 16 & 15) || (low & 0xFFFF) < ENTRIES - 1) goto none; /* needs pages over 4 KiB */
    *reg(0x14) &= ~1u;
    if (!ready(0, patience)) goto none;
    memset(pages, 0, sizeof pages);
    admin = (Queue){(Command *)pages[0], (volatile Done *)pages[1], 0, 0, 1, 0};
    io = (Queue){(Command *)pages[2], (volatile Done *)pages[3], 0, 0, 1, 1};
    *reg(0x24) = (ENTRIES - 1) << 16 | (ENTRIES - 1);
    *reg(0x28) = address(admin.send); *reg(0x2C) = address(admin.send) >> 32;
    *reg(0x30) = address(pages[1]); *reg(0x34) = address(pages[1]) >> 32;
    *reg(0x14) = 4 << 20 | 6 << 16 | 1; /* entry sizes, and on */
    if (!ready(1, patience)) goto none;
    if (!identify(1, 0)) goto none;
    u32 limit = pages[4][77]; /* the largest transfer, as a power of two pages */
    most = limit && limit < 4 ? 8u << limit : 128;
    space = identify(2, 0) ? *(u32 *)pages[4] : 1;
    if (!space || !identify(0, space)) goto none;
    u64 sectors = *(u64 *)pages[4];
    u32 format = *(u32 *)(pages[4] + 128 + 4 * (pages[4][26] & 15));
    if ((format >> 16 & 255) != 9 || (format & 0xFFFF)) goto none; /* only plain 512 byte sectors */
    submit(&admin, (Command){.command = 9, .arg = {7, 0}}); /* one queue is enough */
    if (!submit(&admin, (Command){.command = 5, .first = address(pages[3]), .arg = {(ENTRIES - 1) << 16 | 1, 1}})) goto none;
    if (!submit(&admin, (Command){.command = 1, .first = address(pages[2]), .arg = {(ENTRIES - 1) << 16 | 1, 1 << 16 | 1}})) goto none;
    return sectors;
none:
    card = 0;
    return 0;
}

/* `data` starts on a page and holds `count` sectors, at most 128. */
int nvme_io(u64 lba, u32 count, u8 *data, int writing) {
    u64 *list = (u64 *)pages[5];
    while (count) {
        u32 n = count < most ? count : most, bytes = n * 512;
        u64 second = 0;
        if (bytes > 8192) {
            for (u32 i = 1; i * 4096 < bytes; i++) list[i - 1] = address(data + i * 4096);
            second = address(list);
        } else if (bytes > 4096) second = address(data + 4096);
        if (!submit(&io, (Command){.command = writing ? 1 : 2, .space = space, .first = address(data), .second = second,
                                   .arg = {(u32)lba, (u32)(lba >> 32), n - 1}}))
            return 0;
        lba += n; count -= n; data += bytes; /* `most` is whole pages */
    }
    return 1;
}
void nvme_flush(void) { submit(&io, (Command){.command = 0, .space = space}); }
