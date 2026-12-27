//! Puts numbers in the place of constants in `[T; N]` and `[x; N]`, so that every later pass sees how long
//! an array is.
//!
//! It runs before `comptime` code does: the length is part of a type, and types come first. The constant
//! must therefore be a number, or be made from numbers and such constants with `+ - * / %`.

use std::collections::HashMap;

use crate::ast::*;
use crate::ast_walk::{VisitMut, walk_block_mut, walk_expr_mut, walk_item_mut, walk_stmt_mut, walk_type_mut};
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
    prog.items.iter_mut().for_each(|item| walk_item_mut(&mut lens, item));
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
}

impl VisitMut for Lens<'_> {
    fn block(&mut self, b: &mut Block) {
        let saved = self.consts.clone();
        walk_block_mut(self, b);
        self.consts = saved;
    }

    fn stmt(&mut self, st: &mut Stmt) {
        walk_stmt_mut(self, st);
        if let Stmt::Const(c) = st {
            self.consts.insert(c.name.clone(), c.value.clone());
        }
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
        walk_type_mut(self, ty, span);
        if matches!(ty, TypeExpr::Array(..)) && size(ty) > MAX_BYTES {
            let msg = format!("`{}` is too large for the stack", ty.format());
            self.report(msg, span, "use a `Vec` for more than 256 KiB");
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        walk_expr_mut(self, e);
        if matches!(&e.kind, ExprKind::Repeat(_, n) if n.number().is_some_and(|n| n > MAX_BYTES)) {
            self.report("this array is too large for the stack".to_string(), e.span, "use `vec_filled` for more than 256 KiB");
        }
    }
}
