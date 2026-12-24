//! Writes the number types of a function down before Rust code is made from it.
//!
//! rustc looks at a function from top to bottom, and wants the type of `h` before `h.wrapping_mul(3)`
//! (`E0689`), also if a later line fixes it. The type checker has seen the whole function. The written
//! types also give the overflow and bounds analysis of the code generator more to go by, so `Vec`s of
//! plain values get theirs too.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ownership::{Ownership, check_ownership};
use crate::span::Span;
use crate::typeck::{Ty, TypeInfo, check_types, is_known};

/// What the checks found out about a program, for the code generator. Functions go by name, tests by
/// `test <name>`.
pub struct Facts {
    types: TypeInfo,
    ownership: Ownership,
    consts: HashSet<String>,
    copy_types: HashSet<String>,
    complete: HashSet<String>,
}

impl Facts {
    pub fn type_of(&self, function: &str, span: Span) -> &Ty {
        self.types.type_at(function, span).unwrap_or(&Ty::Unknown)
    }

    /// The type of the name that a match arm binds.
    pub fn binding(&self, function: &str, arm: Span) -> &Ty {
        self.types.bindings.get(function).and_then(|b| b.get(&(arm.start, arm.end))).unwrap_or(&Ty::Unknown)
    }

    /// A `Vec` where a slice is needed.
    pub fn is_lent_vec(&self, function: &str, span: Span) -> bool {
        self.types.as_slices.get(function).is_some_and(|s| s.contains(&(span.start, span.end)))
    }

    /// The name in the pattern of this arm only borrows the value.
    pub fn is_ref_arm(&self, function: &str, arm: Span) -> bool {
        self.ownership.ref_arms.get(function).is_some_and(|s| s.contains(&(arm.start, arm.end)))
    }

    /// The closure takes what it uses, because it outlives the statement or the function.
    pub fn closure_takes(&self, function: &str, closure: Span) -> bool {
        self.ownership.taking.get(function).is_some_and(|s| s.contains(&(closure.start, closure.end)))
    }

    /// The type of every expression in the function is known.
    pub fn is_complete(&self, function: &str) -> bool {
        self.complete.contains(function)
    }

    pub fn is_const(&self, name: &str) -> bool {
        self.consts.contains(name)
    }

    /// Whether the type copies by itself, or is not known.
    pub fn copies(&self, t: &Ty) -> bool {
        match t {
            Ty::Str | Ty::Vec(_) => false,
            Ty::Option(t) => self.copies(t),
            Ty::Result(t, e) => self.copies(t) && self.copies(e),
            Ty::Named(n, _) => self.copy_types.contains(n) || crate::builtins::copies(n) == Some(true),
            _ => true,
        }
    }
}

struct Types<'a> {
    of: &'a HashMap<(usize, usize), Ty>,
    /// The type of every expression is known, so a number that nothing fixes is an `i32` or `f64`. With an
    /// unknown one around, rustc may know better.
    complete: bool,
}

/// `let` without a type gets the one the type checker found, if that is a number or a `Vec` of plain values.
pub fn with_number_types(prog: &Program) -> (Program, Facts) {
    let info = check_types(prog);
    let ownership = check_ownership(prog, &info);
    let mut prog = prog.clone();
    let (mut consts, mut copy_types, mut all_known) = (HashSet::new(), HashSet::new(), HashSet::new());
    for item in &prog.items {
        let is_copy = |attrs: &[Attr]| attrs.iter().any(|a| a.name == "copy");
        match item {
            Item::Const(c) => drop(consts.insert(c.name.clone())),
            Item::Struct(s) if is_copy(&s.attrs) => drop(copy_types.insert(s.name.clone())),
            Item::Enum(e) if is_copy(&e.attrs) => drop(copy_types.insert(e.name.clone())),
            _ => {}
        }
    }
    for item in &mut prog.items {
        let (name, body) = match item {
            Item::Fn(f) if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") => (f.sig.name.clone(), &mut f.body),
            Item::Test(t) => (format!("test {}", t.name), &mut t.body),
            _ => continue,
        };
        if let Some(of) = info.types.get(&name) {
            let inside = |s: &(usize, usize)| body.span.start <= s.0 && s.1 <= body.span.end;
            let complete = of.iter().filter(|(s, _)| inside(s)).all(|(_, t)| is_known(t));
            if complete {
                all_known.insert(name.clone());
            }
            Types { of, complete }.block(body);
        }
    }
    (prog, Facts { types: info, ownership, consts, copy_types, complete: all_known })
}

/// The value may be a variable itself. In Rust that may be a reference to a `Vec`.
fn may_be_name(e: &Expr) -> bool {
    let block = |b: &Block| b.tail.as_ref().map_or(!b.stmts.is_empty(), |t| may_be_name(t));
    match &e.kind {
        ExprKind::Ident(_) => true,
        ExprKind::IfExpr { then_blk, else_blk, .. } => block(then_blk) || block(else_blk),
        ExprKind::Match { arms, .. } => arms.iter().any(|a| may_be_name(&a.body)),
        ExprKind::Block(b) => block(b),
        _ => false,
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
        (!matches!(e.kind, ExprKind::ArrayLit(_)) && !may_be_name(e)).then(|| TypeExpr::Named("Vec".to_string(), vec![of]))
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
