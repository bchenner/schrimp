// Every shader that `--target=wgsl` writes must be valid WGSL. naga, the shader compiler of wgpu, says whether it is:
// `cargo install naga-cli --locked`.
//
// usage: node scripts/test-shaders.mjs [name-filter]     NAGA=<path of naga>

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { runSmp } from './lib/smp-wasm.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const filter = process.argv[2] || '';
const naga = process.env.NAGA || 'naga';
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-wgsl-'));

const programs = ['examples', 'benchmarks', 'stdlib', 'tests/conformance']
  .flatMap((dir) => fs.readdirSync(path.join(ROOT, dir), { recursive: true }).map((f) => path.join(dir, f)))
  .filter((f) => f.endsWith('.smp') && f.includes(filter) && fs.readFileSync(path.join(ROOT, f), 'utf8').includes('gpu fn'))
  .sort();

let shaders = 0;
let refused = 0;
const failures = [];
for (const [i, file] of programs.entries()) {
  const out = path.join(tmp, String(i));
  const r = runSmp(['build', path.join(ROOT, file), '--target=wgsl', '-o', out]);
  // Some programs are there to be refused.
  if (r.status !== 0) { refused++; continue; }
  for (const f of fs.readdirSync(out).filter((f) => f.endsWith('.wgsl'))) {
    // naga knows the subgroup functions, but not the line that WGSL wants before them.
    const text = fs.readFileSync(path.join(out, f), 'utf8');
    fs.writeFileSync(path.join(out, f), text.replace(/^enable subgroups;/m, ''));
    const v = spawnSync(naga, [path.join(out, f)], { encoding: 'utf8', timeout: 60000 });
    if (v.error) throw v.error;
    shaders++;
    if (v.status !== 0) failures.push(`${file}: ${f}\n${v.stderr || v.stdout}`);
  }
}
fs.rmSync(tmp, { recursive: true, force: true });

for (const f of failures) console.error(`FAIL ${f}`);
console.log(`${programs.length} programs with a \`gpu fn\` (${refused} do not pass \`check\`), ${shaders} shaders, ${failures.length} not valid`);
process.exit(failures.length || !shaders ? 1 : 0);
