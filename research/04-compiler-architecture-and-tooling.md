# Track 4: Compiler Architecture, Backends & Agent-Native Tooling

> **Design Objective:** Achieve Rust-class CPU efficiency, CUDA-class GPU performance, sub-100ms incremental feedback loops, and deterministic, machine-introspectable compiler interfaces for AI agents—without incurring a 50-engineer compiler-infrastructure tax on day one.

---

## 1. Compiler Backend Strategies (Rust-Class CPU + CUDA-Class GPU)

Choosing a backend for a dual CPU/GPU systems language involves trading **peak hardware control** against **engineering velocity, compile latency, and API churn**. The key insight from modern GPU stacks (Triton, Mojo, CubeCL, Zig, `rustc`) is to decouple the language frontend from all target backends behind a **clean, typed, target-agnostic Mid-IR** (SSA + structured control flow + explicit address spaces and tile/warp primitives).

### Backend Strategy Comparison

| Dimension | MLIR + LLVM (`melior` / C++ API) | Direct LLVM (`inkwell`) + Cranelift Dual-Backend | Transpilation v1 (Rust + CubeCL/WGSL or C + CUDA/SPIR-V) | **Recommended: Phased Hybrid** (Transpiler v1 $\rightarrow$ Cranelift + Direct LLVM $\rightarrow$ Targeted Tile/MLIR) |
| :--- | :--- | :--- | :--- | :--- |
| **Engineering Effort** | **Very High.** Steep dialect/lowering learning curve; C++ build chain or fragile FFI wrappers. | **Moderate–High.** Cranelift is pure Rust; LLVM C API (`inkwell`) is well-documented and stable. | **Low.** Textual/AST emitters in pure Rust; leverages host `rustc`/`nvcc`/`wgpu` drivers. | **Staged.** Low initial cost; scales cleanly as language semantics stabilize. |
| **API Stability** | **Low.** Upstream MLIR dialects & C API churn frequently; requires pinning exact LLVM commits. | **High.** LLVM C API changes predictably per release; Cranelift tracks Rust/Wasmtime steadily. | **Very High.** Target source formats (CUDA C++, WGSL, SPIR-V, Rust) are backward-compatible. | **High.** Mid-IR isolates frontend from backend volatility. |
| **Compiler Footprint** | **Huge** (~200–400+ MB static LLVM+MLIR libs; slow contributor cold builds). | **Moderate** (~100–150 MB with LLVM; tiny if Cranelift-only debug toolchain). | **Tiny** (<15 MB pure Rust binary; delegates heavy toolchain to host). | Tiny in v1; optional LLVM release pack later. |
| **Compile Speed** | **Slow.** In-memory op graph construction, FFI tax (in `melior`), and multi-dialect lowering passes. | **Fast Debug / Slow Release.** Cranelift cuts debug builds 20–50% vs. LLVM; LLVM `-O3` for release. | **Fast GPU JIT / Slow CPU.** Emitting WGSL/CUDA is near-instant; downstream `rustc` adds CPU lag. | **Sub-100ms check**, fast Cranelift debug, peak LLVM release. |
| **CPU Peak Perf** | **Rust/C++ Class** (lowers to LLVM IR). | **Rust/C++ Class** (LLVM `-O3` vectorization, alias analysis, LTO). | **Rust/C++ Class** (inherited from `rustc`/Clang, minus language-specific `noalias`/layout hints if lost). | **Rust/C++ Class.** |
| **GPU Peak Perf** | **Elite for Tile/Tensor Kernels.** Progressive `linalg`/`vector`/`gpu` $\rightarrow$ `nvvm`/`rocdl`/`spirv` lowering. | **CUDA-Class for SIMT Kernels.** Direct `NVPTX`, `AMDGPU`, and `SPIR-V` LLVM targets + target intrinsics. | **Good–Very Good.** Bounded by downstream parser/driver (`nvcc`/`ptxas`, Vulkan); hard to emit bleeding-edge `wgmma`/inline PTX. | **CUDA-Class** (SIMT via NVPTX/AMDGPU; optional MLIR/custom tile pass for tensor cores). |

### Deep-Dive Engineering Trade-offs

1. **MLIR + LLVM (`melior` vs. C++ APIs):**
   - **When MLIR actually pays off:** MLIR shines when lowering *high-level structured tile/tensor abstractions* (like Triton's `TritonGPU` layout-algebra dialect or Mojo's parametric kernels) into warp-level matrix instructions (`nvgpu.mma.sync`, Hopper `wgmma`, AMD `mfma`), shared-memory swizzling, and asynchronous software pipelining.
   - **Where MLIR hurts a new language:** For general-purpose CPU code and scalar/SIMT GPU code, routing everything through MLIR adds heavy build overhead, dynamic IR runtime assertions, and severe upstream API churn. Rust bindings like [`melior`](https://github.com/mlir-rs/melior) wrap MLIR's C API with clever lifetime scoping, but every IR builder call pays an FFI boundary tax and lags upstream LLVM/MLIR changes.
   - **Rule of thumb:** Do *not* bind your entire language frontend to MLIR on day one. Only introduce MLIR (or a small, purpose-built Rust tile-layout pass) behind an isolated lowering module when automatic tensor-core tiling and cross-op kernel fusion become core requirements.

2. **Direct LLVM (`inkwell`) + Cranelift Dual-Backend:**
   - **Proven split-tier pattern:** [`rustc_codegen_cranelift`](https://github.com/rust-lang/rustc_codegen_cranelift) cuts Rust debug compile times by **20–50%** while producing `-O0` machine code comparable to or slightly faster than LLVM. Zig 0.15 validated the same architecture with its self-hosted x86_64 debug backend (~5x faster debug compiles than LLVM) while retaining LLVM for `-OReleaseFast` ([Zig 0.15.1 Release Notes](https://ziglang.org/download/0.15.1/release-notes.html)).
   - **Direct GPU emission without MLIR:** LLVM natively includes `NVPTX` (emitting PTX consumed by `ptxas`/CUDA driver), `AMDGPU` (GCN/CDNA/RDNA ISA), and `SPIR-V` backends. Using [`inkwell`](https://github.com/TheDan64/inkwell) (or LLVM C API directly), a compiler can emit SIMT kernels with explicit address spaces (`addrspace(1)` global, `addrspace(3)` shared) and hardware intrinsics (`@llvm.nvvm.mma.sync`, `@llvm.amdgpu.mfma`) at a fraction of MLIR's maintenance cost.

3. **Transpilation v1 (Rust + CubeCL/WGSL or C + CUDA/SPIR-V):**
   - [`CubeCL`](https://github.com/tracel-ai/cubecl) demonstrates how far pure-Rust structured IR + textual/bytecode emitters (CUDA C++, HIP, WGSL, SPIR-V) can go: tiny dependency footprint, readable generated code for debugging, and rapid multi-vendor portability across NVIDIA, AMD, Metal, and WebGPU.
   - **Ceiling:** Transpiling CPU code to Rust introduces double-compilation latency (violating sub-100ms iteration if you wait on `rustc`), and source-level GPU emitters lose fine-grained control over register allocation, warp-uniform metadata, and cutting-edge PTX/SASS intrinsics.
   - **Best use:** Ideal for **Milestone 1 (Months 1–6)** to validate language ergonomics, ownership rules, and GPU semantics immediately—*provided* the emitter lowers from your own Mid-IR so native Cranelift/LLVM backends plug in cleanly in Milestone 2 without changing frontend semantics.

### Recommended 3-Phase Backend Roadmap & Mid-IR Contract

To prevent backend rewrites from destabilizing the language, design a **Typed Structured Mid-IR** from day one with four non-negotiable properties: (1) **SSA values with structured control flow** (`if`/`loop`/`switch` regions—required for valid WGSL/SPIR-V and clean GPU reconvergence), (2) **explicit memory address spaces** (`local`, `shared`, `global`, `constant`), (3) **first-class aliasing/exclusivity metadata** (maps directly to LLVM `noalias` and Rust-class CPU optimization), and (4) **explicit warp/tile intrinsic ops** decoupled from vendor assembly.

- **Phase 1 (Bootstrap & Semantic Validation):** Mid-IR $\rightarrow$ clean **Rust/C** (CPU) + **CUDA C++ / WGSL / SPIR-V** (GPU, CubeCL-style). Delivers immediate multi-vendor GPU execution and human-auditable output with <5 engineers.
- **Phase 2 (Production Native Dual-Backend):** Replace CPU transpilation with **Cranelift** (debug/test builds) + **Direct LLVM via `inkwell`/C API** (release CPU `-O3` + GPU `NVPTX`/`AMDGPU`/`SPIR-V` targets). Eliminates double-compilation latency and unlocks Rust-class CPU and SIMT CUDA-class GPU codegen.
- **Phase 3 (Optional Tensor-Core / Fusion Engine):** Add a self-contained **Tile Layout & Pipelining Pass** (either a pure-Rust layout algebra modeled on Triton or an isolated MLIR `gpu`/`nvgpu`/`amdgpu` lowering module) strictly for `@tile` / tensor-core kernels—never coupling the core language frontend to MLIR churn.

---

## 2. Sub-100ms Incremental Compilation Architectures

AI coding agents iterate in tight edit-check-fix loops; a 4-second compile wait multiplied across 30 agent turns destroys throughput and latency. Achieving **sub-100ms incremental checks** (and sub-200ms incremental test binaries) requires co-designing the **compiler architecture** and **language semantics**.

### Comparative Architecture Analysis

| Architecture | Core Mechanism | Invalidation Firewall | Strengths | Key Bottlenecks / Risks |
| :--- | :--- | :--- | :--- | :--- |
| **Query-Based** ([`salsa`](https://github.com/salsa-rs/salsa) / `rust-analyzer` / `rustc`) | Pull-based memoized query DAG; **Red-Green algorithm** (`try_mark_green`) + **Durability tiers**. | Fingerprint equality: if a modified body leaves a signature unchanged, downstream nodes turn *green* and skip re-execution. Durability skips stdlib DAG walks on workspace edits. | Ideal for IDE/agent queries (compute only what is asked); naturally supports LSP + CLI over one DB. | Requires careful query granularity; Rust's heavy macros & trait coherence still limit `rustc` speed. |
| **Zig Incremental Pipeline** (`ZIR` $\rightarrow$ `InternPool` $\rightarrow$ `AIR`) | Per-file context-free `ZIR` (content-addressed disk cache); canonical `InternPool`; lazy per-decl `AIR` + `Zcu` dep graph; `MappedFile` incremental linker. | Canonicalized type/value handles in `InternPool` prevent cascading rebuilds; atom-level linker patches modified functions in-place into the binary. | ~50ms incremental *full binary* rebuilds (`zig build --watch -fincremental`); eliminates system-linker bottleneck. | Writing & maintaining self-hosted codegen + linkers across ELF/Mach-O/COFF is high effort; arbitrary `comptime` complicates IDE inference. |
| **MoonBit Architecture** | OCaml compiler core + Rust `moon` CLI; strict package boundaries; fault-tolerant parser/checker; shared compiler/LSP core. | Flat explicit top-level signatures + strict package isolation allow embarrassingly parallel module checks. | Sub-second workspace builds; fault-tolerant checking returns all diagnostics in one pass for agents; zero drift between IDE and compiler. | Managed ARC memory model avoids borrow-checking latency (our language must keep borrow checking strictly function-local!). |

### Recommended Sub-100ms Incremental Stack & Latency Budget

Rather than duplicating Zig's massive investment in custom multi-OS assemblers and linkers, combine the highest-leverage pieces of all three architectures: **Salsa** (demand-driven Red-Green + Durability query engine) + **Zig-style content-addressed File-IR & `InternPool`** + **MoonBit-style fault-tolerant single-pass checking** + **Cranelift + parallel fast linking (`lld`/`mold`/incremental thin archives)**:

| Incremental Edit Stage (1 modified function body) | Mechanism | Target Latency |
| :--- | :--- | :--- |
| 1. Lex + Fault-Tolerant Parse $\rightarrow$ File-IR | Per-file context-free parse (content-hashed cache for unchanged files) | **2–8 ms** |
| 2. Red-Green Verification + `InternPool` Lookup | Signature fingerprint unchanged $\rightarrow$ callers marked *green*; high-durability deps skipped | **3–10 ms** |
| 3. Local Type, Ownership & Pure `comptime` Check | Re-runs strictly on the dirty function / invalidated declaration graph | **5–20 ms** |
| **Total `lang check --json` (Agent Inner Loop)** | **Full diagnostics + `MachineApplicable` patches (no codegen)** | **10–38 ms** |
| 4. Per-Function Debug Codegen + Fast Link | Cranelift compiles only dirty function unit; thin incremental link / JIT test harness | **40–90 ms** |
| **Total Incremental Test Execution (`lang test`)** | **End-to-end edit-to-test feedback** | **50–130 ms** |

### Language Design Constraints Required for Sub-100ms Incrementalism

As Aleksey Kladov (`matklad`) documented in [*Three Architectures for a Responsive IDE*](https://rust-analyzer.github.io/blog/2020/07/20/three-architectures-for-responsive-ide.html), fast incremental tooling cannot be bolted onto a globally coupled language. Our language **must** enforce six structural constraints from day one:

1. **Explicit Top-Level & Module-Boundary Signatures (Local-Only Type Inference):** All function parameters, return types, struct fields, and `pub` item signatures must carry explicit types. This acts as a hard **Red-Green firewall**: editing a function body never forces re-type-checking callers or downstream modules.
2. **File-Independent Parsing & Order-Independent Top-Level Resolution:** Every file must parse into a context-free, content-cacheable syntax/IR tree (like Zig's `ZIR`) without reading other files—no C `#include` text pasting, no ambient operator-precedence mutations, and no order-dependent macro side effects.
3. **Local Coherence & Strict Orphan Rules:** Require that every trait/interface `impl` reside in either the defining module/package of the trait or the type. This eliminates global transitive dependency scans during method/trait resolution and makes name resolution strictly local and parallelizable.
4. **Function-Local Ownership & Borrow Checking:** Keep lifetime/ownership verification intra-procedural (checked strictly against explicit function signatures), never inter-procedural global escape analysis. Editing a function body only re-runs ownership checking on that single function.
5. **Tame Monomorphization & Compilation-Unit Granularity:** Rust's #1 compile-time bottleneck is crate-level monomorphization producing massive duplicated LLVM IR. Mitigate this via: (a) **per-function / per-declaration codegen units** (like Zig's `AIR`), (b) **lazy specialization** (compile only reachable instantiations), and (c) optional **polymorphic/boxed or shape-erased codegen in Debug mode** with full monomorphization reserved for Release & GPU kernels.
6. **Fault-Tolerant Parsing & Checking:** Represent syntax/type errors as first-class `Error` AST/IR nodes so the compiler continues analyzing the entire file in one pass. AI agents should receive *all* independent errors in a single sub-100ms check rather than playing sequential "whack-a-mole."

---

## 3. Agent-Native Compiler Interface

Treat AI agents as **first-class consumers** alongside human developers. Ship a **single persistent compiler daemon** (backed by a Salsa-style query DB + `InternPool`) powering three thin frontends: the build CLI, the LSP server, and a **JSON-first Semantic Query CLI**. This guarantees zero semantic drift between what the IDE shows, what the agent queries, and what the compiler builds.

### Structured JSON Diagnostics & Deterministic Autofixes

Adopt and extend Rust's proven [`--error-format=json`](https://doc.rust-lang.org/rustc/json.html) architecture:
- **Strict NDJSON Schema:** Every diagnostic emits a stable machine-readable object with `error_code` (e.g., `E0412`, `GPU007`), `severity`, byte-exact `primary_span` + labeled `secondary_spans` (e.g., move origin, conflicting borrow, or warp-divergence branch), structured `context` (actual vs. expected types/layouts), and `suggestions[]`.
- **Confidence-Graded `applicability`:** Mirror Rust's `Applicability` enum (`MachineApplicable`, `MaybeIncorrect`, `HasPlaceholders`, `Unspecified`). Every `MachineApplicable` suggestion must carry exact byte ranges (`byte_start..byte_end`) and replacement strings guaranteed to be syntax-valid and semantics-preserving.
- **Zero-Token Mechanical Repair (`lang fix --apply-safe --json`):** Provide a built-in `rustfix`-equivalent pass. Agents run `check --json` $\rightarrow$ automatically apply all `MachineApplicable` patches mechanically $\rightarrow$ reserve LLM reasoning tokens strictly for semantic, algorithmic, or architectural diagnostics.

```json
{
  "code": "OWN014", "severity": "error", "message": "cannot mutably alias `buf` while immutable view `slice` is live",
  "primary_span": { "file": "src/gemm.lg", "byte_start": 412, "byte_end": 429, "label": "mutable borrow occurs here" },
  "secondary_spans": [
    { "file": "src/gemm.lg", "byte_start": 350, "byte_end": 374, "label": "immutable view `slice` created here" },
    { "file": "src/gemm.lg", "byte_start": 460, "byte_end": 465, "label": "`slice` last used here" }
  ],
  "suggestions": [{
    "message": "split `buf` into disjoint mutable/immutable ranges via `split_at_mut`",
    "applicability": "MaybeIncorrect",
    "edits": [{ "file": "src/gemm.lg", "byte_start": 340, "byte_end": 375, "replacement": "let (slice, rest) = buf.split_at_mut(mid);" }]
  }]
}
```

### Semantic Query CLI Specification (Compiler-as-Oracle)

Inspired by MoonBit's [`moon ide`](https://docs.moonbitlang.com/en/latest/toolchain/moonide/index.html) agent subcommands, `rustc -Zprint-type-sizes`, and NVIDIA's `ptxas --ptxas-options=-v`, expose compiler internals as fast, token-efficient CLI queries that eliminate fragile `grep` heuristics:

| Command (all support `--json`) | Compiler Data Returned | Agent Workflow Payoff |
| :--- | :--- | :--- |
| `lang check [--watch]` | Fault-tolerant diagnostics, error codes, multi-spans, `MachineApplicable` patches. | Sub-100ms full-file validation & deterministic mechanical autofix. |
| `lang query type <file:line:col>` | Resolved type, instantiated generic args, active trait impls, mutability/address space. | Eliminates guessing inferred types or implicit conversions. |
| `lang query layout <Type>` | Exact `size`, `align`, field byte offsets, padding holes, ABI/GPU alignment compatibility (e.g., 16-byte vector load / AoS vs. SoA warnings). | Enables agents to fix cache-line waste, FFI mismatches, and coalesced GPU access without runtime trial-and-error. |
| `lang query ownership <fn>` | Per-binding move/borrow/drop timeline, conflict spans, aliasing proof (`noalias` eligibility). | Turns opaque borrow-checker failures into structured dataflow graphs an LLM can reason over deterministically. |
| `lang query gpu-budget <kernel> --target=<arch>` | Static register count/thread, stack frame & spill bytes, static/dynamic shared memory, theoretical SM/CU occupancy, warp-divergence & shared-mem bank-conflict warnings (ingesting `ptxas -v`/NVRTC or LLVM AMDGPU remarks). | Lets agents optimize kernel occupancy and catch register spills (`spill > 0`) statically before running expensive GPU benchmarks. |
| `lang query graph <symbol\|pkg>` | File/package outlines, `peek-def`, workspace-wide `find-references`, callers/callees, semantic `rename` patch output. | Replaces blind text search and fragile regex edits with compiler-verified navigation and refactoring. |
| `lang eval --comptime <expr>` | Deterministic evaluation of compile-time expressions, tile shapes, and static assertions. | Lets agents verify compile-time shape math and constants interactively. |

### Typed `comptime` (Zig/Mojo-Style) vs. Opaque Rust `proc-macros`

Procedural macros are one of Rust's largest liabilities for both compile speed and AI/IDE tooling. Our language should choose **typed, pure, sandboxed `comptime`** plus a small set of **declarative structured derives/attributes** instead of arbitrary token-stream macros:

| Property | Rust `proc-macros` (`TokenStream` $\rightarrow$ `TokenStream`) | **Recommended: Typed, Pure `comptime` (Zig/Mojo-style)** |
| :--- | :--- | :--- |
| **Execution Model** | Compiled as separate host `cdylib` crates before dependent crates can even parse/check; blocks build graph parallelism. | Interpreted/JITed directly inside the compiler's semantic phase using the same language; zero separate binary compilation. |
| **Data & Hygiene** | Untyped raw token streams; zero visibility into types, sizes, layouts, or traits; fragile `syn`/`quote` boilerplate. | Operates on **first-class typed values, shapes, and static reflection metadata** (`@type_info`, field lists, alignments); hygienic by construction. |
| **Incremental Caching** | Opaque side effects (can read env/disk/network) break build determinism and caching. | **Pure & sandboxed** (no ambient I/O): inputs and outputs intern cleanly into the Salsa/`InternPool` dependency graph for exact Red-Green caching. |
| **GPU & Numeric Ergonomics** | Awkward DSL parsing (e.g., `#[cube]` macro hacks); poor diagnostics inside generated tokens. | Native compile-time loop unrolling, tile-size specialization, tensor-shape verification, and target-conditional codegen (like Mojo `@parameter` / Zig `comptime`). |
| **Agent & IDE Introspectability** | Black box (`cargo expand` required); errors point into alien generated code. | First-class introspection via `lang query layout` and `lang eval --comptime`; constrained by explicit trait/type bounds so errors localize cleanly at call sites (avoiding Zig's unconstrained duck-typing error cascades). |

**Critical `comptime` Guardrail (Avoiding Zig's IDE Pitfall):** Unrestricted Zig-style `comptime` allows duck-typed generic bodies where errors only surface deep inside library internals upon instantiation, forcing the IDE to evaluate arbitrary code to offer completions. Require **trait/concept-bounded generic parameters** (Mojo/Rust-style) on `comptime` functions and prohibit ambient filesystem/network I/O. This gives agents compile-time metaprogramming power (parametric tile dimensions, static layout reflection, zero-boilerplate serialization derives) while preserving **exact Red-Green caching** and **call-site diagnostics**.

---

## 4. Recommended End-to-End Compiler Blueprint

```text
Source Files ──► Parallel Fault-Tolerant Parser ──► Context-Free File IR (cached, ZIR-like)
                                                           │
                    ┌──────────────────────────────────────┘
                    ▼
   ┌───────────────────────────────────────────────────────────────┐
   │  Persistent Query Daemon (Salsa Red-Green + InternPool)       │
   │  • Local Type & Ownership Check   • Sandboxed Typed comptime  │
   │  • Shared Core for: CLI | LSP | `lang query *` | JSON Fixes   │
   └───────────────────────────────┬───────────────────────────────┘
                                   ▼
         Typed Mid-IR (SSA + Structured CFG + Address Spaces + Tile Ops)
           ├──► [v1 Fast Track]  Clean Rust / CUDA C++ / WGSL Transpiler
           ├──► [Debug CPU]      Cranelift (pure Rust, fast codegen) + Fast Linker
           ├──► [Release CPU]    LLVM (`-O3`, LTO, SIMD, `noalias`)
           └──► [Release GPU]    LLVM `NVPTX` / `AMDGPU` / `SPIR-V` (+ optional Tile/MLIR pass)
                                   └──► Static `ptxas`/LLVM remarks ──► `lang query gpu-budget`
```

### Verified References
- **MLIR & Rust Bindings:** Melior (Rust MLIR C API bindings) — [github.com/mlir-rs/melior](https://github.com/mlir-rs/melior)
- **LLVM & Cranelift Dual-Backend:** `rustc_codegen_cranelift` — [github.com/rust-lang/rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift); Inkwell (LLVM Rust bindings) — [github.com/TheDan64/inkwell](https://github.com/TheDan64/inkwell)
- **GPU Transpilation Architecture:** CubeCL (Rust multi-backend GPU IR & emitters) — [github.com/tracel-ai/cubecl](https://github.com/tracel-ai/cubecl)
- **Incremental Query Systems:** Salsa incremental framework — [github.com/salsa-rs/salsa](https://github.com/salsa-rs/salsa); Aleksey Kladov (`matklad`), *Three Architectures for a Responsive IDE* — [rust-analyzer.github.io/blog/2020/07/20/three-architectures-for-responsive-ide.html](https://rust-analyzer.github.io/blog/2020/07/20/three-architectures-for-responsive-ide.html)
- **Zig Incremental & Self-Hosted Backends:** Zig 0.15.1 Release Notes (x86_64 backend & incremental compilation) — [ziglang.org/download/0.15.1/release-notes.html](https://ziglang.org/download/0.15.1/release-notes.html)
- **Agent-Native Tooling & Structured Diagnostics:** MoonBit Agent IDE (`moon ide`) — [docs.moonbitlang.com/en/latest/toolchain/moonide/index.html](https://docs.moonbitlang.com/en/latest/toolchain/moonide/index.html); Rustc JSON Diagnostics & Applicability — [doc.rust-lang.org/rustc/json.html](https://doc.rust-lang.org/rustc/json.html)
