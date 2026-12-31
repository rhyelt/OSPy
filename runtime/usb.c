/* USB keyboards, mice, hubs and drives, over whatever controllers the machine has.
   Everything is polled; plugging in and out is noticed whenever the OS waits for input. */
#include "usb.h"

#define DEVICES 16
#define CONTROLLERS 8
static Device devices[DEVICES];
static Controller controllers[CONTROLLERS];
static int controller_total, busy;
int usb_generation;

__attribute__((section(".heap"), aligned(4096))) static u8 pool[128 * 4096], device_memory[DEVICES][8192];
static u32 used;
void *usb_take(u32 bytes, u32 align) {
    used = (used + align - 1) & ~(align - 1);
    /* Nothing a controller uses may cross a page, unless it is bigger than one. */
    if (bytes <= 4096 && bytes > 4096 - (used & 4095)) used = (used + 4095) & ~4095u;
    if (bytes > sizeof pool || used > sizeof pool - bytes) return 0;
    u8 *at = pool + used;
    used += bytes;
    memset(at, 0, bytes);
    return at;
}
void usb_add(const Controller *c) {
    if (controller_total < CONTROLLERS) controllers[controller_total++] = *c;
}
void usb_pause(u32 us) { for (u64 end = hw_us() + us; hw_us() < end;) {} }

/* A request to the device itself (endpoint 0). */
static int control(Device *d, u8 kind, u8 request, u16 value, u16 index, void *data, u16 length) {
    u64 setup = kind | request << 8 | (u64)value << 16 | (u64)index << 32 | (u64)length << 48;
    return d->host->ops->control(d, setup, data, length);
}

/* ----- attaching and removing ----- */
static u8 held;            /* the key being held, for repeating it */
static void forget(Device *d) {
    for (int i = 0; i < DEVICES; i++)
        if (devices[i].used && devices[i].parent == d) forget(&devices[i]);
    d->host->ops->forget(d);
    if (d->kind == USB_KEYBOARD) {
        held = 0;
        if (d->last[0] & 0x22) kbd_scancode(0xAA); /* shift */
    }
    if (d->kind == USB_MOUSE && usb_mouse) usb_mouse(0, 0, 0);
    d->used = 0;
    usb_generation++;
}

static void open_drive(Device *d);
static void attach(Controller *host, int port, int speed, Device *parent, int parent_port);

/* One port of a hub: 1 connected, 2 changed. */
static int hub_port(Device *d, int p) {
    static u8 status[4] __attribute__((aligned(16)));
    if (!control(d, 0xA3, 0, 0, p, status, 4)) return 0;
    if (status[2] & 1) control(d, 0x23, 1, 16, p, 0, 0); /* seen */
    return (status[0] & 1) | (status[2] & 1) << 1;
}
static void hub_attach(Device *d, int p) {
    static u8 status[4] __attribute__((aligned(16)));
    control(d, 0x23, 3, 4, p, 0, 0); /* reset */
    int ready = 0;
    for (int i = 0; i < 50 && !ready; i++) {
        usb_pause(10000);
        ready = control(d, 0xA3, 0, 0, p, status, 4) && (status[2] & 0x10);
    }
    control(d, 0x23, 1, 20, p, 0, 0); /* reset seen */
    if (!ready || !(status[0] & 2)) return;
    usb_pause(10000);
    int speed = d->speed >= SUPER ? d->speed : status[1] & 2 ? LOW : status[1] & 4 ? HIGH : FULL;
    if (d->depth < 5) attach(d->host, d->port, speed, d, p);
}
static void start_hub(Device *d) {
    static u8 info[16] __attribute__((aligned(16)));
    int super = d->speed >= SUPER;
    if (!control(d, 0xA0, 6, super ? 0x2A00 : 0x2900, 0, info, 8)) return;
    d->hub_ports = info[2] > 15 ? 15 : info[2];
    if (!d->host->ops->endpoints(d)) return;
    if (super) control(d, 0x20, 12, d->depth, 0, 0, 0); /* tell it how deep it sits */
    for (int p = 1; p <= d->hub_ports; p++) control(d, 0x23, 3, 8, p, 0, 0); /* power */
    usb_pause(150000);
    for (int p = 1; p <= d->hub_ports; p++)
        if (hub_port(d, p) & 1) hub_attach(d, p);
}

/* Reads what a new device is and gets it ready. */
static int identify(Device *d) {
    static u8 data[512] __attribute__((aligned(64)));
    if (!control(d, 0x80, 6, 0x100, 0, data, 8)) return 0;
    if (d->speed == FULL && data[7] >= 8) d->control_packet = data[7]; /* it says how big its packets are */
    if (!control(d, 0x80, 6, 0x100, 0, data, 18)) return 0;
    u16 vendor = data[8] | data[9] << 8, product = data[10] | data[11] << 8;
    int is_hub = data[4] == 9, maker = data[15];
    if (maker && control(d, 0x80, 6, 0x300 | maker, 0x409, data, 255)) {
        int n = 0;
        for (int i = 2; i + 1 < data[0] && n < 47; i += 2) d->name[n++] = data[i] >= 32 && data[i] < 127 && !data[i + 1] ? data[i] : '?';
        d->name[n] = 0;
    }
    if (!d->name[0]) {
        const char *hex = "0123456789abcdef";
        for (int i = 0; i < 4; i++) d->name[i] = hex[vendor >> (12 - 4 * i) & 15], d->name[5 + i] = hex[product >> (12 - 4 * i) & 15];
        d->name[4] = ':';
        d->name[9] = 0;
    }
    if (!control(d, 0x80, 6, 0x200, 0, data, 9)) return 0;
    int total = data[2] | data[3] << 8;
    if (total > 512) total = 512;
    if (!control(d, 0x80, 6, 0x200, 0, data, total)) return 0;
    d->configuration = data[5];

    /* Find an interface this driver knows, and its endpoints. */
    int kind = 0, matching = 0;
    for (int i = 0; i + 2 <= total && data[i] >= 2 && i + data[i] <= total; i += data[i]) {
        const u8 *e = data + i;
        if (e[1] == 4 && e[0] >= 9) { /* an interface */
            if (kind && d->in.number && (kind != USB_STORAGE || d->out.number)) break;
            matching = 1;
            if (e[5] == 8 && e[6] == 6 && e[7] == 0x50) kind = USB_STORAGE;
            else if (e[5] == 3 && e[6] == 1 && e[7] == 1) kind = USB_KEYBOARD;
            else if (e[5] == 3 && e[6] == 1 && e[7] == 2) kind = USB_MOUSE;
            else if (e[5] == 9) kind = USB_HUB, matching = 0;
            else matching = 0, kind = 0;
            d->interface = e[2];
            d->in.number = d->out.number = 0;
        } else if (e[1] == 5 && e[0] >= 7 && matching && (e[2] & 15)) { /* an endpoint */
            int type = e[3] & 3, size = (e[4] | e[5] << 8) & 0x7FF;
            Endpoint found = {e[2] & 0x8F, 0, size};
            if (kind == USB_STORAGE && type == 2) {
                if (e[2] & 0x80) d->in = found;
                else d->out = found;
            } else if (kind != USB_STORAGE && type == 3 && (e[2] & 0x80)) d->in = found, d->interval = e[6];
        }
    }
    d->kind = is_hub ? USB_HUB : kind;
    if (!control(d, 0, 9, d->configuration, 0, 0, 0)) return 0;
    if ((d->kind == USB_STORAGE && (!d->in.number || !d->out.number)) || ((d->kind == USB_KEYBOARD || d->kind == USB_MOUSE) && !d->in.number))
        d->kind = USB_OTHER;
    return 1;
}

static void attach(Controller *host, int port, int speed, Device *parent, int parent_port) {
    int i = 0;
    while (i < DEVICES && devices[i].used) i++;
    if (i == DEVICES) return;
    Device *d = &devices[i];
    memset(d, 0, sizeof *d);
    d->used = 1;
    static u32 attached;
    d->id = ++attached;
    d->host = host; d->port = port; d->speed = speed;
    d->parent = parent; d->parent_port = parent_port;
    d->memory = device_memory[i];
    memset(d->memory, 0, sizeof device_memory[i]);
    d->report = d->memory + 8192 - 64;
    if (parent) {
        d->depth = parent->depth + 1;
        d->route = parent->route | (u32)parent_port << (4 * parent->depth);
        if (speed == FULL || speed == LOW) { /* the last fast hub on the way translates */
            if (parent->speed == HIGH) d->tt_address = parent->address, d->tt_port = parent_port;
            else d->tt_address = parent->tt_address, d->tt_port = parent->tt_port;
        }
    }
    d->control_packet = speed >= SUPER ? 512 : speed == LOW ? 8 : speed == HIGH ? 64 : 8;
    /* A device that does not answer is not fit to keep, but one failure is not the end. */
    if (!host->ops->address(d) || !identify(d)) {
        host->ops->forget(d);
        d->used = 0;
        return;
    }
    usb_generation++;
    if (d->kind == USB_HUB) start_hub(d);
    else if (d->kind == USB_STORAGE && d->host->ops->endpoints(d)) open_drive(d);
    else if ((d->kind == USB_KEYBOARD || d->kind == USB_MOUSE) && d->host->ops->endpoints(d)) {
        control(d, 0x21, 11, 0, d->interface, 0, 0); /* the simple "boot" reports */
        control(d, 0x21, 10, 0, d->interface, 0, 0); /* report only changes */
        d->host->ops->listen(d);
    } else d->kind = USB_OTHER;
}

/* Drops what left a port (or a hub's port) and says whether something there is still unattached. */
static int vacant(Controller *host, int port, Device *parent, int parent_port, int state) {
    for (int i = 0; i < DEVICES; i++) {
        Device *d = &devices[i];
        if (!d->used || d->host != host || d->port != port || d->parent != parent || d->parent_port != parent_port) continue;
        if ((state & 1) && !(state & 2)) return 0;
        forget(d);
    }
    return state & 1;
}
/* Looks at a root port and brings the list of devices up to date. */
static void root_port(Controller *host, int port, int first) {
    int state = host->ops->port_state(host, port);
    if (!vacant(host, port, 0, 0, state) || !(first || (state & 2))) return;
    if (!first) usb_pause(100000); /* let the plug settle */
    for (int tries = 0; tries < 2; tries++) {
        int speed = host->ops->port_reset(host, port);
        if (!speed) return;
        int before = usb_generation;
        attach(host, port, speed, 0, 0);
        if (usb_generation != before) return;
    }
}
static void hub_changes(Device *d) {
    for (int p = 1; p <= d->hub_ports; p++) {
        int state = hub_port(d, p);
        if (vacant(d->host, d->port, d, p, state) && (state & 2)) {
            usb_pause(100000);
            hub_attach(d, p);
        }
    }
}

/* ----- drives (bulk only transport, SCSI commands) ----- */
static int bulk(Device *d, int out, void *data, u32 length) {
    return d->host->ops->bulk(d, out, data, length);
}

/* One SCSI command; `data` must not cross a 64 KiB boundary. */
static int scsi(Device *d, const u8 *cdb, int cdb_length, void *data, u32 length, int out) {
    static u8 wrapper[31] __attribute__((aligned(64))), status[13] __attribute__((aligned(64)));
    static u32 tag;
    memset(wrapper, 0, sizeof wrapper);
    memcpy(wrapper, "USBC", 4);
    tag++;
    memcpy(wrapper + 4, &tag, 4);
    memcpy(wrapper + 8, &length, 4);
    wrapper[12] = out ? 0 : 0x80;
    wrapper[14] = cdb_length;
    memcpy(wrapper + 15, cdb, cdb_length);
    if (!bulk(d, 1, wrapper, 31)) return 0;
    if (length) bulk(d, out, data, length);
    if (!bulk(d, 0, status, 13) && !bulk(d, 0, status, 13)) return 0;
    return status[0] == 'U' && status[3] == 'S' && status[12] == 0;
}

/* Waits for a drive to be ready and learns its size; 0 for one this OS cannot use. */
static void open_drive(Device *d) {
    d->sectors = 0;
    static u8 reply[64] __attribute__((aligned(64)));
    static const u8 ready[6] = {0}, sense[6] = {3, 0, 0, 0, 18}, capacity[10] = {0x25};
    int ok = 0;
    for (int i = 0; i < 50 && !ok; i++) {
        ok = scsi(d, ready, 6, 0, 0, 0);
        if (!ok) scsi(d, sense, 6, reply, 18, 0), usb_pause(100000);
    }
    if (!ok || !scsi(d, capacity, 10, reply, 8, 0)) return;
    u32 last = (u32)reply[0] << 24 | reply[1] << 16 | reply[2] << 8 | reply[3];
    u32 size = (u32)reply[4] << 24 | reply[5] << 16 | reply[6] << 8 | reply[7];
    if (size == 512) d->sectors = (u64)last + 1;
}

/* ----- keyboards and mice ----- */
/* USB key numbers from 4 up, as the old keyboard's codes; 0x80 marks the two byte ones. */
static const u8 codes[] = {
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
    0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x08, 0x09, 0x0A, 0x0B, 0x1C, 0x01, 0x0E, 0x0F, 0x39, 0x0C, 0x0D, 0x1A, 0x1B, 0x2B, 0x2B, 0x27,
    0x28, 0x29, 0x33, 0x34, 0x35, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44,
    0x57, 0x58, 0, 0, 0, 0x80 | 0x52, 0x80 | 0x47, 0x80 | 0x49, 0x80 | 0x53, 0x80 | 0x4F, 0x80 | 0x51,
    0x80 | 0x4D, 0x80 | 0x4B, 0x80 | 0x50, 0x80 | 0x48, 0, 0x80 | 0x35, 0x37, 0x4A, 0x4E, 0x80 | 0x1C,
    0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52, 0x53};
static u64 repeat_at;

static void press(u8 usage) {
    if (usage < 4 || usage - 4 >= (int)sizeof codes) return;
    u8 code = codes[usage - 4];
    if (!code) return;
    if (code & 0x80) kbd_scancode(0xE0);
    kbd_scancode(code & 0x7F);
}

static void report(Device *d, int length) {
    const u8 *r = d->report;
    if (d->kind == USB_MOUSE) {
        if (length >= 3 && usb_mouse) usb_mouse(r[0] & 7, (signed char)r[1], (signed char)r[2]);
        return;
    }
    if (length < 8 || r[2] == 1) return; /* too many keys at once */
    u8 shift = r[0] & 0x22, before = d->last[0] & 0x22;
    if (shift && !before) kbd_scancode(0x2A);
    if (!shift && before) kbd_scancode(0xAA);
    for (int i = 2; i < 8; i++) {
        int was = 0;
        for (int k = 2; k < 8; k++) was |= d->last[k] == r[i];
        if (r[i] && !was) {
            press(r[i]);
            held = r[i];
            repeat_at = hw_us() + 500000;
        }
    }
    int still = 0;
    for (int i = 2; i < 8; i++) still |= r[i] == held;
    if (!still) held = 0;
    memcpy(d->last, r, 8);
}


/* ----- what the rest of the kernel uses ----- */
void usb_init(void) {
    static int done;
    if (done || usb_off) return;
    done = busy = 1;
    xhci_start();
    oldusb_start();
    usb_pause(200000); /* ports have been powered: give devices time to appear */
    for (int c = 0; c < controller_total; c++)
        for (int p = 0; p < controllers[c].ports; p++) root_port(&controllers[c], p, 1);
    busy = 0;
}
void usb_poll(void) {
    static u64 look_at, hubs_at, repeat_next;
    if (!controller_total || busy) return;
    busy = 1;
    for (int i = 0; i < DEVICES; i++) {
        Device *d = &devices[i];
        if (!d->used || (d->kind != USB_KEYBOARD && d->kind != USB_MOUSE)) continue;
        int length = d->host->ops->heard(d);
        if (length < 0) continue;
        report(d, length);
        d->host->ops->listen(d);
    }
    if (held && hw_us() >= repeat_at) {
        press(held);
        repeat_at = hw_us() + 40000;
    }
    if (hw_us() >= look_at) {
        look_at = hw_us() + 250000;
        for (int c = 0; c < controller_total; c++)
            for (int p = 0; p < controllers[c].ports; p++) root_port(&controllers[c], p, 0);
    }
    if (hw_us() >= hubs_at) {
        hubs_at = hw_us() + 500000;
        for (int i = 0; i < DEVICES; i++)
            if (devices[i].used && devices[i].kind == USB_HUB) hub_changes(&devices[i]);
    }
    busy = 0;
}
int usb_drives(void) {
    usb_init();
    usb_poll();
    int n = 0;
    for (int i = 0; i < DEVICES; i++) n += devices[i].used && devices[i].kind == USB_STORAGE && devices[i].sectors;
    return n;
}
static Device *drive(int n) {
    for (int i = 0; i < DEVICES; i++)
        if (devices[i].used && devices[i].kind == USB_STORAGE && devices[i].sectors && !n--) return &devices[i];
    return 0;
}
u32 usb_id(int n) { return drive(n) ? drive(n)->id : 0; }
u64 usb_sectors(int n) { return drive(n) ? drive(n)->sectors : 0; }
static Device *drive_with(u32 id) {
    for (int i = 0; i < DEVICES; i++)
        if (devices[i].used && devices[i].id == id && devices[i].sectors) return &devices[i];
    return 0;
}
/* At most 128 sectors, in a buffer that does not cross a 64 KiB boundary. */
int usb_transfer(u32 id, u64 lba, u32 count, void *data, int writing) {
    Device *d = drive_with(id);
    if (!d || lba + count > 0xFFFFFFFFULL) return 0;
    u8 cdb[10] = {writing ? 0x2A : 0x28, 0, lba >> 24, lba >> 16, lba >> 8, lba, 0, count >> 8, count, 0};
    return scsi(d, cdb, 10, data, count * 512, writing) || scsi(d, cdb, 10, data, count * 512, writing);
}
void usb_flush(u32 id) {
    static const u8 synchronize[10] = {0x35};
    Device *d = drive_with(id);
    if (d) scsi(d, synchronize, 10, 0, 0, 0);
}

const char *usb_describe(int i, int *kind) {
    usb_init();
    usb_poll();
    for (int k = 0; k < DEVICES; k++)
        if (devices[k].used && !i--) {
            *kind = devices[k].kind;
            return devices[k].name;
        }
    return 0;
}
