//! The calls of the `kernel` modules.

use super::*;

impl<'a> Compiler<'a> {
    pub(super) fn kernel_call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, path: &str) -> Result<Val> {
        let place = self.place(b.m, e);
        let none = val("0", NONE);
        // Settings are read at build time by `settings()`; nothing runs for them.
        if path == "kernel.cpu.arch" || path == "kernel.filesys.type" {
            return Ok(none);
        }
        // These two need the whole disk machinery in the build.
        if path == "kernel.os.install" || path == "kernel.os.installed" || path == "kernel.os.grub_entry" {
            self.uses.insert("install");
        }
        if path == "kernel.tasks.spawn" {
            return self.spawn(b, e, c);
        }
        let Some(row) = path.strip_prefix("kernel.").and_then(|name| TABLE.lines().find(|l| l.split(' ').next() == Some(name))) else {
            return Err(self.err(b.m, e, "AttributeError", format!("`{path}` does not exist")));
        };
        // Its code is only in the build when some file imports it.
        let module = path.split('.').nth(1).unwrap_or("");
        if !self.p.kernel.contains(module) {
            return Err(self.err(b.m, e, "ImportError", format!("add `import kernel.{module}` to use `{path}`")));
        }
        let strs = self.t.keyed("list[str]".into(), K::List(STR));
        let ty = |code: &str| match code {
            "i" => INT,
            "f" => FLOAT,
            "s" => STR,
            "b" => BOOL,
            _ => strs,
        };
        let (mut params, mut ret) = (Vec::new(), NONE);
        for word in row.split(' ').skip(1) {
            match word.split_once(':') {
                Some((name, rest)) => {
                    let (code, default) = rest.split_once('=').unwrap_or((rest, ""));
                    params.push((name, ty(code), default));
                }
                None => ret = ty(&word[1..]),
            }
        }
        // `kernel.tasks.exec` is `run`; the rest are named after their module.
        let func = match path["kernel.".len()..].replace('.', "_") {
            name if name == "tasks_exec" => "py_run".to_string(),
            name => format!("k_{}", name.replace("filesys_", "fs_")),
        };
        let given = c.args.len() + c.keywords.len();
        if given > params.len() {
            return Err(self.err(b.m, e, "TypeError", format!("{path}() takes at most {} argument(s)", params.len())));
        }
        // With only a name, mkdir and mkfile work in the current folder.
        let shift = (params.first().map_or(false, |p| p.0 == "dir") && c.args.len() == 1 && c.keywords.is_empty()) as usize;
        let mut slots: Vec<Option<String>> = vec![None; params.len()];
        for (i, node) in c.args.iter().enumerate() {
            let v = self.expr(b, node)?;
            slots[i + shift] = Some(self.coerce(b, node, v, params[i + shift].1)?.c);
        }
        for k in &c.keywords {
            let name = k.arg.as_ref().map(|a| a.to_string()).unwrap_or_default();
            let Some(i) = params.iter().position(|p| p.0 == name).filter(|i| slots[*i].is_none()) else {
                return Err(self.err(b.m, e, "TypeError", format!("{path}() has no parameter `{name}` to set here")));
            };
            let v = self.expr(b, &k.value)?;
            slots[i] = Some(self.coerce(b, &k.value, v, params[i].1)?.c);
        }
        let mut list = Vec::new();
        for (slot, p) in slots.into_iter().zip(&params) {
            list.push(match slot {
                Some(v) => v,
                None => match p.2 {
                    "" => return Err(self.err(b.m, e, "TypeError", format!("{path}() is missing the argument `{}`", p.0))),
                    text if p.1 == STR => self.string(b, e, text)?.c,
                    number => number.to_string(),
                },
            });
        }
        list.push(place);
        let call = format!("{func}({})", list.join(", "));
        if ret == NONE {
            b.line(format!("{call};"));
            Ok(none)
        } else {
            Ok(self.value(b, ret, call))
        }
    }
}

/// The `kernel` functions: name, `parameter:type[=left out]`, then `>result`.
/// Types: i int, f float, s str, b bool, L list of str.
const TABLE: &str = "\
os.shutdown
os.reboot
os.install erase:b=0 alongside:b=0 bootloader:b=1
os.grub_entry >s
os.installed >b
usb.devices >L
time.now >s
time.time >i
time.sleep seconds:f
time.sleep_ms ms:i
sound.beep frequency:i ms:i
sound.play path:s
http.get url:s >s
http.post url:s body:s >s
tasks.run
tasks.pause
tasks.exec path:s
filesys.mkdir dir:s=. name:s
filesys.mkfile dir:s=. name:s
filesys.rmdir path:s
filesys.rmfile path:s
filesys.ls path:s=. >L
filesys.write path:s contents:s
filesys.read path:s >s
filesys.cd path:s
filesys.cwd >s
filesys.exists path:s >b
filesys.isdir path:s >b
screen.clear
screen.color fg:s bg:s=black
screen.move x:i y:i
screen.put x:i y:i text:s
screen.width >i
screen.height >i
screen.x >i
screen.y >i
screen.cursor visible:b
keyboard.key >s
keyboard.poll >s
mouse.x >i
mouse.y >i
mouse.left >b
mouse.right >b
mouse.middle >b
gui.start width:i=0 height:i=0
gui.stop
gui.show
gui.fps limit:i
gui.clear color:i=0
gui.pixel x:i y:i color:i
gui.rect x:i y:i width:i height:i color:i
gui.line x0:i y0:i x1:i y1:i color:i
gui.circle x:i y:i radius:i color:i
gui.text x:i y:i text:s color:i=16777215 scale:i=1
gui.text_width text:s scale:i=1 >i
gui.text_height scale:i=1 >i
gui.font path:s
gui.get x:i y:i >i
gui.rgb r:i g:i b:i >i
gui.frame x:i y:i width:i height:i color:i
gui.triangle x0:i y0:i x1:i y1:i x2:i y2:i color:i
gui.ring x:i y:i radius:i color:i
gui.image x:i y:i path:s
gui.width >i
gui.height >i
gui.sprite x:i y:i rows:L color:i=16777215 scale:i=1";
