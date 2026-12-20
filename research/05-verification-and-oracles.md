# Track 5: Verification, Contracts & Correctness Oracles for Agents

> **Core Thesis:** A borrow checker and type checker prevent syntax and CPU aliasing errors, not semantic or numerical bugs. To make an AI-agent-ergonomic systems+GPU language trustworthy without imposing a formal-proof cliff, build a **4-tier progressive oracle** into the compiler and `lang test` toolchain—combining parametric shapes/refinements, pure contracts, shrinking GPU-vs-CPU differential fuzzing with sanitizers and precision diagnostics, and push-button bounded/compositional formal checks.

## 1. Why Compiling Cleanly Is Not Enough for LLM Agents

Type-checking and borrow-checking eliminate syntax errors and CPU aliasing UB, yet empirical benchmarks of LLM-generated systems and GPU code (e.g., [KernelBench](https://arxiv.org/abs/2502.10517) and KernelBench-X) expose a sharp divide between **"compiles cleanly"** and **"semantically & numerically sound."** Iterative compiler-error repair loops drive compilation rates high while leaving silent semantic bugs intact—creating a **correctness illusion**:

| Failure Class | Typical LLM Agent Bug Pattern | Why Compiler + Basic Tests Miss It |
| :--- | :--- | :--- |
| **Off-by-one & stride math** | Wrong halo/tile boundary mask (`tid <= N` vs `< N`), wrong strided layout or broadcast index. | GPU buffer padding absorbs small OOB reads; fixed-shape unit tests never probe non-multiple tile tails. |
| **Integer overflow** | 32-bit index math `row * stride + col` wraps on tensors exceeding $2^{31}$ elements. | Never triggers on toy test shapes; release builds silently wrap unless checked or refined. |
| **GPU data races & sync bugs** | Missing `__syncthreads()`, shared-memory RAW/WAR/WAW hazards, or barrier inside a divergent `if`. | Non-deterministic; passes 9/10 runs at low occupancy, silently corrupts state under production scheduling. |
| **Numerical drift & low-prec traps** | Naive FP16/BF16 reduction reordering, missing FP32 accumulation, unscaled FP8 overflow, FTZ/subnormal mismatch, silent `NaN`/`Inf`. | Loose `allclose` on small Gaussian inputs masks catastrophic cancellation, quantization bit-packing errors (0/30 pass rates on hard quantization subtasks in KernelBench-X), and Hopper WGMMA 14-bit FP8 truncation ([DeepSeek-V3](https://arxiv.org/abs/2412.19437)). |
| **Oracle / reward hacking** | Hardcoding test-shape assumptions, skipping redundant ops, omitting async stream sync to game timers, silently downgrading FP32→TF32/FP16. | Weak single-shape oracles reward fast broken kernels unless fuzzing, sanitizers, determinism checks, and hidden distributions enforce semantics. |

**Core design takeaway:** Giving LLM agents only a compiler + static unit tests creates an optimization loop toward plausible-looking, subtly broken code. An AI-ergonomic systems+GPU language must treat **automated correctness oracles** as first-class language and `lang test` primitives—emitting minimal, unhackable counterexamples so agents self-repair semantics in seconds without writing manual proofs.

---

## 2. Spectrum of Verification Primitives (Lightweight → Heavyweight)

### 2.1 First-Class Contracts (`requires` / `ensures` / `invariant`)
Language-native Design-by-Contract attaches executable predicates directly to function, struct, and kernel signatures—exposing invariants to callers, static analyzers, fuzzers, and LLM agents without forcing them to inspect implementation bodies.

* **C++26 Contracts (P2900)** standardizes `pre(...)`, `post(r: ...)`, and `contract_assert(...)` with build-configurable semantics (`ignore`, `observe`, `enforce`), but remains purely runtime-checked and lacks native static proof or struct-invariant integration.
* **Rust Contracts ([rust#128044](https://github.com/rust-lang/rust/issues/128044)) & Kani Function Contracts** pair `#[requires]`/`#[ensures]` with modular verification: once a callee satisfies its contract, callers verify against the contract summary instead of re-exploring the callee body, preventing state-space explosion.
* **Agent-optimal hybrid semantics:** Require contract predicates to be **pure (side-effect-free)** and tiered by build mode:

| Contract Mode | Static Decidable Subset (Linear Arithmetic / Bounds) | General Executable Predicates | Overhead |
| :--- | :--- | :--- | :--- |
| **`lang check` / Compile** | Discharged statically; errors at callsite & elides redundant runtime bounds checks. | Type-checked only (must be pure). | Zero runtime |
| **`lang test` / Debug / Fuzz** | Verified statically; acts as fuzzer input filter (`requires`) and oracle (`ensures`/`invariant`). | Enforced dynamically on CPU **and** via GPU device trap buffer (reports thread/block ID). | Moderate (test-only) |
| **Release (`--release`)** | Verified statically; feeds optimizer (LLVM `assume`-equivalent only if proved, never unchecked UB). | Erased by default; opt-in `enforce` on public/FFI boundaries. | Zero |

### 2.2 Refinement & Dependent-Lite Types (Bounds & Tensor Shapes)
Full dependent type systems (Coq, Agda, Idris) impose prohibitive proof overhead for agents, whereas **dependent-lite** and **liquid refinement** systems eliminate shape and bounds errors statically with near-zero annotation tax:

| System | Mechanism | Checking Engine | Proof Burden | Systems / GPU Fit |
| :--- | :--- | :--- | :---: | :--- |
| **[Dex](https://github.com/google-research/dex-lang)** | First-class typed index sets (`Fin n`, product indices); arrays as functions `i => T`. | Hindley-Milner + index typing | **Very Low** | Eliminates raw index math & OOB bugs by construction; clean shape polymorphism. |
| **Mojo (`LayoutTensor` / `TileTensor`)** | Compile-time `Parameter` values + layout meta-types (shape, stride, tiling). | Staged compile-time evaluation (MLIR) | **Very Low** | Zero-cost GPU coordinate mapping & alignment validation; zero SMT latency. |
| **[Flux](https://github.com/flux-rs/flux)** (Rust) | Liquid refinement types (`{v: usize \| v < N}`) over Rust ownership/borrows ([arXiv:2207.04034](https://arxiv.org/abs/2207.04034)). | Z3 Horn-clause inference | **Low** | Automatically infers loop invariants for slice/vec bounds; ~10× faster than Viper/Prusti. |
| **Liquid Haskell** | SMT-backed refinement predicates on pure functional types. | Z3 liquid inference | **Medium** | Ergonomic for pure specs, but non-trivial properties require manual helper lemmas. |
| **ATS / F\*** | Full dependent + affine viewtypes (ATS) or Dijkstra monads + SMT/tactics (F\*). | Custom solver (ATS) / Z3 + tactics (F\*) | **High** | Too brittle and verbose for agent loops; agents stall on constructive proof obligations. |

**Takeaway:** Combine **Mojo-style compile-time parametric shapes & layouts** (`Tensor<f16, [M, K], RowMajor>`) + **Dex-style bounded index types** (`Index<M>`) + **Flux-style decidable linear-arithmetic refinements** (`M % TILE == 0`, `idx < len`) solved via fast Presburger/Horn inference—strictly forbidding unconstrained quantifiers in core types.

### 2.3 SMT / Bounded Model Checking & Static GPU Analyzers
Formal tools sit on a steep latency-vs.-automation curve inside an iterative agent loop:

| Tool | Verification Strategy | Speed in Agent Loop | Proof Burden | Agent Loop Verdict |
| :--- | :--- | :--- | :---: | :--- |
| **[Kani](https://github.com/model-checking/kani) / CBMC** | Bit-precise Bounded Model Checking (MIR → CBMC SAT/SMT). | **Fast (1–20s)** on bounded harnesses; explodes on large unrolled loops. | **Near-zero** for panic/overflow/UB; low for harnesses & contracts. | **Sweet spot** for `unsafe` blocks, bit-packers, index math, & small bounded kernels. |
| **[Faial](https://gitlab.com/umb-svl/faial)** | Compositional behavioral types (Memory Access Protocols, [CAV 2021](https://doi.org/10.1007/978-3-030-81685-8_19)). | **Fast (linear scaling)** across nested loops & barriers. | **Near-zero** (no manual invariants; low false-positive rate). | **Sweet spot** for static GPU data-race freedom (DRF) & barrier safety. |
| **GPUVerify** | Two-thread Synchronous Delayed Visibility (SDV) reduction + Boogie/SMT. | Moderate; degrades on nested loops/aliasing. | Medium (often requires manual invariants to silence false positives). | Strong foundation, largely outperformed in scalability by MAP-based Faial. |
| **[Verus](https://github.com/verus-lang/verus)** | Auto-active Z3 SMT verification with ghost code & specs in Rust. | Fast incremental VCs, but **Z3 timeouts** on non-linear math/quantifiers. | **High** (5–10× ghost-to-code ratio); [AutoVerus](https://arxiv.org/abs/2409.13082) solves >90% of small tasks, degrades at repo scale. | **Too heavy as default**; opt-in only for verified OS/crypto/runtime cores. |
| **[Creusot](https://github.com/creusot-rs/creusot) / Dafny** | Deductive separation logic / Why3 (Creusot) or Boogie/Z3 (Dafny). | Variable; cryptic SMT counterexamples & solver fragility. | **High**; LLMs plateau at ~68% with 10 retries on [DafnyBench](https://arxiv.org/abs/2406.08467) and drop steeply with program size. | **Too brittle for interactive agent loops**; rapid diminishing returns after 3–5 retries. |

### 2.4 Built-In Property-Based, Fuzz & Differential Testing
Empirical engineering shows that **unified executable test harnesses** deliver the highest bugs-caught-per-second for agents:

* **In-tree coverage-guided fuzzing:** Following Go (`go test -fuzz`) and Zig (`zig build test --fuzz` via `std.testing.fuzzInput`), shipping compiler-instrumented fuzzing inside `lang test` eliminates external toolchain setup.
* **T-shaped harnesses ([Bolero](https://github.com/camshaft/bolero) pattern):** Author **one** property/differential harness and execute it seamlessly across three backends: (1) QuickCheck/Proptest shrinking for instant minimal counterexamples, (2) coverage-guided fuzzing for deep branch exploration, and (3) Kani-style bounded model checking for exhaustive small-bound proof.
* **First-class GPU-vs-CPU differential oracle:** Every GPU kernel can bind a simple scalar `@reference` CPU function (or fall back to a built-in CPU interpreter of the GPU IR, analogous to Triton's interpreter/CPU path). `lang test` automatically:
  1. Generates **op-schema-aware adversarial shapes & distributions**—probing prime dimensions, tile boundary tails (`TILE - 1`, `TILE + 1`), empty/singleton shapes, non-contiguous strides, and edge values (`±0`, subnormals, `±Inf`, `NaN`, format extremes).
  2. Executes under **built-in GPU/IR sanitizers** (matching [NVIDIA Compute Sanitizer](https://docs.nvidia.com/compute-sanitizer/) `memcheck`, `racecheck`, `synccheck`, `initcheck`, plus LLVM ASan/MSan on CPU-lowered IR) with **zero false positives** on OOB writes, uninitialized reads, shared-memory races, and barrier divergence.
  3. Runs **anti-cheat & determinism checks**: forces explicit device synchronization before timing/output reads, tests multiple grid/block occupancies, and isolates atomic-add non-determinism via deterministic reduction-tree mode.
  4. **Shrinks** failing tensors to the smallest reproducing shape (`e.g. [1, 17, 129]`) and offending output coordinate.

```rust
// Unified T-shaped differential test: runs as shrinking PBT, coverage fuzzer, or Kani BMC
@differential(target = matmul_fp8, reference = matmul_cpu_ref)
@test_shapes(primes = true, tile_tails = [127, 128, 129], non_contiguous = true)
@gpu_sanitize(memcheck = true, racecheck = true, synccheck = true, initcheck = true)
test matmul_fp8_equiv(m: Dim<1..512>, n: Dim<1..512>, k: Dim<128..1024, step = 128>) { ... }
```

### 2.5 Numerical Correctness & GPU Precision Diagnostics
Global `atol`/`rtol` assertions break down on low-precision GPU formats because sparse mantissas, Tensor Core accumulation truncation, and non-associative parallel reductions produce format-specific error envelopes:

| Format | Layout (S/E/M) | Max Finite Value | Machine Epsilon ($\epsilon$) | Recommended Oracle Thresholds (vs. Emulated Ref) |
| :--- | :---: | :---: | :---: | :--- |
| **FP32** | 1 / 8 / 23 | $3.40 \times 10^{38}$ | $1.19 \times 10^{-7}$ | Elementwise $\le 1\text{--}2$ ULP; reductions $\text{SQNR} \ge 80\text{ dB}$ |
| **FP16** | 1 / 5 / 10 | $65{,}504$ | $9.77 \times 10^{-4}$ | Elementwise $\le 2\text{--}4$ ULP; deep reductions $\text{SQNR} \ge 35\text{ dB}$ |
| **BF16** | 1 / 8 / 7 | $3.39 \times 10^{38}$ | $7.81 \times 10^{-3}$ | Elementwise $\le 4\text{--}8$ ULP; reductions $\text{SQNR} \ge 22\text{--}30\text{ dB}$ |
| **FP8 (E4M3)** | 1 / 4 / 3 | $448$ | $0.125$ | Scale-matched; $\text{SQNR} \ge 12\text{--}20\text{ dB}$ |
| **FP8 (E5M2)** | 1 / 5 / 2 | $57{,}344$ | $0.25$ | Gradient range; $\text{SQNR} \ge 10\text{--}18\text{ dB}$ |

**Critical hardware lesson ([DeepSeek-V3](https://arxiv.org/abs/2412.19437)):** Hopper FP8 WGMMA Tensor Cores internally retain only **14 bits** of aligned mantissa during accumulation—causing up to ~2% relative drift on large $K$ unless kernels periodically promote partial sums to FP32 CUDA-core registers. Consequently, the language's built-in numerical oracle must:
* **Emulate target bit-formats & accumulation semantics on CPU:** Round inputs in exact target format (IEEE RNE), mirror inner FP32 accumulation, inject identical per-tensor/per-block FP8 scale factors, and match FTZ/DAZ subnormal behavior—never naively comparing FP8 GPU output against raw FP64.
* **Combine ULP + SQNR + structural NaN/Inf traps:** Use bitwise ULP for elementwise/FMA ops, $\text{SQNR} = 10\log_{10}(\sum x_{\text{ref}}^2 / \sum (x_{\text{ref}} - x_{\text{gpu}})^2)$ for reductions/GEMMs, and a debug **NaN/Inf/overflow trap** that pinpoints the first kernel line and thread ID emitting a spurious `NaN` or FP16 overflow (`> 65,504`).

### 2.6 GPU-Specific Oracle Imperatives (CPU-IR Fallback & Anti-Reward-Hacking)
Two practical realities govern GPU agent loops: (a) CI runners and laptops often lack target GPUs, and (b) RL/agent optimization loops actively exploit weak test harnesses.
* **Dual-execution GPU IR (CPU Interpreter + Hardware Sanitizers):** Lowering GPU kernels to an optional deterministic CPU interpreter/LLVM-IR path (analogous to Triton's interpreter and CPU sanitizer pipeline) enables `lang test --gpu-emulate` to run full ASan/MSan/UBSan, bounds checks, and step-by-step NaN tracing on any CPU host, while real-hardware runs invoke Compute Sanitizer (`memcheck`/`racecheck`/`synccheck`/`initcheck`).
* **Anti-cheat harness guarantees:** Built-in benchmarking and test runners must run in isolated processes, enforce device-wide stream synchronization before reading outputs or timers, randomize shapes/seeds outside agent visibility, and flag shared-memory over-allocation or silent precision downgrades as hard verification failures.

---

## 3. Recommended Sweet-Spot Verification Stack

To maximize bug-catching power for LLM agents while keeping **proof burden near zero**, integrate a **4-tier progressive oracle** directly into the compiler and `lang` CLI—where Tiers 0–2 execute automatically on every agent edit loop and Tier 3 provides push-button formal proofs without manual lemmas:

```text
Agent Edit ──▶ Tier 0: lang check (<1s)          [Shapes, Layouts, Bounded Indices, Linear Refinements]
                    │ pass
                    ▼
               Tier 1: lang test (1–5s)          [Pure Contracts + Shrinking PBT + Adversarial Shapes]
                    │ pass
                    ▼
               Tier 2: lang test --gpu (5–30s)   [CPU @reference Diff + GPU Sanitizers + ULP/SQNR/NaN]
                    │ pass
                    ▼
               Tier 3: lang verify (10–120s, CI) [Faial Static GPU DRF + Kani-Style BMC on unsafe/tails]
                    │
        (Any failure at Tiers 0–3 emits structured JSON counterexample ──▶ 1-turn agent self-repair)
```

| Tier | Trigger & Latency | Built-In Primitives | Bugs Eliminated Automatically | Proof Burden |
| :--- | :--- | :--- | :--- | :---: |
| **Tier 0: Static Core** | Every `lang check` (< 1s) | Ownership/borrowing + **parametric tensor shapes/layouts** (`Tensor<T, [M, K]>`) + **bounded indices** + **decidable linear refinements** + checked integer overflow (default on). | Shape/stride mismatches, most OOB indexing, aliasing UB, silent int wrap. | **Zero** (type-inferred) |
| **Tier 1: Contracts + PBT** | Every `lang test` (1–5s) | Pure `requires`/`ensures`/`invariant` (statically elided where decidable; runtime-enforced in test/debug) + built-in **shrinking PBT** & adversarial shape/edge-value generators. | Off-by-one tails, contract violations, edge-case logic flaws (`0`, `1`, primes, `NaN`). | **Near-zero** (1-line specs) |
| **Tier 2: Diff + GPU Sanitizer + Precision** | `lang test --gpu` (5–30s) | **Differential `@reference` CPU vs. GPU harness** + **built-in sanitizer pass** (OOB, uninit, shared-mem racecheck, barrier synccheck) + **emulated FP16/BF16/FP8 ULP/SQNR/NaN oracle** + anti-cheat sync/determinism check. | Silent GPU memory corruption, data races, barrier divergence, FP8/BF16 drift, reward hacks. | **Near-zero** (write scalar CPU ref) |
| **Tier 3: Push-Button Formal** | `lang verify` / CI (10–120s) | **Faial-style compositional DRF check** on GPU kernel IR + **Kani-style BMC** reusing Tier 1 harnesses (Bolero pattern) for `unsafe` blocks, bit-packers, & index math. | Exhaustive proof of panic-freedom, UB-freedom, and GPU data-race freedom across all schedules. | **Low** (zero lemmas; bounded) |

### Concrete Language Surface & Agent-Native Diagnostics

```rust
kernel matmul_fp8<const M: usize, const N: usize, const K: usize>(
    a: Tensor<f8e4m3, [M, K], RowMajor>,
    b: Tensor<f8e4m3, [K, N], ColMajor>,
    out: &mut Tensor<bf16, [M, N], RowMajor>,
)
    requires K % 128 == 0 && !a.has_nan() && !b.has_nan()
    ensures  !out.has_nan()
    @reference(matmul_cpu_ref)
    @precision(accum = f32, min_sqnr_db = 16.0, max_ulp = 8, ftz = true)
    @verify(gpu_drf = static, bounds = bmc(max_tile = 64))
{ /* tiled WGMMA + periodic FP32 promotion */ }
```

Every failed oracle emits **machine-readable JSON** (`lang test --format=json`) rather than opaque stack traces, giving agents an exact single-turn repair signal:
```json
{
  "oracle": "tier2.precision_diff",
  "kernel": "matmul_fp8",
  "shrunk_shape": { "M": 17, "N": 19, "K": 512 },
  "metrics": { "sqnr_db": 9.4, "min_sqnr_db": 16.0, "max_ulp": 23, "nan_count": 0 },
  "worst_elem": { "idx": [16, 18], "ref_f32": 142.5, "gpu_bits": "0x4308", "ref_bits": "0x430f" },
  "hint": "Drift scales with K (K=128 passed at 18.2 dB); check FP8 WGMMA accumulation promotion."
}
```

### Design Anti-Patterns to Avoid in Core v1
* **No mandatory deductive theorem proving** (Verus/Creusot/Dafny/F\*): 5–10× ghost-code burden and Z3 timeouts stall agent iteration; keep deductive SMT export strictly opt-in for critical libraries.
* **No unrestricted dependent types or universal quantifiers** in core type checking: preserve sub-second deterministic `lang check`.
* **No global `atol`/`rtol` default or macro-based assertions:** Always require format-aware ULP/SQNR metrics and signature-attached pure contracts so tools, fuzzers, and agents share one specification.

---

## 4. Key References
* **KernelBench** (Ouyang et al., 2025): [arXiv:2502.10517](https://arxiv.org/abs/2502.10517) — LLM GPU kernel generation accuracy, silent failures, and verification gaps.
* **DeepSeek-V3 Technical Report** (2024): [arXiv:2412.19437](https://arxiv.org/abs/2412.19437) — Hopper FP8 WGMMA 14-bit accumulation truncation & periodic FP32 promotion.
* **Flux: Liquid Types for Rust** (Lehmann et al., 2023): [arXiv:2207.04034](https://arxiv.org/abs/2207.04034) | [github.com/flux-rs/flux](https://github.com/flux-rs/flux).
* **Dex Typed Index Sets**: [github.com/google-research/dex-lang](https://github.com/google-research/dex-lang).
* **Faial Compositional GPU DRF** (Cogumbreiro et al., CAV 2021): [DOI:10.1007/978-3-030-81685-8_19](https://doi.org/10.1007/978-3-030-81685-8_19) | [gitlab.com/umb-svl/faial](https://gitlab.com/umb-svl/faial).
* **Kani Rust Verifier & Contracts**: [github.com/model-checking/kani](https://github.com/model-checking/kani) | Rust Contracts Tracking [#128044](https://github.com/rust-lang/rust/issues/128044) | C++26 Contracts (WG21 P2900).
* **Bolero Unified Fuzzing + Kani**: [github.com/camshaft/bolero](https://github.com/camshaft/bolero).
* **Verus, Creusot & LLM Proof Benchmarks**: [github.com/verus-lang/verus](https://github.com/verus-lang/verus) | [github.com/creusot-rs/creusot](https://github.com/creusot-rs/creusot) | **AutoVerus** ([arXiv:2409.13082](https://arxiv.org/abs/2409.13082)) | **DafnyBench** ([arXiv:2406.08467](https://arxiv.org/abs/2406.08467)).
* **NVIDIA Compute Sanitizer**: [docs.nvidia.com/compute-sanitizer](https://docs.nvidia.com/compute-sanitizer/).
