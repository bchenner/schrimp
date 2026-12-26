//! Keeps two faults of LLVM away from the program, in every build.
//!
//! **A division in some rounds only.** LLVM makes vectors of
//!
//! ```text
//! for i in 0..m { out[i] = if c[i] > 5 { xs[(i + k) % n] } else { xs[0] }; }
//! ```
//!
//! by working out the remainder for the rounds that need it. Since LLVM 23 (Rust 1.99) it does so for the first of
//! four rounds only where the result is an address, and reads anything for the others: in WebAssembly with SIMD, and on
//! x86-64 with AVX-512 (<https://github.com/llvm/llvm-project/issues/244178>). A loop with a compiler fence in it never
//! becomes vectors, so such a division gets one: `__smp_alone`. A division that every round of a long loop does is not
//! touched. There the fence would cost speed (measured up to 1.6 times, and more with SVE), and the fault is not in it.
//!
//! **`(x << a) >> b` in 16 or 8 bits.** WebAssembly has no vectors with an amount for each number, so LLVM shifts one number
//! after the other, in 32 bits, and forgets to cut to 16 between the two shifts
//! (<https://github.com/llvm/llvm-project/issues/236748>). It happens without a loop as well, where a fence does not
//! help. So `x << a` goes through memory there: `__smp_apart`, which does nothing on other machines.
//!
//! Neither asks whether the result really becomes an address or a vector. Too many guards cost a little time, one too
//! few gives a wrong number.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{Visit, VisitMut, field_path, place_root, walk_block, walk_block_mut, walk_expr, walk_expr_mut, walk_stmt_mut};
use crate::counted_loops::Maker;
use crate::typeck::Ty;
use crate::typed::Facts;

/// The function of the runtime that a value goes through between two shifts.
pub const APART: &str = "__smp_apart";

/// Runs before the passes that change loops, on what the program says.
pub fn keep_apart(prog: &mut Program, facts: &mut Facts) {
    let mut alone = HashSet::new();
    for (name, body) in bodies(prog) {
        let mut r = Rounds { of: &name, facts, lets: HashMap::new(), every: false, left: false, returned: false, found: HashSet::new() };
        walk_block(&mut r, body);
        alone.extend(r.found);
    }
    facts.alone = alone;
    split_shifts(prog, facts);
}

/// The code that runs on the CPU, with the names that the facts about it go by.
fn bodies(prog: &Program) -> Vec<(String, &Block)> {
    let one = |i| match i {
        &Item::Fn(ref f) if !f.sig.is_gpu => Some((f.sig.name.clone(), &f.body)),
        &Item::Test(ref t) => Some((format!("test {}", t.name), &t.body)),
        _ => None,
    };
    prog.items.iter().filter_map(one).collect()
}

/// `a / b`, `a % b` and the methods that divide.
pub fn is_division(e: &Expr) -> bool {
    divisor(e).is_some()
}

fn divisor(e: &Expr) -> Option<(&Expr, &Expr)> {
    match &e.kind {
        ExprKind::Binary(BinOp::Div | BinOp::Mod, l, r) => Some((l, r)),
        ExprKind::MethodCall { receiver, method, args } => {
            let divides = matches!(
                method.as_str(),
                "wrapping_div" | "wrapping_rem" | "saturating_div" | "checked_div" | "checked_rem" | "div_euclid" | "rem_euclid" | "div_ceil" | "next_multiple_of"
            );
            Some((receiver, &args.first().filter(|_| divides)?.expr))
        }
        _ => None,
    }
}

/// A result of this type can become an address without another step. Text, vectors and floats cannot.
fn can_be_place(t: &Ty) -> bool {
    match t {
        Ty::Int(n) => !is_short(n),
        Ty::AnyInt | Ty::Unknown | Ty::Param(_) | Ty::Var(_) => true,
        _ => false,
    }
}

fn is_short(name: &str) -> bool {
    matches!(name, "u8" | "i8" | "u16" | "i16")
}

/// What the ends of a loop are counted from.
#[derive(PartialEq)]
enum Base {
    /// The compiler can work the number out.
    Known,
    From(String),
    Other,
}

/// Finds the divisions that do not run in every round of a long loop.
struct Rounds<'a> {
    of: &'a str,
    facts: &'a Facts,
    /// The values of names that do not change.
    lets: HashMap<String, Expr>,
    /// This code runs in every round. A function does not know who calls it: it may become a part of a loop, and run
    /// there in some rounds.
    every: bool,
    /// The round, or the function, may have ended before this place.
    left: bool,
    returned: bool,
    found: HashSet<(usize, usize)>,
}

impl Rounds<'_> {
    fn sometimes(&mut self, walk: impl FnOnce(&mut Self)) {
        let every = std::mem::replace(&mut self.every, false);
        walk(self);
        self.every = every;
    }

    fn rounds(&mut self, long: bool, body: &Block) {
        let (every, left) = (self.every, self.left);
        // LLVM writes a short loop out, and then it is a part of the code around it.
        self.every = long || every;
        self.left &= !long;
        walk_block(self, body);
        (self.every, self.left) = (every, left || self.returned);
    }

    fn is_known(&self, e: &Expr) -> bool {
        self.bases(e, 0) == [Base::Known]
    }

    fn bases(&self, e: &Expr, depth: usize) -> Vec<Base> {
        let of = |x: &Expr| self.bases(x, depth + 1);
        let known = |x: &Expr| of(x) == [Base::Known];
        let whole = || vec![text(e).map_or(Base::Other, Base::From)];
        if depth > 12 {
            return vec![Base::Other];
        }
        match &e.kind {
            ExprKind::Int(_) => vec![Base::Known],
            ExprKind::Ident(n) if self.facts.is_const(n) => vec![Base::Known],
            ExprKind::Ident(n) => match self.lets.get(n).map(of) {
                Some(b) if !b.contains(&Base::Other) => b,
                _ => whole(),
            },
            ExprKind::Cast(x, _) | ExprKind::Unary(_, x) => of(x),
            // `(i + 4).min(n)`: no more than four rounds from `i` on.
            ExprKind::MethodCall { receiver, method, args } if method == "min" && args.len() == 1 => {
                let mut all = of(receiver);
                all.extend(of(&args[0].expr));
                all
            }
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Ident(n) if n.starts_with("min")) => args.iter().flat_map(|a| of(&a.expr)).collect(),
            ExprKind::Binary(BinOp::Add | BinOp::Sub, l, r) if known(r) => of(l),
            ExprKind::Binary(BinOp::Add, l, r) if known(l) => of(r),
            ExprKind::Binary(BinOp::BitAnd | BinOp::Mod, l, r) if known(l) || known(r) => vec![Base::Known],
            ExprKind::Binary(_, l, r) if known(l) && known(r) => vec![Base::Known],
            _ => whole(),
        }
    }

    fn is_short(&self, start: &Expr, end: &Expr) -> bool {
        let start = self.bases(start, 0);
        self.bases(end, 0).iter().any(|b| start.contains(b))
    }

    /// `while i < n`: nothing says that there are a few rounds only.
    fn is_long(&self, cond: &Expr) -> bool {
        fn plain(r: &Rounds, e: &Expr, depth: usize) -> bool {
            match &e.kind {
                ExprKind::Ident(n) => !r.facts.is_const(n) && r.lets.get(n).is_none_or(|x| depth < 12 && plain(r, x, depth + 1)),
                ExprKind::Field(..) => field_path(e).is_some(),
                ExprKind::Cast(x, _) => plain(r, x, depth),
                _ => false,
            }
        }
        matches!(&cond.kind, ExprKind::Binary(BinOp::Lt | BinOp::Le, _, end) if plain(self, end, 0))
    }

    /// The result of a division right in here is no address.
    fn no_place(&mut self, e: &Expr) {
        let mut x = e;
        // `typed.rs` writes the type around it.
        while let ExprKind::Cast(inner, _) = &x.kind {
            x = inner;
        }
        match divisor(x) {
            Some((l, r)) => {
                walk_expr(self, l);
                walk_expr(self, r);
            }
            None => walk_expr(self, e),
        }
    }
}

impl Visit for Rounds<'_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Let { is_ghost: true, .. } => return false,
            Stmt::Let { is_mut, name, value, .. } => {
                walk_expr(self, value);
                match is_mut {
                    false => self.lets.insert(name.clone(), value.clone()),
                    true => self.lets.remove(name),
                };
            }
            Stmt::Assign { target, op, value, span } => {
                if matches!(op, AssignOp::Div | AssignOp::Mod) && can_be_place(self.facts.type_of(self.of, target.span)) && !self.is_known(value) && !(self.every && !self.left) {
                    self.found.insert((span.start, span.end));
                }
                return true;
            }
            Stmt::If { cond, then_blk, else_blk, .. } => {
                walk_expr(self, cond);
                self.sometimes(|r| {
                    walk_block(r, then_blk);
                    else_blk.iter().for_each(|b| walk_block(r, b));
                });
            }
            Stmt::While { cond, body, .. } => {
                walk_expr(self, cond);
                self.rounds(self.is_long(cond), body);
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                walk_expr(self, start);
                // The end is only compared with, and `start` is the first index.
                self.no_place(end);
                let short = self.is_short(start, end);
                self.lets.remove(var);
                self.rounds(!short, body);
            }
            Stmt::Ret { value, .. } => {
                value.iter().for_each(|x| walk_expr(self, x));
                (self.left, self.returned) = (true, true);
            }
            Stmt::Break(_) | Stmt::Cont(_) => self.left = true,
            _ => return true,
        }
        false
    }

    fn expr(&mut self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                walk_expr(self, cond);
                self.sometimes(|r| [then_blk, else_blk].into_iter().for_each(|b| walk_block(r, b)));
            }
            ExprKind::Match { scrutinee, arms } => {
                walk_expr(self, scrutinee);
                self.sometimes(|r| arms.iter().for_each(|a| walk_expr(r, &a.body)));
            }
            ExprKind::Binary(BinOp::And | BinOp::Or, l, r) => {
                walk_expr(self, l);
                self.sometimes(|s| walk_expr(s, r));
            }
            ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, l, r) => {
                self.no_place(l);
                self.no_place(r);
            }
            ExprKind::Cast(x, TypeExpr::Named(n, _)) if is_short(n) || matches!(n.as_str(), "f32" | "f64") => self.no_place(x),
            ExprKind::Closure { body, .. } => self.sometimes(|r| walk_expr(r, body)),
            ExprKind::Try(x) => {
                walk_expr(self, x);
                (self.left, self.returned) = (true, true);
            }
            _ => {
                if let Some((l, r)) = divisor(e) {
                    if can_be_place(self.facts.type_of(self.of, l.span)) && !self.is_known(r) && !(self.every && !self.left) {
                        self.found.insert((e.span.start, e.span.end));
                    }
                }
                return true;
            }
        }
        false
    }
}

/// The same text for the same value, or `None` for something that a call works out.
fn text(e: &Expr) -> Option<String> {
    Some(match &e.kind {
        ExprKind::Int(n) => n.to_string(),
        ExprKind::Ident(n) => n.clone(),
        ExprKind::Field(x, f) => format!("{}.{f}", text(x)?),
        ExprKind::Index(l, r) => format!("{}[{}]", text(l)?, text(r)?),
        ExprKind::Cast(x, _) => text(x)?,
        ExprKind::Binary(op, l, r) => format!("({} {} {})", text(l)?, op.as_str(), text(r)?),
        _ => return None,
    })
}

/// Which shift, of what, and by how much: `x << k`, `x.wrapping_shl(k)`, `shl_u32(x, k)`.
struct Shift<'a> {
    right: bool,
    x: &'a Expr,
    by: &'a Expr,
}

/// What a value was made with.
#[derive(Clone, Copy, Default, PartialEq)]
struct Made {
    /// A shift to the left by an amount that only the run knows.
    shift: bool,
    /// And after it something that leaves 16 or 8 bits: the type, or `& 0xffff`. After `& 0x1ff` the numbers are right,
    /// because LLVM has to keep that.
    cut: bool,
    /// It may be a number that `&` or `%` cuts to 16 or 8 bits with.
    limit: bool,
}

impl Made {
    fn and(self, o: Made) -> Made {
        Made { shift: self.shift || o.shift, cut: self.cut || o.cut, limit: self.limit || o.limit }
    }
}

/// The name for what a function gives back.
const RESULT: &str = "";

struct Shifts<'a> {
    facts: &'a mut Facts,
    /// The functions of the program: the names of their parameters, and which of them they write to.
    params: HashMap<String, Vec<(String, bool)>>,
    /// What the names in each function may stand for, anywhere in it. A list or a struct counts as a whole.
    names: HashMap<String, HashMap<String, Made>>,
    /// The function that is looked at.
    of: String,
}

fn split_shifts(prog: &mut Program, facts: &mut Facts) {
    let writes = |p: &Param| matches!(p.mode, ParamMode::Mut | ParamMode::Out);
    let params = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some((f.sig.name.clone(), f.sig.params.iter().map(|p| (p.name.clone(), writes(p))).collect())) } else { None });
    let mut s = Shifts { facts, params: params.collect(), names: HashMap::new(), of: String::new() };
    loop {
        let mut changed = false;
        for (name, body) in bodies(prog) {
            s.of = name;
            let mut n = Names { s: &s, found: Vec::new() };
            walk_block(&mut n, body);
            if let Some(e) = &body.tail {
                n.gets(RESULT, s.made(e));
            }
            for (of, name, made) in n.found {
                let at = s.names.entry(of).or_default().entry(name).or_default();
                changed |= at.and(made) != *at;
                *at = at.and(made);
            }
        }
        if !changed {
            break;
        }
    }
    for item in &mut prog.items {
        let (name, body) = match item {
            Item::Fn(f) if !f.sig.is_gpu => (f.sig.name.clone(), &mut f.body),
            Item::Test(t) => (format!("test {}", t.name), &mut t.body),
            _ => continue,
        };
        s.of = name;
        walk_block_mut(&mut s, body);
    }
}

impl Shifts<'_> {
    fn shift<'e>(&self, e: &'e Expr) -> Option<Shift<'e>> {
        match &e.kind {
            ExprKind::Binary(op @ (BinOp::Shl | BinOp::Shr), x, by) => Some(Shift { right: *op == BinOp::Shr, x, by }),
            ExprKind::MethodCall { receiver, method, args } => {
                let right = match method.as_str() {
                    "wrapping_shl" | "checked_shl" => false,
                    "wrapping_shr" | "checked_shr" => true,
                    _ => return None,
                };
                Some(Shift { right, x: receiver, by: &args.first()?.expr })
            }
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(n) = &callee.kind else { return None };
                let (_, right) = shift_builtin(n).filter(|_| !self.params.contains_key(n))?;
                Some(Shift { right, x: &args.first()?.expr, by: &args.get(1)?.expr })
            }
            _ => None,
        }
    }

    fn is_fixed(&self, by: &Expr) -> bool {
        match &by.kind {
            ExprKind::Int(_) => true,
            ExprKind::Ident(n) => self.facts.is_const(n),
            ExprKind::Cast(x, _) => self.is_fixed(x),
            _ => false,
        }
    }

    /// The number in the text, or a constant, is one of these.
    fn may_be(&self, e: &Expr, of: &[i128]) -> bool {
        match &e.kind {
            ExprKind::Int(n) => of.contains(n),
            ExprKind::Cast(x, _) => self.may_be(x, of),
            _ => self.is_number(e),
        }
    }

    /// Numbers of the text alone, with something to work out.
    fn is_number(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) => true,
            ExprKind::Ident(n) => self.facts.is_const(n),
            ExprKind::Cast(x, _) | ExprKind::Unary(_, x) => self.is_number(x),
            ExprKind::Binary(_, l, r) => self.is_number(l) && self.is_number(r),
            _ => false,
        }
    }

    fn is_narrow(&self, x: &Expr) -> bool {
        match self.facts.type_of(&self.of, x.span) {
            Ty::Int(n) => is_cut(n),
            Ty::Unknown | Ty::Param(_) | Ty::Var(_) => true,
            _ => false,
        }
    }

    fn made(&self, e: &Expr) -> Made {
        let mut m = Makes { s: self, made: Made::default() };
        walk_expr(&mut m, e);
        m.made
    }

    fn named(&self, of: &str, name: &str) -> Made {
        self.names.get(of).and_then(|n| n.get(name)).copied().unwrap_or_default()
    }

    /// `x` is shifted to the right by `by`, and LLVM may forget to cut it before.
    fn needs_guard(&self, x: &Expr, by: &Expr) -> bool {
        let made = self.made(x);
        !self.is_fixed(by) && made.shift && (made.cut || self.is_narrow(x))
    }

    fn apart(&mut self, x: Expr, m: &mut Maker) -> Expr {
        let ty = self.facts.type_of(&self.of, x.span).clone();
        let callee = Box::new(m.name(APART));
        let e = m.new(ExprKind::Call { callee, args: vec![CallArg { mode: ParamMode::Read, expr: x }] });
        self.facts.set_type(&self.of, e.span, ty);
        e
    }
}

/// Signed numbers of 16 and 8 bits are right: there LLVM copies the sign in between.
fn is_cut(name: &str) -> bool {
    matches!(name, "u16" | "u8")
}

/// Puts the guards in.
impl VisitMut for Shifts<'_> {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr_mut(self, e);
        if !self.shift(e).is_some_and(|s| s.right && self.needs_guard(s.x, s.by)) {
            return;
        }
        let mut m = Maker::at(e.span);
        let x = match &mut e.kind {
            ExprKind::Binary(_, x, _) | ExprKind::MethodCall { receiver: x, .. } => &mut **x,
            ExprKind::Call { args, .. } => &mut args[0].expr,
            _ => return,
        };
        let nothing = Expr { kind: ExprKind::Bool(false), span: x.span };
        let was = std::mem::replace(x, nothing);
        *x = self.apart(was, &mut m);
    }

    /// `x >>= k` becomes `x = apart(x) >> k`.
    fn stmt(&mut self, st: &mut Stmt) {
        walk_stmt_mut(self, st);
        let Stmt::Assign { target, op: op @ AssignOp::Shr, value, span } = st else { return };
        // Without a text there is a call in the index, which must not run twice.
        if !self.needs_guard(target, value) || text(target).is_none() {
            return;
        }
        let mut m = Maker::at(*span);
        let ty = self.facts.type_of(&self.of, target.span).clone();
        let x = self.apart(target.clone(), &mut m);
        let by = std::mem::replace(value, Expr { kind: ExprKind::Bool(false), span: *span });
        *value = m.new(ExprKind::Binary(BinOp::Shr, Box::new(x), Box::new(by)));
        self.facts.set_type(&self.of, value.span, ty);
        *op = AssignOp::Set;
    }
}

/// What an expression is made with.
struct Makes<'a, 'b> {
    s: &'a Shifts<'b>,
    made: Made,
}

impl Visit for Makes<'_, '_> {
    fn expr(&mut self, e: &Expr) -> bool {
        let s = self.s;
        let cut = |m: Made| Made { cut: m.cut || m.shift, ..m };
        let made = match &e.kind {
            ExprKind::Ident(n) if s.facts.is_const(n) => Made { limit: true, ..Made::default() },
            ExprKind::Ident(n) => s.named(&s.of, n),
            ExprKind::Int(n) => Made { limit: matches!(n, 255 | 256 | 65535 | 65536), ..Made::default() },
            ExprKind::Cast(x, TypeExpr::Named(n, _)) if is_cut(n) => cut(s.made(x)),
            // What says where to read is not in what is read.
            ExprKind::Index(x, _) | ExprKind::SliceIndex { base: x, .. } => s.made(x),
            ExprKind::Binary(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or, ..) => Made::default(),
            ExprKind::Binary(op, l, r) if !op.is_shift() => {
                let (l, r) = (s.made(l), s.made(r));
                let cuts = matches!(op, BinOp::BitAnd | BinOp::Mod) && (l.shift && r.limit || r.shift && l.limit);
                let both = l.and(r);
                // `65536 - 1`
                Made { limit: s.is_number(e), ..if cuts { cut(both) } else { both } }
            }
            ExprKind::IfExpr { then_blk, else_blk, .. } => {
                walk_block(self, then_blk);
                walk_block(self, else_blk);
                return false;
            }
            ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(n) if s.params.contains_key(n)) => {
                let ExprKind::Ident(n) = &callee.kind else { return true };
                s.named(n, RESULT)
            }
            _ => match s.shift(e) {
                Some(Shift { right, x, by }) if s.is_fixed(by) => {
                    let m = s.made(x);
                    // `x << 16 >> 16` is `x & 0xffff`.
                    if right && s.may_be(by, &[16, 24, 48, 56]) { cut(m) } else { m }
                }
                Some(Shift { right, x, .. }) => {
                    let m = s.made(x);
                    Made { shift: m.shift || !right, cut: m.cut || !right && s.is_narrow(x), limit: false }
                }
                None => return true,
            },
        };
        self.made = self.made.and(made);
        false
    }
}

/// Finds what the names of a function stand for.
struct Names<'a, 'b> {
    s: &'a Shifts<'b>,
    /// The function, the name in it, and what it gets.
    found: Vec<(String, String, Made)>,
}

impl Names<'_, '_> {
    fn gets(&mut self, name: &str, made: Made) {
        if made != Made::default() {
            self.found.push((self.s.of.clone(), name.to_string(), made));
        }
    }
}

impl Visit for Names<'_, '_> {
    fn stmt(&mut self, st: &Stmt) -> bool {
        match st {
            Stmt::Let { name, value, .. } => self.gets(name, self.s.made(value)),
            Stmt::Assign { target, op, value, .. } => {
                if let Some(n) = place_root(target) {
                    let shift = *op == AssignOp::Shl && !self.s.is_fixed(value);
                    let old = self.s.named(&self.s.of, n);
                    let new = self.s.made(value);
                    let cut = matches!(op, AssignOp::BitAnd | AssignOp::Mod) && old.shift && new.limit || shift && self.s.is_narrow(target);
                    // The amount of a shift, and what a remainder is taken of, are not in the result.
                    let new = if matches!(op, AssignOp::Shl | AssignOp::Shr | AssignOp::Mod) { Made::default() } else { new };
                    self.gets(n, Made { limit: new.limit && *op == AssignOp::Set, ..new.and(Made { shift, cut, limit: false }) });
                }
            }
            Stmt::Ret { value: Some(e), .. } => self.gets(RESULT, self.s.made(e)),
            _ => {}
        }
        true
    }

    fn expr(&mut self, e: &Expr) -> bool {
        let s = self.s;
        let (on, args) = match &e.kind {
            ExprKind::Match { scrutinee, arms } => {
                let made = s.made(scrutinee);
                for a in arms {
                    if let Pattern::Ident(n) | Pattern::EnumVariant { bind: Some(n), .. } = &a.pattern {
                        self.gets(n, made);
                    }
                }
                return true;
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(f) = &callee.kind {
                    if let Some(params) = s.params.get(f) {
                        for ((p, writes), a) in params.iter().zip(args) {
                            self.found.push((f.clone(), p.clone(), s.made(&a.expr)));
                            if let Some(n) = place_root(&a.expr).filter(|_| *writes) {
                                self.gets(n, s.named(f, p));
                            }
                        }
                        return true;
                    }
                }
                (None, args)
            }
            ExprKind::MethodCall { receiver, args, .. } => (Some(&**receiver), args),
            _ => return true,
        };
        // `xs.push(x << a)`, `xs.map(|x| x >> b)`: anything may get into a list. A method of a number changes nothing.
        let parts: Vec<&Expr> = on.into_iter().chain(args.iter().map(|a| &a.expr)).collect();
        let made = parts.iter().fold(Made::default(), |m, x| m.and(s.made(x)));
        for x in parts {
            if let ExprKind::Closure { params, .. } = &x.kind {
                params.iter().for_each(|p| self.gets(p, made));
            } else if let Some(n) = place_root(x).filter(|_| !matches!(s.facts.type_of(&s.of, x.span), Ty::Int(_) | Ty::AnyInt | Ty::Float(_) | Ty::AnyFloat | Ty::Bool)) {
                self.gets(n, made);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::typed::with_number_types;

    fn guarded(src: &str) -> (Vec<String>, String) {
        let (mut prog, mut facts) = with_number_types(&Parser::new(lex(src).0).parse_program());
        keep_apart(&mut prog, &mut facts);
        let mut alone: Vec<String> = facts.alone.iter().map(|&(a, b)| src[a..b].to_string()).collect();
        alone.sort();
        (alone, format!("{:?}", prog.items))
    }

    fn alone(body: &str) -> Vec<String> {
        guarded(&format!("fn f(xs: []u32, c: []u32, mut out: []u32, n: usize, k: usize, m: usize) {{ {body} }}")).0
    }

    #[test]
    fn a_division_in_some_rounds_stands_alone() {
        for (body, want) in [
            ("for i in 0..m { out[i] = if c[i] > 5 { xs[(i + k) % n] } else { xs[0] }; }", vec!["(i + k) % n"]),
            ("for i in 0..m { if c[i] > 5 { cont; } out[i] = xs[i / n]; }", vec!["i / n"]),
            ("for i in 0..m { if c[i] > 5 && xs[i % n] > 3 { out[i] = 1; } }", vec!["i % n"]),
            ("for i in 0..m { if c[i] > 5 { let mut j = i; j %= n; out[i] = xs[j]; } }", vec!["j %= n"]),
            ("for i in 0..m { if c[i] > 5 { for j in i..i + 4 { out[i] = xs[j % n]; } } }", vec!["j % n"]),
            ("for i in 0..m { if c[i] > 5 { let e = 3; for j in 0..e { out[i] = xs[j % n]; } } }", vec!["j % n"]),
            ("for i in 0..m { if c[i] > 5 { for j in k..(k + 4).min(m) { out[i] = xs[j % n]; } } }", vec!["j % n"]),
            ("for j in k / n..m { out[j] = 0; }", vec!["k / n"]),
            // The function may become a part of a loop.
            ("out[0] = xs[k % n];", vec!["k % n"]),
        ] {
            assert_eq!(alone(body), want, "{body}");
        }
    }

    #[test]
    fn other_divisions_do_not() {
        for body in [
            "for i in 0..m { out[i] = xs[(i + k) % n]; }",
            "for i in 0..m { if c[i] > 5 { for j in 0..m { out[j] = xs[j % n]; } } }",
            "let mut i: usize = 0; while i < m { out[i] = xs[i % n]; i += 1; }",
            "for i in 0..m { if c[i] > 5 { out[i] = xs[i % 16] + xs[i / 4]; } }",
            "for j in 0..m / n { out[j] = xs[j]; }",
            "for i in 0..m { if i % n == 0 { out[i] = 1; } }",
            "for i in 0..m { if c[i] > 5 && i % n == 0 { out[i] = 1; } }",
            "for i in 0..m { if c[i] > 5 { out[i] = ((c[i] as f32) / (n as f32)) as u32; } }",
            "for i in 0..m { if c[i] > 5 { out[i] = ((c[i] / xs[i]) as u8) as u32; } }",
        ] {
            assert_eq!(alone(body), Vec::<String>::new(), "{body}");
        }
    }

    #[test]
    fn a_value_between_two_shifts_goes_through_memory() {
        let has = |src: &str| guarded(src).1.contains(APART);
        let one = |body: &str| has(&format!("fn f(x: u16, w: u32, a: u32, b: u32) u32 {{ {body} }}"));
        for body in [
            "ret ((x << a) >> b) as u32;",
            "ret x.wrapping_shl(a).wrapping_shr(b) as u32;",
            "ret shr_u32(shl_u32(w, a) & 65535, b);",
            "ret (((w << a) as u16) >> b) as u32;",
            "let y = x << a; let z = y; ret (z >> b) as u32;",
            "let mut y = x; y <<= a; y >>= b; ret y as u32;",
            "let ys = [x << a, x]; ret (ys[0] >> b) as u32;",
            "let mut ys: Vec[u16] = []; ys.push(x << a); ret (ys[0] >> b) as u32;",
            "let y = w << a; let z = y & 65535; ret z >> b;",
            "let m: u32 = 65535; let mut y = w << a; y &= m; ret y >> b;",
            "ret ((w << a) % 256) >> b;",
            "ret ((w << a) & (65536 - 1)) >> b;",
            "ret (((w << a) << 16) >> 16) >> b;",
        ] {
            assert!(one(body), "{body}");
        }
        for body in [
            "ret ((x << 3) >> b) as u32;",
            "ret ((x << a) >> 3) as u32;",
            "ret (w << a) | (w >> b);",
            "ret (w << a) >> b;",
            "ret ((w & 255) << a) >> b;",
            "ret ((w << a) & 511) >> b;",
            "let m = (1 << a) - 1; ret (w & m) >> b;",
            "let xs = [w, 3]; ret xs[((w << a) & 255) as usize] >> b;",
            "let c = (w << a) >> 8; ret c >> b;",
            "let c = (x << a) as u32; ret w.wrapping_shr(c & 15).wrapping_shr(b);",
            "ret (x >> b) as u32;",
        ] {
            assert!(!one(body), "{body}");
        }
        assert!(has("fn up(x: u16, a: u32) u16 { ret x << a; } fn f(x: u16, a: u32, b: u32) u16 { ret up(x, a) >> b; }"));
        assert!(has("fn low(x: u32, m: u32) u32 { ret x & m; } fn f(x: u32, a: u32, b: u32) u32 { ret low(x << a, 65535) >> b; }"));
        assert!(has("fn down(x: u16, b: u32) u16 { ret x >> b; } fn f(x: u16, a: u32, b: u32) u16 { ret down(x << a, b); }"));
    }
}
