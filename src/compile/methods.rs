//! Calls, and the methods of the built-in types.

use super::*;

impl<'a> Compiler<'a> {
    pub(super) fn call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall) -> Result<Val> {
        let m = b.m;
        if let Expr::Attribute(a) = &*c.func {
            if matches!(&*a.value, Expr::Call(s) if dotted(&s.func).as_deref() == Some("super")) {
                return self.super_call(b, e, c, a.attr.as_str());
            }
            // `Class.method(self, ...)` names the implementation itself.
            if let Expr::Name(n) = &*a.value {
                if let Some(Sym::Class(k)) = self.names[m].get(n.id.as_str()).cloned() {
                    if let Some(cname) = self.find_method(k, a.attr.as_str()) {
                        // `@staticmethod` and `@classmethod` have an unused first parameter.
                        let unused = self.funcs[&cname].params.first().is_some_and(|p| p.0 == "__static" || p.0.starts_with("__cls_"));
                        let this = unused.then(|| val("0", self.class_type(k)));
                        return self.invoke(b, e, c, &cname, a.attr.as_str(), this);
                    }
                    if let Some((_, _, read, ty, _)) = self.class_attr(b, a) {
                        let f = self.value(b, ty, read);
                        let given = self.given(b, &c.args, &c.keywords)?;
                        return self.apply_given(b, e, &f, given);
                    }
                }
            }
            if let Some(path) = dotted(&c.func).and_then(|d| self.resolve_module(b, &d)) {
                if path.starts_with("kernel.") {
                    return self.kernel_call(b, e, c, &path);
                }
                if let Some((base, name)) = path.rsplit_once('.') {
                    if let Some(t) = self.module_index(base) {
                        let cname = format!("f{t}_{name}");
                        if self.funcs.contains_key(&cname) && !matches!(self.names[t].get(name), Some(Sym::Global(..))) {
                            return self.invoke(b, e, c, &cname, name, None);
                        }
                        if let Some(class) = self.classes.iter().position(|k| k.module == t && k.name == name) {
                            return self.construct(b, e, c, class);
                        }
                    }
                }
                // Not a function: perhaps a method on a variable in another module.
                let base = path.rsplit_once('.').map_or("", |x| x.0);
                if self.module_index(base).is_some() || self.module_index(&path).is_some() {
                    return Err(self.err(m, e, "AttributeError", format!("`{path}` does not exist")));
                }
            }
            let obj = self.expr(b, &a.value)?;
            return self.method(b, e, c, obj, a.attr.as_str());
        }

        let held = dotted(&c.func).map_or(true, |n| {
            b.comps.iter().any(|x| x.0 == n)
                || b.local_names.contains(&n)
                || match self.names[m].get(&n) {
                    Some(Sym::Global(..)) => true,
                    None => self.globals.contains_key(&(m, n.clone())),
                    _ => false,
                }
        });
        if held {
            // A function value kept in a variable, list and so on.
            let f = self.expr(b, &c.func)?;
            let given = self.given(b, &c.args, &c.keywords)?;
            return self.apply_given(b, e, &f, given);
        }
        let name = dotted(&c.func).unwrap_or_default();
        if !b.local_names.contains(&name) {
            match self.names[m].get(&name).cloned() {
                Some(Sym::Func(f)) => return self.invoke(b, e, c, &f, &name, None),
                Some(Sym::Class(k)) => return self.construct(b, e, c, k),
                Some(Sym::Module(path)) if path.starts_with("kernel.") => return self.kernel_call(b, e, c, &path),
                Some(_) => return Err(self.err(m, e, "TypeError", format!("`{name}` is not a function"))),
                None => {}
            }
        }
        self.builtin(b, e, c, &name)
    }

    pub(super) fn method(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, obj: Val, name: &str) -> Result<Val> {
        let m = b.m;
        let place = self.place(m, e);
        let kind = self.kind(b, e, obj.ty)?;
        if let K::Class(k) = kind {
            // A function that is a class variable is given the object, as a method is.
            if self.find_method(k, name).is_none() && self.find_var(k, name).is_some_and(|v| matches!(self.t.kind(v.1), K::Func(_) | K::Var)) {
                let (owner, ty, copied) = self.find_var(k, name).expect("just found");
                let read = if copied {
                    let (slot, _) = self.field(b, e, k, &obj.c, name, false)?;
                    self.read_field(b, e, k, &obj.c, name, slot)
                } else {
                    self.var_value(owner, name)
                };
                let f = self.value(b, ty, read);
                // The object goes first, before what the call gives.
                let mut args = vec![Expr::Name(ast::ExprName { range: e.range(), id: "__obj".into(), ctx: ast::ExprContext::Load })];
                args.extend(c.args.iter().cloned());
                b.comps.push(("__obj".into(), obj.clone()));
                let given = self.given(b, &args, &c.keywords);
                b.comps.pop();
                return self.apply_given(b, e, &f, given?);
            }
            // A field holding a function can be called like a method.
            if self.find_method(k, name).is_none() && self.classes[k].family.iter().any(|x| self.classes[*x].fields.iter().any(|f| f.0 == name)) {
                let (slot, ty) = self.field(b, e, k, &obj.c, name, false)?;
                let f = self.value(b, ty, slot);
                let given = self.given(b, &c.args, &c.keywords)?;
                return self.apply_given(b, e, &f, given);
            }
            return self.dispatch(b, e, c, k, name, obj);
        }
        // `.sort(key=..., reverse=...)` is the only use of keyword arguments on built-in methods.
        let mut reverse = "0".to_string();
        let mut key = None;
        for k in &c.keywords {
            match k.arg.as_ref().map(|a| a.as_str()) {
                Some("reverse") if name == "sort" => reverse = self.condition(b, &k.value)?,
                Some("key") if name == "sort" => key = Some(self.expr(b, &k.value)?),
                _ => return Err(self.err(m, e, "TypeError", format!("{name}() does not accept this keyword"))),
            }
        }
        let args = if matches!(name, "append" | "insert" | "add" | "get" | "setdefault") { self.raw_args(b, c)? } else { self.args(b, c)? };
        if kind == K::Var {
            // Guess from method names that only one type has.
            match name {
                "append" if args.len() == 1 => {
                    let list = self.t.keyed(format!("append{}", obj.ty), K::List(args[0].ty));
                    self.unify(m, e, obj.ty, list)?;
                }
                "upper" | "lower" | "strip" | "lstrip" | "rstrip" | "split" | "replace" | "startswith" | "endswith" => {
                    self.unify(m, e, obj.ty, STR)?;
                }
                _ => {}
            }
            return Ok(self.later(b, e));
        }
        let bad = |s: &Self| s.err(m, e, "AttributeError", format!("{} has no method `{name}` with {} argument(s)", s.t.name(obj.ty), args.len()));
        let o = obj.c.clone();
        let none = val("0", NONE);
        match kind {
            K::Gen(elem, sent, back) if name == "send" && c.args.len() == 1 => {
                let v = self.raw(b, &c.args[0])?;
                self.t.optional(sent);
                let v = self.coerce(b, &c.args[0], v, sent)?;
                let slot = self.slot(&v);
                b.line(format!("if (!py_send({o}, {slot}, {place})) {{"));
                self.stop(b, e, &o, back)?;
                b.line("}".into());
                let raw = self.unslot(&format!("py_gen_value({o})"), elem);
                Ok(self.value(b, elem, raw))
            }
            K::File => match (name, args.len()) {
                ("read", 0) => Ok(self.value(b, STR, format!("py_read({o}, {place})"))),
                ("write", 1) => {
                    self.unify(m, e, STR, args[0].ty)?;
                    b.line(format!("py_write({o}, {}, {place});", args[0].c));
                    Ok(none)
                }
                ("close", 0) => {
                    b.line(format!("py_close({o});"));
                    Ok(none)
                }
                _ => Err(bad(self)),
            },
            K::Str if name == "join" && args.len() == 1 => {
                // Anything that can be looped over will do, as long as it gives strings.
                let mut args = args;
                if matches!(self.t.kind(args[0].ty), K::Str | K::Set(_) | K::Tuple(_) | K::Dict(..) | K::View(..) | K::Gen(..)) {
                    args[0] = self.collect(b, &c.args[0], args[0].clone())?;
                }
                let list = self.t.keyed("list[str]".into(), K::List(STR));
                self.unify(m, e, list, args[0].ty)?;
                Ok(self.value(b, STR, format!("py_join({o}, {}, {place})", args[0].c)))
            }
            K::Str => {
                // Every argument is a string, except how many `replace` may change.
                for (i, a) in args.iter().enumerate() {
                    self.unify(m, e, if name == "replace" && i == 2 { INT } else { STR }, a.ty)?;
                }
                let a = args.first().map(|v| v.c.clone()).unwrap_or_default();
                let (ty, code) = match (name, args.len()) {
                    ("upper", 0) => (STR, format!("py_upper({o}, {place})")),
                    ("lower", 0) => (STR, format!("py_lower({o}, {place})")),
                    ("strip", 0) => (STR, format!("py_strip({o}, 3, {place})")),
                    ("lstrip", 0) => (STR, format!("py_strip({o}, 1, {place})")),
                    ("rstrip", 0) => (STR, format!("py_strip({o}, 2, {place})")),
                    ("replace", 2) => (STR, format!("py_replace({o}, {a}, {}, {place})", args[1].c)),
                    ("replace", 3) => (STR, format!("py_replace_some({o}, {a}, {}, {}, {place})", args[1].c, args[2].c)),
                    ("find", 1) => (INT, format!("py_find({o}, {a})")),
                    ("rfind", 1) => (INT, format!("py_rfind({o}, {a})")),
                    ("index", 1) => (INT, format!("py_index_of({o}, {a}, {place})")),
                    ("count", 1) => (INT, format!("py_count({o}, {a})")),
                    ("startswith", 1) => (BOOL, format!("py_startswith({o}, {a})")),
                    ("endswith", 1) => (BOOL, format!("py_endswith({o}, {a})")),
                    ("isdigit", 0) => (BOOL, format!("py_isdigit({o})")),
                    ("isalpha", 0) => (BOOL, format!("py_isalpha({o})")),
                    ("split", 0) | ("split", 1) => {
                        let ty = self.t.keyed("list[str]".into(), K::List(STR));
                        let sep = if a.is_empty() { "0".into() } else { a };
                        (ty, format!("py_split({o}, {sep}, {place})"))
                    }
                    _ => return Err(bad(self)),
                };
                Ok(self.value(b, ty, code))
            }
            K::List(x) => {
                let d = self.desc(x);
                match (name, args.len()) {
                    ("append", 1) => {
                        self.widen(x, &args);
                        let v = self.coerce(b, e, args[0].clone(), x)?;
                        let slot = self.slot(&v);
                        b.line(format!("py_append({o}, {slot}, {place});"));
                        Ok(none)
                    }
                    ("extend", 1) => {
                        self.unify(m, e, obj.ty, args[0].ty)?;
                        b.line(format!("py_extend({o}, {}, {place});", args[0].c));
                        Ok(none)
                    }
                    ("insert", 2) => {
                        self.unify(m, e, INT, args[0].ty)?;
                        let v = self.coerce(b, e, args[1].clone(), x)?;
                        let slot = self.slot(&v);
                        b.line(format!("py_insert({o}, {}, {slot}, {place});", args[0].c));
                        Ok(none)
                    }
                    ("pop", 0) | ("pop", 1) => {
                        let i = match args.first() {
                            Some(a) => {
                                self.unify(m, e, INT, a.ty)?;
                                a.c.clone()
                            }
                            None => "-1".into(),
                        };
                        let raw = self.unslot(&format!("py_pop_at({o}, {i}, {place})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("remove" | "index" | "count", 1) => {
                        let v = self.coerce(b, e, args[0].clone(), x)?;
                        let slot = self.slot(&v);
                        Ok(match name {
                            "remove" => {
                                b.line(format!("py_remove({o}, {slot}, &{d}, {place});"));
                                none
                            }
                            "index" => self.value(b, INT, format!("py_list_index({o}, {slot}, &{d}, {place})")),
                            _ => self.value(b, INT, format!("py_list_count({o}, {slot}, &{d})")),
                        })
                    }
                    ("sort", 0) => {
                        self.sort(b, e, &obj, key, &reverse)?;
                        Ok(none)
                    }
                    ("reverse", 0) => {
                        b.line(format!("py_reverse({o});"));
                        Ok(none)
                    }
                    ("clear", 0) => {
                        b.line(format!("py_clear({o});"));
                        Ok(none)
                    }
                    ("copy", 0) => Ok(self.value(b, obj.ty, format!("py_list_slice({o}, 0, 9223372036854775807LL, {place})"))),
                    _ => Err(bad(self)),
                }
            }
            K::Set(x) => {
                let d = self.desc(x);
                match (name, args.len()) {
                    ("add" | "remove" | "discard", 1) => {
                        let v = self.coerce(b, e, args[0].clone(), x)?;
                        let slot = self.slot(&v);
                        b.line(match name {
                            "add" => format!("py_set_add({o}, {slot}, &{d}, {place});"),
                            "remove" => format!("py_remove({o}, {slot}, &{d}, {place});"),
                            _ => format!("py_set_discard({o}, {slot}, &{d});"),
                        });
                        Ok(none)
                    }
                    ("union" | "intersection" | "difference" | "symmetric_difference", 1) => {
                        self.unify(m, e, obj.ty, args[0].ty)?;
                        let op = match name {
                            "union" => '|',
                            "intersection" => '&',
                            "difference" => '-',
                            _ => '^',
                        };
                        Ok(self.value(b, obj.ty, format!("py_set_op({o}, {}, '{op}', &{d}, {place})", args[0].c)))
                    }
                    ("clear", 0) => {
                        b.line(format!("py_clear({o});"));
                        Ok(none)
                    }
                    ("copy", 0) => Ok(self.value(b, obj.ty, format!("py_list_slice({o}, 0, 9223372036854775807LL, {place})"))),
                    _ => Err(bad(self)),
                }
            }
            K::Dict(k, x) => {
                let kd = self.desc(k);
                match (name, args.len()) {
                    // Views are the dict itself, so they show it as it is when looked at.
                    ("keys" | "values" | "items", 0) => {
                        let which = VIEWS.iter().position(|v| *v == name).unwrap_or(0) as u8;
                        let ty = self.t.keyed(format!("{name}{k},{x}"), K::View(k, x, which));
                        Ok(self.value(b, ty, o))
                    }
                    ("get", 1) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let key = self.slot(&key);
                        let ty = self.scoped(b, e, "get");
                        let ty = self.t.keyed(ty, K::Opt(x));
                        if self.t.is_pointer(x) {
                            let raw = self.unslot(&format!("py_dict_get_or({o}, {key}, 0, &{kd})"), x);
                            Ok(self.value(b, ty, raw))
                        } else {
                            Ok(self.value(b, ty, format!("py_dict_opt({o}, {key}, &{kd}, {place})")))
                        }
                    }
                    ("get", 2) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let other = self.coerce(b, e, args[1].clone(), x)?;
                        let (key, other) = (self.slot(&key), self.slot(&other));
                        let raw = self.unslot(&format!("py_dict_get_or({o}, {key}, {other}, &{kd})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("setdefault", 2) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let other = self.coerce(b, e, args[1].clone(), x)?;
                        let (key, other) = (self.slot(&key), self.slot(&other));
                        let raw = self.unslot(&format!("py_dict_setdefault({o}, {key}, {other}, &{kd}, {place})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("pop", 1) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let key = self.slot(&key);
                        let raw = self.unslot(&format!("py_dict_pop({o}, {key}, &{kd}, {place})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("clear", 0) => {
                        b.line(format!("py_clear(&({o})->keys); py_clear(&({o})->vals);"));
                        Ok(none)
                    }
                    _ => Err(bad(self)),
                }
            }
            _ => Err(bad(self)),
        }
    }

    /// The key of every item of a list, for `key=` arguments: (keys list, key description).
    pub(super) fn keys_of(&mut self, b: &mut Body, node: &Expr, list: &Val, elem: Ty, f: &Val) -> Result<(String, String)> {
        let place = self.place(b.m, node);
        let key = self.scoped(b, node, "keys");
        let kt = self.t.var(format!("{key}k"));
        let keys = b.temp();
        b.line(format!("List *{keys} = py_list({place});"));
        let i = b.temp();
        b.line(format!("for (i64 {i} = 0; {i} < ({})->len; {i}++) {{", list.c));
        let raw = self.unslot(&format!("({})->items[{i}]", list.c), elem);
        let item = self.value(b, elem, raw);
        let made = self.apply(b, node, f, vec![item])?;
        let made = self.coerce(b, node, made, kt)?;
        let slot = self.slot(&made);
        b.line(format!("py_append({keys}, {slot}, {place});"));
        b.line("}".into());
        Ok((keys, self.desc(kt)))
    }

    pub(super) fn sort(&mut self, b: &mut Body, node: &Expr, list: &Val, key: Option<Val>, reverse: &str) -> Result<()> {
        let place = self.place(b.m, node);
        let elem = match self.kind(b, node, list.ty)? {
            K::List(x) => x,
            _ => return Ok(()),
        };
        match key {
            Some(f) => {
                let (keys, kd) = self.keys_of(b, node, list, elem, &f)?;
                b.line(format!("py_sort_by({}, {keys}, &{kd}, {reverse}, {place});", list.c));
            }
            None => {
                let d = self.desc(elem);
                b.line(format!("py_sort({}, &{d}, {reverse}, {place});", list.c));
            }
        }
        Ok(())
    }
}
