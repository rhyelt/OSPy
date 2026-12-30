# Kernel modules
Only imported modules are built.

| Module | Calls |
| --- | --- |
| `kernel.time` | `now()`, `time()`, `sleep(s)`, `sleep_ms(ms)` |
| `kernel.filesys` | `type("fat32")`, then `open()` with `read`, `write`, `close` |
| `kernel.tasks` | `spawn(func, args...)`, `run()`, `pause()`, `exec("/system/x.bin")` |
| `kernel.sound` | `beep(hz, ms)`, `play("/system/a.wav")` |
| `kernel.http` | `get(url)`, `post(url, body)` |
| `kernel.cpu` | `arch("x86-64" \| "x86" \| "aarch64" \| "riscv64")`; `x86` is 32-bit |

## Limits
- Tasks are cooperative: they switch on `pause()`, `sleep()` or `input()`.
- New files need 8.3 names (`notes.txt`); existing long names can be read and overwritten.
- `exec()` runs the `.bin` of a file that the build compiled, one program at a time.
- `sound`: PC speaker, and AC'97 for WAV files (16-bit).
- `http`: e1000 network card with QEMU/VirtualBox NAT addresses; no `https`.
- `aarch64` and `riscv64`: QEMU `virt` machine only, serial console, no `filesys`, `sound` or `http`.
