// Differential fuzzer: random programs, run in ways that must agree.
//
//   1. the interpreter in lib/smp-random.mjs    2. a debug wasm build
//   3. a --release wasm build                   4. a --target=rust-module in another crate
//   5. every fourth program on x86-64: that module as native code, next to one of the same text
//      without its `@target(avx2)`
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
//                                           [--modes=check,debug,release,module,native] [--keep=<dir>] [--no-shrink]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { AVX2, Invalid, genArgs, genProgram, interpreter, printInTwoFiles, printProgram, rng, printTraps, smallerFn } from './lib/smp-random.mjs';
import { runNativeCalls } from './lib/smp-native.mjs';
import { fuzzVerified } from './lib/smp-verify-fuzz.mjs';
import { WasmModule, buildWasm, buildWasmModuleHost, parseExports, runSmp, sameOutcome, show, showOutcome } from './lib/smp-wasm.mjs';

const opt = { seed: 1, programs: 10, fns: 12, seconds: Infinity, modes: 'check,debug,release,module,native', keep: null, 'no-shrink': false, verify: false };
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
      if (mode === 'native') {
        if (process.arch !== 'x64' || !texts(prog).some((t) => t.includes(AVX2))) continue;
        // `usize` has 64 bits here, so the interpreter only says which calls come to an end.
        const mine = calls.filter((_, i) => want[i]).map(([name, args]) => [prog.fns.find((f) => f.name === name), args]);
        const r = runNativeCalls(out, mine, [texts(prog), texts(prog).map((t) => t.replaceAll(AVX2, ''))]);
        if (r.log) return { kind: 'does not build', mode, log: r.log };
        if (stats) { avx2.calls += r.calls; avx2.given_up += r.givenUp ? 1 : 0; avx2.on_this_cpu = r.avx2; }
        if (r.differs === null) continue;
        const [f, args] = mine[r.differs];
        return { kind: 'another outcome with @target(avx2) than without', mode, name: f.name, args, log: `error: ${f.name}(${args.map(show).join(', ')})\n  --> with    ${r.outcomes[0]}\n  --> without ${r.outcomes[1]}` };
      }
      const b = mode === 'module' ? buildWasmModuleHost(file, out, shortBlocks, 'deny') : buildWasm(file, out, mode === 'release');
      if (b.ok && mode === 'module' && stats) {
        const text = fs.readFileSync(path.join(out, 'fuzz.rs'), 'utf8').split('mod smp_user')[1];
        const count = (re) => (text.match(re) ?? []).length;
        loops.measured += count(/let __smp_look = /g);
        loops.blocks += count(/while __smp_from </g);
        loops.counted += count(/if .* <=? __to_/g);
        loops.hoisted += count(/let __smp_last = /g);
        loops.fields += count(/\w\.\w+\.__smp_get_unchecked/g);
        loops.near += count(/__smp_must_near\(/g);
        loops.cut += count(/let __cut_\w+: bool = /g);
        // A program that never says `u16`, and code that does.
        const wide = functions(texts(prog).join('\n')).filter((f) => /^px/.test(f) && !/\bu16\b/.test(f)).map((f) => f.split('(')[0]);
        loops.pixels += wide.length;
        loops.in_16_bits += functions(text).filter((f) => wide.includes(f.split('(')[0]) && /\bu16\b/.test(f)).length;
        loops.channels += count(/__smp_block_mut/g);
        loops.limits += count(/__smp_steps_end\(/g);
        loops.lanes += count(/__smp_rounds\(/g);
        loops.tables += count(/if .*\d+u64 < \w[\w.]*\.len\(\) as u64/g);
        loops.counts += count(/__smp_counts_fit\(/g);
        loops.narrow += count(/let mut __smp_s\d+: /g);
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
// how many tests stand for several neighbours, how many loops are cut at their edges, how many test a list for
// indexes that come from the data, how many test the counts in one, how many totals are kept in a narrow
// number, how many keep the largest and smallest floats in lanes, how many add up the parts of `@lanes` in vectors,
// how many functions go over pixels in 32 or 64 bits, how many of these a release build has written in 16, and how many
// loops do the channels of a block of pixels at once.
const loops = { counted: 0, hoisted: 0, measured: 0, blocks: 0, fields: 0, near: 0, cut: 0, tables: 0, counts: 0, narrow: 0, limits: 0, lanes: 0, pixels: 0, in_16_bits: 0, channels: 0 };
const functions = (text) => text.split(/\bpub fn /).slice(1);
// A narrow total is good for thousands of rounds, more than these lists have elements. In the modules it starts over after 5.
// Pixels are done in 16 bits from 16 rounds on, and there from the first.
const shortBlocks = (rust) => rust.replace(/(__smp_block_of\(__smp_from, __smp_end, )\d+/g, (_, call) => `${call}5`).replace(/if (?:SMP_SHORT_TOO \|\| )?(\(.*\)) \/ 16 > (\(.*\)) \/ 16 \{$/gm, 'if $1 > $2 {');
// Calls made in a native build with `@target(avx2)` and in one without, and programs that took too long or too much memory there.
const avx2 = { calls: 0, given_up: 0 };
let programs = 0;
let failed = 0;
for (; programs < PROGRAMS && Date.now() < deadline; programs++) {
  const seed = SEED + programs;
  const R = rng(seed);
  let prog = genProgram(R, FNS);
  // Every third program is two files, which must change nothing.
  prog.inTwoFiles = seed % 3 === 0;
  const inputs = prog.fns.flatMap((f) => Array.from({ length: CALLS_PER_FN }, () => [f.name, genArgs(R, f, prog.cfg)]));
  // The native builds take longer than all others together, so not every program gets them.
  let fail = check(prog, inputs, MODES.filter((m) => m !== 'native' || seed % 4 === 1), calls);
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
console.log(JSON.stringify({ ok: failed === 0, programs, failed, calls, loops, avx2, seeds: [SEED, SEED + programs - 1], modes: MODES }));
process.exit(failed ? 1 : 0);
