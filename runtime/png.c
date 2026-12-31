/* Pictures for kernel.gui: PNG (8 bits a channel, not interlaced) and uncompressed BMP. */
#include "runtime.h"

#define BAD(why) py_fail("ValueError", why, file, line)

/* ----- inflate (RFC 1951) ----- */
typedef struct {
    const u8 *in, *end;
    u8 *out;
    u64 at, size;
    u32 bits;
    int count, broken;
} Stream;
/* How many codes of each length, then the symbols in code order. */
typedef struct { u16 count[16], symbol[288]; } Codes;

static u32 take(Stream *s, int n) {
    while (s->count < n) {
        if (s->in >= s->end) { s->broken = 1; return 0; }
        s->bits |= (u32)*s->in++ << s->count;
        s->count += 8;
    }
    u32 v = s->bits & ((1u << n) - 1);
    s->bits >>= n;
    s->count -= n;
    return v;
}
static int decode(Stream *s, const Codes *c) {
    for (int length = 1, code = 0, first = 0, index = 0; length < 16; length++) {
        code |= take(s, 1);
        int n = c->count[length];
        if (code - first < n) return c->symbol[index + code - first];
        index += n;
        first = (first + n) << 1;
        code <<= 1;
    }
    s->broken = 1;
    return 256;
}
static void build(Codes *c, const u8 *lengths, int n) {
    u16 from[16] = {0};
    for (int i = 0; i < 16; i++) c->count[i] = 0;
    for (int i = 0; i < n; i++) c->count[lengths[i]]++;
    c->count[0] = 0;
    for (int i = 1; i < 16; i++) from[i] = from[i - 1] + c->count[i - 1];
    for (int i = 0; i < n; i++)
        if (lengths[i]) c->symbol[from[lengths[i]]++] = i;
}
static int inflate(Stream *s) {
    static const u16 base[29] = {3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258};
    static const u8 extra[29] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0};
    static const u16 back[30] = {1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577};
    static const u8 order[19] = {16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15};
    static Codes literals, distances;
    int last = 0;
    while (!last && !s->broken) {
        last = take(s, 1);
        int type = take(s, 2);
        if (type == 0) { /* stored */
            s->bits = 0, s->count = 0;
            u32 n = take(s, 16);
            take(s, 16);
            if (n > (u64)(s->end - s->in) || n > s->size - s->at) return 0;
            while (n--) s->out[s->at++] = *s->in++;
            continue;
        }
        if (type == 3) return 0;
        u8 lengths[320] = {0};
        int l = 288, d = 30;
        if (type == 1) {
            for (int i = 0; i < 288; i++) lengths[i] = i < 144 ? 8 : i < 256 ? 9 : i < 280 ? 7 : 8;
            for (int i = 0; i < 30; i++) lengths[288 + i] = 5;
        } else {
            l = take(s, 5) + 257, d = take(s, 5) + 1;
            int n = take(s, 4) + 4;
            u8 code[19] = {0};
            for (int i = 0; i < n; i++) code[order[i]] = take(s, 3);
            build(&literals, code, 19);
            for (int i = 0; i < l + d && !s->broken;) {
                int v = decode(s, &literals), times = 1;
                if (v == 16) { if (!i) return 0; v = lengths[i - 1]; times = 3 + take(s, 2); }
                else if (v == 17) v = 0, times = 3 + take(s, 3);
                else if (v == 18) v = 0, times = 11 + take(s, 7);
                if (i + times > l + d) return 0;
                while (times--) lengths[i++] = v;
            }
        }
        build(&literals, lengths, l);
        build(&distances, lengths + l, d);
        while (!s->broken) {
            int v = decode(s, &literals);
            if (v == 256) break;
            if (v < 256) {
                if (s->at >= s->size) return 0;
                s->out[s->at++] = v;
                continue;
            }
            if (v > 285) return 0;
            u32 n = base[v - 257] + take(s, extra[v - 257]);
            int w = decode(s, &distances);
            if (w > 29) return 0;
            u32 from = back[w] + take(s, w < 4 ? 0 : w / 2 - 1);
            if (from > s->at || n > s->size - s->at) return 0;
            for (; n--; s->at++) s->out[s->at] = s->out[s->at - from];
        }
    }
    return !s->broken && s->at == s->size;
}

/* ----- PNG ----- */
static u32 be32(const u8 *p) { return (u32)p[0] << 24 | p[1] << 16 | p[2] << 8 | p[3]; }
static u32 le32(const u8 *p) { return p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24; }

static u32 *png(const u8 *d, u64 len, int *w, int *h, const char *file, int line) {
    if (len < 33 || be32(d + 12) != 0x49484452) BAD("not a PNG file");
    u32 width = be32(d + 16), height = be32(d + 20);
    int depth = d[24], kind = d[25];
    /* gray, -, RGB, palette, gray and alpha, -, RGBA */
    static const u8 channels[7] = {1, 0, 3, 1, 2, 0, 4};
    if (!width || !height || width > 4096 || height > 4096) BAD("a picture is at most 4096 by 4096");
    if (depth != 8 || kind > 6 || !channels[kind] || d[28]) BAD("only PNG files with 8 bits a channel, not interlaced, are supported");
    int n = channels[kind];
    u8 *packed = py_alloc_pixels(len, file, line);
    u64 used = 0;
    u32 palette[256];
    for (int i = 0; i < 256; i++) palette[i] = 0xFF000000;
    for (u64 at = 8; at + 12 <= len;) {
        u64 size = be32(d + at);
        u32 name = be32(d + at + 4);
        const u8 *body = d + at + 8;
        if (size > len - at - 12) BAD("PNG file is cut short");
        if (name == 0x49444154) { __builtin_memcpy(packed + used, body, size); used += size; }
        if (name == 0x504C5445)
            for (u64 i = 0; i < size / 3 && i < 256; i++) palette[i] = 0xFF000000 | body[i * 3] << 16 | body[i * 3 + 1] << 8 | body[i * 3 + 2];
        if (name == 0x74524E53 && kind == 3)
            for (u64 i = 0; i < size && i < 256; i++) palette[i] = (palette[i] & 0xFFFFFF) | (u32)body[i] << 24;
        at += size + 12;
    }
    u64 row = (u64)width * n, size = (row + 1) * height;
    u8 *raw = py_alloc_pixels(size, file, line);
    u32 *out = py_alloc_pixels((u64)width * height * 4, file, line);
    Stream s = {.in = packed + 2, .end = packed + used, .out = raw, .size = size}; /* past the zlib header */
    if (used < 2 || !inflate(&s)) BAD("PNG file is damaged");
    u32 *to = out;
    for (u32 y = 0; y < height; y++) {
        u8 *p = raw + y * (row + 1) + 1;
        const u8 *above = y ? p - row - 1 : 0;
        int filter = p[-1];
        if (filter > 4) BAD("PNG file is damaged");
        for (u64 i = 0; i < row; i++) {
            int a = i >= (u64)n ? p[i - n] : 0, b = above ? above[i] : 0, c = above && i >= (u64)n ? above[i - n] : 0;
            int pa = b - c < 0 ? c - b : b - c, pb = a - c < 0 ? c - a : a - c, pc = a + b - 2 * c < 0 ? 2 * c - a - b : a + b - 2 * c;
            p[i] += filter == 1 ? a : filter == 2 ? b : filter == 3 ? (a + b) / 2 : filter == 4 ? (pa <= pb && pa <= pc ? a : pb <= pc ? b : c) : 0;
        }
        for (u32 x = 0; x < width; x++, p += n)
            *to++ = kind == 3 ? palette[p[0]]
                  : n < 3 ? (u32)(n == 2 ? p[1] : 255) << 24 | p[0] << 16 | p[0] << 8 | p[0]
                          : (u32)(n == 4 ? p[3] : 255) << 24 | p[0] << 16 | p[1] << 8 | p[2];
    }
    *w = width, *h = height;
    return out;
}

u32 *py_picture(const Str *data, int *w, int *h, const char *file, int line) {
    const u8 *d = (const u8 *)data->data;
    u64 len = data->len;
    if (len >= 8 && be32(d) == 0x89504E47) return png(d, len, w, h, file, line);
    if (len < 54 || d[0] != 'B' || d[1] != 'M') BAD("not a PNG or BMP file");
    u32 start = le32(d + 10), packed = le32(d + 30), bytes = d[28] / 8;
    int width = (int)le32(d + 18), height = (int)le32(d + 22), bottom_up = height > 0;
    if (height < 0) height = height < -4096 ? 0 : -height;
    if ((bytes != 3 && bytes != 4) || d[29] || (packed && !(packed == 3 && bytes == 4)) || width < 1 || height < 1 || width > 4096 || height > 4096)
        BAD("only 24 or 32 bit uncompressed BMP is supported");
    u32 stride = (width * bytes + 3) & ~3u;
    if (start > len || (u64)stride * height > len - start) BAD("BMP file is cut short");
    u32 *out = py_alloc_pixels((u64)width * height * 4, file, line), *to = out;
    for (int r = 0; r < height; r++) {
        const u8 *p = d + start + (u64)stride * (bottom_up ? height - 1 - r : r);
        for (int c = 0; c < width; c++, p += bytes) *to++ = 0xFF000000 | p[0] | p[1] << 8 | p[2] << 16;
    }
    *w = width, *h = height;
    return out;
}
