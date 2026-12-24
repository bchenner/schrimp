//! Makes a `for` loop of a chain that adds up whole numbers or counts what a filter lets through, in `--release`.
//!
//! ```text
//! xs.iter().enumerate().filter(|i, x| x > 3).map(|i, x| x * w[i]).sum()
//! ```
//!
//! stops when a number does not fit, in the closure or in the total, and those tests keep Rust from working on
//! several numbers at once. The code generator can put them before a `for` loop, or before a block of its rounds,
//! so the chain gets that, with names no program can have:
//!
//! ```text
//! {
//!   let mut __sum_0: i32 = 0;
//!   for __at_0 in 0..xs.len {
//!     let i = __at_0;
//!     let x = xs[__at_0];
//!     if x > 3 { __sum_0 += x * w[i]; }
//!   }
//!   __sum_0
//! }
//! ```
//!
//! `count()` adds 1 instead. Every number is computed, and tested, in the order of the chain. Sums of floats have no tests and stay as they are.

use crate::ast::*;
use crate::ast_walk::{Visit, VisitMut, field_path, mentions, place_root, walk_block_mut, walk_expr, walk_expr_mut};
use crate::counted_loops::Maker;
use crate::span::Span;
use crate::typeck::{Ty, closure_block};
use crate::typed::Facts;

/// Runs after `with_number_types`.
pub fn sums_to_loops(prog: &mut Program, facts: &mut Facts) {
    for item in &mut prog.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") {
            let complete = facts.is_complete(&f.sig.name);
            walk_block_mut(&mut Chains { of: &f.sig.name, complete, facts, made: 0 }, &mut f.body);
        }
    }
}

struct Chains<'a> {
    of: &'a str,
    /// The type of every expression in the function is known.
    complete: bool,
    facts: &'a mut Facts,
    made: usize,
}

impl VisitMut for Chains<'_> {
    fn expr(&mut self, e: &mut Expr) {
        if matches!(e.kind, ExprKind::Comptime(_)) {
            return;
        }
        walk_expr_mut(self, e);
        if let Some(block) = self.as_loop(e) {
            e.kind = ExprKind::Block(block);
        }
    }

    fn contract(&mut self, _c: &mut Contract) {}
}

enum Step<'e> {
    Map(&'e [String], &'e Expr),
    Filter(&'e [String], &'e Expr),
}

/// What one round has in hand: an expression and its type.
type Value = (Expr, Ty);

struct Rounds<'a> {
    m: Maker,
    facts: &'a mut Facts,
    of: &'a str,
    complete: bool,
    total: Expr,
    /// The chain ends in `count()`.
    counts: bool,
    /// The parameters of the closures so far.
    bound: Vec<&'a str>,
    span: Span,
}

impl Chains<'_> {
    fn as_loop(&mut self, e: &Expr) -> Option<Block> {
        let ExprKind::MethodCall { receiver, method, args } = &e.kind else { return None };
        let ty = self.facts.type_of(self.of, e.span).clone();
        let counts_items = method == "count";
        if !(counts_items || method == "sum") || !args.is_empty() || !matches!(ty, Ty::Int(_) | Ty::AnyInt) {
            return None;
        }
        let ty_name = ty.written(self.complete)?;
        let (mut steps, mut at) = (Vec::new(), &**receiver);
        let (first, counts, second) = loop {
            if let Some(list) = self.list(at) {
                break (list, false, None);
            }
            let ExprKind::MethodCall { receiver, method, args } = &at.kind else { return None };
            match (method.as_str(), &args[..]) {
                ("map" | "filter", [CallArg { expr: Expr { kind: ExprKind::Closure { params, body }, .. }, .. }]) if !leaves(body) => {
                    steps.push(if method == "map" { Step::Map(params, body) } else { Step::Filter(params, body) });
                }
                ("enumerate", []) => break (self.list(receiver)?, true, None),
                ("zip", [other]) => break (self.list(receiver)?, false, Some(self.list(&other.expr)?)),
                _ => return None,
            }
            at = receiver;
        };
        steps.reverse();
        // Rust has the number of rounds already, and would still compute what a last `map` makes.
        if counts_items && !matches!(steps.last(), Some(Step::Filter(..))) {
            return None;
        }

        let id = self.made;
        let mut m = Maker::at(e.span);
        let mut stmts = Vec::new();
        let let_ = |name: &str, is_mut: bool, ty: Option<TypeExpr>, value: Expr| Stmt::Let {
            is_mut,
            is_ghost: false,
            name: name.to_string(),
            name_span: e.span,
            ty,
            value,
            span: e.span,
        };
        // A list that is no variable gets a name, so that it is made once.
        let mut lists = Vec::new();
        for (which, (list, item)) in [Some(first), second].into_iter().flatten().enumerate() {
            let list = if field_path(list).is_some() {
                list.clone()
            } else {
                let name = format!("__of_{id}_{which}");
                let value = self.lent(list, &item, &mut m)?;
                stmts.push(let_(&name, false, None, value));
                m.name(&name)
            };
            lists.push((list, item));
        }
        let (at, sum) = (format!("__at_{id}"), format!("__sum_{id}"));
        let total = m.name(&sum);
        let zero = m.new(ExprKind::Int(0));
        stmts.push(let_(&sum, true, Some(ty_name), zero));

        let mut lens: Vec<Expr> = lists.iter().map(|(l, _)| m.new(ExprKind::Field(Box::new(l.clone()), "len".into()))).collect();
        let mut end = lens.remove(0);
        if let Some(other) = lens.pop() {
            let cond = Box::new(m.new(ExprKind::Binary(BinOp::Lt, Box::new(end.clone()), Box::new(other.clone()))));
            let [then_blk, else_blk] = [end, other].map(|len| Block { stmts: Vec::new(), tail: Some(Box::new(len)), span: e.span });
            end = m.new(ExprKind::IfExpr { cond, then_blk, else_blk });
        }
        self.facts.set_type(self.of, total.span, ty);
        self.facts.set_type(self.of, end.span, Ty::Int("usize"));
        let mut values: Vec<Value> = Vec::new();
        if counts {
            values.push((m.name(&at), Ty::Int("usize")));
        }
        for (list, item) in lists {
            let i = m.name(&at);
            self.facts.set_type(self.of, i.span, Ty::Int("usize"));
            values.push((m.new(ExprKind::Index(Box::new(list), Box::new(i))), item));
        }
        for (v, ty) in &values {
            self.facts.set_type(self.of, v.span, ty.clone());
        }
        let start = m.new(ExprKind::Int(0));
        let tail = total.clone();
        let mut rounds = Rounds { m, facts: &mut *self.facts, of: self.of, complete: self.complete, total, counts: counts_items, bound: Vec::new(), span: e.span };
        let body = Block { stmts: rounds.of_steps(&steps, values)?, tail: None, span: e.span };
        stmts.push(Stmt::ForRange { lanes: None, var: at, start, end, inclusive: false, invariants: Vec::new(), body, span: e.span });
        self.made += 1;
        Some(Block { stmts, tail: Some(Box::new(tail)), span: e.span })
    }

    /// What a name for the list `e` can hold: `rows[i]` stays where it is, so that is `rows[i][..]`. None for a part
    /// of something that would be gone after the `let`.
    fn lent(&mut self, e: &Expr, item: &Ty, m: &mut Maker) -> Option<Expr> {
        let borrows = matches!(self.facts.type_of(self.of, e.span), Ty::Slice(_));
        let part = matches!(e.kind, ExprKind::Index(..) | ExprKind::Field(..));
        if (borrows || part) && place_root(e).is_none() {
            return None;
        }
        if borrows || !part {
            return Some(e.clone());
        }
        let all = SliceArg::Range { start: None, end: None, step: None, inclusive: false, span: e.span };
        let whole = m.new(ExprKind::SliceIndex { base: Box::new(e.clone()), args: vec![all] });
        self.facts.set_type(self.of, whole.span, Ty::Slice(Box::new(item.clone())));
        Some(whole)
    }

    /// `xs.iter()` of a list, with the type of its elements.
    fn list<'e>(&self, e: &'e Expr) -> Option<(&'e Expr, Ty)> {
        let ExprKind::MethodCall { receiver, method, args } = &e.kind else { return None };
        let (Ty::Slice(item) | Ty::Vec(item) | Ty::Array(item, _)) = self.facts.type_of(self.of, receiver.span) else { return None };
        // The text in a list is borrowed by `iter()`, and copied by `xs[i]`.
        (method == "iter" && args.is_empty() && self.facts.copies(item) && !matches!(**item, Ty::Unknown | Ty::Str)).then(|| (&**receiver, (**item).clone()))
    }
}

impl<'a> Rounds<'a> {
    fn of_steps<'e: 'a>(&mut self, steps: &[Step<'e>], values: Vec<Value>) -> Option<Vec<Stmt>> {
        let Some((step, later)) = steps.split_first() else {
            let value = if self.counts {
                let one = self.m.new(ExprKind::Int(1));
                self.facts.set_type(self.of, one.span, Ty::Int("usize"));
                one
            } else {
                let [(value, _)] = <[Value; 1]>::try_from(values).ok()?;
                value
            };
            return Some(vec![Stmt::Assign { target: self.total.clone(), op: AssignOp::Add, value, span: self.span }]);
        };
        let (Step::Map(params, body) | Step::Filter(params, body)) = step;
        // A name of an earlier closure would now hide one of the function.
        if params.len() != values.len() || self.bound.iter().any(|n| !params.iter().any(|p| p == n) && mentions(body, n)) {
            return None;
        }
        let mut stmts = Vec::new();
        let mut kept = Vec::new();
        for (i, (p, (value, ty))) in params.iter().zip(values).enumerate() {
            if params[..i].iter().any(|before| mentions(&value, before)) {
                return None;
            }
            let same = matches!(&value.kind, ExprKind::Ident(n) if n == p);
            let again = matches!(value.kind, ExprKind::Ident(_) | ExprKind::Index(..));
            if p == "_" {
                // `filter(|_| ..)` hands the value on.
                if matches!(step, Step::Filter(..)) && !again {
                    return None;
                }
                kept.push((value, ty));
                continue;
            }
            let name = self.m.name(p);
            self.facts.set_type(self.of, name.span, ty.clone());
            if !same {
                let written = if matches!(ty, Ty::Int(_) | Ty::Float(_) | Ty::Bool) { ty.written(self.complete) } else { None };
                stmts.push(Stmt::Let { is_mut: false, is_ghost: false, name: p.clone(), name_span: self.span, ty: written, value, span: self.span });
            }
            self.bound.push(p);
            kept.push((name, ty));
        }
        let result = match closure_block(body) {
            Some(Block { stmts, tail: Some(tail), .. }) if stmts.is_empty() => (**tail).clone(),
            Some(b) => Expr { kind: ExprKind::Block(b.clone()), span: body.span },
            None => (*body).clone(),
        };
        match step {
            Step::Map(..) => {
                let ty = self.facts.type_of(self.of, result.span).clone();
                stmts.extend(self.of_steps(later, vec![(result, ty)])?);
            }
            Step::Filter(..) => {
                let then_blk = Block { stmts: self.of_steps(later, kept)?, tail: None, span: self.span };
                stmts.push(Stmt::If { cond: result, then_blk, else_blk: None, span: self.span });
            }
        }
        Some(stmts)
    }
}

/// `ret` and `?` in a closure end only the closure.
fn leaves(body: &Expr) -> bool {
    struct V(bool);
    impl Visit for V {
        fn stmt(&mut self, st: &Stmt) -> bool {
            self.0 |= matches!(st, Stmt::Ret { .. });
            !self.0
        }
        fn expr(&mut self, e: &Expr) -> bool {
            self.0 |= matches!(e.kind, ExprKind::Try(_));
            !self.0
        }
    }
    let mut v = V(false);
    walk_expr(&mut v, body);
    v.0
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    fn rust(line: &str, release: bool) -> String {
        let source = format!(
            "@copy struct P {{ x: u32 }} fn list(n: u32) Vec[u32] {{ ret vec_filled(4, n); }}
             pub fn f(xs: []u32, ys: []u32, fs: []f32, ps: []P, names: []str, k: u32) u32 {{ ret {line}; }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, if release { EmitKind::Module { extern_c: false } } else { EmitKind::NativeExe }, release);
        rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program").to_string()
    }

    #[test]
    fn a_sum_of_whole_numbers_is_a_for_loop() {
        assert!(rust("xs.iter().sum()", false).contains("__smp_sum("), "a build with tests keeps the chain");
        for (line, is_loop) in [
            ("xs.iter().sum()", true),
            ("xs[1..3].iter().sum()", true),
            ("list(k).iter().sum()", true),
            ("xs.iter().map(|x| x * k + 1).sum()", true),
            ("xs.iter().map(|x| { let y = x + 1; y * y }).sum()", true),
            ("xs.iter().filter(|x| x > k).sum()", true),
            ("xs.iter().filter(|x| x > k).map(|y| y + k).sum()", true),
            ("xs.iter().enumerate().map(|i, x| x + (i as u32)).sum()", true),
            ("xs.iter().zip(ys.iter()).map(|x, y| x * y).sum()", true),
            ("xs.iter().zip(ys.iter()).filter(|x, y| x < y).map(|x, _| x).sum()", true),
            ("ps.iter().map(|p| p.x).sum()", true),
            ("fs.iter().map(|x| x as u32).sum()", true),
            // No loop over a list.
            ("fs.iter().sum() as u32", false),
            ("names.iter().map(|n| n.len as u32).sum()", false),
            ("xs.chunks(4).map(|c| c[0]).sum()", false),
            ("xs.iter().rev().sum()", false),
            // The loop would mix up names: `k` of the first closure and `k` of the function, `ys` and `ys`.
            ("xs.iter().map(|k| k + 1).map(|x| x * k).sum()", false),
            ("xs.iter().zip(ys.iter()).map(|ys, y| ys * y).sum()", false),
            ("xs.iter().zip(ys.iter()).filter(|a, b| a < b).map(|b, a| a - b).sum()", false),
        ] {
            let code = rust(line, true);
            assert_eq!(code.contains("__at_0"), is_loop, "{line}\n{code}");
            assert_eq!(code.contains("__smp_sum("), !is_loop, "{line}\n{code}");
        }
    }
}
