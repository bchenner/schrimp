//! MVS Passive SSA Verification Condition Generator (VCGen) & Tarjan SCC
//! Totality Analyzer for Schrimp v0.7.
//!
//! Exploits Schrimp's zero-lifetime Mutable Value Semantics (`noalias`, lexical
//! borrows) so mutable-state verification lowers cleanly to pure value-passing
//! SSA without prophecy variables, magic wands, or heap frame annotations.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, place_root, walk_block, walk_expr};
use crate::sha256::sha256_hex;
use crate::span::Span;
use crate::verify_arith::ExactInt;
use crate::verify_cert::{CertObligation, emit_fn_lean4, emit_fn_smt2, emit_single_obligation_smt2};
use crate::verify_smt::{
    Formula, IntWidth, NamedAssumption, SmtStatus, SolverBackend, Term,
    check_assumptions_sat, check_obligation, run_external_z3_smt2,
};

// ============================================================================
// 1. Public Verification Result & Site Witness Metadata
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObligationKind {
    Bounds,
    DivZero,
    Overflow,
    CalleeReq,
    Postcondition,
    LoopInvEntry,
    LoopInvPreserve,
    StructInv,
    DecreasesNonNeg,
    DecreasesStrict,
    ProofAssert,
}

impl ObligationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bounds => "bounds",
            Self::DivZero => "div_nonzero",
            Self::Overflow => "overflow",
            Self::CalleeReq => "callee_req",
            Self::Postcondition => "ens",
            Self::LoopInvEntry => "inv_entry",
            Self::LoopInvPreserve => "inv_preserve",
            Self::StructInv => "struct_inv",
            Self::DecreasesNonNeg => "dec_nonneg",
            Self::DecreasesStrict => "dec_strict",
            Self::ProofAssert => "proof_assert",
        }
    }

    pub fn diag_code(&self) -> &'static str {
        match self {
            Self::Bounds => "BND001",
            Self::DivZero => "DIV001",
            Self::Overflow => "OVF001",
            Self::CalleeReq => "REQ001",
            Self::Postcondition => "ENS001",
            Self::LoopInvEntry => "INV001",
            Self::LoopInvPreserve => "INV002",
            Self::StructInv => "INV001",
            Self::DecreasesNonNeg => "DEC001",
            Self::DecreasesStrict => "DEC002",
            Self::ProofAssert => "PAS001",
        }
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedObligation {
    pub id: String,
    pub fn_name: String,
    pub kind: ObligationKind,
    pub code: String,
    pub label: String,
    pub span: Span,
    pub expr_text: String,
    pub hypotheses: Vec<String>,
    pub goal_text: String,
    pub status: SmtStatus,
    pub hint: String,
    pub smt2_vc: String,
    pub vc_smt2_sha256: String,
    /// True iff discharging this obligation genuinely relied on at least one `req` clause.
    pub relied_on_req: bool,
    /// For `CalleeReq` obligations, the callee function name & call span.
    pub callee_name: Option<String>,
    pub cert: CertObligation,
}

#[derive(Debug, Clone)]
pub struct TotalityViolation {
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct FnVerificationReport {
    pub fn_name: String,
    pub wants_bounds: bool,
    pub wants_arith: bool,
    pub wants_total: bool,
    pub is_lemma: bool,
    pub has_req_clauses: bool,
    pub vacuous_req: bool,
    pub obligations: Vec<VerifiedObligation>,
    pub totality_violations: Vec<TotalityViolation>,
    /// Proved `arr[idx]` spans mapped to `(witness_id, vc_smt2_sha256, relied_on_req)`.
    pub proved_bounds_witnesses: BTreeMap<(usize, usize), (String, String, bool)>,
    /// Call spans `(byte_start, byte_end)` where a verified caller statically discharged callee `req`!
    pub proved_fast_calls: BTreeMap<(usize, usize), (String, String)>,
    pub used_req_for_bounds_proof: bool,
    pub smt2: String,
    pub lean4: String,
    pub proof_key_sha256: String,
    pub cache_hit: bool,
    pub elapsed_us: u128,
}

impl FnVerificationReport {
    pub fn all_proved(&self) -> bool {
        self.totality_violations.is_empty()
            && self
                .obligations
                .iter()
                .all(|o| matches!(o.status, SmtStatus::Proved { .. }))
    }

    pub fn bounds_proved(&self) -> bool {
        self.obligations
            .iter()
            .filter(|o| o.kind == ObligationKind::Bounds)
            .all(|o| matches!(o.status, SmtStatus::Proved { .. }))
    }

    pub fn arith_proved(&self) -> bool {
        self.obligations
            .iter()
            .filter(|o| matches!(o.kind, ObligationKind::DivZero | ObligationKind::Overflow))
            .all(|o| matches!(o.status, SmtStatus::Proved { .. }))
    }

    /// Spans of `+ - *` and unary `-` shown not to overflow, and whether that used a `req` clause.
    /// A span counts only if every overflow obligation on it was proved.
    pub fn proved_arith_spans(&self) -> (HashSet<(usize, usize)>, bool) {
        let mut proved = HashSet::new();
        let mut open = HashSet::new();
        let mut used_req = false;
        for o in self.obligations.iter().filter(|o| o.kind == ObligationKind::Overflow) {
            let key = (o.span.start, o.span.end);
            if !matches!(o.status, SmtStatus::Proved { .. }) {
                open.insert(key);
            } else if o.label.starts_with("arith_") || o.label.starts_with("assign_") || o.label == "neg_overflow" {
                proved.insert(key);
                used_req |= o.relied_on_req;
            }
        }
        (proved.difference(&open).copied().collect(), used_req)
    }

    pub fn total_proved(&self) -> bool {
        self.totality_violations.is_empty()
            && self.obligations.iter().all(|o| matches!(o.status, SmtStatus::Proved { .. }))
    }

    pub fn total_index_sites(&self) -> usize {
        self.obligations
            .iter()
            .filter(|o| o.kind == ObligationKind::Bounds)
            .count()
    }

    pub fn proved_index_sites(&self) -> usize {
        self.proved_bounds_witnesses.len()
    }
}

// ============================================================================
// 2. Attribute & Program Index Helpers + Tarjan SCC Recursion Detection
// ============================================================================

pub fn fn_wants_bounds(f: &FnDecl) -> bool {
    f.sig.attrs.iter().any(|a| {
        a.name == "total"
            || a.name == "lemma"
            || (a.name == "verify"
                && (a.args.is_empty()
                    || a.args.iter().any(|arg| matches!(arg.value.as_str(), "bounds" | "all" | "total" | "arith"))))
    })
}

pub fn fn_wants_arith(f: &FnDecl) -> bool {
    f.sig.attrs.iter().any(|a| {
        a.name == "total"
            || a.name == "lemma"
            || (a.name == "verify"
                && (a.args.is_empty()
                    || a.args.iter().any(|arg| matches!(arg.value.as_str(), "arith" | "all" | "total"))))
    })
}

pub fn fn_wants_total(f: &FnDecl) -> bool {
    f.sig.attrs.iter().any(|a| {
        a.name == "total"
            || a.name == "lemma"
            || (a.name == "verify" && a.args.iter().any(|arg| arg.value == "total"))
    })
}

pub fn fn_is_lemma(f: &FnDecl) -> bool {
    f.sig.attrs.iter().any(|a| a.name == "lemma")
}

pub fn fn_needs_verification(f: &FnDecl) -> bool {
    if f.sig.is_gpu {
        return false;
    }
    fn_wants_bounds(f)
        || fn_wants_arith(f)
        || fn_wants_total(f)
        || fn_is_lemma(f)
        || f.sig.contracts.iter().any(|c| matches!(c.kind, ContractKind::Ens | ContractKind::Decreases))
}

#[derive(Clone)]
pub struct ProgramIndex<'a> {
    pub fns: HashMap<String, &'a FnDecl>,
    pub structs: HashMap<String, &'a StructDecl>,
    pub consts: HashMap<String, ExactInt>,
    /// Maps each fn name to its SCC ID, and whether that SCC is recursive (size > 1 or self-loop).
    pub scc_id: HashMap<String, usize>,
    pub scc_recursive: HashSet<usize>,
}

impl<'a> ProgramIndex<'a> {
    pub fn build(prog: &'a Program) -> Self {
        let mut fns = HashMap::new();
        let mut structs = HashMap::new();
        let mut consts = HashMap::new();

        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    fns.insert(f.sig.name.clone(), f);
                }
                Item::Struct(s) => {
                    structs.insert(s.name.clone(), s);
                }
                Item::Const(c) => {
                    if let ExprKind::Int(n) = c.value.kind {
                        consts.insert(c.name.clone(), ExactInt::from_i128(n));
                    }
                }
                _ => {}
            }
        }

        // Build call graph among module functions & run Tarjan SCC
        let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (name, f) in &fns {
            let mut callees = BTreeSet::new();
            collect_direct_callees_block(&f.body, &mut callees);
            callees.retain(|c| fns.contains_key(c));
            adj.insert(name.clone(), callees);
        }

        let (scc_id, scc_recursive) = tarjan_sccs(&adj);
        Self {
            fns,
            structs,
            consts,
            scc_id,
            scc_recursive,
        }
    }

    pub fn is_recursive(&self, fn_name: &str) -> bool {
        self.scc_id
            .get(fn_name)
            .is_some_and(|id| self.scc_recursive.contains(id))
    }

    pub fn same_scc(&self, a: &str, b: &str) -> bool {
        match (self.scc_id.get(a), self.scc_id.get(b)) {
            (Some(ia), Some(ib)) => ia == ib && self.scc_recursive.contains(ia),
            _ => false,
        }
    }
}

fn tarjan_sccs(adj: &BTreeMap<String, BTreeSet<String>>) -> (HashMap<String, usize>, HashSet<usize>) {
    struct State {
        index: usize,
        indices: HashMap<String, usize>,
        lowlink: HashMap<String, usize>,
        on_stack: HashSet<String>,
        stack: Vec<String>,
        scc_id: HashMap<String, usize>,
        scc_recursive: HashSet<usize>,
        next_scc: usize,
    }
    fn strongconnect(v: &str, adj: &BTreeMap<String, BTreeSet<String>>, st: &mut State) {
        let idx = st.index;
        st.index += 1;
        st.indices.insert(v.to_string(), idx);
        st.lowlink.insert(v.to_string(), idx);
        st.stack.push(v.to_string());
        st.on_stack.insert(v.to_string());

        if let Some(nbrs) = adj.get(v) {
            for w in nbrs {
                if !st.indices.contains_key(w) {
                    strongconnect(w, adj, st);
                    let lw = st.lowlink[w];
                    let lv = st.lowlink[v];
                    if lw < lv {
                        st.lowlink.insert(v.to_string(), lw);
                    }
                } else if st.on_stack.contains(w) {
                    let iw = st.indices[w];
                    let lv = st.lowlink[v];
                    if iw < lv {
                        st.lowlink.insert(v.to_string(), iw);
                    }
                }
            }
        }

        if st.lowlink[v] == st.indices[v] {
            let sid = st.next_scc;
            st.next_scc += 1;
            let mut members = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack.remove(&w);
                st.scc_id.insert(w.clone(), sid);
                members.push(w.clone());
                if w == v {
                    break;
                }
            }
            let is_rec = members.len() > 1
                || (members.len() == 1
                    && adj
                        .get(&members[0])
                        .is_some_and(|nbrs| nbrs.contains(&members[0])));
            if is_rec {
                st.scc_recursive.insert(sid);
            }
        }
    }

    let mut st = State {
        index: 0,
        indices: HashMap::new(),
        lowlink: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        scc_id: HashMap::new(),
        scc_recursive: HashSet::new(),
        next_scc: 0,
    };
    for k in adj.keys() {
        if !st.indices.contains_key(k) {
            strongconnect(k, adj, &mut st);
        }
    }
    (st.scc_id, st.scc_recursive)
}

fn collect_direct_callees_block(blk: &Block, out: &mut BTreeSet<String>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Ret { value: Some(value), .. } => {
                collect_direct_callees_expr(value, out);
            }
            Stmt::Assign { target, value, .. } => {
                collect_direct_callees_expr(target, out);
                collect_direct_callees_expr(value, out);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                collect_direct_callees_expr(cond, out);
                collect_direct_callees_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_direct_callees_block(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_direct_callees_expr(cond, out);
                collect_direct_callees_block(body, out);
            }
            Stmt::ForRange { start, end, body, .. } => {
                collect_direct_callees_expr(start, out);
                collect_direct_callees_expr(end, out);
                collect_direct_callees_block(body, out);
            }
            Stmt::GhostBlock { body, .. } => collect_direct_callees_block(body, out),
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_direct_callees_expr(t, out);
    }
}

fn collect_direct_callees_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                out.insert(n.clone());
            }
            collect_direct_callees_expr(callee, out);
            for a in args {
                collect_direct_callees_expr(&a.expr, out);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_direct_callees_expr(receiver, out);
            for a in args {
                collect_direct_callees_expr(&a.expr, out);
            }
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            collect_direct_callees_expr(l, out);
            collect_direct_callees_expr(r, out);
        }
        ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Cast(x, _) | ExprKind::Try(x) => {
            collect_direct_callees_expr(x, out);
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            collect_direct_callees_expr(cond, out);
            collect_direct_callees_block(then_blk, out);
            collect_direct_callees_block(else_blk, out);
        }
        ExprKind::ArrayLit(es) => {
            for x in es {
                collect_direct_callees_expr(x, out);
            }
        }
        ExprKind::Block(b) | ExprKind::Comptime(b) => collect_direct_callees_block(b, out),
        _ => {}
    }
}

// ============================================================================
// 3. MVS Passive SSA Verification Environment & VCGen
// ============================================================================

#[derive(Clone)]
struct SsaEnv {
    /// Current SSA variable name for each Schrimp variable (e.g. `i` -> `i_2`).
    cur_var: HashMap<String, String>,
    /// Entry SSA variable name for `old(x)` lookup (e.g. `x` -> `x_0`).
    entry_var: HashMap<String, String>,
    /// Current slice length SSA name for each indexable slice/Vec/Arr.
    slice_len_var: HashMap<String, String>,
    /// Entry slice length SSA name for `old(xs.len)`.
    entry_len_var: HashMap<String, String>,
    /// Variable bitwidth types (keyed by SSA variable name).
    var_widths: BTreeMap<String, IntWidth>,
    /// Source Schrimp variable -> bitwidth (for fresh SSA allocation & arithmetic checks).
    src_widths: HashMap<String, IntWidth>,
    /// Source Schrimp variable -> struct type name (for struct `inv` assumptions).
    src_struct_types: HashMap<String, String>,
    /// Slice/Vec/Arr variable -> integer element width (for sound `select(arr, i)` element-range axioms).
    slice_elem_widths: HashMap<String, IntWidth>,
    /// Float scalar variables or float-element slices (so IEEE-754 `/` never triggers integer `DIV001`).
    float_vars: HashSet<String>,
    float_slices: HashSet<String>,
    /// Boolean scalar variables & SSA-keyed defining formulas (so `let ok = v >= 0 && v <= 100; if ok { ... }`
    /// links directly without extra DPLL branching or Int/Bool sort collisions!).
    bool_vars: HashSet<String>,
    bool_defs: HashMap<String, Formula>,
    /// Active path assumptions (ordered, named).
    assumptions: Vec<NamedAssumption>,
    /// Loop context for `cont` (latch invariants + decreases) and `break`!
    loop_stack: Vec<LoopFrame>,
}

impl SsaEnv {
    fn resolve_bool_var(&self, src_name: &str) -> Formula {
        let ssa = self.cur_var.get(src_name).cloned().unwrap_or_else(|| src_name.to_string());
        if let Some(def) = self.bool_defs.get(&ssa) {
            def.clone()
        } else {
            Formula::BoolVar(ssa)
        }
    }
}

/// The values and the lengths that the parameters of a callee stand for.
type Binding<'t> = (&'t HashMap<String, Term>, &'t HashMap<String, Term>);

#[derive(Clone)]
struct LoopFrame {
    invariants: Vec<Contract>,
    decreases: Vec<Expr>,
    entry_measures: Vec<Term>,
    /// Snapshots of SSA env reaching `break` statements inside the loop.
    break_envs: Vec<SsaEnv>,
}

struct VcGen<'a> {
    f: &'a FnDecl,
    idx: &'a ProgramIndex<'a>,
    src: &'a str,
    wants_bounds: bool,
    wants_arith: bool,
    wants_total: bool,
    is_lemma: bool,
    solver_backend: SolverBackend,
    next_ssa: HashMap<String, usize>,
    next_ob: usize,
    entry_measures: Vec<Term>,
    obligations: Vec<VerifiedObligation>,
    totality_violations: Vec<TotalityViolation>,
    proved_bounds_witnesses: BTreeMap<(usize, usize), (String, String, bool)>,
    proved_fast_calls: BTreeMap<(usize, usize), (String, String)>,
    used_req_for_bounds_proof: bool,
}

impl<'a> VcGen<'a> {
    fn fresh_ssa(&mut self, base: &str, width: Option<IntWidth>, env: &mut SsaEnv) -> String {
        let ver = self.next_ssa.entry(base.to_string()).or_insert(0);
        let name = if *ver == 0 {
            base.to_string()
        } else {
            format!("{}_{}", base, *ver)
        };
        *ver += 1;
        env.cur_var.insert(base.to_string(), name.clone());
        if let Some(w) = width {
            env.var_widths.insert(name.clone(), w);
            env.src_widths.insert(base.to_string(), w);
        }
        name
    }

    /// A new variable for a value the solver has no term for. Nothing is known about it but the range of
    /// its type.
    fn opaque(&mut self, width: Option<IntWidth>, env: &mut SsaEnv) -> Term {
        let name = format!("opaque_{}", self.next_ob);
        self.next_ob += 1;
        if let Some(w) = width {
            env.var_widths.insert(name.clone(), w);
        }
        Term::Var(name)
    }

    /// `x << k`, `x >> k`, `shl_T(x, k)` and `shr_T(x, k)`: the amount must be below the width (`OVF001`),
    /// else the program traps. `literal` is the amount if it is written as a number.
    #[allow(clippy::too_many_arguments)]
    fn verify_shift(
        &mut self,
        right: bool,
        w: Option<IntWidth>,
        limit: u32,
        x: Option<Term>,
        k: Option<Term>,
        literal: Option<i128>,
        span: Span,
        env: &mut SsaEnv,
        in_ghost: bool,
    ) -> Term {
        if !in_ghost && self.wants_arith {
            let sh = k.clone().unwrap_or_else(|| self.opaque(None, env));
            let hint = match w {
                Some(_) => format!("shift amount must satisfy `0 <= k < {}`", limit),
                None => format!("shift amount must satisfy `0 <= k < {}`: give the shifted value a type, as in `(1 as u32) << k`", limit),
            };
            self.check_and_record(
                env,
                ObligationKind::Overflow,
                format!("{}_shift_width", if right { "shr" } else { "shl" }),
                span,
                self.span_snippet(span),
                Formula::and_all(vec![Formula::Ge(sh.clone(), Term::int(0)), Formula::Lt(sh, Term::int(i64::from(limit)))]),
                hint,
                None,
            );
        }
        let value = match (x, k, literal) {
            (Some(x), _, Some(k)) if right && (0..i128::from(limit)).contains(&k) => return Term::ShrConst(Box::new(x), k as u32),
            // Another width drops other bits, so it is another function.
            (Some(x), Some(k), _) => {
                w.map(|w| Term::App(format!("fn_{}_{:?}", if right { "shr" } else { "shl" }, w).to_lowercase(), vec![x, k]))
            }
            _ => None,
        };
        // The solver has no range for the other shifts, so the result gets the one of its type.
        let r = self.opaque(w, env);
        if let Some(v) = value {
            env.assumptions.push(NamedAssumption { label: format!("shift_{}", self.next_ob), formula: Formula::Eq(r.clone(), v) });
        }
        r
    }

    /// The term that stands for a value bound to a parameter or field of type `ty`. Every bound name needs
    /// one: a contract would otherwise read the caller's own variable of the same name.
    fn bound_term(&mut self, ty: &TypeExpr, value: &Expr, term: Option<Term>, env: &mut SsaEnv) -> Term {
        if !is_bool_type(ty) {
            return term.unwrap_or_else(|| self.opaque(type_to_width(ty), env));
        }
        let var = self.opaque(None, env);
        if let (Term::Var(name), Some(f)) = (&var, self.lower_formula_pure(value, env, false, None, None)) {
            let b = Formula::BoolVar(name.clone());
            env.assumptions.push(NamedAssumption {
                label: format!("bind_{}", name),
                formula: Formula::or_all(vec![
                    Formula::and_all(vec![b.clone(), f.clone()]),
                    Formula::and_all(vec![Formula::not(b), Formula::not(f)]),
                ]),
            });
        }
        var
    }

    /// A new length variable for the slice or `Vec` called `name`.
    fn fresh_len(&mut self, name: &str, env: &mut SsaEnv) -> String {
        let mut lv = format!("{}_len", name);
        if env.var_widths.contains_key(&lv) {
            lv = format!("{}_len_{}", name, self.next_ob);
            self.next_ob += 1;
        }
        env.slice_len_var.insert(name.to_string(), lv.clone());
        env.var_widths.insert(lv.clone(), IntWidth::Usize);
        lv
    }

    /// Everything that running a piece of code may change, with the fields of a struct as names of their own.
    fn writes(&self, env: &SsaEnv, walk: impl FnOnce(&mut Writes<'_>)) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut w = Writes { idx: self.idx, env, vars: BTreeSet::new(), resized: BTreeSet::new() };
        walk(&mut w);
        for v in w.vars.clone() {
            w.vars.extend(self.field_vars(&v, env));
        }
        w.resized.retain(|v| env.slice_len_var.contains_key(v));
        (w.vars, w.resized)
    }

    fn field_vars(&self, name: &str, env: &SsaEnv) -> Vec<String> {
        let decl = env.src_struct_types.get(name).and_then(|s| self.idx.structs.get(s));
        decl.map_or(Vec::new(), |d| d.fields.iter().map(|f| format!("{}_{}", name, f.name)).collect())
    }

    /// Forgets the values of `vars` and the lengths of `resized`.
    fn havoc(&mut self, (vars, resized): &(BTreeSet<String>, BTreeSet<String>), env: &mut SsaEnv) {
        for v in vars {
            let w = env.src_widths.get(v).copied();
            let _ = self.fresh_ssa(v, w, env);
        }
        for v in resized {
            let _ = self.fresh_len(v, env);
        }
    }

    /// After an `if`: a length that a branch changed becomes a new variable, equal to the one of the branch
    /// that ran.
    fn merge_lens(&mut self, resized: &BTreeSet<String>, t: &SsaEnv, e: &SsaEnv, env: &mut SsaEnv, then_conj: &mut Vec<Formula>, else_conj: &mut Vec<Formula>) {
        for v in resized {
            let new = Term::Var(self.fresh_len(v, env));
            for (from, conj) in [(t, &mut *then_conj), (e, &mut *else_conj)] {
                if let Some(old) = from.slice_len_var.get(v) {
                    conj.push(Formula::Eq(new.clone(), Term::Var(old.clone())));
                }
            }
        }
    }

    /// The value of an integer method, given the terms of its operands. What the solver cannot express is
    /// a new variable, so nothing is assumed about it beyond its range.
    fn int_method(&mut self, method: &str, recv: Option<Term>, arg: Option<Term>, w: Option<IntWidth>, env: &mut SsaEnv) -> Option<Term> {
        if matches!(method, "count_ones" | "leading_zeros" | "trailing_zeros") {
            let n = self.opaque(Some(IntWidth::U32), env);
            env.assumptions.push(NamedAssumption {
                label: format!("bit_count_{}", self.next_ob),
                formula: Formula::Le(n.clone(), Term::int(64)),
            });
            return Some(n);
        }
        if method == "saturating_sub" && w.is_some_and(IntWidth::is_unsigned) {
            if let (Some(a), Some(b)) = (recv, arg) {
                return Some(Term::Ite(
                    Box::new(Formula::Ge(a.clone(), b.clone())),
                    Box::new(Term::sub(a, b)),
                    Box::new(Term::int(0)),
                ));
            }
        }
        if method == "to_bits" || keeps_int_type(method) {
            return Some(self.opaque(w, env));
        }
        None
    }

    fn line_col(&self, byte_pos: usize) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for (i, b) in self.src.as_bytes().iter().enumerate() {
            if i >= byte_pos {
                break;
            }
            if *b == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn span_snippet(&self, sp: Span) -> String {
        if sp.start < sp.end && sp.end <= self.src.len() {
            self.src[sp.start..sp.end].trim().to_string()
        } else {
            String::new()
        }
    }

    /// Discharges a single proof obligation, builds its non-vacuous `.smt2` VC,
    /// optionally cross-checks with external Z3, and computes exact `relied_on_req`!
    fn check_and_record(
        &mut self,
        env: &SsaEnv,
        kind: ObligationKind,
        label: String,
        span: Span,
        expr_text: String,
        goal: Formula,
        hint: String,
        callee_name: Option<String>,
    ) -> bool {
        let ob_num = self.next_ob;
        self.next_ob += 1;
        let id = format!("{}#ob{}", self.f.sig.name, ob_num);
        let code = kind.diag_code().to_string();
        let (line, col) = self.line_col(span.start);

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
            assumptions: env.assumptions.clone(),
            goal: goal.clone(),
            var_widths: env.var_widths.clone(),
        };

        let smt2_vc = emit_single_obligation_smt2(&self.f.sig.name, &cert);
        let vc_smt2_sha256 = sha256_hex(smt2_vc.as_bytes());

        // Solve with built-in solver and/or external Z3
        let mut status = match self.solver_backend {
            SolverBackend::Builtin => check_obligation(&env.assumptions, &goal, &env.var_widths),
            SolverBackend::Z3 => match run_external_z3_smt2(&smt2_vc) {
                Ok(lines) if lines.first().map(|s| s.as_str()) == Some("unsat") => SmtStatus::Proved {
                    unsat_core: vec!["z3_unsat".to_string()],
                    solver: "z3".to_string(),
                },
                Ok(lines) if lines.first().map(|s| s.as_str()) == Some("sat") => {
                    // Use built-in solver to extract pretty counterexample if possible
                    match check_obligation(&env.assumptions, &goal, &env.var_widths) {
                        SmtStatus::Falsified { counterexample, verified_model, .. } => SmtStatus::Falsified {
                            counterexample,
                            verified_model,
                            solver: "z3".to_string(),
                        },
                        _ => SmtStatus::Falsified {
                            counterexample: BTreeMap::new(),
                            verified_model: false,
                            solver: "z3".to_string(),
                        },
                    }
                }
                Ok(_) => SmtStatus::Unknown { reason: "z3 returned unknown".to_string(), solver: "z3".to_string() },
                Err(e) => SmtStatus::Unknown { reason: e, solver: "z3".to_string() },
            },
            SolverBackend::Both => {
                let b_res = check_obligation(&env.assumptions, &goal, &env.var_widths);
                match run_external_z3_smt2(&smt2_vc) {
                    Ok(lines) => match lines.first().map(|s| s.as_str()) {
                        Some("unsat") => match b_res {
                            SmtStatus::Proved { unsat_core, .. } => SmtStatus::Proved {
                                unsat_core,
                                solver: "builtin+z3".to_string(),
                            },
                            _ => SmtStatus::Proved {
                                unsat_core: vec!["z3_unsat".to_string()],
                                solver: "z3_fallback".to_string(),
                            },
                        },
                        Some("sat") => {
                            // CRITICAL SOUNDNESS CROSS-CHECK: if builtin claimed Proved but Z3 says SAT,
                            // trust Z3 and mark Falsified so we NEVER accept an unsound proof!
                            match b_res {
                                SmtStatus::Falsified { counterexample, verified_model, .. } => SmtStatus::Falsified {
                                    counterexample,
                                    verified_model,
                                    solver: "builtin+z3".to_string(),
                                },
                                _ => SmtStatus::Falsified {
                                    counterexample: BTreeMap::new(),
                                    verified_model: false,
                                    solver: "z3_refuted".to_string(),
                                },
                            }
                        }
                        _ => b_res,
                    },
                    Err(_) => b_res,
                }
            }
        };

        // If builtin returned Unknown on non-linear arithmetic and Z3 is installed when backend == Builtin,
        // keep strictly built-in unless Z3/Both was requested (so offline CI stays 100% deterministic!).
        let proved = matches!(status, SmtStatus::Proved { .. });

        // Determine exact `relied_on_req`: test if dropping `req_*` assumptions causes proof to fail!
        let relied_on_req = if proved && env.assumptions.iter().any(|a| a.label.starts_with("req_")) {
            let without_req: Vec<NamedAssumption> = env
                .assumptions
                .iter()
                .filter(|a| !a.label.starts_with("req_"))
                .cloned()
                .collect();
            !matches!(check_obligation(&without_req, &goal, &env.var_widths), SmtStatus::Proved { .. })
        } else {
            false
        };

        if proved && kind == ObligationKind::Bounds {
            self.proved_bounds_witnesses
                .insert((span.start, span.end), (id.clone(), vc_smt2_sha256.clone(), relied_on_req));
            if relied_on_req {
                self.used_req_for_bounds_proof = true;
            }
        }
        if proved && kind == ObligationKind::CalleeReq {
            if let Some(cn) = &callee_name {
                self.proved_fast_calls
                    .insert((span.start, span.end), (cn.clone(), vc_smt2_sha256.clone()));
            }
        }

        // Normalize solver string if prover proved via interval/simplex
        if let SmtStatus::Proved { ref mut unsat_core, .. } = status {
            if unsat_core.is_empty() {
                unsat_core.push("tautology_or_type_bounds".to_string());
            }
        }

        let hypotheses: Vec<String> = env
            .assumptions
            .iter()
            .map(|a| format!("[{}] {}", a.label, a.formula.format_human()))
            .collect();

        self.obligations.push(VerifiedObligation {
            id,
            fn_name: self.f.sig.name.clone(),
            kind,
            code,
            label,
            span,
            expr_text,
            hypotheses,
            goal_text: goal.format_human(),
            status,
            hint,
            smt2_vc,
            vc_smt2_sha256,
            relied_on_req,
            callee_name,
            cert,
        });
        proved
    }

    // ------------------------------------------------------------------------
    // Expression Translation -> Logical `Term` / `Formula` (Exact SSA)
    // ------------------------------------------------------------------------

    fn infer_width(&self, expr: &Expr, env: &SsaEnv) -> Option<IntWidth> {
        match &expr.kind {
            ExprKind::Int(_) => None, // polymorphic integer literal adapts to peer operand
            ExprKind::Ident(name) => env.src_widths.get(name).copied(),
            ExprKind::Field(base, field) => {
                if field == "len" {
                    Some(IntWidth::Usize)
                } else if let ExprKind::Ident(b) = &base.kind {
                    let fk = format!("{}_{}", b, field);
                    env.src_widths.get(&fk).copied()
                } else {
                    None
                }
            }
            ExprKind::Cast(_, ty) => type_to_width(ty),
            ExprKind::Binary(op, l, _) if op.is_shift() => self.infer_width(l, env),
            ExprKind::Binary(op, l, r) => {
                if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod | BinOp::BitAnd) {
                    self.infer_width(l, env).or_else(|| self.infer_width(r, env))
                } else {
                    None
                }
            }
            ExprKind::Unary(UnOp::Neg, x) => self.infer_width(x, env),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    if let Some(cf) = self.idx.fns.get(n) {
                        return type_to_width(&cf.sig.ret);
                    }
                    if shift_builtin(n).is_some() {
                        return IntWidth::from_type_name(&n[4..]);
                    }
                    if n == "min_u32" || n == "max_u32" {
                        return Some(IntWidth::U32);
                    }
                    if n == "min_i64" || n == "max_i64" || n == "clamp_i64" {
                        return Some(IntWidth::I64);
                    }
                }
                None
            }
            ExprKind::Index(base, _) => {
                if let ExprKind::Ident(arr) = &base.kind {
                    env.slice_elem_widths.get(arr).copied()
                } else {
                    None
                }
            }
            ExprKind::MethodCall { receiver, method, .. } => match method.as_str() {
                "len" => Some(IntWidth::Usize),
                "count_ones" | "leading_zeros" | "trailing_zeros" => Some(IntWidth::U32),
                m if keeps_int_type(m) => self.infer_width(receiver, env),
                _ => None,
            },
            _ => None,
        }
    }

    /// Width and direction of a built-in shift, unless the program has a function of that name.
    fn shift_builtin(&self, name: &str) -> Option<(u32, bool)> {
        shift_builtin(name).filter(|_| !self.idx.fns.contains_key(name))
    }

    fn is_float_expr(&self, expr: &Expr, env: &SsaEnv) -> bool {
        match &expr.kind {
            ExprKind::Float(_) => true,
            ExprKind::Ident(n) => env.float_vars.contains(n),
            ExprKind::Cast(_, dst_ty) => is_float_type(dst_ty),
            ExprKind::Index(base, _) => {
                if let ExprKind::Ident(arr) = &base.kind {
                    env.float_slices.contains(arr)
                } else {
                    false
                }
            }
            ExprKind::Unary(UnOp::Neg, x) => self.is_float_expr(x, env),
            ExprKind::Binary(op, l, r) => {
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod)
                    && (self.is_float_expr(l, env) || self.is_float_expr(r, env))
            }
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    if let Some(cf) = self.idx.fns.get(n) {
                        return is_float_type(&cf.sig.ret);
                    }
                    return n.ends_with("_f32") || n.ends_with("_f64");
                }
                false
            }
            _ => false,
        }
    }

    fn is_bool_expr(&self, expr: &Expr, env: &SsaEnv) -> bool {
        match &expr.kind {
            ExprKind::Bool(_) => true,
            ExprKind::Ident(n) => env.bool_vars.contains(n),
            ExprKind::Unary(UnOp::Not, _) => true,
            ExprKind::Binary(op, _, _) => matches!(
                op,
                BinOp::And
                    | BinOp::Or
                    | BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
            ),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    if let Some(cf) = self.idx.fns.get(n) {
                        return is_bool_type(&cf.sig.ret);
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// Lowers a pure expression to a logical `Term` (no side effects).
    /// `use_entry = true` evaluates inside `old(...)` using entry SSA variables!
    fn lower_term_pure(
        &self,
        expr: &Expr,
        env: &SsaEnv,
        use_entry: bool,
        subst: Option<&HashMap<String, Term>>,
        len_subst: Option<&HashMap<String, Term>>,
    ) -> Option<Term> {
        match &expr.kind {
            ExprKind::Int(n) => Some(Term::Const(ExactInt::from_i128(*n))),
            ExprKind::Ident(name) => {
                if let Some(s) = subst {
                    if let Some(t) = s.get(name) {
                        return Some(t.clone());
                    }
                }
                if let Some(c) = self.idx.consts.get(name) {
                    return Some(Term::Const(c.clone()));
                }
                let ssa = if use_entry {
                    env.entry_var.get(name).or_else(|| env.cur_var.get(name))
                } else {
                    env.cur_var.get(name)
                };
                Some(Term::Var(ssa.cloned().unwrap_or_else(|| name.clone())))
            }
            ExprKind::Field(base, field) => {
                if field == "len" {
                    if let ExprKind::Ident(arr) = &base.kind {
                        if let Some(ls) = len_subst {
                            if let Some(t) = ls.get(arr) {
                                return Some(t.clone());
                            }
                        }
                        let lv = if use_entry {
                            env.entry_len_var.get(arr).or_else(|| env.slice_len_var.get(arr))
                        } else {
                            env.slice_len_var.get(arr)
                        };
                        return Some(Term::Var(lv.cloned().unwrap_or_else(|| format!("{}_len", arr))));
                    }
                }
                if let ExprKind::Ident(b) = &base.kind {
                    let fk = format!("{}_{}", b, field);
                    if let Some(s) = subst {
                        if let Some(t) = s.get(&fk) {
                            return Some(t.clone());
                        }
                    }
                    let ssa = if use_entry {
                        env.entry_var.get(&fk).or_else(|| env.cur_var.get(&fk))
                    } else {
                        env.cur_var.get(&fk)
                    };
                    return Some(Term::Var(ssa.cloned().unwrap_or(fk)));
                }
                None
            }
            ExprKind::MethodCall { receiver, method, args } if method == "len" && args.is_empty() => {
                if let ExprKind::Ident(arr) = &receiver.kind {
                    if let Some(ls) = len_subst {
                        if let Some(t) = ls.get(arr) {
                            return Some(t.clone());
                        }
                    }
                    let lv = if use_entry {
                        env.entry_len_var.get(arr).or_else(|| env.slice_len_var.get(arr))
                    } else {
                        env.slice_len_var.get(arr)
                    };
                    return Some(Term::Var(lv.cloned().unwrap_or_else(|| format!("{}_len", arr))));
                }
                None
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                Some(Term::Neg(Box::new(self.lower_term_pure(x, env, use_entry, subst, len_subst)?)))
            }
            ExprKind::Cast(x, _) => {
                if self.is_float_expr(x, env) {
                    None
                } else {
                    self.lower_term_pure(x, env, use_entry, subst, len_subst)
                }
            }
            ExprKind::Binary(op, l, r) => {
                let lt = self.lower_term_pure(l, env, use_entry, subst, len_subst)?;
                let rt = self.lower_term_pure(r, env, use_entry, subst, len_subst)?;
                match op {
                    BinOp::Shr => match r.kind {
                        ExprKind::Int(k @ 0..=7) => Some(Term::ShrConst(Box::new(lt), k as u32)),
                        ExprKind::Int(k) if self.infer_width(l, env).is_some_and(|w| (0..i128::from(w.shift_limit())).contains(&k)) => {
                            Some(Term::ShrConst(Box::new(lt), k as u32))
                        }
                        _ => None,
                    },
                    BinOp::Add => Some(Term::add(lt, rt)),
                    BinOp::Sub => Some(Term::sub(lt, rt)),
                    BinOp::Mul => Some(Term::mul(lt, rt)),
                    BinOp::Div => Some(Term::div(lt, rt)),
                    BinOp::Mod => Some(Term::rem(lt, rt)),
                    BinOp::BitAnd => Some(Term::BitAnd(Box::new(lt), Box::new(rt))),
                    _ => None,
                }
            }
            ExprKind::Index(base, idx_e) => {
                let arr_t = self.lower_term_pure(base, env, use_entry, subst, len_subst)?;
                let idx_t = self.lower_term_pure(idx_e, env, use_entry, subst, len_subst)?;
                Some(Term::App("select".to_string(), vec![arr_t, idx_t]))
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    if n == "old" && args.len() == 1 {
                        return self.lower_term_pure(&args[0].expr, env, true, subst, len_subst);
                    }
                    if let (Some((bits, true)), 2) = (self.shift_builtin(n), args.len()) {
                        let a = self.lower_term_pure(&args[0].expr, env, use_entry, subst, len_subst)?;
                        if let ExprKind::Int(k) = args[1].expr.kind {
                            if (0..i128::from(bits)).contains(&k) {
                                return Some(Term::ShrConst(Box::new(a), k as u32));
                            }
                        }
                    }
                    if (n == "min_i64" || n == "min_u32") && args.len() == 2 {
                        let a = self.lower_term_pure(&args[0].expr, env, use_entry, subst, len_subst)?;
                        let b = self.lower_term_pure(&args[1].expr, env, use_entry, subst, len_subst)?;
                        return Some(Term::Ite(
                            Box::new(Formula::Le(a.clone(), b.clone())),
                            Box::new(a),
                            Box::new(b),
                        ));
                    }
                    if (n == "max_i64" || n == "max_u32") && args.len() == 2 {
                        let a = self.lower_term_pure(&args[0].expr, env, use_entry, subst, len_subst)?;
                        let b = self.lower_term_pure(&args[1].expr, env, use_entry, subst, len_subst)?;
                        return Some(Term::Ite(
                            Box::new(Formula::Ge(a.clone(), b.clone())),
                            Box::new(a),
                            Box::new(b),
                        ));
                    }
                    if n == "clamp_i64" && args.len() == 3 {
                        let x = self.lower_term_pure(&args[0].expr, env, use_entry, subst, len_subst)?;
                        let lo = self.lower_term_pure(&args[1].expr, env, use_entry, subst, len_subst)?;
                        let hi = self.lower_term_pure(&args[2].expr, env, use_entry, subst, len_subst)?;
                        let inner = Term::Ite(
                            Box::new(Formula::Gt(x.clone(), hi.clone())),
                            Box::new(hi),
                            Box::new(x.clone()),
                        );
                        return Some(Term::Ite(
                            Box::new(Formula::Lt(x, lo.clone())),
                            Box::new(lo),
                            Box::new(inner),
                        ));
                    }
                    // Uninterpreted pure function application for EUF congruence
                    let mut targs = Vec::new();
                    for a in args {
                        targs.push(self.lower_term_pure(&a.expr, env, use_entry, subst, len_subst)?);
                    }
                    return Some(Term::App(format!("fn_{}", n), targs));
                }
                None
            }
            _ => None,
        }
    }

    fn lower_formula_pure(
        &self,
        expr: &Expr,
        env: &SsaEnv,
        use_entry: bool,
        subst: Option<&HashMap<String, Term>>,
        len_subst: Option<&HashMap<String, Term>>,
    ) -> Option<Formula> {
        match &expr.kind {
            ExprKind::Bool(true) => Some(Formula::True),
            ExprKind::Bool(false) => Some(Formula::False),
            ExprKind::Ident(name) => {
                if let Some(Term::Var(v)) = subst.and_then(|s| s.get(name)) {
                    return Some(Formula::BoolVar(v.clone()));
                }
                let ssa = if use_entry {
                    env.entry_var.get(name).or_else(|| env.cur_var.get(name))
                } else {
                    env.cur_var.get(name)
                };
                let ssa_key = ssa.cloned().unwrap_or_else(|| name.clone());
                if !use_entry && subst.is_none() {
                    if let Some(def) = env.bool_defs.get(&ssa_key) {
                        return Some(def.clone());
                    }
                }
                Some(Formula::BoolVar(ssa_key))
            }
            ExprKind::Unary(UnOp::Not, x) => {
                Some(Formula::not(self.lower_formula_pure(x, env, use_entry, subst, len_subst)?))
            }
            ExprKind::Binary(BinOp::And, l, r) => {
                let lf = self.lower_formula_pure(l, env, use_entry, subst, len_subst)?;
                let rf = self.lower_formula_pure(r, env, use_entry, subst, len_subst)?;
                Some(Formula::and_all(vec![lf, rf]))
            }
            ExprKind::Binary(BinOp::Or, l, r) => {
                let lf = self.lower_formula_pure(l, env, use_entry, subst, len_subst)?;
                let rf = self.lower_formula_pure(r, env, use_entry, subst, len_subst)?;
                Some(Formula::or_all(vec![lf, rf]))
            }
            ExprKind::Binary(op, l, r) => {
                if matches!(op, BinOp::Eq | BinOp::Ne)
                    && (self.is_bool_expr(l, env) || self.is_bool_expr(r, env))
                {
                    let lf = self.lower_formula_pure(l, env, use_entry, subst, len_subst)?;
                    let rf = self.lower_formula_pure(r, env, use_entry, subst, len_subst)?;
                    let eq_f = match (&lf, &rf) {
                        (Formula::True, _) => rf,
                        (_, Formula::True) => lf,
                        (Formula::False, _) => Formula::not(rf),
                        (_, Formula::False) => Formula::not(lf),
                        _ => Formula::or_all(vec![
                            Formula::and_all(vec![lf.clone(), rf.clone()]),
                            Formula::and_all(vec![Formula::not(lf), Formula::not(rf)]),
                        ]),
                    };
                    return Some(if *op == BinOp::Eq { eq_f } else { Formula::not(eq_f) });
                }
                if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
                    && (self.is_float_expr(l, env) || self.is_float_expr(r, env))
                {
                    // Float comparisons are opaque booleans (never dropped from `&&` conjunctions
                    // and never split into LIA `<`/`>` disequalities in DPLL(T)!).
                    return Some(Formula::BoolVar(format!("flt_cmp_{}", expr.span.start)));
                }
                let lt = self.lower_term_pure(l, env, use_entry, subst, len_subst)?;
                let rt = self.lower_term_pure(r, env, use_entry, subst, len_subst)?;
                match op {
                    BinOp::Eq => Some(Formula::Eq(lt, rt)),
                    BinOp::Ne => Some(Formula::Ne(lt, rt)),
                    BinOp::Le => Some(Formula::Le(lt, rt)),
                    BinOp::Lt => Some(Formula::Lt(lt, rt)),
                    BinOp::Ge => Some(Formula::Ge(lt, rt)),
                    BinOp::Gt => Some(Formula::Gt(lt, rt)),
                    _ => None,
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    if n == "old" && args.len() == 1 {
                        return self.lower_formula_pure(&args[0].expr, env, true, subst, len_subst);
                    }
                }
                None
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------------------
    // Statement & Expression Verification Walk (Emits All Obligations!)
    // ------------------------------------------------------------------------

    fn verify_expr(&mut self, expr: &Expr, env: &mut SsaEnv, in_ghost: bool) -> Option<Term> {
        match &expr.kind {
            ExprKind::Int(n) => Some(Term::Const(ExactInt::from_i128(*n))),
            ExprKind::Bool(_) | ExprKind::Float(_) | ExprKind::Str(_) => None,
            ExprKind::Ident(n) => {
                if env.bool_vars.contains(n) || env.float_vars.contains(n) {
                    None
                } else {
                    self.lower_term_pure(expr, env, false, None, None)
                }
            }
            ExprKind::Field(_, _) => self.lower_term_pure(expr, env, false, None, None),
            ExprKind::Unary(op, inner) => {
                let it = self.verify_expr(inner, env, in_ghost);
                if *op == UnOp::Neg {
                    if let Some(t) = it {
                        if !in_ghost && self.wants_arith {
                            if let Some(w) = self.infer_width(inner, env) {
                                if !w.is_unsigned() && w != IntWidth::MathInt {
                                    if let (Some(lo), _) = w.bounds() {
                                        let goal = Formula::Ne(t.clone(), Term::Const(lo));
                                        self.check_and_record(
                                            env,
                                            ObligationKind::Overflow,
                                            "neg_overflow".to_string(),
                                            expr.span,
                                            self.span_snippet(expr.span),
                                            goal,
                                            "negation of signed MIN overflows; constrain operand `x > T::MIN`".to_string(),
                                            None,
                                        );
                                    }
                                }
                            }
                        }
                        return Some(Term::Neg(Box::new(t)));
                    }
                }
                None
            }
            ExprKind::Cast(inner, dst_ty) => {
                let it = self.verify_expr(inner, env, in_ghost);
                if is_float_type(dst_ty) {
                    // Float cast (e.g. `cnt as f64`): no integer overflow obligation, and result is float (not int term).
                    return None;
                }
                if self.is_float_expr(inner, env) {
                    // Float -> int cast (`p as i64`, `floor_f32(x) as u32`): Rust (RFC 2345) & Wasm (`trunc_sat`)
                    // lower float-to-int `as` to saturating total ops (zero trap, zero UB), so no `OVF001`!
                    // Mint a fresh typed SSA variable carrying exact `[lo(dst), hi(dst)]` range bounds!
                    if let Some(dst_w) = type_to_width(dst_ty) {
                        let fv = format!("fcast_{}", self.next_ob);
                        self.next_ob += 1;
                        env.var_widths.insert(fv.clone(), dst_w);
                        return Some(Term::Var(fv));
                    }
                    return None;
                }
                if !in_ghost && self.wants_arith {
                    if let (Some(t), Some(dst_w)) = (&it, type_to_width(dst_ty)) {
                        if dst_w != IntWidth::MathInt {
                            let src_w = self.infer_width(inner, env);
                            let needs_check = src_w != Some(dst_w);
                            if needs_check {
                                let (lo, hi) = dst_w.bounds();
                                let mut checks = Vec::new();
                                if let Some(l) = lo {
                                    checks.push(Formula::Ge(t.clone(), Term::Const(l)));
                                }
                                if let Some(h) = hi {
                                    checks.push(Formula::Le(t.clone(), Term::Const(h)));
                                }
                                if !checks.is_empty() {
                                    self.check_and_record(
                                        env,
                                        ObligationKind::Overflow,
                                        format!("cast_{}", dst_ty.format()),
                                        expr.span,
                                        self.span_snippet(expr.span),
                                        Formula::and_all(checks),
                                        format!("prove value fits inside `{}` before casting", dst_ty.format()),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }
                it
            }
            ExprKind::Binary(BinOp::And, l, r) => {
                // Short-circuit `&&`: RHS executes ONLY when LHS holds!
                let _ = self.verify_expr(l, env, in_ghost);
                let saved = env.assumptions.len();
                if let Some(lf) = self.lower_formula_pure(l, env, false, None, None) {
                    env.assumptions.push(NamedAssumption {
                        label: format!("sc_and_{}", self.next_ob),
                        formula: lf,
                    });
                }
                let _ = self.verify_expr(r, env, in_ghost);
                env.assumptions.truncate(saved);
                None
            }
            ExprKind::Binary(BinOp::Or, l, r) => {
                // Short-circuit `||`: RHS executes ONLY when LHS is false!
                let _ = self.verify_expr(l, env, in_ghost);
                let saved = env.assumptions.len();
                if let Some(lf) = self.lower_formula_pure(l, env, false, None, None) {
                    env.assumptions.push(NamedAssumption {
                        label: format!("sc_or_{}", self.next_ob),
                        formula: Formula::not(lf),
                    });
                }
                let _ = self.verify_expr(r, env, in_ghost);
                env.assumptions.truncate(saved);
                None
            }
            ExprKind::Binary(op, l, r) => {
                let lt = self.verify_expr(l, env, in_ghost);
                let rt = self.verify_expr(r, env, in_ghost);
                if op.is_shift() {
                    let w = self.infer_width(l, env);
                    let k = match r.kind {
                        ExprKind::Int(k) => Some(k),
                        _ => None,
                    };
                    // Any integer type has 8 bits.
                    let limit = w.map_or(8, IntWidth::shift_limit);
                    return Some(self.verify_shift(*op == BinOp::Shr, w, limit, lt, rt, k, expr.span, env, in_ghost));
                }
                // IEEE-754 float arithmetic never traps on `/` by 0 or integer overflow!
                if self.is_float_expr(l, env) || self.is_float_expr(r, env) {
                    return None;
                }
                let (Some(lt), Some(rt)) = (lt, rt) else {
                    return None;
                };
                let op_w = self.infer_width(l, env).or_else(|| self.infer_width(r, env));

                // Division / Modulo by zero (`DIV001`) + Signed `MIN / -1` (`OVF001`)!
                if !in_ghost && matches!(op, BinOp::Div | BinOp::Mod) && (self.wants_arith || self.wants_bounds) {
                    let div_goal = Formula::Ne(rt.clone(), Term::int(0));
                    self.check_and_record(
                        env,
                        ObligationKind::DivZero,
                        "div_nonzero".to_string(),
                        expr.span,
                        self.span_snippet(expr.span),
                        div_goal,
                        "prove divisor `!= 0` via `req`, loop invariant, or `if d == 0 { ret ...; }` guard".to_string(),
                        None,
                    );
                    if self.wants_arith {
                        if let Some(w) = op_w {
                            if !w.is_unsigned() && w != IntWidth::MathInt {
                                if let (Some(lo), _) = w.bounds() {
                                    let no_min_neg1 = Formula::or_all(vec![
                                        Formula::Ne(lt.clone(), Term::Const(lo)),
                                        Formula::Ne(rt.clone(), Term::int(-1)),
                                    ]);
                                    self.check_and_record(
                                        env,
                                        ObligationKind::Overflow,
                                        "div_min_neg1".to_string(),
                                        expr.span,
                                        self.span_snippet(expr.span),
                                        no_min_neg1,
                                        "signed `T::MIN / -1` overflows; exclude `a == T::MIN && b == -1`".to_string(),
                                        None,
                                    );
                                }
                            }
                        }
                    }
                }

                // Checked integer overflow (`OVF001`) for `+`, `-`, `*` under `@verify(arith)` / `@total`!
                let res_term = match op {
                    BinOp::Add => Term::add(lt.clone(), rt.clone()),
                    BinOp::Sub => Term::sub(lt.clone(), rt.clone()),
                    BinOp::Mul => Term::mul(lt.clone(), rt.clone()),
                    BinOp::Div => Term::div(lt.clone(), rt.clone()),
                    BinOp::Mod => Term::rem(lt.clone(), rt.clone()),
                    BinOp::BitAnd => Term::BitAnd(Box::new(lt), Box::new(rt)),
                    _ => return None,
                };
                if !in_ghost && self.wants_arith && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
                    if let Some(w) = op_w {
                        if w != IntWidth::MathInt {
                            let (lo, hi) = w.bounds();
                            let mut checks = Vec::new();
                            if let Some(l_b) = lo {
                                checks.push(Formula::Ge(res_term.clone(), Term::Const(l_b)));
                            }
                            if let Some(h_b) = hi {
                                checks.push(Formula::Le(res_term.clone(), Term::Const(h_b)));
                            }
                            if !checks.is_empty() {
                                self.check_and_record(
                                    env,
                                    ObligationKind::Overflow,
                                    format!("arith_{}", op.as_str()),
                                    expr.span,
                                    self.span_snippet(expr.span),
                                    Formula::and_all(checks),
                                    format!(
                                        "arithmetic `{}` can overflow/underflow `{:?}`; tighten `req`/`inv` or rewrite without overflow (e.g. `lo + (hi - lo) / 2`)",
                                        self.span_snippet(expr.span),
                                        w
                                    ),
                                    None,
                                );
                            }
                        }
                    }
                }
                Some(res_term)
            }
            ExprKind::Index(base, idx_e) => {
                let _ = self.verify_expr(base, env, in_ghost);
                let idx_t = self.verify_expr(idx_e, env, in_ghost);
                if !in_ghost && self.wants_bounds {
                    if let ExprKind::Ident(arr_name) = &base.kind {
                        if let Some(len_var) = env.slice_len_var.get(arr_name).cloned() {
                            let idx_term = idx_t.clone().unwrap_or_else(|| Term::var("__unknown_idx"));
                            let goal = Formula::and_all(vec![
                                Formula::Ge(idx_term.clone(), Term::int(0)),
                                Formula::Lt(idx_term.clone(), Term::Var(len_var)),
                            ]);
                            let txt = self.span_snippet(expr.span);
                            self.check_and_record(
                                env,
                                ObligationKind::Bounds,
                                format!("bounds_{}", arr_name),
                                expr.span,
                                if txt.is_empty() { format!("{}[{}]", arr_name, idx_term.format_human()) } else { txt },
                                goal,
                                format!(
                                    "prove `0 <= idx < {}.len` via `req`, bounded `for i in 0..{}.len`, `while` `inv`, or `if idx < {}.len` guard",
                                    arr_name, arr_name, arr_name
                                ),
                                None,
                            );
                        }
                    }
                }
                let arr_t = self.lower_term_pure(base, env, false, None, None)?;
                let it = idx_t?;
                let sel = Term::App("select".to_string(), vec![arr_t, it]);
                // Assert typed element range axiom `lo(T) <= select(arr, i) <= hi(T)` for integer slices!
                if let ExprKind::Ident(arr_name) = &base.kind {
                    if let Some(ew) = env.slice_elem_widths.get(arr_name).copied() {
                        if ew != IntWidth::MathInt {
                            let (lo, hi) = ew.bounds();
                            let mut range_parts = Vec::new();
                            if let Some(l_b) = lo {
                                range_parts.push(Formula::Ge(sel.clone(), Term::Const(l_b)));
                            }
                            if let Some(h_b) = hi {
                                range_parts.push(Formula::Le(sel.clone(), Term::Const(h_b)));
                            }
                            if !range_parts.is_empty() {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("elem_range_{}_{}", arr_name, self.next_ob),
                                    formula: Formula::and_all(range_parts),
                                });
                            }
                        }
                    }
                }
                Some(sel)
            }
            ExprKind::StructLit { name, fields, .. } => {
                let mut field_terms: HashMap<String, Term> = HashMap::new();
                let decl = self.idx.structs.get(name).copied();
                for (fname, fexpr) in fields {
                    let mut ft = self.verify_expr(fexpr, env, in_ghost);
                    if let Some(fld) = decl.and_then(|d| d.fields.iter().find(|f| f.name == *fname)) {
                        ft = Some(self.bound_term(&fld.ty, fexpr, ft, env));
                    }
                    if let Some(ft) = ft {
                        field_terms.insert(fname.clone(), ft);
                    }
                }
                // Verify struct `inv` invariants at every construction site!
                if !in_ghost && (self.wants_bounds || self.wants_arith) {
                    if let Some(sdecl) = self.idx.structs.get(name) {
                        for (ii, inv) in sdecl.invariants.iter().enumerate() {
                            if let Some(goal) = self.lower_formula_pure(&inv.expr, env, false, Some(&field_terms), None) {
                                let lbl = inv.label.clone().unwrap_or_else(|| format!("struct_{}_inv_{}", name, ii));
                                self.check_and_record(
                                    env,
                                    ObligationKind::StructInv,
                                    lbl,
                                    expr.span,
                                    format!("{} {{ ... }} satisfies inv {}", name, self.span_snippet(inv.expr.span)),
                                    goal,
                                    format!("ensure constructed `{}` fields satisfy `struct {}` invariant", name, name),
                                    None,
                                );
                            }
                        }
                    }
                }
                None
            }
            ExprKind::Call { callee, args } => {
                let callee_name = match &callee.kind {
                    ExprKind::Ident(n) => Some(n.clone()),
                    _ => None,
                };

                // 1. Built-in `proof_assert(cond)` cut rule!
                if callee_name.as_deref() == Some("proof_assert") && args.len() == 1 {
                    if let Some(goal) = self.lower_formula_pure(&args[0].expr, env, false, None, None) {
                        let txt = self.span_snippet(expr.span);
                        let ok = self.check_and_record(
                            env,
                            ObligationKind::ProofAssert,
                            "proof_assert".to_string(),
                            expr.span,
                            txt,
                            goal.clone(),
                            "strengthen preceding `inv`, `req`, or add an intermediate `proof_assert` / `@lemma`".to_string(),
                            None,
                        );
                        if ok {
                            env.assumptions.push(NamedAssumption {
                                label: format!("proof_assert_{}", self.next_ob),
                                formula: goal,
                            });
                        }
                    }
                    return None;
                }

                // 2. Evaluate argument expressions first
                let mut arg_terms: Vec<Option<Term>> = Vec::with_capacity(args.len());
                for a in args {
                    arg_terms.push(self.verify_expr(&a.expr, env, in_ghost));
                }

                if !callee_name.as_ref().is_some_and(|n| self.idx.fns.contains_key(n)) {
                    let w = self.writes(env, |w| w.args(None, args));
                    self.havoc(&w, env);
                }

                let Some(cname) = callee_name else {
                    return None;
                };

                // 3. Built-in shifts: the amount must be below the width (`OVF001`), else the call traps
                if let (Some((bits, right)), 2) = (self.shift_builtin(&cname), args.len()) {
                    let k = match args[1].expr.kind {
                        ExprKind::Int(k) => Some(k),
                        _ => None,
                    };
                    let w = IntWidth::from_type_name(&cname[4..]);
                    return Some(self.verify_shift(right, w, bits, arg_terms[0].clone(), arg_terms[1].clone(), k, expr.span, env, in_ghost));
                }

                // 4. Totality ban on panicking primitives inside `@total` / `@lemma`
                if self.wants_total && matches!(cname.as_str(), "panic" | "abort" | "unreachable" | "todo") {
                    self.totality_violations.push(TotalityViolation {
                        span: expr.span,
                        message: format!("`@total` function `{}` cannot invoke panicking `{}`", self.f.sig.name, cname),
                    });
                    return None;
                }

                // 5. Modular Interprocedural Callee Contract Verification (`REQ001`, `DEC001/002`, opaque `ens`)!
                if let Some(callee_fn) = self.idx.fns.get(&cname).copied() {
                    // Check `@total` calls only `@total` callees (or pure helpers without loops)
                    if self.wants_total && !fn_wants_total(callee_fn) && !fn_is_lemma(callee_fn) {
                        if self.idx.is_recursive(&cname) || block_has_while(&callee_fn.body) {
                            self.totality_violations.push(TotalityViolation {
                                span: expr.span,
                                message: format!(
                                    "`@total` function `{}` cannot call non-total `{}` (mark `{}` as `@total` with `decreases`)",
                                    self.f.sig.name, cname, cname
                                ),
                            });
                        }
                    }

                    // Build formal param -> actual arg substitution map
                    let mut subst: HashMap<String, Term> = HashMap::new();
                    let mut len_subst: HashMap<String, Term> = HashMap::new();
                    let mut pre_mut_subst: HashMap<String, Term> = HashMap::new();
                    for (p, (a, at)) in callee_fn.sig.params.iter().zip(args.iter().zip(arg_terms.iter())) {
                        let t = self.bound_term(&p.ty, &a.expr, at.clone(), env);
                        subst.insert(p.name.clone(), t);
                        let arg_ident = match &a.expr.kind {
                            ExprKind::Ident(n) => Some(n),
                            _ => None,
                        };
                        if slice_inner_type(&p.ty).is_some() {
                            let len = match arg_ident.and_then(|n| env.slice_len_var.get(n)) {
                                Some(lv) => Term::Var(lv.clone()),
                                None => self.opaque(Some(IntWidth::Usize), env),
                            };
                            len_subst.insert(p.name.clone(), len);
                        }
                        self.bind_fields(&p.ty, &p.name, arg_ident, &mut subst, env);
                    }
                    pre_mut_subst.extend(subst.iter().map(|(k, t)| (k.clone(), t.clone())));
                    let pre_len_subst = len_subst.clone();

                    // 5a. Prove every callee `req` precondition (`REQ001`)!
                    let mut all_reqs_ok = true;
                    let has_callee_reqs = callee_fn.sig.contracts.iter().any(|c| c.kind == ContractKind::Req);
                    for (ri, c) in callee_fn.sig.contracts.iter().enumerate() {
                        if c.kind == ContractKind::Req {
                            if let Some(req_f) = self.lower_formula_pure(&c.expr, env, false, Some(&subst), Some(&len_subst)) {
                                let lbl = c.label.clone().unwrap_or_else(|| format!("callee_{}_req_{}", cname, ri));
                                let ok = self.check_and_record(
                                    env,
                                    ObligationKind::CalleeReq,
                                    lbl,
                                    expr.span,
                                    format!("call `{}` satisfies `req {}`", cname, self.span_snippet(c.expr.span)),
                                    req_f,
                                    format!("prove `{}`'s precondition before calling it", cname),
                                    Some(cname.clone()),
                                );
                                all_reqs_ok &= ok;
                            }
                        }
                    }
                    let _ = (all_reqs_ok, has_callee_reqs);

                    // 5b. Recursive SCC termination check (`DEC001` & `DEC002`)!
                    if self.wants_total && self.idx.same_scc(&self.f.sig.name, &cname) {
                        let callee_dec = extract_fn_decreases(callee_fn);
                        if callee_dec.is_empty() || self.entry_measures.is_empty() {
                            self.totality_violations.push(TotalityViolation {
                                span: expr.span,
                                message: format!(
                                    "`@total` recursive call `{}` -> `{}` requires a `decreases` termination measure on both functions",
                                    self.f.sig.name, cname
                                ),
                            });
                        } else if callee_dec.len() != self.entry_measures.len() {
                            self.totality_violations.push(TotalityViolation {
                                span: expr.span,
                                message: format!(
                                    "mutually recursive SCC `{}` / `{}` must have identical `decreases` tuple arity",
                                    self.f.sig.name, cname
                                ),
                            });
                        } else {
                            let mut next_measures = Vec::new();
                            for de in &callee_dec {
                                if let Some(dt) = self.lower_term_pure(de, env, false, Some(&subst), Some(&len_subst)) {
                                    next_measures.push(dt);
                                }
                            }
                            if next_measures.len() == self.entry_measures.len() {
                                for (mi, nm) in next_measures.iter().enumerate() {
                                    self.check_and_record(
                                        env,
                                        ObligationKind::DecreasesNonNeg,
                                        format!("rec_dec_nonneg_{}", mi),
                                        expr.span,
                                        format!("decreases {} >= 0 at call `{}`", self.span_snippet(callee_dec[mi].span), cname),
                                        Formula::Ge(nm.clone(), Term::int(0)),
                                        "termination measure must stay `>= 0` on recursive calls".to_string(),
                                        None,
                                    );
                                }
                                let strict_lt = build_lex_lt(&next_measures, &self.entry_measures);
                                self.check_and_record(
                                    env,
                                    ObligationKind::DecreasesStrict,
                                    format!("rec_dec_strict_{}", cname),
                                    expr.span,
                                    format!("decreases strictly smaller at recursive call `{}`", cname),
                                    strict_lt,
                                    "prove `decreases` expression strictly decreases on every recursive call".to_string(),
                                    None,
                                );
                            }
                        }
                    }

                    // 5c. Havoc ONLY `mut`/`out` arguments (MVS `noalias` — zero frame clauses needed!)
                    let written = self.writes(env, |w| w.args(Some(cname.as_str()), args));
                    self.havoc(&written, env);
                    for (p, a) in callee_fn.sig.params.iter().zip(args.iter()) {
                        if matches!(p.mode, ParamMode::Mut | ParamMode::Out) {
                            let arg_ident = match &a.expr.kind {
                                ExprKind::Ident(n) => Some(n),
                                _ => None,
                            };
                            let post = match arg_ident.and_then(|n| env.cur_var.get(n)) {
                                Some(ssa) if !is_bool_type(&p.ty) => Term::Var(ssa.clone()),
                                _ => self.opaque(type_to_width(&p.ty), env),
                            };
                            subst.insert(p.name.clone(), post);
                            self.bind_fields(&p.ty, &p.name, arg_ident, &mut subst, env);
                            // Free MVS slice-length framing: `mut xs: []T` cannot resize!
                            if slice_inner_type(&p.ty).is_some() && !matches!(p.ty, TypeExpr::Slice(_)) {
                                let len = match arg_ident.and_then(|n| env.slice_len_var.get(n)) {
                                    Some(lv) => Term::Var(lv.clone()),
                                    None => self.opaque(Some(IntWidth::Usize), env),
                                };
                                len_subst.insert(p.name.clone(), len);
                            }
                        }
                    }

                    // 5d. Fresh SSA return variable + pure EUF binding + opaque `ens` assumptions!
                    let ret_w = type_to_width(&callee_fn.sig.ret);
                    let ret_var = if callee_fn.sig.ret != TypeExpr::Void {
                        let rv = format!("ret_{}_{}", cname, self.next_ob);
                        self.next_ob += 1;
                        if let Some(w) = ret_w {
                            env.var_widths.insert(rv.clone(), w);
                        }
                        subst.insert("result".to_string(), Term::Var(rv.clone()));
                        // Pure callee EUF congruence (`f(x) == f(x)`)
                        let is_pure = callee_fn.sig.params.iter().all(|p| !matches!(p.mode, ParamMode::Cap | ParamMode::Mut | ParamMode::Out));
                        if is_pure {
                            let concrete_args: Vec<Term> = arg_terms.iter().filter_map(|x| x.clone()).collect();
                            if concrete_args.len() == callee_fn.sig.params.len() {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("euf_{}", rv),
                                    formula: Formula::Eq(
                                        Term::Var(rv.clone()),
                                        Term::App(format!("fn_{}", cname), concrete_args),
                                    ),
                                });
                            }
                        }
                        Some(Term::Var(rv))
                    } else {
                        None
                    };

                    // Assume callee's `ens` opaquely (never inspecting callee's body!)
                    for (ei, c) in callee_fn.sig.contracts.iter().enumerate() {
                        if c.kind == ContractKind::Ens {
                            if let Some(ens_f) = self.lower_formula_with_old(
                                &c.expr,
                                env,
                                (&subst, &len_subst),
                                (&pre_mut_subst, &pre_len_subst),
                            ) {
                                let lbl = c.label.clone().unwrap_or_else(|| format!("callee_{}_ens_{}", cname, ei));
                                env.assumptions.push(NamedAssumption {
                                    label: lbl,
                                    formula: ens_f,
                                });
                            }
                        }
                    }

                    return ret_var;
                }

                // Pure built-in math helper (min/max/clamp) built directly from already-verified `arg_terms`
                // so nested float->int `fcast_N` or call results preserve their exact typed SSA variables!
                if (cname == "min_i64" || cname == "min_u32") && arg_terms.len() == 2 {
                    if let (Some(a), Some(b)) = (arg_terms[0].clone(), arg_terms[1].clone()) {
                        return Some(Term::Ite(
                            Box::new(Formula::Le(a.clone(), b.clone())),
                            Box::new(a),
                            Box::new(b),
                        ));
                    }
                }
                if (cname == "max_i64" || cname == "max_u32") && arg_terms.len() == 2 {
                    if let (Some(a), Some(b)) = (arg_terms[0].clone(), arg_terms[1].clone()) {
                        return Some(Term::Ite(
                            Box::new(Formula::Ge(a.clone(), b.clone())),
                            Box::new(a),
                            Box::new(b),
                        ));
                    }
                }
                if cname == "clamp_i64" && arg_terms.len() == 3 {
                    if let (Some(x), Some(lo), Some(hi)) = (arg_terms[0].clone(), arg_terms[1].clone(), arg_terms[2].clone()) {
                        let inner = Term::Ite(
                            Box::new(Formula::Gt(x.clone(), hi.clone())),
                            Box::new(hi),
                            Box::new(x.clone()),
                        );
                        return Some(Term::Ite(
                            Box::new(Formula::Lt(x, lo.clone())),
                            Box::new(lo),
                            Box::new(inner),
                        ));
                    }
                }
                if self.is_float_expr(expr, env) {
                    return None;
                }
                self.lower_term_pure(expr, env, false, None, None)
            }
            ExprKind::MethodCall { receiver, method, args } => {
                let recv_t = self.verify_expr(receiver, env, in_ghost);
                let mut arg_t = None;
                for a in args {
                    arg_t = self.verify_expr(&a.expr, env, in_ghost);
                }
                if method == "len" && args.is_empty() {
                    return self.lower_term_pure(expr, env, false, None, None);
                }
                let old_len = place_root(receiver).and_then(|r| env.slice_len_var.get(r).cloned());
                let written = self.writes(env, |w| w.method(receiver, method, args));
                self.havoc(&written, env);
                if let (ExprKind::Ident(v), Some(old)) = (&receiver.kind, old_len) {
                    let old = Term::Var(old);
                    let new = match method.as_str() {
                        "push" => Some(Term::add(old, Term::int(1))),
                        "clear" => Some(Term::int(0)),
                        _ => None,
                    };
                    if let (Some(n), Some(lv)) = (new, env.slice_len_var.get(v)) {
                        env.assumptions.push(NamedAssumption {
                            label: format!("{}_{}", method, lv),
                            formula: Formula::Eq(Term::Var(lv.clone()), n),
                        });
                    }
                }
                let w = self.infer_width(expr, env);
                self.int_method(method, recv_t, arg_t, w, env)
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let _ = self.verify_expr(cond, env, in_ghost);
                let cond_f = self.lower_formula_pure(cond, env, false, None, None);
                let mut t_env = env.clone();
                if let Some(cf) = &cond_f {
                    t_env.assumptions.push(NamedAssumption {
                        label: format!("if_then_{}", self.next_ob),
                        formula: cf.clone(),
                    });
                }
                let t_val = self.verify_block_tail(then_blk, &mut t_env, in_ghost);

                let mut e_env = env.clone();
                if let Some(cf) = &cond_f {
                    e_env.assumptions.push(NamedAssumption {
                        label: format!("if_else_{}", self.next_ob),
                        formula: Formula::not(cf.clone()),
                    });
                }
                let e_val = self.verify_block_tail(else_blk, &mut e_env, in_ghost);
                let written = self.writes(env, |w| {
                    walk_block(w, then_blk);
                    walk_block(w, else_blk);
                });
                self.havoc(&written, env);
                for (k, w) in t_env.var_widths.iter().chain(&e_env.var_widths) {
                    env.var_widths.entry(k.clone()).or_insert(*w);
                }

                if let (Some(cf), Some(tv), Some(ev)) = (cond_f, t_val, e_val) {
                    Some(Term::Ite(Box::new(cf), Box::new(tv), Box::new(ev)))
                } else {
                    None
                }
            }
            ExprKind::Block(b) => self.verify_block_tail(b, env, in_ghost),
            ExprKind::ArrayLit(es) => {
                for x in es {
                    let _ = self.verify_expr(x, env, in_ghost);
                }
                None
            }
            // Not modelled, but what it writes is no longer known.
            _ => {
                let written = self.writes(env, |w| walk_expr(w, expr));
                self.havoc(&written, env);
                None
            }
        }
    }

    /// Binds the fields of a struct parameter `p` to those of the argument, or to unknown values.
    fn bind_fields(&mut self, ty: &TypeExpr, p: &str, arg: Option<&String>, subst: &mut HashMap<String, Term>, env: &mut SsaEnv) {
        let TypeExpr::Named(sname, _) = ty else { return };
        let Some(decl) = self.idx.structs.get(sname).copied() else { return };
        for f in &decl.fields {
            let known = arg.and_then(|a| env.cur_var.get(&format!("{}_{}", a, f.name))).cloned();
            let t = known.map_or_else(|| self.opaque(type_to_width(&f.ty), env), Term::Var);
            subst.insert(format!("{}_{}", p, f.name), t);
        }
    }

    /// Lowers a callee `ens` clause where `old(x)` reads `pre` and `x`/`result` read `post`.
    fn lower_formula_with_old(
        &self,
        expr: &Expr,
        env: &SsaEnv,
        post: Binding<'_>,
        pre: Binding<'_>,
    ) -> Option<Formula> {
        match &expr.kind {
            ExprKind::Bool(true) => Some(Formula::True),
            ExprKind::Bool(false) => Some(Formula::False),
            ExprKind::Unary(UnOp::Not, x) => {
                Some(Formula::not(self.lower_formula_with_old(x, env, post, pre)?))
            }
            ExprKind::Binary(BinOp::And, l, r) => Some(Formula::and_all(vec![
                self.lower_formula_with_old(l, env, post, pre)?,
                self.lower_formula_with_old(r, env, post, pre)?,
            ])),
            ExprKind::Binary(BinOp::Or, l, r) => Some(Formula::or_all(vec![
                self.lower_formula_with_old(l, env, post, pre)?,
                self.lower_formula_with_old(r, env, post, pre)?,
            ])),
            ExprKind::Binary(op, l, r) => {
                let lt = self.lower_term_with_old(l, env, post, pre)?;
                let rt = self.lower_term_with_old(r, env, post, pre)?;
                match op {
                    BinOp::Eq => Some(Formula::Eq(lt, rt)),
                    BinOp::Ne => Some(Formula::Ne(lt, rt)),
                    BinOp::Le => Some(Formula::Le(lt, rt)),
                    BinOp::Lt => Some(Formula::Lt(lt, rt)),
                    BinOp::Ge => Some(Formula::Ge(lt, rt)),
                    BinOp::Gt => Some(Formula::Gt(lt, rt)),
                    _ => None,
                }
            }
            _ => self.lower_formula_pure(expr, env, false, Some(post.0), Some(post.1)),
        }
    }

    fn lower_term_with_old(
        &self,
        expr: &Expr,
        env: &SsaEnv,
        post: Binding<'_>,
        pre: Binding<'_>,
    ) -> Option<Term> {
        if let ExprKind::Call { callee, args } = &expr.kind {
            if let ExprKind::Ident(n) = &callee.kind {
                if n == "old" && args.len() == 1 {
                    return self.lower_term_pure(&args[0].expr, env, false, Some(pre.0), Some(pre.1));
                }
            }
        }
        match &expr.kind {
            ExprKind::Binary(op, l, r) => {
                let lt = self.lower_term_with_old(l, env, post, pre)?;
                let rt = self.lower_term_with_old(r, env, post, pre)?;
                match op {
                    BinOp::Add => Some(Term::add(lt, rt)),
                    BinOp::Sub => Some(Term::sub(lt, rt)),
                    BinOp::Mul => Some(Term::mul(lt, rt)),
                    BinOp::Div => Some(Term::div(lt, rt)),
                    BinOp::Mod => Some(Term::rem(lt, rt)),
                    _ => None,
                }
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                Some(Term::Neg(Box::new(self.lower_term_with_old(x, env, post, pre)?)))
            }
            _ => self.lower_term_pure(expr, env, false, Some(post.0), Some(post.1)),
        }
    }

    fn verify_postconditions(&mut self, env: &SsaEnv, ret_term: Option<Term>, span: Span) {
        let mut ens_env = env.clone();
        if let Some(rt) = ret_term {
            let rv = format!("result_{}", self.next_ob);
            if let Some(w) = type_to_width(&self.f.sig.ret) {
                ens_env.var_widths.insert(rv.clone(), w);
            }
            ens_env.cur_var.insert("result".to_string(), rv.clone());
            ens_env.assumptions.push(NamedAssumption {
                label: "ret_bind".to_string(),
                formula: Formula::Eq(Term::Var(rv), rt),
            });
        }
        for (ei, c) in self.f.sig.contracts.iter().enumerate() {
            if c.kind == ContractKind::Ens {
                if let Some(goal) = self.lower_formula_pure(&c.expr, &ens_env, false, None, None) {
                    let lbl = c.label.clone().unwrap_or_else(|| format!("ens_{}", ei));
                    self.check_and_record(
                        &ens_env,
                        ObligationKind::Postcondition,
                        lbl,
                        span,
                        format!("ens {}", self.span_snippet(c.expr.span)),
                        goal,
                        "ensure return value and `mut` parameters satisfy all `ens` postconditions on every return path".to_string(),
                        None,
                    );
                }
            }
        }
    }

    /// Returns `(tail_term, always_terminated)`.
    fn verify_block(&mut self, blk: &Block, env: &mut SsaEnv, in_ghost: bool, is_fn_body: bool) -> (Option<Term>, bool) {
        let mut terminated = false;
        for st in &blk.stmts {
            if terminated {
                break;
            }
            match st {
                Stmt::Let { is_ghost, name, ty, value, .. } => {
                    let eff_ghost = in_ghost || *is_ghost;
                    let rhs_t = self.verify_expr(value, env, eff_ghost);
                    let is_bool_let = ty.as_ref().is_some_and(is_bool_type)
                        || (rhs_t.is_none() && self.is_bool_expr(value, env));
                    let rhs_f = if is_bool_let {
                        self.lower_formula_pure(value, env, false, None, None)
                    } else {
                        None
                    };
                    let w = ty.as_ref().and_then(type_to_width).or_else(|| self.infer_width(value, env));
                    let is_float_let = self.is_float_expr(value, env);
                    // A new binding has nothing in common with an earlier one of the same name.
                    env.src_widths.remove(name);
                    env.src_struct_types.remove(name);
                    env.slice_len_var.remove(name);
                    env.slice_elem_widths.remove(name);
                    for set in [&mut env.float_vars, &mut env.float_slices, &mut env.bool_vars] {
                        set.remove(name);
                    }
                    let ssa_name = self.fresh_ssa(name, w, env);
                    if is_bool_let {
                        env.bool_vars.insert(name.clone());
                        if let Some(bf) = rhs_f {
                            if formula_node_count(&bf) <= 64 {
                                env.bool_defs.insert(ssa_name.clone(), bf);
                            } else {
                                let bv = Formula::BoolVar(ssa_name.clone());
                                env.assumptions.push(NamedAssumption {
                                    label: format!("let_bool_{}", ssa_name),
                                    formula: Formula::or_all(vec![
                                        Formula::and_all(vec![bv.clone(), bf.clone()]),
                                        Formula::and_all(vec![Formula::not(bv), Formula::not(bf)]),
                                    ]),
                                });
                            }
                        }
                    } else if let Some(t) = rhs_t {
                        env.assumptions.push(NamedAssumption {
                            label: format!("let_{}", ssa_name),
                            formula: Formula::Eq(Term::Var(ssa_name.clone()), t),
                        });
                    }
                    if is_float_let {
                        env.float_vars.insert(name.clone());
                    }
                    // Track slice / Arr lengths for local array literals or typed locals
                    if let Some(t) = ty {
                        if is_float_type(t) {
                            env.float_vars.insert(name.clone());
                        }
                        if matches!(t, TypeExpr::Slice(_)) || matches!(t, TypeExpr::Named(n, _) if n == "Vec" || n == "Arr") {
                            let lv = self.fresh_len(name, env);
                            if let Some(inner_ty) = slice_inner_type(t) {
                                if let Some(ew) = type_to_width(inner_ty) {
                                    env.slice_elem_widths.insert(name.clone(), ew);
                                }
                                if is_float_type(inner_ty) {
                                    env.float_slices.insert(name.clone());
                                }
                            }
                            if let TypeExpr::Named(n, args) = t {
                                if n == "Arr" {
                                    if let Some(TypeExpr::Named(sz_s, _)) = args.get(1) {
                                        if let Ok(k) = sz_s.parse::<i64>() {
                                            env.assumptions.push(NamedAssumption {
                                                label: format!("arr_len_{}", name),
                                                formula: Formula::Eq(Term::Var(lv), Term::int(k)),
                                            });
                                        }
                                    }
                                }
                            }
                        } else if let TypeExpr::Named(sn, _) = t {
                            if self.idx.structs.contains_key(sn) {
                                env.src_struct_types.insert(name.clone(), sn.clone());
                            }
                        }
                    }
                    if let ExprKind::ArrayLit(elems) = &value.kind {
                        let lv = self.fresh_len(name, env);
                        env.assumptions.push(NamedAssumption {
                            label: format!("arrlit_len_{}", name),
                            formula: Formula::Eq(Term::Var(lv), Term::int(elems.len() as i64)),
                        });
                    }
                    if let ExprKind::StructLit { name: sname, fields, .. } = &value.kind {
                        env.src_struct_types.insert(name.clone(), sname.clone());
                        for (fname, fexpr) in fields {
                            let fk = format!("{}_{}", name, fname);
                            let fw = self.infer_width(fexpr, env);
                            let fssa = self.fresh_ssa(&fk, fw, env);
                            if let Some(ft) = self.lower_term_pure(fexpr, env, false, None, None) {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("field_{}", fssa),
                                    formula: Formula::Eq(Term::Var(fssa), ft),
                                });
                            }
                        }
                    }
                }
                Stmt::GhostBlock { body, .. } => {
                    let mut g_env = env.clone();
                    let _ = self.verify_block(body, &mut g_env, true, false);
                    // Propagate proved ghost assertions/bindings back as assumptions!
                    for a in g_env.assumptions.into_iter().skip(env.assumptions.len()) {
                        env.assumptions.push(a);
                    }
                }
                Stmt::Assign { target, op, value, span } => {
                    // These are checked as `a = a op b`.
                    let spelled_out = match op.bin() {
                        Some(b) if !matches!(b, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) => Some(Expr {
                            kind: ExprKind::Binary(b, Box::new(target.clone()), Box::new(value.clone())),
                            span: *span,
                        }),
                        _ => None,
                    };
                    let (op, value) = match &spelled_out {
                        Some(e) => (&AssignOp::Set, e),
                        None => (op, value),
                    };
                    let rhs_t = self.verify_expr(value, env, in_ghost);
                    // Verify target index bounds if target is `arr[i] = val`
                    if matches!(target.kind, ExprKind::Index(_, _)) {
                        let old = self.verify_expr(target, env, in_ghost);
                        // McCarthy array store update (len preserved!)
                        if let ExprKind::Index(base, _) = &target.kind {
                            if let ExprKind::Ident(arr) = &base.kind {
                                let new_arr = self.fresh_ssa(arr, None, env);
                                // An index without a term may be any index: then nothing is known about the
                                // new contents. The term comes from the one evaluation of the target above.
                                if let Some(Term::App(_, mut place)) = old.clone() {
                                    let val = match (op, old, rhs_t) {
                                        (AssignOp::Set, _, Some(r)) => r,
                                        (AssignOp::Add, Some(l), Some(r)) => Term::add(l, r),
                                        (AssignOp::Sub, Some(l), Some(r)) => Term::sub(l, r),
                                        (AssignOp::Mul, Some(l), Some(r)) => Term::mul(l, r),
                                        _ => {
                                            let ew = env.slice_elem_widths.get(arr).copied();
                                            self.opaque(ew, env)
                                        }
                                    };
                                    place.push(val);
                                    env.assumptions.push(NamedAssumption {
                                        label: format!("store_{}", new_arr),
                                        formula: Formula::Eq(Term::Var(new_arr), Term::App("store".to_string(), place)),
                                    });
                                }
                            } else {
                                let written = self.writes(env, |w| w.root(target));
                                self.havoc(&written, env);
                            }
                        }
                        continue;
                    }
                    if let ExprKind::Field(base, field) = &target.kind {
                        if let ExprKind::Ident(b) = &base.kind {
                            let fk = format!("{}_{}", b, field);
                            let w = env.src_widths.get(&fk).copied();
                            let new_ssa = self.fresh_ssa(&fk, w, env);
                            if let (AssignOp::Set, Some(r)) = (op, rhs_t) {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("assign_{}", new_ssa),
                                    formula: Formula::Eq(Term::Var(new_ssa), r),
                                });
                            }
                        } else {
                            let written = self.writes(env, |w| w.root(target));
                            self.havoc(&written, env);
                        }
                        continue;
                    }

                    if let ExprKind::Ident(vname) = &target.kind {
                        if env.slice_len_var.contains_key(vname) {
                            let same = match &value.kind {
                                ExprKind::Ident(n) => env.slice_len_var.get(n).cloned(),
                                _ => None,
                            };
                            match same {
                                Some(lv) => drop(env.slice_len_var.insert(vname.clone(), lv)),
                                None => drop(self.fresh_len(vname, env)),
                            }
                        }
                        for fv in self.field_vars(vname, env) {
                            let w = env.src_widths.get(&fv).copied();
                            let _ = self.fresh_ssa(&fv, w, env);
                        }
                        if *op == AssignOp::Set && env.bool_vars.contains(vname) {
                            let rhs_f = self.lower_formula_pure(value, env, false, None, None);
                            let new_ssa = self.fresh_ssa(vname, None, env);
                            if let Some(bf) = rhs_f {
                                if formula_node_count(&bf) <= 64 {
                                    env.bool_defs.insert(new_ssa, bf);
                                }
                            }
                            continue;
                        }
                        let prev_t = self.lower_term_pure(target, env, false, None, None);
                        let w = env.src_widths.get(vname).copied();
                        let computed = match (op, prev_t, rhs_t) {
                            (AssignOp::Set, _, Some(r)) => Some(r),
                            (AssignOp::Add, Some(l), Some(r)) => Some(Term::add(l, r)),
                            (AssignOp::Sub, Some(l), Some(r)) => Some(Term::sub(l, r)),
                            (AssignOp::Mul, Some(l), Some(r)) => Some(Term::mul(l, r)),
                            (AssignOp::Div, Some(l), Some(r)) => {
                                if !in_ghost && self.wants_arith && !env.float_vars.contains(vname) {
                                    self.check_and_record(
                                        env,
                                        ObligationKind::DivZero,
                                        "div_assign_nonzero".to_string(),
                                        *span,
                                        self.span_snippet(*span),
                                        Formula::Ne(r.clone(), Term::int(0)),
                                        "prove divisor `!= 0` before `/=`".to_string(),
                                        None,
                                    );
                                }
                                Some(Term::div(l, r))
                            }
                            _ => None,
                        };
                        // Check overflow on compound assignment `+=`, `-=`, `*=`!
                        if !in_ghost && self.wants_arith && matches!(op, AssignOp::Add | AssignOp::Sub | AssignOp::Mul) {
                            if let (Some(res_t), Some(wid)) = (&computed, w) {
                                if wid != IntWidth::MathInt {
                                    let (lo, hi) = wid.bounds();
                                    let mut checks = Vec::new();
                                    if let Some(l_b) = lo { checks.push(Formula::Ge(res_t.clone(), Term::Const(l_b))); }
                                    if let Some(h_b) = hi { checks.push(Formula::Le(res_t.clone(), Term::Const(h_b))); }
                                    if !checks.is_empty() {
                                        self.check_and_record(
                                            env,
                                            ObligationKind::Overflow,
                                            format!("assign_{}", op.as_str()),
                                            *span,
                                            self.span_snippet(*span),
                                            Formula::and_all(checks),
                                            format!("compound assignment `{}` can overflow `{:?}`", self.span_snippet(*span), wid),
                                            None,
                                        );
                                    }
                                }
                            }
                        }
                        let new_ssa = self.fresh_ssa(vname, w, env);
                        if let Some(ct) = computed {
                            env.assumptions.push(NamedAssumption {
                                label: format!("assign_{}", new_ssa),
                                formula: Formula::Eq(Term::Var(new_ssa), ct),
                            });
                        }
                    }
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    let _ = self.verify_expr(cond, env, in_ghost);
                    let cond_f = self.lower_formula_pure(cond, env, false, None, None);

                    let mut then_env = env.clone();
                    if let Some(cf) = &cond_f {
                        then_env.assumptions.push(NamedAssumption {
                            label: format!("guard_then_{}", self.next_ob),
                            formula: cf.clone(),
                        });
                    }
                    let (_, then_term) = self.verify_block(then_blk, &mut then_env, in_ghost, false);

                    if let Some(eb) = else_blk {
                        let mut else_env = env.clone();
                        if let Some(cf) = &cond_f {
                            else_env.assumptions.push(NamedAssumption {
                                label: format!("guard_else_{}", self.next_ob),
                                formula: Formula::not(cf.clone()),
                            });
                        }
                        let (_, else_term) = self.verify_block(eb, &mut else_env, in_ghost, false);

                        // Merge break_envs from both branches back into loop_stack!
                        merge_loop_breaks(&mut env.loop_stack, &then_env.loop_stack, &else_env.loop_stack);

                        if then_term && else_term {
                            terminated = true;
                        } else if then_term {
                            *env = else_env;
                        } else if else_term {
                            *env = then_env;
                        } else {
                            // Passive SSA merge (linear size, zero 2^k blowup!):
                            // For every variable mutated in either branch, introduce `v_merge`
                            // with `ite(cond, v_then, v_else)`!
                            let written = self.writes(env, |w| {
                                walk_block(w, then_blk);
                                walk_block(w, eb);
                            });
                            // Propagate any SSA versions/widths needed by then/else
                            for (k, w) in &then_env.var_widths { env.var_widths.entry(k.clone()).or_insert(*w); }
                            for (k, w) in &else_env.var_widths { env.var_widths.entry(k.clone()).or_insert(*w); }
                            let base_len = env.assumptions.len();
                            if let Some(cf) = &cond_f {
                                // Single-decision Passive SSA merge: bundle ALL branch assumptions +
                                // ALL mutated-var phi equations under ONE `Or([then_arm, else_arm])`
                                // instead of N+M separate DPLL disjunctions (exponential speedup!).
                                let mut then_conj: Vec<Formula> = vec![cf.clone()];
                                for a in then_env.assumptions.iter().skip(base_len) {
                                    if !a.label.starts_with("guard_then_") && !a.label.starts_with("guard_else_") {
                                        then_conj.push(a.formula.clone());
                                    }
                                }
                                let mut else_conj: Vec<Formula> = vec![Formula::not(cf.clone())];
                                for a in else_env.assumptions.iter().skip(base_len) {
                                    if !a.label.starts_with("guard_then_") && !a.label.starts_with("guard_else_") {
                                        else_conj.push(a.formula.clone());
                                    }
                                }
                                self.merge_lens(&written.1, &then_env, &else_env, env, &mut then_conj, &mut else_conj);
                                for mv in written.0 {
                                    let tv = then_env.cur_var.get(&mv).cloned();
                                    let ev = else_env.cur_var.get(&mv).cloned();
                                    if tv != ev {
                                        if env.bool_vars.contains(&mv) {
                                            let tf = then_env.resolve_bool_var(&mv);
                                            let ef = else_env.resolve_bool_var(&mv);
                                            let m_ssa = self.fresh_ssa(&mv, None, env);
                                            let merged = simplify_bool_ite(cf.clone(), tf, ef);
                                            if formula_node_count(&merged) <= 64 {
                                                env.bool_defs.insert(m_ssa, merged);
                                            }
                                        } else {
                                            let w = env.src_widths.get(&mv).copied();
                                            let m_ssa = self.fresh_ssa(&mv, w, env);
                                            if let Some(tname) = tv {
                                                then_conj.push(Formula::Eq(Term::Var(m_ssa.clone()), Term::Var(tname)));
                                            }
                                            if let Some(ename) = ev {
                                                else_conj.push(Formula::Eq(Term::Var(m_ssa), Term::Var(ename)));
                                            }
                                        }
                                    }
                                }
                                env.assumptions.push(NamedAssumption {
                                    label: format!("if_merge_{}", self.next_ob),
                                    formula: Formula::or_all(vec![
                                        Formula::and_all(then_conj),
                                        Formula::and_all(else_conj),
                                    ]),
                                });
                            } else {
                                self.havoc(&written, env);
                            }
                        }
                    } else {
                        // Single-branch `if`: propagate loop breaks + early-return narrowing!
                        merge_loop_breaks_one(&mut env.loop_stack, &then_env.loop_stack);
                        if then_term {
                            // Early-return guard narrowing: `!cond` holds for the rest of the block!
                            if let Some(cf) = cond_f {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("early_ret_guard_{}", self.next_ob),
                                    formula: Formula::not(cf),
                                });
                            }
                        } else {
                            let written = self.writes(env, |w| walk_block(w, then_blk));
                            for (k, w) in &then_env.var_widths { env.var_widths.entry(k.clone()).or_insert(*w); }
                            let base_len = env.assumptions.len();
                            if let Some(cf) = &cond_f {
                                let mut then_conj: Vec<Formula> = vec![cf.clone()];
                                for a in then_env.assumptions.iter().skip(base_len) {
                                    if !a.label.starts_with("guard_then_") && !a.label.starts_with("guard_else_") {
                                        then_conj.push(a.formula.clone());
                                    }
                                }
                                let mut else_conj: Vec<Formula> = vec![Formula::not(cf.clone())];
                                let mut any_changed = then_conj.len() > 1 || !written.1.is_empty();
                                let before = env.clone();
                                self.merge_lens(&written.1, &then_env, &before, env, &mut then_conj, &mut else_conj);
                                for mv in written.0 {
                                    let tv = then_env.cur_var.get(&mv).cloned();
                                    let ev = env.cur_var.get(&mv).cloned();
                                    if tv != ev {
                                        if env.bool_vars.contains(&mv) {
                                            let tf = then_env.resolve_bool_var(&mv);
                                            let ef = env.resolve_bool_var(&mv);
                                            let m_ssa = self.fresh_ssa(&mv, None, env);
                                            let merged = simplify_bool_ite(cf.clone(), tf, ef);
                                            if formula_node_count(&merged) <= 64 {
                                                env.bool_defs.insert(m_ssa, merged);
                                            }
                                        } else {
                                            any_changed = true;
                                            let w = env.src_widths.get(&mv).copied();
                                            let m_ssa = self.fresh_ssa(&mv, w, env);
                                            if let Some(tname) = tv {
                                                then_conj.push(Formula::Eq(Term::Var(m_ssa.clone()), Term::Var(tname)));
                                            }
                                            if let Some(ename) = ev {
                                                else_conj.push(Formula::Eq(Term::Var(m_ssa), Term::Var(ename)));
                                            }
                                        }
                                    }
                                }
                                if any_changed {
                                    env.assumptions.push(NamedAssumption {
                                        label: format!("if1_merge_{}", self.next_ob),
                                        formula: Formula::or_all(vec![
                                            Formula::and_all(then_conj),
                                            Formula::and_all(else_conj),
                                        ]),
                                    });
                                }
                            } else {
                                self.havoc(&written, env);
                            }
                        }
                    }
                }
                Stmt::While { cond, invariants, decreases, body, span } => {
                    // 0. `@total` requires explicit `decreases` termination measure on every `while` loop!
                    if self.wants_total && decreases.is_empty() {
                        self.totality_violations.push(TotalityViolation {
                            span: *span,
                            message: format!(
                                "`@total` function `{}` has `while` loop without `decreases` termination measure (add `inv ... decreases <expr>` or use `for i in 0..n`)",
                                self.f.sig.name
                            ),
                        });
                    }

                    // 1. Entry check for every `inv` (`INV001`) BEFORE havocing!
                    for (ii, inv) in invariants.iter().enumerate() {
                        if let Some(inv_f) = self.lower_formula_pure(&inv.expr, env, false, None, None) {
                            let lbl = inv.label.clone().unwrap_or_else(|| format!("while_inv_entry_{}", ii));
                            self.check_and_record(
                                env,
                                ObligationKind::LoopInvEntry,
                                lbl,
                                inv.span,
                                format!("inv {} (on loop entry)", self.span_snippet(inv.expr.span)),
                                inv_f,
                                "loop invariant does not hold before entering `while`; initialize loop variables or weaken `inv`".to_string(),
                                None,
                            );
                        }
                    }

                    // 2. Loop Head: havoc ONLY syntactically mutated vars (re-assuming type widths!)
                    let written = self.writes(env, |w| {
                        walk_expr(w, cond);
                        walk_block(w, body);
                    });
                    let mut head_env = env.clone();
                    self.havoc(&written, &mut head_env);
                    // Assume all `inv` clauses at loop head!
                    for (ii, inv) in invariants.iter().enumerate() {
                        if let Some(inv_f) = self.lower_formula_pure(&inv.expr, &head_env, false, None, None) {
                            let lbl = inv.label.clone().unwrap_or_else(|| format!("while_inv_{}", ii));
                            head_env.assumptions.push(NamedAssumption { label: lbl, formula: inv_f });
                        }
                    }
                    // Verify loop condition expression at loop head
                    let _ = self.verify_expr(cond, &mut head_env, in_ghost);
                    let cond_f = self.lower_formula_pure(cond, &head_env, false, None, None);

                    // 3. Body / Preservation path: assume `cond` & check `decreases >= 0` (`DEC001`)!
                    let mut body_env = head_env.clone();
                    if let Some(cf) = &cond_f {
                        body_env.assumptions.push(NamedAssumption {
                            label: format!("while_cond_{}", self.next_ob),
                            formula: cf.clone(),
                        });
                    }
                    let mut entry_measures = Vec::new();
                    for (di, de) in decreases.iter().enumerate() {
                        if let Some(dt) = self.lower_term_pure(de, &body_env, false, None, None) {
                            self.check_and_record(
                                &body_env,
                                ObligationKind::DecreasesNonNeg,
                                format!("while_dec_nonneg_{}", di),
                                de.span,
                                format!("decreases {} >= 0", self.span_snippet(de.span)),
                                Formula::Ge(dt.clone(), Term::int(0)),
                                "loop `decreases` expression must be `>= 0` while loop condition holds".to_string(),
                                None,
                            );
                            entry_measures.push(dt);
                        }
                    }

                    body_env.loop_stack.push(LoopFrame {
                        invariants: invariants.clone(),
                        decreases: decreases.clone(),
                        entry_measures: entry_measures.clone(),
                        break_envs: Vec::new(),
                    });

                    let (_, body_term) = self.verify_block(body, &mut body_env, in_ghost, false);
                    let frame = body_env.loop_stack.pop().unwrap();

                    // 4. Latch check (if body didn't unconditionally `ret`/`break`/`cont`):
                    //    prove `inv` preservation (`INV002`) & strict `decreases` (`DEC002`)!
                    if !body_term {
                        self.verify_loop_latch(&body_env, invariants, decreases, &entry_measures, *span);
                    }

                    // 5. Post-loop exit environment:
                    //    Normal exit has `head_env` + `!cond` (NOT `body_env`!).
                    //    If any `break` occurred, conservatively havoc mutated vars keeping `inv` only
                    //    (WITHOUT assuming `!cond` since `break` can exit while `cond` is true!).
                    let mut exit_env = head_env;
                    if frame.break_envs.is_empty() {
                        if let Some(cf) = cond_f {
                            exit_env.assumptions.push(NamedAssumption {
                                label: format!("while_exit_{}", self.next_ob),
                                formula: Formula::not(cf),
                            });
                        }
                    } else {
                        // Sound merge with `break`: keep `inv`, re-havoc mutated vars (dropping `!cond`)
                        self.havoc(&written, &mut exit_env);
                        for (ii, inv) in invariants.iter().enumerate() {
                            if let Some(inv_f) = self.lower_formula_pure(&inv.expr, &exit_env, false, None, None) {
                                exit_env.assumptions.push(NamedAssumption {
                                    label: format!("while_break_inv_{}", ii),
                                    formula: inv_f,
                                });
                            }
                        }
                    }
                    *env = exit_env;
                }
                Stmt::ForRange { var, start, end, inclusive, invariants, body, span } => {
                    let st_t = self.verify_expr(start, env, in_ghost);
                    let en_t = self.verify_expr(end, env, in_ghost);

                    // 1. Entry check for optional `for ... inv` clauses
                    let mut entry_for_env = env.clone();
                    let w_var = self.infer_width(start, env).or_else(|| self.infer_width(end, env)).unwrap_or(IntWidth::Usize);
                    let i_entry = self.fresh_ssa(var, Some(w_var), &mut entry_for_env);
                    if let Some(st) = &st_t {
                        entry_for_env.assumptions.push(NamedAssumption {
                            label: format!("for_entry_{}", var),
                            formula: Formula::Eq(Term::Var(i_entry), st.clone()),
                        });
                    }
                    for (ii, inv) in invariants.iter().enumerate() {
                        if let Some(inv_f) = self.lower_formula_pure(&inv.expr, &entry_for_env, false, None, None) {
                            let lbl = inv.label.clone().unwrap_or_else(|| format!("for_inv_entry_{}", ii));
                            self.check_and_record(
                                &entry_for_env,
                                ObligationKind::LoopInvEntry,
                                lbl,
                                inv.span,
                                format!("for inv {} (entry)", self.span_snippet(inv.expr.span)),
                                inv_f,
                                "for-loop invariant does not hold at `start`".to_string(),
                                None,
                            );
                        }
                    }

                    // 2. Havoc mutated vars + inject automatic free range bounds `start <= var < end` (or `<= end`)!
                    let written = self.writes(env, |w| walk_block(w, body));
                    let mut loop_env = env.clone();
                    self.havoc(&written, &mut loop_env);
                    let i_ssa = self.fresh_ssa(var, Some(w_var), &mut loop_env);
                    if let Some(st) = &st_t {
                        loop_env.assumptions.push(NamedAssumption {
                            label: format!("for_lo_{}", var),
                            formula: Formula::Ge(Term::Var(i_ssa.clone()), st.clone()),
                        });
                    }
                    if let Some(en) = &en_t {
                        let upper_f = if *inclusive {
                            Formula::Le(Term::Var(i_ssa.clone()), en.clone())
                        } else {
                            Formula::Lt(Term::Var(i_ssa.clone()), en.clone())
                        };
                        loop_env.assumptions.push(NamedAssumption {
                            label: format!("for_hi_{}", var),
                            formula: upper_f,
                        });
                    }
                    for (ii, inv) in invariants.iter().enumerate() {
                        if let Some(inv_f) = self.lower_formula_pure(&inv.expr, &loop_env, false, None, None) {
                            let lbl = inv.label.clone().unwrap_or_else(|| format!("for_inv_{}", ii));
                            loop_env.assumptions.push(NamedAssumption { label: lbl, formula: inv_f });
                        }
                    }

                    let mut body_env = loop_env.clone();
                    body_env.loop_stack.push(LoopFrame {
                        invariants: invariants.clone(),
                        decreases: Vec::new(),
                        entry_measures: Vec::new(),
                        break_envs: Vec::new(),
                    });
                    let (_, body_term) = self.verify_block(body, &mut body_env, in_ghost, false);
                    let _ = body_env.loop_stack.pop();

                    // Check preservation of optional `for ... inv` at `var + 1`
                    if !body_term && !invariants.is_empty() {
                        let next_i = self.fresh_ssa(var, Some(w_var), &mut body_env);
                        body_env.assumptions.push(NamedAssumption {
                            label: format!("for_step_{}", var),
                            formula: Formula::Eq(Term::Var(next_i), Term::add(Term::Var(i_ssa), Term::int(1))),
                        });
                        self.verify_loop_latch(&body_env, invariants, &[], &[], *span);
                    }

                    // Post-for exit: havoc mutated vars & keep `inv` at `end` (guarding `start <= end`)
                    self.havoc(&written, env);
                    if !invariants.is_empty() {
                        let i_end = self.fresh_ssa(var, Some(w_var), env);
                        if let (Some(st), Some(en)) = (st_t, en_t) {
                            let end_val = if *inclusive { Term::add(en.clone(), Term::int(1)) } else { en.clone() };
                            // Exact sound loop-exit equality:
                            //   if start <= end (or start <= end for inclusive): i_end == end_val
                            //   else (empty loop, 0 iterations):                 i_end == start
                            env.assumptions.push(NamedAssumption {
                                label: format!("for_exit_{}", var),
                                formula: Formula::and_all(vec![
                                    Formula::implies(
                                        Formula::Le(st.clone(), en.clone()),
                                        Formula::Eq(Term::Var(i_end.clone()), end_val),
                                    ),
                                    Formula::implies(
                                        Formula::Gt(st.clone(), en),
                                        Formula::Eq(Term::Var(i_end), st),
                                    ),
                                ]),
                            });
                        }
                        for (ii, inv) in invariants.iter().enumerate() {
                            if let Some(inv_f) = self.lower_formula_pure(&inv.expr, env, false, None, None) {
                                env.assumptions.push(NamedAssumption {
                                    label: format!("for_exit_inv_{}", ii),
                                    formula: inv_f,
                                });
                            }
                        }
                    }
                }
                Stmt::Cont(sp) => {
                    // Soundness: `cont` MUST check `inv` preservation & `decreases` before jumping to header!
                    if let Some(frame) = env.loop_stack.last().cloned() {
                        self.verify_loop_latch(env, &frame.invariants, &frame.decreases, &frame.entry_measures, *sp);
                    }
                    terminated = true;
                }
                Stmt::Break(_) => {
                    // Soundness: record current env in `break_envs` and terminate this path
                    let snap = env.clone();
                    if let Some(frame) = env.loop_stack.last_mut() {
                        frame.break_envs.push(snap);
                    }
                    terminated = true;
                }
                Stmt::Ret { value, span } => {
                    let rt = value.as_ref().and_then(|v| self.verify_expr(v, env, in_ghost));
                    self.verify_postconditions(env, rt, *span);
                    terminated = true;
                }
                Stmt::Expr(e) => {
                    let _ = self.verify_expr(e, env, in_ghost);
                }
            }
        }

        let tail_t = if !terminated {
            blk.tail.as_ref().and_then(|t| self.verify_expr(t, env, in_ghost))
        } else {
            None
        };
        if is_fn_body && !terminated {
            self.verify_postconditions(env, tail_t.clone(), blk.span);
        }
        (tail_t, terminated)
    }

    fn verify_block_tail(&mut self, blk: &Block, env: &mut SsaEnv, in_ghost: bool) -> Option<Term> {
        self.verify_block(blk, env, in_ghost, false).0
    }

    fn verify_loop_latch(
        &mut self,
        env: &SsaEnv,
        invariants: &[Contract],
        decreases: &[Expr],
        entry_measures: &[Term],
        span: Span,
    ) {
        for (ii, inv) in invariants.iter().enumerate() {
            if let Some(inv_f) = self.lower_formula_pure(&inv.expr, env, false, None, None) {
                let lbl = inv.label.clone().unwrap_or_else(|| format!("inv_preserve_{}", ii));
                self.check_and_record(
                    env,
                    ObligationKind::LoopInvPreserve,
                    lbl,
                    inv.span,
                    format!("inv {} (preserved by loop body)", self.span_snippet(inv.expr.span)),
                    inv_f,
                    "loop invariant is not preserved at end of loop iteration".to_string(),
                    None,
                );
            }
        }
        if !decreases.is_empty() && decreases.len() == entry_measures.len() {
            let mut next_measures = Vec::new();
            for de in decreases {
                if let Some(dt) = self.lower_term_pure(de, env, false, None, None) {
                    next_measures.push(dt);
                }
            }
            if next_measures.len() == entry_measures.len() {
                let strict_lt = build_lex_lt(&next_measures, entry_measures);
                self.check_and_record(
                    env,
                    ObligationKind::DecreasesStrict,
                    "while_dec_strict".to_string(),
                    span,
                    "loop `decreases` measure strictly decreases".to_string(),
                    strict_lt,
                    "prove `decreases` expression strictly decreases on every loop iteration".to_string(),
                    None,
                );
            }
        }
    }
}

// ============================================================================
// 4. Top-Level Single-Function Verifier Entrypoint
// ============================================================================

pub fn verify_cpu_fn(
    f: &FnDecl,
    idx: &ProgramIndex<'_>,
    src: &str,
    backend: SolverBackend,
) -> FnVerificationReport {
    let t0 = std::time::Instant::now();
    let wants_bounds = fn_wants_bounds(f);
    let wants_arith = fn_wants_arith(f);
    let wants_total = fn_wants_total(f);
    let is_lemma = fn_is_lemma(f);

    let mut env = SsaEnv {
        cur_var: HashMap::new(),
        entry_var: HashMap::new(),
        slice_len_var: HashMap::new(),
        entry_len_var: HashMap::new(),
        var_widths: BTreeMap::new(),
        src_widths: HashMap::new(),
        src_struct_types: HashMap::new(),
        slice_elem_widths: HashMap::new(),
        float_vars: HashSet::new(),
        float_slices: HashSet::new(),
        bool_vars: HashSet::new(),
        bool_defs: HashMap::new(),
        assumptions: Vec::new(),
        loop_stack: Vec::new(),
    };

    let mut vc = VcGen {
        f,
        idx,
        src,
        wants_bounds,
        wants_arith,
        wants_total,
        is_lemma,
        solver_backend: backend,
        next_ssa: HashMap::new(),
        next_ob: 0,
        entry_measures: Vec::new(),
        obligations: Vec::new(),
        totality_violations: Vec::new(),
        proved_bounds_witnesses: BTreeMap::new(),
        proved_fast_calls: BTreeMap::new(),
        used_req_for_bounds_proof: false,
    };

    // 1. Register parameters, widths, slice lengths, `Index[N]`, `Arr[T, N]`, and struct `inv` assumptions!
    for p in &f.sig.params {
        if is_float_type(&p.ty) {
            env.float_vars.insert(p.name.clone());
        }
        if is_bool_type(&p.ty) {
            env.bool_vars.insert(p.name.clone());
        }
        if let Some(inner_ty) = slice_inner_type(&p.ty) {
            if let Some(ew) = type_to_width(inner_ty) {
                env.slice_elem_widths.insert(p.name.clone(), ew);
            }
            if is_float_type(inner_ty) {
                env.float_slices.insert(p.name.clone());
            }
        }
        let w = type_to_width(&p.ty);
        let ssa = vc.fresh_ssa(&p.name, w, &mut env);
        env.entry_var.insert(p.name.clone(), ssa.clone());

        match &p.ty {
            TypeExpr::Slice(_) => {
                let lv = format!("{}_len", p.name);
                env.slice_len_var.insert(p.name.clone(), lv.clone());
                env.entry_len_var.insert(p.name.clone(), lv.clone());
                env.var_widths.insert(lv.clone(), IntWidth::Usize);
                // Safe Rust slice max length <= isize::MAX
                env.assumptions.push(NamedAssumption {
                    label: format!("slice_len_bound_{}", p.name),
                    formula: Formula::Le(Term::Var(lv), Term::Const(ExactInt::from_i64(i64::MAX))),
                });
            }
            TypeExpr::Named(n, args) if n == "Vec" => {
                let lv = format!("{}_len", p.name);
                env.slice_len_var.insert(p.name.clone(), lv.clone());
                env.entry_len_var.insert(p.name.clone(), lv.clone());
                env.var_widths.insert(lv.clone(), IntWidth::Usize);
                env.assumptions.push(NamedAssumption {
                    label: format!("vec_len_bound_{}", p.name),
                    formula: Formula::Le(Term::Var(lv), Term::Const(ExactInt::from_i64(i64::MAX))),
                });
                let _ = args;
            }
            TypeExpr::Named(n, args) if n == "Arr" => {
                let lv = format!("{}_len", p.name);
                env.slice_len_var.insert(p.name.clone(), lv.clone());
                env.entry_len_var.insert(p.name.clone(), lv.clone());
                env.var_widths.insert(lv.clone(), IntWidth::Usize);
                if let Some(TypeExpr::Named(sz_s, _)) = args.get(1) {
                    if let Ok(k) = sz_s.parse::<i64>() {
                        env.assumptions.push(NamedAssumption {
                            label: format!("arr_fixed_len_{}", p.name),
                            formula: Formula::Eq(Term::Var(lv), Term::int(k)),
                        });
                    }
                }
            }
            TypeExpr::Named(n, args) if n == "Index" => {
                env.var_widths.insert(ssa.clone(), IntWidth::Usize);
                env.src_widths.insert(p.name.clone(), IntWidth::Usize);
                if let Some(TypeExpr::Named(bound_s, _)) = args.first() {
                    if let Ok(k) = bound_s.parse::<i64>() {
                        env.assumptions.push(NamedAssumption {
                            label: format!("index_bound_{}", p.name),
                            formula: Formula::Lt(Term::Var(ssa), Term::int(k)),
                        });
                    } else {
                        env.assumptions.push(NamedAssumption {
                            label: format!("index_bound_{}", p.name),
                            formula: Formula::Lt(Term::Var(ssa), Term::Var(bound_s.clone())),
                        });
                    }
                }
            }
            TypeExpr::Named(sn, _) => {
                if let Some(sdecl) = idx.structs.get(sn) {
                    env.src_struct_types.insert(p.name.clone(), sn.clone());
                    let mut field_map = HashMap::new();
                    for fld in &sdecl.fields {
                        let fk = format!("{}_{}", p.name, fld.name);
                        let fw = type_to_width(&fld.ty);
                        let fssa = vc.fresh_ssa(&fk, fw, &mut env);
                        env.entry_var.insert(fk.clone(), fssa.clone());
                        field_map.insert(fld.name.clone(), Term::Var(fssa));
                    }
                    for (ii, inv) in sdecl.invariants.iter().enumerate() {
                        if let Some(inv_f) = vc.lower_formula_pure(&inv.expr, &env, false, Some(&field_map), None) {
                            env.assumptions.push(NamedAssumption {
                                label: format!("param_{}_inv_{}", p.name, ii),
                                formula: inv_f,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // 2. Assume all `req` preconditions & check for vacuous/contradictory `req` (`VAC001`)!
    let mut has_req_clauses = false;
    for (ri, c) in f.sig.contracts.iter().enumerate() {
        if c.kind == ContractKind::Req {
            has_req_clauses = true;
            if let Some(req_f) = vc.lower_formula_pure(&c.expr, &env, false, None, None) {
                let lbl = c.label.clone().map(|l| format!("req_{}", l)).unwrap_or_else(|| format!("req_{}", ri));
                env.assumptions.push(NamedAssumption { label: lbl, formula: req_f });
            }
        }
    }
    let vacuous_req = has_req_clauses && !check_assumptions_sat(&env.assumptions, &env.var_widths);

    // 3. Evaluate & check entry `decreases` measures for recursive `@total` functions (`DEC001`)
    let fn_dec_exprs = extract_fn_decreases(f);
    for (di, de) in fn_dec_exprs.iter().enumerate() {
        if let Some(dt) = vc.lower_term_pure(de, &env, false, None, None) {
            vc.check_and_record(
                &env,
                ObligationKind::DecreasesNonNeg,
                format!("fn_dec_nonneg_{}", di),
                de.span,
                format!("decreases {} >= 0 (entry)", vc.span_snippet(de.span)),
                Formula::Ge(dt.clone(), Term::int(0)),
                "function `decreases` expression must be `>= 0` on entry".to_string(),
                None,
            );
            vc.entry_measures.push(dt);
        }
    }

    // 4. Verify function body (emits BND001, DIV001, OVF001, REQ001, ENS001, INV001/002, DEC001/002, PAS001)
    let _ = vc.verify_block(&f.body, &mut env, is_lemma, true);

    // 5. Emit genuine non-vacuous per-function `.smt2` and zero-Mathlib `.lean` certificates!
    let certs: Vec<CertObligation> = vc.obligations.iter().map(|o| o.cert.clone()).collect();
    let smt2 = emit_fn_smt2(&f.sig.name, &certs);
    let lean4 = emit_fn_lean4(&f.sig.name, &certs);

    FnVerificationReport {
        fn_name: f.sig.name.clone(),
        wants_bounds,
        wants_arith,
        wants_total,
        is_lemma,
        has_req_clauses,
        vacuous_req,
        obligations: vc.obligations,
        totality_violations: vc.totality_violations,
        proved_bounds_witnesses: vc.proved_bounds_witnesses,
        proved_fast_calls: vc.proved_fast_calls,
        used_req_for_bounds_proof: vc.used_req_for_bounds_proof,
        smt2,
        lean4,
        proof_key_sha256: String::new(),
        cache_hit: false,
        elapsed_us: t0.elapsed().as_micros(),
    }
}

// ============================================================================
// 5. Internal Helpers
// ============================================================================

fn is_float_type(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::Named(n, _)
            if matches!(n.as_str(), "f32" | "f64" | "f16" | "bf16" | "f8e4" | "f8e5")
    )
}

fn is_bool_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, _) if n == "bool")
}

fn formula_node_count(f: &Formula) -> usize {
    match f {
        Formula::True | Formula::False | Formula::BoolVar(_)
        | Formula::Eq(_, _) | Formula::Ne(_, _) | Formula::Le(_, _)
        | Formula::Lt(_, _) | Formula::Ge(_, _) | Formula::Gt(_, _) => 1,
        Formula::Not(x) => 1 + formula_node_count(x),
        Formula::And(xs) | Formula::Or(xs) => 1 + xs.iter().map(formula_node_count).sum::<usize>(),
        Formula::Implies(a, b) => 1 + formula_node_count(a) + formula_node_count(b),
    }
}

fn simplify_bool_ite(cond: Formula, tf: Formula, ef: Formula) -> Formula {
    if tf == ef {
        return tf;
    }
    match (&tf, &ef) {
        (Formula::True, Formula::False) => cond,
        (Formula::False, Formula::True) => Formula::not(cond),
        (Formula::True, _) => Formula::or_all(vec![cond, ef]),
        (_, Formula::False) => Formula::and_all(vec![cond, tf]),
        (Formula::False, _) => Formula::and_all(vec![Formula::not(cond), ef]),
        (_, Formula::True) => Formula::or_all(vec![Formula::not(cond), tf]),
        _ => Formula::or_all(vec![
            Formula::and_all(vec![cond.clone(), tf]),
            Formula::and_all(vec![Formula::not(cond), ef]),
        ]),
    }
}

fn slice_inner_type(ty: &TypeExpr) -> Option<&TypeExpr> {
    match ty {
        TypeExpr::Slice(inner) => Some(inner.as_ref()),
        TypeExpr::Named(n, args) if (n == "Vec" || n == "Arr") && !args.is_empty() => Some(&args[0]),
        _ => None,
    }
}

fn type_to_width(ty: &TypeExpr) -> Option<IntWidth> {
    match ty {
        TypeExpr::Named(n, _) => {
            if n == "Index" {
                Some(IntWidth::Usize)
            } else {
                IntWidth::from_type_name(n)
            }
        }
        _ => None,
    }
}

fn extract_fn_decreases(f: &FnDecl) -> Vec<Expr> {
    let mut out = Vec::new();
    for c in &f.sig.contracts {
        if c.kind == ContractKind::Decreases {
            out.push(c.expr.clone());
            out.extend(c.extra_exprs.clone());
        }
    }
    out
}

/// Builds lexicographic strict decrease `(a0 < b0) || (a0 == b0 && a1 < b1) || ...`
fn build_lex_lt(next: &[Term], prev: &[Term]) -> Formula {
    let mut disj = Vec::new();
    for i in 0..next.len() {
        let mut conj = Vec::new();
        for j in 0..i {
            conj.push(Formula::Eq(next[j].clone(), prev[j].clone()));
        }
        conj.push(Formula::Lt(next[i].clone(), prev[i].clone()));
        disj.push(Formula::and_all(conj));
    }
    Formula::or_all(disj)
}

fn block_has_while(blk: &Block) -> bool {
    for st in &blk.stmts {
        match st {
            Stmt::While { .. } => return true,
            Stmt::If { then_blk, else_blk, .. } => {
                if block_has_while(then_blk) || else_blk.as_ref().is_some_and(block_has_while) {
                    return true;
                }
            }
            Stmt::ForRange { body, .. } => {
                if block_has_while(body) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Integer methods whose result has the type of the receiver.
fn keeps_int_type(method: &str) -> bool {
    matches!(
        method,
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" | "saturating_add" | "saturating_sub"
            | "rotate_left" | "rotate_right" | "swap_bytes"
    )
}

/// Collects what running a piece of code may change: `vars` by the name at the root of the place, and in
/// `resized` those that may get another length. Code of unknown effect counts as changing.
struct Writes<'a> {
    idx: &'a ProgramIndex<'a>,
    env: &'a SsaEnv,
    vars: BTreeSet<String>,
    resized: BTreeSet<String>,
}

impl Writes<'_> {
    fn root(&mut self, place: &Expr) {
        if let Some(r) = place_root(place) {
            self.vars.insert(r.to_string());
        }
    }

    /// `callee` is a function of the program: it takes an argument as `mut` even when the call leaves the
    /// keyword out, and it cannot change the length of a slice.
    fn args(&mut self, callee: Option<&str>, args: &[CallArg]) {
        let params = callee.and_then(|c| self.idx.fns.get(c)).map_or(&[][..], |f| &f.sig.params);
        for (i, a) in args.iter().enumerate() {
            let param = params.get(i);
            if [Some(a.mode), param.map(|p| p.mode)].iter().any(|m| matches!(m, Some(ParamMode::Mut | ParamMode::Out))) {
                self.root(&a.expr);
                if !param.is_some_and(|p| matches!(p.ty, TypeExpr::Slice(_))) {
                    self.resized.extend(place_root(&a.expr).map(str::to_string));
                }
            }
        }
    }

    fn method(&mut self, receiver: &Expr, method: &str, args: &[CallArg]) {
        if method == "store" {
            // `v.store(mut xs, i)`, the `mut` being optional. A slice keeps its length.
            args.first().into_iter().for_each(|xs| self.root(&xs.expr));
        } else {
            self.args(None, args);
        }
        let reads = keeps_int_type(method)
            || matches!(
                method,
                "len" | "is_empty" | "get" | "contains" | "first" | "last" | "iter" | "as_slice" | "clone" | "lane" | "store"
                    | "count_ones" | "leading_zeros" | "trailing_zeros" | "to_bits"
            );
        let (Some(root), false) = (place_root(receiver), reads) else { return };
        // A number has no method that changes it.
        let is_number = match &receiver.kind {
            ExprKind::Ident(n) => self.env.src_widths.contains_key(n) || self.env.float_vars.contains(n),
            ExprKind::Index(..) => self.env.slice_elem_widths.contains_key(root) || self.env.float_slices.contains(root),
            _ => false,
        };
        if !is_number {
            self.root(receiver);
            if matches!(receiver.kind, ExprKind::Ident(_)) && !matches!(method, "sort" | "sort_f64" | "reverse" | "swap" | "fill") {
                self.resized.insert(root.to_string());
            }
        }
    }
}

impl Visit for Writes<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        if let Stmt::Assign { target, .. } = st {
            self.root(target);
            if let ExprKind::Ident(n) = &target.kind {
                self.resized.insert(n.clone());
            }
        }
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                let name = match &callee.kind {
                    ExprKind::Ident(n) => Some(n.as_str()),
                    _ => None,
                };
                self.args(name, args);
            }
            ExprKind::MethodCall { receiver, method, args } => self.method(receiver, method, args),
            _ => {}
        }
        true
    }
}

fn merge_loop_breaks(dst: &mut [LoopFrame], a: &[LoopFrame], b: &[LoopFrame]) {
    for i in 0..dst.len() {
        let base_n = dst[i].break_envs.len();
        if let Some(fa) = a.get(i) {
            for snap in fa.break_envs.iter().skip(base_n) {
                dst[i].break_envs.push(snap.clone());
            }
        }
        if let Some(fb) = b.get(i) {
            for snap in fb.break_envs.iter().skip(base_n) {
                dst[i].break_envs.push(snap.clone());
            }
        }
    }
}

fn merge_loop_breaks_one(dst: &mut [LoopFrame], a: &[LoopFrame]) {
    for i in 0..dst.len() {
        let base_n = dst[i].break_envs.len();
        if let Some(fa) = a.get(i) {
            for snap in fa.break_envs.iter().skip(base_n) {
                dst[i].break_envs.push(snap.clone());
            }
        }
    }
}
