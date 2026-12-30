//! Static types, solved by unification.

use std::collections::HashMap;

pub type Ty = usize;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum K {
    Var,
    Int,
    Float,
    Bool,
    Str,
    None,
    File,
    List(Ty),
    Dict(Ty, Ty),
    Class(usize),
    Tuple(usize),
    Set(Ty),
    Func(usize),
}

pub const INT: Ty = 0;
pub const FLOAT: Ty = 1;
pub const BOOL: Ty = 2;
pub const STR: Ty = 3;
pub const NONE: Ty = 4;
pub const FILE: Ty = 5;

pub struct Types {
    nodes: Vec<(Ty, K)>,
    keyed: HashMap<String, Ty>,
    pub class_names: Vec<String>,
    pub class_base: Vec<Option<usize>>,
    /// Element types of each tuple type.
    pub tuples: Vec<Vec<Ty>>,
    /// Parameter and result types of each function type.
    pub funcs: Vec<(Vec<Ty>, Ty)>,
    /// Bumped whenever something new is learned.
    pub changes: usize,
}

impl Types {
    pub fn new() -> Types {
        let base = [K::Int, K::Float, K::Bool, K::Str, K::None, K::File];
        Types { nodes: base.into_iter().enumerate().collect(), keyed: HashMap::new(), class_names: Vec::new(), class_base: Vec::new(), tuples: Vec::new(), funcs: Vec::new(), changes: 0 }
    }
    pub fn add(&mut self, k: K) -> Ty {
        let id = self.nodes.len();
        self.nodes.push((id, k));
        id
    }
    /// The same type every time it is asked for with the same key.
    pub fn keyed(&mut self, key: String, k: K) -> Ty {
        if let Some(t) = self.keyed.get(&key) {
            return *t;
        }
        let t = self.add(k);
        self.keyed.insert(key, t);
        t
    }
    pub fn var(&mut self, key: String) -> Ty {
        self.keyed(key, K::Var)
    }
    pub fn tuple(&mut self, key: String, items: Vec<Ty>) -> Ty {
        if let Some(t) = self.keyed.get(&key) {
            return *t;
        }
        self.tuples.push(items);
        let id = self.tuples.len() - 1;
        self.keyed(key, K::Tuple(id))
    }
    pub fn func(&mut self, key: String, params: Vec<Ty>, ret: Ty) -> Ty {
        if let Some(t) = self.keyed.get(&key) {
            return *t;
        }
        self.funcs.push((params, ret));
        let id = self.funcs.len() - 1;
        self.keyed(key, K::Func(id))
    }
    /// Whether class `c` is `base` or derives from it.
    pub fn is_sub(&self, mut c: usize, base: usize) -> bool {
        for _ in 0..100 {
            if c == base {
                return true;
            }
            match self.class_base[c] {
                Some(up) => c = up,
                None => break,
            }
        }
        false
    }
    fn parts(&self, t: Ty) -> Vec<Ty> {
        match self.nodes[t].1 {
            K::List(e) | K::Set(e) => vec![e],
            K::Dict(k, v) => vec![k, v],
            K::Tuple(i) => self.tuples[i].clone(),
            K::Func(i) => self.funcs[i].0.iter().copied().chain([self.funcs[i].1]).collect(),
            _ => Vec::new(),
        }
    }
    pub fn find(&self, mut t: Ty) -> Ty {
        while self.nodes[t].0 != t {
            t = self.nodes[t].0;
        }
        t
    }
    pub fn kind(&self, t: Ty) -> K {
        self.nodes[self.find(t)].1
    }
    fn contains(&self, hay: Ty, var: Ty, depth: usize) -> bool {
        let hay = self.find(hay);
        depth > 20
            || hay == var
            || self.parts(hay).into_iter().any(|p| self.contains(p, var, depth + 1))
    }
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.find(a), self.find(b));
        if a == b {
            return true;
        }
        match (self.nodes[a].1, self.nodes[b].1) {
            (K::Var, _) => self.link(a, b),
            (_, K::Var) => self.link(b, a),
            (K::List(x), K::List(y)) => self.unify(x, y),
            (K::Set(x), K::Set(y)) => self.unify(x, y),
            (K::Dict(k1, v1), K::Dict(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
            (K::Tuple(_), K::Tuple(_)) | (K::Func(_), K::Func(_)) => {
                let (x, y) = (self.parts(a), self.parts(b));
                x.len() == y.len() && x.into_iter().zip(y).all(|(x, y)| self.unify(x, y))
            }
            (x, y) => x == y,
        }
    }
    fn link(&mut self, var: Ty, to: Ty) -> bool {
        if self.contains(to, var, 0) {
            return false;
        }
        self.nodes[var].0 = to;
        self.changes += 1;
        true
    }
    pub fn name(&self, t: Ty) -> String {
        match self.kind(t) {
            K::Var => "unknown".into(),
            K::Int => "int".into(),
            K::Float => "float".into(),
            K::Bool => "bool".into(),
            K::Str => "str".into(),
            K::None => "None".into(),
            K::File => "file".into(),
            K::List(e) => format!("list[{}]", self.name(e)),
            K::Dict(k, v) => format!("dict[{}, {}]", self.name(k), self.name(v)),
            K::Class(c) => self.class_names[c].clone(),
            K::Set(e) => format!("set[{}]", self.name(e)),
            K::Tuple(i) => format!("tuple[{}]", self.tuples[i].iter().map(|t| self.name(*t)).collect::<Vec<_>>().join(", ")),
            K::Func(_) => "function".into(),
        }
    }
    pub fn c(&self, t: Ty) -> String {
        match self.kind(t) {
            K::Float => "double".into(),
            K::Bool => "_Bool".into(),
            K::Str => "const Str *".into(),
            K::File => "File *".into(),
            K::List(_) | K::Set(_) | K::Tuple(_) => "List *".into(),
            K::Func(_) => "Closure *".into(),
            K::Dict(..) => "Dict *".into(),
            K::Class(c) => format!("struct C{c} *"),
            _ => "i64".into(),
        }
    }
    pub fn is_pointer(&self, t: Ty) -> bool {
        matches!(self.kind(t), K::Str | K::File | K::List(_) | K::Dict(..) | K::Class(_) | K::Set(_) | K::Tuple(_) | K::Func(_))
    }
}
