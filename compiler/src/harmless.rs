//! Code that comes to an end, and that nobody outside the program can see running.
//!
//! When a trap is sure to come, the program may as well stop before such code as after it
//! (`HoistPlan::must`). It may trap itself, allocate, and write to what it is given: SPEC.md says that a
//! `mut` parameter may miss writes after a trap. It may not print, read a clock or call into other
//! languages, and a `while` loop may never end.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::ast::*;
use crate::ast_walk::{Visit, walk_block, walk_expr, walk_stmt};
use crate::builtins::{FUNCTIONS, METHODS};

#[derive(Debug, Default)]
pub struct Harmless {
    fns: HashSet<String>,
    /// Every function of the program: one of them may have the name of a runtime function.
    all: HashSet<String>,
    enums: HashSet<String>,
}

impl Harmless {
    pub fn new(prog: &Program) -> Harmless {
        let mut h = Harmless::default();
        let mut open: Vec<&FnDecl> = Vec::new();
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    h.all.insert(f.sig.name.clone());
                    if !f.sig.is_gpu && f.sig.params.iter().all(|p| p.mode != ParamMode::Cap) {
                        open.push(f);
                    }
                }
                Item::Enum(e) => drop(h.enums.insert(e.name.clone())),
                _ => {}
            }
        }
        // A function joins once all it calls have joined, so one that calls itself never does.
        loop {
            let (more, rest): (Vec<&FnDecl>, Vec<&FnDecl>) =
                open.into_iter().partition(|f| h.block(&f.body) && f.sig.contracts.iter().all(|c| h.expr(&c.expr)));
            if more.is_empty() {
                return h;
            }
            h.fns.extend(more.iter().map(|f| f.sig.name.clone()));
            open = rest;
        }
    }

    pub fn block(&self, b: &Block) -> bool {
        let mut v = Walk { of: self, ok: true };
        walk_block(&mut v, b);
        v.ok
    }

    /// The same for a statement, or for the last expression of a block.
    pub fn part(&self, part: Result<&Stmt, &Expr>) -> bool {
        match part {
            Ok(st) => {
                let mut v = Walk { of: self, ok: true };
                walk_stmt(&mut v, st);
                v.ok
            }
            Err(e) => self.expr(e),
        }
    }

    fn expr(&self, e: &Expr) -> bool {
        let mut v = Walk { of: self, ok: true };
        walk_expr(&mut v, e);
        v.ok
    }

    fn call(&self, callee: &Expr) -> bool {
        match &callee.kind {
            ExprKind::Ident(n) if self.all.contains(n) => self.fns.contains(n),
            ExprKind::Ident(n) => known().0.contains(n.as_str()),
            ExprKind::Path(p) => p.len() == 2 && (simd_type(&p[0]).is_some() || self.enums.contains(&p[0]) || matches!(p[0].as_str(), "f32" | "f64")),
            _ => false,
        }
    }
}

struct Walk<'a> {
    of: &'a Harmless,
    ok: bool,
}

impl Visit for Walk<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        self.ok &= !matches!(st, Stmt::While { .. });
        self.ok && !matches!(st, Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. })
    }

    fn expr(&mut self, e: &Expr) -> bool {
        self.ok &= match &e.kind {
            ExprKind::Call { callee, .. } => self.of.call(callee),
            ExprKind::MethodCall { method, .. } => known().1.contains(method.as_str()),
            // It goes on after a trap.
            ExprKind::Supervise { .. } => false,
            _ => true,
        };
        self.ok
    }
}

/// Types whose methods reach outside the program, wait for something, or run code that is handed to them.
const OUTSIDE: [&str; 14] = ["Fs", "Env", "Exec", "Net", "Screen", "Window", "Clock", "Rng", "Io", "Task[T]", "SmpScopeHandle[T]", "SmpCpuScope", "GpuGraphBuilder", "GpuGraph"];

/// The names of runtime functions and methods that only compute.
fn known() -> &'static (HashSet<&'static str>, HashSet<&'static str>) {
    static KNOWN: OnceLock<(HashSet<&str>, HashSet<&str>)> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let name = |row: &'static str| row.strip_prefix("fn ").and_then(|r| r.split(['(', '[']).next()).unwrap_or(row);
        let groups = FUNCTIONS.iter().filter(|g| matches!(g.title, "Values" | "Integer" | "Float" | "Vectors"));
        let mut fns: HashSet<&str> = groups.flat_map(|g| g.rows.iter().map(|r| name(r))).collect();
        fns.extend(["assert", "proof_assert"]);
        let of = |outside: bool| METHODS.iter().filter(move |m| OUTSIDE.contains(&m.on) == outside).flat_map(move |m| m.rows.iter().map(move |r| name(r)));
        // The type of a receiver is not known here, so a name that reaches outside on any type is out.
        let outside: HashSet<&str> = of(true).collect();
        (fns, of(false).filter(|n| !outside.contains(n)).collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_only_computes() {
        let (fns, methods) = known();
        for f in ["min_f32", "vec_filled", "vec3", "assert", "sqrt_f64"] {
            assert!(fns.contains(f), "{f}");
        }
        for f in ["print", "println", "inspect", "cpu_scope", "buggify", "dst_io", "gpu_graph"] {
            assert!(!fns.contains(f), "{f}");
        }
        for m in ["wrapping_add", "sqrt", "push", "mul", "select", "store", "sort"] {
            assert!(methods.contains(m), "{m}");
        }
        for m in ["now_ms", "next_u64", "join", "spawn", "read_text", "delete", "outcome", "send"] {
            assert!(!methods.contains(m), "{m}");
        }
        assert!(OUTSIDE.iter().all(|on| METHODS.iter().any(|m| m.on == *on)));
    }
}
