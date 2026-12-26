//! Writes the arithmetic of a loop over small numbers in 16 bits.
//!
//! `out[i] = ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 128) >> 8) as u8` is written with `u32`, so a vector
//! works on a quarter of its bytes at a time. Every step of it fits in 16 bits when `t` is at most 256. LLVM cannot
//! know that, so release code is written with `u16`:
//!
//! ```text
//! out[i] = ((a[i] as u16).wrapping_mul((256 - t) as u16).wrapping_add(..).wrapping_add(128) >> 8) as u8;
//! ```
//!
//! Why the result is the same. No operator in the loop can overflow (that is asked first), so each value is the
//! exact one. `low` writes a `u16` that is equal to it modulo 65536. For `+`, `-`, `*`, the bit operators and a
//! cast to 16 bits or fewer that is enough: they give the right result modulo 65536 from such sides. `>>`, `/`,
//! `%`, comparisons, `min`, `max` and `abs` need the value itself. It is there only if its bounds fit in `u16`, or
//! in `i16` after a cast (`exact`), and else the expression stays as it is.
//!
//! This is for loops that LLVM turns into vectors: straight code that goes through its lists one element after the
//! other, with no check left. Elsewhere 16 bits gain nothing, and scalar code can get slower.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{VisitMut, field_path, mentions, walk_expr_mut};
use crate::hoist::is_len_of;
use crate::num_forms::text_of;
use crate::num_ranges::{ArithOp, IntTy, Num, NumEnv, Range};

const U8: Range = Range { lo: 0, hi: 0xff };
const U16: Range = Range { lo: 0, hi: 0xffff };
const I16: Range = Range { lo: -0x8000, hi: 0x7fff };
/// `v / 255` is `(v + 1 + (v >> 8)) >> 8`, and that sum fits in 16 bits up to here.
const MOST_FOR_DIV255: i128 = 65279;
/// One vector of bytes. With fewer rounds, vectors of 32-bit numbers are as good, and with fewer than 8 better.
pub const MANY: i128 = 16;

pub struct NarrowInput<'i> {
    pub loop_var: &'i str,
    pub end: &'i Expr,
    pub body: &'i Block,
    /// What is known where the body starts.
    pub env: &'i NumEnv,
    /// The access at a place in the text is compiled without a check.
    pub unchecked: &'i dyn Fn(&(usize, usize)) -> bool,
    /// The operator at a place cannot overflow.
    pub fits: &'i dyn Fn(&(usize, usize)) -> bool,
    pub erased: &'i dyn Fn(&Expr) -> bool,
}

/// `body` with its sums and products in 16 bits, if there is one where that is right and faster.
pub fn narrow_body(input: &NarrowInput) -> Option<Block> {
    let stores = |st: &Stmt| matches!(st, Stmt::Assign { target: Expr { kind: ExprKind::Index(..), .. }, op: AssignOp::Set, .. });
    let plain = |st: &Stmt| stores(st) || matches!(st, Stmt::Let { .. }) || matches!(st, Stmt::Expr(e) if (input.erased)(e));
    if input.body.tail.is_some() || !input.body.stmts.iter().all(plain) || !input.body.stmts.iter().any(stores) {
        return None;
    }
    if !Straight::new(input).block(input.body) {
        return None;
    }
    let (body, n) = narrowed(input);
    n.found.then_some(body)
}

/// Nothing in the loop can stop the program, whatever the order in which it goes through its lists.
pub fn never_traps(input: &NarrowInput) -> bool {
    Straight { any_order: true, ..Straight::new(input) }.block(input.body)
}

/// `e` cannot stop the program where the body starts.
pub fn is_free(input: &NarrowInput, e: &Expr) -> bool {
    Straight { any_order: true, ..Straight::new(input) }.expr(e)
}

/// `body` with 16 bits where that is faster, unless some of its work needs more.
pub fn small_body(input: &NarrowInput) -> Option<Block> {
    if !Straight::new(input).block(input.body) {
        return None;
    }
    let (body, n) = narrowed(input);
    (!n.stays_wide).then_some(body)
}

fn narrowed(input: &NarrowInput) -> (Block, Narrower) {
    let mut n = Narrower {
        env: input.env.clone(),
        names: Vec::new(),
        narrow: vec![true; input.body.stmts.len()],
        found: false,
        stays_wide: false,
        failed: HashSet::new(),
    };
    // A `let` in 16 bits is right only if everything that reads it wants 16 bits. Each round finds more that do not.
    loop {
        let before = n.narrow.clone();
        let body = n.body(input);
        if n.narrow == before {
            return (body, n);
        }
    }
}

fn number(env: &NumEnv, e: &Expr) -> Option<(Option<IntTy>, Range)> {
    match env.num(e) {
        Num::Int { ty, range } => Some((ty, range)),
        _ => None,
    }
}

/// More than 16 bits on every target.
fn is_wide(env: &NumEnv, e: &Expr) -> bool {
    matches!(number(env, e), Some((Some(t), _)) if t.sure_bits() > 16)
}

fn is_small(env: &NumEnv, e: &Expr) -> bool {
    matches!(number(env, e), Some((Some(t), _)) if t.sure_bits() <= 16)
}

/// The value of a number that is always the same.
fn known(env: &NumEnv, e: &Expr) -> Option<i128> {
    number(env, e).filter(|(_, r)| r.lo == r.hi).map(|(_, r)| r.lo)
}

/// `lo` is never above `hi`.
fn in_order(env: &NumEnv, lo: &Expr, hi: &Expr) -> bool {
    matches!((number(env, lo), number(env, hi)), (Some((_, lo)), Some((_, hi))) if lo.hi <= hi.lo)
}

fn is_compare(op: BinOp) -> bool {
    matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
}

/// The value of a branch without statements.
pub fn value_of(b: &Block) -> Option<&Expr> {
    b.tail.as_deref().filter(|_| b.stmts.is_empty())
}

/// Finds out whether LLVM will make vectors of the loop: no check in it, no call, and every list read or written
/// one element after the other.
struct Straight<'i> {
    input: &'i NarrowInput<'i>,
    env: NumEnv,
    /// The names of the loop, with how far each one moves in a round. `None`: not always the same way.
    names: Vec<(&'i str, Option<i128>)>,
    /// The lists that are written, and at which index.
    written: HashMap<String, Vec<Option<String>>>,
    /// Lists may be read and written in any order, and in small loops.
    any_order: bool,
}

impl<'i> Straight<'i> {
    fn new(input: &'i NarrowInput<'i>) -> Self {
        let mut written: HashMap<String, Vec<Option<String>>> = HashMap::new();
        for st in &input.body.stmts {
            if let Stmt::Assign { target: Expr { kind: ExprKind::Index(list, at), .. }, .. } = st {
                written.entry(field_path(list).unwrap_or_default()).or_default().push(text_of(at));
            }
        }
        Straight { input, env: input.env.clone(), names: vec![(input.loop_var, Some(1))], written, any_order: false }
    }

    fn block(&mut self, b: &'i Block) -> bool {
        b.stmts.iter().all(|st| match st {
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } | Stmt::Expr(_) => true,
            Stmt::Let { is_mut, name, ty, value, .. } => {
                let ok = !is_mut && number(&self.env, value).is_some() && self.expr(value);
                let step = self.step(value);
                self.env.bind_let(name, *is_mut, ty.as_ref(), value);
                self.names.push((name, step));
                ok
            }
            Stmt::Assign { target, value, .. } => self.expr(target) && self.expr(value),
            Stmt::ForRange { var, start, end, inclusive, body, .. } if self.any_order => {
                let (scope, names) = (self.env.mark(), self.names.len());
                self.env.bind_for(var, start, end, *inclusive);
                self.names.push((var, None));
                let ok = self.block(body);
                self.env.leave(scope);
                self.names.truncate(names);
                ok
            }
            _ => false,
        })
    }

    /// How much `e` grows with each round, if that is a number known now.
    fn step(&self, e: &Expr) -> Option<i128> {
        if !self.names.iter().any(|(n, _)| mentions(e, n)) {
            return Some(0);
        }
        match &e.kind {
            ExprKind::Ident(n) => self.names.iter().rev().find(|(m, _)| m == n)?.1,
            ExprKind::Cast(x, _) => self.step(x),
            ExprKind::Binary(BinOp::Add, l, r) => self.step(l)?.checked_add(self.step(r)?),
            ExprKind::Binary(BinOp::Sub, l, r) => self.step(l)?.checked_sub(self.step(r)?),
            ExprKind::Binary(BinOp::Mul, l, r) => match (known(&self.env, l), known(&self.env, r)) {
                (Some(k), _) => self.step(r)?.checked_mul(k),
                (_, Some(k)) => self.step(l)?.checked_mul(k),
                _ => None,
            },
            _ => None,
        }
    }

    /// `e` has no check, no call, and nothing that is not a whole number or a condition.
    fn expr(&mut self, e: &Expr) -> bool {
        let fits = (self.input.fits)(&(e.span.start, e.span.end));
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::Ident(_) => true,
            ExprKind::Field(..) => field_path(e).is_some(),
            ExprKind::Cast(x, _) | ExprKind::Unary(UnOp::Not, x) => self.expr(x),
            ExprKind::Unary(UnOp::Neg, x) => (fits || self.env.neg_always_fits(x)) && self.expr(x),
            ExprKind::Binary(op, l, r) => {
                let free = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul => {
                        fits || ArithOp::of_bin(*op).is_some_and(|op| self.env.always_fits(op, l, r))
                    }
                    BinOp::Div | BinOp::Mod => known(&self.env, r).is_some_and(|n| n > 0),
                    BinOp::Shl | BinOp::Shr => match (number(&self.env, l), number(&self.env, r)) {
                        (Some((Some(t), _)), Some((_, k))) => k.within(Range { lo: 0, hi: i128::from(t.sure_bits()) - 1 }),
                        _ => false,
                    },
                    _ => true,
                };
                free && self.expr(l) && self.expr(r)
            }
            ExprKind::Index(list, at) => self.access(e, list, at) && self.expr(at),
            ExprKind::Call { callee, args } => {
                self.env.int_limit_of(callee).is_some() && args.iter().all(|a| self.expr(&a.expr))
            }
            ExprKind::MethodCall { receiver, method, args } => {
                let free = match method.as_str() {
                    // It stops the program when its limits are the wrong way around.
                    "clamp" => matches!(&args[..], [lo, hi] if in_order(&self.env, &lo.expr, &hi.expr)),
                    "min" | "max" | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" => true,
                    "abs" => fits || self.abs_fits(receiver),
                    _ => false,
                };
                free && number(&self.env, receiver).is_some() && self.expr(receiver) && args.iter().all(|a| self.expr(&a.expr))
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.expr(cond) && self.branch(cond, true, then_blk) && self.branch(cond, false, else_blk)
            }
            _ => false,
        }
    }

    fn branch(&mut self, cond: &Expr, holds: bool, b: &Block) -> bool {
        let Some(v) = value_of(b) else { return false };
        let scope = self.env.mark();
        self.env.assume(cond, holds, b);
        let ok = self.expr(v);
        self.env.leave(scope);
        ok
    }

    fn abs_fits(&self, x: &Expr) -> bool {
        matches!(number(&self.env, x), Some((Some(t), r)) if r.lo > t.limits().lo)
    }

    fn access(&self, e: &Expr, list: &Expr, at: &Expr) -> bool {
        let Some(list) = field_path(list) else { return false };
        // LLVM sees that `xs[i]` with `i` below `xs.len` needs no check.
        let is_loop_var = matches!(&at.kind, ExprKind::Ident(n) if n == self.input.loop_var)
            && self.names.iter().filter(|(n, _)| *n == self.input.loop_var).count() == 1;
        if !(is_loop_var && is_len_of(self.input.end, &list)) && !(self.input.unchecked)(&(e.span.start, e.span.end)) {
            return false;
        }
        if self.any_order {
            return true;
        }
        // What was written in an earlier round and is read now makes the rounds depend on each other.
        if self.written.get(&list).is_some_and(|all| !all.contains(&text_of(at)) || text_of(at).is_none()) {
            return false;
        }
        match self.step(at) {
            Some(0) => !self.written.contains_key(&list),
            Some(1 | -1) => is_small(&self.env, e),
            _ => false,
        }
    }
}

/// What makes 16 bits worth it.
#[derive(Clone, Copy, Default)]
struct Work {
    /// `+`, `-` and `*`.
    steps: usize,
    /// A number of more than 16 bits comes from outside the loop. LLVM narrows a sum of small elements and
    /// constants by itself, but not with such a number in it.
    wide: bool,
}

impl Work {
    fn with(self, o: Work) -> Work {
        Work { steps: self.steps + o.steps, wide: self.wide || o.wide }
    }

    /// One step on two elements is something that LLVM knows, like `(a - b).abs()`, and may have an instruction for.
    fn pays(self) -> bool {
        self.steps > 1 || self.steps == 1 && self.wide
    }
}

struct Narrower {
    env: NumEnv,
    /// The names of the loop: which statement binds it (`None` for the loop variable), and the work in it.
    names: Vec<(String, Option<usize>, Work)>,
    /// By statement: a `let` that is a `u16` now.
    narrow: Vec<bool>,
    found: bool,
    /// Something that is worth 16 bits does not fit in them.
    stays_wide: bool,
    /// Casts that cannot be narrowed, so that none is tried once more for each cast around it.
    failed: HashSet<(usize, usize)>,
}

impl Narrower {
    fn body(&mut self, input: &NarrowInput) -> Block {
        let scope = self.env.mark();
        self.names = vec![(input.loop_var.to_string(), None, Work::default())];
        (self.found, self.stays_wide) = (false, false);
        self.failed.clear();
        let mut body = input.body.clone();
        for (k, st) in body.stmts.iter_mut().enumerate() {
            match st {
                Stmt::Let { is_ghost: false, name, ty, value, .. } => {
                    let (old_ty, old) = (ty.clone(), value.clone());
                    self.narrow[k] &= is_wide(&self.env, &old);
                    match self.low(&old).filter(|_| self.narrow[k]) {
                        Some(v) => (*ty, *value) = (Some(named("u16")), v),
                        None => {
                            self.narrow[k] = false;
                            self.expr(value);
                        }
                    }
                    let work = self.work(&old);
                    self.env.bind_let(name, false, old_ty.as_ref(), &old);
                    self.names.push((name.clone(), Some(k), work));
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                _ => {}
            }
        }
        self.env.leave(scope);
        body
    }

    /// The `let` that binds `n`, if the loop does.
    fn bound(&self, n: &str) -> Option<&(String, Option<usize>, Work)> {
        self.names.iter().rev().find(|(m, ..)| m == n)
    }

    /// The same in every round.
    fn is_fixed(&self, e: &Expr) -> bool {
        !self.names.iter().any(|(n, ..)| mentions(e, n))
    }

    /// Something in `e` tells its type. Nothing does in `!7 / 3`: under a cast, Rust would take it for an `i32`.
    fn typed(&self, e: &Expr) -> bool {
        matches!(number(&self.env, e), Some((Some(_), _)))
            || match &e.kind {
                ExprKind::Ident(_) | ExprKind::Field(..) => true,
                ExprKind::Unary(_, x) | ExprKind::Binary(BinOp::Shl | BinOp::Shr, x, _) => self.typed(x),
                ExprKind::Binary(_, l, r) => self.typed(l) || self.typed(r),
                _ => false,
            }
    }

    fn work(&self, e: &Expr) -> Work {
        if known(&self.env, e).is_some() {
            return Work::default();
        }
        if self.is_fixed(e) {
            return Work { steps: 0, wide: is_wide(&self.env, e) };
        }
        let steps = |n: usize| Work { steps: n, wide: false };
        match &e.kind {
            ExprKind::Ident(n) => self.bound(n).map_or(Work::default(), |(_, _, w)| *w),
            ExprKind::Cast(x, _) | ExprKind::Unary(_, x) => self.work(x),
            ExprKind::Binary(op, l, r) => {
                steps(usize::from(ArithOp::of_bin(*op).is_some())).with(self.work(l)).with(self.work(r))
            }
            ExprKind::MethodCall { receiver, method, args } => args.iter().fold(
                steps(usize::from(method.starts_with("wrapping_"))).with(self.work(receiver)),
                |w, a| w.with(self.work(&a.expr)),
            ),
            ExprKind::Call { args, .. } => args.iter().fold(Work::default(), |w, a| w.with(self.work(&a.expr))),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let of = |b: &Block| value_of(b).map_or(Work::default(), |v| self.work(v));
                self.work(cond).with(of(then_blk)).with(of(else_blk))
            }
            _ => Work::default(),
        }
    }

    /// A `u16` that is equal to `e` modulo 65536.
    fn low(&mut self, e: &Expr) -> Option<Expr> {
        let (_, range) = number(&self.env, e)?;
        let at = |kind| Expr { kind, span: e.span };
        if range.lo == range.hi {
            return Some(at(constant(range.lo.rem_euclid(0x10000), "u16", e)));
        }
        if self.is_fixed(e) {
            if !self.typed(e) {
                return None;
            }
            // With a byte known to be one, ARM has a product that widens it.
            let x = if range.within(U8) { cast(e.clone(), "u8") } else { e.clone() };
            return Some(cast(x, "u16"));
        }
        if is_small(&self.env, e) {
            let mut x = e.clone();
            self.expr(&mut x);
            return Some(cast(x, "u16"));
        }
        let method = |on: Expr, name: &str, args: Vec<Expr>| {
            let args = args.into_iter().map(|expr| CallArg { mode: ParamMode::Read, expr }).collect();
            at(ExprKind::MethodCall { receiver: Box::new(on), method: name.to_string(), args })
        };
        let binary = |op, l, r| at(ExprKind::Binary(op, Box::new(l), Box::new(r)));
        match &e.kind {
            ExprKind::Ident(n) => {
                let k = self.bound(n)?.1?;
                self.narrow[k].then(|| e.clone())
            }
            ExprKind::Cast(x, _) if number(&self.env, x).is_some() => self.low(x),
            ExprKind::Cast(x, _) => Some(cast(self.condition(x)?, "u16")),
            ExprKind::Unary(UnOp::Neg, x) => Some(method(at(constant(0, "u16", e)), "wrapping_sub", vec![self.low(x)?])),
            ExprKind::Binary(op, l, r) => match op {
                BinOp::Add => Some(method(self.low(l)?, "wrapping_add", vec![self.low(r)?])),
                BinOp::Sub => Some(method(self.low(l)?, "wrapping_sub", vec![self.low(r)?])),
                BinOp::Mul => {
                    // Of `x * a * b` with two weights, `a * b` is one weight, and may be a byte.
                    if let ExprKind::Binary(BinOp::Mul, x, a) = &l.kind
                        && self.is_fixed(a)
                        && self.is_fixed(r)
                    {
                        let both = binary(BinOp::Mul, (**a).clone(), (**r).clone());
                        if matches!(number(&self.env, &both), Some((_, all)) if all.within(U8)) {
                            let both = method(self.low(a)?, "wrapping_mul", vec![self.low(r)?]);
                            return Some(method(self.low(x)?, "wrapping_mul", vec![cast(cast(both, "u8"), "u16")]));
                        }
                    }
                    Some(method(self.low(l)?, "wrapping_mul", vec![self.low(r)?]))
                }
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => Some(binary(*op, self.low(l)?, self.low(r)?)),
                // A shift by a number that is not the same for a whole vector is slow or missing.
                BinOp::Shl | BinOp::Shr if is_wide(&self.env, e) => {
                    let (_, k) = number(&self.env, r).filter(|_| self.is_fixed(r))?;
                    if !k.within(Range { lo: 0, hi: 15 }) {
                        return None;
                    }
                    let left = if *op == BinOp::Shl { self.low(l)? } else { self.exact(l)? };
                    Some(as_u16(binary(*op, left, (**r).clone())))
                }
                BinOp::Div | BinOp::Mod => {
                    let n = known(&self.env, r)?;
                    let (_, all) = number(&self.env, l)?;
                    let ty = holds([all, Range { lo: n, hi: n }])?;
                    let left = self.exact(l)?;
                    if let (BinOp::Div, Some((name, more))) = (op, division(ty, n, all.hi)) {
                        let more = more.map(|(n, ty)| at(constant(n, ty, r)));
                        let args = [left].into_iter().chain(more).map(|expr| CallArg { mode: ParamMode::Read, expr }).collect();
                        return Some(at(ExprKind::Call { callee: Box::new(at(ExprKind::Ident(name.to_string()))), args }));
                    }
                    Some(as_u16(binary(*op, left, at(constant(n, ty, r)))))
                }
                _ => None,
            },
            ExprKind::MethodCall { receiver: x, method: m, args } => match (m.as_str(), &args[..]) {
                ("wrapping_add" | "wrapping_sub" | "wrapping_mul", [y]) if is_wide(&self.env, e) => {
                    Some(method(self.low(x)?, m, vec![self.low(&y.expr)?]))
                }
                ("wrapping_neg", []) if is_wide(&self.env, e) => Some(method(self.low(x)?, m, Vec::new())),
                ("abs", []) => {
                    let (_, r) = number(&self.env, x)?;
                    let fits = r.within(Range { lo: I16.lo + 1, hi: I16.hi });
                    let x = self.low(x).filter(|_| fits)?;
                    Some(as_u16(method(cast(x, "i16"), "wrapping_abs", Vec::new())))
                }
                (what @ ("min" | "max" | "clamp"), args) => {
                    let all = std::iter::once(&**x).chain(args.iter().map(|a| &a.expr));
                    self.limited(what, all.collect(), &method)
                }
                _ => None,
            },
            ExprKind::Call { callee, args } => {
                let what = self.env.int_limit_of(callee)?.to_string();
                self.limited(&what, args.iter().map(|a| &a.expr).collect(), &method)
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let c = self.condition(cond)?;
                let then_blk = self.branch(cond, true, then_blk)?;
                let else_blk = self.branch(cond, false, else_blk)?;
                Some(at(ExprKind::IfExpr { cond: Box::new(c), then_blk, else_blk }))
            }
            _ => None,
        }
    }

    /// The value of one branch. A list that is only read in one of them would be read element by element.
    fn branch(&mut self, cond: &Expr, holds: bool, b: &Block) -> Option<Block> {
        let v = value_of(b).filter(|v| !self.reads_elements(v))?;
        let scope = self.env.mark();
        self.env.assume(cond, holds, b);
        let v = self.low(v);
        self.env.leave(scope);
        Some(Block { stmts: Vec::new(), tail: Some(Box::new(v?)), span: b.span })
    }

    fn reads_elements(&self, e: &Expr) -> bool {
        struct V<'n>(&'n Narrower, bool);
        impl crate::ast_walk::Visit for V<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                self.1 |= matches!(e.kind, ExprKind::Index(..)) && !self.0.is_fixed(e);
                !self.1
            }
        }
        let mut v = V(self, false);
        crate::ast_walk::walk_expr(&mut v, e);
        v.1
    }

    /// The value itself, as a `u16` or an `i16`.
    fn exact(&mut self, e: &Expr) -> Option<Expr> {
        Some(self.same_type([e])?.remove(0))
    }

    /// The values themselves, all as `u16` or all as `i16`.
    fn same_type<'e>(&mut self, all: impl IntoIterator<Item = &'e Expr>) -> Option<Vec<Expr>> {
        let all: Vec<&Expr> = all.into_iter().collect();
        let ranges = all.iter().map(|e| Some(number(&self.env, e)?.1)).collect::<Option<Vec<_>>>()?;
        let ty = holds(ranges)?;
        all.into_iter().map(|e| Some(if ty == "u16" { self.low(e)? } else { cast(self.low(e)?, ty) })).collect()
    }

    /// `x.min(y)`, `x.max(y)`, or `x.clamp(lo, hi)` where `lo` is never above `hi`.
    fn limited(&mut self, what: &str, args: Vec<&Expr>, method: &dyn Fn(Expr, &str, Vec<Expr>) -> Expr) -> Option<Expr> {
        if matches!((what, &args[..]), ("clamp", [_, lo, hi]) if !in_order(&self.env, lo, hi)) {
            return None;
        }
        let mut args = self.same_type(args)?.into_iter();
        let (x, y, z) = (args.next()?, args.next()?, args.next());
        Some(as_u16(match (what, z) {
            ("clamp", Some(hi)) => method(method(x, "max", vec![y]), "min", vec![hi]),
            ("min" | "max", None) => method(x, what, vec![y]),
            _ => return None,
        }))
    }

    /// A condition whose numbers are all compared in 16 bits or fewer.
    fn condition(&mut self, e: &Expr) -> Option<Expr> {
        let at = |kind| Some(Expr { kind, span: e.span });
        match &e.kind {
            _ if self.is_fixed(e) => Some(e.clone()),
            ExprKind::Unary(UnOp::Not, x) => at(ExprKind::Unary(UnOp::Not, Box::new(self.condition(x)?))),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                at(ExprKind::Binary(*op, Box::new(self.condition(l)?), Box::new(self.condition(r)?)))
            }
            ExprKind::Binary(op, l, r) if is_compare(*op) => {
                if !is_wide(&self.env, l) && !is_wide(&self.env, r) {
                    let mut same = e.clone();
                    self.expr(&mut same);
                    return Some(same);
                }
                let mut sides = self.same_type([&**l, &**r])?;
                let r = sides.pop()?;
                at(ExprKind::Binary(*op, Box::new(sides.pop()?), Box::new(r)))
            }
            _ => None,
        }
    }
}

/// Goes through what stays as wide as it is, and narrows what it can inside of it.
impl VisitMut for Narrower {
    fn expr(&mut self, e: &mut Expr) {
        let key = (e.span.start, e.span.end);
        let narrowed = match &e.kind {
            ExprKind::Ident(n) => {
                if let Some(k) = self.bound(n).and_then(|b| b.1) {
                    self.narrow[k] = false;
                }
                None
            }
            _ if self.failed.contains(&key) || self.is_fixed(e) => None,
            ExprKind::Cast(x, t) if is_small(&self.env, e) && is_wide(&self.env, x) && self.work(x).pays() => {
                let x = self.low(x);
                self.stays_wide |= x.is_none();
                x.map(|x| ExprKind::Cast(Box::new(x), t.clone()))
            }
            ExprKind::Binary(op, l, r) if is_compare(*op) && (is_wide(&self.env, l) || is_wide(&self.env, r)) => {
                let w = self.work(l).with(self.work(r));
                let c = if w.wide || w.pays() { self.condition(e) } else { None };
                self.stays_wide |= c.is_none() && w.pays();
                c.map(|c| c.kind)
            }
            _ => None,
        };
        if let Some(kind) = narrowed {
            self.found = true;
            e.kind = kind;
            return;
        }
        self.failed.insert(key);
        match &mut e.kind {
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let was = cond.clone();
                self.expr(cond);
                for (holds, b) in [(true, then_blk), (false, else_blk)] {
                    let scope = self.env.mark();
                    self.env.assume(&was, holds, b);
                    b.tail.iter_mut().for_each(|v| self.expr(v));
                    self.env.leave(scope);
                }
            }
            _ => walk_expr_mut(self, e),
        }
    }
}

fn named(ty: &str) -> TypeExpr {
    TypeExpr::Named(ty.to_string(), Vec::new())
}

fn cast(e: Expr, ty: &str) -> Expr {
    let span = e.span;
    Expr { kind: ExprKind::Cast(Box::new(e), named(ty)), span }
}

/// A `u16` from a `u16` or an `i16`.
fn as_u16(e: Expr) -> Expr {
    cast(e, "u16")
}

fn constant(n: i128, ty: &str, at: &Expr) -> ExprKind {
    ExprKind::Cast(Box::new(Expr { kind: ExprKind::Int(n), span: at.span }), named(ty))
}

/// The runtime's function for `/ n` of a `ty` up to `most`, and what it takes after the number. LLVM makes no vectors
/// of `/` for WebAssembly, which has no such instruction, unless it is a shift.
fn division(ty: &'static str, n: i128, most: i128) -> Option<(&'static str, Option<(i128, &'static str)>)> {
    match (ty, n.count_ones() == 1) {
        _ if n == 1 => None,
        ("i16", true) => Some(("__smp_div_2k", Some((i128::from(n.trailing_zeros()), "u32")))),
        ("i16", false) => Some(("__smp_div_signed", Some((n, ty)))),
        (_, true) => None,
        (_, false) if n == 255 && most <= MOST_FOR_DIV255 => Some(("__smp_div255", None)),
        (_, false) => Some(("__smp_div", Some((n, ty)))),
    }
}

/// The 16-bit type that has every value of all ranges.
fn holds(ranges: impl IntoIterator<Item = Range>) -> Option<&'static str> {
    let all = ranges.into_iter().reduce(Range::join)?;
    if all.within(U16) { Some("u16") } else { all.within(I16).then_some("i16") }
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The code of `for i in {rounds} {{ {body} }}` in a function that knows `s <= 256` and `t <= 256`.
    fn code(rounds: &str, body: &str, release: bool) -> String {
        let source = format!(
            "pub fn f(a: []u8, b: []u8, k: []u8, hs: []i16, ws: []u32, mut out: []u8, mut mid: []i16, mut wide: []u32, n: usize, s: u32, t: u32, u: u32, c: i32, dark: bool)
             req s <= 256 req t <= 256 req c >= -64 req c <= 64 {{ for i in {rounds} {{ {body} }} }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, release);
        let code = rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program");
        code[code.find("fn f(").expect("the function")..].to_string()
    }

    fn is_narrow(rounds: &str, body: &str) -> bool {
        code(rounds, body, true).contains(" as u16)")
    }

    const BLEND: &str = "out[i] = ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 128) >> 8) as u8;";

    #[test]
    fn loops_that_get_16_bits() {
        for body in [
            BLEND,
            "out[i] = ((b[i] as u32 * t + (256 - t) * a[i] as u32) / 256) as u8;",
            "out[i] = ((a[i] as u32 * (256 - s) + 200 * s + 128) >> 8) as u8;",
            "let w = k[i] as u32; let v = a[i] as u32 * (255 - w) + b[i] as u32 * w + 128; out[i] = ((v + v / 256) / 256) as u8;",
            "let w = k[i] as u32; out[i] = ((a[i] as u32 * (255 - w) + b[i] as u32 * w + 127) / 255) as u8;",
            "out[i] = ((a[i] as u32 * (100 - u) + b[i] as u32 * u + 50) / 100) as u8;",
            // Numbers below zero.
            "let v = (a[i] as i32 - 128) * c / 64 + 128; out[i] = v.clamp(0, 255) as u8;",
            "let v = (a[i] as i32 - 128) * c / 64 + 128; out[i] = (if v < 0 { 0 } else if v > 255 { 255 } else { v }) as u8;",
            "let v = 2 * a[i] as i32 - b[i] as i32; out[i] = clamp_i32(v, 0, 255) as u8;",
            "mid[i] = (a[i] as i32 * 3 - (hs[i] as i32 & 1023) * 4) as i16;",
            // Limits.
            "out[i] = min_u32((a[i] as u32 * t) >> 6, 255) as u8;",
            "out[i] = (a[i] as u32 + s).min(255) as u8;",
            "let d = (a[i] as i32 - b[i] as i32).abs(); out[i] = if d > t as i32 { 255 } else { 0 };",
            // The weight is unknown: the tests before the loop find out.
            "out[i] = ((a[i] as u32 * (256 - u) + b[i] as u32 * u + 128) >> 8) as u8;",
            "out[i] = ((a[i] as u32 * (8 - (t & 7)) * (8 - (s & 7)) + 32) >> 6) as u8;",
            // Two rows, and the other way around.
            "out[i] = ((a[i] as u32 * t + a[i + n] as u32 * (256 - t)) >> 8) as u8;",
            "out[n - 1 - i] = ((a[i] as u32 * t + b[i] as u32 * (256 - t)) >> 8) as u8;",
            // Only the last digits count.
            "out[i] = (a[i] as u32 * s * t + b[i] as u32) as u8;",
            "out[i] = (a[i] as u32).wrapping_mul(u).wrapping_add(7) as u8;",
        ] {
            assert!(is_narrow("0..n", body), "{body}\n{}", code("0..n", body, true));
        }
        assert!(is_narrow("0..out.len", BLEND));
        assert!(is_narrow("0..65", BLEND));
        // The length of a short loop is only known when it runs.
        assert!(code("0..n", BLEND, true).contains("if SMP_SHORT_TOO || (__smp_end) / 16 > (0) / 16 {"));
        assert!(!code("0..65", BLEND, true).contains(" / 16 "));
    }

    #[test]
    fn divisions_without_a_division() {
        for (body, name) in [
            ("out[i] = ((a[i] as u32 * 100 + b[i] as u32) / 9) as u8;", "__smp_div("),
            ("out[i] = ((a[i] as u32 * 254 + b[i] as u32) / 255) as u8;", "__smp_div255("),
            ("out[i] = ((a[i] as u32 * 256 + b[i] as u32) / 255) as u8;", "__smp_div("),
            ("out[i] = ((a[i] as i32 * 100 - b[i] as i32) / 64) as u8;", "__smp_div_2k("),
            ("out[i] = ((a[i] as i32 * 100 - b[i] as i32) / 9) as u8;", "__smp_div_signed("),
        ] {
            assert!(code("0..n", body, true).contains(name), "{body}\n{}", code("0..n", body, true));
        }
        assert!(!code("0..n", "out[i] = ((a[i] as u32 * 100 + b[i] as u32) / 64) as u8;", true).contains("__smp_div"));
    }

    #[test]
    fn loops_that_keep_32_bits() {
        for body in [
            // A value in the middle does not fit in 16 bits, by one or by a lot.
            "out[i] = ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 256) >> 8) as u8;",
            "out[i] = ((a[i] as u32 * s + b[i] as u32 * t) >> 9) as u8;",
            "out[i] = ((a[i] as u32 * 300 + s) >> 9) as u8;",
            "out[i] = min_u32(ws[0] + a[i] as u32 * 3 + 1, 255) as u8;",
            // Below zero, and above what `i16` holds.
            "out[i] = ((a[i] as i32 * 257 - 32768 * (b[i] as i32 & 1)) >> 8) as u8;",
            // The elements are as wide.
            "wide[i] = (a[i] as u32 * t) >> 3;",
            "out[i] = ((ws[i] & 255) * t >> 8) as u8;",
            // Another tree needs all bits of `v`.
            "let v = a[i] as u32 * t; out[i] = (v >> 8) as u8; mid[i] = (v * 3 >> 9) as i16;",
            "let v = a[i] as u32 * t; out[i] = (if v * 2 > 70000 { 255 } else { v >> 8 }) as u8;",
            // Not one element after the other.
            "out[4 * i] = ((a[4 * i] as u32 * t) >> 8) as u8;",
            "out[i] = ((a[b[i] as usize] as u32 * t) >> 8) as u8;",
            "out[i + 1] = ((out[i] as u32 * t + a[i] as u32) >> 8) as u8;",
            // Each branch reads for itself.
            "out[i] = (if dark { (a[i] as u32 * t) >> 8 } else { (b[i] as u32 * s) >> 8 }) as u8;",
            // LLVM does these well.
            "out[i] = (a[i] as i32 - b[i] as i32).abs() as u8;",
            "out[i] = ((a[i] as u32 + 7) >> 1) as u8;",
            // Nothing in the weight tells its type.
            "out[i] = ((a[i] as u32 * (2 & 4294967043) + 1) >> 1) as u8;",
            "out[i] = (a[i] as u32 * (!7 / 3 & 65535) + 1) as u8;",
            // A shift or a divisor for each element.
            "out[i] = ((a[i] as u32 * t) >> (b[i] as u32 & 7)) as u8;",
            "out[i] = ((a[i] as u32 * t) / (b[i] as u32 + 1)) as u8;",
        ] {
            assert!(!is_narrow("0..n", body), "{body}\n{}", code("0..n", body, true));
        }
        assert!(!is_narrow("0..64", BLEND), "a short loop");
        assert!(!is_narrow("0..=n", BLEND), "a range that includes its end");
        assert!(!code("0..n", BLEND, false).contains(" as u16)"), "a debug build");
    }
}
