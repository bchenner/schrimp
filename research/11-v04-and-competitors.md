# Track 11: Schrimp (`.smp`) v0.4 Feature Specs, 2025–2026 Language Competitors & Stage 2 Native GPU Video Shell

> **Context:** 2025–2026 systems, AI-native, GPU, and desktop media engineering landscape.
> **Scope:** Public-safe competitive intelligence, concrete v0.4 compiler/runtime specifications, hardware video-shell architecture, and high-priority upgrades for `CHECKLIST.md`.

---

## 1. Executive Comparison Matrix: Schrimp v0.4 vs. 2025–2026 Competitors

The 2025–2026 landscape shifted rapidly: **Mojo 1.0** went Apache 2.0 open source in August 2026 following Qualcomm's acquisition of Modular; **MoonBit** reached 1.0 with AI-native specs and snapshot workflows; **NVIDIA `cuda-oxide` 0.5** brought stable Rust + Lean 4 GPU proofs to CUDA; **Slang** matured under Khronos governance with first-class autodiff; **Bend 2** pivoted to compiler-checked AI proof gates; **Zig 0.14–0.15** shipped incremental compilation and unmanaged containers; and **Vale** was archived in favor of its successor **Valen**.

| Language (2025–2026 Status) | Primary Niche | Memory & Safety Model | GPU & Shader Story | Compile Speed & Dev Loop | AI-Agent Ergonomics & Verification | Key Weakness Schrimp Exploits |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Schrimp v0.4 (`.smp`)** *(Target)* | Unified AI-native CPU + GPU systems & media apps | **MVS (`noalias`)** + lexical borrows + **Generational `Arena[T]`** + **opt-in `@linear`** + **zero ambient authority** | Single-file `gpu fn` → portable WGSL (`wgpu` Vulkan/DX12/Metal) + `@gpu_helper` + `@shared` + `@ref` CPU diff oracle | `~1 ms` `check --json`; deterministic `fix --apply-safe`; dual compact/human views | Compact wire mode (-25–36% tokens), `sealed spec`, `query layout/graph/tokens`, **built-in DST** | Early ecosystem; needs `rustc`-free Cranelift/LLVM backend, generics, and native proof gate |
| **MoonBit** *(1.0 RC / 1.0, 2026)* | AI-native cloud/edge/native apps (Wasm-GC, JS, Native C/LLVM) | Garbage-collected (Wasm-GC / native GC); value-oriented ML/Rust syntax | **None** (CPU/Wasm/JS only; no GPU kernel compilation) | **10–100× faster than Rust**; sub-second incremental builds; CodeLLDB native debug | Best-in-class: `declare` spec outlines, inline `inspect` snapshots (`moon test --update`), `moon prove`, semantics-aware token pruning | GC disqualifies hard real-time 120 FPS media/GPU kernels; zero GPU compute/shader story |
| **Mojo** *(1.0 Aug 2026; Apache 2.0 OSS; Qualcomm acq. Jul 2026)* | Heterogeneous AI/ML & GPU kernels (MAX platform) | Rust-like value ownership & lifetimes (`ref`, `owned`, `mut`), Python superset syntax | First-class MLIR GPU kernels (NVIDIA PTX, AMD, Apple Silicon, Qualcomm NPUs) | Heavy LLVM/MLIR toolchain; slower cold builds than Go/MoonBit | Python pretraining familiarity; strong autotuning; weak capability/DST/GUI story | Python-indentation sensitivity + complex MLIR/MAX stack; no capability security, no Wasm/web UI or DST |
| **Zig** *(0.14–0.15, 2025–2026)* | C replacement, cross-compilation, systems/DBs (TigerBeetle) | Manual memory + explicit allocators (deprecated managed `ArrayList` → unmanaged); `DebugAllocator` | None built-in (raw SPIR-V/PTX experimental; C/Vulkan FFI) | **Very fast** (0.14/0.15 incremental + native x86 debug backend); bundled libc cross-compile | Clean `comptime`, zero hidden control flow, great for DST (TigerBeetle) | Not memory-safe (UB/dangling pointers in release); no static ownership, capabilities, or unified GPU model |
| **Rust** *(1.90s+, 2025–2026; CubeCL / `rust-gpu` fork / `cuda-oxide` 0.5)* | General systems, engines, browsers, ML backends | Affine ownership + `'a` lifetime borrow checker + `Send`/`Sync`/`Pin` | Fragmented: `EmbarkStudios/rust-gpu` archived Oct 2025 → community `Rust-GPU/rust-gpu`; **CubeCL** (`#[cube]` macro eDSL); **NVIDIA `cuda-oxide` 0.5** (stable Rust + **Lean 4** `#[verify]`, CUDA-only) | Slowest clean/incremental builds (>27% cite compile tax); multi-GB `target/` | Strong compiler errors; **high LLM failure rate** on `'a` lifetimes, async `Pin`/`Send`, cyclic graphs/UI | Borrow-checker friction for UI/graphs; fragmented GPU ecosystem (`cuda-oxide` is NVIDIA-only; CubeCL is macro JIT); no ambient-authority ban |
| **Slang** *(Khronos Group multi-vendor standard, 2025–2026)* | Cross-platform graphics & neural-graphics shaders | Shader value/resource semantics (HLSL superset) | **Gold standard portable shader IR:** D3D12, SPIR-V, Metal, **WGSL**, CUDA, C++ CPU; **first-class autodiff (`Slang.D`)** + `slangpy` | Fast shader compilation; clean readable MSL/CUDA/WGSL output | Great for differentiable rendering & PyTorch hooks; not a host app language | Shader-only language (requires separate C++/Rust/Python host); no host safety, capabilities, or app runtime |
| **Vale → Valen** *(Vale archived 2025; Valen successor announced)* | Safe systems without borrow-checker pain | Single ownership + **Generational References** (`u64` gen check on deref) + **Higher RAII** (linear types) + regions | None | Archived (`ValeLang/Vale`); Valen in early design with Rust interop | Proved ergonomic graph safety without lifetimes; Higher RAII prevents forgotten obligations | Runtime gen-check overhead on every deref (unless elided by regions); original compiler discontinued |
| **Austral** *(Niche research, OCaml bootstrap compiler)* | Minimal-complexity provably safe systems | Strict **linear types** (two universes: `Free` vs `Linear`) + explicit lexical borrowing + **linear capability tokens** | None | Fast small compiler (~600 LOC linearity checker), **no separate compilation** | Tiny spec ("fits in one head"), anti-supply-chain capability security | Zero separate compilation; forces linear discipline too broadly; no exceptions/RAII ergonomics; no GPU or ecosystem |
| **Bend 2 / HVM** *(HigherOrderCO / `bendlang/bend`, 2025–2026)* | Automatically parallel functional compute + AI proof-gating | Pure immutable functional graph rewriting (Interaction Combinators / HVM) | Auto-parallelizes recursive/tree workloads onto CUDA/CPU | Fast type-checker doubling as a **theorem prover** (`LAWS` + `checker-eval`) | Pioneering **"Proof-Gate"** model rejecting AI hallucinations mathematically | Graph-rewriting overhead lags hand-tuned flat-array GPU/SIMD code on video/tensor workloads; weak low-level systems interop |
| **Odin** *(Active production in JangaFX EmberGen/LiquiGen, 2025–2026)* | Data-oriented graphics, media tools, game engines | Manual memory + explicit `context.allocator` + temp arena | Vendor bindings (Vulkan/D3D12/Metal/`wgpu`/SDL3/miniaudio), no unified shader language | Very fast compiles; batteries-included `vendor:` C library bindings | Built-in **`#soa`**, first-class vectors/matrices + **swizzling (`v.zyx`)**, `core:math/linalg/glsl` | Manual memory safety (no compile-time ownership or capability checks); separate shader language required |

### Key Strategic Takeaways from 2025–2026 Moves
1. **The "No-GPU AI Language" vs. "No-App GPU Language" Split Still Exists:** MoonBit wins AI-agent velocity on CPU/Wasm but has zero GPU/real-time systems story. Mojo 1.0 OSS and Slang dominate GPU kernels/autodiff but lack capability sandboxing, deterministic simulation, Wasm plugin components, and low-footprint desktop UI ergonomics. **Schrimp's moat** is unifying *MVS + Generational Arenas + Opt-in `@linear` + Capabilities/DST + Single-File Portable GPU + Compact Wire Mode* in one small, zero-dependency toolchain.
2. **Formal GPU Proof Gates Are Becoming Real:** Both **NVIDIA `cuda-oxide` 0.5** (Lean 4 `#[verify]` for race-freedom, barrier uniformity, and bounds elision) and **Bend 2** (`LAWS` proof-gate blocking AI hallucinations) prove that static verification for AI-generated kernels is no longer academic—it is the 2026–2027 frontier.
3. **Agent-Native Ergonomics Moved Beyond Diagnostics:** MoonBit 1.0 demonstrated that `declare` (outline-first specs) + inline `inspect` snapshot tests (`--update`) + semantics-aware token pruning dramatically boost autonomous agent pass rates compared to compiler error JSON alone.

---

## 2. Schrimp v0.4 Technical Specifications & Implementation Gotchas

### 2.1 Generational `Arena[T]` + `Id[T]` (Vale / SlotMap / Thunderdome Design)

**Goal:** Eliminate Rust's `Rc<RefCell<T>>` and lifetime-fighting on cyclic graphs, visual node canvases, timelines, and UI entity trees while keeping `O(1)` alloc/get/remove, cache locality, and compile-time MVS `noalias`.

#### Concrete Data Layout
- **Handle `Id[T]` (8 bytes, `Copy`, niche-optimized):**
  ```text
  struct Id[T] {
    index: u32,      // 0 .. 2^32 - 1 (up to 4.29B live slots)
    gen:   NonZeroU32 // odd = live (or >= 1); enables Option[Id[T]] == 8 bytes!
  }
  ```
  - **Why `NonZeroU32` generation (Thunderdome/SlotMap pattern):** `Id[T]?` stays **8 bytes** (single 64-bit register, zero discriminant bloat) instead of 12–16 bytes.
  - **Phantom type tag `[T]`:** Prevents accidentally indexing a `Clip` arena with a `NodeId` at compile time (`Id[Node]` ≠ `Id[Clip]`).
- **Storage Topology — Choose Explicitly Between Two Layouts:**
  1. **Direct Slot Arena (`Arena[T]` — default, `SlotMap` / `Thunderdome` model):**
     - `slots: Vec[Slot[T]]`, `free_head: u32` (intrusive singly-linked free-list in vacant slots), `len: u32`.
     - Each `Slot[T]` holds `gen: u32` + `union { value: T, next_free: u32 }`.
     - **Pros:** Single array indirection (`slots[id.index]`), `O(1)` alloc/get/remove, zero extra indirection table.
     - **Cons:** Iteration skips holes; not directly GPU-uploadable if sparse.
  2. **Dense Packed Arena (`DenseArena[T]` — `DenseSlotMap` / ECS model, optional stdlib variant):**
     - `slots: Vec[(dense_idx: u32, gen: u32)]` + contiguous `values: Vec[T]` + `back_refs: Vec[u32]`.
     - Removal performs **swap-remove** in `values` and updates the moved item's slot entry.
     - **Pros:** `values` slice is 100% contiguous and **directly uploadable to GPU storage buffers** or SIMD-iterable with zero holes!
     - **Cons:** 2-hop lookup (`slots[id.index] → values[dense_idx]`); swap-remove breaks insertion order.

#### Critical Gotchas & Spec Rules
1. **ABA Generation Overflow Policy:** On `remove(id)`, increment `slot.gen` (skipping `0`, or stepping by `2` where odd=occupied, even=vacant as in SlotMap). If `slot.gen` hits `u32::MAX - 1`, **permanently retire the slot** (do NOT push it back onto `free_head`) rather than wrapping to `1` and risking a silent ABA resurrection!
2. **Stale Handle Semantics:** `arena.get(id) -> T?` / `arena.get_mut(id) -> ...` returns `none` on mismatch; indexing syntax `arena[id]` traps deterministically with a diagnostic naming `(index, handle_gen, slot_gen)`.
3. **Cross-Arena Confusion Guard (Debug/DST):** Two separate `Arena[Node]` instances can both issue `(index=0, gen=1)`. In debug and `--dst` builds, tag each `Arena` with a 16-bit `arena_id` or store arena salt in debug metadata so passing an `Id[Node]` to the wrong `Arena[Node]` traps immediately instead of silently reading another graph.
4. **MVS `noalias` Interaction:** Reading/writing two nodes simultaneously (`a = arena[id1]`, `b = arena[id2]`) still obeys MVS: copy small values out, or provide `arena.get2_mut(id1, id2)` (panics/returns `none` if `id1 == id2`) to uphold LLVM `noalias` cleanly without raw pointer aliasing.

---

### 2.2 Opt-In `@linear` Types (Austral State-Table Linearity Checker)

**Goal:** Keep ordinary values ergonomic (RAII deterministic drop, MVS), while letting resource handles (`Fence`, `GpuGraph`, `File`, `Scope`, `Transaction`, `Cap`) opt into `@linear` so forgetting to submit/close/release them is a **compile error**, not a silent leak or runtime deadlock.

#### Austral-Style Checking Algorithm (~500–700 LOC in `check.rs`, Zero SMT Required)
Track every in-scope `@linear` local binding in a per-scope `LinearState` table:
`state ∈ { Unconsumed, BorrowedRead(depth), BorrowedWrite(depth), Consumed }` + `decl_loop_depth: u32`.

1. **Exact-Once Consumption:**
   - Passing a `@linear` value to a `move` parameter, returning it, or destructuring all its fields transitions `Unconsumed → Consumed`.
   - Using a `Consumed` binding → compile error **`LIN001`** (use after move/consume).
   - Reaching block exit with any binding still `Unconsumed` → compile error **`LIN002`** (linear resource leaked/dropped without explicit destructor).
   - Ignoring a `@linear` return value (`make_fence();`) → compile error **`LIN003`** (must bind or pass to consumer).
2. **Strict Branch Balancing (`if` / `else` / `match`):**
   - Snapshot `LinearState` before entering branches.
   - A `@linear` binding declared *outside* a branch must end in the **identical state** (`Unconsumed` or `Consumed`) across **every** branch arm (and an `if` without `else` may **never** consume an outer `@linear` binding).
   - Mismatch → **`LIN004`** ("linear resource `fence` consumed in `then` branch but left unconsumed in `else` branch").
3. **Loop-Depth Capture Rule:**
   - Increment `loop_depth` on `for`/`while`/`loop`.
   - Consuming a `@linear` binding whose `decl_loop_depth < current_loop_depth` → **`LIN005`** (would double-consume on iteration 2 or leak on 0 iterations).
   - *Allowed:* Borrowing (`x: T` or `mut x: T`) an outer `@linear` binding inside a loop, OR creating and consuming a fresh `@linear` value completely inside one iteration, OR explicitly moving it out before `break` (only if statically guaranteed single-exit, or deferred to v0.5).
4. **Early Returns (`ret`) and Error Propagation (`?`) — Crucial Gotcha!**
   - At any `ret expr`, EVERY other in-scope `@linear` variable must already be `Consumed`, else **`LIN002`**.
   - **The `?` Operator Trap:** Writing `let f = open_file(...); parse_header(f)?; close(f);` **fails linearity** because `?` expands to an early `ret err(e)` while `f` is still `Unconsumed`!
   - **Clean Schrimp v0.4 Solution:** Support explicit `defer consume_fn(move f)` OR require explicit cleanup on error (`match parse_header(f) { err(e) => { close(move f); ret err(e) }, ok(h) => h }`). Even better: keep v0.4 strict (`LIN006`: cannot use `?` while `@linear` bindings are live unless wrapped in `defer`), and emit a `MachineApplicable` hint suggesting cleanup!
5. **Contagion & Borrowing Rules:**
   - Any `struct` or `enum` containing a `@linear` field must itself be marked `@linear` (**`LIN007`**).
   - Borrowing a `@linear` value via read/`mut` parameter does **not** consume it; while borrowed, it cannot be consumed until the lexical call/borrow ends.
   - **Panic / `supervise` Interaction:** Just like Austral, linear types guarantee *normal-path* non-leakage. Inside a `supervise { ... } on_err { ... }` fault boundary, crashing aborts the supervised task; OS/GPU resources owned by a supervised worker should be owned by a parent `Scope` / `Arena` handle so the supervisor cleans up the arena/device pool cleanly on worker crash.

---

### 2.3 Deterministic Simulation Testing (DST) — FoundationDB / TigerBeetle / Antithesis Model

**Goal:** Turn Schrimp's zero-ambient-authority capability system (`cap clock: Clock`, `cap rng: Rng`, `cap io: Io`) into a built-in **100% reproducible bug-finding engine** (`schrimp test --dst --seed=N --runs=1000`).

#### Architecture & Virtualized Capabilities
Because Schrimp already bans global `time()`, `rand()`, `fs`, and `net` (`CAP001`), **zero application code changes are required** to switch from production OS capabilities to simulated DST capabilities:

| Capability | Production Runtime | DST Virtual Runtime (`--dst --seed=N`) |
| :--- | :--- | :--- |
| `cap clock: Clock` | OS monotonic/wall clock | **Discrete-event logical clock (`u64` nanos):** jumps instantly to the next scheduled timer/packet event—compressing hours of playback/network drift into milliseconds. |
| `cap rng: Rng` | OS CSPRNG | **Seeded deterministic PRNG** (e.g., `SplitMix64` / `ChaCha8` / `PCG64` derived from `--seed=N`), with per-task sub-seed derivation so task count changes don't shift unrelated streams arbitrarily. |
| `cap io: Io` / `Net` / `Fs` | Blocking OS / `io_uring` | **Single-threaded priority-queue event loop:** models packet latency, drops, reordering, asymmetric partitions, partial writes, disk `ENOSPC`, and delayed fsync deterministically from the seed. |
| `cap cpu: CpuPool` | OS worker threads | **Cooperative deterministic scheduler:** picks the next runnable task via seeded PRNG to aggressively explore rare interleavings. |

#### Critical Implementation Gotchas (What Breaks Determinism!)
1. **HashMap Randomization & Iteration Order:** Standard Rust `HashMap` uses randomized `RandomState` SipHash—iterating a `HashMap` breaks DST replay immediately! **Rule:** Under `--dst` (and ideally always in Schrimp stdlib), use deterministic seeded hashing (`FxHash` / `SipHash` keyed from DST seed) or ordered `BTreeMap`/insertion-ordered maps.
2. **Pointer-Address Hashing / Sorting:** Never hash or sort by raw heap memory addresses (`usize` pointers)—ASLR destroys cross-run reproducibility. Generational `Arena[T]` + `Id[T]` naturally solves this because IDs are deterministic integers!
3. **Floating-Point Non-Determinism:** FMA contraction (`-ffp-contract=fast`), x87 extended precision, or parallel reduction order changes low bits across CPUs. **Rule:** Enforce strict IEEE-754 deterministic evaluation in `--dst` mode (no fast-math reordering).
4. **Swarm Testing & "Buggify" (FoundationDB Pattern):** Fixed fault rates miss extreme regimes (e.g., "100% packet drop for 5s followed by burst recovery"). Each DST seed should first sample a **scenario profile** (clock skew magnitude, drop probability, crash rate, codec timeout rate) AND support `dst::fault("tag")` / `buggify()` injection points that deterministically toggle edge paths per seed.
5. **Failure Shrinking & Trace Fingerprint:** When an invariant (`inv` / `ens` / `assert`) fails on seed `S`, emit compact JSON: `{ "seed": S, "tick": T, "events": [...], "replay_cmd": "schrimp test file.smp --dst --seed=S" }`.

---

### 2.4 NV12 / YUV420 Hardware Video Decode + GPU Compute BT.709 Conversion

**Measured Motivation (Stage 2 1080p H.264 Baseline):**
- Full RGBA8 upload: `1920 × 1080 × 4 = 8,294,400 B` (`8.29 MB/frame`, `~1.60 ms` upload overhead on Intel UHD Vulkan; `33.18 MB/frame` at 4K = `1.99 GB/s` at 60 FPS).
- **NV12 (4:2:0 bi-planar) upload:** Y plane `1920 × 1080 × 1 B` (`2.07 MB`) + interleaved UV plane `960 × 540 × 2 B` (`1.04 MB`) = **`3,110,400 B` (`3.11 MB/frame`)** → exact **`2.67×` (`8/3`) bandwidth reduction** (`12.44 MB/frame` at 4K = `746.5 MB/s` at 60 FPS).
- Offloading H.264/HEVC decode from CPU (`~7.6 ms/frame`) to hardware (`-hwaccel d3d11va` / `videotoolbox` / `vaapi`) eliminates the primary bottleneck for 4K60 scrubbing.

#### Exact ITU-R BT.709 Conversion Math (Watch Out for Two Classic Bugs!)
Derived strictly from ITU-R BT.709-6 (`K_R = 0.2126`, `K_B = 0.0722`, `K_G = 0.7152`):
- **Bug #1 — Double-Scaling Luma:** Many online snippets normalize `y = (y_f - 16/255) * (255/219)` AND then multiply by `1.164384` (`255/219`) inside the matrix—blowing out highlights by **+16.4%**! Use **either** Form A **or** Form B, never a hybrid.
- **Bug #2 — `0.5` vs `128.0 / 255.0` Chroma Center:** In 8-bit `Rg8Unorm`, neutral chroma is integer `128`, which equals `128.0 / 255.0 = 0.5019608`, NOT `0.5000000` (`127.5`). Using `0.5` injects a visible green/magenta cast on neutral grays.

**Form B (Recommended — Fused Single-MAD Matrix, `y_f, u_f, v_f ∈ [0.0, 1.0]` from `R8Unorm`/`Rg8Unorm`):**
```wgsl
// BT.709 Limited Range (Studio/TV: Y ∈ [16,235], Cb/Cr ∈ [16,240]) -> Full RGB [0,1]
fn yuv709_limited_to_rgb(y_f: f32, u_f: f32, v_f: f32) -> vec3<f32> {
    let y = y_f - (16.0 / 255.0);
    let u = u_f - (128.0 / 255.0);
    let v = v_f - (128.0 / 255.0);
    let r = 1.16438356 * y + 1.79274107 * v;
    let g = 1.16438356 * y - 0.21324861 * u - 0.53290933 * v;
    let b = 1.16438356 * y + 2.11240179 * u;
    return clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
}

// BT.709 Full Range (PC/JPEG: Y, Cb, Cr ∈ [0,255]) -> Full RGB [0,1]
fn yuv709_full_to_rgb(y_f: f32, u_f: f32, v_f: f32) -> vec3<f32> {
    let y = y_f;
    let u = u_f - (128.0 / 255.0);
    let v = v_f - (128.0 / 255.0);
    let r = y + 1.57480000 * v;
    let g = y - 0.18732427 * u - 0.46812427 * v;
    let b = y + 1.85560000 * u;
    return clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
}
```
*(Fixed-point sanity check: white `(235, 128, 128)` → `y = 219/255`, `1.16438356 × 219/255 = 1.000000`; black `(16, 128, 128)` → `0.000000`. Note: SD video <720p often uses **BT.601** `K_R=0.299, K_B=0.114`—pass a `color_space` uniform flag derived from stream metadata!)*

#### `R8Unorm` + `Rg8Unorm` Textures vs. Packed `array<u32>` Storage Buffer

| Dimension | Bi-Planar Textures (`R8Unorm` Y + `Rg8Unorm` UV) | Packed `array<u32>` Storage Buffer (Single Contiguous NV12 Blob) |
| :--- | :--- | :--- |
| **Chroma Upsampling** | **Hardware bilinear** via `textureSampleLevel(texUV, linear_sampler, uv, 0.0)` in 1 cycle; crisp red/blue edges | Nearest-neighbor trivial; bilinear requires 4 manual fetches + bit-shifts + `mix()` |
| **2D Cache Locality** | Swizzled/tiled hardware L1/L2 texture cache (ideal for downstream blur/warp/scale) | 1D row-major linear layout (worse vertical locality unless tiled in `var<workgroup>`) |
| **Upload Stride / `256 B` Rule** | `copy_buffer_to_texture` enforces `COPY_BYTES_PER_ROW_ALIGNMENT = 256` (**1080p trap:** `1920 % 256 = 128` → MUST pad both Y `1920×1B` and UV `960×2B` rows to `2048 B`! `1280` & `3840` are exact multiples). `queue.write_texture` pads internally automatically. | **Zero row padding:** upload raw `W * H * 3 / 2` bytes directly from FFmpeg pipe via a single `queue.write_buffer` (requires `W` multiple of 4). |
| **Zero-Copy Hardware Decode** | **Direct match:** `CVPixelBuffer`/`IOSurface` (Metal), `ID3D11Texture2D` (DX12), and `DMA-BUF` (Vulkan) expose NV12 directly as `R8Unorm` + `Rg8Unorm` views via `wgpu-hal` | Cannot zero-copy hardware-decoded tiled video surfaces without a GPU copy |

**Exact Chroma Siting Coordinates (for `textureSampleLevel` on `Rg8Unorm`):**
- **Left-sited (H.264 / HEVC / MPEG-2 / BT.709 default from D3D11VA & VideoToolbox):**
  `uv = vec2<f32>((f32(x) + 1.0) / f32(W), (f32(y) + 0.5) / f32(H))` *(exact horizontal alignment on even columns + 75%/25% vertical MPEG-2 interpolation!)*
- **Center-sited (MPEG-1 / JPEG):** `uv = (vec2<f32>(x, y) + 0.5) / vec2<f32>(W, H)`
- **Top-left-sited (BT.2020 / UHD HDR):** `uv = (vec2<f32>(x, y) + 1.0) / vec2<f32>(W, H)`

#### Platform & Unified-Memory Quirks
- **Intel UHD (Integrated Vulkan/DX12):** Shares system RAM, yet its sampler **cannot** read linear CPU memory directly—the driver blitter must swizzle linear staging buffers into Intel's proprietary tiled layout (which is why 256-byte row alignment matters). Double-buffer two staging rings so frame `N+1` decodes while frame `N` uploads.
- **Apple Silicon (M1–M4 Metal UMA):** Physically coherent unified memory makes `queue.write_texture` and mapped staging buffers fast (zero PCIe hop), though `wgpu` still enforces the 256-byte rule on `copy_buffer_to_texture`. For true zero-copy, wrap `VideoToolbox` `CVPixelBuffer` (`IOSurface`) planes directly with `[MTLDevice newTextureWithDescriptor:iosurface:plane:]` via `wgpu-hal`.
- **Windows / Linux Zero-Copy Path:** Windows `d3d11va` → shared NT handle (`ID3D12Device::OpenSharedHandle`) into `wgpu-hal` DX12; Linux `vaapi` → `DMA-BUF` FD via `VK_EXT_external_memory_dma_buf` + `wgpu-hal` Vulkan.
- **Recommendation for Stage 2:** Step 1 (immediate): FFmpeg `-hwaccel d3d11va`/`videotoolbox` piping `-pix_fmt nv12` into `R8Unorm` + `Rg8Unorm` via `queue.write_texture` (zero manual padding, hardware bilinear chroma, fused NV12→BT.709→color-grade in ONE Schrimp WGSL pass!). Step 2 (4K60 zero-copy): replace FFmpeg stdout pipe with in-process `libavcodec` + `wgpu-hal` external texture import.

---

### 2.5 GPU Workgroup Shared Memory (`@shared` / WGSL `var<workgroup>`)

**Goal:** Enable tiled 2D convolutions (Gaussian blur, unsharp mask, LUTs), image histograms/scopes (vectorscope/waveform), and parallel reductions inside Schrimp `gpu fn` kernels with zero barrier deadlocks and zero bank conflicts.

#### WGSL Constraints & Schrimp v0.4 Lowering Spec
1. **Guaranteed Hardware Budget (`maxComputeWorkgroupStorageSize`):**
   - WebGPU spec guaranteed floor is **`16,384 bytes` (16 KB)** per workgroup (desktop NVIDIA/AMD/Apple Silicon typically allow `32–48 KB`, requiring explicit `required_limits` opt-in).
   - **Schrimp Compile-Time Check (`GPU004`):** Sum the static byte size of all `@shared` arrays in a `gpu fn`. Error if `> 16,384 B` unless annotated `@workgroup_mem(32768)` (which propagates into generated `wgpu` device limit requests).
   - *Practical tile math:* A `16×16` workgroup doing a `radius=2` blur needs a `20×20` halo tile of `vec4<f32>` = `400 × 16 B = 6,400 B` (fits easily in 16 KB with `2×` occupancy!). A `32×32` tile with `radius=4` (`40×40 × 16 B = 25,600 B`) **exceeds** the 16 KB floor and will fail default WebGPU validation!
2. **Strict Compile-Time Uniformity Analysis (`workgroupBarrier()` / `storageBarrier()`):**
   - WGSL rejects **any** `workgroupBarrier()` reachable after a thread-divergent branch (`if gid_x >= width { return; }` before a barrier is a **fatal Naga/Tint validation error**!).
   - **Critical Footgun for 2D Image Tiles:** You **cannot** early-return out-of-bounds edge threads before populating shared memory and calling `workgroupBarrier()`. Instead:
     1. All threads participate in the halo load (clamping out-of-bounds coordinates `min(coord, dims - 1)`),
     2. All threads hit `workgroupBarrier()` unconditionally in uniform control flow,
     3. Guard only the final `textureStore` / output buffer write with `if gid_x < width && gid_y < height`.
   - Upgrade Schrimp's `GPU002` checker to specifically detect early `ret` inside non-uniform `if` preceding `barrier()` and emit a `MachineApplicable` fix hint showing the clamped-load pattern.
3. **32-Bank Shared Memory Conflicts:**
   - Hardware shared SRAM uses **32 banks × 4-byte words**. Power-of-two inner strides (`array<f32, 32>` or `32×32` tiles) cause 32-way serialization on column reads.
   - **Schrimp `SharedTile[T, H, W]` Sugar:** Auto-pad row stride from `W` to `W + 1` (e.g., `32 → 33` for `f32`, or XOR swizzle `(row ^ col)`) inside `codegen_wgsl.rs`, eliminating bank conflicts transparently while exposing normal `tile[y][x]` syntax.
4. **Atomic Histograms & Reductions:**
   - For video scopes/histograms (256-bin RGB parade/luma histogram), declare `@shared bins: [atomic[u32]; 256]`, zero collaboratively, `barrier()`, `atomic_add` into workgroup SRAM (10–30× faster than global VRAM atomics), `barrier()`, then flush once per bin to global output.

---

## 3. Competitor Native Media/Studio Shells & The WebView-over-`wgpu` Airspace Problem

### 3.1 Desktop Media & Creative Shell Comparison (2025–2026)

| Shell / App Stack | Rendering Architecture | Binary / Installed Size | Idle RAM (Empty / App) | Active 1080p/4K Video Playback Latency | Key Strengths & Structural Pitfalls |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Stage 2 Native Shell (`wgpu` + `winit` + Schrimp WGSL)** | Direct Vulkan/DX12/Metal GPU compute + blit; optional split-pane OS WebView | **`4.7 MB`** native bin (+ optional WebView loader) | **~25–50 MB** (GPU viewport only); ~90–140 MB with OS WebView chrome | **~2.5 ms GPU grade+blit** (398 FPS); <16 ms target with NV12 + hwaccel | 76× smaller than Electron dist; zero Chromium bloat; must manage WebView/GPU layout boundary carefully |
| **Tauri 2 (`wry` + `tao`)** | Rust backend + OS WebView (`WebView2` / `WKWebView` / `WebKitGTK`) | **3–15 MB** installer | **40–80 MB** idle | WebView `<video>` / WebGPU limited by IPC & OS WebView gaps (Linux WebKitGTK lags WebGPU) | Tiny binaries & mobile support; **cross-OS WebView fragmentation** + Windows HWND airspace trap when mixing native `wgpu` |
| **Electron 43** *(Chromium 150, Node 24.17, V8 15.0, 2026)* | Bundled Chromium (Blink/Skia/Dawn) + Node.js; WebCodecs + WebGPU stable | **60–90 MB** zipped; **150–360 MB** unpacked | **100–200 MB+** (improved via Node snapshots & V8 bytecode cache); **400 MB–1 GB+** active | Good with WebCodecs `importExternalTexture` (`GPUExternalTexture`), but multi-process IPC + GC jitter under heavy timelines | Unified Chromium DevTools/CSS/a11y; massive bundle/RAM tax; last series supporting 32-bit platforms |
| **Zed GPUI** | Pure Rust GPU-native retained/immediate hybrid (Metal/Vulkan/DX11/`wgpu` + Taffy flexbox) | **10–70 MB** (40–70 MB full IDE with grammars/Wasm) | **10–30 MB** idle (**70–76% less RAM** than Electron ports) | Sub-8.33 ms (120 FPS) direct GPU frames; zero GC pauses | Unmatched native smoothness & RAM; **no HTML/CSS/npm UI ecosystem**, pre-1.0 API churn, custom a11y/IME burden |
| **DaVinci Resolve** | C++ + **Qt** UI + deep GPU node pipeline (**CUDA** / **Metal** / OpenCL) | **~3–5 GB** installed | **1–2 GB+** idle; **16–64 GB** recommended active | Industry gold standard (<1 frame scrub on intra/proxy/VRAM-cached media) | Full GPU-resident VRAM pipeline; heavy workstation footprint; OpenCL notably trails CUDA/Metal |
| **CapCut Desktop** | Native **C++** core engine (+ Wasm build for web) + hybrid Qt/native UI + HW decode (NVDEC/QuickSync/VideoToolbox) | **200–400 MB** installer; **1–3 GB+** installed (codecs + local AI models) | **400–800 MB** idle; **1.5–4 GB+** editing | Very fast consumer H.264/HEVC scrub via aggressive HW decode + auto-proxy RAM cache | Proves winning consumer formula: **native C++/Rust media core + OS HW decode + lightweight proxy cache** |

### 3.2 Deep Dive: The Windows & macOS WebView-over-`wgpu` Airspace Problem

Attempting to float a transparent HTML/CSS toolbar (e.g., timeline overlays, modal dialogs, tooltips) inside an OS WebView *directly on top of* a `wgpu` video viewport inside a single native window triggers severe OS compositor traps:

#### Windows (`wry` / WebView2 + `wgpu` DX12/Vulkan)
1. **The Classic Win32 HWND Airspace Rule:** By default, `wry` creates WebView2 via `CreateCoreWebView2Controller` as a Win32 child `HWND` (`msedgewebview2.exe`). Win32 child HWNDs occupy an **opaque absolute Z-plane** managed by `USER32`—they always punch through or clip a parent window's `wgpu` swapchain. You **cannot** alpha-composite `wgpu` over WebView2, and transparent WebView2 *over* `wgpu` breaks hardware flip-model swapchains or drops clicks.
2. **Async Split-Pane Resize Tearing:** Because WebView2 renders out-of-process via COM/IPC, dragging a split-pane divider updates the `wgpu` viewport synchronously while the child `HWND` lags by 1–3 frames, producing black/white flashing gutters.
3. **DirectComposition (`ICoreWebView2CompositionController`) Trap:** Switching WebView2 to DirectComposition visual-tree mode removes raw HWND clipping, *but* `wry` does not cleanly expose unified DirectComposition + `wgpu` swapchain sharing out of the box, and mixing premultiplied vs. straight alpha + custom pointer/IME hit-testing introduces high maintenance complexity.
4. **Windows GNU Toolchain Quirk:** Building `wry` on `x86_64-pc-windows-gnu`/`gnullvm` requires shipping `WebView2Loader.dll` beside the executable (whereas MSVC release CI links it statically).

#### macOS (`wry` / `WKWebView` + `wgpu` Metal `CAMetalLayer`)
1. **Unified Layer Tree — Better Airspace, Subtle Sync Bugs:** Because both `WKWebView` and `wgpu` (`CAMetalLayer`) share AppKit's Core Animation layer tree, macOS supports overlapping/adjacent subviews far better than Win32 HWNDs.
2. **Stale-Frame Compositor Freeze:** Production Tauri 2 / `wry` apps report that rapid split-pane collapses or heavy DOM+Metal concurrent updates can freeze `WKWebView`'s presentation layer on a stale frame while JS/DOM keeps running underneath.
3. **Coordinate Inversion (`isFlipped`):** AppKit defaults to bottom-left origin (`isFlipped = false`), while web/wgpu uses top-left; mixing unflipped container `NSView`s breaks divider hit-testing and mouse coordinates.

#### Concrete Architectural Prescription for Stage 2 Native Video Shell
1. **Default Layout — Strict Non-Overlapping Split-Pane Child Surfaces (Zero Airspace Conflicts):**
   - Partition the native `winit`/`tao` window into **disjoint rectangles**: top-center dedicated `wgpu` child `HWND` (Windows) / dedicated `NSView`+`CAMetalLayer` (macOS) for the 120 FPS NV12 video viewport, surrounded by non-overlapping `wry` WebView sub-bounds for inspector/controls/chat panels.
   - Render lightweight video-canvas overlays (playhead guides, safe-zone crop boxes, transform gizmos, timecode HUD) **directly inside `wgpu`** (using Schrimp shaders / instanced 2D quads)—never via HTML DOM floating over video!
2. **If Floating Web Overlays (Modals/Menus) Are Mandatory on Windows:**
   - Use the **Two-Window Strategy** (sync'd frameless child popup window positioned over the host window) rather than fighting `ICoreWebView2CompositionController` alpha/hit-test hacks.
3. **Resize & Compositor Hygiene:**
   - **Debounce/coalesce** split-pane divider bounds updates (`requestAnimationFrame` / 16 ms tick) to prevent WebView2 IPC tearing on Windows and `WKWebView` presentation stalls on macOS.
   - Enforce `isFlipped = true` on macOS container `NSView`s and invalidate `needsDisplay` on pane show/hide transitions to defeat stale-frame freezes.
   - Keep `wgpu` swapchain decoupled from WebView IPC so scrubbing/playback never blocks on JS GC or DOM layout.

---

## 4. Top 8 Actionable Gaps & Upgrades to Add to `CHECKLIST.md`

Based directly on what **MoonBit 1.0, Mojo 1.0 OSS, NVIDIA `cuda-oxide` 0.5, Bend 2, Khronos Slang, Zig 0.15, Odin, Vale/Valen, Austral, Tauri 2, and Zed GPUI** do better right now, we should promote these 8 concrete upgrades into `CHECKLIST.md`:

1. **Inline Snapshot / Expect Testing (`inspect(val, "...")` + `schrimp test --update`)** *(from MoonBit 1.0)*
   - **Why:** Eliminates LLM boilerplate/hallucination when writing complex structural assertions; gives coding agents a 1-command self-synchronizing oracle loop alongside `--json` diagnostics.
2. **Outline-First `declare` Skeleton Blocks for Agent Planning** *(from MoonBit 1.0)*
   - **Why:** Lets an architect agent or human author lock module signatures, types, and `req`/`ens` contracts as `declare fn ...` stubs that compile-check before implementation agents fill bodies—preventing cross-file signature drift.
3. **First-Class `SoaVec[T]` (`@soa`) & Vector Swizzling (`.xy`, `.rgb`, `.zyx`)** *(from Odin)*
   - **Why:** Media timelines, particle systems, and frame metadata need Structure-of-Arrays cache-line / SIMD / GPU coalescing without forcing developers to manually maintain 6 parallel `Vec`s; vector swizzling unifies CPU and WGSL shader ergonomics.
4. **Automatic Differentiation for GPU Kernels (`@diff` Forward/Reverse AD on `gpu fn`)** *(from Khronos Slang `Slang.D` & Mojo)*
   - **Why:** Differentiable video/image ops (neural color grading, optical flow, custom PyTorch `@torch_op` layers) require backward passes; Slang proved clean first-class shader AD beats hand-written gradients and unlocks Python ML adoption.
5. **Static GPU Proof-Gate Backend (`@verify(drf, uniform, bounds)` → SMT / Lean 4 Export)** *(from NVIDIA `cuda-oxide` 0.5 & Bend 2 `LAWS`)*
   - **Why:** Upgrades our verification roadmap from pure runtime fuzzing to a compile-time proof gate that mathematically rejects AI-hallucinated GPU data races/barrier deadlocks AND safely elides inner-loop GPU bounds checks.
6. **Unmanaged / Explicit-Allocator Collection Discipline + `DebugAllocator` Leak Trap in DST** *(from Zig 0.14–0.15)*
   - **Why:** Keeping `Arena[T]` and `Vec[T]` free of redundant hidden allocator pointers reduces struct sizes and pairs with a deterministic leak-detecting allocator inside `schrimp test --dst` (plus cross-arena debug ID checks & deterministic map hashing).
7. **Full NV12 Hardware-Decode Compute Spec (`R8Unorm`+`Rg8Unorm`, Exact BT.709/BT.601 Matrix, `256 B` Row-Pitch Guard, Zero-Copy `wgpu-hal` Interop)** *(closing the Stage 2 gap vs. DaVinci Resolve / CapCut / WebCodecs)*
   - **Why:** Cuts 1080p/4K frame upload bandwidth by `2.67×`, enforces exact `128/255` neutral chroma & left-sited bilinear UV coordinates, prevents the 1080p `1920 % 256 = 128` row-pitch crash, and defines the exact zero-copy path (`IOSurface` / `D3D11Texture2D` / `DMA-BUF`).
8. **Airspace-Safe Hybrid Shell Layout & Compositor Hardening (Disjoint Split-Pane Child Surfaces + In-`wgpu` Video Overlays + Resize Debounce)** *(from Tauri 2 / `wry` post-mortems & Zed GPUI)*
   - **Why:** Prevents wasting weeks fighting Win32 WebView2 HWND airspace violations, DirectComposition alpha mismatches, and macOS `WKWebView`+`CAMetalLayer` stale-frame freezes during Stage 2 desktop shell integration.
   - *(Bonus synergy with existing `CHECKLIST.md` §1)*: Upgrade `schrimp query grammar --ebnf` toward **semantics-/type-aware token pruning** (MoonBit 1.0 pattern) so constrained LLM decoding prunes undefined symbols and ill-typed expressions, not just syntax errors.

---

## 5. Selected Public References (2025–2026)
- MoonBit 1.0 RC / 1.0, `declare`, `inspect`, `moon prove`, & Native Backend: `moonbitlang.com` (2025–2026)
- Modular Mojo 1.0 (Aug 11, 2026), Apache 2.0 Open Source (Aug 18, 2026), & Qualcomm Acquisition (Jun–Jul 2026): `modular.com`, `phoronix.com`, `mojolang.org`
- Zig 0.14 & 0.15 Release Notes (Incremental Compilation, Unmanaged Containers, `SmpAllocator`/`DebugAllocator`): `ziglang.org` (2025)
- NVIDIA `cuda-oxide` 0.3–0.5 (Stable Rust, Pliron IR, Lean 4 `#[verify]`, `cutile-rs`): `nvidia.com`, `phoronix.com`, `github.com` (2026)
- `Rust-GPU/rust-gpu` Community Fork (post-Oct 2025 Embark Archive) & Tracel AI `CubeCL` / Burn 0.20: `github.com/Rust-GPU`, `github.com/tracel-ai/cubecl`
- Khronos Group Slang Shading Language & `Slang.D` / `slangpy`: `shader-slang.org`, `khronos.org`
- Bend 2 (`bendlang/bend`, `LAWS` proof-gate & `checker-eval`): `bend-lang.com`, `github.com/bendlang`
- Vale Archive → Valen (`ValeLang/Vale`, Generational References & Higher RAII): `verdagon.dev`, `github.com/ValeLang`
- Austral Linear Types & Linearity Checker Design (~600 LOC): `austral-lang.org`, `borretti.me`
- Odin Language (`#soa`, `core:math/linalg/glsl`, `vendor:`): `odin-lang.org`
- Generational Arenas (`slotmap`, `thunderdome` 8-byte `NonZero` keys): `docs.rs/slotmap`, `github.com/LPGhatguy/thunderdome`
- Deterministic Simulation Testing (FoundationDB, TigerBeetle, Antithesis): `martinfowler.com`, `tigerbeetle.com`, `antithesis.com`
- WebGPU/WGSL Specification (`var<workgroup>`, `maxComputeWorkgroupStorageSize`, Uniformity Analysis, `COPY_BYTES_PER_ROW_ALIGNMENT`): `w3.org/TR/WGSL`, `docs.rs/wgpu`
- ITU-R BT.709-6 YCbCr ↔ RGB Conversion & Hardware Zero-Copy (`IOSurface`/`D3D11`/`DMA-BUF`): `wgpu` / Dawn External Texture docs
- Desktop Shells: Electron 43 (Chromium 150, Node 24.17), Tauri 2 (`wry` WebView2 / `WKWebView` airspace & compositor issues), Zed GPUI, DaVinci Resolve, CapCut Desktop
