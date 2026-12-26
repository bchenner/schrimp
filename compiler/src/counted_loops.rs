//! Makes a `for` loop of a `while` loop that counts, in `--release`.
//!
//! ```text
//! while i + 4 <= n { body; i += 4; }
//! ```
//!
//! goes from the start value of `i` to `n` in steps of 4, if the body changes neither `i` nor `n` and always
//! comes to its last line. Everything the code generator knows about loops (bounds tests before the loop, sums
//! that fit, code that comes to an end) is about `for`, so it gets this, with names no program can have:
//!
//! ```text
//! let __to_i = n;
//! if i + 4 <= __to_i {
//!   let __from_i = i;
//!   let __rounds_i = (__to_i - __from_i - 4) / 4 + 1;
//!   for __round_i in 0..__rounds_i { let i = __from_i + __round_i * 4; body }
//!   i = __from_i + __rounds_i * 4;
//!   i + 4 <= __to_i;
//! }
//! ```
//!
//! With steps of 1 it is `for i in i..__to_i`. The two last lines are what the program does after its last
//! round: they overflow, and trap, when the program does, for an `n` close to the largest number.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{NameEffects, ParamUse, field_path, mentions, name_effects};
use crate::hoist::Exits;
use crate::num_ranges::IntTy;
use crate::span::Span;
use crate::typed::Facts;

/// Runs after `with_number_types`, and must not run where `inv` and `decreases` are still needed.
pub fn count_while_loops(prog: &mut Program, facts: &Facts) {
    let uses: HashMap<String, Vec<ParamUse>> = prog
        .items
        .iter()
        .filter_map(|i| if let Item::Fn(f) = i { Some((f.sig.name.clone(), f.sig.params.iter().map(ParamUse::of).collect())) } else { None })
        .collect();
    for item in &mut prog.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.is_gpu {
            let params = f.sig.params.iter().map(|p| p.name.as_str()).collect();
            Pass { of: &f.sig.name, params, facts, uses: &uses }.block(&mut f.body);
        }
    }
}

struct Pass<'a> {
    of: &'a str,
    params: HashSet<&'a str>,
    facts: &'a Facts,
    uses: &'a HashMap<String, Vec<ParamUse>>,
}

/// `while var + ahead < to { ..; var += step; }`, or `<=`.
struct Counted<'a> {
    var: &'a str,
    ahead: i128,
    or_equal: bool,
    to: &'a Expr,
    step: i128,
    ty: IntTy,
}

const MAX_STEP: i128 = 1 << 16;

impl Pass<'_> {
    fn block(&self, b: &mut Block) {
        for i in 0..b.stmts.len() {
            match &mut b.stmts[i] {
                Stmt::If { then_blk, else_blk, .. } => {
                    self.block(then_blk);
                    else_blk.iter_mut().for_each(|b| self.block(b));
                }
                Stmt::While { body, .. } | Stmt::ForRange { body, .. } => self.block(body),
                Stmt::Expr(Expr { kind: ExprKind::Block(b), .. }) => self.block(b),
                _ => {}
            }
            let new = self.counted(&b.stmts[i]).and_then(|c| {
                let from = i.checked_sub(1).and_then(|before| start_value(&b.stmts[before], c.var));
                as_for(&c, from, &b.stmts[i])
            });
            if let Some(new) = new {
                b.stmts[i] = new;
            }
        }
    }

    fn counted<'e>(&self, st: &'e Stmt) -> Option<Counted<'e>> {
        let Stmt::While { cond, body, .. } = st else { return None };
        let ExprKind::Binary(op @ (BinOp::Lt | BinOp::Le), left, to) = &cond.kind else { return None };
        let (var, ahead) = match &left.kind {
            ExprKind::Binary(BinOp::Add, v, k) => (v, small(k)?),
            _ => (left, 0),
        };
        let ExprKind::Ident(var) = &var.kind else { return None };
        let (Stmt::Assign { target, op: AssignOp::Add, value, .. }, rounds) = body.stmts.split_last()? else { return None };
        let step = small(value).filter(|n| *n > 0)?;
        if body.tail.is_some() || !matches!(&target.kind, ExprKind::Ident(n) if n == var) {
            return None;
        }
        let ty = IntTy::named(&self.facts.type_of(self.of, target.span).to_string())?;
        // Below zero, the way from the start to the end may not fit the type.
        if step > 1 && ty.is_signed() {
            return None;
        }
        let rounds = Block { stmts: rounds.to_vec(), tail: None, span: body.span };
        let fx = name_effects(&rounds, &|f, i| self.uses.get(f)?.get(i).copied());
        let exits = Exits::of(&rounds);
        // `var` gets its last value after the loop. Only the caller of a function can miss it after a `ret`.
        let late = exits.breaks || exits.conts || exits.returns && self.params.contains(var.as_str());
        let stays = fx.keeps(var) && is_fixed(to, &fx) && !mentions(to, var);
        (stays && !late).then_some(Counted { var, ahead, or_equal: *op == BinOp::Le, to, step, ty })
    }
}

fn small(e: &Expr) -> Option<i128> {
    match e.kind {
        ExprKind::Int(n @ 0..=MAX_STEP) => Some(n),
        _ => None,
    }
}

/// `let mut i = 0;` right before the loop.
fn start_value(st: &Stmt, var: &str) -> Option<i128> {
    match st {
        Stmt::Let { is_mut: true, is_ghost: false, name, value: Expr { kind: ExprKind::Int(n), .. }, .. } if name == var => Some(*n),
        _ => None,
    }
}

/// The value is the same in every round, and to compute it does nothing else.
pub fn is_fixed(e: &Expr, fx: &NameEffects) -> bool {
    match &e.kind {
        ExprKind::Int(_) => true,
        ExprKind::Ident(n) => fx.keeps(n),
        // New elements leave the length alone. A struct may have a field with this name.
        ExprKind::Field(list, f) if f == "len" => field_path(list).is_some_and(|p| !fx.binds(&p) && !fx.resizes(&p) && !fx.written.contains(&format!("{p}.len"))),
        ExprKind::Field(..) => field_path(e).is_some_and(|p| fx.keeps(&p)),
        ExprKind::Cast(x, _) => is_fixed(x, fx),
        ExprKind::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod, l, r) => is_fixed(l, fx) && is_fixed(r, fx),
        _ => false,
    }
}

/// Makes expressions. What the code generator knows about an expression goes by its place, so each gets one
/// that no code of the program has: it ends before it starts.
pub struct Maker {
    body: Span,
    places: usize,
}

impl Maker {
    /// `body` is the place in the text of what the expressions stand for.
    pub fn at(body: Span) -> Maker {
        Maker { body, places: 0 }
    }

    pub fn new(&mut self, kind: ExprKind) -> Expr {
        self.places += 1;
        Expr { kind, span: Span::new(self.body.end + self.places, self.body.start) }
    }

    pub fn name(&mut self, n: &str) -> Expr {
        self.new(ExprKind::Ident(n.to_string()))
    }

    /// `l op n`
    fn with(&mut self, op: BinOp, l: Expr, n: i128) -> Expr {
        let n = self.new(ExprKind::Int(n));
        self.new(ExprKind::Binary(op, Box::new(l), Box::new(n)))
    }

    /// `from + rounds * step`
    fn after(&mut self, from: &str, rounds: &str, step: i128) -> Expr {
        let rounds = self.name(rounds);
        let (from, way) = (self.name(from), self.with(BinOp::Mul, rounds, step));
        self.new(ExprKind::Binary(BinOp::Add, Box::new(from), Box::new(way)))
    }
}

/// `from` is the start value of the variable, if it is known.
fn as_for(c: &Counted, from: Option<i128>, st: &Stmt) -> Option<Stmt> {
    let Stmt::While { cond, body, span, .. } = st else { return None };
    let (Stmt::Assign { target, .. }, rounds) = body.stmts.split_last()? else { return None };
    let mut m = Maker::at(body.span);
    let ty = TypeExpr::Named(c.ty.name(), Vec::new());
    let bind = |name: &str, value: Expr| Stmt::Let {
        is_mut: false,
        is_ghost: false,
        name: name.to_string(),
        name_span: target.span,
        ty: Some(ty.clone()),
        value,
        span: *span,
    };
    let names = ["to", "from", "rounds", "round"].map(|what| format!("__{what}_{}", c.var));
    let [to_name, from_name, count, round] = &names;
    let start = m.new(from.map_or_else(|| ExprKind::Ident(c.var.to_string()), ExprKind::Int));
    let mut rounds = Block { stmts: rounds.to_vec(), tail: None, span: body.span };

    let mut stmts = Vec::new();
    let (var, first, end, inclusive, last);
    if c.step == 1 {
        // `i + 1 <= n` is `i < n`, but `i <= n` is no `i < n + 1` for the largest `n`.
        inclusive = c.or_equal && c.ahead == 0;
        let less = c.ahead - (c.or_equal && c.ahead > 0) as i128;
        end = match c.to.kind {
            ExprKind::Int(n) if n < less => return None,
            ExprKind::Int(n) => {
                let n = m.new(ExprKind::Int(n - less));
                m.new(ExprKind::Cast(Box::new(n), ty.clone()))
            }
            _ if less == 0 => m.name(to_name),
            _ => {
                let to = m.name(to_name);
                m.with(BinOp::Sub, to, less)
            }
        };
        last = if inclusive { m.with(BinOp::Add, end.clone(), 1) } else { end.clone() };
        (var, first) = (c.var, start);
    } else {
        stmts.push(bind(from_name, start));
        let (to, from) = (m.name(to_name), m.name(from_name));
        let way = m.new(ExprKind::Binary(BinOp::Sub, Box::new(to), Box::new(from)));
        let way = m.with(BinOp::Sub, way, c.ahead + !c.or_equal as i128);
        let steps = m.with(BinOp::Div, way, c.step);
        stmts.push(bind(count, m.with(BinOp::Add, steps, 1)));
        rounds.stmts.insert(0, bind(c.var, m.after(from_name, round, c.step)));
        last = m.after(from_name, count, c.step);
        (var, first, end, inclusive) = (round, m.new(ExprKind::Int(0)), m.name(count), false);
    }
    stmts.push(Stmt::ForRange { lanes: None, var: var.to_string(), start: first, end, inclusive, invariants: Vec::new(), body: rounds, span: *span });
    stmts.push(Stmt::Assign { target: target.clone(), op: AssignOp::Set, value: last, span: *span });

    let mut again = cond.clone();
    if let ExprKind::Binary(_, _, to) = &mut again.kind {
        **to = m.name(to_name);
    }
    if c.ahead > 0 {
        stmts.push(Stmt::Expr(again.clone()));
    }
    let run = Block { stmts, tail: None, span: *span };
    let all = vec![bind(to_name, c.to.clone()), Stmt::If { cond: again, then_blk: run, else_blk: None, span: *span }];
    Some(Stmt::Expr(m.new(ExprKind::Block(Block { stmts: all, tail: None, span: *span }))))
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    fn rust(source: &str, release: bool) -> String {
        let prog = Parser::new(lex(source).0).parse_program();
        let rust = emit_rust(&prog, if release { EmitKind::Module { extern_c: false } } else { EmitKind::NativeExe }, release);
        rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program").to_string()
    }

    #[test]
    fn a_while_loop_that_counts_is_a_for_loop() {
        let lanes = "pub fn f(xs: []f32, mut out: []f32, n: usize) {
            let mut i = 0;
            while i + 4 <= n { F32x4::load(xs, i).store(mut out, i); i += 4; }
        }";
        let code = rust(lanes, true);
        assert!(code.contains("for __round_i in (0)..(") && code.contains("load_unchecked(") && code.contains("store_unchecked("), "{code}");
        assert!(rust(lanes, false).contains("while (__smp_add(i, 4) <= n) {"));
        for (cond, body, counts) in [
            ("i < n", "out[i] = 1.0; i += 1;", true),
            ("i <= n", "out[i] = 1.0; i += 1;", true),
            ("i + 1 < xs.len", "out[i] = xs[i + 1]; i += 1;", true),
            ("i < n", "if xs[i] > 0.5 { ret; } i += 1;", true),
            ("i < n", "if xs[i] > 0.5 { break; } i += 1;", false),
            ("i < n", "if xs[i] > 0.5 { i += 1; cont; } i += 1;", false),
            ("i < n && xs[i] > 0.5", "i += 1;", false),
            ("i < n", "i += 1; out[i] = 1.0;", false),
            ("i < m", "m -= 1; i += 1;", false),
            ("i < v.len", "v.push(1); i += 1;", false),
            ("i < v.len", "v[i] = 1; i += 1;", true),
            ("i < p.len", "p.at = i; i += 1;", true),
            ("i < p.len", "p.len -= 1; i += 1;", false),
            ("i < n", "let i = 3; out[i] = 1.0; i += 1;", false),
            ("i < n", "i += 0;", false),
            ("i < n", "i += n;", false),
        ] {
            let source = format!("struct P {{ len: usize, at: usize }} pub fn f(xs: []f32, mut out: []f32, n: usize) {{ let mut v = [0, 1]; let mut m = n; let mut p = P {{ len: 3, at: 0 }}; let mut i: usize = 0; while {cond} {{ {body} }} }}");
            let code = rust(&source, true);
            assert_eq!(!code.contains("while ("), counts, "while {cond} {{ {body} }}\n{code}");
        }
    }
}
