// Times each kernel of tests/targets/avx2.smp built with its `@target(avx2)` against the same one without, as two Rust
// modules in one native program (benchmarks/target_host.rs). Runs are interleaved, each number is the best of --runs.
// That both give the same results is tested by scripts/test-targets.mjs.
//
// usage: node scripts/bench-target.mjs [--runs=40]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { runRustc, runSmp } from './lib/smp-wasm.mjs';

const runs = Math.max(25, Number(process.argv.find((a) => a.startsWith('--runs='))?.slice(7) ?? 40));
const root = path.resolve(import.meta.dirname, '..');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-target-'));
const fail = (text) => { console.error(text); process.exit(1); };
const rustc = (...args) => { const r = runRustc(['--edition=2021', '-O', ...args]); if (!r.ok) fail(r.log); };

const text = fs.readFileSync(path.join(root, 'tests/targets/avx2.smp'), 'utf8');
for (const [name, src] of [['with', text], ['without', text.replaceAll('@target(avx2) ', '')]]) {
  fs.writeFileSync(path.join(tmp, `${name}.smp`), src);
  const r = runSmp(['build', path.join(tmp, `${name}.smp`), '--target=rust-module', '-o', tmp]);
  if (r.status !== 0) fail(r.stdout + r.stderr);
}
fs.copyFileSync(path.join(root, 'benchmarks/target_host.rs'), path.join(tmp, 'main.rs'));
const host = path.join(tmp, 'host.exe');
rustc(path.join(tmp, 'main.rs'), '-o', host);
const r = spawnSync(host, [String(runs)], { encoding: 'utf8' });
if (r.status !== 0) fail(r.stdout + r.stderr);
const { avx2, rows } = JSON.parse(r.stdout);

/** Bytes of machine code of a module, from the sections of the object file, if `size` is there to read them. */
function codeSize(name) {
  const [lib, obj] = [`${name}_lib.rs`, `${name}.o`].map((f) => path.join(tmp, f));
  fs.writeFileSync(lib, `pub mod ${name};\n`);
  rustc('--crate-type=lib', '-Ccodegen-units=1', '--emit=obj', lib, '-o', obj);
  const s = spawnSync('size', ['-A', obj], { encoding: 'utf8' });
  return s.status === 0 ? [...s.stdout.matchAll(/^\.text\S*\s+(\d+)/gm)].reduce((n, m) => n + Number(m[1]), 0) : null;
}
const sizes = ['with', 'without'].map(codeSize);
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });

const ns = (x) => (x < 100 ? x.toFixed(1) : x.toFixed(0));
console.log(`\n${os.cpus()[0]?.model}, AVX2: ${avx2}. Best of ${runs} interleaved runs, nanoseconds per call\n`);
console.log('| kernel | one call | without | `@target(avx2)` | gain |');
console.log('| :--- | :--- | ---: | ---: | ---: |');
for (const [name, size, a, b] of rows) console.log(`| ${name} | ${size} | ${ns(b)} | ${ns(a)} | ${(b / a).toFixed(2)}x |`);
if (sizes.every(Boolean)) console.log(`\nMachine code of the module: ${sizes[1]} bytes without, ${sizes[0]} with.`);
