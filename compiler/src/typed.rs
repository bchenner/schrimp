//! Writes the number types of a function down before Rust code is made from it.
//!
//! rustc looks at a function from top to bottom, and wants the type of `h` before `h.wrapping_mul(3)`
//! (`E0689`), also if a later line fixes it. The type checker has seen the whole function. The written
//! types also give the overflow and bounds analysis of the code generator more to go by, so `Vec`s of
//! plain values get theirs too.

use std::collections::HashMap;

use crate::ast::*;
use crate::typeck::{Ty, check_types};

struct Types<'a> {
    of: &'a HashMap<(usize, usize), Ty>,
    /// The type of every expression is known, so a number that nothing fixes is an `i32` or `f64`. With an
    /// unknown one around, rustc may know better.
    complete: bool,
}

/// `let` without a type gets the one the type checker found, if that is a number or a `Vec` of plain values.
pub fn with_number_types(prog: &Program) -> Program {
    let info = check_types(prog);
    let mut prog = prog.clone();
    for item in &mut prog.items {
        let (name, body) = match item {
            Item::Fn(f) if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") => (f.sig.name.clone(), &mut f.body),
            Item::Test(t) => (format!("test {}", t.name), &mut t.body),
            _ => continue,
        };
        if let Some(of) = info.types.get(&name) {
            let inside = |s: &(usize, usize)| body.span.start <= s.0 && s.1 <= body.span.end;
            let complete = of.iter().filter(|(s, _)| inside(s)).all(|(_, t)| is_known(t));
            Types { of, complete }.block(body);
        }
    }
    prog
}

fn is_known(t: &Ty) -> bool {
    match t {
        Ty::Unknown | Ty::Var(_) => false,
        Ty::Slice(t) | Ty::Vec(t) | Ty::Option(t) => is_known(t),
        Ty::Result(t, e) => is_known(t) && is_known(e),
        Ty::Named(_, args) => args.iter().all(is_known),
        _ => true,
    }
}

/// A number without a type of its own.
fn is_bare(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) => true,
        ExprKind::Unary(UnOp::Neg, x) => is_bare(x),
        _ => false,
    }
}

impl Types<'_> {
    fn number(&self, e: &Expr) -> Option<TypeExpr> {
        // A value `comptime` left behind has the span of its block, and so has every part of it.
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::StructLit { .. } | ExprKind::Closure { .. }) {
            return None;
        }
        let name = match self.of.get(&(e.span.start, e.span.end))? {
            Ty::Int(n) | Ty::Float(n) => n,
            Ty::AnyInt if self.complete => "i32",
            Ty::AnyFloat if self.complete => "f64",
            _ => return None,
        };
        Some(TypeExpr::Named(name.to_string(), Vec::new()))
    }

    fn plain_vec(&self, e: &Expr) -> Option<TypeExpr> {
        let Some(Ty::Vec(of)) = self.of.get(&(e.span.start, e.span.end)) else { return None };
        let name = match of.as_ref() {
            Ty::Int(n) | Ty::Float(n) => n,
            Ty::Bool => "bool",
            Ty::Named(n, args) if args.is_empty() => simd_type(n)?,
            _ => return None,
        };
        let of = TypeExpr::Named(name.to_string(), Vec::new());
        (!matches!(e.kind, ExprKind::ArrayLit(_))).then(|| TypeExpr::Named("Vec".to_string(), vec![of]))
    }

    fn cast(&self, e: &mut Expr) {
        if let Some(ty) = self.number(e) {
            let bare = Expr { kind: ExprKind::Bool(false), span: e.span };
            let was = std::mem::replace(e, bare);
            e.kind = ExprKind::Cast(Box::new(was), ty);
        }
    }

    fn block(&self, b: &mut Block) {
        for st in &mut b.stmts {
            match st {
                Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
                Stmt::Let { ty, value, .. } => {
                    if ty.is_none() {
                        *ty = self.number(value).or_else(|| self.plain_vec(value));
                    }
                    self.expr(value);
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    self.expr(cond);
                    self.block(then_blk);
                    if let Some(b) = else_blk {
                        self.block(b);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond);
                    self.block(body);
                }
                Stmt::ForRange { start, end, body, .. } => {
                    self.expr(start);
                    self.expr(end);
                    if is_bare(start) && is_bare(end) {
                        self.cast(end);
                    }
                    self.block(body);
                }
                Stmt::Ret { value: Some(e), .. } | Stmt::Expr(e) => self.expr(e),
                Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
            }
        }
        if let Some(e) = &mut b.tail {
            self.expr(e);
        }
    }

    fn expr(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) | ExprKind::Path(_) => {}
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Try(x) | ExprKind::Closure { body: x, .. } => {
                self.expr(x)
            }
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                self.expr(l);
                self.expr(r);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                args.iter_mut().for_each(|a| self.expr(&mut a.expr));
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.expr(receiver);
                if is_bare(receiver) {
                    self.cast(receiver);
                }
                args.iter_mut().for_each(|a| self.expr(&mut a.expr));
            }
            ExprKind::SliceIndex { base, args } => {
                self.expr(base);
                for a in args {
                    match a {
                        SliceArg::Index(x) => self.expr(x),
                        SliceArg::Range { start, end, step, .. } => [start, end, step].into_iter().flatten().for_each(|x| self.expr(x)),
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter_mut().for_each(|(_, x)| self.expr(x));
                if let Some(x) = rest {
                    self.expr(x);
                }
            }
            ExprKind::ArrayLit(xs) => xs.iter_mut().for_each(|x| self.expr(x)),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                arms.iter_mut().for_each(|a| self.expr(&mut a.body));
            }
            ExprKind::Supervise { body, on_err } => {
                self.block(body);
                if let Some(b) = on_err {
                    self.block(b);
                }
            }
            ExprKind::Comptime(b) | ExprKind::Block(b) => self.block(b),
        }
    }
}
