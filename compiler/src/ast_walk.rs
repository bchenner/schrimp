//! Exhaustive AST traversal. Every match here lists every variant on purpose: a pass that asks
//! "does this body ever do X?" is unsound the moment it skips an expression kind, so adding a new
//! `Stmt` or `ExprKind` must fail to compile until it is handled here.

use std::collections::HashSet;

use crate::ast::*;

pub trait Visit {
    /// Return `false` to skip the children of `st`.
    fn stmt(&mut self, _st: &Stmt) -> bool {
        true
    }
    /// Return `false` to skip the children of `e`.
    fn expr(&mut self, _e: &Expr) -> bool {
        true
    }
}

/// Walks runtime code only: `ghost` code and `inv`/`decreases` clauses are erased, so they are skipped.
pub fn walk_block(v: &mut dyn Visit, blk: &Block) {
    for st in &blk.stmts {
        walk_stmt(v, st);
    }
    if let Some(t) = &blk.tail {
        walk_expr(v, t);
    }
}

pub fn walk_stmt(v: &mut dyn Visit, st: &Stmt) {
    if !v.stmt(st) {
        return;
    }
    match st {
        Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
        Stmt::Let { value, .. } => walk_expr(v, value),
        Stmt::Assign { target, value, .. } => {
            walk_expr(v, target);
            walk_expr(v, value);
        }
        Stmt::If { cond, then_blk, else_blk, .. } => {
            walk_expr(v, cond);
            walk_block(v, then_blk);
            if let Some(eb) = else_blk {
                walk_block(v, eb);
            }
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(v, cond);
            walk_block(v, body);
        }
        Stmt::ForRange { start, end, body, .. } => {
            walk_expr(v, start);
            walk_expr(v, end);
            walk_block(v, body);
        }
        Stmt::Ret { value, .. } => {
            if let Some(e) = value {
                walk_expr(v, e);
            }
        }
        Stmt::Break(_) | Stmt::Cont(_) => {}
        Stmt::Expr(e) => walk_expr(v, e),
    }
}

pub fn walk_expr(v: &mut dyn Visit, e: &Expr) {
    if !v.expr(e) {
        return;
    }
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_)
        | ExprKind::Path(_) => {}
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Try(x) => walk_expr(v, x),
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            walk_expr(v, l);
            walk_expr(v, r);
        }
        ExprKind::Call { callee, args } => {
            walk_expr(v, callee);
            for a in args {
                walk_expr(v, &a.expr);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            walk_expr(v, receiver);
            for a in args {
                walk_expr(v, &a.expr);
            }
        }
        ExprKind::SliceIndex { base, args } => {
            walk_expr(v, base);
            for a in args {
                match a {
                    SliceArg::Index(x) => walk_expr(v, x),
                    SliceArg::Range { start, end, step, .. } => {
                        for x in [start, end, step].into_iter().flatten() {
                            walk_expr(v, x);
                        }
                    }
                }
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, x) in fields {
                walk_expr(v, x);
            }
            if let Some(r) = rest {
                walk_expr(v, r);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                walk_expr(v, x);
            }
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            walk_expr(v, cond);
            walk_block(v, then_blk);
            walk_block(v, else_blk);
        }
        ExprKind::Match { scrutinee, arms } => {
            walk_expr(v, scrutinee);
            for a in arms {
                walk_expr(v, &a.body);
            }
        }
        ExprKind::Supervise { body, on_err } => {
            walk_block(v, body);
            if let Some(b) = on_err {
                walk_block(v, b);
            }
        }
        ExprKind::Comptime(b) | ExprKind::Block(b) => walk_block(v, b),
        ExprKind::Closure { body, .. } => walk_expr(v, body),
    }
}

/// The variable at the root of a place expression (`a.b[i].c` -> `a`).
pub fn place_root(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field(b, _) | ExprKind::Index(b, _) => place_root(b),
        ExprKind::SliceIndex { base, .. } => place_root(base),
        _ => None,
    }
}

/// Names that `blk` introduces, and names it may write to.
#[derive(Debug, Default, Clone)]
pub struct NameEffects {
    /// Bound by `let`, `for`, a closure parameter or a match pattern anywhere inside.
    pub bound: HashSet<String>,
    /// Root of an assignment, or of an argument a callee may write through.
    pub written: HashSet<String>,
    /// Assigned as a whole (`x = ...`), not through a field or index.
    pub reassigned: HashSet<String>,
}

/// `param_is_mut(callee, i)` says whether the callee takes argument `i` as `mut`/`out`; codegen passes
/// `&mut` for those even when the call site leaves out the `mut` keyword.
pub fn name_effects(blk: &Block, param_is_mut: &dyn Fn(&str, usize) -> bool) -> NameEffects {
    struct V<'a> {
        fx: NameEffects,
        param_is_mut: &'a dyn Fn(&str, usize) -> bool,
    }
    impl V<'_> {
        fn args(&mut self, callee: Option<&str>, args: &[CallArg]) {
            for (i, a) in args.iter().enumerate() {
                if matches!(a.mode, ParamMode::Mut | ParamMode::Out) || callee.is_some_and(|c| (self.param_is_mut)(c, i)) {
                    if let Some(r) = place_root(&a.expr) {
                        self.fx.written.insert(r.to_string());
                    }
                }
            }
        }
    }
    impl Visit for V<'_> {
        fn stmt(&mut self, st: &Stmt) -> bool {
            match st {
                Stmt::Let { name, .. } => {
                    self.fx.bound.insert(name.clone());
                }
                Stmt::ForRange { var, .. } => {
                    self.fx.bound.insert(var.clone());
                }
                Stmt::Assign { target, .. } => {
                    if let Some(r) = place_root(target) {
                        self.fx.written.insert(r.to_string());
                    }
                    if let ExprKind::Ident(n) = &target.kind {
                        self.fx.reassigned.insert(n.clone());
                    }
                }
                _ => {}
            }
            true
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Call { callee, args } => {
                    let name = match &callee.kind {
                        ExprKind::Ident(n) => Some(n.as_str()),
                        _ => None,
                    };
                    self.args(name, args);
                }
                ExprKind::MethodCall { args, .. } => self.args(None, args),
                ExprKind::Closure { params, .. } => self.fx.bound.extend(params.iter().cloned()),
                ExprKind::Match { arms, .. } => {
                    for a in arms {
                        match &a.pattern {
                            Pattern::Ident(n) => {
                                self.fx.bound.insert(n.clone());
                            }
                            Pattern::EnumVariant { bind: Some(b), .. } => {
                                self.fx.bound.insert(b.clone());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            true
        }
    }
    let mut v = V { fx: NameEffects::default(), param_is_mut };
    walk_block(&mut v, blk);
    v.fx
}
