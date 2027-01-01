/* kernel.http: Intel e1000 network card, ARP, IPv4, DNS, TCP and HTTP/1.0.
 * Uses the fixed addresses of QEMU and VirtualBox NAT networking. */
#include "x86_io.h"

#define MY_IP 0x0A00020F   /* 10.0.2.15 */
#define GATEWAY 0x0A000202 /* 10.0.2.2 */
#define DNS 0x0A000203     /* 10.0.2.3 */
#define RING 32

typedef struct { u64 addr; u16 len; u8 csum, cmd, status, css; u16 special; } Tx;
typedef struct { u64 addr; u16 len, csum; u8 status, errors; u16 special; } Rx;
static volatile Tx tx[RING] __attribute__((aligned(16)));
static volatile Rx rx[RING] __attribute__((aligned(16)));
/* Packet buffers hold nothing the collector needs to look at. */
__attribute__((section(".heap"))) static u8 txbuf[RING][2048], rxbuf[RING][2048];
static volatile u32 *regs;
static u32 txat, rxat;
static u8 mac[6], gw_mac[6];
static int have_gw;

static void wait_step(void) { py_wait(); }
/* Keeps the compiler from moving packet bytes across the words that hand a buffer over. */
static void barrier(void) { __asm__ volatile("" : : : "memory"); }
static void put16(u8 *p, u32 v) { p[0] = v >> 8; p[1] = v; }
static void put32(u8 *p, u32 v) { put16(p, v >> 16); put16(p + 2, v); }
static u32 get16(const u8 *p) { return p[0] << 8 | p[1]; }
static u32 get32(const u8 *p) { return get16(p) << 16 | get16(p + 2); }

static void card_init(const char *file, int line) {
    if (regs) return;
    u32 pci = pci_find(0x8086, 0x100E);
    if (!pci) py_fail("OSError", "no e1000 network card found", file, line);
    regs = (volatile u32 *)(u64)(pci_read(pci, 0x10) & ~15u);
    regs[0xD8 / 4] = 0xFFFFFFFF;                 /* no interrupts */
    regs[0] |= 1 << 6;                           /* link up */
    u32 lo = regs[0x5400 / 4], hi = regs[0x5404 / 4];
    for (int i = 0; i < 4; i++) mac[i] = lo >> (8 * i);
    mac[4] = hi; mac[5] = hi >> 8;
    for (int i = 0; i < RING; i++) {
        rx[i].addr = (u64)rxbuf[i];
        tx[i].addr = (u64)txbuf[i];
        tx[i].status = 1;
    }
    regs[0x2800 / 4] = (u32)(u64)rx; regs[0x2804 / 4] = 0;
    regs[0x2808 / 4] = sizeof rx; regs[0x2810 / 4] = 0; regs[0x2818 / 4] = RING - 1;
    regs[0x100 / 4] = 2 | (1 << 15) | (1 << 26); /* enable, broadcast, strip CRC */
    regs[0x3800 / 4] = (u32)(u64)tx; regs[0x3804 / 4] = 0;
    regs[0x3808 / 4] = sizeof tx; regs[0x3810 / 4] = 0; regs[0x3818 / 4] = 0;
    regs[0x400 / 4] = 2 | 8 | (0x0F << 4) | (0x40 << 12);
}

static u8 *frame(u16 type, const u8 *to) {
    while (!(tx[txat].status & 1)) wait_step();
    u8 *f = txbuf[txat];
    for (int i = 0; i < 6; i++) f[i] = to[i], f[6 + i] = mac[i];
    put16(f + 12, type);
    return f + 14;
}
static void send(u32 len) {
    tx[txat].len = len + 14;
    tx[txat].cmd = 0x0B; /* end of packet, checksum, report */
    tx[txat].status = 0;
    txat = (txat + 1) % RING;
    barrier();
    regs[0x3818 / 4] = txat;
}

static u32 sum(const u8 *p, u32 n, u32 s) {
    for (u32 i = 0; i + 1 < n; i += 2) s += get16(p + i);
    if (n & 1) s += p[n - 1] << 8;
    while (s >> 16) s = (s & 0xFFFF) + (s >> 16);
    return s;
}

static u8 *ip_start(u32 dst, u8 proto, u32 len) {
    u8 *p = frame(0x0800, gw_mac);
    static u16 id;
    p[0] = 0x45; p[1] = 0; put16(p + 2, 20 + len); put16(p + 4, ++id);
    put16(p + 6, 0x4000); p[8] = 64; p[9] = proto; put16(p + 10, 0);
    put32(p + 12, MY_IP); put32(p + 16, dst);
    put16(p + 10, ~sum(p, 20, 0));
    return p + 20;
}
static u32 pseudo(u32 dst, u8 proto, u32 len) {
    return (MY_IP >> 16) + (MY_IP & 0xFFFF) + (dst >> 16) + (dst & 0xFFFF) + proto + len;
}

/* Returns the next packet of the wanted kind, or 0. Answers ARP along the way. */
static const u8 *receive(u8 proto, u32 *len) {
    static u8 copy[2048];
    if (!(rx[rxat].status & 1)) return 0;
    barrier();
    u32 n = rx[rxat].len;
    for (u32 i = 0; i < n && i < 2048; i++) copy[i] = rxbuf[rxat][i];
    barrier();
    rx[rxat].status = 0;
    regs[0x2818 / 4] = rxat;
    rxat = (rxat + 1) % RING;
    u8 *p = copy + 14;
    if (get16(copy + 12) == 0x0806) {
        if (get16(p + 6) == 2 && get32(p + 14) == GATEWAY) {
            for (int i = 0; i < 6; i++) gw_mac[i] = p[8 + i];
            have_gw = 1;
        } else if (get16(p + 6) == 1 && get32(p + 24) == MY_IP) {
            u8 *a = frame(0x0806, p + 8);
            put16(a, 1); put16(a + 2, 0x0800); a[4] = 6; a[5] = 4; put16(a + 6, 2);
            for (int i = 0; i < 6; i++) a[8 + i] = mac[i], a[18 + i] = p[8 + i];
            put32(a + 14, MY_IP); put32(a + 24, get32(p + 14));
            send(28);
        }
        return 0;
    }
    if (get16(copy + 12) != 0x0800 || p[9] != proto || get32(p + 16) != MY_IP) return 0;
    u32 head = (p[0] & 15) * 4, total = get16(p + 2);
    if (total < head || total + 14 > n) return 0;
    *len = total - head;
    return p + head;
}

static void find_gateway(const char *file, int line) {
    static const u8 all[6] = {255, 255, 255, 255, 255, 255};
    for (int tries = 0; tries < 5 && !have_gw; tries++) {
        u8 *a = frame(0x0806, all);
        put16(a, 1); put16(a + 2, 0x0800); a[4] = 6; a[5] = 4; put16(a + 6, 1);
        for (int i = 0; i < 6; i++) a[8 + i] = mac[i], a[18 + i] = 0;
        put32(a + 14, MY_IP); put32(a + 24, GATEWAY);
        send(28);
        u32 len;
        for (u64 end = hw_us() + 500000; hw_us() < end && !have_gw;) { receive(0, &len); wait_step(); }
    }
    if (!have_gw) py_fail("OSError", "network is unreachable", file, line);
}

static u32 lookup(const char *host, const char *file, int line) {
    /* A dotted address needs no lookup. */
    u32 ip = 0, part = 0, dots = 0, i = 0;
    for (; host[i]; i++) {
        if (host[i] == '.') ip = ip << 8 | part, part = 0, dots++;
        else if (host[i] >= '0' && host[i] <= '9') part = part * 10 + host[i] - '0';
        else break;
    }
    if (!host[i] && dots == 3) return ip << 8 | part;

    u8 q[300] = {0x12, 0x34, 1, 0, 0, 1};
    u32 n = 12;
    for (const char *p = host; *p;) {
        u32 l = 0;
        while (p[l] && p[l] != '.') l++;
        if (!l || l > 63 || n + l > 270) py_fail("OSError", "bad host name", file, line);
        q[n++] = l;
        for (u32 k = 0; k < l; k++) q[n++] = p[k];
        p += l + (p[l] == '.');
    }
    q[n++] = 0; q[n++] = 0; q[n++] = 1; q[n++] = 0; q[n++] = 1;

    for (int tries = 0; tries < 4; tries++) {
        u8 *u = ip_start(DNS, 17, 8 + n);
        put16(u, 40000); put16(u + 2, 53); put16(u + 4, 8 + n); put16(u + 6, 0);
        for (u32 k = 0; k < n; k++) u[8 + k] = q[k];
        send(28 + n);
        for (u64 end = hw_us() + 2000000; hw_us() < end; wait_step()) {
            u32 len;
            const u8 *r = receive(17, &len);
            if (!r || len < 20 || get16(r) != 53 || get16(r + 8) != 0x1234) continue;
            const u8 *d = r + 8, *stop = r + len;
            u32 answers = get16(d + 6);
            const u8 *a = d + n; /* the reply repeats our question */
            while (answers-- && a + 12 <= stop) {
                while (a < stop && *a && !(*a & 0xC0)) a += *a + 1;
                a += (a < stop && (*a & 0xC0)) ? 2 : 1;
                if (a + 10 > stop) break;
                u32 type = get16(a), size = get16(a + 8);
                a += 10;
                if (type == 1 && size == 4 && a + 4 <= stop) return get32(a);
                a += size;
            }
            py_fail("OSError", "host name not found", file, line);
        }
    }
    py_fail("OSError", "no answer from the DNS server", file, line);
}

static struct { u32 ip, seq, ack; u16 port, local; } tcp;

static void segment(u8 flags, const char *data, u32 n) {
    u32 head = flags & 2 ? 24 : 20;
    u8 *t = ip_start(tcp.ip, 6, head + n);
    put16(t, tcp.local); put16(t + 2, tcp.port); put32(t + 4, tcp.seq); put32(t + 8, tcp.ack);
    t[12] = head / 4 << 4; t[13] = flags; put16(t + 14, 16384); put32(t + 16, 0);
    if (flags & 2) t[20] = 2, t[21] = 4, put16(t + 22, 1460);
    for (u32 i = 0; i < n; i++) t[head + i] = data[i];
    put16(t + 16, ~sum(t, head + n, pseudo(tcp.ip, 6, head + n)));
    send(20 + head + n);
}

static const Str *request(const char *method, const Str *url, const Str *body, const char *file, int line) {
    if (url->len < 8 || py_find(url, py_str_new("http://", 7, file, line)) != 0)
        py_fail("ValueError", "URL must start with http:// (https is not supported)", file, line);
    char host[256];
    i64 i = 7, h = 0;
    while (i < url->len && url->data[i] != '/' && url->data[i] != ':' && h < 255) host[h++] = url->data[i++];
    host[h] = 0;
    u32 port = 80;
    if (i < url->len && url->data[i] == ':')
        for (port = 0, i++; i < url->len && url->data[i] >= '0' && url->data[i] <= '9'; i++) port = port * 10 + url->data[i] - '0';
    const Str *path = i < url->len ? py_slice(url, i, url->len, file, line) : py_cstr("/");
    for (i64 k = 0; k < url->len; k++)
        if ((u8)url->data[k] <= ' ') py_fail("ValueError", "URL must not contain spaces", file, line);

    const Str *q = py_concat(py_cstr(method), path, file, line);
    q = py_concat(q, py_cstr(" HTTP/1.0\r\nHost: "), file, line);
    q = py_concat(q, py_cstr(host), file, line);
    q = py_concat(q, py_cstr("\r\nConnection: close\r\n"), file, line);
    if (body) {
        q = py_concat(q, py_cstr("Content-Type: text/plain\r\nContent-Length: "), file, line);
        q = py_concat(q, py_str_int(body->len, file, line), file, line);
        q = py_concat(q, py_cstr("\r\n\r\n"), file, line);
        q = py_concat(q, body, file, line);
    } else q = py_concat(q, py_cstr("\r\n"), file, line);
    if (q->len > 1400) py_fail("ValueError", "request is too long", file, line);

    card_init(file, line);
    find_gateway(file, line);
    tcp.ip = lookup(host, file, line);
    tcp.port = port;
    tcp.local = 49152 + (hw_us() % 16000);
    tcp.seq = (u32)hw_us();
    tcp.ack = 0;

    int open = 0;
    for (int tries = 0; tries < 5 && !open; tries++) {
        segment(0x02, 0, 0);
        for (u64 end = hw_us() + 1000000; hw_us() < end && !open; wait_step()) {
            u32 len;
            const u8 *t = receive(6, &len);
            if (!t || get16(t) != tcp.port || get16(t + 2) != tcp.local) continue;
            if (t[13] & 4) py_fail("ConnectionError", "connection refused", file, line);
            if ((t[13] & 0x12) == 0x12) { tcp.seq++; tcp.ack = get32(t + 4) + 1; open = 1; }
        }
    }
    if (!open) py_fail("TimeoutError", "connection timed out", file, line);

    i64 cap = 65536, n = 0;
    char *got = py_alloc(cap, file, line);
    segment(0x18, q->data, q->len);
    u64 quiet = hw_us() + 10000000, resend = hw_us() + 1000000;
    int closed = 0, acked = 0;
    while (!closed) {
        u32 len;
        const u8 *t = receive(6, &len);
        if (hw_us() > quiet) py_fail("TimeoutError", "server stopped answering", file, line);
        if (!t) {
            if (!acked && hw_us() > resend) { segment(0x18, q->data, q->len); resend = hw_us() + 1000000; }
            wait_step();
            continue;
        }
        if (get16(t) != tcp.port || get16(t + 2) != tcp.local) continue;
        if (t[13] & 4) py_fail("ConnectionError", "connection reset", file, line);
        u32 head = (t[12] >> 4) * 4, size = len - head, seq = get32(t + 4);
        if (len < 20 || head < 20 || head > len) continue;
        if (!acked && (t[13] & 0x10) && get32(t + 8) == tcp.seq + q->len) { acked = 1; tcp.seq += q->len; }
        if (seq == tcp.ack) {
            if (n + size > cap) {
                while (n + size > cap) cap *= 2;
                if (cap > 8 * 1024 * 1024) py_fail("MemoryError", "response is too large", file, line);
                char *bigger = py_alloc(cap, file, line);
                for (i64 k = 0; k < n; k++) bigger[k] = got[k];
                got = bigger;
            }
            for (u32 k = 0; k < size; k++) got[n++] = t[head + k];
            tcp.ack += size;
            if (t[13] & 1) { tcp.ack++; closed = 1; }
        }
        if (size || (t[13] & 1)) { segment(0x10, 0, 0); quiet = hw_us() + 10000000; }
    }
    segment(0x11, 0, 0);

    if (n < 12) py_fail("OSError", "bad answer from server", file, line);
    int status = (got[9] - '0') * 100 + (got[10] - '0') * 10 + got[11] - '0';
    i64 start = 0;
    while (start + 4 <= n && !(got[start] == '\r' && got[start + 1] == '\n' && got[start + 2] == '\r' && got[start + 3] == '\n')) start++;
    start = start + 4 <= n ? start + 4 : n;
    if (status >= 400) py_raise("HTTPError", py_concat(py_cstr("status "), py_str_int(status, file, line), file, line), file, line);
    return py_str_new(got + start, n - start, file, line);
}

const Str *k_http_get(const Str *url, const char *file, int line) { return request("GET ", url, 0, file, line); }
const Str *k_http_post(const Str *url, const Str *body, const char *file, int line) { return request("POST ", url, body, file, line); }
