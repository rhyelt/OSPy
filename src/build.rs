//! Compiles the C, links the kernel, and writes the ISO and disk image.

use crate::error::{Error, Result};
use crate::{compile, project};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The kernel sources are baked into the compiler.
const RUNTIME: &[(&str, &str)] = &[
    ("runtime.h", include_str!("../runtime/runtime.h")),
    ("x86_io.h", include_str!("../runtime/x86_io.h")),
    ("core.c", include_str!("../runtime/core.c")),
    ("mem.c", include_str!("../runtime/mem.c")),
    ("data.c", include_str!("../runtime/data.c")),
    ("input.c", include_str!("../runtime/input.c")),
    ("time.c", include_str!("../runtime/time.c")),
    ("tasks.c", include_str!("../runtime/tasks.c")),
    ("exec.c", include_str!("../runtime/exec.c")),
    ("filesys.c", include_str!("../runtime/filesys.c")),
    ("sound.c", include_str!("../runtime/sound.c")),
    ("http.c", include_str!("../runtime/http.c")),
    ("screen.c", include_str!("../runtime/screen.c")),
    ("keyboard.c", include_str!("../runtime/keyboard.c")),
    ("mouse.c", include_str!("../runtime/mouse.c")),
    ("gui.c", include_str!("../runtime/gui.c")),
    ("x86.c", include_str!("../runtime/x86.c")),
    ("x86_boot.S", include_str!("../runtime/x86_boot.S")),
    ("arm.c", include_str!("../runtime/arm.c")),
    ("arm_boot.S", include_str!("../runtime/arm_boot.S")),
    ("riscv.c", include_str!("../runtime/riscv.c")),
    ("x86_32_boot.S", include_str!("../runtime/x86_32_boot.S")),
    ("int64.c", include_str!("../runtime/int64.c")),
    ("riscv_boot.S", include_str!("../runtime/riscv_boot.S")),
];

const X86_64: &[&str] = &["--target=x86_64-unknown-none-elf", "-mno-red-zone"];
const X86_32: &[&str] = &["--target=i686-unknown-none-elf", "-march=pentium4"];

fn fail(msg: impl Into<String>) -> Box<Error> {
    Box::new(Error::plain("ospy", "BuildError", msg))
}

fn run(cmd: &mut Command) -> Result<()> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().map_err(|e| fail(format!("cannot run {name}: {e}")))?;
    if !out.status.success() {
        return Err(fail(format!("{name} failed:\n{}", String::from_utf8_lossy(&out.stderr))));
    }
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).map_err(|e| fail(format!("{}: {e}", path.display())))
}

/// Every non-Python file, as paths relative to the project folder.
fn assets(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            // Skip Python's cache; do not follow folder links (they can loop).
            if !path.ends_with("__pycache__") && !path.is_symlink() {
                assets(root, &path, out)?;
            }
        } else if path.is_file() && path.extension().map_or(true, |e| e != "py" && e != "pyc") {
            out.push(path.strip_prefix(root).unwrap().to_path_buf());
        }
    }
    Ok(())
}

pub fn build(folder: &Path, bits: Option<u32>) -> Result<String> {
    let root = folder
        .canonicalize()
        .map_err(|e| Box::new(Error::plain(&folder.display().to_string(), "FileNotFoundError", e.to_string())))?;
    let p = project::load(&root)?;
    let arch = compile::settings(&p, std::env::consts::ARCH, bits)?;
    let c = compile::compile(&p)?;

    let name = root.file_name().map_or("os".into(), |n| n.to_string_lossy().into_owned());
    // Outside the project, so build output is never copied into the OS.
    let out = root.parent().unwrap_or(&root).join(format!("{name}-build"));
    let work = out.join("work");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(work.join("iso/boot/grub")).map_err(|e| fail(e.to_string()))?;

    for (file, text) in RUNTIME {
        write(&work.join(file), text)?;
    }
    write(&work.join("gen.h"), &c.header)?;
    let has = |k: &str| p.kernel.contains(k);
    let x86 = arch == "x86-64" || arch == "x86";

    let mut units: Vec<&str> = match arch.as_str() {
        "x86-64" => vec!["x86_boot.S", "x86.c"],
        "x86" => vec!["x86_32_boot.S", "x86.c", "int64.c"],
        "aarch64" => vec!["arm_boot.S", "arm.c"],
        _ => vec!["riscv_boot.S", "riscv.c"],
    };
    units.extend(["core.c", "mem.c", "data.c"]);
    if c.uses.contains("input") {
        units.push("input.c");
    }
    for (module, unit) in [("time", "time.c"), ("tasks", "tasks.c"), ("filesys", "filesys.c"), ("sound", "sound.c"), ("http", "http.c"), ("screen", "screen.c"), ("keyboard", "keyboard.c"), ("mouse", "mouse.c"), ("gui", "gui.c")] {
        if has(module) {
            units.push(unit);
        }
    }
    if c.uses.contains("exec") {
        units.push("exec.c");
    }

    write(
        &work.join("kmain.c"),
        &format!(
            "#include \"gen.h\"\nvoid kmain(void) {{\n    hw_init();\n{}    init0();\n{}    py_halt();\n}}\n",
            if has("filesys") { "    fs_init();\n" } else { "" },
            // Tasks still running when main.py ends are finished first.
            if has("tasks") { "    k_tasks_run(\"main.py\", 0);\n" } else { "" }
        ),
    )?;
    write(&work.join("types.c"), &c.types)?;
    let mut sources: Vec<String> = units.iter().map(|s| s.to_string()).chain(["kmain.c".into(), "types.c".into()]).collect();
    for (i, code) in c.modules.iter().enumerate() {
        write(&work.join(format!("mod{i}.c")), code)?;
        sources.push(format!("mod{i}.c"));
    }

    let target: &[&str] = match arch.as_str() {
        "x86-64" => X86_64,
        "x86" => X86_32,
        "aarch64" => &["--target=aarch64-unknown-none-elf", "-mstrict-align"],
        _ => &["--target=riscv64-unknown-none-elf", "-march=rv64gc", "-mabi=lp64d", "-mcmodel=medany", "-mno-relax"],
    };
    let objects: Vec<String> = sources.iter().map(|f| format!("{}.o", f.rsplit_once('.').unwrap().0)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let jobs = std::thread::available_parallelism().map_or(1, |n| n.get()).min(sources.len());
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs)
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(file) = sources.get(i) else { return Ok(()) };
                        run(Command::new("clang").current_dir(&work).args(target).args([
                            "-c", "-O1", "-ffreestanding", "-fno-builtin", "-fno-pic", "-fno-math-errno",
                            "-fno-stack-protector", "-fno-asynchronous-unwind-tables",
                            "-ffunction-sections", "-fdata-sections", "-w", file, "-o", &objects[i],
                        ]))?;
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| w.join().expect("compiler thread panicked"))
    })?;

    // Each Python file gets its own section, and .data/.bss are marked for the collector.
    let base = match arch.as_str() {
        "x86-64" | "x86" => "1M",
        "aarch64" => "0x40200000",
        _ => "0x80000000",
    };
    let mut script = format!("ENTRY(_start)\nSECTIONS {{\n  . = {base};\n  .boot : {{ KEEP(*(.multiboot)) }}\n");
    for i in 0..p.modules.len() {
        script.push_str(&format!("  .py{i} : {{ *mod{i}.o(.text*) *mod{i}.o(.rodata*) }}\n"));
    }
    script.push_str(
        "  .text : { *(.text*) }\n  .rodata : { *(.rodata* .srodata*) }\n  . = ALIGN(4096);\n  _roots_start = .;\n  .data : { *(.data* .sdata*) }\n  \
         . = ALIGN(16);\n  _bss_start = .;\n  .bss : { *(.sbss* .bss*) *(COMMON) . = ALIGN(16); }\n  _bss_end = .;\n  _roots_end = .;\n  \
         . = ALIGN(4096);\n  .prog (NOLOAD) : { _prog_start = .; . += 1M; _prog_end = .; }\n  .heap (NOLOAD) : { *(.pagetables) *(.heap) }\n}\n",
    );
    write(&work.join("link.ld"), &script)?;
    let exec = c.uses.contains("exec");
    let kernel = if x86 { work.join("iso/boot/kernel.elf") } else { out.join(format!("{name}.elf")) };
    let mut link = Command::new("ld.lld");
    link.current_dir(&work).args(["-nostdlib", "-z", "max-page-size=4096", "-T", "link.ld"]);
    // Loaded programs may call anything, so nothing is dropped then.
    if !exec {
        link.arg("--gc-sections");
    }
    run(link.arg("-o").arg(&kernel).args(&objects))?;

    let kernel_modules = if p.kernel.is_empty() {
        "core only".to_string()
    } else {
        p.kernel.iter().map(|k| format!("kernel.{k}")).collect::<Vec<_>>().join(", ")
    };

    if !x86 {
        let elf = kernel.display();
        let qemu = if arch == "aarch64" {
            format!("qemu-system-aarch64 -M virt -cpu cortex-a57 -nographic -kernel {elf}")
        } else {
            format!("qemu-system-riscv64 -M virt -bios none -nographic -kernel {elf}")
        };
        return Ok(format!("Built {elf} ({arch})\nKernel modules: {kernel_modules}\nRun:  {qemu}"));
    }

    write(
        &work.join("iso/boot/grub/grub.cfg"),
        "set timeout=0\nset default=0\nmenuentry \"ospy\" {\n  set gfxpayload=text\n  multiboot2 /boot/kernel.elf\n  boot\n}\n",
    )?;
    let iso = out.join(format!("{name}.iso"));
    // Fedora and others call it grub2-mkrescue.
    let mkrescue = if Command::new("grub-mkrescue").arg("--version").output().is_ok() { "grub-mkrescue" } else { "grub2-mkrescue" };
    // Only what the one menu entry needs: the full GRUB is over 30 MB.
    run(Command::new(mkrescue)
        .args(["--install-modules=multiboot2 normal", "--locales=", "--fonts=", "--themes="])
        .arg("-o")
        .arg(&iso)
        .arg(work.join("iso")))?;

    let mut report = format!("Built {} ({arch})\nKernel modules: {kernel_modules}", iso.display());
    let mut qemu = format!("qemu-system-x86_64 -cdrom {}", iso.display());
    if has("filesys") {
        let disk = out.join("disk.img");
        fill_disk(&root, &work, &p, target, &disk)?;
        report.push_str(&format!("\nDisk: {}", disk.display()));
        qemu.push_str(&format!(" -drive file={},format=raw,if=ide,index=0 -boot d", disk.display()));
    }
    if has("sound") {
        qemu.push_str(" -audiodev pa,id=snd -device AC97,audiodev=snd -machine pcspk-audiodev=snd");
    }
    if has("http") {
        qemu.push_str(" -nic user,model=e1000");
    }
    report.push_str(&format!("\nRun:  {qemu}"));
    Ok(report)
}

/// Links one Python file as a program that `kernel.tasks.exec()` can load: it sits
/// in the program area and calls into the running kernel by address.
fn program(work: &Path, module: usize, flags: &[&str], target: &Path) -> Result<()> {
    let nm = Command::new("llvm-nm")
        .args(["--defined-only", "--extern-only"])
        .arg(work.join("iso/boot/kernel.elf"))
        .output()
        .map_err(|e| fail(format!("cannot run llvm-nm: {e}")))?;
    let mut script = String::from("ENTRY(_prog_entry)\n");
    let mut start = None;
    for line in String::from_utf8_lossy(&nm.stdout).lines() {
        let mut parts = line.split_whitespace();
        let (Some(addr), Some(_), Some(symbol)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if symbol == "_prog_start" {
            start = Some(addr.to_string());
        }
        script.push_str(&format!("PROVIDE({symbol} = 0x{addr});\n"));
    }
    let start = start.ok_or_else(|| fail("no program area in the kernel"))?;
    script.push_str(&format!(
        "SECTIONS {{\n  . = 0x{start};\n  .prog : {{ KEEP(*(.entry)) *(.text*) *(.rodata*) *(.data*) *(.bss*) *(COMMON) }}\n}}\n"
    ));
    write(&work.join("prog.ld"), &script)?;
    write(
        &work.join("entry.c"),
        &format!("void init{module}(void);\n__attribute__((section(\".entry\"), used)) void _prog_entry(void) {{ init{module}(); }}\n"),
    )?;
    run(Command::new("clang").current_dir(work).args(flags).args([
        "-c", "-O1", "-ffreestanding", "-fno-pic", "entry.c", "-o", "entry.o",
    ]))?;
    run(Command::new("ld.lld")
        .current_dir(work)
        .args(["-nostdlib", "-T", "prog.ld", "-o", "prog.elf", "entry.o", &format!("mod{module}.o")]))?;
    run(Command::new("objcopy").current_dir(work).args(["-O", "binary", "prog.elf"]).arg(target))
}

/// Puts compiled .bin files and all non-Python files under /system on a FAT32 image.
fn fill_disk(root: &Path, work: &Path, p: &project::Project, flags: &[&str], disk: &Path) -> Result<()> {
    let system = work.join("system");
    fs::create_dir_all(&system).map_err(|e| fail(e.to_string()))?;
    for (i, m) in p.modules.iter().enumerate() {
        let target = system.join(Path::new(&m.file).with_extension("bin"));
        fs::create_dir_all(target.parent().unwrap()).map_err(|e| fail(e.to_string()))?;
        program(work, i, flags, &target)?;
    }
    let mut files = Vec::new();
    assets(root, root, &mut files).map_err(|e| fail(e.to_string()))?;
    for f in files {
        let target = system.join(&f);
        if target.exists() {
            return Err(Box::new(Error::plain(&f.display().to_string(), "FileExistsError", "this file has the same path as a compiled .bin")));
        }
        fs::create_dir_all(target.parent().unwrap()).map_err(|e| fail(e.to_string()))?;
        fs::copy(root.join(&f), &target).map_err(|e| fail(format!("{}: {e}", f.display())))?;
    }

    if !disk.exists() {
        fs::File::create(disk).and_then(|f| f.set_len(64 * 1024 * 1024)).map_err(|e| fail(e.to_string()))?;
        run(Command::new("mformat").arg("-i").arg(disk).args(["-F", "::"]))?;
    }
    // Replace only /system; other files on the disk are kept.
    let _ = Command::new("mdeltree").arg("-i").arg(disk).arg("::/system").output();
    run(Command::new("mcopy").arg("-i").arg(disk).args(["-s", "-Q"]).arg(&system).arg("::/"))
}
