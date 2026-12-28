//! Kernels (`gpu fn`) and the `@gpu_helper` functions they call, as typed trees.
//!
//! `codegen_wgsl.rs` writes a tree as a shader and `kernel_rust.rs` writes the same tree as the CPU version.
//! Every type, cast, temporary and name is decided here, so the two cannot differ in it. What a shader has no
//! word for is an error of `smp check` (`GPU014`), and not a mistake in the output.
//!
//! Numbers in a kernel are those of WGSL: `usize` is `u32`, integers wrap around, `x / 0` is `x`, `x % 0` is
//! 0, and a shift uses the low 5 bits of its amount.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::builtins;
use crate::codegen_gpu_native::block_calls;
use crate::codegen_wgsl::wgsl_const;
use crate::span::{Diagnostic, Span};
use crate::typeck::{BAD_OPERAND, LITERAL_RANGE, MISMATCH, Ty, TypeInfo};

pub const NOT_FOR_GPU: &str = "GPU014";
pub const NO_GRID: &str = "GPU015";

#[derive(Clone, Debug, PartialEq)]
pub enum KTy {
    F32,
    I32,
    U32,
    Bool,
    /// `Vec2`, `Vec3`, `Vec4`
    Vec(u8),
    /// `Vec2u`, `Vec3u`
    VecU(u8),
    /// What `@diff` adds: `Dual`, `Grad_f`.
    Struct(String),
    /// A slice, a texture or a sampler. Only a place to read from, never a value of its own.
    Place,
}

impl KTy {
    fn named(n: &str) -> Option<KTy> {
        Some(match n {
            "f32" => KTy::F32,
            "i32" => KTy::I32,
            "u32" | "usize" | "Index" => KTy::U32,
            "bool" => KTy::Bool,
            "Vec2" => KTy::Vec(2),
            "Vec3" => KTy::Vec(3),
            "Vec4" => KTy::Vec(4),
            "Vec2u" => KTy::VecU(2),
            "Vec3u" => KTy::VecU(3),
            _ => return None,
        })
    }

    pub fn written(t: &TypeExpr) -> Option<KTy> {
        match t {
            TypeExpr::Named(n, args) if args.is_empty() => KTy::named(n),
            _ => None,
        }
    }

    pub fn is_int(&self) -> bool {
        matches!(self, KTy::I32 | KTy::U32)
    }
}

impl std::fmt::Display for KTy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KTy::F32 => write!(f, "f32"),
            KTy::I32 => write!(f, "i32"),
            KTy::U32 => write!(f, "u32"),
            KTy::Bool => write!(f, "bool"),
            KTy::Vec(n) => write!(f, "Vec{}", n),
            KTy::VecU(n) => write!(f, "Vec{}u", n),
            KTy::Struct(n) => write!(f, "{}", n),
            KTy::Place => write!(f, "a whole buffer"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    F(f32),
    I(i32),
    U(u32),
    B(bool),
}

impl Num {
    fn ty(self) -> KTy {
        match self {
            Num::F(_) => KTy::F32,
            Num::I(_) => KTy::I32,
            Num::U(_) => KTy::U32,
            Num::B(_) => KTy::Bool,
        }
    }
}

/// The variables every kernel has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Var {
    Tid,
    GidX,
    GidY,
    LidX,
    LidY,
    Lane,
    PlaneSize,
}

impl Var {
    pub fn name(self) -> &'static str {
        match self {
            Var::Tid => "tid",
            Var::GidX => "gid_x",
            Var::GidY => "gid_y",
            Var::LidX => "lid_x",
            Var::LidY => "lid_y",
            Var::Lane => "lane_id",
            Var::PlaneSize => "sg_size",
        }
    }

    fn of(name: &str) -> Option<Var> {
        [Var::Tid, Var::GidX, Var::GidY, Var::LidX, Var::LidY, Var::Lane, Var::PlaneSize].into_iter().find(|v| v.name() == name)
    }
}

#[derive(Clone, Debug)]
pub struct KExpr {
    pub ty: KTy,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Num(Num),
    /// A constant of the program, by its place in `Kernels::consts`.
    Const(usize),
    Local(usize),
    Var(Var),
    Neg(Box<KExpr>),
    /// `!` of a `bool`, or of every bit of an integer.
    Not(Box<KExpr>),
    /// The amount of a shift is a `u32`.
    Bin(BinOp, Box<KExpr>, Box<KExpr>),
    Cast(Box<KExpr>),
    Len(usize),
    Load(usize, Box<KExpr>),
    /// `tile_get(t, y, x)`
    Tile(usize, Box<KExpr>, Box<KExpr>),
    /// `v.x`, `v.zyx`: the lane numbers.
    Lanes(Box<KExpr>, Vec<u8>),
    /// Of a struct `@diff` adds, or the size of a texture.
    Field(Box<KExpr>, String),
    /// A function of the runtime.
    Call(String, Vec<KExpr>),
    /// `plane_*`: every lane of a subgroup has to get there.
    Plane(String, Vec<KExpr>, Span),
    /// A `@gpu_helper`.
    Fn(String, Vec<KExpr>),
    /// What `@diff` adds. `true`: the parameter is a `usize` in Rust.
    Diff(String, Vec<(KExpr, bool)>),
    Select(Box<KExpr>, Box<KExpr>, Box<KExpr>),
    Buf(usize),
}

impl Kind {
    pub fn of(self, ty: KTy) -> KExpr {
        KExpr { ty, kind: self }
    }
}

impl KExpr {
    pub fn children(&self) -> Vec<&KExpr> {
        match &self.kind {
            Kind::Num(_) | Kind::Const(_) | Kind::Local(_) | Kind::Var(_) | Kind::Len(_) | Kind::Buf(_) => vec![],
            Kind::Neg(x) | Kind::Not(x) | Kind::Cast(x) | Kind::Load(_, x) | Kind::Lanes(x, _) | Kind::Field(x, _) => vec![x],
            Kind::Bin(_, x, y) | Kind::Tile(_, x, y) => vec![x, y],
            Kind::Select(x, y, z) => vec![x, y, z],
            Kind::Call(_, args) | Kind::Plane(_, args, _) | Kind::Fn(_, args) => args.iter().collect(),
            Kind::Diff(_, args) => args.iter().map(|(a, _)| a).collect(),
        }
    }

    /// Whether `f` holds for the expression or a part of it.
    pub fn any(&self, f: &dyn Fn(&KExpr) -> bool) -> bool {
        f(self) || self.children().iter().any(|x| x.any(f))
    }

    /// A shader compiler works this out itself, and refuses the shader if that fails.
    fn is_const(&self) -> bool {
        match &self.kind {
            Kind::Num(_) | Kind::Const(_) => true,
            Kind::Call(f, _) if f.starts_with("tex_") => false,
            Kind::Neg(_) | Kind::Not(_) | Kind::Cast(_) | Kind::Lanes(..) | Kind::Bin(..) | Kind::Select(..) | Kind::Call(..) => {
                self.children().iter().all(|x| x.is_const())
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Place {
    Local(usize, Option<u8>),
    Elem(usize, KExpr, Option<u8>),
    /// `tile_set(t, y, x, ..)`
    Tile(usize, KExpr, KExpr),
}

#[derive(Clone, Debug)]
pub enum S {
    Let(usize, KExpr),
    /// Every path that reads the variable sets it first.
    Later(usize),
    Set(Place, KExpr),
    If(KExpr, Vec<S>, Vec<S>),
    /// `end` keeps its value while the loop runs.
    For { var: usize, start: KExpr, end: KExpr, inclusive: bool, body: Vec<S> },
    /// `while { before; cond } { body }`
    While { before: Vec<S>, cond: KExpr, body: Vec<S> },
    Break,
    Continue,
    Return(Option<KExpr>),
    /// `sync_block()`
    Barrier(Span),
    Do(KExpr),
}

#[derive(Clone, Debug)]
pub struct Local {
    /// Not used for anything else in the function, and no word of WGSL or Rust.
    pub name: String,
    pub ty: KTy,
    /// It gets a second value.
    pub assigned: bool,
    /// A later statement may give it another value.
    changes: bool,
}

#[derive(Clone, Debug)]
pub enum BufKind {
    /// `wide`: of `usize`, which has more bits on the CPU.
    Slice { elem: KTy, writes: bool, wide: bool },
    /// A texture or a sampler.
    Handle { ty: TypeExpr, writes: bool },
    Shared { elem: KTy, len: u32 },
    Tile { elem: KTy, h: u32, w: u32 },
}

#[derive(Clone, Debug)]
pub struct Buf {
    pub name: String,
    pub source: String,
    pub kind: BufKind,
}

/// A parameter that is a number or a vector.
#[derive(Clone, Copy, Debug)]
pub struct Scalar {
    /// Its place in the signature.
    pub param: usize,
    pub local: usize,
    /// It is a `usize` in Rust.
    pub wide: bool,
}

/// For which places a kernel runs.
#[derive(Clone, Copy, Debug)]
pub enum Grid {
    /// `width` times `height`: the two parameters.
    Size(usize, usize),
    /// The elements of a slice.
    Elements(usize),
    One,
}

#[derive(Clone, Debug)]
pub struct KFn {
    pub name: String,
    pub is_kernel: bool,
    pub locals: Vec<Local>,
    pub scalars: Vec<Scalar>,
    pub bufs: Vec<Buf>,
    pub body: Vec<S>,
    pub size: (u32, Option<u32>),
    pub grid: Grid,
    pub ret: Option<KTy>,
    /// It has `@shared`, `@shared_tile`, `sync_block` or `plane_*`. No invocation of a workgroup may leave early then,
    /// since the others wait for it, and the CPU version runs whole workgroups too.
    pub in_groups: bool,
    pub uses_planes: bool,
    pub uses_diff: bool,
    /// The `@gpu_helper`s it calls.
    pub calls: Vec<String>,
    /// Per struct that `@diff` adds: a call that gives one, in Rust.
    pub zeros: HashMap<String, String>,
}

impl KFn {
    pub fn uses(&self, v: Var) -> bool {
        any_expr(&self.body, &|e| matches!(&e.kind, Kind::Var(w) if *w == v))
    }
}

pub struct Constant {
    pub name: String,
    pub ty: KTy,
    /// `None` for a vector.
    pub value: Option<Num>,
    /// It is a `usize` in Rust.
    pub wide: bool,
}

#[derive(Default)]
pub struct Kernels {
    pub consts: Vec<Constant>,
    /// In the order of the source.
    pub fns: Vec<KFn>,
    /// With the span of the function.
    pub diags: Vec<(Span, Diagnostic)>,
}

impl Kernels {
    pub fn get(&self, name: &str) -> Option<&KFn> {
        self.fns.iter().find(|f| f.name == name)
    }

    /// The `@gpu_helper`s that `from` reach, in the order of the source.
    pub fn reached(&self, from: &[&KFn]) -> Vec<&KFn> {
        let mut names: Vec<&str> = from.iter().flat_map(|f| f.calls.iter().map(|c| c.as_str())).collect();
        let mut at = 0;
        while at < names.len() {
            for c in self.get(names[at]).map_or(&[][..], |f| &f.calls) {
                if !names.contains(&c.as_str()) {
                    names.push(c);
                }
            }
            at += 1;
        }
        self.fns.iter().filter(|f| !f.is_kernel && names.contains(&f.name.as_str())).collect()
    }

    pub fn value(&self, e: &KExpr) -> Option<Num> {
        value(&self.consts, e)
    }
}

fn value(consts: &[Constant], e: &KExpr) -> Option<Num> {
    match &e.kind {
        Kind::Num(n) => Some(*n),
        Kind::Const(i) => consts[*i].value,
        _ => None,
    }
}

/// Every expression of the statements, also inside loops and branches.
pub fn any_expr(body: &[S], f: &dyn Fn(&KExpr) -> bool) -> bool {
    body.iter().any(|s| match s {
        S::Let(_, e) | S::Do(e) | S::Return(Some(e)) => e.any(f),
        S::Set(place, e) => {
            let at = match place {
                Place::Local(..) => false,
                Place::Elem(_, i, _) => i.any(f),
                Place::Tile(_, y, x) => y.any(f) || x.any(f),
            };
            at || e.any(f)
        }
        S::If(c, a, b) => c.any(f) || any_expr(a, f) || any_expr(b, f),
        S::For { start, end, body, .. } => start.any(f) || end.any(f) || any_expr(body, f),
        S::While { before, cond, body } => any_expr(before, f) || cond.any(f) || any_expr(body, f),
        S::Later(_) | S::Break | S::Continue | S::Return(None) | S::Barrier(_) => false,
    })
}

pub fn any_stmt(body: &[S], f: &dyn Fn(&S) -> bool) -> bool {
    body.iter().any(|s| {
        f(s) || match s {
            S::If(_, a, b) => any_stmt(a, f) || any_stmt(b, f),
            S::For { body, .. } => any_stmt(body, f),
            S::While { before, body, .. } => any_stmt(before, f) || any_stmt(body, f),
            _ => false,
        }
    })
}

/// The invocations of a workgroup wait for each other. `plane_*` is always the value of a `Let`.
pub fn has_barrier(body: &[S]) -> bool {
    any_stmt(body, &|s| matches!(s, S::Barrier(_) | S::Let(_, KExpr { kind: Kind::Plane(..), .. })))
}

/// Whether nothing after the statements runs. WGSL compilers refuse code there.
fn leaves(body: &[S]) -> bool {
    match body.last() {
        Some(S::Return(_) | S::Break | S::Continue) => true,
        Some(S::If(_, a, b)) => leaves(a) && leaves(b),
        _ => false,
    }
}

const WGSL_WORDS: &str = "alias break case const const_assert continue continuing default diagnostic discard else enable false fn for if \
let loop override requires return struct switch true var while NULL Self abstract active alignas alignof as asm asm_fragment async \
attribute auto await become cast catch class co_await co_return co_yield coherent column_major common compile compile_fragment concept \
const_cast consteval constexpr constinit crate debugger decltype delete demote demote_to_helper do dynamic_cast enum explicit export \
extends extern external fallthrough filter final finally friend from fxgroup get goto groupshared highp impl implements import inline \
instanceof interface layout lowp macro macro_rules match mediump meta mod module move mut mutable namespace new nil noexcept noinline \
nointerpolation non_coherent noncoherent noperspective null nullptr of operator package packoffset partition pass patch pixelfragment \
precise precision premerge priv protected pub public readonly ref regardless register reinterpret_cast require resource restrict self set \
shared sizeof smooth snorm static static_assert static_cast std subroutine super target template this thread_local throw trait try type \
typedef typeid typename typeof union unless unorm unsafe unsized use using varying virtual volatile wgsl where with writeonly yield";

/// What the generated shaders call or name. An item with one of these names would hide it.
const WGSL_NAMES: &str = "bool f16 f32 i32 u32 vec2 vec3 vec4 array atomic ptr sampler texture_2d texture_3d texture_storage_2d \
abs all any arrayLength atan2 ceil clamp cos countLeadingZeros countOneBits countTrailingZeros cross dot exp floor fract length log max \
min mix normalize pow reverseBits round select sin smoothstep sqrt tan trunc storageBarrier workgroupBarrier subgroupAdd subgroupAll \
subgroupAny subgroupBroadcast subgroupElect subgroupExclusiveAdd subgroupMax subgroupMin subgroupShuffle subgroupShuffleXor \
textureDimensions textureLoad textureSampleLevel textureStore Params params Dual dual \
storage uniform workgroup read write read_write rgba8unorm rgba8snorm rgba16float r32float rg32float rgba32float";

const RUST_WORDS: &str = "as async await box break const continue crate do dyn else enum extern false final fn for gen if impl in let loop \
macro match mod move mut override priv pub ref return self Self static struct super trait true try type typeof unsafe unsized use \
virtual where while yield Some None Ok Err";

fn has_word(words: &str, w: &str) -> bool {
    words.split_whitespace().any(|x| x == w)
}

/// Names the compiler makes itself, or that WGSL does not allow.
fn is_ours(name: &str) -> bool {
    let of_a_kernel = name.strip_prefix('k').and_then(|r| r.split_once('_')).is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    name == "_" || name.starts_with("__") || name.starts_with("smp_") || of_a_kernel
}

pub fn is_wgsl_name(name: &str) -> bool {
    has_word(WGSL_WORDS, name) || has_word(WGSL_NAMES, name) || is_ours(name)
}

/// What a shader calls a constant or a function of the program.
pub fn item_name(name: &str) -> String {
    if is_wgsl_name(name) { format!("u_{}", name) } else { name.to_string() }
}

/// The functions of the runtime that WGSL can do as well. Their parameters are in `builtins.rs`.
const FUNCTIONS: &str = "min_f32 max_f32 abs_f32 clamp_f32 floor_f32 ceil_f32 round_f32 trunc_f32 fract_f32 sqrt_f32 sin_f32 cos_f32 \
tan_f32 exp_f32 log_f32 pow_f32 atan2_f32 mix_f32 smoothstep_f32 min_i32 max_i32 clamp_i32 min_u32 max_u32 clamp_u32 vec2 vec3 vec4 \
vec2u vec3u scale_v2 scale_v3 scale_v4 dot2 dot3 dot4 len2 len3 norm2 norm3 cross3 mix_v3 clamp_v3 tex_sample_2d tex_sample_3d \
tex_load_2d tex_load_3d tex_load_storage_2d tex_store_2d tex_dims_2d tex_dims_3d plane_reduce_sum plane_reduce_min plane_reduce_max \
plane_prefix_sum plane_shuffle plane_shuffle_xor plane_broadcast plane_any plane_all plane_elect";

/// Tensor cores and the like. No shader has them, so such a kernel is left out of WGSL.
const TIER3: [&str; 4] = ["tile_mma", "ptx_inline", "mbarrier_wait", "tma_load"];

pub fn needs_tier3(f: &FnDecl) -> bool {
    TIER3.iter().any(|n| block_calls(&f.body, n))
}

pub fn is_gpu_helper(f: &FnDecl) -> bool {
    !f.sig.is_gpu && f.sig.attrs.iter().any(|a| a.name == "gpu_helper" || a.name == "diff")
}

/// Types of the parameters and of the result, as in `fn clamp_f32(x: f32, lo: f32, hi: f32) f32`.
fn runtime_sig(name: &str) -> Option<(Vec<&'static str>, &'static str)> {
    let rows = builtins::FUNCTIONS.iter().flat_map(|g| g.rows.iter());
    let row = rows.filter_map(|r| r.strip_prefix("fn ")?.strip_prefix(name)?.strip_prefix('(')).next()?;
    let (params, ret) = row.split_once(')')?;
    Some((params.split(", ").filter_map(|p| Some(p.split_once(": ")?.1)).collect(), ret.trim()))
}

struct World<'a> {
    prog: &'a Program,
    fns: HashMap<&'a str, &'a FnDecl>,
    consts: Vec<Constant>,
    /// Names of the items and of the runtime: no local gets one.
    items: HashSet<String>,
}

pub fn lower_kernels(prog: &Program, types: &TypeInfo) -> Kernels {
    let fns: HashMap<&str, &FnDecl> =
        prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some((f.sig.name.as_str(), f)) } else { None }).collect();
    let on_gpu = |f: &&FnDecl| f.sig.is_gpu || is_gpu_helper(f);
    if !fns.values().any(|f| on_gpu(f)) {
        return Kernels::default();
    }
    let mut w = World { prog, fns, consts: Vec::new(), items: HashSet::new() };
    for item in &prog.items {
        match item {
            Item::Const(c) => {
                // GPU011 reports the others.
                if let Some(ty) = KTy::written(&c.ty).filter(|_| wgsl_const(c).is_some()) {
                    w.consts.push(Constant { name: c.name.clone(), value: const_value(&c.value, &ty), ty, wide: is_wide(&c.ty) });
                }
                w.items.insert(c.name.clone());
            }
            Item::Fn(f) => w.items.extend(["", "d_", "grad_"].map(|p| format!("{}{}", p, f.sig.name))),
            Item::Struct(StructDecl { name, .. }) | Item::Enum(EnumDecl { name, .. }) => drop(w.items.insert(name.clone())),
            _ => {}
        }
    }
    let rows = builtins::FUNCTIONS.iter().flat_map(|g| g.rows.iter());
    w.items.extend(rows.filter_map(|r| r.strip_prefix("fn ")?.split(['(', '[']).next()).map(String::from));
    w.items.extend(builtins::AUTODIFF.iter().chain(builtins::GPU_VARS).map(|n| n.to_string()));

    let mut out = Kernels::default();
    for item in &prog.items {
        let Item::Fn(f) = item else { continue };
        if !on_gpu(&f) || types.with_errors.contains(&f.sig.name) || (f.sig.is_gpu && needs_tier3(f)) {
            continue;
        }
        let (k, diags) = Lower::new(&w, f, types.types.get(&f.sig.name)).function();
        if diags.is_empty() {
            out.fns.push(k);
        }
        out.diags.extend(diags.into_iter().map(|d| (f.span, d)));
    }
    recursion(&w, &mut out);
    out.consts = w.consts;
    out
}

/// WGSL has none, not even through another function.
fn recursion(w: &World, k: &mut Kernels) {
    let around = k.fns.iter().filter(|f| k.reached(&[f]).iter().any(|r| r.name == f.name));
    let diags: Vec<(Span, Diagnostic)> = around
        .filter_map(|f| {
            let of = w.fns.get(f.name.as_str())?;
            let msg = format!("`{}` calls itself, which GPU code cannot do", f.name);
            Some((of.span, Diagnostic::error(NOT_FOR_GPU, msg, of.sig.span, "write a loop instead")))
        })
        .collect();
    k.diags.extend(diags);
}

/// A `usize`: it has more bits on the CPU.
fn is_wide(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::Named(n, _) if n == "usize" || n == "Index")
}

fn const_value(e: &Expr, ty: &KTy) -> Option<Num> {
    let (minus, e) = match &e.kind {
        ExprKind::Unary(UnOp::Neg, x) => (true, &**x),
        _ => (false, e),
    };
    Some(match (&e.kind, ty) {
        (ExprKind::Int(v), KTy::I32) => Num::I(i32::try_from(if minus { -v } else { *v }).ok()?),
        (ExprKind::Int(v), KTy::U32) => Num::U(u32::try_from(*v).ok()?),
        (ExprKind::Float(v), KTy::F32) => Num::F(if minus { -(*v as f32) } else { *v as f32 }),
        (ExprKind::Bool(b), KTy::Bool) => Num::B(*b),
        _ => return None,
    })
}

fn fold(op: BinOp, a: Num, b: Num) -> Option<Num> {
    macro_rules! ints {
        ($of:path, $a:expr, $b:expr) => {
            match op {
                BinOp::Add => $of($a.wrapping_add($b)),
                BinOp::Sub => $of($a.wrapping_sub($b)),
                BinOp::Mul => $of($a.wrapping_mul($b)),
                BinOp::Div => $of(if $b == 0 { $a } else { $a.wrapping_div($b) }),
                BinOp::Mod => $of(if $b == 0 { 0 } else { $a.wrapping_rem($b) }),
                BinOp::BitAnd => $of($a & $b),
                BinOp::BitOr => $of($a | $b),
                BinOp::BitXor => $of($a ^ $b),
                BinOp::Shl => $of($a.wrapping_shl($b as u32)),
                BinOp::Shr => $of($a.wrapping_shr($b as u32)),
                _ => Num::B(compare(op, $a.partial_cmp(&$b))?),
            }
        };
    }
    Some(match (a, b) {
        (Num::I(a), Num::I(b)) => ints!(Num::I, a, b),
        (Num::U(a), Num::U(b)) => ints!(Num::U, a, b),
        (Num::I(a), Num::U(k)) if op.is_shift() => Num::I(if op == BinOp::Shl { a.wrapping_shl(k) } else { a.wrapping_shr(k) }),
        (Num::F(a), Num::F(b)) => match op {
            BinOp::Add => Num::F(a + b),
            BinOp::Sub => Num::F(a - b),
            BinOp::Mul => Num::F(a * b),
            BinOp::Div => Num::F(a / b),
            BinOp::Mod => Num::F(a % b),
            _ => Num::B(compare(op, a.partial_cmp(&b))?),
        },
        (Num::B(a), Num::B(b)) => Num::B(match op {
            BinOp::And | BinOp::BitAnd => a && b,
            BinOp::Or | BinOp::BitOr => a || b,
            BinOp::Ne | BinOp::BitXor => a != b,
            BinOp::Eq => a == b,
            _ => return None,
        }),
        _ => return None,
    })
    .filter(|n| !matches!(n, Num::F(x) if !x.is_finite()))
}

fn compare(op: BinOp, order: Option<std::cmp::Ordering>) -> Option<bool> {
    Some(match op {
        BinOp::Eq => order.is_some_and(|o| o.is_eq()),
        BinOp::Ne => order.is_none_or(|o| o.is_ne()),
        BinOp::Lt => order.is_some_and(|o| o.is_lt()),
        BinOp::Le => order.is_some_and(|o| o.is_le()),
        BinOp::Gt => order.is_some_and(|o| o.is_gt()),
        BinOp::Ge => order.is_some_and(|o| o.is_ge()),
        _ => return None,
    })
}

fn fold_cast(x: Num, to: &KTy) -> Option<Num> {
    Some(match (x, to) {
        (Num::F(v), KTy::I32) => Num::I(v as i32),
        (Num::F(v), KTy::U32) => Num::U(v as u32),
        (Num::I(v), KTy::F32) => Num::F(v as f32),
        (Num::I(v), KTy::U32) => Num::U(v as u32),
        (Num::U(v), KTy::F32) => Num::F(v as f32),
        (Num::U(v), KTy::I32) => Num::I(v as i32),
        (Num::B(v), KTy::I32) => Num::I(v as i32),
        (Num::B(v), KTy::U32) => Num::U(v as u32),
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum Named {
    Local(usize),
    Buf(usize),
    /// Its value has an error, which is reported already.
    Broken,
}

/// What an expression or a block gives.
enum Val {
    /// The code after it does not run.
    Leaves,
    Nothing,
    Is(KExpr),
}

/// The error is in `diags`.
struct Reported;
type R<T> = Result<T, Reported>;

struct Lower<'a> {
    w: &'a World<'a>,
    f: &'a FnDecl,
    types: Option<&'a HashMap<(usize, usize), Ty>>,
    k: KFn,
    scopes: Vec<HashMap<String, Named>>,
    taken: HashSet<String>,
    /// The statements before the one that is being written.
    out: Vec<S>,
    /// The locals that are a fixed number: `let k = 9;`.
    fixed: HashMap<usize, Num>,
    diags: Vec<Diagnostic>,
    said_no_grid: bool,
}

impl<'a> Lower<'a> {
    fn new(w: &'a World<'a>, f: &'a FnDecl, types: Option<&'a HashMap<(usize, usize), Ty>>) -> Self {
        let k = KFn {
            name: f.sig.name.clone(),
            is_kernel: f.sig.is_gpu,
            locals: Vec::new(),
            scalars: Vec::new(),
            bufs: Vec::new(),
            body: Vec::new(),
            size: (64, None),
            grid: Grid::One,
            ret: None,
            in_groups: false,
            uses_planes: false,
            uses_diff: false,
            calls: Vec::new(),
            zeros: HashMap::new(),
        };
        let scopes = vec![HashMap::new()];
        Lower { w, f, types, k, scopes, taken: HashSet::new(), out: Vec::new(), fixed: HashMap::new(), diags: Vec::new(), said_no_grid: false }
    }

    fn report<T>(&mut self, code: &str, msg: String, span: Span, hint: impl Into<String>) -> R<T> {
        self.diags.push(Diagnostic::error(code, msg, span, hint));
        Err(Reported)
    }

    fn no<T>(&mut self, span: Span, what: impl std::fmt::Display, hint: impl Into<String>) -> R<T> {
        let msg = format!("`{}` uses {}, which GPU code does not have", self.f.sig.name, what);
        self.report(NOT_FOR_GPU, msg, span, hint)
    }

    fn mismatch<T>(&mut self, span: Span, want: &KTy, found: &KTy) -> R<T> {
        let hint = match want {
            KTy::F32 | KTy::I32 | KTy::U32 => format!("GPU code converts nothing by itself: write `x as {}` for a number", want),
            _ => format!("give a `{}` here", want),
        };
        self.report(MISMATCH, format!("expected `{}`, found `{}`", want, found), span, hint)
    }

    fn unique(&mut self, want: &str) -> String {
        // `k0` too: with a number behind it, it is a name like `k0_1`, of the compiler.
        let base = if is_ours(&format!("{}_", want)) { format!("v{}", want) } else { want.to_string() };
        let taken = |n: &str| self.taken.contains(n) || self.w.items.contains(n) || is_wgsl_name(n) || has_word(RUST_WORDS, n);
        let mut name = base.clone();
        let mut i = 0;
        while taken(&name) {
            i += 1;
            name = format!("{}_{}", base, i);
        }
        self.taken.insert(name.clone());
        name
    }

    fn local(&mut self, name: &str, ty: KTy, changes: bool) -> usize {
        let name = self.unique(name);
        self.k.locals.push(Local { name, ty, assigned: false, changes });
        self.k.locals.len() - 1
    }

    fn read(&self, i: usize) -> KExpr {
        Kind::Local(i).of(self.k.locals[i].ty.clone())
    }

    /// Keeps a value in a variable of its own.
    fn spill(&mut self, e: KExpr) -> KExpr {
        let t = self.local("tmp", e.ty.clone(), false);
        self.out.push(S::Let(t, e));
        self.read(t)
    }

    fn bind(&mut self, name: &str, what: Named) {
        self.scopes.last_mut().expect("the function has a scope").insert(name.to_string(), what);
    }

    fn capture<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> (Vec<S>, T) {
        let outer = std::mem::take(&mut self.out);
        let r = f(self);
        (std::mem::replace(&mut self.out, outer), r)
    }

    /// No statement can change what it gives.
    fn steady(&self, e: &KExpr) -> bool {
        let here = match &e.kind {
            Kind::Local(i) => !self.k.locals[*i].changes,
            Kind::Load(b, _) => matches!(self.k.bufs[*b].kind, BufKind::Slice { writes: false, .. }),
            Kind::Tile(..) => false,
            Kind::Call(f, _) => !f.starts_with("tex_"),
            _ => true,
        };
        here && e.children().iter().all(|x| self.steady(x))
    }

    // -----------------------------------------------------------------------------------------
    // The signature

    fn function(mut self) -> (KFn, Vec<Diagnostic>) {
        let sig = &self.f.sig;
        if let Some(tp) = sig.type_params.first() {
            let _ = self.no::<()>(tp.span, format!("the type parameter `{}`", tp.name), "write the function once for each type");
            return (self.k, self.diags);
        }
        if sig.is_gpu {
            self.kernel_signature();
        }
        for (i, p) in sig.params.iter().enumerate() {
            self.param(i, p);
        }
        if sig.is_gpu {
            self.shared_memory();
            self.grid();
        } else if sig.ret != TypeExpr::Void {
            self.k.ret = KTy::written(&sig.ret);
            if self.k.ret.is_none() {
                let _ = self.no::<()>(sig.span, format!("the type `{}`", sig.ret.format()), "return a number, a `bool` or a vector");
            }
        }
        match (self.block(&self.f.body), self.k.ret.clone()) {
            (Val::Is(e), Some(ret)) => {
                if e.ty != ret {
                    let _ = self.mismatch::<()>(self.f.body.span, &ret, &e.ty);
                }
                self.out.push(S::Return(Some(e)));
            }
            (Val::Is(e), None) => self.run(e),
            _ => {}
        }
        self.k.body = std::mem::take(&mut self.out);
        let planes = any_expr(&self.k.body, &|e| matches!(e.kind, Kind::Plane(..)));
        self.k.uses_planes = planes || self.k.uses(Var::Lane) || self.k.uses(Var::PlaneSize);
        self.k.in_groups |= has_barrier(&self.k.body) || self.k.uses_planes;
        if self.k.is_kernel && self.diags.is_empty() {
            self.diags = Flow::uneven(&self.k);
        }
        (self.k, self.diags)
    }

    fn kernel_signature(&mut self) {
        let sig = &self.f.sig;
        if sig.ret != TypeExpr::Void {
            let _ = self.no::<()>(sig.span, "a return value of a kernel", "write the result into a `mut` slice");
        }
        // A kernel keeps its name, by which the host finds it. `name_is_in_the_way` looks at the other names of WGSL.
        if has_word(WGSL_WORDS, &sig.name) || is_ours(&sig.name) {
            let msg = format!("the name of the kernel `{}` is taken in WGSL", sig.name);
            let _ = self.report::<()>(NOT_FOR_GPU, msg, sig.span, format!("call it `{}_kernel`", sig.name.trim_start_matches('_')));
        }
        if let Some(a) = sig.attrs.iter().find(|a| a.name == "workgroup") {
            let size = |i: usize| a.args.get(i).and_then(|n| n.value.parse().ok());
            self.k.size = (size(0).unwrap_or(64), size(1));
            if a.args.len() > 2 {
                let _ = self.no::<()>(a.span, "a third size in `@workgroup`", "write one size or two");
            }
        }
    }

    fn param(&mut self, i: usize, p: &Param) {
        let writes = matches!(p.mode, ParamMode::Mut | ParamMode::Out);
        // One error for a wrong parameter, and none where it is used.
        self.bind(&p.name, Named::Broken);
        let kind = match &p.ty {
            TypeExpr::Slice(t) if self.k.is_kernel => match KTy::written(t) {
                Some(KTy::Bool) => return drop(self.no::<()>(p.span, "a buffer of `bool`", "use a `[]u32` with 0 and 1")),
                Some(elem) => BufKind::Slice { elem, writes, wide: is_wide(t) },
                None => return self.wrong_param(p),
            },
            TypeExpr::Named(n, args) if self.k.is_kernel && matches!(n.as_str(), "Tex2D" | "Tex3D" | "Sampler" | "StorageTex2D") => {
                if n.starts_with("Tex") && args.iter().any(|t| KTy::written(t) != Some(KTy::F32)) {
                    return drop(self.no::<()>(p.span, format!("`{}`", p.ty.format()), format!("a texture gives `f32`: write `{}`", n)));
                }
                if n == "StorageTex2D" && !storage_format_fits(args) {
                    let hint = "write `StorageTex2D[rgba8unorm, write]`; `rgba8snorm`, `rgba16float`, `r32float`, `rg32float` and `rgba32float` fit too";
                    return drop(self.no::<()>(p.span, format!("`{}` with a `Vec4`", p.ty.format()), hint));
                }
                BufKind::Handle { ty: p.ty.clone(), writes }
            }
            t => {
                let Some(ty) = KTy::written(t) else { return self.wrong_param(p) };
                if writes {
                    let hint = if self.k.is_kernel { "write the result into a `mut` slice" } else { "return the new value" };
                    return drop(self.no::<()>(p.span, format!("the `{}` number `{}`", p.mode.as_kw(), p.name), hint));
                }
                let mut local = self.local(&p.name, ty.clone(), false);
                self.k.scalars.push(Scalar { param: i, local, wide: is_wide(t) });
                if p.mode == ParamMode::Move {
                    // Every invocation starts with the value of the caller.
                    let own = self.local(&p.name, ty, true);
                    self.out.push(S::Let(own, self.read(local)));
                    local = own;
                }
                return self.bind(&p.name, Named::Local(local));
            }
        };
        let name = self.unique(&p.name);
        self.k.bufs.push(Buf { name, source: p.name.clone(), kind });
        self.bind(&p.name, Named::Buf(self.k.bufs.len() - 1));
    }

    fn wrong_param(&mut self, p: &Param) {
        let hint = if self.k.is_kernel {
            "a kernel takes slices, numbers, vectors (`Vec2`), textures and a `Sampler`; make a slice for every field of a struct"
        } else {
            "a `@gpu_helper` takes numbers, `bool` and vectors (`Vec2`): read the buffer in the kernel and pass the value"
        };
        let _ = self.no::<()>(p.span, format!("the type `{}` for `{}`", p.ty.format(), p.name), hint);
    }

    fn shared_memory(&mut self) {
        for a in self.f.sig.attrs.iter().filter(|a| a.name == "shared" || a.name == "shared_tile") {
            // GPU010 reports a size that is not a number.
            let sizes: Option<Vec<u32>> = a.args.get(2..).unwrap_or(&[]).iter().map(|n| n.value.parse().ok()).collect();
            let (Some(name), Some(ty), Some(sizes)) = (a.args.first(), a.args.get(1), sizes) else { continue };
            let Some(elem) = KTy::named(&ty.value) else {
                let hint = "shared memory holds `f32`, `i32`, `u32`, `bool` or vectors";
                let _ = self.no::<()>(a.span, format!("the type `{}` in `@{}`", ty.value, a.name), hint);
                continue;
            };
            let kind = match (a.name.as_str(), &sizes[..]) {
                ("shared", [len, ..]) => BufKind::Shared { elem, len: *len },
                ("shared_tile", [h, w, ..]) => BufKind::Tile { elem, h: *h, w: *w },
                _ => continue,
            };
            self.k.in_groups = true;
            let safe = self.unique(&name.value);
            self.k.bufs.push(Buf { name: safe, source: name.value.clone(), kind });
            self.bind(&name.value, Named::Buf(self.k.bufs.len() - 1));
        }
    }

    fn grid(&mut self) {
        let size = |n: &str| {
            let at = self.f.sig.params.iter().position(|p| p.name == n)?;
            self.k.scalars.iter().find(|s| s.param == at && self.k.locals[s.local].ty == KTy::U32).map(|s| s.local)
        };
        if let (Some(w), Some(h), Some(_)) = (size("width"), size("height"), self.k.size.1) {
            self.k.grid = Grid::Size(w, h);
            return;
        }
        let slice = |only_mut: bool| self.k.bufs.iter().position(|b| matches!(b.kind, BufKind::Slice { writes, .. } if writes || !only_mut));
        if let Some(b) = slice(true).or_else(|| slice(false)) {
            self.k.grid = Grid::Elements(b);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Statements

    /// The statements go into `out`. Names are unique in the function, so a block needs no braces of its own.
    fn block(&mut self, b: &Block) -> Val {
        self.scopes.push(HashMap::new());
        let v = self.block_inside(b);
        self.scopes.pop();
        v
    }

    fn block_inside(&mut self, b: &Block) -> Val {
        for (i, st) in b.stmts.iter().enumerate() {
            // Rust reads an `if` at the end of a block as its value.
            if let (Stmt::If { cond, then_blk, else_blk: Some(e), .. }, true) = (st, b.tail.is_none() && i + 1 == b.stmts.len()) {
                return self.if_value(cond, then_blk, e).unwrap_or(Val::Nothing);
            }
            let _ = self.stmt(st);
            if leaves(&self.out) {
                return Val::Leaves;
            }
        }
        match &b.tail {
            Some(t) => self.value(t).unwrap_or(Val::Nothing),
            None => Val::Nothing,
        }
    }

    fn body(&mut self, b: &Block) -> Vec<S> {
        self.capture(|s| s.block_without_value(b)).0
    }

    fn block_without_value(&mut self, b: &Block) {
        if let Val::Is(e) = self.block(b) {
            self.run(e);
        }
    }

    /// An expression whose value nobody wants.
    fn run(&mut self, e: KExpr) {
        if !e.is_const() && !matches!(e.kind, Kind::Local(_) | Kind::Var(_)) {
            self.out.push(S::Do(e));
        }
    }

    fn stmt(&mut self, st: &Stmt) -> R<()> {
        match st {
            Stmt::Const(c) => {
                let v = self.expr(&c.value).and_then(|v| match KTy::written(&c.ty) {
                    Some(want) if want != v.ty => self.mismatch(c.value.span, &want, &v.ty),
                    None => self.no(c.value.span, format!("the type `{}`", c.ty.format()), "use numbers, `bool` and vectors (`Vec2`)"),
                    Some(_) => Ok(v),
                });
                match v {
                    Ok(v) => {
                        let l = self.local(&c.name, v.ty.clone(), false);
                        if let Some(n) = self.number(&v) {
                            self.fixed.insert(l, n);
                        }
                        self.out.push(S::Let(l, v));
                        self.bind(&c.name, Named::Local(l));
                    }
                    Err(e) => {
                        self.bind(&c.name, Named::Broken);
                        return Err(e);
                    }
                }
            }
            Stmt::Let { is_ghost: true, .. } | Stmt::GhostBlock { .. } => {}
            Stmt::Let { is_mut, name, ty, value, .. } => {
                let before = self.out.len();
                let v = self.expr(value).and_then(|v| match ty {
                    Some(t) if KTy::written(t).as_ref() != Some(&v.ty) => {
                        let Some(want) = KTy::written(t) else {
                            return self.no(value.span, format!("the type `{}`", t.format()), "use numbers, `bool` and vectors (`Vec2`)");
                        };
                        self.mismatch(value.span, &want, &v.ty)
                    }
                    _ if v.ty == KTy::Place => self.no(value.span, "a second name for a buffer", "use the parameter itself"),
                    _ => Ok(v),
                });
                match v {
                    Ok(v) if name == "_" => self.run(v),
                    Ok(mut v) => {
                        // `let s = plane_any(p);` needs no second name. In `let t = s;` the first one stays.
                        let is_v = |s: &mut S| matches!((s, &v.kind), (S::Let(t, KExpr { kind: Kind::Plane(..), .. }), Kind::Local(u)) if t == u);
                        let last = if self.out.len() > before { self.out.pop_if(is_v) } else { None };
                        if let Some(S::Let(_, plane)) = last {
                            v = plane;
                        }
                        let l = self.local(name, v.ty.clone(), *is_mut);
                        if let Some(n) = self.number(&v).filter(|_| !is_mut) {
                            self.fixed.insert(l, n);
                        }
                        self.out.push(S::Let(l, v));
                        self.bind(name, Named::Local(l));
                    }
                    Err(e) => {
                        self.bind(name, Named::Broken);
                        return Err(e);
                    }
                }
            }
            Stmt::Assign { target, op, value, .. } => self.assign(target, *op, value)?,
            Stmt::If { cond, then_blk, else_blk, .. } => {
                let c = self.condition(cond)?;
                let a = self.body(then_blk);
                let b = else_blk.as_ref().map(|b| self.body(b)).unwrap_or_default();
                self.out.push(S::If(c, a, b));
            }
            Stmt::While { cond, body, .. } => {
                let (before, c) = self.capture(|s| s.condition(cond));
                let body = self.body(body);
                self.out.push(S::While { before, cond: c?, body });
            }
            Stmt::ForRange { lanes: Some(at), .. } => return self.no(*at, "`@lanes`", "write the loop without it"),
            Stmt::ForRange { var, start, end, inclusive, body, .. } => {
                let mut ends = self.operands(&[start, end])?;
                let (Some(mut to), Some(from)) = (ends.pop(), ends.pop()) else { return Ok(()) };
                if from.ty != to.ty || !from.ty.is_int() {
                    return self.mismatch(end.span, if from.ty.is_int() { &from.ty } else { &KTy::U32 }, &to.ty);
                }
                if !self.steady(&to) || !matches!(to.kind, Kind::Num(_) | Kind::Const(_) | Kind::Local(_) | Kind::Len(_)) {
                    to = self.spill(to);
                }
                self.scopes.push(HashMap::new());
                let l = self.local(if var == "_" { "i" } else { var }, from.ty.clone(), false);
                self.bind(var, Named::Local(l));
                let body = self.body(body);
                self.scopes.pop();
                self.out.push(S::For { var: l, start: from, end: to, inclusive: *inclusive, body });
            }
            Stmt::Ret { value: None, .. } => self.out.push(S::Return(None)),
            Stmt::Ret { value: Some(e), .. } => match (self.value(e)?, self.k.ret.clone()) {
                (Val::Is(v), Some(ret)) => {
                    if v.ty != ret {
                        return self.mismatch(e.span, &ret, &v.ty);
                    }
                    self.out.push(S::Return(Some(v)));
                }
                (Val::Is(v), None) => {
                    self.run(v);
                    self.out.push(S::Return(None));
                }
                (Val::Nothing, _) => self.out.push(S::Return(None)),
                (Val::Leaves, _) => {}
            },
            Stmt::Break(_) => self.out.push(S::Break),
            Stmt::Cont(_) => self.out.push(S::Continue),
            Stmt::Expr(e) => {
                if let Val::Is(v) = self.value(e)? {
                    self.run(v);
                }
            }
        }
        Ok(())
    }

    fn condition(&mut self, e: &Expr) -> R<KExpr> {
        let c = self.expr(e)?;
        if c.ty == KTy::Bool { Ok(c) } else { self.mismatch(e.span, &KTy::Bool, &c.ty) }
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr) -> R<()> {
        let (mut place, lanes) = self.place(target)?;
        let mark = self.out.len();
        let mut v = self.expr(value)?;
        // The place is worked out once, and before the value.
        if let Place::Elem(_, i, _) = &mut place {
            let atom = matches!(i.kind, Kind::Num(_) | Kind::Const(_) | Kind::Var(_) | Kind::Local(_));
            let twice = (op != AssignOp::Set || lanes.len() > 1) && !atom;
            if twice || (self.out.len() > mark && !self.steady(i)) {
                let t = self.local("at", i.ty.clone(), false);
                let index = std::mem::replace(i, self.read(t));
                self.out.insert(mark, S::Let(t, index));
            }
        }
        if let Some(op) = op.bin() {
            let old = self.old_value(&place, &lanes);
            v = self.bin(op, old, v, value.span)?;
        }
        let want = self.old_value(&place, &lanes).ty;
        if v.ty != want {
            return self.mismatch(value.span, &want, &v.ty);
        }
        if let Place::Local(l, _) = place {
            self.k.locals[l].assigned = true;
        }
        if lanes.is_empty() {
            self.out.push(S::Set(place, v));
            return Ok(());
        }
        // WGSL sets one lane at a time.
        let v = if lanes.len() > 1 && !matches!(v.kind, Kind::Local(l) if !self.k.locals[l].changes) { self.spill(v) } else { v };
        for (i, lane) in lanes.iter().enumerate() {
            let one = if lanes.len() == 1 { v.clone() } else { Kind::Lanes(Box::new(v.clone()), vec![i as u8]).of(KTy::F32) };
            let at = match &place {
                Place::Local(l, _) => Place::Local(*l, Some(*lane)),
                Place::Elem(b, i, _) => Place::Elem(*b, i.clone(), Some(*lane)),
                Place::Tile(..) => unreachable!("a tile has `tile_set`"),
            };
            self.out.push(S::Set(at, one));
        }
        Ok(())
    }

    fn old_value(&self, place: &Place, lanes: &[u8]) -> KExpr {
        let whole = match place {
            Place::Local(l, _) => self.read(*l),
            Place::Elem(b, i, _) => Kind::Load(*b, Box::new(i.clone())).of(self.elem(*b)),
            Place::Tile(b, y, x) => Kind::Tile(*b, Box::new(y.clone()), Box::new(x.clone())).of(self.elem(*b)),
        };
        match lanes.len() {
            0 => whole,
            n => Kind::Lanes(Box::new(whole), lanes.to_vec()).of(if n == 1 { KTy::F32 } else { KTy::Vec(n as u8) }),
        }
    }

    fn elem(&self, b: usize) -> KTy {
        match &self.k.bufs[b].kind {
            BufKind::Slice { elem, .. } | BufKind::Shared { elem, .. } | BufKind::Tile { elem, .. } => elem.clone(),
            BufKind::Handle { .. } => KTy::Place,
        }
    }

    /// Where an assignment goes, and which lanes of it if not all.
    fn place(&mut self, e: &Expr) -> R<(Place, Vec<u8>)> {
        match &e.kind {
            ExprKind::Ident(n) => match self.lookup(n) {
                Some(Named::Local(l)) if self.k.locals[l].changes => Ok((Place::Local(l, None), vec![])),
                Some(Named::Broken) => Err(Reported),
                Some(Named::Local(_)) => self.report("OWN003", format!("cannot change `{}`", n), e.span, format!("write `let mut {} = ..`", n)),
                _ => self.no(e.span, format!("a new value for `{}`", n), "assign to a variable of the kernel, or to an element of a `mut` slice"),
            },
            ExprKind::Field(base, name) => {
                let (place, lanes) = self.place(base)?;
                let ty = self.old_value(&place, &lanes).ty;
                let Some(new) = lane_numbers(&ty, name).filter(|_| lanes.is_empty() && matches!(ty, KTy::Vec(_))) else {
                    return self.no(e.span, format!("a new value for `.{}`", name), "assign to a lane, as in `v.x = 1.0` or `v.xy = vec2(1.0, 2.0)`");
                };
                if (1..new.len()).any(|i| new[..i].contains(&new[i])) {
                    return self.no(e.span, format!("two values for one lane in `.{}`", name), "name every lane once");
                }
                Ok((place, new))
            }
            ExprKind::Index(base, at) => {
                let (b, i) = self.element(base, at)?;
                if let BufKind::Slice { writes: false, .. } = self.k.bufs[b].kind {
                    let n = self.k.bufs[b].source.clone();
                    return self.report("OWN003", format!("cannot write into `{}`", n), e.span, format!("make the parameter `mut {}: ..`", n));
                }
                Ok((Place::Elem(b, i, None), vec![]))
            }
            _ => self.no(e.span, "an assignment to this", "assign to a variable of the kernel, or to an element of a `mut` slice"),
        }
    }

    fn element(&mut self, base: &Expr, at: &Expr) -> R<(usize, KExpr)> {
        let b = match self.expr(base)?.kind {
            Kind::Buf(b) if matches!(self.k.bufs[b].kind, BufKind::Slice { .. } | BufKind::Shared { .. }) => b,
            Kind::Buf(b) if matches!(self.k.bufs[b].kind, BufKind::Tile { .. }) => {
                return self.no(base.span, "`[..]` on a `@shared_tile`", "write `tile_get(tile, y, x)` and `tile_set(tile, y, x, value)`");
            }
            _ => return self.no(base.span, "`[..]` on this", "index a slice parameter or a `@shared` array"),
        };
        let i = self.index(at)?;
        if let BufKind::Shared { len, .. } = self.k.bufs[b].kind {
            self.below(&i, len, at.span)?;
        }
        Ok((b, i))
    }

    fn index(&mut self, at: &Expr) -> R<KExpr> {
        let i = self.expr(at)?;
        if !i.ty.is_int() {
            return self.report(BAD_OPERAND, format!("an index must be an integer, found `{}`", i.ty), at.span, "the index counts elements from 0");
        }
        match self.number(&i) {
            // A shader compiler refuses it, wherever it stands.
            Some(Num::I(v)) if v < 0 => self.report("BND001", format!("index {} is out of range", v), at.span, "the first element is 0"),
            _ => Ok(i),
        }
    }

    fn number(&self, e: &KExpr) -> Option<Num> {
        if let Kind::Local(l) = e.kind { self.fixed.get(&l).copied() } else { value(&self.w.consts, e) }
    }

    /// A shader compiler refuses a fixed index that is out of range.
    fn below(&mut self, i: &KExpr, len: u32, span: Span) -> R<()> {
        let at = match self.number(i) {
            Some(Num::I(v)) => i64::from(v),
            Some(Num::U(v)) => i64::from(v),
            _ => return Ok(()),
        };
        if (0..i64::from(len)).contains(&at) { Ok(()) } else { self.report("BND001", format!("index {} is out of range", at), span, format!("there are {} elements: write 0 to {}", len, len - 1)) }
    }

    // -----------------------------------------------------------------------------------------
    // Expressions

    fn lookup(&self, name: &str) -> Option<Named> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).copied()
    }

    fn type_at(&self, e: &Expr) -> Option<&'a Ty> {
        self.types?.get(&(e.span.start, e.span.end))
    }

    /// In the order they are written, also if one of them needs statements of its own.
    fn operands(&mut self, es: &[&Expr]) -> R<Vec<KExpr>> {
        let mut vs: Vec<KExpr> = Vec::new();
        for e in es {
            let mut mark = self.out.len();
            let v = self.expr(e)?;
            if self.out.len() > mark {
                for earlier in &mut vs {
                    if !self.steady(earlier) {
                        let t = self.local("tmp", earlier.ty.clone(), false);
                        let was = std::mem::replace(earlier, self.read(t));
                        self.out.insert(mark, S::Let(t, was));
                        mark += 1;
                    }
                }
            }
            vs.push(v);
        }
        Ok(vs)
    }

    fn pair(&mut self, a: &Expr, b: &Expr) -> R<(KExpr, KExpr)> {
        let mut vs = self.operands(&[a, b])?;
        let b = vs.pop().ok_or(Reported)?;
        Ok((vs.pop().ok_or(Reported)?, b))
    }

    fn expr(&mut self, e: &Expr) -> R<KExpr> {
        match self.value(e)? {
            Val::Is(v) => Ok(v),
            Val::Leaves => Err(Reported),
            Val::Nothing => self.no(e.span, "the value of code that gives none", "put the statement on a line of its own"),
        }
    }

    fn value(&mut self, e: &Expr) -> R<Val> {
        Ok(Val::Is(match &e.kind {
            ExprKind::Int(v) => self.integer(e, *v)?,
            ExprKind::Float(v) => self.float(e, *v)?,
            ExprKind::Bool(b) => Kind::Num(Num::B(*b)).of(KTy::Bool),
            ExprKind::Ident(n) => self.name(e, n)?,
            ExprKind::Unary(UnOp::Neg, x) if matches!(x.kind, ExprKind::Int(_) | ExprKind::Float(_)) => match x.kind {
                ExprKind::Int(v) => self.integer(x, -v)?,
                ExprKind::Float(v) => self.float(x, -v)?,
                _ => unreachable!("the guard says so"),
            },
            ExprKind::Unary(op, x) => {
                let v = self.expr(x)?;
                let fits = match op {
                    UnOp::Neg => matches!(v.ty, KTy::I32 | KTy::F32 | KTy::Vec(_)),
                    UnOp::Not => matches!(v.ty, KTy::I32 | KTy::U32 | KTy::Bool),
                };
                if !fits {
                    let sign = if *op == UnOp::Neg { "-" } else { "!" };
                    return self.report(BAD_OPERAND, format!("cannot use `{}` on `{}`", sign, v.ty), e.span, "the operand has another type");
                }
                self.unary(*op, v)
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => self.short_circuit(*op, l, r)?,
            ExprKind::Binary(op, l, r) => {
                let (a, b) = self.pair(l, r)?;
                self.bin(*op, a, b, e.span)?
            }
            ExprKind::Cast(x, to) => {
                let v = self.expr(x)?;
                let Some(to) = KTy::written(to) else {
                    return self.no(e.span, format!("the type `{}`", to.format()), "cast to `f32`, `i32`, `u32` or `usize`");
                };
                self.cast(v, to, e.span)?
            }
            ExprKind::Field(base, name) => self.field(e, base, name)?,
            ExprKind::Index(base, at) => {
                let (b, i) = self.element(base, at)?;
                Kind::Load(b, Box::new(i)).of(self.elem(b))
            }
            ExprKind::IfExpr { cond, then_blk, else_blk } => return self.if_value(cond, then_blk, else_blk),
            ExprKind::Block(b) => return Ok(self.block(b)),
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(name) = &callee.kind else {
                    return self.no(e.span, "this call", "call a `@gpu_helper fn` or a function such as `sqrt_f32`");
                };
                return self.call(e, name, args);
            }
            ExprKind::MethodCall { receiver, method, args } => self.method(e, receiver, method, args)?,
            other => {
                let (what, hint) = match other {
                    ExprKind::Str(_) => ("a text", "a shader has only numbers"),
                    ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => ("an array", "use a `Vec4`, separate variables or `@shared(name, f32, 16)`"),
                    ExprKind::StructLit { .. } => ("a struct", "use separate variables or vectors (`Vec4`)"),
                    ExprKind::Match { .. } => ("`match`", "write `if` and `else`"),
                    ExprKind::Closure { .. } => ("a closure", "put the code into a `@gpu_helper fn`"),
                    ExprKind::SliceIndex { .. } => ("a part of a slice", "add the offset to every index"),
                    ExprKind::Path(_) => ("a path", "use numbers, `bool` and vectors (`Vec2`)"),
                    ExprKind::Supervise { .. } | ExprKind::Try(_) => ("error handling", "a shader cannot fail: write a number that says so"),
                    _ => ("this", "do it before the kernel runs"),
                };
                return self.no(e.span, what, hint);
            }
        }))
    }

    fn integer(&mut self, e: &Expr, v: i128) -> R<KExpr> {
        let num = match self.type_at(e) {
            Some(Ty::Float(_) | Ty::AnyFloat) => Some(Num::F(v as f32)),
            Some(Ty::Int("u32" | "usize")) => u32::try_from(v).ok().map(Num::U),
            _ => i32::try_from(v).ok().map(Num::I),
        };
        match num {
            Some(n) => Ok(Kind::Num(n).of(n.ty())),
            None => self.report(LITERAL_RANGE, format!("literal `{}` does not fit in 32 bits", v), e.span, "GPU code has `i32` and `u32`, and a `usize` is a `u32` there"),
        }
    }

    fn float(&mut self, e: &Expr, v: f64) -> R<KExpr> {
        let v = v as f32;
        if v.is_finite() { Ok(Kind::Num(Num::F(v)).of(KTy::F32)) } else { self.report(LITERAL_RANGE, "the literal does not fit in `f32`".to_string(), e.span, "the largest `f32` is about 3.4e38") }
    }

    fn name(&mut self, e: &Expr, n: &str) -> R<KExpr> {
        match self.lookup(n) {
            Some(Named::Local(l)) => return Ok(self.read(l)),
            Some(Named::Buf(b)) => return Ok(Kind::Buf(b).of(KTy::Place)),
            Some(Named::Broken) => return Err(Reported),
            None => {}
        }
        if let Some(i) = self.w.consts.iter().position(|c| c.name == n) {
            return Ok(Kind::Const(i).of(self.w.consts[i].ty.clone()));
        }
        if self.w.prog.items.iter().any(|i| matches!(i, Item::Const(c) if c.name == n)) {
            // GPU011 says why.
            return Err(Reported);
        }
        if self.k.is_kernel {
            let place = |s: &mut Self, v: Var| s.place_in_grid(v, e.span);
            if let Some(v) = Var::of(n) {
                return place(self, v);
            }
            if n == "gid" || n == "lid" {
                let (x, y) = if n == "gid" { (Var::GidX, Var::GidY) } else { (Var::LidX, Var::LidY) };
                let z = Kind::Num(Num::U(0)).of(KTy::U32);
                return Ok(Kind::Call("vec3u".to_string(), vec![place(self, x)?, place(self, y)?, z]).of(KTy::VecU(3)));
            }
        }
        self.no(e.span, format!("`{}` as a value", n), "use numbers, `bool` and vectors (`Vec2`)")
    }

    fn place_in_grid(&mut self, v: Var, span: Span) -> R<KExpr> {
        let in_plane = matches!(v, Var::GidX | Var::GidY | Var::LidX | Var::LidY);
        if in_plane && self.k.size.1.is_some() && !matches!(self.k.grid, Grid::Size(..)) {
            if std::mem::replace(&mut self.said_no_grid, true) {
                return Err(Reported);
            }
            let msg = format!("`{}` uses `{}`, and nothing says how wide and high its grid is", self.f.sig.name, v.name());
            return self.report(NO_GRID, msg, span, "add the parameters `width: u32, height: u32`, or write one size, `@workgroup(64)`, and use `tid`");
        }
        Ok(Kind::Var(v).of(KTy::U32))
    }

    fn unary(&self, op: UnOp, v: KExpr) -> KExpr {
        let ty = v.ty.clone();
        let num = match (op, value(&self.w.consts, &v)) {
            (UnOp::Neg, Some(Num::F(x))) => Some(Num::F(-x)),
            (UnOp::Neg, Some(Num::I(x))) => Some(Num::I(x.wrapping_neg())),
            (UnOp::Not, Some(Num::B(x))) => Some(Num::B(!x)),
            (UnOp::Not, Some(Num::I(x))) => Some(Num::I(!x)),
            (UnOp::Not, Some(Num::U(x))) => Some(Num::U(!x)),
            _ => None,
        };
        match num {
            Some(n) => Kind::Num(n).of(ty),
            None if op == UnOp::Neg => Kind::Neg(Box::new(v)).of(ty),
            None => Kind::Not(Box::new(v)).of(ty),
        }
    }

    fn cast(&mut self, v: KExpr, to: KTy, span: Span) -> R<KExpr> {
        if v.ty == to {
            return Ok(v);
        }
        let fits = matches!((&v.ty, &to), (KTy::F32 | KTy::I32 | KTy::U32, KTy::F32 | KTy::I32 | KTy::U32) | (KTy::Bool, KTy::I32 | KTy::U32));
        if !fits {
            return self.report(MISMATCH, format!("cannot cast `{}` to `{}`", v.ty, to), span, "only numbers change their type with `as`");
        }
        let num = value(&self.w.consts, &v).and_then(|n| fold_cast(n, &to));
        Ok(match num {
            Some(n) => Kind::Num(n).of(to),
            None => Kind::Cast(Box::new(v)).of(to),
        })
    }

    fn bin(&mut self, op: BinOp, a: KExpr, b: KExpr, span: Span) -> R<KExpr> {
        let b = if op.is_shift() && b.ty == KTy::I32 { self.cast(b, KTy::U32, span)? } else { b };
        let compares = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        let ty = match (&a.ty, &b.ty) {
            (x, KTy::U32) if op.is_shift() => x.clone(),
            (KTy::Vec(n), KTy::F32) | (KTy::F32, KTy::Vec(n)) if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) => KTy::Vec(*n),
            (x, y) if x == y => x.clone(),
            _ => return self.mismatch(span, &a.ty, &b.ty),
        };
        let fits = match ty {
            KTy::I32 | KTy::U32 => !matches!(op, BinOp::And | BinOp::Or),
            KTy::F32 => compares || matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod),
            KTy::Bool => matches!(op, BinOp::Eq | BinOp::Ne | BinOp::And | BinOp::Or | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor),
            KTy::Vec(_) => matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Eq | BinOp::Ne),
            KTy::VecU(_) => matches!(op, BinOp::Eq | BinOp::Ne),
            KTy::Struct(_) | KTy::Place => false,
        };
        if !fits {
            return self.report(BAD_OPERAND, format!("cannot use `{}` on `{}`", op.as_str(), ty), span, "the operands have another type");
        }
        let ty = if compares { KTy::Bool } else { ty };
        if let (Some(x), Some(y)) = (value(&self.w.consts, &a), value(&self.w.consts, &b)) {
            if let Some(n) = fold(op, x, y) {
                return Ok(Kind::Num(n).of(ty));
            }
        }
        Ok(self.at_run_time(Kind::Bin(op, Box::new(a), Box::new(b)).of(ty)))
    }

    /// A shader compiler works out an operation on constants, and refuses the shader if the result is not finite.
    fn at_run_time(&mut self, mut e: KExpr) -> KExpr {
        if e.is_const() {
            let first = match &mut e.kind {
                Kind::Bin(_, x, _) => &mut **x,
                Kind::Call(_, args) => &mut args[0],
                _ => return e,
            };
            let was = std::mem::replace(first, Kind::Num(Num::B(true)).of(KTy::Bool));
            *first = self.spill(was);
        }
        e
    }

    fn short_circuit(&mut self, op: BinOp, l: &Expr, r: &Expr) -> R<KExpr> {
        let a = self.condition(l)?;
        let (more, b) = self.capture(|s| s.condition(r));
        let b = b?;
        if more.is_empty() {
            return self.bin(op, a, b, r.span);
        }
        let t = self.local("tmp", KTy::Bool, true);
        self.k.locals[t].assigned = true;
        self.out.push(S::Let(t, a));
        let run = more.into_iter().chain([S::Set(Place::Local(t, None), b)]).collect();
        let c = if op == BinOp::And { self.read(t) } else { self.unary(UnOp::Not, self.read(t)) };
        self.out.push(S::If(c, run, vec![]));
        Ok(self.read(t))
    }

    fn if_value(&mut self, cond: &Expr, then_blk: &Block, else_blk: &Block) -> R<Val> {
        let c = self.condition(cond)?;
        let (mut run_a, a) = self.capture(|s| s.block(then_blk));
        let (mut run_b, b) = self.capture(|s| s.block(else_blk));
        // `select` works out both values.
        let plain = |e: &KExpr| {
            e.ty != KTy::Place
                && !matches!(e.ty, KTy::Struct(_))
                && !e.any(&|e| matches!(&e.kind, Kind::Load(..) | Kind::Tile(..) | Kind::Fn(..) | Kind::Diff(..)) || matches!(&e.kind, Kind::Call(f, _) if f.starts_with("tex_")))
        };
        let ty = match (&a, &b) {
            (Val::Is(x), Val::Is(y)) if x.ty != y.ty => return self.mismatch(else_blk.span, &x.ty, &y.ty),
            (Val::Is(x), _) | (_, Val::Is(x)) => x.ty.clone(),
            (Val::Leaves, Val::Leaves) => {
                self.out.push(S::If(c, run_a, run_b));
                return Ok(Val::Leaves);
            }
            _ => {
                self.out.push(S::If(c, run_a, run_b));
                return Ok(Val::Nothing);
            }
        };
        if ty == KTy::Place {
            return self.no(then_blk.span, "a choice between two buffers", "choose between the values that are read");
        }
        if let (Val::Is(x), Val::Is(y), true, true) = (&a, &b, run_a.is_empty(), run_b.is_empty()) {
            if plain(x) && plain(y) {
                return Ok(Val::Is(Kind::Select(Box::new(c), Box::new(x.clone()), Box::new(y.clone())).of(ty)));
            }
        }
        let t = self.local("tmp", ty, true);
        self.k.locals[t].assigned = true;
        self.out.push(S::Later(t));
        for (run, v) in [(&mut run_a, a), (&mut run_b, b)] {
            if let Val::Is(v) = v {
                run.push(S::Set(Place::Local(t, None), v));
            }
        }
        self.out.push(S::If(c, run_a, run_b));
        Ok(Val::Is(self.read(t)))
    }

    fn field(&mut self, e: &Expr, base: &Expr, name: &str) -> R<KExpr> {
        let v = self.expr(base)?;
        if let Kind::Buf(b) = v.kind {
            match &self.k.bufs[b].kind {
                BufKind::Slice { .. } if name == "len" => return Ok(Kind::Len(b).of(KTy::U32)),
                BufKind::Shared { len, .. } if name == "len" => return Ok(Kind::Num(Num::U(*len)).of(KTy::U32)),
                BufKind::Handle { ty: TypeExpr::Named(n, _), .. } if n != "Sampler" && matches!(name, "width" | "height" | "depth") => {
                    return Ok(Kind::Field(Box::new(v), name.to_string()).of(KTy::U32));
                }
                _ => return self.no(e.span, format!("`.{}` of `{}`", name, self.k.bufs[b].source), "a slice has `.len` and `[..]`, a texture `.width` and `.height`"),
            }
        }
        if let KTy::Struct(_) = v.ty {
            return Ok(Kind::Field(Box::new(v), name.to_string()).of(KTy::F32));
        }
        let Some(lanes) = lane_numbers(&v.ty, name) else {
            return self.no(e.span, format!("`.{}` of a `{}`", name, v.ty), "a vector has the lanes `.x`, `.y`, `.z` and `.w`");
        };
        let ty = match (&v.ty, lanes.len()) {
            (KTy::VecU(_), 1) => KTy::U32,
            (_, 1) => KTy::F32,
            (_, n) => KTy::Vec(n as u8),
        };
        Ok(Kind::Lanes(Box::new(v), lanes).of(ty))
    }

    fn method(&mut self, e: &Expr, receiver: &Expr, method: &str, args: &[CallArg]) -> R<KExpr> {
        if method == "len" && args.is_empty() {
            return self.field(e, receiver, "len");
        }
        let all: Vec<&Expr> = std::iter::once(receiver).chain(args.iter().map(|a| &a.expr)).collect();
        let mut vs = self.operands(&all)?;
        let ty = vs[0].ty.clone();
        let op = match method {
            "wrapping_add" => Some(BinOp::Add),
            "wrapping_sub" => Some(BinOp::Sub),
            "wrapping_mul" => Some(BinOp::Mul),
            "wrapping_shl" => Some(BinOp::Shl),
            "wrapping_shr" => Some(BinOp::Shr),
            _ => None,
        };
        if let (true, Some(op), 2) = (ty.is_int(), op, vs.len()) {
            let b = vs.pop().ok_or(Reported)?;
            return self.bin(op, vs.remove(0), b, e.span);
        }
        let runtime = match (&ty, method) {
            (KTy::F32, "floor" | "ceil" | "round" | "trunc" | "abs" | "sqrt" | "sin" | "cos" | "tan" | "exp" | "min" | "max" | "clamp" | "atan2") => {
                format!("{}_f32", method)
            }
            (KTy::F32, "ln") => "log_f32".to_string(),
            (KTy::F32, "powf") => "pow_f32".to_string(),
            (KTy::I32 | KTy::U32, "min" | "max" | "clamp") => format!("{}_{}", method, ty),
            (KTy::I32, "wrapping_neg") => return Ok(self.unary(UnOp::Neg, vs.remove(0))),
            (KTy::I32, "abs" | "wrapping_abs") => return Ok(self.at_run_time(Kind::Call("abs".to_string(), vs).of(ty))),
            (KTy::I32 | KTy::U32, "count_ones" | "leading_zeros" | "trailing_zeros") => return Ok(self.at_run_time(Kind::Call(method.to_string(), vs).of(KTy::U32))),
            (KTy::I32 | KTy::U32, "reverse_bits") => return Ok(self.at_run_time(Kind::Call(method.to_string(), vs).of(ty))),
            (KTy::Struct(_) | KTy::F32 | KTy::I32 | KTy::U32 | KTy::Bool | KTy::Vec(_) | KTy::VecU(_), "clone") => return Ok(vs.remove(0)),
            _ => {
                let hint = "a kernel has the functions `floor_f32`, `sqrt_f32`, `min_u32` and the like, and the methods of the same names";
                return self.no(e.span, format!("the method `{}` of a `{}`", method, ty), hint);
            }
        };
        self.runtime(e, &runtime, vs, &all)
    }

    /// A call of a function of the runtime with these values.
    fn runtime(&mut self, e: &Expr, name: &str, mut vs: Vec<KExpr>, from: &[&Expr]) -> R<KExpr> {
        let (params, ret) = runtime_sig(name).unwrap_or_default();
        for ((v, p), arg) in vs.iter().zip(&params).zip(from) {
            match (KTy::named(p), &v.kind) {
                (Some(want), _) if want != v.ty => return self.mismatch(arg.span, &want, &v.ty),
                (None, Kind::Buf(b)) if matches!(&self.k.bufs[*b].kind, BufKind::Handle { ty: TypeExpr::Named(n, _), .. } if n == p) => {}
                (None, _) => return self.no(arg.span, format!("this for a `{}`", p), format!("pass a parameter of the type `{}`", p)),
                _ => {}
            }
        }
        if vs.len() != params.len() {
            return self.no(e.span, format!("`{}` with {} arguments", name, vs.len()), format!("it takes {}", params.len()));
        }
        if let (Some(Kind::Buf(b)), "tex_store_2d" | "tex_load_storage_2d") = (vs.first().map(|v| &v.kind), name) {
            self.storage_access(*b, name == "tex_store_2d", e.span)?;
        }
        if name.starts_with("plane_") {
            if !self.k.is_kernel {
                return self.no(e.span, format!("`{}` in a `@gpu_helper`", name), "call it in the kernel and pass the result");
            }
            if name == "plane_broadcast" && value(&self.w.consts, &vs[1]).is_none() {
                return self.no(e.span, "a `plane_broadcast` from a lane that is worked out", "write the number of the lane, or use `plane_shuffle`");
            }
            if name == "plane_elect" {
                vs.push(Kind::Var(Var::Lane).of(KTy::U32));
            }
            return Ok(self.spill(Kind::Plane(name.to_string(), vs, e.span).of(KTy::named(ret).unwrap_or(KTy::F32))));
        }
        let ty = KTy::named(ret).unwrap_or(KTy::Place);
        let call = Kind::Call(name.to_string(), vs).of(ty);
        // Building a vector cannot fail.
        Ok(if name.starts_with("vec") { call } else { self.at_run_time(call) })
    }

    fn storage_access(&mut self, b: usize, store: bool, span: Span) -> R<()> {
        let BufKind::Handle { ty: TypeExpr::Named(_, args), writes } = &self.k.bufs[b].kind else { return Ok(()) };
        let access = args.get(1).map_or("write".to_string(), |a| a.format());
        let (writes, n) = (*writes, self.k.bufs[b].source.clone());
        if store && !writes {
            return self.report("OWN003", format!("cannot write into `{}`", n), span, format!("make the parameter `mut {}: ..`", n));
        }
        if access != "read_write" && access != if store { "write" } else { "read" } {
            let need = if store { "write" } else { "read" };
            return self.no(span, format!("`{}` on a texture that is only for `{}`", if store { "tex_store_2d" } else { "tex_load_storage_2d" }, access), format!("write `StorageTex2D[.., {}]`", need));
        }
        Ok(())
    }

    fn call(&mut self, e: &Expr, name: &str, args: &[CallArg]) -> R<Val> {
        let exprs: Vec<&Expr> = args.iter().map(|a| &a.expr).collect();
        if name == "proof_assert" {
            return Ok(Val::Nothing);
        }
        if let Some(f) = self.w.fns.get(name).copied() {
            if f.sig.attrs.iter().any(|a| a.name == "lemma") {
                return Ok(Val::Nothing);
            }
            if f.sig.is_gpu {
                return self.no(e.span, format!("the kernel `{}` as a function", name), "put what both need into a `@gpu_helper fn`");
            }
            if !is_gpu_helper(f) {
                return self.no(e.span, format!("the CPU function `{}`", name), format!("write `@gpu_helper` before `fn {}`", name));
            }
            let vs = self.operands(&exprs)?;
            self.args_fit(name, f.sig.params.iter().map(|p| KTy::written(&p.ty)).collect(), &vs, &exprs, e.span)?;
            if !self.k.calls.iter().any(|c| c == name) {
                self.k.calls.push(name.to_string());
            }
            let ret = KTy::written(&f.sig.ret);
            let call = Kind::Fn(name.to_string(), vs).of(ret.clone().unwrap_or(KTy::Bool));
            if f.sig.ret == TypeExpr::Void {
                // Without a result and without a `mut` parameter it does nothing.
                return Ok(Val::Nothing);
            }
            return if ret.is_some() { Ok(Val::Is(call)) } else { Err(Reported) };
        }
        if let Some((params, ret)) = self.diff_sig(name) {
            let vs = self.operands(&exprs)?;
            self.args_fit(name, params.iter().map(|(t, _)| Some(t.clone())).collect(), &vs, &exprs, e.span)?;
            self.k.uses_diff = true;
            if let KTy::Struct(of) = &ret {
                let zeros = params.iter().map(|(t, _)| match t {
                    KTy::F32 => "0.0",
                    KTy::Struct(_) => "dual_const(0.0)",
                    KTy::Bool => "false",
                    _ => "0",
                });
                self.k.zeros.insert(of.clone(), format!("{}({})", name, zeros.collect::<Vec<_>>().join(", ")));
            }
            let args = vs.into_iter().zip(params).map(|(v, (_, wide))| (v, wide)).collect();
            return Ok(Val::Is(Kind::Diff(name.to_string(), args).of(ret)));
        }
        match (name, args.len()) {
            ("sync_block", 0) if self.k.is_kernel => {
                self.out.push(S::Barrier(e.span));
                return Ok(Val::Nothing);
            }
            ("sync_block", 0) => return self.no(e.span, "`sync_block` in a `@gpu_helper`", "call it in the kernel"),
            ("tile_get", 3) | ("tile_set", 4) => return self.tile(name, &exprs),
            ("plane_lane_id", 0) if self.k.is_kernel => return Ok(Val::Is(Kind::Var(Var::Lane).of(KTy::U32))),
            ("plane_size", 0) if self.k.is_kernel => return Ok(Val::Is(Kind::Var(Var::PlaneSize).of(KTy::U32))),
            ("copy", 1) => return self.value(exprs[0]),
            _ => {}
        }
        let vs = |s: &mut Self| s.operands(&exprs);
        if let (Some((32, right)), 2) = (shift_builtin(name), args.len()) {
            let mut vs = vs(self)?;
            let k = vs.pop().ok_or(Reported)?;
            return Ok(Val::Is(self.bin(if right { BinOp::Shr } else { BinOp::Shl }, vs.remove(0), k, e.span)?));
        }
        let of_u32 = name.strip_suffix("_usize").map(|n| format!("{}_u32", n));
        let name = of_u32.as_deref().unwrap_or(name);
        if has_word(FUNCTIONS, name) {
            let vs = vs(self)?;
            let v = self.runtime(e, name, vs, &exprs)?;
            if name == "tex_store_2d" {
                self.out.push(S::Do(v));
                return Ok(Val::Nothing);
            }
            return Ok(Val::Is(v));
        }
        let hint = match name {
            "assert" => "a shader cannot stop: test the value on the CPU, or write `proof_assert(..)`",
            "print" | "println" | "inspect" => "write the value into a `mut` slice and look at it on the CPU",
            "plane_ballot" => "use `plane_any` or `plane_all`",
            _ => "call a `@gpu_helper fn`, or a function such as `sqrt_f32`, `min_u32` or `dot3`",
        };
        self.no(e.span, format!("`{}`", name), hint)
    }

    fn args_fit(&mut self, name: &str, params: Vec<Option<KTy>>, vs: &[KExpr], from: &[&Expr], span: Span) -> R<()> {
        if vs.len() != params.len() {
            return self.report("TYP003", format!("`{}` takes {} arguments, found {}", name, params.len(), vs.len()), span, "pass one value for every parameter");
        }
        for ((v, p), e) in vs.iter().zip(params).zip(from) {
            // A parameter without a type here has an error in the function itself.
            if let Some(p) = p.filter(|p| *p != v.ty) {
                return self.mismatch(e.span, &p, &v.ty);
            }
        }
        Ok(())
    }

    /// What `@diff` adds for `f`: `grad_f(.., d_out)` and `d_f(..)`, and the functions of `Dual`.
    fn diff_sig(&self, name: &str) -> Option<(Vec<(KTy, bool)>, KTy)> {
        let dual = || KTy::Struct("Dual".to_string());
        let diff = |n: &str| self.w.fns.get(n).filter(|f| f.sig.attrs.iter().any(|a| a.name == "diff")).copied();
        let params = |f: &FnDecl, float: KTy| -> Option<Vec<(KTy, bool)>> {
            let of = |p: &Param| {
                let ty = KTy::written(&p.ty)?;
                Some((if ty == KTy::F32 { float.clone() } else { ty }, is_wide(&p.ty)))
            };
            f.sig.params.iter().map(of).collect()
        };
        if let Some(f) = name.strip_prefix("grad_").and_then(diff) {
            let mut ps = params(f, KTy::F32)?;
            ps.push((KTy::F32, false));
            return Some((ps, KTy::Struct(format!("Grad_{}", f.sig.name))));
        }
        if let Some(f) = name.strip_prefix("d_").and_then(diff) {
            return Some((params(f, dual())?, dual()));
        }
        if !builtins::AUTODIFF.contains(&name) || !self.w.fns.values().any(|f| f.sig.attrs.iter().any(|a| a.name == "diff")) {
            return None;
        }
        let (ty, n) = match name {
            "dual" => (KTy::F32, 2),
            "dual_const" => (KTy::F32, 1),
            "dual_clamp" | "dual_mix" => (dual(), 3),
            "dual_add" | "dual_sub" | "dual_mul" | "dual_div" | "dual_pow" => (dual(), 2),
            _ => (dual(), 1),
        };
        Some((vec![(ty, false); n], dual()))
    }

    fn tile(&mut self, name: &str, args: &[&Expr]) -> R<Val> {
        let b = match self.expr(args[0])?.kind {
            Kind::Buf(b) if matches!(self.k.bufs[b].kind, BufKind::Tile { .. }) => b,
            _ => return self.no(args[0].span, format!("`{}` on this", name), "it takes the name in `@shared_tile(name, f32, 16, 16)`"),
        };
        let mut vs = self.operands(&args[1..])?;
        let BufKind::Tile { h, w, .. } = self.k.bufs[b].kind else { return Err(Reported) };
        for (i, len) in [h, w].into_iter().enumerate() {
            if !vs[i].ty.is_int() {
                return self.mismatch(args[i + 1].span, &KTy::U32, &vs[i].ty);
            }
            self.below(&vs[i], len, args[i + 1].span)?;
            let at = std::mem::replace(&mut vs[i], Kind::Num(Num::U(0)).of(KTy::U32));
            vs[i] = self.cast(at, KTy::U32, args[i + 1].span)?;
        }
        let elem = self.elem(b);
        let value = if name == "tile_set" { vs.pop() } else { None };
        let x = vs.pop().ok_or(Reported)?;
        let y = vs.pop().ok_or(Reported)?;
        let Some(v) = value else { return Ok(Val::Is(Kind::Tile(b, Box::new(y), Box::new(x)).of(elem))) };
        if v.ty != elem {
            return self.mismatch(args[3].span, &elem, &v.ty);
        }
        self.out.push(S::Set(Place::Tile(b, y, x), v));
        Ok(Val::Nothing)
    }
}

/// `tex_store_2d` writes a `Vec4` of `f32`.
fn storage_format_fits(args: &[TypeExpr]) -> bool {
    let format = args.first().map_or("rgba8unorm".to_string(), |f| f.format());
    let access = args.get(1).map_or("write".to_string(), |f| f.format());
    has_word("rgba8unorm rgba8snorm bgra8unorm rgba16float r32float rg32float rgba32float", &format) && has_word("read write read_write", &access)
}

/// `.x`, `.zyx`, `.rgb`
fn lane_numbers(ty: &KTy, name: &str) -> Option<Vec<u8>> {
    let (n, most) = match ty {
        KTy::Vec(n) => (*n, 4),
        KTy::VecU(n) => (*n, 1),
        _ => return None,
    };
    let of = |names: &str| name.chars().map(|c| names.find(c).map(|i| i as u8).filter(|i| *i < n)).collect::<Option<Vec<u8>>>();
    of("xyzw").or_else(|| of("rgba")).filter(|l| !l.is_empty() && l.len() <= most)
}

// ---------------------------------------------------------------------------------------------
// Code that only some invocations of a workgroup reach

/// WGSL refuses a barrier or a `plane_*` function there. A value is uneven if it may differ between the
/// invocations of a workgroup. The rules are those of the uniformity analysis in the specification, or
/// a bit stricter.
struct Flow<'a> {
    k: &'a KFn,
    diags: Vec<Diagnostic>,
}

#[derive(Clone, PartialEq)]
struct State {
    /// Per local: its value is uneven.
    uneven: Vec<bool>,
    /// Some invocations have left the function, or this round of the loop.
    returned: bool,
    skipped: bool,
}

impl State {
    fn join(&mut self, o: &State) {
        self.uneven.iter_mut().zip(&o.uneven).for_each(|(a, b)| *a |= b);
        self.returned |= o.returned;
        self.skipped |= o.skipped;
    }
}

impl Flow<'_> {
    fn uneven(k: &KFn) -> Vec<Diagnostic> {
        if !k.in_groups {
            return Vec::new();
        }
        let mut f = Flow { k, diags: Vec::new() };
        let mut st = State { uneven: vec![false; k.locals.len()], returned: false, skipped: false };
        f.block(&k.body, &mut st, false);
        f.diags
    }

    fn expr(&mut self, e: &KExpr, st: &State, some: bool) -> bool {
        let mut parts = false;
        for x in e.children() {
            parts |= self.expr(x, st, some);
        }
        match &e.kind {
            Kind::Local(i) => st.uneven[*i],
            Kind::Var(v) => *v != Var::PlaneSize,
            Kind::Load(b, _) => parts || !matches!(self.k.bufs[*b].kind, BufKind::Slice { writes: false, .. }),
            Kind::Tile(..) => true,
            Kind::Plane(name, _, span) => {
                if some {
                    let msg = format!("`{}` runs only for some lanes of a subgroup", name);
                    self.say("GPU007", msg, *span, "call it before the `if`, the loop or the `ret` that depends on `tid`, on a `mut` slice or on shared memory");
                }
                true
            }
            Kind::Call(f, _) if f == "tex_load_storage_2d" => true,
            _ => parts,
        }
    }

    fn say(&mut self, code: &str, msg: String, span: Span, hint: &str) {
        if !self.diags.iter().any(|d| d.span == span) {
            self.diags.push(Diagnostic::error(code, msg, span, hint));
        }
    }

    /// `some`: only some invocations get to the statements.
    fn block(&mut self, body: &[S], st: &mut State, some: bool) {
        for s in body {
            let some = some || st.returned || st.skipped;
            match s {
                S::Let(l, e) | S::Set(Place::Local(l, None), e) => st.uneven[*l] = self.expr(e, st, some) || some,
                S::Set(Place::Local(l, Some(_)), e) => st.uneven[*l] |= self.expr(e, st, some) || some,
                S::Set(Place::Elem(_, i, _), e) => drop((self.expr(i, st, some), self.expr(e, st, some))),
                S::Set(Place::Tile(_, y, x), e) => drop((self.expr(y, st, some), self.expr(x, st, some), self.expr(e, st, some))),
                S::Do(e) => drop(self.expr(e, st, some)),
                S::Later(_) => {}
                S::If(c, a, b) => {
                    let some = self.expr(c, st, some) || some;
                    let mut other = st.clone();
                    self.block(a, st, some);
                    self.block(b, &mut other, some);
                    st.join(&other);
                }
                S::For { var, start, end, body, .. } => {
                    let uneven = self.expr(start, st, some) | self.expr(end, st, some);
                    self.rounds(st, |f, st| {
                        let some = some || uneven || st.returned || st.skipped;
                        st.uneven[*var] = some;
                        f.block(body, st, some);
                    });
                }
                S::While { before, cond, body } => self.rounds(st, |f, st| {
                    f.block(before, st, some);
                    let some = some || st.returned || st.skipped;
                    if f.expr(cond, st, some) {
                        // Those that are done do not come back.
                        st.skipped = true;
                    }
                    f.block(body, st, some);
                }),
                S::Break | S::Continue => st.skipped |= some,
                S::Return(e) => {
                    if let Some(e) = e {
                        self.expr(e, st, some);
                    }
                    st.returned |= some;
                }
                S::Barrier(span) => {
                    if some {
                        let hint = "call it where all invocations of a workgroup come by: not in an `if` or a loop, or after a `ret`, that depends on `tid`, on a `mut` slice or on shared memory";
                        self.say("GPU002", "`sync_block` runs only for some invocations of a workgroup".to_string(), *span, hint);
                    }
                }
            }
        }
    }

    /// Goes round a loop until nothing new becomes uneven.
    fn rounds(&mut self, st: &mut State, round: impl Fn(&mut Self, &mut State)) {
        let outer = std::mem::replace(&mut st.skipped, false);
        loop {
            let mut next = st.clone();
            round(self, &mut next);
            next.join(st);
            if next == *st {
                break;
            }
            *st = next;
        }
        st.skipped = outer;
    }
}
