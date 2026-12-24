//! Zero-dependency QF_UFLIA + Interval Mini-DPLL(T) SMT Engine with
//! Model-Based Theory Combination, Counterexample Minimization & Verification,
//! and optional external Z3 cross-checker (`--solver=builtin|z3|both`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::process::Command;

use crate::verify_arith::{ArithVar, ExactInt, ExactRat, Interval, Simplex, SimplexResult};
use crate::verify_euf::{EufResult, EufSolver, EufTermId};

// ============================================================================
// 1. Core Verification Term & Formula IR
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntWidth {
    U8,
    U16,
    U32,
    U64,
    Usize,
    I8,
    I16,
    I32,
    I64,
    Isize,
    MathInt, // Unbounded spec `int`
}

impl IntWidth {
    pub fn from_type_name(name: &str) -> Option<Self> {
        match name {
            "u8" => Some(Self::U8),
            "u16" => Some(Self::U16),
            "u32" => Some(Self::U32),
            "u64" => Some(Self::U64),
            "usize" => Some(Self::Usize),
            "i8" => Some(Self::I8),
            "i16" => Some(Self::I16),
            "i32" => Some(Self::I32),
            "i64" => Some(Self::I64),
            "isize" => Some(Self::Isize),
            "int" => Some(Self::MathInt),
            _ => None,
        }
    }

    /// A shift by less than this never traps, whatever the target: `usize` has 32 bits in wasm.
    pub fn shift_limit(self) -> u32 {
        match self {
            Self::U8 | Self::I8 => 8,
            Self::U16 | Self::I16 => 16,
            Self::U32 | Self::I32 | Self::Usize | Self::Isize => 32,
            Self::U64 | Self::I64 | Self::MathInt => 64,
        }
    }

    pub fn is_unsigned(self) -> bool {
        matches!(self, Self::U8 | Self::U16 | Self::U32 | Self::U64 | Self::Usize)
    }

    pub fn bounds(self) -> (Option<ExactInt>, Option<ExactInt>) {
        match self {
            Self::U8 => (Some(ExactInt::ZERO), Some(ExactInt::from_i64(255))),
            Self::U16 => (Some(ExactInt::ZERO), Some(ExactInt::from_i64(65535))),
            Self::U32 => (Some(ExactInt::ZERO), Some(ExactInt::from_i128(u32::MAX as i128))),
            Self::U64 | Self::Usize => (Some(ExactInt::ZERO), Some(ExactInt::from_i128(u64::MAX as i128))),
            Self::I8 => (Some(ExactInt::from_i64(-128)), Some(ExactInt::from_i64(127))),
            Self::I16 => (Some(ExactInt::from_i64(-32768)), Some(ExactInt::from_i64(32767))),
            Self::I32 => (Some(ExactInt::from_i64(i32::MIN as i64)), Some(ExactInt::from_i64(i32::MAX as i64))),
            Self::I64 | Self::Isize => (Some(ExactInt::from_i64(i64::MIN)), Some(ExactInt::from_i64(i64::MAX))),
            Self::MathInt => (None, None),
        }
    }

    pub fn interval(self) -> Interval {
        let (lo, hi) = self.bounds();
        Interval { lo, hi }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Term {
    Const(ExactInt),
    Var(String),
    Add(Box<Term>, Box<Term>),
    Sub(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
    /// Truncating integer division (toward zero, Rust/Schrimp semantics)
    Div(Box<Term>, Box<Term>),
    /// Truncating integer remainder (Rust/Schrimp semantics)
    Mod(Box<Term>, Box<Term>),
    Neg(Box<Term>),
    BitAnd(Box<Term>, Box<Term>),
    ShrConst(Box<Term>, u32),
    /// Uninterpreted function application: `len(xs)`, `opaque_fn(a, b)`, `select(a, i)`, `store(a, i, v)`
    App(String, Vec<Term>),
    Ite(Box<Formula>, Box<Term>, Box<Term>),
}

impl Term {
    pub fn int(n: i64) -> Self {
        Term::Const(ExactInt::from_i64(n))
    }
    pub fn var(s: impl Into<String>) -> Self {
        Term::Var(s.into())
    }
    pub fn len_of(arr: &str) -> Self {
        Term::Var(format!("{}_len", arr))
    }
    pub fn add(a: Term, b: Term) -> Self {
        Term::Add(Box::new(a), Box::new(b))
    }
    pub fn sub(a: Term, b: Term) -> Self {
        Term::Sub(Box::new(a), Box::new(b))
    }
    pub fn mul(a: Term, b: Term) -> Self {
        Term::Mul(Box::new(a), Box::new(b))
    }
    pub fn div(a: Term, b: Term) -> Self {
        Term::Div(Box::new(a), Box::new(b))
    }
    pub fn rem(a: Term, b: Term) -> Self {
        Term::Mod(Box::new(a), Box::new(b))
    }

    pub fn format_human(&self) -> String {
        match self {
            Term::Const(c) => c.to_string(),
            Term::Var(v) => v.clone(),
            Term::Add(a, b) => format!("({} + {})", a.format_human(), b.format_human()),
            Term::Sub(a, b) => format!("({} - {})", a.format_human(), b.format_human()),
            Term::Mul(a, b) => format!("({} * {})", a.format_human(), b.format_human()),
            Term::Div(a, b) => format!("({} / {})", a.format_human(), b.format_human()),
            Term::Mod(a, b) => format!("({} % {})", a.format_human(), b.format_human()),
            Term::Neg(x) => format!("(-{})", x.format_human()),
            Term::BitAnd(a, b) => format!("({} & {})", a.format_human(), b.format_human()),
            Term::ShrConst(a, k) => format!("shr({}, {})", a.format_human(), k),
            Term::App(f, args) => {
                let s: Vec<String> = args.iter().map(|x| x.format_human()).collect();
                format!("{}({})", f, s.join(", "))
            }
            Term::Ite(c, t, e) => format!("(if {} then {} else {})", c.format_human(), t.format_human(), e.format_human()),
        }
    }

    pub fn collect_vars(&self, out: &mut BTreeSet<String>) {
        match self {
            Term::Const(_) => {}
            Term::Var(v) => { out.insert(v.clone()); }
            Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b)
            | Term::Div(a, b) | Term::Mod(a, b) | Term::BitAnd(a, b) => {
                a.collect_vars(out);
                b.collect_vars(out);
            }
            Term::Neg(x) | Term::ShrConst(x, _) => x.collect_vars(out),
            Term::App(_, args) => {
                for a in args { a.collect_vars(out); }
            }
            Term::Ite(c, t, e) => {
                c.collect_vars(out);
                t.collect_vars(out);
                e.collect_vars(out);
            }
        }
    }

    pub fn eval(&self, env: &BTreeMap<String, ExactInt>) -> Option<ExactInt> {
        match self {
            Term::Const(c) => Some(c.clone()),
            Term::Var(v) => env.get(v).cloned(),
            Term::Add(a, b) => Some(a.eval(env)?.add(&b.eval(env)?)),
            Term::Sub(a, b) => Some(a.eval(env)?.sub(&b.eval(env)?)),
            Term::Mul(a, b) => Some(a.eval(env)?.mul(&b.eval(env)?)),
            Term::Div(a, b) => {
                let bv = b.eval(env)?;
                if bv.is_zero() { None } else { Some(a.eval(env)?.div_rem_trunc(&bv).0) }
            }
            Term::Mod(a, b) => {
                let bv = b.eval(env)?;
                if bv.is_zero() { None } else { Some(a.eval(env)?.div_rem_trunc(&bv).1) }
            }
            Term::Neg(x) => Some(x.eval(env)?.neg()),
            Term::BitAnd(a, b) => {
                let av = a.eval(env)?.to_i128()?;
                let bv = b.eval(env)?.to_i128()?;
                Some(ExactInt::from_i128(av & bv))
            }
            Term::ShrConst(a, k) => {
                let av = a.eval(env)?.to_i128()?;
                (*k < 64).then(|| ExactInt::from_i128(av >> k))
            }
            Term::Ite(c, t, e) => {
                if c.eval(env)? { t.eval(env) } else { e.eval(env) }
            }
            Term::App(_, _) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Formula {
    True,
    False,
    BoolVar(String),
    Eq(Term, Term),
    Ne(Term, Term),
    Le(Term, Term),
    Lt(Term, Term),
    Ge(Term, Term),
    Gt(Term, Term),
    Not(Box<Formula>),
    And(Vec<Formula>),
    Or(Vec<Formula>),
    Implies(Box<Formula>, Box<Formula>),
}

impl Formula {
    pub fn and_all(items: Vec<Formula>) -> Formula {
        let mut flat = Vec::new();
        for f in items {
            match f {
                Formula::True => {}
                Formula::False => return Formula::False,
                Formula::And(sub) => flat.extend(sub),
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => Formula::True,
            1 => flat.pop().unwrap(),
            _ => Formula::And(flat),
        }
    }

    pub fn or_all(items: Vec<Formula>) -> Formula {
        let mut flat = Vec::new();
        for f in items {
            match f {
                Formula::False => {}
                Formula::True => return Formula::True,
                Formula::Or(sub) => flat.extend(sub),
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => Formula::False,
            1 => flat.pop().unwrap(),
            _ => Formula::Or(flat),
        }
    }

    pub fn not(f: Formula) -> Formula {
        match f {
            Formula::True => Formula::False,
            Formula::False => Formula::True,
            Formula::Not(inner) => *inner,
            Formula::Eq(a, b) => Formula::Ne(a, b),
            Formula::Ne(a, b) => Formula::Eq(a, b),
            Formula::Le(a, b) => Formula::Gt(a, b),
            Formula::Lt(a, b) => Formula::Ge(a, b),
            Formula::Ge(a, b) => Formula::Lt(a, b),
            Formula::Gt(a, b) => Formula::Le(a, b),
            Formula::And(v) => Formula::or_all(v.into_iter().map(Formula::not).collect()),
            Formula::Or(v) => Formula::and_all(v.into_iter().map(Formula::not).collect()),
            Formula::Implies(a, b) => Formula::and_all(vec![*a, Formula::not(*b)]),
            other => Formula::Not(Box::new(other)),
        }
    }

    pub fn implies(a: Formula, b: Formula) -> Formula {
        Formula::or_all(vec![Formula::not(a), b])
    }

    pub fn format_human(&self) -> String {
        match self {
            Formula::True => "true".to_string(),
            Formula::False => "false".to_string(),
            Formula::BoolVar(v) => v.clone(),
            Formula::Eq(a, b) => format!("{} == {}", a.format_human(), b.format_human()),
            Formula::Ne(a, b) => format!("{} != {}", a.format_human(), b.format_human()),
            Formula::Le(a, b) => format!("{} <= {}", a.format_human(), b.format_human()),
            Formula::Lt(a, b) => format!("{} < {}", a.format_human(), b.format_human()),
            Formula::Ge(a, b) => format!("{} >= {}", a.format_human(), b.format_human()),
            Formula::Gt(a, b) => format!("{} > {}", a.format_human(), b.format_human()),
            Formula::Not(x) => format!("!({})", x.format_human()),
            Formula::And(xs) => {
                let s: Vec<String> = xs.iter().map(|f| f.format_human()).collect();
                format!("({})", s.join(" && "))
            }
            Formula::Or(xs) => {
                let s: Vec<String> = xs.iter().map(|f| f.format_human()).collect();
                format!("({})", s.join(" || "))
            }
            Formula::Implies(a, b) => format!("({} => {})", a.format_human(), b.format_human()),
        }
    }

    pub fn collect_vars(&self, out: &mut BTreeSet<String>) {
        match self {
            Formula::True | Formula::False | Formula::BoolVar(_) => {}
            Formula::Eq(a, b) | Formula::Ne(a, b) | Formula::Le(a, b)
            | Formula::Lt(a, b) | Formula::Ge(a, b) | Formula::Gt(a, b) => {
                a.collect_vars(out);
                b.collect_vars(out);
            }
            Formula::Not(x) => x.collect_vars(out),
            Formula::And(xs) | Formula::Or(xs) => {
                for x in xs { x.collect_vars(out); }
            }
            Formula::Implies(a, b) => {
                a.collect_vars(out);
                b.collect_vars(out);
            }
        }
    }

    pub fn eval(&self, env: &BTreeMap<String, ExactInt>) -> Option<bool> {
        match self {
            Formula::True => Some(true),
            Formula::False => Some(false),
            Formula::BoolVar(_) => None,
            Formula::Eq(a, b) => Some(a.eval(env)? == b.eval(env)?),
            Formula::Ne(a, b) => Some(a.eval(env)? != b.eval(env)?),
            Formula::Le(a, b) => Some(a.eval(env)? <= b.eval(env)?),
            Formula::Lt(a, b) => Some(a.eval(env)? < b.eval(env)?),
            Formula::Ge(a, b) => Some(a.eval(env)? >= b.eval(env)?),
            Formula::Gt(a, b) => Some(a.eval(env)? > b.eval(env)?),
            Formula::Not(x) => Some(!x.eval(env)?),
            Formula::And(xs) => {
                for x in xs {
                    if !x.eval(env)? { return Some(false); }
                }
                Some(true)
            }
            Formula::Or(xs) => {
                for x in xs {
                    if x.eval(env)? { return Some(true); }
                }
                Some(false)
            }
            Formula::Implies(a, b) => Some(!a.eval(env)? || b.eval(env)?),
        }
    }
}

// ============================================================================
// 2. Named Assumptions + Built-In QF_UFLIA + Interval DPLL(T) Solver
// ============================================================================

#[derive(Debug, Clone)]
pub struct NamedAssumption {
    pub label: String,
    pub formula: Formula,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmtStatus {
    /// Negated goal is UNSAT => theorem is PROVED!
    Proved { unsat_core: Vec<String>, solver: String },
    /// Negated goal is SAT => concrete counterexample found (or unproved)!
    Falsified { counterexample: BTreeMap<String, String>, verified_model: bool, solver: String },
    /// Non-linear or budget exceeded
    Unknown { reason: String, solver: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolverBackend {
    Builtin,
    Z3,
    Both,
}

/// Linearized expression `sum(coeff * var) + offset`
#[derive(Debug, Clone)]
struct LinExpr {
    terms: BTreeMap<ArithVar, ExactInt>,
    offset: ExactInt,
}

impl LinExpr {
    fn constant(c: ExactInt) -> Self {
        Self { terms: BTreeMap::new(), offset: c }
    }
    fn single(v: ArithVar) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(v, ExactInt::ONE);
        Self { terms, offset: ExactInt::ZERO }
    }
    fn add(&self, o: &Self) -> Self {
        let mut terms = self.terms.clone();
        for (&v, c) in &o.terms {
            let entry = terms.entry(v).or_insert_with(|| ExactInt::ZERO);
            *entry = entry.add(c);
            if entry.is_zero() {
                terms.remove(&v);
            }
        }
        Self { terms, offset: self.offset.add(&o.offset) }
    }
    fn neg(&self) -> Self {
        let terms = self.terms.iter().map(|(&v, c)| (v, c.neg())).collect();
        Self { terms, offset: self.offset.neg() }
    }
    fn sub(&self, o: &Self) -> Self {
        self.add(&o.neg())
    }
    fn scale(&self, k: &ExactInt) -> Self {
        if k.is_zero() {
            return Self::constant(ExactInt::ZERO);
        }
        let terms = self.terms.iter().map(|(&v, c)| (v, c.mul(k))).collect();
        Self { terms, offset: self.offset.mul(k) }
    }
    fn as_const(&self) -> Option<ExactInt> {
        if self.terms.is_empty() {
            Some(self.offset.clone())
        } else {
            None
        }
    }
}

fn is_app(t: &Term) -> bool {
    matches!(t, Term::App(..))
}

/// The name under which `TheoryCtx` keeps an application.
fn app_key(t: &Term) -> String {
    format!("@app:{}", t.format_human())
}

struct TheoryCtx {
    simplex: Simplex,
    euf: EufSolver,
    var_to_arith: HashMap<String, ArithVar>,
    arith_to_name: Vec<String>,
    /// Shared interface variables: `(arith_var, euf_term)` for Model-Based Theory Combination
    interface: Vec<(ArithVar, EufTermId)>,
    var_intervals: HashMap<String, Interval>,
    /// Variables provably `!= 0` (for signed/unsigned `div`/`mod` magnitude bounds!).
    nonzero_vars: BTreeSet<String>,
    /// Purified non-linear products `(key, a, b, reason)` for symbolic monotone cuts (`y < h => y*w + w <= h*w`).
    nonlinear_muls: Vec<(String, Term, Term, usize)>,
    /// Tracks which auxiliary purification axioms have already been emitted at level 0.
    purified_aux: BTreeSet<String>,
    /// Tracks whether any non-linear term was over-approximated (so we verify models before claiming Falsified)
    has_overapprox: bool,
    /// Maps reason_id -> assumption label
    reason_labels: Vec<String>,
    /// Pending auxiliary linear facts generated while purifying div/mod/ite/intervals
    aux_facts: Vec<(Formula, usize)>,
}

impl TheoryCtx {
    fn new(var_widths: &BTreeMap<String, IntWidth>) -> Self {
        let mut var_intervals = HashMap::new();
        for (name, w) in var_widths {
            var_intervals.insert(name.clone(), w.interval());
        }
        Self {
            simplex: Simplex::new(),
            euf: EufSolver::new(),
            var_to_arith: HashMap::new(),
            arith_to_name: Vec::new(),
            interface: Vec::new(),
            var_intervals,
            nonzero_vars: BTreeSet::new(),
            nonlinear_muls: Vec::new(),
            purified_aux: BTreeSet::new(),
            has_overapprox: false,
            reason_labels: Vec::new(),
            aux_facts: Vec::new(),
        }
    }

    /// Pre-purifies every subterm in a formula at decision level 0 so all
    /// div/mod/mul/ite/app auxiliary axioms live globally across all DPLL branches!
    fn prepurify_formula(&mut self, f: &Formula, reason: usize) {
        match f {
            Formula::True | Formula::False | Formula::BoolVar(_) => {}
            Formula::Eq(a, b) | Formula::Ne(a, b) | Formula::Le(a, b)
            | Formula::Lt(a, b) | Formula::Ge(a, b) | Formula::Gt(a, b) => {
                let _ = self.purify(a, reason);
                let _ = self.purify(b, reason);
            }
            Formula::Not(x) => self.prepurify_formula(x, reason),
            Formula::And(xs) | Formula::Or(xs) => {
                for x in xs { self.prepurify_formula(x, reason); }
            }
            Formula::Implies(a, b) => {
                self.prepurify_formula(a, reason);
                self.prepurify_formula(b, reason);
            }
        }
    }

    fn alloc_reason(&mut self, label: String) -> usize {
        let id = self.reason_labels.len();
        self.reason_labels.push(label);
        id
    }

    fn get_arith_var(&mut self, name: &str) -> ArithVar {
        if let Some(&v) = self.var_to_arith.get(name) {
            return v;
        }
        let v = self.simplex.new_var(true);
        self.var_to_arith.insert(name.to_string(), v);
        self.arith_to_name.push(name.to_string());
        let et = self.euf.intern_var(name);
        self.interface.push((v, et));
        v
    }

    fn term_is_nonzero(&self, t: &Term) -> bool {
        match t {
            Term::Const(c) => !c.is_zero(),
            Term::Var(v) => {
                if self.nonzero_vars.contains(v) {
                    return true;
                }
                if let Some(iv) = self.var_intervals.get(v) {
                    return iv.lo.as_ref().is_some_and(|l| l.is_pos())
                        || iv.hi.as_ref().is_some_and(|h| h.is_neg());
                }
                false
            }
            Term::Ite(cond, t1, t2) => match cond.as_ref() {
                Formula::Eq(a, Term::Const(c)) | Formula::Eq(Term::Const(c), a) if c.is_zero() => {
                    self.term_is_nonzero(t1) && t2.as_ref() == a
                }
                Formula::Ne(a, Term::Const(c)) | Formula::Ne(Term::Const(c), a) if c.is_zero() => {
                    t1.as_ref() == a && self.term_is_nonzero(t2)
                }
                _ => self.term_is_nonzero(t1) && self.term_is_nonzero(t2),
            },
            _ => {
                let iv = self.eval_interval(t);
                iv.lo.as_ref().is_some_and(|l| l.is_pos()) || iv.hi.as_ref().is_some_and(|h| h.is_neg())
            }
        }
    }

    fn eval_interval(&self, t: &Term) -> Interval {
        match t {
            Term::Const(c) => Interval::point(c.clone()),
            Term::Var(v) => self.var_intervals.get(v).cloned().unwrap_or_else(Interval::top),
            Term::Add(a, b) => self.eval_interval(a).add(&self.eval_interval(b)),
            Term::Sub(a, b) => self.eval_interval(a).sub(&self.eval_interval(b)),
            Term::Neg(x) => self.eval_interval(x).neg(),
            Term::Mul(a, b) => self.eval_interval(a).mul(&self.eval_interval(b)),
            Term::Div(a, b) => {
                let ia = self.eval_interval(a);
                let ib = self.eval_interval(b);
                let direct = ia.div_trunc(&ib);
                if direct.lo.is_some() && direct.hi.is_some() {
                    return direct;
                }
                // Sound nonzero signed/unsigned magnitude bound: `b != 0 => |a / b| <= |a|`!
                if self.term_is_nonzero(b) {
                    if let (Some(la), Some(ua)) = (&ia.lo, &ia.hi) {
                        let m = la.abs().max(ua.abs());
                        return Interval { lo: Some(m.neg()), hi: Some(m) };
                    }
                }
                direct
            }
            Term::Mod(a, b) => {
                let ia = self.eval_interval(a);
                let ib = self.eval_interval(b);
                let direct = ia.rem_trunc(&ib);
                if direct.lo.is_some() && direct.hi.is_some() {
                    return direct;
                }
                // Sound nonzero signed/unsigned remainder bound: `b != 0 => |a % b| < |b|`
                // and for `a >= 0` in truncating `%`, `0 <= a % b < |b|`!
                if self.term_is_nonzero(b) {
                    if let (Some(lb), Some(ub)) = (&ib.lo, &ib.hi) {
                        let max_b = lb.abs().max(ub.abs());
                        if max_b.is_pos() {
                            let bm1 = max_b.sub(&ExactInt::ONE);
                            if ia.lo.as_ref().is_some_and(|l| !l.is_neg()) {
                                return Interval { lo: Some(ExactInt::ZERO), hi: Some(bm1) };
                            }
                            return Interval { lo: Some(bm1.neg()), hi: Some(bm1) };
                        }
                    }
                }
                direct
            }
            Term::BitAnd(a, b) => {
                let ia = self.eval_interval(a);
                let ib = self.eval_interval(b);
                let direct = ia.bitand(&ib);
                if direct.lo.is_some() && direct.hi.is_some() {
                    return direct;
                }
                // Non-negative constant mask clears sign bit: `0 <= (x & mask) <= mask`!
                if ib.lo.as_ref().is_some_and(|l| !l.is_neg()) {
                    if let Some(m) = ib.hi {
                        return Interval { lo: Some(ExactInt::ZERO), hi: Some(m) };
                    }
                }
                if ia.lo.as_ref().is_some_and(|l| !l.is_neg()) {
                    if let Some(m) = ia.hi {
                        return Interval { lo: Some(ExactInt::ZERO), hi: Some(m) };
                    }
                }
                direct
            }
            Term::ShrConst(a, k) => self.eval_interval(a).shr_const(*k),
            Term::App(sym, _) => {
                let known = self.var_intervals.get(&app_key(t)).cloned().unwrap_or_else(Interval::top);
                if sym == "len" { known.intersect(&Interval::non_neg()) } else { known }
            }
            Term::Ite(cond, t1, t2) => {
                let i1 = self.eval_interval(t1);
                let i2 = self.eval_interval(t2);
                // Exact interval tightening for `min(a, b) = ite(a <= b, a, b)` and `max(a, b) = ite(a >= b, a, b)`!
                match cond.as_ref() {
                    Formula::Le(a, b) | Formula::Lt(a, b) if a == t1.as_ref() && b == t2.as_ref() => {
                        let lo = match (i1.lo, i2.lo) { (Some(x), Some(y)) => Some(x.min(y)), _ => None };
                        let hi = match (i1.hi, i2.hi) {
                            (Some(x), Some(y)) => Some(x.min(y)),
                            (Some(x), None) | (None, Some(x)) => Some(x),
                            (None, None) => None,
                        };
                        return Interval { lo, hi };
                    }
                    Formula::Ge(a, b) | Formula::Gt(a, b) if a == t1.as_ref() && b == t2.as_ref() => {
                        let lo = match (i1.lo, i2.lo) {
                            (Some(x), Some(y)) => Some(x.max(y)),
                            (Some(x), None) | (None, Some(x)) => Some(x),
                            (None, None) => None,
                        };
                        let hi = match (i1.hi, i2.hi) { (Some(x), Some(y)) => Some(x.max(y)), _ => None };
                        return Interval { lo, hi };
                    }
                    _ => {}
                }
                let lo = match (i1.lo, i2.lo) { (Some(a), Some(b)) => Some(a.min(b)), _ => None };
                let hi = match (i1.hi, i2.hi) { (Some(a), Some(b)) => Some(a.max(b)), _ => None };
                Interval { lo, hi }
            }
        }
    }

    /// Tightens `var_intervals` from top-level conjunctive bounds (fast 4-pass fixpoint).
    fn tighten_intervals_from_facts(&mut self, facts: &[NamedAssumption]) {
        for _ in 0..4 {
            let mut changed = false;
            for f in facts {
                changed |= self.tighten_one_formula(&f.formula);
            }
            if !changed {
                break;
            }
        }
    }

    fn tighten_one_formula(&mut self, f: &Formula) -> bool {
        // A bound of an application, such as an element of a slice, is kept under its key.
        let named = |t: &Term| if matches!(t, Term::App(..)) { Term::Var(app_key(t)) } else { t.clone() };
        match f {
            Formula::Le(a, b) if is_app(a) || is_app(b) => return self.tighten_one_formula(&Formula::Le(named(a), named(b))),
            Formula::Lt(a, b) if is_app(a) || is_app(b) => return self.tighten_one_formula(&Formula::Lt(named(a), named(b))),
            Formula::Ge(a, b) if is_app(a) || is_app(b) => return self.tighten_one_formula(&Formula::Ge(named(a), named(b))),
            Formula::Gt(a, b) if is_app(a) || is_app(b) => return self.tighten_one_formula(&Formula::Gt(named(a), named(b))),
            Formula::Eq(a, b) if is_app(a) || is_app(b) => return self.tighten_one_formula(&Formula::Eq(named(a), named(b))),
            _ => {}
        }
        match f {
            Formula::And(xs) => {
                let mut ch = false;
                for x in xs {
                    ch |= self.tighten_one_formula(x);
                }
                ch
            }
            Formula::Le(Term::Var(v), rhs) => {
                if let Some(hi) = self.eval_interval(rhs).hi {
                    return self.intersect_var_interval(v, Interval { lo: None, hi: Some(hi) });
                }
                false
            }
            Formula::Lt(Term::Var(v), rhs) => {
                if let Some(hi) = self.eval_interval(rhs).hi {
                    return self.intersect_var_interval(v, Interval { lo: None, hi: Some(hi.sub(&ExactInt::ONE)) });
                }
                false
            }
            Formula::Ge(Term::Var(v), rhs) => {
                if let Some(lo) = self.eval_interval(rhs).lo {
                    return self.intersect_var_interval(v, Interval { lo: Some(lo), hi: None });
                }
                false
            }
            Formula::Gt(Term::Var(v), rhs) => {
                if let Some(lo) = self.eval_interval(rhs).lo {
                    return self.intersect_var_interval(v, Interval { lo: Some(lo.add(&ExactInt::ONE)), hi: None });
                }
                false
            }
            Formula::Le(lhs, Term::Var(v)) => {
                if let Some(lo) = self.eval_interval(lhs).lo {
                    return self.intersect_var_interval(v, Interval { lo: Some(lo), hi: None });
                }
                false
            }
            Formula::Lt(lhs, Term::Var(v)) => {
                if let Some(lo) = self.eval_interval(lhs).lo {
                    return self.intersect_var_interval(v, Interval { lo: Some(lo.add(&ExactInt::ONE)), hi: None });
                }
                false
            }
            Formula::Eq(Term::Var(v), rhs) | Formula::Eq(rhs, Term::Var(v)) => {
                let mut changed = false;
                if self.term_is_nonzero(rhs) {
                    changed |= self.nonzero_vars.insert(v.clone());
                }
                let iv = self.eval_interval(rhs);
                changed |= self.intersect_var_interval(v, iv);
                changed
            }
            Formula::Ne(Term::Var(v), Term::Const(c)) | Formula::Ne(Term::Const(c), Term::Var(v)) => {
                let cur = self.var_intervals.get(v).cloned().unwrap_or_else(Interval::top);
                let mut changed = false;
                if c.is_zero() {
                    changed |= self.nonzero_vars.insert(v.clone());
                }
                if cur.lo.as_ref() == Some(c) {
                    changed |= self.intersect_var_interval(v, Interval { lo: Some(c.add(&ExactInt::ONE)), hi: None });
                }
                if cur.hi.as_ref() == Some(c) {
                    changed |= self.intersect_var_interval(v, Interval { lo: None, hi: Some(c.sub(&ExactInt::ONE)) });
                }
                changed
            }
            _ => false,
        }
    }

    fn intersect_var_interval(&mut self, v: &str, iv: Interval) -> bool {
        let cur = self.var_intervals.get(v).cloned().unwrap_or_else(Interval::top);
        let next = cur.intersect(&iv);
        if next != cur {
            self.var_intervals.insert(v.to_string(), next);
            true
        } else {
            false
        }
    }

    fn lower_euf_term(&mut self, t: &Term) -> EufTermId {
        match t {
            Term::Var(v) => self.euf.intern_var(v),
            Term::Const(c) => self.euf.intern_var(&format!("#{}", c)),
            Term::Add(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__add", vec![ea, eb])
            }
            Term::Sub(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__sub", vec![ea, eb])
            }
            Term::Mul(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__mul", vec![ea, eb])
            }
            Term::Div(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__div", vec![ea, eb])
            }
            Term::Mod(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__mod", vec![ea, eb])
            }
            Term::Neg(x) => {
                let ex = self.lower_euf_term(x);
                self.euf.intern_app("__neg", vec![ex])
            }
            Term::BitAnd(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                self.euf.intern_app("__bitand", vec![ea, eb])
            }
            Term::ShrConst(a, k) => {
                let ea = self.lower_euf_term(a);
                let ek = self.euf.intern_var(&format!("#{}", k));
                self.euf.intern_app("__shr", vec![ea, ek])
            }
            Term::App(sym, args) => {
                let eargs: Vec<EufTermId> = args.iter().map(|a| self.lower_euf_term(a)).collect();
                self.euf.intern_app(sym, eargs)
            }
            other => {
                let name = format!("@t:{}", other.format_human());
                self.euf.intern_var(&name)
            }
        }
    }

    /// Purifies a `Term` into a linear expression over `ArithVar`s, introducing
    /// fresh interface variables + exact linear/interval axioms for `div`/`mod`/`mul`/`app`.
    fn purify(&mut self, t: &Term, reason: usize) -> LinExpr {
        match t {
            Term::Const(c) => LinExpr::constant(c.clone()),
            Term::Var(v) => LinExpr::single(self.get_arith_var(v)),
            Term::Add(a, b) => {
                let la = self.purify(a, reason);
                let lb = self.purify(b, reason);
                la.add(&lb)
            }
            Term::Sub(a, b) => {
                let la = self.purify(a, reason);
                let lb = self.purify(b, reason);
                la.sub(&lb)
            }
            Term::Neg(x) => self.purify(x, reason).neg(),
            Term::Mul(a, b) => {
                let la = self.purify(a, reason);
                let lb = self.purify(b, reason);
                if let Some(c) = la.as_const() {
                    return lb.scale(&c);
                }
                if let Some(c) = lb.as_const() {
                    return la.scale(&c);
                }
                // Non-linear multiplication: create interface variable bounded by Interval::mul
                // + exact sound McCormick bilinear linear envelope cuts!
                self.has_overapprox = true;
                let key = format!("@mul:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let et = self.lower_euf_term(t);
                    let et_var = self.euf.intern_var(&key);
                    let _ = self.euf.merge(et, et_var, usize::MAX);
                    self.nonlinear_muls.push((key.clone(), (**a).clone(), (**b).clone(), reason));
                    let iv = self.eval_interval(t);
                    self.var_intervals.insert(key.clone(), iv.clone());
                    if let Some(lo) = iv.lo {
                        self.aux_facts.push((Formula::Ge(Term::Var(key.clone()), Term::Const(lo)), reason));
                    }
                    if let Some(hi) = iv.hi {
                        self.aux_facts.push((Formula::Le(Term::Var(key.clone()), Term::Const(hi)), reason));
                    }
                    // Sound McCormick linear envelope cuts for `p = a * b`:
                    //   When b >= 0 and a in [la, ua]: la * b <= p <= ua * b
                    //   When a >= 0 and b in [lb, ub]: lb * a <= p <= ub * a
                    //   And general corner cuts when all 4 bounds exist!
                    let iv_a = self.eval_interval(a);
                    let iv_b = self.eval_interval(b);
                    let p_var = Term::Var(key.clone());
                    let a_nonneg = iv_a.lo.as_ref().is_some_and(|l| !l.is_neg());
                    let b_nonneg = iv_b.lo.as_ref().is_some_and(|l| !l.is_neg());
                    if b_nonneg {
                        if let Some(la) = &iv_a.lo {
                            self.aux_facts.push((
                                Formula::Ge(p_var.clone(), Term::mul(Term::Const(la.clone()), (**b).clone())),
                                reason,
                            ));
                        }
                        if let Some(ua) = &iv_a.hi {
                            self.aux_facts.push((
                                Formula::Le(p_var.clone(), Term::mul(Term::Const(ua.clone()), (**b).clone())),
                                reason,
                            ));
                        }
                    }
                    if a_nonneg {
                        if let Some(lb) = &iv_b.lo {
                            self.aux_facts.push((
                                Formula::Ge(p_var.clone(), Term::mul(Term::Const(lb.clone()), (**a).clone())),
                                reason,
                            ));
                        }
                        if let Some(ub) = &iv_b.hi {
                            self.aux_facts.push((
                                Formula::Le(p_var.clone(), Term::mul(Term::Const(ub.clone()), (**a).clone())),
                                reason,
                            ));
                        }
                    }
                }
                LinExpr::single(av)
            }
            Term::Div(a, b) => {
                let lb = self.purify(b, reason);
                let key = format!("@div:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let et = self.lower_euf_term(t);
                    let et_var = self.euf.intern_var(&key);
                    let _ = self.euf.merge(et, et_var, usize::MAX);
                    if let Some(k) = lb.as_const() {
                        if k.is_pos() {
                            // Exact linear encoding for non-negative `a / k`:
                            //   0 <= a - k*q <= k - 1   (when a >= 0)
                            // General truncating encoding when a may be negative:
                            //   if a >= 0: k*q <= a && a <= k*q + (k - 1)
                            //   else:      k*q - (k - 1) <= a && a <= k*q
                            let iv_a = self.eval_interval(a);
                            let q_var = Term::Var(key.clone());
                            let kq = Term::mul(Term::Const(k.clone()), q_var.clone());
                            let km1 = Term::Const(k.sub(&ExactInt::ONE));
                            if iv_a.lo.as_ref().is_some_and(|l| !l.is_neg()) {
                                self.aux_facts.push((Formula::Le(kq.clone(), (**a).clone()), reason));
                                self.aux_facts.push((Formula::Le((**a).clone(), Term::add(kq, km1)), reason));
                            } else {
                                let pos_case = Formula::and_all(vec![
                                    Formula::Ge((**a).clone(), Term::int(0)),
                                    Formula::Le(kq.clone(), (**a).clone()),
                                    Formula::Le((**a).clone(), Term::add(kq.clone(), km1.clone())),
                                ]);
                                let neg_case = Formula::and_all(vec![
                                    Formula::Lt((**a).clone(), Term::int(0)),
                                    Formula::Le(Term::sub(kq.clone(), km1), (**a).clone()),
                                    Formula::Le((**a).clone(), kq),
                                ]);
                                self.aux_facts.push((Formula::or_all(vec![pos_case, neg_case]), reason));
                            }
                        } else {
                            self.has_overapprox = true;
                        }
                    } else {
                        // Non-constant divisor: inject interval + `a >= 0 && b >= 1 => 0 <= q <= a`
                        self.has_overapprox = true;
                        let iv = self.eval_interval(t);
                        self.var_intervals.insert(key.clone(), iv.clone());
                        if let Some(lo) = iv.lo {
                            self.aux_facts.push((Formula::Ge(Term::Var(key.clone()), Term::Const(lo)), reason));
                        }
                        if let Some(hi) = iv.hi {
                            self.aux_facts.push((Formula::Le(Term::Var(key.clone()), Term::Const(hi)), reason));
                        }
                        let iv_a = self.eval_interval(a);
                        let iv_b = self.eval_interval(b);
                        if iv_a.lo.as_ref().is_some_and(|l| !l.is_neg())
                            && iv_b.lo.as_ref().is_some_and(|l| l.is_pos())
                        {
                            self.aux_facts.push((Formula::Ge(Term::Var(key.clone()), Term::int(0)), reason));
                            self.aux_facts.push((Formula::Le(Term::Var(key.clone()), (**a).clone()), reason));
                        }
                    }
                }
                LinExpr::single(av)
            }
            Term::Mod(a, b) => {
                let key = format!("@mod:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let et = self.lower_euf_term(t);
                    let et_var = self.euf.intern_var(&key);
                    let _ = self.euf.merge(et, et_var, usize::MAX);
                    let r_var = Term::Var(key.clone());
                    let iv_a = self.eval_interval(a);
                    let lb = self.purify(b, reason);
                    if let Some(k) = lb.as_const() {
                        if k.is_pos() {
                            // Exact linear `a = k*q + r`. The facts about `q` give `r` the sign of `a`.
                            let natural = iv_a.lo.as_ref().is_some_and(|l| !l.is_neg());
                            let least = if natural { ExactInt::ZERO } else { ExactInt::ONE.sub(&k) };
                            let q_term = Term::div((**a).clone(), (**b).clone());
                            let _ = self.purify(&q_term, reason);
                            let q_key = format!("@div:{}", q_term.format_human());
                            self.aux_facts.push((
                                Formula::Eq((**a).clone(), Term::add(Term::mul(Term::Const(k.clone()), Term::Var(q_key)), r_var.clone())),
                                reason,
                            ));
                            self.aux_facts.push((Formula::Ge(r_var.clone(), Term::Const(least)), reason));
                            self.aux_facts.push((Formula::Lt(r_var, Term::Const(k)), reason));
                        } else {
                            self.has_overapprox = true;
                        }
                    } else {
                        // Variable divisor: sound ring-buffer axiom `a >= 0 && b > 0 => 0 <= a % b < b`
                        // + nonzero signed/unsigned magnitude bounds from `eval_interval(t)`!
                        self.has_overapprox = true;
                        let iv = self.eval_interval(t);
                        self.var_intervals.insert(key.clone(), iv.clone());
                        if let Some(lo) = iv.lo {
                            self.aux_facts.push((Formula::Ge(r_var.clone(), Term::Const(lo)), reason));
                        }
                        if let Some(hi) = iv.hi {
                            self.aux_facts.push((Formula::Le(r_var.clone(), Term::Const(hi)), reason));
                        }
                        self.aux_facts.push((
                            Formula::implies(
                                Formula::and_all(vec![
                                    Formula::Ge((**a).clone(), Term::int(0)),
                                    Formula::Gt((**b).clone(), Term::int(0)),
                                ]),
                                Formula::and_all(vec![
                                    Formula::Ge(r_var.clone(), Term::int(0)),
                                    Formula::Lt(r_var, (**b).clone()),
                                ]),
                            ),
                            reason,
                        ));
                    }
                }
                LinExpr::single(av)
            }
            Term::BitAnd(a, b) => {
                let la = self.purify(a, reason);
                let lb = self.purify(b, reason);
                // Exact constant zero mask: `x & 0 == 0` with zero over-approximation!
                if la.as_const().is_some_and(|c| c.is_zero()) || lb.as_const().is_some_and(|c| c.is_zero()) {
                    return LinExpr::constant(ExactInt::ZERO);
                }
                self.has_overapprox = true;
                let key = format!("@bit:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let iv = self.eval_interval(t);
                    self.var_intervals.insert(key.clone(), iv.clone());
                    if let Some(lo) = iv.lo {
                        self.aux_facts.push((Formula::Ge(Term::Var(key.clone()), Term::Const(lo)), reason));
                    }
                    if let Some(hi) = iv.hi {
                        self.aux_facts.push((Formula::Le(Term::Var(key.clone()), Term::Const(hi)), reason));
                    }
                    // `&` only takes bits away from a number that is not negative.
                    for x in [a, b] {
                        if self.eval_interval(x).lo.is_some_and(|l| !l.is_neg()) {
                            self.aux_facts.push((Formula::Le(Term::Var(key.clone()), (**x).clone()), reason));
                        }
                    }
                }
                LinExpr::single(av)
            }
            Term::ShrConst(a, k) => {
                let key = format!("@bit:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let _ = self.purify(a, reason);
                    let iv = self.eval_interval(t);
                    self.var_intervals.insert(key.clone(), iv);
                    // `2^k * q <= a < 2^k * (q + 1)`, also when `a` is negative.
                    let unit = ExactInt::from_u128(1u128 << (*k).min(63));
                    let q = Term::mul(Term::Const(unit.clone()), Term::Var(key.clone()));
                    self.aux_facts.push((Formula::Le(q.clone(), (**a).clone()), reason));
                    self.aux_facts.push((Formula::Lt((**a).clone(), Term::add(q, Term::Const(unit))), reason));
                }
                LinExpr::single(av)
            }
            Term::App(sym, args) => {
                let key = app_key(t);
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let et = self.lower_euf_term(t);
                    let et_var = self.euf.intern_var(&key);
                    let _ = self.euf.merge(et, et_var, usize::MAX);
                    if sym == "len" {
                        self.aux_facts.push((Formula::Ge(Term::Var(key.clone()), Term::int(0)), reason));
                    }
                    // Also purify arguments so interface vars exist in Simplex & EUF
                    for a in args {
                        let _ = self.purify(a, reason);
                    }
                }
                LinExpr::single(av)
            }
            Term::Ite(cond, then_t, else_t) => {
                let key = format!("@ite:{}", t.format_human());
                let av = self.get_arith_var(&key);
                if self.purified_aux.insert(key.clone()) {
                    let iv = Term::Var(key.clone());
                    let b1 = Formula::and_all(vec![(**cond).clone(), Formula::Eq(iv.clone(), (**then_t).clone())]);
                    let b2 = Formula::and_all(vec![Formula::not((**cond).clone()), Formula::Eq(iv, (**else_t).clone())]);
                    self.aux_facts.push((Formula::or_all(vec![b1, b2]), reason));
                }
                LinExpr::single(av)
            }
        }
    }

    fn assert_atom(&mut self, f: &Formula, reason: usize) -> SimplexResult {
        match f {
            Formula::True => SimplexResult::Sat,
            Formula::False => SimplexResult::Unsat(vec![reason]),
            Formula::BoolVar(_) => SimplexResult::Sat,
            Formula::Le(a, b) => {
                let d = self.purify(a, reason).sub(&self.purify(b, reason));
                // d.terms + d.offset <= 0  <=>  d.terms <= -d.offset
                self.simplex.assert_le(d.terms.into_iter().collect(), d.offset.neg(), reason)
            }
            Formula::Lt(a, b) => {
                // Over integers: a < b <=> a - b <= -1
                let d = self.purify(a, reason).sub(&self.purify(b, reason));
                self.simplex.assert_le(d.terms.into_iter().collect(), d.offset.neg().sub(&ExactInt::ONE), reason)
            }
            Formula::Ge(a, b) => self.assert_atom(&Formula::Le(b.clone(), a.clone()), reason),
            Formula::Gt(a, b) => self.assert_atom(&Formula::Lt(b.clone(), a.clone()), reason),
            Formula::Eq(a, b) => {
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                if let EufResult::Conflict(c) = self.euf.merge(ea, eb, reason) {
                    return SimplexResult::Unsat(c);
                }
                let d = self.purify(a, reason).sub(&self.purify(b, reason));
                self.simplex.assert_eq(d.terms.into_iter().collect(), d.offset.neg(), reason)
            }
            Formula::Ne(a, b) => {
                // Handled by DPLL split `(a < b) || (b < a)` + EUF diseq
                let ea = self.lower_euf_term(a);
                let eb = self.lower_euf_term(b);
                if let EufResult::Conflict(c) = self.euf.assert_diseq(ea, eb, reason) {
                    return SimplexResult::Unsat(c);
                }
                SimplexResult::Sat
            }
            _ => SimplexResult::Sat,
        }
    }

    /// Nelson-Oppen EUF -> LIA equality propagation:
    /// Whenever EUF congruence proves two interface terms equal (`find(et0) == find(et1)`),
    /// assert `av0 - av1 == 0` into Simplex (with exact EUF explanation).
    fn propagate_euf_to_simplex(&mut self) -> SimplexResult {
        let mut by_euf_root: HashMap<EufTermId, Vec<(ArithVar, EufTermId)>> = HashMap::new();
        for &(av, et) in &self.interface {
            let root = self.euf.find(et);
            by_euf_root.entry(root).or_default().push((av, et));
        }
        let mut eqs: Vec<(ArithVar, ArithVar, usize)> = Vec::new();
        for (_, group) in by_euf_root {
            if group.len() < 2 {
                continue;
            }
            let (av0, et0) = group[0];
            for &(av1, et1) in &group[1..] {
                if av0 != av1 {
                    let expl = self.euf.explain(et0, et1);
                    let r = expl.first().copied().unwrap_or(usize::MAX);
                    eqs.push((av0, av1, r));
                }
            }
        }
        for (av0, av1, r) in eqs {
            match self.simplex.assert_eq(
                vec![(av0, ExactInt::ONE), (av1, ExactInt::from_i64(-1))],
                ExactInt::ZERO,
                r,
            ) {
                SimplexResult::Sat => {}
                other => return other,
            }
        }
        SimplexResult::Sat
    }

    /// Model-Based Theory Combination (EUF <-> LIA) once Simplex reports SAT!
    fn check_combined(&mut self) -> Result<bool, Vec<usize>> {
        match self.propagate_euf_to_simplex() {
            SimplexResult::Unsat(core) => return Err(core),
            SimplexResult::Unknown => return Ok(false),
            SimplexResult::Sat => {}
        }
        match self.simplex.check_lia(64) {
            SimplexResult::Unsat(core) => return Err(core),
            SimplexResult::Unknown => return Ok(false), // budget exceeded
            SimplexResult::Sat => {}
        }

        // Group interface vars that have identical Simplex integer values and test speculative EUF merge
        let mut by_val: HashMap<ExactInt, Vec<(ArithVar, EufTermId)>> = HashMap::new();
        for &(av, et) in &self.interface {
            let v = self.simplex.val(av);
            if v.is_int() {
                by_val.entry(v.num.clone()).or_default().push((av, et));
            }
        }

        self.euf.push();
        let mut euf_ok = true;
        for (_, group) in by_val {
            if group.len() < 2 {
                continue;
            }
            let base = group[0].1;
            for &(_, other) in &group[1..] {
                if !self.euf.are_equal(base, other) {
                    if let EufResult::Conflict(_) = self.euf.merge(base, other, usize::MAX) {
                        euf_ok = false;
                        break;
                    }
                }
            }
            if !euf_ok {
                break;
            }
        }
        self.euf.pop();

        // If EUF conflicted on speculative equalities, we conservatively treat as Unknown
        // (full arrangement splitting happens if needed, or Z3 fallback discharges it).
        Ok(euf_ok)
    }

    fn extract_model(&self) -> BTreeMap<String, ExactInt> {
        let mut m = BTreeMap::new();
        for (name, &av) in &self.var_to_arith {
            if !name.starts_with('@') {
                let r = self.simplex.val(av);
                m.insert(name.clone(), r.floor());
            }
        }
        m
    }
}

/// Solves `(assumptions /\ !goal)`:
/// - `Proved` iff unsatisfiable (valid theorem!)
/// - `Falsified` iff satisfiable with a concrete counterexample
/// - `Unknown` if non-linear over-approximation prevented conclusive proof/refutation
pub fn check_obligation(
    assumptions: &[NamedAssumption],
    goal: &Formula,
    var_widths: &BTreeMap<String, IntWidth>,
) -> SmtStatus {
    let mut ctx = TheoryCtx::new(var_widths);

    // Quick pass 1: pure interval contradiction check for trivial OVF/DIV/bounds!
    let mut all_conj: Vec<NamedAssumption> = assumptions.to_vec();
    all_conj.push(NamedAssumption {
        label: "__negated_goal".to_string(),
        formula: Formula::not(goal.clone()),
    });
    ctx.tighten_intervals_from_facts(&all_conj);

    // Check if any variable interval became empty (instant <10us proof!)
    for (v, iv) in &ctx.var_intervals {
        if iv.is_empty() {
            return SmtStatus::Proved {
                unsat_core: vec![format!("interval_conflict({})", v)],
                solver: "builtin_interval".to_string(),
            };
        }
    }

    // Equisatisfiable Cone-of-Influence SSA def slicing: drop single-use SSA definitions
    // (like unused `store_ops_*` / `phi_*` / `let_*`) whose LHS never appears in `goal` or any
    // other kept assumption! Zero soundness loss, cuts unrelated branch/array clutter dramatically.
    let mut active: Vec<bool> = vec![true; assumptions.len()];
    loop {
        let mut ref_counts: HashMap<String, usize> = HashMap::new();
        let mut gv = BTreeSet::new();
        goal.collect_vars(&mut gv);
        for v in gv {
            *ref_counts.entry(v).or_insert(0) += 2; // pinned by goal
        }
        for (i, a) in assumptions.iter().enumerate() {
            if !active[i] { continue; }
            let mut av = BTreeSet::new();
            a.formula.collect_vars(&mut av);
            for v in av {
                *ref_counts.entry(v).or_insert(0) += 1;
            }
        }
        let mut dropped_any = false;
        for (i, a) in assumptions.iter().enumerate() {
            if !active[i] { continue; }
            if let Formula::Eq(Term::Var(lhs), rhs) = &a.formula {
                // Only drop pure single-use definitions when `lhs` is unconstrained elsewhere
                // (never in `goal`, never in another assumption, and not self-referential).
                let mut rhs_v = BTreeSet::new();
                rhs.collect_vars(&mut rhs_v);
                if !rhs_v.contains(lhs) && ref_counts.get(lhs).copied().unwrap_or(0) == 1 && !var_widths.contains_key(lhs) {
                    active[i] = false;
                    dropped_any = true;
                }
            }
        }
        if !dropped_any { break; }
    }

    // Seed type width bounds into assumptions so Simplex knows unsigned/signed ranges!
    let mut work_items: Vec<(Formula, usize)> = Vec::new();
    for (v, w) in var_widths {
        let (lo, hi) = w.bounds();
        let r = ctx.alloc_reason(format!("ty_{}", v));
        if let Some(l) = lo {
            work_items.push((Formula::Ge(Term::Var(v.clone()), Term::Const(l)), r));
        }
        if let Some(h) = hi {
            work_items.push((Formula::Le(Term::Var(v.clone()), Term::Const(h)), r));
        }
    }
    for (i, a) in assumptions.iter().enumerate() {
        if !active[i] { continue; }
        let r = ctx.alloc_reason(a.label.clone());
        work_items.push((a.formula.clone(), r));
    }
    let goal_r = ctx.alloc_reason("__negated_goal".to_string());
    work_items.push((Formula::not(goal.clone()), goal_r));

    // Pre-purify all subterms at root level so div/mod/mul/ite/app axioms hold in every DPLL branch!
    let mut idx_pre = 0usize;
    while idx_pre < work_items.len() {
        let (f, r) = work_items[idx_pre].clone();
        ctx.prepurify_formula(&f, r);
        while let Some(aux) = ctx.aux_facts.pop() {
            work_items.push(aux);
        }
        idx_pre += 1;
    }

    // Symbolic Monotone Product Cuts for pairs of non-linear products sharing a non-negative factor `f`:
    //   `f >= 0 && x1 < x2  =>  x1 * f + f <= x2 * f`  (proves 2D/3D `y * w + x < h * w` automatically!)
    //   `f >= 0 && x1 <= x2 =>  x1 * f <= x2 * f`
    //   `a * b == b * a` (commutativity)
    let muls = ctx.nonlinear_muls.clone();
    for i in 0..muls.len() {
        for j in (i + 1)..muls.len() {
            let (ref k1, ref a1, ref b1, r1) = muls[i];
            let (ref k2, ref a2, ref b2, _) = muls[j];
            let orientations: [(&Term, &Term, &Term); 4] = [
                (a1, b1, b2),
                (a1, b1, a2),
                (b1, a1, b2),
                (b1, a1, a2),
            ];
            let checks = [a1 == a2, a1 == b2, b1 == a2, b1 == b2];
            for (ok, (f, x1, x2)) in checks.iter().zip(orientations.iter()) {
                if !*ok { continue; }
                if x1 == x2 {
                    work_items.push((Formula::Eq(Term::Var(k1.clone()), Term::Var(k2.clone())), r1));
                } else if ctx.eval_interval(f).lo.as_ref().is_some_and(|l| !l.is_neg()) {
                    // x1 < x2 => k1 + f <= k2
                    work_items.push((
                        Formula::implies(
                            Formula::Lt((*x1).clone(), (*x2).clone()),
                            Formula::Le(Term::add(Term::Var(k1.clone()), (*f).clone()), Term::Var(k2.clone())),
                        ),
                        r1,
                    ));
                    // x2 < x1 => k2 + f <= k1
                    work_items.push((
                        Formula::implies(
                            Formula::Lt((*x2).clone(), (*x1).clone()),
                            Formula::Le(Term::add(Term::Var(k2.clone()), (*f).clone()), Term::Var(k1.clone())),
                        ),
                        r1,
                    ));
                    // x1 <= x2 => k1 <= k2
                    work_items.push((
                        Formula::implies(
                            Formula::Le((*x1).clone(), (*x2).clone()),
                            Formula::Le(Term::Var(k1.clone()), Term::Var(k2.clone())),
                        ),
                        r1,
                    ));
                    // x2 <= x1 => k2 <= k1
                    work_items.push((
                        Formula::implies(
                            Formula::Le((*x2).clone(), (*x1).clone()),
                            Formula::Le(Term::Var(k2.clone()), Term::Var(k1.clone())),
                        ),
                        r1,
                    ));
                }
                break;
            }
        }
    }

    let mut branch_budget = 2048usize;
    match dpll_solve(&mut ctx, &work_items, &mut branch_budget) {
        DpllOutcome::Unsat(core_ids) => {
            let mut core_labels: Vec<String> = Vec::new();
            for id in core_ids {
                if let Some(lbl) = ctx.reason_labels.get(id) {
                    if lbl != "__negated_goal" && !core_labels.contains(lbl) {
                        core_labels.push(lbl.clone());
                    }
                }
            }
            SmtStatus::Proved {
                unsat_core: core_labels,
                solver: "builtin_simplex_euf".to_string(),
            }
        }
        DpllOutcome::Sat => {
            // Try small-witness minimization (-16..16) without breaking SAT!
            let raw_model = ctx.extract_model();
            let model = minimize_model(&mut ctx, &raw_model, assumptions, goal);
            // Zero-fake-counterexample sanity guard!
            let assumptions_hold = assumptions.iter().all(|a| a.formula.eval(&model).unwrap_or(true));
            let goal_false = goal.eval(&model).map(|b| !b).unwrap_or(false);
            let verified = assumptions_hold && goal_false && !ctx.has_overapprox;

            if !verified && ctx.has_overapprox {
                return SmtStatus::Unknown {
                    reason: "non-linear arithmetic requires stronger invariant/hint or --solver=z3".to_string(),
                    solver: "builtin_simplex_euf".to_string(),
                };
            }
            let cx: BTreeMap<String, String> = model
                .into_iter()
                .map(|(k, v)| (k, v.to_string()))
                .collect();
            SmtStatus::Falsified {
                counterexample: cx,
                verified_model: verified,
                solver: "builtin_simplex_euf".to_string(),
            }
        }
        DpllOutcome::Unknown(msg) => SmtStatus::Unknown {
            reason: msg,
            solver: "builtin_simplex_euf".to_string(),
        },
    }
}

/// Checks if a set of assumptions is satisfiable (vacuity check for `req` preconditions!).
pub fn check_assumptions_sat(
    assumptions: &[NamedAssumption],
    var_widths: &BTreeMap<String, IntWidth>,
) -> bool {
    match check_obligation(assumptions, &Formula::False, var_widths) {
        SmtStatus::Proved { .. } => false, // assumptions /\ true is UNSAT => contradictory req!
        _ => true,
    }
}

enum DpllOutcome {
    Sat,
    Unsat(Vec<usize>),
    Unknown(String),
}

fn dpll_solve(ctx: &mut TheoryCtx, items: &[(Formula, usize)], budget: &mut usize) -> DpllOutcome {
    let mut queue: Vec<(Formula, usize)> = items.to_vec();
    let mut splits: Vec<(Vec<Formula>, usize)> = Vec::new();
    let mut bool_env: HashMap<String, (bool, usize)> = HashMap::new();

    // Process all conjunctive atoms first (0 branching when diamond-free!)
    while let Some((f, r)) = queue.pop() {
        match f {
            Formula::True => {}
            Formula::False => return DpllOutcome::Unsat(vec![r]),
            Formula::BoolVar(name) => {
                if let Some(&(val, prev_r)) = bool_env.get(&name) {
                    if !val {
                        return DpllOutcome::Unsat(vec![prev_r, r]);
                    }
                } else {
                    bool_env.insert(name, (true, r));
                }
            }
            Formula::Not(inner) => match *inner {
                Formula::BoolVar(name) => {
                    if let Some(&(val, prev_r)) = bool_env.get(&name) {
                        if val {
                            return DpllOutcome::Unsat(vec![prev_r, r]);
                        }
                    } else {
                        bool_env.insert(name, (false, r));
                    }
                }
                other => queue.push((Formula::not(other), r)),
            },
            Formula::And(xs) => {
                for x in xs {
                    queue.push((x, r));
                }
            }
            Formula::Implies(a, b) => {
                splits.push((vec![Formula::not(*a), *b], r));
            }
            Formula::Or(xs) => {
                if xs.is_empty() {
                    return DpllOutcome::Unsat(vec![r]);
                }
                splits.push((xs, r));
            }
            Formula::Ne(a, b) => {
                // Record EUF diseq AND split `(a < b) || (b < a)` over integers!
                match ctx.assert_atom(&Formula::Ne(a.clone(), b.clone()), r) {
                    SimplexResult::Unsat(c) => return DpllOutcome::Unsat(c),
                    _ => {}
                }
                splits.push((vec![Formula::Lt(a.clone(), b.clone()), Formula::Lt(b, a)], r));
            }
            atom => {
                match ctx.assert_atom(&atom, r) {
                    SimplexResult::Unsat(c) => return DpllOutcome::Unsat(c),
                    SimplexResult::Unknown => return DpllOutcome::Unknown("simplex pivot limit".to_string()),
                    SimplexResult::Sat => {}
                }
                // Drain any newly created auxiliary facts from purification
                while let Some(aux) = ctx.aux_facts.pop() {
                    queue.push(aux);
                }
            }
        }
    }

    // Propagate EUF congruences into Simplex & check feasibility before branching (early pruning!)
    match ctx.propagate_euf_to_simplex() {
        SimplexResult::Unsat(c) => return DpllOutcome::Unsat(c),
        SimplexResult::Unknown => return DpllOutcome::Unknown("simplex pivot limit".to_string()),
        SimplexResult::Sat => {}
    }
    match ctx.simplex.check_lra() {
        SimplexResult::Unsat(c) => return DpllOutcome::Unsat(c),
        SimplexResult::Unknown => return DpllOutcome::Unknown("simplex pivot limit".to_string()),
        SimplexResult::Sat => {}
    }

    if splits.is_empty() {
        return match ctx.check_combined() {
            Ok(true) => DpllOutcome::Sat,
            Ok(false) => DpllOutcome::Unknown("LIA/EUF combination budget exceeded".to_string()),
            Err(c) => DpllOutcome::Unsat(c),
        };
    }

    if *budget == 0 {
        return DpllOutcome::Unknown("DPLL branch budget exceeded".to_string());
    }
    *budget -= 1;

    // Pop shortest disjunction (heuristic)
    let min_idx = splits
        .iter()
        .enumerate()
        .min_by_key(|(_, (alts, _))| alts.len())
        .map(|(i, _)| i)
        .unwrap();
    let (alts, split_r) = splits.remove(min_idx);

    let mut rem_items: Vec<(Formula, usize)> = splits
        .into_iter()
        .map(|(xs, r)| (Formula::Or(xs), r))
        .collect();
    // Preserve bool_env constraints across recursion
    for (bname, (bval, br)) in bool_env {
        rem_items.push((
            if bval { Formula::BoolVar(bname) } else { Formula::Not(Box::new(Formula::BoolVar(bname))) },
            br,
        ));
    }

    let mut combined_core: Vec<usize> = Vec::new();
    let mut saw_unknown: Option<String> = None;

    for alt in alts {
        ctx.simplex.push();
        ctx.euf.push();
        let saved_aux_len = ctx.aux_facts.len();
        let mut branch_items = rem_items.clone();
        branch_items.push((alt, split_r));
        let res = dpll_solve(ctx, &branch_items, budget);
        match res {
            DpllOutcome::Sat => {
                // Keep witness values intact!
                return DpllOutcome::Sat;
            }
            DpllOutcome::Unsat(core) => {
                for c in core {
                    if !combined_core.contains(&c) {
                        combined_core.push(c);
                    }
                }
            }
            DpllOutcome::Unknown(msg) => {
                saw_unknown = Some(msg);
            }
        }
        ctx.aux_facts.truncate(saved_aux_len);
        ctx.euf.pop();
        ctx.simplex.pop();
    }

    if let Some(msg) = saw_unknown {
        DpllOutcome::Unknown(msg)
    } else {
        DpllOutcome::Unsat(combined_core)
    }
}

fn minimize_model(
    ctx: &mut TheoryCtx,
    raw: &BTreeMap<String, ExactInt>,
    assumptions: &[NamedAssumption],
    goal: &Formula,
) -> BTreeMap<String, ExactInt> {
    // Try pushing soft small bounds [-16, 16] on variables currently inside [-10^9, 10^9]
    ctx.simplex.push();
    let lo_soft = ExactRat::from_i64(-16);
    let hi_soft = ExactRat::from_i64(16);
    let mut pushed_any = false;
    for (name, &av) in &ctx.var_to_arith {
        if name.starts_with('@') {
            continue;
        }
        if let Some(cur) = raw.get(name) {
            let big = ExactInt::from_i64(1_000_000_000);
            if cur.abs() < big {
                let _ = ctx.simplex.assert_lower(av, lo_soft.clone(), usize::MAX);
                let _ = ctx.simplex.assert_upper(av, hi_soft.clone(), usize::MAX);
                pushed_any = true;
            }
        }
    }
    if pushed_any && matches!(ctx.simplex.check_lia(16), SimplexResult::Sat) {
        let small = ctx.extract_model();
        ctx.simplex.pop();
        let ok_a = assumptions.iter().all(|a| a.formula.eval(&small).unwrap_or(true));
        let ok_g = goal.eval(&small).map(|b| !b).unwrap_or(false);
        if ok_a && ok_g {
            return small;
        }
    } else {
        ctx.simplex.pop();
    }
    raw.clone()
}

// ============================================================================
// 3. Optional External Z3 Cross-Checker (`z3` binary or Python `z3-solver`)
// ============================================================================

/// Runs an SMT-LIB2 script through real Microsoft Z3 if available on the host
/// (checks `z3` binary on PATH first, then `python -c "import z3; ..."` fallback).
/// Returns `Ok(outputs)` (one `"unsat"`/`"sat"`/`"unknown"` line per `(check-sat)`),
/// or `Err(reason)` if Z3 is not installed.
pub fn run_external_z3_smt2(smt2: &str) -> Result<Vec<String>, String> {
    // 1. Try native `z3` CLI executable on PATH
    if let Ok(mut child) = Command::new("z3")
        .args(["-in", "-smt2", "-T:10"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        use std::io::Write;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(smt2.as_bytes());
        }
        if let Ok(out) = child.wait_with_output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<String> = text
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| matches!(l.as_str(), "unsat" | "sat" | "unknown"))
                    .collect();
                return Ok(lines);
            }
        }
    }

    // 2. Fallback: Python `z3-solver` (`Z3_eval_smtlib2_string`) — works on Windows/macOS/Linux!
    for py in ["python3", "python"] {
        if let Ok(mut child) = Command::new(py)
            .args([
                "-c",
                "import sys, z3; ctx = z3.Context(); print(z3.Z3_eval_smtlib2_string(ctx.ref(), sys.stdin.read()), end='')",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            use std::io::Write;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(smt2.as_bytes());
            }
            if let Ok(out) = child.wait_with_output() {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout);
                    if text.contains("error") {
                        return Err(format!("z3 SMT-LIB2 error: {}", text.trim()));
                    }
                    let lines: Vec<String> = text
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| matches!(l.as_str(), "unsat" | "sat" | "unknown"))
                        .collect();
                    return Ok(lines);
                }
            }
        }
    }

    Err("neither `z3` binary nor Python `z3-solver` package is installed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proves_overflow_free_midpoint_and_falsifies_naive_lo_plus_hi() {
        let mut widths = BTreeMap::new();
        widths.insert("lo".to_string(), IntWidth::Usize);
        widths.insert("hi".to_string(), IntWidth::Usize);
        widths.insert("xs_len".to_string(), IntWidth::Usize);

        let assumptions = vec![
            NamedAssumption { label: "req_0".to_string(), formula: Formula::Lt(Term::var("lo"), Term::var("hi")) },
            NamedAssumption { label: "req_1".to_string(), formula: Formula::Le(Term::var("hi"), Term::var("xs_len")) },
        ];

        // 1. Safe midpoint `lo + (hi - lo) / 2 < xs_len` MUST BE PROVED!
        let mid = Term::add(Term::var("lo"), Term::div(Term::sub(Term::var("hi"), Term::var("lo")), Term::int(2)));
        let goal_ok = Formula::and_all(vec![
            Formula::Ge(mid.clone(), Term::int(0)),
            Formula::Lt(mid, Term::var("xs_len")),
        ]);
        let res_ok = check_obligation(&assumptions, &goal_ok, &widths);
        assert!(matches!(res_ok, SmtStatus::Proved { .. }), "expected Proved, got {:?}", res_ok);

        // 2. Naive `lo + hi <= u64::MAX` MUST BE FALSIFIED with a concrete verified overflow counterexample!
        let naive_sum = Term::add(Term::var("lo"), Term::var("hi"));
        let goal_ovf = Formula::Le(naive_sum, Term::Const(ExactInt::from_i128(u64::MAX as i128)));
        let res_bad = check_obligation(&assumptions, &goal_ovf, &widths);
        match res_bad {
            SmtStatus::Falsified { counterexample, verified_model, .. } => {
                assert!(verified_model, "counterexample should be concretely verified!");
                assert!(counterexample.contains_key("lo"));
                assert!(counterexample.contains_key("hi"));
            }
            other => panic!("expected Falsified for naive lo + hi overflow, got {:?}", other),
        }
    }

    #[test]
    fn proves_nonlinear_product_no_overflow_via_intervals() {
        let mut widths = BTreeMap::new();
        widths.insert("w".to_string(), IntWidth::U32);
        widths.insert("h".to_string(), IntWidth::U32);
        let assumptions = vec![
            NamedAssumption { label: "req_w".to_string(), formula: Formula::Le(Term::var("w"), Term::int(4096)) },
            NamedAssumption { label: "req_h".to_string(), formula: Formula::Le(Term::var("h"), Term::int(4096)) },
        ];
        let prod = Term::mul(Term::var("w"), Term::var("h"));
        let goal = Formula::Le(prod, Term::Const(ExactInt::from_i128(u32::MAX as i128)));
        let res = check_obligation(&assumptions, &goal, &widths);
        assert!(matches!(res, SmtStatus::Proved { .. }), "expected Proved, got {:?}", res);
    }

    #[test]
    fn detects_vacuous_contradictory_req() {
        let mut widths = BTreeMap::new();
        widths.insert("x".to_string(), IntWidth::I64);
        let bad_reqs = vec![
            NamedAssumption { label: "r1".to_string(), formula: Formula::Gt(Term::var("x"), Term::int(10)) },
            NamedAssumption { label: "r2".to_string(), formula: Formula::Lt(Term::var("x"), Term::int(5)) },
        ];
        assert!(!check_assumptions_sat(&bad_reqs, &widths));
    }
}
