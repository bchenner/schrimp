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
import { buildWasm, runRustc, runSmp } from './lib/smp-wasm.mjs';
import { simdInstructions } from './lib/wasm-simd-ops.mjs';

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

const cc = ['cc', 'gcc', 'clang'].find((p) => spawnSync(p, ['--version']).status === 0);

// Arrays and structs in both directions: holes between fields, a struct in a struct, one from another file.
const SMALL = {
  'small.smp': `mod small;
use shared::{Cell};
pub struct Box3 { low: [f32; 3], high: [f32; 3] }
pub struct Mixed { ok: bool, big: u64, half: f32, cells: [Cell; 2], tiny: i8, at: usize }
pub fn bounds(xs: []f32) Box3 {
  let mut b = Box3 { low: [0.0; 3], high: [0.0; 3] };
  for i in 0..xs.len { b.low[i % 3] = min_f32(xs[i], b.low[i % 3]); b.high[i % 3] = max_f32(xs[i], b.high[i % 3]); }
  ret b;
}
pub fn same(m: Mixed) Mixed { ret copy(m); }
pub fn grow(mut b: Box3, by: f32) { for k in 0..3 { b.low[k] -= by; b.high[k] += by; } }
pub fn toggle(mut c: Cell) bool { c.on = !c.on; ret c.on; }
pub fn back(xs: [bool; 3]) [bool; 3] { ret [xs[2], xs[1], xs[0]]; }
pub fn next(xs: [i64; 2]) [i64; 2] { ret [xs[0].wrapping_add(1), xs[1].wrapping_add(1)]; }
pub fn scaled(v: Vec3, k: f32) Vec3 { ret v * k; }
pub fn below(v: Vec2) u32 { ret 0.wrapping_sub(v.x as u32); }
pub fn below64(v: Vec2) u64 { let z: u64 = 0; ret z.wrapping_sub(v.x as u64); }
pub fn moved(xs: []f32, mut out: []f32, d: Vec2) Vec2 { for i in 0..xs.len { out[i] = xs[i] + d.x; } ret vec2(d.y, d.x); }
pub fn plain(xs: []f32, on: bool) f32 { ret if on { xs[0] } else { 0.0 }; }
pub fn table(on: bool) u32 { let t: [u32; 2] = [10, 20]; ret t[on as usize]; }
pub fn count(xs: []bool) u32 { let mut n: u32 = 0; for i in 0..xs.len { n += xs[i] as u32; } ret n; }
pub fn invert(mut xs: []bool) { for i in 0..xs.len { xs[i] = !xs[i]; } }
`,
  'shared.smp': 'mod shared;\npub struct Cell { on: bool, exact: f64 }\n',
};

const tests = {
  async 'small values: JavaScript gets and gives objects and arrays'() {
    const { out, run } = program('small', SMALL);
    for (const mode of [[], ['--release']]) {
      const dir = path.join(out, `js${mode.length}`);
      run('build', '--target=wasm', '-o', dir, ...mode);
      const { loadSchrimpWasm } = await import(pathToFileURL(path.join(dir, 'small.mjs')));
      const m = await loadSchrimpWasm();
      const p = m.alloc(64);
      const floats = (...xs) => { new Float32Array(m.memory.buffer, p, xs.length).set(xs); return [p, xs.length]; };
      const f32 = (...xs) => new Float32Array(xs);

      const b = m.bounds(...floats(1, -2, NaN, -4, 5, 6));
      assert.deepEqual(b, { low: f32(-4, -2, 0), high: f32(1, 5, 6) });
      assert.equal(m.grow(b, 0.5), undefined);
      assert.deepEqual(b, { low: f32(-4.5, -2.5, -0.5), high: f32(1.5, 5.5, 6.5) });
      // Whatever has the fields will do, and stays the object it was.
      const low = [1, 2, 3];
      const mine = { low, high: [4, 5, 6], name: 'mine' };
      m.grow(mine, 1);
      assert.deepEqual(mine, { low: [0, 1, 2], high: [5, 6, 7], name: 'mine' });
      assert.equal(mine.low, low);

      const cells = [{ on: true, exact: -0 }, { on: false, exact: NaN }];
      const mixed = { ok: true, big: 2n ** 64n - 1n, half: -0, cells, tiny: -128, at: 2 ** 32 - 1 };
      assert.deepEqual(m.same(mixed), mixed);
      assert.deepEqual(m.same({ ...mixed, ok: false, big: 0n, half: NaN, cells: cells.toReversed() }), { ...mixed, ok: false, big: 0n, half: NaN, cells: cells.toReversed() });
      assert.equal(m.toggle(cells[0]), false);
      assert.deepEqual(cells[0], { on: false, exact: -0 });
      assert.deepEqual(m.back([true, false, false]), [false, false, true]);
      assert.deepEqual(m.next([-(2n ** 63n), 2n ** 63n - 1n]), new BigInt64Array([1n - 2n ** 63n, -(2n ** 63n)]));
      assert.deepEqual(m.scaled({ x: 1, y: -2, z: 0 }, -2), { x: -2, y: 4, z: -0 });
      assert.deepEqual([m.below({ x: 1, y: 0 }), m.below64({ x: 1, y: 0 })], [2 ** 32 - 1, 2n ** 64n - 1n]);
      floats(1, 2);
      assert.deepEqual(m.moved(p, 2, p + 8, 2, { x: 10, y: 20 }), { x: 20, y: 10 });
      assert.deepEqual([...new Float32Array(m.memory.buffer, p + 8, 2)], [11, 12]);

      assert.throws(() => m.scaled({ x: 1, y: 2 }, 2), /TypeError: v\.z is missing/);
      assert.throws(() => m.grow({ low: [1, 2], high: [1, 2, 3] }, 1), /TypeError: b\.low needs 3 elements/);
      assert.throws(() => m.same({ ...mixed, cells: [cells[0], { on: true }] }), /TypeError: m\.cells\[\]\.exact is missing/);
      // A function without such a value is the export itself.
      assert.equal(m.plain, m.exports.plain);
      // The memory of the module can grow, and then it is another buffer.
      m.memory.grow(1);
      assert.deepEqual(m.scaled({ x: 1, y: 2, z: 3 }, 1), { x: 1, y: 2, z: 3 });
    }
  },

  // The exports take pointers: what the wrapper does right, another caller can do wrong.
  async 'small values: a bad pointer traps, and a bool is never another byte'() {
    const { out, run } = program('small', SMALL);
    run('build', '--target=wasm', '--release', '-o', out);
    const module = new WebAssembly.Module(fs.readFileSync(path.join(out, 'small.wasm')));
    const each = (call) => {
      const e = new WebAssembly.Instance(module).exports;
      const p = e.schrimp_alloc(256);
      assert.equal(p % 8, 0);
      const bytes = new Uint8Array(e.memory.buffer, p, 256).fill(0);
      const r = call(e, p, bytes);
      return [r, bytes];
    };
    const traps = (call) => assert.throws(() => each(call), WebAssembly.RuntimeError, String(call));

    each((e, p) => e.bounds(p, p + 24, 6));
    each((e, p) => e.bounds(p + 24, p, 6));
    traps((e) => e.bounds(0, 8, 0));
    traps((e, p) => e.bounds(p + 2, p + 32, 3));
    traps((e, p) => e.same(p, 0));
    traps((e, p) => e.same(p, p + 100));
    traps((e, p) => e.bounds(p, p + 20, 3));
    traps((e, p) => e.bounds(p + 8, p, 3));
    // The slice is empty, so nothing overlaps.
    each((e, p) => e.bounds(p, p + 8, 0));
    // The result and what is read, a `mut` slice and what is read.
    traps((e, p) => e.scaled(p, p, 1));
    traps((e, p) => e.scaled(p + 8, p, 1));
    each((e, p) => e.moved(p, p + 8, 2, p + 16, 2, p + 24));
    traps((e, p) => e.moved(p, p + 8, 2, p + 16, 2, p + 20));
    traps((e, p) => e.moved(p, p + 8, 2, p + 4, 2, p + 24));

    const holds = (at, byte, call) => (e, p, bytes) => { bytes[at] = byte; return call(e, p); };
    // `ok`, and `on` of the second cell.
    for (const at of [0, 40]) {
      each(holds(at, 1, (e, p) => e.same(p + 128, p)));
      traps(holds(at, 2, (e, p) => e.same(p + 128, p)));
    }
    traps(holds(1, 255, (e, p) => e.back(p + 8, p)));
    traps(holds(1, 255, (e, p) => e.count(p, 3)));
    // Memory that a function writes may be new. There another byte counts as `true`.
    const [on, cell] = each(holds(0, 170, (e, p) => e.toggle(p)));
    assert.deepEqual([on, cell[0]], [0, 0]);
    const [, inverted] = each(holds(1, 255, (e, p) => e.invert(p, 3)));
    assert.deepEqual([...inverted.slice(0, 3)], [1, 0, 1]);
    // By value it is a number, and every one but 0 is `true`.
    assert.deepEqual([0, 1, 2, 128].map((x) => each((e) => e.table(x))[0]), [10, 20, 20, 20]);
  },

  'small values: Python gets structs with the names of the fields'() {
    if (!python) return 'skipped: no python';
    const { out, run } = program('small', SMALL);
    fs.writeFileSync(path.join(out, 'host.py'), `
import ctypes, math, sys
sys.path.insert(0, sys.argv[1])
import small as k
f = lambda *xs: ((ctypes.c_float * len(xs))(*xs), len(xs))
b = k.bounds(*f(1, -2, math.nan, -4, 5, 6))
assert (list(b.low), list(b.high)) == ([-4, -2, 0], [1, 5, 6])
assert k.grow(b, 0.5) is None
assert (list(b.low), list(b.high)) == ([-4.5, -2.5, -0.5], [1.5, 5.5, 6.5])

m = k.same({'ok': True, 'big': 2**64 - 1, 'half': -0.0, 'cells': [{'on': True, 'exact': -0.0}, k.Cell(False, math.nan)], 'tiny': -128, 'at': 7})
assert (m.ok, m.big, m.tiny, m.at) == (True, 2**64 - 1, -128, 7)
assert math.copysign(1, m.half) == -1 and math.copysign(1, m.cells[0].exact) == -1 and math.isnan(m.cells[1].exact)
assert (m.cells[0].on, m.cells[1].on) == (True, False)
assert k.same(m).big == m.big
c = k.Cell(False, 1.5)
assert k.toggle(c) is True and c.on is True and c.exact == 1.5
assert list(k.back((True, False, False))) == [False, False, True]
assert list(k.next([-2**63, 2**63 - 1])) == [1 - 2**63, -2**63]
class Own:
    x, y, z = 1, 2, 3
for v in (Own(), k.Vec3(1, 2, 3), dict(x=1, y=2, z=3)):
    r = k.scaled(v, 2)
    assert (r.x, r.y, r.z) == (2, 4, 6)
xs, out = f(1, 2), f(0, 0)
r = k.moved(*xs, *out, k.Vec2(10, 20))
assert (r.x, r.y, list(out[0])) == (20, 10, [11, 12])
assert k.plain(*f(3), True) == 3
for bad in (lambda: k.next([1]), lambda: k.scaled({'x': 1, 'y': 2}, 1), lambda: k.grow({'low': [0] * 3, 'high': [0] * 3}, 1)):
    try:
        bad()
    except (ValueError, KeyError, TypeError):
        continue
    raise AssertionError('no error')
`);
    for (const target of ['py', 'wheel']) {
      const dir = path.join(out, target);
      run('build', `--target=${target}`, '--release', '-o', dir);
      const r = spawnSync(python, [path.join(out, 'host.py'), dir], { encoding: 'utf8' });
      assert.equal(r.status, 0, `${target}: ${r.stderr}`);
    }
  },

  'small values: C and C++ read the header, and a bad pointer stops the program'() {
    if (!cc) return 'skipped: no C compiler';
    const { out, run } = program('small', SMALL);
    const lib = JSON.parse(run('build', '--target=cdylib', '--release', '-o', out).stdout.trim().split('\n').at(-1)).out;
    const main = path.join(out, 'main.c');
    fs.writeFileSync(main, `#include "small.h"
#include <assert.h>
#include <math.h>
#include <string.h>
int main(int argc, char **argv) {
  const char *bad = argc > 1 ? argv[1] : "";
  float xs[6] = {1, -2, 3, -4, 5, 6};
  Box3 b;
  Mixed m, n;
  Vec3 v = {1, 2, 3}, w;
  if (!strcmp(bad, "null")) bounds(NULL, xs, 6);
  if (!strcmp(bad, "odd")) bounds((Box3 *)((char *)&b + 1), xs, 3);
  if (!strcmp(bad, "overlap")) bounds((Box3 *)xs, xs, 6);
  if (!strcmp(bad, "in place")) scaled(&v, &v, 2);
  bounds(&b, xs, 6);
  assert(b.low[0] == -4 && b.low[1] == -2 && b.low[2] == 0 && b.high[0] == 1 && b.high[1] == 5 && b.high[2] == 6);
  grow(&b, 1);
  assert(b.low[0] == -5 && b.high[2] == 7);
  memset(&m, 0, sizeof m);
  m.ok = true; m.big = UINT64_MAX; m.half = -0.0f; m.tiny = -128; m.at = SIZE_MAX;
  m.cells[1].on = true; m.cells[1].exact = NAN;
  if (!strcmp(bad, "bool")) memset(&m.cells[0].on, 7, 1);
  same(&n, &m);
  assert(n.ok && n.big == UINT64_MAX && signbit(n.half) && n.tiny == -128 && n.at == SIZE_MAX);
  assert(!n.cells[0].on && n.cells[1].on && isnan(n.cells[1].exact));
  assert(toggle(&n.cells[0]) && n.cells[0].on);
  int64_t pair[2] = {INT64_MIN, INT64_MAX}, after[2];
  next(after, pair);
  assert(after[0] == INT64_MIN + 1 && after[1] == INT64_MIN);
  bool flags[3] = {true, false, false}, turned[3];
  back(turned, flags);
  assert(!turned[0] && !turned[1] && turned[2]);
  scaled(&w, &v, 2);
  assert(w.x == 2 && w.y == 4 && w.z == 6 && plain(xs, 6, true) == 1);
  return 0;
}
`);
    const compile = (...args) => {
      const r = spawnSync(cc, ['-Wall', '-Wextra', '-Werror', ...args], { encoding: 'utf8' });
      assert.equal(r.status, 0, r.stderr);
    };
    const bin = path.join(out, `main${exe}`);
    compile('-std=c99', main, lib, '-o', bin, ...(process.platform === 'win32' ? [] : ['-lm']));
    compile('-x', 'c++', '-fsyntax-only', main);
    const good = spawnSync(bin, { encoding: 'utf8' });
    assert.equal(good.status, 0, good.stderr);
    for (const [bad, says] of [
      ['null', 'the place for the result is null, misaligned or overlaps an argument'],
      ['odd', 'the place for the result is null, misaligned or overlaps an argument'],
      ['overlap', 'the place for the result is null, misaligned or overlaps an argument'],
      ['in place', 'the place for the result is null, misaligned or overlaps an argument'],
      ['bool', 'a bool in `m` is neither 0 nor 1'],
    ]) {
      const r = spawnSync(bin, [bad], { encoding: 'utf8' });
      assert.notEqual(r.status, 0, bad);
      assert.ok(r.stderr.includes(`Schrimp FFI: ${says}`), `${bad}: ${r.stderr}`);
    }
  },

  'small values: words of C and C++ get another name in the header'() {
    if (!cc) return 'skipped: no C compiler';
    const { out, run } = program('words', { 'words.smp': 'mod words;\npub struct union { int: i32, new: [[f64; 2]; 3] }\npub fn double(short: union) union { ret copy(short); }\npub fn none() {}\n' });
    run('build', '--target=cdylib', '-o', out);
    const main = path.join(out, 'main.c');
    fs.writeFileSync(main, '#include "words.h"\nint main(void) { union_ u = { 1, {{0, 1}, {2, 3}, {4, 5}} }; none(); return u.int_ + (int)u.new_[2][1] - 6; }\n');
    for (const lang of ['c', 'c++']) {
      const r = spawnSync(cc, ['-Wall', '-Werror', '-fsyntax-only', '-x', lang, main], { encoding: 'utf8' });
      assert.equal(r.status, 0, r.stderr);
    }
  },

  'small values: a Rust host calls the exports of a module, in edition 2021 and 2024'() {
    const { out, run } = program('small', SMALL);
    run('build', '--target=rust-module', '--extern-c', '-o', out);
    fs.writeFileSync(path.join(out, 'main.rs'), `
      #![deny(warnings)]
      mod small;
      use small::{Box3, Cell, Mixed, Vec3};
      unsafe extern "C" {
        fn bounds(ret: *mut Box3, xs: *const f32, len: usize);
        fn same(ret: *mut Mixed, m: *const Mixed);
        fn grow(b: *mut Box3, by: f32);
        fn back(ret: *mut [bool; 3], xs: *const [bool; 3]);
        fn next(ret: *mut [i64; 2], xs: *const [i64; 2]);
        fn scaled(ret: *mut Vec3, v: *const Vec3, k: f32);
      }
      fn made<T>(f: impl FnOnce(*mut T)) -> T {
        let mut place = std::mem::MaybeUninit::uninit();
        f(place.as_mut_ptr());
        unsafe { place.assume_init() }
      }
      fn main() {
        let xs = [1.0, -2.0, f32::NAN, -4.0, 5.0, 6.0];
        let mut b = made(|p| unsafe { bounds(p, xs.as_ptr(), xs.len()) });
        assert_eq!(b, small::bounds(&xs));
        unsafe { grow(&mut b, 0.5) };
        assert_eq!((b.low, b.high), ([-4.5, -2.5, -0.5], [1.5, 5.5, 6.5]));
        let m = Mixed { ok: true, big: u64::MAX, half: -0.0, cells: [Cell { on: false, exact: -0.0 }, Cell { on: true, exact: f64::NAN }], tiny: -128, at: usize::MAX };
        let n = made(|p| unsafe { same(p, &m) });
        assert!(n.ok && n.big == u64::MAX && n.half.is_sign_negative() && n.tiny == -128 && n.at == usize::MAX);
        assert!(n.cells[0] == m.cells[0] && n.cells[0].exact.is_sign_negative() && n.cells[1].on && n.cells[1].exact.is_nan());
        assert_eq!(made(|p| unsafe { back(p, &[true, false, false]) }), [false, false, true]);
        assert_eq!(made(|p| unsafe { next(p, &[i64::MIN, i64::MAX]) }), [i64::MIN + 1, i64::MIN]);
        assert_eq!(made(|p| unsafe { scaled(p, &Vec3 { x: 1.0, y: 2.0, z: 3.0 }, 2.0) }), Vec3 { x: 2.0, y: 4.0, z: 6.0 });
      }`);
    for (const edition of ['2021', '2024']) {
      const bin = path.join(out, `host${edition}${exe}`);
      rustc(`--edition=${edition}`, '-O', path.join(out, 'main.rs'), '-o', bin);
      const r = spawnSync(bin, { encoding: 'utf8' });
      assert.equal(r.status, 0, r.stderr);
    }
  },

  'small values: two structs with one name, and a type of the runtime beside an own one'() {
    if (!python) return 'skipped: no python';
    const { out, run } = program('twins', {
      'twins.smp': `mod twins;
use shared::{Outer};
pub struct Pair { a: u8, b: Vec3 }
pub fn both(o: Outer, p: Pair) Pair { ret Pair { a: p.a + (o.p.a as u8), b: vec3(o.v.x as f32, p.b.y, p.b.z) }; }
`,
      'shared.smp': 'mod shared;\npub struct Pair { a: u32 }\npub struct Vec3 { x: u64 }\npub struct Outer { p: Pair, v: Vec3 }\n',
    });
    run('build', '--target=py', '-o', out);
    fs.writeFileSync(path.join(out, 'host.py'), `import twins as k
r = k.both(dict(p=dict(a=5), v=dict(x=9)), k.Pair(1, k.Vec3(1, 2, 3)))
assert (r.a, r.b.x, r.b.y, r.b.z) == (6, 9, 2, 3)
`);
    const r = spawnSync(python, [path.join(out, 'host.py')], { encoding: 'utf8' });
    assert.equal(r.status, 0, r.stderr);
  },

  'small values: a program without them has the wrapper it had'() {
    const src = 'mod old;\npub fn first(xs: []f32) f32 { ret xs[0]; }\npub fn no(on: bool) bool { ret !on; }\n';
    const { out, run } = program('old', { 'old.smp': src });
    run('build', '--target=wasm', '-o', out);
    const text = fs.readFileSync(path.join(out, 'old.mjs'), 'utf8');
    assert.ok(text.endsWith(`  const e = instance.exports;
  return {
    memory: e.memory,
    alloc: e.schrimp_alloc,
    free: e.schrimp_free,
    exports: e,
    first: e.first,
    no: e.no,
  };
}
`), text);
    run('build', '--target=py', '-o', out);
    assert.ok(fs.readFileSync(path.join(out, 'old.py'), 'utf8').endsWith(`
_lib.first.argtypes = [ctypes.POINTER(ctypes.c_float), ctypes.c_size_t]
_lib.first.restype = ctypes.c_float
first = _lib.first

_lib.no.argtypes = [ctypes.c_bool]
_lib.no.restype = ctypes.c_bool
no = _lib.no

`));
  },

  'small values: the build says what does not cross, and what to write'() {
    const { out, run } = program('left', {
      'left.smp': `mod left;
pub struct List { at: Vec[f32] }
pub struct Deep { n: u32, lists: [List; 2] }
struct Hidden { a: f32 }
pub struct Two[T] { a: T, b: T }
@linear pub struct Lock { id: u32 }
pub enum Kind { A, B(u32) }
pub fn deep() Deep { ret Deep { n: 1, lists: [List { at: vec_new() }, List { at: vec_new() }] }; }
pub fn hidden(h: Hidden) f32 { ret h.a; }
pub fn two(t: Two[f32]) f32 { ret t.a; }
pub fn lock(id: u32) Lock { ret Lock { id: id }; }
pub fn kind(k: Kind) u32 { ret 1; }
pub fn list(xs: []f32) Vec[f32] { ret copy(xs); }
pub fn part(xs: []f32) []f32 { ret xs[1..]; }
pub fn points(ps: []Vec3) usize { ret ps.len; }
pub fn lanes(v: F32x4) f32 { ret v.lane(0); }
pub fn text(s: str) usize { ret s.len; }
pub fn maybe(x: f32) f32? { ret some(x); }
pub fn any[T: Copy](x: T) T { ret x; }
pub fn bump(mut n: u32) { n += 1; }
pub fn reset(out n: u32) { n = 1; }
pub struct Open { id: u32, ..rest }
pub fn open(o: Open) u32 { ret o.id; }
pub struct Nothing {}
pub fn nothing(n: Nothing) u32 { ret 1; }
pub fn empty(xs: [f32; 0]) u32 { ret 1; }
pub fn failing(x: f32) f32!str { ret ok(x); }
pub fn fine(x: f32) f32 { ret x; }
`,
    });
    const said = run('build', '--target=rust-module', '--extern-c', '-o', out).stderr.trim().split('\n').map((l) => l.trim().replace(/^warning: `pub fn (\w+)` is not exported: /, '$1: '));
    assert.deepEqual(said, [
      'deep: it returns `Deep`; its field `lists.at` has type `Vec[f32]`; a `Vec` does not cross the boundary: use a `[]f32`, for a result a `mut out: []f32` parameter',
      'hidden: parameter `h` has type `Hidden`; only a `pub` struct crosses the boundary, and `Hidden` is not',
      'two: parameter `t` has type `Two[f32]`; `Two` has type parameters, and only a struct without them crosses the boundary',
      'lock: it returns `Lock`; `Lock` is `@linear`, and nothing outside keeps that promise',
      'kind: parameter `k` has type `Kind`; an enum does not cross the boundary: use a number',
      'list: it returns `Vec[f32]`; a `Vec` does not cross the boundary: use a `[]f32`, for a result a `mut out: []f32` parameter',
      'part: it returns `[]f32`; a slice crosses only as a parameter: write into a `mut out: []T`',
      'points: parameter `ps` has type `[]Vec3`; a slice crosses only with numbers or bool in it',
      'lanes: parameter `v` has type `F32x4`; a SIMD vector does not cross the boundary: use `[f32; 4]`',
      'text: parameter `s` has type `str`; text does not cross the boundary: use its bytes, `[]u8`',
      'maybe: it returns `f32?`; an optional value and a result do not cross the boundary: use a struct with a `bool` that says whether there is a value',
      'any: it is generic',
      'bump: parameter `n` has type `u32`; a `mut` or `out` number does not cross the boundary: return the new value',
      'reset: parameter `n` has type `u32`; a `mut` or `out` number does not cross the boundary: return the new value',
      'open: parameter `o` has type `Open`; `Open` is an open record, which does not cross the boundary',
      'nothing: parameter `n` has type `Nothing`; `Nothing` has no fields',
      'empty: parameter `xs` has type `[f32; 0]`; an empty array does not cross the boundary',
      'failing: it returns `f32!str`; an optional value and a result do not cross the boundary: use a struct with a `bool` that says whether there is a value',
    ]);
  },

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

  'rust-module: files, input and output in a host crate, which gives the capabilities'() {
    const { out, src } = program('files', { 'files.smp': `mod files;
pub fn lines_in(cap fs: Fs, path: str) usize!str { ret ok(fs.read_text(path)?.lines().count()); }
pub fn all(cap fs: Fs, cap io: Io, dir: str) str!str {
  fs.make_dir(dir)?;
  let f = dir + "/a.txt";
  fs.write_text(f, "one\\ntwo\\n")?;
  fs.append_bytes(f, [51])?;
  let g = dir + "/b.txt";
  fs.rename(f, g)?;
  io.println(String::from_utf8(fs.read_part(g, 4, 3)?).ok_or("no text")?);
  let first = io.read_line()?.unwrap_or("no line");
  let said = first + " " + lines_in(fs, g)?.to_string() + " " + fs.size(g)?.to_string() + " " + fs.list(dir)?.join(",");
  fs.delete(g)?;
  fs.delete(dir)?;
  ret ok(said);
}
pub fn asked(cap net: Net, url: str) str!str { ret net.get(url); }
pub fn started(cap exec: Exec, program: str, args: []str) str!str { ret exec.run(program, args); }
` });
    const r = runSmp(['build', src, '--target=rust-module', '-o', out]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const host = `
      #![deny(warnings)]
      mod files;
      fn main() {
        let dir = std::env::args().nth(1).unwrap();
        println!("{:?}", files::all(files::Fs, files::Io, &dir));
        println!("{:?}", files::lines_in(files::Fs, &dir));
        println!("{:?}", files::asked(files::Net, &"http://127.0.0.1:1/?key".to_string()));
        println!("{:?}", files::started(files::Exec, &std::env::args().nth(2).unwrap(), &["-p".to_string(), "6 * 7".to_string()]));
      }`;
    fs.writeFileSync(path.join(out, 'main.rs'), host);
    for (const edition of editions()) {
      const bin = path.join(out, `host${edition}${exe}`);
      rustc(`--edition=${edition}`, path.join(out, 'main.rs'), '-o', bin);
      const h = spawnSync(bin, ['work/deep', process.execPath], { encoding: 'utf8', input: 'from outside\r\n', cwd: out });
      assert.deepEqual([h.status, h.stdout], [0, 'two\nOk("from outside 3 9 b.txt")\nErr("no such file or folder: work/deep")\nErr("cannot connect: http://127.0.0.1:1/")\nOk("42\\n")\n'], h.stderr);
    }
    // A page has no such things: an error, not a stop.
    fs.writeFileSync(path.join(out, 'page.rs'), `mod files;
      #[unsafe(no_mangle)] pub extern "C" fn right() -> bool {
        files::asked(files::Net, &"http://a.test/".to_string()) == Err("there is no network here: http://a.test/".to_string()) && files::started(files::Exec, &"a".to_string(), &[]).is_err()
      }`);
    const wasm = path.join(out, 'page.wasm');
    rustc('--edition=2021', '--target=wasm32-unknown-unknown', '--crate-type=cdylib', '-O', path.join(out, 'page.rs'), '-o', wasm);
    assert.equal(new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(wasm)), {}).exports.right(), 1);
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
    assert.deepEqual(warnings.match(/`pub fn \w+` is not exported/g), ['`pub fn repeat` is not exported']);
    fs.writeFileSync(path.join(out, 'lib.rs'), '#![deny(warnings)]\nmod a { include!("kernels.rs"); }\n#[no_mangle] pub extern "C" fn host_fn() -> f64 { a::sum(&[1.0, 2.0]) }\n');
    const wasm = path.join(out, 'host.wasm');
    rustc('--edition=2021', '--target=wasm32-unknown-unknown', '--crate-type=cdylib', '-O', path.join(out, 'lib.rs'), '-o', wasm);
    assert.deepEqual(wasmExports(wasm), ['gain', 'host_fn', 'middle', 'mix_u64', 'peak', 'peak_at', 'sum']);
  },

  async 'wasm: loader from a file, a URL, a Response and bytes'() {
    const { out } = build('wasm', '--target=wasm', '--release');
    const wasm = path.join(out, 'kernels.wasm');
    assert.deepEqual(wasmExports(wasm), ['gain', 'middle', 'mix_u64', 'peak', 'peak_at', 'schrimp_alloc', 'schrimp_free', 'sum']);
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
    assert.equal(r.stdout.trim(), "['gain', 'mix_u64', 'peak', 'peak_at', 'sum']");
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
    // What the other kernels need is not there, nor are the functions that only they call.
    assert.deepEqual(consts(text('gconst_b.wgsl')), ['FIRST: i32 = -3i']);
    assert.doesNotMatch(text('gconst_b.wgsl'), /fn (scaled|lifted)/);
    assert.deepEqual(consts(text('gconst_c.wgsl')), ['UP: vec3<f32> = vec3<f32>(0.0, 1.0, -2.5)']);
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
    const reads = (name) => text.match(new RegExp(`${name}\\.__smp_get_unchecked\\(`, 'g'))?.length ?? 0;
    // The test for `xs[i + 1]` fails for the last round, which has a loop of its own. The rounds before it need no test.
    assert.deepEqual([reads('rgb'), reads('xs')], [3, 1], text);
  },

  'hoist: a loop that must get to every access has one copy'() {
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
    assert.deepEqual(['sum', 'row', 'part', 'told', 'told_by_another'].map(loops), [1, 1, 2, 2, 2], text);
  },

  'hoist: the small loops of a stencil have no tests, and one copy beside the checked one'() {
    const src = path.join(tmp, 'stencil.smp');
    fs.writeFileSync(src, `mod stencil;
pub fn around(img: []f32, w: usize, h: usize, mut out: []f32) {
  for y in 1..(h - 1) { for x in 1..(w - 1) {
    let mut s: f32 = 0.0;
    for dy in 0..3 { for dx in 0..3 { s += img[(y + dy - 1) * w + x + dx - 1]; } }
    out[y * w + x] = s;
  } }
}
`);
    const r = runSmp(['build', src, '--target=rust-module', '-o', path.join(tmp, 'stencil')]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'stencil/stencil.rs'), 'utf8').split('mod smp_user')[1];
    const count = (re) => (text.match(re) ?? []).length;
    assert.deepEqual([count(/for x in /g), count(/for dx in /g), count(/__smp_get_unchecked/g)], [2, 2, 2], text);
    // The one of Rust states the length in the loop, which the vectors then have to work out for nothing.
    assert.doesNotMatch(text, /\.get_unchecked/);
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

  'plain loops come out as vectors: tests/targets/vectors.smp'() {
    const src = path.join(ROOT, 'tests/targets/vectors.smp');
    const wanted = (mark) => [...fs.readFileSync(src, 'utf8').matchAll(/((?:^\/\/~ .*\n)+)pub fn (\w+)/gm)]
      .map(([, notes, name]) => [name, notes.trim().split('\n').map((l) => l.slice(4).split(' ')).filter((l) => (l[0] === 'x86-64') === mark).flat().filter((w) => w !== 'x86-64')])
      .filter(([, ops]) => ops.length);
    const missing = [];
    const look = (list, opsOf) => {
      assert.ok(list.length > 3);
      for (const [name, ops] of list) {
        const has = opsOf(name);
        for (const op of ops) if (!op.split('|').some((o) => has.has(o))) missing.push(`${name}: no ${op}, only ${[...has].join(' ')}`);
      }
    };
    const out = path.join(tmp, 'vectors');
    const wasm = buildWasm(src, out, true);
    assert.ok(wasm.ok, wasm.log);
    const code = simdInstructions(fs.readFileSync(wasm.wasm));
    look(wanted(false), (name) => code.get(name).simd());
    if (process.arch === 'x64') {
      assert.equal(runSmp(['build', src, '--target=rust-module', '-o', out]).status, 0);
      rustc('--edition=2021', '--crate-type=lib', '-O', '-Ccodegen-units=1', '--emit=asm', path.join(out, 'vectors.rs'), '-o', path.join(out, 'vectors.s'));
      const functions = fs.readFileSync(path.join(out, 'vectors.s'), 'utf8').split(/^(?=_[ZR]\w+:)/m);
      look(wanted(true), (name) => {
        const f = functions.find((t) => t.slice(0, t.indexOf(':')).includes(`smp_user${name.length}${name}`));
        assert.ok(f, name);
        return new Set([...f.matchAll(/^\s+([a-z]\w+)/gm)].map((m) => m[1]));
      });
    }
    assert.deepEqual(missing, []);
  },

  'conversions and rounding: the numbers of a loop on this machine are those of Rust'() {
    const { out, run } = program('exact', { 'exact.smp': `mod exact;
${['u8', 'i8', 'u16', 'i16', 'i32'].flatMap((t) => ['f32', 'f64'].map((f) => `pub fn ${f}_${t}(mut out: []${t}, x: []${f}) void { for i in 0..out.len { out[i] = x[i] as ${t}; } }`)).join('\n')}
${['floor', 'ceil', 'trunc', 'round', 'round_ties_even'].flatMap((r) => ['f32', 'f64'].map((f) => `pub fn ${f}_${r}(mut out: []${f}, x: []${f}) void { for i in 0..out.len { out[i] = x[i].${r}(); } }`)).join('\n')}
` });
    run('build', '--target=rust-module', '-o', out);
    fs.writeFileSync(path.join(out, 'main.rs'), `mod exact;
macro_rules! to { ($x:ident $f:ident: $($name:ident $t:ident)*) => { $({ let mut o = vec![0 as $t; $x.len()]; exact::$name(&mut o, &$x); for (a, b) in o.iter().zip(&$x) { assert_eq!(*a, *b as $t, "{} {:?}", stringify!($name), b); } })* } }
macro_rules! whole { ($x:ident $f:ident: $($name:ident $m:ident)*) => { $({ let mut o = vec![0 as $f; $x.len()]; exact::$name(&mut o, &$x); for (a, b) in o.iter().zip(&$x) { let w = b.$m(); assert!(a.to_bits() == w.to_bits() || w.is_nan() && a.is_nan(), "{} {:?}: {:?}", stringify!($name), b, a); } })* } }
fn main() {
    // Bit patterns from all over, and the numbers around each limit and each half.
    let near = |v: f64| (-3i64..4).flat_map(move |k| [v, -v].map(|v| f64::from_bits((v.to_bits() as i64 + k) as u64)));
    let edges: Vec<f64> = [0.5, 1.0, 1.5, 2.5, 127.0, 128.0, 129.0, 255.0, 256.0, 32767.0, 32768.0, 32769.0, 65535.0, 65536.0, 8388607.5, 8388608.0, 16777216.0, 2147483647.0, 2147483648.0, 2147483649.0, 4503599627370495.5, 4503599627370496.0, 9007199254740992.0]
        .into_iter().flat_map(near).chain([0.0, -0.0, f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 5e-324, 1e300]).collect();
    let mut x: Vec<f32> = (0..1 << 19).map(|i: u32| f32::from_bits(i.wrapping_mul(2654435761))).collect();
    for e in &edges { let b = (*e as f32).to_bits(); for k in 0..7 { x.push(f32::from_bits(b.wrapping_add(k).wrapping_sub(3))); } }
    let mut y: Vec<f64> = (0..1u64 << 19).map(|i| f64::from_bits(i.wrapping_mul(0x9E3779B97F4A7C15))).collect();
    y.extend(x.iter().map(|v| *v as f64)); y.extend(edges);
    to!(x f32: f32_u8 u8 f32_i8 i8 f32_u16 u16 f32_i16 i16 f32_i32 i32);
    to!(y f64: f64_u8 u8 f64_i8 i8 f64_u16 u16 f64_i16 i16 f64_i32 i32);
    whole!(x f32: f32_floor floor f32_ceil ceil f32_trunc trunc f32_round round f32_round_ties_even round_ties_even);
    whole!(y f64: f64_floor floor f64_ceil ceil f64_trunc trunc f64_round round f64_round_ties_even round_ties_even);
}
`);
    for (const more of [[], ['-Ctarget-cpu=native']]) {
      rustc('--edition=2021', '-O', ...more, path.join(out, 'main.rs'), '-o', path.join(out, `main${exe}`));
      const r = spawnSync(path.join(out, `main${exe}`), { encoding: 'utf8', timeout: 60000 });
      assert.equal(r.status, 0, r.stderr);
    }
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
    assert.doesNotMatch(module('without'), /__smp_avx2_|is_x86_feature_detected|enable = "avx2"/);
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
    // Only a number that is known may do without `& 31u`: 32 and more is open on some machines.
    for (const want of [
      'h = h ^ (h << 13u);', 'h = h ^ (h >> 17u);', 'h = h | (xs[tid] << (u32(ks[tid]) & 31u));', 'h = h << (u32(ks[tid]) & 31u);',
      'h = h & 255u;', 'h = h % 7u;', 'out[tid] = h << 3u;',
    ]) {
      assert.ok(text.includes(want), `${want}\n${text}`);
    }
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
  if s == least { s = 1; }
  out[tid] = s << 2;
  far[tid] = (n as f32) * 2.0;
}
`);
    const r = runSmp(['build', src, '--target=wgsl', '-o', tmp]);
    assert.equal(r.status, 0, r.stdout + r.stderr);
    const text = fs.readFileSync(path.join(tmp, 'gtypes.wgsl'), 'utf8').replace(/[ ()]/g, '');
    for (const want of [
      'vars=0i;', 'varn=0u;', 'vark:i32=-2i;k<3i;k=k+1i', ',0i,99i;', '*3i;', 'vark_1:u32=0u;k_1<4u;k_1=k_1+1u', 'n=n+k_1*2u;',
      'ifs>-1i{', 's=maxs,7i-1i;', '=s<<2u;', '*2.0f;',
    ]) {
      assert.ok(text.includes(want), `${want}\n${text}`);
    }
    // 2147483648i is no number of WGSL, with or without a minus.
    assert.match(text, /-2147483647i-1i/);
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
    assert.deepEqual(wasmExports(wasm), ['dice', 'gain', 'host_fn', 'noise', 'step', 'wave']);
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
      'k.smp': 'mod k;\nuse shared::{seen};\ntest both { seen(4); inspect(seen(1) + 1, "old"); }\ntest text { inspect("ä\\t\\"", "old"); }\n',
      'shared.smp': '// A longer first line, so that no place is the same in both files.\npub fn seen(x: u32) u32 { inspect(x > 0, "old"); ret x * 2; }\n',
    });
    run('test', '--update');
    assert.match(fs.readFileSync(src, 'utf8'), /^mod k;\nuse shared::\{seen\};\ntest both \{ seen\(4\); inspect\(seen\(1\) \+ 1, "3"\); \}\ntest text \{ inspect\("ä\\t\\"", "ä\\t\\""\); \}\n$/);
    assert.match(fs.readFileSync(path.join(out, 'shared.smp'), 'utf8'), /in both files\.\npub fn seen\(x: u32\) u32 \{ inspect\(x > 0, "true"\); ret x \* 2; \}\n$/);
    assert.match(run('test').stdout, /"passed":2,"failed":0/);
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
