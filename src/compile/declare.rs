//! Finds every class, function and hint before any code is written.

use super::*;
use super::decorators;

impl<'a> Compiler<'a> {
    // ----- declarations -----

    pub(super) fn annotation(&mut self, m: usize, e: &Expr) -> Result<Ty> {
        let bad = || "type hints may be int, float, bool, str, None, list[..], dict[..] or a class".to_string();
        match e {
            Expr::Constant(c) if c.value == ast::Constant::None => Ok(NONE),
            Expr::Constant(c) => match &c.value {
                // A quoted hint: a class name, possibly written as also allowing None.
                ast::Constant::Str(s) => {
                    let s = s.trim();
                    let inner = s.strip_suffix("None").and_then(|x| x.trim_end().strip_suffix('|'))
                        .or_else(|| s.strip_prefix("None").and_then(|x| x.trim_start().strip_prefix('|')))
                        .or_else(|| s.strip_prefix("Optional[").and_then(|x| x.strip_suffix(']')));
                    let ty = self.named_type(m, inner.unwrap_or(s).trim()).ok_or_else(|| self.err(m, e, "TypeError", bad()))?;
                    Ok(if inner.is_some() { self.or_none(m, e, ty) } else { ty })
                }
                _ => Err(self.err(m, e, "TypeError", bad())),
            },
            Expr::Name(_) | Expr::Attribute(_) => {
                dotted(e).and_then(|n| self.named_type(m, &n)).ok_or_else(|| self.err(m, e, "TypeError", bad()))
            }
            Expr::BinOp(o) if o.op == ast::Operator::BitOr && (is_none(&o.left) || is_none(&o.right)) => {
                let inner = if is_none(&o.left) { &o.right } else { &o.left };
                let ty = self.annotation(m, inner)?;
                Ok(self.or_none(m, e, ty))
            }
            Expr::Subscript(s) => match dotted(&s.value).as_deref() {
                Some("Optional" | "typing.Optional") => {
                    let ty = self.annotation(m, &s.slice)?;
                    Ok(self.or_none(m, e, ty))
                }
                Some("list") => {
                    let elem = self.annotation(m, &s.slice)?;
                    let key = self.key(m, e, "hint");
                    Ok(self.t.keyed(key, K::List(elem)))
                }
                // What a generator function gives back: the first part is what it yields.
                Some("Iterator" | "Iterable" | "Generator" | "typing.Iterator" | "typing.Iterable" | "typing.Generator") => {
                    let parts: Vec<&Expr> = match &*s.slice {
                        Expr::Tuple(t) if !t.elts.is_empty() => t.elts.iter().collect(),
                        other => vec![other],
                    };
                    let elem = self.annotation(m, parts[0])?;
                    let key = self.key(m, e, "hint");
                    // `Generator[yields, sent, returns]`; what is not said is worked out.
                    let sent = match parts.get(1).filter(|x| !is_none(x)) {
                        Some(x) => self.annotation(m, x)?,
                        None => self.t.var(format!("{key}s")),
                    };
                    let back = match parts.get(2).filter(|x| !is_none(x)) {
                        Some(x) => self.annotation(m, x)?,
                        None => self.t.var(format!("{key}r")),
                    };
                    Ok(self.t.keyed(key, K::Gen(elem, sent, back)))
                }
                Some("set") => {
                    let elem = self.annotation(m, &s.slice)?;
                    let key = self.key(m, e, "hint");
                    Ok(self.t.keyed(key, K::Set(elem)))
                }
                Some("tuple") => {
                    let parts = match &*s.slice {
                        Expr::Tuple(t) => t.elts.iter().collect(),
                        other => vec![other],
                    };
                    let items = parts.into_iter().map(|p| self.annotation(m, p)).collect::<Result<Vec<_>>>()?;
                    let key = self.key(m, e, "hint");
                    Ok(self.t.tuple(key, items))
                }
                Some("dict") => match &*s.slice {
                    Expr::Tuple(t) if t.elts.len() == 2 => {
                        let k = self.annotation(m, &t.elts[0])?;
                        let v = self.annotation(m, &t.elts[1])?;
                        let key = self.key(m, e, "hint");
                        Ok(self.t.keyed(key, K::Dict(k, v)))
                    }
                    _ => Err(self.err(m, e, "TypeError", "write dict[key_type, value_type]")),
                },
                _ => Err(self.err(m, e, "TypeError", bad())),
            },
            _ => Err(self.err(m, e, "TypeError", bad())),
        }
    }

    /// The type of a hint that also allows None.
    fn or_none(&mut self, m: usize, e: &Expr, ty: Ty) -> Ty {
        if matches!(self.t.kind(ty), K::Class(_) | K::Opt(_) | K::None) {
            return ty;
        }
        let key = self.key(m, e, "optional");
        self.t.keyed(key, K::Opt(ty))
    }

    pub(super) fn named_type(&mut self, m: usize, name: &str) -> Option<Ty> {
        Some(match name {
            "int" => INT,
            "float" => FLOAT,
            "bool" => BOOL,
            "str" => STR,
            _ => {
                let c = match self.names[m].get(name) {
                    Some(Sym::Class(c)) => *c,
                    _ => {
                        let (module, class) = name.rsplit_once('.')?;
                        let t = self.module_index(module)?;
                        self.classes.iter().position(|c| c.module == t && c.name == class)?
                    }
                };
                self.class_type(c)
            }
        })
    }

    pub(super) fn class_type(&mut self, c: usize) -> Ty {
        self.t.keyed(format!("class{c}"), K::Class(c))
    }

    pub(super) fn signature(&mut self, m: usize, cname: &str, f: &ast::StmtFunctionDef, class: Option<usize>) -> Result<()> {
        if !f.decorator_list.is_empty() && class.is_some() {
            return Err(self.err(m, f, "SyntaxError", "a special method cannot be decorated"));
        }
        let a = &f.args;
        if !a.posonlyargs.is_empty() || !a.kwonlyargs.is_empty() {
            return Err(self.err(m, f, "SyntaxError", "only plain parameters are supported yet"));
        }
        let mut params = Vec::new();
        let mut defaults = Vec::new();
        for (i, p) in a.args.iter().enumerate() {
            let ty = match (&p.def.annotation, class) {
                (_, Some(c)) if i == 0 => self.class_type(c),
                (Some(hint), _) => self.annotation(m, hint)?,
                (None, _) => self.t.var(format!("{cname}.{}", p.def.arg)),
            };
            if p.default.is_some() {
                let slot = format!("gd_{cname}_{}", p.def.arg);
                self.defaults.insert(slot.clone(), ty);
                defaults.push((slot, ty));
            }
            params.push((p.def.arg.to_string(), ty));
        }
        if let Some(p) = &a.vararg {
            let elem = match &p.annotation {
                Some(hint) => self.annotation(m, hint)?,
                None => self.t.var(format!("{cname}.*")),
            };
            let list = self.t.keyed(format!("{cname}.args"), K::List(elem));
            self.t.starred.insert(list);
            params.push((p.arg.to_string(), list));
        }
        if let Some(p) = &a.kwarg {
            let value = match &p.annotation {
                Some(hint) => self.annotation(m, hint)?,
                None => self.t.var(format!("{cname}.**")),
            };
            params.push((p.arg.to_string(), self.t.keyed(format!("{cname}.kwargs"), K::Dict(STR, value))));
        }
        if class.is_some() && params.is_empty() {
            return Err(self.err(m, f, "TypeError", "a method needs a `self` parameter"));
        }
        let ret = match &f.returns {
            Some(r) => self.annotation(m, r)?,
            None => self.t.var(format!("{cname}.return")),
        };
        if yields(&f.body) {
            self.generator_type(m, f, ret, cname)?;
        }
        if self.funcs.insert(cname.to_string(), Func { params, ret, defaults, star: a.vararg.is_some(), kw: a.kwarg.is_some() }).is_some() {
            return Err(self.err(m, f, "SyntaxError", format!("`{}` is defined twice", f.name)));
        }
        Ok(())
    }

    pub(super) fn declare(&mut self) -> Result<()> {
        for (name, parent) in BUILTIN_ERRORS {
            self.errors.insert(name.to_string(), parent.to_string());
        }
        // Classes and functions first, so hints and imports can refer to them.
        for (m, module) in self.p.modules.iter().enumerate() {
            let mut table = HashMap::new();
            for stmt in &module.body {
                match stmt {
                    Stmt::FunctionDef(f) => {
                        // A decorated function is whatever its decorators give back: a variable.
                        let sym = if f.decorator_list.is_empty() { Sym::Func(format!("f{m}_{}", f.name)) } else { Sym::Global(m, f.name.to_string()) };
                        table.insert(f.name.to_string(), sym);
                    }
                    Stmt::ClassDef(c) => {
                        if !c.decorator_list.is_empty() || !c.keywords.is_empty() {
                            return Err(module.err(stmt, "SyntaxError", "this kind of class is not supported yet"));
                        }
                        let name = c.name.to_string();
                        match c.bases.first().filter(|_| c.bases.len() == 1).map(|b| dotted(b).unwrap_or_default()) {
                            Some(base) if self.errors.contains_key(&base) => {
                                let empty = c.body.iter().all(|s| matches!(s, Stmt::Pass(_)) || matches!(s, Stmt::Expr(e) if literal_str(&e.value).is_some()));
                                if !empty {
                                    return Err(module.err(stmt, "SyntaxError", "an exception class may only contain `pass`"));
                                }
                                self.errors.insert(name, base);
                            }
                            _ => {
                                let id = self.classes.len();
                                self.classes.push(Class { module: m, name: name.clone(), fields: Vec::new(), bases: Vec::new(), mro: vec![id], family: Default::default(), vars: Vec::new(), methods: BTreeMap::new() });
                                self.t.class_names.push(name.clone());
                                self.t.class_mro.push(vec![id]);
                                table.insert(name, Sym::Class(id));
                            }
                        }
                    }
                    Stmt::Import(i) => {
                        for a in &i.names {
                            let full = a.name.to_string();
                            match &a.asname {
                                Some(alias) => table.insert(alias.to_string(), Sym::Module(full)),
                                None => {
                                    let first = full.split('.').next().unwrap().to_string();
                                    table.insert(first.clone(), Sym::Module(first))
                                }
                            };
                        }
                    }
                    _ => {}
                }
            }
            self.names.push(table);
        }
        for (m, module) in self.p.modules.iter().enumerate() {
            for stmt in &module.body {
                let Stmt::ImportFrom(i) = stmt else { continue };
                let base = i.module.as_ref().map(|x| x.to_string()).unwrap_or_default();
                if base == "typing" && self.module_index("typing").is_none() {
                    continue;
                }
                for a in &i.names {
                    let name = a.name.to_string();
                    let alias = a.asname.as_ref().map_or(name.clone(), |x| x.to_string());
                    let full = format!("{base}.{name}");
                    let sym = if base == "kernel" || self.module_index(&full).is_some() {
                        Sym::Module(full)
                    } else if let Some(t) = self.module_index(&base) {
                        let mut defined = HashSet::new();
                        walk(&self.p.modules[t].body, &mut |s| match s {
                            Stmt::Assign(a) => a.targets.iter().for_each(|x| target_names(x, &mut defined)),
                            Stmt::AnnAssign(a) => target_names(&a.target, &mut defined),
                            _ => {}
                        });
                        match self.names[t].get(&name) {
                            Some(s @ (Sym::Func(_) | Sym::Class(_) | Sym::Global(..))) => s.clone(),
                            _ if defined.contains(&name) => Sym::Global(t, name.clone()),
                            _ if self.errors.contains_key(&name) => continue,
                            _ => return Err(module.err(stmt, "ImportError", format!("cannot import name `{name}` from `{base}`"))),
                        }
                    } else {
                        Sym::Module(full)
                    };
                    self.names[m].insert(alias, sym);
                }
            }
        }
        for (m, module) in self.p.modules.iter().enumerate() {
            for stmt in &module.body {
                let Stmt::ClassDef(c) = stmt else { continue };
                let Some(Sym::Class(id)) = self.names[m].get(c.name.as_str()).cloned() else { continue };
                for base in c.bases.iter().map(|b| dotted(b).unwrap_or_default()).filter(|b| b != "object") {
                    let K::Class(up) = self.named_type(m, &base).map_or(K::Var, |t| self.t.kind(t)) else {
                        return Err(module.err(stmt, "NameError", format!("`{base}` is not a class")));
                    };
                    self.classes[id].bases.push(up);
                }
                for s in &c.body {
                    if let Stmt::FunctionDef(f) = s {
                        // Python would call these by itself; here nothing would, so say so.
                        let name = f.name.as_str();
                        if name.starts_with("__") && name.ends_with("__") && !SPECIAL.split(' ').any(|x| x == name) {
                            return Err(module.err(s, "SyntaxError", format!("`{name}` is not supported; the special methods are {SPECIAL}")));
                        }
                        let cname = method(m, c.name.as_str(), f.name.as_str());
                        self.method_class.insert(cname.clone(), id);
                        self.classes[id].methods.insert(f.name.to_string(), cname);
                    }
                }
            }
        }
        // A decorated method was made a plain function; `super()` still works in it.
        for (m, module) in self.p.modules.iter().enumerate() {
            for f in module.body.iter().filter_map(|s| s.as_function_def_stmt()).filter(|f| f.name.starts_with("__bound_")) {
                let class = f.args.args.first().and_then(|a| a.def.annotation.as_deref()).and_then(literal_str);
                if let Some(Sym::Class(id)) = class.and_then(|c| self.names[m].get(c)) {
                    self.method_class.insert(format!("f{m}_{}", f.name), *id);
                }
            }
        }
        for id in 0..self.classes.len() {
            self.order(id, &mut Vec::new())?;
        }
        self.group_classes();
        self.borrow_classmethods();
        self.class_vars()?;
        for (m, module) in self.p.modules.iter().enumerate() {
            for stmt in &module.body {
                match stmt {
                    Stmt::FunctionDef(f) => self.signature(m, &format!("f{m}_{}", f.name), f, None)?,
                    Stmt::ClassDef(c) => {
                        let Some(Sym::Class(id)) = self.names[m].get(c.name.as_str()).cloned() else { continue };
                        for s in &c.body {
                            match s {
                                Stmt::FunctionDef(f) => self.signature(m, &method(m, c.name.as_str(), f.name.as_str()), f, Some(id))?,
                                Stmt::AnnAssign(a) if a.value.is_none() => {
                                    let ty = self.annotation(m, &a.annotation)?;
                                    let name = dotted(&a.target).unwrap_or_default();
                                    self.classes[id].fields.push((name, ty));
                                }
                                Stmt::Pass(_) | Stmt::Assign(_) | Stmt::AnnAssign(_) => {}
                                Stmt::Expr(e) if literal_str(&e.value).is_some() => {}
                                _ => return Err(module.err(s, "SyntaxError", "a class may contain only methods and `name: type` fields")),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for (id, m, _, f, cname) in self.borrowed.clone() {
            self.signature(m, &cname, &f, Some(id))?;
        }
        self.special_types()?;
        // A method defined at several levels must take and give the same types.
        for id in 0..self.classes.len() {
            let names: BTreeSet<String> = self.classes[id].mro.iter().flat_map(|c| self.classes[*c].methods.keys().cloned()).collect();
            for name in names.iter().filter(|n| *n != "__init__") {
                let found: Vec<String> = self.classes[id].mro.iter().filter_map(|c| self.classes[*c].methods.get(name)).cloned().collect();
                // A classmethod is a copy for each class and may give that class back.
                let copied = found.iter().all(|c| self.funcs[c].params.first().is_some_and(|p| p.0.starts_with(decorators::CLS)));
                for pair in found.windows(2) {
                    let (mine, theirs) = (self.funcs[&pair[0]].clone(), self.funcs[&pair[1]].clone());
                    let same = mine.params.len() == theirs.params.len()
                        && mine.params.iter().zip(&theirs.params).skip(1).all(|(a, b)| self.t.unify(a.1, b.1))
                        && (copied || self.t.unify(mine.ret, theirs.ret));
                    if !same {
                        let class = &self.classes[id];
                        return Err(Box::new(Error::plain(&self.p.modules[class.module].file, "TypeError",
                            format!("`{}.{name}` overrides a method and must take and return the same types", class.name))));
                    }
                }
            }
        }
        Ok(())
    }

    /// A class gets its own compiling of each classmethod it inherits, so that
    /// `cls` is the class it was called on. It is compiled in the file that has
    /// the method, where the method's names mean what they say.
    fn borrow_classmethods(&mut self) {
        for id in 0..self.classes.len() {
            let mut names = HashSet::new();
            for up in self.classes[id].mro.clone() {
                for name in self.classes[up].methods.keys().cloned().collect::<Vec<_>>() {
                    if !names.insert(name.clone()) || up == id {
                        continue;
                    }
                    let (m, owner) = (self.classes[up].module, self.classes[up].name.clone());
                    let found = self.p.modules[m].body.iter().filter_map(|s| s.as_class_def_stmt()).filter(|c| c.name.as_str() == owner)
                        .flat_map(|c| &c.body).filter_map(|s| s.as_function_def_stmt())
                        .find(|f| f.name.as_str() == name && f.args.args.first().is_some_and(|a| a.def.arg.starts_with(decorators::CLS)));
                    let Some(f) = found.cloned() else { continue };
                    let cname = method(self.classes[id].module, &self.classes[id].name, &name);
                    self.method_class.insert(cname.clone(), id);
                    self.classes[id].methods.insert(name, cname.clone());
                    self.borrowed.push((id, m, owner, f, cname));
                }
            }
        }
    }

    /// The runtime calls these through the class description, so their types are fixed.
    fn special_types(&mut self) -> Result<()> {
        for id in 0..self.classes.len() {
            for (name, cname) in self.classes[id].methods.clone() {
                let (params, ret) = match name.as_str() {
                    "__eq__" | "__lt__" => (2, Some(BOOL)),
                    "__contains__" => (2, Some(BOOL)),
                    "__bool__" => (1, Some(BOOL)),
                    "__len__" | "__hash__" => (1, Some(INT)),
                    _ => continue,
                };
                let f = self.funcs[&cname].clone();
                let mut fine = f.params.len() == params && ret.map_or(true, |r| self.t.unify(f.ret, r));
                if fine && matches!(name.as_str(), "__eq__" | "__lt__") {
                    // `other` is of the class that first has the method, the same all the way down.
                    let root = self.classes[id].mro.iter().rev().find(|c| self.classes[**c].methods.contains_key(&name)).copied().unwrap_or(id);
                    let ty = self.class_type(root);
                    fine = self.t.unify(f.params[1].1, ty);
                }
                if !fine {
                    let class = &self.classes[id];
                    let file = &self.p.modules[class.module].file;
                    return Err(Box::new(Error::plain(file, "TypeError", format!("`{}.{name}` does not take or return what Python's `{name}` does", class.name))));
                }
            }
        }
        Ok(())
    }

    /// The name and value a statement in a class body gives a class variable.
    fn class_var<'s>(s: &'s Stmt) -> Option<(&'s str, &'s Expr, Option<&'s Expr>)> {
        match s {
            Stmt::Assign(a) => match &a.targets[..] {
                [Expr::Name(n)] => Some((n.id.as_str(), &a.value, None)),
                _ => None,
            },
            Stmt::AnnAssign(a) => match (&*a.target, &a.value) {
                (Expr::Name(n), Some(v)) => Some((n.id.as_str(), v, Some(&a.annotation))),
                _ => None,
            },
            _ => None,
        }
    }

    /// Runs one `name = value` of a class body.
    pub(super) fn class_body(&mut self, top: &mut Body, class: &str, s: &Stmt) -> Result<()> {
        let Some((name, value, _)) = Self::class_var(s) else { return Ok(()) };
        let (slot, flag, ty) = self.global(top.m, &format!("{class}__{name}"));
        let v = self.raw(top, value)?;
        let v = self.coerce(top, value, v, ty)?;
        top.line(format!("{slot} = {}; {flag} = 1;", v.c));
        Ok(())
    }

    fn class_vars(&mut self) -> Result<()> {
        // Every name set as an attribute somewhere: `x.name = ..` or `x.name += ..`.
        let mut set = HashSet::new();
        let classes: HashSet<String> = self.classes.iter().map(|c| c.name.clone()).collect();
        fn attrs(e: &Expr, out: &mut HashSet<String>) {
            match e {
                // Kept with what it was set on, to tell `Class.name` from `object.name`.
                Expr::Attribute(a) => {
                    out.insert(format!("{}.{}", dotted(&a.value).unwrap_or_default(), a.attr));
                }
                Expr::Tuple(t) => t.elts.iter().for_each(|x| attrs(x, out)),
                _ => {}
            }
        }
        fn stores(body: &[Stmt], out: &mut HashSet<String>) {
            walk(body, &mut |s| match s {
                Stmt::Assign(a) => a.targets.iter().for_each(|t| attrs(t, out)),
                Stmt::AnnAssign(a) => attrs(&a.target, out),
                Stmt::AugAssign(a) => attrs(&a.target, out),
                Stmt::FunctionDef(f) => stores(&f.body, out),
                Stmt::ClassDef(c) => {
                    stores(&c.body, out);
                    for s in &c.body {
                        let Stmt::FunctionDef(f) = s else { continue };
                        let Some(cls) = f.args.args.first().and_then(|a| a.def.arg.strip_prefix(decorators::CLS)) else { continue };
                        let mut own = HashSet::new();
                        stores(&f.body, &mut own);
                        out.extend(own.iter().filter_map(|x| x.strip_prefix(cls)?.strip_prefix('.')).map(|x| format!("{}.{x}", c.name)));
                    }
                }
                _ => {}
            });
        }
        for module in &self.p.modules {
            stores(&module.body, &mut set);
        }
        for (id, _, _, f, _) in &self.borrowed {
            let Some(cls) = f.args.args.first().and_then(|a| a.def.arg.strip_prefix(decorators::CLS)) else { continue };
            let mut own = HashSet::new();
            stores(&f.body, &mut own);
            let class = &self.classes[*id].name;
            set.extend(own.iter().filter_map(|x| x.strip_prefix(cls)?.strip_prefix('.')).map(|x| format!("{class}.{x}")));
        }
        for (m, module) in self.p.modules.iter().enumerate() {
            for stmt in &module.body {
                let Stmt::ClassDef(c) = stmt else { continue };
                let Some(Sym::Class(id)) = self.names[m].get(c.name.as_str()).cloned() else { continue };
                for s in &c.body {
                    if let Some((name, _, hint)) = Self::class_var(s) {
                        let ty = self.global(m, &format!("{}__{name}", c.name)).2;
                        if let Some(hint) = hint {
                            let want = self.annotation(m, hint)?;
                            self.unify(m, s, want, ty)?;
                        }
                        self.classes[id].vars.push((name.to_string(), ty, false));
                    } else if matches!(s, Stmt::Assign(_)) {
                        return Err(module.err(s, "SyntaxError", "a class variable is `name = value`"));
                    }
                }
            }
        }
        // `Sub.name = ..` where only a base defines `name` gives `Sub` one of its
        // own, which shows the base's until it is set.
        for id in 0..self.classes.len() {
            let class = self.classes[id].name.clone();
            let mut names: Vec<&str> = set.iter().filter_map(|full| full.rsplit_once('.'))
                .filter(|(on, _)| on.rsplit('.').next() == Some(class.as_str()))
                .map(|(_, name)| name)
                .collect();
            names.sort();
            for name in names {
                if self.classes[id].vars.iter().any(|v| v.0 == name) {
                    continue;
                }
                if let Some((_, ty, _)) = self.find_var(id, name) {
                    let m = self.classes[id].module;
                    let own = self.global(m, &format!("{class}__{name}")).2;
                    self.t.unify(own, ty);
                    self.classes[id].vars.push((name.to_string(), ty, false));
                    self.inherited.insert((id, name.to_string()));
                }
            }
        }
        let set: HashSet<String> = set.iter().filter_map(|full| full.rsplit_once('.'))
            .filter(|(on, _)| !classes.contains(on.rsplit('.').next().unwrap_or("")))
            .map(|(_, name)| name.to_string())
            .collect();
        for id in 0..self.classes.len() {
            for n in 0..self.classes[id].vars.len() {
                let (name, ty, _) = self.classes[id].vars[n].clone();
                // Classes that one object can belong to together with this one.
                let related = |k: usize| self.classes.iter().any(|x| x.mro.contains(&id) && x.mro.contains(&k));
                let defined = (0..self.classes.len()).filter(|k| related(*k) && self.classes[*k].vars.iter().any(|v| v.0 == name)).count();
                if defined > 1 || set.contains(&name) {
                    self.classes[id].vars[n].2 = true;
                    // An object's own value, and whether it has one yet.
                    self.classes[id].fields.push((format!("{name}__set"), BOOL));
                    self.classes[id].fields.push((name, ty));
                }
            }
        }
        Ok(())
    }

    /// The class variable `name` as seen from class `c`: (owner, type, copied into objects).
    pub(super) fn find_var(&self, c: usize, name: &str) -> Option<(usize, Ty, bool)> {
        self.classes[c].mro.iter().find_map(|&k| self.classes[k].vars.iter().find(|v| v.0 == name).map(|v| (k, v.1, v.2)))
    }

    /// What class `k`'s variable `name` is now, where `k` is one that has it.
    pub(super) fn var_value(&mut self, k: usize, name: &str) -> String {
        let (m, class) = (self.classes[k].module, self.classes[k].name.clone());
        let (slot, flag, _) = self.global(m, &format!("{class}__{name}"));
        if !self.inherited.contains(&(k, name.to_string())) {
            return slot;
        }
        let up = self.classes[k].mro[1..].iter().copied().find(|u| self.classes[*u].vars.iter().any(|v| v.0 == name));
        match up {
            Some(up) => format!("({flag} ? {slot} : {})", self.var_value(up, name)),
            None => slot,
        }
    }

    /// `ClassName.name`, when it names a class variable: what to store it in, the
    /// flag that says it was, what it reads as, its type and whether it is this class's.
    pub(super) fn class_attr(&mut self, b: &Body, a: &ast::ExprAttribute) -> Option<(String, String, String, Ty, bool)> {
        let class = dotted(&a.value)?;
        if b.local_names.contains(&class) {
            return None;
        }
        let ty = self.named_type(b.m, &class)?;
        let K::Class(c) = self.t.kind(ty) else { return None };
        let (owner, ..) = self.find_var(c, a.attr.as_str())?;
        let read = self.var_value(owner, a.attr.as_str());
        let (m, class) = (self.classes[owner].module, self.classes[owner].name.clone());
        let (slot, flag, ty) = self.global(m, &format!("{class}__{}", a.attr));
        Some((slot, flag, read, ty, owner == c))
    }

    /// `obj.name` read: a class variable the object has not set itself is its class's.
    pub(super) fn read_field(&mut self, b: &mut Body, node: &impl Ranged, c: usize, obj: &str, name: &str, slot: String) -> String {
        if !self.find_var(c, name).is_some_and(|v| v.2) && !self.classes[c].family.iter().any(|&k| self.find_var(k, name).is_some_and(|v| v.2)) {
            return slot;
        }
        let flag = self.field(b, node, c, obj, &format!("{name}__set"), false).map(|f| f.0).unwrap_or_else(|_| "0".into());
        // Which class's value: the object's real class decides.
        let mut usual = None;
        let mut others = Vec::new();
        for k in 0..self.classes.len() {
            if !self.t.is_sub(k, c) {
                continue;
            }
            let Some((owner, ..)) = self.find_var(k, name) else { continue };
            let global = self.var_value(owner, name);
            if k == c || usual.is_none() {
                usual = Some(global);
            } else {
                others.push((k, global));
            }
        }
        let Some(mut value) = usual else { return slot };
        for (k, global) in others {
            let ty = self.class_type(k);
            let d = self.desc(ty);
            value = format!("(({obj})->desc == &{d} ? {global} : {value})");
        }
        format!("({flag} ? {slot} : {value})")
    }

    /// Notes that an object now has its own value of a class variable.
    pub(super) fn mark_set(&mut self, b: &mut Body, node: &impl Ranged, c: usize, obj: &str, name: &str) -> Result<()> {
        if self.classes[c].family.iter().any(|&k| self.classes[k].vars.iter().any(|v| v.0 == name && v.2)) {
            let flag = self.field(b, node, c, obj, &format!("{name}__set"), false)?.0;
            b.line(format!("{flag} = 1;"));
        }
        Ok(())
    }

    /// Python's method resolution order (C3).
    fn order(&mut self, id: usize, open: &mut Vec<usize>) -> Result<()> {
        let class = &self.classes[id];
        let file = &self.p.modules[class.module].file;
        let fail = |what: &str| Box::new(Error::plain(file, "TypeError", format!("class `{}`: {what}", class.name)));
        if open.contains(&id) {
            return Err(fail("classes cannot inherit from each other"));
        }
        let bases = class.bases.clone();
        open.push(id);
        for b in &bases {
            self.order(*b, open)?;
        }
        open.pop();
        let mut lists: Vec<Vec<usize>> = bases.iter().map(|b| self.classes[*b].mro.clone()).chain([bases.clone()]).collect();
        let mut mro = vec![id];
        loop {
            lists.retain(|l| !l.is_empty());
            if lists.is_empty() {
                break;
            }
            let next = lists.iter().map(|l| l[0]).find(|head| lists.iter().all(|l| !l[1..].contains(head)));
            let Some(next) = next else {
                let class = &self.classes[id];
                return Err(Box::new(Error::plain(&self.p.modules[class.module].file, "TypeError",
                    format!("class `{}`: its bases put their own bases in different orders", class.name))));
            };
            mro.push(next);
            lists.iter_mut().filter(|l| l[0] == next).for_each(|l| {
                l.remove(0);
            });
        }
        self.classes[id].mro = mro.clone();
        self.t.class_mro[id] = mro;
        Ok(())
    }
}
