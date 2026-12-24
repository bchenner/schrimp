// Differential fuzzer: random programs, run in ways that must agree.
//
//   1. the interpreter in lib/smp-random.mjs    2. a debug wasm build
//   3. a --release wasm build                   4. a --target=rust-module in another crate
//
// Some calls are made by the compiler itself, in `comptime`. The ones that trap must be errors there.
//
// To agree is to trap in the same calls, and otherwise to return the same result and leave the same
// slice contents behind. Guard bytes around every slice catch writes out of bounds.
//
// With --verify the functions have `@verify` and contracts, and the question is whether `smp check` ever
// proves something false: see lib/smp-verify-fuzz.mjs. --modes=none leaves out the --release build there.
//
// usage: node scripts/fuzz-release-diff.mjs [--verify] [--seed=1] [--programs=10] [--fns=12] [--seconds=N]
//                                           [--modes=check,debug,release,module] [--keep=<dir>] [--no-shrink]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Invalid, genArgs, genProgram, interpreter, printInTwoFiles, printProgram, rng, printTraps, smallerFn } from './lib/smp-random.mjs';
import { fuzzVerified } from './lib/smp-verify-fuzz.mjs';
import { WasmModule, buildWasm, buildWasmModuleHost, parseExports, runSmp, sameOutcome, show, showOutcome } from './lib/smp-wasm.mjs';

const opt = { seed: 1, programs: 10, fns: 12, seconds: Infinity, modes: 'check,debug,release,module', keep: null, 'no-shrink': false, verify: false };
for (const a of process.argv.slice(2)) {
  const m = /^--([\w-]+)(?:=(.*))?$/.exec(a);
  if (!m || !(m[1] in opt)) throw new Error(`unknown option ${a}`);
  opt[m[1]] = m[2] ?? true;
}
const [SEED, PROGRAMS, FNS] = [opt.seed, opt.programs, opt.fns].map(Number);
const MODES = opt.modes.split(',');
const deadline = Date.now() + Number(opt.seconds) * 1000;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-fuzz-'));
if (opt.verify) {
  const code = fuzzVerified(opt, tmp);
  fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
  process.exit(code);
}
const CALLS_PER_FN = 12;
const MAX_SHRINK_BUILDS = 120;

const texts = (prog) => (prog.inTwoFiles ? printInTwoFiles(prog) : [printProgram(prog)]);
let builds = 0;
// Builds `prog` in each mode and makes every call. Returns the first disagreement, or null.
function check(prog, calls, modes, stats) {
  const run = interpreter(prog);
  const want = calls.map(([name, args]) => run(prog.fns.find((f) => f.name === name), args));
  if (stats) for (const w of want) stats[w === null ? 'skipped' : w.trap ? 'trapped' : 'returned']++;

  const dir = path.join(tmp, `p${builds++}`);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, 'fuzz.smp');
  const [src, shared] = texts(prog);
  fs.writeFileSync(file, src);
  if (shared) fs.writeFileSync(path.join(dir, 'shared.smp'), shared);
  const sigs = parseExports(src);
  try {
    for (const mode of modes) {
      if (mode === 'check') {
        if (!prog.traps.length) continue;
        const traps = path.join(dir, 'traps.smp');
        fs.writeFileSync(traps, printTraps(prog));
        const r = runSmp(['check', traps, '--json']);
        const codes = [...r.stdout.matchAll(/"code":"(\w+)"/g)].map((m) => m[1]);
        if (r.status === 0 || codes.length !== prog.traps.length || codes.some((c) => c !== 'CMP005')) {
          return { kind: `${prog.traps.length} calls trap, and as constants they report [${codes}]`, mode, log: `${printTraps(prog)}\n${r.stdout}` };
        }
        continue;
      }
      const out = path.join(dir, mode);
      const b = mode === 'module' ? buildWasmModuleHost(file, out) : buildWasm(file, out, mode === 'release');
      if (b.ok && mode === 'module' && stats) {
        const text = fs.readFileSync(path.join(out, 'fuzz.rs'), 'utf8').split('mod smp_user')[1];
        const count = (re) => (text.match(re) ?? []).length;
        loops.measured += count(/let __smp_look = /g);
        loops.blocks += count(/while __smp_from </g);
        loops.counted += count(/if .* <=? __to_/g);
        loops.hoisted += count(/let __smp_last = /g);
        loops.fields += count(/\w\.\w+\.get_unchecked/g);
        loops.near += count(/__smp_must_near\(/g);
      }
      if (!b.ok) return { kind: `does not build: ${/error\S*:.*|"message":"[^"]*"/.exec(b.log)?.[0]}`, mode, log: b.log };
      const mod = new WasmModule(b.wasm, sigs);
      for (const [i, [name, args]] of calls.entries()) {
        if (!want[i]) continue;
        const got = mod.call(name, args);
        if (!sameOutcome(want[i], got, mode !== 'debug')) return { kind: 'different outcome', mode, name, args, want: want[i], got };
      }
    }
    return null;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
  }
}

// Keeps each smaller program that still fails in the same way and in the same build.
function shrink(prog, fail, inputs) {
  let left = MAX_SHRINK_BUILDS;
  const still = (p) => {
    if (left <= 0) return null;
    try {
      const calls = fail.name ? [[fail.name, fail.args]] : inputs.filter(([name]) => p.fns.some((f) => f.name === name));
      const r = check(p, calls, [fail.mode]);
      left--;
      return r?.kind === fail.kind ? r : null;
    } catch (e) {
      if (e instanceof Invalid) return null;
      throw e;
    }
  };
  const one = prog.fns.filter((f) => !fail.name || f.name === fail.name).map((f) => ({ ...prog, fns: [f] })).find((p) => still(p));
  if (!one) return { prog, fail };
  for (const h of one.helpers) {
    const without = { ...one, helpers: one.helpers.filter((x) => x !== h) };
    if (still(without)) one.helpers = without.helpers;
  }
  const smaller = () => {
    for (const f of [...one.fns, ...one.helpers]) {
      for (const edit of smallerFn(f)) {
        const undo = edit();
        if (still(one)) return true;
        undo();
      }
    }
    return false;
  };
  while (left > 0 && smaller());
  left = 1;
  return { prog: one, fail: still(one) ?? fail };
}

const calls = { returned: 0, trapped: 0, skipped: 0 };
// How many `while` loops of the modules became `for` loops, how many loops have indexes tested before them,
// have their numbers measured, and are measured in blocks, how many accesses to lists in structs have no test of their own,
// and how many tests stand for several neighbours.
const loops = { counted: 0, hoisted: 0, measured: 0, blocks: 0, fields: 0, near: 0 };
let programs = 0;
let failed = 0;
for (; programs < PROGRAMS && Date.now() < deadline; programs++) {
  const seed = SEED + programs;
  const R = rng(seed);
  let prog = genProgram(R, FNS);
  // Every third program is two files, which must change nothing.
  prog.inTwoFiles = seed % 3 === 0;
  const inputs = prog.fns.flatMap((f) => Array.from({ length: CALLS_PER_FN }, () => [f.name, genArgs(R, f, prog.cfg)]));
  let fail = check(prog, inputs, MODES, calls);
  if (!fail) continue;
  failed++;
  if (!opt['no-shrink']) ({ prog, fail } = shrink(prog, fail, inputs));
  const text = texts(prog).join('\n// ---- shared.smp\n');
  if (opt.keep) {
    fs.mkdirSync(opt.keep, { recursive: true });
    fs.writeFileSync(path.join(opt.keep, `seed${seed}.smp`), text);
  }
  console.log(`\n=== seed ${seed}: ${fail.kind} in ${fail.mode} ===\n${text}`);
  if (fail.log) console.log(fail.log.split('\n').filter((l) => /error|"code"|-->/.test(l)).slice(0, 12).join('\n'));
  else console.log(`${fail.name}(${fail.args.map(show).join(', ')})\n  expected ${showOutcome(fail.want)}\n  got      ${showOutcome(fail.got)}`);
}
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
console.log(JSON.stringify({ ok: failed === 0, programs, failed, calls, loops, seeds: [SEED, SEED + programs - 1], modes: MODES }));
process.exit(failed ? 1 : 0);
