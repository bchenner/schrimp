//! Cuts a `for` loop where its questions about the edge get another answer, in `--release`.
//!
//! ```text
//! for x in 0..w { let l = if x > 0 { x - 1 } else { 0 }; let r = (x + 1).min(w - 1); out[x] = a[l] + a[r]; }
//! ```
//!
//! cannot become vectors: the place that a round reads is a choice. But for every `x` from 1 to `w - 2` it is
//! `x - 1` and `x + 1`, so this pass makes three loops of it. The first and the last are the loop as it was, for
//! the few rounds at the edges. The one in the middle has the answers written into it, and is plain:
//!
//! ```text
//! let __start_x = 0; let __end_x = w;
//! let __low_x = __start_x.max(1);                 // from here on `x > 0`
//! let __high_x = __end_x.min(w.saturating_sub(1)); // below it `x + 1 <= w - 1`
//! let __cut_x = there are some rounds in between;
//! let __in_x = if __cut_x { __low_x } else { __end_x }; let __out_x = if __cut_x { __high_x } else { __end_x };
//! for x in __start_x..__in_x { as it was }
//! for x in __in_x..__out_x { let l = x - 1; let r = x + 1; out[x] = a[l] + a[r]; }
//! for x in __out_x..__end_x { as it was }
//! ```
//!
//! With `x > 0` and `x + 1 < w` alone, the loops at the edges have a round or two. Then they have no tests before them,
//! and a fourth loop does all the rounds where there is no middle.
//!
//! Every round runs once, in the old order, so a sum of floats keeps its bits. What makes it safe is that the
//! limits are never too wide: they saturate, and where `w - 1` or `x + 1` would leave its type, and so stop the
//! program, the middle is empty and the round runs in a loop that still computes it. In the middle neither the
//! question nor the arithmetic in it is left, so there is nothing that could stop.
//!
//! A loop over rows is cut in the same way if the loop inside it asks about the row, as in `if y > 0 { s += a[i - w]; }`.
//! Then the loop inside is cut only in the middle rows.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{NameEffects, ParamUse, Visit, VisitMut, field_path, mentions, name_effects, walk_block, walk_expr, walk_expr_mut};
use crate::counted_loops::{Maker, is_fixed};
use crate::hoist::Exits;
use crate::num_ranges::IntTy;
use crate::span::Span;
use crate::typeck::Ty;
use crate::typed::Facts;

/// A larger body is not worth a second and a third copy.
const MAX_SIZE: usize = 400;
/// The same for a loop with loops inside.
const MAX_ROW_SIZE: usize = 250;
/// The middle has to have this many rounds. With fewer the whole loop runs as it was.
const MIN_ROUNDS: i128 = 8;
/// So many rounds at an edge need no tests before their loop.
const FEW: i128 = 4;

/// Runs after `count_while_loops`.
pub fn cut_at_edges(prog: &mut Program, facts: &mut Facts) {
    let uses: HashMap<String, Vec<ParamUse>> = prog
        .items
        .iter()
        .filter_map(|i| if let Item::Fn(f) = i { Some((f.sig.name.clone(), f.sig.params.iter().map(ParamUse::of).collect())) } else { None })
        .collect();
    for item in &mut prog.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.is_gpu {
            Pass { of: &f.sig.name, facts, uses: &uses, lets: HashMap::new() }.block(&mut f.body);
        }
    }
}

struct Pass<'a> {
    of: &'a str,
    facts: &'a mut Facts,
    uses: &'a HashMap<String, Vec<ParamUse>>,
    /// What a `let` without `mut` gave a name, to see that `last` stands for `w - 1`.
    lets: HashMap<String, Expr>,
}

impl Pass<'_> {
    fn block(&mut self, b: &mut Block) {
        for st in &mut b.stmts {
            match st {
                Stmt::Let { is_mut: false, name, value, .. } => {
                    self.lets.insert(name.clone(), value.clone());
                }
                Stmt::Let { name, .. } => {
                    self.lets.remove(name);
                }
                Stmt::If { then_blk, else_blk, .. } => {
                    self.block(then_blk);
                    else_blk.iter_mut().for_each(|b| self.block(b));
                }
                Stmt::While { body, .. } => self.block(body),
                Stmt::ForRange { .. } => {
                    if let Some(new) = self.cut(st) {
                        *st = new;
                    } else if let Stmt::ForRange { body, .. } = st {
                        self.block(body);
                    }
                }
                Stmt::Expr(Expr { kind: ExprKind::Block(b), .. }) => self.block(b),
                _ => {}
            }
        }
    }

    fn cut(&mut self, st: &Stmt) -> Option<Stmt> {
        let Stmt::ForRange { lanes: None, var, start, end, inclusive: false, body, span, .. } = st else { return None };
        if literal(start).zip(literal(end)).is_some_and(|(a, b)| b - a < 2 * MIN_ROUNDS) {
            return None;
        }
        let (size, exits) = (Size::of(body), Exits::of(body));
        // A loop that may end early never becomes vectors.
        if exits.breaks || exits.returns || size.nodes > if size.loops { MAX_ROW_SIZE } else { MAX_SIZE } || !size.indexes {
            return None;
        }
        let fx = name_effects(body, &|f, i| self.uses.get(f)?.get(i).copied());
        if !fx.keeps(var) {
            return None;
        }
        let mut middle = body.clone();
        let mut edges = Edges { var, end, ends: self.names_in(end), fx: &fx, pass: self, ty: None, limits: Vec::new(), loops: 0, inside: false };
        edges.block(&mut middle);
        let (ty, limits, inside) = (edges.ty?, edges.limits, edges.inside);
        if limits.is_empty() || size.loops && !inside {
            return None;
        }
        if size.loops {
            self.block(&mut middle);
        }
        Some(self.three_loops(var, [start, end], [body, &middle], &limits, ty, size.loops, *span))
    }

    fn three_loops(&mut self, var: &str, [start, end]: [&Expr; 2], [body, middle]: [&Block; 2], limits: &[Limit], ty: &'static str, rows: bool, span: Span) -> Stmt {
        let has = |side| limits.iter().any(|l| l.side == side);
        let few = !rows && limits.iter().all(|l| self.is_close(l, start, end));
        let mut m = Numbers { m: Maker::at(body.span), of: self.of, facts: self.facts, ty };
        let named = |what: &str| format!("__{what}_{var}");
        let bind = |name: String, ty: &str, value: Expr| Stmt::Let {
            is_mut: false,
            is_ghost: false,
            name,
            name_span: span,
            ty: Some(TypeExpr::Named(ty.to_string(), Vec::new())),
            value,
            span,
        };
        let mut stmts = vec![bind(named("start"), ty, start.clone()), bind(named("end"), ty, end.clone())];
        let (mut low, mut high) = (m.name(&named("start")), m.name(&named("end")));
        for (k, l) in limits.iter().enumerate() {
            // A name for the number, because a literal alone has no type that a method could go by.
            let base = named(&format!("edge{k}"));
            let mut x = m.name(&base);
            let value = match &l.base {
                Some(e) => e.clone(),
                None => {
                    x = m.call(x, "wrapping_sub", Expr { kind: ExprKind::Int(1), span });
                    m.new(ExprKind::Int(0))
                }
            };
            stmts.push(bind(base, ty, value));
            if l.more != 0 {
                let n = m.new(ExprKind::Int(l.more.abs()));
                x = m.call(x, if l.more > 0 { "saturating_add" } else { "saturating_sub" }, n);
            }
            for n in &l.less {
                x = m.call(x, "saturating_sub", n.clone());
            }
            match l.side {
                Side::Low => low = m.call(low, "max", x),
                Side::High => high = m.call(high, "min", x),
            }
        }
        stmts.push(bind(named("low"), ty, low));
        stmts.push(bind(named("high"), ty, high));
        // The loops inside a row have the many rounds.
        let enough = m.new(ExprKind::Int(if rows { 1 } else { MIN_ROUNDS }));
        let (low, high) = (m.name(&named("low")), m.name(&named("high")));
        let far = m.call(low, "saturating_add", enough);
        stmts.push(bind(named("cut"), "bool", Expr { kind: ExprKind::Binary(BinOp::Le, Box::new(far), Box::new(high)), span }));
        if few {
            let mut rounds = |k: usize, from: &str, to: &str, body: &Block| {
                let (start, end) = (m.name(&named(from)), m.name(&named(to)));
                // Not a place in the text, so that no loop of the program has it.
                let place = Span::new(span.end + k, span.start);
                if k > 0 {
                    m.facts.short_loops.insert((place.start, place.end));
                }
                Stmt::ForRange { lanes: None, var: var.to_string(), start, end, inclusive: false, invariants: Vec::new(), body: body.clone(), span: if k > 0 { place } else { span } }
            };
            let mut cut = vec![rounds(0, "low", "high", middle)];
            if has(Side::Low) {
                cut.insert(0, rounds(1, "start", "low", body));
            }
            if has(Side::High) {
                cut.push(rounds(2, "high", "end", body));
            }
            let whole = vec![rounds(0, "start", "end", body)];
            let block = |stmts| Block { stmts, tail: None, span };
            let cond = Expr { kind: ExprKind::Ident(named("cut")), span };
            stmts.push(Stmt::If { cond, then_blk: block(cut), else_blk: Some(block(whole)), span });
            return Stmt::Expr(m.m.new(ExprKind::Block(block(stmts))));
        }
        for (name, limit) in [("in", "low"), ("out", "high")] {
            let cond = Box::new(Expr { kind: ExprKind::Ident(named("cut")), span });
            let mut of = |what: &str| Block { stmts: Vec::new(), tail: Some(Box::new(m.name(&named(what)))), span };
            let kind = ExprKind::IfExpr { cond, then_blk: of(limit), else_blk: of("end") };
            stmts.push(bind(named(name), ty, m.new(kind)));
        }
        for (from, to, rounds) in [("start", "in", body), ("in", "out", middle), ("out", "end", body)] {
            if from == "out" && !has(Side::High) {
                break;
            }
            let (start, end) = (m.name(&named(from)), m.name(&named(to)));
            stmts.push(Stmt::ForRange { lanes: None, var: var.to_string(), start, end, inclusive: false, invariants: Vec::new(), body: rounds.clone(), span });
        }
        Stmt::Expr(m.m.new(ExprKind::Block(Block { stmts, tail: None, span })))
    }

    /// The limit is a few rounds from the start or the end of the loop.
    fn is_close(&self, l: &Limit, start: &Expr, end: &Expr) -> bool {
        let value = |e: &Expr| if let ExprKind::Ident(n) = &e.kind { self.lets.get(n).unwrap_or(e).clone() } else { e.clone() };
        let to = text_of(&value(end));
        let is_end = |e: &Expr| !to.is_empty() && text_of(&value(e)) == to;
        // `w - 1` for a loop up to `w`.
        let before_end = |e: &Expr| match &e.kind {
            ExprKind::Binary(BinOp::Sub, w, k) => is_end(w) && matches!(k.kind, ExprKind::Int(..=FEW)),
            ExprKind::MethodCall { receiver: w, method, args } if method == "saturating_sub" => {
                is_end(w) && matches!(args[..], [CallArg { expr: Expr { kind: ExprKind::Int(..=FEW), .. }, .. }])
            }
            _ => false,
        };
        let Some(base) = &l.base else { return false };
        l.less.is_empty() && match l.side {
            Side::Low => literal(base).zip(literal(start)).is_some_and(|(n, from)| n + l.more - from <= FEW),
            Side::High => l.more >= -FEW && (is_end(base) || before_end(&value(base))),
        }
    }

    /// The names in a number, and in the values that these names stand for.
    fn names_in(&self, e: &Expr) -> HashSet<String> {
        struct V<'a>(&'a HashMap<String, Expr>, HashSet<String>);
        impl Visit for V<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                let Some(p) = field_path(e) else { return true };
                if self.1.insert(p.clone()) {
                    if let Some(x) = self.0.get(&p) {
                        walk_expr(self, x);
                    }
                }
                false
            }
        }
        let mut v = V(&self.lets, HashSet::new());
        walk_expr(&mut v, e);
        v.1
    }
}

/// Makes expressions of the type of the loop variable.
struct Numbers<'a> {
    m: Maker,
    of: &'a str,
    facts: &'a mut Facts,
    ty: &'static str,
}

impl Numbers<'_> {
    fn new(&mut self, kind: ExprKind) -> Expr {
        let e = self.m.new(kind);
        self.facts.set_type(self.of, e.span, Ty::Int(self.ty));
        e
    }

    fn name(&mut self, n: &str) -> Expr {
        self.new(ExprKind::Ident(n.to_string()))
    }

    fn call(&mut self, on: Expr, method: &str, x: Expr) -> Expr {
        let args = vec![CallArg { mode: ParamMode::Read, expr: x }];
        self.new(ExprKind::MethodCall { receiver: Box::new(on), method: method.to_string(), args })
    }
}

/// How large a body is, and what is in it.
#[derive(Default)]
struct Size {
    nodes: usize,
    loops: bool,
    indexes: bool,
}

impl Size {
    fn of(b: &Block) -> Size {
        let mut s = Size::default();
        walk_block(&mut s, b);
        s
    }
}

impl Visit for Size {
    fn stmt(&mut self, st: &Stmt) -> bool {
        self.nodes += 1;
        self.loops |= matches!(st, Stmt::While { .. } | Stmt::ForRange { .. });
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        self.nodes += 1;
        self.indexes |= matches!(e.kind, ExprKind::Index(..));
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    /// The middle begins at the limit.
    Low,
    /// The middle ends before the limit.
    High,
}

/// `base + more - less[0] - less[1] ..`, step by step in the type of the loop variable, where a step that leaves
/// the type stops at its end. Without a base it begins at the largest number.
struct Limit {
    side: Side,
    base: Option<Expr>,
    more: i128,
    less: Vec<Expr>,
}

/// `x + more + names` for the variable `x` of the loop. With a `more` below 0 there are no names.
struct Moved {
    more: i128,
    names: Vec<Expr>,
}

/// `base + more - less`, the same in every round. If `more` is above 0, there is no `less`.
struct Fixed {
    base: Expr,
    more: i128,
    less: Vec<Expr>,
}

/// Puts the answers for the middle into a copy of the body, and collects what they need.
struct Edges<'a, 'b> {
    var: &'a str,
    end: &'a Expr,
    /// The names in the end of the loop.
    ends: HashSet<String>,
    fx: &'a NameEffects,
    pass: &'a Pass<'b>,
    /// The type of `x`, once a question about it was answered.
    ty: Option<&'static str>,
    limits: Vec<Limit>,
    /// In how many loops of the body this is, and whether one of them asked something.
    loops: usize,
    inside: bool,
}

impl VisitMut for Edges<'_, '_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr_mut(self, e);
        if let Some(new) = self.answer(e) {
            *e = new;
        } else if let Some(new) = shorter(e) {
            // In `if x > 0 { a[x] } else { 2 }` the other answer says what the `2` is.
            let (span, ty) = (e.span, self.pass.facts.type_of(self.pass.of, e.span));
            let of = |n: &str| TypeExpr::Named(n.to_string(), Vec::new());
            *e = match ty {
                _ if self.tells_its_type(&new) => new,
                Ty::Int(n) | Ty::Float(n) if literal(&new).is_some() => Expr { span, kind: ExprKind::Cast(Box::new(new), of(n)) },
                Ty::Int(n) | Ty::Float(n) => {
                    let name = "__answer".to_string();
                    let answer = Stmt::Let { is_mut: false, is_ghost: false, name: name.clone(), name_span: span, ty: Some(of(n)), value: new, span };
                    Expr { span, kind: ExprKind::Block(Block { stmts: vec![answer], tail: Some(Box::new(Expr { span, kind: ExprKind::Ident(name) })), span }) }
                }
                Ty::Bool | Ty::Unit | Ty::Str => new,
                Ty::Named(_, args) if args.is_empty() => new,
                _ => return,
            };
        }
    }
}

impl Edges<'_, '_> {
    /// rustc finds the type of the expression without looking at where it goes.
    fn tells_its_type(&self, e: &Expr) -> bool {
        let of = |x: &Expr| self.tells_its_type(x);
        let block = |b: &Block| b.stmts.is_empty() && b.tail.as_ref().is_some_and(|x| of(x));
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::Path(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::SliceIndex { .. } | ExprKind::Cast(..) | ExprKind::Bool(_) => true,
            ExprKind::Unary(_, x) => of(x),
            ExprKind::Binary(op, l, r) => mirrored(*op).is_some() || of(l) || of(r) && !op.is_shift(),
            ExprKind::MethodCall { receiver, .. } => of(receiver),
            // A built-in one like `min(0, 1)` may take any numbers.
            ExprKind::Call { callee, args } => matches!(&callee.kind, ExprKind::Ident(n) if self.pass.uses.contains_key(n)) || args.iter().any(|a| of(&a.expr)),
            ExprKind::IfExpr { then_blk, else_blk, .. } => block(then_blk) || block(else_blk),
            ExprKind::Match { arms, .. } => arms.iter().any(|a| of(&a.body)),
            ExprKind::Block(b) => block(b),
            _ => false,
        }
    }
}

/// A number in the text, also where its type was written to it.
fn literal(e: &Expr) -> Option<i128> {
    match &e.kind {
        ExprKind::Int(n) => Some(*n),
        ExprKind::Cast(x, _) => literal(x),
        _ => None,
    }
}

/// An expression with a `true` or `false` in it that says which part of it counts.
fn shorter(e: &mut Expr) -> Option<Expr> {
    let span = e.span;
    let known = |e: &Expr| if let ExprKind::Bool(b) = e.kind { Some(b) } else { None };
    match &mut e.kind {
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            let b = if known(cond)? { then_blk } else { else_blk }.clone();
            Some(match b.tail {
                Some(x) if b.stmts.is_empty() => *x,
                _ => Expr { kind: ExprKind::Block(b), span },
            })
        }
        ExprKind::Unary(UnOp::Not, x) => known(x).map(|b| Expr { kind: ExprKind::Bool(!b), span }),
        // `true && c` is `c`, and `false && c` is `false`. The other way round `c` may do something.
        ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => match (known(l), known(r)) {
            (Some(b), _) => Some(if b == (*op == BinOp::And) { (**r).clone() } else { (**l).clone() }),
            (None, Some(b)) if b == (*op == BinOp::And) => Some((**l).clone()),
            _ => None,
        },
        _ => None,
    }
}

impl Edges<'_, '_> {
    fn block(&mut self, b: &mut Block) {
        for mut st in std::mem::take(&mut b.stmts) {
            match &mut st {
                Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Ret { value: Some(value), .. } => self.expr(value),
                Stmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                Stmt::If { cond, then_blk, else_blk, span } => {
                    self.expr(cond);
                    self.block(then_blk);
                    else_blk.iter_mut().for_each(|b| self.block(b));
                    if let ExprKind::Bool(yes) = cond.kind {
                        let taken = if yes { Some(then_blk) } else { else_blk.as_mut() };
                        let Some(taken) = taken else { continue };
                        // A name from in there must not hide one of the lines after it.
                        if taken.tail.is_none() && !taken.stmts.iter().any(|st| matches!(st, Stmt::Let { .. })) {
                            b.stmts.append(&mut taken.stmts);
                            continue;
                        }
                        st = Stmt::Expr(Expr { kind: ExprKind::Block(taken.clone()), span: *span });
                    }
                }
                Stmt::ForRange { lanes: None, start, end, body, .. } => {
                    self.expr(start);
                    self.expr(end);
                    self.loops += 1;
                    self.block(body);
                    self.loops -= 1;
                }
                _ => {}
            }
            b.stmts.push(st);
        }
        if let Some(e) = &mut b.tail {
            self.expr(e);
        }
    }

    /// What `e` is in the middle of the loop.
    fn answer(&mut self, e: &Expr) -> Option<Expr> {
        match &e.kind {
            ExprKind::Binary(BinOp::Mod, a, n) => self.wrapped(e, a, n),
            ExprKind::Binary(op, l, r) => {
                let (op, x, n) = if mentions(l, self.var) { (*op, l, r) } else { (mirrored(*op)?, r, l) };
                let yes = self.compare(op, x, n)?;
                Some(Expr { kind: ExprKind::Bool(yes), span: e.span })
            }
            ExprKind::MethodCall { receiver, method, args } => match (method.as_str(), &args[..]) {
                ("saturating_sub", [k]) => {
                    let is_var = matches!(&receiver.kind, ExprKind::Ident(n) if n == self.var);
                    let k = self.fixed(&k.expr).filter(|k| is_var && k.more == 0 && k.less.is_empty())?;
                    self.number(receiver).filter(|t| !t.is_signed())?;
                    let kind = ExprKind::Binary(BinOp::Sub, receiver.clone(), Box::new(k.base.clone()));
                    self.limit(Side::Low, Some(k.base), 0, Vec::new());
                    Some(Expr { kind, span: e.span })
                }
                (_, args) => {
                    let all: Vec<&Expr> = std::iter::once(&**receiver).chain(args.iter().map(|a| &a.expr)).collect();
                    self.kept(method, &all)
                }
            },
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(name) = &callee.kind else { return None };
                let (what, ty) = name.rsplit_once('_')?;
                IntTy::named(ty).filter(|_| !self.pass.uses.contains_key(name))?;
                self.kept(what, &args.iter().map(|a| &a.expr).collect::<Vec<_>>())
            }
            _ => None,
        }
    }

    /// `min`, `max` and `clamp` of `x + 1` and numbers that stay: in the middle it is `x + 1`.
    fn kept(&mut self, what: &str, args: &[&Expr]) -> Option<Expr> {
        let (x, low, high) = match (what, args) {
            ("min", [a, b]) if mentions(a, self.var) => (*a, None, Some(*b)),
            ("min", [a, b]) => (*b, None, Some(*a)),
            ("max", [a, b]) if mentions(a, self.var) => (*a, Some(*b), None),
            ("max", [a, b]) => (*b, Some(*a), None),
            ("clamp", [x, lo, hi]) => (*x, Some(*lo), Some(*hi)),
            _ => return None,
        };
        let moved = self.moved(x)?;
        let signed = self.number(x)?.is_signed();
        let part = |e: Option<&Expr>| e.map(|e| self.fixed(e).filter(|f| !(signed && !(f.less.is_empty() && moved.names.is_empty()))));
        let (low, high) = (part(low), part(high));
        // `x + more + names >= base + more`
        let low = match low {
            Some(Some(f)) if f.less.is_empty() && f.more >= 0 => Some((f.base, f.more - moved.more)),
            None => None,
            _ => return None,
        };
        let high = match high {
            Some(Some(f)) if f.more <= 0 => Some(f),
            None => None,
            _ => return None,
        };
        if let Some((base, more)) = low {
            self.limit(Side::Low, Some(base), more, moved.names.clone());
        }
        if let Some(mut f) = high {
            // For `x - 1` the limit is the one of `x`, so that a `w - 1` below 0 leaves nothing.
            f.less.extend(moved.names);
            self.limit(Side::High, Some(f.base), f.more - moved.more.max(0) + 1, f.less);
        }
        Some(x.clone())
    }

    /// `(x + 1) % w` is `x + 1` in the middle, and `(x + w - 1) % w` is `x - 1`.
    fn wrapped(&mut self, e: &Expr, a: &Expr, n: &Expr) -> Option<Expr> {
        let n = self.fixed(n).filter(|n| n.more == 0 && n.less.is_empty() && self.is_near_end(n))?;
        self.number(a).filter(|t| !t.is_signed())?;
        if let Some(m) = self.moved(a).filter(|m| m.more >= 0) {
            self.limit(Side::High, Some(n.base), -m.more, m.names);
            return Some(a.clone());
        }
        let ExprKind::Binary(BinOp::Sub, sum, back) = &a.kind else { return None };
        let ExprKind::Binary(BinOp::Add, l, r) = &sum.kind else { return None };
        let is = |e: &Expr, p: Option<String>| p.is_some() && field_path(e) == p;
        let x = [(l, r), (r, l)].into_iter().find(|(x, w)| is(x, Some(self.var.to_string())) && is(w, field_path(&n.base)))?.0;
        let ExprKind::Int(1..) = back.kind else { return None };
        // `x + w` has to fit.
        self.limit(Side::High, None, 0, vec![n.base.clone()]);
        self.limit(Side::High, Some(n.base), 0, Vec::new());
        self.limit(Side::Low, Some((**back).clone()), 0, Vec::new());
        Some(Expr { kind: ExprKind::Binary(BinOp::Sub, x.clone(), back.clone()), span: e.span })
    }

    fn compare(&mut self, op: BinOp, x: &Expr, n: &Expr) -> Option<bool> {
        let (or_equal, high, low) = match op {
            BinOp::Lt => (false, true, false),
            BinOp::Ge => (false, false, true),
            BinOp::Le => (true, true, false),
            BinOp::Gt => (true, false, true),
            BinOp::Eq => (false, false, false),
            BinOp::Ne => (false, true, true),
            _ => return None,
        };
        let (m, f) = (self.moved(x)?, self.fixed(n)?);
        let signed = self.number(x)?.is_signed();
        let far = m.more > 0 || !m.names.is_empty() || f.more < 0 || !f.less.is_empty();
        if far && matches!(f.base.kind, ExprKind::Int(_)) && !self.is_near_end(&f) || signed && !(m.names.is_empty() && f.less.is_empty()) {
            return None;
        }
        if far || self.is_near_end(&f) {
            if m.more < 0 || f.more > 0 {
                return None;
            }
            self.limit(Side::High, Some(f.base), f.more - m.more + or_equal as i128, [f.less, m.names].concat());
            return Some(high);
        }
        // `x >= n` is a limit as it is, all others but `x < n` begin one later.
        let later = !matches!(op, BinOp::Ge | BinOp::Lt) as i128;
        self.limit(Side::Low, Some(f.base), f.more - m.more + later, Vec::new());
        Some(low)
    }

    /// The question is about the last rounds, not about the first ones.
    fn is_near_end(&self, f: &Fixed) -> bool {
        match literal(&f.base).zip(literal(self.end)) {
            Some((n, end)) => 2 * n > end,
            None => !self.pass.names_in(&f.base).is_disjoint(&self.ends),
        }
    }

    fn limit(&mut self, side: Side, base: Option<Expr>, more: i128, less: Vec<Expr>) {
        let text = |l: &Limit| (l.side == Side::Low, l.base.as_ref().map(text_of), l.more, l.less.iter().map(text_of).collect::<Vec<_>>());
        self.inside |= self.loops > 0;
        let new = Limit { side, base, more, less };
        if !self.limits.iter().any(|l| text(l) == text(&new)) {
            self.limits.push(new);
        }
    }

    /// The type of the loop variable, and so of every number that is compared with it.
    fn number(&mut self, e: &Expr) -> Option<IntTy> {
        let var = find(e, self.var)?;
        let Ty::Int(name) = self.pass.facts.type_of(self.pass.of, var) else { return None };
        self.ty = Some(name);
        IntTy::named(name)
    }

    fn moved(&self, e: &Expr) -> Option<Moved> {
        match &e.kind {
            ExprKind::Ident(n) if n == self.var => Some(Moved { more: 0, names: Vec::new() }),
            ExprKind::Binary(BinOp::Add, l, r) => {
                let (x, n) = if mentions(l, self.var) { (l, r) } else { (r, l) };
                let mut m = self.moved(x).filter(|m| m.more >= 0)?;
                self.add(n, &mut m)?;
                Some(m)
            }
            ExprKind::Binary(BinOp::Sub, x, k) => match (self.moved(x)?, &k.kind) {
                (Moved { more: 0, names }, ExprKind::Int(k)) if names.is_empty() => Some(Moved { more: -k, names }),
                _ => None,
            },
            _ => None,
        }
    }

    fn add(&self, e: &Expr, to: &mut Moved) -> Option<()> {
        match &e.kind {
            ExprKind::Int(n) => to.more += n,
            ExprKind::Binary(BinOp::Add, l, r) => {
                self.add(l, to)?;
                self.add(r, to)?;
            }
            _ => to.names.push(self.atom(e)?),
        }
        Some(())
    }

    /// A number that is the same in every round. To compute its base cannot stop the program.
    fn fixed(&self, e: &Expr) -> Option<Fixed> {
        match &e.kind {
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), l, r) => {
                let mut f = self.fixed(l)?;
                match (op, &r.kind) {
                    (BinOp::Sub, ExprKind::Int(n)) if f.more <= 0 => f.more -= n,
                    (BinOp::Sub, _) if f.more <= 0 => f.less.push(self.atom(r)?),
                    (BinOp::Add, ExprKind::Int(n)) if f.more >= 0 && f.less.is_empty() => f.more += n,
                    _ => return None,
                }
                Some(f)
            }
            _ => Some(Fixed { base: self.atom(e)?, more: 0, less: Vec::new() }),
        }
    }

    fn atom(&self, e: &Expr) -> Option<Expr> {
        let plain = match &e.kind {
            ExprKind::Int(_) | ExprKind::Ident(_) | ExprKind::Field(..) => true,
            ExprKind::Cast(x, _) => matches!(x.kind, ExprKind::Ident(_) | ExprKind::Field(..)),
            ExprKind::Binary(BinOp::Div, x, n) => matches!((&x.kind, &n.kind), (ExprKind::Ident(_) | ExprKind::Field(..), ExprKind::Int(1..))),
            _ => false,
        };
        (plain && is_fixed(e, self.fx) && !mentions(e, self.var)).then(|| e.clone())
    }
}

/// `n > x` for `x < n`.
fn mirrored(op: BinOp) -> Option<BinOp> {
    Some(match op {
        BinOp::Lt => BinOp::Gt,
        BinOp::Le => BinOp::Ge,
        BinOp::Gt => BinOp::Lt,
        BinOp::Ge => BinOp::Le,
        BinOp::Eq | BinOp::Ne => op,
        _ => return None,
    })
}

/// The place of the name `var` in `e`.
fn find(e: &Expr, var: &str) -> Option<Span> {
    struct V<'a>(&'a str, Option<Span>);
    impl Visit for V<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            if matches!(&e.kind, ExprKind::Ident(n) if n == self.0) {
                self.1 = Some(e.span);
            }
            self.1.is_none()
        }
    }
    let mut v = V(var, None);
    walk_expr(&mut v, e);
    v.1
}

/// The same for two atoms that are the same number.
fn text_of(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(n) => n.to_string(),
        ExprKind::Cast(x, t) => format!("{} as {:?}", text_of(x), t),
        ExprKind::Binary(_, x, n) => format!("{} / {}", text_of(x), text_of(n)),
        _ => field_path(e).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::counted_loops::count_while_loops;
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::typed::with_number_types;

    /// The body of the loop from `__in_x` to `__out_x`, if there is one.
    fn middle(rounds: &str) -> Option<Block> {
        let source = format!("pub fn f(a: []f32, mut out: []f32, w: usize, r: usize) {{ let last = w - 1; {rounds} }}");
        let (mut prog, mut facts) = with_number_types(&Parser::new(lex(&source).0).parse_program());
        count_while_loops(&mut prog, &facts);
        cut_at_edges(&mut prog, &mut facts);
        struct V(Option<Block>);
        impl Visit for V {
            fn stmt(&mut self, st: &Stmt) -> bool {
                match st {
                    Stmt::ForRange { start: Expr { kind: ExprKind::Ident(n), .. }, body, .. } if n == "__in_x" || n == "__low_x" => self.0 = Some(body.clone()),
                    _ => {}
                }
                true
            }
        }
        let mut v = V(None);
        prog.items.iter().for_each(|i| if let Item::Fn(f) = i { walk_block(&mut v, &f.body) });
        v.0
    }

    /// Something in the block chooses, or leaves a round out.
    fn chooses(b: &Block) -> bool {
        struct V(bool);
        impl Visit for V {
            fn stmt(&mut self, st: &Stmt) -> bool {
                self.0 |= matches!(st, Stmt::If { .. });
                true
            }
            fn expr(&mut self, e: &Expr) -> bool {
                self.0 |= matches!(e.kind, ExprKind::IfExpr { .. } | ExprKind::Call { .. } | ExprKind::MethodCall { .. } | ExprKind::Bool(_) | ExprKind::Binary(BinOp::Mod, ..));
                true
            }
        }
        let mut v = V(false);
        walk_block(&mut v, b);
        v.0
    }

    #[test]
    fn questions_about_the_edge_are_answered_in_the_middle() {
        for body in [
            "let l = if x > 0 { x - 1 } else { 0 }; out[x] = a[l];",
            "let l = if x == 0 { w - 1 } else { x - 1 }; out[x] = a[l];",
            "let l = if 1 <= x { x - 1 } else { last }; out[x] = a[l];",
            "let l = x.saturating_sub(r); out[x] = a[l];",
            "let l = max_usize(x - 1, r); out[x] = a[l];",
            "let l = (x + w - 1) % w; out[x] = a[l];",
            "let k = if x + 1 < w { x + 1 } else { x }; out[x] = a[k];",
            "let k = if x == w - 1 { 0 } else { x + 1 }; out[x] = a[k];",
            "let k = if x < last { x + 1 } else { last }; out[x] = a[k];",
            "let k = if w - r <= x { w - 1 } else { x + r }; out[x] = a[k];",
            "let k = (x + 1).min(w - 1); out[x] = a[k];",
            "let k = min_usize(last, x + r + 1); out[x] = a[k];",
            "let k = (x + 1) % w; out[x] = a[k];",
            "let k = clamp_usize(x + 1, r, w - 1); out[x] = a[k];",
            "out[x] = if x >= r && x + r < w { a[x - r] + a[x + r] } else { 0.0 };",
            "let mut s = a[x]; if x > 0 { s += a[x - 1]; } if x != w - 1 { s += a[x + 1]; } out[x] = s;",
            "if !(x == 0 || x + 1 == w) { out[x] = a[x - 1] + a[x + 1]; }",
        ] {
            for rounds in [format!("for x in 0..w {{ {body} }}"), format!("let mut x: usize = 0; while x < w {{ {body} x += 1; }}")] {
                let m = middle(&rounds).unwrap_or_else(|| panic!("not cut: {rounds}"));
                assert!(!chooses(&m), "{rounds}\n{m:?}");
            }
        }
    }

    #[test]
    fn a_loop_over_rows_is_cut_for_the_loop_inside() {
        let row = "let i = x * w + y; let mut s = a[i]; if x > 0 { s += a[i - w]; } if x + 1 < r { s += a[i + w]; } if y > 0 { s += a[i - 1]; } out[i] = s;";
        let m = middle(&format!("for x in 0..r {{ for y in 0..w {{ {row} }} }}")).expect("cut");
        let Stmt::Expr(Expr { kind: ExprKind::Block(b), .. }) = &m.stmts[0] else { panic!("the loop inside is not cut: {m:?}") };
        let asks = |b: &Block| b.stmts.iter().filter_map(|st| if let Stmt::ForRange { body, .. } = st { Some(chooses(body)) } else { None }).collect::<Vec<_>>();
        let Some(Stmt::If { then_blk, else_blk: Some(whole), .. }) = b.stmts.last() else { panic!("the edges are not short: {b:?}") };
        assert_eq!((asks(then_blk), asks(whole)), (vec![true, false], vec![true]));
    }

    #[test]
    fn a_loop_without_an_edge_stays_as_it_is() {
        for body in [
            "out[x] = a[x];",
            // The answer may change from round to round.
            "if a[x] > 0.5 { out[x] = 1.0; }",
            "let k = x * 2; out[x] = a[if k < w { k } else { 0 }];",
            "out[x] = a[x % 3];",
            // The rounds after a `break` must not run.
            "if x > 0 { out[x] = a[x - 1]; } if a[x] > 0.5 { break; }",
            "if x > 0 { out[x] = a[x - 1]; } if a[x] > 0.5 { ret; }",
            // These may stop the program, so nothing works them out before their time.
            "if x < r + w { out[x] = a[x]; }",
            "if x > r * 2 { out[x] = a[x]; }",
            "if x - 1 < w { out[x] = a[x]; }",
            // Another number in each round.
            "let mut k = r; k += x; if x < k { out[x] = a[x]; }",
            "let x = 3; if x > 0 { out[x] = a[x]; }",
        ] {
            assert!(middle(&format!("for x in 0..w {{ {body} }}")).is_none(), "cut: {body}");
        }
        // The loop inside reads another row, but it never asks for it, so it can become vectors as it is.
        assert!(middle("for x in 0..w { let l = if x > 0 { x - 1 } else { 0 }; for y in 0..w { out[y] = a[l * w + y]; } }").is_none());
        assert!(middle("for x in 0..9 { if x >= r { out[x] = a[x - r]; } }").is_none());
        assert!(middle("for x in 0..90 { if x >= r { out[x] = a[x - r]; } }").is_some());
    }
}
