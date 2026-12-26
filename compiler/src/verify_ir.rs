//! What a proof run needs to know about the program (functions, structs, recursion) and what it
//! reports about each function. The conditions themselves come from `verify_vcgen`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, walk_block, walk_expr};
use crate::sources::Sources;
use crate::span::Span;
use crate::typeck::{Ty, check_types};
use crate::verify_cert::{CertObligation, emit_fn_lean4, emit_fn_smt2};
use crate::verify_smt::{SmtStatus, SolverBackend};
use crate::verify_vcgen::run_fn;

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
    pub files: &'a Sources,
    pub fns: HashMap<String, &'a FnDecl>,
    pub structs: HashMap<String, &'a StructDecl>,
    pub enums: HashMap<String, &'a EnumDecl>,
    pub const_decls: HashMap<String, &'a ConstDecl>,
    /// Maps each fn name to its SCC ID, and whether that SCC is recursive (size > 1 or self-loop).
    pub scc_id: HashMap<String, usize>,
    pub scc_recursive: HashSet<usize>,
    /// Functions whose result depends on nothing but their arguments.
    pub pure_fns: HashSet<String>,
    /// Functions without `@total` that may run forever or stop the program.
    pub diverges: HashSet<String>,
    /// Where a verified function takes a part of a text: the name of the function and the place.
    pub text_parts: HashSet<(String, Span)>,
}

impl<'a> ProgramIndex<'a> {
    pub fn build(prog: &'a Program) -> Self {
        let mut fns = HashMap::new();
        let mut structs = HashMap::new();
        let mut enums = HashMap::new();
        let mut const_decls = HashMap::new();

        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    fns.insert(f.sig.name.clone(), f);
                }
                Item::Struct(s) => {
                    structs.insert(s.name.clone(), s);
                }
                Item::Enum(e) => {
                    enums.insert(e.name.clone(), e);
                }
                Item::Const(c) => {
                    const_decls.insert(c.name.clone(), c);
                }
                _ => {}
            }
        }

        // Build call graph among module functions & run Tarjan SCC
        let calls: BTreeMap<String, Calls> = fns.iter().map(|(n, f): (&String, &&FnDecl)| (n.clone(), Calls::of(f))).collect();
        let adj: BTreeMap<String, BTreeSet<String>> =
            calls.iter().map(|(n, c)| (n.clone(), c.names.iter().filter(|k| fns.contains_key(*k)).cloned().collect())).collect();

        let (scc_id, scc_recursive) = tarjan_sccs(&adj);
        let pure_fns = pure_fns(&fns, &calls);
        let diverges = diverging(&fns, &calls, |n| scc_id.get(n).is_some_and(|id| scc_recursive.contains(id)));
        Self {
            files: &prog.files,
            fns,
            structs,
            enums,
            const_decls,
            scc_id,
            scc_recursive,
            pure_fns,
            diverges,
            text_parts: text_parts(prog),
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

/// The functions that a piece of code may call, in ghost code and closures too, and what else could keep
/// it from returning.
#[derive(Default)]
struct Calls {
    names: BTreeSet<String>,
    has_while: bool,
    has_closure: bool,
}

impl Visit for Calls {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::While { .. } => self.has_while = true,
            // The walker skips these two: they are erased. A proof about them is wrong all the same when
            // the recursion in them has no end.
            Stmt::Let { is_ghost: true, value, .. } => walk_expr(self, value),
            Stmt::GhostBlock { body, .. } => walk_block(self, body),
            _ => {}
        }
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            // Also a function that is only named: it may be called through another one.
            ExprKind::Ident(n) => {
                self.names.insert(n.clone());
            }
            ExprKind::Closure { .. } | ExprKind::Supervise { .. } => self.has_closure = true,
            _ => {}
        }
        true
    }
}

impl Calls {
    fn of(f: &FnDecl) -> Calls {
        let mut c = Calls::default();
        walk_block(&mut c, &f.body);
        c
    }
}

/// Functions without `@total` that may run forever or stop the program.
fn diverging(fns: &HashMap<String, &FnDecl>, calls: &BTreeMap<String, Calls>, recursive: impl Fn(&str) -> bool) -> HashSet<String> {
    let stops = |c: &Calls| ["assert", "panic", "abort", "unreachable", "todo"].iter().any(|n| c.names.contains(*n) && !fns.contains_key(*n));
    let total = |n: &str| fns.get(n).is_some_and(|f| fn_wants_total(f));
    let mut out: HashSet<String> =
        calls.iter().filter(|(n, c)| !total(n) && (c.has_while || stops(c) || recursive(n))).map(|(n, _)| n.clone()).collect();
    loop {
        let more: Vec<String> = calls
            .iter()
            .filter(|(n, c)| !total(n) && !out.contains(*n) && c.names.iter().any(|k| out.contains(k)))
            .map(|(n, _)| n.clone())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Only the type checker knows whether `x[a..b]` is a text, and it runs only if there is such an expression.
fn text_parts(prog: &Program) -> HashSet<(String, Span)> {
    struct Parts(Vec<Span>);
    impl Visit for Parts {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::SliceIndex { .. } = e.kind {
                self.0.push(e.span);
            }
            true
        }
    }
    let mut found = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            let mut parts = Parts(Vec::new());
            if fn_wants_bounds(f) {
                walk_block(&mut parts, &f.body);
            }
            found.extend(parts.0.into_iter().map(|s| (f.sig.name.clone(), s)));
        }
    }
    if found.is_empty() {
        return HashSet::new();
    }
    let types = check_types(prog);
    found.into_iter().filter(|(f, s)| types.type_at(f, *s) == Some(&Ty::Str)).collect()
}

/// Functions whose result depends on nothing but their arguments.
fn pure_fns(fns: &HashMap<String, &FnDecl>, calls: &BTreeMap<String, Calls>) -> HashSet<String> {
    let plain = |n: &str, c: &Calls| {
        let sig = &fns[n].sig;
        !sig.is_gpu
            && !sig.is_unsafe
            && sig.type_params.is_empty()
            && !c.has_closure
            && !c.names.contains("buggify")
            && !c.names.contains("dst_fault")
            && sig.params.iter().all(|p| !matches!(p.mode, ParamMode::Mut | ParamMode::Out | ParamMode::Cap))
    };
    let mut out: HashSet<String> = calls.iter().filter(|(n, c)| plain(n, c)).map(|(n, _)| n.clone()).collect();
    loop {
        let n = out.len();
        let kept = out.iter().filter(|f| calls[*f].names.iter().all(|k| !fns.contains_key(k) || out.contains(k))).cloned().collect();
        out = kept;
        if out.len() == n {
            return out;
        }
    }
}

// ============================================================================
// 3. Top-Level Single-Function Verifier Entrypoint
// ============================================================================

pub fn verify_cpu_fn(
    f: &FnDecl,
    idx: &ProgramIndex<'_>,
    backend: SolverBackend,
) -> FnVerificationReport {
    let t0 = std::time::Instant::now();
    let out = run_fn(f, idx, backend);

    // Emit genuine non-vacuous per-function `.smt2` and zero-Mathlib `.lean` certificates!
    let certs: Vec<CertObligation> = out.obligations.iter().map(|o| o.cert.clone()).collect();
    let smt2 = emit_fn_smt2(&f.sig.name, &certs);
    let lean4 = emit_fn_lean4(&f.sig.name, &certs);

    FnVerificationReport {
        fn_name: f.sig.name.clone(),
        wants_bounds: fn_wants_bounds(f),
        wants_arith: fn_wants_arith(f),
        wants_total: fn_wants_total(f),
        is_lemma: fn_is_lemma(f),
        has_req_clauses: out.has_req,
        vacuous_req: out.vacuous_req,
        obligations: out.obligations,
        totality_violations: out.violations,
        proved_bounds_witnesses: out.witnesses,
        proved_fast_calls: out.fast_calls,
        used_req_for_bounds_proof: out.used_req,
        smt2,
        lean4,
        proof_key_sha256: String::new(),
        cache_hit: false,
        elapsed_us: t0.elapsed().as_micros(),
    }
}
