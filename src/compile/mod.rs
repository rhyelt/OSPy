//! Type-checks the Python subset and turns each module into C.

use crate::error::{Error, Result};
use crate::project::{Module, Project};
use crate::types::*;
use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

mod assign;
mod builtins;
mod calls;
mod declare;
mod decorators;
mod expr;
mod format;
mod functions;
mod kernel;
mod lazy;
mod methods;
mod scan;
mod settings;
mod stmt;
use format::Spec;
use scan::*;
pub use lazy::rewrite;
pub use settings::settings;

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
    ("StopIteration", "Exception"),
];

#[derive(Clone)]
struct Func {
    params: Vec<(String, Ty)>,
    ret: Ty,
    /// For the last parameters, the hidden global holding each default value.
    defaults: Vec<(String, Ty)>,
    /// There is a `*args` parameter, a list of the extra arguments, after the plain ones.
    star: bool,
    /// The last parameter is `**kwargs`: a dict of the other keyword arguments.
    kw: bool,
}

struct Class {
    module: usize,
    name: String,
    /// Its own fields, in the order they were first seen.
    fields: Vec<(String, Ty)>,
    bases: Vec<usize>,
    /// This class and its ancestors, in the order methods are looked up.
    mro: Vec<usize>,
    family: std::rc::Rc<[usize]>,
    /// Variables of the class itself, held in a global. One that objects set, or
    /// that the family defines more than once, is copied into each new object.
    vars: Vec<(String, Ty, bool)>,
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
    /// Where each line of each module begins.
    line_starts: Vec<Vec<usize>>,
    method_class: HashMap<String, usize>,
    /// Inherited classmethods: the class, the file and name of the class that
    /// has it, the method and the C name of this class's compiling of it.
    borrowed: Vec<(usize, usize, String, ast::StmtFunctionDef, String)>,
    /// Class variables a subclass has only because it sets them.
    inherited: HashSet<(usize, String)>,
    /// Numbers the functions that have no name of their own in C.
    anon: usize,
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
    /// For each loop being written: where `break` goes when it has an `else`.
    breaks: Vec<Option<String>>,
    /// What `return` gives back.
    ret: Ty,
    /// Locals that inner functions use: each lives in a small block both can reach.
    cells: BTreeSet<String>,
    /// The cells this function was handed by the one around it, in order.
    captured: Vec<String>,
    /// How many defaults come before those cells.
    ndefaults: usize,
    /// In a generator, the types of what it yields, is sent and returns.
    yields: Option<(Ty, Ty, Ty)>,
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

/// The methods with two underscores that something here calls.
const SPECIAL: &str = "__init__ __str__ __repr__ __eq__ __lt__ __le__ __gt__ __ge__ __add__ __sub__ __mul__ __truediv__ \
__floordiv__ __mod__ __pow__ __neg__ __len__ __bool__ __getitem__ __setitem__ __contains__ __hash__ __iter__ __next__ __radd__ __rsub__ __rmul__ __rtruediv__ __rfloordiv__ __rmod__ __rpow__";

/// C name of a method. The class name's length keeps every pair distinct.
fn method(m: usize, class: &str, name: &str) -> String {
    format!("m{m}_{}{class}_{name}", class.len())
}

fn is_none(e: &Expr) -> bool {
    matches!(e, Expr::Constant(c) if c.value == ast::Constant::None)
}

impl<'a> Compiler<'a> {
    pub(super) fn m(&self, i: usize) -> &'a Module {
        &self.p.modules[i]
    }

    pub(super) fn module_index(&self, name: &str) -> Option<usize> {
        self.p.modules.iter().position(|m| m.name == name)
    }

    pub(super) fn err(&self, m: usize, node: &impl Ranged, kind: &'static str, msg: impl Into<String>) -> Box<Error> {
        self.m(m).err(node, kind, msg)
    }

    pub(super) fn place(&self, m: usize, node: &impl Ranged) -> String {
        // Every checked operation asks for this, so the line is looked up, not counted.
        let line = self.line_starts[m].partition_point(|&start| start <= offset(node));
        format!("{}, {line}", c_string(&self.m(m).file))
    }

    pub(super) fn key(&self, m: usize, node: &impl Ranged, tag: &str) -> String {
        format!("{m}:{}:{}:{tag}", offset(node), u32::from(node.range().end()))
    }

    /// The C name of a method, looked up in a class and then its bases.
    pub(super) fn find_method(&self, class: usize, name: &str) -> Option<String> {
        self.classes[class].mro.iter().find_map(|c| self.classes[*c].methods.get(name)).cloned()
    }

    /// Works out, once, the classes whose fields an object of each class holds, in
    /// layout order. Where a class has two bases, everything connected to it shares
    /// one layout, so that any of those objects can stand in for any other.
    pub(super) fn group_classes(&mut self) {
        // Each class points towards the one that stands for its group.
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        let mut up: Vec<usize> = (0..self.classes.len()).collect();
        for (i, class) in self.classes.iter().enumerate() {
            for base in &class.bases {
                let (x, y) = (root(&mut up, i), root(&mut up, *base));
                up[x] = y;
            }
        }
        let mut members = vec![Vec::new(); up.len()];
        let mut shared = vec![false; up.len()];
        for i in 0..up.len() {
            let r = root(&mut up, i);
            members[r].push(i);
            shared[r] |= self.classes[i].bases.len() > 1;
        }
        for i in 0..up.len() {
            let r = root(&mut up, i);
            let family = if shared[r] { members[r].clone() } else { self.classes[i].mro.iter().rev().copied().collect() };
            self.classes[i].family = family.into();
        }
    }

    // ----- one whole pass over the program -----

    pub(super) fn pass(&mut self) -> Result<Output> {
        self.strings.clear();
        self.descs.clear();
        self.thunks.clear();
        self.anon = 0;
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
                        let cname = format!("f{m}_{}", f.name);
                        code.push_str(&self.function(m, cname.clone(), f)?);
                        if !f.decorator_list.is_empty() {
                            let value = self.function_value(&mut top, &cname);
                            self.decorate(&mut top, f, value)?;
                        }
                    }
                    Stmt::ClassDef(c) => {
                        for s in &c.body {
                            if let Stmt::Assign(_) | Stmt::AnnAssign(_) = s {
                                self.class_body(&mut top, c.name.as_str(), s)?;
                            }
                            if let Stmt::FunctionDef(f) = s {
                                let cname = method(m, c.name.as_str(), f.name.as_str());
                                self.set_defaults(&mut top, &cname, f)?;
                                code.push_str(&self.function(m, cname, f)?);
                                let copies: Vec<String> = self.borrowed.iter().filter(|x| x.1 == m && x.2 == c.name.as_str() && x.3.name == f.name).map(|x| x.4.clone()).collect();
                                for copy in copies {
                                    self.set_defaults(&mut top, &copy, f)?;
                                    code.push_str(&self.function(m, copy, f)?);
                                }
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
            for &up in self.classes[c].family.clone().iter() {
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

    pub(super) fn params(&self, f: &Func) -> String {
        if f.params.is_empty() {
            "void".into()
        } else {
            f.params.iter().map(|(n, t)| format!("{} v_{n}", self.t.c(*t))).collect::<Vec<_>>().join(", ")
        }
    }

    /// The runtime description of a type, used to print and compare values.
    pub(super) fn desc(&mut self, ty: Ty) -> String {
        let (mut a, mut b, mut name, mut to_str, mut items) = (None, None, None, None, Vec::new());
        let mut to_repr = None;
        let mut hooks = String::new();
        let (kind, id) = match self.t.kind(ty) {
            K::Float => ("D_FLOAT", "d_FLOAT".to_string()),
            K::Bool => ("D_BOOL", "d_BOOL".into()),
            K::Str => ("D_STR", "d_STR".into()),
            K::None => ("D_NONE", "d_NONE".into()),
            K::Opt(e) => {
                let e = self.desc(e);
                let id = format!("d_O{e}");
                a = Some(e);
                ("D_OPT", id)
            }
            K::Func(_) | K::Gen(..) => ("D_FUNC", "d_FUNC".into()),
            K::List(e) => {
                let (kind, tag) = if self.t.starred.contains(&self.t.find(ty)) { ("D_STAR", "A") } else { ("D_LIST", "L") };
                let e = self.desc(e);
                let id = format!("d_{tag}{e}");
                a = Some(e);
                (kind, id)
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
                to_repr = self.find_method(c, "__repr__");
                to_str = self.find_method(c, "__str__").or_else(|| to_repr.clone());
                name = Some(self.classes[c].name.clone());
                for (method, kind) in [("__eq__", "_Bool (*)(void *, void *)"), ("__lt__", "_Bool (*)(void *, void *)"), ("__bool__", "_Bool (*)(void *)"), ("__len__", "i64 (*)(void *)"), ("__hash__", "i64 (*)(void *)")] {
                    hooks += &self.find_method(c, method).map_or(", 0".into(), |f| format!(", ({kind}){f}"));
                }
                ("D_OBJ", format!("d_c{c}"))
            }
            _ => ("D_INT", "d_INT".into()),
        };
        if !self.descs.contains_key(&id) {
            let r = |x: &Option<String>| x.as_ref().map_or("0".into(), |v| format!("&{v}"));
            let cast = to_str.map_or("0".into(), |f| format!("(const Str *(*)(void *)){f}"));
            let name = name.map_or("0".into(), |n| c_string(&n));
            let show = to_repr.map_or("0".into(), |f| format!("(const Str *(*)(void *)){f}"));
            let (list, count) = if items.is_empty() {
                (String::new(), "0, 0".to_string())
            } else {
                let refs: Vec<String> = items.iter().map(|d| format!("&{d}")).collect();
                (format!("static const Desc *const items_{id}[] = {{{}}};\n", refs.join(", ")), format!("items_{id}, {}", items.len()))
            };
            let body = format!("{list}const Desc {id} = {{{kind}, {}, {}, {name}, {cast}, {count}, {show}{hooks}}};\n", r(&a), r(&b));
            self.descs.insert(id.clone(), body);
        }
        id
    }

    /// Default values are computed once, where the function is defined.
    pub(super) fn set_defaults(&mut self, top: &mut Body, cname: &str, f: &ast::StmtFunctionDef) -> Result<()> {
        let slots = self.funcs[cname].defaults.clone();
        for (p, (slot, ty)) in f.args.args.iter().filter(|p| p.default.is_some()).zip(slots) {
            let e = p.default.as_deref().unwrap();
            let v = self.raw(top, e)?;
            let v = self.coerce(top, e, v, ty)?;
            top.line(format!("{slot} = {};", v.c));
        }
        Ok(())
    }

    // ----- type helpers -----

    pub(super) fn unify(&mut self, m: usize, node: &impl Ranged, want: Ty, got: Ty) -> Result<()> {
        if self.t.unify(want, got) {
            Ok(())
        } else {
            Err(self.err(m, node, "TypeError", format!("expected {}, got {}", self.t.name(want), self.t.name(got))))
        }
    }

    /// Makes a value fit a slot of type `want`, turning int into float if needed.
    pub(super) fn coerce(&mut self, b: &mut Body, node: &impl Ranged, v: Val, want: Ty) -> Result<Val> {
        if self.t.kind(v.ty) == K::None && (matches!(self.t.kind(want), K::None | K::Class(_)) || self.t.optional(want)) {
            return Ok(val("0", want));
        }
        match (self.t.kind(want), self.t.kind(v.ty)) {
            (K::Opt(to), K::Opt(from)) => {
                self.unify(b.m, node, to, from)?;
                return Ok(val(v.c, want));
            }
            (K::Opt(inner), kind) if kind != K::None => {
                let v = self.coerce(b, node, v, inner)?;
                if self.t.is_pointer(inner) {
                    return Ok(val(v.c, want));
                }
                let (slot, place) = (self.slot(&v), self.place(b.m, node));
                return Ok(self.value(b, want, format!("py_box({slot}, {place})")));
            }
            (kind, K::Opt(_)) if kind != K::Var => {
                let v = self.unwrap(b, node, v);
                return self.coerce(b, node, v, want);
            }
            _ => {}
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

    /// The value inside an optional one, raising TypeError if it is `None`.
    pub(super) fn unwrap(&mut self, b: &mut Body, node: &impl Ranged, v: Val) -> Val {
        let K::Opt(inner) = self.t.kind(v.ty) else { return v };
        if self.t.kind(inner) == K::Var {
            return val("0", inner);
        }
        let some = format!("py_some({}, {})", v.c, self.place(b.m, node));
        let c = if self.t.is_pointer(inner) { some } else { self.unslot(&format!("*(u64 *){some}"), inner) };
        self.value(b, inner, c)
    }

    /// A new, empty list (which is also how a set is stored) of the named type.
    pub(super) fn new_list(&mut self, b: &mut Body, node: &impl Ranged, key: String, set: bool) -> (Val, Ty) {
        let elem = self.t.var(format!("{key}e"));
        let ty = self.t.keyed(key, if set { K::Set(elem) } else { K::List(elem) });
        let place = self.place(b.m, node);
        (self.value(b, ty, format!("py_list({place})")), elem)
    }

    /// Converts a value to the container's element type and adds it.
    pub(super) fn push(&mut self, b: &mut Body, node: &impl Ranged, at: &impl Ranged, to: &str, v: Val, elem: Ty, set: bool) -> Result<()> {
        let v = self.coerce(b, at, v, elem)?;
        let place = self.place(b.m, node);
        if set {
            let (d, slot) = (self.desc(elem), self.slot(&v));
            b.line(format!("py_set_add({to}, {slot}, &{d}, {place});"));
        } else {
            let slot = self.slot(&v);
            b.line(format!("py_append({to}, {slot}, {place});"));
        }
        Ok(())
    }

    /// The kind of a value that an operation depends on. Not knowing it yet is
    /// fine on the early passes and an error on the last one.
    pub(super) fn kind(&mut self, b: &Body, node: &impl Ranged, ty: Ty) -> Result<K> {
        let k = self.t.kind(ty);
        if k == K::Var && self.strict {
            return Err(self.err(b.m, node, "TypeError", "cannot work out the type here; add a type hint"));
        }
        Ok(k)
    }

    pub(super) fn later(&mut self, b: &Body, node: &impl Ranged) -> Val {
        let key = self.key(b.m, node, "later");
        let key = format!("{}{key}", b.func.as_deref().unwrap_or(""));
        val("0", self.t.var(key))
    }

    pub(super) fn slot(&self, v: &Val) -> String {
        match self.t.kind(v.ty) {
            K::Float => format!("py_f2s({})", v.c),
            _ => format!("(u64)({})", v.c),
        }
    }

    pub(super) fn unslot(&self, raw: &str, ty: Ty) -> String {
        match self.t.kind(ty) {
            K::Float => format!("py_s2f({raw})"),
            _ => format!("({})({raw})", self.t.c(ty)),
        }
    }

    pub(super) fn value(&mut self, b: &mut Body, ty: Ty, c: String) -> Val {
        let t = b.temp();
        b.line(format!("{} {t} = {c};", self.t.c(ty)));
        val(t, ty)
    }

    pub(super) fn truth(&self, v: &Val) -> String {
        match self.t.kind(v.ty) {
            K::Str | K::List(_) | K::Set(_) | K::Tuple(_) => format!("(({})->len != 0)", v.c),
            K::Dict(..) | K::View(..) => format!("(({})->keys.len != 0)", v.c),
            K::None => "0".into(),
            K::Class(c) if self.has_method(c, &["__bool__", "__len__"]) => format!("py_true({})", v.c),
            K::Class(_) => format!("(({}) != 0)", v.c),
            K::Opt(inner) => {
                let held = match self.t.kind(inner) {
                    K::Float => format!("(py_s2f(*{}) != 0)", v.c),
                    K::Int | K::Bool => format!("(*{} != 0)", v.c),
                    _ => self.truth(&val(v.c.clone(), inner)),
                };
                format!("(({}) != 0 && {held})", v.c)
            }
            K::File | K::Func(_) | K::Gen(..) => "1".into(),
            _ => format!("(({}) != 0)", v.c),
        }
    }

    /// Code for an expression used only as true or false; `and`/`or` may mix types here.
    pub(super) fn condition(&mut self, b: &mut Body, e: &Expr) -> Result<String> {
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
                let v = self.raw(b, e)?;
                Ok(self.truth(&v))
            }
        }
    }

    pub(super) fn string(&mut self, b: &Body, node: &impl Ranged, s: &str) -> Result<Val> {
        if !s.is_ascii() {
            return Err(self.err(b.m, node, "ValueError", "only ASCII text can be shown on the screen yet"));
        }
        let name = format!("lit{}", self.strings.len());
        self.strings.push(format!("static const Str {name} = {{{}, {}}};\n", s.len(), c_string(s)));
        Ok(val(format!("&{name}"), STR))
    }

    pub(super) fn to_str(&mut self, b: &mut Body, node: &impl Ranged, v: Val) -> Result<Val> {
        let place = self.place(b.m, node);
        match self.kind(b, node, v.ty)? {
            K::Str | K::Var => Ok(val(v.c, STR)),
            K::File => Err(self.err(b.m, node, "TypeError", "cannot turn a file into text")),
            K::View(_, _, which) => {
                let place_of = Expr::Constant(ast::ExprConstant { range: node.range(), value: ast::Constant::None, kind: None });
                let list = self.collect(b, &place_of, v)?;
                let text = self.to_str(b, node, list)?;
                let open = self.string(b, node, &format!("dict_{}(", VIEWS[which as usize]))?;
                let close = self.string(b, node, ")")?;
                Ok(self.value(b, STR, format!("py_cat((const Str *const[]){{{}, {}, {}}}, 3, {place})", open.c, text.c, close.c)))
            }
            _ => {
                let d = self.desc(v.ty);
                let slot = self.slot(&v);
                Ok(self.value(b, STR, format!("py_repr({slot}, &{d}, {place})")))
            }
        }
    }
}

impl Body {
    pub(super) fn new(m: usize, func: Option<String>) -> Body {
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
            breaks: Vec::new(),
            ret: NONE,
            cells: BTreeSet::new(),
            captured: Vec::new(),
            ndefaults: 0,
            yields: None,
        }
    }
    pub(super) fn line(&mut self, s: String) {
        self.out.push_str("    ");
        self.out.push_str(&s);
        self.out.push('\n');
    }
    pub(super) fn temp(&mut self) -> String {
        self.tmp += 1;
        format!("t{}", self.tmp)
    }
}

pub const ARCHES: &[&str] = &["x86-64", "x86", "aarch64", "riscv64", "arm", "riscv32"];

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
        method_class: HashMap::new(), inherited: HashSet::new(), borrowed: Vec::new(),
        line_starts: p.modules.iter().map(|m| std::iter::once(0).chain(m.src.match_indices('\n').map(|(i, _)| i + 1)).collect()).collect(),
        anon: 0,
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
