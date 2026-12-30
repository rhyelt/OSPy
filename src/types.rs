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
    /// Bumped whenever something new is learned.
    pub changes: usize,
}

impl Types {
    pub fn new() -> Types {
        let base = [K::Int, K::Float, K::Bool, K::Str, K::None, K::File];
        Types { nodes: base.into_iter().enumerate().collect(), keyed: HashMap::new(), class_names: Vec::new(), changes: 0 }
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
            || match self.nodes[hay].1 {
                K::List(e) => self.contains(e, var, depth + 1),
                K::Dict(k, v) => self.contains(k, var, depth + 1) || self.contains(v, var, depth + 1),
                _ => false,
            }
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
            (K::Dict(k1, v1), K::Dict(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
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
        }
    }
    pub fn c(&self, t: Ty) -> String {
        match self.kind(t) {
            K::Float => "double".into(),
            K::Bool => "_Bool".into(),
            K::Str => "const Str *".into(),
            K::File => "File *".into(),
            K::List(_) => "List *".into(),
            K::Dict(..) => "Dict *".into(),
            K::Class(c) => format!("struct C{c} *"),
            _ => "i64".into(),
        }
    }
    pub fn is_pointer(&self, t: Ty) -> bool {
        matches!(self.kind(t), K::Str | K::File | K::List(_) | K::Dict(..) | K::Class(_))
    }
}
