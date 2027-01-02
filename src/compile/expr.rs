//! Expressions and operators.

use super::*;

impl<'a> Compiler<'a> {
    // ----- expressions -----

    pub(super) fn load_global(&mut self, b: &mut Body, node: &impl Ranged, m: usize, name: &str) -> Result<Val> {
        let ty = self.t.var(format!("g{m}.{name}"));
        if !self.globals.contains_key(&(m, name.to_string())) {
            if self.strict {
                return Err(self.err(b.m, node, "NameError", format!("name `{name}` is not defined")));
            }
            return Ok(val("0", ty));
        }
        let place = self.place(b.m, node);
        b.line(format!("py_need(s{m}_{name}, \"name '{name}' is not defined\", {place});"));
        Ok(self.value(b, ty, format!("g{m}_{name}")))
    }

    /// Expands the first part of a dotted path through the file's imports.
    pub(super) fn resolve_module(&self, b: &Body, path: &str) -> Option<String> {
        let (first, rest) = path.split_once('.').map_or((path, None), |(a, r)| (a, Some(r)));
        if b.local_names.contains(first) {
            return None;
        }
        match self.names[b.m].get(first) {
            Some(Sym::Module(full)) => Some(match rest {
                Some(r) => format!("{full}.{r}"),
                None => full.clone(),
            }),
            _ => None,
        }
    }

    /// A value about to be used, which therefore must not be `None`.
    pub(super) fn expr(&mut self, b: &mut Body, e: &Expr) -> Result<Val> {
        let v = self.raw(b, e)?;
        Ok(self.unwrap(b, e, v))
    }

    /// The value as it is, `None` included.
    pub(super) fn raw(&mut self, b: &mut Body, e: &Expr) -> Result<Val> {
        let m = b.m;
        let place = self.place(m, e);
        match e {
            Expr::Constant(c) => match &c.value {
                ast::Constant::None => Ok(val("0", NONE)),
                ast::Constant::Bool(v) => Ok(val((*v as u8).to_string(), BOOL)),
                ast::Constant::Str(s) => self.string(b, e, s),
                ast::Constant::Int(i) => match i.to_string().parse::<i64>() {
                    Ok(v) => Ok(val(format!("{v}LL"), INT)),
                    Err(_) => Err(self.err(m, e, "OverflowError", "number does not fit in 64 bits")),
                },
                ast::Constant::Float(f) if f.is_finite() => Ok(val(format!("{f:e}"), FLOAT)),
                _ => Err(self.err(m, e, "TypeError", "this kind of value is not supported yet")),
            },
            Expr::Name(n) => {
                let name = n.id.to_string();
                if let Some((_, v)) = b.comps.iter().rev().find(|c| c.0 == name) {
                    return Ok(v.clone());
                }
                if b.func.is_some() && b.local_names.contains(&name) {
                    let (slot, flag, ty) = self.variable(b, e, &name)?;
                    b.line(format!("py_need({flag}, \"local variable '{name}' used before assignment\", {place});"));
                    return Ok(self.value(b, ty, slot));
                }
                match self.names[m].get(&name).cloned() {
                    Some(Sym::Global(t, n)) => self.load_global(b, e, t, &n),
                    Some(Sym::Func(f)) => Ok(self.function_value(b, &f)),
                    Some(Sym::Module(path)) if path.starts_with("kernel.math.") => {
                        self.constant(b, e, &path).unwrap_or_else(|| Err(self.err(m, e, "TypeError", format!("`{name}` can only be called"))))
                    }
                    Some(_) => Err(self.err(m, e, "TypeError", format!("`{name}` is a class or module, not a value"))),
                    None if matches!(name.as_str(), "len" | "str" | "int" | "float" | "abs" | "bool" | "ord" | "chr")
                        && !self.globals.contains_key(&(m, name.clone())) => self.builtin_value(b, e, &name),
                    None => self.load_global(b, e, m, &name),
                }
            }
            Expr::Attribute(a) if a.attr.as_str() == "__name__" && self.type_of(b, &a.value).is_some() => {
                let x = self.type_of(b, &a.value).unwrap().clone();
                let v = self.raw(b, &x)?;
                let d = self.desc(v.ty);
                let slot = self.slot(&v);
                Ok(self.value(b, STR, format!("py_type({slot}, &{d}, 0, {place})")))
            }
            Expr::Attribute(a) => {
                if let Some((_, _, read, ty, _)) = self.class_attr(b, a) {
                    return Ok(self.value(b, ty, read));
                }
                if let Some(v) = dotted(e).and_then(|d| self.resolve_module(b, &d)).and_then(|p| self.constant(b, e, &p)) {
                    return v;
                }
                let module = dotted(&a.value).and_then(|d| self.resolve_module(b, &d)).and_then(|f| self.module_index(&f));
                if let Some(t) = module {
                    let cname = format!("f{t}_{}", a.attr);
                    if self.funcs.contains_key(&cname) && !matches!(self.names[t].get(a.attr.as_str()), Some(Sym::Global(..))) {
                        return Ok(self.function_value(b, &cname));
                    }
                    return self.load_global(b, e, t, a.attr.as_str());
                }
                let obj = self.expr(b, &a.value)?;
                match self.kind(b, e, obj.ty)? {
                    K::Class(c) if self.has_method(c, &[&format!("__get_{}", a.attr)]) => {
                        Ok(self.special(b, e, &obj, &format!("__get_{}", a.attr), &[])?.expect("has a getter"))
                    }
                    K::Class(c) => {
                        let (slot, ty) = self.field(b, e, c, &obj.c, a.attr.as_str(), false)?;
                        let slot = self.read_field(b, e, c, &obj.c, a.attr.as_str(), slot);
                        let v = self.value(b, ty, slot);
                        if self.t.is_pointer(ty) && !matches!(self.t.kind(ty), K::Class(_) | K::Opt(_)) {
                            b.line(format!("py_need({} != 0, \"attribute '{}' was never set\", {place});", v.c, a.attr));
                        }
                        Ok(v)
                    }
                    K::Var => Ok(self.later(b, e)),
                    _ => Err(self.err(m, e, "AttributeError", format!("{} has no attribute `{}`", self.t.name(obj.ty), a.attr))),
                }
            }
            Expr::BinOp(o) if o.op == ast::Operator::Mod && literal_str(&o.left).is_some() => {
                self.percent(b, e, literal_str(&o.left).unwrap_or_default(), &o.right)
            }
            Expr::BinOp(o) => {
                let l = self.expr(b, &o.left)?;
                let r = self.expr(b, &o.right)?;
                self.binop(b, e, o.op, l, r)
            }
            Expr::UnaryOp(u) => {
                let v = self.expr(b, &u.operand)?;
                if u.op == ast::UnaryOp::Not {
                    let t = self.truth(&v);
                    return Ok(self.value(b, BOOL, format!("!{t}")));
                }
                match self.kind(b, e, v.ty)? {
                    K::Class(_) if u.op == ast::UnaryOp::USub => match self.special(b, e, &v, "__neg__", &[])? {
                        Some(out) => Ok(out),
                        None => Err(self.err(m, e, "TypeError", format!("bad operand: {}", self.t.name(v.ty)))),
                    },
                    K::Float if u.op == ast::UnaryOp::USub => Ok(self.value(b, FLOAT, format!("-{}", v.c))),
                    K::Float if u.op == ast::UnaryOp::UAdd => Ok(v),
                    K::Int | K::Bool => Ok(match u.op {
                        ast::UnaryOp::USub => self.value(b, INT, format!("py_sub(0, {}, {place})", v.c)),
                        ast::UnaryOp::Invert => self.value(b, INT, format!("~(i64){}", v.c)),
                        _ => val(v.c, INT),
                    }),
                    K::Var => Ok(self.later(b, e)),
                    _ => Err(self.err(m, e, "TypeError", format!("bad operand: {}", self.t.name(v.ty)))),
                }
            }
            Expr::BoolOp(o) => {
                // Like Python, `a or b` yields one of the operands and skips the rest.
                let first = self.raw(b, &o.values[0])?;
                let result = b.temp();
                b.line(format!("{} {result} = {};", self.t.c(first.ty), first.c));
                for next in &o.values[1..] {
                    let test = self.truth(&val(result.clone(), first.ty));
                    let test = if o.op == ast::BoolOp::And { test } else { format!("!{test}") };
                    b.line(format!("if ({test}) {{"));
                    let v = self.raw(b, next)?;
                    let v = self.coerce(b, next, v, first.ty)?;
                    b.line(format!("{result} = {};", v.c));
                    b.line("}".into());
                }
                Ok(val(result, first.ty))
            }
            Expr::IfExp(i) => {
                let t = self.condition(b, &i.test)?;
                let key = self.key(m, e, "if");
                let key = format!("{}{key}", b.func.as_deref().unwrap_or(""));
                let ty = self.t.var(key);
                let result = b.temp();
                b.line(format!("{} {result};", self.t.c(ty)));
                b.line(format!("if ({t}) {{"));
                let yes = self.raw(b, &i.body)?;
                let yes = self.coerce(b, &*i.body, yes, ty)?;
                b.line(format!("{result} = {};", yes.c));
                b.line("} else {".into());
                let no = self.raw(b, &i.orelse)?;
                let no = self.coerce(b, &*i.orelse, no, ty)?;
                b.line(format!("{result} = {};", no.c));
                b.line("}".into());
                Ok(val(result, ty))
            }
            Expr::Compare(c) => {
                let result = b.temp();
                b.line(format!("_Bool {result} = 0;"));
                let mut left = self.raw(b, &c.left)?;
                for (op, right) in c.ops.iter().zip(&c.comparators) {
                    let right_val = self.raw(b, right)?;
                    let test = self.compare(b, e, *op, &left, &right_val)?;
                    b.line(format!("{result} = {test};"));
                    b.line(format!("if ({result}) {{"));
                    left = right_val;
                }
                for _ in &c.ops {
                    b.line("}".into());
                }
                Ok(val(result, BOOL))
            }
            Expr::Subscript(s) => {
                let v = self.expr(b, &s.value)?;
                if matches!(self.t.kind(v.ty), K::Class(_)) && !s.slice.is_slice_expr() {
                    let i = self.raw(b, &s.slice)?;
                    if let Some(out) = self.special(b, e, &v, "__getitem__", &[i])? {
                        return Ok(out);
                    }
                }
                if let Expr::Slice(r) = &*s.slice {
                    let ends = self.slice_ends(b, r)?;
                    if let Some(x) = &r.step {
                        let step = self.expr(b, x)?;
                        self.unify(m, &**x, INT, step.ty)?;
                        let given = r.lower.is_some() as u8 | (r.upper.is_some() as u8) << 1;
                        let rest = format!("{}, {}, {}, {given}, {place}", ends[0], ends[1], step.c);
                        return match self.kind(b, e, v.ty)? {
                            K::Str => Ok(self.value(b, STR, format!("py_slice_step({}, {rest})", v.c))),
                            K::List(_) => Ok(self.value(b, v.ty, format!("py_list_step({}, {rest})", v.c))),
                            K::Var => Ok(self.later(b, e)),
                            _ => Err(self.err(m, e, "TypeError", "only str and list can be sliced")),
                        };
                    }
                    return match self.kind(b, e, v.ty)? {
                        K::Str => Ok(self.value(b, STR, format!("py_slice({}, {}, {}, {place})", v.c, ends[0], ends[1]))),
                        K::List(_) => Ok(self.value(b, v.ty, format!("py_list_slice({}, {}, {}, {place})", v.c, ends[0], ends[1]))),
                        K::Var => Ok(self.later(b, e)),
                        _ => Err(self.err(m, e, "TypeError", "only str and list can be sliced")),
                    };
                }
                let i = self.expr(b, &s.slice)?;
                match self.kind(b, e, v.ty)? {
                    K::Tuple(t) => {
                        self.unify(m, &*s.slice, INT, i.ty)?;
                        // A fixed position picks that item's own type.
                        let fixed = match &*s.slice {
                            Expr::Constant(c) => match &c.value {
                                ast::Constant::Int(n) => n.to_string().parse::<i64>().ok(),
                                _ => None,
                            },
                            Expr::UnaryOp(u) if u.op == ast::UnaryOp::USub => match &*u.operand {
                                Expr::Constant(c) => match &c.value {
                                    ast::Constant::Int(n) => n.to_string().parse::<i64>().ok().map(|n| -n),
                                    _ => None,
                                },
                                _ => None,
                            },
                            _ => None,
                        };
                        let items = self.t.tuples[t].clone();
                        let x = match fixed {
                            Some(n) => {
                                let at = if n < 0 { n + items.len() as i64 } else { n };
                                match items.get(at as usize) {
                                    Some(x) => *x,
                                    None => return Err(self.err(m, e, "IndexError", "tuple index out of range")),
                                }
                            }
                            None => self.same_items(b, e, t)?,
                        };
                        let raw = self.unslot(&format!("py_get({}, {}, {place})", v.c, i.c), x);
                        Ok(self.value(b, x, raw))
                    }
                    K::Str => {
                        self.unify(m, &*s.slice, INT, i.ty)?;
                        Ok(self.value(b, STR, format!("py_index({}, {}, {place})", v.c, i.c)))
                    }
                    K::List(x) => {
                        self.unify(m, &*s.slice, INT, i.ty)?;
                        let raw = self.unslot(&format!("py_get({}, {}, {place})", v.c, i.c), x);
                        Ok(self.value(b, x, raw))
                    }
                    K::Dict(k, x) => {
                        let i = self.coerce(b, &*s.slice, i, k)?;
                        let d = self.desc(k);
                        let key = self.slot(&i);
                        let raw = self.unslot(&format!("py_dict_get({}, {key}, &{d}, {place})", v.c), x);
                        Ok(self.value(b, x, raw))
                    }
                    K::Var => Ok(self.later(b, e)),
                    _ => Err(self.err(m, e, "TypeError", format!("{} cannot be indexed", self.t.name(v.ty)))),
                }
            }
            Expr::List(l) => {
                let key = self.scoped(b, e, "list");
                let (list, elem) = self.new_list(b, e, key, false);
                let values = l.elts.iter().map(|x| self.raw(b, x)).collect::<Result<Vec<_>>>()?;
                self.widen(elem, &values);
                for (x, v) in l.elts.iter().zip(values) {
                    self.push(b, e, x, &list.c, v, elem, false)?;
                }
                Ok(list)
            }
            Expr::Tuple(t) => {
                let values = t.elts.iter().map(|x| self.raw(b, x)).collect::<Result<Vec<_>>>()?;
                let key = self.scoped(b, e, "tuple");
                let items: Vec<Ty> = (0..values.len()).map(|n| self.t.var(format!("{key}{n}"))).collect();
                let ty = self.t.tuple(key, items.clone());
                let tuple = self.value(b, ty, format!("py_list({place})"));
                for ((x, v), want) in t.elts.iter().zip(values).zip(items) {
                    if self.t.kind(v.ty) == K::None {
                        return Err(self.err(m, x, "TypeError", "None cannot be put in a tuple yet"));
                    }
                    let v = self.coerce(b, x, v, want)?;
                    let slot = self.slot(&v);
                    b.line(format!("py_append({}, {slot}, {place});", tuple.c));
                }
                Ok(tuple)
            }
            Expr::Set(t) => {
                let key = self.scoped(b, e, "set");
                let (set, elem) = self.new_list(b, e, key, true);
                for x in &t.elts {
                    let v = self.raw(b, x)?;
                    self.push(b, e, x, &set.c, v, elem, true)?;
                }
                Ok(set)
            }
            Expr::Lambda(l) => self.lambda(b, e, l),
            Expr::Dict(d) => {
                let key = self.key(m, e, "dict");
                let key = format!("{}{key}", b.func.as_deref().unwrap_or(""));
                let k = self.t.var(format!("{key}k"));
                let v = self.t.var(format!("{key}v"));
                let ty = self.t.keyed(key, K::Dict(k, v));
                let dict = self.value(b, ty, format!("py_dict({place})"));
                for (dk, dv) in d.keys.iter().zip(&d.values) {
                    let Some(dk) = dk else {
                        return Err(self.err(m, e, "SyntaxError", "`**` in dicts is not supported"));
                    };
                    let a = self.raw(b, dk)?;
                    let a = self.coerce(b, dk, a, k)?;
                    let x = self.raw(b, dv)?;
                    let x = self.coerce(b, dv, x, v)?;
                    let kd = self.desc(k);
                    let (a, x) = (self.slot(&a), self.slot(&x));
                    b.line(format!("py_dict_set({}, {a}, {x}, &{kd}, {place});", dict.c));
                }
                Ok(dict)
            }
            // `sum(x for x in y)`: built as a list, which gives the same answers.
            Expr::GeneratorExp(g) => {
                let list = ast::ExprListComp { range: g.range, elt: g.elt.clone(), generators: g.generators.clone() };
                self.expr(b, &Expr::ListComp(list))
            }
            Expr::ListComp(l) => {
                let key = self.scoped(b, e, "comp");
                self.list_comp(b, e, key, &l.generators, &l.elt, false)
            }
            Expr::SetComp(l) => {
                let key = self.scoped(b, e, "setcomp");
                self.list_comp(b, e, key, &l.generators, &l.elt, true)
            }
            Expr::DictComp(l) => {
                let key = self.scoped(b, e, "dictcomp");
                let k = self.t.var(format!("{key}k"));
                let v = self.t.var(format!("{key}v"));
                let ty = self.t.keyed(key, K::Dict(k, v));
                let dict = self.value(b, ty, format!("py_dict({place})"));
                self.comprehension(b, &l.generators, &mut |me, b| {
                    let a = me.raw(b, &l.key)?;
                    let a = me.coerce(b, &*l.key, a, k)?;
                    let x = me.raw(b, &l.value)?;
                    let x = me.coerce(b, &*l.value, x, v)?;
                    let d = me.desc(k);
                    let (a, x) = (me.slot(&a), me.slot(&x));
                    b.line(format!("py_dict_set({}, {a}, {x}, &{d}, {place});", dict.c));
                    Ok(())
                })?;
                Ok(dict)
            }
            Expr::JoinedStr(j) => {
                let mut pieces = Vec::new();
                for part in &j.values {
                    let piece = match part {
                        Expr::FormattedValue(f) => {
                            let mut v = self.raw(b, &f.value)?;
                            match f.conversion {
                                ast::ConversionFlag::None => {}
                                ast::ConversionFlag::Str => v = self.to_str(b, e, v)?,
                                ast::ConversionFlag::Repr => {
                                    let d = self.desc(v.ty);
                                    let slot = self.slot(&v);
                                    let place = self.place(m, &*f.value);
                                    v = self.value(b, STR, format!("py_show({slot}, &{d}, {place})"));
                                }
                                ast::ConversionFlag::Ascii => return Err(self.err(m, e, "SyntaxError", "`!a` is not supported")),
                            }
                            if f.format_spec.is_some() {
                                v = self.unwrap(b, e, v);
                            }
                            match &f.format_spec {
                                None => self.to_str(b, e, v)?,
                                Some(spec) => {
                                    let text = match &**spec {
                                        Expr::JoinedStr(s) => s.values.iter().filter_map(literal_str).collect::<String>(),
                                        other => literal_str(other).unwrap_or_default().to_string(),
                                    };
                                    let Some(spec) = Spec::parse(&text) else {
                                        return Err(self.err(m, e, "SyntaxError", format!("the format `{text}` is not supported")));
                                    };
                                    self.formatted(b, e, v, &spec, &text)?
                                }
                            }
                        }
                        other => self.expr(b, other)?,
                    };
                    pieces.push(piece.c);
                }
                self.joined(b, e, pieces)
            }
            Expr::Call(c) => self.call(b, e, c),
            Expr::Yield(y) => {
                let Some((elem, sent, _)) = b.yields else {
                    return Err(self.err(m, e, "SyntaxError", "`yield` belongs inside a function"));
                };
                let v = match &y.value {
                    Some(x) => self.raw(b, x)?,
                    None => val("0", NONE),
                };
                let v = self.coerce(b, e, v, elem)?;
                let slot = self.slot(&v);
                b.line(format!("py_yield(gen, {slot});"));
                // `next()` sends None.
                self.t.optional(sent);
                let raw = self.unslot("py_gen_sent(gen)", sent);
                Ok(self.value(b, sent, raw))
            }
            Expr::YieldFrom(y) => self.yield_from(b, e, &y.value),
            Expr::NamedExpr(n) => {
                let v = self.raw(b, &n.value)?;
                self.assign(b, &n.target, v)?;
                self.raw(b, &load(&n.target))
            }
            _ => Err(self.err(m, e, "SyntaxError", "this expression is not supported yet")),
        }
    }

    /// The `x` of `type(x)`, unless the program has a `type` of its own.
    fn type_of<'e>(&self, b: &Body, e: &'e Expr) -> Option<&'e Expr> {
        let Expr::Call(c) = e else { return None };
        let own = b.local_names.contains("type") || self.names[b.m].contains_key("type") || self.globals.contains_key(&(b.m, "type".to_string()));
        (dotted(&c.func).as_deref() == Some("type") && c.args.len() == 1 && c.keywords.is_empty() && !own).then(|| &c.args[0])
    }

    /// Where a slice starts and stops.
    pub(super) fn slice_ends(&mut self, b: &mut Body, r: &ast::ExprSlice) -> Result<[String; 2]> {
        let mut ends = ["0".to_string(), "9223372036854775807LL".to_string()];
        for (n, x) in [&r.lower, &r.upper].into_iter().enumerate() {
            if let Some(x) = x {
                let i = self.expr(b, x)?;
                self.unify(b.m, &**x, INT, i.ty)?;
                ends[n] = i.c;
            }
        }
        Ok(ends)
    }

    fn joined(&mut self, b: &mut Body, e: &Expr, mut pieces: Vec<String>) -> Result<Val> {
        let place = self.place(b.m, e);
        match pieces.len() {
            0 => self.string(b, e, ""),
            1 => Ok(val(pieces.remove(0), STR)),
            n => Ok(self.value(b, STR, format!("py_cat((const Str *const[]){{{}}}, {n}, {place})", pieces.join(", ")))),
        }
    }

    /// One value as text, the way a format spec (written `text`) asks.
    fn formatted(&mut self, b: &mut Body, e: &Expr, v: Val, spec: &Spec, text: &str) -> Result<Val> {
        let (m, place) = (b.m, self.place(b.m, e));
        let kind = self.kind(b, e, v.ty)?;
        let number = matches!(kind, K::Int | K::Float | K::Bool | K::Var);
        if !number && (spec.places.is_some() || spec.kind != 0 || spec.comma || spec.sign || spec.align == b'=') {
            return Err(self.err(m, e, "ValueError", format!("the format `{text}` needs a number")));
        }
        let text = match spec.places {
            Some(places) => {
                let mut v = match kind {
                    K::Var => val("0", FLOAT),
                    _ => self.coerce(b, e, v, FLOAT)?,
                };
                if spec.kind == b'%' {
                    v = self.value(b, FLOAT, format!("{} * 100", v.c));
                }
                let mut out = self.value(b, STR, format!("py_fixed({}, {places}, {place})", v.c));
                if spec.kind == b'%' {
                    let sign = self.string(b, e, "%")?;
                    out = self.value(b, STR, format!("py_concat({}, {}, {place})", out.c, sign.c));
                }
                out
            }
            None if spec.kind != 0 => {
                if kind == K::Float {
                    return Err(self.err(m, e, "ValueError", format!("the format `{text}` needs a whole number")));
                }
                let v = self.coerce(b, e, v, INT)?;
                let base = match spec.kind {
                    b'b' => 2,
                    b'o' => 8,
                    _ => 16,
                };
                let out = self.value(b, STR, format!("py_radix({}, {base}, 0, {place})", v.c));
                if spec.kind == b'X' { self.value(b, STR, format!("py_upper({}, {place})", out.c)) } else { out }
            }
            // With a format, True and False are shown as 1 and 0.
            None if kind == K::Bool => {
                let v = self.value(b, INT, v.c);
                self.to_str(b, e, v)?
            }
            None => self.to_str(b, e, v)?,
        };
        let align = match spec.align {
            0 if number => b'>',
            0 => b'<',
            a => a,
        };
        if spec.width == 0 && !spec.comma && !spec.sign {
            return Ok(text);
        }
        let flags = spec.comma as u8 | (spec.sign as u8) << 1;
        Ok(self.value(b, STR, format!("py_format({}, {}, {}, {align}, {flags}, {place})", text.c, spec.width, spec.fill)))
    }

    /// `"..." % values`, with the text written in place.
    fn percent(&mut self, b: &mut Body, e: &Expr, format: &str, right: &Expr) -> Result<Val> {
        let (m, place) = (b.m, self.place(b.m, e));
        let values: Vec<Val> = match right {
            Expr::Tuple(t) => t.elts.iter().map(|x| self.raw(b, x)).collect::<Result<_>>()?,
            _ => {
                let v = self.raw(b, right)?;
                match self.t.kind(v.ty) {
                    K::Tuple(i) => {
                        let items = self.t.tuples[i].clone();
                        items.into_iter().enumerate().map(|(n, ty)| {
                            let raw = self.unslot(&format!("({})->items[{n}]", v.c), ty);
                            self.value(b, ty, raw)
                        }).collect()
                    }
                    _ => vec![v],
                }
            }
        };
        let count = values.len();
        let mut values = values.into_iter();
        let (mut pieces, mut plain, mut used) = (Vec::new(), String::new(), 0);
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                plain.push(c);
                continue;
            }
            if chars.next_if_eq(&'%').is_some() {
                plain.push('%');
                continue;
            }
            let (mut left, mut zero, mut sign, mut seen) = (false, false, false, String::from("%"));
            while let Some(f) = chars.next_if(|c| matches!(c, '-' | '0' | '+')) {
                seen.push(f);
                match f {
                    '-' => left = true,
                    '0' => zero = true,
                    _ => sign = true,
                }
            }
            let mut digits = |chars: &mut std::iter::Peekable<std::str::Chars>, seen: &mut String| {
                let mut n: Option<u32> = None;
                while let Some(d) = chars.next_if(char::is_ascii_digit) {
                    seen.push(d);
                    n = Some(n.unwrap_or(0).saturating_mul(10).saturating_add(d as u32 - '0' as u32));
                }
                n
            };
            let width = digits(&mut chars, &mut seen).unwrap_or(0);
            let places = chars.next_if_eq(&'.').map(|_| {
                seen.push('.');
                digits(&mut chars, &mut seen).unwrap_or(0)
            });
            let c = chars.next().unwrap_or(' ');
            seen.push(c);
            let bad = |s: &Self| s.err(m, e, "ValueError", format!("the format `{seen}` is not supported"));
            if !"disrfxXo".contains(c) || width > 1000 || places.is_some_and(|p| p > 15 || c != 'f') {
                return Err(bad(self));
            }
            let Some(mut v) = values.next() else {
                return Err(self.err(m, e, "TypeError", "not enough arguments for format string"));
            };
            used += 1;
            if !plain.is_empty() {
                pieces.push(self.string(b, e, &plain)?.c);
                plain.clear();
            }
            let number = !matches!(c, 's' | 'r');
            if number {
                v = self.unwrap(b, e, v);
            }
            let kind = self.kind(b, e, v.ty)?;
            match c {
                'r' => {
                    let d = self.desc(v.ty);
                    let slot = self.slot(&v);
                    v = self.value(b, STR, format!("py_show({slot}, &{d}, {place})"));
                }
                's' => v = self.to_str(b, e, v)?,
                _ if !matches!(kind, K::Int | K::Float | K::Bool | K::Var) => {
                    return Err(self.err(m, e, "TypeError", format!("`%{c}` needs a number, not {}", self.t.name(v.ty))));
                }
                'd' | 'i' if kind == K::Float => v = self.value(b, INT, format!("py_int_float({}, {place})", v.c)),
                _ => {}
            }
            let spec = Spec {
                fill: if zero && number && !left { b'0' } else { b' ' },
                align: if left { b'<' } else if zero && number { b'=' } else { b'>' },
                sign: sign && number,
                width,
                comma: false,
                places: (c == 'f').then(|| places.unwrap_or(6) as u8),
                kind: if matches!(c, 'x' | 'X' | 'o') { c as u8 } else { 0 },
            };
            pieces.push(self.formatted(b, e, v, &spec, &seen)?.c);
        }
        if used != count {
            return Err(self.err(m, e, "TypeError", "not all arguments converted during string formatting"));
        }
        if !plain.is_empty() {
            pieces.push(self.string(b, e, &plain)?.c);
        }
        self.joined(b, e, pieces)
    }

    fn list_comp(&mut self, b: &mut Body, e: &Expr, key: String, generators: &[ast::Comprehension], elt: &Expr, set: bool) -> Result<Val> {
        let (list, elem) = self.new_list(b, e, key, set);
        self.comprehension(b, generators, &mut |me, b| {
            let v = me.raw(b, elt)?;
            me.push(b, e, elt, &list.c, v, elem, set)
        })?;
        Ok(list)
    }

    pub(super) fn binop(&mut self, b: &mut Body, node: &impl Ranged, op: ast::Operator, l: Val, r: Val) -> Result<Val> {
        use ast::Operator as O;
        let place = self.place(b.m, node);
        let (lk, rk) = (self.kind(b, node, l.ty)?, self.kind(b, node, r.ty)?);
        if matches!(lk, K::Class(_)) {
            let name = match op {
                O::Add => "__add__",
                O::Sub => "__sub__",
                O::Mult => "__mul__",
                O::Div => "__truediv__",
                O::FloorDiv => "__floordiv__",
                O::Mod => "__mod__",
                O::Pow => "__pow__",
                _ => "",
            };
            if let Some(out) = self.special(b, node, &l, name, std::slice::from_ref(&r))? {
                return Ok(out);
            }
        }
        // The right side's turn, as in `1 + money`.
        if matches!(rk, K::Class(_)) {
            let name = match op {
                O::Add => "__radd__",
                O::Sub => "__rsub__",
                O::Mult => "__rmul__",
                O::Div => "__rtruediv__",
                O::FloorDiv => "__rfloordiv__",
                O::Mod => "__rmod__",
                O::Pow => "__rpow__",
                _ => "",
            };
            if let Some(out) = self.special(b, node, &r, name, std::slice::from_ref(&l))? {
                return Ok(out);
            }
        }
        if lk == K::Var || rk == K::Var {
            // A str or list on one side decides the result.
            if op == O::Add || op == O::Mult {
                for (k, t) in [(lk, l.ty), (rk, r.ty)] {
                    if k == K::Str || matches!(k, K::List(_)) {
                        return Ok(val("0", t));
                    }
                }
            }
            return Ok(self.later(b, node));
        }
        let ints = |k: K| k == K::Int || k == K::Bool;
        let nums = |k: K| ints(k) || k == K::Float;
        match (op, lk, rk) {
            (O::Add, K::Str, K::Str) => return Ok(self.value(b, STR, format!("py_concat({}, {}, {place})", l.c, r.c))),
            (O::Add, K::List(_), K::List(_)) => {
                self.unify(b.m, node, l.ty, r.ty)?;
                return Ok(self.value(b, l.ty, format!("py_list_concat({}, {}, {place})", l.c, r.c)));
            }
            (O::Mult, K::Str, k) if ints(k) => return Ok(self.value(b, STR, format!("py_repeat({}, {}, {place})", l.c, r.c))),
            (O::Mult, K::List(_), k) if ints(k) => return Ok(self.value(b, l.ty, format!("py_list_repeat({}, {}, {place})", l.c, r.c))),
            _ => {}
        }
        if matches!(lk, K::Set(_)) && matches!(rk, K::Set(_)) {
            let which = match op {
                O::BitOr => Some('|'),
                O::BitAnd => Some('&'),
                O::Sub => Some('-'),
                O::BitXor => Some('^'),
                _ => None,
            };
            if let (Some(which), K::Set(x)) = (which, lk) {
                self.unify(b.m, node, l.ty, r.ty)?;
                let d = self.desc(x);
                return Ok(self.value(b, l.ty, format!("py_set_op({}, {}, '{which}', &{d}, {place})", l.c, r.c)));
            }
        }
        let symbol = match op {
            O::Add => "+",
            O::Sub => "-",
            O::Mult => "*",
            O::Div => "/",
            O::FloorDiv => "//",
            O::Mod => "%",
            O::Pow => "**",
            O::LShift => "<<",
            O::RShift => ">>",
            O::BitOr => "|",
            O::BitAnd => "&",
            O::BitXor => "^",
            O::MatMult => "@",
        };
        let bad = format!("unsupported operand types for {symbol}: {} and {}", self.t.name(l.ty), self.t.name(r.ty));
        if !nums(lk) || !nums(rk) || op == O::MatMult {
            return Err(self.err(b.m, node, "TypeError", bad));
        }
        let (a, c) = (l.c, r.c);
        if op == O::Div || lk == K::Float || rk == K::Float {
            let (a, c) = (format!("(double)({a})"), format!("(double)({c})"));
            let code = match op {
                O::Add | O::Sub | O::Mult => format!("{a} {symbol} {c}"),
                O::Div => format!("py_fdiv({a}, {c}, {place})"),
                O::FloorDiv => format!("py_ffloordiv({a}, {c}, {place})"),
                O::Mod => format!("py_fmod({a}, {c}, {place})"),
                O::Pow => format!("py_fpow({a}, {c}, {place})"),
                _ => return Err(self.err(b.m, node, "TypeError", bad)),
            };
            return Ok(self.value(b, FLOAT, code));
        }
        let code = match op {
            O::Add => format!("py_add({a}, {c}, {place})"),
            O::Sub => format!("py_sub({a}, {c}, {place})"),
            O::Mult => format!("py_mul({a}, {c}, {place})"),
            O::FloorDiv => format!("py_div({a}, {c}, {place})"),
            O::Mod => format!("py_mod({a}, {c}, {place})"),
            O::Pow => format!("py_pow({a}, {c}, {place})"),
            O::LShift => format!("py_shl({a}, {c}, {place})"),
            O::RShift => format!("py_shr({a}, {c}, {place})"),
            _ => format!("(i64){a} {symbol} (i64){c}"),
        };
        Ok(self.value(b, INT, code))
    }

    pub(super) fn compare(&mut self, b: &mut Body, node: &impl Ranged, op: ast::CmpOp, l: &Val, r: &Val) -> Result<String> {
        use ast::CmpOp as C;
        let equality = matches!(op, C::Is | C::IsNot | C::Eq | C::NotEq);
        if !equality {
            let (l, r) = (self.unwrap(b, node, l.clone()), self.unwrap(b, node, r.clone()));
            if matches!(self.t.kind(l.ty), K::Opt(_)) || matches!(self.t.kind(r.ty), K::Opt(_)) {
                return Ok("0".into());
            }
            return self.plain_compare(b, node, op, &l, &r);
        }
        let (x, y) = (self.t.kind(l.ty), self.t.kind(r.ty));
        let optional = |k: K| matches!(k, K::Opt(_));
        if (optional(x) || optional(y)) && x != K::None && y != K::None {
            // Both sides as optional values, so `None == 5` is False and not an error.
            let ty = if optional(x) { l.ty } else { r.ty };
            let (l, r) = (self.coerce(b, node, l.clone(), ty)?, self.coerce(b, node, r.clone(), ty)?);
            let d = self.desc(ty);
            let not = if matches!(op, C::IsNot | C::NotEq) { "!" } else { "" };
            return Ok(format!("{not}py_eq((u64){}, (u64){}, &{d})", l.c, r.c));
        }
        self.plain_compare(b, node, op, l, r)
    }

    fn plain_compare(&mut self, b: &mut Body, node: &impl Ranged, op: ast::CmpOp, l: &Val, r: &Val) -> Result<String> {
        use ast::CmpOp as C;
        if matches!(op, C::Is | C::IsNot | C::Eq | C::NotEq) {
            let (x, y) = (self.t.kind(l.ty), self.t.kind(r.ty));
            let not = if matches!(op, C::IsNot | C::NotEq) { "!" } else { "" };
            if x == K::None || y == K::None {
                let (other, kind) = if x == K::None { (r, y) } else { (l, x) };
                return Ok(match kind {
                    K::None => format!("{not}1"),
                    K::Class(_) | K::Var | K::Opt(_) => format!("{not}({} == 0)", other.c),
                    _ => format!("{not}0"),
                });
            }
            if let (K::Class(_), K::Class(_), C::Is | C::IsNot) = (x, y, op) {
                return Ok(format!("{not}((void *){} == (void *){})", l.c, r.c));
            }
        }
        let (lk, rk) = (self.kind(b, node, l.ty)?, self.kind(b, node, r.ty)?);
        if matches!(op, C::In | C::NotIn) {
            let not = if op == C::NotIn { "!" } else { "" };
            return Ok(match rk {
                K::Str => {
                    self.unify(b.m, node, STR, l.ty)?;
                    format!("{not}(py_find({}, {}) >= 0)", r.c, l.c)
                }
                K::Tuple(t) => {
                    let x = self.same_items(b, node, t)?;
                    let v = self.coerce(b, node, l.clone(), x)?;
                    let (d, slot) = (self.desc(x), self.slot(&v));
                    format!("{not}(py_list_find({}, {slot}, &{d}) >= 0)", r.c)
                }
                K::List(e) | K::Set(e) => {
                    let find = if matches!(rk, K::Set(_)) { "py_find_hashed" } else { "py_list_find" };
                    let v = self.coerce(b, node, l.clone(), e)?;
                    let (d, slot) = (self.desc(e), self.slot(&v));
                    format!("{not}({find}({}, {slot}, &{d}) >= 0)", r.c)
                }
                K::View(.., which) if which != 0 => {
                    let here = Expr::Constant(ast::ExprConstant { range: node.range(), value: ast::Constant::None, kind: None });
                    let all = self.collect(b, &here, r.clone())?;
                    let K::List(e) = self.t.kind(all.ty) else { unreachable!() };
                    let v = self.coerce(b, node, l.clone(), e)?;
                    let (d, slot) = (self.desc(e), self.slot(&v));
                    format!("{not}(py_list_find({}, {slot}, &{d}) >= 0)", all.c)
                }
                K::Dict(k, _) | K::View(k, ..) => {
                    let v = self.coerce(b, node, l.clone(), k)?;
                    let (d, slot) = (self.desc(k), self.slot(&v));
                    format!("{not}py_dict_has({}, {slot}, &{d})", r.c)
                }
                K::Var => "0".into(),
                K::Class(_) if self.has_method(match rk { K::Class(c) => c, _ => 0 }, &["__contains__"]) => {
                    match self.special(b, node, r, "__contains__", std::slice::from_ref(l))? {
                        Some(found) => format!("{not}{}", found.c),
                        None => return Err(self.err(b.m, node, "TypeError", format!("`in` does not work on {}", self.t.name(r.ty)))),
                    }
                }
                _ => return Err(self.err(b.m, node, "TypeError", format!("`in` does not work on {}", self.t.name(r.ty)))),
            });
        }
        if lk == K::Var || rk == K::Var {
            self.unify(b.m, node, l.ty, r.ty)?;
            return Ok("0".into());
        }
        if matches!(lk, K::Class(_)) || matches!(rk, K::Class(_)) {
            // Each comparison, and the one to ask of the other object if this one lacks it.
            let pair = match op {
                C::Lt => Some(("__lt__", "__gt__")),
                C::Gt => Some(("__gt__", "__lt__")),
                C::LtE => Some(("__le__", "__ge__")),
                C::GtE => Some(("__ge__", "__le__")),
                _ => None,
            };
            if let Some((mine, theirs)) = pair {
                let out = match self.special(b, node, l, mine, std::slice::from_ref(r))? {
                    Some(v) => Some(v),
                    None => self.special(b, node, r, theirs, std::slice::from_ref(l))?,
                };
                return match out {
                    Some(v) => Ok(self.truth(&v)),
                    None => Err(self.err(b.m, node, "TypeError", format!("these objects need `{mine}` to be compared this way"))),
                };
            }
        }
        let symbol = match op {
            C::Eq => "==",
            C::NotEq => "!=",
            C::Lt => "<",
            C::LtE => "<=",
            C::Gt => ">",
            C::GtE => ">=",
            _ => return Err(self.err(b.m, node, "SyntaxError", "`is` works with None and objects; use == here")),
        };
        let nums = |k: K| matches!(k, K::Int | K::Bool | K::Float);
        if nums(lk) && nums(rk) {
            return Ok(format!("({} {symbol} {})", l.c, r.c));
        }
        if lk == K::Str && rk == K::Str {
            return Ok(format!("(py_str_cmp({}, {}) {symbol} 0)", l.c, r.c));
        }
        let ordered = |k: K| matches!(k, K::Tuple(_) | K::List(_));
        if ordered(lk) && ordered(rk) && !matches!(op, C::Eq | C::NotEq) && self.t.unify(l.ty, r.ty) {
            let d = self.desc(l.ty);
            let (a, c) = (self.slot(l), self.slot(r));
            return Ok(format!("(py_order({a}, {c}, &{d}) {symbol} 0)"));
        }
        if matches!(op, C::Eq | C::NotEq) && self.t.unify(l.ty, r.ty) {
            let d = self.desc(l.ty);
            let (a, c) = (self.slot(l), self.slot(r));
            let not = if op == C::NotEq { "!" } else { "" };
            return Ok(format!("{not}py_eq({a}, {c}, &{d})"));
        }
        Err(self.err(b.m, node, "TypeError", format!("cannot compare {} with {}", self.t.name(l.ty), self.t.name(r.ty))))
    }

    /// `yield from x`: passes its values on, and for a generator what is sent to
    /// it, then is what it returned.
    fn yield_from(&mut self, b: &mut Body, e: &Expr, from: &Expr) -> Result<Val> {
        let m = b.m;
        let Some((elem, sent, _)) = b.yields else {
            return Err(self.err(m, e, "SyntaxError", "`yield` belongs inside a function"));
        };
        let generator = match from {
            Expr::Call(c) if matches!(dotted(&c.func).as_deref(), Some("range" | "zip" | "enumerate")) => None,
            _ => Some(self.expr(b, from)?),
        };
        if let Some(g) = &generator {
            if let K::Gen(y, s, back) = self.kind(b, e, g.ty)? {
                self.unify(m, e, sent, s)?;
                let place = self.place(m, e);
                b.line(format!("for (_Bool more = py_next({0}, {place}); more; more = py_send({0}, py_gen_sent(gen), {place})) {{", g.c));
                let raw = self.unslot(&format!("py_gen_value({})", g.c), y);
                let item = self.value(b, y, raw);
                let item = self.coerce(b, e, item, elem)?;
                let slot = self.slot(&item);
                b.line(format!("py_yield(gen, {slot});"));
                b.line("}".into());
                let raw = self.unslot(&format!("py_gen_result({})", g.c), back);
                return Ok(self.value(b, back, raw));
            }
        }
        let item = match generator {
            Some(v) => {
                let i = b.temp();
                vec![self.over(b, from, v, &i)?]
            }
            None => self.open_loop(b, from)?,
        };
        let [item] = <[Val; 1]>::try_from(item).map_err(|_| self.err(m, e, "SyntaxError", "`yield from` needs one value at a time"))?;
        let v = self.coerce(b, e, item, elem)?;
        let slot = self.slot(&v);
        b.line(format!("py_yield(gen, {slot});"));
        b.line("}".into());
        Ok(val("0", NONE))
    }
}
