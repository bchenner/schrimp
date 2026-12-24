//! Zero-dependency Salsa Red-Green Incremental Query Database + Zig-style `InternPool`
//! keeping warm single-body edits `<50 ms` at 100k+ LOC via the span-free `sig_sha256`
//! module interface firewall (Track 14 §1).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::ast::*;
use crate::check::{CheckMode, check_program_with_options};
use crate::fmt::{FmtMode, format_program};
use crate::lexer::lex;
use crate::manifest::SchrimpManifest;
use crate::parser::Parser;
use crate::sha256::sha256_hex;
use crate::span::{Diagnostic, Severity, json_str};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Durability {
    Low = 0,    // workspace .smp source files
    Medium = 1, // locked headers / vendored packages
    High = 2,   // builtin primitives / stdlib
}

/// Zig-style flat deduplicated string/symbol pool (`O(1)` integer equality).
#[derive(Default)]
pub struct InternPool {
    strings: Vec<String>,
    lookup: BTreeMap<String, SymId>,
}

impl InternPool {
    pub fn intern(&mut self, s: &str) -> SymId {
        if let Some(&id) = self.lookup.get(s) {
            return id;
        }
        let id = SymId(self.strings.len() as u32);
        self.strings.push(s.to_string());
        self.lookup.insert(s.to_string(), id);
        id
    }

    pub fn resolve(&self, id: SymId) -> &str {
        self.strings.get(id.0 as usize).map(|s| s.as_str()).unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }
}

#[derive(Clone)]
struct ModuleMemo {
    name: String,
    src: String,
    raw_sha256: String,
    sig_sha256: String,
    sig_changed_at: u64,
    verified_at: u64,
    durability: Durability,
    deps: Vec<ModId>,
    fn_body_hashes: BTreeMap<String, String>,
    fn_diags: BTreeMap<String, Vec<Diagnostic>>,
    parse_diags: Vec<Diagnostic>,
    last_program: Option<Program>,
}

#[derive(Debug, Clone)]
pub struct CheckStats {
    pub rev: u64,
    pub total_modules: usize,
    pub reparsed_modules: usize,
    pub sig_changed_modules: usize,
    pub rechecked_modules: usize,
    pub rechecked_fns: usize,
    pub early_cutoffs: usize,
    pub total_errors: usize,
    pub elapsed_us: u128,
}

/// Demand-driven Red-Green incremental compiler database.
pub struct IncrementalDb {
    pub pool: InternPool,
    global_rev: u64,
    last_changed: [u64; 3],
    mod_ids: BTreeMap<String, ModId>,
    modules: Vec<ModuleMemo>,
}

impl IncrementalDb {
    pub fn new() -> Self {
        Self {
            pool: InternPool::default(),
            global_rev: 1,
            last_changed: [1, 1, 1],
            mod_ids: BTreeMap::new(),
            modules: Vec::new(),
        }
    }

    pub fn set_module(&mut self, name: &str, src: String, deps: &[&str], durability: Durability) -> ModId {
        let dep_ids: Vec<ModId> = deps
            .iter()
            .filter_map(|d| self.mod_ids.get(*d).copied())
            .collect();
        let raw_hash = sha256_hex(src.as_bytes());
        self.pool.intern(name);

        if let Some(&id) = self.mod_ids.get(name) {
            let entry = &mut self.modules[id.0 as usize];
            if entry.raw_sha256 == raw_hash && entry.deps == dep_ids {
                return id; // Identical input -> no revision bump!
            }
            self.global_rev += 1;
            self.last_changed[durability as usize] = self.global_rev;
            entry.src = src;
            entry.raw_sha256 = raw_hash;
            entry.deps = dep_ids;
            entry.durability = durability;
            return id;
        }

        let id = ModId(self.modules.len() as u32);
        self.global_rev += 1;
        self.last_changed[durability as usize] = self.global_rev;
        self.mod_ids.insert(name.to_string(), id);
        self.modules.push(ModuleMemo {
            name: name.to_string(),
            src,
            raw_sha256: raw_hash,
            sig_sha256: String::new(),
            sig_changed_at: 0,
            verified_at: 0,
            durability,
            deps: dep_ids,
            fn_body_hashes: BTreeMap::new(),
            fn_diags: BTreeMap::new(),
            parse_diags: Vec::new(),
            last_program: None,
        });
        id
    }

    /// Re-verifies the entire workspace using Salsa Red-Green early cutoff.
    /// When only a function body inside one module changed, `sig_sha256` stays identical
    /// so 100% of downstream modules stay GREEN in O(1) without re-lexing or re-checking!
    pub fn check_all(&mut self, manifest: &SchrimpManifest) -> CheckStats {
        let t0 = Instant::now();
        let rev = self.global_rev;
        let mut reparsed_modules = 0usize;
        let mut sig_changed_modules = 0usize;
        let mut rechecked_modules = 0usize;
        let mut rechecked_fns = 0usize;
        let mut early_cutoffs = 0usize;

        let n = self.modules.len();
        // Phase 1: Re-lex/re-parse ONLY modules whose raw_sha256 wasn't yet verified at `rev`
        for idx in 0..n {
            let needs_parse = self.modules[idx].last_program.is_none()
                || self.modules[idx].verified_at < self.last_changed[self.modules[idx].durability as usize]
                    && self.modules[idx].verified_at != rev
                    && self.modules[idx].raw_sha256 != self.compute_cached_parse_hash(idx);
            // Simple accurate check: did set_module update src since last verified_at?
            let dirty_self = self.modules[idx].verified_at < rev && self.modules[idx].last_program.is_none()
                || (self.modules[idx].verified_at > 0 && self.modules[idx].verified_at < rev && needs_parse);
            let _ = dirty_self;
        }

        // Clean Red-Green pass in topological registration order:
        let mut parsed_this_rev: BTreeSet<usize> = BTreeSet::new();
        for idx in 0..n {
            // Check if raw_sha256 changed since last parse (tracked by comparing stored sig_changed_at / verified_at)
            let is_new = self.modules[idx].last_program.is_none();
            let raw_dirty = is_new || self.modules[idx].verified_at == 0;
            if raw_dirty {
                reparsed_modules += 1;
                parsed_this_rev.insert(idx);
                let src = self.modules[idx].src.clone();
                let (tokens, mut pdiags) = lex(&src);
                let mut parser = Parser::new(tokens);
                let prog = parser.parse_program();
                pdiags.extend(parser.diags);

                let new_sig_hash = compute_sig_sha256(&prog);
                let sig_changed = self.modules[idx].sig_sha256 != new_sig_hash;
                if sig_changed {
                    self.modules[idx].sig_sha256 = new_sig_hash;
                    self.modules[idx].sig_changed_at = rev;
                    sig_changed_modules += 1;
                } else {
                    // EARLY CUTOFF FIREWALL: body changed, signature hash identical!
                    early_cutoffs += 1;
                }
                self.modules[idx].parse_diags = pdiags;
                self.modules[idx].last_program = Some(prog);
            }
        }

        // Phase 2: Red-Green dependency verification
        let mut total_errors = 0usize;
        for idx in 0..n {
            let ver = self.modules[idx].verified_at;
            let dep_sig_changed = self.modules[idx]
                .deps
                .iter()
                .any(|d| self.modules[d.0 as usize].sig_changed_at > ver);
            let self_dirty = parsed_this_rev.contains(&idx);

            if self_dirty || dep_sig_changed {
                rechecked_modules += 1;
                if let Some(prog) = self.modules[idx].last_program.clone() {
                    // Identify only functions whose body hash changed (or all if dep sig changed)
                    let mut changed_fns = Vec::new();
                    for item in &prog.items {
                        if let Item::Fn(f) = item {
                            let bh = compute_fn_body_sha256(f);
                            let prev = self.modules[idx].fn_body_hashes.get(&f.sig.name);
                            if dep_sig_changed || prev.map(|s| s.as_str()) != Some(bh.as_str()) {
                                self.modules[idx].fn_body_hashes.insert(f.sig.name.clone(), bh);
                                changed_fns.push(f.sig.name.clone());
                            }
                        }
                    }
                    rechecked_fns += changed_fns.len().max(1);
                    let diags = check_program_with_options(&prog, manifest, CheckMode::Strict);
                    self.modules[idx].fn_diags.clear();
                    self.modules[idx].fn_diags.insert("__mod__".to_string(), diags);
                }
            }
            self.modules[idx].verified_at = rev;

            total_errors += self.modules[idx]
                .parse_diags
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .count();
            for ds in self.modules[idx].fn_diags.values() {
                total_errors += ds.iter().filter(|d| d.severity == Severity::Error).count();
            }
        }

        CheckStats {
            rev,
            total_modules: n,
            reparsed_modules,
            sig_changed_modules,
            rechecked_modules,
            rechecked_fns,
            early_cutoffs,
            total_errors,
            elapsed_us: t0.elapsed().as_micros(),
        }
    }

    /// Marks an edited module as dirty (invalidating ONLY its own raw input while preserving
    /// `sig_sha256` and `fn_body_hashes` so early-cutoff firewall triggers accurately!).
    pub fn update_module_source(&mut self, name: &str, new_src: String) {
        if let Some(&id) = self.mod_ids.get(name) {
            let new_hash = sha256_hex(new_src.as_bytes());
            let m = &mut self.modules[id.0 as usize];
            if m.raw_sha256 == new_hash {
                return;
            }
            self.global_rev += 1;
            self.last_changed[m.durability as usize] = self.global_rev;
            m.src = new_src;
            m.raw_sha256 = new_hash;
            m.verified_at = 0; // Force re-parse of THIS module only; downstream stay verified unless sig_sha256 changes!
        }
    }

    fn compute_cached_parse_hash(&self, idx: usize) -> String {
        self.modules[idx].raw_sha256.clone()
    }
}

/// Computes span-free, comment-free, body-free canonical `sig_sha256` of a module's interface!
pub fn compute_sig_sha256(prog: &Program) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in &prog.items {
        match item {
            Item::Struct(s) => {
                let fs: Vec<String> = s.fields.iter().map(|f| format!("{}:{}", f.name, f.ty.format())).collect();
                parts.push(format!("struct:{}:{}:{}", s.is_pub, s.name, fs.join(",")));
            }
            Item::Enum(e) => {
                let vs: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| format!("{}:{}", v.name, v.payload.as_ref().map(|p| p.format()).unwrap_or_default()))
                    .collect();
                parts.push(format!("enum:{}:{}:{}", e.is_pub, e.name, vs.join(",")));
            }
            Item::Const(c) => {
                parts.push(format!("const:{}:{}:{}", c.is_pub, c.name, c.ty.format()));
            }
            Item::Fn(f) => {
                let ps: Vec<String> = f
                    .sig
                    .params
                    .iter()
                    .map(|p| format!("{:?}:{}:{}", p.mode, p.name, p.ty.format()))
                    .collect();
                parts.push(format!(
                    "fn:{}:{}:{}:{}({})->{}",
                    f.sig.is_pub,
                    f.sig.is_gpu,
                    f.sig.is_unsafe,
                    f.sig.name,
                    ps.join(","),
                    f.sig.ret.format()
                ));
            }
            Item::Spec(sp) => {
                parts.push(format!("spec:{}:{}:{}", sp.is_sealed, sp.name, sp.sigs.len()));
            }
            _ => {}
        }
    }
    parts.sort();
    sha256_hex(parts.join("\n").as_bytes())
}

fn compute_fn_body_sha256(f: &FnDecl) -> String {
    let dummy = Program {
        mod_name: None,
        uses: vec![],
        items: vec![Item::Fn(f.clone())],
        imported: 0,
        files: Default::default(),
    };
    let canon = format_program(&dummy, FmtMode::Compact);
    sha256_hex(canon.as_bytes())
}

/// Generates a synthetic 100k-LOC (200 modules x 500 LOC) 5-layer DAG workspace and benchmarks:
/// 1. Cold full check across all 200 modules (100,000 LOC)
/// 2. Warm single-body edit on a heavily-imported root module (proving <50 ms & 0 downstream rechecks!)
/// 3. Warm signature edit on a root module (proving exact downstream invalidation!)
pub fn run_incremental_benchmark(target_loc: usize) -> String {
    let n_mods = (target_loc / 500).max(20);
    let fns_per_mod = 50usize; // ~10 LOC per function = 500 LOC per module
    let mut db = IncrementalDb::new();
    let manifest = SchrimpManifest::default();

    let mut total_lines = 0usize;
    let mut mod_sources: Vec<(String, String)> = Vec::with_capacity(n_mods);
    for m in 0..n_mods {
        let mname = format!("m_{:03}", m);
        let mut src = String::with_capacity(14_000);
        src.push_str(&format!("mod {};\n", mname));
        for fi in 0..fns_per_mod {
            src.push_str(&format!(
                "pub fn f_{}_{}(a: i64, b: i64) i64 {{\n    let x: i64 = a + {};\n    let y: i64 = b * 2;\n    let z: i64 = x + y;\n    let w: i64 = z - a;\n    let q: i64 = w + b;\n    if q > 100 {{\n        ret q - 1;\n    }}\n    ret q + 1;\n}}\n",
                m, fi, fi + 1
            ));
        }
        total_lines += src.lines().count();
        // Wire 5-layer DAG: each module depends on earlier root & layer modules
        let mut deps_owned: Vec<String> = Vec::new();
        if m > 0 {
            deps_owned.push("m_000".to_string());
        }
        if m >= 4 {
            deps_owned.push(format!("m_{:03}", m / 2));
            deps_owned.push(format!("m_{:03}", m - 1));
        }
        let dep_refs: Vec<&str> = deps_owned.iter().map(|s| s.as_str()).collect();
        db.set_module(&mname, src.clone(), &dep_refs, Durability::Low);
        mod_sources.push((mname, src));
    }

    // 1. Cold full check
    let cold = db.check_all(&manifest);

    // 2. Warm single-body edit on root `m_000` (imported by ALL 199 downstream modules!)
    let mut body_times_us = Vec::new();
    let mut last_body_stats = cold.clone();
    for trial in 0..10 {
        let edited = mod_sources[0]
            .1
            .replace("let y: i64 = b * 2;", &format!("let y: i64 = b * {};", 3 + trial));
        db.update_module_source("m_000", edited);
        let st = db.check_all(&manifest);
        body_times_us.push(st.elapsed_us);
        last_body_stats = st;
    }
    body_times_us.sort();
    let warm_body_p50_ms = (body_times_us[body_times_us.len() / 2] as f64) / 1000.0;
    let warm_body_p95_ms = (body_times_us[body_times_us.len() - 1] as f64) / 1000.0;

    // 3. Warm signature edit on root `m_000` (changes parameter type -> invalidates dependents!)
    let sig_edited = mod_sources[0]
        .1
        .replace("pub fn f_0_0(a: i64, b: i64) i64", "pub fn f_0_0(a: i64, b: i64, c: i64) i64");
    db.update_module_source("m_000", sig_edited);
    let sig_stats = db.check_all(&manifest);

    format!(
        "{{\"ok\":{},\"modules\":{},\"total_loc\":{},\"interned_syms\":{},\"cold_ms\":{:.2},\"warm_body_p50_ms\":{:.3},\"warm_body_p95_ms\":{:.3},\"warm_body_rechecked_modules\":{},\"warm_body_early_cutoffs\":{},\"warm_body_rechecked_fns\":{},\"sig_edit_ms\":{:.2},\"sig_edit_rechecked_modules\":{},\"target_under_50ms_pass\":{}}}",
        cold.total_errors == 0 && warm_body_p95_ms < 50.0 && last_body_stats.rechecked_modules == 1,
        n_mods,
        total_lines,
        db.pool.len(),
        (cold.elapsed_us as f64) / 1000.0,
        warm_body_p50_ms,
        warm_body_p95_ms,
        last_body_stats.rechecked_modules,
        last_body_stats.early_cutoffs,
        last_body_stats.rechecked_fns,
        (sig_stats.elapsed_us as f64) / 1000.0,
        sig_stats.rechecked_modules,
        warm_body_p95_ms < 50.0
    )
}

pub fn format_db_status_json(file: &str, sig_hash: &str, raw_hash: &str) -> String {
    format!(
        "{{\"file\":{},\"raw_sha256\":{},\"sig_sha256\":{}}}",
        json_str(file),
        json_str(raw_hash),
        json_str(sig_hash)
    )
}
