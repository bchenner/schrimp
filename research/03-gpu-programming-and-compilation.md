# Track 3: GPU Programming, Compilation & Verification Models

Designing an AI-agent-ergonomic language with Rust-class CPU efficiency and CUDA-class GPU performance requires solving three coupled problems:
1. **Portable compilation without leaving vendor Tensor Cores on the table** (NVIDIA Hopper/Blackwell, AMD CDNA/RDNA, Apple Silicon, Vulkan/WebGPU, DirectX 12).
2. **An abstraction hierarchy agents generate accurately on the first pass** across dense matrix math, memory-bound ops, and irregular/divergent workloads.
3. **Compile-time GPU hazard elimination** so agents receive fast, deterministic diagnostics instead of GPU hangs, silent data races, or 32-way shared-memory bank conflicts.

---

## 1. Vendor GPU Compilation Stack & Unified Paths

Because GPU hardware ISAs change radically across microarchitectures, every vendor enforces a two-stage split: an ahead-of-time **portable IR or virtual ISA**, lowered by a driver or target compiler into **native machine assembly**.

### 1.1 Cross-Vendor GPU Compilation Matrix

| Ecosystem | Primary Source | Portable IR / Virtual ISA | Native Machine ISA | Binary / Runtime | 2025–2026 Architectural Shifts |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **NVIDIA** | CUDA C++, Triton, CuTe DSL | **NVVM** (LLVM IR), **PTX** (virtual ISA), **CUDA Tile IR** (MLIR, CUDA 13.1+) | **SASS** (Ampere, Hopper, Blackwell) | `cubin` / `fatbin`, CUDA Driver | `cuTile` & **CUDA Tile IR** elevate tiles, TMA, and Blackwell TMEM to first-class portable IR alongside PTX. |
| **AMD** | HIP, OpenCL, Triton | **LLVM IR** (upstream `AMDGPU` target) | **CDNA** (MI300/MI400) & **RDNA** ISA | **HSACO** (ELF), ROCm / HSA | Upstream LLVM backend; MLIR `amdgpu` dialect exposes `mfma`, `wmma`, and `ds.swizzle` without manual register packing. |
| **Apple** | Metal Shading Language (MSL) | **AIR** (LLVM bitcode wrapper) | **AGX** (undocumented Apple Silicon ISA) | `.metallib`, Metal 4 | **Metal 4** adds `MTLTensor` for shader-level ML matrix hardware; AIR remains closed, forcing external compilers to emit MSL or transpile SPIR-V/DXIL→AIR. |
| **Vulkan / WebGPU** | GLSL, WGSL, Slang, Rust | **SPIR-V** (Khronos binary IR) / **WGSL** | Vendor driver ISA (NVIDIA/AMD/Intel/ARM) | SPIR-V modules, Vulkan 1.3 / WebGPU | Strongest cross-vendor baseline; buffer device address + cooperative matrices narrow the HPC compute gap. |
| **DirectX 12** | HLSL, Slang | **DXIL** (frozen **LLVM 3.7** bitcode) | WDDM vendor driver ISA | Signed DXIL containers | Legacy LLVM 3.7 semantics create compiler maintenance drag; Apple bridges DXIL→AIR via `metal-shaderconverter`. |

### 1.2 The MLIR GPU Progressive-Lowering Pipeline

MLIR is the industry's convergence point for multi-level GPU code generation (used by Triton, Mojo, IREE, and NVIDIA's CUDA Tile IR):

```text
  [High-Level Graph]   tensor / linalg          (tiling, fusion, loop interchange, promotion)
          │
          ▼  bufferization + vectorization
  [Middle / Target-Agnostic]  memref + vector + scf + gpu  (gpu.module, gpu.func, gpu.launch_func)
          │
          ├──► NVIDIA:  nvgpu (TMA, mbarrier, WGMMA, swizzle) ──► nvvm ──► LLVM NVPTX ──► PTX / SASS
          │             (or directly via CUDA Tile IR dialect)
          ├──► AMD:     amdgpu (mfma, wmma, swizzle_bitmode)  ──► rocdl ─► LLVM AMDGPU ─► HSACO
          ├──► Cross:   spirv                                 ──► Vulkan / OpenCL driver ISA
          └──► Apple:   (no upstream MLIR->AIR)               ──► metal-spirv / MSL ──► xcrun metal -> AIR
```

**Strengths:** Eliminates N×M frontend-to-backend duplication; cleanly separates algebraic schedule rewrites (`linalg`/`vector`) from vendor intrinsics (`nvgpu`/`amdgpu`).
**Costs:** Heavy C++/TableGen dependency footprint, fast-moving upstream dialect churn, slower compiler build/link times, and an open gap on Apple Silicon (requiring an MSL emitter or SPIR-V bridge).

### 1.3 Unified Compilation Ecosystems Evaluated

| Ecosystem | IR / Compilation Strategy | Target Coverage | Tensor Core / TMA Ceiling | Safety, Verification & Testing | Design Lesson for Our Language |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **MLIR / IREE** | Multi-level dialects (`stablehlo`/`linalg`→`gpu`→vendor) | CUDA, ROCm, Vulkan, Metal (MSL) | High (`nvgpu`, `amdgpu`, Vulkan coop-mat) | Structural IR invariants; heavy C++ toolchain | Ideal **v2 scale-out backend** for datacenter GPUs; avoid coupling v1 frontend directly to C++ MLIR internals. |
| **`rust-gpu` & `rust-cuda`** | `rustc` codegen backends → SPIR-V (SPIR-T) / NVVM | Vulkan/WebGPU (via Naga), CUDA | Low–Medium (thread-level SIMT focus) | Scalar Rust borrow checking; `debugPrintf` panics | Proves shared host+device math crates (`glam`) and unified types, but nightly-pinned and lacks native tile/MMA types. |
| **CubeCL** *(Tracel/Burn)* | `#[cube]` Rust proc-macro → CubeCL IR → JIT codegen | CUDA, ROCm/HIP, Metal, WGPU, CPU | High (CUDA TMA, Tensor Cores, custom Metal) | **Native `cargo test` on CPU backend**; comptime + autotuner | Best blueprint for **agent velocity**: 4-tier parallelism (`Vector`/`Plane`/`CubeDim`/`CubeCount`), zero-GPU testing, fast JIT. |
| **Naga** *(wgpu)* | Pure-Rust shader IR translator & validator | WGSL ↔ SPIR-V ↔ MSL ↔ HLSL ↔ GLSL | Low (graphics & WebGPU compute) | Strict WGSL uniformity & bounds validation | Ideal **v1 portable backend** to reach Metal, DX12, Vulkan, and WebGPU simultaneously with minimal engineering effort. |
| **Slang** *(Khronos/NVIDIA)* | Modern HLSL superset (modules, generics, autodiff) | SPIR-V, DXIL, MSL, WGSL, CUDA/PTX, C++ | Medium (cooperative vectors/matrices) | Readable emitted code; no static race safety | Shows value of first-class **autodiff across control flow** and readable target output for debugging. |
| **Triton (+ Gluon)** | Python AST → Triton-IR / Triton-GPU (MLIR) → PTX/AMDGPU/TileIR | NVIDIA, AMD, Intel | High (auto warp-spec; **Gluon** adds TMA/`tcgen05`) | Runtime/emulator only; opaque layout failures | Proves pure black-box tiling hits a wall on Hopper/Blackwell—even Triton had to add **Gluon** as an explicit escape hatch. |
| **TileLang** *(TVM)* | Explicit `alloc_shared`/`alloc_fragment` + layout inference | NVIDIA, AMD (MI300X), Metal, Ascend | Very High (FlashAttention, DeepSeek MLA) | Explicit pipeline stages; Python JIT only | Sweet spot between Triton and CUDA: programmers state memory hierarchy & pipelining; compiler infers thread/swizzle layouts. |
| **CUTLASS 4 / CuTe DSL** | Algebraic layout engine + Python DSL → PTX/SASS | NVIDIA only (Ampere–Blackwell) | **100% roofline**: TMA multicast, WGMMA, `tcgen05` | Static layout algebra; zero memory/race safety | **Layout algebra** (hierarchical shape/stride/swizzle composition) is the cleanest primitive for conflict-free GPU memory. |
| **Mojo GPU** *(Modular)* | Unified host+device language → MLIR → PTX / AMDGPU / Metal | NVIDIA, AMD (MI300), Apple Silicon | Very High (MAX kernels match CUTLASS) | Ownership + compile-time params; **`LayoutTensor` → `TileTensor`** | Validates **progressive lowering inside one systems language**; `LayoutTensor` deprecation for `TileTensor` underscores ergonomics. |

---

## 2. Comparing the Three GPU Abstraction Paradigms

AI agents fail differently than humans on GPUs: agents excel at composing typed declarative transforms, struggle with cross-thread manual index arithmetic (off-by-one shared memory, swizzle bitmasks, subtle barrier mismatches), and need fast feedback loops when optimizing.

| Dimension | 1. Explicit SIMT *(CUDA, HIP, `rust-gpu`)* | 2. Tile / Block-Level *(Triton, cuTile)* | 3. Layered / Progressive *(Mojo `TileTensor`, TileLang, CuTe, Triton+Gluon)* |
| :--- | :--- | :--- | :--- |
| **Mental Model** | Per-thread SPMD; manual `threadIdx`, raw shared-memory arrays, `__syncthreads()`, register packing. | Per-block operations on 2D/ND tiles (`load`, `mma`, `reduce`); compiler owns thread layout & barriers. | **Tile-first default** over composable algebraic layouts, with smooth drop-down to warp/plane and SIMT primitives. |
| **Dense Compute** *(GEMM, FlashAttention, Tensor Cores)* | Peak ceiling, but requires 500–2,000 LOC of fragile TMA, WGMMA, double-buffering, and XOR swizzles. | Concise (30–80 LOC), hits 80–95% peak; struggles on custom warp-specialized or Blackwell `tcgen05` schedules. | **Optimal:** 50–150 LOC reaches 95–100% roofline via explicit staging (`SharedTile`, `pipeline`) + inferred/algebraic layouts. |
| **Memory-Bound Ops** *(elementwise, softmax, RMSNorm)* | Verbose boilerplate for vectorized `128b` loads and warp-shuffle reductions. | **Trivial & optimal** (10–25 LOC); compiler coalesces and vectorizes automatically. | **Trivial & optimal:** stays entirely in the Tile/Vector tier with zero SIMT boilerplate. |
| **Irregular / Divergent** *(MoE routing, graphs, worklists, ray tracing)* | **Natural fit:** direct warp votes (`ballot`), atomics, dynamic work queues, arbitrary indirection. | **Poor fit:** rigid rectangular power-of-2 tiles waste lanes/bandwidth and hide subgroup control. | **Strong fit:** drops cleanly to `Plane` (warp/subgroup) collectives and atomics in the same module. |
| **AI-Agent Ergonomics & Failure Modes** | **High defect rate:** barrier deadlocks, silent races, bank conflicts, huge token count per kernel. | **Low bug rate**, but agents hit an **opaque optimization cliff** when shapes/schedules diverge from compiler heuristics. | **Best agent profile:** 90% of kernels live in safe, compact Tier 1 tiles; remaining 10% drop down under static checks. |

### Recommended 3-Tier Layered Model (Inspired by CubeCL + TileLang + Mojo `TileTensor`)

```rust
// Tier 1 (Default — Safe Tile/View): compiler manages thread mapping, coalescing, swizzles, barriers
gpu fn gemm(a: View<f16, [M, K]>, b: View<f16, [K, N]>, out: mut View<f32, [M, N]>) {
    let mut acc = Tile::<f32, [64, 64]>::zeros();
    pipeline(stages = 3) for k in (0..K).step(64) {
        let ta = SharedTile::load_async(a.tile([block.y, k], [64, 64])); // auto-swizzled layout
        let tb = SharedTile::load_async(b.tile([k, block.x], [64, 64]));
        acc = tile::mma(ta, tb, acc);                                    // -> WGMMA / MFMA / MTLTensor
    }
    out.tile([block.y, block.x], [64, 64]).store(acc);
}
// Tier 2 (Plane / Warp): explicit subgroup ballot/shuffle & producer-consumer warp specialization
// Tier 3 (unsafe SIMT): direct thread_id, raw mbarrier/TMA/PTX/AMDGPU intrinsics (quarantined in `unsafe`)
```

---

## 3. Host-Device Orchestration & Static GPU Verification

### 3.1 Host-Device Memory, Scheduling, Fusion & Multi-GPU Collectives

System-level GPU efficiency is increasingly bounded by host launch overhead, redundant HBM round-trips, and inter-GPU synchronization rather than raw Tensor Core throughput:

1. **Address-Space & Ownership-Typed Buffers:** Encode memory residency directly in the type system (`Buffer<T, Host>`, `Buffer<T, Device>`, `Buffer<T, Unified>`, `Shared<T, Layout>`). Affine/linear borrow rules prevent host code from reading or mutating a buffer while an in-flight `Stream` borrows it—turning classic async CPU-GPU race conditions into compile errors. On unified-memory hardware (Apple Silicon, Grace Hopper), `Unified` lowers to zero-copy views (`MTLBuffer` / coherent pages); on discrete GPUs, host↔device movement requires explicit async `transfer` calls.
2. **Typed Async Streams & Graph Capture:** Expose `Stream` as a scoped execution queue supporting first-class **command-graph capture** (lowering to **CUDA Graphs** `cudaStreamBeginCapture`, **Metal 4** `MTL4CommandAllocator`, or Vulkan secondary command buffers). Capturing steady-state training/inference steps eliminates ~5–20 µs/kernel CPU launch jitter and enables static arena memory reuse across nodes.
3. **IR-Level Kernel Fusion:** Build vertical fusion (GEMM + bias/activation epilogues, chained elementwise/norm ops) into the compiler's high-level GPU IR (mirroring Burn/CubeCL and IREE) rather than forcing agents to hand-fuse every composite op.
4. **Multi-GPU Evolution (Host Collectives → Device-Initiated Symmetric Memory):** Traditional host-scheduled NCCL/RCCL rings create CPU bubbles and block fine-grained compute-communication overlap. Modern 2025–2026 systems (**NVSHMEM**, **NCCL Device APIs**, **Symmetric Memory**) map peer GPU heaps at uniform offsets so thread blocks issue NVLink/RDMA `put`/`get`/atomics **inline inside fused kernels** (essential for MoE All-to-All and fine-grained Tensor Parallelism). Modeling `SymmetricBuf<T>` as a typed address space enables safe, composable comm-compute fusion in v2.

```rust
// Ownership-checked host-device orchestration + CUDA Graph / Metal 4 command capture
let mut d_out = Buffer::<f32, Device>::alloc([M, N]);
let graph = Graph::capture(&stream, |s| {
    s.launch(gemm, grid, (&d_a, &d_b, &mut d_out)); // borrows d_out exclusively until graph sync
    s.launch(gelu_inplace, grid, (&mut d_out));     // eligible for automatic IR epilogue fusion
});
graph.replay(&stream);
let host_res: Buffer<f32, Host> = d_out.into_host(&stream).await; // compile error if d_out still mut-borrowed
```

### 3.2 Static GPU Hazard Analysis

Deterministic compile-time checks multiply AI-agent reliability: a compiler that reports *"non-uniform barrier at line 14 (depends on `thread.x`)"* or *"4-way shared-memory bank conflict on `smem[tid * 4]`"* lets an agent fix bugs in one iteration without needing a GPU profiler.

| GPU Hazard | State-of-the-Art Technique | Mechanism | Compile Cost | Language Integration |
| :--- | :--- | :--- | :--- | :--- |
| **Barrier Divergence** *(deadlocks / hangs)* | **WGSL Uniformity Analysis** *(W3C Spec; TinyWGSL formalization)* | Bottom-up dataflow & CFG uniformity check (`uniform` vs `non_uniform` per workgroup/subgroup scope); rejects barriers or warp collectives inside non-uniform branches. | **O(N) — ms** (syntax-directed) | **Mandatory in v1** across workgroup & plane scopes for all safe kernels. |
| **Data Races** *(safe parallel code)* | **Descend** *(PLDI 2024)*: Hierarchical Scheduling + **Views** + Extended Borrow Checker | Structurally schedules Grid→Block→Warp→Thread and splits memory into provably disjoint **Views** (`chunk`, `split`, `transpose`); Rust-style uniqueness proves **data-race freedom (DRF)** without an SMT solver. | **O(N) — type-check speed** | **Mandatory in v1** as the safe memory model for `Tile` & `View` partitioning. |
| **Data Races** *(general indexed SIMT)* | **Faial** *(Memory Access Protocols)* & **GPUVerify** *(thread-pair reduction)* | Faial infers compositional behavioral types (MAPs) and proves DRF via SMT with **True Positive guarantees** (low false alarms); GPUVerify reduces arbitrary thread pairs $(T_1, T_2)$ under predicated SDV semantics. | **Seconds** (SMT-backed) | **Optional v2 verifier** (`lang verify --gpu`) auditing `unsafe` SIMT kernels in CI. |
| **Out-of-Bounds Shared/Global Access** | **Layout-Bound Views** + **Affine Index Proofs** | `View`/`Tile` iterators carry static/symbolic extents; safe manual indexing requires affine forms $c_0 + \sum c_i x_i$ provably within bounds—eliminating runtime checks. | **ms** (linear constraints) | **Mandatory in v1** for safe kernels; emits exact OOB counterexample ranges. |
| **Bank Conflicts & Uncoalesced Global Access** | **CuTe Swizzle Algebra** *(conflict-free by construction)* + **Affine Modulo SMT** *(Faial cost analysis)* | Swizzled tile layouts (`Swizzle<B, M, S>`) mathematically eliminate bank conflicts; for raw SIMT indexing, solving $\text{Bank}(a_1) = \text{Bank}(a_2) \land t_1 \neq t_2$ bounds $k$-way bank conflicts & non-unit warp strides. | **ms** (algebraic) / **~100 ms** (affine lint) | **v1:** algebraic swizzles + coalescing stride lint. **v2:** static $k$-way bank-conflict analyzer. |

**Agent-Centric Diagnostic Design:** Every GPU verifier pass should emit machine-readable diagnostics carrying the exact failing scope, offending index expression, and concrete repair hint:
- *Barrier divergence:* `E401 [non-uniform barrier]: sync_block() inside branch conditioned on non-uniform expr (thread.x < n); hoist barrier or mask inner write.`
- *View aliasing / data race:* `E402 [overlapping mutable view]: block_view.slice(tid..tid+2) aliases across threads t=0, t=1; use disjoint chunk(2) or atomic_add.`
- *Performance hazard lint:* `W410 [8-way bank conflict]: smem[thread.x * 8] collides mod 32 across lanes 0, 4, 8...; apply Layout::swizzle<3, 3, 3>() or pad stride +1.`

---

## 4. Pragmatic v1 → v2 GPU Compilation & Abstraction Roadmap

```text
  Source (.lang): Unified Host + 3-Tier GPU (Safe Tile/View -> Plane -> unsafe SIMT)
        │
        ▼  [Frontend: Ownership, Address Spaces, Descend Views, WGSL Uniformity, Affine Bounds]
  Own Typed High-Level GPU IR  (Tile ops, Algebraic Layouts, Vertical Fusion Graph, Typed Streams)
        ├──► [v1] Deterministic CPU GPU-Simulator  (instant unit tests + race/OOB sanitizer; no GPU needed)
        ├──► [v1] Direct NVVM/PTX Backend          (CUDA-class perf + CuTe layouts without C++ MLIR weight)
        ├──► [v1] SPIR-V / Naga Backend            (instant portability: Vulkan, Metal/MSL, DX12/HLSL, WebGPU)
        └──► [v2] MLIR Lowering Bridge             (nvgpu/CUDA Tile IR, amdgpu/ROCDL, Metal 4 MTLTensor MSL)
```

### v1 vs. v2 Milestone Matrix

| Area | Phase 1 (v1 — Fast, Safe, Agent-Testable) | Phase 2 (v2 — Datacenter Roofline & Formal Verification) |
| :--- | :--- | :--- |
| **Abstraction Surface** | Layered **Tile/View (Tier 1)** + **Plane (Tier 2)** + `unsafe` SIMT (Tier 3); CuTe-inspired explicit algebraic layouts & swizzles. | TileLang-style **automatic layout/swizzle inference**, declarative `pipeline` warp specialization, and cached hardware autotuning (CubeCL-style). |
| **Compilation Backends** | **Own lightweight GPU IR** → (1) Direct **NVVM/PTX** for NVIDIA, (2) **SPIR-V + Naga** for Metal/Vulkan/DX12/WebGPU, (3) **Deterministic CPU Simulator**. | Add **MLIR backend** targeting `nvgpu` / **CUDA Tile IR** (Blackwell `tcgen05`), `amdgpu` / `rocdl` (MI300/MI400 `mfma`), and **Metal 4 `MTLTensor`** MSL. |
| **Static Verification** | Sub-second polynomial checks: **WGSL uniformity analysis**, **Descend disjoint Views**, address-space ownership, affine bounds & stride coalescing lints. | Opt-in SMT verifier (`lang verify --gpu`): **Faial-style MAP data-race prover** and **static $k$-way shared-memory bank-conflict analyzer** for `unsafe` kernels. |
| **Orchestration & Scale** | Typed `Buffer<T, Space>`, linear `Stream`s, vertical elementwise/epilogue fusion, basic **CUDA Graph / command-buffer capture**. | First-class **`SymmetricBuf<T>`** lowering to **NVSHMEM / NCCL Device APIs** (and RCCL equivalents) for fused multi-GPU comm+compute graphs. |

### Key Design Trade-Offs to Manage
1. **Own GPU IR first, MLIR in v2:** Starting with a compact, compiler-owned GPU IR avoids MLIR's heavy C++/TableGen build friction and upstream churn during rapid language iteration, while keeping a clean lowering seam to MLIR (`linalg`/`gpu`/`nvgpu`/`amdgpu`/CUDA Tile IR) in v2.
2. **Polynomial v1 checks vs. SMT v2 verification:** AI agents depend on sub-second edit-compile loops. Enforcing uniformity, disjoint Views, and swizzle-by-construction in the type checker catches >95% of GPU bugs in milliseconds; heavy SMT proofs (Faial/bank conflicts) belong in an opt-in CI/verification command.
3. **Deterministic CPU simulation is non-negotiable for agents:** CubeCL demonstrates that executing GPU kernels on CPU under standard `test` harnesses transforms agent iteration—allowing full logic, bounds, and barrier verification even in GPU-less CI or coding sandboxes.
4. **Apple Silicon & DirectX 12 pragmatism:** Because Apple AIR is undocumented and DXIL is tied to LLVM 3.7, leveraging **Naga/SPIR-V** in v1 and emitting native **Metal 4 MSL (`MTLTensor`)** in v2 avoids fragile reverse-engineered bitcode pipelines.

---

## References
- **MLIR GPU Dialects:** [GPU](https://mlir.llvm.org/docs/Dialects/GPU/), [NVGPU](https://mlir.llvm.org/docs/Dialects/NVGPU/), [AMDGPU](https://mlir.llvm.org/docs/Dialects/AMDGPU/), [SPIR-V](https://mlir.llvm.org/docs/Dialects/SPIR-V/)
- **NVIDIA Stack:** [CUDA Tile Portal](https://developer.nvidia.com/cuda/tile), [NVIDIA/cuda-tile](https://github.com/NVIDIA/cuda-tile), [NVIDIA/cutlass (CuTe DSL)](https://github.com/NVIDIA/cutlass)
- **Rust & Multi-Target GPU Ecosystems:** [tracel-ai/cubecl](https://github.com/tracel-ai/cubecl), [Rust-GPU/rust-gpu](https://github.com/Rust-GPU/rust-gpu), [gfx-rs/wgpu (Naga)](https://github.com/gfx-rs/wgpu), [shader-slang/slang](https://github.com/shader-slang/slang)
- **Tile DSLs & Compilers:** [triton-lang/triton](https://github.com/triton-lang/triton), [tile-ai/tilelang](https://github.com/tile-ai/tilelang)
- **Static GPU Verification:** [W3C WGSL Specification (Uniformity Analysis)](https://www.w3.org/TR/WGSL/), [descend-lang/descend (PLDI 2024)](https://github.com/descend-lang/descend), [umb-svl/faial](https://gitlab.com/umb-svl/faial), [mc-imperial/gpuverify](https://github.com/mc-imperial/gpuverify)
