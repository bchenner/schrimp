//! Gradual type checker. It finds a type for every expression and reports what is certainly wrong:
//! names that do not exist (`NAM00x`) and types that do not match (`TYP00x`).
//!
//! `Ty::Unknown` stands for everything the checker is not sure of, and never causes a report. A
//! missed error is caught later by rustc, a wrong report would block a correct program, so every
//! rule here only covers what rustc rejects for sure. The types follow the Rust that
//! `codegen_rust.rs` writes: no implicit number conversions, literals take their type from use, and
//! references are not part of the type (`x: T` and a read borrow of a `T` are the same here).
//!
//! Proof code (`ens`, `inv`, `ghost`, `@lemma`, ...) is erased before rustc and mixes integer types
//! on purpose, so only its variable names are checked.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::abilities::{Can, Runtime, of_runtime_type};
use crate::array_lens::ARRAY_LENGTH;
use crate::ast::*;
use crate::ast_walk::place_root;
use crate::builtins::{self, Operators, Place};
use crate::capabilities::NOT_GIVEN;
use crate::comptime_eval::int_type_range;
use crate::declarations::DEFINED_TWICE;
use crate::fmt::{FmtMode, pattern_text};
use crate::lane_sums::check_lanes;
use crate::lexer::lex;
use crate::ownership::BORROWED;
use crate::parser::{EACH_IN, EACH_OF, Parser, for_each, is_loop_item};
use crate::patterns::{Values, adds, left_out, ways};
use crate::resolver::IMPORT_BY_NAME;
use crate::sources::Sources;
use crate::span::{Applicability, Diagnostic, Span};
use crate::verify_vcgen::json_inv;

pub const UNDEFINED_VARIABLE: &str = "NAM001";
pub const UNDEFINED_FUNCTION: &str = "NAM002";
pub const UNDEFINED_METHOD: &str = "NAM003";
pub const UNDEFINED_FIELD: &str = "NAM004";
pub const UNDEFINED_TYPE: &str = "NAM005";
pub const UNDEFINED_VARIANT: &str = "NAM006";
pub const MISSING_NAME: &str = "NAM010";
pub const MISMATCH: &str = "TYP001";
pub const BAD_OPERAND: &str = "TYP002";
pub const ARGUMENT_COUNT: &str = "TYP003";
pub const NOT_BOOL: &str = "TYP004";
pub const MISSING_RETURN: &str = "TYP005";
pub const LITERAL_RANGE: &str = "TYP006";
pub const MISSING_FIELD: &str = "TYP007";
pub const MISSING_ARM: &str = "TYP008";
pub const NO_TYPE: &str = "TYP009";
pub const NO_ABILITY: &str = "TYP013";
pub const NO_LOOP: &str = "TYP014";
pub const LOOSE_ITERATOR: &str = "TYP015";
pub const NOT_A_PLACE: &str = "TYP016";
pub const LOST_ERROR: &str = "TYP017";
pub const NEVER_RUNS: &str = "TYP018";

pub fn is_typeck_code(code: &str) -> bool {
    code.starts_with("NAM") || code.starts_with("TYP")
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    /// Not known for sure. Fits everything.
    Unknown,
    /// The expression does not finish (`ret`, `break`).
    Never,
    Unit,
    Bool,
    Str,
    Int(&'static str),
    Float(&'static str),
    /// A number whose type nothing in the function fixes: rustc takes `i32` or `f64`.
    AnyInt,
    AnyFloat,
    Slice(Box<Ty>),
    Vec(Box<Ty>),
    /// `[T; N]`
    Array(Box<Ty>, usize),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    /// A type parameter of the function, or of a signature before it is used.
    Param(String),
    /// User structs and enums, and the runtime types in `builtins::TYPES`.
    Named(String, Vec<Ty>),
    /// A closure: its parameters and what a call gives.
    Fn(Vec<Ty>, Box<Ty>),
    /// `Iter[T]` and `Pairs[K, V]`: a step of a chain like `xs.iter().map(..)`, with one or two values at a time.
    /// Only a method or a parameter of this type takes it.
    Iter(Vec<Ty>),
    /// Found by unification while a function is checked. Not in the results.
    Var(usize),
}

impl Ty {
    /// The name of the type without its arguments, as in `builtins::METHODS`. Empty if it has no name there.
    pub fn class(&self) -> &str {
        match self {
            Ty::Vec(_) => "Vec",
            // An array has the methods of a slice.
            Ty::Slice(_) | Ty::Array(..) => "[]",
            Ty::Str => "str",
            Ty::Option(_) => "Option",
            Ty::Result(..) => "Result",
            Ty::Named(n, _) => n,
            Ty::Iter(items) if items.len() == 1 => "Iter",
            Ty::Iter(_) => "Pairs",
            _ => "",
        }
    }

    /// `f32` or `f64`, which a number is that nothing gives a type.
    pub fn float(&self) -> Option<&'static str> {
        match self {
            Ty::Float(t) => Some(t),
            Ty::AnyFloat => Some("f64"),
            _ => None,
        }
    }

    /// The type as it is written in a program. `None` if a part of it is not known. `complete`: every type in
    /// the function is known, so a number that nothing gives a type is an `i32` or `f64`.
    pub fn written(&self, complete: bool) -> Option<TypeExpr> {
        let go = |t: &Ty| t.written(complete);
        let named = |n: &str, args: Vec<TypeExpr>| TypeExpr::Named(n.to_string(), args);
        Some(match self {
            Ty::AnyInt if complete => named("i32", vec![]),
            Ty::AnyFloat if complete => named("f64", vec![]),
            Ty::Unknown | Ty::Never | Ty::Var(_) | Ty::Fn(..) | Ty::Iter(_) | Ty::AnyInt | Ty::AnyFloat => return None,
            Ty::Unit => TypeExpr::Void,
            Ty::Bool => named("bool", vec![]),
            Ty::Str => named("str", vec![]),
            Ty::Int(n) | Ty::Float(n) => named(n, vec![]),
            Ty::Param(n) => named(n, vec![]),
            Ty::Slice(t) => TypeExpr::Slice(Box::new(go(t)?)),
            Ty::Vec(t) => named("Vec", vec![go(t)?]),
            Ty::Array(t, n) => TypeExpr::Array(Box::new(go(t)?), ArrayLen::Is(*n)),
            Ty::Option(t) => TypeExpr::Option(Box::new(go(t)?)),
            Ty::Result(t, e) => TypeExpr::Result(Box::new(go(t)?), Box::new(go(e)?)),
            Ty::Named(n, args) => named(n, args.iter().map(go).collect::<Option<Vec<_>>>()?),
        })
    }
}

/// Whether every part of the type is known.
pub fn is_known(t: &Ty) -> bool {
    match t {
        Ty::Unknown | Ty::Var(_) => false,
        Ty::Slice(t) | Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => is_known(t),
        Ty::Result(t, e) => is_known(t) && is_known(e),
        Ty::Named(_, args) | Ty::Iter(args) => args.iter().all(is_known),
        Ty::Fn(params, ret) => params.iter().all(is_known) && is_known(ret),
        _ => true,
    }
}

/// The block of `|x| { .. }`, which the parser stores as `if true { .. } else {}`.
pub fn closure_block(body: &Expr) -> Option<&Block> {
    match &body.kind {
        ExprKind::IfExpr { cond, then_blk, else_blk }
            if matches!(cond.kind, ExprKind::Bool(true)) && else_blk.stmts.is_empty() && else_blk.tail.is_none() =>
        {
            Some(then_blk)
        }
        _ => None,
    }
}

const INTS: &[&str] = &["i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize"];

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ty::Unknown | Ty::Var(_) => write!(f, "_"),
            Ty::Never => write!(f, "never"),
            Ty::Unit => write!(f, "void"),
            Ty::Bool => write!(f, "bool"),
            Ty::Str => write!(f, "str"),
            Ty::Int(n) | Ty::Float(n) => write!(f, "{}", n),
            Ty::AnyInt => write!(f, "integer"),
            Ty::AnyFloat => write!(f, "float"),
            Ty::Slice(t) => write!(f, "[]{}", t),
            Ty::Vec(t) => write!(f, "Vec[{}]", t),
            Ty::Array(t, n) => write!(f, "[{}; {}]", t, n),
            // `[]T?` is a slice of options.
            Ty::Option(t) if matches!(**t, Ty::Slice(_) | Ty::Result(..)) => write!(f, "Option[{}]", t),
            Ty::Option(t) => write!(f, "{}?", t),
            Ty::Result(t, e) if matches!(**t, Ty::Slice(_) | Ty::Result(..)) => write!(f, "Result[{}, {}]", t, e),
            Ty::Result(t, e) => write!(f, "{}!{}", t, e),
            Ty::Param(n) => write!(f, "{}", n),
            Ty::Named(n, args) if args.is_empty() => write!(f, "{}", n),
            Ty::Named(n, args) => {
                let a: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                write!(f, "{}[{}]", n, a.join(", "))
            }
            Ty::Fn(params, _) => {
                let a: Vec<String> = params.iter().map(|t| t.to_string()).collect();
                write!(f, "closure |{}|", a.join(", "))
            }
            Ty::Iter(items) => {
                let a: Vec<String> = items.iter().map(|t| t.to_string()).collect();
                write!(f, "{}[{}]", self.class(), a.join(", "))
            }
        }
    }
}

/// What the checker found out about a program.
#[derive(Default)]
pub struct TypeInfo {
    pub diags: Vec<Diagnostic>,
    /// Per function (or `test <name>`): byte range of an expression to its type. Spans of imported
    /// functions are offsets in their own file, so they only mean something together with the name.
    pub types: HashMap<String, HashMap<(usize, usize), Ty>>,
    /// Per function, by the same names: the type of the name that a match arm binds, by the span of the arm.
    pub bindings: HashMap<String, HashMap<(usize, usize), Ty>>,
    /// Per function, by the same names: where a `Vec` is used as a slice, so Rust needs a `&` there.
    pub as_slices: HashMap<String, HashSet<(usize, usize)>>,
    /// The functions, tests and constants with a report in `diags`, by the same names.
    pub with_errors: HashSet<String>,
    /// Per function: spans of `m[k]` whose key type implements `Debug` (so missing key traps show the key).
    pub showable_keys: HashMap<String, HashSet<(usize, usize)>>,
    /// The structs with `to_json` and `from_json`.
    pub json: HashSet<String>,
}

impl TypeInfo {
    pub fn type_at(&self, function: &str, span: Span) -> Option<&Ty> {
        self.types.get(function)?.get(&(span.start, span.end))
    }
}

/// A callable signature. `Ty::Param` stands for `tps`, and for `Self` in the builtin table.
#[derive(Debug, Clone)]
struct Sig {
    tps: Vec<String>,
    /// What the type parameters must be able to do. In the table also those of the receiver.
    bounds: Vec<(String, Can)>,
    params: Vec<(String, Ty)>,
    ret: Ty,
}

// ---------------------------------------------------------------------------------------------
// The builtin table, indexed by name. A row is parsed when a program first uses it.

struct Row {
    text: &'static str,
    sig: OnceLock<Sig>,
}

impl Row {
    fn new(text: &'static str) -> Row {
        Row { text, sig: OnceLock::new() }
    }

    fn name(&self) -> &'static str {
        builtins::row_name(self.text)
    }

    fn sig(&self) -> &Sig {
        self.sig.get_or_init(|| {
            let (tokens, _) = lex(&format!("declare {};", self.text));
            let mut parser = Parser::new(tokens);
            let prog = parser.parse_program();
            debug_assert!(parser.diags.is_empty(), "builtins.rs: syntax error in the row `{}`", self.text);
            let Some(Item::Declare(DeclareItem::Fn(sig))) = prog.items.first() else {
                panic!("builtins.rs: cannot read the row `{}`", self.text);
            };
            lower_sig(sig, &Names { table: true, ..Names::default() })
        })
    }
}

struct MethodGroup {
    /// `T`, `K`, `V`, `E`, `M` in the order of the receiver's type arguments.
    params: Vec<&'static str>,
    /// What they must be able to do for any of the methods.
    bounds: Vec<(String, Can)>,
    rows: Vec<Row>,
    statics: Vec<Row>,
}

struct RuntimeType {
    tps: Vec<String>,
    fields: Vec<(String, Ty)>,
    variants: Vec<(String, Option<Ty>)>,
}

struct Index {
    functions: HashMap<&'static str, (Place, Vec<Row>)>,
    methods: HashMap<&'static str, MethodGroup>,
    soa: MethodGroup,
    open_record: MethodGroup,
    types: HashMap<String, RuntimeType>,
    names: HashSet<&'static str>,
}

fn method_group(m: &builtins::Methods) -> (&'static str, MethodGroup) {
    let (name, params) = match m.on.split_once('[') {
        Some(("", "]T")) => ("[]", vec!["T"]),
        Some(("", _)) => (m.on, vec![]),
        Some((n, rest)) => (n, rest.trim_end_matches(']').split(',').map(|s| s.trim()).collect()),
        None => (m.on, vec![]),
    };
    let mut bounds = Vec::new();
    for (p, list) in params.iter().filter_map(|p| p.split_once(": ")) {
        let cans = list.split(" + ").flat_map(|b| Can::of_row_bound(b).expect("a bound in builtins.rs"));
        bounds.extend(cans.map(|c| (p.to_string(), *c)));
    }
    let params = params.into_iter().map(|p| p.split(':').next().unwrap_or(p)).collect();
    let rows = |r: &[&'static str]| r.iter().map(|t| Row::new(t)).collect();
    (name, MethodGroup { params, bounds, rows: rows(m.rows), statics: rows(m.statics) })
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut functions: HashMap<&'static str, (Place, Vec<Row>)> = HashMap::new();
        for g in builtins::FUNCTIONS {
            for text in g.rows {
                let row = Row::new(text);
                functions.entry(row.name()).or_insert_with(|| (g.place, Vec::new())).1.push(row);
            }
        }
        let mut types = HashMap::new();
        let (tokens, _) = lex(&builtins::TYPES.join("\n"));
        for item in Parser::new(tokens).parse_program().items {
            let names = Names::default();
            let (name, tps, fields, variants) = match item {
                Item::Struct(s) => {
                    let tps = tp_names(&s.type_params);
                    let fields = s.fields.iter().map(|f| (f.name.clone(), lower(&f.ty, &tps, &names))).collect();
                    (s.name, tps, fields, vec![])
                }
                Item::Enum(e) => {
                    let tps = tp_names(&e.type_params);
                    let vs = e.variants.iter().map(|v| (v.name.clone(), v.payload.as_ref().map(|p| lower(p, &tps, &names))));
                    let vs = vs.collect();
                    (e.name, tps, vec![], vs)
                }
                _ => continue,
            };
            types.insert(name, RuntimeType { tps, fields, variants });
        }
        Index {
            functions,
            methods: builtins::METHODS.iter().map(method_group).collect(),
            soa: method_group(&builtins::SOA_METHODS).1,
            open_record: method_group(&builtins::OPEN_RECORD_METHODS).1,
            types,
            names: builtins::CHECKED_ELSEWHERE.iter().chain(builtins::AUTODIFF).copied().collect(),
        }
    })
}

fn runtime_type_args(name: &str) -> Option<usize> {
    builtins::TYPES.iter().find_map(|t| {
        let t = t.trim_start_matches("struct ").trim_start_matches("enum ").strip_prefix(name)?;
        match t.as_bytes().first()? {
            b' ' => Some(0),
            b'[' => Some(t[..t.find(']')?].split(',').count()),
            _ => None,
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Types written in the source

/// The type names a program declares: number of type parameters of each struct and enum.
#[derive(Default)]
struct Names {
    types: HashMap<String, usize>,
    /// Imported names without a definition here, and everything if `open`.
    outside: HashSet<String>,
    open: bool,
    /// The names of `builtins.rs`: `Self` is the receiver, `T`, `K`, `V`, `E` and `M` are its type arguments. See
    /// the comment on `METHODS` for the others.
    table: bool,
}

fn tp_names(tps: &[TypeParam]) -> Vec<String> {
    tps.iter().map(|t| t.name.clone()).collect()
}

fn bounds(tps: &[TypeParam], of: fn(&str) -> Option<&'static [Can]>) -> Vec<(String, Can)> {
    let all = tps.iter().flat_map(|t| t.bounds.iter().filter_map(move |b| Some((t, of(b)?))));
    all.flat_map(|(t, cans)| cans.iter().map(|c| (t.name.clone(), *c))).collect()
}

fn lower_sig(sig: &FnSig, names: &Names) -> Sig {
    let mut tps = tp_names(&sig.type_params);
    let n = tps.len();
    if names.table {
        tps.extend(["Self", "T", "K", "V", "E", "M", "Unsigned", "Bytes"].map(String::from));
    }
    let params = sig.params.iter().map(|p| (p.name.clone(), lower(&p.ty, &tps, names))).collect();
    let ret = lower(&sig.ret, &tps, names);
    tps.truncate(n);
    let bounds = bounds(&sig.type_params, if names.table { Can::of_row_bound } else { Can::of_bound });
    Sig { tps, bounds, params, ret }
}

fn lower(te: &TypeExpr, tps: &[String], names: &Names) -> Ty {
    let go = |t: &TypeExpr| lower(t, tps, names);
    let (name, args) = match te {
        TypeExpr::Void => return Ty::Unit,
        TypeExpr::Slice(t) => return Ty::Slice(Box::new(go(t))),
        TypeExpr::Array(t, n) => return n.number().map_or(Ty::Unknown, |n| Ty::Array(Box::new(go(t)), n)),
        TypeExpr::Option(t) => return Ty::Option(Box::new(go(t))),
        TypeExpr::Result(t, e) => return Ty::Result(Box::new(go(t)), Box::new(go(e))),
        TypeExpr::Named(n, a) => (n.as_str(), a),
    };
    if args.is_empty() && tps.iter().any(|t| t == name) {
        return Ty::Param(name.to_string());
    }
    // What codegen writes for a missing type argument.
    let arg = |i: usize, missing: Ty| args.get(i).map(go).unwrap_or(missing);
    if let Some(int) = INTS.iter().find(|i| **i == name) {
        return Ty::Int(int);
    }
    match name {
        "str" | "String" => Ty::Str,
        "bool" => Ty::Bool,
        "f32" => Ty::Float("f32"),
        "f64" => Ty::Float("f64"),
        "Index" => Ty::Int("usize"),
        "Vec" => Ty::Vec(Box::new(arg(0, Ty::Int("i64")))),
        "Option" => Ty::Option(Box::new(arg(0, Ty::Unknown))),
        "Result" => Ty::Result(Box::new(arg(0, Ty::Unknown)), Box::new(arg(1, Ty::Unknown))),
        "Arena" | "DenseArena" | "Id" | "Signal" => Ty::Named(name.to_string(), vec![arg(0, Ty::Int("i64"))]),
        "Task" => Ty::Named(name.to_string(), vec![arg(0, Ty::Unit)]),
        "DetMap" => Ty::Named(name.to_string(), vec![arg(0, Ty::Str), arg(1, Ty::Str)]),
        "FastDetMap" => Ty::Named(name.to_string(), vec![arg(0, Ty::Str), arg(1, Ty::Int("i64"))]),
        "SoaVec" => Ty::Named(name.to_string(), vec![arg(0, Ty::Unknown)]),
        "Iter" | "Pairs" if names.table => Ty::Iter(args.iter().map(go).collect()),
        "Fn" if names.table => {
            let mut types: Vec<Ty> = args.iter().map(go).collect();
            let ret = types.pop().expect("the last type of `Fn[..]` is the result");
            Ty::Fn(types, Box::new(ret))
        }
        _ => {
            if let Some(n) = names.types.get(name) {
                let known = args.len() == *n;
                return Ty::Named(name.to_string(), (0..*n).map(|i| if known { go(&args[i]) } else { Ty::Unknown }).collect());
            }
            if let Some(s) = name.strip_prefix("Soa_") {
                return Ty::Named("SoaVec".to_string(), vec![Ty::Named(s.to_string(), vec![])]);
            }
            let name = builtins::TYPE_ALIASES.iter().find(|(a, _)| *a == name).map_or(name, |(_, n)| n);
            match runtime_type_args(name) {
                Some(n) if n > 0 && args.len() == n => Ty::Named(name.to_string(), args.iter().map(go).collect()),
                Some(n) => Ty::Named(name.to_string(), vec![Ty::Unknown; n]),
                None => Ty::Unknown,
            }
        }
    }
}

fn is_known_type(name: &str, tps: &[String], names: &Names) -> bool {
    names.open
        || INTS.contains(&name)
        || matches!(name, "str" | "String" | "bool" | "f32" | "f64" | "void" | "Index" | "Vec" | "Option" | "Result" | "SoaVec")
        || tps.iter().any(|t| t == name)
        || names.types.contains_key(name)
        || names.outside.contains(name)
        || builtins::TYPE_ALIASES.iter().any(|(a, _)| *a == name)
        || builtins::OPAQUE_TYPES.contains(&name)
        || ["Soa_", "Grad_", "Smp", "ViewPair"].iter().any(|p| name.starts_with(p))
        || runtime_type_args(name).is_some()
}

fn subst(t: &Ty, map: &[(&str, Ty)]) -> Ty {
    let go = |t: &Ty| Box::new(subst(t, map));
    match t {
        Ty::Param(n) => map.iter().find(|(k, _)| k == n).map(|(_, t)| t.clone()).unwrap_or_else(|| t.clone()),
        Ty::Slice(t) => Ty::Slice(go(t)),
        Ty::Vec(t) => Ty::Vec(go(t)),
        Ty::Array(t, n) => Ty::Array(go(t), *n),
        Ty::Option(t) => Ty::Option(go(t)),
        Ty::Result(t, e) => Ty::Result(go(t), go(e)),
        Ty::Named(n, a) => Ty::Named(n.clone(), a.iter().map(|t| subst(t, map)).collect()),
        Ty::Fn(a, r) => Ty::Fn(a.iter().map(|t| subst(t, map)).collect(), go(r)),
        Ty::Iter(items) => Ty::Iter(items.iter().map(|t| subst(t, map)).collect()),
        _ => t.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// The program

struct StructInfo {
    tps: Vec<String>,
    bounds: Vec<(String, Can)>,
    copy: bool,
    fields: Vec<(String, Ty)>,
    rest: Option<(String, Ty)>,
    soa: bool,
    /// A text can be made into one: it is not `@linear`, and its `inv` can be tested.
    from_text: bool,
}

struct EnumInfo {
    tps: Vec<String>,
    bounds: Vec<(String, Can)>,
    copy: bool,
    variants: Vec<(String, Option<Ty>)>,
    from_text: bool,
}

struct World {
    files: Arc<Sources>,
    names: Names,
    fns: HashMap<String, Sig>,
    structs: HashMap<String, StructInfo>,
    enums: HashMap<String, EnumInfo>,
    consts: HashMap<String, Ty>,
    /// Those that are a number, a `bool` or a text, as patterns.
    values: HashMap<String, PatternKind>,
    lemmas: HashSet<String>,
    diff_fns: HashSet<String>,
    /// Functions that are declared somewhere, but not as a Schrimp function in this program.
    loose_fns: HashSet<String>,
    /// A C header is imported: its functions are not in the program.
    /// The functions and types of the C headers: only the constants of a header are items here.
    of_c: HashSet<String>,
}

fn has_attr(attrs: &[Attr], name: &str) -> bool {
    attrs.iter().any(|a| a.name == name)
}

impl World {
    fn new(prog: &Program) -> World {
        let mut names = Names::default();
        let mut add = |n: &String, tps: &[TypeParam]| names.types.insert(n.clone(), tps.len());
        for item in &prog.items {
            match item {
                Item::Struct(s) => drop(add(&s.name, &s.type_params)),
                Item::Enum(e) => drop(add(&e.name, &e.type_params)),
                Item::Declare(DeclareItem::Struct { name, type_params, .. })
                | Item::Declare(DeclareItem::Enum { name, type_params, .. }) => drop(add(name, type_params)),
                _ => {}
            }
        }
        for u in &prog.uses {
            names.outside.extend(u.names.iter().cloned());
            // `use a::b;` or `use a::*;` of a module that is not merged in: any name can come from it.
            names.open |= u.wildcard || (u.names.is_empty() && prog.imported == 0);
        }

        let mut w = World {
            files: prog.files.clone(),
            names,
            fns: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            consts: HashMap::new(),
            values: HashMap::new(),
            lemmas: HashSet::new(),
            diff_fns: HashSet::new(),
            loose_fns: HashSet::new(),
            of_c: HashSet::new(),
        };
        // A `declare` outline counts until the definition is there.
        for item in &prog.items {
            if let Item::Declare(d) = item {
                match d {
                    DeclareItem::Fn(sig) => drop(w.fns.insert(sig.name.clone(), lower_sig(sig, &w.names))),
                    DeclareItem::Const { name, ty, .. } => drop(w.consts.insert(name.clone(), lower(ty, &[], &w.names))),
                    DeclareItem::Struct { .. } | DeclareItem::Enum { .. } => {}
                }
            }
        }
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    let name = &f.sig.name;
                    if has_attr(&f.sig.attrs, "lemma") {
                        w.lemmas.insert(name.clone());
                    }
                    if has_attr(&f.sig.attrs, "diff") {
                        w.diff_fns.insert(name.clone());
                    }
                    let sig = lower_sig(&f.sig, &w.names);
                    w.fns.insert(name.clone(), sig);
                }
                Item::Struct(s) => {
                    let tps = tp_names(&s.type_params);
                    let fields = s.fields.iter().map(|f| (f.name.clone(), lower(&f.ty, &tps, &w.names))).collect();
                    let rest = s.open_rest.as_ref().map(|r| {
                        let v = r.val_ty.as_ref().map(|t| lower(t, &tps, &w.names));
                        let v = v.unwrap_or_else(|| Ty::Named("JsonVal".to_string(), vec![]));
                        (r.name.clone(), Ty::Named("DetMap".to_string(), vec![Ty::Str, v]))
                    });
                    let soa = has_attr(&s.attrs, "soa") && tps.is_empty() && rest.is_none();
                    let from_text = !has_attr(&s.attrs, "linear") && json_inv(s, "").is_some();
                    let (bounds, copy) = (bounds(&s.type_params, Can::of_bound), has_attr(&s.attrs, "copy"));
                    w.structs.insert(s.name.clone(), StructInfo { tps, bounds, copy, fields, rest, soa, from_text });
                }
                Item::Enum(e) => {
                    let tps = tp_names(&e.type_params);
                    let vs = e.variants.iter().map(|v| (v.name.clone(), v.payload.as_ref().map(|p| lower(p, &tps, &w.names))));
                    let variants = vs.collect();
                    let from_text = !has_attr(&e.attrs, "linear");
                    let (bounds, copy) = (bounds(&e.type_params, Can::of_bound), has_attr(&e.attrs, "copy"));
                    w.enums.insert(e.name.clone(), EnumInfo { tps, bounds, copy, variants, from_text });
                }
                Item::Const(c) => {
                    w.consts.insert(c.name.clone(), lower(&c.ty, &[], &w.names));
                    let value = match &c.value.kind {
                        ExprKind::Int(n) => PatternKind::Int(*n),
                        ExprKind::Bool(b) => PatternKind::Bool(*b),
                        ExprKind::Str(s) => PatternKind::Str(s.clone()),
                        _ => continue,
                    };
                    w.values.insert(c.name.clone(), value);
                }
                Item::PluginInterface(p) => w.loose_fns.extend(p.sigs.iter().map(|s| s.name.clone())),
                Item::ExternC { others, .. } => w.of_c.extend(others.iter().cloned()),
                Item::Declare(_) | Item::Spec(_) | Item::Test(_) => {}
            }
        }
        w
    }

    fn from_outside(&self, name: &str) -> bool {
        self.names.open || self.names.outside.contains(name) || self.loose_fns.contains(name)
    }
}

/// Checks a program whose imports are merged in.
pub fn check_types(prog: &Program) -> TypeInfo {
    let world = World::new(prog);
    let mut info = TypeInfo::default();
    for item in &prog.items {
        let mut c = Checker::new(&world);
        let owner = c.item(item);
        if let Some(name) = owner {
            let types = c.finish();
            if c.diags.is_empty() {
                c.diags = check_lanes(item, &|e| types.get(&(e.span.start, e.span.end)).and_then(Ty::float));
            }
            if !c.diags.is_empty() {
                info.with_errors.insert(name.clone());
            }
            info.bindings.insert(name.clone(), std::mem::take(&mut c.bindings).into_iter().map(|(s, t)| ((s.start, s.end), c.deep(&t))).collect());
            info.as_slices.insert(name.clone(), std::mem::take(&mut c.as_slices));
            let showable = std::mem::take(&mut c.show_keys)
                .into_iter()
                .filter_map(|(s, t)| {
                    let t = c.deep(&t);
                    (is_known(&t) && c.lacks(&t, Can::Show).is_none()).then_some((s.start, s.end))
                })
                .collect();
            info.showable_keys.insert(name.clone(), showable);
            info.types.insert(name, types);
        }
        c.diags.sort_by_key(|d| d.span.start);
        info.diags.append(&mut c.diags);
    }
    let c = Checker::new(&world);
    let has_json = |name: &String, tps: &[String]| {
        let ty = Ty::Named(name.clone(), tps.iter().map(|p| Ty::Param(p.clone())).collect());
        c.lacks(&ty, Can::Json).is_none().then(|| name.clone())
    };
    info.json = world
        .structs
        .iter()
        .filter_map(|(n, s)| has_json(n, &s.tps))
        .chain(world.enums.iter().filter_map(|(n, e)| has_json(n, &e.tps)))
        .collect();
    info
}

// ---------------------------------------------------------------------------------------------
// One function

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Any,
    Int,
    Float,
}

struct Slot {
    kind: Kind,
    to: Option<Ty>,
    /// It met a type that is not known here, so rustc may know more about it.
    loose: bool,
}

/// What a value is used for. Only for the text of a report, and its code.
#[derive(Clone, Copy)]
enum Site<'a> {
    Let(&'a str),
    Const(&'a str),
    Assign,
    Ret,
    /// The value of a block nobody uses.
    Unused,
    Cond,
    Branch,
    Elem,
    /// One side of a comparison.
    Beside,
    Arg(&'a str, usize, &'a str),
    /// An argument of a closure in a variable.
    Closure(&'a str, usize),
    Field(&'a str),
    /// The value of a closure that this method takes.
    Gives(&'a str),
    Key,
    Default,
}

impl Site<'_> {
    fn describe(&self) -> String {
        match self {
            Site::Let(n) => format!("`{}` is declared with this type", n),
            Site::Const(n) => format!("constant `{}` is declared with this type", n),
            Site::Assign => "the assigned place has this type".to_string(),
            Site::Ret => "the function returns this type".to_string(),
            Site::Unused => "the block must not have a value: end the last expression with `;`".to_string(),
            Site::Cond => "a condition must be a `bool`".to_string(),
            Site::Branch => "all branches must have the type of the first one".to_string(),
            Site::Elem => "all elements of a list have one type".to_string(),
            Site::Beside => "the other side has this type".to_string(),
            Site::Arg(f, i, p) => format!("argument {} (`{}`) of `{}`", i + 1, p, f),
            Site::Closure(f, i) => format!("argument {} of the closure `{}`: another call or its body fixes this type", i + 1, f),
            Site::Field(n) => format!("field `{}` has this type", n),
            Site::Gives(f) => format!("the closure of `{}` must give this type", f),
            Site::Key => "the key of the map has this type".to_string(),
            Site::Default => "the default value for the map has this type".to_string(),
        }
    }
}

struct Lit {
    span: Span,
    ty: Ty,
    value: LitValue,
}

/// A use of a value that not every type has.
struct Need {
    span: Span,
    ty: Ty,
    can: Can,
    /// "with `sort`", "as a key of a `DetMap`", or the operator between two such values.
    what: String,
    operator: bool,
}

enum LitValue {
    Int(i128),
    Float(f64),
}

enum Lookup<'a> {
    Rows(Vec<&'a Row>),
    /// It does not exist; these do.
    Missing(Vec<&'a str>),
    /// Nothing is known about the methods of the type.
    NoIdea,
}

/// A call of a method whose receiver was not fully known, like the literal in `5.pow(2)`.
struct Later {
    span: Span,
    on: Ty,
    method: String,
    /// `Unsigned` and `Bytes` of the row.
    sizes: Vec<Ty>,
}

/// `let f = |x| ..;`: the body is checked at the first call, which tells the types of the parameters.
struct Waiting {
    /// The variable for what a call gives. It names the closure.
    ret: usize,
    params: Vec<String>,
    types: Vec<Ty>,
    body: Expr,
    span: Span,
    scopes: Vec<Vec<(String, Ty)>>,
}

/// A `match`, until its types are known: what it looks at, and of each arm the pattern, whether a condition stands
/// behind it, and its form.
struct Match {
    on: Ty,
    span: Span,
    arms: Vec<(Pattern, bool, ArmForm)>,
    consts: HashMap<String, Option<PatternKind>>,
}

struct Checker<'w> {
    w: &'w World,
    diags: Vec<Diagnostic>,
    vars: Vec<Slot>,
    scopes: Vec<Vec<(String, Ty)>>,
    local_consts: Vec<HashMap<String, (Ty, Option<PatternKind>)>>,
    spans: Vec<(Span, Ty)>,
    lits: Vec<Lit>,
    /// `-x` where the type of `x` was not known yet.
    negated: Vec<(Span, Ty)>,
    as_slices: HashSet<(usize, usize)>,
    bindings: Vec<(Span, Ty)>,
    /// Variables without a declared type, and closures: what they are, and the type found.
    untyped: Vec<(Span, String, Ty)>,
    /// Values whose type parameters come from their use: `vec_new()`, `None`, a call of a generic function.
    made: Vec<(Span, String, Ty)>,
    needs: Vec<Need>,
    waiting: Vec<Waiting>,
    later: Vec<Later>,
    /// `mask.select(a, b)`: the place, the type of the mask and that of the result.
    selects: Vec<(Span, String, Ty)>,
    /// `x << 3`: the place and value of the amount, and the type of `x`.
    shifts: Vec<(Span, i128, Ty)>,
    /// `m[k]`: the place and key type, to check whether missing-key traps can show the key.
    show_keys: Vec<(Span, Ty)>,
    matches: Vec<Match>,
    tps: Vec<String>,
    /// What the bounds in `tps` give.
    bounds: Vec<(String, Can)>,
    /// `T` is not only what its bounds say: kernels and `comptime fn`s, which rustc may not see.
    loose_params: bool,
    /// What `ret` and `?` give, in a closure or a `supervise` block those of its own.
    ret: Option<Ty>,
    /// A `gpu fn`: a `usize` is a `u32` there, on the GPU and in the CPU version.
    gpu: bool,
    /// How many loops of the function or closure are around this point.
    loops: usize,
    /// The code after this point is not reached.
    diverged: bool,
    reported: HashSet<(String, String)>,
}

fn is_number(t: &Ty) -> bool {
    matches!(t, Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat)
}

/// Types that no operator, index or field works on by accident.
fn is_plain(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Unit | Ty::Bool | Ty::Str | Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..) | Ty::Option(_) | Ty::Result(..)
    )
}

impl<'w> Checker<'w> {
    fn new(w: &'w World) -> Self {
        Checker {
            w,
            diags: Vec::new(),
            vars: Vec::new(),
            scopes: vec![Vec::new()],
            local_consts: vec![HashMap::new()],
            spans: Vec::new(),
            lits: Vec::new(),
            negated: Vec::new(),
            as_slices: HashSet::new(),
            bindings: Vec::new(),
            untyped: Vec::new(),
            made: Vec::new(),
            needs: Vec::new(),
            waiting: Vec::new(),
            later: Vec::new(),
            selects: Vec::new(),
            shifts: Vec::new(),
            show_keys: Vec::new(),
            matches: Vec::new(),
            tps: Vec::new(),
            bounds: Vec::new(),
            loose_params: false,
            ret: None,
            gpu: false,
            loops: 0,
            diverged: false,
            reported: HashSet::new(),
        }
    }

    // --- items ---

    /// Returns the name its types are stored under.
    fn item(&mut self, item: &Item) -> Option<String> {
        match item {
            Item::Fn(f) => {
                self.function(f);
                Some(f.sig.name.clone())
            }
            Item::Test(t) => {
                self.ret = Some(Ty::Unit);
                self.block(&t.body, Some((&Ty::Unit, Site::Unused)));
                Some(format!("test {}", t.name))
            }
            Item::Struct(s) => {
                self.type_params(&s.type_params);
                for f in &s.fields {
                    self.type_names(&f.ty, f.span);
                }
                self.missing_abilities();
                None
            }
            Item::Enum(e) => {
                self.type_params(&e.type_params);
                for v in &e.variants {
                    if let Some(p) = &v.payload {
                        self.type_names(p, v.span);
                    }
                }
                self.missing_abilities();
                None
            }
            Item::Const(c) => {
                self.type_names(&c.ty, c.span);
                let ty = self.lower(&c.ty);
                self.missing_abilities();
                self.check(&c.value, &ty, Site::Const(&c.name));
                // Only the result reaches Rust.
                self.needs.clear();
                Some(c.name.clone())
            }
            Item::Declare(_) | Item::Spec(_) | Item::PluginInterface(_) | Item::ExternC { .. } => None,
        }
    }

    fn type_params(&mut self, tps: &[TypeParam]) {
        self.tps = tp_names(tps);
        self.bounds = bounds(tps, Can::of_bound);
    }

    fn function(&mut self, f: &FnDecl) {
        self.type_params(&f.sig.type_params);
        self.gpu = f.sig.is_gpu;
        self.loose_params = f.sig.is_gpu || f.sig.is_comptime;
        for p in &f.sig.params {
            self.type_names(&p.ty, p.span);
            let ty = self.lower(&p.ty);
            self.bind(&p.name, ty);
        }
        self.type_names(&f.sig.ret, f.sig.span);
        if self.gpu {
            for a in f.sig.attrs.iter().filter(|a| a.name == "shared" || a.name == "shared_tile") {
                if let Some(n) = a.args.first() {
                    let of = a.args.get(1).map_or(Ty::Unknown, |t| self.lower(&TypeExpr::Named(t.value.clone(), vec![])));
                    let size = a.args.get(2..).and_then(|n| n.iter().map(|n| n.value.parse::<usize>().ok()).product::<Option<usize>>());
                    self.bind(&n.value, size.map_or(Ty::Unknown, |n| Ty::Array(Box::new(of), n)));
                }
            }
        }
        self.scopes.push(vec![("result".to_string(), Ty::Unknown)]);
        for c in &f.sig.contracts {
            self.contract(c);
        }
        self.scopes.pop();
        if has_attr(&f.sig.attrs, "lemma") {
            self.proof_block(&f.body);
            return;
        }
        let ret = self.lower(&f.sig.ret);
        self.ret = Some(ret.clone());
        let site = if ret == Ty::Unit { Site::Unused } else { Site::Ret };
        self.block(&f.body, Some((&ret, site)));
        if f.sig.is_comptime {
            self.untyped.clear();
            self.made.clear();
            self.needs.clear();
        }
    }

    /// Reports what is only known at the end, and returns the type of every expression.
    fn finish(&mut self) -> HashMap<(usize, usize), Ty> {
        while let Some(w) = self.waiting.pop() {
            self.waiting_closure(w);
        }
        for l in std::mem::take(&mut self.later) {
            self.method_of_open_type(l);
        }
        for (span, mask, ty) in std::mem::take(&mut self.selects) {
            let vectors: Vec<&str> = builtins::VECTORS.iter().filter(|v| v.mask == mask && v.name != mask).map(|v| v.name).collect();
            let ty = self.deep(&ty);
            if !matches!(ty, Ty::Unknown) && !matches!(&ty, Ty::Named(n, _) if vectors.contains(&n.as_str())) {
                let msg = format!("`select` of an `{}` cannot take lanes of `{}`", mask, ty);
                self.report(MISMATCH, msg, span, format!("both arguments must be one of `{}`", vectors.join("`, `")));
            }
        }
        for (span, ty) in std::mem::take(&mut self.negated) {
            if let Ty::Int(n) = self.shallow(&ty) {
                if n.starts_with('u') {
                    self.report(BAD_OPERAND, format!("cannot use `-` on `{}`", n), span, "an unsigned number has no negative value");
                }
            }
        }
        let complete = self.spans.iter().all(|(_, t)| is_known(&self.deep(t)));
        for lit in std::mem::take(&mut self.lits) {
            self.literal_fits(&lit, complete);
        }
        for (span, k, ty) in std::mem::take(&mut self.shifts) {
            if let Ty::Int(n) = self.shallow(&ty) {
                let bits = int_type_range(n).map_or(0, |(lo, hi)| (hi - lo).count_ones());
                if !(0..i128::from(bits)).contains(&k) {
                    let msg = format!("shift amount {} is not below the width of `{}`", k, n);
                    self.report(LITERAL_RANGE, msg, span, format!("`{}` has {} bits: write 0 to {}", n, bits, bits - 1));
                }
            }
        }
        for m in std::mem::take(&mut self.matches) {
            self.every_case(&m, complete);
        }
        self.types_that_nothing_tells();
        self.missing_abilities();
        let spans = std::mem::take(&mut self.spans);
        spans.into_iter().map(|(s, t)| ((s.start, s.end), self.deep(&t))).collect()
    }

    /// `let v = vec_new();` where nothing goes into `v`: Rust cannot tell its type either.
    fn types_that_nothing_tells(&mut self) {
        if !self.diags.is_empty() {
            return;
        }
        let mut told = HashSet::new();
        let names = std::mem::take(&mut self.untyped);
        let named = names.len();
        for (i, (span, what, ty)) in names.into_iter().chain(std::mem::take(&mut self.made)).enumerate() {
            let mut open = Vec::new();
            self.open_vars(&ty, &mut open);
            if open.iter().any(|v| self.vars[*v].loose) || !open.iter().fold(false, |new, v| told.insert(*v) || new) {
                continue;
            }
            let msg = format!("nothing in the function tells the type of {}", what);
            let label = match ty {
                Ty::Fn(..) => "call it, or take the parameter out".to_string(),
                _ if i >= named => format!("found `{}`: give the value a name with a type, as in `let x: Vec[u32] = ..`", self.deep(&ty)),
                _ => format!("found `{}`: write the type after the name, as in `let x: Vec[u32] = ..`", self.deep(&ty)),
            };
            self.report(NO_TYPE, msg, span, label);
        }
    }

    /// Remembers that a type must be able to do something, until every type is known.
    fn need(&mut self, span: Span, ty: &Ty, can: Can, what: impl Into<String>) {
        self.needs.push(Need { span, ty: ty.clone(), can, what: what.into(), operator: false });
    }

    fn need_operator(&mut self, span: Span, ty: &Ty, can: Can, sign: &str) {
        self.needs.push(Need { span, ty: ty.clone(), can, what: sign.to_string(), operator: true });
    }

    /// The bounds of the type parameters `map` gives a type to.
    fn need_bounds(&mut self, span: Span, bounds: &[(String, Can)], map: &[(&str, Ty)], what: &str) {
        for (tp, can) in bounds {
            if let Some((_, t)) = map.iter().find(|(n, _)| n == tp) {
                self.need(span, t, *can, what);
            }
        }
    }

    /// What every method of a runtime type asks of the type arguments.
    fn need_of_groups(&mut self, span: Span, on: &Ty, groups: &[(&'static MethodGroup, Vec<Ty>)]) {
        for (g, args) in groups {
            for (tp, can) in &g.bounds {
                let Some(t) = g.params.iter().position(|p| p == tp).and_then(|i| args.get(i)) else { continue };
                let what = if matches!(can, Can::Sort | Can::Hash) { "as a key of a" } else { "in" };
                self.need(span, t, *can, format!("{} `{}`", what, on.class()));
            }
        }
    }

    fn missing_abilities(&mut self) {
        for n in std::mem::take(&mut self.needs) {
            let ty = self.deep(&n.ty);
            let lacking = if n.can == Can::Json && n.what == "with `to_json`" {
                self.no_json(&ty, true, &mut Vec::new())
            } else {
                self.lacks(&ty, n.can)
            };
            let Some(lacking) = lacking else { continue };
            let msg = match n.operator {
                true => format!("cannot use `{}` on `{}` and `{}`", n.what, ty, ty),
                false => format!("`{}` {}: it does not work {}", ty, n.can.lack(), n.what),
            };
            let code = if n.operator { BAD_OPERAND } else { NO_ABILITY };
            if !self.reported.insert((code.to_string(), msg.clone())) {
                continue;
            }
            let label = match (&lacking, n.can.bound()) {
                (Ty::Param(t), Some(b)) => format!("give the type parameter a bound: `[{}: {}]`", t, b),
                (Ty::Param(t), None) => format!("no bound gives that to `{}`: use a type instead", t),
                _ if n.operator || n.can == Can::Json && lacking != ty => format!("`{}` {}: {}", lacking, n.can.lack(), n.can.hint()),
                _ => n.can.hint().to_string(),
            };
            self.report(code, msg, n.span, label);
        }
    }

    /// The part of the type that keeps it from doing something. `None`: it can, or that is not known.
    fn lacks(&self, t: &Ty, can: Can) -> Option<Ty> {
        if can == Can::Json {
            return self.no_json(t, false, &mut Vec::new());
        }
        let first = |ts: &[&Ty]| ts.iter().find_map(|t| self.lacks(t, can));
        let ok = match t {
            Ty::Unknown | Ty::Var(_) | Ty::Never => true,
            Ty::Int(_) | Ty::AnyInt => can != Can::Places,
            Ty::Fn(..) => matches!(can, Can::Copy | Can::Clone),
            Ty::Iter(_) => false,
            Ty::Str if can == Can::Item => true,
            Ty::Slice(_) if can == Can::Key => false,
            Ty::Float(_) | Ty::AnyFloat if can == Can::Key => true,
            Ty::Vec(_) | Ty::Array(..) | Ty::Option(_) | Ty::Result(..) if can == Can::Key => return self.lacks(t, Can::Sort).map(|_| t.clone()),
            Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..) | Ty::Option(_) | Ty::Result(..) if can == Can::Item => {
                return self.lacks(t, Can::Copy).map(|_| t.clone());
            }
            Ty::Param(n) => self.loose_params || !self.tps.contains(n) || self.bounds.iter().any(|(t, b)| t == n && b.gives(can)),
            Ty::Unit | Ty::Bool => !matches!(can, Can::Num | Can::Places),
            Ty::Float(_) | Ty::AnyFloat => !matches!(can, Can::Sort | Can::Hash | Can::Places),
            Ty::Str => !matches!(can, Can::Num | Can::Copy | Can::Places),
            Ty::Slice(_) if matches!(can, Can::Copy | Can::Clone | Can::Default) => true,
            Ty::Vec(_) if can == Can::Copy => false,
            Ty::Vec(_) | Ty::Option(_) if can == Can::Default => true,
            Ty::Result(..) if can == Can::Default => false,
            // Rust has it up to there.
            Ty::Array(_, n) if can == Can::Default && *n > 32 => false,
            Ty::Slice(x) | Ty::Vec(x) | Ty::Array(x, _) | Ty::Option(x) if !matches!(can, Can::Num | Can::Places) => return first(&[&**x]),
            Ty::Result(x, e) if !matches!(can, Can::Num | Can::Places) => return first(&[&**x, &**e]),
            Ty::Slice(_) | Ty::Vec(_) | Ty::Array(..) | Ty::Option(_) | Ty::Result(..) => false,
            Ty::Named(n, args) => {
                let own = self.w.structs.get(n).map(|s| s.copy).or(self.w.enums.get(n).map(|e| e.copy));
                let by_args = match own {
                    Some(copy) => match can {
                        Can::Order | Can::Sort | Can::Hash | Can::Num | Can::Default | Can::Places | Can::Key => Runtime::No,
                        Can::Copy | Can::Item if !copy => Runtime::No,
                        _ => Runtime::Args,
                    },
                    None if runtime_type_args(n).is_some() || n == "SoaVec" => of_runtime_type(n, can),
                    None => Runtime::Yes,
                };
                match by_args {
                    Runtime::Yes => true,
                    Runtime::No => false,
                    Runtime::Args => return first(&args.iter().collect::<Vec<_>>()),
                }
            }
        };
        (!ok).then(|| t.clone())
    }

    /// `lacks` for JSON, which looks at the fields of a struct. Those `around` the type may be parts of themselves.
    fn no_json(&self, t: &Ty, write_only: bool, around: &mut Vec<Ty>) -> Option<Ty> {
        let ok = match t {
            Ty::Unknown | Ty::Var(_) | Ty::Never | Ty::Int(_) | Ty::AnyInt | Ty::Float(_) | Ty::AnyFloat | Ty::Bool | Ty::Str => true,
            Ty::Param(n) => self.loose_params || !self.tps.contains(n),
            // `null` would be both `None` and `some(None)`.
            Ty::Option(x) if matches!(**x, Ty::Option(_)) => false,
            Ty::Vec(x) | Ty::Array(x, _) | Ty::Option(x) => return self.no_json(x, write_only, around),
            Ty::Slice(x) if write_only => return self.no_json(x, write_only, around),
            Ty::Named(n, args) => match (n.as_str(), self.w.structs.get(n), self.w.enums.get(n)) {
                (_, Some(s), _) if s.from_text => {
                    // The other limit is for `struct S[T] { more: Vec[S[Vec[T]]] }`.
                    if around.contains(t) || around.len() > 100 {
                        return None;
                    }
                    around.push(t.clone());
                    let map: Vec<(&str, Ty)> = s.tps.iter().map(|p| p.as_str()).zip(args.iter().cloned()).collect();
                    return s.fields.iter().chain(&s.rest).find_map(|(_, f)| self.no_json(&subst(f, &map), write_only, around));
                }
                (_, _, Some(e)) if e.from_text => {
                    if around.contains(t) || around.len() > 100 {
                        return None;
                    }
                    around.push(t.clone());
                    let map: Vec<(&str, Ty)> = e.tps.iter().map(|p| p.as_str()).zip(args.iter().cloned()).collect();
                    return e.variants.iter().filter_map(|(_, p)| p.as_ref()).find_map(|p| self.no_json(&subst(p, &map), write_only, around));
                }
                ("DetMap", None, None) if matches!(args[0], Ty::Str | Ty::Unknown | Ty::Var(_)) => return self.no_json(&args[1], write_only, around),
                (n, None, None) => n == "JsonVal",
                _ => false,
            },
            _ => false,
        };
        (!ok).then(|| t.clone())
    }

    /// A type parameter that is only known by its bounds.
    fn is_param(&self, t: &Ty) -> bool {
        matches!(t, Ty::Param(_)) && !self.loose_params
    }

    /// The variables in `t` that stand for a type nobody named.
    fn open_vars(&self, t: &Ty, out: &mut Vec<usize>) {
        match self.shallow(t) {
            Ty::Var(i) if self.vars[i].kind == Kind::Any => out.push(i),
            Ty::Slice(t) | Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => self.open_vars(&t, out),
            Ty::Result(t, e) => {
                self.open_vars(&t, out);
                self.open_vars(&e, out);
            }
            Ty::Named(_, a) | Ty::Iter(a) => a.iter().for_each(|t| self.open_vars(t, out)),
            Ty::Fn(a, r) => {
                a.iter().for_each(|t| self.open_vars(t, out));
                self.open_vars(&r, out);
            }
            _ => {}
        }
    }

    /// The type is used in a way that is not known here.
    fn loose(&mut self, t: &Ty) {
        let mut open = Vec::new();
        self.open_vars(t, &mut open);
        open.into_iter().for_each(|v| self.vars[v].loose = true);
    }

    /// `complete`: the type of every expression is known, so rustc cannot know more about this number.
    fn literal_fits(&mut self, lit: &Lit, complete: bool) {
        match (&lit.value, self.seen(&lit.ty)) {
            (LitValue::Int(v), Ty::AnyInt) if complete && i32::try_from(*v).is_err() => {
                let msg = format!("literal `{}` does not fit in `i32`, the type of a number that nothing else gives one", v);
                self.report(LITERAL_RANGE, msg, lit.span, "give it a type: `let x: i64 = ..` or `.. as i64`");
            }
            (LitValue::Int(v), Ty::Int(n)) => {
                let (lo, hi) = int_type_range(n).expect("INTS have a range");
                if *v < lo || *v > hi {
                    let msg = format!("literal `{}` does not fit in `{}`", v, n);
                    self.report(LITERAL_RANGE, msg, lit.span, format!("`{}` holds {} to {}", n, lo, hi));
                }
            }
            (LitValue::Float(v), Ty::Float("f32")) => {
                if v.to_string().parse::<f32>().is_ok_and(|x| x.is_infinite()) {
                    let msg = format!("literal `{:e}` does not fit in `f32`", v);
                    self.report(LITERAL_RANGE, msg, lit.span, format!("the largest `f32` is {:e}", f32::MAX));
                }
            }
            _ => {}
        }
    }

    // --- reports ---

    fn report(&mut self, code: &str, msg: String, span: Span, label: impl Into<String>) {
        self.diags.push(Diagnostic::error(code, msg, span, label));
    }

    /// Reports a name that does not exist, once per function. `at` is the exact place of the name.
    fn undefined<'n>(
        &mut self,
        code: &str,
        what: &str,
        name: &str,
        span: Span,
        at: Option<Span>,
        others: impl Iterator<Item = &'n str>,
        hint: Option<String>,
    ) {
        if !self.reported.insert((code.to_string(), format!("{}{}", what, name))) {
            return;
        }
        let w = self.w;
        // The exact name in a file that is imported from says more than one that looks like it.
        let is_item = matches!(code, UNDEFINED_VARIABLE | UNDEFINED_FUNCTION | UNDEFINED_TYPE);
        let import = w.files.how_to_import(span, name).filter(|_| is_item);
        let of_c = (is_item && w.of_c.contains(name)).then(|| "it is in the C header, and only the constants of a header can be used".to_string());
        let import = import.or(of_c);
        let near = closest(name, others.filter_map(|n| w.files.seen_from(span, n))).filter(|_| import.is_none());
        let label = match (&near, import.or(hint)) {
            (Some(n), _) => format!("did you mean `{}`?", n),
            (None, Some(h)) => h,
            (None, None) => "no such name is in scope here".to_string(),
        };
        let mut d = Diagnostic::error(code, format!("undefined {}", what.replace("{}", name)), span, label);
        if let (Some(n), Some(at)) = (near, at) {
            d = d.with_suggestion(format!("did you mean `{}`?", n), Applicability::MaybeIncorrect, at, n);
        }
        self.diags.push(d);
    }

    fn mismatch(&mut self, want: &Ty, got: &Ty, e: Option<&Expr>, span: Span, site: Site) {
        let (want, got) = (self.deep(want), self.deep(got));
        let code = if matches!(site, Site::Cond) { NOT_BOOL } else { MISMATCH };
        let mut label = site.describe();
        let is_float = matches!(want, Ty::Float(_) | Ty::AnyFloat);
        match (e.map(|e| &e.kind), &want, &got) {
            (Some(ExprKind::Int(v)), ..) if is_float => label = format!("{}; write `{}.0`", label, v),
            (_, w, g) if is_number(w) && is_number(g) && *w != Ty::AnyInt && *w != Ty::AnyFloat => {
                label = format!("{}; convert with `as {}`", label, w)
            }
            (_, Ty::Option(w), g) if **w == *g || **w == Ty::Unknown => label = format!("{}; wrap it in `some(..)`", label),
            (_, w, Ty::Option(g)) if *w == **g || **g == Ty::Unknown => label = format!("{}; `unwrap_or(x)` takes the value out, or gives `x` if there is none", label),
            (_, Ty::Array(..), Ty::Vec(_)) => label = format!("{}; `[a, b]` is a `Vec` unless its variable has the type `[T; N]`", label),
            (_, Ty::Vec(_), Ty::Array(..)) => label = format!("{}; `copy(x[..])` makes a `Vec`", label),
            _ => {}
        }
        self.report(code, format!("mismatched types: expected `{}`, found `{}`", want, got), span, label);
    }

    // --- types ---

    fn fresh(&mut self, kind: Kind) -> Ty {
        self.vars.push(Slot { kind, to: None, loose: false });
        Ty::Var(self.vars.len() - 1)
    }

    /// Follows variables to a type, or to a variable that nothing is known about yet.
    fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t;
        while let Ty::Var(i) = t {
            match &self.vars[*i].to {
                Some(next) => t = next,
                None => break,
            }
        }
        t.clone()
    }

    /// The type without variables.
    fn deep(&self, t: &Ty) -> Ty {
        let go = |t: &Ty| Box::new(self.deep(t));
        match self.shallow(t) {
            Ty::Var(i) => match self.vars[i].kind {
                Kind::Any => Ty::Unknown,
                Kind::Int => Ty::AnyInt,
                Kind::Float => Ty::AnyFloat,
            },
            Ty::Slice(t) => Ty::Slice(go(&t)),
            Ty::Vec(t) => Ty::Vec(go(&t)),
            Ty::Array(t, n) => Ty::Array(go(&t), n),
            Ty::Option(t) => Ty::Option(go(&t)),
            Ty::Result(t, e) => Ty::Result(go(&t), go(&e)),
            Ty::Named(n, a) => Ty::Named(n, a.iter().map(|t| self.deep(t)).collect()),
            Ty::Fn(a, r) => Ty::Fn(a.iter().map(|t| self.deep(t)).collect(), go(&r)),
            Ty::Iter(items) => Ty::Iter(items.iter().map(|t| self.deep(t)).collect()),
            t => t,
        }
    }

    /// `shallow`, with literals of an open type as `AnyInt` / `AnyFloat` and other variables as
    /// `Unknown`: what operators and lookups can go by.
    fn seen(&self, t: &Ty) -> Ty {
        match self.shallow(t) {
            Ty::Var(i) => match self.vars[i].kind {
                Kind::Any => Ty::Unknown,
                Kind::Int => Ty::AnyInt,
                Kind::Float => Ty::AnyFloat,
            },
            t => t,
        }
    }

    fn contains_var(&self, t: &Ty, var: usize) -> bool {
        match self.shallow(t) {
            Ty::Var(i) => i == var,
            Ty::Slice(t) | Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => self.contains_var(&t, var),
            Ty::Result(t, e) => self.contains_var(&t, var) || self.contains_var(&e, var),
            Ty::Named(_, a) | Ty::Iter(a) => a.iter().any(|t| self.contains_var(t, var)),
            Ty::Fn(a, r) => a.iter().any(|t| self.contains_var(t, var)) || self.contains_var(&r, var),
            _ => false,
        }
    }

    /// Makes both types the same if that is possible. False only if rustc must reject it.
    fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let (a, b) = (self.shallow(a), self.shallow(b));
        match (&a, &b) {
            (Ty::Unknown, t) | (t, Ty::Unknown) => {
                self.loose(t);
                true
            }
            (Ty::Never, _) | (_, Ty::Never) => true,
            (Ty::Var(i), Ty::Var(j)) if i == j => true,
            (Ty::Var(i), other) | (other, Ty::Var(i)) => {
                let ok = match (self.vars[*i].kind, other) {
                    (Kind::Any, _) => true,
                    // Keep the variable that knows more.
                    (k, Ty::Var(j)) if self.vars[*j].kind == Kind::Any => {
                        let _ = k;
                        self.vars[*j].to = Some(Ty::Var(*i));
                        self.vars[*i].loose |= self.vars[*j].loose;
                        return true;
                    }
                    (k, Ty::Var(j)) => self.vars[*j].kind == k,
                    (Kind::Int, t) => matches!(t, Ty::Int(_)),
                    (Kind::Float, t) => matches!(t, Ty::Float(_)),
                };
                if ok && !self.contains_var(other, *i) {
                    if self.vars[*i].loose {
                        self.loose(other);
                    }
                    self.vars[*i].to = Some(other.clone());
                }
                ok
            }
            (Ty::Slice(x), Ty::Slice(y)) | (Ty::Vec(x), Ty::Vec(y)) => self.unify(x, y),
            (Ty::Array(x, n), Ty::Array(y, m)) => n == m && self.unify(x, y),
            (Ty::Option(x), Ty::Option(y)) => self.unify(x, y),
            (Ty::Result(x, e), Ty::Result(y, f)) => self.unify(x, y) & self.unify(e, f),
            (Ty::Named(n, x), Ty::Named(m, y)) => {
                n == m && (x.len() != y.len() || x.iter().zip(y).fold(true, |ok, (x, y)| self.unify(x, y) & ok))
            }
            (Ty::Iter(x), Ty::Iter(y)) => x.len() == y.len() && x.iter().zip(y).fold(true, |ok, (x, y)| self.unify(x, y) & ok),
            // Every closure has a type of its own.
            (Ty::Fn(..), Ty::Fn(..)) => true,
            _ => a == b,
        }
    }

    /// Whether a value of type `got` can go where `want` is needed. A `Vec` and an array borrow as a slice,
    /// but not inside another type: `Vec[T]?` is not `Option[[]T]`.
    fn fits(&mut self, want: &Ty, got: &Ty) -> bool {
        if let (Ty::Slice(x), Ty::Vec(y) | Ty::Array(y, _)) = (self.shallow(want), self.shallow(got)) {
            return self.unify(&x, &y);
        }
        self.unify(want, got)
    }

    fn lower(&self, te: &TypeExpr) -> Ty {
        self.here(lower(te, &self.tps, &self.w.names))
    }

    /// The type as this function has it.
    fn here(&self, t: Ty) -> Ty {
        let go = |t: Box<Ty>| Box::new(self.here(*t));
        match t {
            _ if !self.gpu => t,
            Ty::Int("usize") => Ty::Int("u32"),
            Ty::Slice(t) => Ty::Slice(go(t)),
            Ty::Vec(t) => Ty::Vec(go(t)),
            Ty::Array(t, n) => Ty::Array(go(t), n),
            Ty::Option(t) => Ty::Option(go(t)),
            t => t,
        }
    }

    fn type_names(&mut self, te: &TypeExpr, span: Span) {
        match te {
            TypeExpr::Void => {}
            TypeExpr::Slice(t) | TypeExpr::Array(t, _) | TypeExpr::Option(t) => self.type_names(t, span),
            TypeExpr::Result(t, e) => {
                self.type_names(t, span);
                self.type_names(e, span);
            }
            TypeExpr::Named(n, args) => {
                if !is_known_type(n, &self.tps, &self.w.names) {
                    self.undefined_type(n, span, None);
                }
                // The brackets hold a variable or a texel format there.
                if !matches!(n.as_str(), "Index" | "Tex2D" | "Tex3D" | "StorageTex2D" | "StorageTex3D") {
                    for a in args {
                        self.type_names(a, span);
                    }
                }
                let w = self.w;
                let own = w.structs.get(n).map(|s| (&s.tps, &s.bounds)).or(w.enums.get(n).map(|e| (&e.tps, &e.bounds)));
                let plain = self.tps.contains(n) || INTS.contains(&n.as_str()) || matches!(n.as_str(), "f32" | "f64" | "bool" | "str");
                let takes = if plain { Some(0) } else { own.map(|(tps, _)| tps.len()) };
                if let Some(takes) = takes.filter(|t| *t != args.len()) {
                    let plural = if takes == 1 { "" } else { "s" };
                    let msg = format!("type `{}` takes {} type argument{}, {} given", n, takes, plural, args.len());
                    self.report(ARGUMENT_COUNT, msg, span, format!("write `{}`", if takes == 0 { n.clone() } else { format!("{}[..]", n) }));
                } else if let (Some((tps, bounds)), Ty::Named(_, args)) = (own, self.lower(te)) {
                    let map: Vec<(&str, Ty)> = tps.iter().map(|s| s.as_str()).zip(args).collect();
                    self.need_bounds(span, bounds, &map, &format!("in `{}`", n));
                }
                if let ("DetMap" | "FastDetMap", Some(key), None) = (n.as_str(), args.first(), own) {
                    let key = self.lower(key);
                    self.need(span, &key, if n == "DetMap" { Can::Sort } else { Can::Hash }, format!("as a key of a `{}`", n));
                }
                if let ("SoaVec", Some(of)) = (n.as_str(), args.first()) {
                    let of = self.lower(of);
                    let has_columns = match &of {
                        Ty::Unknown => true,
                        Ty::Named(s, _) => w.structs.get(s).is_some_and(|s| s.soa),
                        _ => false,
                    };
                    if !has_columns {
                        let msg = format!("`{}` cannot be in a `SoaVec`, which has a list for each field", of);
                        self.report(NO_ABILITY, msg, span, "it holds a struct marked `@soa`, without type parameters");
                    }
                }
            }
        }
    }

    fn undefined_type(&mut self, name: &str, span: Span, at: Option<Span>) {
        let w = self.w;
        let builtin = index().types.keys().map(|s| s.as_str());
        let basic = INTS.iter().copied().chain(["f32", "f64", "bool", "str", "Vec"]);
        let hint = match name {
            "int" | "Int" | "integer" => "use `i32`, `i64`, `u32` or `usize`",
            "float" | "double" | "Float" => "use `f32` or `f64`",
            "string" | "&str" => "use `str`",
            _ => "no struct, enum or builtin type has this name",
        };
        let others: Vec<&str> = w.names.types.keys().map(|s| s.as_str()).chain(basic).chain(builtin).collect();
        self.undefined(UNDEFINED_TYPE, "type `{}`", name, span, at, others.into_iter(), Some(hint.to_string()));
    }

    // --- names ---

    fn bind(&mut self, name: &str, ty: Ty) {
        self.scopes.last_mut().expect("a scope is open").push((name.to_string(), ty));
    }

    fn local(&self, name: &str) -> Option<&Ty> {
        self.scopes.iter().rev().flat_map(|s| s.iter().rev()).find(|(n, _)| n == name).map(|(_, t)| t)
    }

    /// Type of a variable or constant; `None` if there is no such name.
    fn name_type(&mut self, n: &str) -> Option<Ty> {
        if let Some(t) = self.local(n) {
            return Some(t.clone());
        }
        if let Some(t) = self.w.consts.get(n) {
            return Some(self.here(t.clone()));
        }
        if n == "None" {
            return Some(Ty::Option(Box::new(self.fresh(Kind::Any))));
        }
        if self.gpu && builtins::GPU_VARS.contains(&n) {
            return Some(if matches!(n, "gid" | "lid") { Ty::Named("Vec3u".to_string(), vec![]) } else { Ty::Int("u32") });
        }
        let ix = index();
        if let Some(t) = ix.types.get(n) {
            // `Rng` is a type and its only value.
            let unit = t.tps.is_empty() && t.fields.is_empty() && !n.ends_with(|c: char| c.is_ascii_digit());
            return Some(if unit { Ty::Named(n.to_string(), vec![]) } else { Ty::Unknown });
        }
        let known = self.w.fns.contains_key(n)
            || self.w.names.types.contains_key(n)
            || self.w.from_outside(n)
            || ix.functions.contains_key(n)
            || ix.names.contains(n)
            || self.is_autodiff(n)
            || matches!(n, "Some" | "Ok" | "Err" | "drop");
        known.then_some(Ty::Unknown)
    }

    fn is_autodiff(&self, n: &str) -> bool {
        ["d_", "grad_"].iter().filter_map(|p| n.strip_prefix(p)).any(|f| self.w.diff_fns.contains(f))
    }

    /// What to write instead of `n`, if `n` is a type and has no value of that name.
    fn only_a_type(&self, n: &str) -> Option<String> {
        if self.local(n).is_some() || self.w.consts.contains_key(n) || self.w.fns.contains_key(n) {
            return None;
        }
        if let Some(e) = self.w.enums.get(n) {
            let variant = e.variants.first().map_or("Name", |(v, _)| v);
            return Some(format!("`{}` is a type: its variants are written `{}::{}`", n, n, variant));
        }
        if self.w.structs.contains_key(n) {
            return Some(format!("`{}` is a type: a value of it is `{} {{ .. }}`", n, n));
        }
        let vector = index().types.contains_key(n) && n.ends_with(|c: char| c.is_ascii_digit());
        if vector {
            return Some(format!("`{}` is a type: its functions are written `{}::splat(..)`", n, n));
        }
        (runtime_type_args(n).is_some() && !self.w.names.open).then(|| match index().methods.get(n).and_then(|g| g.statics.first()) {
            Some(f) => format!("`{}` is a type: a value of it is made with `{}::{}(..)`", n, n, f.name()),
            None => format!("`{}` is a type", n),
        })
    }

    /// `let f = Fs;`, `Fs {}`: that would be a way around the `cap` parameters.
    fn makes_capability(&mut self, n: &str, span: Span) -> bool {
        let is = builtins::CAPABILITIES.contains(&n)
            && self.local(n).is_none()
            && !(self.w.consts.contains_key(n) || self.w.fns.contains_key(n) || self.w.enums.contains_key(n) || self.w.structs.contains_key(n));
        if is {
            let hint = format!("take it as a parameter, `cap {}: {}`: `main` gets it from the system", n.to_lowercase(), n);
            self.report(NOT_GIVEN, format!("a program cannot make a `{}`", n), span, hint);
        }
        is
    }

    fn variable(&mut self, n: &str, span: Span) -> Ty {
        if self.makes_capability(n, span) {
            return Ty::Unknown;
        }
        if let Some(hint) = self.only_a_type(n) {
            self.undefined(UNDEFINED_VARIABLE, "variable `{}`", n, span, None, std::iter::empty(), Some(hint));
            return Ty::Unknown;
        }
        if let Some(t) = self.name_type(n) {
            self.use_closure(&t);
            return t;
        }
        let mut others: Vec<String> = self.scopes.iter().flatten().map(|(n, _)| n.clone()).filter(|n| !n.starts_with("__")).collect();
        others.extend(self.w.consts.keys().cloned());
        if self.gpu {
            others.extend(builtins::GPU_VARS.iter().map(|s| s.to_string()));
        }
        let hint = match n {
            "null" | "nil" | "none" => Some("the empty option is `None`".to_string()),
            "not" => Some("write `!x`".to_string()),
            "req" | "ens" => Some(format!("`{}` stands before the `{{` of the function: `fn f(xs: []f32) f32 {} xs.len > 0 {{ .. }}`", n, n)),
            _ => self.variant_hint(n),
        };
        let at = (span.end.saturating_sub(span.start) == n.len()).then_some(span);
        self.undefined(UNDEFINED_VARIABLE, "variable `{}`", n, span, at, others.iter().map(|s| s.as_str()), hint);
        Ty::Unknown
    }

    /// `Circle` is not a name on its own, `Shape::Circle` is.
    fn variant_hint(&self, n: &str) -> Option<String> {
        let mut owners: Vec<&String> =
            self.w.enums.iter().filter(|(_, e)| e.variants.iter().any(|(v, _)| v == n)).map(|(name, _)| name).collect();
        owners.sort();
        owners.first().map(|e| format!("write `{}::{}`", e, n))
    }

    // --- proof code ---

    fn contract(&mut self, c: &Contract) {
        self.proof(&c.expr);
        c.extra_exprs.iter().for_each(|e| self.proof(e));
    }

    /// Only the variables: the verifier has its own rules for the rest.
    fn proof(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) => {}
            ExprKind::Ident(n) => drop(self.variable(n, e.span)),
            ExprKind::Unary(_, x) | ExprKind::Cast(x, _) | ExprKind::Field(x, _) | ExprKind::Try(x) => self.proof(x),
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                self.proof(l);
                self.proof(r);
            }
            ExprKind::IndexOr { base, key, default } => {
                self.proof(base);
                self.proof(key);
                self.proof(default);
            }
            ExprKind::Call { callee, args } => {
                if !matches!(callee.kind, ExprKind::Ident(_)) {
                    self.proof(callee);
                }
                args.iter().for_each(|a| self.proof(&a.expr));
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.proof(receiver);
                args.iter().for_each(|a| self.proof(&a.expr));
            }
            ExprKind::SliceIndex { base, args } => {
                self.proof(base);
                for x in slice_arg_exprs(args) {
                    self.proof(x);
                }
            }
            ExprKind::StructLit { fields, rest, .. } => {
                fields.iter().for_each(|(_, v)| self.proof(v));
                if let Some(r) = rest {
                    self.proof(r);
                }
            }
            ExprKind::ArrayLit(es) => es.iter().for_each(|e| self.proof(e)),
            ExprKind::Repeat(x, _) => self.proof(x),
            ExprKind::IfExpr { cond, then_blk, else_blk } => {
                self.proof(cond);
                self.proof_block(then_blk);
                self.proof_block(else_blk);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.proof(scrutinee);
                for a in arms {
                    self.scopes.push(Vec::new());
                    a.pattern.names().into_iter().for_each(|n| self.bind(n, Ty::Unknown));
                    a.exprs().for_each(|e| self.proof(e));
                    self.scopes.pop();
                }
            }
            ExprKind::Supervise { body, on_err } => {
                self.proof_block(body);
                if let Some(b) = on_err {
                    self.proof_block(b);
                }
            }
            ExprKind::Comptime(b) | ExprKind::Block(b) => self.proof_block(b),
            ExprKind::Closure { params, body } => {
                self.scopes.push(params.iter().map(|p| (p.clone(), Ty::Unknown)).collect());
                self.proof(body);
                self.scopes.pop();
            }
        }
    }

    fn proof_block(&mut self, b: &Block) {
        self.scopes.push(Vec::new());
        self.proof_stmts(b);
        self.scopes.pop();
    }

    fn proof_stmts(&mut self, b: &Block) {
        for st in &b.stmts {
            match st {
                Stmt::Const(c) => {
                    self.proof(&c.value);
                    self.bind(&c.name, Ty::Unknown);
                }
                Stmt::Let { name, value, .. } => {
                    self.proof(value);
                    self.bind(name, Ty::Unknown);
                }
                Stmt::GhostBlock { body, .. } => self.proof_stmts(body),
                Stmt::Assign { target, value, .. } => {
                    self.proof(target);
                    self.proof(value);
                }
                Stmt::If { cond, then_blk, else_blk, .. } => {
                    self.proof(cond);
                    self.proof_block(then_blk);
                    if let Some(e) = else_blk {
                        self.proof_block(e);
                    }
                }
                Stmt::While { cond, invariants, decreases, body, .. } => {
                    self.proof(cond);
                    invariants.iter().for_each(|c| self.contract(c));
                    decreases.iter().for_each(|e| self.proof(e));
                    self.proof_block(body);
                }
                Stmt::ForRange { var, start, end, invariants, body, .. } => {
                    self.proof(start);
                    self.proof(end);
                    self.scopes.push(vec![(var.clone(), Ty::Unknown)]);
                    invariants.iter().for_each(|c| self.contract(c));
                    self.proof_block(body);
                    self.scopes.pop();
                }
                Stmt::Ret { value: Some(v), .. } => self.proof(v),
                Stmt::Expr(e) => self.proof(e),
                Stmt::Ret { value: None, .. } | Stmt::Break(_) | Stmt::Cont(_) => {}
            }
        }
        if let Some(t) = &b.tail {
            self.proof(t);
        }
    }

    // --- statements ---

    /// Type of a block. With `want`, its value is checked against that type and reported at the
    /// expression that gives it.
    fn local_const(&self, name: &str) -> Option<&(Ty, Option<PatternKind>)> {
        self.local_consts.iter().rev().find_map(|s| s.get(name))
    }

    fn snapshot_local_consts(&self) -> HashMap<String, Option<PatternKind>> {
        let mut out = HashMap::new();
        for scope in &self.local_consts {
            for (k, (_, v)) in scope {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    }

    fn block(&mut self, b: &Block, want: Option<(&Ty, Site)>) -> Ty {
        self.scopes.push(Vec::new());
        self.local_consts.push(HashMap::new());
        let mut value = None;
        for (i, st) in b.stmts.iter().enumerate() {
            let last = b.tail.is_none() && i + 1 == b.stmts.len();
            match st {
                // Rust reads an `if` at the end of a block as its value.
                Stmt::If { cond, then_blk, else_blk: Some(e), .. } if last => {
                    value = Some(self.if_value(cond, then_blk, e, want));
                }
                _ => self.stmt(st),
            }
        }
        let ty = match (&b.tail, value) {
            (Some(t), _) => match want {
                Some((w, site)) => self.check(t, w, site),
                None => self.infer(t),
            },
            (None, Some(t)) => t,
            (None, None) if self.diverged => Ty::Never,
            (None, None) => self.no_value(b, want),
        };
        self.scopes.pop();
        self.local_consts.pop();
        ty
    }

    /// The end of a block without a value is reached.
    fn no_value(&mut self, b: &Block, want: Option<(&Ty, Site)>) -> Ty {
        let Some((want, site)) = want else { return Ty::Unit };
        if self.fits(want, &Ty::Unit) {
            return Ty::Unit;
        }
        let end = Span::new(b.span.end.saturating_sub(1), b.span.end);
        let want = self.deep(want);
        if matches!(site, Site::Ret) {
            let label = match b.stmts.last() {
                Some(Stmt::While { .. } | Stmt::ForRange { .. }) => "the loop can end, so a value is needed after it",
                Some(Stmt::If { .. }) => "a path through the `if` gets here without a value",
                _ => "the function can end here without a value",
            };
            self.report(MISSING_RETURN, format!("missing return value: the function returns `{}`", want), end, label);
        } else {
            let msg = format!("mismatched types: expected `{}`, but the block has no value", want);
            self.report(MISMATCH, msg, end, site.describe());
        }
        Ty::Unknown
    }

    fn if_value(&mut self, cond: &Expr, then_blk: &Block, else_blk: &Block, want: Option<(&Ty, Site)>) -> Ty {
        self.check(cond, &Ty::Bool, Site::Cond);
        let before = self.diverged;
        let a = self.block(then_blk, want);
        let after_then = std::mem::replace(&mut self.diverged, before);
        let known = !matches!(self.shallow(&a), Ty::Unknown | Ty::Never);
        let b = match want {
            None if known => self.block(else_blk, Some((&a, Site::Branch))),
            _ => self.block(else_blk, want),
        };
        self.diverged = before || (after_then && self.diverged);
        let t = if known { a } else { b };
        self.one_closure(&t, cond.span);
        t
    }

    /// In Rust no two closures have the same type, so a name cannot stand for one of several.
    fn one_closure(&mut self, t: &Ty, span: Span) {
        if matches!(self.shallow(t), Ty::Fn(..)) {
            self.report(MISMATCH, "a closure cannot be one of several".to_string(), span, "choose inside of it: `|x| if c { .. } else { .. }`");
            self.loose(t);
        }
    }

    fn loop_body(&mut self, body: &Block) {
        let before = self.diverged;
        self.block(body, Some((&Ty::Unit, Site::Unused)));
        self.diverged = before;
    }

    fn stmt(&mut self, st: &Stmt) {
        const NO_VALUE: Option<(&Ty, Site)> = Some((&Ty::Unit, Site::Unused));
        match st {
            Stmt::Const(c) => {
                self.type_names(&c.ty, c.span);
                let ty = self.lower(&c.ty);
                self.missing_abilities();
                self.check(&c.value, &ty, Site::Const(&c.name));
                let val = match &c.value.kind {
                    ExprKind::Int(n) => Some(PatternKind::Int(*n)),
                    ExprKind::Bool(b) => Some(PatternKind::Bool(*b)),
                    ExprKind::Str(s) => Some(PatternKind::Str(s.clone())),
                    _ => None,
                };
                if let Some(scope) = self.local_consts.last_mut() {
                    scope.insert(c.name.clone(), (ty.clone(), val));
                }
                self.bind(&c.name, ty);
            }
            Stmt::Let { is_ghost: true, name, value, .. } => {
                self.proof(value);
                self.bind(name, Ty::Unknown);
            }
            Stmt::Let { name, name_span, ty, value, .. } => {
                let t = match ty {
                    Some(te) => {
                        self.type_names(te, *name_span);
                        let t = self.lower(te);
                        self.check(value, &t, Site::Let(name));
                        t
                    }
                    None => match &value.kind {
                        ExprKind::Closure { params, body } if !params.is_empty() => {
                            let t = self.named_closure(params, body, value.span);
                            self.spans.push((value.span, t.clone()));
                            t
                        }
                        _ => {
                            let t = self.infer(value);
                            match self.shallow(&t) {
                                // `for x in rows[i]` lends the row. Nothing takes it out of its list.
                                Ty::Vec(of) if name.starts_with(EACH_IN) && place_root(value).is_some() => {
                                    self.as_slices.insert((value.span.start, value.span.end));
                                    Ty::Slice(of)
                                }
                                Ty::Vec(_) | Ty::Unknown | Ty::Never | Ty::Var(_) => t,
                                Ty::Slice(_) if name.starts_with(EACH_OF) => {
                                    let msg = format!("cannot take the elements out of a `{}`: it is only borrowed", self.deep(&t));
                                    self.report(BORROWED, msg, value.span, "write `move copy(..)`, or leave `move` out to only look at them");
                                    Ty::Unknown
                                }
                                _ if name.starts_with(EACH_OF) => {
                                    let msg = format!("cannot take the elements out of a `{}`", self.deep(&t));
                                    self.report(BAD_OPERAND, msg, value.span, "only a `Vec` gives them away: leave `move` out");
                                    Ty::Unknown
                                }
                                _ => t,
                            }
                        }
                    },
                };
                let t = if t == Ty::Never { Ty::Unknown } else { t };
                if ty.is_none() {
                    self.untyped.push((*name_span, format!("`{}`", name), t.clone()));
                }
                self.spans.push((*name_span, t.clone()));
                self.bind(name, t);
            }
            Stmt::GhostBlock { body, .. } => self.proof_stmts(body),
            Stmt::Assign { target, op, value, span } => {
                let t = self.infer(target);
                self.changes(target, true);
                if *op == AssignOp::Set {
                    let is_fn = matches!(&value.kind, ExprKind::Ident(n) if self.local(n).is_none() && self.w.fns.contains_key(n));
                    if is_fn || matches!(self.shallow(&t), Ty::Fn(..)) {
                        self.one_closure(&Ty::Fn(vec![], Box::new(Ty::Unit)), value.span);
                        let v = self.infer(value);
                        self.loose(&v);
                        self.loose(&t);
                    } else {
                        self.check(value, &t, Site::Assign);
                    }
                    return;
                }
                let v = self.infer(value);
                let (sides, sign) = (((target, &t), (value, &v)), op.as_str());
                let bin = op.bin().expect("`=` is handled above");
                let result = match bin {
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => self.bits(bin, sign, sides.0, sides.1, *span),
                    BinOp::Shl | BinOp::Shr => self.shift(bin, sign, sides.0, sides.1, *span),
                    _ => self.arithmetic(bin, sign, sides.0, sides.1, *span),
                };
                // `x *= v` with a number `x` and a vector `v`.
                if result.is_some_and(|r| !self.fits(&t, &r)) {
                    self.bad_operands(sign, sides.0, sides.1, *span);
                }
            }
            Stmt::If { cond, then_blk, else_blk: Some(e), .. } => drop(self.if_value(cond, then_blk, e, NO_VALUE)),
            Stmt::If { cond, then_blk, else_blk: None, .. } => {
                self.check(cond, &Ty::Bool, Site::Cond);
                self.loop_body(then_blk);
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                self.check(cond, &Ty::Bool, Site::Cond);
                invariants.iter().for_each(|c| self.contract(c));
                decreases.iter().for_each(|e| self.proof(e));
                self.loops += 1;
                self.loop_body(body);
                self.loops -= 1;
            }
            Stmt::ForRange { var, start, end, invariants, body, .. } => {
                let t = self.range(start, end);
                let key = self.map_key(st);
                // An `inv` speaks of the rounds that are done, and a key does not tell how many.
                let sees = key.is_none();
                if !sees {
                    invariants.iter().for_each(|c| self.contract(c));
                }
                self.scopes.push(vec![(var.clone(), key.unwrap_or(t))]);
                if sees {
                    invariants.iter().for_each(|c| self.contract(c));
                }
                self.loops += 1;
                self.loop_body(body);
                self.loops -= 1;
                self.scopes.pop();
            }
            Stmt::Ret { value, span } => {
                match (value, self.ret.clone()) {
                    (Some(v), Some(want)) => {
                        let nothing = want == Ty::Unit;
                        let t = if nothing { self.infer(v) } else { self.check(v, &want, Site::Ret) };
                        if nothing && !self.fits(&want, &t) {
                            let msg = format!("mismatched types: the function returns nothing, found `{}`", self.deep(&t));
                            self.report(MISMATCH, msg, v.span, "give the function a return type or write `ret;`");
                        }
                    }
                    (Some(v), None) => drop(self.infer(v)),
                    (None, Some(want)) if !self.fits(&want, &Ty::Unit) => {
                        let msg = format!("missing return value: the function returns `{}`", self.deep(&want));
                        self.report(MISSING_RETURN, msg, *span, "write the value after `ret`");
                    }
                    (None, _) => {}
                }
                self.diverged = true;
            }
            Stmt::Break(span) | Stmt::Cont(span) => {
                if self.loops == 0 {
                    let word = if matches!(st, Stmt::Break(_)) { "break" } else { "cont" };
                    self.report(NO_LOOP, format!("no loop is around this `{}`", word), *span, "write `ret` to leave a function or a closure");
                }
                self.diverged = true;
            }
            Stmt::Expr(e) => {
                let t = self.infer(e);
                if let Ty::Result(..) = self.shallow(&t) {
                    let hint = "hand it on with `?`, look at it with `match`, or write `let _ = ..;` if it does not matter";
                    self.report(LOST_ERROR, format!("nobody looks at this `{}`: an error in it would be lost", self.deep(&t)), e.span, hint);
                }
            }
        }
    }

    /// The type of the loop variable of `for i in start..end`.
    /// The type of `k` in `for k, v in m`, if `m` is a map.
    fn map_key(&mut self, st: &Stmt) -> Option<Ty> {
        let each = for_each(st)?;
        let (keys, _) = self.map_parts(&self.type_of(each.list))?;
        let Ty::Named(name, _) = self.type_of(each.list) else { return None };
        let wrong = if name == "FastDetMap" {
            Some(("a `FastDetMap` has no order in which a loop could go", "a `DetMap` goes from its smallest key to the largest"))
        } else if each.index.is_none() {
            Some(("a `DetMap` has a key and a value for each round", "`for k, v in m { .. }`"))
        } else if each.lanes.is_some() {
            Some(("a loop with `@lanes` goes over numbers of a list", "leave `@lanes` out"))
        } else {
            None
        };
        if let Some((message, label)) = wrong {
            self.report(BAD_OPERAND, message.to_string(), each.list.span, label);
        }
        Some(keys)
    }

    fn map_parts(&self, t: &Ty) -> Option<(Ty, Ty)> {
        match self.seen(t) {
            Ty::Named(n, args) if n.ends_with("DetMap") && !self.w.structs.contains_key(&n) => match &args[..] {
                [k, v] => Some((k.clone(), v.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    fn range(&mut self, start: &Expr, end: &Expr) -> Ty {
        let (a, b) = (self.infer(start), self.infer(end));
        for (e, t) in [(start, &a), (end, &b)] {
            let t = self.seen(t);
            if matches!(t, Ty::Float(_) | Ty::AnyFloat) || is_plain(&t) || self.is_param(&t) {
                self.report(BAD_OPERAND, format!("a range needs integers, found `{}`", self.deep(&t)), e.span, "convert it with `as`");
                return Ty::Unknown;
            }
        }
        if !self.unify(&a, &b) {
            let (a, b) = (self.deep(&a), self.deep(&b));
            let msg = format!("the ends of the range have different types: `{}` and `{}`", a, b);
            self.report(BAD_OPERAND, msg, start.span.merge(end.span), "convert one end with `as`");
            return Ty::Unknown;
        }
        if self.shallow(&a) == Ty::Unknown { b } else { a }
    }

    // --- expressions ---

    /// Checks that the value of `e` can be used as `want`. Returns the type to go on with.
    fn check(&mut self, e: &Expr, want: &Ty, site: Site) -> Ty {
        let t = match &e.kind {
            ExprKind::Block(b) => self.block(b, Some((want, site))),
            ExprKind::IfExpr { cond, then_blk, else_blk } => self.if_value(cond, then_blk, else_blk, Some((want, site))),
            ExprKind::Match { scrutinee, arms } => self.match_value(scrutinee, arms, Some((want, site))),
            ExprKind::Comptime(b) => self.comptime(b, want, site),
            ExprKind::ArrayLit(es) if matches!(self.shallow(want), Ty::Slice(_) | Ty::Vec(_)) => {
                let (Ty::Slice(elem) | Ty::Vec(elem)) = self.shallow(want) else { unreachable!("the guard") };
                self.elements(es, &elem);
                if let Ty::Slice(_) = self.shallow(want) {
                    self.as_slices.insert((e.span.start, e.span.end));
                }
                Ty::Vec(elem)
            }
            _ if self.array_value(e, want, site) => want.clone(),
            // `Duo { left: [1, 2] }` learns from its place that `left` is an array.
            ExprKind::StructLit { name, fields, rest } if self.has_array(want) && matches!(self.shallow(want), Ty::Named(n, _) if n == *name) => {
                let Ty::Named(_, args) = self.shallow(want) else { unreachable!("the guard") };
                self.struct_lit(name, fields, rest.as_deref(), e.span, &args)
            }
            ExprKind::Closure { params, body } if matches!(want, Ty::Fn(..)) => {
                let Ty::Fn(wanted, ret) = want else { unreachable!("the guard") };
                if params.len() == wanted.len() {
                    self.closure(params, body, e.span, wanted, Some((ret, site)))
                } else {
                    let plural = if wanted.len() == 1 { "" } else { "s" };
                    let msg = format!("the closure needs {} parameter{}, {} given", wanted.len(), plural, params.len());
                    let list: Vec<String> = wanted.iter().map(|t| self.deep(t).to_string()).collect();
                    let label = if list.is_empty() { "write `|| ..`".to_string() } else { format!("it gets values of these types: `{}`", list.join("`, `")) };
                    self.report(ARGUMENT_COUNT, msg, e.span, label);
                    let t = self.closure(params, body, e.span, &[], None);
                    self.loose(&t);
                    t
                }
            }
            _ if matches!(want, Ty::Fn(..)) => {
                let Ty::Fn(wanted, _) = want else { unreachable!("the guard") };
                let t = self.infer(e);
                let names = ["a", "b", "c"][..wanted.len().min(3)].join(", ");
                let f = if let ExprKind::Ident(f) = &e.kind { f } else { "f" };
                let msg = match &e.kind {
                    ExprKind::Ident(f) if self.local(f).is_none() => format!("the function `{}` is no closure", f),
                    _ => format!("a closure is needed here, found `{}`", self.deep(&t)),
                };
                self.report(MISMATCH, msg, e.span, format!("write one in its place: `|{}| {}({})`", names, f, names));
                return want.clone();
            }
            _ => {
                let t = if matches!(self.shallow(want), Ty::Iter(_)) { self.infer_chain(e) } else { self.infer(e) };
                if !self.fits(want, &t) {
                    self.mismatch(want, &t, Some(e), e.span, site);
                } else if let (Ty::Slice(_), Ty::Vec(_) | Ty::Array(..)) = (self.shallow(want), self.shallow(&t)) {
                    self.as_slices.insert((e.span.start, e.span.end));
                }
                return want.clone();
            }
        };
        self.spans.push((e.span, t));
        want.clone()
    }

    fn has_array(&self, t: &Ty) -> bool {
        match self.shallow(t) {
            Ty::Array(..) => true,
            Ty::Vec(t) | Ty::Option(t) => self.has_array(&t),
            Ty::Result(t, e) => self.has_array(&t) || self.has_array(&e),
            Ty::Named(_, args) => args.iter().any(|t| self.has_array(t)),
            _ => false,
        }
    }

    /// `[a, b, c]` is a `Vec`, unless an array is needed in its place.
    fn array_value(&mut self, e: &Expr, want: &Ty, site: Site) -> bool {
        match (&e.kind, self.shallow(want)) {
            (ExprKind::ArrayLit(es), Ty::Array(of, n)) => {
                es.iter().for_each(|x| drop(self.check(x, &of, Site::Elem)));
                if es.len() != n {
                    let got = Ty::Array(of, es.len());
                    self.mismatch(want, &got, Some(e), e.span, site);
                }
                true
            }
            (ExprKind::Repeat(x, m), Ty::Array(of, n)) if m.number() == Some(n) => {
                self.check(x, &of, Site::Elem);
                true
            }
            (ExprKind::Call { callee, args }, Ty::Vec(of)) => match (&callee.kind, &args[..]) {
                (ExprKind::Ident(f), [x, n]) if f == "vec_filled" && !self.w.fns.contains_key(f) && matches!(self.shallow(&of), Ty::Array(..)) => {
                    self.check(&x.expr, &of, Site::Elem);
                    self.infer(&n.expr);
                    true
                }
                _ => false,
            },
            // `ret some([x, y])`
            (ExprKind::Call { callee, args }, Ty::Option(of) | Ty::Result(of, _)) => match (&callee.kind, &args[..]) {
                (ExprKind::Ident(f), [a]) if matches!(f.as_str(), "some" | "Some" | "ok" | "Ok") && !self.w.fns.contains_key(f) => {
                    let has_parts = matches!(&a.expr.kind, ExprKind::ArrayLit(_) | ExprKind::StructLit { .. } | ExprKind::Block(_) | ExprKind::IfExpr { .. } | ExprKind::Match { .. });
                    let fits = has_parts && self.has_array(&of);
                    if fits {
                        self.check(&a.expr, &of, Site::Elem);
                    }
                    fits
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn infer(&mut self, e: &Expr) -> Ty {
        let t = self.infer_chain(e);
        let Ty::Iter(items) = &t else { return t };
        let label = match items.len() {
            1 if matches!(&e.kind, ExprKind::MethodCall { method, .. } if method == "iter") => {
                "leave `.iter()` out: a loop goes over the list itself, as in `for x in xs { .. }`"
            }
            1 => "end the chain with `collect()`, `sum()`, `count()` or the like: `collect()` makes a list, for a variable or a loop",
            _ if matches!(&e.kind, ExprKind::MethodCall { method, .. } if method == "enumerate") => {
                "a loop has the index beside the element, as in `for i, x in xs { .. }`. In a chain, make one value of the two with `map(|a, b| ..)`"
            }
            _ => "end the chain with `fold(..)`, `count()` or the like, or make one value of the two with `map(|a, b| ..)`",
        };
        self.report(LOOSE_ITERATOR, format!("an `{}` is only a step in a chain of methods", self.deep(&t)), e.span, label);
        self.loose(&t);
        Ty::Unknown
    }

    /// `infer`, where the next step of a chain is allowed to take the value.
    fn infer_chain(&mut self, e: &Expr) -> Ty {
        let t = self.infer_kind(e);
        self.spans.push((e.span, t.clone()));
        t
    }

    /// Arguments of something whose signature is not known.
    fn infer_args(&mut self, args: &[CallArg]) {
        for a in args {
            let t = self.infer(&a.expr);
            self.loose(&t);
        }
    }

    /// The elements of a list. One report is enough for a list of the wrong type.
    fn elements(&mut self, es: &[Expr], elem: &Ty) {
        let reports = self.diags.len();
        for x in es {
            if self.diags.len() == reports {
                self.check(x, elem, Site::Elem);
            } else {
                self.infer(x);
            }
        }
    }

    /// `wanted`: the types of the parameters as far as they are known. `gives`: the type the result must have.
    fn closure(&mut self, params: &[String], body: &Expr, span: Span, wanted: &[Ty], gives: Option<(&Ty, Site)>) -> Ty {
        let types: Vec<Ty> = params.iter().map(|_| self.fresh(Kind::Any)).collect();
        for (t, w) in types.iter().zip(wanted) {
            self.unify(t, w);
        }
        let ret = gives.map_or_else(|| self.fresh(Kind::Any), |(t, _)| t.clone());
        self.closure_body(params, &types, &ret, body, span, gives.map(|(_, site)| site));
        Ty::Fn(types, Box::new(ret))
    }

    fn closure_body(&mut self, params: &[String], types: &[Ty], ret: &Ty, body: &Expr, span: Span, gives: Option<Site>) {
        if let Some((_, p)) = params.iter().enumerate().find(|(i, p)| *p != "_" && params[..*i].contains(p)) {
            self.report(DEFINED_TWICE, format!("parameter `{}` is defined twice", p), span, "rename one of them");
        }
        self.scopes.push(params.iter().cloned().zip(types.iter().cloned()).collect());
        self.in_closure(|c| {
            c.ret = Some(ret.clone());
            let want = gives.map(|site| (ret, if let Site::Arg(of, ..) = site { Site::Gives(of) } else { site }));
            let t = match (closure_block(body), want) {
                (Some(b), want) => c.block(b, want),
                (None, Some((ret, site))) => c.check(body, ret, site),
                (None, None) => c.infer(body),
            };
            if want.is_some() {
                if c.diverged {
                    c.loose(ret);
                }
            } else if t != Ty::Never {
                c.unify(ret, &t);
            } else {
                c.loose(ret);
            }
        });
        self.scopes.pop();
        for (p, t) in params.iter().zip(types) {
            self.untyped.push((span, format!("the closure's `{}`", p), Ty::Fn(vec![t.clone()], Box::new(Ty::Unit))));
        }
    }

    /// The type of a closure that gets a name. Its body waits for the first use of the name.
    fn named_closure(&mut self, params: &[String], body: &Expr, span: Span) -> Ty {
        let types: Vec<Ty> = params.iter().map(|_| self.fresh(Kind::Any)).collect();
        let ret = self.fresh(Kind::Any);
        let Ty::Var(id) = ret else { unreachable!("`fresh` gives a variable") };
        let scopes = self.scopes.clone();
        self.waiting.push(Waiting { ret: id, params: params.to_vec(), types: types.clone(), body: body.clone(), span, scopes });
        Ty::Fn(types, Box::new(ret))
    }

    /// The name of a closure with this type is used.
    fn use_closure(&mut self, t: &Ty) {
        let Ty::Fn(_, ret) = t else { return };
        let Ty::Var(id) = **ret else { return };
        if let Some(i) = self.waiting.iter().position(|w| w.ret == id) {
            let w = self.waiting.remove(i);
            self.waiting_closure(w);
        }
    }

    fn waiting_closure(&mut self, w: Waiting) {
        let scopes = std::mem::replace(&mut self.scopes, w.scopes);
        let diverged = std::mem::replace(&mut self.diverged, false);
        self.closure_body(&w.params, &w.types, &Ty::Var(w.ret), &w.body, w.span, None);
        self.diverged = diverged;
        self.scopes = scopes;
    }

    fn infer_kind(&mut self, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Int(v) => {
                let ty = self.fresh(Kind::Int);
                self.lits.push(Lit { span: e.span, ty: ty.clone(), value: LitValue::Int(*v) });
                ty
            }
            ExprKind::Float(v) => {
                let ty = self.fresh(Kind::Float);
                self.lits.push(Lit { span: e.span, ty: ty.clone(), value: LitValue::Float(*v) });
                ty
            }
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Str(_) => Ty::Str,
            ExprKind::Ident(n) => {
                let t = self.variable(n, e.span);
                if n == "None" && self.local(n).is_none() {
                    self.made.push((e.span, "`None`".to_string(), t.clone()));
                }
                t
            }
            ExprKind::Path(segs) => {
                let t = self.path(segs, e.span);
                self.made.push((e.span, format!("`{}`", segs.join("::")), t.clone()));
                t
            }
            ExprKind::Unary(op, x) => self.unary(*op, x, e.span),
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, e.span),
            ExprKind::Cast(x, te) => self.cast(x, te, e.span),
            ExprKind::Call { callee, args } => self.call(callee, args, e.span),
            ExprKind::MethodCall { receiver, method, args } => self.method(receiver, method, args, e.span),
            ExprKind::Field(base, f) => self.field(base, f, e.span),
            ExprKind::Index(base, idx) => {
                let of_map = if is_loop_item(e) { let t = self.infer(base); self.map_parts(&t) } else { None };
                match of_map {
                    Some((_, value)) => {
                        self.infer(idx);
                        value
                    }
                    None => self.element(base, idx, e.span),
                }
            }
            ExprKind::IndexOr { base, key, default } => self.map_default(base, key, default, e.span),
            ExprKind::SliceIndex { base, args } => self.slice(base, args, e.span),
            ExprKind::StructLit { name, fields, rest } => self.struct_lit(name, fields, rest.as_deref(), e.span, &[]),
            ExprKind::ArrayLit(es) => {
                let elem = self.fresh(Kind::Any);
                self.elements(es, &elem);
                let t = Ty::Vec(Box::new(elem));
                if es.is_empty() {
                    self.made.push((e.span, "`[]`".to_string(), t.clone()));
                }
                t
            }
            ExprKind::Repeat(x, n) => {
                let t = Box::new(self.infer(x));
                n.number().map_or(Ty::Unknown, |n| Ty::Array(t, n))
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => self.if_value(cond, then_blk, else_blk, None),
            ExprKind::Match { scrutinee, arms } => self.match_value(scrutinee, arms, None),
            ExprKind::Block(b) => self.block(b, None),
            ExprKind::Supervise { body, on_err } => self.supervise(body, on_err.as_ref()),
            ExprKind::Comptime(b) => {
                let t = self.fresh(Kind::Any);
                self.comptime(b, &t, Site::Branch)
            }
            ExprKind::Closure { params, body } => self.closure(params, body, e.span, &[], None),
            ExprKind::Try(x) => {
                let t = self.infer(x);
                let is_err = matches!(&x.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(f) if f == "err" || f == "Err"));
                if let (Ty::Result(t, _), true) = (self.shallow(&t), is_err) {
                    if let Ty::Var(v) = self.shallow(&t) {
                        // `err(e)?` leaves here, so its value needs no type.
                        self.vars[v].loose = true;
                    }
                }
                match self.seen(&t) {
                    from @ (Ty::Option(_) | Ty::Result(..)) => {
                        self.leaves_with(&from, e.span);
                        let (Ty::Option(t) | Ty::Result(t, _)) = from else { unreachable!("the pattern") };
                        *t
                    }
                    t if is_number(&t) || matches!(t, Ty::Unit | Ty::Bool | Ty::Str | Ty::Vec(_) | Ty::Slice(_) | Ty::Array(..)) => {
                        let msg = format!("cannot use `?` on `{}`", self.deep(&t));
                        self.report(BAD_OPERAND, msg, e.span, "`?` needs an option `T?` or a result `T!E`");
                        Ty::Unknown
                    }
                    _ => Ty::Unknown,
                }
            }
        }
    }

    /// `x?` leaves the function with the `None` or the error of `x`, so its result must have room for that.
    fn leaves_with(&mut self, from: &Ty, span: Span) {
        let Some(ret) = self.ret.clone().filter(|_| !self.gpu) else { return };
        let value = Box::new(self.fresh(Kind::Any));
        self.loose(&value);
        let want = match from {
            Ty::Result(_, e) => Ty::Result(value, e.clone()),
            _ => Ty::Option(value),
        };
        if self.unify(&ret, &want) {
            return;
        }
        let (of, result) = (self.deep(from), self.deep(&ret));
        let label = match (from, &result) {
            (Ty::Option(_), Ty::Result(..)) => "say which error it is: `x.ok_or(e)?`".to_string(),
            (Ty::Result(..), Ty::Option(_)) => "drop the error: `x.ok()?`".to_string(),
            (Ty::Result(..), Ty::Result(..)) => "make the same error of it: `x.map_err(|e| ..)?`".to_string(),
            (Ty::Result(..), _) => "give the function a result `T!E`, or use `unwrap_or(x)` or a `match`".to_string(),
            _ => "give the function a result `T?`, or use `unwrap_or(x)` or a `match`".to_string(),
        };
        self.report(BAD_OPERAND, format!("`?` on `{}` leaves a function that returns `{}`", of, result), span, label);
    }

    /// Runs `f` for the body of a closure: `ret` leaves the closure, not the function.
    fn in_closure<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let ret = self.ret.take();
        let loops = std::mem::take(&mut self.loops);
        let diverged = self.diverged;
        let r = f(self);
        self.ret = ret;
        self.loops = loops;
        self.diverged = diverged;
        r
    }

    /// Not evaluated yet. `ret` gives the value of the block.
    fn comptime(&mut self, b: &Block, want: &Ty, site: Site) -> Ty {
        let (untyped, made, needs) = (self.untyped.len(), self.made.len(), self.needs.len());
        self.in_closure(|c| {
            c.ret = Some(want.clone());
            let waiting = c.waiting.len();
            c.block(b, Some((want, site)));
            while c.waiting.len() > waiting {
                let w = c.waiting.pop().expect("the loop condition");
                c.waiting_closure(w);
            }
        });
        // Only the result reaches Rust.
        self.untyped.truncate(untyped);
        self.made.truncate(made);
        self.needs.truncate(needs);
        want.clone()
    }

    fn supervise(&mut self, body: &Block, on_err: Option<&Block>) -> Ty {
        // `ret` and `?` leave the block, not the function.
        let ret = self.fresh(Kind::Any);
        let t = self.in_closure(|c| {
            c.ret = Some(ret.clone());
            c.block(body, None)
        });
        if t != Ty::Never && !self.fits(&ret, &t) {
            let end = body.tail.as_ref().map_or(body.span, |t| t.span);
            self.mismatch(&ret, &t, body.tail.as_deref(), end, Site::Branch);
        }
        let t = if t == Ty::Never {
            self.loose(&ret);
            ret
        } else {
            t
        };
        match on_err {
            Some(b) => self.in_closure(|c| {
                let u = c.block(b, Some((&t, Site::Branch)));
                if c.shallow(&t) == Ty::Unknown && u != Ty::Never { u } else { t }
            }),
            None => Ty::Option(Box::new(t)),
        }
    }

    fn match_value(&mut self, scrutinee: &Expr, arms: &[MatchArm], want: Option<(&Ty, Site)>) -> Ty {
        let on = self.infer(scrutinee);
        let before = self.diverged;
        let mut all_diverge = !arms.is_empty();
        let mut ty = Ty::Never;
        let mut fits = true;
        for a in arms {
            self.diverged = before;
            self.scopes.push(Vec::new());
            let errors = self.diags.len();
            if let Some((name, ty)) = self.pattern(&a.pattern, &on) {
                self.bindings.push((a.span, ty.clone()));
                self.bind(&name, ty);
            }
            fits &= self.diags.len() == errors;
            if let Some(c) = &a.cond {
                self.check(c, &Ty::Bool, Site::Cond);
            }
            let known = !matches!(self.shallow(&ty), Ty::Unknown | Ty::Never);
            let t = match want {
                Some((w, site)) => self.check_arm(&a.body, w, site),
                None if known => self.check_arm(&a.body, &ty.clone(), Site::Branch),
                None => self.infer(&a.body),
            };
            if !known {
                ty = t;
            }
            self.scopes.pop();
            all_diverge &= self.diverged;
        }
        self.diverged = before || all_diverge;
        self.one_closure(&ty, scrutinee.span);
        if fits {
            let arms = arms.iter().map(|a| (a.pattern.clone(), a.cond.is_some(), a.form)).collect();
            self.matches.push(Match { on, span: scrutinee.span, arms, consts: self.snapshot_local_consts() });
        }
        ty
    }

    /// A `match` needs an arm for every value, and an arm a value that is not taken before.
    fn every_case(&mut self, m: &Match, complete: bool) {
        let w = self.w;
        let constant = |n: &str| {
            m.consts
                .get(n)
                .cloned()
                .or_else(|| w.consts.contains_key(n).then(|| w.values.get(n).cloned()))
        };
        let values = |t: &Ty| self.values(t, complete);
        let mut taken = Vec::new();
        let mut idle = Vec::new();
        for (p, has_cond, form) in &m.arms {
            let before = taken.len();
            let mut spans = Vec::new();
            for way in ways(p, &constant) {
                if !adds(&m.on, &taken, &way, &values) {
                    spans.push(way.span);
                }
                taken.push(way);
            }
            if spans.len() == taken.len() - before {
                idle.push((p.span, "arm", *form));
            } else {
                idle.extend(spans.into_iter().map(|s| (s, "alternative", *form)));
            }
            if *has_cond {
                taken.truncate(before);
            }
        }
        let left = left_out(&m.on, &taken, &values);
        let names = m
            .arms
            .iter()
            .flat_map(|(p, ..)| p.names())
            .filter(|n| !m.consts.contains_key(*n) && !w.consts.contains_key(*n));
        // `Dot => ..` where `Shape::Dot => ..` was meant.
        let variant = names.filter_map(|n| Some((n, self.variant_hint(n)?))).next();
        for (span, what, form) in idle {
            if form != ArmForm::Arm {
                let hint = "there is no other case: write `let x = ..;`, or a `match` with this one arm";
                self.report(NEVER_RUNS, "this pattern fits every value".to_string(), span, hint);
                continue;
            }
            let hint = match &variant {
                Some((n, write)) => format!("`{}` is a new name, which takes every value: {}", n, write),
                None => "what stands before it takes every value that it fits: leave it out".to_string(),
            };
            self.report(NEVER_RUNS, format!("this {} never runs", what), span, hint);
        }
        if let [all] = &left[..] && all == "_" {
            let msg = format!("this `match` on `{}` does not cover every value", self.deep(&m.on));
            self.report(MISSING_ARM, msg, m.span, "add an arm `_ => ..` for all other values");
        } else if !left.is_empty() {
            let more = if left.len() > 4 { " and more" } else { "" };
            let left: Vec<String> = left.iter().take(4).map(|p| format!("`{}`", p)).collect();
            let msg = format!("this `match` has no arm for {}{}", left.join(", "), more);
            self.report(MISSING_ARM, msg, m.span, "add the arm, or `_ => ..` for all other values");
        }
    }

    fn values(&self, t: &Ty, complete: bool) -> Values<Ty> {
        let variants = |of: &[(&str, Option<&Ty>)]| Values::Variants(String::new(), of.iter().map(|(n, t)| (n.to_string(), t.cloned())).collect());
        match self.seen(t) {
            Ty::Bool => variants(&[("true", None), ("false", None)]),
            Ty::Option(t) => variants(&[("Some", Some(&t)), ("None", None)]),
            Ty::Result(t, e) => variants(&[("Ok", Some(&t)), ("Err", Some(&e))]),
            Ty::Int(n) => {
                let (lo, hi) = int_type_range(n).expect("INTS have a range");
                // rustc has it that a `usize` may be larger somewhere: `0..` covers it, and `0..=18446744073709551615` not.
                let more = i128::from(n.ends_with("size"));
                Values::Numbers(if lo < 0 { lo - more } else { lo }, hi + more)
            }
            Ty::AnyInt if complete => Values::Numbers(i128::from(i32::MIN), i128::from(i32::MAX)),
            Ty::AnyInt => Values::AtLeast(0, 127),
            Ty::Unknown | Ty::Never => Values::AtLeast(1, 0),
            Ty::Named(n, args) => {
                let own = self.w.enums.get(&n).map(|e| (&e.tps, &e.variants));
                let Some((tps, all)) = own.or(index().types.get(n.as_str()).filter(|t| !t.variants.is_empty()).map(|t| (&t.tps, &t.variants))) else {
                    return if self.w.structs.contains_key(&n) { Values::Open } else { Values::AtLeast(1, 0) };
                };
                let map: Vec<(&str, Ty)> = tps.iter().map(|s| s.as_str()).zip(args).collect();
                Values::Variants(format!("{}::", n), all.iter().map(|(v, held)| (v.clone(), held.as_ref().map(|t| subst(t, &map)))).collect())
            }
            _ => Values::Open,
        }
    }

    /// `check`, but keeps `Never` so that a `match` that always leaves is known to leave.
    fn check_arm(&mut self, e: &Expr, want: &Ty, site: Site) -> Ty {
        let t = self.check(e, want, site);
        if self.diverged { Ty::Never } else { t }
    }

    /// Checks a pattern and returns the name it gives, with its type.
    fn pattern(&mut self, p: &Pattern, on: &Ty) -> Option<(String, Ty)> {
        let (want, what) = match &p.kind {
            PatternKind::Wildcard => return None,
            PatternKind::Name(n) if n == "None" => {
                self.variant_pattern(None, n, false, on, p.span);
                return None;
            }
            PatternKind::Name(n) => match self.local_const(n).map(|(t, _)| t).or_else(|| self.w.consts.get(n)) {
                // It is compared.
                Some(t) => (t.clone(), format!("`{}`", n)),
                None => return Some((n.clone(), on.clone())),
            },
            PatternKind::Variant { enum_name, variant, of } => {
                let payload = self.variant_pattern(enum_name.as_deref(), variant, of.is_some(), on, p.span);
                return of.as_ref().and_then(|p| self.pattern(p, &payload));
            }
            PatternKind::Any(all) => return self.alternatives(all, on),
            PatternKind::Range { from, to, .. } => {
                for end in [from, to].into_iter().flatten() {
                    self.pattern(end, on);
                }
                if let Some((Some(a), Some(b))) = p.numbers() && a > b {
                    let msg = format!("no value is in the range `{}`", pattern_text(p, FmtMode::Human));
                    self.report(NEVER_RUNS, msg, p.span, "the smaller number stands first, and `a..b` ends before `b`");
                }
                return None;
            }
            PatternKind::Int(v) => {
                self.lits.push(Lit { span: p.span, ty: on.clone(), value: LitValue::Int(*v) });
                (self.fresh(Kind::Int), "number".to_string())
            }
            PatternKind::Byte(_) => (Ty::Int("u8"), "`u8`".to_string()),
            PatternKind::Bool(_) => (Ty::Bool, "`bool`".to_string()),
            // A text is compared as one, which tells rustc nothing about its type.
            PatternKind::Str(_) if self.seen(on) == Ty::Unknown => return None,
            PatternKind::Str(_) => (Ty::Str, "`str`".to_string()),
        };
        if !self.unify(on, &want) {
            let msg = format!("mismatched types: a {} pattern on a value of type `{}`", what, self.deep(on));
            self.report(MISMATCH, msg, p.span, "the pattern can never match");
        }
        None
    }

    /// One of them fits, so each has to give the name that the arm uses.
    fn alternatives(&mut self, all: &[Pattern], on: &Ty) -> Option<(String, Ty)> {
        let found: Vec<_> = all.iter().map(|p| self.pattern(p, on)).collect();
        let (name, ty) = found.iter().flatten().next()?.clone();
        for (p, found) in all.iter().zip(&found) {
            let text = pattern_text(p, FmtMode::Human);
            match found {
                Some((n, t)) if *n == name => {
                    if !self.unify(&ty, t) {
                        let msg = format!("`{}` is a `{}` in one alternative and a `{}` in `{}`", name, self.deep(&ty), self.deep(t), text);
                        self.report(MISMATCH, msg, p.span, "write an arm of its own for it");
                    }
                }
                _ => {
                    let msg = format!("the name `{}` is missing in the alternative `{}`", name, text);
                    self.report(MISSING_NAME, msg, p.span, "every alternative gives the same name; `_` stands where none is needed");
                }
            }
        }
        Some((name, ty))
    }

    /// Checks an enum pattern and returns the type of its payload.
    fn variant_pattern(&mut self, enum_name: Option<&str>, variant: &str, binds: bool, on: &Ty, span: Span) -> Ty {
        let builtin = match (enum_name, variant) {
            (None | Some("Option"), "Some" | "None") | (None | Some("Result"), "Ok" | "Err") => true,
            _ => false,
        };
        let (name, whole, payload) = if builtin {
            let (t, e) = (self.fresh(Kind::Any), self.fresh(Kind::Any));
            match variant {
                "Some" => ("Option", Ty::Option(Box::new(t.clone())), Some(t)),
                "None" => ("Option", Ty::Option(Box::new(t)), None),
                "Ok" => ("Result", Ty::Result(Box::new(t.clone()), Box::new(e)), Some(t)),
                _ => ("Result", Ty::Result(Box::new(t), Box::new(e.clone())), Some(e)),
            }
        } else {
            let Some(name) = enum_name else {
                if !self.w.names.open && !self.w.names.outside.contains(variant) {
                    let hint = self.variant_hint(variant);
                    self.undefined(UNDEFINED_VARIANT, "enum variant `{}`", variant, span, None, [].into_iter(), hint);
                }
                return Ty::Unknown;
            };
            match self.variant(name, variant, span, None) {
                Some((whole, payload)) => (name, whole, payload),
                None => return Ty::Unknown,
            }
        };
        if !self.unify(on, &whole) {
            let msg = format!("mismatched types: a `{}` pattern on a value of type `{}`", name, self.deep(on));
            self.report(MISMATCH, msg, span, "the pattern can never match");
            return Ty::Unknown;
        }
        match (payload, binds) {
            (Some(_), false) => {
                let msg = format!("`{}` holds a value: the pattern needs a name for it", variant);
                self.report(ARGUMENT_COUNT, msg, span, format!("write `{}(x)`", variant));
                Ty::Unknown
            }
            (None, true) => {
                let msg = format!("`{}` holds no value: the pattern cannot take one", variant);
                self.report(ARGUMENT_COUNT, msg, span, format!("write `{}`", variant));
                Ty::Unknown
            }
            (p, _) => p.unwrap_or(Ty::Unknown),
        }
    }

    /// The enum type and the payload of `name::variant`. Reports a name that does not exist.
    fn variant(&mut self, name: &str, variant: &str, span: Span, at: Option<Span>) -> Option<(Ty, Option<Ty>)> {
        let runtime = index().types.get(name).filter(|t| !t.variants.is_empty());
        let (tps, variants) = match (self.w.enums.get(name), runtime) {
            (Some(e), _) => (&e.tps, &e.variants),
            (None, Some(t)) => (&t.tps, &t.variants),
            (None, None) => {
                if !is_known_type(name, &self.tps, &self.w.names) && !self.w.from_outside(name) {
                    self.undefined_type(name, span, None);
                }
                return None;
            }
        };
        let Some((_, payload)) = variants.iter().find(|(v, _)| v == variant) else {
            let what = format!("variant `{{}}` of enum `{}`", name);
            let list: Vec<&str> = variants.iter().map(|(v, _)| v.as_str()).collect();
            let hint = format!("`{}` has {}", name, list.join(", "));
            self.undefined(UNDEFINED_VARIANT, &what, variant, span, at, list.into_iter(), Some(hint));
            return None;
        };
        let args: Vec<Ty> = tps.iter().map(|_| self.fresh(Kind::Any)).collect();
        let map: Vec<(&str, Ty)> = tps.iter().map(|s| s.as_str()).zip(args.iter().cloned()).collect();
        let payload = payload.as_ref().map(|p| subst(p, &map));
        let w = self.w;
        if let Some(e) = w.enums.get(name) {
            self.need_bounds(span, &e.bounds, &map, &format!("in `{}`", name));
        }
        Some((Ty::Named(name.to_string(), args), payload))
    }

    fn unary(&mut self, op: UnOp, x: &Expr, span: Span) -> Ty {
        if let (UnOp::Neg, ExprKind::Int(v)) = (op, &x.kind) {
            let ty = self.fresh(Kind::Int);
            self.lits.push(Lit { span, ty: ty.clone(), value: LitValue::Int(-*v) });
            if *v == 0 {
                self.negated.push((span, ty.clone()));
            }
            self.spans.push((x.span, ty.clone()));
            return ty;
        }
        let t = self.infer(x);
        let seen = self.seen(&t);
        let bad = self.is_param(&seen)
            || match op {
            UnOp::Neg => {
                if matches!(seen, Ty::Int(_) | Ty::AnyInt) {
                    self.negated.push((span, t.clone()));
                }
                is_plain(&seen)
            }
            UnOp::Not => is_plain(&seen) && seen != Ty::Bool || matches!(seen, Ty::Float(_) | Ty::AnyFloat),
        };
        let sign = if op == UnOp::Neg { "-" } else { "!" };
        if bad || self.is_user_type(&seen) || self.operators(&seen).is_some_and(|o| o.unary != sign) {
            let wraps = op == UnOp::Neg && self.operators(&seen).is_some_and(|o| o.lane.starts_with('i'));
            let label = if wraps { "integer lanes wrap around in silence, so this is a method: `v.neg()`" } else { "the type has no such operator" };
            self.report(BAD_OPERAND, format!("cannot use `{}` on `{}`", sign, self.deep(&seen)), span, label);
            return Ty::Unknown;
        }
        t
    }

    /// The operators of a runtime type.
    fn operators(&self, t: &Ty) -> Option<&'static Operators> {
        match t {
            Ty::Named(n, _) if !self.is_user_type(t) && runtime_type_args(n).is_some() => {
                Some(builtins::OPERATORS.iter().find(|o| o.on == n).unwrap_or(&builtins::NO_OPERATORS))
            }
            _ => None,
        }
    }

    /// The type of `l op r` where one side is a vector with this operator, and the other fits it: a vector
    /// of the same type, or a number for all lanes.
    fn on_lanes(&mut self, op: BinOp, l: &Ty, r: &Ty) -> Option<Ty> {
        let (a, b) = (self.seen(l), self.seen(r));
        let has = |c: &Self, t: &Ty| c.operators(t).filter(|o| o.has(op.as_str()));
        let (v, o, other) = match (has(self, &a), has(self, &b)) {
            (Some(o), _) => (a, o, r),
            (None, Some(o)) => (b, o, l),
            (None, None) => return None,
        };
        let lane = match o.lane {
            "" => return self.unify(&v, other).then_some(v),
            t if t.starts_with('f') => Ty::Float(t),
            t => Ty::Int(t),
        };
        let number = is_number(&self.seen(other));
        self.unify(if number { &lane } else { &v }, other).then_some(v)
    }

    /// A type that only a `declare` tells about.
    fn is_outline(&self, t: &Ty) -> bool {
        matches!(t, Ty::Named(n, _) if self.w.names.types.contains_key(n)) && !self.is_user_type(t)
    }

    fn is_user_type(&self, t: &Ty) -> bool {
        matches!(t, Ty::Named(n, _) if self.w.structs.contains_key(n) || self.w.enums.contains_key(n))
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, span: Span) -> Ty {
        if matches!(op, BinOp::And | BinOp::Or) {
            let mut before = self.diverged;
            for x in [l, r] {
                let t = self.infer(x);
                if !self.fits(&Ty::Bool, &t) {
                    let msg = format!("`{}` needs `bool` on both sides, found `{}`", op.as_str(), self.deep(&t));
                    self.report(BAD_OPERAND, msg, x.span, "compare it with a value to get a `bool`");
                }
                // The right side may not run.
                if std::ptr::eq(x, l) {
                    before = self.diverged;
                }
            }
            self.diverged = before;
            return Ty::Bool;
        }
        let compares = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        // `[1, 2] == a` learns from `a` that it is an array, as `a == [1, 2]` does.
        let (a, b) = if compares && matches!(l.kind, ExprKind::ArrayLit(_)) {
            let b = self.infer(r);
            (self.beside(l, &b), b)
        } else {
            let a = self.infer(l);
            let b = if compares { self.beside(r, &a) } else { self.infer(r) };
            (a, b)
        };
        // An operator does not tell Rust the type of a side that is open, except next to a type only Rust knows.
        if self.shallow(&a) == Ty::Unknown || self.shallow(&b) == Ty::Unknown {
            self.loose(&a);
            self.loose(&b);
        }
        match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.compare(op, (l, &a), (r, &b), span);
                Ty::Bool
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                self.bits(op, op.as_str(), (l, &a), (r, &b), span).unwrap_or(Ty::Unknown)
            }
            BinOp::Shl | BinOp::Shr => self.shift(op, op.as_str(), (l, &a), (r, &b), span).unwrap_or(Ty::Unknown),
            _ => self.arithmetic(op, op.as_str(), (l, &a), (r, &b), span).unwrap_or(Ty::Unknown),
        }
    }

    /// The type of `e` in a comparison with a value of the type `other`.
    fn beside(&mut self, e: &Expr, other: &Ty) -> Ty {
        if !self.has_array(other) || !self.array_value(e, other, Site::Beside) {
            return self.infer(e);
        }
        self.spans.push((e.span, other.clone()));
        other.clone()
    }

    fn bad_operands(&mut self, sign: &str, l: (&Expr, &Ty), r: (&Expr, &Ty), span: Span) {
        let (a, b) = (self.deep(l.1), self.deep(r.1));
        let int_literal = |e: &Expr| matches!(e.kind, ExprKind::Int(_));
        let is_float = |t: &Ty| matches!(t, Ty::Float(_) | Ty::AnyFloat);
        let lane = [&a, &b].iter().find_map(|t| self.operators(t)).map_or("", |o| o.lane);
        let has_number = is_number(&a) || is_number(&b);
        let compares = |sign: &str| matches!(sign, "==" | "!=" | "<" | "<=" | ">" | ">=");
        let label = match (l.0, r.0) {
            _ if sign.ends_with('=') && !lane.is_empty() && is_number(&a) => "the result is a vector: give it a name of its own".to_string(),
            _ if lane.starts_with('f') && has_number && ![&a, &b].contains(&&Ty::AnyInt) && "+-*/".contains(&sign[..1]) => {
                format!("a number beside this vector must be a `{0}`, like its lanes: `x as {0}`", lane)
            }
            _ if lane.starts_with(['i', 'u']) && "+-*".contains(&sign[..1]) => {
                "integer lanes wrap around in silence, so these are methods: `a.add(b)`, `a.sub(b)`, `a.mul(b)`".to_string()
            }
            _ if compares(sign) && [&a, &b].iter().any(|t| matches!(t, Ty::Named(n, _) if simd_type(n).is_some())) => {
                "lanes are compared with methods that give a mask: `a.lt(b)`, `a.eq(b)`".to_string()
            }
            _ if sign.starts_with("<<") || sign.starts_with(">>") => {
                "a shift works on an integer by any integer, and on `I32x4`, `U32x4` and `I16x8` by a `u32`; the bits of a float are `x.to_bits()`".to_string()
            }
            // `a < b < c`, and `a < b & c < d`, where `b & c` is one side.
            (Expr { kind: ExprKind::Binary(first, _, middle), .. }, _) if a == Ty::Bool && compares(sign) && compares(first.as_str()) => match middle.kind {
                ExprKind::Binary(of @ (BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor), ..) => {
                    format!("`{0}` goes before `{1}`: write `(a {1} b) {0} (c {2} d)`", of.as_str(), first.as_str(), sign)
                }
                _ => format!("two comparisons are `a {} b && b {} c`", first.as_str(), sign),
            },
            (_, e) | (e, _) if int_literal(e) && (is_float(&a) || is_float(&b) || lane.starts_with('f')) => "write the number with a decimal point: `2.0`".to_string(),
            _ if self.is_param(&a) || self.is_param(&b) => {
                let t = if self.is_param(&a) { &a } else { &b };
                let has = "only what its bounds give: `+ - * / %` between two of them with `Num`, `<` with `Ord`, `==` with `Eq`";
                format!("a `{}` has {}", t, has)
            }
            _ if is_number(&a) && is_number(&b) => "convert one side with `as`: numbers are never converted silently".to_string(),
            _ if (sign == "+" && has_number && b == Ty::Str) || (sign.starts_with('+') && a == Ty::Str && is_number(&b)) => "make a text of the number: `n.to_string()`, or write it all as `f\"{a} and {b}\"`".to_string(),
            _ => "both sides must have a type that has this operator".to_string(),
        };
        self.report(BAD_OPERAND, format!("cannot use `{}` on `{}` and `{}`", sign, a, b), span, label);
    }

    /// `+ - * / %` and their assignment forms. `None` after a report.
    fn arithmetic(&mut self, op: BinOp, sign: &str, l: (&Expr, &Ty), r: (&Expr, &Ty), span: Span) -> Option<Ty> {
        if let Some(t) = self.on_lanes(op, l.1, r.1) {
            return Some(t);
        }
        let (a, b) = (self.seen(l.1), self.seen(r.1));
        // Only an integer goes with an integer, and `x *= ..` leaves a number what it is.
        let is_int = |t: &Ty| matches!(t, Ty::Int(_) | Ty::AnyInt);
        let is_open = |t: &Ty| matches!(self.shallow(t), Ty::Var(_));
        let told = is_open(r.1) && (is_int(&a) || is_number(&a) && sign.ends_with('=')) || is_open(l.1) && is_int(&b);
        let ok = match (&a, &b) {
            _ if told || is_number(&a) && is_number(&b) => {
                let ok = self.unify(l.1, r.1);
                if ok {
                    return Some(l.1.clone());
                }
                ok
            }
            _ if self.is_param(&a) || self.is_param(&b) => {
                if a == b && self.lacks(&a, Can::Num).is_none() {
                    return Some(l.1.clone());
                }
                matches!(a, Ty::Unknown | Ty::Never) || matches!(b, Ty::Unknown | Ty::Never)
            }
            // The right side can be a borrowed `str`, which `+` takes.
            (Ty::Str, Ty::Str | Ty::Unknown) if op == BinOp::Add => return Some(Ty::Str),
            _ if is_plain(&a) || self.is_user_type(&a) => false,
            _ if is_number(&a) => !is_plain(&b) && !self.is_user_type(&b) && self.operators(&b).is_none(),
            _ => self.operators(&a).is_none(),
        };
        if ok {
            return Some(Ty::Unknown);
        }
        self.bad_operands(sign, l, r, span);
        None
    }

    /// `x << k`: the amount can have another integer type than `x`. `None` after a report.
    fn shift(&mut self, op: BinOp, sign: &str, x: (&Expr, &Ty), k: (&Expr, &Ty), span: Span) -> Option<Ty> {
        let (a, b) = (self.seen(x.1), self.seen(k.1));
        let int = |t: &Ty| matches!(t, Ty::Int(_) | Ty::AnyInt);
        let open = |t: &Ty| matches!(t, Ty::Unknown | Ty::Never | Ty::Param(_));
        let on_lanes = self.operators(&a).filter(|o| o.has(op.as_str())).map(|o| Ty::Int(o.lane));
        let fine = if on_lanes.is_some() { self.unify(&Ty::Int("u32"), k.1) } else { (int(&a) || open(&a)) && (int(&b) || open(&b)) };
        if !fine || self.is_param(&a) || self.is_param(&b) {
            self.bad_operands(sign, x, k, span);
            return None;
        }
        let amount = match &k.0.kind {
            ExprKind::Int(v) => Some(*v),
            ExprKind::Unary(UnOp::Neg, v) => match v.kind {
                ExprKind::Int(v) => Some(-v),
                _ => None,
            },
            _ => None,
        };
        if let Some(k_value) = amount {
            self.shifts.push((k.0.span, k_value, on_lanes.clone().unwrap_or_else(|| x.1.clone())));
        }
        Some(if int(&a) || on_lanes.is_some() { x.1.clone() } else { Ty::Unknown })
    }

    /// `& | ^`. `None` after a report.
    fn bits(&mut self, op: BinOp, sign: &str, l: (&Expr, &Ty), r: (&Expr, &Ty), span: Span) -> Option<Ty> {
        if let Some(t) = self.on_lanes(op, l.1, r.1) {
            return Some(t);
        }
        let (a, b) = (self.seen(l.1), self.seen(r.1));
        let no_bits = |c: &Self, t: &Ty| {
            matches!(t, Ty::Float(_) | Ty::AnyFloat)
                || (is_plain(t) && *t != Ty::Bool)
                || c.is_user_type(t)
                || c.is_param(t)
                || c.operators(t).is_some()
        };
        let known = |t: &Ty| *t == Ty::Bool || is_number(t);
        let ok = !no_bits(self, &a) && !no_bits(self, &b) && (!known(&a) || !known(&b) || self.unify(l.1, r.1));
        if !ok {
            self.bad_operands(sign, l, r, span);
            return None;
        }
        Some(if known(&a) && known(&b) { l.1.clone() } else { Ty::Unknown })
    }

    fn compare(&mut self, op: BinOp, l: (&Expr, &Ty), r: (&Expr, &Ty), span: Span) {
        let (a, b) = (self.seen(l.1), self.seen(r.1));
        let open = |t: &Ty| matches!(t, Ty::Unknown | Ty::Never) || matches!(t, Ty::Param(_)) && self.loose_params;
        if open(&a) || open(&b) {
            return;
        }
        let same = match (&a, &b) {
            (Ty::Vec(x), Ty::Slice(y)) | (Ty::Slice(x), Ty::Vec(y)) => self.unify(x, y),
            (Ty::Array(x, _), Ty::Slice(y)) | (Ty::Slice(x), Ty::Array(y, _)) if matches!(op, BinOp::Eq | BinOp::Ne) => self.unify(x, y),
            _ => self.unify(l.1, r.1),
        };
        if !same {
            self.bad_operands(op.as_str(), l, r, span);
            return;
        }
        let can = if matches!(op, BinOp::Eq | BinOp::Ne) { Can::Eq } else { Can::Order };
        if can == Can::Order && matches!(&a, Ty::Named(n, _) if simd_type(n).is_some()) {
            self.bad_operands(op.as_str(), l, r, span);
            return;
        }
        self.need_operator(span, l.1, can, op.as_str());
    }

    fn cast(&mut self, x: &Expr, te: &TypeExpr, span: Span) -> Ty {
        self.type_names(te, span);
        let to = self.lower(te);
        // A literal takes the type it is cast to; cast to a float it stays an `i32`.
        let literal = match &x.kind {
            ExprKind::Int(v) => Some(*v),
            ExprKind::Unary(UnOp::Neg, y) => match &y.kind {
                ExprKind::Int(v) => Some(-*v),
                _ => None,
            },
            _ => None,
        };
        if let (Some(value), Ty::Int(_) | Ty::Float(_)) = (literal, &to) {
            let ty = if matches!(to, Ty::Int(_)) { to.clone() } else { Ty::Int("i32") };
            self.lits.push(Lit { span: x.span, ty: ty.clone(), value: LitValue::Int(value) });
            self.spans.push((x.span, ty));
            return to;
        }
        let from = self.infer(x);
        let seen = self.seen(&from);
        let ok = match (&seen, &to) {
            _ if self.is_param(&seen) || self.is_param(&to) => seen == to || matches!(seen, Ty::Unknown | Ty::Never) || to == Ty::Unknown,
            (Ty::Unknown | Ty::Never | Ty::Param(_), _) | (_, Ty::Unknown | Ty::Param(_)) => true,
            (Ty::Int(_) | Ty::AnyInt | Ty::Float(_) | Ty::AnyFloat, Ty::Int(_) | Ty::Float(_)) => true,
            (Ty::Bool, Ty::Int(_)) => true,
            // A plain enum casts to its number.
            (Ty::Named(n, _), Ty::Int(_)) => match self.w.enums.get(n) {
                Some(e) => e.variants.iter().all(|(_, p)| p.is_none()),
                None => runtime_type_args(n).is_none() && !self.w.structs.contains_key(n),
            },
            _ => self.unify(&to, &from),
        };
        if !ok {
            let msg = format!("cannot cast `{}` to `{}`", self.deep(&seen), to);
            let label = match (&seen, &to) {
                (_, Ty::Bool) => "compare it instead: `x != 0`",
                (Ty::Bool, Ty::Float(_)) => "cast to an integer first",
                (_, Ty::Str) => "use `.to_string()`",
                (_, Ty::Named(n, _)) if simd_type(n).is_some() => "use `splat(x)`, as in `F32x4::splat(x)`",
                (_, Ty::Named(n, _)) if builtins::TYPE_ALIASES.iter().any(|(_, t)| t == n) => "use `F16::from_f32(x)` and its like",
                (Ty::Named(n, _), _) if simd_type(n).is_some() => "use `v.to_i32()` and its like, or one lane: `v.lane(0)`",
                (Ty::Named(n, _), _) if builtins::TYPE_ALIASES.iter().any(|(_, t)| t == n) => "use `x.to_f32()`",
                (Ty::Named(n, _), _) if n.starts_with("Vec") => "convert the parts: `v.x as u32`",
                _ => "`as` works between numbers only",
            };
            self.report(BAD_OPERAND, msg, span, label);
        }
        to
    }

    // --- calls ---

    fn call(&mut self, callee: &Expr, args: &[CallArg], span: Span) -> Ty {
        let name = match &callee.kind {
            ExprKind::Ident(n) => n.as_str(),
            ExprKind::Path(segs) => return self.path_call(segs, callee.span, args, span),
            _ => {
                self.infer(callee);
                self.infer_args(args);
                return Ty::Unknown;
            }
        };
        if let Some(t) = self.local(name).cloned() {
            self.spans.push((callee.span, t.clone()));
            let seen = self.seen(&t);
            let Ty::Fn(params, ret) = seen else {
                self.infer_args(args);
                if !matches!(seen, Ty::Unknown | Ty::Never) {
                    let msg = format!("cannot call `{}`, which is a `{}`", name, self.deep(&seen));
                    self.report(BAD_OPERAND, msg, callee.span, "only a function or a closure can be called");
                }
                return Ty::Unknown;
            };
            if params.len() != args.len() {
                self.infer_args(args);
                self.argument_count(name, &[params.len()], args.len(), span);
                return *ret;
            }
            for (i, (a, p)) in args.iter().zip(&params).enumerate() {
                self.check(&a.expr, p, Site::Closure(name, i));
            }
            self.use_closure(&t);
            return *ret;
        }
        if self.w.lemmas.contains(name) || (name == "proof_assert" && !self.w.fns.contains_key(name)) {
            args.iter().for_each(|a| self.proof(&a.expr));
            return Ty::Unit;
        }
        let w = self.w;
        if let Some(sig) = w.fns.get(name) {
            return self.apply(name, sig, &[], args, span);
        }
        if let ("copy", [a]) = (name, args) {
            let t = self.infer(&a.expr);
            self.need(span, &t, Can::Clone, "with `copy`");
            return match self.seen(&t) {
                Ty::Slice(x) => {
                    self.need(span, &x, Can::Clone, "with `copy`");
                    Ty::Vec(x)
                }
                Ty::Named(n, a) if n.starts_with("StridedView") => Ty::Vec(Box::new(a[0].clone())),
                _ => t,
            };
        }
        if let (true, "tile_get" | "tile_set", [tile, at @ ..]) = (self.gpu, name, args) {
            let t = self.infer(&tile.expr);
            at.iter().take(2).for_each(|i| self.index_value(&i.expr, "u32"));
            let elem = if let Ty::Array(t, _) = self.seen(&t) { *t } else { Ty::Unknown };
            at.iter().skip(2).for_each(|v| drop(self.check(&v.expr, &elem, Site::Arg(name, 3, "v"))));
            let takes = if name == "tile_get" { 3 } else { 4 };
            if args.len() != takes {
                self.argument_count(name, &[takes], args.len(), span);
            }
            return if name == "tile_get" { elem } else { Ty::Unit };
        }
        let ix = index();
        if let Some((place, rows)) = ix.functions.get(name) {
            if *place == Place::Comptime {
                return rows[0].sig().ret.clone();
            }
            return self.apply_rows(name, &rows.iter().collect::<Vec<_>>(), &[], args, span);
        }
        if let ("Some" | "Ok" | "Err", [a]) = (name, args) {
            let t = Box::new(self.infer(&a.expr));
            let other = Box::new(self.fresh(Kind::Any));
            return match name {
                "Some" => Ty::Option(t),
                "Ok" => Ty::Result(t, other),
                _ => Ty::Result(other, t),
            };
        }
        self.infer_args(args);
        if self.name_type(name).is_some() && !w.names.types.contains_key(name) {
            return Ty::Unknown;
        }
        let of_f32 = format!("{}_f32", name);
        let hint = if self.gpu && ix.functions.contains_key(of_f32.as_str()) {
            Some(format!("write `{}`: a kernel calls the functions the CPU has", of_f32))
        } else if w.structs.contains_key(name) {
            Some(format!("`{}` is a struct: write `{} {{ field: value }}`", name, name))
        } else if ix.methods.values().any(|g| g.rows.iter().any(|r| r.name() == name)) {
            Some(format!("`{}` is a method: write `x.{}(..)`", name, name))
        } else {
            self.variant_hint(name).or_else(|| Some("no function in the program or the runtime has this name".to_string()))
        };
        let others: Vec<&str> = w.fns.keys().map(|s| s.as_str()).chain(ix.functions.keys().copied()).collect();
        self.undefined(UNDEFINED_FUNCTION, "function `{}`", name, span, Some(callee.span), others.into_iter(), hint);
        Ty::Unknown
    }

    /// Checks the arguments against a signature. `known` are the type arguments of the receiver.
    fn apply(&mut self, name: &str, sig: &Sig, known: &[(&str, Ty)], args: &[CallArg], span: Span) -> Ty {
        // In the table, `fn sort[T: Sort]()` of `[]T` is about the elements.
        let new = sig.tps.iter().filter(|t| !known.iter().any(|(k, _)| k == t));
        let mut map: Vec<(&str, Ty)> = new.map(|t| (t.as_str(), self.fresh(Kind::Any))).collect();
        map.extend(known.iter().cloned());
        self.need_bounds(span, &sig.bounds, &map, &format!("with `{}`", name));
        if args.len() != sig.params.len() {
            self.infer_args(args);
            self.argument_count(name, &[sig.params.len()], args.len(), span);
            return subst(&sig.ret, &map);
        }
        for (i, (a, (pname, pty))) in args.iter().zip(&sig.params).enumerate() {
            // Any integer will do as a length, and one that is written out is a `usize`.
            let is_length = matches!((name, i), ("vec_filled", 1) | ("vec_with_cap", 0)) && !self.w.fns.contains_key(name);
            if is_length && matches!(a.expr.kind, ExprKind::Int(_)) {
                self.index_value(&a.expr, "usize");
                continue;
            }
            let want = self.runtime_closure(name, args, i).unwrap_or_else(|| self.here(subst(pty, &map)));
            self.check(&a.expr, &want, Site::Arg(name, i, pname));
            if matches!(a.mode, ParamMode::Mut | ParamMode::Out) {
                self.changes(&a.expr, false);
            }
        }
        let ret = self.here(subst(&sig.ret, &map));
        let params = Ty::Named(name.to_string(), map.iter().filter(|(n, _)| *n != "Self").map(|(_, t)| t.clone()).collect());
        let mut open = Vec::new();
        self.open_vars(&params, &mut open);
        if !open.is_empty() {
            let what = format!("`{}({})`", name, if args.is_empty() { "" } else { ".." });
            let of_ret = { let mut v = Vec::new(); self.open_vars(&ret, &mut v); !v.is_empty() };
            self.made.push((span, what, if of_ret { ret.clone() } else { params }));
        }
        ret
    }

    /// What the runtime gives to argument `i`, if that is a closure.
    fn runtime_closure(&mut self, name: &str, args: &[CallArg], i: usize) -> Option<Ty> {
        let ExprKind::Closure { .. } = &args[i].expr.kind else { return None };
        if self.w.fns.contains_key(name) {
            return None;
        }
        let types = match (name, i) {
            ("cpu_parallel_for", 2) => vec![Ty::Int("usize")],
            ("cpu_parallel_chunks_mut", 2) => {
                let elem = match self.type_of(&args[1].expr) {
                    Ty::Vec(t) | Ty::Slice(t) | Ty::Array(t, _) => t,
                    _ => Box::new(Ty::Unknown),
                };
                vec![Ty::Int("usize"), Ty::Slice(elem)]
            }
            _ => return None,
        };
        Some(Ty::Fn(types, Box::new(Ty::Unknown)))
    }

    /// `apply` with the row that has the right number of parameters.
    fn apply_rows(&mut self, name: &str, rows: &[&Row], known: &[(&str, Ty)], args: &[CallArg], span: Span) -> Ty {
        if let Some(row) = rows.iter().find(|r| r.sig().params.len() == args.len()) {
            return self.apply(name, row.sig(), known, args, span);
        }
        self.infer_args(args);
        let mut counts: Vec<usize> = rows.iter().map(|r| r.sig().params.len()).collect();
        counts.sort();
        self.argument_count(name, &counts, args.len(), span);
        Ty::Unknown
    }

    fn argument_count(&mut self, name: &str, takes: &[usize], given: usize, span: Span) {
        let list: Vec<String> = takes.iter().map(|n| n.to_string()).collect();
        let plural = if takes == [1] { "" } else { "s" };
        let msg = format!("`{}` takes {} argument{}, {} given", name, list.join(" or "), plural, given);
        self.report(ARGUMENT_COUNT, msg, span, "wrong number of arguments");
    }

    fn path(&mut self, segs: &[String], span: Span) -> Ty {
        let [name, last] = segs else {
            self.path_root(segs, span);
            return Ty::Unknown;
        };
        let at = Span::new(span.end.saturating_sub(last.len()), span.end);
        if let ("Option", "None") = (name.as_str(), last.as_str()) {
            return Ty::Option(Box::new(self.fresh(Kind::Any)));
        }
        if self.w.enums.contains_key(name) || index().types.get(name).is_some_and(|t| !t.variants.is_empty()) {
            return match self.variant(name, last, span, Some(at)) {
                Some((t, None)) => t,
                _ => Ty::Unknown,
            };
        }
        let ty = self.lower(&TypeExpr::Named(name.clone(), vec![]));
        match (&ty, last.as_str()) {
            (Ty::Int(_) | Ty::Float(_), "MAX" | "MIN") => return ty,
            (Ty::Int(_), "BITS") => return Ty::Int("u32"),
            (Ty::Float(_), "EPSILON" | "INFINITY" | "NEG_INFINITY" | "NAN" | "MIN_POSITIVE") => return ty,
            _ => {}
        }
        self.path_root(segs, span);
        Ty::Unknown
    }

    /// `Foo::bar` where `Foo` is not a type. In lower case it looks like the name of a file.
    fn path_root(&mut self, segs: &[String], span: Span) {
        let [name, .., last] = segs else { return };
        if name == "std" && segs.len() >= 3 && crate::stdlib_std::locate_std_module(&segs[..segs.len() - 1]).is_some() {
            let module = segs[..segs.len() - 1].join("::");
            let hint = format!("write `use {}::{{{}}};` at the top of the file, and then `{}` alone", module, last, last);
            self.report(IMPORT_BY_NAME, format!("`{}::{}` is not a way to use something from another module", module, last), span, hint);
            return;
        }
        if matches!(name.as_str(), "std" | "core" | "alloc" | "crate" | "super" | "self") {
            // Files, the network and other programs would be a call away, past every `cap` parameter.
            let hint = "of Rust's own library a program has only `std::mem::swap`, `replace` and `take`";
            self.report(NOT_GIVEN, format!("`{}` is not part of Schrimp", segs.join("::")), span, hint);
            return;
        }
        if is_known_type(name, &self.tps, &self.w.names) || self.w.from_outside(name) {
            return;
        }
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            if segs.len() == 2 {
                self.undefined_type(name, span, Some(Span::new(span.start, span.start + name.len())));
            }
        } else {
            let file = segs[..segs.len() - 1].join("::");
            let hint = format!("write `use {}::{{{}}};` at the top of the file, and then `{}` alone", file, last, last);
            self.report(IMPORT_BY_NAME, format!("`{}::{}` is not a way to use something from another file", file, last), span, hint);
        }
    }

    fn path_call(&mut self, segs: &[String], path_span: Span, args: &[CallArg], span: Span) -> Ty {
        let w = self.w;
        if let [name, last] = segs {
            if let ("Option", "Some") | ("Result", "Ok" | "Err") = (name.as_str(), last.as_str()) {
                let callee = Expr { kind: ExprKind::Ident(last.clone()), span: path_span };
                return self.call(&callee, args, span);
            }
            let runtime = index().types.get(name);
            let on_every_type = index().methods["*"].statics.iter().any(|r| r.name() == last);
            if (w.enums.contains_key(name) && !on_every_type) || runtime.is_some_and(|t| t.variants.iter().any(|(v, _)| v == last)) {
                let at = Span::new(path_span.end.saturating_sub(last.len()), path_span.end);
                let Some((ty, payload)) = self.variant(name, last, path_span, Some(at)) else {
                    self.infer_args(args);
                    return Ty::Unknown;
                };
                let params = payload.into_iter().map(|p| ("value".to_string(), p)).collect();
                let sig = Sig { tps: vec![], bounds: vec![], params, ret: ty };
                let ty = self.apply(&segs.join("::"), &sig, &[], args, span);
                self.made.push((span, format!("`{}(..)`", segs.join("::")), ty.clone()));
                return ty;
            }
            // `F16::from_f32(x)`, `Vec::new()`, `Soa_Rec::new()`
            let me = match self.lower(&TypeExpr::Named(name.clone(), vec![])) {
                Ty::Vec(_) => Ty::Vec(Box::new(self.fresh(Kind::Any))),
                Ty::Option(_) => Ty::Option(Box::new(self.fresh(Kind::Any))),
                Ty::Named(n, a) if a.contains(&Ty::Unknown) || n != "SoaVec" => Ty::Named(n.clone(), a.iter().map(|_| self.fresh(Kind::Any)).collect()),
                ty => ty,
            };
            if !matches!(me, Ty::Unknown | Ty::Unit) && !self.is_outline(&me) && !(self.loose_params && matches!(me, Ty::Param(_))) {
                let groups = self.groups(&me);
                let mut statics: Vec<&Row> = groups.iter().flat_map(|(g, _)| &g.statics).collect();
                if name == "str" {
                    // In Rust that is another type than `String`.
                    statics.clear();
                }
                let rows: Vec<&Row> = statics.iter().copied().filter(|r| r.name() == last).collect();
                if !rows.is_empty() {
                    let map = self.receiver_map(&me, &groups, &mut Vec::new());
                    self.need_of_groups(span, &me, &groups);
                    return self.apply_rows(&segs.join("::"), &rows, &map, args, span);
                }
                self.infer_args(args);
                let others: Vec<&str> = statics.iter().map(|r| r.name()).collect();
                let is_method = matches!(self.find_method(&me, &groups, last), Lookup::Rows(_));
                let hint = if is_method {
                    format!("`{}` is a method: write `x.{}({})`", last, last, if args.len() > 1 { ".." } else { "" })
                } else if name == "str" {
                    format!("the functions of `str` are written with `String`: `String::{}(..)`", last)
                } else if w.structs.contains_key(name) {
                    format!("a struct has no functions of its own: write `{} {{ field: value }}`", name)
                } else if let Some(hint) = instead(&me, last) {
                    hint.to_string()
                } else {
                    format!("`{}` has {}", name, others.join(", "))
                };
                let at = Span::new(path_span.end.saturating_sub(last.len()), path_span.end);
                let what = format!("function `{}::{{}}`", name);
                let others = if is_method { vec![] } else { others };
                self.undefined(UNDEFINED_FUNCTION, &what, last, span, Some(at), others.into_iter(), Some(hint));
                return Ty::Unknown;
            }
        }
        self.infer_args(args);
        if !matches!(segs, [a, b, c] if a == "std" && b == "mem" && matches!(c.as_str(), "swap" | "replace" | "take")) {
            self.path_root(segs, path_span);
        }
        Ty::Unknown
    }

    /// The parts of the method table for a type, with its type arguments.
    fn groups(&self, t: &Ty) -> Vec<(&'static MethodGroup, Vec<Ty>)> {
        let ix = index();
        let get = |n: &str, args: Vec<Ty>| ix.methods.get(n).map(|g| (g, args));
        // The rows for one type of element. An element that is not known yet may turn out to have them.
        let list_of = |e: &Ty| {
            let of = match self.seen(e) {
                Ty::Float("f32") => vec!["[]f32"],
                Ty::Float(_) => vec!["[]f64"],
                Ty::AnyFloat => vec!["[]f32", "[]f64"],
                Ty::Str => vec!["[]str"],
                Ty::Unknown => vec!["[]f32", "[]f64", "[]str"],
                _ => vec![],
            };
            [get("[]", vec![e.clone()])].into_iter().chain(of.into_iter().map(|n| get(n, vec![]))).collect::<Vec<_>>()
        };
        let mut list = match t {
            Ty::Int(n) => {
                let sign = if n.starts_with('u') { "unsigned" } else { "signed" };
                let sized = if n.ends_with("size") { None } else { get("sized", vec![]) };
                vec![get("int", vec![]), get(sign, vec![]), sized, get(n, vec![])]
            }
            // Which of them it is depends on the literal's type.
            Ty::AnyInt => ["int", "signed", "unsigned", "sized", "u8"].map(|n| get(n, vec![])).to_vec(),
            Ty::Float(n) => vec![get("float", vec![]), get("sized", vec![]), get(n, vec![])],
            Ty::AnyFloat => vec![get("float", vec![]), get("sized", vec![]), get("f32", vec![]), get("f64", vec![])],
            Ty::Bool => vec![get("bool", vec![])],
            Ty::Str => vec![get("str", vec![])],
            Ty::Vec(e) => [get("Vec", vec![(**e).clone()])].into_iter().chain(list_of(e)).collect(),
            Ty::Slice(e) | Ty::Array(e, _) => list_of(e),
            Ty::Iter(items) => vec![get(t.class(), items.clone())],
            Ty::Option(e) => vec![get("Option", vec![(**e).clone()])],
            Ty::Result(e, f) => vec![get("Result", vec![(**e).clone(), (**f).clone()])],
            Ty::Named(n, a) if n == "SoaVec" => vec![Some((&ix.soa, a.clone()))],
            Ty::Named(n, a) => match self.w.structs.get(n) {
                Some(StructInfo { rest: Some((_, Ty::Named(_, kv))), .. }) if kv[1] == Ty::Str || matches!(&kv[1], Ty::Named(n, _) if n == "JsonVal") => {
                    vec![Some((&ix.open_record, vec![]))]
                }
                Some(_) => vec![],
                None => match builtins::VECTORS.iter().find(|v| v.name == n) {
                    Some(v) => {
                        let args = vector_args(v);
                        v.groups.iter().map(|g| get(g, args.clone())).chain([get(n, vec![])]).collect()
                    }
                    None => vec![get(n, a.clone())],
                },
            },
            _ => vec![],
        };
        // A copy of a slice is a `Vec`, which only `copy(xs)` makes.
        if !matches!(t, Ty::Slice(_) | Ty::Iter(_) | Ty::Fn(..) | Ty::Unit | Ty::Unknown) {
            list.push(get("*", vec![]));
        }
        list.into_iter().flatten().collect()
    }

    fn find_method(&self, t: &Ty, groups: &[(&'static MethodGroup, Vec<Ty>)], name: &str) -> Lookup<'static> {
        // `len(x)` takes any number of rows, but only of the first type that has the name.
        for (g, _) in groups {
            let rows: Vec<&Row> = g.rows.iter().filter(|r| r.name() == name).collect();
            if !rows.is_empty() {
                return Lookup::Rows(rows);
            }
        }
        if self.is_outline(t) {
            return Lookup::NoIdea;
        }
        Lookup::Missing(groups.iter().flat_map(|(g, _)| g.rows.iter().map(|r| r.name())).collect())
    }

    /// What the names in a row stand for. `later` gets the sizes that only the type of a literal will tell.
    fn receiver_map(&mut self, me: &Ty, groups: &[(&'static MethodGroup, Vec<Ty>)], later: &mut Vec<Ty>) -> Vec<(&'static str, Ty)> {
        let mut map = vec![("Self", me.clone())];
        for (g, args) in groups {
            map.extend(g.params.iter().copied().zip(args.iter().cloned()));
        }
        let sizes = match self.seen(me) {
            t @ (Ty::Int(_) | Ty::Float(_)) => number_sizes(&t).to_vec(),
            Ty::AnyInt | Ty::AnyFloat => {
                *later = vec![self.fresh(Kind::Int), self.fresh(Kind::Any)];
                later.clone()
            }
            _ => vec![],
        };
        map.extend(["Unsigned", "Bytes"].into_iter().zip(sizes));
        map
    }

    fn method(&mut self, receiver: &Expr, name: &str, args: &[CallArg], span: Span) -> Ty {
        let t = self.infer_chain(receiver);
        let seen = self.seen(&t);
        if matches!(seen, Ty::Unknown | Ty::Never) || matches!(seen, Ty::Param(_)) && self.loose_params {
            self.infer_args(args);
            return Ty::Unknown;
        }
        let groups = self.groups(&seen);
        self.need_of_groups(span, &seen, &groups);
        match self.find_method(&seen, &groups, name) {
            Lookup::Rows(rows) => {
                if name == "rev" && !ends_of_chain(receiver).0 {
                    let msg = "`rev()` cannot find the end of this chain".to_string();
                    self.report(LOOSE_ITERATOR, msg, span, "write `rev()` right after `iter()` and the like, before the steps that count or leave out; `split(..)` only goes forward");
                }
                if seen == Ty::Str && matches!(receiver.kind, ExprKind::SliceIndex { .. }) && builtins::self_use("str", name) == builtins::SelfUse::Change {
                    self.changes(receiver, false);
                }
                let mut sizes = Vec::new();
                let map = self.receiver_map(&t, &groups, &mut sizes);
                let element = match &seen {
                    Ty::Vec(e) | Ty::Slice(e) | Ty::Array(e, _) => self.seen(e),
                    _ => Ty::Unit,
                };
                if !sizes.is_empty() || matches!(element, Ty::Unknown | Ty::AnyFloat) {
                    self.later.push(Later { span, on: t.clone(), method: name.to_string(), sizes });
                }
                let result = self.apply_rows(name, &rows, &map, args, span);
                if let (Ty::Named(mask, _), "select", 2) = (&seen, name, args.len()) {
                    self.selects.push((span, mask.clone(), result.clone()));
                }
                result
            }
            Lookup::NoIdea => {
                self.infer_args(args);
                self.loose(&t);
                Ty::Unknown
            }
            Lookup::Missing(others) => {
                self.infer_args(args);
                self.loose(&t);
                self.no_method(&t, name, others, span);
                Ty::Unknown
            }
        }
    }

    fn no_method(&mut self, t: &Ty, name: &str, others: Vec<&str>, span: Span) {
        let seen = self.seen(t);
        let what = format!("method `{{}}` on `{}`", self.deep(t));
        let field = matches!(&seen, Ty::Named(n, _) if self.w.structs.get(n).is_some_and(|s| s.fields.iter().any(|(f, _)| f == name)));
        let instead = instead(&seen, name);
        let rest = match &seen {
            Ty::Named(n, _) if matches!(name, "get_extra" | "set_extra" | "has_extra") => self.w.structs.get(n).and_then(|s| s.rest.as_ref()),
            _ => None,
        };
        let hint = if let Some((rest, _)) = rest {
            format!("that is for text: write `x.{}.insert(name, value)` or `x.{}.get(name)`", rest, rest)
        } else if field {
            format!("`{}` is a field: write `.{}` without `()`", name, name)
        } else if self.w.fns.contains_key(name) {
            format!("`{}` is a function: write `{}(x)`", name, name)
        } else if let Some(hint) = instead {
            hint.to_string()
        } else if self.is_param(&seen) {
            "a type parameter has no methods besides `clone()`: its bounds give operators".to_string()
        } else {
            "the type has no such method".to_string()
        };
        let others = if instead.is_some() { vec![] } else { others };
        self.undefined(UNDEFINED_METHOD, &what, name, span, None, others.into_iter(), Some(hint));
    }

    /// Now the type is known, or the literal gets the type that Rust gives one that nothing else fixes.
    fn method_of_open_type(&mut self, l: Later) {
        let settled = |t: Ty| match t {
            Ty::AnyInt => Ty::Int("i32"),
            Ty::AnyFloat => Ty::Float("f64"),
            t => t,
        };
        let t = match settled(self.seen(&l.on)) {
            Ty::Vec(e) => Ty::Vec(Box::new(settled(self.seen(&e)))),
            Ty::Slice(e) => Ty::Slice(Box::new(settled(self.seen(&e)))),
            Ty::Array(e, n) => Ty::Array(Box::new(settled(self.seen(&e))), n),
            t => t,
        };
        if !l.sizes.is_empty() && is_number(&t) {
            for (open, t) in l.sizes.iter().zip(number_sizes(&t)) {
                self.unify(open, &t);
            }
        }
        if t == Ty::Unknown {
            return;
        }
        if let Lookup::Missing(others) = self.find_method(&t, &self.groups(&t), &l.method) {
            self.no_method(&t, &l.method, others, l.span);
        }
    }

    // --- parts of values ---

    fn field(&mut self, base: &Expr, name: &str, span: Span) -> Ty {
        let t = self.infer(base);
        let seen = self.seen(&t);
        let w = self.w;
        let mut fields: Vec<(&str, Ty)> = Vec::new();
        match &seen {
            Ty::Unknown | Ty::Never => return Ty::Unknown,
            Ty::Param(_) if self.loose_params => return Ty::Unknown,
            Ty::Named(n, args) if n == "SoaVec" => {
                let Some(s) = args.first().and_then(|a| match self.seen(a) {
                    Ty::Named(n, _) => w.structs.get(&n),
                    _ => None,
                }) else {
                    return Ty::Unknown;
                };
                fields.extend(s.fields.iter().map(|(f, t)| (f.as_str(), Ty::Vec(Box::new(t.clone())))));
            }
            Ty::Named(n, args) => {
                if let Some(s) = w.structs.get(n) {
                    let map: Vec<(&str, Ty)> = s.tps.iter().map(|s| s.as_str()).zip(args.iter().cloned()).collect();
                    fields.extend(s.fields.iter().chain(&s.rest).map(|(f, t)| (f.as_str(), subst(t, &map))));
                } else if let Some(r) = index().types.get(n) {
                    if let Some(lanes) = swizzle(n, name) {
                        return lanes;
                    }
                    let map: Vec<(&str, Ty)> = r.tps.iter().map(|s| s.as_str()).zip(args.iter().cloned()).collect();
                    fields.extend(r.fields.iter().map(|(f, t)| (f.as_str(), subst(t, &map))));
                } else if !w.enums.contains_key(n) {
                    return Ty::Unknown;
                }
            }
            _ => {}
        }
        if let Some((_, t)) = fields.iter().find(|(f, _)| *f == name) {
            return t.clone();
        }
        let groups = self.groups(&seen);
        // `x.len` is `x.len()` wherever that exists.
        let method = matches!(self.find_method(&seen, &groups, name), Lookup::Rows(_));
        if name == "len" && method {
            return self.here(Ty::Int("usize"));
        }
        let others: Vec<String> = fields.iter().map(|(f, _)| f.to_string()).collect();
        let what = format!("field `{{}}` on `{}`", self.deep(&t));
        let hint = if method {
            format!("`{}` is a method: write `.{}()`", name, name)
        } else if others.is_empty() {
            "the type has no fields".to_string()
        } else {
            format!("the fields are {}", others.join(", "))
        };
        let at = Span::new(span.end.saturating_sub(name.len()), span.end);
        self.undefined(UNDEFINED_FIELD, &what, name, span, Some(at), others.iter().map(|s| s.as_str()), Some(hint));
        Ty::Unknown
    }

    /// `whole = ..` or `f(mut whole)`: is there a place that keeps the change? The types are known already.
    fn changes(&mut self, whole: &Expr, assigned: bool) {
        let mut at = whole;
        loop {
            let outermost = std::ptr::eq(at, whole);
            at = match &at.kind {
                ExprKind::Ident(n) if !assigned || self.local(n).is_some() || !self.w.fns.contains_key(n) => return,
                ExprKind::Field(base, f) => {
                    let on = self.type_of(base);
                    let own_field = |n: &String| {
                        let own = self.w.structs.get(n).is_some_and(|s| s.fields.iter().any(|(own, _)| own == f));
                        own || index().types.get(n).is_some_and(|t| t.fields.iter().any(|(own, _)| own == f))
                    };
                    let is_vector = matches!(&on, Ty::Named(n, _) if swizzle(n, f).is_some());
                    if f == "len" && !matches!(&on, Ty::Unknown | Ty::Param(_)) && !matches!(&on, Ty::Named(n, _) if own_field(n)) {
                        let label = "a `Vec` changes it with `push`, `truncate(n)` or `resize(n, x)`";
                        return self.report(NOT_A_PLACE, "the length of a list cannot be set".to_string(), at.span, label);
                    }
                    if is_vector && f.len() > 1 {
                        let msg = if !assigned || !outermost {
                            (format!("`.{}` is a copy of lanes, so a change of it is lost", f), format!("change a copy and store it: `let mut part = v.{0}; ..; v.{0} = part;`", f))
                        } else if (1..f.len()).any(|i| f[..i].contains(&f[i..i + 1])) {
                            (format!("`.{}` sets a lane twice", f), "name each lane once".to_string())
                        } else {
                            return;
                        };
                        return self.report(NOT_A_PLACE, msg.0, at.span, msg.1);
                    }
                    base
                }
                ExprKind::SliceIndex { base, .. } if self.type_of(base) == Ty::Str => {
                    let label = "`s[a..b]` is a text of its own: make a new one, as in `s = s[..a] + new + s[b..];`";
                    return self.report(NOT_A_PLACE, "a part of a text cannot be changed".to_string(), at.span, label);
                }
                ExprKind::SliceIndex { .. } if assigned && outermost => {
                    return self.report(NOT_A_PLACE, "a part of a list cannot be assigned".to_string(), at.span, "write `xs[a..b].copy_from_slice(ys)` or `xs[a..b].fill(x)`");
                }
                ExprKind::Index(base, _) if matches!(base.kind, ExprKind::SliceIndex { .. }) => {
                    return self.report(NOT_A_PLACE, "this changes an element of a part of a list".to_string(), at.span, "index the list itself: `xs[a + i]` for `xs[a..b][i]`");
                }
                ExprKind::Index(base, _) | ExprKind::IndexOr { base, .. } | ExprKind::SliceIndex { base, .. } => base,
                _ if assigned => {
                    return self.report(NOT_A_PLACE, "only a variable, or a part of one, can be assigned".to_string(), at.span, "this is a value without a name: `let mut v = ..;` gives it one");
                }
                _ => return,
            };
        }
    }

    /// The type of an expression that `infer` has seen.
    fn type_of(&self, e: &Expr) -> Ty {
        self.spans.iter().rev().find(|(s, _)| *s == e.span).map_or(Ty::Unknown, |(_, t)| self.seen(t))
    }

    fn element(&mut self, base: &Expr, idx: &Expr, span: Span) -> Ty {
        let t = self.infer(base);
        if let Some((key_ty, val_ty)) = self.map_parts(&t) {
            self.check(idx, &key_ty, Site::Key);
            self.show_keys.push((span, key_ty));
            return val_ty;
        }
        self.index_value(idx, "usize");
        match self.seen(&t) {
            Ty::Array(of, n) => {
                if let ExprKind::Int(i) = &idx.kind {
                    if *i >= n as i128 {
                        let msg = format!("`{}` has no element {}", self.deep(&t), i);
                        self.report(ARRAY_LENGTH, msg, idx.span, "the first element is 0");
                    }
                }
                *of
            }
            Ty::Vec(t) | Ty::Slice(t) => *t,
            Ty::Named(n, mut args) if n == "StridedView1" && args.len() == 1 => args.remove(0),
            t if is_number(&t) || is_plain(&t) || matches!(t, Ty::Named(..)) || self.is_param(&t) => {
                let msg = format!("cannot index into `{}`", self.deep(&t));
                let label = match &t {
                    Ty::Named(n, _) if simd_type(n).is_some() => "write `v.lane(i)`",
                    Ty::Named(n, _) if n.starts_with("Vec") => "its parts are `v.x`, `v.y` and so on",
                    Ty::Named(n, _) if n == "StridedView2" => "write `v[i, j]`",
                    Ty::Str => "`s.as_bytes()[i]` is one byte of a text",
                    _ => "only a slice, a `Vec`, an array or a map has elements",
                };
                self.report(BAD_OPERAND, msg, span, label);
                Ty::Unknown
            }
            _ => Ty::Unknown,
        }
    }

    fn map_default(&mut self, base: &Expr, key: &Expr, default: &Expr, span: Span) -> Ty {
        let t = self.infer(base);
        if let Some((key_ty, val_ty)) = self.map_parts(&t) {
            self.check(key, &key_ty, Site::Key);
            self.check(default, &val_ty, Site::Default);
            return val_ty;
        }
        self.infer(key);
        self.infer(default);
        let seen = self.seen(&t);
        if !matches!(seen, Ty::Unknown | Ty::Var(_)) {
            let msg = format!("cannot use `default:` with `{}`", self.deep(&seen));
            self.report(BAD_OPERAND, msg, span, "only `DetMap` and `FastDetMap` take `m[k, default: v]`");
        }
        Ty::Unknown
    }

    /// Codegen casts an index, so any number works, except a literal that does not fit.
    fn index_value(&mut self, idx: &Expr, as_type: &'static str) {
        let as_type = if self.gpu { "u32" } else { as_type };
        let literal = match &idx.kind {
            ExprKind::Int(v) => Some(*v),
            ExprKind::Unary(UnOp::Neg, x) => match &x.kind {
                ExprKind::Int(v) => Some(-*v),
                _ => None,
            },
            _ => None,
        };
        if let Some(value) = literal {
            self.lits.push(Lit { span: idx.span, ty: Ty::Int(as_type), value: LitValue::Int(value) });
            self.spans.push((idx.span, Ty::Int(as_type)));
            return;
        }
        let t = self.infer(idx);
        let seen = self.seen(&t);
        let not_for_gpu = self.gpu && matches!(seen, Ty::Bool | Ty::Float(_) | Ty::AnyFloat);
        if (is_plain(&seen) && seen != Ty::Bool) || not_for_gpu || self.is_param(&seen) || matches!(&seen, Ty::Named(n, _) if self.w.structs.contains_key(n)) {
            let msg = format!("an index must be an integer, found `{}`", self.deep(&seen));
            self.report(BAD_OPERAND, msg, idx.span, "the index counts elements from 0");
        }
    }

    fn slice(&mut self, base: &Expr, args: &[SliceArg], span: Span) -> Ty {
        let t = self.infer(base);
        let seen = self.seen(&t);
        // A negative end counts from the back of a list. A text has no such ends.
        let as_type = if seen == Ty::Str { "usize" } else { "isize" };
        for x in slice_arg_exprs(args) {
            self.index_value(x, as_type);
        }
        let seen = self.seen(&seen);
        let view = |n: &str, t: &Ty| Ty::Named(n.to_string(), vec![t.clone()]);
        match (&seen, args) {
            // Without a step it is a slice itself: codegen writes `__smp_part`.
            (Ty::Vec(t) | Ty::Slice(t) | Ty::Array(t, _), [SliceArg::Range { step: None, .. }]) => Ty::Slice(t.clone()),
            // A text of its own: codegen writes `__smp_text`.
            (Ty::Str, [SliceArg::Range { step: None, .. }]) => Ty::Str,
            (Ty::Str, _) => {
                self.report(BAD_OPERAND, "a part of a text is `s[a..b]`, without a step".to_string(), span, "`s.as_bytes()` gives its bytes as a slice, which can have one");
                Ty::Unknown
            }
            (Ty::Vec(t) | Ty::Slice(t) | Ty::Array(t, _), [SliceArg::Range { .. }]) => {
                self.need(span, t, Can::Copy, "in a slice with a step");
                view("StridedView1", t)
            }
            (Ty::Named(n, _), [SliceArg::Range { .. }]) if n == "StridedView1" => seen,
            (Ty::Named(n, a), [r, c]) if n == "StridedView2" => match (r, c) {
                (SliceArg::Index(_), SliceArg::Index(_)) => a[0].clone(),
                (SliceArg::Index(_), _) => view("StridedView1", &a[0]),
                (_, SliceArg::Range { .. }) => seen,
                _ => Ty::Unknown,
            },
            (t, _) if is_number(t) || self.is_user_type(t) || self.is_param(t) || matches!(t, Ty::Unit | Ty::Bool | Ty::Option(_) | Ty::Result(..)) => {
                self.report(BAD_OPERAND, format!("cannot slice `{}`", self.deep(t)), span, "only a slice or a `Vec` has elements");
                Ty::Unknown
            }
            _ => Ty::Unknown,
        }
    }

    fn struct_lit(&mut self, name: &str, fields: &[(String, Expr)], rest: Option<&Expr>, span: Span, want: &[Ty]) -> Ty {
        let w = self.w;
        if let Some(own) = w.structs.get(name) {
            let mut seen = HashSet::new();
            for (f, v) in fields.iter().filter(|(f, _)| !seen.insert(f.as_str())) {
                if own.fields.iter().any(|(n, _)| n == f) {
                    self.report(DEFINED_TWICE, format!("field `{}` is given twice", f), v.span, "remove one of them");
                }
            }
        }
        let runtime = index().types.get(name);
        let (tps, known, open) = match (w.structs.get(name), runtime) {
            (Some(s), _) => (&s.tps, &s.fields, s.rest.as_ref()),
            (None, Some(t)) if !t.fields.is_empty() => (&t.tps, &t.fields, None),
            _ => {
                for (_, v) in fields {
                    self.infer(v);
                }
                if let Some(r) = rest {
                    self.infer(r);
                }
                if self.makes_capability(name, span) {
                } else if !is_known_type(name, &self.tps, &w.names) && !w.from_outside(name) {
                    let at = Span::new(span.start, span.start + name.len());
                    self.undefined_type(name, span, Some(at));
                } else if let Some(hint) = self.only_a_type(name) {
                    self.report(MISSING_FIELD, format!("a `{}` cannot be written field by field", name), span, hint);
                }
                return Ty::Unknown;
            }
        };
        let args: Vec<Ty> = (0..tps.len()).map(|i| want.get(i).cloned().unwrap_or_else(|| self.fresh(Kind::Any))).collect();
        let map: Vec<(&str, Ty)> = tps.iter().map(|s| s.as_str()).zip(args.iter().cloned()).collect();
        if let Some(s) = w.structs.get(name) {
            self.need_bounds(span, &s.bounds, &map, &format!("in `{}`", name));
        }
        let mut typo = false;
        for (f, v) in fields {
            match known.iter().find(|(n, _)| n == f) {
                Some((_, t)) => drop(self.check(v, &subst(t, &map), Site::Field(f))),
                None => {
                    self.infer(v);
                    if open.is_some_and(|(n, _)| n == f) {
                        continue;
                    }
                    typo = true;
                    let list: Vec<&str> = known.iter().map(|(n, _)| n.as_str()).collect();
                    let hint = format!("the fields are {}", list.join(", "));
                    let what = format!("field `{{}}` on `{}`", name);
                    self.undefined(UNDEFINED_FIELD, &what, f, v.span, None, list.into_iter(), Some(hint));
                }
            }
        }
        if let Some(r) = rest {
            self.infer(r);
        }
        let missing: Vec<&str> =
            known.iter().map(|(n, _)| n.as_str()).filter(|n| !fields.iter().any(|(f, _)| f == n)).collect();
        // A field with a wrong name is most likely the missing one: one report is enough.
        if !missing.is_empty() && !typo && (rest.is_none() || open.is_some()) {
            let plural = if missing.len() == 1 { "" } else { "s" };
            let msg = format!("missing field{} `{}` in `{}`", plural, missing.join("`, `"), name);
            self.report(MISSING_FIELD, msg, span, "every field needs a value");
        }
        Ty::Named(name.to_string(), args)
    }
}

/// `Unsigned` and `Bytes` for a number type.
fn number_sizes(t: &Ty) -> [Ty; 2] {
    let (unsigned, bits) = match t {
        Ty::Int(n) => {
            let name = INTS.iter().find(|u| u.starts_with('u') && u[1..] == n[1..]).expect("every size has an unsigned type");
            (Ty::Int(name), n[1..].parse().unwrap_or(64))
        }
        Ty::Float(n) => (Ty::Unknown, n[1..].parse().unwrap_or(64)),
        _ => (Ty::Unknown, 0),
    };
    [unsigned, Ty::Array(Box::new(Ty::Int("u8")), bits / 8)]
}

/// Whether a chain of iterators can be read from its end, and whether its length is known before it runs. As in
/// Rust, where the steps that count need the length to begin at the end.
fn ends_of_chain(e: &Expr) -> (bool, bool) {
    let ExprKind::MethodCall { receiver, method, args } = &e.kind else { return (true, true) };
    match method.as_str() {
        "lines" | "split_whitespace" | "chars" => (true, false),
        "split" => (false, false),
        "map" | "rev" => ends_of_chain(receiver),
        "filter" => (ends_of_chain(receiver).0, false),
        "enumerate" | "take" | "skip" | "step_by" => {
            let (back, length) = ends_of_chain(receiver);
            (back && length, length)
        }
        "zip" => {
            let (back, length) = ends_of_chain(receiver);
            let (other_back, other_length) = args.first().map_or((true, true), |a| ends_of_chain(&a.expr));
            (back && length && other_back && other_length, length && other_length)
        }
        _ => (true, true),
    }
}

/// What to write instead of a method that only Rust has.
fn instead(t: &Ty, method: &str) -> Option<&'static str> {
    let on = match t {
        Ty::Int(_) | Ty::AnyInt => "int",
        Ty::Float(_) | Ty::AnyFloat => "float",
        Ty::Bool => "bool",
        t => t.class(),
    };
    builtins::instead(on, method)
}

/// `T` and `M` of a SIMD type: its lane type and its mask type.
fn vector_args(v: &builtins::VectorType) -> Vec<Ty> {
    [v.lane, v.mask].iter().map(|n| lower(&TypeExpr::Named(n.to_string(), vec![]), &[], &Names::default())).collect()
}

fn slice_arg_exprs(args: &[SliceArg]) -> impl Iterator<Item = &Expr> {
    args.iter().flat_map(|a| match a {
        SliceArg::Index(e) => vec![e],
        SliceArg::Range { start, end, step, .. } => [start, end, step].into_iter().flatten().map(|e| e.as_ref()).collect(),
    })
}

/// `v.xy`, `v.rgb`: up to four lanes, named by position or by color.
fn swizzle(vector: &str, field: &str) -> Option<Ty> {
    let rank = match vector {
        "Vec2" => 2,
        "Vec3" => 3,
        "Vec4" => 4,
        _ => return None,
    };
    let fits = |lanes: &str| field.chars().all(|c| lanes[..rank].contains(c));
    if field.is_empty() || field.len() > 4 || !(fits("xyzw") || fits("rgba")) {
        return None;
    }
    Some(match field.len() {
        1 => Ty::Float("f32"),
        n => Ty::Named(format!("Vec{}", n), vec![]),
    })
}

/// The name that differs from `name` by the fewest letters, if it is close enough to be a typo.
fn closest<'a>(name: &str, others: impl Iterator<Item = &'a str>) -> Option<String> {
    let limit = match name.len() {
        0..=1 => return None,
        2..=4 => 1,
        5..=8 => 2,
        _ => 3,
    };
    let near = others.filter(|o| *o != name && o.len().abs_diff(name.len()) <= limit).map(|o| (edits(name, o), o));
    near.filter(|(d, o)| *d <= limit && *d < o.len()).min().map(|(_, o)| o.to_string())
}

/// Number of letters to add, drop, change or swap to get from `a` to `b`.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let same = usize::from(a[i - 1] != b[j - 1]);
                let mut best = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + same);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(d[i - 2][j - 2] + 1);
                }
                best
            };
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen_rust::{EmitKind, emit_rust};
    use crate::builtins::SelfUse;
    use crate::runtime_prelude::CORE_RUNTIME_PRELUDE;

    fn all_rows() -> Vec<&'static Row> {
        let ix = index();
        let groups = ix.methods.values().chain([&ix.soa, &ix.open_record]);
        let methods = groups.flat_map(|g| g.rows.iter().chain(&g.statics));
        ix.functions.values().flat_map(|(_, rows)| rows).chain(methods).collect()
    }

    #[test]
    fn the_type_of_every_expression_is_kept() {
        let source = "fn f(x: u32, xs: []f32) u32 { let y = x + 5; let z = some(xs[0]); ret y; }";
        let info = check_types(&Parser::new(lex(source).0).parse_program());
        assert!(info.diags.is_empty(), "{:?}", info.diags);
        let ty = |text: &str| {
            let start = source.find(text).expect("part of the source");
            info.type_at("f", Span::new(start, start + text.len())).map(|t| t.to_string())
        };
        assert_eq!(ty("x + 5").as_deref(), Some("u32"));
        assert_eq!(ty("5").as_deref(), Some("u32"), "a literal has the type of its use");
        assert_eq!(ty("some(xs[0])").as_deref(), Some("f32?"));
    }

    #[test]
    fn every_row_can_be_read() {
        for row in all_rows() {
            assert!(!row.sig().params.iter().any(|(n, _)| n.is_empty()), "{}", row.text);
        }
    }

    /// The rest of the prelude is `fn name` at the start of a line, and methods in `impl Type {`.
    #[test]
    fn everything_in_the_prelude_has_a_row() {
        let ix = index();
        let fn_name = |l: &str| {
            let l = l.trim_start_matches("#[cold] ").trim_start_matches("#[inline(always)] ").trim_start_matches("#[inline(never)] ");
            let l = l.trim_start_matches("pub ").trim_start_matches("const ").strip_prefix("fn ")?;
            Some(l[..l.find(['(', '<'])?].to_string())
        };
        let mut of: Option<String> = None;
        let mut missing = Vec::new();
        let mut found = 0;
        let runtime = [CORE_RUNTIME_PRELUDE, crate::runtime_screen::SHARED].concat();
        for l in runtime.lines() {
            if let Some(n) = fn_name(l) {
                found += 1;
                if !n.starts_with("__smp") && !ix.functions.contains_key(n.as_str()) && !ix.names.contains(n.as_str()) {
                    missing.push(n);
                }
            }
            if l.starts_with("impl") && !l.contains(" for ") {
                let l = l.trim_start_matches("impl");
                let l = if l.starts_with('<') { &l[l.find("> ").expect("a type after the parameters") + 1..] } else { l };
                of = Some(l.trim_start().split(['<', ' ']).next().unwrap_or("").to_string());
            }
            if let (Some(t), Some(n)) = (&of, l.trim_start().strip_prefix("pub ").and_then(|_| fn_name(l.trim_start()))) {
                found += 1;
                let groups = builtins::VECTORS.iter().find(|v| v.name == t).map_or(&[][..], |v| v.groups);
                let mut of = groups.iter().copied().chain([t.as_str()]).filter_map(|g| ix.methods.get(g));
                if !n.starts_with("__smp") && !of.any(|g| g.rows.iter().chain(&g.statics).any(|r| r.name() == n)) {
                    missing.push(format!("{}.{}", t, n));
                }
            }
            if l.starts_with('}') {
                of = None;
            }
        }
        // The vector types are written by macros, so only the names can be compared.
        let of_vectors: HashSet<&str> = builtins::VECTORS
            .iter()
            .flat_map(|v| v.groups.iter().copied().chain([v.name]))
            .filter_map(|g| ix.methods.get(g))
            .flat_map(|g| g.rows.iter().chain(&g.statics).map(|r| r.name()))
            .collect();
        let simd = CORE_RUNTIME_PRELUDE.split("@smp-simd-").nth(1).expect("the part with the vectors");
        for l in simd.split("pub fn ").skip(1) {
            found += 1;
            let n = &l[..l.find(['(', '<']).expect("a parameter list")];
            if !n.starts_with("__smp") && !of_vectors.contains(n) {
                missing.push(format!("(vector).{}", n));
            }
        }
        assert!(found > 300, "the prelude is written in another way now: {} found", found);
        assert!(missing.is_empty(), "add rows to builtins.rs for {:?}", missing);
    }

    /// Calls the generator below cannot write: closures, `mut` slices, Rust strings, linear values.
    const BY_HAND: &str = r#"
@open struct Rec { a: i64, ..extra: JsonVal }
fn double(x: i64) i64 { ret x * 2; }
pub fn h1() { inspect(1, "1"); }
pub fn h2(cap cpu: CpuPool, n: i64) i64 {
    ret cpu_scope(cpu, |s| {
        let t = s.spawn(|| double(n));
        t.join()
    });
}
pub fn h3(cap cpu: CpuPool) { cpu_parallel_for(cpu, 4, |i| { consume(i); }); }
pub fn h4(cap cpu: CpuPool, mut xs: Vec[i64]) { cpu_parallel_chunks_mut(cpu, xs, |i, c| { consume(i); }); }
pub fn h5(cap dev: Gpu, xs: []f32) usize {
    let g: GpuGraph = gpu_graph(dev, |b| {
        let a = b.up(xs.to_vec());
        let o = b.alloc(4);
        b.dispatch_1d("k", a, o, |i, x| { consume(i); });
        b.down(o);
    });
    let n: usize = g.node_count();
    let j: str = g.to_dag_json();
    consume(j);
    let v: Vec[f32] = g.join();
    ret n + v.len;
}
pub fn h6(cap io: Io) i64 { let t = io.spawn(|| 1); let r: i64 = io.join(move t); ret r; }
pub fn h7(xs: Vec[i64]) Vec[i64] { ret copy(xs); }
pub fn h8(mut xs: Vec[f64]) { xs.sort_f64(); }
pub fn h9(move ys: Vec[i64]) i64 { let mut xs = ys; let mut v: ViewMut[i64] = view_mut(xs); v.set(0, 5); ret v.get(0); }
pub fn h11(a: []f32, b: []f32, mut c: []f32) { tile_mma(a, b, c, 1); }
pub fn h12(v: F32x4, mut c: []f32) { v.store(c, 0); let w: F32x4 = v.swizzle(3, 2, 1, 0); let x: F32x4 = v.shuffle(w, 0, 4, 1, 5); }
pub fn h13(v: U8x16, mut c: []u8) {
    v.store(c, 0);
    let w: U8x16 = v.swizzle(15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0);
    let x: U8x16 = v.shuffle(w, 0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23);
}
pub fn h25(v: F64x2, mut c: []f64) { v.store(c, 0); let w: F64x2 = v.swizzle(1, 0); let x: F64x2 = v.shuffle(w, 0, 3); }
pub fn h26(v: I16x8, mut c: []i16) {
    v.store(c, 0);
    let w: I16x8 = v.swizzle(7, 6, 5, 4, 3, 2, 1, 0);
    let x: I16x8 = v.shuffle(w, 0, 8, 1, 9, 2, 10, 3, 11);
}
pub fn h27(m: M32x4, n: M64x2, a: F32x4, b: U32x4, c: F64x2) f32 {
    let x: U32x4 = m.select(b, U32x4::splat(0)); let y: F64x2 = n.select(c, c);
    ret m.select(a, a.neg()).hsum() + (x.hsum() as f32) + (y.hsum() as f32);
}
pub fn h28(xs: []i64, v: StridedView2[i64]) i64 { let a: Vec[i64] = copy(xs); let b: Vec[i64] = copy(xs[::2]); let c: Vec[i64] = copy(v); ret a[0] + b[0] + c[0]; }
pub fn h31(a: []f32, b: []i32, c: []u32, i: I32x4, u: U32x4) {
    let x: F32x4 = F32x4::gather(a, i); let y: I32x4 = I32x4::gather(b, u); let z: U32x4 = U32x4::gather(c, i);
}
fn total(xs: []i64) i64 { ret xs[0]; }
pub fn h29(xs: Vec[i64]) i64 { let part = xs[1..3]; ret total(part) + total(xs[..2]); }
pub fn h15(mut s: str, t: str) bool { s.push_str(t); ret s.contains(t.as_str()) && s.starts_with(t.as_str()) && s.ends_with(t.as_str()); }
pub fn h16() str { ret String::from("x"); }
pub fn h17(xs: []i64, x: i64) bool { let a: i64? = xs.first(); let b: i64? = xs.last(); let c: i64? = xs.get(0); ret a == b && b == c; }
pub fn h18(s: str) str { let t: str = s.trim(); ret s.as_str(); }
pub fn h19(xs: []str, x: str) bool { ret xs.contains(x); }
pub fn h20(v: StridedView1[i64]) usize { let r: StridedView1[i64] = v[1..3]; ret r.offset; }
pub fn h21(v: StridedView2[i64]) usize { let r: StridedView2[i64] = v[1..3, 0..1]; ret r.rows; }
pub fn h22(x: i64?, msg: str) i64 { ret x.expect(msg.as_str()); }
struct Deep[T] { items: Vec[T], one: T?, more: Vec[Deep[T]], at: [[f32; 2]; 3] }
struct Range { from: u32, to: u32, kind: str } inv from <= to && !(kind == "") && to as u64 < 1000
enum Shape[T] { Dot, Circle(f64), Box(T) }
pub fn h23(mut r: Rec) bool { let s: str? = r.get_extra("k"); let t: str = r.to_json(); let b: bool = r.has_extra("k"); ret r.set_extra("k", "1") && b; }
pub fn h24() Rec!str { ret Rec::from_json("{}"); }
pub fn h37(d: Deep[Rec], xs: []Range, m: DetMap[str, [i8; 2]?], sh: Shape[Range]) str { ret d.to_json() + xs.to_json() + m.to_json() + sh.to_json() + "a".to_json() + 1.to_json(); }
pub fn h38(s: str) usize!str {
    let a: Deep[JsonVal] = Deep::from_json(s)?; let b: Vec[Range] = Vec::from_json(s[1..])?; let c: DetMap[str, bool] = DetMap::from_json("{}")?;
    let d: Range? = Option::from_json(s.trim())?; let e: JsonVal = JsonVal::from_json(s)?;
    let g: Shape[Range] = Shape::from_json(s)?;
    let f: JsonVal = JsonVal::Object([JsonField { name: "a", value: JsonVal::List([JsonVal::Null, JsonVal::UInt(1)]) }]);
    ret ok(b.len + g.to_json().len);
}
@soa struct Cell { x: f32, n: i64 }
pub fn h30(move c: Cell, move d: Cell) i64 {
    let mut v: SoaVec[Cell] = Soa_Cell::new();
    let mut w: SoaVec[Cell] = Soa_Cell::with_capacity(4);
    v.push(c);
    w.push(d);
    let first: Cell = v.get(0);
    w.set(0, first);
    let last: Cell? = w.pop();
    let gone: Cell = v.swap_remove(0);
    let n: usize = v.len();
    if v.is_empty() && last.is_some() { ret gone.n; }
    ret n as i64;
}
pub fn h32(xs: []f32, ys: []i64, names: []str, m: DetMap[str, i64]) f32 {
    let a: Vec[f32] = xs.iter().map(|x| x * 2.0).filter(|x| x > 1.0).rev().collect();
    let b: usize = xs.iter().enumerate().filter(|i, x| i > 1 && x > 0.0).map(|i, x| i).sum();
    let c: i64 = ys.iter().zip(xs.iter()).skip(1).take(5).step_by(2).rev().fold(0, |s, y, x| s + y);
    let d: f32? = xs.iter().min(); let e: i64? = ys.iter().max(); let f: str? = names.iter().max();
    let g: str? = names.iter().find(|n| n.len > 3); let h: i64? = ys.iter().nth(1); let i: usize? = names.iter().position(|n| n == "a");
    let j: bool = ys.iter().any(|y| y > 3) && names.iter().all(|n| n.is_empty()) && m.iter().any(|k, v| k.len > 0 && v > 1);
    let k: Vec[str] = m.iter().map(|k, v| k).collect(); let l: i64 = ys.iter().product(); let n: usize = names.iter().count();
    let o: str = names.iter().fold("", |s, n| s + n); let p: usize = m.iter().skip(1).take(1).step_by(1).rev().count();
    let q: bool = m.iter().all(|k, v| v > 1); let r: i64 = ys.iter().skip(1).step_by(2).take(3).rev().fold(1, |a, y| a.max(y));
    ret a[0] + d.unwrap_or(0.0) + (b as f32) + (c as f32);
}
pub fn h33(mut xs: Vec[i64], mut fs: Vec[f32], mut ds: Vec[f64], mut names: Vec[str]) {
    fs.sort_f32(); names.retain(|n| n.len > 2); xs.retain(|x| x > 2); xs.sort_by_key(|x| 0 - x); xs.sort_by_key(|x| x as f32);
    names.sort_by_key(|n| n.len); let i: usize = xs.partition_point(|x| x < 5); let j: usize!usize = names.binary_search("a");
    let s: str = names.join(", ");
}
pub fn h34(o: i64?, move t: str?, move r: i64!str, move q: i64!str, move u: str!str) i64? {
    let a: bool = o.is_some_and(|x| x > 1); let b: i64 = o.unwrap_or_else(|| 3); let c: f64? = o.map(|x| x as f64); let d: i64? = o.filter(|x| x > 1);
    let d: usize? = t.map(|s| s.len); let e: i64 = r.unwrap_or_else(|e| e.len as i64); let f: i32!str = q.map(|x| x as i32);
    let g: str!usize = u.map_err(|e| e.len);
    ret o.and_then(|x| if x > 0 { some(x) } else { None });
}
pub fn h35(move r: i64!str) i32!str { ret r.and_then(|x| if x > 0 { ok(x as i32) } else { err("small") }); }
pub fn h36(s: str, b: []u8) u32? {
    let a: Vec[str] = s.split(",").map(|p| p.trim()).collect(); let n: f32? = s.trim().parse();
    let l: Vec[str] = s.lines().collect(); let w: Vec[str] = s.split_whitespace().rev().collect(); let c: Vec[u32] = s.chars().collect();
    let x: u32 = u32::from_le_bytes(b[0..4]); let y: f64 = f64::from_be_bytes(x.to_string().as_bytes()); let z: i64? = i64::from_str_radix(s, 16);
    ret s.parse();
}
"#;
    /// The rows those calls are for.
    const HAND_ROWS: &[&str] = &[
        "inspect", "cpu_scope", "cpu_parallel_for", "cpu_parallel_chunks_mut", "SmpCpuScope.spawn", "SmpScopeHandle.join",
        "gpu_graph", "GpuGraphBuilder.up", "GpuGraphBuilder.alloc", "GpuGraphBuilder.dispatch_1d", "GpuGraphBuilder.down",
        "GpuGraph.node_count", "GpuGraph.to_dag_json", "GpuGraph.join", "Io.spawn", "Io.join", "copy", "view_mut",
        "tile_mma", "vector.store", "mask.select", "lanes2.swizzle", "lanes4.swizzle", "lanes8.swizzle", "lanes16.swizzle",
        "lanes2.shuffle", "lanes4.shuffle", "lanes4::gather", "lanes8.shuffle", "lanes16.shuffle", "str.push_str",
        "StridedView1.slice", "StridedView2.slice_2d", "[]f32.sort_f32", "[]f64.sort_f64", "[]str.join",
        "embed_bytes", "embed_text",
    ];
    /// One function per row, with the arguments as its parameters and the result stored in a
    /// variable of the type the row says.
    fn call_row(out: &mut Vec<String>, label: &str, callee: &str, me: Option<&Ty>, sig: &Sig, map: &[(&str, Ty)]) {
        // A closure is written where it is used, and a step of a chain has no name.
        let by_hand = |t: &Ty| matches!(t, Ty::Fn(..) | Ty::Iter(_));
        if HAND_ROWS.contains(&label) || me.is_some_and(by_hand) || sig.params.iter().any(|(_, t)| by_hand(t)) {
            return;
        }
        let mut params = Vec::new();
        let mut start = String::new();
        match me {
            Some(t @ Ty::Slice(_)) => params.push(format!("mut y: {}", t)),
            Some(t) => {
                params.push(format!("move x: {}", t));
                start = "let mut y = x; ".to_string();
            }
            None => {}
        }
        let mut args = Vec::new();
        for (i, (name, ty)) in sig.params.iter().enumerate() {
            match subst(ty, map) {
                Ty::Unknown => args.push(if name == "msg" { "\"m\"" } else { "1" }.to_string()),
                ty => {
                    params.push(format!("move a{}: {}", i, ty));
                    args.push(format!("a{}", i));
                }
            }
        }
        let call = format!("{}({})", callee, args.join(", "));
        let body = match subst(&sig.ret, map) {
            Ty::Unit => call,
            Ty::Iter(_) => format!("let r: usize = {}.count()", call),
            Ty::Unknown => format!("let r = {}", call),
            ty => format!("let r: {} = {}", ty, call),
        };
        out.push(format!("// {}\npub fn t{}({}) {{ {}{}; }}", label, out.len(), params.join(", "), start, body));
    }

    fn generated_calls() -> Vec<String> {
        let ix = index();
        let args = [("T", Ty::Int("i64")), ("K", Ty::Str), ("V", Ty::Int("i64")), ("E", Ty::Str), ("N", Ty::Float("f32"))];
        let mut out = Vec::new();
        for (name, (place, rows)) in &ix.functions {
            for row in rows.iter().filter(|_| *place == Place::Anywhere) {
                call_row(&mut out, name, name, None, row.sig(), &args);
            }
        }
        for (on, g) in &ix.methods {
            let receivers: Vec<Ty> = match *on {
                "int" => INTS.iter().map(|n| Ty::Int(n)).collect(),
                "signed" => INTS.iter().filter(|n| n.starts_with('i')).map(|n| Ty::Int(n)).collect(),
                "unsigned" => INTS.iter().filter(|n| n.starts_with('u')).map(|n| Ty::Int(n)).collect(),
                "float" => vec![Ty::Float("f32"), Ty::Float("f64")],
                "f32" => vec![Ty::Float("f32")],
                "f64" => vec![Ty::Float("f64")],
                "u8" => vec![Ty::Int("u8")],
                "bool" => vec![Ty::Bool],
                "str" => vec![Ty::Str],
                "Vec" => vec![Ty::Vec(Box::new(Ty::Int("i64")))],
                "[]" => vec![Ty::Slice(Box::new(Ty::Int("i64")))],
                "*" => vec![Ty::Int("u8"), Ty::Float("f64"), Ty::Bool, Ty::Str, Ty::Vec(Box::new(Ty::Str)), Ty::Option(Box::new(Ty::Bool))],
                "sized" => INTS.iter().filter(|n| !n.ends_with("size")).map(|n| Ty::Int(n)).chain([Ty::Float("f32"), Ty::Float("f64")]).collect(),
                // `h32` and `h33` call these.
                "Iter" | "Pairs" | "[]f32" | "[]f64" | "[]str" => vec![],
                "Option" => vec![Ty::Option(Box::new(Ty::Int("i64")))],
                "Result" => vec![Ty::Result(Box::new(Ty::Int("i64")), Box::new(Ty::Str))],
                class if builtins::VECTORS.iter().any(|v| v.groups.contains(&class)) => builtins::VECTORS
                    .iter()
                    .filter(|v| v.groups.contains(&class))
                    .map(|v| Ty::Named(v.name.to_string(), vec![]))
                    .collect(),
                _ => vec![subst(&Ty::Named(on.to_string(), g.params.iter().map(|p| Ty::Param(p.to_string())).collect()), &args)],
            };
            for me in receivers {
                let mut map: Vec<(&str, Ty)> = args.iter().cloned().chain([("Self", me.clone())]).collect();
                map.extend(["Unsigned", "Bytes"].into_iter().zip(number_sizes(&me)));
                if let Some(v) = builtins::VECTORS.iter().find(|v| matches!(&me, Ty::Named(n, _) if n == v.name)) {
                    map.retain(|(n, _)| *n != "T");
                    map.extend(["T", "M"].into_iter().zip(vector_args(v)));
                }
                let type_name = match &me {
                    Ty::Str => "String".to_string(),
                    Ty::Vec(_) => "Vec".to_string(),
                    Ty::Option(_) => "Option".to_string(),
                    Ty::Named(n, _) => n.clone(),
                    t => t.to_string(),
                };
                for row in &g.rows {
                    call_row(&mut out, &format!("{}.{}", on, row.name()), &format!("y.{}", row.name()), Some(&me), row.sig(), &map);
                }
                for row in &g.statics {
                    let callee = format!("{}::{}", type_name, row.name());
                    call_row(&mut out, &format!("{}::{}", on, row.name()), &callee, None, row.sig(), &map);
                }
            }
        }
        out
    }

    /// Runs rustc on some Rust code and returns its errors.
    fn rustc_errors(code: &str, format: &str) -> String {
        static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("smp-rows-{}-{}", std::process::id(), run));
        std::fs::create_dir_all(&dir).expect("a folder for the test");
        let file = dir.join("rows.rs");
        std::fs::write(&file, code).expect("write the test program");
        let mut rustc = std::process::Command::new(crate::find_rustc());
        rustc.args(["--edition=2024", "--crate-type=lib", "--emit=metadata", "-A", "warnings", "--error-format", format, "--out-dir"]);
        let out = rustc.arg(&dir).arg(&file).output().expect("run rustc");
        let _ = std::fs::remove_dir_all(&dir);
        if out.status.success() { String::new() } else { String::from_utf8_lossy(&out.stderr).into_owned() }
    }

    fn rust_code(source: &str) -> String {
        let (tokens, lex_diags) = lex(source);
        let mut parser = Parser::new(tokens);
        let prog = parser.parse_program();
        assert!(lex_diags.is_empty() && parser.diags.is_empty(), "{:?} {:?}", lex_diags, parser.diags);
        emit_rust(&prog, EmitKind::NativeExe, false)
    }

    /// The codes that rustc has for each of the functions, which do not need each other. It looks at moves and
    /// borrows once all types are right, so a function with a type error gives `None` and goes.
    fn codes_of(functions: &[(String, String)]) -> Vec<(String, Option<Vec<String>>)> {
        let mut left: Vec<usize> = (0..functions.len()).collect();
        let mut out: Vec<(String, Option<Vec<String>>)> = functions.iter().map(|(label, _)| (label.clone(), None)).collect();
        for _ in 0..4 {
            let source: Vec<String> = left.iter().map(|i| format!("pub fn t{}{}", i, functions[*i].1)).collect();
            let code = rust_code(&source.join("\n"));
            let lines: Vec<&str> = code.lines().collect();
            let mut found: HashMap<usize, Vec<String>> = HashMap::new();
            for l in rustc_errors(&code, "short").lines().filter(|l| l.contains(": error[E")) {
                let at = l.split("rows.rs:").nth(1).and_then(|l| l.split(':').next()?.parse::<usize>().ok()).expect("a line number");
                let in_fn = |l: &&str| l.split("fn t").nth(1)?.split(['(', '<']).next()?.parse::<usize>().ok();
                let of = lines[..at].iter().rev().find_map(|l| in_fn(l)).expect("the function of the error");
                let code = l.split("error[").nth(1).and_then(|l| l.split(']').next()).unwrap_or_default();
                found.entry(of).or_default().push(code.to_string());
            }
            let of_borrows = |c: &String| ["E0382", "E0499", "E0502", "E0505", "E0507", "E0596", "E0716"].contains(&c.as_str());
            if found.values().flatten().all(of_borrows) {
                left.iter().for_each(|i| out[*i].1 = Some(found.remove(i).unwrap_or_default()));
                return out;
            }
            // A function that has only borrow errors stays: its types are fine.
            left.retain(|i| found.get(i).is_none_or(|c| c.iter().all(of_borrows)));
        }
        panic!("rustc finds new type errors every time");
    }

    /// With a receiver that is only borrowed, rustc says which methods change it and which use it up.
    #[test]
    fn methods_use_their_receiver_as_the_table_says() {
        let ix = index();
        let args = [("T", Ty::Str), ("K", Ty::Str), ("V", Ty::Int("i64")), ("E", Ty::Str)];
        let (mut calls, mut wanted) = (Vec::new(), Vec::new());
        for (on, g) in &ix.methods {
            let me = match *on {
                "str" => Ty::Str,
                "Vec" => Ty::Vec(Box::new(Ty::Str)),
                "[]" => Ty::Slice(Box::new(Ty::Str)),
                "Option" => Ty::Option(Box::new(Ty::Str)),
                "Result" => Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str)),
                _ if runtime_type_args(on).is_some() => {
                    subst(&Ty::Named(on.to_string(), g.params.iter().map(|p| Ty::Param(p.to_string())).collect()), &args)
                }
                _ => continue,
            };
            let map: Vec<(&str, Ty)> = args.iter().cloned().chain([("Self", me.clone())]).collect();
            for row in &g.rows {
                let label = format!("{}.{}", on, row.name());
                let mut made = Vec::new();
                call_row(&mut made, &label, &format!("y.{}", row.name()), Some(&me), row.sig(), &map);
                let Some(call) = made.pop() else { continue };
                // Only the receiver matters: lend it.
                let call = call.replace("move x: ", "y: ").replace("mut y: []", "y: []").replace("let mut y = x; ", "");
                calls.push((label, call[call.find('(').expect("the parameters")..].to_string()));
                let takes_a_copy = builtins::copies(on) == Some(true);
                wanted.push(match builtins::self_use(on, row.name()) {
                    SelfUse::Take if takes_a_copy => SelfUse::Read,
                    u => u,
                });
            }
        }
        let (mut wrong, mut skipped) = (Vec::new(), Vec::new());
        for ((label, codes), want) in codes_of(&calls).into_iter().zip(wanted) {
            let Some(codes) = codes else {
                skipped.push(label);
                continue;
            };
            let is = match codes.first().map(|c| c.as_str()) {
                None => SelfUse::Read,
                Some("E0596") => SelfUse::Change,
                Some(_) => SelfUse::Take,
            };
            if is != want {
                wrong.push(format!("{}: {:?} in `SELF_USES`, {:?} for rustc {:?}", label, want, is, codes));
            }
        }
        assert!(wrong.is_empty(), "{:#?}", wrong);
        assert!(skipped.len() < 20, "{} of {} calls have another error: {:?}", skipped.len(), calls.len(), skipped);
    }

    /// The names in the lists of `builtins.rs` that are not rows must be names of rows.
    #[test]
    fn the_lists_of_methods_name_rows() {
        let ix = index();
        let has = |on: &str, name: &str| {
            let groups: &[&str] = if on == "[]" { &["[]", "[]f32", "[]f64", "[]str"] } else { &[on] };
            let soa = (on == "SoaVec").then_some(&ix.soa);
            groups.iter().filter_map(|g| ix.methods.get(g)).chain(soa).any(|g| g.rows.iter().any(|r| r.name() == name))
        };
        for (on, changes, takes) in builtins::SELF_USES {
            for name in changes.split_whitespace().chain(takes.split_whitespace()) {
                assert!(has(on, name), "`SELF_USES` has `{}` for `{}`, which is no row", name, on);
            }
        }
    }

    /// These passed with any arguments and any result until 0.12. Each has a row now, or an error that says more
    /// than that the name does not exist.
    #[test]
    fn a_method_of_rust_has_a_row_or_a_hint() {
        const ONCE: &[(&str, &str)] = &[
            ("int", "checked_div_euclid checked_ilog checked_ilog10 checked_ilog2 checked_rem_euclid cmp format_into ge gt \
              highest_one isolate_highest_one isolate_lowest_one le lowest_one lt midpoint overflowing_add overflowing_div \
              overflowing_div_euclid overflowing_mul overflowing_neg overflowing_pow overflowing_rem overflowing_rem_euclid \
              overflowing_shl overflowing_shr overflowing_sub partial_cmp strict_add strict_div strict_div_euclid strict_mul \
              strict_neg strict_pow strict_rem strict_rem_euclid strict_shl strict_shr strict_sub to_be to_be_bytes to_le \
              to_le_bytes to_ne_bytes unbounded_shl unbounded_shr wrapping_div_euclid wrapping_rem_euclid"),
            ("signed", "abs_diff cast_unsigned checked_add_unsigned checked_isqrt checked_sub_unsigned overflowing_abs \
              overflowing_add_unsigned overflowing_sub_unsigned saturating_add_unsigned saturating_sub_unsigned strict_abs \
              strict_add_unsigned strict_sub_unsigned unsigned_abs wrapping_add_unsigned wrapping_sub_unsigned"),
            ("unsigned", "bit_width borrowing_sub carrying_add carrying_mul carrying_mul_add cast_signed checked_add_signed \
              checked_next_multiple_of checked_signed_diff checked_sub_signed is_multiple_of overflowing_add_signed \
              overflowing_sub_signed saturating_add_signed saturating_sub_signed strict_add_signed strict_sub_signed \
              wrapping_add_signed wrapping_sub_signed"),
            ("u8", "eq_ignore_ascii_case escape_ascii is_ascii is_ascii_alphabetic is_ascii_alphanumeric is_ascii_control \
              is_ascii_digit is_ascii_graphic is_ascii_hexdigit is_ascii_lowercase is_ascii_punctuation is_ascii_uppercase \
              is_ascii_whitespace make_ascii_lowercase make_ascii_uppercase to_ascii_lowercase to_ascii_uppercase"),
            ("float", "abs_sub algebraic_add algebraic_div algebraic_mul algebraic_rem algebraic_sub classify ge gt is_subnormal le \
              lt midpoint next_down next_up partial_cmp sin_cos to_be_bytes to_bits to_le_bytes to_ne_bytes total_cmp"),
            ("bool", "clamp cmp ge gt le lt max min ok_or ok_or_else partial_cmp then then_some toggle"),
            ("str", "as_mut as_mut_ptr as_mut_str as_ptr as_ref bytes capacity ceil_char_boundary char_indices chars clamp cmp \
              drain encode_utf16 eq_ignore_ascii_case escape_debug escape_default escape_unicode extend extend_from_within \
              find floor_char_boundary ge get get_mut gt insert insert_str into_boxed_str into_raw_parts is_ascii \
              is_char_boundary le leak lines lines_any lt make_ascii_lowercase make_ascii_uppercase match_indices matches \
              max min parse partial_cmp pop push remove replace replace_range replacen reserve reserve_exact retain rfind \
              rmatch_indices rmatches rsplit rsplit_once rsplit_terminator rsplitn shrink_to shrink_to_fit split \
              split_ascii_whitespace split_at split_at_checked split_at_mut split_at_mut_checked split_inclusive split_off \
              split_once split_terminator split_whitespace splitn strip_circumfix strip_prefix strip_suffix substr_range \
              to_ascii_lowercase to_ascii_uppercase trim_ascii trim_ascii_end trim_ascii_start trim_end trim_end_matches \
              trim_left trim_left_matches trim_matches trim_prefix trim_right trim_right_matches trim_start \
              trim_start_matches trim_suffix try_reserve try_reserve_exact"),
            ("Vec", "allocator append dedup_by dedup_by_key drain drop extend extend_from_within extract_if insert_mut \
              into_boxed_slice into_parts into_parts_with_allocator into_raw_parts into_raw_parts_with_allocator leak pop_if \
              push_mut reserve_exact resize_with retain retain_mut shrink_to shrink_to_fit spare_capacity_mut splice \
              try_reserve try_reserve_exact"),
            ("[]", "array_windows as_array as_chunks as_chunks_mut as_mut as_mut_array as_mut_ptr as_mut_ptr_range as_ptr \
              as_ptr_range as_rchunks as_rchunks_mut as_ref binary_search binary_search_by binary_search_by_key chunk_by \
              chunk_by_mut chunks chunks_exact chunks_exact_mut chunks_mut clamp cmp concat connect copy_within \
              element_offset ends_with eq_ignore_ascii_case escape_ascii fill_with first_chunk first_chunk_mut first_mut ge \
              get_disjoint_mut get_mut gt into_iter is_ascii is_sorted_by is_sorted_by_key iter iter_mut join last_chunk \
              last_chunk_mut last_mut le lt make_ascii_lowercase make_ascii_uppercase max min partial_cmp partition_point \
              rchunks rchunks_exact rchunks_exact_mut rchunks_mut rsplit rsplit_mut rsplitn rsplitn_mut select_nth_unstable \
              select_nth_unstable_by select_nth_unstable_by_key sort_by sort_by_cached_key sort_by_key sort_unstable \
              sort_unstable_by sort_unstable_by_key split split_at split_at_checked split_at_mut split_at_mut_checked \
              split_first split_first_chunk split_first_chunk_mut split_first_mut split_inclusive split_inclusive_mut \
              split_last split_last_chunk split_last_chunk_mut split_last_mut split_mut split_off split_off_first \
              split_off_first_mut split_off_last split_off_last_mut split_off_mut splitn splitn_mut starts_with \
              strip_circumfix strip_prefix strip_suffix subslice_range swap_with_slice to_ascii_lowercase to_ascii_uppercase \
              trim_ascii trim_ascii_end trim_ascii_start trim_prefix trim_suffix utf8_chunks windows"),
            ("Option", "and and_then as_deref as_deref_mut as_mut as_mut_slice as_ref as_slice clamp cloned cmp copied filter flatten \
              ge get_or_insert get_or_insert_default get_or_insert_with gt insert inspect into_iter is_none_or is_some_and \
              iter iter_mut le lt map map_or map_or_default map_or_else max min ok_or_else or_else partial_cmp take_if \
              transpose unwrap_or_else unzip zip"),
            ("Result", "and and_then as_deref as_deref_mut as_mut as_ref clamp cloned cmp copied expect_err flatten ge gt inspect \
              inspect_err into_iter is_err_and is_ok_and iter iter_mut le lt map map_err map_or map_or_default map_or_else \
              max min or or_else partial_cmp transpose unwrap_or_else"),
            ("*", "clone clone_from clone_into eq ne into try_into to_owned borrow borrow_mut type_id fmt smp_inspect"),
        ];
        let world = World::new(&Parser::new(lex("").0).parse_program());
        let checker = Checker::new(&world);
        let mut bare = Vec::new();
        for (on, names) in ONCE {
            let int = || Box::new(Ty::Int("i64"));
            let types = match *on {
                "int" => vec![Ty::Int("u32"), Ty::Int("i32")],
                "signed" => vec![Ty::Int("i32")],
                "unsigned" => vec![Ty::Int("u32")],
                "u8" => vec![Ty::Int("u8")],
                "float" | "f32" => vec![Ty::Float("f32")],
                "f64" => vec![Ty::Float("f64")],
                "bool" => vec![Ty::Bool],
                "str" => vec![Ty::Str],
                "Vec" => vec![Ty::Vec(int())],
                "[]" => vec![Ty::Slice(int())],
                "Option" => vec![Ty::Option(int())],
                "Result" => vec![Ty::Result(int(), Box::new(Ty::Str))],
                _ => vec![Ty::Int("i32"), Ty::Vec(int()), Ty::Named("F32x4".to_string(), vec![])],
            };
            for name in names.split_whitespace() {
                let known = types.iter().any(|t| {
                    let groups = checker.groups(t);
                    let is_static = groups.iter().any(|(g, _)| g.statics.iter().any(|r| r.name() == name));
                    is_static || matches!(checker.find_method(t, &groups, name), Lookup::Rows(_)) || instead(t, name).is_some()
                });
                if !known {
                    bare.push(format!("{}.{}", on, name));
                }
            }
        }
        assert!(bare.is_empty(), "add a row, or a line in `INSTEAD`, for {:?}", bare);
    }

    /// Every runtime type, with `i64` for its type arguments.
    fn runtime_types() -> Vec<(&'static str, Ty)> {
        let ix = index();
        let mut names: Vec<&str> = ix.types.keys().map(|n| n.as_str()).chain(ix.methods.keys().copied()).collect();
        names.extend(builtins::VECTORS.iter().map(|v| v.name));
        names.sort_unstable();
        names.dedup();
        names.into_iter().filter_map(|n| Some((n, Ty::Named(n.to_string(), vec![Ty::Int("i64"); runtime_type_args(n)?])))).collect()
    }

    #[test]
    fn runtime_types_can_do_what_the_table_says() {
        let traits = [
            (Can::Eq, "PartialEq"),
            (Can::Order, "PartialOrd"),
            (Can::Sort, "Ord"),
            (Can::Hash, "Eq + std::hash::Hash"),
            (Can::Num, "SmpNum + PartialOrd"),
            (Can::Copy, "Copy"),
            (Can::Clone, "Clone"),
            (Can::Show, "std::fmt::Debug"),
            (Can::Default, "Default"),
            (Can::Inspect, "SmpInspect"),
            (Can::Places, "SmpPlaces"),
            (Can::Key, "Ord"),
            (Can::Item, "Copy"),
            (Can::Json, "SmpWriteJson + SmpReadJson"),
        ];
        let mut code = format!("const fn __smp_dst_on() -> bool {{ false }}\nconst fn __smp_in_test() -> bool {{ false }}\nconst fn __smp_is_program() -> bool {{ false }}\n{}{}", CORE_RUNTIME_PRELUDE, crate::runtime_screen::whole());
        for (i, (_, bound)) in traits.iter().enumerate() {
            code.push_str(&format!("\nfn __can{}<T: {}>() {{}}", i, bound));
        }
        let start = code.lines().count();
        let world = World::new(&Parser::new(lex("").0).parse_program());
        let checker = Checker::new(&world);
        let mut table = Vec::new();
        for (name, ty) in runtime_types() {
            for (i, (can, _)) in traits.iter().enumerate() {
                let rust = ty.to_string().replace('[', "<").replace(']', ">");
                code.push_str(&format!("\nfn __t{}() {{ __can{}::<{}>() }}", table.len(), i, rust));
                table.push((name, *can, checker.lacks(&ty, *can).is_none()));
            }
        }
        let errors = rustc_errors(&code, "short");
        let line = |l: &str| l.split("rows.rs:").nth(1)?.split(':').next()?.parse::<usize>().ok();
        let bad: HashSet<usize> = errors.lines().filter(|l| l.contains(": error[E")).filter_map(line).collect();
        assert!(bad.iter().all(|l| *l > start), "{}", errors);
        let wrong: Vec<String> = table
            .iter()
            .enumerate()
            .filter(|(i, (name, can, ok))| *ok == bad.contains(&(start + i + 1)) && (!matches!(can, Can::Copy | Can::Item) || builtins::copies(name).is_some()))
            .map(|(_, (name, can, ok))| format!("{} {:?}: {} in abilities.rs, not for rustc", name, can, ok))
            .collect();
        assert!(wrong.is_empty(), "{:#?}", wrong);
        assert!(table.len() > 300 && bad.len() > 100, "{} questions, {} times no", table.len(), bad.len());
    }

    /// `let a = x; let b = x;` is an error in Rust unless `x` copies by itself.
    #[test]
    fn runtime_types_copy_as_the_table_says() {
        let functions: Vec<(String, String)> = runtime_types()
            .into_iter()
            .map(|(n, ty)| (n.to_string(), format!("(move x: {}) {{ let a = x; let b = x; }}", ty)))
            .collect();
        let mut wrong = Vec::new();
        for (name, codes) in codes_of(&functions) {
            let is = codes.map(|c| c.is_empty());
            if is.is_some() && builtins::copies(&name).is_some() && is != builtins::copies(&name) {
                wrong.push(format!("{}: {:?} in `copies`, {:?} for rustc", name, builtins::copies(&name), is));
            }
        }
        assert!(wrong.is_empty(), "{:#?}", wrong);
        assert!(functions.len() > 30, "only {} types", functions.len());
    }

    #[test]
    fn rustc_accepts_a_call_of_every_row() {
        let labels: HashSet<String> = HAND_ROWS.iter().map(|s| s.to_string()).collect();
        let ix = index();
        for l in &labels {
            let (on, name) = l.split_once("::").or(l.split_once('.')).unwrap_or(("", l));
            let known = match on {
                "" => ix.functions.contains_key(name),
                _ => ix.methods.get(on).is_some_and(|g| g.rows.iter().chain(&g.statics).any(|r| r.name() == name)),
            };
            assert!(known, "`{}` has no row any more", l);
        }
        let calls = generated_calls();
        assert!(calls.len() > 900, "only {} calls", calls.len());
        let source = format!("{}\n{}\n", BY_HAND, calls.join("\n"));
        let (tokens, lex_diags) = lex(&source);
        let mut parser = Parser::new(tokens);
        let prog = parser.parse_program();
        assert!(lex_diags.is_empty() && parser.diags.is_empty(), "{:?} {:?}", lex_diags, parser.diags);
        let wrong: Vec<String> = check_types(&prog)
            .diags
            .iter()
            .map(|d| format!("{} {}: {}", d.code, d.message, &source[d.span.start..d.span.end]))
            .collect();
        assert!(wrong.is_empty(), "the type checker rejects its own table: {:#?}", wrong);
        let errors = rustc_errors(&emit_rust(&prog, EmitKind::NativeExe, false), "human");
        assert!(errors.is_empty(), "rustc rejects a call of a row in builtins.rs:\n{}", errors);
    }
}
