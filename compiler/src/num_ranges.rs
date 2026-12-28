//! What codegen knows about the numbers in a function: which expressions are integers, of which
//! type, and between which bounds their values stay.
//!
//! `+`, `-`, `*` and unary `-` on integers stop the program when the result does not fit its type.
//! Codegen leaves the check out where the bounds here show that it can never fire. `Unknown` is
//! always a correct answer: it costs a check that the optimizer may still remove.
//!
//! Bounds come from types (`src[i] as i32` is at most 255 for a slice of `u8`), from conditions
//! (`if x < 0 { -x }`, or whatever follows `if n > 64 { ret 0; }`) and from the results of functions. A number
//! in a struct is known by its path (`p.w`). `num_forms` adds what the parts of a sum have to do with each other.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use crate::ast::*;
use crate::ast_walk::{ParamUse, Visit, field_path, is_in, name_effects, plain_range, root_of, walk_block};
use crate::num_forms::{Atom, Form, fresh, text_of};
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

    pub fn within(self, o: Range) -> bool {
        o.lo <= self.lo && self.hi <= o.hi
    }

    pub fn join(self, o: Range) -> Range {
        Range { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }

    /// The part inside `o`, or `o` itself when nothing is (that code never runs).
    pub fn clip(self, o: Range) -> Range {
        let r = Range { lo: self.lo.max(o.lo), hi: self.hi.min(o.hi) };
        if r.lo <= r.hi { r } else { o }
    }

    /// At least and at most: the bounds of `max(x, y)` and `min(x, y)`.
    fn larger(self, o: Range) -> Range {
        Range { lo: self.lo.max(o.lo), hi: self.hi.max(o.hi) }
    }

    fn smaller(self, o: Range) -> Range {
        Range { lo: self.lo.min(o.lo), hi: self.hi.min(o.hi) }
    }

    fn magnitude(self) -> Range {
        if self.lo >= 0 {
            self
        } else if self.hi <= 0 {
            self.negated()
        } else {
            Range { lo: 0, hi: self.hi.max(self.lo.saturating_neg()) }
        }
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

    /// Its name in Rust.
    pub fn name(self) -> String {
        let sign = if self.signed { 'i' } else { 'u' };
        if self.ptr { format!("{}size", sign) } else { format!("{}{}", sign, self.bits) }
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

    /// Bits it has on some target.
    pub fn most_bits(self) -> u32 {
        self.bits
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

    pub fn on(self, a: Range, b: Range) -> Range {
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
    /// Bounds of the results of functions, where they are tighter than the type's.
    pub fn_ranges: HashMap<String, Range>,
    /// What each function does with its arguments.
    pub fn_uses: HashMap<String, Vec<ParamUse>>,
    pub structs: HashMap<String, Vec<(String, TypeExpr)>>,
    pub consts: HashMap<String, TypeExpr>,
    pub const_ranges: HashMap<String, Range>,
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
                    s.fn_uses.insert(f.sig.name.clone(), f.sig.params.iter().map(ParamUse::of).collect());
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
pub fn builtin_rets() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        CORE_RUNTIME_PRELUDE
            .lines()
            .filter_map(|l| {
                let l = l.trim_start_matches("#[inline(always)]").trim_start_matches("#[inline]").trim_start().trim_start_matches("const ");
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
    /// A path (`p.w`) where a condition says more about a field.
    name: String,
    ty: Ty,
    /// Bounds tighter than the type's, for names that are never written. For a list, those of its elements.
    range: Option<Range>,
    /// For names that are never written: a number that no other value has, and what a number was made of.
    id: Option<u64>,
    form: Option<Rc<Form>>,
}

/// The names in scope, innermost last.
#[derive(Debug, Clone, Default)]
pub struct NumEnv {
    sigs: Rc<NumSigs>,
    vars: Vec<Var>,
    /// The last number given to a value. Every copy of the names counts on from it.
    ids: Rc<Cell<u64>>,
}

impl NumEnv {
    pub fn new(prog: &Program) -> NumEnv {
        let mut env = NumEnv { sigs: Rc::new(NumSigs::collect(prog)), ..NumEnv::default() };
        for item in &prog.items {
            if let Item::Const(c) = item
                && let Some(r) = env.range(&c.value)
            {
                env.sigs_mut().const_ranges.insert(c.name.clone(), r);
            }
        }
        // Each round is right on its own. The second one sees the results of the first in the calls.
        for _ in 0..2 {
            let ranges = prog.items.iter().filter_map(|item| match item {
                Item::Fn(f) if !f.sig.is_gpu && f.sig.type_params.is_empty() => Some((f.sig.name.clone(), env.result_range(f)?)),
                _ => None,
            });
            let fn_ranges = ranges.collect();
            env.sigs_mut().fn_ranges = fn_ranges;
        }
        env
    }

    fn sigs_mut(&mut self) -> &mut NumSigs {
        Rc::get_mut(&mut self.sigs).expect("no other user yet")
    }

    /// The bounds of everything `f` returns.
    fn result_range(&self, f: &FnDecl) -> Option<Range> {
        let TypeExpr::Named(ret, args) = &f.sig.ret else { return None };
        let ty = IntTy::named(ret).filter(|_| args.is_empty())?;
        let mut w = Results { env: self.clone(), returns: 0, all: None };
        for p in &f.sig.params {
            w.env.bind_param(p, &f.sig.type_params);
        }
        w.env.assume_reqs(f);
        w.block(&f.body, true)?;
        // A `ret` inside an expression was not seen.
        let mut n = CountReturns(0);
        walk_block(&mut n, &f.body);
        (n.0 == w.returns).then_some(w.all?.clip(ty.values()))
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

    fn bind(&mut self, name: &str, ty: Ty, range: Option<Range>, never_written: bool, form: Option<Rc<Form>>) {
        let id = never_written.then(|| fresh(&self.ids));
        self.vars.push(Var { name: name.to_string(), ty, range, id, form });
    }

    pub fn bind_unknown(&mut self, name: &str) {
        self.bind(name, Ty::Unknown, None, false, None);
    }

    /// A list that the code generator has made.
    pub fn bind_list(&mut self, name: &str, element: &str, range: Option<Range>) {
        let of = TypeExpr::Named(element.to_string(), Vec::new());
        self.bind(name, Ty::Known(TypeExpr::Slice(Box::new(of))), range, false, None);
    }

    pub fn bind_param(&mut self, p: &Param, type_params: &[TypeParam]) {
        let generic = matches!(&p.ty, TypeExpr::Named(n, _) if type_params.iter().any(|t| t.name == *n));
        let ty = if generic { Ty::Unknown } else { Ty::Known(p.ty.clone()) };
        self.bind(&p.name, ty, None, p.mode == ParamMode::Read, None);
    }

    pub fn bind_let(&mut self, name: &str, is_mut: bool, ty: Option<&TypeExpr>, value: &Expr) {
        let made = self.int(value);
        // `let w = 256 - t;` has stopped the program if `t` was more than 256.
        for (atom, r) in made.iter().flat_map(|(_, f)| f.ranges()) {
            let Atom::Fixed(id, field) = atom else { continue };
            let Some(v) = self.vars.iter().rev().find(|v| v.id == Some(*id)) else { continue };
            // Another variable can have taken the name.
            if self.var(&v.name).is_some_and(|w| w.id == v.id) {
                self.learn(format!("{}{}", v.name, field), *r);
            }
        }
        let (range, form) = made.filter(|_| !is_mut).unzip();
        let form = form.map(|f| Rc::new(f.settled(&self.ids)));
        let ty = ty.map(|t| Ty::Known(t.clone())).unwrap_or_else(|| self.ty(value));
        self.bind(name, ty, range, !is_mut, form);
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
        self.bind(var, ty, range, true, None);
    }

    /// The variable of `place` is in scope.
    pub fn knows(&self, place: &str) -> bool {
        self.var(root_of(place)).is_some()
    }

    /// The variable of `place` is in scope, and the program may write to it.
    pub fn can_change(&self, place: &str) -> bool {
        self.var(root_of(place)).is_some_and(|v| v.id.is_none())
    }

    /// The number, truth value or small vector that `place` is, or is a lane of. Copying one does not take it away.
    pub fn plain_number<'p>(&self, place: &'p str) -> Option<&'p str> {
        let ends = place.match_indices('.').map(|(k, _)| k).chain([place.len()]);
        ends.map(|k| &place[..k]).find(|p| match self.place(p) {
            Some((Ty::SomeInt, _)) => true,
            Some((Ty::Known(TypeExpr::Named(n, args)), _)) => args.is_empty() && n != "str" && (IntTy::named(&n).is_some() || is_not_int(&n)),
            _ => false,
        })
    }

    /// `place` is a slice, an array or a `Vec`.
    pub fn is_list(&self, place: &str) -> bool {
        match self.place(place) {
            Some((Ty::Known(TypeExpr::Slice(_) | TypeExpr::Array(..)) | Ty::VecOf(_), _)) => true,
            Some((Ty::Known(TypeExpr::Named(n, args)), _)) => n == "Vec" && args.len() == 1,
            _ => false,
        }
    }

    fn var(&self, name: &str) -> Option<&Var> {
        self.vars.iter().rev().find(|v| v.name == name)
    }

    /// The type of a variable or of a field of one, and what is known about its value. The innermost name
    /// counts, whether that is the variable or something a condition said about the field.
    fn place(&self, place: &str) -> Option<(Ty, Option<Range>)> {
        let v = self.vars.iter().rev().find(|v| is_in(place, &v.name))?;
        let fields = place[v.name.len()..].split('.').skip(1);
        let ty = fields.fold(v.ty.clone(), |t, f| self.field_ty(&t, f));
        Some((ty, v.range.filter(|_| v.name == place)))
    }

    fn field_ty(&self, of: &Ty, f: &str) -> Ty {
        let Ty::Known(TypeExpr::Named(s, _)) = of else { return Ty::Unknown };
        match self.sigs.structs.get(s) {
            Some(fields) => fields.iter().find(|(n, _)| n == f).map_or(Ty::Unknown, |(_, t)| Ty::Known(t.clone())),
            None if matches!(s.as_str(), "Vec2" | "Vec3" | "Vec4") => Ty::NotInt,
            None => Ty::Unknown,
        }
    }

    /// Narrows the names in `cond` to what they can be when it is true (`holds`) or false, until the
    /// next `leave`. `code` is what runs under it: a name it may write is left alone.
    pub fn assume(&mut self, cond: &Expr, holds: bool, code: &Block) {
        let mut facts = Vec::new();
        self.facts(cond, holds, &mut facts);
        if facts.is_empty() {
            return;
        }
        let uses = |callee: &str, i: usize| self.sigs.fn_uses.get(callee)?.get(i).copied();
        let effects = name_effects(code, &uses);
        let while_testing = name_effects(&Block { stmts: Vec::new(), tail: Some(Box::new(cond.clone())), span: cond.span }, &uses);
        let writes = |n: &String| [&effects, &while_testing].iter().any(|fx| fx.writes(n) || fx.resizes(n));
        for (name, r) in facts {
            if writes(&name) {
                continue;
            }
            self.learn(name, r);
        }
    }

    /// The number at `place` is in `r` too, until the next `leave`.
    fn learn(&mut self, place: String, r: Range) {
        let Some((ty, known)) = self.place(&place) else { return };
        let Num::Int { range: all, .. } = self.num_of(&ty) else { return };
        let known = known.map_or(all, |x| x.clip(all));
        if !known.within(r) {
            let range = known.clip(r);
            let (id, form) = self.var(&place).map_or((None, None), |v| (v.id, v.form.clone()));
            // What it was made of does not help where that says less about it.
            let form = form.map(|f| (*f).clone().within(range)).filter(|f| f.bounds() == Some(range)).map(Rc::new);
            self.vars.push(Var { name: place, ty, range: Some(range), id, form });
        }
    }

    /// `req` is tested before the body runs, in every build.
    pub fn assume_reqs(&mut self, f: &FnDecl) {
        for c in f.sig.contracts.iter().filter(|c| c.kind == ContractKind::Req) {
            self.assume(&c.expr, true, &f.body);
        }
    }

    fn facts(&self, cond: &Expr, holds: bool, out: &mut Vec<(String, Range)>) {
        match &cond.kind {
            ExprKind::Unary(UnOp::Not, x) => self.facts(x, !holds, out),
            ExprKind::Binary(BinOp::And, l, r) if holds => {
                self.facts(l, true, out);
                self.facts(r, true, out);
            }
            ExprKind::Binary(BinOp::Or, l, r) if !holds => {
                self.facts(l, false, out);
                self.facts(r, false, out);
            }
            ExprKind::Binary(op, l, r) => {
                let (Some(a), Some(b)) = (self.range(l), self.range(r)) else { return };
                use BinOp::*;
                let op = match (op, holds) {
                    (Lt | Le | Gt | Ge | Eq | Ne, true) => *op,
                    (Lt, false) => Ge,
                    (Le, false) => Gt,
                    (Gt, false) => Le,
                    (Ge, false) => Lt,
                    (Eq, false) => Ne,
                    (Ne, false) => Eq,
                    _ => return,
                };
                let mirrored = match op {
                    Lt => Gt,
                    Le => Ge,
                    Gt => Lt,
                    Ge => Le,
                    same => same,
                };
                for (x, x_op, y) in [(l, op, b), (r, mirrored, a)] {
                    let Some(n) = field_path(x) else { continue };
                    out.push((n, match x_op {
                        Lt => Range { lo: i128::MIN, hi: y.hi.saturating_sub(1) },
                        Le => Range { lo: i128::MIN, hi: y.hi },
                        Gt => Range { lo: y.lo.saturating_add(1), hi: i128::MAX },
                        Ge => Range { lo: y.lo, hi: i128::MAX },
                        Eq => y,
                        // Only an end of the range can be cut off.
                        _ => {
                            let Some(x) = self.range(x) else { continue };
                            match (y.lo == y.hi, y.lo == x.lo, y.lo == x.hi) {
                                (true, true, false) => Range { lo: x.lo + 1, hi: x.hi },
                                (true, false, true) => Range { lo: x.lo, hi: x.hi - 1 },
                                _ => continue,
                            }
                        }
                    }));
                }
            }
            _ => {}
        }
    }

    /// After `st`, when the rest of its block (`rest`) only runs if a condition was false.
    pub fn assume_after(&mut self, st: &Stmt, rest: &[Stmt], tail: Option<&Expr>) {
        let Stmt::If { cond, then_blk, else_blk: None, .. } = st else { return };
        if !leaves(then_blk) || rest.is_empty() && tail.is_none() {
            return;
        }
        let mut code = then_blk.clone();
        code.stmts = rest.to_vec();
        code.tail = tail.map(|t| Box::new(t.clone()));
        self.assume(cond, false, &code);
    }

    /// The names in scope in a branch of an `if` expression.
    fn under(&self, cond: &Expr, holds: bool, code: &Block) -> NumEnv {
        let mut env = self.clone();
        env.assume(cond, holds, code);
        env
    }

    /// The declared or inferred integer type of a variable, a field of one, or a constant.
    pub fn int_type_of(&self, place: &str) -> Option<IntTy> {
        let num = match self.place(place) {
            Some((ty, _)) => self.num_of(&ty),
            None => self.num_of(&Ty::Known(self.sigs.consts.get(place)?.clone())),
        };
        match num {
            Num::Int { ty, .. } => ty,
            _ => None,
        }
    }

    /// How many elements of the slice or `Vec` at `place` make a 128-bit vector.
    pub fn lanes_of(&self, place: &str) -> Option<i64> {
        let Ty::Known(ty) = self.place(place)?.0 else { return None };
        let of = match &ty {
            TypeExpr::Slice(t) | TypeExpr::Array(t, _) => t.as_ref(),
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
            ExprKind::Bool(_) => named("bool"),
            ExprKind::Float(_) | ExprKind::Str(_) => Ty::NotInt,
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
                m if keeps_type(m) => Some(self.ty(receiver)).filter(|t| matches!(self.num_of(t), Num::Int { .. })).unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            },
            ExprKind::Field(base, f) => match self.ty(base) {
                Ty::Known(TypeExpr::Slice(_) | TypeExpr::Array(..)) | Ty::VecOf(_) if f == "len" => named("usize"),
                Ty::Known(TypeExpr::Named(s, _)) if f == "len" && matches!(s.as_str(), "Vec" | "str") => named("usize"),
                of => self.field_ty(&of, f),
            },
            ExprKind::Index(base, _) => match self.ty(base) {
                Ty::Known(TypeExpr::Slice(t) | TypeExpr::Array(t, _)) => Ty::Known(*t),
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
            | ExprKind::IndexOr { .. }
            | ExprKind::SliceIndex { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::Repeat(..)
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
        self.known(e).0
    }

    fn range(&self, e: &Expr) -> Option<Range> {
        Some(self.int(e)?.0)
    }

    /// The bounds of an integer, and what it is made of.
    fn int(&self, e: &Expr) -> Option<(Range, Form)> {
        match self.known(e) {
            (Num::Int { range, .. }, form) => Some((range, form)),
            _ => None,
        }
    }

    fn known(&self, e: &Expr) -> (Num, Form) {
        let base = self.num_of(&self.ty(e));
        let Num::Int { ty, range: all } = base else { return (base, Form::default()) };
        let (range, form) = self.value(e, ty).unzip();
        let range = range.map_or(all, |r| r.clip(all));
        let form = form.flatten().map_or_else(|| self.whole(e, ty, range), |f| f.within(range));
        (Num::Int { ty, range }, form)
    }

    /// `e` as one number of which only the bounds are known.
    fn whole(&self, e: &Expr, ty: Option<IntTy>, range: Range) -> Form {
        let field = |p: String| Some(Atom::Fixed(self.var(root_of(&p))?.id?, p[root_of(&p).len()..].to_string()));
        match (field_path(e).and_then(field), text_of(e), ty) {
            (Some(name), ..) => Form::atom(name, range),
            (None, Some(text), Some(ty)) => Form::atom(Atom::Text(format!("{} {}", ty.name(), text)), range),
            (None, Some(_), None) => Form::atom(Atom::Fixed(fresh(&self.ids), String::new()), range),
            (None, None, _) => Form::of_call(&self.ids, range),
        }
    }

    /// `l op r` as a number of any size.
    fn calc(&self, op: ArithOp, (l, f): (Range, Form), (r, g): (Range, Form)) -> (Range, Option<Form>) {
        let made = Form::of(op, f, g, &self.ids).and_then(|f| Some((f.bounds()?, f)));
        let all = op.on(l, r);
        made.map_or((all, None), |(bounds, f)| (bounds.clip(all), Some(f)))
    }

    /// Bounds that follow from the shape of `e`, before its type `ty` is taken into account, and what it is made of.
    fn value(&self, e: &Expr, ty: Option<IntTy>) -> Option<(Range, Option<Form>)> {
        // Where a result that is too large loses bits, only one that fits is known.
        let exact = |x: (Range, Option<Form>)| Some(x).filter(|(r, _)| r.within(limits(ty)));
        let number = |n: i128| (Range { lo: n, hi: n }, Form::number(n));
        let other = || Some((self.tighter(e)?, None));
        match &e.kind {
            ExprKind::Int(n) => Some((Range { lo: *n, hi: *n }, Some(Form::number(*n)))),
            ExprKind::Ident(n) => match self.var(n) {
                Some(v) => Some((v.range?, v.form.as_deref().cloned())),
                None => self.sigs.const_ranges.get(n).map(|r| (*r, (r.lo == r.hi).then(|| Form::number(r.lo)))),
            },
            ExprKind::Cast(x, _) if self.is_bool(x) => Some((Range { lo: 0, hi: 1 }, None)),
            ExprKind::Cast(x, _) => {
                let (r, f) = self.int(x)?;
                exact((r, Some(f)))
            }
            ExprKind::Unary(UnOp::Neg, x) => Some(self.calc(ArithOp::Sub, number(0), self.int(x)?)),
            // A square is never negative.
            ExprKind::Binary(BinOp::Mul, l, r) if same_number(l, r) => {
                let m = self.range(l)?.magnitude();
                Some((ArithOp::Mul.on(m, m), None))
            }
            ExprKind::Binary(op, l, r) => match (ArithOp::of_bin(*op), &r.kind) {
                (Some(op), _) => Some(self.calc(op, self.int(l)?, self.int(r)?)),
                (None, ExprKind::Int(n @ 0..64)) if *op == BinOp::Shl => exact(self.calc(ArithOp::Mul, self.int(l)?, number(1 << n))),
                _ => other(),
            },
            ExprKind::MethodCall { receiver, method, args } => match (wrapping_op(method), &args[..]) {
                (Some(op), [y]) => exact(self.calc(op, self.int(receiver)?, self.int(&y.expr)?)),
                _ => other(),
            },
            _ => other(),
        }
    }

    /// The bounds of everything that is not a sum or a product.
    fn tighter(&self, e: &Expr) -> Option<Range> {
        match &e.kind {
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Ident(n) if self.var(n).is_some() => None,
                ExprKind::Ident(n) if self.sigs.fn_rets.contains_key(n) => self.sigs.fn_ranges.get(n).copied(),
                ExprKind::Ident(n) => match (shift_builtin(n), &args[..]) {
                    (Some((_, right)), [x, k]) => shifted(right, self.range(&x.expr)?, self.range(&k.expr)?, IntTy::named(&n[4..])),
                    _ => self.limited(self.int_limit_of(callee)?, args),
                },
                _ => None,
            },
            ExprKind::Binary(op, l, r) => {
                let (a, b) = (self.range(l)?, self.range(r)?);
                match op {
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
                    BinOp::Shr | BinOp::Shl => {
                        let Num::Int { ty, .. } = self.num_of(&self.ty(l)) else { return None };
                        shifted(*op == BinOp::Shr, a, b, ty)
                    }
                    _ => None,
                }
            }
            ExprKind::Index(list, _) => self.place(&field_path(list)?)?.1,
            ExprKind::Field(base, f) => match self.ty(base) {
                Ty::Known(TypeExpr::Array(_, ArrayLen::Is(n))) if f == "len" => Some(Range { lo: n as i128, hi: n as i128 }),
                // No slice is longer than `isize::MAX` bytes.
                Ty::Known(TypeExpr::Slice(_) | TypeExpr::Array(..)) | Ty::VecOf(_) if f == "len" => Some(Range { lo: 0, hi: i64::MAX as i128 }),
                Ty::Known(TypeExpr::Named(s, _)) if f == "len" && matches!(s.as_str(), "Vec" | "str") => Some(Range { lo: 0, hi: i64::MAX as i128 }),
                _ => self.place(&field_path(e)?)?.1,
            },
            ExprKind::MethodCall { receiver, method, args } => match (method.as_str(), &args[..]) {
                ("len", _) => Some(Range { lo: 0, hi: i64::MAX as i128 }),
                ("count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros", _) => Some(Range { lo: 0, hi: 64 }),
                ("min", [y]) => Some(self.range(receiver)?.smaller(self.range(&y.expr)?)),
                ("max", [y]) => Some(self.range(receiver)?.larger(self.range(&y.expr)?)),
                ("clamp", [lo, hi]) => {
                    Some(self.range(receiver)?.smaller(self.range(&hi.expr)?).larger(self.range(&lo.expr)?))
                }
                ("abs", []) => Some(self.range(receiver)?.magnitude()),
                _ => None,
            },
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                let branch = |b: &Block, holds| self.under(cond, holds, b).range(plain_tail(b)?);
                Some(branch(then_blk, true)?.join(branch(else_blk, false)?))
            }
            _ => None,
        }
    }

    /// `min`, `max` or `clamp`, if `callee` is the runtime's function of that name for a type of integers.
    pub fn int_limit_of<'e>(&self, callee: &'e Expr) -> Option<&'e str> {
        let ExprKind::Ident(n) = &callee.kind else { return None };
        let own = self.var(n).is_some() || self.sigs.fn_rets.contains_key(n);
        int_limit(n).filter(|_| !own).map(|(what, _)| what)
    }

    /// The result of `min_i32`, `max_i32` or `clamp_i32`.
    fn limited(&self, what: &str, args: &[CallArg]) -> Option<Range> {
        let rs = args.iter().map(|a| self.range(&a.expr)).collect::<Option<Vec<_>>>()?;
        match (what, &rs[..]) {
            ("min", [a, b]) => Some(a.smaller(*b)),
            ("max", [a, b]) => Some(a.larger(*b)),
            ("clamp", [x, lo, hi]) => {
                let r = x.smaller(*hi).larger(*lo);
                // With `lo` above `hi` a number that is not below `lo` gives `hi`.
                Some(if lo.hi <= hi.lo { r } else { r.join(*hi) })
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
        match (self.known(l), self.known(r)) {
            ((Num::Int { ty: a, range: x }, f), (Num::Int { ty: b, range: y }, g)) => {
                self.calc(op, (x, f), (y, g)).0.within(limits(a.or(b)))
            }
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

/// `a >> b` (`right`) or `a << b`. An amount outside the width traps, so there is no value then.
fn shifted(right: bool, a: Range, b: Range, ty: Option<IntTy>) -> Option<Range> {
    if right {
        let (few, many) = (b.lo.clamp(0, 127), b.hi.clamp(0, 127));
        let lo = if a.lo >= 0 { a.lo >> many } else { a.lo >> few };
        let hi = if a.hi >= 0 { a.hi >> few } else { a.hi >> many };
        return Some(Range { lo, hi });
    }
    // A bit that is shifted out is dropped: nothing is known then.
    if a.lo < 0 || b.lo < 0 || b.hi >= 64 || a.hi >= 1i128 << 63 {
        return None;
    }
    let r = Range { lo: a.lo << b.lo, hi: a.hi << b.hi };
    r.within(limits(ty)).then_some(r)
}

/// Both are the same names, numbers, arithmetic and elements of lists, so they have the same value at one moment.
pub fn same_number(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Int(x), ExprKind::Int(y)) => x == y,
        (ExprKind::Ident(x), ExprKind::Ident(y)) => x == y,
        (ExprKind::Field(x, f), ExprKind::Field(y, g)) => f == g && same_number(x, y),
        (ExprKind::Cast(x, t), ExprKind::Cast(y, u)) => t == u && same_number(x, y),
        (ExprKind::Unary(o, x), ExprKind::Unary(p, y)) => o == p && same_number(x, y),
        (ExprKind::Binary(o, x, i), ExprKind::Binary(p, y, k)) => o == p && same_number(x, y) && same_number(i, k),
        (ExprKind::Index(x, i), ExprKind::Index(y, k)) => same_number(x, y) && same_number(i, k),
        _ => false,
    }
}

/// Where the type is not known, only what every integer type holds is safe.
fn limits(ty: Option<IntTy>) -> Range {
    ty.map_or(Range { lo: 0, hi: 127 }, IntTy::limits)
}

/// Whatever follows this block in the block around it does not run.
fn leaves(b: &Block) -> bool {
    match b.stmts.last() {
        Some(Stmt::Ret { .. } | Stmt::Break(_) | Stmt::Cont(_)) => true,
        Some(Stmt::If { then_blk, else_blk: Some(e), .. }) => leaves(then_blk) && leaves(e),
        _ => false,
    }
}

struct CountReturns(usize);

impl Visit for CountReturns {
    fn stmt(&mut self, st: &Stmt) -> bool {
        self.0 += matches!(st, Stmt::Ret { .. }) as usize;
        true
    }
}

/// Collects the bounds of what a function returns.
struct Results {
    env: NumEnv,
    returns: usize,
    all: Option<Range>,
}

impl Results {
    fn add(&mut self, e: &Expr) -> Option<()> {
        let r = self.env.range(e)?;
        self.all = Some(self.all.map_or(r, |a| a.join(r)));
        Some(())
    }

    /// `last`: the value of the block is the value of the function.
    fn block(&mut self, b: &Block, last: bool) -> Option<()> {
        let mark = self.env.mark();
        for (i, st) in b.stmts.iter().enumerate() {
            match st {
                Stmt::Const(c) => self.env.bind_let(&c.name, false, Some(&c.ty), &c.value),
                Stmt::Let { is_ghost: true, .. } => {}
                Stmt::Let { is_mut, name, ty, value, .. } => self.env.bind_let(name, *is_mut, ty.as_ref(), value),
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    self.branch(cond, true, then_blk)?;
                    if let Some(e) = else_blk {
                        self.branch(cond, false, e)?;
                    }
                    self.env.assume_after(st, &b.stmts[i + 1..], b.tail.as_deref());
                }
                Stmt::While { body, .. } => self.block(body, false)?,
                Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                    let mark = self.env.mark();
                    self.env.bind_for(var, start, end, *inclusive);
                    self.block(body, false)?;
                    self.env.leave(mark);
                }
                Stmt::Ret { value, .. } => {
                    self.returns += 1;
                    self.add(value.as_ref()?)?;
                }
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            // `if a { 1 } else { 2 }` at the end of a function may be its value.
            self.add(t).filter(|_| last)?;
        }
        self.env.leave(mark);
        Some(())
    }

    fn branch(&mut self, cond: &Expr, holds: bool, b: &Block) -> Option<()> {
        let mark = self.env.mark();
        self.env.assume(cond, holds, b);
        self.block(b, false)?;
        self.env.leave(mark);
        Some(())
    }
}

fn plain_tail(b: &Block) -> Option<&Expr> {
    if b.stmts.is_empty() { b.tail.as_deref() } else { None }
}

fn wrapping_op(method: &str) -> Option<ArithOp> {
    match method {
        "wrapping_add" => Some(ArithOp::Add),
        "wrapping_sub" => Some(ArithOp::Sub),
        "wrapping_mul" => Some(ArithOp::Mul),
        _ => None,
    }
}

/// Integer methods whose result has the type of the receiver.
fn keeps_type(method: &str) -> bool {
    matches!(
        method,
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg" | "wrapping_shl" | "wrapping_shr"
            | "saturating_add" | "saturating_sub" | "saturating_mul"
            | "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits"
            | "min" | "max" | "clamp" | "abs"
    )
}
