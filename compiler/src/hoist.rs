//! Moves slice bounds checks out of `for` loops in `--release`, by loop versioning.
//!
//! For a loop whose indexes are polynomials in the loop variable (`xs[i]`, `pos[3 * i + 1]`,
//! `src[(y - 1) * w + x]`, `xs[n - 1 - i]`, or `let o = 12 * t;` and then `rows[o + 3]`), every term
//! is largest at one end of the loop and smallest at the other. The last lane of
//! `F32x4::load(xs, 4 * i)` counts as an index too. Codegen computes the largest and the smallest
//! index once, before the loop, and picks one of two copies. A list or a number in a struct (`p.xs[p.w * y + x]`)
//! goes by its path, as if `p.xs` and `p.w` were names of their own:
//!
//! ```text
//! if every_index_of_the_hoisted_accesses_is_in_bounds { loop without those checks }
//! else                                                { the same loop with every check }
//! ```
//!
//! The second copy is what makes this safe. A failed test before the loop does not mean the program
//! is wrong: the access may sit under a condition, or after a `break`, and never run. An `assert!`
//! there would stop a correct program. With two copies, `--release` traps exactly when debug does.
//!
//! There is no second copy for an access that every iteration makes (`HoistPlan::must`): if its largest
//! index is out of bounds, the last iteration is sure to trap, so the program stops before the loop. See
//! `Scanner::is_exact` for what "sure" takes. Loops of a few rounds (`FEW_ROUNDS`) keep both copies.
//!
//! A small loop between literals inside the loop (`for dx in 0..3 { s += img[y * w + x + dx - 1]; }`) is
//! followed round by round (`Scanner::each_round`): an access in it has one index per round, all of
//! them in the test.
//!
//! The rule that keeps the first copy sound: only the exact accesses listed in `HoistPlan::spans`
//! lose their check, and each was proved from names that nothing in the body can rebind or write. For a path
//! that also goes for everything around it: `p = q`, `p.xs.push(1)`, `f(mut p)` and `let p = q` all end it, and
//! a change to another field does not (`NameEffects`).
//! The same goes for the overflow checks of the index arithmetic (`HoistPlan::fits`): `Scanner::cover`
//! asks for a test for every step of an index that could leave its type, also where the whole index
//! would be in bounds again.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

mod near;
pub use near::{NearTest, Nears};

use crate::ast::*;
use crate::ast_walk::{NameEffects, ParamUses, Visit, field_path, name_effects, vector_load, vector_store, walk_block, walk_expr, walk_stmt};
use crate::harmless::Harmless;
use crate::num_ranges::IntTy;
use crate::span::Span;
use crate::table_loops::Bounded;

/// Largest literal allowed in a hoisted index, so the emitted arithmetic fits its wide type.
const MAX_LIT: i64 = i32::MAX as i64;

/// A loop with this many rounds, known in advance, gets two copies also when it needs no second one. LLVM
/// writes out the rounds of a single copy before it looks for vectors, and then finds none: a loop that
/// adds rows of a matrix took 1.5 times as long.
const FEW_ROUNDS: i128 = 64;

/// `measured_loops` looks at loops from this many rounds on.
const MEASURED: usize = 32;

/// `coef * vars[0] * vars[1] * ...`, each a name or a path like `p.w`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Term {
    pub coef: i64,
    pub vars: Vec<String>,
}

/// Sum of terms plus a constant. No coefficient is zero.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Poly {
    pub terms: Vec<Term>,
    pub konst: i64,
}

/// An integer type, by something that has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum OfType {
    Var(String),
    Named(String),
}

/// What must hold before the loop. The loop variable runs over all its values in each of them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoopTest {
    /// The largest `index` is below the length of `slice` and fits its own type.
    Below { index: Poly, ty: Option<OfType>, slice: String },
    /// The largest `value` fits the type.
    Fits { value: Poly, ty: OfType },
    /// The smallest `value` is not below zero.
    NotNegative(Poly),
    NameNotNegative(String),
}

impl LoopTest {
    pub fn poly(&self) -> Option<&Poly> {
        match self {
            LoopTest::Below { index: p, .. } | LoopTest::Fits { value: p, .. } | LoopTest::NotNegative(p) => Some(p),
            LoopTest::NameNotNegative(_) => None,
        }
    }
}

impl Poly {
    pub fn lit(n: i64) -> Option<Poly> {
        (0..=MAX_LIT).contains(&n).then(|| Poly { terms: Vec::new(), konst: n })
    }

    pub fn var(name: &str) -> Poly {
        Poly { terms: vec![Term { coef: 1, vars: vec![name.to_string()] }], konst: 0 }
    }

    fn from_map(m: BTreeMap<Vec<String>, i64>, konst: i64) -> Option<Poly> {
        let terms: Vec<Term> = m.into_iter().filter(|(_, c)| *c != 0).map(|(vars, coef)| Term { coef, vars }).collect();
        let ok = konst.abs() <= MAX_LIT && terms.iter().all(|t| t.coef.abs() <= MAX_LIT && t.vars.len() <= 3);
        ok.then_some(Poly { terms, konst })
    }

    pub fn add(&self, o: &Poly) -> Option<Poly> {
        self.add_times(o, 1)
    }

    pub fn sub(&self, o: &Poly) -> Option<Poly> {
        self.add_times(o, -1)
    }

    fn add_times(&self, o: &Poly, times: i64) -> Option<Poly> {
        let mut m: BTreeMap<Vec<String>, i64> = BTreeMap::new();
        for (p, k) in [(self, 1), (o, times)] {
            for t in &p.terms {
                *m.entry(t.vars.clone()).or_insert(0) += k * t.coef;
            }
        }
        Poly::from_map(m, self.konst + times * o.konst)
    }

    pub fn mul(&self, o: &Poly) -> Option<Poly> {
        // A zero factor would hide the other side's size, so `0 * x` is left alone.
        let is_zero = |p: &Poly| p.terms.is_empty() && p.konst == 0;
        if is_zero(self) || is_zero(o) {
            return None;
        }
        let mut m: BTreeMap<Vec<String>, i64> = BTreeMap::new();
        let mut konst = 0i64;
        let parts = |p: &Poly| -> Vec<(Vec<String>, i64)> {
            let mut v: Vec<(Vec<String>, i64)> = p.terms.iter().map(|t| (t.vars.clone(), t.coef)).collect();
            if p.konst != 0 {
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

    pub fn minus(&self, n: i64) -> Poly {
        Poly { terms: self.terms.clone(), konst: self.konst - n }
    }

    /// Something is taken away, so it can fall below zero although no name in it is negative.
    pub fn subtracts(&self) -> bool {
        self.konst < 0 || self.terms.iter().any(|t| t.coef < 0)
    }

    /// Whether it is at most `o` for all names that are not negative.
    fn never_above(&self, o: &Poly) -> bool {
        let has = |t: &Term| o.terms.iter().any(|u| u.vars == t.vars && u.coef >= t.coef);
        !o.subtracts() && self.konst <= o.konst && self.terms.iter().all(|t| t.coef < 0 || has(t))
    }

    /// The number it is, if there is no name in it.
    pub fn number(&self) -> Option<i64> {
        self.terms.is_empty().then_some(self.konst)
    }

    fn is_just(&self, name: &str) -> bool {
        self.konst == 0 && self.terms.len() == 1 && self.terms[0].coef == 1 && self.terms[0].vars == [name]
    }

    /// SMT-LIB2 term, with `loop_var` written as `up` where it is added and as `down` where it is taken away.
    pub fn smt(&self, loop_var: &str, up: &str, down: &str) -> String {
        let num = |n: i64| if n < 0 { format!("(- {})", -n) } else { n.to_string() };
        let mut parts: Vec<String> = Vec::new();
        for t in &self.terms {
            let at = if t.coef > 0 { up } else { down };
            let vs: Vec<&str> = t.vars.iter().map(|v| if v == loop_var { at } else { v.as_str() }).collect();
            parts.push(format!("(* {} {})", num(t.coef), vs.join(" ")));
        }
        parts.push(num(self.konst));
        format!("(+ 0 {})", parts.join(" "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HoistCheck {
    pub slice: String,
    pub loop_var: String,
    /// The last element the access touches, in each round of the small loops around it that the test stands before. For
    /// a table (`table_loops`) no round touches a later one.
    pub index: Vec<Poly>,
    /// How many elements it touches: the lanes of a vector, else 1.
    pub lanes: i64,
    /// The index comes from the data.
    pub table: bool,
}

#[derive(Debug, Default)]
pub struct HoistPlan {
    /// Tests to make once before the loop. All must hold for the unchecked copy to run.
    pub tests: Vec<LoopTest>,
    /// Tests of `Below` and `Fits` that only fail when an iteration of the loop is going to trap.
    pub must: Vec<LoopTest>,
    /// The accesses those tests cover, and the index each one uses.
    pub spans: HashMap<(usize, usize), HoistCheck>,
    /// Arithmetic in those indexes that cannot leave its type then.
    pub fits: HashSet<(usize, usize)>,
    /// `tests` are about nothing but tables.
    pub only_tables: bool,
}

pub struct HoistInput<'a> {
    pub loop_var: &'a str,
    pub start: &'a Expr,
    pub end: &'a Expr,
    pub inclusive: bool,
    pub body: &'a Block,
    /// Whether a name or a path from before the loop is a slice, an array or a `Vec`.
    pub is_list: &'a dyn Fn(&str) -> bool,
    /// Accesses that already lost their check (an SMT proof or an outer hoisted loop).
    pub done: &'a dyn Fn(&(usize, usize)) -> bool,
    pub lemma_fns: &'a HashSet<String>,
    pub param_uses: ParamUses<'a>,
    /// How many elements of a slice make a 128-bit vector, if the type of its elements is known.
    pub lanes_of: &'a dyn Fn(&str) -> Option<i64>,
    /// Cover `xs[i]` in `for i in 0..xs.len` too: LLVM does not see that it is in bounds once codegen has
    /// cut the loop into blocks.
    pub in_blocks: bool,
    /// The integer type of the loop variable or a name or path from outside the body, if it is known to have one.
    pub int_type_of: &'a dyn Fn(&str) -> Option<IntTy>,
    /// Accesses whose index comes from the data and has a known largest number.
    pub tables: BTreeMap<(usize, usize), Bounded>,
    /// The body comes to an end, and nobody outside the program sees how much of it ran before a trap.
    pub harmless: bool,
}

struct Access<'a> {
    slice: String,
    base: &'a Expr,
    /// The index as it is written, in names from outside the body.
    at: Option<Expr>,
    span: (usize, usize),
    index: Poly,
    /// How many entries for this access there should be, one for each round of the small loops around it.
    rounds: usize,
    /// The type of the index, unless it is a constant.
    ty: Option<OfType>,
    lanes: i64,
    cover: Cover,
    /// May be skipped in an iteration that starts.
    conditional: bool,
    /// When a test of this access fails, an iteration that makes the access traps (`Scanner::is_exact`).
    exact: bool,
    /// The same, and the last iteration does make it.
    certain: bool,
}

/// What `Scanner::cover` finds out about the steps of an index.
#[derive(Default)]
struct Cover {
    /// Operators that need no overflow check once the tests passed.
    fits: Vec<(usize, usize)>,
    tests: Vec<LoopTest>,
    /// The names from outside the body.
    names: BTreeSet<String>,
    subtracts: bool,
    /// A test can fail although no step of the index traps and the index is in bounds.
    doubtful: bool,
}

/// The loop's tests, with one constant for each group of indexes that differ in nothing else.
#[derive(Default)]
struct Tests {
    below: BTreeMap<(String, Vec<Term>, Option<OfType>), i64>,
    fits: BTreeMap<(Vec<Term>, OfType), i64>,
    smallest: BTreeMap<Vec<Term>, i64>,
    names: BTreeSet<String>,
}

impl Tests {
    fn is_empty(&self) -> bool {
        self.below.is_empty() && self.fits.is_empty() && self.smallest.is_empty() && self.names.is_empty()
    }

    fn add(&mut self, t: LoopTest) {
        match t {
            LoopTest::Below { index, ty, slice } => {
                let k = self.below.entry((slice, index.terms, ty)).or_insert(index.konst);
                *k = (*k).max(index.konst);
            }
            LoopTest::Fits { value, ty } => {
                let k = self.fits.entry((value.terms, ty)).or_insert(value.konst);
                *k = (*k).max(value.konst);
            }
            LoopTest::NotNegative(p) => {
                let k = self.smallest.entry(p.terms).or_insert(p.konst);
                *k = (*k).min(p.konst);
            }
            LoopTest::NameNotNegative(n) => drop(self.names.insert(n)),
        }
    }

    fn list(self) -> Vec<LoopTest> {
        let names = self.names.into_iter().map(LoopTest::NameNotNegative);
        let smallest = self.smallest.into_iter().map(|(terms, konst)| LoopTest::NotNegative(Poly { terms, konst }));
        let fits = self.fits.into_iter().map(|((terms, ty), konst)| LoopTest::Fits { value: Poly { terms, konst }, ty });
        let below = self.below.into_iter();
        let below = below.map(|((slice, terms, ty), konst)| LoopTest::Below { index: Poly { terms, konst }, ty, slice });
        names.chain(smallest).chain(fits).chain(below).collect()
    }
}

/// `4`, or `4 as usize`, which `typed.rs` makes of the end of a range.
pub fn literal(e: &Expr) -> Option<i128> {
    match &e.kind {
        ExprKind::Int(n) => Some(*n).filter(|n| *n <= MAX_LIT.into()),
        ExprKind::Unary(UnOp::Neg, x) => literal(x).map(|n| -n),
        ExprKind::Cast(x, ty) => literal(x).filter(|n| holds(ty, *n)),
        _ => None,
    }
}

/// Whether `n as ty` is still `n`.
fn holds(ty: &TypeExpr, n: i128) -> bool {
    let TypeExpr::Named(name, args) = ty else { return false };
    args.is_empty() && IntTy::named(name).is_some_and(|t| t.limits().lo <= n && n <= t.limits().hi)
}

pub fn plan_loop(inp: &HoistInput) -> Option<HoistPlan> {
    let fx = name_effects(inp.body, inp.param_uses);
    if fx.bound.contains(inp.loop_var) || fx.written.contains(inp.loop_var) {
        return None;
    }
    let mut sc = Scanner { inp, fx: &fx, conditional: false, small: Small::Nests, rounds: 1, missed: false, lets: Vec::new(), accesses: Vec::new(), all_spans: Vec::new() };
    sc.block(inp.body);
    let Scanner { accesses, all_spans, .. } = sc;

    // Two index expressions with one span (compiler-made code) cannot be told apart when emitted.
    let mut seen = HashSet::new();
    let dup: HashSet<(usize, usize)> = all_spans.iter().filter(|s| !seen.insert(**s)).copied().collect();

    let has_loop = body_has_loop(inp.body);
    let leaves_early = body_leaves_loop(inp.body);
    let len_guards = slices_compared_by_len(inp.body, inp.loop_var, &fx);
    let few_rounds = matches!((literal(inp.start), literal(inp.end)), (Some(a), Some(b)) if b.saturating_sub(a) <= FEW_ROUNDS);

    let mut plan = HoistPlan::default();
    let mut tests = Tests::default();
    let mut must = Tests::default();
    let known: HashSet<(usize, usize)> = accesses.iter().map(|a| a.span).collect();
    for a in accesses {
        if dup.contains(&a.span) || (inp.done)(&a.span) {
            continue;
        }
        // `for i in 0..xs.len { xs[i] }`: LLVM removes this check by itself. The length of a list in a struct is
        // in memory that the loop may write to, as far as LLVM knows.
        let is_name = !a.slice.contains('.');
        if is_name && a.rounds == 1 && !inp.in_blocks && !inp.inclusive && a.index.is_just(inp.loop_var) && is_len_of(inp.end, &a.slice) {
            continue;
        }
        if a.conditional || leaves_early {
            // The test can fail in a correct program, which then takes the checked copy.
            // Skip accesses where that is likely, and never risk it around a nested loop.
            let guarded_by_len = len_guards.contains(&a.slice);
            // `if i + 1 < n { xs[i + 1] }` fails the test, `xs[3 * i + 1]` belongs to step `i` like `xs[3 * i]`.
            let step = a.index.terms.iter().find(|t| t.vars.iter().any(|v| v == inp.loop_var));
            let step = step.map_or(0, |t| if t.vars.len() == 1 { t.coef } else { i64::MAX * t.coef.signum() });
            let offset = a.index.konst - (a.lanes - 1);
            let offset_under_guard = a.conditional && offset > 0 && offset >= step;
            // `if i > 0 { xs[i - 1] }` fails it too. `xs[n - 1 - i]` only runs the other way.
            let behind_guard = a.conditional && step >= 0 && a.index.minus(a.lanes - 1).subtracts();
            if has_loop || guarded_by_len || offset_under_guard || behind_guard {
                continue;
            }
        }
        let tests = if a.certain && inp.harmless && !leaves_early && !few_rounds { &mut must } else { &mut tests };
        let first = a.index.minus(a.lanes - 1);
        if first.subtracts() {
            tests.add(LoopTest::NotNegative(first));
        }
        tests.add(LoopTest::Below { index: a.index.clone(), ty: a.ty, slice: a.slice.clone() });
        if a.cover.subtracts {
            // A name that cancels out is in no other test.
            let signed = |n: &String| n != inp.loop_var && (inp.int_type_of)(n).is_none_or(IntTy::is_signed);
            a.cover.names.into_iter().filter(signed).for_each(|n| tests.add(LoopTest::NameNotNegative(n)));
        }
        a.cover.tests.into_iter().for_each(|t| tests.add(t));
        plan.fits.extend(a.cover.fits);
        let check = HoistCheck { slice: a.slice, loop_var: inp.loop_var.to_string(), index: Vec::new(), lanes: a.lanes, table: false };
        plan.spans.entry(a.span).or_insert(check).index.push(a.index);
    }
    // Where other tests can fail in a correct program, one more would only make that likelier.
    if tests.is_empty() {
        for (span, t) in &inp.tables {
            let slice = &t.list;
            let fixed = !fx.binds(slice) && !fx.resizes(slice) && (inp.is_list)(slice) && !len_guards.contains(slice);
            if !fixed || known.contains(span) || dup.contains(span) || (inp.done)(span) {
                continue;
            }
            let index = Poly { terms: Vec::new(), konst: t.most };
            tests.add(LoopTest::Below { index: index.clone(), ty: None, slice: slice.clone() });
            let check = HoistCheck { slice: slice.clone(), loop_var: inp.loop_var.to_string(), index: vec![index], lanes: 1, table: true };
            plan.spans.insert(*span, check);
        }
        plan.only_tables = true;
    }
    let implied = |t: &LoopTest| match t {
        LoopTest::Below { index, ty, slice } => {
            must.below.get(&(slice.clone(), index.terms.clone(), ty.clone())).is_some_and(|k| *k >= index.konst)
        }
        _ => false,
    };
    plan.tests = tests.list().into_iter().filter(|t| !implied(t)).collect();
    plan.must = must.list();
    (!plan.spans.is_empty()).then_some(plan)
}

struct Scanner<'a, 'f> {
    inp: &'a HoistInput<'a>,
    fx: &'f NameEffects,
    conditional: bool,
    small: Small,
    /// How often the code at this place runs in the small loops that are followed.
    rounds: usize,
    /// One of them has an access to a list from outside that cannot be covered.
    missed: bool,
    /// The body's own names in scope, innermost last.
    lets: Vec<Local<'a>>,
    accesses: Vec<Access<'a>>,
    all_spans: Vec<(usize, usize)>,
}

/// Which inner loops between literals to go through round by round, with a number for the loop variable, so that
/// one test covers all rounds.
#[derive(Clone, Copy, PartialEq)]
enum Small {
    /// Those without another loop inside.
    Innermost,
    /// Those that then have no tests left, with the loops inside. If one is left, LLVM does better with the loops
    /// as they are: it writes out the rounds of the outer one, and then finds no vectors in the inner one.
    Nests,
}

/// `index` is what an immutable `let` stands for, in names from outside the body.
struct Local<'a> {
    name: &'a str,
    index: Option<Poly>,
    value: Option<&'a Expr>,
    /// The variable of a small loop; `index` is its number in this round.
    round: bool,
}

impl<'a> Scanner<'a, '_> {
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
        self.lets.extend(names.iter().map(|&name| Local { name, index: None, value: None, round: false }));
        f(self);
        self.lets.truncate(outer);
    }

    fn stmt(&mut self, st: &'a Stmt) {
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Const(c) => {
                let index = self.index_poly(&c.value, self.lets.len(), false);
                self.lets.push(Local { name: &c.name, index, value: Some(&c.value), round: false });
            }
            Stmt::Let { is_mut, name, value, .. } => {
                self.expr(value);
                let index = if *is_mut { None } else { self.index_poly(value, self.lets.len(), false) };
                self.lets.push(Local { name, index, value: Some(value), round: false });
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
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                self.expr(start);
                self.expr(end);
                if !self.each_round(var, start, end, *inclusive, body) {
                    self.maybe(|s| s.scoped(&[var], |s| s.block(body)));
                }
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

    /// Goes through a small loop that is sure to go through all its rounds.
    fn each_round(&mut self, var: &'a str, start: &Expr, end: &Expr, inclusive: bool, body: &'a Block) -> bool {
        let (Some(first), Some(end)) = (literal(start), literal(end)) else { return false };
        let (first, end) = (first as i64, (end + i128::from(inclusive)) as i64);
        let inner = !body_has_loop(body);
        let rounds = usize::try_from(end - first).unwrap_or(0).saturating_mul(self.rounds);
        // Loops of more rounds are measured (`measured_loops`).
        let few = 0 < rounds && rounds <= if inner { MEASURED - 1 } else { FEW_ROUNDS as usize };
        let followed = self.small == Small::Nests || inner;
        if !few || !followed || self.conditional && self.small == Small::Nests || ends_iteration(|v| walk_block(v, body)) {
            return false;
        }
        let (accesses, spans) = (self.accesses.len(), self.all_spans.len());
        let outer = (std::mem::replace(&mut self.rounds, rounds), std::mem::take(&mut self.missed));
        for n in first..end {
            let known = self.all_spans.len();
            self.lets.push(Local { name: var, index: Some(Poly { terms: Vec::new(), konst: n }), value: None, round: true });
            self.block(body);
            self.lets.pop();
            if n > first {
                self.all_spans.truncate(known);
            }
        }
        let gives_up = self.missed && self.small == Small::Nests;
        self.rounds = outer.0;
        self.missed |= outer.1;
        if gives_up {
            self.accesses.truncate(accesses);
            self.all_spans.truncate(spans);
        }
        !gives_up
    }

    fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Index(base, idx) => {
                self.expr(base);
                self.expr(idx);
                self.access(base, idx, Some(1), e.span);
            }
            ExprKind::IndexOr { base, key, default } => {
                self.expr(base);
                self.expr(key);
                self.maybe(|s| s.expr(default));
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
                        let bound: Vec<&str> = a.pattern.names().into_iter().map(|n| n.as_str()).collect();
                        s.scoped(&bound, |s| a.exprs().for_each(|e| s.expr(e)));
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
                    let lanes = field_path(xs).and_then(|s| (self.inp.lanes_of)(&s));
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
            ExprKind::Repeat(x, _) => self.expr(x),
        }
    }

    /// `lanes` elements of `base` from `at` on are read or written.
    fn access(&mut self, base: &'a Expr, at: &'a Expr, lanes: Option<i64>, span: Span) {
        self.all_spans.push((span.start, span.end));
        let slice = field_path(base);
        let own = slice.as_ref().is_some_and(|s| self.fx.binds(s));
        let found = slice.zip(lanes).filter(|_| !own).and_then(|(slice, lanes)| self.covered(slice, base, at, lanes, span));
        // The tests of a list that the body makes are not an obstacle: LLVM sees its length.
        self.missed |= self.rounds > 1 && !own && found.as_ref().is_none_or(|a| a.conditional);
        self.accesses.extend(found);
    }

    fn covered(&self, slice: String, base: &'a Expr, at: &'a Expr, lanes: i64, span: Span) -> Option<Access<'a>> {
        if self.fx.resizes(&slice) || !(self.inp.is_list)(&slice) {
            return None;
        }
        let scope = self.lets.len();
        let index = self.index_poly(at, scope, false)?.add(&Poly::lit(lanes - 1)?)?;
        if index.number().is_some_and(|n| n < lanes - 1) {
            return None;
        }
        let mut cover = Cover::default();
        let ty = self.type_of(at, scope);
        if !index.terms.is_empty() && ty.is_none() {
            return None;
        }
        self.cover(at, scope, true, &mut cover)?;
        let (exact, conditional) = (self.is_exact(&cover), self.conditional);
        let at = if exact { self.from_outside(at, scope) } else { None };
        let span = (span.start, span.end);
        Some(Access { slice, base, at, span, index, rounds: self.rounds, ty, lanes, cover, conditional, exact, certain: exact && !conditional })
    }

    /// `at` in names from outside the body, with numbers for the variables of small loops.
    fn from_outside(&self, at: &Expr, scope: usize) -> Option<Expr> {
        let part = |x: &Expr| self.from_outside(x, scope).map(Box::new);
        let kind = match &at.kind {
            ExprKind::Ident(n) => match self.let_at(n, scope) {
                Some(l) if self.lets[l].round => ExprKind::Int(self.lets[l].index.as_ref()?.konst.into()),
                Some(l) => return self.from_outside(self.lets[l].value?, l),
                None => return Some(at.clone()),
            },
            ExprKind::Binary(op, l, r) => ExprKind::Binary(*op, part(l)?, part(r)?),
            ExprKind::Cast(x, ty) => ExprKind::Cast(part(x)?, ty.clone()),
            ExprKind::Int(_) | ExprKind::Field(..) => return Some(at.clone()),
            _ => return None,
        };
        Some(Expr { kind, span: at.span })
    }

    /// Whether a failed test means that the last iteration traps if it makes an access with this `cover`, there or on the
    /// way to its index. The tests are about sums of products of names. They are exact when no name is
    /// negative, nothing is taken away or cut off, and no step is larger than the index: numbers too large
    /// for the tests are also too large for an index.
    fn is_exact(&self, cover: &Cover) -> bool {
        let never_negative = |n: &String| {
            (self.inp.int_type_of)(n).is_some_and(|t| !t.is_signed())
                || n == self.inp.loop_var && matches!(self.inp.start.kind, ExprKind::Int(n) if n >= 0)
        };
        !cover.doubtful && cover.names.iter().all(never_negative)
    }

    fn int_type(&self, ty: Option<&OfType>) -> Option<IntTy> {
        match ty? {
            OfType::Var(n) => (self.inp.int_type_of)(n),
            OfType::Named(n) => IntTy::named(n),
        }
    }

    /// The value of `e` as a polynomial over the loop variable and names the body leaves alone, as long as
    /// no step of it leaves its type; `cover` lists the tests for that. `scope` is how many of `lets` the
    /// expression sees. Under a cast (`cast`) every name must be known to be an integer.
    fn index_poly(&self, e: &Expr, scope: usize, cast: bool) -> Option<Poly> {
        match &e.kind {
            ExprKind::Int(n) => Poly::lit(i64::try_from(*n).ok()?),
            ExprKind::Ident(n) => {
                if let Some(at) = self.let_at(n, scope) {
                    // Its own value says whether it is an integer.
                    return if cast && !self.lets[at].round { self.index_poly(self.lets[at].value?, at, true).and(self.lets[at].index.clone()) } else { self.lets[at].index.clone() };
                }
                if n == self.inp.loop_var {
                    return Some(Poly::var(n));
                }
                (self.fx.keeps(n) && (!cast || (self.inp.int_type_of)(n).is_some())).then(|| Poly::var(n))
            }
            ExprKind::Field(..) => self.fixed_field(e).map(|p| Poly::var(&p)),
            ExprKind::Binary(BinOp::Add, l, r) => self.index_poly(l, scope, cast)?.add(&self.index_poly(r, scope, cast)?),
            ExprKind::Binary(BinOp::Sub, l, r) => self.index_poly(l, scope, cast)?.sub(&self.index_poly(r, scope, cast)?),
            ExprKind::Binary(BinOp::Mul, l, r) => {
                let (a, b) = (self.index_poly(l, scope, cast)?, self.index_poly(r, scope, cast)?);
                // In a round where a loop variable is zero; `cover` looks at the other side.
                let zero = [(l, &a), (r, &b)].iter().any(|(e, p)| p.number() == Some(0) && !matches!(e.kind, ExprKind::Int(_)));
                if zero { Poly::lit(0) } else { a.mul(&b) }
            }
            ExprKind::Binary(op @ (BinOp::Div | BinOp::Mod), l, r) => {
                let (a, b) = (self.index_poly(l, scope, cast)?.number()?, self.index_poly(r, scope, cast)?.number()?);
                if a < 0 || b <= 0 { None } else { Poly::lit(if *op == BinOp::Div { a / b } else { a % b }) }
            }
            ExprKind::Binary(BinOp::Shl, l, r) => match r.kind {
                ExprKind::Int(k @ 0..=30) => {
                    let l = self.index_poly(l, scope, cast)?;
                    // The type of a literal is not known here, so neither are the bits it loses.
                    if l.terms.is_empty() { None } else { l.mul(&Poly::lit(1 << k)?) }
                }
                _ => None,
            },
            ExprKind::Cast(x, ty @ TypeExpr::Named(t, args)) if args.is_empty() && IntTy::named(t).is_some() => {
                self.index_poly(x, scope, true).filter(|p| p.number().is_none_or(|n| holds(ty, n.into())))
            }
            _ => None,
        }
    }

    /// The path to an integer in a struct from outside the body, which leaves it alone.
    fn fixed_field(&self, e: &Expr) -> Option<String> {
        field_path(e).filter(|p| self.fx.keeps(p) && (self.inp.int_type_of)(p).is_some())
    }

    fn let_at(&self, name: &str, scope: usize) -> Option<usize> {
        self.lets[..scope].iter().rposition(|l| l.name == name)
    }

    /// Something with the type of `e`; nothing for literals.
    fn type_of(&self, e: &Expr, scope: usize) -> Option<OfType> {
        match &e.kind {
            ExprKind::Ident(n) => match self.let_at(n, scope) {
                Some(at) => self.type_of(self.lets[at].value?, at),
                None => Some(OfType::Var(n.clone())),
            },
            ExprKind::Field(..) => self.fixed_field(e).map(OfType::Var),
            ExprKind::Binary(BinOp::Shl, l, _) => self.type_of(l, scope),
            ExprKind::Binary(_, l, r) => self.type_of(l, scope).or_else(|| self.type_of(r, scope)),
            ExprKind::Cast(_, TypeExpr::Named(t, _)) => Some(OfType::Named(t.clone())),
            _ => None,
        }
    }

    /// Collects what makes every step of `e` keep its value: the result of each operator and each cast is
    /// at least zero and fits its type. `bounded` says that `e` is no larger than something that has been
    /// tested to fit the same type; no part of a sum is larger than the sum when none is below zero.
    fn cover(&self, e: &Expr, scope: usize, bounded: bool, out: &mut Cover) -> Option<()> {
        let span = (e.span.start, e.span.end);
        let ExprKind::Binary(op, l, r) = &e.kind else {
            return match &e.kind {
                ExprKind::Ident(n) => match self.let_at(n, scope) {
                    Some(at) if self.lets[at].round => Some(()),
                    Some(at) => self.cover(self.lets[at].value?, at, bounded, out),
                    None => {
                        out.names.insert(n.clone());
                        Some(())
                    }
                },
                ExprKind::Field(..) => {
                    out.names.insert(self.fixed_field(e)?);
                    Some(())
                }
                ExprKind::Cast(x, _) => {
                    if !bounded {
                        out.tests.push(self.fits(e, scope)?);
                    }
                    let (from, to) = (self.int_type(self.type_of(x, scope).as_ref()), self.int_type(self.type_of(e, scope).as_ref()));
                    let is_number = self.index_poly(e, scope, false)?.number().is_some();
                    out.doubtful |= !is_number && !matches!((from, to), (Some(from), Some(to)) if from.values().hi <= to.limits().hi);
                    self.cover(x, scope, false, out)
                }
                _ => Some(()),
            };
        };
        let value = self.index_poly(e, scope, false)?;
        if value.terms.is_empty() && self.type_of(e, scope).is_none() || matches!(op, BinOp::Div | BinOp::Mod) {
            // Numbers only: rustc works them out, or the operator keeps its test.
            return Some(());
        }
        // `y + dy` where `dy` is -1 in this round.
        let below_zero = |x: &Expr| self.index_poly(x, scope, false).and_then(|p| p.number()).is_some_and(|n| n < 0);
        let (left, right) = (below_zero(l), below_zero(r));
        if *op == BinOp::Sub && !right || *op == BinOp::Add && (left || right) {
            // No larger than its left side. What is left of `i + k - k` cannot be below zero.
            if value.subtracts() {
                if value.konst <= 0 && value.terms.iter().all(|t| t.coef < 0) {
                    return None;
                }
                out.tests.push(LoopTest::NotNegative(value));
            }
            out.subtracts = true;
            out.doubtful = true;
            out.fits.push(span);
            self.cover(l, scope, false, out)?;
            return self.cover(r, scope, *op == BinOp::Sub, out);
        }
        if left || right {
            return None;
        }
        if !bounded {
            out.tests.push(self.fits(e, scope)?);
        }
        if *op == BinOp::Shl {
            // Bits that do not fit are dropped without a trap.
            out.doubtful = true;
            return self.cover(l, scope, true, out);
        }
        out.fits.push(span);
        for (part, other) in [(l, r), (r, l)] {
            // `(a + b) * c` is smaller than `a + b` when `c` is zero.
            let part_is_less = *op == BinOp::Add || self.index_poly(other, scope, false).and_then(|p| p.number()).is_some_and(|n| n > 0);
            let is_leaf = match &part.kind {
                ExprKind::Int(_) | ExprKind::Field(..) => true,
                ExprKind::Ident(n) => self.let_at(n, scope).is_none_or(|at| self.lets[at].round),
                _ => false,
            };
            out.doubtful |= !part_is_less && !is_leaf;
            self.cover(part, scope, part_is_less, out)?;
        }
        Some(())
    }

    fn fits(&self, e: &Expr, scope: usize) -> Option<LoopTest> {
        Some(LoopTest::Fits { value: self.index_poly(e, scope, false)?, ty: self.type_of(e, scope)? })
    }
}

/// `e` is `slice.len`.
pub fn is_len_of(e: &Expr, slice: &str) -> bool {
    matches!(&e.kind, ExprKind::Field(b, f) if f == "len" && field_path(b).is_some_and(|p| p == slice))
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

/// How code leaves the loop around it (`breaks`), its function (`returns`) or only this iteration (`conts`).
#[derive(Default)]
pub struct Exits {
    loops: usize,
    pub breaks: bool,
    pub returns: bool,
    pub conts: bool,
}

impl Exits {
    pub fn of(b: &Block) -> Exits {
        let mut v = Exits::default();
        walk_block(&mut v, b);
        v
    }
}

impl Visit for Exits {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Ret { .. } => self.returns = true,
            Stmt::Break(_) if self.loops == 0 => self.breaks = true,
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
        self.returns |= matches!(e.kind, ExprKind::Try(_));
        true
    }
}

fn stmt_ends_iteration(st: &Stmt) -> bool {
    ends_iteration(|v| walk_stmt(v, st))
}

fn ends_iteration(walk: impl FnOnce(&mut Exits)) -> bool {
    let mut v = Exits::default();
    walk(&mut v);
    v.breaks || v.returns || v.conts
}

fn body_leaves_loop(b: &Block) -> bool {
    let v = Exits::of(b);
    v.breaks || v.returns
}

/// Slices whose `.len` is compared with something that changes in the loop (`i < w.len`).
/// That comparison is most likely the access's own bounds guard, which LLVM already uses.
fn slices_compared_by_len(b: &Block, loop_var: &str, fx: &NameEffects) -> BTreeSet<String> {
    struct Names<'a>(&'a mut dyn FnMut(&Expr) -> bool);
    impl Visit for Names<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            (self.0)(e)
        }
    }
    fn lens(e: &Expr, out: &mut BTreeSet<String>) {
        let mut f = |x: &Expr| {
            if let ExprKind::Field(b, f) = &x.kind {
                if f == "len" {
                    out.extend(field_path(b));
                }
            }
            true
        };
        walk_expr(&mut Names(&mut f), e);
    }
    fn varies(e: &Expr, loop_var: &str, fx: &NameEffects) -> bool {
        let mut hit = false;
        let mut f = |x: &Expr| {
            let path = field_path(x);
            hit |= path.as_ref().is_some_and(|p| p == loop_var || fx.binds(p) || fx.writes(p));
            path.is_none()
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
