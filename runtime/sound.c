/* kernel.sound: beeps, and WAV playback on an AC'97 sound card. A PC beeps with its
   speaker; the other machines have none, so there the card plays the tone. */
#include "usb.h"
#if defined(__x86_64__) || defined(__i386__)
#include "x86_io.h"
#define PC 1
static u16 io_bar(u32 device, u8 offset, u16 unused) { (void)unused; return pci_get(device, offset) & ~3; }
#else
/* Where QEMU's "virt" machines put PCI's I/O ports. */
#ifdef __riscv
#define PORTS 0x03000000UL
#else
#define PORTS 0x3EFF0000UL
#endif
static void outb(u16 p, u8 v) { *(volatile u8 *)(PORTS + p) = v; }
static void outw(u16 p, u16 v) { *(volatile u16 *)(PORTS + p) = v; }
static void outl(u16 p, u32 v) { *(volatile u32 *)(PORTS + p) = v; }
static u8 inb(u16 p) { return *(volatile u8 *)(PORTS + p); }
static u16 inw(u16 p) { return *(volatile u16 *)(PORTS + p); }
/* No firmware placed the card's ports, so that is done here. */
static u16 io_bar(u32 device, u8 offset, u16 at) {
    pci_set(device, offset, at);
    pci_set(device, 4, (pci_get(device, 4) & 0xFFFF) | 5);
    return at;
}
#endif

static void pause_us(u64 us) { for (u64 end = hw_us() + us; hw_us() < end;) py_wait(); }
static u32 le32(const u8 *p) { return p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24; }

/* Plays 16-bit stereo, `frames` long, and waits for it to end. */
static void play(const short *pcm, u32 frames, u32 rate, const char *file, int line) {
    static struct { u32 addr; u16 samples, flags; } list[32] __attribute__((aligned(8)));
    u32 pci = 0;
    while ((pci = pci_next(0x040100, pci)) && pci_get(pci, 0) != 0x24158086) {}
    if (!pci) py_fail("OSError", "no AC'97 sound card found", file, line);
    u16 mix = io_bar(pci, 0x10, 0x1000), bus = io_bar(pci, 0x14, 0x1400);
#ifdef PC
    pci_set(pci, 4, (pci_get(pci, 4) & 0xFFFF) | 5);
#endif
    outl(bus + 0x2C, 2);
    outw(mix + 0x00, 1);
    outw(mix + 0x02, 0);
    outw(mix + 0x18, 0x0808);
    outw(mix + 0x2A, inw(mix + 0x2A) | 1);
    outw(mix + 0x2C, rate);
    outb(bus + 0x1B, 2);
    while (inb(bus + 0x1B) & 2) {}
    int n = 0;
    for (u32 done = 0, total = frames * 2; done < total && n < 32; n++) {
        u32 count = total - done > 0xFFFE ? 0xFFFE : total - done;
        list[n].addr = (u32)(__UINTPTR_TYPE__)(pcm + done);
        list[n].samples = count;
        list[n].flags = 0;
        done += count;
    }
    if (!n) return;
    barrier();
    outl(bus + 0x10, (u32)(__UINTPTR_TYPE__)list);
    outb(bus + 0x15, n - 1);
    outb(bus + 0x1B, 1);
    u64 limit = hw_us() + (u64)frames * 1000000 / rate + 1000000;
    while (!(inw(bus + 0x16) & 2) && hw_us() < limit) py_wait();
    outb(bus + 0x1B, 0);
}

void k_sound_beep(i64 freq, i64 ms, const char *file, int line) {
    if (freq < 20 || freq > 20000 || ms < 0 || ms > 3600000)
        py_fail("ValueError", "beep() takes 20 to 20000 Hz and a length in ms", file, line);
#ifdef PC
    u32 div = 1193182 / (u32)freq;
    outb(0x43, 0xB6); outb(0x42, div & 255); outb(0x42, div >> 8);
    outb(0x61, inb(0x61) | 3);
    pause_us((u64)ms * 1000);
    outb(0x61, inb(0x61) & ~3);
#else
    /* One second of a square wave holds a whole number of periods, so it repeats smoothly. */
    u64 frames = (u64)ms * 48;
    u32 most = frames < 48000 ? frames : 48000;
    short *pcm = py_alloc_pixels((i64)most * 4, file, line);
    for (u32 i = 0; i < most; i++) pcm[2 * i] = pcm[2 * i + 1] = (u64)i * freq * 2 / 48000 & 1 ? -6000 : 6000;
    for (; frames; frames -= frames < most ? frames : most) play(pcm, frames < most ? frames : most, 48000, file, line);
#endif
}

void k_sound_play(const Str *path, const char *file, int line) {
    const Str *sound = k_fs_read(path, file, line);
    const u8 *wav = (const u8 *)sound->data;
    int size = (int)sound->len;
    u32 channels = 0, rate = 0, bits = 0, at = 12, bytes = 0, data = 0;
    if (size < 44 || le32(wav) != 0x46464952 || le32(wav + 8) != 0x45564157) py_fail("ValueError", "not a WAV file", file, line);
    while (at + 8 <= (u32)size) {
        u32 id = le32(wav + at), n = le32(wav + at + 4);
        if (id == 0x20746D66 && at + 24 <= (u32)size) { channels = wav[at + 10]; rate = le32(wav + at + 12); bits = wav[at + 22]; }
        if (id == 0x61746164) { data = at + 8; bytes = n > size - data ? size - data : n; break; }
        if (n > size - at - 8) break; /* a length past the end would wrap around */
        at += 8 + n + (n & 1);
    }
    if (bits != 16 || channels < 1 || channels > 2 || !data || rate < 8000 || rate > 48000)
        py_fail("ValueError", "WAV must be 16-bit, mono or stereo, 8000 to 48000 Hz", file, line);
    const short *in = (const short *)(wav + data);
    u32 frames = bytes / 2 / channels, total = 0;
    if (frames > 2 * 1024 * 1024 - 1) frames = 2 * 1024 * 1024 - 1;
    short *pcm = py_alloc_pixels((i64)frames * 4 + 4, file, line);
    for (u32 i = 0; i < frames; i++) {
        pcm[total++] = in[i * channels];
        pcm[total++] = in[i * channels + channels - 1];
    }
    play(pcm, frames, rate, file, line);
}
