//! Decorators on methods, rewritten into things the compiler has already:
//! `@staticmethod` and `@classmethod` take a first parameter that is not used,
//! `@property` becomes `__get_name` and `__set_name`, and any other decorator
//! makes a class variable holding what it gives back.

use rustpython_parser::ast::{self, Expr, Stmt};
use rustpython_parser::Parse;
use crate::project::Module;

/// The name a `classmethod`'s first parameter starts with; the rest is what it was called.
pub const CLS: &str = "__cls_";

pub fn rewrite(modules: &mut [Module]) {
    for module in modules {
        let mut top = Vec::new();
        for (at, stmt) in module.body.iter_mut().enumerate() {
            let Stmt::ClassDef(c) = stmt else { continue };
            let class = c.name.to_string();
            let mut bound = Vec::new();
            let mut added = Vec::new();
            for s in &mut c.body {
                let Stmt::FunctionDef(f) = s else { continue };
                let name = f.name.to_string();
                if f.decorator_list.is_empty() {
                    continue;
                }
                // Python calls special methods by name, so a decorated one stays a
                // method, which calls what its decorators gave.
                let special = name.starts_with("__") && name.ends_with("__");
                let only = match &f.decorator_list[..] {
                    [Expr::Name(n)] => n.id.to_string(),
                    [Expr::Attribute(a)] if a.attr.as_str() == "setter" => "setter".into(),
                    _ => String::new(),
                };
                match only.as_str() {
                    _ if special => {
                        let (hidden, var) = (format!("__bound_{class}_{name}"), format!("__deco{name}"));
                        let (def, assign) = decorated(f, &class, &hidden, &var);
                        bound.push((at, def));
                        f.body = vec![forward(f, &var, name == "__init__")];
                        f.decorator_list.clear();
                        added.push(assign);
                    }
                    "staticmethod" => {
                        f.decorator_list.clear();
                        if let Some(first) = parameter("__static") {
                            f.args.args.insert(0, first);
                        }
                    }
                    "classmethod" if !f.args.args.is_empty() => {
                        f.decorator_list.clear();
                        let first = &mut f.args.args[0].def;
                        first.arg = ast::Identifier::new(format!("{CLS}{}", first.arg));
                    }
                    "property" | "setter" => {
                        f.decorator_list.clear();
                        let kind = if only == "property" { "get" } else { "set" };
                        f.name = ast::Identifier::new(format!("__{kind}_{name}"));
                    }
                    _ => {
                        let (def, assign) = decorated(f, &class, &format!("__bound_{class}_{name}"), &name);
                        bound.push((at, def));
                        *s = assign;
                    }
                }
            }
            c.body.append(&mut added);
            top.extend(bound);
        }
        // Each hidden function goes before the class that decorates it.
        for (at, def) in top.into_iter().rev() {
            module.body.insert(at, def);
        }
    }
}

/// The function `f` as a plain one named `hidden`, and `var = decorators(hidden)`.
fn decorated(f: &ast::StmtFunctionDef, class: &str, hidden: &str, var: &str) -> (Stmt, Stmt) {
    let mut made = f.clone();
    made.name = ast::Identifier::new(hidden);
    let decorators = std::mem::take(&mut made.decorator_list);
    if let Some(first) = made.args.args.first_mut() {
        let hint = ast::ExprConstant { range: f.range, value: ast::Constant::Str(class.to_string()), kind: None };
        first.def.annotation = Some(Box::new(hint.into()));
    }
    let mut value = name(f, hidden, ast::ExprContext::Load);
    for d in decorators.into_iter().rev() {
        value = ast::ExprCall { range: f.range, func: Box::new(d), args: vec![value], keywords: Vec::new() }.into();
    }
    let target = name(f, var, ast::ExprContext::Store);
    let assign = ast::StmtAssign { range: f.range, targets: vec![target], value: Box::new(value), type_comment: None };
    (Stmt::FunctionDef(made), assign.into())
}

/// The body that passes a method's parameters on to `self.var`.
fn forward(f: &ast::StmtFunctionDef, var: &str, no_value: bool) -> Stmt {
    let load = |id: &str| name(f, id, ast::ExprContext::Load);
    let own = f.args.args.first().map_or("self", |a| a.def.arg.as_str());
    let func = ast::ExprAttribute { range: f.range, value: Box::new(load(own)), attr: ast::Identifier::new(var), ctx: ast::ExprContext::Load };
    let mut args: Vec<Expr> = f.args.args.iter().skip(1).map(|a| load(a.def.arg.as_str())).collect();
    if let Some(p) = &f.args.vararg {
        args.push(ast::ExprStarred { range: f.range, value: Box::new(load(p.arg.as_str())), ctx: ast::ExprContext::Load }.into());
    }
    let keywords = f.args.kwarg.iter().map(|p| ast::Keyword { range: f.range, arg: None, value: load(p.arg.as_str()) }).collect();
    let call: Expr = ast::ExprCall { range: f.range, func: Box::new(func.into()), args, keywords }.into();
    if no_value {
        ast::StmtExpr { range: f.range, value: Box::new(call) }.into()
    } else {
        ast::StmtReturn { range: f.range, value: Some(Box::new(call)) }.into()
    }
}

fn name(f: &ast::StmtFunctionDef, id: &str, ctx: ast::ExprContext) -> Expr {
    ast::ExprName { range: f.range, id: id.into(), ctx }.into()
}

fn parameter(name: &str) -> Option<ast::ArgWithDefault> {
    let def = ast::Suite::parse(&format!("def f({name}):\n    pass\n"), "<method>").ok()?.pop()?;
    let Stmt::FunctionDef(f) = def else { return None };
    f.args.args.into_iter().next()
}
