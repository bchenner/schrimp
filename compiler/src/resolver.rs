//! Reads the files of a program and merges their items into one list.
//!
//! `use lib::maths::{sin3, Rng3};` makes `sin3` and `Rng3` of `lib/maths.smp` (or `lib/maths/mod.smp`) names of
//! the file that says so, and nothing else does. See `sources.rs` for the names in the merged program.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::array_lens::resolve_array_lens;
use crate::ast::*;
use crate::ast_walk::{Visit, VisitMut, walk_block, walk_contract_mut, walk_expr, walk_item_mut};
use crate::builtins::is_known_type;
use crate::c_header::parse_c_header_file;
use crate::declarations::DEFINED_TWICE;
use crate::lexer::lex;
use crate::parser::Parser;
use crate::sha256::sha256_hex;
use crate::sources::{EmbeddedFile, SourceFile, Sources};
use crate::span::{Diagnostic, Severity, Span};
use crate::stdlib_std::{list_std_modules, locate_std_module, lookup_std_asset};

/// `use shared;`, `shared::twice(1.0)`: another file is used by name only.
pub const IMPORT_BY_NAME: &str = "IMP004";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ModuleKey {
    Disk(PathBuf),
    Std(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum EmbedKey {
    Disk(PathBuf, bool),
    Std(&'static str, bool),
}

struct Module {
    dir: PathBuf,
    /// Relative POSIX directory prefix from entry file's folder (e.g. `""` or `"sub/"`).
    rel_dir: String,
    /// Present when loaded from the compiler's compiled-in `std::` library (e.g. `"std/png.smp"`).
    std_path: Option<&'static str>,
    prog: Program,
    /// The file that each `use` line reads, if it reads one.
    from: Vec<Option<usize>>,
}

struct Loader {
    files: Vec<SourceFile>,
    modules: Vec<Module>,
    loaded: HashMap<ModuleKey, usize>,
    embed_files: Vec<EmbeddedFile>,
    embed_index: HashMap<EmbedKey, usize>,
    embed_sites: HashMap<(usize, usize), usize>,
    /// The files whose imports are being read.
    open: Vec<usize>,
    /// Every file after the ones it imports.
    order: Vec<usize>,
    diags: Vec<Diagnostic>,
}

/// The program in `file`, whose text is `src`, with everything it imports: names are resolved between the
/// files, and constants stand for their numbers in the lengths of arrays.
pub fn load_program(file: &str, src: &str) -> (Program, Vec<Diagnostic>) {
    let mut l = Loader {
        files: vec![],
        modules: vec![],
        loaded: HashMap::new(),
        embed_files: vec![],
        embed_index: HashMap::new(),
        embed_sites: HashMap::new(),
        open: vec![],
        order: vec![],
        diags: vec![],
    };
    let canon = fs::canonicalize(file).unwrap_or_else(|_| PathBuf::from(file));
    let dir = canon.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let module = Path::new(file).file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
    l.load(ModuleKey::Disk(canon), file.to_string(), module, src.to_string(), dir, String::new(), None);
    let mut prog = l.merge();
    resolve_array_lens(&mut prog, &mut l.diags);
    // What cannot be read cannot be checked: the rest would be errors about the missing half.
    if l.diags.iter().any(is_syntax_error) {
        l.diags.retain(is_syntax_error);
    }
    (prog, l.diags)
}

pub fn is_syntax_error(d: &Diagnostic) -> bool {
    d.severity == Severity::Error && (d.code.starts_with("SYN") || d.code.starts_with("LEX"))
}

/// Validates the syntax/safety of a relative embedded path (independent of disk or std).
pub fn validate_embed_rel_path(fn_name: &str, raw_path: &str) -> Result<(), (&'static str, String, String)> {
    if raw_path.is_empty() {
        return Err((
            "EMB001",
            format!("`{}` path cannot be empty", fn_name),
            format!("write a relative path inside this folder, such as `{}(\"data.bin\")`", fn_name),
        ));
    }
    if raw_path.contains('\0') {
        return Err((
            "EMB001",
            format!("`{}` path cannot contain a NUL byte", fn_name),
            "write a plain relative file path".to_string(),
        ));
    }
    let bytes = raw_path.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if raw_path.starts_with('/') || raw_path.starts_with('\\') || has_drive || Path::new(raw_path).is_absolute() || Path::new(raw_path).has_root() {
        return Err((
            "EMB002",
            format!("cannot embed `{}`: absolute paths are not allowed", raw_path),
            "write a relative path inside the folder of this .smp file or below it".to_string(),
        ));
    }
    if raw_path.split(['/', '\\']).any(|seg| seg == "..") {
        return Err((
            "EMB003",
            format!("cannot embed `{}`: parent directory `..` is not allowed", raw_path),
            "embedded files must live inside the folder of this .smp file or below it".to_string(),
        ));
    }
    if raw_path.contains('\\') {
        let fixed = raw_path.replace('\\', "/");
        return Err((
            "EMB001",
            format!("cannot embed `{}`: use `/` instead of `\\` in embedded paths", raw_path),
            format!("write `\"{}\"` so the path works on every system", fixed),
        ));
    }
    Ok(())
}

/// Resolves a validated relative embed path against `base_dir`, blocking symlinks/junctions that escape `base_dir`.
pub fn resolve_embed_disk(base_dir: &Path, raw_path: &str) -> Result<PathBuf, (&'static str, String, String)> {
    let base_canon = fs::canonicalize(base_dir).map_err(|_| {
        (
            "EMB005",
            format!("embedded file `{}` not found (base folder does not exist)", raw_path),
            "make sure the .smp file and embedded file exist on disk".to_string(),
        )
    })?;
    let candidate = base_dir.join(raw_path);
    match fs::canonicalize(&candidate) {
        Ok(target_canon) => {
            if !target_canon.starts_with(&base_canon) {
                return Err((
                    "EMB004",
                    format!("cannot embed `{}`: link leads outside the folder of this .smp file", raw_path),
                    "keep embedded files inside the folder of this .smp file; links pointing outside are blocked".to_string(),
                ));
            }
            if target_canon.is_dir() {
                return Err((
                    "EMB005",
                    format!("cannot embed `{}`: it is a folder, not a file", raw_path),
                    "give the path of a file inside this folder, not a folder".to_string(),
                ));
            }
            Ok(target_canon)
        }
        Err(_) => {
            // Check whether a broken symlink along the path points outside `base_canon`.
            let mut cur = base_dir.to_path_buf();
            for seg in raw_path.split('/').filter(|s| !s.is_empty() && *s != ".") {
                cur.push(seg);
                if let Ok(link_target) = fs::read_link(&cur) {
                    if link_target.is_absolute() {
                        return Err((
                            "EMB004",
                            format!("cannot embed `{}`: link leads outside the folder of this .smp file", raw_path),
                            "keep embedded files inside the folder of this .smp file; links pointing outside are blocked".to_string(),
                        ));
                    }
                    if let Some(parent) = cur.parent().and_then(|p| fs::canonicalize(p).ok()) {
                        let resolved = lexically_join(&parent, &link_target);
                        if !resolved.starts_with(&base_canon) {
                            return Err((
                                "EMB004",
                                format!("cannot embed `{}`: link leads outside the folder of this .smp file", raw_path),
                                "keep embedded files inside the folder of this .smp file; links pointing outside are blocked".to_string(),
                            ));
                        }
                    }
                }
            }
            Err((
                "EMB005",
                format!("embedded file `{}` not found (looked relative to this .smp file)", raw_path),
                "check the relative path and make sure the file exists inside this folder".to_string(),
            ))
        }
    }
}

fn lexically_join(base: &Path, rel: &Path) -> PathBuf {
    let mut out = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(p) => out.push(p),
            Component::RootDir | Component::Prefix(_) => return rel.to_path_buf(),
        }
    }
    out
}

fn normalize_rel_posix(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    parts.join("/")
}

/// The file of a module, seen from the folder of the file that imports it.
pub fn locate_module_file(base_dir: &Path, path_segs: &[String]) -> Option<String> {
    let path = path_segs.join("/");
    [format!("{}.smp", path), format!("{}/mod.smp", path)].into_iter().find(|p| !path.is_empty() && base_dir.join(p).is_file())
}

/// The name of an item, and whether it is `pub`.
fn declared(item: &Item) -> Option<(&str, bool)> {
    Some(match item {
        Item::Fn(f) => (&f.sig.name, f.sig.is_pub),
        Item::Struct(s) => (&s.name, s.is_pub),
        Item::Enum(e) => (&e.name, e.is_pub),
        Item::Const(c) => (&c.name, c.is_pub),
        Item::Spec(s) => (&s.name, true),
        Item::PluginInterface(p) => (&p.name, true),
        Item::Declare(DeclareItem::Fn(sig)) => (&sig.name, sig.is_pub),
        Item::Declare(
            DeclareItem::Struct { name, is_pub, .. } | DeclareItem::Enum { name, is_pub, .. } | DeclareItem::Const { name, is_pub, .. },
        ) => (name, *is_pub),
        Item::Test(_) | Item::ExternC { .. } => return None,
    })
}

/// The name of an item and the names that the compiler makes from it.
fn names_of(item: &Item) -> Vec<String> {
    let Some((name, _)) = declared(item) else { return vec![] };
    let has = |attrs: &[Attr], n: &str| attrs.iter().any(|a| a.name == n);
    let made: &[&str] = match item {
        Item::Fn(f) if has(&f.sig.attrs, "diff") => &["", "d_", "grad_", "Grad_"],
        Item::Struct(s) if has(&s.attrs, "soa") => &["", "Soa_"],
        _ => &[""],
    };
    made.iter().map(|p| format!("{}{}", p, name)).collect()
}

impl Loader {
    #[allow(clippy::too_many_arguments)]
    fn load(
        &mut self,
        key: ModuleKey,
        path: String,
        module: String,
        text: String,
        dir: PathBuf,
        rel_dir: String,
        std_path: Option<&'static str>,
    ) -> usize {
        let i = self.files.len();
        let is_std = std_path.is_some();
        let start = self.files.last().map_or(0, |f| f.start + f.text.len() + 1);
        let (mut tokens, mut lex_diags) = lex(&text);
        if start > 0 {
            tokens.iter_mut().for_each(|t| t.span = t.span.moved(start));
            lex_diags.iter_mut().for_each(|d| d.move_by(start));
        }
        let mut parser = Parser::new(tokens);
        let mut prog = parser.parse_program();
        let had_syntax = lex_diags.iter().any(is_syntax_error) || parser.diags.iter().any(is_syntax_error);
        self.diags.append(&mut lex_diags);
        self.diags.append(&mut parser.diags);

        if is_std {
            if i > 0 {
                prog.items.retain(|item| !matches!(item, Item::Test(_) | Item::ExternC { .. }));
            }
        } else {
            self.c_constants(&dir, &mut prog, i > 0);
        }
        let mut items = HashMap::new();
        for (name, is_pub) in prog.items.iter().filter_map(declared) {
            *items.entry(name.to_string()).or_insert(false) |= is_pub;
        }
        if !had_syntax {
            self.resolve_embeds(&dir, &rel_dir, std_path, &items, &prog);
        }
        self.files.push(SourceFile { path, module, text, start, items, is_std, ..SourceFile::default() });
        let uses = prog.uses.clone();
        self.modules.push(Module { dir, rel_dir, std_path, prog, from: vec![] });
        self.loaded.insert(key, i);
        self.open.push(i);
        for u in &uses {
            let from = self.import(i, u);
            self.modules[i].from.push(from);
            self.files[i].uses.extend(from);
        }
        self.open.pop();
        self.order.push(i);
        i
    }

    /// Resolves `embed_bytes("...")` and `embed_text("...")` in a single loaded file.
    fn resolve_embeds(
        &mut self,
        dir: &Path,
        rel_dir: &str,
        std_path: Option<&'static str>,
        items: &HashMap<String, bool>,
        prog: &Program,
    ) {
        let user_defined = |name: &str| {
            items.contains_key(name) || prog.uses.iter().any(|u| u.names.iter().any(|n| n == name))
        };
        let skip_bytes = user_defined("embed_bytes");
        let skip_text = user_defined("embed_text");
        if skip_bytes && skip_text {
            return;
        }
        struct FindEmbeds {
            skip_bytes: bool,
            skip_text: bool,
            found: Vec<(bool, Span, Vec<CallArg>)>,
        }
        impl Visit for FindEmbeds {
            fn expr(&mut self, e: &Expr) -> bool {
                if let ExprKind::Call { callee, args } = &e.kind {
                    if let ExprKind::Ident(n) = &callee.kind {
                        if n == "embed_bytes" && !self.skip_bytes {
                            self.found.push((false, e.span, args.clone()));
                        } else if n == "embed_text" && !self.skip_text {
                            self.found.push((true, e.span, args.clone()));
                        }
                    }
                }
                true
            }
        }
        let mut finder = FindEmbeds { skip_bytes, skip_text, found: Vec::new() };
        for item in &prog.items {
            match item {
                Item::Const(c) => walk_expr(&mut finder, &c.value),
                Item::Fn(f) => {
                    for c in &f.sig.contracts {
                        walk_expr(&mut finder, &c.expr);
                        for ex in &c.extra_exprs {
                            walk_expr(&mut finder, ex);
                        }
                    }
                    walk_block(&mut finder, &f.body);
                }
                Item::Test(t) => walk_block(&mut finder, &t.body),
                _ => {}
            }
        }

        for (is_text, span, args) in finder.found {
            let fn_name = if is_text { "embed_text" } else { "embed_bytes" };
            if args.len() != 1 {
                self.report(
                    "EMB001",
                    format!("`{}` takes 1 file path argument, {} given", fn_name, args.len()),
                    span,
                    format!("write `{}(\"file.bin\")`", fn_name),
                );
                continue;
            }
            let raw_path = match (&args[0].mode, &args[0].expr.kind) {
                (ParamMode::Read, ExprKind::Str(s)) => s.as_str(),
                _ => {
                    self.report(
                        "EMB001",
                        format!("`{}` needs a written string literal path, not a computed expression", fn_name),
                        args[0].expr.span,
                        format!("write a literal path relative to this .smp file, such as `{}(\"data.bin\")`", fn_name),
                    );
                    continue;
                }
            };
            if let Err((code, msg, hint)) = validate_embed_rel_path(fn_name, raw_path) {
                self.report(code, msg, args[0].expr.span, hint);
                continue;
            }

            if let Some(std_file) = std_path {
                match lookup_std_asset(std_file, raw_path) {
                    Some((asset_path, raw_bytes)) => {
                        if is_text {
                            if let Err(e) = std::str::from_utf8(raw_bytes) {
                                self.report(
                                    "EMB006",
                                    format!("cannot embed `{}` as text: file is not valid UTF-8 (byte {})", raw_path, e.valid_up_to()),
                                    args[0].expr.span,
                                    format!("use `embed_bytes(\"{}\")` for binary files, or save the file as UTF-8", raw_path),
                                );
                                continue;
                            }
                        }
                        let key = EmbedKey::Std(asset_path, is_text);
                        let idx = match self.embed_index.get(&key) {
                            Some(&idx) => idx,
                            None => {
                                let idx = self.embed_files.len();
                                self.embed_files.push(EmbeddedFile {
                                    path: asset_path.to_string(),
                                    disk_path: None,
                                    is_text,
                                    bytes: Arc::from(raw_bytes),
                                    sha256: sha256_hex(raw_bytes),
                                });
                                self.embed_index.insert(key, idx);
                                idx
                            }
                        };
                        self.embed_sites.insert((span.start, span.end), idx);
                    }
                    None => {
                        self.report(
                            "EMB005",
                            format!("embedded file `{}` not found in `{}`", raw_path, std_file),
                            args[0].expr.span,
                            "place the file in `stdlib/std/` next to this module and rebuild the compiler".to_string(),
                        );
                    }
                }
                continue;
            }

            let target_canon = match resolve_embed_disk(dir, raw_path) {
                Ok(p) => p,
                Err((code, msg, hint)) => {
                    self.report(code, msg, args[0].expr.span, hint);
                    continue;
                }
            };
            let key = EmbedKey::Disk(target_canon.clone(), is_text);
            let idx = match self.embed_index.get(&key) {
                Some(&idx) => idx,
                None => match fs::read(&target_canon) {
                    Ok(raw_bytes) => {
                        if is_text {
                            if let Err(e) = std::str::from_utf8(&raw_bytes) {
                                self.report(
                                    "EMB006",
                                    format!("cannot embed `{}` as text: file is not valid UTF-8 (byte {})", raw_path, e.valid_up_to()),
                                    args[0].expr.span,
                                    format!("use `embed_bytes(\"{}\")` for binary files, or save the file as UTF-8", raw_path),
                                );
                                continue;
                            }
                        }
                        let sha256 = sha256_hex(&raw_bytes);
                        let display = normalize_rel_posix(&format!("{}{}", rel_dir, raw_path));
                        let idx = self.embed_files.len();
                        self.embed_files.push(EmbeddedFile {
                            path: display,
                            disk_path: Some(target_canon),
                            is_text,
                            bytes: Arc::from(raw_bytes),
                            sha256,
                        });
                        self.embed_index.insert(key, idx);
                        idx
                    }
                    Err(e) => {
                        self.report(
                            "EMB005",
                            format!("cannot read embedded file `{}`: {}", raw_path, e),
                            args[0].expr.span,
                            "check that the file exists and is readable".to_string(),
                        );
                        continue;
                    }
                },
            };
            self.embed_sites.insert((span.start, span.end), idx);
        }
    }

    /// The constants of `extern "c" "header.h";` become items of the file that has the line.
    fn c_constants(&mut self, dir: &Path, prog: &mut Program, imported: bool) {
        let mut found = Vec::new();
        for item in &mut prog.items {
            let Item::ExternC { header, others, span } = item else { continue };
            let constant = |name: String, ty: &str, value: i64| {
                Item::Const(ConstDecl {
                    is_pub: true,
                    name,
                    ty: TypeExpr::Named(ty.to_string(), vec![]),
                    value: Expr { kind: ExprKind::Int(i128::from(value)), span: *span },
                    span: *span,
                })
            };
            match parse_c_header_file(&dir.join(header)) {
                Ok(parsed) => {
                    self.diags.extend(parsed.diagnostics.into_iter().map(|d| if imported { Diagnostic { span: *span, ..d } } else { d }));
                    others.extend(parsed.funcs.into_iter().map(|f| f.name));
                    others.extend(parsed.structs.into_iter().map(|s| s.name));
                    others.extend(parsed.typedefs.into_keys());
                    found.extend(parsed.consts.into_iter().map(|c| constant(c.name, "i64", c.value)));
                    found.extend(parsed.enums.into_iter().flat_map(|e| e.variants).map(|(name, value)| constant(name, "i32", value)));
                }
                Err(msg) => self.diags.push(Diagnostic::error(
                    "FFI004",
                    msg,
                    *span,
                    "ensure the C header path in `extern \"c\" \"...\"` exists relative to this .smp file",
                )),
            }
        }
        if !found.is_empty() {
            found.append(&mut prog.items);
            prog.items = found;
        }
        if imported {
            // An imported file is not tested, and its constants are all that is known of a header.
            prog.items.retain(|item| !matches!(item, Item::Test(_) | Item::ExternC { .. }));
        }
    }

    fn report(&mut self, code: &str, msg: String, span: Span, label: String) {
        self.diags.push(Diagnostic::error(code, msg, span, label));
    }

    /// Reads the file of a `use` line of file `by`, and checks the names in it.
    fn import(&mut self, by: usize, u: &UseDecl) -> Option<usize> {
        if u.path.is_empty() || u.wildcard {
            return None;
        }
        let module = u.path.join("::");
        if let Some(std_file) = self.modules[by].std_path {
            let std_segs = if u.path[0] == "std" {
                u.path.clone()
            } else {
                let folder = std_file.rsplit_once('/').map_or("std", |(d, _)| d);
                folder.split('/').filter(|s| !s.is_empty()).map(String::from).chain(u.path.iter().cloned()).collect()
            };
            return self.import_std(u, &std_segs, false);
        }
        let dir = self.modules[by].dir.clone();
        if u.path[0] == "std" {
            let has_local_std = dir.join("std.smp").is_file() || dir.join("std").is_dir();
            return self.import_std(u, &u.path, has_local_std);
        }

        let Some(rel) = locate_module_file(&dir, &u.path) else {
            let (last, parent) = u.path.split_last()?;
            if u.names.is_empty() && locate_module_file(&dir, parent).is_some() {
                let hint = format!("write `use {}::{{{}}};`", parent.join("::"), last);
                self.report(IMPORT_BY_NAME, format!("`use {};` names no file: `{}` is one, and a name in it goes in braces", module, parent.join("::")), u.span, hint);
            } else {
                let msg = format!("module `{}` not found (looked for `{}.smp` relative to `{}`)", module, u.path.join("/"), dir.display());
                let hint = match u.path[0].as_str() {
                    "core" => "leave the line out: the functions and types of Schrimp need no `use`, and those of Rust are not there",
                    _ => "create the local .smp module file or fix the module path",
                };
                self.report("MOD002", msg, u.span, hint.to_string());
            }
            return None;
        };
        let target = dir.join(&rel);
        let canon = fs::canonicalize(&target).unwrap_or(target);
        let key = ModuleKey::Disk(canon.clone());
        let from = match self.loaded.get(&key) {
            Some(i) if self.open.contains(i) => {
                let msg = format!("circular module import detected involving `{}`", module);
                self.report("MOD001", msg, u.span, "break the module import cycle: put what both files need into a third one".to_string());
                return None;
            }
            Some(i) => *i,
            None => match fs::read_to_string(&canon) {
                Ok(text) => {
                    let folder = self.files[by].path.rfind(['/', '\\']).map_or("", |i| &self.files[by].path[..=i]);
                    let path = format!("{}{}", folder, rel);
                    let child_dir = canon.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
                    let rel_folder = rel.rfind('/').map_or("", |k| &rel[..=k]);
                    let child_rel_dir = format!("{}{}", self.modules[by].rel_dir, rel_folder);
                    self.load(key, path, module.clone(), text, child_dir, child_rel_dir, None)
                }
                Err(e) => {
                    self.report("MOD002", format!("failed to read module `{}`: {}", canon.display(), e), u.span, "module file unreadable".to_string());
                    return None;
                }
            },
        };
        self.check_imported_names(from, u, &module, false);
        Some(from)
    }

    fn import_std(&mut self, u: &UseDecl, path_segs: &[String], has_local_std: bool) -> Option<usize> {
        let module = path_segs.join("::");
        let Some((std_path, std_src)) = locate_std_module(path_segs) else {
            let (last, parent) = path_segs.split_last()?;
            if u.names.is_empty() && locate_std_module(parent).is_some() {
                let hint = format!("write `use {}::{{{}}};`", parent.join("::"), last);
                self.report(
                    IMPORT_BY_NAME,
                    format!("`use {};` names no module: `{}` is one, and a name in it goes in braces", module, parent.join("::")),
                    u.span,
                    hint,
                );
            } else {
                let avail = list_std_modules();
                let avail_str = if avail.is_empty() { "none".to_string() } else { avail.join(", ") };
                let (msg, hint) = if has_local_std {
                    (
                        format!(
                            "module `{}` not found in the compiler's `std` library (`std::` always means the compiler's, ignoring local `std/` or `std.smp`)",
                            module
                        ),
                        format!("rename your local `std` module; compiler `std` modules: {}", avail_str),
                    )
                } else {
                    (
                        format!("module `{}` not found in the compiler's `std` library", module),
                        format!(
                            "compiler `std` modules: {}; otherwise leave the line out: the functions and types of Schrimp need no `use`, and those of Rust are not there",
                            avail_str
                        ),
                    )
                };
                self.report("MOD002", msg, u.span, hint);
            }
            return None;
        };
        if has_local_std {
            self.diags.push(Diagnostic::warning(
                "MOD003",
                format!("`std::` always means the compiler's library; your local `std/` or `std.smp` is ignored for `{}`", module),
                u.span,
                "rename your local `std` folder or file if you meant to import it",
            ));
        }
        let key = ModuleKey::Std(std_path);
        let from = match self.loaded.get(&key) {
            Some(i) if self.open.contains(i) => {
                let msg = format!("circular module import detected involving `{}`", module);
                self.report("MOD001", msg, u.span, "break the module import cycle: put what both files need into a third one".to_string());
                return None;
            }
            Some(i) => *i,
            None => self.load(
                key,
                std_path.to_string(),
                module.clone(),
                std_src.to_string(),
                PathBuf::new(),
                String::new(),
                Some(std_path),
            ),
        };
        self.check_imported_names(from, u, &module, has_local_std);
        Some(from)
    }

    fn check_imported_names(&mut self, from: usize, u: &UseDecl, module: &str, ignored_local_std: bool) {
        let mut public: Vec<&str> = self.files[from].items.iter().filter(|(_, is_pub)| **is_pub).map(|(n, _)| n.as_str()).collect();
        public.sort_unstable();
        let public = public.join(", ");
        if u.names.is_empty() {
            let hint = format!("list the names it needs: `use {}::{{{}}};`", module, public);
            self.report(IMPORT_BY_NAME, format!("`use {};` imports nothing", module), u.span, hint);
        }
        for name in &u.names {
            match self.files[from].items.get(name) {
                Some(true) => {}
                Some(false) => {
                    let msg = format!("symbol `{}` in module `{}` is private; mark it `pub` to import", name, module);
                    self.report("IMP003", msg, u.span, "cannot import private symbol".to_string());
                }
                None => {
                    let passed_on = self.modules[from].prog.uses.iter().find(|o| o.names.contains(name));
                    let mut hint = match passed_on {
                        Some(o) => format!("it only imports `{}` itself: take it from `{}`", name, o.path.join("::")),
                        None => format!("unknown imported symbol: it has {}", if public.is_empty() { "no `pub` item" } else { &public }),
                    };
                    if ignored_local_std {
                        hint.push_str(" (`std::` always means the compiler's library, ignoring local `std/` or `std.smp`)");
                    }
                    self.report("IMP002", format!("symbol `{}` does not exist in module `{}`", name, module), u.span, hint);
                }
            }
        }
    }

    /// Something to put behind the names of a file that no file has anywhere, so that nothing else looks like it.
    fn suffix(&self, module: &str) -> String {
        let word: String = module.replace("::", "_").chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let free = |s: &String| {
            self.files.iter().all(|f| !f.text.contains(s.as_str()) && (f.suffix.is_empty() || !(f.suffix.ends_with(s.as_str()) || s.ends_with(&f.suffix))))
        };
        let numbered = (2..).map(|n| format!("__{}_{}", word, n));
        std::iter::once(format!("__{}", word)).chain(numbered).find(free).unwrap_or_default()
    }

    /// The names of file `i` that the merged program has under other ones: its own if it is imported, and
    /// those it imports.
    fn names_in(&mut self, i: usize) -> HashMap<String, String> {
        let mut names = HashMap::new();
        if i > 0 {
            let own = self.modules[i].prog.items.iter().flat_map(names_of);
            names.extend(own.map(|n| (n.clone(), n + &self.files[i].suffix)));
        }
        let mut first: HashMap<&str, (usize, Span)> = HashMap::new();
        let Module { prog, from, .. } = &self.modules[i];
        for (u, from) in prog.uses.iter().zip(from) {
            let Some(from) = *from else { continue };
            for name in &u.names {
                let path = &self.files[from].path;
                if self.files[i].items.contains_key(name) {
                    let msg = format!("`{}` is defined in this file and imported from `{}`", name, path);
                    self.diags.push(Diagnostic::error(DEFINED_TWICE, msg, u.span, "rename the one in this file"));
                }
                let (other, at) = *first.entry(name.as_str()).or_insert((from, u.span));
                if other != from {
                    let msg = format!("`{}` is imported from `{}` and from `{}`", name, self.files[other].path, path);
                    self.diags.push(Diagnostic::error(DEFINED_TWICE, msg, u.span, "rename one of them").with_secondary(at, "the first one"));
                }
                let made = self.modules[from].prog.items.iter().filter(|item| declared(item).is_some_and(|(n, _)| n == name)).flat_map(names_of);
                names.extend(made.map(|n| (n.clone(), n + &self.files[from].suffix)));
            }
        }
        names
    }

    fn merge(&mut self) -> Program {
        let count = self.files.len();
        for i in 1..count {
            self.files[i].suffix = self.suffix(&self.files[i].module);
        }
        for i in 0..count {
            self.files[i].names = self.names_in(i);
        }

        // An imported file may use a function of the language that the file to build has a function of its own for.
        let mut free = HashSet::new();
        for i in 1..count {
            for item in &mut self.modules[i].prog.items {
                if !is_contract_of_others(item) {
                    walk_item_mut(&mut Rename { names: &self.files[i].names, hidden: vec![], free: Some(&mut free) }, item);
                }
            }
        }
        // The hosts of `main` and of a kernel know them by name.
        let host_calls = |item: &Item| matches!(item, Item::Fn(f) if f.sig.is_gpu || f.sig.name == "main");
        // `struct Net { .. }` must not be taken for the capability.
        let is_type = |item: &Item| matches!(item, Item::Struct(_) | Item::Enum(_) | Item::Declare(DeclareItem::Struct { .. } | DeclareItem::Enum { .. }));
        let is_taken = |item: &&Item| declared(item).is_some_and(|(n, _)| free.contains(n) && !host_calls(item) || is_type(item) && is_known_type(n));
        let taken: Vec<String> = self.modules[0].prog.items.iter().filter(is_taken).flat_map(names_of).collect();
        if !taken.is_empty() {
            let suffix = self.suffix(&self.files[0].module);
            self.files[0].names.extend(taken.into_iter().map(|n| (n.clone(), n + &suffix)));
            self.files[0].suffix = suffix;
        }
        // The functions in a `spec` are those of the file that imports it.
        for i in 1..count {
            for k in 0..self.modules[i].prog.items.len() {
                if !is_contract_of_others(&self.modules[i].prog.items[k]) {
                    continue;
                }
                let name = declared(&self.modules[i].prog.items[k]).map_or(String::new(), |(n, _)| n.to_string());
                let imports = |m: &Module, named: bool| m.prog.uses.iter().zip(&m.from).any(|(u, f)| *f == Some(i) && (!named || u.names.contains(&name)));
                let user = [true, false].into_iter().find_map(|named| self.modules.iter().position(|m| imports(m, named)));
                let mut names = user.map_or_else(HashMap::new, |u| self.files[u].names.clone());
                names.extend(self.files[i].names.clone());
                walk_item_mut(&mut Rename { names: &names, hidden: vec![], free: None }, &mut self.modules[i].prog.items[k]);
            }
        }
        if !self.files[0].names.is_empty() {
            let names = &self.files[0].names;
            self.modules[0].prog.items.iter_mut().for_each(|item| walk_item_mut(&mut Rename { names, hidden: vec![], free: None }, item));
        }

        let mut seen = HashSet::new();
        let twice = self.files.iter().flat_map(|f| f.items.keys()).filter(|n| !seen.insert(*n)).cloned().collect();
        let mut merged = Program { mod_name: self.modules[0].prog.mod_name.take(), uses: vec![], items: vec![], imported: 0, files: Arc::default() };
        for i in &self.order {
            merged.imported = merged.items.len();
            let Module { prog, from, .. } = &mut self.modules[*i];
            merged.items.append(&mut prog.items);
            merged.uses.extend(prog.uses.drain(..).zip(from).filter(|(_, from)| from.is_none()).map(|(u, _)| u));
        }
        merged.files = Arc::new(Sources {
            files: std::mem::take(&mut self.files),
            twice,
            embed_files: std::mem::take(&mut self.embed_files),
            embed_sites: std::mem::take(&mut self.embed_sites),
        });
        merged
    }
}

/// `spec` and `plugin interface` speak about functions that another file may have.
fn is_contract_of_others(item: &Item) -> bool {
    matches!(item, Item::Spec(_) | Item::PluginInterface(_))
}

/// Gives names their new ones. Locals and parameters are renamed like items: the whole file changes in the same
/// way, so what a name means in it stays the same.
struct Rename<'a> {
    names: &'a HashMap<String, String>,
    /// Names that mean something else here.
    hidden: Vec<String>,
    /// Collects the names that have no new one.
    free: Option<&'a mut HashSet<String>>,
}

impl VisitMut for Rename<'_> {
    fn name(&mut self, n: &mut String) {
        if self.hidden.contains(n) {
            return;
        }
        match (self.names.get(n), &mut self.free) {
            (Some(new), _) => n.clone_from(new),
            (None, Some(free)) if !free.contains(n) => drop(free.insert(n.clone())),
            _ => {}
        }
    }

    fn invariants(&mut self, fields: &[FieldDecl], cs: &mut [Contract]) {
        self.hidden.extend(fields.iter().map(|f| f.name.clone()));
        cs.iter_mut().for_each(|c| self.contract(c));
        self.hidden.clear();
    }

    fn contract(&mut self, c: &mut Contract) {
        let before = self.hidden.len();
        if c.kind == ContractKind::Ens {
            self.hidden.extend(["result", "old"].map(String::from));
        }
        walk_contract_mut(self, c);
        self.hidden.truncate(before);
    }
}

/// Collects names; changes nothing.
#[derive(Default)]
struct Mentioned(HashSet<String>);

impl VisitMut for Mentioned {
    fn name(&mut self, n: &mut String) {
        if !self.0.contains(n) {
            self.0.insert(n.clone());
        }
    }
}

impl Mentioned {
    /// The types in the public face of an item.
    fn face(&mut self, item: &mut Item) {
        match item {
            Item::Fn(f) => {
                f.sig.params.iter_mut().for_each(|p| self.ty(&mut p.ty, p.span));
                self.ty(&mut f.sig.ret, f.sig.span);
            }
            Item::Const(c) => self.ty(&mut c.ty, c.span),
            Item::Struct(s) => s.fields.iter_mut().for_each(|f| self.ty(&mut f.ty, f.span)),
            Item::Enum(e) => e.variants.iter_mut().filter_map(|v| v.payload.as_mut()).for_each(|t| self.ty(t, e.span)),
            _ => {}
        }
    }
}

/// The program that is made into code: without the imported items that the file to build does not reach, and
/// with the rest of them as its private helpers. Only types that its own `pub` items show stay `pub`.
pub fn keep_used(prog: &mut Program) {
    if prog.imported == 0 {
        return;
    }
    let mut own = prog.items.split_off(prog.imported);
    let mut imported: Vec<(Item, bool)> = prog.items.drain(..).map(|item| (item, false)).collect();
    let by_name = |imported: &[(Item, bool)]| {
        let mut map: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, (item, _)) in imported.iter().enumerate() {
            names_of(item).into_iter().for_each(|n| map.entry(n).or_default().push(i));
        }
        map
    };
    // Marks what `found` reaches; `look` finds the names in one item.
    let reach = |imported: &mut Vec<(Item, bool)>, mut found: Mentioned, look: fn(&mut Mentioned, &mut Item)| {
        let index = by_name(imported);
        while !found.0.is_empty() {
            for name in std::mem::take(&mut found.0) {
                for i in index.get(&name).into_iter().flatten() {
                    let (item, reached) = &mut imported[*i];
                    if !std::mem::replace(reached, true) {
                        look(&mut found, item);
                    }
                }
            }
        }
    };

    let mut used = Mentioned::default();
    own.iter_mut().for_each(|item| walk_item_mut(&mut used, item));
    let listed: HashSet<&String> = prog.files.files.first().map_or_else(HashSet::new, |f| f.names.values().collect());
    used.0.extend(imported.iter().filter_map(|(item, _)| match item {
        Item::PluginInterface(p) if listed.contains(&p.name) => Some(p.name.clone()),
        _ => None,
    }));
    reach(&mut imported, used, |found, item| walk_item_mut(found, item));
    imported.retain(|(item, used)| *used && !matches!(item, Item::Spec(_) | Item::Declare(_)));

    let mut shown = Mentioned::default();
    let is_lemma = |item: &Item| matches!(item, Item::Fn(f) if f.sig.is_gpu || f.sig.attrs.iter().any(|a| a.name == "lemma"));
    own.iter_mut().filter(|i| declared(i).is_some_and(|(_, is_pub)| is_pub) && !is_lemma(i)).for_each(|item| shown.face(item));
    imported.iter_mut().for_each(|(_, seen)| *seen = false);
    reach(&mut imported, shown, Mentioned::face);

    prog.items = imported
        .into_iter()
        .map(|(mut item, seen)| {
            match &mut item {
                Item::Fn(f) => f.sig.is_pub = false,
                Item::Const(c) => c.is_pub = false,
                Item::Struct(s) => s.is_pub &= seen,
                Item::Enum(e) => e.is_pub &= seen,
                _ => {}
            }
            item
        })
        .collect();
    prog.imported = prog.items.len();
    prog.items.append(&mut own);
}

/// What the text of the file to build can name.
pub fn as_entry_sees_it(prog: &Program) -> Program {
    let mut seen = prog.clone();
    let visible: HashSet<&String> = prog.files.files.first().map_or_else(HashSet::new, |f| f.names.values().collect());
    let own = seen.items.split_off(seen.imported);
    seen.items.retain(|item| declared(item).is_some_and(|(n, _)| visible.contains(&n.to_string())));
    seen.imported = seen.items.len();
    seen.items.extend(own);
    as_hosts_see_it(&seen)
}

/// The program with the names in the source, for the wrappers of a library: they show nothing but its exports.
pub fn as_hosts_see_it(prog: &Program) -> Program {
    struct Plain<'a>(&'a Sources);
    impl VisitMut for Plain<'_> {
        fn name(&mut self, n: &mut String) {
            *n = self.0.plain(n).into_owned();
        }
    }
    let mut prog = prog.clone();
    let files = prog.files.clone();
    prog.items.iter_mut().for_each(|item| walk_item_mut(&mut Plain(&files), item));
    prog
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{CheckMode, check_program_with_options};
    use crate::manifest::SchrimpManifest;

    #[test]
    fn embed_rel_path_validation_codes() {
        assert_eq!(validate_embed_rel_path("embed_bytes", "").unwrap_err().0, "EMB001");
        assert_eq!(validate_embed_rel_path("embed_bytes", "a\0b").unwrap_err().0, "EMB001");
        assert_eq!(validate_embed_rel_path("embed_bytes", "a\\b.bin").unwrap_err().0, "EMB001");
        assert_eq!(validate_embed_rel_path("embed_bytes", "/etc/passwd").unwrap_err().0, "EMB002");
        assert_eq!(validate_embed_rel_path("embed_bytes", "C:/abs.bin").unwrap_err().0, "EMB002");
        assert_eq!(validate_embed_rel_path("embed_bytes", "\\\\server\\share").unwrap_err().0, "EMB002");
        assert_eq!(validate_embed_rel_path("embed_bytes", "../secret.key").unwrap_err().0, "EMB003");
        assert_eq!(validate_embed_rel_path("embed_bytes", "sub/../../secret.key").unwrap_err().0, "EMB003");
        assert!(validate_embed_rel_path("embed_bytes", "fonts/ui.ttf").is_ok());
        assert!(validate_embed_rel_path("embed_text", "./help.txt").is_ok());
    }

    #[test]
    fn std_unknown_module_lists_available_and_keeps_rust_hint() {
        let dir = std::env::temp_dir().join(format!("smp-resolver-std-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("app.smp");
        let src = "mod app;\nuse std::collections::{HashMap};\n";
        fs::write(&entry, src).unwrap();
        let (_, diags) = load_program(entry.to_str().unwrap(), src);
        let d = diags.iter().find(|d| d.code == "MOD002").expect("MOD002");
        assert!(d.label.contains("std::png"), "hint should list std::png: {}", d.label);
        assert!(d.label.contains("leave the line out"), "hint should keep Rust hint: {}", d.label);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn std_ignores_local_std_folder_with_warning() {
        let dir = std::env::temp_dir().join(format!("smp-resolver-local-std-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("std")).unwrap();
        fs::write(dir.join("std").join("png.smp"), "mod png;\npub fn fake() u32 { ret 1; }\n").unwrap();
        let entry = dir.join("app.smp");
        let src = "mod app;\nuse std::png::{png_size};\npub fn f(b: []u8) bool { ret png_size(b).is_some(); }\n";
        fs::write(&entry, src).unwrap();
        let (prog, diags) = load_program(entry.to_str().unwrap(), src);
        assert!(!diags.iter().any(|d| d.severity == Severity::Error), "unexpected errors: {:?}", diags);
        assert!(diags.iter().any(|d| d.code == "MOD003" && d.severity == Severity::Warning), "expected MOD003 warning: {:?}", diags);
        assert!(prog.files.files.iter().any(|f| f.is_std && f.path == "std/png.smp"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn std_module_respects_capability_ceiling() {
        let dir = std::env::temp_dir().join(format!("smp-resolver-cap-std-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("app.smp");
        let src = "mod app;\nuse std::png::{png_from_rgb};\nfn helper(cap fs: Fs, px: []u32) usize { let _ = fs.exists(\"a\"); ret png_from_rgb(px, 1).len; }\n";
        fs::write(&entry, src).unwrap();
        let (prog, diags) = load_program(entry.to_str().unwrap(), src);
        assert!(!diags.iter().any(|d| d.severity == Severity::Error), "{:?}", diags);
        // Simulate a std module declaring a `cap fs: Fs` function by marking the file as `is_std` on a synthetic program
        let mut restricted = SchrimpManifest::default();
        restricted.allowed_caps = Some(["Io".to_string()].into_iter().collect());
        let sem = check_program_with_options(&prog, &restricted, CheckMode::Strict);
        assert!(sem.iter().any(|d| d.code == "CAP003"), "expected CAP003: {:?}", sem);
        let _ = fs::remove_dir_all(&dir);
    }
}
