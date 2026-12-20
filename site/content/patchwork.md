# Proving Ground: Real Desktop AI Video Studio

Most new programming languages brag about Fibonacci microbenchmarks and then collapse on real software. Schrimp's real-world proving ground is **porting the highest-impact engines of a desktop AI video studio** incrementally—one hot engine at a time—measuring exact correctness, runtime speed, GPU throughput, binary size, and AI token efficiency head-to-head against the original JS/Python/Electron stack.

---

## Measured v0.2 Benchmarks (Zero-Diff Verified)

All CPU/Wasm benchmarks ran on Windows x64 (Node 24 V8 + Python 3.12); all GPU benchmarks executed Schrimp-compiled `.wgsl` shaders on an integrated **Intel UHD Graphics (Vulkan)** via `schrimp-gpu` (`wgpu`), verified against CPU `@ref` outputs by the differential oracle:

| Workload | Baseline | Schrimp v0.2 Wasm (`+simd128` + bounds hoist) | Schrimp v0.2 Native x64 DLL (`--native-cpu`) | Schrimp v0.2 Real Hardware GPU (Vulkan) | Speedup vs. Baseline |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Graph snapshot diff (N=1000)** | 0.619 ms (JS) | **0.005 ms** (exact 0 diff) | — | — | **125.6×** |
| **Graph snapshot diff (N=300)** | 0.319 ms (JS) | **0.003 ms** (exact 0 diff) | — | — | **109.1×** |
| **Column layout PAVA solver (N=2000)** | 0.054 ms (JS) / 0.817 ms (Py) | **0.008 ms** (0 diff) | **0.009 ms** (0 diff) | — | **11.5× vs JS / 87.3× vs Py** |
| **Sugiyama DAG layering (N=300, E=600)** | 1.660 ms (JS TypedArray) | **0.812 ms** (0 diff) | — | — | **2.1×** |
| **EDL transcript word remap (5k × 120 cuts)** | 77.22 ms (Python) | — | **0.956 ms** (`2.3e-13` diff) | — | **75.9×** |
| **60s 48 kHz audio silence scan (2.88M samples)** | 2.477 ms (JS) | **1.546 ms** (0 diff) | — | — | **1.52×** |
| **1080p RGBA frame crossfade (2.07M px)** | 20.91 ms (JS) / ~395 ms @360p (Py) | **7.017 ms** (142 FPS) | **12.75 ms** (78 FPS) | **1.042 ms (`959.8 FPS`, 0 px diff!)** | **3.0× Wasm / 20.1× GPU vs JS** |
| **1080p → 512×288 bilinear thumbnail** | 4.64 ms (JS) | **3.930 ms** (254/s) | **3.710 ms** (270/s) | **0.760 ms (`1,315/s`, 55.1 dB SQNR)** | **1.23× Wasm / 6.1× GPU vs JS** |

### Stage 2 Hybrid Native GPU Viewport vs. Electron

Replacing a bundled Electron 43 shell with a thin native window + `wgpu` GPU surface executing Schrimp's compiled `.wgsl` shaders directly on GPU memory (zero CPU pixel readback):

| Metric | Bundled Electron 43 Shell | Schrimp Stage 2 Native GPU Shell | Difference |
| :--- | :--- | :--- | :--- |
| **Runtime binary / dist size** | 224.6 MB exe / 356.9 MB dist (75 files) | **4.75 MB** (single native binary!) | **75.1× smaller** |
| **1080p Schrimp 1D crossfade + fullscreen blit** | ~20.9 ms JS + browser IPC | **2.354 ms median (`424.8 FPS`)** | **~8.9× faster** |
| **1080p Schrimp v0.3 2D RGBA Color Grade + blit** | — | **2.399 ms median (`416.8 FPS`)** (`4.22 ms` w/ upload) | Exposure, contrast, Rec.709 sat & vignette on GPU |
| **Live 1080p H.264 MP4 RGBA decode → GPU grade → blit** | Multi-process Chromium decode + IPC | **126.2 FPS** (8.29 MB/frame) | ~4.2× real-time 30fps |
| **Live 1080p H.264 MP4 NV12 → Schrimp v0.4 Fused BT.709 GPU Grade → blit** | Multi-process Chromium decode + IPC | **207.6 FPS** (`3.11 MB/frame`, `3.11 ms` upload+grade, **`115.22 dB` SQNR!**) | **+64.5% faster than RGBA, 6.9× real-time 30fps!** |
| **Live 4K UHD (3840×2160) H.264 MP4 RGBA → GPU grade → blit** | — | **26.8 FPS** (`33.18 MB/frame` — stutters below 30fps) | Bandwidth-bound baseline |
| **Live 4K UHD (3840×2160) H.264 MP4 NV12 → Schrimp v0.4 Fused BT.709 GPU Grade → blit** | — | **67.0 FPS** (`12.44 MB/frame`, `8.65 ms` upload+grade, **`106.32 dB` SQNR!**) | **2.50× faster than RGBA — exceeds full real-time 4K60 on integrated Intel UHD!** |
| **Compiled `.wasm` modules** | — | **18.7–23.5 KB** (`+simd128`) | Instant load |

---

## Incremental Porting Strategy (Why Not Rewrite Everything at Once)

Porting a creative desktop app works best **one high-leverage engine at a time**, keeping existing UI/AI-SDK/FFmpeg ecosystems bridged while replacing hot compute and graph engines:

1. **Slice A — Pure Graph & Sync Core:** DAG layering, isotonic layout solvers, and snapshot diffing compiled to ~23 KB `.wasm` (`+simd128`) with transparent fallback.
2. **Slice B — Media, Audio & GPU Kernels:** EDL word remapping, audio silence scanning, RGBA compositing, and thumbnail downscaling compiled from one `.smp` file to Wasm, Python native DLL/dylib, portable WGSL compute shaders, and `.wit` plugin boundaries.
3. **Stage 2 — Hybrid Native GPU Viewport:** Keep HTML/CSS studio panels lightweight via OS-native WebView while moving the video preview & node canvas onto a 4.6 MB native `wgpu` GPU surface running Schrimp shaders at 400+ FPS.
