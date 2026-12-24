//! The one table of names a Schrimp program can use without declaring them: functions, types with
//! their fields, and methods per receiver type. `typeck.rs` reads it; docs can be made from it.
//!
//! Every row is a Schrimp signature, so adding a builtin is one line:
//! - two rows with the same name and another number of parameters are two ways to call it;
//! - `Self` is the receiver type, `T`/`K`/`V`/`E` are the type arguments of the receiver;
//! - `[T: Clone]` says what a type argument must be able to do, also one of the receiver: `fn sort[T: Sort]()`.
//!   Besides the bounds a program can write there are `Sort`, `Hash`, `Inspect` and `Places`, see `abilities.rs`;
//! - `Any` is a value the type checker does not look at (closures, borrowed Rust types, values that
//!   codegen casts to the right type).
//!
//! Everything reachable from user code in `runtime_prelude.rs` must have a row: a method that is
//! missing here is reported as undefined. The tests in `typeck.rs` check that, and that rustc
//! accepts a call of every row. A row with a parameter that only takes a closure, a `mut` slice or a
//! Rust string needs a call written by hand there.

/// Where a function may be called.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Anywhere,
    /// Kernels only: there is no CPU version of it.
    Gpu,
    /// `comptime` code only. Arguments can be type names.
    Comptime,
}

pub struct FnGroup {
    pub title: &'static str,
    pub place: Place,
    pub rows: &'static [&'static str],
}

const fn group(title: &'static str, rows: &'static [&'static str]) -> FnGroup {
    FnGroup { title, place: Place::Anywhere, rows }
}

pub const FUNCTIONS: &[FnGroup] = &[
    group("Output and checks", &[
        "fn print()", "fn print[T: Debug](v: T)",
        "fn println()", "fn println[T: Debug](v: T)",
        "fn assert(cond: bool)", "fn assert(cond: bool, msg: str)",
        "fn proof_assert(cond: Any)",
        "fn inspect[T: Inspect](v: T)", "fn inspect[T: Inspect](v: T, expected: Any)",
    ]),
    group("Values", &[
        "fn some[T](v: T) T?", "fn some() void?",
        "fn ok[T, E](v: T) T!E", "fn ok[E]() void!E",
        "fn err[T, E](e: E) T!E", "fn err[T]() T!void",
        // Of a slice: a `Vec`. See `call` in typeck.rs.
        "fn copy[T](x: T) T",
        "fn consume[T](x: T)",
        "fn vec_new[T]() Vec[T]",
        "fn vec_with_cap[T](n: Any) Vec[T]",
        "fn vec_filled[T: Clone](val: T, n: Any) Vec[T]",
        "fn signal[T: Eq + Clone](v: T) Signal[T]",
        "fn det_map_new[K: Sort + Clone, V: Clone]() DetMap[K, V]",
        "fn fast_det_map_new[K: Hash + Clone, V: Clone]() FastDetMap[K, V]",
        "fn arena_new[T: Clone]() Arena[T]",
        "fn dense_arena_new[T: Clone]() DenseArena[T]",
    ]),
    group("Integer", &[
        "fn min_i8(a: i8, b: i8) i8", "fn max_i8(a: i8, b: i8) i8", "fn clamp_i8(x: i8, lo: i8, hi: i8) i8",
        "fn min_i16(a: i16, b: i16) i16", "fn max_i16(a: i16, b: i16) i16", "fn clamp_i16(x: i16, lo: i16, hi: i16) i16",
        "fn min_i32(a: i32, b: i32) i32", "fn max_i32(a: i32, b: i32) i32", "fn clamp_i32(x: i32, lo: i32, hi: i32) i32",
        "fn min_i64(a: i64, b: i64) i64", "fn max_i64(a: i64, b: i64) i64", "fn clamp_i64(x: i64, lo: i64, hi: i64) i64",
        "fn min_isize(a: isize, b: isize) isize", "fn max_isize(a: isize, b: isize) isize", "fn clamp_isize(x: isize, lo: isize, hi: isize) isize",
        "fn min_u8(a: u8, b: u8) u8", "fn max_u8(a: u8, b: u8) u8", "fn clamp_u8(x: u8, lo: u8, hi: u8) u8",
        "fn min_u16(a: u16, b: u16) u16", "fn max_u16(a: u16, b: u16) u16", "fn clamp_u16(x: u16, lo: u16, hi: u16) u16",
        "fn min_u32(a: u32, b: u32) u32", "fn max_u32(a: u32, b: u32) u32", "fn clamp_u32(x: u32, lo: u32, hi: u32) u32",
        "fn min_u64(a: u64, b: u64) u64", "fn max_u64(a: u64, b: u64) u64", "fn clamp_u64(x: u64, lo: u64, hi: u64) u64",
        "fn min_usize(a: usize, b: usize) usize", "fn max_usize(a: usize, b: usize) usize", "fn clamp_usize(x: usize, lo: usize, hi: usize) usize",
        "fn shl_u32(x: u32, k: u32) u32", "fn shr_u32(x: u32, k: u32) u32",
        "fn shl_i32(x: i32, k: u32) i32", "fn shr_i32(x: i32, k: u32) i32",
        "fn shl_u64(x: u64, k: u32) u64", "fn shr_u64(x: u64, k: u32) u64",
        "fn shl_i64(x: i64, k: u32) i64", "fn shr_i64(x: i64, k: u32) i64",
    ]),
    group("Float", &[
        "fn min_f32(a: f32, b: f32) f32", "fn max_f32(a: f32, b: f32) f32",
        "fn min_f64(a: f64, b: f64) f64", "fn max_f64(a: f64, b: f64) f64",
        "fn abs_f32(x: f32) f32", "fn abs_f64(x: f64) f64",
        "fn clamp_f32(x: f32, lo: f32, hi: f32) f32", "fn clamp_f64(x: f64, lo: f64, hi: f64) f64",
        "fn floor_f32(x: f32) f32", "fn ceil_f32(x: f32) f32", "fn round_f32(x: f32) f32",
        "fn trunc_f32(x: f32) f32", "fn fract_f32(x: f32) f32",
        "fn floor_f64(x: f64) f64", "fn ceil_f64(x: f64) f64", "fn round_f64(x: f64) f64",
        "fn trunc_f64(x: f64) f64", "fn fract_f64(x: f64) f64",
        "fn sqrt_f32(x: f32) f32", "fn sqrt_f64(x: f64) f64",
        "fn sin_f32(x: f32) f32", "fn cos_f32(x: f32) f32", "fn tan_f32(x: f32) f32",
        "fn exp_f32(x: f32) f32", "fn log_f32(x: f32) f32", "fn pow_f32(a: f32, b: f32) f32",
        "fn atan2_f32(y: f32, x: f32) f32", "fn mix_f32(a: f32, b: f32, t: f32) f32",
        "fn smoothstep_f32(e0: f32, e1: f32, x: f32) f32",
        "fn sin_f64(x: f64) f64", "fn cos_f64(x: f64) f64", "fn tan_f64(x: f64) f64",
        "fn exp_f64(x: f64) f64", "fn log_f64(x: f64) f64", "fn pow_f64(a: f64, b: f64) f64",
        "fn atan2_f64(y: f64, x: f64) f64", "fn mix_f64(a: f64, b: f64, t: f64) f64",
        "fn smoothstep_f64(e0: f64, e1: f64, x: f64) f64",
        "fn smp_canon_f32(x: f32) f32", "fn smp_canon_f64(x: f64) f64",
    ]),
    group("Vectors", &[
        "fn vec2(x: f32, y: f32) Vec2", "fn vec3(x: f32, y: f32, z: f32) Vec3",
        "fn vec4(x: f32, y: f32, z: f32, w: f32) Vec4",
        "fn vec2u(x: u32, y: u32) Vec2u", "fn vec3u(x: u32, y: u32, z: u32) Vec3u",
        "fn scale_v2(v: Vec2, s: f32) Vec2", "fn scale_v3(v: Vec3, s: f32) Vec3", "fn scale_v4(v: Vec4, s: f32) Vec4",
        "fn dot2(a: Vec2, b: Vec2) f32", "fn dot3(a: Vec3, b: Vec3) f32", "fn dot4(a: Vec4, b: Vec4) f32",
        "fn len2(v: Vec2) f32", "fn len3(v: Vec3) f32", "fn norm2(v: Vec2) Vec2", "fn norm3(v: Vec3) Vec3",
        "fn cross3(a: Vec3, b: Vec3) Vec3", "fn mix_v3(a: Vec3, b: Vec3, t: f32) Vec3",
        "fn clamp_v3(v: Vec3, lo: f32, hi: f32) Vec3",
    ]),
    group("Views", &[
        "fn view_1d[T: Copy](data: []T) StridedView1[T]",
        "fn view_2d[T: Copy](data: []T, rows: Any, cols: Any) StridedView2[T]",
        "fn broadcast_2d[T: Copy](row: []T, rows: Any, cols: Any) StridedView2[T]",
        "fn broadcast_add_2d(a: StridedView2[f32], b: StridedView2[f32]) Vec[f32]",
        "fn view_mut[T](data: []T) ViewMut[T]",
    ]),
    group("Deterministic simulation", &[
        "fn buggify() bool", "fn buggify(tag: str) bool", "fn dst_fault() bool", "fn dst_fault(tag: str) bool",
        "fn dst_clock() Clock", "fn dst_rng() Rng", "fn dst_io() Io", "fn dst_cpu() CpuPool", "fn dst_gpu() Gpu",
        "fn dst_seed() u64",
    ]),
    group("CPU threads", &[
        "fn cpu_scope(cpu: CpuPool, body: Any) Any",
        "fn cpu_parallel_for(cpu: CpuPool, n: usize, body: Any)",
        "fn cpu_parallel_chunks_mut(cpu: CpuPool, data: Any, body: Any)",
    ]),
    group("GPU", &[
        "fn gpu_graph(dev: Gpu, build: Any) GpuGraph",
        "fn sync_block()",
        "fn tex_sample_2d(t: Tex2D, s: Sampler, uv: Vec2, lod: f32) Vec4",
        "fn tex_sample_3d(t: Tex3D, s: Sampler, uvw: Vec3, lod: f32) Vec4",
        "fn tex_load_2d(t: Tex2D, xy: Vec2u, lod: u32) Vec4", "fn tex_load_3d(t: Tex3D, xyz: Vec3u, lod: u32) Vec4",
        "fn tex_load_storage_2d(t: StorageTex2D, xy: Vec2u) Vec4",
        "fn tex_store_2d(t: StorageTex2D, xy: Vec2u, val: Vec4)",
        "fn tex_dims_2d(t: Tex2D) Vec2u", "fn tex_dims_3d(t: Tex3D) Vec3u",
        "fn plane_lane_id() u32", "fn plane_size() u32",
        "fn plane_reduce_sum(v: f32) f32", "fn plane_reduce_min(v: f32) f32", "fn plane_reduce_max(v: f32) f32",
        "fn plane_prefix_sum(v: f32) f32", "fn plane_shuffle(v: f32, src: u32) f32",
        "fn plane_shuffle_xor(v: f32, mask: u32) f32", "fn plane_broadcast(v: f32, id: u32) f32",
        "fn plane_ballot(p: bool) Any", "fn plane_any(p: bool) bool", "fn plane_all(p: bool) bool",
        "fn plane_elect() bool",
        "fn tile_mma(a: []f32, b: []f32, c: []f32, n: u32)",
    ]),
    FnGroup {
        title: "Kernels only",
        place: Place::Gpu,
        rows: &["fn tile_get(tile: Any, y: Any, x: Any) Any", "fn tile_set(tile: Any, y: Any, x: Any, v: Any)"],
    },
    FnGroup {
        title: "Compile time only",
        place: Place::Comptime,
        rows: &[
            "fn comptime_assert(cond: Any)", "fn comptime_assert(cond: Any, msg: Any)",
            "fn size_of(t: Any) Any", "fn sizeof(t: Any) Any", "fn align_of(t: Any) Any", "fn alignof(t: Any) Any",
        ],
    },
];

/// Names other checks report on (`CAP001`, `CMP001`, `GPU006`, `GPU008`), and what the `@diff`
/// expansion adds. The type checker accepts them without looking at the arguments.
pub const CHECKED_ELSEWHERE: &[&str] = &[
    "fs_read", "fs_write", "net_fetch", "env_get", "sys_exec", "sync_warp", "textureSample", "tex_sample", "ptx_inline",
    "mbarrier_wait", "tma_load", "atomic_add_f32", "schrimp_assert",
];
pub const AUTODIFF: &[&str] = &[
    "dual", "dual_const", "dual_add", "dual_sub", "dual_neg", "dual_mul", "dual_div", "dual_sin", "dual_cos", "dual_exp",
    "dual_log", "dual_sqrt", "dual_pow", "dual_clamp", "dual_mix",
];

/// Functions of the shading language itself: a kernel that calls one still builds for WGSL.
pub const WGSL_FUNCTIONS: &str = "abs acos acosh all any arrayLength asin asinh atan atan2 atanh atomicAdd atomicAnd \
atomicCompareExchangeWeak atomicExchange atomicLoad atomicMax atomicMin atomicOr atomicStore atomicSub atomicXor bitcast ceil \
clamp cos cosh countLeadingZeros countOneBits countTrailingZeros cross degrees determinant distance dot dot4I8Packed \
dot4U8Packed exp exp2 extractBits faceForward firstLeadingBit firstTrailingBit floor fma fract frexp insertBits inverseSqrt \
ldexp length log log2 max min mix modf normalize pack2x16float pack2x16snorm pack2x16unorm pack4x8snorm pack4x8unorm pow \
quantizeToF16 quadBroadcast quadSwapDiagonal quadSwapX quadSwapY radians reflect refract reverseBits round saturate select \
sign sin sinh smoothstep sqrt step storageBarrier subgroupAdd subgroupAll subgroupAnd subgroupAny subgroupBallot \
subgroupBroadcast subgroupBroadcastFirst subgroupElect subgroupExclusiveAdd subgroupExclusiveMul subgroupInclusiveAdd \
subgroupInclusiveMul subgroupMax subgroupMin subgroupMul subgroupOr subgroupShuffle subgroupShuffleDown subgroupShuffleUp \
subgroupShuffleXor subgroupXor tan tanh textureBarrier textureDimensions textureLoad textureNumLayers textureNumLevels \
textureSampleLevel textureStore transpose trunc unpack2x16float unpack2x16snorm unpack2x16unorm unpack4x8snorm unpack4x8unorm \
workgroupBarrier workgroupUniformLoad f32 i32 u32";

/// Variables every `gpu fn` has.
pub const GPU_VARS: &[&str] =
    &["tid", "gid_x", "gid_y", "lid_x", "lid_y", "thread_id", "lane_id", "sg_size", "gid", "lid"];

/// Runtime types with the fields user code can read. A type without fields here has private ones.
pub const TYPES: &[&str] = &[
    "struct Fs {}", "struct Net {}", "struct Gpu {}", "struct CpuPool {}", "struct Clock {}", "struct Rng {}", "struct Io {}",
    "struct Task[T] {}", "struct SmpScopeHandle[T] {}", "struct SmpCpuScope {}",
    "struct Vec2 { x: f32, y: f32 }", "struct Vec3 { x: f32, y: f32, z: f32 }",
    "struct Vec4 { x: f32, y: f32, z: f32, w: f32 }",
    "struct Vec2u { x: u32, y: u32 }", "struct Vec3u { x: u32, y: u32, z: u32 }",
    "struct Signal[T] {}", "struct DetMap[K, V] {}", "struct FastDetMap[K, V] {}",
    "struct Id[T] { idx: u32, generation: Any }", "struct Arena[T] {}", "struct DenseArena[T] {}",
    "struct StridedView1[T] { data: []T, offset: usize, len: usize, stride: isize }",
    "struct StridedView2[T] { data: []T, offset: usize, rows: usize, cols: usize, row_stride: isize, col_stride: isize }",
    "struct ViewMut[T] { slice: []T }", "struct ViewPair[T] { left: ViewMut[T], right: ViewMut[T] }",
    "enum JsonVal { Null, Bool(bool), Int(i64), Float(f64), Str(str) }",
    "struct Sampler { linear: bool }",
    "struct Tex2D { width: u32, height: u32, data: Vec[Vec4] }",
    "struct Tex3D { width: u32, height: u32, depth: u32, data: Vec[Vec4] }",
    "struct StorageTex2D { width: u32, height: u32, data: Vec[Vec4] }",
    "struct PlaneSim { width: usize, active_mask: Any }",
    "struct DevBuf { id: usize, len: usize }",
    "struct GpuGraphNode { kernel: str, inputs: Vec[usize], output: usize, count: usize }",
    "struct GpuGraphBuilder {}", "struct GpuGraph {}",
    "struct F16 {}", "struct Bf16 {}", "struct F8E4 {}", "struct F8E5 {}",
    "struct F32x4 {}", "struct F64x2 {}", "struct I32x4 {}", "struct U32x4 {}", "struct I16x8 {}", "struct U8x16 {}",
    "struct M32x4 {}", "struct M64x2 {}", "struct M16x8 {}", "struct M8x16 {}",
    "struct SinCos[T] { sin: T, cos: T }",
];

/// Second spelling of a runtime type.
pub const TYPE_ALIASES: &[(&str, &str)] = &[
    ("f16", "F16"), ("bf16", "Bf16"), ("f8e4", "F8E4"), ("f8e5", "F8E5"),
    ("f32x4", "F32x4"), ("f64x2", "F64x2"), ("i32x4", "I32x4"), ("u32x4", "U32x4"), ("i16x8", "I16x8"), ("u8x16", "U8x16"),
    ("m32x4", "M32x4"), ("m64x2", "M64x2"), ("m16x8", "M16x8"), ("m8x16", "M8x16"),
];

pub struct VectorType {
    pub name: &'static str,
    /// Type of one lane: `T` in the rows of its groups.
    pub lane: &'static str,
    /// What a comparison gives: `M` in the rows.
    pub mask: &'static str,
    /// Entries of `METHODS` it has besides the one with its own name.
    pub groups: &'static [&'static str],
}

const fn vector(name: &'static str, lane: &'static str, mask: &'static str, groups: &'static [&'static str]) -> VectorType {
    VectorType { name, lane, mask, groups }
}

pub const VECTORS: &[VectorType] = &[
    vector("F32x4", "f32", "M32x4", &["vector", "lanes4", "float vector"]),
    vector("F64x2", "f64", "M64x2", &["vector", "lanes2", "float vector"]),
    vector("I32x4", "i32", "M32x4", &["vector", "lanes4", "int32 vector", "bits"]),
    vector("U32x4", "u32", "M32x4", &["vector", "lanes4", "int32 vector", "bits"]),
    vector("I16x8", "i16", "M16x8", &["vector", "lanes8", "bits"]),
    vector("U8x16", "u8", "M8x16", &["vector", "lanes16", "bits"]),
    vector("M32x4", "bool", "M32x4", &["mask", "bits"]),
    vector("M64x2", "bool", "M64x2", &["mask", "bits"]),
    vector("M16x8", "bool", "M16x8", &["mask", "bits"]),
    vector("M8x16", "bool", "M8x16", &["mask", "bits"]),
];

/// Names that are types for rustc or in the docs, but that the type checker knows nothing about.
pub const OPAQUE_TYPES: &[&str] = &[
    "Self", "Box", "char", "i128", "u128", "Dual", "View", "StridedView", "Buf", "Env", "StorageTex3D", "Host", "Dev",
    "Tile", "SharedTile", "Shared", "Cap", "Scope", "Fence", "atomic", "AtomicU32", "AtomicI32",
];

/// A name that some stage takes for a type of the runtime, of the language or of the generated code.
pub fn is_known_type(name: &str) -> bool {
    const OTHERS: &str = "Vec String Option Result SoaVec Index Num Int Float Some None Ok Err Tuple HashMap BTreeMap HashSet Rc Arc \
Clone Copy Debug Default PartialEq Eq PartialOrd Ord Hash Iterator From Into Fn FnMut FnOnce Drop Send Sync Sized Sort Inspect Places";
    TYPES.iter().any(|t| t.split(' ').nth(1).is_some_and(|t| t.split('[').next() == Some(name)))
        || TYPE_ALIASES.iter().any(|(other, _)| *other == name)
        || OPAQUE_TYPES.contains(&name)
        || OTHERS.split_whitespace().any(|t| t == name)
}

/// Operators of a runtime type. They work lane by lane and give the same type.
pub struct Operators {
    pub on: &'static str,
    /// Between two of them, or one and a number of type `lane`, which then stands for every lane. The
    /// right side of a shift is a `u32`.
    pub binary: &'static str,
    /// In front of one.
    pub unary: &'static str,
    pub lane: &'static str,
}

impl Operators {
    pub fn has(&self, op: &str) -> bool {
        self.binary.split(' ').any(|o| o == op)
    }
}

/// Those of any other runtime type.
pub const NO_OPERATORS: Operators = operators("", "", "", "");

const fn operators(on: &'static str, binary: &'static str, unary: &'static str, lane: &'static str) -> Operators {
    Operators { on, binary, unary, lane }
}

/// Types of `TYPES` that are not listed here have none. `+ - *` on integer lanes wrap around, and an
/// operator never does that in silence: they are methods only.
pub const OPERATORS: &[Operators] = &[
    operators("Vec2", "+ - * /", "-", "f32"), operators("Vec3", "+ - * /", "-", "f32"), operators("Vec4", "+ - * /", "-", "f32"),
    operators("F32x4", "+ - * /", "-", "f32"), operators("F64x2", "+ - * /", "-", "f64"),
    operators("I32x4", "& | ^ << >>", "!", "i32"), operators("U32x4", "& | ^ << >>", "!", "u32"),
    operators("I16x8", "& | ^ << >>", "!", "i16"), operators("U8x16", "& | ^", "!", "u8"),
    operators("M32x4", "& | ^", "!", ""), operators("M64x2", "& | ^", "!", ""),
    operators("M16x8", "& | ^", "!", ""), operators("M8x16", "& | ^", "!", ""),
];

pub struct Methods {
    /// Receiver: a type, one of the classes `int`, `signed`, `unsigned`, `float`, or one of the
    /// `groups` in `VECTORS`.
    pub on: &'static str,
    pub rows: &'static [&'static str],
    /// Functions called on the type itself: `F16::from_f32(x)`, and `String::new()` for `str`.
    pub statics: &'static [&'static str],
    /// More methods that rustc has for the type (or for a borrowed one: `v.get(0).copied()`). The
    /// type checker knows only that they exist. Unsafe ones are left out: no program can call them.
    pub also: &'static str,
}

const fn on(on: &'static str, rows: &'static [&'static str]) -> Methods {
    Methods { on, rows, statics: &[], also: "" }
}

/// Whether numbers or vectors have this method. Except for `changes_number` they all only read the value.
pub fn on_a_number(method: &str) -> bool {
    let number = |on: &str| {
        let plain = ["int", "signed", "unsigned", "u8", "float", "f32", "f64", "bool", "bits", "mask"];
        plain.contains(&on) || on.ends_with("[T, M]") || VECTORS.iter().any(|v| v.name == on)
    };
    let name = |row: &str| row[3..].split(['(', '[']).next() == Some(method);
    METHODS.iter().filter(|m| number(m.on)).any(|m| m.rows.iter().any(|r| name(r)) || m.also.split_whitespace().any(|a| a == method))
}

/// Methods every value has through derived traits and the Rust prelude.
pub const ON_EVERY_TYPE: &str = "clone clone_from clone_into eq ne into try_into to_owned borrow borrow_mut type_id fmt smp_inspect";

pub const METHODS: &[Methods] = &[
    Methods {
        on: "int",
        rows: &[
            "fn wrapping_add(o: Self) Self", "fn wrapping_sub(o: Self) Self", "fn wrapping_mul(o: Self) Self",
            "fn wrapping_div(o: Self) Self", "fn wrapping_rem(o: Self) Self", "fn wrapping_neg() Self",
            "fn wrapping_shl(k: u32) Self", "fn wrapping_shr(k: u32) Self", "fn wrapping_pow(e: u32) Self",
            "fn saturating_add(o: Self) Self", "fn saturating_sub(o: Self) Self", "fn saturating_mul(o: Self) Self",
            "fn saturating_div(o: Self) Self", "fn saturating_pow(e: u32) Self",
            "fn checked_add(o: Self) Self?", "fn checked_sub(o: Self) Self?", "fn checked_mul(o: Self) Self?",
            "fn checked_div(o: Self) Self?", "fn checked_rem(o: Self) Self?", "fn checked_neg() Self?",
            "fn checked_shl(k: u32) Self?", "fn checked_shr(k: u32) Self?", "fn checked_pow(e: u32) Self?",
            "fn rotate_left(k: u32) Self", "fn rotate_right(k: u32) Self", "fn swap_bytes() Self", "fn reverse_bits() Self",
            "fn count_ones() u32", "fn count_zeros() u32", "fn leading_zeros() u32", "fn leading_ones() u32",
            "fn trailing_zeros() u32", "fn trailing_ones() u32",
            "fn pow(e: u32) Self", "fn div_euclid(o: Self) Self", "fn rem_euclid(o: Self) Self", "fn isqrt() Self",
            "fn ilog2() u32", "fn ilog10() u32", "fn ilog(base: Self) u32",
            "fn min(o: Self) Self", "fn max(o: Self) Self", "fn clamp(lo: Self, hi: Self) Self",
            "fn to_string() str", "fn clone() Self",
        ],
        statics: &["fn from_str_radix(s: Any, radix: u32) Any"],
        also: "checked_div_euclid checked_ilog checked_ilog10 checked_ilog2 checked_rem_euclid cmp format_into ge \
gt highest_one isolate_highest_one isolate_lowest_one le lowest_one lt midpoint overflowing_add \
overflowing_div overflowing_div_euclid overflowing_mul overflowing_neg overflowing_pow overflowing_rem \
overflowing_rem_euclid overflowing_shl overflowing_shr overflowing_sub partial_cmp strict_add strict_div \
strict_div_euclid strict_mul strict_neg strict_pow strict_rem strict_rem_euclid strict_shl strict_shr \
strict_sub to_be to_be_bytes to_le to_le_bytes to_ne_bytes unbounded_shl unbounded_shr \
wrapping_div_euclid wrapping_rem_euclid",
    },
    Methods {
        on: "signed",
        rows: &[
            "fn abs() Self", "fn signum() Self", "fn wrapping_abs() Self", "fn saturating_abs() Self", "fn saturating_neg() Self",
            "fn checked_abs() Self?", "fn is_negative() bool", "fn is_positive() bool",
        ],
        statics: &[],
        also: "abs_diff cast_unsigned checked_add_unsigned checked_isqrt checked_sub_unsigned overflowing_abs \
overflowing_add_unsigned overflowing_sub_unsigned saturating_add_unsigned saturating_sub_unsigned strict_abs \
strict_add_unsigned strict_sub_unsigned unsigned_abs wrapping_add_unsigned \
wrapping_sub_unsigned",
    },
    Methods {
        on: "unsigned",
        rows: &[
            "fn is_power_of_two() bool", "fn next_power_of_two() Self", "fn checked_next_power_of_two() Self?",
            "fn div_ceil(o: Self) Self", "fn next_multiple_of(o: Self) Self", "fn abs_diff(o: Self) Self",
        ],
        statics: &[],
        also: "bit_width borrowing_sub carrying_add carrying_mul carrying_mul_add cast_signed checked_add_signed \
checked_next_multiple_of checked_signed_diff checked_sub_signed is_multiple_of overflowing_add_signed \
overflowing_sub_signed saturating_add_signed saturating_sub_signed strict_add_signed strict_sub_signed \
wrapping_add_signed wrapping_sub_signed",
    },
    Methods {
        on: "u8",
        rows: &[],
        statics: &[],
        also: "eq_ignore_ascii_case escape_ascii is_ascii is_ascii_alphabetic is_ascii_alphanumeric is_ascii_control \
is_ascii_digit is_ascii_graphic is_ascii_hexdigit is_ascii_lowercase is_ascii_punctuation is_ascii_uppercase \
is_ascii_whitespace make_ascii_lowercase make_ascii_uppercase to_ascii_lowercase to_ascii_uppercase",
    },
    Methods {
        on: "float",
        rows: &[
            "fn floor() Self", "fn ceil() Self", "fn round() Self", "fn trunc() Self", "fn fract() Self", "fn abs() Self",
            "fn round_ties_even() Self", "fn signum() Self", "fn sqrt() Self", "fn cbrt() Self", "fn recip() Self",
            "fn exp() Self", "fn exp2() Self", "fn exp_m1() Self", "fn ln() Self", "fn ln_1p() Self", "fn log2() Self",
            "fn log10() Self", "fn log(base: Self) Self",
            "fn sin() Self", "fn cos() Self", "fn tan() Self", "fn asin() Self", "fn acos() Self", "fn atan() Self",
            "fn sinh() Self", "fn cosh() Self", "fn tanh() Self", "fn asinh() Self", "fn acosh() Self", "fn atanh() Self",
            "fn atan2(o: Self) Self", "fn hypot(o: Self) Self", "fn copysign(o: Self) Self",
            "fn to_degrees() Self", "fn to_radians() Self",
            "fn powi(n: i32) Self", "fn powf(n: Self) Self", "fn mul_add(a: Self, b: Self) Self",
            "fn min(o: Self) Self", "fn max(o: Self) Self", "fn clamp(lo: Self, hi: Self) Self",
            "fn div_euclid(o: Self) Self", "fn rem_euclid(o: Self) Self",
            "fn is_nan() bool", "fn is_finite() bool", "fn is_infinite() bool", "fn is_normal() bool",
            "fn is_sign_negative() bool", "fn is_sign_positive() bool", "fn flush() Self",
            "fn to_string() str", "fn clone() Self",
        ],
        statics: &[],
        also: "abs_sub algebraic_add algebraic_div algebraic_mul algebraic_rem algebraic_sub classify ge gt is_subnormal le \
lt midpoint next_down next_up partial_cmp sin_cos to_be_bytes to_bits to_le_bytes \
to_ne_bytes total_cmp",
    },
    Methods { on: "f32", rows: &["fn to_bits() u32"], statics: &["fn from_bits(b: u32) f32"], also: "" },
    Methods { on: "f64", rows: &["fn to_bits() u64"], statics: &["fn from_bits(b: u64) f64"], also: "" },
    Methods { on: "bool", rows: &["fn to_string() str", "fn clone() Self"], statics: &[], also: "clamp cmp ge gt le lt max min ok_or ok_or_else partial_cmp then then_some toggle" },
    Methods {
        on: "str",
        rows: &[
            "fn len() usize", "fn is_empty() bool", "fn clone() Self", "fn to_string() str", "fn as_str() str",
            "fn to_uppercase() str", "fn to_lowercase() str", "fn repeat(n: usize) str", "fn trim() str",
            "fn as_bytes() []u8", "fn into_bytes() Vec[u8]", "fn clear()", "fn truncate(n: usize)", "fn push_str(s: Any)", "fn contains(s: Any) bool",
            "fn starts_with(s: Any) bool", "fn ends_with(s: Any) bool",
        ],
        statics: &["fn new() str", "fn with_capacity(n: usize) str", "fn from(s: Any) str"],
        also: "as_mut as_mut_ptr as_mut_str as_ptr as_ref bytes capacity ceil_char_boundary \
char_indices chars clamp cmp drain encode_utf16 eq_ignore_ascii_case escape_debug escape_default \
escape_unicode extend extend_from_within find floor_char_boundary ge get get_mut \
gt insert insert_str into_boxed_str into_raw_parts is_ascii is_char_boundary le leak lines \
lines_any lt make_ascii_lowercase make_ascii_uppercase match_indices matches max min parse partial_cmp pop \
push remove replace replace_range replacen reserve reserve_exact retain rfind rmatch_indices rmatches rsplit \
rsplit_once rsplit_terminator rsplitn shrink_to shrink_to_fit split \
split_ascii_whitespace split_at split_at_checked split_at_mut split_at_mut_checked split_inclusive split_off \
split_once split_terminator split_whitespace splitn strip_circumfix strip_prefix strip_suffix substr_range \
to_ascii_lowercase to_ascii_uppercase trim_ascii trim_ascii_end trim_ascii_start trim_end trim_end_matches \
trim_left trim_left_matches trim_matches trim_prefix trim_right trim_right_matches trim_start \
trim_start_matches trim_suffix try_reserve try_reserve_exact",
    },
    Methods {
        on: "Vec[T]",
        rows: &[
            "fn push(x: T)", "fn pop() T?", "fn insert(i: usize, x: T)", "fn remove(i: usize) T", "fn swap_remove(i: usize) T",
            "fn truncate(n: usize)", "fn clear()", "fn reserve(n: usize)", "fn capacity() usize", "fn resize[T: Clone](n: usize, x: T)",
            "fn extend_from_slice[T: Clone](o: []T)", "fn split_off(n: usize) Self", "fn dedup[T: Eq]()",
            "fn as_slice() []T", "fn as_mut_slice() []T", "fn clone[T: Clone]() Self",
        ],
        statics: &["fn new() Vec[T]", "fn with_capacity(n: usize) Vec[T]"],
        also: "allocator append dedup_by dedup_by_key drain drop extend extend_from_within extract_if insert_mut \
into_boxed_slice into_parts into_parts_with_allocator into_raw_parts into_raw_parts_with_allocator leak \
pop_if push_mut reserve_exact resize_with retain retain_mut shrink_to shrink_to_fit \
spare_capacity_mut splice try_reserve try_reserve_exact",
    },
    // Also every method of `Vec[T]` that is not above.
    Methods {
        on: "[]T",
        rows: &[
            "fn len() usize", "fn is_empty() bool", "fn sort[T: Sort]()", "fn sort_f64()", "fn reverse()", "fn swap(i: usize, j: usize)",
            "fn first[T: Clone]() T?", "fn last[T: Clone]() T?", "fn get[T: Clone](i: usize) T?", "fn contains[T: Eq](x: T) bool",
            "fn fill[T: Clone](x: T)", "fn copy_from_slice[T: Copy](o: []T)", "fn clone_from_slice[T: Clone](o: []T)", "fn rotate_left(k: usize)", "fn rotate_right(k: usize)",
            "fn is_sorted[T: Ord]() bool", "fn to_vec[T: Clone]() Vec[T]", "fn repeat[T: Copy](n: usize) Vec[T]",
        ],
        statics: &[],
        also: "array_windows as_array as_chunks as_chunks_mut \
as_mut as_mut_array as_mut_ptr as_mut_ptr_range as_ptr as_ptr_range as_rchunks \
as_rchunks_mut as_ref binary_search binary_search_by binary_search_by_key chunk_by chunk_by_mut chunks \
chunks_exact chunks_exact_mut chunks_mut clamp cmp concat connect copy_within element_offset ends_with \
eq_ignore_ascii_case escape_ascii fill_with first_chunk first_chunk_mut first_mut ge get_disjoint_mut \
get_mut gt into_iter is_ascii is_sorted_by \
is_sorted_by_key iter iter_mut join last_chunk last_chunk_mut last_mut le lt make_ascii_lowercase \
make_ascii_uppercase max min partial_cmp partition_point rchunks rchunks_exact rchunks_exact_mut rchunks_mut \
rsplit rsplit_mut rsplitn rsplitn_mut select_nth_unstable select_nth_unstable_by select_nth_unstable_by_key \
sort_by sort_by_cached_key sort_by_key sort_unstable sort_unstable_by sort_unstable_by_key split split_at \
split_at_checked split_at_mut split_at_mut_checked split_first \
split_first_chunk split_first_chunk_mut split_first_mut split_inclusive split_inclusive_mut split_last \
split_last_chunk split_last_chunk_mut split_last_mut split_mut split_off split_off_first split_off_first_mut \
split_off_last split_off_last_mut split_off_mut splitn splitn_mut starts_with strip_circumfix strip_prefix \
strip_suffix subslice_range swap_with_slice to_ascii_lowercase to_ascii_uppercase trim_ascii trim_ascii_end \
trim_ascii_start trim_prefix trim_suffix utf8_chunks windows",
    },
    Methods {
        on: "Option[T]",
        rows: &[
            "fn is_some() bool", "fn is_none() bool", "fn unwrap() T", "fn unwrap_or(x: T) T", "fn unwrap_or_default[T: Default]() T",
            "fn expect(msg: Any) T", "fn ok_or[E](e: E) T!E", "fn or(o: Self) Self", "fn xor(o: Self) Self", "fn take() Self",
            "fn replace(x: T) Self", "fn clone[T: Clone]() Self",
        ],
        statics: &[],
        also: "and and_then as_deref as_deref_mut as_mut as_mut_slice as_ref as_slice clamp cloned cmp copied filter \
flatten ge get_or_insert get_or_insert_default get_or_insert_with gt insert inspect into_iter is_none_or \
is_some_and iter iter_mut le lt map map_or map_or_default map_or_else max min ok_or_else or_else partial_cmp \
take_if transpose unwrap_or_else unzip zip",
    },
    Methods {
        on: "Result[T, E]",
        rows: &[
            "fn is_ok() bool", "fn is_err() bool", "fn unwrap[E: Debug]() T", "fn unwrap_err[T: Debug]() E", "fn unwrap_or(x: T) T",
            "fn unwrap_or_default[T: Default]() T", "fn expect[E: Debug](msg: Any) T", "fn ok() T?", "fn err() E?",
            "fn clone[T: Clone, E: Clone]() Self",
        ],
        statics: &[],
        also: "and and_then as_deref as_deref_mut as_mut as_ref clamp cloned cmp copied expect_err flatten ge gt inspect \
inspect_err into_iter is_err_and is_ok_and iter iter_mut le lt map map_err map_or map_or_default map_or_else \
max min or or_else partial_cmp transpose unwrap_or_else",
    },
    on("Clock", &["fn now_ms() u64", "fn advance_ms(dt: u64) u64"]),
    on("Rng", &["fn next_u64() u64", "fn range_i64(lo: i64, hi: i64) i64", "fn next_f32() f32"]),
    on("Io", &[
        "fn sleep_ms(dt: u64)", "fn send(chan: str, msg: str) bool", "fn recv(chan: str, timeout_ms: u64) str!str",
        "fn spawn(body: Any) Task[Any]", "fn join[T](t: Task[T]) T",
    ]),
    on("Task[T]", &["fn join() T"]),
    on("SmpScopeHandle[T]", &["fn join() T"]),
    on("SmpCpuScope", &["fn spawn(body: Any) SmpScopeHandle[Any]"]),
    Methods {
        on: "Signal[T: Eq + Clone]",
        rows: &["fn get() T", "fn set(next: T) bool", "fn version() u64"],
        statics: &["fn new(v: T) Signal[T]"],
        also: "",
    },
    Methods {
        on: "DetMap[K: Sort + Clone, V: Clone]",
        rows: &[
            "fn insert(k: K, v: V) V?", "fn get(k: K) V?", "fn get_ref(k: Any) V?", "fn get_or(k: K, default: V) V",
            "fn remove(k: K) V?", "fn contains_key(k: K) bool", "fn len() usize", "fn is_empty() bool", "fn keys() Vec[K]",
            "fn iter() Any",
        ],
        statics: &["fn new() DetMap[K, V]"],
        also: "",
    },
    Methods {
        on: "FastDetMap[K: Hash + Clone, V: Clone]",
        rows: &[
            "fn insert(k: K, v: V) V?", "fn get(k: K) V?", "fn get_or(k: K, default: V) V", "fn contains_key(k: K) bool",
            "fn len() usize",
        ],
        statics: &["fn new() FastDetMap[K, V]"],
        also: "",
    },
    Methods {
        on: "Arena[T: Clone]",
        rows: &[
            "fn insert(v: T) Id[T]", "fn get(id: Id[T]) T?", "fn get_or(id: Id[T], default: T) T", "fn set(id: Id[T], v: T) bool",
            "fn remove(id: Id[T]) T?", "fn contains(id: Id[T]) bool", "fn live_len() usize", "fn clear()",
        ],
        statics: &["fn new() Arena[T]"],
        also: "",
    },
    Methods {
        on: "DenseArena[T: Clone]",
        rows: &[
            "fn insert(v: T) Id[T]", "fn get(id: Id[T]) T?", "fn get_or(id: Id[T], default: T) T", "fn set(id: Id[T], v: T) bool",
            "fn remove(id: Id[T]) T?", "fn contains(id: Id[T]) bool", "fn live_len() usize", "fn clear()", "fn len() usize",
            "fn is_empty() bool", "fn as_slice() []T",
        ],
        statics: &["fn new() DenseArena[T]"],
        also: "",
    },
    on("StridedView1[T: Copy]", &[
        "fn at(i: usize) T", "fn slice(s: Any, e: Any, step: isize, inclusive: bool) Self", "fn is_c_contiguous() bool",
        "fn to_vec() Vec[T]", "fn to_owned() Vec[T]",
    ]),
    on("StridedView2[T: Copy]", &[
        "fn at(r: usize, c: usize) T", "fn row(r: usize) StridedView1[T]", "fn is_c_contiguous() bool", "fn to_vec() Vec[T]",
        "fn to_owned() Vec[T]",
        "fn slice_2d(rs: Any, re: Any, rstep: isize, rinc: bool, cs: Any, ce: Any, cstep: isize, cinc: bool) Self",
    ]),
    on("ViewMut[T]", &[
        "fn len() usize", "fn split_at(mid: usize) ViewPair[T]", "fn get[T: Copy](i: usize) T", "fn set(i: usize, v: T)",
    ]),
    on("ViewPair[T]", &[]),
    on("JsonVal", &["fn to_json() str", "fn as_str() str"]),
    Methods { on: "Sampler", rows: &[], statics: &["fn linear() Sampler", "fn nearest() Sampler"], also: "" },
    Methods {
        on: "Tex2D",
        rows: &[
            "fn set_pixel(x: u32, y: u32, v: Vec4)", "fn load(xy: Vec2u, lod: u32) Vec4",
            "fn sample_level(s: Sampler, uv: Vec2, lod: f32) Vec4",
        ],
        statics: &["fn new(width: u32, height: u32) Tex2D", "fn from_rgba(width: u32, height: u32, data: Vec[Vec4]) Tex2D"],
        also: "",
    },
    Methods {
        on: "Tex3D",
        rows: &[
            "fn set_voxel(x: u32, y: u32, z: u32, v: Vec4)", "fn load(xyz: Vec3u, lod: u32) Vec4",
            "fn sample_level(s: Sampler, uvw: Vec3, lod: f32) Vec4",
        ],
        statics: &["fn new(width: u32, height: u32, depth: u32) Tex3D"],
        also: "",
    },
    Methods {
        on: "StorageTex2D",
        rows: &["fn store(xy: Vec2u, val: Vec4)", "fn load(xy: Vec2u) Vec4"],
        statics: &["fn new(width: u32, height: u32) StorageTex2D"],
        also: "",
    },
    Methods {
        on: "PlaneSim",
        rows: &[
            "fn reduce_sum(lanes: []f32) f32", "fn prefix_sum(lanes: []f32) Vec[f32]",
            "fn shuffle(lanes: []f32, src_lane: usize) f32", "fn ballot(preds: []bool) Any",
        ],
        statics: &["fn new(width: usize) PlaneSim", "fn with_active(width: usize, active_mask: Any) PlaneSim"],
        also: "",
    },
    Methods {
        on: "GpuGraphBuilder",
        rows: &[
            "fn up(data: Vec[f32]) DevBuf", "fn alloc(len: usize) DevBuf",
            "fn dispatch_1d(kernel: str, input: DevBuf, output: DevBuf, body: Any)", "fn down(buf: DevBuf) DevBuf",
        ],
        statics: &["fn new() GpuGraphBuilder"],
        also: "",
    },
    on("GpuGraph", &["fn node_count() usize", "fn to_dag_json() str", "fn join() Vec[f32]"]),
    Methods {
        on: "F16",
        rows: &["fn to_f32() f32", "fn to_bits() u16"],
        statics: &["fn from_f32(v: f32) F16", "fn from_bits(b: u16) F16"],
        also: "",
    },
    Methods { on: "Bf16", rows: &["fn to_f32() f32", "fn to_bits() u16"], statics: &["fn from_f32(v: f32) Bf16"], also: "" },
    Methods {
        on: "F8E4",
        rows: &["fn to_f32() f32", "fn to_bits() u8"],
        statics: &["fn from_f32(v: f32) F8E4", "fn from_f32_ovf(v: f32) F8E4", "fn from_f32_sat(v: f32, saturate: bool) F8E4"],
        also: "",
    },
    Methods {
        on: "F8E5",
        rows: &["fn to_f32() f32", "fn to_bits() u8"],
        statics: &["fn from_f32(v: f32) F8E5", "fn from_f32_sat(v: f32, saturate: bool) F8E5"],
        also: "",
    },
    Methods {
        on: "vector[T, M]",
        rows: &[
            "fn store(xs: []T, at: usize)", "fn lane(i: usize) T", "fn with_lane(i: usize, x: T) Self",
            "fn add(o: Self) Self", "fn sub(o: Self) Self", "fn min(o: Self) Self", "fn max(o: Self) Self",
            "fn hmin() T", "fn hmax() T",
            "fn eq(o: Self) M", "fn ne(o: Self) M", "fn lt(o: Self) M", "fn le(o: Self) M", "fn gt(o: Self) M", "fn ge(o: Self) M",
        ],
        statics: &["fn splat(x: T) Self", "fn load(xs: []T, at: usize) Self"],
        also: "",
    },
    Methods {
        on: "lanes2[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize) Self",
        ],
        statics: &["fn new(a: T, b: T) Self"],
        also: "",
    },
    Methods {
        on: "lanes4[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize, c: usize, d: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize, c: usize, d: usize) Self",
            "fn pack(m: M) Self",
        ],
        statics: &["fn new(a: T, b: T, c: T, d: T) Self", "fn gather[I: Places](xs: []T, at: I) Self"],
        also: "",
    },
    Methods {
        on: "lanes8[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) Self",
        ],
        statics: &["fn new(a: T, b: T, c: T, d: T, e: T, f: T, g: T, h: T) Self"],
        also: "",
    },
    Methods {
        on: "lanes16[T, M]",
        rows: &[
            "fn swizzle(a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize, a12: usize, a13: usize, a14: usize, a15: usize) Self",
            "fn shuffle(w: Self, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize, a12: usize, a13: usize, a14: usize, a15: usize) Self",
        ],
        statics: &["fn new(a0: T, a1: T, a2: T, a3: T, a4: T, a5: T, a6: T, a7: T, a8: T, a9: T, a10: T, a11: T, a12: T, a13: T, a14: T, a15: T) Self"],
        also: "",
    },
    on("float vector[T, M]", &[
        "fn mul(o: Self) Self", "fn div(o: Self) Self", "fn neg() Self", "fn abs() Self", "fn sqrt() Self",
        "fn floor() Self", "fn ceil() Self", "fn trunc() Self", "fn round_even() Self", "fn clamp(lo: Self, hi: Self) Self",
        "fn hsum() T", "fn flush() Self",
        "fn sin() Self", "fn cos() Self", "fn tan() Self", "fn sin_cos() SinCos[Self]",
        "fn exp() Self", "fn exp2() Self", "fn ln() Self", "fn log2() Self",
    ]),
    on("int32 vector[T, M]", &["fn mul(o: Self) Self", "fn shl(k: u32) Self", "fn shr(k: u32) Self", "fn hsum() T"]),
    on("bits", &["fn and(o: Self) Self", "fn or(o: Self) Self", "fn xor(o: Self) Self", "fn not() Self"]),
    Methods {
        on: "mask",
        rows: &[
            "fn select[V](a: V, b: V) V", "fn any() bool", "fn all() bool", "fn bitmask() u32", "fn lane(i: usize) bool",
            "fn count() u32",
        ],
        statics: &["fn splat(b: bool) Self"],
        also: "",
    },
    Methods {
        on: "F32x4",
        rows: &[
            "fn fma(b: Self, c: Self) Self", "fn to_i32() I32x4", "fn to_bits() U32x4", "fn widen_lo() F64x2", "fn widen_hi() F64x2",
            "fn to_u32() U32x4", "fn pow(y: Self) Self", "fn atan2(x: Self) Self", "fn asin() Self", "fn acos() Self",
        ],
        statics: &["fn from_bits(b: U32x4) Self", "fn narrow(lo: F64x2, hi: F64x2) Self"],
        also: "",
    },
    on("F64x2", &["fn to_i32() I32x4"]),
    on("I32x4", &[
        "fn neg() Self", "fn abs() Self", "fn to_f32() F32x4", "fn to_u32() U32x4", "fn to_f64_lo() F64x2", "fn to_f64_hi() F64x2",
    ]),
    Methods {
        on: "U32x4",
        rows: &["fn rotate_left(k: u32) Self", "fn to_i32() I32x4", "fn to_f32() F32x4", "fn to_bytes() U8x16"],
        statics: &["fn from_bytes(b: U8x16) Self"],
        also: "",
    },
    Methods {
        on: "I16x8",
        rows: &[
            "fn mul(o: Self) Self", "fn neg() Self", "fn abs() Self", "fn sat_add(o: Self) Self", "fn sat_sub(o: Self) Self",
            "fn shl(k: u32) Self", "fn shr(k: u32) Self", "fn ushr(k: u32) Self", "fn dot(o: Self) I32x4",
            "fn widen_lo() I32x4", "fn widen_hi() I32x4", "fn hsum() i32",
        ],
        statics: &["fn narrow(lo: I32x4, hi: I32x4) Self"],
        also: "",
    },
    Methods {
        on: "U8x16",
        rows: &[
            "fn sat_add(o: Self) Self", "fn sat_sub(o: Self) Self", "fn avg(o: Self) Self",
            "fn widen_lo() I16x8", "fn widen_hi() I16x8", "fn hsum() u32",
        ],
        statics: &["fn narrow(lo: I16x8, hi: I16x8) Self"],
        also: "",
    },
];

/// Methods of the `Soa_<Struct>` container that `@soa` makes. `T` is the struct.
pub const SOA_METHODS: Methods = Methods {
    on: "SoaVec[T]",
    rows: &[
        "fn len() usize", "fn is_empty() bool", "fn push(v: T)", "fn pop() T?", "fn get(i: usize) T", "fn set(i: usize, v: T)",
        "fn swap_remove(i: usize) T",
    ],
    statics: &["fn new() SoaVec[T]", "fn with_capacity(n: usize) SoaVec[T]"],
    also: "",
};

/// Methods of a struct with a `..rest` field.
pub const OPEN_RECORD_METHODS: Methods = Methods {
    on: "Self",
    rows: &[
        "fn set_extra(k: Any, v: Any) bool", "fn get_extra(k: Any) str?", "fn has_extra(k: Any) bool", "fn to_json() str",
    ],
    statics: &["fn from_json(s: Any) Self!str"],
    also: "",
};

/// What a call of a method does with its receiver.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelfUse {
    Read,
    Change,
    /// The receiver is used up, unless it copies by itself.
    Take,
}

/// Receiver, the methods that change it, the methods that use it up. All others only read, and so does
/// everything on a type that is not here. A test in `typeck.rs` asks rustc about the rows above.
const SELF_USES: &[(&str, &str, &str)] = &[
    ("Vec",
     "push pop insert remove swap_remove truncate clear reserve resize extend_from_slice split_off dedup as_mut_slice append \
dedup_by dedup_by_key drain extend extend_from_within retain retain_mut reserve_exact resize_with set_len shrink_to \
shrink_to_fit splice extract_if pop_if",
     "into_iter into_boxed_slice leak"),
    // Also those of `Vec`, which is a slice too.
    ("[]",
     "sort sort_f64 reverse swap fill copy_from_slice clone_from_slice rotate_left rotate_right copy_within fill_with sort_by \
sort_by_key sort_by_cached_key sort_unstable sort_unstable_by sort_unstable_by_key iter_mut get_mut first_mut last_mut \
chunks_mut chunks_exact_mut split_at_mut split_first_mut split_last_mut select_nth_unstable swap_with_slice as_mut_ptr",
     ""),
    ("str",
     "clear push push_str insert insert_str pop remove truncate retain drain extend replace_range make_ascii_lowercase \
make_ascii_uppercase as_mut_str reserve shrink_to_fit",
     "into_bytes into_boxed_str leak"),
    ("Option",
     "take replace insert get_or_insert get_or_insert_with get_or_insert_default as_mut iter_mut take_if",
     "unwrap unwrap_or unwrap_or_default unwrap_or_else expect ok_or ok_or_else or or_else xor and and_then filter flatten map \
map_or map_or_else map_or_default into_iter zip unzip transpose is_some_and is_none_or inspect max min clamp"),
    ("Result",
     "as_mut iter_mut",
     "unwrap unwrap_err unwrap_or unwrap_or_default unwrap_or_else expect expect_err ok err or or_else and and_then flatten \
map map_err map_or map_or_else map_or_default into_iter transpose is_ok_and is_err_and inspect inspect_err max min clamp"),
    ("DetMap", "insert remove", ""),
    ("FastDetMap", "insert", ""),
    ("Arena", "insert set remove clear", ""),
    ("DenseArena", "insert set remove clear", ""),
    ("Signal", "set", ""),
    ("SoaVec", "push pop set swap_remove", ""),
    ("ViewMut", "set", "split_at"),
    ("Task", "", "join"),
    ("SmpScopeHandle", "", "join"),
    ("Tex2D", "set_pixel", ""),
    ("Tex3D", "set_voxel", ""),
    ("StorageTex2D", "store", ""),
    ("GpuGraphBuilder", "up alloc dispatch_1d down", ""),
    ("GpuGraph", "", "join"),
];

/// `on` is the name of the type: `Vec`, `[]`, `str`, `Option`, `Result`, or that of a runtime type.
pub fn self_use(on: &str, method: &str) -> SelfUse {
    let has = |list: &str| list.split_whitespace().any(|m| m == method);
    for (name, changes, takes) in SELF_USES {
        if *name == on || (on == "Vec" && *name == "[]") {
            if has(changes) {
                return SelfUse::Change;
            }
            if has(takes) {
                return SelfUse::Take;
            }
        }
    }
    SelfUse::Read
}

/// The argument is only read, so codegen passes `&x`: keys that are looked up, and text.
pub fn borrows_arg(on: &str, method: &str, i: usize) -> bool {
    match on {
        "str" => matches!(
            method,
            "contains" | "starts_with" | "ends_with" | "push_str" | "find" | "rfind" | "split" | "rsplit" | "split_once" | "rsplit_once"
                | "matches" | "trim_start_matches" | "trim_end_matches" | "strip_prefix" | "strip_suffix" | "replace" | "replacen"
                | "eq_ignore_ascii_case"
        ) || (method == "insert_str" && i == 1),
        "Option" | "Result" => method == "expect" || method == "expect_err",
        "DetMap" | "FastDetMap" => i == 0 && matches!(method, "get" | "get_or" | "remove" | "contains_key"),
        "Vec" | "[]" => i == 0 && method == "contains",
        "Io" => method == "send" || (method == "recv" && i == 0),
        _ => matches!(method, "set_extra" | "get_extra" | "has_extra") || (method == "dispatch_1d" && i == 0),
    }
}

/// Functions that only look at their arguments.
pub fn reads_args(name: &str) -> bool {
    matches!(name, "print" | "println" | "inspect" | "copy" | "view_1d" | "view_2d" | "broadcast_2d" | "broadcast_add_2d" | "buggify" | "dst_fault")
}

/// Functions that only look at their first argument.
pub fn reads_first(name: &str) -> bool {
    name.starts_with("tex_") && name != "tex_store_2d"
}

pub fn is_number_type(name: &str) -> bool {
    matches!(name, "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")
}

/// Whether a value of a runtime type copies by itself. `None`: not known.
pub fn copies(name: &str) -> Option<bool> {
    const COPY: &[&str] = &[
        "Fs", "Net", "Gpu", "CpuPool", "Clock", "Rng", "Io", "Vec2", "Vec3", "Vec4", "Vec2u", "Vec3u", "Sampler", "F16", "Bf16",
        "F8E4", "F8E5", "Id", "StridedView1", "StridedView2", "DevBuf", "SinCos",
    ];
    const OWN: &[&str] = &[
        "Signal", "DetMap", "FastDetMap", "Arena", "DenseArena", "Tex2D", "Tex3D", "StorageTex2D", "SoaVec", "ViewMut", "Task",
        "GpuGraphBuilder", "GpuGraph", "JsonVal",
    ];
    if COPY.contains(&name) || VECTORS.iter().any(|v| v.name == name) {
        Some(true)
    } else {
        OWN.contains(&name).then_some(false)
    }
}
