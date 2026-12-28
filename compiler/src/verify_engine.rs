//! Schrimp v0.7 Parallel Verification Engine, Sound Read-Trace Proof Cache v2,
//! Diagnostic Emitter, and Interactive AI Proof-Goal Oracle (`smp query goals`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::*;
use crate::fmt::{FmtMode, pattern_text};
use crate::sha256::sha256_hex;
use crate::sources::Sources;
use crate::span::{Diagnostic, Span, json_str};
use crate::verify_gpu::{KernelProofReport, verify_gpu_program};
use crate::verify_ir::{
    FnVerificationReport, ProgramIndex, fn_needs_verification, verify_cpu_fn,
};
use crate::verify_smt::{SmtStatus, SolverBackend};

pub const PROOF_CACHE_V2_SCHEMA: &str = concat!("schrimp-proof-cache-v2:", env!("CARGO_PKG_VERSION"), "+2");

#[derive(Debug, Clone)]
pub struct CachedGpuProofV2 {
    pub report: KernelProofReport,
    pub proof_key_sha256: String,
    pub cache_hit: bool,
}

#[derive(Debug, Clone)]
pub struct ModuleVerifyReport {
    pub cpu_reports: Vec<FnVerificationReport>,
    pub gpu_reports: Vec<CachedGpuProofV2>,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub parallel_workers: usize,
    pub elapsed_us: u128,
}

impl ModuleVerifyReport {
    pub fn all_ok(&self) -> bool {
        let cpu_ok = self.cpu_reports.iter().all(|c| c.all_proved());
        let gpu_ok = self
            .gpu_reports
            .iter()
            .all(|g| g.report.drf_proved && g.report.bounds_proved && g.report.uniform_proved);
        cpu_ok && gpu_ok
    }
}

// ============================================================================
// 1. Read-Trace Content-Addressed Proof Key (Fixes Rattle's Stale Cache Hazard!)
// ============================================================================

/// Computes opaque interface SHA-256 for every function, struct, and const in a program.
/// ONLY interfaces (attrs, param modes/types, ret, req/ens/inv/decreases, struct fields &
/// invariants, enum payloads, const values) enter these hashes, not function bodies. What a proof uses
/// of a body is in there as a fact about the function: pure, may diverge, recursive with whom.
pub struct ReadTraceIndex {
    pub fn_sig_hashes: HashMap<String, String>,
    pub struct_hashes: HashMap<String, String>,
    pub const_hashes: HashMap<String, String>,
    enum_hashes: HashMap<String, String>,
    /// The names that an interface mentions: their meaning is part of its meaning.
    refs: HashMap<String, BTreeSet<String>>,
    files: Arc<Sources>,
}

impl ReadTraceIndex {
    pub fn build(prog: &Program) -> Self {
        let mut fn_sig_hashes = HashMap::new();
        let mut struct_hashes = HashMap::new();
        let mut const_hashes = HashMap::new();
        let mut enum_hashes = HashMap::new();
        let mut refs: HashMap<String, BTreeSet<String>> = HashMap::new();
        let idx = ProgramIndex::build(prog);
        let files = Some(prog.files.as_ref());

        for item in &prog.items {
            let mut names = BTreeSet::new();
            match item {
                Item::Fn(f) => {
                    let n = &f.sig.name;
                    let mut cycle: Vec<&str> = idx.fns.keys().map(String::as_str).filter(|k| idx.same_scc(n, k)).collect();
                    cycle.sort_unstable();
                    let sig = format!(
                        "{}|pure:{}|diverges:{}|cycle:{}",
                        canon_fn_sig(&f.sig, files),
                        idx.pure_fns.contains(n),
                        idx.diverges.contains(n),
                        cycle.join(",")
                    );
                    fn_sig_hashes.insert(n.clone(), sha256_hex(sig.as_bytes()));
                    collect_refs_sig(&f.sig, &mut names);
                    refs.insert(n.clone(), names);
                }
                Item::Enum(e) => {
                    let mut ec = format!("enum:{}:", e.name);
                    for v in &e.variants {
                        ec.push_str(&v.name);
                        if let Some(t) = &v.payload {
                            ec.push_str(&format!("({})", t.format()));
                            collect_type_refs(t, &mut names);
                        }
                        ec.push(';');
                    }
                    enum_hashes.insert(e.name.clone(), sha256_hex(ec.as_bytes()));
                    refs.insert(e.name.clone(), names);
                }
                Item::Struct(s) => {
                    let mut sc = format!("struct:{}:", s.name);
                    for fld in &s.fields {
                        sc.push_str(&fld.name);
                        sc.push(':');
                        sc.push_str(&fld.ty.format());
                        sc.push(';');
                        collect_type_refs(&fld.ty, &mut names);
                    }
                    for inv in &s.invariants {
                        sc.push_str("inv:");
                        canon_expr(&inv.expr, files, &mut sc);
                        sc.push(';');
                        collect_refs_expr(&inv.expr, &mut names);
                    }
                    struct_hashes.insert(s.name.clone(), sha256_hex(sc.as_bytes()));
                    refs.insert(s.name.clone(), names);
                }
                Item::Const(c) => {
                    let mut cc = format!("const:{}:{}:", c.name, c.ty.format());
                    canon_expr(&c.value, files, &mut cc);
                    const_hashes.insert(c.name.clone(), sha256_hex(cc.as_bytes()));
                    collect_type_refs(&c.ty, &mut names);
                    collect_refs_expr(&c.value, &mut names);
                    refs.insert(c.name.clone(), names);
                }
                _ => {}
            }
        }
        Self { fn_sig_hashes, struct_hashes, const_hashes, enum_hashes, refs, files: prog.files.clone() }
    }

    /// Computes a span-free, comment-free, verifier-fingerprinted proof key for `f`
    /// incorporating the FULL read-trace of opaque callee signatures, referenced structs
    /// (including their `inv`s), and referenced `const` values!
    pub fn decl_proof_key(&self, f: &FnDecl, backend: SolverBackend) -> String {
        let files = Some(self.files.as_ref());
        let mut payload = String::with_capacity(512);
        payload.push_str(PROOF_CACHE_V2_SCHEMA);
        payload.push('|');
        payload.push_str(match backend {
            SolverBackend::Builtin => "solver:builtin",
            SolverBackend::Z3 => "solver:z3",
            SolverBackend::Both => "solver:both",
        });
        payload.push('|');
        payload.push_str(&canon_fn_sig(&f.sig, files));
        payload.push_str("|body:");
        canon_block(&f.body, files, &mut payload);

        // Everything that the body and the signature mention, and what that mentions in turn.
        let mut todo = BTreeSet::from([f.sig.name.clone()]);
        collect_refs_block(&f.body, &mut todo);
        collect_refs_sig(&f.sig, &mut todo);
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(r) = todo.pop_first() {
            if let (true, Some(more)) = (seen.insert(r.clone()), self.refs.get(&r)) {
                todo.extend(more.iter().filter(|m| !seen.contains(*m)).cloned());
            }
        }

        payload.push_str("|trace:");
        for r in seen {
            for (kind, map) in
                [("fn", &self.fn_sig_hashes), ("st", &self.struct_hashes), ("cn", &self.const_hashes), ("en", &self.enum_hashes)]
            {
                if let Some(h) = map.get(&r) {
                    payload.push_str(&format!("{}:{}={};", kind, r, h));
                }
            }
        }
        sha256_hex(payload.as_bytes())
    }
}

fn canon_fn_sig(sig: &FnSig, files: Option<&Sources>) -> String {
    let mut s = String::new();
    s.push_str(if sig.is_gpu { "gpu:" } else { "cpu:" });
    s.push_str(&sig.name);
    s.push('(');
    for p in &sig.params {
        s.push_str(p.mode.as_kw());
        s.push(':');
        s.push_str(&p.name);
        s.push(':');
        s.push_str(&p.ty.format());
        s.push(',');
    }
    s.push(')');
    s.push_str(&sig.ret.format());
    let mut attrs: Vec<String> = sig
        .attrs
        .iter()
        .map(|a| {
            let args: Vec<String> = a.args.iter().map(|x| x.value.clone()).collect();
            format!("@{}({})", a.name, args.join(","))
        })
        .collect();
    attrs.sort();
    for a in attrs {
        s.push_str(&a);
    }
    for c in &sig.contracts {
        s.push('|');
        s.push_str(c.kind.as_kw());
        s.push(':');
        canon_expr(&c.expr, files, &mut s);
        for ex in &c.extra_exprs {
            s.push(',');
            canon_expr(ex, files, &mut s);
        }
    }
    s
}

// ============================================================================
// 2. Persistent Proof Cache v2 (`.schrimp-cache/v2/proofs/<key>.proof`)
// ============================================================================

pub fn proof_cache_v2_dir() -> PathBuf {
    PathBuf::from(".schrimp-cache").join("v2").join("proofs")
}

struct CachedEntryV2 {
    kind: String,
    name: String,
    ok: bool,
    drf_proved: bool,
    bounds_proved: bool,
    uniform_proved: bool,
    total_sites: usize,
    proved_sites: usize,
    uses_req_boundary: bool,
    write_sites: Vec<String>,
    /// Persisted site witness list: `start:end:witness_id:vc_sha256:relied_on_req`
    witnesses: Vec<(usize, usize, String, String, bool)>,
    /// Persisted fast calls: `start:end:callee:vc_sha256`
    fast_calls: Vec<(usize, usize, String, String)>,
    smt2: String,
    lean4: String,
}

fn encode_hex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn decode_hex(hex: &str) -> Option<String> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let pair = std::str::from_utf8(&bytes[i..i + 2]).ok()?;
        out.push(u8::from_str_radix(pair, 16).ok()?);
        i += 2;
    }
    String::from_utf8(out).ok()
}

fn load_cached_v2(key: &str) -> Option<CachedEntryV2> {
    let raw = fs::read_to_string(proof_cache_v2_dir().join(format!("{}.proof", key))).ok()?;
    let mut m: HashMap<String, String> = HashMap::new();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            m.insert(k.to_string(), v.to_string());
        }
    }
    if m.get("schema").map(|s| s.as_str()) != Some(PROOF_CACHE_V2_SCHEMA) {
        return None;
    }
    let write_sites = m
        .get("write_sites_hex")
        .and_then(|h| decode_hex(h))
        .map(|s| if s.is_empty() { vec![] } else { s.split('\n').map(|x| x.to_string()).collect() })
        .unwrap_or_default();

    let mut witnesses = Vec::new();
    if let Some(ws) = m.get("witnesses_hex").and_then(|h| decode_hex(h)) {
        for line in ws.lines() {
            let p: Vec<&str> = line.split('|').collect();
            if p.len() == 5 {
                if let (Ok(st), Ok(en)) = (p[0].parse(), p[1].parse()) {
                    witnesses.push((st, en, p[2].to_string(), p[3].to_string(), p[4] == "true"));
                }
            }
        }
    }

    let mut fast_calls = Vec::new();
    if let Some(fc) = m.get("fast_calls_hex").and_then(|h| decode_hex(h)) {
        for line in fc.lines() {
            let p: Vec<&str> = line.split('|').collect();
            if p.len() == 4 {
                if let (Ok(st), Ok(en)) = (p[0].parse(), p[1].parse()) {
                    fast_calls.push((st, en, p[2].to_string(), p[3].to_string()));
                }
            }
        }
    }

    Some(CachedEntryV2 {
        kind: m.get("kind")?.clone(),
        name: m.get("name")?.clone(),
        ok: m.get("ok")? == "true",
        drf_proved: m.get("drf_proved")? == "true",
        bounds_proved: m.get("bounds_proved")? == "true",
        uniform_proved: m.get("uniform_proved")? == "true",
        total_sites: m.get("total_sites")?.parse().ok()?,
        proved_sites: m.get("proved_sites")?.parse().ok()?,
        uses_req_boundary: m.get("uses_req_boundary")? == "true",
        write_sites,
        witnesses,
        fast_calls,
        smt2: decode_hex(m.get("smt2_hex")?)?,
        lean4: decode_hex(m.get("lean4_hex")?)?,
    })
}

fn store_cached_v2(key: &str, e: &CachedEntryV2) {
    let dir = proof_cache_v2_dir();
    let _ = fs::create_dir_all(&dir);
    let w_str: String = e
        .witnesses
        .iter()
        .map(|(st, en, id, sha, req)| format!("{}|{}|{}|{}|{}", st, en, id, sha, req))
        .collect::<Vec<_>>()
        .join("\n");
    let fc_str: String = e
        .fast_calls
        .iter()
        .map(|(st, en, cn, sha)| format!("{}|{}|{}|{}", st, en, cn, sha))
        .collect::<Vec<_>>()
        .join("\n");
    let body = format!(
        "schema={}\nkind={}\nname={}\nok={}\ndrf_proved={}\nbounds_proved={}\nuniform_proved={}\ntotal_sites={}\nproved_sites={}\nuses_req_boundary={}\nwrite_sites_hex={}\nwitnesses_hex={}\nfast_calls_hex={}\nsmt2_hex={}\nlean4_hex={}\n",
        PROOF_CACHE_V2_SCHEMA,
        e.kind,
        e.name,
        e.ok,
        e.drf_proved,
        e.bounds_proved,
        e.uniform_proved,
        e.total_sites,
        e.proved_sites,
        e.uses_req_boundary,
        encode_hex(&e.write_sites.join("\n")),
        encode_hex(&w_str),
        encode_hex(&fc_str),
        encode_hex(&e.smt2),
        encode_hex(&e.lean4),
    );
    let _ = fs::write(dir.join(format!("{}.proof", key)), body);
}

// ============================================================================
// 3. Parallel Declaration-Level Verification Driver
// ============================================================================

/// Verifies all CPU verified/`@total`/`@lemma`/`ens` functions AND all GPU kernels
/// in parallel across CPU cores via `std::thread::scope`, with Sound Read-Trace
/// Proof Cache v2!
pub fn verify_program_v2(
    prog: &Program,
    diags: &mut Vec<Diagnostic>,
    use_cache: bool,
    backend: SolverBackend,
) -> ModuleVerifyReport {
    let t0 = std::time::Instant::now();
    let p_idx = ProgramIndex::build(prog);
    let rt_idx = ReadTraceIndex::build(prog);

    let mut cpu_decls: Vec<&FnDecl> = Vec::new();
    let mut gpu_decls: Vec<&FnDecl> = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if f.sig.is_gpu {
                gpu_decls.push(f);
            } else if fn_needs_verification(f) {
                cpu_decls.push(f);
            }
        }
    }

    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    let mut cpu_cached_map: HashMap<String, FnVerificationReport> = HashMap::new();
    let mut uncached_cpu: Vec<(&FnDecl, String)> = Vec::new();

    for f in &cpu_decls {
        let key = rt_idx.decl_proof_key(f, backend);
        if use_cache {
            if let Some(c) = load_cached_v2(&key) {
                if c.kind == "cpu" && c.ok {
                    cache_hits += 1;
                    let mut bw = BTreeMap::new();
                    for (st, en, id, sha, req) in c.witnesses {
                        bw.insert((st, en), (id, sha, req));
                    }
                    let mut fc = BTreeMap::new();
                    for (st, en, cn, sha) in c.fast_calls {
                        fc.insert((st, en), (cn, sha));
                    }
                    cpu_cached_map.insert(
                        f.sig.name.clone(),
                        FnVerificationReport {
                            fn_name: f.sig.name.clone(),
                            wants_bounds: crate::verify_ir::fn_wants_bounds(f),
                            wants_arith: crate::verify_ir::fn_wants_arith(f),
                            wants_total: crate::verify_ir::fn_wants_total(f),
                            is_lemma: crate::verify_ir::fn_is_lemma(f),
                            has_req_clauses: f.sig.contracts.iter().any(|k| k.kind == ContractKind::Req),
                            vacuous_req: false,
                            obligations: Vec::new(),
                            totality_violations: Vec::new(),
                            proved_bounds_witnesses: bw,
                            proved_fast_calls: fc,
                            used_req_for_bounds_proof: c.uses_req_boundary,
                            smt2: c.smt2,
                            lean4: c.lean4,
                            proof_key_sha256: key,
                            cache_hit: true,
                            elapsed_us: 0,
                        },
                    );
                    continue;
                }
            }
        }
        cache_misses += 1;
        uncached_cpu.push((*f, key));
    }

    // Declaration-level parallel verification via `std::thread::scope` (zero external deps!)
    let parallel_workers = if uncached_cpu.len() >= 2 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(uncached_cpu.len())
            .min(8)
    } else {
        1
    };

    let fresh_cpu: Vec<FnVerificationReport> = if parallel_workers <= 1 {
        uncached_cpu
            .iter()
            .map(|(f, key)| {
                let mut r = verify_cpu_fn(f, &p_idx, backend);
                r.proof_key_sha256 = key.clone();
                r
            })
            .collect()
    } else {
        let mut results: Vec<Option<FnVerificationReport>> = vec![None; uncached_cpu.len()];
        std::thread::scope(|s| {
            let chunk_sz = (uncached_cpu.len() + parallel_workers - 1) / parallel_workers;
            for (chunk_idx, out_chunk) in results.chunks_mut(chunk_sz).enumerate() {
                let start = chunk_idx * chunk_sz;
                let slice = &uncached_cpu[start..start + out_chunk.len()];
                let p_ref = &p_idx;
                s.spawn(move || {
                    for (local_i, (f, key)) in slice.iter().enumerate() {
                        let mut r = verify_cpu_fn(f, p_ref, backend);
                        r.proof_key_sha256 = key.clone();
                        out_chunk[local_i] = Some(r);
                    }
                });
            }
        });
        results.into_iter().flatten().collect()
    };

    // Emit diagnostics & populate proof cache v2 for newly verified CPU functions
    let mut fresh_map: HashMap<String, FnVerificationReport> = HashMap::new();
    for r in fresh_cpu {
        emit_cpu_report_diagnostics(&r, &p_idx, diags);
        if use_cache && r.all_proved() && !r.vacuous_req {
            let witnesses: Vec<(usize, usize, String, String, bool)> = r
                .proved_bounds_witnesses
                .iter()
                .map(|(&(st, en), (id, sha, req))| (st, en, id.clone(), sha.clone(), *req))
                .collect();
            let fast_calls: Vec<(usize, usize, String, String)> = r
                .proved_fast_calls
                .iter()
                .map(|(&(st, en), (cn, sha))| (st, en, cn.clone(), sha.clone()))
                .collect();
            store_cached_v2(
                &r.proof_key_sha256,
                &CachedEntryV2 {
                    kind: "cpu".to_string(),
                    name: r.fn_name.clone(),
                    ok: true,
                    drf_proved: true,
                    bounds_proved: r.bounds_proved(),
                    uniform_proved: true,
                    total_sites: r.total_index_sites(),
                    proved_sites: r.proved_index_sites(),
                    uses_req_boundary: r.used_req_for_bounds_proof,
                    write_sites: vec![],
                    witnesses,
                    fast_calls,
                    smt2: r.smt2.clone(),
                    lean4: r.lean4.clone(),
                },
            );
        }
        fresh_map.insert(r.fn_name.clone(), r);
    }

    // Reassemble CPU reports in declaration order
    let mut cpu_reports = Vec::with_capacity(cpu_decls.len());
    for f in &cpu_decls {
        if let Some(r) = cpu_cached_map.remove(&f.sig.name).or_else(|| fresh_map.remove(&f.sig.name)) {
            cpu_reports.push(r);
        }
    }

    // GPU kernels with read-trace proof cache v2
    let mut gpu_cached_map: HashMap<String, CachedGpuProofV2> = HashMap::new();
    let mut gpu_keys: HashMap<String, String> = HashMap::new();
    let mut uncached_gpu: HashSet<String> = HashSet::new();

    for f in &gpu_decls {
        let key = rt_idx.decl_proof_key(f, backend);
        gpu_keys.insert(f.sig.name.clone(), key.clone());
        if use_cache {
            if let Some(c) = load_cached_v2(&key) {
                if c.kind == "gpu" && c.ok {
                    cache_hits += 1;
                    let is_2d = f.sig.attrs.iter().any(|a| a.name == "workgroup" && a.args.len() >= 2);
                    gpu_cached_map.insert(
                        f.sig.name.clone(),
                        CachedGpuProofV2 {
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
        uncached_gpu.insert(f.sig.name.clone());
    }

    let mut gpu_reports = Vec::with_capacity(gpu_decls.len());
    if !uncached_gpu.is_empty() {
        let fresh_gpu = verify_gpu_program(prog, diags);
        for r in fresh_gpu {
            if let Some(hit) = gpu_cached_map.remove(&r.kernel) {
                gpu_reports.push(hit);
            } else {
                cache_misses += 1;
                let key = gpu_keys.get(&r.kernel).cloned().unwrap_or_default();
                let ok = r.drf_proved && r.bounds_proved && r.uniform_proved;
                if use_cache && ok && !key.is_empty() {
                    store_cached_v2(
                        &key,
                        &CachedEntryV2 {
                            kind: "gpu".to_string(),
                            name: r.kernel.clone(),
                            ok: true,
                            drf_proved: r.drf_proved,
                            bounds_proved: r.bounds_proved,
                            uniform_proved: r.uniform_proved,
                            total_sites: r.write_sites.len(),
                            proved_sites: r.write_sites.len(),
                            uses_req_boundary: false,
                            write_sites: r.write_sites.clone(),
                            witnesses: vec![],
                            fast_calls: vec![],
                            smt2: r.smt2.clone(),
                            lean4: r.lean4.clone(),
                        },
                    );
                }
                gpu_reports.push(CachedGpuProofV2 {
                    report: r,
                    proof_key_sha256: key,
                    cache_hit: false,
                });
            }
        }
    } else {
        for f in &gpu_decls {
            if let Some(hit) = gpu_cached_map.remove(&f.sig.name) {
                gpu_reports.push(hit);
            }
        }
    }

    ModuleVerifyReport {
        cpu_reports,
        gpu_reports,
        cache_hits,
        cache_misses,
        parallel_workers,
        elapsed_us: t0.elapsed().as_micros(),
    }
}

pub fn emit_cpu_report_diagnostics(r: &FnVerificationReport, idx: &ProgramIndex<'_>, diags: &mut Vec<Diagnostic>) {
    if r.vacuous_req {
        diags.push(Diagnostic::error(
            "VAC001",
            format!(
                "function `{}` has unsatisfiable (vacuous) `req` preconditions — every postcondition would be vacuously true",
                r.fn_name
            ),
            idx.fns.get(&r.fn_name).map_or(Span::new(0, 0), |f| f.sig.span),
            "check for contradictory `req` clauses (e.g. `req x > 10 && x < 5`)",
        ));
    }
    for tv in &r.totality_violations {
        diags.push(Diagnostic::error(
            "TOT001",
            tv.message.clone(),
            tv.span,
            "add `decreases <expr>` to loops/recursive calls and remove panicking calls in `@total` functions",
        ));
    }
    for ob in &r.obligations {
        match &ob.status {
            SmtStatus::Proved { .. } => {}
            SmtStatus::Falsified { counterexample, verified_model, .. } => {
                let cx_str = if counterexample.is_empty() {
                    String::new()
                } else {
                    let pairs: Vec<String> = counterexample
                        .iter()
                        .take(6)
                        .map(|(k, v)| format!("{}={}", k, v))
                        .collect();
                    format!(
                        " (counterexample{}: {})",
                        if *verified_model { "" } else { " approx" },
                        pairs.join(", ")
                    )
                };
                diags.push(Diagnostic::error(
                    &ob.code,
                    format!(
                        "verification failed in `{}` [{}] at `{}`: goal `{}` not proved{}",
                        ob.fn_name, ob.kind.as_str(), ob.expr_text, ob.goal_text, cx_str
                    ),
                    ob.span,
                    ob.hint.clone(),
                ));
            }
            SmtStatus::Unknown { reason, .. } => {
                diags.push(Diagnostic::error(
                    &ob.code,
                    format!(
                        "verification inconclusive in `{}` [{}] at `{}`: {} (goal: `{}`)",
                        ob.fn_name, ob.kind.as_str(), ob.expr_text, reason, ob.goal_text
                    ),
                    ob.span,
                    ob.hint.clone(),
                ));
            }
        }
    }
}

/// Fast strict-check hook used by `smp check`: verifies all `@verify`/`@total`/`@lemma`/`ens` CPU fns.
pub fn check_cpu_verification_v2(prog: &Program, diags: &mut Vec<Diagnostic>) {
    let p_idx = ProgramIndex::build(prog);
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if !f.sig.is_gpu && fn_needs_verification(f) {
                let r = verify_cpu_fn(f, &p_idx, SolverBackend::Builtin);
                emit_cpu_report_diagnostics(&r, &p_idx, diags);
            }
        }
    }
}

pub fn write_v2_cpu_certificates(dir: &Path, reports: &[FnVerificationReport]) {
    let _ = fs::create_dir_all(dir);
    for r in reports {
        let _ = fs::write(dir.join(format!("{}_cpu_proof.smt2", r.fn_name)), &r.smt2);
        let _ = fs::write(dir.join(format!("{}_cpu_proof.lean", r.fn_name)), &r.lean4);
    }
}

// ============================================================================
// 4. JSON Output: `smp verify` & Interactive AI Oracle `smp query goals`
// ============================================================================

pub fn format_v2_verify_json(
    file: &str,
    rep: &ModuleVerifyReport,
    fuzz_json: Option<&str>,
) -> String {
    let cpu_items: Vec<String> = rep
        .cpu_reports
        .iter()
        .map(|c| {
            let total_ob = c.obligations.len();
            let proved_ob = c
                .obligations
                .iter()
                .filter(|o| matches!(o.status, SmtStatus::Proved { .. }))
                .count();
            format!(
                "{{\"fn\":{},\"bounds_proved\":{},\"arith_proved\":{},\"total_proved\":{},\"vacuous_req\":{},\"obligations_proved\":{},\"obligations_total\":{},\"proved_elided_sites\":{},\"total_index_sites\":{},\"proved_fast_calls\":{},\"req_boundary_retained\":{},\"cache_hit\":{},\"proof_key_sha256\":{}}}",
                json_str(&c.fn_name),
                c.bounds_proved(),
                c.arith_proved(),
                c.total_proved(),
                c.vacuous_req,
                if c.cache_hit { c.proved_index_sites() } else { proved_ob },
                if c.cache_hit { c.proved_index_sites() } else { total_ob },
                c.proved_index_sites(),
                if c.cache_hit { c.proved_index_sites() } else { c.total_index_sites() },
                c.proved_fast_calls.len(),
                c.used_req_for_bounds_proof,
                c.cache_hit,
                json_str(&c.proof_key_sha256)
            )
        })
        .collect();

    let gpu_items: Vec<String> = rep
        .gpu_reports
        .iter()
        .map(|g| {
            let ws: Vec<String> = g.report.write_sites.iter().map(|w| json_str(w)).collect();
            let cxs: Vec<String> = g
                .report
                .counterexamples
                .iter()
                .map(|(k, v)| format!("{{\"kind\":{},\"witness\":{}}}", json_str(k), json_str(v)))
                .collect();
            format!(
                "{{\"kernel\":{},\"dim\":{},\"drf_proved\":{},\"bounds_proved\":{},\"uniform_proved\":{},\"cache_hit\":{},\"proof_key_sha256\":{},\"write_sites\":[{}],\"counterexamples\":[{}]}}",
                json_str(&g.report.kernel),
                if g.report.is_2d { 2 } else { 1 },
                g.report.drf_proved,
                g.report.bounds_proved,
                g.report.uniform_proved,
                g.cache_hit,
                json_str(&g.proof_key_sha256),
                ws.join(","),
                cxs.join(",")
            )
        })
        .collect();

    if let Some(fz) = fuzz_json {
        format!(
            "{{\"ok\":{},\"file\":{},\"elapsed_us\":{},\"parallel_workers\":{},\"proof_cache\":{{\"version\":2,\"hits\":{},\"misses\":{}}},\"cpu_functions\":[{}],\"kernels\":[{}],\"fuzz\":{}}}",
            rep.all_ok(),
            json_str(file),
            rep.elapsed_us,
            rep.parallel_workers,
            rep.cache_hits,
            rep.cache_misses,
            cpu_items.join(","),
            gpu_items.join(","),
            fz
        )
    } else {
        format!(
            "{{\"ok\":{},\"file\":{},\"elapsed_us\":{},\"parallel_workers\":{},\"proof_cache\":{{\"version\":2,\"hits\":{},\"misses\":{}}},\"cpu_functions\":[{}],\"kernels\":[{}]}}",
            rep.all_ok(),
            json_str(file),
            rep.elapsed_us,
            rep.parallel_workers,
            rep.cache_hits,
            rep.cache_misses,
            cpu_items.join(","),
            gpu_items.join(",")
        )
    }
}

/// Interactive AI Proof-Goal Inspector (`smp query goals <file.smp> [--fn=name] [--json]`).
/// Always runs fresh (uncached) so EVERY obligation reports exact hypotheses, goal,
/// unsat core (when proved) or minimized verified counterexample + fix hint (when open)!
pub fn format_query_goals_json(
    prog: &Program,
    file: &str,
    fn_filter: Option<&str>,
    backend: SolverBackend,
) -> String {
    let t0 = std::time::Instant::now();
    let p_idx = ProgramIndex::build(prog);
    let mut goals_json: Vec<String> = Vec::new();
    let mut total = 0usize;
    let mut proved = 0usize;
    let mut open = 0usize;

    for item in &prog.items {
        if let Item::Fn(f) = item {
            if f.sig.is_gpu || !fn_needs_verification(f) {
                continue;
            }
            if let Some(flt) = fn_filter {
                if prog.files.plain(&f.sig.name) != flt {
                    continue;
                }
            }
            let rep = verify_cpu_fn(f, &p_idx, backend);
            let (at, _) = prog.files.local(f.sig.span);
            let in_file = if prog.files.in_entry(f.sig.span) { String::new() } else { format!("\"file\":{},", json_str(&at.path)) };
            for ob in &rep.obligations {
                total += 1;
                let (_, span) = prog.files.local(ob.span);
                let (status_str, solver_str, extra_field) = match &ob.status {
                    SmtStatus::Proved { unsat_core, solver } => {
                        proved += 1;
                        let core_j: Vec<String> = unsat_core.iter().map(|s| json_str(s)).collect();
                        ("proved", solver.as_str(), format!("\"unsat_core\":[{}]", core_j.join(",")))
                    }
                    SmtStatus::Falsified { counterexample, verified_model, solver } => {
                        open += 1;
                        let cx_j: Vec<String> = counterexample
                            .iter()
                            .map(|(k, v)| format!("{}:{}", json_str(k), json_str(v)))
                            .collect();
                        (
                            "open",
                            solver.as_str(),
                            format!(
                                "\"counterexample\":{{{}}},\"verified_model\":{}",
                                cx_j.join(","),
                                verified_model
                            ),
                        )
                    }
                    SmtStatus::Unknown { reason, solver } => {
                        open += 1;
                        ("open", solver.as_str(), format!("\"reason\":{}", json_str(reason)))
                    }
                };
                let hyps_j: Vec<String> = ob.hypotheses.iter().map(|h| json_str(h)).collect();
                goals_json.push(format!(
                    "{{\"id\":{},\"fn\":{},{}\"kind\":{},\"code\":{},\"label\":{},\"line\":{},\"col\":{},\"span\":[{},{}],\"expr\":{},\"status\":{},\"solver\":{},\"relied_on_req\":{},\"vc_smt2_sha256\":{},\"hypotheses\":[{}],\"goal\":{},\"hint\":{},{}}}",
                    json_str(&ob.id),
                    json_str(&ob.fn_name),
                    in_file,
                    json_str(ob.kind.as_str()),
                    json_str(&ob.code),
                    json_str(&ob.label),
                    ob.cert.line,
                    ob.cert.col,
                    span.start,
                    span.end,
                    json_str(&ob.expr_text),
                    json_str(status_str),
                    json_str(solver_str),
                    ob.relied_on_req,
                    json_str(&ob.vc_smt2_sha256),
                    hyps_j.join(","),
                    json_str(&ob.goal_text),
                    json_str(&ob.hint),
                    extra_field
                ));
            }
            for tv in &rep.totality_violations {
                total += 1;
                open += 1;
                goals_json.push(format!(
                    "{{\"id\":{},\"fn\":{},{}\"kind\":\"totality\",\"code\":\"TOT001\",\"status\":\"open\",\"goal\":{},\"hint\":\"add `decreases <expr>` or remove panicking calls\"}}",
                    json_str(&format!("{}#tot", f.sig.name)),
                    json_str(&f.sig.name),
                    in_file,
                    json_str(&tv.message)
                ));
            }
        }
    }

    let json = format!(
        "{{\"file\":{},\"elapsed_us\":{},\"summary\":{{\"total\":{},\"proved\":{},\"open\":{}}},\"goals\":[{}]}}",
        json_str(file),
        t0.elapsed().as_micros(),
        total,
        proved,
        open,
        goals_json.join(",")
    );
    prog.files.show(&json).into_owned()
}

// ============================================================================
// 5. Canonical Span-Free AST Serializer & Read-Trace Reference Collector
// ============================================================================

fn collect_type_refs(t: &TypeExpr, out: &mut BTreeSet<String>) {
    match t {
        TypeExpr::Named(n, args) => {
            out.insert(n.clone());
            for a in args {
                collect_type_refs(a, out);
            }
        }
        TypeExpr::Slice(inner) | TypeExpr::Array(inner, _) | TypeExpr::Option(inner) => collect_type_refs(inner, out),
        TypeExpr::Result(a, b) => {
            collect_type_refs(a, out);
            collect_type_refs(b, out);
        }
        TypeExpr::Void => {}
    }
}

fn collect_refs_sig(sig: &FnSig, out: &mut BTreeSet<String>) {
    for c in &sig.contracts {
        collect_refs_expr(&c.expr, out);
        c.extra_exprs.iter().for_each(|x| collect_refs_expr(x, out));
    }
    sig.params.iter().for_each(|p| collect_type_refs(&p.ty, out));
    collect_type_refs(&sig.ret, out);
}

fn collect_refs_block(blk: &Block, out: &mut BTreeSet<String>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    collect_type_refs(t, out);
                }
                collect_refs_expr(value, out);
            }
            Stmt::GhostBlock { body, .. } => collect_refs_block(body, out),
            Stmt::Assign { target, value, .. } => {
                collect_refs_expr(target, out);
                collect_refs_expr(value, out);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                collect_refs_expr(cond, out);
                collect_refs_block(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_refs_block(eb, out);
                }
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                collect_refs_expr(cond, out);
                for i in invariants {
                    collect_refs_expr(&i.expr, out);
                }
                for d in decreases {
                    collect_refs_expr(d, out);
                }
                collect_refs_block(body, out);
            }
            Stmt::ForRange { start, end, invariants, body, .. } => {
                collect_refs_expr(start, out);
                collect_refs_expr(end, out);
                for i in invariants {
                    collect_refs_expr(&i.expr, out);
                }
                collect_refs_block(body, out);
            }
            Stmt::Ret { value: Some(v), .. } | Stmt::Expr(v) => collect_refs_expr(v, out),
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_refs_expr(t, out);
    }
}

fn collect_refs_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Ident(n) => {
            out.insert(n.clone());
        }
        ExprKind::Path(p) => out.extend(p.iter().cloned()),
        ExprKind::StructLit { name, fields, rest } => {
            out.insert(name.clone());
            for (_, fe) in fields {
                collect_refs_expr(fe, out);
            }
            rest.iter().for_each(|r| collect_refs_expr(r, out));
        }
        ExprKind::SliceIndex { base, args } => {
            collect_refs_expr(base, out);
            slice_parts(args).into_iter().for_each(|x| collect_refs_expr(x, out));
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_refs_expr(scrutinee, out);
            for a in arms {
                a.pattern.walk(&mut |p| {
                    if let PatternKind::Name(n) | PatternKind::Variant { enum_name: Some(n), .. } = &p.kind {
                        out.insert(n.clone());
                    }
                });
                a.exprs().for_each(|e| collect_refs_expr(e, out));
            }
        }
        ExprKind::Supervise { body, on_err } => {
            collect_refs_block(body, out);
            on_err.iter().for_each(|b| collect_refs_block(b, out));
        }
        ExprKind::Closure { body, .. } => collect_refs_expr(body, out),
        ExprKind::Call { callee, args } => {
            collect_refs_expr(callee, out);
            for a in args {
                collect_refs_expr(&a.expr, out);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_refs_expr(receiver, out);
            for a in args {
                collect_refs_expr(&a.expr, out);
            }
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            collect_refs_expr(l, out);
            collect_refs_expr(r, out);
        }
        ExprKind::IndexOr { base, key, default } => {
            collect_refs_expr(base, out);
            collect_refs_expr(key, out);
            collect_refs_expr(default, out);
        }
        ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Try(x) => {
            collect_refs_expr(x, out);
        }
        ExprKind::Cast(x, t) => {
            collect_refs_expr(x, out);
            collect_type_refs(t, out);
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            collect_refs_expr(cond, out);
            collect_refs_block(then_blk, out);
            collect_refs_block(else_blk, out);
        }
        ExprKind::ArrayLit(es) => {
            for x in es {
                collect_refs_expr(x, out);
            }
        }
        ExprKind::Repeat(x, _) => collect_refs_expr(x, out),
        ExprKind::Block(b) | ExprKind::Comptime(b) => collect_refs_block(b, out),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
    }
}

fn slice_parts(args: &[SliceArg]) -> Vec<&Expr> {
    let mut out = Vec::new();
    for a in args {
        match a {
            SliceArg::Index(x) => out.push(x),
            SliceArg::Range { start, end, step, .. } => out.extend([start, end, step].into_iter().flatten().map(|x| &**x)),
        }
    }
    out
}

/// `(mode:a,mode:b)`
fn canon_args(args: &[CallArg], files: Option<&Sources>, out: &mut String) {
    out.push('(');
    for (k, a) in args.iter().enumerate() {
        if k > 0 { out.push(','); }
        out.push_str(a.mode.as_kw());
        out.push(':');
        canon_expr(&a.expr, files, out);
    }
    out.push(')');
}

fn canon_block(blk: &Block, files: Option<&Sources>, out: &mut String) {
    out.push('{');
    for st in &blk.stmts {
        match st {
            Stmt::Const(c) => {
                out.push_str("c:");
                out.push_str(&c.name);
                out.push(':');
                out.push_str(&c.ty.format());
                out.push('=');
                canon_expr(&c.value, files, out);
                out.push(';');
            }
            Stmt::Let { is_mut, is_ghost, name, ty, value, .. } => {
                if *is_ghost { out.push('g'); }
                out.push_str(if *is_mut { "lm:" } else { "l:" });
                out.push_str(name);
                if let Some(t) = ty {
                    out.push(':');
                    out.push_str(&t.format());
                }
                out.push('=');
                canon_expr(value, files, out);
                out.push(';');
            }
            Stmt::GhostBlock { body, .. } => {
                out.push_str("gh");
                canon_block(body, files, out);
            }
            Stmt::Assign { target, op, value, .. } => {
                out.push_str("a:");
                canon_expr(target, files, out);
                out.push_str(op.as_str());
                canon_expr(value, files, out);
                out.push(';');
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                out.push_str("if(");
                canon_expr(cond, files, out);
                out.push(')');
                canon_block(then_blk, files, out);
                if let Some(eb) = else_blk {
                    out.push_str("el");
                    canon_block(eb, files, out);
                }
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                out.push_str("wh(");
                canon_expr(cond, files, out);
                for i in invariants {
                    out.push_str("|i:");
                    canon_expr(&i.expr, files, out);
                }
                for d in decreases {
                    out.push_str("|d:");
                    canon_expr(d, files, out);
                }
                out.push(')');
                canon_block(body, files, out);
            }
            Stmt::ForRange { lanes, var, start, end, inclusive, invariants, body, .. } => {
                out.push_str(if lanes.is_some() { "lanes-for(" } else { "for(" });
                out.push_str(var);
                out.push(':');
                canon_expr(start, files, out);
                out.push_str(if *inclusive { "..=" } else { ".." });
                canon_expr(end, files, out);
                for i in invariants {
                    out.push_str("|i:");
                    canon_expr(&i.expr, files, out);
                }
                out.push(')');
                canon_block(body, files, out);
            }
            Stmt::Ret { value, .. } => {
                out.push_str("ret");
                if let Some(v) = value {
                    out.push('(');
                    canon_expr(v, files, out);
                    out.push(')');
                }
                out.push(';');
            }
            Stmt::Break(_) => out.push_str("brk;"),
            Stmt::Cont(_) => out.push_str("cnt;"),
            Stmt::Expr(e) => {
                canon_expr(e, files, out);
                out.push(';');
            }
        }
    }
    if let Some(t) = &blk.tail {
        out.push_str("t:");
        canon_expr(t, files, out);
    }
    out.push('}');
}

/// Do both mean the same, if all their names do? Where they stand does not matter.
pub fn same_code(a: &Expr, b: &Expr) -> bool {
    let text = |e| {
        let mut s = String::new();
        canon_expr(e, None, &mut s);
        s
    };
    text(a) == text(b)
}

/// Two expressions with the same text here have the same meaning: no kind may be left out.
fn canon_expr(e: &Expr, files: Option<&Sources>, out: &mut String) {
    if let Some((_, emb)) = files.and_then(|fs| fs.embed_at(e.span)) {
        out.push_str(&format!("embed({},{},{})", if emb.is_text { "t" } else { "b" }, emb.bytes.len(), emb.sha256));
        return;
    }
    match &e.kind {
        ExprKind::Int(n) => out.push_str(&n.to_string()),
        ExprKind::Float(f) => out.push_str(&format!("{:x}", f.to_bits())),
        ExprKind::Bool(b) => out.push_str(if *b { "T" } else { "F" }),
        ExprKind::Str(s) => out.push_str(&format!("{:?}", s)),
        ExprKind::Ident(n) => out.push_str(n),
        ExprKind::Path(segs) => out.push_str(&segs.join("::")),
        ExprKind::Binary(op, l, r) => {
            out.push('(');
            canon_expr(l, files, out);
            out.push_str(op.as_str());
            canon_expr(r, files, out);
            out.push(')');
        }
        ExprKind::Unary(op, x) => {
            out.push(match op { UnOp::Neg => '-', UnOp::Not => '!' });
            canon_expr(x, files, out);
        }
        ExprKind::Field(b, f) => {
            canon_expr(b, files, out);
            out.push('.');
            out.push_str(f);
        }
        ExprKind::Index(b, i) => {
            canon_expr(b, files, out);
            out.push('[');
            canon_expr(i, files, out);
            out.push(']');
        }
        ExprKind::IndexOr { base, key, default } => {
            canon_expr(base, files, out);
            out.push('[');
            canon_expr(key, files, out);
            out.push_str(",default:");
            canon_expr(default, files, out);
            out.push(']');
        }
        ExprKind::Call { callee, args } => {
            canon_expr(callee, files, out);
            canon_args(args, files, out);
        }
        ExprKind::MethodCall { receiver, method, args } => {
            canon_expr(receiver, files, out);
            out.push('.');
            out.push_str(method);
            canon_args(args, files, out);
        }
        ExprKind::Cast(x, t) => {
            out.push('(');
            canon_expr(x, files, out);
            out.push_str(" as ");
            out.push_str(&t.format());
            out.push(')');
        }
        ExprKind::StructLit { name, fields, rest } => {
            out.push_str(name);
            out.push('{');
            for (k, (fnm, fe)) in fields.iter().enumerate() {
                if k > 0 { out.push(','); }
                out.push_str(fnm);
                out.push(':');
                canon_expr(fe, files, out);
            }
            if let Some(r) = rest {
                out.push_str("..");
                canon_expr(r, files, out);
            }
            out.push('}');
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            out.push_str("ife(");
            canon_expr(cond, files, out);
            out.push(')');
            canon_block(then_blk, files, out);
            canon_block(else_blk, files, out);
        }
        ExprKind::Repeat(x, n) => {
            out.push('[');
            canon_expr(x, files, out);
            out.push(';');
            out.push_str(&n.format());
            out.push(']');
        }
        ExprKind::ArrayLit(es) => {
            out.push('[');
            for (k, x) in es.iter().enumerate() {
                if k > 0 { out.push(','); }
                canon_expr(x, files, out);
            }
            out.push(']');
        }
        ExprKind::Block(b) => canon_block(b, files, out),
        ExprKind::Comptime(b) => {
            out.push_str("comptime");
            canon_block(b, files, out);
        }
        ExprKind::Try(x) => {
            canon_expr(x, files, out);
            out.push('?');
        }
        ExprKind::SliceIndex { base, args } => {
            canon_expr(base, files, out);
            out.push('[');
            for a in args {
                match a {
                    SliceArg::Index(x) => canon_expr(x, files, out),
                    SliceArg::Range { start, end, step, inclusive, .. } => {
                        start.iter().for_each(|x| canon_expr(x, files, out));
                        out.push_str(if *inclusive { "..=" } else { ".." });
                        end.iter().for_each(|x| canon_expr(x, files, out));
                        out.push_str("..");
                        step.iter().for_each(|x| canon_expr(x, files, out));
                    }
                }
                out.push(',');
            }
            out.push(']');
        }
        ExprKind::Match { scrutinee, arms } => {
            out.push_str("match(");
            canon_expr(scrutinee, files, out);
            out.push_str("){");
            for a in arms {
                out.push_str(&pattern_text(&a.pattern, FmtMode::Compact));
                if let Some(c) = &a.cond {
                    out.push_str(" if ");
                    canon_expr(c, files, out);
                }
                out.push_str("=>");
                canon_expr(&a.body, files, out);
                out.push(',');
            }
            out.push('}');
        }
        ExprKind::Supervise { body, on_err } => {
            out.push_str("supervise");
            canon_block(body, files, out);
            on_err.iter().for_each(|b| canon_block(b, files, out));
        }
        ExprKind::Closure { params, body } => {
            out.push_str(&format!("(|{}|", params.join(",")));
            canon_expr(body, files, out);
            out.push(')');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::load_program;

    #[test]
    fn proof_cache_key_changes_when_embedded_file_changes() {
        let dir = std::env::temp_dir().join(format!("smp-vcache-embed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let data = dir.join("tbl.bin");
        let entry = dir.join("app.smp");
        let src = "mod app;\nconst TBL: []u8 = embed_bytes(\"tbl.bin\");\n@verify(bounds) pub fn first() u8 { ret TBL[0]; }\n";
        fs::write(&entry, src).unwrap();

        fs::write(&data, [1u8, 2, 3, 4]).unwrap();
        let (p1, d1) = load_program(entry.to_str().unwrap(), src);
        assert!(d1.is_empty(), "{:?}", d1);
        let idx1 = ReadTraceIndex::build(&p1);
        let f1 = p1.items.iter().find_map(|i| match i { Item::Fn(f) if f.sig.name == "first" => Some(f), _ => None }).unwrap();
        let k1 = idx1.decl_proof_key(f1, SolverBackend::Builtin);
        let mut diags1 = Vec::new();
        let rep1 = verify_program_v2(&p1, &mut diags1, false, SolverBackend::Builtin);
        assert!(rep1.all_ok() && diags1.is_empty(), "{:?}", diags1);

        fs::write(&data, [9u8, 8, 7, 6]).unwrap();
        let (p2, d2) = load_program(entry.to_str().unwrap(), src);
        assert!(d2.is_empty(), "{:?}", d2);
        let idx2 = ReadTraceIndex::build(&p2);
        let f2 = p2.items.iter().find_map(|i| match i { Item::Fn(f) if f.sig.name == "first" => Some(f), _ => None }).unwrap();
        let k2 = idx2.decl_proof_key(f2, SolverBackend::Builtin);
        assert_ne!(k1, k2, "changing embedded bytes must change proof cache key");

        fs::write(&data, []).unwrap();
        let (p3, d3) = load_program(entry.to_str().unwrap(), src);
        assert!(d3.is_empty(), "{:?}", d3);
        let mut diags3 = Vec::new();
        let rep3 = verify_program_v2(&p3, &mut diags3, false, SolverBackend::Builtin);
        assert!(!rep3.all_ok(), "emptying embedded file must falsify TBL[0]");
        assert!(diags3.iter().any(|d| d.code == "BND001"), "{:?}", diags3);

        let _ = fs::remove_dir_all(&dir);
    }
}
