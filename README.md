# ospy

Build a bootable OS from a folder of plain Python. The compiler is written in Rust; drivers are C and assembly.

```sh
git clone https://github.com/rhyelt/OSPy.git
cd OSPy
./build.sh                             # once: checks tools and installs ospy
ospy build ./examples/myos/            # 64-bit
ospy build ./examples/myos/ --32bit    # 32-bit x86
```

Output goes to `<folder>-build/` next to the project; the build prints the QEMU command to run it.

Needs: `clang`, `ld.lld`, `llvm-nm`, `objcopy`, `grub-mkrescue`, `xorriso`, and `mtools` (for `kernel.filesys`).

## Language
- `int` (64-bit), `float`, `bool`, `str`, `list`, `dict`, `set`, tuples and unpacking.
- Functions with default and keyword arguments, `lambda`, and functions passed as values.
- Classes with single inheritance, `super()` and `isinstance()`.
- `None` for objects (`Optional[Node]`, `Node | None`), with `is None` and `is not None`: linked lists and trees work.
- f-strings (`{x:.2f}`), list, set and dict comprehensions, slicing.
- `try`/`except`/`finally`, `raise`, `assert`, `with`.
- Imports across files and folders.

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
