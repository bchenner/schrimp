// Random Schrimp programs for scripts/fuzz-release-diff.mjs: a generator, a printer, and an
// interpreter that follows SPEC.md and shares no code with the compiler.
//
// Expressions and statements are plain objects with a kind `k`; every expression has its type `ty`.

import { genChannels, genPixels, pixelArg } from './smp-random-pixels.mjs';

const INT = { u8: [0, 8], i8: [1, 8], u16: [0, 16], i16: [1, 16], u32: [0, 32], i32: [1, 32], u64: [0, 64], i64: [1, 64], usize: [0, 32] };
const isInt = (t) => t in INT;
const isFloat = (t) => t === 'f32' || t === 'f64';
export const lo = (t) => (INT[t][0] ? -(1n << BigInt(INT[t][1] - 1)) : 0n);
export const hi = (t) => (1n << BigInt(INT[t][1] - INT[t][0])) - 1n;
const wrap = (t, v) => (INT[t][0] ? BigInt.asIntN(INT[t][1], v) : BigInt.asUintN(INT[t][1], v));

/// The pattern of an arm is a name, or some numbers: each from one to another, where null is no end. `half` is only
/// how the second one is written.
export const fitText = (fit) => (typeof fit === 'string' ? fit
  : fit.map(({ from, to, half }) => (from === to ? `${from}` : `${from ?? ''}..${to === null ? '' : half ? to + 1n : `=${to}`}`)).join(' | '));
export const fits = (fit, x) => typeof fit === 'string' || fit.some(({ from, to }) => (from === null || from <= x) && (to === null || x <= to));

export function rng(seed) {
  let s = Math.imul(seed + 1, 2654435761) >>> 0 || 1;
  const next = () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s; };
  for (let i = 0; i < 8; i++) next();
  return {
    int: (n) => next() % n,
    range: (a, b) => a + (next() % (b - a + 1)),
    chance: (p) => next() / 4294967296 < p,
    pick: (xs) => xs[next() % xs.length],
  };
}

function intValue(R, t, edge) {
  if (R.chance(edge)) {
    const k = BigInt(R.int(4));
    return R.pick([hi(t) - k, lo(t) + k, hi(t) / 2n + k, wrap(t, 1n << BigInt(R.int(INT[t][1])))]);
  }
  const v = BigInt(R.pick([R.int(4), R.int(10), R.int(100), R.int(1000)]));
  const w = v > hi(t) ? v % 100n : v;
  return INT[t][0] && R.chance(0.3) ? -w : w;
}
function floatValue(R, t) {
  const v = R.pick([0, 1, -1, 0.5, R.int(100) - 50, (R.int(2000) - 1000) / 16, 1e6, -3e9, 255.9]);
  return t === 'f32' ? Math.fround(v) : v;
}
// Numbers that only an argument can bring: a NaN and an infinity have no literal.
const oddFloat = (R) => R.pick([NaN, NaN, -0, -0, 0, Infinity, -Infinity]);

// ---- generator --------------------------------------------------------------------------------

// Each program leaves out a random part of the language (swarm testing): some bugs only show when
// other features do not get in the way.
function swarm(R) {
  const on = (p) => R.chance(p);
  return {
    ints: R.pick([['u32', 'usize'], ['i32', 'i64', 'u8'], ['u8', 'i16', 'u32', 'i64', 'usize'], ['i8', 'u16', 'i32', 'u64'], Object.keys(INT)]),
    floats: on(0.5), whiles: on(0.5), nested: on(0.7), breaks: on(0.5), early: on(0.3), calls: on(0.5), shadow: on(0.4),
    ifExpr: on(0.5), match: on(0.4), vecs: on(0.3), arrays: on(0.4), rows: on(0.3), structs: on(0.5), methods: on(0.4), wrapping: on(0.4), minus: on(0.6), compound: on(0.8), logic: on(0.6), parts: on(0.4), shifts: on(0.5), comptime: on(0.5), borders: on(0.5), totals: on(0.5), limits: on(0.4), lanes: on(0.4), near: on(0.5), chains: on(0.4), pixels: on(0.5),
    edge: R.pick([0.02, 0.05, 0.25]), offByOne: R.pick([0, 0.03, 0.15]), guard: R.pick([0, 0.3, 0.7]), tightParens: on(0.5),
  };
}

/// `nFns` public functions over slices and numbers, and a few private helpers they call.
export function genProgram(R, nFns) {
  const cfg = swarm(R);
  const structs = cfg.structs ? genStructs(R, cfg) : {};
  const helpers = [];
  if (cfg.calls || cfg.structs) for (let i = 0; i < 3; i++) helpers.push(genFn(R, cfg, `h${i}`, [], true, structs));
  const fns = [];
  for (let i = 0; i < nFns; i++) fns.push(genFn(R, cfg, `f${i}`, helpers, false, structs));
  if (cfg.pixels) for (let i = 0; i < 4; i++) fns.push(genPixels(R, `px${i}`), genChannels(R, `ch${i}`));
  const prog = { cfg, structs, helpers, fns, traps: [] };
  if (cfg.comptime) for (const h of helpers) if (runsInCompiler(h)) addCompileTimeCalls(R, prog, h);
  // Changes what runs on a CPU with AVX2, and never what comes out.
  const some = R.pick([0, 0.3, 1]);
  for (const f of [...helpers, ...fns]) f.target = R.chance(some);
  return prog;
}

// The structs of a program: every member with the way to it, the members of a struct inside after that struct.
// A variable `s` puts a name for each of them in scope (`s.xs`, `s.part.m`), so all code below that takes a
// variable takes a member as well.
function genStructs(R, cfg) {
  const ty = () => (cfg.floats && R.chance(0.2) ? R.pick(['f32', 'f64']) : R.pick(cfg.ints));
  const few = [ty(), ty()];
  const list = (path) => ({ path, ty: R.pick(few), list: true });
  const S1 = [list('zs'), { path: 'm', ty: R.chance(0.5) ? 'usize' : ty() }];
  const S0 = [list('xs'), list('ys'), { path: 'n', ty: 'usize' }, { path: 'k', ty: ty() }];
  if (R.chance(0.6)) S0.push({ path: 'part', struct: 'S1' }, ...S1.map((m) => ({ ...m, path: `part.${m.path}` })));
  return { S1, S0 };
}

// The compiler gives `usize` 64 bits, because it does not know the target, and wasm gives it 32.
function runsInCompiler(h) {
  let usize = false;
  JSON.stringify(h, (_, v) => { usize ||= v === 'usize' || ['part', 'struct', 'grow', 'sum'].includes(v?.k) || (v?.k === 'method' && v.m !== 'swap'); return typeof v === 'bigint' ? null : v; });
  return !usize && !h.params.some((p) => p.mut || p.slice || p.struct);
}

// `ret comptime { h0(3, 4) };` for calls that return. The ones that trap do not compile: see `printTraps`.
function addCompileTimeCalls(R, prog, h) {
  h.comptime = true;
  const run = interpreter(prog);
  for (let i = 0; i < 6; i++) {
    const args = genArgs(R, h, prog.cfg);
    const x = { k: 'call', fn: h.name, args: args.map((v, j) => ({ k: 'lit', ty: h.params[j].ty, v })), ty: h.ret };
    const r = run(h, args);
    if (r?.trap) prog.traps.push(x);
    else if (r) prog.fns.push({ name: `${h.name}_folded${i}`, params: [], ret: h.ret, body: [{ k: 'ret', e: { k: 'comptime', x, ty: h.ret } }], pub: true });
  }
}

function genFn(R, cfg, name, helpers, isHelper, structs) {
  let uid = 0;
  const fresh = (p) => `${p}${uid++}`;
  const anyInt = () => R.pick(cfg.ints);
  const anyTy = () => (cfg.floats && R.chance(0.3) ? R.pick(['f32', 'f64']) : anyInt());
  const params = [];
  const add = (p, slice, mut, ty) => params.push({ name: fresh(p), slice, mut, ty });
  const lists = Object.values(structs).flat().filter((m) => m.list);
  const listTy = () => (lists.length && R.chance(0.7) ? R.pick(lists).ty : anyTy());
  if (isHelper) {
    const struct = cfg.structs && R.chance(0.5) ? R.pick(Object.keys(structs)) : null;
    const slice = !struct && (cfg.arrays || cfg.structs) && R.chance(0.4);
    const mut = R.chance(cfg.structs ? 0.7 : 0.5);
    if (struct) params.push({ name: fresh('p'), struct, mut, ty: struct });
    else add('p', slice, mut, slice && cfg.structs ? listTy() : anyInt());
    if (cfg.structs && R.chance(0.4)) add('p', true, false, listTy());
    if (slice || R.chance(0.5)) add('p', false, false, anyTy());
  } else {
    for (let i = R.range(1, 2); i > 0; i--) add('xs', true, false, listTy());
    if (R.chance(0.6)) add('out', true, true, anyTy());
    add('n', false, false, 'usize');
    if (R.chance(0.7)) add('a', false, false, anyTy());
    if (R.chance(0.4)) add('off', false, false, 'usize');
  }
  const ret = anyTy();

  // Names in scope, innermost last: kind is val, mut, loop, slice, mutslice, vec, or rows for a list of
  // arrays, or struct. `n` is the length of an array, `[T; n]`; a `Vec` has none, also where it never changes.
  const members = (name, struct, mut) => [
    { name, ty: struct, kind: 'struct', mut },
    ...structs[struct].map((m) => ({ name: `${name}.${m.path}`, ty: m.struct ?? m.ty, kind: m.struct ? 'struct' : m.list ? (mut ? 'vec' : 'slice') : mut ? 'mut' : 'val', mut })),
  ];
  const isMember = (x) => x.name.includes('.');
  const top = params.flatMap((p) => (p.struct ? members(p.name, p.struct, p.mut) : [{ name: p.name, ty: p.ty, kind: p.slice ? (p.mut ? 'mutslice' : 'slice') : p.mut ? 'mut' : 'val' }]));
  const isArray = (x) => ['slice', 'mutslice', 'vec'].includes(x.kind);
  const vars = (sc, f) => [...new Map(sc.map((x) => [x.name, x])).values()].filter(f);
  const isScalar = (x) => !isArray(x) && x.kind !== 'rows' && x.kind !== 'struct';
  const scalars = (sc, ty) => vars(sc, (x) => isScalar(x) && x.ty === ty);
  const rows = (sc, ty) => vars(sc, (x) => x.kind === 'rows' && x.ty === ty);
  // `loose`: a loop variable between two literals. Only its use gives it a type.
  const v = (x) => ({ k: 'var', name: x.name, ty: x.ty, loose: x.loose });
  const lit = (ty, x) => ({ k: 'lit', ty, v: x });
  const num = (ty, n) => lit(ty, BigInt(n));
  const literal = (ty, edge) => lit(ty, isInt(ty) ? intValue(R, ty, edge) : floatValue(R, ty));
  const bin = (op, l, r) => ({ k: 'bin', op, l, r, ty: l.ty });
  const len = (a) => ({ k: 'len', arr: a.name, ty: 'usize' });
  // Its type follows from its parts, without a hint from the place it stands in.
  const typed = (e) => ({ lit: () => false, var: () => !e.loose, bin: () => typed(e.l) || typed(e.r), shift: () => typed(e.l), wrap: () => typed(e.l) || typed(e.r), sat: () => typed(e.l), ifx: () => typed(e.a) || typed(e.b), match: () => typed(e.d) })[e.k]?.() ?? true;

  // A number that is no element of an array is an error of the compiler, not a trap.
  function index(sc, arr) {
    const i = anyIndex(sc, arr);
    if (i.k === 'lit' && arr.n) i.v %= BigInt(arr.n);
    // `(i - 1) % 1` of an `i` without a type is 0 for the first `i`, an `i32`, and this file takes it for a `usize`.
    const known = () => typed(i) || !(i.k === 'bin' && i.op === '-');
    return i.k !== 'lit' && arr.size < 100 && R.chance(0.6) && known() ? bin('%', i, num(i.ty, arr.size)) : i;
  }
  // An index as an argument, which must be a `usize`.
  const place = (sc, arr) => { const i = index(sc, arr); return i.k === 'lit' ? num('usize', i.v) : i.ty === 'usize' ? i : cast(i, 'usize'); };
  // A column is mostly a constant, as in the rows of a matrix.
  const column = (sc, x) => (R.chance(0.6) ? num('usize', R.int(x.m)) : index(sc, { name: null, n: x.m, size: x.m }));
  // Usually in bounds: affine in the loop variables, or taken from data.
  function anyIndex(sc, arr) {
    const loops = vars(sc, (x) => x.kind === 'loop');
    const us = scalars(sc, 'usize');
    if (R.chance(0.1)) return num('usize', R.int(4));
    const base = loops.length && R.chance(0.85) ? v(R.pick(loops)) : us.length ? v(R.pick(us)) : num('usize', R.int(4));
    const same = base.ty === 'usize' ? us : [];
    const k = R.int(100);
    let e = base;
    if (k < 45) e = base;
    else if (k < 58) e = bin('+', base, num(base.ty, R.range(1, 3)));
    else if (k < 68) e = bin('+', bin('*', num(base.ty, R.range(2, 4)), base), num(base.ty, R.int(4)));
    else if (k < 78 && same.length) e = bin('+', bin('*', base, v(R.pick(same))), v(R.pick(same)));
    else if (k < 84 && same.length) e = R.chance(0.5) ? bin('+', v(R.pick(same)), base) : bin('+', base, v(R.pick(same)));
    else if (k < 90 && base.ty === 'usize' && arr.name) e = bin('-', bin('-', len(arr), num('usize', 1)), base);
    else if (k < 95 && base.ty === 'usize' && arr.name) e = bin('%', base, bin('+', len(arr), num('usize', 1)));
    else if (k >= 95) e = cast(anyExpr(sc, 1), R.chance(0.7) ? 'usize' : anyInt());
    if (cfg.shifts && e.k === 'var' && R.chance(0.25)) e = { k: 'shift', op: R.pick(['<<', '<<', '>>']), l: e, r: num('u32', R.range(0, 3)), ty: e.ty };
    return R.chance(cfg.offByOne) ? bin(R.pick(['+', '-']), e, num(e.ty, 1)) : e;
  }
  // An integer of 64 bits goes to f32 through f64: the interpreter rounds in two steps as well.
  const cast = (x, ty) => ({ k: 'cast', x: ty === 'f32' && isInt(x.ty) && INT[x.ty][1] === 64 ? { k: 'cast', x, ty: 'f64' } : x, ty });
  const anyExpr = (sc, d) => {
    const x = R.pick(vars(sc, isScalar));
    const e = d > 0 ? expr(sc, x.ty, d) : v(x);
    return typed(e) ? e : v(x);
  };
  // The amount of a shift has any integer type, and is mostly below the width.
  const amount = (sc, ty, d) => {
    const w = INT[ty][1];
    const loops = vars(sc, (x) => x.kind === 'loop');
    if (R.chance(0.4)) return num('u32', R.int(R.chance(0.7) ? Math.min(w, 5) : w));
    const e = loops.length && R.chance(0.5) ? v(R.pick(loops)) : anyExpr(sc, d);
    return isInt(e.ty) && R.chance(0.85) ? bin('&', e, num(e.ty, w - 1)) : isInt(e.ty) ? e : cast(e, 'u8');
  };
  const shift = (sc, x, d) => ({ k: 'shift', op: R.pick(['<<', '<<', '>>']), l: x, r: amount(sc, x.ty, d), ty: x.ty });
  const notZero = (ty) => (isInt(ty) ? num(ty, R.range(1, 9)) : literal(ty, 0));

  function expr(sc, ty, d) {
    const vs = scalars(sc, ty);
    const arrs = vars(sc, (x) => isArray(x) && x.ty === ty);
    const leaf = () => {
      const rs = cfg.rows ? rows(sc, ty) : [];
      if (rs.length && R.chance(0.4)) { const a = R.pick(rs); return { k: 'idx2', arr: a.name, i: index(sc, a), j: column(sc, a), ty }; }
      if (arrs.length && R.chance(0.4)) { const a = R.pick(arrs); return { k: 'idx', arr: a.name, i: index(sc, a), ty }; }
      return vs.length && R.chance(0.75) ? v(R.pick(vs)) : literal(ty, cfg.edge);
    };
    if (cfg.chains && d > 0 && isInt(ty) && R.chance(0.08) && vars(sc, isArray).length) return chain(sc, ty, d - 1);
    const c = d <= 0 ? 0 : R.int(100);
    if (c < 30) return leaf();
    if (cfg.shifts && c < 40 && isInt(ty)) {
      const l = expr(sc, ty, d - 1);
      if (typed(l)) return shift(sc, l, d - 1);
    }
    if (c < 62) {
      const op = R.pick(isInt(ty) ? ['+', '+', '+', '*', ...(cfg.minus ? ['-', '-'] : []), '/', '%', '&', '|', '^'] : ['+', '-', '*', '/']);
      const l = expr(sc, ty, d - 1);
      let r = expr(sc, ty, d - 1);
      // Small factors keep most programs away from an early trap.
      if ((op === '/' || op === '%') && (r.k === 'lit' || R.chance(0.8))) r = notZero(ty);
      if (op === '*' && isInt(ty) && R.chance(0.7)) r = num(ty, R.int(4));
      return bin(op, l.k === 'lit' && r.k === 'lit' && vs.length ? v(R.pick(vs)) : l, r);
    }
    if (c < 74) return cast(anyExpr(sc, d - 1), ty);
    if (c < 80 && cfg.ifExpr) {
      const ifx = (b) => ({ k: 'ifx', c: cond(sc, d - 1), a: expr(sc, ty, d - 1), b, ty });
      const last = ifx(expr(sc, ty, d - 1));
      return R.chance(0.3) ? ifx(last) : last;
    }
    if (c < 84 && cfg.match) {
      const x = anyExpr(sc, 0);
      if (isInt(x.ty)) return match(sc, ty, x, d - 1);
    }
    if (c < 88 && R.chance(0.5)) {
      // The limits are mostly literals: they bound the result, so an overflow check may go.
      const near = () => (R.chance(0.7) ? literal(ty, cfg.edge && R.chance(0.2)) : expr(sc, ty, 0));
      const what = R.pick(['min', 'max', 'clamp']);
      return { k: 'limit', what, args: [expr(sc, ty, d - 1), near(), ...(what === 'clamp' ? [near()] : [])], ty };
    }
    if (c < 88 && isInt(ty) && cfg.wrapping && vs.length) return { k: 'wrap', op: R.pick(['+', '-', '*']), l: v(R.pick(vs)), r: expr(sc, ty, d - 1), ty };
    if (c < 92 && vs.length && (isFloat(ty) || INT[ty][0])) return { k: 'neg', x: v(R.pick(vs)), ty };
    const as = vars(sc, isArray);
    if (c < 95 && ty === 'usize' && as.length) return len(R.pick(as));
    const hs = helpers.filter((x) => x.ret === ty && !x.params.some((p) => p.mut));
    const h = hs.length ? R.pick(hs) : null;
    const args = h && lent(sc, h);
    return args ? { k: 'call', fn: h.name, args: args.map((a, i) => a ?? expr(sc, h.params[i].ty, d - 1)), ty } : leaf();
  }

  // Each arm has numbers above those of the arms before it, or a name with a condition: an arm that can never run is
  // an error. A gap below or above is left for the last arm.
  function match(sc, ty, x, d) {
    const arms = [];
    const open = R.int(4);
    let at = open === 0 ? 1n : 0n;
    const some = () => {
      const from = at + BigInt(R.int(2));
      const to = from + BigInt(R.pick([0, 0, 1, 3]));
      at = to + 1n;
      return { from, to, half: R.chance(0.3) };
    };
    for (let i = R.range(1, 3); i > 0; i--) {
      const fit = Array.from({ length: R.pick([1, 1, 1, 2, 3]) }, some);
      if (open === 1 && !arms.length) fit[0].from = null;
      if (open === 0 && i === 1) fit.at(-1).to = null;
      const c = R.chance(0.2) ? cond(sc, d) : null;
      arms.push([fit, expr(sc, ty, d), c]);
      if (c && R.chance(0.5)) arms.push([fit, expr(sc, ty, d), null]);
    }
    if (R.chance(0.3)) {
      const name = fresh('k');
      const inner = [...sc, { name, ty: x.ty, kind: 'val', loose: x.loose }];
      arms.splice(R.int(arms.length + 1), 0, [name, expr(inner, ty, d), cond(inner, d)]);
    }
    return { k: 'match', x, arms, d: expr(sc, ty, d), ty };
  }

  // `xs.iter().zip(ys.iter()).filter(|a, b| ..).map(|a, b| ..).sum()`, or the same over `rows[i]`. A parameter of a closure may hide a name of the
  // function, and is out of scope in the closures after it.
  function chain(sc, ty, d) {
    const all = vars(sc, isArray);
    const nested = cfg.rows ? vars(sc, (x) => x.kind === 'rows') : [];
    const a = R.pick(nested.length && R.chance(0.4) ? nested : all);
    const i = a.kind === 'rows' ? index(sc, a) : undefined;
    const other = R.chance(0.25) ? R.pick(all) : null;
    const count = !other && R.chance(0.35);
    const taken = sc.filter((x) => x.kind !== 'struct' && !isMember(x)).map((x) => x.name);
    const steps = [];
    let hand = [...(count ? [{ ty: 'usize', kind: 'loop' }] : []), { ty: a.ty }, ...(other ? [{ ty: other.ty }] : [])];
    const close = (what, body) => {
      const params = [];
      for (const x of hand) {
        const old = R.pick(['', ...taken]);
        const hides = cfg.shadow && old && R.chance(0.2) && !params.some((p) => p.name === old);
        params.push({ kind: 'val', ...x, name: hides ? old : fresh('c') });
      }
      taken.push(...params.map((p) => p.name));
      const e = body([...sc, ...params]);
      steps.push({ what, params: params.map((p) => p.name), tys: hand.map((x) => x.ty), e });
      if (what === 'map') hand = [{ ty: e.ty }];
    };
    const filter = (p) => { if (R.chance(p)) close('filter', (inner) => cond(inner, d)); };
    const map = (to) => close('map', (inner) => { const e = expr(inner, to, d); return typed(e) ? e : cast(literal(to, cfg.edge), to); });
    filter(0.4);
    if (R.chance(0.2)) map(anyTy());
    // `filter(..).count()` instead of a sum.
    const counted = ty === 'usize' && R.chance(0.5);
    if (!counted && (hand.length > 1 || hand[0].ty !== ty || R.chance(0.6))) map(ty);
    filter(counted ? 1 : 0.15);
    return { k: 'sum', arr: a.name, i, other: other?.name, count, steps, counted, ty };
  }

  // The lists and structs a helper asks for, with null for its numbers. Null if there is nothing to give it, or
  // only something that it gets as `mut` already: `h(mut s.xs, s.ys)`, but not `h(mut s, s.ys)`.
  function lent(sc, h) {
    let first = null;
    const args = h.params.map((p) => {
      if (!p.slice && !p.struct) return null;
      const from = vars(sc, (x) => x.ty === p.ty && (p.struct ? x.kind === 'struct' && (!p.mut || x.mut) : isArray(x) && (!p.mut || x.kind !== 'slice')) && !(first && inside(x.name, first)));
      const near = from.filter((x) => first && isMember(x) && x.name.split('.')[0] === first.split('.')[0]);
      const x = from.length ? R.pick(near.length && R.chance(0.7) ? near : from).name : null;
      if (p.mut) first = x;
      return x && { k: 'whole', arr: x, struct: p.struct };
    });
    return args.some((a, i) => !a && (h.params[i].slice || h.params[i].struct)) ? null : args;
  }
  const inside = (a, b) => a === b || a.startsWith(`${b}.`) || b.startsWith(`${a}.`);

  // A call that changes its first argument.
  function changing(sc, muts) {
    const calls = helpers.filter((h) => h.params[0].mut).flatMap((h) => {
      const lists = lent(sc, h);
      const numbers = muts.filter((m) => m.ty === h.params[0].ty).map((m) => m.name);
      const to = lists?.[0]?.arr ?? (lists && numbers.length ? R.pick(numbers) : null);
      return to ? [[h, lists, to]] : [];
    });
    if (!calls.length) return null;
    const [h, lists, name] = R.pick(calls);
    return { k: 'callmut', fn: h.name, name, args: h.params.slice(1).map((p, i) => lists[i + 1] ?? expr(sc, p.ty, 1)) };
  }

  // What a struct is made of: numbers, and lists that are filled or copied from another one.
  const parts = (sc, struct) => structs[struct].filter((m) => !m.struct).map((m) => {
    if (!m.list) return { path: m.path, ty: m.ty, e: m.ty === 'usize' && R.chance(0.6) ? bound(sc) : expr(sc, m.ty, 1) };
    return { path: m.path, ty: m.ty, list: true, ...newItems(sc, m.ty) };
  });
  function newItems(sc, ty) {
    const from = vars(sc, (x) => isArray(x) && x.ty === ty);
    return from.length && R.chance(0.7) ? { from: R.pick(from).name } : { e: expr(sc, ty, 0), n: R.pick([0, 1, 4, 9, 33]) };
  }
  function structStmt(sc) {
    const all = vars(sc, (x) => x.kind === 'struct' && x.mut);
    const c = R.int(100);
    if (!all.length || c < 20) {
      const old = vars(sc, (x) => x.kind === 'struct' && !isMember(x));
      const same = cfg.shadow && old.length && R.chance(0.5) ? R.pick(old) : null;
      const struct = same?.ty ?? R.pick(Object.keys(structs));
      const s = { k: 'struct', let: true, name: same?.name ?? fresh('s'), struct, parts: parts(sc, struct) };
      sc.push(...members(s.name, struct, true));
      return s;
    }
    if (c < 40) { const x = R.pick(all); return { k: 'struct', name: x.name, struct: x.ty, parts: parts(sc, x.ty) }; }
    const lists = vars(sc, (x) => x.kind === 'vec' && isMember(x));
    const a = R.pick(lists);
    if (c < 60) return { k: 'grow', arr: a.name, ty: a.ty, m: '=', ...newItems(sc, a.ty) };
    const m = R.pick(['push', 'push', 'pop', 'clear']);
    return { k: 'grow', arr: a.name, ty: a.ty, m, ...(m === 'push' ? { e: expr(sc, a.ty, 1) } : {}) };
  }

  function cond(sc, d) {
    if (cfg.logic && d > 0 && R.chance(0.3)) return { k: 'logic', op: R.pick(['&&', '||']), l: cond(sc, d - 1), r: cond(sc, d - 1), ty: 'bool' };
    if (d > 0 && R.chance(0.05)) return { k: 'not', x: cond(sc, d - 1), ty: 'bool' };
    let l = anyExpr(sc, d);
    const op = R.pick(['<', '<=', '>', '>=', '==', '!=']);
    const r = expr(sc, l.ty, Math.min(d, 1));
    // `i > 3000000000` for an `i` between two literals: with no type on either side they are `i32`, and one does not fit.
    const large = (e) => (e.k === 'lit' ? isInt(e.ty) && BigInt.asIntN(32, e.v) !== e.v : Object.values(e).flat().some((x) => x && typeof x === 'object' && large(x)));
    if (isInt(l.ty) && !typed(l) && !typed(r) && (large(l) || large(r))) l = cast(l, l.ty);
    return { k: 'cmp', op, l, r, ty: 'bool' };
  }

  function block(sc, depth, loops, n) {
    const inner = sc.slice();
    return Array.from({ length: n }, () => stmt(inner, depth, loops)).flat();
  }
  const accOp = (ty) => (cfg.compound && R.chance(0.7) ? R.pick(isInt(ty) ? ['+=', '+=', '+=', cfg.minus ? '-=' : '+=', '*=', '&=', '|=', '^='] : ['+=', '-=', '*=']) : '=');

  function stmt(sc, depth, loops) {
    const c = R.int(100);
    const muts = vars(sc, (x) => x.kind === 'mut');
    const stores = vars(sc, (x) => x.kind === 'mutslice' || x.kind === 'vec');
    if (cfg.structs && R.chance(0.2)) return [(R.chance(0.4) && changing(sc, muts)) || structStmt(sc)];
    if ((cfg.arrays || cfg.rows || cfg.methods) && R.chance(0.2)) {
      const s = list(sc, stores);
      if (s) return [s];
    }
    if (cfg.near && R.chance(0.12) && vars(sc, isArray).length) return neighbours(sc, depth, loops);
    if (cfg.near && depth > 0 && (loops === 0 || cfg.nested) && R.chance(0.12) && vars(sc, isArray).length) return [stencil(sc, loops)];
    if (c < 16 || !muts.length) {
      const ty = anyTy();
      const e = expr(sc, ty, 2);
      const old = cfg.shadow && R.chance(0.3) ? vars(sc, (x) => ['val', 'mut'].includes(x.kind) && !isMember(x)) : [];
      const x = { name: old.length ? R.pick(old).name : fresh('t'), ty, kind: R.chance(0.6) ? 'mut' : 'val' };
      sc.push(x);
      return [{ k: 'let', name: x.name, mut: x.kind === 'mut', ty, bare: typed(e) && R.chance(0.4), e }];
    }
    if (c < 34) {
      const x = R.pick(muts);
      if (cfg.shifts && isInt(x.ty) && R.chance(0.2)) { const s = shift(sc, v(x), 1); return [{ k: 'set', name: x.name, op: `${s.op}=`, e: s.r, ty: x.ty }]; }
      if (isInt(x.ty) && R.chance(0.4)) return [{ k: 'set', name: x.name, op: cfg.minus && R.chance(0.2) ? '-=' : '+=', e: num(x.ty, R.int(3)) }];
      const op = accOp(x.ty);
      const e = expr(sc, x.ty, 2);
      return [{ k: 'set', name: x.name, op, e: op === '=' && R.chance(0.5) ? bin(R.pick(['+', '-', '+']), v(x), e) : e }];
    }
    if (c < 52 && stores.length) {
      const a = R.pick(stores);
      const s = { k: 'put', arr: a.name, i: index(sc, a), op: accOp(a.ty), e: expr(sc, a.ty, 2) };
      const guarded = R.chance(cfg.guard) && s.i.ty === 'usize';
      return guarded ? [{ k: 'if', c: { k: 'cmp', op: '<', l: s.i, r: len(a), ty: 'bool' }, t: [s], e: null }] : [s];
    }
    if (c < 66) return [{ k: 'if', c: cond(sc, 1), t: block(sc, depth, loops, R.range(1, 2)), e: R.chance(0.4) ? block(sc, depth, loops, 1) : null }];
    if (c < 84 && depth > 0 && (loops === 0 || cfg.nested)) return [loop(sc, depth, loops)];
    if (c < 88 && depth > 0 && cfg.whiles) {
      const w = { name: fresh('w'), ty: 'usize', kind: 'loop' };
      const lists = vars(sc, isArray);
      const end = lists.length && R.chance(0.4) ? len(R.pick(lists)) : R.chance(0.5) ? num('usize', R.range(1, 9)) : bin('%', bound(sc), num('usize', 40));
      if (R.chance(0.6)) {
        // Counts at the end of its body, so nothing in there may start the next round.
        const [step, ahead, op] = [R.pick([1, 1, 2, 4, 5]), R.pick([0, 0, 1, 4]), R.pick(['<', '<='])];
        const at = ahead ? bin('+', v(w), num('usize', ahead)) : v(w);
        const count = { k: 'set', name: w.name, op: '+=', e: num('usize', step) };
        const body = [...block([...sc, w], depth - 1, 0, R.range(1, 3)), count];
        const first = R.chance(0.6) ? num('usize', 0) : bin('%', bound(sc), num('usize', 9));
        if (R.chance(0.4)) sc.push(w);
        return [{ k: 'let', name: w.name, mut: true, ty: 'usize', e: first }, { k: 'while', c: { k: 'cmp', op, l: at, r: end, ty: 'bool' }, body }];
      }
      return [{ k: 'let', name: w.name, mut: true, ty: 'usize', e: num('usize', 0) }, {
        k: 'while', c: { k: 'cmp', op: '<', l: v(w), r: end, ty: 'bool' },
        body: [{ k: 'set', name: w.name, op: '+=', e: num('usize', 1) }, ...block([...sc, w], depth - 1, loops + 1, R.range(1, 2))],
      }];
    }
    if (c < 91 && loops && cfg.breaks) return [{ k: 'if', c: cond(sc, 1), t: [{ k: R.pick(['brk', 'cnt']) }], e: null }];
    if (c < 93 && cfg.early) return [{ k: 'if', c: cond(sc, 1), t: [{ k: 'ret', e: expr(sc, ret, 1) }], e: null }];
    if (c < 95 && cfg.vecs) {
      const x = { name: fresh('vec'), ty: anyInt(), kind: 'vec' };
      sc.push(x);
      return [{ k: 'vec', name: x.name, ty: x.ty, e: literal(x.ty, 0), n: R.range(1, 40) }];
    }
    const arrs = vars(sc, isArray);
    if (c < 98 && cfg.parts && arrs.length) {
      // A name for a part of a slice, or a `Vec` copied from a part of anything.
      const from = R.pick(arrs);
      const copy = from.kind !== 'slice' || R.chance(0.3);
      const at = () => (R.chance(0.2) ? num('i32', -R.range(1, 5)) : R.chance(0.4) ? num('usize', R.int(6)) : bound(sc));
      const x = { name: fresh(copy ? 'vec' : 'part'), ty: from.ty, kind: copy ? 'vec' : 'slice' };
      const part = { k: 'part', name: x.name, ty: x.ty, from: from.name, copy, lo: at(), hi: at(), incl: R.chance(0.2) };
      sc.push(x);
      return [part];
    }
    const call = changing(sc, muts);
    if (call) return [call];
    const x = R.pick(muts);
    return [{ k: 'set', name: x.name, op: '=', e: expr(sc, x.ty, 2) }];
  }

  // Accesses to `xs[p]`, `xs[p + 1]` and `xs[p + 2]`, with anything in between.
  function neighbours(sc, depth, loops) {
    const a = R.pick(vars(sc, isArray));
    const ty = R.pick(['usize', 'usize', ...cfg.ints.filter((t) => !INT[t][0])]);
    const far = R.range(1, 3);
    let from = index(sc, a);
    if (a.size > far && BigInt(a.size - far) <= hi(from.ty) && R.chance(0.7)) from = bin('%', typed(from) ? from : num(from.ty, 0), num(from.ty, a.size - far));
    const p = { name: fresh('p'), ty, kind: R.chance(0.8) ? 'val' : 'mut' };
    const start = { k: 'let', name: p.name, mut: p.kind === 'mut', ty, e: from.ty === ty ? from : from.k === 'lit' ? num(ty, from.v) : cast(from, ty) };
    sc.push(p);
    // The next row: `xs[p + r]` and `xs[p + r + 1]`.
    const starts = [start];
    let r = null;
    if (R.chance(0.4)) {
      const wide = scalars(sc, ty).filter((x) => x.name !== p.name);
      r = { name: fresh('r'), ty, kind: R.chance(0.8) ? 'val' : 'mut' };
      starts.push({ k: 'let', name: r.name, mut: r.kind === 'mut', ty, e: wide.length && R.chance(0.6) ? bin('%', v(R.pick(wide)), num(ty, 5)) : num(ty, R.int(5)) });
      sc.push(r);
    }
    const base = () => (r && R.chance(0.5) ? R.chance(0.7) ? bin('+', v(p), v(r)) : bin('+', bin('*', num(ty, 2), v(r)), v(p)) : v(p));
    const at = (k) => (k ? bin('+', base(), num(ty, k)) : base());
    const inner = sc.slice();
    // `for k in 0..3 { .. xs[p + k] .. }`, mostly with nothing else in it.
    const rounds = () => {
      const k = { name: fresh('k'), ty, kind: 'loop', loose: true };
      const [lo, hi] = [R.int(2), R.range(1, far + 1)];
      const known = inner.length;
      const body = [one(R.chance(0.7) ? v(k) : bin('*', num(ty, 2), v(k)))];
      inner.length = known;
      if (R.chance(0.3)) body.push(...stmt([...inner, k], 0, loops + 1));
      return { k: 'for', v: k.name, ty, lo: num(ty, lo), hi: num(ty, hi), incl: false, body };
    };
    const one = (k) => {
      const sums = vars(inner, (x) => x.kind === 'mut' && x.ty === a.ty);
      const i = k ? bin('+', base(), k) : at(R.range(0, far));
      if (a.kind !== 'slice' && R.chance(0.5)) return { k: 'put', arr: a.name, i, op: accOp(a.ty), e: expr(inner, a.ty, 1) };
      const e = { k: 'idx', arr: a.name, i, ty: a.ty };
      if (sums.length) return { k: 'set', name: R.pick(sums).name, op: isInt(a.ty) ? '^=' : '+=', e };
      const t = { name: fresh('t'), ty: a.ty, kind: 'val' };
      inner.push(t);
      return { k: 'let', name: t.name, mut: false, ty: a.ty, e };
    };
    const body = [];
    // A statement in between may give one of the names to something else.
    const hidden = (x) => x && inner.findLast((y) => y.name === x.name) !== x;
    for (let n = R.range(2, 4); n > 0 && !hidden(p) && !hidden(r) && !hidden(a); n--) {
      const s = R.chance(0.3) ? rounds() : one();
      body.push(s.k !== 'let' && R.chance(0.2) ? { k: 'if', c: cond(inner, 1), t: [s], e: null } : s);
      if (R.chance(0.3)) body.push(...stmt(inner, Math.min(depth, 1), loops));
    }
    const fits = { k: 'cmp', op: '<', l: cast(v(p), 'usize'), r: { k: 'limit', what: 'max', args: [len(a), num('usize', far + (r ? 4 : 0))], ty: 'usize' }, ty: 'bool' };
    fits.r = bin('-', fits.r, num('usize', far + (r ? 4 : 0)));
    return [...starts, { k: 'if', c: R.chance(0.6) ? fits : { k: 'cmp', op: '>=', l: v(p), r: num(ty, 0), ty: 'bool' }, t: body, e: null }];
  }

  // A loop over places, with small loops over what lies around each of them: `xs[x + dy * 4 + dx - 1]`.
  function stencil(sc, loops) {
    const a = R.pick(vars(sc, isArray));
    const ty = R.pick(['usize', 'usize', 'i32', ...cfg.ints]);
    const x = { name: fresh('i'), ty, kind: 'loop' };
    const [rows, cols, w] = [R.range(1, 3), R.range(1, 4), R.range(1, 5)];
    // Signed rounds may start below zero: `for dx in (-1)..2`.
    const low = INT[ty][0] && R.chance(0.5) ? -R.range(1, 2) : R.int(2);
    const back = R.int(3);
    const loopOf = (k, lo, hi, body) => ({ k: 'for', v: k.name, ty, lo: num(ty, lo), hi: num(ty, hi), incl: false, body });
    const name = () => ({ name: fresh('k'), ty, kind: 'loop' });
    const t = { name: fresh('t'), ty: a.ty, kind: 'mut' };
    const inner = [...sc, x, t];
    const access = (terms, seen) => {
      const at = R.chance(0.5) ? [v(x), ...terms] : [...terms, v(x)];
      let i = at.reduce((l, r) => bin('+', l, r));
      if (back) i = bin('-', i, num(ty, back));
      const s = { k: 'set', name: t.name, op: isInt(a.ty) ? '^=' : '+=', e: { k: 'idx', arr: a.name, i, ty: a.ty } };
      const body = [R.chance(0.15) ? { k: 'if', c: cond(seen, 1), t: [s], e: null } : s];
      if (R.chance(0.2)) body.push(...stmt(seen.slice(), 0, loops + 2));
      return body;
    };
    let far;
    let small;
    if (R.chance(0.4)) {
      const k = name();
      far = (rows - 1) * w + cols - 1;
      const row = bin('*', bin('/', v(k), num(ty, cols)), num(ty, w));
      small = loopOf(k, 0, rows * cols, access([row, bin('%', v(k), num(ty, cols))], [...inner, k]));
    } else {
      const [dy, dx] = [name(), name()];
      far = (rows - 1) * w + low + cols - 1;
      const terms = rows > 1 ? [bin('*', v(dy), num(ty, w)), v(dx)] : [v(dx)];
      small = loopOf(dx, low, low + cols, access(terms, rows > 1 ? [...inner, dy, dx] : [...inner, dx]));
      if (rows > 1) small = loopOf(dy, 0, rows, [small]);
    }
    // Mostly the loop that just fits, now and then one that goes too far on either side.
    const slip = () => R.pick([0, 0, 0, 0, 0, 1, -1]);
    const lo = Math.max(0, back - Math.min(low, 0) + slip());
    const rest = num('usize', Math.max(0, far - back + slip()));
    const end = bin('-', { k: 'limit', what: 'max', args: [len(a), rest], ty: 'usize' }, rest);
    const body = [{ k: 'let', name: t.name, mut: true, ty: a.ty, e: literal(a.ty, 0) }, small];
    const outs = vars(sc, (y) => (y.kind === 'mutslice' || y.kind === 'vec') && y.ty === a.ty);
    const sums = vars(sc, (y) => y.kind === 'mut' && y.ty === a.ty);
    if (outs.length && R.chance(0.6)) body.push({ k: 'put', arr: R.pick(outs).name, i: v(x), op: '=', e: v(t) });
    else if (sums.length) body.push({ k: 'set', name: R.pick(sums).name, op: isInt(a.ty) ? '^=' : '+=', e: v(t) });
    else body.push(...stmt([...sc, x, t], 0, loops + 1));
    return { k: 'for', v: x.name, ty, lo: num(ty, lo), hi: ty === 'usize' ? end : cast(end, ty), incl: R.chance(0.05), body };
  }

  // A list that keeps its length: an array, or a `Vec` that the compiler may turn into one. Or a use of one.
  function list(sc, stores) {
    const c = R.int(100);
    const all = vars(sc, (x) => x.kind === 'rows');
    if (cfg.rows && c < 60 && all.length) {
      const a = R.pick(all);
      return { k: 'put2', arr: a.name, i: index(sc, a), j: column(sc, a), op: accOp(a.ty), e: expr(sc, a.ty, 2) };
    }
    if (cfg.methods && c < 40 && stores.length) {
      const a = R.pick(stores);
      const m = R.pick(['swap', 'swap', 'fill', 'reverse', ...(isInt(a.ty) ? ['sort'] : [])]);
      return { k: 'method', arr: a.name, m, args: m === 'swap' ? [place(sc, a), place(sc, a)] : m === 'fill' ? [expr(sc, a.ty, 1)] : [] };
    }
    const arrays = vars(sc, (x) => x.kind === 'vec' && x.n);
    if (cfg.arrays && c < 65 && arrays.length) {
      const from = R.pick(arrays);
      const to = arrays.filter((x) => x.ty === from.ty && x.n === from.n && x !== from);
      if (to.length && R.chance(0.5)) return { k: 'copyto', arr: R.pick(to).name, from: from.name, ty: from.ty };
      const x = { name: fresh('copy'), ty: from.ty, kind: 'vec', n: from.n, size: from.n };
      sc.push(x);
      return { k: 'copied', name: x.name, ty: x.ty, n: x.n, bare: R.chance(0.5), from: from.name };
    }
    return newList(sc);
  }
  function newList(sc) {
    const ty = R.chance(0.5) ? R.pick(vars(sc, isScalar)).ty : anyTy();
    const fixed = R.chance(0.6);
    if (cfg.rows && (!cfg.arrays || R.chance(0.4))) {
      const n = R.pick([1, 2, 3, 4, 8, 40]);
      const x = { name: fresh('rows'), ty, kind: 'rows', m: R.range(1, 4), size: n };
      if (fixed) x.n = n;
      sc.push(x);
      return { k: 'rows', name: x.name, ty, m: x.m, n, fixed, e: expr(sc.slice(0, -1), ty, 1) };
    }
    if (!cfg.arrays) return null;
    const from = R.chance(0.5) ? { es: Array.from({ length: R.range(1, 6) }, () => expr(sc, ty, 1)) } : { e: expr(sc, ty, 1), n: R.pick([1, 2, 3, 4, 8, 16, 33, 1030]) };
    const x = { name: fresh('arr'), ty, kind: 'vec', size: from.n ?? from.es.length };
    if (fixed) x.n = x.size;
    sc.push(x);
    return { k: 'list', name: x.name, ty, fixed, ...from };
  }

  // A loop that adds up numbers it computes from the elements at one place, or stores them there.
  function total(sc) {
    const arrs = vars(sc, isArray);
    const sums = vars(sc, (x) => x.kind === 'mut');
    if (!arrs.length || !sums.length) return loop(sc, 1, 0);
    const [a, b, x] = [R.pick(arrs), R.pick(arrs), { name: fresh('i'), ty: 'usize', kind: 'loop' }];
    const at = (from) => ({ name: fresh('t'), ty: from.ty, kind: 'val', from });
    const elems = R.chance(0.6) ? [at(a)] : [at(a), at(b)];
    const names = R.chance(0.8) ? [R.pick(sums)] : [R.pick(sums), R.pick(sums)];
    // Now and then something else in the loop reads a total, which asks for exact ones.
    const seen = [...vars(sc, (y) => isScalar(y) && (!names.includes(y) || R.chance(0.1))), x, ...elems];
    // A place that is small whatever the data is: `(t & 7) as usize`.
    const small = () => {
      const t = R.pick(elems);
      const x = isInt(t.ty) ? v(t) : cast(v(t), 'u8');
      return cast(bin('&', x, num(x.ty, R.pick([0, 1, 3, 7, 15]))), 'usize');
    };
    const amount = (ty) => {
      const tables = arrs.filter((y) => y.ty === ty);
      if (tables.length && R.chance(0.2)) return { k: 'idx', arr: R.pick(tables).name, i: small(), ty };
      if (R.chance(0.3)) return expr(seen, ty, 2);
      if (isInt(ty) && R.chance(0.3)) return num(ty, R.range(1, 20));
      const t = R.pick(elems);
      const e = t.ty === ty ? v(t) : { k: 'cast', x: v(t), ty };
      return R.chance(0.6) ? e : bin(R.pick(cfg.minus ? ['*', '+', '-'] : ['*', '+']), e, expr(seen, ty, 1));
    };
    const steps = names.map((s) => {
      const e = amount(s.ty);
      const op = cfg.minus && R.chance(0.2) ? '-' : '+';
      const step = R.chance(0.6) ? { k: 'set', name: s.name, op: `${op}=`, e } : { k: 'set', name: s.name, op: '=', e: bin(op, v(s), e) };
      return R.chance(0.3) ? { k: 'if', c: cond(seen, 1), t: [step], e: null } : step;
    });
    const stores = vars(sc, (y) => y.kind === 'mutslice' || (y.kind === 'vec' && isMember(y)));
    if (stores.length && R.chance(0.3)) { const o = R.pick(stores); steps.push({ k: 'put', arr: o.name, i: v(x), op: accOp(o.ty), e: amount(o.ty) }); }
    for (let n = stores.length && R.chance(0.35) ? R.range(1, 2) : 0; n > 0; n--) {
      const o = R.pick(stores);
      const i = small();
      const [op, e] = [cfg.minus && R.chance(0.2) ? '-' : '+', isInt(o.ty) && R.chance(0.7) ? num(o.ty, R.range(1, 20)) : amount(o.ty)];
      steps.push({ k: 'put', arr: o.name, i, ...(R.chance(0.6) ? { op: `${op}=`, e } : { op: '=', e: bin(op, { k: 'idx', arr: o.name, i: structuredClone(i), ty: o.ty }, e) }) });
    }
    const lets = elems.map((e) => ({ k: 'let', name: e.name, mut: false, ty: e.ty, bare: false, e: { k: 'idx', arr: e.from.name, i: v(x), ty: e.ty } }));
    return { k: 'for', v: x.name, ty: 'usize', lo: num('usize', R.chance(0.8) ? 0 : 1), hi: len(a), incl: false, body: [...lets, ...steps] };
  }

  // The largest and smallest floats of a list, in all the ways to write them, and now and then with something else in
  // the loop. What comes out goes where it can be seen, with the sign of a zero.
  function limits(sc) {
    const arrs = vars(sc, isArray);
    if (!arrs.length) return [loop(sc, 1, 0)];
    const floats = arrs.filter((x) => isFloat(x.ty));
    const a = R.pick(floats.length && R.chance(0.8) ? floats : arrs);
    const x = { name: fresh('i'), ty: R.chance(0.7) ? 'usize' : anyInt(), kind: 'loop' };
    const each = R.pick([1, 1, 1, 2, 3]);
    const ts = Array.from({ length: each }, () => ({ name: fresh('t'), ty: a.ty, kind: 'val' }));
    const olds = vars(sc, (y) => y.kind === 'mut' && isFloat(y.ty));
    const starts = [];
    const ms = Array.from({ length: R.pick([1, 1, 2, each, 2 * each]) }, () => {
      if (olds.length && R.chance(0.2)) return R.pick(olds);
      const m = { name: fresh('m'), ty: isFloat(a.ty) && R.chance(0.8) ? a.ty : R.pick(['f32', 'f64']), kind: 'mut' };
      const zero = lit(m.ty, 0);
      starts.push({ k: 'let', name: m.name, mut: true, ty: m.ty, e: R.chance(0.1) ? bin('/', zero, zero) : lit(m.ty, R.pick([0, 0, -0, -1, 1, 1e6, -1e6])) });
      return m;
    });
    const seen = [...sc, x, ...ts];
    const ups = R.pick([[true], [false], [true, false]]);
    const steps = ms.map((m, j) => {
      const t = v(ts[j % each]);
      const e = t.ty === m.ty ? t : { k: 'cast', x: t, ty: m.ty };
      const value = R.chance(0.6) ? e : bin(R.pick(['*', '-', '+']), e, R.chance(0.5) ? e : expr(seen, m.ty, 1));
      const up = ups[Math.floor(j / each) % ups.length];
      const larger = (l, r) => ({ k: 'cmp', op: R.chance(0.05) ? '>=' : up ? '>' : '<', l, r, ty: 'bool' });
      const smaller = (l, r) => ({ k: 'cmp', op: up ? '<' : '>', l, r, ty: 'bool' });
      const set = (y) => ({ k: 'set', name: m.name, op: '=', e: y });
      const pick = (l, r) => ({ k: 'ifx', c: R.chance(0.5) ? larger(l, r) : smaller(r, l), a: l, b: r, ty: m.ty });
      const call = (...args) => ({ k: 'limit', what: up ? 'max' : 'min', args, ty: m.ty });
      const s = R.pick([
        () => set(call(v(m), value)), () => set(call(value, v(m))), () => set(pick(v(m), value)), () => set(pick(value, v(m))),
        () => ({ k: 'if', c: R.chance(0.5) ? larger(value, v(m)) : smaller(v(m), value), t: [set(value)], e: null }),
      ])();
      return R.chance(0.05) ? { k: 'if', c: cond(seen, 1), t: [s], e: null } : s;
    });
    if (R.chance(0.1)) steps.push(...stmt([...seen, ...ms], 0, 1));
    const at = (k) => { const i = each > 1 ? bin('*', num(x.ty, each), v(x)) : v(x); return k ? bin('+', i, num(x.ty, k)) : i; };
    const lets = ts.map((t, k) => ({ k: 'let', name: t.name, mut: false, ty: t.ty, bare: R.chance(0.5), e: { k: 'idx', arr: a.name, i: at(k), ty: t.ty } }));
    const end = each > 1 ? bin('/', len(a), num('usize', each)) : len(a);
    sc.push(...ms.filter((m) => !olds.includes(m)));
    return [...starts, { k: 'for', v: x.name, ty: x.ty, lo: num(x.ty, R.chance(0.8) ? 0 : 1), hi: x.ty === 'usize' ? end : cast(end, x.ty), incl: false, body: [...lets, ...steps] }, ...shown(sc, ms)];
  }

  // Floats go where they can be seen from outside, as they are or as a whole number and the sign of a zero.
  function shown(sc, ms) {
    const outs = vars(sc, (y) => y.kind === 'mutslice' && isFloat(y.ty));
    const ints = vars(sc, (y) => y.kind === 'mut' && isInt(y.ty));
    return ms.flatMap((m, k) => {
      if (outs.length) {
        const o = R.pick(outs);
        const put = { k: 'put', arr: o.name, i: num('usize', k), op: '=', e: m.ty === o.ty ? v(m) : cast(v(m), o.ty) };
        return [{ k: 'if', c: { k: 'cmp', op: '<', l: num('usize', k), r: len(o), ty: 'bool' }, t: [put], e: null }];
      }
      if (!ints.length) return [];
      const n = R.pick(ints);
      const below = { k: 'cmp', op: '<', l: bin('/', lit(m.ty, 1), v(m)), r: lit(m.ty, 0), ty: 'bool' };
      return [{ k: 'set', name: n.name, op: '^=', e: cast(v(m), n.ty) }, { k: 'if', c: below, t: [{ k: 'set', name: n.name, op: '^=', e: num(n.ty, 1) }], e: null }];
    });
  }

  // A loop with `@lanes`: its sums, and anything else that neither looks at a sum nor ends the loop.
  function laneSums(sc) {
    const arrs = vars(sc, isArray);
    if (!arrs.length) return [loop(sc, 1, 0)];
    const floats = arrs.filter((x) => isFloat(x.ty));
    const a = R.pick(floats.length && R.chance(0.7) ? floats : arrs);
    const x = { name: fresh('i'), ty: R.chance(0.7) ? 'usize' : anyInt(), kind: 'loop' };
    // A field of a struct is no sum.
    const isSum = (y) => y.kind === 'mut' && isFloat(y.ty) && !y.name.includes('.');
    const olds = vars(sc, isSum);
    const starts = [];
    const sums = Array.from({ length: R.pick([1, 1, 2, 3]) }, () => {
      if (olds.length && R.chance(0.3)) return R.pick(olds);
      const s = { name: fresh('s'), ty: isFloat(a.ty) && R.chance(0.7) ? a.ty : R.pick(['f32', 'f64']), kind: 'mut' };
      starts.push({ k: 'let', name: s.name, mut: true, ty: s.ty, e: lit(s.ty, R.pick([0, 0, 0, -0, 1, floatValue(R, s.ty)])) });
      return s;
    });
    const each = R.pick([1, 1, 1, 2, 3]);
    const ts = Array.from({ length: each }, () => ({ name: fresh('t'), ty: a.ty, kind: 'val' }));
    // Every float that the loop adds to is a sum, so the others only have a value there.
    const others = sc.filter((y) => !sums.some((s) => s.name === y.name)).map((y) => (isSum(y) ? { ...y, kind: 'val' } : y));
    const seen = [...others, x, ...ts];
    const step = (s) => {
      const t = R.pick(ts);
      const e = t.ty === s.ty ? v(t) : cast(v(t), s.ty);
      return { k: 'set', name: s.name, op: R.chance(0.2) ? '-=' : '+=', e: R.chance(0.4) ? e : bin(R.pick(['*', '*', '+', '-']), e, R.chance(0.3) ? e : expr(seen, s.ty, 1)) };
    };
    const steps = (R.chance(0.2) ? [...sums, R.pick(sums)] : sums).map((s) => {
      const c = R.int(100);
      if (c < 15) return { k: 'if', c: cond(seen, 1), t: [step(s)], e: R.chance(0.4) ? [step(R.pick(sums))] : null };
      if (c < 22) return { k: 'for', v: fresh('k'), ty: 'usize', lo: num('usize', 0), hi: num('usize', R.range(1, 4)), incl: false, body: [step(s)] };
      return step(s);
    });
    const ends = (b, inner) => b.some((s) => s.k === 'ret' || (s.k === 'brk' && !inner) || [s.t, s.e, s.body].some((c) => Array.isArray(c) && ends(c, inner || s.k === 'for' || s.k === 'while')));
    const put = (s) => steps.splice(R.int(steps.length + 1), 0, s);
    if (R.chance(0.1)) put({ k: 'if', c: cond(seen, 1), t: [{ k: 'cnt' }], e: null });
    const stores = vars(sc, (y) => y.kind === 'mutslice');
    if (stores.length && R.chance(0.2)) { const o = R.pick(stores); put({ k: 'put', arr: o.name, i: v(x), op: '=', e: expr(seen, o.ty, 1) }); }
    if (R.chance(0.2)) { const more = stmt(seen.slice(), R.int(2), 1); if (!ends(more, false)) steps.push(...more); }
    const at = (k) => { const i = each > 1 ? bin('*', num(x.ty, each), v(x)) : v(x); return k ? bin('+', i, num(x.ty, k)) : i; };
    const lets = ts.map((t, k) => ({ k: 'let', name: t.name, mut: false, ty: t.ty, bare: R.chance(0.5), e: { k: 'idx', arr: a.name, i: at(k), ty: t.ty } }));
    const end = each > 1 ? bin('/', len(a), num('usize', each)) : len(a);
    sc.push(...sums.filter((s) => !olds.includes(s)));
    const names = [...new Set(sums.map((s) => s.name))];
    const loops = { k: 'for', lanes: names, v: x.name, ty: x.ty, lo: num(x.ty, R.chance(0.8) ? 0 : 1), hi: x.ty === 'usize' ? end : cast(end, x.ty), incl: R.chance(0.08), body: [...lets, ...steps] };
    return [...starts, loops, ...shown(sc, sums)];
  }

  // A loop that asks whether its round is at the edge: for the place it reads, or for what it does there.
  function borders(sc) {
    const arrs = vars(sc, isArray);
    if (!arrs.length || !vars(sc, (y) => y.kind === 'mut').length) return [loop(sc, 1, 0)];
    const a = R.pick(arrs);
    const ty = R.pick(['usize', 'usize', ...cfg.ints]);
    const name = (p, kind) => ({ name: fresh(p), ty, kind });
    const r = name('r', 'val');
    // One loop, or rows and what is in a row. `x` in `0..w` is the one that a question is about.
    const dims = Array.from({ length: R.chance(0.4) ? 2 : 1 }, () => [name('i', 'loop'), name('e', 'val')]);
    let [x, w] = dims[0];
    const turn = () => { [x, w] = R.pick(dims); };
    const [[x0, w0], [y0, h0] = []] = dims;
    const as = (e) => (e.ty === ty ? e : cast(e, ty));
    const some = scalars(sc, ty);
    const wide = num('usize', R.range(1, 20));
    const starts = [
      { k: 'let', name: w0.name, mut: false, ty, e: y0 ? as(wide) : as(R.chance(0.8) ? len(a) : bound(sc)) },
      ...(y0 ? [{ k: 'let', name: h0.name, mut: false, ty, e: as(bin('/', len(a), wide)) }] : []),
      { k: 'let', name: r.name, mut: false, ty, e: some.length && R.chance(0.3) ? bin('%', v(R.pick(some)), num(ty, 20)) : num(ty, R.pick([0, 1, 1, 2, 5, 12])) },
    ];
    const [one, zero] = [num(ty, 1), num(ty, 0)];
    const last = () => bin('-', v(w), one);
    const step = () => (R.chance(0.7) ? num(ty, R.pick([1, 1, 1, 2, 3])) : v(r));
    const cmp = (op, l, y) => (R.chance(0.15) ? { k: 'cmp', op: { '<': '>', '>': '<', '<=': '>=', '>=': '<=' }[op] ?? op, l: y, r: l, ty: 'bool' } : { k: 'cmp', op, l, r: y, ty: 'bool' });
    // `inside`: the answer of the rounds that are not at the edge.
    const low = (k) => R.pick([() => [cmp('>=', v(x), k), true], () => [cmp('<', v(x), k), false], () => [cmp('>', v(x), zero), true], () => [cmp('==', v(x), zero), false], () => [cmp('!=', v(x), zero), true]])();
    const high = (k) => R.pick([
      () => [cmp('<', bin('+', v(x), k), v(w)), true], () => [cmp('>=', bin('+', v(x), k), v(w)), false], () => [cmp('<', v(x), bin('-', v(w), k)), true],
      () => [cmp('==', v(x), last()), false], () => [cmp('!=', bin('+', v(x), one), v(w)), true], () => [cmp('<=', v(x), last()), true],
    ])();
    const choose = ([c, inside], far, near) => ({ k: 'ifx', c, a: inside ? far : near, b: inside ? near : far, ty });
    const limit = (what, ...args) => ({ k: 'limit', what, args, ty });
    const part = () => {
      const k = step();
      const near = R.pick([zero, v(x), last()]);
      return R.pick([
        () => choose(low(k), bin('-', v(x), k), near), () => choose(high(k), bin('+', v(x), k), near),
        () => ({ k: 'sat', l: v(x), r: k, ty }), () => limit('min', bin('+', v(x), k), last()), () => limit('min', v(w), v(x)),
        () => limit('clamp', bin(INT[ty][0] ? R.pick(['+', '-']) : '+', v(x), k), zero, last()), () => limit('max', INT[ty][0] ? bin('-', v(x), k) : v(x), R.pick([zero, v(r)])),
        () => bin('%', bin('+', v(x), k), v(w)), () => bin('%', bin('-', bin('+', v(x), v(w)), k), v(w)), () => v(x),
      ])();
    };
    const spot = (row, column) => (y0 ? bin('+', bin('*', row, v(w0)), column) : column);
    const here = () => spot(y0 && v(y0), v(x0));
    const place = () => {
      const row = y0 && ([x, w] = dims[1], part());
      [x, w] = dims[0];
      return spot(row, part());
    };
    const seen = [...sc, r, ...dims.flat()];
    const sums = vars(sc, (y) => y.kind === 'mut');
    const outs = vars(sc, (y) => y.kind !== 'slice' && isArray(y));
    const read = (to, i) => { const e = { k: 'idx', arr: a.name, i: i ?? place(), ty: a.ty }; return to === a.ty ? e : cast(e, to); };
    const act = (at) => {
      const o = R.pick(outs.length && R.chance(0.5) ? outs : sums);
      if (isArray(o)) return { k: 'put', arr: o.name, i: R.chance(0.8) ? here() : place(), op: R.chance(0.7) ? '=' : isInt(o.ty) ? '^=' : '+=', e: read(o.ty, at) };
      if (!isInt(o.ty) || R.chance(0.3)) return { k: 'set', name: o.name, op: isInt(o.ty) ? '^=' : '+=', e: read(o.ty, at) };
      // Another order of the rounds gives another number.
      return { k: 'set', name: o.name, op: '=', e: { k: 'wrap', op: '+', l: { k: 'wrap', op: '*', l: v(o), r: num(o.ty, 3), ty: o.ty }, r: read(o.ty, at), ty: o.ty } };
    };
    // `if x > 0 { .. a[i - 1] .. }`, or the row above.
    const beside = () => {
      turn();
      const [k, down] = [step(), R.chance(0.5)];
      const [c, inside] = down ? low(k) : high(k);
      const s = [act(bin(down ? '-' : '+', here(), y0 && x === y0 ? bin('*', k, v(w0)) : k))];
      return { k: 'if', c: inside ? c : { k: 'not', x: c, ty: 'bool' }, t: s, e: null };
    };
    const body = Array.from({ length: R.range(1, 3) }, () => {
      if (R.chance(0.3)) return beside();
      const s = act();
      if (R.chance(0.5)) return s;
      turn();
      const [c, d] = [low(step())[0], high(step())[0]];
      const ask = R.pick([() => c, () => d, () => ({ k: 'logic', op: R.pick(['&&', '||']), l: c, r: d, ty: 'bool' }), () => ({ k: 'not', x: d, ty: 'bool' })])();
      return { k: 'if', c: ask, t: [R.chance(0.1) ? { k: 'cnt' } : s], e: R.chance(0.3) ? [act()] : null };
    });
    if (R.chance(0.2)) body.push(...stmt(seen, R.int(2), 1));
    const over = (dim, body) => {
      [x, w] = dim;
      const far = y0 ? v(w) : as(len(a));
      return { k: 'for', v: x.name, ty, lo: R.pick([zero, zero, zero, one, v(r)]), hi: R.pick([v(w), v(w), v(w), last(), far]), incl: R.chance(0.05), body };
    };
    const columns = over(dims[0], body);
    return [...starts, y0 ? over(dims[1], [columns]) : columns];
  }

  const bound = (sc) => {
    const as = vars(sc, isArray);
    const us = scalars(sc, 'usize');
    if (as.length && R.chance(0.6)) return len(R.pick(as));
    return us.length && R.chance(0.8) ? v(R.pick(us)) : num('usize', R.range(0, 20));
  };
  function loop(sc, depth, loops) {
    const others = vars(sc, (x) => isScalar(x) && isInt(x.ty) && x.ty !== 'usize');
    let end = others.length && R.chance(0.2) ? v(R.pick(others)) : bound(sc);
    const start = end.ty !== 'usize' || R.chance(0.75) ? num(end.ty, R.chance(0.8) ? 0 : R.range(1, 3)) : bound(sc);
    const t = R.int(10);
    // Not `0..i - 1` for an `i` without a type: it is an `i32`, for which `i - 1` is -1 where a `usize` traps.
    if (t < 2 && end.k !== 'lit') end = bin(t === 1 && typed(end) ? '-' : '+', end, num(end.ty, 1));
    else if (t === 2 && end.k !== 'lit') end = bin('/', end, num(end.ty, R.range(2, 4)));
    const x = { name: fresh('i'), ty: end.ty, kind: 'loop', loose: !typed(start) && !typed(end) };
    return { k: 'for', v: x.name, ty: x.ty, lo: start, hi: end, incl: R.chance(0.12), body: block([...sc, x], depth - 1, loops + 1, R.range(1, 3)) };
  }

  const sc = top.slice();
  if (isHelper) return { name, params, ret, body: [...stmt(sc, 0, 0), ...stmt(sc, 0, 0), { k: 'ret', e: expr(sc, ret, 2) }] };
  const acc = { name: fresh('acc'), ty: ret, kind: 'mut' };
  const body = [{ k: 'let', name: acc.name, mut: true, ty: ret, e: R.chance(0.7) ? literal(ret, 0) : expr(top, ret, 0) }];
  sc.push(acc);
  if (R.chance(0.5)) body.push(...stmt(sc, 0, 0));
  if (cfg.arrays || cfg.rows) for (let i = R.int(3); i > 0; i--) body.push(newList(sc));
  if (cfg.structs) body.push(structStmt(sc));
  for (let i = R.range(1, 2); i > 0; i--) body.push(...(cfg.borders && R.chance(0.4) ? borders(sc) : cfg.limits && R.chance(0.4) ? limits(sc) : cfg.lanes && R.chance(0.4) ? laneSums(sc) : [cfg.totals && R.chance(0.5) ? total(sc) : loop(sc, 2, 0)]));
  body.push({ k: 'ret', e: scalars(sc, ret).some((x) => x.name === acc.name) && R.chance(0.7) ? v(acc) : expr(sc, ret, 1) });
  return { name, params, ret, body, pub: true };
}

/// Arguments for one call: slices of related lengths, and numbers near them.
export function genArgs(R, f, cfg) {
  // Loops of 32 iterations and more are measured, in blocks of 512.
  const len = cfg.totals && R.chance(0.15) ? R.pick([511, 512, 513, 1100]) : R.pick([0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 24, 31, 33, 40, 64, 65, 100]);
  const calm = R.chance(0.6);
  // A call in the compiler gets literals.
  const odd = f.pub && (cfg.limits || cfg.lanes) ? R.pick([0, 0, 0.02, 0.5]) : 0;
  const val = (ty) => (isInt(ty) ? intValue(R, ty, calm ? 0 : cfg.edge) : R.chance(odd) ? oddFloat(R) : floatValue(R, ty));
  return f.params.map((p) => {
    if (p.full) return pixelArg(R, p, R.chance(0.9) ? len : len + R.int(3));
    if (p.near || p.step) return pixelArg(R, p);
    if (p.slice) return Array.from({ length: R.chance(0.7) ? len : R.pick([len + 1, Math.max(0, len - 1), len * 3, 40]) }, () => val(p.ty));
    if (p.name.startsWith('n')) return BigInt(R.pick([len, len, len, Math.max(0, len - 1), len + 1, len >> 1, 0, 2]));
    if (p.name.startsWith('off')) return BigInt(R.pick([0, 0, 1, 2, len, 4294967295]));
    return val(p.ty);
  });
}

// ---- printer ----------------------------------------------------------------------------------

const PREC = { '||': 1, '&&': 3, '|': 5, '^': 7, '&': 9, '==': 11, '!=': 11, '<': 13, '<=': 13, '>': 13, '>=': 13, '<<': 15, '>>': 15, '+': 17, '-': 17, '*': 19, '/': 19, '%': 19 };

/// In front of some functions. The same text without it must do the same.
export const AVX2 = '@target(avx2) ';

/// The calls that trap as constants, each of which must be the error `CMP005`.
export function printTraps(prog) {
  return printProgram({ ...prog, fns: [], traps: prog.traps.map((e, i) => [`TRAP${i}`, e]) });
}

/// Source text. Half of the programs leave out every pair of parentheses the grammar does not need.
export function printProgram(prog) {
  const tight = prog.cfg.tightParens;
  const literal = (e) => {
    if (e.ty === 'u8' && e.v >= 32n && e.v < 127n && e.v % 3n) return `b'${String.fromCharCode(Number(e.v)).replace(/['\\]/, '\\$&')}'`;
    if (isInt(e.ty)) return e.v < 0n ? `(-${-e.v})` : String(e.v);
    const s = String(Math.abs(e.v));
    const f = /[.e]/.test(s) ? s : `${s}.0`;
    return e.v < 0 || Object.is(e.v, -0) ? `(-${f})` : f;
  };
  const infix = (e, min) => {
    const p = PREC[e.op];
    const s = `${ex(e.l, tight ? p : 99)} ${e.op} ${ex(e.r, tight ? p + 1 : 99)}`;
    return min > p ? `(${s})` : s;
  };
  const choice = (e) => `if ${ex(e.c)} { ${ex(e.a)} } else ${e.b.k === 'ifx' && tight ? choice(e.b) : `{ ${ex(e.b)} }`}`;
  // `min` is how tightly the surroundings bind; 99 asks for parentheses around any operator.
  function ex(e, min = 0) {
    switch (e.k) {
      case 'lit': return literal(e);
      case 'var': return e.name;
      case 'bin': case 'shift': case 'cmp': case 'logic': return infix(e, min);
      case 'neg': return min > 22 ? `(-${ex(e.x, 23)})` : `-${ex(e.x, 23)}`;
      case 'not': return `!(${ex(e.x)})`;
      case 'cast': return min > 21 ? `(${ex(e.x, 22)} as ${e.ty})` : `${ex(e.x, 22)} as ${e.ty}`;
      case 'idx': return `${e.arr}[${ex(e.i)}]`;
      case 'idx2': return `${e.arr}[${ex(e.i)}][${ex(e.j)}]`;
      case 'len': return `${e.arr}.len`;
      case 'whole': return e.arr;
      case 'ifx': return `(${choice(e)})`;
      case 'match': return `(match ${ex(e.x, 23)} { ${e.arms.map(([fit, a, c]) => `${fitText(fit)}${c ? ` if ${ex(c)}` : ''} => ${ex(a)}`).join(', ')}, _ => ${ex(e.d)} })`;
      case 'sat': return `${ex(e.l, 23)}.saturating_sub(${ex(e.r)})`;
      case 'wrap': return `${ex(e.l, 23)}.wrapping_${{ '+': 'add', '-': 'sub', '*': 'mul' }[e.op]}(${ex(e.r)})`;
      case 'abs': return `${ex(e.x, 23)}.abs()`;
      case 'limit': return `${e.what}_${e.ty}(${e.args.map((a) => ex(a)).join(', ')})`;
      case 'call': return `${e.fn}(${e.args.map((a) => ex(a)).join(', ')})`;
      case 'comptime': return `comptime { ${ex(e.x)} }`;
      case 'sum': return `${e.arr}${e.i ? `[${ex(e.i)}]` : ''}.iter()${e.count ? '.enumerate()' : e.other ? `.zip(${e.other}.iter())` : ''}${e.steps.map((s) => `.${s.what}(|${s.params.join(', ')}| ${ex(s.e)})`).join('')}.${e.counted ? 'count' : 'sum'}()`;
      default: throw new Error(e.k);
    }
  }
  const items = (x) => (x.from ? `copy(${x.from}[0..])` : `vec_filled(${ex(x.e)}, ${x.n})`);
  const made = (struct, way, parts) => {
    const all = prog.structs[struct].filter((m) => !m.path.includes('.')).map((m) => {
      const x = parts.find((y) => y.path === way + m.path);
      return `${m.path}: ${m.struct ? made(m.struct, `${way}${m.path}.`, parts) : m.list ? items(x) : ex(x.e)}`;
    });
    return `${struct} { ${all.join(', ')} }`;
  };
  function st(s, ind) {
    const p = '  '.repeat(ind);
    const body = (b) => `{\n${b.map((x) => st(x, ind + 1)).join('')}${p}}`;
    switch (s.k) {
      case 'let': return `${p}let ${s.mut ? 'mut ' : ''}${s.name}${s.bare ? '' : `: ${s.ty}`} = ${ex(s.e)};\n`;
      case 'vec': return `${p}let mut ${s.name}: Vec[${s.ty}] = vec_filled(${ex(s.e)}, ${s.n});\n`;
      case 'list': {
        const n = s.es?.length ?? s.n;
        const all = s.es ? `[${s.es.map((x) => ex(x)).join(', ')}]` : s.fixed ? `[${ex(s.e)}; ${n}]` : `vec_filled(${ex(s.e)}, ${n})`;
        return `${p}let mut ${s.name}: ${s.fixed ? `[${s.ty}; ${n}]` : `Vec[${s.ty}]`} = ${all};\n`;
      }
      case 'rows': {
        const row = `[${ex(s.e)}; ${s.m}]`;
        const of = `[${s.ty}; ${s.m}]`;
        return `${p}let mut ${s.name}: ${s.fixed ? `[${of}; ${s.n}] = [${row}; ${s.n}]` : `Vec[${of}] = vec_filled(${row}, ${s.n})`};\n`;
      }
      case 'copied': return `${p}let mut ${s.name}${s.bare ? '' : `: [${s.ty}; ${s.n}]`} = ${s.from};\n`;
      case 'copyto': return `${p}${s.arr} = ${s.from};\n`;
      case 'method': return `${p}${s.arr}.${s.m}(${s.args.map((a) => ex(a)).join(', ')});\n`;
      case 'struct': return `${p}${s.let ? 'let mut ' : ''}${s.name} = ${made(s.struct, '', s.parts)};\n`;
      case 'grow': return `${p}${s.arr}${s.m === '=' ? ` = ${items(s)}` : `.${s.m}(${s.e ? ex(s.e) : ''})`};\n`;
      case 'put2': return `${p}${s.arr}[${ex(s.i)}][${ex(s.j)}] ${s.op} ${ex(s.e)};\n`;
      case 'part': {
        const part = `${s.from}[${ex(s.lo, 99)}..${s.incl ? '=' : ''}${ex(s.hi, 99)}]`;
        return `${p}let ${s.copy ? `mut ${s.name}: Vec[${s.ty}] = copy(${part})` : `${s.name} = ${part}`};\n`;
      }
      case 'set': return `${p}${s.name} ${s.op} ${ex(s.e)};\n`;
      case 'put': return `${p}${s.arr}[${ex(s.i)}] ${s.op} ${ex(s.e)};\n`;
      case 'if': return `${p}if ${ex(s.c)} ${body(s.t)}${s.e ? ` else ${body(s.e)}` : ''}\n`;
      case 'for': return `${p}${s.lanes ? '@lanes ' : ''}for ${s.v} in ${ex(s.lo, 99)}..${s.incl ? '=' : ''}${ex(s.hi, 99)} ${body(s.body)}\n`;
      case 'while': return `${p}while ${ex(s.c)} ${body(s.body)}\n`;
      case 'brk': return `${p}break;\n`;
      case 'cnt': return `${p}cont;\n`;
      case 'ret': return `${p}ret ${ex(s.e)};\n`;
      case 'callmut': return `${p}${s.fn}(${[`mut ${s.name}`, ...s.args.map((a) => ex(a))].join(', ')});\n`;
      default: throw new Error(s.k);
    }
  }
  const fn = (f) => {
    const ps = f.params.map((q) => `${q.mut ? 'mut ' : ''}${q.name}: ${q.slice ? '[]' : ''}${q.ty}`).join(', ');
    return `${f.target ? AVX2 : ''}${f.pub ? 'pub ' : ''}${f.comptime ? 'comptime ' : ''}fn ${f.name}(${ps}) ${f.ret} {\n${f.body.map((s) => st(s, 1)).join('')}}\n`;
  };
  const consts = prog.traps.filter(Array.isArray).map(([name, e]) => `const ${name}: ${e.ty} = ${ex(e)};\n`);
  const structs = Object.entries(prog.structs ?? {}).map(([name, ms]) => {
    const own = ms.filter((m) => !m.path.includes('.')).map((m) => `${m.path}: ${m.struct ?? (m.list ? `Vec[${m.ty}]` : m.ty)}`);
    return `struct ${name} { ${own.join(', ')} }\n`;
  });
  return `mod fuzz;\n${structs.join('')}${[...prog.helpers, ...prog.fns].map(fn).join('\n')}${consts.join('')}`;
}

/// The same program as two files: the helpers in `shared.smp`, next to private functions with the names of the first file.
export function printInTwoFiles(prog) {
  const names = [...Object.keys(prog.structs ?? {}), ...prog.helpers.map((h) => h.name)];
  const shared = printProgram({ ...prog, helpers: [], fns: prog.helpers.map((h) => ({ ...h, pub: true })), traps: [] });
  const others = prog.fns.map((f) => `fn ${f.name}() bool { ret true; }\n`).join('');
  const text = printProgram({ ...prog, helpers: [] }).replace(/^struct .*\n/gm, '');
  return [names.length ? text.replace('\n', `\nuse shared::{${names.join(', ')}};\n`) : text, shared.replace('mod fuzz;', 'mod shared;').replace(/^struct /gm, 'pub struct ') + others];
}

// ---- interpreter ------------------------------------------------------------------------------

class Trap extends Error {}
class Budget extends Error {}
/// The program is not well formed: shrinking removed a name that is still used.
export class Invalid extends Error {}
class Ret { constructor(v) { this.v = v; } }
const BRK = Symbol('break');
const CNT = Symbol('cont');
const MAX_STEPS = 100000;

/// `(fn, args)` to the outcome in the form `WasmModule.call` reports, or null when it takes too long.
export function interpreter(prog) {
  const fns = new Map([...prog.helpers, ...prog.fns].map((f) => [f.name, f]));
  const callee = (n) => { if (!fns.has(n)) throw new Invalid(n); return fns.get(n); };
  let steps = 0;
  const step = () => { if (++steps > MAX_STEPS) throw new Budget(); };
  const fit = (t, x) => { if (isInt(t) && (x < lo(t) || x > hi(t))) throw new Trap('overflow'); return x; };
  const round = (t, x) => (t === 'f32' ? Math.fround(x) : x);
  const arith = (op, a, b, t) => {
    if (isInt(t) && (op === '/' || op === '%') && b === 0n) throw new Trap('division by zero');
    switch (op) {
      case '+': return fit(t, round(t, a + b));
      case '-': return fit(t, round(t, a - b));
      case '*': return fit(t, round(t, a * b));
      case '/': return fit(t, round(t, a / b));
      case '%': fit(t, a / b); return a % b;
      case '&': return a & b;
      case '|': return a | b;
      case '^': return a ^ b;
      default: throw new Error(op);
    }
  };
  const shift = (op, x, k, t) => {
    if (k < 0n || k >= BigInt(INT[t][1])) throw new Trap('shift amount');
    return op === '>>' ? x >> k : wrap(t, x << k);
  };
  const compare = { '<': (a, b) => a < b, '<=': (a, b) => a <= b, '>': (a, b) => a > b, '>=': (a, b) => a >= b, '==': (a, b) => a === b, '!=': (a, b) => a !== b };
  const cast = (x, from, to) => {
    if (isInt(from)) return isInt(to) ? wrap(to, x) : round(to, Number(x));
    if (isFloat(to)) return round(to, x);
    if (Number.isNaN(x)) return 0n;
    if (Math.abs(x) === Infinity) return x > 0 ? hi(to) : lo(to);
    const t = BigInt(Math.trunc(x));
    return t > hi(to) ? hi(to) : t < lo(to) ? lo(to) : t;
  };

  function run(f, args) {
    const env = f.params.flatMap((p, i) => (p.struct
      ? args[i].map((m) => ({ ...m, name: p.name + m.name }))
      : [{ name: p.name, ty: p.ty, ...(p.slice ? { data: args[i] } : { box: args[i]?.box ?? { v: args[i] } }) }]));
    const flat = (struct) => (prog.structs[struct] ?? []).filter((m) => !m.struct);
    // The members of the struct in `name`, without that name.
    const struct = (name, ty) => flat(ty).map((m) => ({ ...find(`${name}.${m.path}`, m.ty, !!m.list), name: `.${m.path}` }));
    // A list that grows makes each copy of it take longer.
    const long = (xs) => { steps += xs.length >> 3; return xs; };
    const items = (x) => (x.from ? long(find(x.from, x.ty, true).data).slice() : Array(x.n).fill(ev(x.e)));
    const row = (e) => { const a = find(e.arr, e.ty ?? e.e.ty, true); return { ty: a.ty, data: a.data[at(a, ev(e.i))] }; };
    const find = (n, ty, isData) => {
      const x = env.findLast((y) => y.name === n);
      if (!x || !!x.data !== isData || (ty && x.ty !== ty)) throw new Invalid(n);
      return x;
    };
    const at = (a, i) => { if (i < 0n || i >= BigInt(a.data.length)) throw new Trap('out of bounds'); return Number(i); };
    const ev = (e) => {
      switch (e.k) {
        case 'lit': return e.v;
        case 'var': return find(e.name, e.ty, false).box.v;
        case 'bin': return arith(e.op, ev(e.l), ev(e.r), e.ty);
        case 'shift': return shift(e.op, ev(e.l), ev(e.r), e.ty);
        case 'sat': { const n = ev(e.l) - ev(e.r); return n < lo(e.ty) ? lo(e.ty) : n > hi(e.ty) ? hi(e.ty) : n; }
        case 'wrap': { const a = ev(e.l); const b = ev(e.r); return wrap(e.ty, e.op === '+' ? a + b : e.op === '-' ? a - b : a * b); }
        case 'limit': {
          const [x, lo, hi] = e.args.map(ev);
          if (e.what === 'clamp') return x < lo ? lo : x > hi ? hi : x;
          return (e.what === 'min' ? x < lo : x > lo) ? x : lo;
        }
        case 'cmp': return compare[e.op](ev(e.l), ev(e.r));
        case 'logic': return e.op === '&&' ? ev(e.l) && ev(e.r) : ev(e.l) || ev(e.r);
        case 'not': return !ev(e.x);
        case 'neg': return fit(e.ty, -ev(e.x));
        case 'abs': { const x = ev(e.x); return fit(e.ty, x < 0n ? -x : x); }
        case 'cast': return cast(ev(e.x), e.x.ty, e.ty);
        case 'len': return BigInt(find(e.arr, null, true).data.length);
        case 'idx': { const a = find(e.arr, e.ty, true); return a.data[at(a, ev(e.i))]; }
        case 'idx2': { const a = row(e); return a.data[at(a, ev(e.j))]; }
        case 'whole': return e.struct ? struct(e.arr, e.struct) : find(e.arr, null, true).data;
        case 'ifx': return ev(e.c) ? ev(e.a) : ev(e.b);
        case 'match': {
          const x = ev(e.x);
          const depth = env.length;
          for (const [fit, body, c] of e.arms) {
            if (!fits(fit, x)) continue;
            if (typeof fit === 'string') env.push({ name: fit, ty: e.x.ty, box: { v: x } });
            const taken = !c || ev(c);
            const v = taken && ev(body);
            env.length = depth;
            if (taken) return v;
          }
          return ev(e.d);
        }
        case 'call': step(); return run(callee(e.fn), e.args.map(ev));
        case 'comptime': return ev(e.x);
        case 'sum': {
          const [whole, b] = [e.arr, e.other].map((n) => n && find(n, null, true).data);
          const a = e.i ? whole[at({ data: whole }, ev(e.i))] : whole;
          let total = 0n;
          for (let i = 0; i < Math.min(a.length, b ? b.length : a.length); i++) {
            step();
            let hand = [...(e.count ? [BigInt(i)] : []), a[i], ...(b ? [b[i]] : [])];
            const stays = e.steps.every((s) => {
              const outside = env.length;
              s.params.forEach((name, j) => env.push({ name, ty: s.tys[j], box: { v: hand[j] } }));
              const r = ev(s.e);
              env.length = outside;
              if (s.what === 'map') hand = [r];
              return s.what === 'map' || r;
            });
            if (stays) total = arith('+', total, e.counted ? 1n : hand[0], e.ty);
          }
          return total;
        }
        default: throw new Error(e.k);
      }
    };
    const store = (op, old, x, t) => (op === '=' ? x : op.length > 2 ? shift(op.slice(0, 2), old, x, t) : arith(op[0], old, x, t));
    const block = (b) => {
      const mark = env.length;
      let r;
      for (const s of b) if ((r = st(s)) !== undefined) break;
      env.length = mark;
      return r;
    };
    // Undefined when the next statement runs; otherwise BRK, CNT or a Ret.
    const st = (s) => {
      step();
      switch (s.k) {
        case 'let': { const x = ev(s.e); env.push({ name: s.name, ty: s.ty, box: { v: x } }); return undefined; }
        case 'vec': env.push({ name: s.name, ty: s.ty, data: Array(s.n).fill(s.e.v) }); return undefined;
        case 'list': env.push({ name: s.name, ty: s.ty, data: s.es ? s.es.map(ev) : Array(s.n).fill(ev(s.e)) }); return undefined;
        case 'rows': { const x = ev(s.e); env.push({ name: s.name, ty: s.ty, data: Array.from({ length: s.n }, () => Array(s.m).fill(x)) }); return undefined; }
        case 'copied': env.push({ name: s.name, ty: s.ty, data: find(s.from, s.ty, true).data.slice() }); return undefined;
        case 'copyto': { const from = find(s.from, s.ty, true).data; const to = find(s.arr, s.ty, true).data; to.splice(0, to.length, ...from); return undefined; }
        case 'method': {
          const a = find(s.arr, null, true);
          const xs = s.args.map(ev);
          long(a.data);
          if (s.m === 'swap') { const [i, j] = xs.map((x) => at(a, x)); [a.data[i], a.data[j]] = [a.data[j], a.data[i]]; }
          if (s.m === 'fill') a.data.fill(xs[0]);
          if (s.m === 'reverse') a.data.reverse();
          if (s.m === 'sort') a.data.sort((x, y) => (x < y ? -1 : x > y ? 1 : 0));
          return undefined;
        }
        case 'struct': {
          const made = s.parts.map((x) => ({ name: `${s.name}.${x.path}`, ty: x.ty, ...(x.list ? { data: items(x) } : { box: { v: ev(x.e) } }) }));
          if (s.let) env.push(...made);
          else {
            for (const x of made) {
              const to = find(x.name, x.ty, !!x.data);
              if (x.data) to.data.splice(0, to.data.length, ...x.data);
              else to.box.v = x.box.v;
            }
          }
          return undefined;
        }
        case 'grow': {
          const { data } = find(s.arr, s.ty, true);
          if (s.m === '=') { const xs = items(s); data.splice(0, data.length, ...xs); }
          if (s.m === 'push') data.push(ev(s.e));
          if (s.m === 'pop') data.pop();
          if (s.m === 'clear') data.length = 0;
          return undefined;
        }
        case 'put2': {
          const b = ev(s.e);
          const a = row(s);
          const j = at(a, ev(s.j));
          a.data[j] = store(s.op, a.data[j], b, a.ty);
          return undefined;
        }
        case 'part': {
          const { data } = find(s.from, s.ty, true);
          const n = BigInt(data.length);
          const end = (e, more) => { const x = ev(e); const y = (x < 0n ? x + n : x) + more; return Number(y < 0n ? 0n : y > n ? n : y); };
          env.push({ name: s.name, ty: s.ty, data: data.slice(end(s.lo, 0n), end(s.hi, s.incl ? 1n : 0n)) });
          return undefined;
        }
        case 'set': { const x = find(s.name, s.ty ?? s.e.ty, false); const b = ev(s.e); x.box.v = store(s.op, x.box.v, b, x.ty); return undefined; }
        case 'put': {
          const a = find(s.arr, s.e.ty, true);
          const b = ev(s.e);
          const i = at(a, ev(s.i));
          a.data[i] = store(s.op, a.data[i], b, a.ty);
          return undefined;
        }
        case 'if': return ev(s.c) ? block(s.t) : s.e ? block(s.e) : undefined;
        case 'for': {
          let i = ev(s.lo);
          const end = ev(s.hi) + (s.incl ? 1n : 0n);
          // With `@lanes` a sum is, in each round, the one of its eight parts that the round adds to.
          const adds = (b, n) => b.some((y) => (y.k === 'set' && y.name === n) || [y.t, y.e, y.body].some((c) => Array.isArray(c) && adds(c, n)));
          const sums = (s.lanes ?? []).filter((n) => adds(s.body, n)).map((n) => find(n, null, false)).map((x) => ({ x, old: x.box.v, t: Array(8).fill(0) }));
          for (let round = 0; i < end; i++, round++) {
            step();
            for (const { x, t } of sums) x.box.v = t[round % 8];
            env.push({ name: s.v, ty: s.ty, box: { v: i } });
            const r = block(s.body);
            env.pop();
            for (const { x, t } of sums) t[round % 8] = x.box.v;
            if (r === BRK) break;
            if (r instanceof Ret) return r;
          }
          for (const { x, old, t } of sums) {
            const add = (a, b) => arith('+', a, b, x.ty);
            const w = (k) => add(t[k], t[k + 4]);
            x.box.v = add(old, add(add(w(0), w(2)), add(w(1), w(3))));
          }
          return undefined;
        }
        case 'while':
          while (ev(s.c)) {
            const r = block(s.body);
            if (r === BRK) break;
            if (r instanceof Ret) return r;
          }
          return undefined;
        case 'brk': return BRK;
        case 'cnt': return CNT;
        case 'ret': return new Ret(ev(s.e));
        case 'callmut': {
          const f = callee(s.fn);
          const [p] = f.params;
          run(f, [p.struct ? struct(s.name, p.struct) : p.slice ? find(s.name, p.ty, true).data : find(s.name, p.ty, false), ...s.args.map(ev)]);
          return undefined;
        }
        default: throw new Error(s.k);
      }
    };
    const r = block(f.body);
    if (!(r instanceof Ret)) throw new Invalid('no return');
    return r.v;
  }

  return (f, args) => {
    steps = 0;
    const live = args.map((a) => (Array.isArray(a) ? a.slice() : a));
    const out = (x, ty) => (isInt(ty) && INT[ty][1] < 64 ? Number(x) : x);
    let trap = null;
    let ret;
    try {
      ret = out(run(f, live), f.ret);
    } catch (e) {
      if (e instanceof Budget) return null;
      if (!(e instanceof Trap)) throw e;
      trap = e.message;
    }
    const slices = f.params.flatMap((p, i) => (p.slice ? [{ name: p.name, mode: p.mut ? 'mut' : 'read', guard: true, data: live[i].map((x) => out(x, p.ty)) }] : []));
    return { trap, ret, slices };
  };
}

// ---- shrinking --------------------------------------------------------------------------------

/// Edits that make a function smaller. Each one applies itself when called and returns its undo.
export function* smallerFn(f) {
  if (f.target) yield () => { f.target = false; return () => { f.target = true; }; };
  const lists = [];
  const collect = (b) => { lists.push(b); for (const s of b) for (const c of [s.t, s.e, s.body]) if (Array.isArray(c)) collect(c); };
  collect(f.body);
  for (const b of lists) {
    for (let i = b.length - 1; i >= 0; i--) {
      const s = b[i];
      yield () => { b.splice(i, 1); return () => b.splice(i, 0, s); };
      for (const c of [s.t, s.e, s.body]) if (Array.isArray(c)) yield () => { b.splice(i, 1, ...c); return () => b.splice(i, c.length, s); };
    }
  }
  const slots = [];
  const visit = (o, key) => {
    const e = o[key];
    if (!e?.k) return;
    slots.push([o, key]);
    for (const n of ['l', 'r', 'x', 'c', 'a', 'b', 'i', 'j', 'd']) visit(e, n);
    e.args?.forEach((_, j) => visit(e.args, j));
    e.arms?.forEach((a) => { visit(a, 1); visit(a, 2); });
    e.steps?.forEach((s) => visit(s, 'e'));
  };
  for (const s of lists.flat()) {
    for (const n of ['e', 'c', 'i', 'j', 'lo', 'hi']) visit(s, n);
    for (const xs of [s.args, s.es]) xs?.forEach((_, j) => visit(xs, j));
    s.parts?.forEach((x) => visit(x, 'e'));
  }
  for (const [o, key] of slots) {
    const e = o[key];
    const parts = [e.l, e.r, e.x, e.a, e.b, e.i, e.d].filter((x) => x && x.ty === e.ty);
    if (e.k !== 'lit' && isInt(e.ty)) parts.push({ k: 'lit', ty: e.ty, v: 1n });
    for (const s of parts) yield () => { o[key] = s; return () => { o[key] = e; }; };
  }
}
