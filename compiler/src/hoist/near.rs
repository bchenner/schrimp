//! One bounds test for neighbours in `--release`: `xs[p]`, `xs[p + 1]` and `xs[p + 2]` in the statements of a block.
//!
//! ```text
//! let p: usize = 3 * (tri[k] as usize);              // `p` is not known before the loop, so no test before it helps
//! __smp_must_near(p, 2, xs.len());                   // p + 2 is an index of `xs`
//! let (x, y, z) = (xs[p], xs[p + 1], xs[p + 2]);     // no tests, and no `+` that has to look for an overflow
//! ```
//!
//! `for k in 0..3 { s += xs[p + k]; }` counts as three accesses: a loop between literals, with no other loop in it,
//! that goes through all its rounds. It then has one copy, where a test before the loop alone leaves two.
//!
//! The test stands before the statement with the first of the accesses. It may stop the program there, because the
//! access with the largest index is sure to come and to trap: it is not under a condition, and nothing on the way to
//! it can end the block or be seen from outside (`Harmless`). The test goes for all accesses that are no further than
//! this one, also for those under a condition, until a statement gives one of the names in the index another value or
//! the list another length. Indexes are compared as in the rest of this pass, as polynomials, and count only if they
//! are exact: made of names that are never below zero, without `-`, so that the base is the smallest step.

use std::cell::OnceCell;
use std::ops::Range;

use super::*;
use crate::ast_walk::part_effects;

/// How many statements a test looks ahead, so that a long function takes no long time.
const AHEAD: usize = 48;

pub struct NearTest {
    pub slice: String,
    /// The index of the first access, if it is not just the number `from`, and how far after it the last element
    /// lies that is tested.
    pub at: Option<Expr>,
    pub from: i64,
    pub more: i64,
    /// The accesses that need no test after it, and the `+` and `*` in their indexes that cannot overflow.
    pub spans: Vec<((usize, usize), HoistCheck)>,
    pub fits: Vec<(usize, usize)>,
    /// The number of the statement before which this ends.
    pub until: usize,
}

/// The statements of a block and its last expression, as one list.
pub struct Nears<'a> {
    parts: Vec<Result<&'a Stmt, &'a Expr>>,
    effects: Vec<OnceCell<NameEffects>>,
}

impl<'a> Nears<'a> {
    pub fn new(b: &'a Block) -> Nears<'a> {
        let parts: Vec<_> = b.stmts.iter().map(Ok).chain(b.tail.as_deref().map(Err)).collect();
        Nears { effects: parts.iter().map(|_| OnceCell::new()).collect(), parts }
    }

    fn effects(&self, i: usize, uses: ParamUses) -> &NameEffects {
        self.effects[i].get_or_init(|| part_effects(self.parts[i], uses))
    }

    /// The accesses in `from..to`, in the order in which they run, and those that share their span with another one.
    fn scan<'s>(&'s self, parts: Range<usize>, inp: &'s HoistInput<'s>, harmless: &Harmless) -> (Vec<Access<'s>>, HashSet<(usize, usize)>) {
        let mut fx = NameEffects::default();
        parts.clone().for_each(|i| fx.join(self.effects(i, inp.param_uses)));
        let mut sc = Scanner { inp, fx: &fx, conditional: false, small: Small::Innermost, rounds: 1, missed: false, lets: Vec::new(), accesses: Vec::new(), all_spans: Vec::new() };
        for part in self.parts[parts].iter().copied() {
            // `f(x)? + xs[p]` may leave before it comes to `xs`. After the statement the scanner looks at that itself.
            let leaves_inside = match part {
                Ok(Stmt::Ret { value: Some(e), .. } | Stmt::If { cond: e, .. }) | Err(e) => ends_iteration(|v| walk_expr(v, e)),
                Ok(st) => stmt_ends_iteration(st),
            };
            sc.conditional |= leaves_inside || !harmless.part(part);
            match part {
                Ok(st) => sc.stmt(st),
                Err(e) => sc.expr(e),
            }
        }
        let mut seen = HashSet::new();
        let twice = sc.all_spans.iter().filter(|s| !seen.insert(**s)).copied().collect();
        (sc.accesses, twice)
    }

    /// The tests to make before statement `k`. `fixed` tells whether a list has a length that rustc knows.
    pub fn plan<'s>(&'s self, k: usize, inp: &'s HoistInput<'s>, harmless: &Harmless, fixed: &dyn Fn(&Expr) -> bool) -> Vec<NearTest> {
        let mut out = Vec::new();
        let usable = |a: &Access| a.exact && a.cover.tests.is_empty() && !(inp.done)(&a.span);
        let key = |a: &Access| (a.slice.clone(), a.index.terms.clone(), a.ty.clone());
        let mut seen = BTreeSet::new();
        let mut scans = BTreeMap::new();
        for first in self.scan(k..k + 1, inp, harmless).0 {
            // A constant index of an array is tested by rustc.
            let of_array = first.index.terms.is_empty() && fixed(first.base);
            if !usable(&first) || !first.certain || of_array || !seen.insert(key(&first)) {
                continue;
            }
            let Some(at) = first.at.clone() else { continue };
            let end = self.parts.len().min(k + AHEAD);
            let ends = |i: &usize| {
                let fx = self.effects(*i, inp.param_uses);
                fx.binds(&first.slice) || fx.resizes(&first.slice) || first.index.terms.iter().flat_map(|t| &t.vars).any(|v| !fx.keeps(v))
            };
            let until = (k + 1..end).find(ends).unwrap_or(end);
            let (all, twice) = scans.entry(until).or_insert_with(|| self.scan(k..until, inp, harmless));
            let near = || all.iter().filter(|a| usable(a) && !twice.contains(&a.span) && key(a) == key(&first));
            let Some(last) = near().filter(|a| a.certain).map(|a| a.index.konst).max() else { continue };
            let mut spans: BTreeMap<(usize, usize), Vec<&Access>> = BTreeMap::new();
            near().filter(|a| a.index.konst <= last).for_each(|a| spans.entry(a.span).or_default().push(a));
            // In every round of a small loop.
            spans.retain(|_, of| of.len() == of[0].rounds);
            let covered = || spans.values().flatten();
            let from = first.index.konst - (first.lanes - 1);
            if covered().map(|a| a.index.konst).collect::<BTreeSet<_>>().len() < 2 || last < from {
                continue;
            }
            let check = |of: &[&Access]| HoistCheck {
                slice: first.slice.clone(),
                loop_var: String::new(),
                index: of.iter().map(|a| a.index.clone()).collect(),
                lanes: of[0].lanes,
            };
            out.push(NearTest {
                at: Some(at).filter(|_| !first.index.terms.is_empty()),
                from,
                more: last - from,
                spans: spans.iter().map(|(span, of)| (*span, check(of))).collect(),
                fits: covered().flat_map(|a| a.cover.fits.iter().copied()).collect(),
                slice: first.slice,
                until,
            });
        }
        out
    }
}
