//! Moves the overflow checks of running totals out of `for` loops.
//!
//! `count += 1` in a loop must stop the program when `count` leaves its type, and a check in every
//! iteration keeps LLVM from vectorizing the loop. When each iteration changes the total by an
//! amount with known bounds, one test before the loop is enough: if the total still fits after every
//! iteration made its largest change, no single step can overflow. Codegen adds that test to the ones
//! `hoist` makes and keeps the checks in the second copy of the loop.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{ParamUse, ParamUses, Visit, callee_name, name_effects, use_of_arg, walk_block};
use crate::num_ranges::{ArithOp, Num, NumEnv, Range};
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopSum {
    pub name: String,
    /// The most one iteration can take away (not positive) and add (not negative).
    pub lo: i128,
    pub hi: i128,
}

#[derive(Debug, Default)]
pub struct SumPlan {
    pub sums: Vec<LoopSum>,
    /// The additions that need no check once the test has passed.
    pub spans: HashSet<(usize, usize)>,
}

/// `env` holds the names in scope just before the loop body, the loop variable included.
pub fn plan_sums(body: &Block, env: &NumEnv, uses: ParamUses) -> SumPlan {
    let Some(writes) = count_writes(body, uses) else { return SumPlan::default() };
    let fx = name_effects(body, uses);
    let mut w = Walk { env: env.clone(), steps: HashMap::new() };
    w.block(body);

    let mut seen = HashSet::new();
    let dup: HashSet<(usize, usize)> =
        w.steps.values().flatten().map(|s| s.span).filter(|s| !seen.insert(*s)).collect();

    let mut plan = SumPlan::default();
    let mut names: Vec<_> = w.steps.into_iter().collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, steps) in names {
        // Every write must be one of the steps found, to a name from outside the loop.
        if writes.assigns.get(&name) != Some(&steps.len()) || writes.passed.contains(&name) || fx.bound.contains(&name) {
            continue;
        }
        let Some(ty) = env.int_type_of(&name) else { continue };
        let lo = steps.iter().map(|s| s.change.lo.min(0)).fold(0i128, i128::saturating_add);
        let hi = steps.iter().map(|s| s.change.hi.max(0)).fold(0i128, i128::saturating_add);
        // The test must have a chance to pass for a loop of ordinary length.
        let limit = ty.limits().hi / 1024;
        if hi > limit || lo < -limit || steps.iter().any(|s| dup.contains(&s.span)) {
            continue;
        }
        plan.spans.extend(steps.iter().map(|s| s.span));
        plan.sums.push(LoopSum { name, lo, hi });
    }
    plan
}

struct Writes {
    assigns: HashMap<String, usize>,
    /// Handed to a call that may write them.
    passed: HashSet<String>,
}

/// `None` when the body has a loop or a closure: how often those run is not known here.
fn count_writes(body: &Block, uses: ParamUses) -> Option<Writes> {
    struct V<'a> {
        w: Writes,
        repeats: bool,
        uses: ParamUses<'a>,
    }
    impl Visit for V<'_> {
        fn stmt(&mut self, st: &Stmt) -> bool {
            match st {
                Stmt::While { .. } | Stmt::ForRange { .. } => self.repeats = true,
                Stmt::Assign { target, .. } => {
                    if let ExprKind::Ident(n) = &target.kind {
                        *self.w.assigns.entry(n.clone()).or_insert(0) += 1;
                    }
                }
                _ => {}
            }
            !self.repeats
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Closure { .. } | ExprKind::Supervise { .. } => self.repeats = true,
                ExprKind::Call { callee, args } => self.args(callee_name(callee), args),
                ExprKind::MethodCall { args, .. } => self.args("", args),
                _ => {}
            }
            !self.repeats
        }
    }
    impl V<'_> {
        fn args(&mut self, callee: &str, args: &[CallArg]) {
            for (i, a) in args.iter().enumerate() {
                if let ExprKind::Ident(n) = &a.expr.kind {
                    if use_of_arg(callee, i, a, self.uses) != ParamUse::Read {
                        self.w.passed.insert(n.clone());
                    }
                }
            }
        }
    }
    let mut v = V { w: Writes { assigns: HashMap::new(), passed: HashSet::new() }, repeats: false, uses };
    walk_block(&mut v, body);
    (!v.repeats).then_some(v.w)
}

struct Step {
    change: Range,
    span: (usize, usize),
}

/// Visits the statements that run at most once in an iteration, with the names in scope at each.
struct Walk {
    env: NumEnv,
    steps: HashMap<String, Vec<Step>>,
}

impl Walk {
    fn block(&mut self, b: &Block) {
        let mark = self.env.mark();
        for (i, st) in b.stmts.iter().enumerate() {
            match st {
                Stmt::Let { is_ghost: true, .. } => {}
                Stmt::Let { is_mut, name, ty, value, .. } => self.env.bind_let(name, *is_mut, ty.as_ref(), value),
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    for (holds, blk) in [(true, Some(then_blk)), (false, else_blk.as_ref())] {
                        let Some(blk) = blk else { continue };
                        let mark = self.env.mark();
                        self.env.assume(cond, holds, blk);
                        self.block(blk);
                        self.env.leave(mark);
                    }
                    self.env.assume_after(st, &b.stmts[i + 1..], b.tail.as_deref());
                }
                Stmt::Assign { target, op, value, span } => {
                    if let ExprKind::Ident(n) = &target.kind {
                        if let Some(step) = self.step(n, *op, value, *span) {
                            self.steps.entry(n.clone()).or_default().push(step);
                        }
                    }
                }
                _ => {}
            }
        }
        self.env.leave(mark);
    }

    fn step(&self, name: &str, op: AssignOp, value: &Expr, span: Span) -> Option<Step> {
        let is_total = |e: &Expr| matches!(&e.kind, ExprKind::Ident(n) if n == name);
        let (op, amount, span) = match (op, &value.kind) {
            (AssignOp::Add | AssignOp::Sub, _) => (ArithOp::of_bin(op.bin()?)?, value, span),
            (AssignOp::Set, ExprKind::Binary(b @ (BinOp::Add | BinOp::Sub), l, r)) => {
                let amount = if is_total(l) {
                    r
                } else if is_total(r) && *b == BinOp::Add {
                    l
                } else {
                    return None;
                };
                (ArithOp::of_bin(*b)?, &**amount, value.span)
            }
            _ => return None,
        };
        let Num::Int { range, .. } = self.env.num(amount) else { return None };
        let change = if op == ArithOp::Sub { range.negated() } else { range };
        Some(Step { change, span: (span.start, span.end) })
    }
}
