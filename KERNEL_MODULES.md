# Kernel modules

Only imported modules are built. Import with `import kernel.screen`, `import kernel.screen as screen`
or `from kernel import screen`.

## kernel.time
`now()`, `time()`, `sleep(seconds)`, `sleep_ms(ms)`

On x86 the CPU halts while sleeping or waiting for a key.

## kernel.cpu
`arch("x86-64" | "x86" | "aarch64" | "arm" | "riscv64" | "riscv32")`, once in the whole OS. `x86`, `arm` and `riscv32` are 32-bit.

## kernel.os
`shutdown()` turns the machine off. `reboot()` restarts it. Both end the OS at once: nothing after them
runs, `finally` blocks included.

x86 uses ACPI. If a machine cannot be switched off, it says it is safe to turn off and halts.

### Installing onto a disk (x86, BIOS boot)

| Call | Does |
|---|---|
| `kernel.os.installed()` | `True` when the OS booted from the disk, `False` when it booted from the CD. |
| `kernel.os.install()` | Writes the OS and its files onto the first IDE disk and ejects the CD, so the next start is from the disk. |
| `kernel.os.install(erase=True)` | The same, on a disk that already holds data. **Everything on that disk is lost.** |

A program that uses either call gets a filesystem (FAT32). Booted from the CD, its files live
in memory and are copied to the disk by `install()`, including changes made before that.

`install()` raises `OSError` if the disk has data and `erase` is not set, if there is no disk
or it is too small, after a UEFI boot, or if the OS is already installed.

Limits: the whole disk is taken (no installing alongside another system), the partition is
about 40 MB, and only IDE disks are supported, not SATA in AHCI mode or NVMe.

```python
import kernel.os

if not kernel.os.installed():
    if input("Install to the disk? (yes/no) ") == "yes":
        kernel.os.install()
        kernel.os.reboot()
```


## kernel.filesys
```python
import kernel.filesys

kernel.filesys.type("fat32")  # optional: keep the files on a disk
```

The root `/` is your OS folder. Without `type()` it lives in memory and changes are lost at power-off.
With `type("fat32")` it is a disk image: files the OS creates are kept between builds, and files from the
folder are copied over again on each build.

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
Pixel graphics. Colors are numbers such as `0xFF0000`. Drawing appears when you call `show()`.

`start(width=800, height=600)`, `stop()`, `show()`, `clear(color=0)`, `pixel(x, y, color)`,
`rect(x, y, width, height, color)`, `line(x0, y0, x1, y1, color)`, `circle(x, y, radius, color)`,
`text(x, y, text, color=0xFFFFFF, scale=1)`, `width()`, `height()`, `fps(limit)`

- `frame(x, y, width, height, color)` and `ring(x, y, radius, color)`: outlines.
- `triangle(x0, y0, x1, y1, x2, y2, color)`: filled.
- `sprite(x, y, rows, color=0xFFFFFF, scale=1)`: draws a list of strings; spaces and dots are see-through.
- `image(x, y, path)`: a 24 or 32 bit uncompressed BMP file from the OS folder.
- `rgb(r, g, b)`, `get(x, y)`, `text_width(text, scale=1)`.

`show()` waits so that at most 60 frames a second are drawn (`fps(30)` to change, `fps(0)` for no limit)
and writes only what changed. The CPU sleeps while waiting.

`print()` is not visible while graphics are on; use `gui.text()`.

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

## Limits
- Tasks are cooperative: they switch on `pause()`, `sleep()` or while waiting for input.
- `run()` takes a `.bin` from the same build. Each has its own memory, so programs can run one another,
  but not one that is already running.
- `filesys`: ASCII names; `type("fat32")` uses the first ATA disk and is x86 only.
- `sound`: PC speaker, and AC'97 for WAV files (16-bit).
- `http`: e1000 network card with QEMU/VirtualBox NAT addresses; no `https`.
- `gui`: the VirtualBox and QEMU display adapters. `mouse`: PS/2.
- `gui`, `mouse`, `sound` and `http` are x86 only.
- `aarch64`, `arm`, `riscv64` and `riscv32`: QEMU `virt` machine only, with a serial console.
