/* What the USB driver's parts share: usb.c knows devices, xhci.c and oldusb.c move data. */
#pragma once
#include "runtime.h"
void *memcpy(void *, const void *, __SIZE_TYPE__);
void *memset(void *, int, __SIZE_TYPE__);

enum { USB_OTHER, USB_KEYBOARD, USB_MOUSE, USB_STORAGE, USB_HUB };
enum { FULL = 1, LOW = 2, HIGH = 3, SUPER = 4 };

/* ----- PCI (pci.c) ----- */
u32 pci_get(u32 device, u8 offset);
void pci_set(u32 device, u8 offset, u32 value);
/* The next device of this class, class:subclass:interface, after `last` (0 to start); 0 if none. */
u32 pci_next(u32 class_code, u32 last);
/* Where a memory window of a device is, ready for use; 0 if it cannot be reached. */
volatile u8 *pci_memory(u32 device, u8 offset);

typedef struct { u8 number, toggle; u16 packet; } Endpoint; /* number has 0x80 for "in" */
struct Controller;
typedef struct Device {
    int used;
    u32 id;                 /* never given twice: a drive plugged in again is another */
    struct Controller *host;
    int speed, address;     /* the controller's name for it: an address, or xHCI's slot */
    int port, depth;        /* the root port, and how many hubs deep */
    u32 route;
    struct Device *parent;  /* the hub it hangs from, or 0 */
    int parent_port;
    int tt_address, tt_port; /* the hub that translates for a slow device */
    int kind, interface, interval, hub_ports, configuration;
    Endpoint in, out;
    u16 control_packet;
    u8 *memory;             /* 8 KiB the controller's driver uses as it likes */
    u8 *report;
    u8 last[8];
    u64 sectors;
    char name[48];
} Device;

typedef struct {
    int (*port_state)(struct Controller *, int port);  /* 1 connected, 2 changed since last asked */
    int (*port_reset)(struct Controller *, int port);  /* the speed found, or 0 */
    int (*address)(Device *);
    int (*control)(Device *, u64 setup, void *data, int length);
    int (*endpoints)(Device *);                         /* set up what d->in and d->out name */
    int (*bulk)(Device *, int out, void *data, u32 length);
    void (*listen)(Device *);                           /* ask for the next report */
    int (*heard)(Device *);                             /* its length, or -1 while waiting */
    void (*forget)(Device *);
} Ops;
typedef struct Controller {
    const Ops *ops;
    int ports;
    void *state;
} Controller;

/* Memory for controllers, which the collector does not scan. 0 when it runs out. */
void *usb_take(u32 bytes, u32 align);
void usb_add(const Controller *c);
void usb_pause(u32 us);
void xhci_start(void);
void oldusb_start(void);
#define physical(p) ((u64)(__UINTPTR_TYPE__)(p))
#if defined(__aarch64__) || defined(__arm__)
#define barrier() __asm__ volatile("dsb sy" : : : "memory")
#elif defined(__riscv)
#define barrier() __asm__ volatile("fence iorw, iorw" : : : "memory")
#else
#define barrier() __asm__ volatile("" : : : "memory")
#endif

/* ----- what the rest of the kernel uses ----- */
void usb_init(void);
void usb_poll(void);
int usb_drives(void);
u32 usb_id(int n);           /* the n-th drive's, for the calls below */
u64 usb_sectors(int n);
int usb_transfer(u32 id, u64 lba, u32 count, void *data, int writing);
void usb_flush(u32 id);
const char *usb_describe(int i, int *kind);
extern int usb_generation; /* changes when something is plugged in or out */
extern int usb_off;        /* asked for at boot: the controllers stay the firmware's */

/* ----- input, from either kind of keyboard and mouse (keys.c) ----- */
void kbd_scancode(u8 code);
int kbd_take(void);        /* the next key, or -1 */
/* Set by the mouse module: buttons and how far it moved. */
extern void (*usb_mouse)(int buttons, int dx, int dy);
