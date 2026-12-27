use std::sync::Arc;

use crate::sources::Sources;
use crate::span::Span;

#[derive(Debug, Clone)]
pub struct Program {
    pub mod_name: Option<String>,
    pub uses: Vec<UseDecl>,
    pub items: Vec<Item>,
    /// The first `imported` items come from other files.
    pub imported: usize,
    pub files: Arc<Sources>,
}

#[derive(Debug, Clone)]
pub struct UseDecl {
    pub path: Vec<String>,
    pub names: Vec<String>,
    pub wildcard: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Attr {
    pub name: String,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct AttrArg {
    pub key: Option<String>,
    pub value: String,
    pub is_str: bool,
}

/// The JSON wire name of a struct field or enum variant: `@json("...")` if given, else its source name.
pub fn json_name<'a>(attrs: &'a [Attr], fallback: &'a str) -> &'a str {
    attrs
        .iter()
        .find(|a| a.name == "json")
        .and_then(|a| a.args.first())
        .filter(|arg| arg.key.is_none() && arg.is_str)
        .map_or(fallback, |arg| arg.value.as_str())
}

#[derive(Debug, Clone)]
pub enum Item {
    Struct(StructDecl),
    Enum(EnumDecl),
    Fn(FnDecl),
    Spec(SpecDecl),
    PluginInterface(PluginInterfaceDecl),
    Const(ConstDecl),
    Test(TestDecl),
    Declare(DeclareItem),
    ExternC {
        header: String,
        /// The functions and types of the header. Its constants become items of the file.
        others: Vec<String>,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub enum DeclareItem {
    Fn(FnSig),
    Struct {
        attrs: Vec<Attr>,
        is_pub: bool,
        name: String,
        type_params: Vec<TypeParam>,
        fields: Option<Vec<FieldDecl>>,
        span: Span,
    },
    Enum {
        attrs: Vec<Attr>,
        is_pub: bool,
        name: String,
        type_params: Vec<TypeParam>,
        variants: Option<Vec<VariantDecl>>,
        span: Span,
    },
    Const {
        is_pub: bool,
        name: String,
        ty: TypeExpr,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub struct PluginInterfaceDecl {
    pub name: String,
    pub sigs: Vec<FnSig>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TypeParam {
    pub name: String,
    pub bounds: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct OpenRestField {
    pub name: String,
    pub val_ty: Option<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub attrs: Vec<Attr>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub fields: Vec<FieldDecl>,
    pub open_rest: Option<OpenRestField>,
    pub invariants: Vec<Contract>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub attrs: Vec<Attr>,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub attrs: Vec<Attr>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct VariantDecl {
    pub attrs: Vec<Attr>,
    pub name: String,
    pub payload: Option<TypeExpr>,
    pub span: Span,
}

/// The 128-bit vector types and their masks. A type may also be written in lower case (`f32x4`).
pub const SIMD_TYPES: [&str; 10] = ["F32x4", "F64x2", "I32x4", "U32x4", "I16x8", "U8x16", "M32x4", "M64x2", "M16x8", "M8x16"];

pub fn simd_type(name: &str) -> Option<&'static str> {
    SIMD_TYPES.into_iter().find(|t| *t == name || t.to_ascii_lowercase() == name)
}

/// The lane numbers of `v.swizzle(..)` and `v.shuffle(w, ..)`: they become constants of the generated
/// code. `shuffle` with fewer than two lanes is a method of another type.
pub fn simd_lanes<'a>(method: &str, args: &'a [CallArg]) -> Option<&'a [CallArg]> {
    match method {
        "swizzle" => Some(args),
        "shuffle" if args.len() >= 3 => Some(&args[1..]),
        _ => None,
    }
}

/// `min_i32`, `max_usize`, `clamp_u8`, ...: what it does, and the integer type.
pub fn int_limit(name: &str) -> Option<(&str, &str)> {
    let (what, ty) = name.split_once('_')?;
    let ints = matches!(ty, "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize");
    (ints && matches!(what, "min" | "max" | "clamp")).then_some((what, ty))
}

/// `shl_u32`, `shr_i64`, ...: the width in bits, and whether it shifts right. The amount is a `u32`
/// and must be below the width: the call traps otherwise, in every build.
pub fn shift_builtin(name: &str) -> Option<(u32, bool)> {
    let (right, ty) = match name.strip_prefix("shr_") {
        Some(ty) => (true, ty),
        None => (false, name.strip_prefix("shl_")?),
    };
    match ty {
        "u32" | "i32" => Some((32, right)),
        "u64" | "i64" => Some((64, right)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamMode {
    Read,
    Mut,
    Move,
    Out,
    Cap,
}

impl ParamMode {
    pub fn as_kw(self) -> &'static str {
        match self {
            ParamMode::Read => "",
            ParamMode::Mut => "mut",
            ParamMode::Move => "move",
            ParamMode::Out => "out",
            ParamMode::Cap => "cap",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Param {
    pub mode: ParamMode,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Contract {
    pub kind: ContractKind,
    pub label: Option<String>,
    pub expr: Expr,
    /// Additional components for lexicographic `decreases (a, b, ...)` tuples.
    pub extra_exprs: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractKind {
    Req,
    Ens,
    Inv,
    Decreases,
}

impl ContractKind {
    pub fn as_kw(self) -> &'static str {
        match self {
            ContractKind::Req => "req",
            ContractKind::Ens => "ens",
            ContractKind::Inv => "inv",
            ContractKind::Decreases => "decreases",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnSig {
    pub attrs: Vec<Attr>,
    pub is_pub: bool,
    pub is_gpu: bool,
    pub is_unsafe: bool,
    pub is_comptime: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub contracts: Vec<Contract>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub sig: FnSig,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SpecDecl {
    pub is_sealed: bool,
    pub name: String,
    pub sigs: Vec<FnSig>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TestDecl {
    pub attrs: Vec<Attr>,
    pub name: String,
    pub body: Block,
    pub span: Span,
}

/// The number of elements in `[T; N]` and `[x; N]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrayLen {
    Is(usize),
    /// A constant. `resolve_array_lens` puts its value here, so later passes only see numbers.
    Const(String),
}

impl ArrayLen {
    pub fn number(&self) -> Option<usize> {
        match self {
            ArrayLen::Is(n) => Some(*n),
            ArrayLen::Const(_) => None,
        }
    }

    pub fn format(&self) -> String {
        match self {
            ArrayLen::Is(n) => n.to_string(),
            ArrayLen::Const(name) => name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Named(String, Vec<TypeExpr>),
    Slice(Box<TypeExpr>),
    /// `[T; N]`: the elements themselves, on the stack or inside a struct.
    Array(Box<TypeExpr>, ArrayLen),
    Option(Box<TypeExpr>),
    Result(Box<TypeExpr>, Box<TypeExpr>),
    Void,
}

impl TypeExpr {
    /// Whether `?` or `!` after the type belongs to all of it.
    fn takes_a_sign(&self) -> bool {
        matches!(self, TypeExpr::Named(..) | TypeExpr::Array(..) | TypeExpr::Void)
    }

    pub fn format(&self) -> String {
        match self {
            TypeExpr::Void => "void".to_string(),
            TypeExpr::Slice(inner) => format!("[]{}", inner.format()),
            TypeExpr::Array(inner, n) => format!("[{}; {}]", inner.format(), n.format()),
            // `[]T?` is a slice of options, and `T??` cannot be read back.
            TypeExpr::Option(inner) if !inner.takes_a_sign() => format!("Option[{}]", inner.format()),
            TypeExpr::Result(ok, err) if !ok.takes_a_sign() && !matches!(&**ok, TypeExpr::Option(of) if of.takes_a_sign()) => {
                format!("Result[{},{}]", ok.format(), err.format())
            }
            TypeExpr::Option(inner) => format!("{}?", inner.format()),
            TypeExpr::Result(ok, err) => format!("{}!{}", ok.format(), err.format()),
            TypeExpr::Named(name, args) => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let a: Vec<String> = args.iter().map(|t| t.format()).collect();
                    format!("{}[{}]", name, a.join(","))
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        is_mut: bool,
        is_ghost: bool,
        name: String,
        name_span: Span,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    Const(ConstDecl),
    GhostBlock {
        body: Block,
        span: Span,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_blk: Block,
        else_blk: Option<Block>,
        span: Span,
    },
    While {
        cond: Expr,
        invariants: Vec<Contract>,
        decreases: Vec<Expr>,
        body: Block,
        span: Span,
    },
    ForRange {
        /// Where `@lanes` stands: the float sums of the loop are added up in eight parts (`lane_sums`).
        lanes: Option<Span>,
        var: String,
        start: Expr,
        end: Expr,
        inclusive: bool,
        invariants: Vec<Contract>,
        body: Block,
        span: Span,
    },
    Ret {
        value: Option<Expr>,
        span: Span,
    },
    Break(Span),
    Cont(Span),
    Expr(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl AssignOp {
    /// The operator in `a op= b`; `None` for `=`.
    pub fn bin(self) -> Option<BinOp> {
        Some(match self {
            AssignOp::Set => return None,
            AssignOp::Add => BinOp::Add,
            AssignOp::Sub => BinOp::Sub,
            AssignOp::Mul => BinOp::Mul,
            AssignOp::Div => BinOp::Div,
            AssignOp::Mod => BinOp::Mod,
            AssignOp::BitAnd => BinOp::BitAnd,
            AssignOp::BitOr => BinOp::BitOr,
            AssignOp::BitXor => BinOp::BitXor,
            AssignOp::Shl => BinOp::Shl,
            AssignOp::Shr => BinOp::Shr,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AssignOp::Set => "=",
            AssignOp::Add => "+=",
            AssignOp::Sub => "-=",
            AssignOp::Mul => "*=",
            AssignOp::Div => "/=",
            AssignOp::Mod => "%=",
            AssignOp::BitAnd => "&=",
            AssignOp::BitOr => "|=",
            AssignOp::BitXor => "^=",
            AssignOp::Shl => "<<=",
            AssignOp::Shr => ">>=",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    /// How tightly it binds, the tightest most. Equal ones go from left to right. As in Rust, Python and Go, `&`, `^` and
    /// `|` go before comparisons, so `n & 1 == 0` asks for the last bit.
    pub fn binds(self) -> u8 {
        match self {
            BinOp::Or => 1,
            BinOp::And => 3,
            BinOp::Eq | BinOp::Ne => 5,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 7,
            BinOp::BitOr => 9,
            BinOp::BitXor => 11,
            BinOp::BitAnd => 13,
            BinOp::Shl | BinOp::Shr => 15,
            BinOp::Add | BinOp::Sub => 17,
            BinOp::Mul | BinOp::Div | BinOp::Mod => 19,
        }
    }

    pub fn is_shift(self) -> bool {
        matches!(self, BinOp::Shl | BinOp::Shr)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub struct CallArg {
    pub mode: ParamMode,
    pub expr: Expr,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum SliceArg {
    Index(Expr),
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
        inclusive: bool,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    /// Wide enough for every `i64` and `u64` value; the lexer rejects anything larger.
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    Ident(String),
    Path(Vec<String>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Cast(Box<Expr>, TypeExpr),
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        args: Vec<CallArg>,
    },
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    /// `m[k, default: v]` on a `DetMap` or `FastDetMap`.
    IndexOr {
        base: Box<Expr>,
        key: Box<Expr>,
        default: Box<Expr>,
    },
    SliceIndex {
        base: Box<Expr>,
        args: Vec<SliceArg>,
    },
    StructLit {
        name: String,
        fields: Vec<(String, Expr)>,
        rest: Option<Box<Expr>>,
    },
    ArrayLit(Vec<Expr>),
    /// `[x; N]`
    Repeat(Box<Expr>, ArrayLen),
    IfExpr {
        cond: Box<Expr>,
        then_blk: Block,
        else_blk: Block,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Supervise {
        body: Block,
        on_err: Option<Block>,
    },
    Comptime(Block),
    Block(Block),
    Closure {
        params: Vec<String>,
        body: Box<Expr>,
    },
    Try(Box<Expr>),
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    /// `if ..` behind the pattern
    pub cond: Option<Expr>,
    pub body: Expr,
    pub span: Span,
    pub form: ArmForm,
}

impl MatchArm {
    /// The condition and the body, in the order they run.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.cond.iter().chain([&self.body])
    }

    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        self.cond.iter_mut().chain([&mut self.body])
    }
}

/// `if let`, `while let` and `let .. else` are a `match` with two arms. The second one, `_ => ..`, says which of
/// them was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmForm {
    Arm,
    IfLet,
    WhileLet,
    LetElse,
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum PatternKind {
    Wildcard,
    Int(i128),
    Byte(u8),
    Bool(bool),
    Str(String),
    /// `1..=5`, `1..5`, `1..`, `..=5` or `..5`. An end is a number or a byte.
    Range {
        from: Option<Box<Pattern>>,
        to: Option<Box<Pattern>>,
        inclusive: bool,
    },
    /// `Some(p)`, `Shape::Dot`
    Variant {
        enum_name: Option<String>,
        variant: String,
        of: Option<Box<Pattern>>,
    },
    /// A new name, a constant, or `None`
    Name(String),
    /// `p | q`
    Any(Vec<Pattern>),
}

impl Pattern {
    /// This pattern and those in it.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Pattern)) {
        f(self);
        match &self.kind {
            PatternKind::Variant { of: Some(p), .. } => p.walk(f),
            PatternKind::Any(all) => all.iter().for_each(|p| p.walk(f)),
            _ => {}
        }
    }

    /// The names in it. A variant holds one value, so no way through a pattern has more than one name; the others
    /// in the list are constants, or the same name in the next alternative.
    pub fn names(&self) -> Vec<&String> {
        let mut out = Vec::new();
        self.walk(&mut |p| {
            if let PatternKind::Name(n) = &p.kind && n != "None" {
                out.push(n);
            }
        });
        out
    }

    /// The same pattern as a list of those without `|`: `Some(1 | 2)` is `Some(1)` or `Some(2)`.
    pub fn alternatives(&self) -> Vec<Pattern> {
        match &self.kind {
            PatternKind::Any(all) => all.iter().flat_map(|p| p.alternatives()).collect(),
            PatternKind::Variant { enum_name, variant, of: Some(p) } => {
                let with = |p| PatternKind::Variant { enum_name: enum_name.clone(), variant: variant.clone(), of: Some(Box::new(p)) };
                p.alternatives().into_iter().map(|p| Pattern { kind: with(p), span: self.span }).collect()
            }
            _ => vec![self.clone()],
        }
    }

    /// The first and the last number that a number, a byte or a range fits. `None` is no end.
    pub fn numbers(&self) -> Option<(Option<i128>, Option<i128>)> {
        let end = |p: &Option<Box<Pattern>>| p.as_ref().and_then(|p| p.numbers()?.0);
        match &self.kind {
            PatternKind::Int(n) => Some((Some(*n), Some(*n))),
            PatternKind::Byte(b) => Some((Some(i128::from(*b)), Some(i128::from(*b)))),
            PatternKind::Range { from, to, inclusive } => Some((end(from), end(to).map(|n| n - i128::from(!inclusive)))),
            _ => None,
        }
    }
}
