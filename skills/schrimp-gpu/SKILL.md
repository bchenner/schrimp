---
name: schrimp-gpu
description: Write, check, test and compile Schrimp (.smp) GPU kernels. WGSL is tested against the CPU version; the PTX, AMDGPU and Metal outputs are not.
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
   - `plane_reduce_sum/_min/_max`, `plane_prefix_sum`, `plane_any`, `plane_all`, `plane_shuffle`, `plane_shuffle_xor`, `plane_broadcast`, `plane_elect` (`GPU007`), compiled to WGSL `subgroupAdd` and so on. The size of a subgroup is the GPU's choice; in the CPU version it is the workgroup. `PlaneSim` tests an algorithm with 8, 16, 32 or 64 lanes.
3. **Tier 3 (Quarantined Hardware Escape Hatch):**
   - `unsafe gpu fn` (`GPU008`) for Tensor Core MMA (`tile_mma`) lowered directly via `--target=ptx` (PTX 8.4 `sm_89`), `--target=amdgpu`, `--target=msl` (Metal 3.2 `simdgroup_float8x8`), and `--target=msl4` (Metal 4.0 `<metal_tensor>`).

## 2. Mandatory GPU Verification Loop
```bash
smp check kernel.smp --json                                   # GPU001-015, SOA001-002, AD001-005, types
smp test kernel.smp                                           # `test` blocks call the CPU version of a kernel
smp verify --gpu kernel.smp --emit-dir=out/proofs             # @verify(drf, uniform, bounds): bad index patterns, .smt2/.lean
smp build kernel.smp --target=wgsl -o out                     # Standalone @group(0) WGSL per kernel
schrimp-gpu validate out/<stem>_<kernel>.wgsl --entry <kernel> # Does the driver of this machine accept it?
schrimp-gpu run <jobs>                                        # Run a shader on data from a file (format: compiler/gpu-runner/src/run.rs)
```

## 3. Hard GPU Rules
- Annotate production kernels with `@verify(drf, uniform, bounds)`. It finds bad index patterns and is not a full proof. `@ref(cpu_fn)` compares nothing: write a `test` that calls the kernel and checks what it wrote.
- A kernel is called like a function: `scale(xs, 2.0, mut out);`. This runs its CPU version, which gives what the shader gives. SPEC.md, *GPU Kernels*, lists the exceptions: last digits of floats, an index outside of a slice (the CPU stops), races.
- A 1D kernel runs once per element of its **first `mut` slice**. A 2D one (`@workgroup(8, 8)`) needs the parameters `width: u32, height: u32`; without them `gid_x` and the like are `GPU015`.
- `usize` is `u32` in a kernel, and so are `tid`, `gid_*`, `lid_*` and `xs.len`. Numbers of different types do not mix (`TYP001`, `TYP002`): write `tid as i32 + k`, `n as f32`, `2.0 * x`. An index may be an `i32`.
- No arithmetic stops a kernel: `+ - *` wrap around, `x / 0` is `x`, `x % 0` is `0`, `f32 as i32` takes the nearest number that fits. The same holds in a `@gpu_helper` that a kernel calls.
- `GPU014` is anything GPU code does not have: CPU functions, recursion, structs, `match`, `Vec`, parts of slices. The hint says what to write.
- All invocations of a workgroup must come to a `sync_block()` or `plane_*`: none in or after an `if`, loop, `break` or `ret` that depends on `tid`, on a `mut` slice or on shared memory, also through a variable (`GPU002`, `GPU007`, `PRF003`).
- Avoid `Vec3` in storage buffers without explicit padding (`schrimp query layout` warns on 12B vs 16B WGSL alignment).
- In a kernel, `<<`, `>>` and `shr_u32`/`shl_u32`/`shr_i32`/`shl_i32` use the lowest 5 bits of the amount: `x << 32` is `x`.
- Numbers in a `gpu fn` or `@gpu_helper` are `f32`, `i32`, `u32` or `usize` (32 bits). Any other number type is `GPU012`: pack bytes into a `[]u32`.
- A `gpu fn` may use a program `const` if it is a `bool`, a finite number that fits 32 bits, or a `Vec2`, `Vec3` or `Vec4`; any other is `GPU011`. Only the WGSL output is tested for this.
- No arrays (`[f32; 3]`) in a `gpu fn` or `@gpu_helper` (`GPU013`): use a `Vec4`, separate variables or a `[]T` parameter.
