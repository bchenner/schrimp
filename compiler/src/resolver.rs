use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::array_lens::resolve_array_lens;
use crate::ast::*;
use crate::c_header::parse_c_header_file;
use crate::lexer::lex;
use crate::parser::Parser;
use crate::span::Diagnostic;

/// Resolves local multi-file `use mod_name::{sym1, sym2};` imports recursively,
/// detects circular module graphs (`MOD001`), checks missing files (`MOD002`),
/// verifies symbol existence (`IMP002`) and `pub` visibility (`IMP003`),
/// and returns a merged Program ready for type/safety checking and codegen.
pub fn resolve_program(entry_file: &str, entry_prog: Program) -> (Program, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let entry_path = fs::canonicalize(entry_file).unwrap_or_else(|_| PathBuf::from(entry_file));
    let mut visiting: HashSet<PathBuf> = HashSet::new();
    let mut loaded: HashSet<PathBuf> = HashSet::new();
    let mut merged_items: Vec<Item> = Vec::new();

    visiting.insert(entry_path.clone());
    resolve_uses(
        &entry_path,
        &entry_prog.uses,
        &mut visiting,
        &mut loaded,
        &mut merged_items,
        &mut diags,
    );
    visiting.remove(&entry_path);

    let own_items = entry_prog.items.len();
    merged_items.extend(entry_prog.items);

    // Resolve any `extern "c" "header.h";` items via bundled zero-libclang C header parser
    let base_dir = entry_path.parent().unwrap_or_else(|| Path::new("."));
    let mut imported_c_items = Vec::new();
    for item in &merged_items {
        if let Item::ExternC { header, span } = item {
            let hdr_path = base_dir.join(header);
            match parse_c_header_file(&hdr_path) {
                Ok(parsed) => {
                    diags.extend(parsed.diagnostics);
                    for c in parsed.consts {
                        imported_c_items.push(Item::Const(ConstDecl {
                            is_pub: true,
                            name: c.name,
                            ty: TypeExpr::Named("i64".to_string(), vec![]),
                            value: Expr { kind: ExprKind::Int(i128::from(c.value)), span: *span },
                            span: *span,
                        }));
                    }
                    for e in parsed.enums {
                        for (vname, val) in e.variants {
                            imported_c_items.push(Item::Const(ConstDecl {
                                is_pub: true,
                                name: vname,
                                ty: TypeExpr::Named("i32".to_string(), vec![]),
                                value: Expr { kind: ExprKind::Int(i128::from(val)), span: *span },
                                span: *span,
                            }));
                        }
                    }
                }
                Err(msg) => {
                    diags.push(Diagnostic::error(
                        "FFI004",
                        msg,
                        *span,
                        "ensure the C header path in `extern \"c\" \"...\"` exists relative to this .smp file",
                    ));
                }
            }
        }
    }
    if !imported_c_items.is_empty() {
        imported_c_items.extend(merged_items);
        merged_items = imported_c_items;
    }

    let mut prog = Program {
        mod_name: entry_prog.mod_name,
        uses: entry_prog.uses,
        imported: merged_items.len() - own_items,
        items: merged_items,
    };
    resolve_array_lens(&mut prog, &mut diags);
    (prog, diags)
}

fn is_builtin_root(seg: &str) -> bool {
    matches!(seg, "std" | "core" | "gpu" | "math")
}

fn locate_module_file(base_dir: &Path, path_segs: &[String]) -> Option<PathBuf> {
    if path_segs.is_empty() {
        return None;
    }
    let mut rel = PathBuf::from(base_dir);
    for seg in &path_segs[..path_segs.len() - 1] {
        rel.push(seg);
    }
    let last = &path_segs[path_segs.len() - 1];
    let direct = rel.join(format!("{}.smp", last));
    if direct.is_file() {
        return Some(direct);
    }
    let nested = rel.join(last).join("mod.smp");
    if nested.is_file() {
        return Some(nested);
    }
    None
}

fn resolve_uses(
    current_file: &Path,
    uses: &[UseDecl],
    visiting: &mut HashSet<PathBuf>,
    loaded: &mut HashSet<PathBuf>,
    merged_items: &mut Vec<Item>,
    diags: &mut Vec<Diagnostic>,
) {
    let base_dir = current_file.parent().unwrap_or_else(|| Path::new("."));

    for u in uses {
        if u.path.is_empty() || is_builtin_root(&u.path[0]) || u.wildcard {
            continue;
        }
        let Some(target) = locate_module_file(base_dir, &u.path) else {
            diags.push(Diagnostic::error(
                "MOD002",
                format!(
                    "module `{}` not found (looked for `{}.smp` relative to `{}`)",
                    u.path.join("::"),
                    u.path.join("/"),
                    base_dir.display()
                ),
                u.span,
                "create the local .smp module file or fix the module path",
            ));
            continue;
        };
        let canon = fs::canonicalize(&target).unwrap_or(target.clone());
        if visiting.contains(&canon) {
            diags.push(Diagnostic::error(
                "MOD001",
                format!("circular module import detected involving `{}`", u.path.join("::")),
                u.span,
                "break the module import cycle",
            ));
            continue;
        }

        let src = match fs::read_to_string(&canon) {
            Ok(s) => s,
            Err(e) => {
                diags.push(Diagnostic::error(
                    "MOD002",
                    format!("failed to read module `{}`: {}", canon.display(), e),
                    u.span,
                    "module file unreadable",
                ));
                continue;
            }
        };

        let (tokens, lex_diags) = lex(&src);
        let mut parser = Parser::new(tokens);
        let mod_prog = parser.parse_program();
        diags.extend(lex_diags);
        diags.extend(parser.diags);

        // Build export visibility table for requested symbols
        let mut exports: HashMap<String, bool> = HashMap::new();
        for item in &mod_prog.items {
            match item {
                Item::Fn(f) => {
                    exports.insert(f.sig.name.clone(), f.sig.is_pub);
                }
                Item::Struct(s) => {
                    exports.insert(s.name.clone(), s.is_pub);
                }
                Item::Enum(e) => {
                    exports.insert(e.name.clone(), e.is_pub);
                }
                Item::Const(c) => {
                    exports.insert(c.name.clone(), c.is_pub);
                }
                Item::Spec(sp) => {
                    exports.insert(sp.name.clone(), true);
                }
                Item::PluginInterface(pi) => {
                    exports.insert(pi.name.clone(), true);
                }
                Item::Declare(d) => match d {
                    DeclareItem::Fn(sig) => {
                        exports.entry(sig.name.clone()).or_insert(sig.is_pub);
                    }
                    DeclareItem::Struct { name, is_pub, .. }
                    | DeclareItem::Enum { name, is_pub, .. }
                    | DeclareItem::Const { name, is_pub, .. } => {
                        exports.entry(name.clone()).or_insert(*is_pub);
                    }
                },
                Item::Test(_) | Item::ExternC { .. } => {}
            }
        }

        for req_name in &u.names {
            match exports.get(req_name) {
                None => {
                    diags.push(Diagnostic::error(
                        "IMP002",
                        format!(
                            "symbol `{}` does not exist in module `{}`",
                            req_name,
                            u.path.join("::")
                        ),
                        u.span,
                        "unknown imported symbol",
                    ));
                }
                Some(false) => {
                    diags.push(Diagnostic::error(
                        "IMP003",
                        format!(
                            "symbol `{}` in module `{}` is private; mark it `pub` to import",
                            req_name,
                            u.path.join("::")
                        ),
                        u.span,
                        "cannot import private symbol",
                    ));
                }
                Some(true) => {}
            }
        }

        if !loaded.contains(&canon) {
            visiting.insert(canon.clone());
            resolve_uses(&canon, &mod_prog.uses, visiting, loaded, merged_items, diags);
            visiting.remove(&canon);
            loaded.insert(canon);

            for item in mod_prog.items {
                // Do not execute imported modules' internal tests when running entry file tests
                if !matches!(item, Item::Test(_)) {
                    merged_items.push(item);
                }
            }
        }
    }
}
