# Schrimp (`.smp`) — Master Research-to-Execution Checklist

> **Living document:** Synthesized directly from all 11 foundational research tracks (`research/01..11`) and our real-world desktop AI video studio proving ground. Whenever we discover a new compiler edge case, hardware quirk, OS linking requirement, competitor insight, or architectural gap during implementation, it gets logged directly into **Section 8 (Discovered During Build)** and promoted into active tasks.
>
> **Legend:** `[x]` Done & Verified · `[-]` In Progress · `[ ]` Planned

---

## 1. Core Syntax, Lexer, Parser & Compact Wire Mode (Tracks 4, 6, 10)
- [x] **LL(1) brace-delimited grammar** with zero whitespace sensitivity and zero turbofish (`::<T>`)
- [x] **Dual lossless views (`schrimp fmt --compact` / `--human`)** saving ~25–36% LLM tokens
- [x] **BPE wire-token estimator (`schrimp query tokens`)** for empirical compactness tracking
- [x] **Strict ≤35 hard-keyword budget with contextual keywords** (`out`, `cap`, `req`, `ens`, `inv`, `spec`, `sealed`, `plugin`, `interface`, `supervise`, `type`, `trait`, `impl`, `extern`, `comptime`, `loop`)
- [x] **Dual CLI binary names (`schrimp` + 3-letter alias `smp`)** sharing one `lib.rs` crate (zero warnings)
- [x] **Multi-file module resolution (`use mod::{sym1, sym2};`)** with cycle detection (`MOD001`) and `pub` visibility enforcement (`IMP002`, `IMP003`) *(verified in v0.3)*
- [x] **Generics & trait-bounded polymorphism** (`struct Pair[A, B]`, `fn clamp_val[T: Ord + Copy](x: T, lo: T, hi: T) T`) without C++ template errors or turbofish *(verified in v0.4)*
- [ ] **Outline-first `declare` spec skeletons** for multi-agent planning *(Track 11 — MoonBit 1.0 pattern)*
- [ ] **Inline snapshot / expect testing (`inspect(val, "...")` + `schrimp test --update`)** *(Track 11 — MoonBit 1.0 pattern)*
- [ ] **Pure sandboxed `comptime`** (zero I/O, replacing all procedural macros)
- [ ] **Structural open records (`struct Msg { role: str, ..rest }`)** for shifting AI/JSON API payloads (Track 9)
- [ ] **Zero-copy multidimensional stride slicing (`a[1..5, ::2]`)** & broadcasting (Track 9)
- [ ] **XGrammar 2 / Semantics- & Type-Aware Token Pruning (`schrimp query grammar --ebnf`)** for code-span-only constrained LLM generation (Tracks 6, 11)

---

## 2. Memory Safety, Ownership, Reactivity & Concurrency (Tracks 2, 8, 9)
- [x] **Mutable Value Semantics (MVS) `noalias` checker (`OWN001`)** — zero `'a` lifetime calculus
- [x] **Move invalidation (`OWN002`)** & immutable mutation guard (`OWN003`)
- [x] **Second-class lexical borrows (`OWN004`)** — forbid storing raw borrowed slices `[]T` inside structs
- [x] **Explicit `copy(x)`** for heap values (forbids silent O(N) `.clone()` spam)
- [x] **Built-in reactive `Signal[T]` primitive** (`.get()`, `.set()`, `.version()`) for borrow-free UI/graph state (Track 9)
- [x] **Crash-isolated fault boundary (`supervise { ... } on_err { ... }`)** inspired by Erlang/Elixir (Track 9)
- [x] **Generational `Arena[T]` + `Id[T]` handles** (`NonZeroU32` 8-byte niche-optimized keys, permanent slot retirement on exhaustion, epoch-bumped `clear()` ABA protection) *(verified in v0.4)*
- [x] **Opt-in `@linear` handles** (`LIN001` drop leak, `LIN002` branch imbalance, `LIN003` loop consume, `LIN004` `?` early-return guard + `consume(move x)`) *(verified in v0.4)*
- [x] **Deterministic Simulation Testing runtime (`schrimp test --dst --seed=N`)** swapping `Clock` & SplitMix64 `Rng` capabilities for 100% reproducible replay *(verified in v0.4)*
- [ ] **Dense swap-remove `DenseArena[T]` (GPU-uploadable contiguous storage) + debug cross-arena ID guard** *(Track 11 — Vale/Thunderdome pattern)*
- [ ] **Full DST fault-injection suite:** deterministic map hashing (`FxHash`/ordered maps), strict IEEE-754 mode, `buggify()` swarm profiles, and Zig-style `DebugAllocator` leak trap *(Track 11)*
- [ ] **Zero-color concurrency (`cap io: Io` / `cpu.scope`)** monomorphized across OS threads, `io_uring`, and single-threaded DST without `async`/`await` coloring or `Send`/`Sync` bounds

---

## 3. GPU Compilation, Shaders & Hardware Execution (Tracks 3, 5)
- [x] **Unified host + `gpu fn` syntax in one `.smp` file**
- [x] **Static GPU safety checks:** host capability ban (`GPU001`), O(N) WGSL barrier uniformity check (`GPU002`), `@ref` CPU reference validation (`GPU003`)
- [x] **Portable WGSL compute codegen (`--target=wgsl`)** with per-kernel standalone `@group(0)` files, multi-kernel `@group(k)` isolation, and automatic 16-byte uniform struct padding
- [x] **Native hardware GPU runner (`schrimp-gpu` via `wgpu`)** executing real Schrimp `.wgsl` kernels on Vulkan/DX12/Metal silicon
- [x] **Differential CPU `@ref` vs. Hardware GPU precision oracle** measuring max channel error (LSB/ULP), SQNR (dB), and exact pixel diff counts
- [x] **`schrimp test --gpu`** validating every `gpu fn` directly against real GPU drivers
- [x] **Built-in `Vec2`/`Vec3`/`Vec4` + trig/sqrt/smoothstep math stdlib + `@gpu_helper` shared CPU/GPU functions** with 1:1 CPU & GPU WGSL parity *(verified in v0.3)*
- [x] **2D compute workgroups (`@workgroup(16, 16)` + `gid_x`/`gid_y`/`lid_x`/`lid_y`)** for image/video/SDF kernels *(verified in v0.3–v0.4 on Intel UHD Vulkan)*
- [x] **Workgroup shared memory (`@shared(tile, T, N)` → WGSL `var<workgroup>`)** with compile-time **16 KB WebGPU portable floor check (`GPU004`)** & uniform barrier guard *(verified on Intel UHD Vulkan in v0.4)*
- [ ] **Auto `+1` bank-conflict-free `SharedTile` stride padding (`32 → 33`)** & Descend-style disjoint `View` splitting *(Tracks 3, 11)*
- [ ] **GPU 2D/3D texture & sampler types (`Tex2D`, `Tex3D`, `StorageTex2D`)** (`R8Unorm`/`Rg8Unorm` hardware bilinear NV12 & 3D SDF volumes)
- [ ] **First-class `SoaVec[T]` (`@soa`) & vector swizzling (`.xy`, `.rgb`, `.zyx`)** *(Track 11 — Odin pattern)*
- [ ] **Shader automatic differentiation (`@diff` forward/reverse AD on `gpu fn`)** *(Track 11 — Khronos Slang / Mojo pattern)*
- [ ] **Tier-2 `plane` warp/subgroup collectives** (`plane::shuffle`, `plane::reduce_sum`, `plane::ballot`)
- [ ] **Tier-3 `unsafe gpu` + direct PTX/NVVM, AMDGPU, and Metal 4 `MTLTensor` lowering** (Tensor Core `tile::mma`)
- [ ] **Host–Device `gpu.graph(|g| ...)` DAG capture** lowering to CUDA Graphs / Metal 4 / Vulkan command buffers
- [ ] **Static GPU Proof-Gate (`@verify(drf, uniform, bounds)` → SMT / Lean 4 export)** + adversarial shape fuzzing (`TILE±1`, primes, `NaN`/`Inf`) *(Tracks 5, 11 — NVIDIA `cuda-oxide` 0.5 / Bend 2)*

---

## 4. Security, Sealed Specs & Agent-Native CLI / ACI (Tracks 4, 5, 8, 10)
- [x] **Zero Ambient Authority (`CAP001`)** — ban global `fs_read`, `net_fetch`, `env_get`, `sys_exec`
- [x] **Sealed Specs (`sealed spec S { ... }`)** enforcing signature, return type, capability ceiling (`CAP002`), and non-weakening contracts (`SPEC001–SPEC006`)
- [x] **Package Capability Manifest (`Schrimp.toml` `[caps] allow = [...]`)** enforcing `CAP003` + edition validation (`MAN001`)
- [x] **Sub-50ms structured JSON diagnostics (`schrimp check --json` — currently ~1 ms!)** with byte spans & `Applicability` tags
- [x] **Deterministic zero-LLM auto-fix (`schrimp fix --apply-safe --json`)** repairing `OWN003` + Go 1.26-inspired `@fix_inline` API migrations (`DEP001`)
- [x] **Compiler-as-Oracle introspection (`schrimp query layout | graph | tokens`)** with C-ABI byte offsets and 16-byte GPU alignment flags
- [ ] **True incremental Salsa / `InternPool` query database** keeping `<50ms` checks at 100k+ LOC
- [ ] **Dedicated Typed Mid-IR + Cranelift JIT dev backend** (`schrimp dev --hot` `<50ms` jump-table live reload preserving app state, Track 9)
- [ ] **Direct LLVM AOT backend + optional MLIR GPU bridge** (removing `rustc` intermediary in Phase 3–4)
- [ ] **Cryptographically lockable `Schrimp.lock` + hermetic content-addressed build cache** (Track 8)

---

## 5. Polyglot Interop, Optimization & Zero-Dependency Distribution (Tracks 6, 9, 10)
- [x] **Release static bounds-check hoisting (`0..end` & `base + k`)** — safe upfront `assert!` eliminating inner-loop bounds checks for LLVM auto-vectorization
- [x] **WebAssembly SIMD128 (`-C target-feature=+simd128`)** + auto-generated zero-dep `.mjs` wrapper (`loadSchrimpWasm`)
- [x] **Native C-ABI shared libraries (`lib*.{dll,dylib,so}`) + zero-dep Python `ctypes` wrapper (`--target=py`)** with `--native-cpu` AVX2/NEON tuning
- [x] **Stable cross-language plugin ABI (`plugin interface` → `--target=wit`)** emitting WebAssembly Component Model `.wit` interfaces
- [x] **Automated 3-OS GitHub Actions CI (`macos-latest` Apple Silicon, `windows-latest`, `ubuntu-latest`)** guaranteeing zero-Mac cross-platform compatibility
- [ ] **Bundled C header parser (`extern "c" "header.h"`)** without requiring `libclang` (Zig/Aro model, Track 6)
- [ ] **Zero-copy PyTorch / NumPy DLPack & `abi3` wheel export (`@py_export` / `@torch_op`)** (Track 6)
- [ ] **First-class `f16` / `bf16` / `f8e4` / `f8e5` hardware storage & arithmetic** (beyond f32 promotion)
- [ ] **Explicit portable SIMD vector intrinsics (`f32x4`, `u8x16`)** & multi-threaded CPU execution (`cpu.parallel_for`)
- [ ] **Prebuilt release binary distribution** (`schrimp` + `smp` + `schrimp-gpu` for macOS arm64, Windows x64, Linux x64)

---

## 6. Agent Benchmarks & Evaluation Arena — EVLA (Tracks 1, 7)
- [x] **Real-world Studio Slice A & Slice B head-to-head benchmarks** (JS vs Python vs Schrimp Wasm+SIMD128 vs Native AVX2 vs Real Vulkan GPU, all zero-diff verified)
- [ ] **60-task EVLA benchmark harness** across CPU systems, concurrent/DST, and GPU kernel tiers with `Rust-Alpha` / `CUDA-Alpha` controls
- [ ] **Pass@1 / Pass@k, total token cost, repair-loop count, and anti-reward-hacking sealed-spec audit** across Claude, GPT, and Gemini off-the-shelf models
- [ ] **Publish reproducible EVLA leaderboard & dataset** on `schrimp.pages.dev`

---

## 7. Stage 2 Hybrid Native GPU Shell & Studio Proving Ground
- [x] **Slice A wired live into PatchWork fork (`js/schrimp-accel.js` → `js/node-organizer.js`)** — lazy-loaded in canvas stage, 0-diff vs JS, 982/982 MCP tests + 12 collab suites green
- [x] **Slice B wired live into PatchWork headless EDL (`video-editor/core/render_edl.py`)** — 75.9× faster `remap_words`, 0.0 diff vs Python
- [x] **Stage 2 Native `wgpu` + `winit` Desktop Viewport Prototype (`4.59 MB` binary vs `356.9 MB` Electron 43 dist)** — running Schrimp `.wgsl` at `424.8 FPS` (1080p) with zero CPU pixel readback
- [x] **Stage 2 Upgrade: Live FFmpeg 1080p MP4 decode → GPU upload → Schrimp v0.3 2D Color-Grading WGSL shader → GPU Blit + Studio Control Bridge** *(verified: `4.68 MB` binary, `398.1 FPS` GPU color-grade+blit, `243.3 FPS` with 8.3 MB frame upload, `85.2 FPS` full end-to-end live 1080p H.264 MP4 decode+grade+blit!)*
- [x] **NV12 YUV upload + Schrimp v0.4 Fused BT.709 YUV→RGB + 2D Color Grade WGSL shader + `--hwaccel` flag** *(verified on Intel UHD Vulkan: 2.67× smaller frame transfer; **1080p 207.6 FPS** (+64.5% vs RGBA), **4K UHD 67.0 FPS** (+2.50× vs 26.8 FPS RGBA — real-time 4K60+!), `106–115 dB` SQNR differential oracle PASS)*
- [ ] **Airspace-safe embedded OS-native WebView (`wry` WebView2 / macOS `WKWebView`)** using **disjoint non-overlapping split-pane child surfaces** + in-`wgpu` HUD/gizmos + 16 ms resize debounce *(Track 11 — Tauri 2 / Zed GPUI pattern)*
- [ ] **In-process `libavcodec` + zero-copy `wgpu-hal` hardware decode surface interop** (`ID3D11Texture2D` on Windows, VideoToolbox `CVPixelBuffer`/`IOSurface` on macOS Metal, `DMA-BUF` VA-API on Linux — eliminating the pipe readback stall we measured for 4K120!)
- [ ] **Port PatchWork Slice C:** real-time timeline scrubber + multi-track compositor graph + audio mixer in Schrimp

---

## 8. Discovered During Build (Live Engineering Findings Log)
Real issues and architectural lessons uncovered while building Schrimp & Stage 2—tracked here so nothing is lost:

1. **[Resolved — v0.1/v0.2] Linux Python `.so` import shadowing:** Emitting `foo.so` alongside `foo.py` caused Python on Linux to try loading `foo.so` as a CPython extension (`PyInit_foo`) instead of importing `foo.py`. **Fix:** Prefix all cdylibs with `lib` (`libfoo.{dll,dylib,so}`).
2. **[Resolved — v0.2] Multi-kernel WGSL symbol & binding collisions:** Emitting multiple `gpu fn` kernels into one `.wgsl` file caused Naga/wgpu validation errors when `struct Params` and `@group(0) @binding(0)` collided. **Fix:** Emit unique `@group(k)` + `Params_<kernel>` in combined `.wgsl` AND emit standalone `@group(0)` `<stem>_<kernel>.wgsl` files per kernel.
3. **[Resolved — v0.2] DX12 / Vulkan / Metal 16-byte uniform struct padding:** Uniform buffers with 1–3 scalar fields fail validation unless padded to 16-byte multiples. **Fix:** `codegen_wgsl.rs` auto-appends `_padN: u32` fields to every `Params` struct.
4. **[Resolved — v0.2] Windows MSVC-free `wgpu` / `winit` compilation (`dlltool.exe: CreateProcess`):** `windows-sys` `raw-dylib` fails on `x86_64-pc-windows-gnu` without MSYS2 `as.exe`. **Fix:** Target `x86_64-pc-windows-gnullvm` linked via bundled `rust-lld` (`gcc-ld/ld.lld.exe` + `-C linker-flavor=ld` + self-contained libs) — 100% MSVC-free! *(Follow-up: document/automate this in `schrimp build` & CI for Windows contributors without Visual Studio.)*
5. **[Resolved — v0.2] PatchWork `render_edl.py` half-open `[a, b)` cut semantics:** Caught a subtle boundary mismatch (`<=` vs `<`) during live equivalence testing. **Rule added:** Always run differential equivalence tests against real boundary values (`t == a`, `t == b`), not only interior points.
6. **[Resolved — v0.2] PatchWork Stage-1 boot script diet:** Adding scripts directly to `editor.html` increases Stage-1 boot weight; lazy-loading `js/schrimp-accel.js` inside `js/pw-load.js`'s `canvas` stage adds zero cold-boot cost.
7. **[Open — Tracked for Stage 2] `wry` WebView2 on Windows GNU needs `WebView2Loader.dll`:** Unlike MSVC static linking, `x86_64-pc-windows-gnu`/`gnullvm` requires shipping `WebView2Loader.dll` beside the `.exe` (or building Windows release installers on GitHub Actions `windows-latest` which has MSVC preinstalled!).
8. **[Resolved — v0.4] `Vec3` 12-byte vs 16-byte WGSL storage alignment trap:** In WGSL, `vec3<f32>` inside storage buffers has **16-byte alignment**, whereas Rust `#[repr(C)]` 3-float struct is 12 bytes. **Fix:** `schrimp query layout` now emits `vec3_gpu_padding_warning: true` and marks `gpu_16b_aligned: false` whenever a struct contains `Vec3`.
9. **[Measured — Stage 2 v0.3] Exact 1080p MP4 RGBA Streaming Cost Breakdown:** Measured on real 1080p H.264 MP4 (90 frames, Intel UHD Vulkan): pure GPU 2D Color Grade + Blit = **`2.51 ms` (398 FPS)**; adding 8.3 MB RGBA upload = **`4.11 ms` (243 FPS)**; CPU H.264 decode + `swscale` + pipe read = **`~7.6 ms/frame`**.
10. **[Resolved — v0.3] Dual CLI Binary Warning (`schrimp` + `smp`):** Sharing `src/main.rs` across two `[[bin]]` targets triggers a Cargo manifest warning and doubles compile time. **Fix:** Move compiler logic to `src/lib.rs` (`pub fn run_cli()`) and keep 1-line `src/main.rs` + `src/bin/smp.rs` wrappers (zero warnings, single compilation).
11. **[Resolved — v0.3] Multi-File Shared CPU+GPU Helpers (`@gpu_helper`):** Real video shaders reuse color-science helpers (`luma_rec709`, `grade_pixel_v3`) across CPU tests and GPU kernels. Tagging pure helpers `@gpu_helper` lets `resolver.rs` + `codegen_wgsl.rs` emit them into both Rust and standalone WGSL automatically.
12. **[Measured — Stage 2 v0.4] FFmpeg HW-Decode Stdout Pipe Readback Trap (`d3d11va`/`qsv` slower than CPU NV12 over pipe!):** Empirical benchmarks on Intel UHD Vulkan proved that piping `-hwaccel d3d11va` (`126.9 FPS` @ 1080p) or `-c:v h264_qsv` (`57.6 FPS` @ 4K) through stdout is *slower* than CPU NV12 (`207.6 FPS` @ 1080p, **`67.0 FPS` @ 4K**) because FFmpeg must perform a GPU VRAM → CPU RAM staging download before the shell uploads it back to GPU! **Rule:** Use CPU NV12 over pipes; move to in-process `libavcodec` + `wgpu-hal` zero-copy external textures (`D3D11Texture2D` / `IOSurface` / `DMA-BUF`) to unlock true HW-decoded 4K120.
13. **[Resolved — v0.4] NV12 BT.709 Double-Scaling & `128/255` Neutral Chroma Trap:** Using `0.5` instead of `128.0 / 255.0` (`0.50196078`) tints neutral grey green/magenta, and double-scaling studio luma blows out highlights by +16.4%. **Fix:** Verified exact ITU-R BT.709 limited-range math (`115.22 dB` SQNR @ 1080p — only 1/2.07M px off by 1 LSB; `106.32 dB` SQNR @ 4K — 99.9996% bit-exact!).
14. **[Resolved — v0.4] 1080p `COPY_BYTES_PER_ROW_ALIGNMENT = 256` Trap Bypassed via Packed `[]u32` NV12 Buffers:** `1920 % 256 = 128` requires padding Y/UV texture rows to `2048 B` in `copy_buffer_to_texture`. Reading packed `y_plane: []u32` + `uv_plane: []u32` directly in Schrimp WGSL uploads contiguous NV12 frames via `queue.write_buffer` with zero CPU row-repack overhead (future `R8Unorm`/`Rg8Unorm` texture path will use `queue.write_texture` or 256B-padded staging).
15. **[Resolved — v0.4] WGSL Early-Return Uniformity Hazard with `@shared` + `workgroupBarrier()`:** Auto-emitting `if (gid_x >= width) { return; }` before a kernel containing `workgroupBarrier()` fails strict Naga/Tint uniformity analysis. **Fix:** `codegen_wgsl.rs` omits early return on `@shared` kernels so edge threads participate uniformly in barriers and guard only global memory reads/writes.
16. **[Resolved — v0.4] Linear Resource Leak on `?` Early-Return (`LIN004`) & `NonZeroU32` Slot Retirement:** Added compile-time `LIN004` forbidding `?` while `@linear` bindings are live, upgraded `Id[T]` to 8-byte `NonZeroU32` niche-optimized keys, and retired exhausted Arena slots permanently instead of wrapping (zero ABA collisions).
17. **[Open — Tracked for Stage 2] Windows WebView2 HWND Airspace & macOS `WKWebView` Stale-Frame Freeze (Track 11):** Win32 child `HWND` WebView2 punches through `wgpu` swapchains and tears on async divider resizes; macOS `WKWebView` + `CAMetalLayer` can freeze on rapid toggles. **Prescription:** Use strict disjoint split-pane child surfaces, render video HUD/gizmos directly inside `wgpu`, and debounce divider resizes at 16 ms.
