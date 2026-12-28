//! The one table of names a Schrimp program can use without declaring them: functions, types with
//! their fields, and methods per receiver type. `typeck.rs` reads it; docs can be made from it.
//!
//! Every row is a Schrimp signature, so adding a builtin is one line:
//! - two rows with the same name and another number of parameters are two ways to call it;
//! - `Self` is the receiver type, `T`/`K`/`V`/`E` are the type arguments of the receiver. The comment on
//!   `METHODS` has the other names that only stand here;
//! - `[T: Clone]` says what a type argument must be able to do, also one of the receiver: `fn sort[T: Sort]()`.
//!   Besides the bounds a program can write there are `Sort`, `Hash`, `Inspect`, `Places`, `Key`, `Item` and `Json`,
//!   see `abilities.rs`;
//! - `Any` is a value the type checker does not look at (closures of the functions for threads and the GPU,
//!   values that codegen casts to the right type).
//!
//! Everything reachable from user code in `runtime_prelude.rs` must have a row: a method that is
//! missing here is reported as undefined. The tests in `typeck.rs` check that, and that rustc
//! accepts a call of every row. A row with a parameter that only takes a closure, a `mut` slice or a
//! Rust string needs a call written by hand there. `scripts/fuzz-check-rustc.mjs --methods` calls every
//! method on every kind of receiver, and `smp query methods` prints the list that SPEC.md has.

/// The runtime types that let a program do something outside of its own numbers. Only `main`, a `test` and the
/// host have one to give, see `capabilities.rs`.
pub const CAPABILITIES: &[&str] = &["Fs", "Env", "Net", "Exec", "Screen", "Gpu", "CpuPool", "Clock", "Rng", "Io"];

/// Where a function may be called.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Anywhere,
    /// Kernels only.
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
        "fn embed_bytes(path: str) []u8",
        "fn embed_text(path: str) str",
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
        "fn dst_fs() Fs", "fn dst_disk_room(bytes: usize)",
        "fn dst_env() Env", "fn dst_set_env(name: str, value: str)",
        "fn dst_args(args: []str)", "fn dst_input(text: str)", "fn dst_output() str", "fn dst_errors() str",
        "fn dst_exec() Exec", "fn dst_program(words: str, gives: ExecOutcome)", "fn dst_ran() Vec[Command]",
        "fn dst_net() Net", "fn dst_reply(url: str, reply: HttpReply)", "fn dst_no_reply(url: str, why: str)",
        "fn dst_requests() Vec[HttpRequest]",
        "fn dst_screen() Screen", "fn dst_event(e: Event)", "fn dst_key(key: str)", "fn dst_typed(text: str)", "fn dst_click(x: i32, y: i32)",
        "fn dst_resize(width: usize, height: usize)", "fn dst_quiet()", "fn dst_frame() Frame?", "fn dst_title() str", "fn dst_cursor() str",
    ]),
    group("CPU threads", &[
        "fn cpu_scope[R](cpu: CpuPool, body: Fn[SmpCpuScope, R]) R",
        "fn cpu_parallel_for(cpu: CpuPool, n: usize, body: Any)",
        "fn cpu_parallel_chunks_mut(cpu: CpuPool, data: Any, body: Any)",
    ]),
    group("GPU", &[
        "fn gpu_graph(dev: Gpu, build: Fn[GpuGraphBuilder, void]) GpuGraph",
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

/// Variables every `gpu fn` has.
pub const GPU_VARS: &[&str] =
    &["tid", "gid_x", "gid_y", "lid_x", "lid_y", "lane_id", "sg_size", "gid", "lid"];

/// Runtime types with the fields user code can read. A type without fields here has private ones.
pub const TYPES: &[&str] = &[
    "struct Fs {}", "struct Env {}", "struct Net {}", "struct Exec {}", "struct Screen {}", "struct Gpu {}", "struct CpuPool {}", "struct Clock {}", "struct Rng {}", "struct Io {}",
    "struct Command { program: str, args: Vec[str], folder: str, env: Vec[str], input: Vec[u8], shown: bool, seconds: u32 }",
    "struct ExecOutcome { code: i32, out: Vec[u8], err: str }",
    "struct HttpRequest { method: str, url: str, headers: Vec[str], body: Vec[u8], seconds: u32, most: usize }",
    "struct HttpReply { code: u32, headers: Vec[str], body: Vec[u8] }",
    "struct Window {}",
    "enum Event { Close, Resize, Focus(bool), Key(KeyPress), KeyUp(KeyPress), Text(str), Move(MouseMove), Leave, Press(MouseButton), Release(MouseButton), Wheel(MouseWheel) }",
    "struct KeyPress { key: str, shift: bool, ctrl: bool, alt: bool, meta: bool, again: bool }",
    "struct MouseMove { x: i32, y: i32 }", "struct MouseButton { x: i32, y: i32, button: u32, times: u32 }", "struct MouseWheel { x: f32, y: f32 }",
    "struct Frame { width: usize, height: usize, pixels: Vec[u32] }",
    "struct Task[T] {}", "struct SmpScopeHandle[T] {}", "struct SmpCpuScope {}",
    "struct Vec2 { x: f32, y: f32 }", "struct Vec3 { x: f32, y: f32, z: f32 }",
    "struct Vec4 { x: f32, y: f32, z: f32, w: f32 }",
    "struct Vec2u { x: u32, y: u32 }", "struct Vec3u { x: u32, y: u32, z: u32 }",
    "struct Signal[T] {}", "struct DetMap[K, V] {}", "struct FastDetMap[K, V] {}",
    "struct Id[T] { idx: u32, generation: Any }", "struct Arena[T] {}", "struct DenseArena[T] {}",
    "struct StridedView1[T] { data: []T, offset: usize, len: usize, stride: isize }",
    "struct StridedView2[T] { data: []T, offset: usize, rows: usize, cols: usize, row_stride: isize, col_stride: isize }",
    "struct ViewMut[T] { slice: []T }", "struct ViewPair[T] { left: ViewMut[T], right: ViewMut[T] }",
    "enum JsonVal { Null, Bool(bool), Int(i64), UInt(u64), Float(f64), Str(str), List(Vec[JsonVal]), Object(Vec[JsonField]) }",
    "struct JsonField { name: str, value: JsonVal }",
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
    "Self", "Box", "char", "i128", "u128", "Dual", "View", "StridedView", "Buf", "StorageTex3D", "Host", "Dev",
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
    /// Receiver: a type, one of the classes `int`, `signed`, `unsigned`, `float`, one of the `groups` in
    /// `VECTORS`, or `*` for every type.
    pub on: &'static str,
    pub rows: &'static [&'static str],
    /// Functions called on the type itself: `F16::from_f32(x)`, and `String::new()` for `str`.
    pub statics: &'static [&'static str],
}

const fn on(on: &'static str, rows: &'static [&'static str]) -> Methods {
    Methods { on, rows, statics: &[] }
}

/// Whether numbers or vectors have this method. They all only read the value.
pub fn on_a_number(method: &str) -> bool {
    let number = |on: &str| {
        let plain = ["*", "int", "sized", "signed", "unsigned", "u8", "float", "f32", "f64", "bool", "bits", "mask"];
        plain.contains(&on) || on.ends_with("[T, M]") || VECTORS.iter().any(|v| v.name == on)
    };
    METHODS.iter().filter(|m| number(m.on)).any(|m| m.rows.iter().any(|r| row_name(r) == method))
}

/// The name in a row.
pub fn row_name(row: &str) -> &str {
    let row = row.strip_prefix("fn ").unwrap_or(row);
    row.split(['(', '[']).next().unwrap_or(row)
}

/// Besides types that a program can write, the rows here have:
/// - `Iter[T]`, an iterator, and `Pairs[K, V]`, one that gives two values at a time. They exist only inside a
///   chain of methods;
/// - `Fn[A, B, R]`, a closure `|a, b| ..` that gives an `R`. It is written where it is used;
/// - `Bytes`, a `[u8; N]` with the size of the number, and `Unsigned`, the unsigned type of that size.
pub const METHODS: &[Methods] = &[
    Methods {
        on: "*",
        rows: &["fn clone[Self: Clone]() Self", "fn to_json[Self: Json]() str"],
        statics: &["fn default[Self: Default]() Self", "fn from_json[Self: Json](s: str) Self!str"],
    },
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
            "fn ilog2() u32", "fn ilog10() u32", "fn ilog(base: Self) u32", "fn abs_diff(o: Self) Unsigned",
            "fn min(o: Self) Self", "fn max(o: Self) Self", "fn clamp(lo: Self, hi: Self) Self", "fn to_string() str",
        ],
        statics: &["fn from_str_radix(s: str, radix: u32) Self?"],
    },
    // Every number but `usize` and `isize`, which are not as large on every system.
    Methods {
        on: "sized",
        rows: &["fn to_le_bytes() Bytes", "fn to_be_bytes() Bytes"],
        statics: &["fn from_le_bytes(b: []u8) Self", "fn from_be_bytes(b: []u8) Self"],
    },
    on("signed", &[
        "fn abs() Self", "fn signum() Self", "fn wrapping_abs() Self", "fn saturating_abs() Self", "fn saturating_neg() Self",
        "fn checked_abs() Self?", "fn unsigned_abs() Unsigned", "fn is_negative() bool", "fn is_positive() bool",
    ]),
    on("unsigned", &[
        "fn is_power_of_two() bool", "fn next_power_of_two() Self", "fn checked_next_power_of_two() Self?",
        "fn div_ceil(o: Self) Self", "fn next_multiple_of(o: Self) Self",
    ]),
    on("u8", &[
        "fn is_ascii() bool", "fn is_ascii_alphabetic() bool", "fn is_ascii_alphanumeric() bool", "fn is_ascii_control() bool",
        "fn is_ascii_digit() bool", "fn is_ascii_graphic() bool", "fn is_ascii_hexdigit() bool", "fn is_ascii_lowercase() bool",
        "fn is_ascii_punctuation() bool", "fn is_ascii_uppercase() bool", "fn is_ascii_whitespace() bool",
        "fn to_ascii_lowercase() Self", "fn to_ascii_uppercase() Self",
    ]),
    on("float", &[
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
        "fn is_sign_negative() bool", "fn is_sign_positive() bool", "fn flush() Self", "fn to_string() str",
        "fn to_fixed(decimals: usize) str",
    ]),
    Methods { on: "f32", rows: &["fn to_bits() u32"], statics: &["fn from_bits(b: u32) f32"] },
    Methods { on: "f64", rows: &["fn to_bits() u64"], statics: &["fn from_bits(b: u64) f64"] },
    on("bool", &["fn to_string() str"]),
    Methods {
        on: "str",
        rows: &[
            "fn len() usize", "fn is_empty() bool", "fn to_string() str", "fn as_str() str", "fn url_encode() str", "fn to_uppercase() str", "fn to_lowercase() str",
            "fn repeat(n: usize) str", "fn trim() str", "fn trim_start() str", "fn trim_end() str", "fn replace(from: str, to: str) str",
            "fn pad_left(width: usize, fill: str) str", "fn pad_right(width: usize, fill: str) str",
            "fn contains(s: str) bool", "fn starts_with(s: str) bool", "fn ends_with(s: str) bool",
            "fn find(s: str) usize?", "fn rfind(s: str) usize?", "fn strip_prefix(s: str) str?", "fn strip_suffix(s: str) str?",
            "fn parse[N: Num]() N?", "fn as_bytes() []u8", "fn into_bytes() Vec[u8]",
            "fn bytes() Iter[u8]", "fn chars() Iter[u32]", "fn lines() Iter[str]", "fn split(sep: str) Iter[str]", "fn split_whitespace() Iter[str]",
            "fn clear()", "fn truncate(n: usize)", "fn push_str(s: str)",
        ],
        statics: &["fn new() str", "fn with_capacity(n: usize) str", "fn from(s: str) str", "fn from_utf8(b: Vec[u8]) str?"],
    },
    Methods {
        on: "Vec[T]",
        rows: &[
            "fn push(x: T)", "fn pop() T?", "fn insert(i: usize, x: T)", "fn remove(i: usize) T", "fn swap_remove(i: usize) T",
            "fn truncate(n: usize)", "fn clear()", "fn reserve(n: usize)", "fn capacity() usize", "fn resize[T: Clone](n: usize, x: T)",
            "fn extend_from_slice[T: Clone](o: []T)", "fn split_off(n: usize) Self", "fn dedup[T: Eq]()", "fn retain(f: Fn[T, bool])",
            "fn as_slice() []T", "fn as_mut_slice() []T",
        ],
        statics: &["fn new() Vec[T]", "fn with_capacity(n: usize) Vec[T]"],
    },
    // Also every method of `Vec[T]` that is not above.
    on("[]T", &[
        "fn len() usize", "fn is_empty() bool", "fn sort[T: Sort]()", "fn sort_by_key[K: Key](f: Fn[T, K])", "fn reverse()",
        "fn swap(i: usize, j: usize)",
        "fn first[T: Clone]() T?", "fn last[T: Clone]() T?", "fn get[T: Clone](i: usize) T?", "fn contains[T: Eq](x: T) bool",
        "fn starts_with[T: Eq](o: []T) bool", "fn ends_with[T: Eq](o: []T) bool",
        "fn binary_search[T: Sort](x: T) usize!usize", "fn partition_point(f: Fn[T, bool]) usize",
        "fn fill[T: Clone](x: T)", "fn copy_from_slice[T: Copy](o: []T)", "fn clone_from_slice[T: Clone](o: []T)",
        // From `xs[from..to]` to the place `at`.
        "fn copy_within[T: Copy](from: usize, to: usize, at: usize)",
        "fn rotate_left(k: usize)", "fn rotate_right(k: usize)",
        "fn is_sorted[T: Ord]() bool", "fn to_vec[T: Clone]() Vec[T]", "fn repeat[T: Copy](n: usize) Vec[T]",
        "fn iter[T: Item]() Iter[T]", "fn chunks(n: usize) Iter[[]T]", "fn chunks_exact(n: usize) Iter[[]T]", "fn windows(n: usize) Iter[[]T]",
        "fn to_json[T: Json]() str",
    ]),
    on("[]f32", &["fn sort_f32()"]),
    on("[]f64", &["fn sort_f64()"]),
    on("[]str", &["fn join(sep: str) str"]),
    on("Iter[T]", &[
        "fn map[U](f: Fn[T, U]) Iter[U]", "fn filter(f: Fn[T, bool]) Iter[T]", "fn enumerate() Pairs[usize, T]",
        "fn zip[U](o: Iter[U]) Pairs[T, U]", "fn rev() Iter[T]", "fn take(n: usize) Iter[T]", "fn skip(n: usize) Iter[T]",
        "fn step_by(n: usize) Iter[T]",
        "fn sum[T: Num]() T", "fn product[T: Num]() T", "fn min[T: Key]() T?", "fn max[T: Key]() T?", "fn count() usize",
        "fn any(f: Fn[T, bool]) bool", "fn all(f: Fn[T, bool]) bool", "fn fold[A](init: A, f: Fn[A, T, A]) A",
        "fn position(f: Fn[T, bool]) usize?", "fn find(f: Fn[T, bool]) T?", "fn nth(n: usize) T?", "fn collect() Vec[T]",
    ]),
    on("Pairs[K, V]", &[
        "fn map[U](f: Fn[K, V, U]) Iter[U]", "fn filter(f: Fn[K, V, bool]) Pairs[K, V]", "fn rev() Pairs[K, V]",
        "fn take(n: usize) Pairs[K, V]", "fn skip(n: usize) Pairs[K, V]", "fn step_by(n: usize) Pairs[K, V]", "fn count() usize",
        "fn any(f: Fn[K, V, bool]) bool", "fn all(f: Fn[K, V, bool]) bool", "fn fold[A](init: A, f: Fn[A, K, V, A]) A",
    ]),
    on("Option[T]", &[
        "fn is_some() bool", "fn is_none() bool", "fn is_some_and(f: Fn[T, bool]) bool", "fn unwrap() T", "fn unwrap_or(x: T) T",
        "fn unwrap_or_default[T: Default]() T", "fn unwrap_or_else(f: Fn[T]) T", "fn expect(msg: str) T", "fn ok_or[E](e: E) T!E",
        "fn or(o: Self) Self", "fn xor(o: Self) Self", "fn map[U](f: Fn[T, U]) U?", "fn and_then[U](f: Fn[T, Option[U]]) U?",
        "fn filter(f: Fn[T, bool]) Self",
        "fn take() Self", "fn replace(x: T) Self",
    ]),
    on("Result[T, E]", &[
        "fn is_ok() bool", "fn is_err() bool", "fn unwrap[E: Debug]() T", "fn unwrap_err[T: Debug]() E", "fn unwrap_or(x: T) T",
        "fn unwrap_or_default[T: Default]() T", "fn unwrap_or_else(f: Fn[E, T]) T", "fn expect[E: Debug](msg: str) T",
        "fn ok() T?", "fn err() E?", "fn map[U](f: Fn[T, U]) U!E", "fn map_err[F](f: Fn[E, F]) T!F",
        "fn and_then[U](f: Fn[T, Result[U, E]]) U!E",
    ]),
    on("Clock", &["fn now_ms() u64", "fn advance_ms(dt: u64) u64"]),
    on("Rng", &["fn next_u64() u64", "fn range_i64(lo: i64, hi: i64) i64", "fn next_f32() f32"]),
    on("Io", &[
        "fn sleep_ms(dt: u64)", "fn send(chan: str, msg: str) bool", "fn recv(chan: str, timeout_ms: u64) str!str",
        "fn spawn[T](body: Fn[T]) Task[T]", "fn join[T](t: Task[T]) T",
        "fn args() Vec[str]", "fn read_line() str?!str", "fn read_all() str!str",
        "fn print(text: str)", "fn println(text: str)", "fn eprint(text: str)", "fn eprintln(text: str)",
    ]),
    on("Env", &["fn var(name: str) str?"]),
    on("Fs", &[
        "fn read_text(path: str) str!str", "fn read_bytes(path: str) Vec[u8]!str",
        "fn read_part(path: str, from: u64, most: usize) Vec[u8]!str",
        "fn write_text(path: str, text: str) void!str", "fn write_bytes(path: str, data: []u8) void!str",
        "fn append_text(path: str, text: str) void!str", "fn append_bytes(path: str, data: []u8) void!str",
        "fn exists(path: str) bool", "fn is_dir(path: str) bool", "fn is_link(path: str) bool",
        "fn size(path: str) u64!str", "fn modified_ms(path: str) u64!str", "fn list(path: str) Vec[str]!str",
        "fn make_dir(path: str) void!str", "fn delete(path: str) void!str", "fn rename(from: str, to: str) void!str",
    ]),
    on("Exec", &[
        "fn run(program: str, args: []str) str!str", "fn show(program: str, args: []str) void!str",
        "fn outcome(command: Command) ExecOutcome!str",
    ]),
    Methods { on: "Command", rows: &[], statics: &["fn new(program: str, args: Vec[str]) Command"] },
    Methods { on: "ExecOutcome", rows: &["fn text() str!str"], statics: &["fn new(code: i32, out: str, err: str) ExecOutcome"] },
    on("Net", &["fn get(url: str) str!str", "fn send(request: HttpRequest) HttpReply!str"]),
    Methods {
        on: "HttpRequest",
        rows: &[],
        statics: &[
            "fn get(url: str) HttpRequest", "fn post(url: str, body: str) HttpRequest", "fn new(method: str, url: str) HttpRequest",
        ],
    },
    Methods {
        on: "HttpReply",
        rows: &["fn text() str!str", "fn header(name: str) str?"],
        statics: &["fn new(code: u32, body: str) HttpReply"],
    },
    on("Screen", &["fn open(title: str, width: usize, height: usize) Window!str"]),
    on("Window", &[
        "fn next() Event", "fn next_in(ms: u32) Event?", "fn show(pixels: []u32, width: usize)",
        "fn width() usize", "fn height() usize", "fn scale() f32", "fn set_title(title: str)", "fn set_cursor(name: str)",
        "fn clipboard() str", "fn set_clipboard(text: str)",
    ]),
    on("Task[T]", &["fn join() T"]),
    on("SmpScopeHandle[T]", &["fn join() T"]),
    on("SmpCpuScope", &["fn spawn[T](body: Fn[T]) SmpScopeHandle[T]"]),
    Methods {
        on: "Signal[T: Eq + Clone]",
        rows: &["fn get() T", "fn set(next: T) bool", "fn version() u64"],
        statics: &["fn new(v: T) Signal[T]"],
    },
    Methods {
        on: "DetMap[K: Sort + Clone, V: Clone]",
        rows: &[
            "fn insert(k: K, v: V) V?", "fn get(k: K) V?", "fn get_or(k: K, default: V) V",
            "fn remove(k: K) V?", "fn contains_key(k: K) bool", "fn len() usize", "fn is_empty() bool", "fn keys() Vec[K]",
            "fn iter() Pairs[K, V]",
        ],
        statics: &["fn new() DetMap[K, V]"],
    },
    Methods {
        on: "FastDetMap[K: Hash + Clone, V: Clone]",
        rows: &[
            "fn insert(k: K, v: V) V?", "fn get(k: K) V?", "fn get_or(k: K, default: V) V", "fn contains_key(k: K) bool",
            "fn len() usize",
        ],
        statics: &["fn new() FastDetMap[K, V]"],
    },
    Methods {
        on: "Arena[T: Clone]",
        rows: &[
            "fn insert(v: T) Id[T]", "fn get(id: Id[T]) T?", "fn get_or(id: Id[T], default: T) T", "fn set(id: Id[T], v: T) bool",
            "fn remove(id: Id[T]) T?", "fn contains(id: Id[T]) bool", "fn live_len() usize", "fn clear()",
        ],
        statics: &["fn new() Arena[T]"],
    },
    Methods {
        on: "DenseArena[T: Clone]",
        rows: &[
            "fn insert(v: T) Id[T]", "fn get(id: Id[T]) T?", "fn get_or(id: Id[T], default: T) T", "fn set(id: Id[T], v: T) bool",
            "fn remove(id: Id[T]) T?", "fn contains(id: Id[T]) bool", "fn live_len() usize", "fn clear()", "fn len() usize",
            "fn is_empty() bool", "fn as_slice() []T",
        ],
        statics: &["fn new() DenseArena[T]"],
    },
    on("StridedView1[T: Copy]", &[
        "fn at(i: usize) T", "fn slice(s: isize?, e: isize?, step: isize, inclusive: bool) Self", "fn is_c_contiguous() bool",
        "fn to_vec() Vec[T]", "fn to_owned() Vec[T]",
    ]),
    on("StridedView2[T: Copy]", &[
        "fn at(r: usize, c: usize) T", "fn row(r: usize) StridedView1[T]", "fn is_c_contiguous() bool", "fn to_vec() Vec[T]",
        "fn to_owned() Vec[T]",
        "fn slice_2d(rs: isize?, re: isize?, rstep: isize, rinc: bool, cs: isize?, ce: isize?, cstep: isize, cinc: bool) Self",
    ]),
    on("ViewMut[T]", &[
        "fn len() usize", "fn split_at(mid: usize) ViewPair[T]", "fn get[T: Copy](i: usize) T", "fn set(i: usize, v: T)",
    ]),
    on("ViewPair[T]", &[]),
    on("JsonVal", &[
        "fn get(name: str) JsonVal?", "fn at(i: usize) JsonVal?", "fn len() usize", "fn set(name: str, value: JsonVal) bool", "fn is_null() bool",
        "fn as_bool() bool?", "fn as_i64() i64?", "fn as_u64() u64?", "fn as_f64() f64?", "fn as_str() str?", "fn as_list() Vec[JsonVal]?",
        "fn as_object() Vec[JsonField]?",
    ]),
    Methods { on: "Sampler", rows: &[], statics: &["fn linear() Sampler", "fn nearest() Sampler"] },
    Methods {
        on: "Tex2D",
        rows: &[
            "fn set_pixel(x: u32, y: u32, v: Vec4)", "fn load(xy: Vec2u, lod: u32) Vec4",
            "fn sample_level(s: Sampler, uv: Vec2, lod: f32) Vec4",
        ],
        statics: &["fn new(width: u32, height: u32) Tex2D", "fn from_rgba(width: u32, height: u32, data: Vec[Vec4]) Tex2D"],
    },
    Methods {
        on: "Tex3D",
        rows: &[
            "fn set_voxel(x: u32, y: u32, z: u32, v: Vec4)", "fn load(xyz: Vec3u, lod: u32) Vec4",
            "fn sample_level(s: Sampler, uvw: Vec3, lod: f32) Vec4",
        ],
        statics: &["fn new(width: u32, height: u32, depth: u32) Tex3D"],
    },
    Methods {
        on: "StorageTex2D",
        rows: &["fn store(xy: Vec2u, val: Vec4)", "fn load(xy: Vec2u) Vec4"],
        statics: &["fn new(width: u32, height: u32) StorageTex2D"],
    },
    Methods {
        on: "PlaneSim",
        rows: &[
            "fn reduce_sum(lanes: []f32) f32", "fn prefix_sum(lanes: []f32) Vec[f32]",
            "fn shuffle(lanes: []f32, src_lane: usize) f32", "fn ballot(preds: []bool) [u32; 4]",
        ],
        statics: &["fn new(width: usize) PlaneSim", "fn with_active(width: usize, active_mask: u64) PlaneSim"],
    },
    Methods {
        on: "GpuGraphBuilder",
        rows: &[
            "fn up(data: Vec[f32]) DevBuf", "fn alloc(len: usize) DevBuf",
            "fn dispatch_1d(kernel: str, input: DevBuf, output: DevBuf, body: Fn[[]f32, []f32, void])", "fn down(buf: DevBuf) DevBuf",
        ],
        statics: &["fn new() GpuGraphBuilder"],
    },
    on("GpuGraph", &["fn node_count() usize", "fn to_dag_json() str", "fn join() Vec[f32]"]),
    Methods {
        on: "F16",
        rows: &["fn to_f32() f32", "fn to_bits() u16"],
        statics: &["fn from_f32(v: f32) F16", "fn from_bits(b: u16) F16"],
    },
    Methods { on: "Bf16", rows: &["fn to_f32() f32", "fn to_bits() u16"], statics: &["fn from_f32(v: f32) Bf16"] },
    Methods {
        on: "F8E4",
        rows: &["fn to_f32() f32", "fn to_bits() u8"],
        statics: &["fn from_f32(v: f32) F8E4", "fn from_f32_ovf(v: f32) F8E4", "fn from_f32_sat(v: f32, saturate: bool) F8E4"],
    },
    Methods {
        on: "F8E5",
        rows: &["fn to_f32() f32", "fn to_bits() u8"],
        statics: &["fn from_f32(v: f32) F8E5", "fn from_f32_sat(v: f32, saturate: bool) F8E5"],
    },
    Methods {
        on: "vector[T, M]",
        rows: &[
            "fn store(mut xs: []T, at: usize)", "fn lane(i: usize) T", "fn with_lane(i: usize, x: T) Self",
            "fn add(o: Self) Self", "fn sub(o: Self) Self", "fn min(o: Self) Self", "fn max(o: Self) Self",
            "fn hmin() T", "fn hmax() T",
            "fn eq(o: Self) M", "fn ne(o: Self) M", "fn lt(o: Self) M", "fn le(o: Self) M", "fn gt(o: Self) M", "fn ge(o: Self) M",
        ],
        statics: &["fn splat(x: T) Self", "fn load(xs: []T, at: usize) Self"],
    },
    Methods {
        on: "lanes2[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize) Self",
        ],
        statics: &["fn new(a: T, b: T) Self"],
    },
    Methods {
        on: "lanes4[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize, c: usize, d: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize, c: usize, d: usize) Self",
            "fn pack(m: M) Self",
        ],
        statics: &["fn new(a: T, b: T, c: T, d: T) Self", "fn gather[I: Places](xs: []T, at: I) Self"],
    },
    Methods {
        on: "lanes8[T, M]",
        rows: &[
            "fn swizzle(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) Self",
            "fn shuffle(w: Self, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) Self",
        ],
        statics: &["fn new(a: T, b: T, c: T, d: T, e: T, f: T, g: T, h: T) Self"],
    },
    Methods {
        on: "lanes16[T, M]",
        rows: &[
            "fn swizzle(a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize, a12: usize, a13: usize, a14: usize, a15: usize) Self",
            "fn shuffle(w: Self, a0: usize, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize, a12: usize, a13: usize, a14: usize, a15: usize) Self",
        ],
        statics: &["fn new(a0: T, a1: T, a2: T, a3: T, a4: T, a5: T, a6: T, a7: T, a8: T, a9: T, a10: T, a11: T, a12: T, a13: T, a14: T, a15: T) Self"],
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
    },
    Methods {
        on: "F32x4",
        rows: &[
            "fn fma(b: Self, c: Self) Self", "fn to_i32() I32x4", "fn to_bits() U32x4", "fn widen_lo() F64x2", "fn widen_hi() F64x2",
            "fn to_u32() U32x4", "fn pow(y: Self) Self", "fn atan2(x: Self) Self", "fn asin() Self", "fn acos() Self",
        ],
        statics: &["fn from_bits(b: U32x4) Self", "fn narrow(lo: F64x2, hi: F64x2) Self"],
    },
    on("F64x2", &["fn to_i32() I32x4"]),
    on("I32x4", &[
        "fn neg() Self", "fn abs() Self", "fn to_f32() F32x4", "fn to_u32() U32x4", "fn to_f64_lo() F64x2", "fn to_f64_hi() F64x2",
    ]),
    Methods {
        on: "U32x4",
        rows: &["fn rotate_left(k: u32) Self", "fn to_i32() I32x4", "fn to_f32() F32x4", "fn to_bytes() U8x16"],
        statics: &["fn from_bytes(b: U8x16) Self"],
    },
    Methods {
        on: "I16x8",
        rows: &[
            "fn mul(o: Self) Self", "fn neg() Self", "fn abs() Self", "fn sat_add(o: Self) Self", "fn sat_sub(o: Self) Self",
            "fn shl(k: u32) Self", "fn shr(k: u32) Self", "fn ushr(k: u32) Self", "fn dot(o: Self) I32x4",
            "fn widen_lo() I32x4", "fn widen_hi() I32x4", "fn hsum() i32",
        ],
        statics: &["fn narrow(lo: I32x4, hi: I32x4) Self"],
    },
    Methods {
        on: "U8x16",
        rows: &[
            "fn sat_add(o: Self) Self", "fn sat_sub(o: Self) Self", "fn avg(o: Self) Self",
            "fn widen_lo() I16x8", "fn widen_hi() I16x8", "fn hsum() u32",
        ],
        statics: &["fn narrow(lo: I16x8, hi: I16x8) Self"],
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
};

/// Methods of a struct with a field `..rest`, `..rest: JsonVal` or `..rest: str`.
pub const OPEN_RECORD_METHODS: Methods =
    on("Self", &["fn set_extra(k: str, v: str) bool", "fn get_extra(k: str) str?", "fn has_extra(k: str) bool"]);

/// What to write instead of a method that only Rust has: the classes of receivers (`*` is any), the names
/// (`x_*` and `*_x` stand for all that start or end so), and the way to do it here.
const INSTEAD: &[(&str, &str, &str)] = &[
    ("*", "*_ptr *_ptr_range leak into_raw_parts* into_parts* spare_capacity_mut set_len allocator",
     "a program has no pointers, and memory is freed by itself: pass the list, or a part as `xs[a..b]`"),
    ("*", "copied cloned as_ref as_mut as_deref as_deref_mut as_mut_str borrow borrow_mut into_boxed_*",
     "the value is no reference: leave the call out"),
    ("*", "to_owned clone_into clone_from", "write `copy(x)`"),
    ("*", "into try_into", "`x as i64` converts a number, `x.to_string()` makes text of one"),
    ("*", "eq ne lt le gt ge cmp partial_cmp", "write `a == b` or `a < b`"),
    ("*", "fmt smp_inspect type_id format_into", "`println(x)` prints a value, `x.to_string()` makes text of a number"),
    ("int float", "to_le_bytes to_be_bytes", "write `(x as u64).to_le_bytes()`: not every number has the same size on every system"),
    ("int float", "from_le_bytes from_be_bytes", "write `u64::from_le_bytes(b) as usize`: not every number has the same size on every system"),
    ("int float", "to_ne_bytes to_le to_be", "`to_le_bytes()` and `to_be_bytes()` say the order of the bytes"),
    ("int float", "midpoint", "write `a + (b - a) / 2`"),
    ("int", "overflowing_*", "`checked_add` and its like give `None` when the result does not fit, `wrapping_add` drops the bits that do not"),
    ("int", "strict_*", "`a + b`, `x.pow(k)` and the like stop the program on overflow themselves"),
    ("int", "unbounded_*", "`checked_shl(k)` and `checked_shr(k)` give `None` for a `k` that is too large"),
    ("int", "*_signed *_unsigned checked_signed_diff", "convert one of the numbers with `as` first"),
    ("int", "carrying_* borrowing_*", "compute in a larger type: `(a as u64) * (b as u64)`"),
    ("int", "is_multiple_of", "write `x % y == 0`"),
    ("int", "checked_* wrapping_*", "test the numbers first, as in `if y != 0 { x.rem_euclid(y) }`"),
    ("int", "bit_width highest_one lowest_one isolate_*", "`leading_zeros()` and `trailing_zeros()` tell where the bits are"),
    ("int str []", "make_ascii_*", "`to_ascii_lowercase()` of a `u8` and `to_lowercase()` of a `str` give the new value"),
    ("int str []", "eq_ignore_ascii_case", "make both lower case, and compare with `==`"),
    ("int str []", "escape_*", "go through the bytes, and build the text with `push_str`"),
    ("float", "algebraic_*", "write `a + b`, `a * b` and so on"),
    ("float", "abs_sub", "write `(a - b).max(0.0)`"),
    ("float", "classify is_subnormal", "`is_nan()`, `is_infinite()` and `is_normal()` tell the kinds apart"),
    ("float", "next_up next_down", "change the bits: `f32::from_bits(x.to_bits() + 1)`"),
    ("float", "sin_cos", "call `sin()` and `cos()`"),
    ("float", "total_cmp", "`sort_f32()`, `sort_f64()` and `sort_by_key(..)` sort by the total order, and `a < b` compares two numbers"),
    ("bool", "then then_some ok_or ok_or_else", "write `if b { some(x) } else { None }`"),
    ("bool", "toggle", "write `b = !b`"),
    ("bool str", "min max clamp", "compare in an `if`"),
    ("str", "push", "`push_str(\"a\")` adds text, also a single character"),
    ("str", "is_ascii", "write `s.bytes().all(|b| b.is_ascii())`"),
    ("str", "to_ascii_*", "use `to_lowercase()` or `to_uppercase()`"),
    ("str", "replacen", "use `replace(from, to)`"),
    ("str", "trim_* strip_circumfix", "use `trim()`, `trim_start()`, `trim_end()`, `strip_prefix(s)` or `strip_suffix(s)`"),
    ("str", "char_indices encode_utf16 is_char_boundary ceil_char_boundary floor_char_boundary",
     "`chars()` gives the characters as numbers, and `bytes()` the bytes"),
    ("str", "split_* rsplit* splitn lines_any matches rmatches match_indices rmatch_indices substr* slice get get_mut drain retain",
     "`s[a..b]` is a part of a text, and `split(sep)`, `lines()` and `find(s)` take it apart"),
    ("str", "pop remove insert insert_str replace_range extend extend_from_within", "build a new text with `push_str`, or from parts: `s[..a] + new + s[b..]`"),
    ("str []", "capacity reserve* try_reserve* shrink_to*", "leave the call out: the memory grows by itself"),
    ("[]", "clone to_owned", "write `copy(xs)`"),
    ("[]", "into_iter", "use `iter()`, or a loop `for x in xs { .. }`"),
    ("[]", "*_mut", "change the elements in a loop `for i in 0..xs.len { xs[i] = ..; }`, and pass a part as `f(mut xs[a..b])`"),
    ("[]", "extend extend_from_within concat", "use `extend_from_slice(ys)`"),
    ("[]", "append", "write `a.extend_from_slice(b); b.clear();`"),
    ("[]", "join connect", "only a list of `str` has `join(sep)`"),
    ("[]", "sort_f32 sort_f64", "it is for a list of that type: use `sort()`"),
    ("[]", "sort_*", "use `sort()`, `sort_f32()`, `sort_f64()` or `sort_by_key(|x| ..)`"),
    ("[]", "select_nth_unstable*", "sort the list, and take `xs[n]`"),
    ("[]", "binary_search_*", "use `partition_point(|x| ..)`"),
    ("[]", "is_sorted_*", "write `xs.windows(2).all(|w| w[0] <= w[1])`"),
    ("[]", "dedup_*", "use `dedup()`, or push what stays into a new list"),
    ("[]", "drain splice extract_if pop_if", "copy the part `copy(xs[a..b])`, and take it out with `truncate(n)`, `remove(i)` or `retain(|x| ..)`"),
    ("[]", "fill_with resize_with", "use `fill(x)`, `resize(n, x)` or a loop"),
    ("[]", "swap_with_slice", "swap the elements in a loop"),
    ("[]", "drop", "write `consume(xs)`"),
    ("[]", "array_windows", "use `windows(n)`"),
    ("[]", "rchunks*", "use `chunks(n)`, with `rev()` to begin at the end"),
    ("[]", "is_ascii to_ascii_* utf8_chunks", "go through the bytes: `xs.iter().map(|b| b.to_ascii_lowercase()).collect()`"),
    ("[]", "min max clamp", "write `xs.iter().min()` or `xs.iter().max()`"),
    ("[]",
     "split* rsplit* chunk_by trim_* strip_* first_chunk last_chunk as_chunks as_rchunks as_array as_mut_array subslice_range element_offset",
     "write the parts as `xs[..i]` and `xs[i..]`; `xs.iter().position(|x| ..)` finds a place"),
    ("Pairs", "enumerate zip find position nth collect sum product min max", "an element is two values here: make one of them with `map(|a, b| ..)`"),
    ("Iter Pairs", "for_each inspect", "write a loop `for x in xs { .. }`"),
    ("Iter Pairs", "iter into_iter by_ref", "it is an iterator already: go on with `map(..)`, `sum()` and so on"),
    ("Iter Pairs", "last", "write `rev().nth(0)`"),
    ("Iter Pairs", "flat_map flatten chain cycle take_while skip_while map_while scan reduce try_* partition unzip peekable min_by* max_by* is_sorted* filter_map find_map \
      rfind rfold rposition",
     "use `filter`, `map` and `fold`, or a loop"),
    ("Option Result", "map_or map_or_else map_or_default", "write `o.map(|x| ..).unwrap_or(y)`"),
    ("Option Result", "ok_or_else or_else", "use `ok_or(e)`, `or(o)` or a `match`"),
    ("Option Result", "iter iter_mut into_iter as_slice as_mut_slice", "it is no list: use `is_some()`, `is_ok()` or a `match`"),
    ("Option", "insert get_or_insert get_or_insert_default get_or_insert_with take_if", "write `if o.is_none() { o = some(x); }`"),
    ("Option Result",
     "and clamp flatten inspect inspect_err is_none_or is_ok_and is_err_and max min transpose zip unzip or expect_err",
     "use a `match`: `match o { Some(x) => .., None => .. }`"),
];

/// What to write instead of `method`, which Rust has for values of the class `on` and Schrimp has not.
pub fn instead(on: &str, method: &str) -> Option<&'static str> {
    let on = if on == "Vec" { "[]" } else { on };
    let is = |name: &str| match (name.strip_suffix('*'), name.strip_prefix('*')) {
        (Some(start), _) => method.starts_with(start),
        (_, Some(end)) => method.ends_with(end),
        _ => name == method,
    };
    INSTEAD.iter().find(|(of, names, _)| of.split(' ').any(|c| c == "*" || c == on) && names.split(' ').any(is)).map(|(.., hint)| *hint)
}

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
pub const SELF_USES: &[(&str, &str, &str)] = &[
    ("Vec", "push pop insert remove swap_remove truncate clear reserve resize extend_from_slice split_off dedup retain as_mut_slice", ""),
    // Also those of `Vec`, which is a slice too.
    ("[]",
     "sort sort_f32 sort_f64 sort_by_key reverse swap fill copy_from_slice clone_from_slice copy_within rotate_left rotate_right",
     ""),
    ("str", "clear push_str truncate", "into_bytes"),
    ("Option",
     "take replace",
     "unwrap unwrap_or unwrap_or_default unwrap_or_else expect ok_or or xor map and_then filter is_some_and"),
    ("Result", "", "unwrap unwrap_err unwrap_or unwrap_or_default unwrap_or_else expect ok err map map_err and_then"),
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
    ("JsonVal", "set", ""),
    ("StorageTex2D", "store", ""),
    ("GpuGraphBuilder", "up alloc dispatch_1d down", ""),
    ("GpuGraph", "", "join"),
    ("Window", "next next_in show set_title set_cursor set_clipboard", ""),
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
        "str" if matches!(method, "pad_left" | "pad_right") => i == 1,
        "str" => matches!(
            method,
            "contains" | "starts_with" | "ends_with" | "push_str" | "find" | "rfind" | "split" | "strip_prefix" | "strip_suffix" | "replace"
        ),
        "Option" | "Result" => method == "expect",
        "DetMap" | "FastDetMap" => i == 0 && matches!(method, "get" | "get_or" | "remove" | "contains_key"),
        "Vec" | "[]" => matches!(method, "contains" | "binary_search" | "join"),
        "Io" => matches!(method, "send" | "print" | "println" | "eprint" | "eprintln") || (method == "recv" && i == 0),
        "Env" | "Exec" | "Net" | "HttpReply" | "Screen" | "Window" => true,
        "JsonVal" => matches!(method, "get" | "set") && i == 0,
        "Fs" => !(method == "read_part" && i > 0),
        _ => matches!(method, "set_extra" | "get_extra" | "has_extra") || (method == "dispatch_1d" && i == 0),
    }
}

/// The closure gets a look at each value and not the value: it cannot keep one that does not copy.
pub fn lends_to_closure(on: &str, method: &str) -> bool {
    matches!(on, "Vec" | "[]" | "Iter" | "Pairs") && matches!(method, "retain" | "sort_by_key" | "partition_point" | "filter" | "find")
        || on == "Option" && method == "filter"
}

/// Functions that only look at their arguments.
pub fn reads_args(name: &str) -> bool {
    matches!(name, "print" | "println" | "inspect" | "copy" | "view_1d" | "view_2d" | "broadcast_2d" | "broadcast_add_2d" | "buggify" | "dst_fault" | "dst_args" | "dst_input" | "dst_set_env" | "dst_no_reply" | "dst_key" | "dst_typed")
}

/// Functions that only look at their first argument.
pub fn reads_first(name: &str) -> bool {
    (name.starts_with("tex_") && name != "tex_store_2d") || matches!(name, "dst_program" | "dst_reply")
}

/// `u32::from_str_radix(s, 2)`, `Msg::from_json(s)`: a function of a type that only looks at the text it gets.
pub fn reads_text(path: &[String]) -> bool {
    matches!(path, [of, name] if is_number_type(of) || name == "from_json")
}

pub fn is_number_type(name: &str) -> bool {
    matches!(name, "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")
}

/// Whether a value of a runtime type copies by itself. `None`: not known.
pub fn copies(name: &str) -> Option<bool> {
    const COPY: &[&str] = &[
        "Vec2", "Vec3", "Vec4", "Vec2u", "Vec3u", "Sampler", "F16", "Bf16", "MouseMove", "MouseButton", "MouseWheel",
        "F8E4", "F8E5", "Id", "StridedView1", "StridedView2", "DevBuf", "SinCos",
    ];
    const OWN: &[&str] = &[
        "Signal", "DetMap", "FastDetMap", "Arena", "DenseArena", "Tex2D", "Tex3D", "StorageTex2D", "SoaVec", "ViewMut", "Task",
        "GpuGraphBuilder", "GpuGraph", "JsonVal", "JsonField", "Command", "ExecOutcome", "HttpRequest", "HttpReply",
        "Window", "Event", "KeyPress", "Frame",
    ];
    if CAPABILITIES.contains(&name) || COPY.contains(&name) || VECTORS.iter().any(|v| v.name == name) {
        Some(true)
    } else {
        OWN.contains(&name).then_some(false)
    }
}
