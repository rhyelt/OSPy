//! Static types, solved by unification.

use std::collections::{HashMap, HashSet};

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
    Gen(Ty),
    /// A value of the inner type, or `None`.
    Opt(Ty),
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
    /// Each class followed by everything it inherits from, in lookup order.
    pub class_mro: Vec<Vec<usize>>,
    /// Element types of each tuple type.
    pub tuples: Vec<Vec<Ty>>,
    /// Parameter and result types of each function type.
    pub funcs: Vec<(Vec<Ty>, Ty)>,
    /// How many of each function type's last parameters may be left out. Their
    /// defaults are in the closure, the last parameter's first.
    pub optional: Vec<usize>,
    /// The function types whose count has been given.
    pub optional_set: HashSet<usize>,
    /// Class types that were worked out from values, and may still move to a base class.
    soft: HashSet<Ty>,
    /// Bumped whenever something new is learned.
    pub changes: usize,
}

impl Types {
    pub fn new() -> Types {
        let base = [K::Int, K::Float, K::Bool, K::Str, K::None, K::File];
        Types { nodes: base.into_iter().enumerate().collect(), keyed: HashMap::new(), class_names: Vec::new(), class_mro: Vec::new(), tuples: Vec::new(), funcs: Vec::new(), optional: Vec::new(), optional_set: HashSet::new(), soft: HashSet::new(), changes: 0 }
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
        self.optional.push(0);
        let id = self.funcs.len() - 1;
        self.keyed(key, K::Func(id))
    }
    /// Whether class `c` is `base` or derives from it.
    pub fn is_sub(&self, c: usize, base: usize) -> bool {
        c == base || self.class_mro[c].contains(&base)
    }
    /// An object of class `c` goes where a `t` is expected to hold objects.
    pub fn hold(&mut self, t: Ty, c: usize) {
        let root = self.find(t);
        match self.nodes[root].1 {
            K::Opt(inner) => self.hold(inner, c),
            K::Var => {
                let node = self.add(K::Class(c));
                self.soft.insert(node);
                self.link(root, node);
            }
            K::Class(held) if self.soft.contains(&root) && !self.is_sub(c, held) => {
                if let Some(&base) = self.class_mro[held].iter().find(|base| self.is_sub(c, **base)) {
                    self.nodes[root].1 = K::Class(base);
                    self.changes += 1;
                }
            }
            _ => {}
        }
    }
    fn parts(&self, t: Ty) -> Vec<Ty> {
        match self.nodes[t].1 {
            K::List(e) | K::Set(e) | K::Gen(e) | K::Opt(e) => vec![e],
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
        match self.nodes[self.find(t)].1 {
            // An object can be None already.
            K::Opt(inner) => match self.kind(inner) {
                k @ K::Class(_) => k,
                _ => self.nodes[self.find(t)].1,
            },
            k => k,
        }
    }
    /// Lets the slot `t` hold `None` too. False for a type that is fixed.
    pub fn optional(&mut self, t: Ty) -> bool {
        match self.kind(t) {
            K::Opt(_) | K::Class(_) => true,
            K::None => false,
            _ if t <= FILE => false,
            kind => {
                let inner = if self.nodes[t].0 == t { self.add(kind) } else { self.find(t) };
                let opt = self.add(K::Opt(inner));
                self.nodes[t].0 = opt;
                self.changes += 1;
                true
            }
        }
    }
    fn contains(&self, hay: Ty, var: Ty, depth: usize) -> bool {
        let hay = self.find(hay);
        depth > 20
            || hay == var
            || self.parts(hay).into_iter().any(|p| self.contains(p, var, depth + 1))
    }
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (slot_a, slot_b) = (a, b);
        let (a, b) = (self.find(a), self.find(b));
        if a == b {
            return true;
        }
        match (self.nodes[a].1, self.nodes[b].1) {
            (K::Var, _) => self.link(a, b),
            (_, K::Var) => self.link(b, a),
            (K::Opt(x), K::Opt(y)) => self.unify(x, y),
            (K::Opt(_), K::None) | (K::None, K::Opt(_)) => true,
            // The other side learns that it can be None as well, where it may.
            (K::Opt(x), _) => {
                self.optional(slot_b);
                let other = match self.kind(slot_b) {
                    K::Opt(y) => y,
                    _ => slot_b,
                };
                self.unify(x, other)
            }
            (_, K::Opt(_)) => self.unify(slot_b, slot_a),
            (K::List(x), K::List(y)) => self.unify(x, y),
            (K::Set(x), K::Set(y)) | (K::Gen(x), K::Gen(y)) => self.unify(x, y),
            (K::Dict(k1, v1), K::Dict(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
            (K::Tuple(_), K::Tuple(_)) | (K::Func(_), K::Func(_)) => {
                if let (K::Func(i), K::Func(j)) = (self.nodes[a].1, self.nodes[b].1) {
                    let least = self.optional[i].min(self.optional[j]);
                    (self.optional[i], self.optional[j]) = (least, least);
                }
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
            K::Gen(_) => "generator".into(),
            K::Opt(e) => format!("Optional[{}]", self.name(e)),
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
            K::Gen(_) => "Gen *".into(),
            K::Opt(e) if matches!(self.kind(e), K::Int | K::Float | K::Bool | K::Var | K::None) => "u64 *".into(),
            K::Opt(e) => self.c(e),
            K::Dict(..) => "Dict *".into(),
            K::Class(c) => format!("struct C{c} *"),
            _ => "i64".into(),
        }
    }
    pub fn is_pointer(&self, t: Ty) -> bool {
        matches!(self.kind(t), K::Str | K::File | K::List(_) | K::Dict(..) | K::Class(_) | K::Set(_) | K::Tuple(_) | K::Func(_) | K::Gen(_) | K::Opt(_))
    }
}
