# Proving Ground: Real Desktop AI Video Studio

Most new programming languages brag about Fibonacci microbenchmarks and then collapse on real software. Schrimp's real-world proving ground is **porting the highest-impact engines of a desktop AI video studio** incrementally—one hot engine at a time—measuring exact correctness, runtime speed, GPU throughput, binary size, and AI token efficiency head-to-head against the original JS/Python/Electron stack.

---

## Measured Benchmarks: Slices A, B & C (Zero-Diff Verified)

All CPU/Wasm benchmarks ran on Windows x64 (Node V8 + Python 3.12); all GPU benchmarks executed Schrimp-compiled `.wgsl` shaders on integrated **Intel UHD Graphics (Vulkan & DX12)** via `schrimp-gpu` / Stage 2 (`wgpu`), verified against CPU `@ref` outputs by the differential oracle:

| Workload | Baseline | Schrimp Wasm (`+simd128` + bounds hoist) | Schrimp Native x64 DLL (`--native-cpu`) | Schrimp Real Hardware GPU | Speedup vs. Baseline |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Graph snapshot diff (N=1000)** *(Slice A)* | 0.619 ms (JS) | **0.005 ms** (exact 0 diff) | — | — | **125.6×** |
| **Graph snapshot diff (N=300)** *(Slice A)* | 0.319 ms (JS) | **0.003 ms** (exact 0 diff) | — | — | **109.1×** |
| **Column layout PAVA solver (N=2000)** *(Slice A)* | 0.054 ms (JS) / 0.817 ms (Py) | **0.008 ms** (0 diff) | **0.009 ms** (0 diff) | — | **11.5× vs JS / 87.3× vs Py** |
| **Sugiyama DAG layering (N=300, E=600)** *(Slice A)* | 1.660 ms (JS TypedArray) | **0.812 ms** (0 diff) | — | — | **2.1×** |
| **EDL transcript word remap (5k × 120 cuts)** *(Slice B)* | 77.22 ms (Python) | — | **0.956 ms** (`2.3e-13` diff) | — | **75.9×** |
| **60s 48 kHz audio silence scan (2.88M samples)** *(Slice B)* | 2.477 ms (JS) | **1.546 ms** (0 diff) | — | — | **1.52×** |
| **1080p RGBA frame crossfade (2.07M px)** *(Slice B)* | 20.91 ms (JS) / ~395 ms @360p (Py) | **7.017 ms** (142 FPS) | **12.75 ms** (78 FPS) | **1.042 ms (`959.8 FPS`, 0 px diff!)** | **3.0× Wasm / 20.1× GPU vs JS** |
| **1080p → 512×288 bilinear thumbnail** *(Slice B)* | 4.64 ms (JS) | **3.930 ms** (254/s) | **3.710 ms** (270/s) | **0.760 ms (`1,315/s`, 55.1 dB SQNR)** | **1.23× Wasm / 6.1× GPU vs JS** |
| **Sidechain ducking curve (120k frames / 10 min)** *(Slice C)* | 16.268 ms (JS) / 25.17 ms (Py) | **0.717 ms** (exact `0.000 dB` diff across 120k frames!) | **0.332 ms** | — | **22.69× vs JS / 75.8× vs Py** |
| **48 kHz 8-voice × 1024-frame stereo mixer + soft-limiter** *(Slice C)* | 35.95 µs (JS, GC-risk) | **31.98 µs** (`0.15%` CPU, **667× RT headroom**, 0 allocs) | **36.75 µs** (`580×` RT) | — | **Zero-GC real-time safe** |
| **16-track × 4,096-clip Flicks-exact timeline scrubber** *(Slice C)* | — | **0.577 µs / scrub** (`1.73M` scrubs/s, half-open `[start, end)`) | — | — | **O(log N), 0 heap allocs** |

### Stage 2 Hybrid Native GPU Viewport vs. Electron

Replacing a bundled Electron 43 shell with a thin native `winit` + `wgpu` shell featuring **disjoint split-pane OS-native WebView (`wry` WebView2/WKWebView)**, **16 ms leading+trailing resize debouncing**, **in-`wgpu` instanced SDF HUD (zero DOM over video)**, and **in-process Windows Media Foundation + D3D11VA `wgpu-hal` zero-copy hardware video decode** feeding Schrimp v0.5 `Tex2D` NV12 WGSL shaders:

| Metric | Bundled Electron 43 Shell | Schrimp Stage 2 v0.5 Native GPU Shell | Difference |
| :--- | :--- | :--- | :--- |
| **Runtime binary / dist size** | 224.6 MB exe / 356.9 MB dist (75 files) | **4.88 MB** lean (`5.09 MB` w/ embedded WebView2) | **70–73× smaller** |
| **1080p Schrimp v0.5 `Tex2D` NV12 Color Grade + blit** | ~20.9 ms JS + browser IPC | **1.260 ms (`793.7 FPS`)** (`1.917 ms` w/ in-`wgpu` SDF HUD) | **~16.6× faster** |
| **4K UHD Schrimp v0.5 `Tex2D` NV12 Color Grade + blit** | — | **2.854 ms (`350.4 FPS`)** (`4.750 ms` w/ in-`wgpu` SDF HUD) | Full 4K350+ GPU shader headroom |
| **Live 1080p H.264 MP4 RGBA pipe → grade → blit** | Multi-process Chromium decode + IPC | **126.2 FPS** (`8.29 MB/frame`) | Baseline pipe |
| **Live 1080p H.264 MP4 NV12 pipe → v0.4 grade → blit** | — | **207.6 FPS** (`3.11 MB/frame`, `115.22 dB` SQNR) | +64.5% vs RGBA |
| **Live 1080p H.264 In-Process MF → v0.5 `Tex2D` + HUD (Vulkan)** | — | **429.7 FPS** (zero subprocess pipe!) | **3.40× faster than RGBA / 2.07× vs pipe NV12** |
| **Live 1080p H.264 TRUE Zero-Copy D3D11VA → `wgpu-hal` DX12 NV12** | — | **297.2 FPS** (**`0` CPU pixel bytes copied!**) | **100% VRAM-resident** |
| **Live 4K UHD H.264 MP4 RGBA pipe → grade → blit** | — | **26.8 FPS** (`33.18 MB/frame` — stutters below 30fps) | Bandwidth-bound baseline |
| **Live 4K UHD H.264 In-Process MF → v0.5 `Tex2D` + HUD (Vulkan)** | — | **128.1 FPS — exceeds real-time 4K120 on integrated Intel UHD!** | **4.78× faster than RGBA / 1.91× vs pipe NV12** |
| **Live 4K UHD H.264 TRUE Zero-Copy D3D11VA → `wgpu-hal` DX12 NV12** | — | **102.5 FPS** (**`0` CPU pixel bytes copied!**) | **100% VRAM-resident, frees CPU cores** |
| **Compiled `.wasm` modules** | — | **18.7–36.2 KB** (`+simd128`) | Instant load |

---

## Incremental Porting Strategy (Why Not Rewrite Everything at Once)

Porting a creative desktop app works best **one high-leverage engine at a time**, keeping existing UI/AI-SDK/FFmpeg ecosystems bridged while replacing hot compute and graph engines:

1. **Slice A — Pure Graph & Sync Core:** DAG layering, isotonic layout solvers, and snapshot diffing compiled to ~23 KB `.wasm` (`+simd128`) with transparent fallback.
2. **Slice B — Media, Audio & GPU Kernels:** EDL word remapping, audio silence scanning, RGBA compositing, and thumbnail downscaling compiled from one `.smp` file to Wasm, Python native DLL/dylib, portable WGSL compute shaders, and `.wit` plugin boundaries.
3. **Slice C — Real-Time Timeline, Compositor & 48 kHz Audio Mixer:** Flicks-exact (`705,600,000`/s) O(log N) multi-track scrubber, Bezier keyframes + top-down occlusion-culling compositor graph + dip-free cross-dissolve, zero-alloc 48 kHz 8-voice stereo mixer with soft-limiter, and `22.69×` faster zero-diff Wasm sidechain ducking (`36.2 KB`).
4. **Stage 2 — Hybrid Native GPU Shell (`4.88–5.09 MB`):** Airspace-safe disjoint split-pane OS-native WebView (`wry`) + 16 ms resize debouncer + in-`wgpu` instanced SDF HUD + in-process Windows Media Foundation & zero-copy D3D11VA `wgpu-hal` DX12 NV12 running Schrimp v0.5 `Tex2D` shaders up to **429.7 FPS @ 1080p** and **128.1 FPS @ 4K UHD**!
