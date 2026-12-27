//! What a program does outside of its own numbers goes through a `cap` parameter, and nothing makes a capability:
//! `main` gets them from the system, a `test` from `dst_fs()` and the like, a library from its host. So the
//! parameters of a function tell what it can do, and `Schrimp.toml` what a package can. The type checker finds
//! the names of capabilities among the values (`let f = Fs;`).

use std::collections::HashSet;

use crate::ast::*;
use crate::ast_walk::{Visit, callee_name, walk_block, walk_expr};
use crate::builtins::CAPABILITIES;
use crate::span::{Applicability, Diagnostic};

pub const NOT_GIVEN: &str = "CAP004";
pub const BAD_MAIN: &str = "CAP005";

pub fn check_capabilities(prog: &Program, diags: &mut Vec<Diagnostic>) {
    // A program may have a `struct Clock` of its own.
    let own_types: HashSet<&str> = prog
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Struct(s) => Some(s.name.as_str()),
            Item::Enum(e) => Some(e.name.as_str()),
            _ => None,
        })
        .collect();
    let own_fns: HashSet<&str> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f.sig.name.as_str()) } else { None }).collect();
    let given = |t: &TypeExpr| matches!(t, TypeExpr::Named(n, _) if CAPABILITIES.contains(&n.as_str()) && !own_types.contains(n.as_str()));
    let mut outside = OutsideOfTests { own: own_fns, diags };
    for item in &prog.items {
        match item {
            Item::Fn(f) => {
                walk_block(&mut outside, &f.body);
                check_params(&f.sig, &given, outside.diags);
                if f.sig.name == "main" {
                    check_main(&f.sig, &given, outside.diags);
                }
            }
            Item::Declare(DeclareItem::Fn(sig)) => check_params(sig, &given, outside.diags),
            Item::Spec(s) => s.sigs.iter().for_each(|sig| check_params(sig, &given, outside.diags)),
            Item::Const(c) => walk_expr(&mut outside, &c.value),
            _ => {}
        }
    }
}

fn check_params(sig: &FnSig, given: &impl Fn(&TypeExpr) -> bool, diags: &mut Vec<Diagnostic>) {
    for p in &sig.params {
        let ty = p.ty.format();
        if p.mode == ParamMode::Cap && !given(&p.ty) {
            let label = format!("the capabilities are {}: leave out `cap`", CAPABILITIES.join(", "));
            diags.push(Diagnostic::error(NOT_GIVEN, format!("`{}` is not a capability", ty), p.span, label));
        } else if p.mode != ParamMode::Cap && given(&p.ty) {
            let own = format!("cap {}: {}", p.name, ty);
            let msg = format!("parameter `{}` of `{}` is a capability and does not say so", p.name, sig.name);
            diags.push(
                Diagnostic::error(NOT_GIVEN, msg, p.span, format!("write `{}`", own))
                    .with_suggestion(format!("write `{}`", own), Applicability::MachineApplicable, p.span, own),
            );
        }
    }
}

/// The system gives `main` capabilities, and takes nothing back but an exit code or an error.
fn check_main(sig: &FnSig, given: &impl Fn(&TypeExpr) -> bool, diags: &mut Vec<Diagnostic>) {
    for p in sig.params.iter().filter(|p| p.mode != ParamMode::Cap && !given(&p.ty)) {
        let msg = format!("nothing gives `main` a value for `{}`", p.name);
        diags.push(Diagnostic::error(BAD_MAIN, msg, p.span, "`main` takes only capabilities: with `cap io: Io` the arguments are in `io.args()`"));
    }
    let named = |t: &TypeExpr, n: &str| matches!(t, TypeExpr::Named(m, _) if m == n);
    let code = |t: &TypeExpr| *t == TypeExpr::Void || named(t, "i32");
    let fits = match &sig.ret {
        TypeExpr::Result(ok, e) => code(ok) && named(e, "str"),
        t => code(t),
    };
    if !fits || sig.is_gpu || !sig.type_params.is_empty() {
        let msg = format!("`main` cannot give a `{}`", sig.ret.format());
        let msg = if fits { "`main` is a plain function: no `gpu`, no type parameters".to_string() } else { msg };
        let hint = "write `fn main(..)`, with `i32` for an exit code, or `void!str` or `i32!str` for one that can fail";
        diags.push(Diagnostic::error(BAD_MAIN, msg, sig.span, hint));
    }
}

struct OutsideOfTests<'a> {
    own: HashSet<&'a str>,
    diags: &'a mut Vec<Diagnostic>,
}

impl Visit for OutsideOfTests<'_> {
    fn expr(&mut self, e: &Expr) -> bool {
        if let ExprKind::Call { callee, .. } = &e.kind {
            let name = callee_name(callee);
            if is_for_tests(name) && !self.own.contains(name) {
                let cap = match name {
                    "dst_clock" => "clock: Clock",
                    "dst_rng" => "rng: Rng",
                    "dst_cpu" => "cpu: CpuPool",
                    "dst_gpu" => "gpu: Gpu",
                    "dst_fs" | "dst_disk_room" => "fs: Fs",
                    "dst_env" | "dst_set_env" => "env: Env",
                    "dst_exec" | "dst_program" | "dst_ran" => "exec: Exec",
                    "dst_net" | "dst_reply" | "dst_no_reply" | "dst_requests" => "net: Net",
                    "dst_screen" | "dst_event" | "dst_key" | "dst_typed" | "dst_click" | "dst_resize" | "dst_quiet" | "dst_frame" | "dst_title" | "dst_cursor" => "screen: Screen",
                    _ => "io: Io",
                };
                let hint = format!("take it as a parameter, `cap {}`: only `main` and a test have one to give", cap);
                self.diags.push(Diagnostic::error(NOT_GIVEN, format!("`{}` is for `test` blocks", name), e.span, hint));
            }
        }
        true
    }
}

fn is_for_tests(name: &str) -> bool {
    name.starts_with("dst_") && !matches!(name, "dst_seed" | "dst_fault")
}
