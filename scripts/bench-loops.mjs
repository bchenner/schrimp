// Times the same loops built by several compilers, as wasm in this Node or as native code: did a change make release code slower?
// Runs are interleaved, each number is the best of --runs, and all compilers must give the same bytes.
// The first compiler is the one the others are compared with. A file it cannot build (older syntax) is shown as `-`.
//
// usage: node scripts/bench-loops.mjs [--runs=40] [--max=1.3] <name>=<path to smp> [<name>=<path to smp> ...]
//        node scripts/bench-loops.mjs --safety=<path to smp>
//   --max=F     exit code 1 when the last compiler is more than F times slower than the first, over all loops together
//   --safety=S  what the tests of S cost: its output as it is, without the overflow tests, and without bounds tests too
//   --only=A,B  only these loops
//   --native    the Rust modules (`--target=rust-module`) in one native program, instead of wasm
//   --cpu       with --native: for this processor (`-Ctarget-cpu=native`), not for every one of its kind

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { stripChecks } from './lib/strip-checks.mjs';

const args = process.argv.slice(2);
const option = (name, or) => Number(args.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? or);
const runs = Math.max(25, option('runs', 40));
const max = option('max', Infinity);
const text = (name) => args.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3);
const only = text('only')?.split(',');
const safety = text('safety');
const compilers = safety
  ? [['tested', safety, (rust) => rust], ['no overflow tests', safety, (rust) => stripChecks(rust, 'overflow')], ['no tests', safety, (rust) => stripChecks(rust, 'all')]]
  : args.filter((a) => !a.startsWith('--')).map((a) => a.split(/=(.*)/).slice(0, 2));
if (!compilers.length || compilers.some((c) => !c[1])) { console.error('usage: node scripts/bench-loops.mjs [--runs=40] [--max=1.3] <name>=<path to smp> ...'); process.exit(2); }
if (safety) process.env.SMP = safety;
const native = args.includes('--native');
const { buildWasmModuleHost, parseExports, runRustc } = await import('./lib/smp-wasm.mjs');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-loops-'));

let seed = 7;
const rnd = () => { seed = (Math.imul(seed, 1103515245) + 12345) >>> 0; return seed / 4294967296; };
const f32 = (n) => Float32Array.from({ length: n }, () => rnd() - 0.5);
const i32 = (n, below) => Int32Array.from({ length: n }, () => (rnd() - 0.5) * 2 * below);
const u32 = (n, below) => Uint32Array.from({ length: n }, () => rnd() * below);
const u16 = (n, below) => Uint16Array.from({ length: n }, () => rnd() * below);
const u8 = (n) => Uint8Array.from({ length: n }, () => rnd() * 256);
const N = 1 << 16;

// A bumpy sheet of 100 by 100 points: triangles in a random order, its edges, and the neighbours of each point.
const mesh = (() => {
  const S = 100;
  const pos = new Float32Array(3 * S * S);
  for (let i = 0; i < S * S; i++) pos.set([i % S, Math.floor(i / S), rnd()], 3 * i);
  const tris = [];
  const links = [];
  const near = Array.from({ length: S * S }, () => []);
  const link = (a, b) => { links.push([a, b]); near[a].push(b); near[b].push(a); };
  for (let i = 0; i < S * S; i++) {
    const right = i % S < S - 1;
    const down = i < S * (S - 1);
    if (right && down) tris.push([i, i + 1, i + S], [i + 1, i + S + 1, i + S]);
    if (right) link(i, i + 1);
    if (down) link(i, i + S);
  }
  const mixed = (list) => { for (let i = list.length - 1; i > 0; i--) { const k = Math.floor(rnd() * (i + 1)); [list[i], list[k]] = [list[k], list[i]]; } return Uint32Array.from(list.flat()); };
  const starts = [0];
  for (const n of near) starts.push(starts.at(-1) + n.length);
  return { pos, idx: mixed(tris), links: mixed(links), rest: new Float32Array(links.length).fill(0.9), starts: Uint32Array.from(starts), near: Uint32Array.from(near.flat()) };
})();
// Boxes around small random boxes, halved along the longest side until one is left.
const tree = (() => {
  const boxes = [];
  const links = [];
  const add = (leaves) => {
    const n = links.length / 2;
    const box = [0, 1, 2, 3, 4, 5].map((k) => leaves.reduce((m, l) => (k < 3 ? Math.min : Math.max)(m, l[k]), k < 3 ? Infinity : -Infinity));
    boxes.push(...box);
    links.push(0, 0);
    if (leaves.length > 1) {
      const axis = [0, 1, 2].reduce((a, k) => (box[k + 3] - box[k] > box[a + 3] - box[a] ? k : a), 0);
      const sorted = leaves.toSorted((a, b) => a[axis] - b[axis]);
      links[2 * n] = add(sorted.slice(0, sorted.length >> 1));
      links[2 * n + 1] = add(sorted.slice(sorted.length >> 1));
    }
    return n;
  };
  add(Array.from({ length: 3000 }, () => { const c = [rnd(), rnd(), rnd()]; return [...c, ...c.map((x) => x + rnd() * 0.1)]; }));
  return { boxes: Float32Array.from(boxes), links: Uint32Array.from(links) };
})();
// What `unpack` reads: equal bytes and different ones in turn, for less than N bytes.
const packed = (() => {
  const list = [];
  for (let left = N - 256; left > 0;) {
    const same = 1 + Math.floor(rnd() * 100);
    const other = 1 + Math.floor(rnd() * 100);
    list.push(same, rnd() * 256, 128 + other, ...Array.from({ length: other }, () => rnd() * 256));
    left -= same + other;
  }
  return Uint8Array.from(list);
})();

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
  mesh_loops: [
    ['smooth_normals', mesh.pos, mesh.idx, new Float32Array(mesh.pos.length)],
    ['springs', mesh.pos, mesh.links, mesh.rest, 0.4],
    ['relax', mesh.pos, mesh.starts, mesh.near, new Float32Array(mesh.pos.length)],
    ['bilinear', f32(256 * 256), 256, 256, f32(2 * 20000).map((x) => (x + 0.5) * 258), new Float32Array(20000)],
    ['tree_points', tree.boxes, tree.links, f32(3 * 2000).map((x) => x + 0.5), new Uint32Array(64), new Uint32Array(2000)],
    ['radix', u32(N, 2 ** 32), new Uint32Array(256), new Uint32Array(N)],
    ['heap_sort', f32(8192)],
    ['parts', mesh.idx, new Uint32Array(mesh.pos.length / 3)],
    ['unpack', packed, new Uint8Array(N)],
    ['hash', u8(N)],
  ],
  small_lists: [
    ['median', u8(256 * 256), 256, 256, new Uint8Array(256 * 256)],
    ['skin', f32(3 * 20000), u32(4 * 20000, 32), f32(4 * 20000), f32(12 * 32), new Float32Array(3 * 20000)],
    ['digits', u32(8192, 2 ** 32), new Uint8Array(11 * 8192)],
  ],
  vector_loops: [
    ['gain', f32(N), new Float32Array(N), N, 0.7],
    ['mix', f32(N), f32(N), new Float32Array(N), N, 0.3],
    ['rows', f32(256 * 256), new Float32Array(256 * 256), 256, 256],
    ['total', f32(N), N],
  ],
  struct_loops: [
    ['products', f32(N), f32(N), 20],
    ['diffuse', f32(256 * 256), 256, 256, 20, new Float32Array(256 * 256)],
    ['tally', i32(N, 30), i32(N, 30), 20],
  ],
  while_loops: [
    ['saxpy4', f32(N), 0.0001, f32(N), N],
    ['wave', new Float32Array(N), N, 0.7],
    ['scale', f32(N), new Float32Array(N), N, 0.7],
    ['lines', u8(N), N],
    ['smooth', f32(256 * 256), new Float32Array(256 * 256), 256, 256],
    ['corners', f32(N), new Float32Array(N), N],
    ['first', u32(N, 1000), N, 1000],
  ],
  chains: [
    ['total', f32(N)],
    ['squares', f32(N)],
    ['counted', u32(N, 1000)],
    ['scaled', u32(N, 1000)],
  ],
  chain_sums: [
    ['larger', u32(N, 1000), 500],
    ['product', i32(N, 100), i32(N, 100)],
    ['by_place', u32(N, 1000), u32(N, 50)],
    ['bright', u8(N)],
    ['counted', u32(N, 1000)],
    ['counted_loop', u32(N, 1000)],
    ['product_loop', i32(N, 100), i32(N, 100)],
  ],
  pixel_sums: [
    ['dark', u8(N), 60],
    ['dark_chain', u8(N), 60],
    ['brightness', u8(N)],
    ['difference', u8(N), u8(N)],
    ['error', u8(N), u8(N)],
    ['loud', f32(N), 0.4],
    ['short_rows', u8(N), 12],
  ],
  pixel_math: [
    ['mix', u8(N), u8(N), u8(N), 77],
    ['mix_any', u8(N), u8(N), u8(N), 77],
    ['fade_to', u8(N), 200, 77],
    ['through_mask', u8(N), u8(N), u8(N)],
    ['through_mask_255', u8(N), u8(N), u8(N)],
    ['contrast', u8(N), 90, 5],
    ['gain', u8(N), 90],
    ['sharpen', u8(N), u8(N + 600), 256],
    ['changed', u8(N), u8(N), u8(N), 40],
    ['between_rows', u8(N), u8(N + 300), 256, 3, 5],
    ['dark_curve', u8(N)],
    ['percent', u8(N), u8(N), u8(N), 40],
    ['average', u8(N), u8(N + 600), 256],
    ['levels', u16(N, 65536), 60, 20],
    ['gray', u8(N), u8(N), u8(N), u8(N)],
    ['rgba_mix', u8(N), u8(N), u8(N), 77],
    ['blocks_of_16', u8(N), u8(N), u8(N), 17],
    ['rows', u8(N), u8(N), u8(N), 5, 17],
    ['rows_of_9', u8(N), u8(N), u8(N), 9, 17],
    ['rows_of_40', u8(N), u8(N), u8(N), 40, 17],
  ],
  pixel_channels: [
    ['over', u8(4 * N), u8(4 * N), 77],
    ['alpha_over', u8(4 * N), u8(4 * N)],
    ['premultiply', u8(4 * N)],
    ['invert', u8(4 * N)],
    ['bright', u8(4 * N), u8(4 * N), 90, 5],
    ['gains', u8(4 * N), 200, 250, 140],
    ['gains4', u8(4 * N), 200, 250, 140, 90],
    ['opaque', u8(4 * N), u8(4 * N)],
    ['from_two', u8(4 * N), u8(4 * N), u8(4 * N)],
    ['mix2', u8(2 * N), u8(2 * N), 77],
    ['mix3', u8(3 * N), u8(3 * N), 77],
    ['blur4', u8(4 * N), u8(4 * N + 8)],
    ['half', u8(4 * N), u8(16 * N), 512, 512],
    ...[3, 4, 5].map((step) => [`mix_step_${step}`, u8(step * N), u8(step * N), N, step, 77]),
    ...[7, 40].map((w) => [`over_rows_of_${w}`, u8(4 * N), u8(4 * N), w, 77]),
    ['mix_fine', u8(4 * N), u8(4 * N), 20000],
    ['gray4', u8(4 * N), u8(4 * N)],
    ['bgra', u8(4 * N), u8(4 * N)],
    ['swap', u8(4 * N)],
    ['yuv', u8(3 * N), u8(N), u8(2 * N)],
    ['luma3', u8(N), u8(3 * N)],
    ['luma4', u8(N), u8(4 * N)],
    ['luma_step', u8(N), u8(4 * N), 4],
  ],
  float_to_small: [
    ['bytes', new Uint8Array(N), f32(N)],
    ['bytes_of_f64', new Uint8Array(N), Float64Array.from(f32(N))],
    ['samples', new Int16Array(N), f32(N)],
    ['cells', new Int32Array(N), f32(N)],
    ['wave', new Float32Array(N), f32(N)],
    ['steps', new Float32Array(N), f32(N)],
    ['floors', new Float64Array(N), Float64Array.from(f32(N))],
    ['curve', new Uint8Array(N), f32(N), u8(256)],
    ['lattice', new Float32Array(N), f32(N), f32(256)],
  ],
  edge_loops: [
    ['blur', new Float32Array(N), f32(N), 256],
    ['blur_bytes', new Uint8Array(N), u8(N), 256],
    ['slope', new Float32Array(N), f32(N), 256],
    ['wear', new Float32Array(N), f32(N), 256],
    ['blur', new Float32Array(N), f32(N), 12],
    ['blur_bytes', new Uint8Array(N), u8(N), 12],
    ['wear', new Float32Array(N), f32(N), 12],
  ],
  float_limits: [
    ['peak', f32(N)],
    ['top', f32(N)],
    ['span', f32(N)],
    ['far', f32(N), 0.1, 0.2, 0.3],
    ['bounds', f32(N), new Float32Array(6)],
    ['rows_of_3', f32(N), 3, new Float32Array(N)],
    ['rows_of_10', f32(N), 10, new Float32Array(N)],
    ['rows_of_40', f32(N), 40, new Float32Array(N)],
  ],
  lane_sums: [
    ...['dot', 'dot_in_order', 'angle', 'angle_in_order'].map((name) => [name, f32(N), f32(N)]),
    ...['energy', 'energy_in_order'].map((name) => [name, f32(N)]),
    ...['middle', 'middle_in_order'].map((name) => [name, f32(N), new Float32Array(3)]),
    ...['picked', 'picked_in_order'].map((name) => [name, f32(4096), u32(N, 4096)]),
    ...[3, 10, 40].flatMap((w) => [`rows_of_${w}`, `rows_of_${w}_in_order`].map((name) => [name, f32(N), w, new Float32Array(N)])),
  ],
  tables: [
    ['histogram', u8(N), new Uint32Array(256)],
    ['histogram_rgb', u8(N), new Uint32Array(256), new Uint32Array(256), new Uint32Array(256)],
    ['curve', u8(N), u8(256), new Uint8Array(N)],
    ['digits', u32(N, 2 ** 32), new Uint32Array(2048), new Uint32Array(2048)],
    ['weights', u8(N), f32(256)],
  ],
};

function load([name, smp, edit], file, loops) {
  const out = path.join(tmp, name);
  const source = path.resolve(import.meta.dirname, `../benchmarks/${file}.smp`);
  if (edit) {
    const r = buildWasmModuleHost(source, out, edit);
    if (!r.ok) return { name, log: r.log };
  } else {
    const r = spawnSync(smp, ['build', source, '--target=wasm', '--release', '-o', out], { encoding: 'utf8' });
    if (r.error) throw r.error;
    if (r.status !== 0) return { name, log: r.stdout + r.stderr };
  }
  const bytes = fs.readFileSync(path.join(out, `${file}.wasm`));
  const wasm = new WebAssembly.Instance(new WebAssembly.Module(bytes), {}).exports;
  const missing = loops.filter(([fn]) => !wasm[fn]).map(([fn]) => fn);
  return missing.length ? { name, log: `not exported: ${missing}` } : { name, size: bytes.length, wasm };
}

/// Every compiler that can build `loops` in wasm, and one function that times a loop with all of them.
function wasmBuilds(file, loops) {
  const all = compilers.map((c) => load(c, file, loops));
  const built = all.filter((m) => m.wasm);
  return { all, built, time: ([fn, ...values]) => {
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
    const same = new Set(calls.map((c) => { c.fill(); const r = c.run(); return `${r} ${c.state()}`; })).size === 1;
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
    return { same, best };
  } };
}

const NATIVE_HOST = `#![allow(warnings)]
use std::{hint::black_box, time::Instant};
fn data<T: Copy>(name: &str) -> Vec<T> {
    let bytes = std::fs::read(name).unwrap();
    let mut out = Vec::with_capacity(bytes.len() / size_of::<T>());
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr() as *mut u8, bytes.len());
        out.set_len(bytes.len() / size_of::<T>());
    }
    out
}
fn time<const N: usize>(runs: usize, mut fill: impl FnMut(), mut run: impl FnMut(usize), mut state: impl FnMut() -> String) {
    let mut states = vec![];
    for i in 0..N { fill(); run(i); states.push(state()); }
    let mut times = 1;
    loop { fill(); let t = Instant::now(); for _ in 0..times { run(0); } if t.elapsed().as_micros() > 500 { break; } times *= 2; }
    let mut best = [f64::MAX; N];
    for _ in 0..runs { for i in 0..N {
        fill();
        let t = Instant::now();
        for _ in 0..times { run(i); }
        best[i] = best[i].min(t.elapsed().as_nanos() as f64 / 1e6 / times as f64);
    } }
    println!("{{\\"same\\":{},\\"best\\":{best:?}}}", states.iter().all(|s| *s == states[0]));
}
`;
/// One native program with the module of every compiler, and what it printed for each loop.
function nativeBuilds(file, loops) {
  const source = path.resolve(import.meta.dirname, `../benchmarks/${file}.smp`);
  const exported = parseExports(fs.readFileSync(source, 'utf8'));
  const dir = path.join(tmp, `${file}-native`);
  const all = compilers.map(([name, smp, edit], i) => {
    const out = path.join(dir, `m${i}`);
    const r = spawnSync(smp, ['build', source, '--target=rust-module', '-o', out], { encoding: 'utf8' });
    if (r.error) throw r.error;
    if (r.status !== 0) return { name, log: r.stdout + r.stderr };
    const module = path.join(out, `${file}.rs`);
    if (edit) fs.writeFileSync(module, edit(fs.readFileSync(module, 'utf8')));
    return { name, i, size: fs.statSync(module).size };
  });
  const built = all.filter((m) => m.size);
  const timed = loops.map(([fn, ...values]) => {
    const { params, ret } = exported.get(fn);
    const slices = values.flatMap((v, k) => (ArrayBuffer.isView(v) ? [k] : []));
    slices.forEach((k) => fs.writeFileSync(path.join(dir, `${fn}.${k}`), values[k]));
    const types = params.map(({ mode, slice, ty }) => (slice ? `&${mode === 'mut' ? 'mut ' : ''}[${ty}]` : ty));
    return `{
        type F = fn(${types}) -> ${ret === 'void' ? '()' : ret};
        let fns: [F; ${built.length}] = [${built.map((m) => `m${m.i}::${fn}`)}];
        ${slices.map((k) => `let g${k} = data::<${params[k].ty}>("${fn}.${k}"); let a${k} = std::cell::RefCell::new(g${k}.clone());`).join('\n        ')}
        let ret = std::cell::Cell::new(None);
        time::<${built.length}>(runs, || { ${slices.map((k) => `a${k}.borrow_mut().copy_from_slice(&g${k});`).join(' ')} },
            |i| ret.set(Some(black_box(fns[i])(${params.map(({ mode, slice, ty }, k) => (slice ? `&${mode === 'mut' ? 'mut a' : 'a'}${k}.borrow${mode === 'mut' ? '_mut' : ''}()[..]` : `${values[k]} as ${ty}`))}))),
            || format!("{:?}", (ret.get(), ${slices.map((k) => `a${k}.borrow()`).join(', ')})));
    }`;
  });
  const main = path.join(dir, 'main.rs');
  fs.writeFileSync(main, `${NATIVE_HOST}${built.map((m) => `mod m${m.i} { include!("m${m.i}/${file}.rs"); }\n`).join('')}fn main() {\n    let runs = ${runs};\n    ${timed.join('\n    ')}\n}\n`);
  const bin = path.join(dir, 'host.exe');
  const c = runRustc(['--edition=2021', '-Copt-level=3', '-Coverflow-checks=off', ...(args.includes('--cpu') ? ['-Ctarget-cpu=native'] : []), main, '-o', bin]);
  if (!c.ok) { console.error(c.log); process.exit(1); }
  const r = spawnSync(bin, { cwd: dir, encoding: 'utf8' });
  if (r.status !== 0) { console.error(`the native program of ${file}.smp ended with ${r.status ?? r.signal}\n${r.stderr}`); process.exit(1); }
  const lines = r.stdout.trim().split('\n').map((l) => JSON.parse(l));
  return { all, built, time: (loop) => lines[loops.indexOf(loop)] };
}

let failed = false;
for (const [file, every] of Object.entries(FILES)) {
  const loops = every.filter(([fn]) => !only || only.includes(fn));
  if (!loops.length) continue;
  const { all, built, time } = (native ? nativeBuilds : wasmBuilds)(file, loops);
  const last = all.at(-1);
  if (!last.size) { console.error(`${last.name} cannot build ${file}.smp\n${last.log}`); process.exit(1); }
  console.log(`\n${file}.smp`.padEnd(20), ...all.map((m) => (m.size ? `${m.name}${native ? '' : ` (${m.size} B)`}` : `${m.name}: -`).padStart(24)));
  const logs = new Map(built.map((m) => [m, 0]));
  for (const loop of loops) {
    const { same, best } = time(loop);
    failed ||= !same;
    const cells = all.map((m) => {
      const i = built.indexOf(m);
      if (i < 0) return '-';
      logs.set(m, logs.get(m) + Math.log(best[i] / best[0]));
      return `${(best[i] * 1000).toFixed(1)} us${i ? `  x${(best[i] / best[0]).toFixed(2)}` : ''}`;
    });
    console.log(loop[0].padEnd(20), ...cells.map((c) => c.padStart(24)), same ? '' : 'RESULTS DIFFER');
  }
  const mean = (m) => Math.exp(logs.get(m) / loops.length);
  console.log('all (geometric mean)', ...all.map((m) => (m.size ? `x${mean(m).toFixed(3)}` : '-').padStart(23)));
  if (mean(last) > max) { failed = true; console.error(`${last.name} is more than ${max} times slower than ${built[0].name}`); }
}
fs.rmSync(tmp, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
