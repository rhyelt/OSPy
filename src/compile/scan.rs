//! Questions asked of the syntax tree alone.

use super::*;

/// A name being stored into, read back.
pub(super) fn load(e: &Expr) -> Expr {
    let mut e = e.clone();
    if let Expr::Name(n) = &mut e {
        n.ctx = ast::ExprContext::Load;
    }
    e
}

/// Calls `go` on each expression directly inside `e`.
pub(super) fn children(e: &Expr, go: &mut dyn FnMut(&Expr)) {
    match e {
        Expr::BinOp(o) => {
            go(&o.left);
            go(&o.right);
        }
        Expr::UnaryOp(o) => go(&o.operand),
        Expr::BoolOp(o) => o.values.iter().for_each(&mut *go),
        Expr::Compare(c) => {
            go(&c.left);
            c.comparators.iter().for_each(&mut *go);
        }
        Expr::IfExp(i) => {
            go(&i.test);
            go(&i.body);
            go(&i.orelse);
        }
        Expr::Call(c) => {
            go(&c.func);
            c.args.iter().for_each(&mut *go);
            c.keywords.iter().for_each(|k| go(&k.value));
        }
        Expr::Attribute(a) => go(&a.value),
        Expr::Starred(s) => go(&s.value),
        Expr::NamedExpr(n) => {
            go(&n.target);
            go(&n.value);
        }
        Expr::Subscript(s) => {
            go(&s.value);
            go(&s.slice);
        }
        Expr::Slice(s) => [&s.lower, &s.upper, &s.step].into_iter().flatten().for_each(|x| go(x)),
        Expr::Tuple(t) => t.elts.iter().for_each(&mut *go),
        Expr::List(t) => t.elts.iter().for_each(&mut *go),
        Expr::Set(t) => t.elts.iter().for_each(&mut *go),
        Expr::Dict(d) => d.keys.iter().flatten().chain(&d.values).for_each(&mut *go),
        Expr::JoinedStr(j) => j.values.iter().for_each(&mut *go),
        Expr::FormattedValue(f) => go(&f.value),
        Expr::Lambda(l) => go(&l.body),
        Expr::Yield(y) => y.value.as_deref().into_iter().for_each(|x| go(x)),
        Expr::YieldFrom(y) => go(&y.value),
        Expr::SetComp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(&mut *go);
        }
        Expr::DictComp(l) => {
            go(&l.key);
            go(&l.value);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(&mut *go);
        }
        Expr::GeneratorExp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(&mut *go);
        }
        Expr::ListComp(l) => {
            go(&l.elt);
            l.generators.iter().for_each(|g| go(&g.iter));
            l.generators.iter().flat_map(|g| &g.ifs).for_each(&mut *go);
        }
        _ => {}
    }
}

pub(super) fn names_in(e: &Expr, out: &mut BTreeSet<String>) {
    if let Expr::Name(n) = e {
        out.insert(n.id.to_string());
    }
    children(e, &mut |x| names_in(x, out));
}

/// The names used inside any `lambda` in `e`.
pub(super) fn lambda_names(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Lambda(l) => names_in(&l.body, out),
        _ => children(e, &mut |x| lambda_names(x, out)),
    }
}

/// Calls `go` on the expressions of one statement, not those of the statements inside it.
pub(super) fn expressions(s: &Stmt, go: &mut dyn FnMut(&Expr)) {
    match s {
        Stmt::Expr(x) => go(&x.value),
        Stmt::Assign(x) => x.targets.iter().chain([&*x.value]).for_each(go),
        Stmt::AnnAssign(x) => [&*x.target].into_iter().chain(x.value.as_deref()).for_each(go),
        Stmt::AugAssign(x) => [&*x.target, &*x.value].into_iter().for_each(go),
        Stmt::Delete(x) => x.targets.iter().for_each(go),
        Stmt::If(x) => go(&x.test),
        Stmt::While(x) => go(&x.test),
        Stmt::For(x) => [&*x.target, &*x.iter].into_iter().for_each(go),
        Stmt::With(x) => x.items.iter().flat_map(|i| [Some(&i.context_expr), i.optional_vars.as_deref()]).flatten().for_each(go),
        Stmt::Return(x) => x.value.as_deref().into_iter().for_each(go),
        Stmt::Raise(x) => x.exc.as_deref().into_iter().for_each(go),
        Stmt::Assert(x) => [&*x.test].into_iter().chain(x.msg.as_deref()).for_each(go),
        Stmt::FunctionDef(f) => f.decorator_list.iter().for_each(go),
        _ => {}
    }
}

/// Whether a function's body has a `yield` of its own, which makes it a generator.
pub(super) fn yields(body: &[Stmt]) -> bool {
    fn within(e: &Expr) -> bool {
        let mut found = matches!(e, Expr::Yield(_) | Expr::YieldFrom(_));
        children(e, &mut |x| found |= within(x));
        found
    }
    let mut found = false;
    walk(body, &mut |s| expressions(s, &mut |e| found |= within(e)));
    found
}

/// The names a nested function takes from the functions around it.
pub(super) fn free_names(f: &ast::StmtFunctionDef) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    let mut outer = BTreeSet::new();
    walk(&f.body, &mut |s| {
        expressions(s, &mut |e| names_in(e, &mut used));
        match s {
            Stmt::FunctionDef(g) => used.extend(free_names(g)),
            Stmt::Nonlocal(n) => outer.extend(n.names.iter().map(|n| n.to_string())),
            Stmt::Global(n) => n.names.iter().for_each(|n| {
                used.remove(n.as_str());
            }),
            _ => {}
        }
    });
    let own = local_names(&f.body);
    used.retain(|n| !own.contains(n) && !f.args.args.iter().any(|p| p.def.arg.as_str() == n));
    used.extend(outer);
    used
}

/// The names that functions written inside `body` use.
pub(super) fn used_inside(body: &[Stmt]) -> BTreeSet<String> {
    let mut used = BTreeSet::new();
    walk(body, &mut |s| {
        expressions(s, &mut |e| lambda_names(e, &mut used));
        if let Stmt::FunctionDef(f) = s {
            used.extend(free_names(f));
        }
    });
    used
}

pub(super) fn offset(node: &impl Ranged) -> usize {
    u32::from(node.range().start()) as usize
}

/// Calls `f` on every statement, including nested blocks (but not nested functions).
pub(super) fn walk(body: &[Stmt], f: &mut dyn FnMut(&Stmt)) {
    for s in body {
        f(s);
        match s {
            Stmt::If(i) => {
                walk(&i.body, f);
                walk(&i.orelse, f);
            }
            Stmt::While(w) => {
                walk(&w.body, f);
                walk(&w.orelse, f);
            }
            Stmt::For(x) => {
                walk(&x.body, f);
                walk(&x.orelse, f);
            }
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

pub(super) fn target_names(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Name(n) => {
            out.insert(n.id.to_string());
        }
        Expr::Tuple(t) => t.elts.iter().for_each(|e| target_names(e, out)),
        Expr::List(t) => t.elts.iter().for_each(|e| target_names(e, out)),
        Expr::Starred(s) => target_names(&s.value, out),
        _ => {}
    }
}

/// Names that are local to a function, by Python's rules.
pub(super) fn local_names(body: &[Stmt]) -> HashSet<String> {
    let mut locals = HashSet::new();
    let mut global = HashSet::new();
    fn walruses(e: &Expr, out: &mut HashSet<String>) {
        if let Expr::NamedExpr(n) = e {
            target_names(&n.target, out);
        }
        children(e, &mut |x| walruses(x, out));
    }
    walk(body, &mut |s| expressions(s, &mut |e| walruses(e, &mut locals)));
    walk(body, &mut |s| match s {
        Stmt::Delete(d) => d.targets.iter().for_each(|t| target_names(t, &mut locals)),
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
        Stmt::Nonlocal(g) => global.extend(g.names.iter().map(|n| n.to_string())),
        Stmt::FunctionDef(f) => {
            locals.insert(f.name.to_string());
        }
        _ => {}
    });
    locals.retain(|n| !global.contains(n));
    locals
}
