# Schrimp v0.4 Language Specification (`.smp`)

> **Target audience:** Off-the-shelf AI coding agents (Claude, GPT, Gemini) + compiler implementers.
> **Design goal:** Maximum semantic density in minimum tokens, zero lifetime calculus, zero ambient authority, Rust-class CPU speed (`noalias`), CUDA/Metal/Vulkan-class GPU speed, and `<50ms` machine-repairable feedback.

---

## 1. Lexical Structure & Wire Modes

- **Encoding:** UTF-8. Extension: `.smp`.
- **Editions & Capability Manifest (`Schrimp.toml`):** Declares `edition = "2027-preview"` and `[caps] allow = [...]`; the compiler rejects any function requesting an undeclared package capability (`CAP003`).
- **Two lossless views (`schrimp fmt`):**
  - **Compact Wire Mode (`--compact`, default for AI context):** Strips comments, blank lines, and extra indentation; separates statements with `;`. Saves ~25–35% LLM tokens with zero semantic loss.
  - **Human View (`--human`):** Standard 2-space pretty-printed layout for PRs/audits.
- **Grammar class:** Strictly **LL(1)** with explicit `{}` blocks (no indentation sensitivity, no `::<T>` turbofish, no preprocessor macros, no operator overloading).
- **Keywords (strictly bounded, contextual wherever unambiguous):**
  - Core hard keywords: `mod` `use` `pub` `struct` `enum` `fn` `gpu` `let` `mut` `move` `if` `else` `match` `for` `in` `while` `ret` `break` `cont` `true` `false` `unsafe` `test` `as` `const`
  - Contextual keywords (usable as normal variable/param names outside keyword position): `out` `cap` `req` `ens` `inv` `spec` `sealed` `plugin` `interface` `supervise` `type` `trait` `impl` `extern` `comptime` `loop`
- **Automated API migration:** `@fix_inline("new_fn")` emits deterministic `MachineApplicable` edits applied by `schrimp fix --apply-safe`.
- **Comments (stripped in wire mode):** `// line` and `/* block */`.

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
Clause     := ( "req" | "ens" | "inv" ) Expr ;
TypeParams := "[" TypeParam { "," TypeParam } "]" ;
Type       := Prim | "[]" Type | "[" Type ";" Expr "]" | Path [ TypeArgs ] | Type "?" | Type "!" Type ;
Block      := "{" { Stmt } [ Expr ] "}" ;
```

---

## 2. Type System (Strict Local Reasoning)

- **Primitives:**
  - Integers (checked overflow by default; wrapping via `.wrap_add` etc.): `u8 u16 u32 u64 usize i8 i16 i32 i64 isize`
  - Floats: `f8e4` (FP8 E4M3), `f8e5` (FP8 E5M2), `f16`, `bf16`, `f32`, `f64`
  - Built-in CPU + GPU Vectors: `Vec2`, `Vec3`, `Vec4` (`vec2`/`vec3`/`vec4`, `.x/.y/.z/.w`, `dot2`/`dot3`/`dot4`, `len2`/`len3`, `norm2`/`norm3`, `cross3`, `mix_v3`, `clamp_v3`, `scale_v3`) + math stdlib (`sin_f32`, `cos_f32`, `tan_f32`, `sqrt_f32`, `pow_f32`, `exp_f32`, `log_f32`, `atan2_f32`, `fract_f32`, `smoothstep_f32`)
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

## 6. Contracts, Sealed Specs & Verification Oracles

- **Pure contracts:** `req` (precondition), `ens` (postcondition), `inv` (invariant) must be side-effect-free. Decidable linear bounds are proved statically at `Schrimp check` (eliding runtime bounds checks); general predicates run in `Schrimp test` and fuzzing.
- **Sealed specs:** `sealed spec S { ... }` locks interfaces, contracts, and capability ceilings in a human-owned file; CI/compiler reject agent edits that weaken a `sealed` spec.
- **GPU Differential & Precision Oracle:** Attach `@ref(cpu_fn)` and `@prec(acc=f32, sqnr>=24.0, ulp<=4, ftz=true)` to any `gpu fn`. `Schrimp test --gpu` auto-generates adversarial shapes (primes, `TILE±1` tails, non-contiguous strides, `±0`/`NaN`/`Inf`), runs memory/race/sync sanitizers, checks emulated bit-accurate ULP/SQNR, and shrinks failures to minimal JSON counterexamples.

---

## 7. Interop & Agent-Native CLI (ACI)

- **Native Interop & Stable Plugins:**
  - `extern "c" "header.h"` (bundled C parser, zero `libclang`), `@py_export` / `@torch_op` (`abi3` + `STABLE_TORCH_LIBRARY` + zero-copy DLPack wheel), `@rust_export` (`.h` + safe Rust wrapper), and OpenAPI/JSON-Schema client codegen.
  - `plugin interface Name { ... }` compiles to a **stable, capability-sandboxed Wasm Component (WIT)** boundary—solving Rust's unstable ABI so plugins/skills load dynamically across compiler versions.
- **App-Layer Polyglot Superpowers (Avoiding Rust's GUI/Script Friction):**
  - **Reactive UI & Graphs:** Built-in `signal[T]` (fine-grained reactivity) + `Arena[T]` generational handles (`g[id].field`) + hybrid native GPU viewport / OS WebView / `--target=wasm` output.
  - **Fluid JSON & Tensor Slicing:** Structural open records (`struct Msg{role:str,..rest}`) for shifting AI API payloads; zero-copy stride slicing (`a[1..5,::2]`) & broadcasting lowering to SIMD/GPU.
  - **Fault Isolation:** `supervise { ... }` (Elixir-style crash isolation & auto-restart for flaky cloud AI calls, codecs, and plugins) + thin register-friendly Error ABI.
  - **Working v0.4 CLI (`schrimp` / 3-letter alias `smp` — zero-dependency Rust binary):**
  - **Generics & trait bounds:** `struct Pair[A, B]`, `fn clamp_val[T: Ord + Copy](x: T, lo: T, hi: T) T` (zero turbofish, monomorphized zero-cost).
  - **Generational `Arena[T]` + `Id[T]`:** 8-byte `NonZeroU32`-generation handles (`Option[Id[T]]` niche-optimized to 8 bytes), O(1) slot reuse, permanent slot retirement on generation exhaustion, and epoch-bumped `clear()` ABA safety.
  - **Opt-in `@linear` resources:** Static exact-once consumption (`LIN001` drop leak, `LIN002` branch imbalance, `LIN003` loop consumption, `LIN004` `?` early-return guard) with `consume(move x)`.
  - **Deterministic Simulation Testing (`schrimp test <file.smp> --dst --seed=N`):** Virtualized seeded `Clock` (`.now_ms()`, `.advance_ms()`) and SplitMix64 `Rng` (`.next_u64()`, `.range_i64()`, `.next_f32()`) with reproducible replay output.
  - **Multi-file modules:** `use helper::{fn1, fn2};` resolves sibling `.smp` / `mod.smp` files with cycle detection (`MOD001`) and `pub` visibility checks (`IMP002`/`IMP003`).
  - **2D GPU compute, `@shared` workgroup tiles & NV12:** `@workgroup(16, 16)` exposes `gid_x`/`gid_y` + `lid_x`/`lid_y`; `@shared(tile, f32, 256)` lowers to WGSL `var<workgroup>` with compile-time 16 KB floor enforcement (`GPU004`); `@gpu_helper` pure functions compile identically to both CPU and WGSL.
  - `schrimp check <file.smp> [--json]` — ~1 ms NDJSON diagnostics (`OWN001–004`, `LIN001–004`, `CAP001–003`, `SPEC001–006`, `GPU001–004`, `DEP001`) + `MachineApplicable` spans.
  - `schrimp fix <file.smp> [--apply-safe] [--json]` — Zero-token deterministic repair (`OWN003` missing `mut`, `@fix_inline` call-site migration).
  - `schrimp query layout|graph|tokens <file.smp>` — Compiler-as-oracle C-ABI layout, 16-byte GPU alignment & `Vec3` padding alerts, capability graph, and BPE wire-token counts.
  - `schrimp test <file.smp> [--gpu] [--dst] [--seed=N]` — Native test runner, deterministic simulation replay, and hardware WGSL validation/differential oracle (`schrimp-gpu` over DX12/Vulkan/Metal).
  - `schrimp fmt <file.smp> [--compact|--human] [-w]` — Lossless canonical formatting.
  - `schrimp build <file.smp> --target=<native|cdylib|wasm|py|wgsl|wit|rust> [-o <dir>] [--release] [--native-cpu]` — Compiles to native executables, `lib*.{dll,dylib,so}` + `.py`, WebAssembly (`+simd128` + static bounds-check hoisting), standalone `@group(0)` WGSL compute kernels, and WebAssembly Component Model `.wit` plugin interfaces.
  - `schrimp run <file.smp> [--release]` — Compile and execute immediately.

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
