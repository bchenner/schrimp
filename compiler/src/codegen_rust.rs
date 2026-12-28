use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::ast::*;
use crate::autodiff::emit_rust_autodiff;
use crate::ast_walk::{
    ParamUse, Visit, callee_name, comptime_fns_called, field_path, mentions, place_root, plain_range, root_of, vector_gather, vector_load, vector_store,
    walk_expr,
};
use crate::boundary::Boundary;
use crate::builtins::{self, SelfUse};
use crate::check::type_size_align_by_name;
use crate::codegen_wheel::DLPACK_RUST_FFI_SHIM;
use crate::chain_loops::sums_to_loops;
use crate::counted_loops::count_while_loops;
use crate::edge_loops::cut_at_edges;
use crate::harmless::Harmless;
use crate::hoist::{HoistCheck, HoistInput, HoistPlan, LoopTest, NearTest, Nears, OfType, Poly, plan_loop};
use crate::kept_apart::{APART, is_division, keep_apart};
use crate::kernel_ir::{Kernels, lower_kernels};
use crate::kernel_rust::{helper, kernel_body};
use crate::measured_loops::{MeasuredInput, MeasuredLoop, QuietFns, Val, What, measured_loop, quiet_fns};
use crate::lane_sums::{LaneSum, lane_sums};
use crate::loop_sums::{SumPlan, change_of, plan_sums};
use crate::narrow_math::{MANY, NarrowInput, narrow_body};
use crate::narrow_sums::{NarrowPlan, SHORT, plan_narrow};
use crate::num_ranges::{ArithOp, IntTy, Num, NumEnv, Range};
use crate::prelude_parts::{answered, idents, prelude_for, without_dst};
use crate::proof_witness::{GENERATED_USER_CODE_MARKER, SiteWitness, UnsafeSiteKind, avx2_call, avx2_fn, ffi_tag};
use crate::runtime_prelude::{CORE_RUNTIME_PRELUDE, DEBUG_ALLOCATOR_PRELUDE};
use crate::runtime_screen::screen_prelude;
use crate::sources::Sources;
use crate::span::Span;
use crate::stack_vecs::small_vecs_to_arrays;
use crate::table_loops::bounded_indexes;
use crate::typeck::{Ty, check_types, closure_block};
use crate::typed::{Facts, with_number_types};
use crate::verify_ir::{FnVerificationReport, ProgramIndex, fn_needs_verification, verify_cpu_fn};
use crate::verify_smt::SolverBackend;
use crate::verify_vcgen::{implied_reqs, json_inv};

mod lanes;
mod pixels;
use lanes::LanePlace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitKind {
    NativeExe,
    Cdylib,
    Wasm,
    TestRunner,
    /// One plain Rust module for another crate: see `emit_module`.
    Module { extern_c: bool },
}

impl EmitKind {
    fn has_c_exports(self) -> bool {
        matches!(self, EmitKind::Wasm | EmitKind::Cdylib | EmitKind::Module { extern_c: true })
    }
}

pub fn emit_rust(prog: &Program, kind: EmitKind, release: bool) -> String {
    let mut verify_reports: HashMap<String, FnVerificationReport> = HashMap::new();
    let mut unchecked_entry_fns: HashSet<String> = HashSet::new();
    let mut implied: HashMap<String, Vec<Contract>> = HashMap::new();
    let p_idx = ProgramIndex::build(prog);
    for item in &prog.items {
        if let Item::Fn(f) = item {
            if !f.sig.is_gpu && fn_needs_verification(f) && !f.sig.attrs.iter().any(|a| a.name == "lemma") {
                implied.insert(f.sig.name.clone(), implied_reqs(f, &p_idx));
                if release {
                    let rep = verify_cpu_fn(f, &p_idx, SolverBackend::Builtin);
                    if rep.all_proved() && rep.used_req_for_bounds_proof && f.sig.type_params.is_empty() {
                        unchecked_entry_fns.insert(f.sig.name.clone());
                    }
                    verify_reports.insert(f.sig.name.clone(), rep);
                }
            }
        }
    }
    let has_kernels = prog.items.iter().any(|i| matches!(i, Item::Fn(f) if f.sig.is_gpu));
    let kernels = if has_kernels { lower_kernels(prog, &check_types(prog)) } else { Kernels::default() };
    let (mut prog, mut facts) = with_number_types(prog);
    keep_apart(&mut prog, &mut facts);
    if release {
        sums_to_loops(&mut prog, &mut facts);
        count_while_loops(&mut prog, &facts);
        cut_at_edges(&mut prog, &mut facts);
    }
    small_vecs_to_arrays(&mut prog);
    let prog = &prog;
    let mut g = RustGen {
        out: String::new(),
        indent: 0,
        kind,
        release,
        files: prog.files.clone(),
        fn_params: HashMap::new(),
        fn_type_params: HashMap::new(),
        fn_rets: HashMap::new(),
        inspect_impls: String::new(),
        json_writers: String::new(),
        json_readers: String::new(),
        lemma_fns: HashSet::new(),
        open_rest_fields: HashMap::new(),
        names: Names::default(),
        hoisted: HashMap::new(),
        narrowed: HashMap::new(),
        lane_steps: HashMap::new(),
        no_hoist: false,
        quiet_fns: Rc::new(quiet_fns(prog)),
        harmless: Rc::new(Harmless::new(prog)),
        seen_after_trap: false,
        nums: NumEnv::new(prog),
        fits_proved: HashSet::new(),
        named: RefCell::default(),
        plain_arith: false,
        for_avx2: false,
        proved_index_spans: HashSet::new(),
        proved_witnesses: BTreeMap::new(),
        proved_fast_calls: BTreeMap::new(),
        verify_reports,
        unchecked_entry_fns,
        implied_reqs: implied,
        current_fn_name: String::new(),
        current_type_params: HashSet::new(),
        copy_type_params: HashSet::new(),
        current_fn_ret: TypeExpr::Void,
        kernels: Rc::new(kernels),
        structs_with_len_field: HashSet::new(),
        copy_types: HashSet::new(),
        str_consts: HashSet::new(),
        str_table_consts: HashMap::new(),
        slice_consts: HashSet::new(),
        array_consts: HashSet::new(),
        struct_fields: HashMap::new(),
        facts: Rc::new(facts),
        full_types: Cell::new(false),
        used_embeds: Rc::new(RefCell::new(BTreeSet::new())),
    };
    g.collect_sigs(prog);
    g.emit_program(prog);
    g.out
}

/// Generates the ES module that loads a compiled `.wasm`, in a browser, a worker, Node or Deno.
pub fn emit_wasm_js_wrapper(prog: &Program, wasm_filename: &str) -> String {
    let (helpers, functions) = Boundary::new(prog).js();
    let loader = JS_LOADER.replace("%WASM%", wasm_filename);
    let (before, object) = loader.rsplit_once("  return {\n").expect("the loader returns an object");
    format!("{}{}  return {{\n{}{}  }};\n}}\n", before, helpers, object, functions)
}

/// `node:` is imported only when a file has to be read, so a browser never sees that import.
const JS_LOADER: &str = r#"// Generated by Schrimp (--target=wasm).

async function wasmBytes(source) {
  if (source instanceof ArrayBuffer || ArrayBuffer.isView(source)) return source;
  let response = source;
  if (typeof Response === 'undefined' || !(source instanceof Response)) {
    const href = String(source);
    const isNode = typeof process !== 'undefined' && !!process.versions?.node && process.type !== 'renderer';
    if (href.startsWith('file:') || (isNode && !/^(https?|data|blob):/.test(href))) {
      const { readFile } = await import(/* webpackIgnore: true */ /* @vite-ignore */ 'node:fs/promises');
      return readFile(href.startsWith('file:') ? new URL(href) : href);
    }
    response = await fetch(href);
  }
  if (!response.ok) throw new Error(`cannot load ${response.url}: HTTP ${response.status}`);
  return response.arrayBuffer();
}

// `source`: a URL, a path, a fetch Response, the bytes, or nothing for the .wasm next to this file.
export async function loadSchrimpWasm(source) {
  const bytes = await wasmBytes(source ?? new URL('./%WASM%', import.meta.url));
  const { instance } = await WebAssembly.instantiate(bytes, {});
  const e = instance.exports;
  return {
    memory: e.memory,
    alloc: e.schrimp_alloc,
    free: e.schrimp_free,
    exports: e,
"#;

/// Generates a zero-dependency Python ctypes wrapper (.py) for a compiled native `.dll`.
pub fn emit_python_wrapper(prog: &Program, lib_filename: &str) -> String {
    let mut s = String::new();
    s.push_str("# Auto-generated by Schrimp (--target=py)\n");
    s.push_str("import ctypes\nimport os\n\n");
    s.push_str(&format!(
        "_LIB_PATH = os.path.join(os.path.dirname(os.path.abspath(__file__)), {:?})\n",
        lib_filename
    ));
    s.push_str("_lib = ctypes.CDLL(_LIB_PATH)\n\n");
    s.push_str("_lib.schrimp_alloc.argtypes = [ctypes.c_size_t]\n");
    s.push_str("_lib.schrimp_alloc.restype = ctypes.c_void_p\n");
    s.push_str("_lib.schrimp_free.argtypes = [ctypes.c_void_p, ctypes.c_size_t]\n");
    s.push_str("_lib.schrimp_free.restype = None\n\n");
    s.push_str(&Boundary::new(prog).python());
    s
}

fn is_erased_proof_expr(e: &Expr, lemma_fns: &HashSet<String>) -> bool {
    if let ExprKind::Call { callee, .. } = &e.kind {
        if let ExprKind::Ident(name) = &callee.kind {
            return name == "proof_assert" || lemma_fns.contains(name);
        }
    }
    false
}

fn expr_mentions_spec_only(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, args } => {
            if let ExprKind::Ident(n) = &callee.kind {
                if n == "old" {
                    return true;
                }
            }
            expr_mentions_spec_only(callee) || args.iter().any(|a| expr_mentions_spec_only(&a.expr))
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
            expr_mentions_spec_only(l) || expr_mentions_spec_only(r)
        }
        ExprKind::IndexOr { base, key, default } => {
            expr_mentions_spec_only(base) || expr_mentions_spec_only(key) || expr_mentions_spec_only(default)
        }
        ExprKind::Unary(_, x) | ExprKind::Field(x, _) | ExprKind::Cast(x, _) | ExprKind::Try(x) => {
            expr_mentions_spec_only(x)
        }
        _ => false,
    }
}

/// Only names, numbers and operators. Anything else is evaluated before the `unsafe` block of an unchecked
/// access: inside it, rustc would accept a call of an unsafe function that nothing proved.
fn calls_nothing(e: &Expr) -> bool {
    struct V(bool);
    impl Visit for V {
        fn expr(&mut self, e: &Expr) -> bool {
            self.0 &= matches!(
                e.kind,
                ExprKind::Ident(_)
                    | ExprKind::Path(_)
                    | ExprKind::Int(_)
                    | ExprKind::Float(_)
                    | ExprKind::Bool(_)
                    | ExprKind::Field(..)
                    | ExprKind::Index(..)
                    | ExprKind::Unary(..)
                    | ExprKind::Binary(..)
                    | ExprKind::Cast(..)
            );
            self.0
        }
    }
    let mut v = V(true);
    walk_expr(&mut v, e);
    v.0
}

/// `s[i] op= v` without a bounds check. With `apart`, the index and the value are made first: a `Vec`
/// cannot be read while the store borrows it (`v[v.len - 1] = x`), and see `calls_nothing`.
fn unchecked_store(s: &str, apart: bool, i: &str, tag: &str, checked: Option<Checked>, op: AssignOp, v: &str) -> String {
    let index = format!("({}) as usize", i);
    let (first, at) = if apart { (format!("let __i = {}; ", index), "__i") } else { (String::new(), index.as_str()) };
    match checked {
        Some(c) => c.assign(&first, &format!("{} unsafe {{ {}.__smp_get_unchecked_mut({}) }}", tag, s, at), op, v),
        None if apart => format!("{{ let __r = {}; {}{} unsafe {{ *{}.__smp_get_unchecked_mut({}) {} __r; }} }}", v, first, tag, s, at, op.as_str()),
        None => format!("{} unsafe {{ *{}.__smp_get_unchecked_mut({}) {} {}; }}", tag, s, at, op.as_str(), v),
    }
}

pub fn is_scalar_type(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(n, a) if a.is_empty() && matches!(
        n.as_str(),
        "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize" | "f32" | "f64" | "bool"
    ))
}

pub fn is_copy_value_type(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Option(t) => return is_copy_value_type(t),
        TypeExpr::Result(t, e) => return is_copy_value_type(t) && is_copy_value_type(e),
        _ => {}
    }
    is_scalar_type(ty)
        || matches!(ty, TypeExpr::Named(n, a) if a.is_empty() && matches!(n.as_str(), "Vec2" | "Vec3" | "Vec4" | "Sampler" | "DevBuf" | "Dual" | "Vec2u" | "Vec3u" | "f16" | "bf16" | "f8e4" | "f8e5" | "F16" | "Bf16" | "F8E4" | "F8E5"))
        || matches!(ty, TypeExpr::Named(n, a) if a.is_empty() && simd_type(n).is_some())
        || matches!(ty, TypeExpr::Named(n, _) if n == "Id" || n == "Index")
}

fn is_copy_decl(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| a.name == "copy")
}

/// The JSON names of the fields that a struct with `..rest` has itself.
fn known_names(s: &StructDecl) -> String {
    let names: Vec<String> = s.fields.iter().map(|f| format!("{:?}", json_name(&f.attrs, &f.name))).collect();
    format!("[{}]", names.join(", "))
}

/// The start of `impl SmpInspect for` a struct or enum of the program, or of another trait.
fn impl_for(of: &str, name: &str, tps: &[TypeParam]) -> String {
    if tps.is_empty() {
        return format!("impl {} for {}", of, name);
    }
    let with_bound = |t: &TypeParam| TypeParam { bounds: t.bounds.iter().cloned().chain([of.to_string()]).collect(), ..t.clone() };
    let bounds = format_rust_type_params(&tps.iter().map(with_bound).collect::<Vec<_>>());
    let names: Vec<&str> = tps.iter().map(|t| t.name.as_str()).collect();
    format!("impl{} {} for {}<{}>", bounds, of, name, names.join(", "))
}

fn value_derives(attrs: &[Attr]) -> &'static str {
    if is_copy_decl(attrs) { "#[derive(Clone, Copy, Debug, PartialEq)]" } else { "#[derive(Clone, Debug, PartialEq)]" }
}

/// The struct with this `derive` line in front. Rust's own `Debug` would show a longer name than the source has.
pub fn with_debug(files: &Sources, derive: &str, name: &str, tps: &[TypeParam], fields: &[&str]) -> String {
    let plain = files.plain(name);
    if plain == name {
        return derive.to_string();
    }
    let fields: String = fields.iter().map(|f| format!(".field(\"{0}\", &self.{0})", f)).collect();
    let body = format!("f.debug_struct(\"{}\"){}.finish()", plain, fields);
    let head = impl_for("std::fmt::Debug", name, tps);
    format!("{} {{ fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{ {} }} }} {}", head, body, derive.replace("Debug, ", ""))
}

/// Whether Rust can tell where a returned slice comes from: a slice in the result needs exactly one
/// borrowed parameter.
pub fn returned_slice_has_owner(sig: &FnSig) -> bool {
    let borrows = |ty: &TypeExpr, mode| rust_type(ty, mode).matches('&').count();
    borrows(&sig.ret, ParamMode::Move) == 0 || sig.params.iter().map(|p| borrows(&p.ty, p.mode)).sum::<usize>() == 1
}

/// The ctypes type, for a slice that of its pointer, and whether a length follows.
pub fn py_ctype(ty: &TypeExpr) -> Option<(String, bool)> {
    match ty {
        TypeExpr::Slice(inner) => match inner.as_ref() {
            TypeExpr::Named(n, _) => {
                let c = match n.as_str() {
                    "u8" => "ctypes.POINTER(ctypes.c_uint8)",
                    "i8" => "ctypes.POINTER(ctypes.c_int8)",
                    "u16" => "ctypes.POINTER(ctypes.c_uint16)",
                    "i16" => "ctypes.POINTER(ctypes.c_int16)",
                    "usize" => "ctypes.POINTER(ctypes.c_size_t)",
                    "isize" => "ctypes.POINTER(ctypes.c_ssize_t)",
                    "i32" => "ctypes.POINTER(ctypes.c_int32)",
                    "u32" => "ctypes.POINTER(ctypes.c_uint32)",
                    "i64" => "ctypes.POINTER(ctypes.c_int64)",
                    "u64" => "ctypes.POINTER(ctypes.c_uint64)",
                    "f32" => "ctypes.POINTER(ctypes.c_float)",
                    "f64" => "ctypes.POINTER(ctypes.c_double)",
                    _ => "ctypes.c_void_p",
                };
                Some((c.to_string(), true))
            }
            _ => Some(("ctypes.c_void_p".to_string(), true)),
        },
        TypeExpr::Named(n, _) => {
            let c = match n.as_str() {
                "u8" => "ctypes.c_uint8",
                "u16" => "ctypes.c_uint16",
                "u32" => "ctypes.c_uint32",
                "u64" => "ctypes.c_uint64",
                "usize" => "ctypes.c_size_t",
                "i8" => "ctypes.c_int8",
                "i16" => "ctypes.c_int16",
                "i32" => "ctypes.c_int32",
                "i64" => "ctypes.c_int64",
                "isize" => "ctypes.c_ssize_t",
                "f32" => "ctypes.c_float",
                "f64" => "ctypes.c_double",
                "bool" => "ctypes.c_bool",
                _ => return None,
            };
            Some((c.to_string(), false))
        }
        _ => None,
    }
}

/// Rust's own `main`: gives the capabilities, and turns the result into an exit code.
fn call_of_main(sig: &FnSig) -> String {
    let caps: Vec<String> = sig.params.iter().map(|p| p.ty.format()).collect();
    let call = format!("smp_user::main({})", caps.join(", "));
    let run = match &sig.ret {
        TypeExpr::Void => call,
        TypeExpr::Result(ok, _) if **ok == TypeExpr::Void => format!("if let Err(e) = {} {{ __smp_failed(&e) }}", call),
        TypeExpr::Result(..) => format!("match {} {{ Ok(code) => __smp_exit(code), Err(e) => __smp_failed(&e) }}", call),
        _ => format!("__smp_exit({})", call),
    };
    let seed = if caps.iter().any(|c| c == "Rng") { "__smp_seed_from_system(); " } else { "" };
    if caps.iter().any(|c| c == "Screen") {
        return format!("fn main() {{ {}__smp_beside_the_screen(|| {{ {} }}) }}", seed, run);
    }
    format!("fn main() {{ {}{} }}", seed, run)
}

/// `path/to/my-kernels.smp` becomes `__smp_my_kernels`, so two generated modules can share a scope.
fn module_ident(source_file: &str) -> String {
    let stem = std::path::Path::new(source_file).file_stem().and_then(|s| s.to_str()).unwrap_or("module");
    let clean: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("__smp_{}", clean)
}

/// How a host hands memory to the exports of a wasm module or a native library.
const FFI_ALLOCATOR: &str = r#"#[unsafe(no_mangle)]
pub extern "C" fn schrimp_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}
#[unsafe(no_mangle)]
pub extern "C" fn schrimp_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() { unsafe { let _ = Vec::from_raw_parts(ptr, 0, len); } }
}
"#;

/// How checked arithmetic is written.
enum Checked {
    /// Both sides are integers of one type: `__smp_add(a, b)`.
    Same(&'static str),
    /// The types are not known here: a test (`__smp_add_ok`) beside the plain operator, which leaves
    /// rustc's type inference as it was. It is empty for floats and vectors.
    Any(&'static str),
}

impl Checked {
    /// `*place op= value`, where `place` is a `&mut` expression. The value is evaluated first, as Rust does.
    /// `index` is evaluated before the borrow, which it may need to read (`v[v.len - 1] += 1`).
    fn assign(&self, index: &str, place: &str, op: AssignOp, value: &str) -> String {
        let set = |step: String| format!("{{ let __r = {}; {}let __p = {}; {} }}", value, index, place, step);
        match self {
            Checked::Same(f) => set(format!("*__p = {}(*__p, __r);", f)),
            Checked::Any(ok) => set(format!("{}(&*__p, &__r); *__p {} __r;", ok, op.as_str())),
        }
    }
}

fn is_array_type(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::Slice(_) | TypeExpr::Array(..)) || matches!(t, TypeExpr::Named(n, _) if n == "Vec")
}

fn variant_path(enum_name: &Option<String>, variant: &str) -> String {
    enum_name.as_ref().map_or_else(|| variant.to_string(), |n| format!("{}::{}", n, variant))
}

fn makes_vec(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { callee, .. } => matches!(callee_name(callee), "vec_new" | "vec_filled" | "vec_with_cap"),
        ExprKind::ArrayLit(_) | ExprKind::Repeat(..) => true,
        ExprKind::Cast(x, _) => makes_vec(x),
        _ => false,
    }
}

fn may_have_effects(e: &Expr) -> bool {
    struct V(bool);
    impl Visit for V {
        fn expr(&mut self, e: &Expr) -> bool {
            self.0 |= matches!(
                e.kind,
                ExprKind::Call { .. }
                    | ExprKind::MethodCall { .. }
                    | ExprKind::Block(_)
                    | ExprKind::Comptime(_)
                    | ExprKind::IfExpr { .. }
                    | ExprKind::Match { .. }
                    | ExprKind::Supervise { .. }
                    | ExprKind::Try(_)
                    | ExprKind::IndexOr { .. }
            );
            !self.0
        }
    }
    let mut v = V(false);
    walk_expr(&mut v, e);
    v.0
}

/// Methods that write to the `Vec`, slice or map they are called on.
fn changes_receiver(method: &str) -> bool {
    matches!(
        method,
        "push" | "pop" | "clear" | "insert" | "remove" | "swap_remove" | "truncate" | "resize" | "append" | "extend_from_slice" | "swap"
            | "sort" | "sort_f64" | "reverse" | "fill" | "copy_from_slice" | "clone_from_slice" | "rotate_left" | "rotate_right" | "set"
    )
}

/// A number, or a value that holds nothing but numbers and says of which type.
fn of_numbers(t: &Ty) -> bool {
    match t {
        Ty::Int(_) | Ty::Float(_) | Ty::AnyInt | Ty::AnyFloat | Ty::Bool => true,
        Ty::Vec(t) | Ty::Array(t, _) | Ty::Option(t) => of_numbers(t),
        Ty::Named(_, args) => !args.is_empty() && args.iter().all(of_numbers),
        _ => false,
    }
}

/// What a closure gets from the function it is an argument of.
#[derive(Clone, Copy, Default)]
struct Given {
    /// The parameter that the runtime lends as a `mut` slice.
    writes: Option<usize>,
    /// The first parameter that holds an element of a list or iterator.
    element: Option<usize>,
    /// The elements are two values, which are one parameter in Rust.
    pairs: bool,
    /// Rust gives a reference to the element.
    lent: bool,
}

/// Integer methods whose result may not fit the type, and what they were trying to do.
fn overflowing_method(method: &str) -> Option<&'static str> {
    Some(match method {
        "abs" => "negate",
        "pow" => "multiply",
        "next_power_of_two" | "next_multiple_of" => "add",
        _ => return None,
    })
}

/// `for var in start..end`, and the Rust text of both ends.
struct ForHead<'a> {
    var: &'a str,
    start: &'a Expr,
    end: &'a Expr,
    inclusive: bool,
    from: String,
    to: String,
    /// The sums of a loop with `@lanes`.
    sums: Vec<LaneSum>,
    /// The number of the first of them: no loop around this one has it.
    first_sum: usize,
}

/// What the names in scope stand for in the emitted Rust.
#[derive(Clone, Default)]
struct Names {
    /// `mut` parameters: `&mut T` in Rust, so a use of the value is written `*x`.
    mut_params: HashSet<String>,
    /// Read parameters of a `@copy` type: `&T` in Rust, so a use of the value is written `*x` too.
    copy_params: HashSet<String>,
    /// Other names that are `&T` in Rust: read parameters, and names of a match arm that only reads.
    refs: HashSet<String>,
    slice_params: HashSet<String>,
    /// Slices, `Vec`s and arrays: `x[i]` is an element and `x.len()` counts them.
    arrays: HashSet<String>,
    /// Names for a `&[T; N]` or `&mut [T; N]`: parameters and constants. Rust takes them for a `&[T]` as
    /// they are, and not a reference to them.
    array_refs: HashSet<String>,
    /// Names whose Rust value is `&str` (string constants and borrowed loop items over string tables).
    str_refs: HashSet<String>,
    /// Names whose Rust value is a static-str slice/array (`&[&str]`, `&[&str; N]`, `&[&[&str]]`), with nesting depth.
    str_tables: HashMap<String, usize>,
    /// Subset of `str_tables` that are `const` items (so a `'static` `OnceLock` can reference them if needed).
    const_str_tables: HashSet<String>,
    /// Function-local `const` bindings in scope (compared in `match` patterns rather than bound with `ref`).
    local_consts: HashSet<String>,
    vec_vars: HashMap<String, u8>,
    struct_len_vars: HashSet<String>,
}

impl Names {
    /// A new binding hides whatever had this name.
    fn hide(&mut self, name: &str) {
        self.mut_params.remove(name);
        self.copy_params.remove(name);
        self.refs.remove(name);
        self.slice_params.remove(name);
        self.arrays.remove(name);
        self.array_refs.remove(name);
        self.str_refs.remove(name);
        self.str_tables.remove(name);
        self.const_str_tables.remove(name);
        self.local_consts.remove(name);
        self.vec_vars.remove(name);
        self.struct_len_vars.remove(name);
    }
}

/// The `let`s for the indexes of a place that got a name.
#[derive(Default)]
struct Named {
    lets: String,
    spans: Vec<(usize, usize)>,
}

impl Named {
    fn before(&self, value: String) -> String {
        if self.lets.is_empty() { value } else { format!("{{ {}{} }}", self.lets, value) }
    }
}

struct RustGen {
    out: String,
    indent: usize,
    kind: EmitKind,
    release: bool,
    files: Arc<Sources>,
    fn_params: HashMap<String, Vec<Param>>,
    fn_type_params: HashMap<String, HashSet<String>>,
    fn_rets: HashMap<String, TypeExpr>,
    /// `SmpInspect` impls of the user's structs, emitted only if something inspects a value.
    inspect_impls: String,
    /// The same for `to_json` and for `from_json`.
    json_writers: String,
    json_readers: String,
    lemma_fns: HashSet<String>,
    open_rest_fields: HashMap<String, (String, bool)>, // struct_name -> (rest_field_name, is_str_map)
    names: Names,
    /// Accesses inside the current loop copy whose check already ran before the loop.
    hoisted: HashMap<(usize, usize), HoistCheck>,
    /// The additions that go to the total of a block, with its name and type: see `narrow_sums`.
    narrowed: HashMap<(usize, usize), (String, &'static str)>,
    /// The additions to the sums of the loops with `@lanes` around the code at hand.
    lane_steps: HashMap<(usize, usize), LanePlace>,
    /// Set while emitting the checked copy of a versioned loop.
    no_hoist: bool,
    quiet_fns: Rc<QuietFns>,
    harmless: Rc<Harmless>,
    /// Set in `supervise` blocks and closures: the names they write can be read after they trap.
    seen_after_trap: bool,
    /// Integer types and value bounds of the names in scope.
    nums: NumEnv,
    /// Arithmetic that a proof or a test before the loop showed to fit its type.
    fits_proved: HashSet<(usize, usize)>,
    /// Indexes that have a name right now, by their span: see `name_indexes`.
    named: RefCell<HashMap<(usize, usize), String>>,
    /// Set where overflow is not ours to check: rustc rejects it in constants, and GPU code wraps.
    plain_arith: bool,
    /// The function has `@target(avx2)`.
    for_avx2: bool,
    proved_index_spans: HashSet<(usize, usize)>,
    proved_witnesses: BTreeMap<(usize, usize), (String, String, bool)>,
    proved_fast_calls: BTreeMap<(usize, usize), (String, String)>,
    verify_reports: HashMap<String, FnVerificationReport>,
    unchecked_entry_fns: HashSet<String>,
    /// What the proofs of a function take for granted because of the types of its parameters.
    implied_reqs: HashMap<String, Vec<Contract>>,
    current_fn_name: String,
    current_type_params: HashSet<String>,
    /// Those whose values copy by themselves.
    copy_type_params: HashSet<String>,
    current_fn_ret: TypeExpr,
    kernels: Rc<Kernels>,
    structs_with_len_field: HashSet<String>,
    /// Structs and enums marked `@copy`.
    copy_types: HashSet<String>,
    /// Constants of type `str`: `&str` in Rust, where every other `str` is a `String`.
    str_consts: HashSet<String>,
    str_table_consts: HashMap<String, usize>,
    slice_consts: HashSet<String>,
    /// Constants of type `[T; N]`: `&[T; N]` in Rust.
    array_consts: HashSet<String>,
    struct_fields: HashMap<String, Vec<FieldDecl>>,
    /// What the type and ownership checks found out.
    facts: Rc<Facts>,
    /// Inside a comparison: `vec_new()` gets its type.
    full_types: Cell<bool>,
    /// Indices into `files.embed_files` referenced during codegen (shared across sub-generators).
    used_embeds: Rc<RefCell<BTreeSet<usize>>>,
}

impl RustGen {
    fn collect_sigs(&mut self, prog: &Program) {
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    self.fn_params
                        .insert(f.sig.name.clone(), f.sig.params.clone());
                    self.fn_type_params.insert(
                        f.sig.name.clone(),
                        f.sig.type_params.iter().map(|tp| tp.name.clone()).collect(),
                    );
                    self.fn_rets.insert(f.sig.name.clone(), f.sig.ret.clone());
                    if f.sig.attrs.iter().any(|a| a.name == "lemma") {
                        self.lemma_fns.insert(f.sig.name.clone());
                    }
                }
                Item::Struct(s) => {
                    self.struct_fields.insert(s.name.clone(), s.fields.clone());
                    if is_copy_decl(&s.attrs) {
                        self.copy_types.insert(s.name.clone());
                    }
                    if s.fields.iter().any(|f| f.name == "len") {
                        self.structs_with_len_field.insert(s.name.clone());
                    }
                    if let Some(rest) = &s.open_rest {
                        let is_str = matches!(&rest.val_ty, Some(TypeExpr::Named(n, _)) if n == "str");
                        self.open_rest_fields
                            .insert(s.name.clone(), (rest.name.clone(), is_str));
                    }
                }
                Item::Enum(e) if is_copy_decl(&e.attrs) => {
                    self.copy_types.insert(e.name.clone());
                }
                Item::Const(c) => {
                    match const_str_layers(&c.ty) {
                        Some(0) => {
                            self.str_consts.insert(c.name.clone());
                        }
                        Some(d) => {
                            self.str_table_consts.insert(c.name.clone(), d);
                        }
                        None => {}
                    }
                    if matches!(&c.ty, TypeExpr::Slice(_)) {
                        self.slice_consts.insert(c.name.clone());
                    } else if matches!(&c.ty, TypeExpr::Array(..)) {
                        self.array_consts.insert(c.name.clone());
                    }
                }
                _ => {}
            }
        }
    }

    /// The constants, which are in scope everywhere.
    fn outer_names(&self) -> Names {
        Names {
            arrays: self.slice_consts.union(&self.array_consts).cloned().collect(),
            array_refs: self.array_consts.clone(),
            copy_params: self
                .array_consts
                .iter()
                .filter(|n| !self.str_table_consts.contains_key(*n))
                .cloned()
                .collect(),
            str_refs: self.str_consts.clone(),
            str_tables: self.str_table_consts.clone(),
            const_str_tables: self.str_table_consts.keys().cloned().collect(),
            ..Names::default()
        }
    }

    fn line(&mut self, s: &str) {
        for _ in 0..if s.is_empty() { 0 } else { self.indent } {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    /// Runs `emit` one module deeper and returns what it wrote.
    fn capture(&mut self, emit: impl FnOnce(&mut Self)) -> String {
        let outer = std::mem::take(&mut self.out);
        let indent = std::mem::replace(&mut self.indent, 1);
        emit(self);
        self.indent = indent;
        std::mem::replace(&mut self.out, outer)
    }

    /// Layout of every output: the runtime items in use, then `mod smp_user` with the program, then
    /// `mod smp_ffi` with the C exports. The program sees the runtime through `use super::*`, so a
    /// function of its own may have the name of a runtime helper.
    fn emit_program(&mut self, prog: &Program) {
        let called = comptime_fns_called(prog);
        let mut user = self.capture(|g| {
            // Emit @diff CPU Dual + d_<fn> + grad_<fn> if any @diff functions exist
            let ad_rs = emit_rust_autodiff(prog);
            if !ad_rs.is_empty() {
                g.out.push_str(&ad_rs);
                g.out.push('\n');
            }
            for item in &prog.items {
                match item {
                    Item::Const(c) => g.emit_const(c),
                    Item::Struct(s) => g.emit_struct(s),
                    Item::Enum(e) => g.emit_enum(e),
                    // Compile-time code is gone by now, and so are the functions only it calls.
                    Item::Fn(f)
                        if f.sig.is_comptime
                            && !called.contains(&f.sig.name)
                            && !(f.sig.is_pub && returned_slice_has_owner(&f.sig)) => {}
                    Item::Fn(f) => g.emit_fn(f),
                    Item::Spec(_)
                    | Item::PluginInterface(_)
                    | Item::Declare(_)
                    | Item::ExternC { .. }
                    | Item::Test(_) => {}
                }
            }
            if g.kind == EmitKind::TestRunner {
                g.emit_test_runner(prog);
            }
        });
        if user.contains("smp_inspect") {
            user.push_str(&self.inspect_impls);
        }
        for (name, impls) in [("to_json", &self.json_writers), ("from_json", &self.json_readers)] {
            if user.contains(name) {
                user.push_str(impls);
            }
        }
        let ffi = self.capture(|g| {
            if !g.kind.has_c_exports() {
                return;
            }
            let boundary = Boundary::new(prog);
            boundary.raw_structs().iter().for_each(|s| g.line(s));
            for sig in boundary.exports() {
                g.emit_ffi_export(sig, &boundary);
            }
        });

        self.line(&format!("// Generated by Schrimp {} (Mid-IR -> Witnessed Rust native/Wasm-SIMD/FFI)", crate::VERSION));
        // Whether an operation always fails is not for rustc to say: it may stand in code that never runs.
        let lints = "unconditional_panic, arithmetic_overflow, unused, unused_comparisons, non_snake_case, non_camel_case_types, non_upper_case_globals, while_true, private_interfaces, unreachable_pub, missing_docs, clippy::all, clippy::pedantic";
        let module = match self.kind {
            EmitKind::Module { .. } => {
                let name = module_ident(self.files.files.first().map_or("", |f| &f.path));
                self.line("// One module without crate-level attributes, an allocator or a `main`: use it with `mod` or `include!`.");
                self.line(&format!("#[allow({})]", lints));
                self.line("#[rustfmt::skip]");
                self.line(&format!("mod {} {{", name));
                Some(name)
            }
            _ => {
                self.out.insert_str(0, &format!("#![allow({})]\n", lints));
                None
            }
        };

        let is_test = self.kind == EmitKind::TestRunner;
        if is_test {
            self.out.push_str(DEBUG_ALLOCATOR_PRELUDE);
        }
        // Only the test runner can switch DST on, so elsewhere the question folds away.
        let dst_on = if is_test {
            "fn __smp_dst_on() -> bool { SCHRIMP_DST_ENABLED.load(std::sync::atomic::Ordering::Relaxed) }\n"
        } else {
            "const fn __smp_dst_on() -> bool { false }\n"
        };
        let prelude = answered(&[CORE_RUNTIME_PRELUDE, &screen_prelude(&user)].concat(), "__smp_in_test()", is_test);
        let program = format!("const fn __smp_is_program() -> bool {{ {} }}\n", self.kind == EmitKind::NativeExe);
        let prelude = format!("{}{}{}", dst_on, program, if is_test { prelude } else { without_dst(&prelude) });
        let main = prog.items.iter().find_map(|i| if let Item::Fn(f) = i { (f.sig.name == "main").then_some(&f.sig) } else { None });
        let main = main.filter(|_| self.kind == EmitKind::NativeExe).map_or(String::new(), call_of_main);
        let mut runtime = prelude_for(&prelude, &format!("{}\n{}\n{}", user, ffi, main));
        if matches!(self.kind, EmitKind::Wasm | EmitKind::Cdylib) {
            runtime.push_str(FFI_ALLOCATOR);
        }
        if self.kind == EmitKind::Cdylib {
            runtime.push_str(DLPACK_RUST_FFI_SHIM);
            runtime.push('\n');
        }
        self.out.push_str(&runtime);
        self.line(GENERATED_USER_CODE_MARKER);
        self.line("pub mod smp_user {");
        self.line("    use super::*;");
        self.emit_used_embeds();
        self.out.push_str(&user);
        self.line("}");
        if !ffi.is_empty() {
            self.line("mod smp_ffi {");
            self.line("    use super::*;");
            self.out.push_str(&ffi);
            self.line("}");
        }

        match &module {
            Some(name) => {
                self.line("}");
                self.emit_reexports(prog, name, &runtime);
            }
            None if is_test => self.line("fn main() { smp_user::__smp_run_tests() }"),
            None if !main.is_empty() => self.line(&main),
            None => {}
        }
    }

    /// The public face of a module: the program's `pub` items and the runtime types in their signatures.
    /// Those of another file are types that a host needs for the items of this one.
    fn emit_reexports(&mut self, prog: &Program, module: &str, runtime: &str) {
        let mut names: Vec<&str> = Vec::new();
        let mut types = String::new();
        let mut mention = |t: &TypeExpr| {
            types.push_str(&rust_type(t, ParamMode::Move));
            types.push(' ');
        };
        for item in &prog.items {
            match item {
                Item::Fn(f) if f.sig.is_pub && !f.sig.is_gpu && !f.sig.attrs.iter().any(|a| a.name == "lemma") => {
                    names.push(&f.sig.name);
                    f.sig.params.iter().for_each(|p| mention(&p.ty));
                    mention(&f.sig.ret);
                }
                Item::Struct(s) if s.is_pub => {
                    names.push(&s.name);
                    s.fields.iter().for_each(|f| mention(&f.ty));
                }
                Item::Enum(e) if e.is_pub => {
                    names.push(&e.name);
                    e.variants.iter().filter_map(|v| v.payload.as_ref()).for_each(&mut mention);
                }
                Item::Const(c) if c.is_pub => names.push(&c.name),
                _ => {}
            }
        }
        let mut runtime_types: Vec<&str> = idents(&types)
            .into_iter()
            .filter(|t| !names.contains(t) && ["struct", "enum", "type"].iter().any(|k| {
                [" ", "<", "(", ";"].iter().any(|end| runtime.contains(&format!("pub {} {}{}", k, t, end)))
            }))
            .collect();
        runtime_types.sort_unstable();
        let mut taken: HashSet<String> = names.iter().chain(&runtime_types).map(|n| n.to_string()).collect();
        let with_plain_name = |n: &&str| match self.files.plain(n) {
            plain if plain != *n && taken.insert(plain.to_string()) => format!("{} as {}", n, plain),
            _ => n.to_string(),
        };
        let names: Vec<String> = names.iter().map(with_plain_name).collect();
        self.line("#[allow(unused_imports)]");
        self.line(&format!("pub use self::{}::smp_user::{{{}}};", module, names.join(", ")));
        if !runtime_types.is_empty() {
            self.line("#[allow(unused_imports)]");
            self.line(&format!("pub use self::{}::{{{}}};", module, runtime_types.join(", ")));
        }
    }

    fn emit_const(&mut self, c: &ConstDecl) {
        let vis = if c.is_pub { "pub " } else { "" };
        let ty = const_rust_type(&c.ty);
        self.plain_arith = true;
        let outer = self.outer_names();
        let saved = std::mem::replace(&mut self.names, outer);
        let val = self.const_value(&c.value, &c.ty);
        // A reference: a `const` array would be copied to the stack wherever it is used.
        let (ty, val) = match c.ty {
            TypeExpr::Array(..) => (format!("&{}", ty), format!("&{}", val)),
            _ => (ty, val),
        };
        self.names = saved;
        self.plain_arith = false;
        self.line(&format!("{}const {}: {} = {};", vis, c.name, ty, val));
    }

    /// Constants own no memory: an array is a slice of the program's own data there, and a string is a `&str`.
    fn const_value(&mut self, e: &Expr, ty: &TypeExpr) -> String {
        if let Some((name, _)) = self.embed_const(e.span) {
            return name;
        }
        match (&e.kind, ty) {
            (ExprKind::ArrayLit(xs), TypeExpr::Slice(t)) => {
                let xs: Vec<String> = xs.iter().map(|x| self.const_value(x, t)).collect();
                format!("&[{}]", xs.join(", "))
            }
            (ExprKind::ArrayLit(xs), TypeExpr::Array(t, _)) => {
                let xs: Vec<String> = xs.iter().map(|x| self.const_value(x, t)).collect();
                format!("[{}]", xs.join(", "))
            }
            (ExprKind::Repeat(x, n), TypeExpr::Array(t, _)) => format!("[{}; {}]", self.const_value(x, t), n.format()),
            (ExprKind::Repeat(x, n), TypeExpr::Slice(t)) => format!("&[{}; {}]", self.const_value(x, t), n.format()),
            (ExprKind::StructLit { name, fields, rest: None }, _) if self.struct_fields.contains_key(name) => {
                let decl = self.struct_fields[name].clone();
                let fields: Vec<String> = fields
                    .iter()
                    .map(|(f, x)| {
                        let ty = decl.iter().find(|d| d.name == *f).map_or(&TypeExpr::Void, |d| &d.ty);
                        format!("{}: {}", f, self.const_value(x, ty))
                    })
                    .collect();
                format!("{} {{ {} }}", name, fields.join(", "))
            }
            (ExprKind::Str(s), _) => format!("{:?}", s),
            (ExprKind::Ident(n), _) if self.names.str_refs.contains(n) || self.names.str_tables.contains_key(n) => n.clone(),
            _ => self.plain_str(e),
        }
    }

    fn emit_struct(&mut self, s: &StructDecl) {
        let repr = if s.open_rest.is_none() { format!("#[repr(C)]\n{}", "    ".repeat(self.indent)) } else { String::new() };
        let fields: Vec<&str> = s.fields.iter().map(|f| f.name.as_str()).collect();
        let all: Vec<&str> = fields.iter().copied().chain(s.open_rest.iter().map(|r| r.name.as_str())).collect();
        let derives = with_debug(&self.files, &(repr + value_derives(&s.attrs)), &s.name, &s.type_params, &all);
        self.line(&derives);
        let vis = if s.is_pub { "pub " } else { "" };
        let tps = format_rust_type_params(&s.type_params);
        self.line(&format!("{}struct {}{} {{", vis, s.name, tps));
        self.indent += 1;
        for f in &s.fields {
            self.line(&format!("pub {}: {},", f.name, rust_type(&f.ty, ParamMode::Move)));
        }
        if let Some(rest) = &s.open_rest {
            let vty = match &rest.val_ty {
                Some(TypeExpr::Named(n, _)) if n == "str" => "String".to_string(),
                Some(other) => rust_type(other, ParamMode::Move),
                None => "JsonVal".to_string(),
            };
            self.line(&format!("pub {}: DetMap<String, {}>,", rest.name, vty));
        }
        self.indent -= 1;
        self.line("}");

        // Auto SmpInspect impl for deterministic `inspect(val, "...")`
        {
            let mut fmt_parts = Vec::new();
            for f in &s.fields {
                fmt_parts.push(format!("format!(\"{}: {{}}\", self.{}.smp_inspect())", f.name, f.name));
            }
            if let Some(rest) = &s.open_rest {
                fmt_parts.push(format!("format!(\"..{}: {{}}\", self.{}.smp_inspect())", rest.name, rest.name));
            }
            self.inspect_impls.push_str(&format!(
                "{} {{ fn smp_inspect(&self) -> String {{ let parts: Vec<String> = vec![{}]; format!(\"{}{{{{{}}}}}\", parts.join(\", \")) }} }}\n",
                impl_for("SmpInspect", &s.name, &s.type_params),
                fmt_parts.join(", "),
                self.files.plain(&s.name),
                "{}"
            ));
        }

        if self.facts.has_json(&s.name) {
            self.json_impls(s);
        }
        let rest = s.open_rest.as_ref().map(|r| (&r.name, r.val_ty.as_ref().map_or("JsonVal".to_string(), |t| t.format())));
        if let Some((rest, of)) = rest.filter(|(_, of)| matches!(of.as_str(), "JsonVal" | "str" | "String")) {
            let is_text = of != "JsonVal";
            let names: Vec<&str> = s.type_params.iter().map(|t| t.name.as_str()).collect();
            let args = if names.is_empty() { String::new() } else { format!("<{}>", names.join(", ")) };
            self.line(&format!("impl{} {}{} {{", tps, s.name, args));
            self.indent += 1;
            self.line(&format!(
                "pub fn set_extra(&mut self, k: impl AsRef<str>, v: impl AsRef<str>) -> bool {{ if {}.contains(&k.as_ref()) {{ return false; }} let v = v.as_ref().to_string(); self.{}.insert(k.as_ref().to_string(), {}); true }}",
                known_names(s),
                rest,
                if is_text { "v" } else { "JsonVal::Str(v)" }
            ));
            self.line(&format!(
                "pub fn get_extra(&self, k: impl AsRef<str>) -> Option<String> {{ self.{}.get(k.as_ref().to_string()){} }}",
                rest,
                if is_text { "" } else { ".map(JsonVal::__smp_as_text)" }
            ));
            self.line(&format!("pub fn has_extra(&self, k: impl AsRef<str>) -> bool {{ self.{}.contains_key(k.as_ref().to_string()) }}", rest));
            self.indent -= 1;
            self.line("}");
        }
        self.line("");

        // Emit `@soa` Soa_<Name> contiguous Structure-of-Arrays container if annotated
        if s.attrs.iter().any(|a| a.name == "soa") && s.type_params.is_empty() && s.open_rest.is_none() {
            let soa_name = format!("Soa_{}", s.name);
            let fields: &[&str] = if fields.is_empty() { &["__len"] } else { &fields };
            let derives = with_debug(&self.files, "#[derive(Clone, Debug, PartialEq, Default)]", &soa_name, &[], fields);
            self.line(&derives);
            self.line(&format!("{}struct {} {{", vis, soa_name));
            self.indent += 1;
            for f in &s.fields {
                self.line(&format!("pub {}: Vec<{}>,", f.name, rust_type(&f.ty, ParamMode::Move)));
            }
            if s.fields.is_empty() {
                self.line("pub __len: usize,");
            }
            self.indent -= 1;
            self.line("}");
            self.inspect_impls.push_str(&format!("impl SmpInspect for {} {{ fn smp_inspect(&self) -> String {{ format!(\"{{:?}}\", self) }} }}\n", soa_name));
            self.line(&format!("impl {} {{", soa_name));
            self.indent += 1;
            let init_empty: Vec<String> = if s.fields.is_empty() {
                vec!["__len: 0".to_string()]
            } else {
                s.fields.iter().map(|f| format!("{}: Vec::new()", f.name)).collect()
            };
            let init_cap: Vec<String> = if s.fields.is_empty() {
                vec!["__len: 0".to_string()]
            } else {
                s.fields.iter().map(|f| format!("{}: Vec::with_capacity(n)", f.name)).collect()
            };
            self.line(&format!("pub fn new() -> Self {{ Self {{ {} }} }}", init_empty.join(", ")));
            self.line(&format!("pub fn with_capacity(n: usize) -> Self {{ Self {{ {} }} }}", init_cap.join(", ")));
            if let Some(first) = s.fields.first() {
                self.line(&format!("pub fn len(&self) -> usize {{ self.{}.len() }}", first.name));
                self.line(&format!("pub fn is_empty(&self) -> bool {{ self.{}.is_empty() }}", first.name));
            } else {
                self.line("pub fn len(&self) -> usize { self.__len }");
                self.line("pub fn is_empty(&self) -> bool { self.__len == 0 }");
            }
            let pushes: Vec<String> = s.fields.iter().map(|f| format!("self.{}.push(v.{});", f.name, f.name)).collect();
            self.line(&format!("pub fn push(&mut self, v: {}) {{ {} }}", s.name, pushes.join(" ")));
            let pops: Vec<String> = s.fields.iter().map(|f| format!("{}: self.{}.pop()?", f.name, f.name)).collect();
            self.line(&format!("pub fn pop(&mut self) -> Option<{}> {{ Some({} {{ {} }}) }}", s.name, s.name, pops.join(", ")));
            let gets: Vec<String> = s.fields.iter().map(|f| format!("{}: self.{}[i].clone()", f.name, f.name)).collect();
            self.line(&format!("pub fn get(&self, i: usize) -> {} {{ {} {{ {} }} }}", s.name, s.name, gets.join(", ")));
            let sets: Vec<String> = s.fields.iter().map(|f| format!("self.{}[i] = v.{};", f.name, f.name)).collect();
            self.line(&format!("pub fn set(&mut self, i: usize, v: {}) {{ {} }}", s.name, sets.join(" ")));
            let swaps: Vec<String> = s.fields.iter().map(|f| format!("{}: self.{}.swap_remove(i)", f.name, f.name)).collect();
            self.line(&format!("pub fn swap_remove(&mut self, i: usize) -> {} {{ {} {{ {} }} }}", s.name, s.name, swaps.join(", ")));
            self.indent -= 1;
            self.line("}");
            self.line("");
        }
    }

    /// A struct as an object, field by field. One that is a `T?` may be missing.
    fn json_impls(&mut self, s: &StructDecl) {
        let is_option = |f: &FieldDecl| matches!(&f.ty, TypeExpr::Option(_)) || matches!(&f.ty, TypeExpr::Named(n, _) if n == "Option");
        let (mut write, mut arms, mut lets, mut made) = (String::new(), String::new(), String::new(), String::new());
        for f in &s.fields {
            let name = &f.name;
            let wire = json_name(&f.attrs, name);
            let esc: String = wire.escape_debug().collect();
            let put = format!("__smp_json_field(__o, {wire:?}, &self.{name});");
            write.push_str(&if is_option(f) { format!("if self.{name}.is_some() {{ {put} }} ") } else { format!("{put} ") });
            lets.push_str(&format!("let mut f_{name} = None; "));
            arms.push_str(&format!("{wire:?} => f_{name} = Some(SmpReadJson::__smp_read_json(__r)?), "));
            let value = if is_option(f) { format!("f_{name}.unwrap_or(None)") } else { format!("__r.__smp_need(f_{name}, {esc:?}, __at)?") };
            made.push_str(&format!("{name}: {value}, "));
        }
        match &s.open_rest {
            Some(rest) => {
                let rest = &rest.name;
                write.push_str(&format!("for (k, v) in self.{rest}.iter() {{ if !{}.contains(&&k[..]) {{ __smp_json_field(__o, k, v); }} }} ", known_names(s)));
                lets.push_str(&format!("let mut f_{rest} = DetMap::new(); "));
                arms.push_str(&format!("_ => {{ f_{rest}.insert(__k.to_string(), SmpReadJson::__smp_read_json(__r)?); }}"));
                made.push_str(&format!("{rest}: f_{rest}"));
            }
            None => arms.push_str("_ => __r.__smp_skip()?"),
        }
        let head = impl_for("SmpWriteJson", &s.name, &s.type_params);
        self.json_writers.push_str(&format!("{head} {{ fn __smp_write_json(&self, __o: &mut String) {{ __o.push('{{'); {write}__o.push('}}'); }} }}\n"));
        if self.structs_with_len_field.contains(&s.name) {
            self.names.struct_len_vars.insert("__v".to_string());
        } else {
            self.names.struct_len_vars.remove("__v");
        }
        let tests: String = json_inv(s, "__v")
            .unwrap_or_default()
            .iter()
            .map(|inv| {
                let what = format!("the `inv` of `{}` does not hold for the object", self.files.plain(&s.name));
                format!("if !{} {{ return Err(__r.__smp_wrong(\"{what}\", __at)); }} ", self.expr_str(inv))
            })
            .collect();
        let head = impl_for("SmpReadJson", &s.name, &s.type_params);
        self.json_readers.push_str(&format!(
            "{head} {{ fn __smp_read_json(__r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {{ let __at = __r.__smp_place(); {lets}__r.__smp_object(|__r, __k| {{ match __k {{ {arms} }} Ok(()) }})?; let __v = Self {{ {made} }}; {tests}Ok(__v) }} }}\n"
        ));
    }

    fn emit_enum(&mut self, e: &EnumDecl) {
        self.line(value_derives(&e.attrs));
        let vis = if e.is_pub { "pub " } else { "" };
        let tps = format_rust_type_params(&e.type_params);
        self.line(&format!("{}enum {}{} {{", vis, e.name, tps));
        self.indent += 1;
        for v in &e.variants {
            if let Some(p) = &v.payload {
                self.line(&format!("{}({}),", v.name, rust_type(p, ParamMode::Move)));
            } else {
                self.line(&format!("{},", v.name));
            }
        }
        self.indent -= 1;
        self.line("}");
        let arms = e.variants.iter().map(|v| match &v.payload {
            Some(_) => format!("Self::{0}(x) => format!(\"{0}({{}})\", x.smp_inspect())", v.name),
            None => format!("Self::{0} => \"{0}\".to_string()", v.name),
        });
        let body = if e.variants.is_empty() { "String::new()".to_string() } else { format!("match self {{ {} }}", arms.collect::<Vec<_>>().join(", ")) };
        self.inspect_impls.push_str(&format!("{} {{ fn smp_inspect(&self) -> String {{ {} }} }}\n", impl_for("SmpInspect", &e.name, &e.type_params), body));
        if self.facts.has_json(&e.name) {
            self.enum_json_impls(e);
        }
        self.line("");
    }

    /// An enum as `"Unit"` for variants without a value and `{"Tag": value}` for variants with one.
    fn enum_json_impls(&mut self, e: &EnumDecl) {
        let plain = self.files.plain(&e.name);
        let head_w = impl_for("SmpWriteJson", &e.name, &e.type_params);
        let head_r = impl_for("SmpReadJson", &e.name, &e.type_params);
        if e.variants.is_empty() {
            self.json_writers.push_str(&format!("{head_w} {{ fn __smp_write_json(&self, _o: &mut String) {{ match *self {{}} }} }}\n"));
            self.json_readers.push_str(&format!(
                "{head_r} {{ fn __smp_read_json(__r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {{ Err(__r.__smp_wrong(\"`{plain}` has no variants\", __r.__smp_place())) }} }}\n"
            ));
            return;
        }
        let write_arms: Vec<String> = e
            .variants
            .iter()
            .map(|v| {
                let wire = json_name(&v.attrs, &v.name);
                match &v.payload {
                    None => format!("Self::{0} => __smp_json_text({wire:?}, __o)", v.name),
                    Some(_) => format!("Self::{0}(x) => {{ __o.push('{{'); __smp_json_field(__o, {wire:?}, x); __o.push('}}'); }}", v.name),
                }
            })
            .collect();
        self.json_writers.push_str(&format!("{head_w} {{ fn __smp_write_json(&self, __o: &mut String) {{ match self {{ {} }} }} }}\n", write_arms.join(", ")));

        let has_unit = e.variants.iter().any(|v| v.payload.is_none());
        let has_payload = e.variants.iter().any(|v| v.payload.is_some());
        let mut str_arms = String::new();
        let mut obj_arms = String::new();
        for v in &e.variants {
            let name = &v.name;
            let wire = json_name(&v.attrs, name);
            let esc: String = wire.escape_debug().collect();
            if v.payload.is_none() {
                str_arms.push_str(&format!("{wire:?} => Ok(Self::{name}), "));
                let msg = format!("variant `{esc}` of `{plain}` takes no value: write `\"{esc}\"`");
                obj_arms.push_str(&format!("{wire:?} => Err(__r.__smp_wrong({msg:?}, __kat)), "));
            } else {
                let msg = format!("variant `{esc}` of `{plain}` needs a value in an object");
                str_arms.push_str(&format!("{wire:?} => Err(__r.__smp_wrong({msg:?}, __at)), "));
                obj_arms.push_str(&format!("{wire:?} => Ok(Self::{name}(SmpReadJson::__smp_read_json(__r).map_err(|e| e.__smp_in({esc:?}))?)), "));
            }
        }
        let read_str = format!(
            "{{ let __at = __r.__smp_place(); let __k = __r.__smp_text(\"a text\")?; match &*__k {{ {str_arms}_ => Err(__r.__smp_wrong(&format!(\"unknown variant `{{}}` of `{plain}`\", __k.escape_debug()), __at)) }} }}"
        );
        let read_obj = format!(
            "__r.__smp_enum_object({plain:?}, |__r, __k, __kat| match __k {{ {obj_arms}_ => Err(__r.__smp_wrong(&format!(\"unknown variant `{{}}` of `{plain}`\", __k.escape_debug()), __kat)) }})"
        );
        let read_body = match (has_unit, has_payload) {
            (true, false) => read_str,
            (false, true) => read_obj,
            (true, true) => format!("match __r.__smp_next() {{ Some(b'\"') => {read_str}, Some(b'{{') => {read_obj}, _ => Err(__r.__smp_expected(\"a text or an object\")) }}"),
            (false, false) => unreachable!(),
        };
        self.json_readers.push_str(&format!(
            "{head_r} {{ fn __smp_read_json(__r: &mut SmpJsonText<'_>) -> Result<Self, SmpJsonErr> {{ {read_body} }} }}\n"
        ));
    }

    fn emit_fn(&mut self, f: &FnDecl) {
        // Erase `@lemma` proof helpers completely from runtime codegen (zero runtime overhead!)
        if f.sig.attrs.iter().any(|a| a.name == "lemma") {
            return;
        }
        self.names = self.outer_names();
        self.proved_index_spans.clear();
        self.proved_witnesses.clear();
        self.proved_fast_calls.clear();
        self.current_fn_name = f.sig.name.clone();
        self.for_avx2 = f.sig.attrs.iter().any(|a| a.name == "target");

        self.nums.clear();
        self.fits_proved.clear();
        self.plain_arith = false;
        if self.release && !f.sig.is_gpu {
            if let Some(rep) = self.verify_reports.get(&f.sig.name).filter(|r| r.all_proved()).cloned() {
                self.fits_proved = rep.proved_arith_spans().0;
                self.proved_index_spans = rep.proved_bounds_witnesses.keys().copied().collect();
                self.proved_witnesses = rep.proved_bounds_witnesses;
                self.proved_fast_calls = rep.proved_fast_calls;
            }
        }
        for p in &f.sig.params {
            self.nums.bind_param(p, &f.sig.type_params);
            if let Some(rank) = vec_rank_of_type(&p.ty) {
                self.names.vec_vars.insert(p.name.clone(), rank);
            }
            if let TypeExpr::Named(sn, _) = &p.ty {
                if self.structs_with_len_field.contains(sn) {
                    self.names.struct_len_vars.insert(p.name.clone());
                }
            }
        }
        self.hoisted.clear();
        self.current_type_params = f.sig.type_params.iter().map(|tp| tp.name.clone()).collect();
        let copies = |tp: &&TypeParam| tp.bounds.iter().any(|b| b == "Copy" || b == "Num");
        self.copy_type_params = f.sig.type_params.iter().filter(copies).map(|tp| tp.name.clone()).collect();
        self.current_fn_ret = f.sig.ret.clone();

        let mut params_str = Vec::new();
        for p in &f.sig.params {
            if p.mode == ParamMode::Mut || p.mode == ParamMode::Out {
                self.names.mut_params.insert(p.name.clone());
            }
            if matches!(p.mode, ParamMode::Read | ParamMode::Mut | ParamMode::Out) && matches!(p.ty, TypeExpr::Array(..)) {
                self.names.array_refs.insert(p.name.clone());
            }
            if matches!(p.ty, TypeExpr::Slice(_)) {
                self.names.slice_params.insert(p.name.clone());
            }
            if is_array_type(&p.ty) {
                self.names.arrays.insert(p.name.clone());
            }
            let rty = rust_type_in_scope(&p.ty, p.mode, &self.current_type_params);
            let is_ref = p.mode == ParamMode::Read && rty.starts_with('&');
            if is_ref && self.copies_in_rust(&p.ty) {
                self.names.copy_params.insert(p.name.clone());
            }
            if is_ref && !self.names.copy_params.contains(&p.name) && !self.names.slice_params.contains(&p.name) {
                self.names.refs.insert(p.name.clone());
            }
            let mut_kw = if p.mode == ParamMode::Move { "mut " } else { "" };
            params_str.push(format!("{}{}: {}", mut_kw, p.name, rty));
        }

        // `main` is called from the crate root, the rest of the public functions from outside.
        let vis = if f.sig.is_pub || f.sig.name == "main" { "pub " } else { "" };
        let tps = format_rust_type_params(&f.sig.type_params);
        let ret_str = if f.sig.ret == TypeExpr::Void {
            String::new()
        } else {
            format!(" -> {}", rust_type_in_scope(&f.sig.ret, ParamMode::Move, &self.current_type_params))
        };

        let head = format!("{}({}){}", tps, params_str.join(", "), ret_str);
        let args = f.sig.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");

        self.line(&format!("{}fn {}{} {{", vis, f.sig.name, head));
        self.indent += 1;

        // Every build tests the preconditions at the entry: a caller that breaks one gets a message
        // instead of whatever the body does then, and the proofs of the body may rely on them.
        // If `unchecked_entry_fns` contains this fn, it hands over to `__smp_unchecked_<fn>` after that,
        // which the callers whose arguments are proved call directly.
        let has_fast_internal = self.release && self.unchecked_entry_fns.contains(&f.sig.name);
        let implied = self.implied_reqs.get(&f.sig.name).cloned().unwrap_or_default();
        let mut tests = Vec::new();
        for c in f.sig.contracts.iter().chain(&implied).filter(|c| c.kind == ContractKind::Req) {
            let cond = self.expr_str(&c.expr);
            let loc = self.std_loc(c.span);
            tests.push(format!("assert!({}, \"Schrimp precondition failed in {}{}\");", cond, self.files.plain(&f.sig.name), loc));
        }
        for t in &tests {
            self.line(t);
        }
        self.nums.assume_reqs(f);
        if has_fast_internal {
            self.line(&format!("/* @smp-entry-guard-forward */ __smp_unchecked_{}({})", f.sig.name, args));
            self.indent -= 1;
            self.line("}");
            self.line("");
            self.line("#[inline(always)]");
            self.line(&format!("fn __smp_unchecked_{}{} {{", f.sig.name, head));
            self.indent += 1;
        }

        // `@target(avx2)`: the body is written once, as a safe function. It is compiled into this one for
        // every CPU, and into one built with AVX2, which is called where the CPU has it. That one is an
        // `unsafe fn`, because rustc before 1.86 refuses a safe one. 32-bit x86 is left out: without SSE2
        // its floats go through the x87 registers, which round in another way.
        if let Some(attr) = f.sig.attrs.iter().find(|a| a.name == "target").filter(|_| self.kind != EmitKind::Wasm) {
            let types: Vec<&str> = f.sig.type_params.iter().map(|t| t.name.as_str()).collect();
            let call = if types.is_empty() { format!("({})", args) } else { format!("::<{}>({})", types.join(", "), args) };
            self.line("#[cfg(target_arch = \"x86_64\")]");
            self.line(&avx2_call(&f.sig.name, &call, (attr.span.start, attr.span.end)));
            self.line(&format!("__smp_any_{}{}", f.sig.name, call));
            self.indent -= 1;
            self.line("}");
            self.line("");
            self.line(&avx2_fn(&f.sig.name, &head, &call));
            self.line("");
            self.line("#[inline(always)]");
            self.line(&format!("fn __smp_any_{}{} {{", f.sig.name, head));
            self.indent += 1;
        }

        // Check if we have runtime-checkable `ens` postconditions (skip `old(...)` / spec-only clauses)
        let ens_list: Vec<&Contract> = if !self.release {
            f.sig
                .contracts
                .iter()
                .filter(|c| c.kind == ContractKind::Ens && !expr_mentions_spec_only(&c.expr))
                .collect()
        } else {
            Vec::new()
        };

        let has_result = !ens_list.is_empty() && !f.sig.is_gpu;
        if f.sig.is_gpu {
            self.line("{");
            match self.kernels.clone().get(&f.sig.name) {
                Some(k) => self.out.push_str(&kernel_body(&self.kernels, k, &f.sig, self.indent + 1)),
                None => self.line(&format!("panic!(\"`{}` runs on a GPU only: it uses tensor cores\");", self.files.plain(&f.sig.name))),
            }
            self.line("}");
        } else if has_result {
            self.line("let result = (|| {");
            self.indent += 1;
            self.emit_block_body(&f.body);
            self.indent -= 1;
            self.line("})();");
        } else {
            self.emit_block_body(&f.body);
        }
        for c in ens_list {
            let cond = self.expr_str(&c.expr);
            let loc = self.std_loc(c.span);
            self.line(&format!(
                "assert!({}, \"Schrimp postcondition failed in {}{}\");",
                cond,
                self.files.plain(&f.sig.name),
                loc
            ));
        }
        if has_result && f.sig.ret != TypeExpr::Void {
            self.line("result");
        }

        self.indent -= 1;
        self.line("}");
        self.line("");
        let kernels = self.kernels.clone();
        let from: Vec<_> = kernels.fns.iter().filter(|k| k.is_kernel).collect();
        if let Some(k) = kernels.reached(&from).into_iter().find(|k| k.name == f.sig.name) {
            self.out.push_str(&helper(&kernels, k, &f.sig, &params_str.join(", "), &tests));
        }
    }

    fn emit_ffi_export(&mut self, sig: &FnSig, boundary: &Boundary<'_>) {
        /// Memory of the caller that the function gets a pointer to.
        struct Place<'a> {
            name: &'a str,
            len: String,
            written: bool,
            slice: bool,
        }
        let is_written = |p: &Param| matches!(p.mode, ParamMode::Mut | ParamMode::Out);
        let mut places: Vec<Place<'_>> = Vec::new();
        let returns_small = boundary.is_small_value(&sig.ret);
        if returns_small {
            places.push(Place { name: "ret", len: "1".to_string(), written: true, slice: false });
        }
        for p in sig.params.iter().filter(|p| p.mode != ParamMode::Cap && !is_scalar_type(&p.ty)) {
            let slice = matches!(p.ty, TypeExpr::Slice(_));
            places.push(Place { name: &p.name, len: if slice { format!("{}__len", p.name) } else { "1".to_string() }, written: is_written(p), slice });
        }
        // `&mut` promises that nothing else points there; the caller has to keep that promise. Each pair is
        // tested once, but for two slices, which test each other.
        let tests = |name: &str, ty: &str| -> String {
            let k = places.iter().position(|p| p.name == name).unwrap_or(0);
            let p = &places[k];
            let mut tests = vec![format!("__smp_ffi_slice_ok::<{}>({}__ptr as usize, {})", ty, p.name, p.len)];
            for (j, o) in places.iter().enumerate().filter(|_| p.written) {
                if j != k && (o.slice || !o.written || (!p.slice && j > k)) {
                    tests.push(format!("__smp_ffi_disjoint({}__ptr, {}, {}__ptr, {})", p.name, p.len, o.name, o.len));
                }
            }
            tests.join(" && ")
        };

        let mut c_params = Vec::new();
        let mut prep_lines = Vec::new();
        let mut call_args = Vec::new();
        if returns_small {
            let ty = boundary.rust_type(&sig.ret, false);
            c_params.push(format!("ret__ptr: *mut {}", ty));
            prep_lines.push(format!(
                "let ret__place = {{ assert!({}, \"Schrimp FFI: the place for the result is null, misaligned or overlaps an argument\"); {} unsafe {{ &mut *ret__ptr.cast::<std::mem::MaybeUninit<{}>>() }} }};",
                tests("ret", &ty), ffi_tag("ret", UnsafeSiteKind::FfiBoundaryValue), ty
            ));
        }
        for p in &sig.params {
            let n = &p.name;
            if p.mode == ParamMode::Cap {
                // The host decides what it calls, so the library has every capability it asks for.
                call_args.push(p.ty.format());
                continue;
            }
            let written = is_written(p);
            let (ptr_kw, ref_kw, mut_fn) = if written { ("*mut", "&mut ", "_mut") } else { ("*const", "&", "") };
            // Whoever fills memory that Rust reads as a `bool` can put any byte there. In a `mut` one it may be
            // a byte that nobody wrote yet.
            let bool_ok = |b: &str| {
                if written { format!("{0} = ({0} != 0) as u8; ", b) } else { format!("assert!({} < 2, \"Schrimp FFI: a bool in `{}` is neither 0 nor 1\"); ", b, n) }
            };
            if let TypeExpr::Slice(inner) = &p.ty {
                let elem = rust_type(inner, ParamMode::Move);
                // Two underscores, so that a parameter `xs_len` next to `xs` keeps its name.
                c_params.push(format!("{}__ptr: {} {}", n, ptr_kw, elem));
                c_params.push(format!("{}__len: usize", n));
                let tag = ffi_tag(n, UnsafeSiteKind::FfiBoundarySlice);
                let bools = match elem.as_str() {
                    "bool" => format!(
                        "for b in {} unsafe {{ std::slice::from_raw_parts{}({}__ptr.cast::<u8>(), {}__len) }} {{ {}}} ",
                        tag, mut_fn, n, n, bool_ok("*b")
                    ),
                    _ => String::new(),
                };
                prep_lines.push(format!(
                    "let {} = if {}__len == 0 {{ {}[] }} else {{ assert!({}, \"Schrimp FFI: `{}` is null, misaligned, too long or overlaps another slice\"); {}{} unsafe {{ std::slice::from_raw_parts{}({}__ptr, {}__len) }} }};",
                    n, n, ref_kw, tests(n, &elem), n, bools, tag, mut_fn, n, n
                ));
                call_args.push(n.clone());
            } else if boundary.is_small_value(&p.ty) {
                let ty = boundary.rust_type(&p.ty, false);
                c_params.push(format!("{}__ptr: {} {}", n, ptr_kw, ty));
                let tag = ffi_tag(n, UnsafeSiteKind::FfiBoundaryValue);
                let bools = match boundary.has_bool(&p.ty) {
                    true => format!(
                        "let raw = {} unsafe {{ {}*{}__ptr.cast::<{}>() }}; {}",
                        tag, ref_kw, n, boundary.rust_type(&p.ty, true), boundary.for_each_bool(&p.ty, "raw", &bool_ok)
                    ),
                    false => String::new(),
                };
                prep_lines.push(format!(
                    "let {} = {{ assert!({}, \"Schrimp FFI: `{}` is null, misaligned or overlaps another argument\"); {}{} unsafe {{ {}*{}__ptr }} }};",
                    n, tests(n, &ty), n, bools, tag, ref_kw, n
                ));
                let by_ref = written || rust_type(&p.ty, p.mode).starts_with('&');
                call_args.push(if by_ref { n.clone() } else { format!("{}.clone()", n) });
            } else if rust_type(&p.ty, ParamMode::Move) == "bool" {
                c_params.push(format!("{}: u8", n));
                call_args.push(format!("{} != 0", n));
            } else {
                c_params.push(format!("{}: {}", n, rust_type(&p.ty, ParamMode::Move)));
                call_args.push(n.clone());
            }
        }

        let ret_str = match &sig.ret {
            TypeExpr::Void => String::new(),
            _ if returns_small => String::new(),
            t => format!(" -> {}", rust_type(t, ParamMode::Move)),
        };

        self.line("#[unsafe(no_mangle)]");
        self.line(&format!(
            "pub {}extern \"C\" fn {}({}){} {{",
            if places.is_empty() { "" } else { "unsafe " },
            self.files.plain(&sig.name),
            c_params.join(", "),
            ret_str
        ));
        self.indent += 1;
        for pl in prep_lines {
            self.line(&pl);
        }
        let call = format!("smp_user::{}({})", sig.name, call_args.join(", "));
        self.line(&if returns_small { format!("ret__place.write({});", call) } else { call });
        self.indent -= 1;
        self.line("}");
        self.line("");
    }

    fn emit_test_runner(&mut self, prog: &Program) {
        let mut tests = Vec::new();
        for item in &prog.items {
            if let Item::Test(t) = item {
                tests.push(t);
            }
        }
        for t in &tests {
            self.names = Names::default();
            self.current_fn_name = format!("test {}", t.name);
            self.for_avx2 = false;
            self.hoisted.clear();
            self.nums.clear();
            self.fits_proved.clear();
            self.plain_arith = false;
            self.line(&format!("fn __smp_test_{}() {{", t.name));
            self.indent += 1;
            self.emit_block_body(&t.body);
            self.indent -= 1;
            self.line("}");
        }
        // The memory of what a test gave its program belongs to no test.
        let world = if ["dst_fs(", "dst_io(", "dst_args(", "dst_input(", "dst_set_env(", "dst_exec(", "dst_program(", "dst_net(", "dst_reply(", "dst_no_reply("].iter().any(|f| self.out.contains(f)) { "__smp_reset_world(); " } else { "" };
        let world = if self.out.contains("dst_screen(") { format!("{}__smp_reset_screen(); ", world) } else { world.to_string() };
        self.line("pub fn __smp_run_tests() {");
        self.indent += 1;
        // Pre-warm stdout, stderr, IO queue, supervise panic hook & macOS libunwind TLS before DebugAllocator baselines
        self.line("let _ = __smp_io_q();");
        // On macOS a lock takes memory when it is first used, and keeps it.
        self.line(&world);
        self.line("let _ = std::env::var(\"RUST_BACKTRACE\");");
        self.line("{ use std::io::Write; let _ = std::io::stdout().flush(); let _ = std::io::stderr().write_all(b\"\"); let _ = std::io::stderr().flush(); }");
        self.line("__smp_install_supervise_hook();");
        self.line("let _ = __smp_supervise(|| { panic!(\"__smp_unwind_warmup\"); });");
        self.line("let dst_seed_opt: Option<u64> = std::env::var(\"SCHRIMP_DST_SEED\").ok().and_then(|s| s.parse::<u64>().ok());");
        self.line("let dst_active = dst_seed_opt.is_some();");
        self.line("let dst_seed_val = dst_seed_opt.unwrap_or(0);");
        self.line("if dst_active { __smp_reset_dst_state(dst_seed_val); }");
        self.line("let total_t0 = std::time::Instant::now();");
        self.line("let mut passed = 0usize;");
        self.line("let mut failed = 0usize;");
        self.line("let mut results: Vec<String> = Vec::new();");
        for t in &tests {
            self.line("{");
            self.indent += 1;
            self.line("if dst_active { __smp_reset_dst_state(dst_seed_val); }");
            self.line("let allocs_before = SCHRIMP_LIVE_ALLOCS.load(std::sync::atomic::Ordering::Relaxed);");
            self.line("let bytes_before = SCHRIMP_LIVE_BYTES.load(std::sync::atomic::Ordering::Relaxed);");
            self.line("let t0 = std::time::Instant::now();");
            self.line(&format!(
                "let res = std::panic::catch_unwind(|| __smp_test_{}());",
                t.name
            ));
            self.line("let us = t0.elapsed().as_micros();");
            self.line(&format!("{}if let Ok(mut q) = __smp_io_q().lock() {{ q.clear(); q.shrink_to_fit(); }}", world));
            self.line("let leak_allocs = (SCHRIMP_LIVE_ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs_before).max(0);");
            self.line("let leak_bytes = (SCHRIMP_LIVE_BYTES.load(std::sync::atomic::Ordering::Relaxed) - bytes_before).max(0);");
            self.line("match res {");
            self.indent += 1;
            self.line(&format!(
                "Ok(_) => {{ if dst_active && leak_allocs > 0 {{ failed += 1; results.push(format!(\"{{{{\\\"name\\\":\\\"{}\\\",\\\"status\\\":\\\"fail\\\",\\\"code\\\":\\\"DST002\\\",\\\"leak_allocs\\\":{{}},\\\"leak_bytes\\\":{{}},\\\"us\\\":{{}}}}}}\", leak_allocs, leak_bytes, us)); }} else {{ passed += 1; results.push(format!(\"{{{{\\\"name\\\":\\\"{}\\\",\\\"status\\\":\\\"pass\\\",\\\"us\\\":{{}}}}}}\", us)); }} }}",
                t.name, t.name
            ));
            self.line(&format!(
                "Err(_) => {{ failed += 1; results.push(format!(\"{{{{\\\"name\\\":\\\"{}\\\",\\\"status\\\":\\\"fail\\\",\\\"us\\\":{{}}}}}}\", us)); }}",
                t.name
            ));
            self.indent -= 1;
            self.line("}");
            self.indent -= 1;
            self.line("}");
        }
        self.line("let peak_b = SCHRIMP_PEAK_BYTES.load(std::sync::atomic::Ordering::Relaxed);");
        self.line("if dst_active { println!(\"{{\\\"dst\\\":true,\\\"seed\\\":{},\\\"passed\\\":{},\\\"failed\\\":{},\\\"peak_bytes\\\":{},\\\"elapsed_us\\\":{},\\\"tests\\\":[{}]}}\", dst_seed_val, passed, failed, peak_b, total_t0.elapsed().as_micros(), results.join(\",\")); } else { println!(\"{{\\\"passed\\\":{},\\\"failed\\\":{},\\\"peak_bytes\\\":{},\\\"elapsed_us\\\":{},\\\"tests\\\":[{}]}}\", passed, failed, peak_b, total_t0.elapsed().as_micros(), results.join(\",\")); }");
        self.line("if failed > 0 { std::process::exit(1); }");
        self.indent -= 1;
        self.line("}");
    }

    fn emit_block_body(&mut self, blk: &Block) {
        let scope = self.nums.mark();
        let names = self.names.clone();
        let nears = (self.release && !self.no_hoist && !self.seen_after_trap).then(|| Nears::new(blk));
        let mut open = Vec::new();
        for (i, st) in blk.stmts.iter().enumerate() {
            self.emit_nears(blk, nears.as_ref(), &mut open, i);
            self.emit_stmt(st);
            self.nums.assume_after(st, &blk.stmts[i + 1..], blk.tail.as_deref());
        }
        if let Some(tail) = &blk.tail {
            self.emit_nears(blk, nears.as_ref(), &mut open, blk.stmts.len());
            let s = self.expr_str(tail);
            self.line(&s);
        }
        open.iter().for_each(|t| self.end_near(t));
        self.nums.leave(scope);
        self.names = names;
    }

    /// Writes the tests before statement `k` that stand for several accesses after it, and forgets those that end there.
    fn emit_nears<'b>(&mut self, blk: &'b Block, nears: Option<&Nears<'b>>, open: &mut Vec<NearTest>, k: usize) {
        let Some(nears) = nears else { return };
        open.retain(|t| {
            let ends = t.until == k;
            if ends {
                self.end_near(t);
            }
            !ends
        });
        let zero = Expr { kind: ExprKind::Int(0), span: Span::default() };
        let head = ForHead { var: "", start: &zero, end: &zero, inclusive: false, from: String::new(), to: String::new(), sums: Vec::new(), first_sum: 0 };
        let fixed = |e: &Expr| matches!(self.ty(e), Ty::Array(..));
        let tests = self.hoist_input(&head, blk, false, false, |inp| nears.plan(k, inp, &self.harmless, &fixed));
        for mut t in tests {
            let at = t.at.as_ref().map_or_else(|| format!("{}usize", t.from), |at| self.expr_str(at));
            self.line(&format!("__smp_must_near({}, {}, {}.len());", at, t.more, t.slice));
            t.fits.retain(|sp| self.fits_proved.insert(*sp));
            self.hoisted.extend(t.spans.iter().cloned());
            open.push(t);
        }
    }

    fn end_near(&mut self, t: &NearTest) {
        t.spans.iter().for_each(|(sp, _)| drop(self.hoisted.remove(sp)));
        for sp in &t.fits {
            self.fits_proved.remove(sp);
        }
    }

    fn emit_stmt(&mut self, st: &Stmt) {
        match st {
            Stmt::Const(c) => {
                self.emit_const(c);
                self.names.hide(&c.name);
                self.names.local_consts.insert(c.name.clone());
                match const_str_layers(&c.ty) {
                    Some(0) => {
                        self.names.str_refs.insert(c.name.clone());
                    }
                    Some(d) => {
                        self.names.str_tables.insert(c.name.clone(), d);
                        self.names.const_str_tables.insert(c.name.clone());
                    }
                    None => {}
                }
                if matches!(&c.ty, TypeExpr::Slice(_)) {
                    self.names.arrays.insert(c.name.clone());
                } else if matches!(&c.ty, TypeExpr::Array(..)) {
                    self.names.arrays.insert(c.name.clone());
                    self.names.array_refs.insert(c.name.clone());
                    if const_str_layers(&c.ty).is_none() {
                        self.names.copy_params.insert(c.name.clone());
                    }
                }
                self.nums.bind_let(&c.name, false, Some(&c.ty), &c.value);
            }
            Stmt::Let {
                is_mut,
                is_ghost,
                name,
                ty,
                value,
                ..
            } => {
                if *is_ghost {
                    return;
                }
                let mut_kw = if *is_mut { "mut " } else { "" };
                let rank = ty.as_ref().and_then(vec_rank_of_type).or_else(|| self.infer_vec_rank(value));
                let has_len = self.expr_or_ty_has_len_field(ty.as_ref(), value);
                let is_let_else_ref = match &value.kind {
                    ExprKind::Match { arms, .. } => matches!(
                        &arms[..],
                        [first, second] if second.form == ArmForm::LetElse && self.facts.is_ref_arm(&self.current_fn_name, first.span)
                    ),
                    _ => false,
                };
                let from = if let ExprKind::Ident(n) = &value.kind { n.as_str() } else { "" };
                // `let mut a = xs;` of a `mut` slice takes it over; any other name for it only reads.
                let takes_over = *is_mut && ty.is_none() && self.names.mut_params.contains(from) && self.names.slice_params.contains(from);
                let same_ref = ty.is_none() && self.names.refs.contains(from);
                let is_slice = match ty {
                    Some(t) => matches!(t, TypeExpr::Slice(_)),
                    None => matches!(self.ty(value), Ty::Slice(_)) || self.facts.is_lent_vec(&self.current_fn_name, value.span),
                };
                let is_item = self.facts.is_lent_item(&self.current_fn_name, value.span);
                let is_str_item = is_item && self.const_str_depth(value) == Some(0);
                let str_table_depth = if !*is_mut && is_slice { self.const_str_depth(value).filter(|&d| d >= 1) } else { None };
                let ty_str = if is_let_else_ref || is_str_item || str_table_depth.is_some() {
                    String::new()
                } else {
                    ty.as_ref()
                        .map(|t| format!(": {}", rust_type(t, ParamMode::Move)))
                        .unwrap_or_default()
                };
                let val_str = if takes_over {
                    from.to_string()
                } else if is_str_item {
                    self.const_str_raw(value)
                } else if str_table_depth.is_some() {
                    let raw = self.const_str_raw(value);
                    if matches!(self.ty(value), Ty::Array(..)) { format!("&{}[..]", raw) } else { raw }
                } else if is_item {
                    format!("&{}", self.expr_str(value))
                } else {
                    self.expr_str(value)
                };
                // Calling a closure that changes something needs a `mut` name.
                let mut_kw = if matches!(value.kind, ExprKind::Closure { .. }) { "mut " } else { mut_kw };
                self.line(&format!("let {}{}{} = {};", mut_kw, name, ty_str, val_str));
                self.nums.bind_let(name, *is_mut, ty.as_ref(), value);
                let is_part = match &value.kind {
                    ExprKind::SliceIndex { base, args } => {
                        !*is_mut && plain_range(args).is_some() && matches!(&base.kind, ExprKind::Ident(b) if self.names.arrays.contains(b))
                    }
                    _ => false,
                };
                self.names.hide(name);
                if is_str_item {
                    self.names.str_refs.insert(name.clone());
                } else if let Some(d) = str_table_depth {
                    self.names.str_tables.insert(name.clone(), d);
                    self.names.slice_params.insert(name.clone());
                    self.names.arrays.insert(name.clone());
                } else if same_ref || is_item || is_let_else_ref {
                    self.names.refs.insert(name.clone());
                }
                if takes_over {
                    self.names.mut_params.insert(name.clone());
                }
                if is_slice {
                    self.names.slice_params.insert(name.clone());
                }
                if is_part || ((is_item || is_let_else_ref) && matches!(self.ty(value), Ty::Vec(_) | Ty::Array(..))) || ty.as_ref().map_or_else(|| makes_vec(value), is_array_type) {
                    self.names.arrays.insert(name.clone());
                }
                if let Some(rank) = rank {
                    self.names.vec_vars.insert(name.clone(), rank);
                }
                if has_len {
                    self.names.struct_len_vars.insert(name.clone());
                }
            }
            Stmt::Assign { target, op, value, span } => {
                if let Some(line) = self.narrow_step(target, *op, value, *span) {
                    return self.line(&line);
                }
                let joins = *op == AssignOp::Add && *self.ty(target) == Ty::Str;
                let v = if joins { self.text(value) } else { self.expr_str(value) };
                // Text that reads the place it changes makes an owned copy first so the borrow ends.
                let owns_rhs = joins && place_root(target).is_some_and(|r| mentions(value, r));
                let named = match &target.kind {
                    // The last index has a name of its own where it needs one.
                    ExprKind::Index(list, _) if !joins && self.map_parts(list).is_none() => self.name_indexes(list, false),
                    _ => self.name_indexes(target, false),
                };
                if owns_rhs {
                    self.line(&format!("{{ let __value = ({}).to_string(); {}", v, named.lets));
                    self.indent += 1;
                    self.emit_assign(target, *op, value, *span, "&__value[..]".to_string());
                    self.indent -= 1;
                    self.line("}");
                } else if joins && !named.lets.is_empty() {
                    // `match` keeps alive what `v` is a part of.
                    self.line(&format!("match {} {{ __value => {{ {}", v, named.lets));
                    self.indent += 1;
                    self.emit_assign(target, *op, value, *span, "__value".to_string());
                    self.indent -= 1;
                    self.line("} }");
                } else if named.lets.is_empty() {
                    self.emit_assign(target, *op, value, *span, v);
                } else {
                    self.line(&format!("{{ let __value = {}; {}", v, named.lets));
                    self.indent += 1;
                    self.emit_assign(target, *op, value, *span, "__value".to_string());
                    self.indent -= 1;
                    self.line("}");
                }
                self.unname(&named);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let c = self.expr_str(cond);
                let scope = self.nums.mark();
                self.line(&format!("if {} {{", c));
                self.indent += 1;
                self.nums.assume(cond, true, then_blk);
                self.emit_block_body(then_blk);
                self.nums.leave(scope);
                self.indent -= 1;
                if let Some(eb) = else_blk {
                    self.line("} else {");
                    self.indent += 1;
                    self.nums.assume(cond, false, eb);
                    self.emit_block_body(eb);
                    self.nums.leave(scope);
                    self.indent -= 1;
                }
                self.line("}");
            }
            Stmt::While { cond, body, .. } => {
                let c = self.expr_str(cond);
                self.line(&format!("while {} {{", c));
                self.indent += 1;
                self.emit_block_body(body);
                self.indent -= 1;
                self.line("}");
            }
            Stmt::ForRange {
                lanes,
                var,
                start,
                end,
                inclusive,
                body,
                span,
                ..
            } => {
                let sums = if lanes.is_some() { lane_sums(body, &|e| self.float_type(e)) } else { Vec::new() };
                let (from, to) = (self.expr_str(start), self.expr_str(end));
                let head = ForHead { var, start, end, inclusive: *inclusive, from, to, sums, first_sum: self.lane_steps.len() };
                let scope = self.nums.mark();
                let names = self.names.clone();
                self.nums.bind_for(var, start, end, *inclusive);
                self.names.hide(var);
                if self.facts.short_loops.contains(&(span.start, span.end)) {
                    self.emit_rounds(&head, &head.from, &head.to, body);
                } else {
                    self.emit_for(&head, body);
                }
                self.nums.leave(scope);
                self.names = names;
            }
            Stmt::Ret { value, .. } => {
                if let Some(v) = value {
                    let s = self.expr_str(v);
                    self.line(&format!("return {};", s));
                } else {
                    self.line("return;");
                }
            }
            Stmt::Break(_) => self.line("break;"),
            Stmt::Cont(_) => self.line(self.next_round()),
            Stmt::GhostBlock { .. } => {
                // Erased completely at runtime!
            }
            Stmt::Expr(e) => {
                // Erase `proof_assert(...)` and `@lemma` calls completely at runtime!
                if is_erased_proof_expr(e, &self.lemma_fns) {
                    return;
                }
                let s = self.expr_str(e);
                self.line(&format!("{};", s));
            }
        }
    }

    fn param_use(&self, callee: &str, idx: usize) -> Option<ParamUse> {
        self.fn_params.get(callee)?.get(idx).map(ParamUse::of)
    }

    /// `for var in (from)..(to) { body }`, with blocks of pixels before it where that is faster.
    fn emit_loop(&mut self, head: &ForHead, from: &str, to: &str, body: &Block) {
        let pixels = self.plan_pixels(head, body);
        if pixels.is_empty() {
            self.emit_plain_loop(head, from, to, body);
        } else {
            self.emit_pixels(head, from, to, body, &pixels);
        }
    }

    /// The loop, or two of them where 16 bits are faster in all but short loops.
    fn emit_plain_loop(&mut self, head: &ForHead, from: &str, to: &str, body: &Block) {
        let once = |text: &str, e: &Expr| text.starts_with("__smp_") || calls_nothing(e);
        let narrow = self.narrow_math(head, body).filter(|_| once(from, head.start) && once(to, head.end));
        let Some(narrow) = narrow else { return self.emit_rounds(head, from, to, body) };
        if self.rounds(head).lo >= MANY {
            return self.emit_rounds(head, from, to, &narrow);
        }
        let short_too = if self.for_avx2 || self.kind == EmitKind::Wasm { "" } else { "SMP_SHORT_TOO || " };
        self.line(&format!("if {short_too}({to}) / {MANY} > ({from}) / {MANY} {{"));
        self.indent += 1;
        self.emit_rounds(head, from, to, &narrow);
        self.indent -= 1;
        self.line("} else {");
        self.indent += 1;
        self.emit_rounds(head, from, to, body);
        self.indent -= 1;
        self.line("}");
    }

    fn emit_rounds(&mut self, head: &ForHead, from: &str, to: &str, body: &Block) {
        let dots = if head.inclusive { "..=" } else { ".." };
        self.line(&format!("for {} in ({}){}({}) {{", head.var, from, dots, to));
        self.indent += 1;
        self.next_lane(head);
        self.emit_block_body(body);
        self.indent -= 1;
        self.line("}");
    }

    /// `target op= value;`, where `v` is the value written out.
    /// A part of `e` calls a function whose result has a type that the caller chooses.
    fn asks_for_type(&self, e: &Expr) -> bool {
        struct V<'a>(&'a HashMap<String, HashSet<String>>, bool);
        impl Visit for V<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                self.1 |= matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(n) if self.0.get(n).is_some_and(|t| !t.is_empty())));
                !self.1
            }
        }
        let mut v = V(&self.fn_type_params, false);
        walk_expr(&mut v, e);
        v.1
    }

    fn emit_assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span, v: String) {
        // `x /= f(vec_new())`: a number can be divided by itself and by a reference, so Rust does not choose.
        let v = match self.ty(target) {
            Ty::Int(n) | Ty::Float(n) if op != AssignOp::Set && self.asks_for_type(value) => format!("{{ let __v: {} = {}; __v }}", n, v),
            _ => v,
        };
        if self.facts.alone.contains(&(span.start, span.end)) {
            self.line("__smp_alone(());");
        }
        if let Some(place) = self.lane_steps.get(&(span.start, span.end)) {
            let line = place.step(op, &v);
            return self.line(&line);
        }
        if op == AssignOp::Add && *self.ty(target) == Ty::Str {
            let t = self.target_str(target);
            self.line(&format!("{}.push_str({});", t, v));
            return;
        }
        // `m[k] = v`: insert or replace the entry in a map.
        if op == AssignOp::Set {
            if let ExprKind::Index(base, key) = &target.kind {
                if let Some((_, key_ty, _)) = self.map_parts(base) {
                    let b = self.place_str(base);
                    let set = if self.named.borrow().contains_key(&(key.span.start, key.span.end)) {
                        let tmp = self.named.borrow().get(&(key.span.start, key.span.end)).cloned().unwrap();
                        if *key_ty == Ty::Str {
                            format!("{}.__smp_set_str(&{}[..], __r);", b, tmp)
                        } else if self.copies_here(key_ty) {
                            format!("{}.insert({}, __r);", b, tmp)
                        } else {
                            format!("{}.__smp_set_ref(&{}, __r);", b, tmp)
                        }
                    } else if *key_ty == Ty::Str {
                        if matches!(key.kind, ExprKind::Str(_) | ExprKind::Ident(_)) || self.part_of_text(key).is_some() {
                            format!("{}.__smp_set_str({}, __r);", b, self.text(key))
                        } else {
                            format!("let __k = {}; {}.insert(__k, __r);", self.expr_str(key), b)
                        }
                    } else if self.copies_here(key_ty) {
                        format!("let __k = {}; {}.insert(__k, __r);", self.expr_str(key), b)
                    } else if matches!(key.kind, ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. }) {
                        format!("{}.__smp_set_ref({}, __r);", b, self.borrowed(key))
                    } else {
                        format!("let __k = {}; {}.insert(__k, __r);", self.expr_str(key), b)
                    };
                    self.line(&format!("{{ let __r = {}; {} }}", v, set));
                    return;
                }
            }
        }
        let checked = op.bin().and_then(|b| self.check_of(b, target, value, span));
        // Rust computes the right side of `xs[i] += ..` first for numbers, and after it borrowed `xs` for vectors.
        let value_first = op != AssignOp::Set
            && (matches!(self.ty(target), Ty::Named(..) | Ty::Param(_)) || self.target_has_map(target))
            && (may_have_effects(value) || place_root(target).is_some_and(|r| mentions(value, r)));
        // Vector swizzle lvalue assignment desugaring (`v.xz = vec2(1.0, 2.0)`)
        if let ExprKind::Field(base, swiz) = &target.kind {
            if let Some(lanes) = parse_swizzle_lanes(swiz).filter(|l| l.len() > 1 && self.infer_vec_rank(base).is_some()) {
                let b = self.place_str(base);
                // An index in the place may call something, so it is worked out once.
                let (place, b) = if let ExprKind::Ident(_) = base.kind { (String::new(), b) } else { (format!("let __p = &mut {}; ", b), "__p".to_string()) };
                let pairs = || lanes.iter().zip(['x', 'y', 'z', 'w']);
                let old: Vec<String> = pairs().map(|(from, to)| format!("{}: {}.{}", to, b, from)).collect();
                let new = op.bin().map(|b| format!("let __r = (Vec{} {{ {} }}) {} __r; ", lanes.len(), old.join(", "), b.as_str()));
                let sets: String = pairs().map(|(to, from)| format!("{}.{} = __r.{}; ", b, to, from)).collect();
                self.line(&format!("{{ let __r = {}; {}{}{}}}", v, place, new.unwrap_or_default(), sets));
                return;
            }
        }
        if let ExprKind::Index(base, idx) = &target.kind {
            if self.map_parts(base).is_none() {
                if let Some(s) = field_path(base) {
                    let span_key = (target.span.start, target.span.end);
                    let apart = value_first || mentions(idx, root_of(&s)) || !calls_nothing(idx) || !calls_nothing(value);
                    if let Some((wid, vc_sha, req_g)) = self.proved_witnesses.get(&span_key) {
                        let w = SiteWitness::mint_bounds(wid.clone(), true, self.current_fn_name.clone(), span_key, vc_sha.clone(), *req_g);
                        let i = self.proved_index_str(idx);
                        self.line(&unchecked_store(&s, apart, &i, &w.inline_tag(), checked, op, &v));
                        return;
                    } else if let Some(h) = self.hoisted.get(&span_key) {
                        let w = SiteWitness::mint_hoisted(self.current_fn_name.clone(), h, span_key);
                        let i = self.expr_str(idx);
                        self.line(&unchecked_store(&s, apart, &i, &w.inline_tag(), checked, op, &v));
                        return;
                    }
                }
            }
        }
        let t = self.target_str(target);
        self.line(&match checked {
            // Reading a name twice is free; Rust evaluates the right side of `x += f()` first.
            Some(Checked::Same(f)) if matches!(target.kind, ExprKind::Ident(_)) && !may_have_effects(value) => {
                format!("{} = {}({}, {});", t, f, t, v)
            }
            Some(c) => match &target.kind {
                ExprKind::Index(base, idx) if self.map_parts(base).is_none() => c.assign(
                    &format!("let __i = {}; ", self.usize_str(idx)),
                    &format!("&mut {}[__i]", self.place_str(base)),
                    op,
                    &v,
                ),
                _ => c.assign("", &format!("&mut {}", t), op, &v),
            },
            None => match &target.kind {
                // `v[v.len - 1] = x`: the index reads what the store borrows.
                ExprKind::Index(base, idx) if self.map_parts(base).is_none() && place_root(base).is_some_and(|b| mentions(idx, b)) => format!(
                    "{{ let __r = {}; let __i = {}; {}[__i] {} __r; }}",
                    v, self.usize_str(idx), self.place_str(base), op.as_str()
                ),
                _ if value_first => format!("{{ let __r = {}; {} {} __r; }}", v, t, op.as_str()),
                _ => format!("{} {} {};", t, op.as_str(), v),
            },
        });
    }

    /// Writes a loop in up to three copies: without the checks that tests before it make needless, the same
    /// with overflow checks, and with every check.
    fn emit_for(&mut self, head: &ForHead, body: &Block) {
        let mut sums = self.plan_loop_sums(body);
        let lists = std::mem::take(&mut sums.lists);
        let mut plan = self.plan_hoist(head, body, true).unwrap_or_default();
        if !head.sums.is_empty() {
            if let Some(woven) = self.plan_lanes(head, body, &plan, &sums) {
                return self.emit_copies(head, body, plan, &sums, |g, from| g.emit_lanes(head, from, body, woven));
            }
        } else if let Some(m) = self.plan_measured(head, body, &plan, &sums) {
            return self.emit_copies(head, body, plan, &sums, |g, from| g.emit_measured(head, from, body, &m));
        } else if let Some(l) = self.plan_limits(head, body, &plan, &sums) {
            return self.emit_copies(head, body, plan, &sums, |g, from| g.emit_limits(head, from, body, &l));
        }
        let narrow = self.plan_narrow(head, body, &sums);
        if narrow.is_none() {
            plan = self.plan_hoist(head, body, false).unwrap_or_default();
        }
        // A short loop fails the test of the lists, and would lose what other tests can do for it.
        if plan.tests.is_empty() || plan.only_tables {
            sums.spans.extend(lists.iter().flat_map(|l| l.steps.iter().copied()));
            sums.lists = lists;
        }
        if let Some(n) = narrow {
            self.emit_copies(head, body, plan, &sums, |g, from| g.add_in_parts(head, |g| g.emit_narrow(head, from, body, &n)));
        } else if plan.tests.is_empty() && plan.must.is_empty() && sums.sums.is_empty() && sums.lists.is_empty() {
            self.add_in_parts(head, |g| g.emit_loop(head, &head.from, &head.to, body));
        } else {
            self.emit_copies(head, body, plan, &sums, |g, from| g.add_in_parts(head, |g| g.emit_loop(head, from, "__smp_end", body)));
        }
    }

    /// Two copies of a loop: `fast` when the tests before it hold, else one with every check. Tests that
    /// only fail when the loop is going to trap stop the program right away, and need no second copy.
    fn emit_copies(&mut self, head: &ForHead, body: &Block, plan: HoistPlan, sums: &SumPlan, fast: impl FnOnce(&mut Self, &str)) {
        self.line("{");
        self.indent += 1;
        let from = if matches!(head.start.kind, ExprKind::Int(_)) {
            head.from.clone()
        } else {
            self.line(&format!("let __smp_start = ({});", head.from));
            "__smp_start".to_string()
        };
        self.line(&format!("let __smp_end = ({});", head.to));
        let mut tests: Vec<String> = Vec::new();
        if !plan.tests.is_empty() || !plan.must.is_empty() {
            self.line(&format!(
                "let __smp_last = {}(__smp_end);",
                if head.inclusive { "__smp_wide" } else { "__smp_wide_before" }
            ));
            let from_name = from == "__smp_start";
            if plan.tests.iter().filter_map(LoopTest::poly).any(Poly::subtracts) {
                let first = if from_name { "__smp_wide(__smp_start)".to_string() } else { format!("({} as SmpWide)", from) };
                self.line(&format!("let __smp_first = {};", first));
            }
            if !plan.must.is_empty() {
                self.line(&format!("if {} {} __smp_end {{", from, if head.inclusive { "<=" } else { "<" }));
                self.indent += 1;
                for t in &plan.must {
                    let stop = self.hoist_must(t, head.var);
                    self.line(&stop);
                }
                self.indent -= 1;
                self.line("}");
            }
            if from_name && !plan.tests.is_empty() {
                tests.push("__smp_nonneg(__smp_start)".to_string());
            }
            tests.extend(plan.tests.iter().map(|t| self.hoist_test(t, head.var)));
        }
        for s in &sums.sums {
            tests.push(format!(
                "__smp_sum_fits({}, {}, __smp_end, {}, {}, {})",
                self.read_name(&s.name), from, head.inclusive, s.lo, s.hi
            ));
        }
        for s in &sums.lists {
            tests.push(format!("__smp_counts_fit(&{}[..], {}, __smp_end, {}, {}, {})", s.list, from, head.inclusive, s.lo, s.hi));
        }
        if !tests.is_empty() {
            self.line(&format!("if {} {{", tests.join(" && ")));
            self.indent += 1;
        }
        let outer = self.hoisted.clone();
        self.hoisted.extend(plan.spans);
        let outer_fits = self.fits_proved.clone();
        self.fits_proved.extend(plan.fits);
        self.fits_proved.extend(sums.spans.iter().copied());
        fast(self, &from);
        self.hoisted = outer;
        self.fits_proved = outer_fits;
        if !tests.is_empty() {
            self.indent -= 1;
            self.line("} else {");
            self.indent += 1;
            let was = std::mem::replace(&mut self.no_hoist, true);
            self.add_in_parts(head, |g| g.emit_loop(head, &from, "__smp_end", body));
            self.no_hoist = was;
            self.indent -= 1;
            self.line("}");
        }
        self.indent -= 1;
        self.line("}");
    }

    fn can_narrow(&self, head: &ForHead) -> bool {
        self.release && !self.no_hoist && !self.plain_arith && !head.inclusive
    }

    /// The body of a loop with its arithmetic in 16 bits (`narrow_math`).
    fn narrow_math(&self, head: &ForHead, body: &Block) -> Option<Block> {
        // LLVM unrolls a short loop, and then has a harder time with 16 bits than with 32.
        if !self.can_narrow(head) || self.most_rounds(head) <= SHORT {
            return None;
        }
        narrow_body(&NarrowInput {
            loop_var: head.var,
            end: head.end,
            body,
            env: &self.nums,
            unchecked: &|sp| self.hoisted.contains_key(sp) || self.proved_witnesses.contains_key(sp),
            fits: &|sp| self.fits_proved.contains(sp),
            erased: &|e| is_erased_proof_expr(e, &self.lemma_fns),
        })
    }

    fn plan_narrow(&self, head: &ForHead, body: &Block, sums: &SumPlan) -> Option<NarrowPlan> {
        // Code that runs after a trap would see a total without the last block.
        if head.inclusive || self.seen_after_trap || self.most_rounds(head) <= SHORT {
            return None;
        }
        plan_narrow(&sums.sums, body, &|e| match self.ty(e) {
            Ty::Int(n) => IntTy::named(n).map_or(64, IntTy::most_bits),
            Ty::Bool => 8,
            Ty::Float(n) if *n == "f64" => 64,
            _ => 32,
        })
    }

    /// Blocks of rounds that add to totals of their own (`narrow_sums`).
    fn emit_narrow(&mut self, head: &ForHead, from: &str, body: &Block, n: &NarrowPlan) {
        self.line(&format!("let mut __smp_from = {};", from));
        self.line("while __smp_from < __smp_end {");
        self.indent += 1;
        self.line(&format!("let __smp_to = __smp_block_of(__smp_from, __smp_end, {});", n.rounds));
        for (k, s) in n.sums.iter().enumerate() {
            self.line(&format!("let mut __smp_s{}: {} = 0;", k, s.narrow));
            self.narrowed.extend(s.steps.iter().map(|sp| (*sp, (format!("__smp_s{}", k), s.narrow))));
        }
        self.emit_loop(head, "__smp_from", "__smp_to", body);
        // A narrow loop has no loop inside.
        self.narrowed.clear();
        for (k, s) in n.sums.iter().enumerate() {
            let total = self.read_name(&s.name);
            self.line(&format!("{} = {}.wrapping_add(__smp_s{} as {});", total, total, k, s.wide));
        }
        self.line("__smp_from = __smp_to;");
        self.indent -= 1;
        self.line("}");
    }

    /// `total += x` in a loop where the total of the block takes it.
    fn narrow_step(&self, target: &Expr, op: AssignOp, value: &Expr, span: Span) -> Option<String> {
        if self.narrowed.is_empty() {
            return None;
        }
        let change = change_of(target, op, value, span)?;
        let (small, ty) = self.narrowed.get(&change.span)?;
        let x = self.expr_str(change.amount);
        // A number whose type only the total tells, like `2 & 4000000000`, would become an `i32`.
        let x = match (self.ty(target), self.ty(change.amount)) {
            (Ty::Int(wide), _) => format!("{{ let __x: {} = {}; __x }}", wide, x),
            (_, Ty::Int(_)) => x,
            _ => return None,
        };
        let f = if change.op == ArithOp::Sub { "wrapping_sub" } else { "wrapping_add" };
        Some(format!("{} = {}.{}(({}) as {});", small, small, f, x, ty))
    }

    /// A loop whose overflow checks a look at its numbers can replace, block by block (`measured_loops`).
    fn emit_measured(&mut self, head: &ForHead, from: &str, body: &Block, m: &MeasuredLoop) {
        self.line(&format!("let __smp_look = __smp_long_enough({}, __smp_end);", from));
        if !m.in_blocks() {
            self.line("if __smp_look && {");
            return self.emit_looked(head, from, "__smp_end", body, m);
        }
        self.line(&format!("let mut __smp_from = {};", from));
        self.line("while __smp_from < __smp_end {");
        self.indent += 1;
        self.line("let __smp_to = if __smp_look { __smp_block_end(__smp_from, __smp_end) } else { __smp_end };");
        match &m.only_writes {
            Some(names) if m.loads().next().is_some() => self.emit_looking(head, body, m, names),
            _ => {
                self.line("if __smp_look && {");
                self.emit_looked(head, "__smp_from", "__smp_to", body, m);
            }
        }
        self.line("__smp_from = __smp_to;");
        self.indent -= 1;
        self.line("}");
    }

    /// The look at one block (the rest of a condition) and the two loops it picks from.
    fn emit_looked(&mut self, head: &ForHead, from: &str, to: &str, body: &Block, m: &MeasuredLoop) {
        self.indent += 1;
        self.emit_unseen(m);
        if m.loads().next().is_some() {
            self.line(&format!("for {} in {}..{} {{", head.var, from, to));
            self.emit_see(m);
            self.line("}");
        }
        let fits = self.emit_steps(m, from, to, &[]);
        self.line(&fits);
        self.indent -= 1;
        self.line("} {");
        self.indent += 1;
        self.emit_fitting(m, |g| g.emit_loop(head, from, to, body));
        self.indent -= 1;
        self.line("} else {");
        self.indent += 1;
        self.emit_loop(head, from, to, body);
        self.indent -= 1;
        self.line("}");
    }

    /// One block that is measured while it runs, and once more from the old values of `names` if that was
    /// not good enough.
    fn emit_looking(&mut self, head: &ForHead, body: &Block, m: &MeasuredLoop, names: &[String]) {
        self.line("let mut __smp_fit = false;");
        self.line("if __smp_look {");
        self.indent += 1;
        let old: Vec<String> = names.iter().map(|n| format!("{},", self.read_name(n))).collect();
        self.line(&format!("let __smp_old = ({});", old.join(" ")));
        self.emit_unseen(m);
        self.line(&format!("for {} in __smp_from..__smp_to {{", head.var));
        self.indent += 1;
        self.line("{");
        self.emit_see(m);
        self.line("}");
        self.emit_fitting(m, |g| g.emit_block_body(body));
        self.indent -= 1;
        self.line("}");
        let fits = self.emit_steps(m, "__smp_from", "__smp_to", names);
        self.line(&format!("__smp_fit = {};", fits));
        let back: Vec<String> = names.iter().enumerate().map(|(k, n)| format!("{} = __smp_old.{};", self.read_name(n), k)).collect();
        self.line(&format!("if !__smp_fit {{ {} }}", back.join(" ")));
        self.indent -= 1;
        self.line("}");
        self.line("if !__smp_fit {");
        self.indent += 1;
        self.emit_loop(head, "__smp_from", "__smp_to", body);
        self.indent -= 1;
        self.line("}");
    }

    /// Code in which the arithmetic that `m` is about needs no checks.
    fn emit_fitting(&mut self, m: &MeasuredLoop, code: impl FnOnce(&mut Self)) {
        let outer = self.fits_proved.clone();
        self.fits_proved.extend(m.fits.iter().copied());
        code(self);
        self.fits_proved = outer;
    }

    fn emit_unseen(&mut self, m: &MeasuredLoop) {
        for (k, _) in m.loads() {
            self.line(&format!("let mut __smp_seen{} = __smp_unseen();", k));
        }
    }

    fn emit_see(&mut self, m: &MeasuredLoop) {
        self.indent += 1;
        let (scope, names) = (self.nums.mark(), self.names.clone());
        m.lets.iter().for_each(|st| self.emit_stmt(st));
        for (k, e) in m.loads() {
            let x = self.expr_str(e);
            self.line(&format!("__smp_see(&mut __smp_seen{}, {});", k, x));
        }
        self.nums.leave(scope);
        self.names = names;
        self.indent -= 1;
    }

    /// Follows the arithmetic of a block on ranges. The result tells whether all of it fits. The old values
    /// of `saved` are in `__smp_old`.
    fn emit_steps(&mut self, m: &MeasuredLoop, from: &str, to: &str, saved: &[String]) -> String {
        let val = |v: &Val| match v {
            Val::Known(r) => format!("SmpSpan::new({:?}, {:?})", r.lo as f64, r.hi as f64),
            Val::Step(k) => format!("__smp_r{}", k),
        };
        let mut fits = Vec::new();
        for (k, s) in m.steps.iter().enumerate() {
            let span = match &s.what {
                What::Load(_) => format!("__smp_seen{}.span()", k),
                What::LoopVar => format!("__smp_loop_span({}, {})", from, to),
                What::Fixed(e) => format!("__smp_fixed({})", self.expr_str(e)),
                What::Arith(op, a, b) => {
                    let f = match op {
                        ArithOp::Add => "add",
                        ArithOp::Sub => "sub",
                        ArithOp::Mul => "mul",
                    };
                    format!("{}.{}({})", val(a), f, val(b))
                }
                What::Neg(a) => format!("{}.neg()", val(a)),
                What::Abs(a) => format!("{}.abs()", val(a)),
                What::Join(a, b) => format!("{}.join({})", val(a), val(b)),
                What::Clip(a, r) => format!("{}.clip({})", val(a), val(&Val::Known(*r))),
                What::Cast(a, t) => format!("{}.cast::<{}>()", val(a), t.name()),
                What::Total(n, change) => {
                    let before = saved.iter().position(|s| s == n).map_or(self.read_name(n), |k| format!("__smp_old.{}", k));
                    format!("__smp_fixed({}).total({})", before, val(change))
                }
            };
            self.line(&format!("let __smp_r{} = {};", k, span));
            if let (true, Some(t)) = (s.check, s.ty) {
                // One side is enough where the other cannot be crossed. What nothing asks for is not measured.
                let f = match s.what {
                    What::Arith(ArithOp::Sub, ..) if !t.is_signed() => "above_min",
                    _ if !t.is_signed() => "below_max",
                    _ => "fits",
                };
                fits.push(format!("__smp_r{}.{}::<{}>()", k, f, t.name()));
            }
        }
        fits.join(" && ")
    }

    fn plan_measured<'a>(&self, head: &ForHead, body: &'a Block, plan: &HoistPlan, sums: &SumPlan) -> Option<MeasuredLoop<'a>> {
        if !self.release || self.no_hoist || self.plain_arith || head.inclusive {
            return None;
        }
        self.measured_input(head, body, plan, sums, &[], measured_loop)
    }

    /// `side_by_side`: statements that need nothing from the round before, because of the way the loop is written.
    fn measured_input<'a, R>(
        &self, head: &ForHead, body: &'a Block, plan: &HoistPlan, sums: &SumPlan, side_by_side: &[Span], look: impl FnOnce(&MeasuredInput<'_, 'a>) -> R,
    ) -> R {
        look(&MeasuredInput {
            loop_var: head.var,
            body,
            env: &self.nums,
            param_uses: &|callee, i| self.param_use(callee, i),
            fns: &self.quiet_fns,
            totals: &sums.open,
            fits: &|sp| {
                let apart = side_by_side.iter().any(|x| (x.start, x.end) == *sp);
                apart || self.fits_proved.contains(sp) || plan.fits.contains(sp) || sums.spans.contains(sp)
            },
            covered: [&plan.spans, &self.hoisted],
            any_index: !head.sums.is_empty(),
            erased: &|e| is_erased_proof_expr(e, &self.lemma_fns),
        })
    }

    fn plan_hoist(&self, head: &ForHead, body: &Block, in_blocks: bool) -> Option<HoistPlan> {
        if !self.release || self.no_hoist {
            return None;
        }
        let harmless = !self.seen_after_trap && self.harmless.block(body);
        let tables = bounded_indexes(body, &self.nums, &|e| is_erased_proof_expr(e, &self.lemma_fns));
        self.hoist_input(head, body, in_blocks, harmless, |inp| plan_loop(&HoistInput { tables, ..*inp }))
    }

    fn hoist_input<R>(&self, head: &ForHead, body: &Block, in_blocks: bool, harmless: bool, plan: impl FnOnce(&HoistInput) -> R) -> R {
        plan(&HoistInput {
            loop_var: head.var,
            start: head.start,
            end: head.end,
            inclusive: head.inclusive,
            body,
            is_list: &|p| if p.contains('.') { self.nums.is_list(p) } else { self.names.arrays.contains(p) },
            // In blocks the index of a proved access is needed too.
            done: &|sp| self.hoisted.contains_key(sp) || !in_blocks && self.proved_index_spans.contains(sp),
            lemma_fns: &self.lemma_fns,
            param_uses: &|callee, i| self.param_use(callee, i),
            lanes_of: &|name| self.nums.lanes_of(name),
            in_blocks,
            int_type_of: &|name| self.nums.int_type_of(name),
            tables: BTreeMap::new(),
            harmless,
        })
    }

    fn plan_loop_sums(&self, body: &Block) -> SumPlan {
        if !self.release || self.no_hoist || self.plain_arith {
            return SumPlan::default();
        }
        plan_sums(body, &self.nums, &|callee, i| self.param_use(callee, i))
    }

    /// The witness of an access that a test before the loop covers.
    fn hoisted_tag(&self, span: Span) -> Option<String> {
        let key = (span.start, span.end);
        let h = self.hoisted.get(&key)?;
        Some(SiteWitness::mint_hoisted(self.current_fn_name.clone(), h, key).inline_tag())
    }

    fn read_name(&self, v: &str) -> String {
        if self.names.mut_params.contains(v) { format!("(*{})", v) } else { v.to_string() }
    }

    /// Kind and bounds of a value. The type checker knows the type of more values than `nums`.
    fn num(&self, e: &Expr) -> Num {
        match (self.nums.num(e), self.ty(e)) {
            (Num::Unknown, Ty::Int(t)) => IntTy::named(t).map_or(Num::Unknown, |t| Num::Int { ty: Some(t), range: t.values() }),
            (Num::Unknown, Ty::Float(_) | Ty::AnyFloat) => Num::NotInt,
            (Num::Unknown, Ty::Named(n, _)) if builtins::OPERATORS.iter().any(|o| o.on == n) => Num::NotInt,
            (num, _) => num,
        }
    }

    /// How `l op r` has to be written so that an overflow stops the program; `None` if it cannot overflow.
    fn arith_check(&self, op: ArithOp, l: &Expr, r: &Expr, span: Span) -> Option<Checked> {
        if self.plain_arith || self.fits_proved.contains(&(span.start, span.end)) {
            return None;
        }
        match (self.num(l), self.num(r)) {
            (Num::NotInt, _) | (_, Num::NotInt) => None,
            (Num::Int { .. }, Num::Int { .. }) if self.nums.always_fits(op, l, r) => None,
            (Num::Int { .. }, Num::Int { .. }) => Some(Checked::Same(match op {
                ArithOp::Add => "__smp_add",
                ArithOp::Sub => "__smp_sub",
                ArithOp::Mul => "__smp_mul",
            })),
            _ => Some(Checked::Any(match op {
                ArithOp::Add => "__smp_add_ok",
                ArithOp::Sub => "__smp_sub_ok",
                ArithOp::Mul => "__smp_mul_ok",
            })),
        }
    }

    /// The same for `x << k` and `x >> k`: the program stops when `k` is not below the width of `x`.
    fn shift_check(&self, right: bool, x: &Expr, k: &Expr, span: Span) -> Option<Checked> {
        if self.plain_arith || self.fits_proved.contains(&(span.start, span.end)) {
            return None;
        }
        match (self.num(x), self.num(k)) {
            (Num::NotInt, _) => None,
            (Num::Int { ty: Some(t), .. }, Num::Int { range, .. }) if range.lo >= 0 && range.hi < i128::from(t.sure_bits()) => None,
            (Num::Int { .. }, Num::Int { .. }) => Some(Checked::Same(if right { "__smp_shr" } else { "__smp_shl" })),
            _ => Some(Checked::Any("__smp_shift_ok")),
        }
    }

    fn check_of(&self, op: BinOp, l: &Expr, r: &Expr, span: Span) -> Option<Checked> {
        match op {
            BinOp::Shl | BinOp::Shr => self.shift_check(op == BinOp::Shr, l, r, span),
            _ => self.arith_check(ArithOp::of_bin(op)?, l, r, span),
        }
    }

    /// An index that `@verify(bounds)` showed to be in bounds: its value is no more than a length.
    fn proved_index_str(&self, e: &Expr) -> String {
        if let ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), l, r) = &e.kind {
            let int_ty = |x: &Expr| match self.nums.num(x) {
                Num::Int { ty, .. } => ty,
                _ => None,
            };
            if int_ty(l).or(int_ty(r)).is_some_and(IntTy::holds_lengths) {
                return format!("({} {} {})", self.expr_str(l), op.as_str(), self.expr_str(r));
            }
        }
        self.expr_str(e)
    }

    /// The part of `p` that is added (`sign` 1) or taken away (`sign` -1), with the loop variable at `at`.
    fn hoist_side(&self, p: &Poly, sign: i64, loop_var: &str, at: &str) -> String {
        let wide = |v: &String| {
            if v == loop_var { at.to_string() } else { format!("__smp_wide({})", self.read_name(v)) }
        };
        let term = |coef: i64, vars: &[String]| {
            let prod = vars.iter().map(wide).reduce(|acc, v| format!("__smp_wmul({}, {})", acc, v)).expect("terms have a variable");
            if coef == 1 { prod } else { format!("__smp_wmul({}, {})", prod, coef) }
        };
        let terms = p.terms.iter().filter(|t| t.coef.signum() == sign).map(|t| term(t.coef.abs(), &t.vars));
        let konst = (p.konst.signum() == sign).then(|| p.konst.abs().to_string());
        terms.chain(konst).reduce(|acc, t| format!("__smp_wadd({}, {})", acc, t)).unwrap_or_else(|| "0".to_string())
    }

    /// Rust text of a value with a type, for the runtime functions that look at its type only.
    fn of_type(&self, ty: &OfType, loop_var: &str) -> String {
        match ty {
            OfType::Var(v) if v == loop_var => "__smp_end".to_string(),
            OfType::Var(v) => self.read_name(v),
            OfType::Named(n) => format!("(0 as {})", rust_type(&TypeExpr::Named(n.clone(), Vec::new()), ParamMode::Move)),
        }
    }

    /// Rust text that stops the program when a test of `HoistPlan::must` fails.
    fn hoist_must(&self, t: &LoopTest, loop_var: &str) -> String {
        let last = |p: &Poly| self.hoist_side(p, 1, loop_var, "__smp_last");
        match t {
            LoopTest::Below { index, ty, slice } => {
                let ty = ty.as_ref().filter(|_| !index.terms.is_empty()).map_or("0usize".to_string(), |t| self.of_type(t, loop_var));
                format!("__smp_must_index({}, {}, {}.len(), {:?});", last(index), ty, slice, slice)
            }
            LoopTest::Fits { value, ty } => format!("__smp_must_fit({}, {});", last(value), self.of_type(ty, loop_var)),
            LoopTest::NotNegative(_) | LoopTest::NameNotNegative(_) => unreachable!("see `Scanner::is_certain`"),
        }
    }

    /// Rust text of a test before a loop. `__smp_first` and `__smp_last` are the ends of the loop variable.
    fn hoist_test(&self, t: &LoopTest, loop_var: &str) -> String {
        let largest = |p: &Poly| (self.hoist_side(p, 1, loop_var, "__smp_last"), self.hoist_side(p, -1, loop_var, "__smp_first"));
        let of_type = |ty: &OfType| self.of_type(ty, loop_var);
        match t {
            LoopTest::Below { index, ty, slice } => {
                let Some(ty) = ty.as_ref().filter(|_| !index.terms.is_empty()) else {
                    // A constant index, which may not fit a 32-bit `usize`.
                    return format!("{}u64 < {}.len() as u64", index.konst, slice);
                };
                match (largest(index), of_type(ty)) {
                    ((plus, _), ty) if !index.subtracts() => format!("__smp_index_fits({}, {}, {}.len())", plus, ty, slice),
                    ((plus, minus), ty) => format!("__smp_index_within({}, {}, {}, {}.len())", plus, minus, ty, slice),
                }
            }
            LoopTest::Fits { value, ty } => {
                let (plus, minus) = largest(value);
                format!("__smp_value_fits({}, {}, {})", plus, minus, of_type(ty))
            }
            LoopTest::NotNegative(p) => {
                let (plus, minus) = (self.hoist_side(p, 1, loop_var, "__smp_first"), self.hoist_side(p, -1, loop_var, "__smp_last"));
                format!("__smp_not_below({}, {})", plus, minus)
            }
            LoopTest::NameNotNegative(v) => format!("__smp_nonneg({})", self.read_name(v)),
        }
    }

    fn ty(&self, e: &Expr) -> &Ty {
        self.facts.type_of(&self.current_fn_name, e.span)
    }

    /// Whether the type copies by itself in Rust.
    fn copies_in_rust(&self, ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Array(t, _) | TypeExpr::Option(t) => self.copies_in_rust(t),
            TypeExpr::Result(t, e) => self.copies_in_rust(t) && self.copies_in_rust(e),
            TypeExpr::Named(n, args) if self.copy_types.contains(n) => args.iter().all(|t| self.copies_in_rust(t)),
            TypeExpr::Named(n, args) if args.is_empty() && self.copy_type_params.contains(n) => true,
            _ => is_copy_value_type(ty),
        }
    }

    /// Whether `e` in Rust has `&str` leaves coming from a `const` string or string table.
    /// Returns the number of slice/array layers around `&str` (0 for `&str`, 1 for `&[&str]`/`&[&str; N]`, ...).
    fn const_str_depth(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            ExprKind::Ident(n) => {
                if self.names.str_refs.contains(n) {
                    Some(0)
                } else {
                    self.names.str_tables.get(n).copied()
                }
            }
            ExprKind::Index(base, _) => self.const_str_depth(base).and_then(|d| d.checked_sub(1)),
            ExprKind::SliceIndex { base, args } if plain_range(args).is_some() => {
                self.const_str_depth(base).filter(|&d| d >= 1)
            }
            _ => None,
        }
    }

    /// Raw indexing expression, using proved/hoisted unchecked access where verified.
    fn index_raw(&self, b: &str, base: &Expr, idx: &Expr, span: Span) -> String {
        if field_path(base).is_some() {
            let span_key = (span.start, span.end);
            let read = |tag: String, i: String| {
                if calls_nothing(idx) {
                    format!("(*{} unsafe {{ {}.__smp_get_unchecked(({}) as usize) }})", tag, b, i)
                } else {
                    format!("(*{{ let __i = ({}) as usize; {} unsafe {{ {}.__smp_get_unchecked(__i) }} }})", i, tag, b)
                }
            };
            if let Some((wid, vc_sha, req_g)) = self.proved_witnesses.get(&span_key) {
                let w = SiteWitness::mint_bounds(wid.clone(), false, self.current_fn_name.clone(), span_key, vc_sha.clone(), *req_g);
                return read(w.inline_tag(), self.proved_index_str(idx));
            } else if let Some(h) = self.hoisted.get(&span_key) {
                let w = SiteWitness::mint_hoisted(self.current_fn_name.clone(), h, span_key);
                return read(w.inline_tag(), self.expr_str(idx));
            }
        }
        format!("{}[{}]", b, self.usize_str(idx))
    }

    /// The expression in static `&str` / `&[&str]` space (no `.to_string()`).
    fn const_str_raw(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Ident(n) => n.clone(),
            ExprKind::Index(base, idx) => self.index_raw(&self.const_str_raw(base), base, idx, e.span),
            ExprKind::SliceIndex { base, args } => {
                if let Some((start, end, inclusive)) = plain_range(args) {
                    format!(
                        "{}.__smp_part({}, {}, {})",
                        self.const_str_raw(base),
                        self.slice_end(start),
                        self.slice_end(end),
                        inclusive
                    )
                } else {
                    self.plain_str(e)
                }
            }
            _ => self.plain_str(e),
        }
    }

    /// `e` as a `&str` without allocating when it comes from a `const` string or string table.
    fn const_str_ref(&self, e: &Expr) -> Option<String> {
        (self.const_str_depth(e) == Some(0)).then(|| self.const_str_raw(e))
    }

    /// Converts a depth >= 1 static-str table expression to a `String`-backed slice (`&[String]` / `&[&[String]]`).
    /// Uses a lazy `'static` `OnceLock` when rooted in a `const` so slice-returning calls compile cleanly.
    fn const_str_owned_slice(&self, e: &Expr) -> String {
        let Some(depth) = self.const_str_depth(e) else {
            return self.expr_str(e);
        };
        if depth == 1 {
            match &e.kind {
                ExprKind::Ident(n) if self.names.const_str_tables.contains(n) => {
                    return format!(
                        "{{ static __SMP_OWN: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new(); __SMP_OWN.get_or_init(|| {n}.iter().map(|__s| (*__s).to_string()).collect()).as_slice() }}"
                    );
                }
                ExprKind::SliceIndex { base, args } => {
                    if let Some((start, end, inclusive)) = plain_range(args) {
                        return format!(
                            "({}).__smp_part({}, {}, {})",
                            self.const_str_owned_slice(base),
                            self.slice_end(start),
                            self.slice_end(end),
                            inclusive
                        );
                    }
                }
                ExprKind::Index(base, idx) => {
                    if let ExprKind::Ident(n) = &base.kind && self.names.const_str_tables.contains(n) {
                        let i = self.usize_str(idx);
                        return format!(
                            "{{ static __SMP_OWN: std::sync::OnceLock<Vec<Vec<String>>> = std::sync::OnceLock::new(); __SMP_OWN.get_or_init(|| {n}.iter().map(|__r| __r.iter().map(|__s| (*__s).to_string()).collect()).collect())[{i}].as_slice() }}"
                        );
                    }
                }
                _ => {}
            }
            return format!("&({}).iter().map(|__s| (*__s).to_string()).collect::<Vec<String>>()[..]", self.const_str_raw(e));
        }
        let inner_elem = match self.ty(e) {
            Ty::Slice(t) | Ty::Array(t, _) => t.as_ref(),
            _ => &Ty::Unknown,
        };
        match inner_elem {
            Ty::Array(_, len) => {
                if let ExprKind::Ident(n) = &e.kind && self.names.const_str_tables.contains(n) {
                    format!(
                        "{{ static __SMP_OWN: std::sync::OnceLock<Vec<[String; {len}]>> = std::sync::OnceLock::new(); __SMP_OWN.get_or_init(|| {n}.iter().map(|__r| __r.map(str::to_string)).collect()).as_slice() }}"
                    )
                } else {
                    format!("&({}).iter().map(|__r| __r.map(str::to_string)).collect::<Vec<[String; {len}]>>()[..]", self.const_str_raw(e))
                }
            }
            _ => {
                if let ExprKind::Ident(n) = &e.kind && self.names.const_str_tables.contains(n) {
                    format!(
                        "&({{ static __SMP_OWN: std::sync::OnceLock<Vec<Vec<String>>> = std::sync::OnceLock::new(); __SMP_OWN.get_or_init(|| {n}.iter().map(|__r| __r.iter().map(|__s| (*__s).to_string()).collect()).collect()) }}).iter().map(|__r| __r.as_slice()).collect::<Vec<&[String]>>()[..]"
                    )
                } else {
                    format!(
                        "&({{ let __rows: Vec<Vec<String>> = ({}).iter().map(|__r| __r.iter().map(|__s| (*__s).to_string()).collect()).collect(); __rows }}).iter().map(|__r| __r.as_slice()).collect::<Vec<&[String]>>()[..]",
                        self.const_str_raw(e)
                    )
                }
            }
        }
    }

    /// Converts a depth >= 1 static-str table expression to its normal Schrimp value type in Rust.
    fn const_str_owned(&self, e: &Expr) -> String {
        match self.ty(e) {
            Ty::Array(inner, _) => match inner.as_ref() {
                Ty::Str => format!("({}).map(str::to_string)", self.const_str_raw(e)),
                Ty::Array(_, _) => format!("({}).map(|__r| __r.map(str::to_string))", self.const_str_raw(e)),
                _ => self.const_str_owned_slice(e),
            },
            _ => self.const_str_owned_slice(e),
        }
    }

    /// Text as a `&str`: `"x"`, or a borrow of a `str` value.
    fn text(&self, e: &Expr) -> String {
        if let Some((name, true)) = self.embed_const(e.span) {
            return name;
        }
        if let Some(raw) = self.const_str_ref(e) {
            return raw;
        }
        match &e.kind {
            ExprKind::Str(s) => format!("{:?}", s),
            ExprKind::Ident(n) => format!("&{}[..]", n),
            _ => self.part_of_text(e).unwrap_or_else(|| format!("&({})[..]", self.expr_str(e))),
        }
    }

    /// `s[a..b]` of a text as a `&str`.
    fn text_slice(&self, e: &Expr) -> Option<String> {
        let ExprKind::SliceIndex { base, args } = &e.kind else { return None };
        let (start, end, inclusive) = plain_range(args).filter(|_| *self.ty(base) == Ty::Str)?;
        let at = |e: Option<&Expr>| e.map_or("None".to_string(), |e| format!("Some(({}) as i128)", self.expr_str(e)));
        Some(format!("__smp_text({}, {}, {}, {})", self.text(base), at(start), at(end), inclusive))
    }

    /// `s[a..b]` and `s.trim()` as the `&str` that Rust makes, for where the text is only looked at.
    fn part_of_text(&self, e: &Expr) -> Option<String> {
        if let ExprKind::SliceIndex { .. } = e.kind {
            return self.text_slice(e);
        }
        let ExprKind::MethodCall { receiver, method, args } = &e.kind else { return None };
        if !matches!(method.as_str(), "trim" | "trim_start" | "trim_end" | "as_str") || !args.is_empty() || *self.ty(receiver) != Ty::Str {
            return None;
        }
        let inner = self.part_of_text(receiver).or_else(|| self.const_str_ref(receiver));
        if method == "as_str" {
            return Some(inner.unwrap_or_else(|| format!("(&{}[..])", self.receiver_str(receiver, false))));
        }
        Some(format!("{}.{}()", inner.unwrap_or_else(|| self.receiver_str(receiver, false)), method))
    }

    /// `&x`, or `x` where that is a reference already.
    fn borrowed(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Ident(n) if self.names.refs.contains(n) => n.clone(),
            _ => format!("&{}", self.expr_str(e)),
        }
    }

    /// `Vec::<u32>` where Rust needs to be told, and `Vec` elsewhere.
    fn vec_path(&self, e: &Expr) -> String {
        let of = match self.ty(e) {
            Ty::Vec(t) if self.full_types.get() => t.written(self.facts.is_complete(&self.current_fn_name)),
            _ => None,
        };
        of.map_or("Vec".to_string(), |t| format!("Vec::<{}>", rust_type_in_scope(&t, ParamMode::Move, &self.current_type_params)))
    }

    /// One side of a comparison, as a value of its own type.
    fn compared(&self, e: &Expr, equal: bool) -> String {
        // Rust compares lists of different types, so the other side does not tell the type of `vec_new()`.
        let before = self.full_types.replace(true);
        let s = self.compared_str(e, equal);
        self.full_types.set(before);
        s
    }

    fn compared_str(&self, e: &Expr, equal: bool) -> String {
        if equal {
            if let Some((name, true)) = self.embed_const(e.span) {
                return name;
            }
            if let Some(raw) = self.const_str_ref(e) {
                return raw;
            }
        }
        match &e.kind {
            ExprKind::Str(s) if equal => format!("{:?}", s),
            ExprKind::Ident(n) if self.names.refs.contains(n) => format!("(*{})", n),
            _ => self.text_slice(e).filter(|_| equal).unwrap_or_else(|| self.expr_str(e)),
        }
    }

    fn expr_str(&self, expr: &Expr) -> String {
        if !self.facts.is_lent_vec(&self.current_fn_name, expr.span) {
            return self.plain_str(expr);
        }
        if self.const_str_depth(expr).is_some_and(|d| d >= 1) {
            return self.const_str_owned_slice(expr);
        }
        match &expr.kind {
            // An array may be a reference already, and Rust does not make a slice of `&&[T; N]`.
            ExprKind::Ident(n) if matches!(self.ty(expr), Ty::Array(..)) => format!("&{}[..]", n),
            ExprKind::Ident(n) => format!("&{}", n),
            _ => format!("&{}", self.plain_str(expr)),
        }
    }

    /// A part of a list or struct. What `comptime` left behind has one span for the whole and for every part.
    fn part_str(&self, part: &Expr, whole: &Expr) -> String {
        let lent = match (&part.kind, self.ty(whole)) {
            (ExprKind::ArrayLit(_), Ty::Vec(t) | Ty::Array(t, _)) if part.span == whole.span => matches!(**t, Ty::Slice(_)),
            _ => part.span != whole.span && self.facts.is_lent_vec(&self.current_fn_name, part.span),
        };
        match (&whole.kind, &part.kind) {
            // The first element of a list gives it its type, and that is a slice.
            (ExprKind::ArrayLit(_), ExprKind::Ident(n)) if lent => format!("&{}[..]", n),
            (ExprKind::ArrayLit(_), _) if lent => format!("&{}[..]", self.plain_str(part)),
            _ if lent => self.expr_str(part),
            _ => self.plain_str(part),
        }
    }

    /// The value itself, also where a `Vec` is used as a slice.
    fn plain_str(&self, expr: &Expr) -> String {
        let s = self.unguarded_str(expr);
        // The type that `typed.rs` writes around a number has the same place.
        if self.facts.alone.contains(&(expr.span.start, expr.span.end)) && is_division(expr) { format!("__smp_alone({s})") } else { s }
    }

    fn unguarded_str(&self, expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Int(v) => v.to_string(),
            ExprKind::Float(v) => {
                let s = format!("{}", v);
                if !s.contains('.') && !s.contains('e') {
                    format!("{}.0", s)
                } else {
                    s
                }
            }
            ExprKind::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            ExprKind::Str(s) => format!("{:?}.to_string()", s),
            ExprKind::Ident(s) => {
                // Auto-dereference scalar `&mut T` params on expression read/write
                if self.names.copy_params.contains(s) || self.names.mut_params.contains(s) && !self.names.slice_params.contains(s) {
                    format!("(*{})", s)
                } else if self.names.mut_params.contains(s) {
                    // A `mut` slice as a value: it stays usable afterwards.
                    format!("(&*{})", s)
                } else if self.names.str_refs.contains(s) {
                    format!("{}.to_string()", s)
                } else if self.names.str_tables.contains_key(s) {
                    self.const_str_owned(expr)
                } else {
                    s.clone()
                }
            }
            ExprKind::Path(segs) => segs.join("::"),
            ExprKind::Unary(UnOp::Neg, inner) if self.neg_check(inner, expr.span).is_some() => {
                let x = self.expr_str(inner);
                match self.neg_check(inner, expr.span) {
                    Some(Checked::Same(f)) => format!("{}({})", f, x),
                    _ => format!("({{ let __o = {}; __smp_neg_ok(&__o); -__o }})", x),
                }
            }
            ExprKind::Unary(op, inner) => format!(
                "({}{})",
                match op {
                    UnOp::Neg => "-",
                    UnOp::Not => "!",
                },
                self.expr_str(inner)
            ),
            ExprKind::Binary(BinOp::Add, l, r) if *self.ty(l) == Ty::Str => format!("__smp_join({}, {})", self.text(l), self.text(r)),
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), l, r) => {
                let equal = matches!(op, BinOp::Eq | BinOp::Ne);
                if equal && (self.const_str_depth(l) == Some(1) || self.const_str_depth(r) == Some(1)) {
                    let side = |x: &Expr| {
                        if self.const_str_depth(x) == Some(1) {
                            format!("&({})[..]", self.const_str_raw(x))
                        } else {
                            format!("&({})[..]", self.compared(x, true))
                        }
                    };
                    return format!("({} {} {})", side(l), op.as_str(), side(r));
                }
                if !equal
                    && [l, r]
                        .into_iter()
                        .any(|x| (matches!(x.kind, ExprKind::SliceIndex { .. }) && *self.ty(x) == Ty::Str) || self.const_str_depth(x) == Some(0))
                {
                    return format!("({} {} {})", self.text(l), op.as_str(), self.text(r));
                }
                format!("({} {} {})", self.compared(l, equal), op.as_str(), self.compared(r, equal))
            }
            ExprKind::Binary(op, l, r) => {
                let (a, b) = (self.expr_str(l), self.expr_str(r));
                match self.check_of(*op, l, r, expr.span) {
                    Some(Checked::Same(f)) => format!("{}({}, {})", f, a, b),
                    Some(Checked::Any(ok)) => {
                        format!("({{ let __o = ({}, {}); {}(&__o.0, &__o.1); __o.0 {} __o.1 }})", a, b, ok, op.as_str())
                    }
                    None => format!("({} {} {})", a, op.as_str(), b),
                }
            }
            // Written by `typed.rs`.
            ExprKind::Cast(inner, TypeExpr::Array(t, n)) => match &inner.kind {
                ExprKind::ArrayLit(xs) => self.list(xs, inner),
                ExprKind::Repeat(x, _) if self.copies_in_rust(t) => format!("[{}; {}]", self.part_str(x, inner), n.format()),
                _ => self.plain_str(inner),
            },
            ExprKind::Cast(inner, ty) => {
                let (x, to) = (self.expr_str(inner), rust_type(ty, ParamMode::Move));
                if matches!(self.ty(inner), Ty::Float(_)) && matches!(to.as_str(), "u8" | "i8" | "u16" | "i16" | "i32") {
                    return format!("SmpTo::<{}>::__smp_to({})", to, x);
                }
                format!("(({}) as {})", x, to)
            }
            ExprKind::Call { callee, args } => {
                if let Some((name, is_text)) = self.embed_const(expr.span) {
                    return if is_text { format!("{}.to_string()", name) } else { name };
                }
                if let ExprKind::Ident(name) = &callee.kind {
                    // A function of the program goes before a built-in one with its name.
                    let built_in = if self.fn_params.contains_key(name) { "" } else { name.as_str() };
                    if built_in == "inspect" {
                        let val_str = args
                            .first()
                            .map(|a| {
                                if self.const_str_depth(&a.expr).is_some() {
                                    self.const_str_raw(&a.expr)
                                } else {
                                    self.expr_str(&a.expr)
                                }
                            })
                            .unwrap_or_else(|| "\"\"".to_string());
                        if let Some(a1) = args.get(1) {
                            let exp_str = match &a1.expr.kind {
                                ExprKind::Str(s) => format!("{:?}", s),
                                _ => self.expr_str(&a1.expr),
                            };
                            let (file, at) = self.files.local(a1.expr.span);
                            return format!("__smp_inspect_check({:?}, {}, {}, true, &({}), {})", file.path, at.start, at.end, val_str, exp_str);
                        } else {
                            let (file, at) = self.files.local(expr.span);
                            let ins = at.end.saturating_sub(1);
                            return format!("__smp_inspect_check({:?}, {}, {}, false, &({}), \"\")", file.path, ins, ins, val_str);
                        }
                    }
                    if (built_in == "buggify" || built_in == "dst_fault") && self.release && self.kind != EmitKind::TestRunner {
                        return "false".to_string();
                    }
                    if built_in == "buggify" || built_in == "dst_fault" {
                        let tag = args
                            .first()
                            .map(|a| match &a.expr.kind {
                                ExprKind::Str(s) => format!("{:?}", s),
                                _ => format!("&{}", self.expr_str(&a.expr)),
                            })
                            .unwrap_or_else(|| "\"\"".to_string());
                        return format!("{}({})", name, tag);
                    }
                    if built_in == "cpu_parallel_chunks_mut" && args.len() == 3 {
                        let c0 = self.expr_str(&args[0].expr);
                        let buf = self.expr_str_raw_ident(&args[1].expr);
                        let target = if self.names.mut_params.contains(&buf) { buf } else { format!("&mut {}", buf) };
                        let cl = self.chunk_closure(&args[2].expr);
                        return format!("cpu_parallel_chunks_mut({}, {}, {})", c0, target, cl);
                    }
                    if built_in == "view_mut" && args.len() == 1 {
                        let named = self.name_indexes(&args[0].expr, false);
                        let list = self.part_mut(&args[0].expr).unwrap_or_else(|| format!("&mut {}[..]", self.place_str(&args[0].expr)));
                        self.unname(&named);
                        return format!("view_mut({})", named.before(list));
                    }
                    if matches!(built_in, "tex_sample_2d" | "tex_sample_3d" | "tex_load_2d" | "tex_load_3d" | "tex_load_storage_2d" | "tex_dims_2d" | "tex_dims_3d") && !args.is_empty() {
                        let a0 = self.expr_str_raw_ident(&args[0].expr);
                        let rest: Vec<String> = args.iter().skip(1).map(|a| self.expr_str(&a.expr)).collect();
                        if rest.is_empty() {
                            return format!("{}(&{})", name, a0);
                        }
                        return format!("{}(&{}, {})", name, a0, rest.join(", "));
                    }
                    if built_in == "tex_store_2d" && args.len() == 3 {
                        let a0 = self.expr_str_raw_ident(&args[0].expr);
                        let target = if self.names.mut_params.contains(&a0) { a0 } else { format!("&mut {}", a0) };
                        return format!("tex_store_2d({}, {}, {})", target, self.expr_str(&args[1].expr), self.expr_str(&args[2].expr));
                    }
                    if built_in == "view_1d" || built_in == "view_2d" || built_in == "broadcast_2d" {
                        let a0 = args.first().map(|a| self.expr_str_raw_ident(&a.expr)).unwrap_or_default();
                        let rest_args: Vec<String> = args
                            .iter()
                            .skip(1)
                            .map(|a| format!("({}) as usize", self.expr_str(&a.expr)))
                            .collect();
                        if rest_args.is_empty() {
                            return format!("{}(&{})", name, a0);
                        }
                        return format!("{}(&{}, {})", name, a0, rest_args.join(", "));
                    }
                    if built_in == "assert" {
                        let a0 = args.first().map(|a| self.expr_str(&a.expr)).unwrap_or_else(|| "false".to_string());
                        let msg = args
                            .get(1)
                            .map(|a| self.expr_str(&a.expr))
                            .unwrap_or_else(|| "\"assert\"".to_string());
                        let loc = self.std_loc(expr.span);
                        if !loc.is_empty() {
                            return format!("schrimp_assert({}, &format!(\"{{}}{}\", {}))", a0, loc, msg);
                        }
                        return format!("schrimp_assert({}, &{})", a0, msg);
                    }
                    if built_in == "print" || built_in == "println" {
                        return match args.first().map(|a| &a.expr) {
                            None if built_in == "print" => "()".to_string(),
                            None => "println!()".to_string(),
                            Some(x) if *self.ty(x) == Ty::Str => format!("{}!(\"{{}}\", {})", built_in, self.text(x)),
                            Some(x) if self.const_str_depth(x).is_some() => format!("{}!(\"{{:?}}\", {})", built_in, self.const_str_raw(x)),
                            Some(x) => format!("{}!(\"{{:?}}\", {})", built_in, self.expr_str(x)),
                        };
                    }
                    if built_in == "copy" && args.len() == 1 {
                        if let Some(d) = self.const_str_depth(&args[0].expr) {
                            let raw = self.const_str_raw(&args[0].expr);
                            return match (d, self.ty(&args[0].expr)) {
                                (0, _) => format!("({}).to_string()", raw),
                                (1, Ty::Array(..)) => format!("({}).map(str::to_string)", raw),
                                (1, _) => format!("({}).iter().map(|__s| (*__s).to_string()).collect::<Vec<String>>()", raw),
                                _ => format!("({}).to_owned()", self.const_str_owned(&args[0].expr)),
                            };
                        }
                        // A slice gives an owned `Vec`; everything else gives its own type.
                        return format!("({}).to_owned()", self.expr_str_raw_ident(&args[0].expr));
                    }
                    if built_in == "vec_new" {
                        return format!("{}::new()", self.vec_path(expr));
                    }
                    if built_in == "vec_with_cap" {
                        let cap = args.first().map(|a| self.usize_str(&a.expr)).unwrap_or_else(|| "0".to_string());
                        return format!("{}::with_capacity({})", self.vec_path(expr), cap);
                    }
                    if built_in == "vec_filled" {
                        let val = args.first().map(|a| self.expr_str(&a.expr)).unwrap_or_else(|| "0".to_string());
                        let n = args.get(1).map(|a| self.usize_str(&a.expr)).unwrap_or_else(|| "0".to_string());
                        return format!("vec![{}; {}]", val, n);
                    }
                    if built_in == "some" {
                        let a0 = args.first().map(|a| self.expr_str(&a.expr)).unwrap_or_else(|| "()".to_string());
                        return format!("Some({})", a0);
                    }
                    if built_in == "ok" {
                        let a0 = args.first().map(|a| self.expr_str(&a.expr)).unwrap_or_else(|| "()".to_string());
                        return format!("Ok({})", a0);
                    }
                    if built_in == "err" {
                        let a0 = args.first().map(|a| self.expr_str(&a.expr)).unwrap_or_else(|| "()".to_string());
                        return format!("Err({})", a0);
                    }
                    if name == APART {
                        return format!("{}({})", APART, self.expr_str(&args[0].expr));
                    }
                    let call_span = (expr.span.start, expr.span.end);
                    let fast_witness = self
                        .proved_fast_calls
                        .get(&call_span)
                        .filter(|(cn, _)| cn == name && self.unchecked_entry_fns.contains(name))
                        .cloned();
                    let target_name = if fast_witness.is_some() {
                        format!("__smp_unchecked_{}", name)
                    } else {
                        name.clone()
                    };
                    let sig_params = self.fn_params.get(name);
                    let callee_tps = self.fn_type_params.get(name);
                    let mut rendered_args = Vec::new();
                    for (idx, arg) in args.iter().enumerate() {
                        let expected_param = sig_params.and_then(|ps| ps.get(idx));
                        if name == "tile_mma" && idx == 2 && sig_params.is_none() {
                            // The runtime writes the product there.
                            let out = CallArg { mode: ParamMode::Mut, ..arg.clone() };
                            rendered_args.push(self.emit_call_arg(&out, None, None));
                            continue;
                        }
                        let text = matches!(name.as_str(), "dst_input" | "dst_set_env" | "dst_no_reply" | "dst_key" | "dst_typed") || idx == 0 && matches!(name.as_str(), "dst_program" | "dst_reply");
                        if text && sig_params.is_none() {
                            rendered_args.push(self.text(&arg.expr));
                            continue;
                        }
                        rendered_args.push(self.emit_call_arg(arg, expected_param, callee_tps));
                    }
                    let closure = matches!(self.ty(callee), Ty::Fn(..)).then_some(name.as_str());
                    let first = self.values_before_borrows(closure, args, sig_params, &mut rendered_args);
                    let call = match fast_witness {
                        Some((cn, vc_sha)) => {
                            let w = SiteWitness::mint_fast_call(self.current_fn_name.clone(), cn, call_span, vc_sha);
                            format!("({} {}({}))", w.inline_tag(), target_name, rendered_args.join(", "))
                        }
                        None => format!("{}({})", target_name, rendered_args.join(", ")),
                    };
                    return if first.is_empty() { call } else { format!("({{ {}{} }})", first, call) };
                }
                let c = match (&callee.kind, self.ty(expr)) {
                    // The container of `@soa struct Rec` is a type of its own.
                    (ExprKind::Path(p), Ty::Named(n, of)) if n == "SoaVec" && p[0] == "SoaVec" => match of.first() {
                        Some(Ty::Named(rec, _)) => format!("Soa_{}::{}", rec, p[1..].join("::")),
                        _ => self.expr_str(callee),
                    },
                    _ => self.expr_str(callee),
                };
                // In a constant only `new` works.
                let vector = c.strip_suffix("::splat").and_then(|v| Some((v, builtins::VECTORS.iter().find(|t| v.ends_with(t.name))?)));
                if let (true, Some((v, of)), [x]) = (self.plain_arith, vector, &args[..]) {
                    let lanes = 16 / type_size_align_by_name(of.lane).0;
                    return format!("{}::new({})", v, vec![self.expr_str(&x.expr); lanes].join(", "));
                }
                // `F32x4::load(xs, i)` reads through a slice, so `xs` may be a `Vec` as well.
                if let Some((xs, at, _)) = vector_load(callee, args) {
                    let tag = self.hoisted_tag(expr.span).filter(|_| calls_nothing(xs) && calls_nothing(at));
                    let (xs, at) = (self.expr_str_raw_ident(xs), self.expr_str(at));
                    return match tag {
                        Some(tag) => format!("({} unsafe {{ {}_unchecked(&{}[..], {}) }})", tag, c, xs, at),
                        None => format!("{}(&{}[..], {})", c, xs, at),
                    };
                }
                if let Some((xs, at)) = vector_gather(callee, args) {
                    return format!("{}(&{}[..], {})", c, self.expr_str_raw_ident(xs), self.expr_str(at));
                }
                match (&callee.kind, args.first()) {
                    (ExprKind::Path(p), Some(b)) if matches!(p[p.len() - 1].as_str(), "from_le_bytes" | "from_be_bytes") => {
                        let b = if let ExprKind::Ident(n) = &b.expr.kind { n.clone() } else { self.plain_str(&b.expr) };
                        return format!("{}(__smp_bytes(&{}[..]))", c, b);
                    }
                    _ => {}
                }
                // `i64::from_str_radix("7f", 16)`
                let reads_text = matches!(&callee.kind, ExprKind::Path(p) if builtins::reads_text(p));
                let a: Vec<String> = args
                    .iter()
                    .map(|arg| if reads_text && *self.ty(&arg.expr) == Ty::Str { self.text(&arg.expr) } else { self.emit_call_arg(arg, None, None) })
                    .collect();
                // In Rust these say what is wrong with the text.
                let ok = if c.ends_with("::from_str_radix") || c == "String::from_utf8" { ".ok()" } else { "" };
                format!("{}({}){}", c, a.join(", "), ok)
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => {
                if let Some(part) = self.part_of_text(expr) {
                    return format!("{}.to_string()", part);
                }
                let class = self.ty(receiver).class();
                let self_use = builtins::self_use(class, method);
                if let Some(d) = self.const_str_depth(receiver) {
                    let raw = self.const_str_raw(receiver);
                    if d == 0 && method == "clone" {
                        return format!("({}).to_string()", raw);
                    }
                    if d == 1 {
                        match method.as_str() {
                            "len" | "is_empty" | "is_sorted" | "to_json" => return format!("{}.{}()", raw, method),
                            "iter" => return format!("{}.iter().copied()", raw),
                            "first" | "last" => return format!("{}.{}().map(|__s| (*__s).to_string())", raw, method),
                            "get" if args.len() == 1 => {
                                return format!("{}.get({}).map(|__s| (*__s).to_string())", raw, self.expr_str(&args[0].expr));
                            }
                            "to_vec" => return format!("{}.iter().map(|__s| (*__s).to_string()).collect::<Vec<String>>()", raw),
                            "clone" => {
                                return if matches!(self.ty(receiver), Ty::Array(..)) {
                                    format!("({}).map(str::to_string)", raw)
                                } else {
                                    format!("{}.iter().map(|__s| (*__s).to_string()).collect::<Vec<String>>()", raw)
                                };
                            }
                            "contains" | "binary_search" if args.len() == 1 => {
                                return format!("{}.{}(&{})", raw, method, self.text(&args[0].expr));
                            }
                            "join" if args.len() == 1 => {
                                return format!("{}.join({})", raw, self.text(&args[0].expr));
                            }
                            "starts_with" | "ends_with" if args.len() == 1 => {
                                let rhs = if self.const_str_depth(&args[0].expr) == Some(1) {
                                    self.const_str_raw(&args[0].expr)
                                } else {
                                    self.expr_str(&args[0].expr)
                                };
                                return format!("__smp_{}(&({})[..], &({})[..])", method, raw, rhs);
                            }
                            "partition_point" if args.len() == 1 => {
                                let pred = self.method_arg(class, method, 0, &args[0]);
                                return format!("{}.partition_point({})", raw, pred);
                            }
                            _ => {}
                        }
                    } else if d >= 2 && matches!(method.as_str(), "len" | "is_empty" | "to_json") {
                        return format!("{}.{}()", raw, method);
                    }
                }
                if matches!(class, "Vec" | "[]")
                    && matches!(method.as_str(), "starts_with" | "ends_with")
                    && args.len() == 1
                    && self.const_str_depth(&args[0].expr) == Some(1)
                {
                    let lhs = self.receiver_str(receiver, false);
                    let rhs = self.const_str_raw(&args[0].expr);
                    return format!("__smp_{}(&({})[..], &({})[..])", method, lhs, rhs);
                }
                let part = self
                    .part_of_text(receiver)
                    .or_else(|| self.const_str_ref(receiver))
                    .filter(|_| self_use == SelfUse::Read && method != "clone");
                let changes = self_use == SelfUse::Change;
                let named = if changes { self.name_indexes(receiver, false) } else { Named::default() };
                let r = part.unwrap_or_else(|| {
                    if self.const_str_depth(receiver).is_some_and(|d| d >= 1) {
                        self.const_str_owned_slice(receiver)
                    } else {
                        self.receiver_str(receiver, changes)
                    }
                });
                self.unname(&named);
                let mut a: Vec<String> = args.iter().enumerate().map(|(i, arg)| self.method_arg(class, method, i, arg)).collect();
                let special = simd_lanes(method, args).is_some() || vector_store(method, args).is_some();
                let lent_key = matches!(class, "DetMap" | "FastDetMap")
                    && builtins::borrows_arg(class, method, 0)
                    && a.first().is_some_and(|k| self.is_borrowed_key(&args[0], k));
                let mut first = String::new();
                if !special && self.args_before_receiver(receiver, class, method, args) {
                    for (i, x) in a.iter_mut().enumerate().filter(|(i, _)| !matches!(args[*i].expr.kind, ExprKind::Closure { .. })) {
                        // `t.push_str(t[1..3])` or `m[k].push_str(copy(m[other]))`: own the text before mutating.
                        let own_text = changes
                            && *self.ty(&args[i].expr) == Ty::Str
                            && (self.part_of_text(&args[i].expr).is_some_and(|part| part == *x)
                                || (x.starts_with('&') && !matches!(&args[i].expr.kind, ExprKind::Ident(_))));
                        if own_text {
                            first.push_str(&format!("let __a{} = ({}).to_string(); ", i, x));
                            *x = format!("&__a{}[..]", i);
                        } else {
                            first.push_str(&format!("let __a{} = {}; ", i, x));
                            *x = format!("__a{}", i);
                        }
                    }
                }
                first.push_str(&named.lets);
                let call = if let Some(call) = self.call_for_value(expr, receiver, method, args, &r, &a) {
                    call
                } else if lent_key {
                    format!("{}.__smp_{}({})", r, method, a.join(", "))
                } else if method == "len" && a.is_empty() {
                    format!("{}.len()", r)
                } else if method == "push" {
                    format!("{}.push({})", r, a.join(", "))
                } else if method == "pop" {
                    format!("{}.pop()", r)
                } else if method == "clear" {
                    format!("{}.clear()", r)
                } else if method == "is_empty" {
                    format!("{}.is_empty()", r)
                } else if method == "sort" {
                    format!("{}.sort()", r)
                } else if method == "as_slice" {
                    format!("{}.as_slice()", r)
                } else if method == "as_mut_slice" {
                    format!("{}.as_mut_slice()", r)
                } else if matches!(method.as_str(), "reduce_sum" | "prefix_sum" | "ballot") && a.len() == 1 {
                    format!("{}.{}(&{})", r, method, a[0])
                } else if let Some(lanes) = simd_lanes(method, args) {
                    let lanes: Vec<String> = lanes.iter().map(|l| self.expr_str(&l.expr)).collect();
                    let other = if method == "shuffle" { a[0].as_str() } else { "" };
                    format!("{}.{}::<{}>({})", r, method, lanes.join(", "), other)
                } else if let Some((xs, _)) = vector_store(method, args) {
                    // `v.store(mut xs, i)` writes through a slice, so `xs` may be a `Vec` as well. The vector and
                    // the index come first: both may read `xs`, as in `xs.len - 4`.
                    let tag = self.hoisted_tag(expr.span).filter(|_| calls_nothing(xs));
                    let named = self.name_indexes(xs, false);
                    let xs = self.place_str(xs);
                    self.unname(&named);
                    let store = match tag {
                        Some(tag) => format!("{} unsafe {{ __v.store_unchecked(&mut {}[..], __at) }}", tag, xs),
                        None => format!("__v.store(&mut {}[..], __at)", xs),
                    };
                    format!("{{ let __v = {}; let __at = {}; {}{} }}", r, a[1], named.lets, store)
                } else if method == "shuffle" && a.len() == 2 {
                    format!("{}.shuffle(&{}, {})", r, a[0], a[1])
                } else if let (Some(what), Num::Int { .. }, false) = (overflowing_method(method), self.num(receiver), self.plain_arith || self.fits_proved.contains(&(expr.span.start, expr.span.end))) {
                    // These wrap in Rust when the crate around them is built without overflow checks.
                    format!("{}.checked_{}({}).unwrap_or_else(|| __smp_overflow(\"{}\"))", r, method, a.join(", "), what)
                } else {
                    format!("{}.{}({})", r, method, a.join(", "))
                };
                if first.is_empty() { call } else { format!("{{ {}{} }}", first, call) }
            }
            ExprKind::Field(base, f) => {
                if f == "len" {
                    if let Some((name, _)) = self.embed_const(base.span) {
                        return format!("{}.len()", name);
                    }
                }
                let b = self.text_slice(base).unwrap_or_else(|| self.expr_str_raw_ident(base));
                let has_field = |n: &str| matches!(n, "StridedView1" | "DevBuf") || self.structs_with_len_field.contains(n);
                if f == "len" && matches!(self.ty(base), Ty::Named(n, _) if has_field(n)) {
                    format!("{}.len", b)
                } else if f == "len" && !self.is_struct_with_len_field(base) {
                    if self.const_str_depth(base).is_some() {
                        format!("{}.len()", self.const_str_raw(base))
                    } else {
                        format!("{}.len()", b)
                    }
                } else if self.infer_vec_rank(base).is_some() {
                    if let Some(lanes) = parse_swizzle_lanes(f) {
                        match lanes.len() {
                            1 => format!("{}.{}", b, lanes[0]),
                            2 => format!("{{ let __sw = &{}; Vec2 {{ x: __sw.{}, y: __sw.{} }} }}", b, lanes[0], lanes[1]),
                            3 => format!("{{ let __sw = &{}; Vec3 {{ x: __sw.{}, y: __sw.{}, z: __sw.{} }} }}", b, lanes[0], lanes[1], lanes[2]),
                            4 => format!("{{ let __sw = &{}; Vec4 {{ x: __sw.{}, y: __sw.{}, z: __sw.{}, w: __sw.{} }} }}", b, lanes[0], lanes[1], lanes[2], lanes[3]),
                            _ => format!("{}.{}", b, f),
                        }
                    } else {
                        format!("{}.{}", b, f)
                    }
                } else {
                    format!("{}.{}", b, f)
                }
            }
            ExprKind::Index(base, idx) => {
                if let Some(d) = self.const_str_depth(expr) {
                    return if d == 0 {
                        format!("({}).to_string()", self.const_str_raw(expr))
                    } else {
                        self.const_str_owned(expr)
                    };
                }
                if let Some((_, key_ty, _)) = self.map_parts(base) {
                    let (is_str, k) = self.map_key_arg(idx, key_ty);
                    let at = self.map_at_method(expr.span, false, is_str);
                    return format!("(*{}.{}({}))", self.expr_str_raw_ident(base), at, k);
                }
                let b = self.expr_str_raw_ident(base);
                self.index_raw(&b, base, idx, expr.span)
            }
            ExprKind::IndexOr { base, key, default } => {
                if let Some((_, key_ty, _)) = self.map_parts(base) {
                    let (is_str, k) = self.map_key_arg(key, key_ty);
                    let get = if is_str { "__smp_get_ref_str" } else { "__smp_get_ref" };
                    return format!(
                        "(*match {}.{}({}) {{ Some(__v) => __SmpRef::Borrowed(__v), None => __SmpRef::Owned({}) }})",
                        self.expr_str_raw_ident(base),
                        get,
                        k,
                        self.expr_str(default)
                    );
                }
                self.expr_str(default)
            }
            ExprKind::SliceIndex { base, args } => {
                if let Some(part) = self.text_slice(expr) {
                    return format!("{}.to_string()", part);
                }
                if self.const_str_depth(expr).is_some_and(|d| d >= 1) {
                    return self.const_str_owned(expr);
                }
                let b = self.expr_str_raw_ident(base);
                let opt_isize = |e: &Option<Box<Expr>>| self.slice_end(e.as_deref());
                if let Some((start, end, inclusive)) = plain_range(args) {
                    return format!("{}.__smp_part({}, {}, {})", b, self.slice_end(start), self.slice_end(end), inclusive);
                }
                if args.len() == 1 {
                    match &args[0] {
                        SliceArg::Range { start, end, step, inclusive, .. } => {
                            let st = step
                                .as_ref()
                                .map(|ex| format!("({}) as isize", self.expr_str(ex)))
                                .unwrap_or_else(|| "1isize".to_string());
                            format!(
                                "({}).__smp_as_v1().slice({}, {}, {}, {})",
                                b,
                                opt_isize(start),
                                opt_isize(end),
                                st,
                                inclusive
                            )
                        }
                        SliceArg::Index(e) => format!("{}[{}]", b, self.usize_str(e)),
                    }
                } else if args.len() == 2 {
                    match (&args[0], &args[1]) {
                        (
                            SliceArg::Range { start: rs, end: re, step: rst, inclusive: rinc, .. },
                            SliceArg::Range { start: cs, end: ce, step: cst, inclusive: cinc, .. },
                        ) => {
                            let rst_s = rst.as_ref().map(|ex| format!("({}) as isize", self.expr_str(ex))).unwrap_or_else(|| "1isize".to_string());
                            let cst_s = cst.as_ref().map(|ex| format!("({}) as isize", self.expr_str(ex))).unwrap_or_else(|| "1isize".to_string());
                            format!(
                                "({}).slice_2d({}, {}, {}, {}, {}, {}, {}, {})",
                                b, opt_isize(rs), opt_isize(re), rst_s, rinc, opt_isize(cs), opt_isize(ce), cst_s, cinc
                            )
                        }
                        (SliceArg::Index(r), SliceArg::Range { start: cs, end: ce, step: cst, inclusive: cinc, .. }) => {
                            let cst_s = cst.as_ref().map(|ex| format!("({}) as isize", self.expr_str(ex))).unwrap_or_else(|| "1isize".to_string());
                            format!(
                                "({}).row(({}) as usize).slice({}, {}, {}, {})",
                                b, self.expr_str(r), opt_isize(cs), opt_isize(ce), cst_s, cinc
                            )
                        }
                        (SliceArg::Index(r), SliceArg::Index(c)) => {
                            format!("({}).at(({}) as usize, ({}) as usize)", b, self.expr_str(r), self.expr_str(c))
                        }
                        _ => format!("({})", b),
                    }
                } else {
                    format!("({})", b)
                }
            }
            ExprKind::StructLit { name, fields, rest } => {
                let mut fs: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, self.part_str(v, expr)))
                    .collect();
                if let Some((rfield, _)) = self.open_rest_fields.get(name) {
                    if let Some(re) = rest {
                        fs.push(format!("{}: {}", rfield, self.expr_str(re)));
                    } else {
                        fs.push(format!("{}: DetMap::new()", rfield));
                    }
                }
                format!("{} {{ {} }}", name, fs.join(", "))
            }
            ExprKind::ArrayLit(elems) if elems.is_empty() && self.full_types.get() => format!("{}::new()", self.vec_path(expr)),
            ExprKind::ArrayLit(elems) => {
                format!("vec!{}", self.list(elems, expr))
            }
            ExprKind::Repeat(x, n) => {
                format!("{{ let __x = {}; std::array::from_fn::<_, {}, _>(|_| __x.clone()) }}", self.part_str(x, expr), n.format())
            }
            ExprKind::IfExpr {
                cond,
                then_blk,
                else_blk,
            } => {
                let mut g1 = self.sub_gen();
                g1.nums.assume(cond, true, then_blk);
                g1.emit_block_body(then_blk);
                let mut g2 = self.sub_gen();
                g2.nums.assume(cond, false, else_blk);
                g2.emit_block_body(else_blk);
                format!("(if {} {{ {} }} else {{ {} }})", self.expr_str(cond), g1.out.trim(), g2.out.trim())
            }
            ExprKind::Match { scrutinee, arms } => self.match_str(scrutinee, arms),
            ExprKind::Supervise { body, on_err } => {
                let mut g_body = self.sub_gen();
                g_body.seen_after_trap = true;
                g_body.emit_block_body(body);
                if let Some(fb) = on_err {
                    let mut g_err = self.sub_gen();
                    g_err.emit_block_body(fb);
                    format!(
                        "__smp_supervise(|| {{ {} }}).unwrap_or_else(|_| {{ {} }})",
                        g_body.out.trim(),
                        g_err.out.trim()
                    )
                } else {
                    format!(
                        "__smp_supervise(|| {{ {} }}).ok()",
                        g_body.out.trim()
                    )
                }
            }
            ExprKind::Comptime(blk) | ExprKind::Block(blk) => {
                let mut g1 = self.sub_gen();
                g1.emit_block_body(blk);
                format!("{{ {} }}", g1.out.trim())
            }
            ExprKind::Closure { params, body } => self.closure_str(expr, params, body, Given::default()),
            ExprKind::Try(inner) => {
                let x = self.expr_str(inner);
                let is_told = match &inner.kind {
                    ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. } => true,
                    ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Ident(f) if self.fn_type_params.get(f).is_some_and(|tps| tps.is_empty())),
                    _ => false,
                };
                match self.ty(inner) {
                    // `?` can change the type of an error, so Rust does not learn from it that `x.ok_or(1)` is about a `u8`.
                    Ty::Result(_, e) if !is_told && !matches!(**e, Ty::Str) => match e.written(self.facts.is_complete(&self.current_fn_name)) {
                        Some(e) => format!("({{ let __r: Result<_, {}> = {}; __r }})?", rust_type(&e, ParamMode::Move), x),
                        None => format!("({})?", x),
                    },
                    _ => format!("({})?", x),
                }
            }
        }
    }

    fn map_parts(&self, base: &Expr) -> Option<(&str, &Ty, &Ty)> {
        match self.ty(base) {
            Ty::Named(n, args) if (n == "DetMap" || n == "FastDetMap") && args.len() == 2 => Some((n.as_str(), &args[0], &args[1])),
            _ => None,
        }
    }

    fn target_has_map(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Index(b, _) => self.map_parts(b).is_some() || self.target_has_map(b),
            ExprKind::IndexOr { .. } => true,
            ExprKind::Field(b, _) => self.target_has_map(b),
            _ => false,
        }
    }

    fn map_key_arg(&self, key: &Expr, key_ty: &Ty) -> (bool, String) {
        if let Some(tmp) = self.named.borrow().get(&(key.span.start, key.span.end)).cloned() {
            return if *key_ty == Ty::Str { (true, format!("&{}[..]", tmp)) } else { (false, format!("&{}", tmp)) };
        }
        if *key_ty == Ty::Str {
            (true, self.text(key))
        } else {
            (false, self.borrowed(key))
        }
    }

    fn map_at_method(&self, span: Span, is_mut: bool, is_str: bool) -> &'static str {
        if is_str {
            if is_mut { "__smp_at_mut_str" } else { "__smp_at_str" }
        } else if self.facts.is_showable_key(&self.current_fn_name, span) {
            if is_mut { "__smp_at_mut_show" } else { "__smp_at_show" }
        } else if is_mut {
            "__smp_at_mut"
        } else {
            "__smp_at"
        }
    }

    /// A place that is changed. An element is not read with `__smp_get_unchecked` there, which gives a `&`.
    fn place_str(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Ident(_) => self.expr_str_raw_ident(e),
            ExprKind::Field(b, f) => match parse_swizzle_lanes(f).as_deref() {
                // `v.r` is `v.x`.
                Some([lane]) if self.infer_vec_rank(b).is_some() => format!("{}.{}", self.place_str(b), lane),
                _ => format!("{}.{}", self.place_str(b), f),
            },
            ExprKind::Index(b, i) => {
                if let Some((_, key_ty, _)) = self.map_parts(b) {
                    let (is_str, k) = self.map_key_arg(i, key_ty);
                    let at = self.map_at_method(e.span, true, is_str);
                    return format!("(*{}.{}({}))", self.place_str(b), at, k);
                }
                format!("{}[{}]", self.place_str(b), self.usize_str(i))
            }
            ExprKind::IndexOr { base, key, default } => {
                if let Some((map_name, key_ty, _)) = self.map_parts(base) {
                    let (is_str, k_bind, k_ref, k_own) = if let Some(tmp) = self.named.borrow().get(&(key.span.start, key.span.end)).cloned() {
                        if *key_ty == Ty::Str {
                            (true, format!("&{}[..]", tmp), "__k".to_string(), "__k.to_string()".to_string())
                        } else if self.copies_here(key_ty) {
                            (false, tmp, "&__k".to_string(), "__k".to_string())
                        } else {
                            (false, format!("&{}", tmp), "__k".to_string(), "__k.clone()".to_string())
                        }
                    } else if *key_ty == Ty::Str {
                        if matches!(key.kind, ExprKind::Str(_) | ExprKind::Ident(_)) || self.part_of_text(key).is_some() {
                            (true, self.text(key), "__k".to_string(), "__k.to_string()".to_string())
                        } else {
                            (true, self.expr_str(key), "&__k[..]".to_string(), "__k".to_string())
                        }
                    } else if self.copies_here(key_ty) {
                        (false, self.expr_str(key), "&__k".to_string(), "__k".to_string())
                    } else if matches!(key.kind, ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. }) {
                        (false, self.borrowed(key), "__k".to_string(), "__k.clone()".to_string())
                    } else {
                        (false, self.expr_str(key), "&__k".to_string(), "__k".to_string())
                    };
                    let (contains, at_mut) = if is_str { ("__smp_contains_str", "__smp_at_mut_str") } else { ("__smp_contains_key", "__smp_at_mut") };
                    let d = self.expr_str(default);
                    if field_path(base).is_some() {
                        let b = self.place_str(base);
                        return format!(
                            "(*{{ let __k = {k_bind}; if !{b}.{contains}({k_ref}) {{ let __d = {d}; {b}.__smp_insert_mut({k_own}, __d) }} else {{ {b}.{at_mut}({k_ref}) }} }})"
                        );
                    }
                    let b = self.place_str(base);
                    return format!(
                        "(*{{ let __m = &mut ({b}); let __k = {k_bind}; if !__m.{contains}({k_ref}) {{ let __d = {d}; {map_name}::__smp_insert_mut(__m, {k_own}, __d) }} else {{ {map_name}::{at_mut}(__m, {k_ref}) }} }})"
                    );
                }
                self.plain_str(e)
            }
            _ => self.plain_str(e),
        }
    }

    /// For a place that is going to change. Rust borrows `r` before it looks at the indexes in `r[r.len - 1].xs`, so
    /// those that read `r` (`all`: every index) get a name first, which `place_str` uses until `unname`.
    fn name_indexes(&self, place: &Expr, all: bool) -> Named {
        let Some(root) = place_root(place) else { return Named::default() };
        let mut found: Vec<(&Expr, bool)> = Vec::new();
        let mut at = place;
        loop {
            at = match &at.kind {
                ExprKind::Index(list, i) => {
                    if all || mentions(i, root) {
                        found.push((&**i, self.map_parts(list).is_some()));
                    }
                    list
                }
                ExprKind::IndexOr { base, key, .. } => {
                    if (all || mentions(key, root)) && field_path(base).is_none() {
                        found.push((&**key, true));
                    }
                    base
                }
                ExprKind::Field(whole, _) | ExprKind::SliceIndex { base: whole, .. } => whole,
                _ => break,
            };
        }
        let mut named = Named::default();
        for (n, (i, is_map_key)) in found.into_iter().rev().enumerate() {
            let val = if is_map_key { self.expr_str(i) } else { self.usize_str(i) };
            named.lets.push_str(&format!("let __k{} = {}; ", n, val));
            named.spans.push((i.span.start, i.span.end));
        }
        let names = named.spans.iter().enumerate().map(|(n, span)| (*span, format!("__k{}", n)));
        self.named.borrow_mut().extend(names);
        named
    }

    fn unname(&self, named: &Named) {
        self.named.borrow_mut().retain(|span, _| !named.spans.contains(span));
    }

    /// The left side of an assignment.
    fn target_str(&self, e: &Expr) -> String {
        if let ExprKind::Ident(_) = e.kind { self.expr_str(e) } else { self.place_str(e) }
    }

    /// `x` in `x.f()`. A `&mut u64` has a `min` of its own, so the value itself is named where Rust has a
    /// method for both.
    fn receiver_str(&self, e: &Expr, changes: bool) -> String {
        match &e.kind {
            ExprKind::Ident(n) if !matches!(self.ty(e), Ty::Vec(_) | Ty::Slice(_)) => {
                let is_ref = self.names.refs.contains(n) || self.names.copy_params.contains(n) || self.names.mut_params.contains(n);
                if is_ref && !self.names.slice_params.contains(n) { format!("(*{})", n) } else { n.clone() }
            }
            ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. } if changes => self.place_str(e),
            _ => match self.part_mut(e).filter(|_| changes) {
                Some(part) => format!("({})", part),
                None => self.expr_str_raw_ident(e),
            },
        }
    }

    /// Calls that Rust writes in another way, because it borrows where Schrimp gives a value, or because its own
    /// form does something else: `sum()` wraps where the overflow checks of Rust are off.
    fn call_for_value(&self, call: &Expr, receiver: &Expr, method: &str, args: &[CallArg], r: &str, a: &[String]) -> Option<String> {
        let on = self.ty(receiver);
        let list = a.join(", ");
        let element = match on {
            Ty::Vec(t) | Ty::Slice(t) | Ty::Array(t, _) => &**t,
            Ty::Iter(items) if items.len() == 1 => &items[0],
            _ => &Ty::Unknown,
        };
        let is_float = |t: &Ty| matches!(t, Ty::Float(_) | Ty::AnyFloat);
        // A text in a chain may still be a `&str`.
        let owned = if *element == Ty::Str { ".map(String::from)" } else { "" };
        Some(match (on.class(), method) {
            ("Vec" | "[]", "get" | "first" | "last") => format!("{}.{}({}).cloned()", r, method, list),
            ("Vec" | "[]", "iter") if *element == Ty::Str => format!("{}.iter().map(|s| &s[..])", r),
            ("Vec" | "[]", "iter") => format!("{}.iter().copied()", r),
            ("Vec" | "[]", "sort_f32" | "sort_f64") => format!("{}.sort_by(|a, b| a.total_cmp(b))", r),
            ("Vec" | "[]", "sort_by_key") if matches!(args.first().map(|k| self.ty(&k.expr)), Some(Ty::Fn(_, key)) if is_float(key)) => {
                format!("__smp_sort_by_float(&mut {}[..], {})", r, list)
            }
            ("Vec" | "[]", "copy_within") if a.len() == 3 => format!("{}.copy_within({}..{}, {})", r, a[0], a[1], a[2]),
            (_, "floor" | "ceil" | "round" | "trunc" | "round_ties_even") if matches!(on, Ty::Float(_)) => format!("{}.__smp_{}()", r, method),
            (_, "fract") if matches!(on, Ty::Float(_)) => format!("({{ let __x = {}; __x - __x.__smp_trunc() }})", r),
            (_, "to_fixed") if is_float(on) => format!("__smp_to_fixed(({}) as f64, {})", r, list),
            // The parts of what `__smp_each` gives.
            (_, "__smp_key") => format!("*{}.0", r),
            (_, "__smp_value") => format!("*{}.1", r),
            ("DetMap", "iter") => format!("{}.iter().map(|(k, v)| (k.clone(), v.clone()))", r),
            ("Iter", "sum" | "product") => format!("__smp_{}({})", method, r),
            ("Iter", "min") if is_float(element) => format!("__smp_least({})", r),
            ("Iter", "max") if is_float(element) => format!("__smp_most({})", r),
            ("Iter", "min" | "max" | "find" | "nth") => format!("{}.{}({}){}", r, method, list, owned),
            ("Iter", "collect") => format!("{}{}.collect::<Vec<_>>()", r, owned),
            ("str", "chars") => format!("{}.chars().map(u32::from)", r),
            ("str", "pad_left" | "pad_right") => format!("__smp_{}(&{}, {})", method, r, list),
            ("str", "url_encode") => format!("__smp_url_encode(&{})", r),
            ("str", "strip_prefix" | "strip_suffix") => format!("{}.{}({}).map(str::to_string)", r, method, list),
            ("str", "parse") => {
                let number = match self.ty(call) {
                    Ty::Option(t) => t.written(self.facts.is_complete(&self.current_fn_name)),
                    _ => None,
                };
                let number = number.map_or("_".to_string(), |t| rust_type_in_scope(&t, ParamMode::Move, &self.current_type_params));
                format!("{}.parse::<{}>().ok()", r, number)
            }
            _ => return None,
        })
    }

    fn method_arg(&self, class: &str, method: &str, i: usize, arg: &CallArg) -> String {
        let ty = self.ty(&arg.expr);
        if let (ExprKind::Closure { params, body }, "Vec" | "[]" | "Iter" | "Pairs") = (&arg.expr.kind, class) {
            let element = Some(usize::from(method == "fold"));
            let given = Given { writes: None, element, pairs: class == "Pairs", lent: builtins::lends_to_closure(class, method) };
            self.closure_str(&arg.expr, params, body, given)
        } else if let (ExprKind::Closure { params, body }, true) = (&arg.expr.kind, builtins::lends_to_closure(class, method)) {
            self.closure_str(&arg.expr, params, body, Given { element: Some(0), lent: true, ..Given::default() })
        } else if method == "dispatch_1d" && i == 3 {
            self.chunk_closure(&arg.expr)
        } else if arg.mode == ParamMode::Mut {
            self.emit_call_arg(arg, None, None)
        } else if !builtins::borrows_arg(class, method, i) {
            self.expr_str(&arg.expr)
        } else if *ty == Ty::Str && matches!(class, "str" | "Option" | "Result") {
            self.text(&arg.expr)
        } else if matches!(class, "Vec" | "[]") || !self.copies_here(ty) {
            self.borrowed(&arg.expr)
        } else {
            self.expr_str(&arg.expr)
        }
    }

    /// The key of a map lookup went in as `&k`.
    fn is_borrowed_key(&self, key: &CallArg, rendered: &str) -> bool {
        !self.copies_here(self.ty(&key.expr)) && (rendered.starts_with('&') || matches!(&key.expr.kind, ExprKind::Ident(_)))
    }

    /// `v.push(v.pop().unwrap())` and `v.swap(0, v.len - 1)`: Rust may borrow `v` for the outer call before
    /// it looks at the arguments.
    fn args_before_receiver(&self, receiver: &Expr, class: &str, method: &str, args: &[CallArg]) -> bool {
        let Some(root) = place_root(receiver) else { return false };
        let changes = builtins::self_use(class, method) == SelfUse::Change;
        args.iter().any(|x| (changes || may_have_effects(&x.expr)) && mentions(&x.expr, root))
    }

    fn match_str(&self, scrutinee: &Expr, arms: &[MatchArm]) -> String {
        let is_text = *self.ty(scrutinee) == Ty::Str;
        let is_place = matches!(scrutinee.kind, ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::IndexOr { .. });
        // A borrowed value is matched itself, so that a number in it is a number and not a `&`.
        let value = self.compared(scrutinee, false);
        let (before, on) = if is_text && !is_place { (format!("let __on = {}; ", value), "__on".to_string()) } else { (String::new(), value) };
        let mut s = if is_text { format!("{}match &{}[..] {{ ", before, on) } else { format!("match {} {{ ", on) };
        let mut all_seen = true;
        for a in arms {
            let borrows = self.facts.is_ref_arm(&self.current_fn_name, a.span);
            let named = a.pattern.names().into_iter().find(|n| !self.facts.is_const(n) && !self.names.local_consts.contains(n.as_str()));
            let with_name = |n: &String, borrows: bool| {
                let mut g = self.sub_gen();
                g.nums.bind_unknown(n);
                g.names.hide(n);
                if borrows {
                    g.names.refs.insert(n.clone());
                }
                if matches!(self.facts.binding(&self.current_fn_name, a.span), Ty::Slice(_)) {
                    g.names.slice_params.insert(n.clone());
                }
                g
            };
            let inner = named.map(|n| with_name(n, borrows));
            let g = inner.as_ref().unwrap_or(self);
            let mut body = g.expr_str(&a.body);
            let mut cond = a.cond.as_ref().map(|c| g.expr_str(c));
            let mut pat = self.pattern_str(&a.pattern, borrows);
            if let (true, Some(n)) = (is_text, named) {
                body = format!("{{ let {} = {}{}; {} }}", n, if borrows { "&" } else { "" }, on, body);
                cond = a.cond.as_ref().map(|c| format!("{{ let {} = &{}; {} }}", n, on, with_name(n, true).expr_str(c)));
                pat = "_".to_string();
            }
            if let Some((test, only_texts)) = self.text_inside(&a.pattern).filter(|_| !is_text) {
                all_seen &= only_texts || cond.is_some();
                pat = "ref __on".to_string();
                cond = Some(cond.map_or(test.clone(), |c| format!("({}) && {}", test, c)));
            }
            let cond = cond.map(|c| format!(" if {}", c)).unwrap_or_default();
            s.push_str(&format!("{}{} => {}, ", pat, cond, body));
        }
        if !all_seen {
            s.push_str("_ => unreachable!(), ");
        }
        s.push('}');
        if before.is_empty() { s } else { format!("{{ {} }}", s) }
    }

    /// `borrows`: the new name in it is a reference.
    fn pattern_str(&self, p: &Pattern, borrows: bool) -> String {
        match &p.kind {
            PatternKind::Wildcard => "_".to_string(),
            PatternKind::Int(n) => n.to_string(),
            PatternKind::Byte(b) => b.to_string(),
            PatternKind::Bool(b) => b.to_string(),
            PatternKind::Str(st) => format!("{:?}", st),
            PatternKind::Range { .. } => {
                let (from, to) = p.numbers().unwrap_or_default();
                format!("{}..{}", from.map(|n| n.to_string()).unwrap_or_default(), to.map(|n| format!("={}", n)).unwrap_or_default())
            }
            PatternKind::Name(n) if borrows && n != "None" && !self.facts.is_const(n) && !self.names.local_consts.contains(n) => format!("ref {}", n),
            PatternKind::Name(n) => n.clone(),
            PatternKind::Variant { enum_name, variant, of } => {
                let of = of.as_ref().map(|p| format!("({})", self.pattern_str(p, borrows))).unwrap_or_default();
                variant_path(enum_name, variant) + &of
            }
            PatternKind::Any(all) => all.iter().map(|p| self.pattern_str(p, borrows)).collect::<Vec<_>>().join(" | "),
        }
    }

    /// Rust has no pattern for the text in a `String`. So `Some("a") | None` becomes a test of `*__on`, and rustc does
    /// not see what it covers. Such a pattern has no name in it. The second value: all its alternatives have a text.
    fn text_inside(&self, p: &Pattern) -> Option<(String, bool)> {
        let ways = p.alternatives();
        let is_text = |p: &Pattern| match &p.kind {
            PatternKind::Str(_) => true,
            PatternKind::Name(n) => self.names.str_refs.contains(n),
            _ => false,
        };
        let test = |way: &Pattern| {
            let (mut end, mut open, mut close) = (way, String::new(), String::new());
            while let PatternKind::Variant { enum_name, variant, of: Some(p) } = &end.kind {
                open += &format!("{}(", variant_path(enum_name, variant));
                close += ")";
                end = p;
            }
            if is_text(end) {
                (format!("matches!(*__on, {}ref __text{} if &__text[..] == {})", open, close, self.pattern_str(end, false)), true)
            } else {
                (format!("matches!(*__on, {})", self.pattern_str(way, false)), false)
            }
        };
        let tests: Vec<(String, bool)> = ways.iter().map(test).collect();
        let texts = tests.iter().filter(|(_, is_text)| *is_text).count();
        (texts > 0).then(|| (tests.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" || "), texts == tests.len()))
    }

    /// Whether a value of this type copies by itself in the function at hand.
    fn copies_here(&self, t: &Ty) -> bool {
        match t {
            Ty::Param(n) => self.copy_type_params.contains(n),
            Ty::Array(t, _) | Ty::Option(t) => self.copies_here(t),
            Ty::Result(t, e) => self.copies_here(t) && self.copies_here(e),
            Ty::Named(_, args) => self.facts.copies(t) && args.iter().all(|a| self.copies_here(a)),
            t => self.facts.copies(t),
        }
    }

    /// The text `name` is only looked at in `body`, so it can stay a `&str`.
    fn only_looks_at(&self, name: &str, body: &Expr) -> bool {
        struct V<'a> {
            g: &'a RustGen,
            name: &'a str,
            uses: usize,
            looks: usize,
        }
        impl Visit for V<'_> {
            fn expr(&mut self, e: &Expr) -> bool {
                let is = |e: &Expr| matches!(&e.kind, ExprKind::Ident(n) if n == self.name);
                let looks = match &e.kind {
                    ExprKind::Ident(_) if is(e) => {
                        self.uses += 1;
                        0
                    }
                    ExprKind::MethodCall { receiver, method, args } if *self.g.ty(receiver) == Ty::Str => {
                        let reads = builtins::self_use("str", method) == SelfUse::Read && method != "clone";
                        let texts = args.iter().enumerate().filter(|(i, a)| is(&a.expr) && builtins::borrows_arg("str", method, *i));
                        usize::from(reads && is(receiver)) + texts.count()
                    }
                    ExprKind::Field(x, f) => usize::from(f == "len" && is(x)),
                    ExprKind::SliceIndex { base, .. } => usize::from(is(base)),
                    ExprKind::Binary(BinOp::Add | BinOp::Eq | BinOp::Ne, l, r) => usize::from(is(l)) + usize::from(is(r)),
                    _ => 0,
                };
                self.looks += looks;
                true
            }
        }
        let mut v = V { g: self, name, uses: 0, looks: 0 };
        walk_expr(&mut v, body);
        v.uses == v.looks
    }

    fn closure_str(&self, closure: &Expr, params: &[String], body: &Expr, given: Given) -> String {
        let mv = if self.facts.closure_takes(&self.current_fn_name, closure.span) { "move " } else { "" };
        let mut inner = self.sub_gen();
        inner.seen_after_trap = true;
        let complete = self.facts.is_complete(&self.current_fn_name);
        let (types, gives_slice) = match self.ty(closure) {
            Ty::Fn(types, ret) if types.len() == params.len() => (types.clone(), matches!(**ret, Ty::Slice(_))),
            _ => (vec![Ty::Unknown; params.len()], false),
        };
        let mut before = String::new();
        let mut list: Vec<(String, String)> = Vec::new();
        for (i, (p, ty)) in params.iter().zip(&types).enumerate() {
            inner.names.hide(p);
            if given.writes == Some(i) {
                inner.nums.bind_unknown(p);
                inner.names.mut_params.insert(p.clone());
                inner.names.slice_params.insert(p.clone());
                list.push((p.clone(), String::new()));
                continue;
            }
            // What `cpu_scope` and `gpu_graph` give is only lent.
            let written = ty.written(complete).filter(|_| !matches!(ty, Ty::Named(n, _) if n == "SmpCpuScope" || n == "GpuGraphBuilder"));
            match &written {
                None => inner.nums.bind_unknown(p),
                Some(ty) => {
                    inner.nums.bind_param(&Param { name: p.clone(), mode: ParamMode::Move, ty: ty.clone(), span: closure.span }, &[]);
                    if is_array_type(ty) {
                        inner.names.arrays.insert(p.clone());
                    }
                    if matches!(ty, TypeExpr::Slice(_)) {
                        inner.names.slice_params.insert(p.clone());
                    }
                }
            }
            let rust = |t: &TypeExpr| rust_type_in_scope(t, ParamMode::Move, &self.current_type_params);
            if given.element.is_none_or(|first| i < first) {
                // Rust cannot tell which argument a returned slice comes from.
                let ty = written.filter(|_| !gives_slice).map_or(String::new(), |t| rust(&t));
                list.push((p.clone(), ty));
                continue;
            }
            if p != "_" {
                match ty {
                    Ty::Str if self.only_looks_at(p, body) => before.push_str(&format!("let {} = &{}[..]; ", p, p)),
                    Ty::Str => before.push_str(&format!("let {} = {}.to_string(); ", p, p)),
                    _ if !given.lent => {}
                    ty if self.copies_here(ty) => before.push_str(&format!("let {} = *{}; ", p, p)),
                    _ => drop(inner.names.refs.insert(p.clone())),
                }
            }
            // Rust knows what the chain gives, but not always the type of a number in it.
            list.push((p.clone(), written.filter(|_| of_numbers(ty)).map_or("_".to_string(), |t| rust(&t))));
        }
        let elements = list.split_off(given.element.unwrap_or(list.len()).min(list.len()));
        let mut shown: Vec<String> = list.into_iter().map(|(p, t)| if t.is_empty() { p } else { format!("{}: {}", p, t) }).collect();
        if !elements.is_empty() {
            let (mut names, mut types): (Vec<String>, Vec<String>) = elements.into_iter().unzip();
            if given.pairs {
                names = vec![format!("({})", names.join(", "))];
                types = vec![format!("({})", types.join(", "))];
            }
            let lent = if given.lent { "&" } else { "" };
            shown.extend(names.iter().zip(&types).map(|(p, t)| if t == "_" { p.clone() } else { format!("{}: {}{}", p, lent, t) }));
        }
        let shown = shown.join(", ");
        match closure_block(body) {
            Some(b) => {
                inner.emit_block_body(b);
                format!("{}|{}| {{ {}{} }}", mv, shown, before, inner.out.trim())
            }
            None if before.is_empty() => format!("{}|{}| ({})", mv, shown, inner.expr_str(body)),
            None => format!("{}|{}| {{ {}{} }}", mv, shown, before, inner.expr_str(body)),
        }
    }

    /// A closure that gets a `mut` slice from the runtime as its second argument.
    fn chunk_closure(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Closure { params, body } => self.closure_str(e, params, body, Given { writes: Some(1), ..Given::default() }),
            _ => self.expr_str(e),
        }
    }

    /// `f(mut x, x + 1)` reads `x` before `f` may write it. Rust rejects that read once `&mut x` is
    /// taken, so the plain values are put in names first. The same goes for a closure in its own call:
    /// `f(f(1))`. Returns the `let`s.
    fn values_before_borrows(&self, closure: Option<&str>, args: &[CallArg], params: Option<&Vec<Param>>, rendered: &mut [String]) -> String {
        let mode = |i: usize| params.and_then(|ps| ps.get(i)).map_or(args[i].mode, |p| p.mode);
        let is_mut = |i: usize| matches!(mode(i), ParamMode::Mut | ParamMode::Out);
        let borrowed: Vec<&str> = (0..args.len()).filter(|&i| is_mut(i)).filter_map(|i| place_root(&args[i].expr)).collect();
        // A `mut` parameter that is read here is a borrow already. A `let` would take it away.
        let is_lent = |i: usize| matches!(&args[i].expr.kind, ExprKind::Ident(n) if self.names.mut_params.contains(n) && rendered[i] == *n);
        let is_value = |i: usize| !is_mut(i) && !rendered[i].starts_with('&') && !is_lent(i);
        let clash = (0..args.len()).any(|i| is_value(i) && borrowed.iter().copied().chain(closure).any(|b| mentions(&args[i].expr, b)));
        if !clash {
            return String::new();
        }
        let values: Vec<usize> = (0..args.len()).filter(|&i| is_value(i)).collect();
        let mut lets = String::new();
        for i in values {
            let name = format!("__a{}", i);
            lets.push_str(&format!("let {} = {}; ", name, rendered[i]));
            rendered[i] = name;
        }
        lets
    }

    /// One end of `xs[a..b]` for the runtime, which counts a negative one from the end of `xs`. A huge
    /// one must not become negative.
    fn slice_end(&self, e: Option<&Expr>) -> String {
        match e.map(|e| (&e.kind, e)) {
            None => "None".to_string(),
            Some((ExprKind::Int(v), _)) if i32::try_from(*v).is_ok() => format!("Some({})", v),
            Some((_, e)) => format!("Some(__smp_slice_end({}))", self.expr_str(e)),
        }
    }

    /// An index or a size as `usize`. A 64-bit value that a 32-bit `usize` cannot hold must not turn
    /// into a small one.
    fn usize_str(&self, e: &Expr) -> String {
        if let Some(name) = self.named.borrow().get(&(e.span.start, e.span.end)) {
            return name.clone();
        }
        let s = self.expr_str(e);
        if self.nums.fits_usize(e) {
            return format!("({}) as usize", s);
        }
        // Rust would read a bare literal as `i32`.
        let suffix = if matches!(e.kind, ExprKind::Int(_)) { "u64" } else { "" };
        format!("__smp_usize({}{})", s, suffix)
    }

    fn neg_check(&self, x: &Expr, span: Span) -> Option<Checked> {
        if self.plain_arith || matches!(x.kind, ExprKind::Int(_)) || self.fits_proved.contains(&(span.start, span.end)) {
            return None;
        }
        match self.num(x) {
            Num::NotInt => None,
            Num::Int { .. } if self.nums.neg_always_fits(x) => None,
            Num::Int { .. } => Some(Checked::Same("__smp_neg")),
            Num::Unknown => Some(Checked::Any("__smp_neg_ok")),
        }
    }

    fn sub_gen(&self) -> RustGen {
        RustGen {
            out: String::new(),
            indent: 0,
            kind: self.kind,
            release: self.release,
            files: self.files.clone(),
            fn_params: self.fn_params.clone(),
            fn_type_params: self.fn_type_params.clone(),
            fn_rets: self.fn_rets.clone(),
            inspect_impls: String::new(),
            json_writers: String::new(),
            json_readers: String::new(),
            lemma_fns: self.lemma_fns.clone(),
            open_rest_fields: self.open_rest_fields.clone(),
            names: self.names.clone(),
            hoisted: self.hoisted.clone(),
            narrowed: self.narrowed.clone(),
            lane_steps: self.lane_steps.clone(),
            no_hoist: self.no_hoist,
            quiet_fns: self.quiet_fns.clone(),
            harmless: self.harmless.clone(),
            seen_after_trap: self.seen_after_trap,
            nums: self.nums.clone(),
            fits_proved: self.fits_proved.clone(),
            named: RefCell::default(),
            plain_arith: self.plain_arith,
            for_avx2: self.for_avx2,
            proved_index_spans: self.proved_index_spans.clone(),
            proved_witnesses: self.proved_witnesses.clone(),
            proved_fast_calls: self.proved_fast_calls.clone(),
            verify_reports: HashMap::new(),
            unchecked_entry_fns: self.unchecked_entry_fns.clone(),
            implied_reqs: HashMap::new(),
            current_fn_name: self.current_fn_name.clone(),
            current_type_params: self.current_type_params.clone(),
            copy_type_params: self.copy_type_params.clone(),
            current_fn_ret: self.current_fn_ret.clone(),
            kernels: self.kernels.clone(),
            structs_with_len_field: self.structs_with_len_field.clone(),
            copy_types: self.copy_types.clone(),
            str_consts: self.str_consts.clone(),
            str_table_consts: self.str_table_consts.clone(),
            slice_consts: self.slice_consts.clone(),
            array_consts: self.array_consts.clone(),
            struct_fields: self.struct_fields.clone(),
            facts: Rc::clone(&self.facts),
            full_types: self.full_types.clone(),
            used_embeds: Rc::clone(&self.used_embeds),
        }
    }

    /// Returns `(const_name, is_text)` if `span` is a resolved `embed_bytes` / `embed_text` call,
    /// marking it so its byte/string literal constant is emitted once in `smp_user`.
    fn embed_const(&self, span: Span) -> Option<(String, bool)> {
        let (idx, emb) = self.files.embed_at(span)?;
        self.used_embeds.borrow_mut().insert(idx);
        Some((format!("__SMP_EMBED_{}", idx), emb.is_text))
    }

    fn std_loc(&self, span: Span) -> String {
        let (file, local) = self.files.local(span);
        if file.is_std {
            let (line, _) = crate::span::byte_to_line_col(&file.text, local.start);
            format!(" ({}:{})", file.path, line)
        } else {
            String::new()
        }
    }

    fn emit_used_embeds(&mut self) {
        let indices: Vec<usize> = self.used_embeds.borrow().iter().copied().collect();
        for idx in indices {
            let Some(emb) = self.files.embed_files.get(idx) else { continue };
            let ty = if emb.is_text { "&str" } else { "&[u8]" };
            let lit = format_embed_literal(&emb.bytes, emb.is_text);
            self.out.push_str(&format!("    const __SMP_EMBED_{}: {} = {};\n", idx, ty, lit));
        }
    }

    fn is_struct_with_len_field(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Ident(n) => self.names.struct_len_vars.contains(n),
            ExprKind::StructLit { name, .. } => self.structs_with_len_field.contains(name),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(fn_name) = &callee.kind {
                    if let Some(TypeExpr::Named(sn, _)) = self.fn_rets.get(fn_name) {
                        return self.structs_with_len_field.contains(sn);
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn expr_or_ty_has_len_field(&self, ty: Option<&TypeExpr>, val: &Expr) -> bool {
        if let Some(TypeExpr::Named(sn, _)) = ty {
            if self.structs_with_len_field.contains(sn) {
                return true;
            }
        }
        self.is_struct_with_len_field(val)
    }

    fn infer_vec_rank(&self, expr: &Expr) -> Option<u8> {
        if let Ty::Named(n, _) = self.ty(expr) {
            return vec_rank_of_type(&TypeExpr::Named(n.clone(), Vec::new()));
        }
        match &expr.kind {
            ExprKind::Ident(name) => self.names.vec_vars.get(name).copied(),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Ident(n) = &callee.kind {
                    match n.as_str() {
                        "vec2" | "scale_v2" | "norm2" => Some(2),
                        "vec3" | "scale_v3" | "norm3" | "cross3" | "mix_v3" | "clamp_v3" => Some(3),
                        "vec4" | "scale_v4" | "tex_sample_2d" | "tex_sample_3d" | "tex_load_2d" | "tex_load_3d" | "tex_load_storage_2d" => Some(4),
                        other => self.fn_rets.get(other).and_then(vec_rank_of_type),
                    }
                } else {
                    None
                }
            }
            ExprKind::Field(base, swiz) => {
                if self.infer_vec_rank(base).is_some() {
                    let lanes = parse_swizzle_lanes(swiz)?;
                    if lanes.len() >= 2 && lanes.len() <= 4 {
                        Some(lanes.len() as u8)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            ExprKind::Binary(_, l, r) => self.infer_vec_rank(l).or_else(|| self.infer_vec_rank(r)),
            _ => None,
        }
    }

    fn expr_str_raw_ident(&self, expr: &Expr) -> String {
        if let ExprKind::Ident(s) = &expr.kind {
            s.clone()
        } else {
            self.expr_str(expr)
        }
    }

    /// The elements of the list `whole`.
    fn list(&self, xs: &[Expr], whole: &Expr) -> String {
        let xs: Vec<String> = xs.iter().map(|x| self.part_str(x, whole)).collect();
        format!("[{}]", xs.join(", "))
    }

    /// `xs[a..b]` that changes.
    fn part_mut(&self, e: &Expr) -> Option<String> {
        let ExprKind::SliceIndex { base, args } = &e.kind else { return None };
        let (start, end, inclusive) = plain_range(args)?;
        // The ends may read `xs.len`, so they come before the borrow of `xs`.
        Some(format!(
            "{{ let (__s, __e): (Option<isize>, Option<isize>) = ({}, {}); {}.__smp_part_mut(__s, __e, {}) }}",
            self.slice_end(start), self.slice_end(end), self.part_mut(base).unwrap_or_else(|| self.place_str(base)), inclusive
        ))
    }

    fn emit_call_arg(&self, arg: &CallArg, expected: Option<&Param>, callee_tps: Option<&HashSet<String>>) -> String {
        let mode = expected.map(|p| p.mode).unwrap_or(arg.mode);
        let expect_slice = expected.is_some_and(|p| matches!(p.ty, TypeExpr::Slice(_)));
        let expect_generic_param = expected.is_some_and(|p| {
            matches!(&p.ty, TypeExpr::Named(n, a) if a.is_empty() && callee_tps.is_some_and(|s| s.contains(n)))
        });
        let expect_non_scalar_ref = expected.is_some_and(|p| !is_copy_value_type(&p.ty) && !expect_generic_param);
        // The `&` or `&mut` of a lent `Vec` is written here.
        let raw = match &arg.expr.kind {
            ExprKind::Ident(_) => self.expr_str_raw_ident(&arg.expr),
            _ if matches!(mode, ParamMode::Mut | ParamMode::Out) => self.place_str(&arg.expr),
            _ => self.plain_str(&arg.expr),
        };
        let is_already_mut_param = matches!(&arg.expr.kind, ExprKind::Ident(n) if self.names.mut_params.contains(n));
        let is_already_slice_param = matches!(&arg.expr.kind, ExprKind::Ident(n) if self.names.slice_params.contains(n) || self.names.refs.contains(n));

        match mode {
            ParamMode::Mut | ParamMode::Out => {
                if is_already_mut_param {
                    return raw;
                }
                let named = self.name_indexes(&arg.expr, false);
                let part = self.part_mut(&arg.expr).filter(|_| expect_slice);
                let lent = part.unwrap_or_else(|| format!("&mut {}", self.place_str(&arg.expr)));
                self.unname(&named);
                named.before(lent)
            }
            ParamMode::Read => {
                if self.const_str_depth(&arg.expr).is_some_and(|d| d >= 1) {
                    if expect_slice {
                        return self.const_str_owned_slice(&arg.expr);
                    } else if expect_non_scalar_ref {
                        return format!("&{}", self.const_str_owned(&arg.expr));
                    } else {
                        return self.const_str_owned(&arg.expr);
                    }
                }
                if expect_slice {
                    if is_already_slice_param
                        || matches!(&arg.expr.kind, ExprKind::Ident(n) if self.names.array_refs.contains(n))
                        || self.embed_const(arg.expr.span).is_some_and(|(_, is_text)| !is_text)
                    {
                        raw
                    } else {
                        format!("&{}", raw)
                    }
                } else if expect_non_scalar_ref {
                    self.borrowed(&arg.expr)
                } else {
                    self.expr_str(&arg.expr)
                }
            }
            ParamMode::Move | ParamMode::Cap => self.expr_str(&arg.expr),
        }
    }
}

fn format_rust_type_params(tps: &[TypeParam]) -> String {
    if tps.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = tps
        .iter()
        .map(|tp| {
            if tp.bounds.is_empty() {
                tp.name.clone()
            } else {
                let bs: Vec<String> = tp
                    .bounds
                    .iter()
                    .map(|b| match b.as_str() {
                        "Ord" => "PartialOrd".to_string(),
                        "Eq" => "PartialEq".to_string(),
                        "Sort" => "Ord".to_string(),
                        "Hash" => "Eq + std::hash::Hash".to_string(),
                        "Num" => format!(
                            "Copy + PartialOrd + std::fmt::Debug + SmpNum + std::iter::Sum + std::iter::Product + std::str::FromStr + {}",
                            ["Add", "Sub", "Mul", "Div", "Rem"]
                                .map(|op| format!("std::ops::{0}<Output = {1}> + std::ops::{0}Assign", op, tp.name))
                                .join(" + ")
                        ),
                        "Debug" => "std::fmt::Debug".to_string(),
                        other => other.to_string(),
                    })
                    .collect();
                format!("{}: {}", tp.name, bs.join(" + "))
            }
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

/// How many slice/array layers wrap `str` (0 for `str`, 1 for `[]str`/`[str; N]`, 2 for `[][]str`, ...).
fn const_str_layers(ty: &TypeExpr) -> Option<usize> {
    match ty {
        TypeExpr::Named(n, a) if n == "str" && a.is_empty() => Some(0),
        TypeExpr::Slice(t) | TypeExpr::Array(t, _) => const_str_layers(t).map(|d| d + 1),
        _ => None,
    }
}

/// Rust type of a `const` item: `str` inside slices/arrays stays `&str` so the table costs nothing at run time.
fn const_rust_type(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Named(n, a) if n == "str" && a.is_empty() => "&str".to_string(),
        TypeExpr::Slice(t) => format!("&[{}]", const_rust_type(t)),
        TypeExpr::Array(t, n) => format!("[{}; {}]", const_rust_type(t), n.format()),
        _ => rust_type(ty, ParamMode::Move),
    }
}

fn rust_type(ty: &TypeExpr, mode: ParamMode) -> String {
    let empty = HashSet::new();
    rust_type_in_scope(ty, mode, &empty)
}

fn rust_type_in_scope(ty: &TypeExpr, mode: ParamMode, type_params: &HashSet<String>) -> String {
    match ty {
        TypeExpr::Void => "()".to_string(),
        TypeExpr::Slice(inner) => {
            let elem = rust_type_in_scope(inner, ParamMode::Move, type_params);
            match mode {
                ParamMode::Mut | ParamMode::Out => format!("&mut [{}]", elem),
                _ => format!("&[{}]", elem),
            }
        }
        TypeExpr::Array(inner, n) => {
            let array = format!("[{}; {}]", rust_type_in_scope(inner, ParamMode::Move, type_params), n.format());
            match mode {
                ParamMode::Mut | ParamMode::Out => format!("&mut {}", array),
                ParamMode::Read => format!("&{}", array),
                _ => array,
            }
        }
        TypeExpr::Option(_) | TypeExpr::Result(..) => {
            let of = |t: &TypeExpr| rust_type_in_scope(t, ParamMode::Move, type_params);
            let whole = match ty {
                TypeExpr::Result(ok, err) => format!("Result<{}, {}>", of(ok), of(err)),
                TypeExpr::Option(t) => format!("Option<{}>", of(t)),
                _ => unreachable!("the arm has only these"),
            };
            match mode {
                ParamMode::Mut | ParamMode::Out => format!("&mut {}", whole),
                ParamMode::Read if !is_copy_value_type(ty) => format!("&{}", whole),
                _ => whole,
            }
        }
        TypeExpr::Named(name, args) => {
            let is_tp = args.is_empty() && type_params.contains(name);
            let mapped = match name.as_str() {
                "str" => "String".to_string(),
                "f16" => "F16".to_string(),
                "bf16" => "Bf16".to_string(),
                "f8e4" => "F8E4".to_string(),
                "f8e5" => "F8E5".to_string(),
                n if simd_type(n).is_some() => simd_type(n).unwrap_or(n).to_string(),
                "Vec" => {
                    let elem = args
                        .first()
                        .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                        .unwrap_or_else(|| "i64".to_string());
                    format!("Vec<{}>", elem)
                }
                "Arena" => {
                    let elem = args
                        .first()
                        .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                        .unwrap_or_else(|| "i64".to_string());
                    format!("Arena<{}>", elem)
                }
                "DenseArena" => {
                    let elem = args
                        .first()
                        .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                        .unwrap_or_else(|| "i64".to_string());
                    format!("DenseArena<{}>", elem)
                }
                "DetMap" => {
                    let k = args.first().map(|t| rust_type_in_scope(t, ParamMode::Move, type_params)).unwrap_or_else(|| "String".to_string());
                    let v = args.get(1).map(|t| rust_type_in_scope(t, ParamMode::Move, type_params)).unwrap_or_else(|| "String".to_string());
                    format!("DetMap<{}, {}>", k, v)
                }
                "FastDetMap" => {
                    let k = args.first().map(|t| rust_type_in_scope(t, ParamMode::Move, type_params)).unwrap_or_else(|| "String".to_string());
                    let v = args.get(1).map(|t| rust_type_in_scope(t, ParamMode::Move, type_params)).unwrap_or_else(|| "i64".to_string());
                    format!("FastDetMap<{}, {}>", k, v)
                }
                "Task" => {
                    let elem = args.first().map(|t| rust_type_in_scope(t, ParamMode::Move, type_params)).unwrap_or_else(|| "()".to_string());
                    format!("Task<{}>", elem)
                }
                "Id" => {
                    let elem = args
                        .first()
                        .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                        .unwrap_or_else(|| "i64".to_string());
                    format!("Id<{}>", elem)
                }
                "Signal" => {
                    let elem = args
                        .first()
                        .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                        .unwrap_or_else(|| "i64".to_string());
                    format!("Signal<{}>", elem)
                }
                "SoaVec" => {
                    if let Some(TypeExpr::Named(sn, _)) = args.first() {
                        format!("Soa_{}", sn)
                    } else {
                        "Vec<f32>".to_string()
                    }
                }
                "Tex2D" => "Tex2D".to_string(),
                "Tex3D" => "Tex3D".to_string(),
                "StorageTex2D" => "StorageTex2D".to_string(),
                "Sampler" => "Sampler".to_string(),
                "Index" => "usize".to_string(),
                other => {
                    if args.is_empty() {
                        other.to_string()
                    } else {
                        let a: Vec<String> = args
                            .iter()
                            .map(|t| rust_type_in_scope(t, ParamMode::Move, type_params))
                            .collect();
                        format!("{}<{}>", other, a.join(", "))
                    }
                }
            };
            match mode {
                ParamMode::Mut | ParamMode::Out => format!("&mut {}", mapped),
                ParamMode::Read
                    if !is_copy_value_type(ty)
                        && !is_tp
                        && !builtins::CAPABILITIES.contains(&name.as_str()) =>
                {
                    format!("&{}", mapped)
                }
                _ => mapped,
            }
        }
    }
}

fn vec_rank_of_type(ty: &TypeExpr) -> Option<u8> {
    if let TypeExpr::Named(n, _) = ty {
        match n.as_str() {
            "Vec2" => Some(2),
            "Vec3" => Some(3),
            "Vec4" => Some(4),
            _ => None,
        }
    } else {
        None
    }
}

pub fn parse_swizzle_lanes(name: &str) -> Option<Vec<char>> {
    if name.is_empty() || name.len() > 4 {
        return None;
    }
    let all_xyzw = name.chars().all(|c| matches!(c, 'x' | 'y' | 'z' | 'w'));
    let all_rgba = name.chars().all(|c| matches!(c, 'r' | 'g' | 'b' | 'a'));
    if !all_xyzw && !all_rgba {
        return None;
    }
    Some(
        name.chars()
            .map(|c| match c {
                'r' | 'x' => 'x',
                'g' | 'y' => 'y',
                'b' | 'z' => 'z',
                _ => 'w',
            })
            .collect(),
    )
}

/// Replaces any TCB001 lexical audit trigger substring inside a Rust string/byte-string literal line
/// by escaping its last ASCII character with `\xHH` (valid in both `"..."` and `b"..."`).
fn sanitize_tcb_tokens(line: &mut String) {
    const REPLACEMENTS: [(&str, &str); 9] = [
        ("unsafe", "unsaf\\x65"),
        ("get_unchecked", "get_unchecke\\x64"),
        ("from_raw_parts", "from_raw_part\\x73"),
        ("transmute", "transmut\\x65"),
        ("unreachable_unchecked", "unreachable_unchecke\\x64"),
        ("__smp_", "__sm\\x70_"),
        ("target_feature", "target_featur\\x65"),
        ("CpuFeatureCall", "CpuFeatureCal\\x6c"),
        ("@smp-", "@sm\\x70-"),
    ];
    for (pat, repl) in REPLACEMENTS {
        if line.contains(pat) {
            *line = line.replace(pat, repl);
        }
    }
}

/// Formats embedded file bytes as a standalone Rust `b"..."` byte string literal or `"..."` UTF-8 string literal.
/// Wraps long payloads with `\\\n` continuations and escapes leading whitespace on continuation lines so the
/// emitted Rust compiles fast and never triggers false-positive `TCB001` lexical hits.
pub(crate) fn format_embed_literal(bytes: &[u8], is_text: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    const LINE_LIMIT: usize = 112;
    let push_hex = |dst: &mut String, b: u8| {
        dst.push_str("\\x");
        dst.push(HEX[(b >> 4) as usize] as char);
        dst.push(HEX[(b & 0x0f) as usize] as char);
    };
    let mut line = String::with_capacity(LINE_LIMIT + 32);
    if !is_text {
        let mut out = String::with_capacity(bytes.len() * 2 + 16);
        out.push_str("b\"");
        for &b in bytes {
            if line.len() >= LINE_LIMIT {
                sanitize_tcb_tokens(&mut line);
                out.push_str(&line);
                out.push_str("\\\n");
                line.clear();
            }
            match b {
                b'\\' => line.push_str("\\\\"),
                b'"' => line.push_str("\\\""),
                b'\n' => line.push_str("\\n"),
                b'\r' => line.push_str("\\r"),
                b'\t' => line.push_str("\\t"),
                b'\0' => line.push_str("\\0"),
                b' ' if line.is_empty() => line.push_str("\\x20"),
                0x20..=0x7e => line.push(b as char),
                other => push_hex(&mut line, other),
            }
        }
        sanitize_tcb_tokens(&mut line);
        out.push_str(&line);
        out.push('"');
        out
    } else {
        let text = std::str::from_utf8(bytes).expect("embed_text validated UTF-8");
        let mut out = String::with_capacity(text.len() + text.len() / 16 + 16);
        out.push('"');
        for ch in text.chars() {
            if line.len() >= LINE_LIMIT {
                sanitize_tcb_tokens(&mut line);
                out.push_str(&line);
                out.push_str("\\\n");
                line.clear();
            }
            match ch {
                '\\' => line.push_str("\\\\"),
                '"' => line.push_str("\\\""),
                '\n' => line.push_str("\\n"),
                '\r' => line.push_str("\\r"),
                '\t' => line.push_str("\\t"),
                '\0' => line.push_str("\\0"),
                c if line.is_empty() && c.is_whitespace() => line.push_str(&format!("\\u{{{:x}}}", c as u32)),
                c if (c as u32) < 0x20 || c == '\x7f' => push_hex(&mut line, c as u8),
                c if c.is_control() => line.push_str(&format!("\\u{{{:x}}}", c as u32)),
                c => line.push(c),
            }
        }
        sanitize_tcb_tokens(&mut line);
        out.push_str(&line);
        out.push('"');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;
    use crate::parser::Parser;
    use crate::proof_witness::GENERATED_USER_CODE_MARKER;

    fn release_code(source: &str) -> String {
        let prog = Parser::new(lex(source).0).parse_program();
        let rust = emit_rust(&prog, EmitKind::Module { extern_c: false }, true);
        rust.split(GENERATED_USER_CODE_MARKER).nth(1).expect("the code of the program").to_string()
    }

    /// The test comes before the first access, and only if the farthest one is sure to follow unseen.
    #[test]
    fn neighbours_have_one_test() {
        let cases: [(&str, &[&str], usize); 12] = [
            ("let a = xs[p]; ret a + xs[p + 1] + xs[p + 2];", &["(p, 2, xs.len())"], 3),
            ("let mut s = xs[p + 2]; if s > 9.0 { s += xs[p + 1]; } ret s + xs[p];", &["(p, 2, xs.len())"], 3),
            // `p + w + 1` is at least as large as the others, but `p + 5` can be larger.
            ("ret xs[p] + xs[p + 1] + xs[p + w] + xs[p + w + 1];", &["(__smp_add(p, w), 1, xs.len())"], 4),
            ("ret xs[p] + xs[p + 5] + xs[p + w] + xs[p + w + 1];", &["(__smp_add(p, w), 1, xs.len())"], 3),
            ("let mut v = w; let s = xs[p] + xs[p + 1] + xs[p + v]; v += 1; ret s + xs[p + v];", &["(p, 1, xs.len())"], 2),
            ("let mut s = xs[p] + xs[p + 1]; if s > 9.0 { s += xs[p + 2]; } ret s;", &["(p, 1, xs.len())"], 2),
            ("let a = xs[p]; println(\"now\"); ret a + xs[p + 1];", &[], 0),
            ("let a = xs[p]; if a > 9.0 { ret a; } ret a + xs[p + 1];", &[], 0),
            ("let mut q = p; let a = xs[q] + xs[q + 1]; q += 1; ret a + xs[q] + xs[q + 1];", &["(q, 1, xs.len())", "(q, 1, xs.len())"], 4),
            ("let mut s: f32 = 0.0; for k in 0..4 { s += xs[p + k]; } ret s;", &["(__smp_add(p, 0), 3, xs.len())"], 1),
            ("let mut s: f32 = 0.0; for k in 1..=4 { let q = 2 * k; s += xs[q + 1]; } ret s;", &["(3usize, 6, xs.len())"], 1),
            ("let mut s: f32 = 0.0; for k in 0..4 { if s > 9.0 { break; } s += xs[p]; } ret s;", &[], 1),
        ];
        for (body, tests, unchecked) in cases {
            let code = release_code(&format!("pub fn f(xs: []f32, p: usize, w: usize) f32 {{ {body} }}"));
            let found: Vec<&str> = code.split("__smp_must_near").skip(1).filter_map(|t| t.split(';').next()).collect();
            assert_eq!(found, tests, "{code}");
            assert_eq!(code.matches("get_unchecked").count(), unchecked, "{code}");
        }
    }

    /// rustc refuses an unsafe function outside an `unsafe` block, so a call must not get into one.
    #[test]
    fn no_call_of_the_program_is_in_an_unsafe_block() {
        let source = "@verify(bounds) pub fn f(xs: []u32, k: usize) u32 req xs.len > 3 {
            let mut v: Vec[u32] = vec_filled(1, 4);
            v[k.min(3)] = 5;
            v[k & 3] = xs[k.min(2)].max(7);
            v[k & 1] += xs[k & 3].min(9);
            ret v[xs[k.min(1)].min(3) as usize];
        }";
        let code = release_code(source);
        let blocks: Vec<&str> = code.split("unsafe {").skip(1).map(|b| b.split('}').next().unwrap_or("")).collect();
        assert_eq!(blocks.len(), 7, "{code}");
        for b in blocks {
            assert!(!b.contains(".min(") && !b.contains(".max("), "{b}");
        }
    }

    /// A part of a text is copied only to keep it, and a loop over texts copies none.
    #[test]
    fn text_that_is_only_looked_at_is_not_copied() {
        let cases = [
            ("bool", "ret s[1..] == t[..2] && s[1..] < t && s.contains(s[1..2]) && !s[2..].starts_with(t[1..]);", 0),
            ("usize", "t += s[1..]; t.push_str(s[..1]); println(s[2..]); ret s[1..][..1].len + s[1..].find(t).unwrap_or(0);", 0),
            ("str", "ret s[1..] + t[..1];", 0),
            ("usize", "let mut n: usize = 0; for x in xs { if x == s { n += x.len; } t += x; } ret n;", 0),
            ("str", "ret s[1..];", 1),
            ("usize", "t.push_str(t[1..]); ret t.len;", 1),
        ];
        for (gives, body, copies) in cases {
            let code = release_code(&format!("pub fn f(s: str, mut t: str, xs: []str) {gives} {{ {body} }}"));
            let found = [".to_string()", ".to_owned()", ".clone()"].iter().map(|c| code.matches(c).count()).sum::<usize>();
            assert_eq!(found, copies, "{code}");
        }
    }

    #[test]
    fn format_embed_literal_escapes_tcb_and_whitespace() {
        use crate::proof_witness::audit_emitted_rust;
        let hostile = b"unsafe { get_unchecked from_raw_parts transmute \\transmute unreachable_unchecked __smp_unchecked_ __smp_avx2_ target_feature( CpuFeatureCall @smp-witness }   \n\t\r\0\"'\\";
        let mut all_bytes: Vec<u8> = (0u8..=255u8).collect();
        all_bytes.extend_from_slice(hostile);
        // Add long runs of spaces across line-break boundaries so leading-space escaping triggers.
        all_bytes.extend(std::iter::repeat_n(b' ', 260));
        let b_lit = format_embed_literal(&all_bytes, false);
        assert!(b_lit.starts_with("b\"") && b_lit.ends_with('"'));
        let wrapped_b = format!("{}\npub mod smp_user {{\n    const __SMP_EMBED_0: &[u8] = {};\n}}\n", GENERATED_USER_CODE_MARKER, b_lit);
        let audit_b = audit_emitted_rust(&wrapped_b);
        assert!(audit_b.ok, "byte literal tripped TCB001: {:?}", audit_b.untagged_violations);

        let mut text = String::from_utf8(hostile.to_vec()).unwrap();
        text.push_str(&" ".repeat(140));
        text.push_str("héllo ✓\u{00a0}world");
        let t_lit = format_embed_literal(text.as_bytes(), true);
        assert!(t_lit.starts_with('"') && t_lit.ends_with('"'));
        let wrapped_t = format!("{}\npub mod smp_user {{\n    const __SMP_EMBED_0: &str = {};\n}}\n", GENERATED_USER_CODE_MARKER, t_lit);
        let audit_t = audit_emitted_rust(&wrapped_t);
        assert!(audit_t.ok, "text literal tripped TCB001: {:?}", audit_t.untagged_violations);

        assert_eq!(format_embed_literal(&[], false), "b\"\"");
        assert_eq!(format_embed_literal(&[], true), "\"\"");
    }

    #[test]
    fn map_entry_codegen_and_missing_key_names() {
        let code = release_code(
            "pub fn f(m: DetMap[str, Vec[u32]], k: str, n: DetMap[u32, u32]) usize {
                let s: []u32 = m[k];
                ret s.len + m[k].len + n[42] as usize;
            }",
        );
        assert!(code.contains("__smp_at_str"), "{code}");
        assert!(code.contains("__smp_at_show"), "{code}");
        assert!(!code.contains(".clone()") && !code.contains(".to_owned()") && !code.contains(".to_string()"), "reading m[k] should not copy: {code}");

        let code = release_code(
            "pub fn g(mut m: DetMap[str, u32], k: str) {
                m[k, default: 0] += 1;
            }",
        );
        assert!(code.contains("__smp_contains_str") && code.contains("__smp_insert_mut") && code.contains("__smp_at_mut_str"), "{code}");
    }

    #[test]
    fn let_else_borrows_in_place() {
        let code = release_code(
            "struct Boxed { name: str?, items: Vec[u32]? }
            pub fn f(b: Boxed) usize {
                let Some(s) = b.name else { ret 0; };
                let Some(xs) = b.items else { ret s.len; };
                ret s.len + xs.len;
            }",
        );
        assert!(code.contains("Some(ref s)"), "{code}");
        assert!(code.contains("Some(ref xs)"), "{code}");
        assert!(!code.contains(": Vec<u32> = match"), "ref let-else must not annotate owned Vec: {code}");
    }

    #[test]
    fn generic_map_keys_and_showable_bounds() {
        let code = release_code(
            "fn count[K: Sort + Clone](xs: []K) DetMap[K, u32] {
                let mut m: DetMap[K, u32] = DetMap::new();
                for x in xs { m[x, default: 0] += 1; }
                ret m;
            }
            fn get_plain[K: Sort + Clone](m: DetMap[K, u32], k: K) u32 { ret m[k]; }
            fn get_debug[K: Sort + Clone + Debug](m: DetMap[K, u32], k: K) u32 { ret m[k]; }
            fn count_fast[K: Hash + Clone](xs: []K) FastDetMap[K, u32] {
                let mut m: FastDetMap[K, u32] = FastDetMap::new();
                for x in xs { m[x, default: 0] += 1; }
                ret m;
            }",
        );
        assert!(code.contains("<K: Ord + Clone>"), "{code}");
        assert!(code.contains("<K: Eq + std::hash::Hash + Clone>"), "{code}");
        assert!(code.contains("__smp_at(&k)"), "{code}");
        assert!(code.contains("__smp_at_show(&k)"), "{code}");
    }

    #[test]
    fn enum_json_impls_emitted() {
        let code = release_code(
            "enum Color { Red, Blue }
            enum Shape[T] { Dot, Circle(f64), Box(T) }
            pub fn f(c: Color, s: Shape[u32], text: str) Shape[u32]!str {
                let _ = c.to_json() + s.to_json();
                let _ = Color::from_json(text)?;
                ret Shape::from_json(text);
            }",
        );
        assert!(code.contains("impl SmpWriteJson for Color"), "{code}");
        assert!(code.contains("impl SmpReadJson for Color"), "{code}");
        assert!(code.contains("impl<T: SmpWriteJson> SmpWriteJson for Shape<T>"), "{code}");
        assert!(code.contains("impl<T: SmpReadJson> SmpReadJson for Shape<T>"), "{code}");
        assert!(code.contains("__smp_enum_object"), "{code}");
    }

    #[test]
    fn json_field_and_variant_rename_codegen() {
        let code = release_code(
            "struct Headers {
                @json(\"content-type\") content_type: str,
                @json(\"type\") kind: str,
                ..rest
            }
            enum Event { @json(\"page-view\") PageView, @json(\"click-id\") Click(u32) }
            pub fn f(h: Headers, e: Event, s: str) Headers!str {
                let _ = h.to_json() + e.to_json();
                let _ = Event::from_json(s)?;
                ret Headers::from_json(s);
            }",
        );
        assert!(code.contains("\"content-type\" => f_content_type"), "{code}");
        assert!(code.contains("\"type\" => f_kind"), "{code}");
        assert!(code.contains("[\"content-type\", \"type\"]"), "known_names must use wire names: {code}");
        assert!(code.contains("\"page-view\" => Ok(Self::PageView)"), "{code}");
        assert!(code.contains("\"click-id\" => Ok(Self::Click"), "{code}");
    }

    #[test]
    fn const_str_tables_are_zero_cost() {
        let code = release_code(
            "const UNITS: []str = [\"KB\", \"MB\", \"GB\", \"TB\"];
            const PAIR: [str; 2] = [\"yes\", \"no\"];
            const GRID: [][]str = [[\"a\"], [\"b\", \"c\"]];
            pub fn f(i: usize, x: str) usize {
                let mut total: usize = 0;
                for u in UNITS { total += u.len; }
                let has = UNITS.contains(x) || UNITS[i] == \"KB\" || PAIR[0] == x;
                let s = UNITS[i] + PAIR[1] + GRID[1][0];
                ret total + s.len + (if has { 1 } else { 0 });
            }",
        );
        assert!(code.contains("const UNITS: &[&str] = &[\"KB\", \"MB\", \"GB\", \"TB\"];"), "{code}");
        assert!(code.contains("const PAIR: &[&str; 2] = &[\"yes\", \"no\"];"), "{code}");
        assert!(code.contains("const GRID: &[&[&str]] = &[&[\"a\"], &[\"b\", \"c\"]];"), "{code}");
        assert!(!code.contains("OnceLock"), "reading/iterating/indexing should not materialize: {code}");
        assert!(!code.contains(".to_string()") && !code.contains(".to_owned()") && !code.contains(".clone()"), "reading const str tables should not allocate: {code}");
    }

    #[test]
    fn local_const_in_function_codegen() {
        let code = release_code(
            "pub fn readable(i: usize) usize {
                const UNITS: []str = [\"KB\", \"MB\", \"GB\", \"TB\"];
                const OFFSET: usize = 2;
                let mut total: usize = OFFSET;
                for u in UNITS { total += u.len; }
                ret total + UNITS[i].len;
            }",
        );
        assert!(code.contains("const UNITS: &[&str] = &[\"KB\", \"MB\", \"GB\", \"TB\"];"), "{code}");
        assert!(code.contains("const OFFSET: usize = 2;"), "{code}");
        assert!(!code.contains("OnceLock"), "{code}");
        assert!(!code.contains(".to_string()") && !code.contains(".to_owned()"), "{code}");
    }
}
