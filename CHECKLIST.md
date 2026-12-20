# Schrimp (`.smp`) — Master Research-to-Execution Checklist

> **Living document:** Synthesized directly from all **15 research tracks (`research/01..15`)** and our real-world desktop AI video studio proving ground. Whenever we discover a new compiler edge case, hardware quirk, OS linking requirement, competitor insight, or architectural gap during implementation, it gets logged directly into **Section 8 (Discovered During Build)** and promoted into active tasks.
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
- [x] **Outline-first `declare` spec skeletons** for multi-agent planning (`--outline` mode + `DEC001–008`) *(verified in v0.5 Wave 1)*
- [x] **Inline snapshot / expect testing (`inspect(val, "...")` + `schrimp test --update`)** with reverse byte-order surgical patching, FNV-1a staleness guard & `TST001–002` *(verified in v0.5 Wave 1)*
- [x] **Pure sandboxed `comptime`** (fuel-bounded interpreter, zero I/O, `CMP001–005`, `sizeof`/`alignof`) *(verified in v0.5 Wave 1)*
- [x] **Structural open records (`struct Msg { role: str, ..rest }`)** with lossless JSON round-trip & `GPU005` POD guard *(verified in v0.5 Wave 1)*
- [x] **Zero-copy multidimensional stride slicing (`a[1..5, ::2]`, `[::-1]`)** & broadcasting (`StridedView1`/`StridedView2`, `SLC001–003`) *(verified in v0.5 Wave 1)*
- [x] **XGrammar 2 / Semantics- & Type-Aware Token Pruning (`schrimp query grammar --ebnf --tag-dispatch --cursor=N`)** pruning out-of-scope & capability-blocked symbols *(verified in v0.5 Wave 1)*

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
- [x] **Dense swap-remove `DenseArena[T]` (GPU-uploadable contiguous `.as_slice()`) + 16-bit `arena_id` cross-arena ID guard** *(verified in v0.5 Wave 1)*
- [x] **Full DST fault-injection suite:** deterministic `DetMap`/`FastDetMap`, strict IEEE-754 mode (`-C target-feature=-fma` + NaN canonicalization), 2-stage `buggify()` swarm profiles (`--runs=K`), and lock-free `SmpDebugAllocator` `DST002` leak trap *(verified across 10 seeds in v0.5 Wave 1)*
- [x] **Zero-color concurrency (`cap io: Io` / `cpu_scope` / `@linear Task`)** monomorphized across OS threads and single-threaded DST without `async`/`await` coloring or `Send`/`Sync` bounds *(verified in v0.5 Wave 1)*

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
- [x] **Auto `+1` bank-conflict-free `SharedTile` stride padding (`16 → 17`, `32 → 33` + XOR-swizzle for `Vec2`/`Vec4`, post-padding 16 KB `GPU004` guard)** & Descend-style disjoint `View` splitting (`split_at` + `GPU005`) *(verified on Intel UHD Vulkan in v0.5 Wave 2)*
- [x] **GPU 2D/3D texture & sampler types (`Tex2D`, `Tex3D`, `StorageTex2D`, `Sampler`)** with `textureSampleLevel` compute enforcement, `GPU006` format guards, and 1:1 CPU software twin *(verified on Intel UHD Vulkan in `25.4 ms` in v0.5 Wave 2)*
- [x] **First-class `SoaVec[T]` (`@soa`, `SOA001–002`) & vector swizzling (`.xy`, `.rgb`, `.zyx`, `.xyzw` + core-WGSL lvalue desugaring, zero user-struct collision)** *(verified on CPU & Intel UHD Vulkan in v0.5 Wave 2)*
- [x] **Shader automatic differentiation (`@diff` forward `d_<fn>` + reverse ANF `grad_<fn>`, `AD001–004`, NaN-safe `pow`/`sqrt`)** verified against central FD (`h=1e-3*max(1,|x|)`) & fwd/rev dot identity `<1e-5` *(verified on CPU & Intel UHD Vulkan in `23.9 ms` in v0.5 Wave 2)*
- [x] **Tier-2 `plane` warp/subgroup collectives** (`plane_shuffle`, `plane_reduce_sum`, `plane_ballot`, `GPU007`, CPU `PlaneSim` swept over `8/16/32/64` + real Vulkan `subgroupAdd` verified on Intel UHD in `11.89 ms` in v0.5 Wave 2)*
- [x] **Tier-3 `unsafe gpu` (`GPU008`) + direct `--target=ptx` (PTX 8.4 `sm_89` `mma.sync`), `--target=amdgpu` (opaque-ptr LLVM IR + HSA `dispatch.ptr`), `--target=msl` (Metal 3.2 `simdgroup_float8x8`), and `--target=msl4` (Metal 4.0 `<metal_tensor>` / `mpp::tensor_ops`)** *(verified in v0.5 Wave 2)*
- [x] **Host–Device `gpu_graph` DAG capture (`GPU009`)** lowering to batched single-submit `wgpu` separate `ComputePass`es *(verified live on Intel UHD Vulkan: 2-pass 4096-elem DAG bit-exact `sample0=12, sample_last=2059.5` in `5.998 ms` in v0.5 Wave 2)*
- [x] **Static GPU Proof-Gate (`@verify(drf, uniform, bounds)` → `PRF001–003` + SMT-LIB2 `.smt2` + zero-Mathlib Lean 4 `.lean` export)** + built-in adversarial shape & float fuzzer (`194/194` cases, 0 failures) *(verified in v0.5 Wave 2)*

---

## 4. Security, Sealed Specs & Agent-Native CLI / ACI (Tracks 4, 5, 8, 10)
- [x] **Zero Ambient Authority (`CAP001`)** — ban global `fs_read`, `net_fetch`, `env_get`, `sys_exec`
- [x] **Sealed Specs (`sealed spec S { ... }`)** enforcing signature, return type, capability ceiling (`CAP002`), and non-weakening contracts (`SPEC001–SPEC006`)
- [x] **Package Capability Manifest (`Schrimp.toml` `[caps] allow = [...]`)** enforcing `CAP003` + edition validation (`MAN001`)
- [x] **Sub-50ms structured JSON diagnostics (`schrimp check --json` — currently ~1 ms!)** with byte spans & `Applicability` tags
- [x] **Deterministic zero-LLM auto-fix (`schrimp fix --apply-safe --json`)** repairing `OWN003` + Go 1.26-inspired `@fix_inline` API migrations (`DEP001`)
- [x] **Compiler-as-Oracle introspection (`schrimp query layout | graph | tokens`)** with C-ABI byte offsets and 16-byte GPU alignment flags
- [x] **True incremental Salsa / `InternPool` query database (`db.rs`)** with span-free `sig_sha256` interface firewall *(verified on 110,200-LOC 200-module DAG: `6.5 ms` p50 / `12.1 ms` p95 warm body edit with 199/199 downstream modules cut off in v0.5 Wave 3)*
- [x] **Dedicated Typed SSA/CFG Mid-IR + pure-Rust `<10 ms` Hot-Reload Register VM (`mid_ir.rs`, `schrimp dev --hot`)** with Constant Folding, DCE, Bounds Range Analysis, and live `@state` preservation *(verified live file edit reload in `1.052 ms` preserving `counter: 104 -> 114` in v0.5 Wave 3)*
- [x] **Direct LLVM 18/19 opaque-pointer IR (`--target=llvm`) + MLIR 18/19 GPU Dialect (`--target=mlir`)** lowered directly from Typed Mid-IR (`codegen_llvm_mlir.rs`) with MVS `noalias nocapture` & `#gpu.address_space<workgroup>` *(verified in v0.5 Wave 3)*
- [x] **Cryptographically lockable `Schrimp.lock` (`LOCK001–004`, FIPS 180-4 SHA-256 NIST-verified) + hermetic content-addressed build cache (`schrimp cache`, `.schrimp-cache/v1/`)** *(verified: `1078 ms` cold → `9 ms` warm CAS hit, 120× speedup, `LOCK001` tamper trap in v0.5 Wave 3)*

---

## 5. Polyglot Interop, Optimization & Zero-Dependency Distribution (Tracks 6, 9, 10)
- [x] **Release static bounds-check hoisting (`0..end` & `base + k`)** — safe upfront `assert!` eliminating inner-loop bounds checks for LLVM auto-vectorization
- [x] **WebAssembly SIMD128 (`-C target-feature=+simd128`)** + auto-generated zero-dep `.mjs` wrapper (`loadSchrimpWasm`)
- [x] **Native C-ABI shared libraries (`lib*.{dll,dylib,so}`) + zero-dep Python `ctypes` wrapper (`--target=py`)** with `--native-cpu` AVX2/NEON tuning
- [x] **Stable cross-language plugin ABI (`plugin interface` → `--target=wit`)** emitting WebAssembly Component Model `.wit` interfaces
- [x] **Automated 3-OS GitHub Actions CI (`macos-latest` Apple Silicon, `windows-latest`, `ubuntu-latest`)** guaranteeing zero-Mac cross-platform compatibility
- [x] **Bundled pure-Rust C header parser (`extern "c" "header.h"` + `schrimp import-c`, zero `libclang`, `FFI001–004`)** parsing `#define`, `typedef`, `struct`, opaque handles, `enum`, `<stdint.h>`, and `extern` prototypes *(verified on `examples/sample_codec.h` in v0.5 Wave 4)*
- [x] **Zero-copy PyTorch / NumPy DLPack (`DLManagedTensor` v0.8/v1.0) & PEP 427 `cp39-abi3` wheel export (`@py_export`, `@torch_op`, `--target=wheel`)** *(verified LIVE on Python 3.12 + NumPy 2.5.4 + PyTorch 2.14.1+cpu: exact `data_ptr()` match = 0-copy + `torch.library.custom_op` PASS in v0.5 Wave 4)*
- [x] **First-class bit-exact `f16` / `bf16` / `f8e4` (OCP E4M3FN, NO Inf, max `448.0`, NaN `0x7F`) / `f8e5` (OCP E5M2)** RNE storage & math *(verified on exact IEEE/OCP bit vectors & tie boundaries in v0.5 Wave 4)*
- [x] **Explicit portable SIMD vector intrinsics (`f32x4`, `u8x16`, `#[repr(C, align(16))]`) & multi-threaded `cpu_parallel_chunks_mut` / `cpu_parallel_for`** (multi-core native + deterministic sequential under `--dst` and Wasm32) *(verified in v0.5 Wave 4)*
- [x] **Prebuilt 3-OS release binary distribution (`.github/workflows/release.yml` + `scripts/install.sh` + `scripts/install.ps1`)** packaging `schrimp`, `smp`, and `schrimp-gpu` for macOS arm64 (post-strip `codesign -s -`), Ubuntu 22.04 glibc 2.35+, and Windows x64 + `SHA256SUMS.txt` *(ready & verified in v0.5 Wave 4)*

---

## 6. Agent Benchmarks & Evaluation Arena — EVLA (Tracks 1, 7)
- [x] **Real-world Studio Slice A & Slice B head-to-head benchmarks** (JS vs Python vs Schrimp Wasm+SIMD128 vs Native AVX2 vs Real Vulkan GPU, all zero-diff verified)
- [x] **60-task EVLA benchmark harness (`benchmarks/evla/`)** across CPU systems (`20`), concurrent/DST/linear (`20`), and GPU kernel (`20`) tiers (30 `public_dev` + 30 `sealed_heldout`) with bijective `Rust-Alpha` / `CUDA-Alpha` controls *(verified `60/60` PASS in v0.5 Wave 5)*
- [x] **Pass@1 / Pass@k log-space harness, empirical BPE wire-token telemetry, and 7-gate anti-reward-hacking sealed-spec audit** *(verified `180/180` (100%) adversarial reward-hack mutants caught across `SPEC`/`CAP`/`LIN`/`GPU`/`PRF` gates; `16.3%` compact-vs-human wire savings & `22.8%` fewer CPU tokens than `Rust-Alpha`; honest `live_llm_runs: []` ready for live Claude/GPT/Gemini API keys)*
- [x] **Publish reproducible EVLA leaderboard & dataset** on `schrimp.pages.dev/docs/evla/` + `/evla-results.json` *(built & link-verified in v0.5 Wave 5)*

---

## 7. Stage 2 Hybrid Native GPU Shell & Studio Proving Ground
- [x] **Slice A wired live into PatchWork fork (`js/schrimp-accel.js` → `js/node-organizer.js`)** — lazy-loaded in canvas stage, 0-diff vs JS, 982/982 MCP tests + 12 collab suites green
- [x] **Slice B wired live into PatchWork headless EDL (`video-editor/core/render_edl.py`)** — 75.9× faster `remap_words`, 0.0 diff vs Python
- [x] **Stage 2 Native `wgpu` + `winit` Desktop Viewport Prototype (`4.59 MB` binary vs `356.9 MB` Electron 43 dist)** — running Schrimp `.wgsl` at `424.8 FPS` (1080p) with zero CPU pixel readback
- [x] **Stage 2 Upgrade: Live FFmpeg 1080p MP4 decode → GPU upload → Schrimp v0.3 2D Color-Grading WGSL shader → GPU Blit + Studio Control Bridge** *(verified: `4.68 MB` binary, `398.1 FPS` GPU color-grade+blit, `243.3 FPS` with 8.3 MB frame upload, `85.2 FPS` full end-to-end live 1080p H.264 MP4 decode+grade+blit!)*
- [x] **NV12 YUV upload + Schrimp v0.4 Fused BT.709 YUV→RGB + 2D Color Grade WGSL shader + `--hwaccel` flag** *(verified on Intel UHD Vulkan: 2.67× smaller frame transfer; **1080p 207.6 FPS** (+64.5% vs RGBA), **4K UHD 67.0 FPS** (+2.50× vs 26.8 FPS RGBA — real-time 4K60+!), `106–115 dB` SQNR differential oracle PASS)*
- [x] **Airspace-safe embedded OS-native WebView (`wry` WebView2 / macOS `WKWebView`)** using **disjoint non-overlapping split-pane child surfaces** (`SplitLayout` physical-pixel invariant `viewport ∩ webview = ∅`) + in-`wgpu` instanced SDF HUD/gizmos (`hud.rs`, 90%/80% safe-zones, scrub bar, VU meters, baked `R8Unorm` tabular timecode) + 16 ms leading-throttle/trailing-force resize debounce (`split_pane.rs`, 98/100 burst events coalesced) *(verified in Stage 2 v0.5: `4.88 MB` lean / `5.09 MB` with `--features embedded-webview` + `build.rs` `WebView2Loader.dll` staging on MSVC-free `gnullvm`!)*
- [x] **In-process hardware video decode + zero-copy `wgpu-hal` external surface interop** (`hw_decode.rs`: live pure-Rust Windows Media Foundation `IMFSourceReader` + `IMFDXGIDeviceManager` + 3-slot `SHARED_NTHANDLE` `ID3D11Texture2D` → `wgpu-hal` DX12 `TextureFormat::NV12` `Plane0`/`Plane1` + `ID3D11Fence`/`ID3D12Fence` + Schrimp v0.5 `v05_nv12_tex_grade` `Tex2D`/`StorageTex2D` WGSL, plus macOS VideoToolbox `IOSurface` & Linux VA-API `DMA-BUF` contracts) *(verified live on Intel UHD: **429.7 FPS @ 1080p** & **128.1 FPS @ 4K UHD — breaking 4K120!** in-process MF → `R8Unorm`/`Rg8Unorm` Vulkan, AND **297.2 FPS @ 1080p** / **102.5 FPS @ 4K UHD** with **0 CPU pixel bytes copied** on true DX12 D3D11VA zero-copy!)*
- [x] **Port PatchWork Slice C:** Flicks-exact (`705,600,000`/s) O(log N) multi-track timeline scrubber (`0.577 µs` per 16-track/4096-clip scrub) + Bezier keyframe & top-down occlusion-culling compositor graph + dip-free cross-dissolve CPU/GPU kernel + zero-alloc 48 kHz 8-voice stereo audio mixer with `-1.0 → -0.1 dBFS` soft-limiter (`31.98 µs` / `0.15%` CPU load, 667× RT headroom) + live `computeSidechainGainCurve` wired into `js/audio-mastering.js` (**22.69× faster in Wasm+SIMD128 with exact `0.000000 dB` diff across 120k frames**, **75.8× faster in Native AVX2 vs Python**, all PatchWork MCP/collab/audio tests green!)

---

## 8. Discovered During Build (Live Engineering Findings Log)
Real issues and architectural lessons uncovered while building Schrimp & Stage 2—tracked here so nothing is lost:

1. **[Resolved — v0.1/v0.2] Linux Python `.so` import shadowing:** Emitting `foo.so` alongside `foo.py` caused Python on Linux to try loading `foo.so` as a CPython extension (`PyInit_foo`) instead of importing `foo.py`. **Fix:** Prefix all cdylibs with `lib` (`libfoo.{dll,dylib,so}`).
2. **[Resolved — v0.2] Multi-kernel WGSL symbol & binding collisions:** Emitting multiple `gpu fn` kernels into one `.wgsl` file caused Naga/wgpu validation errors when `struct Params` and `@group(0) @binding(0)` collided. **Fix:** Emit unique `@group(k)` + `Params_<kernel>` in combined `.wgsl` AND emit standalone `@group(0)` `<stem>_<kernel>.wgsl` files per kernel.
3. **[Resolved — v0.2] DX12 / Vulkan / Metal 16-byte uniform struct padding:** Uniform buffers with 1–3 scalar fields fail validation unless padded to 16-byte multiples. **Fix:** `codegen_wgsl.rs` auto-appends `_padN: u32` fields to every `Params` struct.
4. **[Resolved — v0.2] Windows MSVC-free `wgpu` / `winit` compilation (`dlltool.exe: CreateProcess`):** `windows-sys` `raw-dylib` fails on `x86_64-pc-windows-gnu` without MSYS2 `as.exe`. **Fix:** Target `x86_64-pc-windows-gnullvm` linked via bundled `rust-lld` (`gcc-ld/ld.lld.exe` + `-C linker-flavor=ld` + self-contained libs) — 100% MSVC-free! *(Follow-up: document/automate this in `schrimp build` & CI for Windows contributors without Visual Studio.)*
5. **[Resolved — v0.2] PatchWork `render_edl.py` half-open `[a, b)` cut semantics:** Caught a subtle boundary mismatch (`<=` vs `<`) during live equivalence testing. **Rule added:** Always run differential equivalence tests against real boundary values (`t == a`, `t == b`), not only interior points.
6. **[Resolved — v0.2] PatchWork Stage-1 boot script diet:** Adding scripts directly to `editor.html` increases Stage-1 boot weight; lazy-loading `js/schrimp-accel.js` inside `js/pw-load.js`'s `canvas` stage adds zero cold-boot cost.
7. **[Resolved — Stage 2 v0.5] `wry` WebView2 on Windows GNU needs `WebView2Loader.dll`:** Confirmed live (`EXIT -1073741515` / `0xC0000135` without DLL). **Fix:** Kept `wry 0.53` behind optional feature `embedded-webview` (so lean default build stays `4.88 MB` 0-DLL, MSVC CI statically links `WebView2LoaderStatic.lib`), and added cross-target `build.rs` auto-staging `x64/WebView2Loader.dll` beside `target/<triple>/release/patchwork-kip-shell.exe` (`5.09 MB`, `EXIT 0` verified!).
8. **[Resolved — v0.4] `Vec3` 12-byte vs 16-byte WGSL storage alignment trap:** In WGSL, `vec3<f32>` inside storage buffers has **16-byte alignment**, whereas Rust `#[repr(C)]` 3-float struct is 12 bytes. **Fix:** `schrimp query layout` now emits `vec3_gpu_padding_warning: true` and marks `gpu_16b_aligned: false` whenever a struct contains `Vec3`.
9. **[Measured — Stage 2 v0.3] Exact 1080p MP4 RGBA Streaming Cost Breakdown:** Measured on real 1080p H.264 MP4 (90 frames, Intel UHD Vulkan): pure GPU 2D Color Grade + Blit = **`2.51 ms` (398 FPS)**; adding 8.3 MB RGBA upload = **`4.11 ms` (243 FPS)**; CPU H.264 decode + `swscale` + pipe read = **`~7.6 ms/frame`**.
10. **[Resolved — v0.3] Dual CLI Binary Warning (`schrimp` + `smp`):** Sharing `src/main.rs` across two `[[bin]]` targets triggers a Cargo manifest warning and doubles compile time. **Fix:** Move compiler logic to `src/lib.rs` (`pub fn run_cli()`) and keep 1-line `src/main.rs` + `src/bin/smp.rs` wrappers (zero warnings, single compilation).
11. **[Resolved — v0.3] Multi-File Shared CPU+GPU Helpers (`@gpu_helper`):** Real video shaders reuse color-science helpers (`luma_rec709`, `grade_pixel_v3`) across CPU tests and GPU kernels. Tagging pure helpers `@gpu_helper` lets `resolver.rs` + `codegen_wgsl.rs` emit them into both Rust and standalone WGSL automatically.
12. **[Measured — Stage 2 v0.4] FFmpeg HW-Decode Stdout Pipe Readback Trap (`d3d11va`/`qsv` slower than CPU NV12 over pipe!):** Empirical benchmarks on Intel UHD Vulkan proved that piping `-hwaccel d3d11va` (`126.9 FPS` @ 1080p) or `-c:v h264_qsv` (`57.6 FPS` @ 4K) through stdout is *slower* than CPU NV12 (`207.6 FPS` @ 1080p, **`67.0 FPS` @ 4K**) because FFmpeg must perform a GPU VRAM → CPU RAM staging download before the shell uploads it back to GPU! **Rule:** Use CPU NV12 over pipes; move to in-process `libavcodec` + `wgpu-hal` zero-copy external textures (`D3D11Texture2D` / `IOSurface` / `DMA-BUF`) to unlock true HW-decoded 4K120.
13. **[Resolved — v0.4] NV12 BT.709 Double-Scaling & `128/255` Neutral Chroma Trap:** Using `0.5` instead of `128.0 / 255.0` (`0.50196078`) tints neutral grey green/magenta, and double-scaling studio luma blows out highlights by +16.4%. **Fix:** Verified exact ITU-R BT.709 limited-range math (`115.22 dB` SQNR @ 1080p — only 1/2.07M px off by 1 LSB; `106.32 dB` SQNR @ 4K — 99.9996% bit-exact!).
14. **[Resolved — v0.4] 1080p `COPY_BYTES_PER_ROW_ALIGNMENT = 256` Trap Bypassed via Packed `[]u32` NV12 Buffers:** `1920 % 256 = 128` requires padding Y/UV texture rows to `2048 B` in `copy_buffer_to_texture`. Reading packed `y_plane: []u32` + `uv_plane: []u32` directly in Schrimp WGSL uploads contiguous NV12 frames via `queue.write_buffer` with zero CPU row-repack overhead (future `R8Unorm`/`Rg8Unorm` texture path will use `queue.write_texture` or 256B-padded staging).
15. **[Resolved — v0.4] WGSL Early-Return Uniformity Hazard with `@shared` + `workgroupBarrier()`:** Auto-emitting `if (gid_x >= width) { return; }` before a kernel containing `workgroupBarrier()` fails strict Naga/Tint uniformity analysis. **Fix:** `codegen_wgsl.rs` omits early return on `@shared` kernels so edge threads participate uniformly in barriers and guard only global memory reads/writes.
16. **[Resolved — v0.4] Linear Resource Leak on `?` Early-Return (`LIN004`) & `NonZeroU32` Slot Retirement:** Added compile-time `LIN004` forbidding `?` while `@linear` bindings are live, upgraded `Id[T]` to 8-byte `NonZeroU32` niche-optimized keys, and retired exhausted Arena slots permanently instead of wrapping (zero ABA collisions).
17. **[Resolved — Stage 2 v0.5] Windows WebView2 HWND Airspace & macOS `WKWebView` Stale-Frame Freeze (Tracks 11 & 15):** Implemented strict physical-pixel disjoint `SplitLayout` (`viewport_rect ∩ webview_rect == ∅`), Win32 `WS_CLIPCHILDREN | WS_CLIPSIBLINGS` via raw `isize` HWND bridge across `windows 0.58`/`0.61`, in-`wgpu` instanced SDF HUD (`hud.rs`, 0 DOM over video), macOS visibility bounds-nudge (`set_visible`), and 16 ms leading-throttle + trailing-force `SplitResizeDebouncer` (`98/100` drag events coalesced, exact pixel convergence verified!).
18. **[Resolved — v0.5 Wave 1] `SmpDebugAllocator` (`DST002`) Caught Static `BinaryHeap::clear()` Retention:** Running 10-seed DST immediately flagged a 1-alloc / 256-byte delta on `zero_color_concurrency_and_io` because `BinaryHeap::clear()` retains its heap capacity inside the global DST I/O queue. **Fix:** Call `q.clear(); q.shrink_to_fit();` at test teardown so the DST leak detector reports exact 0-byte deltas without false positives while still trapping real user leaks.
19. **[Resolved — v0.5 Wave 1] Chained `StridedView` Lifetime & Negative-Stride Semantics:** Calling trait helper `.__smp_as_v1()` on a temporary `StridedView1<'a, T>` shrunk its lifetime to the temporary on chained slices like `data[0..5][::-1]`. **Fix:** Emit direct `.slice(...)` on nested `SliceIndex` expressions so arbitrary slice chains preserve the backing slice lifetime `'a` with zero allocation.
20. **[Resolved — v0.5 Wave 2] W3C WGSL Reserved `__` Double-Underscore Prefix Caught by Naga 24:** Emitting compiler-generated WGSL temporaries `__sw_rhs` and `__t0` failed `wgpu 24` Naga parsing (`Identifier starts with a reserved prefix`). **Fix:** Prefix all compiler-generated WGSL identifiers with `smp_` (`smp_sw_rhs`, `smp_t0`) — all 6 Wave 2 shaders now compile cleanly on real Intel UHD Vulkan.
21. **[Resolved — v0.5 Wave 2] Naga 24 Forbids `ptr<storage, atomic<u32>, read_write>` Function Parameters:** Emitting a helper `fn atomic_add_f32(ptr<storage, atomic<u32>, read_write>, f32)` fails core WGSL validation without `unrestricted_pointer_parameters`. **Fix:** Emit atomic CAS scatter inline at use sites instead of passing storage pointers as helper arguments.
22. **[Resolved — v0.5 Wave 2] Naga 24 vs. W3C WebGPU `enable subgroups;` Directive Split:** `wgpu 24.0.5` enables WGSL subgroup built-ins via `wgpu::Features::SUBGROUP` (singular) and rejects the W3C `enable subgroups;` header, whereas Dawn/Chrome WebGPU requires it. **Fix:** `codegen_wgsl.rs` emits W3C-standard `enable subgroups;` while `schrimp-gpu` adapts it cleanly for Naga 24 (`subgroup_sum_kernel` compiled on real Intel UHD Vulkan in `11.89 ms`).
23. **[Resolved — v0.5 Wave 4] CPython `PyCapsule_New` Uncopied `name` Pointer & `ctypes.CFUNCTYPE` GC Crash:** Passing a temporary Python `b'dltensor'` literal + `CFUNCTYPE(None, py_object)` destructor into `PyCapsule_New` segfaulted on `np.from_dlpack` because CPython stores `name` without `strdup` and re-enters `ctypes` during `Py_DECREF`. **Fix:** Pin module-global `_DLTENSOR_NAME = ctypes.c_char_p(b'dltensor')`, pass `None` for the PyCapsule destructor, and let NumPy/PyTorch invoke our Rust `DLManagedTensor.deleter` directly — verified live with exact 0-copy `data_ptr()` equality on NumPy 2.5.4 and PyTorch 2.14.1+cpu!
24. **[Resolved — v0.5 Wave 6] Private Helper `__smp_impl_` Name-Mangling Bug in Wasm/Cdylib Codegen:** Compiling Slice C (which mixes `pub fn` C-ABI exports with private helper functions like `solve_bezier_x` and `@gpu_helper composite_pixel_core`) caught `is_exported_fn()` blindly constructing a fake `is_pub: true` signature, rewriting private helper calls to nonexistent `__smp_impl_*` names. **Fix:** Track exact exported FFI symbols in `RustGen::exported_fns: HashSet<String>` during `collect_sigs` — Slice C immediately compiled cleanly to `36.2 KB` Wasm+SIMD128, Native AVX2 DLL, WGSL, and WIT!
25. **[Measured — Stage 2 v0.5] In-Process Media Foundation Vulkan Texture Staging vs. True DX12 D3D11VA Zero-Copy on Integrated UMA Silicon:** Eliminating the FFmpeg subprocess pipe via pure-Rust Windows Media Foundation + Schrimp v0.5 `Tex2D` NV12 WGSL jumped real 4K H.264 decode+grade+HUD from `67.0 FPS` → **`128.1 FPS` (4K120!)** and 1080p from `207.6 FPS` → **`429.7 FPS`** on Intel UHD Vulkan (`R8Unorm`/`Rg8Unorm`), while true **0-CPU-byte** D3D11VA `SHARED_NTHANDLE` → `wgpu-hal` DX12 `NV12` + `ID3D11Fence`/`ID3D12Fence` hit **`297.2–383.4 FPS` @ 1080p** and **`102.5 FPS` @ 4K** with zero CPU memory bandwidth spent (ideal for discrete PCIe GPUs and CPU-heavy multi-track audio/AI workloads!).
26. **[Resolved — v0.5 Wave 6] WGSL `ExprKind::IfExpr` Fallback Trap Caught by Live `schrimp-gpu validate`:** Validating Slice C's `@gpu_helper composite_pixel_core` on real Intel UHD Vulkan caught `codegen_wgsl.rs` falling through on inline `if c { a } else { b }` expressions to `0u` (causing a Naga `f32 * u32` type error). **Fix:** Lower `ExprKind::IfExpr` directly to WGSL `select(else_val, then_val, cond)` — Slice C's compositor shader and Stage 2's `v05_nv12_tex_grade` shader both validated cleanly on Intel UHD Vulkan!
