//! Cryptographic `Schrimp.lock` (`LOCK001`–`LOCK004`) + Hermetic Content-Addressed
//! Build Cache (`.schrimp-cache/v1/`) using zero-dep FIPS 180-4 SHA-256 (Track 14 §4).

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::{Expr, ExprKind, Item, ParamMode};
use crate::ast_walk::{Visit, walk_block, walk_expr};
use crate::db::compute_sig_sha256;
use crate::lexer::lex;
use crate::manifest::SchrimpManifest;
use crate::parser::Parser;
use crate::resolver::{locate_module_file, resolve_embed_disk, validate_embed_rel_path};
use crate::sha256::sha256_hex;
use crate::span::{Diagnostic, Span, json_str};

#[derive(Debug, Clone)]
pub struct LockModuleEntry {
    pub path: String,
    pub sha256: String,
    pub sig_sha256: String,
    pub caps_used: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LockAssetEntry {
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct SchrimpLock {
    pub lock_version: u32,
    pub compiler_version: String,
    pub edition: String,
    pub manifest_sha256: String,
    pub caps_allow: Vec<String>,
    pub modules: Vec<LockModuleEntry>,
    pub assets: Vec<LockAssetEntry>,
}

fn normalize_posix_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn collect_embed_paths(prog: &crate::ast::Program, include_tests: bool) -> Vec<String> {
    struct Find(Vec<String>);
    impl Visit for Find {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::Call { callee, args } = &e.kind {
                if let ExprKind::Ident(n) = &callee.kind {
                    if matches!(n.as_str(), "embed_bytes" | "embed_text") && args.len() == 1 {
                        if let ExprKind::Str(s) = &args[0].expr.kind {
                            self.0.push(s.clone());
                        }
                    }
                }
            }
            true
        }
    }
    let mut f = Find(Vec::new());
    for item in &prog.items {
        match item {
            Item::Const(c) => walk_expr(&mut f, &c.value),
            Item::Fn(func) => walk_block(&mut f, &func.body),
            Item::Test(t) if include_tests => walk_block(&mut f, &t.body),
            _ => {}
        }
    }
    f.0
}

/// Collects the entry module + transitively imported sibling `.smp` modules deterministically.
pub fn collect_module_entries(entry_file: &str) -> Result<Vec<LockModuleEntry>, String> {
    Ok(collect_project_inputs(entry_file)?.0)
}

/// Collects all sibling `.smp` modules AND embedded disk files deterministically.
pub fn collect_project_inputs(entry_file: &str) -> Result<(Vec<LockModuleEntry>, Vec<LockAssetEntry>), String> {
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: Vec<(PathBuf, bool)> = vec![(PathBuf::from(entry_file), true)];
    let mut entries: Vec<LockModuleEntry> = Vec::new();
    let mut assets_map: BTreeMap<String, String> = BTreeMap::new();

    while let Some((path, is_entry)) = queue.pop() {
        let canon = path.clone();
        if !visited.insert(canon.clone()) {
            continue;
        }
        let raw_bytes = fs::read(&path).map_err(|e| format!("failed to read `{}`: {}", path.display(), e))?;
        let src = String::from_utf8_lossy(&raw_bytes).into_owned();
        let sha = sha256_hex(&raw_bytes);
        let (tokens, _) = lex(&src);
        let mut parser = Parser::new(tokens);
        let prog = parser.parse_program();
        let sig_sha = compute_sig_sha256(&prog);

        let mut caps = BTreeSet::new();
        for item in &prog.items {
            if let Item::Fn(f) = item {
                for p in &f.sig.params {
                    if p.mode == ParamMode::Cap {
                        caps.insert(p.ty.format());
                    }
                }
            }
        }

        if let Some(parent) = path.parent() {
            let base = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
            for u in &prog.uses {
                if u.path.first().is_some_and(|s| s == "std") {
                    continue;
                }
                queue.extend(locate_module_file(base, &u.path).map(|file| (parent.join(file), false)));
            }
            for raw_rel in collect_embed_paths(&prog, is_entry) {
                if validate_embed_rel_path("embed_bytes", &raw_rel).is_ok() {
                    if let Ok(resolved) = resolve_embed_disk(base, &raw_rel) {
                        if let Ok(ebytes) = fs::read(&resolved) {
                            let asset_path = normalize_posix_path(&parent.join(&raw_rel));
                            assets_map.entry(asset_path).or_insert_with(|| sha256_hex(&ebytes));
                        }
                    }
                }
            }
        }

        entries.push(LockModuleEntry {
            path: normalize_posix_path(&path),
            sha256: sha,
            sig_sha256: sig_sha,
            caps_used: caps.into_iter().collect(),
        });
    }

    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let assets: Vec<LockAssetEntry> = assets_map
        .into_iter()
        .map(|(path, sha256)| LockAssetEntry { path, sha256 })
        .collect();
    Ok((entries, assets))
}

/// Generates a deterministic, cross-OS-identical `Schrimp.lock` TOML document.
pub fn generate_lockfile(entry_file: &str, manifest: &SchrimpManifest, lock_path: &Path) -> Result<SchrimpLock, String> {
    let (modules, assets) = collect_project_inputs(entry_file)?;
    let manifest_sha256 = manifest
        .path
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .map(|b| sha256_hex(&b))
        .unwrap_or_else(|| sha256_hex(b""));
    let mut caps_allow: Vec<String> = manifest
        .allowed_caps
        .as_ref()
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    caps_allow.sort();

    let lock = SchrimpLock {
        lock_version: 1,
        compiler_version: crate::VERSION.to_string(),
        edition: manifest.edition.clone().unwrap_or_else(|| "2027-preview".to_string()),
        manifest_sha256,
        caps_allow,
        modules,
        assets,
    };

    let mut out = String::new();
    out.push_str("# Auto-generated by `schrimp lock` — DO NOT EDIT MANUALLY\n");
    out.push_str(&format!("lock_version = {}\n\n", lock.lock_version));
    out.push_str("[compiler]\n");
    out.push_str(&format!("version = {:?}\n", lock.compiler_version));
    out.push_str(&format!("edition = {:?}\n\n", lock.edition));
    out.push_str("[manifest]\n");
    out.push_str(&format!("sha256 = {:?}\n", lock.manifest_sha256));
    let allow_strs: Vec<String> = lock.caps_allow.iter().map(|c| format!("{:?}", c)).collect();
    out.push_str(&format!("caps_allow = [{}]\n\n", allow_strs.join(", ")));

    for m in &lock.modules {
        out.push_str("[[module]]\n");
        out.push_str(&format!("path = {:?}\n", m.path));
        out.push_str(&format!("sha256 = {:?}\n", m.sha256));
        out.push_str(&format!("sig_sha256 = {:?}\n", m.sig_sha256));
        let cs: Vec<String> = m.caps_used.iter().map(|c| format!("{:?}", c)).collect();
        out.push_str(&format!("caps_used = [{}]\n\n", cs.join(", ")));
    }

    for a in &lock.assets {
        out.push_str("[[asset]]\n");
        out.push_str(&format!("path = {:?}\n", a.path));
        out.push_str(&format!("sha256 = {:?}\n\n", a.sha256));
    }

    fs::write(lock_path, &out).map_err(|e| format!("failed to write {}: {}", lock_path.display(), e))?;
    Ok(lock)
}

fn parse_quoted_str(val: &str) -> String {
    let t = val.trim();
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_str_array(val: &str) -> Vec<String> {
    let t = val.trim().trim_start_matches('[').trim_end_matches(']');
    t.split(',')
        .map(|s| parse_quoted_str(s))
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn load_lockfile(lock_path: &Path) -> Result<SchrimpLock, Diagnostic> {
    let raw = fs::read_to_string(lock_path).map_err(|_| {
        Diagnostic::error(
            "LOCK004",
            format!("missing lockfile `{}`; run `schrimp lock <file.smp>` first", lock_path.display()),
            Span::new(0, 0),
            "create Schrimp.lock before running with --locked",
        )
    })?;

    let mut lock_version = 0u32;
    let mut compiler_version = String::new();
    let mut edition = String::new();
    let mut manifest_sha256 = String::new();
    let mut caps_allow = Vec::new();
    let mut modules: Vec<LockModuleEntry> = Vec::new();
    let mut assets: Vec<LockAssetEntry> = Vec::new();
    let mut section = String::new();
    let mut cur_mod: Option<LockModuleEntry> = None;
    let mut cur_asset: Option<LockAssetEntry> = None;

    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l == "[[module]]" {
            if let Some(m) = cur_mod.take() {
                modules.push(m);
            }
            if let Some(a) = cur_asset.take() {
                assets.push(a);
            }
            cur_mod = Some(LockModuleEntry {
                path: String::new(),
                sha256: String::new(),
                sig_sha256: String::new(),
                caps_used: Vec::new(),
            });
            section = "module".to_string();
            continue;
        }
        if l == "[[asset]]" {
            if let Some(m) = cur_mod.take() {
                modules.push(m);
            }
            if let Some(a) = cur_asset.take() {
                assets.push(a);
            }
            cur_asset = Some(LockAssetEntry {
                path: String::new(),
                sha256: String::new(),
            });
            section = "asset".to_string();
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            if let Some(m) = cur_mod.take() {
                modules.push(m);
            }
            if let Some(a) = cur_asset.take() {
                assets.push(a);
            }
            section = l[1..l.len() - 1].to_string();
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            match (section.as_str(), k) {
                ("", "lock_version") => lock_version = v.parse().unwrap_or(0),
                ("compiler", "version") => compiler_version = parse_quoted_str(v),
                ("compiler", "edition") => edition = parse_quoted_str(v),
                ("manifest", "sha256") => manifest_sha256 = parse_quoted_str(v),
                ("manifest", "caps_allow") => caps_allow = parse_str_array(v),
                ("module", "path") => { if let Some(m) = &mut cur_mod { m.path = parse_quoted_str(v); } }
                ("module", "sha256") => { if let Some(m) = &mut cur_mod { m.sha256 = parse_quoted_str(v); } }
                ("module", "sig_sha256") => { if let Some(m) = &mut cur_mod { m.sig_sha256 = parse_quoted_str(v); } }
                ("module", "caps_used") => { if let Some(m) = &mut cur_mod { m.caps_used = parse_str_array(v); } }
                ("asset", "path") => { if let Some(a) = &mut cur_asset { a.path = parse_quoted_str(v); } }
                ("asset", "sha256") => { if let Some(a) = &mut cur_asset { a.sha256 = parse_quoted_str(v); } }
                _ => {}
            }
        }
    }
    if let Some(m) = cur_mod {
        modules.push(m);
    }
    if let Some(a) = cur_asset {
        assets.push(a);
    }
    if lock_version != 1 {
        return Err(Diagnostic::error(
            "LOCK004",
            format!("unsupported `lock_version = {}` in `{}` (expected 1)", lock_version, lock_path.display()),
            Span::new(0, 0),
            "regenerate Schrimp.lock with `schrimp lock`",
        ));
    }
    Ok(SchrimpLock {
        lock_version,
        compiler_version,
        edition,
        manifest_sha256,
        caps_allow,
        modules,
        assets,
    })
}

/// Verifies source hashes and capability ceilings against `Schrimp.lock` (`LOCK001`–`LOCK004`).
pub fn verify_locked(entry_file: &str, manifest: &SchrimpManifest, lock_path: &Path) -> Vec<Diagnostic> {
    let lock = match load_lockfile(lock_path) {
        Ok(l) => l,
        Err(d) => return vec![d],
    };
    let mut diags = Vec::new();
    let locked_caps: BTreeSet<&str> = lock.caps_allow.iter().map(|s| s.as_str()).collect();

    if let Some(allowed) = &manifest.allowed_caps {
        for c in allowed {
            if !locked_caps.contains(c.as_str()) {
                diags.push(Diagnostic::error(
                    "LOCK003",
                    format!("capability `{}` in Schrimp.toml escalates beyond pinned Schrimp.lock ceiling", c),
                    Span::new(0, 0),
                    "re-audit capability escalation and run `schrimp lock` explicitly",
                ));
            }
        }
    }

    let (current, current_assets) = match collect_project_inputs(entry_file) {
        Ok(m) => m,
        Err(e) => {
            diags.push(Diagnostic::error("LOCK004", e, Span::new(0, 0), "failed reading module graph"));
            return diags;
        }
    };
    let locked_map: BTreeMap<&str, &LockModuleEntry> =
        lock.modules.iter().map(|m| (m.path.as_str(), m)).collect();

    for cur in &current {
        match locked_map.get(cur.path.as_str()) {
            None => {
                diags.push(Diagnostic::error(
                    "LOCK002",
                    format!("unlocked module `{}` is not pinned in `{}`", cur.path, lock_path.display()),
                    Span::new(0, 0),
                    "run `schrimp lock` to pin new modules",
                ));
            }
            Some(pinned) => {
                if cur.sha256 != pinned.sha256 {
                    diags.push(Diagnostic::error(
                        "LOCK001",
                        format!(
                            "SHA-256 mismatch for `{}` (expected {}, got {})",
                            cur.path,
                            &pinned.sha256[..12],
                            &cur.sha256[..12]
                        ),
                        Span::new(0, 0),
                        "file was modified since `Schrimp.lock` was sealed",
                    ));
                }
                let pinned_caps: BTreeSet<&str> = pinned.caps_used.iter().map(|s| s.as_str()).collect();
                for c in &cur.caps_used {
                    if !pinned_caps.contains(c.as_str()) {
                        diags.push(Diagnostic::error(
                            "LOCK003",
                            format!("module `{}` escalated capability `{}` not pinned in Schrimp.lock", cur.path, c),
                            Span::new(0, 0),
                            "review new capability usage and re-lock explicitly",
                        ));
                    }
                }
            }
        }
    }

    let locked_assets: BTreeMap<&str, &str> =
        lock.assets.iter().map(|a| (a.path.as_str(), a.sha256.as_str())).collect();
    for cur in &current_assets {
        match locked_assets.get(cur.path.as_str()) {
            None => {
                diags.push(Diagnostic::error(
                    "LOCK002",
                    format!("unlocked embedded file `{}` is not pinned in `{}`", cur.path, lock_path.display()),
                    Span::new(0, 0),
                    "run `schrimp lock` to pin embedded files",
                ));
            }
            Some(&pinned_sha) if cur.sha256 != pinned_sha => {
                diags.push(Diagnostic::error(
                    "LOCK001",
                    format!(
                        "SHA-256 mismatch for embedded file `{}` (expected {}, got {})",
                        cur.path,
                        &pinned_sha[..12.min(pinned_sha.len())],
                        &cur.sha256[..12.min(cur.sha256.len())]
                    ),
                    Span::new(0, 0),
                    "embedded file was modified since `Schrimp.lock` was sealed",
                ));
            }
            Some(_) => {}
        }
    }
    diags
}

// --- Hermetic Content-Addressed Build Cache (`.schrimp-cache/v1/`) ---

pub fn cache_root_dir() -> PathBuf {
    if let Ok(d) = env::var("SCHRIMP_CACHE_DIR") {
        PathBuf::from(d).join("v1")
    } else {
        PathBuf::from(".schrimp-cache").join("v1")
    }
}

pub fn compute_cas_key(
    target: &str,
    release: bool,
    native_cpu: bool,
    manifest: &SchrimpManifest,
    entry_file: &str,
) -> Option<String> {
    let (modules, assets) = collect_project_inputs(entry_file).ok()?;
    let mut payload = String::new();
    payload.push_str("schrimp-cas-v1\0");
    payload.push_str(crate::VERSION);
    payload.push('\0');
    payload.push_str(target);
    payload.push('\0');
    payload.push_str(env::consts::OS);
    payload.push('-');
    payload.push_str(env::consts::ARCH);
    payload.push('\0');
    payload.push_str(if release { "rel\0" } else { "dbg\0" });
    payload.push_str(if native_cpu { "native-cpu\0" } else { "generic-cpu\0" });
    if let Some(caps) = &manifest.allowed_caps {
        let mut sorted: Vec<&str> = caps.iter().map(|s| s.as_str()).collect();
        sorted.sort();
        payload.push_str(&sorted.join(","));
    }
    payload.push('\0');
    for m in &modules {
        payload.push_str(&m.path);
        payload.push('\0');
        payload.push_str(&m.sha256);
        payload.push('\0');
    }
    for a in &assets {
        payload.push_str("asset:");
        payload.push_str(&a.path);
        payload.push('\0');
        payload.push_str(&a.sha256);
        payload.push('\0');
    }
    Some(sha256_hex(payload.as_bytes()))
}

pub fn cas_try_restore(key: &str, out_dir: &Path, expected_files: &[&str]) -> bool {
    let entry_dir = cache_root_dir().join(&key[..2]).join(key);
    if !entry_dir.is_dir() {
        return false;
    }
    for fname in expected_files {
        if !entry_dir.join(fname).is_file() {
            return false;
        }
    }
    let _ = fs::create_dir_all(out_dir);
    for fname in expected_files {
        if fs::copy(entry_dir.join(fname), out_dir.join(fname)).is_err() {
            return false;
        }
    }
    true
}

pub fn cas_store(key: &str, out_dir: &Path, files: &[&str]) {
    let root = cache_root_dir();
    let final_dir = root.join(&key[..2]).join(key);
    if final_dir.is_dir() {
        return;
    }
    let tmp_dir = root
        .join("tmp")
        .join(format!("{}-{}", std::process::id(), &key[..8]));
    if fs::create_dir_all(&tmp_dir).is_err() {
        return;
    }
    for fname in files {
        let src = out_dir.join(fname);
        if src.is_file() {
            let _ = fs::copy(&src, tmp_dir.join(fname));
        }
    }
    if let Some(parent) = final_dir.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(&tmp_dir, &final_dir).is_err() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

pub fn cas_status_json() -> String {
    let root = cache_root_dir();
    let mut entries = 0usize;
    let mut total_bytes = 0u64;
    let mut proof_entries = 0usize;
    let mut proof_bytes = 0u64;
    if let Ok(rd) = fs::read_dir(&root) {
        for shard in rd.flatten() {
            let fname = shard.file_name();
            if fname == "tmp" {
                continue;
            }
            if fname == "proofs" {
                if let Ok(pfiles) = fs::read_dir(shard.path()) {
                    for pf in pfiles.flatten() {
                        if pf.path().is_file() {
                            proof_entries += 1;
                            proof_bytes += pf.metadata().map(|m| m.len()).unwrap_or(0);
                        }
                    }
                }
                continue;
            }
            if let Ok(sub) = fs::read_dir(shard.path()) {
                for ent in sub.flatten() {
                    if ent.path().is_dir() {
                        entries += 1;
                        if let Ok(files) = fs::read_dir(ent.path()) {
                            for f in files.flatten() {
                                total_bytes += f.metadata().map(|m| m.len()).unwrap_or(0);
                            }
                        }
                    }
                }
            }
        }
    }
    // Also count v2 read-trace proof certificates under `.schrimp-cache/v2/proofs`
    let v2_proofs = PathBuf::from(".schrimp-cache").join("v2").join("proofs");
    if let Ok(pfiles) = fs::read_dir(&v2_proofs) {
        for pf in pfiles.flatten() {
            if pf.path().is_file() {
                proof_entries += 1;
                proof_bytes += pf.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    format!(
        "{{\"cache_dir\":{},\"entries\":{},\"bytes\":{},\"proof_entries\":{},\"proof_bytes\":{}}}",
        json_str(&root.display().to_string()),
        entries,
        total_bytes,
        proof_entries,
        proof_bytes
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockfile_and_cas_track_embedded_assets() {
        let dir = std::env::temp_dir().join(format!("smp-lock-embed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let data = dir.join("font.bin");
        let entry = dir.join("app.smp");
        let lock_path = dir.join("Schrimp.lock");
        let src = "mod app;\nconst FONT: []u8 = embed_bytes(\"font.bin\");\npub fn n() usize { ret FONT.len; }\n";
        fs::write(&data, b"abcd").unwrap();
        fs::write(&entry, src).unwrap();

        let manifest = SchrimpManifest::default();
        let entry_s = entry.to_str().unwrap();
        let lock = generate_lockfile(entry_s, &manifest, &lock_path).unwrap();
        assert_eq!(lock.assets.len(), 1);
        assert_eq!(lock.assets[0].path, normalize_posix_path(&data));

        let ok_diags = verify_locked(entry_s, &manifest, &lock_path);
        assert!(ok_diags.is_empty(), "{:?}", ok_diags);

        let cas1 = compute_cas_key("native", false, false, &manifest, entry_s).unwrap();

        fs::write(&data, b"abce").unwrap();
        let cas2 = compute_cas_key("native", false, false, &manifest, entry_s).unwrap();
        assert_ne!(cas1, cas2, "CAS key must change when embedded file changes");

        let bad_diags = verify_locked(entry_s, &manifest, &lock_path);
        assert!(bad_diags.iter().any(|d| d.code == "LOCK001"), "expected LOCK001: {:?}", bad_diags);

        // Adding a new unpinned embedded file triggers LOCK002.
        fs::write(&data, b"abcd").unwrap();
        fs::write(dir.join("extra.txt"), b"hi").unwrap();
        let src2 = "mod app;\nconst FONT: []u8 = embed_bytes(\"font.bin\");\nconst EXTRA: str = embed_text(\"extra.txt\");\npub fn n() usize { ret FONT.len + EXTRA.len; }\n";
        fs::write(&entry, src2).unwrap();
        let extra_diags = verify_locked(entry_s, &manifest, &lock_path);
        assert!(extra_diags.iter().any(|d| d.code == "LOCK002"), "expected LOCK002: {:?}", extra_diags);

        let _ = fs::remove_dir_all(&dir);
    }
}
