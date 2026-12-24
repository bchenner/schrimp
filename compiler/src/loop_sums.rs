//! Moves the overflow checks of running totals out of `for` loops.
//!
//! `count += 1` in a loop must stop the program when `count` leaves its type, and a check in every
//! iteration keeps LLVM from vectorizing the loop. When each iteration changes the total by an
//! amount with known bounds, one test before the loop is enough: if the total still fits after every
//! iteration made its largest change, no single step can overflow. Codegen adds that test to the ones
//! `hoist` makes and keeps the checks in the second copy of the loop.
//!
//! The amounts of `s += xs[i]` are only known when the loop runs. If nothing else in the loop reads `s`,
//! the total is `OpenSum`: codegen runs the loop in blocks and measures the amounts of a block first
//! (`measured_loops`). A total can be a field of a struct (`p.sum += 1`), and is known by its path then.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{
    ParamUse, ParamUses, Visit, callee_name, changes_number, field_path, name_effects, overlap, place_name, use_of_arg, walk_block,
};
use crate::num_ranges::{ArithOp, Num, NumEnv, Range};
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopSum {
    pub name: String,
    /// The most one iteration can take away (not positive) and add (not negative).
    pub lo: i128,
    pub hi: i128,
}

/// A total whose changes have no useful bounds before the loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSum {
    pub name: String,
    /// The additions, each made at most once in an iteration.
    pub steps: Vec<(usize, usize)>,
}

#[derive(Debug, Default)]
pub struct SumPlan {
    pub sums: Vec<LoopSum>,
    /// The additions that need no check once the test has passed.
    pub spans: HashSet<(usize, usize)>,
    pub open: Vec<OpenSum>,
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
        let (all, no_calls, no_binds) = (crate::ast_walk::broken("sums_exact"), crate::ast_walk::broken("sums_passed"), crate::ast_walk::broken("sums_bound"));
        let count = |places: &[String]| places.iter().filter(|p| if all { **p == name } else { overlap(p, &name) }).count();
        if count(&writes.assigns) != steps.len() || !no_calls && count(&writes.passed) > 0 || !no_binds && fx.binds(&name) {
            continue;
        }
        let Some(ty) = env.int_type_of(&name) else { continue };
        let lo = steps.iter().map(|s| s.change.lo.min(0)).fold(0i128, i128::saturating_add);
        let hi = steps.iter().map(|s| s.change.hi.max(0)).fold(0i128, i128::saturating_add);
        // The test must have a chance to pass for a loop of ordinary length.
        let limit = ty.limits().hi / 1024;
        if steps.iter().any(|s| dup.contains(&s.span)) {
            continue;
        }
        if hi > limit || lo < -limit {
            let reads: usize = steps.iter().map(|s| s.reads).sum();
            let only_grows = steps.iter().all(|s| s.op == ArithOp::Add);
            let is_wide = ty.sure_bits() >= 32;
            if is_wide && count(&writes.seen) == reads && steps.iter().all(|s| s.total_first) && (only_grows || ty.is_signed()) {
                plan.open.push(OpenSum { name, steps: steps.iter().map(|s| s.span).collect() });
            }
            continue;
        }
        plan.spans.extend(steps.iter().map(|s| s.span));
        plan.sums.push(LoopSum { name, lo, hi });
    }
    plan
}

/// The places in a body, each as often as it is there.
#[derive(Default)]
struct Writes {
    assigns: Vec<String>,
    /// Handed to a call that may write them.
    passed: Vec<String>,
    seen: Vec<String>,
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
                Stmt::Assign { target, .. } => self.w.assigns.extend(place_name(target)),
                _ => {}
            }
            !self.repeats
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Closure { .. } | ExprKind::Supervise { .. } => self.repeats = true,
                ExprKind::Call { callee, args } => self.args(callee_name(callee), args),
                ExprKind::MethodCall { receiver, method, args } => {
                    if changes_number(method) {
                        self.w.passed.extend(place_name(receiver));
                    }
                    self.args("", args);
                }
                _ => {}
            }
            let path = field_path(e);
            let inside = path.is_none();
            self.w.seen.extend(path);
            !self.repeats && inside
        }
    }
    impl V<'_> {
        fn args(&mut self, callee: &str, args: &[CallArg]) {
            for (i, a) in args.iter().enumerate() {
                if use_of_arg(callee, i, a, self.uses) != ParamUse::Read {
                    self.w.passed.extend(place_name(&a.expr));
                }
            }
        }
    }
    let mut v = V { w: Writes::default(), repeats: false, uses };
    walk_block(&mut v, body);
    (!v.repeats).then_some(v.w)
}

struct Step {
    change: Range,
    span: (usize, usize),
    op: ArithOp,
    /// `s + x`, not `x + s`.
    total_first: bool,
    /// How often the step names the total.
    reads: usize,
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
                    if let Some(p) = field_path(target) {
                        if let Some(step) = self.step(&p, *op, value, *span) {
                            self.steps.entry(p).or_default().push(step);
                        }
                    }
                }
                _ => {}
            }
        }
        self.env.leave(mark);
    }

    fn step(&self, name: &str, op: AssignOp, value: &Expr, span: Span) -> Option<Step> {
        let is_total = |e: &Expr| field_path(e).is_some_and(|p| p == name);
        let (op, amount, span, reads) = match (op, &value.kind) {
            (AssignOp::Add | AssignOp::Sub, _) => (ArithOp::of_bin(op.bin()?)?, value, span, 1),
            (AssignOp::Set, ExprKind::Binary(b @ (BinOp::Add | BinOp::Sub), l, r)) => {
                let amount = if is_total(l) {
                    r
                } else if is_total(r) && *b == BinOp::Add {
                    l
                } else {
                    return None;
                };
                (ArithOp::of_bin(*b)?, &**amount, value.span, 2)
            }
            _ => return None,
        };
        let Num::Int { range, .. } = self.env.num(amount) else { return None };
        let change = if op == ArithOp::Sub { range.negated() } else { range };
        let total_first = reads == 1 || matches!(&value.kind, ExprKind::Binary(_, l, _) if is_total(l));
        Some(Step { change, span: (span.start, span.end), op, total_first, reads })
    }
}
