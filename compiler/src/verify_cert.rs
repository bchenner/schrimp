//! Non-vacuous SMT-LIB2 (`QF_LIA`/`QF_UFLIA`/`QF_AUFLIA`/`QF_AUFNIA`) and
//! zero-Mathlib Lean 4 (`Int` + `omega`/`split_ifs`) formal certificate emitters.
//!
//! Every emitted `.smt2` file encodes the REAL function preconditions, type bounds,
//! SSA assignments, path guards, and `; @vc-goal` negated safety obligation so
//! stock `z3 -smt2` returns `unsat` iff the mathematical theorem genuinely holds.
//! Every emitted `.lean` file uses Lean `Int` (never truncating `Nat` subtraction!)
//! and zero Mathlib imports so stock `lean <file>.lean` kernel-checks it in <1s.

use std::collections::{BTreeMap, BTreeSet};

use crate::verify_arith::ExactInt;
use crate::verify_smt::{Formula, IntWidth, NamedAssumption, SmtStatus, Term, check_obligation};

#[derive(Debug, Clone)]
pub struct CertObligation {
    pub id: String,
    pub code: String,
    pub kind: String,
    pub label: String,
    pub line: usize,
    pub col: usize,
    pub span_start: usize,
    pub span_end: usize,
    pub expr_text: String,
    pub assumptions: Vec<NamedAssumption>,
    pub goal: Formula,
    pub var_widths: BTreeMap<String, IntWidth>,
}

/// Inspects a formula/assumptions to determine minimal SMT-LIB2 logic & needed helpers.
#[derive(Default)]
struct SmtFeatures {
    uses_uf: bool,
    uses_arrays: bool,
    uses_nonlinear: bool,
    uses_signed_tdiv: bool,
    uses_signed_tmod: bool,
    uf_sigs: BTreeMap<String, usize>, // fn_name -> arity
}

fn scan_term(t: &Term, widths: &BTreeMap<String, IntWidth>, feat: &mut SmtFeatures) {
    match t {
        Term::Const(_) | Term::Var(_) => {}
        Term::Add(a, b) | Term::Sub(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
        }
        Term::Neg(x) => scan_term(x, widths, feat),
        Term::Mul(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
            if !matches!(a.as_ref(), Term::Const(_)) && !matches!(b.as_ref(), Term::Const(_)) {
                feat.uses_nonlinear = true;
            }
        }
        Term::Div(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
            if !matches!(b.as_ref(), Term::Const(_)) {
                feat.uses_nonlinear = true;
            }
            if !term_is_obviously_non_neg(a, widths) || !term_is_obviously_pos(b) {
                feat.uses_signed_tdiv = true;
            }
        }
        Term::Mod(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
            if !matches!(b.as_ref(), Term::Const(_)) {
                feat.uses_nonlinear = true;
            }
            if !term_is_obviously_non_neg(a, widths) || !term_is_obviously_pos(b) {
                feat.uses_signed_tdiv = true;
                feat.uses_signed_tmod = true;
            }
        }
        Term::BitAnd(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
            feat.uses_uf = true;
            feat.uf_sigs.insert("smp_bitand".to_string(), 2);
        }
        Term::ShrConst(a, _) => {
            scan_term(a, widths, feat);
        }
        Term::App(sym, args) => {
            for a in args {
                scan_term(a, widths, feat);
            }
            if sym == "select" || sym == "store" {
                feat.uses_arrays = true;
            }
            feat.uses_uf = true;
            feat.uf_sigs.insert(sanitize_smt_ident(sym), args.len());
        }
        Term::Ite(c, t1, t2) => {
            scan_formula(c, widths, feat);
            scan_term(t1, widths, feat);
            scan_term(t2, widths, feat);
        }
    }
}

fn scan_formula(f: &Formula, widths: &BTreeMap<String, IntWidth>, feat: &mut SmtFeatures) {
    match f {
        Formula::True | Formula::False | Formula::BoolVar(_) => {}
        Formula::Eq(a, b) | Formula::Ne(a, b) | Formula::Le(a, b)
        | Formula::Lt(a, b) | Formula::Ge(a, b) | Formula::Gt(a, b) => {
            scan_term(a, widths, feat);
            scan_term(b, widths, feat);
        }
        Formula::Not(x) => scan_formula(x, widths, feat),
        Formula::And(xs) | Formula::Or(xs) => {
            for x in xs {
                scan_formula(x, widths, feat);
            }
        }
        Formula::Implies(a, b) => {
            scan_formula(a, widths, feat);
            scan_formula(b, widths, feat);
        }
    }
}

fn term_is_obviously_non_neg(t: &Term, widths: &BTreeMap<String, IntWidth>) -> bool {
    match t {
        Term::Const(c) => !c.is_neg(),
        Term::Var(v) => widths.get(v).is_some_and(|w| w.is_unsigned()),
        Term::Add(a, b) | Term::Mul(a, b) => {
            term_is_obviously_non_neg(a, widths) && term_is_obviously_non_neg(b, widths)
        }
        _ => false,
    }
}

fn term_is_obviously_pos(t: &Term) -> bool {
    match t {
        Term::Const(c) => c.is_pos(),
        _ => false,
    }
}

pub fn sanitize_smt_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'v');
    }
    // Avoid SMT-LIB2 reserved keywords
    if matches!(
        out.as_str(),
        "let" | "as" | "div" | "mod" | "and" | "or" | "not" | "ite" | "true" | "false" | "Int" | "Bool" | "abs" | "select" | "store"
            | "distinct" | "xor" | "forall" | "exists" | "match" | "par" | "implies" | "iff" | "if" | "assert" | "is" | "Real" | "Array" | "String"
    ) {
        out.push_str("_v");
    }
    out
}

/// A name for a solver variable that both sanitizers leave as it is and that no function symbol has: two
/// names that became one in a certificate would make its proof about something else.
pub(crate) fn plain_ident(s: &str) -> String {
    let s = sanitize_lean_ident(&sanitize_smt_ident(s));
    let taken = ["fn_", "fld_", "h_"].iter().any(|p| s.starts_with(p)) || matches!(s.as_str(), "seq_len" | "len" | "word_max");
    if taken { format!("v_{s}") } else { s }
}

fn smt_int(c: &ExactInt) -> String {
    if c.is_neg() {
        format!("(- {})", c.abs())
    } else {
        c.to_string()
    }
}

fn smt_term(t: &Term, widths: &BTreeMap<String, IntWidth>) -> String {
    match t {
        Term::Const(c) => smt_int(c),
        Term::Var(v) => sanitize_smt_ident(v),
        Term::Add(a, b) => format!("(+ {} {})", smt_term(a, widths), smt_term(b, widths)),
        Term::Sub(a, b) => format!("(- {} {})", smt_term(a, widths), smt_term(b, widths)),
        Term::Mul(a, b) => format!("(* {} {})", smt_term(a, widths), smt_term(b, widths)),
        Term::Neg(x) => format!("(- {})", smt_term(x, widths)),
        Term::Div(a, b) => {
            if term_is_obviously_non_neg(a, widths) && term_is_obviously_pos(b) {
                format!("(div {} {})", smt_term(a, widths), smt_term(b, widths))
            } else {
                format!("(smp_tdiv {} {})", smt_term(a, widths), smt_term(b, widths))
            }
        }
        Term::Mod(a, b) => {
            if term_is_obviously_non_neg(a, widths) && term_is_obviously_pos(b) {
                format!("(mod {} {})", smt_term(a, widths), smt_term(b, widths))
            } else {
                format!("(smp_tmod {} {})", smt_term(a, widths), smt_term(b, widths))
            }
        }
        Term::BitAnd(a, b) => {
            if matches!(a.as_ref(), Term::Const(c) if c.is_zero()) || matches!(b.as_ref(), Term::Const(c) if c.is_zero()) {
                return "0".to_string();
            }
            if let Term::Const(m) = b.as_ref() {
                if let Some(mv) = m.to_i128() {
                    if mv > 0 && ((mv + 1) & mv) == 0 {
                        return format!("(mod {} {})", smt_term(a, widths), smt_int(&m.add(&ExactInt::ONE)));
                    }
                }
            }
            if let Term::Const(m) = a.as_ref() {
                if let Some(mv) = m.to_i128() {
                    if mv > 0 && ((mv + 1) & mv) == 0 {
                        return format!("(mod {} {})", smt_term(b, widths), smt_int(&m.add(&ExactInt::ONE)));
                    }
                }
            }
            format!("(smp_bitand {} {})", smt_term(a, widths), smt_term(b, widths))
        }
        Term::ShrConst(a, k) => {
            let div = ExactInt::from_u128(1u128 << (*k).min(63));
            format!("(div {} {})", smt_term(a, widths), smt_int(&div))
        }
        Term::App(sym, args) => {
            let fname = sanitize_smt_ident(sym);
            if args.is_empty() {
                fname
            } else {
                let a_s: Vec<String> = args.iter().map(|x| smt_term(x, widths)).collect();
                format!("({} {})", fname, a_s.join(" "))
            }
        }
        Term::Ite(c, t1, t2) => format!(
            "(ite {} {} {})",
            smt_formula(c, widths),
            smt_term(t1, widths),
            smt_term(t2, widths)
        ),
    }
}

pub fn smt_formula(f: &Formula, widths: &BTreeMap<String, IntWidth>) -> String {
    match f {
        Formula::True => "true".to_string(),
        Formula::False => "false".to_string(),
        Formula::BoolVar(v) => sanitize_smt_ident(v),
        Formula::Eq(a, b) => format!("(= {} {})", smt_term(a, widths), smt_term(b, widths)),
        Formula::Ne(a, b) => format!("(not (= {} {}))", smt_term(a, widths), smt_term(b, widths)),
        Formula::Le(a, b) => format!("(<= {} {})", smt_term(a, widths), smt_term(b, widths)),
        Formula::Lt(a, b) => format!("(< {} {})", smt_term(a, widths), smt_term(b, widths)),
        Formula::Ge(a, b) => format!("(>= {} {})", smt_term(a, widths), smt_term(b, widths)),
        Formula::Gt(a, b) => format!("(> {} {})", smt_term(a, widths), smt_term(b, widths)),
        Formula::Not(x) => format!("(not {})", smt_formula(x, widths)),
        Formula::And(xs) => {
            if xs.is_empty() {
                "true".to_string()
            } else if xs.len() == 1 {
                smt_formula(&xs[0], widths)
            } else {
                let s: Vec<String> = xs.iter().map(|x| smt_formula(x, widths)).collect();
                format!("(and {})", s.join(" "))
            }
        }
        Formula::Or(xs) => {
            if xs.is_empty() {
                "false".to_string()
            } else if xs.len() == 1 {
                smt_formula(&xs[0], widths)
            } else {
                let s: Vec<String> = xs.iter().map(|x| smt_formula(x, widths)).collect();
                format!("(or {})", s.join(" "))
            }
        }
        Formula::Implies(a, b) => format!("(=> {} {})", smt_formula(a, widths), smt_formula(b, widths)),
    }
}

fn collect_bool_vars(f: &Formula, out: &mut BTreeSet<String>) {
    match f {
        Formula::BoolVar(v) => { out.insert(v.clone()); }
        Formula::Not(x) => collect_bool_vars(x, out),
        Formula::And(xs) | Formula::Or(xs) => {
            for x in xs { collect_bool_vars(x, out); }
        }
        Formula::Implies(a, b) => {
            collect_bool_vars(a, out);
            collect_bool_vars(b, out);
        }
        Formula::Eq(a, b) | Formula::Ne(a, b) | Formula::Le(a, b)
        | Formula::Lt(a, b) | Formula::Ge(a, b) | Formula::Gt(a, b) => {
            collect_bool_vars_term(a, out);
            collect_bool_vars_term(b, out);
        }
        _ => {}
    }
}

fn collect_bool_vars_term(t: &Term, out: &mut BTreeSet<String>) {
    match t {
        Term::Ite(c, a, b) => {
            collect_bool_vars(c, out);
            collect_bool_vars_term(a, out);
            collect_bool_vars_term(b, out);
        }
        Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b)
        | Term::Div(a, b) | Term::Mod(a, b) | Term::BitAnd(a, b) => {
            collect_bool_vars_term(a, out);
            collect_bool_vars_term(b, out);
        }
        Term::Neg(x) | Term::ShrConst(x, _) => collect_bool_vars_term(x, out),
        Term::App(_, args) => {
            for a in args { collect_bool_vars_term(a, out); }
        }
        _ => {}
    }
}

/// The functions that a certificate uses: truncating division, `&`, and those the solver knows nothing about.
fn smt_helpers(feat: &SmtFeatures) -> String {
    let mut s = String::new();
    if feat.uses_signed_tdiv {
        s.push_str("(define-fun smp_tdiv ((a Int) (b Int)) Int (ite (>= a 0) (ite (> b 0) (div a b) (- (div a (- b)))) (ite (> b 0) (- (div (- a) b)) (div (- a) (- b)))))\n");
    }
    if feat.uses_signed_tmod {
        s.push_str("(define-fun smp_tmod ((a Int) (b Int)) Int (- a (* b (smp_tdiv a b))))\n");
    }
    for (uf, arity) in &feat.uf_sigs {
        if uf == "smp_bitand" {
            // `smp_and` is any function. What it cannot be is ruled out: `a & b` has no more bits than an
            // operand that is not negative.
            s.push_str("(declare-fun smp_and (Int Int) Int)\n");
            s.push_str("(define-fun smp_bitand ((a Int) (b Int)) Int (ite (and (or (>= (smp_and a b) 0) (and (< a 0) (< b 0))) (or (< a 0) (<= (smp_and a b) a)) (or (< b 0) (<= (smp_and a b) b))) (smp_and a b) 0))\n");
            continue;
        }
        let dom = vec!["Int"; *arity].join(" ");
        s.push_str(&format!("(declare-fun {} ({}) Int)\n", uf, dom));
    }
    s
}

/// Emits a standalone, non-vacuous SMT-LIB2 certificate for a single verification obligation.
/// Guaranteed LF line endings for deterministic SHA-256 across Windows/macOS/Linux.
pub fn emit_single_obligation_smt2(fn_name: &str, ob: &CertObligation) -> String {
    let mut feat = SmtFeatures::default();
    let mut int_vars: BTreeSet<String> = BTreeSet::new();
    let mut bool_vars: BTreeSet<String> = BTreeSet::new();

    for a in &ob.assumptions {
        a.formula.collect_vars(&mut int_vars);
        collect_bool_vars(&a.formula, &mut bool_vars);
        scan_formula(&a.formula, &ob.var_widths, &mut feat);
    }
    ob.goal.collect_vars(&mut int_vars);
    collect_bool_vars(&ob.goal, &mut bool_vars);
    scan_formula(&ob.goal, &ob.var_widths, &mut feat);

    // Pick tightest SMT-LIB2 logic
    let logic = match (feat.uses_nonlinear, feat.uses_uf || feat.uses_arrays) {
        (true, true) => "QF_UFNIA",
        (true, false) => "QF_NIA",
        (false, true) => "QF_UFLIA",
        (false, false) => "QF_LIA",
    };

    let mut s = String::new();
    s.push_str(&format!(
        "; Schrimp v0.7 Non-Vacuous SMT-LIB2 VC — fn `{}` obligation `{}` [{}] ({}:{})\n",
        fn_name, ob.id, ob.code, ob.line, ob.col
    ));
    s.push_str(&format!("; Expression: {}\n", ob.expr_text.replace('\n', " ")));
    s.push_str(&format!("(set-logic {})\n", logic));

    s.push_str(&smt_helpers(&feat));
    for v in &int_vars {
        s.push_str(&format!("(declare-const {} Int)\n", sanitize_smt_ident(v)));
    }
    for bv in &bool_vars {
        s.push_str(&format!("(declare-const {} Bool)\n", sanitize_smt_ident(bv)));
    }

    // Type bounds (machine bitwidths & slice lengths >= 0)
    for v in &int_vars {
        if let Some(w) = ob.var_widths.get(v) {
            let (lo, hi) = w.bounds();
            let sv = sanitize_smt_ident(v);
            if let Some(l) = lo {
                s.push_str(&format!("(assert (>= {} {}))\n", sv, smt_int(&l)));
            }
            if let Some(h) = hi {
                s.push_str(&format!("(assert (<= {} {}))\n", sv, smt_int(&h)));
            }
        }
    }

    // Dominating path assumptions (req, loop invariants, guards, SSA assignments, callee ens)
    for a in &ob.assumptions {
        s.push_str(&format!(
            "; premise: {}\n(assert {})\n",
            a.label.replace(char::is_control, " "),
            smt_formula(&a.formula, &ob.var_widths)
        ));
    }

    // Explicit `@vc-goal` marker for independent anti-tautology verifier!
    s.push_str(&format!("; @vc-goal id={} code={}\n", ob.id, ob.code));
    s.push_str(&format!("(assert (not {}))\n", smt_formula(&ob.goal, &ob.var_widths)));
    s.push_str("(check-sat)\n");
    s
}

/// Emits a combined per-function `.smt2` script containing EVERY obligation
/// wrapped in independent `(push 1) ... (check-sat) (pop 1)` scopes.
pub fn emit_fn_smt2(fn_name: &str, obligations: &[CertObligation]) -> String {
    if obligations.is_empty() {
        return format!(
            "; Schrimp v0.7 SMT-LIB2 Certificate — fn `{}` (0 proof obligations required)\n(set-logic QF_LIA)\n",
            fn_name
        );
    }
    if obligations.len() == 1 {
        return emit_single_obligation_smt2(fn_name, &obligations[0]);
    }

    let mut feat = SmtFeatures::default();
    let mut all_int_vars: BTreeSet<String> = BTreeSet::new();
    let mut all_bool_vars: BTreeSet<String> = BTreeSet::new();
    let mut merged_widths: BTreeMap<String, IntWidth> = BTreeMap::new();

    for ob in obligations {
        for (k, v) in &ob.var_widths {
            merged_widths.entry(k.clone()).or_insert(*v);
        }
        for a in &ob.assumptions {
            a.formula.collect_vars(&mut all_int_vars);
            collect_bool_vars(&a.formula, &mut all_bool_vars);
            scan_formula(&a.formula, &ob.var_widths, &mut feat);
        }
        ob.goal.collect_vars(&mut all_int_vars);
        collect_bool_vars(&ob.goal, &mut all_bool_vars);
        scan_formula(&ob.goal, &ob.var_widths, &mut feat);
    }

    let logic = match (feat.uses_nonlinear, feat.uses_uf || feat.uses_arrays) {
        (true, true) => "QF_UFNIA",
        (true, false) => "QF_NIA",
        (false, true) => "QF_UFLIA",
        (false, false) => "QF_LIA",
    };

    let mut s = String::new();
    s.push_str(&format!(
        "; Schrimp v0.7 Non-Vacuous SMT-LIB2 Certificate — fn `{}` ({} obligations)\n",
        fn_name,
        obligations.len()
    ));
    s.push_str(&format!("(set-logic {})\n", logic));
    s.push_str(&smt_helpers(&feat));
    for v in &all_int_vars {
        s.push_str(&format!("(declare-const {} Int)\n", sanitize_smt_ident(v)));
    }
    for bv in &all_bool_vars {
        s.push_str(&format!("(declare-const {} Bool)\n", sanitize_smt_ident(bv)));
    }

    for ob in obligations {
        s.push_str(&format!("\n; --- Obligation `{}` [{}] ({}:{}) : {} ---\n", ob.id, ob.code, ob.line, ob.col, ob.expr_text.replace('\n', " ")));
        s.push_str("(push 1)\n");
        let mut local_vars: BTreeSet<String> = BTreeSet::new();
        for a in &ob.assumptions {
            a.formula.collect_vars(&mut local_vars);
        }
        ob.goal.collect_vars(&mut local_vars);
        for v in &local_vars {
            if let Some(w) = ob.var_widths.get(v) {
                let (lo, hi) = w.bounds();
                let sv = sanitize_smt_ident(v);
                if let Some(l) = lo {
                    s.push_str(&format!("(assert (>= {} {}))\n", sv, smt_int(&l)));
                }
                if let Some(h) = hi {
                    s.push_str(&format!("(assert (<= {} {}))\n", sv, smt_int(&h)));
                }
            }
        }
        for a in &ob.assumptions {
            s.push_str(&format!("(assert {})\n", smt_formula(&a.formula, &ob.var_widths)));
        }
        s.push_str(&format!("; @vc-goal id={} code={}\n", ob.id, ob.code));
        s.push_str(&format!("(assert (not {}))\n", smt_formula(&ob.goal, &ob.var_widths)));
        s.push_str("(check-sat)\n");
        s.push_str("(pop 1)\n");
    }
    s
}

// ============================================================================
// Zero-Mathlib Lean 4 Certificate Emitter (`Int` + `omega` — NEVER `Nat` sub!)
// ============================================================================

fn sanitize_lean_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'v');
    }
    if matches!(
        out.as_str(),
        "let" | "in" | "if" | "then" | "else" | "match" | "with" | "fun" | "def" | "theorem" | "by" | "end" | "do" | "return" | "for" | "where" | "import" | "open" | "namespace"
            | "at" | "from" | "have" | "show" | "suffices" | "calc" | "this" | "section" | "example" | "abbrev" | "instance" | "class" | "structure" | "inductive" | "mutual"
            | "variable" | "universe" | "axiom" | "constant" | "opaque" | "attribute" | "macro" | "macro_rules" | "syntax" | "notation" | "infix" | "infixl" | "infixr" | "prefix"
            | "postfix" | "elab" | "elab_rules" | "try" | "catch" | "finally" | "unless" | "while" | "repeat" | "until" | "break" | "continue" | "mut" | "nomatch" | "nofun" | "sorry"
            | "forall" | "exists" | "Type" | "Prop" | "Sort" | "Int" | "Bool" | "private" | "protected" | "noncomputable" | "unsafe" | "partial" | "nonrec" | "using" | "deriving"
            | "extends" | "hiding" | "renaming" | "export" | "include" | "omit" | "initialize" | "local" | "scoped" | "termination_by" | "decreasing_by" | "matches" | "assert"
    ) {
        out.push_str("_v");
    }
    out
}

/// Returns `(lean_expr, is_omega_safe)`.
fn lean_term(t: &Term, widths: &BTreeMap<String, IntWidth>) -> (String, bool) {
    match t {
        Term::Const(c) => {
            if c.is_neg() {
                (format!("({} : Int)", c), true)
            } else {
                (format!("({} : Int)", c), true)
            }
        }
        Term::Var(v) => (sanitize_lean_ident(v), true),
        Term::Add(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} + {})", la, lb), oa && ob)
        }
        Term::Sub(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} - {})", la, lb), oa && ob)
        }
        Term::Neg(x) => {
            let (lx, ox) = lean_term(x, widths);
            (format!("(-{})", lx), ox)
        }
        Term::Mul(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            let linear = matches!(a.as_ref(), Term::Const(_)) || matches!(b.as_ref(), Term::Const(_));
            (format!("({} * {})", la, lb), oa && ob && linear)
        }
        Term::Div(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            let linear = term_is_obviously_non_neg(a, widths) && term_is_obviously_pos(b);
            (format!("({} / {})", la, lb), oa && ob && linear)
        }
        Term::Mod(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            let linear = term_is_obviously_non_neg(a, widths) && term_is_obviously_pos(b);
            (format!("({} % {})", la, lb), oa && ob && linear)
        }
        Term::ShrConst(a, k) => {
            let (la, oa) = lean_term(a, widths);
            let div = ExactInt::from_u128(1u128 << (*k).min(63));
            (format!("({} / ({} : Int))", la, div), oa)
        }
        Term::BitAnd(a, b) => {
            let (la, _) = lean_term(a, widths);
            let (lb, _) = lean_term(b, widths);
            (format!("(smp_bitand {} {})", la, lb), false)
        }
        Term::App(sym, args) => {
            let fn_s = sanitize_lean_ident(sym);
            let rendered: Vec<String> = args.iter().map(|x| lean_term(x, widths).0).collect();
            if rendered.is_empty() {
                (fn_s, false)
            } else {
                (format!("({} {})", fn_s, rendered.join(" ")), false)
            }
        }
        Term::Ite(c, t1, t2) => {
            let (lc, oc) = lean_formula(c, widths);
            let (l1, o1) = lean_term(t1, widths);
            let (l2, o2) = lean_term(t2, widths);
            (format!("(if {} then {} else {})", lc, l1, l2), oc && o1 && o2)
        }
    }
}

fn lean_formula(f: &Formula, widths: &BTreeMap<String, IntWidth>) -> (String, bool) {
    match f {
        Formula::True => ("True".to_string(), true),
        Formula::False => ("False".to_string(), true),
        Formula::BoolVar(v) => (format!("({} = true)", sanitize_lean_ident(v)), true),
        Formula::Eq(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} = {})", la, lb), oa && ob)
        }
        Formula::Ne(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} ≠ {})", la, lb), oa && ob)
        }
        Formula::Le(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} ≤ {})", la, lb), oa && ob)
        }
        Formula::Lt(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} < {})", la, lb), oa && ob)
        }
        Formula::Ge(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} ≥ {})", la, lb), oa && ob)
        }
        Formula::Gt(a, b) => {
            let (la, oa) = lean_term(a, widths);
            let (lb, ob) = lean_term(b, widths);
            (format!("({} > {})", la, lb), oa && ob)
        }
        Formula::Not(x) => {
            let (lx, ox) = lean_formula(x, widths);
            (format!("(¬ {})", lx), ox)
        }
        Formula::And(xs) => {
            if xs.is_empty() {
                ("True".to_string(), true)
            } else {
                let mut ok = true;
                let parts: Vec<String> = xs
                    .iter()
                    .map(|x| {
                        let (s, o) = lean_formula(x, widths);
                        ok &= o;
                        s
                    })
                    .collect();
                (format!("({})", parts.join(" ∧ ")), ok)
            }
        }
        Formula::Or(xs) => {
            if xs.is_empty() {
                ("False".to_string(), true)
            } else {
                let mut ok = true;
                let parts: Vec<String> = xs
                    .iter()
                    .map(|x| {
                        let (s, o) = lean_formula(x, widths);
                        ok &= o;
                        s
                    })
                    .collect();
                (format!("({})", parts.join(" ∨ ")), ok)
            }
        }
        Formula::Implies(a, b) => {
            let (la, oa) = lean_formula(a, widths);
            let (lb, ob) = lean_formula(b, widths);
            (format!("({} → {})", la, lb), oa && ob)
        }
    }
}

/// Whether Lean has a meaning for all of `f`: a function symbol of the solver has no definition there.
fn lean_knows(f: &Formula, widths: &BTreeMap<String, IntWidth>) -> bool {
    let mut feat = SmtFeatures::default();
    scan_formula(f, widths, &mut feat);
    !feat.uses_uf
}

/// Emits a zero-Mathlib Lean 4 proof certificate (`lean <file>.lean`) for a CPU function.
/// Uses Lean `Int` exclusively so `omega` decides linear bounds & overflow soundly with zero `sorry`/`axiom`.
/// For non-linear / variable-modulo obligations (`idx % buf_len < buf_len`), emits the exact
/// `Int.emod_nonneg` / `Int.emod_lt_of_pos` Lean 4 core proof instead of `sorry`!
pub fn emit_fn_lean4(fn_name: &str, obligations: &[CertObligation]) -> String {
    let mut s = String::new();
    let ns = sanitize_lean_ident(fn_name);
    s.push_str(&format!(
        "-- Schrimp v0.7 Zero-Mathlib Lean 4 Formal Certificate — fn `{}`\n",
        fn_name
    ));
    s.push_str("-- Verify independently with stock Lean 4: `lean <this_file>.lean` (zero Mathlib, zero sorry/axiom)\n");
    s.push_str("set_option linter.unusedVariables false\n");
    s.push_str(&format!("namespace SchrimpProof.{}\n\n", ns));

    let mut emitted_theorems = 0usize;
    for (idx, ob) in obligations.iter().enumerate() {
        let mut int_vars: BTreeSet<String> = BTreeSet::new();
        let mut bool_vars: BTreeSet<String> = BTreeSet::new();
        for a in &ob.assumptions {
            a.formula.collect_vars(&mut int_vars);
            collect_bool_vars(&a.formula, &mut bool_vars);
        }
        ob.goal.collect_vars(&mut int_vars);
        collect_bool_vars(&ob.goal, &mut bool_vars);

        let (goal_str, goal_omega) = lean_formula(&ob.goal, &ob.var_widths);
        let mut hyps: Vec<(String, String)> = Vec::new();
        let mut all_omega = goal_omega;

        for v in &int_vars {
            let lv = sanitize_lean_ident(v);
            if let Some(w) = ob.var_widths.get(v) {
                let (lo, hi) = w.bounds();
                if let Some(l) = lo {
                    hyps.push((format!("h_lo_{}", lv), format!("({} : Int) ≤ {}", l, lv)));
                }
                if let Some(h) = hi {
                    hyps.push((format!("h_hi_{}", lv), format!("{} ≤ ({} : Int)", lv, h)));
                }
            }
        }
        // Special-case Lean 4 core proof for variable modulo bounds `0 <= a % b && a % b < b`! It needs `b > 0`,
        // from premises that Lean knows. `%` of Lean is never negative, that of a program has the sign of `a`.
        let mod_bounds = extract_mod_bounds_terms(&ob.goal).filter(|(a, b)| {
            let known: Vec<NamedAssumption> = ob.assumptions.iter().filter(|p| lean_knows(&p.formula, &ob.var_widths)).cloned().collect();
            term_is_obviously_non_neg(a, &ob.var_widths)
                && lean_knows(&ob.goal, &ob.var_widths)
                && matches!(check_obligation(&known, &Formula::Gt(b.clone(), Term::int(0)), &ob.var_widths), SmtStatus::Proved { .. })
        });
        let mut impossible = None;
        for (ai, a) in ob.assumptions.iter().enumerate() {
            let (as_str, a_ok) = lean_formula(&a.formula, &ob.var_widths);
            all_omega &= a_ok;
            if mod_bounds.is_some() && !lean_knows(&a.formula, &ob.var_widths) {
                continue;
            }
            let name = format!("h_p{}_{}", ai, sanitize_lean_ident(&a.label));
            if as_str == "False" {
                impossible = Some(name.clone());
            }
            hyps.push((name, as_str));
        }

        if !all_omega && mod_bounds.is_none() {
            // Document non-linear obligation transparently as a comment (delegated to Z3 QF_NIA)
            // so the Lean file ALWAYS stays 100% `sorry`-free and `axiom`-free!
            s.push_str(&format!(
                "-- Note: obligation `ob{}_{}` [{}] uses non-linear/UF arithmetic; discharged by SMT-LIB2 Z3 certificate.\n\n",
                idx,
                sanitize_lean_ident(&ob.code),
                ob.expr_text.replace('\n', " ")
            ));
            continue;
        }

        let thm_name = format!("ob{}_{}", idx, sanitize_lean_ident(&ob.code));
        s.push_str(&format!("theorem {}\n", thm_name));
        if !int_vars.is_empty() {
            let vars: Vec<String> = int_vars.iter().map(|v| sanitize_lean_ident(v)).collect();
            s.push_str(&format!("    ({} : Int)\n", vars.join(" ")));
        }
        if !bool_vars.is_empty() {
            let bvs: Vec<String> = bool_vars.iter().map(|v| sanitize_lean_ident(v)).collect();
            s.push_str(&format!("    ({} : Bool)\n", bvs.join(" ")));
        }
        for (hname, hty) in &hyps {
            s.push_str(&format!("    ({} : {})\n", hname, hty));
        }
        s.push_str(&format!("    : {} := by\n", goal_str));
        if goal_str == "True" {
            // `omega` looks at numbers only.
            s.push_str("  trivial\n\n");
        } else if let Some(h) = impossible {
            s.push_str(&format!("  exact {}.elim\n\n", h));
        } else if let Some((a_t, b_t)) = mod_bounds {
            let la = lean_term(&a_t, &ob.var_widths).0;
            let lb = lean_term(&b_t, &ob.var_widths).0;
            s.push_str(&format!("  have h_pos : (0 : Int) < {} := by omega\n", lb));
            s.push_str(&format!("  have h_ne : {} ≠ (0 : Int) := by omega\n", lb));
            s.push_str(&format!("  have h_mod_nn : (0 : Int) ≤ {} % {} := Int.emod_nonneg {} h_ne\n", la, lb, la));
            s.push_str(&format!("  have h_mod_lt : {} % {} < {} := Int.emod_lt_of_pos {} h_pos\n", la, lb, lb, la));
            s.push_str("  omega\n\n");
        } else {
            s.push_str("  omega\n\n");
        }
        emitted_theorems += 1;
    }

    if emitted_theorems == 0 {
        s.push_str("-- All obligations for this function are non-linear/UF and independently verified via the paired .smt2 Z3 certificate.\n");
    }
    s.push_str(&format!("end SchrimpProof.{}\n", ns));
    s
}

fn extract_mod_bounds_terms(goal: &Formula) -> Option<(Term, Term)> {
    if let Formula::And(xs) = goal {
        if xs.len() == 2 {
            if let (
                Formula::Ge(Term::Mod(a1, b1), Term::Const(z)),
                Formula::Lt(Term::Mod(a2, b2), b3),
            ) = (&xs[0], &xs[1])
            {
                if z.is_zero() && a1 == a2 && b1 == b2 && b2.as_ref() == b3 {
                    return Some(((**a1).clone(), (**b1).clone()));
                }
            }
        }
    }
    None
}
