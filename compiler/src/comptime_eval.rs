//! Runs `comptime` code and works out the values of constants, before anything else looks at the program.
//!
//! The rule is that code gives the same value here as at run time: the type checker says which number type
//! every expression has, an integer result that does not fit it is an error, and `f32` rounds like `f32`.
//! Functions whose result differs between platforms (`sin`, `pow`, ..) are not available for that reason.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, plain_range, walk_block};
use crate::builtins::VECTORS;
use crate::check::type_size_align_by_name;
use crate::lane_sums::{LANES, lane_sums};
use crate::parser::taken_from;
use crate::span::{Diagnostic, Span};
use crate::typeck::{Ty, TypeInfo, check_types};

const DEFAULT_FUEL: u64 = 100_000;
const MAX_FUEL_CEILING: u64 = 10_000_000;
const MAX_CALL_DEPTH: u32 = 128;
const MAX_ALLOC_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum ComptimeVal {
    /// Always between `i64::MIN` and `u64::MAX`; see `EvalCtx::int`.
    Int(i128),
    /// A value of type `f32` is one that `f32` can hold.
    Float(f64),
    Bool(bool),
    Str(String),
    Array(Vec<ComptimeVal>),
    Struct {
        name: String,
        fields: BTreeMap<String, ComptimeVal>,
    },
    /// `Vec3`, `F32x4` and the like.
    Vector { name: &'static str, lanes: Vec<ComptimeVal> },
    Void,
}

/// Infinity and NaN have no literal: they become `f32::INFINITY` where the type is known, else `1.0 / 0.0`.
fn float_expr(v: f64, span: Span, ty: Option<&Ty>) -> ExprKind {
    if v.is_finite() {
        // The shortest number that reads back as the same `f32`.
        let short = |v: f64| (v as f32).to_string().parse().unwrap_or(v);
        return ExprKind::Float(if ty == Some(&Ty::Float("f32")) { short(v) } else { v });
    }
    match ty {
        Some(Ty::Float(n)) => {
            let name = if v.is_nan() { "NAN" } else if v > 0.0 { "INFINITY" } else { "NEG_INFINITY" };
            ExprKind::Path(vec![n.to_string(), name.to_string()])
        }
        _ => {
            let num = |x: f64| Box::new(Expr { kind: ExprKind::Float(x), span });
            let over = if v.is_nan() { 0.0 } else { v.signum() };
            ExprKind::Binary(BinOp::Div, num(over), num(0.0))
        }
    }
}

/// `vec3(a, b, c)`, `F32x4::new(a, b, c, d)`, `F32x4::splat(a)`.
fn vector_of(callee: &Expr, vals: &[ComptimeVal]) -> Option<ComptimeVal> {
    let (name, lanes) = match &callee.kind {
        ExprKind::Ident(f) => (["Vec2", "Vec3", "Vec4"].into_iter().find(|v| v.to_lowercase() == *f)?, vals.to_vec()),
        ExprKind::Path(p) => {
            let v = VECTORS.iter().find(|v| simd_type(&p[0]) == Some(v.name) && v.lane != "bool")?;
            match (p[1].as_str(), vals) {
                ("new", _) => (v.name, vals.to_vec()),
                ("splat", [x]) => (v.name, vec![x.clone(); 16 / type_size_align_by_name(v.lane).0]),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(ComptimeVal::Vector { name, lanes })
}

impl ComptimeVal {
    fn byte_cost(&self) -> usize {
        match self {
            ComptimeVal::Str(s) => s.len() + 24,
            ComptimeVal::Array(vs) | ComptimeVal::Vector { lanes: vs, .. } => 24 + vs.iter().map(|v| v.byte_cost()).sum::<usize>(),
            ComptimeVal::Struct { fields, .. } => {
                32 + fields.values().map(|v| v.byte_cost()).sum::<usize>()
            }
            _ => 8,
        }
    }

    /// The value as source code. `ty` is the type the checker found for it.
    fn to_expr(&self, span: Span, ty: Option<&Ty>) -> Expr {
        let kind = match self {
            ComptimeVal::Int(n) => ExprKind::Int(*n),
            ComptimeVal::Float(f) => float_expr(*f, span, ty),
            ComptimeVal::Bool(b) => ExprKind::Bool(*b),
            ComptimeVal::Str(s) => ExprKind::Str(s.clone()),
            ComptimeVal::Array(elems) => {
                let elem = match ty {
                    Some(Ty::Slice(t) | Ty::Vec(t) | Ty::Array(t, _)) => Some(t.as_ref()),
                    _ => None,
                };
                ExprKind::ArrayLit(elems.iter().map(|e| e.to_expr(span, elem)).collect())
            }
            ComptimeVal::Vector { name, lanes } => {
                let simd = VECTORS.iter().find(|v| v.name == *name);
                let f32_lanes = simd.is_none_or(|v| v.lane == "f32");
                let lane = f32_lanes.then_some(Ty::Float("f32"));
                let callee = match simd {
                    Some(_) => ExprKind::Path(vec![name.to_string(), "new".to_string()]),
                    None => ExprKind::Ident(name.to_lowercase()),
                };
                let args = lanes.iter().map(|x| CallArg { mode: ParamMode::Read, expr: x.to_expr(span, lane.as_ref()) }).collect();
                ExprKind::Call { callee: Box::new(Expr { kind: callee, span }), args }
            }
            ComptimeVal::Struct { name, fields } => ExprKind::StructLit {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_expr(span, None)))
                    .collect(),
                rest: None,
            },
            ComptimeVal::Void => ExprKind::Block(Block { stmts: Vec::new(), tail: None, span }),
        };
        Expr { kind, span }
    }

    /// `to_expr` for the middle of a function, where nothing else may say that the number is a `u8`.
    fn to_typed_expr(&self, span: Span, ty: Option<&Ty>) -> Expr {
        let mut e = self.to_expr(span, ty);
        let (number, ty) = match (&mut e.kind, ty) {
            (ExprKind::ArrayLit(es), Some(Ty::Vec(t) | Ty::Array(t, _))) if !es.is_empty() => (&mut es[0], t.as_ref()),
            (_, Some(t)) => (&mut e, t),
            _ => return e,
        };
        if let Ty::Int(n) | Ty::Float(n) = ty {
            let bare = Expr { kind: ExprKind::Bool(false), span };
            let was = std::mem::replace(number, bare);
            number.kind = ExprKind::Cast(Box::new(was), TypeExpr::Named(n.to_string(), Vec::new()));
        }
        e
    }
}

/// The values an integer type can hold. `usize` counts as 64-bit here: comptime does not know the
/// target, and a value too large for a 32-bit one is rejected when that target is built.
pub fn int_type_range(name: &str) -> Option<(i128, i128)> {
    let (bits, signed) = match name {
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

fn range_of(ty: Option<&Ty>) -> Option<(i128, i128)> {
    if let Some(Ty::Int(n)) = ty { int_type_range(n) } else { None }
}

/// `v` as a value of the type: only an `f32` has fewer of them than there are here.
fn rounded(v: ComptimeVal, ty: Option<&Ty>) -> ComptimeVal {
    match (v, ty) {
        (ComptimeVal::Float(f), Some(Ty::Float("f32"))) => ComptimeVal::Float(f64::from(f as f32)),
        (v, _) => v,
    }
}

/// `u8::MAX`, `f32::EPSILON`, ..
fn number_constant(segs: &[String]) -> Option<ComptimeVal> {
    let [ty, name] = segs else { return None };
    if let Some((lo, hi)) = int_type_range(ty) {
        // The limits of `usize` depend on the target.
        return match name.as_str() {
            _ if ty.ends_with("size") => None,
            "MIN" => Some(ComptimeVal::Int(lo)),
            "MAX" => Some(ComptimeVal::Int(hi)),
            _ => None,
        };
    }
    let (f32s, f64s) = match name.as_str() {
        "MIN" => (f32::MIN, f64::MIN),
        "MAX" => (f32::MAX, f64::MAX),
        "MIN_POSITIVE" => (f32::MIN_POSITIVE, f64::MIN_POSITIVE),
        "EPSILON" => (f32::EPSILON, f64::EPSILON),
        "INFINITY" => (f32::INFINITY, f64::INFINITY),
        "NEG_INFINITY" => (f32::NEG_INFINITY, f64::NEG_INFINITY),
        "NAN" => (f32::NAN, f64::NAN),
        _ => return None,
    };
    match ty.as_str() {
        "f32" => Some(ComptimeVal::Float(f64::from(f32s))),
        "f64" => Some(ComptimeVal::Float(f64s)),
        _ => None,
    }
}

/// The functions and methods on numbers that every platform computes in the same way, by the name of the
/// method. A single operation on `f32`s can be done in `f64` and rounded once more without a difference.
fn number_function(name: &str, args: &[ComptimeVal]) -> Option<ComptimeVal> {
    use ComptimeVal::{Float, Int};
    Some(match (name, args) {
        ("min", [Int(a), Int(b)]) => Int(*a.min(b)),
        ("max", [Int(a), Int(b)]) => Int(*a.max(b)),
        ("clamp", [Int(x), Int(lo), Int(hi)]) if lo <= hi => Int(*x.clamp(lo, hi)),
        ("abs", [Float(x)]) => Float(x.abs()),
        ("floor", [Float(x)]) => Float(x.floor()),
        ("ceil", [Float(x)]) => Float(x.ceil()),
        ("round", [Float(x)]) => Float(x.round()),
        ("trunc", [Float(x)]) => Float(x.trunc()),
        ("sqrt", [Float(x)]) => Float(x.sqrt()),
        _ => return None,
    })
}

/// The runtime functions of `number_function`: `sqrt_f32(x)`.
fn number_builtin(name: &str, args: &[ComptimeVal]) -> Option<ComptimeVal> {
    use ComptimeVal::{Float, Int};
    let (op, ty) = name.rsplit_once('_')?;
    if !crate::builtins::is_number_type(ty) {
        return None;
    }
    // As the runtime has them: a NaN is never smaller or larger.
    Some(match (op, args) {
        ("min", [Float(a), Float(b)]) => Float(if a < b { *a } else { *b }),
        ("max", [Float(a), Float(b)]) => Float(if a > b { *a } else { *b }),
        ("clamp", [Float(x), Float(lo), Float(hi)]) => Float(if x < lo { *lo } else if x > hi { *hi } else { *x }),
        ("clamp", [Int(x), Int(lo), Int(hi)]) => Int(if x < lo { *lo } else if x > hi { *hi } else { *x }),
        ("fract", [Float(x)]) => Float(x - x.floor()),
        _ => number_function(op, args)?,
    })
}

/// How a block ends.
enum Flow {
    Next,
    Return(ComptimeVal),
    Break,
    Continue,
}

type Env = HashMap<String, ComptimeVal>;

/// One step from a value to a part of it: `.x` or `[3]`.
enum Step {
    Field(String),
    At(i128),
}

struct EvalCtx<'a> {
    comptime_fns: HashMap<&'a str, &'a FnDecl>,
    decls: HashMap<&'a str, &'a ConstDecl>,
    /// The functions of the program that `comptime` code cannot call.
    runtime_fns: HashSet<&'a str>,
    /// The constants looked at so far.
    consts: HashMap<&'a str, ComptimeVal>,
    /// The ones with an error, which is reported.
    failed: HashSet<&'a str>,
    /// The ones whose value only rustc can tell, such as `f32::from_bits(1)`.
    only_rustc: HashSet<&'a str>,
    /// The ones whose value needs the one looked at now.
    evaluating: HashSet<&'a str>,
    /// Function-local constants currently in scope.
    local_consts: HashMap<String, ComptimeVal>,
    local_only_rustc: HashSet<String>,
    local_failed: HashSet<String>,
    types: &'a TypeInfo,
    /// The function or constant the current code stands in, as `types` calls it.
    owner: &'a str,
    /// What the type parameters of the current function stand for.
    bound: Vec<(String, Ty)>,
    fuel: u64,
    fuel_limit: u64,
    call_depth: u32,
    alloc_bytes: usize,
    diags: &'a mut Vec<Diagnostic>,
    /// A function with a type error is needed, so there is no value, and the error is reported there.
    gave_up: bool,
    /// `ret`, `break` or `cont` inside a value (`let x = if c { ret 1; } else { 2 };`): the value is
    /// given up, and the block around it goes on with this.
    leaving: Option<Flow>,
}

struct HasComptime(bool);

impl Visit for HasComptime {
    fn stmt(&mut self, st: &Stmt) -> bool {
        self.0 |= matches!(st, Stmt::Const(_));
        !self.0
    }
    fn expr(&mut self, e: &Expr) -> bool {
        self.0 |= matches!(e.kind, ExprKind::Comptime(_));
        !self.0
    }
}

fn runs_comptime(prog: &Program) -> bool {
    let mut has = HasComptime(false);
    for item in &prog.items {
        match item {
            Item::Const(_) => return true,
            Item::Fn(f) => walk_block(&mut has, &f.body),
            Item::Test(t) => walk_block(&mut has, &t.body),
            _ => {}
        }
    }
    has.0
}

/// Pure, sandboxed, fuel-bounded compile-time evaluator (zero I/O, zero OS handles).
/// Folds every `comptime { ... }` block and evaluable `const` into typed AST literals
/// so both Rust and WGSL backends consume compile-time constants and lookup tables directly.
/// Code with a type error stays as it is, for the type checker to report.
pub fn evaluate_program(prog: &mut Program, diags: &mut Vec<Diagnostic>) {
    if !runs_comptime(prog) {
        return;
    }
    let source = prog.clone();
    let types = check_types(&source);
    let owners: Vec<String> = source.items.iter().map(owner_name).collect();
    let mut ctx = EvalCtx {
        comptime_fns: HashMap::new(),
        decls: HashMap::new(),
        runtime_fns: HashSet::new(),
        consts: HashMap::new(),
        failed: HashSet::new(),
        only_rustc: HashSet::new(),
        evaluating: HashSet::new(),
        local_consts: HashMap::new(),
        local_only_rustc: HashSet::new(),
        local_failed: HashSet::new(),
        types: &types,
        owner: "",
        bound: Vec::new(),
        fuel: DEFAULT_FUEL,
        fuel_limit: DEFAULT_FUEL,
        call_depth: 0,
        alloc_bytes: 0,
        diags,
        gave_up: false,
        leaving: None,
    };
    for item in &source.items {
        match item {
            Item::Fn(f) if f.sig.is_comptime => drop(ctx.comptime_fns.insert(&f.sig.name, f)),
            Item::Fn(f) => drop(ctx.runtime_fns.insert(&f.sig.name)),
            Item::Const(c) => drop(ctx.decls.insert(&c.name, c)),
            _ => {}
        }
    }

    for (item, owner) in prog.items.iter_mut().zip(&owners) {
        if types.with_errors.contains(owner) {
            continue;
        }
        ctx.owner = owner;
        match item {
            Item::Const(c) => {
                ctx.look_up(&c.name);
                if let Some(v) = ctx.consts.get(c.name.as_str()) {
                    let ty = types.type_at(owner, c.value.span);
                    c.value = v.to_expr(c.value.span, ty);
                }
            }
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

fn fold_block(blk: &mut Block, ctx: &mut EvalCtx<'_>, fuel_budget: u64) {
    let saved_consts = ctx.local_consts.clone();
    let saved_rustc = ctx.local_only_rustc.clone();
    let saved_failed = ctx.local_failed.clone();
    for st in &mut blk.stmts {
        match st {
            Stmt::Const(c) => {
                if ctx.has_value(&c.value) {
                    let ty = ctx.types.type_at(ctx.owner, c.value.span);
                    match ctx.value_of(&c.value, fuel_budget) {
                        Some(v) => {
                            c.value = v.to_expr(c.value.span, ty);
                            ctx.local_consts.insert(c.name.clone(), v);
                        }
                        None => {
                            ctx.local_failed.insert(c.name.clone());
                        }
                    }
                } else {
                    ctx.local_only_rustc.insert(c.name.clone());
                }
            }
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
    ctx.local_consts = saved_consts;
    ctx.local_only_rustc = saved_rustc;
    ctx.local_failed = saved_failed;
}

fn fold_expr(expr: &mut Expr, ctx: &mut EvalCtx<'_>, fuel_budget: u64) {
    if matches!(expr.kind, ExprKind::Comptime(_)) {
        if let Some(val) = ctx.value_of(expr, fuel_budget) {
            *expr = val.to_typed_expr(expr.span, ctx.types.type_at(ctx.owner, expr.span));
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
        ExprKind::IndexOr { base, key, default } => {
            fold_expr(base, ctx, fuel_budget);
            fold_expr(key, ctx, fuel_budget);
            fold_expr(default, ctx, fuel_budget);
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
        ExprKind::Repeat(x, _) => fold_expr(x, ctx, fuel_budget),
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
            for e in arms.iter_mut().flat_map(|a| a.exprs_mut()) {
                fold_expr(e, ctx, fuel_budget);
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

/// The type checker stores the types of a function, test or constant under this name.
fn owner_name(item: &Item) -> String {
    match item {
        Item::Fn(f) => f.sig.name.clone(),
        Item::Const(c) => c.name.clone(),
        Item::Test(t) => format!("test {}", t.name),
        _ => String::new(),
    }
}

impl<'a> EvalCtx<'a> {
    /// The type the checker found for an expression. `None` if it does not know it either.
    fn ty(&self, e: &Expr) -> Option<Ty> {
        let t = self.types.type_at(self.owner, e.span)?;
        Some(self.resolved(t))
    }

    fn resolved(&self, t: &Ty) -> Ty {
        match t {
            Ty::Param(n) => self.bound.iter().find(|(p, _)| p == n).map_or(Ty::Unknown, |(_, t)| t.clone()),
            Ty::Vec(t) => Ty::Vec(Box::new(self.resolved(t))),
            Ty::Slice(t) => Ty::Slice(Box::new(self.resolved(t))),
            _ => t.clone(),
        }
    }

    /// Runs a whole piece of compile-time code. Without a value there is always a report.
    fn value_of(&mut self, e: &Expr, fuel: u64) -> Option<ComptimeVal> {
        self.fuel = fuel;
        self.fuel_limit = fuel;
        self.call_depth = 0;
        self.alloc_bytes = 0;
        self.gave_up = false;
        self.leaving = None;
        let before = self.diags.len();
        let v = self.eval_expr(e, &mut Env::new());
        if v.is_none() && self.diags.len() == before && !self.gave_up {
            return self.cannot("this code", e.span);
        }
        v
    }

    /// Works out the value of a constant for `consts`, at its first use.
    fn look_up(&mut self, name: &str) {
        let Some(c) = self.decls.get(name).copied() else { return };
        let done = self.consts.contains_key(name) || self.only_rustc.contains(name) || self.failed.contains(name);
        if done || self.types.with_errors.contains(name) || !self.evaluating.insert(&c.name) {
            return;
        }
        let outer = (self.owner, self.fuel, self.fuel_limit, self.call_depth, self.alloc_bytes, self.gave_up);
        let saved_locals = (
            std::mem::take(&mut self.local_consts),
            std::mem::take(&mut self.local_only_rustc),
            std::mem::take(&mut self.local_failed),
        );
        self.owner = &c.name;
        let bound = std::mem::take(&mut self.bound);
        if self.has_value(&c.value) {
            match self.value_of(&c.value, DEFAULT_FUEL) {
                Some(v) => drop(self.consts.insert(&c.name, v)),
                None => drop(self.failed.insert(&c.name)),
            }
        } else {
            self.only_rustc.insert(&c.name);
        }
        self.bound = bound;
        (self.local_consts, self.local_only_rustc, self.local_failed) = saved_locals;
        (self.owner, self.fuel, self.fuel_limit, self.call_depth, self.alloc_bytes, self.gave_up) = outer;
        self.evaluating.remove(name);
    }

    /// False for what only rustc can work out, such as `f32::from_bits(1)`.
    fn has_value(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Comptime(_) => true,
            ExprKind::Ident(n) => {
                if self.local_only_rustc.contains(n) {
                    return false;
                }
                if self.local_consts.contains_key(n) {
                    return true;
                }
                self.look_up(n);
                n != "None" && !self.only_rustc.contains(n.as_str())
            }
            ExprKind::Path(segs) => number_constant(segs).is_some(),
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Repeat(x, _) => self.has_value(x),
            ExprKind::IndexOr { .. } => false,
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => self.has_value(l) && self.has_value(r),
            ExprKind::ArrayLit(es) => es.iter().all(|x| self.has_value(x)),
            // Rust has no text of its own in a constant, so a part of one must be worked out here.
            ExprKind::SliceIndex { base, .. } => self.ty(base) == Some(Ty::Str),
            ExprKind::StructLit { fields, rest, .. } => rest.is_none() && fields.iter().all(|(_, x)| self.has_value(x)),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Path(p) if simd_type(&p[0]).is_some()) => {
                args.iter().all(|a| self.has_value(&a.expr))
            }
            // Methods of integers are `const` in Rust, but for those that `call_method` knows.
            ExprKind::MethodCall { receiver, method, args } => {
                let here = matches!(method.as_str(), "min" | "max" | "clamp" | "abs" | "clone") || method.starts_with("wrapping_");
                let by_rustc = method == "to_bits" || !here && matches!(self.ty(receiver), Some(Ty::Int(_) | Ty::AnyInt));
                !by_rustc && self.has_value(receiver) && args.iter().all(|a| self.has_value(&a.expr))
            }
            ExprKind::Call { callee, args } => {
                matches!(&callee.kind, ExprKind::Ident(n) if !matches!(n.as_str(), "Some" | "Ok" | "Err" | "some" | "ok" | "err" | "embed_bytes" | "embed_text"))
                    && args.iter().all(|a| self.has_value(&a.expr))
            }
            ExprKind::IfExpr { .. } | ExprKind::Block(_) => true,
            _ => false,
        }
    }

    fn fail<T>(&mut self, code: &str, msg: String, span: Span, label: &str) -> Option<T> {
        self.diags.push(Diagnostic::error(code, msg, span, label));
        None
    }

    fn cannot<T>(&mut self, what: &str, span: Span) -> Option<T> {
        let label = "comptime code works with numbers, bools, strings, arrays and structs of them";
        self.fail("CMP001", format!("{} cannot run at compile time", what), span, label)
    }

    fn tick(&mut self, span: Span) -> Option<()> {
        if self.fuel == 0 {
            return self.fail(
                "CMP002",
                "compile-time evaluation exceeded step fuel budget (possible infinite loop)".to_string(),
                span,
                "bound the loop or annotate with `@comptime_fuel(N)` (max 10_000_000)",
            );
        }
        self.fuel -= 1;
        Some(())
    }

    /// An integer result, or an overflow error when its type cannot hold it. Without a known type that
    /// is what neither `i64` nor `u64` can hold.
    fn int(&mut self, v: Option<i128>, op: &str, ty: Option<&Ty>, span: Span) -> Option<ComptimeVal> {
        let (lo, hi) = range_of(ty).unwrap_or((i64::MIN.into(), u64::MAX.into()));
        match v {
            Some(v) if (lo..=hi).contains(&v) => Some(ComptimeVal::Int(v)),
            _ => {
                let of = ty.filter(|t| matches!(t, Ty::Int(_))).map_or(String::new(), |t| format!(" of `{}`", t));
                self.fail("CMP005", format!("integer overflow in comptime `{}`{}", op, of), span, "the same code traps at run time")
            }
        }
    }

    fn charge_alloc(&mut self, bytes: usize, span: Span) -> Option<()> {
        self.alloc_bytes = self.alloc_bytes.saturating_add(bytes);
        if self.alloc_bytes > MAX_ALLOC_BYTES {
            return self.fail(
                "CMP003",
                format!("compile-time evaluation exceeded 16 MiB memory cap ({} bytes)", self.alloc_bytes),
                span,
                "reduce compile-time array/string allocation size",
            );
        }
        Some(())
    }

    /// The value of a function body or a `comptime` block: `ret` gives it as well.
    fn eval_body(&mut self, blk: &Block, env: &mut Env) -> Option<ComptimeVal> {
        match self.eval_block(blk, env)? {
            (_, Flow::Return(v)) | (v, _) => Some(v),
        }
    }

    /// A block inside an expression.
    fn eval_inner_block(&mut self, blk: &Block, env: &mut Env) -> Option<ComptimeVal> {
        match self.eval_block(blk, env)? {
            (val, Flow::Next) => Some(val),
            (_, flow) => {
                self.leaving = Some(flow);
                None
            }
        }
    }

    fn eval_block(&mut self, blk: &Block, env: &mut Env) -> Option<(ComptimeVal, Flow)> {
        let mut hidden = Vec::new();
        let res = self.eval_stmts(blk, env, &mut hidden);
        // The names of the block end here, and the ones they hid come back, however the block was left.
        for (name, before) in hidden.into_iter().rev() {
            set_or_remove(env, name, before);
        }
        res.or_else(|| self.leaving.take().map(|flow| (ComptimeVal::Void, flow)))
    }

    /// `hidden` gets what the names declared here stood for until now.
    fn eval_stmts(
        &mut self,
        blk: &Block,
        env: &mut Env,
        hidden: &mut Vec<(String, Option<ComptimeVal>)>,
    ) -> Option<(ComptimeVal, Flow)> {
        for (i, st) in blk.stmts.iter().enumerate() {
            self.tick(blk.span)?;
            let flow = match st {
                Stmt::GhostBlock { .. } | Stmt::Let { is_ghost: true, .. } => Flow::Next,
                Stmt::Const(c) => {
                    let v = self.eval_expr(&c.value, &mut Env::new())?;
                    hidden.push((c.name.clone(), env.insert(c.name.clone(), v)));
                    Flow::Next
                }
                Stmt::Let { name, value, .. } => {
                    let v = self.eval_expr(value, env)?;
                    hidden.push((name.clone(), env.insert(name.clone(), v)));
                    Flow::Next
                }
                Stmt::Assign { target, op, value, span } => {
                    self.assign(target, *op, value, *span, env)?;
                    Flow::Next
                }
                // At the end of a block an `if` is its value, as in Rust.
                Stmt::If { cond, then_blk, else_blk: Some(e), .. } if blk.tail.is_none() && i + 1 == blk.stmts.len() => {
                    let yes = self.eval_bool(cond, env)?;
                    return self.eval_block(if yes { then_blk } else { e }, env);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    let yes = self.eval_bool(cond, env)?;
                    match if yes { Some(then_blk) } else { else_blk.as_ref() } {
                        Some(b) => self.eval_block(b, env)?.1,
                        None => Flow::Next,
                    }
                }
                Stmt::While { cond, body, span, .. } => {
                    let mut end = Flow::Next;
                    while matches!(end, Flow::Next | Flow::Continue) && self.eval_bool(cond, env)? {
                        self.tick(*span)?;
                        end = self.eval_block(body, env)?.1;
                    }
                    if matches!(end, Flow::Return(_)) { end } else { Flow::Next }
                }
                Stmt::ForRange { lanes, var, start, end, inclusive, body, span, .. } => {
                    let (ComptimeVal::Int(from), ComptimeVal::Int(to)) = (self.eval_expr(start, env)?, self.eval_expr(end, env)?) else {
                        return self.cannot("this loop", *span);
                    };
                    let range = from..to + i128::from(*inclusive);
                    let before = env.remove(var);
                    let left = match lanes {
                        Some(_) => self.eval_lanes(var, range, body, *span, env),
                        None => self.eval_for(var, range, body, *span, env),
                    };
                    set_or_remove(env, var.clone(), before);
                    left?
                }
                Stmt::Ret { value: Some(v), .. } => Flow::Return(self.eval_expr(v, env)?),
                Stmt::Ret { value: None, .. } => Flow::Return(ComptimeVal::Void),
                Stmt::Break(_) => Flow::Break,
                Stmt::Cont(_) => Flow::Continue,
                Stmt::Expr(e) => {
                    self.eval_expr(e, env)?;
                    Flow::Next
                }
            };
            if !matches!(flow, Flow::Next) {
                return Some((ComptimeVal::Void, flow));
            }
        }
        let val = match &blk.tail {
            Some(tail) => self.eval_expr(tail, env)?,
            None => ComptimeVal::Void,
        };
        Some((val, Flow::Next))
    }

    /// The steps of a `for`: `Flow::Return` if the body left the function.
    fn eval_for(&mut self, var: &str, range: std::ops::Range<i128>, body: &Block, span: Span, env: &mut Env) -> Option<Flow> {
        for i in range {
            self.tick(span)?;
            env.insert(var.to_string(), ComptimeVal::Int(i));
            match self.eval_block(body, env)?.1 {
                Flow::Next | Flow::Continue => {}
                Flow::Break => break,
                ret => return Some(ret),
            }
        }
        Some(Flow::Next)
    }

    /// The steps of a `for` with `@lanes`: in each of them every sum is the part that the step adds to (`lane_sums`).
    fn eval_lanes(&mut self, var: &str, range: std::ops::Range<i128>, body: &Block, span: Span, env: &mut Env) -> Option<Flow> {
        let sums = lane_sums(body, &|e| self.ty(e).and_then(|t| t.float()));
        let mut parts = vec![[0.0f64; LANES]; sums.len()];
        let mut before = Vec::new();
        for s in &sums {
            match env.get(&s.name) {
                Some(ComptimeVal::Float(x)) => before.push(*x),
                _ => return self.cannot("this loop", span),
            }
        }
        for (round, i) in range.enumerate() {
            for (s, t) in sums.iter().zip(&parts) {
                env.insert(s.name.clone(), ComptimeVal::Float(t[round % LANES]));
            }
            self.eval_for(var, i..i + 1, body, span, env)?;
            for (s, t) in sums.iter().zip(&mut parts) {
                if let Some(ComptimeVal::Float(x)) = env.get(&s.name) {
                    t[round % LANES] = *x;
                }
            }
        }
        for ((s, t), before) in sums.iter().zip(&parts).zip(before) {
            let add = |a: f64, b: f64| if s.ty == "f32" { f64::from((a + b) as f32) } else { a + b };
            let w = |k: usize| add(t[k], t[k + LANES / 2]);
            let sum = add(before, add(add(w(0), w(2)), add(w(1), w(3))));
            env.insert(s.name.clone(), ComptimeVal::Float(sum));
        }
        Some(Flow::Next)
    }

    /// The local variable an expression is a part of, and the way there from the variable.
    fn place(&mut self, e: &Expr, env: &mut Env) -> Option<(String, Vec<Step>)> {
        match &e.kind {
            ExprKind::Ident(n) if env.contains_key(n) => Some((n.clone(), Vec::new())),
            ExprKind::Field(base, f) => {
                let (n, mut steps) = self.place(base, env)?;
                steps.push(Step::Field(f.clone()));
                Some((n, steps))
            }
            ExprKind::Index(base, i) => {
                let (n, mut steps) = self.place(base, env)?;
                let ComptimeVal::Int(i) = self.eval_expr(i, env)? else { return self.cannot("this index", e.span) };
                steps.push(Step::At(i));
                Some((n, steps))
            }
            _ => self.cannot("a change to something that is not a local variable", e.span),
        }
    }

    /// The value at the end of the steps, to change it.
    fn reach<'v>(&mut self, mut v: &'v mut ComptimeVal, steps: &[Step], span: Span) -> Option<&'v mut ComptimeVal> {
        for step in steps {
            v = match (step, v) {
                (Step::Field(f), ComptimeVal::Struct { fields, .. }) => match fields.get_mut(f) {
                    Some(v) => v,
                    None => return self.cannot("this change", span),
                },
                (Step::At(i), ComptimeVal::Array(vs)) => {
                    let len = vs.len();
                    match usize::try_from(*i).ok().and_then(|i| vs.get_mut(i)) {
                        Some(v) => v,
                        None => return self.out_of_bounds(*i, len, span),
                    }
                }
                _ => return self.cannot("this change", span),
            };
        }
        Some(v)
    }

    fn out_of_bounds<T>(&mut self, i: i128, len: usize, span: Span) -> Option<T> {
        self.fail("CMP005", format!("comptime array index {} out of bounds (len {})", i, len), span, "index out of bounds")
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span, env: &mut Env) -> Option<()> {
        let rhs = self.eval_expr(value, env)?;
        let (name, steps) = self.place(target, env)?;
        let ty = self.ty(target);
        let place = self.reach(env.get_mut(&name)?, &steps, span)?;
        *place = match op.bin() {
            None => rhs,
            Some(op) => self.eval_binop(op, place.clone(), rhs, ty.as_ref(), span)?,
        };
        Some(())
    }

    fn eval_bool(&mut self, e: &Expr, env: &mut Env) -> Option<bool> {
        match self.eval_expr(e, env)? {
            ComptimeVal::Bool(b) => Some(b),
            _ => self.cannot("this condition", e.span),
        }
    }

    fn fits(&mut self, p: &Pattern, on: &ComptimeVal, env: &Env) -> Option<bool> {
        Some(match (&p.kind, on) {
            (PatternKind::Wildcard, _) => true,
            (PatternKind::Bool(b), ComptimeVal::Bool(v)) => b == v,
            (PatternKind::Str(s), ComptimeVal::Str(v)) => s == v,
            (PatternKind::Name(n), _) if n != "None" => !self.decls.contains_key(n.as_str()) || self.eval_name(n, p.span, env)? == *on,
            (PatternKind::Any(all), _) => {
                for q in all {
                    if self.fits(q, on, env)? {
                        return Some(true);
                    }
                }
                false
            }
            (_, ComptimeVal::Int(v)) if p.numbers().is_some() => {
                let (from, to) = p.numbers()?;
                from.is_none_or(|n| n <= *v) && to.is_none_or(|n| *v <= n)
            }
            _ => return self.cannot("this pattern", p.span),
        })
    }

    fn eval_args(&mut self, args: &[CallArg], env: &mut Env) -> Option<Vec<ComptimeVal>> {
        args.iter().map(|a| self.eval_expr(&a.expr, env)).collect()
    }

    /// The array a name stands for, so that one element can be read without a copy of all.
    fn array<'v>(&'v mut self, e: &Expr, env: &'v Env) -> Option<&'v Vec<ComptimeVal>> {
        let ExprKind::Ident(n) = &e.kind else { return None };
        if !env.contains_key(n) {
            self.look_up(n);
        }
        match env.get(n).or(self.consts.get(n.as_str())) {
            Some(ComptimeVal::Array(vs)) => Some(vs),
            _ => None,
        }
    }

    fn eval_expr(&mut self, expr: &Expr, env: &mut Env) -> Option<ComptimeVal> {
        self.tick(expr.span)?;
        match &expr.kind {
            ExprKind::Int(n) => Some(ComptimeVal::Int(*n)),
            ExprKind::Float(f) => Some(match self.ty(expr) {
                // From the decimal digits, as rustc does it.
                Some(Ty::Float("f32")) => ComptimeVal::Float(f.to_string().parse::<f32>().map_or(*f, f64::from)),
                _ => ComptimeVal::Float(*f),
            }),
            ExprKind::Bool(b) => Some(ComptimeVal::Bool(*b)),
            ExprKind::Str(s) => {
                self.charge_alloc(s.len() + 24, expr.span)?;
                Some(ComptimeVal::Str(s.clone()))
            }
            ExprKind::Path(segs) => match number_constant(segs) {
                Some(v) => Some(v),
                None => self.cannot(&format!("`{}`", segs.join("::")), expr.span),
            },
            ExprKind::Ident(n) => self.eval_name(n, expr.span, env),
            ExprKind::Unary(op, inner) => {
                let v = self.eval_expr(inner, env)?;
                let ty = self.ty(expr);
                match (op, v) {
                    (UnOp::Neg, ComptimeVal::Int(n)) => self.int(n.checked_neg(), "-", ty.as_ref(), expr.span),
                    (UnOp::Neg, ComptimeVal::Float(f)) => Some(ComptimeVal::Float(-f)),
                    (UnOp::Not, ComptimeVal::Bool(b)) => Some(ComptimeVal::Bool(!b)),
                    // `!x` of an unsigned number counts down from the largest one.
                    (UnOp::Not, ComptimeVal::Int(n)) => Some(ComptimeVal::Int(match range_of(ty.as_ref()) {
                        Some((0, hi)) => hi - n,
                        _ => !n,
                    })),
                    _ => self.cannot("this operator", expr.span),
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
                let ty = self.ty(l);
                self.eval_binop(*op, lv, rv, ty.as_ref(), expr.span)
            }
            ExprKind::Cast(inner, _) => {
                let v = self.eval_expr(inner, env)?;
                let ty = self.ty(expr);
                match (v, ty.as_ref()) {
                    (ComptimeVal::Int(n), Some(Ty::Float("f32"))) => Some(ComptimeVal::Float(f64::from(n as f32))),
                    (ComptimeVal::Int(n), Some(Ty::Float(_))) => Some(ComptimeVal::Float(n as f64)),
                    // `as` has the run-time meaning: integers wrap, floats truncate and saturate.
                    (ComptimeVal::Int(n), Some(Ty::Int(_))) => wrapped(n, ty.as_ref()),
                    (ComptimeVal::Float(f), Some(Ty::Int(t))) => {
                        let (lo, hi) = int_type_range(t)?;
                        Some(ComptimeVal::Int((f as i128).clamp(lo, hi)))
                    }
                    (v @ ComptimeVal::Float(_), Some(Ty::Float(_))) => Some(rounded(v, ty.as_ref())),
                    (ComptimeVal::Bool(b), Some(Ty::Int(_))) => Some(ComptimeVal::Int(b.into())),
                    (v @ ComptimeVal::Bool(_), Some(Ty::Bool)) => Some(v),
                    _ => self.cannot("this conversion", expr.span),
                }
            }
            ExprKind::ArrayLit(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    let v = self.eval_expr(e, env)?;
                    self.charge_alloc(v.byte_cost(), expr.span)?;
                    out.push(v);
                }
                Some(ComptimeVal::Array(out))
            }
            ExprKind::Repeat(x, n) => {
                let v = self.eval_expr(x, env)?;
                let n = n.number()?;
                self.charge_alloc(v.byte_cost().saturating_mul(n), expr.span)?;
                Some(ComptimeVal::Array(vec![v; n]))
            }
            ExprKind::StructLit { name, fields, rest: None } => {
                let mut map = BTreeMap::new();
                for (k, fe) in fields {
                    let v = self.eval_expr(fe, env)?;
                    map.insert(k.clone(), v);
                }
                Some(ComptimeVal::Struct { name: name.clone(), fields: map })
            }
            ExprKind::Index(base, idx) => {
                let ComptimeVal::Int(i) = self.eval_expr(idx, env)? else { return self.cannot("this index", expr.span) };
                let at = usize::try_from(i).unwrap_or(usize::MAX);
                let (len, v) = match self.array(base, env) {
                    Some(vs) => (vs.len(), vs.get(at).cloned()),
                    None => match self.eval_expr(base, env)? {
                        ComptimeVal::Array(vs) => (vs.len(), vs.get(at).cloned()),
                        _ => return self.cannot("this index", expr.span),
                    },
                };
                v.or_else(|| self.out_of_bounds(i, len, expr.span))
            }
            ExprKind::Field(base, field) => {
                if field == "len" {
                    if let Some(vs) = self.array(base, env) {
                        return Some(ComptimeVal::Int(vs.len() as i128));
                    }
                }
                match self.eval_expr(base, env)? {
                    ComptimeVal::Array(vs) if field == "len" => Some(ComptimeVal::Int(vs.len() as i128)),
                    ComptimeVal::Str(s) if field == "len" => Some(ComptimeVal::Int(s.len() as i128)),
                    ComptimeVal::Struct { mut fields, .. } if fields.contains_key(field) => fields.remove(field),
                    ComptimeVal::Vector { lanes, .. } if "xyzw".contains(field.as_str()) => lanes.get("xyzw".find(field.as_str())?).cloned(),
                    _ => self.cannot(&format!("`.{}`", field), expr.span),
                }
            }
            ExprKind::SliceIndex { base, args } if self.ty(base) == Some(Ty::Str) => self.eval_text_part(base, args, expr.span, env),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let yes = self.eval_bool(cond, env)?;
                self.eval_inner_block(if yes { then_blk } else { else_blk }, env)
            }
            ExprKind::Match { scrutinee, arms } => {
                let on = self.eval_expr(scrutinee, env)?;
                for a in arms {
                    if !self.fits(&a.pattern, &on, env)? {
                        continue;
                    }
                    let name = a
                        .pattern
                        .names()
                        .into_iter()
                        .find(|n| !self.decls.contains_key(n.as_str()) && !self.local_consts.contains_key(n.as_str()));
                    let before = name.map(|n| (n, env.insert(n.clone(), on.clone())));
                    let taken = a.cond.as_ref().map_or(Some(true), |c| self.eval_bool(c, env));
                    let v = if taken == Some(true) { self.eval_expr(&a.body, env) } else { None };
                    if let Some((n, before)) = before {
                        set_or_remove(env, n.clone(), before);
                    }
                    if taken? {
                        return v;
                    }
                }
                self.cannot("a `match` without an arm for the value", expr.span)
            }
            ExprKind::Block(blk) => self.eval_inner_block(blk, env),
            ExprKind::Comptime(blk) => self.eval_body(blk, env),
            ExprKind::Call { callee, args } => {
                let own = matches!(&callee.kind, ExprKind::Ident(n) if self.runtime_fns.contains(n.as_str()) || self.comptime_fns.contains_key(n.as_str()));
                let name = match &callee.kind {
                    ExprKind::Ident(name) => name,
                    ExprKind::Path(p) if vector_of(callee, &[ComptimeVal::Void]).is_none() => return self.cannot(&format!("`{}`", p.join("::")), expr.span),
                    ExprKind::Path(p) => &p[1],
                    _ => {
                        let msg = "indirect call is forbidden inside pure comptime".to_string();
                        return self.fail("CMP001", msg, expr.span, "only pure `comptime fn` calls are allowed");
                    }
                };
                let vals = self.eval_args(args, env)?;
                if let (false, Some(v)) = (own, vector_of(callee, &vals)) {
                    return Some(v);
                }
                match self.comptime_fns.get(name.as_str()).copied() {
                    Some(f) => self.call(f, args, vals, expr.span),
                    None => self.call_builtin(name, vals, expr),
                }
            }
            ExprKind::MethodCall { receiver, method, args } => {
                let vals = self.eval_args(args, env)?;
                self.call_method(receiver, method, vals, expr, env)
            }
            _ => self.fail(
                "CMP001",
                "impure or unsupported runtime expression inside pure comptime".to_string(),
                expr.span,
                "comptime blocks must be pure deterministic computations",
            ),
        }
    }

    /// `s[a..b]` of a text
    fn eval_text_part(&mut self, text: &Expr, args: &[SliceArg], span: Span, env: &mut Env) -> Option<ComptimeVal> {
        let ComptimeVal::Str(s) = self.eval_expr(text, env)? else { return self.cannot("this part", span) };
        let (start, end, inclusive) = plain_range(args)?;
        let mut at = |e: Option<&Expr>, or: i128| match e {
            None => Some(or),
            Some(e) => match self.eval_expr(e, env)? {
                ComptimeVal::Int(i) => Some(i),
                _ => self.cannot("this part", e.span),
            },
        };
        let (from, to) = (at(start, 0)?, at(end, s.len() as i128 - i128::from(inclusive))? + i128::from(inclusive));
        let range = usize::try_from(from).ok().zip(usize::try_from(to).ok());
        let Some(part) = range.and_then(|(from, to)| s.get(from..to)) else {
            let msg = format!("the text of {} bytes has no part {}..{} at compile time", s.len(), from, to);
            return self.fail("CMP005", msg, span, "the same code traps at run time");
        };
        self.charge_alloc(part.len() + 24, span)?;
        Some(ComptimeVal::Str(part.to_string()))
    }

    fn eval_name(&mut self, n: &str, span: Span, env: &Env) -> Option<ComptimeVal> {
        if let Some(v) = env.get(n) {
            return Some(v.clone());
        }
        if let Some(v) = self.local_consts.get(n) {
            return Some(v.clone());
        }
        if self.local_only_rustc.contains(n) {
            return self.cannot(&format!("the value of constant `{}`", n), span);
        }
        if self.local_failed.contains(n) {
            self.gave_up = true;
            return None;
        }
        if self.evaluating.contains(n) {
            let msg = format!("cyclic compile-time constant reference `{}`", n);
            return self.fail("CMP003", msg, span, "break the constant cycle");
        }
        self.look_up(n);
        match self.consts.get(n) {
            Some(v) => Some(v.clone()),
            None if self.only_rustc.contains(n) => self.cannot(&format!("the value of constant `{}`", n), span),
            // The error in the constant is reported where it is declared.
            None if self.decls.contains_key(n) => {
                self.gave_up = true;
                None
            }
            None => {
                let msg = format!("unknown or runtime-only identifier `{}` inside comptime", n);
                self.fail("CMP001", msg, span, "only comptime constants and pure locals are allowed in comptime")
            }
        }
    }

    fn call(&mut self, f: &'a FnDecl, args: &[CallArg], vals: Vec<ComptimeVal>, span: Span) -> Option<ComptimeVal> {
        if self.types.with_errors.contains(&f.sig.name) {
            self.gave_up = true;
            return None;
        }
        if self.call_depth >= MAX_CALL_DEPTH {
            let msg = format!("comptime recursion depth exceeded {} in `{}`", MAX_CALL_DEPTH, f.sig.name);
            return self.fail("CMP003", msg, span, "reduce compile-time recursion depth");
        }
        // The attribute of a function counts wherever it is called, once for all calls together.
        let fuel = extract_fuel_attr(&f.sig.attrs);
        self.fuel += fuel.saturating_sub(self.fuel_limit);
        self.fuel_limit = self.fuel_limit.max(fuel);
        let mut env = Env::new();
        let mut bound = Vec::new();
        for ((p, a), v) in f.sig.params.iter().zip(args).zip(vals) {
            if matches!(p.mode, ParamMode::Mut | ParamMode::Out) {
                return self.cannot(&format!("a call that changes its argument `{}`", p.name), span);
            }
            if let Some(t) = self.ty(&a.expr) {
                bind_params(&p.ty, &t, &f.sig.type_params, &mut bound);
            }
            env.insert(p.name.clone(), v);
        }
        self.call_depth += 1;
        let owner = std::mem::replace(&mut self.owner, &f.sig.name);
        let saved_locals = (
            std::mem::take(&mut self.local_consts),
            std::mem::take(&mut self.local_only_rustc),
            std::mem::take(&mut self.local_failed),
        );
        let outer = std::mem::replace(&mut self.bound, bound);
        let v = self.eval_body(&f.body, &mut env);
        self.owner = owner;
        self.bound = outer;
        (self.local_consts, self.local_only_rustc, self.local_failed) = saved_locals;
        self.call_depth -= 1;
        v
    }

    fn call_builtin(&mut self, name: &str, mut vals: Vec<ComptimeVal>, e: &Expr) -> Option<ComptimeVal> {
        use ComptimeVal::{Array, Bool, Int, Str, Void};
        // A function of the program may have the name of a builtin.
        let own = self.runtime_fns.contains(name);
        match (name, vals.as_slice()) {
            _ if own => {}
            ("comptime_assert" | "assert", [Bool(true), ..]) => return Some(Void),
            ("comptime_assert" | "assert", [_, msg @ ..]) => {
                let msg = match msg {
                    [Str(s), ..] => s.as_str(),
                    _ => "comptime_assert condition evaluated to false",
                };
                let msg = format!("compile-time assertion failed: {}", msg);
                return self.fail("CMP004", msg, e.span, "assertion evaluated false at compile time");
            }
            ("size_of" | "sizeof" | "align_of" | "alignof", [Str(ty)]) => {
                let (size, align) = type_size_align_by_name(ty);
                // Everything it does not know has 8 bytes there.
                if (size, align) == (8, 8) && !matches!(ty.as_str(), "u64" | "i64" | "f64" | "Vec2") {
                    return self.cannot(&format!("`{}(\"{}\")`", name, ty), e.span);
                }
                return Some(Int(if name.starts_with("size") { size } else { align } as i128));
            }
            ("vec_new" | "vec_with_cap", _) => return Some(Array(Vec::new())),
            ("vec_filled", [_, Int(n)]) => {
                let n = usize::try_from(*n).unwrap_or(usize::MAX);
                self.charge_alloc(vals[0].byte_cost().saturating_mul(n), e.span)?;
                return Some(Array(vec![vals.swap_remove(0); n]));
            }
            (_, [Int(x), Int(k)]) if shift_builtin(name).is_some() => {
                let (_, right) = shift_builtin(name)?;
                let ty = self.ty(e);
                return self.shift(right, *x, *k, ty.as_ref(), name, e.span);
            }
            _ => {
                if let Some(v) = number_builtin(name, &vals) {
                    return Some(rounded(v, self.ty(e).as_ref()));
                }
            }
        }
        let msg = format!("cannot call non-comptime function `{}` inside comptime", name);
        self.fail("CMP001", msg, e.span, "mark the callee `comptime fn` to allow pure compile-time execution")
    }

    fn call_method(&mut self, receiver: &Expr, method: &str, mut vals: Vec<ComptimeVal>, e: &Expr, env: &mut Env) -> Option<ComptimeVal> {
        use ComptimeVal::{Array, Bool, Float, Int, Str, Void};
        let what = format!("`.{}(..)`", method);
        let taken = taken_from(e);
        if taken.is_some() || matches!(method, "push" | "clear" | "swap" | "reverse") {
            self.charge_alloc(vals.iter().map(|v| v.byte_cost()).sum(), e.span)?;
            let (name, steps) = self.place(taken.unwrap_or(receiver), env)?;
            let Array(vs) = self.reach(env.get_mut(&name)?, &steps, e.span)? else { return self.cannot(&what, e.span) };
            match (method, vals.as_slice()) {
                ("push", [_]) => vs.push(vals.swap_remove(0)),
                ("clear", []) => vs.clear(),
                ("reverse", []) => vs.reverse(),
                ("unwrap", []) => return vs.pop(),
                ("swap", [Int(a), Int(b)]) => {
                    let len = vs.len();
                    match [a, b].map(|i| usize::try_from(*i).ok().filter(|i| *i < len)) {
                        [Some(a), Some(b)] => vs.swap(a, b),
                        [None, _] => return self.out_of_bounds(*a, len, e.span),
                        [_, None] => return self.out_of_bounds(*b, len, e.span),
                    }
                }
                _ => return self.cannot(&what, e.span),
            }
            return Some(Void);
        }
        vals.insert(0, self.eval_expr(receiver, env)?);
        let ty = self.ty(receiver);
        let v = match (method, vals.as_slice()) {
            ("len", [Array(vs)]) => Some(Int(vs.len() as i128)),
            ("is_empty", [Array(vs)]) => Some(Bool(vs.is_empty())),
            ("len", [Str(s)]) => Some(Int(s.len() as i128)),
            ("is_empty", [Str(s)]) => Some(Bool(s.is_empty())),
            ("clone", [v]) => Some(v.clone()),
            ("wrapping_add", [Int(a), Int(b)]) => wrapped(a + b, ty.as_ref()),
            ("wrapping_sub", [Int(a), Int(b)]) => wrapped(a - b, ty.as_ref()),
            // The product of two `u64`s may not fit `i128`, its lowest bits do.
            ("wrapping_mul", [Int(a), Int(b)]) => wrapped(a.wrapping_mul(*b), ty.as_ref()),
            ("abs", [Int(a)]) => return self.int(Some(a.abs()), "abs", ty.as_ref(), e.span),
            ("min", [Float(a), Float(b)]) => Some(Float(a.min(*b))),
            ("max", [Float(a), Float(b)]) => Some(Float(a.max(*b))),
            ("clamp", [Float(x), Float(lo), Float(hi)]) if lo <= hi => Some(Float(x.clamp(*lo, *hi))),
            _ => number_function(method, &vals).map(|v| rounded(v, ty.as_ref())),
        };
        v.or_else(|| self.cannot(&what, e.span))
    }

    /// `x << k` and `x >> k`. Without a known type `x` is exact, and must fit where it is stored.
    fn shift(&mut self, right: bool, x: i128, k: i128, ty: Option<&Ty>, name: &str, span: Span) -> Option<ComptimeVal> {
        let limits = range_of(ty);
        let bits = limits.map_or(64, |(lo, hi)| i128::from((hi - lo).count_ones()));
        if !(0..bits).contains(&k) {
            let msg = format!("shift amount {} is not in 0..{} in comptime `{}`", k, bits, name);
            return self.fail("CMP005", msg, span, "the same shift traps at run time");
        }
        match limits {
            _ if right => Some(ComptimeVal::Int(x >> k)),
            Some(_) => wrapped(x << k, ty),
            None => self.int(Some(x << k), name, None, span),
        }
    }

    /// `ty` is the type of the left side.
    fn eval_binop(&mut self, op: BinOp, l: ComptimeVal, r: ComptimeVal, ty: Option<&Ty>, span: Span) -> Option<ComptimeVal> {
        use ComptimeVal::{Bool, Float, Int, Str};
        let v = match (l, r) {
            (Int(x), Int(k)) if op.is_shift() => return self.shift(op == BinOp::Shr, x, k, ty, op.as_str(), span),
            (Int(a), Int(b)) => match op {
                BinOp::Add => return self.int(a.checked_add(b), "+", ty, span),
                BinOp::Sub => return self.int(a.checked_sub(b), "-", ty, span),
                BinOp::Mul => return self.int(a.checked_mul(b), "*", ty, span),
                BinOp::Div | BinOp::Mod if b == 0 => {
                    let what = if op == BinOp::Div { "division" } else { "modulo" };
                    return self.fail("CMP005", format!("{} by zero in comptime", what), span, "the same code traps at run time");
                }
                BinOp::Div => return self.int(Some(a / b), "/", ty, span),
                // The remainder of the smallest number by -1 traps, because the division does.
                BinOp::Mod => {
                    self.int(Some(a / b), "%", ty, span)?;
                    Int(a % b)
                }
                BinOp::BitAnd => Int(a & b),
                BinOp::BitOr => Int(a | b),
                BinOp::BitXor => Int(a ^ b),
                _ => Bool(compared(op, a.partial_cmp(&b))?),
            },
            (Float(a), Float(b)) => match op {
                BinOp::Add => Float(a + b),
                BinOp::Sub => Float(a - b),
                BinOp::Mul => Float(a * b),
                BinOp::Div => Float(a / b),
                BinOp::Mod => Float(a % b),
                _ => Bool(compared(op, a.partial_cmp(&b))?),
            },
            (Bool(a), Bool(b)) => match op {
                BinOp::And | BinOp::BitAnd => Bool(a & b),
                BinOp::Or | BinOp::BitOr => Bool(a | b),
                BinOp::BitXor => Bool(a ^ b),
                _ => Bool(compared(op, a.partial_cmp(&b))?),
            },
            (Str(a), Str(b)) if op == BinOp::Add => {
                self.charge_alloc(a.len() + b.len() + 24, span)?;
                Str(format!("{}{}", a, b))
            }
            (Str(a), Str(b)) => Bool(compared(op, a.partial_cmp(&b))?),
            _ => return self.cannot(&format!("`{}` on these values", op.as_str()), span),
        };
        Some(rounded(v, ty))
    }
}

fn set_or_remove(env: &mut Env, name: String, v: Option<ComptimeVal>) {
    match v {
        Some(v) => env.insert(name, v),
        None => env.remove(&name),
    };
}

/// The result of a comparison. A NaN compares to nothing: it is only unequal.
fn compared(op: BinOp, o: Option<std::cmp::Ordering>) -> Option<bool> {
    Some(match op {
        BinOp::Eq => o.is_some_and(|o| o.is_eq()),
        BinOp::Ne => !o.is_some_and(|o| o.is_eq()),
        BinOp::Lt => o.is_some_and(|o| o.is_lt()),
        BinOp::Le => o.is_some_and(|o| o.is_le()),
        BinOp::Gt => o.is_some_and(|o| o.is_gt()),
        BinOp::Ge => o.is_some_and(|o| o.is_ge()),
        _ => return None,
    })
}

/// What `T` stands for when an argument of type `got` is passed for a parameter of type `[]T`.
fn bind_params(want: &TypeExpr, got: &Ty, tps: &[TypeParam], out: &mut Vec<(String, Ty)>) {
    match (want, got) {
        (TypeExpr::Named(n, _), _) if tps.iter().any(|t| t.name == *n) => out.push((n.clone(), got.clone())),
        (TypeExpr::Slice(t), Ty::Slice(g) | Ty::Vec(g) | Ty::Array(g, _)) | (TypeExpr::Array(t, _), Ty::Array(g, _)) => bind_params(t, g, tps, out),
        (TypeExpr::Named(n, args), Ty::Vec(g)) if n == "Vec" && args.len() == 1 => bind_params(&args[0], g, tps, out),
        _ => {}
    }
}

/// The value modulo the range of its type, as `as` and the `wrapping_` methods have it.
fn wrapped(v: i128, ty: Option<&Ty>) -> Option<ComptimeVal> {
    let (lo, hi) = range_of(ty)?;
    Some(ComptimeVal::Int((v - lo).rem_euclid(hi - lo + 1) + lo))
}
