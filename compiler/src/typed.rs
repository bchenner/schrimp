//! Writes the number types of a function down before Rust code is made from it.
//!
//! rustc looks at a function from top to bottom, and wants the type of `h` before `h.wrapping_mul(3)`
//! (`E0689`), also if a later line fixes it. The type checker has seen the whole function. The written
//! types also give the overflow and bounds analysis of the code generator more to go by, so `Vec`s and
//! arrays of plain values get theirs too.
//!
//! `[a, b]` can be a `Vec` or an array. An array gets its type written around it: `[a, b] as [T; 2]`,
//! which is not something a program can write itself.

use std::collections::HashMap;

use crate::ast::*;
use crate::typeck::{Ty, check_types};

struct Types<'a> {
    of: &'a HashMap<(usize, usize), Ty>,
    /// The type of every expression is known, so a number that nothing fixes is an `i32` or `f64`. With an
    /// unknown one around, rustc may know better.
    complete: bool,
    structs: &'a HashMap<String, Vec<FieldDecl>>,
}

/// `let` without a type gets the one the type checker found, if that is a number or a `Vec` of plain values.
pub fn with_number_types(prog: &Program) -> Program {
    let info = check_types(prog);
    let mut prog = prog.clone();
    let structs = prog
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) => Some((s.name.clone(), s.fields.clone())),
            _ => None,
        })
        .collect();
    for item in &mut prog.items {
        let (name, body) = match item {
            Item::Fn(f) if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") => (f.sig.name.clone(), &mut f.body),
            Item::Test(t) => (format!("test {}", t.name), &mut t.body),
            _ => continue,
        };
        if let Some(of) = info.types.get(&name) {
            let inside = |s: &(usize, usize)| body.span.start <= s.0 && s.1 <= body.span.end;
            let complete = of.iter().filter(|(s, _)| inside(s)).all(|(_, t)| is_known(t));
            Types { of, complete, structs: &structs }.block(body);
        }
    }
    prog
}

fn is_known(t: &Ty) -> bool {
    match t {
        Ty::Unknown | Ty::Var(_) => false,
        Ty::Slice(t) | Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => is_known(t),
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
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..) | ExprKind::StructLit { .. } | ExprKind::Closure { .. }) {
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

    /// The type of a `Vec` or an array of plain values.
    fn plain_values(&self, e: &Expr) -> Option<TypeExpr> {
        let ty = self.of.get(&(e.span.start, e.span.end))?;
        match ty {
            Ty::Vec(of) if !matches!(e.kind, ExprKind::ArrayLit(_)) => Some(TypeExpr::Named("Vec".to_string(), vec![self.plain(of)?])),
            Ty::Array(..) => self.plain(ty),
            _ => None,
        }
    }

    fn plain(&self, ty: &Ty) -> Option<TypeExpr> {
        let name = match ty {
            Ty::Int(n) | Ty::Float(n) => n,
            Ty::AnyInt if self.complete => "i32",
            Ty::AnyFloat if self.complete => "f64",
            Ty::Bool => "bool",
            Ty::Named(n, args) if args.is_empty() => simd_type(n)?,
            Ty::Array(of, n) => return Some(TypeExpr::Array(Box::new(self.plain(of)?), ArrayLen::Is(*n))),
            _ => return None,
        };
        Some(TypeExpr::Named(name.to_string(), Vec::new()))
    }

    /// Writes the type around an array and the arrays in it. The type of a part comes from the whole:
    /// a value `comptime` left behind has one span for all of it.
    fn as_array(&self, e: &mut Expr, ty: &TypeExpr) {
        match (&mut e.kind, ty) {
            (ExprKind::ArrayLit(xs), TypeExpr::Array(of, _)) => xs.iter_mut().for_each(|x| self.as_array(x, of)),
            (ExprKind::ArrayLit(xs), TypeExpr::Named(n, of)) if n == "Vec" && of.len() == 1 => {
                xs.iter_mut().for_each(|x| self.as_array(x, &of[0]))
            }
            (ExprKind::Repeat(x, _), TypeExpr::Array(of, _)) => self.as_array(x, of),
            (ExprKind::StructLit { name, fields, .. }, _) => {
                let decl = self.structs.get(name).map_or(&[][..], |f| f);
                for (f, x) in fields {
                    if let Some(f) = decl.iter().find(|d| d.name == *f) {
                        self.as_array(x, &f.ty);
                    }
                }
                return;
            }
            _ => return,
        }
        let bare = Expr { kind: ExprKind::Bool(false), span: e.span };
        let was = std::mem::replace(e, bare);
        e.kind = ExprKind::Cast(Box::new(was), ty.clone());
    }

    /// What is known of a type, for `as_array`.
    fn written(&self, ty: &Ty) -> TypeExpr {
        match ty {
            Ty::Array(of, n) => TypeExpr::Array(Box::new(self.written(of)), ArrayLen::Is(*n)),
            Ty::Vec(of) => TypeExpr::Named("Vec".to_string(), vec![self.written(of)]),
            Ty::Named(n, _) => TypeExpr::Named(n.clone(), Vec::new()),
            ty => self.plain(ty).unwrap_or(TypeExpr::Named("_".to_string(), Vec::new())),
        }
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
                        *ty = self.number(value).or_else(|| self.plain_values(value));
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
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..) | ExprKind::StructLit { .. }) {
            match self.of.get(&(e.span.start, e.span.end)) {
                Some(ty @ (Ty::Array(..) | Ty::Vec(_) | Ty::Named(..))) => self.as_array(e, &self.written(ty)),
                _ => {}
            }
        }
        match &mut e.kind {
            // Done as a whole above.
            ExprKind::Cast(x, TypeExpr::Array(..) | TypeExpr::Named(..)) if matches!(x.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..)) => {
                self.parts(x)
            }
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
            ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => self.parts(e),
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

    /// The elements of an array that has its type: those that are arrays have theirs.
    fn parts(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::ArrayLit(xs) => xs.iter_mut().for_each(|x| self.part(x)),
            ExprKind::Repeat(x, _) => self.part(x),
            _ => {}
        }
    }

    fn part(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => self.parts(e),
            _ => self.expr(e),
        }
    }
}
