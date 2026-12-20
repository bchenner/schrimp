# Track 13: Schrimp Wave 2 — Advanced GPU Compilation, Textures, Shader AD, Native Backends & Formal Proof-Gate

> **Target:** Schrimp (`.smp`) Wave 2 — `CHECKLIST.md` §3 (remaining 8 advanced GPU items)
> **Scope:** Strictly public-safe engineering specification, exact wire/IR/target syntax, cross-driver validation rules, and concrete implementation traps grounded in W3C WGSL, WebGPU / `wgpu` 24 (Naga), Descend (PLDI 2024), Odin, Khronos Slang (`Slang.D`), NVIDIA PTX ISA 8.4, LLVM AMDGPU, Apple Metal 3.2/4.0 MSL, Faial (CAV 2021), NVIDIA `cuda-oxide` 0.5, Bend 2, and Lean 4.

---

## Summary of New Diagnostic Codes & Compiler Seam Map

Continuing Schrimp v0.4's diagnostic namespace (`OWN001–004`, `LIN001–004`, `CAP001–003`, `SPEC001–006`, `GPU001–004`, `DEP001`):

| Code | Subsystem | Static Check / Trap Prevented |
| :--- | :--- | :--- |
| **`GPU004`** *(updated)* | `@shared_tile` | Enforce `<= 16,384 B` WebGPU portable floor using **padded** stride `H * (W + 1)` + WGSL alignment rounding. |
| **`GPU005`** | Disjoint `View` | Reject overlapping mutable views / aliasing parent `View` after `split_at` or `chunks_mut`. |
| **`GPU006`** | Textures | Reject `textureSample` in `@compute` `gpu fn` (must use `textureSampleLevel`), illegal storage formats (`r8unorm`, `rgba8unorm-srgb`), or `textureLoad` on write-only storage textures. |
| **`GPU007`** | `plane::*` | Reject subgroup collectives inside thread-divergent branches (`lane_id`-dependent `if`) and warn on hardcoded warp size `32`. |
| **`GPU008`** | Tier-3 `unsafe gpu` | Require `unsafe gpu fn` / `unsafe {}` for raw PTX/AMDGPU/Metal intrinsics, `tile::mma`, `mbarrier`, and unchecked device indexing. |
| **`GPU009`** | `gpu_graph` | Reject reading uninitialized `g.alloc` device buffers, single-dispatch buffer aliasing, or dropping `@linear` `GpuGraph` without `.join()`. |
| **`SOA001–002`** | `@soa` / `SoaVec[T]` | Forbid mutating column length independently (`SOA001`) and recursive `@soa` structs (`SOA002`). |
| **`AD001–004`** | `@diff` Shader AD | Reject non-differentiable ops without `@no_diff` (`AD001`), dynamic/unbounded mutable loops in reverse AD (`AD002`), non-scalar return on `grad_<fn>` (`AD003`), and unguarded singularity division (`AD004`). |
| **`PRF001–003`** | `@verify(...)` | Report failed DRF witness (`PRF001`), out-of-bounds witness (`PRF002`), or non-uniform barrier witness (`PRF003`) as structured JSON. |

---

## 1. Auto `+1` Bank-Conflict-Free `SharedTile` Padding & Descend-Style Disjoint `View` Splitting

### 1.1 Exact Bank-Conflict Math & `+1` Stride Lowering

Modern GPU shared SRAM (NVIDIA SM shared memory, AMD LDS, Apple Silicon threadgroup SRAM) is organized into **32 banks × 4-byte (`32-bit`) words**. For a 4-byte word index $a$, the hardware bank is $a \bmod 32$. When a warp of 32 threads accesses a column of a 2D tile with row stride $S$ (in elements) and element width $E$ (in 4-byte words), the serialization degree is:

$$\text{conflict\_way} = \gcd(S \cdot E,\; 32)$$

| Element Type | WGSL Alignment / Width ($E$) | Nominal Width $W$ | Padded Stride $S$ | Word Stride $S \cdot E$ | $\gcd(S \cdot E, 32)$ | Verdict |
| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| `f32` / `u32` / `i32` | `4 B` ($E = 1$) | `16` | `17` | `17` | **1** | **Conflict-free** |
| `f32` / `u32` / `i32` | `4 B` ($E = 1$) | `32` | `33` | `33` | **1** | **Conflict-free** |
| `Vec2` (`vec2<f32>`) | `8 B` ($E = 2$) | `16` / `32` | `17` / `33` | `34` / `66` | **2** | **TRAP: 2-way conflict!** |
| `Vec3` / `Vec4` (`vec4<f32>`) | `16 B` ($E = 4$) | `16` / `32` | `17` / `33` | `68` / `132` | **4** | **TRAP: 4-way conflict!** |

**Schrimp Wave 2 Lowering Spec (`codegen_wgsl.rs` + `codegen_rust.rs`):**
- **Surface syntax:** `@shared_tile(tile, T, H, W)` (or `SharedTile[T, H, W]`), accessed via `tile_get(tile, y, x)` / `tile_set(tile, y, x, val)`.
- **Auto `+1` padding policy:**
  - For 4-byte scalar elements (`f32`, `u32`, `i32`): if `W >= 8 && W % 2 == 0`, set `STRIDE = W + 1` (`16 -> 17`, `32 -> 33`), else `STRIDE = W`.
  - For `Vec2`/`Vec3`/`Vec4` tiles: **either** auto-split into conflict-free scalar SoA planes (`tile_x`, `tile_y`, ...) each padded to `W + 1` (optimal when channels are processed independently) **or** apply **XOR swizzle** `x_swz = x ^ (y & (W - 1))` when `W` is a power of two (zero extra memory bytes AND 100% conflict-free for `vec4<f32>`!).
- **Exact WGSL declaration & 2D indexing formula:**
  ```wgsl
  // @shared_tile(tile, f32, 32, 32)  -->  padded stride = 33, total = 32 * 33 = 1056
  var<workgroup> tile: array<f32, 1056>;

  // tile_get(tile, y, x)  -->  tile[(u32(y)) * 33u + (u32(x))]
  // tile_set(tile, y, x, v)  -->  tile[(u32(y)) * 33u + (u32(x))] = v;
  ```
- **Exact 16 KB WebGPU Workgroup Budget Math (`GPU004`):**
  WebGPU's guaranteed portable floor (`maxComputeWorkgroupStorageSize`) is **`16,384` bytes**. `check.rs` **must** sum **padded** byte counts rounded up to each array's WGSL alignment (`16` for `Vec3`/`Vec4`, `8` for `Vec2`, `4` for scalars):

  | Tile Declaration | Unpadded Bytes | Padded (`H * (W + 1)`) Bytes | Fits 16 KB Floor? |
  | :--- | :---: | :---: | :--- |
  | `16×16` `f32` (`16×17`) | `1,024 B` | **`1,088 B`** | Yes (`15×` headroom) |
  | `32×32` `f32` (`32×33`) | `4,096 B` | **`4,224 B`** | Yes (A+B GEMM tiles = `8,448 B`) |
  | `20×20` halo `Vec4` (`20×21`, `r=2` blur) | `6,400 B` | **`6,720 B`** | Yes (`2×` occupancy) |
  | `32×32` `Vec4` (`32×33`) | `16,384 B` | **`16,896 B`** | **NO — EXCEEDS 16 KB by 512 B! (`GPU004`)** |

  > **Gotcha #1 (The 512-Byte Overflow Cliff):** Checking unpadded `32 × 32 × 16 = 16,384 B` passes, but auto-padding to `32 × 33 × 16 = 16,896 B` silently crashes Naga/WebGPU pipeline creation! Always run `GPU004` *after* padding calculation, and emit an actionable hint suggesting XOR-swizzle or `16×16` tiling.
  > **Gotcha #2 (WGSL Integer Type Strictness):** Mixing `i32` coordinates with `33u` fails Naga validation. Explicitly wrap/type tile indices as `u32(...)` in WGSL codegen.
  > **Gotcha #3 (Uniformity with `@shared_tile`):** As established in Schrimp v0.4, **never** auto-emit `if (gid_x >= width) { return; }` before a kernel using `@shared_tile` + `sync_block()`. Clamp edge loads and guard only global output writes.

### 1.2 Descend-Style Disjoint `View` Splitting (PLDI 2024)

Modeled on Descend's hierarchical borrow-checked views, Schrimp proves safe parallel write disjointness in **`O(N)` type-check time** (zero SMT overhead):

- **Symbolic Interval Metadata (in `check.rs`):** Every lexical `View[T]` binding tracks `(root_buf: Sym, lo: LinExpr, hi: LinExpr, is_mut: bool)`.
- **Core Disjoint Combinators:**
  - `let (left, right) = view.split_at(mid);`
    - Consumes/freezes `view` for the remainder of the lexical scope (parent cannot be read/written while `left`/`right` are live — enforces MVS uniqueness).
    - Assigns `left -> (root, [lo, mid))` and `right -> (root, [mid, hi))`.
    - Runtime safety clamp: `let __m = min(mid, view_len);` guarantees `lo <= __m <= hi` without panicking or overlapping.
  - `let chunk = view.chunk_for(tid, chunk_size);`
    - Assigns `(root, [tid * K, min((tid + 1) * K, len)))` — statically proves thread `t1 != t2` access disjoint intervals!
- **Disjointness Check (`GPU005`):** Two mutable views `(b1, [l1, r1))` and `(b2, [l2, r2))` are provably disjoint iff `b1 != b2` OR `r1 <= l2` OR `r2 <= l1` (syntactically matching `mid` from `split_at`, or constant/affine inequalities). Reject any simultaneous mutable use of overlapping views or parent+child views with `GPU005`.
- **Zero-Cost WGSL Lowering Trap:** WGSL forbids storing `ptr<storage, ...>` inside structs or returning pointers from functions. Therefore, `View[T]` **must be scalarized/inlined at codegen time** into `(base_buf_ident, offset_u32, len_u32)` local variables, lowering `v[i]` to `base_buf[v_off + i]` and `v.len` to `v_len`.

---

## 2. GPU 2D/3D Textures & Samplers in WGSL (`Tex2D`, `Tex3D`, `StorageTex2D`)

### 2.1 Exact WGSL Binding Declarations

Texture and sampler parameters are **handle-space resources**: they **must** use bare `var` (NEVER `var<uniform>` or `var<storage>`) and **must be excluded** from the auto-generated `struct Params` uniform block!

| Schrimp Type | Default Format / Access | Exact WGSL Declaration |
| :--- | :--- | :--- |
| `Tex2D` / `Tex2D[f32]` | Sampled 2D float (`R8Unorm`, `Rg8Unorm`, `Rgba8Unorm`, `R16Float`, etc.) | `@group(G) @binding(B) var name: texture_2d<f32>;` |
| `Tex2D[u32]` / `Tex2D[i32]` | Sampled 2D integer (unfilterable) | `@group(G) @binding(B) var name: texture_2d<u32>;` |
| `Tex3D` / `Tex3D[f32]` | Sampled 3D volume (e.g., 3D LUT / SDF volume) | `@group(G) @binding(B) var name: texture_3d<f32>;` |
| `Sampler` | Hardware bilinear/trilinear/nearest sampler | `@group(G) @binding(B) var name: sampler;` |
| `StorageTex2D` | `rgba8unorm, write` | `@group(G) @binding(B) var name: texture_storage_2d<rgba8unorm, write>;` |
| `StorageTex2D[F, A]` | Explicit format `F` + access `write` / `read` / `read_write` | `@group(G) @binding(B) var name: texture_storage_2d<F, A>;` |
| `StorageTex3D[F, write]` | Writeable 3D volume texture | `@group(G) @binding(B) var name: texture_storage_3d<F, write>;` |

### 2.2 Exact WGSL Built-in Signatures & Compute-Shader Rules

| Schrimp Intrinsic | Exact WGSL Lowering | Argument / Return Types |
| :--- | :--- | :--- |
| `tex_sample_2d(t, s, uv, lod)` | `textureSampleLevel(t, s, uv, lod)` | `uv: vec2<f32>`, **`lod: f32`** (e.g. `0.0`) → `vec4<f32>` |
| `tex_sample_3d(t, s, uvw, lod)` | `textureSampleLevel(t, s, uvw, lod)` | `uvw: vec3<f32>`, **`lod: f32`** → `vec4<f32>` |
| `tex_load_2d(t, xy, lod)` *(sampled)* | `textureLoad(t, xy, lod)` | `xy: vec2<u32\|i32>`, **`lod: u32\|i32`** (**3 args!**) → `vec4<ST>` |
| `tex_load_3d(t, xyz, lod)` *(sampled)* | `textureLoad(t, xyz, lod)` | `xyz: vec3<u32\|i32>`, **`lod: u32\|i32`** (**3 args!**) → `vec4<ST>` |
| `tex_load_storage_2d(t, xy)` *(storage)* | `textureLoad(t, xy)` | `xy: vec2<u32\|i32>` (**2 args — NO `lod`!**) → `vec4<ST>` |
| `tex_store_2d(t, xy, val)` | `textureStore(t, xy, val)` | `xy: vec2<u32\|i32>`, `val: vec4<ST>` → `void` |
| `tex_dims_2d(t)` | `textureDimensions(t)` | returns **`vec2<u32>`** |
| `tex_dims_3d(t)` | `textureDimensions(t)` | returns **`vec3<u32>`** |

### 2.3 Critical Cross-Backend `wgpu` Validation Traps (Vulkan / Metal / DX12)

1. **`textureSample` IS FORBIDDEN in `@compute` shaders (`GPU006`):** `textureSample` relies on implicit 2×2 fragment-quad screen-space derivatives (`dpdx`/`dpdy`), which do not exist in compute shaders. Naga immediately rejects `textureSample` in `@compute`. Always lower Schrimp texture sampling in `gpu fn` to **`textureSampleLevel(..., 0.0)`** with an explicit **`f32`** level (`0.0`, NEVER `0u`!).
2. **`textureLoad` Arity Split (Sampled = 3 args vs. Storage = 2 args):** Storage textures have strictly 1 mip level in WebGPU; passing a 3rd `level` argument to `textureLoad(storage_tex, coords)` is a **fatal Naga validation error**. Similarly, `textureDimensions(storage_tex)` takes **1 argument** (no `level`).
3. **Forbidden Portable Storage Formats (`GPU006`):**
   - **Allowed core WebGPU storage formats:** `rgba8unorm`, `rgba8snorm`, `rgba8uint`, `rgba8sint`, `rgba16uint`, `rgba16sint`, `rgba16float`, `r32uint`, `r32sint`, `r32float`, `rg32uint`, `rg32sint`, `rg32float`, `rgba32uint`, `rgba32sint`, `rgba32float`.
   - **FORBIDDEN as storage:** **`r8unorm`**, **`rg8unorm`**, and **`rgba8unorm-srgb`**! For NV12 video pipelines, bind Y (`R8Unorm`) and UV (`Rg8Unorm`) as read-only **`texture_2d<f32>`** (enabling hardware bilinear chroma!) and write output to **`texture_storage_2d<rgba8unorm, write>`**.
   - **`bgra8unorm` storage** is NOT core: requires `wgpu::Features::BGRA8UNORM_STORAGE`.
4. **`textureStore` Vector-Type Rule:** Even single-channel `r32float` storage textures require **`vec4<f32>`** (`vec4<f32>(v, 0.0, 0.0, 1.0)`); `*uint` formats require **`vec4<u32>`**; `*sint` formats require **`vec4<i32>`**.
5. **`r32float` / `rgba32float` Filtering Trap:** Core WebGPU marks 32-bit float textures **non-filterable** (`TextureSampleType::Float { filterable: false }`). Binding a linear `Sampler` against `r32float` fails `wgpu` validation unless `wgpu::Features::FLOAT32_FILTERABLE` is requested (not guaranteed on all older Apple7/8/mobile hardware). **Portable rule:** Use `R16Float` / `Rgba16Float` for hardware-trilinear 3D SDFs/LUTs, or gate `r32float` filtering on `FLOAT32_FILTERABLE`.
6. **Integer Textures Cannot Be Sampled:** `texture_2d<u32>` / `texture_2d<i32>` cannot be passed to `textureSampleLevel`; must use `textureLoad`.
7. **`read_write` Storage Texture Portability:** Core WebGPU restricts `read_write` storage textures to 32-bit single-channel formats (`r32float`, `r32uint`, `r32sint`) and requires `requires readonly_and_readwrite_storage_textures;` (with `wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` for broader formats on Vulkan/DX12/Metal). Prefer ping-pong `texture_2d<f32>` + `texture_storage_2d<rgba8unorm, write>` for 100% portability, and **never** bind the same `wgpu::Texture` as both sampled and storage in one compute pass.
8. **`COPY_BYTES_PER_ROW_ALIGNMENT = 256`:** Applies to `copy_buffer_to_texture` / `copy_texture_to_buffer` (1080p `1920 % 256 = 128` requires padding to `2048 B`), whereas `queue.write_texture` pads internally automatically.

---

## 3. First-Class `SoaVec[T]` (`@soa`) & Vector Swizzling (`.xy`, `.rgb`, `.zyx`, `.xyzw`)

### 3.1 `@soa struct` & `SoaVec[T]` (Odin Pattern)

**Surface syntax:**
```rust
@soa struct Particle { pos: Vec3, vel: Vec3, life: f32 }
let mut ps: SoaVec[Particle] = SoaVec::new();
ps.push(Particle { pos: vec3(0.0, 1.0, 0.0), vel: vec3(1.0, 0.0, 0.0), life: 1.0 });
let lifes: []f32 = ps.life;   // zero-copy contiguous column slice!
let p0: Particle = ps[0];     // synthesizes value struct (MVS)
```

**Auto-generated Rust representation (`Soa_<Name>` in `codegen_rust.rs`):**
```rust
#[derive(Clone, Debug, PartialEq)]
pub struct Soa_Particle {
    pub pos: Vec<Vec3>,
    pub vel: Vec<Vec3>,
    pub life: Vec<f32>,
}
impl Soa_Particle {
    pub fn new() -> Self { Self { pos: Vec::new(), vel: Vec::new(), life: Vec::new() } }
    pub fn with_capacity(n: usize) -> Self {
        Self { pos: Vec::with_capacity(n), vel: Vec::with_capacity(n), life: Vec::with_capacity(n) }
    }
    pub fn len(&self) -> usize { self.life.len() }
    pub fn is_empty(&self) -> bool { self.life.is_empty() }
    pub fn push(&mut self, v: Particle) { self.pos.push(v.pos); self.vel.push(v.vel); self.life.push(v.life); }
    pub fn pop(&mut self) -> Option<Particle> {
        Some(Particle { pos: self.pos.pop()?, vel: self.vel.pop()?, life: self.life.pop()? })
    }
    pub fn get(&self, i: usize) -> Particle { Particle { pos: self.pos[i], vel: self.vel[i], life: self.life[i] } }
    pub fn set(&mut self, i: usize, v: Particle) { self.pos[i] = v.pos; self.vel[i] = v.vel; self.life[i] = v.life; }
    pub fn swap_remove(&mut self, i: usize) -> Particle {
        Particle { pos: self.pos.swap_remove(i), vel: self.vel.swap_remove(i), life: self.life.swap_remove(i) }
    }
}
```

**Why `@soa` Delivers 4×–12× Real-World Speedups:**
- **CPU Cache & SIMD:** An AoS `Particle` is `28 B` (CPU) or `48 B` (WGSL with 16-byte `vec3` alignment). Updating only `life` in AoS wastes **86% of every 64-byte cache line** and defeats auto-vectorization (requires gather/scatter). In `Soa_Particle`, `ps.life` is contiguous `4 B/elem` (16 floats per cache line, direct 8-wide AVX2 / 4-wide Wasm SIMD128 `v128` loads with zero shuffles).
- **GPU Coalescing & `Vec3` Padding Elimination:** In WGSL storage buffers, AoS `Particle` has stride `48 B` (causing 12 uncoalesced 32-byte memory sectors per 32-thread warp!). Lowering `@soa` columns to separate `@binding(k) var<storage> ps_life: array<f32>;` yields **100% coalesced 128-byte warp loads** — and scalar-splitting `Vec3` (`pos_x`, `pos_y`, `pos_z`) eliminates the 12-byte vs. 16-byte `Vec3` WGSL storage padding trap completely!

**Implementation Gotchas (`SOA001`, `SOA002`):**
1. **Column Length Invariant (`SOA001`):** Field access `ps.life` must expose a slice (`&[f32]` / `&mut [f32]`), **never** `&mut Vec<f32>` with `.push`/`.pop`, so parallel arrays can never desync in length.
2. **MVS Element Semantics:** `ps[i]` returns a value copy (matching Schrimp's second-class borrow rules — no Odin fat-pointer lifetime complexity). Element field mutation `ps[i].life = x` desugars directly to `ps.life[i] = x` (zero struct round-trip!).
3. **Recursive Structs (`SOA002`):** Reject recursive `@soa` structs (infinite column expansion). Empty `@soa` structs track an explicit `len: usize` counter.

### 3.2 Vector Swizzling (`.xy`, `.rgb`, `.zyx`, `.xyzw`) — 1:1 Rust + WGSL Lowering

**Validation Rules (strictly matching W3C WGSL spec):**
1. **Two disjoint alphabets:** Spatial `{x, y, z, w}` (`0..3`) and Color `{r, g, b, a}` (`0..3`). **Mixing alphabets (`.xg`, `.rbz`, `.xyr`) is a compile error!**
2. **Length `1..=4`:** Len 1 → `f32`, Len 2 → `Vec2`, Len 3 → `Vec3`, Len 4 → `Vec4`.
3. **Bounds by receiver rank:** `Vec2` allows only indices `< 2`; `Vec3` allows `< 3`; `Vec4` allows `< 4`.
4. **Rvalue lane duplication is legal:** `v.xxx`, `v.xyxy`, `v.rrrr` are valid rvalues.
5. **CRITICAL LVALUE SWIZZLE TRAP (Core WGSL Forbids `v.xy = ...`!):**
   - Core WGSL (and `wgpu` 24 Naga) **forbids** multi-component swizzle assignment (`v.xy = vec2<f32>(1.0, 2.0);`). The optional WGSL `requires swizzle_assignment;` extension is NOT universally supported across WebGPU/Naga 24 targets.
   - **Schrimp Rule:** Reject duplicate lanes on lvalue (`v.xx = ...`), and **desugar every multi-component swizzle assignment in BOTH `codegen_rust.rs` and `codegen_wgsl.rs`**:
     ```wgsl
     // Schrimp: v.xz = vec2(1.0, 2.0);
     { let __sw_rhs = vec2<f32>(1.0, 2.0); v.x = __sw_rhs.x; v.z = __sw_rhs.y; }
     ```
     This works on 100% of WGSL/Naga versions with zero extensions!

**1:1 CPU Rust + WGSL Rvalue Lowering & Collision Avoidance:**
- **WGSL (`codegen_wgsl.rs`):** Emit rvalue swizzles **verbatim** (`v.xy`, `v.rgb`, `v.zyx`, `v.xyzw`) — all spatial and color swizzles are native WGSL!
- **Rust (`codegen_rust.rs`):**
  - Single-lane color aliases: `v.r` → `v.x`, `v.g` → `v.y`, `v.b` → `v.z`, `v.a` → `v.w`.
  - Multi-lane swizzle (`v.zyx`, `v.xyzw`): **MUST bind receiver once** in a block expression to prevent double-evaluation bugs on function calls like `sample_rgb(uv).zyx`:
    ```rust
    { let __sw = sample_rgb(uv); Vec3 { x: __sw.z, y: __sw.y, z: __sw.x } }
    ```
- **Method & User-Struct Field Collision Avoidance (CRITICAL):**
  - Only lower `ExprKind::Field(base, name)` as a vector swizzle when:
    1. It is **not** the callee of an `ExprKind::Call` (so methods are never touched), **AND**
    2. The tracked type of `base` is provably `Vec2`, `Vec3`, or `Vec4` (from local/param `env` + known vector-returning builtins `vec2`/`vec3`/`vec4`/`mix_v3`/`clamp_v3`/`norm2`/`norm3`/`cross3`/`scale_v*`/`tex_sample_*`/`tex_load_*` + previous swizzles).
  - Never match `.r`/`.g`/`.b`/`.a`/`.x`/`.y` by name alone, or user structs like `struct Color { r: u8, g: u8, b: u8 }` will break!

---

## 4. Shader Automatic Differentiation (`@diff` Forward/Reverse AD on `gpu fn` / `@gpu_helper`)

Modeled on **Khronos Slang (`Slang.D`)** source-to-source AST differentiation and **Enzyme**, running identically on CPU Rust and GPU WGSL so every differentiated shader is directly verifiable against its CPU twin.

### 4.1 Representation & Signatures

- **Dual types (emitted in both Rust and WGSL when `@diff` is present):**
  ```wgsl
  struct Dual  { p: f32,       d: f32 };
  struct Dual2 { p: vec2<f32>, d: vec2<f32> };
  struct Dual3 { p: vec3<f32>, d: vec3<f32> };
  struct Dual4 { p: vec4<f32>, d: vec4<f32> };
  ```
- **Forward-mode generation (`d_<fn>`):** For `@diff @gpu_helper fn loss(x: f32, y: f32, @no_diff k: u32) f32`, compiler synthesizes `fn d_loss(x: Dual, y: Dual, k: u32) Dual`. Non-float types (`u32`, `i32`, `bool`, textures, samplers) and `@no_diff`-annotated parameters pass through undifferentiated (Slang `no_diff` rule).
- **Reverse-mode generation (`grad_<fn>`):** For scalar-output (`f32`) `@diff` helpers, compiler synthesizes `struct Grad_<fn> { d_x: f32, d_y: f32 }` and `fn grad_<fn>(x: f32, y: f32, k: u32, d_out: f32) Grad_<fn>` (with `d_out` defaulting to `1.0` for loss functions). Reject non-scalar return types on `grad_<fn>` with `AD003`.

### 4.2 Complete Source-to-Source AST Differentiation Table

Let every primal value be $z = \text{op}(u, v, \dots)$, forward tangent be $dz$, and reverse incoming adjoint be $\bar{z} = \frac{\partial L}{\partial z}$ (reverse rules always **accumulate** via `+=`, never overwrite `=`!):

| Expression $z$ | Forward Tangent $dz$ (`d_<fn>`) | Reverse Adjoint Pullback (`grad_<fn>`) | Singularity / NaN Guard |
| :--- | :--- | :--- | :--- |
| Constant $c$ | `0.0` | *(none)* | — |
| `-u` | `-du` | $\bar{u} \mathrel{+}= -\bar{z}$ | — |
| `u + v` | `du + dv` | $\bar{u} \mathrel{+}= \bar{z};\; \bar{v} \mathrel{+}= \bar{z}$ | — |
| `u - v` | `du - dv` | $\bar{u} \mathrel{+}= \bar{z};\; \bar{v} \mathrel{+}= -\bar{z}$ | — |
| `u * v` | `du * v + u * dv` | $\bar{u} \mathrel{+}= \bar{z} \cdot v;\; \bar{v} \mathrel{+}= \bar{z} \cdot u$ | — |
| `u / v` | `(du - z * dv) / v` | $\bar{u} \mathrel{+}= \bar{z} / v;\; \bar{v} \mathrel{+}= -(\bar{z} \cdot z) / v$ | Reuses primal $z = u/v$ (avoids $v^2$ overflow/underflow) |
| `sin_f32(u)` | `cos(u) * du` | $\bar{u} \mathrel{+}= \bar{z} \cdot \cos(u)$ | — |
| `cos_f32(u)` | `-sin(u) * du` | $\bar{u} \mathrel{+}= -\bar{z} \cdot \sin(u)$ | — |
| `exp_f32(u)` | `z * du` *(where $z = e^u$)* | $\bar{u} \mathrel{+}= \bar{z} \cdot z$ | Reuses primal `exp(u)` |
| `log_f32(u)` | `du / u` | $\bar{u} \mathrel{+}= \bar{z} / u$ | Domain $u > 0$ |
| `pow_f32(u, v)` | `term_u + term_v` *(see trap below!)* | $\bar{u} \mathrel{+}= \bar{z} \cdot v u^{v-1};\; \bar{v} \mathrel{+}= \bar{z} \cdot z \ln u$ | **CRITICAL `0.0 * -Inf = NaN` TRAP!** See §4.3 |
| `sqrt_f32(u)` | `select(0.0, du / (2.0 * z), z > 1e-12)` | $\bar{u} \mathrel{+}= \text{select}(0.0, \bar{z} / (2z), z > 10^{-12})$ | Guards $u = 0 \implies 0/0 = \text{NaN}$ |
| `clamp_f32(u, lo, hi)` | `if u < lo { dlo } else if u > hi { dhi } else { du }` | `if u < lo { lō += z̄ } else if u > hi { hī += z̄ } else { ū += z̄ }` | Subgradient `0.0` at constant saturation bounds |
| `mix_f32(a, b, t)` | `mix(da, db, t) + (b - a) * dt` | $\bar{a} \mathrel{+}= \bar{z}(1-t);\; \bar{b} \mathrel{+}= \bar{z}t;\; \bar{t} \mathrel{+}= \bar{z}(b-a)$ | Exact for linear blend $a + (b-a)t$ |
| `dot3(a, b)` | `dot(da, b) + dot(a, db)` | $\bar{a} \mathrel{+}= b \cdot \bar{z};\; \bar{b} \mathrel{+}= a \cdot \bar{z}$ | Exact scalar-vector scaling |
| `len2(v)` | `select(0.0, dot(v, dv) / z, z > 1e-12)` | $\bar{v} \mathrel{+}= \text{select}(\vec{0}, v \cdot (\bar{z} / z), z > 10^{-12})$ | Guards $\|v\| = 0 \implies \text{NaN}$ |

### 4.3 Critical Shader AD Implementation Traps

1. **The `pow_f32(x, c)` IEEE-754 `NaN` Trap:** For `pow(u, v)` when $v$ is constant (so $dv = 0$) and $u \le 0$, naively emitting `z * log(u) * dv` computes `0.0 * (-Inf) * 0.0 = NaN`!
   - **Mandatory Safe Lowering:**
     ```wgsl
     let term_u = select(v * pow(u, v - 1.0) * du, du, v == 1.0); // or 0.0 when du == 0.0
     let term_v = select(0.0, z * log(u) * dv, dv != 0.0 && u > 0.0);
     ```
     Better yet, statically specialize constant literal exponents (`pow(u, 2.0)` → `2.0 * u * du`)!
2. **Reverse-Mode ANF & Control-Flow Tape:**
   - **Stage 1 (ANF):** Flatten every compound expression into immutable 3-address bindings `let __t0 = ...; let __t1 = ...;` so every primal intermediate is saved once.
   - **Stage 2 (`if`/`else`):** Store each branch condition in `let __cond_k: bool = ...;` during the forward pass, then mirror `if (__cond_k) { ... } else { ... }` in the reverse pass.
   - **Stage 3 (Loops):** For `for i in 0..N` with small compile-time constant `N`, record overwritten mutable locals into a stack tape `var __tape_x: array<f32, N>;` and sweep `i` backward from `N - 1` down to `0`. Reject dynamic-trip mutable loops cleanly (`AD002`) in Wave 2 rather than emitting silent wrong gradients!
   - **Stage 4 (Fan-out Rule):** Always emit `adj_x += ...;` (NEVER `adj_x = ...;`). If `x` is used twice (e.g., `x * x`), both uses must add into `adj_x`.
3. **Reverse-Mode Scatter Writes on GPU (WGSL Lacks `atomic<f32>`!):**
   When a `gpu fn` reads shared inputs (`let w = weights[k]`), the reverse adjoint scatters gradients across threads into `grad_weights[k]`. Because core WGSL only supports `atomic<u32>` / `atomic<i32>`, emit a CAS-loop helper for `atomic_add_f32`:
   ```wgsl
   fn atomic_add_f32(ptr_u32: ptr<storage, atomic<u32>, read_write>, delta: f32) {
       var old_bits: u32 = atomicLoad(ptr_u32);
       loop {
           let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
           let res = atomicCompareExchangeWeak(ptr_u32, old_bits, new_bits);
           if (res.exchanged) { break; }
           old_bits = res.old_value;
       }
   }
   ```
4. **Finite-Difference Differential Verification (`|ad - fd| < 1e-3`):**
   - **Always use central differences** (second-order $O(h^2)$), NEVER forward differences ($O(h)$):
     $$\text{fd}_i = \frac{f(x + h e_i) - f(x - h e_i)}{2h}$$
   - **`f32` Step-Size Trap:** Using $h = 10^{-6}$ in `f32` ($\epsilon \approx 1.19 \times 10^{-7}$) causes **catastrophic cancellation**! The optimal `f32` central-FD step is $h \approx \epsilon^{1/3} \approx 10^{-3} \cdot \max(1.0, |x_i|)$.
   - **Combined Oracle:** Check (a) `|ad - fd| < 1e-3 * (1.0 + |fd|)` away from `clamp`/`sqrt(0)` kinks, AND (b) **Forward-vs-Reverse Dot-Product Identity** `fwd_diff(f)(x, v).d == dot(grad_f(x), v)` within `< 1e-5` (tests every point, including kinks, with zero FD truncation error!).

---

## 5. Tier-2 `plane` Warp/Subgroup Collectives

### 5.1 Exact WGSL Extension, Built-ins & Lowering Table

Any WGSL shader using subgroup operations **must** place **`enable subgroups;`** at the **very top of the file** (before any `struct`, `var`, or `fn` declaration). Emit `enable subgroups;` **only** for kernels that actually call `plane::*`, so ordinary kernels stay portable to adapters lacking subgroups.

| Schrimp Tier-2 API | Exact WGSL Lowering | Notes / Uniformity Requirement |
| :--- | :--- | :--- |
| `plane::lane_id()` | `@builtin(subgroup_invocation_id) lane_id: u32` | `0 .. sg_size - 1` |
| `plane::size()` | `@builtin(subgroup_size) sg_size: u32` | Runtime hardware wave width (`4..=128`) |
| `plane::shuffle(v, src)` | `subgroupShuffle(v, src)` | `src: u32` may be dynamic; **UB if `src` lane is inactive!** |
| `plane::shuffle_xor(v, mask)` | `subgroupShuffleXor(v, mask)` | Butterfly reductions (`mask = 1, 2, 4, 8, 16`) |
| `plane::broadcast(v, id)` | `subgroupBroadcast(v, id)` | **`id` MUST be compile-time const or subgroup-uniform!** |
| `plane::reduce_sum(v)` | `subgroupAdd(v)` | Sums across **active** lanes in subgroup |
| `plane::reduce_min(v)` / `max` | `subgroupMin(v)` / `subgroupMax(v)` | Min/max across active lanes |
| `plane::prefix_sum(v)` | `subgroupExclusiveAdd(v)` | Exclusive prefix scan across active lanes |
| `plane::ballot(pred)` | `subgroupBallot(pred)` | Returns **`vec4<u32>`** (128-bit lane bitmask) |
| `plane::any(p)` / `all(p)` / `elect()` | `subgroupAny(p)` / `subgroupAll(p)` / `subgroupElect()` | `elect()` returns `true` for lowest active lane only |

### 5.2 Exact `wgpu` 24 Feature-Flag Gating & Driver Pitfalls

1. **THE SINGULAR VS. PLURAL NAMING TRAP:**
   - WGSL directive is **plural**: `enable subgroups;` (and JS WebGPU feature string is `"subgroups"`).
   - Rust **`wgpu` 24** bitflag is **SINGULAR**: **`wgpu::Features::SUBGROUP`**!
   - Optional companion flags in `wgpu` 24: `wgpu::Features::SUBGROUP_BARRIER` (Vulkan/Metal only; *requires* `SUBGROUP` to also be requested) and `wgpu::Features::SUBGROUP_VERTEX` (Vulkan native only).
   ```rust
   // schrimp-gpu adapter negotiation (wgpu 24)
   let want = wgpu::Features::SUBGROUP;
   let enabled = adapter.features() & want;
   let has_subgroups = enabled.contains(wgpu::Features::SUBGROUP);
   ```
2. **Never Hardcode Warp Size `32`:** Hardware `subgroup_size` varies by vendor and register pressure: **NVIDIA = 32**, **Apple Silicon = 32**, **AMD RDNA = 32 or 64**, **AMD CDNA = 64**, **Intel UHD/Xe = 8, 16, or 32**! Always query `adapter.limits().min_subgroup_size` / `max_subgroup_size` and use `@builtin(subgroup_size)` in shaders.
3. **DX12 FXC vs. DXC Trap:** On Windows DX12, Naga lowers WGSL subgroups to HLSL Shader Model 6.0+ Wave Intrinsics (`WaveActiveSum`, `WaveReadLaneAt`, `WaveActiveBallot`), which **strictly require DXC** (`dxcompiler.dll` / `Dx12Compiler::DynamicDxc`). Legacy FXC cannot compile subgroup shaders! On Windows without DXC bundled, prefer the Vulkan backend (`wgpu::Backends::VULKAN`) for subgroup testing.
4. **Inactive-Lane Divergence Trap (`GPU007`):** Inside a thread-divergent `if`, `subgroupAdd` sums only *active* lanes, `subgroupBallot` sets bits `0` for inactive lanes, and `subgroupShuffle` reading an inactive lane returns an **unspecified value**. Reject `plane::*` inside divergent branches unless guarded or explicitly marked `unsafe`.

### 5.3 Deterministic CPU Simulation (`--gpu-sim` / `codegen_rust.rs`)

Instead of executing 1 thread at a time, simulate kernels using `plane::*` in **lockstep warp chunks** of configurable `PLANE_SIZE` (default `32`, and swept across **`8, 16, 32, 64`** in `schrimp test --dst` to catch hardcoded-32 bugs without owning 4 vendor GPUs!):
- Maintain a lane register file `vals: [T; PLANE_SIZE]` and bitmask `active: u128` (computed from bounds/branch masks).
- `plane::reduce_sum`: deterministic ascending sum `for l in 0..PLANE_SIZE { if (active >> l) & 1 != 0 { acc += vals[l]; } }`.
- `plane::shuffle(vals, src)`: **trap deterministically** if `src >= PLANE_SIZE || ((active >> src) & 1) == 0` (catches inactive-lane UB immediately on CPU!).
- `plane::ballot(preds)`: packs `(preds[l] && active[l])` bits into `[u32; 4]` (`.x` = lanes `0..31`, `.y` = `32..63`, etc.).

---

## 6. Tier-3 `unsafe gpu` + Direct PTX 8.4, AMDGPU LLVM IR & Metal 3/4 MSL Codegen

All Tier-3 raw target intrinsics, Tensor Core `tile::mma`, `mbarrier`, TMA, and unchecked pointers are quarantined behind `unsafe gpu fn` or `unsafe { ... }` (`GPU008`).

### 6.1 Direct NVIDIA PTX 8.4+ (`--target=ptx`, `sm_89` / `sm_90`)

```ptx
// Auto-generated by Schrimp (--target=ptx)
.version 8.4
.target sm_89
.address_size 64

.visible .entry vec_add(
    .param .u64 param_a,
    .param .u64 param_b,
    .param .u64 param_out,
    .param .u32 param_n
)
{
    .reg .pred  %p<2>;
    .reg .b32   %r<8>;
    .reg .b64   %rd<10>;
    .reg .f32   %f<4>;
    // Optional padded shared tile: .shared .align 16 .b8 smem[4224];

    ld.param.u64 %rd1, [param_a];
    ld.param.u64 %rd2, [param_b];
    ld.param.u64 %rd3, [param_out];
    ld.param.u32 %r1,  [param_n];

    mov.u32 %r2, %ctaid.x;
    mov.u32 %r3, %ntid.x;
    mov.u32 %r4, %tid.x;
    mad.lo.u32 %r5, %r2, %r3, %r4;
    setp.ge.u32 %p1, %r5, %r1;
    @%p1 bra $L_exit;

    cvta.to.global.u64 %rd4, %rd1;
    cvta.to.global.u64 %rd5, %rd2;
    cvta.to.global.u64 %rd6, %rd3;
    mul.wide.u32 %rd7, %r5, 4;
    add.u64 %rd4, %rd4, %rd7;
    add.u64 %rd5, %rd5, %rd7;
    add.u64 %rd6, %rd6, %rd7;

    ld.global.f32 %f1, [%rd4];
    ld.global.f32 %f2, [%rd5];
    add.f32 %f3, %f1, %f2;
    st.global.f32 [%rd6], %f3;
$L_exit:
    ret;
}
```
- **Tensor Core MMA (`sm_80+`):** `mma.sync.aligned.m16n8k16.row.col.f32.f16.f16.f32 {%f0,%f1,%f2,%f3}, {%r0,%r1,%r2,%r3}, {%r4,%r5}, {%f0,%f1,%f2,%f3};`
- **PTX Traps:**
  1. **Every register bank must be declared with strict upper bound:** `%f<4>` declares `%f0..%f3` (omitting `.reg .f32` or referencing `%f4` fails `ptxas`).
  2. **Always convert generic pointer params with `cvta.to.global.u64`** before `ld.global`/`st.global` so unified/managed pointers don't fault.
  3. **Barrier:** `bar.sync 0;` (CTA-uniform; divergent `bar.sync` deadlocks on `sm_70+` Independent Thread Scheduling).
  4. **Validation CLI:** `ptxas --gpu-name=sm_89 -O3 kernel.ptx -o kernel.cubin`.

### 6.2 Direct AMDGPU LLVM IR (`--target=amdgpu`)

```llvm
; Auto-generated by Schrimp (--target=amdgpu, LLVM 18+ opaque pointers)
target triple = "amdgcn-amd-amdhsa"
target datalayout = "e-p:64:64-p1:64:64-p2:32:32-p3:32:32-p4:64:64-p5:32:32-p6:32:32-p7:160:256:256:32-p8:128:128:128:48-p9:192:256:256:32-i64:64-v16:16-v24:32-v32:32-v48:64-v96:128-v192:256-v256:256-v512:512-v1024:1024-v2048:2048-n32:64-S32-A5-G1-ni:7:8:9"

@smem_tile = internal addrspace(3) global [272 x float] undef, align 16

declare i32 @llvm.amdgcn.workitem.id.x() #1
declare i32 @llvm.amdgcn.workgroup.id.x() #1
declare ptr addrspace(4) @llvm.amdgcn.dispatch.ptr() #1
declare void @llvm.amdgcn.s.barrier() #2

define amdgpu_kernel void @vec_add(
    ptr addrspace(1) noalias readonly %a,
    ptr addrspace(1) noalias readonly %b,
    ptr addrspace(1) noalias writeonly %out,
    i32 %n
) #0 {
entry:
  %tid_x = tail call i32 @llvm.amdgcn.workitem.id.x()
  %bid_x = tail call i32 @llvm.amdgcn.workgroup.id.x()
  ; When @workgroup(64) is static, prefer `mul i32 %bid_x, 64`; dynamic reads HSA AQL packet offset 4:
  %disp = tail call align 4 dereferenceable(64) ptr addrspace(4) @llvm.amdgcn.dispatch.ptr()
  %wg_ptr = getelementptr inbounds i8, ptr addrspace(4) %disp, i64 4
  %wg_x16 = load i16, ptr addrspace(4) %wg_ptr, align 2
  %wg_x = zext i16 %wg_x16 to i32
  %base = mul i32 %bid_x, %wg_x
  %gid = add i32 %base, %tid_x
  %oob = icmp uge i32 %gid, %n
  br i1 %oob, label %exit, label %body
body:
  %idx = zext i32 %gid to i64
  %pa = getelementptr inbounds float, ptr addrspace(1) %a, i64 %idx
  %pb = getelementptr inbounds float, ptr addrspace(1) %b, i64 %idx
  %po = getelementptr inbounds float, ptr addrspace(1) %out, i64 %idx
  %va = load float, ptr addrspace(1) %pa, align 4
  %vb = load float, ptr addrspace(1) %pb, align 4
  %sum = fadd float %va, %vb
  store float %sum, ptr addrspace(1) %po, align 4
  br label %exit
exit:
  ret void
}

attributes #0 = { "amdgpu-flat-work-group-size"="1,256" "uniform-work-group-size"="true" }
attributes #1 = { nocallback nofree nosync nounwind speculatable willreturn memory(none) }
attributes #2 = { convergent nocallback nounwind }
```
- **AMDGPU Traps:**
  1. **NO `@llvm.amdgcn.workgroup.size.x()` intrinsic exists in LLVM!** Emitting it fails `llvm-as`/`llc`. Use static `@workgroup(WX)` constant multiplication (fastest!) or read `i16` from `llvm.amdgcn.dispatch.ptr()` at HSA AQL packet byte offsets **`4` (`x`), `6` (`y`), `8` (`z`)**.
  2. **Explicit Address Spaces:** `addrspace(1)` = global VRAM, `addrspace(3)` = LDS shared memory, `addrspace(4)` = constant/dispatch packet, `addrspace(5)` = private scratch. Always emit opaque `ptr addrspace(N)` (LLVM 15+ removed typed pointers).
  3. **`convergent` on `llvm.amdgcn.s.barrier()`:** Mandatory so LLVM never hoists/sinks barriers across divergent control flow.
  4. **MVS `noalias` win:** Map Schrimp read/`mut` buffers directly to `noalias readonly` / `noalias writeonly` on `ptr addrspace(1)`.
  5. **Validation CLI (GPU-free!):** `llvm-as kernel.ll -o kernel.bc && llc -mtriple=amdgcn-amd-amdhsa -mcpu=gfx1100 kernel.bc -o kernel.s`.

### 6.3 Direct Metal 3.2 & Metal 4.0 MSL (`--target=msl` / `--target=msl4`)

**Metal 3.2 Portable Apple Silicon Kernel (`simdgroup_float8x8`):**
```metal
#include <metal_stdlib>
#include <metal_simdgroup_matrix>
using namespace metal;

struct Params { uint n; uint _pad0; uint _pad1; uint _pad2; };

kernel void vec_add(
    device const float* a   [[buffer(0)]],
    device const float* b   [[buffer(1)]],
    device float*       out [[buffer(2)]],
    constant Params&    p   [[buffer(3)]],
    uint gid [[thread_position_in_grid]]
) {
    if (gid >= p.n) return;
    out[gid] = a[gid] + b[gid];
}

kernel void mma_tile(
    device const float* A [[buffer(0)]],
    device const float* B [[buffer(1)]],
    device float*       C [[buffer(2)]],
    constant uint&      ld [[buffer(3)]]
) {
    simdgroup_float8x8 ma, mb, mc;
    simdgroup_load(ma, A, ld);
    simdgroup_load(mb, B, ld);
    simdgroup_load(mc, C, ld);
    simdgroup_multiply_accumulate(mc, ma, mb, mc);
    simdgroup_store(mc, C, ld);
}
```

**Metal 4.0 Tensor Kernel (`MTLTensor` / `tensor<device float, dextents<int, 2>>` + `mpp::tensor_ops`):**
```metal
#include <metal_stdlib>
#include <metal_tensor>
#include <MetalPerformancePrimitives/MetalPerformancePrimitives.h>
using namespace metal;
using namespace mpp;

kernel void matmul_m4(
    tensor<device float, dextents<int, 2>> A [[buffer(0)]],
    tensor<device float, dextents<int, 2>> B [[buffer(1)]],
    tensor<device float, dextents<int, 2>> C [[buffer(2)]]
) {
    constexpr auto desc = tensor_ops::matmul2d_descriptor(64, 32, 0);
    tensor_ops::matmul2d<desc, execution_simdgroups<4>> op;
    op.run(A, B, C);
}
```

**macOS CI Validation & MSL Traps:**
1. **Exact `xcrun` CLI commands:**
   - Metal 3.2 (`macos-15` / Xcode 16+): `xcrun -sdk macosx metal -c -std=metal3.2 -Wall -Werror shader.metal -o shader.air`
   - Metal 4.0 (requires Xcode 26+ / macOS 26 SDK with `<metal_tensor>` & `MetalPerformancePrimitives`): `xcrun -sdk macosx metal -c -std=metal4.0 -Wall -Werror shader_m4.metal -o shader_m4.air`
2. **GitHub Actions `macos-latest` Trap:** If `xcode-select -p` points to bare Command Line Tools, `xcrun metal` fails with `unable to find utility "metal"`. In CI, verify `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` (`xcrun -sdk macosx --find metal`), run `-std=metal3.2` unconditionally, and feature-probe `-std=metal4.0` (`xcrun -sdk macosx metal -std=metal4.0 -x metal -c /dev/null -o /dev/null 2>/dev/null`) before invoking the Metal 4 compiler (falling back to structural/syntax checks when running on Xcode 16 runners).
3. **MSL Address Spaces & Strides:** Every buffer pointer must carry `device` / `constant` / `threadgroup`; workgroup barrier is `threadgroup_barrier(mem_flags::mem_threadgroup);`; `simdgroup_load`/`simdgroup_store` `stride` (`ld`) is in **elements** (not bytes!) and must be called uniformly across all 32 SIMD-group lanes.

---

## 7. Host–Device `gpu_graph` DAG Capture

### 7.1 Zero-Allocation Ownership-Safe DAG Semantics

```rust
pub fn run_pipeline(cap gpu: Gpu, move a: Vec[f32], n: u32) Vec[f32] {
    gpu.graph(|g| {
        let da       = g.up(move a);                   // `a` invalidated by OWN002 -> zero DMA race!
        let mut dtmp = g.alloc[f32](n);                // arena-pooled Dev buffer (zero per-frame alloc)
        let mut dout = g.alloc[f32](n);
        g.dispatch(stage1, grid_1d(n, 64), da.view(), mut dtmp.view(), n);
        g.dispatch(stage2, grid_1d(n, 64), dtmp.view(), mut dout.view(), n);
        g.down(move dout)                              // consumes `dout`, returns host Vec after join()
    }).join()
}
```

- **MVS + `@linear` Safety Guarantees:**
  - `g.up(move a)` transfers host buffer ownership into the graph via `move`, triggering **`OWN002`** if CPU code touches `a` while DMA is pending.
  - `GpuGraph` is `@linear` (**`LIN001`**): cannot be silently dropped without `.join()` or `.submit()`.
  - `GPU009`: static DAG pass rejects reading an uninitialized `g.alloc` buffer before any writer node and rejects aliasing the same `Dev` buffer twice with `mut` inside one `g.dispatch` (`OWN001`).

### 7.2 Batched Single-Submit Lowering (`wgpu` vs. CUDA Graphs vs. Metal 4)

| Stage | Wave 2 Primary: `wgpu::CommandEncoder` | Native CUDA Graphs | Native Metal 4 |
| :--- | :--- | :--- | :--- |
| **Upload** | `queue.write_buffer` (ordered before submit) or `encoder.copy_buffer_to_buffer(staging_in, dev)` | `cudaMemcpyAsync` captured on stream | `MTL4ComputeCommandEncoder` copy (unified blit+compute!) |
| **Dispatch 1 → 2** | **Separate `ComputePass`es on the SAME `CommandEncoder`** | Captured kernel nodes + dependency edges | Unified `MTL4ComputeCommandEncoder` + explicit stage barrier |
| **Download** | `encoder.copy_buffer_to_buffer(dev_out, staging_out)` | `cudaMemcpyAsync` D2H node | Copy to shared/managed `MTLBuffer` |
| **Submit** | **Single `queue.submit([encoder.finish()])`** + `map_async(Read)` | `cudaGraphInstantiate` + `cudaGraphLaunch` (~2–5 µs) | Single batched `MTL4CommandQueue::commit` + `MTL4CommandAllocator` reuse |

> **CRITICAL `wgpu` PASS-BOUNDARY BARRIER TRAP:** Inside a *single* `wgpu::ComputePass`, WebGPU does **not** guarantee write-after-read or read-after-write memory visibility between two `dispatch_workgroups` calls touching the same storage buffer (and forbids binding one buffer as both `read` and `read_write` in the same pass). **Fix:** Always end the `ComputePass` and open a fresh `encoder.begin_compute_pass(...)` between dependent DAG dispatches on the **same** `CommandEncoder`. `wgpu` automatically inserts the exact minimal Vulkan `vkCmdPipelineBarrier` / DX12 UAV barrier / Metal barrier while keeping everything in **one single `queue.submit`**. Because `wgpu::CommandBuffer` is single-use, Schrimp's `GpuGraph` retains pre-allocated buffers, bind groups, and node topology so repeated `.replay()` re-encodes with zero heap allocation.

---

## 8. Static GPU Proof-Gate (`@verify(drf, uniform, bounds)`) & Adversarial Shape Fuzzer

Synthesizing **NVIDIA `cuda-oxide` 0.5** (compile-time Lean 4 proofs eliding runtime bounds checks), **Faial (CAV 2021)** (compositional Memory Access Protocols for DRF), and **Bend 2** (AI proof-gate blocking hallucinations).

### 8.1 Built-in Proof-Gate + SMT-LIB2 Export (`*.smt2`)

For any kernel annotated `@verify(drf, uniform, bounds)`, Schrimp extracts its Memory Access Protocol (write index expressions, read expressions, loop bounds, guard predicates, barrier guards) and emits standard SMT-LIB2 proofs (valid iff solver returns **`unsat`**; if **`sat`**, `(get-model)` extracts the exact counterexample thread pair `(tid1, tid2)` for JSON diagnostics `PRF001–PRF003`).

- **Logic Selection Rule:** Emit `(set-logic QF_LIA)` for affine index expressions with constant strides (100% decidable, `<5 ms` in Z3). Upgrade to `(set-logic QF_NIA)` **only** when multiplying two symbolic variables (e.g., `gid_y * width + gid_x`) and always emit `(set-option :timeout 5000)` so nonlinear queries never hang CI.

**Exact SMT-LIB2 Templates:**
```smt2
; 1. 1D Data-Race Freedom (QF_LIA): disprove `tid1 != tid2 && write_idx(tid1) == write_idx(tid2)`
(set-logic QF_LIA)
(declare-const tid1 Int)
(declare-const tid2 Int)
(declare-const n Int)
(assert (> n 0))
(assert (and (>= tid1 0) (< tid1 n)))
(assert (and (>= tid2 0) (< tid2 n)))
(assert (not (= tid1 tid2)))
(assert (= (* tid1 4) (* tid2 4)))
(check-sat) ; Expected: unsat (DRF PROVED)

; 2. 2D Row-Major DRF (QF_NIA): disprove distinct (gx, gy) colliding at gy * width + gx
(set-logic QF_NIA)
(set-option :timeout 5000)
(declare-const gx1 Int) (declare-const gy1 Int)
(declare-const gx2 Int) (declare-const gy2 Int)
(declare-const width Int) (declare-const height Int)
(assert (and (> width 0) (> height 0)))
(assert (and (>= gx1 0) (< gx1 width) (>= gy1 0) (< gy1 height)))
(assert (and (>= gx2 0) (< gx2 width) (>= gy2 0) (< gy2 height)))
(assert (or (not (= gx1 gx2)) (not (= gy1 gy2))))
(assert (= (+ (* gy1 width) gx1) (+ (* gy2 width) gx2)))
(check-sat) ; Expected: unsat

; 3. Bounds Safety (QF_LIA): disprove `guard(tid) && (idx < 0 || idx >= len)`
(set-logic QF_LIA)
(declare-const tid Int)
(declare-const len Int)
(assert (>= len 0))
(assert (and (>= tid 0) (< tid len)))
(assert (or (< tid 0) (>= tid len)))
(check-sat) ; Expected: unsat (bounds check safely elidable!)

; 4. Barrier Uniformity (QF_LIA): disprove `tid1 != tid2 && barrier_cond(tid1) != barrier_cond(tid2)`
```

> **SMT-LIB2 Traps:**
> 1. **Mathematical `Int` ≠ 32-bit Wraparound:** `QF_LIA` does not detect `u32` overflow (`width * height >= 2^32`). Assert an explicit non-overflow precondition `(< (* height width) 4294967296)` (or add `--bv` `QF_BV` mode for bit-twiddling `unsafe` kernels).
> 2. **Multi-Site Writes:** If a kernel writes `out[f(tid)]` AND `out[g(tid)]` to the same buffer, check **all pairs**: `f(t1) = f(t2)`, `g(t1) = g(t2)`, AND cross-site `f(t1) = g(t2)` for `t1 != t2`!

### 8.2 Exact Zero-Dependency Lean 4 Theorem Export (`*.lean`)

Exported `.lean` certificates require **zero Mathlib imports** — they verify directly with standalone `lean <file>.lean` using Lean 4's built-in `omega` Presburger solver plus two 5-line core `Nat` helper lemmas.

> **CRITICAL LEAN 4 `omega` TRAP:** Lean 4's `omega` is strictly linear Presburger arithmetic — it treats symbolic multiplications (`gy1 * w`) as opaque atoms and **fails** on 2D index proofs (`gy1 * w + gx1 = gy2 * w + gx2`) unless `w` is a constant literal!
> **Solution:** Emit the two zero-Mathlib helper lemmas `row_major_inj` and `row_major_bounds` (using only core `Nat.mul_le_mul_right`, `Nat.add_mul`, `Nat.one_mul`, and `omega`) in the preamble of every exported `.lean` file:

```lean
-- Auto-generated by Schrimp Proof-Gate (@verify(drf, uniform, bounds))
-- Zero Mathlib dependencies; verify standalone with: `lean <file>.lean`

private theorem row_major_inj {gx1 gy1 gx2 gy2 w : Nat}
    (hx1 : gx1 < w) (hx2 : gx2 < w)
    (heq : gy1 * w + gx1 = gy2 * w + gx2) :
    gy1 = gy2 ∧ gx1 = gx2 := by
  have hgy : gy1 = gy2 := by
    by_cases hlt : gy1 < gy2
    · have h1 : (gy1 + 1) * w ≤ gy2 * w := Nat.mul_le_mul_right w hlt
      rw [Nat.add_mul, Nat.one_mul] at h1
      omega
    · by_cases hgt : gy2 < gy1
      · have h2 : (gy2 + 1) * w ≤ gy1 * w := Nat.mul_le_mul_right w hgt
        rw [Nat.add_mul, Nat.one_mul] at h2
        omega
      · omega
  subst hgy
  exact ⟨rfl, by omega⟩

private theorem row_major_bounds {gx gy w h : Nat}
    (hx : gx < w) (hy : gy < h) :
    gy * w + gx < h * w := by
  have h1 : (gy + 1) * w ≤ h * w := Nat.mul_le_mul_right w hy
  rw [Nat.add_mul, Nat.one_mul] at h1
  omega

-- 1D strided DRF & bounds (linear -> discharged directly by `omega`)
theorem scale_kernel_drf (tid1 tid2 n : Nat)
    (_h1 : tid1 < n) (_h2 : tid2 < n) (hne : tid1 ≠ tid2) :
    tid1 * 4 ≠ tid2 * 4 := by
  omega

theorem scale_kernel_bounds (tid n : Nat) (h : tid < n) :
    tid < n := by
  omega

-- 2D image kernel DRF & bounds (nonlinear symbolic width -> discharged cleanly via helpers)
theorem grade2d_drf (gx1 gy1 gx2 gy2 w h : Nat)
    (hx1 : gx1 < w) (_hy1 : gy1 < h) (hx2 : gx2 < w) (_hy2 : gy2 < h)
    (hne : gx1 ≠ gx2 ∨ gy1 ≠ gy2) :
    gy1 * w + gx1 ≠ gy2 * w + gx2 := by
  intro heq
  have ⟨hgy, hgx⟩ := row_major_inj hx1 hx2 heq
  cases hne with
  | inl hne_x => exact hne_x hgx
  | inr hne_y => exact hne_y hgy

theorem grade2d_bounds (gx gy w h : Nat) (hx : gx < w) (hy : gy < h) :
    gy * w + gx < h * w :=
  row_major_bounds hx hy
```

### 8.3 Adversarial Shape & Value Fuzzer (`schrimp test --gpu --fuzz`)

Run automatically on every `gpu fn` with `@ref(cpu_fn)` to defeat single-shape overfitting and catch tile-tail, alignment, and non-finite float bugs:

| Fuzz Dimension | Mandatory Corpus | Bugs Caught |
| :--- | :--- | :--- |
| **1D Lengths (`TILE ± 1` & Primes)** | `0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257` | Partial last workgroup OOB, empty `0`-dispatch crash, off-by-one `<=` vs `<`, warp-tail `plane::*` bugs |
| **2D Shapes** | `(1, 17)`, `(17, 1)`, `(15, 17)`, `(31, 65)`, `(65, 31)`, `(33, 17)`, `(1920, 1080)` | Non-square `width`/`height` swaps, `@shared_tile` halo clamp bugs, `1920 % 256 = 128` row-alignment trap |
| **Adversarial `f32` Payloads** | `+0.0`, `-0.0`, `1e-40` (subnormal), `f32::MIN_POSITIVE`, `1.0`, `-1.0`, `f32::MAX`, `-f32::MAX`, `+Inf`, `-Inf`, `qNaN` | `pow(0,c)` / `sqrt(0)` / `len2(0,0)` NaNs, division by `-0.0`, overflow to `Inf`, unguarded `clamp` NaN propagation |

**Oracle Policy & Counterexample Shrinking:**
- Compare GPU output vs. CPU `@ref`: finite values must satisfy `@prec(ulp<=..., sqnr>=...)`; if `@ref` is finite, GPU emitting `NaN`/`Inf` is an immediate hard fail.
- Account for WebGPU float semantics: allow FTZ on subnormals (`|x| < 1.175e-38`) and canonical NaN bit payloads when `@prec(ftz=true)` is set, while enforcing strict sign/NaN-absence on normal inputs.
- On failure, binary-shrink the failing dimension to the minimal reproducing shape and emit structured JSON `{ "kernel", "shape", "coord", "cpu_val", "gpu_val", "ulp", "sqnr_db", "seed" }`.

---

## References
- **W3C WGSL & WebGPU Specs:** [WGSL Specification](https://www.w3.org/TR/WGSL/) (Texture Built-ins, Swizzles, `subgroups`, Uniformity) · [`wgpu` v24 `Features` API](https://docs.rs/wgpu/24.0.0/wgpu/struct.Features.html)
- **Disjoint GPU Views:** Köpcke, Gorlatch, Steuwer, *"Descend: A Safe GPU Systems Programming Language"* (PLDI 2024)
- **Data-Oriented SoA & Swizzling:** [Odin Language Overview (`#soa`, swizzling)](https://odin-lang.org/docs/overview/)
- **Shader Autodiff:** [Khronos Slang Automatic Differentiation (`Slang.D`)](https://shader-slang.org/slang/user-guide/autodiff.html) · [Enzyme AD](https://enzyme.mit.edu/)
- **Native GPU Backends:** [NVIDIA PTX ISA 8.4](https://docs.nvidia.com/cuda/parallel-thread-execution/) · [LLVM AMDGPU Usage Guide](https://llvm.org/docs/AMDGPUUsage.html) · [Apple Metal 3.2 / Metal 4 MSL & `MTLTensor` (WWDC 2025)](https://developer.apple.com/documentation/metal)
- **Formal GPU Verification:** Cogumbreiro et al., *"Checking Data-Race Freedom of GPU Kernels, Compositionally"* (Faial, CAV 2021) · [NVIDIA `cuda-oxide` 0.5](https://github.com/NVIDIA) · [Lean 4 `omega` & Core `Nat` Proofs](https://lean-lang.org/) · [SMT-LIB2 Standard](https://smt-lib.org/)
