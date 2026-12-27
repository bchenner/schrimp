//! Writes the number types of a function down before Rust code is made from it.
//!
//! rustc looks at a function from top to bottom, and wants the type of `h` before `h.wrapping_mul(3)`
//! (`E0689`), also if a later line fixes it. The type checker has seen the whole function. The written
//! types also give the overflow and bounds analysis of the code generator more to go by, so lists of
//! plain values get theirs too.
//!
//! `[a, b]` can be a `Vec` or an array. An array gets its type written around it: `[a, b] as [T; 2]`,
//! which is not something a program can write itself.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::counted_loops::Maker;
use crate::ownership::{Ownership, check_ownership};
use crate::parser::for_each;
use crate::span::Span;
use crate::typeck::{Ty, TypeInfo, check_types, is_known};

/// What the checks found out about a program, for the code generator. Functions go by name, tests by
/// `test <name>`.
pub struct Facts {
    types: TypeInfo,
    ownership: Ownership,
    consts: HashSet<String>,
    copy_types: HashSet<String>,
    complete: HashSet<String>,
    /// Loops of a few rounds. Tests before such a loop would take longer than those in it.
    pub short_loops: HashSet<(usize, usize)>,
    /// Divisions that LLVM must not make vectors of. See `kept_apart`.
    pub alone: HashSet<(usize, usize)>,
}

impl Facts {
    pub fn type_of(&self, function: &str, span: Span) -> &Ty {
        self.types.type_at(function, span).unwrap_or(&Ty::Unknown)
    }

    /// For an expression that a pass of the code generator has made.
    pub fn set_type(&mut self, function: &str, span: Span, ty: Ty) {
        self.types.types.entry(function.to_string()).or_default().insert((span.start, span.end), ty);
    }

    /// The type of the name that a match arm binds.
    pub fn binding(&self, function: &str, arm: Span) -> &Ty {
        self.types.bindings.get(function).and_then(|b| b.get(&(arm.start, arm.end))).unwrap_or(&Ty::Unknown)
    }

    /// A `Vec` where a slice is needed.
    pub fn is_lent_vec(&self, function: &str, span: Span) -> bool {
        self.types.as_slices.get(function).is_some_and(|s| s.contains(&(span.start, span.end)))
    }

    /// The name in the pattern of this arm only borrows the value.
    pub fn is_ref_arm(&self, function: &str, arm: Span) -> bool {
        self.ownership.ref_arms.get(function).is_some_and(|s| s.contains(&(arm.start, arm.end)))
    }

    /// A loop only looks at this element of its list.
    pub fn is_lent_item(&self, function: &str, element: Span) -> bool {
        self.ownership.lent_items.get(function).is_some_and(|s| s.contains(&(element.start, element.end)))
    }

    /// The closure takes what it uses, because it outlives the statement or the function.
    pub fn closure_takes(&self, function: &str, closure: Span) -> bool {
        self.ownership.taking.get(function).is_some_and(|s| s.contains(&(closure.start, closure.end)))
    }

    /// The key of `m[k]` can be shown in a missing-key trap (`Debug`).
    pub fn is_showable_key(&self, function: &str, span: Span) -> bool {
        self.types.showable_keys.get(function).is_some_and(|s| s.contains(&(span.start, span.end)))
    }

    /// The struct has `to_json` and `from_json`.
    pub fn has_json(&self, name: &str) -> bool {
        self.types.json.contains(name)
    }

    /// The type of every expression in the function is known.
    pub fn is_complete(&self, function: &str) -> bool {
        self.complete.contains(function)
    }

    pub fn is_const(&self, name: &str) -> bool {
        self.consts.contains(name)
    }

    /// Whether the type copies by itself, or is not known.
    pub fn copies(&self, t: &Ty) -> bool {
        match t {
            Ty::Str | Ty::Vec(_) => false,
            Ty::Array(t, _) | Ty::Option(t) => self.copies(t),
            Ty::Result(t, e) => self.copies(t) && self.copies(e),
            Ty::Named(n, _) => self.copy_types.contains(n) || crate::builtins::copies(n) == Some(true),
            _ => true,
        }
    }
}

struct Types<'a> {
    of: &'a HashMap<(usize, usize), Ty>,
    /// The type of every expression is known, so a number that nothing fixes is an `i32` or `f64`. With an
    /// unknown one around, rustc may know better.
    complete: bool,
    /// The structs and enums of the program.
    own: &'a HashSet<String>,
    fields: &'a HashMap<String, Vec<FieldDecl>>,
    /// Where a `Vec` is lent as a slice, and the elements that a loop only looks at.
    lent: [Option<&'a HashSet<(usize, usize)>>; 2],
}

/// `let` without a type gets the one the type checker found, if that is a number or made of plain values.
pub fn with_number_types(prog: &Program) -> (Program, Facts) {
    let info = check_types(prog);
    let ownership = check_ownership(prog, &info);
    let mut prog = prog.clone();
    let (mut consts, mut copy_types, mut all_known) = (HashSet::new(), HashSet::new(), HashSet::new());
    let (mut own, mut fields) = (HashSet::new(), HashMap::new());
    for item in &prog.items {
        if let Item::Struct(StructDecl { name, .. }) | Item::Enum(EnumDecl { name, .. }) = item {
            own.insert(name.clone());
        }
        if let Item::Struct(s) = item {
            fields.insert(s.name.clone(), s.fields.clone());
        }
        let is_copy = |attrs: &[Attr]| attrs.iter().any(|a| a.name == "copy");
        match item {
            Item::Const(c) => drop(consts.insert(c.name.clone())),
            Item::Struct(s) if is_copy(&s.attrs) => drop(copy_types.insert(s.name.clone())),
            Item::Enum(e) if is_copy(&e.attrs) => drop(copy_types.insert(e.name.clone())),
            _ => {}
        }
    }
    for item in &mut prog.items {
        let (name, body) = match item {
            Item::Fn(f) if !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") => (f.sig.name.clone(), &mut f.body),
            Item::Test(t) => (format!("test {}", t.name), &mut t.body),
            _ => continue,
        };
        if let Some(of) = info.types.get(&name) {
            let inside = |s: &(usize, usize)| body.span.start <= s.0 && s.1 <= body.span.end;
            let complete = of.iter().filter(|(s, _)| inside(s)).all(|(_, t)| is_known(t));
            if complete {
                all_known.insert(name.clone());
            }
            Types { of, complete, own: &own, fields: &fields, lent: [info.as_slices.get(&name), ownership.lent_items.get(&name)] }.block(body);
        }
    }
    (prog, Facts { types: info, ownership, consts, copy_types, complete: all_known, short_loops: HashSet::new(), alone: HashSet::new() })
}

/// Numbers, `bool`s and vectors, and arrays of them: Rust copies those.
fn is_flat(t: &Ty) -> bool {
    match t {
        Ty::Array(t, _) => is_flat(t),
        Ty::Named(n, args) => args.is_empty() && simd_type(n).is_some(),
        _ => matches!(t, Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat | Ty::Bool),
    }
}

/// The value may be a variable itself. In Rust that may be a reference to a `Vec`.
fn may_be_name(e: &Expr) -> bool {
    let block = |b: &Block| b.tail.as_ref().map_or(!b.stmts.is_empty(), |t| may_be_name(t));
    match &e.kind {
        ExprKind::Ident(_) => true,
        ExprKind::IfExpr { then_blk, else_blk, .. } => block(then_blk) || block(else_blk),
        ExprKind::Match { arms, .. } => arms.iter().any(|a| may_be_name(&a.body)),
        ExprKind::Block(b) => block(b),
        _ => false,
    }
}

/// A number without a type of its own.
fn is_bare(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) => true,
        ExprKind::Unary(UnOp::Neg, x) => is_bare(x),
        _ => false,
    }
}

impl Types<'_> {
    fn number(&self, e: &Expr) -> Option<TypeExpr> {
        // A value `comptime` left behind has the span of its block, and so has every part of it.
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..) | ExprKind::StructLit { .. } | ExprKind::Closure { .. }) {
            return None;
        }
        let name = match self.of.get(&(e.span.start, e.span.end))? {
            Ty::Int(n) | Ty::Float(n) => n,
            Ty::AnyInt if self.complete => "i32",
            Ty::AnyFloat if self.complete => "f64",
            _ => return None,
        };
        Some(TypeExpr::Named(name.to_string(), Vec::new()))
    }

    /// Writes the type around an array and the arrays in it. The type of a part comes from the whole:
    /// a value `comptime` left behind has one span for all of it. A `Vec` gets its type as well, until
    /// `expr` has seen its parts.
    fn as_array(&self, e: &mut Expr, ty: &TypeExpr) {
        match (&mut e.kind, ty) {
            (ExprKind::ArrayLit(xs), TypeExpr::Array(of, _)) => xs.iter_mut().for_each(|x| self.as_array(x, of)),
            (ExprKind::ArrayLit(xs), TypeExpr::Named(n, of)) if n == "Vec" && of.len() == 1 => {
                xs.iter_mut().for_each(|x| self.as_array(x, &of[0]))
            }
            (ExprKind::Repeat(x, _), TypeExpr::Array(of, _)) => self.as_array(x, of),
            (ExprKind::StructLit { name, fields, .. }, _) => {
                let decl = self.fields.get(name).map_or(&[][..], |f| f);
                for (f, x) in fields {
                    if let Some(f) = decl.iter().find(|d| d.name == *f) {
                        self.as_array(x, &f.ty);
                    }
                }
                return;
            }
            _ => return,
        }
        let bare = Expr { kind: ExprKind::Bool(false), span: e.span };
        let was = std::mem::replace(e, bare);
        e.kind = ExprKind::Cast(Box::new(was), ty.clone());
    }

    /// What is known of a type, for `as_array`.
    fn partly_written(&self, ty: &Ty) -> TypeExpr {
        match ty {
            Ty::Array(of, n) => TypeExpr::Array(Box::new(self.partly_written(of)), ArrayLen::Is(*n)),
            Ty::Vec(of) => TypeExpr::Named("Vec".to_string(), vec![self.partly_written(of)]),
            ty => ty.written(self.complete).unwrap_or(TypeExpr::Named("_".to_string(), Vec::new())),
        }
    }

    /// Values that borrow nothing. Text is a `String` where it is a part of something.
    fn is_plain(&self, t: &Ty) -> bool {
        match t {
            Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat | Ty::Bool | Ty::Str | Ty::Param(_) => true,
            Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => self.is_plain(t),
            Ty::Result(t, e) => self.is_plain(t) && self.is_plain(e),
            Ty::Named(n, args) if args.is_empty() && simd_type(n).is_some() => true,
            // Other types of the runtime may borrow.
            Ty::Named(n, args) => (self.own.contains(n) || n == "DetMap" || n == "FastDetMap") && args.iter().all(|t| self.is_plain(t)),
            _ => false,
        }
    }

    /// A list, option or generic struct of plain values.
    fn made_of_numbers(&self, e: &Expr) -> Option<TypeExpr> {
        let ty = self.of.get(&(e.span.start, e.span.end))?;
        if matches!(ty, Ty::Array(..)) && is_flat(ty) {
            return ty.written(self.complete);
        }
        // What `comptime` left behind has one span for the list and for every part of it.
        let parts_look_the_same = match &e.kind {
            ExprKind::ArrayLit(xs) => xs.first().is_none_or(|x| x.span == e.span),
            ExprKind::StructLit { fields, .. } => fields.first().is_none_or(|(_, x)| x.span == e.span),
            _ => false,
        };
        let has_parts = match ty {
            Ty::Vec(_) | Ty::Array(..) | Ty::Option(_) | Ty::Result(..) => true,
            Ty::Named(n, args) => !args.is_empty() || simd_type(n).is_some(),
            _ => false,
        };
        let is_lent = self.lent.iter().flatten().any(|l| l.contains(&(e.span.start, e.span.end)));
        if !has_parts || parts_look_the_same || is_lent || may_be_name(e) || !self.is_plain(ty) {
            return None;
        }
        ty.written(self.complete)
    }

    /// A number that nothing fixes. rustc must know its type before a method is called on it.
    fn is_open(&self, e: &Expr) -> bool {
        matches!(self.of.get(&(e.span.start, e.span.end)), Some(Ty::AnyInt | Ty::AnyFloat))
    }

    fn cast(&self, e: &mut Expr) {
        if let Some(ty) = self.number(e) {
            let bare = Expr { kind: ExprKind::Bool(false), span: e.span };
            let was = std::mem::replace(e, bare);
            e.kind = ExprKind::Cast(Box::new(was), ty);
        }
    }

    /// `for k, v in m { .. }` over a map, as Rust can go through it with nothing copied:
    ///
    /// ```text
    /// { let mut __each_v = m.__smp_each(); while let Some(__part_v) = __each_v.next() { let k = .., let v = ..; .. } }
    /// ```
    ///
    /// Later steps know that the variable of a `for` loop is a number below the end, and a key is not.
    fn over_map(&self, st: &Stmt) -> Option<Stmt> {
        let Stmt::ForRange { var, body, span, .. } = st else { return None };
        let each = for_each(st)?;
        let is_map = matches!(self.of.get(&(each.list.span.start, each.list.span.end)), Some(Ty::Named(n, args)) if n == "DetMap" && args.len() == 2);
        let (Stmt::Let { name_span, value, .. }, rest) = body.stmts.split_first()? else { return None };
        let ExprKind::Index(_, key) = &value.kind else { return None };
        if !is_map {
            return None;
        }
        let mut m = Maker::at(body.span);
        let (all, one) = (format!("__each_{}", each.var), format!("__part_{}", each.var));
        let call = |of: Expr, method: &str| ExprKind::MethodCall { receiver: Box::new(of), method: method.to_string(), args: Vec::new() };
        let bind = |is_mut, name: &str, name_span, value: Expr| Stmt::Let { is_mut, is_ghost: false, name: name.to_string(), name_span, ty: None, value, span: *span };
        // Both keep their place in the text, by which their types are found.
        let mut stmts = vec![
            bind(false, var, key.span, Expr { kind: call(m.name(&one), "__smp_key"), span: key.span }),
            bind(false, each.var, *name_span, Expr { kind: call(m.name(&one), "__smp_value"), span: value.span }),
        ];
        stmts.extend(rest.iter().cloned());
        let round = m.new(ExprKind::Block(Block { stmts, tail: body.tail.clone(), span: body.span }));
        let end = m.new(ExprKind::Block(Block { stmts: vec![Stmt::Break(*span)], tail: None, span: body.span }));
        let pattern = |kind| Pattern { kind, span: *span };
        let some = PatternKind::Variant { enum_name: None, variant: "Some".to_string(), of: Some(Box::new(pattern(PatternKind::Name(one)))) };
        let arms = [(some, round), (PatternKind::Wildcard, end)]
            .map(|(kind, body)| MatchArm { pattern: pattern(kind), cond: None, span: body.span, body, form: ArmForm::Arm });
        let next = call(m.name(&all), "next");
        let next = m.new(next);
        let step = m.new(ExprKind::Match { scrutinee: Box::new(next), arms: arms.into() });
        let rounds = Stmt::While {
            cond: m.new(ExprKind::Bool(true)),
            invariants: Vec::new(),
            decreases: Vec::new(),
            body: Block { stmts: Vec::new(), tail: Some(Box::new(step)), span: body.span },
            span: *span,
        };
        let begin = m.new(call(each.list.clone(), "__smp_each"));
        let stmts = vec![bind(true, &all, begin.span, begin), rounds];
        Some(Stmt::Expr(m.new(ExprKind::Block(Block { stmts, tail: None, span: body.span }))))
    }

    fn block(&self, b: &mut Block) {
        for st in &mut b.stmts {
            if let Some(over) = self.over_map(st) {
                *st = over;
            }
            match st {
                Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } | Stmt::Const(_) => {}
                Stmt::Let { ty, value, .. } => {
                    if ty.is_none() {
                        *ty = self.number(value).or_else(|| self.made_of_numbers(value));
                    }
                    self.expr(value);
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    self.expr(cond);
                    self.block(then_blk);
                    if let Some(b) = else_blk {
                        self.block(b);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond);
                    self.block(body);
                }
                Stmt::ForRange { start, end, body, .. } => {
                    self.expr(start);
                    self.expr(end);
                    if is_bare(start) && is_bare(end) {
                        self.cast(end);
                    }
                    self.block(body);
                }
                Stmt::Ret { value: Some(e), .. } | Stmt::Expr(e) => self.expr(e),
                Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
            }
        }
        if let Some(e) = &mut b.tail {
            self.expr(e);
        }
    }

    fn expr(&self, e: &mut Expr) {
        if matches!(e.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..) | ExprKind::StructLit { .. }) {
            match self.of.get(&(e.span.start, e.span.end)) {
                Some(ty @ (Ty::Array(..) | Ty::Vec(_) | Ty::Named(..))) => self.as_array(e, &self.partly_written(ty)),
                _ => {}
            }
        }
        if let ExprKind::Cast(x, ty) = &mut e.kind {
            if matches!(x.kind, ExprKind::ArrayLit(_) | ExprKind::Repeat(..)) {
                // Done as a whole above.
                self.parts(x);
                if !matches!(ty, TypeExpr::Array(..)) {
                    e.kind = std::mem::replace(&mut x.kind, ExprKind::Bool(false));
                }
                return;
            }
        }
        match &mut e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Ident(_) | ExprKind::Path(_) => {}
            ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Try(x) | ExprKind::Closure { body: x, .. } => self.expr(x),
            ExprKind::Cast(x, _) => {
                self.expr(x);
                // rustc gives the `-8` in `{ ..; -8 } as u32` the type `u32`.
                if matches!(x.kind, ExprKind::Block(_)) && matches!(self.of.get(&(x.span.start, x.span.end)), Some(Ty::AnyInt)) {
                    self.cast(x);
                }
            }
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                self.expr(l);
                self.expr(r);
            }
            ExprKind::IndexOr { base, key, default } => {
                self.expr(base);
                self.expr(key);
                self.expr(default);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                args.iter_mut().for_each(|a| self.expr(&mut a.expr));
            }
            ExprKind::MethodCall { receiver, method, args } => {
                self.expr(receiver);
                let on = self.of.get(&(receiver.span.start, receiver.span.end));
                if method == "store" && args.len() == 2 && matches!(on, Some(Ty::Named(n, _)) if simd_type(n).is_some()) {
                    // The program may leave `mut` out.
                    args[0].mode = ParamMode::Mut;
                }
                if is_bare(receiver) || self.is_open(receiver) && !matches!(receiver.kind, ExprKind::Ident(_)) {
                    self.cast(receiver);
                }
                args.iter_mut().for_each(|a| self.expr(&mut a.expr));
            }
            ExprKind::SliceIndex { base, args } => {
                self.expr(base);
                for a in args {
                    match a {
                        SliceArg::Index(x) => self.expr(x),
                        SliceArg::Range { start, end, step, .. } => [start, end, step].into_iter().flatten().for_each(|x| self.expr(x)),
                    }
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter_mut().for_each(|(_, x)| self.expr(x));
                if let Some(x) = rest {
                    self.expr(x);
                }
            }
            ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => self.parts(e),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                // An arm may give it a name and call a method on that.
                if self.is_open(scrutinee) && arms.iter().any(|a| matches!(a.pattern.kind, PatternKind::Name(_))) {
                    self.cast(scrutinee);
                }
                arms.iter_mut().flat_map(|a| a.exprs_mut()).for_each(|e| self.expr(e));
            }
            ExprKind::Supervise { body, on_err } => {
                self.block(body);
                if let Some(b) = on_err {
                    self.block(b);
                }
            }
            ExprKind::Comptime(b) | ExprKind::Block(b) => self.block(b),
        }
    }

    /// The elements of an array that has its type: those that are arrays have theirs.
    fn parts(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::ArrayLit(xs) => xs.iter_mut().for_each(|x| self.part(x)),
            ExprKind::Repeat(x, _) => self.part(x),
            _ => {}
        }
    }

    fn part(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => self.parts(e),
            _ => self.expr(e),
        }
    }
}
