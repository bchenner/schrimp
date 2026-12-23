# Schrimp v0.7 Language Specification (`.smp`)

> **Target audience:** Off-the-shelf AI coding agents (Claude, GPT, Gemini) + compiler implementers.
> **Design goal:** Maximum semantic density in minimum tokens, zero lifetime calculus, zero ambient authority, Rust-class CPU speed (`noalias`), CUDA/Metal/Vulkan-class GPU speed, and `<50ms` machine-repairable feedback.

---

## 1. Lexical Structure & Wire Modes

- **Encoding:** UTF-8. Extension: `.smp`.
- **Editions & Capability Manifest (`Schrimp.toml`):** Declares `edition = "2027-preview"` and `[caps] allow = [...]`; the compiler rejects any function requesting an undeclared package capability (`CAP003`).
- **Two lossless views (`schrimp fmt`):**
  - **Compact Wire Mode (`--compact`, default for AI context):** Strips comments, blank lines, and extra indentation; separates statements with `;`. Saves ~16% LLM tokens on average across the 60 EVLA tasks, with zero semantic loss.
  - **Human View (`--human`):** Standard 2-space pretty-printed layout for PRs/audits.
- **Grammar class:** Strictly **LL(1)** with explicit `{}` blocks (no indentation sensitivity, no `::<T>` turbofish, no preprocessor macros, no operator overloading).
- **Keywords (strictly bounded, contextual wherever unambiguous):**
  - Core hard keywords: `mod` `use` `pub` `struct` `enum` `fn` `gpu` `let` `mut` `move` `if` `else` `match` `for` `in` `while` `ret` `break` `cont` `true` `false` `unsafe` `test` `as` `const`
  - Contextual keywords (usable as normal variable/param names outside keyword position): `out` `cap` `req` `ens` `inv` `decreases` `ghost` `spec` `sealed` `plugin` `interface` `supervise` `type` `trait` `impl` `extern` `comptime` `loop`
- **Automated API migration:** `@fix_inline("new_fn")` emits deterministic `MachineApplicable` edits applied by `schrimp fix --apply-safe`.
- **Comments (stripped in wire mode):** `// line` and `/* block */`.
- **Number literals:** `255`, `1_000`, `0xff`, `1.5`, `2e-3`. An integer literal holds any value up to `u64::MAX`; a larger one is `LEX004`. A float literal that is malformed or not finite is `LEX005`.

### Minimal EBNF Core

```ebnf
File       := { Attr } { ModDecl | UseDecl | Item } ;
UseDecl    := "use" Path ( "{" Ident { "," Ident } "}" )? ";" ;
Item       := [ "pub" ] ( Struct | Enum | Trait | Impl | Fn | GpuFn | Spec | Test ) ;
Fn         := "fn" Ident [ TypeParams ] "(" [ Params ] ")" [ RetType ] { Clause } Block ;
GpuFn      := "gpu" "fn" Ident [ TypeParams ] "(" [ Params ] ")" { Clause } Block ;
Spec       := [ "sealed" ] "spec" Ident "{" { FnSig | GpuSig } "}" ;
Params     := Param { "," Param } ;
Param      := [ "cap" | "mut" | "move" | "out" ] Ident ":" Type ;
Clause     := ( "req" | "ens" | "inv" ) [ Ident ":" ] Expr | "decreases" Expr { "," Expr } ;
Struct     := "struct" Ident [ TypeParams ] "{" { Field } "}" [ "inv" Expr ] ;
WhileStmt  := "while" Expr { "inv" [ Ident ":" ] Expr | "decreases" Expr { "," Expr } } Block ;
TypeParams := "[" TypeParam { "," TypeParam } "]" ;
Type       := Prim | "[]" Type | "[" Type ";" Expr "]" | Path [ TypeArgs ] | Type "?" | Type "!" Type ;
Block      := "{" { Stmt } [ Expr ] "}" ;
```

---

## 2. Type System (Strict Local Reasoning)

- **Primitives:**
  - Integers: `u8 u16 u32 u64 usize i8 i16 i32 i64 isize`. `+ - *`, unary `-` and their compound forms stop the program when the result does not fit the type, in every build and in every crate a `rust-module` is included in. Ask for wrapping with `a.wrapping_add(b)`, `.wrapping_sub`, `.wrapping_mul`, for clamping with `.saturating_add` and so on. `as` between integers truncates. Constants are checked at compile time. Arithmetic in `gpu fn` is not checked: it wraps on the device.
  - Floats: `f8e4` (FP8 E4M3), `f8e5` (FP8 E5M2), `f16`, `bf16`, `f32`, `f64`
  - Built-in CPU + GPU Vectors: `Vec2`, `Vec3`, `Vec4` (`vec2`/`vec3`/`vec4`, `.x/.y/.z/.w`, `dot2`/`dot3`/`dot4`, `len2`/`len3`, `norm2`/`norm3`, `cross3`, `mix_v3`, `clamp_v3`, `scale_v3`) + math stdlib (`floor`/`ceil`/`round`/`trunc`/`fract`/`sqrt`/`abs`/`min`/`max`/`clamp` for `f32`/`f64`, plus `sin_f32`, `cos_f32`, `tan_f32`, `pow_f32`, `exp_f32`, `log_f32`, `atan2_f32`, `smoothstep_f32`)
  - Other: `bool`, `str` (UTF-8 view), `void`
- **Composites:**
  - `struct S{a:u32,b:f32}` (value type; `@repr(c)` for C ABI layout)
  - `enum E{Ok(u32),Err(str)}` (tagged union with niche optimization)
  - `[]T` (borrowed slice), `[T;N]` (stack fixed array), `Vec[T]` (owned flat buffer)
  - `Arena[T]` + `Id[T]` (typed handle for cyclic graphs/trees; $O(1)$ teardown, GPU-uploadable)
  - `T?` (optional; `some(v)` / `none`), `T!E` (result; `ok(v)` / `err(e)`, propagated with `?`)
- **Parametric shapes & bounded indices (Tier 0 static checks):**
  - `Index[N]` guarantees `0 <= i < N` statically (zero bounds check in release).
  - `View[T, [M, K], RowMajor]` / `Buf[T, Space, Shape]` carry compile-time dimensions and strides.
- **Rules enforcing `<50ms` incremental checks & local reasoning:**
  1. Top-level `fn`, `gpu fn`, `struct`, and `enum` signatures **must** declare explicit types.
  2. Type inference is **strictly local** (bidirectional inside function bodies only).
  3. Imports are **strictly explicit**—wildcard imports (`use foo::*`) are forbidden.
  4. **Zero implicit numeric coercions**, zero `null`, zero `any`, zero inheritance.
  5. **Local trait coherence:** `impl Trait for Type` must live in the module defining either `Trait` or `Type`.
  6. **Typed pure `comptime`:** Generic parameters are trait-bounded (`[T: Num]`); `comptime` code is pure/sandboxed (no I/O) and replaces all procedural macros.

---

## 3. Memory Safety & Ownership (Zero Lifetimes, Full `noalias`)

Schrimp uses **Mutable Value Semantics (MVS)** + **Second-Class Lexical Borrows** + **Opt-In Linear Handles**:

| Mode | Syntax | Semantics | Codegen Guarantee |
| :--- | :--- | :--- | :--- |
| **Read borrow** *(default)* | `x: T` | Immutable lexical view; multiple concurrent readers allowed. | `readonly`, `nocapture` |
| **Exclusive mut** | `mut x: T` | Exclusive in-place write access; cannot alias any other live binding. | LLVM `noalias` / PTX `__restrict__` |
| **Move / consume** | `move x: T` | Transfers ownership; caller binding is invalidated at move site. | Zero copy |
| **Out slot** | `out x: T` | Caller supplies uninitialized storage; callee must initialize before return. | Guaranteed RVO / zero stack copy |

**Three hard rules (why there are zero `'a` lifetimes and zero `Pin`):**
1. **Second-class borrows:** Borrowed views (`[]T`, `View[...]`, read/`mut` params) **cannot** be stored inside heap structs or returned past their lexical scope. Subscript projections (`a[i]`) mutably borrow in place.
2. **Explicit deep copy:** Plain scalars/small PODs (`@copy`) copy implicitly; heap buffers (`Vec`, `Buf`, `Arena`) require explicit `copy(x)` so agents never hide accidental O(N) clones.
3. **Opt-in `@linear` resources:** Standard values drop deterministically at scope end (RAII). Types marked `@linear` (e.g., `Fence`, `GpuGraph`, `Scope`, `Cap`) **must** be explicitly consumed—forbidding silent leaks and unlocking sound non-`'static` stack-borrowing concurrency.

---

## 4. Capabilities, Zero-Color Concurrency & Deterministic Simulation

Schrimp has **zero ambient authority**. The standard library contains **no global `fs`, `net`, `env`, `clock`, `rand`, or `gpu` functions**.

- Every privileged or nondeterministic operation requires an explicit `cap` parameter:
  `Fs`, `Net`, `Env`, `Clock`, `Rng`, `Io`, `CpuPool`, `Gpu`.
- Package manifests (`Schrimp.toml`) declare a static `[caps]` ceiling; the compiler rejects any dependency attempting undeclared capabilities.
- **No `async`/`await` coloring and no `Send`/`Sync`:** Passing `cap io:Io` lets the compiler monomorphize the exact same function onto blocking OS threads, `io_uring`/evented I/O, or the **built-in single-threaded Deterministic Simulation Runtime (`Schrimp test --dst --seed=N`)**.
- **Race-free concurrency by construction:** Because MVS forbids shared mutable state, moving a value or `Arena` into a `cpu.scope` or `gpu.graph` is statically data-race-free.

---

## 5. 3-Tier Unified GPU Model

Memory residency is part of the type: `Host`, `Dev`, `Uni`, `Shared`, `Sym` (multi-GPU symmetric memory).

1. **Tier 1 (Default — Safe `Tile` / `View`):**
   - Declarative tiled loads/stores, swizzled `SharedTile` (bank-conflict-free by construction), `pipeline(stages=N)`, and `tile::mma` lowering to Tensor Cores (`WGMMA`/`tcgen05`/`MFMA`/`MTLTensor`).
   - Compiler enforces **O(N) WGSL uniformity** (zero barrier deadlocks) and **Descend-style disjoint `View` splitting** (zero data races in safe kernels).
2. **Tier 2 (`plane`):**
   - Explicit warp/subgroup collectives (`plane::shuffle`, `plane::ballot`, `plane::reduce_sum`) for sparse, irregular, and dynamic workloads.
3. **Tier 3 (`unsafe gpu`):**
   - Quarantined raw thread coordinates, `mbarrier`, TMA, inline PTX/AMDGPU intrinsics; auditable via `Schrimp verify --gpu` (Faial DRF + Kani BMC).
4. **Host–Device Orchestration:**
   - `gpu.graph(|g|{ ... }).join()` captures zero-allocation execution DAGs lowering to **CUDA Graphs / Metal 4 command buffers**. Passing `move` host buffers into `g.up(...)` statically forbids host-device DMA races.
   - **Deterministic CPU Simulator (`Schrimp test --gpu-sim`):** Executes GPU kernels deterministically on CPU with bounds, shared-memory race, barrier, and NaN traps—zero GPU hardware required in CI/agent loops.

---

## 6. Contracts, Formal Verification Engine, Proof-Carrying Bundles & Oracles

- **Pure Contracts, Loop/Struct Invariants, `decreases` & Ghost Specs (v0.7):**
  - Named or unnamed `req`, `ens` (with `result` and `old(x)`), `inv` (on `while`, `for`, and `struct` definitions), and well-founded `decreases` (scalar or lexicographic tuple on `while` loops and recursive `@total` functions).
  - Zero-cost proof layer: `ghost let x = ...;`, `ghost { ... }` (`GHO001` strictly prevents ghost-to-runtime dataflow), `proof_assert(cond)` (`PAS001`), and pure `@total` `@lemma` functions (`LEM001`), all completely erased from runtime codegen.
- **Embedded Zero-Dep `QF_UFLIA` + Interval + McCormick SMT Engine & `--solver=builtin|z3|both`:**
  - Pure-Rust Dutertre–de Moura sparse Simplex (`ExactInt` `i128` + `BigInt` overflow promotion, Farkas unsat cores, GCD/branch-and-bound) + Nieuwenhuis–Oliveras EUF + bidirectional Nelson-Oppen EUF↔LIA + McCormick bilinear cuts + MVS Passive SSA VCGen (`BND001`, `OVF001`, `DIV001`, `REQ001`, `ENS001`, `INV001–002`, `DEC001–002`, `PAS001`, `VAC001`, `TOT001`).
  - Parallel declaration verification (`std::thread::scope`) + Read-Trace Proof Cache v2 (`.schrimp-cache/v2/proofs/`, tracking transitive callee signatures, `struct inv`, `const`, and solver fingerprint).
- **Witness-Gated Lowering (`TCB001`), Mid-IR Translation Validation (`TV001`) & Proof-Carrying Bundles (`.smp.cert.json`):**
  - Every `--release` `unsafe` / `get_unchecked` site and verified internal fast-path call (`__smp_unchecked_<fn>`) requires a sealed `SiteWitness` referencing a real non-vacuous `.smt2` VC hash, audited after emission across `rust`/`native`/`cdylib`/`py`/`wheel`/`wasm` targets (`TCB001`); external callers always hit sound entry `req` asserts.
  - Mid-IR Translation Validation (`--tv`, `TV001`) proves `pre_opt_ir ⊑ post_opt_ir` for the Mid-IR optimizer. A function Mid-IR cannot express (`while`, `&&`, methods, …) is reported as `"covered":false` and gets no certificate. It says nothing about the Rust that `smp build` writes.
  - `smp verify --tv --emit-bundle=DIR` emits cryptographic `.smp.cert.json` bundles (SHA-256 chain over source, witnessed Rust, non-vacuous CPU/GPU/TV `.smt2`, and zero-Mathlib Lean 4 `Int`+`omega` `.lean` files), independently checkable by zero-Schrimp `scripts/verify-cert.py` with Microsoft Z3 and Lean 4.
- **Sealed specs:** `sealed spec S { ... }` locks interfaces, contracts, and capability ceilings in a human-owned file; CI/compiler reject agent edits that weaken a `sealed` spec (`SPEC001–006`).
- **GPU Differential & Precision Oracle:** Attach `@ref(cpu_fn)` and `@prec(acc=f32, sqnr>=24.0, ulp<=4, ftz=true)` to any `gpu fn`. `smp test --gpu` and `smp verify --gpu --fuzz` discharge pairwise DRF/bounds/barrier-uniformity VCs (`PRF001–003`) in SMT-LIB2 + Lean 4 and sweep adversarial shapes/edge floats.

---

## 7. Interop & Agent-Native CLI (ACI)

- **Native Interop & Stable Plugins:**
  - `extern "c" "header.h"` (bundled C parser, zero `libclang`), `@py_export` / `@torch_op` (`abi3` + `STABLE_TORCH_LIBRARY` + zero-copy DLPack wheel), `@rust_export` (`.h` + safe Rust wrapper), and OpenAPI/JSON-Schema client codegen.
  - `plugin interface Name { ... }` compiles to a **stable, capability-sandboxed Wasm Component (WIT)** boundary—solving Rust's unstable ABI so plugins/skills load dynamically across compiler versions.
- **App-Layer Polyglot Superpowers (Avoiding Rust's GUI/Script Friction):**
  - **Reactive UI & Graphs:** Built-in `signal[T]` (fine-grained reactivity) + `Arena[T]` generational handles (`g[id].field`) + hybrid native GPU viewport / OS WebView / `--target=wasm` output.
  - **Fluid JSON & Tensor Slicing:** Structural open records (`struct Msg{role:str,..rest}`) for shifting AI API payloads; zero-copy stride slicing (`a[1..5,::2]`) & broadcasting lowering to SIMD/GPU.
  - **Fault Isolation:** `supervise { ... }` (Elixir-style crash isolation & auto-restart for flaky cloud AI calls, codecs, and plugins) + thin register-friendly Error ABI.
- **Working v0.7 CLI (`schrimp` / 3-letter alias `smp` — zero-dependency Rust binary, embedded `QF_UFLIA` SMT solver, Salsa incremental DB + Typed Mid-IR + Register VM):**
  - **Turnkey AI Agent Workflow Pack:** `smp init --agent [dir]` scaffolds `Schrimp.toml`, `AGENTS.md`, `CLAUDE.md`, `skills/schrimp/SKILL.md`, and `skills/schrimp-gpu/SKILL.md` for Claude, Codex, Gemini, and OpenCode.
  - **Outline-first specs & inline snapshots:** `declare fn ...;` outlines (`--outline`, `DEC001–008`); inline `inspect(val, "...")` snapshots with surgical reverse-byte-order `smp test --update` (`TST001–002`).
  - **Pure sandboxed `comptime`:** fuel-bounded compile-time evaluator (`comptime fn` / `comptime { ... }`, `sizeof`/`alignof`, zero I/O, `CMP001–005`).
  - **Open records & strided views:** `struct Msg { role: str, ..rest }` lossless JSON round-trip (`GPU005` POD guard); zero-copy multidimensional slicing `a[0..3:2, 1..4:2]`, `[::-1]`, `broadcast_2d` (`SLC001–003`).
  - **Generics, `DenseArena`, `@linear` & Full DST:** trait-bounded generics (`[T: Ord + Copy]`), generational `Arena[T]` + GPU-contiguous `DenseArena[T]` with 16-bit cross-arena guard, `@linear` handles (`LIN001–004`), deterministic `DetMap`/`FastDetMap`, strict IEEE-754 (`-C target-feature=-fma`), 2-stage `buggify()` swarm profiles (`--dst --runs=K`), lock-free `SmpDebugAllocator` (`DST002`), and zero-color `cpu_scope` / `cap io: Io` / `@linear Task`.
  - **Complete 3-Tier GPU Stack + Proof-Gate:** auto `+1` bank-conflict-free `@shared_tile` + Descend `split_at` (`GPU004–005`), `Tex2D`/`Tex3D`/`StorageTex2D`/`Sampler` (`GPU006`), `@soa` `SoaVec[T]` (`SOA001–002`) + vector swizzling (`.xy`, `.rgb`, `.zyx`), `@diff` forward/reverse shader AD (`AD001–005`), Tier-2 `plane_*` subgroups (`GPU007`), Tier-3 `unsafe gpu` (`GPU008`), `gpu_graph` DAG (`GPU009`), and `@verify(drf, uniform, bounds)` (`PRF001–003` + `.smt2` & zero-Mathlib `.lean` export).
  - **Bit-exact low-precision FP & SIMD:** `f16`, `bf16`, `f8e4` (OCP E4M3FN), `f8e5` (OCP E5M2), `f32x4`, `u8x16`, and `cpu_parallel_chunks_mut` / `cpu_parallel_for`.
  - **Bundled C99/C11 FFI & Zero-Copy PyTorch/DLPack:** `extern "c" "header.h"` + `smp import-c` (zero `libclang`, `FFI001–004`); `@py_export`/`@torch_op` → `--target=wheel` (`DLManagedTensor` v0.8/v1.0 zero-copy + PEP 427 `cp39-abi3`).
  - `smp check <file.smp> [--json] [--outline] [--locked]` — ~1–3 ms incremental Salsa-backed NDJSON diagnostics + `MachineApplicable` spans.
  - `smp dev <file.smp> --hot` — `<10 ms` hot-reload preserving `@state`, for `init` and `tick` functions over 64-bit integers and `bool`; anything else is refused.
  - `smp fix <file.smp> [--apply-safe] [--json]` — Zero-token deterministic repair (`OWN003`, `@fix_inline`).
  - `smp query layout|graph|tokens|grammar|goals <file.smp> [--fn=f] [--solver=builtin|z3|both] [--ebnf --tag-dispatch --cursor=N]` — Compiler-as-oracle layout, capability graph, BPE token count, XGrammar 2 / `llguidance` grammar, and per-obligation SMT proof goals + counterexamples.
  - `smp test <file.smp> [--gpu] [--dst --seed=N --runs=K] [--update]` — Native test runner, multi-seed DST swarm, snapshot updater, and live GPU oracle (`schrimp-gpu`).
  - `smp verify <file.smp> [--gpu|--cpu] [--solver=builtin|z3|both] [--tv] [--no-cache] [--emit-dir=DIR] [--emit-bundle=DIR] [--fuzz]` — Parallel CPU `@verify(bounds, arith)`/`@total` + GPU `@verify(drf, uniform, bounds)` proof-gate + Mid-IR TV + Read-Trace Proof Cache v2 + `.smp.cert.json` bundles.
  - `smp lock <file.smp>` & `smp cache status|clean` — Cryptographic FIPS 180-4 SHA-256 `Schrimp.lock` (`LOCK001–004`) + hermetic `.schrimp-cache/v1/` CAS build & proof cache.
  - `smp build <file.smp> --target=<native|cdylib|wasm|py|wheel|wgsl|ptx|amdgpu|msl|msl4|wit|rust|rust-module> [-o <dir>] [--release] [--native-cpu] [--extern-c]` — Full multi-target compiler from one `.smp` source. An unknown option is an error. `llvm` and `mlir` are unfinished: they need `--experimental`, and their output does not do what the program says.
  - **Library targets** (`wasm`, `cdylib`, `py`, `wheel`) export every `pub fn` whose parameters are numbers, `bool` and slices of them, with such a result or none. Any other `pub fn` is named in a warning. A slice is passed as pointer and length. The export traps when a pointer is null or misaligned, or when a `mut` slice overlaps another argument.
  - **`rust-module`** writes one Rust module to include in another crate with `mod` or `include!`: `[]T` becomes `&[T]`, `mut []T` becomes `&mut [T]`. It has no crate-level attributes, no allocator and no `main`, and holds only the runtime items the program uses. It compiles in edition 2021 and 2024 (Rust 1.82 or later). `--extern-c` adds an `extern "C"` export under the same name for each function a library target would export.
  - **`--release` keeps the meaning of a debug build** for slice accesses and integer overflow: the same result, and a trap in the same cases. After a trap, a `mut` slice may miss writes that came before it. A loop over a slice is emitted twice, unchecked behind one test that covers every index and every running total whose step has known bounds (`count += 1`, `sum += xs[i] as i64`), and checked otherwise. That covers slices and local `Vec`s, indexed by the loop variable or by immutable `let`s made from it. No overflow check is emitted where the types rule an overflow out (`(px as u32) * 77`) or `@verify(arith)` proved there is none.
  - `smp run <file.smp> [--release]` & `smp fmt <file.smp> [--compact|--human] [-w]`.

---

## 8. End-to-End `.SMP` Example (Compact Wire Mode vs. Human View)

### Compact Wire Mode (What AI Agents Read & Write — ~195 tokens)

```text
mod video;use std::gpu{Buf,Dev,Gpu,View};
sealed spec BlendSpec{gpu fn blend[const N:usize](a:View[u8,[N]],b:View[u8,[N]],mut o:View[u8,[N]],t:f32)req t>=0.0&&t<=1.0 @ref(blend_cpu)@prec(ulp<=1)}
fn blend_cpu[const N:usize](a:View[u8,[N]],b:View[u8,[N]],mut o:View[u8,[N]],t:f32){for i:Index[N] in 0..N{let av=a[i] as f32;let bv=b[i] as f32;o[i]=(av+(bv-av)*t) as u8}}
gpu fn blend[const N:usize](a:View[u8,[N]],b:View[u8,[N]],mut o:View[u8,[N]],t:f32)req t>=0.0&&t<=1.0{for i:Index[N] in tile::range(N){let av=a[i] as f32;let bv=b[i] as f32;o[i]=(av+(bv-av)*t) as u8}}
pub fn render_frame[const N:usize](cap gpu:Gpu,move a:Buf[u8,Host,[N]],move b:Buf[u8,Host,[N]],t:f32)Buf[u8,Host,[N]]{gpu.graph(|g|{let da=g.up(move a);let db=g.up(move b);let mut do=g.alloc[u8,[N]]();g.launch(blend,da.view(),db.view(),mut do.view(),t);g.down(move do)}).join()}
```

### Same Code After `Schrimp fmt --human` (Zero Semantic Diff)

```rust
mod video;
use std::gpu { Buf, Dev, Gpu, View };

sealed spec BlendSpec {
  gpu fn blend[const N: usize](
    a: View[u8, [N]],
    b: View[u8, [N]],
    mut o: View[u8, [N]],
    t: f32,
  ) req t >= 0.0 && t <= 1.0
    @ref(blend_cpu)
    @prec(ulp <= 1)
}

fn blend_cpu[const N: usize](a: View[u8, [N]], b: View[u8, [N]], mut o: View[u8, [N]], t: f32) {
  for i: Index[N] in 0..N {
    let av = a[i] as f32;
    let bv = b[i] as f32;
    o[i] = (av + (bv - av) * t) as u8;
  }
}

gpu fn blend[const N: usize](
  a: View[u8, [N]],
  b: View[u8, [N]],
  mut o: View[u8, [N]],
  t: f32,
) req t >= 0.0 && t <= 1.0 {
  for i: Index[N] in tile::range(N) {
    let av = a[i] as f32;
    let bv = b[i] as f32;
    o[i] = (av + (bv - av) * t) as u8;
  }
}

pub fn render_frame[const N: usize](
  cap gpu: Gpu,
  move a: Buf[u8, Host, [N]],
  move b: Buf[u8, Host, [N]],
  t: f32,
) Buf[u8, Host, [N]] {
  gpu.graph(|g| {
    let da = g.up(move a);
    let db = g.up(move b);
    let mut do = g.alloc[u8, [N]]();
    g.launch(blend, da.view(), db.view(), mut do.view(), t);
    g.down(move do)
  }).join()
}
```
