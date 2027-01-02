//! Compiles the C, links the kernel and the .bin programs, and writes the ISO
//! and disk image.

use crate::sign;
use crate::error::{Error, Result};
use crate::{compile, elf, font, project};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

macro_rules! runtime {
    ($($file:literal),*) => { &[$(($file, include_str!(concat!("../runtime/", $file)))),*] };
}
/// The kernel sources are baked into the compiler.
const RUNTIME: &[(&str, &str)] = runtime![
    "runtime.h", "x86_io.h", "usb.h", "disk.h",
    "runtime.h", "x86_io.h", "core.c", "mem.c", "data.c", "input.c", "time.c", "tasks.c", "exec.c", "gen.c",
    "filesys.c", "ramfs.c", "sound.c", "http.c", "screen.c", "keyboard.c", "mouse.c", "gui.c", "png.c", "os.c", "disk.c", "install.c", "usb.c", "usbinfo.c", "xhci.c", "oldusb.c", "pci.c", "keys.c", "nvme.c", "math.c", "random.c",
    "x86.c", "x86_boot.S", "x86_32_boot.S", "int64.c", "serial.c", "arm.c", "arm_boot.S", "riscv.c", "riscv_boot.S", "arm32_boot.S", "riscv32_boot.S"
];

const X86_64: &[&str] = &["--target=x86_64-unknown-none-elf", "-mno-red-zone"];
const X86_32: &[&str] = &["--target=i686-unknown-none-elf", "-march=pentium4"];
const CFLAGS: &[&str] = &[
    "-c", "-O1", "-ffreestanding", "-fno-builtin", "-fno-pic", "-fno-math-errno", "-fno-stack-protector",
    "-fno-asynchronous-unwind-tables", "-ffunction-sections", "-fdata-sections", "-w",
];

fn fail(msg: impl Into<String>) -> Box<Error> {
    Box::new(Error::plain("ospy", "BuildError", msg))
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> Box<Error> + '_ {
    move |e| fail(format!("{}: {e}", path.display()))
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().map_err(|e| fail(format!("cannot run {name}: {e}")))?;
    if !out.status.success() {
        return Err(fail(format!("{name} failed:\n{}", String::from_utf8_lossy(&out.stderr))));
    }
    Ok(out.stdout)
}

fn write(path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    fs::write(path, data).map_err(io(path))
}

/// Runs `job` for 0..count on every core.
fn parallel(count: usize, job: impl Fn(usize) -> Result<()> + Sync) -> Result<()> {
    let next = AtomicUsize::new(0);
    let jobs = std::thread::available_parallelism().map_or(1, |n| n.get()).min(count);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs)
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= count {
                            return Ok(());
                        }
                        job(i)?;
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| w.join().expect("compiler thread panicked"))
    })
}

/// Where compiled drivers are kept between builds.
fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))?;
    let dir = base.join("ospy");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn program_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Changes whenever the tool does.
fn stamp(tool: &str, h: &mut impl Hasher) {
    let meta = program_path(tool).and_then(|p| fs::metadata(p).ok());
    meta.map(|m| (m.len(), m.modified().ok())).hash(h);
}

/// Kernel modules are built small, except PNG decoding, which is all computing. Programs
/// and the core keep the level in CFLAGS. Drivers must not get vector instructions of the
/// compiler's choosing: a virtual machine cannot run one that touches a device's registers.
fn level(file: &str) -> &'static [&'static str] {
    match file {
        "png.c" => &["-O2"],
        "gui.c" | "disk.c" | "filesys.c" | "ramfs.c" | "install.c" | "nvme.c" | "usb.c" | "usbinfo.c" | "xhci.c" | "oldusb.c" | "pci.c" | "keys.c" | "input.c"
        | "time.c" | "tasks.c" | "sound.c" | "http.c" | "screen.c" | "keyboard.c" | "mouse.c" | "os.c" | "math.c" | "random.c" => &["-Os", "-mno-implicit-float"],
        _ => &["-O1"],
    }
}

/// Compiles one C or assembly file, reusing the result when nothing it reads has changed.
fn object(work: &Path, cache: Option<&Path>, target: &[&str], file: &str) -> Result<()> {
    let object = format!("{}.o", file.rsplit_once('.').unwrap().0);
    let kept = match cache {
        Some(cache) => {
            let text = fs::read(work.join(file)).map_err(io(&work.join(file)))?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (file, &text, target, CFLAGS, level(file), RUNTIME[0].1, RUNTIME[1].1, RUNTIME[2].1, RUNTIME[3].1).hash(&mut h);
            // The program's own files also read the header made for it.
            if text.windows(7).any(|w| w == b"\"gen.h\"") {
                fs::read(work.join("gen.h")).map_err(io(&work.join("gen.h")))?.hash(&mut h);
            }
            stamp("clang", &mut h);
            Some(cache.join(format!("{:016x}.o", h.finish())))
        }
        None => None,
    };
    if let Some(kept) = &kept {
        if fs::copy(kept, work.join(&object)).is_ok() {
            return Ok(());
        }
    }
    run(Command::new("clang").current_dir(work).args(target).args(CFLAGS).args(level(file)).args([file, "-o", &object]))?;
    if let Some(kept) = kept {
        // Through a temporary name, so another build never sees half a file.
        let tmp = kept.with_extension(format!("{}", std::process::id()));
        if fs::copy(work.join(&object), &tmp).is_ok() {
            let _ = fs::rename(tmp, kept);
        }
    }
    Ok(())
}

/// Every edit of a program leaves objects behind; start over before they pile up.
fn prune(cache: &Path) {
    let Ok(entries) = fs::read_dir(cache) else { return };
    let objects: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "o")).collect();
    if objects.len() > 1000 {
        objects.iter().for_each(|p| {
            let _ = fs::remove_file(p);
        });
    }
}

/// The report to print, and the command that starts the OS in QEMU.
pub fn build(folder: &Path, bits: Option<u32>) -> Result<(String, Vec<String>)> {
    let root = folder
        .canonicalize()
        .map_err(|e| Box::new(Error::plain(&folder.display().to_string(), "FileNotFoundError", e.to_string())))?;
    let mut p = project::load(&root)?;
    compile::rewrite(&mut p.modules);
    let (arch, on_disk) = compile::settings(&p, std::env::consts::ARCH, bits)?;
    let c = compile::compile(&p)?;
    // An OS that can install itself keeps its files on a disk of its own making.
    let installable = c.uses.contains("install");
    if installable && !matches!(arch.as_str(), "x86-64" | "x86") {
        return Err(Box::new(Error::plain("main.py", "ImportError", format!("kernel.os.install() works only on x86, not {arch}"))));
    }
    let on_disk = on_disk || installable;

    let name = root.file_name().map_or("os".into(), |n| n.to_string_lossy().into_owned());
    // Outside the project, so build output is never copied into the OS.
    let out = root.parent().unwrap_or(&root).join(format!("{name}-build"));
    let work = out.join("work");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(work.join("iso/boot/grub")).map_err(io(&work))?;

    for (file, text) in RUNTIME {
        write(&work.join(file), text)?;
    }
    write(&work.join("gen.h"), &c.header)?;
    let has = |k: &str| p.kernel.contains(k);
    let x86 = arch == "x86-64" || arch == "x86";

    let mut units: Vec<&str> = match arch.as_str() {
        "x86-64" => vec!["x86_boot.S", "x86.c"],
        "x86" => vec!["x86_32_boot.S", "x86.c", "int64.c"],
        "aarch64" => vec!["arm_boot.S", "arm.c", "serial.c"],
        "arm" => vec!["arm32_boot.S", "arm.c", "serial.c", "int64.c"],
        "riscv32" => vec!["riscv32_boot.S", "riscv.c", "serial.c", "int64.c"],
        _ => vec!["riscv_boot.S", "riscv.c", "serial.c"],
    };
    units.extend(["core.c", "mem.c", "data.c", "exec.c", "gen.c"]);
    // Without the font a UEFI screen would stay blank, so such an ISO boots through BIOS only.
    let font = (x86 || has("gui")).then(font::load).flatten();
    if x86 || has("gui") {
        let rows: Vec<String> = font.unwrap_or([[0; 16]; 95]).iter().map(|g| format!("{{{}}}", g.map(|b| b.to_string()).join(","))).collect();
        write(&work.join("font.c"), format!("const unsigned char py_font[95][16] = {{{}}};\n", rows.join(",")))?;
        units.push("font.c");
    }
    if has("gui") {
        units.push("png.c");
    }
    // Without a filesystem type, the folder's files live in memory.
    units.push(if on_disk { "filesys.c" } else { "ramfs.c" });
    units.push("keys.c");
    if on_disk {
        units.push("disk.c");
        if x86 {
            units.push("nvme.c");
            units.push("install.c");
        }
    }
    // The USB driver takes the keyboard over from the firmware, so it comes with whatever reads one.
    if on_disk || c.uses.contains("input") || ["keyboard", "mouse", "gui", "usb"].iter().any(|m| has(m)) {
        units.extend(["usb.c", "xhci.c", "oldusb.c", "pci.c"]);
    }
    if (has("sound") || has("http") || has("net")) && !units.contains(&"pci.c") {
        units.push("pci.c");
    }
    if has("usb") {
        units.push("usbinfo.c");
    }
    if c.uses.contains("input") {
        units.push("input.c");
    }
    for (module, unit) in [("time", "time.c"), ("tasks", "tasks.c"), ("sound", "sound.c"), ("http", "http.c"), ("screen", "screen.c"), ("keyboard", "keyboard.c"), ("mouse", "mouse.c"), ("gui", "gui.c"), ("os", "os.c"), ("math", "math.c"), ("random", "random.c")] {
        if has(module) {
            units.push(unit);
        }
    }
    // Both speak through the same network card and TCP.
    if has("net") && !has("http") {
        units.push("http.c");
    }

    // Stops a .bin from an older build being loaded into this kernel.
    let mut id = std::collections::hash_map::DefaultHasher::new();
    (&c.header, &c.modules, &c.types, &units, &arch).hash(&mut id);
    let id = id.finish() as u32;

    let main = format!("/{}", Path::new(&p.modules[0].file).with_extension("bin").display());
    write(
        &work.join("kmain.c"),
        format!(
            "#include \"gen.h\"\nconst u32 py_build_id = {id}u;\nvoid kmain(void) {{\n    hw_init();\n    fs_init();\n    py_run(py_cstr({}), \"boot\", 0);\n{}    py_halt();\n}}\n",
            compile::c_string(&main),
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
        "arm" => &["--target=armv7a-none-eabi", "-mcpu=cortex-a15", "-marm", "-mfloat-abi=hard", "-mfpu=vfpv3", "-mno-unaligned-access"],
        "riscv32" => &["--target=riscv32-unknown-none-elf", "-march=rv32gc", "-mabi=ilp32d", "-mcmodel=medany", "-mno-relax"],
        _ => &["--target=riscv64-unknown-none-elf", "-march=rv64gc", "-mabi=lp64d", "-mcmodel=medany", "-mno-relax"],
    };
    let cache = cache_dir();
    if let Some(cache) = &cache {
        prune(cache);
    }
    parallel(sources.len(), |i| object(&work, cache.as_deref(), target, &sources[i]))?;
    let mut objects: Vec<String> = sources.iter().map(|f| format!("{}.o", f.rsplit_once('.').unwrap().0)).collect();

    // Each .bin gets its own place in memory, so one program can run another.
    // An object file is always larger than the program linked from it.
    let mut slots = Vec::new();
    let mut total = 0u64;
    for i in 0..p.modules.len() {
        let object = work.join(format!("mod{i}.o"));
        let size = (fs::metadata(&object).map_err(io(&object))?.len() + 4096) & !4095;
        slots.push((total, size));
        total += size;
    }

    let base = match arch.as_str() {
        // UEFI firmware keeps memory around 8 MiB for itself, so the kernel starts above it.
        "x86-64" | "x86" => "9M",
        "aarch64" | "arm" => "0x40200000",
        _ => "0x80000000",
    };
    let mut script = format!("ENTRY(_start)\nSECTIONS {{\n  . = {base};\n  .boot : {{ KEEP(*(.multiboot)) }}\n");
    for i in 0..p.modules.len() {
        // Kept whole: programs call into these by address.
        script.push_str(&format!("  .py{i} : {{ KEEP(*mod{i}.o(.text* .rodata* .entry)) }}\n"));
    }
    script.push_str(&format!(
        "  .text : {{ *(.text*) }}\n  .rodata : {{ *(.rodata* .srodata*) }}\n  . = ALIGN(4096);\n  _roots_start = .;\n  .data : {{ *(.data* .sdata*) }}\n  \
         . = ALIGN(16);\n  _bss_start = .;\n  .bss : {{ *(.sbss* .bss*) *(COMMON) . = ALIGN(16); }}\n  _bss_end = .;\n  _roots_end = .;\n  \
         . = ALIGN(4096);\n  .prog (NOLOAD) : {{ _prog_start = .; . += {total}; _prog_end = .; }}\n  .heap (NOLOAD) : {{ *(.pagetables) *(.heap) }}\n  \
         . = ALIGN(4096);\n  _ramfs = .;\n  .ramfs : {{ KEEP(*(.ramfs)) }}\n  _image_end = .;\n  /DISCARD/ : {{ *(.ARM.exidx*) }}\n}}\n"
    ));
    write(&work.join("link.ld"), script)?;
    let kernel = if x86 { work.join("iso/boot/kernel.elf") } else { out.join(format!("{name}.elf")) };
    let link = |objects: &[String]| -> Result<()> {
        run(Command::new("ld.lld")
            .current_dir(&work)
            .args(["-nostdlib", "--gc-sections", "-z", "max-page-size=4096", "-T", "link.ld", "-o"])
            .arg(&kernel)
            .args(objects))?;
        Ok(())
    };
    link(&objects)?;

    let bins = programs(&work, &kernel, &slots, id)?;
    let bin_names: Vec<String> = p.modules.iter().map(|m| Path::new(&m.file).with_extension("bin").display().to_string()).collect();
    for (file, bin) in bin_names.iter().zip(&bins) {
        if p.assets.iter().any(|a| a == file) {
            return Err(Box::new(Error::plain(file, "FileExistsError", "this file has the same path as a compiled .bin")));
        }
        // Each .bin is also left beside its .py.
        write(&root.join(file), bin)?;
    }

    let disk = out.join("disk.img");
    if on_disk {
        stage(&root, &work, &p, &bin_names, &bins)?;
        if installable {
            // The disk to install on; left alone if something was installed there.
            if !disk.exists() {
                fs::File::create(&disk).and_then(|f| f.set_len(128 * 1024 * 1024)).map_err(io(&disk))?;
            }
        } else {
            fill_disk(&work, &disk)?;
        }
    } else {
        // Nothing before this section moves, so the .bin addresses stay right.
        write(&work.join("ramfs.bin"), ram_image(&root, &p, &bin_names, &bins)?)?;
        write(&work.join("files.S"), ".section .ramfs, \"a\"\n.incbin \"ramfs.bin\"\n")?;
        object(&work, None, target, "files.S")?;
        objects.push("files.o".into());
        link(&objects)?;
    }

    let mut image = fs::read(&kernel).map_err(io(&kernel))?;
    elf::strip(&mut image).ok_or_else(|| fail("the linker made a bad kernel"))?;
    write(&kernel, &image)?;

    let kernel_modules = if p.kernel.is_empty() {
        "core only".to_string()
    } else {
        p.kernel.iter().map(|k| format!("kernel.{k}")).collect::<Vec<_>>().join(", ")
    };
    let summary = format!("Start: {main}\nKernel modules: {kernel_modules}");

    if !x86 {
        let elf = kernel.display();
        let machine: &[&str] = match arch.as_str() {
            "aarch64" => &["aarch64", "-M", "virt", "-cpu", "cortex-a57"],
            "arm" => &["arm", "-M", "virt", "-cpu", "cortex-a15"],
            "riscv32" => &["riscv32", "-M", "virt", "-bios", "none"],
            _ => &["riscv64", "-M", "virt", "-bios", "none"],
        };
        let mut qemu = vec![format!("qemu-system-{}", machine[0])];
        add(&mut qemu, &machine[1..]);
        // A window for graphics, with a USB keyboard and mouse in it; otherwise the terminal is enough.
        add(&mut qemu, if has("gui") { &["-serial", "stdio", "-device", "ramfb"] } else { &["-nographic"] });
        add(&mut qemu, &["-kernel", &elf.to_string()]);
        if has("sound") {
            add(&mut qemu, &["-audiodev", "pa,id=snd", "-device", "AC97,audiodev=snd"]);
        }
        if has("http") || has("net") {
            add(&mut qemu, &["-netdev", "user,id=net", "-device", "e1000,netdev=net"]);
        }
        let disk_here = out.join("disk.img").is_file() && on_disk;
        if has("gui") || disk_here {
            add(&mut qemu, &["-device", "qemu-xhci,id=x"]);
        }
        if has("gui") {
            add(&mut qemu, &["-device", "usb-kbd", "-device", "usb-mouse"]);
        }
        if disk_here {
            // These machines have no disk of their own: the files are on a USB drive.
            add(&mut qemu, &["-drive", &format!("file={},format=raw,if=none,id=d", option(&disk)), "-device", "usb-storage,drive=d"]);
        }
        return Ok((format!("Built {elf} ({arch})\n{summary}\nRun:  {}", shown(&qemu)), qemu));
    }

    let iso = out.join(format!("{name}.iso"));
    if installable {
        disk_image(&work, &image)?;
        install_iso(&work, &image, &iso, font.is_some())?;
    } else {
        make_iso(&work, cache.as_deref(), &image, &iso, font.is_some())?;
    }

    let mut report = format!("Built {} ({arch})\n{summary}", iso.display());
    let mut qemu = Vec::new();
    add(&mut qemu, &["qemu-system-x86_64", "-cdrom", &iso.to_string_lossy()]);
    if on_disk {
        report.push_str(&format!("\nDisk: {}", disk.display()));
        add(&mut qemu, &["-drive", &format!("file={},format=raw,if=ide,index=0", option(&disk)), "-boot", if installable { "order=dc" } else { "d" }]);
    }
    if installable {
        report.push_str("\nAfter kernel.os.install(), it ejects the CD and the next start is from the disk.");
    }
    if has("sound") {
        add(&mut qemu, &["-audiodev", "pa,id=snd", "-device", "AC97,audiodev=snd", "-machine", "pcspk-audiodev=snd"]);
    }
    if has("http") || has("net") {
        add(&mut qemu, &["-netdev", "user,id=net", "-device", "e1000,netdev=net"]);
    }
    report.push_str(&format!("\nRun:  {}", shown(&qemu)));
    Ok((report, qemu))
}

fn add(command: &mut Vec<String>, words: &[&str]) {
    command.extend(words.iter().map(|w| w.to_string()));
}

/// A path inside a QEMU option list, where a comma is written twice.
fn option(path: &Path) -> String {
    path.display().to_string().replace(',', ",,")
}

/// The command as it can be pasted into a shell.
fn shown(command: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./,=:+".contains(c);
    let words = command.iter().map(|w| if w.chars().all(plain) { w.clone() } else { format!("'{}'", w.replace('\'', "'\\''")) });
    words.collect::<Vec<_>>().join(" ")
}

fn grub(name: &str, other: &str) -> Command {
    Command::new(if program_path(name).is_some() { name } else { other })
}

fn platform(name: &str) -> Option<PathBuf> {
    ["/usr/lib/grub", "/usr/share/grub2", "/usr/lib/grub2"].iter().map(|d| Path::new(d).join(name)).find(|d| d.is_dir())
}

/// The boot menu of an installed OS: this OS, then whatever else the disk holds.
const INSTALLED_MENU: &str = r#"set default=0
set others=0
if [ "$grub_platform" = "efi" ]; then
  insmod efi_gop
  set gfxpayload=1280x800x32,1024x768x32,auto
else
  set gfxpayload=text
fi
menuentry "ospy" {
  search --no-floppy --file --set=root /boot/ospy/menu.cfg
  multiboot2 /boot/kernel.elf
}
for dev in (hd*,*); do
  for dir in /boot/grub /grub /boot/grub2 /grub2 /@/boot/grub; do
    if [ -f $dev$dir/grub.cfg ]; then
      menuentry "Other system ($dir on $dev)" "$dev$dir" {
        set prefix="$2"
        configfile "$2/grub.cfg"
      }
      set others=1
    fi
  done
  if [ "$grub_platform" = "efi" ]; then
    if [ -f $dev/EFI/Microsoft/Boot/bootmgfw.efi ]; then
      menuentry "Windows ($dev)" "$dev" {
        chainloader $2/EFI/Microsoft/Boot/bootmgfw.efi
      }
      set others=1
    fi
  elif [ -f $dev/bootmgr ]; then
    menuentry "Windows ($dev)" {
      search --no-floppy --file --set=root /bootmgr
      ntldr /bootmgr
    }
    set others=1
  fi
done
menuentry "ospy, leaving USB to the firmware" {
  search --no-floppy --file --set=root /boot/ospy/menu.cfg
  multiboot2 /boot/kernel.elf nousb
}
if [ $others = 1 ]; then
  set timeout=5
else
  set timeout=0
fi
# Holding Shift shows this menu, for a PC whose USB keyboard the OS cannot drive.
if keystatus --shift; then
  set timeout=-1
fi
"#;

/// A whole bootable disk as `kernel.os.install()` writes it: GRUB for BIOS, then one
/// FAT32 partition with the kernel and the OS's files. It travels on the CD, compressed.
fn disk_image(work: &Path, kernel: &[u8]) -> Result<()> {
    const START: u64 = 2048; // sectors before the partition, where GRUB sits
    let grub_files = platform("i386-pc").ok_or_else(|| fail("installing needs GRUB's i386-pc files"))?;
    let tree = work.join("disk");
    // GRUB on the disk looks for its menu, so it boots from any partition.
    write(&work.join("installed.cfg"), "search --no-floppy --file --set=root /boot/ospy/menu.cfg\nset prefix=($root)/boot/grub\nconfigfile ($root)/boot/ospy/menu.cfg\n")?;
    // What it needs to start this OS, and to find and start the others on the disk.
    const MODULES: [&str; 19] = ["keystatus", "regexp", "echo", "linux", "gzio", "part_msdos", "part_gpt", "fat", "ext2", "btrfs", "xfs", "ntfs", "search", "search_fs_file", "configfile", "normal", "multiboot2", "test", "chain"];
    let image_of = |format: &str, out: &str, extra: &[&str]| -> Result<()> {
        run(grub("grub-mkimage", "grub2-mkimage")
            .current_dir(work)
            .args(["-O", format, "-c", "installed.cfg", "-p", "/boot/grub", "-o", out])
            .args(MODULES)
            .args(extra))?;
        Ok(())
    };
    image_of("i386-pc", "core.img", &["biosdisk", "ntldr"])?;
    let uefi = platform("x86_64-efi").is_some();
    if uefi {
        image_of("x86_64-efi", "disk.efi", &["efi_gop"])?;
    }
    let core = fs::read(work.join("core.img")).map_err(io(work))?;
    let boot = fs::read(grub_files.join("boot.img")).map_err(io(&grub_files))?;
    if boot.len() < 440 || core.len() as u64 > (START - 1) * 512 {
        return Err(fail("GRUB's boot files are not the expected size"));
    }
    // Room for the files and the kernel, and some to spare; FAT32 cannot be much smaller.
    let files: u64 = walk(&tree).map_err(io(&tree))?;
    let sectors = (40 * 1024 * 1024 + 2 * files + kernel.len() as u64).next_multiple_of(1024 * 1024) / 512;
    let mut mbr = boot[..440].to_vec();
    mbr.resize(512, 0);
    mbr[446..454].copy_from_slice(&[0x80, 0x20, 0x21, 0, 0x0C, 0xFE, 0xFF, 0xFF]);
    mbr[454..458].copy_from_slice(&(START as u32).to_le_bytes());
    mbr[458..462].copy_from_slice(&((sectors - START) as u32).to_le_bytes());
    mbr[510..].copy_from_slice(&[0x55, 0xAA]);
    let path = work.join("iso/boot/disk.img");
    let file = fs::File::create(&path).map_err(io(&path))?;
    file.set_len(sectors * 512).map_err(io(&path))?;
    use std::os::unix::fs::FileExt;
    file.write_all_at(&mbr, 0).and_then(|()| file.write_all_at(&core, 512)).map_err(io(&path))?;
    drop(file);
    let mut target = path.clone().into_os_string();
    target.push(format!("@@{}", START * 512));
    run(Command::new("mformat").arg("-i").arg(&target).args(["-F", "-c", "1", "-v", "OSPY", "-T"]).arg((sectors - START).to_string()).arg("::"))?;
    copy_tree(work, &target)?;
    let elf = work.join("kernel.copy");
    write(&elf, kernel)?;
    if !tree.join("boot").is_dir() {
        run(Command::new("mmd").arg("-i").arg(&target).arg("::/boot"))?;
    }
    run(Command::new("mcopy").arg("-i").arg(&target).arg("-o").arg(&elf).arg("::/boot/kernel.elf"))?;
    let mut put = |folders: &[&str], from: &Path, to: &str| -> Result<()> {
        for folder in folders {
            // It may be there already, from the OS's own files.
            let _ = Command::new("mmd").arg("-i").arg(&target).args(["-D", "s", folder]).output();
        }
        run(Command::new("mcopy").arg("-i").arg(&target).arg("-o").arg(from).arg(to))?;
        Ok(())
    };
    write(&work.join("menu.cfg"), INSTALLED_MENU)?;
    put(&["::/boot/ospy"], &work.join("menu.cfg"), "::/boot/ospy/menu.cfg")?;
    if uefi {
        put(&["::/EFI", "::/EFI/BOOT"], &work.join("disk.efi"), "::/EFI/BOOT/BOOTX64.EFI")?;
    }
    let mut wanted = std::collections::HashSet::new();
    sign::sums(&tree, &mut wanted).and_then(|()| sign::sign(&path, START as usize * 512, &wanted)).map_err(io(&path))?;
    // The CD's copy is held in memory while installing, so it ends where the files do
    // (and a little room to write in). The rest of the partition is free space.
    let image = fs::read(&path).map_err(io(&path))?;
    let used = image.iter().rposition(|&b| b != 0).map_or(0, |at| at + 1);
    let keep = (used + 1024 * 1024).next_multiple_of(512).min(image.len());
    fs::File::options().write(true).open(&path).and_then(|f| f.set_len(keep as u64)).map_err(io(&path))?;
    run(Command::new("gzip").args(["-n", "-f"]).arg(&path))?;
    Ok(())
}

/// The bytes of all files under a folder.
fn walk(folder: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        total += if entry.file_type()?.is_dir() { walk(&entry.path())? } else { entry.metadata()?.len() };
    }
    Ok(total)
}

/// GRUB for UEFI as one file with what it needs built in, both as the small disk
/// the firmware boots from and as a plain file for tools that copy a CD onto a stick.
fn efi_loader(work: &Path) -> Result<()> {
    // Finds the CD it came from and reads the menu there.
    write(&work.join("early.cfg"), "search --set=root --file /boot/kernel.elf\nset prefix=($root)/boot/grub\nconfigfile $prefix/grub.cfg\n")?;
    let boot = work.join("iso/EFI/BOOT");
    fs::create_dir_all(&boot).map_err(io(&boot))?;
    let loader = boot.join("BOOTX64.EFI");
    run(grub("grub-mkimage", "grub2-mkimage")
        .current_dir(work)
        .args(["-O", "x86_64-efi", "-c", "early.cfg", "-p", "/boot/grub", "-o"])
        .arg(&loader)
        .args(["iso9660", "search", "search_fs_file", "configfile", "normal", "multiboot2", "gzio", "test", "keystatus", "efi_gop", "part_gpt", "part_msdos"]))?;
    let size = fs::metadata(&loader).map_err(io(&loader))?.len() + 256 * 1024;
    let disk = work.join("iso/efi.img");
    fs::File::create(&disk).and_then(|f| f.set_len(size.next_multiple_of(64 * 1024))).map_err(io(&disk))?;
    run(Command::new("mformat").arg("-i").arg(&disk).arg("::"))?;
    run(Command::new("mmd").arg("-i").arg(&disk).args(["::/EFI", "::/EFI/BOOT"]))?;
    run(Command::new("mcopy").arg("-i").arg(&disk).arg(&loader).arg("::/EFI/BOOT/BOOTX64.EFI"))?;
    Ok(())
}

/// The CD's menu. It starts at once, unless Shift is held to reach the second entry.
const MENU: &str = r#"set timeout=0
set default=0
if keystatus --shift; then
  set timeout=-1
fi
menuentry "ospy" {
  if [ "$grub_platform" = "efi" ]; then
    insmod efi_gop
    set gfxpayload=1280x800x32,1024x768x32,auto
  else
    set gfxpayload=text
  fi
  multiboot2 /boot/kernel.elf
  boot
}
menuentry "ospy, leaving USB to the firmware" {
  set gfxpayload=text
  multiboot2 /boot/kernel.elf nousb
  boot
}
"#;

/// UEFI boot needs GRUB's EFI files, mtools and the font. Without them, only BIOS files go on the CD.
fn uefi(has_font: bool) -> bool {
    has_font && platform("x86_64-efi").is_some() && program_path("mformat").is_some()
}

/// Makes a CD from what is in `work/iso`.
fn mkrescue(work: &Path, efi: bool, to: &Path) -> Result<()> {
    // Fedora and others call it grub2-mkrescue.
    let mut command = grub("grub-mkrescue", "grub2-mkrescue");
    let bios = platform("i386-pc");
    // Left to itself, grub-mkrescue adds every platform it has, several MB of them.
    if let Some(bios) = &bios {
        command.arg("-d").arg(bios);
        if efi {
            efi_loader(work)?;
        }
    }
    // Only what the one menu entry needs.
    command
        .args(["--install-modules=multiboot2 gzio normal part_acorn part_amiga part_apple part_bsd part_dfly part_dvh part_gpt part_msdos part_plan part_sun part_sunpc all_video test keystatus", "--locales=", "--fonts=", "--themes=", "-o"])
        .arg(to)
        .arg(work.join("iso"));
    if efi && bios.is_some() {
        command.args(["--", "-boot_image", "any", "next", "-boot_image", "any", "efi_path=efi.img", "-boot_image", "isolinux", "partition_entry=gpt_basdat"]);
    }
    run(&mut command)?;
    Ok(())
}

/// The CD of an OS that can install itself: it also carries the disk to write.
fn install_iso(work: &Path, kernel: &[u8], iso: &Path, has_font: bool) -> Result<()> {
    write(&work.join("iso/boot/grub/grub.cfg"), MENU.replace("  boot\n}", "  module2 /boot/disk.img.gz\n  boot\n}"))?;
    write(&work.join("iso/boot/kernel.elf"), kernel)?;
    mkrescue(work, uefi(has_font), iso)
}

/// The bootable CD. GRUB's part never changes, so it is made once around an
/// empty space and each kernel is written straight into that space.
fn make_iso(work: &Path, cache: Option<&Path>, kernel: &[u8], iso: &Path, has_font: bool) -> Result<()> {
    const MARK: &[u8] = b"ospy: the kernel is written here";
    let efi = uefi(has_font);
    let space = kernel.len().next_power_of_two().max(64 * 1024);

    let mut h = std::collections::hash_map::DefaultHasher::new();
    (MENU, platform("i386-pc"), efi, space, 6).hash(&mut h);
    stamp("grub-mkrescue", &mut h);
    stamp("grub2-mkrescue", &mut h);
    let template = cache.unwrap_or(work).join(format!("{:016x}.iso", h.finish()));
    if !template.is_file() {
        write(&work.join("iso/boot/grub/grub.cfg"), MENU)?;
        let mut blank = MARK.to_vec();
        blank.resize(space, 0);
        write(&work.join("iso/boot/kernel.elf"), blank)?;
        // Through a temporary name, so another build never sees half a file.
        let tmp = template.with_extension(format!("{}", std::process::id()));
        mkrescue(work, efi, &tmp)?;
        fs::rename(&tmp, &template).map_err(io(&template))?;
    }
    // Where the empty space is gets written down, so the template is searched only once.
    let mark = template.with_extension("at");
    let known = fs::read_to_string(&mark).ok().and_then(|t| t.parse::<u64>().ok());
    let at = match known {
        Some(at) => at,
        None => {
            let image = fs::read(&template).map_err(io(&template))?;
            // Files start on 2048 byte boundaries.
            let at = (0..image.len().saturating_sub(space))
                .step_by(2048)
                .find(|&at| image[at..].starts_with(MARK))
                .ok_or_else(|| fail(format!("{} is damaged; delete it and build again", template.display())))?;
            write(&mark, at.to_string())?;
            at as u64
        }
    };
    // A copy shares the unchanged blocks on filesystems that can, and only the kernel is written.
    fs::copy(&template, iso).map_err(io(iso))?;
    let mut block = kernel.to_vec();
    block.resize(space, 0);
    let file = fs::OpenOptions::new().write(true).open(iso).map_err(io(iso))?;
    std::os::unix::fs::FileExt::write_all_at(&file, &block, at).map_err(io(iso))
}

/// Links every Python file as a program that `run()` can load: it sits in its own
/// slot of the program area and calls into the running kernel by address.
fn programs(work: &Path, kernel: &Path, slots: &[(u64, u64)], id: u32) -> Result<Vec<Vec<u8>>> {
    let linked = fs::read(kernel).map_err(io(kernel))?;
    let symbols = elf::symbols(&linked).ok_or_else(|| fail("cannot read the kernel's symbols"))?;
    let mut provide = String::new();
    let mut start = None;
    for (symbol, addr) in symbols {
        if symbol == "_prog_start" {
            start = Some(addr);
        }
        provide.push_str(&format!("PROVIDE({symbol} = 0x{addr:x});\n"));
    }
    let start = start.ok_or_else(|| fail("no program area in the kernel"))?;
    write(&work.join("symbols.ld"), provide)?;
    parallel(slots.len(), |i| {
        let script = format!(
            "INCLUDE symbols.ld\nSECTIONS {{\n  . = 0x{:x};\n  .prog : {{ KEEP(*(.entry)) *(.text*) *(.rodata*) *(.data*) *(.bss*) *(COMMON) }}\n  /DISCARD/ : {{ *(.ARM.exidx*) }}\n}}\n",
            start + slots[i].0
        );
        write(&work.join(format!("prog{i}.ld")), script)?;
        run(Command::new("ld.lld").current_dir(work).args([
            "-nostdlib", "--oformat=binary", "-e", &format!("_entry{i}"), "-T", &format!("prog{i}.ld"), "-o", &format!("prog{i}.raw"),
            &format!("mod{i}.o"),
        ]))?;
        Ok(())
    })?;
    slots
        .iter()
        .enumerate()
        .map(|(i, (offset, size))| {
            let path = work.join(format!("prog{i}.raw"));
            let code = fs::read(&path).map_err(io(&path))?;
            if code.len() as u64 > *size {
                return Err(fail("a program is larger than its slot"));
            }
            // Header read by runtime/exec.c: magic, build, load address.
            let mut bin = b"OSPY".to_vec();
            bin.extend(id.to_le_bytes());
            bin.extend((start + offset).to_le_bytes());
            bin.extend(code);
            Ok(bin)
        })
        .collect()
}

/// The files of an OS without a disk, in the form runtime/ramfs.c reads.
fn ram_image(root: &Path, p: &project::Project, bin_names: &[String], bins: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut image = Vec::new();
    let mut add = |path: &str, folder: bool, data: &[u8]| {
        image.extend((path.len() as u32 + 1).to_le_bytes());
        image.extend((folder as u32).to_le_bytes());
        image.extend((data.len() as u64).to_le_bytes());
        for part in [format!("/{path}").as_bytes(), data] {
            image.extend(part);
            image.push(0);
            while image.len() % 8 != 0 {
                image.push(0);
            }
        }
    };
    for folder in &p.folders {
        add(folder, true, &[]);
    }
    for file in &p.assets {
        let path = root.join(file);
        add(file, false, &fs::read(&path).map_err(io(&path))?);
    }
    for (file, bin) in bin_names.iter().zip(bins) {
        add(file, false, bin);
    }
    image.extend([0; 16]); // a zero length ends the list
    Ok(image)
}

/// Makes the FAT32 disk match the OS folder, with .bin files in place of .py.
/// Files the OS created itself are kept.
/// Lays out in one folder what goes on a disk.
fn stage(root: &Path, work: &Path, p: &project::Project, bin_names: &[String], bins: &[Vec<u8>]) -> Result<()> {
    let tree = work.join("disk");
    fs::create_dir_all(&tree).map_err(io(&tree))?;
    for folder in &p.folders {
        let dir = tree.join(folder);
        fs::create_dir_all(&dir).map_err(io(&dir))?;
    }
    for file in &p.assets {
        fs::copy(root.join(file), tree.join(file)).map_err(io(&tree))?;
    }
    for (file, bin) in bin_names.iter().zip(bins) {
        write(&tree.join(file), bin)?;
    }
    Ok(())
}

/// Copies the staged folder onto a disk image; `target` is mtools' name for the file system in it.
fn copy_tree(work: &Path, target: &std::ffi::OsStr) -> Result<()> {
    let tree = work.join("disk");
    let entries: Vec<PathBuf> = fs::read_dir(&tree).map_err(io(&tree))?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>().map_err(io(&tree))?;
    run(Command::new("mcopy").arg("-i").arg(target).args(["-o", "-s", "-Q"]).args(entries).arg("::/"))?;
    Ok(())
}

fn fill_disk(work: &Path, disk: &Path) -> Result<()> {
    if !disk.exists() {
        fs::File::create(disk).and_then(|f| f.set_len(64 * 1024 * 1024)).map_err(io(disk))?;
        run(Command::new("mformat").arg("-i").arg(disk).args(["-F", "::"]))?;
    }
    copy_tree(work, disk.as_os_str())?;
    let mut wanted = std::collections::HashSet::new();
    sign::sums(&work.join("disk"), &mut wanted).and_then(|()| sign::sign(disk, 0, &wanted)).map_err(io(disk))
}
