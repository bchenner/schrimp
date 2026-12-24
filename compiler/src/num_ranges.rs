//! What codegen knows about the numbers in a function: which expressions are integers, of which
//! type, and between which bounds their values stay.
//!
//! `+`, `-`, `*` and unary `-` on integers stop the program when the result does not fit its type.
//! Codegen leaves the check out where the bounds here show that it can never fire. `Unknown` is
//! always a correct answer: it costs a check that the optimizer may still remove.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use crate::ast::*;
use crate::ast_walk::plain_range;
use crate::runtime_prelude::CORE_RUNTIME_PRELUDE;

/// Inclusive bounds. Arithmetic on them saturates, which only makes them wider than needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub lo: i128,
    pub hi: i128,
}

impl Range {
    const ANY: Range = Range { lo: i128::MIN, hi: i128::MAX };

    fn new(a: i128, b: i128) -> Range {
        Range { lo: a.min(b), hi: a.max(b) }
    }

    fn within(self, o: Range) -> bool {
        o.lo <= self.lo && self.hi <= o.hi
    }

    fn join(self, o: Range) -> Range {
        Range { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }

    /// The part inside `o`, or `o` itself when nothing is (that code never runs).
    fn clip(self, o: Range) -> Range {
        let r = Range { lo: self.lo.max(o.lo), hi: self.hi.min(o.hi) };
        if r.lo <= r.hi { r } else { o }
    }

    pub fn negated(self) -> Range {
        Range { lo: self.hi.saturating_neg(), hi: self.lo.saturating_neg() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntTy {
    signed: bool,
    bits: u32,
    /// `usize`/`isize`: 32 bits in wasm, 64 bits in native code.
    ptr: bool,
}

impl IntTy {
    pub fn named(name: &str) -> Option<IntTy> {
        let ptr = matches!(name, "usize" | "isize" | "Index");
        let (signed, bits) = match name {
            "i8" => (true, 8),
            "i16" => (true, 16),
            "i32" => (true, 32),
            "i64" | "isize" => (true, 64),
            "u8" => (false, 8),
            "u16" => (false, 16),
            "u32" => (false, 32),
            "u64" | "usize" | "Index" => (false, 64),
            _ => return None,
        };
        Some(IntTy { signed, bits, ptr })
    }

    fn range_of(signed: bool, bits: u32) -> Range {
        if signed {
            Range { lo: -(1i128 << (bits - 1)), hi: (1i128 << (bits - 1)) - 1 }
        } else {
            Range { lo: 0, hi: (1i128 << bits) - 1 }
        }
    }

    /// Every value it can hold on some target.
    pub fn values(self) -> Range {
        Self::range_of(self.signed, self.bits)
    }

    /// Values it can hold on every target.
    pub fn limits(self) -> Range {
        Self::range_of(self.signed, if self.ptr { 32 } else { self.bits })
    }

    /// Bits it has on every target: a shift by less than this never traps.
    pub fn sure_bits(self) -> u32 {
        if self.ptr { 32 } else { self.bits }
    }

    pub fn is_signed(self) -> bool {
        self.signed
    }

    /// Holds every slice length on every target.
    pub fn holds_lengths(self) -> bool {
        self.bits == 64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Num {
    /// `ty` is `None` for literals and names whose type rustc infers from their use.
    Int { ty: Option<IntTy>, range: Range },
    /// Floats, vectors, strings, booleans: no operator on them overflows.
    NotInt,
    Unknown,
}

/// Which arithmetic the overflow check is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
}

impl ArithOp {
    pub fn of_bin(op: BinOp) -> Option<ArithOp> {
        match op {
            BinOp::Add => Some(ArithOp::Add),
            BinOp::Sub => Some(ArithOp::Sub),
            BinOp::Mul => Some(ArithOp::Mul),
            _ => None,
        }
    }

    fn on(self, a: Range, b: Range) -> Range {
        match self {
            ArithOp::Add => Range { lo: a.lo.saturating_add(b.lo), hi: a.hi.saturating_add(b.hi) },
            ArithOp::Sub => Range { lo: a.lo.saturating_sub(b.hi), hi: a.hi.saturating_sub(b.lo) },
            ArithOp::Mul => {
                let c = [a.lo.saturating_mul(b.lo), a.lo.saturating_mul(b.hi), a.hi.saturating_mul(b.lo), a.hi.saturating_mul(b.hi)];
                Range { lo: *c.iter().min().unwrap(), hi: *c.iter().max().unwrap() }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Ty {
    Known(TypeExpr),
    /// An integer whose type rustc picks later.
    SomeInt,
    NotInt,
    VecOf(Box<Ty>),
    Unknown,
}

#[derive(Debug, Default)]
pub struct NumSigs {
    pub fn_rets: HashMap<String, TypeExpr>,
    pub structs: HashMap<String, Vec<(String, TypeExpr)>>,
    pub consts: HashMap<String, TypeExpr>,
}

impl NumSigs {
    pub fn collect(prog: &Program) -> NumSigs {
        let mut s = NumSigs::default();
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    // A type parameter in the result means a different type at each call.
                    let generic = !f.sig.type_params.is_empty();
                    s.fn_rets.insert(f.sig.name.clone(), if generic { TypeExpr::Void } else { f.sig.ret.clone() });
                }
                Item::Struct(st) if st.type_params.is_empty() => {
                    s.structs.insert(st.name.clone(), st.fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect());
                }
                Item::Const(c) => {
                    s.consts.insert(c.name.clone(), c.ty.clone());
                }
                _ => {}
            }
        }
        s
    }
}

/// Result types of the runtime's own scalar functions, read from their Rust source.
fn builtin_rets() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        CORE_RUNTIME_PRELUDE
            .lines()
            .filter_map(|l| {
                let l = l.trim_start_matches("#[inline(always)]").trim_start_matches("#[inline]").trim_start();
                let sig = l.strip_prefix("fn ")?.split('{').next()?;
                let (name, rest) = sig.split_once('(')?;
                let ret = rest.rsplit_once("->")?.1.trim();
                let scalar = IntTy::named(ret).is_some() || is_not_int(ret);
                (scalar && !name.contains('<')).then_some((name.trim(), ret))
            })
            .collect()
    })
}

fn is_not_int(name: &str) -> bool {
    matches!(
        name,
        "f32" | "f64" | "bool" | "str" | "Vec2" | "Vec3" | "Vec4"
            | "F32x4" | "F64x2" | "I32x4" | "U32x4" | "I16x8" | "U8x16"
            | "M32x4" | "M64x2" | "M16x8" | "M8x16"
    )
}

#[derive(Debug, Clone)]
struct Var {
    name: String,
    ty: Ty,
    /// Bounds tighter than the type's, for names that are never written.
    range: Option<Range>,
}

/// The names in scope, innermost last.
#[derive(Debug, Clone, Default)]
pub struct NumEnv {
    sigs: Rc<NumSigs>,
    vars: Vec<Var>,
}

impl NumEnv {
    pub fn new(prog: &Program) -> NumEnv {
        NumEnv { sigs: Rc::new(NumSigs::collect(prog)), vars: Vec::new() }
    }

    pub fn clear(&mut self) {
        self.vars.clear();
    }

    pub fn mark(&self) -> usize {
        self.vars.len()
    }

    pub fn leave(&mut self, mark: usize) {
        self.vars.truncate(mark);
    }

    pub fn bind_unknown(&mut self, name: &str) {
        self.vars.push(Var { name: name.to_string(), ty: Ty::Unknown, range: None });
    }

    pub fn bind_param(&mut self, p: &Param, type_params: &[TypeParam]) {
        let generic = matches!(&p.ty, TypeExpr::Named(n, _) if type_params.iter().any(|t| t.name == *n));
        let ty = if generic { Ty::Unknown } else { Ty::Known(p.ty.clone()) };
        self.vars.push(Var { name: p.name.clone(), ty, range: None });
    }

    pub fn bind_let(&mut self, name: &str, is_mut: bool, ty: Option<&TypeExpr>, value: &Expr) {
        let range = match self.num(value) {
            Num::Int { range, .. } if !is_mut => Some(range),
            _ => None,
        };
        let ty = ty.map(|t| Ty::Known(t.clone())).unwrap_or_else(|| self.ty(value));
        self.vars.push(Var { name: name.to_string(), ty, range });
    }

    pub fn bind_for(&mut self, var: &str, start: &Expr, end: &Expr, inclusive: bool) {
        let (ty, range) = match (self.num(start), self.num(end)) {
            (Num::Int { ty: a, range: s }, Num::Int { ty: b, range: e }) => {
                let hi = if inclusive { e.hi } else { e.hi.saturating_sub(1) };
                let ty = match (a, b) {
                    (Some(_), _) => self.ty(start),
                    (_, Some(_)) => self.ty(end),
                    _ => Ty::SomeInt,
                };
                (ty, (s.lo <= hi).then_some(Range { lo: s.lo, hi }))
            }
            _ => (Ty::Unknown, None),
        };
        self.vars.push(Var { name: var.to_string(), ty, range });
    }

    fn var(&self, name: &str) -> Option<&Var> {
        self.vars.iter().rev().find(|v| v.name == name)
    }

    /// The declared or inferred integer type of a variable or a constant.
    pub fn int_type_of(&self, name: &str) -> Option<IntTy> {
        let num = match self.var(name) {
            Some(v) => self.num_of(&v.ty),
            None => self.num_of(&Ty::Known(self.sigs.consts.get(name)?.clone())),
        };
        match num {
            Num::Int { ty, .. } => ty,
            _ => None,
        }
    }

    /// How many elements of the slice or `Vec` `name` make a 128-bit vector.
    pub fn lanes_of(&self, name: &str) -> Option<i64> {
        let Ty::Known(ty) = &self.var(name)?.ty else { return None };
        let of = match ty {
            TypeExpr::Slice(t) => t.as_ref(),
            TypeExpr::Named(n, args) if n == "Vec" => args.first()?,
            _ => return None,
        };
        match of {
            TypeExpr::Named(n, args) if args.is_empty() => match n.as_str() {
                "f64" => Some(2),
                "f32" | "i32" | "u32" => Some(4),
                "i16" => Some(8),
                "u8" => Some(16),
                _ => None,
            },
            _ => None,
        }
    }

    fn num_of(&self, ty: &Ty) -> Num {
        match ty {
            Ty::Known(TypeExpr::Named(n, args)) if args.is_empty() => match IntTy::named(n) {
                Some(t) => Num::Int { ty: Some(t), range: t.values() },
                None if is_not_int(n) => Num::NotInt,
                None => Num::Unknown,
            },
            Ty::SomeInt => Num::Int { ty: None, range: Range::ANY },
            Ty::NotInt => Num::NotInt,
            _ => Num::Unknown,
        }
    }

    fn ty(&self, e: &Expr) -> Ty {
        let named = |n: &str| Ty::Known(TypeExpr::Named(n.to_string(), Vec::new()));
        match &e.kind {
            ExprKind::Int(_) => Ty::SomeInt,
            ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) => Ty::NotInt,
            ExprKind::Ident(n) => match self.var(n) {
                Some(v) => v.ty.clone(),
                None => self.sigs.consts.get(n).map_or(Ty::Unknown, |t| Ty::Known(t.clone())),
            },
            ExprKind::Cast(_, t) => Ty::Known(t.clone()),
            ExprKind::Unary(_, x) => self.ty(x),
            ExprKind::Binary(op, l, r) => match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => Ty::NotInt,
                BinOp::Shl | BinOp::Shr => self.ty(l),
                _ => match (self.ty(l), self.ty(r)) {
                    // `scalar * vector` and the like: only a number on the left decides alone.
                    (a, b) if matches!(self.num_of(&a), Num::NotInt) || matches!(self.num_of(&b), Num::NotInt) => Ty::NotInt,
                    (Ty::SomeInt, b) => b,
                    (a, _) => a,
                },
            },
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(n) = &callee.kind else { return Ty::Unknown };
                if self.var(n).is_some() {
                    return Ty::Unknown;
                }
                if let Some(t) = self.sigs.fn_rets.get(n) {
                    return if *t == TypeExpr::Void { Ty::Unknown } else { Ty::Known(t.clone()) };
                }
                match n.as_str() {
                    "copy" if args.len() == 1 => self.ty(&args[0].expr),
                    "vec_filled" => args.first().map_or(Ty::Unknown, |a| Ty::VecOf(Box::new(self.ty(&a.expr)))),
                    _ => builtin_rets().get(n.as_str()).map_or(Ty::Unknown, |t| named(t)),
                }
            }
            ExprKind::MethodCall { receiver, method, .. } => match method.as_str() {
                "len" => named("usize"),
                "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros" => named("u32"),
                m if keeps_type(m) => match self.num(receiver) {
                    Num::Int { .. } => self.ty(receiver),
                    _ => Ty::Unknown,
                },
                _ => Ty::Unknown,
            },
            ExprKind::Field(base, f) => match self.ty(base) {
                Ty::Known(TypeExpr::Named(s, _)) if self.sigs.structs.contains_key(&s) => self.sigs.structs[&s]
                    .iter()
                    .find(|(n, _)| n == f)
                    .map_or(Ty::Unknown, |(_, t)| Ty::Known(t.clone())),
                Ty::Known(TypeExpr::Named(s, _)) if matches!(s.as_str(), "Vec2" | "Vec3" | "Vec4") => Ty::NotInt,
                Ty::Known(TypeExpr::Slice(_)) | Ty::VecOf(_) if f == "len" => named("usize"),
                Ty::Known(TypeExpr::Named(s, _)) if f == "len" && matches!(s.as_str(), "Vec" | "str") => named("usize"),
                _ => Ty::Unknown,
            },
            ExprKind::Index(base, _) => match self.ty(base) {
                Ty::Known(TypeExpr::Slice(t)) => Ty::Known(*t),
                Ty::Known(TypeExpr::Named(n, a)) if n == "Vec" && a.len() == 1 => Ty::Known(a[0].clone()),
                Ty::VecOf(t) => *t,
                _ => Ty::Unknown,
            },
            ExprKind::SliceIndex { base, args } if plain_range(args).is_some() => self.ty(base),
            ExprKind::StructLit { name, .. } => named(name),
            ExprKind::IfExpr { then_blk, else_blk, .. } => match (plain_tail(then_blk), plain_tail(else_blk)) {
                (Some(a), Some(b)) => match (self.ty(a), self.ty(b)) {
                    (Ty::SomeInt, b) => b,
                    (a, _) => a,
                },
                _ => Ty::Unknown,
            },
            ExprKind::Path(_)
            | ExprKind::SliceIndex { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::Match { .. }
            | ExprKind::Supervise { .. }
            | ExprKind::Comptime(_)
            | ExprKind::Block(_)
            | ExprKind::Closure { .. }
            | ExprKind::Try(_) => Ty::Unknown,
        }
    }

    /// Kind and bounds of an expression's value.
    pub fn num(&self, e: &Expr) -> Num {
        let base = self.num_of(&self.ty(e));
        let Num::Int { ty, range: all } = base else { return base };
        let range = self.tighter(e).map_or(all, |r| r.clip(all));
        Num::Int { ty, range }
    }

    fn range(&self, e: &Expr) -> Option<Range> {
        match self.num(e) {
            Num::Int { range, .. } => Some(range),
            _ => None,
        }
    }

    /// Bounds that follow from the shape of `e`, before its type is taken into account.
    fn tighter(&self, e: &Expr) -> Option<Range> {
        match &e.kind {
            ExprKind::Int(n) => Some(Range { lo: *n, hi: *n }),
            ExprKind::Ident(n) => self.var(n).and_then(|v| v.range),
            ExprKind::Unary(UnOp::Neg, x) => Some(self.range(x)?.negated()),
            // A value that does not fit wraps to anywhere in the type.
            ExprKind::Cast(x, t) => {
                let TypeExpr::Named(n, _) = t else { return None };
                let r = if self.is_bool(x) { Range { lo: 0, hi: 1 } } else { self.range(x)? };
                r.within(IntTy::named(n)?.limits()).then_some(r)
            }
            ExprKind::Binary(op, l, r) => {
                let (a, b) = (self.range(l)?, self.range(r)?);
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul => Some(ArithOp::of_bin(*op)?.on(a, b)),
                    BinOp::Div if b.lo == b.hi && b.lo > 0 => Some(Range::new(a.lo / b.lo, a.hi / b.lo)),
                    BinOp::Mod if b.lo > 0 => {
                        let m = b.hi - 1;
                        Some(if a.lo >= 0 { Range { lo: 0, hi: a.hi.min(m) } } else { Range { lo: a.lo.max(-m), hi: a.hi.max(0).min(m) } })
                    }
                    BinOp::BitAnd if a.lo >= 0 && b.lo >= 0 => Some(Range { lo: 0, hi: a.hi.min(b.hi) }),
                    BinOp::BitAnd if a.lo >= 0 => Some(Range { lo: 0, hi: a.hi }),
                    BinOp::BitAnd if b.lo >= 0 => Some(Range { lo: 0, hi: b.hi }),
                    // No bit above the highest one of both sides can be set.
                    BinOp::BitOr | BinOp::BitXor if a.lo >= 0 && b.lo >= 0 => {
                        let bits = 128 - a.hi.max(b.hi).leading_zeros();
                        (bits <= 64).then(|| Range { lo: 0, hi: (1i128 << bits) - 1 })
                    }
                    // An amount outside the width traps, so there is no value then.
                    BinOp::Shr => {
                        let (few, many) = (b.lo.clamp(0, 127), b.hi.clamp(0, 127));
                        let lo = if a.lo >= 0 { a.lo >> many } else { a.lo >> few };
                        let hi = if a.hi >= 0 { a.hi >> few } else { a.hi >> many };
                        Some(Range { lo, hi })
                    }
                    // A bit that is shifted out is dropped: nothing is known then.
                    BinOp::Shl if a.lo >= 0 && b.lo >= 0 && b.hi < 64 && a.hi < 1i128 << 63 => {
                        let Num::Int { ty, .. } = self.num(l) else { return None };
                        let r = Range { lo: a.lo << b.lo, hi: a.hi << b.hi };
                        r.within(limits(ty)).then_some(r)
                    }
                    _ => None,
                }
            }
            // No slice is longer than `isize::MAX` bytes.
            ExprKind::Field(_, f) if f == "len" => match self.ty(e) {
                Ty::Known(TypeExpr::Named(n, _)) if n == "usize" => Some(Range { lo: 0, hi: i64::MAX as i128 }),
                _ => None,
            },
            ExprKind::MethodCall { method, .. } => match method.as_str() {
                "len" => Some(Range { lo: 0, hi: i64::MAX as i128 }),
                "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros" => Some(Range { lo: 0, hi: 64 }),
                _ => None,
            },
            ExprKind::IfExpr { then_blk, else_blk, .. } => {
                Some(self.range(plain_tail(then_blk)?)?.join(self.range(plain_tail(else_blk)?)?))
            }
            _ => None,
        }
    }

    /// `e as usize` keeps the value on every target, or turns it into one no length reaches.
    pub fn fits_usize(&self, e: &Expr) -> bool {
        match self.num(e) {
            Num::Int { ty: Some(t), range } => t.ptr || t.bits <= 32 || range.within(Range { lo: i32::MIN as i128, hi: u32::MAX as i128 }),
            Num::Int { ty: None, range } => range.within(Range { lo: i32::MIN as i128, hi: u32::MAX as i128 }),
            Num::NotInt => true,
            Num::Unknown => false,
        }
    }

    fn is_bool(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Bool(_) => true,
            ExprKind::Unary(UnOp::Not, x) => self.is_bool(x),
            ExprKind::Binary(op, ..) => {
                matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or)
            }
            _ => matches!(self.ty(e), Ty::Known(TypeExpr::Named(n, _)) if n == "bool"),
        }
    }

    /// `l op r` can never leave its type.
    pub fn always_fits(&self, op: ArithOp, l: &Expr, r: &Expr) -> bool {
        match (self.num(l), self.num(r)) {
            (Num::Int { ty: a, range: x }, Num::Int { ty: b, range: y }) => op.on(x, y).within(limits(a.or(b))),
            _ => false,
        }
    }

    pub fn neg_always_fits(&self, x: &Expr) -> bool {
        match self.num(x) {
            Num::Int { ty, range } => range.negated().within(limits(ty)),
            _ => false,
        }
    }
}

/// Where the type is not known, only what every integer type holds is safe.
fn limits(ty: Option<IntTy>) -> Range {
    ty.map_or(Range { lo: 0, hi: 127 }, IntTy::limits)
}

fn plain_tail(b: &Block) -> Option<&Expr> {
    if b.stmts.is_empty() { b.tail.as_deref() } else { None }
}

/// Integer methods whose result has the type of the receiver.
fn keeps_type(method: &str) -> bool {
    matches!(
        method,
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" | "wrapping_shl" | "wrapping_shr"
            | "saturating_add" | "saturating_sub" | "saturating_mul"
            | "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits"
            | "min" | "max" | "clamp"
    )
}
