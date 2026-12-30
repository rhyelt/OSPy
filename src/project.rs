//! Loads `main.py` and every file it imports, and reads the `kernel.*` settings.

use crate::error::{Error, Result};
use rustpython_parser::{ast, ast::Ranged, Parse};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

pub struct Module {
    /// Dotted import name, e.g. `apps.beep`.
    pub name: String,
    /// Path inside the project folder, e.g. `apps/beep.py`.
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
}

pub const KERNEL_READY: &[&str] = &["time", "filesys", "cpu", "sound", "http", "tasks", "screen", "gui", "keyboard", "mouse"];
const KERNEL_PLANNED: &[&str] = &["memory", "disk"];

pub fn load(root: &Path) -> Result<Project> {
    if root.join("kernel").is_dir() || root.join("kernel.py").is_file() {
        return Err(Box::new(Error::plain("kernel", "ImportError", "`kernel` is reserved; rename your file or folder")));
    }
    if !root.join("main.py").is_file() {
        return Err(Box::new(Error::plain(&root.display().to_string(), "FileNotFoundError", "the project folder needs a main.py")));
    }
    let mut project = Project { modules: Vec::new(), kernel: BTreeSet::new() };
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut queue = vec![("main".to_string(), "main.py".to_string())];
    seen.insert("main".into(), ());

    while let Some((name, file)) = queue.pop() {
        let src = std::fs::read_to_string(root.join(&file))
            .map_err(|e| Box::new(Error::plain(&file, "OSError", e.to_string())))?;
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
                    let file = [format!("{rel}.py"), format!("{rel}/__init__.py")]
                        .into_iter()
                        .find(|f| root.join(f).is_file());
                    found = file.is_some() || root.join(&rel).is_dir();
                    if let Some(file) = file {
                        if seen.insert(name.clone(), ()).is_none() {
                            queue.push((name, file));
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
