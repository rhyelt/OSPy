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
- Functions with default and keyword arguments, `*args`, `lambda`, and functions passed as values.
- Functions inside functions, closures, `nonlocal` and decorators.
- Generators: `yield`, `yield from` and `next()`.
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
- No `**kwargs` or decorators on methods. The only special methods are `__init__`, `__str__` and `__repr__`. `*args` is a list, and a function that has it is called directly, not through a variable.
- A generator cannot `return` a value or receive one with `send()`.
- `map()`, `filter()`, `zip()`, `enumerate()` and generator expressions are lazy when assigned to a name or returned; written straight into another call they are built as lists. `dict.items()` is a list, not a view.
- A `lambda` made inside a comprehension keeps that round's value.
- A class variable is changed through the class that defines it, not through a subclass that only inherits it.
- UEFI boot needs about 192 MB of RAM.
- `kernel.sound` and `http` are x86 only. `kernel.gui` on ARM and RISC-V needs QEMU's `ramfb` display.
- USB drivers have been tested in QEMU and VirtualBox, and the NVMe driver in QEMU, not on real hardware.

## License
MIT, see [LICENSE](LICENSE).
