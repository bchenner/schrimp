// Times the same loops built by several compilers, as wasm in this Node: did a change make release code slower?
// Runs are interleaved, each number is the best of --runs, and all compilers must give the same bytes.
// The first compiler is the one the others are compared with. A file it cannot build (older syntax) is shown as `-`.
//
// usage: node scripts/bench-loops.mjs [--runs=40] [--max=1.3] <name>=<path to smp> [<name>=<path to smp> ...]
//   --max=F  exit code 1 when the last compiler is more than F times slower than the first, over all loops together

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const args = process.argv.slice(2);
const option = (name, or) => Number(args.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? or);
const runs = Math.max(25, option('runs', 40));
const max = option('max', Infinity);
const compilers = args.filter((a) => !a.startsWith('--')).map((a) => a.split(/=(.*)/).slice(0, 2));
if (!compilers.length || compilers.some((c) => !c[1])) { console.error('usage: node scripts/bench-loops.mjs [--runs=40] [--max=1.3] <name>=<path to smp> ...'); process.exit(2); }
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-loops-'));

let seed = 7;
const rnd = () => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return seed / 4294967296; };
const f32 = (n) => Float32Array.from({ length: n }, () => rnd() - 0.5);
const i32 = (n, below) => Int32Array.from({ length: n }, () => (rnd() - 0.5) * 2 * below);
const u32 = (n, below) => Uint32Array.from({ length: n }, () => rnd() * below);
const u8 = (n) => Uint8Array.from({ length: n }, () => rnd() * 256);
const N = 1 << 16;

// A typed array is a slice, anything else a number.
const FILES = {
  loops: [
    ['sum_i64', BigInt64Array.from({ length: N }, () => BigInt(Math.floor(rnd() * 1e6)))],
    ['sum_u32', u32(N, 1000)],
    ['add_u32', u32(N, 1000), 7, new Uint32Array(N)],
    ['saxpy', f32(N), 0.5, f32(N)],
    ['prefix', u32(N, 1000), new Uint32Array(N)],
    ['hist', u8(N), new Uint32Array(256)],
    ['count_gt', f32(N), 0.1],
    ['blur', u8(256 * 256), 256, 256, new Uint8Array(256 * 256)],
    ['matmul', f32(96 * 96), f32(96 * 96), 96, new Float32Array(96 * 96)],
    ['normals', f32(9 * 8000), new Float32Array(3 * 8000)],
    ['collatz', 5000],
    ['blend8', u8(N), u8(N), 90],
    ['yuv', u8(N), u8(N), u8(N), new Uint8Array(3 * N)],
    ['sad', u8(N), u8(N)],
    ['sobel', u8(256 * 256), 256, 256, new Uint8Array(256 * 256)],
    ['flip', f32(N), new Float32Array(N)],
    ['dot_i32', i32(N, 100), i32(N, 100)],
    ['gather', f32(3 * 4096), u32(N, 4096), new Float32Array(N)],
  ],
  vector_loops: [
    ['gain', f32(N), new Float32Array(N), N, 0.7],
    ['mix', f32(N), f32(N), new Float32Array(N), N, 0.3],
    ['rows', f32(256 * 256), new Float32Array(256 * 256), 256, 256],
    ['total', f32(N), N],
  ],
};

function load([name, smp], file, loops) {
  const out = path.join(tmp, name);
  const r = spawnSync(smp, ['build', path.resolve(import.meta.dirname, `../benchmarks/${file}.smp`), '--target=wasm', '--release', '-o', out], { encoding: 'utf8' });
  if (r.error) throw r.error;
  if (r.status !== 0) return { name, log: r.stdout + r.stderr };
  const bytes = fs.readFileSync(path.join(out, `${file}.wasm`));
  const wasm = new WebAssembly.Instance(new WebAssembly.Module(bytes), {}).exports;
  const missing = loops.filter(([fn]) => !wasm[fn]).map(([fn]) => fn);
  return missing.length ? { name, log: `not exported: ${missing}` } : { name, size: bytes.length, wasm };
}

let failed = false;
for (const [file, loops] of Object.entries(FILES)) {
  const all = compilers.map((c) => load(c, file, loops));
  const last = all.at(-1);
  if (!last.wasm) { console.error(`${last.name} cannot build ${file}.smp\n${last.log}`); process.exit(1); }
  const built = all.filter((m) => m.wasm);
  console.log(`\n${file}.smp`.padEnd(20), ...all.map((m) => (m.wasm ? `${m.name} (${m.size} B)` : `${m.name}: -`).padStart(24)));
  const logs = new Map(built.map((m) => [m, 0]));
  for (const [fn, ...values] of loops) {
    const calls = built.map(({ wasm }) => {
      const views = values.map((a) => (ArrayBuffer.isView(a) ? { a, at: wasm.schrimp_alloc(a.byteLength) } : a));
      const raw = views.flatMap((v) => (v.a ? [v.at, v.a.length] : [v]));
      const view = (v) => new v.a.constructor(wasm.memory.buffer, v.at, v.a.length);
      return {
        fill: () => views.forEach((v) => v.a && view(v).set(v.a)),
        run: () => wasm[fn](...raw),
        state: () => views.filter((v) => v.a).map((v) => Buffer.from(view(v).buffer, v.at, v.a.byteLength).toString('base64')).join(),
      };
    });
    const results = calls.map((c) => { c.fill(); const r = c.run(); return `${r} ${c.state()}`; });
    const same = new Set(results).size === 1;
    failed ||= !same;
    // The timer is coarse: one sample is as many calls as take about a millisecond.
    let times = 1;
    for (;;) { calls[0].fill(); const t = performance.now(); for (let i = 0; i < times; i++) calls[0].run(); if (performance.now() - t > 1) break; times *= 2; }
    const best = calls.map(() => Infinity);
    for (let r = 0; r < runs; r++) calls.forEach((c, i) => {
      c.fill();
      const t = performance.now();
      for (let k = 0; k < times; k++) c.run();
      best[i] = Math.min(best[i], (performance.now() - t) / times);
    });
    const cells = all.map((m) => {
      const i = built.indexOf(m);
      if (i < 0) return '-';
      logs.set(m, logs.get(m) + Math.log(best[i] / best[0]));
      return `${(best[i] * 1000).toFixed(1)} us${i ? `  x${(best[i] / best[0]).toFixed(2)}` : ''}`;
    });
    console.log(fn.padEnd(20), ...cells.map((c) => c.padStart(24)), same ? '' : 'RESULTS DIFFER');
  }
  const mean = (m) => Math.exp(logs.get(m) / loops.length);
  console.log('all (geometric mean)', ...all.map((m) => (m.wasm ? `x${mean(m).toFixed(3)}` : '-').padStart(23)));
  if (mean(last) > max) { failed = true; console.error(`${last.name} is more than ${max} times slower than ${built[0].name}`); }
}
fs.rmSync(tmp, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
