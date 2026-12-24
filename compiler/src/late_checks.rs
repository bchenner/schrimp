//! Finds the loops whose overflow checks can wait until the loop is done.
//!
//! A check that can leave a loop in every iteration keeps LLVM from vectorizing it. In a loop that does
//! nothing but compute and store numbers, nobody can tell whether the program stops in the middle or at
//! the end: codegen lets the arithmetic wrap, notes an overflow in a flag and tests the flag after the
//! loop. What a loop like that has stored by then does not count, which is the rule for every trap in an
//! optimized build.
//!
//! The rule that keeps this sound: a number that may have wrapped never decides about memory or about
//! how long the loop runs. So the loop has a fixed number of iterations, nothing in it leaves early, and
//! each index is covered by a test before the loop (`hoist`) that knows nothing of these numbers.

use std::collections::HashSet;

use crate::ast::*;
use crate::ast_walk::{ParamUses, Visit, callee_name, mentions, name_effects, vector_load, vector_store, walk_block, walk_expr};
use crate::num_ranges::NumEnv;

pub struct LateInput<'a> {
    pub body: &'a Block,
    /// The names in scope just before the body, the loop variable included.
    pub env: &'a NumEnv,
    pub param_uses: ParamUses<'a>,
    pub fns: &'a QuietFns,
    /// Is this a total whose additions `loop_sums` deals with?
    pub is_total: &'a dyn Fn(&str) -> bool,
    /// Proof hints, of which nothing is left when the program runs.
    pub erased: &'a dyn Fn(&Expr) -> bool,
    /// Is this access in bounds for a reason that holds whatever the loop computes?
    pub covered: &'a dyn Fn(&Expr) -> bool,
}

#[derive(Debug)]
pub struct LateLoop {
    /// The names that may differ from one iteration to the next.
    pub varying: HashSet<String>,
    /// The numbers from outside that the loop changes, when it changes nothing else: running it again
    /// from their old values gives the same result.
    pub repeat: Option<Vec<String>>,
}

/// Bodies above this many expressions are not copied once more.
const MAX_REPEATED: usize = 150;

pub fn late_loop(inp: &LateInput) -> Option<LateLoop> {
    let mut v = Quiet { covered: Some(inp.covered), env: Some(inp.env), fns: inp.fns, erased: inp.erased, ok: true, stores: false, size: 0 };
    walk_block(&mut v, inp.body);
    if !v.ok {
        return None;
    }
    let (stores, size) = (v.stores, v.size);
    let mut c = Carried { inp, found: false };
    walk_block(&mut c, inp.body);
    if c.found {
        return None;
    }
    let fx = name_effects(inp.body, inp.param_uses);
    let mut names: Vec<String> = fx.written.iter().filter(|n| inp.env.knows(n) || !fx.bound.contains(*n)).cloned().collect();
    names.sort();
    // A name that the body also binds may be either one of the two.
    let plain = names.iter().all(|n| inp.env.is_plain_number(n) && !fx.bound.contains(n));
    let varying = fx.bound.union(&fx.written).cloned().collect();
    Some(LateLoop { varying, repeat: (!stores && plain && size <= MAX_REPEATED).then_some(names) })
}

/// Does an iteration need a number that the one before it computed, as `h = h * 31 + x` does? No vectors
/// come out of a loop like that, and in it a check at once is cheaper than a late one.
struct Carried<'a> {
    inp: &'a LateInput<'a>,
    found: bool,
}

impl Visit for Carried<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        if let Stmt::Assign { target, op, value, .. } = st {
            if let ExprKind::Ident(n) = &target.kind {
                let is_limit = |e: &Expr| {
                    let args = match &e.kind {
                        ExprKind::Call { callee, args } if callee_name(callee).starts_with("min_") || callee_name(callee).starts_with("max_") => args,
                        ExprKind::MethodCall { method, args, .. } if matches!(method.as_str(), "min" | "max") => args,
                        _ => return false,
                    };
                    args.len() <= 2
                };
                let again = match op {
                    AssignOp::Set => mentions(value, n) && !is_limit(value),
                    AssignOp::BitAnd | AssignOp::BitOr | AssignOp::BitXor => false,
                    _ => true,
                };
                self.found |= again && self.inp.env.knows(n) && !(self.inp.is_total)(n);
            }
        }
        !self.found
    }

    fn expr(&mut self, _: &Expr) -> bool {
        !self.found
    }
}

/// The same value in every iteration of a loop: no name in it is `varying`, and it reads no memory.
pub fn is_fixed(e: &Expr, varying: &HashSet<String>) -> bool {
    struct V<'a>(&'a HashSet<String>, bool);
    impl Visit for V<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            self.1 &= match &e.kind {
                ExprKind::Int(_) | ExprKind::Path(_) | ExprKind::Unary(..) | ExprKind::Binary(..) | ExprKind::Cast(..) => true,
                ExprKind::Ident(n) => !self.0.contains(n),
                ExprKind::Field(x, f) => f == "len" && matches!(x.kind, ExprKind::Ident(_)),
                _ => false,
            };
            self.1
        }
    }
    let mut v = V(varying, true);
    walk_expr(&mut v, e);
    v.1
}

/// What a loop with late checks may call.
#[derive(Debug, Default, Clone)]
pub struct QuietFns {
    /// Functions of the program that only compute.
    quiet: HashSet<String>,
    /// Every function of the program: one of them may have the name of a runtime function.
    all: HashSet<String>,
}

/// The functions of a program that take numbers and give a number back, without a loop, an index or
/// anything else that a wrong argument could turn into more than a wrong result.
pub fn quiet_fns(prog: &Program) -> QuietFns {
    let number = |t: &TypeExpr| matches!(t, TypeExpr::Named(n, a) if a.is_empty() && (is_number(n) || simd_type(n).is_some()));
    let all: Vec<&FnDecl> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f) } else { None }).collect();
    let mut found = QuietFns { quiet: HashSet::new(), all: all.iter().map(|f| f.sig.name.clone()).collect() };
    let fns: Vec<&FnDecl> = all
        .into_iter()
        .filter(|f| !f.sig.is_gpu && f.sig.type_params.is_empty() && f.sig.attrs.is_empty() && number(&f.sig.ret))
        .filter(|f| f.sig.params.iter().all(|p| p.mode == ParamMode::Read && number(&p.ty)))
        .collect();
    // A function joins once all it calls have joined, so one that calls itself never does.
    loop {
        let more: Vec<String> = fns
            .iter()
            .filter(|f| !found.quiet.contains(&f.sig.name))
            .filter(|f| {
                let mut v = Quiet { covered: None, env: None, fns: &found, erased: &|_| false, ok: true, stores: false, size: 0 };
                walk_block(&mut v, &f.body);
                f.sig.contracts.iter().for_each(|c| walk_expr(&mut v, &c.expr));
                v.ok && !v.stores
            })
            .map(|f| f.sig.name.clone())
            .collect();
        if more.is_empty() {
            return found;
        }
        found.quiet.extend(more);
    }
}

pub fn is_number(ty: &str) -> bool {
    matches!(
        ty,
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "Index" | "f32" | "f64" | "bool"
    )
}

/// Runtime functions on plain numbers and small vectors.
fn is_quiet_builtin(name: &str) -> bool {
    matches!(name, "vec2" | "vec3" | "vec4" | "dot2" | "dot3" | "dot4" | "len2" | "len3" | "norm2" | "norm3" | "cross3")
        || name.rsplit_once('_').is_some_and(|(what, ty)| {
            matches!(ty, "f32" | "f64" | "i64" | "u32" | "i32" | "u64" | "v2" | "v3" | "v4")
                && matches!(
                    what,
                    "min" | "max" | "abs" | "clamp" | "floor" | "ceil" | "round" | "trunc" | "fract" | "sqrt" | "sin" | "cos" | "tan"
                        | "pow" | "exp" | "log" | "atan2" | "mix" | "smoothstep" | "scale" | "shl" | "shr" | "rotl" | "rotr"
                )
        })
}

/// Methods that may change what they are called on, or that a wrapped number could make run for long.
fn is_quiet_method(name: &str) -> bool {
    matches!(
        name,
        "min" | "max" | "clamp" | "abs" | "signum" | "sqrt" | "floor" | "ceil" | "round" | "trunc" | "fract" | "mul_add" | "neg"
            | "add" | "sub" | "mul" | "div" | "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "and" | "or" | "xor" | "not" | "select"
            | "shl" | "shr" | "swizzle" | "shuffle" | "lane" | "with_lane" | "hsum" | "sat_add" | "sat_sub" | "widen_lo" | "widen_hi"
            | "narrow" | "to_f32" | "to_i32" | "to_u32" | "any" | "all" | "wrapping_add" | "wrapping_sub" | "wrapping_mul"
            | "wrapping_neg" | "wrapping_shl" | "wrapping_shr" | "saturating_add" | "saturating_sub" | "saturating_mul"
            | "rotate_left" | "rotate_right" | "swap_bytes" | "reverse_bits" | "count_ones" | "count_zeros" | "leading_zeros"
            | "trailing_zeros" | "is_nan" | "is_finite" | "is_infinite" | "to_bits" | "abs_diff" | "len"
    )
}

struct Quiet<'a> {
    /// `None` in a function, where no index is allowed.
    covered: Option<&'a dyn Fn(&Expr) -> bool>,
    /// The names in scope before the loop. A closure can have the name of a function.
    env: Option<&'a NumEnv>,
    fns: &'a QuietFns,
    erased: &'a dyn Fn(&Expr) -> bool,
    ok: bool,
    /// Writes to memory, not only to numbers.
    stores: bool,
    size: usize,
}

impl Quiet<'_> {
    fn covers(&self, e: &Expr) -> bool {
        self.covered.is_some_and(|f| f(e))
    }

    fn calls(&self, name: &str) -> bool {
        let known = if self.fns.all.contains(name) { self.fns.quiet.contains(name) } else { is_quiet_builtin(name) };
        known && !self.env.is_some_and(|env| env.knows(name))
    }
}

impl Visit for Quiet<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        if matches!(st, Stmt::Expr(e) if (self.erased)(e)) {
            return false;
        }
        self.ok &= match st {
            Stmt::Let { .. } | Stmt::If { .. } | Stmt::Cont(_) | Stmt::Expr(_) | Stmt::GhostBlock { .. } => true,
            Stmt::Assign { target, .. } => {
                self.stores |= !matches!(target.kind, ExprKind::Ident(_));
                true
            }
            // Leaving a function early is part of its result. Leaving the loop would skip the test after it.
            Stmt::Ret { .. } => self.covered.is_none(),
            Stmt::Break(_) | Stmt::While { .. } | Stmt::ForRange { .. } => false,
        };
        self.ok
    }

    fn expr(&mut self, e: &Expr) -> bool {
        self.size += 1;
        self.ok &= match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Ident(_)
            | ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Cast(..)
            | ExprKind::Field(..)
            | ExprKind::IfExpr { .. }
            | ExprKind::Match { .. }
            | ExprKind::Block(_) => true,
            ExprKind::Path(p) => p.len() == 2 && (simd_type(&p[0]).is_some() || is_number(&p[0])),
            ExprKind::Index(..) => self.covers(e),
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Ident(n) => self.calls(n),
                ExprKind::Path(p) if p.len() == 2 && simd_type(&p[0]).is_some() => vector_load(callee, args).is_none() || self.covers(e),
                _ => false,
            },
            ExprKind::MethodCall { method, args, .. } => {
                if vector_store(method, args).is_some() {
                    self.stores = true;
                    self.covers(e)
                } else {
                    is_quiet_method(method) && args.iter().all(|a| a.mode == ParamMode::Read)
                }
            }
            ExprKind::Str(_)
            | ExprKind::SliceIndex { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::ArrayLit(_)
            | ExprKind::Supervise { .. }
            | ExprKind::Comptime(_)
            | ExprKind::Closure { .. }
            | ExprKind::Try(_) => false,
        };
        self.ok
    }
}
