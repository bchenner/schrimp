// How far the math functions on vectors are from the right result, and what they give at the edges.
//   f32 lanes: every 101st of all 2^32 numbers against Math in f64 (--step=1: all of them), random pairs for two arguments
//   f64 lanes: random numbers against integers of 256 bits and more, with pi and ln 2 computed here
// The limits are the ones in SPEC.md. The bits of a fixed set of results are part of this file, so every system and every
// later version has to give the same ones; scripts/test-simd.mjs shows that native code agrees with this wasm.
//
// usage: node scripts/test-math.mjs [--step=101] [--samples=8000] [--seed=1] [--only=f32_sin]

import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { runSmp } from './lib/smp-wasm.mjs';

const opt = (name, dflt) => process.argv.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? dflt;
const [step, samples, seed, only] = [Number(opt('step', 101)), Number(opt('samples', 8000)), Number(opt('seed', 1)), opt('only', '')];

// The largest error in units in the last place.
const LIMITS = {
  f32_sin: 1.6, f32_cos: 1.6, f32_tan: 3.7, f32_exp: 1.0, f32_exp2: 1.1, f32_ln: 0.9, f32_log2: 1.4, f32_asin: 2.4, f32_acos: 1.2,
  f32_atan2: 1.7, f32_pow: 0.51,
  f64_sin: 0.9, f64_cos: 0.9, f64_tan: 2.2, f64_exp: 1.0, f64_exp2: 1.1, f64_ln: 0.9, f64_log2: 0.9,
};
const BITS = 'b73cc0aef652367038d16aa6df6714c1';

const fns = Object.keys(LIMITS);
const two = (f) => f === 'f32_atan2' || f === 'f32_pow';
let src = 'mod math_fns;\n';
for (const f of fns) {
  const [t, name] = f.split('_');
  const [v, n] = t === 'f32' ? ['F32x4', 4] : ['F64x2', 2];
  const call = (x, y) => `${x}.${name}(${two(f) ? y : ''})`;
  const head = (n) => `pub fn ${n}(x: []${t}, ${two(f) ? `y: []${t}, ` : ''}mut out: []${t}) u32 {\n`;
  src += `${head(f)}  for i in 0..(x.len / ${n}) { ${call(`${v}::load(x, i * ${n})`, `${v}::load(y, i * ${n})`)}.store(mut out, i * ${n}); }\n  ret 0;\n}\n`;
  src += `${head(`${f}_alone`)}  for i in 0..x.len { out[i] = ${call(`${v}::splat(x[i])`, `${v}::splat(y[i])`)}.lane(0); }\n  ret 0;\n}\n`;
}
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-math-'));
fs.writeFileSync(path.join(tmp, 'math_fns.smp'), src);
const built = runSmp(['build', path.join(tmp, 'math_fns.smp'), '--target=wasm', '--release', '-o', tmp]);
if (built.status !== 0) { console.error(built.stdout, built.stderr); process.exit(1); }
const wasm = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(path.join(tmp, 'math_fns.wasm'))), {}).exports;
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });

const CHUNK = 1 << 15;
const at = [0, 1, 2].map(() => Math.ceil(wasm.schrimp_alloc(CHUNK * 8 + 16) / 16) * 16);
/** The results for the numbers in `x` (and `y`), at most CHUNK of them and a multiple of 4. */
function run(name, x, y) {
  if (x.length % 4 || x.length > CHUNK) throw new Error(`${x.length} numbers`);
  const View = x.constructor;
  new View(wasm.memory.buffer, at[0], x.length).set(x);
  if (y) new View(wasm.memory.buffer, at[1], y.length).set(y);
  wasm[name](at[0], x.length, ...(y ? [at[1], y.length] : []), at[2], x.length);
  return new View(wasm.memory.buffer, at[2], x.length).slice();
}

const failures = [];
const fail = (msg) => { if (failures.length < 40) failures.push(msg); };
const report = {};
const note = (f, e, x) => { const r = report[f] ??= { ulp: 0, at: null }; if (e > r.ulp || Number.isNaN(e)) { r.ulp = e; r.at = x; } };
let state = BigInt(seed) * 0x9e3779b97f4a7c15n;
const rand64 = () => { state = BigInt.asUintN(64, state + 0x9e3779b97f4a7c15n); let z = state; z = BigInt.asUintN(64, (z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n); z = BigInt.asUintN(64, (z ^ (z >> 27n)) * 0x94d049bb133111ebn); return z ^ (z >> 31n); };
const rand = () => Number(rand64() >> 11n) / 2 ** 53;
const between = (lo, hi) => lo + (hi - lo) * rand();

// --- f32 against f64 ---
const REF32 = {
  sin: Math.sin, cos: Math.cos, tan: Math.tan, exp: Math.exp, exp2: (x) => 2 ** x, ln: Math.log, log2: Math.log2, asin: Math.asin, acos: Math.acos,
  atan2: Math.atan2,
  // C and Rust: 1 to any power and anything to the power 0 is 1, also for NaN.
  pow: (x, y) => (x === 1 || y === 0 || (x === -1 && Math.abs(y) === Infinity) ? 1 : x ** y),
};
const f64 = new Float64Array(1);
const words = new Uint32Array(f64.buffer);
const POWERS = Float64Array.from({ length: 2048 }, (_, e) => 2 ** (Math.min(Math.max(e - 1023, -126), 127) - 23));
/** The distance to the right result, or NaN for the wrong zero, infinity or NaN. `want` rounded to f32 has no error. */
function off32(got, want) {
  const near = Math.fround(want);
  if (Object.is(got, near)) return 0;
  if (!Number.isFinite(want) || !Number.isFinite(got) || (got === 0 && near === 0)) return NaN;
  f64[0] = want;
  return Math.abs(got - want) / POWERS[(words[1] >>> 20) & 2047];
}
function check32(f, x, y) {
  const ref = REF32[f.slice(4)];
  const got = run(f, x, y);
  for (let i = 0; i < x.length; i++) {
    const e = off32(got[i], y ? ref(x[i], y[i]) : ref(x[i]));
    if (e > report[f].ulp || e !== e) {
      note(f, e, y ? [x[i], y[i]] : x[i]);
      if (!(e <= LIMITS[f])) fail(`${f}(${x[i]}${y ? `, ${y[i]}` : ''}) is ${got[i]}, not ${Math.fround(y ? ref(x[i], y[i]) : ref(x[i]))}: ${e} ulp`);
    }
  }
}
const bits32 = new Uint32Array(CHUNK);
const floats32 = new Float32Array(bits32.buffer);
const EDGES32 = [0, 1, 0.5, 2, 3, 2.5, 1e-45, 1.1754943508222875e-38, 1.401298464324817e-45 * 5, 1e30, 3.4028234663852886e38, Infinity, NaN, 16777216, 16777215, 134217728, 134217720,
  88.72283, 88.72284, 87.33655, 103.97208, 103.97209, 104, 127, 128, 149, 150, 151, 0.70710677, 0.7071068, 1.0000001, 0.99999994, 1.5707964, 0.7853982].flatMap((x) => [x, -x]);

// --- f64 against integers: a number is v * 2^-s ---
const abs = (v) => (v < 0n ? -v : v);
const bitsOf = (v) => { const h = v.toString(16); return (h.length - 1) * 4 + parseInt(h[0], 16).toString(2).length; };
const LONG = 1500n;
function arcOf(n, sign) { // atan(1/n), or atanh(1/n) without a change of sign
  let [term, sum, k] = [(1n << LONG) / n, 0n, 0n];
  while (term) { sum += (sign && k % 2n ? -term : term) / (2n * k + 1n); term /= n * n; k++; }
  return sum;
}
const PI = 16n * arcOf(5n, true) - 4n * arcOf(239n, true);
const LN2 = 2n * arcOf(3n, false);
function parts(x) { // x = m * 2^e
  f64[0] = x;
  const e = (words[1] >>> 20) & 2047;
  const m = (BigInt((words[1] & 0xfffff) + (e ? 0x100000 : 0)) << 32n) | BigInt(words[0]);
  return [x < 0 ? -m : m, Math.max(e, 1) - 1075];
}
const shl = (v, k) => (k >= 0n ? v << k : v >> -k);
const scaled = (x, s) => { const [m, e] = parts(x); return shl(m, BigInt(e) + s); };
function sinCos(x) {
  const s = x === 0 ? 256n : 256n + BigInt(Math.max(0, 1075 - parts(x)[1] - 1022 - 52));
  const turn = PI >> 1n; // at LONG bits
  const long = scaled(x, LONG);
  const q = (2n * long + turn) / (2n * turn);
  const r = (long - q * turn) >> (LONG - s);
  const r2 = (r * r) >> s;
  const series = (first, k) => { let [term, sum] = [first, first]; while (term && abs(term) !== 1n) { term = -((term * r2) >> s) / (k * (k + 1n)); sum += term; k += 2n; } return sum; };
  const [sin, cos] = [series(r, 2n), series(1n << s, 1n)];
  const at = q % 4n;
  return { s, sin: [sin, cos, -sin, -cos][at], cos: [cos, -sin, -cos, sin][at] };
}
function power(y) { // e^y for y at 256 bits
  const s = 256n;
  const ln2 = LN2 >> (LONG - s);
  const n = (2n * y + ln2) >> 1n;
  const k = n >= 0n ? n / ln2 : -((-n + ln2 - 1n) / ln2);
  const r = y - k * ln2;
  let [term, sum, i] = [1n << s, 1n << s, 1n];
  while (term && term !== -1n) { term = ((term * r) >> s) / i; sum += term; i++; }
  return [sum, s - k];
}
function logOf(x) { // ln x at 256 bits
  const s = 256n;
  let [m, e] = parts(x);
  const top = bitsOf(m) - 1;
  let k = e + top;
  let f = shl(m, s - BigInt(top)); // from 1 to 2
  if (f * f > 2n << (2n * s)) { f >>= 1n; k++; }
  const one = 1n << s;
  const z = ((f - one) << s) / (f + one);
  const z2 = (z * z) >> s;
  let [term, sum, i] = [z, 0n, 1n];
  while (term && term !== -1n) { sum += term / i; term = (term * z2) >> s; i += 2n; }
  return 2n * sum + BigInt(k) * (LN2 >> (LONG - s));
}
const REF64 = {
  sin: (x) => { const t = sinCos(Math.abs(x)); return [x < 0 ? -t.sin : t.sin, t.s]; },
  cos: (x) => { const t = sinCos(Math.abs(x)); return [t.cos, t.s]; },
  tan: (x) => { const t = sinCos(Math.abs(x)); const v = (t.sin << t.s) / t.cos; return [x < 0 ? -v : v, t.s]; },
  exp: (x) => power(scaled(x, 256n)),
  exp2: (x) => power((scaled(x, 256n) * (LN2 >> (LONG - 256n))) >> 256n),
  ln: (x) => [logOf(x), 256n],
  log2: (x) => [(logOf(x) << 256n) / (LN2 >> (LONG - 256n)), 256n],
};
const Q = 60;
/** |got - v * 2^-s| in units in the last place of an f64. */
function off64(got, v, s) {
  if (Number.isNaN(got)) return NaN;
  const last = v === 0n ? -1074 : Math.max(bitsOf(abs(v)) - 1 - Number(s) - 52, -1074);
  // An infinite result is right from half a place above the largest number on.
  if (!Number.isFinite(got)) return last >= 971 && abs(v) >> (971n + s) >= (1n << 53n) - 1n ? 0 : Infinity;
  const [m, e] = parts(got);
  return Number(abs(shl(m, BigInt(e - last + Q)) - shl(v, BigInt(Q - last) - s))) / 2 ** Q;
}
const LOG = (lo, hi) => () => Math.exp(between(Math.log(lo), Math.log(hi)));
const NEAR_TURN = () => { // the f64 next to a multiple of pi/2
  const n = BigInt(Math.floor(2 ** between(0, 50)));
  return Number((n * (PI >> 1n)) >> (LONG - 60n)) / 2 ** 60 * (1 + Math.floor(between(-1, 2)) * 2 ** -52);
};
const turns = [() => between(-4, 4), () => between(0, 2 ** 20), LOG(1e-300, 1e6), LOG(2 ** 20, 1.7e308), NEAR_TURN];
const logs = [LOG(1e-307, 1.7e308), () => between(0.5, 2), () => 1 + between(-1e-3, 1e-3), () => between(0, 1e-307)];
const RANGES64 = {
  sin: turns, cos: turns, tan: turns, ln: logs, log2: logs,
  exp: [() => between(-708, 709.7), () => between(-1, 1), () => between(-745.2, -708), LOG(1e-20, 1)],
  exp2: [() => between(-1022, 1023.99), () => between(-1, 1), () => between(-1075, -1022), LOG(1e-20, 1)],
};
/** What the edges give in f64, where Math is exact. */
const EDGES64 = [
  ['sin', 0, 0], ['sin', -0, -0], ['sin', 5e-324, 5e-324], ['sin', -5e-324, -5e-324], ['sin', Infinity, NaN], ['sin', -Infinity, NaN], ['sin', NaN, NaN],
  ['cos', 0, 1], ['cos', -0, 1], ['cos', 5e-324, 1], ['cos', Infinity, NaN], ['cos', NaN, NaN],
  ['tan', 0, 0], ['tan', -0, -0], ['tan', 5e-324, 5e-324], ['tan', -Infinity, NaN], ['tan', NaN, NaN],
  ['exp', 0, 1], ['exp', -0, 1], ['exp', 5e-324, 1], ['exp', -Infinity, 0], ['exp', Infinity, Infinity], ['exp', NaN, NaN], ['exp', 709.79, Infinity], ['exp', 1e300, Infinity],
  ['exp', -745.2, 0], ['exp', -1e300, 0],
  ['exp2', 0, 1], ['exp2', -0, 1], ['exp2', 1023, 2 ** 1023], ['exp2', 1024, Infinity], ['exp2', -1022, 2 ** -1022], ['exp2', -1074, 5e-324], ['exp2', -1076, 0], ['exp2', -Infinity, 0],
  ['exp2', Infinity, Infinity], ['exp2', NaN, NaN],
  ...['ln', 'log2'].flatMap((f) => [[f, 1, 0], [f, 0, -Infinity], [f, -0, -Infinity], [f, Infinity, Infinity], [f, -Infinity, NaN], [f, NaN, NaN], [f, -1, NaN], [f, -5e-324, NaN]]),
  ['log2', 5e-324, -1074], ['log2', 2 ** 1023, 1023], ['log2', 0.125, -3],
];

const hash = crypto.createHash('sha256');
for (const f of fns.filter((f) => f.includes(only))) {
  const [t, name] = f.split('_');
  report[f] = { ulp: 0, at: null };
  if (t === 'f32') {
    if (two(f)) {
      const pairs = EDGES32.flatMap((x) => EDGES32.map((y) => [x, y]));
      check32(f, Float32Array.from(pairs, (p) => p[0]), Float32Array.from(pairs, (p) => p[1]));
      const any = (n) => { for (let i = 0; i < n; i++) bits32[i] = Number(rand64() >> 32n); return floats32.slice(0, n); };
      const like = name === 'pow'
        ? [[LOG(1e-5, 1e5), () => between(-12, 12)], [() => between(0.99, 1.01), () => between(-9000, 9000)], [() => -Math.floor(between(1, 99)), () => Math.floor(between(-20, 20))]]
        : [[() => between(-1, 1), () => between(-1, 1)], [LOG(1e-3, 1e3), () => between(-9, 9)]];
      for (let k = Math.ceil(6464 / step); k > 0; k--) {
        check32(f, any(CHUNK), any(CHUNK));
        for (const [x, y] of like) check32(f, Float32Array.from({ length: CHUNK / 8 }, x), Float32Array.from({ length: CHUNK / 8 }, y));
      }
    } else {
      check32(f, Float32Array.from(EDGES32));
      for (let b = 0; b < 2 ** 32; b += CHUNK * step) {
        for (let i = 0; i < CHUNK; i++) bits32[i] = b + i * step < 2 ** 32 ? b + i * step : 0;
        check32(f, floats32);
      }
    }
  } else {
    for (const [, x, want] of EDGES64.filter((e) => e[0] === name)) {
      const [got] = run(f, Float64Array.of(x, 0.5, x, 0.5));
      if (!Object.is(got, want)) fail(`${f}(${x}) is ${got}, not ${want}`);
    }
    for (const next of RANGES64[name]) {
      const x = Float64Array.from({ length: samples }, next);
      const got = run(f, x);
      x.forEach((x, i) => {
        const [v, s] = REF64[name](x);
        const e = off64(got[i], v, s);
        if (!(e <= report[f].ulp)) note(f, e, x);
        if (!(e <= LIMITS[f])) fail(`${f}(${x}) is ${got[i]}: ${e} ulp off`);
      });
    }
  }

  // A lane gives the same whatever stands next to it, and all of this gives the bits of BITS.
  const View = t === 'f32' ? Float32Array : Float64Array;
  const fixed = (k) => View.from({ length: 4096 }, (_, i) => {
    const u = Math.imul(i + 1, k) >>> 0;
    if (i % 2) return (u / 2 ** 32 - 0.5) * 2 ** (i % 24);
    if (t === 'f32') { bits32[0] = u; return floats32[0]; }
    words[1] = u; words[0] = Math.imul(u, 0x2545f491) >>> 0;
    return f64[0];
  });
  const [x, y] = [fixed(0x9e3779b1), two(f) ? fixed(0x85ebca77) : undefined];
  const [together, alone] = [run(f, x, y), run(`${f}_alone`, x, y)].map((r) => Buffer.from(r.buffer));
  if (!together.equals(alone)) fail(`${f}: a lane depends on its neighbours`);
  hash.update(together);
}
const bits = hash.digest('hex').slice(0, 32);
if (!only && bits !== BITS) fail(`the bits of the results are ${bits}, not ${BITS}`);

for (const [f, r] of Object.entries(report)) console.log(`${f.padEnd(10)} ${r.ulp.toFixed(3)} ulp at ${r.at} (limit ${LIMITS[f]})`);
for (const f of failures) console.error(`FAIL ${f}`);
console.log(JSON.stringify({ ok: failures.length === 0, step, bits, failed: failures.length }));
process.exit(failures.length ? 1 : 0);
