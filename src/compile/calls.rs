//! Calling functions, methods, classes and lambdas.

use super::*;
use rustpython_parser::text_size::TextRange;

/// A place in the source, for errors about a value computed earlier.
#[derive(Clone, Copy)]
pub(super) struct At(TextRange);

impl Ranged for At {
    fn range(&self) -> TextRange {
        self.0
    }
}

/// What a call gives: values by position, then a list of however many more, and
/// values by name (a dict after `**` has none).
pub(super) struct Given {
    pos: Vec<(Val, At)>,
    tail: Option<Val>,
    named: Vec<(Option<String>, Val, At)>,
}

/// What the called function takes.
struct Takes {
    who: String,
    /// Empty when they are not known.
    names: Vec<String>,
    types: Vec<Ty>,
    defaults: Vec<Option<String>>,
    /// The types of the `*args` list and the `**kwargs` dict.
    star: Option<Ty>,
    kw: Option<Ty>,
}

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

    /// The C arguments for a call, in parameter order.
    pub(super) fn arguments(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, shown: &str, skip: usize) -> Result<Vec<String>> {
        let f = self.funcs[cname].clone();
        let end = f.params.len() - f.star as usize - f.kw as usize;
        let params = &f.params[skip..end];
        let first_default = params.len().saturating_sub(f.defaults.len());
        let takes = Takes {
            who: format!("{shown}()"),
            names: params.iter().map(|p| p.0.clone()).collect(),
            types: params.iter().map(|p| p.1).collect(),
            defaults: (0..params.len()).map(|i| (i >= first_default).then(|| f.defaults[i + f.defaults.len() - params.len()].0.clone())).collect(),
            star: f.star.then(|| f.params[end].1),
            kw: f.kw.then(|| f.params[f.params.len() - 1].1),
        };
        let given = self.given(b, &c.args, &c.keywords)?;
        self.bind_arguments(b, e, takes, given)
    }

    /// Computes what a call gives, in the order it is written. Items of a tuple
    /// after `*` are known here; from a list on, their number is not.
    pub(super) fn given<'e>(&mut self, b: &mut Body, args: &'e [Expr], keywords: &'e [ast::Keyword]) -> Result<Given> {
        let mut out = Given { pos: Vec::new(), tail: None, named: Vec::new() };
        for node in args {
            let at = At(node.range());
            let Expr::Starred(star) = node else {
                let v = self.raw(b, node)?;
                match &out.tail {
                    None => out.pos.push((v, at)),
                    Some(tail) => {
                        let (to, elem) = (tail.c.clone(), self.item_type(tail.ty));
                        self.push(b, &at, &at, &to, v, elem, false)?;
                    }
                }
                continue;
            };
            let v = self.expr(b, &star.value)?;
            if let (K::Tuple(t), None) = (self.kind(b, node, v.ty)?, &out.tail) {
                for (n, ty) in self.t.tuples[t].clone().into_iter().enumerate() {
                    let raw = self.unslot(&format!("({})->items[{n}]", v.c), ty);
                    out.pos.push((self.value(b, ty, raw), at));
                }
                continue;
            }
            let (to, elem) = match &out.tail {
                Some(tail) => (tail.c.clone(), self.item_type(tail.ty)),
                None => {
                    let key = self.scoped(b, node, "tail");
                    let (list, elem) = self.new_list(b, node, key, false);
                    out.tail = Some(list.clone());
                    (list.c, elem)
                }
            };
            let i = b.temp();
            let item = self.over(b, &star.value, v, &i)?;
            self.push(b, node, node, &to, item, elem, false)?;
            b.line("}".into());
        }
        for k in keywords {
            let name = k.arg.as_ref().map(|a| a.to_string());
            let v = match name {
                Some(_) => self.raw(b, &k.value)?,
                None => self.expr(b, &k.value)?,
            };
            out.named.push((name, v, At(k.value.range())));
        }
        Ok(out)
    }

    fn item_type(&self, list: Ty) -> Ty {
        let K::List(elem) = self.t.kind(list) else { unreachable!() };
        elem
    }

    /// Matches what a call gives to what the function takes.
    fn bind_arguments(&mut self, b: &mut Body, node: &impl Ranged, takes: Takes, given: Given) -> Result<Vec<String>> {
        let (m, n) = (b.m, takes.types.len());
        let place = self.place(m, node);
        let who = takes.who;
        let count = given.pos.len();
        if count > n && takes.star.is_none() {
            return Err(self.err(m, node, "TypeError", format!("{who} takes {n} arguments but {count} were given")));
        }
        let star = match takes.star {
            Some(ty) => Some((self.value(b, ty, format!("py_list({place})")).c, self.item_type(ty))),
            None => None,
        };
        let mut set: Vec<Option<String>> = vec![None; n];
        for (i, (v, at)) in given.pos.into_iter().enumerate() {
            if i < n {
                set[i] = Some(self.coerce(b, &at, v, takes.types[i])?.c);
            } else if let Some((list, elem)) = &star {
                self.push(b, &at, &at, list, v, *elem, false)?;
            }
        }
        let kw = match takes.kw {
            Some(ty) => {
                let K::Dict(_, value) = self.t.kind(ty) else { unreachable!() };
                Some((self.value(b, ty, format!("py_dict({place})")).c, ty, value))
            }
            None => None,
        };
        let key_desc = self.desc(STR);
        let mut spread = Vec::new();
        for (name, v, at) in given.named {
            let Some(name) = name else {
                spread.push((v, at));
                continue;
            };
            match (takes.names.iter().position(|p| *p == name), &kw) {
                (Some(i), _) if set[i].is_some() => return Err(self.err(m, node, "TypeError", format!("{who} got `{name}` twice"))),
                (Some(i), _) => set[i] = Some(self.coerce(b, &at, v, takes.types[i])?.c),
                (None, Some((dict, _, value))) => {
                    let (dict, value) = (dict.clone(), *value);
                    let v = self.coerce(b, &at, v, value)?;
                    let key = self.string(b, &at, &name)?;
                    let (key, slot) = (self.slot(&key), self.slot(&v));
                    b.line(format!("py_dict_set({dict}, {key}, {slot}, &{key_desc}, {place});"));
                }
                (None, None) => return Err(self.err(m, node, "TypeError", format!("{who} has no parameter `{name}`"))),
            }
        }

        // What a list or `**` gives is only known when the program runs.
        let dynamic = given.tail.is_some() || !spread.is_empty();
        let mut open = Vec::new();
        if dynamic {
            for i in 0..n {
                if set[i].is_none() {
                    let (tmp, have) = (b.temp(), b.temp());
                    b.line(format!("{} {tmp} = 0; _Bool {have} = 0;", self.t.c(takes.types[i])));
                    open.push((i, tmp, have));
                }
            }
        }
        if let Some(tail) = &given.tail {
            let elem = self.item_type(tail.ty);
            let mut used = 0;
            for (i, tmp, have) in &open {
                // Only the positions straight after the ones given can be filled.
                if *i != count.min(n) + used {
                    break;
                }
                b.line(format!("if (({})->len > {used}) {{", tail.c));
                let raw = self.unslot(&format!("({})->items[{used}]", tail.c), elem);
                let item = self.value(b, elem, raw);
                let item = self.coerce(b, node, item, takes.types[*i])?;
                b.line(format!("{tmp} = {}; {have} = 1; }}", item.c));
                used += 1;
            }
            match &star {
                Some((list, want)) => {
                    let (list, want, i) = (list.clone(), *want, b.temp());
                    b.line(format!("for (i64 {i} = {used}; {i} < ({})->len; {i}++) {{", tail.c));
                    let raw = self.unslot(&format!("({})->items[{i}]", tail.c), elem);
                    let item = self.value(b, elem, raw);
                    self.push(b, node, node, &list, item, want, false)?;
                    b.line("}".into());
                }
                None => b.line(format!("if (({})->len > {used}) py_fail(\"TypeError\", \"too many arguments for {who}\", {place});", tail.c)),
            }
        }
        for (dict, at) in spread {
            let K::Dict(k, value) = self.kind(b, &at, dict.ty)? else {
                if !self.strict {
                    continue;
                }
                return Err(self.err(m, &at, "TypeError", "`**` needs a dict"));
            };
            self.unify(m, &at, STR, k)?;
            let wrong = format!("py_fail(\"TypeError\", \"{who} got an argument it does not take\", {place});");
            // Entries that name no parameter go to `**kwargs`.
            let rest = kw.as_ref().map(|(dict, ty, _)| (dict.clone(), *ty));
            if let Some((into, ty)) = &rest {
                self.unify(m, &at, *ty, dict.ty)?;
                let i = b.temp();
                b.line(format!("for (i64 {i} = 0; {i} < ({0})->keys.len; {i}++) py_dict_set({into}, ({0})->keys.items[{i}], ({0})->vals.items[{i}], &{key_desc}, {place});", dict.c));
            }
            // No keyword was ever passed this way, so the dict is always empty.
            if self.t.kind(value) == K::Var && rest.is_none() {
                b.line(format!("if (({})->keys.len) {wrong}", dict.c));
                continue;
            }
            if self.t.kind(value) == K::Var {
                continue;
            }
            let used = self.value(b, INT, "0".into()).c;
            if let Some((into, _)) = &rest {
                // A parameter given already must not be given again.
                for (i, name) in takes.names.iter().enumerate() {
                    let key = self.string(b, &at, name)?;
                    let key = self.slot(&key);
                    if open.iter().all(|o| o.0 != i) {
                        b.line(format!("if (py_dict_has({}, {key}, &{key_desc})) py_fail(\"TypeError\", \"{who} got `{name}` twice\", {place});", dict.c));
                    } else {
                        b.line(format!("if (py_dict_has({into}, {key}, &{key_desc})) py_dict_pop({into}, {key}, &{key_desc}, {place});"));
                    }
                }
            }
            for (i, tmp, have) in &open {
                let Some(name) = takes.names.get(*i) else { continue };
                let key = self.string(b, &at, name)?;
                let key = self.slot(&key);
                b.line(format!("if (py_dict_has({}, {key}, &{key_desc})) {{", dict.c));
                b.line(format!("if ({have}) py_fail(\"TypeError\", \"{who} got `{name}` twice\", {place});"));
                let raw = self.unslot(&format!("py_dict_get_or({}, {key}, 0, &{key_desc})", dict.c), value);
                let item = self.value(b, value, raw);
                let item = self.coerce(b, &at, item, takes.types[*i])?;
                b.line(format!("{tmp} = {}; {have} = 1; {used}++; }}", item.c));
            }
            if rest.is_none() {
                b.line(format!("if ({used} != ({})->keys.len) {wrong}", dict.c));
            }
        }
        for (i, tmp, have) in open {
            match &takes.defaults[i] {
                Some(d) => b.line(format!("if (!{have}) {tmp} = {d};")),
                None => b.line(format!("if (!{have}) py_fail(\"TypeError\", \"{who} is missing an argument\", {place});")),
            }
            set[i] = Some(tmp);
        }

        let mut list = Vec::new();
        for (i, v) in set.into_iter().enumerate() {
            list.push(match v.or_else(|| takes.defaults[i].clone()) {
                Some(v) => v,
                None => {
                    let which = takes.names.get(i).map_or(String::new(), |name| format!(" `{name}`"));
                    return Err(self.err(m, node, "TypeError", format!("{who} is missing the argument{which}")));
                }
            });
        }
        list.extend(star.map(|s| s.0));
        list.extend(kw.map(|k| k.0));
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

    /// Calls a special method such as `__add__` on an object, if its class has it.
    pub(super) fn special(&mut self, b: &mut Body, node: &impl Ranged, obj: &Val, name: &str, args: &[Val]) -> Result<Option<Val>> {
        let K::Class(class) = self.t.kind(obj.ty) else { return Ok(None) };
        let Some(base) = self.find_method(class, name) else { return Ok(None) };
        let place = self.place(b.m, node);
        b.line(format!("(void)py_obj({}, \"'NoneType' object has no method '{name}'\", {place});", obj.c));
        let mut others: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for k in 0..self.classes.len() {
            if self.t.is_sub(k, class) {
                if let Some(used) = self.find_method(k, name).filter(|m| *m != base) {
                    others.entry(used).or_default().push(k);
                }
            }
        }
        let ret = self.funcs[&base].ret;
        let result = b.temp();
        b.line(format!("{} {result};", self.t.c(ret)));
        let mut impls: Vec<(String, Vec<usize>)> = others.into_iter().collect();
        impls.push((base, Vec::new()));
        for (cname, classes) in impls {
            let mut tests = Vec::new();
            for k in classes {
                let ty = self.class_type(k);
                let d = self.desc(ty);
                tests.push(format!("({})->desc == &{d}", obj.c));
            }
            b.line(if tests.is_empty() { "{".into() } else { format!("if ({}) {{", tests.join(" || ")) });
            let f = self.funcs[&cname].clone();
            if f.params.len() != args.len() + 1 {
                return Err(self.err(b.m, node, "TypeError", format!("`{name}` must take {} argument(s) after self", args.len())));
            }
            let mut all = vec![format!("(struct C{} *){}", self.method_class[&cname], obj.c)];
            for (a, p) in args.iter().zip(&f.params[1..]) {
                all.push(self.coerce(b, node, a.clone(), p.1)?.c);
            }
            b.line(format!("{result} = {cname}({});", all.join(", ")));
            b.line(if tests.is_empty() { "}".into() } else { "} else".into() });
        }
        Ok(Some(val(result, ret)))
    }

    /// Whether the class, or one derived from it, has one of these methods.
    pub(super) fn has_method(&self, class: usize, names: &[&str]) -> bool {
        (0..self.classes.len()).any(|k| self.t.is_sub(k, class) && names.iter().any(|n| self.find_method(k, n).is_some()))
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
        b.line(format!("{result} = (__typeof__({result})){cname}({});", all.join(", ")));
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
            let plain = f.params.len() - f.star as usize - f.kw as usize;
            self.t.name_params(id, f.params[..plain].iter().map(|p| p.0.clone()).collect());
            if f.star || f.kw {
                self.t.rest.insert(id, (f.star, f.kw));
            }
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
        if let K::Func(id) = self.t.kind(ty) {
            self.t.name_params(id, params.clone());
        }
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
        let at = At(node.range());
        let given = Given { pos: args.into_iter().map(|v| (v, at)).collect(), tail: None, named: Vec::new() };
        self.apply_given(b, node, f, given)
    }

    /// Calls a function value with what a call gives it.
    pub(super) fn apply_given(&mut self, b: &mut Body, node: &impl Ranged, f: &Val, given: Given) -> Result<Val> {
        let m = b.m;
        let plain = given.tail.is_none() && given.named.is_empty();
        let id = match self.kind(b, node, f.ty)? {
            K::Func(id) => id,
            K::Var => {
                // Only a call by position says what a function has to be.
                if !plain {
                    if !self.strict {
                        return Ok(self.later(b, node));
                    }
                    return Err(self.err(m, node, "TypeError", "what this calls is not known"));
                }
                let key = self.scoped(b, node, "apply");
                let types: Vec<Ty> = (0..given.pos.len()).map(|i| self.t.var(format!("{key}{i}"))).collect();
                let ret = self.t.var(format!("{key}r"));
                let ty = self.t.func(key, types, ret);
                if let K::Func(id) = self.t.kind(ty) {
                    self.t.guesses.insert(id);
                }
                self.unify(m, node, f.ty, ty)?;
                let K::Func(id) = self.t.kind(f.ty) else { unreachable!() };
                id
            }
            _ => return Err(self.err(m, node, "TypeError", format!("{} cannot be called", self.t.name(f.ty)))),
        };
        let id = self.t.real(id);
        let (types, ret) = self.t.funcs[id].clone();
        let optional = self.t.optional[id];
        let (star, kw) = self.t.rest.get(&id).copied().unwrap_or((false, false));
        let fixed = types.len() - star as usize - kw as usize;
        let cap = |me: &Self, i: usize| me.unslot(&format!("({})->cap[{}]", f.c, fixed - 1 - i), types[i]);
        let takes = Takes {
            who: "this function".into(),
            names: self.t.names.get(&id).cloned().flatten().unwrap_or_default(),
            types: types[..fixed].to_vec(),
            defaults: (0..fixed).map(|i| (i + optional >= fixed).then(|| cap(self, i))).collect(),
            star: star.then(|| types[fixed]),
            kw: kw.then(|| types[types.len() - 1]),
        };
        let bound = match self.bind_arguments(b, node, takes, given) {
            // What the function is may not be known yet.
            Err(_) if !self.strict => return Ok(self.later(b, node)),
            bound => bound?,
        };
        let mut sig = vec!["Closure *".to_string()];
        sig.extend(types.iter().map(|t| self.t.c(*t)));
        let mut list = vec![f.c.clone()];
        list.extend(bound);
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
