//! Type-checks the Python subset and turns each module into C.

use crate::error::{line_of, Error, Result};
use crate::project::{Module, Project};
use crate::types::*;
use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const BUILTIN_ERRORS: &[(&str, &str)] = &[
    ("Exception", ""),
    ("ArithmeticError", "Exception"),
    ("ZeroDivisionError", "ArithmeticError"),
    ("OverflowError", "ArithmeticError"),
    ("LookupError", "Exception"),
    ("IndexError", "LookupError"),
    ("KeyError", "LookupError"),
    ("ValueError", "Exception"),
    ("TypeError", "Exception"),
    ("NameError", "Exception"),
    ("AttributeError", "Exception"),
    ("MemoryError", "Exception"),
    ("RuntimeError", "Exception"),
    ("RecursionError", "RuntimeError"),
    ("OSError", "Exception"),
    ("FileNotFoundError", "OSError"),
    ("FileExistsError", "OSError"),
    ("IsADirectoryError", "OSError"),
    ("ConnectionError", "OSError"),
    ("TimeoutError", "OSError"),
    ("HTTPError", "OSError"),
];

#[derive(Clone)]
struct Func {
    params: Vec<(String, Ty)>,
    ret: Ty,
    /// For the last parameters, the hidden global holding each default value.
    defaults: Vec<(String, Ty)>,
}

struct Class {
    module: usize,
    name: String,
    /// Its own fields, in the order they were first seen.
    fields: Vec<(String, Ty)>,
    base: Option<usize>,
    /// Methods defined in this class itself: name to C name.
    methods: BTreeMap<String, String>,
}

/// What a top-level name in a module refers to.
#[derive(Clone)]
enum Sym {
    Func(String),
    Class(usize),
    Global(usize, String),
    Module(String),
}

pub struct Output {
    pub header: String,
    /// One C file per Python module, in the order of `Project::modules`.
    pub modules: Vec<String>,
    /// Type descriptions used for printing and comparing.
    pub types: String,
    pub uses: BTreeSet<&'static str>,
}

struct Compiler<'a> {
    p: &'a Project,
    t: Types,
    /// Keyed by C name: f0_name, or f0_Class_method.
    funcs: BTreeMap<String, Func>,
    classes: Vec<Class>,
    globals: BTreeMap<(usize, String), Ty>,
    /// Exception classes, child name to parent name.
    errors: BTreeMap<String, String>,
    names: Vec<HashMap<String, Sym>>,
    strict: bool,
    uses: BTreeSet<&'static str>,
    strings: Vec<String>,
    descs: BTreeMap<String, String>,
    thunks: Vec<String>,
    /// Default values: hidden global name to type.
    defaults: BTreeMap<String, Ty>,
    /// The class each method belongs to, by C name.
    method_class: HashMap<String, usize>,
}

struct Try {
    handler: bool,
    finally: Vec<Stmt>,
    /// Files a `with` block has to close on the way out.
    close: Vec<String>,
    loops: usize,
}

/// State while emitting one function body (or a module's top level).
struct Body {
    m: usize,
    /// C name of the function; None at module level.
    func: Option<String>,
    out: String,
    local_names: HashSet<String>,
    locals: BTreeMap<String, Ty>,
    params: HashSet<String>,
    comps: Vec<(String, Val)>,
    tries: Vec<Try>,
    has_try: bool,
    handling: Vec<String>,
    tmp: usize,
    loops: usize,
}

#[derive(Clone)]
struct Val {
    c: String,
    ty: Ty,
}

fn val(c: impl Into<String>, ty: Ty) -> Val {
    Val { c: c.into(), ty }
}

pub fn c_string(s: &str) -> String {
    let mut o = String::from("\"");
    for b in s.bytes() {
        match b {
            b'"' => o.push_str("\\\""),
            b'\\' => o.push_str("\\\\"),
            b'?' => o.push_str("\\?"),
            32..=126 => o.push(b as char),
            _ => o.push_str(&format!("\\{b:03o}")),
        }
    }
    o.push('"');
    o
}

fn literal_str(e: &Expr) -> Option<&str> {
    match e {
        Expr::Constant(c) => match &c.value {
            ast::Constant::Str(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

fn dotted(e: &Expr) -> Option<String> {
    match e {
        Expr::Name(n) => Some(n.id.to_string()),
        Expr::Attribute(a) => Some(format!("{}.{}", dotted(&a.value)?, a.attr)),
        _ => None,
    }
}

/// C name of a method. The class name's length keeps every pair distinct.
fn method(m: usize, class: &str, name: &str) -> String {
    format!("m{m}_{}{class}_{name}", class.len())
}

fn is_none(e: &Expr) -> bool {
    matches!(e, Expr::Constant(c) if c.value == ast::Constant::None)
}

fn names_in(e: &Expr, out: &mut BTreeSet<String>) {
    let mut go = |x: &Expr| names_in(x, out);
    match e {
        Expr::Name(n) => {
            out.insert(n.id.to_string());
        }
        Expr::BinOp(o) => {
            go(&o.left);
            go(&o.right);
        }
        Expr::UnaryOp(o) => go(&o.operand),
        Expr::BoolOp(o) => o.values.iter().for_each(go),
        Expr::Compare(c) => {
            go(&c.left);
            c.comparators.iter().for_each(go);
        }
        Expr::IfExp(i) => {
            go(&i.test);
            go(&i.body);
            go(&i.orelse);
        }
        Expr::Call(c) => {
            go(&c.func);
            c.args.iter().for_each(&mut go);
            c.keywords.iter().for_each(|k| go(&k.value));
        }
        Expr::Attribute(a) => go(&a.value),
        Expr::Subscript(s) => {
            go(&s.value);
            go(&s.slice);
        }
        Expr::Slice(s) => [&s.lower, &s.upper, &s.step].into_iter().flatten().for_each(|x| go(x)),
        Expr::Tuple(t) => t.elts.iter().for_each(go),
        Expr::List(t) => t.elts.iter().for_each(go),
        Expr::Set(t) => t.elts.iter().for_each(go),
        Expr::Dict(d) => d.keys.iter().flatten().chain(&d.values).for_each(go),
        Expr::JoinedStr(j) => j.values.iter().for_each(go),
        Expr::FormattedValue(f) => go(&f.value),
        Expr::Lambda(l) => go(&l.body),
        Expr::SetComp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(go);
        }
        Expr::DictComp(l) => {
            go(&l.key);
            go(&l.value);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(go);
        }
        Expr::GeneratorExp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(go);
        }
        Expr::ListComp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(go);
        }
        _ => {}
    }
}

fn offset(node: &impl Ranged) -> usize {
    u32::from(node.range().start()) as usize
}

/// Calls `f` on every statement, including nested blocks (but not nested functions).
fn walk(body: &[Stmt], f: &mut dyn FnMut(&Stmt)) {
    for s in body {
        f(s);
        match s {
            Stmt::If(i) => {
                walk(&i.body, f);
                walk(&i.orelse, f);
            }
            Stmt::While(w) => walk(&w.body, f),
            Stmt::For(x) => walk(&x.body, f),
            Stmt::With(w) => walk(&w.body, f),
            Stmt::Try(t) => {
                walk(&t.body, f);
                for h in &t.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = h;
                    walk(&h.body, f);
                }
                walk(&t.orelse, f);
                walk(&t.finalbody, f);
            }
            _ => {}
        }
    }
}

fn target_names(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Name(n) => {
            out.insert(n.id.to_string());
        }
        Expr::Tuple(t) => t.elts.iter().for_each(|e| target_names(e, out)),
        _ => {}
    }
}

/// Names that are local to a function, by Python's rules.
fn local_names(body: &[Stmt]) -> HashSet<String> {
    let mut locals = HashSet::new();
    let mut global = HashSet::new();
    walk(body, &mut |s| match s {
        Stmt::Assign(a) => a.targets.iter().for_each(|t| target_names(t, &mut locals)),
        Stmt::AnnAssign(a) => target_names(&a.target, &mut locals),
        Stmt::AugAssign(a) => target_names(&a.target, &mut locals),
        Stmt::For(f) => target_names(&f.target, &mut locals),
        Stmt::With(w) => w.items.iter().filter_map(|i| i.optional_vars.as_ref()).for_each(|t| target_names(t, &mut locals)),
        Stmt::Try(t) => {
            for h in &t.handlers {
                let ast::ExceptHandler::ExceptHandler(h) = h;
                if let Some(n) = &h.name {
                    locals.insert(n.to_string());
                }
            }
        }
        Stmt::Global(g) => global.extend(g.names.iter().map(|n| n.to_string())),
        _ => {}
    });
    locals.retain(|n| !global.contains(n));
    locals
}

impl<'a> Compiler<'a> {
    fn m(&self, i: usize) -> &'a Module {
        &self.p.modules[i]
    }

    fn module_index(&self, name: &str) -> Option<usize> {
        self.p.modules.iter().position(|m| m.name == name)
    }

    fn err(&self, m: usize, node: &impl Ranged, kind: &'static str, msg: impl Into<String>) -> Box<Error> {
        self.m(m).err(node, kind, msg)
    }

    fn place(&self, m: usize, node: &impl Ranged) -> String {
        let module = self.m(m);
        format!("{}, {}", c_string(&module.file), line_of(&module.src, offset(node)))
    }

    fn key(&self, m: usize, node: &impl Ranged, tag: &str) -> String {
        format!("{m}:{}:{}:{tag}", offset(node), u32::from(node.range().end()))
    }

    // ----- declarations -----

    fn annotation(&mut self, m: usize, e: &Expr) -> Result<Ty> {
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
                    if inner.is_some() && !matches!(self.t.kind(ty), K::Class(_)) {
                        return Err(self.err(m, e, "TypeError", "only objects of your classes can also be None"));
                    }
                    Ok(ty)
                }
                _ => Err(self.err(m, e, "TypeError", bad())),
            },
            Expr::Name(_) | Expr::Attribute(_) => {
                dotted(e).and_then(|n| self.named_type(m, &n)).ok_or_else(|| self.err(m, e, "TypeError", bad()))
            }
            Expr::BinOp(o) if o.op == ast::Operator::BitOr && (is_none(&o.left) || is_none(&o.right)) => {
                let inner = if is_none(&o.left) { &o.right } else { &o.left };
                self.object_hint(m, inner)
            }
            Expr::Subscript(s) => match dotted(&s.value).as_deref() {
                Some("Optional" | "typing.Optional") => self.object_hint(m, &s.slice),
                Some("list") => {
                    let elem = self.annotation(m, &s.slice)?;
                    let key = self.key(m, e, "hint");
                    Ok(self.t.keyed(key, K::List(elem)))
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

    /// The class in a hint that also allows None.
    fn object_hint(&mut self, m: usize, e: &Expr) -> Result<Ty> {
        let ty = self.annotation(m, e)?;
        match self.t.kind(ty) {
            K::Class(_) => Ok(ty),
            _ => Err(self.err(m, e, "TypeError", "only objects of your classes can also be None")),
        }
    }

    fn named_type(&mut self, m: usize, name: &str) -> Option<Ty> {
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

    fn class_type(&mut self, c: usize) -> Ty {
        self.t.keyed(format!("class{c}"), K::Class(c))
    }

    fn signature(&mut self, m: usize, cname: &str, f: &ast::StmtFunctionDef, class: Option<usize>) -> Result<()> {
        if !f.decorator_list.is_empty() {
            return Err(self.err(m, f, "SyntaxError", "decorators are not supported yet"));
        }
        let a = &f.args;
        if !a.posonlyargs.is_empty() || !a.kwonlyargs.is_empty() || a.vararg.is_some() || a.kwarg.is_some() {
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
        if class.is_some() && params.is_empty() {
            return Err(self.err(m, f, "TypeError", "a method needs a `self` parameter"));
        }
        let ret = match &f.returns {
            Some(r) => self.annotation(m, r)?,
            None => self.t.var(format!("{cname}.return")),
        };
        if self.funcs.insert(cname.to_string(), Func { params, ret, defaults }).is_some() {
            return Err(self.err(m, f, "SyntaxError", format!("`{}` is defined twice", f.name)));
        }
        Ok(())
    }

    fn declare(&mut self) -> Result<()> {
        for (name, parent) in BUILTIN_ERRORS {
            self.errors.insert(name.to_string(), parent.to_string());
        }
        // Classes and functions first, so hints and imports can refer to them.
        for (m, module) in self.p.modules.iter().enumerate() {
            let mut table = HashMap::new();
            for stmt in &module.body {
                match stmt {
                    Stmt::FunctionDef(f) => {
                        table.insert(f.name.to_string(), Sym::Func(format!("f{m}_{}", f.name)));
                    }
                    Stmt::ClassDef(c) => {
                        if !c.decorator_list.is_empty() || !c.keywords.is_empty() || c.bases.len() > 1 {
                            return Err(module.err(stmt, "SyntaxError", "this kind of class is not supported yet"));
                        }
                        let name = c.name.to_string();
                        match c.bases.first().map(|b| dotted(b).unwrap_or_default()) {
                            Some(base) if self.errors.contains_key(&base) => {
                                let empty = c.body.iter().all(|s| matches!(s, Stmt::Pass(_)) || matches!(s, Stmt::Expr(e) if literal_str(&e.value).is_some()));
                                if !empty {
                                    return Err(module.err(stmt, "SyntaxError", "an exception class may only contain `pass`"));
                                }
                                self.errors.insert(name, base);
                            }
                            _ => {
                                let id = self.classes.len();
                                self.classes.push(Class { module: m, name: name.clone(), fields: Vec::new(), base: None, methods: BTreeMap::new() });
                                self.t.class_names.push(name.clone());
                                self.t.class_base.push(None);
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
                            Some(s @ (Sym::Func(_) | Sym::Class(_))) => s.clone(),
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
                let base = c.bases.first().map(|b| dotted(b).unwrap_or_default()).filter(|b| b != "object");
                if let Some(base) = base {
                    let K::Class(up) = self.named_type(m, &base).map_or(K::Var, |t| self.t.kind(t)) else {
                        return Err(module.err(stmt, "NameError", format!("`{base}` is not a class")));
                    };
                    if self.t.is_sub(up, id) {
                        return Err(module.err(stmt, "TypeError", "classes cannot inherit from each other"));
                    }
                    self.classes[id].base = Some(up);
                    self.t.class_base[id] = Some(up);
                }
                for s in &c.body {
                    if let Stmt::FunctionDef(f) = s {
                        let cname = method(m, c.name.as_str(), f.name.as_str());
                        self.method_class.insert(cname.clone(), id);
                        self.classes[id].methods.insert(f.name.to_string(), cname);
                    }
                }
            }
        }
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
                                Stmt::Pass(_) => {}
                                Stmt::Expr(e) if literal_str(&e.value).is_some() => {}
                                _ => return Err(module.err(s, "SyntaxError", "a class may contain only methods and `name: type` fields")),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // A method that overrides another must take and give the same types.
        for id in 0..self.classes.len() {
            let Some(base) = self.classes[id].base else { continue };
            for (name, cname) in self.classes[id].methods.clone() {
                let Some(over) = self.find_method(base, &name) else { continue };
                if name == "__init__" {
                    continue;
                }
                let (mine, theirs) = (self.funcs[&cname].clone(), self.funcs[&over].clone());
                let same = mine.params.len() == theirs.params.len()
                    && mine.params.iter().zip(&theirs.params).skip(1).all(|(a, b)| self.t.unify(a.1, b.1))
                    && self.t.unify(mine.ret, theirs.ret);
                if !same {
                    let class = &self.classes[id];
                    return Err(Box::new(Error::plain(&self.p.modules[class.module].file, "TypeError",
                        format!("`{}.{name}` overrides a method and must take and return the same types", class.name))));
                }
            }
        }
        Ok(())
    }

    /// The C name of a method, looked up in a class and then its bases.
    fn find_method(&self, class: usize, name: &str) -> Option<String> {
        let mut at = Some(class);
        while let Some(c) = at {
            if let Some(m) = self.classes[c].methods.get(name) {
                return Some(m.clone());
            }
            at = self.classes[c].base;
        }
        None
    }

    /// The class followed by its bases, outermost first.
    fn lineage(&self, class: usize) -> Vec<usize> {
        let mut line = vec![class];
        while let Some(up) = self.classes[line[0]].base {
            line.insert(0, up);
        }
        line
    }

    /// The closest class both derive from.
    fn common_base(&self, a: usize, b: usize) -> Option<usize> {
        self.lineage(a).into_iter().rev().find(|c| self.t.is_sub(b, *c))
    }

    // ----- one whole pass over the program -----

    fn pass(&mut self) -> Result<Output> {
        self.strings.clear();
        self.descs.clear();
        self.thunks.clear();
        let mut modules = Vec::new();
        for m in 0..self.p.modules.len() {
            let strings_before = self.strings.len();
            let thunks_before = self.thunks.len();
            let module = self.m(m);
            let mut code = String::new();
            let mut top = Body::new(m, None);
            top.has_try = true;
            for stmt in &module.body {
                match stmt {
                    Stmt::FunctionDef(f) => {
                        self.set_defaults(&mut top, &format!("f{m}_{}", f.name), f)?;
                        code.push_str(&self.function(m, format!("f{m}_{}", f.name), f)?);
                    }
                    Stmt::ClassDef(c) => {
                        for s in &c.body {
                            if let Stmt::FunctionDef(f) = s {
                                let cname = method(m, c.name.as_str(), f.name.as_str());
                                self.set_defaults(&mut top, &cname, f)?;
                                code.push_str(&self.function(m, cname, f)?);
                            }
                        }
                    }
                    _ => self.stmt(&mut top, stmt)?,
                }
            }
            code.push_str(&format!(
                "static _Bool done{m};\nvoid init{m}(void) {{\n    if (done{m}) return;\n    done{m} = 1;\n{}}}\n",
                top.out
            ));
            // Where `run()` enters this file's .bin: its top level runs again each time.
            code.push_str(&format!("__attribute__((section(\".entry\"), used)) void _entry{m}(void) {{\n    done{m} = 0;\n    init{m}();\n}}\n"));
            let lits: String = self.strings[strings_before..].join("");
            let thunks: String = self.thunks[thunks_before..].join("");
            modules.push(format!("#include \"gen.h\"\n{lits}{thunks}{code}"));
        }

        let mut header = String::from("#pragma once\n#include \"runtime.h\"\n");
        for c in 0..self.classes.len() {
            header.push_str(&format!("struct C{c};\n"));
        }
        for c in 0..self.classes.len() {
            // Inherited fields come first, so a derived object can stand in for its base.
            header.push_str(&format!("struct C{c} {{ const Desc *desc;"));
            let mut seen = HashSet::new();
            for up in self.lineage(c) {
                for (name, ty) in &self.classes[up].fields {
                    if seen.insert(name.clone()) {
                        header.push_str(&format!(" {} a_{name};", self.t.c(*ty)));
                    }
                }
            }
            header.push_str(" };\n");
        }
        for (name, ty) in &self.defaults {
            header.push_str(&format!("extern {} {name};\n", self.t.c(*ty)));
        }
        for (name, f) in &self.funcs {
            header.push_str(&format!("{} {name}({});\n", self.t.c(f.ret), self.params(f)));
        }
        for ((m, name), ty) in &self.globals {
            header.push_str(&format!("extern {} g{m}_{name};\nextern _Bool s{m}_{name};\n", self.t.c(*ty)));
        }
        for m in 0..self.p.modules.len() {
            header.push_str(&format!("void init{m}(void);\n"));
        }
        let mut types = String::from("#include \"gen.h\"\n");
        // Variables are defined once, in the kernel: every .bin refers to these.
        for (name, ty) in &self.defaults {
            types.push_str(&format!("{} {name};\n", self.t.c(*ty)));
        }
        for ((m, name), ty) in &self.globals {
            types.push_str(&format!("{} g{m}_{name};\n_Bool s{m}_{name};\n", self.t.c(*ty)));
        }
        for (name, body) in &self.descs {
            header.push_str(&format!("extern const Desc {name};\n"));
            types.push_str(body);
        }
        Ok(Output { header, modules, types, uses: self.uses.clone() })
    }

    fn params(&self, f: &Func) -> String {
        if f.params.is_empty() {
            "void".into()
        } else {
            f.params.iter().map(|(n, t)| format!("{} v_{n}", self.t.c(*t))).collect::<Vec<_>>().join(", ")
        }
    }

    /// The runtime description of a type, used to print and compare values.
    fn desc(&mut self, ty: Ty) -> String {
        let (mut a, mut b, mut name, mut to_str, mut items) = (None, None, None, None, Vec::new());
        let (kind, id) = match self.t.kind(ty) {
            K::Float => ("D_FLOAT", "d_FLOAT".to_string()),
            K::Bool => ("D_BOOL", "d_BOOL".into()),
            K::Str => ("D_STR", "d_STR".into()),
            K::None => ("D_NONE", "d_NONE".into()),
            K::Func(_) => ("D_FUNC", "d_FUNC".into()),
            K::List(e) => {
                let e = self.desc(e);
                let id = format!("d_L{e}");
                a = Some(e);
                ("D_LIST", id)
            }
            K::Set(e) => {
                let e = self.desc(e);
                let id = format!("d_S{e}");
                a = Some(e);
                ("D_SET", id)
            }
            K::Dict(k, v) => {
                let (k, v) = (self.desc(k), self.desc(v));
                let id = format!("d_M{k}{v}");
                (a, b) = (Some(k), Some(v));
                ("D_DICT", id)
            }
            K::Tuple(i) => {
                items = self.t.tuples[i].clone().into_iter().map(|t| self.desc(t)).collect();
                ("D_TUPLE", format!("d_T{}_{}", items.len(), items.concat()))
            }
            K::Class(c) => {
                to_str = self.find_method(c, "__str__");
                name = Some(self.classes[c].name.clone());
                ("D_OBJ", format!("d_c{c}"))
            }
            _ => ("D_INT", "d_INT".into()),
        };
        if !self.descs.contains_key(&id) {
            let r = |x: &Option<String>| x.as_ref().map_or("0".into(), |v| format!("&{v}"));
            let cast = to_str.map_or("0".into(), |f| format!("(const Str *(*)(void *)){f}"));
            let name = name.map_or("0".into(), |n| c_string(&n));
            let (list, count) = if items.is_empty() {
                (String::new(), "0, 0".to_string())
            } else {
                let refs: Vec<String> = items.iter().map(|d| format!("&{d}")).collect();
                (format!("static const Desc *const items_{id}[] = {{{}}};\n", refs.join(", ")), format!("items_{id}, {}", items.len()))
            };
            let body = format!("{list}const Desc {id} = {{{kind}, {}, {}, {name}, {cast}, {count}}};\n", r(&a), r(&b));
            self.descs.insert(id.clone(), body);
        }
        id
    }

    /// Default values are computed once, where the function is defined.
    fn set_defaults(&mut self, top: &mut Body, cname: &str, f: &ast::StmtFunctionDef) -> Result<()> {
        let slots = self.funcs[cname].defaults.clone();
        for (p, (slot, ty)) in f.args.args.iter().filter(|p| p.default.is_some()).zip(slots) {
            let e = p.default.as_deref().unwrap();
            let v = self.expr(top, e)?;
            let v = self.coerce(top, e, v, ty)?;
            top.line(format!("{slot} = {};", v.c));
        }
        Ok(())
    }

    fn function(&mut self, m: usize, cname: String, f: &ast::StmtFunctionDef) -> Result<String> {
        let sig = self.funcs[&cname].clone();
        let mut b = Body::new(m, Some(cname.clone()));
        b.local_names = local_names(&f.body);
        for (p, ty) in &sig.params {
            b.local_names.insert(p.clone());
            b.locals.insert(p.clone(), *ty);
            b.params.insert(p.clone());
        }
        walk(&f.body, &mut |s| b.has_try |= matches!(s, Stmt::Try(_) | Stmt::With(_)));
        self.stmts(&mut b, &f.body)?;
        let mut gives_value = false;
        walk(&f.body, &mut |s| gives_value |= matches!(s, Stmt::Return(r) if r.value.as_deref().is_some_and(|v| !is_none(v))));
        if !gives_value && !matches!(self.t.kind(sig.ret), K::Class(_)) && !self.t.unify(sig.ret, NONE) {
            return Err(self.err(m, f, "TypeError", format!("`{}` never returns a value but its hint says it does", f.name)));
        }
        let place = self.place(m, f);
        // Locals changed inside `try` must survive the jump to `except`.
        let keep = if b.has_try { "volatile " } else { "" };
        let mut decls = String::new();
        for (v, ty) in &b.locals {
            if !b.params.contains(v) {
                decls.push_str(&format!("    {} {keep}v_{v} = 0;\n", self.t.c(*ty)));
            }
            decls.push_str(&format!("    _Bool {keep}s_{v} = {};\n", b.params.contains(v) as u8));
        }
        let end = match self.t.kind(sig.ret) {
            K::None | K::Var | K::Class(_) => "    py_leave();\n    return 0;\n".to_string(),
            _ => format!("    py_fail(\"TypeError\", \"function ended without returning a value\", {place});\n"),
        };
        Ok(format!(
            "{} {cname}({}) {{\n    py_enter({place});\n{decls}{}{end}}}\n",
            self.t.c(sig.ret),
            self.params(&sig),
            b.out
        ))
    }

    // ----- type helpers -----

    fn unify(&mut self, m: usize, node: &impl Ranged, want: Ty, got: Ty) -> Result<()> {
        if self.t.unify(want, got) {
            Ok(())
        } else {
            Err(self.err(m, node, "TypeError", format!("expected {}, got {}", self.t.name(want), self.t.name(got))))
        }
    }

    /// Makes a value fit a slot of type `want`, turning int into float if needed.
    fn coerce(&mut self, b: &mut Body, node: &impl Ranged, v: Val, want: Ty) -> Result<Val> {
        if self.t.kind(v.ty) == K::None && matches!(self.t.kind(want), K::Class(_) | K::Var) {
            return Ok(val("0", want));
        }
        if self.t.kind(want) == K::Float && matches!(self.t.kind(v.ty), K::Int | K::Bool) {
            return Ok(val(format!("(double)({})", v.c), FLOAT));
        }
        if let (K::Class(w), K::Class(g)) = (self.t.kind(want), self.t.kind(v.ty)) {
            if w != g && self.t.is_sub(g, w) {
                return Ok(val(format!("(struct C{w} *){}", v.c), want));
            }
        }
        self.unify(b.m, node, want, v.ty)?;
        Ok(val(v.c, want))
    }

    /// The kind of a value that an operation depends on. Not knowing it yet is
    /// fine on the early passes and an error on the last one.
    fn kind(&mut self, b: &Body, node: &impl Ranged, ty: Ty) -> Result<K> {
        let k = self.t.kind(ty);
        if k == K::Var && self.strict {
            return Err(self.err(b.m, node, "TypeError", "cannot work out the type here; add a type hint"));
        }
        Ok(k)
    }

    fn later(&mut self, b: &Body, node: &impl Ranged) -> Val {
        let key = self.key(b.m, node, "later");
        let key = format!("{}{key}", b.func.as_deref().unwrap_or(""));
        val("0", self.t.var(key))
    }

    fn slot(&self, v: &Val) -> String {
        match self.t.kind(v.ty) {
            K::Float => format!("py_f2s({})", v.c),
            _ => format!("(u64)({})", v.c),
        }
    }

    fn unslot(&self, raw: &str, ty: Ty) -> String {
        match self.t.kind(ty) {
            K::Float => format!("py_s2f({raw})"),
            _ => format!("({})({raw})", self.t.c(ty)),
        }
    }

    fn value(&mut self, b: &mut Body, ty: Ty, c: String) -> Val {
        let t = b.temp();
        b.line(format!("{} {t} = {c};", self.t.c(ty)));
        val(t, ty)
    }

    fn truth(&self, v: &Val) -> String {
        match self.t.kind(v.ty) {
            K::Str | K::List(_) | K::Set(_) | K::Tuple(_) => format!("(({})->len != 0)", v.c),
            K::Dict(..) => format!("(({})->keys.len != 0)", v.c),
            K::None => "0".into(),
            K::Class(_) => format!("(({}) != 0)", v.c),
            K::File | K::Func(_) => "1".into(),
            _ => format!("(({}) != 0)", v.c),
        }
    }

    /// Code for an expression used only as true or false; `and`/`or` may mix types here.
    fn condition(&mut self, b: &mut Body, e: &Expr) -> Result<String> {
        match e {
            Expr::BoolOp(o) => {
                let result = b.temp();
                b.line(format!("_Bool {result};"));
                let first = self.condition(b, &o.values[0])?;
                b.line(format!("{result} = {first};"));
                for next in &o.values[1..] {
                    let not = if o.op == ast::BoolOp::And { "" } else { "!" };
                    b.line(format!("if ({not}{result}) {{"));
                    let v = self.condition(b, next)?;
                    b.line(format!("{result} = {v};"));
                    b.line("}".into());
                }
                Ok(result)
            }
            Expr::UnaryOp(u) if u.op == ast::UnaryOp::Not => Ok(format!("(!{})", self.condition(b, &u.operand)?)),
            _ => {
                let v = self.expr(b, e)?;
                Ok(self.truth(&v))
            }
        }
    }

    fn string(&mut self, b: &Body, node: &impl Ranged, s: &str) -> Result<Val> {
        if !s.is_ascii() {
            return Err(self.err(b.m, node, "ValueError", "only ASCII text can be shown on the screen yet"));
        }
        let name = format!("lit{}", self.strings.len());
        self.strings.push(format!("static const Str {name} = {{{}, {}}};\n", s.len(), c_string(s)));
        Ok(val(format!("&{name}"), STR))
    }

    fn to_str(&mut self, b: &mut Body, node: &impl Ranged, v: Val) -> Result<Val> {
        let place = self.place(b.m, node);
        match self.kind(b, node, v.ty)? {
            K::Str | K::Var => Ok(val(v.c, STR)),
            K::File => Err(self.err(b.m, node, "TypeError", "cannot turn a file into text")),
            _ => {
                let d = self.desc(v.ty);
                let slot = self.slot(&v);
                Ok(self.value(b, STR, format!("py_repr({slot}, &{d}, {place})")))
            }
        }
    }

    // ----- statements -----

    fn stmts(&mut self, b: &mut Body, list: &[Stmt]) -> Result<()> {
        for s in list {
            self.stmt(b, s)?;
        }
        Ok(())
    }

    /// Before `return`, `break` or `continue`: leave the `try` blocks being exited.
    fn leave_tries(&mut self, b: &mut Body, min_loops: usize) -> Result<()> {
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

    fn stmt(&mut self, b: &mut Body, s: &Stmt) -> Result<()> {
        let m = b.m;
        match s {
            Stmt::Pass(_) | Stmt::Global(_) => {}
            Stmt::Expr(e) => {
                if !matches!(*e.value, Expr::Constant(_)) {
                    let v = self.expr(b, &e.value)?;
                    b.line(format!("(void)({});", v.c));
                }
            }
            Stmt::Assign(a) if matches!((&a.targets[..], &*a.value), ([Expr::Tuple(_)], Expr::Tuple(_))) => {
                let (Expr::Tuple(to), Expr::Tuple(from)) = (&a.targets[0], &*a.value) else { unreachable!() };
                if to.elts.len() != from.elts.len() {
                    return Err(self.err(m, s, "ValueError", "both sides need the same number of values"));
                }
                // All values are read before any name changes.
                let values = from.elts.iter().map(|e| self.expr(b, e)).collect::<Result<Vec<_>>>()?;
                for (t, v) in to.elts.iter().zip(values) {
                    self.assign(b, t, v)?;
                }
            }
            Stmt::Assign(a) => {
                let v = self.expr(b, &a.value)?;
                for t in &a.targets {
                    self.assign(b, t, v.clone())?;
                }
            }
            Stmt::AnnAssign(a) => {
                let ty = self.annotation(m, &a.annotation)?;
                // The hint decides the type, even before the value is looked at.
                self.declare_target(b, &a.target, ty)?;
                if let Some(value) = &a.value {
                    let v = self.expr(b, value)?;
                    let v = self.coerce(b, &**value, v, ty)?;
                    self.assign(b, &a.target, v)?;
                }
            }
            Stmt::AugAssign(a) => self.aug_assign(b, a)?,
            Stmt::Delete(d) => {
                for t in &d.targets {
                    let Expr::Subscript(x) = t else {
                        return Err(self.err(m, s, "SyntaxError", "only `del container[key]` is supported"));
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
                if !w.orelse.is_empty() {
                    return Err(self.err(m, s, "SyntaxError", "`else` on loops is not supported"));
                }
                b.line("for (;;) {".into());
                let t = self.condition(b, &w.test)?;
                b.line(format!("if (!{t}) break;"));
                b.loops += 1;
                self.stmts(b, &w.body)?;
                b.loops -= 1;
                b.line("}".into());
            }
            Stmt::For(f) => {
                if !f.orelse.is_empty() {
                    return Err(self.err(m, s, "SyntaxError", "`else` on loops is not supported"));
                }
                let items = self.open_loop(b, &f.iter)?;
                self.assign_loop(b, &f.target, items)?;
                b.loops += 1;
                self.stmts(b, &f.body)?;
                b.loops -= 1;
                b.line("}".into());
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                if b.loops == 0 {
                    return Err(self.err(m, s, "SyntaxError", "`break` and `continue` belong inside a loop"));
                }
                let loops = b.loops;
                self.leave_tries(b, loops)?;
                b.line(if matches!(s, Stmt::Break(_)) { "break;" } else { "continue;" }.into());
            }
            Stmt::Return(r) => {
                let Some(func) = b.func.clone() else {
                    return Err(self.err(m, s, "SyntaxError", "`return` outside a function"));
                };
                let want = self.funcs[&func].ret;
                let v = match &r.value {
                    Some(e) => self.expr(b, e)?,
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
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {
                return Err(self.err(m, s, "SyntaxError", "functions and classes must be at the top level of a file"))
            }
            _ => return Err(self.err(m, s, "SyntaxError", "this statement is not supported yet")),
        }
        Ok(())
    }

    fn try_stmt(&mut self, b: &mut Body, s: &Stmt, t: &ast::StmtTry) -> Result<()> {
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

    fn raise(&mut self, b: &mut Body, s: &Stmt, r: &ast::StmtRaise) -> Result<()> {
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
            Some(e) => {
                let v = self.expr(b, e)?;
                self.to_str(b, e, v)?
            }
            None => self.string(b, s, "")?,
        };
        b.line(format!("py_raise({}, {}, {place});", c_string(&name), msg.c));
        Ok(())
    }

    fn top_level_only(&self, b: &Body, s: &Stmt) -> Result<()> {
        if b.func.is_some() {
            return Err(self.err(b.m, s, "SyntaxError", "imports must be at the top level of a file"));
        }
        Ok(())
    }

    /// Runs the top-level code of an imported module (and its packages) once.
    fn run_import(&mut self, b: &mut Body, full: &str) {
        let parts: Vec<&str> = full.split('.').collect();
        for n in 1..=parts.len() {
            if let Some(t) = self.module_index(&parts[..n].join(".")) {
                b.line(format!("init{t}();"));
            }
        }
    }

    /// Starts a C loop over `iter` and returns the value(s) of one item.
    /// The caller writes the body and the closing brace.
    fn open_loop(&mut self, b: &mut Body, iter: &Expr) -> Result<Vec<Val>> {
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
            if dotted(&c.func).as_deref() == Some("zip") && c.args.len() == 2 {
                let x = self.expr(b, &c.args[0])?;
                let y = self.expr(b, &c.args[1])?;
                let xs = self.collect(b, &c.args[0], x)?;
                let ys = self.collect(b, &c.args[1], y)?;
                b.line(format!("for (i64 {i} = 0; {i} < ({})->len && {i} < ({})->len; {i}++) {{", xs.c, ys.c));
                let mut out = Vec::new();
                for list in [xs, ys] {
                    let K::List(e) = self.t.kind(list.ty) else { unreachable!() };
                    let raw = self.unslot(&format!("({})->items[{i}]", list.c), e);
                    out.push(self.value(b, e, raw));
                }
                return Ok(out);
            }
        }
        let v = self.expr(b, iter)?;
        Ok(vec![self.over(b, iter, v, &i)?])
    }

    /// A list of everything a `for` loop over `v` would visit.
    fn collect(&mut self, b: &mut Body, node: &Expr, v: Val) -> Result<Val> {
        if matches!(self.t.kind(v.ty), K::List(_)) {
            return Ok(v);
        }
        let place = self.place(b.m, node);
        let key = self.scoped(b, node, "collect");
        let elem = self.t.var(format!("{key}e"));
        let ty = self.t.keyed(key, K::List(elem));
        let list = self.value(b, ty, format!("py_list({place})"));
        let i = b.temp();
        let item = self.over(b, node, v, &i)?;
        let item = self.coerce(b, node, item, elem)?;
        let slot = self.slot(&item);
        b.line(format!("py_append({}, {slot}, {place});", list.c));
        b.line("}".into());
        Ok(list)
    }

    /// A key that is the same on every pass for this place in the program.
    fn scoped(&self, b: &Body, node: &impl Ranged, tag: &str) -> String {
        format!("{}{}", b.func.as_deref().unwrap_or(""), self.key(b.m, node, tag))
    }

    /// The single type all items of a tuple share.
    fn same_items(&mut self, b: &Body, node: &impl Ranged, i: usize) -> Result<Ty> {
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
    fn over(&mut self, b: &mut Body, node: &Expr, v: Val, i: &str) -> Result<Val> {
        let place = self.place(b.m, node);
        match self.kind(b, node, v.ty)? {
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
            K::Var => {
                b.line(format!("for (i64 {i} = 0; {i} < 0; {i}++) {{"));
                Ok(self.later(b, node))
            }
            _ => Err(self.err(b.m, node, "TypeError", format!("cannot loop over {}", self.t.name(v.ty)))),
        }
    }

    fn assign_loop(&mut self, b: &mut Body, target: &Expr, items: Vec<Val>) -> Result<()> {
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
    fn variable(&mut self, b: &mut Body, node: &impl Ranged, name: &str) -> Result<(String, String, Ty)> {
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

    fn global(&mut self, m: usize, name: &str) -> (String, String, Ty) {
        let ty = self.t.var(format!("g{m}.{name}"));
        self.globals.insert((m, name.to_string()), ty);
        (format!("g{m}_{name}"), format!("s{m}_{name}"), ty)
    }

    /// `obj.field` for a class instance; new fields appear when `self.x` is assigned.
    fn field(&mut self, b: &mut Body, node: &impl Ranged, c: usize, obj: &str, name: &str, store: bool) -> Result<(String, Ty)> {
        let found = self.lineage(c).into_iter().find_map(|k| self.classes[k].fields.iter().find(|f| f.0 == name).map(|f| f.1));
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
    fn not_none(&mut self, b: &Body, node: &impl Ranged, obj: &str, name: &str) -> String {
        let place = self.place(b.m, node);
        format!("py_obj({obj}, \"`None` has no attribute `{name}`\", {place})")
    }

    fn declare_target(&mut self, b: &mut Body, target: &Expr, ty: Ty) -> Result<()> {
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

    fn assign(&mut self, b: &mut Body, target: &Expr, v: Val) -> Result<()> {
        let m = b.m;
        match target {
            Expr::Name(n) => {
                let (slot, flag, ty) = self.variable(b, target, n.id.as_str())?;
                let v = self.coerce(b, target, v, ty)?;
                b.line(format!("{slot} = {}; {flag} = 1;", v.c));
            }
            Expr::Attribute(a) => {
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
                        let (slot, ty) = self.field(b, target, c, &obj.c, a.attr.as_str(), true)?;
                        let v = self.coerce(b, target, v, ty)?;
                        b.line(format!("{slot} = {};", v.c));
                    }
                    K::Var => {}
                    _ => return Err(self.err(m, target, "TypeError", "cannot set attributes on this")),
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
                    _ => return Err(self.err(m, target, "TypeError", format!("{} does not support item assignment", self.t.name(c.ty)))),
                }
            }
            Expr::List(l) => {
                let tuple = Expr::Tuple(ast::ExprTuple { range: l.range, elts: l.elts.clone(), ctx: l.ctx });
                return self.assign(b, &tuple, v);
            }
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

    fn aug_assign(&mut self, b: &mut Body, a: &ast::StmtAugAssign) -> Result<()> {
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
                    _ => {}
                }
                Ok(())
            }
            Expr::Attribute(x) if dotted(&x.value).and_then(|d| self.resolve_module(b, &d)).is_none() => {
                let obj = self.expr(b, &x.value)?;
                let K::Class(c) = self.kind(b, target, obj.ty)? else {
                    return match self.kind(b, target, obj.ty)? {
                        K::Var => Ok(()),
                        _ => Err(self.err(m, target, "TypeError", "cannot set attributes on this")),
                    };
                };
                let (slot, ty) = self.field(b, target, c, &obj.c, x.attr.as_str(), false)?;
                let old = self.value(b, ty, slot.clone());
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

    // ----- expressions -----

    fn load_global(&mut self, b: &mut Body, node: &impl Ranged, m: usize, name: &str) -> Result<Val> {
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
    fn resolve_module(&self, b: &Body, path: &str) -> Option<String> {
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

    fn expr(&mut self, b: &mut Body, e: &Expr) -> Result<Val> {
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
                    Some(_) => Err(self.err(m, e, "TypeError", format!("`{name}` is a class or module, not a value"))),
                    None if matches!(name.as_str(), "len" | "str" | "int" | "float" | "abs" | "bool" | "ord" | "chr")
                        && !self.globals.contains_key(&(m, name.clone())) => self.builtin_value(b, e, &name),
                    None => self.load_global(b, e, m, &name),
                }
            }
            Expr::Attribute(a) => {
                let module = dotted(&a.value).and_then(|d| self.resolve_module(b, &d)).and_then(|f| self.module_index(&f));
                if let Some(t) = module {
                    let cname = format!("f{t}_{}", a.attr);
                    if self.funcs.contains_key(&cname) {
                        return Ok(self.function_value(b, &cname));
                    }
                    return self.load_global(b, e, t, a.attr.as_str());
                }
                let obj = self.expr(b, &a.value)?;
                match self.kind(b, e, obj.ty)? {
                    K::Class(c) => {
                        let (slot, ty) = self.field(b, e, c, &obj.c, a.attr.as_str(), false)?;
                        let v = self.value(b, ty, slot);
                        if self.t.is_pointer(ty) && !matches!(self.t.kind(ty), K::Class(_)) {
                            b.line(format!("py_need({} != 0, \"attribute '{}' was never set\", {place});", v.c, a.attr));
                        }
                        Ok(v)
                    }
                    K::Var => Ok(self.later(b, e)),
                    _ => Err(self.err(m, e, "AttributeError", format!("{} has no attribute `{}`", self.t.name(obj.ty), a.attr))),
                }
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
                let first = self.expr(b, &o.values[0])?;
                let result = b.temp();
                b.line(format!("{} {result} = {};", self.t.c(first.ty), first.c));
                for next in &o.values[1..] {
                    let test = self.truth(&val(result.clone(), first.ty));
                    let test = if o.op == ast::BoolOp::And { test } else { format!("!{test}") };
                    b.line(format!("if ({test}) {{"));
                    let v = self.expr(b, next)?;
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
                let yes = self.expr(b, &i.body)?;
                let yes = self.coerce(b, &*i.body, yes, ty)?;
                b.line(format!("{result} = {};", yes.c));
                b.line("} else {".into());
                let no = self.expr(b, &i.orelse)?;
                let no = self.coerce(b, &*i.orelse, no, ty)?;
                b.line(format!("{result} = {};", no.c));
                b.line("}".into());
                Ok(val(result, ty))
            }
            Expr::Compare(c) => {
                let result = b.temp();
                b.line(format!("_Bool {result} = 0;"));
                let mut left = self.expr(b, &c.left)?;
                for (op, right) in c.ops.iter().zip(&c.comparators) {
                    let right_val = self.expr(b, right)?;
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
                if let Expr::Slice(r) = &*s.slice {
                    let mut ends = vec!["0".to_string(), "9223372036854775807LL".to_string()];
                    for (n, x) in [&r.lower, &r.upper].into_iter().enumerate() {
                        if let Some(x) = x {
                            let i = self.expr(b, x)?;
                            self.unify(m, &**x, INT, i.ty)?;
                            ends[n] = i.c;
                        }
                    }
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
                let elem = self.t.var(format!("{key}e"));
                let ty = self.t.keyed(key, K::List(elem));
                let list = self.value(b, ty, format!("py_list({place})"));
                let values = l.elts.iter().map(|x| self.expr(b, x)).collect::<Result<Vec<_>>>()?;
                self.widen(b, e, elem, &values)?;
                for (x, v) in l.elts.iter().zip(values) {
                    let v = self.coerce(b, x, v, elem)?;
                    let slot = self.slot(&v);
                    b.line(format!("py_append({}, {slot}, {place});", list.c));
                }
                Ok(list)
            }
            Expr::Tuple(t) => {
                let values = t.elts.iter().map(|x| self.expr(b, x)).collect::<Result<Vec<_>>>()?;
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
                let elem = self.t.var(format!("{key}e"));
                let ty = self.t.keyed(key, K::Set(elem));
                let set = self.value(b, ty, format!("py_list({place})"));
                for x in &t.elts {
                    let v = self.expr(b, x)?;
                    let v = self.coerce(b, x, v, elem)?;
                    let (d, slot) = (self.desc(elem), self.slot(&v));
                    b.line(format!("py_set_add({}, {slot}, &{d}, {place});", set.c));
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
                    let a = self.expr(b, dk)?;
                    let a = self.coerce(b, dk, a, k)?;
                    let x = self.expr(b, dv)?;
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
                let elem = self.t.var(format!("{key}e"));
                let ty = self.t.keyed(key, K::List(elem));
                let list = self.value(b, ty, format!("py_list({place})"));
                self.comprehension(b, &l.generators, &mut |me, b| {
                    let v = me.expr(b, &l.elt)?;
                    let v = me.coerce(b, &*l.elt, v, elem)?;
                    let slot = me.slot(&v);
                    b.line(format!("py_append({}, {slot}, {place});", list.c));
                    Ok(())
                })?;
                Ok(list)
            }
            Expr::SetComp(l) => {
                let key = self.scoped(b, e, "setcomp");
                let elem = self.t.var(format!("{key}e"));
                let ty = self.t.keyed(key, K::Set(elem));
                let set = self.value(b, ty, format!("py_list({place})"));
                self.comprehension(b, &l.generators, &mut |me, b| {
                    let v = me.expr(b, &l.elt)?;
                    let v = me.coerce(b, &*l.elt, v, elem)?;
                    let (d, slot) = (me.desc(elem), me.slot(&v));
                    b.line(format!("py_set_add({}, {slot}, &{d}, {place});", set.c));
                    Ok(())
                })?;
                Ok(set)
            }
            Expr::DictComp(l) => {
                let key = self.scoped(b, e, "dictcomp");
                let k = self.t.var(format!("{key}k"));
                let v = self.t.var(format!("{key}v"));
                let ty = self.t.keyed(key, K::Dict(k, v));
                let dict = self.value(b, ty, format!("py_dict({place})"));
                self.comprehension(b, &l.generators, &mut |me, b| {
                    let a = me.expr(b, &l.key)?;
                    let a = me.coerce(b, &*l.key, a, k)?;
                    let x = me.expr(b, &l.value)?;
                    let x = me.coerce(b, &*l.value, x, v)?;
                    let d = me.desc(k);
                    let (a, x) = (me.slot(&a), me.slot(&x));
                    b.line(format!("py_dict_set({}, {a}, {x}, &{d}, {place});", dict.c));
                    Ok(())
                })?;
                Ok(dict)
            }
            Expr::JoinedStr(j) => {
                let mut acc = self.string(b, e, "")?;
                for part in &j.values {
                    let piece = match part {
                        Expr::FormattedValue(f) => {
                            if f.conversion != ast::ConversionFlag::None {
                                return Err(self.err(m, e, "SyntaxError", "`!r` and `!s` are not supported yet"));
                            }
                            let v = self.expr(b, &f.value)?;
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
                                    let kind = self.kind(b, e, v.ty)?;
                                    let number = matches!(kind, K::Int | K::Float | K::Bool | K::Var);
                                    if !number && (spec.places.is_some() || spec.comma || spec.sign || spec.align == b'=') {
                                        return Err(self.err(m, e, "ValueError", format!("the format `{text}` needs a number")));
                                    }
                                    let text = match spec.places {
                                        Some(places) => {
                                            let v = match kind {
                                                K::Var => val("0", FLOAT),
                                                _ => self.coerce(b, e, v, FLOAT)?,
                                            };
                                            self.value(b, STR, format!("py_fixed({}, {places}, {place})", v.c))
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
                                        text
                                    } else {
                                        let flags = spec.comma as u8 | (spec.sign as u8) << 1;
                                        self.value(b, STR, format!("py_format({}, {}, {}, {align}, {flags}, {place})", text.c, spec.width, spec.fill))
                                    }
                                }
                            }
                        }
                        other => self.expr(b, other)?,
                    };
                    acc = self.value(b, STR, format!("py_concat({}, {}, {place})", acc.c, piece.c));
                }
                Ok(acc)
            }
            Expr::Call(c) => self.call(b, e, c),
            _ => Err(self.err(m, e, "SyntaxError", "this expression is not supported yet")),
        }
    }

    fn binop(&mut self, b: &mut Body, node: &impl Ranged, op: ast::Operator, l: Val, r: Val) -> Result<Val> {
        use ast::Operator as O;
        let place = self.place(b.m, node);
        let (lk, rk) = (self.kind(b, node, l.ty)?, self.kind(b, node, r.ty)?);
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

    fn compare(&mut self, b: &mut Body, node: &impl Ranged, op: ast::CmpOp, l: &Val, r: &Val) -> Result<String> {
        use ast::CmpOp as C;
        if matches!(op, C::Is | C::IsNot | C::Eq | C::NotEq) {
            let (x, y) = (self.t.kind(l.ty), self.t.kind(r.ty));
            let not = if matches!(op, C::IsNot | C::NotEq) { "!" } else { "" };
            if x == K::None || y == K::None {
                let (other, kind) = if x == K::None { (r, y) } else { (l, x) };
                return Ok(match kind {
                    K::None => format!("{not}1"),
                    K::Class(_) | K::Var => format!("{not}({} == 0)", other.c),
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
                K::Dict(k, _) => {
                    let v = self.coerce(b, node, l.clone(), k)?;
                    let (d, slot) = (self.desc(k), self.slot(&v));
                    format!("{not}py_dict_has({}, {slot}, &{d})", r.c)
                }
                K::Var => "0".into(),
                _ => return Err(self.err(b.m, node, "TypeError", format!("`in` does not work on {}", self.t.name(r.ty)))),
            });
        }
        if lk == K::Var || rk == K::Var {
            self.unify(b.m, node, l.ty, r.ty)?;
            return Ok("0".into());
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

    // ----- calls -----

    fn args(&mut self, b: &mut Body, c: &ast::ExprCall) -> Result<Vec<Val>> {
        c.args.iter().map(|a| self.expr(b, a)).collect()
    }

    /// Calls a Python function; `this` is the object for a method call.
    /// `impls`, for overridden methods, lists (C name, classes that use it).
    fn invoke(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, shown: &str, this: Option<Val>) -> Result<Val> {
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
    fn arguments(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, shown: &str, skip: usize) -> Result<Vec<String>> {
        let f = self.funcs[cname].clone();
        let params = &f.params[skip..];
        if c.args.len() > params.len() {
            return Err(self.err(b.m, e, "TypeError", format!("{shown}() takes {} arguments but {} were given", params.len(), c.args.len())));
        }
        let mut given: Vec<Option<String>> = vec![None; params.len()];
        for (i, node) in c.args.iter().enumerate() {
            let v = self.expr(b, node)?;
            given[i] = Some(self.coerce(b, node, v, params[i].1)?.c);
        }
        for k in &c.keywords {
            let name = k.arg.as_ref().map(|a| a.to_string()).unwrap_or_default();
            let Some(i) = params.iter().position(|p| p.0 == name) else {
                return Err(self.err(b.m, e, "TypeError", format!("{shown}() has no parameter `{name}`")));
            };
            if given[i].is_some() {
                return Err(self.err(b.m, e, "TypeError", format!("{shown}() got `{name}` twice")));
            }
            let v = self.expr(b, &k.value)?;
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
        Ok(list)
    }

    /// A method call that picks the implementation by the object's real class.
    fn dispatch(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, class: usize, name: &str, obj: Val) -> Result<Val> {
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
        if others.is_empty() {
            return self.invoke(b, e, c, &base, name, Some(obj));
        }
        let ret = self.funcs[&base].ret;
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
        self.branch(b, e, c, &base, name, &obj, &result)?;
        b.line("}".into());
        Ok(val(result, ret))
    }

    /// One implementation's call inside `dispatch`, with its own defaults.
    fn branch(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, cname: &str, name: &str, obj: &Val, result: &str) -> Result<()> {
        let args = self.arguments(b, e, c, cname, name, 1)?;
        let mut all = vec![format!("(struct C{} *){}", self.method_class[cname], obj.c)];
        all.extend(args);
        b.line(format!("{result} = {cname}({});", all.join(", ")));
        Ok(())
    }

    fn construct(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, class: usize) -> Result<Val> {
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
    fn function_value(&mut self, b: &mut Body, cname: &str) -> Val {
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
        let v = self.value(b, ty, format!("py_alloc(sizeof(Closure), {place})"));
        b.line(format!("({})->fn = (void *){adapter};", v.c));
        v
    }

    /// `key=len`: a built-in used as a value is the same as `lambda x: len(x)`.
    fn builtin_value(&mut self, b: &mut Body, e: &Expr, name: &str) -> Result<Val> {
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

    /// `lambda`: a C function plus a record of the local variables it uses,
    /// which are copied when the lambda is created.
    fn lambda(&mut self, b: &mut Body, e: &Expr, l: &ast::ExprLambda) -> Result<Val> {
        let m = b.m;
        let a = &l.args;
        if !a.posonlyargs.is_empty() || !a.kwonlyargs.is_empty() || a.vararg.is_some() || a.kwarg.is_some() || a.args.iter().any(|p| p.default.is_some()) {
            return Err(self.err(m, e, "SyntaxError", "a lambda may have only plain parameters"));
        }
        let key = self.scoped(b, e, "lambda");
        let params: Vec<String> = a.args.iter().map(|p| p.def.arg.to_string()).collect();
        let types: Vec<Ty> = (0..params.len()).map(|i| self.t.var(format!("{key}p{i}"))).collect();
        let ret = self.t.var(format!("{key}r"));
        let ty = self.t.func(key.clone(), types.clone(), ret);
        let place = self.place(m, e);

        let mut used = BTreeSet::new();
        names_in(&l.body, &mut used);
        let captured: Vec<String> = used
            .into_iter()
            .filter(|n| !params.contains(n))
            .filter(|n| b.comps.iter().any(|c| &c.0 == n) || (b.func.is_some() && b.local_names.contains(n)))
            .collect();
        let mut values = Vec::new();
        for name in &captured {
            let node = Expr::Name(ast::ExprName { range: l.range, id: name.as_str().into(), ctx: ast::ExprContext::Load });
            values.push(self.expr(b, &node)?);
        }

        let n = self.thunks.len();
        let fname = format!("lam{m}_{n}");
        // Reserve the slot so that nested lambdas get their own numbers.
        self.thunks.push(String::new());
        let mut inner = Body::new(m, Some(key));
        inner.local_names = params.iter().cloned().collect();
        let mut decl = vec!["Closure *self".to_string()];
        for (i, (p, t)) in params.iter().zip(&types).enumerate() {
            decl.push(format!("{} a{i}", self.t.c(*t)));
            inner.comps.push((p.clone(), val(format!("a{i}"), *t)));
        }
        for (i, (name, v)) in captured.iter().zip(&values).enumerate() {
            let raw = self.unslot(&format!("self->cap[{i}]"), v.ty);
            inner.comps.push((name.clone(), val(format!("({raw})"), v.ty)));
        }
        let result = self.expr(&mut inner, &l.body)?;
        let (body, returns) = if self.t.kind(result.ty) == K::None {
            self.unify(m, e, ret, NONE)?;
            (inner.out, "0".to_string())
        } else {
            let result = self.coerce(&mut inner, &*l.body, result, ret)?;
            (inner.out, result.c)
        };
        let slot_at = self.thunks.iter().position(|t| t.is_empty()).unwrap();
        self.thunks.remove(slot_at);
        self.thunks.push(format!("static {} {fname}({}) {{\n    (void)self;\n{body}    return {returns};\n}}\n", self.t.c(ret), decl.join(", ")));

        let closure = self.value(b, ty, format!("py_alloc(sizeof(Closure) + {} * 8, {place})", captured.len()));
        b.line(format!("({})->fn = (void *){fname};", closure.c));
        for (i, v) in values.iter().enumerate() {
            let slot = self.slot(v);
            b.line(format!("({})->cap[{i}] = {slot};", closure.c));
        }
        Ok(closure)
    }

    /// Calls a function value with arguments already computed.
    fn apply(&mut self, b: &mut Body, node: &impl Ranged, f: &Val, args: Vec<Val>) -> Result<Val> {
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
        if types.len() != args.len() {
            return Err(self.err(m, node, "TypeError", format!("this function takes {} arguments but {} were given", types.len(), args.len())));
        }
        let mut list = vec![f.c.clone()];
        let mut sig = vec!["Closure *".to_string()];
        for (v, want) in args.into_iter().zip(&types) {
            list.push(self.coerce(b, node, v, *want)?.c);
            sig.push(self.t.c(*want));
        }
        let call = format!("(({} (*)({}))({})->fn)({})", self.t.c(ret), sig.join(", "), f.c, list.join(", "));
        if self.t.kind(ret) == K::None {
            b.line(format!("(void){call};"));
            return Ok(val("0", NONE));
        }
        Ok(self.value(b, ret, call))
    }

    /// Runs `item` for every combination a comprehension's clauses produce.
    fn comprehension(&mut self, b: &mut Body, generators: &[ast::Comprehension], item: &mut dyn FnMut(&mut Self, &mut Body) -> Result<()>) -> Result<()> {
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
    fn bind(&mut self, b: &mut Body, target: &Expr, items: Vec<Val>) -> Result<()> {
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
    fn widen(&mut self, b: &Body, node: &impl Ranged, elem: Ty, values: &[Val]) -> Result<()> {
        let mut common: Option<usize> = None;
        for v in values {
            let K::Class(c) = self.t.kind(v.ty) else { return Ok(()) };
            common = match common {
                None => Some(c),
                Some(x) => match self.common_base(x, c) {
                    Some(base) => Some(base),
                    None => return Ok(()),
                },
            };
        }
        if let Some(c) = common {
            if self.t.kind(elem) == K::Var {
                let ty = self.class_type(c);
                self.unify(b.m, node, elem, ty)?;
            }
        }
        Ok(())
    }

    fn spawn(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall) -> Result<Val> {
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

    fn kernel_call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, path: &str) -> Result<Val> {
        let place = self.place(b.m, e);
        let none = val("0", NONE);
        // Settings are read at build time by `settings()`; nothing runs for them.
        if path == "kernel.cpu.arch" || path == "kernel.filesys.type" {
            return Ok(none);
        }
        if path == "kernel.tasks.spawn" {
            return self.spawn(b, e, c);
        }
        let strs = self.t.keyed("list[str]".into(), K::List(STR));
        // Each parameter: its name, type, and the C text used when it is left out.
        type P = &'static [(&'static str, Ty, &'static str)];
        const NONE_: P = &[];
        const DIR_NAME: P = &[("dir", STR, "&dot_"), ("name", STR, "")];
        const PATH: P = &[("path", STR, "")];
        const COLOR: &str = "color";
        let (func, params, ret): (&str, P, Ty) = match path {
            "kernel.time.now" => ("k_time_now", NONE_, STR),
            "kernel.time.time" => ("k_time_time", NONE_, INT),
            "kernel.time.sleep" => ("k_time_sleep", &[("seconds", FLOAT, "")], NONE),
            "kernel.time.sleep_ms" => ("k_time_sleep_ms", &[("ms", INT, "")], NONE),
            "kernel.sound.beep" => ("k_sound_beep", &[("frequency", INT, ""), ("ms", INT, "")], NONE),
            "kernel.sound.play" => ("k_sound_play", PATH, NONE),
            "kernel.http.get" => ("k_http_get", &[("url", STR, "")], STR),
            "kernel.http.post" => ("k_http_post", &[("url", STR, ""), ("body", STR, "")], STR),
            "kernel.tasks.run" => ("k_tasks_run", NONE_, NONE),
            "kernel.tasks.pause" => ("k_tasks_pause", NONE_, NONE),
            "kernel.tasks.exec" => ("py_run", PATH, NONE),
            "kernel.filesys.mkdir" => ("k_fs_mkdir", DIR_NAME, NONE),
            "kernel.filesys.mkfile" => ("k_fs_mkfile", DIR_NAME, NONE),
            "kernel.filesys.rmdir" => ("k_fs_rmdir", PATH, NONE),
            "kernel.filesys.rmfile" => ("k_fs_rmfile", PATH, NONE),
            "kernel.filesys.ls" => ("k_fs_ls", &[("path", STR, "&dot_")], strs),
            "kernel.filesys.write" => ("k_fs_write", &[("path", STR, ""), ("contents", STR, "")], NONE),
            "kernel.filesys.read" => ("k_fs_read", PATH, STR),
            "kernel.filesys.cd" => ("k_fs_cd", PATH, NONE),
            "kernel.filesys.cwd" => ("k_fs_cwd", NONE_, STR),
            "kernel.filesys.exists" => ("k_fs_exists", PATH, BOOL),
            "kernel.filesys.isdir" => ("k_fs_isdir", PATH, BOOL),
            "kernel.screen.clear" => ("k_screen_clear", NONE_, NONE),
            "kernel.screen.color" => ("k_screen_color", &[("fg", STR, ""), ("bg", STR, COLOR)], NONE),
            "kernel.screen.move" => ("k_screen_move", &[("x", INT, ""), ("y", INT, "")], NONE),
            "kernel.screen.put" => ("k_screen_put", &[("x", INT, ""), ("y", INT, ""), ("text", STR, "")], NONE),
            "kernel.screen.width" => ("k_screen_width", NONE_, INT),
            "kernel.screen.height" => ("k_screen_height", NONE_, INT),
            "kernel.screen.x" => ("k_screen_x", NONE_, INT),
            "kernel.screen.y" => ("k_screen_y", NONE_, INT),
            "kernel.screen.cursor" => ("k_screen_cursor", &[("visible", BOOL, "")], NONE),
            "kernel.keyboard.key" => ("k_keyboard_key", NONE_, STR),
            "kernel.keyboard.poll" => ("k_keyboard_poll", NONE_, STR),
            "kernel.mouse.x" => ("k_mouse_x", NONE_, INT),
            "kernel.mouse.y" => ("k_mouse_y", NONE_, INT),
            "kernel.mouse.left" => ("k_mouse_left", NONE_, BOOL),
            "kernel.mouse.right" => ("k_mouse_right", NONE_, BOOL),
            "kernel.mouse.middle" => ("k_mouse_middle", NONE_, BOOL),
            "kernel.gui.start" => ("k_gui_start", &[("width", INT, "800"), ("height", INT, "600")], NONE),
            "kernel.gui.stop" => ("k_gui_stop", NONE_, NONE),
            "kernel.gui.show" => ("k_gui_show", NONE_, NONE),
            "kernel.gui.fps" => ("k_gui_fps", &[("limit", INT, "")], NONE),
            "kernel.gui.clear" => ("k_gui_clear", &[("color", INT, "0")], NONE),
            "kernel.gui.pixel" => ("k_gui_pixel", &[("x", INT, ""), ("y", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.rect" => ("k_gui_rect", &[("x", INT, ""), ("y", INT, ""), ("width", INT, ""), ("height", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.line" => ("k_gui_line", &[("x0", INT, ""), ("y0", INT, ""), ("x1", INT, ""), ("y1", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.circle" => ("k_gui_circle", &[("x", INT, ""), ("y", INT, ""), ("radius", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.text" => ("k_gui_text", &[("x", INT, ""), ("y", INT, ""), ("text", STR, ""), ("color", INT, "16777215"), ("scale", INT, "1")], NONE),
            "kernel.gui.text_width" => ("k_gui_text_width", &[("text", STR, ""), ("scale", INT, "1")], INT),
            "kernel.gui.get" => ("k_gui_get", &[("x", INT, ""), ("y", INT, "")], INT),
            "kernel.gui.rgb" => ("k_gui_rgb", &[("r", INT, ""), ("g", INT, ""), ("b", INT, "")], INT),
            "kernel.gui.frame" => ("k_gui_frame", &[("x", INT, ""), ("y", INT, ""), ("width", INT, ""), ("height", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.triangle" => ("k_gui_triangle", &[("x0", INT, ""), ("y0", INT, ""), ("x1", INT, ""), ("y1", INT, ""), ("x2", INT, ""), ("y2", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.ring" => ("k_gui_ring", &[("x", INT, ""), ("y", INT, ""), ("radius", INT, ""), ("color", INT, "")], NONE),
            "kernel.gui.image" => ("k_gui_image", &[("x", INT, ""), ("y", INT, ""), ("path", STR, "")], NONE),
            // A list type cannot sit in a constant table.
            "kernel.gui.sprite" => {
                let rows: P = Box::leak(Box::new([("x", INT, ""), ("y", INT, ""), ("rows", strs, ""), ("color", INT, "16777215"), ("scale", INT, "1")]));
                ("k_gui_sprite", rows, NONE)
            }
            "kernel.gui.width" => ("k_gui_width", NONE_, INT),
            "kernel.gui.height" => ("k_gui_height", NONE_, INT),
            _ => return Err(self.err(b.m, e, "AttributeError", format!("`{path}` does not exist"))),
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
        for (slot, p) in slots.into_iter().zip(params) {
            list.push(match slot {
                Some(v) => v,
                None => match p.2 {
                    "" => return Err(self.err(b.m, e, "TypeError", format!("{path}() is missing the argument `{}`", p.0))),
                    "&dot_" => self.string(b, e, ".")?.c,
                    COLOR => self.string(b, e, "black")?.c,
                    other => other.to_string(),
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

    fn call(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall) -> Result<Val> {
        let m = b.m;
        if let Expr::Attribute(a) = &*c.func {
            if matches!(&*a.value, Expr::Call(s) if dotted(&s.func).as_deref() == Some("super")) {
                let class = b.func.as_ref().and_then(|f| self.method_class.get(f)).copied();
                let Some(base) = class.and_then(|k| self.classes[k].base) else {
                    return Err(self.err(m, e, "TypeError", "super() works only in a method of a derived class"));
                };
                let Some(cname) = self.find_method(base, a.attr.as_str()) else {
                    return Err(self.err(m, e, "AttributeError", format!("the base class has no method `{}`", a.attr)));
                };
                let me = val("v_self", self.class_type(class.unwrap()));
                return self.invoke(b, e, c, &cname, a.attr.as_str(), Some(me));
            }
            if let Some(path) = dotted(&c.func).and_then(|d| self.resolve_module(b, &d)) {
                if path.starts_with("kernel.") {
                    return self.kernel_call(b, e, c, &path);
                }
                if let Some((base, name)) = path.rsplit_once('.') {
                    if let Some(t) = self.module_index(base) {
                        let cname = format!("f{t}_{name}");
                        if self.funcs.contains_key(&cname) {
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
            if !c.keywords.is_empty() {
                return Err(self.err(m, e, "SyntaxError", "keyword arguments need a function called by name"));
            }
            let f = self.expr(b, &c.func)?;
            let args = self.args(b, c)?;
            return self.apply(b, e, &f, args);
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

    fn method(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, obj: Val, name: &str) -> Result<Val> {
        let m = b.m;
        let place = self.place(m, e);
        let kind = self.kind(b, e, obj.ty)?;
        if let K::Class(k) = kind {
            // A field holding a function can be called like a method.
            if self.find_method(k, name).is_none() && self.lineage(k).iter().any(|x| self.classes[*x].fields.iter().any(|f| f.0 == name)) {
                let (slot, ty) = self.field(b, e, k, &obj.c, name, false)?;
                let f = self.value(b, ty, slot);
                let args = self.args(b, c)?;
                return self.apply(b, e, &f, args);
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
        let args = self.args(b, c)?;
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
                let list = self.t.keyed("list[str]".into(), K::List(STR));
                self.unify(m, e, list, args[0].ty)?;
                Ok(self.value(b, STR, format!("py_join({o}, {}, {place})", args[0].c)))
            }
            K::Str => {
                for a in &args {
                    self.unify(m, e, STR, a.ty)?;
                }
                let a = args.first().map(|v| v.c.clone()).unwrap_or_default();
                let (ty, code) = match (name, args.len()) {
                    ("upper", 0) => (STR, format!("py_upper({o}, {place})")),
                    ("lower", 0) => (STR, format!("py_lower({o}, {place})")),
                    ("strip", 0) => (STR, format!("py_strip({o}, 3, {place})")),
                    ("lstrip", 0) => (STR, format!("py_strip({o}, 1, {place})")),
                    ("rstrip", 0) => (STR, format!("py_strip({o}, 2, {place})")),
                    ("replace", 2) => (STR, format!("py_replace({o}, {a}, {}, {place})", args[1].c)),
                    ("find", 1) => (INT, format!("py_find({o}, {a})")),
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
                    ("items", 0) => {
                        let key = self.scoped(b, e, "items");
                        let pair = self.t.tuple(format!("{key}p"), vec![k, x]);
                        let ty = self.t.keyed(key, K::List(pair));
                        let list = self.value(b, ty, format!("py_list({place})"));
                        let i = b.temp();
                        b.line(format!("for (i64 {i} = 0; {i} < ({o})->keys.len; {i}++) {{"));
                        let t = b.temp();
                        b.line(format!("List *{t} = py_list({place});"));
                        b.line(format!("py_append({t}, ({o})->keys.items[{i}], {place});"));
                        b.line(format!("py_append({t}, ({o})->vals.items[{i}], {place});"));
                        b.line(format!("py_append({}, (u64)({t}), {place});", list.c));
                        b.line("}".into());
                        Ok(list)
                    }
                    ("get", 2) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let other = self.coerce(b, e, args[1].clone(), x)?;
                        let (key, other) = (self.slot(&key), self.slot(&other));
                        let raw = self.unslot(&format!("py_dict_get_or({o}, {key}, {other}, &{kd})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("pop", 1) => {
                        let key = self.coerce(b, e, args[0].clone(), k)?;
                        let key = self.slot(&key);
                        let raw = self.unslot(&format!("py_dict_pop({o}, {key}, &{kd}, {place})"), x);
                        Ok(self.value(b, x, raw))
                    }
                    ("keys", 0) | ("values", 0) => {
                        let elem = if name == "keys" { k } else { x };
                        let field = if name == "keys" { "keys" } else { "vals" };
                        let ty = self.t.keyed(format!("listof{elem}"), K::List(elem));
                        Ok(self.value(b, ty, format!("py_list_slice(&({o})->{field}, 0, 9223372036854775807LL, {place})")))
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
    fn keys_of(&mut self, b: &mut Body, node: &Expr, list: &Val, elem: Ty, f: &Val) -> Result<(String, String)> {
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

    fn sort(&mut self, b: &mut Body, node: &Expr, list: &Val, key: Option<Val>, reverse: &str) -> Result<()> {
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

    fn builtin(&mut self, b: &mut Body, e: &Expr, c: &ast::ExprCall, name: &str) -> Result<Val> {
        let m = b.m;
        let place = self.place(m, e);
        if name == "print" {
            let args = self.args(b, c)?;
            let (mut sep, mut end) = (None, None);
            for k in &c.keywords {
                let v = self.expr(b, &k.value)?;
                self.unify(m, &k.value, STR, v.ty)?;
                match k.arg.as_ref().map(|a| a.as_str()) {
                    Some("sep") => sep = Some(v.c),
                    Some("end") => end = Some(v.c),
                    _ => return Err(self.err(m, e, "TypeError", "print() accepts only `sep` and `end`")),
                }
            }
            for (i, v) in args.into_iter().enumerate() {
                if i > 0 {
                    match &sep {
                        Some(s) => b.line(format!("con_write(({s})->data, ({s})->len);")),
                        None => b.line("con_putc(' ');".into()),
                    }
                }
                let s = self.to_str(b, e, v)?;
                b.line(format!("if ({0}) con_write(({0})->data, ({0})->len);", s.c));
            }
            match end {
                Some(s) => b.line(format!("con_write(({s})->data, ({s})->len);")),
                None => b.line("con_putc('\\n');".into()),
            }
            return Ok(val("0", NONE));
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
            let elem = self.t.var(format!("{key}e"));
            let ty = self.t.keyed(key, if name == "set" { K::Set(elem) } else { K::List(elem) });
            let list = self.value(b, ty, format!("py_list({place})"));
            let items = self.open_loop(b, &c.args[0])?;
            if items.len() != 1 {
                return Err(self.err(m, e, "TypeError", "use a comprehension to build a list from several values"));
            }
            let v = self.coerce(b, e, items[0].clone(), elem)?;
            let slot = self.slot(&v);
            if name == "set" {
                let d = self.desc(elem);
                b.line(format!("py_set_add({}, {slot}, &{d}, {place});", list.c));
            } else {
                b.line(format!("py_append({}, {slot}, {place});", list.c));
            }
            b.line("}".into());
            if name == "sorted" {
                self.sort(b, e, &list, by, &reverse)?;
            }
            return Ok(list);
        }
        if name == "set" && c.args.is_empty() {
            let key = self.scoped(b, e, "emptyset");
            let elem = self.t.var(format!("{key}e"));
            let ty = self.t.keyed(key, K::Set(elem));
            return Ok(self.value(b, ty, format!("py_list({place})")));
        }
        if matches!(name, "map" | "filter") && c.args.len() == 2 {
            // These give a list, not a lazy iterator.
            let f = self.expr(b, &c.args[0])?;
            let key = self.scoped(b, e, "map");
            let elem = self.t.var(format!("{key}e"));
            let ty = self.t.keyed(key, K::List(elem));
            let list = self.value(b, ty, format!("py_list({place})"));
            let items = self.open_loop(b, &c.args[1])?;
            let item = items[0].clone();
            let made = self.apply(b, e, &f, vec![item.clone()])?;
            if name == "map" {
                let made = self.coerce(b, e, made, elem)?;
                let slot = self.slot(&made);
                b.line(format!("py_append({}, {slot}, {place});", list.c));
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
            let K::Class(_) = self.kind(b, e, v.ty)? else {
                return Ok(val("0", BOOL));
            };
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

        let args = self.args(b, c)?;
        let (lo, hi) = match name {
            "divmod" | "pow" => (2, 2),
            "any" | "all" | "reversed" | "hex" | "bin" => (1, 1),
            "tuple" => return Err(self.err(m, e, "TypeError", "write a tuple as (a, b); tuple() is not supported")),
            "input" => (0, 1),
            "open" | "round" => (1, 2),
            "run" => (1, 1),
            "min" | "max" => (1, 16),
            "int" => (1, 2),
            "len" | "str" | "float" | "bool" | "abs" | "ord" | "chr" | "sum" => (1, 1),
            "eval" | "exec" => return Err(self.err(m, e, "SyntaxError", format!("{name}() is not supported"))),
            _ => return Err(self.err(m, e, "NameError", format!("name `{name}` is not defined (or this built-in is not supported yet)"))),
        };
        if args.len() < lo || args.len() > hi {
            return Err(self.err(m, e, "TypeError", format!("wrong number of arguments for {name}()")));
        }
        let first = args.first().cloned().unwrap_or_else(|| val("0", NONE));
        match name {
            "divmod" => {
                let q = self.binop(b, e, ast::Operator::FloorDiv, first.clone(), args[1].clone())?;
                let r = self.binop(b, e, ast::Operator::Mod, first, args[1].clone())?;
                let key = self.scoped(b, e, "divmod");
                let items = vec![q.ty, r.ty];
                let ty = self.t.tuple(key, items);
                let tuple = self.value(b, ty, format!("py_list({place})"));
                for v in [q, r] {
                    let slot = self.slot(&v);
                    b.line(format!("py_append({}, {slot}, {place});", tuple.c));
                }
                Ok(tuple)
            }
            "pow" => self.binop(b, e, ast::Operator::Pow, first, args[1].clone()),
            "hex" | "bin" => {
                let v = self.coerce(b, e, first, INT)?;
                let base = if name == "hex" { 16 } else { 2 };
                Ok(self.value(b, STR, format!("py_radix({}, {base}, {place})", v.c)))
            }
            "int" if args.len() == 2 => {
                self.unify(m, e, STR, first.ty)?;
                let base = self.coerce(b, e, args[1].clone(), INT)?;
                Ok(self.value(b, INT, format!("py_int_base({}, {}, {place})", first.c, base.c)))
            }
            "any" | "all" | "reversed" => {
                let list = self.collect(b, &c.args[0], first)?;
                let elem = match self.kind(b, e, list.ty)? {
                    K::List(x) => x,
                    K::Var => return Ok(self.later(b, e)),
                    _ => return Err(self.err(m, e, "TypeError", format!("{name}() needs something to loop over"))),
                };
                if name == "reversed" {
                    return Ok(self.value(b, list.ty, format!("py_list_step({}, 0, 0, -1, 0, {place})", list.c)));
                }
                let all = name == "all";
                let found = self.value(b, BOOL, if all { "1" } else { "0" }.to_string());
                let i = self.value(b, INT, "0".to_string());
                b.line(format!("for (; {0} < ({1})->len; {0}++) {{", i.c, list.c));
                let raw = self.unslot(&format!("({})->items[{}]", list.c, i.c), elem);
                let item = self.value(b, elem, raw);
                let truth = self.truth(&item);
                let stop = if all { format!("!{truth}") } else { truth };
                b.line(format!("if ({stop}) {{ {} = {}; break; }}", found.c, !all as u8));
                b.line("}".to_string());
                Ok(found)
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
                K::Dict(..) => self.value(b, INT, format!("({})->keys.len", first.c)),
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
                    K::Dict(..) | K::Str => self.collect(b, &c.args[0], first)?,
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
}

impl Body {
    fn new(m: usize, func: Option<String>) -> Body {
        Body {
            m,
            func,
            out: String::new(),
            local_names: HashSet::new(),
            locals: BTreeMap::new(),
            params: HashSet::new(),
            comps: Vec::new(),
            tries: Vec::new(),
            has_try: false,
            handling: Vec::new(),
            tmp: 0,
            loops: 0,
        }
    }
    fn line(&mut self, s: String) {
        self.out.push_str("    ");
        self.out.push_str(&s);
        self.out.push('\n');
    }
    fn temp(&mut self) -> String {
        self.tmp += 1;
        format!("t{}", self.tmp)
    }
}

pub const ARCHES: &[&str] = &["x86-64", "x86", "aarch64", "riscv64"];

/// Reads `kernel.cpu.arch()` and `kernel.filesys.type()`, which are build settings.
/// The architecture to build for, and whether the files live on a disk.
pub fn settings(p: &Project, host: &str, bits: Option<u32>) -> Result<(String, bool)> {
    let mut found: Vec<(&str, String, Box<Error>)> = Vec::new();
    for module in &p.modules {
        let mut table: HashMap<String, String> = HashMap::new();
        for stmt in &module.body {
            match stmt {
                Stmt::Import(i) => {
                    for a in &i.names {
                        let full = a.name.to_string();
                        match &a.asname {
                            Some(x) => {
                                table.insert(x.to_string(), full);
                            }
                            None if full.starts_with("kernel") => {
                                table.insert("kernel".into(), "kernel".into());
                            }
                            None => {}
                        }
                    }
                }
                Stmt::ImportFrom(i) if i.module.as_ref().map(|m| m.as_str()) == Some("kernel") => {
                    for a in &i.names {
                        table.insert(a.asname.as_ref().unwrap_or(&a.name).to_string(), format!("kernel.{}", a.name));
                    }
                }
                _ => {}
            }
        }
        for stmt in &module.body {
            let Stmt::Expr(x) = stmt else { continue };
            let Expr::Call(c) = &*x.value else { continue };
            let Some(path) = dotted(&c.func) else { continue };
            let (first, rest) = path.split_once('.').unwrap_or((&path, ""));
            let Some(base) = table.get(first) else { continue };
            let full = if rest.is_empty() { base.clone() } else { format!("{base}.{rest}") };
            let key = match full.as_str() {
                "kernel.cpu.arch" => "arch",
                "kernel.filesys.type" => "fs",
                _ => continue,
            };
            let value = match (c.args.len(), c.args.first().and_then(literal_str), c.keywords.is_empty()) {
                (1, Some(v), true) => v.to_string(),
                _ => return Err(module.err(stmt, "TypeError", format!("{full}() takes one fixed string, e.g. \"{}\"", if key == "arch" { "x86-64" } else { "fat32" }))),
            };
            found.push((key, value, module.err(stmt, "ValueError", "")));
        }
    }

    let mut arch = None;
    let mut fs: Option<String> = None;
    for (key, value, mut at) in found {
        if key == "arch" {
            if arch.is_some() {
                at.msg = "kernel.cpu.arch() may appear only once in the whole OS".into();
                return Err(at);
            }
            if !ARCHES.contains(&value.as_str()) {
                at.msg = format!("unknown architecture \"{value}\"; use one of {}", ARCHES.join(", "));
                return Err(at);
            }
            arch = Some(value);
        } else {
            if value != "fat32" {
                at.msg = format!("filesystem \"{value}\" is not supported yet; only \"fat32\"");
                return Err(at);
            }
            fs = Some(value);
        }
    }
    let chosen = arch.is_some();
    let mut arch = arch.unwrap_or_else(|| if host == "x86_64" { "x86-64".into() } else { host.to_string() });
    if let Some(bits) = bits {
        let width = if arch == "x86" { 32 } else { 64 };
        if bits != width {
            if !chosen && matches!(arch.as_str(), "x86-64" | "x86") {
                arch = if bits == 32 { "x86".into() } else { "x86-64".into() };
            } else {
                return Err(Box::new(Error::plain("main.py", "ValueError", format!("--{bits}bit does not match the {width}-bit architecture \"{arch}\""))));
            }
        }
    }
    if !ARCHES.contains(&arch.as_str()) {
        return Err(Box::new(Error::plain("main.py", "ValueError", format!("your computer is {arch}, which is not supported; call kernel.cpu.arch()"))));
    }
    if arch != "x86-64" && arch != "x86" {
        let disk = fs.is_some();
        if let Some(k) = p.kernel.iter().find(|k| matches!(k.as_str(), "sound" | "http" | "gui" | "mouse") || (disk && k.as_str() == "filesys")) {
            return Err(Box::new(Error::plain("main.py", "ImportError", format!("`kernel.{k}` has drivers only for x86-64, not {arch}"))));
        }
    }
    Ok((arch, fs.is_some()))
}

pub fn compile(p: &Project) -> Result<Output> {
    let mut c = Compiler {
        p,
        t: Types::new(),
        funcs: BTreeMap::new(),
        classes: Vec::new(),
        globals: BTreeMap::new(),
        errors: BTreeMap::new(),
        names: Vec::new(),
        strict: false,
        uses: BTreeSet::new(),
        strings: Vec::new(),
        descs: BTreeMap::new(),
        thunks: Vec::new(),
        defaults: BTreeMap::new(),
        method_class: HashMap::new(),
    };
    c.declare()?;
    // Repeat until nothing new is learned about types, then check everything strictly.
    for _ in 0..30 {
        let before = (c.t.changes, c.globals.len());
        c.pass()?;
        if (c.t.changes, c.globals.len()) == before {
            break;
        }
    }
    c.strict = true;
    c.pass()
}

/// `[[fill]align][+][0][width][,][.places][f|d]`, the common part of Python's format specs.
struct Spec {
    fill: u8,
    /// `<`, `>`, `^`, `=` (padding after the sign) or 0 for the value's own side.
    align: u8,
    sign: bool,
    width: u32,
    comma: bool,
    places: Option<u8>,
}

impl Spec {
    fn parse(text: &str) -> Option<Spec> {
        let mut t = text.as_bytes();
        let mut spec = Spec { fill: b' ', align: 0, sign: false, width: 0, comma: false, places: None };
        let side = |c: &u8| b"<>^".contains(c);
        if t.len() > 1 && side(&t[1]) && t[0].is_ascii() {
            (spec.fill, spec.align) = (t[0], t[1]);
            t = &t[2..];
        } else if t.first().map_or(false, side) {
            spec.align = t[0];
            t = &t[1..];
        }
        let take = |t: &mut &[u8], c: u8| t.first() == Some(&c) && { *t = &t[1..]; true };
        let digits = |t: &mut &[u8]| {
            let n = t.iter().take_while(|c| c.is_ascii_digit()).count();
            let value = std::str::from_utf8(&t[..n]).ok()?.parse::<u32>().ok();
            *t = &t[n..];
            value
        };
        spec.sign = take(&mut t, b'+');
        if take(&mut t, b'0') && spec.align == 0 {
            (spec.fill, spec.align) = (b'0', b'=');
        }
        spec.width = digits(&mut t).unwrap_or(0);
        spec.comma = take(&mut t, b',');
        if take(&mut t, b'.') {
            spec.places = Some(u8::try_from(digits(&mut t)?).ok().filter(|p| *p <= 15)?);
            if !take(&mut t, b'f') {
                return None;
            }
        } else {
            take(&mut t, b'd');
        }
        (t.is_empty() && spec.width <= 1000).then_some(spec)
    }
}
