//! The calls of the `kernel` modules.

use super::*;

impl<'a> Compiler<'a> {
    pub(super) fn kernel_call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, path: &str) -> Result<Val> {
        let place = self.place(b.m, e);
        let none = val("0", NONE);
        // Settings are read at build time by `settings()`; nothing runs for them.
        if path == "kernel.cpu.arch" {
            return Ok(none);
        }
        // These two need the whole disk machinery in the build.
        if path == "kernel.os.install" || path == "kernel.os.installed" || path == "kernel.os.grub_entry" {
            self.uses.insert("install");
        }
        if path == "kernel.tasks.spawn" {
            return self.spawn(b, e, c);
        }
        // These take a list of any type.
        if matches!(path, "kernel.random.choice" | "kernel.random.shuffle" | "kernel.random.sample") {
            return self.random_call(b, e, c, path);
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

impl<'a> Compiler<'a> {
    fn random_call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, path: &str) -> Result<Val> {
        let place = self.place(b.m, e);
        if !self.p.kernel.contains("random") {
            return Err(self.err(b.m, e, "ImportError", format!("add `import kernel.random` to use `{path}`")));
        }
        let name = &path["kernel.random.".len()..];
        let wanted = if name == "sample" { 2 } else { 1 };
        if c.args.len() != wanted || !c.keywords.is_empty() {
            return Err(self.err(b.m, e, "TypeError", format!("{path}() takes {wanted} argument(s)")));
        }
        let seq = self.expr(b, &c.args[0])?;
        let kind = self.kind(b, e, seq.ty)?;
        match (name, kind) {
            (_, K::Var) => Ok(self.later(b, e)),
            ("choice", K::Str) => Ok(self.value(b, STR, format!("k_random_letter({}, {place})", seq.c))),
            ("choice", K::List(item)) => {
                let slot = self.unslot(&format!("k_random_choice({}, {place})", seq.c), item);
                Ok(self.value(b, item, slot))
            }
            ("shuffle", K::List(_)) => {
                b.line(format!("k_random_shuffle({}, {place});", seq.c));
                Ok(val("0", NONE))
            }
            ("sample", K::List(_)) => {
                let k = self.expr(b, &c.args[1])?;
                let k = self.coerce(b, &c.args[1], k, INT)?;
                Ok(self.value(b, seq.ty, format!("k_random_sample({}, {}, {place})", seq.c, k.c)))
            }
            _ => Err(self.err(b.m, e, "TypeError", format!("{path}() needs a list, not {}", self.t.name(seq.ty)))),
        }
    }

    /// `kernel.math.pi` and the other constants.
    pub(super) fn constant(&mut self, b: &mut Body, e: &Expr, path: &str) -> Option<Result<Val>> {
        let text = match path.strip_prefix("kernel.math.")? {
            "pi" => "3.14159265358979311600e+00",
            "tau" => "6.28318530717958623200e+00",
            "e" => "2.71828182845904509080e+00",
            "inf" => "__builtin_inf()",
            "nan" => "__builtin_nan(\"\")",
            _ => return None,
        };
        Some(if self.p.kernel.contains("math") {
            Ok(self.value(b, FLOAT, text.to_string()))
        } else {
            Err(self.err(b.m, e, "ImportError", format!("add `import kernel.math` to use `{path}`")))
        })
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
time.ms >i
net.connect host:s port:i timeout:f=10
net.send data:s
net.recv timeout:f=10 >s
net.ready >b
net.close
sound.beep frequency:i ms:i
sound.play path:s
http.get url:s >s
http.post url:s body:s >s
tasks.run
tasks.pause
tasks.exec path:s
math.sin x:f >f
math.cos x:f >f
math.tan x:f >f
math.asin x:f >f
math.acos x:f >f
math.atan x:f >f
math.sqrt x:f >f
math.exp x:f >f
math.log2 x:f >f
math.log10 x:f >f
math.fabs x:f >f
math.degrees x:f >f
math.radians x:f >f
math.atan2 y:f x:f >f
math.hypot x:f y:f >f
math.pow x:f y:f >f
math.fmod x:f y:f >f
math.log x:f base:f=__builtin_nan(\"\") >f
math.isnan x:f >b
math.isinf x:f >b
math.isfinite x:f >b
math.floor x:f >i
math.ceil x:f >i
math.trunc x:f >i
math.isqrt n:i >i
math.factorial n:i >i
math.gcd a:i b:i >i
math.lcm a:i b:i >i
random.random >f
random.uniform a:f b:f >f
random.randint a:i b:i >i
random.randrange start:i stop:i=(-9223372036854775807LL-1) step:i=1 >i
random.seed n:i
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
