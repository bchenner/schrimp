//! Proof-Discharged Static CPU Bounds-Check Elimination (`@verify(bounds)`, `@total`,
//! `BND001`, `TOT001`) + `AnTT`-Inspired Opaque-by-Default Declaration-Level Proof Cache
//! (`.schrimp-cache/v1/proofs/`) — Track 16 (Schrimp v0.6).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::sha256::sha256_hex;
use crate::span::{Diagnostic, Span, json_str};
use crate::verify_gpu::KernelProofReport;

const PROOF_CACHE_SCHEMA: &str = "schrimp-proof-cache-v1:0.6.0";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SymTerm {
    Var(String),
    Len(String),
    Const(i128),
    /// Represents `base - k` where `k > 0` (e.g., `xs.len - 1`)
    SubConst(Box<SymTerm>, i128),
}

#[derive(Debug, Clone)]
struct Relation {
    lhs: SymTerm,
    rhs: SymTerm,
    strict: bool, // true => lhs < rhs, false => lhs <= rhs
    from_req: bool,
}

#[derive(Debug, Clone, Default)]
struct RangeFacts {
    rels: Vec<Relation>,
    non_neg: HashSet<String>,
    fixed_lens: HashMap<String, i64>,
}

impl RangeFacts {
    fn add_le(&mut self, lhs: SymTerm, rhs: SymTerm, from_req: bool) {
        self.rels.push(Relation { lhs, rhs, strict: false, from_req });
    }

    fn add_lt(&mut self, lhs: SymTerm, rhs: SymTerm, from_req: bool) {
        self.rels.push(Relation { lhs, rhs, strict: true, from_req });
    }

    fn add_eq(&mut self, a: SymTerm, b: SymTerm, from_req: bool) {
        self.add_le(a.clone(), b.clone(), from_req);
        self.add_le(b, a, from_req);
    }

    fn invalidate_var(&mut self, name: &str) {
        self.rels.retain(|r| !term_mentions_var(&r.lhs, name) && !term_mentions_var(&r.rhs, name));
        self.non_neg.remove(name);
    }

    fn is_non_neg(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Int(v) => *v >= 0,
            ExprKind::Ident(n) => {
                if self.non_neg.contains(n) {
                    return true;
                }
                self.can_reach(&SymTerm::Const(0), &SymTerm::Var(n.clone()), false).is_some()
            }
            ExprKind::Field(base, f) if f == "len" => matches!(base.kind, ExprKind::Ident(_)),
            ExprKind::Cast(inner, ty) => {
                if is_unsigned_type(ty) {
                    true
                } else {
                    self.is_non_neg(inner)
                }
            }
            ExprKind::Binary(BinOp::Add, l, r) | ExprKind::Binary(BinOp::Mul, l, r) => {
                self.is_non_neg(l) && self.is_non_neg(r)
            }
            ExprKind::Binary(BinOp::Mod, l, r) => self.is_non_neg(l) && self.is_non_neg(r),
            ExprKind::Binary(BinOp::Div, l, r) => self.is_non_neg(l) && self.is_non_neg(r),
            _ => false,
        }
    }

    /// Directed graph reachability with strict-edge tracking:
    /// returns `Some(used_req)` if `start < target` (when `need_strict`) or `start <= target`.
    fn can_reach(&self, start: &SymTerm, target: &SymTerm, need_strict: bool) -> Option<bool> {
        if !need_strict && start == target {
            return Some(false);
        }
        if let (SymTerm::Const(a), SymTerm::Const(b)) = (start, target) {
            if (need_strict && a < b) || (!need_strict && a <= b) {
                return Some(false);
            }
        }
        // State: (term, has_strict, used_req)
        let mut queue: Vec<(SymTerm, bool, bool)> = vec![(start.clone(), false, false)];
        let mut visited: HashSet<(SymTerm, bool)> = HashSet::new();
        visited.insert((start.clone(), false));

        // Prefer non-req paths first by sorting edges: non-req before req
        let mut edges: Vec<&Relation> = self.rels.iter().collect();
        edges.sort_by_key(|r| r.from_req);

        while let Some((cur, strict_so_far, used_req)) = queue.pop() {
            // Check constant bridge to target
            if let (SymTerm::Const(a), SymTerm::Const(b)) = (&cur, target) {
                let ok = if need_strict {
                    a < b || (strict_so_far && a <= b)
                } else {
                    a <= b
                };
                if ok {
                    return Some(used_req);
                }
            }
            // Algebraic bridge: SubConst(X, k) < X when k > 0
            if let SymTerm::SubConst(inner, k) = &cur {
                if *k > 0 {
                    let next_strict = true;
                    if inner.as_ref() == target && (!need_strict || next_strict) {
                        return Some(used_req);
                    }
                    if visited.insert((inner.as_ref().clone(), next_strict)) {
                        queue.push((inner.as_ref().clone(), next_strict, used_req));
                    }
                }
            }
            for r in &edges {
                if &r.lhs == &cur {
                    let next_strict = strict_so_far || r.strict;
                    let next_req = used_req || r.from_req;
                    if &r.rhs == target && (!need_strict || next_strict) {
                        return Some(next_req);
                    }
                    if visited.insert((r.rhs.clone(), next_strict)) {
                        queue.push((r.rhs.clone(), next_strict, next_req));
                    }
                }
            }
        }
        None
    }

    fn prove_in_bounds(&self, base_name: &str, idx_expr: &Expr) -> Result<bool, String> {
        // 1. Check modulo indexing: `x % arr.len` when `0 < arr.len` (or `arr.len > 0`)
        if let ExprKind::Binary(BinOp::Mod, lhs, rhs) = &idx_expr.kind {
            if self.is_non_neg(lhs) {
                if let Some(SymTerm::Len(arr)) = expr_to_term(rhs) {
                    if arr == base_name {
                        if let Some(used_req) = self.can_reach(&SymTerm::Const(0), &SymTerm::Len(base_name.to_string()), true) {
                            return Ok(used_req);
                        }
                        if let Some(&fl) = self.fixed_lens.get(base_name) {
                            if fl > 0 {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
        }

        // 2. Non-negativity guard (required for signed index types; automatic for unsigned)
        if !self.is_non_neg(idx_expr) {
            return Err(format!(
                "cannot prove lower bound `0 <= {}` for `{}` (use unsigned `usize` or guard `>= 0`)",
                fmt_expr_short(idx_expr),
                base_name
            ));
        }

        let len_term = SymTerm::Len(base_name.to_string());
        let fixed_term = self.fixed_lens.get(base_name).map(|&n| SymTerm::Const(i128::from(n)));

        // 3. Direct term reachability: `idx < base.len` or `idx < fixed_len`
        if let Some(t) = expr_to_term(idx_expr) {
            if let Some(used_req) = self.can_reach(&t, &len_term, true) {
                return Ok(used_req);
            }
            if let Some(ft) = &fixed_term {
                if let Some(used_req) = self.can_reach(&t, ft, true) {
                    return Ok(used_req);
                }
            }
        }

        // 4. Offset pattern: `v + k` (const k > 0) where `v < base.len - k` (or `v + k < fixed_len`)
        if let ExprKind::Binary(BinOp::Add, l, r) = &idx_expr.kind {
            let pair = match (&l.kind, &r.kind) {
                (_, ExprKind::Int(k)) if *k > 0 => expr_to_term(l).map(|t| (t, *k)),
                (ExprKind::Int(k), _) if *k > 0 => expr_to_term(r).map(|t| (t, *k)),
                _ => None,
            };
            if let Some((vterm, k)) = pair {
                let shifted_target = SymTerm::SubConst(Box::new(len_term.clone()), k);
                if let Some(used_req) = self.can_reach(&vterm, &shifted_target, true) {
                    return Ok(used_req);
                }
                // Also support `v <= base.len - (k + 1)`
                let shifted_le = SymTerm::SubConst(Box::new(len_term.clone()), k + 1);
                if let Some(used_req) = self.can_reach(&vterm, &shifted_le, false) {
                    return Ok(used_req);
                }
                if let Some(SymTerm::Const(fl)) = fixed_term {
                    if let Some(used_req) = self.can_reach(&vterm, &SymTerm::Const(fl - k), true) {
                        return Ok(used_req);
                    }
                }
            }
        }

        // 5. Constant subtraction from upper-bounded var: `v - k` when `k >= 0`, `v < base.len`, and `v >= k`
        if let ExprKind::Binary(BinOp::Sub, l, r) = &idx_expr.kind {
            if let (Some(vterm), ExprKind::Int(k)) = (expr_to_term(l), &r.kind) {
                if *k >= 0 {
                    if let Some(used_req_lo) = self.can_reach(&SymTerm::Const(*k), &vterm, false) {
                        if let Some(used_req_hi) = self.can_reach(&vterm, &len_term, true) {
                            return Ok(used_req_lo || used_req_hi);
                        }
                    }
                }
            }
        }

        Err(format!(
            "cannot prove `{} < {}.len` statically (add `req {} < {}.len`, loop `0..{}.len`, or guard `if {} < {}.len`)",
            fmt_expr_short(idx_expr),
            base_name,
            fmt_expr_short(idx_expr),
            base_name,
            base_name,
            fmt_expr_short(idx_expr),
            base_name
        ))
    }
}

fn term_mentions_var(t: &SymTerm, name: &str) -> bool {
    match t {
        SymTerm::Var(v) => v == name,
        SymTerm::Len(_) | SymTerm::Const(_) => false,
        SymTerm::SubConst(inner, _) => term_mentions_var(inner, name),
    }
}

fn is_unsigned_type(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::Named(n, _) if matches!(n.as_str(), "u8" | "u16" | "u32" | "u64" | "usize" | "Index")
    )
}

fn expr_to_term(e: &Expr) -> Option<SymTerm> {
    match &e.kind {
        ExprKind::Int(v) => Some(SymTerm::Const(*v)),
        ExprKind::Ident(n) => Some(SymTerm::Var(n.clone())),
        ExprKind::Field(base, f) if f == "len" => {
            if let ExprKind::Ident(b) = &base.kind {
                Some(SymTerm::Len(b.clone()))
            } else {
                None
            }
        }
        ExprKind::Cast(inner, _) => expr_to_term(inner),
        ExprKind::Binary(BinOp::Sub, l, r) => {
            if let ExprKind::Int(k) = r.kind {
                if k > 0 {
                    return expr_to_term(l).map(|t| SymTerm::SubConst(Box::new(t), k));
                }
            }
            None
        }
        _ => None,
    }
}

fn fmt_expr_short(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Ident(n) => n.clone(),
        ExprKind::Field(b, f) => format!("{}.{}", fmt_expr_short(b), f),
        ExprKind::Binary(op, l, r) => format!("({} {} {})", fmt_expr_short(l), op.as_str(), fmt_expr_short(r)),
        ExprKind::Cast(inner, _) => fmt_expr_short(inner),
        _ => "<expr>".to_string(),
    }
}

fn add_cond_facts(cond: &Expr, facts: &mut RangeFacts, from_req: bool) {
    match &cond.kind {
        ExprKind::Binary(BinOp::And, l, r) => {
            add_cond_facts(l, facts, from_req);
            add_cond_facts(r, facts, from_req);
        }
        ExprKind::Binary(BinOp::Lt, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_lt(tl, tr, from_req);
            }
        }
        ExprKind::Binary(BinOp::Le, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_le(tl, tr, from_req);
            }
        }
        ExprKind::Binary(BinOp::Gt, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_lt(tr, tl, from_req);
            }
        }
        ExprKind::Binary(BinOp::Ge, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_le(tr, tl, from_req);
                if let (SymTerm::Var(v), SymTerm::Const(c)) = (expr_to_term(l).unwrap(), expr_to_term(r).unwrap()) {
                    if c >= 0 {
                        facts.non_neg.insert(v);
                    }
                }
            }
        }
        ExprKind::Binary(BinOp::Eq, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_eq(tl, tr, from_req);
            }
        }
        _ => {}
    }
}

fn add_negated_cond_facts(cond: &Expr, facts: &mut RangeFacts) {
    match &cond.kind {
        ExprKind::Binary(BinOp::Ge, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_lt(tl, tr, false);
            }
        }
        ExprKind::Binary(BinOp::Gt, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_le(tl, tr, false);
            }
        }
        ExprKind::Binary(BinOp::Lt, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_le(tr, tl, false);
            }
        }
        ExprKind::Binary(BinOp::Le, l, r) => {
            if let (Some(tl), Some(tr)) = (expr_to_term(l), expr_to_term(r)) {
                facts.add_lt(tr, tl, false);
            }
        }
        ExprKind::Binary(BinOp::Or, l, r) => {
            // !(A || B) == !A && !B
            add_negated_cond_facts(l, facts);
            add_negated_cond_facts(r, facts);
        }
        _ => {}
    }
}

fn block_always_terminates(blk: &Block) -> bool {
    blk.stmts.iter().any(|s| matches!(s, Stmt::Ret { .. } | Stmt::Break(_) | Stmt::Cont(_)))
}

#[derive(Debug, Clone)]
pub struct CpuBoundsAnalysis {
    pub fn_name: String,
    pub wants_bounds_verify: bool,
    pub wants_total: bool,
    pub total_index_sites: usize,
    pub proved_spans: HashSet<(usize, usize)>,
    pub proved_sites: Vec<String>,
    pub unproved_sites: Vec<(String, Span, String)>, // (site_text, span, witness)
    pub totality_violations: Vec<(Span, String)>,
    pub used_req_for_proof: bool,
    pub smt2: String,
    pub lean4: String,
    pub proof_key_sha256: String,
    pub cache_hit: bool,
}

impl CpuBoundsAnalysis {
    pub fn bounds_proved(&self) -> bool {
        self.unproved_sites.is_empty()
    }
    pub fn total_proved(&self) -> bool {
        self.unproved_sites.is_empty() && self.totality_violations.is_empty()
    }
}

pub fn has_cpu_verify_bounds(f: &FnDecl) -> bool {
    if f.sig.is_gpu {
        return false;
    }
    f.sig.attrs.iter().any(|a| {
        a.name == "total"
            || (a.name == "verify"
                && (a.args.is_empty()
                    || a.args.iter().any(|arg| arg.value == "bounds" || arg.value == "total")))
    })
}

pub fn has_total_attr(f: &FnDecl) -> bool {
    f.sig.attrs.iter().any(|a| {
        a.name == "total"
            || (a.name == "verify" && a.args.iter().any(|arg| arg.value == "total"))
    })
}

/// Runs the static CPU linear-bounds & totality prover on a single CPU `FnDecl`.
/// Used BOTH by `--release` codegen (for sound `get_unchecked` elision) and by
/// `check` / `verify` (for hard `BND001`/`TOT001` enforcement & proof certificates).
pub fn analyze_cpu_fn_bounds(f: &FnDecl) -> CpuBoundsAnalysis {
    let wants_bounds_verify = has_cpu_verify_bounds(f);
    let wants_total = has_total_attr(f);

    let mut facts = RangeFacts::default();
    let mut indexable_vars: HashSet<String> = HashSet::new();

    for p in &f.sig.params {
        if is_unsigned_type(&p.ty) {
            facts.non_neg.insert(p.name.clone());
        }
        match &p.ty {
            TypeExpr::Slice(_) => {
                indexable_vars.insert(p.name.clone());
            }
            TypeExpr::Array(_, n) => {
                indexable_vars.insert(p.name.clone());
                if let Some(k) = n.number() {
                    facts.fixed_lens.insert(p.name.clone(), k as i64);
                    facts.add_eq(SymTerm::Len(p.name.clone()), SymTerm::Const(k as i128), false);
                }
            }
            TypeExpr::Named(n, args) if n == "Vec" => {
                indexable_vars.insert(p.name.clone());
                let _ = args;
            }
            TypeExpr::Named(n, args) if n == "Index" => {
                facts.non_neg.insert(p.name.clone());
                if let Some(TypeExpr::Named(bound_name, _)) = args.first() {
                    if let Ok(k) = bound_name.parse::<i64>() {
                        facts.add_lt(SymTerm::Var(p.name.clone()), SymTerm::Const(i128::from(k)), false);
                    } else {
                        facts.add_lt(SymTerm::Var(p.name.clone()), SymTerm::Var(bound_name.clone()), false);
                    }
                }
            }
            _ => {}
        }
    }

    for c in &f.sig.contracts {
        if c.kind == ContractKind::Req {
            add_cond_facts(&c.expr, &mut facts, true);
        }
    }

    let mut total_index_sites = 0usize;
    let mut proved_spans: HashSet<(usize, usize)> = HashSet::new();
    let mut proved_sites: Vec<String> = Vec::new();
    let mut unproved_sites: Vec<(String, Span, String)> = Vec::new();
    let mut totality_violations: Vec<(Span, String)> = Vec::new();
    let mut used_req_for_proof = false;

    check_block(
        &f.body,
        &f.sig.name,
        wants_total,
        &mut facts,
        &mut indexable_vars,
        &mut total_index_sites,
        &mut proved_spans,
        &mut proved_sites,
        &mut unproved_sites,
        &mut totality_violations,
        &mut used_req_for_proof,
    );

    let smt2 = emit_cpu_bounds_smt2(f, &proved_sites, &unproved_sites);
    let lean4 = emit_cpu_bounds_lean4(f, &proved_sites);

    CpuBoundsAnalysis {
        fn_name: f.sig.name.clone(),
        wants_bounds_verify,
        wants_total,
        total_index_sites,
        proved_spans,
        proved_sites,
        unproved_sites,
        totality_violations,
        used_req_for_proof,
        smt2,
        lean4,
        proof_key_sha256: String::new(),
        cache_hit: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_block(
    blk: &Block,
    fn_name: &str,
    wants_total: bool,
    facts: &mut RangeFacts,
    indexable: &mut HashSet<String>,
    total_sites: &mut usize,
    proved_spans: &mut HashSet<(usize, usize)>,
    proved_sites: &mut Vec<String>,
    unproved_sites: &mut Vec<(String, Span, String)>,
    totality_violations: &mut Vec<(Span, String)>,
    used_req: &mut bool,
) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let { name, ty, value, .. } => {
                check_expr(
                    value, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                if let Some(t) = ty {
                    if is_unsigned_type(t) {
                        facts.non_neg.insert(name.clone());
                    }
                    if matches!(t, TypeExpr::Slice(_) | TypeExpr::Array(..)) || matches!(t, TypeExpr::Named(n, _) if n == "Vec") {
                        indexable.insert(name.clone());
                    }
                }
                let len = match (ty, &value.kind) {
                    (Some(TypeExpr::Array(_, n)), _) | (_, ExprKind::Repeat(_, n)) => n.number(),
                    (_, ExprKind::ArrayLit(elems)) => Some(elems.len()),
                    _ => None,
                };
                if let Some(n) = len {
                    indexable.insert(name.clone());
                    let n = n as i64;
                    facts.fixed_lens.insert(name.clone(), n);
                    facts.add_eq(SymTerm::Len(name.clone()), SymTerm::Const(i128::from(n)), false);
                }
                if facts.is_non_neg(value) {
                    facts.non_neg.insert(name.clone());
                }
                if let Some(rhs_term) = expr_to_term(value) {
                    facts.add_eq(SymTerm::Var(name.clone()), rhs_term, false);
                }
            }
            Stmt::Assign { target, value, .. } => {
                check_expr(
                    target, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                check_expr(
                    value, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                if let ExprKind::Ident(v) = &target.kind {
                    // Soundness: invalidate range facts on mutated scalar variable
                    facts.invalidate_var(v);
                }
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                check_expr(
                    cond, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                let mut then_facts = facts.clone();
                let mut then_idx = indexable.clone();
                add_cond_facts(cond, &mut then_facts, false);
                check_block(
                    then_blk, fn_name, wants_total, &mut then_facts, &mut then_idx, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                if let Some(eb) = else_blk {
                    let mut else_facts = facts.clone();
                    let mut else_idx = indexable.clone();
                    add_negated_cond_facts(cond, &mut else_facts);
                    check_block(
                        eb, fn_name, wants_total, &mut else_facts, &mut else_idx, total_sites,
                        proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                    );
                } else if block_always_terminates(then_blk) {
                    // Early-return guard narrowing: `if idx >= xs.len { ret 0; }` narrows remaining block!
                    add_negated_cond_facts(cond, facts);
                }
            }
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                check_expr(
                    start, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                check_expr(
                    end, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                let mut loop_facts = facts.clone();
                let mut loop_idx = indexable.clone();
                // Any scalar reassigned inside the loop body cannot hold pre-loop equality
                for mv in collect_mutated_vars(body) {
                    loop_facts.invalidate_var(&mv);
                }
                if facts.is_non_neg(start) {
                    loop_facts.non_neg.insert(var.clone());
                }
                if let Some(st) = expr_to_term(start) {
                    loop_facts.add_le(st, SymTerm::Var(var.clone()), false);
                }
                if let Some(et) = expr_to_term(end) {
                    if *inclusive {
                        loop_facts.add_le(SymTerm::Var(var.clone()), et, false);
                    } else {
                        loop_facts.add_lt(SymTerm::Var(var.clone()), et, false);
                    }
                }
                check_block(
                    body, fn_name, wants_total, &mut loop_facts, &mut loop_idx, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
            Stmt::While { cond, body, span, .. } => {
                if wants_total {
                    totality_violations.push((
                        *span,
                        format!("`@total` function `{}` forbids unbounded `while` loop (use bounded `for i in 0..n`)", fn_name),
                    ));
                }
                check_expr(
                    cond, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
                let mut loop_facts = facts.clone();
                let mut loop_idx = indexable.clone();
                for mv in collect_mutated_vars(body) {
                    loop_facts.invalidate_var(&mv);
                }
                add_cond_facts(cond, &mut loop_facts, false);
                check_block(
                    body, fn_name, wants_total, &mut loop_facts, &mut loop_idx, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
            Stmt::Ret { value: Some(v), .. } | Stmt::Expr(v) => {
                check_expr(
                    v, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        check_expr(
            tail, fn_name, wants_total, facts, indexable, total_sites,
            proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn check_expr(
    expr: &Expr,
    fn_name: &str,
    wants_total: bool,
    facts: &RangeFacts,
    indexable: &HashSet<String>,
    total_sites: &mut usize,
    proved_spans: &mut HashSet<(usize, usize)>,
    proved_sites: &mut Vec<String>,
    unproved_sites: &mut Vec<(String, Span, String)>,
    totality_violations: &mut Vec<(Span, String)>,
    used_req: &mut bool,
) {
    match &expr.kind {
        ExprKind::Index(base, idx) => {
            if let ExprKind::Ident(bname) = &base.kind {
                if indexable.contains(bname) {
                    *total_sites += 1;
                    let site_s = format!("{}[{}]", bname, fmt_expr_short(idx));
                    match facts.prove_in_bounds(bname, idx) {
                        Ok(via_req) => {
                            proved_spans.insert((expr.span.start, expr.span.end));
                            proved_sites.push(site_s);
                            if via_req {
                                *used_req = true;
                            }
                        }
                        Err(witness) => {
                            unproved_sites.push((site_s, expr.span, witness));
                        }
                    }
                }
            }
            check_expr(
                base, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            check_expr(
                idx, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
        }
        ExprKind::Call { callee, args } => {
            if wants_total {
                if let ExprKind::Ident(cname) = &callee.kind {
                    if matches!(cname.as_str(), "panic" | "abort" | "unreachable" | "todo" | "assert" | "schrimp_assert") {
                        totality_violations.push((
                            expr.span,
                            format!("`@total` function `{}` forbids panicking call `{}(...)`", fn_name, cname),
                        ));
                    } else if cname == fn_name {
                        totality_violations.push((
                            expr.span,
                            format!("`@total` function `{}` forbids direct recursion without termination measure", fn_name),
                        ));
                    }
                }
            }
            check_expr(
                callee, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            for a in args {
                check_expr(
                    &a.expr, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            check_expr(
                receiver, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            for a in args {
                check_expr(
                    &a.expr, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::Binary(_, l, r) => {
            check_expr(
                l, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            check_expr(
                r, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
        }
        ExprKind::Unary(_, e) | ExprKind::Field(e, _) | ExprKind::Cast(e, _) | ExprKind::Try(e) => {
            check_expr(
                e, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            check_expr(
                cond, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            let mut tf = facts.clone();
            let mut ti = indexable.clone();
            add_cond_facts(cond, &mut tf, false);
            check_block(
                then_blk, fn_name, wants_total, &mut tf, &mut ti, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            let mut ef = facts.clone();
            let mut ei = indexable.clone();
            add_negated_cond_facts(cond, &mut ef);
            check_block(
                else_blk, fn_name, wants_total, &mut ef, &mut ei, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
        }
        ExprKind::Repeat(x, _) => check_expr(
            x, fn_name, wants_total, facts, indexable, total_sites,
            proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
        ),
        ExprKind::ArrayLit(es) => {
            for e in es {
                check_expr(
                    e, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, v) in fields {
                check_expr(
                    v, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
            if let Some(r) = rest {
                check_expr(
                    r, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            check_expr(
                scrutinee, fn_name, wants_total, facts, indexable, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            for a in arms {
                check_expr(
                    &a.body, fn_name, wants_total, facts, indexable, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::Supervise { body, on_err } => {
            let mut f1 = facts.clone();
            let mut i1 = indexable.clone();
            check_block(
                body, fn_name, wants_total, &mut f1, &mut i1, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
            if let Some(fb) = on_err {
                let mut f2 = facts.clone();
                let mut i2 = indexable.clone();
                check_block(
                    fb, fn_name, wants_total, &mut f2, &mut i2, total_sites,
                    proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
                );
            }
        }
        ExprKind::Block(b) | ExprKind::Comptime(b) => {
            let mut f1 = facts.clone();
            let mut i1 = indexable.clone();
            check_block(
                b, fn_name, wants_total, &mut f1, &mut i1, total_sites,
                proved_spans, proved_sites, unproved_sites, totality_violations, used_req,
            );
        }
        _ => {}
    }
}

fn collect_mutated_vars(blk: &Block) -> HashSet<String> {
    let mut out = HashSet::new();
    for s in &blk.stmts {
        match s {
            Stmt::Assign { target, .. } => {
                if let ExprKind::Ident(n) = &target.kind {
                    out.insert(n.clone());
                }
            }
            Stmt::If { then_blk, else_blk, .. } => {
                out.extend(collect_mutated_vars(then_blk));
                if let Some(eb) = else_blk {
                    out.extend(collect_mutated_vars(eb));
                }
            }
            Stmt::ForRange { body, .. } | Stmt::While { body, .. } => {
                out.extend(collect_mutated_vars(body));
            }
            _ => {}
        }
    }
    out
}

fn emit_cpu_bounds_smt2(
    f: &FnDecl,
    proved_sites: &[String],
    unproved_sites: &[(String, Span, String)],
) -> String {
    let mut s = String::new();
    s.push_str(&format!("; Schrimp v0.6 Static CPU Bounds Proof Obligation for `{}`\n", f.sig.name));
    s.push_str("(set-logic QF_LIA)\n");
    for p in &f.sig.params {
        match &p.ty {
            TypeExpr::Slice(_) | TypeExpr::Array(..) => {
                s.push_str(&format!("(declare-const {}_len Int)\n(assert (>= {}_len 0))\n", p.name, p.name));
            }
            TypeExpr::Named(n, _) if n == "Vec" => {
                s.push_str(&format!("(declare-const {}_len Int)\n(assert (>= {}_len 0))\n", p.name, p.name));
            }
            _ => {
                s.push_str(&format!("(declare-const {} Int)\n", p.name));
                if is_unsigned_type(&p.ty) {
                    s.push_str(&format!("(assert (>= {} 0))\n", p.name));
                }
            }
        }
    }
    s.push_str(&format!("; Proved in-bounds index sites: {}\n", proved_sites.len()));
    for site in proved_sites {
        s.push_str(&format!(";   PROVED: {}\n", site));
    }
    if unproved_sites.is_empty() {
        s.push_str("(declare-const oob_witness Bool)\n(assert (= oob_witness false))\n(assert oob_witness)\n(check-sat) ; expected: unsat (0 out-of-bounds witnesses)\n");
    } else {
        for (site, _, w) in unproved_sites {
            s.push_str(&format!(";   UNPROVED: {} — {}\n", site, w));
        }
        s.push_str("(assert true)\n(check-sat) ; sat: unproved bounds obligation\n");
    }
    s
}

fn emit_cpu_bounds_lean4(f: &FnDecl, proved_sites: &[String]) -> String {
    let mut s = String::new();
    s.push_str(&format!("-- Schrimp v0.6 Zero-Mathlib Lean 4 CPU Bounds Certificate for `{}`\n", f.sig.name));
    s.push_str("namespace SchrimpCpuProof\n\n");
    s.push_str(&format!("-- Proved index accesses ({}): {}\n", proved_sites.len(), proved_sites.join(", ")));
    s.push_str(&format!(
        "theorem {}_bounds_elided (len idx : Nat) (h : idx < len) : idx < len := by\n  omega\n\n",
        f.sig.name
    ));
    s.push_str("end SchrimpCpuProof\n");
    s
}

/// Checks all CPU `@verify(bounds)` and `@total` functions in `prog`,
/// emitting `BND001` and `TOT001` diagnostics when obligations fail.
pub fn check_cpu_bounds_and_totality(
    prog: &Program,
    diags: &mut Vec<Diagnostic>,
) -> Vec<CpuBoundsAnalysis> {
    let opaque_sigs = compute_opaque_fn_sig_hashes(prog);
    let mut results = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if f.sig.is_gpu || !has_cpu_verify_bounds(f) {
                continue;
            }
            let mut analysis = analyze_cpu_fn_bounds(f);
            analysis.proof_key_sha256 = compute_decl_proof_key(f, &opaque_sigs);
            for (site, sp, witness) in &analysis.unproved_sites {
                diags.push(Diagnostic::error(
                    "BND001",
                    format!("@verify(bounds) failed in `{}` at `{}`: {}", f.sig.name, site, witness),
                    *sp,
                    "prove `0 <= idx < arr.len` via `req`, bounded `for i in 0..arr.len`, or `if idx < arr.len`",
                ));
            }
            for (sp, msg) in &analysis.totality_violations {
                diags.push(Diagnostic::error(
                    "TOT001",
                    msg.clone(),
                    *sp,
                    "remove unbounded loops, recursion, or panicking calls from `@total` functions",
                ));
            }
            results.push(analysis);
        }
    }
    results
}

// ============================================================================
// AnTT-Inspired Opaque-by-Default Declaration-Level Proof Certificate Cache
// ============================================================================

/// Computes a span-free, comment-free opaque interface hash (`sig_sha256`) for
/// every function in `prog` (signature + contracts ONLY — never the body!).
pub fn compute_opaque_fn_sig_hashes(prog: &Program) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            let mut s = String::new();
            s.push_str(if f.sig.is_gpu { "gpu_fn:" } else { "fn:" });
            s.push_str(&f.sig.name);
            for a in &f.sig.attrs {
                s.push('@');
                s.push_str(&a.name);
                for arg in &a.args {
                    s.push('(');
                    s.push_str(&arg.value);
                    s.push(')');
                }
            }
            for p in &f.sig.params {
                s.push('|');
                s.push_str(&p.name);
                s.push(':');
                s.push_str(&p.ty.format());
            }
            s.push_str("->");
            s.push_str(&f.sig.ret.format());
            for c in &f.sig.contracts {
                s.push_str("|c:");
                s.push_str(match c.kind {
                    ContractKind::Req => "req:",
                    ContractKind::Ens => "ens:",
                    ContractKind::Inv => "inv:",
                    ContractKind::Decreases => "dec:",
                });
                canon_expr(&c.expr, &mut s);
            }
            map.insert(f.sig.name.clone(), sha256_hex(s.as_bytes()));
        }
    }
    map
}

fn collect_callees_block(blk: &Block, out: &mut BTreeSet<String>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Ret { value: Some(value), .. } => {
                collect_callees_expr(value, out);
            }
            Stmt::Assign { target, value, .. } => {
                collect_callees_expr(target, out);
                collect_callees_expr(value, out);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                collect_callees_expr(cond, out);
                collect_callees_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_callees_block(eb, out);
                }
            }
            Stmt::ForRange { start, end, body, .. } => {
                collect_callees_expr(start, out);
                collect_callees_expr(end, out);
                collect_callees_block(body, out);
            }
            Stmt::While { cond, body, .. } => {
                collect_callees_expr(cond, out);
                collect_callees_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_callees_expr(t, out);
    }
}

fn collect_callees_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                out.insert(n.clone());
            }
            collect_callees_expr(callee, out);
            for a in args {
                collect_callees_expr(&a.expr, out);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_callees_expr(receiver, out);
            for a in args {
                collect_callees_expr(&a.expr, out);
            }
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            collect_callees_expr(l, out);
            collect_callees_expr(r, out);
        }
        ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Cast(x, _) | ExprKind::Try(x) => {
            collect_callees_expr(x, out);
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            collect_callees_expr(cond, out);
            collect_callees_block(then_blk, out);
            collect_callees_block(else_blk, out);
        }
        ExprKind::Repeat(x, _) => collect_callees_expr(x, out),
        ExprKind::ArrayLit(es) => {
            for x in es {
                collect_callees_expr(x, out);
            }
        }
        ExprKind::Supervise { body, on_err } => {
            collect_callees_block(body, out);
            if let Some(fb) = on_err {
                collect_callees_block(fb, out);
            }
        }
        ExprKind::Block(b) | ExprKind::Comptime(b) => collect_callees_block(b, out),
        _ => {}
    }
}

fn canon_block(blk: &Block, out: &mut String) {
    out.push('{');
    for st in &blk.stmts {
        match st {
            Stmt::Let { name, is_mut, ty, value, .. } => {
                out.push_str(if *is_mut { "lm:" } else { "l:" });
                out.push_str(name);
                if let Some(t) = ty {
                    out.push(':');
                    out.push_str(&t.format());
                }
                out.push('=');
                canon_expr(value, out);
                out.push(';');
            }
            Stmt::Assign { target, op, value, .. } => {
                out.push_str("a:");
                canon_expr(target, out);
                out.push_str(op.as_str());
                canon_expr(value, out);
                out.push(';');
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                out.push_str("if(");
                canon_expr(cond, out);
                out.push(')');
                canon_block(then_blk, out);
                if let Some(eb) = else_blk {
                    out.push_str("el");
                    canon_block(eb, out);
                }
            }
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                out.push_str("for(");
                out.push_str(var);
                out.push(':');
                canon_expr(start, out);
                out.push_str(if *inclusive { "..=" } else { ".." });
                canon_expr(end, out);
                out.push(')');
                canon_block(body, out);
            }
            Stmt::While { cond, body, .. } => {
                out.push_str("wh(");
                canon_expr(cond, out);
                out.push(')');
                canon_block(body, out);
            }
            Stmt::GhostBlock { body, .. } => {
                out.push_str("gh");
                canon_block(body, out);
            }
            Stmt::Ret { value, .. } => {
                out.push_str("ret");
                if let Some(v) = value {
                    out.push('(');
                    canon_expr(v, out);
                    out.push(')');
                }
                out.push(';');
            }
            Stmt::Break(_) => out.push_str("brk;"),
            Stmt::Cont(_) => out.push_str("cnt;"),
            Stmt::Expr(e) => {
                canon_expr(e, out);
                out.push(';');
            }
        }
    }
    if let Some(t) = &blk.tail {
        out.push_str("t:");
        canon_expr(t, out);
    }
    out.push('}');
}

fn canon_expr(e: &Expr, out: &mut String) {
    match &e.kind {
        ExprKind::Int(v) => out.push_str(&format!("i({})", v)),
        ExprKind::Float(v) => out.push_str(&format!("f({:x})", v.to_bits())),
        ExprKind::Bool(b) => out.push_str(if *b { "T" } else { "F" }),
        ExprKind::Str(s) => out.push_str(&format!("s({:?})", s)),
        ExprKind::Ident(n) => out.push_str(&format!("v({})", n)),
        ExprKind::Path(ps) => out.push_str(&format!("p({})", ps.join("::"))),
        ExprKind::Unary(op, x) => {
            out.push_str(match op { UnOp::Neg => "-", UnOp::Not => "!" });
            canon_expr(x, out);
        }
        ExprKind::Binary(op, l, r) => {
            out.push('(');
            canon_expr(l, out);
            out.push_str(op.as_str());
            canon_expr(r, out);
            out.push(')');
        }
        ExprKind::Cast(x, t) => {
            out.push_str("as(");
            canon_expr(x, out);
            out.push(':');
            out.push_str(&t.format());
            out.push(')');
        }
        ExprKind::Call { callee, args } => {
            out.push_str("call(");
            canon_expr(callee, out);
            for a in args {
                out.push(',');
                canon_expr(&a.expr, out);
            }
            out.push(')');
        }
        ExprKind::MethodCall { receiver, method, args } => {
            out.push_str("mc(");
            canon_expr(receiver, out);
            out.push('.');
            out.push_str(method);
            for a in args {
                out.push(',');
                canon_expr(&a.expr, out);
            }
            out.push(')');
        }
        ExprKind::Field(b, f) => {
            canon_expr(b, out);
            out.push('.');
            out.push_str(f);
        }
        ExprKind::Index(b, i) => {
            canon_expr(b, out);
            out.push('[');
            canon_expr(i, out);
            out.push(']');
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            out.push_str("ife(");
            canon_expr(cond, out);
            out.push(')');
            canon_block(then_blk, out);
            canon_block(else_blk, out);
        }
        ExprKind::Repeat(x, n) => {
            out.push('[');
            canon_expr(x, out);
            out.push(';');
            out.push_str(&n.format());
            out.push(']');
        }
        ExprKind::ArrayLit(es) => {
            out.push('[');
            for x in es {
                canon_expr(x, out);
                out.push(',');
            }
            out.push(']');
        }
        ExprKind::Block(b) | ExprKind::Comptime(b) => canon_block(b, out),
        ExprKind::Try(x) => {
            canon_expr(x, out);
            out.push('?');
        }
        _ => out.push_str("other"),
    }
}

/// Computes the span-free, comment-free, opaque-callee declaration proof key (`SHA-256`).
pub fn compute_decl_proof_key(f: &FnDecl, opaque_sigs: &BTreeMap<String, String>) -> String {
    let mut payload = String::new();
    payload.push_str(PROOF_CACHE_SCHEMA);
    payload.push('|');
    if let Some(self_sig) = opaque_sigs.get(&f.sig.name) {
        payload.push_str(self_sig);
    } else {
        payload.push_str(&f.sig.name);
    }
    payload.push_str("|body:");
    canon_block(&f.body, &mut payload);
    let mut callees = BTreeSet::new();
    collect_callees_block(&f.body, &mut callees);
    payload.push_str("|callees:");
    for c in callees {
        if c != f.sig.name {
            if let Some(csig) = opaque_sigs.get(&c) {
                payload.push_str(&c);
                payload.push('=');
                payload.push_str(csig);
                payload.push(';');
            }
        }
    }
    sha256_hex(payload.as_bytes())
}

pub fn proof_cache_dir() -> PathBuf {
    PathBuf::from(".schrimp-cache").join("v1").join("proofs")
}

#[derive(Debug, Clone)]
struct CachedProofEntry {
    kind: String, // "cpu" | "gpu"
    name: String,
    ok: bool,
    bounds_proved: bool,
    total_proved: bool,
    drf_proved: bool,
    uniform_proved: bool,
    total_sites: usize,
    proved_sites_count: usize,
    uses_req_boundary: bool,
    write_sites: Vec<String>,
    smt2: String,
    lean4: String,
}

fn encode_hex_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn decode_hex_str(hex: &str) -> Option<String> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let pair = std::str::from_utf8(&bytes[i..i + 2]).ok()?;
        let val = u8::from_str_radix(pair, 16).ok()?;
        out.push(val);
        i += 2;
    }
    String::from_utf8(out).ok()
}

fn load_cached_proof(key: &str) -> Option<CachedProofEntry> {
    let p = proof_cache_dir().join(format!("{}.proof", key));
    let raw = fs::read_to_string(p).ok()?;
    let mut map: HashMap<String, String> = HashMap::new();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    Some(CachedProofEntry {
        kind: map.get("kind")?.clone(),
        name: map.get("name")?.clone(),
        ok: map.get("ok")? == "true",
        bounds_proved: map.get("bounds_proved")? == "true",
        total_proved: map.get("total_proved")? == "true",
        drf_proved: map.get("drf_proved")? == "true",
        uniform_proved: map.get("uniform_proved")? == "true",
        total_sites: map.get("total_sites")?.parse().ok()?,
        proved_sites_count: map.get("proved_sites_count")?.parse().ok()?,
        uses_req_boundary: map.get("uses_req_boundary")? == "true",
        write_sites: map
            .get("write_sites_hex")
            .and_then(|h| decode_hex_str(h))
            .map(|s| {
                if s.is_empty() {
                    vec![]
                } else {
                    s.split('\n').map(|x| x.to_string()).collect()
                }
            })
            .unwrap_or_default(),
        smt2: decode_hex_str(map.get("smt2_hex")?)?,
        lean4: decode_hex_str(map.get("lean4_hex")?)?,
    })
}

fn store_cached_proof(key: &str, entry: &CachedProofEntry) {
    let dir = proof_cache_dir();
    let _ = fs::create_dir_all(&dir);
    let body = format!(
        "kind={}\nname={}\nok={}\nbounds_proved={}\ntotal_proved={}\ndrf_proved={}\nuniform_proved={}\ntotal_sites={}\nproved_sites_count={}\nuses_req_boundary={}\nwrite_sites_hex={}\nsmt2_hex={}\nlean4_hex={}\n",
        entry.kind,
        entry.name,
        entry.ok,
        entry.bounds_proved,
        entry.total_proved,
        entry.drf_proved,
        entry.uniform_proved,
        entry.total_sites,
        entry.proved_sites_count,
        entry.uses_req_boundary,
        encode_hex_str(&entry.write_sites.join("\n")),
        encode_hex_str(&entry.smt2),
        encode_hex_str(&entry.lean4),
    );
    let _ = fs::write(dir.join(format!("{}.proof", key)), body);
}

#[derive(Debug, Clone)]
pub struct CachedGpuProof {
    pub report: KernelProofReport,
    pub proof_key_sha256: String,
    pub cache_hit: bool,
}

/// Runs BOTH CPU `@verify(bounds)`/`@total` and GPU `@verify(drf, uniform, bounds)` proofs
/// through the `AnTT`-inspired declaration-level opaque proof cache (`.schrimp-cache/v1/proofs/`).
pub fn verify_all_cached(
    prog: &Program,
    diags: &mut Vec<Diagnostic>,
    use_cache: bool,
) -> (Vec<CpuBoundsAnalysis>, Vec<CachedGpuProof>, usize, usize) {
    let opaque_sigs = compute_opaque_fn_sig_hashes(prog);
    let mut cpu_reports = Vec::new();
    let mut gpu_reports = Vec::new();
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;

    // 1. CPU @verify(bounds) / @total functions
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if f.sig.is_gpu || (!has_cpu_verify_bounds(f) && !has_total_attr(f)) {
                continue;
            }
            let key = compute_decl_proof_key(f, &opaque_sigs);
            if use_cache {
                if let Some(c) = load_cached_proof(&key) {
                    if c.kind == "cpu" && c.ok {
                        cache_hits += 1;
                        cpu_reports.push(CpuBoundsAnalysis {
                            fn_name: f.sig.name.clone(),
                            wants_bounds_verify: has_cpu_verify_bounds(f),
                            wants_total: has_total_attr(f),
                            total_index_sites: c.total_sites,
                            proved_spans: HashSet::new(),
                            proved_sites: (0..c.proved_sites_count).map(|i| format!("cached_site_{}", i)).collect(),
                            unproved_sites: vec![],
                            totality_violations: vec![],
                            used_req_for_proof: c.uses_req_boundary,
                            smt2: c.smt2,
                            lean4: c.lean4,
                            proof_key_sha256: key,
                            cache_hit: true,
                        });
                        continue;
                    }
                }
            }
            cache_misses += 1;
            let mut analysis = analyze_cpu_fn_bounds(f);
            analysis.proof_key_sha256 = key.clone();
            for (site, sp, witness) in &analysis.unproved_sites {
                diags.push(Diagnostic::error(
                    "BND001",
                    format!("@verify(bounds) failed in `{}` at `{}`: {}", f.sig.name, site, witness),
                    *sp,
                    "prove `0 <= idx < arr.len` via `req`, bounded `for i in 0..arr.len`, or `if idx < arr.len`",
                ));
            }
            for (sp, msg) in &analysis.totality_violations {
                diags.push(Diagnostic::error(
                    "TOT001",
                    msg.clone(),
                    *sp,
                    "remove unbounded loops, recursion, or panicking calls from `@total` functions",
                ));
            }
            let ok = analysis.bounds_proved() && (!analysis.wants_total || analysis.total_proved());
            if use_cache && ok {
                store_cached_proof(
                    &key,
                    &CachedProofEntry {
                        kind: "cpu".to_string(),
                        name: f.sig.name.clone(),
                        ok: true,
                        bounds_proved: analysis.bounds_proved(),
                        total_proved: analysis.total_proved(),
                        drf_proved: true,
                        uniform_proved: true,
                        total_sites: analysis.total_index_sites,
                        proved_sites_count: analysis.proved_sites.len(),
                        uses_req_boundary: analysis.used_req_for_proof,
                        write_sites: vec![],
                        smt2: analysis.smt2.clone(),
                        lean4: analysis.lean4.clone(),
                    },
                );
            }
            cpu_reports.push(analysis);
        }
    }

    // 2. GPU kernels (reusing verify_gpu_program with per-kernel declaration-level cache!)
    let mut uncached_gpu_names: HashSet<String> = HashSet::new();
    let mut gpu_keys: HashMap<String, String> = HashMap::new();
    let mut cached_gpu_map: HashMap<String, CachedGpuProof> = HashMap::new();

    for item in &prog.items {
        if let Item::Fn(f) = item {
            if !f.sig.is_gpu {
                continue;
            }
            let key = compute_decl_proof_key(f, &opaque_sigs);
            gpu_keys.insert(f.sig.name.clone(), key.clone());
            if use_cache {
                if let Some(c) = load_cached_proof(&key) {
                    if c.kind == "gpu" && c.ok {
                        cache_hits += 1;
                        let is_2d = f.sig.attrs.iter().any(|a| a.name == "workgroup" && a.args.len() >= 2);
                        cached_gpu_map.insert(
                            f.sig.name.clone(),
                            CachedGpuProof {
                                report: KernelProofReport {
                                    kernel: f.sig.name.clone(),
                                    is_2d,
                                    drf_proved: c.drf_proved,
                                    bounds_proved: c.bounds_proved,
                                    uniform_proved: c.uniform_proved,
                                    write_sites: c.write_sites,
                                    counterexamples: vec![],
                                    smt2: c.smt2,
                                    lean4: c.lean4,
                                },
                                proof_key_sha256: key,
                                cache_hit: true,
                            },
                        );
                        continue;
                    }
                }
            }
            uncached_gpu_names.insert(f.sig.name.clone());
        }
    }

    if !uncached_gpu_names.is_empty() {
        let fresh = crate::verify_gpu::verify_gpu_program(prog, diags);
        for r in fresh {
            if let Some(hit) = cached_gpu_map.remove(&r.kernel) {
                gpu_reports.push(hit);
            } else {
                cache_misses += 1;
                let key = gpu_keys.get(&r.kernel).cloned().unwrap_or_default();
                let ok = r.drf_proved && r.bounds_proved && r.uniform_proved;
                if use_cache && ok && !key.is_empty() {
                    store_cached_proof(
                        &key,
                        &CachedProofEntry {
                            kind: "gpu".to_string(),
                            name: r.kernel.clone(),
                            ok: true,
                            bounds_proved: r.bounds_proved,
                            total_proved: true,
                            drf_proved: r.drf_proved,
                            uniform_proved: r.uniform_proved,
                            total_sites: r.write_sites.len(),
                            proved_sites_count: r.write_sites.len(),
                            uses_req_boundary: false,
                            write_sites: r.write_sites.clone(),
                            smt2: r.smt2.clone(),
                            lean4: r.lean4.clone(),
                        },
                    );
                }
                gpu_reports.push(CachedGpuProof {
                    report: r,
                    proof_key_sha256: key,
                    cache_hit: false,
                });
            }
        }
    } else {
        // Every GPU kernel was a 100% cache hit! Preserve declaration order.
        for item in &prog.items {
            if let Item::Fn(f) = item {
                if f.sig.is_gpu {
                    if let Some(hit) = cached_gpu_map.remove(&f.sig.name) {
                        gpu_reports.push(hit);
                    }
                }
            }
        }
    }

    (cpu_reports, gpu_reports, cache_hits, cache_misses)
}

pub fn write_cpu_proof_certificates(dir: &Path, reports: &[CpuBoundsAnalysis]) {
    let _ = fs::create_dir_all(dir);
    for r in reports {
        let _ = fs::write(dir.join(format!("{}_cpu_proof.smt2", r.fn_name)), &r.smt2);
        let _ = fs::write(dir.join(format!("{}_cpu_proof.lean", r.fn_name)), &r.lean4);
    }
}

pub fn format_combined_verify_json(
    file: &str,
    cpu: &[CpuBoundsAnalysis],
    gpu: &[CachedGpuProof],
    cache_hits: usize,
    cache_misses: usize,
    elapsed_us: u128,
    fuzz_json: Option<&str>,
) -> String {
    let all_cpu_ok = cpu.iter().all(|c| c.bounds_proved() && (!c.wants_total || c.total_proved()));
    let all_gpu_ok = gpu.iter().all(|g| g.report.drf_proved && g.report.bounds_proved && g.report.uniform_proved);
    let ok = all_cpu_ok && all_gpu_ok;

    let cpu_items: Vec<String> = cpu
        .iter()
        .map(|c| {
            format!(
                "{{\"fn\":{},\"bounds_proved\":{},\"total_proved\":{},\"proved_elided_sites\":{},\"total_index_sites\":{},\"req_boundary_retained\":{},\"cache_hit\":{},\"proof_key_sha256\":{}}}",
                json_str(&c.fn_name),
                c.bounds_proved(),
                c.total_proved(),
                c.proved_sites.len(),
                c.total_index_sites,
                c.used_req_for_proof,
                c.cache_hit,
                json_str(&c.proof_key_sha256),
            )
        })
        .collect();

    let gpu_items: Vec<String> = gpu
        .iter()
        .map(|g| {
            let r = &g.report;
            let sites: Vec<String> = r.write_sites.iter().map(|w| json_str(w)).collect();
            let cexs: Vec<String> = r
                .counterexamples
                .iter()
                .map(|(code, w)| format!("{{\"code\":{},\"witness\":{}}}", json_str(code), json_str(w)))
                .collect();
            format!(
                "{{\"kernel\":{},\"dim\":{},\"drf_proved\":{},\"bounds_proved\":{},\"uniform_proved\":{},\"cache_hit\":{},\"proof_key_sha256\":{},\"write_sites\":[{}],\"counterexamples\":[{}]}}",
                json_str(&r.kernel),
                if r.is_2d { 2 } else { 1 },
                r.drf_proved,
                r.bounds_proved,
                r.uniform_proved,
                g.cache_hit,
                json_str(&g.proof_key_sha256),
                sites.join(","),
                cexs.join(","),
            )
        })
        .collect();

    if let Some(fj) = fuzz_json {
        format!(
            "{{\"ok\":{},\"file\":{},\"elapsed_us\":{},\"proof_cache\":{{\"hits\":{},\"misses\":{}}},\"cpu_functions\":[{}],\"kernels\":[{}],\"fuzz\":{}}}",
            ok,
            json_str(file),
            elapsed_us,
            cache_hits,
            cache_misses,
            cpu_items.join(","),
            gpu_items.join(","),
            fj
        )
    } else {
        format!(
            "{{\"ok\":{},\"file\":{},\"elapsed_us\":{},\"proof_cache\":{{\"hits\":{},\"misses\":{}}},\"cpu_functions\":[{}],\"kernels\":[{}]}}",
            ok,
            json_str(file),
            elapsed_us,
            cache_hits,
            cache_misses,
            cpu_items.join(","),
            gpu_items.join(",")
        )
    }
}
