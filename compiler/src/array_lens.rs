//! Puts numbers in the place of constants in `[T; N]` and `[x; N]`, so that every later pass sees how long
//! an array is.
//!
//! It runs before `comptime` code does: the length is part of a type, and types come first. The constant
//! must therefore be a number, or be made from numbers and such constants with `+ - * / %`.

use std::collections::HashMap;

use crate::ast::*;
use crate::check::type_size_align_by_name;
use crate::span::{Diagnostic, Span};

pub const ARRAY_LENGTH: &str = "TYP010";

/// Arrays live on the stack, which has 1 MiB in a wasm module and in the main thread on Windows.
const MAX_BYTES: usize = 256 * 1024;

pub fn resolve_array_lens(prog: &mut Program, diags: &mut Vec<Diagnostic>) {
    let consts = prog
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Const(c) => Some((c.name.clone(), c.value.clone())),
            _ => None,
        })
        .collect();
    let mut lens = Lens { consts, diags };
    prog.items.iter_mut().for_each(|item| lens.item(item));
}

/// The bytes of a value on the stack; a struct counts as one number.
fn size(ty: &TypeExpr) -> usize {
    match ty {
        TypeExpr::Array(t, n) => size(t).saturating_mul(n.number().unwrap_or(0)),
        TypeExpr::Named(n, _) => type_size_align_by_name(n).0,
        _ => 16,
    }
}

struct Lens<'a> {
    consts: HashMap<String, Expr>,
    diags: &'a mut Vec<Diagnostic>,
}

impl Lens<'_> {
    fn value(&self, e: &Expr, depth: usize) -> Option<i128> {
        if depth > 32 {
            return None;
        }
        let go = |e: &Expr| self.value(e, depth + 1);
        match &e.kind {
            ExprKind::Int(n) => Some(*n),
            ExprKind::Ident(n) => go(self.consts.get(n)?),
            ExprKind::Cast(x, _) => go(x),
            ExprKind::Binary(op, l, r) => {
                let (a, b) = (go(l)?, go(r)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div => a.checked_div(b),
                    BinOp::Mod => a.checked_rem(b),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn report(&mut self, msg: String, span: Span, label: &str) {
        self.diags.push(Diagnostic::error(ARRAY_LENGTH, msg, span, label));
    }

    fn len(&mut self, n: &mut ArrayLen, span: Span) {
        let ArrayLen::Const(name) = n else { return };
        let value = self.consts.get(name).map(|e| self.value(e, 0));
        match value {
            Some(Some(v)) if usize::try_from(v).is_ok() => *n = ArrayLen::Is(v as usize),
            Some(Some(v)) => self.report(format!("an array cannot have {} elements", v), span, "the length is 0 or more"),
            Some(None) => {
                let msg = format!("the value of `{}` is not known here", name);
                self.report(msg, span, "the length of an array is a number, or a constant made from numbers with `+ - * / %`")
            }
            None => {
                let msg = format!("`{}` is not a constant", name);
                self.report(msg, span, "the length of an array is a number or a `const`; a `Vec` or a `[]T` can have any length")
            }
        }
    }

    fn ty(&mut self, ty: &mut TypeExpr, span: Span) {
        self.lens_in(ty, span);
        if matches!(ty, TypeExpr::Array(..)) && size(ty) > MAX_BYTES {
            let msg = format!("`{}` is too large for the stack", ty.format());
            self.report(msg, span, "use a `Vec` for more than 256 KiB");
        }
    }

    fn lens_in(&mut self, ty: &mut TypeExpr, span: Span) {
        match ty {
            TypeExpr::Array(t, n) => {
                self.lens_in(t, span);
                self.len(n, span);
            }
            TypeExpr::Slice(t) | TypeExpr::Option(t) => self.lens_in(t, span),
            TypeExpr::Result(t, e) => {
                self.lens_in(t, span);
                self.lens_in(e, span);
            }
            TypeExpr::Named(_, args) => args.iter_mut().for_each(|t| self.lens_in(t, span)),
            TypeExpr::Void => {}
        }
    }

    fn fields(&mut self, fields: &mut [FieldDecl]) {
        fields.iter_mut().for_each(|f| self.ty(&mut f.ty, f.span));
    }

    fn variants(&mut self, variants: &mut [VariantDecl]) {
        for v in variants {
            if let Some(t) = &mut v.payload {
                self.ty(t, v.span);
            }
        }
    }

    fn sig(&mut self, sig: &mut FnSig) {
        sig.params.iter_mut().for_each(|p| self.ty(&mut p.ty, p.span));
        self.ty(&mut sig.ret, sig.span);
        self.contracts(&mut sig.contracts);
    }

    fn contracts(&mut self, cs: &mut [Contract]) {
        cs.iter_mut().for_each(|c| self.expr(&mut c.expr));
    }

    fn item(&mut self, item: &mut Item) {
        match item {
            Item::Struct(s) => {
                self.fields(&mut s.fields);
                if let Some(OpenRestField { val_ty: Some(t), span, .. }) = &mut s.open_rest {
                    self.ty(t, *span);
                }
                self.contracts(&mut s.invariants);
            }
            Item::Enum(e) => self.variants(&mut e.variants),
            Item::Fn(f) => {
                self.sig(&mut f.sig);
                self.block(&mut f.body);
            }
            Item::Spec(s) => s.sigs.iter_mut().for_each(|s| self.sig(s)),
            Item::PluginInterface(p) => p.sigs.iter_mut().for_each(|s| self.sig(s)),
            Item::Const(c) => {
                self.ty(&mut c.ty, c.span);
                self.expr(&mut c.value);
            }
            Item::Test(t) => self.block(&mut t.body),
            Item::Declare(d) => match d {
                DeclareItem::Fn(s) => self.sig(s),
                DeclareItem::Struct { fields, .. } => self.fields(fields.as_deref_mut().unwrap_or_default()),
                DeclareItem::Enum { variants, .. } => self.variants(variants.as_deref_mut().unwrap_or_default()),
                DeclareItem::Const { ty, span, .. } => self.ty(ty, *span),
            },
            Item::ExternC { .. } => {}
        }
    }

    fn block(&mut self, b: &mut Block) {
        b.stmts.iter_mut().for_each(|st| self.stmt(st));
        if let Some(e) = &mut b.tail {
            self.expr(e);
        }
    }

    fn stmt(&mut self, st: &mut Stmt) {
        match st {
            Stmt::Let { ty, value, name_span, .. } => {
                if let Some(t) = ty {
                    self.ty(t, *name_span);
                }
                self.expr(value);
            }
            Stmt::GhostBlock { body, .. } => self.block(body),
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
            Stmt::While { cond, invariants, decreases, body, .. } => {
                self.expr(cond);
                self.contracts(invariants);
                decreases.iter_mut().for_each(|e| self.expr(e));
                self.block(body);
            }
            Stmt::ForRange { start, end, invariants, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.contracts(invariants);
                self.block(body);
            }
            Stmt::Ret { value: Some(e), .. } | Stmt::Expr(e) => self.expr(e),
            Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        let span = e.span;
        match &mut e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) | ExprKind::Path(_) => {}
            ExprKind::Repeat(x, n) => {
                self.expr(x);
                self.len(n, span);
                if n.number().is_some_and(|n| n > MAX_BYTES) {
                    self.report("this array is too large for the stack".to_string(), span, "use `vec_filled` for more than 256 KiB");
                }
            }
            ExprKind::Cast(x, ty) => {
                self.expr(x);
                self.ty(ty, span);
            }
            ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Try(x) | ExprKind::Closure { body: x, .. } => self.expr(x),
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
