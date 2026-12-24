//! Finds the loops that only look for the largest or the smallest of some floats.
//!
//! `m = max_f32(m, x)` depends on the order of the numbers: `max_f32(a, b)` is `if a > b { a } else { b }`, so a NaN,
//! or a zero with a sign, gives another result in another place. Therefore LLVM leaves such a loop alone. Codegen
//! (`codegen_rust/lanes.rs`) runs it with several limits side by side, each of which starts at the old value of `m`
//! and sees its own part of the numbers, and takes the result only if it has to be the one of the loop as it is written:
//!
//! - `max(m, x)`, where `m` comes first: a NaN in `x` replaces `m`, and the next number replaces the NaN. So the
//!   result is only taken if no `x` was a NaN. Of two equal numbers the last one stays. An `m` that is a NaN before
//!   the loop is replaced by the first number, in each of the limits.
//! - `max(x, m)`, or `if x > m { m = x; }`: a NaN in `x` is left out, wherever it is. Of two equal numbers the first
//!   one stays. An `m` that is a NaN before the loop stays, in each of the limits.
//! - Equal numbers have the same bits, but for `0.0` and `-0.0`. If the largest number is a zero, then the zero that
//!   the loop would keep is also the one that its part of the numbers keeps. So when all the limits that are zero have
//!   the same sign, that is the sign. If they have not, the result is not taken.
//!
//! When a result is not taken, the loop runs again from its start. That is allowed because its body does nothing that
//! can be seen but to change the limits, which still have their old values then.

use crate::ast::*;
use crate::ast_walk::{callee_name, field_path, mentions, overlap, reads_place, root_of};
use crate::span::Span;
use crate::verify_engine::same_code;

/// `target = largest or smallest of target and value`
pub struct Limit<'a> {
    pub target: &'a Expr,
    pub value: &'a Expr,
    /// `f32` or `f64`
    pub ty: &'static str,
    pub largest: bool,
    /// The old value comes first in the comparison, so a NaN in `value` replaces it.
    pub takes_nan: bool,
    /// The statement that changes `target`.
    pub step: Span,
}

pub struct LimitLoop<'a> {
    /// The `let`s of the body, for the values.
    pub lets: Vec<&'a Stmt>,
    pub limits: Vec<Limit<'a>>,
}

pub struct LimitInput<'i> {
    pub loop_var: &'i str,
    /// `f32` or `f64`, if the value has one of these types.
    pub float_type: &'i dyn Fn(&Expr) -> Option<&'static str>,
    /// Does the program have a function of this name itself?
    pub is_own: &'i dyn Fn(&str) -> bool,
    /// Proof hints, of which nothing is left when the program runs.
    pub erased: &'i dyn Fn(&Expr) -> bool,
}

/// `body` does nothing but compute floats and keep the largest or smallest of them.
pub fn limit_loop<'a>(body: &'a Block, inp: &LimitInput) -> Option<LimitLoop<'a>> {
    let mut found = LimitLoop { lets: Vec::new(), limits: Vec::new() };
    let mut bound = vec![inp.loop_var];
    for st in &body.stmts {
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Expr(e) if (inp.erased)(e) => {}
            Stmt::Let { name, .. } => {
                // The values are computed after all the `let`s, where the name has to mean the same.
                if bound.contains(&name.as_str()) || found.limits.iter().any(|l| mentions(l.value, name)) {
                    return None;
                }
                bound.push(name);
                found.lets.push(st);
            }
            _ => found.limits.push(limit(st, inp)?),
        }
    }
    let targets: Vec<String> = found.limits.iter().map(|l| field_path(l.target)).collect::<Option<_>>()?;
    let reads = |e: &Expr| targets.iter().any(|t| reads_place(e, t));
    let lets_read = found.lets.iter().any(|st| matches!(st, Stmt::Let { value, .. } if reads(value)));
    let apart = |k: usize, l: &Limit| {
        !bound.contains(&root_of(&targets[k]))
            && !reads(l.value)
            && targets.iter().zip(&found.limits).all(|(t, o)| {
                if *t == targets[k] { (o.largest, o.takes_nan) == (l.largest, l.takes_nan) } else { !overlap(t, &targets[k]) }
            })
    };
    let ok = body.tail.is_none() && !lets_read && !targets.is_empty() && found.limits.iter().enumerate().all(|(k, l)| apart(k, l));
    ok.then_some(found)
}

fn limit<'a>(st: &'a Stmt, inp: &LimitInput) -> Option<Limit<'a>> {
    let (target, step, (largest, first, second)) = match st {
        Stmt::Assign { target, op: AssignOp::Set, value, span } => (target, *span, larger_of(value, inp)?),
        // `if x > m { m = x; }`
        Stmt::If { cond, then_blk: Block { stmts, tail: None, .. }, else_blk: None, .. } => match &stmts[..] {
            [Stmt::Assign { target, op: AssignOp::Set, value, span }] => (target, *span, picked(cond, value, target)?),
            _ => return None,
        },
        _ => return None,
    };
    let takes_nan = same_code(first, target);
    let value = if takes_nan { second } else { first };
    (takes_nan || same_code(second, target)).then_some(())?;
    Some(Limit { target, value, ty: (inp.float_type)(target)?, largest, takes_nan, step })
}

/// `(true, a, b)` for something that is `if a > b { a } else { b }`, `(false, a, b)` for `if a < b { a } else { b }`.
fn larger_of<'a>(e: &'a Expr, inp: &LimitInput) -> Option<(bool, &'a Expr, &'a Expr)> {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            let f = callee_name(callee);
            let largest = match f {
                "max_f32" | "max_f64" => true,
                "min_f32" | "min_f64" => false,
                _ => return None,
            };
            match &args[..] {
                [a, b] if !(inp.is_own)(f) => Some((largest, &a.expr, &b.expr)),
                _ => None,
            }
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => match (then_blk, else_blk) {
            (Block { stmts: s, tail: Some(a), .. }, Block { stmts: t, tail: Some(b), .. }) if s.is_empty() && t.is_empty() => picked(cond, a, b),
            _ => None,
        },
        _ => None,
    }
}

/// The same for `if cond { a } else { b }`.
fn picked<'a>(cond: &Expr, a: &'a Expr, b: &'a Expr) -> Option<(bool, &'a Expr, &'a Expr)> {
    let ExprKind::Binary(op @ (BinOp::Gt | BinOp::Lt), l, r) = &cond.kind else { return None };
    if same_code(l, a) && same_code(r, b) {
        Some((*op == BinOp::Gt, a, b))
    } else if same_code(l, b) && same_code(r, a) {
        Some((*op == BinOp::Lt, a, b))
    } else {
        None
    }
}
