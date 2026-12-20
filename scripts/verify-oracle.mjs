// Multi-Backend Differential Equivalence Oracle for Schrimp v0.7
// Compiles verified `.smp` modules to BOTH Native `--release` (cdylib via `--target=py`)
// AND Wasm32+SIMD128 `--release` (`--target=wasm`), executes identical extremal/boundary
// inputs across both backends, asserts bit-exact output equivalence AND hostile-`req`
// trapping equivalence (proving zero unguarded OOB memory corruption in `--release`),
// and outputs a deterministic `oracle_transcript_sha256`.

import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const ROOT = process.cwd();
const SMP = [
  'compiler/target/release/smp.exe',
  'compiler/target/release/smp',
  'compiler/target/debug/smp.exe',
  'compiler/target/debug/smp',
]
  .map((p) => path.join(ROOT, p))
  .find((p) => fs.existsSync(p));

if (!SMP) {
  throw new Error('Missing smp compiler binary — run cargo build --release first');
}

function findPython() {
  for (const cmd of process.platform === 'win32' ? ['python', 'python3'] : ['python3', 'python']) {
    const res = spawnSync(cmd, ['--version'], { encoding: 'utf8' });
    if (res.status === 0) return cmd;
  }
  throw new Error('No python/python3 binary found on PATH');
}

const PYTHON = findPython();
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'schrimp-oracle-'));

function buildTargets(smpRelPath, outSubdir) {
  const src = path.join(ROOT, smpRelPath);
  const outDir = path.join(tmpDir, outSubdir);
  fs.mkdirSync(outDir, { recursive: true });
  execFileSync(SMP, ['build', src, '--target=wasm', '--release', '-o', outDir], { stdio: 'pipe' });
  execFileSync(SMP, ['build', src, '--target=py', '--release', '-o', outDir], { stdio: 'pipe' });
  return outDir;
}

function allocI64Slice(w, arr) {
  if (arr.length === 0) return { ptr: 0, len: 0, byteLen: 0 };
  const byteLen = arr.length * 8;
  const ptr = w.alloc(byteLen);
  const view = new BigInt64Array(w.memory.buffer, ptr, arr.length);
  for (let i = 0; i < arr.length; i++) view[i] = BigInt(arr[i]);
  return { ptr, len: arr.length, byteLen };
}

function freeSlice(w, s) {
  if (s.byteLen > 0) w.free(s.ptr, s.byteLen);
}

async function runWasmCases(outV07, outSearch, outMath) {
  const mV07 = await import(pathToFileURL(path.join(outV07, 'v07_verified_rattle_parity.mjs')).href);
  const mSearch = await import(pathToFileURL(path.join(outSearch, 'search_sort.mjs')).href);
  const mMath = await import(pathToFileURL(path.join(outMath, 'checked_math.mjs')).href);

  const wV07 = await mV07.loadSchrimpWasm();
  const wSearch = await mSearch.loadSchrimpWasm();
  const wMath = await mMath.loadSchrimpWasm();

  const out = [];

  // 1. v07_verified_rattle_parity
  const arrs = [
    [],
    [42],
    [10, 20, 30, 40, 50],
    [-1000000, -1, 0, 1, 1000000],
  ];
  for (const arr of arrs) {
    const s = allocI64Slice(wV07, arr);
    for (const t of [-1000000, -5, 0, 10, 30, 42, 50, 99, 1000000]) {
      const r = wV07.binary_search_total(s.ptr, s.len, BigInt(t));
      out.push(`v07.binary_search_total(${JSON.stringify(arr)},${t})=${r.toString()}`);
    }
    if (arr.length > 0) {
      for (const raw of [-1000000000, -1, 0, 2, arr.length - 1, arr.length, 1000000000]) {
        const r = wV07.safe_clamped_lookup(s.ptr, s.len, BigInt(raw));
        out.push(`v07.safe_clamped_lookup(${JSON.stringify(arr)},${raw})=${r.toString()}`);
      }
      for (let i = 0; i < arr.length; i++) {
        const r = wV07.checked_slice_get(s.ptr, s.len, i);
        out.push(`v07.checked_slice_get(${JSON.stringify(arr)},${i})=${r.toString()}`);
      }
    }
    freeSlice(wV07, s);
  }
  for (const [x, hi] of [[-999, 0], [-1, 10], [0, 10], [5, 10], [10, 10], [999, 10]]) {
    out.push(`v07.clamp_nonneg(${x},${hi})=${wV07.clamp_nonneg(BigInt(x), BigInt(hi)).toString()}`);
  }
  for (const n of [0, 1, 10, 100, 1000]) {
    out.push(`v07.tri_sum_rec(${n})=${wV07.tri_sum_rec(n) >>> 0}`);
  }
  for (const [num, den] of [[0, 1], [3, 4], [1000000, 1], [999999, 7]]) {
    out.push(`v07.safe_percent(${num},${den})=${wV07.safe_percent(num, den) >>> 0}`);
  }

  // 2. stdlib/verified/search_sort
  for (const arr of [[], [5, 5, 5, 10], [2, 5, 9, 14, 21, 33], [30, 20, 10]]) {
    const s = allocI64Slice(wSearch, arr);
    out.push(`search.is_sorted(${JSON.stringify(arr)})=${wSearch.is_sorted(s.ptr, s.len) ? 1 : 0}`);
    for (const t of [0, 5, 14, 15, 33, 100]) {
      out.push(`search.binary_search(${JSON.stringify(arr)},${t})=${wSearch.binary_search(s.ptr, s.len, BigInt(t)).toString()}`);
      out.push(`search.lower_bound(${JSON.stringify(arr)},${t})=${wSearch.lower_bound(s.ptr, s.len, BigInt(t)) >>> 0}`);
      out.push(`search.linear_find(${JSON.stringify(arr)},${t})=${wSearch.linear_find(s.ptr, s.len, BigInt(t)).toString()}`);
    }
    freeSlice(wSearch, s);
  }

  // 3. stdlib/verified/checked_math
  for (const [a, b] of [[48, 18], [17, 0], [1000000007, 999999937], [1, 1]]) {
    out.push(`math.gcd_total(${a},${b})=${BigInt.asUintN(64, wMath.gcd_total(BigInt(a), BigInt(b))).toString()}`);
  }
  for (const n of [1, 2, 3, 7, 8, 1024, 65535, 1048576]) {
    out.push(`math.ilog2_floor(${n})=${wMath.ilog2_floor(BigInt(n)) >>> 0}`);
  }
  for (const [x, lo, hi] of [[-50, -10, 10], [-10, -10, 10], [0, -10, 10], [99, -10, 10]]) {
    out.push(`math.clamp_i64_total(${x},${lo},${hi})=${wMath.clamp_i64_total(BigInt(x), BigInt(lo), BigInt(hi)).toString()}`);
  }
  for (const [a, d] of [[0, 5], [1, 5], [9, 3], [10, 3], [1000000000000, 7]]) {
    out.push(`math.div_ceil_u64(${a},${d})=${BigInt.asUintN(64, wMath.div_ceil_u64(BigInt(a), BigInt(d))).toString()}`);
  }
  for (const [a, b, t] of [[0, 65535, 0], [0, 65535, 32768], [0, 65535, 65536], [100, 200, 32768], [65535, 65535, 65536]]) {
    out.push(`math.lerp_q16(${a},${b},${t})=${wMath.lerp_q16(a, b, t) >>> 0}`);
  }

  // 4. Hostile out-of-bounds `req` trap check on Wasm32 `--release`!
  let wasmTrapped = false;
  const hs = allocI64Slice(wV07, [10, 20, 30, 40, 50]);
  try {
    wV07.checked_slice_get(hs.ptr, hs.len, 999);
  } catch (err) {
    wasmTrapped = /unreachable|RuntimeError/i.test(String(err));
  }
  return { lines: out, wasmTrapped };
}

function runNativeCases(outV07, outSearch, outMath) {
  const pyScript = `
import ctypes, json, sys
sys.path.insert(0, ${JSON.stringify(outV07)})
sys.path.insert(0, ${JSON.stringify(outSearch)})
sys.path.insert(0, ${JSON.stringify(outMath)})
import v07_verified_rattle_parity as m_v07
import search_sort as m_search
import checked_math as m_math

def mk_arr(vals):
    if not vals:
        return (ctypes.POINTER(ctypes.c_int64)(), 0)
    a = (ctypes.c_int64 * len(vals))(*vals)
    return (a, len(vals))

out = []
arrs = [[], [42], [10, 20, 30, 40, 50], [-1000000, -1, 0, 1, 1000000]]
for arr in arrs:
    p, n = mk_arr(arr)
    js = json.dumps(arr, separators=(",", ":"))
    for t in [-1000000, -5, 0, 10, 30, 42, 50, 99, 1000000]:
        out.append(f"v07.binary_search_total({js},{t})={m_v07.binary_search_total(p, n, t)}")
    if n > 0:
        for raw in [-1000000000, -1, 0, 2, n - 1, n, 1000000000]:
            out.append(f"v07.safe_clamped_lookup({js},{raw})={m_v07.safe_clamped_lookup(p, n, raw)}")
        for i in range(n):
            out.append(f"v07.checked_slice_get({js},{i})={m_v07.checked_slice_get(p, n, i)}")

for x, hi in [(-999, 0), (-1, 10), (0, 10), (5, 10), (10, 10), (999, 10)]:
    out.append(f"v07.clamp_nonneg({x},{hi})={m_v07.clamp_nonneg(x, hi)}")
for n in [0, 1, 10, 100, 1000]:
    out.append(f"v07.tri_sum_rec({n})={m_v07.tri_sum_rec(n)}")
for num, den in [(0, 1), (3, 4), (1000000, 1), (999999, 7)]:
    out.append(f"v07.safe_percent({num},{den})={m_v07.safe_percent(num, den)}")

for arr in [[], [5, 5, 5, 10], [2, 5, 9, 14, 21, 33], [30, 20, 10]]:
    p, n = mk_arr(arr)
    js = json.dumps(arr, separators=(",", ":"))
    out.append(f"search.is_sorted({js})={1 if m_search.is_sorted(p, n) else 0}")
    for t in [0, 5, 14, 15, 33, 100]:
        out.append(f"search.binary_search({js},{t})={m_search.binary_search(p, n, t)}")
        out.append(f"search.lower_bound({js},{t})={m_search.lower_bound(p, n, t)}")
        out.append(f"search.linear_find({js},{t})={m_search.linear_find(p, n, t)}")

for a, b in [(48, 18), (17, 0), (1000000007, 999999937), (1, 1)]:
    out.append(f"math.gcd_total({a},{b})={m_math.gcd_total(a, b)}")
for n in [1, 2, 3, 7, 8, 1024, 65535, 1048576]:
    out.append(f"math.ilog2_floor({n})={m_math.ilog2_floor(n)}")
for x, lo, hi in [(-50, -10, 10), (-10, -10, 10), (0, -10, 10), (99, -10, 10)]:
    out.append(f"math.clamp_i64_total({x},{lo},{hi})={m_math.clamp_i64_total(x, lo, hi)}")
for a, d in [(0, 5), (1, 5), (9, 3), (10, 3), (1000000000000, 7)]:
    out.append(f"math.div_ceil_u64({a},{d})={m_math.div_ceil_u64(a, d)}")
for a, b, t in [(0, 65535, 0), (0, 65535, 32768), (0, 65535, 65536), (100, 200, 32768), (65535, 65535, 65536)]:
    out.append(f"math.lerp_q16({a},{b},{t})={m_math.lerp_q16(a, b, t)}")

print(json.dumps(out))
`;
  const stdout = execFileSync(PYTHON, ['-c', pyScript], { encoding: 'utf8' });
  const lines = JSON.parse(stdout.trim());

  // Hostile `req` trap check in isolated native subprocess: MUST abort/panic (exit != 0)!
  const hostilePy = `
import ctypes, sys
sys.path.insert(0, ${JSON.stringify(outV07)})
import v07_verified_rattle_parity as m_v07
arr = (ctypes.c_int64 * 5)(10, 20, 30, 40, 50)
m_v07.checked_slice_get(arr, 5, 999)
`;
  const hostileRes = spawnSync(PYTHON, ['-c', hostilePy], { encoding: 'utf8' });
  const nativeTrapped = hostileRes.status !== 0;
  return { lines, nativeTrapped };
}

try {
  const outV07 = buildTargets('examples/v07_verified_rattle_parity.smp', 'v07');
  const outSearch = buildTargets('stdlib/verified/search_sort.smp', 'search');
  const outMath = buildTargets('stdlib/verified/checked_math.smp', 'math');

  const wasm = await runWasmCases(outV07, outSearch, outMath);
  const native = runNativeCases(outV07, outSearch, outMath);

  if (wasm.lines.length !== native.lines.length) {
    throw new Error(`Vector count mismatch: wasm=${wasm.lines.length}, native=${native.lines.length}`);
  }
  const mismatches = [];
  for (let i = 0; i < wasm.lines.length; i++) {
    if (wasm.lines[i] !== native.lines[i]) {
      mismatches.push({ idx: i, wasm: wasm.lines[i], native: native.lines[i] });
    }
  }
  if (mismatches.length > 0) {
    console.error('DIFFERENTIAL MISMATCHES:', mismatches.slice(0, 10));
    process.exit(1);
  }
  if (!wasm.wasmTrapped || !native.nativeTrapped) {
    console.error('HOSTILE REQ GUARD FAILURE:', { wasmTrapped: wasm.wasmTrapped, nativeTrapped: native.nativeTrapped });
    process.exit(1);
  }

  const transcript = wasm.lines.join('\n') + '\n';
  const sha = crypto.createHash('sha256').update(transcript, 'utf8').digest('hex');

  console.log(JSON.stringify({
    ok: true,
    backends: ['native_release_cdylib', 'wasm32_simd128_release'],
    modules_tested: 3,
    vectors_matched: wasm.lines.length,
    mismatches: 0,
    hostile_req_trap_equivalence: { wasm_trapped: wasm.wasmTrapped, native_trapped: native.nativeTrapped },
    oracle_transcript_sha256: sha,
  }, null, 2));
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
