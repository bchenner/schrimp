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
//!
//! In `counts[x] += 1` every element is such a total (`ListSum`). The test before the loop looks at the largest one.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{
    ParamUse, ParamUses, Visit, callee_name, field_path, name_effects, overlap, place_name, use_of_arg, walk_block,
};
use crate::num_ranges::{ArithOp, IntTy, Num, NumEnv, Range, same_number};
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopSum {
    pub name: String,
    pub ty: IntTy,
    /// The most one iteration can take away (not positive) and add (not negative).
    pub lo: i128,
    pub hi: i128,
    /// The additions, each made at most once in an iteration.
    pub steps: Vec<(usize, usize)>,
    /// Nothing else in the loop reads the total.
    pub alone: bool,
}

/// A total whose changes have no useful bounds before the loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSum {
    pub name: String,
    /// The additions, each made at most once in an iteration.
    pub steps: Vec<(usize, usize)>,
}

/// Elements of a list that the loop does nothing with but add numbers with known bounds, and read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSum {
    pub list: String,
    /// The most one iteration can change an element.
    pub lo: i128,
    pub hi: i128,
    pub steps: Vec<(usize, usize)>,
}

#[derive(Debug, Default)]
pub struct SumPlan {
    pub sums: Vec<LoopSum>,
    /// The additions that need no check once the test has passed.
    pub spans: HashSet<(usize, usize)>,
    pub open: Vec<OpenSum>,
    /// Not in `spans`: the test takes some time, so it is up to the caller.
    pub lists: Vec<ListSum>,
}

/// `env` holds the names in scope just before the loop body, the loop variable included.
pub fn plan_sums(body: &Block, env: &NumEnv, uses: ParamUses) -> SumPlan {
    let Some(writes) = count_writes(body, uses) else { return SumPlan::default() };
    let fx = name_effects(body, uses);
    let mut w = Walk { env: env.clone(), steps: HashMap::new(), list_steps: HashMap::new() };
    w.block(body);

    let mut seen = HashSet::new();
    let dup: HashSet<(usize, usize)> =
        w.steps.values().chain(w.list_steps.values()).flatten().map(|s| s.span).filter(|s| !seen.insert(*s)).collect();
    let per_round = |steps: &[Step]| {
        let lo = steps.iter().map(|s| s.change.lo.min(0)).fold(0i128, i128::saturating_add);
        let hi = steps.iter().map(|s| s.change.hi.max(0)).fold(0i128, i128::saturating_add);
        (lo, hi)
    };

    let mut plan = SumPlan::default();
    let mut lists: Vec<_> = w.list_steps.into_iter().collect();
    lists.sort_by(|a, b| a.0.cmp(&b.0));
    for (list, steps) in lists {
        let any = |places: &[String]| places.iter().any(|p| overlap(p, &list));
        let changes = writes.assigns.iter().filter(|p| overlap(p, &list)).count();
        if changes != steps.len() || any(&writes.passed) || any(&writes.receivers) || fx.binds(&list) || fx.resizes(&list) {
            continue;
        }
        let (lo, hi) = per_round(&steps);
        let room = |s: &Step| s.ty.is_some_and(|t| hi <= t.limits().hi / 1024 && lo >= -(t.limits().hi / 1024));
        if (lo, hi) != (0, 0) && steps.iter().all(|s| room(s) && !dup.contains(&s.span)) {
            plan.lists.push(ListSum { list, lo, hi, steps: steps.iter().map(|s| s.span).collect() });
        }
    }
    let mut names: Vec<_> = w.steps.into_iter().collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, steps) in names {
        // Every write must be one of the steps found, to a name from outside the loop.
        let count = |places: &[String]| places.iter().filter(|p| overlap(p, &name)).count();
        if count(&writes.assigns) != steps.len() || count(&writes.passed) > 0 || fx.binds(&name) {
            continue;
        }
        let Some(ty) = env.int_type_of(&name) else { continue };
        let (lo, hi) = per_round(&steps);
        // The test must have a chance to pass for a loop of ordinary length.
        let limit = ty.limits().hi / 1024;
        if steps.iter().any(|s| dup.contains(&s.span)) {
            continue;
        }
        let reads: usize = steps.iter().map(|s| s.reads).sum();
        let alone = count(&writes.seen) == reads;
        if hi > limit || lo < -limit {
            let only_grows = steps.iter().all(|s| s.op == ArithOp::Add);
            let is_wide = ty.sure_bits() >= 32;
            if is_wide && alone && steps.iter().all(|s| s.total_first) && (only_grows || ty.is_signed()) {
                plan.open.push(OpenSum { name, steps: steps.iter().map(|s| s.span).collect() });
            }
            continue;
        }
        let steps: Vec<_> = steps.iter().map(|s| s.span).collect();
        plan.spans.extend(steps.iter().copied());
        plan.sums.push(LoopSum { name, ty, lo, hi, steps, alone });
    }
    plan
}

/// The places in a body, each as often as it is there.
#[derive(Default)]
struct Writes {
    assigns: Vec<String>,
    /// Handed to a call that may write them.
    passed: Vec<String>,
    /// Asked to do something other than tell their length.
    receivers: Vec<String>,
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
                    self.args("", args);
                    if method != "len" {
                        self.w.receivers.extend(place_name(receiver));
                    }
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

/// What `total += x`, `total -= x`, `total = total + x` and the like do to `total`.
pub struct Change<'e> {
    pub op: ArithOp,
    pub amount: &'e Expr,
    /// The arithmetic: the assignment, or the value of a plain one.
    pub span: (usize, usize),
    /// How often it names the total.
    reads: usize,
    total_first: bool,
}

pub fn change_of<'e>(total: &Expr, op: AssignOp, value: &'e Expr, span: Span) -> Option<Change<'e>> {
    let is_total = |e: &Expr| same_number(e, total);
    match (op, &value.kind) {
        (AssignOp::Add | AssignOp::Sub, _) => {
            Some(Change { op: ArithOp::of_bin(op.bin()?)?, amount: value, span: (span.start, span.end), reads: 1, total_first: true })
        }
        (AssignOp::Set, ExprKind::Binary(b @ (BinOp::Add | BinOp::Sub), l, r)) => {
            let total_first = is_total(l);
            if !total_first && !(is_total(r) && *b == BinOp::Add) {
                return None;
            }
            let amount = if total_first { r } else { l };
            Some(Change { op: ArithOp::of_bin(*b)?, amount, span: (value.span.start, value.span.end), reads: 2, total_first })
        }
        _ => None,
    }
}

struct Step {
    /// The type of the total, where it is known.
    ty: Option<IntTy>,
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
    /// The same for elements, by their list.
    list_steps: HashMap<String, Vec<Step>>,
}

impl Walk {
    fn block(&mut self, b: &Block) {
        let mark = self.env.mark();
        for (i, st) in b.stmts.iter().enumerate() {
            match st {
                Stmt::Const(c) => self.env.bind_let(&c.name, false, Some(&c.ty), &c.value),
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
                    let (place, steps) = match &target.kind {
                        ExprKind::Index(list, _) => (field_path(list), &mut self.list_steps),
                        _ => (field_path(target), &mut self.steps),
                    };
                    if let (Some(p), Some(step)) = (place, step(&self.env, target, *op, value, *span)) {
                        steps.entry(p).or_default().push(step);
                    }
                }
                _ => {}
            }
        }
        self.env.leave(mark);
    }
}

fn step(env: &NumEnv, total: &Expr, op: AssignOp, value: &Expr, span: Span) -> Option<Step> {
    let Change { op, amount, span, reads, total_first } = change_of(total, op, value, span)?;
    let (Num::Int { ty, .. }, Num::Int { range, .. }) = (env.num(total), env.num(amount)) else { return None };
    let change = if op == ArithOp::Sub { range.negated() } else { range };
    Some(Step { ty, change, span, op, total_first, reads })
}
