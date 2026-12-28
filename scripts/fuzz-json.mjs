// JSON of a Schrimp program next to that of Node: random texts, right ones and broken ones.
//
// tests/programs/json.smp reads each text and writes the value again. For a `JsonVal`, it must take exactly the texts
// that `JSON.parse` takes, but for those that SPEC.md names: two fields with one name, half a character, a number that
// is too large, more than 128 levels. What it writes must be the same tokens, and the same value for `JSON.parse`. For
// the struct in that program, this file knows itself which fields are right, and which one the error has to name.
//
// usage: node scripts/fuzz-json.mjs [--seed=1] [--seconds=20] [--batches=N]

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { isDeepStrictEqual } from 'node:util';
import { rng } from './lib/smp-random.mjs';
import { runSmp } from './lib/smp-wasm.mjs';

const opt = { seed: 1, seconds: 20, batches: Infinity };
for (const a of process.argv.slice(2)) {
  const m = /^--(\w+)=(\d+)$/.exec(a);
  if (!m || !(m[1] in opt)) throw new Error(`unknown option ${a}`);
  opt[m[1]] = Number(m[2]);
}
const deadline = Date.now() + opt.seconds * 1000;
const IN_BATCH = 2000;

const { int: below, pick, chance } = rng(opt.seed);
const r = () => below(2 ** 32) / 2 ** 32;
const times = (n, f) => Array.from({ length: n }, (_, i) => f(i));

// --- texts ---

const CHARS = [...'abcxyz 019_"\\/\b\f\n\r\t\0\x01\x1f\x7f{}[]:,äß€中 ﻿😀𝄞'];
const space = () => (chance(0.8) ? '' : times(below(3) + 1, () => pick([' ', '\n', '\t', '\r'])).join(''));
const hex = (c) => `\\u${pick([(s) => s, (s) => s.toUpperCase()])(c.toString(16).padStart(4, '0'))}`;
const SHORT = { '"': '\\"', '\\': '\\\\', '/': '\\/', '\b': '\\b', '\f': '\\f', '\n': '\\n', '\r': '\\r', '\t': '\\t' };
function quoted(s) {
  const one = (c) => {
    const must = c < ' ' || c === '"' || c === '\\';
    if (!must && chance(0.9)) return c;
    return SHORT[c] && chance(0.7) ? SHORT[c] : times(c.length, (i) => hex(c.charCodeAt(i))).join('');
  };
  return `"${[...s].map(one).join('')}"`;
}
const word = () => times(below(6), () => pick(CHARS)).join('');

const bits = new BigUint64Array(1);
const anyDouble = () => {
  do bits[0] = (BigInt(below(2 ** 32)) << 32n) | BigInt(below(2 ** 32)); while (!Number.isFinite(new Float64Array(bits.buffer)[0]));
  return new Float64Array(bits.buffer)[0];
};
const EDGES = ['9223372036854775807', '9223372036854775808', '18446744073709551615', '18446744073709551616', '-9223372036854775808', '-9223372036854775809', '9007199254740993', '-0', '0', '1e400', '-1e400', '1e-400'];
const whole = (size) => (((BigInt(below(2 ** 32)) << 40n) ^ (BigInt(below(2 ** 32)) << 20n) ^ BigInt(below(2 ** 32))) >> BigInt(72 - size)) * (chance(0.3) ? -1n : 1n);
function float() {
  const x = pick([anyDouble, () => below(2000) / 8 - 100, () => r() * 10 ** (below(40) - 20)])();
  const plain = Object.is(x, -0) ? '-0.0' : String(x);
  const text = pick([plain, x.toExponential(), x.toExponential(20), x.toPrecision(17), plain.replace('e', 'E')]);
  return /[.eE]/.test(text) ? text : `${text}.0`;
}
const number = () => pick([() => String(whole(1 + below(72))), () => String(whole(1 + below(10))), float, float, () => pick(EDGES)])();

function text(depth) {
  const inner = () => space() + text(depth - 1) + space();
  const kind = depth > 0 ? below(9) : below(5);
  if (kind < 2) return number();
  if (kind < 4) return quoted(word());
  if (kind < 5) return pick(['null', 'true', 'false']);
  if (kind < 7) return `[${times(below(5), inner).join(',') || space()}]`;
  return `{${times(below(5), () => `${space()}${quoted(chance(0.5) ? pick(['a', 'b', 'c', 'd', 'e']) : word())}${space()}:${inner()}`).join(',') || space()}}`;
}

function broken(s) {
  let cs = [...s];
  for (let n = 1 + below(3); n > 0; n--) {
    const i = below(cs.length + 1);
    const some = () => pick([...'{}[]:,"\\0123456789.eE+-truefalsn \n\t\x01/uD8dc', ...'{}[],:"']);
    pick([
      () => cs.splice(i, 1),
      () => cs.splice(i, 0, some()),
      () => cs.splice(i, 1, some()),
      () => cs.splice(i, 0, cs[i] ?? some()),
      () => { cs = cs.slice(0, i); },
      () => { const j = below(cs.length + 1); cs.splice(i, 0, ...cs.slice(Math.min(i, j), Math.min(i, j) + 8)); },
    ])();
  }
  return cs.join('').replaceAll('\0', '');
}

// --- what is right ---

const tokens = (s) => s.match(/"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|[{}[\]:,]|true|false|null/gu) ?? [];
const isWhole = (n) => /^-?\d+$/.test(n) && n !== '-0' && BigInt(n) >= -(1n << 63n) && BigInt(n) < 1n << 64n;
function sameToken(want, got, isF32) {
  if (want[0] === '"') return got === JSON.stringify(JSON.parse(want));
  if (!/^[-\d]/.test(want) || isWhole(want)) return got === want;
  return /[.e]/.test(got) && (Object.is(Number(want), Number(got)) || (isF32 && Object.is(Math.fround(want), Math.fround(got))));
}
const sameTokens = (want, got) => {
  const [a, b] = [tokens(want), tokens(got)];
  return a.length === b.length && a.join('').length > 0 && b.join('') === got && a.every((t, i) => sameToken(t, b[i], a[i - 2] === '"y"'));
};

// Why a text that `JSON.parse` takes is wrong here.
function limits(s) {
  const found = new Set();
  const around = [];
  const ts = tokens(s);
  for (const [i, t] of ts.entries()) {
    if (t === '{' || t === '[') around.push(new Set());
    if (t === '}' || t === ']') around.pop();
    if (around.length > 128) found.add('more than 128 lists and objects');
    if (/^[-\d]/.test(t) && !Number.isFinite(Number(t))) found.add('does not fit in `f64`');
    if (t[0] !== '"') continue;
    const name = JSON.parse(t);
    if (!name.isWellFormed()) found.add('half a character');
    if (ts[i + 1] === ':') {
      if (around.at(-1).has(name)) found.add('in one object');
      around.at(-1).add(name);
    }
  }
  return [...found];
}

function valueWrong(s, said) {
  let parsed;
  try { parsed = JSON.parse(s); } catch { return said.startsWith('err ') ? null : 'Node does not take it'; }
  const why = limits(s);
  if (why.length) return said.startsWith('err ') && why.some((w) => said.includes(w)) ? null : `an error with "${why}"`;
  if (!said.startsWith('ok ')) return 'Node takes it';
  const back = said.slice(3);
  return sameTokens(s, back) && isDeepStrictEqual(JSON.parse(back), parsed) ? null : 'the same value';
}

// A type gives a right text with what is written for it, `undefined` for nothing, or a wrong text.
const both = (s) => [s, s];
const INTS = { i64: 64, i8: 8, u32: 32, u64: 64, i32: 32 };
const intOf = (t) => {
  const [lo, hi] = t[0] === 'u' ? [0n, (1n << BigInt(INTS[t])) - 1n] : [-(1n << BigInt(INTS[t] - 1)), (1n << BigInt(INTS[t] - 1)) - 1n];
  const n = pick([() => lo, () => hi, () => whole(1 + below(INTS[t]))])();
  return n >= lo && n <= hi ? n : 0n;
};
const withPoint = (x) => (/[.e]/.test(String(x)) ? String(x) : `${Object.is(x, -0) ? '-0' : x}.0`);
const listOf = (n, one) => { const xs = times(n, one); return [`[${xs.map((x) => space() + x[0] + space()).join(',')}]`, `[${xs.map((x) => x[1]).join(',')}]`]; };
const byBytes = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const named = (n, one) => {
  const names = [...new Set(times(n, word))];
  const fields = new Map(names.map((k) => [k, one()]));
  return [`{${names.map((k) => `${quoted(k)}:${fields.get(k)[0]}`).join(',')}}`, `{${names.sort(byBytes).map((k) => `${JSON.stringify(k)}:${fields.get(k)[1]}`).join(',')}}`];
};
const anyRight = () => { for (;;) { const s = text(2); if (!limits(s).length) return s; } };
const right = {
  str: () => { const s = word(); return [quoted(s), JSON.stringify(s)]; },
  int: (t) => both(String(intOf(t))),
  f64: () => { const s = float(); return Number.isFinite(Number(s)) ? [s, withPoint(Number(s))] : both('1.0'); },
  f32: () => { const x = Math.fround(r() * 10 ** (below(40) - 20)); return both(withPoint(x)); },
  inner: () => { const [id, on] = [intOf('u64'), chance(0.5)]; return [chance(0.5) ? `{"on":${on},"id":${id}}` : `{ "x":[], "id":${id}, "on":${on} }`, `{"id":${id},"on":${on}}`]; },
  kind: () => { const k = pick(['Low', 'High']); return [quoted(k), JSON.stringify(k)]; },
  shape: () => pick([
    () => [quoted('Dot'), '"Dot"'],
    () => { const [a, b] = right.f64(); return [`{${space()}${quoted('Circle')}${space()}:${space()}${a}${space()}}`, `{"Circle":${b}}`]; },
    () => { const [a, b] = right.str(); return [`{${space()}${quoted('Named')}${space()}:${space()}${a}${space()}}`, `{"Named":${b}}`]; },
    () => { const [a, b] = right.inner(); return [`{${space()}${quoted('Box')}${space()}:${space()}${a}${space()}}`, `{"Box":${b}}`]; },
  ])(),
};
const BAD_SHAPE = [
  '{}', '{"Dot":null}', '{"Dot":1}', '"Circle"', '"Nope"', '{"Nope":1}',
  '{"Circle":1.0,"Dot":null}', '{"Circle":"bad"}', '{"Circle":1e309}',
  '{"Box":{"id":1}}', '{"Box":{"id":-1,"on":true}}', '123', 'null', '[]', 'true',
];
const FIELDS = {
  name: [right.str, ['1', 'null', '["a"]']],
  n: [() => right.int('i64'), ['1.0', '9223372036854775808', '"1"', '1e3', 'true']],
  small: [() => right.int('i8'), ['128', '-129', '1e1', '99999999999999999999999999999999999999999999999']],
  x: [right.f64, ['"1.5"', '1e309', 'null', '[1]']],
  y: [right.f32, ['4e38', 'false', '{}']],
  maybe: [() => pick([() => right.int('u32'), () => ['null', undefined]])(), ['-1', '4294967296', '"1"', '0.5']],
  words: [() => listOf(below(4), right.str), ['["a",1]', '{}', '"a"', '[null]']],
  at: [() => listOf(3, right.f64), ['[1,2]', '[1,2,3,4]', '[1,2,"3"]']],
  inner: [right.inner, ['{"id":1}', '{"id":-1,"on":true}', '{"id":1,"on":1}', '[]', '{"id":1,"id":1,"on":true}']],
  list: [() => listOf(below(3), () => (chance(0.3) ? both('null') : right.inner())), ['[{}]', '[[]]', 'null']],
  counts: [() => named(below(4), () => right.int('i32')), ['{"a":2147483648}', '{"a":null}', '[]', '{"a":1,"a":2}']],
  kind: [right.kind, ['"Mid"', '{"Low":1}', 'null', '0', '{}']],
  shape: [() => right.shape(), BAD_SHAPE],
  any: [() => both(anyRight()), ['{"a":1,"a":2}', '1e400', '"\\ud800"']],
};
function shapeCase() {
  if (chance(0.5)) {
    const [s, want] = right.shape();
    return { s: `${space()}${s}${space()}`, want };
  }
  const s = pick(BAD_SHAPE);
  const want = s.startsWith('{"Box"') ? /^err field `Box\.(id|on)`:/ : s.startsWith('{"Circle":"') || s.startsWith('{"Circle":1e') ? /^err field `Circle`:/ : /^err /;
  return { s, want };
}
function recordCase() {
  const given = Object.entries(FIELDS).map(([name, [good]]) => ({ name, text: good() }));
  let want = null;
  const bad = pick([null, null, 'wrong', 'missing']);
  const at = given[below(given.length)];
  if (bad === 'wrong') {
    at.text = [pick(FIELDS[at.name][1])];
    want = new RegExp(`^err field \`${at.name}\\b`);
  } else if (bad === 'missing') {
    at.text = null;
    if (at.name !== 'maybe') want = new RegExp(`^err field \`${at.name}\`: missing in the object at line `);
    else at.text = undefined;
  }
  const rest = times(below(4), (i) => ({ name: `${i}${word()}`, text: both(anyRight()) }));
  const all = [...given, ...rest].filter((f) => f.text);
  const shuffled = all.map((f) => [r(), f]).sort((a, b) => a[0] - b[0]).map(([, f]) => f);
  const s = `${space()}{${shuffled.map((f) => `${space()}${quoted(f.name)}${space()}:${space()}${f.text[0]}${space()}`).join(',')}}`;
  rest.sort((a, b) => byBytes(a.name, b.name));
  const written = [...given, ...rest].filter((f) => f.text?.[1] !== undefined).map((f) => `${JSON.stringify(f.name)}:${f.text[1]}`);
  want ??= `{${written.join(',')}}`;
  return { s, want };
}
const recordWrong = ({ want }, said) => {
  if (want instanceof RegExp) return want.test(said) ? null : `${want}`;
  return said.startsWith('ok ') && sameTokens(want, said.slice(3)) ? null : `ok ${want}`;
};

// --- run ---

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'smp-json-'));
const source = path.resolve(import.meta.dirname, '../tests/programs/json.smp');
for (const args of [['test', source], ['build', source, '--release', '-o', tmp]]) {
  const made = runSmp(args);
  assert.equal(made.status, 0, `${made.stdout}\n${made.stderr}`);
}
const program = path.join(tmp, process.platform === 'win32' ? 'json.exe' : 'json');

const seen = { right: 0, wrong: 0, limits: 0, records: 0, 'wrong records': 0, enums: 0, 'wrong enums': 0 };
let failed = 0;
let batches = 0;
let stalled = false;
for (; batches < opt.batches && (batches === 0 || Date.now() < deadline) && failed < 10; batches++) {
  const cases = times(IN_BATCH, () => {
    const roll = r();
    if (roll < 0.25) return { record: recordCase() };
    if (roll < 0.35) return { shape: shapeCase() };
    const s = text(1 + below(5));
    return { value: chance(0.5) ? broken(s) : chance(0.1) ? '['.repeat(below(200)) + s + ']'.repeat(below(200)) : s };
  });
  const input = cases.map((c) => (c.record ? `r${c.record.s}` : c.shape ? `e${c.shape.s}` : `v${c.value}`)).join('\0');
  const run = () => spawnSync(program, [], { input, encoding: 'utf8', timeout: 60_000, maxBuffer: 1 << 28 });
  let ran = run();
  if (ran.error?.code === 'ETIMEDOUT' && !stalled) {
    // On a Mac, Node sometimes does not write the last part of the input: caught at it, the program stood in `read`
    // while Node had the other end still open. A program in C had it 14 times in 136,063 starts, and never when Python
    // started it. With the same input, a second run tells.
    stalled = true;
    const since = Date.now();
    ran = run();
    console.log(`batch ${batches} did not end in 60 s; once more: ${ran.error?.code ?? `${Date.now() - since} ms`}`);
  }
  const said = (ran.stdout ?? '').split('\0');
  if (ran.status !== 0 || said.length !== cases.length + 1) {
    console.log(`the program stopped (${ran.status ?? ran.error}) at ${JSON.stringify(cases[said.length - 1])}\n${(ran.stderr ?? '').slice(0, 2000)}`);
    failed++;
    break;
  }
  for (const [i, c] of cases.entries()) {
    const why = c.record ? recordWrong(c.record, said[i]) : c.shape ? recordWrong(c.shape, said[i]) : valueWrong(c.value, said[i]);
    const isOk = said[i].startsWith('ok ');
    if (c.record) seen[isOk ? 'records' : 'wrong records']++;
    else if (c.shape) seen[isOk ? 'enums' : 'wrong enums']++;
    else seen[isOk ? 'right' : /half a char|in one object|128 lists|`f64`/.test(said[i]) ? 'limits' : 'wrong']++;
    if (why && failed++ < 10) console.log(`text:   ${JSON.stringify(c.record?.s ?? c.shape?.s ?? c.value)}\nwanted: ${why}\nsaid:   ${JSON.stringify(said[i])}\n`);
  }
}
fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
console.log(`seed ${opt.seed}, ${batches * IN_BATCH} texts: ${Object.entries(seen).map(([k, n]) => `${n} ${k}`).join(', ')}; ${failed} differ`);
if (!failed) for (const [k, n] of Object.entries(seen)) assert.ok(n > 20, `only ${n} ${k}`);
process.exit(failed ? 1 : 0);
