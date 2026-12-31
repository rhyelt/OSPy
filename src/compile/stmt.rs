//! Statements.

use super::*;

impl<'a> Compiler<'a> {
    // ----- statements -----

    pub(super) fn stmts(&mut self, b: &mut Body, list: &[Stmt]) -> Result<()> {
        for s in list {
            self.stmt(b, s)?;
        }
        Ok(())
    }

    /// Before `return`, `break` or `continue`: leave the `try` blocks being exited.
    pub(super) fn leave_tries(&mut self, b: &mut Body, min_loops: usize) -> Result<()> {
        let mut inner = Vec::new();
        while b.tries.last().map_or(false, |t| t.loops >= min_loops) {
            let t = b.tries.pop().unwrap();
            if t.handler {
                b.line("py_pop();".into());
            }
            for f in &t.close {
                b.line(format!("py_close({f});"));
            }
            self.stmts(b, &t.finally)?;
            inner.push(t);
        }
        b.tries.extend(inner.into_iter().rev());
        Ok(())
    }

    /// The body of a loop already started, then its `else`, which `break` jumps over.
    fn loop_rest(&mut self, b: &mut Body, body: &[Stmt], orelse: &[Stmt]) -> Result<()> {
        let after = (!orelse.is_empty()).then(|| format!("e{}", b.temp()));
        b.breaks.push(after.clone());
        b.loops += 1;
        self.stmts(b, body)?;
        b.loops -= 1;
        b.breaks.pop();
        b.line("}".into());
        if let Some(after) = after {
            self.stmts(b, orelse)?;
            b.line(format!("{after}:;"));
        }
        Ok(())
    }

    pub(super) fn stmt(&mut self, b: &mut Body, s: &Stmt) -> Result<()> {
        let m = b.m;
        match s {
            Stmt::Pass(_) | Stmt::Global(_) | Stmt::Nonlocal(_) => {}
            Stmt::FunctionDef(f) => self.nested(b, s, f)?,
            Stmt::Expr(e) if matches!(*e.value, Expr::Yield(_) | Expr::YieldFrom(_)) => {
                let Some(elem) = b.yields else {
                    return Err(self.err(m, s, "SyntaxError", "`yield` belongs inside a function"));
                };
                match &*e.value {
                    Expr::Yield(y) => {
                        let v = match &y.value {
                            Some(x) => self.raw(b, x)?,
                            None => val("0", NONE),
                        };
                        let v = self.coerce(b, s, v, elem)?;
                        let slot = self.slot(&v);
                        b.line(format!("py_yield(gen, {slot});"));
                    }
                    Expr::YieldFrom(y) => {
                        let item = self.open_loop(b, &y.value)?;
                        let [item] = <[Val; 1]>::try_from(item).map_err(|_| self.err(m, s, "SyntaxError", "`yield from` needs one value at a time"))?;
                        let v = self.coerce(b, s, item, elem)?;
                        let slot = self.slot(&v);
                        b.line(format!("py_yield(gen, {slot});"));
                        b.line("}".into());
                    }
                    _ => {}
                }
            }
            Stmt::Expr(e) => {
                if !matches!(*e.value, Expr::Constant(_)) {
                    let v = self.raw(b, &e.value)?;
                    b.line(format!("(void)({});", v.c));
                }
            }
            Stmt::Assign(a) if matches!((&a.targets[..], &*a.value), ([Expr::Tuple(t)], Expr::Tuple(_)) if !t.elts.iter().any(|x| x.is_starred_expr())) => {
                let (Expr::Tuple(to), Expr::Tuple(from)) = (&a.targets[0], &*a.value) else { unreachable!() };
                if to.elts.len() != from.elts.len() {
                    return Err(self.err(m, s, "ValueError", "both sides need the same number of values"));
                }
                // All values are read before any name changes.
                let values = from.elts.iter().map(|e| self.raw(b, e)).collect::<Result<Vec<_>>>()?;
                for (t, v) in to.elts.iter().zip(values) {
                    self.assign(b, t, v)?;
                }
            }
            Stmt::Assign(a) => {
                let v = self.raw(b, &a.value)?;
                for t in &a.targets {
                    self.assign(b, t, v.clone())?;
                }
            }
            Stmt::AnnAssign(a) => {
                let ty = self.annotation(m, &a.annotation)?;
                // The hint decides the type, even before the value is looked at.
                self.declare_target(b, &a.target, ty)?;
                if let Some(value) = &a.value {
                    let v = self.raw(b, value)?;
                    let v = self.coerce(b, &**value, v, ty)?;
                    self.assign(b, &a.target, v)?;
                }
            }
            Stmt::AugAssign(a) => self.aug_assign(b, a)?,
            Stmt::Delete(d) => {
                for t in &d.targets {
                    if let Expr::Name(n) = t {
                        let place = self.place(m, s);
                        let (slot, flag, _) = self.variable(b, t, n.id.as_str())?;
                        b.line(format!("py_need({flag}, \"name '{}' is not defined\", {place});", n.id));
                        b.line(format!("{slot} = 0; {flag} = 0;"));
                        continue;
                    }
                    let Expr::Subscript(x) = t else {
                        return Err(self.err(m, s, "SyntaxError", "`del` works on a name or `container[key]`"));
                    };
                    let c = self.expr(b, &x.value)?;
                    let i = self.expr(b, &x.slice)?;
                    let place = self.place(m, s);
                    match self.kind(b, t, c.ty)? {
                        K::List(_) => {
                            self.unify(m, t, INT, i.ty)?;
                            b.line(format!("py_pop_at({}, {}, {place});", c.c, i.c));
                        }
                        K::Dict(k, _) => {
                            let i = self.coerce(b, t, i, k)?;
                            let d = self.desc(k);
                            let slot = self.slot(&i);
                            b.line(format!("py_dict_pop({}, {slot}, &{d}, {place});", c.c));
                        }
                        K::Var => {}
                        _ => return Err(self.err(m, t, "TypeError", "this does not support `del`")),
                    }
                }
            }
            Stmt::If(i) => {
                let t = self.condition(b, &i.test)?;
                b.line(format!("if ({t}) {{"));
                self.stmts(b, &i.body)?;
                b.line("} else {".into());
                self.stmts(b, &i.orelse)?;
                b.line("}".into());
            }
            Stmt::While(w) => {
                b.line("for (;;) {".into());
                let t = self.condition(b, &w.test)?;
                b.line(format!("if (!{t}) break;"));
                self.loop_rest(b, &w.body, &w.orelse)?;
            }
            Stmt::For(f) => {
                let items = self.open_loop(b, &f.iter)?;
                self.assign_loop(b, &f.target, items)?;
                self.loop_rest(b, &f.body, &f.orelse)?;
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                if b.loops == 0 {
                    return Err(self.err(m, s, "SyntaxError", "`break` and `continue` belong inside a loop"));
                }
                let loops = b.loops;
                self.leave_tries(b, loops)?;
                b.line(match (s, b.breaks.last()) {
                    (Stmt::Break(_), Some(Some(after))) => format!("goto {after};"),
                    (Stmt::Break(_), _) => "break;".into(),
                    _ => "continue;".into(),
                });
            }
            Stmt::Return(r) => {
                let Some(func) = &b.func else {
                    return Err(self.err(m, s, "SyntaxError", "`return` outside a function"));
                };
                let _ = func;
                if b.yields.is_some() {
                    if r.value.as_deref().is_some_and(|v| !is_none(v)) {
                        return Err(self.err(m, s, "SyntaxError", "a generator cannot return a value yet"));
                    }
                    self.leave_tries(b, 0)?;
                    b.line("return;".into());
                    return Ok(());
                }
                let want = b.ret;
                let v = match &r.value {
                    Some(e) => self.raw(b, e)?,
                    None => val("0", NONE),
                };
                let v = self.coerce(b, s, v, want)?;
                let kept = self.value(b, want, v.c);
                self.leave_tries(b, 0)?;
                b.line("py_leave();".into());
                b.line(format!("return {};", kept.c));
            }
            Stmt::With(w) => {
                let mut files = Vec::new();
                for item in &w.items {
                    let v = self.expr(b, &item.context_expr)?;
                    self.unify(m, &item.context_expr, FILE, v.ty)?;
                    if let Some(t) = &item.optional_vars {
                        self.assign(b, t, v.clone())?;
                    }
                    files.push(v.c);
                }
                // Files are closed on every way out, so written data is never lost.
                let n = b.tmp;
                b.tmp += 1;
                b.line(format!("{{ Handler w{n}; py_push(&w{n}); if (py_setjmp(w{n}.ctx) == 0) {{"));
                b.tries.push(Try { handler: true, finally: Vec::new(), close: files.clone(), loops: b.loops });
                self.stmts(b, &w.body)?;
                b.tries.pop();
                b.line("py_pop();".into());
                for f in &files {
                    b.line(format!("py_close({f});"));
                }
                b.line(format!("}} else {{ Exc ew{n} = py_state.exc;"));
                for f in &files {
                    b.line(format!("py_close({f});"));
                }
                b.line(format!("py_throw(ew{n}); }} }}"));
            }
            Stmt::Try(t) => self.try_stmt(b, s, t)?,
            Stmt::Raise(r) => self.raise(b, s, r)?,
            Stmt::Assert(a) => {
                let t = self.condition(b, &a.test)?;
                b.line(format!("if (!{t}) {{"));
                let msg = match &a.msg {
                    Some(e) => {
                        let v = self.expr(b, e)?;
                        self.to_str(b, &**e, v)?
                    }
                    None => self.string(b, s, "")?,
                };
                let place = self.place(m, s);
                b.line(format!("py_raise(\"AssertionError\", {}, {place});", msg.c));
                b.line("}".into());
            }
            Stmt::Import(i) => {
                self.top_level_only(b, s)?;
                for a in &i.names {
                    self.run_import(b, a.name.as_str());
                }
            }
            Stmt::ImportFrom(i) => {
                self.top_level_only(b, s)?;
                let base = i.module.as_ref().map(|x| x.to_string()).unwrap_or_default();
                self.run_import(b, &base);
                for a in &i.names {
                    self.run_import(b, &format!("{base}.{}", a.name));
                }
            }
            Stmt::ClassDef(c) if self.errors.contains_key(c.name.as_str()) => {}
            Stmt::ClassDef(_) => {
                return Err(self.err(m, s, "SyntaxError", "define this at the top level of a file, not inside a block"))
            }
            _ => return Err(self.err(m, s, "SyntaxError", "this statement is not supported yet")),
        }
        Ok(())
    }

    pub(super) fn try_stmt(&mut self, b: &mut Body, s: &Stmt, t: &ast::StmtTry) -> Result<()> {
        let n = b.tmp;
        b.tmp += 1;
        if !t.finalbody.is_empty() {
            b.line(format!("{{ Handler hf{n}; py_push(&hf{n}); if (py_setjmp(hf{n}.ctx) == 0) {{"));
            b.tries.push(Try { handler: true, finally: t.finalbody.clone(), close: Vec::new(), loops: b.loops });
        }
        if t.handlers.is_empty() {
            self.stmts(b, &t.body)?;
            self.stmts(b, &t.orelse)?;
        } else {
            b.line(format!("{{ Handler h{n}; py_push(&h{n}); if (py_setjmp(h{n}.ctx) == 0) {{"));
            b.tries.push(Try { handler: true, finally: Vec::new(), close: Vec::new(), loops: b.loops });
            self.stmts(b, &t.body)?;
            b.tries.pop();
            b.line("py_pop();".into());
            self.stmts(b, &t.orelse)?;
            b.line("} else {".into());
            b.line(format!("Exc e{n} = py_state.exc;"));
            b.handling.push(format!("e{n}"));
            let mut closers = 0;
            let mut catch_all = false;
            for (hi, h) in t.handlers.iter().enumerate() {
                let ast::ExceptHandler::ExceptHandler(h) = h;
                let mut wanted = Vec::new();
                match h.type_.as_deref() {
                    None => catch_all = true,
                    Some(Expr::Tuple(x)) => wanted.extend(x.elts.iter().map(|e| dotted(e).unwrap_or_default())),
                    Some(e) => wanted.push(dotted(e).unwrap_or_default()),
                }
                let mut matches = BTreeSet::new();
                for w in &wanted {
                    let short = w.rsplit('.').next().unwrap_or("").to_string();
                    if short == "Exception" || short == "BaseException" {
                        catch_all = true;
                        continue;
                    }
                    if !self.errors.contains_key(&short) && short != "AssertionError" {
                        return Err(self.err(b.m, s, "NameError", format!("`{w}` is not an exception")));
                    }
                    // This class and everything that derives from it.
                    for name in self.errors.keys().cloned().chain([short.clone()]) {
                        let mut at = name.clone();
                        while !at.is_empty() {
                            if at == short {
                                matches.insert(name.clone());
                                break;
                            }
                            at = self.errors.get(&at).cloned().unwrap_or_default();
                        }
                    }
                }
                if catch_all {
                    b.line("{".into());
                } else {
                    let list: Vec<String> = matches.iter().map(|x| c_string(x)).collect();
                    b.line(format!("static const char *const c{n}_{hi}[] = {{{}, 0}};", list.join(", ")));
                    b.line(format!("if (py_exc_in(c{n}_{hi})) {{"));
                }
                if let Some(name) = &h.name {
                    let msg = self.value(b, STR, format!("e{n}.msg"));
                    let target = Expr::Name(ast::ExprName { range: h.range, id: name.clone(), ctx: ast::ExprContext::Store });
                    self.assign(b, &target, msg)?;
                }
                self.stmts(b, &h.body)?;
                closers += 1;
                if catch_all {
                    b.line("}".into());
                    break;
                }
                b.line("} else {".into());
            }
            if !catch_all {
                b.line(format!("py_throw(e{n});"));
                for _ in 0..closers {
                    b.line("}".into());
                }
            } else {
                for _ in 1..closers {
                    b.line("}".into());
                }
            }
            b.handling.pop();
            b.line("} }".into());
        }
        if !t.finalbody.is_empty() {
            b.tries.pop();
            b.line("py_pop();".into());
            self.stmts(b, &t.finalbody)?;
            b.line("} else {".into());
            b.line(format!("Exc ef{n} = py_state.exc;"));
            self.stmts(b, &t.finalbody)?;
            b.line(format!("py_throw(ef{n});"));
            b.line("} }".into());
        }
        Ok(())
    }

    pub(super) fn raise(&mut self, b: &mut Body, s: &Stmt, r: &ast::StmtRaise) -> Result<()> {
        let place = self.place(b.m, s);
        let Some(exc) = &r.exc else {
            let Some(current) = b.handling.last().cloned() else {
                return Err(self.err(b.m, s, "RuntimeError", "bare `raise` belongs inside `except`"));
            };
            b.line(format!("py_throw({current});"));
            return Ok(());
        };
        let (name, args): (Option<String>, &[Expr]) = match &**exc {
            Expr::Call(c) => (dotted(&c.func), &c.args),
            other => (dotted(other), &[]),
        };
        let name = name.map(|n| n.rsplit('.').next().unwrap_or("").to_string()).unwrap_or_default();
        if !(self.errors.contains_key(&name) || name == "AssertionError") || args.len() > 1 {
            return Err(self.err(b.m, s, "TypeError", "write `raise SomeError(\"message\")`"));
        }
        let msg = match args.first() {
            // Like Python, a KeyError shows its value quoted.
            Some(e) if self.is_key_error(&name) => {
                let v = self.expr(b, e)?;
                let d = self.desc(v.ty);
                let slot = self.slot(&v);
                self.value(b, STR, format!("py_show({slot}, &{d}, {place})"))
            }
            Some(e) => {
                let v = self.expr(b, e)?;
                self.to_str(b, e, v)?
            }
            None => self.string(b, s, "")?,
        };
        b.line(format!("py_raise({}, {}, {place});", c_string(&name), msg.c));
        Ok(())
    }

    /// KeyError itself, or a class made from it.
    fn is_key_error(&self, name: &str) -> bool {
        let mut at = name;
        for _ in 0..=self.errors.len() {
            if at == "KeyError" {
                return true;
            }
            let Some(parent) = self.errors.get(at) else { break };
            at = parent;
        }
        false
    }

    pub(super) fn top_level_only(&self, b: &Body, s: &Stmt) -> Result<()> {
        if b.func.is_some() {
            return Err(self.err(b.m, s, "SyntaxError", "imports must be at the top level of a file"));
        }
        Ok(())
    }

    /// Runs the top-level code of an imported module (and its packages) once.
    pub(super) fn run_import(&mut self, b: &mut Body, full: &str) {
        let parts: Vec<&str> = full.split('.').collect();
        for n in 1..=parts.len() {
            if let Some(t) = self.module_index(&parts[..n].join(".")) {
                b.line(format!("init{t}();"));
            }
        }
    }
}
