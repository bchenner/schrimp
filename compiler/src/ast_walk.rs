//! Exhaustive AST traversal. Every match here lists every variant on purpose: a pass that asks
//! "does this body ever do X?" is unsound the moment it skips an expression kind, so adding a new
//! `Stmt` or `ExprKind` must fail to compile until it is handled here.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::span::Span;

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
        Stmt::Const(c) => walk_expr(v, &c.value),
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
        ExprKind::IndexOr { base, key, default } => {
            walk_expr(v, base);
            walk_expr(v, key);
            walk_expr(v, default);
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
            for e in arms.iter().flat_map(|a| a.exprs()) {
                walk_expr(v, e);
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
        ExprKind::Field(b, _) | ExprKind::Index(b, _) | ExprKind::IndexOr { base: b, .. } => place_root(b),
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
        ExprKind::Index(b, _) | ExprKind::IndexOr { base: b, .. } | ExprKind::SliceIndex { base: b, .. } => Some(format!("{}[]", place_name(b)?)),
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

/// The slice and the places in `F32x4::gather(xs, at)`.
pub fn vector_gather<'a>(callee: &Expr, args: &'a [CallArg]) -> Option<(&'a Expr, &'a Expr)> {
    match (&callee.kind, args) {
        (ExprKind::Path(p), [xs, at]) if p.len() == 2 && p[1] == "gather" && simd_type(&p[0]).is_some() => Some((&xs.expr, &at.expr)),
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

impl NameEffects {
    /// `place` may mean something else inside, because its variable is bound there.
    pub fn binds(&self, place: &str) -> bool {
        self.bound.contains(root_of(place))
    }

    /// `place`, a part of it or something around it may be written.
    pub fn writes(&self, place: &str) -> bool {
        self.written.iter().any(|w| overlap(w, place))
    }

    /// The list at `place` may be another one or have another length afterwards.
    pub fn resizes(&self, place: &str) -> bool {
        self.resized.iter().any(|r| is_in(place, r))
    }

    pub fn join(&mut self, other: &NameEffects) {
        self.bound.extend(other.bound.iter().cloned());
        self.written.extend(other.written.iter().cloned());
        self.resized.extend(other.resized.iter().cloned());
    }

    /// `place` names one number, before the block and anywhere in it.
    pub fn keeps(&self, place: &str) -> bool {
        !self.binds(place) && !self.writes(place)
    }
}

/// Methods that leave the length of a `Vec` alone.
fn keeps_length(method: &str) -> bool {
    matches!(
        method,
        "len" | "is_empty" | "sort" | "sort_f32" | "sort_f64" | "sort_by_key" | "copy_within" | "as_slice" | "as_mut_slice" | "iter" | "chunks"
            | "chunks_exact" | "windows"
    )
}

/// The place of `e`, up to the first index.
fn before_index(e: &Expr) -> Option<String> {
    place_name(e).and_then(|p| Some(p.split('[').next()?.to_string()))
}

pub fn name_effects(blk: &Block, uses: ParamUses) -> NameEffects {
    effects(uses, |v| walk_block(v, blk))
}

/// The same for a statement, or for the last expression of a block.
pub fn part_effects(part: Result<&Stmt, &Expr>, uses: ParamUses) -> NameEffects {
    effects(uses, |v| match part {
        Ok(st) => walk_stmt(v, st),
        Err(e) => walk_expr(v, e),
    })
}

fn effects(uses: ParamUses, walk: impl FnOnce(&mut dyn Visit)) -> NameEffects {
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
                    self.fx.resized.extend(before_index(&a.expr));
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
                Stmt::Const(c) => {
                    self.fx.bound.insert(c.name.clone());
                }
                Stmt::ForRange { var, .. } => {
                    self.fx.bound.insert(var.clone());
                }
                Stmt::Assign { target, .. } => {
                    self.write(target);
                    self.fx.resized.extend(field_path(target));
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
                        self.fx.resized.insert(p);
                    }
                    match vector_store(method, args) {
                        Some((xs, _)) => self.write(xs),
                        None => self.args("", args),
                    }
                }
                ExprKind::Closure { params, .. } => self.fx.bound.extend(params.iter().cloned()),
                ExprKind::Match { arms, .. } => {
                    self.fx.bound.extend(arms.iter().flat_map(|a| a.pattern.names()).cloned());
                }
                _ => {}
            }
            true
        }
    }
    let mut v = V { fx: NameEffects::default(), uses };
    walk(&mut v);
    v.fx
}

/// Changes names, types and expressions in place. Unlike `Visit` it goes into every part of an item: into
/// types, attributes, contracts and ghost code too.
pub trait VisitMut: Sized {
    /// The name of an item, a local or a type parameter; not of a field, a variant, a method or a label.
    fn name(&mut self, _n: &mut String) {}
    /// A whole type, with the place to report.
    fn ty(&mut self, t: &mut TypeExpr, at: Span) {
        walk_type_mut(self, t, at);
    }
    fn len(&mut self, n: &mut ArrayLen, _at: Span) {
        if let ArrayLen::Const(name) = n {
            self.name(name);
        }
    }
    fn expr(&mut self, e: &mut Expr) {
        walk_expr_mut(self, e);
    }
    fn stmt(&mut self, st: &mut Stmt) {
        walk_stmt_mut(self, st);
    }
    fn block(&mut self, b: &mut Block) {
        walk_block_mut(self, b);
    }
    /// The fields are in scope in the invariants.
    fn invariants(&mut self, _fields: &[FieldDecl], cs: &mut [Contract]) {
        walk_contracts_mut(self, cs);
    }
    fn contract(&mut self, c: &mut Contract) {
        walk_contract_mut(self, c);
    }
}

pub fn walk_item_mut<V: VisitMut>(v: &mut V, item: &mut Item) {
    match item {
        Item::Struct(s) => {
            v.name(&mut s.name);
            type_params(v, &mut s.type_params);
            fields(v, &mut s.fields);
            if let Some(OpenRestField { val_ty: Some(t), span, .. }) = &mut s.open_rest {
                v.ty(t, *span);
            }
            v.invariants(&s.fields, &mut s.invariants);
        }
        Item::Enum(e) => {
            v.name(&mut e.name);
            type_params(v, &mut e.type_params);
            variants(v, &mut e.variants);
        }
        Item::Fn(f) => {
            walk_sig_mut(v, &mut f.sig);
            v.block(&mut f.body);
        }
        Item::Spec(SpecDecl { name, sigs, .. }) | Item::PluginInterface(PluginInterfaceDecl { name, sigs, .. }) => {
            v.name(name);
            sigs.iter_mut().for_each(|s| walk_sig_mut(v, s));
        }
        Item::Const(c) => {
            v.name(&mut c.name);
            v.ty(&mut c.ty, c.span);
            v.expr(&mut c.value);
        }
        Item::Test(t) => v.block(&mut t.body),
        Item::Declare(d) => match d {
            DeclareItem::Fn(s) => walk_sig_mut(v, s),
            DeclareItem::Struct { name, type_params: tps, fields: fs, .. } => {
                v.name(name);
                type_params(v, tps);
                fields(v, fs.as_deref_mut().unwrap_or_default());
            }
            DeclareItem::Enum { name, type_params: tps, variants: vs, .. } => {
                v.name(name);
                type_params(v, tps);
                variants(v, vs.as_deref_mut().unwrap_or_default());
            }
            DeclareItem::Const { name, ty, span, .. } => {
                v.name(name);
                v.ty(ty, *span);
            }
        },
        Item::ExternC { .. } => {}
    }
}

fn type_params(v: &mut impl VisitMut, tps: &mut [TypeParam]) {
    tps.iter_mut().for_each(|t| v.name(&mut t.name));
}

fn fields(v: &mut impl VisitMut, fields: &mut [FieldDecl]) {
    fields.iter_mut().for_each(|f| v.ty(&mut f.ty, f.span));
}

fn variants(v: &mut impl VisitMut, variants: &mut [VariantDecl]) {
    for x in variants {
        if let Some(t) = &mut x.payload {
            v.ty(t, x.span);
        }
    }
}

fn walk_sig_mut(v: &mut impl VisitMut, sig: &mut FnSig) {
    v.name(&mut sig.name);
    // `@shared(tile, Vec4, 64)` makes a local; `@ref(f)` and `@fix_inline(f)` name a function.
    for a in sig.attrs.iter_mut().filter(|a| matches!(a.name.as_str(), "shared" | "shared_tile" | "ref" | "fix_inline")) {
        a.args.iter_mut().for_each(|x| v.name(&mut x.value));
    }
    type_params(v, &mut sig.type_params);
    for p in &mut sig.params {
        v.name(&mut p.name);
        v.ty(&mut p.ty, p.span);
    }
    v.ty(&mut sig.ret, sig.span);
    walk_contracts_mut(v, &mut sig.contracts);
}

fn walk_contracts_mut(v: &mut impl VisitMut, cs: &mut [Contract]) {
    cs.iter_mut().for_each(|c| v.contract(c));
}

pub fn walk_contract_mut(v: &mut impl VisitMut, c: &mut Contract) {
    v.expr(&mut c.expr);
    c.extra_exprs.iter_mut().for_each(|e| v.expr(e));
}

/// The parts of a type. `ty` is not called for them.
pub fn walk_type_mut(v: &mut impl VisitMut, t: &mut TypeExpr, at: Span) {
    match t {
        TypeExpr::Named(n, args) => {
            v.name(n);
            args.iter_mut().for_each(|t| walk_type_mut(v, t, at));
        }
        TypeExpr::Array(t, n) => {
            walk_type_mut(v, t, at);
            v.len(n, at);
        }
        TypeExpr::Slice(t) | TypeExpr::Option(t) => walk_type_mut(v, t, at),
        TypeExpr::Result(t, e) => {
            walk_type_mut(v, t, at);
            walk_type_mut(v, e, at);
        }
        TypeExpr::Void => {}
    }
}

pub fn walk_block_mut(v: &mut impl VisitMut, b: &mut Block) {
    b.stmts.iter_mut().for_each(|st| v.stmt(st));
    if let Some(e) = &mut b.tail {
        v.expr(e);
    }
}

pub fn walk_stmt_mut(v: &mut impl VisitMut, st: &mut Stmt) {
    match st {
        Stmt::Let { name, ty, value, name_span, .. } => {
            v.name(name);
            if let Some(t) = ty {
                v.ty(t, *name_span);
            }
            v.expr(value);
        }
        Stmt::Const(c) => {
            v.name(&mut c.name);
            v.ty(&mut c.ty, c.span);
            v.expr(&mut c.value);
        }
        Stmt::GhostBlock { body, .. } => v.block(body),
        Stmt::Assign { target, value, .. } => {
            v.expr(target);
            v.expr(value);
        }
        Stmt::If { cond, then_blk, else_blk, .. } => {
            v.expr(cond);
            v.block(then_blk);
            if let Some(b) = else_blk {
                v.block(b);
            }
        }
        Stmt::While { cond, invariants, decreases, body, .. } => {
            v.expr(cond);
            walk_contracts_mut(v, invariants);
            decreases.iter_mut().for_each(|e| v.expr(e));
            v.block(body);
        }
        Stmt::ForRange { var, start, end, invariants, body, .. } => {
            v.name(var);
            v.expr(start);
            v.expr(end);
            walk_contracts_mut(v, invariants);
            v.block(body);
        }
        Stmt::Ret { value: Some(e), .. } | Stmt::Expr(e) => v.expr(e),
        Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
    }
}

fn walk_pattern_mut(v: &mut impl VisitMut, p: &mut Pattern) {
    match &mut p.kind {
        PatternKind::Name(n) => v.name(n),
        PatternKind::Variant { enum_name, of, .. } => {
            enum_name.iter_mut().for_each(|n| v.name(n));
            of.iter_mut().for_each(|p| walk_pattern_mut(v, p));
        }
        PatternKind::Any(all) => all.iter_mut().for_each(|p| walk_pattern_mut(v, p)),
        PatternKind::Wildcard | PatternKind::Int(_) | PatternKind::Byte(_) | PatternKind::Bool(_) | PatternKind::Str(_) | PatternKind::Range { .. } => {}
    }
}

pub fn walk_expr_mut(v: &mut impl VisitMut, e: &mut Expr) {
    let span = e.span;
    match &mut e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => {}
        ExprKind::Ident(n) => v.name(n),
        ExprKind::Path(segs) => segs.first_mut().into_iter().for_each(|n| v.name(n)),
        ExprKind::Repeat(x, n) => {
            v.expr(x);
            v.len(n, span);
        }
        ExprKind::Cast(x, ty) => {
            v.expr(x);
            v.ty(ty, span);
        }
        ExprKind::Closure { params, body } => {
            params.iter_mut().for_each(|p| v.name(p));
            v.expr(body);
        }
        ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Try(x) => v.expr(x),
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            v.expr(l);
            v.expr(r);
        }
        ExprKind::IndexOr { base, key, default } => {
            v.expr(base);
            v.expr(key);
            v.expr(default);
        }
        ExprKind::Call { callee, args } => {
            v.expr(callee);
            args.iter_mut().for_each(|a| v.expr(&mut a.expr));
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            v.expr(receiver);
            args.iter_mut().for_each(|a| v.expr(&mut a.expr));
        }
        ExprKind::SliceIndex { base, args } => {
            v.expr(base);
            for a in args {
                match a {
                    SliceArg::Index(x) => v.expr(x),
                    SliceArg::Range { start, end, step, .. } => [start, end, step].into_iter().flatten().for_each(|x| v.expr(x)),
                }
            }
        }
        ExprKind::StructLit { name, fields, rest } => {
            v.name(name);
            fields.iter_mut().for_each(|(_, x)| v.expr(x));
            if let Some(x) = rest {
                v.expr(x);
            }
        }
        ExprKind::ArrayLit(xs) => xs.iter_mut().for_each(|x| v.expr(x)),
        ExprKind::IfExpr { cond, then_blk, else_blk } => {
            v.expr(cond);
            v.block(then_blk);
            v.block(else_blk);
        }
        ExprKind::Match { scrutinee, arms } => {
            v.expr(scrutinee);
            for a in arms {
                walk_pattern_mut(v, &mut a.pattern);
                a.exprs_mut().for_each(|e| v.expr(e));
            }
        }
        ExprKind::Supervise { body, on_err } => {
            v.block(body);
            if let Some(b) = on_err {
                v.block(b);
            }
        }
        ExprKind::Comptime(b) | ExprKind::Block(b) => v.block(b),
    }
}
