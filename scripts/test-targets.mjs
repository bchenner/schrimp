// Uses every library target the way its host would: a Rust crate (native and wasm), Python, a
// wheel, and the JavaScript loader from a file and over HTTP.
//
// usage: node scripts/test-targets.mjs [part of a name]

import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { runRustc, runSmp } from './lib/smp-wasm.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const SRC = path.join(ROOT, 'tests/targets/kernels.smp');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-targets-'));
const exe = process.platform === 'win32' ? '.exe' : '';

function build(dir, ...args) {
  const out = path.join(tmp, dir);
  const r = runSmp(['build', SRC, '-o', out, ...args]);
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
  return { out, warnings: r.stderr };
}
// Writes a program of several files; `run` does a command on the first one.
function program(dir, files) {
  const out = path.join(tmp, dir);
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(out, name)), { recursive: true });
    fs.writeFileSync(path.join(out, name), text);
  }
  const src = path.join(out, Object.keys(files)[0]);
  const run = (command, ...args) => {
    const r = runSmp(command === 'query' ? [command, args[0], src, ...args.slice(1)] : [command, src, ...args]);
    assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
    return r;
  };
  return { out, src, run };
}
function rustc(...args) {
  const r = runRustc(args);
  assert.ok(r.ok, r.log);
}
// tests/targets/avx2.smp as two Rust modules: as it is, and without the attribute.
function withAndWithoutAvx2(dir) {
  const text = fs.readFileSync(path.join(ROOT, 'tests/targets/avx2.smp'), 'utf8');
  const { out, src } = program(dir, { 'with.smp': text, 'without.smp': text.replaceAll('@target(avx2) ', '') });
  for (const f of [src, path.join(out, 'without.smp')]) {
    const r = runSmp(['build', f, '--target=rust-module', '-o', out]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
  }
  return { out, src, module: (f) => fs.readFileSync(path.join(out, `${f}.rs`), 'utf8') };
}
// Edition 2024 came with Rust 1.85.
const editions = () => (Number(runRustc(['--version']).log.match(/1\.(\d+)/)[1]) < 85 ? ['2021'] : ['2021', '2024']);
const wasmExports = (f) => WebAssembly.Module.exports(new WebAssembly.Module(fs.readFileSync(f))).filter((e) => e.kind === 'function').map((e) => e.name).sort();
const python = ['python3', 'python'].find((p) => spawnSync(p, ['--version']).status === 0);

const tests = {
  // The host sees plain functions over slices, vectors and its own copies of the types.
  'rust-module: safe functions in a native crate'() {
    const { out } = build('module', '--target=rust-module');
    fs.copyFileSync(path.join(out, 'kernels.rs'), path.join(out, 'second.rs'));
    const host = `
      #![deny(warnings)]
      mod kernels;
      mod second;
      fn main() {
        let mut out = [0.0f32; 3];
        kernels::gain(&[1.0, 2.0, 3.0], 2.0, &mut out);
        assert_eq!(out, [2.0, 4.0, 6.0]);
        assert_eq!(kernels::sum(&[1.5, 2.5]), 4.0);
        assert_eq!(kernels::peak_at(&[1, 9, 3]), 1);
        assert_eq!(kernels::mix_u64(0), 11400714819323198485);
        let p: kernels::Peak = kernels::peak(&[1.0, 5.0]);
        assert_eq!((p.at, p.value), (1, 5.0));
        assert_eq!(second::repeat(&[1, 2], 2), vec![1, 2, 1, 2]);
        let m = kernels::middle(kernels::Vec3 { x: 0.0, y: 2.0, z: 4.0 }, kernels::Vec3 { x: 2.0, y: 2.0, z: 0.0 });
        assert_eq!((m.x, m.y, m.z), (1.0, 2.0, 2.0));
        assert!(std::panic::catch_unwind(|| kernels::gain(&[1.0; 4], 2.0, &mut [0.0; 3])).is_err());
      }`;
    fs.writeFileSync(path.join(out, 'main.rs'), host);
    for (const edition of ['2021', '2024']) {
      const bin = path.join(out, `host${edition}${exe}`);
      rustc(`--edition=${edition}`, '-O', path.join(out, 'main.rs'), '-o', bin);
      const r = spawnSync(bin, { encoding: 'utf8' });
      assert.equal(r.status, 0, r.stderr);
    }
  },

  'rust-module: nothing in the text but one module'() {
    const text = fs.readFileSync(path.join(build('module', '--target=rust-module', '--extern-c').out, 'kernels.rs'), 'utf8');
    for (const bad of ['#![', 'schrimp_alloc', 'global_allocator', 'fn main', 'DetMap', 'Tex2D']) {
      assert.ok(!text.includes(bad), `the module contains ${bad}`);
    }
    assert.equal(text, fs.readFileSync(path.join(build('again', '--target=rust-module', '--extern-c').out, 'kernels.rs'), 'utf8'));
  },

  'rust-module --extern-c: only the program\'s names, next to the host\'s own'() {
    const { out, warnings } = build('extern', '--target=rust-module', '--extern-c');
    assert.match(warnings, /pub fn peak` is not exported: it returns `Peak`/);
    fs.writeFileSync(path.join(out, 'lib.rs'), '#![deny(warnings)]\nmod a { include!("kernels.rs"); }\n#[no_mangle] pub extern "C" fn host_fn() -> f64 { a::sum(&[1.0, 2.0]) }\n');
    const wasm = path.join(out, 'host.wasm');
    rustc('--edition=2021', '--target=wasm32-unknown-unknown', '--crate-type=cdylib', '-O', path.join(out, 'lib.rs'), '-o', wasm);
    assert.deepEqual(wasmExports(wasm), ['gain', 'host_fn', 'mix_u64', 'peak_at', 'sum']);
  },

  async 'wasm: loader from a file, a URL, a Response and bytes'() {
    const { out } = build('wasm', '--target=wasm', '--release');
    const wasm = path.join(out, 'kernels.wasm');
    assert.deepEqual(wasmExports(wasm), ['gain', 'mix_u64', 'peak_at', 'schrimp_alloc', 'schrimp_free', 'sum']);
    const text = fs.readFileSync(path.join(out, 'kernels.mjs'), 'utf8');
    assert.ok(!/^\s*(import|export)\b[^(]*\bfrom\b/m.test(text), 'a browser cannot resolve a static import of node:');

    const server = http.createServer((q, s) => {
      if (q.url !== '/kernels.wasm') { s.writeHead(404).end(); return; }
      s.writeHead(200, { 'content-type': 'application/wasm' }).end(fs.readFileSync(wasm));
    });
    await new Promise((r) => server.listen(0, '127.0.0.1', r));
    const url = `http://127.0.0.1:${server.address().port}/kernels.wasm`;
    const { loadSchrimpWasm } = await import(pathToFileURL(path.join(out, 'kernels.mjs')));
    try {
      for (const source of [undefined, wasm, pathToFileURL(wasm), url, new URL(url), await fetch(url), fs.readFileSync(wasm)]) {
        const m = await loadSchrimpWasm(source);
        const p = m.alloc(24);
        new Float32Array(m.memory.buffer, p, 3).set([1, 2, 3]);
        assert.equal(m.gain(p, 3, 2, p + 12, 3), undefined);
        assert.deepEqual([...new Float32Array(m.memory.buffer, p + 12, 3)], [2, 4, 6]);
        m.free(p, 24);
      }
      await assert.rejects(loadSchrimpWasm(url.replace('kernels', 'missing')), /HTTP 404/);
    } finally {
      server.closeAllConnections();
      server.close();
    }
  },

  // `mut` promises the kernel that nothing else points there.
  async 'wasm: overlapping slices trap when one of them is written'() {
    const { loadSchrimpWasm } = await import(pathToFileURL(path.join(build('wasm', '--target=wasm', '--release').out, 'kernels.mjs')));
    const m = await loadSchrimpWasm();
    const p = m.alloc(64);
    m.gain(p, 4, 1, p + 16, 4);
    m.gain(p + 16, 4, 1, p, 4);
    m.gain(p, 0, 1, p, 4);
    assert.throws(() => m.gain(p, 4, 1, p, 4), WebAssembly.RuntimeError);
    assert.throws(() => m.gain(p, 4, 1, p + 12, 4), WebAssembly.RuntimeError);
    assert.throws(() => m.gain(p + 12, 4, 1, p, 4), WebAssembly.RuntimeError);
  },

  'py and wheel: every exported function works, a void one too'() {
    if (!python) return 'skipped: no python';
    const call = (mod) => `
import ctypes, sys
sys.path.insert(0, sys.argv[1])
import ${mod} as k
f3 = ctypes.c_float * 3
out = f3()
gain = getattr(k, '_lib', k).gain
assert gain(f3(1, 2, 3), 3, 2.0, out, 3) is None
assert list(out) == [2, 4, 6]
assert k.sum((ctypes.c_double * 2)(1.5, 2.5), 2) == 4
assert k.peak_at((ctypes.c_int16 * 3)(1, 9, 3), 3) == 1
assert k.mix_u64(0) == 11400714819323198485
`;
    const py = spawnSync(python, ['-c', call('kernels'), build('py', '--target=py', '--release').out], { encoding: 'utf8' });
    assert.equal(py.status, 0, py.stderr);
    const w = build('wheel', '--target=wheel', '--release').out;
    const r = spawnSync(python, ['-c', `import sys\nsys.path.insert(0, sys.argv[1])\nimport kernels\nprint(sorted(n for n in dir(kernels) if n in ('gain', 'sum', 'peak_at', 'mix_u64', 'peak', 'repeat')))`, w], { encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
    assert.equal(r.stdout.trim(), "['gain', 'mix_u64', 'peak_at', 'sum']");
  },

  // `smp test` compiles with optimizations, where rustc leaves its own overflow checks out.
  'smp test: an integer overflow fails the test'() {
    const f = path.join(tmp, 'wraps.smp');
    fs.writeFileSync(f, `mod wraps;
fn next(x: u8) u8 { ret x + 1; }
test fits { assert(next(254) == 255, "254 + 1"); }
test overflows { assert(next(255) < 1, "255 + 1"); }
`);
    const r = runSmp(['test', f]);
    assert.match(r.stdout, /"passed":1,"failed":1/, r.stdout + r.stderr);
    assert.notEqual(r.status, 0);
  },

  // The math library of the system may round in another way, so `--dst` takes the functions that vectors have.
  'smp test --dst: sin, exp and the others are the same on every system'() {
    const f = path.join(tmp, 'same.smp');
    const same = (t, v, calls) => calls.map(([scalar, vector]) => `    assert(${scalar}.to_bits() == ${vector}.lane(0).to_bits(), "${scalar}");\n`).join('')
      .replace(/^/, `test all_${t} {\n  for i in 0..400 {\n    let x: ${t} = (i as ${t}) * 0.37 - 70.0;\n    let v = ${v}::splat(x);\n`) + '  }\n}\n';
    const both = (t) => [...['sin', 'cos', 'tan', 'exp'].map((n) => [`${n}_${t}(x)`, `v.${n}()`]), [`log_${t}(x.abs())`, 'v.abs().ln()']];
    fs.writeFileSync(f, `mod same;\n${same('f32', 'F32x4', [...both('f32'), ['pow_f32(x.abs(), 1.7)', 'v.abs().pow(F32x4::splat(1.7))'], ['atan2_f32(x, 3.0)', 'v.atan2(F32x4::splat(3.0))']])}${same('f64', 'F64x2', both('f64'))}`);
    const r = runSmp(['test', f, '--dst', '--seed=1']);
    assert.equal(r.status, 0, r.stdout + r.stderr);
  },

  'build: unknown options and targets are errors'() {
    const rust = (...more) => runSmp(['build', SRC, '-o', path.join(tmp, 'opts'), '--target=rust', ...more]).status;
    assert.equal(rust(), 0);
    for (const bad of [['--relase'], ['--target=wasn'], ['--extern-c'], ['x.smp']]) assert.notEqual(rust(...bad), 0, bad.join(' '));
    // The value of an option is not the source file.
    assert.equal(runSmp(['build', '-o', path.join(tmp, 'opts'), '--target', 'rust', SRC]).status, 0);
  },

  'options with a bad value are errors'() {
    for (const bad of [['test', SRC, '--seed=x'], ['test', SRC, '--dst', '--runs=-1'], ['verify', SRC, '--solver=Z3'], ['bench', '--loc=1k']]) {
      const r = runSmp(bad);
      assert.equal(r.status, 2, `${bad.join(' ')}: exit ${r.status}`);
      assert.match(r.stderr, /^error: /);
    }
  },

  'llvm and mlir: refused without --experimental, which names what is left out'() {
    const f = path.join(tmp, 'mid.smp');
    fs.writeFileSync(f, `mod mid;
pub fn twice(x: i64) i64 { ret x * 2; }
pub fn count(n: i64) i64 { let mut i: i64 = 0; while i < n { i += 1; } ret i; }
`);
    for (const t of ['llvm', 'mlir']) {
      const r = runSmp(['build', f, `--target=${t}`, '-o', path.join(tmp, t)]);
      assert.equal(r.status, 1);
      assert.match(r.stderr, /unfinished/);
      assert.ok(!fs.existsSync(path.join(tmp, t)), 'nothing is written');
    }
    const r = runSmp(['build', f, '--target=llvm', '--experimental', '-o', path.join(tmp, 'llvm')]);
    assert.equal(r.status, 0, r.stderr);
    assert.match(r.stderr, /`count` is left out: it uses `while`/);
    const ll = fs.readFileSync(path.join(tmp, 'llvm/mid.ll'), 'utf8');
    assert.match(ll, /@twice/);
    assert.doesNotMatch(ll, /@count/);
  },

  'verify --tv: a function Mid-IR cannot express is not covered, and has no certificate'() {
    const f = path.join(tmp, 'tv.smp');
    fs.writeFileSync(f, `mod tv;
pub fn sum(xs: []i64, mut out: []i64) { for i in 0..xs.len { out[0] += xs[i]; } }
pub fn first(xs: []i64) i64 { let mut i: usize = 0; while i < xs.len { ret xs[i]; } ret 0; }
`);
    const r = runSmp(['verify', f, `--emit-bundle=${path.join(tmp, 'tv')}`]);
    const { mid_ir_tv: tv } = JSON.parse(r.stdout);
    assert.equal(tv.covered, 1);
    assert.deepEqual(tv.functions.map((x) => [x.fn, x.covered]), [['sum', true], ['first', false]]);
    assert.match(tv.functions[1].detail, /not covered: uses `while`/);
    assert.deepEqual(fs.readdirSync(path.join(tmp, 'tv/proofs/tv')), ['sum__opt_tv.smt2']);
  },

  'dev --hot: runs integers, and refuses what its VM would get wrong'() {
    const f = path.join(tmp, 'dev.smp');
    const dev = (src) => { fs.writeFileSync(f, `mod dev;\n${src}`); return runSmp(['dev', '--hot', f, '--ticks=3', '--interval-ms=0']); };
    const ok = dev('fn half(t: i64) i64 { if t > 1 { ret 100; } ret t; }\npub fn tick(t: i64) i64 { ret half(t) + 1; }\n');
    assert.deepEqual([...ok.stdout.matchAll(/"ret":(-?\d+)/g)].map((m) => m[1]), ['1', '2', '101'], ok.stdout + ok.stderr);
    for (const [src, what] of [
      ['pub fn tick(t: i64) i64 { let x: f64 = 0.5; ret t; }', 'floating point'],
      ['fn n(t: i64) i64 { let mut i: i64 = 0; while i < t { i += 1; } ret i; }\npub fn tick(t: i64) i64 { ret n(t); }', '`while`'],
      ['pub fn tick(t: i64) i64 { if t > 0 && t < 9 { ret 1; } ret 0; }', '`&&`'],
    ]) {
      const r = dev(src);
      assert.equal(r.status, 1, src);
      assert.ok(r.stderr.includes(`uses ${what}, which`), r.stderr);
    }
  },

  'wgsl: constants a kernel uses are in the shader'() {
    const src = path.join(tmp, 'gconst.smp');
    fs.writeFileSync(src, `mod gconst;
const SCALE: f32 = 2.5;
const FIRST: i32 = -3;
const COUNT: u32 = 4 * 2;
const UP: Vec3 = vec3(0.0, 1.0, -SCALE);
const UNUSED: f32 = 9.0;
@gpu_helper fn scaled(x: f32) f32 { ret x * SCALE; }
@gpu_helper fn lifted(v: Vec3) Vec3 { let mut w = 2.0 * v + UP; w /= 3.0; ret -w; }
gpu fn a(xs: []f32, mut out: []f32) { if tid < COUNT { out[tid] = scaled(xs[tid]); } }
gpu fn b(mut out: []i32) { out[tid] = FIRST; }
gpu fn c(mut out: []f32) { out[tid] = lifted(vec3(1.0, 1.0, 1.0)).z; }
`);
    const r = runSmp(['build', src, '--target=wgsl', '-o', tmp]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = (f) => fs.readFileSync(path.join(tmp, f), 'utf8');
    const consts = (s) => [...s.matchAll(/^const (.*);$/gm)].map((m) => m[1]);
    assert.deepEqual(consts(text('gconst.wgsl')), ['SCALE: f32 = 2.5', 'FIRST: i32 = -3i', 'COUNT: u32 = 8u', 'UP: vec3<f32> = vec3<f32>(0.0, 1.0, -2.5)']);
    assert.deepEqual(consts(text('gconst_b.wgsl')), ['SCALE: f32 = 2.5', 'FIRST: i32 = -3i', 'UP: vec3<f32> = vec3<f32>(0.0, 1.0, -2.5)']);
  },

  'hoist: loops over vectors have a copy without bounds tests'() {
    const src = path.join(tmp, 'vloop.smp');
    fs.writeFileSync(src, `mod vloop;
fn weights(n: usize) Vec[f32] { ret vec_filled(0.5, n); }
pub fn scale(mut xs: []f32, n: usize) { for b in 0..n { F32x4::load(xs, 4 * b).add(F32x4::splat(1.0)).store(mut xs, 4 * b); } }
pub fn total(n: usize) f32 { let v = weights(n); let mut s: f32 = 0.0; for b in 0..n { s += F32x4::load(v, b).hsum(); } ret s; }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'vloop')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'vloop/vloop.rs'), 'utf8');
    const uses = (name) => text.match(new RegExp(`unsafe \\{ [\\w:.]*${name}\\(`, 'g'))?.length;
    assert.deepEqual([uses('load_unchecked'), uses('store_unchecked')], [2, 1]);
  },

  'hoist: a list in a struct is read without bounds tests, until the loop can change the list or the index'() {
    const src = path.join(tmp, 'fields.smp');
    fs.writeFileSync(src, `mod fields;
struct Inner { xs: Vec[f32], w: usize }
struct Grid { at: Vec[f32], out: Vec[f32], w: usize, h: usize, inner: Inner }
pub fn dot(g: Grid) f32 { let mut s: f32 = 0.0; for i in 0..g.at.len { s += g.at[i] * g.inner.xs[i]; } ret s; }
pub fn stencil(mut g: Grid) {
  for y in 1..(g.h - 1) { for x in 1..(g.w - 1) {
    let p: usize = y * g.w + x;
    g.out[p] = g.at[p - 1] + g.at[p + 1] + g.at[p - g.w] + g.at[p + g.w];
  } }
}
pub fn vectors(mut g: Grid, n: usize) { for b in 0..n { F32x4::load(g.at, 4 * b).store(mut g.out, 4 * b); } }
pub fn beside(mut g: Grid, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { s += g.at[g.w + i]; g.h += 1; g.out.push(s); } ret s; }
pub fn shorter(mut g: Grid) f32 { let mut s: f32 = 0.0; for i in 0..g.w { s += g.at[i]; g.at.pop(); } ret s; }
pub fn moved(mut g: Grid, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { s += g.at[g.w + i]; g.w += 1; } ret s; }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'fields')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'fields/fields.rs'), 'utf8').split('mod smp_user')[1];
    for (const [name, var_, accesses] of [['dot', 'i', 2], ['stencil', 'x', 5], ['vectors', 'b', 2], ['beside', 'i', 1], ['shorter', 'i', 0], ['moved', 'i', 0]]) {
      const loop = text.split(`fn ${name}(`)[1].split(`for ${var_} in `)[1].split(/\} else \{|\n    \}/)[0];
      assert.equal(loop.match(/_unchecked/g)?.length ?? 0, accesses, loop);
      if (accesses > 1) assert.doesNotMatch(loop, /__smp_(add|sub|mul)/);
    }
  },

  'hoist: a pixel of three or four bytes, with the size known at run time only'() {
    const src = path.join(tmp, 'pixels.smp');
    fs.writeFileSync(src, `mod pixels;
pub fn gray(rgb: []u8, step: usize, mut out: []u8) req step >= 3 {
  for i in 0..rgb.len / step {
    if i < out.len { out[i] = (((rgb[i * step] as u32) + (rgb[i * step + 1] as u32) * 2 + (rgb[i * step + 2] as u32)) >> 2) as u8; }
  }
}
pub fn next(xs: []f32, n: usize, mut out: []f32) { for i in 0..n { if i + 1 < n { out[i] = xs[i + 1]; } } }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'pixels')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'pixels/pixels.rs'), 'utf8');
    const reads = (name) => text.match(new RegExp(`${name}\\.get_unchecked\\(`, 'g'))?.length ?? 0;
    // The test for `xs[i + 1]` fails in every call, so a loop without it would never run.
    assert.deepEqual([reads('rgb'), reads('xs')], [3, 0], text);
  },

  'hoist: a loop that must get to every access has one copy, unless its few rounds are known'() {
    const src = path.join(tmp, 'sure.smp');
    fs.writeFileSync(src, `mod sure;
pub fn sum(xs: []f32, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { s += xs[i]; } ret s; }
pub fn row(xs: []f32, at: usize) f32 { let mut s: f32 = 0.0; for i in 0..12 { s += xs[at + i]; } ret s; }
pub fn part(xs: []f32, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { if s < 9.0 { s += xs[i]; } } ret s; }
pub fn told(xs: []f32, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { println(i); s += xs[i]; } ret s; }
fn tell(i: usize) usize { println(i); ret i; }
pub fn told_by_another(xs: []f32, n: usize) f32 { let mut s: f32 = 0.0; for i in 0..n { let k = tell(i); s += xs[i]; } ret s; }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'sure')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'sure/sure.rs'), 'utf8').split('mod smp_user')[1];
    const loops = (name) => text.split(`fn ${name}(`)[1].split('fn ')[0].match(/for i in /g).length;
    assert.deepEqual(['sum', 'row', 'part', 'told', 'told_by_another'].map(loops), [1, 2, 2, 2, 2], text);
  },

  'supervise: what a block or a closure wrote before its trap is the same in every build'() {
    const src = path.join(tmp, 'crash.smp');
    fs.writeFileSync(src, `mod crash;
fn in_a_block(xs: []u32, n: usize) u32 {
  let mut c: u32 = 0;
  let r = supervise { let mut s: u32 = 0; for i in 0..n { c += 1; s += xs[i]; } s };
  ret c;
}
fn in_a_closure(xs: []u32, n: usize) u32 {
  let mut c: u32 = 0;
  let mut f = |to| { let mut s: u32 = 0; for i in 0..n { c += to; s += xs[i]; } s };
  let r = supervise { f(1) };
  ret c;
}
pub fn main() { println(in_a_block([1, 2, 3], 3)); println(in_a_block([1, 2, 3], 5)); println(in_a_closure([1, 2, 3], 5)); }
`);
    for (const mode of [[], ['--release']]) {
      const r = runSmp(['run', src, ...mode]);
      assert.equal(r.status, 0, r.stdout + r.stderr);
      assert.deepEqual(r.stdout.trim().split(/\s+/).slice(-3), ['3', '4', '4'], r.stdout);
    }
  },

  'hoist: loops that look behind, run backwards or count in u32 have a copy without tests'() {
    const src = path.join(tmp, 'behind.smp');
    fs.writeFileSync(src, `mod behind;
pub fn blur(src: []u8, w: usize, h: usize, mut out: []u8) {
  for y in 1..(h - 1) { for x in 1..(w - 1) {
    let p: usize = y * w + x;
    out[p] = (((src[p - 1] as u32) + (src[p + 1] as u32) + (src[p - w] as u32) + (src[p + w] as u32)) / 4) as u8;
  } }
}
pub fn flip(src: []f32, mut out: []f32, n: usize) { for i in 0..n { out[i] = src[n - 1 - i]; } }
pub fn down(src: []f32, w: u32, h: u32, mut out: []f32) {
  for y in 1..h { for x in 0..w { out[(y * w + x) as usize] = src[((y - 1) * w + x) as usize]; } }
}
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'behind')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'behind/behind.rs'), 'utf8').split('mod smp_user')[1];
    for (const [name, var_, accesses] of [['blur', 'x', 5], ['flip', 'i', 2], ['down', 'x', 2]]) {
      const loop = text.split(`fn ${name}(`)[1].split(`for ${var_} in `)[1].split('} else {')[0];
      assert.equal(loop.match(/get_unchecked/g)?.length, accesses, loop);
      assert.doesNotMatch(loop, /__smp_(add|sub|mul)/);
    }
  },

  'loops that only compute are measured, and run without overflow checks where nothing can overflow'() {
    const src = path.join(tmp, 'measured.smp');
    fs.writeFileSync(src, `mod measured;
pub fn total(xs: []i64) i64 { let mut s: i64 = 0; for i in 0..xs.len { s += xs[i]; } ret s; }
pub fn dot(a: []i32, b: []i32) i32 { let mut s: i32 = 0; for i in 0..a.len { s += a[i] * b[i]; } ret s; }
pub fn scale(xs: []u32, k: u32, mut out: []u32) { for i in 0..xs.len { out[i] = xs[i] * 3 + k; } }
pub fn blend(xs: []u8, k: u32, mut out: []u32) { for i in 0..xs.len { out[i] = xs[i] as u32 * k; } }
pub fn hist(xs: []u8, mut h: []u32) { for i in 0..xs.len { h[xs[i] as usize] += 1; } }
pub fn halve(xs: []f32, mut out: []f32) { for i in 0..xs.len { out[i] = xs[i] * 0.5; } }
pub fn prefix(xs: []u32, mut out: []u32) { let mut s: u32 = 0; for i in 0..xs.len { s += xs[i]; out[i] = s; } }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'measured')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'measured/measured.rs'), 'utf8').split('mod smp_user')[1];
    const code = (name) => text.split(`fn ${name}(`)[1].split('pub fn')[0];
    // `blend` needs no look at its elements: they are bytes.
    for (const [name, slices] of [['total', 1], ['dot', 2], ['scale', 1], ['blend', 0]]) {
      assert.equal(code(name).split('__smp_see(').length - 1, slices, code(name));
      const lines = code(name).split('\n').map((l) => l.trim()).join('\n');
      // A loop that only writes numbers is measured while it runs.
      const sums = name === 'total' || name === 'dot';
      const [fast, rest] = sums ? lines.split('\nfor i in __smp_from..__smp_to {\n')[1].split('\nif !__smp_fit {\n') : lines.split('\n} {\n')[1].split('\n} else {\n');
      assert.doesNotMatch(fast, /__smp_(add|sub|mul)\(/);
      assert.match(rest, /__smp_(add|mul)\(/);
    }
    // An index from the data leaves the loop anyway, floats cannot overflow, and `prefix` cannot become vectors.
    for (const name of ['hist', 'halve', 'prefix']) assert.doesNotMatch(code(name), /__smp_look/);
  },

  '@target(avx2): the same bits and the same traps as without it, in both editions'() {
    const { out } = withAndWithoutAvx2('avx2');
    fs.copyFileSync(path.join(ROOT, 'tests/targets/avx2_host.rs'), path.join(out, 'main.rs'));
    for (const edition of editions()) {
      const bin = path.join(out, `host${edition}${exe}`);
      rustc(`--edition=${edition}`, '-O', path.join(out, 'main.rs'), '-o', bin);
      const r = spawnSync(bin, { encoding: 'utf8', timeout: 120000 });
      assert.equal(r.status, 0, r.stdout + r.stderr.slice(0, 4000));
      const { calls, traps } = JSON.parse(r.stdout);
      assert.ok(calls > 5000 && traps > 500 && traps < calls / 2, r.stdout);
    }
    // Parameters of every kind, and the same text in a crate for a system without AVX2.
    assert.equal(runSmp(['build', path.join(ROOT, 'tests/conformance/target_avx2.smp'), '--target=rust-module', '-o', out]).status, 0);
    fs.writeFileSync(path.join(out, 'lib.rs'), '#![deny(warnings)]\npub mod with;\npub mod target_avx2;\n');
    for (const more of [...editions().map((e) => [`--edition=${e}`]), ['--edition=2021', '--target=wasm32-unknown-unknown']]) {
      rustc(...more, '--crate-type=lib', path.join(out, 'lib.rs'), '-o', path.join(out, 'libboth.rlib'));
    }
  },

  '@target(avx2): the second build has AVX2 instructions, nothing else has, and no product is fused'() {
    const { out } = withAndWithoutAvx2('avx2-asm');
    if (process.arch !== 'x64') return 'skipped: no x86-64';
    fs.writeFileSync(path.join(out, 'lib.rs'), 'pub mod with;\npub mod without;\n');
    rustc('--edition=2021', '--crate-type=lib', '-O', '-Ccodegen-units=1', '--emit=asm', path.join(out, 'lib.rs'), '-o', path.join(out, 'lib.s'));
    const asm = fs.readFileSync(path.join(out, 'lib.s'), 'utf8');
    assert.doesNotMatch(asm, /vfn?m(add|sub)/);
    // A function starts at the label with its name, which rustc never makes a local one.
    const wide = asm.split(/^(?=_[ZR]\w+:)/m).filter((f) => /\bymm\d/.test(f)).map((f) => f.slice(0, f.indexOf(':')));
    // Rust 1.82 leaves `blend` without wide vectors.
    for (const f of ['gain', 'curve', 'to_float', 'convolve', 'dot', 'dot_wrapping', 'scale', 'lift']) {
      assert.ok(wide.some((n) => n.includes(`__smp_avx2_${f}17h`) || new RegExp(`__smp_avx2_${f}(?![a-z_0-9])`).test(n)), `${f}: only in ${wide.join(' ')}`);
    }
    assert.deepEqual(wide.filter((n) => !n.includes('__smp_avx2_')), []);
  },

  '@target(avx2): the text, on every target'() {
    const { out, src, module } = withAndWithoutAvx2('avx2-text');
    const text = module('with').split('mod smp_user')[1];
    const gain = text.slice(text.indexOf('    pub fn gain('), text.indexOf('    pub fn sum(')).split('\n').map((l) => l.trim());
    assert.deepEqual(gain.slice(0, 5).map((l) => l.replace(/span=\d+\.\.\d+/, 'span=S')), [
      'pub fn gain(xs: &[f32], k: f32, out: &mut [f32]) {',
      '#[cfg(target_arch = "x86_64")]',
      'if std::arch::is_x86_feature_detected!("avx2") { /* @smp-witness id=gain#avx2 kind=CpuFeatureCall span=S vc_sha256=none req_guard=true */ return unsafe { __smp_avx2_gain(xs, k, out) }; }',
      '__smp_any_gain(xs, k, out)',
      '}',
    ]);
    assert.ok(gain.includes('#[cfg(target_arch = "x86_64")] #[target_feature(enable = "avx2")] unsafe fn __smp_avx2_gain(xs: &[f32], k: f32, out: &mut [f32]) { __smp_any_gain(xs, k, out) }'), gain.join('\n'));
    assert.match(text, /return unsafe \{ __smp_avx2_last_not_below::<T>\(xs, low\) \}/);
    // The `req` is tested once, and a caller that proved it chooses the build as well.
    assert.match(text, /__smp_unchecked_dot_proved\(a: &\[f32\], b: &\[f32\]\) -> f32 \{\s*#\[cfg/);
    assert.equal(text.match(/fn __smp_avx2_/g).length, text.match(/is_x86_feature_detected/g).length);
    assert.doesNotMatch(module('without'), /avx2/);
    const rust = (target, file) => {
      const r = runSmp(['build', src, '-o', path.join(out, target), `--target=${target}`]);
      assert.equal(r.status, 0, r.stdout + r.stderr);
      return fs.readFileSync(path.join(out, target, file), 'utf8');
    };
    assert.match(rust('rust', 'with.rs'), /__smp_avx2_gain/);
    assert.doesNotMatch(rust('wasm', 'with_wasm.rs'), /avx2/);
  },

  'comptime: what only the compiler calls is not in the output'() {
    const src = path.join(tmp, 'tables.smp');
    fs.writeFileSync(src, `mod tables;
comptime fn squares(n: usize) Vec[u32] { let mut t: Vec[u32] = vec_new(); for i in 0..n { t.push((i * i) as u32); } ret t; }
comptime fn twice(x: u32) u32 { ret x * 2; }
const SQUARES: []u32 = squares(5);
pub fn at(i: usize) u32 { ret twice(SQUARES[i]); }
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'tables')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'tables/tables.rs'), 'utf8');
    assert.match(text, /const SQUARES: &\[u32\] = &\[0, 1, 4, 9, 16\];/);
    assert.match(text, /fn twice\(/);
    assert.doesNotMatch(text, /fn squares\(/);
  },

  'wgsl: shifts and compound assignments, with an amount of any integer type'() {
    const src = path.join(tmp, 'gbits.smp');
    fs.writeFileSync(src, `mod gbits;
gpu fn mix(xs: []u32, ks: []i32, mut out: []u32) {
  let mut h: u32 = xs[tid];
  h ^= h << 13; h ^= h >> 17; h |= xs[tid] << ks[tid]; h <<= ks[tid]; h &= 255; h %= 7;
  out[tid] = h << 1 + 2;
}
`);
    const r = runSmp(['build', src, '--target=wgsl', '-o', tmp]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'gbits.wgsl'), 'utf8');
    // WGSL takes a u32 amount only, and wants parentheses where it mixes shifts with other operators.
    assert.match(text, /h ?<< ?13u/);
    assert.match(text, /h ?>> ?17u/);
    assert.equal(text.match(/<< ?u32\(ks\[/g)?.length, 1, text);
    assert.match(text, /<<= ?u32\(ks\[/);
    assert.match(text, /h &= /);
    assert.match(text, /h %= /);
  },

  'wgsl: whole numbers have the type they have in the program'() {
    const src = path.join(tmp, 'gtypes.smp');
    fs.writeFileSync(src, `mod gtypes;
gpu fn blur(xs: []i32, mut out: []i32, mut far: []f32) {
  let mut s: i32 = 0;
  let mut n: u32 = 0;
  for k in -2..3 { let at = clamp_i32(tid as i32 + k, 0, 99); s += xs[at as u32] * 3; }
  for k in 0..4 { n += k * 2; }
  if s > -1 { s = max_i32(s, 7) - 1; }
  let least: i32 = -2147483648;
  out[tid] = s << 2;
  far[tid] = (n as f32) * 2.0;
}
`);
    const r = runSmp(['build', src, '--target=wgsl', '-o', tmp]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'gtypes.wgsl'), 'utf8').replace(/[ ()]/g, '');
    for (const want of [
      'vars=0i;', 'varn=0u;', 'vark:i32=i32-2i;k<i323i;k=k+1i', ',0i,99i;', '*3i;', 'vark:u32=u320u;k<u324u;k=k+1u', 'n+=k*2u;',
      'ifs>-1i{', 's=maxs,7i-1i;', '=s<<2u;', '*2.0;',
    ]) {
      assert.ok(text.includes(want), `${want}\n${text}`);
    }
    // 2147483648i is no number of WGSL, with or without a minus.
    assert.match(text, /letleast=(-i322147483648u|-2147483647i-1i);/);
  },

  'imports: two kernels that share a file, in one crate with --extern-c'() {
    const { out } = program('share', {
      'shared.smp': `mod shared;
pub struct Rng3 { state: u32, step: u32 }
pub struct Inner { at: u32 }
const START: u32 = 5;
fn mix(a: u32, b: u32) u32 { ret a * 31 + b; }
pub fn next(mut r: Rng3) u32 { r.state = mix(r.state, r.step); ret r.state; }
pub fn rng(step: u32) Rng3 { ret Rng3 { state: START, step: step }; }
pub fn sin3(x: f64) f64 { ret x.sin() * 3.0; }
pub fn nobody(x: u32) u32 { let i = Inner { at: x }; ret i.at; }
`,
      'gain.smp': `mod gain;
use shared::{sin3, rng, next};
fn mix(a: f64, b: f64) f64 { ret a + b; }
pub fn gain(xs: []f64, mut out: []f64) { for i in 0..xs.len { out[i] = mix(sin3(xs[i]), 1.0); } }
pub fn dice(step: u32) u32 { let mut r = rng(step); ret next(mut r); }
`,
      'noise.smp': `mod noise;
use shared::{Rng3, next, sin3};
pub fn noise(seed: u32) u32 { let mut r = Rng3 { state: seed, step: 2 }; ret next(mut r); }
pub fn step(r: Rng3) Rng3 { let mut q = copy(r); let x = next(mut q); q.step = x; ret q; }
pub fn wave(x: f64) f64 { ret sin3(x); }
`,
    });
    const text = {};
    for (const k of ['gain', 'noise']) {
      const r = runSmp(['build', path.join(out, `${k}.smp`), '-o', out, '--target=rust-module', '--extern-c', '--release']);
      assert.equal(r.status, 0, r.stdout + r.stderr);
      text[k] = fs.readFileSync(path.join(out, `${k}.rs`), 'utf8');
      // What nobody calls is not there, and what is there keeps to itself.
      assert.doesNotMatch(text[k], /nobody|Inner/);
    }
    assert.doesNotMatch(text.gain, /pub use[^;]*(Rng3|sin3|next)/);
    fs.writeFileSync(path.join(out, 'lib.rs'), `#![deny(warnings)]
      #[path = "gain.rs"] pub mod gain;
      #[path = "noise.rs"] pub mod noise;
      #[no_mangle] pub extern "C" fn host_fn() -> u32 {
        let r: noise::Rng3 = noise::step(&noise::Rng3 { state: 1, step: 2 });
        r.state + r.step + gain::dice(3) + noise::noise(4)
      }`);
    const wasm = path.join(out, 'host.wasm');
    rustc('--edition=2021', '--target=wasm32-unknown-unknown', '--crate-type=cdylib', '-O', path.join(out, 'lib.rs'), '-o', wasm);
    assert.deepEqual(wasmExports(wasm), ['dice', 'gain', 'host_fn', 'noise', 'wave']);
    const { exports: e } = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(wasm)));
    assert.deepEqual([e.dice(3), e.noise(4), e.host_fn()], [158, 126, 33 + 33 + 158 + 126]);
    assert.ok(Math.abs(e.wave(0.5) - Math.sin(0.5) * 3) < 1e-12);
  },

  'imports: a rust-module says which files it was made from'() {
    const files = { 'k.smp': 'mod k;\nuse lib::one::{one};\npub fn two() u32 { ret one() + 1; }\n', 'lib/one.smp': 'pub fn one() u32 { ret 1; }\n' };
    const first = (more = {}) => {
      const { out, run } = program('stale', { ...files, ...more });
      run('build', '--target=rust-module', '-o', out);
      return fs.readFileSync(path.join(out, 'k.rs'), 'utf8').split('\n')[0];
    };
    const line = first();
    const hash = (s) => createHash('sha256').update(s).digest('hex').slice(0, 16);
    assert.ok(line.includes(`made from k.smp (sha256 ${hash(files['k.smp'])}), lib/one.smp (sha256 ${hash(files['lib/one.smp'])}) by`), line);
    assert.notEqual(first({ 'lib/one.smp': 'pub fn one() u32 { ret 2; }\n' }), line);
    assert.equal(first(), line);
  },

  'imports: a library exports the functions of the file that is built'() {
    const { out, run } = program('exports', {
      'k.smp': 'mod k;\nuse shared::{twice, Peak, peak};\npub fn four() u32 { ret twice(2); }\npub fn top(xs: []f32) Peak { ret peak(xs); }\n',
      'shared.smp': 'pub struct Peak { at: u32, value: f32 }\npub fn twice(x: u32) u32 { ret x * 2; }\n'
        + 'pub fn peak(xs: []f32) Peak { ret Peak { at: twice(1), value: xs[0] }; }\npub fn nobody(x: u32) u32 { ret x; }\n',
    });
    run('build', '--target=wasm', '-o', out);
    const names = wasmExports(path.join(out, 'k.wasm'));
    assert.ok(names.includes('four'), names.join());
    for (const n of names) assert.doesNotMatch(n, /twice|peak|nobody|shared/);
    run('build', '--target=py', '-o', path.join(out, 'py'));
    fs.writeFileSync(path.join(out, 'py/host.py'), 'import k\nassert k.four() == 4\nassert not hasattr(k, "twice") and not hasattr(k, "nobody")\n');
    const r = spawnSync(python, [path.join(out, 'py/host.py')], { encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
  },

  'imports: fix changes the file it was given, and names the other one'() {
    const shared = 'pub fn count(n: u32) u32 { let c: u32 = 0; c += n; ret c; }\n';
    const { out, src, run } = program('fix', { 'k.smp': 'mod k;\nuse shared::{count};\npub fn f(n: u32) u32 { let d: u32 = 1; d += count(n); ret d; }\n', 'shared.smp': shared });
    const said = JSON.parse(run('fix', '--apply-safe', '--json').stdout);
    assert.match(fs.readFileSync(src, 'utf8'), /let mut d: u32 = 1; d \+= count\(n\)/);
    assert.equal(fs.readFileSync(path.join(out, 'shared.smp'), 'utf8'), shared);
    assert.deepEqual(said.other_files.map((f) => path.basename(f)), ['shared.smp']);
    assert.equal(runSmp(['fix', path.join(out, 'shared.smp'), '--apply-safe']).status, 0);
    assert.equal(runSmp(['check', src]).status, 0);
  },

  'imports: test --update writes each snapshot into its own file'() {
    const { out, src, run } = program('snapshots', {
      'k.smp': 'mod k;\nuse shared::{seen};\ntest both { seen(4); inspect(seen(1) + 1, "old"); }\n',
      'shared.smp': '// A longer first line, so that no place is the same in both files.\npub fn seen(x: u32) u32 { inspect(x > 0, "old"); ret x * 2; }\n',
    });
    run('test', '--update');
    assert.match(fs.readFileSync(src, 'utf8'), /^mod k;\nuse shared::\{seen\};\ntest both \{ seen\(4\); inspect\(seen\(1\) \+ 1, "3"\); \}\n$/);
    assert.match(fs.readFileSync(path.join(out, 'shared.smp'), 'utf8'), /in both files\.\npub fn seen\(x: u32\) u32 \{ inspect\(x > 0, "true"\); ret x \* 2; \}\n$/);
    assert.match(run('test').stdout, /"passed":1,"failed":0/);
  },

  'imports: test, verify and query look at the right file'() {
    const { out, src, run } = program('tools', {
      'k.smp': `mod k;
use shared::{half, get};
@verify(bounds) pub fn first(xs: []u32) u32 req xs.len > 0 { ret get(xs, 0); }
@verify(arith) pub fn mine(x: u32) u32 req x < 10 { ret x + half(4); }
test halves { assert(half(8) == 4, "half of 8"); }
`,
      'shared.smp': `mod shared;
// A comment, so that lines differ from the other file.
@verify(bounds) pub fn get(xs: []u32, i: usize) u32 req i < xs.len { ret xs[i]; }
@verify(arith) pub fn half(x: u32) u32 ens result <= x { ret x / 2; }
test of_the_other_file { assert(false, "runs only with its own file"); }
`,
    });
    assert.match(run('test').stdout, /"passed":1,"failed":0/);
    assert.equal(runSmp(['test', path.join(out, 'shared.smp')]).status, 1);

    // Goals of the other file name it, and their places are in it.
    const { goals } = JSON.parse(run('query', 'goals').stdout.replace(/^[^{]*/, ''));
    const of = (f) => goals.filter((g) => (g.fn ?? g.function) === f);
    assert.ok(goals.length, 'no goals');
    for (const g of of('get')) assert.ok(g.file?.endsWith('shared.smp') && g.line === 3, JSON.stringify(g));
    for (const g of of('first')) assert.ok(g.file === undefined && g.line === 3, JSON.stringify(g));

    // The certificate holds the hash of every file, and its root covers them.
    run('verify', `--emit-bundle=${path.join(out, 'cert')}`);
    const cert = path.join(out, 'cert/k.smp.cert.json');
    const { imported_sources: files } = JSON.parse(fs.readFileSync(cert, 'utf8'));
    assert.equal(files.length, 1);
    assert.equal(files[0].sha256, createHash('sha256').update(fs.readFileSync(path.join(out, 'shared.smp'))).digest('hex'));
    const audit = () => spawnSync(python, [path.join(ROOT, 'scripts/verify-cert.py'), cert], { encoding: 'utf8' });
    const good = audit();
    assert.equal(good.status, 0, good.stdout + good.stderr);
    fs.writeFileSync(cert, fs.readFileSync(cert, 'utf8').replace(files[0].sha256, '0'.repeat(64)));
    assert.notEqual(audit().status, 0);
  },

  'import-c: an enum value it cannot compute is an error, a named constant is not'() {
    const h = path.join(tmp, 'e.h');
    const values = (body) => {
      fs.writeFileSync(h, `#define BASE 40\ntypedef enum { ${body} } Kind;\n`);
      return runSmp(['import-c', h]);
    };
    const ok = values('A = BASE, B, C = A, D');
    assert.deepEqual(ok.stdout.match(/const [ABCD]: i32 = -?\d+/g), ['const A: i32 = 40', 'const B: i32 = 41', 'const C: i32 = 40', 'const D: i32 = 41'], ok.stdout);
    const bad = values('A = sizeof(int), B');
    assert.match(bad.stdout + bad.stderr, /FFI002/);
  },
};

let failed = 0;
const chosen = Object.entries(tests).filter(([name]) => name.includes(process.argv[2] || ''));
for (const [name, run] of chosen) {
  try {
    const note = await run();
    console.log(`ok   ${name}${note ? ` (${note})` : ''}`);
  } catch (e) {
    failed++;
    console.log(`FAIL ${name}\n${String(e.message ?? e).slice(0, 3000)}`);
  }
}
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
console.log(JSON.stringify({ ok: failed === 0, passed: chosen.length - failed, failed }));
process.exit(failed ? 1 : 0);
