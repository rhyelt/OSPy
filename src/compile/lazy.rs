//! `map`, `filter`, `zip`, `enumerate` and generator expressions that are kept
//! as values become small generator functions, before anything else runs.

use rustpython_parser::ast::{self, Expr, Ranged, Stmt};
use rustpython_parser::text_size::TextRange;
use rustpython_parser::Parse;
use std::collections::HashSet;

use crate::project::Module;

pub fn rewrite(modules: &mut [Module]) {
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
            let value = match &mut body[i] {
                Stmt::Assign(a) => Some(&mut *a.value),
                Stmt::AnnAssign(a) => a.value.as_deref_mut(),
                Stmt::Return(r) => r.value.as_deref_mut(),
                _ => None,
            };
            if let Some((def, call)) = value.as_deref().and_then(|v| self.generator(v)) {
                *value.unwrap() = call;
                if inside {
                    body.insert(i, def);
                    i += 1;
                } else {
                    self.top.push(def);
                }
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

    /// The function to define and the call that replaces `value`, if it is lazy.
    fn generator(&mut self, value: &Expr) -> Option<(Stmt, Expr)> {
        let at = value.range();
        let (params, args, body) = match value {
            Expr::GeneratorExp(g) => {
                let first = g.generators.first()?;
                let mut body = yield_(at, (*g.elt).clone());
                for (n, c) in g.generators.iter().enumerate().rev() {
                    for test in c.ifs.iter().rev() {
                        body = if_(at, test.clone(), body);
                    }
                    let iter = if n == 0 { name(at, "__it", false) } else { c.iter.clone() };
                    body = for_(at, c.target.clone(), iter, body);
                }
                (vec!["__it".to_string()], vec![first.iter.clone()], body)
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
        *self.count += 1;
        let made = format!("__lazy{}", self.count);
        // `range(..)` is not a value, so it stays where the loop can see it.
        let (mut kept, mut passed, mut body) = (Vec::new(), Vec::new(), body);
        for (param, arg) in params.into_iter().zip(args) {
            if arg.as_call_expr().is_some_and(|c| c.func.as_name_expr().is_some_and(|n| n.id.as_str() == "range")) {
                inline(&mut body, &param, &arg);
            } else {
                kept.push(param);
                passed.push(arg);
            }
        }
        let template = format!("def {made}({}):\n    pass\n", kept.join(", "));
        let mut def = ast::Suite::parse(&template, "<lazy>").ok()?.pop()?;
        let Stmt::FunctionDef(f) = &mut def else { return None };
        f.range = at;
        f.body = vec![body];
        let call = call(at, name(at, &made, false), passed);
        Some((def, call))
    }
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
