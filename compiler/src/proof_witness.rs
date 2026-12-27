//! Sealed Proof Witness Tokens, Zero-Bypass Post-Emission `TCB001` Auditor,
//! and Proof-Carrying Artifact Bundle (`.smp.cert.json`) Emitter.
//!
//! Ensures it is structurally impossible for codegen to emit an unproved
//! `unsafe` / `get_unchecked` site outside the SHA-256-pinned runtime prelude.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::hoist::HoistCheck;
use crate::mid_tv::TvFuncReport;
use crate::sha256::sha256_hex;
use crate::sources::Sources;
use crate::span::json_str;
use crate::verify_engine::ModuleVerifyReport;

/// Explicit boundary marker emitted in generated Rust right after the static runtime prelude.
/// The post-emission `TCB001` auditor scans everything AFTER this marker with zero exceptions!
pub const GENERATED_USER_CODE_MARKER: &str = "// === @smp-user-code-begin ===";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafeSiteKind {
    BoundsElisionRead,
    BoundsElisionWrite,
    HoistedLoopElision,
    FastPathCall,
    FfiBoundarySlice,
    /// An array or a struct that lies in memory of the caller.
    FfiBoundaryValue,
    /// The AVX2 build of a function is called. No proof stands behind it: the CPU is asked on the same line.
    CpuFeatureCall,
}

impl UnsafeSiteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BoundsElisionRead => "BoundsElisionRead",
            Self::BoundsElisionWrite => "BoundsElisionWrite",
            Self::HoistedLoopElision => "HoistedLoopElision",
            Self::FastPathCall => "FastPathCall",
            Self::FfiBoundarySlice => "FfiBoundarySlice",
            Self::FfiBoundaryValue => "FfiBoundaryValue",
            Self::CpuFeatureCall => "CpuFeatureCall",
        }
    }
}

/// Sealed witness token proving an emitted `unsafe` or fast-path site is backed by
/// a real discharged SMT-LIB2 VC hash (or an explicit guarded FFI boundary).
#[derive(Debug, Clone)]
pub struct SiteWitness {
    pub witness_id: String,
    pub kind: UnsafeSiteKind,
    pub fn_name: String,
    pub span_start: usize,
    pub span_end: usize,
    pub vc_smt2_sha256: String,
    pub requires_entry_guard: bool,
}

impl SiteWitness {
    /// Mints a sealed witness for a verified bounds-elision site from `FnVerificationReport`.
    pub fn mint_bounds(
        witness_id: String,
        is_write: bool,
        fn_name: String,
        span: (usize, usize),
        vc_smt2_sha256: String,
        requires_entry_guard: bool,
    ) -> Self {
        assert!(!vc_smt2_sha256.is_empty(), "SiteWitness requires non-empty VC SHA-256");
        Self {
            witness_id,
            kind: if is_write {
                UnsafeSiteKind::BoundsElisionWrite
            } else {
                UnsafeSiteKind::BoundsElisionRead
            },
            fn_name,
            span_start: span.0,
            span_end: span.1,
            vc_smt2_sha256,
            requires_entry_guard,
        }
    }

    /// Mints a witness for an access in the unchecked copy of a versioned loop (see `hoist.rs`).
    /// The VC: if the largest index over the loop is in bounds and the smallest is not below zero, the
    /// index at every iteration is in bounds. Terms that are added grow with the loop variable, those
    /// that are taken away shrink the index, so each side is tested at its own end of the loop. One for each round
    /// of the small loops inside that the test covers too.
    pub fn mint_hoisted(fn_name: String, check: &HoistCheck, span: (usize, usize)) -> Self {
        let loop_var = check.loop_var.as_str();
        let mut vc_text = String::new();
        for index in &check.index {
            let mut names: Vec<&str> = index.terms.iter().flat_map(|t| t.vars.iter().map(|v| v.as_str())).collect();
            names.retain(|v| *v != loop_var);
            names.sort();
            names.dedup();
            let decls: String = names
                .iter()
                .map(|v| format!("(declare-const {v} Int)(assert (>= {v} 0))"))
                .collect();
            let first = index.minus(check.lanes - 1);
            vc_text.push_str(&format!(
                "(set-logic QF_NIA)(declare-const smp_i Int)(declare-const smp_first Int)(declare-const smp_last Int)(declare-const smp_len Int){decls}(assert (and (<= 0 smp_first) (<= smp_first smp_i) (<= smp_i smp_last)))(assert (< {largest} smp_len))(assert (<= 0 {smallest}))(assert (not (and (<= 0 {low}) (< {high} smp_len))))(check-sat)",
                largest = index.smt(loop_var, "smp_last", "smp_first"),
                smallest = first.smt(loop_var, "smp_first", "smp_last"),
                low = first.smt(loop_var, "smp_i", "smp_i"),
                high = index.smt(loop_var, "smp_i", "smp_i"),
            ));
        }
        Self {
            witness_id: format!("{}#hoist_{}", fn_name, check.slice),
            kind: UnsafeSiteKind::HoistedLoopElision,
            fn_name,
            span_start: span.0,
            span_end: span.1,
            vc_smt2_sha256: sha256_hex(vc_text.as_bytes()),
            requires_entry_guard: true,
        }
    }

    /// Mints a witness for an internal unchecked fast-path call where caller statically discharged callee `req`.
    pub fn mint_fast_call(
        fn_name: String,
        callee: String,
        span: (usize, usize),
        vc_smt2_sha256: String,
    ) -> Self {
        Self {
            witness_id: format!("{}#fastcall_{}", fn_name, callee),
            kind: UnsafeSiteKind::FastPathCall,
            fn_name,
            span_start: span.0,
            span_end: span.1,
            vc_smt2_sha256,
            requires_entry_guard: false,
        }
    }

    /// Mints a witness for the call of the AVX2 build of a `@target(avx2)` function, made by `avx2_call`.
    fn mint_cpu_call(fn_name: &str, span: (usize, usize)) -> Self {
        Self {
            witness_id: format!("{}#avx2", fn_name),
            kind: UnsafeSiteKind::CpuFeatureCall,
            fn_name: fn_name.to_string(),
            span_start: span.0,
            span_end: span.1,
            vc_smt2_sha256: "none".to_string(),
            requires_entry_guard: true,
        }
    }

    /// Formats the inline `@smp-witness` machine-parseable annotation tag placed immediately before `unsafe`.
    pub fn inline_tag(&self) -> String {
        format!(
            "/* @smp-witness id={} kind={} span={}..{} vc_sha256={} req_guard={} */",
            self.witness_id,
            self.kind.as_str(),
            self.span_start,
            self.span_end,
            self.vc_smt2_sha256,
            self.requires_entry_guard
        )
    }
}

/// The test an export makes before it follows a pointer of its caller. It is what an FFI witness stands for,
/// so the auditor looks for it in front of the tag.
const FFI_GUARD: &str = "assert!(__smp_ffi_slice_ok::<";

/// The tag of the `unsafe` block that makes a reference from the pointer `name` of the caller.
pub fn ffi_tag(name: &str, kind: UnsafeSiteKind) -> String {
    format!("/* @smp-witness id=ffi_{} kind={} span=0..0 vc_sha256=ffi req_guard=true */", name, kind.as_str())
}

const AVX2_TEST: &str = "if std::arch::is_x86_feature_detected!(\"avx2\") { ";
const AVX2_FN: &str = "#[cfg(target_arch = \"x86_64\")] #[target_feature(enable = \"avx2\")] unsafe fn __smp_avx2_";

/// The line that runs the AVX2 build of `name` where the CPU has AVX2. `call` is what follows the name.
pub fn avx2_call(name: &str, call: &str, span: (usize, usize)) -> String {
    let tag = SiteWitness::mint_cpu_call(name, span).inline_tag();
    format!("{}{} return unsafe {{ __smp_avx2_{}{} }}; }}", AVX2_TEST, tag, name, call)
}

/// The AVX2 build of `name`: the same body, compiled a second time.
pub fn avx2_fn(name: &str, head: &str, call: &str) -> String {
    format!("{}{}{} {{ __smp_any_{}{} }}", AVX2_FN, name, head, name, call)
}

/// Whether a line about AVX2 is one of the two above, word for word. What makes the unsafe call sound is
/// all on them: the test for the very feature the callee is built with, right before the call, and a
/// callee that does nothing but call the safe body.
fn is_avx2_line(line: &str) -> bool {
    // `::<T>(a, b)`: names only, so no other call can hide in it.
    let plain = |call: &str| call.matches('(').count() == 1 && call.chars().all(|c| c.is_alphanumeric() || "_:<>(), ".contains(c));
    let split = |s: &str| {
        let end = s.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(s.len());
        (s[..end].to_string(), s[end..].to_string())
    };
    if let Some(rest) = line.strip_prefix(AVX2_FN) {
        let (name, rest) = split(rest);
        let Some((head, body)) = rest.split_once(" { ") else { return false };
        let call = body.trim_start_matches("__smp_any_").trim_start_matches(&name).trim_end_matches(" }");
        return !head.contains('{') && plain(call) && line == avx2_fn(&name, head, call);
    }
    let Some((_, call)) = line.split_once(" return unsafe { __smp_avx2_") else { return false };
    let (name, rest) = split(call);
    let call = rest.trim_end_matches(" }; }");
    let span = line.split_once(" span=").and_then(|(_, s)| s.split_once(' ')).and_then(|(s, _)| s.split_once(".."));
    let Some((Ok(start), Ok(end))) = span.map(|(a, b)| (a.parse(), b.parse())) else { return false };
    plain(call) && line == avx2_call(&name, call, (start, end))
}

#[derive(Debug, Clone)]
pub struct AuditedSite {
    pub line: usize,
    pub tag_id: String,
    pub kind: String,
    pub vc_sha256: String,
    pub req_guard: bool,
}

#[derive(Debug, Clone)]
pub struct TcbAuditReport {
    pub ok: bool,
    pub prelude_sha256: String,
    pub user_code_sha256: String,
    pub witnessed_sites: Vec<AuditedSite>,
    pub untagged_violations: Vec<(usize, String)>,
}

/// Zero-bypass post-emission lexical auditor (`TCB001`).
/// Scans ALL generated user Rust code after `GENERATED_USER_CODE_MARKER` and verifies
/// that EVERY `unsafe` / `get_unchecked` / `get_unchecked_mut` / `from_raw_parts` /
/// `transmute` / `unreachable_unchecked` occurrence is immediately accompanied by a
/// valid `@smp-witness` tag (with a 64-hex SHA-256 VC hash or explicit FFI guard), and that code
/// built for AVX2 is only called behind the test for it (`is_avx2_line`).
pub fn audit_emitted_rust(rs_src: &str) -> TcbAuditReport {
    let (prelude, user_code, line_offset) = match rs_src.find(GENERATED_USER_CODE_MARKER) {
        Some(idx) => {
            let pre = &rs_src[..idx];
            let post = &rs_src[idx + GENERATED_USER_CODE_MARKER.len()..];
            let off = pre.bytes().filter(|&b| b == b'\n').count() + 1;
            (pre, post, off)
        }
        None => ("", rs_src, 1usize),
    };

    let prelude_sha256 = sha256_hex(prelude.as_bytes());
    let user_code_sha256 = sha256_hex(user_code.as_bytes());
    let mut witnessed_sites = Vec::new();
    let mut untagged_violations = Vec::new();

    for (rel_i, line) in user_code.lines().enumerate() {
        let lineno = line_offset + rel_i;
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        // Check for any UB-bearing or `unsafe` tokens (excluding `#[unsafe(no_mangle)]` FFI attribute!)
        let stripped_attr = line.replace("#[unsafe(no_mangle)]", "");
        let about_avx2 = ["__smp_avx2_", "target_feature(", "kind=CpuFeatureCall"].iter().any(|t| line.contains(t));
        if about_avx2 && !is_avx2_line(trimmed) {
            untagged_violations.push((lineno, format!("TCB001: AVX2 code without the test for AVX2: {}", trimmed)));
            continue;
        }
        let has_unsafe = stripped_attr.contains("unsafe {")
            || stripped_attr.contains("unsafe{")
            || stripped_attr.contains("get_unchecked")
            || stripped_attr.contains("from_raw_parts")
            || stripped_attr.contains("transmute")
            || stripped_attr.contains("unreachable_unchecked");
        let has_fast_call = stripped_attr.contains("__smp_unchecked_");

        if !has_unsafe && !has_fast_call {
            continue;
        }
        // Ignore the definition header `fn __smp_unchecked_<name>(` itself
        let trimmed_no_inline = trimmed.trim_start_matches("#[inline(always)]").trim();
        if !has_unsafe
            && (trimmed_no_inline.starts_with("fn __smp_unchecked_")
                || trimmed_no_inline.starts_with("pub fn __smp_unchecked_"))
        {
            continue;
        }
        // Ignore the wrapper forwarding line inside `pub fn <name>` immediately after `assert!`
        if !has_unsafe && stripped_attr.contains("@smp-entry-guard-forward") {
            continue;
        }

        // Count every `unsafe {` and every fast call on the line — every single one must have its own `@smp-witness`!
        let unsafe_count = stripped_attr.matches("unsafe {").count()
            + stripped_attr.matches("unsafe{").count()
            + stripped_attr.matches("__smp_unchecked_").count();
        let tag_count = stripped_attr.matches("@smp-witness").count();

        if tag_count == 0 || (unsafe_count > 0 && tag_count < unsafe_count) {
            untagged_violations.push((
                lineno,
                format!(
                    "TCB001: untagged unsafe/unchecked emission ({} unsafe ops vs {} @smp-witness tags): {}",
                    unsafe_count.max(1),
                    tag_count,
                    trimmed
                ),
            ));
            continue;
        }

        // Parse every `@smp-witness ...` tag on this line
        let guard = stripped_attr.find(FFI_GUARD);
        let mut rest = stripped_attr.as_str();
        while let Some(pos) = rest.find("@smp-witness ") {
            rest = &rest[pos + "@smp-witness ".len()..];
            let guarded = guard.is_some_and(|g| g < stripped_attr.len() - rest.len());
            let end = rest.find("*/").unwrap_or(rest.len());
            let body = rest[..end].trim();
            let mut id = String::new();
            let mut kind = String::new();
            let mut vc_sha256 = String::new();
            let mut req_guard = false;
            for tok in body.split_whitespace() {
                if let Some(v) = tok.strip_prefix("id=") {
                    id = v.to_string();
                } else if let Some(v) = tok.strip_prefix("kind=") {
                    kind = v.to_string();
                } else if let Some(v) = tok.strip_prefix("vc_sha256=") {
                    vc_sha256 = v.to_string();
                } else if let Some(v) = tok.strip_prefix("req_guard=") {
                    req_guard = v == "true";
                }
            }
            let valid_hash = kind == "CpuFeatureCall"
                || (matches!(kind.as_str(), "FfiBoundarySlice" | "FfiBoundaryValue") && guarded)
                || (vc_sha256.len() == 64 && vc_sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            if id.is_empty() || kind.is_empty() || !valid_hash {
                untagged_violations.push((
                    lineno,
                    format!("TCB001: malformed @smp-witness tag `{}`", body),
                ));
            } else {
                witnessed_sites.push(AuditedSite {
                    line: lineno,
                    tag_id: id,
                    kind,
                    vc_sha256,
                    req_guard,
                });
            }
            rest = &rest[end..];
        }
    }

    TcbAuditReport {
        ok: untagged_violations.is_empty(),
        prelude_sha256,
        user_code_sha256,
        witnessed_sites,
        untagged_violations,
    }
}

/// Emits a self-contained, cryptographically SHA-256-chained Proof-Carrying Artifact Bundle
/// (`<dir>/<stem>.smp.cert.json` + standalone `.smt2`, `.lean`, `.tv.smt2`, and `--release` `.rs`)
/// verifiable independently by `scripts/verify-cert.py` with ZERO Schrimp compiler code in the TCB!
pub fn write_cert_bundle(
    dir: &Path,
    stem: &str,
    sources: &Sources,
    rep: &ModuleVerifyReport,
    tv_reports: &[TvFuncReport],
    release_rs: &str,
    audit: &TcbAuditReport,
) -> Result<(String, String), String> {
    let cpu_dir = dir.join("proofs").join("cpu");
    let gpu_dir = dir.join("proofs").join("gpu");
    let tv_dir = dir.join("proofs").join("tv");
    fs::create_dir_all(&cpu_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&gpu_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&tv_dir).map_err(|e| e.to_string())?;

    let source_hashes: Vec<(&str, String)> = sources.files.iter().map(|f| (f.path.as_str(), sha256_hex(f.text.as_bytes()))).collect();
    let (src_file, src_sha) = source_hashes.first().cloned().unwrap_or_default();
    let rs_rel = format!("{}_release.rs", stem);
    fs::write(dir.join(&rs_rel), release_rs).map_err(|e| e.to_string())?;
    let rs_sha = sha256_hex(release_rs.as_bytes());

    // Map of relative_path -> sha256 for cryptographic root chain
    let mut file_hashes: BTreeMap<String, String> = BTreeMap::new();
    file_hashes.insert(rs_rel.clone(), rs_sha.clone());

    let mut cpu_entries = Vec::new();
    for c in &rep.cpu_reports {
        let smt_rel = format!("proofs/cpu/{}_cpu_proof.smt2", c.fn_name);
        let lean_rel = format!("proofs/cpu/{}_cpu_proof.lean", c.fn_name);
        fs::write(dir.join(&smt_rel), &c.smt2).map_err(|e| e.to_string())?;
        fs::write(dir.join(&lean_rel), &c.lean4).map_err(|e| e.to_string())?;
        let smt_sha = sha256_hex(c.smt2.as_bytes());
        let lean_sha = sha256_hex(c.lean4.as_bytes());
        file_hashes.insert(smt_rel.clone(), smt_sha.clone());
        file_hashes.insert(lean_rel.clone(), lean_sha.clone());

        // Also emit per-site standalone `.smt2` files matching every `@smp-witness` `vc_sha256`!
        let mut site_files = Vec::new();
        for ob in &c.obligations {
            if ob.kind == crate::verify_ir::ObligationKind::Bounds
                || ob.kind == crate::verify_ir::ObligationKind::CalleeReq
            {
                let safe_id = ob.id.replace('#', "__");
                let site_rel = format!("proofs/cpu/{}.smt2", safe_id);
                fs::write(dir.join(&site_rel), &ob.smt2_vc).map_err(|e| e.to_string())?;
                file_hashes.insert(site_rel.clone(), ob.vc_smt2_sha256.clone());
                site_files.push(format!(
                    "{{\"id\":{},\"path\":{},\"sha256\":{}}}",
                    json_str(&ob.id),
                    json_str(&site_rel),
                    json_str(&ob.vc_smt2_sha256)
                ));
            }
        }

        cpu_entries.push(format!(
            "{{\"fn\":{},\"smt2_path\":{},\"smt2_sha256\":{},\"lean_path\":{},\"lean_sha256\":{},\"proof_key_sha256\":{},\"req_boundary_retained\":{},\"site_vcs\":[{}]}}",
            json_str(&c.fn_name),
            json_str(&smt_rel),
            json_str(&smt_sha),
            json_str(&lean_rel),
            json_str(&lean_sha),
            json_str(&c.proof_key_sha256),
            c.used_req_for_bounds_proof,
            site_files.join(",")
        ));
    }

    let mut gpu_entries = Vec::new();
    for g in &rep.gpu_reports {
        let smt_rel = format!("proofs/gpu/{}_proof.smt2", g.report.kernel);
        let lean_rel = format!("proofs/gpu/{}_proof.lean", g.report.kernel);
        fs::write(dir.join(&smt_rel), &g.report.smt2).map_err(|e| e.to_string())?;
        fs::write(dir.join(&lean_rel), &g.report.lean4).map_err(|e| e.to_string())?;
        let smt_sha = sha256_hex(g.report.smt2.as_bytes());
        let lean_sha = sha256_hex(g.report.lean4.as_bytes());
        file_hashes.insert(smt_rel.clone(), smt_sha.clone());
        file_hashes.insert(lean_rel.clone(), lean_sha.clone());
        gpu_entries.push(format!(
            "{{\"kernel\":{},\"smt2_path\":{},\"smt2_sha256\":{},\"lean_path\":{},\"lean_sha256\":{},\"proof_key_sha256\":{}}}",
            json_str(&g.report.kernel),
            json_str(&smt_rel),
            json_str(&smt_sha),
            json_str(&lean_rel),
            json_str(&lean_sha),
            json_str(&g.proof_key_sha256)
        ));
    }

    let mut tv_entries = Vec::new();
    for tv in tv_reports.iter().filter(|t| t.covered()) {
        let tv_rel = format!("proofs/tv/{}__opt_tv.smt2", tv.fn_name);
        fs::write(dir.join(&tv_rel), &tv.smt2).map_err(|e| e.to_string())?;
        let tv_sha = sha256_hex(tv.smt2.as_bytes());
        file_hashes.insert(tv_rel.clone(), tv_sha.clone());
        tv_entries.push(format!(
            "{{\"fn\":{},\"tv_ok\":{},\"smt2_path\":{},\"smt2_sha256\":{},\"pre_insts\":{},\"post_insts\":{},\"bounds_elided\":{}}}",
            json_str(&tv.fn_name),
            tv.ok,
            json_str(&tv_rel),
            json_str(&tv_sha),
            tv.pre_insts,
            tv.post_insts,
            tv.bounds_elided
        ));
    }

    let witnessed_json: Vec<String> = audit
        .witnessed_sites
        .iter()
        .map(|s| {
            format!(
                "{{\"line\":{},\"id\":{},\"kind\":{},\"vc_sha256\":{},\"req_guard\":{}}}",
                s.line,
                json_str(&s.tag_id),
                json_str(&s.kind),
                json_str(&s.vc_sha256),
                s.req_guard
            )
        })
        .collect();

    // Compute deterministic `cert_root_sha256` chaining source + every emitted artifact hash
    let mut root_buf = format!("schrimp-cert-v1|src={}|", src_sha);
    let mut imported = Vec::new();
    for (p, h) in source_hashes.iter().skip(1) {
        root_buf.push_str(&format!("import:{}={}|", p, h));
        imported.push(format!("{{\"file\":{},\"sha256\":{}}}", json_str(p), json_str(h)));
    }
    let imported = if imported.is_empty() { String::new() } else { format!("  \"imported_sources\": [{}],\n", imported.join(",")) };
    let mut embedded_entries: BTreeMap<&str, &str> = BTreeMap::new();
    for emb in &sources.embed_files {
        embedded_entries.entry(emb.path.as_str()).or_insert(emb.sha256.as_str());
    }
    let mut embedded_json = Vec::new();
    for (p, h) in &embedded_entries {
        root_buf.push_str(&format!("embed:{}={}|", p, h));
        embedded_json.push(format!("{{\"file\":{},\"sha256\":{}}}", json_str(p), json_str(h)));
    }
    let embedded = if embedded_json.is_empty() { String::new() } else { format!("  \"embedded_files\": [{}],\n", embedded_json.join(",")) };
    for (p, h) in &file_hashes {
        root_buf.push_str(&format!("{}={}|", p, h));
    }
    let cert_root_sha256 = sha256_hex(root_buf.as_bytes());

    let manifest = format!(
        "{{\n  \"cert_version\": 1,\n  \"compiler_version\": \"{}\",\n  \"source_file\": {},\n  \"source_sha256\": {},\n{}{}  \"emitted_rust_path\": {},\n  \"emitted_rust_sha256\": {},\n  \"prelude_sha256\": {},\n  \"tcb_audit_ok\": {},\n  \"cert_root_sha256\": {},\n  \"cpu_proofs\": [{}],\n  \"gpu_proofs\": [{}],\n  \"mid_ir_tv_proofs\": [{}],\n  \"witnessed_unsafe_sites\": [{}]\n}}\n",
        crate::VERSION,
        json_str(src_file),
        json_str(&src_sha),
        imported,
        embedded,
        json_str(&rs_rel),
        json_str(&rs_sha),
        json_str(&audit.prelude_sha256),
        audit.ok,
        json_str(&cert_root_sha256),
        cpu_entries.join(","),
        gpu_entries.join(","),
        tv_entries.join(","),
        witnessed_json.join(",")
    );

    let cert_path = dir.join(format!("{}.smp.cert.json", stem));
    fs::write(&cert_path, manifest).map_err(|e| e.to_string())?;
    Ok((cert_path.display().to_string(), cert_root_sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The witness of a pointer that a caller gave stands for a test, so without the test it is worth nothing.
    #[test]
    fn a_pointer_of_a_caller_needs_its_test() {
        let audit = |line: String| audit_emitted_rust(&format!("{}\n{}\n", GENERATED_USER_CODE_MARKER, line));
        let test = "assert!(__smp_ffi_slice_ok::<smp_user::Box>(b__ptr as usize, 1), \"bad\");";
        for kind in [UnsafeSiteKind::FfiBoundarySlice, UnsafeSiteKind::FfiBoundaryValue] {
            let site = format!("{} unsafe {{ &*b__ptr }}", ffi_tag("b", kind));
            let good = audit(format!("let b = {{ {} {} }};", test, site));
            assert!(good.ok && good.witnessed_sites.len() == 1, "{:?}", good.untagged_violations);
            assert!(!audit(format!("let b = {{ {} }};", site)).ok);
            assert!(!audit(format!("let b = {{ {} {} }};", site, test)).ok);
            assert!(!audit(format!("let b = {{ {} unsafe {{ &*b__ptr }} }};", test)).ok);
        }
    }

    fn violations(user: &str) -> usize {
        audit_emitted_rust(&format!("{}\n{}", GENERATED_USER_CODE_MARKER, user)).untagged_violations.len()
    }

    #[test]
    fn avx2_code_needs_the_test_for_avx2_on_the_line_of_the_call() {
        let call = avx2_call("f", "::<T>(xs, k)", (3, 9));
        let build = avx2_fn("f", "<T: Copy>(xs: &mut [T], k: f32) -> f32", "::<T>(xs, k)");
        let rep = audit_emitted_rust(&format!("{}\n    {}\n    {}\n", GENERATED_USER_CODE_MARKER, call, build));
        assert!(rep.ok, "{:?}", rep.untagged_violations);
        let kinds: Vec<&str> = rep.witnessed_sites.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, ["CpuFeatureCall"]);
        assert_eq!(rep.witnessed_sites[0].vc_sha256, "none");

        let bad = [
            // The call without its test, behind another test, behind a wider one, behind its opposite.
            call.replace(AVX2_TEST, "{ "),
            call.replace("\"avx2\"", "\"sse2\""),
            call.replace("\"avx2\")", "\"avx2\") || true"),
            call.replace("if std", "if !std"),
            // Another function than the tag names, a second call, code between the test and the call.
            call.replace("__smp_avx2_f", "__smp_avx2_g"),
            call.replace("xs, k", "xs, k); __smp_avx2_g("),
            call.replace("xs, k", "danger(xs), k"),
            call.replace("return", "xs = ys; return"),
            call.replace("vc_sha256=none", "*/ danger(); /* vc_sha256=none"),
            // The tag of another kind, and this tag on other unsafe code.
            call.replace("CpuFeatureCall", "FfiBoundarySlice"),
            call.replace("__smp_avx2_f::<T>(xs, k)", "*xs.__smp_get_unchecked(k)"),
            // A build with more features than the test asks for, or with a body of its own.
            build.replace("\"avx2\"", "\"avx2,fma\""),
            build.replace("{ __smp_any_f", "{ __smp_any_g"),
            build.replace("{ __smp_any_f", "{ danger(); __smp_any_f"),
            build.replace("{ __smp_any_f", "{ danger(); { __smp_any_f"),
            "unsafe { __smp_avx2_f(xs, k) }".to_string(),
            "let g = __smp_avx2_f;".to_string(),
            "#[target_feature(enable = \"avx2\")]".to_string(),
        ];
        for b in &bad {
            assert_eq!(violations(b), 1, "the audit let this pass: {}", b);
        }
    }
}
