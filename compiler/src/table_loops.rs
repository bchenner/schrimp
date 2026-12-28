//! Indexes that come from the data and are small whatever the data is: `table[px[i] as usize]` over bytes,
//! `counts[(key & 2047) as usize] += 1`.
//!
//! One test before the loop, that the largest number the index can be is in bounds, covers all rounds (`hoist`). A
//! list that is shorter takes the copy with every check, where the numbers of the data decide.

use std::collections::BTreeMap;

use crate::ast::*;
use crate::ast_walk::{Visit, field_path, walk_expr};
use crate::num_ranges::{Num, NumEnv, Range};

/// A longer list is no table: the test would be about all numbers of a type, which hardly any list has room for.
const LARGEST: i128 = u16::MAX as i128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounded {
    pub list: String,
    /// The index is never larger.
    pub most: i64,
}

/// The accesses in the body of an innermost loop with such an index, by their span. `env` holds the names in scope
/// just before the body. Which list a name stands for is up to the caller.
pub fn bounded_indexes(body: &Block, env: &NumEnv, erased: &dyn Fn(&Expr) -> bool) -> BTreeMap<(usize, usize), Bounded> {
    let mut w = Walk { env: env.clone(), found: BTreeMap::new(), has_loop: false, erased };
    w.block(body);
    if w.has_loop { BTreeMap::new() } else { w.found }
}

/// Visits the body with the names in scope at each place.
struct Walk<'a> {
    env: NumEnv,
    found: BTreeMap<(usize, usize), Bounded>,
    has_loop: bool,
    erased: &'a dyn Fn(&Expr) -> bool,
}

impl Walk<'_> {
    fn block(&mut self, b: &Block) {
        let mark = self.env.mark();
        for (i, st) in b.stmts.iter().enumerate() {
            match st {
                Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
                Stmt::Const(c) => {
                    self.env.bind_let(&c.name, false, Some(&c.ty), &c.value);
                }
                Stmt::Let { is_mut, name, ty, value, .. } => {
                    walk_expr(self, value);
                    self.env.bind_let(name, *is_mut, ty.as_ref(), value);
                }
                Stmt::Assign { target, value, .. } => {
                    walk_expr(self, target);
                    walk_expr(self, value);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    self.branches(cond, then_blk, else_blk.as_ref());
                    self.env.assume_after(st, &b.stmts[i + 1..], b.tail.as_deref());
                }
                Stmt::While { .. } | Stmt::ForRange { .. } => self.has_loop = true,
                Stmt::Ret { value, .. } => value.iter().for_each(|e| walk_expr(self, e)),
                Stmt::Expr(e) if (self.erased)(e) => {}
                Stmt::Expr(e) => walk_expr(self, e),
            }
        }
        if let Some(t) = &b.tail {
            walk_expr(self, t);
        }
        self.env.leave(mark);
    }

    fn branches(&mut self, cond: &Expr, then_blk: &Block, else_blk: Option<&Block>) {
        walk_expr(self, cond);
        for (holds, blk) in [(true, Some(then_blk)), (false, else_blk)] {
            let Some(blk) = blk else { continue };
            let mark = self.env.mark();
            self.env.assume(cond, holds, blk);
            self.block(blk);
            self.env.leave(mark);
        }
    }

    fn access(&self, list: &Expr, index: &Expr) -> Option<Bounded> {
        let Num::Int { range, .. } = self.env.num(index) else { return None };
        if !range.within(Range { lo: 0, hi: LARGEST }) {
            return None;
        }
        // An array that is known to be shorter would never pass.
        let len = Expr { kind: ExprKind::Field(Box::new(list.clone()), "len".into()), span: list.span };
        match self.env.num(&len) {
            Num::Int { range: len, .. } if len.hi <= range.hi => None,
            _ => Some(Bounded { list: field_path(list)?, most: range.hi as i64 }),
        }
    }
}

impl Visit for Walk<'_> {
    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Index(list, index) => {
                if let Some(b) = self.access(list, index) {
                    self.found.insert((e.span.start, e.span.end), b);
                }
                true
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.branches(cond, then_blk, Some(else_blk));
                false
            }
            ExprKind::Block(b) => {
                self.block(b);
                false
            }
            // These bind names, or run some other time.
            ExprKind::Match { .. } | ExprKind::Closure { .. } | ExprKind::Supervise { .. } | ExprKind::Comptime(_) => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The release code of a loop over `px`, up to the copy with every check.
    fn fast(body: &str) -> (String, String) {
        let source = format!(
            "struct Seen {{ of: Vec[u32], far: u32 }}
             pub fn f(px: []u8, wide: []u32, lut: []f32, mut counts: []u32, mut seen: Seen, mut out: []f32) {{
               let small: [u32; 16] = [0; 16];
               for i in 0..px.len {{ {body} }}
             }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, true);
        let code = rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program");
        let code = &code[code.find("let __smp_end").unwrap_or(0)..];
        let test = code.lines().map(str::trim).find(|l| l.starts_with("if ") && l.ends_with('{') && !l.starts_with("if 0 <")).unwrap_or("");
        (test.to_string(), code.split("} else {").next().unwrap_or("").to_string())
    }

    #[test]
    fn one_test_covers_a_table() {
        for (body, test) in [
            ("out[i] = lut[px[i] as usize];", "if 255u64 < lut.len() as u64 {"),
            ("let k = wide[i]; out[i] = lut[(k & 1023) as usize] + lut[shr_u32(k, 28) as usize];", "if 1023u64 < lut.len() as u64 {"),
            ("out[i] = if px[i] < 9 { lut[px[i] as usize + 1] } else { 0.0 };", "if 256u64 < lut.len() as u64 {"),
            ("let p = px[i]; out[i] = if p < 9 { lut[p as usize + 1] } else { 0.0 };", "if 9u64 < lut.len() as u64 {"),
            ("counts[px[i] as usize] += 1;", "if 255u64 < counts.len() as u64 && __smp_counts_fit(&counts[..], 0, __smp_end, false, 0, 1) {"),
            ("counts[wide[i] as usize] += px[i] as u32;", "if __smp_counts_fit(&counts[..], 0, __smp_end, false, 0, 255) {"),
            ("let k = px[i] as usize; seen.of[k] = seen.of[k] + 2; if k > 0 { seen.of[k - 1] -= 1; }", "if 255u64 < seen.of.len() as u64 && __smp_counts_fit(&seen.of[..], 0, __smp_end, false, -1, 2) {"),
        ] {
            let (found, code) = fast(body);
            assert_eq!(found, test, "{body}\n{code}");
            assert!(!code.contains("__smp_add") && !code.contains("lut[") && !code.contains("__smp_sub"), "{body}\n{code}");
        }
        for body in [
            // `out` has a test already, which would be lost for a short table.
            "if px[i] < 9 { out[i] = lut[px[i] as usize]; }",
            // No table: any number, a number that may be negative, and a list that is too short or made in the loop.
            "out[i] = lut[wide[i] as usize];",
            "out[i] = lut[((px[i] as i32) - 9) as usize];",
            "out[i] = small[px[i] as usize] as f32;",
            "let mine = [1.0, 2.0]; out[i] = mine[px[i] as usize];",
            // Something else changes the counts.
            "counts[wide[i] as usize] += 1; counts[0] = 9;",
            "counts[wide[i] as usize] += 1; counts.sort();",
        ] {
            let (found, code) = fast(body);
            assert!(!found.contains(".len() as u64") && !found.contains("__smp_counts_fit"), "{body}\n{found}\n{code}");
        }
    }
}
