// Language conformance tests: every `//= call(args) -> expected` line in tests/conformance/*.smp
// and in the `main.smp` of a folder there, a program of several files,
// must hold in debug, in --release and as a --target=rust-module inside another crate, with the
// same slice contents afterwards. Contents after a trap are checked in debug only: an optimized
// build may miss writes that came before it.
//
//   //= sum([1, 2, 3]) -> 6          returns 6
//   //= get([1, 2, 3], 9) -> trap    traps in both modes
//   //= fill([0, 0], 5) -> void; xs=[5, 5]   also checks a `mut` slice after the call
//   //= bounds([1, 2]) -> { low: 1, high: 2 }   a struct; an array is [1, 2, 3]
//   //= grow({ low: 1, high: 2 }) -> void; b={ low: 0, high: 3 }   a `mut` struct after the call
//   //! reject CODE                  `smp check` must fail with this diagnostic code
//   //! reject CODE x2               ... that many times
//   //! reject CODE at shared.smp:3  ... in this file and line
//
// usage: node scripts/test-conformance.mjs [name-filter]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { WasmModule, buildWasm, buildWasmModuleHost, normalize, parseExports, runSmp, sameValue, show, showOutcome } from './lib/smp-wasm.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const DIR = path.join(ROOT, 'tests/conformance');
const filter = process.argv[2] || '';
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-conf-'));
const evalArgs = (s) => new Function(`return [${s}]`)();

let passed = 0;
const failures = [];
const check = (ok, msg) => { if (ok) passed++; else failures.push(msg); };

const programs = fs.readdirSync(DIR, { withFileTypes: true }).map((e) => (e.isDirectory() ? `${e.name}/main.smp` : e.name));
for (const file of programs.filter((f) => f.endsWith('.smp') && f.includes(filter)).sort()) {
  const full = path.join(DIR, file);
  const src = fs.readFileSync(full, 'utf8');

  const rejects = [...src.matchAll(/^\/\/!\s*reject\s+(\w+)(?:\s+x(\d+))?(?:\s+at\s+(\S+):(\d+))?/gm)];
  if (rejects.length) {
    const r = runSmp(['check', full, '--json']);
    let found = [];
    try { found = JSON.parse(r.stdout).diagnostics; } catch { /* reported below */ }
    const place = (d) => `${path.relative(path.dirname(full), d.file).replaceAll('\\', '/')}:${d.line}`;
    const codes = found.map((d) => `${d.code} at ${place(d)}`);
    for (const m of rejects) {
      const n = found.filter((d) => d.code === m[1] && (!m[3] || place(d) === `${m[3]}:${m[4]}`)).length;
      const want = m[2] ? Number(m[2]) : null;
      check(r.status !== 0 && (want === null ? n > 0 : n === want),
        `${file}: expected check to report ${m[0].slice(3).trim()}, got [${codes.join(', ')}] (exit ${r.status})`);
    }
    continue;
  }

  const sigs = parseExports(src);
  const calls = [...src.matchAll(/^\/\/=\s*(\w+)\((.*)\)\s*->\s*([^;\n]+)(?:;\s*(.*))?$/gm)];
  if (!calls.length) { failures.push(`${file}: no //= lines`); continue; }
  for (const mode of ['debug', 'release', 'module']) {
    const dir = path.join(tmp, mode);
    const b = mode === 'module' ? buildWasmModuleHost(full, dir) : buildWasm(full, dir, mode === 'release');
    if (!b.ok) { failures.push(`${file} [${mode}]: build failed\n${b.log}`); continue; }
    const mod = new WasmModule(b.wasm, sigs);
    for (const [line, name, args, want, after] of calls) {
      if (!mod.has(name)) { failures.push(`${file} [${mode}]: \`${name}\` is not exported`); continue; }
      const got = mod.call(name, evalArgs(args));
      const ret = sigs.get(name).ret;
      const w = want.trim();
      let ok = w === 'trap' ? !!got.trap
        : !got.trap && (w === 'void' ? ret === 'void' : sameValue(got.ret, normalize(evalArgs(w)[0], ret)));
      for (const s of got.slices) if (!s.guard) ok = false;
      if (after && (mode === 'debug' || !got.trap)) {
        for (const part of after.split(/;\s*(?=\w+=)/)) {
          const [, param, text] = /^(\w+)=([^;]*)/.exec(part);
          const s = got.slices.find((x) => x.name === param);
          const p = sigs.get(name).params.find((x) => x.name === param);
          const value = evalArgs(text)[0];
          if (!s || !sameValue(...[s.data, value].map((v) => (p.slice ? v.map((x) => normalize(x, p.ty)) : normalize(v, p.ty))))) ok = false;
        }
      }
      check(ok, `${file} [${mode}]: ${line.slice(3).trim()}\n    got ${showOutcome(got)}`);
    }
  }
}

fs.rmSync(tmp, { recursive: true, force: true });
for (const f of failures) console.error(`FAIL ${f}`);
console.log(JSON.stringify({ ok: failures.length === 0, passed, failed: failures.length }));
process.exit(failures.length ? 1 : 0);
