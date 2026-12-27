use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::codegen_rust::with_debug;
use crate::sources::Sources;
use crate::span::{Diagnostic, Span};

/// Emits WGSL Dual structs and forward (`d_<fn>`) + reverse (`grad_<fn>`) differentiated functions
/// for all `@diff`-annotated functions. Modeled on Khronos Slang (`Slang.D`) source-to-source AD.
pub fn emit_wgsl_autodiff(prog: &Program) -> String {
    let diff_fns = collect_diff_fns(prog);
    if diff_fns.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    out.push_str("// --- Schrimp Wave 2 Shader Automatic Differentiation (@diff) ---\n");
    out.push_str("struct Dual  { p: f32, d: f32 };\n");
    out.push_str("struct Dual2 { p: vec2<f32>, d: vec2<f32> };\n");
    out.push_str("struct Dual3 { p: vec3<f32>, d: vec3<f32> };\n");
    out.push_str("struct Dual4 { p: vec4<f32>, d: vec4<f32> };\n\n");
    out.push_str("fn dual(p: f32, d: f32) -> Dual { return Dual(p, d); }\n");
    out.push_str("fn dual_const(p: f32) -> Dual { return Dual(p, 0.0); }\n");
    out.push_str("fn dual_add(a: Dual, b: Dual) -> Dual { return Dual(a.p + b.p, a.d + b.d); }\n");
    out.push_str("fn dual_sub(a: Dual, b: Dual) -> Dual { return Dual(a.p - b.p, a.d - b.d); }\n");
    out.push_str("fn dual_neg(a: Dual) -> Dual { return Dual(-a.p, -a.d); }\n");
    out.push_str("fn dual_mul(a: Dual, b: Dual) -> Dual { return Dual(a.p * b.p, a.d * b.p + a.p * b.d); }\n");
    out.push_str("fn dual_div(a: Dual, b: Dual) -> Dual { let z = a.p / b.p; return Dual(z, (a.d - z * b.d) / b.p); }\n");
    out.push_str("fn dual_sin(a: Dual) -> Dual { return Dual(sin(a.p), cos(a.p) * a.d); }\n");
    out.push_str("fn dual_cos(a: Dual) -> Dual { return Dual(cos(a.p), -sin(a.p) * a.d); }\n");
    out.push_str("fn dual_exp(a: Dual) -> Dual { let z = exp(a.p); return Dual(z, z * a.d); }\n");
    out.push_str("fn dual_log(a: Dual) -> Dual { return Dual(log(a.p), a.d / a.p); }\n");
    out.push_str("fn dual_sqrt(a: Dual) -> Dual { let z = sqrt(max(a.p, 0.0)); return Dual(z, select(0.0, a.d / (2.0 * z), z > 1e-12)); }\n");
    out.push_str("fn dual_pow(u: Dual, v: Dual) -> Dual {\n");
    out.push_str("  let z = pow(max(u.p, 0.0), v.p);\n");
    out.push_str("  let tu = select(0.0, select(v.p * pow(max(u.p, 1e-30), v.p - 1.0) * u.d, u.d, v.p == 1.0), u.d != 0.0);\n");
    out.push_str("  let tv = select(0.0, z * log(max(u.p, 1e-30)) * v.d, v.d != 0.0 && u.p > 0.0);\n");
    out.push_str("  return Dual(z, tu + tv);\n");
    out.push_str("}\n");
    out.push_str("fn dual_clamp(u: Dual, lo: Dual, hi: Dual) -> Dual {\n");
    out.push_str("  if (u.p < lo.p) { return lo; }\n");
    out.push_str("  if (u.p > hi.p) { return hi; }\n");
    out.push_str("  return u;\n");
    out.push_str("}\n");
    out.push_str("fn dual_mix(a: Dual, b: Dual, t: Dual) -> Dual {\n");
    out.push_str("  return Dual(a.p + (b.p - a.p) * t.p, a.d + (b.d - a.d) * t.p + (b.p - a.p) * t.d);\n");
    out.push_str("}\n\n");

    for f in diff_fns {
        emit_wgsl_forward_fn(&mut out, f);
        if is_f32_type(&f.sig.ret) {
            emit_wgsl_reverse_fn(&mut out, &prog.files, f);
        }
    }
    out
}

/// Emits CPU Rust Dual structs and forward (`d_<fn>`) + reverse (`grad_<fn>`) functions
/// with 1:1 semantics to WGSL `@diff` codegen.
pub fn emit_rust_autodiff(prog: &Program) -> String {
    let diff_fns = collect_diff_fns(prog);
    if diff_fns.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    out.push_str("// --- Schrimp Wave 2 CPU Automatic Differentiation (@diff) ---\n");
    out.push_str("#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)] pub struct Dual { pub p: f32, pub d: f32 }\n");
    out.push_str("impl SmpInspect for Dual { fn smp_inspect(&self) -> String { format!(\"Dual({}, {})\", self.p.smp_inspect(), self.d.smp_inspect()) } }\n");
    out.push_str("fn dual(p: f32, d: f32) -> Dual { Dual { p, d } }\n");
    out.push_str("fn dual_const(p: f32) -> Dual { Dual { p, d: 0.0 } }\n");
    out.push_str("fn dual_add(a: Dual, b: Dual) -> Dual { Dual { p: a.p + b.p, d: a.d + b.d } }\n");
    out.push_str("fn dual_sub(a: Dual, b: Dual) -> Dual { Dual { p: a.p - b.p, d: a.d - b.d } }\n");
    out.push_str("fn dual_neg(a: Dual) -> Dual { Dual { p: -a.p, d: -a.d } }\n");
    out.push_str("fn dual_mul(a: Dual, b: Dual) -> Dual { Dual { p: a.p * b.p, d: a.d * b.p + a.p * b.d } }\n");
    out.push_str("fn dual_div(a: Dual, b: Dual) -> Dual { let z = a.p / b.p; Dual { p: z, d: (a.d - z * b.d) / b.p } }\n");
    out.push_str("fn dual_sin(a: Dual) -> Dual { Dual { p: sin_f32(a.p), d: cos_f32(a.p) * a.d } }\n");
    out.push_str("fn dual_cos(a: Dual) -> Dual { Dual { p: cos_f32(a.p), d: -sin_f32(a.p) * a.d } }\n");
    out.push_str("fn dual_exp(a: Dual) -> Dual { let z = exp_f32(a.p); Dual { p: z, d: z * a.d } }\n");
    out.push_str("fn dual_log(a: Dual) -> Dual { Dual { p: log_f32(a.p), d: a.d / a.p } }\n");
    out.push_str("fn dual_sqrt(a: Dual) -> Dual { let z = sqrt_f32(a.p.max(0.0)); Dual { p: z, d: if z > 1e-12 { a.d / (2.0 * z) } else { 0.0 } } }\n");
    out.push_str("fn dual_pow(u: Dual, v: Dual) -> Dual {\n");
    out.push_str("    let z = pow_f32(u.p.max(0.0), v.p);\n");
    out.push_str("    let tu = if u.d != 0.0 { if v.p == 1.0 { u.d } else { v.p * pow_f32(u.p.max(1e-30), v.p - 1.0) * u.d } } else { 0.0 };\n");
    out.push_str("    let tv = if v.d != 0.0 && u.p > 0.0 { z * log_f32(u.p) * v.d } else { 0.0 };\n");
    out.push_str("    Dual { p: z, d: tu + tv }\n");
    out.push_str("}\n");
    out.push_str("fn dual_clamp(u: Dual, lo: Dual, hi: Dual) -> Dual { if u.p < lo.p { lo } else if u.p > hi.p { hi } else { u } }\n");
    out.push_str("fn dual_mix(a: Dual, b: Dual, t: Dual) -> Dual { Dual { p: a.p + (b.p - a.p) * t.p, d: a.d + (b.d - a.d) * t.p + (b.p - a.p) * t.d } }\n\n");

    for f in diff_fns {
        emit_rust_forward_fn(&mut out, f);
        if is_f32_type(&f.sig.ret) {
            emit_rust_reverse_fn(&mut out, &prog.files, f);
        }
    }
    out
}

/// Validates `@diff` functions and emits `AD001`–`AD005` diagnostics.
pub fn check_autodiff(prog: &Program, diags: &mut Vec<Diagnostic>) {
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if !has_attr(&f.sig.attrs, "diff") {
                continue;
            }
            if !is_f32_type(&f.sig.ret) {
                diags.push(Diagnostic::error(
                    "AD003",
                    format!(
                        "`@diff` function `{}` must return scalar `f32` for forward/reverse AD (found `{}`)",
                        f.sig.name,
                        f.sig.ret.format()
                    ),
                    f.sig.span,
                    "return `f32` from `@diff` functions",
                ));
            }
            check_diff_block(&f.body, &f.sig.name, diags);
        }
    }
}

fn check_diff_block(blk: &Block, fn_name: &str, diags: &mut Vec<Diagnostic>) {
    for st in &blk.stmts {
        match st {
            Stmt::While { span, .. } => {
                diags.push(Diagnostic::error(
                    "AD002",
                    format!("dynamic `while` loop is forbidden inside `@diff` function `{}` (unbounded tape)", fn_name),
                    *span,
                    "use bounded `for i in 0..N` loops with constant trip counts inside `@diff`",
                ));
            }
            Stmt::ForRange { start, end, inclusive, body, span, .. } => {
                if !matches!(start.kind, ExprKind::Int(_)) || !matches!(end.kind, ExprKind::Int(_)) {
                    diags.push(Diagnostic::error(
                        "AD002",
                        format!("loop bounds inside `@diff` function `{}` must be compile-time integer constants", fn_name),
                        *span,
                        "use constant bounds e.g. `for i in 0..4` for static reverse-AD tape sizing",
                    ));
                } else if let (ExprKind::Int(s), ExprKind::Int(e)) = (&start.kind, &end.kind) {
                    if e - s + i128::from(*inclusive) > MAX_DIFF_LOOP {
                        diags.push(Diagnostic::error(
                            "AD002",
                            format!("a loop inside `@diff` function `{}` runs more than {} times", fn_name, MAX_DIFF_LOOP),
                            *span,
                            "`grad_<fn>` writes out every iteration; use a shorter loop",
                        ));
                    }
                }
                check_diff_block(body, fn_name, diags);
            }
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } | Stmt::Ret { value: None, .. } | Stmt::Const(_) => {}
            Stmt::Let { value, .. } => check_diff_expr(value, fn_name, diags),
            Stmt::Assign { target, op, value, span } => {
                if !matches!(op.bin(), None | Some(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)) {
                    not_differentiable(*span, &format!("`{}`", op.as_str()), fn_name, diags);
                }
                if !matches!(target.kind, ExprKind::Ident(_)) {
                    not_differentiable(target.span, "an assignment to a field or an element", fn_name, diags);
                }
                check_diff_expr(value, fn_name, diags);
            }
            Stmt::Ret { value: Some(v), .. } => check_diff_expr(v, fn_name, diags),
            Stmt::If { span, .. } => not_differentiable(*span, "`if`", fn_name, diags),
            Stmt::Break(span) | Stmt::Cont(span) => not_differentiable(*span, "a jump out of a loop", fn_name, diags),
            Stmt::Expr(e) => not_differentiable(e.span, "a statement without a result", fn_name, diags),
        }
    }
    if let Some(t) = &blk.tail {
        check_diff_expr(t, fn_name, diags);
    }
}

/// `grad_<fn>` writes out every iteration of a loop, up to this many.
const MAX_DIFF_LOOP: i128 = 64;

/// The functions with a derivative, and their number of arguments.
const DIFF_CALLS: &[(&str, usize)] = &[
    ("sin_f32", 1), ("cos_f32", 1), ("exp_f32", 1), ("log_f32", 1), ("sqrt_f32", 1), ("pow_f32", 2), ("clamp_f32", 3), ("mix_f32", 3),
];

/// Without this error the derivative would silently count the expression as the constant 0.
fn not_differentiable(span: Span, what: &str, fn_name: &str, diags: &mut Vec<Diagnostic>) {
    let calls: Vec<&str> = DIFF_CALLS.iter().map(|(n, _)| *n).collect();
    diags.push(Diagnostic::error(
        "AD005",
        format!("{} has no derivative inside `@diff` function `{}`", what, fn_name),
        span,
        format!("use + - * / on `f32`, constant `for` loops and {}", calls.join(", ")),
    ));
}

fn check_diff_expr(expr: &Expr, fn_name: &str, diags: &mut Vec<Diagnostic>) {
    match &expr.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(name) = &callee.kind {
                if matches!(name.as_str(), "floor_f32" | "ceil_f32" | "round_f32" | "fract_f32") {
                    diags.push(Diagnostic::error(
                        "AD001",
                        format!("non-differentiable step function `{}` called inside `@diff` function `{}`", name, fn_name),
                        expr.span,
                        "replace with smooth approximation or exclude with `@no_diff`",
                    ));
                } else if !DIFF_CALLS.contains(&(name.as_str(), args.len())) {
                    not_differentiable(expr.span, &format!("this call of `{}`", name), fn_name, diags);
                }
            } else {
                not_differentiable(expr.span, "this call", fn_name, diags);
            }
            for a in args {
                check_diff_expr(&a.expr, fn_name, diags);
            }
        }
        ExprKind::Binary(BinOp::Div, l, r) => {
            if matches!(r.kind, ExprKind::Float(v) if v == 0.0) || matches!(r.kind, ExprKind::Int(0)) {
                diags.push(Diagnostic::error(
                    "AD004",
                    format!("constant division by zero singularity inside `@diff` function `{}`", fn_name),
                    expr.span,
                    "guard denominator away from zero",
                ));
            }
            check_diff_expr(l, fn_name, diags);
            check_diff_expr(r, fn_name, diags);
        }
        ExprKind::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul, l, r) => {
            check_diff_expr(l, fn_name, diags);
            check_diff_expr(r, fn_name, diags);
        }
        ExprKind::Unary(UnOp::Neg, inner) => check_diff_expr(inner, fn_name, diags),
        ExprKind::Float(_) | ExprKind::Int(_) | ExprKind::Ident(_) => {}
        ExprKind::Binary(op, ..) => not_differentiable(expr.span, &format!("`{}`", op.as_str()), fn_name, diags),
        ExprKind::Cast(..) => not_differentiable(expr.span, "a cast", fn_name, diags),
        ExprKind::MethodCall { method, .. } => {
            not_differentiable(expr.span, &format!("the method `{}`", method), fn_name, diags);
        }
        _ => not_differentiable(expr.span, "this expression", fn_name, diags),
    }
}

pub fn collect_diff_fns(prog: &Program) -> Vec<&FnDecl> {
    let mut out = Vec::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if has_attr(&f.sig.attrs, "diff") {
                out.push(f);
            }
        }
    }
    out
}

fn has_attr(attrs: &[Attr], name: &str) -> bool {
    attrs.iter().any(|a| a.name == name)
}

fn is_f32_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, _) if n == "f32")
}

// --- Forward-Mode Dual Lowering (WGSL + Rust) ---

fn emit_wgsl_forward_fn(out: &mut String, f: &FnDecl) {
    let mut diff_vars = HashSet::new();
    let mut params = Vec::new();
    for p in &f.sig.params {
        if is_f32_type(&p.ty) {
            diff_vars.insert(p.name.clone());
            params.push(format!("{}: Dual", p.name));
        } else {
            params.push(format!("{}: {}", p.name, wgsl_scalar_ty(&p.ty)));
        }
    }
    out.push_str(&format!("fn d_{}({}) -> Dual {{\n", f.sig.name, params.join(", ")));
    emit_fwd_block(out, &f.body, 1, &mut diff_vars, true);
    out.push_str("}\n\n");
}

fn emit_rust_forward_fn(out: &mut String, f: &FnDecl) {
    let mut diff_vars = HashSet::new();
    let mut params = Vec::new();
    for p in &f.sig.params {
        if is_f32_type(&p.ty) {
            diff_vars.insert(p.name.clone());
            params.push(format!("{}: Dual", p.name));
        } else {
            params.push(format!("{}: {}", p.name, rust_scalar_ty(&p.ty)));
        }
    }
    let vis = if f.sig.is_pub { "pub " } else { "" };
    out.push_str(&format!("{}fn d_{}({}) -> Dual {{\n", vis, f.sig.name, params.join(", ")));
    emit_fwd_block(out, &f.body, 1, &mut diff_vars, false);
    out.push_str("}\n\n");
}

fn emit_fwd_block(out: &mut String, blk: &Block, indent: usize, diff_vars: &mut HashSet<String>, is_wgsl: bool) {
    let pad = "  ".repeat(indent);
    for st in &blk.stmts {
        match st {
            Stmt::Let { is_mut, name, value, .. } => {
                diff_vars.insert(name.clone());
                let kw = if is_wgsl {
                    if *is_mut { "var" } else { "let" }
                } else if *is_mut {
                    "let mut"
                } else {
                    "let"
                };
                out.push_str(&format!("{}{} {} = {};\n", pad, kw, name, fwd_expr(value, diff_vars, is_wgsl)));
            }
            Stmt::Assign { target, op, value, .. } => {
                if let ExprKind::Ident(lhs) = &target.kind {
                    let rhs = fwd_expr(value, diff_vars, is_wgsl);
                    let expr = match op {
                        AssignOp::Set => rhs,
                        AssignOp::Add => format!("dual_add({}, {})", lhs, rhs),
                        AssignOp::Sub => format!("dual_sub({}, {})", lhs, rhs),
                        AssignOp::Mul => format!("dual_mul({}, {})", lhs, rhs),
                        AssignOp::Div => format!("dual_div({}, {})", lhs, rhs),
                        _ => unreachable!("AD005 stops a build with `{}` in a `@diff` function", op.as_str()),
                    };
                    out.push_str(&format!("{}{} = {};\n", pad, lhs, expr));
                }
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                let c = primal_cond_expr(cond, diff_vars);
                if is_wgsl {
                    out.push_str(&format!("{}if ({}) {{\n", pad, c));
                } else {
                    out.push_str(&format!("{}if {} {{\n", pad, c));
                }
                emit_fwd_block(out, then_blk, indent + 1, diff_vars, is_wgsl);
                if let Some(eb) = else_blk {
                    out.push_str(&format!("{}}} else {{\n", pad));
                    emit_fwd_block(out, eb, indent + 1, diff_vars, is_wgsl);
                }
                out.push_str(&format!("{}}}\n", pad));
            }
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                let s = match &start.kind { ExprKind::Int(n) => *n, _ => 0 };
                let e = match &end.kind { ExprKind::Int(n) => *n, _ => 0 };
                if is_wgsl {
                    let cmp = if *inclusive { "<=" } else { "<" };
                    out.push_str(&format!("{}for (var {}: i32 = {}i; {} {} {}i; {} = {} + 1i) {{\n", pad, var, s, var, cmp, e, var, var));
                } else {
                    let dots = if *inclusive { "..=" } else { ".." };
                    out.push_str(&format!("{}for {} in {}{}{} {{\n", pad, var, s, dots, e));
                }
                emit_fwd_block(out, body, indent + 1, diff_vars, is_wgsl);
                out.push_str(&format!("{}}}\n", pad));
            }
            Stmt::Ret { value: Some(v), .. } => {
                out.push_str(&format!("{}return {};\n", pad, fwd_expr(v, diff_vars, is_wgsl)));
            }
            _ => {}
        }
    }
    if let Some(tail) = &blk.tail {
        out.push_str(&format!("{}return {};\n", pad, fwd_expr(tail, diff_vars, is_wgsl)));
    }
}

fn fwd_expr(expr: &Expr, diff_vars: &HashSet<String>, is_wgsl: bool) -> String {
    match &expr.kind {
        ExprKind::Float(v) => format!("dual_const({})", fmt_f32(*v)),
        ExprKind::Int(n) => format!("dual_const({}.0)", n),
        ExprKind::Ident(s) => {
            if diff_vars.contains(s) {
                s.clone()
            } else if is_wgsl {
                format!("dual_const(f32({}))", s)
            } else {
                format!("dual_const(({}) as f32)", s)
            }
        }
        ExprKind::Unary(UnOp::Neg, inner) => format!("dual_neg({})", fwd_expr(inner, diff_vars, is_wgsl)),
        ExprKind::Binary(op, l, r) => {
            let ls = fwd_expr(l, diff_vars, is_wgsl);
            let rs = fwd_expr(r, diff_vars, is_wgsl);
            match op {
                BinOp::Add => format!("dual_add({}, {})", ls, rs),
                BinOp::Sub => format!("dual_sub({}, {})", ls, rs),
                BinOp::Mul => format!("dual_mul({}, {})", ls, rs),
                BinOp::Div => format!("dual_div({}, {})", ls, rs),
                _ => format!("dual_const(0.0)"),
            }
        }
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(name) = &callee.kind {
                let fa: Vec<String> = args.iter().map(|a| fwd_expr(&a.expr, diff_vars, is_wgsl)).collect();
                match (name.as_str(), fa.len()) {
                    ("sin_f32", 1) => format!("dual_sin({})", fa[0]),
                    ("cos_f32", 1) => format!("dual_cos({})", fa[0]),
                    ("exp_f32", 1) => format!("dual_exp({})", fa[0]),
                    ("log_f32", 1) => format!("dual_log({})", fa[0]),
                    ("sqrt_f32", 1) => format!("dual_sqrt({})", fa[0]),
                    ("pow_f32", 2) => format!("dual_pow({}, {})", fa[0], fa[1]),
                    ("clamp_f32", 3) => format!("dual_clamp({}, {}, {})", fa[0], fa[1], fa[2]),
                    ("mix_f32", 3) => format!("dual_mix({}, {}, {})", fa[0], fa[1], fa[2]),
                    _ => format!("d_{}({})", name, fa.join(", ")),
                }
            } else {
                "dual_const(0.0)".to_string()
            }
        }
        _ => "dual_const(0.0)".to_string(),
    }
}

fn primal_cond_expr(expr: &Expr, diff_vars: &HashSet<String>) -> String {
    match &expr.kind {
        ExprKind::Float(v) => fmt_f32(*v),
        ExprKind::Int(n) => format!("{}.0", n),
        ExprKind::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        ExprKind::Ident(s) => {
            if diff_vars.contains(s) {
                format!("{}.p", s)
            } else {
                s.clone()
            }
        }
        ExprKind::Binary(op, l, r) => format!("({} {} {})", primal_cond_expr(l, diff_vars), op.as_str(), primal_cond_expr(r, diff_vars)),
        ExprKind::Unary(UnOp::Not, inner) => format!("!({})", primal_cond_expr(inner, diff_vars)),
        ExprKind::Unary(UnOp::Neg, inner) => format!("-({})", primal_cond_expr(inner, diff_vars)),
        _ => "true".to_string(),
    }
}

// --- Reverse-Mode Adjoint Pullback (`grad_<fn>`) via ANF Tape (WGSL + Rust) ---

#[derive(Clone)]
enum AnfOp {
    Const(f32),
    Var(String),
    Neg(String),
    Add(String, String),
    Sub(String, String),
    Mul(String, String),
    Div(String, String),
    Sin(String),
    Cos(String),
    Exp(String),
    Log(String),
    Sqrt(String),
    Pow(String, String),
    Clamp(String, String, String),
    Mix(String, String, String),
}

struct AnfBuilder {
    counter: usize,
    steps: Vec<(String, AnfOp)>,
    var_map: HashMap<String, String>,
    return_var: Option<String>,
}

impl AnfBuilder {
    fn new(params: &[Param]) -> Self {
        let mut var_map = HashMap::new();
        for p in params {
            var_map.insert(p.name.clone(), p.name.clone());
        }
        Self {
            counter: 0,
            steps: Vec::new(),
            var_map,
            return_var: None,
        }
    }

    fn fresh(&mut self) -> String {
        let name = format!("smp_t{}", self.counter);
        self.counter += 1;
        name
    }

    fn lower_block(&mut self, blk: &Block) {
        for st in &blk.stmts {
            match st {
                Stmt::Let { name, value, .. } => {
                    let v = self.lower_expr(value);
                    self.var_map.insert(name.clone(), v);
                }
                Stmt::Assign { target, op, value, .. } => {
                    if let ExprKind::Ident(lhs) = &target.kind {
                        let rhs = self.lower_expr(value);
                        let prev = self.var_map.get(lhs).cloned().unwrap_or_else(|| lhs.clone());
                        let next = match op {
                            AssignOp::Set => rhs,
                            AssignOp::Add => self.push_op(AnfOp::Add(prev, rhs)),
                            AssignOp::Sub => self.push_op(AnfOp::Sub(prev, rhs)),
                            AssignOp::Mul => self.push_op(AnfOp::Mul(prev, rhs)),
                            AssignOp::Div => self.push_op(AnfOp::Div(prev, rhs)),
                            _ => unreachable!("AD005 stops a build with `{}` in a `@diff` function", op.as_str()),
                        };
                        self.var_map.insert(lhs.clone(), next);
                    }
                }
                Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                    // Static unroll for small constant loops in reverse-mode AD!
                    if let (ExprKind::Int(s), ExprKind::Int(e)) = (&start.kind, &end.kind) {
                        let hi = if *inclusive { *e + 1 } else { *e };
                        if hi >= *s && (hi - *s) <= 64 {
                            for i in *s..hi {
                                let iv = self.push_op(AnfOp::Const(i as f32));
                                self.var_map.insert(var.clone(), iv);
                                self.lower_block(body);
                            }
                        }
                    }
                }
                Stmt::Ret { value: Some(v), .. } => {
                    let rv = self.lower_expr(v);
                    self.return_var = Some(rv);
                }
                _ => {}
            }
        }
        if let Some(tail) = &blk.tail {
            let rv = self.lower_expr(tail);
            self.return_var = Some(rv);
        }
    }

    fn push_op(&mut self, op: AnfOp) -> String {
        let t = self.fresh();
        self.steps.push((t.clone(), op));
        t
    }

    fn lower_expr(&mut self, expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Float(v) => self.push_op(AnfOp::Const(*v as f32)),
            ExprKind::Int(n) => self.push_op(AnfOp::Const(*n as f32)),
            ExprKind::Ident(s) => {
                if let Some(mapped) = self.var_map.get(s) {
                    mapped.clone()
                } else {
                    self.push_op(AnfOp::Var(s.clone()))
                }
            }
            ExprKind::Unary(UnOp::Neg, inner) => {
                let u = self.lower_expr(inner);
                self.push_op(AnfOp::Neg(u))
            }
            ExprKind::Binary(op, l, r) => {
                let u = self.lower_expr(l);
                let v = self.lower_expr(r);
                match op {
                    BinOp::Add => self.push_op(AnfOp::Add(u, v)),
                    BinOp::Sub => self.push_op(AnfOp::Sub(u, v)),
                    BinOp::Mul => self.push_op(AnfOp::Mul(u, v)),
                    BinOp::Div => self.push_op(AnfOp::Div(u, v)),
                    _ => self.push_op(AnfOp::Const(0.0)),
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(name) = &callee.kind {
                    let vs: Vec<String> = args.iter().map(|a| self.lower_expr(&a.expr)).collect();
                    match (name.as_str(), vs.len()) {
                        ("sin_f32", 1) => self.push_op(AnfOp::Sin(vs[0].clone())),
                        ("cos_f32", 1) => self.push_op(AnfOp::Cos(vs[0].clone())),
                        ("exp_f32", 1) => self.push_op(AnfOp::Exp(vs[0].clone())),
                        ("log_f32", 1) => self.push_op(AnfOp::Log(vs[0].clone())),
                        ("sqrt_f32", 1) => self.push_op(AnfOp::Sqrt(vs[0].clone())),
                        ("pow_f32", 2) => self.push_op(AnfOp::Pow(vs[0].clone(), vs[1].clone())),
                        ("clamp_f32", 3) => self.push_op(AnfOp::Clamp(vs[0].clone(), vs[1].clone(), vs[2].clone())),
                        ("mix_f32", 3) => self.push_op(AnfOp::Mix(vs[0].clone(), vs[1].clone(), vs[2].clone())),
                        _ => self.push_op(AnfOp::Const(0.0)),
                    }
                } else {
                    self.push_op(AnfOp::Const(0.0))
                }
            }
            _ => self.push_op(AnfOp::Const(0.0)),
        }
    }
}

fn emit_wgsl_reverse_fn(out: &mut String, files: &Sources, f: &FnDecl) {
    let mut anf = AnfBuilder::new(&f.sig.params);
    anf.lower_block(&f.body);
    let diff_params: Vec<&Param> = f.sig.params.iter().filter(|p| is_f32_type(&p.ty)).collect();
    let struct_name = format!("Grad_{}", f.sig.name);

    out.push_str(&format!("struct {} {{\n", struct_name));
    out.push_str("  primal: f32,\n");
    for p in &diff_params {
        out.push_str(&format!("  d_{}: f32,\n", files.plain(&p.name)));
    }
    out.push_str("};\n");

    let mut sig_params: Vec<String> = f
        .sig
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, wgsl_scalar_ty(&p.ty)))
        .collect();
    sig_params.push("d_out: f32".to_string());
    out.push_str(&format!(
        "fn grad_{}({}) -> {} {{\n",
        f.sig.name,
        sig_params.join(", "),
        struct_name
    ));

    // Forward primal pass
    for (t, op) in &anf.steps {
        out.push_str(&format!("  let {}: f32 = {};\n", t, anf_primal_expr(op, true)));
    }
    // Adjoint accumulators (always +=, never overwrite!)
    for p in &diff_params {
        out.push_str(&format!("  var adj_{}: f32 = 0.0;\n", p.name));
    }
    for (t, _) in &anf.steps {
        out.push_str(&format!("  var adj_{}: f32 = 0.0;\n", t));
    }
    let ret_v = anf.return_var.clone().unwrap_or_else(|| "0.0".to_string());
    if anf.return_var.is_some() {
        out.push_str(&format!("  adj_{} += d_out;\n", ret_v));
    }

    // Reverse sweep
    for (t, op) in anf.steps.iter().rev() {
        emit_anf_adjoint(out, t, op, true);
    }

    let mut ret_fields = vec![ret_v];
    for p in &diff_params {
        ret_fields.push(format!("adj_{}", p.name));
    }
    out.push_str(&format!("  return {}({});\n}}\n\n", struct_name, ret_fields.join(", ")));
}

fn emit_rust_reverse_fn(out: &mut String, files: &Sources, f: &FnDecl) {
    let mut anf = AnfBuilder::new(&f.sig.params);
    anf.lower_block(&f.body);
    let diff_params: Vec<&Param> = f.sig.params.iter().filter(|p| is_f32_type(&p.ty)).collect();
    let struct_name = format!("Grad_{}", f.sig.name);
    let vis = if f.sig.is_pub { "pub " } else { "" };

    let fields: Vec<String> = std::iter::once("primal".to_string()).chain(diff_params.iter().map(|p| format!("d_{}", files.plain(&p.name)))).collect();
    let fields: Vec<&str> = fields.iter().map(|f| f.as_str()).collect();
    out.push_str(&with_debug(files, "#[repr(C)] #[derive(Clone, Copy, Debug, PartialEq)]", &struct_name, &[], &fields));
    out.push('\n');
    out.push_str(&format!("{}struct {} {{ pub primal: f32, ", vis, struct_name));
    for p in &diff_params {
        out.push_str(&format!("pub d_{}: f32, ", files.plain(&p.name)));
    }
    out.push_str("}\n");

    let mut sig_params: Vec<String> = f
        .sig
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, rust_scalar_ty(&p.ty)))
        .collect();
    sig_params.push("d_out: f32".to_string());
    out.push_str(&format!(
        "{}fn grad_{}({}) -> {} {{\n",
        vis,
        f.sig.name,
        sig_params.join(", "),
        struct_name
    ));

    for (t, op) in &anf.steps {
        out.push_str(&format!("    let {}: f32 = {};\n", t, anf_primal_expr(op, false)));
    }
    for p in &diff_params {
        out.push_str(&format!("    let mut adj_{}: f32 = 0.0;\n", p.name));
    }
    for (t, _) in &anf.steps {
        out.push_str(&format!("    let mut adj_{}: f32 = 0.0;\n", t));
    }
    let ret_v = anf.return_var.clone().unwrap_or_else(|| "0.0".to_string());
    if anf.return_var.is_some() {
        out.push_str(&format!("    adj_{} += d_out;\n", ret_v));
    }

    for (t, op) in anf.steps.iter().rev() {
        emit_anf_adjoint(out, t, op, false);
    }

    out.push_str(&format!("    {} {{ primal: {}, ", struct_name, ret_v));
    for p in &diff_params {
        out.push_str(&format!("d_{}: adj_{}, ", files.plain(&p.name), p.name));
    }
    out.push_str("}\n}\n\n");
}

fn anf_primal_expr(op: &AnfOp, is_wgsl: bool) -> String {
    match op {
        AnfOp::Const(v) => fmt_f32(*v as f64),
        AnfOp::Var(s) => s.clone(),
        AnfOp::Neg(u) => format!("-({})", u),
        AnfOp::Add(u, v) => format!("({} + {})", u, v),
        AnfOp::Sub(u, v) => format!("({} - {})", u, v),
        AnfOp::Mul(u, v) => format!("({} * {})", u, v),
        AnfOp::Div(u, v) => format!("({} / {})", u, v),
        AnfOp::Sin(u) => if is_wgsl { format!("sin({})", u) } else { format!("sin_f32({})", u) },
        AnfOp::Cos(u) => if is_wgsl { format!("cos({})", u) } else { format!("cos_f32({})", u) },
        AnfOp::Exp(u) => if is_wgsl { format!("exp({})", u) } else { format!("exp_f32({})", u) },
        AnfOp::Log(u) => if is_wgsl { format!("log({})", u) } else { format!("log_f32({})", u) },
        AnfOp::Sqrt(u) => if is_wgsl { format!("sqrt(max({}, 0.0))", u) } else { format!("sqrt_f32({}.max(0.0))", u) },
        AnfOp::Pow(u, v) => if is_wgsl { format!("pow(max({}, 0.0), {})", u, v) } else { format!("pow_f32({}.max(0.0), {})", u, v) },
        AnfOp::Clamp(u, lo, hi) => if is_wgsl { format!("clamp({}, {}, {})", u, lo, hi) } else { format!("clamp_f32({}, {}, {})", u, lo, hi) },
        AnfOp::Mix(a, b, t) => if is_wgsl { format!("mix({}, {}, {})", a, b, t) } else { format!("mix_f32({}, {}, {})", a, b, t) },
    }
}

fn emit_anf_adjoint(out: &mut String, z: &str, op: &AnfOp, is_wgsl: bool) {
    let p = if is_wgsl { "  " } else { "    " };
    match op {
        AnfOp::Const(_) | AnfOp::Var(_) => {}
        AnfOp::Neg(u) => out.push_str(&format!("{}adj_{} += -adj_{};\n", p, u, z)),
        AnfOp::Add(u, v) => {
            out.push_str(&format!("{}adj_{} += adj_{};\n", p, u, z));
            out.push_str(&format!("{}adj_{} += adj_{};\n", p, v, z));
        }
        AnfOp::Sub(u, v) => {
            out.push_str(&format!("{}adj_{} += adj_{};\n", p, u, z));
            out.push_str(&format!("{}adj_{} += -adj_{};\n", p, v, z));
        }
        AnfOp::Mul(u, v) => {
            out.push_str(&format!("{}adj_{} += adj_{} * {};\n", p, u, z, v));
            out.push_str(&format!("{}adj_{} += adj_{} * {};\n", p, v, z, u));
        }
        AnfOp::Div(u, v) => {
            out.push_str(&format!("{}adj_{} += adj_{} / {};\n", p, u, z, v));
            out.push_str(&format!("{}adj_{} += -(adj_{} * {}) / {};\n", p, v, z, z, v));
        }
        AnfOp::Sin(u) => {
            let c = if is_wgsl { format!("cos({})", u) } else { format!("cos_f32({})", u) };
            out.push_str(&format!("{}adj_{} += adj_{} * {};\n", p, u, z, c));
        }
        AnfOp::Cos(u) => {
            let s = if is_wgsl { format!("sin({})", u) } else { format!("sin_f32({})", u) };
            out.push_str(&format!("{}adj_{} += -adj_{} * {};\n", p, u, z, s));
        }
        AnfOp::Exp(u) => out.push_str(&format!("{}adj_{} += adj_{} * {};\n", p, u, z, z)),
        AnfOp::Log(u) => out.push_str(&format!("{}adj_{} += adj_{} / {};\n", p, u, z, u)),
        AnfOp::Sqrt(u) => {
            if is_wgsl {
                out.push_str(&format!("{}adj_{} += select(0.0, adj_{} / (2.0 * {}), {} > 1e-12);\n", p, u, z, z, z));
            } else {
                out.push_str(&format!("{}if {} > 1e-12 {{ adj_{} += adj_{} / (2.0 * {}); }}\n", p, z, u, z, z));
            }
        }
        AnfOp::Pow(u, v) => {
            if is_wgsl {
                out.push_str(&format!(
                    "{}adj_{} += adj_{} * select({} * pow(max({}, 1e-30), {} - 1.0), 1.0, {} == 1.0);\n",
                    p, u, z, v, u, v, v
                ));
                out.push_str(&format!(
                    "{}adj_{} += select(0.0, adj_{} * {} * log(max({}, 1e-30)), {} > 0.0);\n",
                    p, v, z, z, u, u
                ));
            } else {
                out.push_str(&format!(
                    "{}adj_{} += adj_{} * (if {} == 1.0 {{ 1.0 }} else {{ {} * pow_f32({}.max(1e-30), {} - 1.0) }});\n",
                    p, u, z, v, v, u, v
                ));
                out.push_str(&format!(
                    "{}if {} > 0.0 {{ adj_{} += adj_{} * {} * log_f32({}); }}\n",
                    p, u, v, z, z, u
                ));
            }
        }
        AnfOp::Clamp(u, lo, hi) => {
            if is_wgsl {
                out.push_str(&format!("{}if ({} < {}) {{ adj_{} += adj_{}; }} else if ({} > {}) {{ adj_{} += adj_{}; }} else {{ adj_{} += adj_{}; }}\n", p, u, lo, lo, z, u, hi, hi, z, u, z));
            } else {
                out.push_str(&format!("{}if {} < {} {{ adj_{} += adj_{}; }} else if {} > {} {{ adj_{} += adj_{}; }} else {{ adj_{} += adj_{}; }}\n", p, u, lo, lo, z, u, hi, hi, z, u, z));
            }
        }
        AnfOp::Mix(a, b, t) => {
            out.push_str(&format!("{}adj_{} += adj_{} * (1.0 - {});\n", p, a, z, t));
            out.push_str(&format!("{}adj_{} += adj_{} * {};\n", p, b, z, t));
            out.push_str(&format!("{}adj_{} += adj_{} * ({} - {});\n", p, t, z, b, a));
        }
    }
}

fn fmt_f32(v: f64) -> String {
    let s = format!("{}", v);
    if !s.contains('.') && !s.contains('e') {
        format!("{}.0", s)
    } else {
        s
    }
}

fn wgsl_scalar_ty(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::Named(n, _) => match n.as_str() {
            "u32" | "u64" | "usize" | "u8" => "u32",
            "i32" | "i64" => "i32",
            "bool" => "bool",
            _ => "f32",
        },
        _ => "f32",
    }
}

fn rust_scalar_ty(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::Named(n, _) => match n.as_str() {
            "u32" => "u32",
            "u64" => "u64",
            "usize" => "usize",
            "i32" => "i32",
            "i64" => "i64",
            "bool" => "bool",
            _ => "f32",
        },
        _ => "f32",
    }
}
