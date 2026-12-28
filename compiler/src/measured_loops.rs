//! Finds the loops whose overflow checks one look at their numbers can replace.
//!
//! A check that can leave a loop in every iteration keeps LLVM from vectorizing it. Whether
//! `out[i] = xs[i] * 3 + k` can overflow depends on `k` and on how large the elements are, and both can be
//! known before anything is computed. Codegen runs such a loop in blocks. For each block it measures the
//! smallest and the largest element of the slices that count (a loop that LLVM does vectorize), follows
//! the arithmetic of the body on those ranges, and picks one of two copies of the loop:
//!
//! ```text
//! let x = measure(xs[from..to]);
//! if (x * 3).fits_u32() && (x * 3 + k).fits_u32() { this block without overflow checks }
//! else                                            { this block with every check }
//! ```
//!
//! What the program does stays the same, down to the element it was at when it stopped: no number wraps,
//! because no copy without checks starts before all its numbers are known to fit.
//!
//! A loop that writes nothing but a few numbers (`s += xs[i]`) is measured while it runs. If the
//! measurements do not rule an overflow out, the numbers get their old values back and the block runs
//! again with every check. Up to the first overflow both copies compute the same, so whatever stops the
//! first one stops the second one too.
//!
//! The rules that keep this sound: every operator that would have a check is a step with a check here,
//! whether its branch runs or not; an element is measured only if nothing in the loop writes it before it
//! is read (`Walk::is_measurable`); and a range that is not known (`None`) fails every check that needs it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{
    NameEffects, ParamUses, Visit, callee_name, field_path, is_in, name_effects, overlap, place_name, reads_place, vector_load, vector_store,
    walk_block, walk_expr,
};
use crate::builtins::is_number_type;
use crate::hoist::{HoistCheck, Poly};
use crate::loop_sums::OpenSum;
use crate::num_ranges::{ArithOp, IntTy, Num, NumEnv, Range};
use crate::span::Span;

type SpanKey = (usize, usize);

fn key(s: Span) -> SpanKey {
    (s.start, s.end)
}

pub struct MeasuredInput<'i, 'a> {
    pub loop_var: &'i str,
    pub body: &'a Block,
    /// The names in scope just before the body, the loop variable included.
    pub env: &'i NumEnv,
    pub param_uses: ParamUses<'i>,
    pub fns: &'i QuietFns,
    /// Totals whose additions have no useful bounds before the loop.
    pub totals: &'i [OpenSum],
    /// Arithmetic that needs no check for another reason.
    pub fits: &'i dyn Fn(&SpanKey) -> bool,
    /// The accesses that tests before this loop or a loop around it cover.
    pub covered: [&'i HashMap<SpanKey, HoistCheck>; 2],
    /// Another access may stay with its test in the loop.
    pub any_index: bool,
    /// Proof hints, of which nothing is left when the program runs.
    pub erased: &'i dyn Fn(&Expr) -> bool,
}

impl<'i> MeasuredInput<'i, '_> {
    fn covered(&self, e: &Expr) -> Option<&'i HoistCheck> {
        // A look at the elements of a table would take as long as the loop.
        self.covered.iter().find_map(|c| c.get(&key(e.span))).filter(|c| !c.table)
    }

    /// The index of an access that is covered, if it is the same in every round of the loops inside of this one.
    fn index_of(c: &HoistCheck) -> Option<&Poly> {
        c.index.first().filter(|_| c.index.len() == 1)
    }
}

/// The range of a value: known now, or the result of a step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Val {
    Known(Range),
    Step(usize),
}

#[derive(Debug, Clone)]
pub enum What<'a> {
    /// The elements that the block reads through this access.
    Load(&'a Expr),
    /// The values of the loop variable in the block.
    LoopVar,
    /// A number that the loop does not change.
    Fixed(&'a Expr),
    Arith(ArithOp, Val, Val),
    Neg(Val),
    Abs(Val),
    /// Either of the two.
    Join(Val, Val),
    /// The part inside bounds that hold for another reason.
    Clip(Val, Range),
    /// The value in another type, which may be anything if it does not fit there.
    Cast(Val, IntTy),
    /// A total after any of the iterations, each of which adds a number of this range or nothing.
    Total(String, Val),
}

#[derive(Debug, Clone)]
pub struct Step<'a> {
    pub what: What<'a>,
    /// The type of the result, where it is known.
    pub ty: Option<IntTy>,
    /// The result has to fit that type.
    pub check: bool,
}

#[derive(Debug)]
pub struct MeasuredLoop<'a> {
    /// In the order in which they can be computed.
    pub steps: Vec<Step<'a>>,
    /// The `let`s of the body that the indexes of the loads need.
    pub lets: Vec<&'a Stmt>,
    /// The operators that need no check once all steps passed.
    pub fits: HashSet<SpanKey>,
    /// The names from outside that the loop writes, if they are plain numbers and it writes nothing else.
    pub only_writes: Option<Vec<String>>,
}

/// Larger bodies are not copied once more.
const MAX_SIZE: usize = 400;

impl<'a> MeasuredLoop<'a> {
    /// The elements to measure, by the number of their step.
    pub fn loads(&self) -> impl Iterator<Item = (usize, &'a Expr)> + '_ {
        self.steps.iter().enumerate().filter_map(|(k, s)| if let What::Load(e) = s.what { Some((k, e)) } else { None })
    }

    /// Is it worth a look at every block? Without elements and totals one look is enough for the loop.
    pub fn in_blocks(&self) -> bool {
        self.steps.iter().any(|s| matches!(s.what, What::Load(_) | What::Total(..)))
    }
}

/// The ranges after one iteration, and how large the body is.
fn walked<'i, 'a>(inp: &'i MeasuredInput<'i, 'a>) -> Option<(Walk<'i, 'a>, usize)> {
    let mut q = Quiet { inp: Some(inp), fns: inp.fns, ok: true, size: 0 };
    walk_block(&mut q, inp.body);
    if !q.ok || q.size > MAX_SIZE {
        return None;
    }
    let mut w = Walk {
        inp,
        fx: name_effects(inp.body, inp.param_uses),
        env: inp.env.clone(),
        names: Vec::new(),
        fixed: HashMap::new(),
        loads: BTreeMap::new(),
        changes: BTreeMap::new(),
        steps: Vec::new(),
        fits: HashSet::new(),
        failed: false,
    };
    w.block(inp.body);
    (!w.failed).then_some((w, q.size))
}

/// The number of expressions in a body that only computes, without a check that is left to make in the loop (but one of
/// an index, if that is allowed).
pub fn size_without_checks(inp: &MeasuredInput) -> Option<usize> {
    let (w, size) = walked(inp)?;
    w.fits.is_empty().then_some(size)
}

pub fn measured_loop<'a>(inp: &MeasuredInput<'_, 'a>) -> Option<MeasuredLoop<'a>> {
    let (mut w, _) = walked(inp)?;
    for (name, change) in std::mem::take(&mut w.changes) {
        let ty = inp.env.int_type_of(&name)?;
        w.steps.push(Step { what: What::Total(name, change), ty: Some(ty), check: true });
    }
    if w.fits.is_empty() {
        return None;
    }
    // With a name inside that hides one that never changes, the writes are to the one inside.
    let outside = w.fx.written.iter().filter(|n| inp.env.can_change(n) || !w.fx.binds(n));
    let written: Option<BTreeSet<String>> = outside.map(|n| inp.env.plain_number(n).map(String::from)).collect();
    let only_writes = written.map(|w| w.into_iter().collect());
    let (steps, fits) = (needed(w.steps), w.fits);
    let mut lets = Vec::new();
    for s in &steps {
        if let What::Load(e) = s.what {
            lets_for(e, inp, &mut lets)?;
        }
    }
    Some(MeasuredLoop { steps, lets, fits, only_writes })
}

/// Only the steps that a check depends on, numbered again.
fn needed(steps: Vec<Step>) -> Vec<Step> {
    let mut keep: Vec<bool> = steps.iter().map(|s| s.check).collect();
    for k in (0..steps.len()).rev() {
        if keep[k] {
            let mut use_of = |v: &Val| if let Val::Step(j) = v { keep[*j] = true };
            match &steps[k].what {
                What::Load(_) | What::LoopVar | What::Fixed(_) => {}
                What::Arith(_, a, b) | What::Join(a, b) => [a, b].into_iter().for_each(use_of),
                What::Neg(a) | What::Abs(a) | What::Clip(a, _) | What::Cast(a, _) | What::Total(_, a) => use_of(a),
            }
        }
    }
    let mut kept = Vec::new();
    let mut number = vec![0; steps.len()];
    for (k, s) in steps.into_iter().enumerate().filter(|(k, _)| keep[*k]) {
        let at = |v: Val| if let Val::Step(j) = v { Val::Step(number[j]) } else { v };
        let what = match s.what {
            What::Arith(op, a, b) => What::Arith(op, at(a), at(b)),
            What::Join(a, b) => What::Join(at(a), at(b)),
            What::Neg(a) => What::Neg(at(a)),
            What::Abs(a) => What::Abs(at(a)),
            What::Clip(a, r) => What::Clip(at(a), r),
            What::Cast(a, t) => What::Cast(at(a), t),
            What::Total(n, a) => What::Total(n, at(a)),
            same @ (What::Load(_) | What::LoopVar | What::Fixed(_)) => same,
        };
        number[k] = kept.len();
        kept.push(Step { what, ..s });
    }
    kept
}

/// Adds the `let`s that `e` needs in a loop of its own, each after the ones it needs itself.
fn lets_for<'a>(e: &Expr, inp: &MeasuredInput<'_, 'a>, out: &mut Vec<&'a Stmt>) -> Option<()> {
    fn find<'a>(b: &'a Block, name: &str, found: &mut Vec<&'a Stmt>) {
        for st in &b.stmts {
            match st {
                Stmt::Let { name: n, .. } if n == name => found.push(st),
                Stmt::If { then_blk, else_blk, .. } => {
                    find(then_blk, name, found);
                    else_blk.iter().for_each(|b| find(b, name, found));
                }
                _ => {}
            }
        }
    }
    struct Names(Vec<String>);
    impl Visit for Names {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::Ident(n) = &e.kind {
                self.0.push(n.clone());
            }
            true
        }
    }
    let bound = name_effects(inp.body, inp.param_uses).bound;
    let mut names = Names(Vec::new());
    walk_expr(&mut names, e);
    for n in names.0.iter().filter(|n| bound.contains(*n)) {
        let mut found = Vec::new();
        find(inp.body, n, &mut found);
        // One meaning in the whole body, and nothing around it that a use before the `let` could mean.
        let (&[st], false) = (&found[..], inp.env.knows(n)) else { return None };
        let Stmt::Let { is_mut: false, is_ghost: false, value, .. } = st else { return None };
        if !out.iter().any(|o| std::ptr::eq(*o, st)) {
            lets_for(value, inp, out)?;
            out.push(st);
        }
    }
    Some(())
}

const ZERO: Val = Val::Known(Range { lo: 0, hi: 0 });

/// Follows the ranges through one iteration in which every branch is taken.
struct Walk<'i, 'a> {
    inp: &'i MeasuredInput<'i, 'a>,
    fx: NameEffects,
    env: NumEnv,
    /// The names that the body binds, innermost last, and what each may have been so far.
    names: Vec<(String, Option<Val>)>,
    fixed: HashMap<String, Val>,
    loads: BTreeMap<(String, Poly), Val>,
    /// What one iteration adds to each total.
    changes: BTreeMap<String, Val>,
    steps: Vec<Step<'a>>,
    fits: HashSet<SpanKey>,
    failed: bool,
}

impl<'a> Walk<'_, 'a> {
    fn step(&mut self, what: What<'a>) -> Val {
        self.steps.push(Step { what, ty: None, check: false });
        Val::Step(self.steps.len() - 1)
    }

    fn join(&mut self, a: Val, b: Val) -> Val {
        match (a, b) {
            (Val::Known(x), Val::Known(y)) => Val::Known(x.join(y)),
            _ if a == b => a,
            _ => self.step(What::Join(a, b)),
        }
    }

    /// Runs `f` in a scope of its own.
    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let (mark, names) = (self.env.mark(), self.names.len());
        let r = f(self);
        self.env.leave(mark);
        self.names.truncate(names);
        r
    }

    fn block(&mut self, b: &'a Block) -> Option<Val> {
        self.scoped(|w| {
            for (i, st) in b.stmts.iter().enumerate() {
                w.stmt(st);
                w.env.assume_after(st, &b.stmts[i + 1..], b.tail.as_deref());
            }
            w.eval(b.tail.as_deref()?)
        })
    }

    fn branch(&mut self, cond: &Expr, holds: bool, b: &'a Block) -> Option<Val> {
        self.scoped(|w| {
            w.env.assume(cond, holds, b);
            w.block(b)
        })
    }

    fn stmt(&mut self, st: &'a Stmt) {
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } | Stmt::Cont(_) => {}
            Stmt::Const(c) => {
                let v = self.eval(&c.value);
                self.env.bind_let(&c.name, false, Some(&c.ty), &c.value);
                self.names.push((c.name.clone(), v));
            }
            Stmt::Let { name, is_mut, ty, value, .. } => {
                let v = self.eval(value);
                self.env.bind_let(name, *is_mut, ty.as_ref(), value);
                self.names.push((name.clone(), v));
            }
            Stmt::Assign { target, op, value, span } => self.assign(target, *op, value, *span),
            Stmt::If { cond, then_blk, else_blk, .. } => {
                self.eval(cond);
                self.branch(cond, true, then_blk);
                if let Some(b) = else_blk {
                    self.branch(cond, false, b);
                }
            }
            Stmt::Expr(e) if (self.inp.erased)(e) => {}
            Stmt::Expr(e) => drop(self.eval(e)),
            Stmt::Ret { .. } | Stmt::Break(_) | Stmt::While { .. } | Stmt::ForRange { .. } => self.failed = true,
        }
    }

    fn assign(&mut self, target: &'a Expr, op: AssignOp, value: &'a Expr, span: Span) {
        let name = field_path(target).unwrap_or_default();
        if self.total(&name, op, value, span) {
            return;
        }
        let new = match op.bin().map(ArithOp::of_bin) {
            None => self.eval(value),
            Some(Some(op)) => self.arith(op, target, value, span),
            Some(None) => {
                self.eval(value);
                None
            }
        };
        if let Some(k) = self.names.iter().rposition(|(x, _)| *x == name) {
            // Which branches run is not known, so the old value may still be there.
            self.names[k].1 = match (self.names[k].1, new) {
                (Some(a), Some(b)) => Some(self.join(a, b)),
                _ => None,
            };
        }
    }

    /// `s += x` for one of the totals.
    fn total(&mut self, name: &str, op: AssignOp, value: &'a Expr, span: Span) -> bool {
        let is_step = |sp: Span| self.inp.totals.iter().any(|t| t.name == name && t.steps.contains(&key(sp)));
        let (op, amount, span) = match (op.bin(), &value.kind) {
            (Some(b), _) if is_step(span) => (b, value, span),
            (None, ExprKind::Binary(b, _, r)) if is_step(value.span) => (*b, &**r, value.span),
            _ => return false,
        };
        let signed = self.inp.env.int_type_of(name).is_some_and(IntTy::is_signed);
        self.failed |= op == BinOp::Sub && !signed;
        let Some(amount) = self.eval(amount) else {
            self.failed = true;
            return true;
        };
        let change = if op == BinOp::Sub { self.step(What::Neg(amount)) } else { amount };
        let change = self.join(change, ZERO);
        let all = match self.changes.get(name) {
            Some(before) => self.step(What::Arith(ArithOp::Add, *before, change)),
            None => change,
        };
        self.changes.insert(name.to_string(), all);
        self.fits.insert(key(span));
        true
    }

    fn arith(&mut self, op: ArithOp, l: &'a Expr, r: &'a Expr, span: Span) -> Option<Val> {
        let vals = (self.eval(l), self.eval(r));
        let ty = match (self.env.num(l), self.env.num(r)) {
            (Num::NotInt, _) | (_, Num::NotInt) => return None,
            (Num::Int { ty: x, .. }, Num::Int { ty: y, .. }) => x.or(y),
            _ => {
                self.failed = true;
                return None;
            }
        };
        let check = !(self.inp.fits)(&key(span)) && !self.env.always_fits(op, l, r);
        if check {
            self.fits.insert(key(span));
        }
        match vals {
            (Some(Val::Known(x)), Some(Val::Known(y))) if !check => Some(Val::Known(op.on(x, y))),
            // With nothing to measure the check would fail every time.
            (Some(a), Some(b)) if !check || matches!((a, b), (Val::Step(_), _) | (_, Val::Step(_))) => {
                self.failed |= check && ty.is_none();
                self.steps.push(Step { what: What::Arith(op, a, b), ty, check });
                Some(Val::Step(self.steps.len() - 1))
            }
            _ => {
                self.failed |= check;
                None
            }
        }
    }

    /// `-x` and `x.abs()`.
    fn one_sided(&mut self, e: &Expr, x: Option<Val>, ty: Option<IntTy>, always_fits: bool, what: fn(Val) -> What<'a>) -> Option<Val> {
        let check = !always_fits && !(self.inp.fits)(&key(e.span));
        if check {
            self.failed |= !matches!(x, Some(Val::Step(_))) || ty.is_none();
            self.fits.insert(key(e.span));
        }
        self.steps.push(Step { what: what(x?), ty, check });
        Some(Val::Step(self.steps.len() - 1))
    }

    /// Visits every operator in `e` and returns the range of its value, if that is an integer it can follow.
    fn eval(&mut self, e: &'a Expr) -> Option<Val> {
        let ty = match self.env.num(e) {
            Num::Int { ty, .. } => ty,
            _ => None,
        };
        let v = match &e.kind {
            ExprKind::Int(n) => Some(Val::Known(Range { lo: *n, hi: *n })),
            ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Path(_) => None,
            ExprKind::Ident(n) => self.name(n, e, ty),
            ExprKind::Field(..) => field_path(e).filter(|_| ty.is_some()).and_then(|p| {
                let same = match p.strip_suffix(".len").filter(|xs| self.inp.env.is_list(xs)) {
                    Some(xs) => !self.fx.binds(xs) && !self.fx.resizes(xs),
                    None => self.fx.keeps(&p) && self.inp.env.int_type_of(&p).is_some(),
                };
                same.then(|| self.fixed(p, e))
            }),
            ExprKind::Index(..) => self.load(e),
            ExprKind::Unary(UnOp::Neg, x) => {
                let v = self.eval(x);
                match self.env.num(x) {
                    Num::NotInt => None,
                    n => {
                        let fits = matches!(x.kind, ExprKind::Int(_)) || matches!(n, Num::Int { .. }) && self.env.neg_always_fits(x);
                        self.one_sided(e, v, ty, fits, What::Neg)
                    }
                }
            }
            ExprKind::Unary(UnOp::Not, x) => {
                self.eval(x);
                None
            }
            ExprKind::Binary(op, l, r) => match ArithOp::of_bin(*op) {
                Some(op) => self.arith(op, l, r, e.span),
                None => {
                    let a = self.eval(l);
                    self.eval(r);
                    let by_positive = matches!(self.env.num(r), Num::Int { range, .. } if range.lo > 0);
                    match (op, a) {
                        // Between the left side and zero, or -1 for a shift.
                        (BinOp::Shr, Some(a)) => Some(self.join(a, Val::Known(Range { lo: -1, hi: 0 }))),
                        (BinOp::Div | BinOp::Mod, Some(a)) if by_positive => Some(self.join(a, ZERO)),
                        _ => None,
                    }
                }
            },
            ExprKind::Cast(x, _) => {
                let v = self.eval(x);
                match (v, ty, self.env.num(x)) {
                    (Some(v), Some(to), Num::Int { ty: from, .. }) => match from {
                        Some(from) if from.values().within(to.limits()) => Some(v),
                        _ => Some(self.step(What::Cast(v, to))),
                    },
                    _ => None,
                }
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.eval(cond);
                match (self.branch(cond, true, then_blk), self.branch(cond, false, else_blk)) {
                    (Some(a), Some(b)) => Some(self.join(a, b)),
                    _ => None,
                }
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::Call { callee, args } => {
                let vals: Vec<Option<Val>> = args.iter().map(|a| self.eval(&a.expr)).collect();
                let f = callee_name(callee);
                let picks = ["min_", "max_", "clamp_"].iter().any(|p| f.starts_with(p)) && !self.inp.fns.all.contains(f);
                // The result is one of the numbers.
                vals.into_iter().filter(|_| picks).reduce(|all, y| Some(self.join(all?, y?))).flatten()
            }
            ExprKind::MethodCall { receiver, method, args } => {
                let x = self.eval(receiver);
                let ys: Vec<Option<Val>> = args.iter().map(|a| self.eval(&a.expr)).collect();
                match (method.as_str(), self.env.num(receiver)) {
                    ("abs", Num::Unknown) => self.one_sided(e, None, None, false, What::Abs),
                    ("abs", Num::Int { ty: of, range }) => {
                        let fits = of.is_some_and(|t| range.lo > t.limits().lo);
                        self.one_sided(e, x, ty, fits, What::Abs)
                    }
                    // The result is one of the numbers.
                    ("min" | "max" | "clamp", _) => ys.into_iter().fold(x, |all, y| Some(self.join(all?, y?))),
                    _ => None,
                }
            }
            ExprKind::Str(_)
            | ExprKind::IndexOr { .. }
            | ExprKind::SliceIndex { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::Repeat(..)
            | ExprKind::Match { .. }
            | ExprKind::Supervise { .. }
            | ExprKind::Comptime(_)
            | ExprKind::Closure { .. }
            | ExprKind::Try(_) => {
                self.failed = true;
                None
            }
        };
        match (v, self.known(e)) {
            (Some(Val::Step(_)), Some(r)) if r.within(Range { lo: -(1 << 16), hi: 1 << 16 }) && matches!(e.kind, ExprKind::Cast(..)) => {
                // Eight and sixteen bits are few enough in a wider type: no need to measure them.
                Some(Val::Known(r))
            }
            (Some(v @ Val::Step(_)), Some(r)) if !matches!(e.kind, ExprKind::Index(..)) => Some(self.step(What::Clip(v, r))),
            (v, r) => v.or(r.map(Val::Known)),
        }
    }

    /// The bounds that `num_ranges` found, if they say more than the type of a large integer does.
    fn known(&self, e: &Expr) -> Option<Range> {
        let Num::Int { ty: Some(t), range } = self.env.num(e) else { return None };
        let all = t.limits();
        (t.sure_bits() < 32 || range.hi < all.hi && (range.lo > all.lo || !t.is_signed())).then_some(range)
    }

    fn name(&mut self, n: &str, e: &'a Expr, ty: Option<IntTy>) -> Option<Val> {
        if let Some((_, v)) = self.names.iter().rev().find(|(x, _)| x == n) {
            return *v;
        }
        if ty.is_none() || self.fx.written.contains(n) || !self.inp.env.knows(n) {
            return None;
        }
        if n != self.inp.loop_var {
            return Some(self.fixed(n.to_string(), e));
        }
        let v = self.fixed.get(n).copied().unwrap_or_else(|| self.step(What::LoopVar));
        self.fixed.insert(n.to_string(), v);
        Some(v)
    }

    fn fixed(&mut self, name: String, e: &'a Expr) -> Val {
        let v = self.fixed.get(&name).copied().unwrap_or_else(|| self.step(What::Fixed(e)));
        self.fixed.insert(name, v);
        v
    }

    fn load(&mut self, e: &'a Expr) -> Option<Val> {
        let c = self.inp.covered(e).filter(|c| self.is_measurable(e, c))?;
        let at = (c.slice.clone(), MeasuredInput::index_of(c)?.clone());
        let v = self.loads.get(&at).copied().unwrap_or_else(|| self.step(What::Load(e)));
        self.loads.insert(at, v);
        Some(v)
    }

    /// Has the element the value it had before the block when the loop reads it? Yes if the loop does not
    /// write the slice. Yes too if every iteration keeps to an element of its own (`xs[i] = xs[i] * 3`)
    /// and writes it at the very end.
    fn is_measurable(&self, e: &Expr, c: &HoistCheck) -> bool {
        let Some(index) = MeasuredInput::index_of(c).filter(|_| c.lanes == 1 && matches!(&e.kind, ExprKind::Index(..))) else { return false };
        if !self.fx.writes(&c.slice) {
            return true;
        }
        let body = self.inp.body;
        let Some(Stmt::Assign { target, .. }) = body.stmts.last().filter(|_| body.tail.is_none()) else { return false };
        let writes_last = matches!(&target.kind, ExprKind::Index(xs, _) if field_path(xs).is_some_and(|p| p == c.slice));
        let moves: Vec<_> = index.terms.iter().filter(|t| t.vars.iter().any(|v| v == self.inp.loop_var)).collect();
        let own_element = matches!(moves[..], [t] if t.vars.len() == 1);
        let mut a = Accesses { inp: self.inp, slice: &c.slice, index, same: true, writes: 0 };
        walk_block(&mut a, body);
        writes_last && own_element && a.same && a.writes == 1
    }
}

/// Looks for uses of `slice` other than `slice[index]`.
struct Accesses<'i, 'a> {
    inp: &'i MeasuredInput<'i, 'a>,
    slice: &'i str,
    index: &'i Poly,
    same: bool,
    writes: usize,
}

impl Visit for Accesses<'_, '_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        if let Stmt::Assign { target, .. } = st {
            self.writes += usize::from(place_name(target).is_some_and(|p| overlap(&p, self.slice)));
        }
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        if let ExprKind::Index(xs, at) = &e.kind {
            if field_path(xs).is_some_and(|p| p == self.slice) {
                self.same &= self.inp.covered(e).is_some_and(|c| c.lanes == 1 && MeasuredInput::index_of(c) == Some(self.index));
                walk_expr(self, at);
                return false;
            }
        }
        let Some(path) = field_path(e) else { return true };
        // Its length is not one of its elements.
        self.same &= !overlap(&path, self.slice) || path != *self.slice && is_in(&path, self.slice);
        false
    }
}

/// What a loop in blocks may call.
#[derive(Debug, Default, Clone)]
pub struct QuietFns {
    /// Functions of the program that only compute.
    quiet: HashSet<String>,
    /// Every function of the program: one of them may have the name of a runtime function.
    all: HashSet<String>,
}

/// The functions of a program that take numbers and give a number back, without a loop, an index or
/// anything else that would keep the loop around a call from becoming vectors.
pub fn quiet_fns(prog: &Program) -> QuietFns {
    let number = |t: &TypeExpr| matches!(t, TypeExpr::Named(n, a) if a.is_empty() && (is_number(n) || simd_type(n).is_some()));
    let all: Vec<&FnDecl> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f) } else { None }).collect();
    let mut found = QuietFns { quiet: HashSet::new(), all: all.iter().map(|f| f.sig.name.clone()).collect() };
    let fns: Vec<&FnDecl> = all
        .into_iter()
        .filter(|f| !f.sig.is_gpu && f.sig.type_params.is_empty() && f.sig.attrs.is_empty() && number(&f.sig.ret))
        .filter(|f| f.sig.params.iter().all(|p| p.mode == ParamMode::Read && number(&p.ty)))
        .collect();
    // A function joins once all it calls have joined, so one that calls itself never does.
    loop {
        let more: Vec<String> = fns
            .iter()
            .filter(|f| !found.quiet.contains(&f.sig.name))
            .filter(|f| {
                let mut v = Quiet { inp: None, fns: &found, ok: true, size: 0 };
                walk_block(&mut v, &f.body);
                f.sig.contracts.iter().for_each(|c| walk_expr(&mut v, &c.expr));
                v.ok
            })
            .map(|f| f.sig.name.clone())
            .collect();
        if more.is_empty() {
            return found;
        }
        found.quiet.extend(more);
    }
}

fn is_number(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "Index" | "f32" | "f64" | "bool"
    )
}

/// Runtime functions on plain numbers and small vectors.
fn is_quiet_builtin(name: &str) -> bool {
    matches!(name, "vec2" | "vec3" | "vec4" | "dot2" | "dot3" | "dot4" | "len2" | "len3" | "norm2" | "norm3" | "cross3")
        || name.rsplit_once('_').is_some_and(|(what, ty)| {
            (is_number_type(ty) || matches!(ty, "v2" | "v3" | "v4"))
                && matches!(
                    what,
                    "min" | "max" | "abs" | "clamp" | "floor" | "ceil" | "round" | "trunc" | "fract" | "sqrt" | "sin" | "cos" | "tan"
                        | "pow" | "exp" | "log" | "atan2" | "mix" | "smoothstep" | "scale" | "shl" | "shr" | "rotl" | "rotr"
                )
        })
}

fn is_quiet_method(name: &str) -> bool {
    matches!(
        name,
        "min" | "max" | "clamp" | "abs" | "signum" | "sqrt" | "floor" | "ceil" | "round" | "trunc" | "fract" | "mul_add" | "neg" | "flush"
            | "add" | "sub" | "mul" | "div" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "and" | "or" | "xor" | "not" | "select"
            | "shl" | "shr" | "swizzle" | "shuffle" | "lane" | "with_lane" | "hsum" | "sat_add" | "sat_sub" | "widen_lo" | "widen_hi"
            | "narrow" | "to_f32" | "to_i32" | "to_u32" | "any" | "all" | "wrapping_add" | "wrapping_sub" | "wrapping_mul"
            | "wrapping_neg" | "wrapping_shl" | "wrapping_shr" | "saturating_add" | "saturating_sub" | "saturating_mul"
            | "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits" | "count_ones" | "count_zeros" | "leading_zeros"
            | "trailing_zeros" | "is_nan" | "is_finite" | "is_infinite" | "to_bits" | "abs_diff" | "len"
    )
}

/// Is this code that LLVM can make vectors of? It computes and stores numbers, always goes on to the next
/// iteration, and no iteration needs a number that the one before it computed, as `h = h * 31 + x` does.
struct Quiet<'i, 'a> {
    /// `None` in a function, where no index is allowed.
    inp: Option<&'i MeasuredInput<'i, 'a>>,
    fns: &'i QuietFns,
    ok: bool,
    size: usize,
}

impl Quiet<'_, '_> {
    fn covers(&self, e: &Expr) -> bool {
        self.inp.is_some_and(|i| i.covered(e).is_some())
    }

    /// A closure can have the name of a function.
    fn calls(&self, name: &str) -> bool {
        let known = if self.fns.all.contains(name) { self.fns.quiet.contains(name) } else { is_quiet_builtin(name) };
        known && !self.inp.is_some_and(|i| i.env.knows(name))
    }

    fn carries(&self, name: &str, op: AssignOp, value: &Expr, span: Span) -> bool {
        let Some(inp) = self.inp else { return false };
        let is_limit = match &value.kind {
            ExprKind::Call { callee, .. } => callee_name(callee).starts_with("min_") || callee_name(callee).starts_with("max_"),
            ExprKind::MethodCall { method, .. } => matches!(method.as_str(), "min" | "max"),
            _ => false,
        };
        let again = match op {
            AssignOp::Set => reads_place(value, name) && !is_limit,
            AssignOp::BitAnd | AssignOp::BitOr | AssignOp::BitXor => false,
            _ => true,
        };
        let is_step = |sp: Span| (inp.fits)(&key(sp)) || inp.totals.iter().any(|t| t.steps.contains(&key(sp)));
        again && inp.env.knows(name) && !is_step(span) && !is_step(value.span)
    }
}

impl Visit for Quiet<'_, '_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        if matches!(st, Stmt::Expr(e) if self.inp.is_some_and(|i| (i.erased)(e))) {
            return false;
        }
        self.ok &= match st {
            Stmt::Let { .. } | Stmt::Const(_) | Stmt::If { .. } | Stmt::Cont(_) | Stmt::Expr(_) | Stmt::GhostBlock { .. } => true,
            Stmt::Assign { target, op, value, span } => field_path(target).is_none_or(|p| !self.carries(&p, *op, value, *span)),
            Stmt::Ret { .. } => self.inp.is_none(),
            Stmt::Break(_) | Stmt::While { .. } | Stmt::ForRange { .. } => false,
        };
        self.ok
    }

    fn expr(&mut self, e: &Expr) -> bool {
        self.size += 1;
        self.ok &= match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Ident(_)
            | ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Cast(..)
            | ExprKind::Field(..)
            | ExprKind::IfExpr { .. }
            | ExprKind::Block(_) => true,
            ExprKind::Path(p) => p.len() == 2 && (simd_type(&p[0]).is_some() || is_number(&p[0])),
            ExprKind::Index(..) => self.covers(e) || self.inp.is_some_and(|i| i.any_index),
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Ident(n) => self.calls(n),
                ExprKind::Path(p) if p.len() == 2 && simd_type(&p[0]).is_some() => vector_load(callee, args).is_none() || self.covers(e),
                _ => false,
            },
            ExprKind::MethodCall { method, args, .. } => {
                if vector_store(method, args).is_some() {
                    self.covers(e)
                } else {
                    is_quiet_method(method) && args.iter().all(|a| a.mode == ParamMode::Read)
                }
            }
            ExprKind::Str(_)
            | ExprKind::IndexOr { .. }
            | ExprKind::SliceIndex { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::Repeat(..)
            | ExprKind::Match { .. }
            | ExprKind::Supervise { .. }
            | ExprKind::Comptime(_)
            | ExprKind::Closure { .. }
            | ExprKind::Try(_) => false,
        };
        self.ok
    }
}
