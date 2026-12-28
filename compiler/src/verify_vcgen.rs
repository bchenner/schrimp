//! Verification conditions for CPU functions.
//!
//! The body runs once on symbolic values. A name is looked up in a stack of slots, as in the generated
//! code, so a shadowing `let` is another slot. Values are terms over variables that never change, and
//! every fact about them is appended to the path that learned it.
//!
//! What has no model here becomes a new variable, bounded by its type at most: a proof may fail for
//! that, but it cannot go wrong.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::ast_walk::{Visit, place_root, plain_range, vector_gather, walk_block, walk_expr};
use crate::builtins::on_a_number;
use crate::num_ranges::builtin_rets;
use crate::parser::for_each;
use crate::sha256::sha256_hex;
use crate::span::Span;
use crate::verify_arith::{ExactInt, Interval};
use crate::verify_cert::{CertObligation, emit_single_obligation_smt2, plain_ident};
use crate::verify_ir::{
    ObligationKind, ProgramIndex, TotalityViolation, VerifiedObligation, fn_is_lemma, fn_needs_verification, fn_wants_arith,
    fn_wants_bounds, fn_wants_total,
};
use crate::verify_smt::{
    Formula, IntWidth, NamedAssumption, SmtStatus, SolverBackend, Term, check_assumptions_sat, check_obligation,
    run_external_z3_smt2,
};

/// The largest `usize`: 2^32-1 in wasm, 2^64-1 in native code. A proof has to hold for both.
const WORD_MAX: &str = "word_max";

/// Formulas up to this size are copied to where they are used, larger ones get a name.
const SMALL_FORMULA: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Int(Term),
    /// Only ever compared for being the same term.
    Float(Term),
    Bool(Formula),
    /// A slice, `Vec` or `[T; N]`: its contents as one term, and its length.
    Seq(Term, Term),
    Struct(Vec<(String, V)>),
    Other,
}

#[derive(Debug, Clone, PartialEq)]
struct V {
    ty: TypeExpr,
    val: Val,
}

#[derive(Debug, Clone)]
struct Slot {
    name: String,
    v: V,
    /// Ghost numbers are mathematical integers: nothing checks that they fit their type.
    ghost: bool,
    /// Something else may write to it (a closure, a mutable view): every read is a new unknown.
    wild: bool,
    /// A `mut []T` parameter. Assigning to the name itself does not reach the caller's slice.
    borrowed: bool,
}

impl Slot {
    fn new(name: &str, v: V) -> Slot {
        Slot { name: name.to_string(), v, ghost: false, wild: false, borrowed: false }
    }
}

struct Fact {
    a: NamedAssumption,
    vars: BTreeSet<String>,
    /// True on every path, not only on the one that learned it.
    def: bool,
}

fn fact(label: String, formula: Formula, def: bool) -> Rc<Fact> {
    let mut vars = BTreeSet::new();
    formula.collect_vars(&mut vars);
    Rc::new(Fact { a: NamedAssumption { label, formula }, vars, def })
}

/// What the patterns of one `match` asked already, by the way into the value: `Some::Ok`. Another arm that asks the
/// same gets the same answer.
#[derive(Default)]
struct Seen {
    tests: HashMap<String, Formula>,
    held: HashMap<String, V>,
}

#[derive(Clone)]
struct Env {
    slots: Vec<Slot>,
    facts: Vec<Rc<Fact>>,
    /// No execution gets here.
    dead: bool,
}

impl Env {
    fn find(&self, name: &str) -> Option<usize> {
        self.slots.iter().rposition(|s| s.name == name)
    }

    fn push(&mut self, label: String, formula: Formula, def: bool) {
        if formula == Formula::True || (def && self.facts.iter().any(|f| f.def && f.a.formula == formula)) {
            return;
        }
        self.facts.push(fact(label, formula, def));
    }

    fn assume(&mut self, label: impl Into<String>, formula: Formula) {
        self.push(label.into(), formula, false);
    }
}

/// What runs, what is erased but reasoned about, and what is only a formula.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Run,
    Ghost,
    Spec,
}

enum Step {
    Field(String),
    Index(Term),
    /// `xs[a..b]`, with the value that it has.
    Part(V),
    /// `m[k]` or `m[k, default: d]` on a map, with its value type.
    Map(TypeExpr),
}

/// A variable and the way to a part of it.
struct Place {
    slot: usize,
    steps: Vec<Step>,
}

struct Frame {
    invariants: Vec<Contract>,
    decreases: Vec<Expr>,
    measures: Vec<Option<Term>>,
    /// The state at every `break`.
    breaks: Vec<Env>,
    /// Slots that the contracts can name, and slots that outlive the loop.
    depth: usize,
    outer: usize,
    /// `for`: the value of the loop variable in the next round.
    next: Option<Term>,
    erased: usize,
}

/// How much of a place a piece of code may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// The elements, not the length.
    Elements,
    /// Everything, but a slice keeps its length: the few library functions in `written_arg`.
    Through,
    /// Everything, unless it is a number.
    Method,
    Whole,
}

impl Reach {
    /// What a callee may change in a `mut` argument. Only a parameter `mut []T` keeps the length: `mut x: T`
    /// and `std::mem::swap` can put another slice there.
    fn of_param(ty: Option<&TypeExpr>) -> Reach {
        if matches!(ty, Some(TypeExpr::Slice(_))) { Reach::Elements } else { Reach::Whole }
    }

    fn of_method(method: &str) -> Reach {
        match method {
            m if keeps_length(m) => Reach::Elements,
            _ => Reach::Method,
        }
    }
}

struct Write {
    root: String,
    fields: Vec<String>,
    reach: Reach,
    /// Also after this code: a closure or a mutable view keeps the way to it.
    wild: bool,
}

pub(crate) struct Outcome {
    pub obligations: Vec<VerifiedObligation>,
    pub violations: Vec<TotalityViolation>,
    pub witnesses: BTreeMap<(usize, usize), (String, String, bool)>,
    pub fast_calls: BTreeMap<(usize, usize), (String, String)>,
    pub used_req: bool,
    pub has_req: bool,
    pub vacuous_req: bool,
}

pub(crate) fn run_fn(f: &FnDecl, idx: &ProgramIndex<'_>, backend: SolverBackend) -> Outcome {
    // The first run proves nothing. It finds the types that rustc infers from later uses.
    let mut dry = VcGen::new(f, idx, backend, HashMap::new(), true);
    dry.function();
    let learned = dry.learned_types();
    let mut gen_ = VcGen::new(f, idx, backend, learned, false);
    let (has_req, vacuous_req) = gen_.function();
    gen_.check_untyped();
    Outcome {
        obligations: gen_.obligations,
        violations: gen_.violations,
        witnesses: gen_.witnesses,
        fast_calls: gen_.fast_calls,
        used_req: gen_.used_req,
        has_req,
        vacuous_req,
    }
}

/// Conditions on the parameters that follow from their types: `i < N` for `Index[N]`, and the `inv` of a
/// struct. The body relies on them like on a `req`, so callers prove them and codegen checks them.
pub fn implied_reqs(f: &FnDecl, idx: &ProgramIndex<'_>) -> Vec<Contract> {
    let mut out = Vec::new();
    for p in &f.sig.params {
        let TypeExpr::Named(n, args) = &p.ty else { continue };
        let at = |kind| Expr { kind, span: p.span };
        let this = || at(ExprKind::Ident(p.name.clone()));
        let mut add = |expr: Expr| {
            let label = Some(format!("{}_{}", p.name, out.len()));
            out.push(Contract { kind: ContractKind::Req, label, expr, extra_exprs: Vec::new(), span: p.span });
        };
        if n == "Index" {
            let Some(TypeExpr::Named(k, _)) = args.first() else { continue };
            let limit = match k.parse::<i128>() {
                Ok(k) => at(ExprKind::Int(k)),
                Err(_) if idx.const_decls.contains_key(k) || f.sig.params.iter().any(|q| q.name == *k) => {
                    at(ExprKind::Cast(Box::new(at(ExprKind::Ident(k.clone()))), TypeExpr::Named("usize".to_string(), Vec::new())))
                }
                Err(_) => continue,
            };
            add(at(ExprKind::Binary(BinOp::Lt, Box::new(this()), Box::new(limit))));
        } else if let Some(d) = idx.structs.get(n) {
            for inv in &d.invariants {
                add_field_inv(&inv.expr, &p.name, d, &mut add);
            }
        }
    }
    out
}

fn add_field_inv(inv: &Expr, param: &str, d: &StructDecl, add: &mut impl FnMut(Expr)) {
    if let Some(e) = of_fields(inv, param, d) {
        add(e);
    }
}

/// The `inv` clauses of a struct on its new value `p`, which is made from a text. `None` if testing one of them could
/// stop the program: a text with wrong numbers is an `err`.
pub fn json_inv(d: &StructDecl, p: &str) -> Option<Vec<Expr>> {
    fn never_stops(e: &Expr, d: &StructDecl) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) => true,
            ExprKind::Unary(UnOp::Neg, x) => matches!(x.kind, ExprKind::Int(_) | ExprKind::Float(_)),
            // The length of a list, or a field with this name. Deeper inside nothing says which one it is.
            ExprKind::Field(x, len) if len == "len" => match &x.kind {
                ExprKind::Field(of, list) if matches!(of.kind, ExprKind::Ident(_)) => d.fields.iter().any(|f| {
                    f.name == *list && (matches!(&f.ty, TypeExpr::Array(..)) || matches!(&f.ty, TypeExpr::Named(n, _) if n == "Vec" || n == "str"))
                }),
                x => matches!(x, ExprKind::Ident(_)),
            },
            ExprKind::Unary(UnOp::Not, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) => never_stops(x, d),
            ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or, l, r) => {
                never_stops(l, d) && never_stops(r, d)
            }
            _ => false,
        }
    }
    d.invariants.iter().map(|c| of_fields(&c.expr, p, d).filter(|e| never_stops(e, d))).collect()
}

/// `inv` with the field names read from the parameter `p`. `None` for code that may bind names itself.
fn of_fields(e: &Expr, p: &str, d: &StructDecl) -> Option<Expr> {
    let sub = |x: &Expr| of_fields(x, p, d).map(Box::new);
    let args = |xs: &[CallArg]| xs.iter().map(|a| Some(CallArg { mode: a.mode, expr: of_fields(&a.expr, p, d)? })).collect::<Option<Vec<_>>>();
    let kind = match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) => e.kind.clone(),
        ExprKind::Ident(n) if d.fields.iter().any(|f| f.name == *n) => {
            ExprKind::Field(Box::new(Expr { kind: ExprKind::Ident(p.to_string()), span: e.span }), n.clone())
        }
        // A constant, or nothing that a caller could check either.
        ExprKind::Ident(_) => e.kind.clone(),
        ExprKind::Unary(op, x) => ExprKind::Unary(*op, sub(x)?),
        ExprKind::Binary(op, l, r) => ExprKind::Binary(*op, sub(l)?, sub(r)?),
        ExprKind::Cast(x, t) => ExprKind::Cast(sub(x)?, t.clone()),
        ExprKind::Field(x, f) => ExprKind::Field(sub(x)?, f.clone()),
        ExprKind::Index(b, i) => ExprKind::Index(sub(b)?, sub(i)?),
        ExprKind::IndexOr { base, key, default } => {
            ExprKind::IndexOr { base: sub(base)?, key: sub(key)?, default: sub(default)? }
        }
        ExprKind::Call { callee, args: xs } => ExprKind::Call { callee: callee.clone(), args: args(xs)? },
        ExprKind::MethodCall { receiver, method, args: xs } => {
            ExprKind::MethodCall { receiver: sub(receiver)?, method: method.clone(), args: args(xs)? }
        }
        _ => return None,
    };
    Some(Expr { kind, span: e.span })
}

/// Where a type is left out: the span of the code, and which of its parts (`LET`, `FOR`, ..).
type HoleKey = (usize, usize, usize);
const LET: usize = 0;
const FOR: usize = 1;
const RESULT: usize = 2;
const PARAMS: usize = 3;
const SHIFTED: usize = 4;

struct VcGen<'a> {
    f: &'a FnDecl,
    idx: &'a ProgramIndex<'a>,
    backend: SolverBackend,
    wants_bounds: bool,
    wants_arith: bool,
    wants_total: bool,
    dry: bool,

    used_names: HashSet<String>,
    versions: HashMap<String, usize>,
    widths: BTreeMap<String, IntWidth>,
    /// Facts about a variable that hold wherever it occurs.
    defs: HashMap<String, Vec<NamedAssumption>>,
    /// Lengths of slices whose elements take up memory: at most `isize::MAX` of them fit.
    sized_lens: HashSet<String>,
    /// The variable that stands for the result of an operation without a model, by operation and operands.
    known: HashMap<String, String>,
    consts: HashMap<String, V>,

    /// Type variables `?k`: the type, whether it comes from an integer literal, and whether code without a
    /// model may decide it.
    tvars: Vec<(Option<TypeExpr>, bool, bool)>,
    holes: Vec<(HoleKey, TypeExpr)>,
    learned: HashMap<HoleKey, TypeExpr>,
    /// Results of arithmetic whose type only shows later, as in `let x: u8 = 200 + 100;`.
    untyped: Vec<(Env, TypeExpr, Term, String, Span)>,

    frames: Vec<Frame>,
    old_slots: Vec<Slot>,
    closures: usize,
    erased: usize,
    ghost_escape: bool,
    entry_measures: Vec<Option<Term>>,

    next_ob: usize,
    obligations: Vec<VerifiedObligation>,
    violations: Vec<TotalityViolation>,
    witnesses: BTreeMap<(usize, usize), (String, String, bool)>,
    fast_calls: BTreeMap<(usize, usize), (String, String)>,
    used_req: bool,
}

fn named(n: &str) -> TypeExpr {
    TypeExpr::Named(n.to_string(), Vec::new())
}

fn is_float(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, _) if matches!(n.as_str(), "f32" | "f64" | "f16" | "bf16" | "f8e4" | "f8e5"))
}

fn is_bool(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, _) if n == "bool")
}

fn is_seq(ty: &TypeExpr) -> bool {
    elem_type(ty).is_some()
}

fn elem_type(ty: &TypeExpr) -> Option<&TypeExpr> {
    match ty {
        TypeExpr::Slice(t) | TypeExpr::Array(t, _) => Some(t),
        TypeExpr::Named(n, args) if n == "Vec" && !args.is_empty() => Some(&args[0]),
        _ => None,
    }
}

/// The length that a type gives away: only `[T; N]` has one, and nothing can change it.
fn fixed_len(ty: &TypeExpr) -> Option<Term> {
    match ty {
        TypeExpr::Array(_, n) => n.number().and_then(|n| i64::try_from(n).ok()).map(Term::int),
        _ => None,
    }
}

fn width(ty: &TypeExpr) -> Option<IntWidth> {
    match ty {
        TypeExpr::Named(n, _) if n == "Index" => Some(IntWidth::Usize),
        TypeExpr::Named(n, _) => IntWidth::from_type_name(n),
        _ => None,
    }
}

fn is_simd_or_vec(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, _) if simd_type(n).is_some() || matches!(n.as_str(), "Vec2" | "Vec3" | "Vec4"))
}

fn void() -> V {
    V { ty: TypeExpr::Void, val: Val::Other }
}

fn ite(c: Formula, a: Term, b: Term) -> Term {
    match c {
        Formula::True => a,
        Formula::False => b,
        _ if a == b => a,
        c => Term::Ite(Box::new(c), Box::new(a), Box::new(b)),
    }
}

/// `t`, or its value if it has no variables.
fn fold(t: Term) -> Term {
    let constant = |t: &Term| matches!(t, Term::Const(_));
    let known = match &t {
        Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b) | Term::Div(a, b) | Term::Mod(a, b) | Term::BitAnd(a, b) => {
            constant(a) && constant(b)
        }
        Term::Neg(a) | Term::ShrConst(a, _) => constant(a),
        _ => false,
    };
    match known.then(|| t.eval(&BTreeMap::new())).flatten() {
        Some(c) => Term::Const(c),
        None => t,
    }
}

fn formula_size(f: &Formula) -> usize {
    match f {
        Formula::Not(x) => 1 + formula_size(x),
        Formula::And(xs) | Formula::Or(xs) => 1 + xs.iter().map(formula_size).sum::<usize>(),
        Formula::Implies(a, b) => 1 + formula_size(a) + formula_size(b),
        _ => 1,
    }
}

fn term_size(t: &Term) -> usize {
    match t {
        Term::Const(_) | Term::Var(_) => 1,
        Term::Add(a, b) | Term::Sub(a, b) | Term::Mul(a, b) | Term::Div(a, b) | Term::Mod(a, b) | Term::BitAnd(a, b) => {
            1 + term_size(a) + term_size(b)
        }
        Term::Neg(a) | Term::ShrConst(a, _) => 1 + term_size(a),
        Term::App(_, xs) => 1 + xs.iter().map(term_size).sum::<usize>(),
        Term::Ite(c, a, b) => formula_size(c) + term_size(a) + term_size(b),
    }
}

fn iff(a: Formula, b: Formula) -> Formula {
    match (&a, &b) {
        (Formula::True, _) => b,
        (_, Formula::True) => a,
        (Formula::False, _) => Formula::not(b),
        (_, Formula::False) => Formula::not(a),
        _ if a == b => Formula::True,
        _ => Formula::or_all(vec![
            Formula::and_all(vec![a.clone(), b.clone()]),
            Formula::and_all(vec![Formula::not(a), Formula::not(b)]),
        ]),
    }
}

fn choose(c: &Formula, t: Formula, e: Formula) -> Formula {
    if t == e {
        return t;
    }
    let c = c.clone();
    match (&t, &e) {
        (Formula::True, Formula::False) => c,
        (Formula::False, Formula::True) => Formula::not(c),
        (Formula::True, _) => Formula::or_all(vec![c, e]),
        (_, Formula::False) => Formula::and_all(vec![c, t]),
        (Formula::False, _) => Formula::and_all(vec![Formula::not(c), e]),
        (_, Formula::True) => Formula::or_all(vec![Formula::not(c), t]),
        _ => Formula::or_all(vec![Formula::and_all(vec![c.clone(), t]), Formula::and_all(vec![Formula::not(c), e])]),
    }
}

/// `(a0 < b0) || (a0 == b0 && a1 < b1) || ...`
fn lex_lt(next: &[Term], prev: &[Term]) -> Formula {
    let mut any = Vec::new();
    for i in 0..next.len() {
        let mut all: Vec<Formula> = (0..i).map(|j| Formula::Eq(next[j].clone(), prev[j].clone())).collect();
        all.push(Formula::Lt(next[i].clone(), prev[i].clone()));
        any.push(Formula::and_all(all));
    }
    Formula::or_all(any)
}

/// Root, fields up to the first index, and whether there is an index.
fn path_of(e: &Expr) -> Option<(String, Vec<String>, bool)> {
    match &e.kind {
        ExprKind::Ident(n) => Some((n.clone(), Vec::new(), false)),
        ExprKind::Field(b, f) => {
            let (r, mut fs, ix) = path_of(b)?;
            if !ix {
                fs.push(f.clone());
            }
            Some((r, fs, ix))
        }
        ExprKind::Index(b, _) | ExprKind::IndexOr { base: b, .. } => path_of(b).map(|(r, fs, _)| (r, fs, true)),
        ExprKind::SliceIndex { base, .. } => path_of(base).map(|(r, fs, _)| (r, fs, true)),
        ExprKind::MethodCall { receiver, .. } => path_of(receiver),
        _ => None,
    }
}

fn mentions(e: &Expr, name: &str) -> bool {
    struct M<'n>(&'n str, bool);
    impl Visit for M<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            self.1 |= matches!(&e.kind, ExprKind::Ident(n) if n == self.0);
            !self.1
        }
    }
    let mut m = M(name, false);
    walk_expr(&mut m, e);
    m.1
}

/// Methods that change nothing.
fn only_reads(method: &str) -> bool {
    matches!(
        method,
        "len" | "is_empty" | "get" | "contains" | "first" | "last" | "iter" | "as_slice" | "clone" | "to_vec" | "lane" | "store" | "at" | "row"
            | "count_ones" | "leading_zeros" | "trailing_zeros" | "to_bits" | "capacity" | "is_sorted" | "starts_with" | "ends_with"
            | "binary_search" | "partition_point" | "windows" | "chunks" | "chunks_exact" | "join" | "repeat" | "as_str" | "as_bytes" | "bytes"
            | "chars" | "lines" | "split" | "split_whitespace" | "find" | "rfind" | "strip_prefix" | "strip_suffix" | "parse" | "trim"
            | "trim_start" | "trim_end" | "to_string" | "to_uppercase" | "to_lowercase" | "to_fixed" | "pad_left" | "pad_right" | "to_json"
    )
}

/// Methods that move or replace elements and leave the length alone.
fn keeps_length(method: &str) -> bool {
    matches!(method, "sort" | "sort_f32" | "sort_f64" | "sort_by_key" | "reverse" | "swap" | "fill" | "copy_within" | "rotate_left" | "rotate_right")
}

/// Integer methods whose result has the type of the receiver.
fn keeps_int_type(method: &str) -> bool {
    matches!(
        method,
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" | "wrapping_shl" | "wrapping_shr" | "saturating_add"
            | "saturating_sub" | "saturating_mul" | "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits" | "abs" | "pow"
            | "wrapping_div" | "wrapping_rem" | "wrapping_pow" | "wrapping_abs" | "saturating_div" | "saturating_pow"
            | "saturating_abs" | "saturating_neg" | "div_euclid" | "rem_euclid" | "div_ceil" | "isqrt" | "next_power_of_two"
            | "next_multiple_of"
    )
}

/// Integer methods that divide by their argument, also those whose name promises to wrap.
fn divides(method: &str) -> bool {
    let bare = ["wrapping_", "saturating_"].iter().find_map(|p| method.strip_prefix(p)).unwrap_or(method);
    matches!(bare, "div" | "rem" | "div_euclid" | "rem_euclid") || matches!(method, "div_ceil" | "next_multiple_of")
}

/// Integer methods whose result may not fit, or that have none for some numbers.
fn may_overflow(method: &str) -> bool {
    matches!(
        method,
        "abs" | "pow" | "div_euclid" | "rem_euclid" | "next_power_of_two" | "next_multiple_of" | "ilog" | "ilog2" | "ilog10" | "isqrt"
            | "sum" | "product"
    )
}

/// Library functions that write to an argument without `mut` at the call.
fn written_arg(callee: &str) -> Option<(usize, bool)> {
    match callee {
        "view_mut" => Some((0, true)),
        "cpu_parallel_chunks_mut" => Some((1, false)),
        "tex_store_2d" => Some((0, false)),
        _ => None,
    }
}

/// Collects what running a piece of code may change. Code of unknown effect counts as changing.
struct Writes<'a> {
    idx: &'a ProgramIndex<'a>,
    out: Vec<Write>,
    closures: usize,
}

impl Writes<'_> {
    fn add(&mut self, place: &Expr, reach: Reach, wild: bool) {
        if let Some((root, fields, indexed)) = path_of(place) {
            let reach = if indexed { Reach::Elements } else { reach };
            self.out.push(Write { root, fields, reach, wild: wild || self.closures > 0 });
        }
    }

    fn args(&mut self, callee: &str, args: &[CallArg]) {
        let params = self.idx.fns.get(callee).map(|f| &f.sig.params);
        for (i, a) in args.iter().enumerate() {
            let param = params.and_then(|ps| ps.get(i));
            let writes = |m: ParamMode| matches!(m, ParamMode::Mut | ParamMode::Out);
            if writes(a.mode) || param.is_some_and(|p| writes(p.mode)) {
                self.add(&a.expr, Reach::of_param(param.map(|p| &p.ty)), false);
            }
        }
        if let (None, Some((i, wild))) = (params, written_arg(callee)) {
            if let Some(a) = args.get(i) {
                self.add(&a.expr, Reach::Through, wild);
            }
        }
    }
}

impl Visit for Writes<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Assign { target, .. } => self.add(target, Reach::Whole, false),
            // The walker skips ghost code, but the values of ghost variables count here.
            Stmt::Let { is_ghost: true, value, .. } => walk_expr(self, value),
            Stmt::GhostBlock { body, .. } => walk_block(self, body),
            _ => {}
        }
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Ident(n) => self.args(n, args),
                _ => self.args("", args),
            },
            ExprKind::MethodCall { receiver, method, args } => {
                if method == "store" {
                    if let Some(xs) = args.first() {
                        self.add(&xs.expr, Reach::Elements, false);
                    }
                } else {
                    self.args("", args);
                }
                if method == "as_mut_slice" {
                    self.add(receiver, Reach::Elements, true);
                } else if !only_reads(method) {
                    self.add(receiver, Reach::of_method(method), false);
                }
            }
            ExprKind::Closure { body, .. } => {
                self.closures += 1;
                walk_expr(self, body);
                self.closures -= 1;
                return false;
            }
            _ => {}
        }
        true
    }
}

impl<'a> VcGen<'a> {
    fn new(
        f: &'a FnDecl,
        idx: &'a ProgramIndex<'a>,
        backend: SolverBackend,
        learned: HashMap<HoleKey, TypeExpr>,
        dry: bool,
    ) -> VcGen<'a> {
        VcGen {
            f,
            idx,
            backend,
            wants_bounds: fn_wants_bounds(f),
            wants_arith: fn_wants_arith(f),
            wants_total: fn_wants_total(f),
            dry,
            used_names: HashSet::new(),
            versions: HashMap::new(),
            widths: BTreeMap::new(),
            defs: HashMap::new(),
            sized_lens: HashSet::new(),
            known: HashMap::new(),
            consts: HashMap::new(),
            tvars: Vec::new(),
            holes: Vec::new(),
            learned,
            untyped: Vec::new(),
            frames: Vec::new(),
            old_slots: Vec::new(),
            closures: 0,
            erased: 0,
            ghost_escape: false,
            entry_measures: Vec::new(),
            next_ob: 0,
            obligations: Vec::new(),
            violations: Vec::new(),
            witnesses: BTreeMap::new(),
            fast_calls: BTreeMap::new(),
            used_req: false,
        }
    }

    // ------------------------------------------------------------------------
    // Types
    // ------------------------------------------------------------------------

    fn tvar(&mut self, literal: bool) -> TypeExpr {
        self.tvars.push((None, literal, false));
        named(&format!("?{}", self.tvars.len() - 1))
    }

    /// The type of code without a model.
    fn opaque_type(&mut self) -> TypeExpr {
        self.tvars.push((None, false, true));
        named(&format!("?{}", self.tvars.len() - 1))
    }

    fn occurs(&self, k: usize, ty: &TypeExpr) -> bool {
        let ty = self.norm(ty);
        match &ty {
            _ if Self::tvar_of(&ty) == Some(k) => true,
            TypeExpr::Named(_, args) => args.iter().any(|a| self.occurs(k, a)),
            TypeExpr::Slice(t) | TypeExpr::Array(t, _) | TypeExpr::Option(t) => self.occurs(k, t),
            TypeExpr::Result(a, b) => self.occurs(k, a) || self.occurs(k, b),
            TypeExpr::Void => false,
        }
    }

    fn tvar_of(ty: &TypeExpr) -> Option<usize> {
        match ty {
            TypeExpr::Named(n, _) => n.strip_prefix('?')?.parse().ok(),
            _ => None,
        }
    }

    /// The type with its outermost variable resolved.
    fn norm(&self, ty: &TypeExpr) -> TypeExpr {
        let mut ty = ty;
        while let Some((Some(t), _, _)) = Self::tvar_of(ty).and_then(|k| self.tvars.get(k)) {
            ty = t;
        }
        ty.clone()
    }

    fn norm_deep(&self, ty: &TypeExpr) -> TypeExpr {
        match self.norm(ty) {
            TypeExpr::Named(n, args) => TypeExpr::Named(n, args.iter().map(|a| self.norm_deep(a)).collect()),
            TypeExpr::Slice(t) => TypeExpr::Slice(Box::new(self.norm_deep(&t))),
            TypeExpr::Array(t, n) => TypeExpr::Array(Box::new(self.norm_deep(&t)), n),
            TypeExpr::Option(t) => TypeExpr::Option(Box::new(self.norm_deep(&t))),
            TypeExpr::Result(a, b) => TypeExpr::Result(Box::new(self.norm_deep(&a)), Box::new(self.norm_deep(&b))),
            TypeExpr::Void => TypeExpr::Void,
        }
    }

    /// Records that both are the same type. rustc rejects the program if they are not.
    fn unify(&mut self, a: &TypeExpr, b: &TypeExpr) {
        let (a, b) = (self.norm(a), self.norm(b));
        match (Self::tvar_of(&a), Self::tvar_of(&b)) {
            (Some(i), Some(j)) if i == j => {}
            (Some(i), Some(j)) => {
                let (_, lit, taint) = self.tvars[i];
                self.tvars[j].1 |= lit;
                self.tvars[j].2 |= taint;
                self.tvars[i].0 = Some(b);
            }
            (Some(i), None) if !self.occurs(i, &b) => self.tvars[i].0 = Some(b),
            (None, Some(j)) if !self.occurs(j, &a) => self.tvars[j].0 = Some(a),
            (Some(_), None) | (None, Some(_)) => {}
            (None, None) => match (&a, &b) {
                (TypeExpr::Named(_, xs), TypeExpr::Named(_, ys)) => {
                    for (x, y) in xs.iter().zip(ys) {
                        self.unify(x, y);
                    }
                }
                (TypeExpr::Slice(x), TypeExpr::Slice(y)) | (TypeExpr::Option(x), TypeExpr::Option(y)) => self.unify(x, y),
                (TypeExpr::Result(x, e), TypeExpr::Result(y, g)) => {
                    self.unify(x, y);
                    self.unify(e, g);
                }
                _ => {
                    if let (Some(x), Some(y)) = (elem_type(&a), elem_type(&b)) {
                        self.unify(x, y);
                    }
                }
            },
        }
    }

    /// The type goes to code without a model, which may decide what it is.
    fn taint(&mut self, ty: &TypeExpr) {
        let ty = self.norm(ty);
        if let Some(k) = Self::tvar_of(&ty) {
            self.tvars[k].2 = true;
        } else if let Some(t) = elem_type(&ty) {
            self.taint(&t.clone());
        }
    }

    /// The type of a name whose declaration does not say it, from the first run.
    fn learn(&mut self, span: Span, k: usize, ty: &TypeExpr) {
        let key = (span.start, span.end, k);
        if self.dry {
            self.holes.push((key, ty.clone()));
        } else if let Some(t) = self.learned.get(&key).cloned() {
            self.unify(ty, &t);
        }
    }

    /// The result type of a call that has no model. Contracts of other functions run once per call, with
    /// other types each time.
    fn learn_result(&mut self, e: &Expr, ty: &TypeExpr, m: Mode) {
        if m == Mode::Run {
            self.learn(e.span, RESULT, ty);
        }
    }

    fn learned_types(&self) -> HashMap<HoleKey, TypeExpr> {
        let mut out = HashMap::new();
        for (key, ty) in &self.holes {
            let t = self.default_ints(ty);
            if !t.format().contains('?') {
                out.insert(*key, t);
            }
        }
        out
    }

    /// rustc makes an integer literal an `i32` when nothing else decides its type.
    fn default_ints(&self, ty: &TypeExpr) -> TypeExpr {
        match self.norm(ty) {
            t if Self::tvar_of(&t).is_some_and(|k| self.tvars[k].1 && !self.tvars[k].2) => named("i32"),
            TypeExpr::Named(n, args) => TypeExpr::Named(n, args.iter().map(|a| self.default_ints(a)).collect()),
            TypeExpr::Slice(t) => TypeExpr::Slice(Box::new(self.default_ints(&t))),
            TypeExpr::Array(t, n) => TypeExpr::Array(Box::new(self.default_ints(&t)), n),
            TypeExpr::Option(t) => TypeExpr::Option(Box::new(self.default_ints(&t))),
            t => t,
        }
    }

    fn is_int(&self, ty: &TypeExpr) -> bool {
        width(ty).is_some() || Self::tvar_of(ty).is_some_and(|k| self.tvars[k].1)
    }

    /// Neither a type of the language nor one of the program.
    fn is_unknown(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Named(n, _) => {
                Self::tvar_of(ty).is_some()
                    || self.f.sig.type_params.iter().any(|t| t.name == *n)
                    || (n.len() == 1 && !self.idx.structs.contains_key(n) && !self.idx.enums.contains_key(n))
            }
            _ => false,
        }
    }

    fn sized(&self, ty: &TypeExpr, depth: usize) -> bool {
        match self.norm(ty) {
            // `[T; 0]` takes up no memory.
            TypeExpr::Array(t, n) => n.number().is_some_and(|n| n > 0) && depth < 4 && self.sized(&t, depth + 1),
            t if width(&t).is_some() || is_float(&t) || is_bool(&t) || is_seq(&t) || is_simd_or_vec(&t) => true,
            TypeExpr::Named(n, _) if n == "str" => true,
            TypeExpr::Named(n, _) => {
                self.idx.structs.get(&n).is_some_and(|d| depth < 4 && d.fields.iter().any(|f| self.sized(&f.ty, depth + 1)))
            }
            _ => false,
        }
    }

    // ------------------------------------------------------------------------
    // Variables and values
    // ------------------------------------------------------------------------

    fn fresh(&mut self, base: &str, w: Option<IntWidth>) -> String {
        let base = plain_ident(base);
        let mut n = self.versions.get(&base).copied().unwrap_or(0);
        let mut name = if n == 0 { base.clone() } else { format!("{base}_{n}") };
        while !self.used_names.insert(name.clone()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        self.versions.insert(base, n);
        if let Some(w) = w {
            self.widths.insert(name.clone(), w);
        }
        name
    }

    fn define(&mut self, var: &str, label: &str, formula: Formula) {
        self.defs.entry(var.to_string()).or_default().push(NamedAssumption { label: format!("{label}_{var}"), formula });
    }

    /// The same variable for the same operation on the same operands.
    fn known(&mut self, key: String, base: &str, w: Option<IntWidth>) -> (Term, bool) {
        if let Some(v) = self.known.get(&key) {
            return (Term::var(v.clone()), false);
        }
        let v = self.fresh(base, w);
        self.known.insert(key, v.clone());
        (Term::var(v), true)
    }

    fn fresh_len(&mut self, base: &str, elem: &TypeExpr) -> Term {
        let v = self.fresh(&format!("{base}_len"), Some(IntWidth::Usize));
        if self.sized(elem, 0) {
            self.sized_lens.insert(v.clone());
            self.define(&v, "len_bound", Formula::Le(Term::var(v.clone()), Term::Const(ExactInt::from_i64(i64::MAX))));
        }
        Term::var(v)
    }

    /// A value of which only the type is known.
    fn unknown(&mut self, base: &str, ty: &TypeExpr, ghost: bool) -> V {
        self.unknown_at(base, ty, ghost, 0)
    }

    fn unknown_at(&mut self, base: &str, ty: &TypeExpr, ghost: bool, depth: usize) -> V {
        let t = self.norm(ty);
        let val = if self.is_int(&t) {
            let w = if ghost { None } else { width(&t) };
            Val::Int(Term::var(self.fresh(base, w)))
        } else if is_float(&t) {
            Val::Float(Term::var(self.fresh(base, None)))
        } else if is_bool(&t) {
            Val::Bool(Formula::BoolVar(self.fresh(base, None)))
        } else if let Some(elem) = elem_type(&t) {
            let data = Term::var(self.fresh(base, None));
            Val::Seq(data, fixed_len(&t).unwrap_or_else(|| self.fresh_len(base, elem)))
        } else {
            match self.fields_of(&t) {
                Some(fs) if depth < 4 => Val::Struct(
                    fs.into_iter()
                        .map(|(n, ft)| {
                            let v = self.unknown_at(&format!("{base}_{n}"), &ft, ghost, depth + 1);
                            (n, v)
                        })
                        .collect(),
                ),
                _ => Val::Other,
            }
        };
        V { ty: t, val }
    }

    /// The fields of a struct type, with its type arguments filled in.
    fn fields_of(&mut self, ty: &TypeExpr) -> Option<Vec<(String, TypeExpr)>> {
        let TypeExpr::Named(n, args) = ty else { return None };
        let d = *self.idx.structs.get(n)?;
        let mut map = HashMap::new();
        for (i, tp) in d.type_params.iter().enumerate() {
            let t = args.get(i).cloned().unwrap_or_else(|| self.tvar(false));
            map.insert(tp.name.clone(), t);
        }
        Some(d.fields.iter().map(|f| (f.name.clone(), subst(&f.ty, &map))).collect())
    }

    /// The value stored as `obj`: an element of a slice, or a field of one.
    fn value_at(&mut self, obj: Term, ty: &TypeExpr, depth: usize) -> V {
        let t = self.norm(ty);
        let val = if self.is_int(&t) {
            Val::Int(obj)
        } else if is_float(&t) {
            Val::Float(obj)
        } else if is_bool(&t) {
            Val::Bool(Formula::Eq(obj, Term::int(1)))
        } else if is_seq(&t) {
            let len = fixed_len(&t).unwrap_or_else(|| Term::App("seq_len".to_string(), vec![obj.clone()]));
            Val::Seq(obj, len)
        } else if let (Some(fs), true, TypeExpr::Named(s, _)) = (self.fields_of(&t), depth < 4, &t) {
            Val::Struct(
                fs.into_iter()
                    .map(|(n, ft)| {
                        let at = Term::App(format!("fld_{s}_{n}"), vec![obj.clone()]);
                        let v = self.value_at(at, &ft, depth + 1);
                        (n, v)
                    })
                    .collect(),
            )
        } else {
            Val::Other
        };
        V { ty: t, val }
    }

    /// States the range of a number that was read from a slice: the solver knows only that of variables.
    fn note_range(&self, v: &V, env: &mut Env) {
        if let (Val::Int(t @ Term::App(..)), Some(w)) = (&v.val, width(&self.norm(&v.ty))) {
            let (lo, hi) = w.bounds();
            let mut all = Vec::new();
            all.extend(lo.map(|c| Formula::Ge(t.clone(), Term::Const(c))));
            all.extend(hi.map(|c| Formula::Le(t.clone(), Term::Const(c))));
            env.push("elem_range".to_string(), Formula::and_all(all), true);
        }
    }

    fn note_len(&self, len: &Term, elem: &TypeExpr, env: &mut Env) {
        if matches!(len, Term::App(..)) {
            let hi = if self.sized(elem, 0) { ExactInt::from_i64(i64::MAX) } else { ExactInt::from_i128(u64::MAX as i128) };
            let f = Formula::and_all(vec![Formula::Ge(len.clone(), Term::int(0)), Formula::Le(len.clone(), Term::Const(hi))]);
            env.push("elem_len".to_string(), f, true);
        }
    }

    fn as_int(&mut self, v: &V) -> Term {
        match &v.val {
            Val::Int(t) => t.clone(),
            Val::Bool(f) => ite(f.clone(), Term::int(1), Term::int(0)),
            _ => {
                let w = width(&self.norm(&v.ty));
                Term::var(self.fresh("unknown", w))
            }
        }
    }

    fn as_bool(&mut self, v: &V) -> Formula {
        match &v.val {
            Val::Bool(f) => f.clone(),
            _ => Formula::BoolVar(self.fresh("cond", None)),
        }
    }

    /// All of a value as terms, or `None` if a part of it has no model.
    fn terms_of(v: &V, out: &mut Vec<Term>) -> Option<()> {
        match &v.val {
            Val::Int(t) | Val::Float(t) => out.push(t.clone()),
            Val::Bool(f) => out.push(ite(f.clone(), Term::int(1), Term::int(0))),
            Val::Seq(d, l) => out.extend([d.clone(), l.clone()]),
            Val::Struct(fs) => {
                for (_, f) in fs {
                    Self::terms_of(f, out)?;
                }
            }
            Val::Other => return None,
        }
        Some(())
    }

    /// `v` as a value of the declared type `ty`.
    fn typed(&mut self, mut v: V, ty: &TypeExpr, base: &str, ghost: bool) -> V {
        self.unify(&v.ty, ty);
        let t = self.norm(ty);
        let fits = match &v.val {
            Val::Int(_) => self.is_int(&t) || self.is_unknown(&t),
            Val::Float(_) => is_float(&t) || self.is_unknown(&t),
            Val::Bool(_) => is_bool(&t) || self.is_unknown(&t),
            Val::Seq(..) => is_seq(&t) || self.is_unknown(&t),
            Val::Struct(_) => self.idx.structs.contains_key(match &t {
                TypeExpr::Named(n, _) => n.as_str(),
                _ => "",
            }),
            Val::Other => false,
        };
        if !fits {
            return self.unknown(base, &t, ghost);
        }
        v.ty = t;
        v
    }

    /// `v` with short terms, so that it can be used many times. Large ones get a variable called `base`.
    fn bind(&mut self, base: &str, v: V, env: &mut Env, ghost: bool) -> V {
        let ty = self.norm(&v.ty);
        let val = match v.val {
            Val::Int(t) if !matches!(t, Term::Var(_) | Term::Const(_)) => {
                let w = if ghost { None } else { width(&ty) };
                let x = self.fresh(base, w);
                env.assume(format!("let_{x}"), Formula::Eq(Term::var(x.clone()), t));
                Val::Int(Term::var(x))
            }
            Val::Float(t) if term_size(&t) > 8 => {
                let x = self.fresh(base, None);
                env.assume(format!("let_{x}"), Formula::Eq(Term::var(x.clone()), t));
                Val::Float(Term::var(x))
            }
            Val::Bool(f) if formula_size(&f) > SMALL_FORMULA => {
                let b = Formula::BoolVar(self.fresh(base, None));
                env.assume(format!("let_bool_{base}"), iff(b.clone(), f));
                Val::Bool(b)
            }
            Val::Struct(fs) => Val::Struct(
                fs.into_iter()
                    .map(|(n, x)| {
                        let x = self.bind(&format!("{base}_{n}"), x, env, ghost);
                        (n, x)
                    })
                    .collect(),
            ),
            val => val,
        };
        V { ty, val }
    }

    // ------------------------------------------------------------------------
    // Ranges
    // ------------------------------------------------------------------------

    /// Bounds of a term from the types of its variables alone.
    fn range(&self, t: &Term) -> Interval {
        match t {
            Term::Const(c) => Interval::point(c.clone()),
            Term::Var(v) => self.widths.get(v).map_or_else(Interval::top, |w| w.interval()),
            Term::Add(a, b) => self.range(a).add(&self.range(b)),
            Term::Sub(a, b) => self.range(a).sub(&self.range(b)),
            Term::Mul(a, b) => self.range(a).mul(&self.range(b)),
            Term::Div(a, b) => self.range(a).div_trunc(&self.range(b)),
            Term::Mod(a, b) => self.range(a).rem_trunc(&self.range(b)),
            Term::Neg(a) => self.range(a).neg(),
            Term::BitAnd(a, b) => self.range(a).bitand(&self.range(b)),
            Term::ShrConst(a, k) => self.range(a).shr_const(*k),
            Term::App(..) => Interval::top(),
            Term::Ite(_, a, b) => {
                let (a, b) = (self.range(a), self.range(b));
                Interval {
                    lo: a.lo.zip(b.lo).map(|(x, y)| x.min(y)),
                    hi: a.hi.zip(b.hi).map(|(x, y)| x.max(y)),
                }
            }
        }
    }

    /// Whether a value of type `src` (if the code runs) and with the term `t` fits `w` on every target.
    fn always_fits(&self, t: &Term, src: Option<IntWidth>, w: IntWidth, m: Mode) -> bool {
        // The smallest range that `w` has anywhere.
        let small = match w {
            IntWidth::Usize => IntWidth::U32,
            IntWidth::Isize => IntWidth::I32,
            w => w,
        };
        let (lo, hi) = small.bounds();
        let within = |r: &Interval| {
            lo.as_ref().is_none_or(|l| r.lo.as_ref().is_some_and(|x| x >= l)) && hi.as_ref().is_none_or(|h| r.hi.as_ref().is_some_and(|x| x <= h))
        };
        // A ghost value may lie outside its type, one that the program computed or read does not.
        let typed = m == Mode::Run || matches!(t, Term::App(..));
        within(&self.range(t)) || (typed && src.is_some_and(|s| within(&s.interval())))
    }

    /// Checks the arithmetic of which the type was not known yet when it was met.
    fn check_untyped(&mut self) {
        for (env, ty, t, label, span) in std::mem::take(&mut self.untyped) {
            let ty = self.default_ints(&ty);
            let w = width(&ty);
            if w != Some(IntWidth::MathInt) && !w.is_some_and(|w| self.always_fits(&t, None, w, Mode::Run)) {
                let goal = self.fits(&t, w, true, true);
                let text = self.text(span);
                let hint = match w {
                    None => format!("the type of `{text}` is not known here; write it in a `let`"),
                    Some(_) => format!("`{text}` can leave the range of `{}`", ty.format()),
                };
                self.oblige(&env, ObligationKind::Overflow, label, span, text, goal, &hint, None);
            }
        }
    }

    /// `t` lies in `w` on every target. An unknown type may be the smallest one.
    fn fits(&self, t: &Term, w: Option<IntWidth>, lower: bool, upper: bool) -> Formula {
        let word = || Term::var(WORD_MAX);
        let two = |t: &Term| Term::mul(Term::int(2), t.clone());
        let (lo, hi) = match w {
            None => (Some(Formula::Ge(t.clone(), Term::int(0))), Some(Formula::Le(t.clone(), Term::int(127)))),
            Some(IntWidth::Usize) => (Some(Formula::Ge(t.clone(), Term::int(0))), Some(Formula::Le(t.clone(), word()))),
            Some(IntWidth::Isize) => (
                Some(Formula::Ge(Term::add(two(t), Term::add(word(), Term::int(1))), Term::int(0))),
                Some(Formula::Le(Term::add(two(t), Term::int(1)), word())),
            ),
            Some(w) => {
                let (lo, hi) = w.bounds();
                (lo.map(|c| Formula::Ge(t.clone(), Term::Const(c))), hi.map(|c| Formula::Le(t.clone(), Term::Const(c))))
            }
        };
        let lo = lo.filter(|_| lower);
        let hi = hi.filter(|_| upper);
        Formula::and_all(lo.into_iter().chain(hi).collect())
    }

    /// `t` is not the lowest value of its type: `-t`, `t.abs()` and `t / -1` fit.
    fn above_lowest(t: &Term, w: Option<IntWidth>) -> Formula {
        match w {
            None => Formula::Ge(t.clone(), Term::int(-127)),
            Some(IntWidth::Isize) => Formula::Gt(
                Term::add(Term::mul(Term::int(2), t.clone()), Term::add(Term::var(WORD_MAX), Term::int(1))),
                Term::int(0),
            ),
            Some(w) => w.bounds().0.map_or(Formula::True, |lo| Formula::Ne(t.clone(), Term::Const(lo))),
        }
    }

    // ------------------------------------------------------------------------
    // Obligations
    // ------------------------------------------------------------------------

    fn line_col(&self, sp: Span) -> (usize, usize) {
        let (file, sp) = self.idx.files.local(sp);
        let before = &file.text.as_bytes()[..sp.start.min(file.text.len())];
        let line = 1 + before.iter().filter(|b| **b == b'\n').count();
        let col = 1 + before.iter().rev().take_while(|b| **b != b'\n').count();
        (line, col)
    }

    fn text(&self, sp: Span) -> String {
        let (file, sp) = self.idx.files.local(sp);
        if sp.start < sp.end { file.text.get(sp.start..sp.end).unwrap_or("").trim().to_string() } else { String::new() }
    }

    /// The facts to prove `goal` with. Most goals follow from the types, or from what is said about their own
    /// variables; the solver has a limit, and on a long path all the facts together can reach it.
    fn enough(&self, env: &Env, goal: &Formula) -> (Vec<NamedAssumption>, BTreeMap<String, IntWidth>, SmtStatus) {
        let mut near = BTreeSet::new();
        goal.collect_vars(&mut near);
        let all: Vec<&Rc<Fact>> = env.facts.iter().collect();
        let close: Vec<&Rc<Fact>> = all.iter().filter(|f| f.vars.iter().any(|v| near.contains(v))).copied().collect();
        let attempt = |some: &[&Rc<Fact>]| {
            let (facts, widths) = self.problem(some, goal);
            let status = check_obligation(&facts, goal, &widths);
            (facts, widths, status)
        };
        for some in [&all[..0], &close[..]] {
            if some.len() < all.len() && (some.is_empty() || !close.is_empty()) {
                let found = attempt(some);
                if matches!(found.2, SmtStatus::Proved { .. }) {
                    return found;
                }
            }
        }
        attempt(&all)
    }

    /// `known` in the form the solver takes, with what the types say about the variables.
    fn problem(&self, known: &[&Rc<Fact>], goal: &Formula) -> (Vec<NamedAssumption>, BTreeMap<String, IntWidth>) {
        let mut facts: Vec<NamedAssumption> = known.iter().map(|f| f.a.clone()).collect();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut todo: BTreeSet<String> = known.iter().flat_map(|f| f.vars.iter().cloned()).collect();
        goal.collect_vars(&mut todo);
        while let Some(v) = todo.pop_first() {
            if !seen.insert(v.clone()) {
                continue;
            }
            for d in self.defs.get(&v).into_iter().flatten() {
                facts.push(d.clone());
                d.formula.collect_vars(&mut todo);
            }
        }
        if seen.contains(WORD_MAX) {
            let word = || Term::var(WORD_MAX);
            let bound = |c: u64| Term::Const(ExactInt::from_i128(i128::from(c)));
            let mut say = |label: String, formula| facts.push(NamedAssumption { label, formula });
            say("word_min_bits".to_string(), Formula::Ge(word(), bound(u64::from(u32::MAX))));
            say("word_max_bits".to_string(), Formula::Le(word(), bound(u64::MAX)));
            for v in &seen {
                let t = Term::var(v.clone());
                let twice = Term::mul(Term::int(2), t.clone());
                match self.widths.get(v) {
                    Some(IntWidth::Usize) if self.sized_lens.contains(v) => {
                        say(format!("word_len_{v}"), Formula::Le(Term::add(twice, Term::int(1)), word()));
                    }
                    Some(IntWidth::Usize) => say(format!("word_{v}"), Formula::Le(t, word())),
                    Some(IntWidth::Isize) => {
                        say(format!("word_hi_{v}"), Formula::Le(Term::add(twice.clone(), Term::int(1)), word()));
                        say(format!("word_lo_{v}"), Formula::Ge(Term::add(twice, Term::add(word(), Term::int(1))), Term::int(0)));
                    }
                    _ => {}
                }
            }
        }
        let widths = seen.iter().filter_map(|v| self.widths.get(v).map(|w| (v.clone(), *w))).collect();
        (facts, widths)
    }

    /// A goal nothing can prove, for code whose meaning is not known.
    fn no_proof(&mut self) -> Formula {
        Formula::BoolVar(self.fresh("unknown_value", None))
    }

    /// Proves `goal`, or reports that it cannot. `callee` is the function whose `req` it is.
    #[allow(clippy::too_many_arguments)]
    fn oblige(
        &mut self,
        env: &Env,
        kind: ObligationKind,
        label: String,
        span: Span,
        text: String,
        goal: Formula,
        hint: &str,
        callee: Option<&str>,
    ) -> bool {
        self.discharge(env, kind, label, span, text, goal, hint, callee, true)
    }

    /// With `report` off, an unproved goal leaves no trace. A proved one is always recorded: later proofs
    /// build on it, and the certificate has to show it.
    #[allow(clippy::too_many_arguments)]
    fn discharge(
        &mut self,
        env: &Env,
        kind: ObligationKind,
        label: String,
        span: Span,
        expr_text: String,
        goal: Formula,
        hint: &str,
        callee: Option<&str>,
        report: bool,
    ) -> bool {
        if self.dry || env.dead {
            return true;
        }
        let (facts, widths, found) = self.enough(env, &goal);
        if !report && !matches!(found, SmtStatus::Proved { .. }) {
            return false;
        }
        let id = format!("{}#ob{}", self.f.sig.name, self.next_ob);
        self.next_ob += 1;
        let code = kind.diag_code().to_string();
        let (line, col) = self.line_col(span);
        let cert = CertObligation {
            id: id.clone(),
            code: code.clone(),
            kind: kind.as_str().to_string(),
            label: label.clone(),
            line,
            col,
            span_start: span.start,
            span_end: span.end,
            expr_text: expr_text.clone(),
            assumptions: facts.clone(),
            goal: goal.clone(),
            var_widths: widths.clone(),
        };
        let smt2_vc = emit_single_obligation_smt2(&self.f.sig.name, &cert);
        let vc_smt2_sha256 = sha256_hex(smt2_vc.as_bytes());
        let mut status = match self.backend {
            SolverBackend::Builtin => found,
            backend => solve(backend, found, &smt2_vc),
        };
        let proved = matches!(status, SmtStatus::Proved { .. });

        // Does the proof still work without the preconditions of this function?
        let is_req = |a: &NamedAssumption| a.label.starts_with("req_");
        let relied_on_req = proved && facts.iter().any(is_req) && {
            let rest: Vec<NamedAssumption> = facts.iter().filter(|a| !is_req(a)).cloned().collect();
            !matches!(check_obligation(&rest, &goal, &widths), SmtStatus::Proved { .. })
        };
        // An `inv` that holds only because of a `req` carries it into the proofs that use the `inv`.
        if relied_on_req && kind != ObligationKind::Postcondition {
            self.used_req = true;
        }
        if proved && kind == ObligationKind::CalleeReq {
            if let Some(cn) = callee {
                self.fast_calls.insert((span.start, span.end), (cn.to_string(), vc_smt2_sha256.clone()));
            }
        }
        if let SmtStatus::Proved { ref mut unsat_core, .. } = status {
            if unsat_core.is_empty() {
                unsat_core.push("tautology_or_type_bounds".to_string());
            }
        }
        self.obligations.push(VerifiedObligation {
            id,
            fn_name: self.f.sig.name.clone(),
            kind,
            code,
            label,
            span,
            expr_text,
            hypotheses: facts.iter().map(|a| format!("[{}] {}", a.label, a.formula.format_human())).collect(),
            goal_text: goal.format_human(),
            status,
            hint: hint.to_string(),
            smt2_vc,
            vc_smt2_sha256,
            relied_on_req,
            callee_name: callee.map(str::to_string),
            cert,
        });
        proved
    }

    /// Records the last obligation as the witness that removes the check of the index at `span`.
    fn witness(&mut self, span: Span) {
        if let Some(o) = self.obligations.last().filter(|_| !self.dry) {
            self.witnesses.insert((span.start, span.end), (o.id.clone(), o.vc_smt2_sha256.clone(), o.relied_on_req));
        }
    }

    fn violation(&mut self, span: Span, message: String) {
        if !self.dry {
            self.violations.push(TotalityViolation { span, message });
        }
    }

    // ------------------------------------------------------------------------
    // Paths
    // ------------------------------------------------------------------------

    /// The path ends here. The first run goes on, to see every use of a name, and a contract only says
    /// something about its value: that it stops proves nothing about the program.
    fn kill(&self, env: &mut Env, m: Mode) {
        env.dead |= !self.dry && m != Mode::Spec;
    }

    fn guard(&self, env: &mut Env, label: &str, f: Formula) {
        if f == Formula::False {
            self.kill(env, Mode::Run);
        }
        env.assume(label, f);
    }

    /// Continues after code that ran one of `arms`, and gives the value it had. Each arm extends the facts
    /// of `env`. With `cond`, there are two arms and the first is the one where it holds.
    fn join(&mut self, env: &mut Env, arms: Vec<(Env, V)>, cond: Option<&Formula>) -> V {
        let (n, depth) = (env.facts.len(), env.slots.len());
        let both = arms.iter().all(|(e, _)| !e.dead);
        let mut arms: Vec<(Env, V)> = arms.into_iter().filter(|(e, _)| !e.dead).collect();
        if arms.len() < 2 {
            let Some((mut e, v)) = arms.pop() else {
                env.dead = true;
                return void();
            };
            e.slots.truncate(depth);
            *env = e;
            return v;
        }
        let cond = cond.filter(|_| both);
        let mut conj: Vec<Vec<Formula>> = Vec::new();
        for (e, _) in &arms {
            conj.push(e.facts[n..].iter().filter(|f| !f.def).map(|f| f.a.formula.clone()).collect());
            for f in e.facts[n..].iter().filter(|f| f.def) {
                env.push(f.a.label.clone(), f.a.formula.clone(), true);
            }
        }
        let bare = conj.iter().all(|c| c.len() <= 1);
        let mut merged = bare;
        for i in 0..depth {
            let vals: Vec<V> = arms.iter().map(|(e, _)| e.slots[i].v.clone()).collect();
            let wild = arms.iter().any(|(e, _)| e.slots[i].wild);
            let name = env.slots[i].name.clone();
            if vals.iter().any(|v| v.val != vals[0].val) {
                merged = false;
            }
            env.slots[i].v = self.merge(&name, &vals, &mut conj, cond, env.slots[i].ghost);
            env.slots[i].wild = wild;
        }
        let vals: Vec<V> = arms.into_iter().map(|(_, v)| v).collect();
        // A plain `if c { a } else { b }` stays one term.
        if let (true, Some(c), [V { ty, val: Val::Int(a) }, V { ty: tb, val: Val::Int(b) }]) = (merged, cond, &vals[..]) {
            self.unify(ty, tb);
            return V { ty: self.norm(ty), val: Val::Int(ite(c.clone(), a.clone(), b.clone())) };
        }
        let ghost = self.erased > 0 || fn_is_lemma(self.f);
        let same = vals.iter().all(|v| v.val == vals[0].val);
        let out = self.merge("value", &vals, &mut conj, cond, ghost);
        if !merged || !same {
            env.assume("if_merge", Formula::or_all(conj.into_iter().map(Formula::and_all).collect()));
        }
        out
    }

    /// One value for the one that each arm has. `conj` gets what is known about it in each arm.
    fn merge(&mut self, base: &str, vals: &[V], conj: &mut [Vec<Formula>], cond: Option<&Formula>, ghost: bool) -> V {
        for v in &vals[1..] {
            self.unify(&vals[0].ty, &v.ty);
        }
        let ty = self.norm(&vals[0].ty);
        if vals.iter().all(|v| v.val == vals[0].val) {
            return V { ty, val: vals[0].val.clone() };
        }
        let mut term = |this: &mut Self, base: &str, w: Option<IntWidth>, ts: Vec<&Term>, new: Option<Term>| {
            if ts.iter().all(|t| *t == ts[0]) {
                return ts[0].clone();
            }
            let x = new.unwrap_or_else(|| Term::var(this.fresh(base, w)));
            for (c, t) in conj.iter_mut().zip(ts) {
                c.push(Formula::Eq(x.clone(), t.clone()));
            }
            x
        };
        let ints: Option<Vec<&Term>> = vals.iter().map(|v| if let Val::Int(t) = &v.val { Some(t) } else { None }).collect();
        let floats: Option<Vec<&Term>> = vals.iter().map(|v| if let Val::Float(t) = &v.val { Some(t) } else { None }).collect();
        let bools: Option<Vec<&Formula>> = vals.iter().map(|v| if let Val::Bool(f) = &v.val { Some(f) } else { None }).collect();
        let seqs: Option<Vec<(&Term, &Term)>> = vals.iter().map(|v| if let Val::Seq(d, l) = &v.val { Some((d, l)) } else { None }).collect();
        let structs: Option<Vec<&Vec<(String, V)>>> = vals.iter().map(|v| if let Val::Struct(fs) = &v.val { Some(fs) } else { None }).collect();
        let val = if let Some(ts) = ints {
            let w = if ghost { None } else { width(&ty) };
            Val::Int(term(self, base, w, ts, None))
        } else if let Some(ts) = floats {
            Val::Float(term(self, base, None, ts, None))
        } else if let Some(fs) = bools {
            if let (Some(c), [t, e]) = (cond, &fs[..]) {
                let f = choose(c, (*t).clone(), (*e).clone());
                if formula_size(&f) <= SMALL_FORMULA {
                    return V { ty, val: Val::Bool(f) };
                }
            }
            let b = Formula::BoolVar(self.fresh(base, None));
            for (c, f) in conj.iter_mut().zip(fs) {
                c.push(iff(b.clone(), f.clone()));
            }
            Val::Bool(b)
        } else if let Some(ds) = seqs {
            let data = term(self, base, None, ds.iter().map(|d| d.0).collect(), None);
            let lens: Vec<&Term> = ds.iter().map(|d| d.1).collect();
            let elem = elem_type(&ty).cloned().unwrap_or(TypeExpr::Void);
            let new = if lens.iter().any(|l| *l != lens[0]) { Some(self.fresh_len(base, &elem)) } else { None };
            Val::Seq(data, term(self, base, None, lens, new))
        } else if let Some(fs) = structs.filter(|fs| fs.iter().all(|f| f.len() == fs[0].len())) {
            let mut out = Vec::new();
            for (k, (n, _)) in fs[0].iter().enumerate() {
                let parts: Vec<V> = fs.iter().map(|f| f[k].1.clone()).collect();
                out.push((n.clone(), self.merge(&format!("{base}_{n}"), &parts, conj, cond, ghost)));
            }
            Val::Struct(out)
        } else {
            return self.unknown(base, &ty, ghost);
        };
        V { ty, val }
    }

    // ------------------------------------------------------------------------
    // Places
    // ------------------------------------------------------------------------

    fn slot_value(&mut self, i: usize, env: &Env) -> V {
        let s = &env.slots[i];
        if s.wild { self.unknown(&s.name.clone(), &s.v.ty.clone(), s.ghost) } else { s.v.clone() }
    }

    fn field(&mut self, base: &V, f: &str, env: &mut Env) -> V {
        if let Val::Struct(fs) = &base.val {
            if let Some((_, v)) = fs.iter().find(|(n, _)| n == f) {
                let v = v.clone();
                self.note_range(&v, env);
                return v;
            }
        }
        if f == "len" {
            return self.length(base, env);
        }
        let ty = match self.norm(&base.ty) {
            t if is_simd_or_vec(&t) => named("f32"),
            t => match self.fields_of(&t).and_then(|fs| fs.into_iter().find(|(n, _)| n == f)) {
                Some((_, t)) => t,
                None => self.opaque_type(),
            },
        };
        self.unknown(f, &ty, false)
    }

    fn length(&mut self, v: &V, env: &mut Env) -> V {
        let ty = named("usize");
        match &v.val {
            Val::Seq(_, len) => {
                let elem = elem_type(&self.norm(&v.ty)).cloned().unwrap_or(TypeExpr::Void);
                self.note_len(len, &elem, env);
                V { ty, val: Val::Int(len.clone()) }
            }
            _ => self.unknown("some_len", &ty, false),
        }
    }

    fn element(&mut self, base: &V, i: &Term, env: &mut Env) -> V {
        let ty = elem_type(&self.norm(&base.ty)).cloned().unwrap_or_else(|| self.opaque_type());
        let v = match &base.val {
            Val::Seq(data, _) => self.value_at(Term::App("select".to_string(), vec![data.clone(), i.clone()]), &ty, 0),
            _ => self.unknown("elem", &ty, false),
        };
        self.note_range(&v, env);
        v
    }

    /// `0 <= i < base.len`. `e` is the whole index expression.
    fn check_index(&mut self, base: &V, i: &Term, e: &Expr, base_e: &Expr, env: &mut Env, m: Mode, witness: bool) {
        if m != Mode::Run || !self.wants_bounds {
            return;
        }
        let arr = match place_root(base_e) {
            Some(_) if !self.text(base_e.span).is_empty() => self.text(base_e.span),
            r => r.unwrap_or("value").to_string(),
        };
        let goal = match &base.val {
            Val::Seq(_, len) => {
                let elem = elem_type(&self.norm(&base.ty)).cloned().unwrap_or(TypeExpr::Void);
                self.note_len(len, &elem, env);
                Formula::and_all(vec![Formula::Ge(i.clone(), Term::int(0)), Formula::Lt(i.clone(), len.clone())])
            }
            _ => self.no_proof(),
        };
        let txt = self.text(e.span);
        let txt = if txt.is_empty() { format!("{}[{}]", arr, i.format_human()) } else { txt };
        let hint = format!("prove `0 <= idx < {arr}.len` via `req`, bounded `for i in 0..{arr}.len`, `while` `inv`, or `if idx < {arr}.len` guard");
        let ok = self.oblige(env, ObligationKind::Bounds, format!("bounds_{arr}"), e.span, txt, goal, &hint, None);
        if ok && witness && !env.dead && matches!(base_e.kind, ExprKind::Ident(_)) {
            self.witness(e.span);
        }
    }

    /// `xs[a..b]` is a slice. Its ends are cut off at those of `xs`, and a negative one counts from the back.
    /// Steps and more than one dimension give a view, which has no model.
    fn part(&mut self, b: &V, base: &Expr, args: &[SliceArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        let mut index = false;
        let mut ends = Vec::new();
        for a in args {
            let parts: Vec<&Expr> = match a {
                SliceArg::Index(x) => {
                    index = true;
                    vec![x]
                }
                SliceArg::Range { start, end, step, .. } => [start, end, step].into_iter().flatten().map(|x| &**x).collect(),
            };
            for x in parts {
                let v = self.eval(x, env, m);
                self.taint(&v.ty);
                ends.push(v);
            }
        }
        if index {
            // The shape of a view has no model, so nothing shows that the index is inside it.
            let view = V { ty: b.ty.clone(), val: Val::Other };
            self.check_index(&view, &Term::int(0), e, base, env, m, false);
        }
        // A text has no model, so nothing shows that it has this part. All of it is always there.
        if !ends.is_empty() && m == Mode::Run && self.idx.text_parts.contains(&(self.f.sig.name.clone(), e.span)) {
            let (text, goal) = (self.text(e.span), self.no_proof());
            let hint = "nothing proves that a text has these bytes, or that they are whole characters: take the part in a function without `@verify(bounds)`";
            self.oblige(env, ObligationKind::Bounds, "bounds_text".to_string(), e.span, text, goal, hint, None);
        }
        let elem = elem_type(&self.norm(&b.ty)).cloned();
        let (Some(elem), Val::Seq(_, len), Some((start, end, inclusive))) = (elem, &b.val, plain_range(args)) else {
            return V { ty: self.opaque_type(), val: Val::Other };
        };
        let v = self.unknown("part", &TypeExpr::Slice(Box::new(elem)), false);
        if let Val::Seq(_, n) = &v.val {
            env.assume("part_len", Formula::Le(n.clone(), len.clone()));
            let ends: Vec<Term> = ends.iter().map(|v| self.as_int(v)).collect();
            let from = if start.is_some() { ends[0].clone() } else { Term::int(0) };
            let to = match (end, ends.last()) {
                (Some(_), Some(x)) if inclusive => fold(Term::add(x.clone(), Term::int(1))),
                (Some(_), Some(x)) => x.clone(),
                _ => len.clone(),
            };
            // The runtime cuts an end off at half the largest `isize` first, to have room for its sums.
            let plain = ends.iter().flat_map(|x| {
                let room = Term::add(Term::mul(Term::int(4), x.clone()), Term::int(3));
                [Formula::Ge(x.clone(), Term::int(0)), Formula::Le(room, Term::var(WORD_MAX))]
            });
            let inside = [Formula::Le(from.clone(), to.clone()), Formula::Le(to.clone(), len.clone())];
            let cut = Formula::not(Formula::and_all(plain.chain(inside).collect()));
            env.assume("part_ends", Formula::or_all(vec![cut, Formula::Eq(n.clone(), Term::sub(to, from))]));
        }
        v
    }

    /// Runs the index expressions of a place, and checks them. `None` if it is not part of a variable.
    fn place(&mut self, e: &Expr, env: &mut Env, m: Mode, witness: bool) -> Option<Place> {
        match &e.kind {
            ExprKind::Ident(n) => env.find(n).map(|slot| Place { slot, steps: Vec::new() }),
            ExprKind::Field(b, f) => {
                let mut p = self.place(b, env, m, false)?;
                p.steps.push(Step::Field(f.clone()));
                Some(p)
            }
            ExprKind::Index(b, i) => {
                let p = self.place(b, env, m, false);
                let iv = self.eval(i, env, m);
                let base = match &p {
                    Some(p) => self.read(p, env),
                    None => V { ty: self.opaque_type(), val: Val::Other },
                };
                if let TypeExpr::Named(n, a) = self.norm(&base.ty) && (n == "DetMap" || n == "FastDetMap") && a.len() == 2 {
                    let mut p = p?;
                    p.steps.push(Step::Map(a[1].clone()));
                    return Some(p);
                }
                let i = self.as_int(&iv);
                self.check_index(&base, &i, e, b, env, m, witness);
                let mut p = p?;
                p.steps.push(Step::Index(i));
                Some(p)
            }
            ExprKind::IndexOr { base, key, default } => {
                let p = self.place(base, env, m, false);
                let _ = self.eval(key, env, m);
                let mut d_env = env.clone();
                let _ = self.eval(default, &mut d_env, m);
                let bv = match &p {
                    Some(p) => self.read(p, env),
                    None => V { ty: self.opaque_type(), val: Val::Other },
                };
                let val_ty = match self.norm(&bv.ty) {
                    TypeExpr::Named(n, a) if (n == "DetMap" || n == "FastDetMap") && a.len() == 2 => a[1].clone(),
                    _ => self.opaque_type(),
                };
                let mut p = p?;
                p.steps.push(Step::Map(val_ty));
                Some(p)
            }
            ExprKind::SliceIndex { base, args } => {
                let p = self.place(base, env, m, false);
                let b = match &p {
                    Some(p) => self.read(p, env),
                    None => V { ty: self.opaque_type(), val: Val::Other },
                };
                let v = self.part(&b, base, args, e, env, m);
                let mut p = p?;
                p.steps.push(Step::Part(v));
                Some(p)
            }
            _ => {
                let _ = self.eval(e, env, m);
                None
            }
        }
    }

    fn read(&mut self, p: &Place, env: &mut Env) -> V {
        let mut v = self.slot_value(p.slot, env);
        for s in &p.steps {
            v = match s {
                Step::Field(f) => self.field(&v, f, env),
                Step::Index(i) => self.element(&v, i, env),
                Step::Part(part) => part.clone(),
                Step::Map(val_ty) => self.unknown("map_val", val_ty, false),
            };
        }
        v
    }

    fn write(&mut self, p: &Place, v: V, env: &mut Env) {
        let slot = env.slots[p.slot].clone();
        let new = self.put(slot.v, &p.steps, v, env, &slot.name);
        env.slots[p.slot].v = new;
    }

    fn put(&mut self, cur: V, steps: &[Step], v: V, env: &mut Env, base: &str) -> V {
        let Some((step, rest)) = steps.split_first() else {
            self.unify(&cur.ty, &v.ty);
            return V { ty: self.norm(&cur.ty), val: v.val };
        };
        let V { ty, val } = cur;
        let val = match (step, val) {
            (Step::Field(f), Val::Struct(mut fs)) => {
                if let Some((n, x)) = fs.iter_mut().find(|(n, _)| n == f) {
                    let base = format!("{base}_{n}");
                    *x = self.put(x.clone(), rest, v, env, &base);
                }
                Val::Struct(fs)
            }
            (Step::Index(i), Val::Seq(data, len)) => {
                let new = Term::var(self.fresh(base, None));
                let elem = match &v.val {
                    Val::Int(t) | Val::Float(t) => Some(t.clone()),
                    Val::Bool(f) => Some(ite(f.clone(), Term::int(1), Term::int(0))),
                    _ => None,
                };
                if let (Some(t), true) = (elem, rest.is_empty()) {
                    let store = Term::App("store".to_string(), vec![data, i.clone(), t]);
                    env.assume(format!("store_{base}"), Formula::Eq(new.clone(), store));
                }
                Val::Seq(new, len)
            }
            (Step::Part(_), Val::Seq(_, len)) => Val::Seq(Term::var(self.fresh(base, None)), len),
            (_, val) => val,
        };
        V { ty, val }
    }

    fn writes(&self, walk: impl FnOnce(&mut Writes<'_>)) -> Vec<Write> {
        let mut w = Writes { idx: self.idx, out: Vec::new(), closures: 0 };
        walk(&mut w);
        w.out
    }

    /// Forgets everything that `ws` may change. A name stands for its innermost slot; the code may mean a
    /// variable of its own, and then too much is forgotten.
    fn havoc(&mut self, ws: &[Write], env: &mut Env) {
        for w in ws {
            let Some(i) = env.find(&w.root) else { continue };
            let s = env.slots[i].clone();
            env.slots[i].v = self.forget(s.v, &w.fields, w.reach, &s.name, s.ghost);
            env.slots[i].wild |= w.wild;
        }
    }

    fn forget(&mut self, v: V, fields: &[String], reach: Reach, base: &str, ghost: bool) -> V {
        let ty = self.norm(&v.ty);
        match (fields.split_first(), v.val) {
            (Some((f, rest)), Val::Struct(mut fs)) => {
                if let Some((n, x)) = fs.iter_mut().find(|(n, _)| n == f) {
                    let base = format!("{base}_{n}");
                    *x = self.forget(x.clone(), rest, reach, &base, ghost);
                }
                V { ty, val: Val::Struct(fs) }
            }
            (Some(_), val) => V { ty, val },
            (None, Val::Seq(_, len)) if reach == Reach::Elements || (reach == Reach::Through && matches!(ty, TypeExpr::Slice(_))) => {
                let data = Term::var(self.fresh(base, None));
                V { ty, val: Val::Seq(data, len) }
            }
            (None, val @ (Val::Int(_) | Val::Float(_) | Val::Bool(_))) if reach == Reach::Method => V { ty, val },
            _ => self.unknown(base, &ty, ghost),
        }
    }

    // ------------------------------------------------------------------------
    // Contracts
    // ------------------------------------------------------------------------

    /// The formula of a contract. What it says about code without a model is a variable of its own.
    fn spec(&mut self, e: &Expr, env: &mut Env) -> Formula {
        let (slots, dead) = (env.slots.clone(), env.dead);
        let v = self.eval(e, env, Mode::Spec);
        (env.slots, env.dead) = (slots, dead);
        self.as_bool(&v)
    }

    /// Runs `body` with other names in scope, and other values for `old(..)`.
    fn scoped<R>(&mut self, slots: Vec<Slot>, old: Vec<Slot>, env: &mut Env, body: impl FnOnce(&mut Self, &mut Env) -> R) -> R {
        let slots = std::mem::replace(&mut env.slots, slots);
        let old = std::mem::replace(&mut self.old_slots, old);
        let r = body(self, env);
        env.slots = slots;
        self.old_slots = old;
        r
    }

    /// The `inv` clauses of the struct that `v` is, on its fields.
    fn struct_inv(&mut self, v: &V, env: &mut Env) -> Vec<(String, Formula, Span)> {
        let (TypeExpr::Named(n, _), Val::Struct(fs)) = (self.norm(&v.ty), &v.val) else { return Vec::new() };
        let Some(d) = self.idx.structs.get(&n).copied() else { return Vec::new() };
        let slots: Vec<Slot> = fs.iter().map(|(n, v)| Slot::new(n, v.clone())).collect();
        let mut out = Vec::new();
        for (i, inv) in d.invariants.iter().enumerate() {
            let f = self.scoped(slots.clone(), slots.clone(), env, |this, env| this.spec(&inv.expr, env));
            out.push((inv.label.clone().unwrap_or_else(|| format!("struct_{n}_inv_{i}")), f, inv.expr.span));
        }
        out
    }

    fn check_struct_inv(&mut self, v: &V, span: Span, env: &mut Env) {
        if !(self.wants_bounds || self.wants_arith) {
            return;
        }
        let ty = self.norm(&v.ty).format();
        for (label, goal, at) in self.struct_inv(v, env) {
            let text = format!("{ty} {{ ... }} satisfies inv {}", self.text(at));
            let hint = format!("ensure constructed `{ty}` fields satisfy `struct {ty}` invariant");
            self.oblige(env, ObligationKind::StructInv, label, span, text, goal, &hint, None);
        }
    }

    /// Every way out of the function: `ens`, and the `inv` of structs that go back to the caller.
    fn postconditions(&mut self, result: V, span: Span, env: &Env, m: Mode) {
        let mut env = env.clone();
        let ghost = m == Mode::Ghost;
        let result = self.typed(result, &self.f.sig.ret.clone(), "result", ghost);
        let result = self.bind("result", result, &mut env, ghost);
        // Only what a `mut` or `out` parameter holds at the end is seen by the caller.
        let mut slots = self.old_slots.clone();
        for (i, p) in self.f.sig.params.iter().enumerate() {
            if matches!(p.mode, ParamMode::Mut | ParamMode::Out) {
                slots[i] = env.slots[i].clone();
                let v = self.slot_value(i, &env);
                if m == Mode::Run {
                    self.check_struct_inv(&v, span, &mut env);
                }
            }
        }
        if m == Mode::Run {
            self.check_struct_inv(&result, span, &mut env);
        }
        if self.f.sig.ret != TypeExpr::Void {
            slots.push(Slot::new("result", result));
        }
        env.slots = slots;
        for (i, c) in self.f.sig.contracts.iter().enumerate().filter(|(_, c)| c.kind == ContractKind::Ens) {
            let goal = self.spec(&c.expr, &mut env);
            let label = c.label.clone().unwrap_or_else(|| format!("ens_{i}"));
            let text = format!("ens {}", self.text(c.expr.span));
            let hint = "ensure return value and `mut` parameters satisfy all `ens` postconditions on every return path";
            self.oblige(&env, ObligationKind::Postcondition, label, span, text, goal, hint, None);
        }
    }

    /// The values of a `decreases` clause. A component that is not an integer measures nothing.
    fn measures(&mut self, es: &[Expr], env: &mut Env) -> Vec<Option<Term>> {
        let mut out = Vec::new();
        for e in es {
            let v = self.eval(e, env, Mode::Spec);
            let v = self.bind("measure", v, env, true);
            out.push(match v.val {
                Val::Int(t) => Some(t),
                _ => {
                    self.violation(e.span, format!("`decreases {}` is not an integer", self.text(e.span)));
                    None
                }
            });
        }
        out
    }

    // ------------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------------

    fn eval(&mut self, e: &Expr, env: &mut Env, m: Mode) -> V {
        match &e.kind {
            ExprKind::Int(n) => V { ty: self.tvar(true), val: Val::Int(Term::Const(ExactInt::from_i128(*n))) },
            ExprKind::Float(x) => {
                let (t, _) = self.known(format!("float {:x}", x.to_bits()), "float_const", None);
                // Which float type does not matter: no operation on one can trap.
                V { ty: named("f64"), val: Val::Float(t) }
            }
            ExprKind::Bool(b) => V { ty: named("bool"), val: Val::Bool(if *b { Formula::True } else { Formula::False }) },
            ExprKind::Str(_) => V { ty: named("str"), val: Val::Other },
            ExprKind::Ident(n) => self.name(n, env),
            ExprKind::Path(p) => self.path(p),
            ExprKind::Unary(op, x) => {
                let v = self.eval(x, env, m);
                self.unary(*op, v, e, env, m)
            }
            ExprKind::Cast(x, ty) => {
                let v = self.eval(x, env, m);
                self.cast(v, ty, e, env, m)
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => self.short_circuit(*op, l, r, env, m),
            ExprKind::Binary(op, l, r) => {
                let a = self.eval(l, env, m);
                let b = self.eval(r, env, m);
                self.binary(*op, a, b, e.span, &format!("arith_{}", op.as_str()), env, m)
            }
            ExprKind::Field(b, f) => {
                let v = self.eval(b, env, m);
                self.field(&v, f, env)
            }
            ExprKind::Index(b, i) => {
                let (base, iv) = if matches!(b.kind, ExprKind::Ident(_)) {
                    let iv = self.eval(i, env, m);
                    (self.eval(b, env, m), iv)
                } else {
                    let base = self.eval(b, env, m);
                    (base, self.eval(i, env, m))
                };
                if let TypeExpr::Named(n, a) = self.norm(&base.ty) && (n == "DetMap" || n == "FastDetMap") && a.len() == 2 {
                    return self.unknown("map_val", &a[1], m == Mode::Ghost);
                }
                let i = self.as_int(&iv);
                self.check_index(&base, &i, e, b, env, m, true);
                self.element(&base, &i, env)
            }
            ExprKind::IndexOr { base, key, default } => {
                let bv = self.eval(base, env, m);
                let _ = self.eval(key, env, m);
                let mut d_env = env.clone();
                let _ = self.eval(default, &mut d_env, m);
                let val_ty = match self.norm(&bv.ty) {
                    TypeExpr::Named(n, a) if (n == "DetMap" || n == "FastDetMap") && a.len() == 2 => a[1].clone(),
                    _ => self.opaque_type(),
                };
                self.unknown("map_val", &val_ty, m == Mode::Ghost)
            }
            ExprKind::SliceIndex { base, args } => {
                let b = self.eval(base, env, m);
                self.part(&b, base, args, e, env, m)
            }
            ExprKind::StructLit { name, fields, rest } => self.struct_lit(name, fields, rest.as_deref(), e, env, m),
            ExprKind::ArrayLit(xs) => {
                let ty = self.tvar(false);
                for x in xs {
                    let v = self.eval(x, env, m);
                    self.unify(&ty, &v.ty);
                }
                let data = Term::var(self.fresh("array", None));
                let n = xs.len() as i64;
                V { ty: TypeExpr::Named("Vec".to_string(), vec![ty]), val: Val::Seq(data, Term::int(n)) }
            }
            ExprKind::Repeat(x, n) => {
                let elem = self.eval(x, env, m).ty;
                self.unknown("array", &TypeExpr::Array(Box::new(elem), n.clone()), m != Mode::Run)
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => self.branch(cond, then_blk, Some(else_blk), env, m),
            ExprKind::Block(b) | ExprKind::Comptime(b) => self.block(b, env, m),
            ExprKind::Match { scrutinee, arms } => self.match_arms(scrutinee, arms, env, m),
            ExprKind::Closure { params, body } => self.closure(params, body, Vec::new(), env, m),
            ExprKind::Supervise { body, on_err } => self.supervise(body, on_err.as_ref(), env, m),
            ExprKind::Try(x) => {
                let v = self.eval(x, env, m);
                if self.closures == 0 && self.erased == 0 && m != Mode::Spec {
                    let ret = self.f.sig.ret.clone();
                    let err = self.unknown("result", &ret, m == Mode::Ghost);
                    self.postconditions(err, e.span, env, m);
                }
                let ty = match self.norm(&v.ty) {
                    TypeExpr::Result(t, _) | TypeExpr::Option(t) => *t,
                    _ => self.opaque_type(),
                };
                self.unknown("ok_value", &ty, m == Mode::Ghost)
            }
            ExprKind::Call { callee, args } => self.call(callee, args, e, env, m),
            ExprKind::MethodCall { receiver, method, args } => self.method(receiver, method, args, e, env, m),
        }
    }

    /// `Enum::Variant`, `i32::MAX`.
    fn path(&mut self, p: &[String]) -> V {
        let [ty, name] = p else { return V { ty: self.opaque_type(), val: Val::Other } };
        let ty = named(ty);
        let limit = match (width(&ty), name.as_str()) {
            (Some(IntWidth::Usize), "MAX") => Some(Term::var(WORD_MAX)),
            (Some(IntWidth::Usize), "MIN") => Some(Term::int(0)),
            (Some(IntWidth::Isize | IntWidth::MathInt), _) => None,
            (Some(w), "MAX") => w.bounds().1.map(Term::Const),
            (Some(w), "MIN") => w.bounds().0.map(Term::Const),
            _ => None,
        };
        match limit {
            Some(t) => V { ty, val: Val::Int(t) },
            None if width(&ty).is_some() || is_float(&ty) => V { ty: self.opaque_type(), val: Val::Other },
            None => V { ty, val: Val::Other },
        }
    }

    fn name(&mut self, n: &str, env: &mut Env) -> V {
        if let Some(i) = env.find(n) {
            let v = self.slot_value(i, env);
            self.note_range(&v, env);
            return v;
        }
        if let Some(v) = self.consts.get(n) {
            return v.clone();
        }
        let Some(c) = self.idx.const_decls.get(n).copied() else {
            return V { ty: self.opaque_type(), val: Val::Other };
        };
        // While its value is being worked out, the constant is unknown: a cycle ends here.
        let v = self.unknown(n, &c.ty, false);
        self.consts.insert(n.to_string(), v.clone());
        let mut empty = Env { slots: Vec::new(), facts: Vec::new(), dead: false };
        let value = self.eval(&c.value, &mut empty, Mode::Spec);
        let value = self.typed(value, &c.ty, n, false);
        let simple = match &value.val {
            Val::Int(t) => matches!(t, Term::Const(_)),
            Val::Bool(f) => matches!(f, Formula::True | Formula::False),
            Val::Seq(_, l) => matches!(l, Term::Const(_)),
            _ => true,
        };
        if simple {
            self.consts.insert(n.to_string(), value.clone());
            return value;
        }
        v
    }

    fn unary(&mut self, op: UnOp, v: V, e: &Expr, env: &mut Env, m: Mode) -> V {
        let ty = self.norm(&v.ty);
        match (op, &v.val) {
            (UnOp::Not, Val::Bool(f)) => V { ty, val: Val::Bool(Formula::not(f.clone())) },
            (UnOp::Not, Val::Int(t)) => {
                let (r, _) = self.known(format!("bitnot {t:?}"), "bitnot", width(&ty));
                V { ty, val: Val::Int(r) }
            }
            (UnOp::Neg, Val::Int(t)) => {
                let w = width(&ty);
                // `-128` is one number and is checked as one; `-(-128)` is arithmetic.
                let number = matches!(&e.kind, ExprKind::Unary(_, x) if matches!(x.kind, ExprKind::Int(_)));
                let run = m == Mode::Run && self.wants_arith && !number && !w.is_some_and(IntWidth::is_unsigned);
                if run && w.is_none() && matches!(t, Term::Const(_)) {
                    let negated = fold(Term::Neg(Box::new(t.clone())));
                    self.untyped.push((env.clone(), ty.clone(), negated, "neg_overflow".to_string(), e.span));
                } else if run {
                    let goal = Self::above_lowest(t, w);
                    let hint = "negation of signed MIN overflows; constrain operand `x > T::MIN`";
                    self.oblige(env, ObligationKind::Overflow, "neg_overflow".to_string(), e.span, self.text(e.span), goal, hint, None);
                }
                V { ty, val: Val::Int(fold(Term::Neg(Box::new(t.clone())))) }
            }
            (UnOp::Neg, Val::Float(t)) => V { val: Val::Float(self.float_op("neg", &[t.clone()])), ty },
            (UnOp::Neg, _) if self.is_unknown(&ty) => {
                if m == Mode::Run && self.wants_arith {
                    let goal = self.no_proof();
                    let hint = "the type of the operand is not known here; write it in a `let`";
                    self.oblige(env, ObligationKind::Overflow, "neg_overflow".to_string(), e.span, self.text(e.span), goal, hint, None);
                }
                self.unknown("neg", &ty, false)
            }
            _ => self.unknown("unary", &ty, false),
        }
    }

    fn float_op(&mut self, op: &str, args: &[Term]) -> Term {
        self.known(format!("float {op} {args:?}"), "float", None).0
    }

    /// `as` keeps a value that fits the new type and wraps any other. Floats saturate.
    fn cast(&mut self, v: V, dst: &TypeExpr, e: &Expr, env: &mut Env, m: Mode) -> V {
        let (src, dst) = (self.norm(&v.ty), self.norm(dst));
        if is_float(&dst) {
            let mut ts = Vec::new();
            let val = match Self::terms_of(&v, &mut ts) {
                Some(()) if ts.len() == 1 => self.float_op(&format!("{} as {}", src.format(), dst.format()), &ts),
                _ => Term::var(self.fresh("float", None)),
            };
            return V { ty: dst, val: Val::Float(val) };
        }
        let Some(w) = width(&dst) else { return self.unknown("cast", &dst, false) };
        let t = match &v.val {
            Val::Bool(f) => return V { ty: dst, val: Val::Int(ite(f.clone(), Term::int(1), Term::int(0))) },
            Val::Float(t) => {
                let (r, _) = self.known(format!("float as {} {t:?}", dst.format()), "fcast", Some(w));
                return V { ty: dst, val: Val::Int(r) };
            }
            Val::Int(t) => t.clone(),
            _ => return self.unknown("cast", &dst, false),
        };
        let from = width(&src);
        if w == IntWidth::MathInt || from == Some(w) || self.always_fits(&t, from, w, m) {
            return V { ty: dst, val: Val::Int(t) };
        }
        let goal = self.fits(&t, Some(w), m != Mode::Run || !from.is_some_and(IntWidth::is_unsigned), true);
        let label = format!("cast_{}", dst.format());
        let hint = format!("prove value fits inside `{}` before casting", dst.format());
        let must = m == Mode::Run && self.wants_arith;
        if self.discharge(env, ObligationKind::Overflow, label, e.span, self.text(e.span), goal.clone(), &hint, None, must) {
            return V { ty: dst, val: Val::Int(t) };
        }
        let (r, new) = self.known(format!("as {} {t:?}", dst.format()), "wrapped", Some(w));
        if let (Term::Var(x), true) = (&r, new) {
            let all = self.fits(&t, Some(w), true, true);
            self.define(x, "cast", Formula::or_all(vec![Formula::not(all), Formula::Eq(r.clone(), t)]));
        }
        V { ty: dst, val: Val::Int(r) }
    }

    /// `l op r` on numbers. `label` names the obligation on the result, `span` is where codegen looks it up.
    fn binary(&mut self, op: BinOp, a: V, b: V, span: Span, label: &str, env: &mut Env, m: Mode) -> V {
        if op.is_shift() {
            return self.shift(op == BinOp::Shr, &a, &b, span, env, m);
        }
        self.unify(&a.ty, &b.ty);
        let (ta, tb) = (self.norm(&a.ty), self.norm(&b.ty));
        // One integer operand makes the other one an integer too, even if nothing is known about it.
        let int = [&ta, &tb].into_iter().find(|t| self.is_int(t)).cloned();
        let (a, b) = match int {
            Some(t) if !is_float(&ta) && !is_float(&tb) && !is_simd_or_vec(&ta) && !is_simd_or_vec(&tb) => {
                (self.typed(a, &t, "value", false), self.typed(b, &t, "value", false))
            }
            _ => (a, b),
        };
        let (ta, tb) = (self.norm(&a.ty), self.norm(&b.ty));
        let boolean = |f| V { ty: named("bool"), val: Val::Bool(f) };
        if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            return boolean(self.compare(op, &a, &b));
        }
        if is_simd_or_vec(&ta) || is_simd_or_vec(&tb) {
            return V { ty: if is_simd_or_vec(&ta) { ta } else { tb }, val: Val::Other };
        }
        if is_float(&ta) || is_float(&tb) {
            let ty = if is_float(&ta) { ta } else { tb };
            let (mut x, mut y) = (Vec::new(), Vec::new());
            let known = Self::terms_of(&a, &mut x).and(Self::terms_of(&b, &mut y)).is_some() && x.len() == 1 && y.len() == 1;
            x.append(&mut y);
            let t = if known { self.float_op(op.as_str(), &x) } else { Term::var(self.fresh("float", None)) };
            return V { ty, val: Val::Float(t) };
        }
        if let (Val::Bool(x), Val::Bool(y)) = (&a.val, &b.val) {
            let (x, y) = (x.clone(), y.clone());
            match op {
                BinOp::BitAnd => return boolean(Formula::and_all(vec![x, y])),
                BinOp::BitOr => return boolean(Formula::or_all(vec![x, y])),
                BinOp::BitXor => return boolean(Formula::not(iff(x, y))),
                _ => {}
            }
        }
        let run = m == Mode::Run;
        let text = self.text(span);
        let is_div = matches!(op, BinOp::Div | BinOp::Mod);
        let can_overflow = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul);
        let (Val::Int(x), Val::Int(y)) = (&a.val, &b.val) else {
            if run && (self.is_unknown(&ta) || self.is_unknown(&tb)) {
                let hint = "the type of the operands is not known here; write it in a `let`";
                if is_div && (self.wants_arith || self.wants_bounds) {
                    let goal = self.no_proof();
                    self.oblige(env, ObligationKind::DivZero, "div_nonzero".to_string(), span, text, goal, hint, None);
                } else if can_overflow && self.wants_arith {
                    let goal = self.no_proof();
                    self.oblige(env, ObligationKind::Overflow, label.to_string(), span, text, goal, hint, None);
                }
            }
            return self.unknown("value", &ta, false);
        };
        let (x, y) = (x.clone(), y.clone());
        let w = width(&ta).or(width(&tb));
        let unsigned = w.is_some_and(IntWidth::is_unsigned);
        if is_div && run && (self.wants_arith || self.wants_bounds) {
            let assign = label.starts_with("assign");
            let l = if assign { "div_assign_nonzero" } else { "div_nonzero" };
            let hint = "prove divisor `!= 0` via `req`, loop invariant, or `if d == 0 { ret ...; }` guard";
            self.oblige(env, ObligationKind::DivZero, l.to_string(), span, text.clone(), Formula::Ne(y.clone(), Term::int(0)), hint, None);
            if self.wants_arith && !unsigned && w != Some(IntWidth::MathInt) {
                let goal = Formula::or_all(vec![Self::above_lowest(&x, w), Formula::Ne(y.clone(), Term::int(-1))]);
                let hint = "signed `T::MIN / -1` overflows; exclude `a == T::MIN && b == -1`";
                self.oblige(env, ObligationKind::Overflow, "div_min_neg1".to_string(), span, text.clone(), goal, hint, None);
            }
        }
        let t = match op {
            BinOp::Add => Term::add(x, y),
            BinOp::Sub => Term::sub(x, y),
            BinOp::Mul => Term::mul(x, y),
            BinOp::Div => Term::div(x, y),
            BinOp::Mod => Term::rem(x, y),
            BinOp::BitAnd => Term::BitAnd(Box::new(x), Box::new(y)),
            _ => return V { val: Val::Int(self.bit_op(op, x, y, w)), ty: ta },
        };
        let t = fold(t);
        if can_overflow && run && self.wants_arith && w.is_none() {
            self.untyped.push((env.clone(), ta.clone(), t.clone(), label.to_string(), span));
        } else if let (true, Some(w)) = (can_overflow && run && self.wants_arith && w != Some(IntWidth::MathInt), w) {
            let goal = self.fits(&t, Some(w), !unsigned || op == BinOp::Sub, !unsigned || op != BinOp::Sub);
            let hint = if w == IntWidth::Usize && op != BinOp::Sub {
                let other = if op == BinOp::Add { ", or compare without adding: `i < n && n - i > 1`" } else { "" };
                format!("`{text}` can be more than a `usize` holds, and on wasm32 that is 4294967295; a `req` or `inv` has to keep it below that{other}")
            } else {
                format!("arithmetic `{text}` can overflow/underflow `{w:?}`; tighten `req`/`inv` or rewrite without overflow (e.g. `lo + (hi - lo) / 2`)")
            };
            self.oblige(env, ObligationKind::Overflow, label.to_string(), span, text, goal, &hint, None);
        }
        V { ty: ta, val: Val::Int(t) }
    }

    /// `|` and `^`: the solver has no term for them, but it can know how large the result gets.
    fn bit_op(&mut self, op: BinOp, x: Term, y: Term, w: Option<IntWidth>) -> Term {
        // The bits of two numbers do not depend on how many of them the type has.
        if let (Term::Const(a), Term::Const(b)) = (&x, &y)
            && let (Some(a), Some(b)) = (a.to_i128(), b.to_i128())
        {
            return Term::Const(ExactInt::from_i128(if op == BinOp::BitOr { a | b } else { a ^ b }));
        }
        let (r, new) = self.known(format!("{} {x:?} {y:?}", op.as_str()), if op == BinOp::BitOr { "bitor" } else { "bitxor" }, w);
        if let (Term::Var(v), true, true) = (&r, new, w.is_some_and(IntWidth::is_unsigned)) {
            let mut all = vec![Formula::Le(r.clone(), Term::add(x.clone(), y.clone()))];
            if op == BinOp::BitOr {
                all.extend([Formula::Ge(r.clone(), x.clone()), Formula::Ge(r.clone(), y.clone())]);
            }
            // The operands of a ghost expression may be negative.
            let natural = Formula::and_all(vec![Formula::Ge(x.clone(), Term::int(0)), Formula::Ge(y.clone(), Term::int(0))]);
            let fact = Formula::and_all(all);
            let sure = [&x, &y].iter().all(|t| self.range(t).lo.is_some_and(|l| !l.is_neg()));
            self.define(v, "bits", if sure { fact } else { Formula::or_all(vec![Formula::not(natural), fact]) });
        }
        r
    }

    fn compare(&mut self, op: BinOp, a: &V, b: &V) -> Formula {
        match (&a.val, &b.val) {
            (Val::Int(x), Val::Int(y)) => {
                let (x, y) = (x.clone(), y.clone());
                if let (Term::Const(p), Term::Const(q)) = (&x, &y) {
                    let holds = match op {
                        BinOp::Eq => p == q,
                        BinOp::Ne => p != q,
                        BinOp::Lt => p < q,
                        BinOp::Le => p <= q,
                        BinOp::Gt => p > q,
                        _ => p >= q,
                    };
                    return if holds { Formula::True } else { Formula::False };
                }
                match op {
                    BinOp::Eq => Formula::Eq(x, y),
                    BinOp::Ne => Formula::Ne(x, y),
                    BinOp::Lt => Formula::Lt(x, y),
                    BinOp::Le => Formula::Le(x, y),
                    BinOp::Gt => Formula::Gt(x, y),
                    _ => Formula::Ge(x, y),
                }
            }
            (Val::Bool(x), Val::Bool(y)) if matches!(op, BinOp::Eq | BinOp::Ne) => {
                let same = iff(x.clone(), y.clone());
                if op == BinOp::Eq { same } else { Formula::not(same) }
            }
            // With a NaN, `!(a < b)` does not say `a >= b`: the comparisons have nothing to do with each other.
            (Val::Float(x), Val::Float(y)) => {
                let (name, x, y) = match op {
                    BinOp::Gt => ("<", y, x),
                    BinOp::Ge => ("<=", y, x),
                    BinOp::Eq | BinOp::Ne if format!("{x:?}") > format!("{y:?}") => ("==", y, x),
                    BinOp::Eq | BinOp::Ne => ("==", x, y),
                    BinOp::Lt => ("<", x, y),
                    _ => ("<=", x, y),
                };
                let key = format!("float {name} {x:?} {y:?}");
                let b = match self.known(key, "float_cmp", None).0 {
                    Term::Var(v) => Formula::BoolVar(v),
                    _ => return Formula::BoolVar(self.fresh("cond", None)),
                };
                if op == BinOp::Ne { Formula::not(b) } else { b }
            }
            _ => Formula::BoolVar(self.fresh("cond", None)),
        }
    }

    fn short_circuit(&mut self, op: BinOp, l: &Expr, r: &Expr, env: &mut Env, m: Mode) -> V {
        let lv = self.eval(l, env, m);
        let lf = self.as_bool(&lv);
        let runs = if op == BinOp::And { lf.clone() } else { Formula::not(lf.clone()) };
        let mut inner = env.clone();
        self.guard(&mut inner, "short_circuit", runs.clone());
        let guarded = inner.facts.len();
        let rv = self.eval(r, &mut inner, m);
        let rf = self.as_bool(&rv);
        let same = !inner.dead && inner.slots.iter().zip(&env.slots).all(|(a, b)| a.v == b.v && a.wild == b.wild);
        if same {
            for f in &inner.facts[guarded..] {
                if f.def {
                    env.push(f.a.label.clone(), f.a.formula.clone(), true);
                } else {
                    env.assume(f.a.label.clone(), Formula::or_all(vec![Formula::not(runs.clone()), f.a.formula.clone()]));
                }
            }
        } else {
            let mut skipped = env.clone();
            self.guard(&mut skipped, "short_circuit", Formula::not(runs.clone()));
            self.join(env, vec![(inner, void()), (skipped, void())], Some(&runs));
        }
        let f = if op == BinOp::And { Formula::and_all(vec![lf, rf]) } else { Formula::or_all(vec![lf, rf]) };
        V { ty: named("bool"), val: Val::Bool(f) }
    }

    fn struct_lit(&mut self, name: &str, fields: &[(String, Expr)], rest: Option<&Expr>, e: &Expr, env: &mut Env, m: Mode) -> V {
        let mut given = Vec::new();
        for (n, x) in fields {
            let v = self.eval(x, env, m);
            given.push((n.clone(), v));
        }
        let rest = rest.map(|r| self.eval(r, env, m));
        let ty = match self.idx.structs.get(name) {
            Some(d) => {
                let args = d.type_params.iter().map(|_| self.tvar(false)).collect();
                TypeExpr::Named(name.to_string(), args)
            }
            None => named(name),
        };
        let Some(decl) = self.fields_of(&ty) else {
            given.iter().for_each(|(_, v)| self.taint(&v.ty));
            return V { ty, val: Val::Other };
        };
        let ghost = m == Mode::Ghost;
        let mut out = Vec::new();
        for (n, ft) in decl {
            let v = match (given.iter().find(|(g, _)| *g == n), &rest) {
                (Some((_, v)), _) => v.clone(),
                (None, Some(r)) => self.field(&r.clone(), &n, env),
                (None, None) => V { ty: ft.clone(), val: Val::Other },
            };
            let base = format!("{name}_{n}");
            let v = self.typed(v, &ft, &base, ghost);
            out.push((n, self.bind(&base, v, env, ghost)));
        }
        let v = V { ty, val: Val::Struct(out) };
        if m == Mode::Run {
            self.check_struct_inv(&v, e.span, env);
        }
        v
    }

    fn branch(&mut self, cond: &Expr, then_blk: &Block, else_blk: Option<&Block>, env: &mut Env, m: Mode) -> V {
        let c = self.eval(cond, env, m);
        if env.dead {
            return void();
        }
        let c = self.as_bool(&c);
        let mut t = env.clone();
        self.guard(&mut t, "if_then", c.clone());
        let mut e = env.clone();
        self.guard(&mut e, "if_else", Formula::not(c.clone()));
        let tv = self.block(then_blk, &mut t, m);
        let ev = else_blk.map_or_else(void, |b| self.block(b, &mut e, m));
        self.join(env, vec![(t, tv), (e, ev)], Some(&c))
    }

    fn against_number(&mut self, op: BinOp, v: &V, n: i128) -> Formula {
        let lit = V { ty: self.tvar(true), val: Val::Int(Term::Const(ExactInt::from_i128(n))) };
        self.unify(&lit.ty, &v.ty);
        self.compare(op, v, &lit)
    }

    /// What it means that `v` fits a pattern. `names` gets the value of its name in each alternative, with the case in
    /// which the name has it. `at` is the way into the value that the `match` looks at.
    fn fits_pattern(&mut self, p: &Pattern, v: &V, at: &str, seen: &mut Seen, names: &mut Vec<(String, Formula, V)>, ghost: bool) -> Formula {
        let mut same = |this: &mut Self, part: &str| {
            let new = || Formula::BoolVar(this.fresh("matches", None));
            seen.tests.entry(format!("{at}{part}")).or_insert_with(new).clone()
        };
        match &p.kind {
            PatternKind::Wildcard => Formula::True,
            PatternKind::Int(_) | PatternKind::Byte(_) | PatternKind::Range { .. } => match p.numbers().unwrap_or_default() {
                (Some(a), Some(b)) if a == b => self.against_number(BinOp::Eq, v, a),
                (from, to) => {
                    let from = from.map_or(Formula::True, |n| self.against_number(BinOp::Ge, v, n));
                    let to = to.map_or(Formula::True, |n| self.against_number(BinOp::Le, v, n));
                    Formula::and_all(vec![from, to])
                }
            },
            PatternKind::Bool(b) => {
                let f = self.as_bool(v);
                if *b { f } else { Formula::not(f) }
            }
            PatternKind::Str(s) => same(self, &format!("{s:?}")),
            PatternKind::Variant { variant, of: None, .. } => same(self, variant),
            PatternKind::Variant { enum_name, variant, of: Some(p) } => {
                let below = format!("{at}{variant}::");
                if !seen.held.contains_key(&below) {
                    let ty = self.payload(enum_name.as_deref(), variant, &v.ty);
                    let base = p.names().first().map_or("held", |n| n.as_str());
                    let held = self.unknown(base, &ty, ghost);
                    seen.held.insert(below.clone(), held);
                }
                let test = seen.tests.entry(format!("{at}{variant}")).or_insert_with(|| Formula::BoolVar(self.fresh("matches", None))).clone();
                let held = seen.held[&below].clone();
                let first = names.len();
                let inner = self.fits_pattern(p, &held, &below, seen, names, ghost);
                for (_, case, _) in &mut names[first..] {
                    *case = Formula::and_all(vec![test.clone(), case.clone()]);
                }
                Formula::and_all(vec![test, inner])
            }
            // A constant is compared. Any other name fits everything.
            PatternKind::Name(n) if self.idx.const_decls.contains_key(n) => {
                let mut empty = Env { slots: Vec::new(), facts: Vec::new(), dead: false };
                let c = self.name(n, &mut empty);
                self.compare(BinOp::Eq, v, &c)
            }
            PatternKind::Name(n) if n.starts_with(|c: char| c.is_uppercase()) => same(self, n),
            PatternKind::Name(n) => {
                names.push((n.clone(), Formula::True, v.clone()));
                Formula::True
            }
            PatternKind::Any(all) => {
                let mut tests = Vec::new();
                for p in all {
                    let first = names.len();
                    let test = self.fits_pattern(p, v, at, seen, names, ghost);
                    for (_, case, _) in &mut names[first..] {
                        *case = Formula::and_all(vec![test.clone(), case.clone()]);
                    }
                    tests.push(test);
                }
                Formula::or_all(tests)
            }
        }
    }

    fn match_arms(&mut self, scrutinee: &Expr, arms: &[MatchArm], env: &mut Env, m: Mode) -> V {
        let s = self.eval(scrutinee, env, m);
        if env.dead {
            return void();
        }
        let s = self.bind("matched", s, env, m != Mode::Run);
        let mut out = Vec::new();
        let mut seen = Seen::default();
        // What the later arms know: the ones before did not run, and what their conditions showed.
        let mut not_taken: Vec<Formula> = Vec::new();
        let mut later: Vec<Rc<Fact>> = Vec::new();
        let mut written: Vec<Write> = Vec::new();
        for a in arms {
            let mut e = env.clone();
            let depth = e.slots.len();
            e.facts.extend(later.iter().cloned());
            self.havoc(&written, &mut e);
            let mut names = Vec::new();
            let test = self.fits_pattern(&a.pattern, &s, "", &mut seen, &mut names, m != Mode::Run);
            let bound = match &names[..] {
                [] => None,
                [(n, _, v)] => Some((n.clone(), v.clone())),
                [(n, ..), ..] => {
                    let vals: Vec<V> = names.iter().map(|(.., v)| v.clone()).collect();
                    let mut known = vec![Vec::new(); vals.len()];
                    let v = self.merge(n, &vals, &mut known, None, m != Mode::Run);
                    for ((_, case, _), known) in names.iter().zip(known) {
                        e.push("match_name".to_string(), Formula::implies(case.clone(), Formula::and_all(known)), true);
                    }
                    Some((n.clone(), v))
                }
            };
            let mut all = not_taken.clone();
            all.push(test.clone());
            self.guard(&mut e, "match_arm", Formula::and_all(all));
            if let Some((n, v)) = bound {
                e.slots.push(Slot { ghost: m == Mode::Ghost, ..Slot::new(&n, v) });
            }
            let mut taken = test.clone();
            if let Some(c) = a.cond.as_ref().filter(|_| !e.dead) {
                let before = e.facts.len();
                let v = self.eval(c, &mut e, m);
                // A condition that does not end leaves nothing for the later arms either.
                if !e.dead {
                    let holds = self.as_bool(&v);
                    for f in e.facts.iter().skip(before) {
                        later.push(if f.def { f.clone() } else { fact(f.a.label.clone(), Formula::implies(test.clone(), f.a.formula.clone()), false) });
                    }
                    written.extend(self.writes(|w| walk_expr(w, c)));
                    self.guard(&mut e, "arm_condition", holds.clone());
                    taken = Formula::and_all(vec![test, holds]);
                }
            }
            not_taken.push(Formula::not(taken));
            let v = if e.dead { void() } else { self.eval(&a.body, &mut e, m) };
            e.slots.truncate(depth);
            out.push((e, v));
        }
        if out.is_empty() {
            return void();
        }
        self.join(env, out, None)
    }

    fn payload(&mut self, enum_name: Option<&str>, variant: &str, scrutinee: &TypeExpr) -> TypeExpr {
        match (variant, self.norm(scrutinee)) {
            ("Some", TypeExpr::Option(t)) | ("Ok", TypeExpr::Result(t, _)) | ("Err", TypeExpr::Result(_, t)) => *t,
            (_, t) => {
                let of = |n: &str| self.idx.enums.get(n).filter(|d| d.type_params.is_empty()).copied();
                let decl = enum_name.and_then(of).or_else(|| match &t {
                    TypeExpr::Named(n, _) => of(n),
                    _ => None,
                });
                let ty = decl.and_then(|d| d.variants.iter().find(|v| v.name == variant)).and_then(|v| v.payload.clone());
                ty.unwrap_or_else(|| self.opaque_type())
            }
        }
    }

    /// A closure may run any number of times, later, and at the same time as itself.
    fn closure(&mut self, params: &[String], body: &Expr, args: Vec<(V, Vec<Formula>)>, env: &mut Env, m: Mode) -> V {
        let ws = self.writes(|w| walk_expr(w, body));
        let mut c = env.clone();
        self.havoc(&ws, &mut c);
        let mut args = args.into_iter();
        for (k, p) in params.iter().enumerate() {
            let v = match args.next() {
                Some((v, facts)) => {
                    facts.into_iter().for_each(|f| c.assume("closure_arg", f));
                    v
                }
                None => {
                    let ty = self.opaque_type();
                    self.learn(body.span, PARAMS + k, &ty);
                    self.unknown(p, &ty, false)
                }
            };
            c.slots.push(Slot::new(p, v));
        }
        let frames = std::mem::take(&mut self.frames);
        self.closures += 1;
        let _ = self.eval(body, &mut c, m);
        self.closures -= 1;
        self.frames = frames;
        for w in &ws {
            if let Some(i) = env.find(&w.root) {
                env.slots[i].wild = true;
            }
        }
        V { ty: self.opaque_type(), val: Val::Other }
    }

    /// The body may stop anywhere, so afterwards everything it writes is unknown.
    fn supervise(&mut self, body: &Block, on_err: Option<&Block>, env: &mut Env, m: Mode) -> V {
        let ws = self.writes(|w| {
            walk_block(w, body);
            on_err.into_iter().for_each(|b| walk_block(w, b));
        });
        let frames = std::mem::take(&mut self.frames);
        self.closures += 1;
        let mut ty = self.opaque_type();
        for (i, b) in std::iter::once(body).chain(on_err).enumerate() {
            let mut inner = env.clone();
            if i > 0 {
                self.havoc(&ws, &mut inner);
            }
            let v = self.block(b, &mut inner, m);
            if !inner.dead && v.ty != TypeExpr::Void {
                ty = v.ty;
            }
        }
        self.closures -= 1;
        self.frames = frames;
        self.havoc(&ws, env);
        self.unknown("supervised", &ty, false)
    }

    // ------------------------------------------------------------------------
    // Calls
    // ------------------------------------------------------------------------

    fn call(&mut self, callee: &Expr, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        if let ExprKind::Ident(n) = &callee.kind {
            if env.find(n).is_none() {
                if n == "old" && args.len() == 1 {
                    let slots = self.old_slots.clone();
                    return self.scoped(slots.clone(), slots, env, |this, env| this.eval(&args[0].expr, env, m));
                }
                if n == "proof_assert" && args.len() == 1 {
                    self.proof_assert(&args[0].expr, e, env);
                    return void();
                }
                if let Some(f) = self.idx.fns.get(n).copied() {
                    return if m == Mode::Spec { self.apply(f, args, env) } else { self.call_fn(f, args, e, env, m) };
                }
                return self.call_library(n, args, e, env, m);
            }
        }
        if let ExprKind::Path(p) = &callee.kind {
            if let (Some(simd), Some("load")) = (p.first().and_then(|t| simd_type(t)), p.get(1).map(String::as_str)) {
                return self.simd_load(simd, args, e, env, m);
            }
            let vals = self.args(None, args, env, m);
            if m == Mode::Run && self.wants_bounds && vector_gather(callee, args).is_some() {
                let (goal, hint) = (self.no_proof(), "the lanes of a vector are not known here: read `xs[i]` with an `i` that `req`, `inv` or a guard keeps in range");
                self.oblige(env, ObligationKind::Bounds, "bounds_gather".to_string(), e.span, self.text(e.span), goal, hint, None);
            }
            // `u32::pow(x, k)` is `x.pow(k)`.
            if let (Some(name), Some(_), Mode::Run) = (p.last(), p.first().and_then(|t| width(&named(t))), m) {
                self.method_stops(name, None, e, env);
            }
            self.forget_written(&vals, Reach::Whole, env);
            let ty = match p.first() {
                Some(t) if simd_type(t).is_some() || self.idx.enums.contains_key(t) => named(t),
                _ => self.opaque_type(),
            };
            return V { ty, val: Val::Other };
        }
        // The value of a variable: a closure. What it writes is already wild.
        let _ = self.eval(callee, env, m);
        let vals = self.args(None, args, env, m);
        self.forget_written(&vals, Reach::Whole, env);
        let ty = self.opaque_type();
        self.learn_result(e, &ty, m);
        self.unknown("closure_result", &ty, false)
    }

    fn proof_assert(&mut self, cond: &Expr, e: &Expr, env: &mut Env) {
        let goal = self.spec(cond, env);
        let hint = "strengthen preceding `inv`, `req`, or add an intermediate `proof_assert` / `@lemma`";
        if self.oblige(env, ObligationKind::ProofAssert, "proof_assert".to_string(), e.span, self.text(e.span), goal.clone(), hint, None) {
            env.assume("proof_assert", goal);
        }
    }

    /// Evaluates the arguments in the order of the generated code. Those that the callee may write to
    /// also give their place.
    fn args(&mut self, callee: Option<&FnDecl>, args: &[CallArg], env: &mut Env, m: Mode) -> Vec<(V, Option<Place>)> {
        let written = |i: usize| {
            let by = |m: ParamMode| matches!(m, ParamMode::Mut | ParamMode::Out);
            by(args[i].mode) || callee.and_then(|f| f.sig.params.get(i)).is_some_and(|p| by(p.mode))
        };
        let roots: Vec<&str> = (0..args.len()).filter(|i| written(*i)).filter_map(|i| place_root(&args[i].expr)).collect();
        let values_first = (0..args.len()).any(|i| !written(i) && roots.iter().any(|r| mentions(&args[i].expr, r)));
        let mut order: Vec<usize> = (0..args.len()).collect();
        if values_first {
            order.sort_by_key(|i| written(*i));
        }
        let mut out: Vec<(V, Option<Place>)> = args.iter().map(|_| (void(), None)).collect();
        for i in order {
            out[i] = if written(i) {
                let p = self.place(&args[i].expr, env, m, false);
                if p.is_none() {
                    // Not a place, but perhaps a way to one.
                    let ws = self.writes(|w| w.add(&args[i].expr, Reach::Whole, true));
                    self.havoc(&ws, env);
                }
                (V { ty: self.opaque_type(), val: Val::Other }, p)
            } else {
                (self.eval(&args[i].expr, env, m), None)
            };
        }
        for (v, p) in &mut out {
            if let Some(p) = p {
                *v = self.read(p, env);
            }
        }
        out
    }

    /// After code without a model: what it may have written is unknown, and it may decide the types.
    fn forget_written(&mut self, vals: &[(V, Option<Place>)], reach: Reach, env: &mut Env) {
        for (v, p) in vals {
            self.taint(&v.ty);
            if let Some(p) = p {
                let s = env.slots[p.slot].clone();
                let cur = self.read(p, env);
                let new = self.forget(cur, &[], reach, &s.name, s.ghost);
                self.write(p, new, env);
            }
        }
    }

    /// `f(args)` in a formula: the same arguments give the same result.
    fn apply(&mut self, f: &'a FnDecl, args: &[CallArg], env: &mut Env) -> V {
        let mut vals = Vec::new();
        for a in args {
            vals.push(self.eval(&a.expr, env, Mode::Spec));
        }
        match self.application(f, &vals) {
            Some(v) => {
                self.note_range(&v, env);
                v
            }
            None => self.unknown("applied", &f.sig.ret, false),
        }
    }

    fn application(&mut self, f: &FnDecl, args: &[V]) -> Option<V> {
        if !self.idx.pure_fns.contains(&f.sig.name) || args.len() != f.sig.params.len() {
            return None;
        }
        let mut ts = Vec::new();
        for a in args {
            Self::terms_of(a, &mut ts)?;
        }
        let ret = f.sig.ret.clone();
        let scalar = width(&ret).is_some() || is_float(&ret) || is_bool(&ret);
        scalar.then(|| self.value_at(Term::App(format!("fn_{}", f.sig.name), ts), &ret, 0))
    }

    fn call_fn(&mut self, f: &'a FnDecl, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        let name = f.sig.name.clone();
        let ghost = m == Mode::Ghost;
        let total = fn_wants_total(f) || fn_is_lemma(f);
        if self.wants_total && !total && self.idx.diverges.contains(&name) {
            self.violation(
                e.span,
                format!(
                    "`@total` function `{}` cannot call non-total `{name}` (mark `{name}` as `@total` with `decreases`)",
                    self.f.sig.name
                ),
            );
        }
        let vals = self.args(Some(f), args, env, m);
        if env.dead {
            return void();
        }

        // A type parameter stands for another type at every call.
        let map: HashMap<String, TypeExpr> = f.sig.type_params.iter().map(|t| (t.name.clone(), self.tvar(false))).collect();
        let mut pre = Vec::new();
        for (i, p) in f.sig.params.iter().enumerate() {
            let ty = subst(&p.ty, &map);
            let v = vals.get(i).map_or_else(|| V { ty: ty.clone(), val: Val::Other }, |(v, _)| v.clone());
            let given = v.clone();
            let v = self.typed(v, &ty, &p.name, false);
            // The proof of the callee is about values of the parameter's type. Ghost arithmetic can leave it.
            if let (true, Val::Int(t), Some(w)) = (ghost, &given.val, width(&ty)) {
                if !self.always_fits(t, None, w, m) {
                    let goal = self.fits(t, Some(w), true, true);
                    let text = format!("argument `{}` of `{name}` fits `{}`", p.name, ty.format());
                    let hint = format!("ghost numbers are unbounded: show that the value fits `{}`", ty.format());
                    self.oblige(env, ObligationKind::CalleeReq, format!("arg_{}_fits", p.name), e.span, text, goal, &hint, None);
                }
            }
            let v = self.bind(&p.name, v, env, ghost);
            pre.push(Slot::new(&p.name, v));
        }

        // What the callee takes for granted.
        let mut reqs: Vec<Contract> = f.sig.contracts.iter().filter(|c| c.kind == ContractKind::Req).cloned().collect();
        if fn_needs_verification(f) {
            reqs.extend(implied_reqs(f, self.idx));
        }
        for (i, c) in reqs.iter().enumerate() {
            let goal = self.scoped(pre.clone(), pre.clone(), env, |this, env| this.spec(&c.expr, env));
            let label = c.label.clone().unwrap_or_else(|| format!("callee_{name}_req_{i}"));
            let text = format!("call `{name}` satisfies `req {}`", self.text(c.expr.span));
            let hint = format!("prove `{name}`'s precondition before calling it");
            self.oblige(env, ObligationKind::CalleeReq, label, e.span, text, goal, &hint, Some(&name));
        }
        if self.wants_total && self.idx.same_scc(&self.f.sig.name, &name) {
            self.recursion(f, &pre, e, env);
        }

        // Only `mut` and `out` arguments change.
        let mut post = pre.clone();
        for (p, s) in f.sig.params.iter().zip(&mut post) {
            if matches!(p.mode, ParamMode::Mut | ParamMode::Out) {
                s.v = self.forget(s.v.clone(), &[], Reach::of_param(Some(&p.ty)), &p.name, false);
            }
        }
        let ret_ty = subst(&f.sig.ret, &map);
        let pre_vals: Vec<V> = pre.iter().map(|s| s.v.clone()).collect();
        let mut result = self.unknown(&format!("ret_{name}"), &ret_ty, ghost && fn_is_lemma(f));
        if let Some(app) = self.application(f, &pre_vals) {
            match (&result.val, &app.val) {
                (Val::Int(r) | Val::Float(r), Val::Int(t) | Val::Float(t)) => {
                    env.assume(format!("same_{name}"), Formula::Eq(r.clone(), t.clone()));
                }
                _ => result = app,
            }
        }

        // `ens` holds when the callee returns. Ghost code does not run, so there it has to be known to.
        if !f.sig.is_gpu && fn_needs_verification(f) && (!ghost || total) {
            let mut slots = post.clone();
            if ret_ty != TypeExpr::Void {
                slots.push(Slot::new("result", result.clone()));
            }
            for (i, c) in f.sig.contracts.iter().enumerate().filter(|(_, c)| c.kind == ContractKind::Ens) {
                let ens = self.scoped(slots.clone(), pre.clone(), env, |this, env| this.spec(&c.expr, env));
                env.assume(c.label.clone().map_or_else(|| format!("callee_{name}_ens_{i}"), |l| format!("ens_{l}")), ens);
            }
            if (fn_wants_bounds(f) || fn_wants_arith(f)) && !fn_is_lemma(f) {
                let back = f.sig.params.iter().zip(&post).filter(|(p, _)| matches!(p.mode, ParamMode::Mut | ParamMode::Out));
                let structs: Vec<V> = back.map(|(_, s)| s.v.clone()).chain([result.clone()]).collect();
                for v in structs {
                    for (label, inv, _) in self.struct_inv(&v, env) {
                        env.assume(label, inv);
                    }
                }
            }
        }
        for (i, (_, p)) in vals.iter().enumerate() {
            if let (Some(p), Some(s)) = (p, post.get(i)) {
                self.write(p, s.v.clone(), env);
            }
        }
        result
    }

    fn recursion(&mut self, f: &FnDecl, pre: &[Slot], e: &Expr, env: &mut Env) {
        let name = &f.sig.name;
        let dec = fn_decreases(f);
        if dec.is_empty() || self.entry_measures.is_empty() {
            let message = format!(
                "`@total` recursive call `{}` -> `{name}` requires a `decreases` termination measure on both functions",
                self.f.sig.name
            );
            return self.violation(e.span, message);
        }
        if dec.len() != self.entry_measures.len() {
            let message = format!("mutually recursive SCC `{}` / `{name}` must have identical `decreases` tuple arity", self.f.sig.name);
            return self.violation(e.span, message);
        }
        let next = self.scoped(pre.to_vec(), pre.to_vec(), env, |this, env| this.measures(&dec, env));
        let (Some(next), Some(entry)) = (next.into_iter().collect::<Option<Vec<_>>>(), self.entry_measures.iter().cloned().collect::<Option<Vec<_>>>())
        else {
            return;
        };
        for (i, t) in next.iter().enumerate() {
            let text = format!("decreases {} >= 0 at call `{name}`", self.text(dec[i].span));
            let hint = "termination measure must stay `>= 0` on recursive calls";
            let goal = Formula::Ge(t.clone(), Term::int(0));
            self.oblige(env, ObligationKind::DecreasesNonNeg, format!("rec_dec_nonneg_{i}"), e.span, text, goal, hint, None);
        }
        let text = format!("decreases strictly smaller at recursive call `{name}`");
        let hint = "prove `decreases` expression strictly decreases on every recursive call";
        self.oblige(env, ObligationKind::DecreasesStrict, format!("rec_dec_strict_{name}"), e.span, text, lex_lt(&next, &entry), hint, None);
    }

    /// `0 <= i && i + n <= xs.len`, for a load or store of `n` lanes.
    fn check_lanes(&mut self, xs: &V, i: &V, simd: &str, e: &Expr, env: &mut Env, m: Mode) {
        self.unify(&i.ty, &named("usize"));
        if m != Mode::Run || !self.wants_bounds {
            return;
        }
        let lanes = simd.rsplit('x').next().and_then(|n| n.parse::<i64>().ok());
        let i = self.as_int(i);
        let goal = match (&xs.val, lanes) {
            (Val::Seq(_, len), Some(n)) => {
                Formula::and_all(vec![Formula::Ge(i.clone(), Term::int(0)), Formula::Le(Term::add(i, Term::int(n)), len.clone())])
            }
            _ => self.no_proof(),
        };
        let hint = "prove `i + lanes <= xs.len` via `req`, `inv` or a guard";
        self.oblige(env, ObligationKind::Bounds, "bounds_lanes".to_string(), e.span, self.text(e.span), goal, hint, None);
    }

    fn simd_load(&mut self, simd: &'static str, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        let vals: Vec<V> = args.iter().map(|a| self.eval(&a.expr, env, m)).collect();
        if let [xs, i, ..] = &vals[..] {
            self.check_lanes(xs, i, simd, e, env, m);
        }
        V { ty: named(simd), val: Val::Other }
    }

    fn call_library(&mut self, name: &str, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        // The closure of a parallel loop gets every number below the count.
        if let ("cpu_parallel_for", [cpu, n, body]) = (name, args) {
            if let ExprKind::Closure { params, body } = &body.expr.kind {
                let _ = self.eval(&cpu.expr, env, m);
                let n = self.eval(&n.expr, env, m);
                self.unify(&n.ty, &named("usize"));
                let n = self.as_int(&n);
                let base = params.first().map_or("i", String::as_str);
                let i = self.unknown(base, &named("usize"), false);
                let below = Formula::Lt(self.as_int(&i), n);
                self.closure(params, body, vec![(i, vec![below])], env, m);
                return void();
            }
        }
        let vals = self.args(None, args, env, m);
        if env.dead {
            return void();
        }
        if let Some((i, wild)) = written_arg(name).filter(|(i, _)| *i < args.len()) {
            let mut w = Writes { idx: self.idx, out: Vec::new(), closures: 0 };
            w.add(&args[i].expr, Reach::Through, wild);
            self.havoc(&w.out, env);
        }
        let v = |i: usize| vals[i].0.clone();
        match (name, vals.len()) {
            ("panic" | "abort" | "unreachable" | "todo", _) => {
                if self.wants_total && self.erased == 0 {
                    self.violation(e.span, format!("`@total` function `{}` cannot invoke panicking `{name}`", self.f.sig.name));
                }
                if self.erased > 0 {
                    self.ghost_escape = true;
                }
                self.kill(env, m);
                return void();
            }
            ("assert" | "schrimp_assert", 1..) => {
                let c = self.as_bool(&v(0));
                // An erased `assert` stops nothing, and one in a total function must never fail.
                let mut holds = m != Mode::Spec;
                if m == Mode::Ghost || (self.wants_total && holds) {
                    let hint = "prove the condition: `@total` code cannot stop, and ghost code never runs";
                    let ok = self.oblige(env, ObligationKind::ProofAssert, "assert".to_string(), e.span, self.text(e.span), c.clone(), hint, None);
                    holds = ok || m == Mode::Run;
                }
                if holds {
                    env.assume("assert", c);
                }
                return void();
            }
            ("vec_new", 0) | ("vec_with_cap", 1) => {
                let ty = TypeExpr::Named("Vec".to_string(), vec![self.tvar(false)]);
                let data = Term::var(self.fresh("vec", None));
                return V { ty, val: Val::Seq(data, Term::int(0)) };
            }
            ("embed_bytes", 1) => {
                let len = self
                    .idx
                    .files
                    .embed_at(e.span)
                    .map_or_else(|| self.fresh_len("embed", &named("u8")), |(_, emb)| Term::int(emb.bytes.len() as i64));
                let data = Term::var(self.fresh("embed", None));
                return V { ty: TypeExpr::Slice(Box::new(named("u8"))), val: Val::Seq(data, len) };
            }
            ("embed_text", 1) => {
                return V { ty: named("str"), val: Val::Other };
            }
            // The size may have any integer type: the generated code casts it.
            ("vec_filled", 2) => {
                let elem = vals[0].0.ty.clone();
                let ty = TypeExpr::Named("Vec".to_string(), vec![elem.clone()]);
                let n = self.as_int(&v(1));
                let n = match n {
                    // One that is no `usize` stops the program, unless the elements take up no memory.
                    n if !self.sized(&elem, 0) && !self.always_fits(&n, None, IntWidth::Usize, Mode::Spec) => self.fresh_len("filled", &elem),
                    // The allocation succeeded, so the length is one that a `Vec` can have.
                    n if m == Mode::Run && !matches!(n, Term::Const(_)) => {
                        let len = self.fresh_len("filled", &elem);
                        env.assume("filled_len", Formula::Eq(len.clone(), n));
                        len
                    }
                    n => n,
                };
                let data = Term::var(self.fresh("vec", None));
                return V { ty, val: Val::Seq(data, n) };
            }
            (_, 2) if int_limit(name).is_some_and(|(what, _)| what != "clamp") => {
                let ty = named(&name[4..]);
                let (a, b) = (self.typed(v(0), &ty, "a", false), self.typed(v(1), &ty, "b", false));
                let (a, b) = (self.as_int(&a), self.as_int(&b));
                let first = if name.starts_with("min") { Formula::Le(a.clone(), b.clone()) } else { Formula::Ge(a.clone(), b.clone()) };
                return V { ty, val: Val::Int(ite(first, a, b)) };
            }
            (_, 3) if int_limit(name).is_some_and(|(what, _)| what == "clamp") => {
                let ty = named(&name[6..]);
                let [x, lo, hi] = [0, 1, 2].map(|i| {
                    let a = self.typed(v(i), &ty, "x", false);
                    self.as_int(&a)
                });
                let inner = ite(Formula::Gt(x.clone(), hi.clone()), hi, x.clone());
                return V { ty, val: Val::Int(ite(Formula::Lt(x, lo.clone()), lo, inner)) };
            }
            // Of a slice: a `Vec` with the same elements. Everything else gives its own type.
            ("copy", 1) => {
                let x = v(0);
                if fixed_len(&self.norm(&x.ty)).is_some() {
                    return x;
                }
                return match (elem_type(&self.norm(&x.ty)).cloned(), x.val) {
                    (Some(t), val @ Val::Seq(..)) => V { ty: TypeExpr::Named("Vec".to_string(), vec![t]), val },
                    (_, Val::Other) => {
                        let ty = self.opaque_type();
                        self.learn_result(e, &ty, m);
                        self.unknown("copy", &ty, false)
                    }
                    (_, val) => V { ty: x.ty, val },
                };
            }
            _ => {}
        }
        if let (Some((_, right)), 2) = (shift_builtin(name), vals.len()) {
            let x = self.typed(v(0), &named(&name[4..]), "x", m == Mode::Ghost);
            let k = self.typed(v(1), &named("u32"), "k", m == Mode::Ghost);
            return self.shift(right, &x, &k, e.span, env, m);
        }

        self.forget_written(&vals, if written_arg(name).is_some() { Reach::Through } else { Reach::Whole }, env);
        let Some(ret) = builtin_rets().get(name) else {
            let ty = self.opaque_type();
            self.learn_result(e, &ty, m);
            return self.unknown("library", &ty, false);
        };
        // Numbers in, a number out: the same arguments give the same result. Injected faults do not.
        let ty = named(ret);
        let mut key = format!("{name}");
        let scalars = !vals.is_empty()
            && !matches!(name, "buggify" | "dst_fault")
            && vals.iter().all(|(v, p)| match &v.val {
                Val::Int(t) | Val::Float(t) if p.is_none() => {
                    key += &format!(" {t:?}");
                    true
                }
                Val::Bool(f) if p.is_none() => {
                    key += &format!(" {f:?}");
                    true
                }
                _ => false,
            });
        if !scalars {
            return self.unknown(name, &ty, false);
        }
        let val = match self.known(key, name, width(&ty)).0 {
            t if width(&ty).is_some() => Val::Int(t),
            t if is_float(&ty) => Val::Float(t),
            Term::Var(b) if is_bool(&ty) => Val::Bool(Formula::BoolVar(b)),
            _ => Val::Other,
        };
        V { ty, val }
    }

    /// `x << k`, `x >> k`, `shl_T(x, k)` and `shr_T(x, k)`. An amount that is not below the width stops the
    /// program; bits that are shifted out do not.
    fn shift(&mut self, right: bool, x: &V, k: &V, span: Span, env: &mut Env, m: Mode) -> V {
        let mut ty = self.norm(&x.ty);
        if width(&ty).is_none() && m == Mode::Run {
            self.learn(span, SHIFTED, &ty);
            ty = self.norm(&ty);
        }
        let w = width(&ty);
        let k = self.as_int(k);
        if m == Mode::Run && self.wants_arith {
            // Any integer type has 8 bits.
            let limit = w.map_or(8, IntWidth::shift_limit);
            let goal = Formula::and_all(vec![Formula::Ge(k.clone(), Term::int(0)), Formula::Lt(k.clone(), Term::int(i64::from(limit)))]);
            let mut hint = format!("shift amount must satisfy `0 <= k < {limit}`");
            if w.is_none() {
                hint += ": give the shifted value a type, as in `(1 as u32) << k`";
            }
            let label = format!("{}_shift_width", if right { "shr" } else { "shl" });
            self.oblige(env, ObligationKind::Overflow, label, span, self.text(span), goal, &hint, None);
        }
        let Val::Int(x) = &x.val else { return self.unknown("shifted", &ty, m == Mode::Ghost) };
        let amount = match &k {
            Term::Const(c) => c.to_i128().filter(|c| (0..64).contains(c)),
            _ => None,
        };
        if let (Some(c), true) = (amount, right) {
            return V { ty, val: Val::Int(fold(Term::ShrConst(Box::new(x.clone()), c as u32))) };
        }
        let full = amount.map(|c| fold(Term::mul(x.clone(), Term::Const(ExactInt::from_i128(1 << c)))));
        if let Some(t) = full.clone().filter(|t| w.is_some_and(|w| self.always_fits(t, None, w, Mode::Spec))) {
            return V { ty, val: Val::Int(t) };
        }
        // The same amount drops other bits in another type.
        let (r, new) = match w {
            Some(w) => self.known(format!("{} {w:?} {x:?} {k:?}", if right { ">>" } else { "<<" }), "shifted", Some(w)),
            None => (Term::var(self.fresh("shifted", None)), true),
        };
        let natural = self.range(x).lo.is_some_and(|l| !l.is_neg());
        if let (Term::Var(v), true) = (&r, new) {
            if let Some(t) = full {
                let kept = self.fits(&t, w, true, true);
                self.define(v, "shift", Formula::or_all(vec![Formula::not(kept), Formula::Eq(r.clone(), t)]));
            } else if right && natural {
                self.define(v, "shift", Formula::and_all(vec![Formula::Ge(r.clone(), Term::int(0)), Formula::Le(r.clone(), x.clone())]));
            }
        }
        V { ty, val: Val::Int(r) }
    }

    fn method(&mut self, receiver: &Expr, method: &str, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        let p = match &receiver.kind {
            // A method that writes to the element needs the checked form.
            ExprKind::Index(..) | ExprKind::IndexOr { .. } => self.place(receiver, env, m, m == Mode::Run && on_a_number(method)),
            ExprKind::Ident(_) | ExprKind::Field(..) => self.place(receiver, env, m, false),
            _ => None,
        };
        let recv = match &p {
            Some(p) => self.read(p, env),
            // `place` has already run an expression that is no variable.
            None if matches!(receiver.kind, ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. }) => V { ty: self.opaque_type(), val: Val::Other },
            None => self.eval(receiver, env, m),
        };
        if method == "store" {
            return self.simd_store(&recv, args, e, env, m);
        }
        let vals = self.args(None, args, env, m);
        if env.dead {
            return void();
        }
        self.forget_written(&vals, Reach::Whole, env);
        let v = |i: usize| vals[i].0.clone();
        let ty = self.norm(&recv.ty);
        match &recv.val {
            Val::Seq(data, len) => {
                let elem = elem_type(&ty).cloned().unwrap_or(TypeExpr::Void);
                let resized = |this: &mut Self, len: Term, env: &mut Env| {
                    let Some(p) = &p else { return };
                    let new = V { ty: ty.clone(), val: Val::Seq(data.clone(), len) };
                    this.write(p, new, env);
                };
                match (method, vals.len()) {
                    ("len", 0) => return self.length(&recv, env),
                    ("is_empty", 0) => {
                        let f = match len {
                            Term::Const(c) if c.is_zero() => Formula::True,
                            Term::Const(_) => Formula::False,
                            l => Formula::Eq(l.clone(), Term::int(0)),
                        };
                        return V { ty: named("bool"), val: Val::Bool(f) };
                    }
                    ("push", 1) => {
                        self.unify(&elem, &v(0).ty);
                        let more = fold(Term::add(len.clone(), Term::int(1)));
                        let n = match more {
                            Term::Const(_) => more,
                            more if m != Mode::Run => more,
                            more => {
                                let n = self.fresh_len(receiver_name(receiver), &elem);
                                env.assume("push", Formula::Eq(n.clone(), more));
                                n
                            }
                        };
                        resized(self, n, env);
                        if let Some(mut p) = p {
                            p.steps.push(Step::Index(len.clone()));
                            self.write(&p, v(0), env);
                        }
                        return void();
                    }
                    ("pop", 0) => {
                        let none = Formula::Eq(len.clone(), Term::int(0));
                        let n = match len {
                            Term::Const(c) if c.is_zero() => len.clone(),
                            Term::Const(_) => fold(Term::sub(len.clone(), Term::int(1))),
                            l => {
                                let n = self.fresh_len(receiver_name(receiver), &elem);
                                let less = Term::sub(l.clone(), Term::int(1));
                                env.assume("pop", Formula::Eq(n.clone(), ite(none, l.clone(), less)));
                                n
                            }
                        };
                        resized(self, n, env);
                        return V { ty: TypeExpr::Option(Box::new(elem)), val: Val::Other };
                    }
                    ("clear", 0) => {
                        resized(self, Term::int(0), env);
                        return void();
                    }
                    ("as_slice" | "clone", 0) => return recv,
                    // A `Vec` can grow, also when it comes from a `[T; N]`.
                    ("to_vec", 0) => return V { ty: TypeExpr::Named("Vec".to_string(), vec![elem]), val: recv.val.clone() },
                    ("as_mut_slice", 0) => {
                        if let Some(p) = &p {
                            env.slots[p.slot].wild = true;
                        }
                        let data = Term::var(self.fresh("view", None));
                        return V { ty: TypeExpr::Slice(Box::new(elem)), val: Val::Seq(data, len.clone()) };
                    }
                    ("get", 1) | ("first" | "last", 0) => return V { ty: TypeExpr::Option(Box::new(elem)), val: Val::Other },
                    ("contains", 1) => return self.unknown("contains", &named("bool"), false),
                    _ => {}
                }
            }
            Val::Int(x) => {
                let w = width(&ty);
                let int = |t| V { ty: ty.clone(), val: Val::Int(t) };
                let y = vals.first().map(|(a, _)| a.clone());
                if keeps_int_type(method) || matches!(method, "min" | "max" | "clamp" | "abs_diff") {
                    let counts = method.starts_with("rotate") || method.ends_with("pow") || method.starts_with("wrapping_sh");
                    for (a, _) in vals.iter().filter(|_| !counts) {
                        self.unify(&a.ty, &ty);
                    }
                }
                let ys: Vec<Term> = vals.iter().map(|(a, _)| self.as_int(a)).collect();
                if m == Mode::Run {
                    self.method_stops(method, Some((x, w, &ys)), e, env);
                }
                match (method, &ys[..]) {
                    ("clone", []) => return int(x.clone()),
                    ("rem_euclid", [y]) if w.is_some_and(IntWidth::is_unsigned) => return int(fold(Term::rem(x.clone(), y.clone()))),
                    ("div_euclid", [y]) if w.is_some_and(IntWidth::is_unsigned) => return int(fold(Term::div(x.clone(), y.clone()))),
                    ("signum", []) => {
                        let zero = || Term::int(0);
                        let rest = ite(Formula::Lt(x.clone(), zero()), Term::int(-1), zero());
                        return int(ite(Formula::Gt(x.clone(), zero()), Term::int(1), rest));
                    }
                    (
                        "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros" | "leading_ones" | "trailing_ones" | "ilog2"
                        | "ilog10",
                        [],
                    ) => {
                        let (r, new) = self.known(format!("{method} {} {x:?}", ty.format()), method, Some(IntWidth::U32));
                        if let (Term::Var(v), true) = (&r, new) {
                            self.define(v, "bit_count", Formula::Le(r.clone(), Term::int(64)));
                        }
                        return V { ty: named("u32"), val: Val::Int(r) };
                    }
                    ("saturating_sub", [b]) if w.is_some_and(IntWidth::is_unsigned) => {
                        return int(ite(Formula::Ge(x.clone(), b.clone()), Term::sub(x.clone(), b.clone()), Term::int(0)));
                    }
                    ("min", [b]) => return int(ite(Formula::Le(x.clone(), b.clone()), x.clone(), b.clone())),
                    ("max", [b]) => return int(ite(Formula::Ge(x.clone(), b.clone()), x.clone(), b.clone())),
                    ("clamp", [lo, hi]) => {
                        let inner = ite(Formula::Gt(x.clone(), hi.clone()), hi.clone(), x.clone());
                        return int(ite(Formula::Lt(x.clone(), lo.clone()), lo.clone(), inner));
                    }
                    // The unsigned type of the same size: `i32` gives a `u32`.
                    ("abs_diff" | "unsigned_abs", _) if w.is_some_and(|w| w != IntWidth::MathInt) => {
                        let to = if w.is_some_and(IntWidth::is_unsigned) { ty.clone() } else { named(&ty.format().replacen('i', "u", 1)) };
                        let (r, _) = self.known(format!("{method} {} {x:?} {ys:?}", ty.format()), method, width(&to));
                        return V { ty: to, val: Val::Int(r) };
                    }
                    (name, _) if keeps_int_type(name) => {
                        let (r, _) = self.known(format!("{name} {} {x:?} {ys:?}", ty.format()), name, w);
                        return int(r);
                    }
                    _ => {}
                }
                if let Some(y) = y {
                    self.taint(&y.ty);
                }
                self.taint(&ty);
                return V { ty: self.opaque_type(), val: Val::Other };
            }
            Val::Float(x) => {
                let mut ts = vec![x.clone()];
                let known = vals.iter().all(|(a, _)| Self::terms_of(a, &mut ts).is_some());
                match method {
                    "to_bits" => {
                        let bits = if matches!(&ty, TypeExpr::Named(n, _) if n == "f32") { "u32" } else { "u64" };
                        // The type of a float literal is not tracked, so neither is that of its bits.
                        let to = if matches!(&ty, TypeExpr::Named(n, _) if n == "f32") { named(bits) } else { self.tvar(true) };
                        self.taint(&to);
                        let (r, _) = self.known(format!("to_bits {x:?}"), "to_bits", width(&to));
                        return V { ty: to, val: Val::Int(r) };
                    }
                    m if m.starts_with("is_") => return self.unknown("float_test", &named("bool"), false),
                    "to_string" | "to_le_bytes" | "to_be_bytes" => return V { ty: self.opaque_type(), val: Val::Other },
                    _ => {
                        let t = if known { self.float_op(method, &ts) } else { Term::var(self.fresh("float", None)) };
                        return V { ty, val: Val::Float(t) };
                    }
                }
            }
            _ => {}
        }
        if m == Mode::Run && self.is_unknown(&ty) && !Self::iterates_floats(receiver, env) {
            self.method_stops(method, None, e, env);
        }
        // A method without a model may change anything in the receiver.
        if let (Some(p), false) = (&p, only_reads(method)) {
            let s = env.slots[p.slot].clone();
            let new = self.forget(recv.clone(), &[], Reach::of_method(method), &s.name, s.ghost);
            self.write(p, new, env);
        }
        if matches!(receiver.kind, ExprKind::SliceIndex { .. }) && !only_reads(method) {
            let ws = self.writes(|w| w.add(receiver, Reach::Elements, false));
            self.havoc(&ws, env);
        }
        let out = match (method, &ty) {
            ("len", _) => named("usize"),
            ("is_some" | "is_none" | "is_ok" | "is_err" | "is_empty" | "contains", _) => named("bool"),
            ("unwrap" | "unwrap_or" | "expect", TypeExpr::Option(t) | TypeExpr::Result(t, _)) => (**t).clone(),
            _ => self.opaque_type(),
        };
        self.learn_result(e, &out, m);
        self.unknown("method", &out, false)
    }

    /// `xs.iter()` for a variable with floats: its `sum()` always fits.
    fn iterates_floats(e: &Expr, env: &Env) -> bool {
        let ExprKind::MethodCall { receiver, method, .. } = &e.kind else { return false };
        let ExprKind::Ident(n) = &receiver.kind else { return false };
        method == "iter" && env.find(n).is_some_and(|i| elem_type(&env.slots[i].v.ty).is_some_and(is_float))
    }

    /// What an integer method needs so that it does not stop: a divisor that is not zero and a result that
    /// fits. `num` is the receiver with its type and the arguments; without it nothing can be proved.
    fn method_stops(&mut self, method: &str, num: Option<(&Term, Option<IntWidth>, &[Term])>, e: &Expr, env: &Env) {
        let text = self.text(e.span);
        if divides(method) && (self.wants_arith || self.wants_bounds) {
            let goal = match num {
                Some((_, _, [y])) => Formula::Ne(y.clone(), Term::int(0)),
                _ => self.no_proof(),
            };
            let hint = "prove divisor `!= 0` via `req`, loop invariant, or `if d == 0 { ret ...; }` guard";
            self.oblige(env, ObligationKind::DivZero, "div_nonzero".to_string(), e.span, text.clone(), goal, hint, None);
        }
        if !may_overflow(method) || !self.wants_arith {
            return;
        }
        let unsigned = num.is_some_and(|(_, w, _)| w.is_some_and(IntWidth::is_unsigned));
        let at_least = |t: &Term, n: i64| Formula::Ge(t.clone(), Term::int(n));
        let goal = match (method, num) {
            ("div_euclid" | "rem_euclid" | "isqrt", Some(_)) if unsigned => return,
            ("div_euclid" | "rem_euclid", Some((x, w, [y]))) => {
                Formula::or_all(vec![Self::above_lowest(x, w), Formula::Ne(y.clone(), Term::int(-1))])
            }
            ("abs", Some((x, w, []))) => Self::above_lowest(x, w),
            ("isqrt", Some((x, _, []))) => at_least(x, 0),
            ("ilog2" | "ilog10", Some((x, _, []))) => at_least(x, 1),
            ("ilog", Some((x, _, [base]))) => Formula::and_all(vec![at_least(x, 1), at_least(base, 2)]),
            // At most `2 * x - 2`, and at most `x + y - 1`.
            ("next_power_of_two", Some((x, w, []))) => {
                self.fits(&fold(Term::sub(Term::mul(Term::int(2), x.clone()), Term::int(2))), w, false, true)
            }
            ("next_multiple_of", Some((x, w, [y]))) => self.fits(&fold(Term::sub(Term::add(x.clone(), y.clone()), Term::int(1))), w, false, true),
            ("pow", Some((x, w, [Term::Const(k)]))) if k.to_i128().is_some_and(|k| (0..=8).contains(&k)) => {
                let k = k.to_i128().unwrap_or(0);
                let t = (0..k).fold(Term::int(1), |t, _| fold(Term::mul(t, x.clone())));
                self.fits(&t, w, !unsigned, true)
            }
            _ => self.no_proof(),
        };
        let hint = "the method stops on this number; bound it with `req` or a guard, or use the `checked_`, `wrapping_` or `saturating_` form";
        self.oblige(env, ObligationKind::Overflow, format!("{method}_overflow"), e.span, text, goal, hint, None);
    }

    fn simd_store(&mut self, recv: &V, args: &[CallArg], e: &Expr, env: &mut Env, m: Mode) -> V {
        let Some((xs, rest)) = args.split_first() else { return void() };
        let place = self.place(&xs.expr, env, m, false);
        let idx: Vec<V> = rest.iter().map(|a| self.eval(&a.expr, env, m)).collect();
        let cur = match &place {
            Some(p) => self.read(p, env),
            None => V { ty: self.opaque_type(), val: Val::Other },
        };
        let simd = match self.norm(&recv.ty) {
            TypeExpr::Named(n, _) => simd_type(&n).unwrap_or(""),
            _ => "",
        };
        if let Some(i) = idx.first() {
            self.check_lanes(&cur, i, simd, e, env, m);
        }
        if let Some(p) = &place {
            let name = env.slots[p.slot].name.clone();
            let new = self.forget(cur, &[], Reach::Elements, &name, false);
            self.write(p, new, env);
        }
        void()
    }

    // ------------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------------

    fn block(&mut self, blk: &Block, env: &mut Env, m: Mode) -> V {
        let depth = env.slots.len();
        let mut value = void();
        for st in &blk.stmts {
            if env.dead {
                break;
            }
            value = self.stmt(st, env, m);
        }
        if let (Some(t), false) = (&blk.tail, env.dead) {
            value = self.eval(t, env, m);
        }
        env.slots.truncate(depth);
        value
    }

    /// Code that is erased: its facts count, its writes to variables of the program do not.
    fn ghost<R>(&mut self, env: &mut Env, body: impl FnOnce(&mut Self, &mut Env) -> R) -> R {
        let mut g = env.clone();
        let outer = std::mem::replace(&mut self.ghost_escape, false);
        self.erased += 1;
        let r = body(self, &mut g);
        self.erased -= 1;
        let escaped = std::mem::replace(&mut self.ghost_escape, outer) || g.dead;
        if !escaped {
            env.facts = g.facts;
        }
        for i in 0..env.slots.len() {
            if env.slots[i].ghost {
                // After a jump that the program does not make, nothing about the ghost values is known.
                if escaped && !self.dry {
                    let s = env.slots[i].clone();
                    env.slots[i].v = self.unknown(&s.name, &s.v.ty, true);
                } else {
                    env.slots[i] = g.slots[i].clone();
                }
            }
        }
        r
    }

    /// The value of the statement, which only an `if` at the end of a block has.
    fn stmt(&mut self, st: &Stmt, env: &mut Env, m: Mode) -> V {
        match st {
            Stmt::Const(c) => {
                let v = self.eval(&c.value, env, m);
                if env.dead {
                    return void();
                }
                let v = self.typed(v, &c.ty, &c.name, m == Mode::Ghost);
                let v = self.bind(&c.name, v, env, m == Mode::Ghost || m == Mode::Spec);
                env.slots.push(Slot { ghost: m == Mode::Ghost, ..Slot::new(&c.name, v) });
            }
            Stmt::Let { is_ghost, name, name_span, ty, value, .. } => {
                let ghost = *is_ghost || m == Mode::Ghost;
                let v = if *is_ghost {
                    self.ghost(env, |this, g| this.eval(value, g, Mode::Ghost))
                } else {
                    self.eval(value, env, m)
                };
                if env.dead {
                    return void();
                }
                let v = match ty {
                    Some(t) => self.typed(v, t, name, ghost),
                    None => {
                        let t = v.ty.clone();
                        self.learn(*name_span, LET, &t);
                        self.typed(v, &t, name, ghost)
                    }
                };
                let v = self.bind(name, v, env, ghost || m == Mode::Spec);
                env.slots.push(Slot { ghost, ..Slot::new(name, v) });
            }
            Stmt::GhostBlock { body, .. } => {
                self.ghost(env, |this, g| this.block(body, g, Mode::Ghost));
            }
            Stmt::Expr(e) if self.is_erased(e, env) && self.erased == 0 => {
                self.ghost(env, |this, g| this.eval(e, g, Mode::Ghost));
            }
            Stmt::Expr(e) => {
                self.eval(e, env, m);
            }
            Stmt::Assign { target, op, value, span } => self.assign(target, *op, value, *span, env, m),
            Stmt::If { cond, then_blk, else_blk, .. } => return self.branch(cond, then_blk, else_blk.as_ref(), env, m),
            Stmt::While { cond, invariants, decreases, body, span } => {
                self.while_loop(cond, invariants, decreases, body, *span, env, m);
            }
            // A sum of `@lanes` is any number after the loop, as is everything the loop changes.
            Stmt::ForRange { var, invariants, body, span, .. } if for_each(st).is_some_and(|e| e.index.is_some() && !self.is_list(e.list, env, m)) => {
                self.map_loop(var, invariants, body, *span, env, m);
            }
            Stmt::ForRange { lanes: _, var, start, end, inclusive, invariants, body, span } => {
                self.for_loop(var, (start, end, *inclusive), invariants, body, *span, env, m);
            }
            Stmt::Ret { value, span } => {
                let v = value.as_ref().map_or_else(void, |v| self.eval(v, env, m));
                if self.erased > 0 {
                    self.ghost_escape = true;
                } else if self.closures == 0 {
                    self.postconditions(v, *span, env, m);
                }
                self.kill(env, m);
            }
            Stmt::Break(_) => {
                let erased = self.erased;
                match self.frames.last_mut() {
                    Some(f) if f.erased == erased => {
                        let mut e = env.clone();
                        e.slots.truncate(f.outer);
                        f.breaks.push(e);
                    }
                    _ => self.ghost_escape |= erased > 0,
                }
                self.kill(env, m);
            }
            Stmt::Cont(sp) => {
                if self.frames.last().is_some_and(|f| f.erased == self.erased) {
                    self.latch(env, *sp);
                } else {
                    self.ghost_escape |= self.erased > 0;
                }
                self.kill(env, m);
            }
        }
        void()
    }

    fn is_erased(&self, e: &Expr, env: &Env) -> bool {
        let ExprKind::Call { callee, .. } = &e.kind else { return false };
        let ExprKind::Ident(n) = &callee.kind else { return false };
        env.find(n).is_none() && (n == "proof_assert" || self.idx.fns.get(n).is_some_and(|f| fn_is_lemma(f)))
    }

    /// The value runs first, then the index, then the target is read.
    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span, env: &mut Env, m: Mode) {
        let v = self.eval(value, env, m);
        let witness = matches!(&target.kind, ExprKind::Index(b, _) if matches!(b.kind, ExprKind::Ident(_)));
        let p = self.place(target, env, m, witness);
        if env.dead {
            return;
        }
        let old = match &p {
            Some(p) => self.read(p, env),
            None => V { ty: self.opaque_type(), val: Val::Other },
        };
        // The amount of a shift has a type of its own.
        if !op.bin().is_some_and(BinOp::is_shift) {
            self.unify(&old.ty, &v.ty);
        }
        let ty = self.norm(&old.ty);
        let v = match op.bin() {
            None => v,
            Some(bin) => self.binary(bin, old, v, span, &format!("assign_{}", op.as_str()), env, m),
        };
        let Some(p) = p else { return };
        let slot = &env.slots[p.slot];
        let (name, ghost) = (slot.name.clone(), slot.ghost || m == Mode::Ghost);
        let v = self.typed(v, &ty, &name, ghost);
        let v = self.bind(&name, v, env, ghost);
        self.write(&p, v, env);
        // `xs = ys` on a `mut xs: []T`: from now on both names stand for the same elements.
        if p.steps.is_empty() && env.slots[p.slot].borrowed {
            env.slots[p.slot].wild = true;
        }
    }

    // ------------------------------------------------------------------------
    // Loops
    // ------------------------------------------------------------------------

    fn check_entry(&mut self, invs: &[Contract], what: &str, hint: &str, env: &mut Env) {
        for (i, inv) in invs.iter().enumerate() {
            let goal = self.spec(&inv.expr, env);
            let label = inv.label.clone().unwrap_or_else(|| format!("{what}_inv_entry_{i}"));
            let text = format!("inv {} (on loop entry)", self.text(inv.expr.span));
            self.oblige(env, ObligationKind::LoopInvEntry, label, inv.span, text, goal, hint, None);
        }
    }

    fn assume_invs(&mut self, invs: &[Contract], what: &str, env: &mut Env) {
        for (i, inv) in invs.iter().enumerate() {
            let f = self.spec(&inv.expr, env);
            env.assume(inv.label.clone().map_or_else(|| format!("{what}_inv_{i}"), |l| format!("inv_{l}")), f);
        }
    }

    /// The end of a round: every `inv` holds again and the measure got smaller.
    fn latch(&mut self, env: &Env, span: Span) {
        let Some(mut frame) = self.frames.pop() else { return };
        let mut env = env.clone();
        env.slots.truncate(frame.depth);
        if let Some(next) = &frame.next {
            env.slots[frame.depth - 1].v.val = Val::Int(next.clone());
        }
        for (i, inv) in frame.invariants.iter().enumerate() {
            let goal = self.spec(&inv.expr, &mut env);
            let label = inv.label.clone().unwrap_or_else(|| format!("inv_preserve_{i}"));
            let text = format!("inv {} (preserved by loop body)", self.text(inv.expr.span));
            let hint = "loop invariant is not preserved at end of loop iteration";
            self.oblige(&env, ObligationKind::LoopInvPreserve, label, inv.span, text, goal, hint, None);
        }
        if !frame.decreases.is_empty() {
            let dec = std::mem::take(&mut frame.decreases);
            let next: Option<Vec<Term>> = self.measures(&dec, &mut env).into_iter().collect();
            let prev: Option<Vec<Term>> = frame.measures.iter().cloned().collect();
            if let (Some(next), Some(prev)) = (next, prev) {
                let hint = "prove `decreases` expression strictly decreases on every loop iteration";
                let text = "loop `decreases` measure strictly decreases".to_string();
                self.oblige(&env, ObligationKind::DecreasesStrict, "while_dec_strict".to_string(), span, text, lex_lt(&next, &prev), hint, None);
            }
            frame.decreases = dec;
        }
        self.frames.push(frame);
    }

    #[allow(clippy::too_many_arguments)]
    fn while_loop(&mut self, cond: &Expr, invs: &[Contract], dec: &[Expr], body: &Block, span: Span, env: &mut Env, m: Mode) {
        if dec.is_empty() && (self.wants_total || self.erased > 0) {
            let who = if self.wants_total { format!("`@total` function `{}`", self.f.sig.name) } else { "ghost code".to_string() };
            self.violation(
                span,
                format!("{who} has `while` loop without `decreases` termination measure (add `inv ... decreases <expr>` or use `for i in 0..n`)"),
            );
        }
        let hint = "loop invariant does not hold before entering `while`; initialize loop variables or weaken `inv`";
        self.check_entry(invs, "while", hint, env);

        // The state at the start of any round: what the loop writes is known only through `inv`.
        let ws = self.writes(|w| {
            walk_expr(w, cond);
            walk_block(w, body);
        });
        self.havoc(&ws, env);
        self.assume_invs(invs, "while", env);
        let measures = self.measures(dec, env);
        let c = self.eval(cond, env, m);
        if env.dead {
            return;
        }
        let c = self.as_bool(&c);

        let mut inside = env.clone();
        self.guard(&mut inside, "while_cond", c.clone());
        for (i, (e, t)) in dec.iter().zip(&measures).enumerate() {
            if let Some(t) = t {
                let text = format!("decreases {} >= 0", self.text(e.span));
                let hint = "loop `decreases` expression must be `>= 0` while loop condition holds";
                let goal = Formula::Ge(t.clone(), Term::int(0));
                self.oblige(&inside, ObligationKind::DecreasesNonNeg, format!("while_dec_nonneg_{i}"), e.span, text, goal, hint, None);
            }
        }
        let depth = env.slots.len();
        self.frames.push(Frame {
            invariants: invs.to_vec(),
            decreases: dec.to_vec(),
            measures,
            breaks: Vec::new(),
            depth,
            outer: depth,
            next: None,
            erased: self.erased,
        });
        self.block(body, &mut inside, m);
        if !inside.dead {
            self.latch(&inside, span);
        }
        let frame = self.frames.pop();

        let mut done = env.clone();
        self.guard(&mut done, "while_exit", Formula::not(c));
        let mut arms = vec![(done, void())];
        arms.extend(frame.into_iter().flat_map(|f| f.breaks).map(|e| (e, void())));
        self.join(env, arms, None);
    }

    fn is_list(&mut self, e: &Expr, env: &mut Env, m: Mode) -> bool {
        // The loop proves the list itself.
        let dry = std::mem::replace(&mut self.dry, true);
        let is = matches!(self.eval(e, &mut env.clone(), m).val, Val::Seq(..));
        self.dry = dry;
        is
    }

    /// `for k, v in m` over a `DetMap`: of a key and a value nothing is known but the type, and no `inv` speaks of them.
    fn map_loop(&mut self, var: &str, invs: &[Contract], body: &Block, span: Span, env: &mut Env, m: Mode) {
        let Some((Stmt::Let { name, value: Expr { kind: ExprKind::Index(list, _), .. }, .. }, rest)) = body.stmts.split_first() else { return };
        let list = self.eval(list, env, m);
        if env.dead {
            return;
        }
        let types = match self.norm(&list.ty) {
            TypeExpr::Named(n, args) if n == "DetMap" && args.len() == 2 => [args[0].clone(), args[1].clone()],
            _ => [self.opaque_type(), self.opaque_type()],
        };
        let ghost = m == Mode::Ghost;
        self.check_entry(invs, "for", "for-loop invariant does not hold at the start", &mut env.clone());
        let ws = self.writes(|w| walk_block(w, body));
        self.havoc(&ws, env);
        self.assume_invs(invs, "for", env);
        let mut inside = env.clone();
        let outer = inside.slots.len();
        self.frames.push(Frame {
            invariants: invs.to_vec(),
            decreases: Vec::new(),
            measures: Vec::new(),
            breaks: Vec::new(),
            depth: outer,
            outer,
            next: None,
            erased: self.erased,
        });
        for (name, ty) in [var, name.as_str()].into_iter().zip(&types) {
            let v = self.unknown(name, ty, ghost);
            inside.slots.push(Slot { ghost, ..Slot::new(name, v) });
        }
        self.block(&Block { stmts: rest.to_vec(), tail: body.tail.clone(), span: body.span }, &mut inside, m);
        if !inside.dead {
            self.latch(&inside, span);
        }
        let breaks = self.frames.pop().map_or_else(Vec::new, |f| f.breaks);
        if !invs.is_empty() {
            let mut arms = vec![(env.clone(), void())];
            arms.extend(breaks.into_iter().map(|e| (e, void())));
            self.join(env, arms, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn for_loop(
        &mut self,
        var: &str,
        (start, end, inclusive): (&Expr, &Expr, bool),
        invs: &[Contract],
        body: &Block,
        span: Span,
        env: &mut Env,
        m: Mode,
    ) {
        let s = self.eval(start, env, m);
        let e = self.eval(end, env, m);
        if env.dead {
            return;
        }
        self.unify(&s.ty, &e.ty);
        self.learn(span, FOR, &s.ty.clone());
        let ty = self.norm(&s.ty);
        let ghost = m == Mode::Ghost;
        let (s, e) = (self.bind("start", s, env, ghost), self.bind("end", e, env, ghost));
        let (s, e) = (self.as_int(&s), self.as_int(&e));
        let slot = |t: Term| Slot { ghost, ..Slot::new(var, V { ty: ty.clone(), val: Val::Int(t) }) };

        let mut entry = env.clone();
        entry.slots.push(slot(s.clone()));
        self.check_entry(invs, "for", "for-loop invariant does not hold at `start`", &mut entry);

        let ws = self.writes(|w| walk_block(w, body));
        let mut inside = env.clone();
        self.havoc(&ws, &mut inside);
        let i = Term::var(self.fresh(var, if ghost { None } else { width(&ty) }));
        inside.assume(format!("for_lo_{var}"), Formula::Ge(i.clone(), s.clone()));
        let below = if inclusive { Formula::Le(i.clone(), e.clone()) } else { Formula::Lt(i.clone(), e.clone()) };
        inside.assume(format!("for_hi_{var}"), below);
        let outer = inside.slots.len();
        inside.slots.push(slot(i.clone()));
        self.assume_invs(invs, "for", &mut inside);
        self.frames.push(Frame {
            invariants: invs.to_vec(),
            decreases: Vec::new(),
            measures: Vec::new(),
            breaks: Vec::new(),
            depth: outer + 1,
            outer,
            // Not a value of its type when the loop ends at the largest one.
            next: Some(Term::add(i, Term::int(1))),
            erased: self.erased,
        });
        self.block(body, &mut inside, m);
        if !inside.dead {
            self.latch(&inside, span);
        }
        let breaks = self.frames.pop().map_or_else(Vec::new, |f| f.breaks);

        self.havoc(&ws, env);
        if invs.is_empty() {
            return;
        }
        // `inv` holds for the value at which the loop stopped: past the end, or the start if it never ran.
        let past = if inclusive { fold(Term::add(e.clone(), Term::int(1))) } else { e.clone() };
        let runs = self.range(&s).hi.zip(self.range(&e).lo).is_some_and(|(s, e)| s <= e);
        let mut done = env.clone();
        let stop = if runs {
            past
        } else {
            let x = Term::var(self.fresh(&format!("{var}_end"), None));
            done.assume(
                format!("for_exit_{var}"),
                Formula::or_all(vec![
                    Formula::and_all(vec![Formula::Le(s.clone(), e.clone()), Formula::Eq(x.clone(), past)]),
                    Formula::and_all(vec![Formula::Gt(s.clone(), e), Formula::Eq(x.clone(), s)]),
                ]),
            );
            x
        };
        done.slots.push(slot(stop));
        self.assume_invs(invs, "for_exit", &mut done);
        done.slots.pop();
        let mut arms = vec![(done, void())];
        arms.extend(breaks.into_iter().map(|e| (e, void())));
        self.join(env, arms, None);
    }

    // ------------------------------------------------------------------------
    // The function
    // ------------------------------------------------------------------------

    /// Whether there are `req` clauses, and whether no arguments satisfy them.
    fn function(&mut self) -> (bool, bool) {
        let f = self.f;
        for reserved in [WORD_MAX, "select", "store", "seq_len"] {
            self.used_names.insert(reserved.to_string());
        }
        let mut env = Env { slots: Vec::new(), facts: Vec::new(), dead: false };
        for p in &f.sig.params {
            let v = self.unknown(&p.name, &p.ty, false);
            let borrowed = p.mode == ParamMode::Mut && matches!(p.ty, TypeExpr::Slice(_));
            env.slots.push(Slot { borrowed, ..Slot::new(&p.name, v) });
        }
        self.old_slots = env.slots.clone();

        let mut has_req = false;
        let implied = implied_reqs(f, self.idx);
        for (i, c) in f.sig.contracts.iter().filter(|c| c.kind == ContractKind::Req).chain(&implied).enumerate() {
            has_req = true;
            let req = self.spec(&c.expr, &mut env);
            let label = c.label.clone().map_or_else(|| format!("req_{i}"), |l| format!("req_{l}"));
            env.assume(label, req);
        }
        let vacuous = has_req && !self.dry && {
            let (facts, widths) = self.problem(&env.facts.iter().collect::<Vec<_>>(), &Formula::True);
            !check_assumptions_sat(&facts, &widths)
        };

        let dec = fn_decreases(f);
        self.entry_measures = self.measures(&dec, &mut env);
        for (i, (e, t)) in dec.iter().zip(self.entry_measures.clone()).enumerate() {
            if let Some(t) = t {
                let text = format!("decreases {} >= 0 (entry)", self.text(e.span));
                let hint = "function `decreases` expression must be `>= 0` on entry";
                let goal = Formula::Ge(t, Term::int(0));
                self.oblige(&env, ObligationKind::DecreasesNonNeg, format!("fn_dec_nonneg_{i}"), e.span, text, goal, hint, None);
            }
        }

        let m = if fn_is_lemma(f) { Mode::Ghost } else { Mode::Run };
        let v = self.block(&f.body, &mut env, m);
        if !env.dead {
            self.postconditions(v, f.body.span, &env, m);
        }
        (has_req, vacuous)
    }
}

fn receiver_name(e: &Expr) -> &str {
    place_root(e).unwrap_or("vec")
}

fn fn_decreases(f: &FnDecl) -> Vec<Expr> {
    let dec = f.sig.contracts.iter().filter(|c| c.kind == ContractKind::Decreases);
    dec.flat_map(|c| std::iter::once(&c.expr).chain(&c.extra_exprs)).cloned().collect()
}

/// `ty` with the type parameters replaced.
fn subst(ty: &TypeExpr, map: &HashMap<String, TypeExpr>) -> TypeExpr {
    match ty {
        TypeExpr::Named(n, args) => match map.get(n) {
            Some(t) => t.clone(),
            None => TypeExpr::Named(n.clone(), args.iter().map(|a| subst(a, map)).collect()),
        },
        TypeExpr::Slice(t) => TypeExpr::Slice(Box::new(subst(t, map))),
        TypeExpr::Array(t, n) => TypeExpr::Array(Box::new(subst(t, map)), n.clone()),
        TypeExpr::Option(t) => TypeExpr::Option(Box::new(subst(t, map))),
        TypeExpr::Result(a, b) => TypeExpr::Result(Box::new(subst(a, map)), Box::new(subst(b, map))),
        TypeExpr::Void => TypeExpr::Void,
    }
}

/// The answer of Z3 alone, or of both solvers: when they disagree, Z3 is right. `builtin` is the answer of
/// the built-in one.
fn solve(backend: SolverBackend, builtin: SmtStatus, smt2: &str) -> SmtStatus {
    let refuted = |solver: &str, other: &str| match &builtin {
        SmtStatus::Falsified { counterexample, verified_model, .. } => {
            SmtStatus::Falsified { counterexample: counterexample.clone(), verified_model: *verified_model, solver: solver.to_string() }
        }
        _ => SmtStatus::Falsified { counterexample: BTreeMap::new(), verified_model: false, solver: other.to_string() },
    };
    let proved = |solver: &str| SmtStatus::Proved { unsat_core: vec!["z3_unsat".to_string()], solver: solver.to_string() };
    let answer = run_external_z3_smt2(smt2).map(|lines| lines.first().cloned().unwrap_or_default());
    match (backend, answer.as_deref()) {
        (SolverBackend::Z3, Ok("unsat")) => proved("z3"),
        (SolverBackend::Z3, Ok("sat")) => refuted("z3", "z3"),
        (SolverBackend::Z3, Ok(_)) => SmtStatus::Unknown { reason: "z3 returned unknown".to_string(), solver: "z3".to_string() },
        (SolverBackend::Z3, Err(e)) => SmtStatus::Unknown { reason: e.to_string(), solver: "z3".to_string() },
        (_, Ok("unsat")) => match builtin {
            SmtStatus::Proved { unsat_core, .. } => SmtStatus::Proved { unsat_core, solver: "builtin+z3".to_string() },
            _ => proved("z3_fallback"),
        },
        (_, Ok("sat")) => refuted("builtin+z3", "z3_refuted"),
        _ => builtin,
    }
}
