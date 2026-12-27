use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::autodiff::check_autodiff;
use crate::codegen_rust::{is_copy_value_type, returned_slice_has_owner};
use crate::ast_walk::{Visit, comptime_fns_called, overlap, place_name, place_root, walk_block};
use crate::codegen_wgsl::{constants_in, name_is_in_the_way, wgsl_const};
use crate::kernel_ir::{NOT_FOR_GPU, is_wgsl_name, lower_kernels};
use crate::manifest::SchrimpManifest;
use crate::span::{Applicability, Diagnostic, Severity, Span, json_str};
use crate::capabilities::check_capabilities;
use crate::declarations::check_declarations;
use crate::ownership::{check_ownership, item_reads};
use crate::parser::is_loop_item;
use crate::typeck::check_types;
use crate::verify_gpu::verify_gpu_program;

use crate::fmt::{FmtMode, format_program};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    Strict,
    Outline,
}

#[derive(Debug, Clone)]
struct BindingInfo {
    is_mut: bool,
    is_ghost: bool,
    is_cap: bool,
    is_linear: bool,
    linear_type: Option<String>,
    moved_at: Option<Span>,
    decl_span: Span,
    insert_mut_at: Option<usize>,
    is_loop_item: bool,
    ty: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
struct FnMeta {
    sig: FnSig,
    caps: Vec<(String, String)>, // (name, Type)
    fix_inline: Option<String>,
}

pub fn check_program(prog: &Program) -> Vec<Diagnostic> {
    check_program_with_options(prog, &SchrimpManifest::default(), CheckMode::Strict)
}

pub fn check_program_with_manifest(prog: &Program, manifest: &SchrimpManifest) -> Vec<Diagnostic> {
    check_program_with_options(prog, manifest, CheckMode::Strict)
}

pub fn check_program_with_options(
    prog: &Program,
    manifest: &SchrimpManifest,
    mode: CheckMode,
) -> Vec<Diagnostic> {
    let mut diags = Vec::new();

    // 0. Manifest edition check
    if let Some(ed) = &manifest.edition {
        if !matches!(ed.as_str(), "2027-preview" | "2027" | "0.1" | "0.2" | "0.3" | "0.4" | "0.5") {
            diags.push(Diagnostic::warning(
                "MAN001",
                format!("unknown Schrimp edition `{}` in Schrimp.toml (supported: 2027-preview)", ed),
                Span::new(0, 0),
                "check edition in Schrimp.toml",
            ));
        }
    }

    check_declarations(prog, &mut diags);
    check_capabilities(prog, &mut diags);
    check_copy_types(prog, &mut diags);
    check_gpu_constants(prog, &mut diags);
    check_target_attrs(prog, &mut diags);
    check_json_attrs(prog, &mut diags);
    check_gpu_numbers(prog, &mut diags);
    check_reserved_names(prog, &mut diags);
    check_constants(prog, &mut diags);
    check_returned_slices(prog, &mut diags);

    // 1. Explicit import check (ban wildcards)
    for u in &prog.uses {
        if u.wildcard {
            diags.push(Diagnostic::error(
                "IMP001",
                "wildcard imports (`::*`) are forbidden in Schrimp; list imported symbols explicitly",
                u.span,
                "explicit imports guarantee local reasoning for AI agents",
            ));
        }
    }

    // Collect top-level structs, open records, enums, specs, declares, linear types, and functions
    let mut structs: HashMap<String, &StructDecl> = HashMap::new();
    let mut open_structs: HashSet<String> = HashSet::new();
    let mut linear_structs: HashSet<String> = HashSet::new();
    linear_structs.insert("Task".to_string());
    linear_structs.insert("GpuGraph".to_string());
    let mut enums: HashMap<String, &EnumDecl> = HashMap::new();
    let mut consts: HashMap<String, &ConstDecl> = HashMap::new();
    let mut fns: HashMap<String, FnMeta> = HashMap::new();
    let mut specs: Vec<&SpecDecl> = Vec::new();
    let mut declares: Vec<&DeclareItem> = Vec::new();
    let mut seen_decl_names: HashSet<String> = HashSet::new();

    for item in &prog.items {
        match item {
            Item::Declare(d) => {
                let dname = match d {
                    DeclareItem::Fn(sig) => sig.name.clone(),
                    DeclareItem::Struct { name, .. }
                    | DeclareItem::Enum { name, .. }
                    | DeclareItem::Const { name, .. } => name.clone(),
                };
                let dspan = match d {
                    DeclareItem::Fn(sig) => sig.span,
                    DeclareItem::Struct { span, .. }
                    | DeclareItem::Enum { span, .. }
                    | DeclareItem::Const { span, .. } => *span,
                };
                if !seen_decl_names.insert(dname.clone()) {
                    diags.push(Diagnostic::error(
                        "DEC007",
                        format!("duplicate `declare` outline for symbol `{}`", dname),
                        dspan,
                        "each symbol may have at most one `declare` outline",
                    ));
                }
                declares.push(d);
            }
            Item::Const(c) => {
                consts.insert(c.name.clone(), c);
            }
            Item::Struct(s) => {
                if s.attrs.iter().any(|a| a.name == "linear") {
                    linear_structs.insert(s.name.clone());
                }
                if s.attrs.iter().any(|a| a.name == "soa") {
                    for sf in &s.fields {
                        if matches!(&sf.ty, TypeExpr::Named(n, _) if n == &s.name) {
                            diags.push(Diagnostic::error(
                                "SOA002",
                                format!("recursive `@soa` struct `{}` field `{}` is forbidden (infinite column expansion)", s.name, sf.name),
                                sf.span,
                                "use an `Id[T]` arena handle instead of direct recursion inside `@soa`",
                            ));
                        }
                    }
                }
                if let Some(rest) = &s.open_rest {
                    open_structs.insert(s.name.clone());
                    if s.fields.iter().any(|f| f.name == rest.name) {
                        diags.push(Diagnostic::error(
                            "REC002",
                            format!(
                                "open-record tail `..{}` collides with known field `{}` in struct `{}`",
                                rest.name, rest.name, s.name
                            ),
                            rest.span,
                            "rename the `..rest` tail field to avoid collision",
                        ));
                    }
                    if s.attrs.iter().any(|a| a.name == "repr") {
                        diags.push(Diagnostic::error(
                            "REC003",
                            format!(
                                "open record struct `{}` cannot use `@repr(c)` (contains heap DetMap tail)",
                                s.name
                            ),
                            rest.span,
                            "remove `@repr(c)` or remove `..rest` for C-ABI layout",
                        ));
                    }
                }
                structs.insert(s.name.clone(), s);
            }
            Item::Enum(e) => {
                enums.insert(e.name.clone(), e);
            }
            Item::Spec(sp) => specs.push(sp),
            Item::PluginInterface(pi) => {
                for sig in &pi.sigs {
                    for p in &sig.params {
                        if p.mode == ParamMode::Cap {
                            diags.push(Diagnostic::error(
                                "PLG001",
                                format!(
                                    "plugin interface `{}` function `{}` cannot take host capability `{}` across WIT boundary",
                                    pi.name,
                                    sig.name,
                                    p.ty.format()
                                ),
                                p.span,
                                "WIT plugin boundaries must be pure data or explicit host imports",
                            ));
                        }
                    }
                }
            }
            Item::Fn(f) => {
                let caps: Vec<(String, String)> = f
                    .sig
                    .params
                    .iter()
                    .filter(|p| p.mode == ParamMode::Cap)
                    .map(|p| (p.name.clone(), p.ty.format()))
                    .collect();
                // Package-level Zero Ambient Authority check against Schrimp.toml `[caps] allow = [...]`
                if let Some(allowed) = &manifest.allowed_caps {
                    for p in &f.sig.params {
                        if p.mode == ParamMode::Cap {
                            let cty = p.ty.format();
                            if !allowed.iter().any(|a| a.eq_ignore_ascii_case(&cty)) {
                                diags.push(Diagnostic::error(
                                    "CAP003",
                                    format!(
                                        "capability `{}` in `{}` is blocked by Schrimp.toml [caps].allow ({})",
                                        cty,
                                        f.sig.name,
                                        allowed.join(", ")
                                    ),
                                    p.span,
                                    "grant this capability explicitly in Schrimp.toml [caps].allow or remove it",
                                ));
                            }
                        }
                    }
                }
                let fix_inline = f.sig.attrs.iter().find_map(|a| {
                    if a.name == "fix_inline" {
                        a.args.first().map(|arg| arg.value.clone())
                    } else {
                        None
                    }
                });
                fns.insert(
                    f.sig.name.clone(),
                    FnMeta {
                        sig: f.sig.clone(),
                        caps,
                        fix_inline,
                    },
                );
            }
            _ => {}
        }
    }

    // 2a. Pre-populate declared fn signatures for outline-mode caller checking, and verify `declare` skeletons (DEC001-DEC008)
    for d in &declares {
        match d {
            DeclareItem::Fn(ds) => {
                if let Some(meta) = fns.get(&ds.name) {
                    let imp = &meta.sig;
                    if imp.is_pub != ds.is_pub {
                        diags.push(
                            Diagnostic::error(
                                "DEC002",
                                format!("visibility of `{}` disagrees with `declare` outline", imp.name),
                                imp.span,
                                "visibility must match `declare`",
                            )
                            .with_secondary(ds.span, "declared here"),
                        );
                    }
                    if imp.type_params.len() != ds.type_params.len() {
                        diags.push(
                            Diagnostic::error(
                                "DEC003",
                                format!(
                                    "generic arity of `{}` ({}) disagrees with `declare` ({})",
                                    imp.name,
                                    imp.type_params.len(),
                                    ds.type_params.len()
                                ),
                                imp.span,
                                "generic type parameters must match `declare`",
                            )
                            .with_secondary(ds.span, "declared here"),
                        );
                    }
                    if imp.is_gpu != ds.is_gpu || imp.is_unsafe != ds.is_unsafe || imp.ret != ds.ret {
                        diags.push(
                            Diagnostic::error(
                                "DEC005",
                                format!(
                                    "return type or qualifier of `{}` disagrees with `declare` outline",
                                    imp.name
                                ),
                                imp.span,
                                "must match declared return type and gpu/unsafe qualifier",
                            )
                            .with_secondary(ds.span, "declared here"),
                        );
                    }
                    let decl_caps: HashSet<String> = ds
                        .params
                        .iter()
                        .filter(|p| p.mode == ParamMode::Cap)
                        .map(|p| p.ty.format())
                        .collect();
                    for p in &imp.params {
                        if p.mode == ParamMode::Cap && !decl_caps.contains(&p.ty.format()) {
                            diags.push(
                                Diagnostic::error(
                                    "CAP002",
                                    format!(
                                        "function `{}` escalates capability `{}` beyond `declare` outline",
                                        imp.name,
                                        p.ty.format()
                                    ),
                                    p.span,
                                    "undeclared capability escalation",
                                )
                                .with_secondary(ds.span, "declared capability ceiling"),
                            );
                        }
                    }
                    if imp.params.len() != ds.params.len()
                        || imp
                            .params
                            .iter()
                            .zip(ds.params.iter())
                            .any(|(ip, dp)| ip.mode != dp.mode || ip.ty != dp.ty)
                    {
                        diags.push(
                            Diagnostic::error(
                                "DEC004",
                                format!("parameters of `{}` disagree with `declare` outline", imp.name),
                                imp.span,
                                "parameter count, modes, and types must match `declare`",
                            )
                            .with_secondary(ds.span, "declared here"),
                        );
                    }
                    let imp_contracts = canonical_contracts(&imp.contracts);
                    for dc in canonical_contracts(&ds.contracts) {
                        if !imp_contracts.contains(&dc) {
                            diags.push(
                                Diagnostic::error(
                                    "DEC006",
                                    format!(
                                        "function `{}` drops or weakens contract `{}` from `declare` outline",
                                        imp.name, dc
                                    ),
                                    imp.span,
                                    "implementation must preserve all declared req/ens/inv clauses",
                                )
                                .with_secondary(ds.span, "declared contract"),
                            );
                        }
                    }
                } else {
                    let msg = format!("declared function `{}` has no implementation", ds.name);
                    if mode == CheckMode::Outline {
                        diags.push(Diagnostic::warning("DEC001", msg, ds.span, "unimplemented outline skeleton"));
                    } else {
                        diags.push(Diagnostic::error("DEC001", msg, ds.span, "implement this `declare` skeleton or run with `--outline`"));
                    }
                    let caps = ds
                        .params
                        .iter()
                        .filter(|p| p.mode == ParamMode::Cap)
                        .map(|p| (p.name.clone(), p.ty.format()))
                        .collect();
                    fns.insert(
                        ds.name.clone(),
                        FnMeta {
                            sig: ds.clone(),
                            caps,
                            fix_inline: None,
                        },
                    );
                }
            }
            DeclareItem::Struct {
                is_pub,
                name,
                type_params,
                fields,
                span,
                ..
            } => match structs.get(name) {
                None => {
                    let msg = format!("declared struct `{}` has no implementation", name);
                    if mode == CheckMode::Outline {
                        diags.push(Diagnostic::warning("DEC001", msg, *span, "unimplemented struct outline"));
                    } else {
                        diags.push(Diagnostic::error("DEC001", msg, *span, "implement this declared struct"));
                    }
                }
                Some(imp) => {
                    if imp.is_pub != *is_pub || imp.type_params.len() != type_params.len() {
                        diags.push(Diagnostic::error(
                            "DEC008",
                            format!("struct `{}` visibility or generic arity disagrees with `declare`", name),
                            imp.span,
                            "must match declared struct",
                        ));
                    }
                    if let Some(req_fields) = fields {
                        let mismatch = imp.fields.len() != req_fields.len()
                            || imp
                                .fields
                                .iter()
                                .zip(req_fields.iter())
                                .any(|(a, b)| a.name != b.name || a.ty != b.ty);
                        if mismatch {
                            diags.push(
                                Diagnostic::error(
                                    "DEC008",
                                    format!("struct `{}` fields disagree with structural `declare` outline", name),
                                    imp.span,
                                    "fields must match declared names, order, and types",
                                )
                                .with_secondary(*span, "declared here"),
                            );
                        }
                    }
                }
            },
            DeclareItem::Enum {
                is_pub,
                name,
                type_params,
                variants,
                span,
                ..
            } => match enums.get(name) {
                None => {
                    let msg = format!("declared enum `{}` has no implementation", name);
                    if mode == CheckMode::Outline {
                        diags.push(Diagnostic::warning("DEC001", msg, *span, "unimplemented enum outline"));
                    } else {
                        diags.push(Diagnostic::error("DEC001", msg, *span, "implement this declared enum"));
                    }
                }
                Some(imp) => {
                    if imp.is_pub != *is_pub || imp.type_params.len() != type_params.len() {
                        diags.push(Diagnostic::error(
                            "DEC008",
                            format!("enum `{}` visibility or generic arity disagrees with `declare`", name),
                            imp.span,
                            "must match declared enum",
                        ));
                    }
                    if let Some(req_vars) = variants {
                        let mismatch = imp.variants.len() != req_vars.len()
                            || imp
                                .variants
                                .iter()
                                .zip(req_vars.iter())
                                .any(|(a, b)| a.name != b.name || a.payload != b.payload);
                        if mismatch {
                            diags.push(Diagnostic::error(
                                "DEC008",
                                format!("enum `{}` variants disagree with `declare` outline", name),
                                imp.span,
                                "variants must match declaration",
                            ));
                        }
                    }
                }
            },
            DeclareItem::Const {
                is_pub,
                name,
                ty,
                span,
            } => match consts.get(name) {
                None => {
                    let msg = format!("declared const `{}` has no implementation", name);
                    if mode == CheckMode::Outline {
                        diags.push(Diagnostic::warning("DEC001", msg, *span, "unimplemented const outline"));
                    } else {
                        diags.push(Diagnostic::error("DEC001", msg, *span, "define this declared const"));
                    }
                }
                Some(imp) => {
                    if imp.is_pub != *is_pub || &imp.ty != ty {
                        diags.push(Diagnostic::error(
                            "DEC008",
                            format!("const `{}` type/visibility disagrees with `declare`", name),
                            imp.span,
                            "const must match declared type and visibility",
                        ));
                    }
                }
            },
        }
    }

    // 2b. Sealed spec verification (signature, capability ceiling, canonical contract preservation)
    for sp in &specs {
        for req_sig in &sp.sigs {
            match fns.get(&req_sig.name) {
                None => {
                    diags.push(Diagnostic::error(
                        "SPEC001",
                        format!(
                            "{}spec `{}` requires function `{}`, but no implementation was found",
                            if sp.is_sealed { "sealed " } else { "" },
                            sp.name,
                            req_sig.name
                        ),
                        req_sig.span,
                        "missing spec implementation",
                    ));
                }
                Some(meta) => {
                    let imp = &meta.sig;
                    if imp.is_gpu != req_sig.is_gpu {
                        diags.push(
                            Diagnostic::error(
                                "SPEC002",
                                format!(
                                    "function `{}` GPU qualifier disagrees with spec `{}`",
                                    imp.name, sp.name
                                ),
                                imp.span,
                                "must match spec GPU qualifier",
                            )
                            .with_secondary(req_sig.span, "declared here in spec"),
                        );
                    }
                    if imp.ret != req_sig.ret {
                        diags.push(
                            Diagnostic::error(
                                "SPEC003",
                                format!(
                                    "function `{}` returns `{}`, but spec `{}` requires `{}`",
                                    imp.name,
                                    imp.ret.format(),
                                    sp.name,
                                    req_sig.ret.format()
                                ),
                                imp.span,
                                "return type mismatch against sealed spec",
                            )
                            .with_secondary(req_sig.span, "spec return type"),
                        );
                    }
                    // Capability ceiling: implementation cannot demand capabilities absent from spec!
                    let spec_caps: HashSet<String> = req_sig
                        .params
                        .iter()
                        .filter(|p| p.mode == ParamMode::Cap)
                        .map(|p| p.ty.format())
                        .collect();
                    for p in &imp.params {
                        if p.mode == ParamMode::Cap && !spec_caps.contains(&p.ty.format()) {
                            diags.push(
                                Diagnostic::error(
                                    "CAP002",
                                    format!(
                                        "function `{}` escalates capability `{}` beyond sealed spec `{}`",
                                        imp.name,
                                        p.ty.format(),
                                        sp.name
                                    ),
                                    p.span,
                                    "undeclared capability escalation blocked by sealed spec",
                                )
                                .with_secondary(req_sig.span, "sealed capability ceiling"),
                            );
                        }
                    }
                    // Contract weakening check: canonicalized comparison of all spec contracts
                    if sp.is_sealed {
                        let imp_cs = canonical_contracts(&imp.contracts);
                        for req_c in canonical_contracts(&req_sig.contracts) {
                            if !imp_cs.contains(&req_c) {
                                diags.push(
                                    Diagnostic::error(
                                        "SPEC004",
                                        format!(
                                            "function `{}` omits or weakens contract `{}` required by sealed spec `{}`",
                                            imp.name, req_c, sp.name
                                        ),
                                        imp.span,
                                        "cannot weaken a sealed spec contract",
                                    )
                                    .with_secondary(req_sig.span, "required contract(s) in sealed spec"),
                                );
                            }
                        }
                    }
                    // Parameter count & mode check
                    if imp.params.len() != req_sig.params.len() {
                        diags.push(
                            Diagnostic::error(
                                "SPEC005",
                                format!(
                                    "function `{}` has {} params, spec `{}` requires {}",
                                    imp.name,
                                    imp.params.len(),
                                    sp.name,
                                    req_sig.params.len()
                                ),
                                imp.span,
                                "parameter count mismatch",
                            )
                            .with_secondary(req_sig.span, "spec signature"),
                        );
                    } else {
                        for (ip, rp) in imp.params.iter().zip(req_sig.params.iter()) {
                            if ip.mode != rp.mode || ip.ty != rp.ty {
                                diags.push(
                                    Diagnostic::error(
                                        "SPEC006",
                                        format!(
                                            "param `{}` in `{}` has `{:?} {}`, spec `{}` requires `{:?} {}`",
                                            ip.name,
                                            imp.name,
                                            ip.mode,
                                            ip.ty.format(),
                                            sp.name,
                                            rp.mode,
                                            rp.ty.format()
                                        ),
                                        ip.span,
                                        "parameter mode/type mismatch against spec",
                                    )
                                    .with_secondary(rp.span, "spec parameter"),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Per-function MVS ownership, @linear resource, comptime purity, concurrency, capability, and GPU Tier 1 checks
    for item in &prog.items {
        if let Item::Fn(f) = item {
            check_fn(f, &fns, &structs, &open_structs, &linear_structs, &enums, &mut diags);
        } else if let Item::Test(t) = item {
            let mut env: HashMap<String, BindingInfo> = HashMap::new();
            let mut test_caps = HashSet::new();
            test_caps.extend(crate::builtins::CAPABILITIES.iter().map(|c| c.to_string()));
            check_block(&t.body, false, false, false, false, &mut env, &test_caps, &fns, &linear_structs, &mut diags);
        }
    }

    // 4. Wave 2 `@diff` shader AD checks (AD001-004) & `@verify(...)` static GPU proof-gate (PRF001-003)
    check_autodiff(prog, &mut diags);
    let _ = verify_gpu_program(prog, &mut diags);

    // 5. Undefined names and type errors (NAM001-006, TYP001-010)
    let types = check_types(prog);
    // 6. Values that moved, are borrowed or are gone (OWN002, OWN003, OWN007-009)
    let ownership = check_ownership(prog, &types);
    diags.retain(|d| d.code != "OWN002" || !d.secondary.iter().any(|s| ownership.copied.contains(&(s.span.start, s.span.end))));
    for d in ownership.diags {
        if !diags.iter().any(|o| o.span.start == d.span.start && o.code.starts_with("OWN")) {
            diags.push(d);
        }
    }
    // 7. Kernels that no shader can say (GPU014, GPU015, GPU002, GPU007). What has an error already is not looked at again.
    let kernels = lower_kernels(prog, &types);
    let mut fresh = Vec::new();
    diags.extend(types.diags);
    for (f, d) in kernels.diags {
        let told = |o: &Diagnostic| o.severity == Severity::Error && f.start <= o.span.start && o.span.end <= f.end;
        if !diags.iter().any(told) {
            fresh.push(d);
        }
    }
    diags.extend(fresh);
    if !diags.iter().any(|d| d.severity == Severity::Error) {
        for f in kernels.fns.iter().filter(|f| f.is_kernel && is_wgsl_name(&f.name) && name_is_in_the_way(prog, &f.name)) {
            let msg = format!("the kernel `{0}` hides the `{0}` of WGSL, which the shader needs", f.name);
            let at = prog.items.iter().find_map(|i| if let Item::Fn(d) = i { (d.sig.name == f.name).then_some(d.sig.span) } else { None });
            diags.push(Diagnostic::error(NOT_FOR_GPU, msg, at.unwrap_or_default(), format!("call it `{}_kernel`", f.name)));
        }
    }

    diags
}

fn canonical_contracts(contracts: &[Contract]) -> HashSet<String> {
    let mut set = HashSet::new();
    for c in contracts {
        let dummy = Program {
            mod_name: None,
            uses: vec![],
            items: vec![Item::Const(ConstDecl {
                is_pub: false,
                name: "_".to_string(),
                ty: TypeExpr::Named("bool".to_string(), vec![]),
                value: c.expr.clone(),
                span: c.span,
            })],
            imported: 0,
            files: Default::default(),
        };
        let compact = format_program(&dummy, FmtMode::Compact);
        set.insert(format!("{}:{}", c.kind.as_kw(), compact));
    }
    set
}

fn type_linear_name(ty: &TypeExpr, linear_structs: &HashSet<String>) -> Option<String> {
    if let TypeExpr::Named(n, _) = ty {
        if linear_structs.contains(n) {
            return Some(n.clone());
        }
    }
    None
}

fn infer_linear_expr(
    expr: &Expr,
    env: &HashMap<String, BindingInfo>,
    fns: &HashMap<String, FnMeta>,
    linear_structs: &HashSet<String>,
) -> Option<String> {
    match &expr.kind {
        ExprKind::StructLit { name, .. } if linear_structs.contains(name) => Some(name.clone()),
        ExprKind::Call { callee, .. } => {
            if let ExprKind::Ident(fn_name) = &callee.kind {
                if fn_name == "gpu_graph" {
                    return Some("GpuGraph".to_string());
                }
                if let Some(meta) = fns.get(fn_name) {
                    return type_linear_name(&meta.sig.ret, linear_structs);
                }
            }
            None
        }
        ExprKind::MethodCall { method, .. } if method == "spawn" => Some("Task".to_string()),
        ExprKind::Ident(n) => env.get(n).and_then(|b| if b.is_linear { b.linear_type.clone() } else { None }),
        _ => None,
    }
}

fn check_fn(
    f: &FnDecl,
    fns: &HashMap<String, FnMeta>,
    _structs: &HashMap<String, &StructDecl>,
    open_structs: &HashSet<String>,
    linear_structs: &HashSet<String>,
    _enums: &HashMap<String, &EnumDecl>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut env: HashMap<String, BindingInfo> = HashMap::new();
    let mut active_caps: HashSet<String> = HashSet::new();

    // @lemma purity & totality signature gate (LEM001): lemmas MUST be pure (zero cap, zero mut/out, zero gpu/unsafe)
    let is_lemma = f.sig.attrs.iter().any(|a| a.name == "lemma");
    if is_lemma {
        if f.sig.is_gpu || f.sig.is_unsafe {
            diags.push(Diagnostic::error(
                "LEM001",
                format!("@lemma function `{}` cannot be `gpu` or `unsafe`", f.sig.name),
                f.sig.span,
                "@lemma functions must be pure and total proof helpers",
            ));
        }
        for p in &f.sig.params {
            if matches!(p.mode, ParamMode::Cap | ParamMode::Mut | ParamMode::Out) {
                diags.push(Diagnostic::error(
                    "LEM001",
                    format!(
                        "@lemma function `{}` cannot take `{}` parameter `{}` (must be pure & side-effect-free)",
                        f.sig.name,
                        p.mode.as_kw(),
                        p.name
                    ),
                    p.span,
                    "remove `cap`/`mut`/`out` from @lemma parameters",
                ));
            }
        }
    }

    // Pure sandboxed `comptime fn` signature checks (CMP001)
    if f.sig.is_comptime {
        if f.sig.is_unsafe || f.sig.is_gpu {
            diags.push(Diagnostic::error(
                "CMP001",
                format!("comptime fn `{}` cannot be `unsafe` or `gpu`", f.sig.name),
                f.sig.span,
                "comptime functions must be pure and deterministic",
            ));
        }
        for p in &f.sig.params {
            if p.mode == ParamMode::Cap {
                diags.push(Diagnostic::error(
                    "CMP001",
                    format!(
                        "comptime fn `{}` cannot accept host capability `{}` (zero I/O sandbox)",
                        f.sig.name,
                        p.ty.format()
                    ),
                    p.span,
                    "remove capability parameter from pure comptime function",
                ));
            }
        }
    }

    // `@workgroup(64)`, `@shared(name, T, 256)`, `@shared_tile(name, T, 16, 16)`: the sizes are plain numbers.
    for attr in &f.sig.attrs {
        let (sizes_from, needed) = match attr.name.as_str() {
            "workgroup" => (0, 1),
            "shared" => (2, 3),
            "shared_tile" => (2, 4),
            _ => continue,
        };
        let sizes = attr.args.get(sizes_from..).unwrap_or(&[]);
        // Every GPU has 256 invocations in a workgroup, some have more, and 16384 on a side is the end of WGSL tools.
        let most = if attr.name == "workgroup" { 16384 } else { u32::MAX };
        let wrong = sizes.iter().find(|a| !a.value.parse::<u32>().is_ok_and(|n| n > 0 && n <= most));
        let what = match wrong {
            Some(a) if a.value.parse::<u64>().is_ok_and(|n| n > 0) => {
                let msg = format!("the size `{}` in `@{}` of `{}` is too large", a.value, attr.name, f.sig.name);
                let hint = if attr.name == "workgroup" { "a workgroup of 256 runs on every GPU: write `@workgroup(256)` or less" } else { "a GPU has 16 KB of shared memory" };
                diags.push(Diagnostic::error("GPU010", msg, attr.span, hint));
                continue;
            }
            Some(a) => format!("the size `{}`", a.value),
            None if attr.args.len() < needed => "a missing size".to_string(),
            None => continue,
        };
        diags.push(Diagnostic::error(
            "GPU010",
            format!("`@{}` of `{}` has {}; it needs whole numbers above 0", attr.name, f.sig.name, what),
            attr.span,
            "write the number itself; a constant or an expression is not looked up here",
        ));
    }

    // GPU Tier 1 signature checks
    if f.sig.is_gpu {
        for p in &f.sig.params {
            if p.mode == ParamMode::Cap {
                diags.push(Diagnostic::error(
                    "GPU001",
                    format!(
                        "gpu fn `{}` cannot accept host capability `{}`",
                        f.sig.name,
                        p.ty.format()
                    ),
                    p.span,
                    "GPU kernels cannot perform host I/O, Fs, or Net operations",
                ));
            }
            let base_ty_name = match &p.ty {
                TypeExpr::Slice(inner) => match inner.as_ref() {
                    TypeExpr::Named(n, _) => Some(n.as_str()),
                    _ => None,
                },
                TypeExpr::Named(n, _) => Some(n.as_str()),
                _ => None,
            };
            if let TypeExpr::Named(tn, targs) = &p.ty {
                if tn == "StorageTex2D" || tn == "StorageTex3D" {
                    if let Some(TypeExpr::Named(fmt, _)) = targs.first() {
                        if matches!(fmt.as_str(), "r8unorm" | "rg8unorm" | "rgba8unorm_srgb" | "rgba8unorm-srgb") {
                            diags.push(Diagnostic::error(
                                "GPU006",
                                format!(
                                    "storage texture format `{}` on `{}` is illegal in portable WebGPU (use `Tex2D` for R8/Rg8 or `rgba8unorm` for StorageTex2D)",
                                    fmt, p.name
                                ),
                                p.span,
                                "bind R8/Rg8 planes as sampled `Tex2D` and write output to `StorageTex2D[rgba8unorm, write]`",
                            ));
                        }
                    }
                }
            }
            if let Some(tn) = base_ty_name {
                if open_structs.contains(tn) {
                    diags.push(Diagnostic::error(
                        "GPU005",
                        format!(
                            "gpu fn `{}` parameter `{}` cannot use open record struct `{}`",
                            f.sig.name, p.name, tn
                        ),
                        p.span,
                        "GPU buffers require fixed-layout POD structs without `..rest`",
                    ));
                }
            }
        }
        // Check @shared & @shared_tile workgroup memory total <= 16 KB portable WebGPU floor (GPU004) AFTER +1 padding!
        let mut shared_bytes: usize = 0;
        for attr in &f.sig.attrs {
            if attr.name == "shared" && attr.args.len() >= 3 {
                let elem_sz: usize = match attr.args[1].value.as_str() {
                    "Vec2" => 8,
                    "Vec3" | "Vec4" => 16,
                    _ => 4,
                };
                let count: usize = attr.args[2].value.parse().unwrap_or(0);
                shared_bytes = shared_bytes.saturating_add(elem_sz.saturating_mul(count));
                if shared_bytes > 16_384 {
                    diags.push(Diagnostic::error(
                        "GPU004",
                        format!(
                            "gpu fn `{}` @shared workgroup memory ({} bytes) exceeds 16384-byte portable WebGPU floor",
                            f.sig.name, shared_bytes
                        ),
                        attr.span,
                        "reduce @shared tile size to <= 16 KB for guaranteed DX12/Vulkan/Metal/WebGPU portability",
                    ));
                }
            } else if attr.name == "shared_tile" && attr.args.len() >= 4 {
                let ty_s = attr.args[1].value.as_str();
                let elem_sz: usize = match ty_s {
                    "Vec2" => 8,
                    "Vec3" | "Vec4" => 16,
                    _ => 4,
                };
                let h: usize = attr.args[2].value.parse().unwrap_or(0);
                let w: usize = attr.args[3].value.parse().unwrap_or(0);
                let is_vec = matches!(ty_s, "Vec2" | "Vec3" | "Vec4");
                let xor_swizzle = is_vec && w.is_power_of_two();
                let stride = if xor_swizzle {
                    w
                } else if w >= 8 && w % 2 == 0 {
                    w + 1
                } else {
                    w
                };
                let tile_bytes = h.saturating_mul(stride).saturating_mul(elem_sz);
                shared_bytes = shared_bytes.saturating_add(tile_bytes);
                if shared_bytes > 16_384 {
                    diags.push(Diagnostic::error(
                        "GPU004",
                        format!(
                            "gpu fn `{}` @shared_tile workgroup memory ({} bytes after {} stride={}) exceeds 16384-byte portable WebGPU floor",
                            f.sig.name,
                            shared_bytes,
                            if xor_swizzle { "XOR-swizzle" } else { "+1 padded" },
                            stride
                        ),
                        attr.span,
                        "reduce tile dimensions (e.g. 16x16) so padded workgroup SRAM stays <= 16384 bytes",
                    ));
                }
            }
        }
        // Tier-3 unsafe gpu gate (GPU008): require `unsafe gpu fn` for raw Tensor Core / PTX intrinsics
        if !f.sig.is_unsafe {
            check_unsafe_gpu_calls(&f.body, &f.sig.name, diags);
        }
        // Check @ref attribute points to an existing CPU reference function
        for attr in &f.sig.attrs {
            if attr.name == "ref" {
                if let Some(arg) = attr.args.first() {
                    if !fns.contains_key(&arg.value) {
                        diags.push(Diagnostic::error(
                            "GPU003",
                            format!(
                                "@ref({}) on gpu fn `{}` references unknown CPU function",
                                arg.value, f.sig.name
                            ),
                            attr.span,
                            "define the matching CPU reference function for differential testing",
                        ));
                    }
                }
            }
        }
    }

    for p in &f.sig.params {
        if p.mode == ParamMode::Cap {
            active_caps.insert(p.ty.format());
        }
        let lin_ty = if p.mode == ParamMode::Move {
            type_linear_name(&p.ty, linear_structs)
        } else {
            None
        };
        env.insert(
            p.name.clone(),
            BindingInfo {
                is_mut: matches!(p.mode, ParamMode::Mut | ParamMode::Out | ParamMode::Move),
                is_ghost: false,
                is_cap: p.mode == ParamMode::Cap,
                is_linear: lin_ty.is_some(),
                linear_type: lin_ty,
                moved_at: None,
                decl_span: p.span,
                insert_mut_at: None,
                is_loop_item: false,
                ty: Some(p.ty.clone()),
            },
        );
    }

    let diverged = check_block_with_ghost(
        &f.body,
        f.sig.is_gpu,
        f.sig.is_comptime,
        is_lemma,
        false,
        true,
        &mut env,
        &active_caps,
        fns,
        linear_structs,
        diags,
    );
    if !diverged {
        for p in &f.sig.params {
            if let Some(info) = env.get(&p.name) {
                if info.is_linear && info.moved_at.is_none() {
                    diags.push(Diagnostic::error(
                        "LIN001",
                        format!(
                            "linear parameter `{}` of type `{}` must be explicitly consumed before returning from `{}`",
                            p.name,
                            info.linear_type.as_deref().unwrap_or("?"),
                            f.sig.name
                        ),
                        p.span,
                        "pass via `move` to a consumer, call `consume(move x)`, or return it",
                    ));
                }
            }
        }
    }
}

fn root_ident(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Field(base, _) | ExprKind::Index(base, _) | ExprKind::IndexOr { base, .. } | ExprKind::SliceIndex { base, .. } => root_ident(base),
        _ => None,
    }
}

fn expr_mentions_thread(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(s) => {
            matches!(s.as_str(), "tid" | "gid_x" | "gid_y" | "lid_x" | "lid_y" | "lane_id")
        }
        ExprKind::Binary(_, l, r) => expr_mentions_thread(l) || expr_mentions_thread(r),
        ExprKind::Unary(_, e) | ExprKind::Field(e, _) | ExprKind::Cast(e, _) => {
            expr_mentions_thread(e)
        }
        ExprKind::Call { callee, args } => {
            expr_mentions_thread(callee) || args.iter().any(|a| expr_mentions_thread(&a.expr))
        }
        _ => false,
    }
}

fn check_block(
    blk: &Block,
    in_gpu: bool,
    in_comptime: bool,
    non_uniform_gpu_branch: bool,
    consume_tail: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    linear_structs: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    check_block_with_ghost(blk, in_gpu, in_comptime, false, non_uniform_gpu_branch, consume_tail, env, active_caps, fns, linear_structs, diags)
}

fn check_block_with_ghost(
    blk: &Block,
    in_gpu: bool,
    in_comptime: bool,
    in_ghost: bool,
    non_uniform_gpu_branch: bool,
    consume_tail: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    linear_structs: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let mut local_names: Vec<String> = Vec::new();
    let mut diverged = false;
    for st in &blk.stmts {
        match st {
            Stmt::Const(c) => {
                check_expr_with_ghost(&c.value, in_gpu, true, false, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
            Stmt::Let {
                is_mut,
                is_ghost,
                name,
                name_span,
                ty,
                value,
                span,
            } => {
                let effective_ghost = in_ghost || *is_ghost;
                let lin_ty = ty
                    .as_ref()
                    .and_then(|t| type_linear_name(t, linear_structs))
                    .or_else(|| infer_linear_expr(value, env, fns, linear_structs));
                check_expr_with_ghost(value, in_gpu, in_comptime, effective_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                if lin_ty.is_some() {
                    if let ExprKind::Ident(src_name) = &value.kind {
                        if let Some(src_info) = env.get_mut(src_name) {
                            if src_info.is_linear {
                                src_info.moved_at = Some(value.span);
                            }
                        }
                    }
                }
                env.insert(
                    name.clone(),
                    BindingInfo {
                        is_mut: *is_mut,
                        is_ghost: effective_ghost,
                        is_cap: false,
                        is_linear: lin_ty.is_some(),
                        linear_type: lin_ty,
                        moved_at: None,
                        decl_span: *span,
                        // Nothing goes between the `for` and the `x` of `for x in xs`.
                        insert_mut_at: if *is_mut || is_loop_item(value) { None } else { Some(name_span.start) },
                        is_loop_item: is_loop_item(value),
                        ty: ty.clone(),
                    },
                );
                local_names.push(name.clone());
            }
            Stmt::GhostBlock { body, .. } => {
                let mut g_env = env.clone();
                check_block_with_ghost(body, in_gpu, in_comptime, true, non_uniform_gpu_branch, false, &mut g_env, active_caps, fns, linear_structs, diags);
            }
            Stmt::Assign { target, op, value, span } => {
                let target_is_ghost = root_ident(target)
                    .and_then(|r| env.get(&r))
                    .is_some_and(|b| b.is_ghost);
                if !in_ghost && !target_is_ghost {
                    check_expr_with_ghost(value, in_gpu, in_comptime, false, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                } else {
                    check_expr_with_ghost(value, in_gpu, in_comptime, true, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                }
                if let Some(root) = root_ident(target) {
                    if let Some(info) = env.get(&root) {
                        if in_ghost && !info.is_ghost {
                            diags.push(Diagnostic::error(
                                "GHO001",
                                format!("ghost block cannot mutate non-ghost runtime variable `{}`", root),
                                *span,
                                "ghost code must not alter runtime state",
                            ));
                        }
                        let whole = matches!(target.kind, ExprKind::Ident(_)) && *op == AssignOp::Set;
                        if whole && info.moved_at.is_some() && info.is_mut && !info.is_linear {
                            // `v = f(move v)`: the variable gets a new value.
                            if let Some(info) = env.get_mut(&root) {
                                info.moved_at = None;
                            }
                        } else if let Some(mv) = info.moved_at.filter(|_| info.is_mut) {
                            diags.push(
                                Diagnostic::error(
                                    "OWN002",
                                    format!("cannot assign to moved binding `{}`", root),
                                    *span,
                                    "value was already moved",
                                )
                                .with_secondary(mv, "moved here"),
                            );
                        } else if !info.is_mut {
                            let mut d = Diagnostic::error(
                                "OWN003",
                                format!("cannot mutate immutable binding `{}`", root),
                                *span,
                                if info.is_loop_item { item_reads(&root) } else { "declare as `mut` to allow exclusive mutation".to_string() },
                            )
                            .with_secondary(info.decl_span, "declared immutable here");
                            if let Some(pos) = info.insert_mut_at {
                                d = d.with_suggestion(
                                    format!("write `mut {}` where it is declared", root),
                                    Applicability::MachineApplicable,
                                    Span::new(pos, pos),
                                    "mut ",
                                );
                            }
                            diags.push(d);
                        }
                    }
                }
                check_expr_with_ghost(target, in_gpu, in_comptime, in_ghost || target_is_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                check_expr_with_ghost(cond, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                let live_linear_before: Vec<(String, String)> = env
                    .iter()
                    .filter(|(_, b)| b.is_linear && b.moved_at.is_none())
                    .map(|(k, b)| (k.clone(), b.linear_type.clone().unwrap_or_default()))
                    .collect();
                let nu = non_uniform_gpu_branch || (in_gpu && expr_mentions_thread(cond));
                let mut then_env = env.clone();
                let then_div = check_block(then_blk, in_gpu, in_comptime, nu, false, &mut then_env, active_caps, fns, linear_structs, diags);
                if let Some(eb) = else_blk {
                    let mut else_env = env.clone();
                    let else_div = check_block(eb, in_gpu, in_comptime, nu, false, &mut else_env, active_caps, fns, linear_structs, diags);
                    for (lname, lty) in &live_linear_before {
                        let t_cons = then_div || then_env.get(lname).is_some_and(|b| b.moved_at.is_some());
                        let e_cons = else_div || else_env.get(lname).is_some_and(|b| b.moved_at.is_some());
                        if t_cons && e_cons {
                            if let Some(b) = env.get_mut(lname) {
                                b.moved_at = Some(*span);
                            }
                        } else if t_cons != e_cons {
                            diags.push(Diagnostic::error(
                                "LIN002",
                                format!(
                                    "linear value `{}` (`{}`) is consumed on one branch of `if` but left unconsumed on the other",
                                    lname, lty
                                ),
                                *span,
                                "consume linear values identically along every control-flow branch",
                            ));
                            if let Some(b) = env.get_mut(lname) {
                                b.moved_at = Some(*span);
                            }
                        }
                    }
                    if then_div && else_div {
                        diverged = true;
                    }
                } else {
                    for (lname, lty) in &live_linear_before {
                        let t_cons = !then_div && then_env.get(lname).is_some_and(|b| b.moved_at.is_some());
                        if t_cons {
                            diags.push(Diagnostic::error(
                                "LIN002",
                                format!(
                                    "linear value `{}` (`{}`) is conditionally consumed inside `if` without an `else` branch",
                                    lname, lty
                                ),
                                *span,
                                "add an `else` branch that also consumes the linear value",
                            ));
                            if let Some(b) = env.get_mut(lname) {
                                b.moved_at = Some(*span);
                            }
                        }
                    }
                }
            }
            Stmt::While { cond, body, span, .. } => {
                check_expr_with_ghost(cond, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                let live_linear_before: Vec<(String, String)> = env
                    .iter()
                    .filter(|(_, b)| b.is_linear && b.moved_at.is_none())
                    .map(|(k, b)| (k.clone(), b.linear_type.clone().unwrap_or_default()))
                    .collect();
                let nu = non_uniform_gpu_branch || (in_gpu && expr_mentions_thread(cond));
                let mut loop_env = env.clone();
                check_block_with_ghost(body, in_gpu, in_comptime, in_ghost, nu, false, &mut loop_env, active_caps, fns, linear_structs, diags);
                for (lname, lty) in &live_linear_before {
                    if loop_env.get(lname).is_some_and(|b| b.moved_at.is_some()) {
                        diags.push(Diagnostic::error(
                            "LIN003",
                            format!(
                                "cannot consume outer linear value `{}` (`{}`) inside a `while` loop",
                                lname, lty
                            ),
                            *span,
                            "linear values must be consumed exactly once, outside loops",
                        ));
                        if let Some(b) = env.get_mut(lname) {
                            b.moved_at = Some(*span);
                        }
                    }
                }
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
                ..
            } => {
                check_expr_with_ghost(start, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                check_expr_with_ghost(end, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                let live_linear_before: Vec<(String, String)> = env
                    .iter()
                    .filter(|(_, b)| b.is_linear && b.moved_at.is_none())
                    .map(|(k, b)| (k.clone(), b.linear_type.clone().unwrap_or_default()))
                    .collect();
                let mut loop_env = env.clone();
                loop_env.insert(
                    var.clone(),
                    BindingInfo {
                        is_mut: false,
                        is_ghost: in_ghost,
                        is_cap: false,
                        is_linear: false,
                        linear_type: None,
                        moved_at: None,
                        decl_span: *span,
                        insert_mut_at: None,
                        is_loop_item: false,
                        ty: Some(TypeExpr::Named("usize".to_string(), vec![])),
                    },
                );
                check_block_with_ghost(body, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, false, &mut loop_env, active_caps, fns, linear_structs, diags);
                for (lname, lty) in &live_linear_before {
                    if loop_env.get(lname).is_some_and(|b| b.moved_at.is_some()) {
                        diags.push(Diagnostic::error(
                            "LIN003",
                            format!(
                                "cannot consume outer linear value `{}` (`{}`) inside a `for` loop",
                                lname, lty
                            ),
                            *span,
                            "linear values must be consumed exactly once, outside loops",
                        ));
                        if let Some(b) = env.get_mut(lname) {
                            b.moved_at = Some(*span);
                        }
                    }
                }
            }
            Stmt::Ret { value, span } => {
                if let Some(v) = value {
                    check_expr_with_ghost(v, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                    if let ExprKind::Ident(n) = &v.kind {
                        if let Some(b) = env.get_mut(n) {
                            if b.is_linear {
                                b.moved_at = Some(v.span);
                            }
                        }
                    }
                }
                for (lname, info) in env.iter() {
                    if info.is_linear && info.moved_at.is_none() {
                        diags.push(
                            Diagnostic::error(
                                "LIN001",
                                format!(
                                    "linear value `{}` of type `{}` leaked on `ret` without being consumed",
                                    lname,
                                    info.linear_type.as_deref().unwrap_or("?")
                                ),
                                *span,
                                "consume all @linear values before returning",
                            )
                            .with_secondary(info.decl_span, "linear value created here"),
                        );
                    }
                }
                diverged = true;
            }
            Stmt::Expr(e) => {
                check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
            Stmt::Break(_) | Stmt::Cont(_) => {}
        }
    }
    if let Some(tail) = &blk.tail {
        check_expr_with_ghost(tail, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        if consume_tail {
            if let ExprKind::Ident(n) = &tail.kind {
                if let Some(b) = env.get_mut(n) {
                    if b.is_linear {
                        b.moved_at = Some(tail.span);
                    }
                }
            }
        }
    }
    if !diverged {
        for n in &local_names {
            if let Some(info) = env.get(n) {
                if info.is_linear && info.moved_at.is_none() {
                    let is_task = info.linear_type.as_deref() == Some("Task");
                    diags.push(Diagnostic::error(
                        if is_task { "CON002" } else { "LIN001" },
                        format!(
                            "linear value `{}` of type `{}` dropped at scope end without being consumed",
                            n,
                            info.linear_type.as_deref().unwrap_or("?")
                        ),
                        info.decl_span,
                        if is_task {
                            "join or cancel spawned Task before scope exit"
                        } else {
                            "pass via `move` to a consumer, call `consume(move x)`, or return it"
                        },
                    ));
                }
            }
        }
    }
    for n in local_names {
        env.remove(&n);
    }
    diverged
}

fn collect_mutated_roots(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.kind {
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            collect_mutated_roots(cond, out);
            collect_mutated_roots_blk(then_blk, out);
            collect_mutated_roots_blk(else_blk, out);
        }
        ExprKind::Call { callee, args } => {
            collect_mutated_roots(callee, out);
            for a in args {
                if matches!(a.mode, ParamMode::Mut | ParamMode::Out) {
                    if let Some(r) = root_ident(&a.expr) {
                        out.insert(r);
                    }
                }
                collect_mutated_roots(&a.expr, out);
            }
        }
        ExprKind::Closure { body, .. } => collect_mutated_roots(body, out),
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            collect_mutated_roots(l, out);
            collect_mutated_roots(r, out);
        }
        ExprKind::IndexOr { base, key, default } => {
            collect_mutated_roots(base, out);
            collect_mutated_roots(key, out);
            collect_mutated_roots(default, out);
        }
        ExprKind::Unary(_, e) | ExprKind::Cast(e, _) | ExprKind::Field(e, _) | ExprKind::Try(e) => {
            collect_mutated_roots(e, out);
        }
        _ => {}
    }
}

fn collect_mutated_roots_blk(blk: &Block, out: &mut HashSet<String>) {
    for st in &blk.stmts {
        match st {
            Stmt::Assign { target, value, .. } => {
                if let Some(r) = root_ident(target) {
                    out.insert(r);
                }
                collect_mutated_roots(value, out);
            }
            Stmt::Const(c) => collect_mutated_roots(&c.value, out),
            Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Ret { value: Some(value), .. } => {
                collect_mutated_roots(value, out);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                collect_mutated_roots(cond, out);
                collect_mutated_roots_blk(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_mutated_roots_blk(eb, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_mutated_roots(cond, out);
                collect_mutated_roots_blk(body, out);
            }
            Stmt::ForRange { body, .. } => collect_mutated_roots_blk(body, out),
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_mutated_roots(t, out);
    }
}

fn check_cpu_scope_aliasing(scope_closure: &Expr, diags: &mut Vec<Diagnostic>) {
    let mut spawn_exprs = Vec::new();
    fn gather_spawns<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
        match &expr.kind {
            ExprKind::Closure { body, .. } => gather_spawns(body, out),
            ExprKind::IfExpr { then_blk, else_blk, .. } => {
                gather_spawns_blk(then_blk, out);
                gather_spawns_blk(else_blk, out);
            }
            ExprKind::MethodCall { method, args, .. } if method == "spawn" => {
                if let Some(a0) = args.first() {
                    out.push(&a0.expr);
                }
            }
            _ => {}
        }
    }
    fn gather_spawns_blk<'a>(blk: &'a Block, out: &mut Vec<&'a Expr>) {
        for st in &blk.stmts {
            match st {
                Stmt::Const(c) => gather_spawns(&c.value, out),
                Stmt::Let { value, .. } | Stmt::Expr(value) => gather_spawns(value, out),
                Stmt::If { then_blk, else_blk, .. } => {
                    gather_spawns_blk(then_blk, out);
                    if let Some(eb) = else_blk {
                        gather_spawns_blk(eb, out);
                    }
                }
                _ => {}
            }
        }
        if let Some(t) = &blk.tail {
            gather_spawns(t, out);
        }
    }
    gather_spawns(scope_closure, &mut spawn_exprs);
    let mut seen_muts: HashMap<String, Span> = HashMap::new();
    for sp_expr in spawn_exprs {
        let mut cur_muts = HashSet::new();
        collect_mutated_roots(sp_expr, &mut cur_muts);
        for m in cur_muts {
            if let Some(&prev) = seen_muts.get(&m) {
                diags.push(
                    Diagnostic::error(
                        "CON001",
                        format!(
                            "binding `{}` is mutated across multiple concurrent `cpu_scope` tasks (data race)",
                            m
                        ),
                        sp_expr.span,
                        "return partial values from `s.spawn(...)` and merge after `join()`",
                    )
                    .with_secondary(prev, "previously mutated in concurrent task here"),
                );
            } else {
                seen_muts.insert(m, sp_expr.span);
            }
        }
    }
}

fn check_expr(
    expr: &Expr,
    in_gpu: bool,
    in_comptime: bool,
    non_uniform_gpu_branch: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    linear_structs: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    check_expr_with_ghost(expr, in_gpu, in_comptime, false, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
}

fn check_expr_with_ghost(
    expr: &Expr,
    in_gpu: bool,
    in_comptime: bool,
    in_ghost: bool,
    non_uniform_gpu_branch: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    linear_structs: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    // Allow `proof_assert(...)` and `@lemma` calls to read ghost bindings without GHO001!
    if let ExprKind::Call { callee, args } = &expr.kind {
        let is_proof_call = match &callee.kind {
            ExprKind::Ident(s) => {
                s == "proof_assert"
                    || fns.get(s).is_some_and(|m| m.sig.attrs.iter().any(|a| a.name == "lemma"))
            }
            _ => false,
        };
        if is_proof_call {
            for a in args {
                check_expr_with_ghost(&a.expr, in_gpu, in_comptime, true, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
            return;
        }
    }
    if !in_ghost {
        // Non-interference gate (GHO001): non-ghost expressions cannot read ghost bindings!
        if let ExprKind::Ident(name) = &expr.kind {
            if let Some(info) = env.get(name) {
                if info.is_ghost {
                    diags.push(
                        Diagnostic::error(
                            "GHO001",
                            format!("non-ghost expression cannot read ghost binding `{}`", name),
                            expr.span,
                            "ghost bindings are erased at compile time; use only in `ghost`, `proof_assert`, `req`/`ens`/`inv`, or `@lemma`",
                        )
                        .with_secondary(info.decl_span, "declared `ghost` here"),
                    );
                }
            }
        }
    }
    match &expr.kind {
        ExprKind::Ident(name) => {
            if let Some(info) = env.get(name) {
                if let Some(mv) = info.moved_at {
                    diags.push(
                        Diagnostic::error(
                            "OWN002",
                            format!("use of moved value `{}`", name),
                            expr.span,
                            "value used after `move`",
                        )
                        .with_secondary(mv, "ownership transferred here"),
                    );
                }
            }
        }
        ExprKind::Call { callee, args } => {
            // Check GPU barrier uniformity (WGSL uniformity rule!)
            if in_gpu && non_uniform_gpu_branch {
                let is_barrier = match &callee.kind {
                    ExprKind::Ident(s) => s == "sync_block" || s == "sync_warp",
                    ExprKind::Path(segs) => segs.last().is_some_and(|s| s == "sync_block" || s == "sync_warp"),
                    _ => false,
                };
                if is_barrier {
                    diags.push(Diagnostic::error(
                        "GPU002",
                        "non-uniform barrier call inside thread-divergent branch (deadlock hazard)",
                        expr.span,
                        "hoist `sync_block()` out of branches conditioned on `tid`",
                    ));
                }
            }

            // Law of Exclusivity (MVS): no simultaneous `mut` + read/mut alias of one place in a call. Two fields
            // of a struct are two places. ownership.rs looks at the elements of a `Vec`, which Rust lends as a whole.
            let sig = if let ExprKind::Ident(n) = &callee.kind { fns.get(n).map(|f| &f.sig) } else { None };
            let params = sig.map_or(&[][..], |s| &s.params);
            let is_copied = |t: &TypeExpr| {
                let is_param = |tp: &TypeParam| matches!(t, TypeExpr::Named(n, _) if *n == tp.name) && tp.bounds.iter().any(|b| b == "Copy" || b == "Num");
                is_copy_value_type(t) || sig.is_some_and(|s| s.type_params.iter().any(is_param))
            };
            let mut lent: Vec<(String, bool, Span)> = Vec::new();
            for (i, arg) in args.iter().enumerate() {
                // `f(mut xs, xs.len)` and `f(mut xs, xs[0])` pass a number, not a view.
                let is_value = matches!(&arg.expr.kind, ExprKind::Field(_, f) if f == "len")
                    || params.get(i).is_some_and(|p| matches!(p.mode, ParamMode::Read | ParamMode::Move) && is_copied(&p.ty));
                let place = if in_gpu { place_root(&arg.expr).map(str::to_string) } else { place_name(&arg.expr) };
                let Some(place) = place.filter(|_| !is_value) else { continue };
                let is_mut = matches!(arg.mode, ParamMode::Mut | ParamMode::Out);
                if let Some((other, was_mut, prev)) = lent.iter().find(|(p, m, _)| (is_mut || *m) && overlap(p, &place)) {
                    let shown = |p: &str| p.replace("[]", "[..]");
                    let (what, label, note) = match (is_mut, *was_mut) {
                        (true, true) => ("passed as `mut` twice in one call", "second mutable projection violates `noalias`", "first mutable projection here"),
                        (true, false) => (
                            "passed as both read and `mut` in one call",
                            "mutable projection conflicts with active read view",
                            "immutable view passed here",
                        ),
                        _ => ("passed as read while `mut`-projected", "read view conflicts with exclusive `mut` projection", "mutable projection here"),
                    };
                    // `f(mut p, p.xs)`: the smaller one of the two is what both reach.
                    let both = if place.len() > other.len() { &place } else { other };
                    let msg = format!("exclusive aliasing violation: `{}` {}", shown(both), what);
                    diags.push(Diagnostic::error("OWN001", msg, arg.expr.span, label).with_secondary(*prev, note));
                }
                lent.push((place, is_mut, arg.expr.span));
            }

            // Check capability forwarding, inspect, broadcast, cpu_scope & ambient authority rules
            if let ExprKind::Ident(fn_name) = &callee.kind {
                if fn_name == "inspect" {
                    if args.len() == 2 && !matches!(args[1].expr.kind, ExprKind::Str(_)) {
                        diags.push(Diagnostic::error(
                            "TST001",
                            "second argument to `inspect(val, \"expected\")` must be a string literal",
                            args[1].expr.span,
                            "use a string literal so `schrimp test --update` can patch snapshots cleanly",
                        ));
                    }
                }
                if fn_name == "broadcast_2d" || fn_name == "broadcast" {
                    if args.first().is_some_and(|a| matches!(a.mode, ParamMode::Mut | ParamMode::Out)) {
                        diags.push(Diagnostic::error(
                            "SLC003",
                            "mutable broadcasting is forbidden (zero-stride mutable views violate MVS `noalias`)",
                            expr.span,
                            "broadcast only produces immutable read-only `StridedView`s",
                        ));
                    }
                }
                if fn_name == "gpu_graph" && !active_caps.contains("Gpu") {
                    diags.push(Diagnostic::error(
                        "GPU009",
                        "`gpu_graph` requires `cap gpu: Gpu` in caller signature",
                        expr.span,
                        "add `cap gpu: Gpu` to caller parameters",
                    ));
                }
                if in_gpu && matches!(fn_name.as_str(), "textureSample" | "tex_sample") {
                    diags.push(Diagnostic::error(
                        "GPU006",
                        format!("`{}` requires implicit fragment derivatives and is forbidden in compute `gpu fn`; use `tex_sample_2d(tex, samp, uv, 0.0)`", fn_name),
                        expr.span,
                        "pass explicit f32 LOD via `tex_sample_2d` (lowers to WGSL `textureSampleLevel`)",
                    ));
                }
                if in_gpu && non_uniform_gpu_branch && fn_name.starts_with("plane_") && fn_name != "plane_lane_id" && fn_name != "plane_size" {
                    diags.push(Diagnostic::error(
                        "GPU007",
                        format!("subgroup collective `{}` called inside thread-divergent branch (inactive-lane UB)", fn_name),
                        expr.span,
                        "move `plane_*` collective outside thread-dependent branches so all lanes participate uniformly",
                    ));
                }
                if fn_name == "cpu_scope" {
                    if !active_caps.contains("CpuPool") {
                        diags.push(Diagnostic::error(
                            "CON003",
                            "`cpu_scope` requires `cap cpu: CpuPool` in caller signature",
                            expr.span,
                            "add `cap cpu: CpuPool` to caller parameters",
                        ));
                    }
                    if let Some(cl) = args.get(1) {
                        check_cpu_scope_aliasing(&cl.expr, diags);
                    }
                }
                // Ban ambient stdlib shortcuts
                if matches!(
                    fn_name.as_str(),
                    "fs_read" | "fs_write" | "net_fetch" | "env_get" | "sys_exec"
                ) {
                    diags.push(Diagnostic::error(
                        if in_comptime { "CMP001" } else { "CAP001" },
                        format!(
                            "ambient host call `{}` is forbidden; pass an explicit `cap` handle (e.g. `cap fs:Fs`)",
                            fn_name
                        ),
                        expr.span,
                        "zero ambient authority enforced",
                    ));
                }
                if in_comptime && matches!(fn_name.as_str(), "dst_clock" | "dst_rng" | "buggify" | "cpu_scope") {
                    diags.push(Diagnostic::error(
                        "CMP001",
                        format!("impure/runtime call `{}` is forbidden inside `comptime`", fn_name),
                        expr.span,
                        "comptime must be pure and zero-I/O",
                    ));
                }
                if let Some(meta) = fns.get(fn_name) {
                    if let Some(replacement) = &meta.fix_inline {
                        diags.push(
                            Diagnostic::warning(
                                "DEP001",
                                format!(
                                    "`{}` is deprecated via @fix_inline; migrate call site to `{}`",
                                    fn_name, replacement
                                ),
                                callee.span,
                                "run `schrimp fix --apply-safe` to rewrite automatically",
                            )
                            .with_suggestion(
                                format!("replace `{}` with `{}`", fn_name, replacement),
                                Applicability::MachineApplicable,
                                callee.span,
                                replacement.clone(),
                            ),
                        );
                    }
                    for (_, cap_ty) in &meta.caps {
                        if !active_caps.contains(cap_ty) {
                            diags.push(Diagnostic::error(
                                "CAP001",
                                format!(
                                    "calling `{}` requires capability `{}`, which is not declared in caller signature",
                                    fn_name, cap_ty
                                ),
                                expr.span,
                                format!("add `cap {}: {}` to caller parameters", cap_ty.to_lowercase(), cap_ty),
                            ));
                        }
                    }
                }
            }

            // Evaluate argument expressions and record `move` invalidations
            let callee_sig = match &callee.kind {
                ExprKind::Ident(fn_name) => fns.get(fn_name).map(|m| &m.sig),
                _ => None,
            };
            for (idx, arg) in args.iter().enumerate() {
                check_expr_with_ghost(&arg.expr, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                let param_moves = callee_sig
                    .and_then(|s| s.params.get(idx))
                    .is_some_and(|p| p.mode == ParamMode::Move);
                if arg.mode == ParamMode::Move || param_moves {
                    if let ExprKind::Ident(name) = &arg.expr.kind {
                        if let Some(info) = env.get_mut(name) {
                            if !info.is_cap {
                                info.moved_at = Some(arg.expr.span);
                            }
                        }
                    }
                }
            }
        }
        ExprKind::MethodCall { receiver, method, args } => {
            check_expr_with_ghost(receiver, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            // SIMD001: the lanes of a swizzle are part of the instruction, not values
            if let Some(lanes) = simd_lanes(method, args) {
                let n = lanes.len();
                let limit = if method == "shuffle" { 2 * n } else { n };
                let bad = lanes.iter().find(|l| !matches!(l.expr.kind, ExprKind::Int(k) if (0..limit as i128).contains(&k)));
                if !matches!(n, 2 | 4 | 8 | 16) || bad.is_some() {
                    diags.push(Diagnostic::error(
                        "SIMD001",
                        format!("`.{}()` needs one lane number per lane of the result, each an integer literal", method),
                        bad.map_or(expr.span, |l| l.expr.span),
                        if n == 0 {
                            "lane numbers missing".to_string()
                        } else {
                            format!("with {} lanes, write literals from 0 to {}", n, limit - 1)
                        },
                    ));
                }
            }
            // SOA001: forbid mutating a single SoaVec column's length independently (`ps.life.push(...)`)
            if matches!(method.as_str(), "push" | "pop" | "clear" | "swap_remove") {
                if let ExprKind::Field(base, col) = &receiver.kind {
                    if let ExprKind::Ident(bname) = &base.kind {
                        if let Some(info) = env.get(bname) {
                            if matches!(&info.ty, Some(TypeExpr::Named(tn, _)) if tn == "SoaVec") {
                                diags.push(Diagnostic::error(
                                    "SOA001",
                                    format!("cannot call `.{}()` directly on SoA column `{}.{}` (would desync parallel array lengths)", method, bname, col),
                                    expr.span,
                                    format!("call `{}.{}(...)` on the whole SoaVec instead", bname, method),
                                ));
                            }
                        }
                    }
                }
            }
            if method == "split_at" {
                if let ExprKind::Ident(rname) = &receiver.kind {
                    if let Some(info) = env.get_mut(rname) {
                        // Descend disjoint split freezes/consumes parent view so parent & children never alias (GPU005)
                        info.moved_at = Some(receiver.span);
                    }
                }
            }
            if method == "join" {
                if let ExprKind::Ident(rname) = &receiver.kind {
                    if let Some(info) = env.get_mut(rname) {
                        if info.is_linear {
                            info.moved_at = Some(receiver.span);
                        }
                    }
                }
            }
            for a in args {
                check_expr_with_ghost(&a.expr, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                if a.mode == ParamMode::Move {
                    if let ExprKind::Ident(aname) = &a.expr.kind {
                        if let Some(info) = env.get_mut(aname) {
                            if !info.is_cap {
                                info.moved_at = Some(a.expr.span);
                            }
                        }
                    }
                }
            }
        }
        ExprKind::Binary(_, l, r) => {
            check_expr_with_ghost(l, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            check_expr_with_ghost(r, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::Unary(_, e)
        | ExprKind::Field(e, _)
        | ExprKind::Cast(e, _) => {
            check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::Try(e) => {
            check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            for (lname, info) in env.iter() {
                if info.is_linear && info.moved_at.is_none() {
                    diags.push(
                        Diagnostic::error(
                            "LIN004",
                            format!(
                                "cannot use `?` early-return while linear value `{}` (`{}`) is still live",
                                lname,
                                info.linear_type.as_deref().unwrap_or("?")
                            ),
                            expr.span,
                            "consume all @linear values before `?` or handle the error via `match`",
                        )
                        .with_secondary(info.decl_span, "linear value still live here"),
                    );
                }
            }
        }
        ExprKind::Index(base, idx) => {
            check_expr_with_ghost(base, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            check_expr_with_ghost(idx, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::IndexOr { base, key, default } => {
            check_expr_with_ghost(base, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            check_expr_with_ghost(key, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            check_expr_with_ghost(default, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::SliceIndex { base, args } => {
            check_expr_with_ghost(base, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            for a in args {
                match a {
                    SliceArg::Index(e) => {
                        check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                    }
                    SliceArg::Range { start, end, step, span, .. } => {
                        if let Some(s) = start {
                            check_expr_with_ghost(s, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                        }
                        if let Some(e) = end {
                            check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                        }
                        if let Some(st) = step {
                            if matches!(st.kind, ExprKind::Int(0)) {
                                diags.push(Diagnostic::error(
                                    "SLC001",
                                    "stride slice step cannot be zero (`::0`)",
                                    *span,
                                    "use a non-zero positive or negative step",
                                ));
                            }
                            check_expr_with_ghost(st, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
                        }
                    }
                }
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, v) in fields {
                check_expr_with_ghost(v, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
            if let Some(r) = rest {
                check_expr_with_ghost(r, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
        }
        ExprKind::Repeat(x, _) => {
            check_expr_with_ghost(x, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::ArrayLit(elems) => {
            for e in elems {
                check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            }
        }
        ExprKind::IfExpr {
            cond,
            then_blk,
            else_blk,
        } => {
            check_expr_with_ghost(cond, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            let mut t_env = env.clone();
            let mut e_env = env.clone();
            check_block_with_ghost(then_blk, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, true, &mut t_env, active_caps, fns, linear_structs, diags);
            check_block_with_ghost(else_blk, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, true, &mut e_env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::Match { scrutinee, arms } => {
            check_expr_with_ghost(scrutinee, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, env, active_caps, fns, linear_structs, diags);
            // One arm runs, so each starts with what is there before the `match`.
            let before = env.clone();
            for a in arms {
                let mut a_env = before.clone();
                let bound = a.pattern.names();
                a_env.retain(|n, _| !bound.contains(&n));
                for e in a.exprs() {
                    check_expr_with_ghost(e, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, &mut a_env, active_caps, fns, linear_structs, diags);
                }
                // `ownership.rs` follows the other values.
                for (name, b) in env.iter_mut().filter(|(name, b)| b.is_linear && !bound.contains(name)) {
                    b.moved_at = b.moved_at.or(a_env.get(name).and_then(|x| x.moved_at));
                }
            }
        }
        ExprKind::Supervise { body, on_err } => {
            if in_comptime {
                diags.push(Diagnostic::error(
                    "CMP001",
                    "`supervise` fault boundary is forbidden inside pure `comptime`",
                    expr.span,
                    "comptime cannot catch runtime panics",
                ));
            }
            let mut b_env = env.clone();
            check_block_with_ghost(body, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, true, &mut b_env, active_caps, fns, linear_structs, diags);
            if let Some(fb) = on_err {
                let mut f_env = env.clone();
                check_block_with_ghost(fb, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, true, &mut f_env, active_caps, fns, linear_structs, diags);
            }
        }
        ExprKind::Comptime(blk) => {
            let mut c_env = env.clone();
            let no_caps = HashSet::new();
            check_block(blk, false, true, false, true, &mut c_env, &no_caps, fns, linear_structs, diags);
        }
        ExprKind::Block(blk) => {
            let mut b_env = env.clone();
            check_block_with_ghost(blk, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, true, &mut b_env, active_caps, fns, linear_structs, diags);
        }
        ExprKind::Closure { params, body } => {
            let mut cl_env = env.clone();
            for p in params {
                cl_env.insert(
                    p.clone(),
                    BindingInfo {
                        is_mut: true,
                        is_ghost: in_ghost,
                        is_cap: false,
                        is_linear: false,
                        linear_type: None,
                        moved_at: None,
                        decl_span: expr.span,
                        insert_mut_at: None,
                        is_loop_item: false,
                        ty: None,
                    },
                );
            }
            check_expr_with_ghost(body, in_gpu, in_comptime, in_ghost, non_uniform_gpu_branch, &mut cl_env, active_caps, fns, linear_structs, diags);
        }
        _ => {}
    }
}

/// Compiler-as-Oracle: `schrimp query layout` returns exact C-ABI sizes, alignments & GPU 16-byte / Vec3 warnings.
pub fn query_layout_json(prog: &Program) -> String {
    let mut out = String::from("{\"structs\":[");
    let mut first = true;
    for item in &prog.items {
        if let Item::Struct(s) = item {
            if !first {
                out.push(',');
            }
            first = false;
            let mut offset = 0usize;
            let mut max_align = 1usize;
            let mut has_vec3 = false;
            let mut fields_json = String::from("[");
            for (i, f) in s.fields.iter().enumerate() {
                if matches!(&f.ty, TypeExpr::Named(n, _) if n == "Vec3") {
                    has_vec3 = true;
                }
                let (sz, al) = type_size_align(&f.ty);
                max_align = max_align.max(al);
                let aligned = (offset + al - 1) / al * al;
                let pad = aligned - offset;
                offset = aligned + sz;
                if i > 0 {
                    fields_json.push(',');
                }
                fields_json.push_str(&format!(
                    "{{\"name\":{},\"type\":{},\"offset\":{},\"size\":{},\"align\":{},\"pad_before\":{}}}",
                    json_str(&f.name),
                    json_str(&f.ty.format()),
                    aligned,
                    sz,
                    al,
                    pad
                ));
            }
            fields_json.push(']');
            let total_size = (offset + max_align - 1) / max_align * max_align;
            let is_open = s.open_rest.is_some();
            let gpu_16b_aligned = total_size % 16 == 0 && !has_vec3 && !is_open;
            let is_linear = s.attrs.iter().any(|a| a.name == "linear");
            out.push_str(&format!(
                "{{\"name\":{},\"linear\":{},\"open_record\":{},\"size\":{},\"align\":{},\"gpu_16b_aligned\":{},\"vec3_gpu_padding_warning\":{},\"fields\":{}}}",
                json_str(&s.name),
                is_linear,
                is_open,
                total_size,
                max_align,
                gpu_16b_aligned,
                has_vec3,
                fields_json
            ));
        }
    }
    out.push_str("]}");
    out
}

pub fn type_size_align_by_name(name: &str) -> (usize, usize) {
    match name {
        "u8" | "i8" | "bool" | "f8e4" | "f8e5" => (1, 1),
        "u16" | "i16" | "f16" | "bf16" => (2, 2),
        "u32" | "i32" | "f32" => (4, 4),
        "Id" => (8, 4),
        "u64" | "i64" | "f64" | "usize" | "isize" | "Vec2" => (8, 8),
        "Vec3" => (12, 4),
        "Vec4" => (16, 16),
        _ if simd_type(name).is_some() => (16, 16),
        "str" => (16, 8),
        "Vec" | "Buf" => (24, 8),
        "Arena" | "DenseArena" => (64, 8),
        "DetMap" | "FastDetMap" => (24, 8),
        _ => (8, 8),
    }
}

fn type_size_align(ty: &TypeExpr) -> (usize, usize) {
    match ty {
        TypeExpr::Named(n, _) => type_size_align_by_name(n.as_str()),
        TypeExpr::Slice(_) => (16, 8),
        TypeExpr::Array(t, n) => {
            let (size, align) = type_size_align(t);
            (size * n.number().unwrap_or(0), align)
        }
        TypeExpr::Void => (0, 1),
        _ => (16, 8),
    }
}

/// Compiler-as-Oracle: `schrimp query graph` returns module symbol outline, capabilities, contracts & GPU kernels.
pub fn query_graph_json(prog: &Program) -> String {
    let mut impl_names: HashSet<String> = HashSet::new();
    for item in &prog.items {
        match item {
            Item::Fn(f) => { impl_names.insert(f.sig.name.clone()); }
            Item::Struct(s) => { impl_names.insert(s.name.clone()); }
            Item::Enum(e) => { impl_names.insert(e.name.clone()); }
            Item::Const(c) => { impl_names.insert(c.name.clone()); }
            _ => {}
        }
    }
    let mut out = String::from("{");
    out.push_str(&format!(
        "\"module\":{},\"items\":[",
        prog.mod_name
            .as_deref()
            .map(json_str)
            .unwrap_or_else(|| "null".to_string())
    ));
    let mut first = true;
    for item in &prog.items {
        if !first {
            out.push(',');
        }
        first = false;
        match item {
            Item::Declare(d) => {
                let (kind, name) = match d {
                    DeclareItem::Fn(s) => ("declare_fn", s.name.as_str()),
                    DeclareItem::Struct { name, .. } => ("declare_struct", name.as_str()),
                    DeclareItem::Enum { name, .. } => ("declare_enum", name.as_str()),
                    DeclareItem::Const { name, .. } => ("declare_const", name.as_str()),
                };
                out.push_str(&format!(
                    "{{\"kind\":{},\"name\":{},\"declared\":true,\"implemented\":{}}}",
                    json_str(kind),
                    json_str(name),
                    impl_names.contains(name)
                ));
            }
            Item::Struct(s) => out.push_str(&format!(
                "{{\"kind\":\"struct\",\"name\":{},\"pub\":{},\"fields\":{}}}",
                json_str(&s.name),
                s.is_pub,
                s.fields.len()
            )),
            Item::Enum(e) => out.push_str(&format!(
                "{{\"kind\":\"enum\",\"name\":{},\"pub\":{},\"variants\":{}}}",
                json_str(&e.name),
                e.is_pub,
                e.variants.len()
            )),
            Item::Spec(sp) => out.push_str(&format!(
                "{{\"kind\":\"spec\",\"sealed\":{},\"name\":{},\"sigs\":{}}}",
                sp.is_sealed,
                json_str(&sp.name),
                sp.sigs.len()
            )),
            Item::PluginInterface(pi) => out.push_str(&format!(
                "{{\"kind\":\"plugin_interface\",\"name\":{},\"sigs\":{}}}",
                json_str(&pi.name),
                pi.sigs.len()
            )),
            Item::Const(c) => out.push_str(&format!(
                "{{\"kind\":\"const\",\"name\":{},\"type\":{}}}",
                json_str(&c.name),
                json_str(&c.ty.format())
            )),
            Item::Test(t) => out.push_str(&format!(
                "{{\"kind\":\"test\",\"name\":{}}}",
                json_str(&t.name)
            )),
            Item::Fn(f) => {
                let caps: Vec<String> = f
                    .sig
                    .params
                    .iter()
                    .filter(|p| p.mode == ParamMode::Cap)
                    .map(|p| json_str(&p.ty.format()))
                    .collect();
                out.push_str(&format!(
                    "{{\"kind\":{},\"name\":{},\"pub\":{},\"ret\":{},\"caps\":[{}],\"contracts\":{},\"noalias_params\":{}}}",
                    json_str(if f.sig.is_gpu { "gpu_fn" } else { "fn" }),
                    json_str(&f.sig.name),
                    f.sig.is_pub,
                    json_str(&f.sig.ret.format()),
                    caps.join(","),
                    f.sig.contracts.len(),
                    f.sig.params.iter().filter(|p| p.mode == ParamMode::Mut).count()
                ));
            }
            Item::ExternC { .. } => {}
        }
    }
    out.push_str("]}");
    out
}

fn check_unsafe_gpu_calls(blk: &Block, fn_name: &str, diags: &mut Vec<Diagnostic>) {
    for st in &blk.stmts {
        match st {
            Stmt::Const(c) => check_unsafe_gpu_expr(&c.value, fn_name, diags),
            Stmt::Expr(e) | Stmt::Let { value: e, .. } | Stmt::Assign { value: e, .. } => {
                check_unsafe_gpu_expr(e, fn_name, diags);
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                check_unsafe_gpu_expr(cond, fn_name, diags);
                check_unsafe_gpu_calls(then_blk, fn_name, diags);
                if let Some(eb) = else_blk {
                    check_unsafe_gpu_calls(eb, fn_name, diags);
                }
            }
            Stmt::ForRange { body, .. } | Stmt::While { body, .. } => {
                check_unsafe_gpu_calls(body, fn_name, diags);
            }
            _ => {}
        }
    }
}

fn check_unsafe_gpu_expr(expr: &Expr, fn_name: &str, diags: &mut Vec<Diagnostic>) {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                if matches!(n.as_str(), "tile_mma" | "ptx_inline" | "mbarrier_wait" | "tma_load") {
                    diags.push(Diagnostic::error(
                        "GPU008",
                        format!("Tier-3 intrinsic `{}` in `{}` requires `unsafe gpu fn`", n, fn_name),
                        expr.span,
                        "prefix kernel declaration with `unsafe gpu fn` to opt into Tier-3 native GPU intrinsics",
                    ));
                }
            }
            for a in args {
                check_unsafe_gpu_expr(&a.expr, fn_name, diags);
            }
        }
        ExprKind::Binary(_, l, r) => {
            check_unsafe_gpu_expr(l, fn_name, diags);
            check_unsafe_gpu_expr(r, fn_name, diags);
        }
        ExprKind::Unary(_, inner) | ExprKind::Cast(inner, _) => check_unsafe_gpu_expr(inner, fn_name, diags),
        _ => {}
    }
}

/// Words of Rust that Schrimp's own grammar takes as a name. Schrimp code becomes Rust code with the same names.
const RUST_WORDS: &[&str] = &[
    "Self", "abstract", "async", "await", "become", "box", "continue", "crate", "do", "dyn", "extern", "final", "gen", "impl", "loop",
    "macro", "override", "priv", "ref", "return", "self", "static", "super", "trait", "try", "type", "typeof", "unsized", "virtual",
    "where", "yield",
];

fn check_reserved_names(prog: &Program, diags: &mut Vec<Diagnostic>) {
    fn check_local_consts(
        blk: &Block,
        outer_consts: &HashMap<&str, Span>,
        outer_locals: &HashMap<&str, Span>,
        diags: &mut Vec<Diagnostic>,
    ) {
        let mut consts = outer_consts.clone();
        let mut here_consts: HashMap<&str, Span> = HashMap::new();
        let mut locals = outer_locals.clone();
        for st in &blk.stmts {
            match st {
                Stmt::Const(c) => {
                    if let Some(&at) = here_consts.get(c.name.as_str()) {
                        let msg = format!("two constants named `{}` in the same block", c.name);
                        diags.push(Diagnostic::error("NAM009", msg, c.span, "rename one of them").with_secondary(at, "first defined here"));
                    } else if let Some(&at) = consts.get(c.name.as_str()) {
                        let msg = format!("`{}` is the name of a constant, so nothing else can have it", c.name);
                        diags.push(Diagnostic::error("NAM008", msg, c.span, "use another name").with_secondary(at, "the constant"));
                    } else if let Some(&at) = locals.get(c.name.as_str()) {
                        let msg = format!("constant `{}` has the same name as a local variable", c.name);
                        diags.push(Diagnostic::error("NAM008", msg, c.span, "use another name").with_secondary(at, "declared here"));
                    }
                    here_consts.insert(&c.name, c.span);
                    consts.insert(&c.name, c.span);
                }
                Stmt::Let { name, name_span, value, .. } => {
                    check_expr_local_consts(value, &consts, &locals, diags);
                    if let Some(&at) = consts.get(name.as_str()) {
                        let msg = format!("`{}` is the name of a constant, so nothing else can have it", name);
                        diags.push(Diagnostic::error("NAM008", msg, *name_span, "use another name").with_secondary(at, "the constant"));
                    }
                    locals.insert(name, *name_span);
                }
                Stmt::ForRange { var, start, end, body, span, .. } => {
                    check_expr_local_consts(start, &consts, &locals, diags);
                    check_expr_local_consts(end, &consts, &locals, diags);
                    if let Some(&at) = consts.get(var.as_str()) {
                        let msg = format!("`{}` is the name of a constant, so nothing else can have it", var);
                        diags.push(Diagnostic::error("NAM008", msg, *span, "use another name").with_secondary(at, "the constant"));
                    }
                    let mut inner_locals = locals.clone();
                    inner_locals.insert(var, *span);
                    check_local_consts(body, &consts, &inner_locals, diags);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    check_expr_local_consts(cond, &consts, &locals, diags);
                    check_local_consts(then_blk, &consts, &locals, diags);
                    if let Some(eb) = else_blk {
                        check_local_consts(eb, &consts, &locals, diags);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    check_expr_local_consts(cond, &consts, &locals, diags);
                    check_local_consts(body, &consts, &locals, diags);
                }
                Stmt::Assign { target, value, .. } => {
                    check_expr_local_consts(target, &consts, &locals, diags);
                    check_expr_local_consts(value, &consts, &locals, diags);
                }
                Stmt::Ret { value: Some(e), .. } | Stmt::Expr(e) => check_expr_local_consts(e, &consts, &locals, diags),
                Stmt::GhostBlock { body, .. } => check_local_consts(body, &consts, &locals, diags),
                Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
            }
        }
        if let Some(tail) = &blk.tail {
            check_expr_local_consts(tail, &consts, &locals, diags);
        }
    }
    fn check_expr_local_consts(
        e: &Expr,
        consts: &HashMap<&str, Span>,
        locals: &HashMap<&str, Span>,
        diags: &mut Vec<Diagnostic>,
    ) {
        match &e.kind {
            ExprKind::Closure { params, body } => {
                let mut inner_locals = locals.clone();
                for p in params {
                    if let Some(&at) = consts.get(p.as_str()) {
                        let msg = format!("`{}` is the name of a constant, so nothing else can have it", p);
                        diags.push(Diagnostic::error("NAM008", msg, e.span, "use another name").with_secondary(at, "the constant"));
                    }
                    inner_locals.insert(p, e.span);
                }
                check_expr_local_consts(body, consts, &inner_locals, diags);
            }
            ExprKind::Block(b) | ExprKind::Comptime(b) => check_local_consts(b, consts, locals, diags),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                check_expr_local_consts(cond, consts, locals, diags);
                check_local_consts(then_blk, consts, locals, diags);
                check_local_consts(else_blk, consts, locals, diags);
            }
            ExprKind::Match { scrutinee, arms } => {
                check_expr_local_consts(scrutinee, consts, locals, diags);
                for a in arms {
                    if let Some(c) = &a.cond {
                        check_expr_local_consts(c, consts, locals, diags);
                    }
                    check_expr_local_consts(&a.body, consts, locals, diags);
                }
            }
            ExprKind::Supervise { body, on_err } => {
                check_local_consts(body, consts, locals, diags);
                if let Some(b) = on_err {
                    check_local_consts(b, consts, locals, diags);
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Try(x) | ExprKind::Repeat(x, _) => {
                check_expr_local_consts(x, consts, locals, diags);
            }
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                check_expr_local_consts(l, consts, locals, diags);
                check_expr_local_consts(r, consts, locals, diags);
            }
            ExprKind::IndexOr { base, key, default } => {
                check_expr_local_consts(base, consts, locals, diags);
                check_expr_local_consts(key, consts, locals, diags);
                check_expr_local_consts(default, consts, locals, diags);
            }
            ExprKind::Call { callee, args } => {
                check_expr_local_consts(callee, consts, locals, diags);
                args.iter().for_each(|a| check_expr_local_consts(&a.expr, consts, locals, diags));
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                check_expr_local_consts(receiver, consts, locals, diags);
                args.iter().for_each(|a| check_expr_local_consts(&a.expr, consts, locals, diags));
            }
            ExprKind::SliceIndex { base, args } => {
                check_expr_local_consts(base, consts, locals, diags);
                for a in args {
                    match a {
                        SliceArg::Index(x) => check_expr_local_consts(x, consts, locals, diags),
                        SliceArg::Range { start, end, step, .. } => {
                            [start, end, step].into_iter().flatten().for_each(|x| check_expr_local_consts(x, consts, locals, diags));
                        }
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter().for_each(|(_, x)| check_expr_local_consts(x, consts, locals, diags));
                if let Some(r) = rest {
                    check_expr_local_consts(r, consts, locals, diags);
                }
            }
            ExprKind::ArrayLit(xs) => xs.iter().for_each(|x| check_expr_local_consts(x, consts, locals, diags)),
            _ => {}
        }
    }
    #[derive(Default)]
    struct Names {
        locals: Vec<(String, Span)>,
        others: Vec<(String, Span)>,
    }
    impl Visit for Names {
        fn stmt(&mut self, st: &Stmt) -> bool {
            match st {
                Stmt::Let { name, name_span, .. } => self.locals.push((name.clone(), *name_span)),
                Stmt::Const(c) => self.others.push((c.name.clone(), c.span)),
                Stmt::ForRange { var, span, .. } => self.locals.push((var.clone(), *span)),
                _ => {}
            }
            true
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Closure { params, .. } => self.locals.extend(params.iter().map(|p| (p.clone(), e.span))),
                // The name of a constant is compared with it.
                ExprKind::Match { arms, .. } => arms.iter().for_each(|a| self.others.extend(a.pattern.names().into_iter().map(|n| (n.clone(), a.pattern.span)))),
                _ => {}
            }
            true
        }
    }
    let mut names = Names::default();
    let mut consts: HashMap<&str, Span> = HashMap::new();
    for item in &prog.items {
        match item {
            Item::Fn(f) => {
                names.others.push((f.sig.name.clone(), f.sig.span));
                names.locals.extend(f.sig.params.iter().map(|p| (p.name.clone(), p.span)));
                walk_block(&mut names, &f.body);
            }
            Item::Struct(s) => {
                names.others.push((s.name.clone(), s.span));
                names.others.extend(s.fields.iter().map(|f| (f.name.clone(), f.span)));
            }
            Item::Enum(e) => {
                names.others.push((e.name.clone(), e.span));
                names.others.extend(e.variants.iter().map(|v| (v.name.clone(), v.span)));
            }
            Item::Const(c) => {
                names.others.push((c.name.clone(), c.span));
                consts.insert(&c.name, c.span);
            }
            Item::Test(t) => walk_block(&mut names, &t.body),
            Item::Declare(_) | Item::Spec(_) | Item::PluginInterface(_) | Item::ExternC { .. } => {}
        }
    }
    for item in &prog.items {
        match item {
            Item::Fn(f) => {
                let mut params: HashMap<&str, Span> = HashMap::new();
                for p in &f.sig.params {
                    if let Some(&at) = consts.get(p.name.as_str()) {
                        let msg = format!("`{}` is the name of a constant, so nothing else can have it", p.name);
                        diags.push(Diagnostic::error("NAM008", msg, p.span, "use another name").with_secondary(at, "the constant"));
                    }
                    params.insert(&p.name, p.span);
                }
                check_local_consts(&f.body, &consts, &params, diags);
            }
            Item::Test(t) => check_local_consts(&t.body, &consts, &HashMap::new(), diags),
            _ => {}
        }
    }
    for (name, span) in names.locals.into_iter().chain(names.others) {
        if RUST_WORDS.contains(&&*prog.files.plain(&name)) {
            diags.push(Diagnostic::error(
                "NAM007",
                format!("`{}` cannot be a name: it is a word of Rust, which Schrimp code is compiled to", name),
                span,
                format!("write `{}_`, for example", name),
            ));
        }
    }
}

/// A constant is part of the program: it owns no memory, and nothing changes it.
fn check_constants(prog: &Program, diags: &mut Vec<Diagnostic>) {
    /// The part of the type that would need memory of its own.
    fn owned<'a>(ty: &'a TypeExpr, structs: &HashMap<&str, &'a StructDecl>, in_struct: bool, depth: usize) -> Option<&'a TypeExpr> {
        match ty {
            TypeExpr::Slice(t) | TypeExpr::Array(t, _) => owned(t, structs, in_struct, depth + 1),
            TypeExpr::Named(n, _) => match n.as_str() {
                "str" if !in_struct => None,
                "str" | "Vec" | "DetMap" | "FastDetMap" | "Arena" | "DenseArena" | "Signal" | "SoaVec" => Some(ty),
                // A struct in a struct in a struct is deep enough to stop at a type that contains itself.
                _ if depth > 8 => None,
                _ => structs.get(n.as_str())?.fields.iter().find_map(|f| owned(&f.ty, structs, true, depth + 1)),
            },
            _ => None,
        }
    }
    fn check_block_consts<'a>(
        blk: &'a Block,
        structs: &HashMap<&str, &'a StructDecl>,
        outer_consts: &HashMap<&'a str, &'a TypeExpr>,
        found: &mut Vec<(String, Span)>,
        diags: &mut Vec<Diagnostic>,
    ) {
        let mut consts = outer_consts.clone();
        for st in &blk.stmts {
            match st {
                Stmt::Const(c) => {
                    if let Some(part) = owned(&c.ty, structs, false, 0) {
                        let msg = format!("constant `{}` cannot hold a `{}`, which owns memory", c.name, part.format());
                        diags.push(Diagnostic::error("CMP006", msg, c.span, "a table is a slice: `const T: []f32 = [1.0, 2.0];`"));
                    }
                    consts.insert(&c.name, &c.ty);
                }
                Stmt::Assign { target, value, .. } => {
                    if let Some(n) = root_ident(target).filter(|n| consts.contains_key(n.as_str())) {
                        found.push((n, target.span));
                    }
                    check_expr_const_writes(target, structs, &consts, found, diags);
                    check_expr_const_writes(value, structs, &consts, found, diags);
                }
                Stmt::Let { value, .. } | Stmt::Expr(value) | Stmt::Ret { value: Some(value), .. } => {
                    check_expr_const_writes(value, structs, &consts, found, diags);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    check_expr_const_writes(cond, structs, &consts, found, diags);
                    check_block_consts(then_blk, structs, &consts, found, diags);
                    if let Some(eb) = else_blk {
                        check_block_consts(eb, structs, &consts, found, diags);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    check_expr_const_writes(cond, structs, &consts, found, diags);
                    check_block_consts(body, structs, &consts, found, diags);
                }
                Stmt::ForRange { start, end, body, .. } => {
                    check_expr_const_writes(start, structs, &consts, found, diags);
                    check_expr_const_writes(end, structs, &consts, found, diags);
                    check_block_consts(body, structs, &consts, found, diags);
                }
                Stmt::GhostBlock { body, .. } => check_block_consts(body, structs, &consts, found, diags),
                Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
            }
        }
        if let Some(tail) = &blk.tail {
            check_expr_const_writes(tail, structs, &consts, found, diags);
        }
    }
    fn check_expr_const_writes<'a>(
        e: &'a Expr,
        structs: &HashMap<&str, &'a StructDecl>,
        consts: &HashMap<&'a str, &'a TypeExpr>,
        found: &mut Vec<(String, Span)>,
        diags: &mut Vec<Diagnostic>,
    ) {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                check_expr_const_writes(callee, structs, consts, found, diags);
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(n) = root_ident(&a.expr).filter(|n| consts.contains_key(n.as_str())) {
                            found.push((n, a.expr.span));
                        }
                    }
                    check_expr_const_writes(&a.expr, structs, consts, found, diags);
                }
            }
            ExprKind::MethodCall { receiver, method, args } => {
                check_expr_const_writes(receiver, structs, consts, found, diags);
                if let Some(n) = root_ident(receiver) {
                    if let Some(ty) = consts.get(n.as_str()) {
                        let class = match ty {
                            TypeExpr::Slice(_) | TypeExpr::Array(..) => Some("[]"),
                            TypeExpr::Named(t, _) if t == "str" => Some("str"),
                            _ => None,
                        };
                        if class.is_some_and(|c| crate::builtins::self_use(c, method) == crate::builtins::SelfUse::Change) {
                            found.push((n, receiver.span));
                        }
                    }
                }
                for a in args {
                    if a.mode == ParamMode::Mut {
                        if let Some(n) = root_ident(&a.expr).filter(|n| consts.contains_key(n.as_str())) {
                            found.push((n, a.expr.span));
                        }
                    }
                    check_expr_const_writes(&a.expr, structs, consts, found, diags);
                }
            }
            ExprKind::Block(b) | ExprKind::Comptime(b) => check_block_consts(b, structs, consts, found, diags),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                check_expr_const_writes(cond, structs, consts, found, diags);
                check_block_consts(then_blk, structs, consts, found, diags);
                check_block_consts(else_blk, structs, consts, found, diags);
            }
            ExprKind::Match { scrutinee, arms } => {
                check_expr_const_writes(scrutinee, structs, consts, found, diags);
                for a in arms {
                    if let Some(c) = &a.cond {
                        check_expr_const_writes(c, structs, consts, found, diags);
                    }
                    check_expr_const_writes(&a.body, structs, consts, found, diags);
                }
            }
            ExprKind::Supervise { body, on_err } => {
                check_block_consts(body, structs, consts, found, diags);
                if let Some(b) = on_err {
                    check_block_consts(b, structs, consts, found, diags);
                }
            }
            ExprKind::Closure { body, .. } | ExprKind::Unary(_, body) | ExprKind::Cast(body, _) | ExprKind::Field(body, _) | ExprKind::Try(body) | ExprKind::Repeat(body, _) => {
                check_expr_const_writes(body, structs, consts, found, diags);
            }
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                check_expr_const_writes(l, structs, consts, found, diags);
                check_expr_const_writes(r, structs, consts, found, diags);
            }
            ExprKind::IndexOr { base, key, default } => {
                check_expr_const_writes(base, structs, consts, found, diags);
                check_expr_const_writes(key, structs, consts, found, diags);
                check_expr_const_writes(default, structs, consts, found, diags);
            }
            ExprKind::SliceIndex { base, args } => {
                check_expr_const_writes(base, structs, consts, found, diags);
                for a in args {
                    match a {
                        SliceArg::Index(x) => check_expr_const_writes(x, structs, consts, found, diags),
                        SliceArg::Range { start, end, step, .. } => {
                            [start, end, step].into_iter().flatten().for_each(|x| check_expr_const_writes(x, structs, consts, found, diags));
                        }
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter().for_each(|(_, x)| check_expr_const_writes(x, structs, consts, found, diags));
                if let Some(r) = rest {
                    check_expr_const_writes(r, structs, consts, found, diags);
                }
            }
            ExprKind::ArrayLit(xs) => xs.iter().for_each(|x| check_expr_const_writes(x, structs, consts, found, diags)),
            _ => {}
        }
    }
    let mut structs = HashMap::new();
    let mut top_consts: HashMap<&str, &TypeExpr> = HashMap::new();
    let mut found: Vec<(String, Span)> = Vec::new();
    for item in &prog.items {
        match item {
            Item::Struct(s) => drop(structs.insert(s.name.as_str(), s)),
            Item::Const(c) => drop(top_consts.insert(&c.name, &c.ty)),
            _ => {}
        }
    }
    for item in &prog.items {
        match item {
            Item::Const(c) => {
                if let Some(part) = owned(&c.ty, &structs, false, 0) {
                    let msg = format!("constant `{}` cannot hold a `{}`, which owns memory", c.name, part.format());
                    diags.push(Diagnostic::error("CMP006", msg, c.span, "a table is a slice: `const T: []f32 = [1.0, 2.0];`"));
                }
            }
            Item::Fn(f) => check_block_consts(&f.body, &structs, &top_consts, &mut found, diags),
            Item::Test(t) => check_block_consts(&t.body, &structs, &top_consts, &mut found, diags),
            _ => {}
        }
    }
    for (name, span) in found {
        diags.push(Diagnostic::error("OWN003", format!("cannot change constant `{}`", name), span, "copy it first: `let mut own = copy(..);`"));
    }
}

/// A slice is a part of something the caller has: which parameter that is must be clear from the signature.
fn check_returned_slices(prog: &Program, diags: &mut Vec<Diagnostic>) {
    let called = comptime_fns_called(prog);
    for item in &prog.items {
        let Item::Fn(f) = item else { continue };
        if returned_slice_has_owner(&f.sig) || f.sig.is_comptime && !called.contains(&f.sig.name) {
            continue;
        }
        let msg = format!("`{}` returns a `{}`, and not exactly one parameter can own it", f.sig.name, f.sig.ret.format());
        let hint = if f.sig.is_comptime {
            "call it in a `comptime` block or a constant, where the result becomes part of the program"
        } else {
            "return a `Vec[T]`, or take one slice or struct by reference only"
        };
        diags.push(Diagnostic::error("OWN006", msg, f.sig.span, hint));
    }
}

/// The part of a type that shader code has no number for. It would become a 32-bit one without a word, and
/// a `[]u8` a buffer of `u32`.
fn not_on_gpu(ty: &TypeExpr) -> Option<&str> {
    match ty {
        TypeExpr::Named(n, args) if args.is_empty() => {
            let others = ["i8", "u8", "i16", "u16", "i64", "u64", "isize", "f64", "f16", "bf16", "f8e4", "f8e5"];
            others.contains(&n.as_str()).then_some(n.as_str())
        }
        TypeExpr::Named(_, args) => args.iter().find_map(not_on_gpu),
        TypeExpr::Slice(t) | TypeExpr::Array(t, _) | TypeExpr::Option(t) => not_on_gpu(t),
        TypeExpr::Result(t, e) => not_on_gpu(t).or_else(|| not_on_gpu(e)),
        TypeExpr::Void => None,
    }
}

fn check_gpu_numbers(prog: &Program, diags: &mut Vec<Diagnostic>) {
    struct Written(Vec<(TypeExpr, Span)>);
    impl Visit for Written {
        fn stmt(&mut self, st: &Stmt) -> bool {
            if let Stmt::Let { ty: Some(ty), span, .. } = st {
                self.0.push((ty.clone(), *span));
            }
            true
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Cast(_, ty) => self.0.push((ty.clone(), e.span)),
                ExprKind::Repeat(_, n) => self.0.push((TypeExpr::Array(Box::new(TypeExpr::Void), n.clone()), e.span)),
                _ => {}
            }
            true
        }
    }
    fn has_array(ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Array(..) => true,
            TypeExpr::Named(_, args) => args.iter().any(has_array),
            TypeExpr::Slice(t) | TypeExpr::Option(t) => has_array(t),
            TypeExpr::Result(t, e) => has_array(t) || has_array(e),
            TypeExpr::Void => false,
        }
    }
    for item in &prog.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "gpu_helper") {
            continue;
        }
        let mut types = Written(f.sig.params.iter().map(|p| (p.ty.clone(), p.span)).collect());
        types.0.push((f.sig.ret.clone(), f.sig.span));
        for a in f.sig.attrs.iter().filter(|a| a.name == "shared" || a.name == "shared_tile") {
            types.0.extend(a.args.get(1).map(|t| (TypeExpr::Named(t.value.clone(), vec![]), a.span)));
        }
        walk_block(&mut types, &f.body);
        for (ty, span) in &types.0 {
            if has_array(ty) {
                let msg = format!("`{}` uses an array `[T; N]`, which GPU code cannot hold yet", f.sig.name);
                diags.push(Diagnostic::error("GPU013", msg, *span, "use a `Vec4`, separate variables or a `[]T` parameter"));
            }
            if let Some(n) = not_on_gpu(ty) {
                diags.push(Diagnostic::error(
                    "GPU012",
                    format!("`{}` uses `{}`, which GPU code has no number for", f.sig.name, n),
                    *span,
                    "use `f32`, `i32`, `u32` or `usize`; pack smaller numbers into a `u32`",
                ));
            }
        }
    }
}

/// `@target(avx2)` compiles the body of a function a second time, for CPUs with AVX2 (see `emit_fn`).
fn check_target_attrs(prog: &Program, diags: &mut Vec<Diagnostic>) {
    for item in &prog.items {
        let attrs: Vec<&Attr> = match item {
            Item::Fn(f) => f.sig.attrs.iter().collect(),
            Item::Declare(DeclareItem::Fn(sig)) => sig.attrs.iter().collect(),
            Item::Spec(s) => s.sigs.iter().flat_map(|sig| &sig.attrs).collect(),
            Item::PluginInterface(p) => p.sigs.iter().flat_map(|sig| &sig.attrs).collect(),
            Item::Struct(s) => s.attrs.iter().collect(),
            Item::Enum(e) => e.attrs.iter().collect(),
            Item::Test(t) => t.attrs.iter().collect(),
            _ => continue,
        };
        for attr in attrs.into_iter().filter(|a| a.name == "target") {
            let name = |a: &AttrArg| a.key.iter().map(|k| format!("{}=", k)).collect::<String>() + &a.value;
            let unknown = attr.args.iter().map(name).find(|n| n != "avx2");
            let (code, msg, hint) = match (item, unknown) {
                (Item::Fn(f), _) if f.sig.is_gpu => (
                    "CPU002",
                    format!("`{}` is a `gpu fn`, and `@target` chooses between CPUs", f.sig.name),
                    "remove `@target`, or write it on a `fn` that runs on the CPU",
                ),
                (Item::Fn(_), Some(n)) => {
                    ("CPU001", format!("`@target` knows no CPU feature `{}`", n), "write `@target(avx2)`; there is no other feature")
                }
                (Item::Fn(_), None) if attr.args.is_empty() => {
                    ("CPU001", "`@target` names no CPU feature".to_string(), "write `@target(avx2)`; there is no other feature")
                }
                (Item::Fn(_), None) => continue,
                _ => (
                    "CPU002",
                    "`@target` compiles a body for another CPU, and there is no body of a `fn` here".to_string(),
                    "write it on the `fn` that has the body",
                ),
            };
            diags.push(Diagnostic::error(code, msg, attr.span, hint));
        }
    }
}

/// `@json("wire-name")` renames a struct field or enum variant in JSON.
fn check_json_attrs(prog: &Program, diags: &mut Vec<Diagnostic>) {
    fn check_member<'a>(kind: &str, owner: &str, name: &'a str, attrs: &'a [Attr], diags: &mut Vec<Diagnostic>) -> &'a str {
        let mut wire = name;
        let mut seen = false;
        for attr in attrs {
            if attr.name != "json" {
                diags.push(Diagnostic::error(
                    "JSN001",
                    format!("unknown attribute `@{}` on {} `{}` of `{}`", attr.name, kind, name, owner),
                    attr.span,
                    "only `@json(\"name\")` can stand here",
                ));
                continue;
            }
            if seen {
                diags.push(Diagnostic::error(
                    "JSN001",
                    format!("{} `{}` of `{}` already has a `@json` name", kind, name, owner),
                    attr.span,
                    "keep one `@json(\"name\")`",
                ));
                continue;
            }
            seen = true;
            match attr.args.as_slice() {
                [arg] if arg.key.is_none() && arg.is_str => wire = arg.value.as_str(),
                _ => diags.push(Diagnostic::error(
                    "JSN001",
                    "`@json` needs one quoted name".to_string(),
                    attr.span,
                    "write `@json(\"content-type\")`",
                )),
            }
        }
        wire
    }
    fn check_unique<'a>(kind: &str, plural: &str, owner: &str, members: impl Iterator<Item = (&'a str, &'a [Attr], Span)>, diags: &mut Vec<Diagnostic>) {
        let mut seen: HashMap<&'a str, (&'a str, Span)> = HashMap::new();
        for (name, attrs, span) in members {
            let wire = check_member(kind, owner, name, attrs, diags);
            if let Some(&(first_name, first_span)) = seen.get(wire) {
                diags.push(
                    Diagnostic::error(
                        "JSN002",
                        format!("two {} of `{}` have the JSON name `{}`", plural, owner, wire.escape_debug()),
                        span,
                        "give each one a different JSON name",
                    )
                    .with_secondary(first_span, format!("{} `{}` already uses this JSON name", kind, first_name)),
                );
            } else {
                seen.insert(wire, (name, span));
            }
        }
    }
    for item in &prog.items {
        let top_attrs: Vec<&Attr> = match item {
            Item::Fn(f) => f.sig.attrs.iter().collect(),
            Item::Declare(DeclareItem::Fn(sig)) => sig.attrs.iter().collect(),
            Item::Declare(DeclareItem::Struct { attrs, .. }) | Item::Declare(DeclareItem::Enum { attrs, .. }) => attrs.iter().collect(),
            Item::Spec(s) => s.sigs.iter().flat_map(|sig| &sig.attrs).collect(),
            Item::PluginInterface(p) => p.sigs.iter().flat_map(|sig| &sig.attrs).collect(),
            Item::Struct(s) => s.attrs.iter().collect(),
            Item::Enum(e) => e.attrs.iter().collect(),
            Item::Test(t) => t.attrs.iter().collect(),
            _ => Vec::new(),
        };
        for attr in top_attrs.into_iter().filter(|a| a.name == "json") {
            diags.push(Diagnostic::error(
                "JSN001",
                "`@json` names a field or variant, not a whole item".to_string(),
                attr.span,
                "write `@json(\"name\")` on a field of a `struct` or a variant of an `enum`",
            ));
        }
        match item {
            Item::Struct(s) => check_unique("field", "fields", &s.name, s.fields.iter().map(|f| (f.name.as_str(), f.attrs.as_slice(), f.span)), diags),
            Item::Enum(e) => check_unique("variant", "variants", &e.name, e.variants.iter().map(|v| (v.name.as_str(), v.attrs.as_slice(), v.span)), diags),
            Item::Declare(DeclareItem::Struct { name, fields: Some(fs), .. }) => {
                check_unique("field", "fields", name, fs.iter().map(|f| (f.name.as_str(), f.attrs.as_slice(), f.span)), diags);
            }
            Item::Declare(DeclareItem::Enum { name, variants: Some(vs), .. }) => {
                check_unique("variant", "variants", name, vs.iter().map(|v| (v.name.as_str(), v.attrs.as_slice(), v.span)), diags);
            }
            _ => {}
        }
    }
}

/// A constant that a shader cannot hold would be missing from the generated WGSL.
fn check_gpu_constants(prog: &Program, diags: &mut Vec<Diagnostic>) {
    for item in &prog.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "gpu_helper") {
            continue;
        }
        fn check_local_gpu_consts(blk: &Block, fn_name: &str, fn_span: Span, diags: &mut Vec<Diagnostic>) {
            for st in &blk.stmts {
                match st {
                    Stmt::Const(c) if wgsl_const(c).is_none() => {
                        diags.push(
                            Diagnostic::error(
                                "GPU011",
                                format!("`{}` uses the constant `{}`, which a shader cannot hold", fn_name, c.name),
                                c.span,
                                "a constant for the GPU is a finite number that fits 32 bits, a bool, or a `Vec2`, `Vec3` or `Vec4`",
                            )
                            .with_secondary(fn_span, "used in this function"),
                        );
                    }
                    Stmt::If { then_blk, else_blk, .. } => {
                        check_local_gpu_consts(then_blk, fn_name, fn_span, diags);
                        if let Some(eb) = else_blk {
                            check_local_gpu_consts(eb, fn_name, fn_span, diags);
                        }
                    }
                    Stmt::While { body, .. } | Stmt::ForRange { body, .. } | Stmt::GhostBlock { body, .. } => {
                        check_local_gpu_consts(body, fn_name, fn_span, diags);
                    }
                    _ => {}
                }
            }
        }
        for c in constants_in(prog, f) {
            if wgsl_const(c).is_none() {
                diags.push(
                    Diagnostic::error(
                        "GPU011",
                        format!("`{}` uses the constant `{}`, which a shader cannot hold", f.sig.name, c.name),
                        c.span,
                        "a constant for the GPU is a finite number that fits 32 bits, a bool, or a `Vec2`, `Vec3` or `Vec4`",
                    )
                    .with_secondary(f.sig.span, "used in this function"),
                );
            }
        }
        check_local_gpu_consts(&f.body, &f.sig.name, f.sig.span, diags);
    }
}

/// `@copy` promises that a plain use copies the value, so every part must be a plain value itself.
fn check_copy_types(prog: &Program, diags: &mut Vec<Diagnostic>) {
    let is_copy = |attrs: &[Attr]| attrs.iter().any(|a| a.name == "copy");
    let marked: HashSet<&str> = prog
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) if is_copy(&s.attrs) => Some(s.name.as_str()),
            Item::Enum(e) if is_copy(&e.attrs) => Some(e.name.as_str()),
            _ => None,
        })
        .collect();
    let mut not_plain = |owner: &str, params: &[TypeParam], part: &str, ty: &TypeExpr, span: Span| {
        if !copies_implicitly(ty, params, &marked) {
            diags.push(Diagnostic::error(
                "OWN005",
                format!("`@copy` type `{}` has `{}: {}`, which does not copy by itself", owner, part, ty.format()),
                span,
                "remove `@copy` and write `copy(x)` where a second value is needed, or mark the inner type `@copy`",
            ));
        }
    };
    for item in &prog.items {
        match item {
            Item::Struct(s) if is_copy(&s.attrs) => {
                for f in &s.fields {
                    not_plain(&s.name, &s.type_params, &f.name, &f.ty, f.span);
                }
                if let Some(rest) = &s.open_rest {
                    let map = TypeExpr::Named("DetMap".to_string(), Vec::new());
                    not_plain(&s.name, &s.type_params, &rest.name, &map, rest.span);
                }
            }
            Item::Enum(e) if is_copy(&e.attrs) => {
                for v in &e.variants {
                    if let Some(p) = &v.payload {
                        not_plain(&e.name, &e.type_params, &v.name, p, e.span);
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn copies_implicitly(ty: &TypeExpr, params: &[TypeParam], marked: &HashSet<&str>) -> bool {
    match ty {
        TypeExpr::Option(t) | TypeExpr::Array(t, _) => copies_implicitly(t, params, marked),
        TypeExpr::Named(n, args) => {
            is_copy_value_type(ty)
                || params.iter().any(|p| &p.name == n)
                || (marked.contains(n.as_str()) || n == "Option") && args.iter().all(|a| copies_implicitly(a, params, marked))
        }
        _ => false,
    }
}
