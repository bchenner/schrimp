//! Exhaustive AST traversal. Every match here lists every variant on purpose: a pass that asks
//! "does this body ever do X?" is unsound the moment it skips an expression kind, so adding a new
//! `Stmt` or `ExprKind` must fail to compile until it is handled here.

use std::collections::{HashMap, HashSet};

use crate::ast::*;

pub trait Visit {
    /// Return `false` to skip the children of `st`.
    fn stmt(&mut self, _st: &Stmt) -> bool {
        true
    }
    /// Return `false` to skip the children of `e`.
    fn expr(&mut self, _e: &Expr) -> bool {
        true
    }
}

/// Walks runtime code only: `ghost` code and `inv`/`decreases` clauses are erased, so they are skipped.
pub fn walk_block(v: &mut dyn Visit, blk: &Block) {
    for st in &blk.stmts {
        walk_stmt(v, st);
    }
    if let Some(t) = &blk.tail {
        walk_expr(v, t);
    }
}

/// The `comptime fn`s that code which runs still calls, once compile-time code is evaluated.
pub fn comptime_fns_called(prog: &Program) -> HashSet<String> {
    struct Called<'a> {
        comptime: HashMap<&'a str, &'a FnDecl>,
        found: Vec<&'a FnDecl>,
        names: HashSet<String>,
    }
    impl Visit for Called<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            if let ExprKind::Ident(n) = &e.kind {
                if let Some(f) = self.comptime.get(n.as_str()).filter(|_| !self.names.contains(n)) {
                    self.names.insert(n.clone());
                    self.found.push(f);
                }
            }
            true
        }
    }
    let mut v = Called { comptime: HashMap::new(), found: Vec::new(), names: HashSet::new() };
    let mut blocks = Vec::new();
    for item in &prog.items {
        match item {
            Item::Fn(f) if f.sig.is_comptime => drop(v.comptime.insert(&f.sig.name, f)),
            Item::Fn(f) => blocks.push((&f.body, &f.sig.contracts[..])),
            Item::Test(t) => blocks.push((&t.body, &[])),
            _ => {}
        }
    }
    while let Some((body, contracts)) = blocks.pop() {
        walk_block(&mut v, body);
        contracts.iter().for_each(|c| walk_expr(&mut v, &c.expr));
        blocks.extend(std::mem::take(&mut v.found).into_iter().map(|f| (&f.body, &f.sig.contracts[..])));
    }
    v.names
}

pub fn walk_stmt(v: &mut dyn Visit, st: &Stmt) {
    if !v.stmt(st) {
        return;
    }
    match st {
        Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
        Stmt::Let { value, .. } => walk_expr(v, value),
        Stmt::Assign { target, value, .. } => {
            walk_expr(v, target);
            walk_expr(v, value);
        }
        Stmt::If { cond, then_blk, else_blk, .. } => {
            walk_expr(v, cond);
            walk_block(v, then_blk);
            if let Some(eb) = else_blk {
                walk_block(v, eb);
            }
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(v, cond);
            walk_block(v, body);
        }
        Stmt::ForRange { start, end, body, .. } => {
            walk_expr(v, start);
            walk_expr(v, end);
            walk_block(v, body);
        }
        Stmt::Ret { value, .. } => {
            if let Some(e) = value {
                walk_expr(v, e);
            }
        }
        Stmt::Break(_) | Stmt::Cont(_) => {}
        Stmt::Expr(e) => walk_expr(v, e),
    }
}

pub fn walk_expr(v: &mut dyn Visit, e: &Expr) {
    if !v.expr(e) {
        return;
    }
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_)
        | ExprKind::Path(_) => {}
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Try(x) | ExprKind::Repeat(x, _) => walk_expr(v, x),
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            walk_expr(v, l);
            walk_expr(v, r);
        }
        ExprKind::Call { callee, args } => {
            walk_expr(v, callee);
            for a in args {
                walk_expr(v, &a.expr);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            walk_expr(v, receiver);
            for a in args {
                walk_expr(v, &a.expr);
            }
        }
        ExprKind::SliceIndex { base, args } => {
            walk_expr(v, base);
            for a in args {
                match a {
                    SliceArg::Index(x) => walk_expr(v, x),
                    SliceArg::Range { start, end, step, .. } => {
                        for x in [start, end, step].into_iter().flatten() {
                            walk_expr(v, x);
                        }
                    }
                }
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, x) in fields {
                walk_expr(v, x);
            }
            if let Some(r) = rest {
                walk_expr(v, r);
            }
        }
        ExprKind::ArrayLit(xs) => {
            for x in xs {
                walk_expr(v, x);
            }
        }
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            walk_expr(v, cond);
            walk_block(v, then_blk);
            walk_block(v, else_blk);
        }
        ExprKind::Match { scrutinee, arms } => {
            walk_expr(v, scrutinee);
            for a in arms {
                walk_expr(v, &a.body);
            }
        }
        ExprKind::Supervise { body, on_err } => {
            walk_block(v, body);
            if let Some(b) = on_err {
                walk_block(v, b);
            }
        }
        ExprKind::Comptime(b) | ExprKind::Block(b) => walk_block(v, b),
        ExprKind::Closure { body, .. } => walk_expr(v, body),
    }
}

/// The variable at the root of a place expression (`a.b[i].c` -> `a`).
pub fn place_root(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n),
        ExprKind::Field(b, _) | ExprKind::Index(b, _) => place_root(b),
        ExprKind::SliceIndex { base, .. } => place_root(base),
        _ => None,
    }
}

/// The way from a variable to a place, without what the indexes are: `p.xs`, `ps[].all`. A part `xs[a..b]`
/// is `xs[]` too.
pub fn place_name(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n.clone()),
        ExprKind::Field(b, f) => Some(format!("{}.{}", place_name(b)?, f)),
        ExprKind::Index(b, _) | ExprKind::SliceIndex { base: b, .. } => Some(format!("{}[]", place_name(b)?)),
        _ => None,
    }
}

/// `p.a.b`: a variable, or a field that is reached without an index.
pub fn field_path(e: &Expr) -> Option<String> {
    place_name(e).filter(|p| !p.contains('['))
}

/// The variable in the name of a place.
pub fn root_of(place: &str) -> &str {
    place.split(['.', '[']).next().unwrap_or(place)
}

/// `part` is `whole`, or something in it.
pub fn is_in(part: &str, whole: &str) -> bool {
    part.strip_prefix(whole).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// One of two places is in the other. Different fields are never the same place, two elements may be.
pub fn overlap(a: &str, b: &str) -> bool {
    is_in(a, b) || is_in(b, a)
}

/// The start, the end and "end included" of `xs[a..b]`: one range without a step, so its elements are
/// next to each other and the result is a slice like `xs`.
pub fn plain_range(args: &[SliceArg]) -> Option<(Option<&Expr>, Option<&Expr>, bool)> {
    match args {
        [SliceArg::Range { start, end, step: None, inclusive, .. }] => Some((start.as_deref(), end.as_deref(), *inclusive)),
        _ => None,
    }
}

/// What a function does with an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamUse {
    Read,
    /// `mut []T`, `mut [T; N]`: may write the elements but not change the length.
    WriteElements,
    /// `mut T`, `out T`.
    Write,
    /// `move T`.
    Take,
}

impl ParamUse {
    pub fn of(p: &Param) -> ParamUse {
        match p.mode {
            ParamMode::Mut | ParamMode::Out if matches!(p.ty, TypeExpr::Slice(_) | TypeExpr::Array(..)) => ParamUse::WriteElements,
            ParamMode::Mut | ParamMode::Out => ParamUse::Write,
            ParamMode::Move => ParamUse::Take,
            ParamMode::Read | ParamMode::Cap => ParamUse::Read,
        }
    }
}

/// `(callee, i)` to the use of argument `i`; `None` for a function that is not in the program.
pub type ParamUses<'a> = &'a dyn Fn(&str, usize) -> Option<ParamUse>;

/// What a call does with argument `i`. The callee's word counts even when the call site leaves out
/// `mut`: codegen passes `&mut` there all the same.
pub fn use_of_arg(callee: &str, i: usize, arg: &CallArg, uses: ParamUses) -> ParamUse {
    uses(callee, i).unwrap_or(match arg.mode {
        ParamMode::Mut | ParamMode::Out => ParamUse::Write,
        ParamMode::Move => ParamUse::Take,
        ParamMode::Read | ParamMode::Cap => ParamUse::Read,
    })
}

/// The slice, the place and the number of lanes in `F32x4::load(xs, at)`.
pub fn vector_load<'a>(callee: &Expr, args: &'a [CallArg]) -> Option<(&'a Expr, &'a Expr, i64)> {
    match (&callee.kind, args) {
        (ExprKind::Path(p), [xs, at]) if p.len() == 2 && p[1] == "load" => {
            let (_, lanes) = simd_type(&p[0])?.split_once('x')?;
            Some((&xs.expr, &at.expr, lanes.parse().ok()?))
        }
        _ => None,
    }
}

/// The slice and the place in `v.store(mut xs, at)`. Only vectors have a method like that.
pub fn vector_store<'a>(method: &str, args: &'a [CallArg]) -> Option<(&'a Expr, &'a Expr)> {
    match args {
        [xs, at] if method == "store" && xs.mode == ParamMode::Mut => Some((&xs.expr, &at.expr)),
        _ => None,
    }
}

pub fn mentions(e: &Expr, name: &str) -> bool {
    struct V<'a>(&'a str, bool);
    impl Visit for V<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            self.1 |= matches!(&e.kind, ExprKind::Ident(n) if n == self.0);
            !self.1
        }
    }
    let mut v = V(name, false);
    walk_expr(&mut v, e);
    v.1
}

/// Whether `e` reads `place`, a part of it, or something that it is a part of.
pub fn reads_place(e: &Expr, place: &str) -> bool {
    struct V<'a>(&'a str, bool);
    impl Visit for V<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            let path = field_path(e);
            self.1 |= path.as_ref().is_some_and(|p| overlap(p, self.0));
            !self.1 && path.is_none()
        }
    }
    if broken("reads_place") {
        return false;
    }
    let mut v = V(place, false);
    walk_expr(&mut v, e);
    v.1
}

/// The name of a called function, or `""` for anything else.
pub fn callee_name(callee: &Expr) -> &str {
    match &callee.kind {
        ExprKind::Ident(n) => n,
        _ => "",
    }
}

/// Names that `blk` introduces, and places it may write to. A place here ends before the first index:
/// `p.xs[i] = 1` writes `p.xs`.
#[derive(Debug, Default, Clone)]
pub struct NameEffects {
    /// Bound by `let`, `for`, a closure parameter or a match pattern anywhere inside.
    pub bound: HashSet<String>,
    /// Targets of an assignment, or of an argument a callee may write through.
    pub written: HashSet<String>,
    /// What may be another value, or a slice or `Vec` of another length, afterwards.
    resized: HashSet<String>,
}

/// Throw-away: takes one rule away for paths.
pub fn broken(rule: &str) -> bool {
    std::env::var("SMP_BREAK").is_ok_and(|r| r == rule)
}

impl NameEffects {
    /// `place` may mean something else inside, because its variable is bound there.
    pub fn binds(&self, place: &str) -> bool {
        self.bound.contains(if broken("binds") { place } else { root_of(place) })
    }

    /// `place`, a part of it or something around it may be written.
    pub fn writes(&self, place: &str) -> bool {
        if broken("writes_around") {
            return self.written.iter().any(|w| is_in(w, place));
        }
        if broken("writes_all") && place.contains('.') {
            return false;
        }
        self.written.iter().any(|w| overlap(w, place))
    }

    /// The list at `place` may be another one or have another length afterwards.
    pub fn resizes(&self, place: &str) -> bool {
        if broken("resizes_around") {
            return self.resized.contains(place);
        }
        self.resized.iter().any(|r| is_in(place, r))
    }

    /// A struct with `place` in it may be another one afterwards.
    pub fn replaces_around(&self, place: &str) -> bool {
        !broken("replaces_around") && self.resized.iter().any(|r| r != place && is_in(place, r))
    }

    /// `place` names one number, before the block and anywhere in it.
    pub fn keeps(&self, place: &str) -> bool {
        !self.binds(place) && !self.writes(place) && !self.replaces_around(place)
    }
}

/// Methods of a number that change it.
pub fn changes_number(method: &str) -> bool {
    matches!(method, "clone_from" | "borrow_mut" | "make_ascii_lowercase" | "make_ascii_uppercase" | "toggle")
}

/// Methods that leave the length of a `Vec` alone.
fn keeps_length(method: &str) -> bool {
    matches!(method, "len" | "is_empty" | "sort" | "sort_f64" | "as_slice" | "as_mut_slice")
}

/// The place of `e`, up to the first index.
fn before_index(e: &Expr) -> Option<String> {
    place_name(e).and_then(|p| Some(p.split('[').next()?.to_string()))
}

pub fn name_effects(blk: &Block, uses: ParamUses) -> NameEffects {
    struct V<'a> {
        fx: NameEffects,
        uses: ParamUses<'a>,
    }
    impl V<'_> {
        fn args(&mut self, callee: &str, args: &[CallArg]) {
            for (i, a) in args.iter().enumerate() {
                let u = use_of_arg(callee, i, a, self.uses);
                if matches!(u, ParamUse::Write | ParamUse::WriteElements) {
                    self.write(&a.expr);
                }
                if matches!(u, ParamUse::Write | ParamUse::Take) {
                    self.fx.resized.extend(before_index(&a.expr).filter(|p| !broken("lent") || !p.contains('.')));
                }
            }
        }

        fn write(&mut self, e: &Expr) {
            self.fx.written.extend(before_index(e));
        }
    }
    impl Visit for V<'_> {
        fn stmt(&mut self, st: &Stmt) -> bool {
            match st {
                Stmt::Let { name, .. } => {
                    self.fx.bound.insert(name.clone());
                }
                Stmt::ForRange { var, .. } => {
                    self.fx.bound.insert(var.clone());
                }
                Stmt::Assign { target, .. } => {
                    self.write(target);
                    self.fx.resized.extend(field_path(target).filter(|p| !broken("assigned") || !p.contains('.')));
                }
                _ => {}
            }
            true
        }
        fn expr(&mut self, e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Call { callee, args } => self.args(callee_name(callee), args),
                ExprKind::MethodCall { receiver, method, args } => {
                    if let (Some(p), false) = (field_path(receiver), keeps_length(method)) {
                        if !broken("methods") || !p.contains('.') {
                            self.fx.resized.insert(p);
                        }
                    }
                    if changes_number(method) {
                        self.write(receiver);
                    }
                    match vector_store(method, args) {
                        Some((xs, _)) => self.write(xs),
                        None => self.args("", args),
                    }
                }
                ExprKind::Closure { params, .. } => self.fx.bound.extend(params.iter().cloned()),
                ExprKind::Match { arms, .. } => {
                    for a in arms {
                        match &a.pattern {
                            Pattern::Ident(n) => {
                                self.fx.bound.insert(n.clone());
                            }
                            Pattern::EnumVariant { bind: Some(b), .. } => {
                                self.fx.bound.insert(b.clone());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            true
        }
    }
    let mut v = V { fx: NameEffects::default(), uses };
    walk_block(&mut v, blk);
    v.fx
}
