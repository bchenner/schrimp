// A `gpu fn` is a shader and a function for the CPU. Both must do the same: this runs random kernels and the
// kernels of the repo in both forms, on the same data. The shader runs on the Vulkan driver of the machine
// (lavapipe in CI, which needs no GPU). What `smp check` accepts must also be right for naga and rustc.
//
// usage: node scripts/test-kernels.mjs [--seed=1] [--programs=10] [--kernels=20] [--inputs=3] [--show=4] [--keep=<dir>]
//        GPU=<path of schrimp-gpu>   NAGA=<path of naga>

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { genInput, genKernels } from './lib/smp-kernels.mjs';
import { rng } from './lib/smp-random.mjs';
import { WasmModule, buildWasm, buildWasmModuleHost, findSmp, parseExports } from './lib/smp-wasm.mjs';

const opt = (name, other) => process.argv.find((a) => a.startsWith(`--${name}=`))?.slice(name.length + 3) ?? other;
const [seed, programs, perProgram, inputs, shown] = [['seed', 1], ['programs', 10], ['kernels', 20], ['inputs', 3], ['show', 4]].map(([n, d]) => Number(opt(n, d)));
const ROOT = path.resolve(import.meta.dirname, '..');
const gpu = process.env.GPU || path.join(ROOT, 'compiler/gpu-runner/target/release/schrimp-gpu');
const naga = process.env.NAGA || 'naga';
const tmp = opt('keep') ? path.resolve(opt('keep')) : fs.mkdtempSync(path.join(os.tmpdir(), 'smp-kernels-'));

// A tool that reads generated text gets a minute and 512 MB.
function tool(exe, args) {
  const [cmd, all] = process.platform === 'win32' ? [exe, args] : ['sh', ['-c', 'ulimit -v 524288 2>/dev/null; exec "$0" "$@"', exe, ...args]];
  const r = spawnSync(cmd, all, { encoding: 'utf8', maxBuffer: 1 << 26, timeout: 60000 });
  if (r.error) throw r.error;
  return r;
}

const failures = [];
const fail = (what, text) => failures.push(`${what}\n${text}`);
const VIEW = { u32: Uint32Array, usize: Uint32Array, bool: Uint32Array, i32: Int32Array, f32: Float32Array };
const words = (ty, xs) => new Uint32Array(VIEW[ty].from(xs).buffer);
const hex = (w) => [...w].map((x) => x.toString(16)).join(' ');

// The numbers as the shader wants them: `Vec3` starts at a multiple of 16 bytes, and the whole is one as well.
function uniform(k, values) {
  const out = [];
  k.params.forEach((p, i) => {
    if (p.slice) return;
    if (p.ty === 'Vec3') while (out.length % 4) out.push(0);
    out.push(...words(p.ty === 'Vec3' ? 'f32' : p.ty, [values[i]].flat()));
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

// Runs the jobs in one process and gives the lines of the answer.
function runShaders(dir, jobs) {
  const file = path.join(dir, 'jobs.txt');
  fs.writeFileSync(file, jobs.join('\n') + '\n');
  const r = spawnSync(gpu, ['run', file], { encoding: 'utf8', maxBuffer: 1 << 28, timeout: 300000 });
  if (r.error || r.status !== 0) throw new Error(`the runner of shaders stopped: ${r.error ?? r.status ?? r.signal}\n${r.stderr}`);
  const [adapter, ...lines] = r.stdout.trimEnd().split('\n');
  return { adapter, lines };
}

// WGSL lets a GPU be off by this much, and more, in the functions that a `loose` slice gets its numbers from.
const near = (a, b) => Math.abs(a - b) <= 4e-3 + 1e-3 * Math.abs(a) || (Number.isNaN(a) && Number.isNaN(b));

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
    const got = new VIEW[p.ty](Uint32Array.from(bufs[at++].split(' '), (w) => parseInt(w, 16)).buffer);
    const j = data.findIndex((x, j) => !(p.loose ? near(x, got[j]) : x === got[j] || (Number.isNaN(x) && Number.isNaN(got[j]))));
    if (j >= 0) return `${p.name}[${j}] is ${got[j]} in the shader and ${data[j]} on the CPU`;
  }
  return null;
}

let ran = 0;
let adapter = '';
for (let p = 0; p < programs; p++) {
  const R = rng(seed + p);
  const name = `kern${seed + p}`;
  const dir = path.join(tmp, name);
  fs.mkdirSync(dir, { recursive: true });
  const { kernels, text } = genKernels(R, name, perProgram);
  const file = path.join(dir, `${name}.smp`);
  fs.writeFileSync(file, text);
  const at = (what) => `${what} (--seed=${seed + p} --programs=1 --kernels=${perProgram})`;

  const wgsl = tool(findSmp(), ['build', file, '--target=wgsl', '-o', dir]);
  if (wgsl.status !== 0) {
    const lines = text.split('\n');
    const where = wgsl.stderr.split('\n').slice(0, 40).map((l) => { const m = /\.smp:(\d+):(\d+)/.exec(l); return m ? `${l}\n${lines[m[1] - 1]}` : l; });
    fail(at('`smp check` refuses a right program'), where.join('\n'));
    continue;
  }
  const shader = (k) => path.join(dir, kernels.length > 1 ? `${name}_${k.name}.wgsl` : `${name}.wgsl`);
  for (const k of kernels) {
    const v = tool(naga, [shader(k)]);
    if (v.status !== 0) fail(at(`naga refuses the shader of ${k.name}`), `${v.stderr || v.stdout}\n${k.text}`);
  }

  const builds = [['debug', buildWasm(file, path.join(dir, 'debug'), false)], ['module', buildWasmModuleHost(file, path.join(dir, 'module'))]];
  const broken = builds.find(([, b]) => !b.ok);
  if (broken) { fail(at(`rustc refuses the CPU version (${broken[0]})`), broken[1].log.slice(0, 6000)); continue; }
  const data = kernels.flatMap((k) => Array.from({ length: inputs }, () => ({ k, input: genInput(R, k) })));
  const gpuRun = runShaders(dir, data.map(({ k, input }) => job(k, shader(k), input)));
  adapter = gpuRun.adapter;
  const sigs = parseExports(text);
  const told = new Set();
  for (const [mode, b] of builds) {
    const wasm = new WasmModule(b.wasm, sigs);
    data.forEach(({ k, input }, i) => {
      const cpu = wasm.call(`r_${k.name}`, k.params.flatMap((q, j) => (q.ty === 'Vec3' ? input.values[j] : [input.values[j]])));
      const d = difference(k, gpuRun.lines[i], cpu);
      ran++;
      if (d && !told.has(k.name)) {
        told.add(k.name);
        const show = k.params.map((q, j) => `${q.name}=${q.mut ? `${input.values[j].length} elements` : JSON.stringify(input.values[j])}`).join('\n');
        fail(at(`${k.name} [${mode}]: ${d}`), `${k.text}\n${show}`);
      }
    });
  }
}
if (!opt('keep')) fs.rmSync(tmp, { recursive: true, force: true });

for (const f of failures.slice(0, shown)) console.error(`FAIL ${f}\n`);
for (const f of failures.slice(shown)) console.error(`FAIL ${f.split('\n', 1)[0]}`);
console.log(`${adapter}: ${programs} programs with ${perProgram} random kernels, ${ran} runs compared, ${failures.length} failures`);
process.exit(failures.length || !ran ? 1 : 0);
