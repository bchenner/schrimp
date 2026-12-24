// Times each kernel of benchmarks/simd_kernels.smp written with plain numbers against the same one
// written with 128-bit vectors, in wasm (this Node) and as a native library (called from Python).
// Runs are interleaved, each number is the best of --runs, and both versions must give the same bytes, or
// numbers that are close where a math function of the system is compared with one on vectors.
//
// usage: node scripts/bench-simd.mjs [--runs=40] [--native-cpu]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { runSmp } from './lib/smp-wasm.mjs';

const runs = Math.max(25, Number(process.argv.find((a) => a.startsWith('--runs='))?.slice(7) ?? 40));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-bench-'));
const SMP = path.resolve(import.meta.dirname, '../benchmarks/simd_kernels.smp');

let seed = 7;
const rnd = () => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return seed / 4294967296; };
const f32 = (n, lo = -1, hi = 1) => Float32Array.from({ length: n }, () => lo + (hi - lo) * rnd());
const f64 = (n, lo, hi) => Float64Array.from(f32(n, lo, hi));
const u32 = (n, below) => Uint32Array.from({ length: n }, () => Math.floor(rnd() * below));
const u8 = (n) => Uint8Array.from({ length: n }, () => Math.floor(rnd() * 256));

// name, what one call works on, arguments: a typed array is a slice, a number an f32. Then how far numbers may be apart.
const KERNELS = [
  ['mat4_mul', '256 matrices', [f32(4096), f32(4096), new Float32Array(4096)]],
  ['bounds', '1024 points', [f32(3072, -100, 100), new Float32Array(6)]],
  ['saxpy', '4096 f32', [0.75, f32(4096), f32(4096)]],
  ['bgra', '4096 pixels', [u8(16384), new Uint8Array(16384)]],
  ['blend', '4096 pixels', [u8(16384), u8(16384)]],
  ['yuv', '4096 pixels', [u8(4096), u8(2048), u8(2048), new Uint8Array(16384)]],
  ['mix', '4096 samples', [f32(4096), f32(4096), 0.8, 0.7, new Int16Array(4096)]],
  ['peak', '4096 f32', [f32(4096)]],
  ['sine', '4096 f32', [f32(4096, -100, 100), new Float32Array(4096)], 1e-6],
  ['sine64', '4096 f64', [f64(4096, -100, 100), new Float64Array(4096)], 1e-14],
  ['rotor', '4096 f32', [f32(4096, -100, 100), new Float32Array(4096), new Float32Array(4096)], 1e-6],
  ['exp', '4096 f32', [f32(4096, -20, 20), new Float32Array(4096)], 1e-6],
  ['exp64', '4096 f64', [f64(4096, -20, 20), new Float64Array(4096)], 1e-14],
  ['ln', '4096 f32', [f32(4096, 0, 100), new Float32Array(4096)], 1e-6],
  ['gamma', '4096 f32', [f32(4096, 0, 1), 2.2, new Float32Array(4096)], 1e-6],
  ['angle', '4096 f32', [f32(4096), f32(4096), new Float32Array(4096)], 1e-6],
  ['table', '4096 f32', [f32(4096), u32(4096, 4096), new Float32Array(4096)]],
  ['wave', '4096 f32', [f32(1025), f32(4096, 0, 1023), new Float32Array(4096)]],
  ['keep', '4096 f32', [f32(4096), new Float32Array(4096)]],
];

/** The same bytes, or numbers that differ by no more than `far`, in proportion above 1. */
function close(a, b, far) {
  return a.length === b.length && a.every((x, i) => {
    const y = b[i];
    if (Buffer.compare(Buffer.from(x.buffer, x.byteOffset, x.byteLength), Buffer.from(y.buffer, y.byteOffset, y.byteLength)) === 0) return true;
    return !!far && x.every((v, k) => Math.abs(v - y[k]) <= far * Math.max(1, Math.abs(v)));
  });
}
function build(dir, ...args) {
  const out = path.join(tmp, dir);
  const r = runSmp(['build', SMP, '-o', out, '--release', ...args]);
  if (r.status !== 0) { console.error(r.stdout, r.stderr); process.exit(1); }
  return out;
}

function wasm() {
  const e = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(path.join(build('wasm', '--target=wasm'), 'simd_kernels.wasm'))), {}).exports;
  return KERNELS.map(([name, , args, far]) => {
    const views = args.map((a) => {
      if (typeof a === 'number') return a;
      const at = Math.ceil(e.schrimp_alloc(a.byteLength + 16) / 16) * 16;
      return { a, at, n: a.length };
    });
    const raw = views.flatMap((v) => (typeof v === 'number' ? [v] : [v.at, v.n]));
    const fill = () => views.forEach((v) => { if (v.a) new v.a.constructor(e.memory.buffer, v.at, v.n).set(v.a); });
    const state = () => views.filter((v) => v.a).map((v) => new v.a.constructor(e.memory.buffer, v.at, v.a.length).slice());
    const fns = [e[`${name}_scalar`], e[`${name}_simd`]];
    const results = fns.map((f) => { fill(); const r = f(...raw); return [Float64Array.of(r), ...state()]; });
    // The timer is coarse, so one sample is as many calls as take about a millisecond.
    fill();
    let calls = 1;
    for (;;) { const t = performance.now(); for (let i = 0; i < calls; i++) fns[0](...raw); if (performance.now() - t > 1) break; calls *= 2; }
    const best = [Infinity, Infinity];
    for (let r = 0; r < runs; r++) for (const k of [0, 1]) {
      fill();
      const t = performance.now();
      for (let i = 0; i < calls; i++) fns[k](...raw);
      best[k] = Math.min(best[k], ((performance.now() - t) * 1e6) / calls);
    }
    return { best, same: close(results[0], results[1], far) };
  });
}

const DRIVER = `
import base64, ctypes, json, sys, time
lib = ctypes.CDLL(sys.argv[1]); kernels = json.load(open(sys.argv[2])); runs = int(sys.argv[3]); out = []
for name, args in kernels:
    slots = []; raw = []
    for a in args:
        if isinstance(a, (int, float)): raw.append(ctypes.c_float(a)); continue
        data = base64.b64decode(a[0]); buf = ctypes.create_string_buffer(len(data) + 16)
        at = (ctypes.addressof(buf) + 15) // 16 * 16
        slots.append((at, data, buf)); raw += [ctypes.c_void_p(at), ctypes.c_size_t(a[1])]
    def fill():
        for at, data, _ in slots: ctypes.memmove(at, data, len(data))
    fns = [getattr(lib, name + '_scalar'), getattr(lib, name + '_simd')]; results = []
    for f in fns:
        f.restype = ctypes.c_float if name == 'peak' else ctypes.c_uint32
        fill(); r = f(*raw); results.append((r, [ctypes.string_at(at, len(d)) for at, d, _ in slots]))
    nothing = [ctypes.c_void_p(0), ctypes.c_size_t(0), *raw[2:]]
    calls = 64; best = [1e30, 1e30]; idle = 1e30
    for _ in range(runs):
        # What a call from Python costs by itself is taken off: this one has as many arguments and frees nothing.
        t = time.perf_counter_ns()
        for _ in range(calls): lib.schrimp_free(*nothing)
        idle = min(idle, (time.perf_counter_ns() - t) / calls)
        for k in (0, 1):
            f = fns[k]; fill(); t = time.perf_counter_ns()
            for _ in range(calls): f(*raw)
            best[k] = min(best[k], (time.perf_counter_ns() - t) / calls)
    results = [[r, *(base64.b64encode(s).decode() for s in state)] for r, state in results]
    out.append({'best': [b - idle for b in best], 'results': results})
print(json.dumps(out))
`;
function native() {
  const python = ['python3', 'python'].find((p) => spawnSync(p, ['--version']).status === 0);
  if (!python) return null;
  const dir = build('native', '--target=cdylib', ...(process.argv.includes('--native-cpu') ? ['--native-cpu'] : []));
  const lib = path.join(dir, fs.readdirSync(dir).find((f) => /\.(dll|so|dylib)$/.test(f)));
  const job = path.join(dir, 'job.json');
  fs.writeFileSync(job, JSON.stringify(KERNELS.map(([name, , args]) => [name, args.map((a) => (typeof a === 'number' ? a : [Buffer.from(a.buffer).toString('base64'), a.length]))])));
  const driver = path.join(dir, 'driver.py');
  fs.writeFileSync(driver, DRIVER);
  const r = spawnSync(python, [driver, lib, job, String(runs)], { encoding: 'utf8', maxBuffer: 1 << 28 });
  if (r.status !== 0) { console.error(r.stderr); process.exit(1); }
  return JSON.parse(r.stdout).map(({ best, results }, i) => {
    const [, , args, far] = KERNELS[i];
    const slices = args.filter((a) => typeof a !== 'number');
    const numbers = ([ret, ...state]) => [Float64Array.of(ret), ...state.map((s, k) => new slices[k].constructor(new Uint8Array(Buffer.from(s, 'base64')).buffer))];
    return { best, same: close(numbers(results[0]), numbers(results[1]), far) };
  });
}

const tables = { wasm: wasm(), native: native() };
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
const us = (ns) => (ns / 1000).toFixed(2);
console.log(`best of ${runs} interleaved runs, microseconds per call\n`);
console.log('| kernel | one call | wasm scalar | wasm SIMD | gain | native scalar | native SIMD | gain |');
console.log('| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |');
let same = true;
KERNELS.forEach(([name, size], i) => {
  const cells = Object.values(tables).flatMap((t) => {
    if (!t) return ['-', '-', '-'];
    same &&= t[i].same;
    const [a, b] = t[i].best;
    return [us(a), us(b), `${(a / b).toFixed(2)}x${t[i].same ? '' : ' DIFFERENT RESULTS'}`];
  });
  console.log(`| ${name} | ${size} | ${cells.join(' | ')} |`);
});
process.exit(same ? 0 : 1);
