# ospy

Build a bootable OS from a folder of plain Python. The compiler is written in Rust; drivers are C and assembly.

```sh
git clone https://github.com/rhyelt/OSPy.git
cd OSPy
./build.sh                             # once: checks tools and installs ospy
ospy build ./examples/myos/            # 64-bit
ospy build ./examples/myos/ --32bit    # 32-bit x86
```

The ISO goes to `<folder>-build/` next to the project; the build prints the QEMU command to run it.

## The OS folder
- The folder is the OS's filesystem. Every `.py` is compiled to a `.bin` beside it; other files are included as they are.
- The OS starts `main.bin`. `main.py` may be at the top, in `system/`, `sys/` or `main/`, or else in the
  shallowest subfolder that has one. Imports are looked for beside `main.py`, then at the top.
- `run("apps/game.bin")` runs another program. It needs no import.
- Without `kernel.filesys.type("fat32")` the files are held in memory and changes are lost at power-off.
  With it, they are on a disk image, which the VM needs attached.
- Hidden files and folders, `__pycache__`, `node_modules`, `target` and `*-build` are left out.

Needs: `clang`, `ld.lld`, `grub-mkrescue`, `xorriso`, and `mtools` (for `kernel.filesys.type`).

## Language
- `int` (64-bit), `float`, `bool`, `str`, `list`, `dict`, `set`, tuples and unpacking.
- Functions with default and keyword arguments, `lambda`, and functions passed as values.
- Classes with single inheritance, `super()` and `isinstance()`.
- `None` for objects (`Optional[Node]`, `Node | None`), with `is None` and `is not None`: linked lists and trees work.
- f-strings (`{x:.2f}`, `{x:>8}`, `{x:03}`, `{x:,}`), list, set and dict comprehensions, slicing.
- `try`/`except`/`finally`, `raise`, `assert`, `with`.
- Imports across files and folders.
- `any`, `all`, `divmod`, `pow`, `reversed`, `hex`, `bin`, `int(text, base)` and the usual built-ins.

Types are inferred; a variable or parameter keeps one type. Memory is garbage collected (48 MiB heap).

## Kernel modules
See [KERNEL_MODULES.md](KERNEL_MODULES.md).

## Limits
- Only objects of your classes can also be `None`, not numbers, strings or containers. An object attribute that was never set reads as `None`.
- No nested `def`, decorators, generators, `*args` or multiple inheritance.
- A `lambda` copies the local variables it uses when it is created.
- `map()`, `filter()`, `zip()` and `dict.items()` give lists or work only as loop sources, not lazy iterators.
- A list that mixes subclasses through `append` needs a hint: `shapes: list[Shape] = []`.
- Floats print with up to 15 significant digits, so the last digits can differ from CPython.
- x86 boots in BIOS mode only. `--32bit` is for x86; `aarch64` and `riscv64` are 64-bit only.

## License
MIT, see [LICENSE](LICENSE).
