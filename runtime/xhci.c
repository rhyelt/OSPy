/* xHCI: the USB 3 controller, which runs slower devices too. */
#include "usb.h"

typedef struct { u64 data; u32 status, control; } Trb;
#define RING 64
typedef struct { Trb *trb; int at, cycle; } Ring;

typedef struct {
    volatile u8 *cap, *op, *runtime;
    volatile u32 *doorbells;
    u32 context;                /* bytes in one context */
    Ring commands;
    Trb *events;
    int event_at, event_cycle;
    u64 *contexts;              /* one pointer for each slot */
    u8 *input;
    Device *slots[256];
} Xhci;

/* What is kept for each device, in the first part of its memory. */
typedef struct {
    Ring control, in, out;
    int heard, packet;
} Slot;
#define SLOT(d) ((Slot *)((d)->memory + 3072 + 2048))

static u32 read32(volatile u8 *at) { return *(volatile u32 *)at; }
static void write32(volatile u8 *at, u32 v) { *(volatile u32 *)at = v; }
static void write64(volatile u8 *at, u64 v) { write32(at, v); write32(at + 4, v >> 32); }
static int wait_for(volatile u8 *at, u32 mask, u32 want, u32 ms) {
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end;)
        if ((read32(at) & mask) == want) return 1;
    return 0;
}

static void ring_reset(Ring *r, void *memory) {
    r->trb = memory;
    memset(memory, 0, RING * sizeof(Trb));
    r->at = 0;
    r->cycle = 1;
}
/* Adds one entry; the last place in a ring leads back to the first. */
static void ring_put(Ring *r, u64 data, u32 status, u32 control) {
    Trb *t = &r->trb[r->at];
    t->data = data;
    t->status = status;
    barrier();
    t->control = control | r->cycle;
    if (++r->at == RING - 1) {
        r->trb[r->at].data = physical(r->trb);
        r->trb[r->at].status = 0;
        barrier();
        r->trb[r->at].control = 6 << 10 | 2 | r->cycle | (control & 0x10); /* link, toggle */
        r->at = 0;
        r->cycle ^= 1;
    }
}
static void ring_bell(Xhci *x, int slot, u32 endpoint) {
    barrier();
    x->doorbells[slot] = endpoint;
}
static u32 dci(u8 number) { return (number & 15) * 2 + (number >> 7); }

/* Takes the next event, if there is one. Reports from keyboards and mice are noted on the way. */
static int next_event(Xhci *x, Trb *out) {
    for (;;) {
        Trb *e = &x->events[x->event_at];
        if ((int)(e->control & 1) != x->event_cycle) return 0;
        barrier();
        *out = *e;
        if (++x->event_at == RING) x->event_at = 0, x->event_cycle ^= 1;
        write64(x->runtime + 0x38, physical(&x->events[x->event_at]) | 8);
        if ((out->control >> 10 & 63) != 32) return 1;
        Device *d = x->slots[out->control >> 24];
        if (!d || (d->kind != USB_KEYBOARD && d->kind != USB_MOUSE) || (out->control >> 16 & 31) != dci(d->in.number)) return 1;
        u32 code = out->status >> 24;
        if (code == 1 || code == 13) SLOT(d)->heard = 8 - (out->status & 0xFFFFFF);
    }
}

/* Waits for the answer to something just started; returns its completion code, 0 if none came. */
static int complete(Xhci *x, int type, int slot, u32 endpoint, Trb *out, u32 ms) {
    for (u64 end = hw_us() + ms * 1000ULL; hw_us() < end;) {
        if (!next_event(x, out)) continue;
        if ((int)(out->control >> 10 & 63) != type) continue;
        if (type == 32 && ((int)(out->control >> 24) != slot || (out->control >> 16 & 31) != endpoint)) continue;
        return out->status >> 24;
    }
    return 0;
}
static int command(Xhci *x, u64 data, u32 control, int *slot) {
    Trb done;
    ring_put(&x->commands, data, 0, control);
    ring_bell(x, 0, 0);
    int code = complete(x, 33, 0, 0, &done, 1000);
    if (slot) *slot = done.control >> 24;
    return code == 1;
}
/* After a stall or a lost transfer: stop the endpoint and start again past it. */
static void recover(Xhci *x, int slot, u32 endpoint, Ring *r) {
    command(x, 0, 14 << 10 | endpoint << 16 | (u32)slot << 24, 0);
    command(x, 0, 15 << 10 | endpoint << 16 | (u32)slot << 24, 0);
    command(x, physical(&r->trb[r->at]) | r->cycle, 16 << 10 | endpoint << 16 | (u32)slot << 24, 0);
}

/* ----- the contexts that describe a device to the controller ----- */
static u32 *part(Xhci *x, int i) { return (u32 *)(x->input + i * x->context); }
static void clear_input(Xhci *x) { memset(x->input, 0, 33 * x->context); }
static void slot_context(Xhci *x, Device *d, int entries) {
    u32 *s = part(x, 1);
    s[0] = d->route | (u32)d->speed << 20 | (u32)entries << 27 | (d->hub_ports ? 1u << 26 : 0);
    s[1] = (u32)(d->port + 1) << 16 | (u32)d->hub_ports << 24;
    s[2] = (u32)d->tt_address | (u32)d->tt_port << 8;
}
static void endpoint_context(Xhci *x, u32 endpoint, int type, int packet, int interval, const Ring *r, int average) {
    u32 *e = part(x, 1 + endpoint);
    e[0] = (u32)interval << 16;
    e[1] = 3 << 1 | (u32)type << 3 | (u32)packet << 16; /* three tries */
    u64 dequeue = physical(r->trb) | r->cycle;
    e[2] = dequeue; e[3] = dequeue >> 32;
    e[4] = average;
}

static int x_address(Device *d) {
    Xhci *x = d->host->state;
    Slot *s = SLOT(d);
    int slot = 0;
    if (!command(x, 0, 9 << 10, &slot) || !slot) return 0;
    d->address = slot;
    x->slots[slot] = d;
    ring_reset(&s->control, d->memory);
    s->heard = -1;
    s->packet = d->control_packet;
    u8 *output = d->memory + 3072;
    memset(output, 0, 2048);
    x->contexts[slot] = physical(output);
    clear_input(x);
    part(x, 0)[1] = 3; /* the slot and endpoint 0 */
    slot_context(x, d, 1);
    endpoint_context(x, 1, 4, s->packet, 0, &s->control, 8);
    if (!command(x, physical(x->input), 11 << 10 | (u32)slot << 24, 0)) return 0;
    usb_pause(10000);
    return 1;
}

static int x_control(Device *d, u64 setup, void *data, int length) {
    Xhci *x = d->host->state;
    Slot *s = SLOT(d);
    if (s->packet != d->control_packet) { /* a full speed device said how big its packets are */
        s->packet = d->control_packet;
        clear_input(x);
        part(x, 0)[1] = 2;
        endpoint_context(x, 1, 4, s->packet, 0, &s->control, 8);
        command(x, physical(x->input), 13 << 10 | (u32)d->address << 24, 0);
    }
    int in = setup & 0x80;
    ring_put(&s->control, setup, 8, 2 << 10 | 1 << 6 | (length ? (in ? 3u : 2u) << 16 : 0));
    if (length) ring_put(&s->control, physical(data), length, 3 << 10 | (in ? 1u << 16 : 0));
    ring_put(&s->control, 0, 0, 4 << 10 | 1 << 5 | (length && in ? 0 : 1u << 16)); /* status */
    ring_bell(x, d->address, 1);
    Trb done;
    int code;
    do code = complete(x, 32, d->address, 1, &done, 2000);
    while (code == 13); /* a short data stage: the status stage still follows */
    if (code == 1) return 1;
    recover(x, d->address, 1, &s->control);
    return 0;
}

static int x_endpoints(Device *d) {
    Xhci *x = d->host->state;
    Slot *s = SLOT(d);
    clear_input(x);
    u32 flags = 1, last = 1; /* the slot itself */
    if (d->kind == USB_STORAGE) {
        u32 in = dci(d->in.number), out = dci(d->out.number);
        ring_reset(&s->in, d->memory + 1024);
        ring_reset(&s->out, d->memory + 2048);
        endpoint_context(x, in, 6, d->in.packet, 0, &s->in, 3072);
        endpoint_context(x, out, 2, d->out.packet, 0, &s->out, 3072);
        flags |= 1u << in | 1u << out;
        last = in > out ? in : out;
    } else if (d->kind != USB_HUB) {
        u32 in = dci(d->in.number);
        /* How often to ask, as a power of two of 125 microseconds. */
        int power = 3;
        if (d->speed >= HIGH) power = d->interval > 0 && d->interval <= 16 ? d->interval - 1 : 3;
        else
            while (power < 10 && (1 << (power - 3)) * 2 <= d->interval) power++;
        ring_reset(&s->in, d->memory + 1024);
        endpoint_context(x, in, 7, d->in.packet, power, &s->in, 8);
        part(x, 1 + in)[4] |= (u32)d->in.packet << 16;
        flags |= 1u << in;
        last = in;
    }
    part(x, 0)[1] = flags;
    slot_context(x, d, last);
    return command(x, physical(x->input), 12 << 10 | (u32)d->address << 24, 0);
}

static int x_bulk(Device *d, int out, void *data, u32 length) {
    Xhci *x = d->host->state;
    Ring *r = out ? &SLOT(d)->out : &SLOT(d)->in;
    Endpoint *e = out ? &d->out : &d->in;
    ring_put(r, physical(data), length, 1 << 10 | 1 << 5 | 1 << 2);
    ring_bell(x, d->address, dci(e->number));
    Trb done;
    int code = complete(x, 32, d->address, dci(e->number), &done, 10000);
    if (code == 1 || code == 13) return 1;
    if (code == 6) { /* stalled: clear it on both sides */
        recover(x, d->address, dci(e->number), r);
        x_control(d, 2 | 1 << 8 | (u64)e->number << 32, 0, 0);
    }
    return 0;
}

static void x_listen(Device *d) {
    Xhci *x = d->host->state;
    SLOT(d)->heard = -1;
    ring_put(&SLOT(d)->in, physical(d->report), 8, 1 << 10 | 1 << 5); /* normal, tell when done */
    ring_bell(x, d->address, dci(d->in.number));
}
static int x_heard(Device *d) {
    Trb ignored;
    while (next_event(d->host->state, &ignored)) {}
    return SLOT(d)->heard;
}
static void x_forget(Device *d) {
    Xhci *x = d->host->state;
    if (!d->address) return;
    x->slots[d->address] = 0;
    command(x, 0, 10 << 10 | (u32)d->address << 24, 0); /* free the slot */
}

/* ----- ports ----- */
static volatile u8 *port_register(Xhci *x, int p) { return x->op + 0x400 + 0x10 * p; }
#define KEEP 0x0E00C3E0 /* leaves out the bits that act when written */
static int x_port_state(Controller *c, int p) {
    volatile u8 *r = port_register(c->state, p);
    u32 v = read32(r);
    if (v & 1u << 17) write32(r, (v & KEEP) | 1u << 17);
    return (v & 1) | (v >> 17 & 1) << 1;
}
static int x_port_reset(Controller *c, int p) {
    volatile u8 *r = port_register(c->state, p);
    /* A USB 3 port comes up by itself; a USB 2 one is enabled by resetting it. */
    if (!(read32(r) & 2) || (read32(r) >> 10 & 15) < SUPER) {
        write32(r, (read32(r) & KEEP) | 1 << 4);
        if (!wait_for(r, 1 << 21, 1 << 21, 500)) return 0;
        usb_pause(20000);
    }
    write32(r, (read32(r) & KEEP) | 0x00FC0000); /* clear the other "changed" flags */
    return read32(r) & 2 ? read32(r) >> 10 & 15 : 0;
}

static const Ops ops = {x_port_state, x_port_reset, x_address, x_control, x_endpoints, x_bulk, x_listen, x_heard, x_forget};

static void start(u32 device) {
    Xhci *x = usb_take(sizeof(Xhci), 64);
    if (!x || !(x->cap = pci_memory(device, 0x10))) return;
    x->op = x->cap + (read32(x->cap) & 0xFF);
    u32 sizes = read32(x->cap + 4), more = read32(x->cap + 8), abilities = read32(x->cap + 0x10);
    u32 slots = sizes & 0xFF;
    x->context = abilities & 4 ? 64 : 32;
    x->doorbells = (volatile u32 *)(x->cap + (read32(x->cap + 0x14) & ~3u));
    x->runtime = x->cap + (read32(x->cap + 0x18) & ~31u);
    x->event_cycle = 1;

    /* All memory first: nothing is taken from the firmware unless it can be used. */
    u32 pages = (more >> 27) | (more >> 21 & 31) << 5;
    x->contexts = usb_take(2048, 4096);
    x->input = usb_take(33 * x->context, 4096);
    void *commands = usb_take(RING * sizeof(Trb), 4096), *events = usb_take(RING * sizeof(Trb), 4096);
    u64 *segment = usb_take(16, 64);
    if (!x->contexts || !x->input || !commands || !events || !segment || pages > 64) return;
    if (pages) {
        u64 *list = usb_take(pages * 8, 4096);
        if (!list) return;
        for (u32 i = 0; i < pages; i++) {
            void *page = usb_take(4096, 4096);
            if (!page) return;
            list[i] = physical(page);
        }
        x->contexts[0] = physical(list);
    }
    ring_reset(&x->commands, commands);
    x->events = events;

    /* Take the controller from the firmware, which until now made USB keyboards look like old ones. */
    volatile u8 *legacy = 0;
    u32 smi = 0;
    for (u32 at = (abilities >> 16) << 2; at;) {
        u32 value = read32(x->cap + at);
        if ((value & 0xFF) == 1) {
            legacy = x->cap + at;
            smi = read32(legacy + 4);
            write32(legacy, value | 1u << 24);
            wait_for(legacy, 1u << 16, 0, 500);
            write32(legacy + 4, (smi & ~0xE001u) | 0xE0000000u); /* no more interrupts to it */
        }
        at = value >> 8 & 0xFF ? at + ((value >> 8 & 0xFF) << 2) : 0;
    }
    write32(x->op, read32(x->op) & ~1u);
    wait_for(x->op + 4, 1, 1, 100);
    write32(x->op, 2); /* reset */
    usb_pause(1000);
    if (!wait_for(x->op, 2, 0, 1000) || !wait_for(x->op + 4, 1 << 11, 0, 1000)) goto give_back;

    write32(x->op + 0x38, slots);
    write64(x->op + 0x30, physical(x->contexts));
    write64(x->op + 0x18, physical(commands) | 1);
    segment[0] = physical(events);
    segment[1] = RING;
    write32(x->runtime + 0x28, 1);
    write64(x->runtime + 0x38, physical(events));
    write64(x->runtime + 0x30, physical(segment));
    barrier();
    write32(x->op, 1); /* run */
    if (!wait_for(x->op + 4, 1, 0, 100)) goto give_back;

    Controller c = {&ops, sizes >> 24, x};
    for (int p = 0; p < c.ports; p++) { /* power */
        volatile u8 *r = port_register(x, p);
        write32(r, (read32(r) & KEEP) | 1 << 9);
    }
    usb_add(&c);
    return;
give_back: /* it will not run: let the firmware have its keyboard back */
    if (legacy) {
        write32(legacy, read32(legacy) & ~(1u << 24));
        write32(legacy + 4, smi);
    }
}

void xhci_start(void) {
    for (u32 d = 0; (d = pci_next(0x0C0330, d));) start(d);
}
