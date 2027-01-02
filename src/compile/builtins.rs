//! Built-in functions.

use super::*;

impl<'a> Compiler<'a> {
    pub(super) fn builtin(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, name: &str) -> Result<Val> {
        let m = b.m;
        let place = self.place(m, e);
        // `max(*values)` is the largest of them, like `max(values)`.
        if matches!(name, "min" | "max") {
            if let [Expr::Starred(star)] = &c.args[..] {
                let mut plain = c.clone();
                plain.args = vec![(*star.value).clone()];
                return self.builtin(b, e, &plain, name);
            }
        }
        if name == "print" {
            let mut args = Vec::new();
            for node in &c.args {
                args.push(match node {
                    Expr::Starred(star) => (self.expr(b, &star.value)?, Some(&*star.value)),
                    _ => (self.raw(b, node)?, None),
                });
            }
            let (mut sep, mut end) = (None, None);
            for k in &c.keywords {
                let v = self.raw(b, &k.value)?;
                self.unify(m, &k.value, STR, v.ty)?;
                match k.arg.as_ref().map(|a| a.as_str()) {
                    Some("sep") => sep = Some(v.c),
                    Some("end") => end = Some(v.c),
                    _ => return Err(self.err(m, e, "TypeError", "print() accepts only `sep` and `end`")),
                }
            }
            let between = match &sep {
                Some(s) => format!("con_write(({s})->data, ({s})->len);"),
                None => "con_putc(' ');".into(),
            };
            // After a `*`, whether anything came before is only known when running.
            let some = self.value(b, BOOL, "0".into()).c;
            for (v, spread) in args {
                let v = match spread {
                    Some(from) => {
                        let i = b.temp();
                        Some(self.over(b, from, v.clone(), &i)?)
                    }
                    None => None,
                }
                .map_or((v, false), |item| (item, true));
                b.line(format!("if ({some}) {{ {between} }} {some} = 1;"));
                let s = self.to_str(b, e, v.0)?;
                b.line(format!("if ({0}) con_write(({0})->data, ({0})->len);", s.c));
                if v.1 {
                    b.line("}".into());
                }
            }
            match end {
                Some(s) => b.line(format!("con_write(({s})->data, ({s})->len);")),
                None => b.line("con_putc('\\n');".into()),
            }
            return Ok(val("0", NONE));
        }
        // A `range` that is kept or passed on, rather than looped over, is made into a list.
        if name == "range" {
            let key = self.scoped(b, e, "range");
            let (list, elem) = self.new_list(b, e, key, false);
            let item = self.open_loop(b, e)?;
            self.push(b, e, e, &list.c, item[0].clone(), elem, false)?;
            b.line("}".into());
            return Ok(list);
        }

        // `zip(..)` passed on rather than looped over: the list of its pairs.
        if name == "zip" && !c.args.is_empty() && c.keywords.is_empty() {
            let range = e.range();
            let pair = |ctx: ast::ExprContext| -> Expr {
                let elts = (0..c.args.len()).map(|i| ast::ExprName { range, id: format!("__a{i}").into(), ctx }.into()).collect();
                ast::ExprTuple { range, elts, ctx }.into()
            };
            let each = ast::Comprehension { range: Default::default(), target: pair(ast::ExprContext::Store), iter: e.clone(), ifs: Vec::new(), is_async: false };
            let list: Expr = ast::ExprListComp { range, elt: Box::new(pair(ast::ExprContext::Load)), generators: vec![each] }.into();
            return self.raw(b, &list);
        }

        let mut reverse = "0".to_string();
        let mut by = None;
        for k in &c.keywords {
            match k.arg.as_ref().map(|a| a.as_str()) {
                Some("reverse") if name == "sorted" => reverse = self.condition(b, &k.value)?,
                Some("key") if matches!(name, "sorted" | "min" | "max") => by = Some(self.expr(b, &k.value)?),
                _ => return Err(self.err(m, e, "TypeError", format!("{name}() does not accept this keyword"))),
            }
        }
        if matches!(name, "list" | "sorted" | "set") && c.args.len() == 1 {
            let key = self.scoped(b, e, "tolist");
            let (list, elem) = self.new_list(b, e, key, name == "set");
            let items = self.open_loop(b, &c.args[0])?;
            // `zip` and `enumerate` give several values a round: they become a tuple.
            let zipped = c.args[0].as_call_expr().is_some_and(|z| dotted(&z.func).as_deref() == Some("zip"));
            let item = if items.len() == 1 && !zipped { items[0].clone() } else { self.pair(b, e, items) };
            self.push(b, e, e, &list.c, item, elem, name == "set")?;
            b.line("}".into());
            if name == "sorted" {
                self.sort(b, e, &list, by, &reverse)?;
            }
            return Ok(list);
        }
        if name == "set" && c.args.is_empty() {
            let key = self.scoped(b, e, "emptyset");
            return Ok(self.new_list(b, e, key, true).0);
        }
        if matches!(name, "map" | "filter") && c.args.len() == 2 {
            // These give a list, not a lazy iterator.
            let f = self.expr(b, &c.args[0])?;
            let key = self.scoped(b, e, "map");
            let (list, elem) = self.new_list(b, e, key, false);
            let items = self.open_loop(b, &c.args[1])?;
            let item = items[0].clone();
            // `filter(None, ..)` keeps what is true.
            let made = if name == "filter" && is_none(&c.args[0]) { item.clone() } else { self.apply(b, e, &f, vec![item.clone()])? };
            if name == "map" {
                self.push(b, e, e, &list.c, made, elem, false)?;
            } else {
                let item = self.coerce(b, e, item, elem)?;
                let (test, slot) = (self.truth(&made), self.slot(&item));
                b.line(format!("if ({test}) py_append({}, {slot}, {place});", list.c));
            }
            b.line("}".into());
            return Ok(list);
        }
        if name == "isinstance" && c.args.len() == 2 {
            let v = self.expr(b, &c.args[0])?;
            let wanted: Vec<&Expr> = match &c.args[1] {
                Expr::Tuple(t) => t.elts.iter().collect(),
                other => vec![other],
            };
            let kind = self.kind(b, e, v.ty)?;
            if !matches!(kind, K::Class(_)) {
                // Any other value's type is settled here; only a None has to be looked for.
                let (kind, test) = match kind {
                    K::Opt(inner) => (self.t.kind(inner), format!("({} != 0)", v.c)),
                    other => (other, "1".into()),
                };
                if matches!(kind, K::Var) {
                    return Ok(val("0", BOOL));
                }
                let is = wanted.iter().any(|w| match dotted(w).as_deref() {
                    Some("int") => matches!(kind, K::Int | K::Bool),
                    Some("bool") => matches!(kind, K::Bool),
                    Some("float") => matches!(kind, K::Float),
                    Some("str") => matches!(kind, K::Str),
                    Some("list") => matches!(kind, K::List(_)),
                    Some("dict") => matches!(kind, K::Dict(..)),
                    Some("set") => matches!(kind, K::Set(_)),
                    Some("tuple") => matches!(kind, K::Tuple(_)),
                    _ => false,
                });
                return Ok(self.value(b, BOOL, if is { test } else { "0".into() }));
            }
            let mut tests = vec!["0".to_string()];
            for w in wanted {
                let K::Class(k) = dotted(w).and_then(|n| self.named_type(m, &n)).map_or(K::Var, |t| self.t.kind(t)) else {
                    return Err(self.err(m, w, "TypeError", "isinstance() needs a class of yours"));
                };
                for sub in 0..self.classes.len() {
                    if self.t.is_sub(sub, k) {
                        let ty = self.class_type(sub);
                        let d = self.desc(ty);
                        tests.push(format!("({0} && ({0})->desc == &{d})", v.c));
                    }
                }
            }
            return Ok(self.value(b, BOOL, tests.join(" || ")));
        }

        // `any(.. for ..)` and `all(.. for ..)` stop at the first item that settles them.
        if matches!(name, "any" | "all") && c.args.len() == 1 {
            if let Expr::GeneratorExp(g) = &c.args[0] {
                let all = name == "all";
                let found = self.value(b, BOOL, if all { "1" } else { "0" }.to_string());
                let done = b.temp();
                self.comprehension(b, &g.generators, &mut |me, b| {
                    let truth = me.condition(b, &g.elt)?;
                    let stop = if all { format!("!{truth}") } else { truth };
                    b.line(format!("if ({stop}) {{ {} = {}; goto {done}; }}", found.c, !all as u8));
                    Ok(())
                })?;
                b.line(format!("{done}:;"));
                return Ok(found);
            }
        }

        let args = if matches!(name, "str" | "bool" | "repr" | "type") { self.raw_args(b, c)? } else { self.args(b, c)? };
        let (lo, hi) = match name {
            "divmod" | "pow" => (2, 2),
            "any" | "all" | "reversed" | "hex" | "bin" | "oct" | "repr" | "type" | "hash" => (1, 1),
            "tuple" => return Err(self.err(m, e, "TypeError", "write a tuple as (a, b); tuple() is not supported")),
            "input" => (0, 1),
            "open" | "round" => (1, 2),
            "run" => (1, 1),
            "min" | "max" => (1, 16),
            "int" | "next" => (1, 2),
            "len" | "str" | "float" | "bool" | "abs" | "ord" | "chr" | "sum" => (1, 1),
            "eval" | "exec" => return Err(self.err(m, e, "SyntaxError", format!("{name}() is not supported"))),
            _ => return Err(self.err(m, e, "NameError", format!("name `{name}` is not defined (or this built-in is not supported yet)"))),
        };
        if args.len() < lo || args.len() > hi {
            return Err(self.err(m, e, "TypeError", format!("wrong number of arguments for {name}()")));
        }
        let first = args.first().cloned().unwrap_or_else(|| val("0", NONE));
        match name {
            "hash" => {
                if let Some(given) = self.special(b, e, &first, "__hash__", &[])? {
                    return Ok(given);
                }
                let d = self.desc(first.ty);
                let slot = self.slot(&first);
                Ok(self.value(b, INT, format!("py_hash({slot}, &{d})")))
            }
            "divmod" => {
                let q = self.binop(b, e, ast::Operator::FloorDiv, first.clone(), args[1].clone())?;
                let r = self.binop(b, e, ast::Operator::Mod, first, args[1].clone())?;
                Ok(self.pair(b, e, vec![q, r]))
            }
            "next" => {
                if let K::Class(_) = self.kind(b, e, first.ty)? {
                    if let Some(item) = self.special(b, e, &first, "__next__", &[])? {
                        return Ok(item);
                    }
                }
                let (elem, back) = match self.kind(b, e, first.ty)? {
                    K::Gen(x, _, r) => (x, r),
                    K::Var => return Ok(self.later(b, e)),
                    _ => return Err(self.err(m, e, "TypeError", "next() needs a generator")),
                };
                let fallback = match args.get(1) {
                    Some(v) => Some(self.coerce(b, e, v.clone(), elem)?.c),
                    None => None,
                };
                let raw = self.unslot(&format!("py_gen_value({})", first.c), elem);
                let item = self.value(b, elem, fallback.clone().unwrap_or_else(|| "0".into()));
                b.line(format!("if (py_next({}, {place})) {} = {raw};", first.c, item.c));
                if fallback.is_none() {
                    b.line("else {".into());
                    self.stop(b, e, &first.c, back)?;
                    b.line("}".into());
                }
                Ok(item)
            }
            "pow" => self.binop(b, e, ast::Operator::Pow, first, args[1].clone()),
            "hex" | "bin" | "oct" => {
                let v = self.coerce(b, e, first, INT)?;
                let base = match name {
                    "hex" => 16,
                    "oct" => 8,
                    _ => 2,
                };
                Ok(self.value(b, STR, format!("py_radix({}, {base}, 1, {place})", v.c)))
            }
            "repr" | "type" => {
                let d = self.desc(first.ty);
                let slot = self.slot(&first);
                let code = if name == "repr" { format!("py_show({slot}, &{d}, {place})") } else { format!("py_type({slot}, &{d}, 1, {place})") };
                Ok(self.value(b, STR, code))
            }
            "int" if args.len() == 2 => {
                self.unify(m, e, STR, first.ty)?;
                let base = self.coerce(b, e, args[1].clone(), INT)?;
                Ok(self.value(b, INT, format!("py_int_base({}, {}, {place})", first.c, base.c)))
            }
            "any" | "all" => {
                let all = name == "all";
                let found = self.value(b, BOOL, if all { "1" } else { "0" }.to_string());
                let i = b.temp();
                let item = self.over(b, &c.args[0], first, &i)?;
                let truth = self.truth(&item);
                let stop = if all { format!("!{truth}") } else { truth };
                b.line(format!("if ({stop}) {{ {} = {}; break; }}", found.c, !all as u8));
                b.line("}".to_string());
                Ok(found)
            }
            "reversed" => {
                let list = self.collect(b, &c.args[0], first)?;
                match self.kind(b, e, list.ty)? {
                    K::List(_) => Ok(self.value(b, list.ty, format!("py_list_step({}, 0, 0, -1, 0, {place})", list.c))),
                    K::Var => Ok(self.later(b, e)),
                    _ => Err(self.err(m, e, "TypeError", "reversed() needs something to loop over")),
                }
            }
            "input" => {
                self.uses.insert("input");
                let prompt = if args.is_empty() { self.string(b, e, "")? } else { first };
                self.unify(m, e, STR, prompt.ty)?;
                Ok(self.value(b, STR, format!("py_input({}, {place})", prompt.c)))
            }
            "run" => {
                self.unify(m, e, STR, first.ty)?;
                b.line(format!("py_run({}, {place});", first.c));
                Ok(val("0", NONE))
            }
            "open" => {
                let mode = match args.get(1) {
                    Some(v) => v.clone(),
                    None => self.string(b, e, "r")?,
                };
                self.unify(m, e, STR, first.ty)?;
                self.unify(m, e, STR, mode.ty)?;
                Ok(self.value(b, FILE, format!("py_open({}, {}, {place})", first.c, mode.c)))
            }
            "str" => self.to_str(b, e, first),
            "bool" => {
                let t = self.truth(&first);
                Ok(self.value(b, BOOL, t))
            }
            "len" => Ok(match self.kind(b, e, first.ty)? {
                K::Str | K::List(_) | K::Set(_) | K::Tuple(_) => self.value(b, INT, format!("({})->len", first.c)),
                K::Dict(..) | K::View(..) => self.value(b, INT, format!("({})->keys.len", first.c)),
                K::Class(k) if self.has_method(k, &["__len__"]) => self.value(b, INT, format!("py_len({}, {place})", first.c)),
                K::Var => val("0", INT),
                _ => return Err(self.err(m, e, "TypeError", format!("{} has no len()", self.t.name(first.ty)))),
            }),
            "int" => Ok(match self.kind(b, e, first.ty)? {
                K::Str => self.value(b, INT, format!("py_int_str({}, {place})", first.c)),
                K::Float => self.value(b, INT, format!("py_int_float({}, {place})", first.c)),
                K::Int | K::Bool => self.value(b, INT, first.c),
                K::Var => val("0", INT),
                _ => return Err(self.err(m, e, "TypeError", format!("int() cannot convert {}", self.t.name(first.ty)))),
            }),
            "float" => Ok(match self.kind(b, e, first.ty)? {
                K::Str => self.value(b, FLOAT, format!("py_float_str({}, {place})", first.c)),
                K::Int | K::Bool | K::Float => self.value(b, FLOAT, format!("(double)({})", first.c)),
                K::Var => val("0", FLOAT),
                _ => return Err(self.err(m, e, "TypeError", format!("float() cannot convert {}", self.t.name(first.ty)))),
            }),
            "round" => {
                let value = match self.kind(b, e, first.ty)? {
                    K::Var => val("0", FLOAT),
                    _ => self.coerce(b, e, first, FLOAT)?,
                };
                Ok(match args.get(1) {
                    None => self.value(b, INT, format!("py_round({}, {place})", value.c)),
                    Some(n) => {
                        self.unify(m, e, INT, n.ty)?;
                        self.value(b, FLOAT, format!("py_float_str(py_fixed({}, {}, {place}), {place})", value.c, n.c))
                    }
                })
            }
            "abs" => Ok(match self.kind(b, e, first.ty)? {
                K::Float => self.value(b, FLOAT, format!("__builtin_fabs({})", first.c)),
                K::Int | K::Bool => {
                    let v = first.c;
                    self.value(b, INT, format!("{v} < 0 ? py_sub(0, {v}, {place}) : {v}"))
                }
                K::Var => self.later(b, e),
                _ => return Err(self.err(m, e, "TypeError", "abs() needs a number")),
            }),
            "sum" | "min" | "max" if args.len() == 1 => {
                // Over a dict these look at its keys, over a string at its characters.
                let first = match self.kind(b, e, first.ty)? {
                    K::Dict(..) | K::View(..) | K::Str | K::Gen(..) | K::Class(_) => self.collect(b, &c.args[0], first)?,
                    _ => first,
                };
                let x = match self.kind(b, e, first.ty)? {
                    K::List(x) | K::Set(x) => x,
                    K::Tuple(t) => self.same_items(b, e, t)?,
                    K::Var => return Ok(self.later(b, e)),
                    _ => return Err(self.err(m, e, "TypeError", format!("{name}() of one value needs a list"))),
                };
                if name == "sum" {
                    return Ok(match self.kind(b, e, x)? {
                        K::Float => self.value(b, FLOAT, format!("py_fsum({})", first.c)),
                        K::Var => self.later(b, e),
                        _ => {
                            self.unify(m, e, INT, x)?;
                            self.value(b, INT, format!("py_sum({}, {place})", first.c))
                        }
                    });
                }
                let want = if name == "min" { -1 } else { 1 };
                if let Some(f) = by {
                    let (keys, kd) = self.keys_of(b, e, &first, x, &f)?;
                    let raw = self.unslot(&format!("py_extreme_by({}, {keys}, &{kd}, {want}, {place})", first.c), x);
                    return Ok(self.value(b, x, raw));
                }
                let d = self.desc(x);
                let raw = self.unslot(&format!("py_extreme({}, &{d}, {want}, {place})", first.c), x);
                Ok(self.value(b, x, raw))
            }
            "min" | "max" => {
                let op = if name == "min" { "<" } else { ">" };
                let float = args.iter().any(|a| self.t.kind(a.ty) == K::Float);
                let ty = if float { FLOAT } else { first.ty };
                let start = self.coerce(b, e, first, ty)?;
                let mut acc = self.value(b, ty, start.c);
                for a in &args[1..] {
                    let a = self.coerce(b, e, a.clone(), ty)?;
                    let test = if self.t.kind(ty) == K::Str { format!("py_str_cmp({}, {}) {op} 0", a.c, acc.c) } else { format!("{} {op} {}", a.c, acc.c) };
                    acc = self.value(b, ty, format!("{test} ? {} : {}", a.c, acc.c));
                }
                Ok(acc)
            }
            "ord" => {
                self.unify(m, e, STR, first.ty)?;
                Ok(self.value(b, INT, format!("py_ord({}, {place})", first.c)))
            }
            "chr" => {
                self.unify(m, e, INT, first.ty)?;
                Ok(self.value(b, STR, format!("py_chr({}, {place})", first.c)))
            }
            _ => unreachable!(),
        }
    }

    /// A tuple of values already worked out.
    fn pair(&mut self, b: &mut Body, e: &Expr, values: Vec<Val>) -> Val {
        let place = self.place(b.m, e);
        let key = self.scoped(b, e, "pair");
        let types = values.iter().map(|v| v.ty).collect();
        let ty = self.t.tuple(key, types);
        let tuple = self.value(b, ty, format!("py_list({place})"));
        for v in values {
            let slot = self.slot(&v);
            b.line(format!("py_append({}, {slot}, {place});", tuple.c));
        }
        tuple
    }

    /// Raises StopIteration for the finished generator `gen`, which says what it
    /// returned the first time.
    pub(super) fn stop(&mut self, b: &mut Body, e: &Expr, gen: &str, back: Ty) -> Result<()> {
        let place = self.place(b.m, e);
        if !matches!(self.t.kind(back), K::Var | K::None) {
            b.line(format!("if (py_gen_returned({gen})) {{"));
            let raw = self.unslot(&format!("py_gen_result({gen})"), back);
            let value = self.value(b, back, raw);
            let text = self.to_str(b, e, value)?;
            b.line(format!("py_raise(\"StopIteration\", {}, {place});", text.c));
            b.line("}".into());
        }
        b.line(format!("py_fail(\"StopIteration\", \"\", {place});"));
        Ok(())
    }
}
