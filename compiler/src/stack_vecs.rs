//! Turns a small `Vec` that never changes its length into an array.
//!
//! `let mut count: Vec[u32] = vec_filled(0, 16);` asks the allocator for 64 bytes and gives them back at the
//! end of the block. If the rest of the block only reads and writes elements, takes parts, or passes it on
//! as a `[]T`, nobody can tell a `Vec` from an array there, and an array costs nothing to get.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, callee_name, mentions, vector_gather, vector_load, vector_store, walk_block, walk_expr, walk_stmt};
use crate::check::type_size_align_by_name;

/// The stack of a wasm module has 1 MiB. Clearing more than this takes longer than allocating it.
const MAX_BYTES: usize = 8 * 1024;
const MAX_BYTES_IN_FN: usize = 32 * 1024;

/// Runs after `with_number_types`, which writes down the type of every `Vec` of plain values.
pub fn small_vecs_to_arrays(prog: &mut Program) {
    let fns: HashMap<String, FnSig> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some((f.sig.name.clone(), f.sig.clone())) } else { None }).collect();
    let consts: HashMap<String, usize> = prog
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Const(c) => Some((c.name.clone(), length(&c.value, &HashMap::new())?)),
            _ => None,
        })
        .collect();
    let calls_itself = recursive_fns(prog);
    for item in &mut prog.items {
        let Item::Fn(f) = item else { continue };
        // How often a recursive function is on the stack at a time is not known.
        if !f.sig.is_gpu && !calls_itself.contains(&f.sig.name) {
            Small { fns: &fns, consts: &consts, left: MAX_BYTES_IN_FN }.block(&mut f.body);
        }
    }
}

fn recursive_fns(prog: &Program) -> HashSet<String> {
    struct Names(HashSet<String>);
    impl Visit for Names {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::Ident(n) = &e.kind {
                self.0.insert(n.clone());
            }
            true
        }
    }
    let mut calls: HashMap<&str, HashSet<String>> = HashMap::new();
    for item in &prog.items {
        if let Item::Fn(f) = item {
            let mut names = Names(HashSet::new());
            walk_block(&mut names, &f.body);
            calls.insert(&f.sig.name, names.0);
        }
    }
    let reaches_itself = |f: &str| {
        let mut seen = HashSet::new();
        let mut open = vec![f];
        while let Some(g) = open.pop() {
            for next in calls.get(g).into_iter().flatten() {
                if next == f {
                    return true;
                }
                if seen.insert(next.as_str()) {
                    open.push(next);
                }
            }
        }
        false
    };
    calls.keys().filter(|f| reaches_itself(f)).map(|f| f.to_string()).collect()
}

fn length(e: &Expr, consts: &HashMap<String, usize>) -> Option<usize> {
    match &e.kind {
        ExprKind::Int(n) => usize::try_from(*n).ok(),
        ExprKind::Ident(n) => consts.get(n).copied(),
        ExprKind::Cast(x, _) => length(x, consts),
        _ => None,
    }
}

/// The bytes of a plain value.
fn plain_size(ty: &TypeExpr) -> Option<usize> {
    match ty {
        TypeExpr::Array(t, n) => plain_size(t)?.checked_mul(n.number()?),
        TypeExpr::Named(n, args) if args.is_empty() => {
            let number = matches!(
                n.as_str(),
                "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize" | "f32" | "f64" | "bool"
            );
            (number || simd_type(n).is_some()).then(|| type_size_align_by_name(n).0)
        }
        _ => None,
    }
}

struct Small<'a> {
    fns: &'a HashMap<String, FnSig>,
    consts: &'a HashMap<String, usize>,
    left: usize,
}

impl Small<'_> {
    fn block(&mut self, b: &mut Block) {
        for i in 0..b.stmts.len() {
            if let Some((of, n, bytes)) = self.candidate(&b.stmts[i]) {
                let Stmt::Let { name, .. } = &b.stmts[i] else { continue };
                let mut uses = Uses { name, fns: self.fns, ok: true };
                b.stmts[i + 1..].iter().for_each(|st| walk_stmt(&mut uses, st));
                if let Some(e) = &b.tail {
                    walk_expr(&mut uses, e);
                }
                if uses.ok {
                    self.left -= bytes;
                    to_array(&mut b.stmts[i], of, n);
                }
            }
            match &mut b.stmts[i] {
                Stmt::If { then_blk, else_blk, .. } => {
                    self.block(then_blk);
                    if let Some(b) = else_blk {
                        self.block(b);
                    }
                }
                Stmt::While { body, .. } | Stmt::ForRange { body, .. } => self.block(body),
                _ => {}
            }
        }
    }

    /// Element type, length and size of a `Vec` that is small enough.
    fn candidate(&self, st: &Stmt) -> Option<(TypeExpr, usize, usize)> {
        let Stmt::Let { is_ghost: false, ty, value, .. } = st else { return None };
        let n = match &value.kind {
            ExprKind::Call { callee, args } if callee_name(callee) == "vec_filled" && !self.fns.contains_key("vec_filled") => {
                length(&args.get(1)?.expr, self.consts)?
            }
            ExprKind::ArrayLit(xs) => xs.len(),
            _ => return None,
        };
        let of = match ty.as_ref()? {
            TypeExpr::Named(v, args) if v == "Vec" => args.first()?.clone(),
            _ => return None,
        };
        let bytes = plain_size(&of)?.checked_mul(n)?;
        (n > 0 && bytes <= MAX_BYTES.min(self.left)).then_some((of, n, bytes))
    }
}

fn to_array(st: &mut Stmt, of: TypeExpr, n: usize) {
    let Stmt::Let { ty, value, .. } = st else { return };
    let array = TypeExpr::Array(Box::new(of), ArrayLen::Is(n));
    let old = std::mem::replace(&mut value.kind, ExprKind::Bool(false));
    let inner = match old {
        ExprKind::Call { args, .. } => {
            let x = args.into_iter().next().expect("vec_filled has a value").expr;
            Expr { kind: ExprKind::Repeat(Box::new(x), ArrayLen::Is(n)), span: value.span }
        }
        ExprKind::ArrayLit(xs) => Expr { kind: ExprKind::ArrayLit(xs), span: value.span },
        _ => unreachable!("see `candidate`"),
    };
    value.kind = ExprKind::Cast(Box::new(inner), array.clone());
    *ty = Some(array);
}

/// Whether the code only does things to `name` that an array can do as well.
struct Uses<'a> {
    name: &'a str,
    fns: &'a HashMap<String, FnSig>,
    ok: bool,
}

impl Uses<'_> {
    fn is(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Ident(n) if n == self.name)
    }

    fn all<'e>(&mut self, es: impl IntoIterator<Item = &'e Expr>) -> bool {
        es.into_iter().for_each(|e| walk_expr(self, e));
        false
    }
}

impl Visit for Uses<'_> {
    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            _ if !self.ok => false,
            ExprKind::Ident(_) => {
                self.ok = !self.is(e);
                false
            }
            ExprKind::Index(xs, i) if self.is(xs) => self.all([&**i]),
            ExprKind::Field(xs, f) if f == "len" && self.is(xs) => false,
            ExprKind::SliceIndex { base, args } if self.is(base) => {
                for a in args {
                    match a {
                        SliceArg::Index(x) => self.all([x]),
                        SliceArg::Range { start, end, step, .. } => self.all([start, end, step].into_iter().flatten().map(|x| &**x)),
                    };
                }
                false
            }
            ExprKind::MethodCall { receiver, method, args } => {
                if let Some((_, at)) = vector_store(method, args).filter(|(xs, _)| self.is(xs)) {
                    return self.all([&**receiver, at]);
                }
                let on_elements = matches!(method.as_str(), "len" | "is_empty" | "swap" | "fill" | "reverse" | "sort" | "sort_f64");
                if on_elements && self.is(receiver) {
                    return self.all(args.iter().map(|a| &a.expr));
                }
                true
            }
            ExprKind::Call { callee, args } => {
                if let Some((_, at, _)) = vector_load(callee, args).filter(|(xs, ..)| self.is(xs)) {
                    return self.all([at]);
                }
                if let Some((_, at)) = vector_gather(callee, args).filter(|(xs, _)| self.is(xs)) {
                    return self.all([at]);
                }
                let sig = self.fns.get(callee_name(callee));
                let whole = |i: usize| {
                    sig.and_then(|s| s.params.get(i))
                        .is_some_and(|p| matches!(p.ty, TypeExpr::Slice(_)) && matches!(p.mode, ParamMode::Read | ParamMode::Mut | ParamMode::Out))
                };
                let rest: Vec<&Expr> = args.iter().enumerate().filter(|(i, a)| !(self.is(&a.expr) && whole(*i))).map(|(_, a)| &a.expr).collect();
                self.all(std::iter::once(&**callee).chain(rest))
            }
            // Its own function in Rust: what it borrows or takes is decided there.
            ExprKind::Closure { body, .. } => {
                self.ok &= !mentions(body, self.name);
                false
            }
            _ => true,
        }
    }
}
