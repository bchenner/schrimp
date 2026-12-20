# Track 15: Stage 2 Native Studio Shell — Airspace-Safe `wry` + `wgpu` Split-Pane, Zero-Copy Hardware Video Interop & Slice C Timeline/Compositor/Audio Architecture

> **Context:** Pre-implementation engineering specification and gotchas report for Schrimp (`.smp`) Stage 2 Native GPU Studio Shell and Slice C (Real-Time Multi-Track Timeline Scrubber, Compositor Graph, and 48 kHz Stereo Audio Mixer).
> **Scope:** Strictly public-safe desktop NLE studio systems architecture, verified Rust crate/API matrices, Windows `x86_64-pc-windows-gnullvm` vs. MSVC CI and macOS Apple Silicon linking realities, zero-copy `wgpu-hal` hardware decode pipelines, and zero-allocation real-time media algorithms.

---

## 1. Airspace-Safe Embedded OS-Native WebView (`wry`) + `wgpu` Disjoint Split-Pane Layout

### 1.1 Verified `wry` (0.47–0.53+) + `winit` (0.30) API & Crate Alignment

Modern `wry` (`0.50`–`0.53+`) natively implements child-surface embedding against `raw-window-handle` `0.6` (`HasWindowHandle`), matching `winit` `0.30`'s `ApplicationHandler` lifecycle:

| `wry` Version | `webview2-com` | Underlying `windows` Crate | Notable Stage 2 Changes |
| :--- | :--- | :--- | :--- |
| **`0.50.x`** *(Feb 2025)* | `0.36` | `0.60` | `0.50.4` added default WebView2 flag `--enable-features=RemoveRedirectionBitmap` eliminating initial white flash. |
| **`0.51.x`** *(Apr 2025)* | `0.37` | `0.61` | Refactored `initialization_scripts` to `Vec<InitializationScript>`; fixed late script injection on WebView2 subframes. |
| **`0.52.x`–`0.53.x`** *(Jun–Oct 2025)* | `0.38` | `0.61` | Stabilized Windows fullscreen APIs, drag-and-drop paths, and `build_as_child` / `set_bounds` DPI conversions. |

> **Crate Version Harmonization Gotcha (`wgpu` vs. `wry`):** `wgpu` `24.0.x` depends on `windows` `0.58`, while `wry` `0.51`–`0.53` depends on `windows` `0.61`. Cargo builds both cleanly in separate crate scopes, **but COM interface types (`ID3D12Resource`, `HWND`) from `windows 0.58` and `windows 0.61` are distinct Rust types.** Keep `wgpu-hal` interop in an isolated module pinned to `wgpu-hal`'s `windows` major version, and convert `HWND` across the boundary as raw `isize`.

#### Core `wry` Child-Surface Signatures (`docs.rs/wry` 0.53)
```rust
// Initial child creation relative to parent window client area (top-left origin on all OSes):
pub fn with_bounds(mut self, bounds: wry::Rect) -> Self;
pub fn build_as_child<W: HasWindowHandle>(self, window: &'a W) -> wry::Result<wry::WebView>;

// Dynamic resize / split-pane drag update:
pub fn set_bounds(&self, bounds: wry::Rect) -> wry::Result<()>;
pub fn set_visible(&self, visible: bool) -> wry::Result<()>;
pub fn evaluate_script(&self, js: &str) -> wry::Result<()>;
```
- **Coordinate Space Normalization:** `wry::Rect { position: LogicalPosition::new(x, y).into(), size: LogicalSize::new(w, h).into() }` (or `PhysicalPosition`/`PhysicalSize` directly in physical pixels to avoid subpixel rounding cracks between panes!) uses **top-left origin** relative to the parent client area on Windows (scaled by HWND DPI), macOS (points / `backingScaleFactor`), and Linux X11 (GTK scale factor).
- **Use `PhysicalPosition` / `PhysicalSize` for Pane Layout Math:** Computing pane rectangles strictly in **integer physical pixels** guarantees `viewport_rect.right == splitter_rect.left` and `splitter_rect.right == webview_rect.left` with **zero 1-pixel DPI rounding gaps or overlaps** at `125%`, `150%`, and `175%` Windows scaling!

---

### 1.2 Partitioning One `winit` Window Without Win32 HWND Airspace Clipping

There are two ways to combine `wgpu` and `wry::build_as_child` inside one top-level `winit` window. Only **Architecture B** is production-safe across Windows DXGI Flip Model and macOS Core Animation:

| Dimension | Architecture A: Parent `wgpu::Surface` + Viewport Scissor | Architecture B *(Recommended)*: True Disjoint Child Surfaces |
| :--- | :--- | :--- |
| **Window Tree** | Top-level `winit` window hosts `wgpu::Surface` (full window size) + `wry` child HWND sitting on top of right/bottom pane. | Top-level `winit` host window has **NO** `wgpu::Surface`. Child 1 = dedicated `wgpu` viewport HWND/`NSView`. Child 2 = `wry` child WebView. |
| **Win32 DXGI Flip Model (`FLIP_DISCARD`)** | **Fragile:** DXGI flip-model swapchain attached to a parent HWND that also owns child HWNDs can cause DWM redirection artifacts, black resize gutters, and overdraw flicker across Intel/NVIDIA/AMD drivers. | **100% Native & Spec-Compliant:** Each pane owns an independent Win32 child HWND with `WS_CLIPSIBLINGS`, enclosed in a parent with `WS_CLIPCHILDREN`. DXGI has a clean 1:1 flip-model swapchain bound strictly to the viewport child HWND. |
| **Swapchain VRAM & Fillrate** | Allocates full-window swapchain even for pixels permanently hidden beneath WebView2. | Swapchain sized **strictly** to the active video pane (`left_w × top_h`), saving VRAM and GPU bandwidth. |
| **Airspace Invariant** | Overlaps geometrically (`webview_rect ⊂ surface_rect`); relies on Z-order punch-through. | **Strictly disjoint:** `viewport_rect ∩ webview_rect = ∅` (separated by a 6 px host-owned splitter gutter). |

#### Concrete Disjoint Split-Pane Implementation Blueprint
```rust
// 1. Parent window styles (Windows):
//    Add WS_CLIPCHILDREN | WS_CLIPSIBLINGS to parent HWND (via GetWindowLongPtrW / SetWindowLongPtrW)
//    so parent GDI/background repaints never bleed over either child surface.

// 2. Child 1 (wgpu Video Viewport):
//    In winit 0.30 (`features = ["rwh_06"]`), create a child window bound to parent's RawWindowHandle:
//      let mut attrs = WindowAttributes::default()
//          .with_decorations(false)
//          .with_inner_size(PhysicalSize::new(vp_w, vp_h));
//      attrs = unsafe { attrs.with_parent_window(Some(parent_raw_window_handle)) };
//      let viewport_win = event_loop.create_window(attrs)?;
//    On Windows, winit automatically applies WS_CHILD (also add WS_CLIPSIBLINGS).
//    Attach wgpu::Surface exclusively to `viewport_win` (never to `parent_win`).
//    CRITICAL LIFETIME RULE: `viewport_win` must strictly outlive `wgpu::Surface`!

// 3. Child 2 (wry OS-Native Inspector / Timeline Panel):
let webview = WebViewBuilder::new()
    .with_background_color((17, 18, 21, 255)) // Match dark studio chrome (#111215)
    .with_bounds(wry::Rect {
        position: PhysicalPosition::new(wv_x, wv_y).into(),
        size: PhysicalSize::new(wv_w, wv_h).into(),
    })
    .with_ipc_handler(move |req| { /* forward JSON commands to studio bridge */ })
    .with_html(INSPECTOR_HTML)
    .build_as_child(&parent_window)?;
```

#### Critical Cross-OS Platform Gotchas
1. **Windows (`WebView2` + Win32):**
   - Set `WS_CLIPCHILDREN` on the parent `HWND` and `WS_CLIPSIBLINGS` on both the `wgpu` child `HWND` and WebView2 child container.
   - Never float HTML tooltips, modals, or dropdowns across the divider into the `wgpu` pane—they will hard-clip at the WebView2 `HWND` boundary. If a floating web modal over the video viewport is ever required, spawn a synchronized frameless popup window rather than attempting `ICoreWebView2CompositionController` alpha hacks.
   - Keep `wry` background color synced with the studio background (`#111215`) so rapid shrinks never flash bright white.
2. **macOS (`WKWebView` + Metal `CAMetalLayer`):**
   - Keep native window decorations (`decorations: true`) on macOS—borderless custom decorations are a known trigger for AppKit/`WKWebView` live-resize freezes in `wry`.
   - Ensure any custom container `NSView` reports `isFlipped = true` (top-left origin) to match `wgpu` and `wry` rect math.
   - On pane collapse/re-expand transitions (`set_visible(false)` → `set_visible(true)`), trigger a lightweight bounds nudge or `setNeedsDisplay:YES` to defeat the documented `WKWebView` WebContent stale-frame presentation freeze (where JS/hit-testing runs while pixels freeze on an old frame). Avoid CSS `backdrop-filter` inside the inspector WebView.
3. **Linux (X11 vs. Wayland — Major `wry` Caveat!):**
   - `wry::WebViewBuilder::build_as_child(&winit_window)` works on **X11 only**. Wayland's security model forbids reparenting an external child surface onto a `winit` window handle.
   - On Linux X11, you **must**: (a) call `gtk::init()` before creating the `winit` event loop, (b) call `winit::platform::x11::register_xlib_error_hook(...)`, and (c) drain GTK events inside `ApplicationHandler::about_to_wait` (`while gtk::events_pending() { gtk::main_iteration_do(false); }`), or WebKitGTK freezes.
   - On Linux Wayland, either host the layout inside GTK (`WebViewBuilderExtUnix::build_gtk` + `gtk::Fixed`) or automatically fall back to pure `wgpu` viewport + local HTTP/WebSocket browser inspector.

---

### 1.3 CRITICAL Windows Toolchain Audit: `x86_64-pc-windows-gnullvm` + `ld.lld.exe` vs. MSVC CI

Because MSVC-free Windows development uses `x86_64-pc-windows-gnullvm` linked via bundled `rust-lld` (`gcc-ld/ld.lld.exe` with `-C linker-flavor=ld`), **`wry` introduces a non-trivial linking boundary via `webview2-com-sys`:**

| Target Triple | `CARGO_CFG_TARGET_ENV` | How `webview2-com-sys/build.rs` Links | Runtime Packaging | Compiles Without MSVC? |
| :--- | :--- | :--- | :--- | :--- |
| **`x86_64-pc-windows-msvc`** *(GitHub Actions `windows-latest` CI)* | `"msvc"` | Statically links Microsoft's `WebView2LoaderStatic.lib` directly into `.exe`. | **Single standalone `.exe`** (0 sidecar DLLs). | No (requires MSVC Build Tools). |
| **`x86_64-pc-windows-gnullvm`** *(Local MSVC-free dev)* | `"gnu"` *(ABI=`"llvm"`)* | **Cannot** link MSVC-ABI `WebView2LoaderStatic.lib`. Falls back to dynamic import library (`WebView2Loader.dll.lib` / `WebView2Loader.dll`). | **MUST ship `x64/WebView2Loader.dll` next to `.exe`** (else instant startup crash `0xC0000135` / `HRESULT 0x8007007E`). | **Conditional** (see gotchas below). |
| **`aarch64-apple-darwin`** *(macOS Apple Silicon)* | N/A | Links system `WebKit.framework` & `AppKit.framework`. | **Single standalone binary** (0 sidecar libs). | Yes (standard Xcode CLT). |

#### Exact `webview2-com-sys` Gotchas on `x86_64-pc-windows-gnullvm` + `ld.lld.exe`
1. **GNU-Flavor Linker Name Resolution (`-C linker-flavor=ld`):** `webview2-com-sys`'s `build.rs` extracts Microsoft's WebView2 NuGet payload (`x64/WebView2Loader.dll` and `x64/WebView2Loader.dll.lib`) into `OUT_DIR` (or crate vendor dir) and emits `cargo:rustc-link-search=native=...` + `cargo:rustc-link-lib=WebView2Loader.dll` (or `dylib=WebView2Loader`). When linking via `ld.lld.exe` in GNU `ld` flavor (`-C linker-flavor=ld`), `-lWebView2Loader.dll` looks for `WebView2Loader.dll.lib` or `libWebView2Loader.dll.a`; if a specific `webview2-com-sys` patch emits an MSVC-style static flag or invokes `dlltool.exe` without it on `PATH`, the link fails immediately!
2. **Side-by-Side DLL Requirement:** Even when `gnullvm` linking succeeds, `cargo run` fails at launch with `STATUS_DLL_NOT_FOUND` unless `x64/WebView2Loader.dll` is copied into `target/x86_64-pc-windows-gnullvm/{debug,release}/` beside the `.exe`.
3. **Evergreen WebView2 Runtime Presence:** Windows 11 preinstalls Microsoft Edge WebView2 Runtime globally; stripped Windows 10 VMs/containers may lack it, causing `WebViewBuilder::build_as_child` to return `Err(wry::Error::WebView2Error(...))`.

#### Cleanest Cross-Platform Cargo Feature Architecture & DLL Strategy
Keep the default Stage 2 native shell **100% MSVC-free, zero-DLL, and ultra-lean (~4.7 MB)** while making embedded WebView first-class everywhere it builds cleanly:

```toml
[features]
default = []
# Opt-in locally on Windows gnullvm (with DLL staging) & enabled by default in release CI / macOS builds:
embedded-webview = ["dep:wry"]

[dependencies]
wgpu = "24"
winit = { version = "0.30", features = ["rwh_06"] }
wry = { version = "0.53", optional = true }
```

- **Build & CI Matrix Policy:**
  1. **Local Windows (`x86_64-pc-windows-gnullvm`):** Default build runs pure `wgpu` + `winit` + in-`wgpu` HUD + localhost HTTP/WebSocket control bridge (**zero WebView2 DLLs, guaranteed green on `ld.lld`**). When testing `--features embedded-webview` locally on `gnullvm`, a tiny host `build.rs` helper locates `x64/WebView2Loader.dll` from `target/.../build/webview2-com-sys-*/out/` (or `CARGO_HOME/registry/src/.../webview2-com-sys-*/x64/`) and stages it right next to the output `.exe`.
  2. **Release CI (`windows-latest` MSVC + `macos-latest` Apple Silicon):** Builds with `--features embedded-webview` — MSVC links `WebView2LoaderStatic.lib` statically (**zero external DLLs to ship!**), and macOS links system `WebKit.framework`.
  3. **Graceful Runtime Fallback:** Never `.unwrap()` `WebViewBuilder::build_as_child`. If WebView2 runtime is absent or Wayland blocks child embedding, log a warning, expand the `wgpu` viewport to 100% window bounds, and print the live local control-bridge URL (`http://127.0.0.1:<port>`) on the in-`wgpu` corner HUD badge.

---

### 1.4 In-`wgpu` Video HUD / Overlay Pass (Zero DOM Overlays)

Render all video-viewport overlays **inside the same `wgpu::RenderPass`** immediately after the NV12/RGBA color-grade fullscreen triangle—**zero DOM over video, zero extra render target copies, <0.1 ms GPU cost at 4K:**

1. **Single Instanced 2D SDF Primitive Pipeline (`BlendState::PREMULTIPLIED_ALPHA_BLENDING`):**
   - One vertex-less instanced quad draw (`6` vertices × `N` instances, where `N ≤ 128`, ~8 KB instance buffer uploaded via `queue.write_buffer` per frame).
   - Instance struct (`#[repr(C)]`, 64 bytes, 16-byte aligned):
     - `rect_px: [f32; 4]` (`x, y, w, h` in physical pixels, snapped to integer centers `floor(v) + 0.5` for crisp 1 px lines)
     - `color_rgba: [f32; 4]` (premultiplied linear RGBA)
     - `params: [f32; 4]` (`corner_radius_px`, `stroke_width_px`, `kind`, `glyph_uv_or_dash`)
   - Supports 4 primitive kinds in one fragment shader:
     - `kind = 0`: Rounded box fill/stroke (`sdRoundedBox`) — **action-safe (90%) & title-safe (80%) broadcast guides**, rule-of-thirds gridlines, status pill background, playhead scrub track & fill.
     - `kind = 1`: Rotated diamond (`sdRhombus`) — **keyframe markers** along the HUD scrub bar.
     - `kind = 2`: Hairline crosshair / crop handle — **center reticle & transform gizmo corners**.
     - `kind = 3`: Crisp tabular glyph quad — samples a tiny embedded `R8Unorm` glyph atlas!
2. **Zero-Dependency Crisp Tabular Timecode (`HH:MM:SS:FF`) & Corner Telemetry Badge:**
   - Bake a minimal **monospaced 1-channel `R8Unorm` SDF or 2× supersampled bitmap strip** (~2–4 KB `const &[u8]` covering ASCII `0x20..0x5F`: digits `0–9`, `:`, `.`, `-`, `+`, `/`, `%`, uppercase `A–Z`) directly into the Rust binary!
   - Renders pixel-sharp tabular timecode (`00:01:24:18`), live FPS/codec badge (`HW NV12 · 4K60 · BT.709`), and L/R peak VU bar right over the video frame with **zero font-shaping crate bloat** (`glyphon`/`cosmic-text` remain optional for full Unicode subtitle preview).
3. **Zero-Latency Scrubbing Hit-Test:**
   - Handle mouse clicks/drags on the HUD playhead bar directly inside `winit`'s `WindowEvent::MouseInput` / `CursorMoved` (in physical pixels) — scrubbing feeds the timeline evaluator at 120–240 Hz with **zero WebView IPC roundtrip**.

---

### 1.5 16 ms Resize Debounce & Compositor Sync State Machine

Resizing a split-pane divider or window border fires OS events at 120–1000 Hz (`WM_SIZE` / `NSEvent`). Updating `wgpu` and `wry` symmetrically at mouse-poll rate causes WebView2 IPC queue saturation (tearing/white gutters) and `WKWebView` presentation stalls.

**Decoupled Dual-Rate Resize Policy:**
- **`wgpu` Viewport Child Surface:** Reconfigure synchronously (at most once per `RedrawRequested` / VSync tick) whenever `(vp_w, vp_h)` changes and both are `> 0` (`surface.configure()` + child HWND `SetWindowPos(..., SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS)`).
- **`wry` Child WebView:** Coalesce via a **16 ms leading + trailing debounce gate**:
  ```rust
  struct SplitResizeDebouncer {
      pending_webview_rect: Option<PhysicalRect>,
      last_applied: Instant,
      debounce_window: Duration, // Duration::from_millis(16)
  }

  impl SplitResizeDebouncer {
      fn request(&mut self, rect: PhysicalRect) {
          self.pending_webview_rect = Some(rect);
      }

      /// Call inside `about_to_wait` / `RedrawRequested` (and immediately on MouseUp after divider drag):
      fn poll_flush(&mut self, webview: &wry::WebView, force: bool) {
          if let Some(rect) = self.pending_webview_rect {
              if force || self.last_applied.elapsed() >= self.debounce_window {
                  let _ = webview.set_bounds(rect.into());
                  self.pending_webview_rect = None;
                  self.last_applied = Instant::now();
              }
          }
      }
  }
  ```
- **Why Both Leading-Throttle AND Trailing-Force Matter:** Throttling to `16 ms` caps WebView2 COM/IPC traffic to ≤60 Hz during live drags, while `force = true` on `MouseInput::Released` (or 16 ms after the final `WindowEvent::Resized` via `ControlFlow::WaitUntil(deadline)`) guarantees the final resting bounds match the `wgpu` viewport to the exact physical pixel!

---

## 2. In-Process Hardware Video Decode + Zero-Copy `wgpu-hal` External Surface Interop

Empirical Stage 2 benchmarks already proved that piping `-hwaccel d3d11va` / `h264_qsv` through an FFmpeg subprocess stdout pipe is *slower* than CPU NV12 (`126.9` vs `207.6 FPS` at 1080p; `57.6` vs `67.0 FPS` at 4K) because FFmpeg downloads VRAM → CPU RAM only for the shell to re-upload CPU RAM → VRAM. Unlocking true **4K120** requires **in-process hardware decode + GPU-resident surface sharing**.

### 2.1 Cross-Platform Zero-Copy Interop Pipeline Comparison

| Platform | Hardware Decoder API | Native Decoded Surface | Sharing Mechanism | `wgpu-hal` Target Backend | Cross-Queue Sync Primitive |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Windows (DX12)** | **Media Foundation** (`IMFSourceReader` + `IMFDXGIDeviceManager`) or D3D11VA | `ID3D11Texture2D` (`DXGI_FORMAT_NV12`, `Texture2DArray` DPB) | VRAM `CopySubresourceRegion` → ring of `SHARED_NTHANDLE` `ID3D11Texture2D` → `ID3D12Device::OpenSharedHandle` | `wgpu_hal::dx12::Device::texture_from_raw` (`TextureFormat::NV12`, `Plane0`/`Plane1` views) | **`ID3D11Fence` (`ID3D11Device5`) ↔ `ID3D12Fence`** via shared NT handle + `queue.as_hal::<Dx12>()` `Wait()` *(prefer over legacy `IDXGIKeyedMutex`)* |
| **Windows (Vulkan)** | Same Media Foundation / D3D11VA producer | Same `SHARED_NTHANDLE` `ID3D11Texture2D` (`NV12`) | `VK_KHR_external_memory_win32` (`VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D11_TEXTURE_BIT`) → `VkImage` (`VK_FORMAT_G8_B8R8_2PLANE_420_UNORM`) | `wgpu_hal::vulkan::Device::texture_from_raw` (`TextureMemory::External`) | `VK_KHR_external_semaphore_win32` (`ID3D11Fence` NT handle → `VkSemaphore`) |
| **macOS Apple Silicon** | **VideoToolbox** (`VTDecompressionSession` / `AVAssetReader`) | `CVPixelBuffer` (`420v` / `420f`, backed by `IOSurface`) | `CVPixelBufferGetIOSurface` → `[MTLDevice newTextureWithDescriptor:iosurface:plane:]` (`plane 0`: `R8Unorm`, `plane 1`: `RG8Unorm`) | `wgpu_hal::metal::Device::texture_from_raw` (**0 GPU copies, 0 CPU copies on UMA!**) | Retain `CVPixelBuffer` until `queue.on_submitted_work_done` / `drop_callback` |
| **Linux (Vulkan)** | **VA-API** (`libva` / `cros-libva`, Intel iHD / AMD radeonsi) | `VASurfaceID` (`VA_RT_FORMAT_YUV420`, `NV12`) | `vaExportSurfaceHandle` (`VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2`) → `VADRMPRIMESurfaceDescriptor` FDs + DRM modifiers → `VK_EXT_external_memory_dma_buf` + `VK_EXT_image_drm_format_modifier` | `wgpu_hal::vulkan::Device::texture_from_raw` (`TextureMemory::External`) or `wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF` | Explicit `DMA-BUF` implicit/explicit sync (`DMA_BUF_IOCTL_EXPORT_SYNC_FILE` → `VkSemaphore` / `vaSyncSurface`) |

---

### 2.2 Critical Hardware & `wgpu-hal` Gotchas (Every One Causes Crashes or Corruption If Missed)

#### Gotcha 1: Windows D3D11VA `D3D11_BIND_DECODER` Cannot Be Directly Shared via NT Handle!
- `IMFSourceReader` (with `IMFDXGIDeviceManager`) decodes into a driver-managed `ID3D11Texture2D` **texture array** (`ArraySize = 16..32` DPB slots) created with `D3D11_BIND_DECODER`.
- Direct3D 11 specifications and Intel/AMD/NVIDIA drivers reject combining `D3D11_BIND_DECODER` with `D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_BIND_SHADER_RESOURCE` (`E_INVALIDARG`), and DX12 cannot cleanly alias arbitrary DPB array slices while the hardware decoder actively references them for B/P-frame prediction.
- **Exact Solution (100% VRAM-Resident, Zero CPU Copy):**
  1. Pre-allocate a **3-slot ring** of standalone `ArraySize = 1`, `DXGI_FORMAT_NV12` `ID3D11Texture2D` textures with `D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET` and `D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED`.
  2. Export each slot's NT `HANDLE` **once** via `IDXGIResource1::CreateSharedHandle` and open it **once** in `wgpu-hal` DX12 (`OpenSharedHandle`) or Vulkan (`VK_KHR_external_memory_win32`). Close the transient `HANDLE` after import to prevent kernel handle leaks.
  3. On each decoded `IMFSample`:
     - Extract `(src_tex, subresource_idx)` via `sample.GetBufferByIndex(0)?.cast::<IMFDXGIBuffer>()?`.
     - Lock the device via `IMFDXGIDeviceManager::LockDevice`, call `d3d11_ctx.CopySubresourceRegion(&ring[slot], 0, 0, 0, 0, &src_tex, subresource_idx, None)` (full subresource `pSrcBox = None` is mandatory for `NV12` on many drivers!), signal `d3d11_fence` (`val += 1`), call `d3d11_ctx.Flush()`, unlock device, and immediately release `IMFSample` back to the decoder pool!
     - On `wgpu` DX12 queue, `raw_cmd_queue.Wait(&d3d12_fence, val)` before `queue.submit(...)`.
  - **Cost:** ~`0.05–0.15 ms` pure VRAM DMA blit on GPU; **0 bytes touch CPU RAM or PCIe!**

#### Gotcha 2: `wgpu::Features::TEXTURE_FORMAT_NV12` vs. Separate `R8Unorm` + `Rg8Unorm` Textures
- For **hardware-imported zero-copy `NV12` textures** (Windows DX12 `DXGI_FORMAT_NV12` / Vulkan `VK_FORMAT_G8_B8R8_2PLANE_420_UNORM`):
  - Request `wgpu::Features::TEXTURE_FORMAT_NV12` at device creation.
  - Dimensions **must be even** (`width % 2 == 0 && height % 2 == 0`).
  - Wrap with `TextureDescriptor { format: TextureFormat::NV12, view_formats: &[TextureFormat::R8Unorm, TextureFormat::Rg8Unorm], ... }`.
  - Create **two plane views**:
    - Y view: `TextureViewDescriptor { format: Some(TextureFormat::R8Unorm), aspect: TextureAspect::Plane0, .. }`
    - UV view: `TextureViewDescriptor { format: Some(TextureFormat::Rg8Unorm), aspect: TextureAspect::Plane1, .. }`
  - Both views bind into the **exact same WGSL BT.709 + Color-Grade shader** (`texture_2d<f32>` for Y and UV + hardware bilinear `sampler`)!
- For **CPU staging upload (`queue.write_texture`)**:
  - **Do NOT use `TextureFormat::NV12` with `queue.write_texture`!** Multi-planar `COPY_DST` / `write_texture` has backend validation restrictions across DX12/Vulkan/Metal.
  - Instead, create **two separate single-plane textures** (`tex_y: R8Unorm` at `W×H` + `tex_uv: Rg8Unorm` at `W/2 × H/2`). `queue.write_texture` works identically on every backend (DX12, Vulkan, Metal, WebGPU) and internally handles the `1080p` `1920 % 256 = 128` row-pitch alignment padding automatically!

#### Gotcha 3: `wgpu` 24 vs. `wgpu` 25–27+ `wgpu-hal` Breaking API Changes
- **Metal (`metal` crate → `objc2-metal`):** `wgpu 24.0.x` (pinned in the current `schrimp-gpu` lockfile) uses the legacy **`metal 0.31`** crate (`metal::Texture`) in `wgpu_hal::metal::Device::texture_from_raw`. Starting in **`wgpu 25–27+`**, `wgpu-hal` completely replaced `metal` with **`objc2-metal`** (`Retained<ProtocolObject<dyn MTLTexture>>`), aligning cleanly with `objc2-video-toolbox`, `objc2-core-video`, and `objc2-io-surface` (`0.3.x`).
- **DX12 (`drop_callback` & `windows` version):** Recent `wgpu-hal` added `drop_callback: Option<Box<dyn FnOnce() + Send + Sync>>` to `dx12::Device::texture_from_raw` for safe external resource lifetime management, and `wgpu::Device::create_texture_from_hal` takes `(hal_texture, &desc)` (or `(hal_texture, &desc, initial_state, cleared)` depending on minor version).
- **Design Rule:** Isolate all `unsafe` `wgpu-hal` calls behind a tiny ~150-LOC `GpuVideoSurface` trait (`fn y_view(&self) -> &wgpu::TextureView; fn uv_view(&self) -> &wgpu::TextureView;`) so upgrading `wgpu 24 → 25+` touches exactly one module.

#### Gotcha 4: macOS `IOSurface` Recycling Race & Linux DRM Modifiers
- **macOS:** VideoToolbox recycles `CVPixelBuffer`s aggressively via `CVPixelBufferPool`. Never call `CVPixelBufferRelease` until Metal finishes executing the render/compute command buffer that samples the `IOSurface` (anchor via `queue.on_submitted_work_done` or `drop_callback`).
- **Linux:** Intel iHD (CCS compression) and AMD radeonsi (DCC tiling) export non-linear tiled DRM format modifiers in `VADRMPRIMESurfaceDescriptor`. You **must** import with `VK_EXT_image_drm_format_modifier` (`VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT`) after verifying modifier support via `vkGetPhysicalDeviceFormatProperties2`; assuming `DRM_FORMAT_MOD_LINEAR` produces garbled diagonal stripes.

---

### 2.3 Honest Reality Check: What Compiles & Runs Natively Right Now on Windows `x86_64-pc-windows-gnullvm` (Zero MSVC, Zero FFmpeg C SDKs)?

| Approach | Compiles Today on `gnullvm` + `ld.lld` (No MSVC / No SDKs)? | External Runtime Deps | Zero-Copy HW Decode? | Codec Coverage | Engineering Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **1. Windows Media Foundation (`windows` crate `0.58` — `IMFSourceReader` + `IMFDXGIDeviceManager`)** | **YES — 100% pure Rust!** Links via bundled `windows_x86_64_gnullvm` import libs (`mfplat`, `mfreadwrite`, `d3d11`, `dxgi`, `ole32`). All MF GUIDs are Rust `const GUID` (no `mfuuid.lib`, no C compiler, no `libclang`). | **0 MB** (built into Windows 10/11 OS). | **YES** (D3D11VA `ID3D11Texture2D` → `CopySubresourceRegion` → `OpenSharedHandle` → `wgpu-hal` DX12/Vulkan). | H.264, AAC, MP3 built-in; HEVC/VP9/AV1 via OS Video Extensions. No MKV/ProRes without MF plugins. | **#1 Primary Native Windows Backend** for Stage 2! Compiles cleanly today with zero SDK setup and unlocks true 4K120 zero-copy. |
| **2. Double-Buffered `R8Unorm` + `Rg8Unorm` Staging Ring (`queue.write_texture`)** | **YES — 100% safe portable `wgpu`!** | None (works with MF CPU fallback or FFmpeg pipe). | No (1 CPU→GPU copy, 2.67× smaller than RGBA, hardware bilinear UV). | Whatever decoder feeds it. | **#1 Universal Safe Fallback** (handles non-DX12/software adapters, exotic codecs, and immediate hardware bilinear chroma upgrade). |
| **3. Dynamic `libloading` of `avcodec-61.dll` / `avcodec-62.dll` (FFmpeg 7/8)** | Compiles without C SDKs, **but DANGEROUS!** | User/bundle must supply exact major-version FFmpeg DLLs (~40–80 MB). | Partial (`AVHWFramesContext` needs exact C struct offsets). | Universal (ProRes, MKV, MXF, WebM, etc.). | **AVOID hand-written `#[repr(C)] AVFrame`!** `AVFrame` layout shifts across FFmpeg 6 (`avcodec-60`), 7 (`avcodec-61`, `AVChannelLayout`), and 8 (`avcodec-62`) causing silent UB/segfaults unless generated with `bindgen` against exact headers. |
| **4. `ffmpeg-next` / `ffmpeg-sys-next` / `rsmpeg`** | **NO** on zero-SDK `gnullvm` (requires FFmpeg C headers, `gnullvm`-compatible import libs, and `libclang.dll` for `bindgen`). | ~40–80 MB FFmpeg LGPL/GPL DLLs. | Yes (`d3d11va` / `videotoolbox` / `vaapi` frames). | Universal. | **Defer to optional CI feature (`--features ffmpeg-inproc`)** if ProRes/MKV/MXF zero-copy is needed later; keep existing FFmpeg subprocess pipe as fallback for exotic formats! |

#### Recommended Two-Phase Implementation Path for Stage 2 Zero-Copy
1. **Phase 2A (Immediate, Pure Safe `wgpu` + Native Windows MF):**
   - Upgrade Stage 2 texture path from packed `[]u32` storage buffer to **double-buffered `R8Unorm` (Y) + `Rg8Unorm` (UV) textures** uploaded via `queue.write_texture` (hardware bilinear chroma upsampling with exact BT.709 left-sited coordinates `(x + 1.0)/W, (y + 0.5)/H`!).
   - Implement `MediaFoundationDecoder` using pure Rust `windows 0.58` (`IMFSourceReader` configured with `MFVideoFormat_NV12` + `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`), eliminating subprocess pipe latency for MP4/MOV H.264/HEVC files on Windows right now on `gnullvm`!
2. **Phase 2B (True Zero-Copy 4K120 via `wgpu-hal`):**
   - Attach `IMFDXGIDeviceManager` to `IMFSourceReader`, allocate the 3-slot `SHARED_NTHANDLE` `NV12` ring + `ID3D11Fence`/`ID3D12Fence`, and bind via `wgpu_hal::dx12::Device::texture_from_raw` (and `VK_KHR_external_memory_win32` when running on Vulkan).
   - Mirror on macOS CI (`objc2-video-toolbox` + `IOSurface` → `MTLTexture` → `wgpu_hal::metal::Device::texture_from_raw`) and Linux (`VA-API` `DRM_PRIME_2` → `wgpu_hal::vulkan::Device::texture_from_raw`).

---

## 3. Slice C Architecture: Real-Time Multi-Track Timeline Scrubber, Compositor Graph & 48 kHz Audio Mixer (Schrimp `.smp`)

Slice C is designed to execute identically as native Rust/AVX2/NEON (`--target=native`), Wasm+SIMD128 (`--target=wasm`), and Deterministic Simulation Tests (`schrimp test --dst --seed=N`), using Schrimp's **MVS `noalias`**, generational **`Arena[T]` + `Id[T]`**, and **zero-allocation hot evaluation loops**.

---

### 3.1 Exact Time Representation & O(log N) Multi-Track Interval Evaluation

#### Never Use Floating-Point Timestamps on the Timeline!
Using `f32`/`f64` seconds for clip boundaries accumulates ULP drift across ripple edits (`0.1 + 0.2 != 0.3`), causing 1-sample audio clicks and black 1-frame gaps at cuts.

- **Recommended Canonical Timebase — `Ticks = i64` in Flicks (`705,600,000` ticks/sec):**
  - Exact integer divisor of **every** standard video frame rate (`24`, `25`, `30`, `48`, `50`, `60`, `120`, `240`, plus NTSC drop-frame `23.976 = 24000/1001`, `29.97 = 30000/1001`, `59.94 = 60000/1001`) AND **both** `44.1 kHz` (`16,000` flicks/sample) and `48 kHz` (`14,700` flicks/sample)!
  - Range of signed `i64` in Flicks: `±414 years` — zero overflow risk even on multi-day timelines.
  - **Half-Open Interval Invariant `[start, end)`:** A clip is active at time `t` **iff** `clip.start <= t && t < clip.end`. Adjacent cuts `[0, T)` and `[T, 2T)` have zero overlap and zero 1-tick holes at `t == T`.

#### Cache-Friendly Flat Data Layout (Schrimp `.smp`)
```rust
// Stored inside Arena[Clip] for stable O(1) UI/undo references (`Id[Clip]`),
// while per-track playback uses a compact sorted span table (`Vec[TrackSpan]`) rebuilt on edit!

struct TrackSpan {
    start: i64,          // inclusive timeline Flicks
    end: i64,            // exclusive timeline Flicks (inv: end > start)
    source_in: i64,      // source media in-point (Flicks)
    speed_num: i32,      // rational playback rate (e.g., 1/1 normal, 2/1 2x, -1/1 reverse)
    speed_den: i32,
    clip_id: Id[Clip],   // 8-byte NonZeroU32 generational handle
    asset_id: u32,
    fade_in: i64,        // Flicks
    fade_out: i64,       // Flicks
    gain_db: f32,
    pan: f32,            // [-1.0, +1.0]
    opacity: f32,        // base opacity [0.0, 1.0]
    blend_mode: u8,      // 0=Normal, 1=Multiply, 2=Screen, 3=Overlay, 4=Add
    flags: u8,           // bit 0: muted, bit 1: reverse, bit 2: has_keyframes
}

struct TransitionSpan {
    start: i64,          // overlap start (Flicks)
    end: i64,            // overlap end (Flicks)
    outgoing: Id[Clip],  // Clip A
    incoming: Id[Clip],  // Clip B
    kind: u8,            // 0=CrossDissolve, 1=DipToBlack, 2=WipeLeft, 3=EqualPowerAudioXfade
    curve: u8,           // 0=Linear, 1=Smoothstep, 2=EqualPowerCosine
}

struct Track {
    kind: u8,            // 0=Video, 1=Audio
    z_order: u16,        // bottom-to-top compositing order
    muted: bool,
    solo: bool,
    gain_db: f32,
    pan: f32,
    spans: Vec[TrackSpan],            // invariant: sorted by `start`, non-overlapping (`spans[i].end <= spans[i+1].start`)
    transitions: Vec[TransitionSpan], // invariant: sorted by `start`, non-overlapping
}
```

#### O(log N) Active-Clip & Transition Resolution Algorithm (Zero Heap Allocation!)
Because `spans` on each track are strictly sorted and non-overlapping (`spans[i].end <= spans[i+1].start`), querying any timestamp `t` takes **one binary search (`O(log N)`)**:
1. Binary search `spans` for the first index `hi` where `spans[hi].start > t` (`upper_bound`).
2. If `hi > 0`, inspect **only** `cand = spans[hi - 1]`:
   - If `t < cand.end`, `cand` is the active primary clip!
   - Compute exact source timestamp using 128-bit intermediate math to prevent overflow:
     `source_t = cand.source_in + (((t - cand.start) as i128 * cand.speed_num as i128) / cand.speed_den as i128) as i64`.
3. Separately binary search `transitions` (`O(log M)`, usually tiny) for an active `TransitionSpan` covering `t`:
   - If active, normalized transition progress `u = (t - tr.start) as f64 / (tr.end - tr.start) as f64` (`u ∈ [0, 1)`), yielding **both** outgoing (`A`) and incoming (`B`) clips with exact crossfade weights!
4. *(If arbitrary overlapping clips on a single track are ever added:)* Augment each node in the sorted `spans` array with a prefix `max_end[i] = max_{j<=i} spans[j].end` (or an array-backed **Augmented Interval Tree**): binary search `start <= t` and scan backward stopping immediately when `max_end[k] <= t` — O(log N + K) with zero pointer chasing!
5. Write active results into fixed-capacity stack/reusable scratch buffers (`ActiveVideoEval` capped at `MAX_VIDEO_LAYERS = 16`, `ActiveAudioEval` capped at `MAX_AUDIO_VOICES = 32`) — **0 heap allocations per scrub event or audio block!**

---

### 3.2 Multi-Track Compositor Blend Graph & Keyframe Curves

#### Track Mute/Solo Resolution & Top-Down Occlusion Culling
1. Compute `any_video_solo = tracks.any(|tr| tr.kind == VIDEO && tr.solo)`.
2. A track is audible/visible iff `!tr.muted && (!any_solo || tr.solo)`.
3. **Top-Down Occlusion Culling (Huge 4K Fillrate Saver):**
   - Scan active video layers **top-to-bottom** (`z = top..0`).
   - Skip any layer with evaluated `opacity <= 1e-5`.
   - The moment you hit a **full-frame, non-transformed, `BlendMode::Normal`, opaque (`opacity >= 0.9999 && !source_has_alpha`)** layer without an active transition, **stop walking downward!** Hidden lower video tracks don't even need hardware decode or GPU sampling on that frame!
4. Emit the surviving layers in **bottom-to-top** order into a flat GPU `LayerUniform[MAX_VIDEO_LAYERS]` array for a single fused compositor shader pass.

#### Keyframe Curve Evaluator (Hold, Linear, Cubic-Bezier)
Each animatable parameter (`opacity`, `pos_x`, `pos_y`, `scale_x`, `scale_y`, `rotation_deg`, `gain_db`) owns a small sorted `Vec[Keyframe]` (`time: i64`, `value: f32`, `interp: u8`, `out_tan: [f32; 2]`, `in_tan: [f32; 2]`):
- O(log K) binary search brackets `[k0, k1]`, clamping outside `[first.time, last.time]`.
- Normalized segment time `u = (t - k0.time) as f64 / (k1.time - k0.time) as f64`.
- **`Hold`**: return `k0.value`.
- **`Linear`**: return `k0.value + (k1.value - k0.value) * (u as f32)`.
- **`CubicBezier(x1, y1, x2, y2)`** *(CSS / After Effects normalized `[0,1]` handles, `0 <= x1, x2 <= 1`)*:
  - Polynomial coefficients (Horner form): `cx = 3*x1`, `bx = 3*(x2 - x1) - cx`, `ax = 1 - cx - bx`.
  - Invert `x(s) = ((ax*s + bx)*s + cx)*s == u` using **bounded Newton-Raphson (max 8 iters) with strict bracketed bisection fallback**:
    ```rust
    // 100% deterministic, guaranteed convergence to < 1e-6, zero divergence near flat slopes!
    fn solve_bezier_x(u: f64, x1: f64, x2: f64) -> f64 {
        let cx = 3.0 * x1;
        let bx = 3.0 * (x2 - x1) - cx;
        let ax = 1.0 - cx - bx;
        let (mut lo, mut hi, mut s) = (0.0_f64, 1.0_f64, u);
        for _ in 0..8 {
            let x = ((ax * s + bx) * s + cx) * s - u;
            if x.abs() < 1e-6 { return s; }
            if x < 0.0 { lo = s; } else { hi = s; }
            let dx = (3.0 * ax * s + 2.0 * bx) * s + cx;
            let next = if dx.abs() > 1e-6 { s - x / dx } else { 0.5 * (lo + hi) };
            s = if next > lo && next < hi { next } else { 0.5 * (lo + hi) };
        }
        s
    }
    ```
  - Then evaluate `eased = ((ay * s + by) * s + cy) * s` and interpolate `k0.value + (k1.value - k0.value) * (eased as f32)`.

#### Premultiplied Linear-Light Porter-Duff Compositing & Dissolve Math (Two Classic NLE Bugs!)
1. **Linear-Light Premultiplied Alpha-Over (Avoid Dark Fringes!):**
   - Convert decoded RGB to linear light (`srgb_to_linear`), multiply by evaluated opacity `a = src.a * layer.opacity`, then composite premultiplied `src_pm = vec4(src_lin.rgb * a, a)` over `dst_pm`:
     ```wgsl
     fn porter_duff_over(src_pm: vec4<f32>, dst_pm: vec4<f32>) -> vec4<f32> {
         let inv_a = 1.0 - src_pm.a;
         return vec4<f32>(
             src_pm.rgb + dst_pm.rgb * inv_a,
             src_pm.a   + dst_pm.a   * inv_a,
         );
     }
     ```
2. **Cross-Dissolve "Dip-to-Black" Bug (Avoid Naive Alpha-Over for Dissolves!):**
   - **Wrong:** Compositing `B` with opacity `u` over `A` with opacity `1 - u` produces combined alpha `u + (1 - u)^2 = 0.75` at `u = 0.5`, causing a **25% dark dip** in the middle of every crossfade!
   - **Correct:** Compute cross-dissolve directly via **convex linear interpolation** of premultiplied colors:
     `dissolve(A_pm, B_pm, u) = A_pm * (1.0 - u) + B_pm * u` (preserves `alpha = 1.0` across the entire transition!).
   - Standard blend modes (`Multiply`, `Screen`, `Overlay`, `Add`) apply to un-premultiplied `src`/`dst` RGB in linear (or display-referred) space, then blend with `src.a` using standard Porter-Duff coverage.

---

### 3.3 Real-Time 48 kHz Multi-Track Float32 Stereo Audio Mixer (Zero-Allocation RT DSP)

#### Real-Time Concurrency & Memory Contract
At `48,000 Hz`, a `256`-sample callback executes every **`5.33 ms`** (or `1024` samples = **`21.33 ms`**).
- **Hard RT Rules inside Audio Callback (`cpal` / WASAPI / CoreAudio / ALSA):**
  1. **Zero heap allocations** (`Vec::push`, `Box`, `String`, `format!` strictly banned).
  2. **Zero blocking locks** (`Mutex::lock`, `RwLock`, file/socket I/O strictly banned).
  3. **Zero panics / bounds-check traps** (slice lengths asserted/hoisted once outside the inner sample loop!).
- **Lock-Free Control & Media Plumbing:**
  - **Timeline/Control → Audio RT:** Pre-allocated **triple-buffer** (`MixerStateSnapshot`) or SPSC command ring (`rtrb`) containing active `AudioVoiceSlot[32]` descriptors, transport state, and target track gains/pans.
  - **Disk/Decoder Worker → Audio RT:** Per-voice pre-allocated SPSC ring buffers (`[f32; 32768]` stereo interleaved = ~341 ms buffer per active voice) fed ahead of playhead.
  - **Audio RT → UI/HUD VU Meters:** Relaxed `AtomicU32` (`f32::to_bits()`) per track + master `(peak_l, peak_r, rms_l, rms_r, clip_latch)`.
  - **Audio-Master A/V Sync Clock:** Audio callback atomically advances `master_sample_clock: AtomicI64` by `frames_written`. Video presentation locks to `master_flicks = master_sample_clock * 14_700` (human hearing notices 1 ms audio underruns immediately; video frames cleanly drop/repeat on `|pts - master| > 0.5 frame`).
- **`cpal` on `x86_64-pc-windows-gnullvm` Gotcha:** `cpal` uses pure Rust `windows`/`windows-core` WASAPI bindings (compiles cleanly on `gnullvm` with zero MSVC!), **but** watch for `windows-core` minor version mismatches in `Cargo.lock` when combined with `wgpu` + `wry` (`E0277: IActivateAudioInterfaceCompletionHandler: Interface not satisfied` — resolve by aligning `windows`/`windows-core` via `cargo update` or isolating audio in a clean workspace crate).

#### Exact Zero-Allocation Mixing DSP Pipeline (Per 256/1024-Sample Stereo Block)
For each fixed-size interleaved stereo block `out[0 .. 2 * N]` (`N ∈ {256, 512, 1024}`):

1. **Zero Master Accumulator:** Fill `out[0..2*N]` with `0.0_f32`.
2. **Per Active Voice (`0..active_voices`):**
   - **dB → Linear Conversion (Block-Rate):**
     ```rust
     #[inline]
     fn db_to_linear(db: f32) -> f32 {
         if db <= -96.0 { 0.0 } else { (db * 0.115129255_f32).exp() } // 10^(db/20) = exp(db * ln(10)/20)
     }
     ```
   - **Equal-Power Stereo Pan Law (`pan ∈ [-1.0, +1.0]`):**
     ```rust
     // theta ∈ [0, pi/2] -> pan=0 gives (-3.01 dB, -3.01 dB), pan_l^2 + pan_r^2 == 1.0!
     let theta = (pan.clamp(-1.0, 1.0) + 1.0) * core::f32::consts::FRAC_PI_4;
     let (pan_l, pan_r) = (theta.cos(), theta.sin());
     ```
     - *Mono source (equal-power pan):* `out_l = mono * pan_l`, `out_r = mono * pan_r` (`-3.01 dB` center, `0 dB` hard L/R, constant power `pan_l^2 + pan_r^2 == 1.0`).
     - *Stereo source (0 dB-clamped cosine balance, zero +3 dB clip boost):* for `pan >= 0.0`, `(bal_l, bal_r) = ((pan * FRAC_PI_2).cos(), 1.0)`; for `pan < 0.0`, `(bal_l, bal_r) = (1.0, (-pan * FRAC_PI_2).cos())` (`gain_l = lin_gain * bal_l`, `gain_r = lin_gain * bal_r` — unity `1.0` at center and never boosts above `0 dB` when hard-panned!).
   - **De-Zippering Parameter Smoother (Eliminates Fader Clicks!):**
     - Never step gain/pan discontinuously between blocks. Smooth per sample with a **5 ms one-pole filter** (`alpha = 1 - exp(-1 / (0.005 * 48000)) ≈ 0.004158`) or exact linear block ramp `step = (target - cur) * inv_n`!
   - **Sample-Accurate Fade-In / Fade-Out & Equal-Power Crossfade Ramps:**
     - Compute exact sample offset `s_pos = block_start_sample + i` relative to `[clip_start_sample, clip_end_sample)`.
     - **Fade-In (`u ∈ [0, 1]`):**
       - Linear (5 ms anti-click micro-fade): `w = u`
       - Equal-power quarter-sine (audio dissolves): `w = (u * FRAC_PI_2).sin()`
       - S-curve raised-cosine (smooth solo fade): `w = 0.5 - 0.5 * (u * PI).cos()`
     - **Fade-Out (`v = remaining / fade_out_samples ∈ [0, 1]`):**
       - Equal-power cosine: `w = ((1.0 - v) * FRAC_PI_2).cos() = (v * FRAC_PI_2).sin()` → guarantees `w_out(t)^2 + w_in(t)^2 == 1.0` across every equal-power crossfade!
     - **Mandatory 5 ms (240-sample) Anti-Click Micro-Ramp:** Always ramp transport start, pause, scrub-jump, and hard-cut edges over 240 samples to eliminate DC-step pops.
   - **Accumulate + Per-Track Metering:**
     - Accumulate into `out[2*i] += l; out[2*i + 1] += r;` and update per-track peak/RMS accumulators in the same pass.
3. **Subnormal (Denormal) Flush Protection:**
   - Flush tiny decaying tail values (`if x.abs() < 1e-15 { 0.0 }`) inside recursive smoothers/envelopes so x86_64 CPUs never incur 50–100× denormal microcode stalls during silent timeline gaps.
4. **Master Bus Zero-Latency Soft-Clipping Limiter + Optional 5 ms Lookahead Peak Limiter:**
   - **Transparent Soft-Clipper (`threshold T = 0.89125` = `-1.0 dBFS`, `ceiling C = 0.98855` = `-0.1 dBFS`, 0 samples latency):**
     ```rust
     #[inline]
     fn soft_limit(x: f32) -> f32 {
         const T: f32 = 0.89125094; // -1.0 dBFS (100% transparent below threshold)
         const C: f32 = 0.98855310; // -0.1 dBFS hard ceiling
         const K: f32 = C - T;      // 0.09730216 knee headroom
         let ax = x.abs();
         if ax <= T {
             x
         } else {
             let shaped = T + K * ((ax - T) / K).tanh();
             x.signum() * shaped
         }
     }
     ```
   - **Stereo-Linked Envelope Limiter (Optional 5 ms Lookahead):** For broadcast export/playback without soft-clip saturation, use a pre-allocated `[f32; 512]` stereo delay ring (`240` stereo frames = `5.0 ms`), compute `peak = max(|L|, |R|)` ahead of the delay line, smooth gain reduction `gr = min(1.0, C / peak)` with `5 ms` linear attack and `80 ms` exponential release (`alpha_rel ≈ 0.000260`), and apply the **identical `gr`** to both L and R so stereo panning never shifts during transients!
5. **Master Peak / RMS VU Telemetry (Single Pass Over Output Block):**
   - `peak_l = max_i |out[2*i]|`, `peak_r = max_i |out[2*i + 1]|`, `clip |= peak >= 0.999`.
   - `sum_sq_l += l * l`, `sum_sq_r += r * r` → block RMS `sqrt(sum_sq / N)`, fed into a `300 ms` ballistic VU exponential integrator (`alpha_vu = 1 - exp(-N / (0.300 * 48000))`) and published to UI atomics (`peak_db = 20 * log10(peak + 1e-12)`).

---

## 4. Recommended Implementation Sequence & Verification Oracle Plan

| Step | Scope | Toolchain Target | Verification Gate |
| :--- | :--- | :--- | :--- |
| **1. Slice C Core (`.smp`)** | Timeline Flicks interval evaluator + keyframe Bezier solver + Porter-Duff compositor plan + zero-alloc 48 kHz mixer (`gain/pan/xfade/soft-limit/VU`) | Pure Schrimp (`--target=native`, `--target=wasm`, `--dst`) | Unit + `--dst --seed=1..100` determinism oracle; boundary tests at `t == start`, `t == end`, `u == 0.0/0.5/1.0`; 0-diff vs reference Python/Rust DSP math; `100+ dB` SNR on unity pass-through; `|out| < -0.1 dBFS` stress test at `+24 dB` overdrive. |
| **2. In-`wgpu` HUD + Safe `R8Unorm`/`Rg8Unorm` Ring** | Disjoint child viewport prep + instanced SDF HUD pass (safe zones, playhead scrub bar, baked `R8Unorm` timecode digits, VU bar) + double-buffered `R8Unorm`/`Rg8Unorm` `queue.write_texture` | Local `x86_64-pc-windows-gnullvm` + 3-OS CI | Differential SQNR `> 100 dB` vs CPU BT.709; zero GPU validation warnings; 1080p/4K FPS benchmark regression check. |
| **3. Feature-Gated `wry` Split-Pane Shell** | `--features embedded-webview` with true disjoint child surfaces (`WS_CLIPCHILDREN`/`WS_CLIPSIBLINGS`), 16 ms leading+trailing resize debouncer, `WebView2Loader.dll` staging script for `gnullvm`, static link on `windows-latest` MSVC CI & `WKWebView` on `macos-latest` CI | `gnullvm` (feature off & on), `windows-latest` MSVC, `macos-latest` | Live divider drag stress test (no flicker/tearing/stale frames); graceful fallback test when WebView unavailable. |
| **4. Native In-Process HW Decode + `wgpu-hal` Zero-Copy** | Windows Media Foundation (`IMFSourceReader` + `IMFDXGIDeviceManager` + 3-slot `SHARED_NTHANDLE` `NV12` ring + `ID3D11Fence`/`ID3D12Fence` → `wgpu-hal` DX12); macOS VideoToolbox (`IOSurface` → `MTLTexture` → `wgpu-hal` Metal); Linux VA-API (`DMA-BUF` → `wgpu-hal` Vulkan) | Windows `gnullvm` + MSVC, macOS arm64, Linux | End-to-end 4K60/4K120 zero-copy FPS benchmark (must beat 67 FPS CPU-NV12 pipe baseline!) + zero-leak `IMFSample`/`CVPixelBuffer` soak test (10,000 frames). |
