# ospy

Build a bootable OS from a folder of plain Python. The compiler is written in Rust; drivers are C and assembly.

```sh
git clone https://github.com/rhyelt/OSPy.git
cd OSPy
./build.sh                             # once: checks tools and installs ospy
ospy build ./examples/myos/            # 64-bit
ospy build ./examples/myos/ --32bit    # 32-bit x86
ospy run ./examples/myos/              # build, then start it in QEMU
```

The ISO goes to `<folder>-build/` next to the project; the build prints the QEMU command to run it, which is
the command `ospy run` uses.

## The OS folder
- The folder is the OS's filesystem. Every `.py` is compiled to a `.bin` beside it; other files are included as they are.
- The OS starts `main.bin`. `main.py` may be at the top, in `system/`, `sys/` or `main/`, or else in the
  shallowest subfolder that has one. Imports are looked for beside `main.py`, then at the top.
- `run("apps/game.bin")` runs another program. It needs no import.
- With `import kernel.filesys` the files are on a FAT32 disk image, which the VM needs attached. Without it
  they are held in memory and changes are lost at power-off.
- Hidden files and folders, `__pycache__`, `node_modules`, `target` and `*-build` are left out.

Needs: `clang`, `ld.lld`, `grub-mkrescue`, `xorriso`, and `mtools` (for UEFI boot and `kernel.filesys`). UEFI boot also needs GRUB's `x86_64-efi` files; without them the ISO boots through BIOS only.

## Language
- `int` (64-bit), `float`, `bool`, `str`, `list`, `dict`, `set`, tuples and unpacking.
- Functions with default and keyword arguments, `*args`, `**kwargs`, `*` and `**` in calls, `lambda`, and functions passed as values.
- Functions inside functions, closures, `nonlocal` and decorators, also on methods, with `staticmethod`,
  `classmethod` and `property`.
- Generators: `yield`, `yield from`, `send()`, `next()` and `return` values. `map()`, `filter()` and
  generator expressions are lazy.
- Dictionary `keys()`, `values()` and `items()` are views.
- Special methods: `__init__`, `__str__`, `__repr__`, `__eq__`, `__hash__`, comparisons, arithmetic and its
  reflected forms, `__neg__`, `__len__`, `__bool__`, `__getitem__`, `__setitem__`, `__contains__`, `__iter__`
  and `__next__`.
- Classes with single and multiple inheritance, class variables, `super()` and `isinstance()`.
- `None` for any type (`Optional[int]`, `str | None`, or just assigning it). Using a `None` value raises `TypeError`.
- `del`, `:=` and `def` inside `if` or a loop.
- f-strings (`{x!r}`, `{x=}`, `{x:.2f}`, `{x:>8}`, `{x:03}`, `{x:,}`), list, set and dict comprehensions, slicing.
- `try`/`except`/`finally`, `raise`, `assert`, `with`.
- Imports across files and folders.
- `any`, `all`, `divmod`, `pow`, `reversed`, `hex`, `bin`, `int(text, base)` and the usual built-ins.

Types are inferred; a variable or parameter keeps one type. Memory is garbage collected (48 MiB heap).

## Kernel modules
See [KERNEL_MODULES.md](KERNEL_MODULES.md).

## Limits
- `*` unpacks into your own functions, `print()`, `min()` and `max()`, not into other built-ins, as in `zip(*rows)`.
- UEFI boot needs about 96 MB of RAM.
- The devices are QEMU's and VirtualBox's: an e1000 network card, AC'97 sound, and on ARM and RISC-V a `ramfb`,
  `bochs-display` or VGA screen.
- USB drivers have been tested in QEMU and VirtualBox, and the NVMe driver in QEMU, not on real hardware.

## License
MIT, see [LICENSE](LICENSE).
