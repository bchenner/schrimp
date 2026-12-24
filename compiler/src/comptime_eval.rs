use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::*;
use crate::check::type_size_align_by_name;
use crate::span::{Diagnostic, Span};

const DEFAULT_FUEL: u64 = 100_000;
const MAX_FUEL_CEILING: u64 = 10_000_000;
const MAX_CALL_DEPTH: u32 = 128;
const MAX_ALLOC_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ComptimeVal {
    /// Always between `i64::MIN` and `u64::MAX`; see `EvalCtx::int`.
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    Array(Vec<ComptimeVal>),
    Struct {
        name: String,
        fields: BTreeMap<String, ComptimeVal>,
    },
    Void,
}

/// Infinity and NaN have no literal: they become `f32::INFINITY` where the type is known, else `1.0 / 0.0`.
fn float_expr(v: f64, span: Span, ty: Option<&TypeExpr>) -> ExprKind {
    if v.is_finite() {
        return ExprKind::Float(v);
    }
    match ty {
        Some(TypeExpr::Named(n, _)) if n == "f32" || n == "f64" => {
            let name = if v.is_nan() { "NAN" } else if v > 0.0 { "INFINITY" } else { "NEG_INFINITY" };
            ExprKind::Path(vec![n.clone(), name.to_string()])
        }
        _ => {
            let num = |x: f64| Box::new(Expr { kind: ExprKind::Float(x), span });
            let over = if v.is_nan() { 0.0 } else { v.signum() };
            ExprKind::Binary(BinOp::Div, num(over), num(0.0))
        }
    }
}

impl ComptimeVal {
    fn byte_cost(&self) -> usize {
        match self {
            ComptimeVal::Str(s) => s.len() + 24,
            ComptimeVal::Array(vs) => 24 + vs.iter().map(|v| v.byte_cost()).sum::<usize>(),
            ComptimeVal::Struct { fields, .. } => {
                32 + fields.values().map(|v| v.byte_cost()).sum::<usize>()
            }
            _ => 8,
        }
    }

    /// The value as source code. `ty` is the declared type, which names the infinities and NaN.
    fn to_expr(&self, span: Span, ty: Option<&TypeExpr>) -> Expr {
        let kind = match self {
            ComptimeVal::Int(n) => ExprKind::Int(*n),
            ComptimeVal::Float(f) => {
                let canon = if f.is_nan() {
                    f64::from_bits(0x7ff8_0000_0000_0000)
                } else {
                    *f
                };
                float_expr(canon, span, ty)
            }
            ComptimeVal::Bool(b) => ExprKind::Bool(*b),
            ComptimeVal::Str(s) => ExprKind::Str(s.clone()),
            ComptimeVal::Array(elems) => {
                let elem = match ty {
                    Some(TypeExpr::Slice(t)) => Some(t.as_ref()),
                    Some(TypeExpr::Named(_, args)) => args.first(),
                    _ => None,
                };
                ExprKind::ArrayLit(elems.iter().map(|e| e.to_expr(span, elem)).collect())
            }
            ComptimeVal::Struct { name, fields } => ExprKind::StructLit {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_expr(span, None)))
                    .collect(),
                rest: None,
            },
            ComptimeVal::Void => ExprKind::Int(0),
        };
        Expr { kind, span }
    }
}

/// The values an integer type can hold. `usize` counts as 64-bit here: comptime does not know the
/// target, and a value too large for a 32-bit one is rejected when that target is built.
pub fn int_type_range(ty: &TypeExpr) -> Option<(i128, i128)> {
    let TypeExpr::Named(n, _) = ty else { return None };
    let (bits, signed) = match n.as_str() {
        "u8" => (8, false),
        "u16" => (16, false),
        "u32" => (32, false),
        "u64" | "usize" => (64, false),
        "i8" => (8, true),
        "i16" => (16, true),
        "i32" => (32, true),
        "i64" | "isize" => (64, true),
        _ => return None,
    };
    Some(if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) })
}

enum Flow {
    None,
    Return(ComptimeVal),
    Break,
    Continue,
}

struct EvalCtx<'a> {
    comptime_fns: HashMap<String, &'a FnDecl>,
    consts: HashMap<String, ComptimeVal>,
    evaluating_consts: HashSet<String>,
    fuel: u64,
    call_depth: u32,
    alloc_bytes: usize,
    diags: &'a mut Vec<Diagnostic>,
    /// Integer types of the locals in scope, innermost last: `x << 4` drops the bits its type has no room for.
    local_types: Vec<(String, Option<TypeExpr>)>,
    const_types: HashMap<String, TypeExpr>,
    /// `ret`, `break` or `cont` inside a value (`let x = if c { ret 1; } else { 2 };`): the value is
    /// given up, and the block around it goes on with this.
    leaving: Option<Flow>,
}

/// Pure, sandboxed, fuel-bounded compile-time evaluator (zero I/O, zero OS handles).
/// Folds every `comptime { ... }` block and evaluable `const` into typed AST literals
/// so both Rust and WGSL backends consume compile-time constants and lookup tables directly.
pub fn evaluate_program(prog: &mut Program, diags: &mut Vec<Diagnostic>) {
    let fns_snapshot: Vec<FnDecl> = prog
        .items
        .iter()
        .filter_map(|it| {
            if let Item::Fn(f) = it {
                if f.sig.is_comptime {
                    Some(f.clone())
                } else {
                    None
                }
            } else {
                None
            }
        })
        .collect();
    let mut comptime_fns: HashMap<String, &FnDecl> = HashMap::new();
    for f in &fns_snapshot {
        comptime_fns.insert(f.sig.name.clone(), f);
    }

    let mut ctx = EvalCtx {
        comptime_fns,
        consts: HashMap::new(),
        evaluating_consts: HashSet::new(),
        fuel: DEFAULT_FUEL,
        call_depth: 0,
        alloc_bytes: 0,
        diags,
        local_types: Vec::new(),
        const_types: HashMap::new(),
        leaving: None,
    };

    // 1. Evaluate `const` declarations in order (folding `comptime { ... }` inside them)
    for item in &mut prog.items {
        if let Item::Const(c) = item {
            ctx.fuel = DEFAULT_FUEL;
            ctx.alloc_bytes = 0;
            ctx.leaving = None;
            ctx.local_types.clear();
            ctx.evaluating_consts.insert(c.name.clone());
            let mut env = HashMap::new();
            let val_opt = match &c.value.kind {
                ExprKind::Comptime(blk) => ctx.eval_block_value(blk, &mut env),
                _ => {
                    if expr_has_comptime(&c.value) || is_pure_const_expr(&c.value, &ctx.comptime_fns) {
                        ctx.eval_expr(&c.value, &mut env)
                    } else {
                        None
                    }
                }
            };
            ctx.evaluating_consts.remove(&c.name);
            if let Some(val) = val_opt.and_then(|v| ctx.fit(v, &c.ty, c.value.span)) {
                c.value = val.to_expr(c.value.span, Some(&c.ty));
                ctx.const_types.insert(c.name.clone(), c.ty.clone());
                ctx.consts.insert(c.name.clone(), val);
            }
        }
    }

    // 2. Fold every `comptime { ... }` expression inside functions and tests
    for item in &mut prog.items {
        match item {
            Item::Fn(f) => {
                let fuel_override = extract_fuel_attr(&f.sig.attrs);
                fold_block(&mut f.body, &mut ctx, fuel_override);
            }
            Item::Test(t) => {
                let fuel_override = extract_fuel_attr(&t.attrs);
                fold_block(&mut t.body, &mut ctx, fuel_override);
            }
            _ => {}
        }
    }
}

fn extract_fuel_attr(attrs: &[Attr]) -> u64 {
    for a in attrs {
        if a.name == "comptime_fuel" {
            if let Some(arg) = a.args.first() {
                if let Ok(v) = arg.value.parse::<u64>() {
                    return v.min(MAX_FUEL_CEILING);
                }
            }
        }
    }
    DEFAULT_FUEL
}

fn expr_has_comptime(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Comptime(_) => true,
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            expr_has_comptime(l) || expr_has_comptime(r)
        }
        ExprKind::Unary(_, e) | ExprKind::Cast(e, _) | ExprKind::Field(e, _) | ExprKind::Try(e) => {
            expr_has_comptime(e)
        }
        ExprKind::Call { callee, args } => {
            expr_has_comptime(callee) || args.iter().any(|a| expr_has_comptime(&a.expr))
        }
        ExprKind::ArrayLit(es) => es.iter().any(expr_has_comptime),
        _ => false,
    }
}

fn is_pure_const_expr(expr: &Expr, comptime_fns: &HashMap<String, &FnDecl>) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => true,
        ExprKind::Unary(_, e) | ExprKind::Cast(e, _) => is_pure_const_expr(e, comptime_fns),
        ExprKind::Binary(_, l, r) => {
            is_pure_const_expr(l, comptime_fns) && is_pure_const_expr(r, comptime_fns)
        }
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(name) = &callee.kind {
                (comptime_fns.contains_key(name)
                    || shift_builtin(name).is_some()
                    || matches!(name.as_str(), "size_of" | "align_of" | "comptime_assert" | "min_i64" | "max_i64"))
                    && args.iter().all(|a| is_pure_const_expr(&a.expr, comptime_fns))
            } else {
                false
            }
        }
        _ => false,
    }
}

fn fold_block(blk: &mut Block, ctx: &mut EvalCtx<'_>, fuel_budget: u64) {
    for st in &mut blk.stmts {
        match st {
            Stmt::Let { value, .. } => fold_expr(value, ctx, fuel_budget),
            Stmt::Assign { target, value, .. } => {
                fold_expr(target, ctx, fuel_budget);
                fold_expr(value, ctx, fuel_budget);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fold_expr(cond, ctx, fuel_budget);
                fold_block(then_blk, ctx, fuel_budget);
                if let Some(eb) = else_blk {
                    fold_block(eb, ctx, fuel_budget);
                }
            }
            Stmt::While { cond, body, .. } => {
                fold_expr(cond, ctx, fuel_budget);
                fold_block(body, ctx, fuel_budget);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                fold_expr(start, ctx, fuel_budget);
                fold_expr(end, ctx, fuel_budget);
                fold_block(body, ctx, fuel_budget);
            }
            Stmt::Ret { value: Some(v), .. } | Stmt::Expr(v) => fold_expr(v, ctx, fuel_budget),
            _ => {}
        }
    }
    if let Some(tail) = &mut blk.tail {
        fold_expr(tail, ctx, fuel_budget);
    }
}

fn fold_expr(expr: &mut Expr, ctx: &mut EvalCtx<'_>, fuel_budget: u64) {
    if let ExprKind::Comptime(blk) = &expr.kind {
        let blk_clone = blk.clone();
        ctx.fuel = fuel_budget;
        ctx.call_depth = 0;
        ctx.alloc_bytes = 0;
        ctx.leaving = None;
        ctx.local_types.clear();
        let mut env = HashMap::new();
        if let Some(val) = ctx.eval_block_value(&blk_clone, &mut env) {
            *expr = val.to_expr(expr.span, None);
        }
        return;
    }
    match &mut expr.kind {
        ExprKind::Unary(_, e) | ExprKind::Cast(e, _) | ExprKind::Field(e, _) | ExprKind::Try(e) => {
            fold_expr(e, ctx, fuel_budget);
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            fold_expr(l, ctx, fuel_budget);
            fold_expr(r, ctx, fuel_budget);
        }
        ExprKind::SliceIndex { base, args } => {
            fold_expr(base, ctx, fuel_budget);
            for a in args {
                match a {
                    SliceArg::Index(e) => fold_expr(e, ctx, fuel_budget),
                    SliceArg::Range {
                        start, end, step, ..
                    } => {
                        if let Some(s) = start {
                            fold_expr(s, ctx, fuel_budget);
                        }
                        if let Some(e) = end {
                            fold_expr(e, ctx, fuel_budget);
                        }
                        if let Some(st) = step {
                            fold_expr(st, ctx, fuel_budget);
                        }
                    }
                }
            }
        }
        ExprKind::Call { callee, args } => {
            fold_expr(callee, ctx, fuel_budget);
            for a in args {
                fold_expr(&mut a.expr, ctx, fuel_budget);
            }
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            fold_expr(receiver, ctx, fuel_budget);
            for a in args {
                fold_expr(&mut a.expr, ctx, fuel_budget);
            }
        }
        ExprKind::StructLit { fields, rest, .. } => {
            for (_, v) in fields {
                fold_expr(v, ctx, fuel_budget);
            }
            if let Some(r) = rest {
                fold_expr(r, ctx, fuel_budget);
            }
        }
        ExprKind::ArrayLit(elems) => {
            for e in elems {
                fold_expr(e, ctx, fuel_budget);
            }
        }
        ExprKind::IfExpr {
            cond,
            then_blk,
            else_blk,
        } => {
            fold_expr(cond, ctx, fuel_budget);
            fold_block(then_blk, ctx, fuel_budget);
            fold_block(else_blk, ctx, fuel_budget);
        }
        ExprKind::Match { scrutinee, arms } => {
            fold_expr(scrutinee, ctx, fuel_budget);
            for a in arms {
                fold_expr(&mut a.body, ctx, fuel_budget);
            }
        }
        ExprKind::Supervise { body, on_err } => {
            fold_block(body, ctx, fuel_budget);
            if let Some(fb) = on_err {
                fold_block(fb, ctx, fuel_budget);
            }
        }
        ExprKind::Closure { body, .. } => fold_expr(body, ctx, fuel_budget),
        _ => {}
    }
}

impl<'a> EvalCtx<'a> {
    fn tick(&mut self, span: Span) -> bool {
        if self.fuel == 0 {
            self.diags.push(Diagnostic::error(
                "CMP002",
                "compile-time evaluation exceeded step fuel budget (possible infinite loop)",
                span,
                "bound the loop or annotate with `@comptime_fuel(N)` (max 10_000_000)",
            ));
            return false;
        }
        self.fuel -= 1;
        true
    }

    /// An integer result, or an overflow error when neither `i64` nor `u64` can hold it.
    fn int(&mut self, v: i128, op: &str, span: Span) -> Option<ComptimeVal> {
        if (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&v) {
            return Some(ComptimeVal::Int(v));
        }
        self.diags.push(Diagnostic::error(
            "CMP005",
            format!("integer overflow in comptime `{}`", op),
            span,
            "overflow",
        ));
        None
    }

    /// Checks a value against a declared integer type, so comptime traps where run time would.
    fn fit(&mut self, v: ComptimeVal, ty: &TypeExpr, span: Span) -> Option<ComptimeVal> {
        if let (ComptimeVal::Int(n), Some((lo, hi))) = (&v, int_type_range(ty)) {
            if *n < lo || *n > hi {
                self.diags.push(Diagnostic::error(
                    "CMP005",
                    format!("comptime value {} does not fit in `{}`", n, ty.format()),
                    span,
                    "overflow",
                ));
                return None;
            }
        }
        Some(v)
    }

    fn charge_alloc(&mut self, bytes: usize, span: Span) -> bool {
        self.alloc_bytes = self.alloc_bytes.saturating_add(bytes);
        if self.alloc_bytes > MAX_ALLOC_BYTES {
            self.diags.push(Diagnostic::error(
                "CMP003",
                format!(
                    "compile-time evaluation exceeded 16 MiB memory cap ({} bytes)",
                    self.alloc_bytes
                ),
                span,
                "reduce compile-time array/string allocation size",
            ));
            return false;
        }
        true
    }

    fn eval_block_value(
        &mut self,
        blk: &Block,
        env: &mut HashMap<String, ComptimeVal>,
    ) -> Option<ComptimeVal> {
        match self.eval_block(blk, env)? {
            (_val, Flow::Return(rv)) => Some(rv),
            (val, _) => Some(val),
        }
    }

    /// A block inside an expression.
    fn eval_inner_block(&mut self, blk: &Block, env: &mut HashMap<String, ComptimeVal>) -> Option<ComptimeVal> {
        match self.eval_block(blk, env)? {
            (val, Flow::None) => Some(val),
            (_, flow) => {
                self.leaving = Some(flow);
                None
            }
        }
    }

    fn eval_block(
        &mut self,
        blk: &Block,
        env: &mut HashMap<String, ComptimeVal>,
    ) -> Option<(ComptimeVal, Flow)> {
        let types = self.local_types.len();
        let mut hidden = Vec::new();
        let res = self.eval_stmts(blk, env, &mut hidden);
        // The names of the block end here, and the ones they hid come back, however the block was left.
        for (name, before) in hidden.into_iter().rev() {
            match before {
                Some(v) => env.insert(name, v),
                None => env.remove(&name),
            };
        }
        self.local_types.truncate(types);
        res.or_else(|| self.leaving.take().map(|flow| (ComptimeVal::Void, flow)))
    }

    /// Declares a local. `hidden` gets what the name stood for until now.
    fn declare(
        &mut self,
        name: &str,
        v: ComptimeVal,
        ty: Option<TypeExpr>,
        env: &mut HashMap<String, ComptimeVal>,
        hidden: &mut Vec<(String, Option<ComptimeVal>)>,
    ) {
        hidden.push((name.to_string(), env.insert(name.to_string(), v)));
        self.local_types.push((name.to_string(), ty));
    }

    /// The type of a value as far as it is written down: `None` for literals.
    fn type_of(&self, e: &Expr) -> Option<TypeExpr> {
        let named = |n: &str| Some(TypeExpr::Named(n.to_string(), Vec::new()));
        match &e.kind {
            ExprKind::Ident(n) => match self.local_types.iter().rev().find(|(name, _)| name == n) {
                Some((_, ty)) => ty.clone(),
                None => self.const_types.get(n).cloned(),
            },
            ExprKind::Cast(_, ty) => Some(ty.clone()),
            ExprKind::Unary(_, x) => self.type_of(x),
            ExprKind::Binary(op, l, r) => match op {
                BinOp::Shl | BinOp::Shr => self.type_of(l),
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                    self.type_of(l).or_else(|| self.type_of(r))
                }
                _ => None,
            },
            ExprKind::Index(base, _) => match self.type_of(base)? {
                TypeExpr::Slice(t) => Some(*t),
                TypeExpr::Named(n, mut args) if n == "Vec" && args.len() == 1 => args.pop(),
                _ => None,
            },
            ExprKind::Field(_, f) if f == "len" => named("usize"),
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Ident(n) => match self.comptime_fns.get(n) {
                    Some(f) => Some(f.sig.ret.clone()),
                    None => shift_builtin(n).and_then(|_| named(&n[4..])),
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// `x << k` and `x >> k`. Without a known type `x` is exact, and must fit where it is stored.
    fn shift(&mut self, right: bool, x: i128, k: i128, ty: Option<TypeExpr>, span: Span) -> Option<ComptimeVal> {
        let limits = ty.as_ref().and_then(int_type_range);
        let bits = limits.map_or(64, |(lo, hi)| i128::from((hi - lo).count_ones()));
        if !(0..bits).contains(&k) {
            let sign = if right { ">>" } else { "<<" };
            self.diags.push(Diagnostic::error(
                "CMP005",
                format!("shift amount {} is not in 0..{} in comptime `{}`", k, bits, sign),
                span,
                "the same shift traps at run time",
            ));
            return None;
        }
        match limits {
            _ if right => Some(ComptimeVal::Int(x >> k)),
            Some((lo, hi)) => Some(ComptimeVal::Int(((x << k) - lo).rem_euclid(hi - lo + 1) + lo)),
            None => self.int(x << k, "<<", span),
        }
    }

    fn eval_stmts(
        &mut self,
        blk: &Block,
        env: &mut HashMap<String, ComptimeVal>,
        hidden: &mut Vec<(String, Option<ComptimeVal>)>,
    ) -> Option<(ComptimeVal, Flow)> {
        for st in &blk.stmts {
            if !self.tick(blk.span) {
                return None;
            }
            match st {
                Stmt::GhostBlock { .. } => {}
                Stmt::Let { name, ty, value, .. } => {
                    let v = self.eval_expr(value, env)?;
                    let v = match ty {
                        Some(t) => self.fit(v, t, value.span)?,
                        None => v,
                    };
                    let ty = ty.clone().or_else(|| self.type_of(value));
                    self.declare(name, v, ty, env, hidden);
                }
                Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                } => {
                    let rhs = self.eval_expr(value, env)?;
                    let ty = self.type_of(target);
                    if let ExprKind::Ident(n) = &target.kind {
                        let Some(cur) = env.get(n).cloned() else {
                            return self.cannot("an assignment to a name that is not a local", target.span);
                        };
                        let v = self.assigned(*op, cur, rhs, ty, *span)?;
                        env.insert(n.clone(), v);
                    } else if let ExprKind::Index(base, idx) = &target.kind {
                        if let ExprKind::Ident(n) = &base.kind {
                            let iv = match self.eval_expr(idx, env)? {
                                ComptimeVal::Int(k) if k >= 0 => k as usize,
                                _ => {
                                    self.diags.push(Diagnostic::error(
                                        "CMP005",
                                        "negative or non-integer index in comptime assignment",
                                        *span,
                                        "index must be >= 0",
                                    ));
                                    return None;
                                }
                            };
                            let Some(ComptimeVal::Array(arr)) = env.get(n) else {
                                return self.cannot("an assignment to an element of something that is not a local array", target.span);
                            };
                            let Some(cur) = arr.get(iv).cloned() else {
                                self.diags.push(Diagnostic::error(
                                    "CMP005",
                                    format!("comptime array index {} out of bounds (len {})", iv, arr.len()),
                                    *span,
                                    "index out of bounds",
                                ));
                                return None;
                            };
                            let v = self.assigned(*op, cur, rhs, ty, *span)?;
                            if let Some(ComptimeVal::Array(arr)) = env.get_mut(n) {
                                arr[iv] = v;
                            }
                        } else {
                            return self.cannot("an assignment to an element of an expression", target.span);
                        }
                    } else {
                        return self.cannot("an assignment to a field", target.span);
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let cv = matches!(self.eval_expr(cond, env)?, ComptimeVal::Bool(true));
                    if cv {
                        let (_, flow) = self.eval_block(then_blk, env)?;
                        if !matches!(flow, Flow::None) {
                            return Some((ComptimeVal::Void, flow));
                        }
                    } else if let Some(eb) = else_blk {
                        let (_, flow) = self.eval_block(eb, env)?;
                        if !matches!(flow, Flow::None) {
                            return Some((ComptimeVal::Void, flow));
                        }
                    }
                }
                Stmt::While { cond, body, span, .. } => {
                    while matches!(self.eval_expr(cond, env)?, ComptimeVal::Bool(true)) {
                        if !self.tick(*span) {
                            return None;
                        }
                        let (_, flow) = self.eval_block(body, env)?;
                        match flow {
                            Flow::None | Flow::Continue => {}
                            Flow::Break => break,
                            Flow::Return(rv) => return Some((ComptimeVal::Void, Flow::Return(rv))),
                        }
                    }
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    inclusive,
                    body,
                    span,
                    ..
                } => {
                    let s = match self.eval_expr(start, env)? {
                        ComptimeVal::Int(n) => n,
                        _ => return None,
                    };
                    let e = match self.eval_expr(end, env)? {
                        ComptimeVal::Int(n) => n,
                        _ => return None,
                    };
                    let mut i = s;
                    let ty = self.type_of(start).or_else(|| self.type_of(end));
                    let types = self.local_types.len();
                    let before = env.remove(var);
                    self.local_types.push((var.clone(), ty));
                    let mut left = Some(Flow::None);
                    while if *inclusive { i <= e } else { i < e } {
                        env.insert(var.clone(), ComptimeVal::Int(i));
                        left = if self.tick(*span) { self.eval_block(body, env).map(|(_, flow)| flow) } else { None };
                        match left {
                            Some(Flow::None | Flow::Continue) => {}
                            _ => break,
                        }
                        i = i.saturating_add(1);
                    }
                    self.local_types.truncate(types);
                    match before {
                        Some(v) => env.insert(var.clone(), v),
                        None => env.remove(var),
                    };
                    if let Flow::Return(rv) = left? {
                        return Some((ComptimeVal::Void, Flow::Return(rv)));
                    }
                }
                Stmt::Ret { value, .. } => {
                    let rv = if let Some(v) = value {
                        self.eval_expr(v, env)?
                    } else {
                        ComptimeVal::Void
                    };
                    return Some((ComptimeVal::Void, Flow::Return(rv)));
                }
                Stmt::Break(_) => return Some((ComptimeVal::Void, Flow::Break)),
                Stmt::Cont(_) => return Some((ComptimeVal::Void, Flow::Continue)),
                Stmt::Expr(e) => {
                    self.eval_expr(e, env)?;
                }
            }
        }
        let val = if let Some(tail) = &blk.tail {
            self.eval_expr(tail, env)?
        } else {
            ComptimeVal::Void
        };
        Some((val, Flow::None))
    }

    /// The new value of `a op= b`, of the type of `a`.
    fn assigned(&mut self, op: AssignOp, cur: ComptimeVal, rhs: ComptimeVal, ty: Option<TypeExpr>, span: Span) -> Option<ComptimeVal> {
        let v = match (op.bin(), &cur, &rhs) {
            (None, ..) => rhs,
            (Some(b), ComptimeVal::Int(x), ComptimeVal::Int(k)) if b.is_shift() => self.shift(b == BinOp::Shr, *x, *k, ty.clone(), span)?,
            (Some(b), ..) => self.eval_binop(b, cur, rhs, span)?,
        };
        match ty {
            Some(t) => self.fit(v, &t, span),
            None => Some(v),
        }
    }

    fn cannot<T>(&mut self, what: &str, span: Span) -> Option<T> {
        self.diags.push(Diagnostic::error(
            "CMP001",
            format!("{} cannot run at compile time", what),
            span,
            "comptime code changes its own locals and the elements of local arrays only",
        ));
        None
    }

    fn eval_expr(
        &mut self,
        expr: &Expr,
        env: &mut HashMap<String, ComptimeVal>,
    ) -> Option<ComptimeVal> {
        if !self.tick(expr.span) {
            return None;
        }
        match &expr.kind {
            ExprKind::Int(n) => Some(ComptimeVal::Int(*n)),
            ExprKind::Float(f) => Some(ComptimeVal::Float(*f)),
            ExprKind::Bool(b) => Some(ComptimeVal::Bool(*b)),
            ExprKind::Str(s) => {
                if !self.charge_alloc(s.len() + 24, expr.span) {
                    return None;
                }
                Some(ComptimeVal::Str(s.clone()))
            }
            ExprKind::Ident(n) => {
                if let Some(v) = env.get(n) {
                    Some(v.clone())
                } else if let Some(v) = self.consts.get(n) {
                    Some(v.clone())
                } else if self.evaluating_consts.contains(n) {
                    self.diags.push(Diagnostic::error(
                        "CMP003",
                        format!("cyclic compile-time constant reference `{}`", n),
                        expr.span,
                        "break the constant cycle",
                    ));
                    None
                } else {
                    self.diags.push(Diagnostic::error(
                        "CMP001",
                        format!("unknown or runtime-only identifier `{}` inside comptime", n),
                        expr.span,
                        "only comptime constants and pure locals are allowed in comptime",
                    ));
                    None
                }
            }
            ExprKind::Unary(op, inner) => {
                let v = self.eval_expr(inner, env)?;
                match (op, v) {
                    (UnOp::Neg, ComptimeVal::Int(n)) => self.int(-n, "-", expr.span),
                    (UnOp::Neg, ComptimeVal::Float(f)) => Some(ComptimeVal::Float(-f)),
                    (UnOp::Not, ComptimeVal::Bool(b)) => Some(ComptimeVal::Bool(!b)),
                    _ => None,
                }
            }
            ExprKind::Binary(op, l, r) => {
                let lv = self.eval_expr(l, env)?;
                // The right side of `&&` and `||` may not run, and may be an error if it does.
                match (op, &lv) {
                    (BinOp::And, ComptimeVal::Bool(false)) => return Some(ComptimeVal::Bool(false)),
                    (BinOp::Or, ComptimeVal::Bool(true)) => return Some(ComptimeVal::Bool(true)),
                    _ => {}
                }
                let rv = self.eval_expr(r, env)?;
                match (&lv, &rv) {
                    (ComptimeVal::Int(x), ComptimeVal::Int(k)) if op.is_shift() => {
                        let ty = self.type_of(l);
                        self.shift(*op == BinOp::Shr, *x, *k, ty, expr.span)
                    }
                    _ => self.eval_binop(*op, lv, rv, expr.span),
                }
            }
            ExprKind::Cast(inner, ty) => {
                let v = self.eval_expr(inner, env)?;
                match (v, ty) {
                    (ComptimeVal::Int(n), TypeExpr::Named(t, _)) if t == "f32" || t == "f64" => {
                        Some(ComptimeVal::Float(n as f64))
                    }
                    // `as` has the run-time meaning: integers wrap, floats truncate and saturate.
                    (ComptimeVal::Int(n), ty) => match int_type_range(ty) {
                        Some((lo, hi)) => Some(ComptimeVal::Int((n - lo).rem_euclid(hi - lo + 1) + lo)),
                        None => Some(ComptimeVal::Int(n)),
                    },
                    (ComptimeVal::Float(f), TypeExpr::Named(t, _)) if t == "f32" => {
                        Some(ComptimeVal::Float(f64::from(f as f32)))
                    }
                    (ComptimeVal::Float(f), ty) => match int_type_range(ty) {
                        Some((lo, hi)) => Some(ComptimeVal::Int((f as i128).clamp(lo, hi))),
                        None => Some(ComptimeVal::Float(f)),
                    },
                    (other, _) => Some(other),
                }
            }
            ExprKind::ArrayLit(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    let v = self.eval_expr(e, env)?;
                    if !self.charge_alloc(v.byte_cost(), expr.span) {
                        return None;
                    }
                    out.push(v);
                }
                Some(ComptimeVal::Array(out))
            }
            ExprKind::StructLit { name, fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, fe) in fields {
                    let v = self.eval_expr(fe, env)?;
                    map.insert(k.clone(), v);
                }
                Some(ComptimeVal::Struct {
                    name: name.clone(),
                    fields: map,
                })
            }
            ExprKind::Index(base, idx) => {
                let bv = self.eval_expr(base, env)?;
                let iv = self.eval_expr(idx, env)?;
                if let (ComptimeVal::Array(arr), ComptimeVal::Int(i)) = (bv, iv) {
                    if i < 0 || (i as usize) >= arr.len() {
                        self.diags.push(Diagnostic::error(
                            "CMP005",
                            format!("comptime array index {} out of bounds (len {})", i, arr.len()),
                            expr.span,
                            "index out of bounds",
                        ));
                        return None;
                    }
                    Some(arr[i as usize].clone())
                } else {
                    None
                }
            }
            ExprKind::Field(base, field) => {
                let bv = self.eval_expr(base, env)?;
                match bv {
                    ComptimeVal::Array(arr) if field == "len" => Some(ComptimeVal::Int(arr.len() as i128)),
                    ComptimeVal::Str(s) if field == "len" => Some(ComptimeVal::Int(s.len() as i128)),
                    ComptimeVal::Struct { fields, .. } => fields.get(field).cloned(),
                    _ => None,
                }
            }
            ExprKind::IfExpr {
                cond,
                then_blk,
                else_blk,
            } => {
                let cv = matches!(self.eval_expr(cond, env)?, ComptimeVal::Bool(true));
                self.eval_inner_block(if cv { then_blk } else { else_blk }, env)
            }
            ExprKind::Comptime(blk) | ExprKind::Block(blk) => self.eval_inner_block(blk, env),
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(fn_name) = &callee.kind else {
                    self.diags.push(Diagnostic::error(
                        "CMP001",
                        "indirect call is forbidden inside pure comptime",
                        expr.span,
                        "only pure `comptime fn` calls are allowed",
                    ));
                    return None;
                };
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_expr(&a.expr, env)?);
                }
                match fn_name.as_str() {
                    "comptime_assert" | "assert" => {
                        let ok = matches!(eval_args.first(), Some(ComptimeVal::Bool(true)));
                        if !ok {
                            let msg = match eval_args.get(1) {
                                Some(ComptimeVal::Str(s)) => s.clone(),
                                _ => "comptime_assert condition evaluated to false".to_string(),
                            };
                            self.diags.push(Diagnostic::error(
                                "CMP004",
                                format!("compile-time assertion failed: {}", msg),
                                expr.span,
                                "assertion evaluated false at compile time",
                            ));
                            return None;
                        }
                        return Some(ComptimeVal::Void);
                    }
                    "size_of" | "sizeof" => {
                        if let Some(ComptimeVal::Str(ty_name)) = eval_args.first() {
                            let (sz, _) = type_size_align_by_name(ty_name);
                            return Some(ComptimeVal::Int(sz as i128));
                        }
                        return Some(ComptimeVal::Int(8));
                    }
                    "align_of" | "alignof" => {
                        if let Some(ComptimeVal::Str(ty_name)) = eval_args.first() {
                            let (_, al) = type_size_align_by_name(ty_name);
                            return Some(ComptimeVal::Int(al as i128));
                        }
                        return Some(ComptimeVal::Int(8));
                    }
                    name if !self.comptime_fns.contains_key(name) && shift_builtin(name).is_some() => {
                        let (bits, right) = shift_builtin(name)?;
                        let [ComptimeVal::Int(x), ComptimeVal::Int(k)] = eval_args.as_slice() else {
                            return None;
                        };
                        if !(0..i128::from(bits)).contains(k) {
                            self.diags.push(Diagnostic::error(
                                "CMP005",
                                format!("shift amount {} is not in 0..{} in comptime `{}`", k, bits, name),
                                expr.span,
                                "the same call traps at run time",
                            ));
                            return None;
                        }
                        let ty = &name[4..];
                        let x = *x;
                        self.fit(ComptimeVal::Int(x), &TypeExpr::Named(ty.to_string(), Vec::new()), expr.span)?;
                        let r = match (right, ty) {
                            (true, _) => x >> k,
                            (false, "u32") => i128::from((x as u32) << k),
                            (false, "i32") => i128::from((x as i32) << k),
                            (false, "u64") => i128::from((x as u64) << k),
                            (false, _) => i128::from((x as i64) << k),
                        };
                        return Some(ComptimeVal::Int(r));
                    }
                    "min_i64" => {
                        if let (Some(ComptimeVal::Int(a)), Some(ComptimeVal::Int(b))) =
                            (eval_args.first(), eval_args.get(1))
                        {
                            return Some(ComptimeVal::Int((*a).min(*b)));
                        }
                        return None;
                    }
                    "max_i64" => {
                        if let (Some(ComptimeVal::Int(a)), Some(ComptimeVal::Int(b))) =
                            (eval_args.first(), eval_args.get(1))
                        {
                            return Some(ComptimeVal::Int((*a).max(*b)));
                        }
                        return None;
                    }
                    _ => {}
                }
                let Some(fdecl) = self.comptime_fns.get(fn_name).copied() else {
                    self.diags.push(Diagnostic::error(
                        "CMP001",
                        format!("cannot call non-comptime function `{}` inside comptime", fn_name),
                        expr.span,
                        "mark the callee `comptime fn` to allow pure compile-time execution",
                    ));
                    return None;
                };
                if self.call_depth >= MAX_CALL_DEPTH {
                    self.diags.push(Diagnostic::error(
                        "CMP003",
                        format!("comptime recursion depth exceeded {} in `{}`", MAX_CALL_DEPTH, fn_name),
                        expr.span,
                        "reduce compile-time recursion depth",
                    ));
                    return None;
                }
                self.call_depth += 1;
                let mut fn_env = HashMap::new();
                let outer = std::mem::take(&mut self.local_types);
                for (p, v) in fdecl.sig.params.iter().zip(eval_args.into_iter()) {
                    let v = self.fit(v, &p.ty, expr.span)?;
                    fn_env.insert(p.name.clone(), v);
                    self.local_types.push((p.name.clone(), Some(p.ty.clone())));
                }
                let res = self.eval_block_value(&fdecl.body, &mut fn_env);
                self.local_types = outer;
                self.call_depth -= 1;
                self.fit(res?, &fdecl.sig.ret, expr.span)
            }
            _ => {
                self.diags.push(Diagnostic::error(
                    "CMP001",
                    "impure or unsupported runtime expression inside pure comptime",
                    expr.span,
                    "comptime blocks must be pure deterministic computations",
                ));
                None
            }
        }
    }

    fn eval_binop(
        &mut self,
        op: BinOp,
        l: ComptimeVal,
        r: ComptimeVal,
        span: Span,
    ) -> Option<ComptimeVal> {
        match (l, r) {
            (ComptimeVal::Int(a), ComptimeVal::Int(b)) => match op {
                BinOp::Add => self.int(a.checked_add(b).unwrap_or(i128::MAX), "+", span),
                BinOp::Sub => self.int(a.checked_sub(b).unwrap_or(i128::MAX), "-", span),
                BinOp::Mul => self.int(a.checked_mul(b).unwrap_or(i128::MAX), "*", span),
                BinOp::Div => {
                    if b == 0 {
                        self.diags.push(Diagnostic::error("CMP005", "division by zero in comptime", span, "div by zero"));
                        None
                    } else {
                        self.int(a / b, "/", span)
                    }
                }
                BinOp::Mod => {
                    if b == 0 {
                        self.diags.push(Diagnostic::error("CMP005", "modulo by zero in comptime", span, "mod by zero"));
                        None
                    } else {
                        Some(ComptimeVal::Int(a % b))
                    }
                }
                BinOp::BitAnd => Some(ComptimeVal::Int(a & b)),
                BinOp::BitOr => Some(ComptimeVal::Int(a | b)),
                BinOp::BitXor => Some(ComptimeVal::Int(a ^ b)),
                BinOp::Eq => Some(ComptimeVal::Bool(a == b)),
                BinOp::Ne => Some(ComptimeVal::Bool(a != b)),
                BinOp::Lt => Some(ComptimeVal::Bool(a < b)),
                BinOp::Le => Some(ComptimeVal::Bool(a <= b)),
                BinOp::Gt => Some(ComptimeVal::Bool(a > b)),
                BinOp::Ge => Some(ComptimeVal::Bool(a >= b)),
                _ => None,
            },
            (ComptimeVal::Float(a), ComptimeVal::Float(b)) => match op {
                BinOp::Add => Some(ComptimeVal::Float(a + b)),
                BinOp::Sub => Some(ComptimeVal::Float(a - b)),
                BinOp::Mul => Some(ComptimeVal::Float(a * b)),
                BinOp::Div => Some(ComptimeVal::Float(a / b)),
                BinOp::Eq => Some(ComptimeVal::Bool(a == b)),
                BinOp::Ne => Some(ComptimeVal::Bool(a != b)),
                BinOp::Lt => Some(ComptimeVal::Bool(a < b)),
                BinOp::Le => Some(ComptimeVal::Bool(a <= b)),
                BinOp::Gt => Some(ComptimeVal::Bool(a > b)),
                BinOp::Ge => Some(ComptimeVal::Bool(a >= b)),
                _ => None,
            },
            (ComptimeVal::Bool(a), ComptimeVal::Bool(b)) => match op {
                BinOp::And => Some(ComptimeVal::Bool(a && b)),
                BinOp::Or => Some(ComptimeVal::Bool(a || b)),
                BinOp::Eq => Some(ComptimeVal::Bool(a == b)),
                BinOp::Ne => Some(ComptimeVal::Bool(a != b)),
                _ => None,
            },
            (ComptimeVal::Str(a), ComptimeVal::Str(b)) => match op {
                BinOp::Add => {
                    if !self.charge_alloc(a.len() + b.len() + 24, span) {
                        return None;
                    }
                    Some(ComptimeVal::Str(format!("{}{}", a, b)))
                }
                BinOp::Eq => Some(ComptimeVal::Bool(a == b)),
                BinOp::Ne => Some(ComptimeVal::Bool(a != b)),
                _ => None,
            },
            _ => None,
        }
    }
}
