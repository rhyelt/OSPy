//! `map`, `filter`, `zip`, `enumerate` and generator expressions become small
//! generator functions wherever the difference can be seen, before anything else
//! runs. So does a comprehension whose lambdas must all see its last value.

use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use rustpython_parser::text_size::TextRange;
use rustpython_parser::Parse;
use std::collections::{BTreeSet, HashSet};

use super::scan::{lambda_names, target_names};
use crate::project::Module;

pub fn rewrite(modules: &mut [Module]) {
    super::decorators::rewrite(modules);
    let mut count = 0;
    for module in modules {
        // A function of the same name hides the built-in.
        let own: HashSet<String> = module.body.iter().filter_map(|s| s.as_function_def_stmt().map(|f| f.name.to_string())).collect();
        let mut made = Lazy { own, count: &mut count, top: Vec::new() };
        made.block(&mut module.body, false);
        module.body.splice(0..0, made.top);
    }
}

struct Lazy<'a> {
    own: HashSet<String>,
    count: &'a mut usize,
    /// Functions for code outside any function, where every name is global.
    top: Vec<Stmt>,
}

impl Lazy<'_> {
    fn block(&mut self, body: &mut Vec<Stmt>, inside: bool) {
        let mut i = 0;
        while i < body.len() {
            let mut defs = Vec::new();
            match &mut body[i] {
                Stmt::Assign(a) => self.expr(&mut a.value, Use::Kept, &mut defs),
                Stmt::AnnAssign(a) => a.value.iter_mut().for_each(|v| self.expr(v, Use::Kept, &mut defs)),
                Stmt::Return(r) => r.value.iter_mut().for_each(|v| self.expr(v, Use::Kept, &mut defs)),
                Stmt::Expr(e) => self.expr(&mut e.value, Use::Kept, &mut defs),
                Stmt::AugAssign(a) => self.expr(&mut a.value, Use::Consumed, &mut defs),
                Stmt::If(s) => self.expr(&mut s.test, Use::Kept, &mut defs),
                Stmt::While(s) => self.expr(&mut s.test, Use::Kept, &mut defs),
                Stmt::Assert(s) => self.expr(&mut s.test, Use::Kept, &mut defs),
                Stmt::For(s) => self.expr(&mut s.iter, Use::Looped, &mut defs),
                _ => {}
            }
            if inside {
                let n = defs.len();
                body.splice(i..i, defs);
                i += n;
            } else {
                self.top.extend(defs);
            }
            match &mut body[i] {
                Stmt::FunctionDef(f) => self.block(&mut f.body, true),
                Stmt::ClassDef(c) => self.block(&mut c.body, false),
                Stmt::If(s) => {
                    self.block(&mut s.body, inside);
                    self.block(&mut s.orelse, inside);
                }
                Stmt::For(s) => {
                    self.block(&mut s.body, inside);
                    self.block(&mut s.orelse, inside);
                }
                Stmt::While(s) => {
                    self.block(&mut s.body, inside);
                    self.block(&mut s.orelse, inside);
                }
                Stmt::With(s) => self.block(&mut s.body, inside),
                Stmt::Try(s) => {
                    self.block(&mut s.body, inside);
                    for h in &mut s.handlers {
                        let ast::ExceptHandler::ExceptHandler(h) = h;
                        self.block(&mut h.body, inside);
                    }
                    self.block(&mut s.orelse, inside);
                    self.block(&mut s.finalbody, inside);
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Rewrites what is inside `e`, then `e` itself. What the insides of lambdas
    /// and comprehensions name is not visible out here, so they are left alone.
    fn expr(&mut self, e: &mut Expr, used: Use, defs: &mut Vec<Stmt>) {
        match e {
            // A lambda that needs a lazy part becomes a function, where one can be made.
            Expr::Lambda(l) => {
                if l.args.vararg.is_some() || l.args.kwarg.is_some() || self.needs(&l.body) {
                    if let Some((def, value)) = self.named(l) {
                        *e = value;
                        defs.push(def);
                    }
                }
                return;
            }
            Expr::Call(c) => {
                self.expr(&mut c.func, Use::Kept, defs);
                let (called, method) = match &*c.func {
                    Expr::Name(n) if !self.own.contains(n.id.as_str()) => (n.id.to_string(), false),
                    Expr::Attribute(a) => (a.attr.to_string(), true),
                    _ => (String::new(), false),
                };
                for a in c.args.iter_mut().chain(c.keywords.iter_mut().map(|k| &mut k.value)) {
                    // These take every item before they do anything else.
                    let all = if method {
                        matches!(called.as_str(), "join" | "extend" | "update")
                    } else {
                        matches!(called.as_str(), "list" | "sorted" | "set" | "sum" | "min" | "max" | "dict" | "tuple")
                            || matches!(called.as_str(), "any" | "all") && a.is_generator_exp_expr()
                    };
                    self.expr(a, if all { Use::Consumed } else { Use::Kept }, defs);
                }
            }
            Expr::GeneratorExp(g) => g.generators.iter_mut().take(1).for_each(|c| self.expr(&mut c.iter, Use::Looped, defs)),
            Expr::ListComp(ast::ExprListComp { generators, .. })
            | Expr::SetComp(ast::ExprSetComp { generators, .. })
            | Expr::DictComp(ast::ExprDictComp { generators, .. }) => generators.iter_mut().take(1).for_each(|c| self.expr(&mut c.iter, Use::Looped, defs)),
            Expr::Compare(c) => {
                self.expr(&mut c.left, Use::Kept, defs);
                c.comparators.iter_mut().for_each(|x| self.expr(x, Use::Consumed, defs));
            }
            Expr::Starred(s) => self.expr(&mut s.value, Use::Consumed, defs),
            Expr::BoolOp(x) => x.values.iter_mut().for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::BinOp(x) => [&mut x.left, &mut x.right].into_iter().for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::UnaryOp(x) => self.expr(&mut x.operand, Use::Kept, defs),
            Expr::IfExp(x) => [&mut x.test, &mut x.body, &mut x.orelse].into_iter().for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::Tuple(ast::ExprTuple { elts, .. }) | Expr::List(ast::ExprList { elts, .. }) | Expr::Set(ast::ExprSet { elts, .. }) => {
                elts.iter_mut().for_each(|x| self.expr(x, Use::Kept, defs))
            }
            Expr::Dict(d) => d.keys.iter_mut().flatten().chain(&mut d.values).for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::JoinedStr(j) => j.values.iter_mut().for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::FormattedValue(f) => self.expr(&mut f.value, Use::Kept, defs),
            Expr::Attribute(a) => self.expr(&mut a.value, Use::Kept, defs),
            Expr::Subscript(x) => [&mut x.value, &mut x.slice].into_iter().for_each(|x| self.expr(x, Use::Kept, defs)),
            Expr::NamedExpr(x) => self.expr(&mut x.value, Use::Kept, defs),
            Expr::Yield(y) => y.value.iter_mut().for_each(|x| self.expr(x, Use::Kept, defs)),
            _ => {}
        }
        let made = match self.collected(e) {
            Some(made) => Some(made),
            // Its own parts need rewriting, which only a function of its own allows.
            None if used == Use::Consumed && e.as_generator_exp_expr().is_some_and(|g| {
                self.needs(&g.elt) || g.generators.iter().enumerate().any(|(n, c)| n > 0 && self.needs(&c.iter) || c.ifs.iter().any(|x| self.needs(x)))
            }) => self.generator(e),
            None if used == Use::Consumed => None,
            // A loop takes `zip` and `enumerate` one item at a time by itself.
            None if used == Use::Looped && e.as_call_expr().is_some_and(|c| c.func.as_name_expr().is_some_and(|n| matches!(n.id.as_str(), "zip" | "enumerate"))) => None,
            None => self.generator(e),
        };
        if let Some((def, call)) = made {
            *e = call;
            defs.push(def);
        }
    }

    /// Whether something inside `e` has to become a generator function.
    fn needs(&mut self, e: &Expr) -> bool {
        let mut defs = Vec::new();
        self.expr(&mut e.clone(), Use::Kept, &mut defs);
        !defs.is_empty()
    }

    /// `lambda ..: x` as a `def` and its name.
    fn named(&mut self, l: &ast::ExprLambda) -> Option<(Stmt, Expr)> {
        let at = l.range;
        let give = ast::StmtReturn { range: at, value: Some(l.body.clone()) }.into();
        let (mut def, call) = self.function(at, Vec::new(), Vec::new(), vec![give])?;
        let Stmt::FunctionDef(f) = &mut def else { return None };
        f.args = l.args.clone();
        let Expr::Call(call) = call else { return None };
        Some((def, *call.func))
    }

    /// A comprehension with a lambda that uses its loop variable is built in a
    /// function of its own, where that variable is shared, not copied.
    fn collected(&mut self, value: &Expr) -> Option<(Stmt, Expr)> {
        let at = value.range();
        let (generators, parts, empty, method) = match value {
            Expr::ListComp(c) => (&c.generators, vec![&*c.elt], ast::Suite::parse("__r = []\n", "<lazy>"), "append"),
            Expr::SetComp(c) => (&c.generators, vec![&*c.elt], ast::Suite::parse("__r = set()\n", "<lazy>"), "add"),
            Expr::DictComp(c) => (&c.generators, vec![&*c.key, &*c.value], ast::Suite::parse("__r = {}\n", "<lazy>"), ""),
            _ => return None,
        };
        let mut used = BTreeSet::new();
        parts.iter().for_each(|e| lambda_names(e, &mut used));
        generators.iter().flat_map(|g| &g.ifs).for_each(|e| lambda_names(e, &mut used));
        let mut bound = HashSet::new();
        generators.iter().for_each(|g| target_names(&g.target, &mut bound));
        let inner = generators.iter().skip(1).map(|g| &g.iter).chain(generators.iter().flat_map(|g| &g.ifs));
        if !bound.iter().any(|n| used.contains(n)) && !parts.iter().copied().chain(inner).any(|x| self.needs(x)) {
            return None;
        }
        let add: Stmt = if method.is_empty() {
            let slot = ast::ExprSubscript { range: at, value: Box::new(name(at, "__r", false)), slice: Box::new(parts[0].clone()), ctx: ast::ExprContext::Store };
            ast::StmtAssign { range: at, targets: vec![slot.into()], value: Box::new(parts[1].clone()), type_comment: None }.into()
        } else {
            let add = ast::ExprAttribute { range: at, value: Box::new(name(at, "__r", false)), attr: ast::Identifier::new(method), ctx: ast::ExprContext::Load };
            ast::StmtExpr { range: at, value: Box::new(call(at, add.into(), vec![parts[0].clone()])) }.into()
        };
        let (loops, first) = loops(at, generators, add)?;
        let mut start = empty.ok()?.pop()?;
        if let Stmt::Assign(a) = &mut start {
            a.range = at;
        }
        let give = ast::StmtReturn { range: at, value: Some(Box::new(name(at, "__r", false))) }.into();
        self.function(at, vec!["__it".to_string()], vec![first], vec![start, loops, give])
    }

    /// The function to define and the call that replaces `value`, if it is lazy.
    fn generator(&mut self, value: &Expr) -> Option<(Stmt, Expr)> {
        let at = value.range();
        let (params, args, body) = match value {
            Expr::GeneratorExp(g) => {
                let (body, first) = loops(at, &g.generators, yield_(at, (*g.elt).clone()))?;
                (vec!["__it".to_string()], vec![first], body)
            }
            Expr::Call(c) if c.keywords.is_empty() => {
                let called = c.func.as_name_expr()?.id.as_str();
                if self.own.contains(called) {
                    return None;
                }
                let x = || name(at, "__x", false);
                let pair = |a: &str, b: &str, store| tuple(at, vec![name(at, a, store), name(at, b, store)], store);
                match (called, c.args.len()) {
                    ("map", 2) => {
                        let made = call(at, c.args[0].clone(), vec![x()]);
                        let body = for_(at, name(at, "__x", true), name(at, "__it", false), yield_(at, made));
                        (vec!["__it".to_string()], vec![c.args[1].clone()], body)
                    }
                    ("filter", 2) => {
                        let test = match &c.args[0] {
                            Expr::Constant(k) if k.value == ast::Constant::None => x(),
                            f => call(at, f.clone(), vec![x()]),
                        };
                        let body = for_(at, name(at, "__x", true), name(at, "__it", false), if_(at, test, yield_(at, x())));
                        (vec!["__it".to_string()], vec![c.args[1].clone()], body)
                    }
                    ("zip", n @ 1..) => {
                        let params: Vec<String> = (0..n).map(|i| format!("__a{i}")).collect();
                        let each = |store| tuple(at, (0..n).map(|i| name(at, &format!("__x{i}"), store)).collect(), store);
                        let all = call(at, name(at, "zip", false), params.iter().zip(&c.args).map(|(p, a)| name(a.range(), p, false)).collect());
                        let body = for_(at, each(true), all, yield_(at, each(false)));
                        (params, c.args.clone(), body)
                    }
                    ("enumerate", 1) => {
                        let counted = call(at, name(at, "enumerate", false), vec![name(at, "__it", false)]);
                        let body = for_(at, pair("__i", "__x", true), counted, yield_(at, pair("__i", "__x", false)));
                        (vec!["__it".to_string()], c.args.clone(), body)
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        self.function(at, params, args, vec![body])
    }

    /// A new function of `params` with `body`, and its call with `args`.
    fn function(&mut self, at: TextRange, params: Vec<String>, args: Vec<Expr>, mut body: Vec<Stmt>) -> Option<(Stmt, Expr)> {
        *self.count += 1;
        let made = format!("__lazy{}", self.count);
        // `range(..)` is not a value, so it stays where the loop can see it.
        let (mut kept, mut passed) = (Vec::new(), Vec::new());
        for (param, arg) in params.into_iter().zip(args) {
            if arg.as_call_expr().is_some_and(|c| c.func.as_name_expr().is_some_and(|n| n.id.as_str() == "range")) {
                body.iter_mut().for_each(|s| inline(s, &param, &arg));
            } else {
                kept.push(param);
                passed.push(arg);
            }
        }
        let template = format!("def {made}({}):\n    pass\n", kept.join(", "));
        let mut def = ast::Suite::parse(&template, "<lazy>").ok()?.pop()?;
        let Stmt::FunctionDef(f) = &mut def else { return None };
        f.range = at;
        // What is inside may have lazy parts of its own.
        self.block(&mut body, true);
        f.body = body;
        let call = call(at, name(at, &made, false), passed);
        Some((def, call))
    }
}

/// How the place an expression stands in takes its value.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Kept,
    Looped,
    Consumed,
}

/// The nested loops and tests of a comprehension around `body`, and what the
/// outermost one goes over, which the function gets as `__it`.
fn loops(at: TextRange, generators: &[ast::Comprehension], mut body: Stmt) -> Option<(Stmt, Expr)> {
    for (n, c) in generators.iter().enumerate().rev() {
        for test in c.ifs.iter().rev() {
            body = if_(at, test.clone(), body);
        }
        let iter = if n == 0 { name(at, "__it", false) } else { c.iter.clone() };
        body = for_(at, c.target.clone(), iter, body);
    }
    Some((body, generators.first()?.iter.clone()))
}

/// Puts `value` where the parameter `param` is looped over.
fn inline(stmt: &mut Stmt, param: &str, value: &Expr) {
    let swap = |e: &mut Expr| {
        if e.as_name_expr().is_some_and(|n| n.id.as_str() == param) {
            *e = value.clone();
        }
    };
    match stmt {
        Stmt::For(f) => {
            swap(&mut f.iter);
            if let Expr::Call(c) = &mut *f.iter {
                c.args.iter_mut().for_each(swap);
            }
            f.body.iter_mut().for_each(|s| inline(s, param, value));
        }
        Stmt::If(i) => i.body.iter_mut().for_each(|s| inline(s, param, value)),
        _ => {}
    }
}
fn name(range: TextRange, id: &str, store: bool) -> Expr {
    let ctx = if store { ast::ExprContext::Store } else { ast::ExprContext::Load };
    ast::ExprName { range, id: id.into(), ctx }.into()
}
fn tuple(range: TextRange, elts: Vec<Expr>, store: bool) -> Expr {
    let ctx = if store { ast::ExprContext::Store } else { ast::ExprContext::Load };
    ast::ExprTuple { range, elts, ctx }.into()
}
fn call(range: TextRange, func: Expr, args: Vec<Expr>) -> Expr {
    ast::ExprCall { range, func: Box::new(func), args, keywords: Vec::new() }.into()
}
fn yield_(range: TextRange, value: Expr) -> Stmt {
    let value = ast::ExprYield { range, value: Some(Box::new(value)) };
    ast::StmtExpr { range, value: Box::new(value.into()) }.into()
}
fn if_(range: TextRange, test: Expr, body: Stmt) -> Stmt {
    ast::StmtIf { range, test: Box::new(test), body: vec![body], orelse: Vec::new() }.into()
}
fn for_(range: TextRange, target: Expr, iter: Expr, body: Stmt) -> Stmt {
    ast::StmtFor { range, target: Box::new(target), iter: Box::new(iter), body: vec![body], orelse: Vec::new(), type_comment: None }.into()
}
