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
Functions, classes (no inheritance except exceptions), `int`, `float`, `bool`, `str`, `list`, `dict`,
f-strings (`{x:.2f}`), list comprehensions, slicing, `try`/`except`/`finally`, `raise`, `assert`, `with`,
imports across files and folders. Types are inferred; a variable or parameter keeps one type, and `int` is 64-bit.
Memory is garbage collected (48 MiB heap).

## Kernel modules
See [KERNEL_MODULES.md](KERNEL_MODULES.md).

## Limits
- No tuples (except `for k, v in ...` and `a, b = b, a`), sets, lambdas, default or keyword arguments, or decorators.
- Floats print with up to 15 significant digits, so the last digits can differ from CPython.
- x86 boots in BIOS mode only. `--32bit` is for x86; `aarch64` and `riscv64` are 64-bit only.

## License
MIT, see [LICENSE](LICENSE).
