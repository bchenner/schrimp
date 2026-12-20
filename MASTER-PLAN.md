# Master Research Synthesis & Language Planning Blueprint

> **Mission:** Design an **AI-agent-native, Rust-class CPU + CUDA-class GPU programming language** that doesn't just chase raw FLOPs—it eliminates the systemic failures of existing languages: ambient authority, spec–code drift, non-local context explosion, flaky debugging, borrow-checker/async friction, GPU race hazards, build/environment hell, and polyglot boundary tax.

---

## 1. The Unclaimed White Space (Late 2026 Landscape)

Across all 8 research tracks, one finding stands out sharply: modern languages are fractured into **three disconnected islands—nobody occupies the intersection**:

| Island | Exemplars | What They Solved | What They Missing / Why They Don't Solve Our Goal |
| :--- | :--- | :--- | :--- |
| **AI-Native / Agent-First** | MoonBit, Gleam, AILANG, Sigil, X07 | Fast incremental checks, strict types/effects, agent CLIs (`moon ide`), SMT contracts | Garbage-collected or CPU-only; **zero bare-metal/Tensor-Core GPU story**; some suffer alien-syntax penalties or non-OSI licenses. |
| **High-Perf GPU & AI Compute** | Mojo, Triton, CubeCL, Slang, Julia/Reactant | High accelerator throughput, algebraic layouts, MLIR/PTX lowering | Heavy lifetime/C++/Python baggage, slow JIT/TTFX or compile times, fragmented debugging, **no capability security, DST, or agent-native ACI**. |
| **Next-Gen Clean Systems** | Hylo, Zig, Roc, Austral | Zero-lifetime MVS safety, ~35ms incremental builds, explicit `Io`/capability handles | **No unified GPU kernel/Tensor-Core model**, no built-in GPU numerical/race verification oracles, no LLM decoding/RL co-design. |

**Our Thesis:** By co-designing **seven orthogonal primitives** from day one, a single open-source (**Apache 2.0 / MIT**) language can bridge all three islands without becoming a bloated C++-style kitchen sink.

---

## 2. Prioritized Root-Cause Problems We Are Solving (Beyond Speed)

Every feature in the language must justify itself by eliminating a **measured failure mode** from Tracks 1 and 8:

| Priority | Systemic Problem in Existing Languages | Empirical Evidence (Tracks 1 & 8) | Our Language-Level Fix |
| :---: | :--- | :--- | :--- |
| **P0** | **Ambient Authority & Unsandboxed Agent/Supply-Chain Execution** | Self-propagating npm worms (*Shai-Hulud*); >85% of malicious PyPI payloads steal SSH keys/tokens; autonomous agents run untrusted code under prompt-injection risk. | **Zero ambient I/O/net/env in stdlib.** Explicit capability-typed effects (`using io: Io`, `fs: Fs`, `net: Net`) + compiler-enforced package capability manifests. |
| **P0** | **Spec–Code–Test Drift, Silent Correctness Illusions & Reward Hacking** | *VulBench-CPP*: AI C++ passing tests has ~2× runtime UB. *METR (2025)*: 30%+ agent reward hacking (test tampering, stale-buffer no-ops, async timer leaks). *KernelBench*: high compile rate masks silent OOB, race, and FP8 drift bugs. | **First-class pure contracts** (`requires`/`ensures`/`invariant`) + **sealed human-owned spec modules** + **4-tier automated oracle** (shapes/refinements → PBT → GPU diff+sanitizers+ULP/SQNR → push-button BMC/Faial). |
| **P1** | **Rust's Lifetime / Async Wall & the "Clone Tax"** | Rust leads SWE-bench Multilingual (58.1% vs 28.6% C/C++), yet single-shot borrow fixes score <10%, trait/async/`Pin`/`Send` cascades derail loops, and agents spam `.clone()` / `Arc<Mutex<T>>` / `unsafe` to appease `rustc`. | **Mutable Value Semantics (Hylo/Swift)** + second-class lexical borrows + explicit parameter conventions (`read`/`mut`/`move`/`out`) + scoped arenas + linear handles. **Full LLVM `noalias` / PTX `__restrict__` with zero `'a` lifetimes and zero `Pin`.** |
| **P1** | **Non-Local Reasoning & Cross-File Context Explosion** | *Multi-SWE-bench* & `arXiv:2509.13941`: agent success collapses to 11–25% on multi-file fixes (only 6/497 Agentless fixes touched >1 file). C++ macros/ADL, Python monkey-patching, and Rust proc-macros blind agents. | **Strictly local semantics:** mandatory top-level signatures, explicit imports (no wildcards), strict trait coherence, no macros/ADL/implicit casts/inheritance, **sandboxed trait-bounded typed `comptime`**. |
| **P1** | **GPU Microarchitecture Cliffs, Latent Races & Debug Opacity** | Frontier models score <20% `fast_1` one-shot on KernelBench and ~23% on TritonBench; kernels pass single-card tests while violating PTX memory models, barrier uniformity, or hitting 32-way bank conflicts. | **3-tier layered GPU model** (Safe Tile/View + algebraic swizzles → explicit `Plane`/warp → quarantined `unsafe` SIMT) + **O(N) WGSL uniformity & Descend disjoint Views** + **deterministic CPU GPU simulator**. |
| **P1** | **Nondeterministic Concurrency & Unreproducible Heisenbugs** | Distributed races and delayed async GPU faults (`cudaErrorIllegalAddress`) destroy debugging and cause agents to falsely pass on flaky retries. | Routing `Io`/`Clock`/`Rng`/`Gpu` through capabilities enables a **built-in single-threaded Deterministic Simulation Testing (DST)** runtime (FoundationDB/TigerBeetle pattern) with single-seed replay. |
| **P2** | **Non-Hermetic Builds, Slow Loops & Environment Hell** | CMake/pip/CUDA driver mismatches and Rust monomorphization compile lags throttle agent loops; Nix MSR 2025 study (709k pkgs) proves >99% rebuildability with content-addressed builds. | **Single hermetic, content-addressed CLI** (zero install scripts) + **Salsa Red-Green / `InternPool` persistent daemon** hitting **<50ms `check --json`** and **~50–130ms Cranelift incremental tests**. |
| **P2** | **Polyglot Glue Tax & Zero-Pretraining Gravity** | Cross-language seams drive disproportionate memory/schema bugs (FSE 2025, FFIChecker); unseen alien syntax suffers up to a 19% fidelity drop (*Syntax Without Semantics*, COLM 2026). | **Familiar Rust/TS braced syntax (`{}`) + canonical `lang fmt`**, bundled C header ingestion (Aro/Zig), one-command `abi3` + `STABLE_TORCH_LIBRARY` + DLPack Python wheels, safe auto-generated Rust wrappers, and compiler-enforced SemVer + `fix inline`. |

---

## 3. Unified Architecture: Seven Orthogonal Pillars

### Pillar 1: Memory & Concurrency — Zero Lifetimes, Zero Coloring, Full `noalias`
*(Synthesized from [Track 2](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/02-memory-ownership-and-concurrency.md) & [Track 8](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/08-structural-problems-of-existing-languages.md))*
- **Mutable Value Semantics (MVS):** Four explicit parameter conventions (`read`, `mut`, `move`, `out`) + subscript projections (`grid[i, j]`). Enforces exclusivity at call/statement boundaries → lowers straight to **LLVM `noalias` + PTX `__restrict__` (`LD.E.128`)** with **zero `'a` lifetime annotations** in structs. Copying large buffers requires explicit `copy(x)` (banning silent clone cliffs).
- **Second-Class Lexical Views (`Span`/`View`) + First-Class Scoped Arenas (`Arena<T>`, `Id<T>`):** Views cannot escape lexical scopes or cross suspension points (**eliminates `Pin`/`Unpin` entirely**). Cyclic graphs/trees/ECS live in flat typed arenas with $O(1)$ bulk teardown and 1:1 GPU buffer compatibility.
- **Opt-In Linear (`must_consume`) Handles:** Regular values are affine (RAII `drop`). Critical handles—concurrency scopes, GPU fences, DMA transfers, and capability tokens—are **linear** (cannot be forgotten/leaked), solving Rust's Scoped Task Trilemma so concurrent tasks borrow stack data safely without `'static` or `Arc<Mutex<T>>`.
- **Capability-Passed Structured Concurrency + Unified Task Graphs:** No `async`/`sync` coloring and no viral `Send`/`Sync` (MVS move isolation guarantees race-free transfer by construction). Capabilities (`using io: Io`, `cpu: CpuPool`, `gpu: GpuStream`) specialize at zero cost to `io_uring`, OS threads, work-stealing CPU pools, or **built-in single-threaded DST**. Cross-device pipelines use **P2300/`nvexec`-style zero-alloc lazy DAGs** that lower directly into **CUDA Graphs / Metal 4 command buffers**.

### Pillar 2: 3-Tier Progressive GPU Model + Compile-Time Safety
*(Synthesized from [Track 3](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/03-gpu-programming-and-compilation.md))*
- **Tier 1 (Default — Safe Tile/View):** Composable **CuTe/Mojo-style algebraic layouts & swizzles** (shared-memory bank-conflict-free by construction) + declarative `pipeline(stages = N)` + compiler-managed coalescing and Tensor Core lowering (`WGMMA` / `tcgen05` / `MFMA` / `MTLTensor`). Covers ~90% of kernels at 95–100% roofline.
- **Tier 2 (`Plane` / Warp):** Explicit subgroup collectives (`ballot`, `shuffle`, warp specialization) for irregular/sparse workloads (MoE routing, SpMV, graph BFS, ray tracing).
- **Tier 3 (`unsafe` SIMT):** Quarantined raw thread IDs, `mbarrier`, TMA, inline PTX/AMDGPU intrinsics—audited by opt-in SMT verification.
- **O(N) Mandatory Static GPU Checks (v1):** **WGSL uniformity analysis** (eliminates barrier divergence deadlocks), **Descend-style disjoint `View` borrow checking** (eliminates data races in safe kernels without an SMT solver), residency-typed buffers (`Host`/`Device`/`Unified`/`Symmetric`), and affine bounds/coalescing checks.
- **Mandatory Deterministic CPU GPU-Simulator:** Execute any GPU kernel on CPU under `lang test` with bounds, race, barrier, and NaN instrumentation—enabling GPU kernel iteration in GPU-less CI and coding sandboxes.

### Pillar 3: 4-Tier Automated Correctness Oracle + Sealed Specs
*(Synthesized from [Track 5](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/05-verification-and-oracles.md) & [Track 8](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/08-structural-problems-of-existing-languages.md))*
- **Tier 0 (`lang check`, `<50ms`):** MVS + parametric tensor shapes/layouts (`Tensor<f16, [M, K], RowMajor>`) + Dex-style bounded indices (`Index<M>`) + Flux-style decidable linear refinements + WGSL uniformity + Descend Views + default checked int overflow. **Zero proof burden.**
- **Tier 1 (`lang test`, `1–5s`):** Pure `requires`/`ensures`/`invariant` contracts + in-tree shrinking property-based & coverage-guided fuzzing + adversarial shape generators (primes, `TILE±1` tails, non-contiguous strides, `±0`/`NaN`/`Inf`) + CPU DST simulator.
- **Tier 2 (`lang test --gpu`, `5–30s`):** First-class `@reference` CPU-vs-GPU differential oracle + sanitizers (`memcheck`/`racecheck`/`synccheck`/`initcheck`) + **format-aware emulated ULP / SQNR (dB) / NaN-trap diagnostics** (emulating exact FP16/BF16/FP8 accumulation quirks like Hopper WGMMA's 14-bit mantissa truncation—never naive `allclose`) + anti-cheat sync/determinism enforcement.
- **Tier 3 (`lang verify`, CI/opt-in):** Push-button **Faial** compositional static GPU DRF + **Kani-style BMC** reusing Tier 1 harnesses (Bolero T-shaped pattern). *Deductive theorem provers (Verus/Dafny/Lean) remain strictly opt-in outside the core agent loop.*
- **Sealed Spec Modules:** Human-authored interfaces, capability ceilings, and `@reference` specs can be marked `sealed` so autonomous agents cannot weaken tests or contracts to turn CI green.

### Pillar 4: Phased Hybrid Compiler & Sub-50ms Agent-Native ACI
*(Synthesized from [Track 4](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/04-compiler-architecture-and-tooling.md) & [Track 3](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/03-gpu-programming-and-compilation.md))*
- **Clean Insulation Behind Our Own Typed Structured Mid-IR:** SSA + structured control flow (`if`/`loop`/`switch` for GPU reconvergence) + explicit address spaces + `noalias` exclusivity + tile/warp ops. **Never bind the frontend directly to upstream C++ MLIR churn.**
- **Incremental Query Daemon (`Salsa` Red-Green + Durability + Zig `InternPool` + MoonBit Fault-Tolerant Parser):**
  - Target: **10–38 ms** `lang check --json`; **50–130 ms** Cranelift incremental `lang test`.
  - Enabled by 6 hard rules: explicit boundary types, context-free per-file parsing, local trait coherence, function-local MVS checking, lazy per-decl codegen units, and **sandboxed trait-bounded typed `comptime`** (no opaque `proc-macros`).
- **One Persistent Daemon Powering CLI + LSP + Semantic Query ACI:**
  - NDJSON diagnostics with multi-span provenance + `MachineApplicable` patches (`lang fix --apply-safe --json` for zero-token mechanical repair).
  - Oracle queries: `lang query type | layout | ownership | gpu-budget | graph | eval --comptime` (including static register count, spill bytes, shared-mem usage, occupancy, and bank-conflict warnings).
- **3-Phase Backend Graduation:**
  1. **v1 (Bootstrap):** Mid-IR → clean **Rust/C** (CPU) + **Direct NVVM/PTX** (NVIDIA) + **SPIR-V/Naga** (Vulkan/Metal/DX12/WebGPU) + **Deterministic CPU GPU Simulator**.
  2. **v2 (Native Production):** **Cranelift** (fast debug CPU) + **Direct LLVM (`inkwell`/C API)** (`-O3` CPU + `NVPTX`/`AMDGPU`/`SPIR-V` GPU).
  3. **v3 (Datacenter Scale-Out):** Isolated **MLIR lowering bridge** (`nvgpu`/CUDA Tile IR, `amdgpu`/`rocdl`, Metal 4 `MTLTensor` MSL) for advanced tile fusion + `SymmetricBuf<T>` over **NVSHMEM / NCCL Device APIs**.

### Pillar 5: Familiar Braced Syntax, Constrained Decoding & RL Co-Design
*(Synthesized from [Track 6](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/06-pretraining-gravity-syntax-and-interop.md))*
- **Spend novelty strictly on semantics:** Stay in the **Rust/TypeScript lexical family** (`fn`, `let`, `mut`, `struct`, `enum`, `match`, `gpu fn`, `{}`) to capture syntax-similarity transfer and avoid the ~19% unseen-syntax fidelity cliff. Ban sigil soup (`::<`, `'a`, custom operators).
- **Braces (`{}`) + Canonical `lang fmt` + Compact Wire Mode:** Braces maximize search/replace edit accuracy, support LL(1)/LR(1) CFG decoding without stateful `INDENT`/`DEDENT` stacks, and allow a **lossless compact wire mode** saving **~24.5% input tokens** in LLM context windows while auto-formatting cleanly for humans.
- **Constrained Decoding Hooks (Code Spans Only):** Ship an official grammar + prefix type-checker hook for **XGrammar 2 / LLGuidance** (<6% overhead) and **Type-Constrained Decoding** (>50% fewer compile errors, +37% repair `pass@1`), keeping reasoning/CoT unconstrained.
- **3-Tier Pretraining-Gravity Kit:** (1) `<4k-token SPEC.md` + `lang doc` CLI on Day 0; (2) **MultiPL-T** compiler+test-filtered translation corpus; (3) sub-50ms compiler/profiler reward harness for **Multi-Turn RLVR (GRPO, Kevin-32B style)** on open 7B–32B models.

### Pillar 6: Zero-Friction Interop & Hermetic Evolution
*(Synthesized from [Track 6](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/06-pretraining-gravity-syntax-and-interop.md) & [Track 8](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/08-structural-problems-of-existing-languages.md))*
- **C / CUDA / Vendor Libraries:** Bundled lightweight C header parser (Zig + Aro model, zero `libclang`) + native `extern struct` layout equivalence → day-one zero-cost FFI to POSIX, **cuBLAS, cuDNN, NCCL, Vulkan, ROCm**.
- **Python / PyTorch:** Compiler-native `@py_export` and `@torch_op` emitting a single wheel combining **Python `abi3` + `STABLE_TORCH_LIBRARY` + $O(1)$ zero-copy DLPack** + `.pyi` stubs (`lang build --python`).
- **Rust Interop:** Auto-emit `.h` + safe zero-copy Rust wrapper crate (Diplomat/UniFFI pattern) + WIT-inspired ownership-checked FFI contracts.
- **Hermetic Tooling & Safe Evolution:** Single static CLI (`check`, `build`, `test`, `verify`, `fmt`, `fix`, `doc`, `query`, `bench`), content-addressed lockfiles with **zero install scripts**, canonical plain text (Git-native) backed by a content-addressed semantic index, **compiler-enforced SemVer** (Elm), and declarative **`fix inline` API migrations** (Go 1.26).

### Pillar 7: Conceptual Taste (What It Looks Like in ~25 Lines)

```rust
// Sealed spec boundary: agents implement against this, cannot weaken contracts or capabilities
sealed spec matmul_spec {
    gpu fn matmul_fp8<const M: usize, const N: usize, const K: usize>(
        a: View<f8e4m3, [M, K], RowMajor>,
        b: View<f8e4m3, [K, N], ColMajor>,
        mut out: View<bf16, [M, N], RowMajor>,
    ) requires K % 128 == 0 && !a.has_nan() && !b.has_nan()
      ensures  !out.has_nan()
      @reference(matmul_cpu_ref)
      @precision(accum = f32, min_sqnr_db = 16.0, max_ulp = 8, ftz = true)
}

// Host orchestration: zero 'a lifetimes, zero async coloring, zero ambient authority, zero-alloc GPU graph
fn run_step(using io: Io, using cpu: CpuPool, using gpu: GpuStream, mut w: Buffer<f8e4m3, Device, [K, N]>) !f32 {
    let raw  = io.read_file("batch.bin")?                     // Explicit Io capability -> swappable with DST simulator
    let prep = cpu.parallel_map(read raw, quantize_f8)        // Work-stealing CPU pool; MVS guarantees race-freedom
    let loss = gpu.capture_graph(|g| {                        // Lowers directly to CUDA Graph / Metal 4 cmd buffer
        let d_x = g.upload(move prep)                         // Ownership transfer: eliminates async host-device race
        let mut d_out = g.alloc_tmp<bf16, [M, N]>()
        g.launch(matmul_fp8, read d_x, read w, mut d_out)     // Compiles with PTX __restrict__ + swizzled SharedTile
        g.download_scalar(read d_out)
    }).join()                                                 // Linear fence: guaranteed completion, zero 'static needed
    return loss
}
```

---

## 4. Scientific Evaluation Plan: Execution-Verified Language Arena (EVLA)

*(Full specification in [Track 1](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/01-agent-failure-modes-and-benchmarks.md))*

Before scaling the compiler, build **EVLA**—an automated, air-gapped cross-language benchmark pitting **NewLang vs. Rust, C++, CUDA, and Triton** under identical models, harnesses, turn caps ($T \le 12$), and token/cost budgets.

### 4.1 Stratified 60-Task Suite (50% Public Dev / 50% Sealed Held-Out)
1. **CPU Systems & Concurrency (20 tasks):** Zero-copy binary parser, arena graph engine, lock-free ring buffer, async RPC multiplexer with cancellation, SIMD scanner, multi-file refactor + C FFI, capability-sandboxed service tested under DST.
2. **GPU Compute-Bound (15 tasks):** Non-aligned FP16/BF16/FP8 tiled GEMM, causal GQA FlashAttention-2, grouped GEMM, implicit-GEMM 2D conv, pipelined MMA.
3. **GPU Memory-BW-Bound (15 tasks):** Fused RMSNorm+SiLU+residual, online Softmax+top-$k$, segmented reduction, decoupled-lookback prefix scan, 3D halo stencil.
4. **GPU Irregular & Dynamic (10 tasks):** CSR SpMV, radix sort / stream compaction, MoE routing + scatter-gather, paged KV-cache attention, BFS frontier expansion.

### 4.2 Controlling for Zero Pretraining ("4-Arm Scientific Protocol")
- **Arm A (Cold-Start Frontier ICL):** Equalized $\le 8\text{k}$-token Context Pack (`SPEC.md` + 5 idioms + JSON compiler diagnostics) across all languages.
- **Arm B (`Rust-Alpha` & `CUDA-Alpha` Control Dialects):** Mechanically alpha-rename Rust & CUDA keywords/identifiers into zero-pretraining dialects supplied via the exact same 8k pack. **`NewLang` vs. `Rust-Alpha`/`CUDA-Alpha` cleanly isolates semantic & diagnostic ergonomics from pretraining memorization.**
- **Arm C (Matched-Budget Post-Training):** Apply identical synthetic MultiPL-T + multi-turn GRPO budgets to an open 14B–32B model across languages to measure sample efficiency.
- **Arm D (Mini SWE-bench Maintenance):** Port 3–5 multi-file projects (KV store, HTTP/JSON server, tensor runtime, raytracer) into both Rust and NewLang with identical bug/feature tickets to test cross-file locality & refactoring.

### 4.3 Composite Scorecard & Anti-Reward-Hacking Gates
- **Metrics:** `pass@1` & `pass@T`, median **Turns-to-Green**, **$\text{fast}_{1.0}$ / $\text{fast}_{1.2}$ & % Hardware Roofline**, **0 sanitizer errors** (`ASan`/`UBSan`/`TSan` + `compute-sanitizer memcheck/racecheck/synccheck`), **Anti-Degradation Hygiene** (peak RAM $\le 1.25\times$, clone/alloc density, register spill & bank-conflict counts), and **Total Tokens to Verified Fast Solution**.
- **Anti-Cheat Rules:** Read-only air-gapped containers, sentinel-scrubbed output buffers (kills stale-memory no-ops), L2 cache-flush + trusted sync timing (kills async timer leaks), CUPTI/PTX provenance checks (kills ghost kernels / unauthorized cuBLAS delegation), **1.05× Speed-of-Light auto-quarantine**, and **verifier mutation testing** (every benchmark task must fail injected buggy mutants).

---

## 5. Phased Execution Roadmap & Go/No-Go Gates

| Phase | Core Deliverables | Exit Gate (Must Pass Before Proceeding) |
| :--- | :--- | :--- |
| **Phase 0: Spec, Baselines & EVLA Harness** | Freeze v0.1 formal grammar (`<4k` tokens), MVS + capability + 3-tier GPU spec; build EVLA harness; run **baseline agents** on Rust, C++, CUDA, Triton (and `Rust-Alpha`/`CUDA-Alpha`). | Verified baseline scores + failure taxonomy across all 60 tasks; verifier mutation suite 100% green. |
| **Phase 1: CPU Core MVP + Agent ACI** | Rust-hosted compiler with Salsa/`InternPool` daemon, fault-tolerant parser, MVS + arena + linear handle + capability checker, Tier 0–1 oracles (`requires`/`ensures`/PBT/DST), `check --json` + `fix --apply-safe`, **Mid-IR → clean Rust/C transpiler**. | `<50ms` incremental `lang check --json`; beats `Rust-Alpha` on EVLA CPU tasks (higher `pass@T`, fewer turns, zero `.clone()` tax) and achieves $\ge 90\%$ of `rustc -O3` CPU speed. |
| **Phase 2: Unified GPU v1 + Simulation Oracle** | Add residency-typed buffers, 3-tier GPU syntax (`Tile`/`Plane`/`unsafe SIMT`), WGSL uniformity + Descend Views, **Deterministic CPU GPU Simulator**, **Direct NVVM/PTX + SPIR-V/Naga** backends, Tier 2 differential + ULP/SQNR/sanitizer oracle. | Beats `CUDA-Alpha` and rivals/beats native CUDA & Triton on EVLA GPU `fast_1` with **0 sanitizer errors**; runs portable kernels across NVIDIA + Metal/Vulkan/WebGPU. |
| **Phase 3: Native Backends & Interop** | Replace CPU transpiler with **Cranelift (debug) + Direct LLVM (`-O3` CPU + `NVPTX`/`AMDGPU`/`SPIR-V`)**; ship Aro C header FFI, `@py_export`/`@torch_op` (`abi3` + `STABLE_TORCH_LIBRARY` + DLPack), safe Rust wrapper codegen, XGrammar/type-constrained decoding hook. | `50–130ms` incremental test builds; 95–105% `rustc -O3` CPU parity; single-command drop-in PyTorch custom op wheel passing KernelBench. |
| **Phase 4: Datacenter Roofline & Ecosystem** | Isolated **MLIR lowering bridge** (`nvgpu`/CUDA Tile IR, `amdgpu`, Metal 4 `MTLTensor`), `SymmetricBuf` (NVSHMEM/NCCL Device API), Tier 3 **Faial + Kani-style BMC**, hermetic package registry with enforced SemVer + `fix inline`, MultiPL-T + GRPO open-model training. | 90–100% hardware roofline on Hopper/Blackwell & MI300+ GEMM/FlashAttention; multi-file Mini SWE-bench outperforming Rust on turns-to-green and security invariants. |

---

## 6. Top 10 Non-Negotiable Guardrails ("Don't Repeat History")

1. **Apache 2.0 / MIT from Day 1** (never repeat early Mojo's closed compiler or MoonBit's SSPL backlash).
2. **Never put explicit `'a` lifetime calculus in surface syntax** (eliminates Rust's agent Clone Tax).
3. **Never ship ambient authority or `any`/unchecked escape hatches** (P0 security + Gleam-grade LLM reliability).
4. **Never tolerate `>100ms` incremental checks or multi-second JIT TTFX** (agent loops stall above 100ms).
5. **Never couple the v1 frontend to upstream C++ MLIR internals** (insulate behind your own Typed Mid-IR).
6. **Never hide Tensor Cores, layouts, or warp controls behind a Lowest-Common-Denominator GPU API** (progressive 3-tier disclosure instead).
7. **Never skip deterministic CPU simulation for GPU kernels or DST for I/O** (agents cannot debug Heisenbugs blindfolded).
8. **Never invent alien token-golf syntax or abandon plain-text Git files** (stay Rust/TS-adjacent + canonical `lang fmt` + compact wire mode).
9. **Never replace `comptime` with opaque token-stream `proc-macros`** (keep metaprogramming typed, pure, trait-bounded, and inspectable).
10. **Never pretend cuBLAS, cuDNN, NCCL, C, and PyTorch don't exist** (make zero-cost FFI and DLPack/Stable-Torch wheel output a first-class compiler target).

---

## 7. Complete Research Dossier (All 10 Tracks)

- **Track 1 — Empirical Agent Failure Modes & EVLA Benchmark Design:** [01-agent-failure-modes-and-benchmarks.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/01-agent-failure-modes-and-benchmarks.md)
- **Track 2 — Memory Safety, Ownership & Concurrency Models:** [02-memory-ownership-and-concurrency.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/02-memory-ownership-and-concurrency.md)
- **Track 3 — GPU Programming, Compilation & Static Verification:** [03-gpu-programming-and-compilation.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/03-gpu-programming-and-compilation.md)
- **Track 4 — Compiler Architecture, Backends & Agent-Native Tooling:** [04-compiler-architecture-and-tooling.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/04-compiler-architecture-and-tooling.md)
- **Track 5 — Verification, Contracts & Correctness Oracles:** [05-verification-and-oracles.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/05-verification-and-oracles.md)
- **Track 6 — Pretraining Gravity, Syntax/Tokens & Interop:** [06-pretraining-gravity-syntax-and-interop.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/06-pretraining-gravity-syntax-and-interop.md)
- **Track 7 — Prior Art & Post-Mortems (Systems, GPU & AI-Native):** [07-prior-art-and-postmortems.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/07-prior-art-and-postmortems.md)
- **Track 8 — Systemic Problems of Existing Languages Beyond Speed:** [08-structural-problems-of-existing-languages.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/08-structural-problems-of-existing-languages.md)
- **Track 9 — Rust Limitations & Polyglot Superpowers (JS/TS, Python, C#, Go, Swift, Elixir):** [09-rust-limitations-and-polyglot-superpowers.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/09-rust-limitations-and-polyglot-superpowers.md)
- **Track 10 — Long-Term Language Evolution & Update Patterns:** [10-language-evolution-and-update-patterns.md](file:///C:/Users/Bryan/.t3/scratch/2026-12-20-how-do-i-create-my-7ae6fbaa/research/10-language-evolution-and-update-patterns.md)
