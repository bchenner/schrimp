//! Finds values that are used after they moved away, taken out of something borrowed, changed while a
//! slice of them is in use, or used longer than they live: what rustc's borrow checker would report on
//! the generated code, said about the `.smp` source.
//!
//! Every function becomes a graph of [`Act`]s in the order in which the generated code runs. A slice is a
//! loan on the place it was made from, and lives as long as a variable that holds it is still read. The
//! rules follow what `codegen_rust.rs` writes: where it passes `&x`, `x` is read here, and where it
//! passes `x`, a value that does not copy by itself moves.
//!
//! Like `typeck.rs`, this reports only what is certain: a type that is not known never causes a report.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::ast_walk::{comptime_fns_called, field_path, mentions, place_root, plain_range, vector_gather, vector_load, vector_store};
use crate::builtins::{self, SelfUse};
use crate::check::copies_implicitly;
use crate::codegen_rust::{is_copy_value_type, parse_swizzle_lanes, returned_slice_has_owner};
use crate::parser::{EACH_IN, EACH_OF, for_each, is_loop_item};
use crate::span::{Applicability, Diagnostic, Span};
use crate::typeck::{Ty, TypeInfo, closure_block};

const MOVED: &str = "OWN002";
const NOT_MUT: &str = "OWN003";
pub const BORROWED: &str = "OWN007";
const IN_USE: &str = "OWN008";
const OUTLIVES: &str = "OWN009";

/// What to do instead of a change of `x` in `for x in xs`.
pub fn item_reads(x: &str) -> String {
    format!("`for` only looks at the element: change `xs[i]` in `for i in 0..xs.len {{ .. }}`, or a value of your own: `let mut own = copy({});`", x)
}

/// Byte range of a match arm.
pub type ArmSpan = (usize, usize);

#[derive(Default)]
pub struct Ownership {
    pub diags: Vec<Diagnostic>,
    /// Per function (or `test <name>`): the match arms whose name only borrows the value, because the
    /// arm does not take it. They become `ref x` patterns.
    pub ref_arms: HashMap<String, HashSet<ArmSpan>>,
    /// The closures without parameters that take what they use: `move ||` in Rust.
    pub taking: HashMap<String, HashSet<ArmSpan>>,
    /// The elements that a loop `for x in xs` only looks at: `x` is a reference in Rust.
    pub lent_items: HashMap<String, HashSet<ArmSpan>>,
    /// Arguments that a `move` parameter gets a copy of: the value copies, and the call does not say `move`.
    pub copied: HashSet<ArmSpan>,
}

struct World<'a> {
    fns: HashMap<&'a str, &'a FnSig>,
    lemmas: HashSet<&'a str>,
    /// Structs and enums of the program: whether they are marked `@copy`.
    own_types: HashMap<&'a str, bool>,
    /// Those that are not marked but could be: all their parts copy by themselves.
    could_copy: HashSet<&'a str>,
}

pub fn check_ownership(prog: &Program, types: &TypeInfo) -> Ownership {
    let mut w = World { fns: HashMap::new(), lemmas: HashSet::new(), own_types: HashMap::new(), could_copy: HashSet::new() };
    let has = |attrs: &[Attr], name: &str| attrs.iter().any(|a| a.name == name);
    for item in &prog.items {
        match item {
            Item::Fn(f) => {
                if has(&f.sig.attrs, "lemma") {
                    w.lemmas.insert(&f.sig.name);
                }
                w.fns.insert(&f.sig.name, &f.sig);
            }
            Item::Struct(s) => drop(w.own_types.insert(&s.name, has(&s.attrs, "copy"))),
            Item::Enum(e) => drop(w.own_types.insert(&e.name, has(&e.attrs, "copy"))),
            _ => {}
        }
    }
    let marked: HashSet<&str> = w.own_types.iter().filter(|(_, copies)| **copies).map(|(n, _)| *n).collect();
    for item in &prog.items {
        let (name, attrs, all_copy) = match item {
            Item::Struct(s) => (&s.name, &s.attrs, s.open_rest.is_none() && s.fields.iter().all(|f| copies_implicitly(&f.ty, &s.type_params, &marked))),
            Item::Enum(e) => (&e.name, &e.attrs, e.variants.iter().filter_map(|v| v.payload.as_ref()).all(|p| copies_implicitly(p, &e.type_params, &marked))),
            _ => continue,
        };
        if all_copy && !has(attrs, "copy") && !has(attrs, "linear") {
            w.could_copy.insert(name);
        }
    }
    let called = comptime_fns_called(prog);
    // Compile-time code is gone before Rust sees the program, and so are the functions only it calls.
    let not_written = |f: &FnDecl| f.sig.is_comptime && !called.contains(&f.sig.name) && !(f.sig.is_pub && returned_slice_has_owner(&f.sig));
    let mut out = Ownership::default();
    for item in &prog.items {
        let (name, body, sig) = match item {
            Item::Fn(f) if !f.sig.is_gpu && !has(&f.sig.attrs, "lemma") && !not_written(f) => (f.sig.name.clone(), &f.body, Some(&f.sig)),
            Item::Test(t) => (format!("test {}", t.name), &t.body, None),
            _ => continue,
        };
        let Some(of) = types.types.get(&name) else { continue };
        let empty = HashMap::new();
        let none = HashSet::new();
        let facts = Facts {
            types: of,
            bindings: types.bindings.get(&name).unwrap_or(&empty),
            as_slices: types.as_slices.get(&name).unwrap_or(&none),
        };
        let mut b = Body::new(&w, facts);
        b.passed_on = names_passed_on(body, of);
        b.function(body, sig);
        let mut diags = b.finish();
        if !types.with_errors.contains(&name) {
            diags.sort_by_key(|d| d.span.start);
            out.diags.append(&mut diags);
        }
        out.copied.extend(b.copied);
        out.ref_arms.insert(name.clone(), b.ref_arms);
        out.lent_items.insert(name.clone(), b.lent_items);
        out.taking.insert(name, b.taking);
    }
    out
}

/// What the type checker found out about one function.
#[derive(Clone, Copy)]
struct Facts<'a> {
    types: &'a HashMap<(usize, usize), Ty>,
    bindings: &'a HashMap<ArmSpan, Ty>,
    as_slices: &'a HashSet<(usize, usize)>,
}

type LocalId = usize;
type LoanId = usize;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Holder {
    /// The variable is the value.
    Own,
    /// `&T` in Rust: a read parameter, a slice, or an element that a loop looks at.
    Ref,
    /// `&mut T` in Rust: a `mut` parameter.
    MutRef,
    /// Not known what it is.
    Open,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Origin {
    Param,
    Let,
    /// A value without a name.
    Temp,
    /// The name of a pattern or a closure parameter.
    Pattern,
    /// The variable of a `for` loop.
    Loop,
    /// The `x` of `for x in xs` where the elements do not copy by themselves.
    Item,
}

#[derive(Clone)]
struct Local {
    name: String,
    holder: Holder,
    origin: Origin,
    is_mut: bool,
    decl: Span,
    /// Where `mut ` goes to make it changeable.
    add_mut: Option<usize>,
    closure: Option<ClosureUse>,
    is_slice: bool,
    /// `let w = v;` in a `match` arm: `w` is `v`, whatever that turns out to be.
    same_as: Option<LocalId>,
    /// Declared outside of the closure whose body this is.
    outside: bool,
    /// The `x` of `for x in xs` where `for x in move xs` is allowed too.
    may_come_out: bool,
}

#[derive(Clone, Copy, Default)]
struct ClosureUse {
    /// It changes something it uses from outside.
    changes: bool,
    /// It takes something it uses from outside, so it can run only once.
    once: bool,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Step {
    Field(String),
    /// An element of a slice or an array.
    Elem,
    /// An element of a `Vec`: Rust borrows all of the `Vec` to get there.
    VecElem,
    /// An entry of a map: Rust borrows all of the map to get there.
    MapElem,
}

impl Step {
    fn is_elem(&self) -> bool {
        matches!(self, Step::Elem | Step::VecElem | Step::MapElem)
    }

    fn borrows_whole(&self) -> bool {
        matches!(self, Step::VecElem | Step::MapElem)
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Place {
    local: LocalId,
    path: Vec<Step>,
}

impl Place {
    fn step(mut self, s: Step) -> Place {
        self.path.push(s);
        self
    }

    /// Which element an index means is not known, so two of them may be the same one.
    fn overlaps(&self, o: &Place) -> bool {
        let mut steps = self.path.iter().zip(&o.path);
        let parts = steps.find(|(a, b)| a.borrows_whole() || b.borrows_whole() || a != b);
        self.local == o.local && parts.is_none_or(|(a, b)| a.is_elem() && b.is_elem())
    }

    /// The two are different fields, so they overlap only because each borrows all of a `Vec`.
    fn is_beside(&self, o: &Place) -> bool {
        self.path.iter().zip(&o.path).any(|(a, b)| a != b && !(a.is_elem() && b.is_elem()))
    }
}

#[derive(Clone)]
struct Loan {
    place: Place,
    is_mut: bool,
    span: Span,
    by: By,
}

#[derive(Clone, Copy, PartialEq)]
enum By {
    /// Whoever called the function: what a parameter stands for.
    Caller,
    Slice,
    Closure,
    /// `for x in xs`, until its last round.
    Loop,
    /// The `x` of one round.
    Item,
}

/// What a value borrows: a loan of its own, or whatever a variable holds.
#[derive(Clone, Copy)]
enum Src {
    Loan(LoanId),
    Of(LocalId),
}

#[derive(Clone)]
enum Act {
    Read(Place, Span),
    /// `place = ..`, or a change of a part of it.
    Write(Place, Span),
    Move(Place, Span, &'static str),
    Borrow(LoanId),
    /// The variable now holds these. `add`: besides what it held before.
    Hold { local: LocalId, srcs: Vec<Src>, add: bool },
    Use(LocalId),
    Dead(LocalId),
    Return(Vec<Src>, Span),
    /// A job gets these: one that ends with its `cpu_scope` (`in_scope`), or one that may outlast the function.
    Spawn { srcs: Vec<Src>, span: Span, in_scope: bool },
}

#[derive(Clone, Default)]
struct Node {
    acts: Vec<Act>,
    next: Vec<usize>,
    /// Some way from the start leads here.
    reached: bool,
}

struct Loop {
    head: usize,
    exit: usize,
    scopes: usize,
}

struct Body<'a> {
    w: &'a World<'a>,
    facts: Facts<'a>,
    /// Whether what `ret` gives can borrow.
    gives_slice: bool,
    copy_tps: HashSet<String>,
    nodes: Vec<Node>,
    at: usize,
    locals: Vec<Local>,
    loans: Vec<Loan>,
    scopes: Vec<Vec<(String, LocalId)>>,
    loops: Vec<Loop>,
    /// Values without a name in the current statement.
    temps: Vec<LocalId>,
    diags: Vec<Diagnostic>,
    ref_arms: HashSet<ArmSpan>,
    lent_items: HashSet<ArmSpan>,
    /// Arms that take the value.
    value_arms: HashSet<ArmSpan>,
    /// Bindings of `ref` arms whose value was taken, with the loans they would need.
    taken: HashSet<LocalId>,
    /// Bindings that may become values if the arm takes them.
    may_take: HashSet<LocalId>,
    /// Names that are used for more than a call: a closure with such a name may leave the function.
    passed_on: HashSet<String>,
    /// Closures without parameters that stay in the function, and those that do not.
    staying: HashSet<ArmSpan>,
    taking: HashSet<ArmSpan>,
    /// Numbers and the like that a `move` parameter gets a copy of.
    copied: HashSet<ArmSpan>,
    /// Closures whose second parameter is a `mut` slice from the runtime.
    gets_chunks: HashSet<ArmSpan>,
    /// Closures that only get a look at an element: `filter(|x| ..)`.
    lent: HashSet<ArmSpan>,
    /// Closures that run once for every element.
    repeated: HashSet<ArmSpan>,
    /// Closures in a chain that give a number or the like: nothing they borrow is in what the chain gives.
    chain_only: HashSet<LocalId>,
    reported: HashSet<(String, usize)>,
}

/// State before an act.
#[derive(Clone, Default, PartialEq)]
struct State {
    moved: BTreeMap<(LocalId, Vec<Step>), (Span, &'static str)>,
    holds: BTreeMap<LocalId, BTreeSet<LoanId>>,
    issued: BTreeSet<LoanId>,
}

impl State {
    /// Adds what holds on another way to the same point. True if something is new.
    fn join(&mut self, o: &State) -> bool {
        let mut new = false;
        for (k, v) in &o.moved {
            if !self.moved.contains_key(k) {
                self.moved.insert(k.clone(), *v);
                new = true;
            }
        }
        for (k, v) in &o.holds {
            let mine = self.holds.entry(*k).or_default();
            for x in v {
                new |= mine.insert(*x);
            }
        }
        for x in &o.issued {
            new |= self.issued.insert(*x);
        }
        new
    }

    fn of(&self, srcs: &[Src]) -> BTreeSet<LoanId> {
        let mut out = BTreeSet::new();
        for s in srcs {
            match s {
                Src::Loan(l) => drop(out.insert(*l)),
                Src::Of(v) => out.extend(self.holds.get(v).into_iter().flatten()),
            }
        }
        out
    }

    fn step(&mut self, act: &Act) {
        match act {
            Act::Read(..) | Act::Use(_) | Act::Return(..) | Act::Spawn { .. } => {}
            Act::Borrow(l) => drop(self.issued.insert(*l)),
            Act::Move(p, span, how) => drop(self.moved.insert((p.local, p.path.clone()), (*span, *how))),
            Act::Write(p, _) => self.moved.retain(|(l, path), _| *l != p.local || !path.starts_with(&p.path)),
            Act::Hold { local, srcs, add } => {
                let new = self.of(srcs);
                if *add {
                    self.holds.entry(*local).or_default().extend(new);
                } else {
                    // A new value. In a loop the one before may have been taken, and a `cont` leaves with that known.
                    self.moved.retain(|(l, _), _| l != local);
                    self.holds.insert(*local, new);
                }
            }
            Act::Dead(l) => {
                self.moved.retain(|(x, _), _| x != l);
                self.holds.remove(l);
            }
        }
    }
}

/// Goes from the variables read later than an act to those read later than the act before it.
fn live_before(live: &mut BTreeSet<LocalId>, act: &Act) {
    let srcs_of = |live: &mut BTreeSet<LocalId>, srcs: &[Src]| {
        for s in srcs {
            if let Src::Of(l) = s {
                live.insert(*l);
            }
        }
    };
    match act {
        Act::Write(p, _) if p.path.is_empty() => drop(live.remove(&p.local)),
        Act::Read(p, _) | Act::Write(p, _) | Act::Move(p, ..) => drop(live.insert(p.local)),
        Act::Use(l) => drop(live.insert(*l)),
        Act::Borrow(_) => {}
        Act::Hold { local, srcs, add } => {
            if !*add {
                live.remove(local);
            }
            srcs_of(live, srcs);
        }
        Act::Dead(l) => drop(live.remove(l)),
        Act::Return(srcs, _) | Act::Spawn { srcs, .. } => srcs_of(live, srcs),
    }
}

impl<'a> Body<'a> {
    fn new(w: &'a World<'a>, facts: Facts<'a>) -> Self {
        Body {
            w,
            facts,
            gives_slice: false,
            copy_tps: HashSet::new(),
            nodes: vec![Node { reached: true, ..Node::default() }],
            at: 0,
            locals: Vec::new(),
            loans: Vec::new(),
            scopes: vec![Vec::new()],
            loops: Vec::new(),
            temps: Vec::new(),
            diags: Vec::new(),
            ref_arms: HashSet::new(),
            lent_items: HashSet::new(),
            value_arms: HashSet::new(),
            taken: HashSet::new(),
            may_take: HashSet::new(),
            gets_chunks: HashSet::new(),
            lent: HashSet::new(),
            repeated: HashSet::new(),
            chain_only: HashSet::new(),
            passed_on: HashSet::new(),
            staying: HashSet::new(),
            taking: HashSet::new(),
            copied: HashSet::new(),
            reported: HashSet::new(),
        }
    }

    // --- types ---

    fn ty(&self, e: &Expr) -> Ty {
        self.facts.types.get(&(e.span.start, e.span.end)).cloned().unwrap_or(Ty::Unknown)
    }

    /// Whether a use of the value leaves the original usable. `None`: not known.
    fn copies(&self, t: &Ty) -> Option<bool> {
        match t {
            Ty::Unknown | Ty::Var(_) | Ty::Never | Ty::Fn(..) | Ty::Iter(_) => None,
            Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat | Ty::Slice(_) => Some(true),
            Ty::Str | Ty::Vec(_) => Some(false),
            Ty::Option(t) | Ty::Array(t, _) => self.copies(t),
            Ty::Result(t, e) => match (self.copies(t), self.copies(e)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Ty::Param(n) => Some(self.copy_tps.contains(n)),
            Ty::Named(n, args) => match self.w.own_types.get(n.as_str()) {
                Some(false) => Some(false),
                Some(true) if args.is_empty() => Some(true),
                Some(true) => args.iter().map(|a| self.copies(a)).find(|c| *c != Some(true)).unwrap_or(Some(true)),
                None => builtins::copies(n),
            },
        }
    }

    fn may_borrow(t: &Ty) -> bool {
        match t {
            Ty::Slice(_) | Ty::Fn(..) | Ty::Iter(_) => true,
            Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => Self::may_borrow(t),
            Ty::Result(t, e) => Self::may_borrow(t) || Self::may_borrow(e),
            Ty::Named(n, args) => n.starts_with("StridedView") || n.starts_with("View") || args.iter().any(Self::may_borrow),
            _ => false,
        }
    }

    // --- the graph ---

    fn act(&mut self, a: Act) {
        self.nodes[self.at].acts.push(a);
    }

    fn node(&mut self) -> usize {
        self.nodes.push(Node::default());
        self.nodes.len() - 1
    }

    fn edge(&mut self, from: usize, to: usize) {
        self.nodes[from].next.push(to);
        self.nodes[to].reached |= self.nodes[from].reached;
    }

    /// Goes on in a new node that comes after `from`.
    fn after(&mut self, from: usize) -> usize {
        let n = self.node();
        self.edge(from, n);
        self.at = n;
        n
    }

    /// The code after a `ret` or `break`: nothing leads there.
    fn unreachable(&mut self) {
        self.at = self.node();
    }

    fn local(&mut self, name: &str, holder: Holder, origin: Origin, is_mut: bool, decl: Span) -> LocalId {
        self.locals.push(Local {
            name: name.to_string(),
            holder,
            origin,
            is_mut,
            decl,
            add_mut: None,
            closure: None,
            is_slice: false,
            same_as: None,
            outside: false,
            may_come_out: false,
        });
        self.locals.len() - 1
    }

    fn bind(&mut self, name: &str, id: LocalId) {
        self.scopes.last_mut().expect("a scope is open").push((name.to_string(), id));
    }

    fn find(&self, name: &str) -> Option<LocalId> {
        self.scopes.iter().rev().flat_map(|s| s.iter().rev()).find(|(n, _)| n == name).map(|(_, l)| *l)
    }

    /// A value without a name, which lives to the end of the statement.
    fn temp(&mut self, srcs: Vec<Src>, span: Span) -> LocalId {
        let t = self.local("", Holder::Own, Origin::Temp, true, span);
        self.act(Act::Hold { local: t, srcs, add: false });
        self.temps.push(t);
        t
    }

    fn end_statement(&mut self) {
        for t in std::mem::take(&mut self.temps) {
            self.act(Act::Dead(t));
        }
    }

    fn end_scope(&mut self) {
        for (_, l) in self.scopes.pop().expect("a scope is open").into_iter().rev() {
            self.act(Act::Dead(l));
        }
    }

    // --- reports ---

    fn report(&mut self, code: &str, span: Span, msg: String, label: String, other: Option<(Span, &str)>) {
        if !self.reported.insert((code.to_string(), span.start)) {
            return;
        }
        let mut d = Diagnostic::error(code, msg, span, label);
        if let Some((at, what)) = other {
            d = d.with_secondary(at, what);
        }
        self.diags.push(d);
    }

    fn show(&self, p: &Place) -> String {
        let l = &self.locals[p.local];
        let mut s = if l.origin == Origin::Temp { "a value without a name".to_string() } else { l.name.clone() };
        for step in &p.path {
            match step {
                Step::Field(f) if f.starts_with("::") => {}
                Step::Field(f) => {
                    s.push('.');
                    s.push_str(f);
                }
                Step::Elem | Step::VecElem | Step::MapElem => s.push_str("[..]"),
            }
        }
        s
    }

    // --- functions, blocks, statements ---

    fn function(&mut self, body: &Block, sig: Option<&FnSig>) {
        if let Some(sig) = sig {
            for tp in &sig.type_params {
                if tp.bounds.iter().any(|b| b == "Copy" || b == "Num") {
                    self.copy_tps.insert(tp.name.clone());
                }
            }
            for p in &sig.params {
                let is_tp = matches!(&p.ty, TypeExpr::Named(n, a) if a.is_empty() && sig.type_params.iter().any(|t| &t.name == n));
                let holder = match p.mode {
                    ParamMode::Cap => Holder::Open,
                    ParamMode::Mut | ParamMode::Out => Holder::MutRef,
                    _ if matches!(p.ty, TypeExpr::Slice(_)) => Holder::Ref,
                    ParamMode::Read if !is_tp && !is_copy_value_type(&p.ty) => Holder::Ref,
                    ParamMode::Read | ParamMode::Move => Holder::Own,
                };
                let is_mut = !matches!(p.mode, ParamMode::Read | ParamMode::Cap);
                let id = self.local(&p.name, holder, Origin::Param, is_mut, p.span);
                self.bind(&p.name, id);
                if matches!(holder, Holder::Ref | Holder::MutRef) {
                    let lent = self.loan(Place { local: id, path: Vec::new() }, false, p.span, By::Caller);
                    self.act(Act::Hold { local: id, srcs: vec![lent], add: false });
                }
            }
        }
        // check.rs reports a returned slice that no parameter can own.
        self.gives_slice = sig.is_some_and(|s| s.ret.format().contains("[]") && returned_slice_has_owner(s));
        self.scopes.push(Vec::new());
        self.whole_body(body);
        self.end_scope();
    }

    fn whole_body(&mut self, body: &Block) {
        let srcs = self.statements(body);
        self.give(srcs, body.tail.as_ref().map_or(body.span, |t| t.span));
        self.end_statement();
        self.end_scope();
    }

    /// The function ends here with this value.
    fn give(&mut self, srcs: Vec<Src>, span: Span) {
        let srcs = if self.gives_slice { srcs } else { Vec::new() };
        self.act(Act::Return(srcs, span));
    }

    /// Returns what the value of the block borrows.
    fn block(&mut self, b: &Block) -> Vec<Src> {
        let outer = std::mem::take(&mut self.temps);
        self.scopes.push(Vec::new());
        let srcs = self.statements(b);
        let srcs = self.leave_block(srcs, b.span);
        self.temps.extend(outer);
        srcs
    }

    fn statements(&mut self, b: &Block) -> Vec<Src> {
        self.statements_from(b, 0)
    }

    fn statements_from(&mut self, b: &Block, start: usize) -> Vec<Src> {
        let mut srcs = Vec::new();
        for i in start..b.stmts.len() {
            let st = &b.stmts[i];
            match st {
                // Rust reads an `if` at the end of a block as its value.
                Stmt::If { cond, then_blk, else_blk: Some(e), .. } if b.tail.is_none() && i + 1 == b.stmts.len() => {
                    srcs = self.if_value(cond, then_blk, e);
                }
                Stmt::Let { is_ghost: false, value: Expr { kind: ExprKind::Match { scrutinee, arms }, span }, .. }
                    if matches!(&arms[..], [_, second] if second.form == ArmForm::LetElse) =>
                {
                    return self.let_else_rest(scrutinee, &arms[0], &arms[1], *span, b, i + 1);
                }
                _ => {
                    self.stmt(st);
                    self.end_statement();
                }
            }
        }
        if let Some(t) = &b.tail {
            srcs = self.value(t, "it is the value of the block");
        }
        srcs
    }

    /// `let Some(x) = expr else { .. };` followed by the rest of its block: looks at `x` in its place
    /// when the statements after it only read `x`, and takes it when they take it out of an owned value.
    fn let_else_rest(&mut self, scrutinee: &Expr, first: &MatchArm, other: &MatchArm, span: Span, b: &Block, next: usize) -> Vec<Src> {
        let is_place = matches!(scrutinee.kind, ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. });
        let (on, extra) = if is_place {
            match self.place_info(scrutinee, false) {
                Some(info) => {
                    for kt in info.key_temps {
                        self.act(Act::Use(kt));
                    }
                    (info.place, info.default_temps)
                }
                None => {
                    let t = self.temp(Vec::new(), scrutinee.span);
                    (Place { local: t, path: Vec::new() }, Vec::new())
                }
            }
        } else {
            let srcs = self.value(scrutinee, "");
            (Place { local: self.temp(srcs, scrutinee.span), path: Vec::new() }, Vec::new())
        };
        let is_place = is_place && self.locals[on.local].origin != Origin::Temp;
        self.act(Act::Read(on.clone(), scrutinee.span));
        let from = self.at;
        let out = self.local("", Holder::Own, Origin::Temp, false, span);

        self.after(from);
        let (else_srcs, _) = self.arm(other, &on, &extra, false);
        self.act(Act::Hold { local: out, srcs: else_srcs, add: false });
        let else_end = self.at;

        let key = (first.span.start, first.span.end);
        loop {
            let undo = self.snapshot();
            self.after(from);
            let look = if is_place && !self.value_arms.contains(&key) { Look::InArm } else { Look::No };
            let bound = self.arm_name(first, &on, &extra, look);
            self.end_statement();
            let rest_srcs = self.statements_from(b, next);
            if bound.is_some_and(|id| self.taken.contains(&id)) {
                self.undo(undo);
                self.value_arms.insert(key);
                continue;
            }
            self.act(Act::Hold { local: out, srcs: rest_srcs, add: false });
            break;
        }
        let then_end = self.at;
        self.join(&[else_end, then_end]);
        self.temps.push(out);
        vec![Src::Of(out)]
    }

    /// The variables of a block die, its value stays.
    fn leave_block(&mut self, srcs: Vec<Src>, span: Span) -> Vec<Src> {
        if srcs.is_empty() {
            self.end_statement();
            self.end_scope();
            return srcs;
        }
        let inner = std::mem::take(&mut self.temps);
        let t = self.temp(srcs, span);
        inner.into_iter().for_each(|t| self.act(Act::Dead(t)));
        self.end_scope();
        vec![Src::Of(t)]
    }

    fn if_value(&mut self, cond: &Expr, then_blk: &Block, else_blk: &Block) -> Vec<Src> {
        self.value(cond, "");
        let from = self.at;
        let out = self.temp(Vec::new(), cond.span);
        let mut ends = Vec::new();
        for b in [then_blk, else_blk] {
            self.after(from);
            let srcs = self.block(b);
            self.act(Act::Hold { local: out, srcs, add: false });
            ends.push(self.at);
        }
        self.join(&ends);
        vec![Src::Of(out)]
    }

    fn join(&mut self, ends: &[usize]) {
        self.at = self.node();
        for e in ends {
            self.edge(*e, self.at);
        }
    }

    fn stmt(&mut self, st: &Stmt) {
        match st {
            Stmt::Const(_) => {}
            Stmt::Let { is_ghost: true, name, name_span, .. } => {
                let id = self.local(name, Holder::Open, Origin::Let, true, *name_span);
                self.bind(name, id);
            }
            Stmt::Let { is_mut, name, name_span, ty, value, .. } => self.let_stmt(*is_mut, name, *name_span, ty.is_some(), value),
            Stmt::GhostBlock { .. } => {}
            Stmt::Assign { target, op, value, span } => self.assign(target, *op, value, *span),
            Stmt::If { cond, then_blk, else_blk, .. } => {
                self.value(cond, "");
                self.end_statement();
                let from = self.at;
                self.after(from);
                self.block(then_blk);
                let mut ends = vec![self.at];
                match else_blk {
                    Some(b) => {
                        self.after(from);
                        self.block(b);
                        ends.push(self.at);
                    }
                    None => ends.push(from),
                }
                self.join(&ends);
            }
            Stmt::While { cond, body, .. } => {
                let from = self.at;
                let head = self.after(from);
                self.value(cond, "");
                self.end_statement();
                let test = self.at;
                self.loop_body(head, test, body);
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                self.value(start, "");
                self.value(end, "");
                self.scopes.push(Vec::new());
                let is_map = for_each(st).is_some_and(|each| is_map(&self.ty(each.list)));
                if let Some(each) = for_each(st).filter(|each| is_map || self.only_looks(each.body)) {
                    let srcs = self.borrow(each.list);
                    self.lent_to(By::Loop, &srcs);
                    let list = self.local("", Holder::Own, Origin::Temp, false, each.list.span);
                    self.act(Act::Hold { local: list, srcs, add: false });
                    self.bind(&held_for(var), list);
                }
                self.end_statement();
                let from = self.at;
                let head = self.after(from);
                match body.stmts.first() {
                    Some(Stmt::Let { value: Expr { kind: ExprKind::Index(_, key), .. }, .. }) if is_map => self.map_part(var, var, key, key.span),
                    _ => {
                        let v = self.local(var, Holder::Own, Origin::Loop, false, start.span);
                        self.bind(var, v);
                    }
                }
                self.loop_body(head, self.at, body);
                self.scopes.pop();
            }
            Stmt::Ret { value, span } => {
                let srcs = value.as_ref().map(|v| self.value(v, "it is returned")).unwrap_or_default();
                self.give(srcs, value.as_ref().map_or(*span, |v| v.span));
                self.unreachable();
            }
            Stmt::Break(_) | Stmt::Cont(_) => {
                if let Some(l) = self.loops.last() {
                    let to = if matches!(st, Stmt::Break(_)) { l.exit } else { l.head };
                    let gone: Vec<LocalId> = self.scopes[l.scopes..].iter().flatten().map(|(_, l)| *l).collect();
                    for l in gone.into_iter().rev() {
                        self.act(Act::Dead(l));
                    }
                    self.edge(self.at, to);
                }
                self.unreachable();
            }
            Stmt::Expr(e) => drop(self.value(e, "the statement takes it")),
        }
    }

    fn loop_body(&mut self, head: usize, test: usize, body: &Block) {
        let exit = self.node();
        self.edge(test, exit);
        self.loops.push(Loop { head, exit, scopes: self.scopes.len() });
        self.after(test);
        self.block(body);
        self.edge(self.at, head);
        self.loops.pop();
        self.at = exit;
    }

    fn let_stmt(&mut self, is_mut: bool, name: &str, name_span: Span, has_type: bool, value: &Expr) {
        let ty = self.facts.types.get(&(name_span.start, name_span.end)).cloned().unwrap_or(Ty::Unknown);
        let mut holder = match &ty {
            Ty::Unknown => Holder::Open,
            Ty::Slice(_) => Holder::Ref,
            _ => Holder::Own,
        };
        let mut srcs = None;
        let mut same_as = None;
        let of_taken = name.starts_with(EACH_OF);
        if let ExprKind::Ident(from) = &value.kind {
            if let Some(l) = self.find(from) {
                let from = self.locals[l].holder;
                let same = Place { local: l, path: Vec::new() };
                if from == Holder::MutRef && is_mut && !has_type && matches!(ty, Ty::Slice(_)) {
                    // `let mut a = xs;`: the variable takes over.
                    self.act(Act::Move(same, value.span, "the variable takes over the `mut` slice"));
                    srcs = Some(vec![Src::Of(l)]);
                    holder = Holder::MutRef;
                } else if from == Holder::Ref && !has_type && !of_taken && self.copies(&ty) == Some(false) && !(is_mut && self.arm_that_may_take(l).is_some()) {
                    // Another name for a read parameter.
                    self.act(Act::Read(same, value.span));
                    srcs = Some(vec![Src::Of(l)]);
                    holder = Holder::Ref;
                    same_as = Some(l);
                }
            }
        }
        match &value.kind {
            ExprKind::Index(list, key) if is_loop_item(value) && is_map(&self.ty(list)) => {
                return self.map_part(name, place_root(key).unwrap_or(""), value, name_span);
            }
            // `for k, v in rows[i]`
            _ if name.starts_with(EACH_IN) && is_map(&ty) && place_root(value).is_some() => return self.loop_item(value, name, name_span),
            _ if is_loop_item(value) && self.copies(&ty) == Some(false) => return self.loop_item(value, name, name_span),
            _ => {}
        }
        if matches!(value.kind, ExprKind::Closure { .. }) && !self.passed_on.contains(name) {
            self.staying.insert((value.span.start, value.span.end));
        }
        // `let v: []u32 = f();` keeps the value of `f()` to the end of the block, but not what `f` was given.
        let keeps = self.is_lent_vec(value);
        let srcs = match srcs {
            Some(s) => s,
            None => self.value(value, if of_taken { "the loop takes it" } else { "the variable takes it" }),
        };
        let kept: Vec<LocalId> = srcs
            .iter()
            .filter_map(|s| match s {
                Src::Loan(l) if keeps => Some(self.loans[*l].place.local),
                _ => None,
            })
            .filter(|l| self.locals[*l].origin == Origin::Temp)
            .collect();
        self.temps.retain(|t| !kept.contains(t));
        let of_loop = name.starts_with(EACH_IN);
        if of_loop {
            self.lent_to(By::Loop, &srcs);
        }
        let closure = match &value.kind {
            ExprKind::Closure { .. } => self.locals.last().and_then(|l| l.closure),
            _ => None,
        };
        let origin = if of_loop { Origin::Temp } else if is_loop_item(value) { Origin::Item } else { Origin::Let };
        let id = self.local(name, holder, origin, is_mut, name_span);
        self.locals[id].add_mut = (!is_mut && origin == Origin::Let).then_some(name_span.start);
        self.locals[id].closure = closure;
        self.locals[id].is_slice = matches!(ty, Ty::Slice(_));
        self.locals[id].same_as = same_as;
        self.act(Act::Hold { local: id, srcs, add: false });
        for t in kept {
            self.bind("", t);
        }
        self.bind(name, id);
    }

    /// The body of `for x in xs`: whether `x` is only a look at the element, because it does not copy by itself.
    fn only_looks(&self, body: &Block) -> bool {
        let ty = match body.stmts.first() {
            Some(Stmt::Let { name_span, .. }) => self.facts.types.get(&(name_span.start, name_span.end)),
            _ => None,
        };
        ty.is_some_and(|t| self.copies(t) == Some(false))
    }

    /// `x` of `for x in xs`, as a read parameter is. The loop needs its list in every round.
    fn loop_item(&mut self, element: &Expr, name: &str, name_span: Span) {
        let srcs = self.borrow(element);
        self.lent_to(By::Item, &srcs);
        let own = srcs.iter().any(|s| matches!(s, Src::Loan(l) if self.locals[self.loans[*l].place.local].holder == Holder::Own));
        let id = self.local(name, Holder::Ref, Origin::Item, false, name_span);
        self.act(Act::Hold { local: id, srcs, add: false });
        if let ExprKind::Index(list, at) = &element.kind {
            self.locals[id].may_come_out = own && matches!(self.ty(list), Ty::Vec(_));
            if let Some(list) = place_root(at).and_then(|at| self.find(&held_for(at))) {
                self.act(Act::Use(list));
            }
        }
        self.bind(name, id);
        self.lent_items.insert((element.span.start, element.span.end));
    }

    /// `k` or `v` of `for k, v in m`. The loop needs its map in every round, and a part that does not copy is only
    /// looked at. `part` has the type of it.
    fn map_part(&mut self, name: &str, key: &str, part: &Expr, name_span: Span) {
        let map = self.find(&held_for(key));
        if let Some(map) = map {
            self.act(Act::Use(map));
        }
        let (holder, origin) = match self.copies(&self.ty(part)) {
            None => (Holder::Open, Origin::Loop),
            Some(true) => (Holder::Own, Origin::Loop),
            Some(false) => (Holder::Ref, Origin::Item),
        };
        let id = self.local(name, holder, origin, false, name_span);
        if origin == Origin::Item {
            self.act(Act::Hold { local: id, srcs: map.map(Src::Of).into_iter().collect(), add: false });
            self.lent_items.insert((part.span.start, part.span.end));
        }
        self.bind(name, id);
    }

    fn lent_to(&mut self, by: By, srcs: &[Src]) {
        for s in srcs {
            if let Src::Loan(l) = s {
                self.loans[*l].by = by;
            }
        }
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span) {
        let is_str = op != AssignOp::Set && self.ty(target) == Ty::Str;
        let srcs = if is_str { self.borrow(value) } else { self.value(value, "the assignment takes it") };
        let held = (!srcs.is_empty()).then(|| self.temp(srcs, value.span));
        let Some(info) = self.place_info(target, true) else { return };
        let place = info.place;
        let l = &self.locals[place.local];
        let through_ref = place.path.is_empty() && l.holder == Holder::MutRef;
        if place.path.is_empty() && l.holder == Holder::Ref && l.is_slice && l.origin == Origin::Let && op == AssignOp::Set {
            // Another slice for the variable. Whether it is `mut` is checked in check.rs.
            self.act(Act::Hold { local: place.local, srcs: held.map(Src::Of).into_iter().collect(), add: false });
            for kt in info.key_temps {
                self.act(Act::Use(kt));
            }
            return;
        }
        // check.rs reports the other names that are not `mut`.
        if (l.is_mut || l.origin == Origin::Pattern) && !self.can_change(&place) {
            self.not_mut(&place, target.span);
        }
        // `x = ..` of a `mut` parameter writes through it, so it must still be there.
        if op != AssignOp::Set || through_ref {
            self.act(Act::Read(place.clone(), target.span));
        }
        self.act(Act::Write(place.clone(), span));
        for kt in info.key_temps {
            self.act(Act::Use(kt));
        }
        match held {
            Some(h) if !is_str => self.act(Act::Hold { local: place.local, srcs: vec![Src::Of(h)], add: !place.path.is_empty() }),
            // `a[0] += part` reads `part` while `a[0]` grows. `a[0] += a[1]` makes the new text first.
            Some(h) if !place_root(target).is_some_and(|r| mentions(value, r)) => self.act(Act::Use(h)),
            _ => {}
        }
    }

    // --- places ---

    /// The variable and the way into it that `e` stands for. `None` for a constant. Any other value gets
    /// a place of its own.
    fn place_info(&mut self, e: &Expr, for_mut: bool) -> Option<PlaceInfo> {
        match &e.kind {
            ExprKind::Ident(n) => self.find(n).map(|local| PlaceInfo::of(Place { local, path: Vec::new() })),
            ExprKind::Field(b, f) => {
                let mut info = self.place_info(b, for_mut)?;
                let is_vector = matches!(self.ty(b), Ty::Named(n, _) if matches!(n.as_str(), "Vec2" | "Vec3" | "Vec4"));
                info.place = match parse_swizzle_lanes(f).filter(|_| is_vector) {
                    // `v.r` is `v.x`, and `v.xy` may be any lanes.
                    Some(lanes) if lanes.len() == 1 => info.place.step(Step::Field(lanes[0].to_string())),
                    Some(_) => info.place,
                    None => info.place.step(Step::Field(f.clone())),
                };
                Some(info)
            }
            ExprKind::Index(b, i) => {
                let mut info = self.place_info(b, for_mut)?;
                info.place = self.through_slice(info.place, b);
                if is_any_map(&self.ty(b)) {
                    let ksrcs = self.borrow(i);
                    if !ksrcs.is_empty() {
                        info.key_temps.push(self.temp(ksrcs, i.span));
                    }
                    info.place = info.place.step(Step::MapElem);
                } else {
                    self.value(i, "");
                    info.place = info.place.step(if matches!(self.ty(b), Ty::Vec(_)) { Step::VecElem } else { Step::Elem });
                }
                Some(info)
            }
            ExprKind::IndexOr { base, key, default } => {
                let mut info = self.place_info(base, for_mut)?;
                info.place = self.through_slice(info.place, base);
                if for_mut {
                    // A complex base (`maps[i][k, default: d]`) borrows `&mut maps[i]` before running `key` and `default`.
                    let held_base = if field_path(base).is_none() && self.locals[info.place.local].holder != Holder::Open {
                        let l = self.loan(info.place.clone(), true, base.span, By::Slice);
                        Some(self.temp(vec![l, Src::Of(info.place.local)], base.span))
                    } else {
                        None
                    };
                    let ksrcs = self.borrow(key);
                    if !ksrcs.is_empty() {
                        info.key_temps.push(self.temp(ksrcs, key.span));
                    }
                    let from = self.at;
                    self.after(from);
                    let dsrcs = self.value(default, "the map takes it");
                    if !dsrcs.is_empty() {
                        let dh = self.temp(dsrcs, default.span);
                        self.act(Act::Hold { local: info.place.local, srcs: vec![Src::Of(dh)], add: true });
                    }
                    let end = self.at;
                    self.join(&[from, end]);
                    if let Some(mt) = held_base {
                        self.act(Act::Use(mt));
                    }
                } else {
                    let ksrcs = self.borrow(key);
                    if !ksrcs.is_empty() {
                        info.key_temps.push(self.temp(ksrcs, key.span));
                    }
                    let from = self.at;
                    self.after(from);
                    let dsrcs = self.value(default, "the default value takes it");
                    let d_temp = self.temp(dsrcs, default.span);
                    let d_loan = self.loan(Place { local: d_temp, path: Vec::new() }, false, default.span, By::Slice);
                    let d_holder = self.temp(vec![d_loan, Src::Of(d_temp)], default.span);
                    let end = self.at;
                    self.join(&[from, end]);
                    info.default_temps.push(d_holder);
                }
                info.place = info.place.step(Step::MapElem);
                Some(info)
            }
            _ => {
                let srcs = self.plain_value(e, "");
                Some(PlaceInfo::of(Place { local: self.temp(srcs, e.span), path: Vec::new() }))
            }
        }
    }

    /// A `Vec` where a slice is needed: codegen writes `&` there.
    fn is_lent_vec(&self, e: &Expr) -> bool {
        self.facts.as_slices.contains(&(e.span.start, e.span.end))
    }

    /// The type only points to its elements, and copies.
    fn is_view(t: &Ty) -> bool {
        matches!(t, Ty::Slice(_)) || matches!(t, Ty::Named(n, _) if n.starts_with("StridedView"))
    }

    /// The elements of a slice that is stored somewhere are not a part of that place.
    fn through_slice(&mut self, p: Place, e: &Expr) -> Place {
        if !Self::is_view(&self.ty(e)) || (p.path.is_empty() && matches!(self.locals[p.local].holder, Holder::Ref | Holder::MutRef)) {
            return p;
        }
        self.act(Act::Read(p.clone(), e.span));
        let t = self.temp(vec![Src::Of(p.local)], e.span);
        self.locals[t].holder = Holder::Ref;
        Place { local: t, path: Vec::new() }
    }

    fn can_change(&self, p: &Place) -> bool {
        let l = &self.locals[p.local];
        match l.holder {
            Holder::Own => l.is_mut,
            Holder::Ref => false,
            Holder::MutRef | Holder::Open => true,
        }
    }

    fn not_mut(&mut self, p: &Place, span: Span) {
        if !self.nodes[self.at].reached {
            return;
        }
        let l = self.locals[p.local].clone();
        if l.origin == Origin::Temp && l.holder == Holder::Ref {
            self.report(
                NOT_MUT,
                span,
                "cannot change a slice that only reads".to_string(),
                "copy it first: `let mut own = copy(..);`".to_string(),
                None,
            );
            return;
        }
        let msg = format!("cannot change `{}`: `{}` is not `mut`", self.show(p), l.name);
        let label = match (l.holder, l.origin) {
            (Holder::Ref, Origin::Param) => format!("`{}` is a read parameter: declare it `mut {}`", l.name, l.name),
            (Holder::Ref, Origin::Let) if !l.is_slice => format!("`{}` is another name for something that is only borrowed: write `copy(..)` in its `let`", l.name),
            (_, Origin::Item) if !l.is_slice => item_reads(&l.name),
            (Holder::Ref, _) => format!("`{}` only reads: change the value it was made from, as in `f(mut xs[a..b])`", l.name),
            (_, Origin::Param) => format!("declare the parameter `mut {}`, or `move {}` to change your own", l.name, l.name),
            (_, Origin::Temp) => "the value has no name".to_string(),
            (_, Origin::Pattern | Origin::Loop | Origin::Item) => format!("the name only reads: write `let mut x = {};` first", l.name),
            (_, Origin::Let) => format!("declare it as `mut {}`", l.name),
        };
        if !self.reported.insert((NOT_MUT.to_string(), span.start)) {
            return;
        }
        let mut d = Diagnostic::error(NOT_MUT, msg, span, label).with_secondary(l.decl, "declared here");
        if let (Some(at), Holder::Own) = (l.add_mut, l.holder) {
            d = d.with_suggestion(format!("write `mut {}` where it is declared", l.name), Applicability::MachineApplicable, Span::new(at, at), "mut ");
        }
        self.diags.push(d);
    }

    /// The name of a `match` arm that `l` stands for, if the arm could take the value instead of looking at it.
    fn arm_that_may_take(&self, l: LocalId) -> Option<LocalId> {
        let named = std::iter::successors(Some(l), |l| self.locals[*l].same_as).last()?;
        self.may_take.contains(&named).then_some(named)
    }

    /// The advice for a value that does not copy, and what else helps if its type could be `@copy`.
    fn or_mark(&self, ty: &Ty, advice: String) -> String {
        match ty {
            Ty::Named(n, _) if self.w.could_copy.contains(n.as_str()) => format!("{}, or mark `{}` with `@copy`: all its parts are plain values", advice, n),
            _ => advice,
        }
    }

    /// The value of a place is used up, if it does not copy.
    fn take(&mut self, p: Place, ty: &Ty, span: Span, how: &'static str) {
        let l = &self.locals[p.local];
        if self.copies(ty) != Some(false) || l.holder == Holder::Open {
            self.act(Act::Read(p, span));
            return;
        }
        let in_elem = p.path.iter().any(Step::is_elem);
        let in_map = p.path.contains(&Step::MapElem);
        if l.holder == Holder::Own && !in_elem {
            self.act(Act::Move(p, span, how));
            return;
        }
        self.taken.extend(self.arm_that_may_take(p.local));
        let shown = self.show(&p);
        let whole = p.path.is_empty();
        let (msg, label) = match (l.holder, l.origin) {
            _ if in_map => (
                format!("cannot take `{}` out of its map", shown),
                format!("a `{}` does not copy by itself: write `copy(..)` around it", ty),
            ),
            _ if in_elem => (
                format!("cannot take `{}` out of its `Vec` or slice", shown),
                format!("a `{}` does not copy by itself: write `copy(..)` around it", ty),
            ),
            (Holder::Ref, Origin::Param) if whole => (
                format!("cannot take the value of `{}`: a read parameter is only borrowed", shown),
                format!("write `copy({})`, or declare the parameter `move {}`", shown, shown),
            ),
            (Holder::Ref, Origin::Param) => (
                format!("cannot take `{}` out of the read parameter `{}`", shown, l.name),
                format!("write `copy({})`, or declare the parameter `move {}`", shown, l.name),
            ),
            (Holder::Ref, Origin::Item) => (
                format!("cannot take `{}`: the loop only looks at the elements of its list", shown),
                if l.may_come_out {
                    format!("write `copy({})`, or let the loop take the list: `for {} in move ..`", shown, l.name)
                } else {
                    format!("write `copy({})`", shown)
                },
            ),
            (Holder::MutRef, _) => (
                format!("cannot take `{}`: a `mut` parameter must keep a value", shown),
                format!("write `copy({})`, or put another value in its place first", shown),
            ),
            // `let Some(x) = o else { .. }` takes `x` where it names it.
            _ if l.decl == span => (
                format!("cannot keep `{}`: the value behind the `=` is only borrowed", shown),
                "write `copy(..)` around that value, or look at it in its place: `if let Some(x) = .. { .. }`".to_string(),
            ),
            _ => (format!("cannot take `{}`: it is only borrowed here", shown), format!("write `copy({})`", shown)),
        };
        let decl = l.decl;
        self.act(Act::Read(p, span));
        if self.nodes[self.at].reached {
            let label = self.or_mark(ty, label);
            self.report(BORROWED, span, msg, label, Some((decl, "declared here")));
        }
    }

    fn loan(&mut self, place: Place, is_mut: bool, span: Span, by: By) -> Src {
        self.loans.push(Loan { place, is_mut, span, by });
        let id = self.loans.len() - 1;
        self.act(Act::Borrow(id));
        Src::Loan(id)
    }

    /// `&e`
    fn borrow(&mut self, e: &Expr) -> Vec<Src> {
        let Some(info) = self.place_info(e, false) else { return Vec::new() };
        let p = self.through_slice(info.place, e);
        let mut srcs = self.borrow_place(p, e.span);
        for kt in info.key_temps {
            self.act(Act::Use(kt));
        }
        srcs.extend(info.default_temps.into_iter().map(Src::Of));
        srcs
    }

    fn borrow_place(&mut self, p: Place, span: Span) -> Vec<Src> {
        let local = p.local;
        match self.locals[local].holder {
            Holder::Ref => {
                self.act(Act::Read(p, span));
                vec![Src::Of(local)]
            }
            Holder::Open => {
                self.act(Act::Read(p, span));
                Vec::new()
            }
            Holder::Own | Holder::MutRef => vec![self.loan(p, false, span, By::Slice), Src::Of(local)],
        }
    }

    /// `&mut e`
    fn borrow_mut(&mut self, e: &Expr) -> (Vec<Src>, Option<Place>) {
        let mut e = e;
        // `mut xs[a..b]` borrows from `xs`; its ends are read first.
        while let ExprKind::SliceIndex { base, args } = &e.kind {
            if plain_range(args).is_none() {
                break;
            }
            self.slice_ends(args);
            e = base;
        }
        let Some(info) = self.place_info(e, true) else { return (Vec::new(), None) };
        let p = if matches!(self.ty(e), Ty::Slice(_)) { self.through_slice(info.place, e) } else { info.place };
        if !self.can_change(&p) {
            self.not_mut(&p, e.span);
        }
        if self.locals[p.local].holder == Holder::Open {
            self.act(Act::Read(p.clone(), e.span));
            for kt in info.key_temps {
                self.act(Act::Use(kt));
            }
            return (Vec::new(), Some(p));
        }
        let loan = self.loan(p.clone(), true, e.span, By::Slice);
        for kt in info.key_temps {
            self.act(Act::Use(kt));
        }
        (vec![loan, Src::Of(p.local)], Some(p))
    }

    fn slice_ends(&mut self, args: &[SliceArg]) {
        for a in args {
            match a {
                SliceArg::Index(x) => drop(self.value(x, "")),
                SliceArg::Range { start, end, step, .. } => {
                    for x in [start, end, step].into_iter().flatten() {
                        self.value(x, "");
                    }
                }
            }
        }
    }

    // --- expressions ---

    /// `e` is used as a value: what does not copy moves. Returns what the value borrows. `how` says who
    /// takes it.
    fn value(&mut self, e: &Expr, how: &'static str) -> Vec<Src> {
        if self.is_lent_vec(e) { self.borrow(e) } else { self.plain_value(e, how) }
    }

    fn plain_value(&mut self, e: &Expr, how: &'static str) -> Vec<Src> {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) => Vec::new(),
            ExprKind::Field(b, f) if f == "len" && self.ty(e) == Ty::Int("usize") => {
                if let Some(info) = self.place_info(b, false) {
                    self.act(Act::Read(info.place, e.span));
                    for kt in info.key_temps {
                        self.act(Act::Use(kt));
                    }
                }
                Vec::new()
            }
            ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. } => {
                let Some(info) = self.place_info(e, false) else { return Vec::new() };
                let p = info.place;
                let (ty, local) = (self.ty(e), p.local);
                let l = &self.locals[local];
                if l.holder == Holder::MutRef && p.path.is_empty() && matches!(ty, Ty::Slice(_)) {
                    // Codegen writes `&*xs`.
                    let res = vec![self.loan(p, false, e.span, By::Slice), Src::Of(local)];
                    for kt in info.key_temps {
                        self.act(Act::Use(kt));
                    }
                    return res;
                }
                if l.closure.is_some_and(|c| c.once || c.changes) {
                    self.act(Act::Move(p, e.span, how));
                } else {
                    self.take(p, &ty, e.span, how);
                }
                for kt in info.key_temps {
                    self.act(Act::Use(kt));
                }
                if Self::may_borrow(&ty) || ty == Ty::Unknown {
                    std::iter::once(Src::Of(local)).chain(info.default_temps.into_iter().map(Src::Of)).collect()
                } else {
                    Vec::new()
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) => {
                self.value(x, how);
                Vec::new()
            }
            ExprKind::Try(x) => self.value(x, "`?` takes it"),
            ExprKind::Binary(op, l, r) => {
                self.binary(*op, l, r);
                Vec::new()
            }
            ExprKind::Call { callee, args } => self.call(callee, args, e),
            ExprKind::MethodCall { receiver, method, args } => self.method(receiver, method, args, e),
            ExprKind::SliceIndex { base, args } => {
                let srcs = self.borrow(base);
                let held = self.temp(srcs.clone(), base.span);
                self.slice_ends(args);
                self.act(Act::Use(held));
                if Self::may_borrow(&self.ty(e)) { srcs } else { Vec::new() }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                let mut srcs = Vec::new();
                for x in fields.iter().map(|(_, x)| x).chain(rest.as_deref()) {
                    srcs.extend(self.value(x, "the struct takes it"));
                }
                srcs
            }
            ExprKind::ArrayLit(xs) => {
                let of_slices = matches!(self.ty(e), Ty::Vec(t) | Ty::Array(t, _) if matches!(*t, Ty::Slice(_)));
                let mut srcs = Vec::new();
                for x in xs {
                    // What `comptime` left behind has one span for the whole and for every part.
                    srcs.extend(if x.span != e.span || (of_slices && matches!(x.kind, ExprKind::ArrayLit(_))) {
                        self.value(x, "the list takes it")
                    } else {
                        self.plain_value(x, "the list takes it")
                    });
                }
                srcs
            }
            ExprKind::Repeat(x, _) => {
                if x.span == e.span { self.plain_value(x, "the array takes it") } else { self.value(x, "the array takes it") }
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => self.if_value(cond, then_blk, else_blk),
            ExprKind::Match { scrutinee, arms } => self.match_value(scrutinee, arms),
            ExprKind::Block(b) | ExprKind::Comptime(b) => self.block(b),
            ExprKind::Supervise { body, on_err } => {
                let from = self.at;
                let out = self.temp(Vec::new(), e.span);
                let mut ends = Vec::new();
                for b in [Some(body), on_err.as_ref()].into_iter().flatten() {
                    self.after(from);
                    let loops = std::mem::take(&mut self.loops);
                    let srcs = self.block(b);
                    self.loops = loops;
                    self.act(Act::Hold { local: out, srcs, add: false });
                    ends.push(self.at);
                }
                if ends.len() == 2 {
                    // The first block may stop anywhere, so what it took is gone in the second.
                    let second = self.nodes[from].next.last().copied().unwrap_or(from);
                    self.edge(ends[0], second);
                }
                self.join(&ends);
                vec![Src::Of(out)]
            }
            ExprKind::Closure { params, body } => self.closure(params, body, e),
        }
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr) {
        match op {
            BinOp::And | BinOp::Or => {
                self.value(l, "");
                let from = self.at;
                self.after(from);
                self.value(r, "");
                let end = self.at;
                self.join(&[from, end]);
            }
            _ => {
                let compares = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                let mut held = Vec::new();
                for x in [l, r] {
                    let by_ref = (compares || op == BinOp::Add) && self.copies(&self.ty(x)) == Some(false);
                    let srcs = if by_ref { self.borrow(x) } else { self.value(x, "the operator takes it") };
                    if !srcs.is_empty() {
                        held.push(self.temp(srcs, x.span));
                    }
                }
                held.into_iter().for_each(|t| self.act(Act::Use(t)));
            }
        }
    }

    fn match_value(&mut self, scrutinee: &Expr, arms: &[MatchArm]) -> Vec<Src> {
        let is_place = matches!(scrutinee.kind, ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. });
        let (on, extra) = if is_place {
            let Some(info) = self.place_info(scrutinee, false) else {
                let t = self.temp(Vec::new(), scrutinee.span);
                return self.arms(Place { local: t, path: Vec::new() }, &[], scrutinee.span, false, arms);
            };
            for kt in info.key_temps {
                self.act(Act::Use(kt));
            }
            (info.place, info.default_temps)
        } else {
            let srcs = self.value(scrutinee, "");
            (Place { local: self.temp(srcs, scrutinee.span), path: Vec::new() }, Vec::new())
        };
        self.arms(on, &extra, scrutinee.span, is_place, arms)
    }

    fn arms(&mut self, on: Place, extra: &[LocalId], span: Span, is_place: bool, arms: &[MatchArm]) -> Vec<Src> {
        self.act(Act::Read(on.clone(), span));
        let from = self.at;
        let out = self.temp(Vec::new(), span);
        let mut ends = Vec::new();
        for a in arms {
            let key = (a.span.start, a.span.end);
            loop {
                let undo = self.snapshot();
                self.after(from);
                let (srcs, bound) = self.arm(a, &on, extra, is_place && !self.value_arms.contains(&key));
                if bound.is_some_and(|b| self.taken.contains(&b)) {
                    // The arm takes the value, so its name has to be the value itself.
                    self.undo(undo);
                    self.value_arms.insert(key);
                    continue;
                }
                self.act(Act::Hold { local: out, srcs, add: false });
                break;
            }
            ends.push(self.at);
        }
        if ends.is_empty() {
            ends.push(from);
        }
        self.join(&ends);
        vec![Src::Of(out)]
    }

    /// Returns what the arm's value borrows, and the name that could still become a value.
    fn arm(&mut self, a: &MatchArm, on: &Place, extra: &[LocalId], may_borrow: bool) -> (Vec<Src>, Option<LocalId>) {
        let outer = std::mem::take(&mut self.temps);
        if let Some(c) = &a.cond {
            self.scopes.push(Vec::new());
            self.arm_name(a, on, extra, Look::InCondition);
            self.arm_condition(c);
            self.end_statement();
            self.end_scope();
        }
        self.scopes.push(Vec::new());
        let bound = self.arm_name(a, on, extra, if may_borrow { Look::InArm } else { Look::No });
        let srcs = self.value(&a.body, "it is the value of the `match`");
        let srcs = self.leave_block(srcs, a.body.span);
        self.temps.extend(outer);
        (srcs, bound)
    }

    /// Makes the name in the pattern of an arm known. Returns it if it could still become a value.
    fn arm_name(&mut self, a: &MatchArm, on: &Place, extra: &[LocalId], look: Look) -> Option<LocalId> {
        let ty = self.facts.bindings.get(&(a.span.start, a.span.end))?.clone();
        let name = *a.pattern.names().first()?;
        let mut places = Vec::new();
        places_of_name(&a.pattern, on, &mut places);
        let from = self.locals[on.local].holder;
        let id = match self.copies(&ty) {
            None => {
                places.into_iter().for_each(|p| self.act(Act::Read(p, a.span)));
                self.local(name, Holder::Open, Origin::Pattern, false, a.span)
            }
            Some(true) => {
                places.into_iter().for_each(|p| self.act(Act::Read(p, a.span)));
                let holder = if matches!(ty, Ty::Slice(_)) { Holder::Ref } else { Holder::Own };
                let id = self.local(name, holder, Origin::Pattern, false, a.span);
                self.locals[id].is_slice = matches!(ty, Ty::Slice(_));
                let mut srcs = vec![Src::Of(on.local)];
                srcs.extend(extra.iter().map(|t| Src::Of(*t)));
                self.act(Act::Hold { local: id, srcs, add: false });
                id
            }
            Some(false) if look != Look::No => {
                let whole = from == Holder::Own && !on.path.iter().any(Step::is_elem);
                let mut srcs: Vec<Src> = places.into_iter().flat_map(|p| self.borrow_place(p, a.span)).collect();
                srcs.extend(extra.iter().map(|t| Src::Of(*t)));
                let id = self.local(name, Holder::Ref, Origin::Pattern, false, a.span);
                self.act(Act::Hold { local: id, srcs, add: false });
                if look == Look::InArm {
                    self.ref_arms.insert((a.span.start, a.span.end));
                    if whole {
                        self.may_take.insert(id);
                        self.bind(name, id);
                        return Some(id);
                    }
                }
                id
            }
            Some(false) => {
                self.ref_arms.remove(&(a.span.start, a.span.end));
                places.into_iter().for_each(|p| self.take(p, &ty, a.span, "the arm takes it"));
                let id = self.local(name, Holder::Own, Origin::Pattern, false, a.span);
                self.act(Act::Hold { local: id, srcs: vec![Src::Of(on.local)], add: false });
                id
            }
        };
        self.bind(name, id);
        None
    }

    /// The condition of an arm. Rust goes on to the next arm after it, so it leaves all as it is.
    fn arm_condition(&mut self, c: &Expr) {
        let (outside, at, acts, nodes) = (self.locals.len(), self.at, self.nodes[self.at].acts.len(), self.nodes.len());
        self.value(c, "");
        let new = self.nodes[at].acts[acts..].iter().chain(self.nodes[nodes..].iter().flat_map(|n| &n.acts));
        let found = new.filter_map(|act| match act {
            Act::Write(p, span) => Some((p.clone(), *span, true)),
            Act::Move(p, span, _) => Some((p.clone(), *span, false)),
            Act::Borrow(l) if self.loans[*l].is_mut => Some((self.loans[*l].place.clone(), self.loans[*l].span, true)),
            _ => None,
        });
        for (p, span, changes) in found.filter(|(p, ..)| p.local < outside).collect::<Vec<_>>() {
            let shown = self.show(&p);
            let (code, what, label) = match changes {
                true => (NOT_MUT, "change", "do it in the arm: `Some(n) => { .. if n > 3 { .. } }`".to_string()),
                false => (BORROWED, "take", format!("write `copy({})`", shown)),
            };
            self.report(code, span, format!("the condition of an arm cannot {} `{}`: it only looks", what, shown), label, None);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            nodes: self.nodes.clone(),
            at: self.at,
            locals: self.locals.clone(),
            loans: self.loans.clone(),
            scopes: self.scopes.clone(),
            temps: self.temps.clone(),
            diags: self.diags.len(),
            reported: self.reported.clone(),
            ref_arms: self.ref_arms.clone(),
            lent_items: self.lent_items.clone(),
            taking: self.taking.clone(),
            copied: self.copied.clone(),
        }
    }

    fn undo(&mut self, s: Snapshot) {
        self.taken.retain(|l| *l < s.locals.len());
        self.may_take.retain(|l| *l < s.locals.len());
        self.chain_only.retain(|l| *l < s.locals.len());
        self.nodes = s.nodes;
        self.at = s.at;
        self.locals = s.locals;
        self.loans = s.loans;
        self.scopes = s.scopes;
        self.temps = s.temps;
        self.diags.truncate(s.diags);
        self.reported = s.reported;
        self.ref_arms = s.ref_arms;
        self.lent_items = s.lent_items;
        self.taking = s.taking;
        self.copied = s.copied;
    }

    // --- calls ---

    /// The arguments of a call. `uses`: what the function does with each. Returns what each one borrows.
    fn args(&mut self, args: &[CallArg], uses: &[ArgUse], how: &'static str) -> Vec<LocalId> {
        // `f(mut x, x + 1)`: codegen puts the plain values first if they read what is lent.
        let lent: Vec<&str> = args.iter().zip(uses).filter(|(_, u)| **u == ArgUse::Change).filter_map(|(a, _)| place_root(&a.expr)).collect();
        let clash = args.iter().zip(uses).any(|(a, u)| *u == ArgUse::Take && lent.iter().any(|l| mentions(&a.expr, l)));
        let mut order: Vec<usize> = (0..args.len()).collect();
        if clash {
            order.sort_by_key(|i| uses[*i] != ArgUse::Take);
        }
        let mut held = vec![usize::MAX; args.len()];
        for i in order {
            let a = &args[i].expr;
            let ty = self.ty(a);
            if uses[i] == ArgUse::Take && args[i].mode != ParamMode::Move && !matches!(ty, Ty::Slice(_)) && self.copies(&ty) == Some(true) {
                self.copied.insert((a.span.start, a.span.end));
            }
            let srcs = match uses[i] {
                // Codegen writes `&5`, but nothing that is returned can come from a number.
                ArgUse::Read if matches!(self.ty(a), Ty::Bool | Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat) => self.value(a, ""),
                ArgUse::Read => self.borrow(a),
                ArgUse::Change => self.borrow_mut(a).0,
                ArgUse::Take => self.value(a, how),
            };
            held[i] = self.temp(srcs, a.span);
        }
        for h in &held {
            self.act(Act::Use(*h));
        }
        held
    }

    fn call(&mut self, callee: &Expr, args: &[CallArg], e: &Expr) -> Vec<Src> {
        let ret = self.ty(e);
        let gives = |held: &[LocalId]| -> Vec<Src> {
            if Self::may_borrow(&ret) { held.iter().map(|h| Src::Of(*h)).collect() } else { Vec::new() }
        };
        let name = match &callee.kind {
            ExprKind::Ident(n) => n.as_str(),
            ExprKind::Path(segs) => {
                let reads = vector_load(callee, args).is_some() || vector_gather(callee, args).is_some();
                let text = builtins::reads_text(segs);
                let uses: Vec<ArgUse> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| if (reads && i == 0) || (text && self.ty(&a.expr) == Ty::Str) { ArgUse::Read } else { self.plain_use(a) })
                    .collect();
                let held = self.args(args, &uses, "the call takes it");
                return if reads { Vec::new() } else { gives(&held) };
            }
            _ => {
                self.value(callee, "");
                for a in args {
                    self.value(&a.expr, "the call takes it");
                }
                return Vec::new();
            }
        };
        if let Some(f) = self.find(name) {
            let uses: Vec<ArgUse> = args.iter().map(|a| self.plain_use(a)).collect();
            let held = self.args(args, &uses, "a closure takes its arguments");
            let place = Place { local: f, path: Vec::new() };
            match self.locals[f].closure {
                Some(c) if c.once => self.act(Act::Move(place, callee.span, "the closure uses up what it took, so it runs only once")),
                Some(c) if c.changes => {
                    let l = self.loan(place, true, callee.span, By::Slice);
                    let t = self.temp(vec![l, Src::Of(f)], callee.span);
                    self.act(Act::Use(t));
                }
                _ => self.act(Act::Read(place, callee.span)),
            }
            let mut srcs = gives(&held);
            if Self::may_borrow(&ret) {
                srcs.push(Src::Of(f));
            }
            return srcs;
        }
        if self.w.lemmas.contains(name) || (name == "proof_assert" && !self.w.fns.contains_key(name)) {
            return Vec::new();
        }
        if let Some(sig) = self.w.fns.get(name).copied() {
            let is_tp = |p: &Param| matches!(&p.ty, TypeExpr::Named(n, a) if a.is_empty() && sig.type_params.iter().any(|t| &t.name == n));
            let use_of = |i: usize| match sig.params.get(i) {
                Some(p) => match p.mode {
                    ParamMode::Mut | ParamMode::Out => ArgUse::Change,
                    ParamMode::Read if !is_tp(p) && !is_copy_value_type(&p.ty) => ArgUse::Read,
                    _ => ArgUse::Take,
                },
                None => ArgUse::Take,
            };
            let uses: Vec<ArgUse> = (0..args.len()).map(use_of).collect();
            let held = self.args(args, &uses, "the call takes it");
            return gives(&held);
        }
        if let ("cpu_parallel_chunks_mut", Some(f)) = (name, args.get(2)) {
            self.gets_chunks.insert((f.expr.span.start, f.expr.span.end));
        }
        if let ("cpu_parallel_chunks_mut" | "cpu_parallel_for", Some(f)) = (name, args.get(2)) {
            self.repeated.insert((f.expr.span.start, f.expr.span.end));
        }
        let uses: Vec<ArgUse> = args
            .iter()
            .enumerate()
            .map(|(i, a)| match name {
                "view_mut" | "tex_store_2d" if i == 0 => ArgUse::Change,
                "cpu_parallel_chunks_mut" if i == 1 => ArgUse::Change,
                "tile_mma" if i == 2 => ArgUse::Change,
                _ if builtins::reads_args(name) || (name == "assert" && i == 1) || (i == 0 && builtins::reads_first(name)) => ArgUse::Read,
                _ => self.plain_use(a),
            })
            .collect();
        let held = self.args(args, &uses, "the call takes it");
        if matches!(name, "copy" | "embed_bytes" | "embed_text") { Vec::new() } else { gives(&held) }
    }

    /// An argument of something that is not a function of the program. The type checker knows where a
    /// `Vec` goes in as a slice, and codegen writes `&` there.
    fn plain_use(&self, a: &CallArg) -> ArgUse {
        match a.mode {
            ParamMode::Mut | ParamMode::Out => ArgUse::Change,
            _ => ArgUse::Take,
        }
    }

    fn method(&mut self, receiver: &Expr, method: &str, args: &[CallArg], e: &Expr) -> Vec<Src> {
        let on = self.ty(receiver);
        let ret = self.ty(e);
        let store = match args {
            // `mut` in front may be missing.
            [xs, at] if method == "store" && matches!(&on, Ty::Named(n, _) if simd_type(n).is_some()) => Some((&xs.expr, &at.expr)),
            _ => vector_store(method, args),
        };
        if let Some((xs, at)) = store {
            self.value(receiver, "");
            self.value(at, "");
            let (srcs, _) = self.borrow_mut(xs);
            let t = self.temp(srcs, xs.span);
            self.act(Act::Use(t));
            return Vec::new();
        }
        if let ("dispatch_1d", Some(f)) = (method, args.get(3)) {
            self.gets_chunks.insert((f.expr.span.start, f.expr.span.end));
        }
        let class = on.class();
        let closures = || args.iter().filter(|a| matches!(a.expr.kind, ExprKind::Closure { .. })).map(|a| (a.expr.span.start, a.expr.span.end));
        let on_elements = matches!(class, "Vec" | "[]" | "Iter" | "Pairs");
        if on_elements || matches!(class, "Option" | "Result" | "str") {
            // `o.unwrap_or_else(|| ..)` runs it at once, or never.
            self.staying.extend(closures());
        }
        if on_elements {
            self.repeated.extend(closures());
        }
        if builtins::lends_to_closure(class, method) {
            self.lent.extend(closures());
        }
        let use_of_self = builtins::self_use(class, method);
        // A chain like `f(x).g(y)` runs `f` first; codegen runs arguments that change `v` before `v.g(..)`.
        let is_place = match &receiver.kind {
            ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. } => true,
            // `xs[a..b].sort()`
            ExprKind::SliceIndex { args, .. } => use_of_self == SelfUse::Change && plain_range(args).is_some(),
            _ => false,
        };
        let early = if is_place { None } else { Some(self.value(receiver, "")).map(|s| (self.temp(s.clone(), receiver.span), s)) };
        let uses: Vec<ArgUse> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let ty = self.ty(&a.expr);
                if builtins::borrows_arg(class, method, i) && self.copies(&ty) == Some(false) { ArgUse::Read } else { self.plain_use(a) }
            })
            .collect();
        let held = self.args(args, &uses, "the method takes it");
        for (h, a) in held.iter().zip(args) {
            if matches!(self.ty(&a.expr), Ty::Fn(_, gives) if !Self::may_borrow(&gives)) {
                self.chain_only.insert(*h);
            }
        }
        let held: Vec<Src> = held.into_iter().map(Src::Of).collect();
        if let ("Io" | "SmpCpuScope", "spawn") = (class, method) {
            self.act(Act::Spawn { srcs: held.clone(), span: e.span, in_scope: class == "SmpCpuScope" });
        }
        let (is_step, on_step) = (matches!(ret, Ty::Iter(_)), matches!(on, Ty::Iter(_)));
        let given = |c: &Self, srcs: Vec<Src>| -> Vec<Src> {
            let stays = |s: &Src| is_step || !matches!(s, Src::Of(h) if c.chain_only.contains(h));
            if Self::may_borrow(&ret) { srcs.into_iter().filter(stays).collect() } else { Vec::new() }
        };
        if let Some((t, srcs)) = early {
            self.act(Act::Use(t));
            if use_of_self == SelfUse::Change && matches!(on, Ty::Slice(_)) && self.nodes[self.at].reached {
                self.report(
                    NOT_MUT,
                    receiver.span,
                    "cannot change a slice that only reads".to_string(),
                    "copy it first: `let mut own = copy(..);`".to_string(),
                    None,
                );
            }
            // `f()[..]` borrows from a value that is gone after the statement, and so does `f().iter()`.
            let borrows = matches!(method, "as_slice" | "as_mut_slice" | "as_bytes") || (is_step && !on_step);
            let own = if borrows { vec![self.loan(Place { local: t, path: Vec::new() }, false, receiver.span, By::Slice)] } else { Vec::new() };
            // Every step of a chain keeps what the steps before it borrow.
            let before = if on_step { srcs } else { vec![Src::Of(t)] };
            return given(self, own.into_iter().chain(before).chain(held).collect());
        }
        let (mine, place) = match use_of_self {
            SelfUse::Change => self.borrow_mut(receiver),
            SelfUse::Take => (self.value(receiver, "the method takes it"), None),
            SelfUse::Read => (self.borrow(receiver), None),
        };
        let t = self.temp(mine, receiver.span);
        self.act(Act::Use(t));
        for h in &held {
            if let Src::Of(h) = h {
                self.act(Act::Use(*h));
            }
        }
        // A slice borrows, but what is copied into it stays there only if its elements borrow.
        let keeps = match &on {
            Ty::Slice(t) => Self::may_borrow(t),
            t => Self::may_borrow(t) || *t == Ty::Unknown,
        };
        if let Some(p) = place.filter(|_| !held.is_empty() && keeps) {
            // `parts.push(xs[..2])`
            let srcs = held.iter().copied().filter(|s| !matches!(s, Src::Of(h) if self.chain_only.contains(h))).collect();
            self.act(Act::Hold { local: p.local, srcs, add: true });
        }
        given(self, std::iter::once(Src::Of(t)).chain(held).collect())
    }

    // --- closures ---

    fn closure(&mut self, params: &[String], body: &Expr, e: &Expr) -> Vec<Src> {
        let mut inner = Body::new(self.w, self.facts);
        inner.copy_tps = self.copy_tps.clone();
        inner.locals = self.locals.clone();
        inner.locals.iter_mut().for_each(|l| l.outside = true);
        inner.scopes = self.scopes.clone();
        inner.value_arms = self.value_arms.clone();
        inner.passed_on = self.passed_on.clone();
        inner.may_take = self.may_take.clone();
        let outside = inner.locals.len();
        inner.scopes.push(Vec::new());
        let types = match self.ty(e) {
            Ty::Fn(types, ret) => {
                inner.gives_slice = Self::may_borrow(&ret);
                types
            }
            _ => Vec::new(),
        };
        for (i, p) in params.iter().enumerate() {
            let chunk = i == 1 && self.gets_chunks.contains(&(e.span.start, e.span.end));
            let is_slice = matches!(types.get(i), Some(Ty::Slice(_)));
            // `gpu_graph` lends it to build with.
            let builder = matches!(types.get(i), Some(Ty::Named(n, _)) if n == "GpuGraphBuilder");
            let lent = self.lent.contains(&(e.span.start, e.span.end));
            let holder = match types.get(i) {
                _ if chunk || builder => Holder::MutRef,
                _ if is_slice => Holder::Ref,
                // Codegen makes a `str` of its own, if it is used for more than a look.
                Some(t) if lent && *t != Ty::Str && self.copies(t) == Some(false) => Holder::Ref,
                Some(t) if self.copies(t).is_some() => Holder::Own,
                _ => Holder::Open,
            };
            let id = inner.local(p, holder, Origin::Pattern, chunk || builder, e.span);
            inner.locals[id].is_slice = chunk || is_slice;
            inner.bind(p, id);
        }
        inner.scopes.push(Vec::new());
        match closure_block(body) {
            Some(b) => inner.whole_body(b),
            None => {
                let srcs = inner.value(body, "it is the value of the closure");
                inner.give(srcs, body.span);
                inner.end_statement();
                inner.end_scope();
            }
        }
        for (_, l) in inner.scopes.pop().expect("the parameters") {
            inner.act(Act::Dead(l));
        }
        let mut diags = inner.finish();
        self.diags.append(&mut diags);
        self.reported.extend(inner.reported.iter().cloned());
        self.ref_arms.extend(inner.ref_arms.iter().copied());
        self.lent_items.extend(inner.lent_items.iter().copied());
        self.value_arms.extend(inner.value_arms.iter().copied());
        self.taking.extend(inner.taking.iter().copied());
        self.copied.extend(inner.copied.iter().copied());
        self.taken.extend(inner.taken.iter().copied().filter(|l| *l < outside));

        // What the body does with the variables around it.
        let mut read: Vec<(Place, Span)> = Vec::new();
        let mut changed: Vec<(Place, Span)> = Vec::new();
        let mut taken: Vec<(Place, Span)> = Vec::new();
        for act in inner.nodes.iter().flat_map(|n| &n.acts) {
            match act {
                Act::Read(p, s) if p.local < outside => read.push((p.clone(), *s)),
                Act::Write(p, s) if p.local < outside => changed.push((p.clone(), *s)),
                Act::Move(p, s, _) if p.local < outside => taken.push((p.clone(), *s)),
                Act::Borrow(l) => {
                    let l = &inner.loans[*l];
                    if l.place.local < outside {
                        if l.is_mut { &mut changed } else { &mut read }.push((l.place.clone(), l.span));
                    }
                }
                _ => {}
            }
        }
        let how = ClosureUse { changes: !changed.is_empty(), once: !taken.is_empty() };
        let mut srcs = Vec::new();
        // Codegen writes `move ||` for a closure that may leave the function: it takes all it names.
        let key = (e.span.start, e.span.end);
        let takes_all = params.is_empty() && !self.staying.contains(&key);
        if takes_all {
            self.taking.insert(key);
        }
        // An index is not a part of what a closure borrows or takes: `|| ps[i].k += 1` holds all of `ps`.
        let whole = |p: &Place| {
            let n = p.path.iter().position(Step::is_elem).unwrap_or(p.path.len());
            Place { local: p.local, path: p.path[..n].to_vec() }
        };
        let changed_in = |p: &Place| changed.iter().any(|(c, _)| c.local == p.local && whole(c).path.starts_with(&p.path));
        for (p, span) in &taken {
            if self.repeated.contains(&key) {
                let shown = self.show(p);
                let msg = format!("cannot take `{}` here: the closure runs once for every element", shown);
                self.report(BORROWED, *span, msg, format!("write `copy({})`", shown), None);
            }
            self.act(Act::Move(whole(p), *span, "the closure takes it"));
        }
        let gone: Vec<LocalId> = taken.iter().map(|(p, _)| p.local).collect();
        let mut seen: Vec<Place> = Vec::new();
        for (is_mut, (p, span)) in changed.iter().map(|x| (true, x)).chain(read.iter().map(|x| (false, x))) {
            let place = whole(p);
            let is_mut = is_mut || changed_in(&place);
            if gone.contains(&p.local) || seen.contains(&place) {
                continue;
            }
            seen.push(place.clone());
            match self.locals[p.local].holder {
                Holder::Open => self.act(Act::Read(place, *span)),
                Holder::Ref => {
                    self.act(Act::Read(place, *span));
                    srcs.push(Src::Of(p.local));
                }
                Holder::MutRef if takes_all => {
                    self.act(Act::Move(Place { local: p.local, path: Vec::new() }, *span, "a closure that is passed on takes all it uses"));
                    srcs.push(Src::Of(p.local));
                }
                Holder::Own if takes_all => {
                    // A number copies; the type of the part tells, and it is known only at its use.
                    if self.place_copies(body, &place) == Some(false) {
                        self.act(Act::Move(place, *span, "a closure that is passed on takes all it uses"));
                    } else {
                        self.act(Act::Read(place, *span));
                    }
                    srcs.push(Src::Of(p.local));
                }
                _ => {
                    srcs.push(self.loan(place, is_mut, *span, By::Closure));
                    srcs.push(Src::Of(p.local));
                }
            }
        }
        let t = self.temp(srcs, e.span);
        self.locals[t].closure = Some(how);
        // `let f = |x| ..;` finds the closure in the last local.
        let copy = self.locals[t].clone();
        self.locals.push(copy);
        vec![Src::Of(t)]
    }

    /// Whether the value at `place` copies by itself, from the type of the expression in `body` that names it.
    fn place_copies(&self, body: &Expr, place: &Place) -> Option<bool> {
        struct Find<'x> {
            name: &'x str,
            path: &'x [Step],
            types: &'x HashMap<(usize, usize), Ty>,
            found: Option<Ty>,
        }
        fn is_it(e: &Expr, name: &str, path: &[Step]) -> bool {
            match (&e.kind, path.split_last()) {
                (ExprKind::Ident(n), None) => n == name,
                (ExprKind::Field(b, f), Some((Step::Field(g), rest))) => f == g && is_it(b, name, rest),
                _ => false,
            }
        }
        impl crate::ast_walk::Visit for Find<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                if self.found.is_none() && is_it(e, self.name, self.path) {
                    self.found = self.types.get(&(e.span.start, e.span.end)).cloned();
                }
                true
            }
        }
        let mut f = Find { name: &self.locals[place.local].name, path: &place.path, types: self.facts.types, found: None };
        crate::ast_walk::walk_expr(&mut f, body);
        self.copies(&f.found?)
    }

    // --- the checks ---

    /// Runs over the graph and reports. The graph stays as it is.
    fn finish(&mut self) -> Vec<Diagnostic> {
        let n = self.nodes.len();
        let mut before: Vec<Option<State>> = vec![None; n];
        before[0] = Some(State::default());
        let mut work = vec![0];
        while let Some(i) = work.pop() {
            let mut s = before[i].clone().expect("only reached nodes are in the list");
            self.nodes[i].acts.iter().for_each(|a| s.step(a));
            for &j in &self.nodes[i].next {
                let new = match &mut before[j] {
                    Some(b) => b.join(&s),
                    b => {
                        *b = Some(s.clone());
                        true
                    }
                };
                if new && !work.contains(&j) {
                    work.push(j);
                }
            }
        }

        let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, node) in self.nodes.iter().enumerate() {
            node.next.iter().for_each(|j| pred[*j].push(i));
        }
        let mut live_out: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
        let mut work: Vec<usize> = (0..n).collect();
        while let Some(i) = work.pop() {
            let mut live = live_out[i].clone();
            self.nodes[i].acts.iter().rev().for_each(|a| live_before(&mut live, a));
            for &j in &pred[i] {
                let len = live_out[j].len();
                live_out[j].extend(live.iter().copied());
                if live_out[j].len() > len && !work.contains(&j) {
                    work.push(j);
                }
            }
        }

        // A loan that a `ret` gives to the caller lasts for the caller too, so rustc counts it as in use on
        // every way from there on, also on those that do not return it.
        let mut returned: BTreeSet<LoanId> = BTreeSet::new();
        for (i, node) in self.nodes.iter().enumerate() {
            let Some(mut s) = before[i].clone() else { continue };
            for a in &node.acts {
                if let Act::Return(srcs, _) = a {
                    returned.extend(s.of(srcs).into_iter().filter(|l| self.locals[self.loans[*l].place.local].holder == Holder::MutRef));
                }
                s.step(a);
            }
        }

        let nodes = std::mem::take(&mut self.nodes);
        for (i, node) in nodes.iter().enumerate() {
            let Some(mut s) = before[i].clone() else { continue };
            let mut live = live_out[i].clone();
            let mut after = Vec::with_capacity(node.acts.len());
            for a in node.acts.iter().rev() {
                after.push(live.clone());
                live_before(&mut live, a);
            }
            for (a, live) in node.acts.iter().zip(after.iter().rev()) {
                let mut in_use: BTreeSet<LoanId> = live.iter().filter_map(|l| s.holds.get(l)).flatten().copied().collect();
                in_use.extend(returned.intersection(&s.issued));
                self.check_act(a, &s, &in_use);
                s.step(a);
            }
        }
        self.nodes = nodes;
        std::mem::take(&mut self.diags)
    }

    fn check_act(&mut self, act: &Act, s: &State, in_use: &BTreeSet<LoanId>) {
        match act {
            Act::Read(p, span) => {
                self.not_moved(p, *span, s);
                self.no_conflict(p, *span, in_use, false);
            }
            Act::Write(p, span) => {
                if !p.path.is_empty() {
                    let prefix = |path: &Vec<Step>| p.path.starts_with(path) && path.len() < p.path.len();
                    let gone = s.moved.iter().find(|((l, path), _)| *l == p.local && prefix(path)).map(|(_, v)| *v);
                    if let Some((at, how)) = gone {
                        self.moved(p, *span, at, how, false);
                    }
                }
                self.no_conflict(p, *span, in_use, true);
            }
            Act::Move(p, span, _) => {
                // What goes over `p` in a loop is in the way of the first move already.
                if !in_use.iter().any(|l| self.loans[*l].by == By::Loop && self.loans[*l].place.overlaps(p)) {
                    self.not_moved(p, *span, s);
                }
                self.no_conflict(p, *span, in_use, true);
            }
            Act::Borrow(l) => {
                let loan = self.loans[*l].clone();
                // The list of a loop was there before the first round, and what takes it in a round has the error.
                if loan.by != By::Item {
                    self.not_moved(&loan.place, loan.span, s);
                }
                self.no_conflict(&loan.place, loan.span, in_use, loan.is_mut);
            }
            Act::Use(_) | Act::Hold { .. } => {}
            Act::Dead(l) => {
                let hit = in_use.iter().map(|i| &self.loans[*i]).find(|x| x.place.local == *l && self.locals[*l].holder == Holder::Own);
                if let Some(loan) = hit.cloned() {
                    self.outlives(&loan);
                }
            }
            Act::Return(srcs, span) => {
                let of = s.of(srcs);
                let hit = of.iter().map(|i| &self.loans[*i]).find(|x| {
                    let l = &self.locals[x.place.local];
                    l.holder == Holder::Own && !l.outside
                });
                if let Some(loan) = hit.cloned() {
                    let l = self.locals[loan.place.local].clone();
                    let (msg, label) = match l.origin {
                        Origin::Temp => ("the returned slice is a part of a value that ends here".to_string(), "return a `Vec` instead, as with `copy(..)`".to_string()),
                        _ => (
                            format!("the returned slice is a part of `{}`, which ends with the function", l.name),
                            format!("return a `Vec` instead: `copy(..)` of the slice, or `{}` itself", l.name),
                        ),
                    };
                    self.report(OUTLIVES, *span, msg, label, Some((loan.span, "the slice is made here")));
                }
            }
            Act::Spawn { srcs, span, in_scope } => {
                let ends_first = |x: &Loan| {
                    let l = &self.locals[x.place.local];
                    !in_scope || (l.holder == Holder::Own && !l.outside)
                };
                let of = s.of(srcs);
                let Some(loan) = of.iter().map(|i| &self.loans[*i]).find(|x| ends_first(x)).cloned() else { return };
                let shown = self.show(&loan.place);
                let what = if *in_scope { "which ends before the job does" } else { "because it may run longer than the function" };
                let msg = format!("the job cannot borrow from `{}`, {}", shown, what);
                let label = "give it a value of its own: `let own = copy(..);` before the closure, and use `own` in it".to_string();
                self.report(OUTLIVES, *span, msg, label, Some((loan.span, "it is borrowed here")));
            }
        }
    }

    fn outlives(&mut self, loan: &Loan) {
        let l = self.locals[loan.place.local].clone();
        let (msg, label) = match l.origin {
            Origin::Temp => (
                "the slice is a part of a value without a name, which ends with this statement".to_string(),
                "give the value a name first: `let v = ..;`".to_string(),
            ),
            _ => (
                format!("the slice is a part of `{}`, which ends before the slice is last used", l.name),
                format!("declare `{}` in the outer block, or take a `copy(..)` of the slice", l.name),
            ),
        };
        self.report(OUTLIVES, loan.span, msg, label, None);
    }

    fn not_moved(&mut self, p: &Place, span: Span, s: &State) {
        let hit = s.moved.iter().find(|((l, path), _)| *l == p.local && path.iter().zip(&p.path).all(|(a, b)| a == b));
        let Some(((_, path), (at, how))) = hit else { return };
        let part = path.len() > p.path.len();
        let (at, how) = (*at, *how);
        // `v[1]` after `v` moved: `v` is what is gone.
        let gone = Place { local: p.local, path: p.path[..path.len().min(p.path.len())].to_vec() };
        self.moved(&gone, span, at, how, part);
    }

    fn moved(&mut self, p: &Place, span: Span, at: Span, how: &str, part: bool) {
        let shown = self.show(p);
        let what = if part { format!("use of `{}` after a part of it moved", shown) } else { format!("use of moved value `{}`", shown) };
        let again = if at == span { " in an earlier pass of the loop" } else { "" };
        let label = format!("write `copy({})` where it moves, to keep it", shown);
        let label = if self.locals[p.local].closure.is_some() { "the closure runs only once".to_string() } else { label };
        let note = if how.is_empty() { format!("moved here{}", again) } else { format!("moved here{}: {}", again, how) };
        self.report(MOVED, span, what, label, Some((at, &note)));
    }

    /// `changes`: the place is written, moved or lent as `mut`.
    fn no_conflict(&mut self, p: &Place, span: Span, in_use: &BTreeSet<LoanId>, changes: bool) {
        let hit = in_use.iter().map(|l| &self.loans[*l]).find(|l| (changes || l.is_mut) && l.by != By::Caller && l.place.overlaps(p));
        let Some(loan) = hit.cloned() else { return };
        if self.locals[p.local].holder == Holder::Ref {
            return;
        }
        let shown = self.show(p);
        if loan.by == By::Closure {
            let msg = format!("`{}` {} while a closure that uses it is still in use", shown, if changes { "changes" } else { "is read" });
            let label = "do it after the last call of the closure, or give the closure a parameter".to_string();
            self.report(IN_USE, span, msg, label, Some((loan.span, "the closure uses it here")));
            return;
        }
        let (msg, label) = if loan.place.is_beside(p) {
            let is_map = loan.place.path.contains(&Step::MapElem) || p.path.contains(&Step::MapElem);
            (
                format!("`{}` is used while `{}` is still in use", shown, self.show(&loan.place)),
                if is_map {
                    "an entry borrows all of its map: do it after the last use, or take a `copy(..)` of the part".to_string()
                } else {
                    "an element borrows all of its `Vec`: do it in a function that gets the `Vec` as a slice (`mut xs: []T`), or after the last use".to_string()
                },
            )
        } else if matches!(loan.by, By::Loop | By::Item) {
            let msg = format!("`{}` changes while a loop still goes over it", shown);
            let list = self.show(&loan.place);
            let own = if list.contains("[..]") { "a `copy(..)` of the list".to_string() } else { format!("`copy({})`", list) };
            let label = format!("change it after the loop, or go over {}", own);
            return self.report(IN_USE, span, msg, label, Some((loan.span, "the loop goes over it here")));
        } else if loan.is_mut {
            (format!("`{}` is used while a `mut` slice of it is still in use", shown), "use it after the last use of the slice".to_string())
        } else {
            (
                format!("`{}` changes while a slice of it is still in use", shown),
                "change it after the last use of the slice, or take a `copy(..)` of the slice".to_string(),
            )
        };
        self.report(IN_USE, span, msg, label, Some((loan.span, "the slice is made here")));
    }
}

fn is_map(t: &Ty) -> bool {
    matches!(t, Ty::Named(n, args) if n == "DetMap" && args.len() == 2)
}

fn is_any_map(t: &Ty) -> bool {
    matches!(t, Ty::Named(n, args) if (n == "DetMap" || n == "FastDetMap") && args.len() == 2)
}

struct PlaceInfo {
    place: Place,
    key_temps: Vec<LocalId>,
    default_temps: Vec<LocalId>,
}

impl PlaceInfo {
    fn of(place: Place) -> Self {
        PlaceInfo { place, key_temps: Vec::new(), default_temps: Vec::new() }
    }
}

/// The name for the list that a loop with the variable `at` goes over.
fn held_for(at: &str) -> String {
    format!("__held{}", at)
}

/// How an arm gets at the value that its pattern names.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    InCondition,
    InArm,
    /// The arm takes the value.
    No,
}

/// The places in `on` that the name of a pattern stands for: one in each alternative.
fn places_of_name(p: &Pattern, on: &Place, out: &mut Vec<Place>) {
    match &p.kind {
        PatternKind::Name(_) => out.push(on.clone()),
        PatternKind::Variant { variant, of: Some(p), .. } => places_of_name(p, &on.clone().step(Step::Field(format!("::{}", variant))), out),
        PatternKind::Any(all) => all.iter().for_each(|p| places_of_name(p, on, out)),
        _ => {}
    }
}

struct Snapshot {
    nodes: Vec<Node>,
    at: usize,
    locals: Vec<Local>,
    loans: Vec<Loan>,
    scopes: Vec<Vec<(String, LocalId)>>,
    temps: Vec<LocalId>,
    diags: usize,
    reported: HashSet<(String, usize)>,
    ref_arms: HashSet<ArmSpan>,
    lent_items: HashSet<ArmSpan>,
    taking: HashSet<ArmSpan>,
    copied: HashSet<ArmSpan>,
}

#[derive(Clone, Copy, PartialEq)]
enum ArgUse {
    Read,
    Change,
    Take,
}

/// The names of closures that `body` uses for more than a call.
fn names_passed_on(body: &Block, types: &HashMap<ArmSpan, Ty>) -> HashSet<String> {
    struct Uses<'a>(HashMap<String, (usize, usize)>, &'a HashMap<ArmSpan, Ty>);
    impl crate::ast_walk::Visit for Uses<'_> {
        fn expr(&mut self, e: &Expr) -> bool {
            // Another variable can have the same name.
            let is_other = |e: &Expr| self.1.get(&(e.span.start, e.span.end)).is_some_and(|t| !matches!(t, Ty::Fn(..) | Ty::Unknown));
            match &e.kind {
                ExprKind::Ident(n) if !is_other(e) => self.0.entry(n.clone()).or_default().0 += 1,
                ExprKind::Call { callee, .. } => {
                    if let (ExprKind::Ident(n), false) = (&callee.kind, is_other(callee)) {
                        self.0.entry(n.clone()).or_default().1 += 1;
                    }
                }
                _ => {}
            }
            true
        }
    }
    let mut v = Uses(HashMap::new(), types);
    crate::ast_walk::walk_block(&mut v, body);
    v.0.into_iter().filter(|(_, (all, calls))| all > calls).map(|(n, _)| n).collect()
}

#[cfg(test)]
mod tests {
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::{CheckMode, SchrimpManifest, parse_and_check_mode};

    /// `scripts/fuzz-check-rustc.mjs --rejected` asks rustc about programs that `smp check` rejects. No
    /// command writes Rust for those, so this does.
    #[test]
    #[ignore = "a tool for scripts/fuzz-check-rustc.mjs"]
    fn emit_without_check() {
        let dir = std::env::var("SMP_UNCHECKED").expect("SMP_UNCHECKED names the folder with the programs");
        for entry in std::fs::read_dir(dir).expect("the folder with the programs").flatten() {
            let file = entry.path();
            if file.extension().is_some_and(|e| e == "smp") {
                let src = std::fs::read_to_string(&file).expect("a program");
                let (prog, _) = parse_and_check_mode(&file.to_string_lossy(), &src, &SchrimpManifest::default(), CheckMode::Strict);
                std::fs::write(file.with_extension("rs"), emit_rust(&prog, EmitKind::Module { extern_c: false }, false)).expect("write the Rust module");
            }
        }
    }
}
