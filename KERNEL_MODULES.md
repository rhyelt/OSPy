# Kernel modules

Only imported modules are built. Import with `import kernel.screen`, `import kernel.screen as screen`
or `from kernel import screen`.

## kernel.time
`now()`, `time()`, `sleep(seconds)`, `sleep_ms(ms)`, `ms()`

`time()` is the clock in whole seconds. `ms()` counts milliseconds since the OS started, for measuring how long
something took and for moving things at the same speed on every machine.

On x86 the CPU halts while sleeping or waiting for a key.

## kernel.math
`sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sqrt`, `hypot`, `exp`, `log(x, base)`, `log2`, `log10`,
`pow`, `fmod`, `fabs`, `floor`, `ceil`, `trunc`, `degrees`, `radians`, `isnan`, `isinf`, `isfinite`, `isqrt`,
`gcd(a, b)`, `lcm(a, b)`, `factorial`, and the numbers `pi`, `tau`, `e`, `inf`, `nan`.

They work as in Python's `math`. A result can differ from a PC's in the last digit or so, and `sin`, `cos`
and `tan` lose accuracy for angles beyond about a million.

```python
from kernel.math import sqrt, pi
```

## kernel.random
`random()`, `randint(a, b)`, `randrange(stop)` or `randrange(start, stop, step)`, `uniform(a, b)`,
`choice(list or str)`, `shuffle(list)`, `sample(list, k)`, `seed(n)`

Seeded from the clock unless you call `seed()`. A seed gives different numbers than on a PC. Not for
passwords or keys.

## kernel.cpu
`arch("x86-64" | "x86" | "aarch64" | "arm" | "riscv64" | "riscv32")`, once in the whole OS. `x86`, `arm` and `riscv32` are 32-bit.

## kernel.os
`shutdown()` turns the machine off. `reboot()` restarts it. Both end the OS at once: nothing after them
runs, `finally` blocks included.

x86 uses ACPI. If a machine cannot be switched off, it says it is safe to turn off and halts.

### Installing onto a disk (x86)

| Call | Does |
|---|---|
| `kernel.os.installed()` | `True` when the OS booted from the disk, `False` when it booted from the CD. |
| `kernel.os.install()` | Takes the whole disk. It boots under both BIOS and UEFI. |
| `kernel.os.install(erase=True)` | The same, on a disk that already holds data. **Everything on that disk is lost.** |
| `kernel.os.install(alongside=True)` | Adds a partition in unpartitioned space and installs a bootloader that offers OSPy and the other systems. |
| `kernel.os.install(alongside=True, bootloader=False)` | Adds the partition only. The existing bootloader is not touched. |
| `kernel.os.grub_entry()` | The text to add to another system's GRUB so that it lists OSPy. |

After installing, the CD is ejected. A program that uses these calls gets a filesystem
(FAT32). Booted from the CD, its files live in memory and are copied to the disk by
`install()`, including changes made before that.

**Installing alongside another system** changes that disk's partition table. Back up anything
you cannot lose first. It has been tested in virtual machines only.

- It needs about 40 MB of **unpartitioned** space. It does not shrink partitions.
- It reads MBR and GPT partition tables.
- With `bootloader=True` under BIOS, GRUB replaces the disk's boot code. On a GPT disk this
  needs a BIOS boot partition.
- With `bootloader=True` under UEFI, the loader goes into `EFI/ospy` on the existing EFI
  system partition (which must be FAT32), and `ospy` is put first in the firmware's boot
  menu (64-bit only). Secure Boot must be off.
- The menu lists other systems that have a `grub.cfg` it can read, and Windows.

`install()` raises `OSError`, without changing the disk, if the disk has data and neither
`erase` nor `alongside` is set, if there is no room, if it is already installed, or if a
bootloader cannot be placed safely.

Disks: IDE, SATA (AHCI), NVMe and USB drives. The first disk found is used, in that order.
NVMe: the first drive, with 512 byte sectors; not behind Intel RST or VMD (set the firmware to AHCI/NVMe). A disk or stick holding a CD image (such as the installer itself) is never written.

```python
import kernel.os

if not kernel.os.installed():
    choice = input("Install: whole, alongside, or no? ")
    if choice == "whole":
        kernel.os.install()
        kernel.os.reboot()
    elif choice == "alongside":
        kernel.os.install(alongside=True)
        kernel.os.reboot()
```

## kernel.filesys
```python
import kernel.filesys
```

The root `/` is your OS folder. Importing `kernel.filesys` puts it on a FAT32 disk image, which the VM
needs attached: files the OS creates are kept between builds, and files from the folder are copied over
again on each build. A program that does not import it keeps its files in memory until power-off.

| Call | Does |
| --- | --- |
| `mkdir(name)` or `mkdir(dir, name)` | make a folder, in the current folder by default |
| `mkfile(name)` or `mkfile(dir, name)` | make an empty file |
| `rmdir(path)` | remove an empty folder |
| `rmfile(path)` | remove a file |
| `ls()` or `ls(path)` | list of names |
| `write(path, contents)` | create or replace a file |
| `read(path)` | the file's text |
| `cd(path)`, `cwd()` | change or get the current folder |
| `exists(path)`, `isdir(path)` | check a path |

`open()`, with `read`, `write` and `close` (modes `r`, `w`, `a`), and `run(path)` work without any import.

## kernel.screen
Text screen, 80 by 25.

`clear()`, `color(fg, bg="black")`, `move(x, y)`, `put(x, y, text)`, `x()`, `y()`, `width()`, `height()`,
`cursor(visible)`

The cursor is hidden except while `input()` waits; `cursor(True)` keeps it showing.

Colors: `black`, `blue`, `green`, `cyan`, `red`, `magenta`, `brown`, `lightgray`, `gray`, `lightblue`,
`lightgreen`, `lightcyan`, `lightred`, `pink`, `yellow`, `white`.

## kernel.gui
Pixel graphics, on every architecture. Colors are numbers such as `0xFF0000`. Drawing appears when
you call `show()`. There are no ready-made buttons or windows: the program draws its own.

`start(width=0, height=0)`, `stop()`, `show()`, `clear(color=0)`, `pixel(x, y, color)`,
`rect(x, y, width, height, color)`, `line(x0, y0, x1, y1, color)`, `circle(x, y, radius, color)`,
`text(x, y, text, color=0xFFFFFF, scale=1)`, `width()`, `height()`, `fps(limit)`

- `frame(x, y, width, height, color)` and `ring(x, y, radius, color)`: outlines.
- `triangle(x0, y0, x1, y1, x2, y2, color)`: filled.
- `sprite(x, y, rows, color=0xFFFFFF, scale=1)`: draws a list of strings; spaces and dots are see-through.
- `image(x, y, path)`: a PNG or BMP file from the OS folder. PNG: 8 bits a channel, not interlaced;
  see-through parts stay see-through. BMP: 24 or 32 bit, uncompressed. At most 4096 by 4096.
- `font(path)`: draws text with your own font; `font("")` goes back to the built-in one.
- `rgb(r, g, b)`, `get(x, y)`, `text_width(text, scale=1)`, `text_height(scale=1)`.

`start()` with no size takes the whole screen: what the firmware set up, otherwise 1280x800. The
largest size is 1920x1200. The two screen buffers come from the program's memory, about 8 MB of its
48 MB at 1280x800.

A **font** is a PNG or BMP picture of the characters 32 to 126 (space to `~`) in order, 16 to a row,
6 rows. All cells are the same size, at most 32 by 64 pixels. The top left pixel is the paper color;
the further a pixel is from it, the more ink, so smooth edges work. Keep each character inside its cell.

`print()` and `input()` work while graphics are on: white on black lines from the top left, over your
drawing, starting again at the top after `clear()`.

`show()` waits so that at most 60 frames a second are drawn (`fps(30)` to change, `fps(0)` for no limit)
and writes only what changed. The CPU sleeps while waiting.

On ARM and RISC-V the picture is QEMU's `ramfb`, or a `bochs-display` or VGA card, with a USB keyboard and mouse. The build prints the
command with the devices in it.

## kernel.keyboard
`key()` waits for a key; `poll()` returns `""` if none is waiting.

Keys are the character, or `enter`, `backspace`, `tab`, `esc`, `up`, `down`, `left`, `right`, `home`,
`end`, `pageup`, `pagedown`, `insert`, `delete`, `f1` to `f12`.

## kernel.mouse
`x()`, `y()`, `left()`, `right()`, `middle()`

Positions are text cells, or pixels while `kernel.gui` is on.

## kernel.tasks
`spawn(func, args...)`, `run()`, `pause()`, `exec(path)` (same as `run()`)

## kernel.sound
`beep(hz, ms)`, `play("a.wav")`

## kernel.http
`get(url)`, `post(url, body)`

## kernel.net
One TCP connection at a time, for talking to your own servers.

| Call | Does |
|---|---|
| `connect(host, port, timeout=10)` | Connects, closing any earlier connection. |
| `send(data)` | Sends a str and waits until it has arrived. |
| `recv(timeout=10)` | What has arrived, waiting if nothing has. `""` once the other end has closed. |
| `ready()` | `True` if `recv()` would return at once. |
| `close()` | Ends the connection. |

```python
import kernel.net

kernel.net.connect("10.0.2.2", 7000)   # the computer running QEMU
kernel.net.send("hello\n")
print(kernel.net.recv())
```

Data arrives in pieces of any size. It does not listen for connections.

## Limits
- Tasks are cooperative: they switch on `pause()`, `sleep()` or while waiting for input.
- `run()` takes a `.bin` from the same build. Each has its own memory, so programs can run one another,
  but not one that is already running.
- `filesys`: ASCII names. it uses the OSPy partition or a whole FAT32 disk. On ARM and
  RISC-V that disk is a USB drive.
- `filesys`: files written by OSPy or put on a disk by the build carry a CRC-32 of their contents,
  and reading one that no longer matches raises `OSError: the file is damaged`; writing it again
  replaces it. Files added or changed by another system are not checked until OSPy writes them.
  The sum is kept just after the contents. When a file fills its last cluster, that takes one more,
  which `fsck` and `chkdsk` report as a chain longer than the file; letting them shorten it loses
  only the sum.
- `sound`: AC'97 for WAV files (16-bit). `beep()` uses the PC speaker on x86 and the card elsewhere.
- `http` and `net`: e1000 network card with QEMU/VirtualBox NAT addresses; no `https` or TLS.
- `gui`: the firmware's screen or the VirtualBox and QEMU display adapters on x86; `ramfb`, `bochs-display`
  or VGA elsewhere.
  `mouse`: PS/2 (x86) or USB.
- `aarch64`, `arm`, `riscv64` and `riscv32`: QEMU `virt` machine only, with a serial console (and a
  `ramfb` window for `gui`).

## kernel.usb

| Call | Does |
|---|---|
| `kernel.usb.devices()` | A list of what is plugged in, such as `"keyboard: USB Keyboard"`. |

USB hardware needs no import: `input()`, `kernel.keyboard`, `kernel.mouse` and
`kernel.filesys` work with USB keyboards, mice and drives, on every architecture.

- Controllers: xHCI (USB 3), EHCI (USB 2), and OHCI and UHCI (USB 1). UHCI is x86 only.
- Devices can be plugged in and pulled out while the OS runs, directly or through hubs. They are
  noticed when the OS waits for input or looks at disks or devices, not while a program only computes.
- On ARM and RISC-V, keys come from a USB keyboard or the serial line.
- Drives must use 512-byte sectors. Keyboards use a US layout.
- The OS takes the USB controllers over from the firmware. If its driver does not work on a PC,
  hold Shift while it starts and choose "ospy, leaving USB to the firmware". A USB keyboard then
  works only if the firmware emulates a PS/2 one, which BIOS (legacy) boot usually does and UEFI
  boot usually does not. That entry also leaves USB drives unused.
- The drivers have been tested in QEMU and VirtualBox, not on real hardware.
