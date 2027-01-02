//! Loops, variables and assignment.

use super::*;

impl<'a> Compiler<'a> {
    /// Starts a C loop over `iter` and returns the value(s) of one item.
    /// The caller writes the body and the closing brace.
    pub(super) fn open_loop(&mut self, b: &mut Body, iter: &Expr) -> Result<Vec<Val>> {
        let m = b.m;
        let place = self.place(m, iter);
        let i = b.temp();
        if let Expr::Call(c) = iter {
            match dotted(&c.func).as_deref() {
                Some("range") => {
                    if c.args.is_empty() || c.args.len() > 3 || !c.keywords.is_empty() {
                        return Err(self.err(m, iter, "TypeError", "range() takes 1 to 3 numbers"));
                    }
                    let mut args = Vec::new();
                    for a in &c.args {
                        let v = self.expr(b, a)?;
                        self.unify(m, a, INT, v.ty)?;
                        args.push(v.c);
                    }
                    let (start, stop) = if args.len() == 1 { ("0".to_string(), args[0].clone()) } else { (args[0].clone(), args[1].clone()) };
                    let step = args.get(2).cloned().unwrap_or_else(|| "1".into());
                    b.line(format!("if (!({step})) py_fail(\"ValueError\", \"range() step must not be zero\", {place});"));
                    b.line(format!("for (i64 {i} = {start}; ({step}) > 0 ? {i} < {stop} : {i} > {stop}; {i} = py_add({i}, {step}, {place})) {{"));
                    return Ok(vec![val(i, INT)]);
                }
                Some("enumerate") if matches!(c.args.len() + c.keywords.len(), 1 | 2) && !c.args.is_empty() => {
                    let start = match c.args.get(1).or_else(|| c.keywords.iter().find(|k| k.arg.as_deref() == Some("start")).map(|k| &k.value)) {
                        Some(node) => {
                            let v = self.expr(b, node)?;
                            self.unify(m, node, INT, v.ty)?;
                            Some(v.c)
                        }
                        None if c.keywords.is_empty() => None,
                        None => return Err(self.err(m, iter, "TypeError", "enumerate() takes only `start`")),
                    };
                    let first = start.map(|s| self.value(b, INT, s));
                    let v = self.expr(b, &c.args[0])?;
                    let items = self.over(b, &c.args[0], v, &i)?;
                    let index = match first {
                        Some(f) => self.value(b, INT, format!("{i} + {}", f.c)),
                        None => val(i, INT),
                    };
                    return Ok(vec![index, items]);
                }
                _ => {}
            }
            if dotted(&c.func).as_deref() == Some("zip") && !c.args.is_empty() {
                let values = c.args.iter().map(|a| self.expr(b, a)).collect::<Result<Vec<_>>>()?;
                // Lists are read by position; a generator only gives what is asked of it.
                let mut sources = Vec::new();
                for (node, v) in c.args.iter().zip(values) {
                    sources.push(if matches!(self.t.kind(v.ty), K::Gen(..)) { v } else { self.collect(b, node, v)? });
                }
                b.line(format!("for (i64 {i} = 0;; {i}++) {{"));
                let mut out = Vec::new();
                for source in sources {
                    let (more, raw, e) = match self.t.kind(source.ty) {
                        K::Gen(e, ..) => (format!("py_next({}, {place})", source.c), format!("py_gen_value({})", source.c), e),
                        K::List(e) => (format!("{i} < ({})->len", source.c), format!("({})->items[{i}]", source.c), e),
                        _ => unreachable!(),
                    };
                    b.line(format!("if (!({more})) break;"));
                    let raw = self.unslot(&raw, e);
                    out.push(self.value(b, e, raw));
                }
                return Ok(out);
            }
        }
        let v = self.expr(b, iter)?;
        Ok(vec![self.over(b, iter, v, &i)?])
    }

    /// A list of everything a `for` loop over `v` would visit.
    pub(super) fn collect(&mut self, b: &mut Body, node: &Expr, v: Val) -> Result<Val> {
        if matches!(self.t.kind(v.ty), K::List(_)) {
            return Ok(v);
        }
        // One place may collect values of several types.
        let key = format!("{}_{}", self.scoped(b, node, "collect"), self.t.find(v.ty));
        let (list, elem) = self.new_list(b, node, key, false);
        let i = b.temp();
        let item = self.over(b, node, v, &i)?;
        self.push(b, node, node, &list.c, item, elem, false)?;
        b.line("}".into());
        Ok(list)
    }

    /// A key that is the same on every pass for this place in the program.
    pub(super) fn scoped(&self, b: &Body, node: &impl Ranged, tag: &str) -> String {
        format!("{}{}", b.func.as_deref().unwrap_or(""), self.key(b.m, node, tag))
    }

    /// The single type all items of a tuple share.
    pub(super) fn same_items(&mut self, b: &Body, node: &impl Ranged, i: usize) -> Result<Ty> {
        let items = self.t.tuples[i].clone();
        let Some(first) = items.first().copied() else {
            return Ok(self.later(b, node).ty);
        };
        for t in &items[1..] {
            if !self.t.unify(first, *t) {
                return Err(self.err(b.m, node, "TypeError", "this works only on a tuple whose items all have the same type"));
            }
        }
        Ok(first)
    }

    /// The loop part of `for x in value`, for strings and containers.
    pub(super) fn over(&mut self, b: &mut Body, node: &Expr, v: Val, i: &str) -> Result<Val> {
        let place = self.place(b.m, node);
        match self.kind(b, node, v.ty)? {
            // An object is looped over through `__iter__`, then `__next__` until it stops.
            K::Class(c) if self.has_method(c, &["__iter__"]) => {
                let made = self.special(b, node, &v, "__iter__", &[])?.expect("has __iter__");
                match self.kind(b, node, made.ty)? {
                    K::Class(c) if self.has_method(c, &["__next__"]) => self.until_stop(b, node, made, i),
                    K::Class(_) => Err(self.err(b.m, node, "TypeError", "`__iter__` must give something that can be looped over")),
                    _ => self.over(b, node, made, i),
                }
            }
            K::Class(c) if self.has_method(c, &["__next__"]) => self.until_stop(b, node, v, i),
            K::Str => {
                b.line(format!("for (i64 {i} = 0; {i} < ({})->len; {i}++) {{", v.c));
                Ok(self.value(b, STR, format!("py_index({}, {i}, {place})", v.c)))
            }
            K::List(e) | K::Set(e) => {
                b.line(format!("for (i64 {i} = 0; {i} < ({})->len; {i}++) {{", v.c));
                let item = self.unslot(&format!("({})->items[{i}]", v.c), e);
                Ok(self.value(b, e, item))
            }
            K::Tuple(t) => {
                let e = self.same_items(b, node, t)?;
                b.line(format!("for (i64 {i} = 0; {i} < ({})->len; {i}++) {{", v.c));
                let item = self.unslot(&format!("({})->items[{i}]", v.c), e);
                Ok(self.value(b, e, item))
            }
            K::Dict(k, _) => {
                b.line(format!("for (i64 {i} = 0; {i} < ({})->keys.len; {i}++) {{", v.c));
                let item = self.unslot(&format!("({})->keys.items[{i}]", v.c), k);
                Ok(self.value(b, k, item))
            }
            K::View(k, x, which) => {
                b.line(format!("for (i64 {i} = 0; {i} < ({})->keys.len; {i}++) {{", v.c));
                if which < 2 {
                    let (field, e) = if which == 0 { ("keys", k) } else { ("vals", x) };
                    let item = self.unslot(&format!("({})->{field}.items[{i}]", v.c), e);
                    return Ok(self.value(b, e, item));
                }
                let pair = self.t.tuple(format!("item{k},{x}"), vec![k, x]);
                let t = self.value(b, pair, format!("py_list({place})"));
                for field in ["keys", "vals"] {
                    b.line(format!("py_append({}, ({})->{field}.items[{i}], {place});", t.c, v.c));
                }
                Ok(t)
            }
            K::Gen(e, ..) => {
                b.line(format!("for (; py_next({}, {place});) {{", v.c));
                let item = self.unslot(&format!("py_gen_value({})", v.c), e);
                Ok(self.value(b, e, item))
            }
            K::Var => {
                b.line(format!("for (i64 {i} = 0; {i} < 0; {i}++) {{"));
                Ok(self.later(b, node))
            }
            _ => Err(self.err(b.m, node, "TypeError", format!("cannot loop over {}", self.t.name(v.ty)))),
        }
    }

    pub(super) fn assign_loop(&mut self, b: &mut Body, target: &Expr, items: Vec<Val>) -> Result<()> {
        match (target, items.len()) {
            (Expr::Tuple(t), n) if t.elts.len() == n => {
                for (e, v) in t.elts.iter().zip(items) {
                    self.assign(b, e, v)?;
                }
                Ok(())
            }
            (_, 1) => self.assign(b, target, items.into_iter().next().unwrap()),
            _ => Err(self.err(b.m, target, "SyntaxError", "write two names here, like `for k, v in ...`")),
        }
    }

    /// The C variable behind a name: (value, "is set" flag, type).
    pub(super) fn variable(&mut self, b: &mut Body, node: &impl Ranged, name: &str) -> Result<(String, String, Ty)> {
        if b.func.is_some() && b.local_names.contains(name) {
            let func = b.func.clone().unwrap();
            let ty = self.t.var(format!("{func}.{name}"));
            let ty = *b.locals.entry(name.to_string()).or_insert(ty);
            return Ok((format!("v_{name}"), format!("s_{name}"), ty));
        }
        if matches!(self.names[b.m].get(name), Some(Sym::Func(..) | Sym::Module(_) | Sym::Class(_))) {
            return Err(self.err(b.m, node, "TypeError", format!("`{name}` is a function, class or module and cannot be reassigned")));
        }
        let (m, name) = match self.names[b.m].get(name) {
            Some(Sym::Global(m, n)) => (*m, n.clone()),
            _ => (b.m, name.to_string()),
        };
        Ok(self.global(m, &name))
    }

    pub(super) fn global(&mut self, m: usize, name: &str) -> (String, String, Ty) {
        let ty = self.t.var(format!("g{m}.{name}"));
        self.globals.insert((m, name.to_string()), ty);
        (format!("g{m}_{name}"), format!("s{m}_{name}"), ty)
    }

    /// `obj.field` for a class instance; new fields appear when `self.x` is assigned.
    pub(super) fn field(&mut self, b: &mut Body, node: &impl Ranged, c: usize, obj: &str, name: &str, store: bool) -> Result<(String, Ty)> {
        let found = self.classes[c].family.iter().find_map(|&k| self.classes[k].fields.iter().find(|f| f.0 == name).map(|f| f.1));
        let shared = self.find_var(c, name).or_else(|| self.classes[c].family.iter().find_map(|&k| self.find_var(k, name)));
        if let (None, Some((owner, _, false))) = (found, shared) {
            let (m, class) = (self.classes[owner].module, self.classes[owner].name.clone());
            let (slot, _, ty) = self.global(m, &format!("{class}__{name}"));
            if obj == "v_self" {
                return Ok((slot, ty));
            }
            let checked = self.not_none(b, node, obj, name);
            return Ok((format!("(*((void){checked}, &{slot}))"), ty));
        }
        let ty = match found {
            Some(ty) => ty,
            None if store || !self.strict => {
                let ty = self.t.var(format!("class{c}.{name}"));
                if store {
                    self.classes[c].fields.push((name.to_string(), ty));
                    self.t.changes += 1;
                }
                ty
            }
            None => return Err(self.err(b.m, node, "AttributeError", format!("`{}` has no attribute `{name}`", self.classes[c].name))),
        };
        if obj == "v_self" {
            return Ok((format!("({obj})->a_{name}"), ty));
        }
        let checked = self.not_none(b, node, obj, name);
        Ok((format!("((struct C{c} *){checked})->a_{name}"), ty))
    }

    /// The object, after checking at run time that it is not None.
    pub(super) fn not_none(&mut self, b: &Body, node: &impl Ranged, obj: &str, name: &str) -> String {
        let place = self.place(b.m, node);
        format!("py_obj({obj}, \"`None` has no attribute `{name}`\", {place})")
    }

    pub(super) fn declare_target(&mut self, b: &mut Body, target: &Expr, ty: Ty) -> Result<()> {
        match target {
            Expr::Name(n) => {
                let (_, _, have) = self.variable(b, target, n.id.as_str())?;
                self.unify(b.m, target, have, ty)
            }
            Expr::Attribute(a) => {
                let obj = self.expr(b, &a.value)?;
                if let K::Class(c) = self.kind(b, target, obj.ty)? {
                    let (_, have) = self.field(b, target, c, &obj.c, a.attr.as_str(), true)?;
                    self.unify(b.m, target, have, ty)?;
                }
                Ok(())
            }
            _ => Err(self.err(b.m, target, "SyntaxError", "a type hint belongs on a name")),
        }
    }

    pub(super) fn assign(&mut self, b: &mut Body, target: &Expr, v: Val) -> Result<()> {
        let m = b.m;
        match target {
            Expr::Name(n) => {
                let (slot, flag, ty) = self.variable(b, target, n.id.as_str())?;
                let v = self.coerce(b, target, v, ty)?;
                b.line(format!("{slot} = {}; {flag} = 1;", v.c));
            }
            Expr::Attribute(a) => {
                if let Some((slot, flag, _, ty, own)) = self.class_attr(b, a) {
                    if !own {
                        return Err(self.err(m, target, "TypeError", format!("`{}` belongs to a base class; set it there, or define it in this class too", a.attr)));
                    }
                    let v = self.coerce(b, target, v, ty)?;
                    b.line(format!("{slot} = {}; {flag} = 1;", v.c));
                    return Ok(());
                }
                let module = dotted(&a.value).and_then(|d| self.resolve_module(b, &d)).and_then(|f| self.module_index(&f));
                if let Some(t) = module {
                    let (slot, flag, ty) = self.global(t, a.attr.as_str());
                    let v = self.coerce(b, target, v, ty)?;
                    b.line(format!("{slot} = {}; {flag} = 1;", v.c));
                    return Ok(());
                }
                let obj = self.expr(b, &a.value)?;
                match self.kind(b, target, obj.ty)? {
                    K::Class(c) => {
                        if self.has_method(c, &[&format!("__get_{}", a.attr)]) {
                            if self.special(b, target, &obj, &format!("__set_{}", a.attr), std::slice::from_ref(&v))?.is_none() {
                                return Err(self.err(m, target, "AttributeError", format!("the property `{}` has no setter", a.attr)));
                            }
                            return Ok(());
                        }
                        let (slot, ty) = self.field(b, target, c, &obj.c, a.attr.as_str(), true)?;
                        let v = self.coerce(b, target, v, ty)?;
                        b.line(format!("{slot} = {};", v.c));
                        self.mark_set(b, target, c, &obj.c, a.attr.as_str())?;
                    }
                    K::Var => {}
                    _ => return Err(self.err(m, target, "TypeError", "cannot set attributes on this")),
                }
            }
            Expr::Subscript(s) if s.slice.is_slice_expr() => {
                let Expr::Slice(r) = &*s.slice else { unreachable!() };
                let c = self.expr(b, &s.value)?;
                let place = self.place(m, target);
                let [lo, hi] = self.slice_ends(b, r)?;
                let step = match &r.step {
                    Some(x) => {
                        let step = self.expr(b, x)?;
                        self.unify(m, &**x, INT, step.ty)?;
                        step.c
                    }
                    None => "1".into(),
                };
                let given = r.lower.is_some() as u8 | (r.upper.is_some() as u8) << 1;
                match self.kind(b, target, c.ty)? {
                    K::List(_) => {
                        let from = self.collect(b, target, v)?;
                        let from = self.coerce(b, target, from, c.ty)?;
                        b.line(format!("py_list_put({}, {lo}, {hi}, {step}, {given}, {}, {place});", c.c, from.c));
                    }
                    K::Var => {}
                    _ => return Err(self.err(m, target, "TypeError", "only a list slice can be assigned to")),
                }
            }
            Expr::Subscript(s) => {
                let c = self.expr(b, &s.value)?;
                let i = self.expr(b, &s.slice)?;
                let place = self.place(m, target);
                match self.kind(b, target, c.ty)? {
                    K::List(e) => {
                        self.unify(m, target, INT, i.ty)?;
                        let v = self.coerce(b, target, v, e)?;
                        let slot = self.slot(&v);
                        b.line(format!("py_set({}, {}, {slot}, {place});", c.c, i.c));
                    }
                    K::Dict(k, e) => {
                        let i = self.coerce(b, target, i, k)?;
                        let v = self.coerce(b, target, v, e)?;
                        let d = self.desc(k);
                        let (key, slot) = (self.slot(&i), self.slot(&v));
                        b.line(format!("py_dict_set({}, {key}, {slot}, &{d}, {place});", c.c));
                    }
                    K::Var => {}
                    K::Class(k) if self.has_method(k, &["__setitem__"]) && self.special(b, target, &c, "__setitem__", &[i, v])?.is_some() => {}
                    _ => return Err(self.err(m, target, "TypeError", format!("{} does not support item assignment", self.t.name(c.ty)))),
                }
            }
            Expr::List(l) => {
                let tuple = Expr::Tuple(ast::ExprTuple { range: l.range, elts: l.elts.clone(), ctx: l.ctx });
                return self.assign(b, &tuple, v);
            }
            Expr::Tuple(t) if t.elts.iter().any(|x| x.is_starred_expr()) => self.assign_star(b, target, &t.elts, v)?,
            Expr::Tuple(t) => {
                let place = self.place(m, target);
                let items: Vec<Ty> = match self.kind(b, target, v.ty)? {
                    K::Tuple(i) => self.t.tuples[i].clone(),
                    K::List(e) => vec![e; t.elts.len()],
                    K::Var => {
                        let key = self.scoped(b, target, "unpack");
                        let items: Vec<Ty> = (0..t.elts.len()).map(|n| self.t.var(format!("{key}{n}"))).collect();
                        let tuple = self.t.tuple(key, items.clone());
                        self.unify(m, target, v.ty, tuple)?;
                        items
                    }
                    _ => return Err(self.err(m, target, "TypeError", format!("cannot unpack {}", self.t.name(v.ty)))),
                };
                if items.len() != t.elts.len() {
                    return Err(self.err(m, target, "ValueError", format!("cannot unpack {} values into {} names", items.len(), t.elts.len())));
                }
                b.line(format!("py_unpack({}, {}, {place});", v.c, t.elts.len()));
                for (n, (name, ty)) in t.elts.iter().zip(items).enumerate() {
                    let raw = self.unslot(&format!("({})->items[{n}]", v.c), ty);
                    let item = self.value(b, ty, raw);
                    self.assign(b, name, item)?;
                }
            }
            _ => return Err(self.err(m, target, "SyntaxError", "this kind of assignment is not supported yet")),
        }
        Ok(())
    }

    /// `a, *b, c = v`: the starred name takes a list of what the others leave.
    fn assign_star(&mut self, b: &mut Body, target: &Expr, names: &[Expr], v: Val) -> Result<()> {
        let (m, place) = (b.m, self.place(b.m, target));
        let star = names.iter().position(|x| x.is_starred_expr()).unwrap_or(0);
        if names.iter().filter(|x| x.is_starred_expr()).count() > 1 {
            return Err(self.err(m, target, "SyntaxError", "only one starred name is allowed"));
        }
        let Expr::Starred(rest) = &names[star] else { unreachable!() };
        let after = names.len() - star - 1;
        if let K::Tuple(i) = self.kind(b, target, v.ty)? {
            let items = self.t.tuples[i].clone();
            if items.len() < star + after {
                return Err(self.err(m, target, "ValueError", "not enough values to unpack"));
            }
            let values: Vec<Val> = items.iter().enumerate().map(|(n, ty)| {
                let raw = self.unslot(&format!("({})->items[{n}]", v.c), *ty);
                self.value(b, *ty, raw)
            }).collect();
            let key = self.scoped(b, target, "star");
            let (list, elem) = self.new_list(b, target, key, false);
            for value in &values[star..values.len() - after] {
                self.push(b, target, target, &list.c, value.clone(), elem, false)?;
            }
            for (n, value) in values[..star].iter().enumerate() {
                self.assign(b, &names[n], value.clone())?;
            }
            self.assign(b, &rest.value, list)?;
            for n in 0..after {
                self.assign(b, &names[star + 1 + n], values[values.len() - after + n].clone())?;
            }
            return Ok(());
        }
        let list = self.collect(b, target, v)?;
        let elem = match self.kind(b, target, list.ty)? {
            K::List(e) => e,
            _ => return Ok(()),
        };
        b.line(format!("if (({})->len < {}) py_fail(\"ValueError\", \"not enough values to unpack\", {place});", list.c, star + after));
        let len = self.value(b, INT, format!("({})->len", list.c));
        let middle = self.value(b, list.ty, format!("py_list_slice({}, {star}, {} - {after}, {place})", list.c, len.c));
        for (n, name) in names.iter().enumerate() {
            let value = if n == star {
                self.assign(b, &rest.value, middle.clone())?;
                continue;
            } else if n < star {
                format!("({})->items[{n}]", list.c)
            } else {
                format!("({})->items[{} - {}]", list.c, len.c, names.len() - n)
            };
            let raw = self.unslot(&value, elem);
            let value = self.value(b, elem, raw);
            self.assign(b, name, value)?;
        }
        Ok(())
    }

    pub(super) fn aug_assign(&mut self, b: &mut Body, a: &ast::StmtAugAssign) -> Result<()> {
        let m = b.m;
        let target = &*a.target;
        // Evaluate the container or object once.
        match target {
            Expr::Subscript(s) => {
                let c = self.expr(b, &s.value)?;
                let i = self.expr(b, &s.slice)?;
                let place = self.place(m, target);
                let (old, i) = match self.kind(b, target, c.ty)? {
                    K::List(e) => {
                        self.unify(m, target, INT, i.ty)?;
                        let raw = self.unslot(&format!("py_get({}, {}, {place})", c.c, i.c), e);
                        (self.value(b, e, raw), i)
                    }
                    K::Dict(k, e) => {
                        let i = self.coerce(b, target, i, k)?;
                        let d = self.desc(k);
                        let key = self.slot(&i);
                        let raw = self.unslot(&format!("py_dict_get({}, {key}, &{d}, {place})", c.c), e);
                        (self.value(b, e, raw), i)
                    }
                    K::Var => (self.later(b, target), i),
                    K::Class(_) => match self.special(b, target, &c, "__getitem__", std::slice::from_ref(&i))? {
                        Some(old) => (old, i),
                        None => return Err(self.err(m, target, "TypeError", "this cannot be updated")),
                    },
                    _ => return Err(self.err(m, target, "TypeError", "this cannot be updated")),
                };
                let right = self.expr(b, &a.value)?;
                let new = self.binop(b, a, a.op, old, right)?;
                match self.t.kind(c.ty) {
                    K::List(e) => {
                        let new = self.coerce(b, target, new, e)?;
                        let slot = self.slot(&new);
                        b.line(format!("py_set({}, {}, {slot}, {place});", c.c, i.c));
                    }
                    K::Dict(k, e) => {
                        let new = self.coerce(b, target, new, e)?;
                        let d = self.desc(k);
                        let (key, slot) = (self.slot(&i), self.slot(&new));
                        b.line(format!("py_dict_set({}, {key}, {slot}, &{d}, {place});", c.c));
                    }
                    K::Class(_) => {
                        self.special(b, target, &c, "__setitem__", &[i, new])?.ok_or_else(|| self.err(m, target, "TypeError", "this cannot be updated"))?;
                    }
                    _ => {}
                }
                Ok(())
            }
            Expr::Attribute(x) if dotted(&x.value).and_then(|d| self.resolve_module(b, &d)).is_none() && self.class_attr(b, x).is_none() && !self.is_property(x.attr.as_str()) => {
                let obj = self.expr(b, &x.value)?;
                let K::Class(c) = self.kind(b, target, obj.ty)? else {
                    return match self.kind(b, target, obj.ty)? {
                        K::Var => Ok(()),
                        _ => Err(self.err(m, target, "TypeError", "cannot set attributes on this")),
                    };
                };
                let (slot, ty) = self.field(b, target, c, &obj.c, x.attr.as_str(), false)?;
                let current = self.read_field(b, target, c, &obj.c, x.attr.as_str(), slot.clone());
                let old = self.value(b, ty, current);
                let right = self.expr(b, &a.value)?;
                if let (K::List(_), ast::Operator::Add) = (self.t.kind(ty), a.op) {
                    self.unify(m, target, ty, right.ty)?;
                    let place = self.place(m, target);
                    b.line(format!("py_extend({}, {}, {place});", old.c, right.c));
                    return Ok(());
                }
                let new = self.binop(b, a, a.op, old, right)?;
                let new = self.coerce(b, target, new, ty)?;
                b.line(format!("{slot} = {};", new.c));
                self.mark_set(b, target, c, &obj.c, x.attr.as_str())?;
                Ok(())
            }
            _ => {
                let left = self.expr(b, target)?;
                let right = self.expr(b, &a.value)?;
                // `xs += ys` changes the list in place, as in Python.
                if let (K::List(_), ast::Operator::Add) = (self.t.kind(left.ty), a.op) {
                    self.unify(m, target, left.ty, right.ty)?;
                    let place = self.place(m, target);
                    b.line(format!("py_extend({}, {}, {place});", left.c, right.c));
                    return Ok(());
                }
                if matches!(self.t.kind(left.ty), K::Set(_)) && matches!(self.t.kind(right.ty), K::Set(_)) {
                    let old = left.clone();
                    let new = self.binop(b, a, a.op, left, right)?;
                    let place = self.place(m, target);
                    let t = b.temp();
                    b.line(format!("List *{t} = {};", new.c));
                    b.line(format!("py_clear({0}); py_extend({0}, {t}, {place});", old.c));
                    return Ok(());
                }
                let new = self.binop(b, a, a.op, left, right)?;
                self.assign(b, target, new)
            }
        }
    }

    /// The loop over an object's `__next__`, which ends at StopIteration.
    fn until_stop(&mut self, b: &mut Body, node: &Expr, v: Val, i: &str) -> Result<Val> {
            let (h, done) = (format!("h{i}"), format!("done{i}"));
            let mut stops: Vec<String> = self.errors.keys().cloned().filter(|name| {
                let mut at = name.as_str();
                while !at.is_empty() && at != "StopIteration" {
                    at = self.errors.get(at).map_or("", |x| x.as_str());
                }
                !at.is_empty()
            }).map(|name| c_string(&name)).collect();
            stops.sort();
            b.line("for (;;) {".into());
            b.line(format!("_Bool {done} = 0; Handler {h}; py_push(&{h}); if (py_setjmp({h}.ctx) == 0) {{"));
            let item = self.special(b, node, &v, "__next__", &[])?.expect("has __next__");
            let kept = format!("n{i}");
            let ty = self.t.c(item.ty);
            b.line(format!("py_pop(); {kept}_set({});", item.c));
            // The value has to outlive the block that watches for StopIteration.
            let at = b.out.rfind(&format!("_Bool {done}")).expect("just written");
            b.out.insert_str(at, &format!("{ty} {kept};\n"));
            b.out = b.out.replace(&format!("{kept}_set({});", item.c), &format!("{kept} = {};", item.c));
            b.line(format!("}} else {{ static const char *const s{i}[] = {{{}, 0}}; if (!py_exc_in(s{i})) py_throw(py_state.exc); {done} = 1; }}", stops.join(", ")));
            b.line(format!("if ({done}) break;"));
            Ok(val(kept, item.ty))
    }

    /// Some class has a property of this name.
    fn is_property(&self, name: &str) -> bool {
        let get = format!("__get_{name}");
        self.classes.iter().any(|c| c.methods.contains_key(&get))
    }
}
