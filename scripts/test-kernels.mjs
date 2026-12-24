// A `gpu fn` is a shader and a function for the CPU, and both must do the same. This runs them on the same data
// and compares. The shaders run on the Vulkan driver of the machine: lavapipe in CI, which needs no GPU.
//
//   1. Random kernels that are right: `smp check`, naga and rustc must accept them, and both forms must agree.
//   2. The same with one mistake each: if `smp check` accepts it, naga and rustc must as well.
//   3. The kernels of the repo, on random data.
//
// usage: node scripts/test-kernels.mjs [--seed=1] [--programs=10] [--kernels=20] [--inputs=3] [--mistakes=150] [--show=4]
//        GPU=<path of schrimp-gpu>   NAGA=<path of naga>

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { genInput, genKernels, makeMistake } from './lib/smp-kernels.mjs';
import { rng } from './lib/smp-random.mjs';
import { WasmModule, buildWasm, buildWasmModuleHost, findSmp, parseExports, runRustc } from './lib/smp-wasm.mjs';

const opt = (name, other) => Number(process.argv.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? other);
const [seed, programs, perProgram, inputs, mistakes, shown] = [opt('seed', 1), opt('programs', 10), opt('kernels', 20), opt('inputs', 3), opt('mistakes', 150), opt('show', 4)];
const ROOT = path.resolve(import.meta.dirname, '..');
const gpu = process.env.GPU || path.join(ROOT, 'compiler/gpu-runner/target/release/schrimp-gpu');
const naga = process.env.NAGA || 'naga';
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-kernels-'));

// A tool that reads generated text gets a minute and 512 MB.
function tool(exe, args) {
  const [cmd, all] = process.platform === 'win32' ? [exe, args] : ['sh', ['-c', 'ulimit -v 524288 2>/dev/null; exec "$0" "$@"', exe, ...args]];
  const r = spawnSync(cmd, all, { encoding: 'utf8', maxBuffer: 1 << 26, timeout: 60000 });
  if (r.error?.code === 'ETIMEDOUT') r.stderr += '\nstopped after a minute';
  else if (r.error) throw r.error;
  return r;
}
const wgsl = (file, dir) => tool(findSmp(), ['build', file, '--target=wgsl', '-o', dir]);

const failures = [];
const fail = (what, text) => failures.push(`${what}\n${text}`);

// naga knows the subgroup functions, but not the line that WGSL wants before them.
function valid(shader) {
  fs.writeFileSync(`${shader}.naga.wgsl`, fs.readFileSync(shader, 'utf8').replace(/^enable subgroups;/m, ''));
  const v = tool(naga, [`${shader}.naga.wgsl`]);
  return v.status === 0 ? null : v.stderr || v.stdout;
}

// ---- running and comparing ----

const VIEW = { u32: Uint32Array, usize: Uint32Array, bool: Uint32Array, i32: Int32Array, f32: Float32Array };
const lanes = (ty) => Number(/^Vec([234])$/.exec(ty)?.[1] ?? 1);
const scalar = (ty) => (lanes(ty) > 1 ? 'f32' : ty);
// WGSL gives a `Vec3` in memory the room of four numbers.
const room = (ty) => (lanes(ty) === 3 ? 4 : lanes(ty));
const hex = (w) => [...w].map((x) => x.toString(16)).join(' ');

function words(ty, xs) {
  const w = new Uint32Array(VIEW[scalar(ty)].from(xs).buffer);
  return lanes(ty) === 3 ? Array.from({ length: (w.length / 3) * 4 }, (_, i) => (i % 4 < 3 ? w[Math.floor(i / 4) * 3 + (i % 4)] : 0)) : [...w];
}

// The numbers as the shader wants them: a vector starts at a multiple of its room, and the whole is one of 16 bytes.
function uniform(k, values) {
  const out = [];
  k.params.forEach((p, i) => {
    if (p.slice) return;
    while (out.length % room(p.ty)) out.push(0);
    out.push(...words(p.ty, [values[i]].flat()).slice(0, lanes(p.ty)));
  });
  while (out.length % 4) out.push(0);
  return out;
}

function job(k, shader, { values, groups }) {
  const lines = [`shader ${shader}`, `entry ${k.name}`, `groups ${groups.join(' ')}`];
  k.params.forEach((p, i) => { if (p.slice) lines.push(`${p.mut ? 'mut' : 'in'} ${hex(words(p.ty, values[i]))}`); });
  if (k.params.some((p) => !p.slice)) lines.push(`uniform ${hex(uniform(k, values))}`);
  return [...lines, 'end'].join('\n');
}

let adapter = '';
// Runs the jobs in one process and gives the lines of the answer.
function runShaders(dir, jobs) {
  const file = path.join(dir, 'jobs.txt');
  fs.writeFileSync(file, jobs.join('\n') + '\n');
  const r = spawnSync(gpu, ['run', file], { encoding: 'utf8', maxBuffer: 1 << 28, timeout: 300000 });
  if (r.error || r.status !== 0) throw new Error(`the runner of shaders stopped: ${r.error ?? r.status ?? r.signal}\n${r.stderr}`);
  const [first, ...lines] = r.stdout.trimEnd().split('\n');
  adapter = first;
  return lines;
}

// WGSL lets a GPU be off by this much, and more, in the functions that a `loose` slice gets its numbers from.
const near = (a, b) => Math.abs(a - b) <= 4e-3 + 1e-3 * Math.abs(a);

let numbers = 0;
let other = 0;
// Four colours of 8 bits, each rounded from a float whose last digits may differ.
const oneStep = (x, y) => [0, 8, 16, 24].every((by) => Math.abs(((x >>> by) & 255) - ((y >>> by) & 255)) <= 1);

// The first difference between what the shader wrote and what the CPU version did, or null.
function difference(k, line, cpu) {
  if (!line?.startsWith('ok ')) return `the shader did not run: ${line}`;
  if (cpu.trap) return `the CPU version stopped: ${cpu.trap}`;
  const bufs = line.slice(3).split(';');
  let at = 0;
  for (const [i, p] of k.params.filter((p) => p.slice).entries()) {
    const { data, guard } = cpu.slices[i];
    if (!guard) return `the CPU version wrote past the end of \`${p.name}\``;
    if (!p.mut) continue;
    const all = new VIEW[scalar(p.ty)](Uint32Array.from(bufs[at++].split(' '), (w) => parseInt(w, 16)).buffer);
    const got = lanes(p.ty) === 3 ? all.filter((_, j) => j % 4 < 3) : all;
    const same = (x, y) => x === y || (Number.isNaN(x) && Number.isNaN(y)) || (p.loose && near(x, y)) || (p.bytes && oneStep(x, y));
    const j = data.findIndex((x, j) => !same(x, got[j]));
    if (j >= 0) return `${p.name}[${j}] is ${got[j]} in the shader and ${data[j]} on the CPU`;
    numbers += data.length;
    other += data.filter((x) => x !== 0).length;
  }
  return null;
}

// The CPU version, called through `pub fn r_<kernel>`, which takes the lanes of a vector as numbers.
const onCpu = (wasm, k, { values }) => wasm.call(`r_${k.name}`, k.params.flatMap((p, i) => (lanes(p.ty) > 1 && !p.slice ? values[i] : [values[i]])));

/// `pub fn r_<kernel>` for wasm. Its slices of vectors are slices of numbers.
function wrapper({ name, params }) {
  // `gpu fn f(f: u32)` could not be called where `f` is that number.
  const k = { name, params: params.map((p) => ({ ...p, name: `w_${p.name}` })) };
  const L = [...'xyzw'];
  const before = [];
  const after = [];
  const ps = k.params.flatMap((p) => {
    const n = lanes(p.ty);
    if (n > 1 && !p.slice) return L.slice(0, n).map((l) => `${p.name}_${l}: f32`);
    if (n > 1) {
      const from = L.slice(0, n).map((_, j) => `${p.name}[${n} * i + ${j}]`);
      before.push(`let mut ${p.name}_v: Vec[${p.ty}] = vec_new(); for i in 0..${p.name}.len / ${n} { ${p.name}_v.push(vec${n}(${from.join(', ')})); }`);
      if (p.mut) after.push(`for i in 0..${p.name}_v.len() { ${from.map((f, j) => `${f} = ${p.name}_v[i].${L[j]};`).join(' ')} }`);
    }
    return [`${p.mut ? 'mut ' : ''}${p.name}: ${p.slice ? '[]' : ''}${scalar(p.ty)}`];
  });
  const args = k.params.map((p) => {
    const n = lanes(p.ty);
    if (n > 1 && !p.slice) return `vec${n}(${L.slice(0, n).map((l) => `${p.name}_${l}`).join(', ')})`;
    return `${p.mut ? 'mut ' : ''}${p.name}${n > 1 ? '_v' : ''}`;
  });
  return `pub fn r_${k.name}(${ps.join(', ')}) {\n  ${[...before, `${k.name}(${args.join(', ')});`, ...after].join('\n  ')}\n}\n`;
}

// ---- 1. random kernels ----

// The driver chooses the size of a subgroup: lavapipe takes 8 lanes on a CPU with AVX2, and 4 on ARM.
function subgroupSize() {
  const shader = path.join(tmp, 'size.wgsl');
  fs.writeFileSync(shader, `@group(0) @binding(0) var<storage, read_write> size: array<u32>;
@compute @workgroup_size(64) fn main(@builtin(subgroup_size) lanes: u32) { size[0] = lanes; }
`);
  const [line] = runShaders(tmp, [`shader ${shader}\nentry main\ngroups 1 1\nmut 0\nend`]);
  const lanes = parseInt(/^ok (\w+)$/.exec(line)?.[1], 16);
  if (!(lanes >= 4)) throw new Error(`the driver does not tell the size of its subgroups: ${line}`);
  return lanes;
}
const LANES = subgroupSize();

let ran = 0;
for (let p = 0; p < programs; p++) {
  const R = rng(seed + p);
  const name = `kern${seed + p}`;
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir);
  const made = genKernels(R, name, perProgram, LANES);
  const { kernels } = made;
  const text = made.text + kernels.map(wrapper).join('');
  const file = path.join(dir, `${name}.smp`);
  fs.writeFileSync(file, text);
  const at = (what) => `${what} (--seed=${seed + p} --programs=1 --kernels=${perProgram})`;

  const built = wgsl(file, dir);
  if (built.status !== 0) {
    const lines = text.split('\n');
    const where = built.stderr.split('\n').filter((l) => !l.startsWith('{')).slice(0, 40).map((l) => { const m = /\.smp:(\d+):(\d+)/.exec(l); return m ? `${l}\n${lines[m[1] - 1]}` : l; });
    fail(at('`smp check` refuses a right program'), where.join('\n'));
    continue;
  }
  const shader = (k) => path.join(dir, kernels.length > 1 ? `${name}_${k.name}.wgsl` : `${name}.wgsl`);
  for (const k of kernels) {
    const wrong = valid(shader(k));
    if (wrong) fail(at(`naga refuses the shader of ${k.name}`), `${wrong}\n${k.text}`);
  }
  const builds = [['debug', buildWasm(file, path.join(dir, 'debug'), false)], ['module', buildWasmModuleHost(file, path.join(dir, 'module'))]];
  const broken = builds.find(([, b]) => !b.ok);
  if (broken) { fail(at(`rustc refuses the CPU version (${broken[0]})`), broken[1].log.slice(0, 6000)); continue; }
  const data = kernels.flatMap((k) => Array.from({ length: inputs }, () => ({ k, input: genInput(R, k) })));
  const lines = runShaders(dir, data.map(({ k, input }) => job(k, shader(k), input)));
  const sigs = parseExports(text);
  const told = new Set();
  for (const [mode, b] of builds) {
    const wasm = new WasmModule(b.wasm, sigs);
    data.forEach(({ k, input }, i) => {
      const d = difference(k, lines[i], onCpu(wasm, k, input));
      ran++;
      if (d && !told.has(k.name)) {
        told.add(k.name);
        const show = k.params.map((q, j) => `${q.name}=${q.mut ? `${input.values[j].length} elements` : JSON.stringify(input.values[j])}`).join('\n');
        fail(at(`${k.name} [${mode}]: ${d}`), `${k.text}\n${show}`);
      }
    });
  }
}
console.log(`${programs} programs with ${perProgram} random kernels: ${ran} runs, ${numbers} numbers compared, ${other} of them not 0`);

// ---- 2. one mistake each ----

const accepted = [];
for (let i = 0; i < mistakes; i++) {
  const R = rng(1e6 + seed + i);
  const name = `wrong${i}`;
  const dir = path.join(tmp, name);
  const file = path.join(dir, `${name}.smp`);
  fs.mkdirSync(dir);
  const { text, what } = makeMistake(R, genKernels(R, name, 1).text);
  fs.writeFileSync(file, text);
  const built = wgsl(file, dir);
  if (built.status !== 0) {
    if (!/"code":"\w+"/.test(built.stderr)) fail(`the compiler stopped without an error: ${what}`, `${built.signal}\n${built.stderr.slice(0, 1000)}\n${text}`);
    continue;
  }
  const wrong = valid(path.join(dir, `${name}.wgsl`));
  if (wrong) fail(`\`smp check\` accepts what naga refuses: ${what}`, `${wrong}\n${text}`);
  const r = tool(findSmp(), ['build', file, '--target=rust-module', '-o', dir]);
  if (r.status !== 0) fail(`no CPU version: ${what}`, r.stderr);
  accepted.push({ name, what, text });
}
if (accepted.length) {
  const crate = path.join(tmp, 'all.rs');
  fs.writeFileSync(crate, accepted.map(({ name }) => `#[path = "${name}/${name}.rs"] pub mod ${name};\n`).join(''));
  const r = runRustc(['--edition=2021', '--crate-type=lib', '--emit=metadata', '--cap-lints=allow', crate, '-o', path.join(tmp, 'all.rmeta')]);
  for (const { name, what, text } of r.ok ? [] : accepted) {
    const errors = r.log.split(/\n(?=error)/).filter((e) => e.startsWith('error') && e.includes(`${name}/`));
    if (errors.length) fail(`\`smp check\` accepts what rustc refuses: ${what}`, `${errors.slice(0, 3).join('\n')}\n${text}`);
  }
  if (!r.ok && !failures.some((f) => f.includes('rustc refuses'))) fail('rustc refuses the CPU versions', r.log.slice(0, 4000));
}
console.log(`${mistakes} kernels with a mistake: \`smp check\` accepts ${accepted.length}, and so do naga and rustc`);

// ---- 3. the kernels of the repo ----

const notes = { compared: [], stopped: [], left: [] };
const files = ['examples', 'benchmarks', 'stdlib', 'tests/conformance']
  .flatMap((dir) => fs.readdirSync(path.join(ROOT, dir), { recursive: true }).map((f) => path.join(dir, f)))
  .filter((f) => f.endsWith('.smp') && fs.readFileSync(path.join(ROOT, f), 'utf8').includes('gpu fn'))
  .sort();
for (const [i, f] of files.entries()) {
  const R = rng(seed + i);
  const dir = path.join(tmp, `repo${i}`);
  fs.mkdirSync(dir);
  // The files next to it may be its imports.
  for (const g of fs.readdirSync(path.dirname(path.join(ROOT, f))).filter((g) => g.endsWith('.smp'))) fs.copyFileSync(path.join(ROOT, path.dirname(f), g), path.join(dir, g));
  const stem = path.basename(f, '.smp');
  const file = path.join(dir, `${stem}.smp`);
  const src = fs.readFileSync(file, 'utf8');
  if (wgsl(file, dir).status !== 0) continue;
  const kernels = [];
  for (const m of src.matchAll(/(?:@workgroup\((\d+)(?:,\s*(\d+))?\)[^{}]*?)?\bgpu fn (\w+)\s*\(([^)]*)\)/g)) {
    const params = m[4].split(',').map((s) => /^\s*(?:(mut|move)\s+)?(\w+)\s*:\s*(\[\])?\s*(f32|i32|u32|usize|bool|Vec[234])\s*$/.exec(s));
    const body = src.slice(m.index, src.indexOf('\n}', m.index));
    if (params.includes(null) || /\b(plane_\w+|tile_mma|ptx_inline)\(/.test(body)) { notes.left.push(m[3]); continue; }
    const size = [Number(m[1] ?? 64), ...(m[2] ? [Number(m[2])] : [])];
    kernels.push({ name: m[3], size, params: params.map((p) => ({ name: p[2], slice: !!p[3], mut: p[1] === 'mut', ty: p[4], loose: scalar(p[4]) === 'f32', bytes: p[4] === 'u32' && /\b255\.0\b/.test(body) })) });
  }
  if (!kernels.length) continue;
  const text = src + '\n' + kernels.map(wrapper).join('');
  fs.writeFileSync(file, text);
  const b = buildWasm(file, path.join(dir, 'wasm'), false);
  if (!b.ok) { fail(`${f}: no CPU version`, b.log.slice(0, 4000)); continue; }
  const wasm = new WasmModule(b.wasm, parseExports(text));
  const jobs = [];
  for (const k of kernels) {
    // The data that a kernel wants is not written anywhere: a few kinds are tried, until the CPU version does not stop.
    const tries = [[640, 64, 8], [64, 64, 8], [640, 64, 2 ** 32], [64, 64, 1]].map(([reads, writes, below]) => {
      const number = (ty) => (scalar(ty) === 'f32' ? R.int(1000) / 1000 : below > 8 ? R.int(2 ** 31) * 2 + R.int(2) : R.int(below));
      const values = k.params.map((p) => {
        if (p.slice) return Array.from({ length: (p.mut ? writes : reads) * lanes(p.ty) }, () => (p.mut ? 0 : number(p.ty)));
        if (/width|height|_w$|_h$|^[wh]$/.test(p.name)) return 8;
        return lanes(p.ty) > 1 ? Array.from({ length: lanes(p.ty) }, () => number(p.ty)) : p.ty === 'f32' ? number(p.ty) : 1 + R.int(4);
      });
      const grid = k.size.length === 2 && k.params.some((p) => p.name === 'height') ? [8, 8] : [writes, 1];
      return { values, groups: grid.map((n, j) => Math.ceil(n / (k.size[j] ?? 1))) };
    });
    const good = tries.map((input) => ({ k, input, cpu: onCpu(wasm, k, input) })).filter((t) => !t.cpu.trap);
    if (good.length) notes.compared.push(k.name); else notes.stopped.push(k.name);
    jobs.push(...good);
  }
  if (!jobs.length) continue;
  const many = fs.readdirSync(dir).filter((g) => g.endsWith('.wgsl')).length > 1;
  const lines = runShaders(dir, jobs.map(({ k, input }) => job(k, path.join(dir, many ? `${stem}_${k.name}.wgsl` : `${stem}.wgsl`), input)));
  jobs.forEach(({ k, cpu }, j) => {
    const d = difference(k, lines[j], cpu);
    if (d) fail(`${f}: ${k.name}: ${d}`, '');
  });
}
console.log(`kernels of the repo: ${notes.compared.length} do the same in both forms`);
console.log(`  stopped on all data: ${notes.stopped.join(' ') || 'none'}\n  left out (textures, subgroups, tensor cores): ${notes.left.join(' ') || 'none'}`);

fs.rmSync(tmp, { recursive: true, force: true });
for (const f of failures.slice(0, shown)) console.error(`FAIL ${f}\n`);
for (const f of failures.slice(shown)) console.error(`FAIL ${f.split('\n', 1)[0]}`);
console.log(`${adapter}, subgroups of ${LANES}: ${failures.length} failures`);
process.exit(failures.length || !numbers ? 1 : 0);
