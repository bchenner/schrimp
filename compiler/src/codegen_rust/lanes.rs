//! Loops that keep several running values side by side, so that a vector can hold them.

use super::*;
use crate::float_limits::{Limit, LimitInput, LimitLoop, limit_loop};
use crate::measured_loops::size_without_checks;

/// A loop of fewer rounds is not worth the start and the end of the vectors.
const LEAST_ROUNDS: i128 = 32;
/// The body is written out for each round of a step. This many expressions in all are not too many.
const MAX_SIZE: usize = 1600;

/// The vector for floats of a type: its name, how many it holds, and the mask of a comparison.
fn vector_of(ty: &str) -> (&'static str, usize, &'static str) {
    if ty == "f64" { ("F64x2", 2, "M64x2") } else { ("F32x4", 4, "M32x4") }
}

/// `F32x4::new(a, b, c, d)`
fn vector(name: &str, lanes: &[String]) -> String {
    format!("{}::new({})", name, lanes.join(", "))
}

/// Which running value goes where, for `count` values with `rounds` lanes each. `woven`: the lanes of a round are next
/// to each other, as the numbers in `xs[3 * i]`, `xs[3 * i + 1]` and `xs[3 * i + 2]` are. The result has a list of
/// `(value, round)` for each vector.
fn arrange(count: usize, rounds: usize, woven: bool, lanes: usize) -> Vec<Vec<(usize, usize)>> {
    let all: Vec<(usize, usize)> = match woven {
        true => (0..rounds).flat_map(|r| (0..count).map(move |v| (v, r))).collect(),
        false => (0..count).flat_map(|v| (0..rounds).map(move |r| (v, r))).collect(),
    };
    all.chunks(lanes).map(<[_]>::to_vec).collect()
}

/// The place of `x` in `list`, which gets it if it is new.
fn index_in(list: &mut Vec<String>, x: String) -> usize {
    list.iter().position(|y| *y == x).unwrap_or_else(|| {
        list.push(x);
        list.len() - 1
    })
}

/// A loop for the largest and smallest floats (`float_limits`), and how many rounds it does in a step.
pub(super) struct LimitPlan<'a> {
    of: LimitLoop<'a>,
    rounds: usize,
    /// How far apart the elements of two rounds are.
    stride: i64,
}

impl RustGen {
    /// How many rounds a loop has at most.
    pub(super) fn most_rounds(&self, head: &ForHead) -> i128 {
        match (self.nums.num(head.start), self.nums.num(head.end)) {
            (Num::Int { range: from, .. }, Num::Int { range: to, .. }) => to.hi.saturating_sub(from.lo),
            _ => i128::MAX,
        }
    }

    pub(super) fn plan_limits<'a>(&self, head: &ForHead, body: &'a Block, plan: &HoistPlan, sums: &SumPlan) -> Option<LimitPlan<'a>> {
        // Code that runs after a trap would see limits that the rounds before it did not change.
        if !self.release || self.no_hoist || self.plain_arith || self.seen_after_trap || head.inclusive || self.most_rounds(head) < LEAST_ROUNDS {
            return None;
        }
        let of = limit_loop(body, &LimitInput {
            loop_var: head.var,
            float_type: &|e| if let Ty::Float(t) = self.ty(e) { Some(*t) } else { None },
            is_own: &|f| self.fn_params.contains_key(f),
            erased: &|e| is_erased_proof_expr(e, &self.lemma_fns),
        })?;
        let size = self.measured_input(head, body, plan, sums, size_without_checks)?;
        // About four vectors: a CPU has as many operations under way.
        let bytes: usize = of.limits.iter().map(|l| 16 / vector_of(l.ty).1).sum();
        let mut rounds = if bytes <= 4 { 16 } else if bytes <= 8 { 8 } else { 4 };
        while rounds > 4 && rounds * size > MAX_SIZE {
            rounds /= 2;
        }
        let steps = |p: &Poly| p.terms.iter().filter(|t| t.vars == [head.var]).map(|t| t.coef.abs()).max();
        let stride = plan.spans.iter().flat_map(|(_, c)| c.index.iter().filter_map(steps)).max().unwrap_or(1);
        (rounds * size <= MAX_SIZE).then_some(LimitPlan { of, rounds, stride })
    }

    /// First as many steps of `rounds` rounds as there are, with every limit in several lanes. Then the loop as it is
    /// written does the rest, or all if the lanes cannot tell the result.
    pub(super) fn emit_limits(&mut self, head: &ForHead, from: &str, body: &Block, plan: &LimitPlan) {
        self.line(&format!("let mut __smp_from = {};", from));
        self.line(&format!("let __smp_stop = __smp_steps_end(__smp_from, __smp_end, {}, {});", plan.rounds, LEAST_ROUNDS));
        self.line("if __smp_from < __smp_stop {");
        self.indent += 1;
        self.emit_limit_lanes(head, from, plan);
        self.indent -= 1;
        self.line("}");
        self.emit_loop(head, "__smp_from", "__smp_end", body);
    }

    fn emit_limit_lanes(&mut self, head: &ForHead, from: &str, plan: &LimitPlan) {
        let limits = &plan.of.limits;
        // Two limits may have the same target.
        let mut targets = Vec::new();
        let target_of: Vec<usize> = limits.iter().map(|l| index_in(&mut targets, self.target_str(l.target))).collect();
        // Limits of one kind share vectors.
        let kind = |l: &Limit| (l.ty, l.largest, l.takes_nan);
        let mut kinds = Vec::new();
        for l in limits {
            if !kinds.contains(&kind(l)) {
                kinds.push(kind(l));
            }
        }
        // For each vector its kind, and which lane of which limit it holds.
        let mut vectors = Vec::new();
        for k in kinds {
            let of: Vec<usize> = (0..limits.len()).filter(|j| kind(&limits[*j]) == k).collect();
            let fields = of.iter().all(|j| matches!(limits[*j].value.kind, ExprKind::Field(..)));
            let woven = fields || of.len() as i64 == plan.stride;
            let lanes = arrange(of.len(), plan.rounds, woven, vector_of(k.0).1);
            vectors.extend(lanes.into_iter().map(|v| (k, v.into_iter().map(|(j, r)| (of[j], r)).collect::<Vec<_>>())));
        }
        for (v, ((ty, ..), lanes)) in vectors.iter().enumerate() {
            let start: Vec<String> = lanes.iter().map(|(j, _)| targets[target_of[*j]].clone()).collect();
            self.line(&format!("let mut __smp_m{} = {};", v, vector(vector_of(ty).0, &start)));
        }
        let mut nans: Vec<&str> = Vec::new();
        for l in limits.iter().filter(|l| l.takes_nan) {
            if !nans.contains(&l.ty) {
                nans.push(l.ty);
                self.line(&format!("let mut __smp_nan_{} = {}::splat(false);", l.ty, vector_of(l.ty).2));
            }
        }
        self.line("while __smp_from < __smp_stop {");
        self.indent += 1;
        // Limits of the same number share it.
        let mut values = Vec::new();
        let mut number_of = Vec::new();
        for r in 0..plan.rounds {
            let (scope, names) = (self.nums.mark(), self.names.clone());
            let start = self.out.len();
            plan.of.lets.iter().for_each(|st| self.emit_stmt(st));
            if r == 0 {
                number_of = limits.iter().map(|l| index_in(&mut values, self.expr_str(l.value))).collect();
            }
            let lets = self.out.split_off(start);
            self.nums.leave(scope);
            self.names = names;
            let names: String = (0..values.len()).map(|x| format!("__smp_x{}_{},", x, r)).collect();
            self.line(&format!("let ({}) = {{ let {} = __smp_from + {};", names, head.var, r));
            self.out.push_str(&lets);
            self.line(&format!("({},) }};", values.join(", ")));
        }
        let mut seen = Vec::new();
        let mut looked = HashSet::new();
        for (v, ((ty, largest, takes_nan), lanes)) in vectors.iter().enumerate() {
            let xs: Vec<String> = lanes.iter().map(|(j, r)| format!("__smp_x{}_{}", number_of[*j], r)).collect();
            let known = seen.len();
            let x = index_in(&mut seen, vector(vector_of(ty).0, &xs));
            if x == known {
                self.line(&format!("let __smp_v{} = {};", x, seen[x]));
            }
            if *takes_nan && looked.insert(x) {
                self.line(&format!("__smp_nan_{ty} = __smp_nan_{ty}.or(__smp_v{x}.ne(__smp_v{x}));"));
            }
            let f = if *largest { "max" } else { "min" };
            // The second one stays when neither is larger, or one is a NaN.
            self.line(&match takes_nan {
                true => format!("__smp_m{v} = __smp_m{v}.{f}(__smp_v{x});"),
                false => format!("__smp_m{v} = __smp_v{x}.{f}(__smp_m{v});"),
            });
        }
        self.line(&format!("__smp_from += {};", plan.rounds));
        self.indent -= 1;
        self.line("}");
        let no_nan: Vec<String> = nans.iter().map(|t| format!("!__smp_nan_{}.any()", t)).collect();
        self.line(&format!("let mut __smp_sure = {};", if no_nan.is_empty() { "true".to_string() } else { no_nan.join(" && ") }));
        for k in 0..targets.len() {
            let mut largest = false;
            let mut found = Vec::new();
            for (v, (kind, lanes)) in vectors.iter().enumerate() {
                for (at, _) in lanes.iter().enumerate().filter(|(_, (j, _))| target_of[*j] == k) {
                    largest = kind.1;
                    found.push(format!("__smp_m{}.lane({})", v, at));
                }
            }
            self.line(&format!("let __smp_r{} = __smp_limit(&[{}], {}, &mut __smp_sure);", k, found.join(", "), largest));
        }
        // A NaN from before the loop keeps its bits.
        let set = |(k, m): (usize, &String)| format!("if __smp_r{k} == __smp_r{k} {{ {m} = __smp_r{k}; }}");
        let sets: Vec<String> = targets.iter().enumerate().map(set).collect();
        self.line(&format!("if __smp_sure {{ {} }} else {{ __smp_from = {}; }}", sets.join(" "), from));
    }
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    /// The release code of a function with `code` in it.
    fn release(code: &str) -> String {
        let source = format!(
            "struct Seen {{ top: f32, low: f32 }}
             pub fn f(xs: []f32, ys: []f32, zs: []f32, ds: []f64, us: []u32, k: f32, mut seen: Seen, n: usize) f64 {{
               let mut m: f32 = 0.0;
               let mut o: f32 = 0.0;
               let mut p: f32 = 0.0;
               let mut d: f64 = 0.0;
               let mut c: u32 = 0;
               {code}
               ret (m as f64) + (o as f64) + (p as f64) + d + (c as f64);
             }}"
        );
        let prog = Parser::new(lex(&source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, true);
        rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program").to_string()
    }

    /// How many rounds the lanes of a loop do in a step, 0 without lanes.
    fn step(code: &str) -> usize {
        let rust = release(code);
        let steps = rust.split("__smp_steps_end(__smp_from, __smp_end, ").nth(1);
        steps.map_or(0, |s| s.split(',').next().and_then(|n| n.parse().ok()).expect("a number"))
    }

    #[test]
    fn largest_and_smallest_floats_get_lanes() {
        for (body, rounds) in [
            ("m = max_f32(m, xs[i]);", 16),
            ("m = min_f32(xs[i], m);", 16),
            ("if xs[i] > m { m = xs[i]; }", 16),
            ("if m < xs[i] { m = xs[i]; }", 16),
            ("m = if m > xs[i] { m } else { xs[i] };", 16),
            ("m = if xs[i] < m { xs[i] } else { m };", 16),
            ("seen.top = max_f32(seen.top, xs[i]);", 16),
            ("let x = abs_f32(xs[i]) * k; m = max_f32(m, x);", 16),
            ("m = max_f32(m, xs[i]); m = max_f32(m, ys[i]);", 8),
            ("d = max_f64(d, ds[i]);", 8),
            ("m = max_f32(m, xs[i]); o = min_f32(o, xs[i]);", 8),
            ("m = max_f32(m, xs[i]); o = min_f32(o, xs[i]); d = max_f64(d, ds[i]);", 4),
            // The order of the numbers is seen, or something else happens too.
            ("if xs[i] >= m { m = xs[i]; }", 0),
            ("if xs[i] > m { m = ys[i]; }", 0),
            ("if xs[i] > 0.0 { m = max_f32(m, xs[i]); }", 0),
            ("if xs[i] > m { m = xs[i]; } else { c = 1; }", 0),
            ("m = max_f32(m, xs[i]); o = max_f32(o, m);", 0),
            ("m = max_f32(m, xs[i] + m);", 0),
            ("let x = m; m = max_f32(m, xs[i] - x);", 0),
            ("m = max_f32(m, xs[i]); m = min_f32(m, ys[i]);", 0),
            ("m = max_f32(m, xs[i]); m = max_f32(ys[i], m);", 0),
            ("m = max_f32(m, xs[i]); c = 1;", 0),
            ("m = max_f32(m, xs[i]); if i > 40 { break; }", 0),
            ("let mut m: f32 = 1.0; m = max_f32(m, xs[i]);", 0),
            ("m = max_f32(m, k); let k = xs[i]; o = max_f32(o, k);", 0),
            ("c = max_u32(c, us[i]);", 0),
        ] {
            assert_eq!(step(&format!("for i in 0..n {{ {body} }}")), rounds, "{body}");
        }
        assert_eq!(step("for x in xs { m = max_f32(m, x); }"), 16);
        assert_eq!(step("let mut i: usize = 0; while i < n { m = max_f32(m, xs[i]); i += 1; }"), 16, "a loop that counts");
        assert_eq!(step("for i in 0..31 { m = max_f32(m, xs[i]); }"), 0, "a short loop");
        assert_eq!(step("for i in 0..32 { m = max_f32(m, xs[i]); }"), 16);
        assert_eq!(step("for i in 0..=n { m = max_f32(m, xs[i]); }"), 0, "a range that includes its end");
        assert_eq!(step("let ok = supervise { for i in 0..n { m = max_f32(m, xs[i]); } true } on_err { false };"), 0, "seen after a trap");
    }

    #[test]
    fn numbers_next_to_each_other_share_a_vector() {
        let first = |code: &str| {
            let rust = release(code);
            rust.split("let __smp_v0 = ").nth(1).and_then(|s| s.split(';').next()).expect("a vector").to_string()
        };
        let three = |a: &str, b: &str, c: &str| format!("for i in 0..n {{ m = max_f32(m, {a}); o = max_f32(o, {b}); p = max_f32(p, {c}); }}");
        assert_eq!(first(&three("xs[3 * i]", "xs[3 * i + 1]", "xs[3 * i + 2]")), "F32x4::new(__smp_x0_0, __smp_x1_0, __smp_x2_0, __smp_x0_1)");
        assert_eq!(first(&three("xs[i]", "ys[i]", "zs[i]")), "F32x4::new(__smp_x0_0, __smp_x0_1, __smp_x0_2, __smp_x0_3)");
    }

    #[test]
    fn only_a_limit_that_a_nan_replaces_looks_for_one() {
        assert!(release("for x in xs { m = max_f32(m, x); }").contains("__smp_nan_f32.any()"));
        let both = release("for x in xs { o = max_f32(x, o); m = max_f32(m, x); }");
        assert_eq!(both.matches("__smp_nan_f32.or(").count(), 2, "two vectors, each looked at once");
        assert!(!release("for x in xs { m = max_f32(x, m); }").contains("__smp_nan_f32"));
    }
}
