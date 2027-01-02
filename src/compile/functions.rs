//! Whole functions: plain ones, nested ones and generators.

use super::*;
use super::decorators;

impl<'a> Compiler<'a> {
    pub(super) fn function(&mut self, m: usize, cname: String, f: &ast::StmtFunctionDef) -> Result<String> {
        let sig = self.funcs[&cname].clone();
        let mut b = Body::new(m, Some(cname.clone()));
        // Inside a classmethod, `cls` is the class.
        let cls = f.args.args.first().and_then(|a| a.def.arg.strip_prefix(decorators::CLS)).zip(self.method_class.get(&cname).copied());
        let hidden = cls.and_then(|(name, class)| self.names[m].insert(name.to_string(), Sym::Class(class)));
        let code = self.define(&mut b, f, &cname, &sig.params, sig.ret, false);
        if let Some((name, _)) = cls {
            match hidden {
                Some(was) => self.names[m].insert(name.to_string(), was),
                None => self.names[m].remove(name),
            };
        }
        code
    }

    /// One function's C code. A `closure` is handed its cells through `self`.
    pub(super) fn define(&mut self, b: &mut Body, f: &ast::StmtFunctionDef, cname: &str, params: &[(String, Ty)], ret: Ty, closure: bool) -> Result<String> {
        let m = b.m;
        b.ret = ret;
        if yields(&f.body) {
            let K::Gen(elem, sent, back) = self.t.kind(ret) else { unreachable!() };
            b.yields = Some((elem, sent, back));
        }
        b.local_names = local_names(&f.body);
        b.local_names.extend(b.captured.iter().cloned());
        for (p, ty) in params {
            b.local_names.insert(p.clone());
            b.locals.insert(p.clone(), *ty);
            b.params.insert(p.clone());
        }
        b.cells = used_inside(&f.body).into_iter().filter(|n| b.local_names.contains(n)).chain(b.captured.iter().cloned()).collect();
        for name in b.cells.clone() {
            self.variable(b, f, &name)?;
        }
        walk(&f.body, &mut |s| b.has_try |= matches!(s, Stmt::Try(_) | Stmt::With(_)));
        self.stmts(b, &f.body)?;
        let mut gives_value = false;
        walk(&f.body, &mut |s| gives_value |= matches!(s, Stmt::Return(r) if r.value.as_deref().is_some_and(|v| !is_none(v))));
        // One that only sometimes has a value to give back may give None.
        if let Some((.., back)) = b.yields {
            if !gives_value {
                self.t.optional(back);
            }
        }
        if b.yields.is_none() && !gives_value && !matches!(self.t.kind(ret), K::Class(_)) && !self.t.unify(ret, NONE) {
            return Err(self.err(m, f, "TypeError", format!("`{}` never returns a value but its hint says it does", f.name)));
        }
        let place = self.place(m, f);
        // Locals changed inside `try` must survive the jump to `except`.
        let keep = if b.has_try { "volatile " } else { "" };
        let (mut decls, undo) = self.cells(b, &place);
        for (v, ty) in &b.locals {
            if b.cells.contains(v) {
                continue;
            }
            if !b.params.contains(v) {
                decls.push_str(&format!("    {} {keep}v_{v} = 0;\n", self.t.c(*ty)));
            }
            decls.push_str(&format!("    _Bool {keep}s_{v} = {};\n", b.params.contains(v) as u8));
        }
        if b.yields.is_some() {
            return Ok(self.generator(b, cname, params, ret, closure, &place, &decls, &undo));
        }
        let end = match self.t.kind(ret) {
            K::None | K::Var | K::Class(_) | K::Opt(_) => "    py_leave();\n    return 0;\n".to_string(),
            _ => format!("    py_fail(\"TypeError\", \"function ended without returning a value\", {place});\n"),
        };
        let mut list: Vec<String> = closure.then(|| "Closure *self".to_string()).into_iter().collect();
        for (n, t) in params {
            // A parameter kept in a cell is copied there first, under another name.
            let prefix = if b.cells.contains(n) { "p" } else { "v" };
            list.push(format!("{} {prefix}_{n}", self.t.c(*t)));
        }
        let list = if list.is_empty() { "void".into() } else { list.join(", ") };
        let unused = if closure { "    (void)self;\n" } else { "" };
        Ok(format!("{} {cname}({list}) {{\n{unused}    py_enter({place});\n{decls}{}{end}}}\n{undo}", self.t.c(ret), b.out))
    }

    pub(super) fn generator_type(&mut self, m: usize, f: &ast::StmtFunctionDef, ret: Ty, key: &str) -> Result<()> {
        let elem = self.t.var(format!("{key}.yield"));
        let sent = self.t.var(format!("{key}.sent"));
        let back = self.t.var(format!("{key}.back"));
        let ty = self.t.keyed(format!("{key}.generator"), K::Gen(elem, sent, back));
        self.unify(m, f, ret, ty)
    }

    /// A generator is two C functions: one that packs up the arguments, and the
    /// body, which runs on the generator's own stack.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn generator(&mut self, b: &Body, cname: &str, params: &[(String, Ty)], ret: Ty, closure: bool, place: &str, decls: &str, undo: &str) -> String {
        let mut list: Vec<String> = closure.then(|| "Closure *self".to_string()).into_iter().collect();
        let (mut pack, mut unpack) = (String::new(), String::new());
        let first = closure as usize;
        if closure {
            pack.push_str("    args[0] = (u64)(__UINTPTR_TYPE__)self;\n");
            unpack.push_str("    Closure *self = (Closure *)(__UINTPTR_TYPE__)args[0];\n    (void)self;\n");
        }
        for (i, (n, t)) in params.iter().enumerate() {
            list.push(format!("{} a_{n}", self.t.c(*t)));
            let slot = self.slot(&val(format!("a_{n}"), *t));
            pack.push_str(&format!("    args[{}] = {slot};\n", first + i));
            let raw = self.unslot(&format!("args[{}]", first + i), *t);
            let prefix = if b.cells.contains(n) { "p" } else { "v" };
            unpack.push_str(&format!("    {} {prefix}_{n} = {raw};\n", self.t.c(*t)));
        }
        let count = list.len();
        let list = if list.is_empty() { "void".into() } else { list.join(", ") };
        format!(
            "void {cname}_body(Gen *gen) {{\n    u64 *args = py_gen_args(gen);\n    (void)args;\n{unpack}    py_enter({place});\n{decls}{}}}\n{undo}\
             {} {cname}({list}) {{\n    Gen *gen = py_gen({cname}_body, {count}, {place});\n    u64 *args = py_gen_args(gen);\n    (void)args;\n{pack}    return gen;\n}}\n",
            b.out,
            self.t.c(ret),
        )
    }

    /// Declares a function's cells, and `v_name` and `s_name` as ways into them.
    /// Also returns the lines that forget those names again.
    pub(super) fn cells(&mut self, b: &Body, place: &str) -> (String, String) {
        let (mut decls, mut undo) = (String::new(), String::new());
        for v in &b.cells {
            let shape = format!("struct {{ {} v; _Bool s; }} *c_{v}", self.t.c(b.locals[v]));
            match b.captured.iter().position(|c| c == v) {
                Some(i) => decls.push_str(&format!("    {shape} = (void *)(__UINTPTR_TYPE__)self->cap[{}];\n", b.ndefaults + i)),
                None => {
                    decls.push_str(&format!("    {shape} = py_alloc(sizeof *c_{v}, {place});\n"));
                    if b.params.contains(v) {
                        decls.push_str(&format!("    c_{v}->v = p_{v}; c_{v}->s = 1;\n"));
                    }
                }
            }
            decls.push_str(&format!("#define v_{v} (c_{v}->v)\n#define s_{v} (c_{v}->s)\n"));
            undo.push_str(&format!("#undef v_{v}\n#undef s_{v}\n"));
        }
        (decls, undo)
    }

    /// A record of a C function and the cells it works with.
    pub(super) fn closure(&mut self, b: &mut Body, node: &impl Ranged, ty: Ty, fname: &str, defaults: &[String], cells: &[String]) -> Val {
        let place = self.place(b.m, node);
        let v = self.value(b, ty, format!("py_alloc(sizeof(Closure) + {} * 8, {place})", defaults.len() + cells.len()));
        b.line(format!("({})->fn = (void *){fname};", v.c));
        for (i, value) in defaults.iter().enumerate() {
            b.line(format!("({})->cap[{i}] = {value};", v.c));
        }
        for (i, name) in cells.iter().enumerate() {
            b.line(format!("({})->cap[{}] = (u64)(__UINTPTR_TYPE__)c_{name};", v.c, defaults.len() + i));
        }
        v
    }

    /// A `def` inside a function.
    pub(super) fn nested(&mut self, b: &mut Body, s: &Stmt, f: &ast::StmtFunctionDef) -> Result<()> {
        let m = b.m;
        let a = &f.args;
        if !a.posonlyargs.is_empty() || !a.kwonlyargs.is_empty() {
            return Err(self.err(m, s, "SyntaxError", "only plain parameters, `*args` and `**kwargs` are supported"));
        }
        let key = self.scoped(b, s, "def");
        let mut params = Vec::new();
        for p in &a.args {
            let ty = match &p.def.annotation {
                Some(hint) => self.annotation(m, hint)?,
                None => self.t.var(format!("{key}p{}", p.def.arg)),
            };
            params.push((p.def.arg.to_string(), ty));
        }
        let plain: Vec<String> = params.iter().map(|p| p.0.clone()).collect();
        if let Some(p) = &a.vararg {
            let elem = match &p.annotation {
                Some(hint) => self.annotation(m, hint)?,
                None => self.t.var(format!("{key}*")),
            };
            let list = self.t.keyed(format!("{key}.args"), K::List(elem));
            self.t.starred.insert(list);
            params.push((p.arg.to_string(), list));
        }
        if let Some(p) = &a.kwarg {
            let value = match &p.annotation {
                Some(hint) => self.annotation(m, hint)?,
                None => self.t.var(format!("{key}**")),
            };
            params.push((p.arg.to_string(), self.t.keyed(format!("{key}.kwargs"), K::Dict(STR, value))));
        }
        let ret = match &f.returns {
            Some(r) => self.annotation(m, r)?,
            None => self.t.var(format!("{key}r")),
        };
        if yields(&f.body) {
            self.generator_type(m, f, ret, &key)?;
        }
        let ty = self.t.func(key.clone(), params.iter().map(|p| p.1).collect(), ret);
        if let K::Func(id) = self.t.kind(ty) {
            self.t.name_params(id, plain);
            if a.vararg.is_some() || a.kwarg.is_some() {
                self.t.rest.insert(id, (a.vararg.is_some(), a.kwarg.is_some()));
            }
        }
        let captured: Vec<String> = free_names(f).into_iter().filter(|n| b.cells.contains(n)).collect();
        let mut inner = Body::new(m, Some(key));
        for name in &captured {
            let ty = self.variable(b, s, name)?.2;
            inner.locals.insert(name.clone(), ty);
        }
        inner.captured = captured.clone();
        let types: Vec<Ty> = params.iter().map(|p| p.1).collect();
        let defaults = self.bound_defaults(b, a, &types, ty)?;
        inner.ndefaults = defaults.len();
        let fname = format!("def{m}_{}", self.anon);
        self.anon += 1;
        let code = self.define(&mut inner, f, &fname, &params, ret, true)?;
        self.thunks.push(format!("static {code}"));
        let value = self.closure(b, s, ty, &fname, &defaults, &captured);
        self.decorate(b, f, value)
    }

    /// Passes a new function through its decorators and gives it its name.
    pub(super) fn decorate(&mut self, b: &mut Body, f: &ast::StmtFunctionDef, mut value: Val) -> Result<()> {
        for d in f.decorator_list.iter().rev() {
            let decorator = self.expr(b, d)?;
            value = self.apply(b, d, &decorator, vec![value])?;
        }
        let name = Expr::Name(ast::ExprName { range: f.range, id: f.name.clone(), ctx: ast::ExprContext::Store });
        self.assign(b, &name, value)
    }
}
