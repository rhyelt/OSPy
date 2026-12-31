/* The controllers from before USB 3: EHCI for fast devices, with OHCI or UHCI beside it
   for slow ones. Each transfer is set up, run and waited for. */
#include "usb.h"
#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"
#endif

static u32 read32(volatile u8 *at) { return *(volatile u32 *)at; }
static void write32(volatile u8 *at, u32 v) { *(volatile u32 *)at = v; }
static int wait_for(volatile u8 *at, u32 mask, u32 want, u32 ms) {
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end;)
        if ((read32(at) & mask) == want) return 1;
    return 0;
}
static u32 low(const void *p) { return (u32)physical(p); }

/* Gives a device its address: from then on it answers to that. */
static int set_address(Device *d) {
    static u8 next;
    next = next % 126 + 1;
    d->address = 0;
    if (!d->host->ops->control(d, 0x00 | 5 << 8 | (u64)next << 16, 0, 0)) return 0;
    d->address = next;
    usb_pause(10000);
    return 1;
}
/* A stalled bulk endpoint starts again from the beginning. */
static void unstall(Device *d, Endpoint *e) {
    d->host->ops->control(d, 2 | 1 << 8 | (u64)e->number << 32, 0, 0);
    e->toggle = 0;
}
static int endpoints_ready(Device *d) {
    d->in.toggle = d->out.toggle = 0;
    return 1;
}

/* ================= EHCI ================= */
/* 64 bytes. Not itself marked aligned: inside a queue head it sits 16 bytes in. */
typedef struct { volatile u32 next, alternate, token, buffer[5], high[5]; u32 unused[3]; } Qtd;
typedef struct { volatile u32 link, chars, caps, current; Qtd overlay; } __attribute__((aligned(32))) Qh;
typedef struct {
    volatile u8 *cap, *op;
    Qh *head, *work;
    Qtd *qtd;           /* three */
    u32 *frames;
    Qh *listening[16];
} Ehci;
#define E_QH(d) ((Qh *)(d)->memory)
#define E_QTD(d) ((Qtd *)((d)->memory + 256))

static void qtd_fill(Qtd *q, int pid, int toggle, const void *data, u32 length) {
    memset(q, 0, sizeof *q);
    q->next = q->alternate = 1;
    u32 at = low(data);
    q->buffer[0] = at;
    for (int i = 1; i < 5; i++) q->buffer[i] = (at & ~4095u) + 4096 * i;
    q->token = 0x80 | (u32)pid << 8 | 3 << 10 | length << 16 | (u32)toggle << 31;
}
static void qh_fill(Qh *q, const Device *d, u8 endpoint, int packet, int control) {
    int speed = d->speed == LOW ? 1 : d->speed == FULL ? 0 : 2;
    q->chars = (u32)d->address | (u32)(endpoint & 15) << 8 | (u32)speed << 12 | 1 << 14 | (u32)packet << 16 | (control && speed != 2 ? 1u << 27 : 0);
    q->caps = 1u << 30 | (speed != 2 ? (u32)d->tt_address << 16 | (u32)d->tt_port << 23 : 0);
}
/* Runs the chain that starts at `first`; 1 once `last` is done without error. */
static int e_run(Ehci *h, Qtd *first, Qtd *last, u32 ms) {
    h->work->overlay.next = low(first);
    h->work->overlay.alternate = 1;
    h->work->overlay.token = 0;
    h->work->current = 0;
    h->work->link = low(h->head) | 2;
    h->head->link = low(h->work) | 2;
    barrier();
    write32(h->op, read32(h->op) | 0x20); /* the schedule runs */
    int ok = 0;
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end;) {
        barrier();
        if (h->work->overlay.token & 0x40) break; /* halted */
        if (!(last->token & 0x80)) {
            ok = !(last->token & 0x40);
            break;
        }
    }
    write32(h->op, read32(h->op) & ~0x20u);
    wait_for(h->op + 4, 0x8000, 0, 100);
    return ok;
}
static int e_control(Device *d, u64 setup, void *data, int length) {
    Ehci *h = d->host->state;
    static u64 request __attribute__((aligned(32)));
    request = setup;
    int in = setup & 0x80;
    Qtd *q = h->qtd;
    qtd_fill(&q[0], 2, 0, &request, 8);
    qtd_fill(&q[1], in ? 1 : 0, 1, data, length);
    qtd_fill(&q[2], length && in ? 0 : 1, 1, 0, 0);
    q[0].next = low(length ? &q[1] : &q[2]);
    q[1].next = q[1].alternate = low(&q[2]); /* short data still goes on to the status stage */
    qh_fill(h->work, d, 0, d->control_packet, 1);
    return e_run(h, &q[0], &q[2], 2000);
}
static int e_bulk(Device *d, int out, void *data, u32 length) {
    Ehci *h = d->host->state;
    Endpoint *e = out ? &d->out : &d->in;
    for (u8 *at = data; length;) {
        u32 n = length < 16384 ? length : 16384;
        qtd_fill(h->qtd, out ? 0 : 1, e->toggle, at, n);
        qh_fill(h->work, d, e->number, e->packet, 0);
        if (!e_run(h, h->qtd, h->qtd, 10000)) {
            if (h->work->overlay.token & 0x40) unstall(d, e);
            return 0;
        }
        e->toggle = h->work->overlay.token >> 31;
        if ((h->qtd->token >> 16 & 0x7FFF) != 0) break; /* a short answer ends it */
        at += n;
        length -= n;
    }
    return 1;
}
/* Puts the keyboards' and mice's queues where the controller looks every millisecond. */
static void e_relink(Ehci *h) {
    write32(h->op, read32(h->op) & ~0x10u);
    wait_for(h->op + 4, 0x4000, 0, 100);
    u32 next = 1;
    for (int i = 0; i < 16; i++)
        if (h->listening[i]) {
            h->listening[i]->link = next;
            next = low(h->listening[i]) | 2;
        }
    for (int i = 0; i < 1024; i++) h->frames[i] = next;
    barrier();
    write32(h->op, read32(h->op) | 0x10);
}
static void e_arm(Device *d) {
    Qtd *q = E_QTD(d);
    qtd_fill(q, 1, d->in.toggle, d->report, 8);
    barrier();
    E_QH(d)->overlay.next = low(q);
    E_QH(d)->overlay.token &= 0x80000000;
}
static void e_listen(Device *d) {
    Ehci *h = d->host->state;
    Qh *q = E_QH(d);
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == q) { e_arm(d); return; }
    memset(q, 0, sizeof *q);
    qh_fill(q, d, d->in.number, d->in.packet, 0);
    q->caps |= 0x01 | (d->speed != HIGH ? 0x1C00 : 0); /* when in each millisecond */
    q->overlay.alternate = 1;
    q->overlay.next = 1;
    e_arm(d);
    for (int i = 0; i < 16; i++)
        if (!h->listening[i]) { h->listening[i] = q; break; }
    e_relink(h);
}
static int e_heard(Device *d) {
    barrier();
    u32 token = E_QTD(d)->token;
    if (token & 0x80) return -1;
    if (token & 0x40) { E_QH(d)->overlay.token = 0; return 0; }
    d->in.toggle = E_QH(d)->overlay.token >> 31;
    return 8 - (token >> 16 & 0x7FFF);
}
static void e_forget(Device *d) {
    Ehci *h = d->host->state;
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == E_QH(d)) {
            h->listening[i] = 0;
            e_relink(h);
        }
}
static volatile u8 *e_port(Ehci *h, int p) { return h->op + 0x44 + 4 * p; }
static int e_port_state(Controller *c, int p) {
    volatile u8 *r = e_port(c->state, p);
    u32 v = read32(r);
    if (v & 2) write32(r, (v & ~0x2Au) | 2);
    if (v & 0x2000) return 0; /* handed to the slower controller */
    return (v & 1) | (v & 2);
}
static int e_port_reset(Controller *c, int p) {
    volatile u8 *r = e_port(c->state, p);
    u32 v = read32(r) & ~0x2Au;
    if ((v >> 10 & 3) == 1) { write32(r, v | 0x2000); return 0; } /* a low speed device */
    write32(r, (v & ~4u) | 0x100);
    usb_pause(50000);
    write32(r, read32(r) & ~0x12Au);
    wait_for(r, 0x100, 0, 100);
    usb_pause(10000);
    if (read32(r) & 4) return HIGH;
    write32(r, (read32(r) & ~0x2Au) | 0x2000); /* full speed */
    return 0;
}
static const Ops ehci_ops = {e_port_state, e_port_reset, set_address, e_control, endpoints_ready, e_bulk, e_listen, e_heard, e_forget};

static void ehci(u32 device) {
    Ehci *h = usb_take(sizeof(Ehci), 64);
    if (!h || !(h->cap = pci_memory(device, 0x10))) return;
    h->op = h->cap + (read32(h->cap) & 0xFF);
    h->head = usb_take(sizeof(Qh), 128);
    h->work = usb_take(sizeof(Qh), 128);
    h->qtd = usb_take(3 * sizeof(Qtd), 64);
    h->frames = usb_take(4096, 4096);
    if (!h->head || !h->work || !h->qtd || !h->frames) return;
    /* Ask the firmware to let go. */
    u32 legacy = read32(h->cap + 8) >> 8 & 0xFF;
    if (legacy) {
        pci_set(device, legacy, pci_get(device, legacy) | 1u << 24);
        for (int i = 0; i < 500 && (pci_get(device, legacy) & 1u << 16); i++) usb_pause(1000);
        pci_set(device, legacy + 4, 0);
    }
    write32(h->op, read32(h->op) & ~1u);
    wait_for(h->op + 4, 0x1000, 0x1000, 100);
    write32(h->op, 2);
    if (!wait_for(h->op, 2, 0, 500)) return;
    h->head->link = low(h->head) | 2;
    h->head->chars = 1 << 15; /* the head of the list */
    h->head->overlay.next = h->head->overlay.alternate = 1;
    h->head->overlay.token = 0x40;
    for (int i = 0; i < 1024; i++) h->frames[i] = 1;
    write32(h->op + 0x10, 0); /* the upper half of every address */
    write32(h->op + 0x14, low(h->frames));
    write32(h->op + 0x18, low(h->head));
    barrier();
    write32(h->op, 1 | 8 << 16);
    write32(h->op + 0x40, 1); /* all ports are ours first */
    if (!wait_for(h->op + 4, 0x1000, 0, 100)) return;
    Controller c = {&ehci_ops, read32(h->cap + 4) & 15, h};
    for (int p = 0; p < c.ports; p++) write32(e_port(h, p), (read32(e_port(h, p)) & ~0x2Au) | 0x1000); /* power */
    usb_add(&c);
}

/* ================= OHCI ================= */
typedef struct { volatile u32 control, tail, head, next; } __attribute__((aligned(16))) Ed;
typedef struct { volatile u32 control, buffer, next, end; } __attribute__((aligned(16))) Td;
typedef struct {
    volatile u8 *r;
    volatile u32 *hcca;
    Ed *work, *bulk;
    Td *td;             /* four: three used and the end */
    Ed *listening[16];
} Ohci;
#define O_ED(d) ((Ed *)(d)->memory)
#define O_TD(d) ((Td *)((d)->memory + 64))  /* two */

static void td_fill(Td *t, int pid, int toggle, const void *data, u32 length, Td *next) {
    t->control = 1u << 18 | (u32)pid << 19 | 7u << 21 | (u32)toggle << 24 | 0xFu << 28; /* short is fine */
    t->buffer = length ? low(data) : 0;
    t->end = length ? low(data) + length - 1 : 0;
    t->next = low(next);
}
static u32 ed_control(const Device *d, u8 endpoint, int packet) {
    return (u32)d->address | (u32)(endpoint & 15) << 7 | (d->speed == LOW ? 1u << 13 : 0) | (u32)packet << 16;
}
/* Runs `count` descriptors; the one after them is where the queue stops. */
static int o_run(Ohci *h, Ed *e, u32 control, int count, int *toggle, u32 ms) {
    e->control = 1 << 14; /* skip while it is being changed */
    barrier();
    usb_pause(1000);
    e->head = low(&h->td[0]) | (u32)*toggle << 1;
    e->tail = low(&h->td[count]);
    barrier();
    e->control = control;
    write32(h->r + (e == h->bulk ? 0x2C : 0x24), 0);
    write32(h->r + 0x08, e == h->bulk ? 4 : 2); /* there is work in that list */
    int ok = 0;
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end;) {
        barrier();
        if (e->head & 1) break; /* halted */
        if ((e->head & ~15u) == e->tail) { ok = 1; break; }
    }
    *toggle = e->head >> 1 & 1;
    if (!ok) e->control = 1 << 14;
    return ok;
}
static int o_control(Device *d, u64 setup, void *data, int length) {
    Ohci *h = d->host->state;
    static u64 request __attribute__((aligned(16)));
    request = setup;
    int in = setup & 0x80, n = 0, toggle = 0;
    Td *t = h->td;
    td_fill(&t[0], 0, 2, &request, 8, &t[1]), n++;
    if (length) td_fill(&t[n], in ? 2 : 1, 3, data, length, &t[n + 1]), n++;
    td_fill(&t[n], length && in ? 1 : 2, 3, 0, 0, &t[n + 1]), n++;
    return o_run(h, h->work, ed_control(d, 0, d->control_packet), n, &toggle, 2000);
}
static int o_bulk(Device *d, int out, void *data, u32 length) {
    Ohci *h = d->host->state;
    Endpoint *e = out ? &d->out : &d->in;
    for (u8 *at = data; length;) {
        /* At most 32 packets a time: QEMU stops a controller that is given more. */
        u32 most = 32 * e->packet < 4096 ? 32 * e->packet : 4096;
        u32 n = length < most ? length : most;
        int toggle = e->toggle;
        td_fill(&h->td[0], out ? 1 : 2, 0, at, n, &h->td[1]);
        if (!o_run(h, h->bulk, ed_control(d, e->number, e->packet), 1, &toggle, 10000)) {
            if (h->bulk->head & 1) unstall(d, e);
            return 0;
        }
        e->toggle = toggle;
        if (h->td[0].buffer) break; /* a short answer ends it */
        at += n;
        length -= n;
    }
    return 1;
}
static void o_relink(Ohci *h) {
    u32 next = 0;
    write32(h->r + 0x04, read32(h->r + 0x04) & ~4u);
    usb_pause(2000);
    for (int i = 0; i < 16; i++)
        if (h->listening[i]) {
            h->listening[i]->next = next;
            next = low(h->listening[i]);
        }
    for (int i = 0; i < 32; i++) h->hcca[i] = next;
    barrier();
    write32(h->r + 0x04, read32(h->r + 0x04) | 4);
}
/* The queue holds one descriptor and the end; the two swap places each time. */
static void o_arm(Device *d, int which) {
    Ed *e = O_ED(d);
    Td *t = O_TD(d);
    td_fill(&t[which], 2, 0, d->report, 8, &t[!which]);
    barrier();
    e->tail = low(&t[!which]);
}
static void o_listen(Device *d) {
    Ohci *h = d->host->state;
    Ed *e = O_ED(d);
    Td *t = O_TD(d);
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == e) { o_arm(d, (e->head & ~15u) == low(&t[1])); return; }
    memset(e, 0, sizeof *e);
    e->head = low(&t[0]) | (u32)d->in.toggle << 1;
    e->control = ed_control(d, d->in.number, d->in.packet);
    o_arm(d, 0);
    for (int i = 0; i < 16; i++)
        if (!h->listening[i]) { h->listening[i] = e; break; }
    o_relink(h);
}
static int o_heard(Device *d) {
    Ed *e = O_ED(d);
    Td *t = O_TD(d);
    barrier();
    if (e->head & 1) { e->head &= ~1u; return 0; }
    if ((e->head & ~15u) != e->tail) return -1;
    Td *done = &t[e->tail == low(&t[0])];
    return done->buffer ? (int)(done->buffer - low(d->report)) : 8;
}
static void o_forget(Device *d) {
    Ohci *h = d->host->state;
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == O_ED(d)) {
            h->listening[i] = 0;
            o_relink(h);
        }
}
static int o_port_state(Controller *c, int p) {
    volatile u8 *r = ((Ohci *)c->state)->r + 0x54 + 4 * p;
    u32 v = read32(r);
    if (v & 1 << 16) write32(r, 1 << 16);
    return (v & 1) | (v >> 16 & 1) << 1;
}
static int o_port_reset(Controller *c, int p) {
    volatile u8 *r = ((Ohci *)c->state)->r + 0x54 + 4 * p;
    write32(r, 1 << 4);
    if (!wait_for(r, 1 << 20, 1 << 20, 200)) return 0;
    write32(r, 1 << 20);
    usb_pause(10000);
    return read32(r) & 2 ? read32(r) & 0x200 ? LOW : FULL : 0;
}
static const Ops ohci_ops = {o_port_state, o_port_reset, set_address, o_control, endpoints_ready, o_bulk, o_listen, o_heard, o_forget};

static void ohci(u32 device) {
    Ohci *h = usb_take(sizeof(Ohci), 64);
    if (!h || !(h->r = pci_memory(device, 0x10))) return;
    h->hcca = usb_take(256, 256);
    h->work = usb_take(sizeof(Ed), 16);
    h->bulk = usb_take(sizeof(Ed), 16);
    h->td = usb_take(4 * sizeof(Td), 64);
    if (!h->hcca || !h->work || !h->bulk || !h->td) return;
    if (read32(h->r + 0x04) & 0x100) { /* the firmware has it: ask for it */
        write32(h->r + 0x08, 8);
        wait_for(h->r + 0x04, 0x100, 0, 500);
    }
    write32(h->r + 0x14, 0xFFFFFFFF); /* no interrupts */
    write32(h->r + 0x08, 1);          /* reset */
    if (!wait_for(h->r + 0x08, 1, 0, 100)) return;
    h->work->control = h->bulk->control = 1 << 14;
    write32(h->r + 0x18, low((const void *)h->hcca));
    write32(h->r + 0x20, low(h->work));
    write32(h->r + 0x28, low(h->bulk));
    write32(h->r + 0x34, 0xA7782EDF); /* the frame's timing */
    write32(h->r + 0x40, 0x2A2F);
    write32(h->r + 0x04, 0x80 | 0x20 | 0x10 | 0x04 | 3); /* running, all three lists */
    write32(h->r + 0x50, 0x10000); /* power */
    Controller c = {&ohci_ops, read32(h->r + 0x48) & 0xFF, h};
    if (c.ports > 15) c.ports = 15;
    for (int p = 0; p < c.ports; p++) write32(h->r + 0x54 + 4 * p, 0x100);
    usb_add(&c);
}

/* ================= UHCI ================= */
#if defined(__x86_64__) || defined(__i386__)
typedef struct { volatile u32 link, control, token, buffer; } __attribute__((aligned(16))) Utd;
typedef struct { volatile u32 link, element; } __attribute__((aligned(16))) Uqh;
#define UTDS 66
typedef struct {
    u16 io;
    u32 *frames;
    Uqh *work;
    Utd *td;
    Uqh *listening[16];
} Uhci;
#define U_QH(d) ((Uqh *)(d)->memory)
#define U_TD(d) ((Utd *)((d)->memory + 64))

static void u_fill(Utd *t, const Device *d, u8 endpoint, int pid, int toggle, const void *data, u32 length) {
    t->control = 1u << 23 | 3u << 27 | (d->speed == LOW ? 1u << 26 : 0) | (pid == 0x69 ? 1u << 29 : 0);
    t->token = (u32)pid | (u32)d->address << 8 | (u32)(endpoint & 15) << 15 | (u32)toggle << 19 | ((length - 1) & 0x7FF) << 21;
    t->buffer = low(data);
    t->link = 1;
}
static u32 u_length(const Utd *t) { return (t->control + 1) & 0x7FF; }
static u32 u_wanted(const Utd *t) { return ((t->token >> 21) + 1) & 0x7FF; }
/* Runs td[from..count). Returns 0 on failure, 1 when all went, 2 after a short answer at *stop. */
static int u_run(Uhci *h, int from, int count, int *stop, u32 ms) {
    for (int i = from; i < count; i++) h->td[i].link = i + 1 < count ? low(&h->td[i + 1]) | 4 : 1;
    barrier();
    h->work->element = low(&h->td[from]);
    int result = 0, at = from;
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end && !result;) {
        barrier();
        if (h->td[at].control & 1u << 23) continue; /* still waiting */
        if (h->td[at].control & 1u << 22) break;    /* stalled or failed */
        *stop = at;
        if (u_length(&h->td[at]) < u_wanted(&h->td[at])) result = 2;
        else if (++at == count) result = 1;
    }
    h->work->element = 1;
    usb_pause(1000); /* let the controller move off the old descriptors */
    return result;
}
static int u_control(Device *d, u64 setup, void *data, int length) {
    Uhci *h = d->host->state;
    static u64 request __attribute__((aligned(16)));
    request = setup;
    int in = setup & 0x80, n = 0, packet = d->control_packet, stop = 0;
    u_fill(&h->td[n++], d, 0, 0x2D, 0, &request, 8);
    for (int done = 0; done < length && n < UTDS - 1; done += packet) {
        int some = length - done < packet ? length - done : packet;
        u_fill(&h->td[n], d, 0, in ? 0x69 : 0xE1, n & 1, (u8 *)data + done, some), n++;
    }
    u_fill(&h->td[n], d, 0, length && in ? 0xE1 : 0x69, 1, 0, 0), n++;
    int result = u_run(h, 0, n, &stop, 2000);
    if (result == 2 && stop < n - 1) result = u_run(h, n - 1, n, &stop, 2000); /* the status stage */
    return result != 0;
}
static int u_bulk(Device *d, int out, void *data, u32 length) {
    Uhci *h = d->host->state;
    Endpoint *e = out ? &d->out : &d->in;
    for (u8 *at = data; length;) {
        int n = 0, stop = 0, toggle = e->toggle;
        u32 queued = 0;
        for (; queued < length && n < 32; n++, toggle ^= 1) {
            u32 some = length - queued < e->packet ? length - queued : e->packet;
            u_fill(&h->td[n], d, e->number, out ? 0xE1 : 0x69, toggle, at + queued, some);
            queued += some;
        }
        int result = u_run(h, 0, n, &stop, 10000);
        if (!result) { unstall(d, e); return 0; }
        e->toggle = ((h->td[stop].token >> 19) & 1) ^ 1;
        if (result == 2) break;
        at += queued;
        length -= queued;
    }
    return 1;
}
static void u_relink(Uhci *h) {
    u32 next = low(h->work) | 2;
    for (int i = 0; i < 16; i++)
        if (h->listening[i]) {
            h->listening[i]->link = next;
            next = low(h->listening[i]) | 2;
        }
    barrier();
    for (int i = 0; i < 1024; i++) h->frames[i] = next;
}
static void u_arm(Device *d) {
    Utd *t = U_TD(d);
    u_fill(t, d, d->in.number, 0x69, d->in.toggle, d->report, 8);
    barrier();
    U_QH(d)->element = low(t);
}
static void u_listen(Device *d) {
    Uhci *h = d->host->state;
    Uqh *q = U_QH(d);
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == q) { u_arm(d); return; }
    q->element = 1;
    u_arm(d);
    for (int i = 0; i < 16; i++)
        if (!h->listening[i]) { h->listening[i] = q; break; }
    u_relink(h);
}
static int u_heard(Device *d) {
    barrier();
    Utd *t = U_TD(d);
    if (t->control & 1u << 23) return -1;
    if (t->control & 1u << 22) return 0;
    d->in.toggle ^= 1;
    return u_length(t);
}
static void u_forget(Device *d) {
    Uhci *h = d->host->state;
    for (int i = 0; i < 16; i++)
        if (h->listening[i] == U_QH(d)) {
            h->listening[i] = 0;
            u_relink(h);
            usb_pause(2000);
        }
}
static int u_port_state(Controller *c, int p) {
    u16 io = ((Uhci *)c->state)->io + 0x10 + 2 * p, v = inw(io);
    if (v & 2) outw(io, (v & ~0x0A) | 2);
    return (v & 1) | (v & 2);
}
static int u_port_reset(Controller *c, int p) {
    u16 io = ((Uhci *)c->state)->io + 0x10 + 2 * p;
    outw(io, 0x200);
    usb_pause(50000);
    outw(io, 0);
    usb_pause(1000);
    for (int i = 0; i < 10; i++) {
        u16 v = inw(io);
        if (!(v & 1)) return 0;
        if (v & 0x0A) outw(io, v);          /* clear the "changed" flags */
        else if (v & 4) return usb_pause(10000), v & 0x100 ? LOW : FULL;
        else outw(io, 4);                   /* enable */
        usb_pause(10000);
    }
    return 0;
}
static const Ops uhci_ops = {u_port_state, u_port_reset, set_address, u_control, endpoints_ready, u_bulk, u_listen, u_heard, u_forget};

static void uhci(u32 device) {
    Uhci *h = usb_take(sizeof(Uhci), 64);
    u32 bar = pci_get(device, 0x20);
    if (!h || !(bar & 1)) return;
    h->io = bar & ~31u;
    h->frames = usb_take(4096, 4096);
    h->work = usb_take(sizeof(Uqh), 16);
    h->td = usb_take(UTDS * sizeof(Utd), 16);
    if (!h->frames || !h->work || !h->td) return;
    pci_set(device, 0x04, pci_get(device, 0x04) | 5);
    pci_set(device, 0xC0, 0x8F00 | 0x2000); /* stop the firmware's emulation */
    outw(h->io, 2); /* reset */
    for (int i = 0; i < 100 && (inw(h->io) & 2); i++) usb_pause(1000);
    outw(h->io + 4, 0); /* no interrupts */
    h->work->link = 1;
    h->work->element = 1;
    u_relink(h);
    outl(h->io + 8, low(h->frames));
    outw(h->io + 6, 0);
    outw(h->io, 0xC1); /* run */
    Controller c = {&uhci_ops, 2, h};
    usb_add(&c);
}
#endif

void oldusb_start(void) {
    /* The fast controllers first: they hand slow devices to the others. */
    for (u32 d = 0; (d = pci_next(0x0C0320, d));) ehci(d);
    for (u32 d = 0; (d = pci_next(0x0C0310, d));) ohci(d);
#if defined(__x86_64__) || defined(__i386__)
    for (u32 d = 0; (d = pci_next(0x0C0300, d));) uhci(d);
#endif
}
