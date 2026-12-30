/* kernel.sound: PC speaker beeps, and WAV playback on an AC'97 sound card. */
#include "x86_io.h"

static void pause_us(u64 us) { for (u64 end = hw_us() + us; hw_us() < end;) py_wait(); }

void k_sound_beep(i64 freq, i64 ms, const char *file, int line) {
    if (freq < 20 || freq > 20000 || ms < 0 || ms > 3600000)
        py_fail("ValueError", "beep() takes 20 to 20000 Hz and a length in ms", file, line);
    u32 div = 1193182 / (u32)freq;
    outb(0x43, 0xB6); outb(0x42, div & 255); outb(0x42, div >> 8);
    outb(0x61, inb(0x61) | 3);
    pause_us((u64)ms * 1000);
    outb(0x61, inb(0x61) & ~3);
}

static struct { u32 addr; u16 samples, flags; } list[32] __attribute__((aligned(8)));
static u32 le32(const u8 *p) { return p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24; }

void k_sound_play(const Str *path, const char *file, int line) {
    static short pcm[4 * 1024 * 1024] __attribute__((section(".heap"), aligned(16)));
    u32 pci = pci_find(0x8086, 0x2415);
    if (!pci) py_fail("OSError", "no AC'97 sound card found", file, line);
    u16 mix = pci_read(pci, 0x10) & ~3, bus = pci_read(pci, 0x14) & ~3;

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
    for (u32 i = 0; i < frames; i++) {
        pcm[total++] = in[i * channels];
        pcm[total++] = in[i * channels + channels - 1];
    }

    outl(bus + 0x2C, 2);
    outw(mix + 0x00, 1);
    outw(mix + 0x02, 0);
    outw(mix + 0x18, 0x0808);
    outw(mix + 0x2A, inw(mix + 0x2A) | 1);
    outw(mix + 0x2C, rate);
    outb(bus + 0x1B, 2);
    while (inb(bus + 0x1B) & 2) {}
    int n = 0;
    for (u32 done = 0; done < total && n < 32; n++) {
        u32 count = total - done > 0xFFFE ? 0xFFFE : total - done;
        list[n].addr = (u32)(u64)(pcm + done);
        list[n].samples = count;
        list[n].flags = 0;
        done += count;
    }
    if (!n) return;
    outl(bus + 0x10, (u32)(u64)list);
    outb(bus + 0x15, n - 1);
    outb(bus + 0x1B, 1);
    u64 limit = hw_us() + (u64)frames * 1000000 / rate + 1000000;
    while (!(inw(bus + 0x16) & 2) && hw_us() < limit) py_wait();
    outb(bus + 0x1B, 0);
}
