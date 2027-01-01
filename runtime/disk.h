/* Disks, partitions and the file system: shared by every processor. */
#pragma once
#include "runtime.h"

typedef struct {
    u64 start, sectors;
    int index;           /* place in the table, from 0 */
    int type, gpt;       /* the type byte of an old style table */
    u8 kind[16], id[16]; /* GPT's type and identity */
} Part;
int disk_count(void);
/* Says whether disk `d` is still the same one: 0 inside the machine, else the USB drive's own number. */
u32 disk_id(int d);
u64 disk_sectors(int d);
int disk_io(int d, u64 lba, u32 count, void *data, int writing);
void disk_flush(int d);
int disk_partitions(int d, Part *out, int max);
u32 crc32(const void *data, u32 n);
void cd_eject(void);
/* nvme.c (PC only) */
u64 nvme_find(void);
int nvme_io(u64 lba, u32 count, u8 *data, int writing);
void nvme_flush(void);

typedef struct {
    u8 *memory;          /* a disk image held in memory, or 0 for a real disk */
    u64 sectors;         /* how much of it is there */
    int disk;
    u64 start;           /* where the file system begins */
    u64 length;          /* its partition's size: nothing outside is ever touched */
} Source;
extern Source fs_source;
int fs_mount(Source source);
int fs_room(u64 bytes);
void fs_sync(const char *file, int line);
int fs_exists(const Str *path);
void fs_make_folder(const Str *path);
int fs_is_ours(int disk, u64 start);
/* The disk image GRUB loaded beside the kernel, for an OS that can install itself; 0 if none. */
extern u32 py_volume, py_volume_end;
