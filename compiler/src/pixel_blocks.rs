//! Does the channels of a pixel in one loop over numbers that lie side by side.
//!
//! ```text
//! for i in 0..n { let p = 4 * i; let t = a[p + 3] as u32; for k in 0..3 { out[p + k] = mix(out[p + k], a[p + k], t); } }
//! ```
//!
//! LLVM takes the channels of 16 pixels apart, computes each one, and puts them together again. But the formula is the
//! same for all of them, so a vector can go over the bytes as they lie there. Release code does blocks
//! of 16 pixels, or of 32 if they have fewer than four channels:
//!
//! ```text
//! let a0: &[u8; 64] = the pixels of `a`;  let a1: [u8; 64] = the fourth byte of each, four times;
//! let o: &mut [u8; 64] = the pixels of `out`;
//! for j in 0..64 { let v = mix(o[j], a0[j], a1[j] as u32); let w = o[j]; o[j] = (w & MASK[j]) | (v & !MASK[j]); }
//! ```
//!
//! and `narrow_math` then writes the inner loop in 16 bits. The loop as it was written does the pixels that are left.
//!
//! Why the result is the same. Nothing in the loop can trap (`never_traps`), so only the order of reads and writes counts.
//! Every channel is written once in a round, to one list. Of that list, a round reads what it writes to the same place,
//! channels that no round writes, and channels of its own pixel before the first store. So a block may read all it
//! needs and then store all. A channel that the loop leaves alone gets the number it has. Blocks are taken out of the
//! lists with a test of their length (`__smp_block`), so a block that would touch anything outside is left to the loop.
//!
//! Two stores have the same formula if their trees are equal and each pair of accesses is as far apart as the stores
//! (the same channel) or not at all (one channel for all, like `t`). See `Pixels::same`.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, VisitMut, field_path, root_of, walk_expr, walk_expr_mut, walk_stmt};
use crate::hoist::{Poly, literal};
use crate::narrow_math::{NarrowInput, is_free, never_traps, small_body, value_of};
use crate::num_ranges::{ArithOp, Num, NumEnv, Range};
use crate::span::Span;

/// The smallest block.
pub const PIXELS: usize = 16;
/// The variable of the inner loop, and the block that it writes.
pub const ELEMENT: &str = "__smp_j";
pub const OUT: &str = "__smp_o";
/// A pixel has at most this many channels.
const MOST_LANES: usize = 4;
/// To give each channel of a pixel the number of another one takes six steps for 16 bytes. Once is worth it. A gray
/// image, which does it three times, got slower with AVX2.
const MOST_SPREADS: usize = 1;
/// Copies of pixels that are not side by side.
const MOST_COPIES: usize = 4;

/// The loop over the elements of a block, and what is ready before it.
pub struct Plan {
    /// The channels of a pixel.
    pub lanes: usize,
    /// The step of the loop is this number, and has to be `lanes`.
    pub when: Option<String>,
    /// Elsewhere LLVM has instructions that take the channels apart, and is as fast without the blocks, or faster.
    pub only_x86: bool,
    pub tables: Vec<Table>,
    pub taken: Vec<Taken>,
    pub out: Place,
    pub body: Block,
}

/// `list[at - back..]`, for the first pixel of the block.
pub struct Place {
    pub list: Expr,
    pub at: Expr,
    pub back: usize,
    /// The type of an element.
    pub element: String,
}

pub struct Taken {
    pub name: String,
    pub from: Place,
    pub how: How,
}

/// How the numbers of a list go to the elements of a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    /// One after the other.
    Same,
    /// This channel of each pixel, for all its channels.
    Spread(usize),
    /// Pixels that are further apart than those that are written.
    Every(Step),
    /// The same for every pixel.
    Table,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    By(i64),
    Name(String),
}

/// Numbers that are the same for every pixel, one for each channel.
pub struct Table {
    pub name: String,
    pub element: String,
    pub of: Vec<Expr>,
    range: Range,
}

impl Plan {
    /// How many pixels a block has. LLVM writes a loop over fewer than 64 elements out before it looks for vectors, and
    /// with AVX2 then finds none in a mix of two channels.
    pub fn pixels(&self) -> usize {
        if self.lanes == 4 { PIXELS } else { 2 * PIXELS }
    }

    pub fn size(&self) -> usize {
        self.lanes * self.pixels()
    }

    /// The names that `body` uses.
    pub fn bind(&self, env: &mut NumEnv) {
        for t in &self.tables {
            env.bind_list(&t.name, &t.element, Some(t.range));
        }
        for t in &self.taken {
            env.bind_list(&t.name, &t.from.element, None);
        }
        env.bind_list(OUT, &self.out.element, None);
        env.bind_for(ELEMENT, &int(0), &int(self.size()), false);
    }
}

pub struct PixelInput<'i> {
    pub narrow: NarrowInput<'i>,
    /// A test before the loop knows that the steps of this index fit their types.
    pub tested: &'i dyn Fn(&(usize, usize)) -> bool,
    /// The type of a whole number of the program.
    pub int_name: &'i dyn Fn(&Expr) -> Option<&'static str>,
}

/// What a name of the body is.
#[derive(Clone, Copy)]
enum Is<'a> {
    /// `let name: ty = value;` in the statement number `top` of the loop.
    Let { ty: Option<&'a TypeExpr>, value: &'a Expr, top: usize },
    /// The variable of a small loop, in one of its rounds.
    Round(i64),
}

/// The names of the body in scope, innermost last.
type Scope<'a> = [(&'a str, Is<'a>)];

/// An expression, where it stands, and in which statement of the loop.
#[derive(Clone, Copy)]
struct Tree<'a, 's> {
    e: &'a Expr,
    scope: &'s Scope<'a>,
    top: usize,
}

/// Tells an expression of the body from all others.
type Node = *const Expr;

struct Store<'a> {
    list: &'a Expr,
    at: &'a Expr,
    span: Span,
    value: &'a Expr,
    scope: Vec<(&'a str, Is<'a>)>,
    top: usize,
}

impl<'a> Store<'a> {
    fn value(&self) -> Tree<'a, '_> {
        Tree { e: self.value, scope: &self.scope, top: self.top }
    }
}

fn key(e: &Expr) -> (usize, usize) {
    (e.span.start, e.span.end)
}

fn int(n: usize) -> Expr {
    Expr { kind: ExprKind::Int(n as i128), span: Span::default() }
}

fn named(ty: &str) -> TypeExpr {
    TypeExpr::Named(ty.to_string(), Vec::new())
}

/// The loops over blocks that can go before the loop `inp` is about. With more than one, each is for its own step.
pub fn pixel_blocks(inp: &PixelInput) -> Vec<Plan> {
    let mut stores = Vec::new();
    if collect(inp, inp.narrow.body, &mut Vec::new(), None, &mut stores).is_none() || stores.len() < 2 {
        return Vec::new();
    }
    let Some(places) = places(inp, &stores) else { return Vec::new() };
    let (sizes, when): (&[usize], _) = match steps_of(&places[0], inp.narrow.loop_var) {
        Some(Some(Step::By(2))) => (&[2], None),
        Some(Some(Step::By(3))) => (&[3], None),
        Some(Some(Step::By(4))) => (&[4], None),
        Some(Some(Step::Name(n))) => (&[4, 3], Some(n)),
        _ => return Vec::new(),
    };
    if !never_traps(&inp.narrow) {
        return Vec::new();
    }
    let first = places.iter().map(|p| p.konst).min().unwrap_or(0);
    let plan = |lanes: &usize| {
        let mut p = Pixels {
            inp,
            stores: &stores,
            places: &places,
            lanes: *lanes,
            when: when.as_deref(),
            first,
            hows: HashMap::new(),
            numbers: HashMap::new(),
            pairs: HashMap::new(),
        };
        p.plan()
    };
    sizes.iter().filter_map(plan).collect()
}

/// The stores of the loop, with the rounds of a small loop written out.
fn collect<'a>(
    inp: &PixelInput<'a>,
    b: &'a Block,
    scope: &mut Vec<(&'a str, Is<'a>)>,
    top: Option<usize>,
    out: &mut Vec<Store<'a>>,
) -> Option<()> {
    let outer = scope.len();
    for (n, st) in b.stmts.iter().enumerate() {
        let top_here = top.unwrap_or(n);
        match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Let { is_mut: false, name, ty, value, .. } => scope.push((name, Is::Let { ty: ty.as_ref(), value, top: top_here })),
            Stmt::Assign { target, op: AssignOp::Set, value, .. } => {
                let ExprKind::Index(list, at) = &target.kind else { return None };
                out.push(Store { list, at, span: target.span, value, scope: scope.clone(), top: top_here });
            }
            Stmt::ForRange { lanes: None, var, start, end, inclusive, body, .. } if top.is_none() => {
                let (first, end) = (literal(start)?, literal(end)? + i128::from(*inclusive));
                if end - first > MOST_LANES as i128 {
                    return None;
                }
                for k in first..end {
                    scope.push((var, Is::Round(i64::try_from(k).ok()?)));
                    collect(inp, body, scope, Some(n), out)?;
                    scope.pop();
                }
            }
            Stmt::Expr(e) if (inp.narrow.erased)(e) => {}
            _ => return None,
        }
        if out.len() > MOST_LANES {
            return None;
        }
    }
    scope.truncate(outer);
    b.tail.is_none().then_some(())
}

/// The indexes of the stores, if they are to one list and only differ in a number.
fn places(inp: &PixelInput, stores: &[Store]) -> Option<Vec<Poly>> {
    let list = field_path(stores[0].list)?;
    let one = |s: &Store| {
        let known = (inp.narrow.unchecked)(&(s.span.start, s.span.end)) && field_path(s.list).as_ref() == Some(&list);
        index(inp, s.at, &s.scope, s.span).filter(|_| known)
    };
    let all = stores.iter().map(one).collect::<Option<Vec<_>>>()?;
    all.iter().all(|p| p.terms == all[0].terms).then_some(all)
}

fn find<'a>(scope: &Scope<'a>, name: &str) -> Option<(usize, Is<'a>)> {
    scope.iter().rposition(|(n, _)| *n == name).map(|k| (k, scope[k].1))
}

/// The index of the access at `access`, in names from before the loop. No step of it leaves its type, but a cast may
/// cut something off.
fn index(inp: &PixelInput, at: &Expr, scope: &Scope, access: Span) -> Option<Poly> {
    poly(inp, at, scope, (inp.tested)(&(access.start, access.end)))
}

fn poly(inp: &PixelInput, e: &Expr, scope: &Scope, tested: bool) -> Option<Poly> {
    let of = |x: &Expr| poly(inp, x, scope, tested);
    match &e.kind {
        ExprKind::Int(n) => Poly::lit(i64::try_from(*n).ok()?),
        ExprKind::Ident(n) => match find(scope, n) {
            Some((_, Is::Round(k))) => Poly::lit(k),
            Some((k, Is::Let { value, .. })) => poly(inp, value, &scope[..k], tested),
            None => Some(Poly::var(n)),
        },
        ExprKind::Field(..) => field_path(e).filter(|p| find(scope, root_of(p)).is_none()).map(|p| Poly::var(&p)),
        ExprKind::Binary(BinOp::Add, l, r) => of(l)?.add(&of(r)?),
        ExprKind::Binary(BinOp::Sub, l, r) => of(l)?.sub(&of(r)?),
        ExprKind::Binary(BinOp::Mul, l, r) => {
            let (a, b) = (of(l)?, of(r)?);
            if a.number() == Some(0) || b.number() == Some(0) { Poly::lit(0) } else { a.mul(&b) }
        }
        ExprKind::Binary(op @ (BinOp::Div | BinOp::Mod), l, r) => {
            let (a, b) = (of(l)?.number()?, of(r)?.number()?);
            if a < 0 || b <= 0 { None } else { Poly::lit(if *op == BinOp::Div { a / b } else { a % b }) }
        }
        ExprKind::Binary(BinOp::Shl, l, r) if tested => match r.kind {
            ExprKind::Int(k @ 0..=30) => of(l)?.mul(&Poly::lit(1 << k)?),
            _ => None,
        },
        ExprKind::Cast(x, TypeExpr::Named(..)) => {
            let env = inp.narrow.env;
            let fits = match (env.num(x), env.num(e)) {
                (Num::Int { range, .. }, Num::Int { ty: Some(t), .. }) => range.within(t.limits()),
                _ => false,
            };
            of(x).filter(|p| tested || fits || p.number().is_some_and(|n| (0..128).contains(&n)))
        }
        _ => None,
    }
}

/// How far `p` goes on with each round. `Some(None)`: not at all.
fn steps_of(p: &Poly, loop_var: &str) -> Option<Option<Step>> {
    let mut own = p.terms.iter().filter(|t| t.vars.iter().any(|v| v == loop_var));
    let Some(t) = own.next() else { return Some(None) };
    let rest: Vec<&String> = t.vars.iter().filter(|v| *v != loop_var).collect();
    let step = match (&rest[..], t.coef) {
        ([], n) if t.vars.len() == 1 => Step::By(n),
        ([name], 1) if t.vars.len() == 2 => Step::Name(name.to_string()),
        _ => return None,
    };
    own.next().is_none().then_some(Some(step))
}

/// Finds out which channels have the same formula. The first store of a group stands for all of it.
struct Pixels<'a, 'p> {
    inp: &'p PixelInput<'a>,
    stores: &'p [Store<'a>],
    places: &'p [Poly],
    lanes: usize,
    /// The name of the step that is `lanes`.
    when: Option<&'p str>,
    /// The smallest number in the indexes of the stores: the first channel.
    first: i64,
    /// How an access of the first store goes on.
    hows: HashMap<(usize, Node), How>,
    /// What a number of the first store is in the other ones, where it is not the same.
    numbers: HashMap<(usize, Node), HashMap<usize, Expr>>,
    /// The expression of the second store that one of the first was compared with, and the result.
    pairs: HashMap<(usize, usize, Node), (Node, bool)>,
}

/// The type of the elements of a list, if a block can hold them.
fn small_element(inp: &PixelInput, access: &Expr) -> Option<String> {
    match inp.narrow.env.num(access) {
        Num::Int { ty: Some(t), .. } if t.most_bits() <= 16 => Some(t.name()),
        _ => None,
    }
}

/// Only numbers without a type, which the place they stand in gives them.
fn is_bare(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) => true,
        ExprKind::Unary(_, x) => is_bare(x),
        ExprKind::Binary(_, l, r) => is_bare(l) && is_bare(r),
        _ => false,
    }
}

/// Rust knows the type of `e` wherever it stands.
fn is_typed(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Cast(..) => true,
        ExprKind::Unary(_, x) | ExprKind::Binary(BinOp::Shl | BinOp::Shr, x, _) => is_typed(x),
        ExprKind::Binary(_, l, r) => is_typed(l) || is_typed(r),
        _ => false,
    }
}

impl<'a> Pixels<'a, '_> {
    fn lane(&self, store: usize) -> usize {
        (self.places[store].konst - self.first) as usize
    }

    fn plan(&mut self) -> Option<Plan> {
        let mut lanes: Vec<usize> = (0..self.stores.len()).map(|s| self.lane(s)).collect();
        lanes.sort_unstable();
        lanes.dedup();
        if lanes.len() != self.stores.len() || lanes[lanes.len() - 1] >= self.lanes {
            return None;
        }
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for s in 0..self.stores.len() {
            match (0..groups.len()).find(|g| self.compare(groups[*g][0], s)) {
                Some(g) => groups[g].push(s),
                None => groups.push(vec![s]),
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
        if groups[0].len() < 2 {
            return None;
        }
        let s = &self.stores[0];
        let target = Expr { kind: ExprKind::Index(Box::new(s.list.clone()), Box::new(s.at.clone())), span: s.span };
        let out = self.place(&target, s.list, s.at, &s.scope, self.lane(0))?;
        let mut w = Writer {
            of: self,
            group: &[],
            lets: HashMap::new(),
            stmts: Vec::new(),
            tables: Vec::new(),
            taken: Vec::new(),
            fits: HashSet::new(),
            made: 0,
        };
        let mut values = Vec::new();
        for g in &groups {
            (w.group, w.lets) = (g, HashMap::new());
            let e = w.tree(self.stores[g[0]].value())?;
            values.push((w.name(Some(named(&out.element)), e), g.iter().map(|s| self.lane(*s)).collect::<Vec<_>>()));
        }
        let work = Work::of(&w.stmts);
        let all = lanes.len() == self.lanes;
        if !all {
            let old = w.element(OUT);
            let left = (0..self.lanes).filter(|l| !lanes.contains(l)).collect();
            values.push((w.name(Some(named(&out.element)), old), left));
        }
        let count = |is: fn(&How) -> bool| w.taken.iter().filter(|(.., t)| is(&t.how)).count();
        let (spreads, copies) = (count(|h| matches!(h, How::Spread(_))), count(|h| matches!(h, How::Every(_))));
        // LLVM does copies of whole pixels well, and those where channels change places. Three formulas for a pixel are
        // as much work as they save.
        let gains = match work {
            0 => spreads == 0 && !(groups.len() == 1 && all),
            1 => groups.len() < 3 || spreads == 0,
            _ => groups.len() < 3,
        };
        if !gains || spreads > MOST_SPREADS || copies > MOST_COPIES {
            return None;
        }
        let mut values = values.into_iter();
        let mut value = values.next()?.0;
        for (other, of) in values {
            value = w.pick(&out.element, other, &of, value);
        }
        let (target, span) = (w.element(OUT), w.span());
        w.stmts.push(Stmt::Assign { target, op: AssignOp::Set, value, span });
        let (fits, taken) = (w.fits, w.taken.into_iter().map(|(.., t)| t).collect::<Vec<_>>());
        let body = Block { stmts: w.stmts, tail: None, span: self.inp.narrow.body.span };
        let only_x86 = self.lanes != 3 && w.tables.is_empty() && taken.iter().all(|t| t.how == How::Same);
        let when = self.when.map(str::to_string);
        let mut plan = Plan { lanes: self.lanes, when, only_x86, tables: w.tables, taken, out, body };
        let mut env = self.inp.narrow.env.clone();
        plan.bind(&mut env);
        plan.body = small_body(&NarrowInput {
            loop_var: ELEMENT,
            end: &int(plan.size()),
            body: &plan.body,
            env: &env,
            // Every list is an array of the size of the block.
            unchecked: &|_| true,
            fits: &|sp| fits.contains(sp),
            erased: &|_| false,
        })?;
        Some(plan)
    }

    /// Where a block starts that has `list[at]` in the channel `back`.
    fn place(&self, access: &Expr, list: &Expr, at: &Expr, scope: &Scope, back: usize) -> Option<Place> {
        let at = self.outside(at, scope)?;
        Some(Place { list: list.clone(), at, back, element: small_element(self.inp, access)? })
    }

    /// `e` in names from before the loop and the loop variable, if it can stand alone there: it may have been in a
    /// branch where more was known.
    fn outside(&self, e: &Expr, scope: &Scope) -> Option<Expr> {
        let (mut left, mut e) = (200, e.clone());
        Outside { scope, left: &mut left }.expr(&mut e);
        (left > 0 && is_free(&self.inp.narrow, &e)).then_some(e)
    }

    /// Whether store `y` has the formula of store `x`.
    fn compare(&mut self, x: usize, y: usize) -> bool {
        let (hows, stores) = (self.hows.clone(), self.stores);
        let same = self.same(stores[x].value(), stores[y].value(), x, y);
        if !same {
            self.hows = hows;
            self.numbers.retain(|_, of| {
                of.remove(&y);
                !of.is_empty()
            });
        }
        same
    }

    /// What a name of the body stands for, and the type that was written for it.
    fn open<'s>(&self, mut t: Tree<'a, 's>) -> (Tree<'a, 's>, Option<&'a TypeExpr>) {
        let mut ty = None;
        while let ExprKind::Ident(n) = &t.e.kind
            && let Some((k, Is::Let { ty: of, value, top })) = find(t.scope, n)
        {
            ty = of;
            t = Tree { e: value, scope: &t.scope[..k], top };
        }
        (t, ty)
    }

    /// `a` in store `x` is `b` in store `y`, but for the channel.
    fn same(&mut self, a: Tree<'a, '_>, b: Tree<'a, '_>, x: usize, y: usize) -> bool {
        let ((s, s_ty), (t, t_ty)) = (self.open(a), self.open(b));
        // The type of `200` is that of its name.
        if (is_bare(s.e) || is_bare(t.e)) && s_ty != t_ty {
            return false;
        }
        // One expression of `x` cannot be two of `y`.
        let partner: Node = t.e;
        if let Some((known, same)) = self.pairs.get(&(x, y, s.e as Node)) {
            return *known == partner && *same;
        }
        let same = self.same_tree(s, t, x, y) || self.is_number_of_channel(s, t, x, y);
        self.pairs.insert((x, y, s.e), (partner, same));
        same
    }

    fn same_tree(&mut self, s: Tree<'a, '_>, t: Tree<'a, '_>, x: usize, y: usize) -> bool {
        let (on, to) = (|e| Tree { e, ..s }, |e| Tree { e, ..t });
        let is_outer = |n: &str| find(s.scope, n).is_none() && find(t.scope, n).is_none();
        match (&s.e.kind, &t.e.kind) {
            (ExprKind::Int(m), ExprKind::Int(n)) => m == n,
            (ExprKind::Bool(m), ExprKind::Bool(n)) => m == n,
            (ExprKind::Ident(m), ExprKind::Ident(n)) => m == n && m != self.inp.narrow.loop_var && is_outer(m),
            (ExprKind::Field(..), ExprKind::Field(..)) => {
                field_path(s.e).is_some_and(|p| is_outer(root_of(&p)) && Some(p) == field_path(t.e))
            }
            (ExprKind::Cast(e, m), ExprKind::Cast(f, n)) => m == n && self.same(on(e), to(f), x, y),
            (ExprKind::Unary(m, e), ExprKind::Unary(n, f)) => m == n && self.same(on(e), to(f), x, y),
            (ExprKind::Binary(m, e, g), ExprKind::Binary(n, f, h)) => {
                m == n && self.same(on(e), to(f), x, y) && self.same(on(g), to(h), x, y)
            }
            (
                ExprKind::MethodCall { receiver: e, method: m, args: g },
                ExprKind::MethodCall { receiver: f, method: n, args: h },
            ) => {
                m == n
                    && g.len() == h.len()
                    && self.same(on(e), to(f), x, y)
                    && g.iter().zip(h).all(|(g, h)| self.same(on(&g.expr), to(&h.expr), x, y))
            }
            (ExprKind::Call { callee: e, args: g }, ExprKind::Call { callee: f, args: h }) => {
                field_path(e).is_some_and(|e| Some(e) == field_path(f))
                    && g.len() == h.len()
                    && g.iter().zip(h).all(|(g, h)| self.same(on(&g.expr), to(&h.expr), x, y))
            }
            (
                ExprKind::IfExpr { cond: c, then_blk: e, else_blk: g },
                ExprKind::IfExpr { cond: d, then_blk: f, else_blk: h },
            ) => match (value_of(e), value_of(f), value_of(g), value_of(h)) {
                (Some(e), Some(f), Some(g), Some(h)) => {
                    self.same(on(c), to(d), x, y) && self.same(on(e), to(f), x, y) && self.same(on(g), to(h), x, y)
                }
                _ => false,
            },
            (ExprKind::Index(..), ExprKind::Index(..)) => match self.how(s, t, x, y) {
                Some(how) => *self.hows.entry((x, s.e)).or_insert_with(|| how.clone()) == how,
                None => false,
            },
            _ => false,
        }
    }

    /// Both are numbers of one type that are the same for every pixel, and fit in 16 bits.
    fn is_number_of_channel(&mut self, s: Tree<'a, '_>, t: Tree<'a, '_>, x: usize, y: usize) -> bool {
        let number = |t: Tree| {
            let e = self.outside(t.e, t.scope)?;
            self.range_before(&e)?;
            Some(((self.inp.int_name)(t.e)?, e))
        };
        let (Some((ty, _)), Some((other, e))) = (number(s), number(t)) else { return false };
        if ty == other {
            self.numbers.entry((x, s.e)).or_default().insert(y, e);
        }
        ty == other
    }

    /// The bounds of a number that the loop does not change, if 16 bits hold it.
    fn range_before(&self, e: &Expr) -> Option<Range> {
        let Num::Int { range, .. } = self.inp.narrow.env.num(e) else { return None };
        let ok = matches!(e.kind, ExprKind::Int(_)) || is_typed(e) && self.is_fixed(Tree { e, scope: &[], top: 0 });
        (ok && range.within(Range { lo: 0, hi: 0xffff })).then_some(range)
    }

    /// `t` is the same in every round, and reads no list.
    fn is_fixed(&self, t: Tree) -> bool {
        struct Fixed<'v, 's>(&'v str, &'s Scope<'s>, bool);
        impl Visit for Fixed<'_, '_> {
            fn expr(&mut self, e: &Expr) -> bool {
                self.2 &= match &e.kind {
                    ExprKind::Ident(n) => n != self.0 && find(self.1, n).is_none(),
                    ExprKind::Index(..) => false,
                    _ => true,
                };
                self.2
            }
        }
        let mut v = Fixed(self.inp.narrow.loop_var, t.scope, true);
        walk_expr(&mut v, t.e);
        v.2
    }

    /// How the access `a` of store `x` goes on from channel to channel, if `b` is the one of store `y`.
    fn how(&self, a: Tree<'a, '_>, b: Tree<'a, '_>, x: usize, y: usize) -> Option<How> {
        let (ExprKind::Index(list, at), ExprKind::Index(other, other_at)) = (&a.e.kind, &b.e.kind) else { return None };
        let path = field_path(list).filter(|p| Some(p) == field_path(other).as_ref() && find(a.scope, root_of(p)).is_none())?;
        let (p, q) = (index(self.inp, at, a.scope, a.e.span)?, index(self.inp, other_at, b.scope, b.e.span)?);
        let unchecked = |t: Tree| (self.inp.narrow.unchecked)(&key(t.e));
        if p.terms != q.terms || !unchecked(a) || !unchecked(b) {
            return None;
        }
        let bytes = small_element(self.inp, a.e)? == "u8" && self.lanes == 4;
        let step = steps_of(&p, self.inp.narrow.loop_var)?;
        let is_step = match &step {
            Some(Step::By(n)) => *n == self.lanes as i64,
            Some(Step::Name(n)) => Some(n.as_str()) == self.when,
            None => false,
        };
        let apart = q.konst - p.konst;
        let same = apart == self.places[y].konst - self.places[x].konst;
        let channel = (p.konst - self.first).rem_euclid(self.lanes as i64) as usize;
        let how = match step {
            // `out[p + 3] = a[p]`: a block of `a` would start before it.
            Some(_) if is_step && bytes && x == y && p.konst < self.lane(x) as i64 => How::Spread(channel),
            Some(_) if is_step && same => How::Same,
            Some(_) if is_step && bytes && apart == 0 => How::Spread(channel),
            Some(Step::By(n)) if n <= 0 => return None,
            Some(step) if !is_step && bytes && same => How::Every(step),
            None if same => How::Table,
            _ => return None,
        };
        let is_out = field_path(self.stores[0].list).is_some_and(|p| p == path);
        (!is_out || self.reads_old(&how, &p, a.top, x)).then_some(how)
    }

    /// An access to the list that the loop writes finds there what a block finds before its stores.
    fn reads_old(&self, how: &How, at: &Poly, top: usize, store: usize) -> bool {
        if at.terms != self.places[store].terms {
            return false;
        }
        match how {
            How::Same => at.konst == self.places[store].konst,
            How::Spread(channel) => {
                let written = (0..self.stores.len()).any(|s| self.lane(s) == *channel);
                !written || at.konst - self.first == *channel as i64 && self.stores.iter().all(|s| top < s.top)
            }
            _ => false,
        }
    }
}

/// Writes what the names of the body stand for in their place.
struct Outside<'o, 'a> {
    scope: &'o Scope<'a>,
    /// How many expressions more it may look at. None are left if one cannot be written.
    left: &'o mut usize,
}

impl VisitMut for Outside<'_, '_> {
    fn expr(&mut self, e: &mut Expr) {
        if *self.left == 0 {
            return;
        }
        *self.left -= 1;
        let ExprKind::Ident(n) = &e.kind else { return walk_expr_mut(self, e) };
        match find(self.scope, n) {
            Some((_, Is::Round(k))) => e.kind = ExprKind::Int(k.into()),
            Some((k, Is::Let { ty, value, .. })) => {
                let mut value = value.clone();
                Outside { scope: &self.scope[..k], left: &mut *self.left }.expr(&mut value);
                // What is known about an operator goes by its place in the text, so the value keeps its own.
                *e = match (&value.kind, ty) {
                    (ExprKind::Int(_), Some(ty)) => Expr { span: e.span, kind: ExprKind::Cast(Box::new(value), ty.clone()) },
                    _ if is_typed(&value) => value,
                    _ => return *self.left = 0,
                };
            }
            None => {}
        }
    }
}

/// How many operators and calls there are.
struct Work(usize);

impl Work {
    fn of(stmts: &[Stmt]) -> usize {
        let mut v = Work(0);
        stmts.iter().for_each(|st| walk_stmt(&mut v, st));
        v.0
    }
}

impl Visit for Work {
    fn expr(&mut self, e: &Expr) -> bool {
        self.0 += usize::from(match &e.kind {
            ExprKind::Binary(op, ..) => ArithOp::of_bin(*op).is_some() || matches!(op, BinOp::Div | BinOp::Mod),
            ExprKind::MethodCall { .. } | ExprKind::Call { .. } => true,
            _ => false,
        });
        true
    }
}

/// Writes the loop over the elements of a block.
struct Writer<'w, 'a, 'p> {
    of: &'w Pixels<'a, 'p>,
    /// The stores whose formula is written.
    group: &'w [usize],
    /// The names for the `let`s of this formula, by their values.
    lets: HashMap<Node, String>,
    stmts: Vec<Stmt>,
    tables: Vec<Table>,
    /// With the list and the index of the first element.
    taken: Vec<(String, Poly, Taken)>,
    /// Operators that a test before the loop is about. They are the same for every element.
    fits: HashSet<(usize, usize)>,
    made: usize,
}

impl<'a> Writer<'_, 'a, '_> {
    fn number(&mut self) -> usize {
        self.made += 1;
        self.made - 1
    }

    /// No expression of the program is there.
    fn span(&mut self) -> Span {
        Span::new(usize::MAX - self.number(), 0)
    }

    fn new(&mut self, kind: ExprKind) -> Expr {
        Expr { kind, span: self.span() }
    }

    /// `list[j]`
    fn element(&mut self, list: &str) -> Expr {
        let [list, at] = [list, ELEMENT].map(|n| Box::new(self.new(ExprKind::Ident(n.to_string()))));
        self.new(ExprKind::Index(list, at))
    }

    /// `let w: ty = value;`, and `w`.
    fn name(&mut self, ty: Option<TypeExpr>, value: Expr) -> Expr {
        let name = format!("__smp_w{}", self.number());
        let span = value.span;
        self.stmts.push(Stmt::Let { is_mut: false, is_ghost: false, name: name.clone(), name_span: span, ty, value, span });
        self.new(ExprKind::Ident(name))
    }

    /// `(yes & TABLE[j]) | (no & !TABLE[j])`, with a table that has all bits for these channels. With an `if`, LLVM
    /// reads what only one side needs on that side, and then makes no vectors.
    fn pick(&mut self, element: &str, yes: Expr, lanes: &[usize], no: Expr) -> Expr {
        let (ones, range) = match element {
            "u8" => (0xff, Range { lo: 0, hi: 0xff }),
            "u16" => (0xffff, Range { lo: 0, hi: 0xffff }),
            _ => (-1, Range { lo: -1, hi: 0 }),
        };
        let number = |l| Expr { kind: ExprKind::Int(if lanes.contains(&l) { ones } else { 0 }), span: Span::default() };
        let mask = self.table(element, (0..self.of.lanes).map(number).collect(), range);
        let others = self.new(ExprKind::Unary(UnOp::Not, Box::new(mask.clone())));
        let [yes, no] = [(yes, mask), (no, others)]
            .map(|(e, mask)| Box::new(self.new(ExprKind::Binary(BinOp::BitAnd, Box::new(e), Box::new(mask)))));
        self.new(ExprKind::Binary(BinOp::BitOr, yes, no))
    }

    /// The element of a new table.
    fn table(&mut self, element: &str, of: Vec<Expr>, range: Range) -> Expr {
        let name = format!("__smp_t{}", self.tables.len());
        let e = self.element(&name);
        self.tables.push(Table { name, element: element.to_string(), of, range });
        e
    }

    /// `t` for the channel that `j` is.
    fn tree(&mut self, t: Tree<'a, '_>) -> Option<Expr> {
        let of = self.of;
        if let Some(others) = of.numbers.get(&(self.group[0], t.e as Node)) {
            return self.numbers(t, others);
        }
        if of.is_fixed(t) && !self.has_numbers(t, None) {
            self.keep_fits(t.e);
            return Some(t.e.clone());
        }
        let on = |e: &'a Expr| Tree { e, ..t };
        let kind = match &t.e.kind {
            ExprKind::Ident(n) => match find(t.scope, n)? {
                (_, Is::Round(k)) => {
                    ExprKind::Cast(Box::new(self.new(ExprKind::Int(k.into()))), named((of.inp.int_name)(t.e)?))
                }
                (k, Is::Let { ty, value, top }) => {
                    let known = self.lets.get(&(value as Node)).cloned();
                    ExprKind::Ident(match known {
                        Some(name) => name,
                        None => {
                            let made = self.tree(Tree { e: value, scope: &t.scope[..k], top })?;
                            let ExprKind::Ident(name) = self.name(ty.cloned(), made).kind else { return None };
                            self.lets.insert(value, name.clone());
                            name
                        }
                    })
                }
            },
            ExprKind::Index(list, at) => return self.access(t, list, at),
            ExprKind::Cast(x, ty) => ExprKind::Cast(Box::new(self.tree(on(x))?), ty.clone()),
            ExprKind::Unary(op, x) => ExprKind::Unary(*op, Box::new(self.tree(on(x))?)),
            ExprKind::Binary(op, l, r) => {
                ExprKind::Binary(*op, Box::new(self.tree(on(l))?), Box::new(self.tree(on(r))?))
            }
            ExprKind::MethodCall { receiver, method, args } => {
                let receiver = Box::new(self.tree(on(receiver))?);
                ExprKind::MethodCall { receiver, method: method.clone(), args: self.args(t, args)? }
            }
            ExprKind::Call { callee, args } => ExprKind::Call { callee: callee.clone(), args: self.args(t, args)? },
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let cond = Box::new(self.tree(on(cond))?);
                let mut branch = |b: &'a Block| {
                    let v = self.tree(on(value_of(b)?))?;
                    Some(Block { stmts: Vec::new(), tail: Some(Box::new(v)), span: b.span })
                };
                ExprKind::IfExpr { cond, then_blk: branch(then_blk)?, else_blk: branch(else_blk)? }
            }
            _ => return None,
        };
        Some(Expr { kind, span: t.e.span })
    }

    fn args(&mut self, t: Tree<'a, '_>, args: &'a [CallArg]) -> Option<Vec<CallArg>> {
        args.iter().map(|a| Some(CallArg { mode: a.mode, expr: self.tree(Tree { e: &a.expr, ..t })? })).collect()
    }

    /// A part of `t`, or of what its names stand for, is another number for `store`, or for any of them.
    fn has_numbers(&self, t: Tree, store: Option<usize>) -> bool {
        struct Has<'h, 's> {
            numbers: &'h HashMap<(usize, Node), HashMap<usize, Expr>>,
            first: usize,
            store: Option<usize>,
            scope: &'s Scope<'s>,
            found: bool,
        }
        impl Visit for Has<'_, '_> {
            fn expr(&mut self, e: &Expr) -> bool {
                let of = self.numbers.get(&(self.first, e as Node));
                self.found |= of.is_some_and(|of| self.store.is_none_or(|s| of.contains_key(&s)));
                if let ExprKind::Ident(n) = &e.kind
                    && let Some((k, Is::Let { value, .. })) = find(self.scope, n)
                {
                    let mut inner = Has { scope: &self.scope[..k], ..*self };
                    walk_expr(&mut inner, value);
                    self.found = inner.found;
                }
                !self.found
            }
        }
        let mut v = Has { numbers: &self.of.numbers, first: self.group[0], store, scope: t.scope, found: false };
        walk_expr(&mut v, t.e);
        v.found
    }

    fn keep_fits(&mut self, e: &Expr) {
        struct Fits<'f>(&'f dyn Fn(&(usize, usize)) -> bool, &'f mut HashSet<(usize, usize)>);
        impl Visit for Fits<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                if (self.0)(&key(e)) {
                    self.1.insert(key(e));
                }
                true
            }
        }
        walk_expr(&mut Fits(self.of.inp.narrow.fits, &mut self.fits), e);
    }

    /// A number that is not the same for every channel.
    fn numbers(&mut self, t: Tree<'a, '_>, others: &HashMap<usize, Expr>) -> Option<Expr> {
        let of = self.of;
        // `t + 1` here, `t + 2` there and `9` for a third one: the number of the second one is only known in parts.
        if self.group[1..].iter().any(|s| !others.contains_key(s) && self.has_numbers(t, Some(*s))) {
            return None;
        }
        let first = of.outside(t.e, t.scope)?;
        let store = |lane: usize| self.group.iter().find(|s| of.lane(**s) == lane);
        let all: Vec<Expr> = (0..of.lanes).map(|l| store(l).and_then(|s| others.get(s)).unwrap_or(&first).clone()).collect();
        let range = all.iter().map(|e| of.range_before(e)).reduce(|a, b| Some(a?.join(b?)))??;
        let e = self.table(if range.hi <= 0xff { "u8" } else { "u16" }, all, range);
        Some(self.new(ExprKind::Cast(Box::new(e), named((of.inp.int_name)(t.e)?))))
    }

    fn access(&mut self, t: Tree<'a, '_>, list: &Expr, at: &Expr) -> Option<Expr> {
        let (of, x) = (self.of, self.group[0]);
        let how = of.hows.get(&(x, t.e as Node)).cloned().or_else(|| of.how(t, t, x, x))?;
        let path = field_path(list)?;
        if how == How::Same && field_path(of.stores[0].list).as_ref() == Some(&path) {
            return Some(self.element(OUT));
        }
        let back = if let How::Spread(channel) = how { channel } else { of.lane(x) };
        let mut start = index(of.inp, at, t.scope, t.e.span)?;
        start.konst -= back as i64;
        let known = self.taken.iter().find(|(l, s, t)| *l == path && *s == start && t.how == how).map(|(.., t)| t.name.clone());
        let name = match known {
            Some(name) => name,
            None => {
                let name = format!("__smp_a{}", self.taken.len());
                let from = of.place(t.e, list, at, t.scope, back)?;
                self.taken.push((path, start, Taken { name: name.clone(), from, how }));
                name
            }
        };
        Some(self.element(&name))
    }
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The code of `for i in 0..n { {body} }` in a function that knows `t <= 256`.
    fn code(body: &str, release: bool) -> String {
        let source = format!(
            "pub fn f(a: []u8, b: []u8, w: []u8, hs: []i16, ws: []u32, mut out: []u8, mut mid: []i16, mut wide: []u32, n: usize, step: usize, m: usize, t: u32, u: u32, r: u32, g: u32)
             req t <= 256 req r <= 256 req g <= 256 {{ for i in 0..n {{ {body} }} }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, release);
        let code = rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program");
        code[code.find("fn f(").expect("the function")..].to_string()
    }

    fn has_blocks(body: &str) -> bool {
        code(body, true).contains("while __smp_upto - __smp_at >= ")
    }

    const MIX: &str = "let p = 4 * i; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * (256 - t) + a[p + k] as u32 * t) >> 8) as u8; }";

    #[test]
    fn loops_that_get_blocks() {
        for body in [
            MIX,
            "let p = 4 * i; out[p] = 255 - out[p]; out[p + 1] = 255 - out[p + 1]; out[p + 2] = 255 - out[p + 2];",
            "for k in 0..4 { out[4 * i + k] = ((a[4 * i + k] as u32 * (256 - t) + b[4 * i + k] as u32 * t) >> 8) as u8; }",
            "for k in 0..3 { let q = 3 * i + k; out[q] = ((a[q] as u32 * (256 - t) + b[q] as u32 * t) >> 8) as u8; }",
            "out[2 * i] = ((a[2 * i] as u32 * t) >> 8) as u8; out[2 * i + 1] = ((a[2 * i + 1] as u32 * t) >> 8) as u8;",
            "let p = (i << 2) + m; for k in 1..=3 { out[p + k] = ((a[p + k] as u32 * t) >> 8) as u8; }",
            // A channel for all of them, in one list or the other.
            "let p = 4 * i; let v = a[p + 3] as u32; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * (255 - v) + a[p + k] as u32 * v + 127) / 255) as u8; }",
            "let p = 4 * i; let v = out[p + 3] as u32; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * v + 127) / 255) as u8; }",
            "let p = 4 * i; let v = out[p] as u32; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * v + 127) / 255) as u8; }",
            // Another formula for the last one, or none.
            "let p = 4 * i; for k in 0..3 { out[p + k] = 255 - a[p + k]; } out[p + 3] = a[p + 3];",
            "let p = 4 * i; for k in 0..3 { out[p + k] = a[p + k]; } out[p + 3] = 255;",
            "let p = 4 * i; out[p] = a[p]; out[p + 1] = a[p + 1]; out[p + 2] = b[p + 2]; out[p + 3] = 255;",
            "let p = 4 * i; for k in 0..3 { out[p + k] = a[p + k]; }",
            "let p = 4 * i; for k in 0..2 { let f = k as u32 * 80 + 10; out[p + k] = ((a[p + k] as u32 * f) >> 8) as u8; } out[p + 2] = ((a[p + 2] as u32 * 9) >> 8) as u8;",
            // A number for each channel.
            "let p = 4 * i; out[p] = ((a[p] as u32 * r) >> 8) as u8; out[p + 1] = ((a[p + 1] as u32 * g) >> 8) as u8;",
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * w[k] as u32 + 128) / 255) as u8; }",
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * (k as u32 + 7)) >> 4) as u8; }",
            // Pixels of another size.
            "for k in 0..4 { out[4 * i + k] = ((a[8 * i + k] as u32 + a[8 * i + k + 4] as u32 + 1) / 2) as u8; }",
            "for k in 0..4 { out[4 * i + k] = ((a[i * m + k] as u32 * t) >> 8) as u8; }",
            "let p = 4 * i; for k in 0..3 { mid[p + k] = ((a[p + k] as i32 - b[p + k] as i32) * 64 >> 3) as i16; }",
        ] {
            assert!(has_blocks(body), "{body}\n{}", code(body, true));
        }
        assert!(!code(MIX, false).contains("__smp_upto"), "a debug build");
        // This index starts again at 256. Only rounds that do not get that far are done in blocks.
        let short = code("let p = (4 * i) as u8 as usize; for k in 0..3 { out[p + k] = 255 - out[p + k]; }", true);
        let test = short.find("(0 as u8))").expect("a test of the cast");
        assert!(short[test..].contains("__smp_upto") && !short[..test].contains("__smp_upto"), "{short}");
    }

    #[test]
    fn a_number_for_each_channel() {
        // It is part of something that the loop does not change.
        let all = code("let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * (t / 2 + 4 - k as u32)) >> 8) as u8; }", true);
        assert!(all.contains("__smp_lanes([(0) as u8, (1) as u8, (2) as u8, (0) as u8])"), "{all}");
        let all = code("let p = 4 * i; out[p] = ((a[p] as u32 * (t / 2 + 4)) >> 8) as u8; out[p + 1] = ((a[p + 1] as u32 * (t / 2 + 3)) >> 8) as u8;", true);
        assert!(all.contains("__smp_lanes([(4) as u8, (3) as u8, (4) as u8, (4) as u8])"), "{all}");
    }

    #[test]
    fn one_formula_for_all_channels() {
        const ONLY: &str = "if cfg!(any(target_arch = \"x86\", target_arch = \"x86_64\")) && __smp_at < __smp_upto {";
        let all = MIX.replace("0..3", "0..4");
        assert!(code(&all, true).contains(ONLY), "{}", code(&all, true));
        for body in [MIX, &MIX.replace("4 * i", "3 * i"), &all.replace("* t)", "* w[k] as u32)").replace("256 - t", "1")] {
            assert!(has_blocks(body) && !code(body, true).contains(ONLY), "{}", code(body, true));
        }
    }

    #[test]
    fn a_step_from_the_caller() {
        let all = code(&MIX.replace("4 * i", "i * step"), true);
        assert!(all.contains("&& step == 4 {") && all.contains("&& step == 3 {"), "{all}");
        assert!(all.contains("__smp_block_mut::<u8, 64>") && all.contains("__smp_block_mut::<u8, 96>"), "{all}");
        // The fourth channel is not there in both.
        let four = code(&format!("{} out[p + 3] = 255;", MIX.replace("4 * i", "i * step")), true);
        assert!(four.contains("&& step == 4 {") && !four.contains("&& step == 3 {"), "{four}");
    }

    #[test]
    fn loops_that_stay() {
        for body in [
            // One channel, and channels that have nothing in common.
            "out[4 * i] = ((a[4 * i] as u32 * t) >> 8) as u8;",
            "let p = 4 * i; let v = out[p]; out[p] = out[p + 2]; out[p + 2] = v;",
            // LLVM copies well.
            "for k in 0..4 { out[4 * i + k] = a[4 * i + k]; }",
            "let p = 4 * i; out[p] = a[p + 2]; out[p + 1] = a[p + 1]; out[p + 2] = a[p]; out[p + 3] = a[p + 3];",
            // A round reads what another one wrote, or what it wrote itself.
            "let p = 4 * i; for k in 0..4 { out[p + 4 + k] = ((out[p + 4 + k] as u32 * t + out[p + k] as u32 * (256 - t)) >> 8) as u8; }",
            "let p = 4 * i; for k in 0..4 { out[p + k] = ((out[p + 4 + k] as u32 * t) >> 8) as u8; }",
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * out[p] as u32) >> 8) as u8; }",
            "let p = 4 * i; out[p] = 255 - out[p]; let v = out[p] as u32; for k in 1..4 { out[p + k] = ((out[p + k] as u32 * v) >> 8) as u8; }",
            "let p = 4 * i; let v = out[p + 4] as u32; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * v) >> 8) as u8; }",
            // The same element twice.
            "let p = 4 * i; out[p] = ((a[p] as u32 * t) >> 8) as u8; out[p] = ((a[p] as u32 * t) >> 7) as u8;",
            // The channels are further apart than the pixels.
            "let p = 2 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * t) >> 8) as u8; }",
            // More than 16 bits.
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * 257 + t) >> 16) as u8; }",
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * ws[k]) >> 8) as u8; }",
            "let p = 4 * i; for k in 0..3 { wide[p + k] = a[p + k] as u32 * t; }",
            // It can stop the program.
            "let p = 4 * i; for k in 0..3 { out[p + k] = a[p + k] - b[p + k]; }",
            "let p = 4 * i; for k in 0..3 { out[p + k] = 200 / a[p + k]; }",
            // A number for one channel, and a part of a number for another.
            "let p = 4 * i; out[p] = ((a[p] as u32 * (t / 2 + 4)) >> 8) as u8; out[p + 1] = ((a[p + 1] as u32 * (t / 2 + 3)) >> 8) as u8; out[p + 2] = ((a[p + 2] as u32 * 9) >> 8) as u8;",
            "let p = 4 * i; let f = t / 2; let h = t / 3; out[p] = ((a[p] as u32 * (f + 4)) >> 8) as u8; out[p + 1] = ((a[p + 1] as u32 * (h + 4)) >> 8) as u8; out[p + 2] = ((a[p + 2] as u32 * 9) >> 8) as u8;",
            // The number of the pixel is in the formula.
            "let p = 4 * i; for k in 0..3 { out[p + k] = ((a[p + k] as u32 * (p as u32 & 255)) >> 8) as u8; }",
            // Three channels for each one.
            "let p = 4 * i; let v = ((a[p] as u32 * 77 + a[p + 1] as u32 * 150 + a[p + 2] as u32 * 29) >> 8) as u8; out[p] = v; out[p + 1] = v; out[p + 2] = v;",
        ] {
            assert!(!has_blocks(body), "{body}\n{}", code(body, true));
        }
    }
}
