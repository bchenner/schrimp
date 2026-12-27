// The `--verify` mode of scripts/fuzz-release-diff.mjs: does `smp check` ever prove something false?
//
// Every function has `@verify`. What `smp check` rejects is cut out, and the rest runs in the interpreter
// of smp-verify-run.mjs, which reports each index, overflow and contract that the compiler was wrong
// about, with a `usize` of 32 and of 64 bits. Then a --release build, which has no checks at the proved
// places, must do the same as the interpreter.

import fs from 'node:fs';
import path from 'node:path';
import { STRUCTS, genVerified, printVerified, reads } from './smp-verify-gen.mjs';
import { Invalid, Wrong, verifiedArgs, verifier } from './smp-verify-run.mjs';
import { rng, smallerFn } from './smp-random.mjs';
import { WasmModule, buildWasm, parseExports, runSmp, sameOutcome, show, showOutcome } from './smp-wasm.mjs';

const CALLS = 12;
const TRIES = 150;
const MAX_SHRINK_CHECKS = 250;
const MAX_SHRINK_BUILDS = 40;
const MAX_SHRUNK = 25;
class Crash extends Error {}

/// Whether every name in `f` stands for something of the right kind. The compiler leaves that to rustc.
export function wellFormed(f, helpers) {
  const known = new Map(helpers.map((h) => [h.name, h]));
  const kindOf = (p) => (p.struct ? `struct ${p.struct}` : p.slice || p.vec ? `[]${p.ty}` : p.ty);
  let ok = true;
  const look = (sc, name, write = false) => {
    const [root, field] = name.split('.');
    const x = sc.findLast((y) => y.name === root);
    if (write && !x?.mut) ok = false;
    return field ? x && STRUCTS[x.kind.slice(7)]?.[field] : x?.kind;
  };
  const ex = (sc, e) => {
    if (!e) return;
    if (e.k === 'var' && look(sc, e.name) !== e.ty) ok = false;
    if (e.k === 'arr' && !look(sc, e.name)) ok = false;
    if (e.k === 'idx' && look(sc, e.arr) !== `[]${e.ty}`) ok = false;
    if (e.k === 'part' && look(sc, e.arr, e.mut) !== e.ty) ok = false;
    if (e.k === 'len' && !look(sc, e.arr)?.startsWith('[]')) ok = false;
    if (e.k === 'call') args(sc, e);
    for (const c of [e.l, e.r, e.x, e.c, e.a, e.b, e.i, e.d, ...(e.k === 'call' ? [] : e.args ?? []), ...(e.arms ?? []).flatMap(([, a, c]) => [a, c])]) if (c?.k) ex(sc, c);
  };
  const args = (sc, e) => {
    const h = known.get(e.fn);
    if (!h || h.params.length !== e.args.length) { ok = false; return; }
    for (const a of e.args) if (a.mut && e.args.some((b) => b !== a && reads(b, a.arr ?? a.name))) ok = false;
    e.args.forEach((a, i) => { if ((a.k === 'arr' ? look(sc, a.name, a.mut) : a.ty) !== kindOf(h.params[i]) || (h.params[i].mode === 'move' && a.k === 'var')) ok = false; ex(sc, a); });
  };
  const block = (outer, b, value) => {
    const sc = [...outer];
    for (const s of b) {
      const inside = s.k === 'for' ? [...sc, { name: s.v, kind: s.ty }] : sc;
      for (const e of [s.c, s.i, s.lo, s.hi, s.n, s.dec, ...(s.k === 'slet' ? s.args : [])]) ex(sc, e);
      for (const c of s.invs ?? []) ex(inside, c);
      if (s.e?.k) ex(sc, s.e);
      if (s.k === 'do') args(sc, s);
      if (s.k === 'set' && look(sc, s.name, true) !== (s.ty ?? s.e.ty)) ok = false;
      if (s.k === 'set' && s.into && reads(s.e, s.name)) ok = false;
      if (s.k === 'letter' && look(sc, s.name, true) !== 'u8') ok = false;
      if (s.k === 'swap') {
        const [a, b] = [s.a, s.b].map((x) => sc.findLast((y) => y.name === x.name));
        if (!a || !b || a === b || a.kind !== b.kind || a.kind !== (s.a.k === 'arr' ? `[]${s.ty}` : s.ty) || !!a.view !== !!b.view || ![a, b].every((x) => x.view || x.mut)) ok = false;
      }
      if ((s.k === 'put' || s.k === 'push') && look(sc, s.arr, true) !== `[]${s.ty ?? s.e.ty}`) ok = false;
      if ((s.k === 'pop' || s.k === 'clear') && !look(sc, s.arr, true)?.startsWith('[]')) ok = false;
      for (const [inner, last] of [[s.t, s.a], [Array.isArray(s.e) ? s.e : null], [s.body, s.b]]) if (inner) block(inside, inner, last);
      if (s.k === 'ilet') sc.push({ name: s.name, kind: s.ty });
      if (s.k === 'let') sc.push({ name: s.name, kind: s.ty, mut: s.mut });
      if (s.k === 'vec') sc.push({ name: s.name, kind: `[]${s.ty}`, mut: true });
      if (s.k === 'cut') sc.push({ name: s.name, kind: `[]${s.ty}`, mut: !s.view, view: s.view });
      if (s.k === 'slet') sc.push({ name: s.name, kind: `struct ${s.struct}`, mut: true });
    }
    if (value) ex(sc, value);
  };
  const params = f.params.map((p) => ({ name: p.name, kind: kindOf(p), mut: p.mode === 'mut' }));
  for (const c of f.req) ex(params, c);
  for (const c of f.ens) ex(f.ret ? [...params, { name: 'result', kind: f.ret }] : params, c);
  block(params, f.body);
  return ok && (!f.ret || f.body.at(-1)?.k === 'ret');
}

export function fuzzVerified(opt, tmp) {
  const [SEED, PROGRAMS, FNS] = [opt.seed, opt.programs, opt.fns].map(Number);
  const deadline = Date.now() + Number(opt.seconds) * 1000;
  const release = opt.modes.split(',').includes('release');
  const file = path.join(tmp, 'fuzz.smp');
  const stats = { functions: 0, accepted: 0, acceptedAfterCuts: 0, calls: 0, trapped: 0, builds: 0, checkMs: 0 };

  /// The errors of `smp check`.
  function errors(src) {
    fs.writeFileSync(file, src);
    const t = performance.now();
    const r = runSmp(['check', file, '--json']);
    stats.checkMs += performance.now() - t;
    const text = `${r.stdout ?? ''}`;
    let json;
    try { json = JSON.parse(text); } catch { throw new Crash(`exit ${r.status}: ${`${text}${r.stderr ?? ''}`.trim().slice(0, 500)}`); }
    const all = json.diagnostics.filter((d) => d.severity === 'error');
    const odd = all.find((d) => !/^(BND|OVF|DIV|REQ|ENS|INV|DEC|PAS|PRF|TOT|VAC)/.test(d.code));
    if (odd) throw new Error(`the generator wrote a program that is not valid: ${odd.code} ${odd.message} at ${odd.line}:${odd.col}\n${src}`);
    return all;
  }

  /// Cuts out what cannot be proved until `smp check` accepts the rest.
  function accept(prog) {
    let { helpers } = prog;
    let fns = prog.fns.filter((f) => wellFormed(f, helpers));
    stats.functions += fns.length;
    for (let round = 0; ; round++) {
      const marks = [];
      const at = errors(printVerified({ helpers, fns }, marks));
      const bad = new Set();
      const cuts = new Set();
      for (const d of at) {
        const p = d.primary_span.byte_start;
        const around = marks.filter((m) => m.start <= p && p < m.end);
        // An error about the `inv` of a struct may point at the struct; the message names the function.
        const f = around.find((m) => !m.list)?.of ?? [...helpers, ...fns].find((x) => d.message.includes(`\`${x.name}\``));
        if (!f) throw new Error(`which function is this about? ${JSON.stringify(d)}`);
        const inner = around.filter((m) => m.list).sort((a, b) => a.end - a.start - (b.end - b.start))[0];
        bad.add(f);
        if (inner && fns.includes(f) && round < 5) cuts.add(inner); else cuts.add({ of: f });
      }
      if (round === 0) stats.accepted += fns.filter((f) => !bad.has(f)).length;
      if (!at.length) break;
      for (const { of, list } of cuts) if (list?.includes(of)) list.splice(list.indexOf(of), 1);
      const gone = [...cuts].filter((c) => !c.list).map((c) => c.of);
      helpers = helpers.filter((h) => !gone.includes(h));
      fns = fns.filter((f) => !gone.includes(f) && wellFormed(f, helpers));
    }
    stats.acceptedAfterCuts += fns.length;
    return { helpers, fns };
  }

  /// Makes `calls` in the interpreter. The first broken promise, or null.
  function broken(prog, calls) {
    const run = { 32: verifier(prog, 32), 64: verifier(prog, 64) };
    for (const c of calls) {
      const f = prog.fns.find((x) => x.name === c.name);
      if (!f) continue;
      try {
        c.want = run[c.word](f, c.args);
        if (c.want?.trap) stats.trapped++;
      } catch (e) {
        if (!(e instanceof Wrong)) throw e;
        return { kind: 'wrong proof', message: e.message, call: c };
      }
    }
    return null;
  }

  function differs(prog, calls) {
    const dir = path.join(tmp, `r${stats.builds++}`);
    fs.mkdirSync(dir, { recursive: true });
    const src = path.join(dir, 'fuzz.smp');
    const text = printVerified(prog);
    fs.writeFileSync(src, text);
    try {
      const b = buildWasm(src, path.join(dir, 'out'), true);
      if (!b.ok) return { kind: 'does not build', message: (b.log.match(/error\S*:.*|"message":"[^"]*"/g) ?? [b.log]).slice(0, 4).join('\n') };
      const mod = new WasmModule(b.wasm, parseExports(text));
      const narrow = (f, args) => args.map((a, i) => { const x = (y) => (/64/.test(f.params[i].ty) ? y : Number(y)); return Array.isArray(a) ? a.map(x) : x(a); });
      for (const c of calls) {
        const f = prog.fns.find((x) => x.name === c.name);
        if (!f || !c.want || c.word !== 32) continue;
        const got = mod.call(c.name, narrow(f, c.args));
        if (!c.want.met && got.trap) continue;
        if (!sameOutcome(c.want, got, true)) return { kind: 'different outcome', message: `expected ${showOutcome(c.want)}\n  got      ${showOutcome(got)}`, call: c };
      }
      return null;
    } finally {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
    }
  }

  // Keeps each smaller program that is still accepted and still fails in the same way.
  function shrink(prog, fail) {
    if (!fail.call) return { prog, fail };
    let left = fail.kind === 'wrong proof' ? MAX_SHRINK_CHECKS : MAX_SHRINK_BUILDS;
    const still = (p) => {
      if (left <= 0 || ![...p.helpers, ...p.fns].every((f) => wellFormed(f, p.helpers))) return null;
      try {
        const found = broken(p, [fail.call]);
        if ((fail.kind === 'wrong proof') !== !!found) return null;
        left--;
        if (errors(printVerified(p)).length) return null;
        return found ?? (differs(p, [fail.call])?.kind === fail.kind ? fail : null);
      } catch (e) {
        if (e instanceof Invalid) return null;
        throw e;
      }
    };
    const one = { helpers: prog.helpers, fns: prog.fns.filter((f) => f.name === fail.call.name) };
    if (!still(one)) return { prog, fail };
    for (const h of one.helpers) {
      const p = { ...one, helpers: one.helpers.filter((x) => x !== h) };
      if (still(p)) one.helpers = p.helpers;
    }
    function* edits(f) {
      const lists = [f.req, f.ens];
      const collect = (b) => { for (const s of b) { if (s.invs) lists.push(s.invs); for (const c of [s.t, s.e, s.body]) if (Array.isArray(c)) collect(c); } };
      collect(f.body);
      for (const list of lists) for (let i = list.length - 1; i >= 0; i--) yield () => { const [c] = list.splice(i, 1); return () => list.splice(i, 0, c); };
      yield* smallerFn(f);
    }
    const smaller = () => {
      for (const f of [...one.fns, ...one.helpers]) {
        for (const edit of edits(f)) {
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

  let programs = 0;
  let failed = 0;
  for (; programs < PROGRAMS && Date.now() < deadline; programs++) {
    const seed = SEED + programs;
    const R = rng(seed);
    let prog = genVerified(R, FNS);
    try {
      prog = accept(prog);
    } catch (e) {
      if (!(e instanceof Crash)) throw e;
      failed++;
      console.log(`\n=== seed ${seed}: smp check stops ===\n  ${e.message}`);
      continue;
    }
    const calls = [];
    const probe = { 32: verifier(prog, 32), 64: verifier(prog, 64) };
    for (const f of prog.fns) {
      for (const word of [32, 64]) {
        // Mostly arguments that satisfy `req`; a few others must still not get past the checks.
        let [met, unmet] = [CALLS, word === 32 ? 3 : 0];
        for (let i = 0; i < TRIES && met > 0; i++) {
          const args = verifiedArgs(R, f, word);
          const ok = probe[word].asks(f, args);
          if (ok ? met-- <= 0 : unmet-- <= 0) continue;
          calls.push({ name: f.name, word, args });
        }
      }
    }
    stats.calls += calls.length;
    let fail = broken(prog, calls);
    if (!fail && release && prog.fns.length) fail = differs(prog, calls);
    if (!fail) continue;
    failed++;
    if (!opt['no-shrink'] && failed <= MAX_SHRUNK) ({ prog, fail } = shrink(prog, fail));
    const text = printVerified(prog);
    if (opt.keep) {
      fs.mkdirSync(opt.keep, { recursive: true });
      fs.writeFileSync(path.join(opt.keep, `verify${seed}.smp`), text);
    }
    const short = failed <= MAX_SHRUNK ? `\n${text}` : '';
    console.log(`\n=== seed ${seed}: ${fail.kind}${fail.call ? `, usize of ${fail.call.word} bits` : ''} ===${short}`);
    if (fail.call) console.log(`${fail.call.name}(${fail.call.args.map(show).join(', ')})`);
    console.log(`  ${fail.message}`);
  }
  const share = (n) => `${((100 * n) / Math.max(1, stats.functions)).toFixed(1)} %`;
  stats.checkMs = Math.round(stats.checkMs);
  console.log(JSON.stringify({ ok: failed === 0, programs, failed, ...stats, acceptedShare: share(stats.accepted), shareAfterCuts: share(stats.acceptedAfterCuts), seeds: [SEED, SEED + programs - 1], release }));
  return failed ? 1 : 0;
}
