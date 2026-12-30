//! What the program asks of the build: processor and disk.

use super::*;

/// Reads `kernel.cpu.arch()` and `kernel.filesys.type()`, which are build settings.
/// The architecture to build for, and whether the files live on a disk.
pub fn settings(p: &Project, host: &str, bits: Option<u32>) -> Result<(String, bool)> {
    let mut found: Vec<(&str, String, Box<Error>)> = Vec::new();
    for module in &p.modules {
        let mut table: HashMap<String, String> = HashMap::new();
        for stmt in &module.body {
            match stmt {
                Stmt::Import(i) => {
                    for a in &i.names {
                        let full = a.name.to_string();
                        match &a.asname {
                            Some(x) => {
                                table.insert(x.to_string(), full);
                            }
                            None if full.starts_with("kernel") => {
                                table.insert("kernel".into(), "kernel".into());
                            }
                            None => {}
                        }
                    }
                }
                Stmt::ImportFrom(i) if i.module.as_ref().map(|m| m.as_str()) == Some("kernel") => {
                    for a in &i.names {
                        table.insert(a.asname.as_ref().unwrap_or(&a.name).to_string(), format!("kernel.{}", a.name));
                    }
                }
                _ => {}
            }
        }
        for stmt in &module.body {
            let Stmt::Expr(x) = stmt else { continue };
            let Expr::Call(c) = &*x.value else { continue };
            let Some(path) = dotted(&c.func) else { continue };
            let (first, rest) = path.split_once('.').unwrap_or((&path, ""));
            let Some(base) = table.get(first) else { continue };
            let full = if rest.is_empty() { base.clone() } else { format!("{base}.{rest}") };
            let key = match full.as_str() {
                "kernel.cpu.arch" => "arch",
                "kernel.filesys.type" => "fs",
                _ => continue,
            };
            let value = match (c.args.len(), c.args.first().and_then(literal_str), c.keywords.is_empty()) {
                (1, Some(v), true) => v.to_string(),
                _ => return Err(module.err(stmt, "TypeError", format!("{full}() takes one fixed string, e.g. \"{}\"", if key == "arch" { "x86-64" } else { "fat32" }))),
            };
            found.push((key, value, module.err(stmt, "ValueError", "")));
        }
    }

    let mut arch = None;
    let mut fs: Option<String> = None;
    for (key, value, mut at) in found {
        if key == "arch" {
            if arch.is_some() {
                at.msg = "kernel.cpu.arch() may appear only once in the whole OS".into();
                return Err(at);
            }
            if !ARCHES.contains(&value.as_str()) {
                at.msg = format!("unknown architecture \"{value}\"; use one of {}", ARCHES.join(", "));
                return Err(at);
            }
            arch = Some(value);
        } else {
            if value != "fat32" {
                at.msg = format!("filesystem \"{value}\" is not supported yet; only \"fat32\"");
                return Err(at);
            }
            fs = Some(value);
        }
    }
    let chosen = arch.is_some();
    let mut arch = arch.unwrap_or_else(|| if host == "x86_64" { "x86-64".into() } else { host.to_string() });
    if let Some(bits) = bits {
        // Each processor family and its other width.
        const PAIRS: [(&str, &str); 3] = [("x86", "x86-64"), ("arm", "aarch64"), ("riscv32", "riscv64")];
        if let Some((narrow, wide)) = PAIRS.iter().find(|p| arch == p.0 || arch == p.1) {
            let other = if bits == 32 { narrow } else { wide };
            if arch != *other {
                // A processor the program names is not swapped for another family member, except on x86's own default.
                if chosen {
                    let width = if arch == *narrow { 32 } else { 64 };
                    return Err(Box::new(Error::plain("main.py", "ValueError", format!("--{bits}bit does not match the {width}-bit architecture \"{arch}\""))));
                }
                arch = other.to_string();
            }
        }
    }
    if !ARCHES.contains(&arch.as_str()) {
        return Err(Box::new(Error::plain("main.py", "ValueError", format!("your computer is {arch}, which is not supported; call kernel.cpu.arch()"))));
    }
    if arch != "x86-64" && arch != "x86" {
        let disk = fs.is_some();
        if let Some(k) = p.kernel.iter().find(|k| matches!(k.as_str(), "sound" | "http" | "gui" | "mouse") || (disk && k.as_str() == "filesys")) {
            return Err(Box::new(Error::plain("main.py", "ImportError", format!("`kernel.{k}` has drivers only for x86-64, not {arch}"))));
        }
    }
    Ok((arch, fs.is_some()))
}
