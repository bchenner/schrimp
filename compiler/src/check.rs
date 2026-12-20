use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::manifest::SchrimpManifest;
use crate::span::{Applicability, Diagnostic, Span, json_str};

#[derive(Debug, Clone)]
struct BindingInfo {
    is_mut: bool,
    is_cap: bool,
    moved_at: Option<Span>,
    decl_span: Span,
    insert_mut_at: Option<usize>,
    ty: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
struct FnMeta {
    sig: FnSig,
    caps: Vec<(String, String)>, // (name, Type)
    fix_inline: Option<String>,
}

pub fn check_program(prog: &Program) -> Vec<Diagnostic> {
    check_program_with_manifest(prog, &SchrimpManifest::default())
}

pub fn check_program_with_manifest(prog: &Program, manifest: &SchrimpManifest) -> Vec<Diagnostic> {
    let mut diags = Vec::new();

    // 0. Manifest edition check
    if let Some(ed) = &manifest.edition {
        if !matches!(ed.as_str(), "2027-preview" | "2027" | "0.1" | "0.2") {
            diags.push(Diagnostic::warning(
                "MAN001",
                format!("unknown Schrimp edition `{}` in Schrimp.toml (supported: 2027-preview)", ed),
                Span::new(0, 0),
                "check edition in Schrimp.toml",
            ));
        }
    }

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

    // Collect top-level structs, enums, specs, and functions
    let mut structs: HashMap<String, &StructDecl> = HashMap::new();
    let mut enums: HashMap<String, &EnumDecl> = HashMap::new();
    let mut fns: HashMap<String, FnMeta> = HashMap::new();
    let mut specs: Vec<&SpecDecl> = Vec::new();

    for item in &prog.items {
        match item {
            Item::Struct(s) => {
                // Enforce second-class borrows: struct fields cannot store raw borrowed slices `[]T`
                for field in &s.fields {
                    if matches!(field.ty, TypeExpr::Slice(_)) {
                        diags.push(
                            Diagnostic::error(
                                "OWN004",
                                format!(
                                    "struct `{}` field `{}` cannot store borrowed slice `{}` (borrows are second-class in Schrimp)",
                                    s.name,
                                    field.name,
                                    field.ty.format()
                                ),
                                field.span,
                                "use an owned `Vec[T]` or `Arena[T]` handle `Id[T]` instead",
                            )
                            .with_suggestion(
                                "replace borrowed slice with owned Vec",
                                Applicability::MaybeIncorrect,
                                field.span,
                                format!(
                                    "{}: Vec[{}]",
                                    field.name,
                                    match &field.ty {
                                        TypeExpr::Slice(inner) => inner.format(),
                                        _ => "T".to_string(),
                                    }
                                ),
                            ),
                        );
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

    // 2. Sealed spec verification (signature, capability ceiling, contract preservation)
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
                    // Contract weakening check: implementation must keep at least all spec contracts
                    if sp.is_sealed && imp.contracts.len() < req_sig.contracts.len() {
                        diags.push(
                            Diagnostic::error(
                                "SPEC004",
                                format!(
                                    "function `{}` omits contract clauses required by sealed spec `{}`",
                                    imp.name, sp.name
                                ),
                                imp.span,
                                "cannot weaken a sealed spec contract",
                            )
                            .with_secondary(req_sig.span, "required contract(s) in sealed spec"),
                        );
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

    // 3. Per-function MVS ownership, capability, and GPU Tier 1 checks
    for item in &prog.items {
        if let Item::Fn(f) = item {
            check_fn(f, &fns, &structs, &enums, &mut diags);
        } else if let Item::Test(t) = item {
            let mut env: HashMap<String, BindingInfo> = HashMap::new();
            let empty_caps = HashSet::new();
            check_block(&t.body, false, false, &mut env, &empty_caps, &fns, &mut diags);
        }
    }

    diags
}

fn check_fn(
    f: &FnDecl,
    fns: &HashMap<String, FnMeta>,
    _structs: &HashMap<String, &StructDecl>,
    _enums: &HashMap<String, &EnumDecl>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut env: HashMap<String, BindingInfo> = HashMap::new();
    let mut active_caps: HashSet<String> = HashSet::new();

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
        env.insert(
            p.name.clone(),
            BindingInfo {
                is_mut: matches!(p.mode, ParamMode::Mut | ParamMode::Out | ParamMode::Move),
                is_cap: p.mode == ParamMode::Cap,
                moved_at: None,
                decl_span: p.span,
                insert_mut_at: None,
                ty: Some(p.ty.clone()),
            },
        );
    }

    check_block(
        &f.body,
        f.sig.is_gpu,
        false,
        &mut env,
        &active_caps,
        fns,
        diags,
    );
}

fn root_ident(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.clone()),
        ExprKind::Field(base, _) | ExprKind::Index(base, _) => root_ident(base),
        _ => None,
    }
}

fn expr_mentions_thread(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(s) => {
            s == "tid" || s == "gid_x" || s == "gid_y" || s == "thread_id" || s == "lane_id"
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
    non_uniform_gpu_branch: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut local_names: Vec<String> = Vec::new();
    for st in &blk.stmts {
        match st {
            Stmt::Let {
                is_mut,
                name,
                name_span,
                ty,
                value,
                span,
            } => {
                check_expr(value, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                env.insert(
                    name.clone(),
                    BindingInfo {
                        is_mut: *is_mut,
                        is_cap: false,
                        moved_at: None,
                        decl_span: *span,
                        insert_mut_at: if *is_mut { None } else { Some(name_span.start) },
                        ty: ty.clone(),
                    },
                );
                local_names.push(name.clone());
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                check_expr(value, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                if let Some(root) = root_ident(target) {
                    if let Some(info) = env.get(&root) {
                        if let Some(mv) = info.moved_at {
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
                                "declare as `mut` to allow exclusive mutation",
                            )
                            .with_secondary(info.decl_span, "declared immutable here");
                            if let Some(pos) = info.insert_mut_at {
                                d = d.with_suggestion(
                                    format!("add `mut` to `let {}`", root),
                                    Applicability::MachineApplicable,
                                    Span::new(pos, pos),
                                    "mut ",
                                );
                            }
                            diags.push(d);
                        }
                    }
                }
                check_expr(target, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                check_expr(cond, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                let nu = non_uniform_gpu_branch || (in_gpu && expr_mentions_thread(cond));
                let mut then_env = env.clone();
                check_block(then_blk, in_gpu, nu, &mut then_env, active_caps, fns, diags);
                if let Some(eb) = else_blk {
                    let mut else_env = env.clone();
                    check_block(eb, in_gpu, nu, &mut else_env, active_caps, fns, diags);
                }
            }
            Stmt::While { cond, body, .. } => {
                check_expr(cond, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                let nu = non_uniform_gpu_branch || (in_gpu && expr_mentions_thread(cond));
                let mut loop_env = env.clone();
                check_block(body, in_gpu, nu, &mut loop_env, active_caps, fns, diags);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
                ..
            } => {
                check_expr(start, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                check_expr(end, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                let mut loop_env = env.clone();
                loop_env.insert(
                    var.clone(),
                    BindingInfo {
                        is_mut: false,
                        is_cap: false,
                        moved_at: None,
                        decl_span: *span,
                        insert_mut_at: None,
                        ty: Some(TypeExpr::Named("usize".to_string(), vec![])),
                    },
                );
                check_block(body, in_gpu, non_uniform_gpu_branch, &mut loop_env, active_caps, fns, diags);
            }
            Stmt::Ret { value, .. } => {
                if let Some(v) = value {
                    check_expr(v, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                }
            }
            Stmt::Expr(e) => {
                check_expr(e, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
            Stmt::Break(_) | Stmt::Cont(_) => {}
        }
    }
    if let Some(tail) = &blk.tail {
        check_expr(tail, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
    }
    for n in local_names {
        env.remove(&n);
    }
}

fn check_expr(
    expr: &Expr,
    in_gpu: bool,
    non_uniform_gpu_branch: bool,
    env: &mut HashMap<String, BindingInfo>,
    active_caps: &HashSet<String>,
    fns: &HashMap<String, FnMeta>,
    diags: &mut Vec<Diagnostic>,
) {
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
                        "hoist `sync_block()` out of branches conditioned on `tid`/`thread_id`",
                    ));
                }
            }

            // Law of Exclusivity (MVS): no simultaneous `mut` + read/mut alias on the same root binding!
            let mut read_roots: HashMap<String, Span> = HashMap::new();
            let mut mut_roots: HashMap<String, Span> = HashMap::new();
            for arg in args {
                if let Some(root) = root_ident(&arg.expr) {
                    if matches!(arg.mode, ParamMode::Mut | ParamMode::Out) {
                        if let Some(&prev) = mut_roots.get(&root) {
                            diags.push(
                                Diagnostic::error(
                                    "OWN001",
                                    format!(
                                        "exclusive aliasing violation: `{}` passed as `mut` twice in one call",
                                        root
                                    ),
                                    arg.expr.span,
                                    "second mutable projection violates `noalias`",
                                )
                                .with_secondary(prev, "first mutable projection here"),
                            );
                        } else if let Some(&prev) = read_roots.get(&root) {
                            diags.push(
                                Diagnostic::error(
                                    "OWN001",
                                    format!(
                                        "exclusive aliasing violation: `{}` passed as both read and `mut` in one call",
                                        root
                                    ),
                                    arg.expr.span,
                                    "mutable projection conflicts with active read view",
                                )
                                .with_secondary(prev, "immutable view passed here"),
                            );
                        }
                        mut_roots.insert(root.clone(), arg.expr.span);
                    } else {
                        if let Some(&prev) = mut_roots.get(&root) {
                            diags.push(
                                Diagnostic::error(
                                    "OWN001",
                                    format!(
                                        "exclusive aliasing violation: `{}` passed as read while `mut`-projected",
                                        root
                                    ),
                                    arg.expr.span,
                                    "read view conflicts with exclusive `mut` projection",
                                )
                                .with_secondary(prev, "mutable projection here"),
                            );
                        }
                        read_roots.insert(root.clone(), arg.expr.span);
                    }
                }
            }

            // Check capability forwarding & ambient authority rules
            if let ExprKind::Ident(fn_name) = &callee.kind {
                // Ban ambient stdlib shortcuts
                if matches!(
                    fn_name.as_str(),
                    "fs_read" | "fs_write" | "net_fetch" | "env_get" | "sys_exec"
                ) {
                    diags.push(Diagnostic::error(
                        "CAP001",
                        format!(
                            "ambient host call `{}` is forbidden; pass an explicit `cap` handle (e.g. `cap fs:Fs`)",
                            fn_name
                        ),
                        expr.span,
                        "zero ambient authority enforced",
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
            for arg in args {
                check_expr(&arg.expr, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
                if arg.mode == ParamMode::Move {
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
        ExprKind::MethodCall { receiver, args, .. } => {
            check_expr(receiver, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            for a in args {
                check_expr(&a.expr, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
        }
        ExprKind::Binary(_, l, r) => {
            check_expr(l, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            check_expr(r, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
        }
        ExprKind::Unary(_, e)
        | ExprKind::Field(e, _)
        | ExprKind::Cast(e, _)
        | ExprKind::Try(e) => {
            check_expr(e, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
        }
        ExprKind::Index(base, idx) => {
            check_expr(base, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            check_expr(idx, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
        }
        ExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                check_expr(v, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
        }
        ExprKind::ArrayLit(elems) => {
            for e in elems {
                check_expr(e, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
        }
        ExprKind::IfExpr {
            cond,
            then_blk,
            else_blk,
        } => {
            check_expr(cond, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            let mut t_env = env.clone();
            let mut e_env = env.clone();
            check_block(then_blk, in_gpu, non_uniform_gpu_branch, &mut t_env, active_caps, fns, diags);
            check_block(else_blk, in_gpu, non_uniform_gpu_branch, &mut e_env, active_caps, fns, diags);
        }
        ExprKind::Match { scrutinee, arms } => {
            check_expr(scrutinee, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            for a in arms {
                check_expr(&a.body, in_gpu, non_uniform_gpu_branch, env, active_caps, fns, diags);
            }
        }
        ExprKind::Supervise { body, on_err } => {
            let mut b_env = env.clone();
            check_block(body, in_gpu, non_uniform_gpu_branch, &mut b_env, active_caps, fns, diags);
            if let Some(fb) = on_err {
                let mut f_env = env.clone();
                check_block(fb, in_gpu, non_uniform_gpu_branch, &mut f_env, active_caps, fns, diags);
            }
        }
        _ => {}
    }
}

/// Compiler-as-Oracle: `lacon query layout` returns exact C-ABI sizes, alignments & GPU 16-byte warnings.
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
            let mut fields_json = String::from("[");
            for (i, f) in s.fields.iter().enumerate() {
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
            let gpu_16b_aligned = total_size % 16 == 0;
            out.push_str(&format!(
                "{{\"name\":{},\"size\":{},\"align\":{},\"gpu_16b_aligned\":{},\"fields\":{}}}",
                json_str(&s.name),
                total_size,
                max_align,
                gpu_16b_aligned,
                fields_json
            ));
        }
    }
    out.push_str("]}");
    out
}

fn type_size_align(ty: &TypeExpr) -> (usize, usize) {
    match ty {
        TypeExpr::Named(n, _) => match n.as_str() {
            "u8" | "i8" | "bool" | "f8e4" | "f8e5" => (1, 1),
            "u16" | "i16" | "f16" | "bf16" => (2, 2),
            "u32" | "i32" | "f32" => (4, 4),
            "u64" | "i64" | "f64" | "usize" | "isize" | "Vec2" => (8, 8),
            "Vec3" => (12, 4),
            "Vec4" => (16, 16),
            "str" => (16, 8),
            "Vec" | "Buf" => (24, 8),
            _ => (8, 8),
        },
        TypeExpr::Slice(_) => (16, 8),
        TypeExpr::Void => (0, 1),
        _ => (16, 8),
    }
}

/// Compiler-as-Oracle: `lacon query graph` returns module symbol outline, capabilities, contracts & GPU kernels.
pub fn query_graph_json(prog: &Program) -> String {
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
        }
    }
    out.push_str("]}");
    out
}
