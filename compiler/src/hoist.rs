//! Moves slice bounds checks out of `for` loops in `--release`, by loop versioning.
//!
//! For a loop whose indexes are polynomials in the loop variable with non-negative terms
//! (`xs[i]`, `xs[off + i]`, `pos[3 * i + 1]`, `src[row * w + i]`, or `let o = 12 * t;` and then
//! `rows[o + 3]`), the largest index is reached at the last iteration. The last lane of
//! `F32x4::load(xs, 4 * i)` counts as an index too. Codegen computes it once, before the loop, and
//! picks one of two copies:
//!
//! ```text
//! if last_index_of_every_hoisted_access_is_in_bounds { loop without those checks }
//! else                                               { the same loop with every check }
//! ```
//!
//! The second copy is what makes this safe. A failed test before the loop does not mean the program
//! is wrong: the access may sit under a condition, or after a `break`, and never run. An `assert!`
//! there would stop a correct program. With two copies, `--release` traps exactly when debug does.
//!
//! The rule that keeps the first copy sound: only the exact accesses listed in `HoistPlan::spans`
//! lose their check, and each was proved from names that nothing in the body can rebind or write.
//! The same goes for the overflow checks of the index arithmetic (`HoistPlan::fits`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{NameEffects, ParamUses, Visit, name_effects, vector_load, vector_store, walk_block, walk_expr, walk_stmt};
use crate::span::Span;

/// Largest literal allowed in a hoisted index, so the emitted arithmetic fits its wide type.
const MAX_LIT: i64 = i32::MAX as i64;

/// `coef * vars[0] * vars[1] * ...`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Term {
    pub coef: i64,
    pub vars: Vec<String>,
}

/// Sum of terms plus a constant. Every coefficient is positive and the constant is not negative.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Poly {
    pub terms: Vec<Term>,
    pub konst: i64,
}

impl Poly {
    fn lit(n: i64) -> Option<Poly> {
        (0..=MAX_LIT).contains(&n).then(|| Poly { terms: Vec::new(), konst: n })
    }

    fn var(name: &str) -> Poly {
        Poly { terms: vec![Term { coef: 1, vars: vec![name.to_string()] }], konst: 0 }
    }

    fn from_map(m: BTreeMap<Vec<String>, i64>, konst: i64) -> Option<Poly> {
        let terms: Vec<Term> = m.into_iter().map(|(vars, coef)| Term { coef, vars }).collect();
        let ok = konst <= MAX_LIT && terms.iter().all(|t| t.coef > 0 && t.coef <= MAX_LIT && t.vars.len() <= 3);
        ok.then_some(Poly { terms, konst })
    }

    fn add(&self, o: &Poly) -> Option<Poly> {
        let mut m: BTreeMap<Vec<String>, i64> = BTreeMap::new();
        for t in self.terms.iter().chain(&o.terms) {
            *m.entry(t.vars.clone()).or_insert(0) += t.coef;
        }
        Poly::from_map(m, self.konst + o.konst)
    }

    fn mul(&self, o: &Poly) -> Option<Poly> {
        // A zero factor would hide the other side's size, so `0 * x` is left alone.
        let is_zero = |p: &Poly| p.terms.is_empty() && p.konst == 0;
        if is_zero(self) || is_zero(o) {
            return None;
        }
        let mut m: BTreeMap<Vec<String>, i64> = BTreeMap::new();
        let mut konst = 0i64;
        let parts = |p: &Poly| -> Vec<(Vec<String>, i64)> {
            let mut v: Vec<(Vec<String>, i64)> = p.terms.iter().map(|t| (t.vars.clone(), t.coef)).collect();
            if p.konst > 0 {
                v.push((Vec::new(), p.konst));
            }
            v
        };
        for (va, ca) in parts(self) {
            for (vb, cb) in parts(o) {
                let c = ca.checked_mul(cb)?;
                let mut vars = va.clone();
                vars.extend(vb);
                vars.sort();
                if vars.is_empty() {
                    konst = konst.checked_add(c)?;
                } else {
                    let slot = m.entry(vars).or_insert(0);
                    *slot = slot.checked_add(c)?;
                }
            }
        }
        Poly::from_map(m, konst)
    }

    /// `n` is at most `konst`.
    pub fn minus(&self, n: i64) -> Poly {
        Poly { terms: self.terms.clone(), konst: self.konst - n }
    }

    pub fn mentions(&self, name: &str) -> bool {
        self.terms.iter().any(|t| t.vars.iter().any(|v| v == name))
    }

    fn is_just(&self, name: &str) -> bool {
        self.konst == 0 && self.terms.len() == 1 && self.terms[0].coef == 1 && self.terms[0].vars == [name]
    }

    /// Any variable of the index: all of them share the index's integer type.
    pub fn any_var(&self) -> Option<&str> {
        self.terms.first().map(|t| t.vars[0].as_str())
    }

    /// SMT-LIB2 term, with `loop_var` written as `at`.
    pub fn smt(&self, loop_var: &str, at: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        for t in &self.terms {
            let vs: Vec<&str> = t.vars.iter().map(|v| if v == loop_var { at } else { v.as_str() }).collect();
            parts.push(format!("(* {} {})", t.coef, vs.join(" ")));
        }
        parts.push(self.konst.to_string());
        format!("(+ 0 {})", parts.join(" "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HoistCheck {
    pub slice: String,
    pub loop_var: String,
    /// The last element the access touches.
    pub index: Poly,
    /// How many elements it touches: the lanes of a vector, else 1.
    pub lanes: i64,
}

#[derive(Debug, Default)]
pub struct HoistPlan {
    /// Tests to make once before the loop. All must hold for the unchecked copy to run.
    pub checks: Vec<HoistCheck>,
    /// The accesses those tests cover, and the index each one uses.
    pub spans: HashMap<(usize, usize), HoistCheck>,
    /// Arithmetic in those indexes that is no larger than an index that fits its type.
    pub fits: HashSet<(usize, usize)>,
}

pub struct HoistInput<'a> {
    pub loop_var: &'a str,
    pub start: &'a Expr,
    pub end: &'a Expr,
    pub inclusive: bool,
    pub body: &'a Block,
    /// Slices and `Vec`s in scope before the loop.
    pub arrays: &'a HashSet<String>,
    /// Accesses that already lost their check (an SMT proof or an outer hoisted loop).
    pub done: &'a dyn Fn(&(usize, usize)) -> bool,
    pub lemma_fns: &'a HashSet<String>,
    pub param_uses: ParamUses<'a>,
    /// How many elements of a slice make a 128-bit vector, if the type of its elements is known.
    pub lanes_of: &'a dyn Fn(&str) -> Option<i64>,
}

struct Access {
    slice: String,
    span: (usize, usize),
    index: Poly,
    lanes: i64,
    /// Arithmetic that fits its type if the index does.
    fits: Vec<(usize, usize)>,
    /// May be skipped in an iteration that starts.
    conditional: bool,
}

pub fn plan_loop(inp: &HoistInput) -> Option<HoistPlan> {
    let fx = name_effects(inp.body, inp.param_uses);
    if fx.bound.contains(inp.loop_var) || fx.written.contains(inp.loop_var) {
        return None;
    }
    let mut sc = Scanner { inp, fx: &fx, conditional: false, lets: Vec::new(), accesses: Vec::new(), all_spans: Vec::new() };
    sc.block(inp.body);
    let Scanner { accesses, all_spans, .. } = sc;

    // Two index expressions with one span (compiler-made code) cannot be told apart when emitted.
    let mut seen = HashSet::new();
    let dup: HashSet<(usize, usize)> = all_spans.iter().filter(|s| !seen.insert(**s)).copied().collect();

    let has_loop = body_has_loop(inp.body);
    let leaves_early = body_leaves_loop(inp.body);
    let len_guards = slices_compared_by_len(inp.body, inp.loop_var, &fx);

    let mut plan = HoistPlan::default();
    let mut tests: BTreeMap<(String, Vec<Term>), i64> = BTreeMap::new();
    for a in accesses {
        if dup.contains(&a.span) || (inp.done)(&a.span) {
            continue;
        }
        // `for i in 0..xs.len { xs[i] }`: LLVM removes this check by itself.
        if !inp.inclusive && a.index.is_just(inp.loop_var) && is_len_of(inp.end, &a.slice) {
            continue;
        }
        if a.conditional || leaves_early {
            // The test can fail in a correct program, which then takes the checked copy.
            // Skip accesses where that is likely, and never risk it around a nested loop.
            let guarded_by_len = len_guards.contains(&a.slice);
            // `if i + 1 < n { xs[i + 1] }` fails the test, `xs[3 * i + 1]` belongs to step `i` like `xs[3 * i]`.
            let step = a.index.terms.iter().find(|t| t.vars.iter().any(|v| v == inp.loop_var));
            let step = step.map_or(0, |t| if t.vars.len() == 1 { t.coef } else { i64::MAX });
            let offset = a.index.konst - (a.lanes - 1);
            let offset_under_guard = a.conditional && offset > 0 && offset >= step;
            if has_loop || guarded_by_len || offset_under_guard {
                continue;
            }
        }
        let k = tests.entry((a.slice.clone(), a.index.terms.clone())).or_insert(0);
        *k = (*k).max(a.index.konst);
        plan.fits.extend(a.fits);
        plan.spans.insert(a.span, HoistCheck { slice: a.slice, loop_var: inp.loop_var.to_string(), index: a.index, lanes: a.lanes });
    }
    plan.checks = tests
        .into_iter()
        .map(|((slice, terms), konst)| HoistCheck { slice, loop_var: inp.loop_var.to_string(), index: Poly { terms, konst }, lanes: 1 })
        .collect();
    (!plan.checks.is_empty()).then_some(plan)
}

struct Scanner<'a> {
    inp: &'a HoistInput<'a>,
    fx: &'a NameEffects,
    conditional: bool,
    /// The body's own names in scope, innermost last.
    lets: Vec<Local<'a>>,
    accesses: Vec<Access>,
    all_spans: Vec<(usize, usize)>,
}

/// `index` is what an immutable `let` stands for, in names from outside the body.
struct Local<'a> {
    name: &'a str,
    index: Option<Poly>,
    value: Option<&'a Expr>,
}

impl<'a> Scanner<'a> {
    fn maybe(&mut self, f: impl FnOnce(&mut Self)) {
        let prev = std::mem::replace(&mut self.conditional, true);
        f(self);
        self.conditional = prev;
    }

    fn block(&mut self, b: &'a Block) {
        self.scoped(&[], |s| {
            for st in &b.stmts {
                s.stmt(st);
            }
            if let Some(t) = &b.tail {
                s.expr(t);
            }
        });
    }

    /// Runs `f` with `names` bound to values that are not known here.
    fn scoped(&mut self, names: &[&'a str], f: impl FnOnce(&mut Self)) {
        let outer = self.lets.len();
        self.lets.extend(names.iter().map(|&name| Local { name, index: None, value: None }));
        f(self);
        self.lets.truncate(outer);
    }

    fn stmt(&mut self, st: &'a Stmt) {
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Let { is_mut, name, value, .. } => {
                self.expr(value);
                let index = if *is_mut { None } else { self.index_poly(value) };
                self.lets.push(Local { name, index, value: Some(value) });
            }
            Stmt::Assign { target, value, .. } => {
                self.expr(value);
                self.expr(target);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                self.expr(cond);
                self.maybe(|s| {
                    s.block(then_blk);
                    if let Some(eb) = else_blk {
                        s.block(eb);
                    }
                });
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.maybe(|s| s.block(body));
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.maybe(|s| s.scoped(&[var], |s| s.block(body)));
            }
            Stmt::Ret { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Stmt::Break(_) | Stmt::Cont(_) => {}
            Stmt::Expr(e) => {
                if let ExprKind::Call { callee, .. } = &e.kind {
                    if let ExprKind::Ident(n) = &callee.kind {
                        if n == "proof_assert" || self.inp.lemma_fns.contains(n) {
                            return;
                        }
                    }
                }
                self.expr(e);
            }
        }
        // Whatever follows a statement that can end the iteration may not run.
        if stmt_ends_iteration(st) {
            self.conditional = true;
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Index(base, idx) => {
                self.expr(base);
                self.expr(idx);
                self.access(base, idx, Some(1), e.span);
            }
            ExprKind::Binary(BinOp::And | BinOp::Or, l, r) => {
                self.expr(l);
                self.maybe(|s| s.expr(r));
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.expr(cond);
                self.maybe(|s| {
                    s.block(then_blk);
                    s.block(else_blk);
                });
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                self.maybe(|s| {
                    for a in arms {
                        let bound: &[&str] = match &a.pattern {
                            Pattern::Ident(n) | Pattern::EnumVariant { bind: Some(n), .. } => &[n],
                            _ => &[],
                        };
                        s.scoped(bound, |s| s.expr(&a.body));
                    }
                });
            }
            ExprKind::Supervise { body, on_err } => self.maybe(|s| {
                s.block(body);
                if let Some(b) = on_err {
                    s.block(b);
                }
            }),
            ExprKind::Closure { params, body } => {
                let names: Vec<&str> = params.iter().map(|p| p.as_str()).collect();
                self.maybe(|s| s.scoped(&names, |s| s.expr(body)));
            }
            ExprKind::Comptime(b) | ExprKind::Block(b) => self.block(b),
            ExprKind::Try(x) => {
                self.expr(x);
                self.conditional = true;
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_)
            | ExprKind::Path(_) => {}
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) => self.expr(x),
            ExprKind::Binary(_, l, r) => {
                self.expr(l);
                self.expr(r);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                args.iter().for_each(|a| self.expr(&a.expr));
                if let Some((xs, at, lanes)) = vector_load(callee, args) {
                    self.access(xs, at, Some(lanes), e.span);
                }
            }
            ExprKind::MethodCall { receiver, method, args } => {
                self.expr(receiver);
                args.iter().for_each(|a| self.expr(&a.expr));
                if let Some((xs, at)) = vector_store(method, args) {
                    let lanes = match &xs.kind {
                        ExprKind::Ident(s) => (self.inp.lanes_of)(s),
                        _ => None,
                    };
                    self.access(xs, at, lanes, e.span);
                }
            }
            ExprKind::SliceIndex { base, args } => {
                self.expr(base);
                for a in args {
                    match a {
                        SliceArg::Index(x) => self.expr(x),
                        SliceArg::Range { start, end, step, .. } => {
                            [start, end, step].into_iter().flatten().for_each(|x| self.expr(x));
                        }
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter().for_each(|(_, x)| self.expr(x));
                if let Some(r) = rest {
                    self.expr(r);
                }
            }
            ExprKind::ArrayLit(xs) => xs.iter().for_each(|x| self.expr(x)),
        }
    }

    /// `lanes` elements of `base` from `at` on are read or written.
    fn access(&mut self, base: &Expr, at: &'a Expr, lanes: Option<i64>, span: Span) {
        let span = (span.start, span.end);
        self.all_spans.push(span);
        let (ExprKind::Ident(s), Some(lanes)) = (&base.kind, lanes) else { return };
        if !self.inp.arrays.contains(s) || self.fx.bound.contains(s) || self.fx.resized.contains(s) {
            return;
        }
        if let Some(index) = self.index_poly(at).and_then(|p| p.add(&Poly::lit(lanes - 1)?)) {
            let mut fits = Vec::new();
            self.parts_that_fit(at, self.lets.len(), &mut fits);
            self.accesses.push(Access { slice: s.clone(), span, index, lanes, fits, conditional: self.conditional });
        }
    }

    /// The index as a polynomial over the loop variable and names the body leaves alone.
    fn index_poly(&self, e: &Expr) -> Option<Poly> {
        match &e.kind {
            ExprKind::Int(n) => Poly::lit(i64::try_from(*n).ok()?),
            ExprKind::Ident(n) => {
                if let Some(l) = self.lets.iter().rev().find(|l| l.name == n) {
                    return l.index.clone();
                }
                let fixed = n == self.inp.loop_var || !(self.fx.bound.contains(n) || self.fx.written.contains(n));
                fixed.then(|| Poly::var(n))
            }
            ExprKind::Binary(BinOp::Add, l, r) => self.index_poly(l)?.add(&self.index_poly(r)?),
            ExprKind::Binary(BinOp::Mul, l, r) => self.index_poly(l)?.mul(&self.index_poly(r)?),
            // Only while no bit is lost, which `__smp_index_fits` tests for the largest index.
            ExprKind::Binary(BinOp::Shl, l, r) => match r.kind {
                ExprKind::Int(k @ 0..=30) => self.index_poly(l)?.mul(&Poly::lit(1 << k)?),
                _ => None,
            },
            _ => None,
        }
    }

    /// The operators in `e` whose result is no larger than `e`: every name in an index is non-negative
    /// once the test before the loop passed. `scope` is how many of `lets` the expression sees.
    fn parts_that_fit(&self, e: &Expr, scope: usize, out: &mut Vec<(usize, usize)>) {
        match &e.kind {
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Mul), l, r) => {
                out.push((e.span.start, e.span.end));
                for (part, other) in [(l, r), (r, l)] {
                    // `(a + b) * c` is smaller than `a + b` when `c` is zero.
                    if *op == BinOp::Add || matches!(other.kind, ExprKind::Int(n) if n > 0) {
                        self.parts_that_fit(part, scope, out);
                    }
                }
            }
            ExprKind::Binary(BinOp::Shl, l, _) => self.parts_that_fit(l, scope, out),
            ExprKind::Ident(n) => {
                if let Some(at) = self.lets[..scope].iter().rposition(|l| l.name == n) {
                    if let Some(value) = self.lets[at].value {
                        self.parts_that_fit(value, at, out);
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_len_of(e: &Expr, slice: &str) -> bool {
    matches!(&e.kind, ExprKind::Field(b, f) if f == "len" && matches!(&b.kind, ExprKind::Ident(n) if n == slice))
}

fn body_has_loop(b: &Block) -> bool {
    struct V(bool);
    impl Visit for V {
        fn stmt(&mut self, st: &Stmt) -> bool {
            self.0 |= matches!(st, Stmt::While { .. } | Stmt::ForRange { .. });
            !self.0
        }
    }
    let mut v = V(false);
    walk_block(&mut v, b);
    v.0
}

/// Finds statements that leave the enclosing loop (`exits`) or only this iteration (`cont`).
struct Exits {
    loops: usize,
    exits: bool,
    conts: bool,
}

impl Visit for Exits {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Ret { .. } => self.exits = true,
            Stmt::Break(_) if self.loops == 0 => self.exits = true,
            Stmt::Cont(_) if self.loops == 0 => self.conts = true,
            Stmt::While { cond, body, .. } => {
                walk_expr(self, cond);
                self.loops += 1;
                walk_block(self, body);
                self.loops -= 1;
                return false;
            }
            Stmt::ForRange { start, end, body, .. } => {
                walk_expr(self, start);
                walk_expr(self, end);
                self.loops += 1;
                walk_block(self, body);
                self.loops -= 1;
                return false;
            }
            _ => {}
        }
        true
    }
    fn expr(&mut self, e: &Expr) -> bool {
        self.exits |= matches!(e.kind, ExprKind::Try(_));
        true
    }
}

fn stmt_ends_iteration(st: &Stmt) -> bool {
    let mut v = Exits { loops: 0, exits: false, conts: false };
    walk_stmt(&mut v, st);
    v.exits || v.conts
}

fn body_leaves_loop(b: &Block) -> bool {
    let mut v = Exits { loops: 0, exits: false, conts: false };
    walk_block(&mut v, b);
    v.exits
}

/// Slices whose `.len` is compared with something that changes in the loop (`i < w.len`).
/// That comparison is most likely the access's own bounds guard, which LLVM already uses.
fn slices_compared_by_len(b: &Block, loop_var: &str, fx: &NameEffects) -> BTreeSet<String> {
    struct Names<'a>(&'a mut dyn FnMut(&Expr));
    impl Visit for Names<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            (self.0)(e);
            true
        }
    }
    fn lens(e: &Expr, out: &mut BTreeSet<String>) {
        let mut f = |x: &Expr| {
            if let ExprKind::Field(b, f) = &x.kind {
                if f == "len" {
                    if let ExprKind::Ident(n) = &b.kind {
                        out.insert(n.clone());
                    }
                }
            }
        };
        walk_expr(&mut Names(&mut f), e);
    }
    fn varies(e: &Expr, loop_var: &str, fx: &NameEffects) -> bool {
        let mut hit = false;
        let mut f = |x: &Expr| {
            if let ExprKind::Ident(n) = &x.kind {
                hit |= n == loop_var || fx.bound.contains(n) || fx.written.contains(n);
            }
        };
        walk_expr(&mut Names(&mut f), e);
        hit
    }
    struct V<'a> {
        loop_var: &'a str,
        fx: &'a NameEffects,
        out: BTreeSet<String>,
    }
    impl Visit for V<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::Binary(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne, l, r) = &e.kind {
                for (a, b) in [(l, r), (r, l)] {
                    if varies(b, self.loop_var, self.fx) {
                        lens(a, &mut self.out);
                    }
                }
            }
            true
        }
    }
    let mut v = V { loop_var, fx, out: BTreeSet::new() };
    walk_block(&mut v, b);
    v.out
}
