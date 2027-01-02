//! Finds `main.py`, loads every `.py` file in the OS folder and reads the `kernel.*` imports.

use crate::error::{Error, Result};
use rustpython_parser::{ast, ast::Ranged, Parse};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::path::Path;

pub struct Module {
    /// Dotted import name, e.g. `apps.beep`.
    pub name: String,
    /// Path inside the OS folder, e.g. `apps/beep.py`.
    pub file: String,
    pub src: String,
    pub body: Vec<ast::Stmt>,
}

impl Module {
    pub fn err(&self, node: &impl Ranged, kind: &'static str, msg: impl Into<String>) -> Box<Error> {
        Box::new(Error::at(&self.file, &self.src, u32::from(node.range().start()) as usize, kind, msg))
    }
}

pub struct Project {
    /// `main` is always first.
    pub modules: Vec<Module>,
    /// Kernel submodules that are imported anywhere.
    pub kernel: BTreeSet<String>,
    /// Everything else in the folder, which goes into the OS as it is.
    pub assets: Vec<String>,
    /// Folders, parents before children.
    pub folders: Vec<String>,
}

pub const KERNEL_READY: &[&str] = &["time", "filesys", "cpu", "sound", "http", "tasks", "screen", "gui", "keyboard", "mouse", "os", "usb", "math", "random", "net"];
const KERNEL_PLANNED: &[&str] = &["memory", "disk"];

fn error(path: &str, kind: &'static str, msg: impl Into<String>) -> Box<Error> {
    Box::new(Error::plain(path, kind, msg))
}

/// One pass over the folder, level by level. Hidden entries, caches and build
/// output are not part of the OS; folder links are not followed (they can loop).
fn scan(root: &Path, project: &mut Project, sources: &mut Vec<String>) -> Result<()> {
    let mut queue = VecDeque::from([String::new()]);
    while let Some(dir) = queue.pop_front() {
        let fail = |e: std::io::Error| error(&dir, "OSError", e.to_string());
        let mut entries = fs::read_dir(root.join(&dir)).map_err(fail)?.collect::<std::io::Result<Vec<_>>>().map_err(fail)?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            let kind = entry.file_type().map_err(fail)?;
            if name.starts_with('.') || matches!(name.as_str(), "__pycache__" | "node_modules" | "target") {
                continue;
            }
            if kind.is_dir() {
                if !name.ends_with("-build") {
                    project.folders.push(path.clone());
                    queue.push_back(path);
                }
            } else if !root.join(&path).is_file() {
                continue;
            } else if name.ends_with(".py") {
                sources.push(path);
            } else if !name.ends_with(".pyc") {
                project.assets.push(path);
            }
        }
    }
    // A .bin beside its .py is our own output from an earlier build.
    let built: HashSet<String> = sources.iter().map(|s| format!("{}bin", &s[..s.len() - 2])).collect();
    project.assets.retain(|a| !built.contains(a));
    Ok(())
}

/// The folder holding main.py: the top, then `system`, `sys` or `main`, then the
/// shallowest folder that has one.
fn find_main(root: &Path, sources: &[String]) -> Result<String> {
    for dir in ["", "system/", "sys/", "main/"] {
        if sources.iter().any(|s| *s == format!("{dir}main.py")) {
            return Ok(dir.to_string());
        }
    }
    let depth = |s: &str| s.matches('/').count();
    let found: Vec<&String> = sources.iter().filter(|s| s.ends_with("/main.py")).collect();
    let best = found.iter().map(|s| depth(s)).min();
    let found: Vec<&&String> = found.iter().filter(|s| Some(depth(s)) == best).collect();
    match found.as_slice() {
        [one] => Ok(one[..one.len() - "main.py".len()].to_string()),
        [] => Err(error(&root.display().to_string(), "FileNotFoundError", "there is no main.py in this folder or its subfolders")),
        many => {
            let list: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
            Err(error(&root.display().to_string(), "FileExistsError", format!("cannot tell which to start: {}", list.join(", "))))
        }
    }
}

pub fn load(root: &Path) -> Result<Project> {
    let mut project = Project { modules: Vec::new(), kernel: BTreeSet::new(), assets: Vec::new(), folders: Vec::new() };
    let mut sources = Vec::new();
    scan(root, &mut project, &mut sources)?;
    let home = find_main(root, &sources)?;
    // Imports are looked for beside main.py first, then at the top of the folder.
    let bases: Vec<&str> = if home.is_empty() { vec![""] } else { vec![&home, ""] };
    for base in &bases {
        if root.join(format!("{base}kernel")).is_dir() || root.join(format!("{base}kernel.py")).is_file() {
            return Err(error("kernel", "ImportError", "`kernel` is reserved; rename your file or folder"));
        }
    }

    let main = format!("{home}main.py");
    let mut files: HashSet<String> = HashSet::from([main.clone()]);
    let mut names: HashSet<String> = HashSet::from(["main".to_string()]);
    let mut queue = VecDeque::from([("main".to_string(), main)]);
    let mut scripts = sources.into_iter();
    loop {
        let Some((name, file)) = queue.pop_front() else {
            // Files nothing imports are compiled too: run() can start them.
            let Some(file) = scripts.find(|s| !files.contains(s)) else { break };
            files.insert(file.clone());
            let stem = file.trim_end_matches(".py").trim_end_matches("/__init__");
            let mut name = stem.replace('/', ".");
            if !names.insert(name.clone()) {
                name = file.clone();
            }
            queue.push_back((name, file));
            continue;
        };
        let src = fs::read_to_string(root.join(&file)).map_err(|e| error(&file, "OSError", e.to_string()))?;
        let body = ast::Suite::parse(&src, &file).map_err(|e| {
            Box::new(Error::at(&file, &src, u32::from(e.offset) as usize, "SyntaxError", e.error.to_string()))
        })?;
        let module = Module { name, file, src, body };

        for stmt in &module.body {
            let mut wanted: Vec<(String, bool)> = Vec::new(); // (dotted name, must exist)
            match stmt {
                ast::Stmt::Import(i) => {
                    for a in &i.names {
                        wanted.push((a.name.to_string(), true));
                    }
                }
                ast::Stmt::ImportFrom(i) => {
                    if i.level.map_or(false, |l| l.to_u32() > 0) {
                        return Err(module.err(stmt, "ImportError", "relative imports are not supported; use the full name"));
                    }
                    let base = i.module.as_ref().map(|m| m.to_string()).unwrap_or_default();
                    for a in &i.names {
                        if a.name.as_str() == "*" {
                            return Err(module.err(stmt, "ImportError", "`import *` is not supported"));
                        }
                        let sub = format!("{base}.{}", a.name);
                        if base == "kernel" {
                            wanted.push((sub, true));
                        } else {
                            wanted.push((base.clone(), true));
                            wanted.push((sub, false)); // may be a submodule or a name
                        }
                    }
                }
                _ => {}
            }
            for (dotted, required) in wanted {
                let parts: Vec<&str> = dotted.split('.').collect();
                // `typing` only serves hints; the compiler reads those itself.
                if parts[0] == "typing" && !root.join("typing.py").is_file() {
                    continue;
                }
                if parts[0] == "kernel" {
                    if parts.len() == 1 {
                        continue;
                    }
                    let sub = parts[1];
                    if parts.len() == 2 && KERNEL_READY.contains(&sub) {
                        project.kernel.insert(sub.to_string());
                    } else if KERNEL_PLANNED.contains(&sub) {
                        return Err(module.err(stmt, "ImportError", format!("`kernel.{sub}` is planned but not built yet")));
                    } else if parts.len() == 2 {
                        return Err(module.err(stmt, "ModuleNotFoundError", format!("no kernel submodule `{sub}`")));
                    } else if required {
                        return Err(module.err(stmt, "ModuleNotFoundError", format!("no module `{dotted}`")));
                    }
                    continue;
                }
                let mut found = false;
                for n in 1..=parts.len() {
                    let name = parts[..n].join(".");
                    let rel = parts[..n].join("/");
                    let file = bases
                        .iter()
                        .flat_map(|b| [format!("{b}{rel}.py"), format!("{b}{rel}/__init__.py")])
                        .find(|f| root.join(f).is_file());
                    found = file.is_some() || bases.iter().any(|b| root.join(format!("{b}{rel}")).is_dir());
                    if let Some(file) = file {
                        if names.insert(name.clone()) {
                            files.insert(file.clone());
                            queue.push_back((name, file));
                        }
                    }
                    if !found {
                        break;
                    }
                }
                if !found && required {
                    return Err(module.err(
                        stmt,
                        "ModuleNotFoundError",
                        format!("no module `{dotted}` in the project (only your own files and `kernel` can be imported)"),
                    ));
                }
            }
        }
        project.modules.push(module);
    }
    Ok(project)
}
