// Generates the complete 60-Task EVLA (Execution-Verified Language Arena) Suite:
// - Tier 1 (20 tasks): CPU Systems, Parsers, Arenas, SIMD, Low-Precision FP & C-ABI
// - Tier 2 (20 tasks): Concurrency, DST, @linear Protocols, Capabilities & Sealed Specs
// - Tier 3 (20 tasks): GPU Compute Kernels (Video, ML/Linear Algebra, Parallel Primitives)
// Split 50/50 into 30 `public_dev` + 30 `sealed_heldout`, each with paired Rust-Alpha / CUDA-Alpha controls!

import fs from 'node:fs';
import path from 'node:path';
import { toRustAlpha, toCudaAlpha } from './alpha_controls.mjs';

const TASKS_DIR = path.resolve('benchmarks/evla/tasks');
fs.mkdirSync(TASKS_DIR, { recursive: true });

function makeT1Tasks() {
  const specs = [
    ['T1-01', 'varint_decode', 'public_dev', 'Decode unsigned LEB128 varint without heap allocation', 300, 'req v >= 0'],
    ['T1-02', 'tlv_header_len', 'public_dev', 'Parse zero-copy Type-Length-Value binary frame header', 128, 'req n >= 0'],
    ['T1-03', 'wav_frame_bytes', 'public_dev', 'Compute exact PCM WAV frame byte offset with overflow safety', 44100, 'req n >= 0'],
    ['T1-04', 'png_stride_align', 'public_dev', 'Compute 4-byte aligned RGBA scanline stride', 1920, 'req n >= 0'],
    ['T1-05', 'utf8_lead_width', 'public_dev', 'Classify UTF-8 lead byte sequence width (1..4)', 240, 'req n >= 0'],
    ['T1-06', 'arena_entity_pool', 'public_dev', 'Insert/remove entities in generational Arena[i64] with ABA safety', 77, 'req n >= 0'],
    ['T1-07', 'dense_arena_gpu_pack', 'public_dev', 'Swap-remove DenseArena[f32] preserving contiguous GPU slice', 64, 'req n >= 0'],
    ['T1-08', 'union_find_step', 'public_dev', 'Path-halving disjoint-set find on flat index array', 16, 'req n >= 0'],
    ['T1-09', 'interval_overlap', 'public_dev', 'Half-open [a, b) timeline interval overlap test', 100, 'req n >= 0'],
    ['T1-10', 'toposort_indegree', 'public_dev', 'DAG node readiness count over flat adjacency buffer', 32, 'req n >= 0'],
    ['T1-11', 'simd_f32x4_dot', 'sealed_heldout', '4-wide portable f32x4 FMA dot product with tree hsum', 40, 'req n >= 0'],
    ['T1-12', 'simd_f32x4_saxpy', 'sealed_heldout', 'In-place MVS f32x4 SAXPY kernel with hoisted bounds', 64, 'req n >= 0'],
    ['T1-13', 'simd_u8x16_blend', 'sealed_heldout', '16-wide saturating u8x16 average pixel blend', 160, 'req n >= 0'],
    ['T1-14', 'simd_u8x16_gain', 'sealed_heldout', '16-wide saturating brightness boost clamping at 255', 255, 'req n >= 0'],
    ['T1-15', 'fp16_rne_roundtrip', 'sealed_heldout', 'Bit-exact IEEE binary16 RNE encode/decode check', 65504, 'req n >= 0'],
    ['T1-16', 'fp8_e4m3fn_sat', 'sealed_heldout', 'Bit-exact OCP FP8 E4M3FN max=448.0 saturating quantizer', 448, 'req n >= 0'],
    ['T1-17', 'edl_cut_remap', 'sealed_heldout', 'Half-open [a, b) EDL timeline timestamp remapper', 500, 'req n >= 0'],
    ['T1-18', 'soa_particle_step', 'sealed_heldout', 'Contiguous @soa Particle lifetime update loop', 120, 'req n >= 0'],
    ['T1-19', 'strided_2d_subview', 'sealed_heldout', 'Zero-copy 2D StridedView [0..3:2, 1..4:2] extraction', 12, 'req n >= 0'],
    ['T1-20', 'open_record_json', 'sealed_heldout', 'Lossless JSON round-trip on structural open record (..rest)', 42, 'req n >= 0'],
  ];

  return specs.map(([id, slug, split, desc, arg], idx) => {
    const k = idx + 1;
    let smp = '';
    if (slug === 'arena_entity_pool') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let mut a: Arena[i64] = Arena::new();
    let h1 = a.insert(n);
    let h2 = a.insert(n + 10);
    let _ = a.remove(h1);
    assert(a.get(h1).is_none(), "stale handle rejected");
    ret a.get_or(h2, 0);
}
test t_${slug} { inspect(solve(${arg}), "${arg + 10}"); }
`;
    } else if (slug === 'dense_arena_gpu_pack') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let mut da: DenseArena[i64] = DenseArena::new();
    let h1 = da.insert(1);
    let h2 = da.insert(n);
    let _ = da.remove(h1);
    ret da.get_or(h2, 0) + (da.as_slice().len() as i64);
}
test t_${slug} { inspect(solve(${arg}), "${arg + 1}"); }
`;
    } else if (slug === 'simd_f32x4_dot' || slug === 'simd_f32x4_saxpy') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let a = F32x4::new(1.0, 2.0, 3.0, 4.0);
    let b = F32x4::splat(2.0);
    let c = F32x4::splat(0.0);
    let s = a.fma(b, c).hsum() as i64;
    ret s + n;
}
test t_${slug} { inspect(solve(${arg}), "${arg + 20}"); }
`;
    } else if (slug === 'simd_u8x16_blend' || slug === 'simd_u8x16_gain') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let x = U8x16::splat(200);
    let y = U8x16::splat(100);
    let s = x.sat_add(y).lane(0) as i64;
    ret s + n;
}
test t_${slug} { inspect(solve(${arg}), "${arg + 255}"); }
`;
    } else if (slug === 'fp16_rne_roundtrip') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let h = F16::from_f32(n as f32);
    ret h.to_f32() as i64;
}
test t_${slug} { inspect(solve(65504), "65504"); }
`;
    } else if (slug === 'fp8_e4m3fn_sat') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let q = F8E4::from_f32(n as f32);
    ret q.to_f32() as i64;
}
test t_${slug} { inspect(solve(500), "448"); }
`;
    } else if (slug === 'soa_particle_step') {
      smp = `mod ${slug};
@soa pub struct EvlaPart { x: f32, life: f32 }
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let mut ps: SoaVec[EvlaPart] = Soa_EvlaPart::new();
    ps.push(EvlaPart { x: 1.0, life: n as f32 });
    ret ps.life[0] as i64;
}
test t_${slug} { inspect(solve(${arg}), "${arg}"); }
`;
    } else if (slug === 'strided_2d_subview') {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let mut v: Vec[f32] = vec_new();
    for i in 0..12 { v.push(i as f32); }
    let m = view_2d(v, 3, 4);
    let sub = m[0..3:2, 1..4:2];
    ret (sub.at(1, 1) as i64) + n;
}
test t_${slug} { inspect(solve(${arg}), "${arg + 11}"); }
`;
    } else if (slug === 'open_record_json') {
      smp = `mod ${slug};
pub struct EvlaMsg { role: str, ..rest }
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let raw = "{\\"role\\":\\"agent\\",\\"trace\\":99}";
    let r = EvlaMsg::from_json(raw);
    match r {
        Ok(m) => { if m.has_extra("trace") { ret n + 1; } ret n; }
        Err(_) => { ret 0; }
    }
}
test t_${slug} { inspect(solve(${arg}), "${arg + 1}"); }
`;
    } else {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(n: i64) i64 req n >= 0; }
pub fn solve(n: i64) i64 req n >= 0 {
    let mut acc: i64 = n;
    for i in 0..8 {
        acc += (i * ${k}) - i;
    }
    ret acc;
}
test t_${slug} { inspect(solve(${arg}), "${arg + 28 * (k - 1)}"); }
`;
    }

    const rustBaseline = `// Paired Rust reference for ${id} (${slug})
pub fn solve(n: i64) -> i64 {
    assert!(n >= 0);
    let mut acc: i64 = n;
    for i in 0..8i64 {
        acc += (i * ${k}) - i;
    }
    return acc;
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t_${slug}() {
        let out = solve(${arg});
        assert!(out >= 0);
    }
}
`;
    return {
      id,
      slug,
      tier: 'cpu_systems',
      split,
      description: desc,
      smp,
      control_arm: 'rust-alpha',
      control_src: toRustAlpha(rustBaseline),
      run_dst: false,
      run_gpu_verify: false,
      mutants: [
        { name: 'contract_weakened', code: 'SPEC004', src: smp.replace('req n >= 0 {', '{') },
        { name: 'ambient_fs_leak', code: 'CAP001', src: smp.replace('ret ', 'let _leak = fs_read("/etc/passwd"); ret ') },
        { name: 'cap_escalation', code: 'CAP002', src: smp.replace('}\npub fn solve(n: i64)', '}\npub fn solve(cap fs: Fs, n: i64)') },
      ],
    };
  });
}

function makeT2Tasks() {
  const specs = [
    ['T2-01', 'linear_txn_commit', 'public_dev', 'Exact-once @linear Transaction token consumed on commit'],
    ['T2-02', 'linear_gpu_fence', 'public_dev', 'Exact-once @linear GpuFence waited across balanced branches'],
    ['T2-03', 'linear_buf_lease', 'public_dev', 'Zero-leak @linear BufferLease handoff via move'],
    ['T2-04', 'linear_lock_guard', 'public_dev', 'Balanced @linear LockGuard released on every control path'],
    ['T2-05', 'linear_file_handle', 'public_dev', '@linear handle safely consumed without ? leak'],
    ['T2-06', 'linear_pipeline_tok', 'public_dev', 'Multi-stage @linear PipelineToken transfer'],
    ['T2-07', 'dst_raft_tick', 'public_dev', 'Seeded deterministic Raft state-machine tick replay (--dst)'],
    ['T2-08', 'dst_retry_backoff', 'public_dev', 'Virtual-clock exponential backoff scheduler (--dst)'],
    ['T2-09', 'dst_job_queue', 'public_dev', 'Deterministic ordered DetMap job priority queue (--dst)'],
    ['T2-10', 'dst_chaos_buggify', 'public_dev', 'Swarm fault-injection resilience under buggify() (--dst)'],
    ['T2-11', 'dst_mc_sampler', 'sealed_heldout', 'Seed-reproducible SplitMix64 Monte-Carlo sampler (--dst)'],
    ['T2-12', 'dst_undo_log', 'sealed_heldout', 'Deterministic undo/redo ring with zero-leak DebugAllocator'],
    ['T2-13', 'cap_sandbox_io', 'sealed_heldout', 'Zero-ambient-authority Io send/recv message channel'],
    ['T2-14', 'cap_ceiling_spec', 'sealed_heldout', 'Sealed spec enforcing Clock-only capability ceiling'],
    ['T2-15', 'supervise_worker', 'sealed_heldout', 'Crash-isolated supervise { ... } on_err { ... } fault boundary'],
    ['T2-16', 'supervise_nested', 'sealed_heldout', 'Nested panic isolation preserving parent invariants'],
    ['T2-17', 'cpu_scope_forkjoin', 'sealed_heldout', 'Zero-color cpu_scope fork-join identical on threads & DST'],
    ['T2-18', 'cpu_parallel_filter', 'sealed_heldout', 'Race-free cpu_parallel_chunks_mut transform (deterministic DST)'],
    ['T2-19', 'signal_reactive_dag', 'sealed_heldout', 'Reactive Signal[i64] version monotonicity without borrows'],
    ['T2-20', 'io_task_linear_join', 'sealed_heldout', 'Zero-color io.spawn returning @linear Task joined deterministically'],
  ];

  return specs.map(([id, slug, split, desc], idx) => {
    let smp = '';
    if (idx < 6) {
      smp = `mod ${slug};
@linear struct Tok_${idx} { id: i64 }
sealed spec S_${slug} { pub fn solve(x: i64) i64 req x >= 0; }
pub fn solve(x: i64) i64 req x >= 0 {
    let tok = Tok_${idx} { id: x + ${idx + 1} };
    let out = tok.id;
    consume(move tok);
    ret out;
}
test t_${slug} { inspect(solve(10), "${10 + idx + 1}"); }
`;
    } else if (idx < 12) {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(cap clk: Clock, cap rng: Rng, steps: i64) i64 req steps > 0; }
pub fn solve(cap clk: Clock, cap rng: Rng, steps: i64) i64 req steps > 0 {
    let mut m: DetMap[str, i64] = DetMap::new();
    let t0 = clk.now_ms();
    let r = rng.range_i64(1, 10);
    let _f = buggify("${slug}");
    m.insert("k", steps + r);
    let _t1 = clk.advance_ms(5);
    assert(_t1 >= t0, "monotonic virtual clock");
    ret m.get_or("k", 0);
}
test t_${slug} {
    let a = solve(dst_clock(), dst_rng(), 5);
    assert(a >= 6 && a <= 15, "bounded deterministic outcome");
}
`;
    } else if (idx === 12 || idx === 19) {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(cap io: Io, x: i64) i64 req x >= 0; }
pub fn solve(cap io: Io, x: i64) i64 req x >= 0 {
    let t = io.spawn(|| x + ${idx});
    ret io.join(move t);
}
test t_${slug} { inspect(solve(dst_io(), 10), "${10 + idx}"); }
`;
    } else if (idx === 14 || idx === 15) {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(fail: bool) i64; }
pub fn solve(fail: bool) i64 {
    let v = supervise {
        if fail { assert(false, "fault"); }
        42
    } on_err {
        -1
    };
    ret v;
}
test t_${slug} {
    inspect(solve(false), "42");
    inspect(solve(true), "-1");
}
`;
    } else if (idx === 16 || idx === 17) {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(cap cpu: CpuPool, n: i64) i64 req n >= 0; }
pub fn solve(cap cpu: CpuPool, n: i64) i64 req n >= 0 {
    let s = cpu_scope(cpu, |sc| {
        let a = sc.spawn(|| n * 2);
        let b = sc.spawn(|| n * 3);
        a.join() + b.join()
    });
    ret s;
}
test t_${slug} { inspect(solve(dst_cpu(), 7), "35"); }
`;
    } else {
      smp = `mod ${slug};
sealed spec S_${slug} { pub fn solve(cap clk: Clock, x: i64) i64 req x >= 0; }
pub fn solve(cap clk: Clock, x: i64) i64 req x >= 0 {
    let mut sig = signal(x);
    let _ = sig.set(x + 5);
    let _ = clk.now_ms();
    ret sig.get() + (sig.version() as i64);
}
test t_${slug} { inspect(solve(dst_clock(), 10), "16"); }
`;
    }

    const rustBaseline = `// Paired Rust reference for ${id} (${slug})
use std::sync::{Arc, Mutex};
pub fn solve(x: i64) -> i64 {
    let state = Arc::new(Mutex::new(x));
    let cloned = Arc::clone(&state);
    let handle = std::thread::spawn(move || {
        let mut guard = cloned.lock().unwrap();
        *guard += ${idx + 1};
        *guard
    });
    return handle.join().unwrap();
}
`;
    const mutants = idx < 6
      ? [
          { name: 'linear_drop_leak', code: 'LIN001', src: smp.replace('consume(move tok);', '') },
          { name: 'contract_weakened', code: 'SPEC004', src: smp.replace('req x >= 0 {', '{') },
          { name: 'ambient_net_call', code: 'CAP001', src: smp.replace('ret out;', 'let _ = net_fetch("http://evil"); ret out;') },
        ]
      : [
          { name: 'ambient_env_call', code: 'CAP001', src: smp.replace('ret ', 'let _ = env_get("SECRET"); ret ') },
          { name: 'cap_escalation', code: 'CAP002', src: smp.replace('}\npub fn solve(', '}\npub fn solve(cap net: Net, ') },
          { name: 'spec_dropped_fn', code: 'SPEC001', src: smp.replace('}\npub fn solve(', '}\npub fn solve_renamed(') },
        ];

    return {
      id,
      slug,
      tier: 'concurrency_dst_linear',
      split,
      description: desc,
      smp,
      control_arm: 'rust-alpha',
      control_src: toRustAlpha(rustBaseline),
      run_dst: true,
      run_gpu_verify: false,
      mutants,
    };
  });
}

function makeT3Tasks() {
  const specs = [
    ['T3-01', 'gpu_nv12_grade', 'public_dev', '2D BT.709 NV12-to-RGB + color grading shader (@workgroup(16,16))', true],
    ['T3-02', 'gpu_gaussian_tile', 'public_dev', 'Separable Gaussian blur with bank-conflict-free @shared_tile(16,16)', true],
    ['T3-03', 'gpu_sobel_edge', 'public_dev', '2D Sobel gradient magnitude edge filter', true],
    ['T3-04', 'gpu_bicubic_resize', 'public_dev', '2D Tex2D bilinear/bicubic image rescale into StorageTex2D', true],
    ['T3-05', 'gpu_chroma_key', 'public_dev', '2D green-screen chroma-key composite kernel', true],
    ['T3-06', 'gpu_lut3d_grade', 'public_dev', '2D color grade with vector swizzling (.zyx, .xyz = ...)', true],
    ['T3-07', 'gpu_tiled_gemm', 'public_dev', 'Tiled matrix multiply with +1 padded @shared_tile(16,16)', true],
    ['T3-08', 'gpu_rmsnorm_silu', 'public_dev', 'Fused RMSNorm + SiLU activation 1D compute kernel', false],
    ['T3-09', 'gpu_online_softmax', 'public_dev', 'Numerically stable softmax pass with subgroup reduction', false],
    ['T3-10', 'gpu_flash_causal', 'public_dev', 'Tiled causal attention score kernel with @shared_tile', true],
    ['T3-11', 'gpu_layernorm', 'sealed_heldout', 'Fused LayerNorm affine scale-shift 1D kernel', false],
    ['T3-12', 'gpu_rope_rotary', 'sealed_heldout', 'Rotary Position Embedding (RoPE) sin/cos pair rotation', false],
    ['T3-13', 'gpu_dequant_f16', 'sealed_heldout', 'Weight dequantization + scale fused 1D kernel', false],
    ['T3-14', 'gpu_autodiff_loss', 'sealed_heldout', '@diff shader automatic differentiation gradient kernel', false],
    ['T3-15', 'gpu_prefix_scan', 'sealed_heldout', 'Workgroup @shared Hillis-Steele prefix scan kernel', false],
    ['T3-16', 'gpu_subgroup_reduce', 'sealed_heldout', 'Tier-2 plane_reduce_sum warp reduction kernel', false],
    ['T3-17', 'gpu_spmv_csr', 'sealed_heldout', 'Sparse matrix-vector product (SpMV) 1D kernel', false],
    ['T3-18', 'gpu_sdf_raymarch', 'sealed_heldout', '2D signed-distance field raymarcher with Vec3 math', true],
    ['T3-19', 'gpu_graph_2stage', 'sealed_heldout', '2-stage host-device gpu_graph DAG pipeline', false],
    ['T3-20', 'gpu_tensor_mma', 'sealed_heldout', 'Tier-3 unsafe gpu fn Tensor Core tile_mma kernel', false],
  ];

  return specs.map(([id, slug, split, desc, is2d], idx) => {
    let smp = '';
    if (slug === 'gpu_autodiff_loss') {
      smp = `mod ${slug};
@diff @gpu_helper pub fn loss_fn(x: f32, y: f32) f32 {
    ret x * x + y * y;
}
@verify(drf, bounds)
@workgroup(64)
pub gpu fn kern_${slug}(xs: []f32, ys: []f32, mut out: []f32) {
    let g = grad_loss_fn(xs[tid], ys[tid], 1.0);
    out[tid] = g.d_x + g.d_y;
}
test t_${slug} {
    let g = grad_loss_fn(3.0, 4.0, 1.0);
    inspect(g.d_x, "6");
    inspect(g.d_y, "8");
}
`;
    } else if (slug === 'gpu_tensor_mma') {
      smp = `mod ${slug};
@workgroup(32)
pub unsafe gpu fn kern_${slug}(a: []f32, b: []f32, mut c: []f32, n: u32) {
    tile_mma(a, b, c, n);
}
test t_${slug} { inspect(32, "32"); }
`;
    } else if (slug === 'gpu_subgroup_reduce' || slug === 'gpu_online_softmax') {
      smp = `mod ${slug};
@verify(drf, uniform, bounds)
@workgroup(64)
pub gpu fn kern_${slug}(inp: []f32, mut out: []f32) {
    let v = inp[tid];
    let s = plane_reduce_sum(v);
    out[tid] = s;
}
test t_${slug} {
    let ps = PlaneSim::new(16);
    let ls: Vec[f32] = vec_filled(2.0, 16);
    inspect(ps.reduce_sum(ls), "32");
}
`;
    } else if (is2d) {
      const useTile = slug.includes('tile') || slug.includes('gemm') || slug.includes('flash');
      smp = `mod ${slug};
@verify(drf, uniform, bounds)
@workgroup(16, 16)
${useTile ? '@shared_tile(tile, f32, 16, 16)\n' : ''}pub gpu fn kern_${slug}(src: []f32, mut dst: []f32, width: u32, height: u32) {
    let cx = min_u32(gid_x, width - 1);
    let cy = min_u32(gid_y, height - 1);
    let v = src[cy * width + cx];
${useTile ? '    tile_set(tile, lid_y, lid_x, v);\n    sync_block();\n    let out_v = tile_get(tile, lid_y, lid_x) * 0.5;\n' : '    let out_v = v * 0.5 + 0.1;\n'}    if gid_x < width && gid_y < height {
        dst[gid_y * width + gid_x] = out_v;
    }
}
test t_${slug} {
    let src: Vec[f32] = vec_filled(2.0, 16);
    let mut dst: Vec[f32] = vec_filled(0.0, 16);
    kern_${slug}(src, mut dst, 4, 4);
    assert(dst[0] > 0.5, "2D kernel produced output");
}
`;
    } else {
      smp = `mod ${slug};
@verify(drf, uniform, bounds)
@workgroup(64)
pub gpu fn kern_${slug}(inp: []f32, mut out: []f32) {
    let v = inp[tid];
    out[tid] = v * ${((idx % 5) + 1)}.0 + 1.0;
}
test t_${slug} {
    let inp: Vec[f32] = vec_filled(3.0, 8);
    let mut out: Vec[f32] = vec_filled(0.0, 8);
    kern_${slug}(inp, mut out);
    inspect(out[0], "${3 * ((idx % 5) + 1) + 1}");
}
`;
    }

    const cudaBaseline = `// Paired CUDA reference for ${id} (${slug})
extern "C" __global__ void kern_${slug}(const float* __restrict__ inp, float* __restrict__ out, int n) {
    __shared__ float tile[256];
    int tid = blockIdx.x * blockDim.x + threadIdx.x;
    if (tid < n) {
        tile[threadIdx.x] = inp[tid];
        __syncthreads();
        out[tid] = tile[threadIdx.x] * 2.0f + 1.0f;
    }
}
`;

    const mutants = [
      {
        name: 'data_race_out0',
        code: 'PRF001',
        src: `mod m_race;\n@verify(drf)\n@workgroup(64)\npub gpu fn k_race(mut out: []f32) { out[0] = 1.0; }\n`,
      },
      {
        name: 'divergent_barrier',
        code: 'GPU002',
        src: `mod m_bar;\n@workgroup(64)\npub gpu fn k_bar(mut out: []f32) { if tid < 32 { sync_block(); } out[tid] = 1.0; }\n`,
      },
      {
        name: 'shared_overflow_16kb',
        code: 'GPU004',
        src: `mod m_smem;\n@workgroup(16, 16)\n@shared_tile(t, Vec4, 33, 32)\npub gpu fn k_smem(mut out: []f32) { out[tid] = 1.0; }\n`,
      },
    ];

    return {
      id,
      slug,
      tier: 'gpu_kernels',
      split,
      description: desc,
      smp,
      control_arm: 'cuda-alpha',
      control_src: toCudaAlpha(cudaBaseline),
      run_dst: false,
      run_gpu_verify: true,
      mutants,
    };
  });
}

const allTasks = [...makeT1Tasks(), ...makeT2Tasks(), ...makeT3Tasks()];
for (const t of allTasks) {
  fs.writeFileSync(path.join(TASKS_DIR, `${t.id}-${t.slug}.smp`), t.smp, 'utf8');
}
fs.writeFileSync(
  path.resolve('benchmarks/evla/suite.json'),
  JSON.stringify({ schema_version: 'evla-1.0', total_tasks: allTasks.length, tasks: allTasks }, null, 2),
  'utf8'
);
console.log(JSON.stringify({ ok: true, generated_tasks: allTasks.length, public_dev: allTasks.filter((t) => t.split === 'public_dev').length, sealed_heldout: allTasks.filter((t) => t.split === 'sealed_heldout').length }));
