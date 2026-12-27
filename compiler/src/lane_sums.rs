//! `@lanes` before a `for` loop: its float sums are added up in eight parts.
//!
//! A sum is a float variable from outside of the loop that the loop changes with `+=` or `-=`. Its parts start at `0.0`,
//! round `r` of the loop, counted from 0, adds to part `r % 8`, and after the loop the variable gets
//! `s + (((t0 + t4) + (t2 + t6)) + ((t1 + t5) + (t3 + t7)))`. That is the meaning of the program, in every build and on
//! every machine. The order is the one in which vectors of two or of four numbers add the parts up.
//!
//! In the loop a sum has no value, so nothing may use it there, and the loop runs to its end.

use crate::ast::*;
use crate::ast_walk::{Visit, walk_block, walk_expr};
use crate::span::{Diagnostic, Span};

pub const LANES: usize = 8;

const NO_SUM: &str = "LAN001";
const USED: &str = "LAN002";
const LEAVES: &str = "LAN003";
const MISPLACED: &str = "LAN004";

/// `f32` or `f64` for an expression with one of these types.
pub type FloatType<'f> = dyn Fn(&Expr) -> Option<&'static str> + 'f;

pub struct LaneSum {
    /// The variable, where the loop first changes it.
    pub target: Expr,
    pub name: String,
    pub ty: &'static str,
    /// The statements that change it, in their order.
    pub steps: Vec<Span>,
    /// Every one of them adds a field, as `x += p.x` does.
    pub of_fields: bool,
}

/// The sums of a loop with `@lanes` in which nothing is wrong.
pub fn lane_sums(body: &Block, float_type: &FloatType) -> Vec<LaneSum> {
    uses_in(body, float_type).sums()
}

fn uses_in<'f>(body: &Block, float_type: &'f FloatType<'f>) -> Uses<'f> {
    let mut uses = Uses { float_type, bound: Vec::new(), steps: Vec::new(), others: Vec::new(), leaves: Vec::new(), closures: 0, loops: 0, lanes: 0 };
    uses.block(body);
    uses
}

#[derive(Clone, Copy, PartialEq)]
enum Other {
    Read,
    Changed,
    /// `+=` where the parts are out of reach.
    InClosure,
    InLanes,
}

/// What a loop does with the variables from outside of it.
struct Uses<'f> {
    float_type: &'f FloatType<'f>,
    /// The names that belong to the loop.
    bound: Vec<String>,
    /// `+=` and `-=` on floats, with the whole statement, and whether it adds a field.
    steps: Vec<(Expr, Span, bool)>,
    others: Vec<(String, Span, Other)>,
    /// What ends the loop before its last round.
    leaves: Vec<(&'static str, Span)>,
    /// How many closures, loops and loops with `@lanes` are around the code at hand.
    closures: usize,
    loops: usize,
    lanes: usize,
}

fn name_of(e: &Expr) -> &str {
    if let ExprKind::Ident(n) = &e.kind { n } else { "" }
}

impl Uses<'_> {
    fn sums(&self) -> Vec<LaneSum> {
        let mut sums: Vec<LaneSum> = Vec::new();
        for (target, step, of_field) in &self.steps {
            let name = name_of(target);
            match sums.iter_mut().find(|s| s.name == name) {
                Some(s) => {
                    s.steps.push(*step);
                    s.of_fields &= of_field;
                }
                None => {
                    let ty = (self.float_type)(target).unwrap_or_default();
                    sums.push(LaneSum { target: target.clone(), name: name.to_string(), ty, steps: vec![*step], of_fields: *of_field });
                }
            }
        }
        sums
    }

    fn other(&mut self, name: &str, span: Span, how: Other) {
        if !self.bound.iter().any(|b| b == name) {
            self.others.push((name.to_string(), span, how));
        }
    }

    /// Names end with the block they are in.
    fn block(&mut self, b: &Block) {
        let names = self.bound.len();
        walk_block(self, b);
        self.bound.truncate(names);
    }

    fn contracts(&mut self, cs: &[Contract]) {
        cs.iter().flat_map(|c| c.extra_exprs.iter().chain([&c.expr])).for_each(|e| walk_expr(self, e));
    }
}

impl Visit for Uses<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Const(c) => {
                self.bound.push(c.name.clone());
            }
            Stmt::Let { name, value, .. } => {
                walk_expr(self, value);
                self.bound.push(name.clone());
            }
            Stmt::GhostBlock { body, .. } => self.block(body),
            Stmt::Assign { target, op, value, span } => {
                walk_expr(self, value);
                let name = name_of(target);
                if name.is_empty() {
                    walk_expr(self, target);
                } else if !matches!(op, AssignOp::Add | AssignOp::Sub) || (self.float_type)(target).is_none() {
                    self.other(name, target.span, Other::Changed);
                } else if self.closures > 0 {
                    self.other(name, target.span, Other::InClosure);
                } else if self.lanes > 0 {
                    self.other(name, target.span, Other::InLanes);
                } else if !self.bound.iter().any(|b| b == name) {
                    self.steps.push((target.clone(), *span, matches!(value.kind, ExprKind::Field(..))));
                }
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                walk_expr(self, cond);
                self.block(then_blk);
                else_blk.iter().for_each(|b| self.block(b));
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                walk_expr(self, cond);
                self.contracts(invariants);
                decreases.iter().for_each(|e| walk_expr(self, e));
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
            }
            Stmt::ForRange { lanes, var, start, end, invariants, body, .. } => {
                walk_expr(self, start);
                walk_expr(self, end);
                self.bound.push(var.clone());
                self.contracts(invariants);
                self.loops += 1;
                self.lanes += usize::from(lanes.is_some());
                self.block(body);
                self.lanes -= usize::from(lanes.is_some());
                self.loops -= 1;
                self.bound.pop();
            }
            Stmt::Ret { span, .. } => {
                if self.closures == 0 {
                    self.leaves.push(("ret", *span));
                }
                return true;
            }
            Stmt::Break(span) => {
                if self.closures + self.loops == 0 {
                    self.leaves.push(("break", *span));
                }
            }
            Stmt::Cont(_) | Stmt::Expr(_) => return true,
        }
        false
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Ident(n) => self.other(n, e.span, Other::Read),
            ExprKind::Block(b) | ExprKind::Comptime(b) => self.block(b),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                walk_expr(self, cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            ExprKind::Supervise { body, on_err } => {
                self.block(body);
                on_err.iter().for_each(|b| self.block(b));
            }
            ExprKind::Match { scrutinee, arms } => {
                walk_expr(self, scrutinee);
                for a in arms {
                    let names = self.bound.len();
                    self.bound.extend(a.pattern.names().into_iter().cloned());
                    a.exprs().for_each(|e| walk_expr(self, e));
                    self.bound.truncate(names);
                }
            }
            ExprKind::Closure { params, body } => {
                let names = self.bound.len();
                self.bound.extend(params.iter().cloned());
                self.closures += 1;
                // A loop around the closure is not one in it.
                let loops = std::mem::take(&mut self.loops);
                walk_expr(self, body);
                self.loops = loops;
                self.closures -= 1;
                self.bound.truncate(names);
            }
            ExprKind::Try(_) => {
                if self.closures == 0 {
                    self.leaves.push(("?", e.span));
                }
                return true;
            }
            _ => return true,
        }
        false
    }
}

/// Reports what is wrong with the `@lanes` of a function, a test or a constant.
pub fn check_lanes(item: &Item, float_type: &FloatType) -> Vec<Diagnostic> {
    let mut found = Loops { float_type, diff: false, diags: Vec::new() };
    let attrs: &[Attr] = match item {
        Item::Fn(f) => &f.sig.attrs,
        Item::Test(t) => &t.attrs,
        _ => &[],
    };
    for a in attrs.iter().filter(|a| a.name == "lanes") {
        let msg = "`@lanes` stands before a `for` loop, not before a function";
        found.diags.push(Diagnostic::error(MISPLACED, msg, a.span, "write it in the line before the loop whose float sums it is about"));
    }
    found.diff = attrs.iter().any(|a| a.name == "diff");
    match item {
        Item::Fn(f) => walk_block(&mut found, &f.body),
        Item::Test(t) => walk_block(&mut found, &t.body),
        Item::Const(c) => walk_expr(&mut found, &c.value),
        _ => {}
    }
    found.diags
}

struct Loops<'f> {
    float_type: &'f FloatType<'f>,
    diff: bool,
    diags: Vec<Diagnostic>,
}

impl Visit for Loops<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::ForRange { lanes: Some(at), .. } if self.diff => {
                let msg = "`@lanes` cannot stand in a `@diff` function";
                self.diags.push(Diagnostic::error(MISPLACED, msg, *at, "remove `@lanes`: the derivative adds up in the order of the loop"));
            }
            Stmt::ForRange { lanes: Some(at), var, invariants, body, .. } => self.check(*at, var, invariants, body),
            _ => {}
        }
        true
    }
}

impl Loops<'_> {
    fn check(&mut self, at: Span, var: &str, invariants: &[Contract], body: &Block) {
        let mut uses = uses_in(body, self.float_type);
        uses.bound.push(var.to_string());
        uses.contracts(invariants);
        let sums = uses.sums();
        let mut wrong: Vec<Diagnostic> = Vec::new();
        let mut told: Vec<&str> = Vec::new();
        for (name, span, how) in &uses.others {
            let sum = sums.iter().find(|s| s.name == *name);
            if told.contains(&name.as_str()) || sum.is_none() && !matches!(how, Other::InClosure | Other::InLanes) {
                continue;
            }
            told.push(name);
            let (msg, hint) = match how {
                Other::Read => (
                    format!("`{}` is a sum of a `@lanes` loop, so it has no value before the loop ends", name),
                    "read it after the loop, or remove `@lanes`",
                ),
                Other::Changed => (
                    format!("`{}` is a sum of a `@lanes` loop, so only `+=` and `-=` may change it there", name),
                    "write `+=` or `-=`, or remove `@lanes`",
                ),
                Other::InClosure => (
                    format!("a closure cannot add to `{}`, a sum of the `@lanes` loop around it", name),
                    "write the `+=` in the loop itself, or remove `@lanes`",
                ),
                Other::InLanes => (
                    format!("two `@lanes` loops, one in the other, both add to `{}`", name),
                    "remove one of the two `@lanes`",
                ),
            };
            let d = Diagnostic::error(USED, msg, *span, hint);
            wrong.push(match sum {
                Some(s) => d.with_secondary(s.target.span, "it is added up here"),
                None => d.with_secondary(at, "the outer loop has `@lanes` here"),
            });
        }
        for (what, span) in &uses.leaves {
            let msg = format!("`{}` would end a `@lanes` loop before its last round", what);
            wrong.push(Diagnostic::error(LEAVES, msg, *span, "let the loop run to its end, with `cont` for rounds that add nothing, or remove `@lanes`"));
        }
        if sums.is_empty() && wrong.is_empty() {
            let msg = "no float variable from outside of this `@lanes` loop is changed with `+=` or `-=` in it";
            let hint = "write `let mut s: f32 = 0.0;` before the loop and `s += x;` in it, or remove `@lanes`";
            wrong.push(Diagnostic::error(NO_SUM, msg, at, hint));
        }
        self.diags.append(&mut wrong);
    }
}
