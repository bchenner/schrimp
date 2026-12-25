// What `smp check` accepts, rustc must accept: random typed programs go through `smp check`, and rustc
// checks the Rust module of everything it lets through. An error there is a bug in the checker (it should
// have reported the program) or in the code generator (the program is right).
//
// Functions that `smp check` reports are taken out of their program, so the rest of it still counts. Many
// programs go into one crate, because starting rustc costs more than checking a program. Each one is in there
// twice, as a debug build and as a --release build. Every fifth program is two files.
//
// --wrong turns it around: one statement of each program breaks a rule on purpose, and `smp check` has to
// report it with the right code.
//
// --rejected looks for the opposite: functions that `smp check` reports, and rustc accepts. A list, not a
// test: `smp check` is stricter in places on purpose. It needs cargo, because no command of `smp` writes
// Rust for a program with errors.
//
// --methods calls every method in the table of `smp query methods` with right arguments, which must build,
// and with one thing wrong, which `smp check` must report.
//
// usage: node scripts/fuzz-check-rustc.mjs [--seed=1] [--programs=200] [--fns=8] [--seconds=N] [--reckless=0.02]
//                                          [--batch=40] [--jobs=N] [--wrong | --rejected | --methods] [--show=5] [--no-shrink] [--log=FILE]

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { methodCalls } from './lib/smp-method-calls.mjs';
import { rng } from './lib/smp-random.mjs';
import { genProgram, printProgram, printShared } from './lib/smp-typed-random.mjs';
import { runSmp } from './lib/smp-wasm.mjs';

const opt = { seed: 1, programs: 200, fns: 8, seconds: Infinity, reckless: 0.02, batch: 40, jobs: os.availableParallelism(), show: 5, log: '', wrong: false, rejected: false, methods: false, 'no-shrink': false };
for (const a of process.argv.slice(2)) {
  const m = /^--([\w-]+)(?:=(.*))?$/.exec(a);
  if (!m || !(m[1] in opt)) throw new Error(`unknown option ${a}`);
  opt[m[1]] = m[2] === undefined ? true : m[1] === 'log' ? m[2] : Number(m[2]);
}
const deadline = Date.now() + opt.seconds * 1000;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-check-'));

const smp = (args) => runSmp(args, { timeout: 20000 });

/// Returns the text of the main file.
function write(prog, keep, file) {
  const src = printProgram(prog, keep);
  fs.writeFileSync(file, src);
  if (prog.shared) fs.writeFileSync(path.join(path.dirname(file), `${prog.shared}.smp`), printShared(prog));
  return src;
}

/// The diagnostics of `smp check`, each with the function it is in.
function check(prog, keep, file) {
  const src = write(prog, keep, file);
  const r = smp(['check', file, '--json']);
  let diags;
  try {
    diags = JSON.parse(r.stdout).diagnostics;
  } catch {
    throw new Error(`smp check gave no answer (exit ${r.status}, ${r.signal})\n${src}\n${r.stderr}`);
  }
  const errors = diags.filter((d) => d.severity === 'error');
  if ((r.status === 0) !== (errors.length === 0)) throw new Error(`exit ${r.status} with ${errors.length} errors\n${src}`);
  return errors.map((d) => {
    const at = d.primary_span.byte_start;
    const fn = [...src.matchAll(/^pub fn (\w+)/gm)].filter((m) => m.index <= at).pop()?.[1] ?? null;
    return { code: d.code, message: d.message, line: d.line, fn, text: src.split('\n')[d.line - 1]?.trim() };
  });
}

/// The functions that call one of `gone`, directly or not, go too.
function without(prog, keep, gone) {
  let left = keep.filter((f) => !gone.has(f.name));
  for (;;) {
    const names = new Set(left.map((f) => f.name));
    const next = left.filter((f) => [...f.calls].every((c) => names.has(c)));
    if (next.length === left.length) return next;
    left = next;
  }
}

/// Takes out the functions that `smp check` reports, until it accepts the rest.
function accepted(prog, keep, file, rejected) {
  for (let i = 0; i < 12 && keep.length; i++) {
    const errors = check(prog, keep, file);
    if (!errors.length) return keep;
    for (const e of errors) rejected?.(e);
    if (errors.some((e) => !e.fn)) return [];
    keep = without(prog, keep, new Set(errors.map((e) => e.fn)));
  }
  return [];
}

/// Asks rustc about all `cases` ({ prog, keep, name }) at once. Returns its errors, each with its case and
/// function. It looks at moves and borrows only where the types are right, so the caller asks again
/// without the functions that had an error.
async function rustc(cases, dir, unchecked = false) {
  const mods = [];
  for (const c of cases) {
    const file = path.join(dir, `${c.name}.smp`);
    write({ ...c.prog, name: c.name }, c.keep, file);
    mods.push(`#[path = "${c.name}.rs"] mod ${c.name};`);
    if (unchecked) continue;
    for (const [how, out] of [[[], dir], [['--release'], path.join(dir, 'release')]]) {
      const b = smp(['build', file, '--target=rust-module', '--extern-c', ...how, '-o', out]);
      if (b.status !== 0) throw new Error(`smp build ${how} failed after smp check passed (exit ${b.status})\n${printProgram(c.prog, c.keep)}\n${b.stdout}${b.stderr}`);
    }
    mods.push(`#[path = "release/${c.name}.rs"] mod ${c.name}_release;`);
  }
  if (unchecked) {
    const tool = ['test', '--manifest-path', path.resolve(import.meta.dirname, '../compiler/Cargo.toml'), 'emit_without_check', '--', '--ignored'];
    const t = spawnSync('cargo', tool, { encoding: 'utf8', env: { ...process.env, SMP_UNCHECKED: dir } });
    if (t.status !== 0) throw new Error(`cargo test emit_without_check failed\n${t.stdout}${t.stderr}`);
  }
  const root = path.join(dir, 'lib.rs');
  fs.writeFileSync(root, `#![allow(warnings)]\n${mods.join('\n')}\n`);
  const args = ['--edition=2024', '--crate-type=lib', '--emit=metadata', '-o', path.join(dir, 'lib.rmeta'), '--error-format=json', root];
  const r = await new Promise((done, fail) => {
    const p = spawn('rustc', args, { timeout: 180000, stdio: ['ignore', 'ignore', 'pipe'] });
    const text = [];
    p.stderr.on('data', (d) => text.push(d));
    p.on('error', fail);
    p.on('close', (status) => done({ status, stderr: Buffer.concat(text).toString() }));
  });
  const out = [];
  const seen = new Set();
  for (const text of r.stderr.split('\n').filter((l) => l.startsWith('{'))) {
    const d = JSON.parse(text);
    if (d.level !== 'error' || !d.spans.length) continue;
    const name = (s) => path.basename(s.file_name, '.rs');
    const known = (s) => cases.some((c) => c.name === name(s));
    let span = d.spans.find((s) => s.is_primary) ?? d.spans[0];
    // An error in a macro of Rust has its place there; the program is where the macro was used.
    while (!known(span) && span.expansion) span = span.expansion.span;
    if (!known(span)) span = d.spans.find(known);
    if (!span) throw new Error(`rustc has an error outside of the programs\n${d.rendered}`);
    const lines = fs.readFileSync(span.file_name, 'utf8').split('\n');
    let at = Math.min(span.line_start, lines.length) - 1;
    while (at >= 0 && !/\bfn f\d+[(<]/.test(lines[at])) at--;
    const fn = at < 0 ? null : /\bfn (f\d+)[(<]/.exec(lines[at])[1];
    // Most errors are in both builds.
    const same = `${name(span)} ${fn} ${d.code?.code} ${d.message}`;
    if (span.file_name.includes('release') && seen.has(same)) continue;
    seen.add(same);
    out.push({ case: cases.find((c) => c.name === name(span)), fn, code: d.code?.code ?? 'error', message: d.message, rendered: d.rendered });
  }
  if (r.status !== 0 && !out.length) throw new Error(`rustc failed without an error in a program\n${r.stderr.slice(0, 4000)}`);
  return out;
}

/// All errors that rustc has on programs that `smp check` accepts.
async function disagreements(cases, dir) {
  const found = [];
  let left = cases.filter((c) => c.keep.length);
  for (let i = 0; i < 8 && left.length; i++) {
    const errors = await rustc(left, dir);
    if (!errors.length) return found;
    found.push(...errors);
    left = left.map((c) => {
      const mine = errors.filter((e) => e.case === c);
      if (!mine.length) return c;
      return { ...c, keep: mine.some((e) => !e.fn) ? [] : without(c.prog, c.keep, new Set(mine.map((e) => e.fn))) };
    }).filter((c) => c.keep.length);
  }
  return found;
}

/// The functions that `smp check` reports and rustc accepts.
async function tooStrict(cases, dir) {
  let left = cases;
  for (let i = 0; i < 12 && left.length; i++) {
    const errors = await rustc(left, dir, true);
    if (!errors.length) break;
    left = left.map((c) => {
      const mine = errors.filter((e) => e.case === c);
      return { ...c, keep: mine.some((e) => !e.fn) ? [] : without(c.prog, c.keep, new Set(mine.map((e) => e.fn))) };
    }).filter((c) => c.keep.length);
  }
  return left.flatMap((c) => c.keep.flatMap((f) => {
    const errors = c.errors.filter((e) => e.fn === f.name);
    return errors.length ? [{ name: c.name, f, errors, prog: c.prog }] : [];
  }));
}

/// The function of `bad` with as few statements as still give the same error.
async function shrink(bad) {
  const kind = (e) => `${e.code} ${e.message.replace(/`[^`]*`/g, '`_`')}`;
  const want = kind(bad);
  let { prog, keep } = bad.case;
  const text = (all) => printProgram(prog, all) + (prog.shared ? `\n// ${prog.shared}.smp\n${printShared(prog)}` : '');
  if (!bad.fn) return text(keep);
  const needed = (f, all, seen = new Set([f.name])) => {
    for (const c of f.calls) if (!seen.has(c)) { seen.add(c); needed(all.find((x) => x.name === c), all, seen); }
    return all.filter((x) => seen.has(x.name));
  };
  let f = keep.find((x) => x.name === bad.fn);
  keep = needed(f, keep);
  const uses = (name, body) => new RegExp(`\\b${name}\\b`).test(printProgram({ ...prog, decls: [], shared: null, fns: [{ name, head: '', body }] }));
  // Every version of the list without one statement, or with a block replaced by what is in it.
  function* smaller(stmts) {
    for (let i = 0; i < stmts.length; i++) {
      yield [...stmts.slice(0, i), ...stmts.slice(i + 1)];
      const s = stmts[i];
      if (!s.parts) continue;
      for (const [k, part] of s.parts.entries()) {
        if (part.body.length) yield [...stmts.slice(0, i), ...part.body, ...stmts.slice(i + 1)];
        for (const body of smaller(part.body)) {
          yield [...stmts.slice(0, i), { ...s, parts: s.parts.map((p, j) => (j === k ? { ...p, body } : p)) }, ...stmts.slice(i + 1)];
        }
      }
    }
  }
  for (let round = 0; round < 25 && Date.now() < deadline + 90000; round++) {
    const dir = fs.mkdtempSync(path.join(tmp, 's'));
    const cases = [];
    for (const body of smaller(f.body)) {
      if (cases.length >= 60) break;
      const g = { ...f, body, calls: new Set([...f.calls].filter((c) => uses(c, body))) };
      const all = needed(g, keep.map((x) => (x === f ? g : x)));
      const name = `s${cases.length}`;
      try {
        if (!check({ ...prog, name }, all, path.join(dir, `${name}.smp`)).length) cases.push({ prog, keep: all, name, f: g });
      } catch { /* another bug: not this one */ }
    }
    let still = [];
    try {
      still = cases.length ? (await disagreements(cases, dir)).filter((e) => kind(e) === want && e.fn === bad.fn).map((e) => e.case.name) : [];
    } catch { /* as above */ }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
    const best = cases.filter((c) => still.includes(c.name)).sort((a, b) => printProgram(prog, a.keep).length - printProgram(prog, b.keep).length)[0];
    if (!best) break;
    ({ keep, f } = best);
  }
  return text(keep).split('\n').filter((l) => !/^(@target\(avx2\) )?(pub )?(fn (?!f\d)|const)\b/.test(l) || uses(/(?:fn|const) (\w+)/.exec(l)[1], f.body)).join('\n');
}

/// Everything that was found, short, for the file of --log.
const log = [];
/// What `smp check` reports: how often, and where first.
const reports = new Map();
function report(name, e, careful) {
  const kind = `${careful ? 'in a careful function: ' : ''}${e.code} ${e.message}`.replace(/`[^`]*`/g, '`_`');
  const r = reports.get(kind) ?? { n: 0, at: [] };
  r.n++;
  if (r.at.length < 6) r.at.push(`${name}: ${e.message}\n        ${e.text}`);
  reports.set(kind, r);
}
/// The start of an error of rustc, with the code around the place it points at.
function short(e) {
  const at = /^ *(\^+|-+)?.*?\^/m.exec(e.rendered.split('\n').slice(4, 6).join('\n'));
  const lines = e.rendered.split('\n').slice(0, 14);
  const col = Math.max(0, (at ? lines[5]?.indexOf('^') ?? 0 : 0) - 120);
  return lines.map((l) => (l.length > 260 ? l.slice(0, 6) + l.slice(col + 6, col + 260) : l)).join('\n');
}

const stats = { programs: 0, functions: 0, accepted: 0, rejected: {} };
let failed = 0;
const kinds = new Map();

if (opt.methods) {
  const table = JSON.parse(smp(['query', 'methods', '--json']).stdout);
  const { decls, right, bad, rows } = methodCalls(table, rng(opt.seed));
  const label = new Map();
  /// Programs of 200 calls each. A function is named after its place in the list.
  const programs = (calls, dir) => {
    const cases = [];
    for (let i = 0; i < calls.length; i += 200) {
      const fns = calls.slice(i, i + 200).map((c, k) => ({ name: `f${i + k}`, head: `pub fn f${i + k}(${c.params})`, body: [{ text: c.body }], calls: new Set() }));
      fns.forEach((f, k) => label.set(f, calls[i + k].label));
      const name = `m${cases.length}`;
      cases.push({ name, prog: { name, decls, fns }, keep: fns, file: path.join(dir, `${name}.smp`) });
    }
    return cases;
  };
  const complain = (what, f, about) => {
    failed++;
    const kind = `${label.get(f).split(',')[0]}: ${what}`;
    kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
    if (kinds.get(kind) === 1 && kinds.size <= 8 * opt.show) console.log(`\n=== ${label.get(f)}: ${what} ===\n${f.head} { ${f.body[0].text} }\n${about}`);
  };
  const dir = fs.mkdtempSync(path.join(tmp, 'm'));
  const cases = programs(right, dir);
  for (const c of cases) {
    c.keep = accepted(c.prog, c.keep, c.file, (e) => complain('a right call is reported', c.prog.fns.find((f) => f.name === e.fn) ?? c.prog.fns[0], `${e.code} ${e.message}`));
    stats.accepted += c.keep.length;
  }
  for (const e of await disagreements(cases, dir)) complain('rustc does not accept a right call', e.case.prog.fns.find((f) => f.name === e.fn) ?? e.case.prog.fns[0], short(e));
  for (const c of programs(bad, dir)) {
    const errors = check(c.prog, c.keep, c.file);
    for (const e of errors) stats.rejected[e.code] = (stats.rejected[e.code] ?? 0) + 1;
    // An error in one function can keep a later stage from looking at the others.
    const missed = c.keep.filter((f) => !errors.some((e) => e.fn === f.name));
    for (const f of missed) if (!check(c.prog, [f], c.file).length) complain('a wrong call passes', f, '');
  }
  const called = new Set(right.map((c) => c.label));
  if (called.size !== rows) complain(`${rows} rows, but only ${called.size} are called`, cases[0].prog.fns[0], '');
  Object.assign(stats, { programs: cases.length, functions: right.length, wrong: bad.length, rows });
} else if (opt.wrong) {
  for (; stats.programs < opt.programs && Date.now() < deadline; stats.programs++) {
    const seed = opt.seed + stats.programs;
    const prog = genProgram(rng(seed), 'wrong', { fns: 2, reckless: 0, wrong: true });
    const { code, text, line } = prog.wrong;
    const last = prog.fns[prog.fns.length - 1].name;
    const errors = check(prog, prog.fns, path.join(tmp, 'wrong.smp'));
    stats.rejected[code] = (stats.rejected[code] ?? 0) + 1;
    if (errors.some((e) => e.fn === last && e.code === code)) continue;
    // Another error in the function may hide this one, so without the statement it has to be right.
    line.text = '';
    if (check(prog, prog.fns, path.join(tmp, 'wrong.smp')).some((e) => e.fn === last)) {
      stats.hidden = (stats.hidden ?? 0) + 1;
      continue;
    }
    line.text = text;
    failed++;
    if (failed <= opt.show) console.log(`\n=== seed ${seed}: \`${text}\` must be ${code}, got [${errors.map((e) => e.code)}] ===\n${printProgram(prog)}`);
  }
} else if (opt.rejected) {
  while (stats.programs < opt.programs && Date.now() < deadline) {
    const dir = fs.mkdtempSync(path.join(tmp, 'r'));
    const cases = [];
    for (; cases.length < opt.batch && stats.programs < opt.programs; stats.programs++) {
      const seed = opt.seed + stats.programs;
      const name = `m${seed}`;
      const prog = genProgram(rng(seed), name, { fns: opt.fns, reckless: opt.reckless });
      const errors = check(prog, prog.fns, path.join(dir, `${name}.smp`));
      for (const e of errors) stats.rejected[e.code] = (stats.rejected[e.code] ?? 0) + 1;
      stats.functions += prog.fns.length;
      if (errors.length && errors.every((e) => e.fn)) cases.push({ prog, keep: prog.fns, name, errors });
    }
    for (const x of await tooStrict(cases, dir)) {
      const kind = `${x.errors[0].code} ${x.errors[0].message}`.replace(/`[^`]*`/g, '`_`');
      kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
      if (kinds.get(kind) > opt.show) continue;
      const about = x.errors.map((e) => `${e.code} ${e.message}\n    ${e.text}`).join('\n');
      console.log(`\n=== ${x.name}: rustc accepts what smp check rejects ===\n${about}\n${printProgram({ ...x.prog, decls: [] }, [x.f])}`);
    }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
  }
} else {
  const running = new Set();
  const found = [];
  while (stats.programs < opt.programs && Date.now() < deadline) {
    const dir = fs.mkdtempSync(path.join(tmp, 'b'));
    const cases = [];
    for (; cases.length < opt.batch && stats.programs < opt.programs; stats.programs++) {
      const seed = opt.seed + stats.programs;
      const name = `m${seed}`;
      const prog = genProgram(rng(seed), name, { fns: opt.fns, reckless: opt.reckless, files: true });
      const keep = accepted(prog, prog.fns, path.join(dir, `${name}.smp`), (e) => {
        stats.rejected[e.code] = (stats.rejected[e.code] ?? 0) + 1;
        report(name, e, prog.fns.find((f) => f.name === e.fn)?.careful);
      });
      stats.functions += prog.fns.length;
      stats.accepted += keep.length;
      cases.push({ prog, keep, name });
    }
    const job = disagreements(cases, dir).then((errors) => {
      found.push(...errors);
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
      running.delete(job);
    });
    running.add(job);
    if (running.size >= opt.jobs) await Promise.race(running);
  }
  await Promise.all(running);
  found.sort((a, b) => a.case.name.localeCompare(b.case.name, 'en', { numeric: true }));
  for (const e of found) {
    failed++;
    const kind = `${e.code} ${e.message}`.replace(/`[^`]*`/g, '`_`');
    kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
    if (kinds.get(kind) <= 25) log.push(`=== ${e.case.name} ${e.fn} ===\n${short(e)}`);
    if (kinds.get(kind) > 1 || kinds.size > opt.show) continue;
    const text = opt['no-shrink'] ? printProgram(e.case.prog, e.case.keep.filter((f) => f.name === e.fn)) : await shrink(e);
    console.log(`\n=== ${e.case.name}: smp check accepts this, rustc does not ===\n${text}\n${e.rendered}`);
  }
}
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
if (opt.log) {
  const list = [...reports].sort((a, b) => b[1].n - a[1].n).map(([k, r]) => `${String(r.n).padStart(5)}  ${k}\n      ${r.at.join('\n      ')}`);
  fs.writeFileSync(opt.log, `${log.join('\n\n')}\n\n=== what smp check reports ===\n${list.join('\n')}\n`);
}
if (kinds.size) console.log([...kinds].sort((a, b) => b[1] - a[1]).map(([k, n]) => `${String(n).padStart(5)}  ${k}`).join('\n'));
console.log(JSON.stringify({ ok: failed === 0, failed, seeds: [opt.seed, opt.seed + stats.programs - 1], ...stats }));
process.exit(failed ? 1 : 0);
