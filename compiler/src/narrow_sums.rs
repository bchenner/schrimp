//! Keeps running totals in small numbers for a while.
//!
//! In `total += xs[i] as u64` over bytes, a total of 64 bits makes LLVM widen every byte to 64 bits, so a vector
//! works on two of them at a time. When the test before a loop has shown that the total fits (`loop_sums`), and
//! nothing else in the loop reads it, the additions of one block can go to a narrower number that starts at zero:
//!
//! ```text
//! while from < end {
//!   let to = at most `rounds` further than `from`;
//!   let mut small: u32 = 0;
//!   for i in from..to { small += xs[i] as u32; }
//!   total += small as u64;
//!   from = to;
//! }
//! ```
//!
//! `rounds` is so small that `small` cannot leave its type, and large enough that the outer loop costs nothing.

use crate::ast::*;
use crate::ast_walk::{Visit, walk_block};
use crate::loop_sums::LoopSum;
use crate::num_ranges::IntTy;

/// Fewer rounds than this in a block, and starting over so often costs more than narrow numbers bring.
const LEAST_ROUNDS: i128 = 4096;
/// A loop that never has more rounds than this is as fast without blocks.
pub const SHORT: i128 = 64;

#[derive(Debug, PartialEq, Eq)]
pub struct NarrowSum {
    pub name: String,
    pub wide: String,
    pub narrow: &'static str,
    pub steps: Vec<(usize, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NarrowPlan {
    pub sums: Vec<NarrowSum>,
    /// The most rounds in a block.
    pub rounds: i128,
}

/// `bits_of` tells the size of the elements that an `xs[i]` reads.
pub fn plan_narrow(sums: &[LoopSum], body: &Block, bits_of: &dyn Fn(&Expr) -> u32) -> Option<NarrowPlan> {
    let widest = widest_read(body, bits_of)?;
    let mut plan = NarrowPlan { sums: Vec::new(), rounds: i128::MAX };
    for s in sums.iter().filter(|s| s.alone) {
        let Some((narrow, rounds)) = narrower(s, widest) else { continue };
        plan.rounds = plan.rounds.min(rounds);
        plan.sums.push(NarrowSum { name: s.name.clone(), wide: s.ty.name(), narrow, steps: s.steps.clone() });
    }
    (!plan.sums.is_empty()).then_some(plan)
}

/// The type for a block, and how many rounds always fit in it. A type narrower than the elements does not help:
/// the comparison or the product it adds up has their size.
fn narrower(s: &LoopSum, widest: u32) -> Option<(&'static str, i128)> {
    let names = if s.lo < 0 { ["i16", "i32"] } else { ["u16", "u32"] };
    names.into_iter().zip([16, 32]).filter(|(_, bits)| widest <= *bits && *bits < s.ty.most_bits()).find_map(|(name, _)| {
        let limits = IntTy::named(name)?.limits();
        let up = if s.hi > 0 { limits.hi / s.hi } else { i128::MAX };
        let down = if s.lo < 0 { limits.lo / s.lo } else { i128::MAX };
        let rounds = up.min(down);
        (LEAST_ROUNDS..i128::MAX).contains(&rounds).then_some((name, rounds))
    })
}

/// The bits of the widest elements that `body` reads from lists. `None` if it reads none, or can leave the loop
/// halfway: then the outer loop would have to end too.
fn widest_read(body: &Block, bits_of: &dyn Fn(&Expr) -> u32) -> Option<u32> {
    struct V<'a> {
        widest: Option<u32>,
        leaves: bool,
        bits_of: &'a dyn Fn(&Expr) -> u32,
    }
    impl Visit for V<'_> {
        fn stmt(&mut self, st: &Stmt) -> bool {
            self.leaves |= matches!(st, Stmt::Ret { .. } | Stmt::Break(_));
            !self.leaves
        }
        fn expr(&mut self, e: &Expr) -> bool {
            self.leaves |= matches!(e.kind, ExprKind::Try(_));
            if matches!(e.kind, ExprKind::Index(..)) {
                self.widest = self.widest.max(Some((self.bits_of)(e)));
            }
            !self.leaves
        }
    }
    let mut v = V { widest: None, leaves: false, bits_of };
    walk_block(&mut v, body);
    v.widest.filter(|_| !v.leaves)
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The types of the block totals in the release code of `for i in 0..{end} {{ {body} }}`, and the rounds of a block.
    fn narrowed(end: &str, body: &str) -> (Vec<String>, Option<String>) {
        let source = format!(
            "struct Seen {{ dark: u32, all: u64 }}
             pub fn f(xs: []u8, ys: []u8, hs: []u16, ws: []u32, fs: []f32, ds: []f64, mut seen: Seen, t: u32) u64 {{
               let mut s: u64 = 0;
               let mut n: u32 = 0;
               let mut d: i64 = 0;
               for i in 0..{end} {{ {body} }}
               ret s + (n as u64) + (d as u64);
             }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, true);
        let code = rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program");
        let types = code.lines().filter_map(|l| l.trim().strip_prefix("let mut __smp_s")?.split([':', '=']).nth(1).map(|t| t.trim().to_string()));
        let rounds = code.lines().find_map(|l| l.split("__smp_block_of(__smp_from, __smp_end, ").nth(1)?.split(')').next().map(str::to_string));
        (types.collect(), rounds)
    }

    #[test]
    fn totals_of_small_numbers_are_narrow_for_a_block() {
        for (body, types, rounds) in [
            ("s += xs[i] as u64;", &["u32"][..], Some(u32::MAX as i128 / 255)),
            ("s = s + (xs[i] as u64) * (ys[i] as u64);", &["u32"], Some(u32::MAX as i128 / 65025)),
            ("if xs[i] < 9 { s += 1; }", &["u16"], Some(65535)),
            ("if xs[i] < 9 { n += 1; }", &["u16"], Some(65535)),
            ("if xs[i] < 9 { cont; } s += 3;", &["u16"], Some(21845)),
            ("if hs[i] < 9 { s += 15; }", &["u16"], Some(4369)),
            ("if hs[i] < 9 { s += 16; }", &["u32"], Some(u32::MAX as i128 / 16)),
            ("if ws[i] < 9 { s += 1; }", &["u32"], Some(u32::MAX as i128)),
            ("if fs[i] < 9.0 { s += 1; }", &["u32"], Some(u32::MAX as i128)),
            ("d += (xs[i] as i64) - (ys[i] as i64);", &["i32"], Some(i32::MAX as i128 / 255)),
            ("if xs[i] < ys[i] { d -= 7; }", &["i16"], Some(4681)),
            // The smallest number of rounds is for all of them.
            ("s += xs[i] as u64; if ys[i] > 9 { n += 1; }", &["u16", "u32"], Some(65535)),
            ("if xs[i] < 9 { seen.dark += 1; } seen.all += xs[i] as u64;", &["u32", "u16"], Some(65535)),
            ("let e = (xs[i] as i32) - (ys[i] as i32); s += (e * e) as u64;", &["u32"], Some(u32::MAX as i128 / 65025)),
            ("s += (((xs[i] as i32) - 9) * ((xs[i] as i32) - 9)) as u64;", &["u32"], Some(u32::MAX as i128 / 60516)),
            // No gain: the elements or the total are as wide, or a block would be short.
            ("if ds[i] < 9.0 { s += 1; }", &[], None),
            ("if ws[i] < 9 { n += 1; }", &[], None),
            ("s += (hs[i] as u64) * (hs[i] as u64);", &[], None),
            ("s += i as u64 % 7;", &[], None),
            // `s` is read in the loop, `n` is not.
            ("s += xs[i] as u64; if s > 900 { n += 1; }", &["u16"], Some(65535)),
            // The loop reads the total, or can end in the middle of a block.
            ("s += xs[i] as u64; if s > 900 { s = 0; }", &[], None),
            ("s += xs[i] as u64; if xs[i] == 0 { break; }", &[], None),
            ("s += xs[i] as u64; if xs[i] == 0 { ret 1; }", &[], None),
        ] {
            let (found, most) = narrowed("xs.len", body);
            assert_eq!((found.iter().map(String::as_str).collect::<Vec<_>>(), most), (types.to_vec(), rounds.map(|r| r.to_string())), "{body}");
        }
        assert_eq!(narrowed("64", "s += xs[i] as u64;").0.len(), 0, "a short loop");
        assert_eq!(narrowed("65", "s += xs[i] as u64;").0.len(), 1);
        assert_eq!(narrowed("=xs.len", "s += xs[i] as u64;").0.len(), 0, "a range that includes its end");
    }
}
