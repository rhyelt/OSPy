/* Turns a keyboard's codes (PS/2's, which USB keys are translated to) into characters. */
#include "usb.h"

static const char low[58]  = "\0\0331234567890-=\b\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
static const char high[58] = "\0\033!@#$%^&*()_+\b\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";
static int shift, caps, extended;
static u8 queue[32];
static u32 head, tail;
void (*usb_mouse)(int, int, int);
int usb_off;

static void push_key(u8 k) { if (head - tail < sizeof queue) queue[head++ % sizeof queue] = k; }
int kbd_take(void) { return head != tail ? queue[tail++ % sizeof queue] : -1; }

/* Present only when the build includes USB. */
__attribute__((weak)) void usb_init(void) {}
__attribute__((weak)) void usb_poll(void) {}

void kbd_scancode(u8 code) {

    if (code == 0xE0) { extended = 1; return; }
    int ext = extended;
    extended = 0;
    if (code == 0x2A || code == 0x36) shift = 1;
    else if (code == 0xAA || code == 0xB6) shift = 0;
    else if (code == 0x3A) caps = !caps;
    else if (ext) {
        static const u8 codes[] = {0x48, 0x50, 0x4B, 0x4D, 0x47, 0x4F, 0x49, 0x51, 0x52, 0x53};
        for (int i = 0; i < 10; i++) if (code == codes[i]) push_key(KEY_UP + i);
        if (code == 0x1C) push_key('\n');
        if (code == 0x35) push_key('/');
    } else if (code >= 0x47 && code <= 0x53) {
        static const char pad[] = "789-456+1230."; /* the number pad */
        push_key(pad[code - 0x47]);
    } else if (code >= 0x3B && code <= 0x44) push_key(KEY_F1 + code - 0x3B);
    else if (code == 0x57 || code == 0x58) push_key(KEY_F1 + 10 + code - 0x57);
    else if (code < 58) {
        char c = shift ? high[code] : low[code];
        if (caps && c >= 'a' && c <= 'z') c -= 32;
        else if (caps && c >= 'A' && c <= 'Z') c += 32;
        if (c) push_key(c);
    }
}
