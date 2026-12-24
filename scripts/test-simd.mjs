// Every operation of the SIMD types gives the same bits in all builds: wasm --release (SIMD128
// instructions), wasm debug (scalar bodies), native (SSE2 on x86-64, NEON on ARM), native with --native-cpu
// (SSE4.1 and FMA where the CPU has them), native x86-64 with `@target(avx2)` on every function and native
// x86-64 with the scalar bodies. Then the code section of the
// release .wasm must hold the instruction expected for each operation.
//
// Inputs are all pairs of edge values (NaN, infinities, denormals, -0.0, integer extremes) and random bits.
//
// usage: node scripts/test-simd.mjs [--seed=N] [--filter=name]     needs python 3 for the native builds

import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { runSmp } from './lib/smp-wasm.mjs';
import { simdInstructions } from './lib/wasm-simd-ops.mjs';

const opt = (name, dflt) => process.argv.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? dflt;
const seed = Number(opt('seed', 1));
const filter = opt('filter', '');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-simd-'));

const LANES = { F32x4: ['f32', 4], F64x2: ['f64', 2], I32x4: ['i32', 4], U32x4: ['u32', 4], I16x8: ['i16', 8], U8x16: ['u8', 16] };
const SIZE = { f32: 4, f64: 8, i32: 4, u32: 4, i16: 2, u8: 1 };

// --- the operations: name, vector inputs, output (a vector or a number per vector), code, instruction ---
// `a|b` accepts either instruction; '' expects none in particular.
const ops = [];
const op = (name, ins, out, expr, wasm = '') => ops.push({ name, ins, out, expr, wasm: wasm.split(' ').filter(Boolean) });
const one = { F32x4: '1.0', F64x2: '1.0', I32x4: '1', U32x4: '1', I16x8: '1', U8x16: '1' };
const zero = { F32x4: '0.0', F64x2: '0.0', I32x4: '0', U32x4: '0', I16x8: '0', U8x16: '0' };
for (const v of Object.keys(LANES)) {
  const [lane, n] = LANES[v];
  const w = v === 'U32x4' ? 'i32x4' : v === 'U8x16' ? 'i8x16' : v.toLowerCase();
  const isF = v[0] === 'F';
  const sign = isF ? '' : v[0] === 'U' ? '_u' : '_s';
  const id = v.toLowerCase();
  const both = [v, v];
  op(`${id}_copy`, [v], v, 'a', 'v128.load|memory.copy v128.store|memory.copy');
  op(`${id}_splat`, [v], v, `${v}::splat(a.lane(1))`, `${w}.splat|i8x16.shuffle|v128.load32_splat|v128.load64_splat|v128.load16_splat|v128.load8_splat`);
  op(`${id}_with_lane`, both, v, `a.with_lane(1, b.lane(0))`, `${v[0] === 'F' ? w.replace('f', 'i') : w}.replace_lane|${w}.replace_lane|i8x16.shuffle`);
  for (const f of ['add', 'sub', ...(v === 'U8x16' ? [] : ['mul'])]) op(`${id}_${f}`, both, v, `a.${f}(b)`, `${w}.${f}`);
  const cmp = (f, alt) => op(`${id}_${f}`, both, v, `a.${f}(b).select(${v}::splat(${one[v]}), ${v}::splat(${zero[v]}))`, alt.map((x) => `${w}.${x}`).join('|'));
  cmp('eq', ['eq', 'ne']); cmp('ne', ['ne', 'eq']);
  const order = ['lt', 'le', 'gt', 'ge'].map((x) => x + sign);
  for (const f of ['lt', 'le', 'gt', 'ge']) {
    const [strict, loose] = f[0] === 'l' ? ['lt', 'gt'] : ['gt', 'lt'];
    cmp(f, isF ? (f[1] === 't' ? [strict, loose] : ['le', 'ge']) : [...order, 'max_u', 'min_u', 'eq']);
  }
  op(`${id}_min`, both, v, 'a.min(b)', isF ? `${w}.pmin` : `${w}.min${sign}`);
  op(`${id}_max`, both, v, 'a.max(b)', isF ? `${w}.pmax` : `${w}.max${sign}`);
  op(`${id}_select`, [v, v, v], v, 'a.lt(b).select(b, c)', 'v128.bitselect');
  op(`${id}_hsum`, [v], v === 'I16x8' ? 'i32' : v === 'U8x16' ? 'u32' : lane, 'a.hsum()',
    { I16x8: 'i32x4.dot_i16x8_s|i32x4.extadd_pairwise_i16x8_s', U8x16: 'i16x8.extadd_pairwise_i8x16_u i32x4.extadd_pairwise_i16x8_u' }[v] ?? `i8x16.shuffle ${w}.add`);
  op(`${id}_hmin`, [v], lane, 'a.hmin()', `i8x16.shuffle ${isF ? `${w}.pmin` : `${w}.min${sign}`}`);
  op(`${id}_hmax`, [v], lane, 'a.hmax()', `i8x16.shuffle ${isF ? `${w}.pmax` : `${w}.max${sign}|${w}.min${sign}`}`);
  const m = { F32x4: 'i32x4', F64x2: 'i64x2' }[v] ?? w;
  op(`${id}_bitmask`, both, 'u32', 'a.lt(b).bitmask()', `${m}.bitmask`);
  op(`${id}_count`, both, 'u32', 'a.lt(b).count()', `${m}.bitmask`);
  op(`${id}_any`, both, 'u32', 'if a.lt(b).any() { 1 } else { 0 }', 'v128.any_true');
  op(`${id}_all`, both, 'u32', 'if a.lt(b).all() { 1 } else { 0 }', `${m}.all_true`);
  for (const [f, x] of [['and', 'v128.and|v128.andnot|v128.bitselect'], ['or', 'v128.or'], ['xor', 'v128.xor'], ['not', 'v128.not|v128.andnot|v128.bitselect|v128.xor']]) {
    op(`${id}_mask_${f}`, both, v, `a.lt(b).${f}(${f === 'not' ? '' : 'a.eq(b)'}).select(a, b)`, 'v128.bitselect');
    if (!isF) op(`${id}_${f}`, both, v, f === 'not' ? 'a.not()' : `a.${f}(b)`, x);
  }
  const rev = Array.from({ length: n }, (_, i) => n - 1 - i);
  const mix = Array.from({ length: n }, (_, i) => (i % 2 ? n + i - 1 : i));
  const wide = Array.from({ length: n }, (_, i) => (i * 7 + n - 1) % (2 * n));
  op(`${id}_swizzle`, [v], v, `a.swizzle(${rev})`, 'i8x16.shuffle');
  op(`${id}_shuffle`, both, v, `a.shuffle(b, ${mix})`, 'i8x16.shuffle|v128.bitselect');
  op(`${id}_shuffle2`, both, v, `a.shuffle(b, ${wide})`, 'i8x16.shuffle');
  if (isF) {
    op(`${id}_div`, both, v, 'a.div(b)', `${w}.div`);
    op(`${id}_sqrt`, [v], v, 'a.sqrt()', `${w}.sqrt`);
    op(`${id}_sqrt_lane`, [v], lane, 'a.sqrt().lane(1)', `${w}.sqrt`);
    op(`${id}_clamp`, [v, v, v], v, 'a.clamp(b, c)', `${w}.pmin ${w}.pmax`);
    op(`${id}_flush`, [v], v, 'a.flush()', `${w}.abs`);
    for (const f of ['sin', 'cos', 'tan', 'exp', 'exp2', 'ln', 'log2']) op(`${id}_${f}`, [v], v, `a.${f}()`, `${w}.mul`);
    op(`${id}_sin_cos`, [v], v, 'a.sin_cos().sin.sub(a.sin_cos().cos)', `${w}.mul`);
    for (const [f, x] of [['floor', 'floor'], ['ceil', 'ceil'], ['trunc', 'trunc'], ['round_even', 'nearest']]) op(`${id}_${f}`, [v], v, `a.${f}()`, `${w}.${x}`);
  }
  if (v !== 'U32x4' && v !== 'U8x16') for (const f of ['neg', 'abs']) op(`${id}_${f}`, [v], v, `a.${f}()`, `${w}.${f}`);
  if (!isF && v !== 'U8x16') {
    op(`${id}_shl`, [v], v, 'a.shl(k)', `${w}.shl`);
    op(`${id}_shr`, [v], v, 'a.shr(k)', `${w}.shr${sign}`);
    op(`${id}_shr_const`, [v], v, 'a.shr(3)', `${w}.shr${sign}`);
  }
  if (v === 'I16x8' || v === 'U8x16') for (const f of ['sat_add', 'sat_sub']) op(`${id}_${f}`, both, v, `a.${f}(b)`, `${w}.${f.slice(4)}_sat${sign}`);
}
for (const v of ['F32x4', 'I32x4', 'U32x4']) {
  op(`${v.toLowerCase()}_pack`, [v, v], v, 'a.pack(a.lt(b))', 'i8x16.swizzle');
  for (const at of ['I32x4', 'U32x4']) op(`${v.toLowerCase()}_gather_${at.toLowerCase()}`, [at, v], v, `${v}::gather(xb, a.and(${at}::splat(8191)))`, 'i32x4.extract_lane');
}
for (const f of ['pow', 'atan2']) op(`f32x4_${f}`, ['F32x4', 'F32x4'], 'F32x4', `a.${f}(b)`, 'f32x4.div|f64x2.div');
for (const f of ['asin', 'acos']) op(`f32x4_${f}`, ['F32x4'], 'F32x4', `a.${f}()`, 'f32x4.sqrt');
op('f32x4_to_u32', ['F32x4'], 'U32x4', 'a.to_u32()', 'i32x4.trunc_sat_f32x4_u');
op('u32x4_to_f32', ['U32x4'], 'F32x4', 'a.to_f32()', 'f32x4.convert_i32x4_u');
op('f64x2_to_i32', ['F64x2'], 'I32x4', 'a.to_i32()', 'i32x4.trunc_sat_f64x2_s_zero');
op('i32x4_to_f64_lo', ['I32x4'], 'F64x2', 'a.to_f64_lo()', 'f64x2.convert_low_i32x4_s');
op('i32x4_to_f64_hi', ['I32x4'], 'F64x2', 'a.to_f64_hi()', 'f64x2.convert_low_i32x4_s');
op('f32x4_fma', ['F32x4', 'F32x4', 'F32x4'], 'F32x4', 'a.fma(b, c)', 'f64x2.promote_low_f32x4 f64x2.mul f64x2.add');
op('f32x4_to_i32', ['F32x4'], 'I32x4', 'a.to_i32()', 'i32x4.trunc_sat_f32x4_s');
op('f32x4_to_bits', ['F32x4'], 'U32x4', 'a.to_bits()', 'f32x4.ne|f32x4.eq');
op('f32x4_from_bits', ['U32x4'], 'F32x4', 'F32x4::from_bits(a)');
op('f32x4_widen_lo', ['F32x4'], 'F64x2', 'a.widen_lo()', 'f64x2.promote_low_f32x4');
op('f32x4_widen_hi', ['F32x4'], 'F64x2', 'a.widen_hi()', 'f64x2.promote_low_f32x4');
op('f32x4_narrow', ['F64x2', 'F64x2'], 'F32x4', 'F32x4::narrow(a, b)', 'f32x4.demote_f64x2_zero');
op('i32x4_to_f32', ['I32x4'], 'F32x4', 'a.to_f32()', 'f32x4.convert_i32x4_s');
op('i32x4_to_u32', ['I32x4'], 'U32x4', 'a.to_u32()');
op('u32x4_to_i32', ['U32x4'], 'I32x4', 'a.to_i32()');
op('u32x4_rotate_left', ['U32x4'], 'U32x4', 'a.rotate_left(k)', 'i32x4.shl i32x4.shr_u');
op('u32x4_to_bytes', ['U32x4'], 'U8x16', 'a.to_bytes()');
op('u32x4_from_bytes', ['U8x16'], 'U32x4', 'U32x4::from_bytes(a)');
op('i16x8_ushr', ['I16x8'], 'I16x8', 'a.ushr(k)', 'i16x8.shr_u');
op('i16x8_dot', ['I16x8', 'I16x8'], 'I32x4', 'a.dot(b)', 'i32x4.dot_i16x8_s');
op('i16x8_widen_lo', ['I16x8'], 'I32x4', 'a.widen_lo()', 'i32x4.extend_low_i16x8_s|v128.load16x4_s');
op('i16x8_widen_hi', ['I16x8'], 'I32x4', 'a.widen_hi()', 'i32x4.extend_high_i16x8_s|v128.load16x4_s');
op('i16x8_narrow', ['I32x4', 'I32x4'], 'I16x8', 'I16x8::narrow(a, b)', 'i16x8.narrow_i32x4_s');
op('u8x16_avg', ['U8x16', 'U8x16'], 'U8x16', 'a.avg(b)', 'i8x16.avgr_u');
op('u8x16_widen_lo', ['U8x16'], 'I16x8', 'a.widen_lo()', 'i16x8.extend_low_i8x16_u|v128.load8x8_u');
op('u8x16_widen_hi', ['U8x16'], 'I16x8', 'a.widen_hi()', 'i16x8.extend_high_i8x16_u|v128.load8x8_u');
op('u8x16_narrow', ['I16x8', 'I16x8'], 'U8x16', 'U8x16::narrow(a, b)', 'i8x16.narrow_i16x8_u');

const picked = ops.filter((o) => o.name.includes(filter));
const width = (o) => (o.ins[0] === 'I16x8' ? 16 : 32);
let src = 'mod simd_ops;\n// Traps, and does nothing else: tells the code of a panic from the code of an operation.\npub fn only_trap(xs: []f32, i: usize) f32 { ret F32x4::splat(xs[i]).lane(i); }\n';
src += 'pub fn shift_by_constant(x: u32, y: i64) i64 { ret shr_i64(y, 63) ^ ((shr_u32(x, 8) ^ shl_u32(x, 3)) as i64); }\n';
src += 'pub fn shift_by_amount(x: u32, k: u32) u32 { ret shl_u32(x, k); }\n';
for (const o of picked) {
  const vs = ['a', 'b', 'c'].slice(0, o.ins.length);
  const isVec = !!LANES[o.out];
  const outLane = isVec ? LANES[o.out][0] : o.out;
  src += `pub fn ${o.name}(${vs.map((v, i) => `x${v}: []${LANES[o.ins[i]][0]}, `).join('')}k: u32, mut out: []${outLane}) u32 {\n`;
  src += `  for i in 0..(xa.len / ${LANES[o.ins[0]][1]}) {\n`;
  vs.forEach((v, i) => { src += `    let ${v} = ${o.ins[i]}::load(x${v}, i * ${LANES[o.ins[i]][1]});\n`; });
  src += isVec ? `    let r = ${o.expr};\n    r.store(mut out, i * ${LANES[o.out][1]});\n` : `    out[i] = ${o.expr};\n`;
  src += '  }\n  ret 0;\n}\n';
}
const smp = path.join(tmp, 'simd_ops.smp');
fs.writeFileSync(smp, src);
const withAvx2 = path.join(tmp, 'avx2/simd_ops.smp');
fs.mkdirSync(path.dirname(withAvx2));
fs.writeFileSync(withAvx2, src.replaceAll('pub fn ', '@target(avx2) pub fn '));

// --- inputs: edge values against each other first, then random bits ---
let state = BigInt(seed) * 0x9e3779b97f4a7c15n;
const rand = () => { state = BigInt.asUintN(64, state + 0x9e3779b97f4a7c15n); let z = state; z = BigInt.asUintN(64, (z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n); z = BigInt.asUintN(64, (z ^ (z >> 27n)) * 0x94d049bb133111ebn); return z ^ (z >> 31n); };
const EDGES = {
  f32: [0x00000000, 0x80000000, 0x3f800000, 0xbf800000, 0x3f000000, 0xbf000000, 0x3effffff, 0x40200000, 0xc0200000, 0x00000001, 0x80000001, 0x007fffff, 0x00800000, 0x7f7fffff, 0xff7fffff,
    0x7f800000, 0xff800000, 0x7fc00000, 0xffc00000, 0x7f800001, 0xffbfffff, 0x7fffffff, 0x4b000000, 0x4affffff, 0xcb000001, 0x4f000000, 0xcf000000, 0xcf000001, 0x4effffff, 0x33800000, 0x3f800001].map(BigInt),
  f64: [0n, 1n << 63n, 0x3ff0000000000000n, 0xbff0000000000000n, 0x3fe0000000000000n, 0xbfe0000000000000n, 0x3fdfffffffffffffn, 0x4004000000000000n, 1n, 0x800fffffffffffffn, 0x0010000000000000n, 0x7fefffffffffffffn, 0xffefffffffffffffn,
    0x7ff0000000000000n, 0xfff0000000000000n, 0x7ff8000000000000n, 0xfff8000000000000n, 0x7ff0000000000001n, 0x4330000000000000n, 0x432fffffffffffffn, 0xc330000000000001n, 0x47efffffe0000000n, 0x47efffffefffffffn, 0x47effffff0000000n, 0x36a0000000000000n, 0x3690000000000000n, 0x3690000000000001n],
  i32: [0n, 1n, 0xffffffffn, 0x7fffffffn, 0x80000000n, 0x80000001n, 2n, 0xfffffffen, 0xffffn, 0x10000n, 0x7fffn, 0x8000n, 0xffff8000n, 0xffff7fffn, 0x1000001n, 0x7fffff80n],
  i16: [0n, 1n, 0xffffn, 0x7fffn, 0x8000n, 0x8001n, 2n, 0xfffen, 0xffn, 0x100n, 0xff00n, 127n, 128n],
  u8: [0n, 1n, 255n, 254n, 127n, 128n, 129n, 2n, 100n],
};
EDGES.u32 = EDGES.i32;
const BYTES = 32 * 1024;
function input(lane, which) {
  const size = SIZE[lane];
  const n = BYTES / size;
  const edges = EDGES[lane];
  const buf = new DataView(new ArrayBuffer(BYTES));
  const bits = BigInt(size * 8);
  for (let i = 0; i < n; i++) {
    const e = [i, Math.floor(i / edges.length), Math.floor(i / 3) + 5][which];
    let v = i < edges.length * edges.length || rand() % 4n === 0n ? edges[(i < edges.length * edges.length ? e : Number(rand() % 1024n)) % edges.length] : BigInt.asUintN(Number(bits), rand());
    // Random floats of a similar size: random exponents alone would seldom let two operands interact.
    if (lane === 'f32' && rand() % 2n) v = (v & 0x807fffffn) | ((120n + rand() % 16n) << 23n);
    if (lane === 'f64' && rand() % 2n) v = (v & 0x800fffffffffffffn) | ((1016n + rand() % 16n) << 52n);
    if (size === 8) buf.setBigUint64(i * 8, v, true); else if (size === 4) buf.setUint32(i * 4, Number(v), true); else if (size === 2) buf.setUint16(i * 2, Number(v), true); else buf.setUint8(i, Number(v));
  }
  return new Uint8Array(buf.buffer);
}

// One memory image for all builds. Every slice starts one element off a 16-byte boundary.
const image = [];
let end = 0;
const place = (size, bytes) => { end = Math.ceil(end / 16) * 16 + size; const at = end; end += bytes; return at; };
const inputs = {};
for (const lane of Object.keys(SIZE)) inputs[lane] = [0, 1, 2].map((w) => { const at = place(SIZE[lane], BYTES); image.push([at, input(lane, w)]); return at; });
const calls = [];
for (const o of picked) {
  const inLane = LANES[o.ins[0]];
  const vectors = BYTES / 16;
  const outLane = LANES[o.out]?.[0] ?? o.out;
  const outLen = vectors * (LANES[o.out]?.[1] ?? 1);
  const used = {};
  const args = o.ins.map((v) => { const l = LANES[v][0]; used[l] = (used[l] ?? -1) + 1; return [inputs[l][used[l]], BYTES / SIZE[l]]; });
  const amounts = o.expr.includes('(k)') ? [0, 1, 7, width(o) - 1] : [0];
  for (const k of amounts) {
    const out = place(SIZE[outLane], outLen * SIZE[outLane]);
    calls.push({ o, args, k, out, outLen, outLane, inLane });
  }
}
const memory = new Uint8Array(end + 64);
for (const [at, bytes] of image) memory.set(bytes, at);

// --- the builds ---
function must(r, what) { if (r.status !== 0) { console.error(`${what} failed\n${r.stdout}\n${r.stderr}`); process.exit(1); } }
function build(dir, ...args) { return buildFile(smp, dir, ...args); }
function buildFile(file, dir, ...args) { const out = path.join(tmp, dir); must(runSmp(['build', file, '-o', out, ...args]), args.join(' ')); return out; }
function runWasm(file) {
  const e = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(file)), {}).exports;
  const base = Math.ceil(e.schrimp_alloc(memory.length + 16) / 16) * 16;
  new Uint8Array(e.memory.buffer).set(memory, base);
  for (const c of calls) e[c.o.name](...c.args.flatMap(([at, n]) => [base + at, n]), c.k, base + c.out, c.outLen);
  return new Uint8Array(e.memory.buffer).slice(base, base + memory.length);
}
const python = ['python3', 'python'].find((p) => spawnSync(p, ['--version']).status === 0);
const DRIVER = `
import ctypes, json, sys
lib = ctypes.CDLL(sys.argv[1]); job = json.load(open(sys.argv[2])); data = open(sys.argv[3], 'rb').read()
raw = ctypes.create_string_buffer(len(data) + 16)
base = (ctypes.addressof(raw) + 15) // 16 * 16
ctypes.memmove(base, data, len(data))
for name, args, k, out, n in job:
    f = getattr(lib, name); f.restype = ctypes.c_uint32
    a = [x for at, m in args for x in (ctypes.c_void_p(base + at), ctypes.c_size_t(m))]
    f(*a, ctypes.c_uint32(k), ctypes.c_void_p(base + out), ctypes.c_size_t(n))
open(sys.argv[4], 'wb').write(ctypes.string_at(base, len(data)))
`;
function runNative(dir) {
  const lib = fs.readdirSync(dir).find((f) => /\.(dll|so|dylib)$/.test(f));
  const [driver, job, data, out] = ['driver.py', 'job.json', 'data.bin', 'out.bin'].map((f) => path.join(dir, f));
  fs.writeFileSync(driver, DRIVER);
  fs.writeFileSync(job, JSON.stringify(calls.map((c) => [c.o.name, c.args, c.k, c.out, c.outLen])));
  fs.writeFileSync(data, memory);
  must(spawnSync(python, [driver, path.join(dir, lib), job, data, out], { encoding: 'utf8' }), `native run of ${dir}`);
  return new Uint8Array(fs.readFileSync(out));
}
// The scalar bodies, built natively: the generated Rust without the target feature that selects SSE2.
function buildScalar(from) {
  const dir = path.join(tmp, 'native-scalar');
  fs.mkdirSync(dir);
  const text = fs.readFileSync(path.join(from, fs.readdirSync(from).find((f) => f.endsWith('.rs'))), 'utf8').replaceAll('target_feature = "sse2"', 'target_feature = "no-such-feature"');
  fs.writeFileSync(path.join(dir, 'scalar.rs'), text);
  const gnu = path.join(os.homedir(), '.rustup/toolchains/stable-x86_64-pc-windows-gnu/bin/rustc.exe');
  const rustc = process.platform === 'win32' && fs.existsSync(gnu) ? gnu : 'rustc';
  const lib = path.join(dir, process.platform === 'win32' ? 'scalar.dll' : 'libscalar.so');
  must(spawnSync(rustc, ['--edition=2024', '--crate-type=cdylib', '-O', path.join(dir, 'scalar.rs'), '-o', lib], { encoding: 'utf8' }), 'rustc on the scalar bodies');
  return dir;
}

const wasmDir = build('wasm', '--target=wasm', '--release');
const wasm = path.join(wasmDir, 'simd_ops.wasm');
const results = { 'wasm --release': runWasm(wasm), 'wasm debug': runWasm(path.join(build('wasm-debug', '--target=wasm'), 'simd_ops.wasm')) };
if (python) {
  const native = build('native', '--target=cdylib', '--release');
  results[`native ${process.arch}`] = runNative(native);
  results['native --native-cpu'] = runNative(build('native-cpu', '--target=cdylib', '--release', '--native-cpu'));
  // Not on ARM, where only NEON is used: LLVM makes `a >= c || b >= c` one `fmaxnm` and one comparison there, and that is
  // false for a signaling NaN beside a large number.
  if (process.arch === 'x64') results['native scalar'] = runNative(buildScalar(native));
  if (process.arch === 'x64') results['native @target(avx2)'] = runNative(buildFile(withAvx2, 'native-avx2', '--target=cdylib', '--release'));
} else console.log('no python 3: only the wasm builds are compared');

// --- compare ---
const failures = [];
const hex = (bytes, at, size) => `0x${[...bytes.subarray(at, at + size)].reverse().map((b) => b.toString(16).padStart(2, '0')).join('')}`;
const [[refName, ref], ...others] = Object.entries(results);
let compared = 0;
for (const c of calls) {
  const size = SIZE[c.outLane];
  for (const [name, got] of others) {
    compared += c.outLen;
    for (let i = 0; i < c.outLen * size; i++) {
      if (got[c.out + i] === ref[c.out + i]) continue;
      const lane = Math.floor(i / size);
      const vec = Math.floor(lane / (LANES[c.o.out]?.[1] ?? 1));
      const ins = c.args.map(([at], j) => { const [l, n] = LANES[c.o.ins[j]]; return `[${Array.from({ length: n }, (_, x) => hex(memory, at + (vec * n + x) * SIZE[l], SIZE[l]))}]`; });
      failures.push(`${c.o.name} k=${c.k} output ${lane}: ${refName} ${hex(ref, c.out + lane * size, size)}, ${name} ${hex(got, c.out + lane * size, size)}\n    inputs ${ins.join(' ')}`);
      break;
    }
  }
}

// --- instructions ---
const code = simdInstructions(fs.readFileSync(wasm));
const panics = new Set(code.get('only_trap').fns);
let instructions = 0;
for (const o of picked) {
  const has = code.get(o.name).simd(panics);
  for (const want of o.wasm) {
    instructions++;
    if (!want.split('|').some((w) => has.has(w))) failures.push(`${o.name}: no ${want} in the wasm code, only ${[...has].join(' ')}`);
  }
}
if (!code.get('shift_by_constant').straight) failures.push('a shift by a constant amount should leave no test in the code');
if (code.get('shift_by_amount').straight) failures.push('a shift by a variable amount should test it');
const debugOps = [...simdInstructions(fs.readFileSync(path.join(tmp, 'wasm-debug', 'simd_ops.wasm'))).values()].flatMap((f) => [...f.simd()]).filter((o) => o !== 'memory.copy');
if (debugOps.length) failures.push(`the debug build should hold no SIMD instructions, it has ${[...new Set(debugOps)].join(' ')}`);

// The same on every system, so that two runs can be compared.
const digest = crypto.createHash('sha256').update(ref).digest('hex').slice(0, 32);
if (!process.argv.includes('--keep')) fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 }); else console.log(tmp);
for (const f of failures) console.error(`FAIL ${f}`);
console.log(JSON.stringify({ ok: failures.length === 0, operations: picked.length, builds: Object.keys(results), lanes_compared: compared, instructions_checked: instructions, digest, failed: failures.length }));
process.exit(failures.length ? 1 : 0);
