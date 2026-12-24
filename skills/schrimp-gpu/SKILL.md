---
name: schrimp-gpu
description: Author, simulate, formally verify, and compile 3-tier Schrimp (.smp) GPU compute shaders targeting WGSL, PTX 8.4, AMDGPU LLVM, Metal 3.2, and Metal 4.0.
---

# Skill: Schrimp (`.smp`) 3-Tier GPU Programming & Proof-Gate

Load this skill whenever writing `gpu fn`, `@gpu_helper`, `@shared_tile`, `@diff`, `plane_*`, or `gpu_graph` code.

## 1. The 3-Tier GPU Abstraction Ladder
1. **Tier 1 (Default — Safe Portable Compute):**
   - `@workgroup(64)` / `@workgroup(16, 16)` with `tid` (1D) or `gid_x`/`gid_y`/`lid_x`/`lid_y` (2D).
   - Bank-conflict-free `@shared_tile(tile, f32, 16, 16)` (auto `+1` stride padding + 16 KB portable WebGPU floor check `GPU004`).
   - Hardware textures: `Tex2D`, `Tex3D`, `StorageTex2D[rgba8unorm, write]`, `Sampler`, `tex_sample_2d`, `tex_store_2d` (`GPU006`).
   - `@soa struct` / `SoaVec[T]` (`SOA001–002`) + vector swizzles (`.xy`, `.rgb`, `.zyx`).
   - `@diff @gpu_helper` automatic forward (`d_<fn>`) & reverse (`grad_<fn>`) differentiation (`AD001–005`): `f32` only, `+ - * /`, constant `for` loops of at most 64 rounds, and `sin_f32 cos_f32 exp_f32 log_f32 sqrt_f32 pow_f32 clamp_f32 mix_f32`. Anything else is `AD005`.
2. **Tier 2 (Subgroups / Warps):**
   - `plane_shuffle`, `plane_reduce_sum`, `plane_ballot` (`GPU007`), simulated across warp widths `8/16/32/64` on CPU via `PlaneSim` and compiled to WGSL `subgroupAdd` / PTX / MSL.
3. **Tier 3 (Quarantined Hardware Escape Hatch):**
   - `unsafe gpu fn` (`GPU008`) for Tensor Core MMA (`tile_mma`) lowered directly via `--target=ptx` (PTX 8.4 `sm_89`), `--target=amdgpu`, `--target=msl` (Metal 3.2 `simdgroup_float8x8`), and `--target=msl4` (Metal 4.0 `<metal_tensor>`).

## 2. Mandatory GPU Verification Loop
```bash
smp check kernel.smp --json                                   # GPU001-010, SOA001-002, AD001-005
smp test kernel.smp                                           # Deterministic CPU simulator + @ref parity
smp verify --gpu kernel.smp --emit-dir=out/proofs --fuzz      # @verify(drf, uniform, bounds) + .smt2/.lean + 194-case fuzzer
smp build kernel.smp --target=wgsl -o out                     # Standalone @group(0) WGSL per kernel
schrimp-gpu validate out/<stem>_<kernel>.wgsl --entry <kernel> # Live Vulkan/DX12/Metal driver check
```

## 3. Hard GPU Rules
- Always annotate production kernels with `@verify(drf, uniform, bounds)` and a CPU reference `@ref(cpu_fn)`.
- Never place `sync_block()` or `plane_*` inside a thread-divergent branch (`GPU002`, `PRF003`).
- Avoid `Vec3` in storage buffers without explicit padding (`schrimp query layout` warns on 12B vs 16B WGSL alignment).
- In `gpu fn`, `<<`, `>>` and `shr_u32`/`shl_u32`/`shr_i32`/`shl_i32` do not check the amount: keep it below 32. Use `select`-friendly pure expressions.
- Numbers in a `gpu fn` or `@gpu_helper` are `f32`, `i32`, `u32` or `usize` (32 bits). Any other number type is `GPU012`: pack bytes into a `[]u32`.
- A `gpu fn` may use a program `const` if it is a `bool`, a finite number that fits 32 bits, or a `Vec2`, `Vec3` or `Vec4`; any other is `GPU011`. Only the WGSL output is tested for this.
- No arrays (`[f32; 3]`) in a `gpu fn` or `@gpu_helper` (`GPU013`): use a `Vec4`, separate variables or a `[]T` parameter.
