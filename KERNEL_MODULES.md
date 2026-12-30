# Kernel modules

Only imported modules are built. Import with `import kernel.screen`, `import kernel.screen as screen`
or `from kernel import screen`.

## kernel.time
`now()`, `time()`, `sleep(seconds)`, `sleep_ms(ms)`

On x86 the CPU halts while sleeping or waiting for a key.

## kernel.cpu
`arch("x86-64" | "x86" | "aarch64" | "riscv64")`, once in the whole OS. `x86` is 32-bit.

## kernel.filesys
```python
import kernel.filesys

kernel.filesys.type("fat32")  # required
```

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

`open()` also works, with `read`, `write` and `close` (modes `r`, `w`, `a`).

## kernel.screen
Text screen, 80 by 25.

`clear()`, `color(fg, bg="black")`, `move(x, y)`, `put(x, y, text)`, `x()`, `y()`, `width()`, `height()`,
`cursor(visible)`

Colors: `black`, `blue`, `green`, `cyan`, `red`, `magenta`, `brown`, `lightgray`, `gray`, `lightblue`,
`lightgreen`, `lightcyan`, `lightred`, `pink`, `yellow`, `white`.

## kernel.gui
Pixel graphics. Colors are numbers such as `0xFF0000`. Drawing appears when you call `show()`.

`start(width=800, height=600)`, `stop()`, `show()`, `clear(color=0)`, `pixel(x, y, color)`,
`rect(x, y, width, height, color)`, `line(x0, y0, x1, y1, color)`, `circle(x, y, radius, color)`,
`text(x, y, text, color=0xFFFFFF)`, `width()`, `height()`, `fps(limit)`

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
`spawn(func, args...)`, `run()`, `pause()`, `exec("/system/x.bin")`

## kernel.sound
`beep(hz, ms)`, `play("/system/a.wav")`

## kernel.http
`get(url)`, `post(url, body)`

## Limits
- Tasks are cooperative: they switch on `pause()`, `sleep()` or while waiting for input.
- `exec()` runs the `.bin` of a file that the build compiled, one program at a time.
- `filesys`: ASCII names, on the first ATA disk.
- `sound`: PC speaker, and AC'97 for WAV files (16-bit).
- `http`: e1000 network card with QEMU/VirtualBox NAT addresses; no `https`.
- `gui`: the VirtualBox and QEMU display adapters. `mouse`: PS/2.
- `filesys`, `gui`, `mouse`, `sound` and `http` are x86 only.
- `aarch64` and `riscv64`: QEMU `virt` machine only, with a serial console.
