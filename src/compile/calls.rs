//! Calling functions, methods, classes and lambdas.

use super::*;

impl<'a> Compiler<'a> {
    // ----- calls -----

    pub(super) fn args(&mut self, b: &mut Body, c: &ast::ExprCall) -> Result<Vec<Val>> {
        c.args.iter().map(|a| self.expr(b, a)).collect()
    }

    /// Arguments for something that accepts `None`.
    pub(super) fn raw_args(&mut self, b: &mut Body, c: &ast::ExprCall) -> Result<Vec<Val>> {
        c.args.iter().map(|a| self.raw(b, a)).collect()
    }

    /// Calls a Python function; `this` is the object for a method call.
    /// `impls`, for overridden methods, lists (C name, classes that use it).
    pub(super) fn invoke(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, shown: &str, this: Option<Val>) -> Result<Val> {
        let list = self.arguments(b, e, c, cname, shown, this.is_some() as usize)?;
        let ret = self.funcs[cname].ret;
        let call = match this {
            Some(obj) => {
                let owner = self.method_class[cname];
                let mut all = vec![format!("(struct C{owner} *){}", obj.c)];
                all.extend(list);
                format!("{cname}({})", all.join(", "))
            }
            None => format!("{cname}({})", list.join(", ")),
        };
        Ok(self.value(b, ret, call))
    }

    /// The C arguments for a call, in parameter order: positional, keyword, then defaults.
    pub(super) fn arguments(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, shown: &str, skip: usize) -> Result<Vec<String>> {
        let f = self.funcs[cname].clone();
        let params = &f.params[skip..f.params.len() - f.star as usize];
        if c.args.len() > params.len() && !f.star {
            return Err(self.err(b.m, e, "TypeError", format!("{shown}() takes {} arguments but {} were given", params.len(), c.args.len())));
        }
        let mut given: Vec<Option<String>> = vec![None; params.len()];
        for (i, node) in c.args.iter().take(params.len()).enumerate() {
            let v = self.raw(b, node)?;
            given[i] = Some(self.coerce(b, node, v, params[i].1)?.c);
        }
        let mut rest = None;
        if f.star {
            let (_, ty) = f.params[f.params.len() - 1];
            let K::List(elem) = self.t.kind(ty) else { unreachable!() };
            let place = self.place(b.m, e);
            let list = self.value(b, ty, format!("py_list({place})"));
            for node in c.args.iter().skip(params.len()) {
                let v = self.raw(b, node)?;
                let v = self.coerce(b, node, v, elem)?;
                let slot = self.slot(&v);
                b.line(format!("py_append({}, {slot}, {place});", list.c));
            }
            rest = Some(list.c);
        }
        for k in &c.keywords {
            let name = k.arg.as_ref().map(|a| a.to_string()).unwrap_or_default();
            let Some(i) = params.iter().position(|p| p.0 == name) else {
                return Err(self.err(b.m, e, "TypeError", format!("{shown}() has no parameter `{name}`")));
            };
            if given[i].is_some() {
                return Err(self.err(b.m, e, "TypeError", format!("{shown}() got `{name}` twice")));
            }
            let v = self.raw(b, &k.value)?;
            given[i] = Some(self.coerce(b, &k.value, v, params[i].1)?.c);
        }
        let first_default = params.len().saturating_sub(f.defaults.len());
        let mut list = Vec::new();
        for (i, v) in given.into_iter().enumerate() {
            list.push(match v {
                Some(v) => v,
                None if i >= first_default => f.defaults[i + f.defaults.len() - params.len()].0.clone(),
                None => return Err(self.err(b.m, e, "TypeError", format!("{shown}() is missing the argument `{}`", params[i].0))),
            });
        }
        list.extend(rest);
        Ok(list)
    }

    /// A method call that picks the implementation by the object's real class.
    pub(super) fn dispatch(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, class: usize, name: &str, obj: Val) -> Result<Val> {
        let Some(base) = self.find_method(class, name) else {
            return Err(self.err(b.m, e, "AttributeError", format!("`{}` has no method `{name}`", self.classes[class].name)));
        };
        if obj.c != "v_self" {
            let checked = self.not_none(b, e, &obj.c, name);
            b.line(format!("(void){checked};"));
        }
        let mut others: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for k in 0..self.classes.len() {
            if self.t.is_sub(k, class) {
                if let Some(used) = self.find_method(k, name).filter(|m| *m != base) {
                    others.entry(used).or_default().push(k);
                }
            }
        }
        self.choose(b, e, c, name, obj, base, others)
    }

    /// `super().name()`: the next definition after this class, which for a class
    /// with two bases depends on what the object really is.
    pub(super) fn super_call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, name: &str) -> Result<Val> {
        let class = b.func.as_ref().and_then(|f| self.method_class.get(f)).copied();
        let Some(class) = class.filter(|k| !self.classes[*k].bases.is_empty()) else {
            return Err(self.err(b.m, e, "TypeError", "super() works only in a method of a derived class"));
        };
        let mut next: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        // The class itself first: its choice is the one used when nothing else matches.
        let mut usual = None;
        for k in std::iter::once(class).chain((0..self.classes.len()).filter(|k| *k != class && self.t.is_sub(*k, class))) {
            let after = self.classes[k].mro.iter().skip_while(|x| **x != class).skip(1);
            if let Some(found) = after.filter_map(|x| self.classes[*x].methods.get(name)).next().cloned() {
                usual.get_or_insert_with(|| found.clone());
                next.entry(found).or_default().push(k);
            }
        }
        let Some(usual) = usual else {
            if name == "__init__" && c.args.is_empty() {
                return Ok(val("0", NONE));
            }
            return Err(self.err(b.m, e, "AttributeError", format!("the base class has no method `{name}`")));
        };
        next.remove(&usual);
        let me = val("v_self", self.class_type(class));
        self.choose(b, e, c, name, me, usual, next)
    }

    /// Calls `usual`, or for objects of the listed classes their own version.
    #[allow(clippy::too_many_arguments)]
    fn choose(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, name: &str, obj: Val, usual: String, others: BTreeMap<String, Vec<usize>>) -> Result<Val> {
        if others.is_empty() {
            return self.invoke(b, e, c, &usual, name, Some(obj));
        }
        let ret = self.funcs[&usual].ret;
        let result = b.temp();
        b.line(format!("{} {result};", self.t.c(ret)));
        for (cname, classes) in &others {
            let mut tests = Vec::new();
            for k in classes {
                let ty = self.class_type(*k);
                let d = self.desc(ty);
                tests.push(format!("({})->desc == &{d}", obj.c));
            }
            b.line(format!("if ({}) {{", tests.join(" || ")));
            self.branch(b, e, c, cname, name, &obj, &result)?;
            b.line("} else".into());
        }
        b.line("{".into());
        self.branch(b, e, c, &usual, name, &obj, &result)?;
        b.line("}".into());
        Ok(val(result, ret))
    }

    /// One implementation's call inside `dispatch`, with its own defaults.
    pub(super) fn branch(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, name: &str, obj: &Val, result: &str) -> Result<()> {
        let args = self.arguments(b, e, c, cname, name, 1)?;
        let mut all = vec![format!("(struct C{} *){}", self.method_class[cname], obj.c)];
        all.extend(args);
        b.line(format!("{result} = {cname}({});", all.join(", ")));
        Ok(())
    }

    pub(super) fn construct(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, class: usize) -> Result<Val> {
        let ty = self.class_type(class);
        let place = self.place(b.m, e);
        let obj = self.value(b, ty, format!("py_alloc(sizeof(struct C{class}), {place})"));
        let d = self.desc(ty);
        b.line(format!("({})->desc = &{d};", obj.c));
        let name = self.classes[class].name.clone();
        if let Some(init) = self.find_method(class, "__init__") {
            self.invoke(b, e, c, &init, &name, Some(obj.clone()))?;
        } else if !c.args.is_empty() || !c.keywords.is_empty() {
            return Err(self.err(b.m, e, "TypeError", format!("{name}() takes no arguments")));
        }
        Ok(obj)
    }

    /// A top-level function used as a value.
    pub(super) fn function_value(&mut self, b: &mut Body, cname: &str) -> Val {
        let f = self.funcs[cname].clone();
        let types: Vec<Ty> = f.params.iter().map(|p| p.1).collect();
        let ty = self.t.func(format!("fv{cname}"), types.clone(), f.ret);
        let adapter = format!("fv_{}_{cname}", b.m);
        if !self.thunks.iter().any(|t| t.contains(&format!(" {adapter}("))) {
            let mut decl = vec!["Closure *self".to_string()];
            decl.extend(types.iter().enumerate().map(|(i, t)| format!("{} a{i}", self.t.c(*t))));
            let pass: Vec<String> = (0..types.len()).map(|i| format!("a{i}")).collect();
            self.thunks.push(format!(
                "static {} {adapter}({}) {{ (void)self; return {cname}({}); }}\n",
                self.t.c(f.ret),
                decl.join(", "),
                pass.join(", ")
            ));
        }
        let place = "\"?\", 0";
        if let K::Func(id) = self.t.kind(ty) {
            if !self.t.optional_set.contains(&id) {
                self.t.optional_set.insert(id);
                self.t.optional[id] = f.defaults.len();
            }
        }
        let v = self.value(b, ty, format!("py_alloc(sizeof(Closure) + {} * 8, {place})", f.defaults.len()));
        b.line(format!("({})->fn = (void *){adapter};", v.c));
        for (i, (slot, ty)) in f.defaults.iter().rev().enumerate() {
            let slot = self.slot(&val(slot.clone(), *ty));
            b.line(format!("({})->cap[{i}] = {slot};", v.c));
        }
        v
    }

    /// `key=len`: a built-in used as a value is the same as `lambda x: len(x)`.
    pub(super) fn builtin_value(&mut self, b: &mut Body, e: &Expr, name: &str) -> Result<Val> {
        let range = e.range();
        let load = ast::ExprContext::Load;
        let x = Expr::Name(ast::ExprName { range, id: "it".into(), ctx: load });
        let func = Expr::Name(ast::ExprName { range, id: name.into(), ctx: load });
        let call = Expr::Call(ast::ExprCall { range, func: Box::new(func), args: vec![x], keywords: Vec::new() });
        let arg = ast::ArgWithDefault {
            range: Default::default(),
            def: ast::Arg { range, arg: "it".into(), annotation: None, type_comment: None },
            default: None,
        };
        let args = ast::Arguments { range: Default::default(), posonlyargs: vec![], args: vec![arg], vararg: None, kwonlyargs: vec![], kwarg: None };
        self.lambda(b, e, &ast::ExprLambda { range, args: Box::new(args), body: Box::new(call) })
    }

    /// Computes the defaults of a `def` or `lambda` where it is made and notes on
    /// its type how many there are. They come last parameter first.
    pub(super) fn bound_defaults(&mut self, b: &mut Body, args: &ast::Arguments, types: &[Ty], ty: Ty) -> Result<Vec<String>> {
        let mut values = Vec::new();
        for (p, want) in args.args.iter().zip(types) {
            let Some(default) = &p.default else { continue };
            let v = self.raw(b, default)?;
            let v = self.coerce(b, &**default, v, *want)?;
            let kept = self.value(b, *want, v.c);
            values.push(self.slot(&kept));
        }
        values.reverse();
        if let K::Func(id) = self.t.kind(ty) {
            if self.t.optional_set.insert(id) {
                self.t.optional[id] = values.len();
            }
        }
        Ok(values)
    }

    /// `lambda`: a C function plus the variables it uses.
    pub(super) fn lambda(&mut self, b: &mut Body, e: &Expr, l: &ast::ExprLambda) -> Result<Val> {
        let m = b.m;
        let a = &l.args;
        if !a.posonlyargs.is_empty() || !a.kwonlyargs.is_empty() || a.vararg.is_some() || a.kwarg.is_some() {
            return Err(self.err(m, e, "SyntaxError", "a lambda may have only plain parameters and defaults"));
        }
        let key = self.scoped(b, e, "lambda");
        let params: Vec<String> = a.args.iter().map(|p| p.def.arg.to_string()).collect();
        let types: Vec<Ty> = (0..params.len()).map(|i| self.t.var(format!("{key}p{i}"))).collect();
        let ret = self.t.var(format!("{key}r"));
        let ty = self.t.func(key.clone(), types.clone(), ret);
        let place = self.place(m, e);
        let defaults = self.bound_defaults(b, a, &types, ty)?;

        let mut used = BTreeSet::new();
        names_in(&l.body, &mut used);
        used.retain(|n| !params.contains(n));
        // Variables are shared with the lambda; a comprehension's loop value is copied.
        let copied: Vec<String> = used.iter().filter(|n| b.comps.iter().any(|c| &c.0 == *n)).cloned().collect();
        let shared: Vec<String> = used.into_iter().filter(|n| b.cells.contains(n) && !copied.contains(n)).collect();
        let mut values = Vec::new();
        for name in &copied {
            values.push(b.comps.iter().rev().find(|c| &c.0 == name).unwrap().1.clone());
        }

        let fname = format!("lam{m}_{}", self.anon);
        self.anon += 1;
        let mut inner = Body::new(m, Some(key));
        inner.local_names = params.iter().chain(&shared).cloned().collect();
        inner.cells = shared.iter().cloned().collect();
        inner.captured = shared.clone();
        inner.ndefaults = defaults.len();
        for name in &shared {
            let ty = self.variable(b, e, name)?.2;
            inner.locals.insert(name.clone(), ty);
        }
        let mut decl = vec!["Closure *self".to_string()];
        for (i, (p, t)) in params.iter().zip(&types).enumerate() {
            decl.push(format!("{} a{i}", self.t.c(*t)));
            inner.comps.push((p.clone(), val(format!("a{i}"), *t)));
        }
        for (i, (name, v)) in copied.iter().zip(&values).enumerate() {
            let raw = self.unslot(&format!("self->cap[{}]", defaults.len() + shared.len() + i), v.ty);
            inner.comps.push((name.clone(), val(format!("({raw})"), v.ty)));
        }
        let result = self.raw(&mut inner, &l.body)?;
        let returns = if self.t.kind(result.ty) == K::None {
            self.unify(m, e, ret, NONE)?;
            "0".to_string()
        } else {
            self.coerce(&mut inner, &*l.body, result, ret)?.c
        };
        let (decls, undo) = self.cells(&inner, &place);
        self.thunks.push(format!(
            "static {} {fname}({}) {{\n    (void)self;\n{decls}{}    return {returns};\n}}\n{undo}",
            self.t.c(ret),
            decl.join(", "),
            inner.out
        ));

        let closure = self.value(b, ty, format!("py_alloc(sizeof(Closure) + {} * 8, {place})", defaults.len() + shared.len() + copied.len()));
        for (i, value) in defaults.iter().enumerate() {
            b.line(format!("({})->cap[{i}] = {value};", closure.c));
        }
        b.line(format!("({})->fn = (void *){fname};", closure.c));
        for (i, name) in shared.iter().enumerate() {
            b.line(format!("({})->cap[{}] = (u64)(__UINTPTR_TYPE__)c_{name};", closure.c, defaults.len() + i));
        }
        for (i, v) in values.iter().enumerate() {
            let slot = self.slot(v);
            b.line(format!("({})->cap[{}] = {slot};", closure.c, defaults.len() + shared.len() + i));
        }
        Ok(closure)
    }

    /// Calls a function value with arguments already computed.
    pub(super) fn apply(&mut self, b: &mut Body, node: &impl Ranged, f: &Val, args: Vec<Val>) -> Result<Val> {
        let m = b.m;
        let id = match self.kind(b, node, f.ty)? {
            K::Func(id) => id,
            K::Var => {
                let key = self.scoped(b, node, "apply");
                let types: Vec<Ty> = (0..args.len()).map(|i| self.t.var(format!("{key}{i}"))).collect();
                let ret = self.t.var(format!("{key}r"));
                let ty = self.t.func(key, types, ret);
                self.unify(m, node, f.ty, ty)?;
                let K::Func(id) = self.t.kind(f.ty) else { unreachable!() };
                id
            }
            _ => return Err(self.err(m, node, "TypeError", format!("{} cannot be called", self.t.name(f.ty)))),
        };
        let (types, ret) = self.t.funcs[id].clone();
        let optional = self.t.optional[id];
        if args.len() > types.len() || args.len() + optional < types.len() {
            return Err(self.err(m, node, "TypeError", format!("this function takes {} arguments but {} were given", types.len(), args.len())));
        }
        let mut list = vec![f.c.clone()];
        let mut sig = vec!["Closure *".to_string()];
        let given = args.len();
        for (v, want) in args.into_iter().zip(&types) {
            list.push(self.coerce(b, node, v, *want)?.c);
            sig.push(self.t.c(*want));
        }
        for i in given..types.len() {
            list.push(self.unslot(&format!("({})->cap[{}]", f.c, types.len() - 1 - i), types[i]));
            sig.push(self.t.c(types[i]));
        }
        let call = format!("(({} (*)({}))({})->fn)({})", self.t.c(ret), sig.join(", "), f.c, list.join(", "));
        if self.t.kind(ret) == K::None {
            b.line(format!("(void){call};"));
            return Ok(val("0", NONE));
        }
        Ok(self.value(b, ret, call))
    }

    /// Runs `item` for every combination a comprehension's clauses produce.
    pub(super) fn comprehension(&mut self, b: &mut Body, generators: &[ast::Comprehension], item: &mut dyn FnMut(&mut Self, &mut Body) -> Result<()>) -> Result<()> {
        let depth = b.comps.len();
        let mut closers = 0;
        for g in generators {
            let items = self.open_loop(b, &g.iter)?;
            closers += 1;
            self.bind(b, &g.target, items)?;
            for cond in &g.ifs {
                let t = self.condition(b, cond)?;
                b.line(format!("if ({t}) {{"));
                closers += 1;
            }
        }
        item(self, b)?;
        for _ in 0..closers {
            b.line("}".into());
        }
        b.comps.truncate(depth);
        Ok(())
    }

    /// Names a comprehension's loop variables without touching real variables.
    pub(super) fn bind(&mut self, b: &mut Body, target: &Expr, items: Vec<Val>) -> Result<()> {
        match target {
            Expr::Name(n) if items.len() == 1 => b.comps.push((n.id.to_string(), items[0].clone())),
            Expr::Tuple(t) if items.len() == t.elts.len() => {
                for (x, v) in t.elts.iter().zip(items) {
                    self.bind(b, x, vec![v])?;
                }
            }
            Expr::Tuple(t) if items.len() == 1 => {
                let v = &items[0];
                let types = match self.kind(b, target, v.ty)? {
                    K::Tuple(i) => self.t.tuples[i].clone(),
                    K::List(x) => vec![x; t.elts.len()],
                    _ => (0..t.elts.len()).map(|_| self.later(b, target).ty).collect(),
                };
                if types.len() != t.elts.len() {
                    return Err(self.err(b.m, target, "ValueError", "wrong number of names to unpack into"));
                }
                for (n, (x, ty)) in t.elts.iter().zip(types).enumerate() {
                    let raw = self.unslot(&format!("({})->items[{n}]", v.c), ty);
                    let part = self.value(b, ty, raw);
                    self.bind(b, x, vec![part])?;
                }
            }
            _ => return Err(self.err(b.m, target, "SyntaxError", "unsupported loop variable")),
        }
        Ok(())
    }

    /// When a container mixes related classes, its items become their common base.
    /// Lets a container of objects hold related classes, as their common base.
    pub(super) fn widen(&mut self, elem: Ty, values: &[Val]) {
        for v in values {
            if let K::Class(c) = self.t.kind(v.ty) {
                self.t.hold(elem, c);
            }
        }
    }

    pub(super) fn spawn(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall) -> Result<Val> {
        let name = c.args.first().and_then(dotted).unwrap_or_default();
        let cname = match self.names[b.m].get(&name) {
            Some(Sym::Func(f)) => Some(f.clone()),
            _ => name.rsplit_once('.').and_then(|(path, f)| {
                let t = self.module_index(&self.resolve_module(b, path)?)?;
                Some(format!("f{t}_{f}")).filter(|n| self.funcs.contains_key(n))
            }),
        };
        let Some(cname) = cname else {
            return Err(self.err(b.m, e, "TypeError", "tasks.spawn() takes a function name, then its arguments"));
        };
        let f = self.funcs[&cname].clone();
        if c.args.len() - 1 != f.params.len() || !c.keywords.is_empty() {
            return Err(self.err(b.m, e, "TypeError", format!("{name}() takes {} arguments", f.params.len())));
        }
        let place = self.place(b.m, e);
        let k = self.thunks.len();
        let fields: String = f.params.iter().enumerate().map(|(i, p)| format!(" {} a{i};", self.t.c(p.1))).collect();
        let list: Vec<String> = (0..f.params.len()).map(|i| format!("a->a{i}")).collect();
        self.thunks.push(format!(
            "struct T{k} {{ char unused;{fields} }};\nstatic void run{k}(void *p) {{ struct T{k} *a = p; (void)a; {cname}({}); }}\n",
            list.join(", ")
        ));
        let arg = b.temp();
        b.line(format!("struct T{k} *{arg} = py_alloc(sizeof(struct T{k}), {place});"));
        for (i, (node, p)) in c.args[1..].iter().zip(&f.params).enumerate() {
            let v = self.expr(b, node)?;
            let v = self.coerce(b, node, v, p.1)?;
            b.line(format!("{arg}->a{i} = {};", v.c));
        }
        b.line(format!("k_tasks_spawn(run{k}, {arg}, {place});"));
        Ok(val("0", NONE))
    }
}
