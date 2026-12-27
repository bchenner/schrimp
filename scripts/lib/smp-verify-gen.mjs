// Random functions with `@verify`, for scripts/fuzz-release-diff.mjs --verify: a generator and a printer.
//
// The generator keeps a rough idea of what is true on each path (`lo`, `hi`, `lt`: below a length), so
// that a good share of what it writes can be proved. Now and then it acts on an idea that is no longer
// true, or never was: after a write, across a cast, about a variable that a `let` now hides.
//
// Statements and expressions are plain objects with a kind `k`, and the same keys as in smp-random.mjs:
// `smallerFn` shrinks them. Every expression has its type `ty`.

import { fitText } from './smp-random.mjs';

export const INT = { u8: [0, 8], i8: [1, 8], u16: [0, 16], i16: [1, 16], u32: [0, 32], i32: [1, 32], u64: [0, 64], i64: [1, 64], usize: [0, 0] };
export const isInt = (t) => t in INT;
/// The limits of a type when `usize` has `word` bits.
export const lowest = (t) => (INT[t][0] ? -(1n << BigInt(INT[t][1] - 1)) : 0n);
export const highest = (t, word) => (1n << BigInt((t === 'usize' ? word : INT[t][1]) - INT[t][0])) - 1n;

const SHIFTS = ['u32', 'i32', 'u64', 'i64'];
/// `At` says nothing about its fields; `Span` promises something.
export const STRUCTS = { At: { i: 'usize', k: 'i32' }, Span: { from: 'usize', to: 'usize' } };
export const STRUCT_INV = { Span: (s) => s.from <= s.to };
const PRELUDE = 'struct At { i: usize, k: i32 }\nstruct Span { from: usize, to: usize } inv from <= to\nfn exchange[T](mut a: T, mut b: T) { std::mem::swap(mut a, mut b); }\n';

// ---- expressions ------------------------------------------------------------------------------

const lit = (ty, v) => ({ k: 'lit', ty, v: BigInt(v), lo: BigInt(v), hi: BigInt(v) });
const full = (ty) => ({ lo: lowest(ty), hi: highest(ty, 64) });
const safe = (e, ty) => e.lo >= lowest(ty) && e.hi <= highest(ty, 32);
const clip = (ty, lo, hi) => {
  const f = full(ty);
  return lo > f.hi || hi < f.lo ? f : { lo: lo < f.lo ? f.lo : lo, hi: hi > f.hi ? f.hi : hi };
};
const cmp = (op, l, r) => ({ k: 'cmp', op, l, r, ty: 'bool' });
const logic = (op, l, r) => ({ k: 'logic', op, l, r, ty: 'bool' });
const len = (a) => ({ k: 'len', arr: a.name, ty: 'usize', lo: BigInt(a.min ?? 0), hi: BigInt(a.max ?? 2 ** 32) });
const idx = (a, i) => ({ k: 'idx', arr: a.name, i, ty: a.ty, ...full(a.ty) });
const old = (x) => ({ k: 'old', x, ty: x.ty, ...full(x.ty) });
const cast = (x, ty) => {
  const f = full(ty);
  return x.ty === ty ? x : { k: 'cast', x, ty, ...(x.lo >= f.lo && x.hi <= f.hi ? { lo: x.lo, hi: x.hi } : f) };
};
const meth = (m, x, ...args) => {
  const [y] = args;
  const min = (a, b) => (a < b ? a : b);
  const max = (a, b) => (a > b ? a : b);
  const known = {
    abs: () => ({ lo: 0n, hi: max(x.hi, -x.lo) }),
    pow: () => ({ lo: x.lo < 0n ? -(max(-x.lo, x.hi) ** y.v) : x.lo ** y.v, hi: max(-x.lo, x.hi) ** y.v }),
    rem_euclid: () => ({ lo: 0n, hi: max(-y.lo, y.hi) - 1n }),
    next_power_of_two: () => ({ lo: 1n, hi: 2n * x.hi + 1n }),
    next_multiple_of: () => ({ lo: x.lo, hi: x.hi + y.hi }),
    div_ceil: () => ({ lo: 0n, hi: x.hi }),
  }[m]?.();
  if (known) return { k: 'meth', m, x, args, ty: x.ty, exact: [known.lo, known.hi], ...clip(x.ty, known.lo, known.hi) };
  const r = m === 'min' ? { lo: min(x.lo, y.lo), hi: min(x.hi, y.hi) } : m === 'max' ? { lo: max(x.lo, y.lo), hi: max(x.hi, y.hi) } : m === 'saturating_sub' ? { lo: 0n, hi: x.hi } : full(x.ty);
  return { k: 'meth', m, x, args, ty: x.ty, ...r };
};

function bin(op, l, r) {
  const ty = l.ty;
  const big = (a, b) => [a, b].map((x) => (x < 0n ? -x : x)).reduce((a, b) => (a > b ? a : b));
  let [lo, hi] = [full(ty).lo, full(ty).hi];
  const span = (xs) => { lo = xs.reduce((a, b) => (a < b ? a : b)); hi = xs.reduce((a, b) => (a > b ? a : b)); };
  if (op === '+') [lo, hi] = [l.lo + r.lo, l.hi + r.hi];
  else if (op === '-') [lo, hi] = [l.lo - r.hi, l.hi - r.lo];
  else if (op === '*') span([l.lo * r.lo, l.lo * r.hi, l.hi * r.lo, l.hi * r.hi]);
  else if (op === '/' && r.lo > 0n && r.hi > 0n) span([l.lo / r.lo, l.lo / r.hi, l.hi / r.lo, l.hi / r.hi]);
  else if (op === '%' && r.lo > 0n) [lo, hi] = [l.lo < 0n ? 1n - r.hi : 0n, l.hi < r.hi ? big(l.hi, l.lo) : r.hi - 1n];
  else if (op === '&' && l.lo >= 0n && r.lo >= 0n) [lo, hi] = [0n, l.hi < r.hi ? l.hi : r.hi];
  else if ((op === '|' || op === '^') && l.lo >= 0n && r.lo >= 0n) [lo, hi] = [0n, (1n << BigInt(big(l.hi, r.hi).toString(2).length)) - 1n];
  return { k: 'bin', op, l, r, ty, exact: [lo, hi], ...clip(ty, lo, hi) };
}
/// `l << r` or `l >> r`; with `word` it is written as `shl_T(l, r)`.
function sh(right, l, r, word = false) {
  const [lo, hi] = !right ? [full(l.ty).lo, full(l.ty).hi] : r.k === 'lit' ? [l.lo >> r.v, l.hi >> r.v] : [l.lo < 0n ? l.lo : 0n, l.hi < 0n ? 0n : l.hi];
  return { k: 'sh', right, word, l, r, ty: l.ty, lo, hi };
}

// ---- generator --------------------------------------------------------------------------------

const SCALARS = ['i', 'j', 'k', 'n', 'm', 'a', 'b', 't', 'i_1', 'xs_len', 'result'];
const ARRAYS = ['xs', 'ys', 'out'];
const OTHER = ['%=', '&=', '|=', '^=', '<<=', '>>='];

/// `nFns` functions to call and the helpers they use, all with `@verify`.
export function genVerified(R, nFns) {
  const cfg = {
    ints: R.pick([['usize', 'u32'], ['i32', 'usize', 'u8'], ['u8', 'i16', 'u32', 'i64', 'usize'], ['i8', 'u16', 'i32', 'u64', 'usize'], Object.keys(INT)]),
    near: R.pick([0, 0.04, 0.12]),
  };
  const helpers = Array.from({ length: 5 }, (_, i) => genHelper(R, cfg, `h${i}`));
  return { helpers, fns: Array.from({ length: nFns }, (_, i) => genFn(R, cfg, `f${i}`, helpers)) };
}

const verifyKind = (R) => R.pick(['bounds', 'bounds', 'bounds, arith', 'bounds, arith', 'bounds, arith', 'arith']);

// Small functions whose contracts their callers rely on. One part of each is random, so it may be wrong.
function genHelper(R, cfg, name) {
  const ty = R.pick(cfg.ints);
  const v = (n, t = ty) => ({ k: 'var', name: n, ty: t, ...full(t) });
  const u = (n) => v(n, 'usize');
  const xs = { name: 'xs', ty };
  const near = (good, bad) => (R.chance(cfg.near) ? bad : good);
  const at = (n, mode = '') => ({ name: n, ty: 'usize', mode });
  const res = (t) => v('result', t);
  const f = (params, ret, req, ens, body, more = {}) => ({ name, pub: false, verify: verifyKind(R), params, ret, req, ens, body, ...more });
  const ret = (e) => ({ k: 'ret', e });
  const c = R.range(0, 3);
  switch (R.int(12)) {
    case 0: return f([{ name: 'xs', ty, slice: true, mode: '' }, at('i')], ty, [cmp(near('<', '<='), bin('+', u('i'), lit('usize', c)), len(xs))], [], [ret(idx(xs, bin('+', u('i'), lit('usize', c))))]);
    case 1: return f([{ name: 'xs', ty, slice: true, mode: 'mut' }, at('i'), { name: 'a', ty, mode: '' }], null, [cmp('<', u('i'), len(xs))], [], [{ k: 'put', arr: 'xs', op: '=', i: u('i'), e: v('a') }]);
    case 2: return f([at('a'), at('n')], 'usize', [cmp(near('>', '>='), u('n'), lit('usize', 0))], [cmp('<', res('usize'), u('n'))], [ret(bin('%', u('a'), u('n')))]);
    case 3: return f([{ name: 'xs', ty, vec: true, mode: 'mut' }, { name: 'a', ty, mode: '' }], null, [], [cmp(near('==', '>'), len(xs), bin('+', old(len(xs)), lit('usize', 1)))], [{ k: 'push', arr: 'xs', e: v('a') }]);
    case 4: return f([{ name: 'xs', ty, vec: true, mode: 'mut' }], null, [], [cmp(near('<=', '<'), len(xs), old(len(xs)))], [{ k: R.pick(['pop', 'pop', 'clear']), arr: 'xs' }]);
    case 5: return f([at('i', 'mut'), at('n')], null, [cmp('<', u('i'), u('n'))], [cmp('<=', u('i'), u('n')), cmp(near('==', '<='), u('i'), bin('+', old(u('i')), lit('usize', 1)))], [{ k: 'set', name: 'i', op: '+=', e: lit('usize', 1) }]);
    case 6: {
      const top = lit(ty, R.range(1, 100));
      return f([{ name: 'a', ty, mode: '' }], ty, [], [logic('&&', cmp('>=', res(ty), lit(ty, 0)), cmp('<=', res(ty), top))],
        [{ k: 'if', c: cmp('<', v('a'), lit(ty, 0)), t: [ret(lit(ty, 0))] }, { k: 'if', c: cmp('>', v('a'), top), t: [ret(near(top, v('a')))] }, ret(v('a'))]);
    }
    case 7: return f([{ name: 'n', ty: 'u32', mode: '' }], 'u32', [cmp('<=', v('n', 'u32'), lit('u32', 20))], [cmp('>=', res('u32'), v('n', 'u32'))],
      [{ k: 'if', c: cmp('==', v('n', 'u32'), lit('u32', 0)), t: [ret(lit('u32', 0))] },
        { k: 'let', name: 'a', ty: 'u32', e: { k: 'call', fn: name, ty: 'u32', ...full('u32'), args: [bin('-', v('n', 'u32'), lit('u32', 1))] } },
        ret(R.chance(0.5) ? bin('+', v('n', 'u32'), lit('u32', 0)) : meth('max', v('n', 'u32'), v('a', 'u32')))], { dec: v('n', 'u32') });
    case 8: return f([{ name: 's', struct: 'Span', mode: '' }], 'usize', [], [cmp('<=', res('usize'), u('s.to'))], [ret(near(bin('-', u('s.to'), u('s.from')), bin('-', u('s.from'), u('s.to'))))]);
    case 9: return f([{ name: 's', struct: 'At', mode: 'mut' }], null, [cmp('<', u('s.i'), lit('usize', 1000))], [cmp(near('==', '<='), u('s.i'), bin('+', old(u('s.i')), lit('usize', c)))], [{ k: 'set', name: 's.i', op: '+=', e: lit('usize', c) }]);
    case 10: return f([{ name: 'i', ty, mode: 'move' }], ty, [], [cmp('==', res(ty), v('i'))], [...(R.chance(0.3 + cfg.near) ? [{ k: 'let', name: 'i', ty, e: lit(ty, c) }] : []), ret(v('i'))]);
    default: {
      const small = R.pick(['u8', 'i8', 'u16', 'u32']);
      return f([at('n')], small, [], [cmp('==', cast(res(small), 'usize'), u('n'))], [{ k: 'must', c: cmp('<=', u('n'), lit('usize', near(100, 300))) }, ret(cast(u('n'), small))]);
    }
  }
}

function genFn(R, cfg, name, helpers) {
  let ids = 0;
  const verify = verifyKind(R);
  const strict = verify.includes('arith');
  const near = (p = 1) => R.chance(cfg.near * p);
  const anyInt = () => R.pick(cfg.ints);

  // An entry of the scope: `lt` and `le` have the arrays whose length is above the value, or not below it.
  // An array has its least and greatest length and, in `ge`, the arrays that are not longer.
  const scalar = (nm, ty, kind, e = full(ty)) => ({ id: ids++, name: nm, ty, kind, lo: e.lo, hi: e.hi, lt: new Set(e.lt), le: new Set(e.le) });
  const array = (nm, ty, kind, min = 0, max = null) => ({ id: ids++, name: nm, ty, kind, array: true, min, max, ge: new Set() });
  const params = [];
  const req = [];
  const top = [];

  function addArray(mode) {
    const x = array(R.pick(ARRAYS), anyInt(), mode ? 'mutslice' : 'slice');
    if (top.some((y) => y.name === x.name)) return;
    top.push(x);
    params.push({ name: x.name, ty: x.ty, slice: true, mode });
  }
  function addScalar() {
    const x = scalar(R.pick(SCALARS), R.chance(0.5) ? 'usize' : anyInt(), 'val');
    if (top.some((y) => y.name === x.name)) return;
    top.push(x);
    params.push({ name: x.name, ty: x.ty, mode: '' });
  }
  addArray(R.chance(0.4) ? 'mut' : '');
  if (R.chance(0.5)) addArray(R.chance(0.6) ? 'mut' : '');
  for (let i = R.range(1, 4); i > 0; i--) addScalar();

  // ---- scope ----

  let sc = top;
  let written = new Set();
  let frozen = new Set();
  const last = (xs) => [...new Map(xs.map((x) => [x.name, x])).values()];
  // Rarely the generator thinks of a variable that another one hides: the program then means the other.
  const seen = () => (near(0.5) ? sc : last(sc));
  const fields = (x) => (x.struct ? Object.values(x.fields) : [x]);
  const arrays = (f = () => true) => seen().filter((x) => x.array && f(x));
  const scalars = (f = () => true) => seen().flatMap(fields).filter((x) => !x.array && !x.struct && f(x));
  const meansSame = (x) => {
    const [root, field] = x.name.split('.');
    const outer = sc.findLast((z) => z.name === root);
    const y = field ? outer?.fields?.[field] : outer;
    return !!y && !y.struct && !!y.array === !!x.array && y.ty === x.ty && !!y.view === !!x.view && (y.kind === x.kind || ['val', 'loop', 'slice'].includes(x.kind));
  };
  const pickOf = (xs) => { const ys = xs.filter(meansSame); return ys.length ? R.pick(ys) : null; };
  const v = (x) => ({ k: 'var', name: x.name, ty: x.ty, lo: x.lo, hi: x.hi, lt: x.lt, le: x.le });
  const byId = (id) => sc.flatMap(fields).find((x) => x.id === id);

  const forget = (x) => {
    if (x.array) {
      Object.assign(x, { min: 0, max: null, ge: new Set() });
      for (const y of sc.flatMap(fields)) for (const s of [y.lt, y.le, y.ge]) s?.delete(x.id);
    } else {
      Object.assign(x, full(x.ty), { lt: new Set(), le: new Set() });
    }
  };
  const wrote = (x) => { written.add(x.id); if (!near()) forget(x); };
  const copy = (x) => {
    if (x.struct) return { ...x, fields: Object.fromEntries(Object.entries(x.fields).map(([f, y]) => [f, copy(y)])) };
    return x.array ? { ...x, ge: new Set(x.ge) } : { ...x, lt: new Set(x.lt), le: new Set(x.le) };
  };
  // Runs `body` in a scope of its own. What it wrote is not known afterwards.
  function nested(body, before = () => {}) {
    const [outer, outerWritten] = [sc, written];
    sc = outer.map(copy);
    written = new Set();
    before();
    const r = body();
    const w = written;
    [sc, written] = [outer, outerWritten];
    for (const id of w) { const x = byId(id); if (x) wrote(x); }
    return r;
  }

  // ---- facts ----

  const below = (x, arr) => { x.lt.add(arr.id); x.le.add(arr.id); for (const y of sc) if (y.ge?.has(arr.id)) { x.lt.add(y.id); x.le.add(y.id); } if (arr.min < 1) arr.min = 1; if (arr.max !== null && BigInt(arr.max) <= x.hi) x.hi = BigInt(arr.max) - 1n; };
  const narrow = (x, lo, hi) => { if (lo !== null && lo > x.lo && lo <= x.hi) x.lo = lo; if (hi !== null && hi < x.hi && hi >= x.lo) x.hi = hi; };
  const small = (ty) => BigInt(R.pick([1, 2, 3, 4, 7, 8, 15, 16, 60, 100]));

  // A condition, what is known when it holds, and what is known when it does not.
  function test() {
    const none = () => {};
    const a = pickOf(arrays());
    const x = pickOf(scalars());
    const k = R.int(100);
    if (a && x && k < 45) {
      const e = x.ty === 'usize' ? v(x) : cast(v(x), 'usize');
      const plus = R.chance(0.15) ? R.range(1, 3) : 0;
      const l = plus ? bin('+', e, lit('usize', plus)) : e;
      const signed = INT[x.ty][0] && !near();
      const yes = () => { below(x, a); if (signed) narrow(x, 0n, null); if (plus) a.min = Math.max(a.min, plus + 1); };
      if (R.chance(0.2)) return { c: signed ? logic('||', cmp('<', v(x), lit(x.ty, 0)), cmp('>=', l, len(a))) : cmp(near() ? '>' : '>=', l, len(a)), yes: none, no: yes };
      const c = cmp(near() ? '<=' : '<', l, len(a));
      return { c: signed ? logic('&&', cmp('>=', v(x), lit(x.ty, 0)), c) : c, yes, no: none };
    }
    if (a && k < 60) {
      const n = Number(small());
      if (R.chance(0.3)) return { c: cmp('<', len(a), lit('usize', n)), yes: () => { a.max = n - 1; }, no: () => { a.min = Math.max(a.min, n); } };
      return { c: cmp(near() ? '>=' : '>', len(a), lit('usize', n)), yes: () => { a.min = Math.max(a.min, n + 1); }, no: () => { a.max = n; } };
    }
    if (x && k < 90) {
      const n = small();
      const e = near(2) ? v(x) : x;
      if (near(3)) {
        // Says something about the low bits only.
        const to = anyInt();
        return { c: cmp('<', cast(v(x), to), lit(to, n)), yes: () => narrow(x, lowest(x.ty), n - 1n), no: none };
      }
      if (e === x && R.chance(0.3)) return { c: cmp('>=', v(x), lit(x.ty, n)), yes: () => narrow(x, n, null), no: () => narrow(x, null, n - 1n) };
      if (INT[x.ty][0] && R.chance(0.6)) return { c: logic('&&', cmp('>=', v(x), lit(x.ty, 0)), cmp('<=', v(x), lit(x.ty, n))), yes: () => narrow(x, 0n, n), no: none };
      return { c: cmp('<', v(x), lit(x.ty, n)), yes: () => narrow(x, null, n - 1n), no: () => narrow(x, n, null) };
    }
    const y = x && pickOf(scalars((z) => z.ty === x.ty && z.id !== x.id));
    if (y) return { c: cmp(R.pick(['<', '<=']), v(x), v(y)), yes: () => { for (const id of y.lt) x.lt.add(id); for (const id of y.le) x.le.add(id); narrow(x, null, y.hi); }, no: none };
    const e = anyE(1);
    return { c: cmp(R.pick(['<', '==', '!=', '>=']), e, lit(e.ty, R.int(4))), yes: none, no: none };
  }

  // ---- expressions ----

  // An index that should be in range, or null.
  function index(a) {
    const ok = scalars((x) => x.lt.has(a.id));
    const ways = [];
    const use = (x) => (x.ty === 'usize' ? v(x) : cast(v(x), 'usize'));
    if (ok.length) {
      const x = pickOf(ok);
      if (x) {
        ways.push(use(x), use(x), use(x));
        if (R.chance(0.3)) ways.push(bin('/', use(x), lit('usize', R.range(1, 3))), bin('-', bin('-', len(a), lit('usize', 1)), use(x)), meth('saturating_sub', use(x), lit('usize', R.int(4))));
        if (near()) ways.push(bin('+', use(x), lit('usize', 1)));
      }
    }
    const inside = pickOf(scalars((x) => x.lo >= 0n && x.hi < BigInt(a.min)));
    if (inside) ways.push(use(inside), use(inside));
    if (a.min > 0) {
      const any = pickOf(scalars());
      ways.push(lit('usize', near() ? a.min : R.int(a.min)));
      if (any) {
        const e = use(any);
        const bits = 31 - Math.clz32(a.min);
        ways.push(bin('%', e, len(a)), bin('&', e, lit('usize', 2 ** bits - 1)), meth('min', e, bin('-', len(a), lit('usize', 1))));
        if (any.ty !== 'usize' && !strict) ways.push(cast(bin('%', v(any), lit(any.ty, Math.min(a.min, 100))), 'usize'));
        const width = INT[any.ty][1];
        if (width && !INT[any.ty][0] && bits > 0 && bits < width) ways.push(cast(sh(true, v(any), lit('u32', width - bits), SHIFTS.includes(any.ty) && R.chance(0.5)), 'usize'));
      }
    }
    return ways.length ? R.pick(ways) : null;
  }
  // `xs[from..to]` as an argument, and what is known about it. An end may lie outside `xs`.
  function part(a, mut) {
    const n = pickOf(scalars((x) => x.ty === 'usize' && x.le.has(a.id)));
    const i = R.int(a.min + 1);
    const j = R.range(i, a.min);
    const [from, to, min] = R.pick([
      [lit('usize', i), lit('usize', j + (near(2) ? R.range(1, 3) : 0)), j - i],
      [lit('usize', i), len(a), a.min - i],
      [lit('usize', 0), n ? v(n) : len(a), n ? Number(n.lo < 99n ? n.lo : 99n) : a.min],
      [lit('usize', near() ? 1 : 0), lit('i32', -1), Math.max(0, a.min - 1)],
      ...(near(2) ? [[lit('i32', -2), len(a), Math.min(2, a.min)], [anyE(0), anyE(0), 0]] : []),
    ]);
    return { e: { k: 'part', arr: a.name, ty: `[]${a.ty}`, a: from, b: to, mut }, min };
  }

  const wraps = { '+': 'wrapping_add', '-': 'wrapping_sub', '*': 'wrapping_mul' };
  // `l op r`, changed so that it does not overflow if it has to be proved.
  function arith(op, l, r) {
    if ((op === '/' || op === '%') && r.lo <= 0n) r = R.chance(0.5) ? lit(l.ty, R.range(1, 9)) : meth('max', r, lit(l.ty, 1));
    const e = bin(op, l, r);
    const fits = e.exact[0] >= lowest(e.ty) && e.exact[1] <= highest(e.ty, 32);
    if (!strict || fits || !wraps[op] || near()) return e;
    if (R.chance(0.4) && l.lo >= 0n && r.lo >= 0n && op !== '-') return bin(op, bin('%', l, lit(l.ty, 10)), bin('&', r, lit(l.ty, 7)));
    return meth(wraps[op], l, r);
  }
  // A method that stops on some numbers. One that overflows does so in debug builds only, so it is written
  // where `arith` promises that it does not.
  function stops(ty, d) {
    const signed = INT[ty][0];
    const m = R.pick(!strict ? ['rem_euclid', 'div_euclid'] : signed ? ['abs', 'pow', 'rem_euclid', 'div_euclid'] : ['pow', 'rem_euclid', 'next_power_of_two', 'next_multiple_of', 'div_ceil']);
    let x = expr(ty, d - 1);
    const y = m === 'pow' ? lit('u32', R.int(4)) : near() ? expr(ty, 0) : R.chance(0.6) ? lit(ty, R.range(1, 9)) : meth('max', expr(ty, 0), lit(ty, 1));
    const make = () => meth(m, x, ...(['abs', 'next_power_of_two'].includes(m) ? [] : [y]));
    const e = make();
    const fits = e.exact ? e.exact[0] >= lowest(ty) && e.exact[1] <= highest(ty, 32) : x.lo > lowest(ty) || y.lo > 0n;
    if (fits || !strict || near()) return e;
    x = signed ? bin('%', x, lit(ty, 5)) : bin('&', x, lit(ty, 3));
    return make();
  }
  // `l << k` or `l >> k`. The amount has a type of its own.
  function shift(right, l) {
    const width = INT[l.ty][1] || 32;
    const x = pickOf(scalars());
    const r = near() && x ? v(x)
      : x && R.chance(0.4) ? (R.chance(0.5) || INT[x.ty][0] ? bin('&', v(x), lit(x.ty, 7)) : bin('%', v(x), lit(x.ty, width)))
        : lit(R.pick(['u32', 'i32', l.ty]), R.int(width));
    return sh(right, l, r, SHIFTS.includes(l.ty) && r.ty === 'u32' && R.chance(0.3));
  }
  // What `x op= e` makes of `x`, for an operator that does not overflow.
  function compound(op, x) {
    if (op === '<<=' || op === '>>=') return { ...shift(op === '>>=', x), word: false };
    return bin(op[0], x, op === '%=' ? lit(x.ty, R.range(near() ? 0 : 1, 9)) : expr(x.ty, 1));
  }
  const value = (ty) => {
    const f = { lo: lowest(ty), hi: highest(ty, 32) };
    return lit(ty, R.chance(0.1) ? R.pick([f.lo, f.hi, f.hi - 1n]) : R.pick([0, 1, 2, 3, 5, 10, R.int(100)]));
  };
  function anyE(d) { const x = pickOf(scalars()); return x ? (R.chance(0.5) ? v(x) : expr(x.ty, d)) : value(anyInt()); }

  // An expression of type `ty` that does not trap, if the ideas in scope are right.
  function expr(ty, d) {
    const x = pickOf(scalars((y) => y.ty === ty));
    const k = R.int(100);
    if (d <= 0) {
      if (x && k < 70) return v(x);
      const a = ty === 'usize' && k < 85 && pickOf(arrays());
      return a ? len(a) : value(ty);
    }
    if (k < 12) return x ? v(x) : value(ty);
    if (k < 34) {
      const a = pickOf(arrays((y) => y.ty === ty)) ?? pickOf(arrays());
      if (a) {
        const i = index(a);
        if (i) return a.ty === ty ? idx(a, i) : to(idx(a, i), ty);
        return guarded(ty, d);
      }
    }
    if (k < 60) return arith(R.pick(['+', '-', '*', '+', '-', '/', '%']), expr(ty, d - 1), expr(ty, d - 1));
    if (k < 64) return bin(R.pick(['&', '|', '^']), expr(ty, d - 1), expr(ty, d - 1));
    if (k < 74) return to(anyE(d - 1), ty);
    if (k < 80) return guarded(ty, d);
    if (k < 84 && R.chance(0.3)) return stops(ty, d);
    if (k < 84) {
      const m = R.pick(['min', 'max', 'min', 'max', 'wrapping_add', 'wrapping_sub', 'wrapping_mul', 'saturating_add']);
      return { ...meth(m, expr(ty, d - 1), expr(ty, d - 1)), word: m.startsWith('m') && R.chance(0.5) };
    }
    if (k < 87 && ty === 'usize') return meth('saturating_sub', expr(ty, d - 1), expr(ty, d - 1));
    if (k < 90) return shift(R.chance(0.6), expr(ty, d - 1));
    if (k < 93 && INT[ty][0]) { const e = expr(ty, d - 1); if (!strict || e.lo > lowest(ty) || near()) return { k: 'neg', x: e, ty, ...clip(ty, -e.hi, -e.lo) }; }
    if (k < 96) {
      const y = pickOf(scalars());
      if (y) {
        const n = BigInt(R.int(4));
        const [from, to] = R.pick([[n, n], [n, n], [n, n + BigInt(R.range(1, 4))], [n + 1n, null], [null, n]]);
        const t = R.chance(0.3) ? test() : null;
        const arm = nested(() => expr(ty, d - 1), () => {
          const z = byId(y.id);
          narrow(z, from, to);
          for (const a of sc) if (a.array && from !== null && to !== null && a.min > Number(to)) z.lt.add(a.id);
          t?.yes();
        });
        // Without a condition, the other arm has the numbers that are left over.
        const rest = () => { if (!t && to === null) narrow(byId(y.id), null, from - 1n); if (!t && from === null) narrow(byId(y.id), to + 1n, null); };
        const last = to !== null && near() ? to + 1n : to;
        return { k: 'match', x: v(y), ty, ...full(ty), arms: [[[{ from, to: last }], arm, t?.c]], d: nested(() => expr(ty, d - 1), rest) };
      }
    }
    return call(ty) ?? (x ? v(x) : value(ty));
  }
  // To another type. Under `arith` a cast must keep the value.
  function to(e, ty) {
    if (!strict || safe(e, ty) || near()) return cast(e, ty);
    if (e.lo >= 0n) return cast(bin('%', e, lit(e.ty, highest(ty, 32) < 100n ? 100 : 101)), ty);
    return cast(bin('&', meth('max', e, lit(e.ty, 0)), lit(e.ty, 63)), ty);
  }
  function guarded(ty, d) {
    const t = test();
    const a = nested(() => expr(ty, d - 1), t.yes);
    const b = nested(() => expr(ty, d - 1), t.no);
    return { k: 'ifx', c: t.c, a, b, ty, lo: a.lo < b.lo ? a.lo : b.lo, hi: a.hi > b.hi ? a.hi : b.hi };
  }

  // A call of a helper that returns `ty`, with arguments that should satisfy its `req`.
  function call(ty) {
    const hs = helpers.filter((h) => h.ret === ty && !h.params.some((p) => p.mode === 'mut'));
    if (!hs.length) return null;
    const h = R.pick(hs);
    const [p, q] = h.params;
    const out = (args, more) => ({ k: 'call', fn: h.name, args, ty, ...full(ty), ...more });
    if (p.slice) {
      const a = pickOf(arrays((x) => x.ty === p.ty));
      if (a && a.min > 0 && R.chance(0.4)) {
        const { e, min } = part(a, false);
        if (min > 0 || near()) return out([e, lit('usize', R.int(min + 1))]);
      }
      const i = a && index(a);
      return i ? out([{ k: 'arr', name: a.name }, i]) : null;
    }
    if (p.struct) {
      const s = pickOf(seen().filter((x) => x.struct === p.struct));
      return s ? out([{ k: 'arr', name: s.name }]) : null;
    }
    if (q) {
      const a = pickOf(arrays((x) => x.min > 0));
      return out([expr('usize', 0), a ? len(a) : lit('usize', R.range(1, 9))], a ? { lt: new Set([a.id]), le: new Set([a.id]) } : {});
    }
    if (h.dec) return out([lit('u32', R.int(20))]);
    const e = expr(p.ty, 1);
    // A variable that goes to a `move` parameter is gone afterwards.
    return out([p.mode === 'move' && e.k === 'var' ? bin('+', e, lit(e.ty, 0)) : e]);
  }

  // ---- statements ----

  const mutables = () => scalars((x) => x.kind === 'mut' && (!frozen.has(x.id) || near()));
  const store = (x, e) => { written.add(x.id); if (!near()) Object.assign(x, { lo: e.lo, hi: e.hi, lt: new Set(e.lt), le: new Set(e.le) }); };
  const declare = (x) => { sc.push(x); return x; };

  function leave(loop) {
    if (loop && R.chance(0.6)) return R.chance(0.5) ? { k: 'brk' } : !loop.step ? { k: 'cnt' } : loop.step() ? [loop.step(), { k: 'cnt' }] : { k: 'brk' };
    return { k: 'ret', e: result() };
  }
  const ret = anyInt();
  const result = () => expr(ret, 1);

  function block(n, loop, depth) {
    const out = [];
    for (let i = 0; i < n; i++) {
      const s = stmt(loop, depth);
      if (s) out.push(...[s].flat());
      if (['brk', 'cnt', 'ret'].includes(out.at(-1)?.k)) break;
    }
    return out;
  }

  function stmt(loop, depth) {
    const k = R.int(100);
    if (k < 18) return letStmt();
    if (k < 34) {
      // A store, plain or compound.
      const a = pickOf(arrays((x) => x.kind !== 'slice'));
      const i = a && index(a);
      if (!i) return letStmt();
      if (R.chance(0.2)) {
        const op = R.pick(OTHER);
        return { k: 'put', arr: a.name, op, i, ty: a.ty, e: compound(op, idx(a, i)).r };
      }
      const op = R.pick(['=', '=', '+=', '-=', '*=', '/=']);
      if (op === '=') return { k: 'put', arr: a.name, op, i, e: expr(a.ty, 2) };
      if (op === '/=') return { k: 'put', arr: a.name, op, i, e: lit(a.ty, R.range(near() ? 0 : 1, 9)) };
      const e = strict ? lit(a.ty, R.range(1, 3)) : expr(a.ty, 1);
      const s = { k: 'put', arr: a.name, op, i, e };
      if (!strict || near(3)) return s;
      const x = idx(a, i);
      return { k: 'if', c: logic('&&', cmp('<', x, lit(a.ty, 40)), cmp('>', x, lit(a.ty, 3))), t: [s] };
    }
    if (k < 46) {
      const x = pickOf(mutables());
      if (!x) return letStmt();
      if (R.chance(0.2)) {
        const op = R.pick(OTHER);
        const e = compound(op, v(x));
        store(x, e);
        return { k: 'set', name: x.name, op, ty: x.ty, e: e.r };
      }
      const op = R.pick(['=', '=', '+=', '-=', '*=']);
      let e = expr(x.ty, op === '=' ? 2 : 1);
      if (op === '=') { store(x, e); return { k: 'set', name: x.name, op, e }; }
      let b = bin(op[0], v(x), e);
      if (strict && (b.exact[0] < lowest(x.ty) || b.exact[1] > highest(x.ty, 32)) && !near(2)) {
        e = arith(op[0], v(x), e);
        store(x, e);
        return { k: 'set', name: x.name, op: '=', e };
      }
      store(x, b);
      return { k: 'set', name: x.name, op, e };
    }
    if (k < 62 && depth > 0) {
      const t = test();
      if (R.chance(0.3)) {
        // Leaves when the test holds: what is known from then on is the other half.
        const s = { k: 'if', c: t.c, t: [nested(() => leave(loop), t.yes)].flat() };
        t.no();
        return s;
      }
      const s = { k: 'if', c: t.c, t: nested(() => block(R.range(1, 3), loop, depth - 1), t.yes) };
      if (R.chance(0.3)) s.e = nested(() => block(R.range(1, 2), loop, depth - 1), t.no);
      return s;
    }
    if (k < 65 && depth > 0) {
      // A `let` whose value comes from two blocks that also change variables.
      const t = test();
      const ty = anyInt();
      const s = { k: 'ilet', c: t.c, name: '', ty };
      const side = () => { const list = block(R.range(1, 2), null, 0).filter((x) => x.k !== 'ret'); return [list, expr(ty, 1)]; };
      [s.t, s.a] = nested(side, t.yes);
      [s.body, s.b] = nested(side, t.no);
      s.name = declare(scalar(R.pick(SCALARS), ty, 'val')).name;
      return s;
    }
    if (k < 67 && depth > 0) {
      const x = pickOf(scalars());
      if (!x) return letStmt();
      const n = BigInt(R.int(5));
      const same = () => { const z = byId(x.id); z.lo = z.hi = n; for (const a of sc) if (a.array && a.min > Number(n)) z.lt.add(a.id); };
      return { k: 'mst', i: v(x), of: n, t: nested(() => block(R.range(1, 2), loop, depth - 1), same), body: nested(() => block(R.range(1, 2), loop, depth - 1)) };
    }
    if (k < 74 && depth > 0) return forLoop(depth);
    if (k < 81 && depth > 0) return whileLoop(depth);
    if (k < 86) return vec();
    if (k < 89) return struct();
    if (k < 93) return callMut() ?? letStmt();
    if (k < 95 && depth > 0) return { k: 'blk', body: nested(() => block(R.range(1, 3), loop, depth - 1)) };
    if (k < 96) {
      // What `assert` lets through is known.
      const t = test();
      t.yes();
      return { k: 'must', c: t.c };
    }
    return k < 98 ? claim() : change() ?? letStmt();
  }

  // Something other than an assignment that puts another value into a variable.
  function change() {
    const trade = (x, y) => ({ k: 'swap', fn: R.pick(['std::mem::swap', 'exchange']), ty: x.ty, a: { k: x.array ? 'arr' : 'var', name: x.name, ty: x.ty }, b: { k: x.array ? 'arr' : 'var', name: y.name, ty: x.ty } });
    const free = (x) => (x.kind === 'vec' || x.view) && !frozen.has(x.id);
    const a = R.chance(0.5) && pickOf(arrays(free));
    const b = a && pickOf(arrays((x) => free(x) && x.name !== a.name && x.ty === a.ty && x.kind === a.kind));
    if (b) {
      const [p, q] = [a, b].map(({ min, max }) => ({ min, max }));
      const old = near();
      for (const x of [a, b]) { written.add(x.id); if (!old) forget(x); }
      if (!old) { Object.assign(a, q); Object.assign(b, p); }
      return trade(a, b);
    }
    const plain = (f) => pickOf(mutables().filter((x) => !x.name.includes('.') && f(x)));
    const x = plain((y) => y.ty === 'u8');
    if (x && R.chance(0.5)) { wrote(x); return { k: 'letter', name: x.name, up: R.chance(0.4) }; }
    const y = plain(() => true);
    if (!y) return null;
    const z = R.chance(0.5) && plain((u) => u.name !== y.name && u.ty === y.ty);
    if (z) { wrote(y); wrote(z); return trade(y, z); }
    const e = expr(y.ty, 1);
    if (reads(e, y.name)) return null;
    store(y, e);
    return { k: 'set', name: y.name, op: '=', into: true, e };
  }

  function letStmt() {
    const ty = R.chance(0.4) ? 'usize' : anyInt();
    const e = expr(ty, 2);
    const x = scalar(R.pick(SCALARS), ty, R.chance(0.5) ? 'mut' : 'val', e);
    declare(x);
    return { k: 'let', name: x.name, ty, mut: x.kind === 'mut', e };
  }
  function vec() {
    const a = pickOf(arrays((x) => x.kind === 'vec' && !frozen.has(x.id)));
    if (a && R.chance(0.7)) {
      written.add(a.id);
      const k = R.int(10);
      if (k < 6) { a.min += 1; if (a.max !== null) a.max += 1; return { k: 'push', arr: a.name, e: expr(a.ty, 1) }; }
      const min = a.min;
      if (!near()) { forget(a); a.min = k < 9 ? Math.max(0, min - 1) : 0; }
      return { k: k < 9 ? 'pop' : 'clear', arr: a.name };
    }
    const from = R.chance(0.3) && pickOf(arrays());
    if (from) {
      // A part of an array, or a copy of one. Nothing may write to an array while a part of it is in use.
      const { e, min } = part(from, false);
      const view = from.kind === 'slice' && R.chance(0.6);
      const x = array(R.pick(ARRAYS), from.ty, view ? 'slice' : 'vec', min);
      x.view = view;
      declare(x);
      return { k: 'cut', name: x.name, ty: x.ty, view, e };
    }
    const n = R.chance(0.6) ? lit('usize', R.range(0, 9)) : expr('usize', 0);
    const ty = anyInt();
    const s = { k: 'vec', name: R.pick(ARRAYS), ty, e: expr(ty, 0), n };
    const x = array(s.name, ty, 'vec', Number(n.lo < 1000n ? n.lo : 0n), n.k === 'lit' ? Number(n.v) : null);
    declare(x);
    if (n.k === 'var') { const y = scalars((z) => z.name === n.name)[0]; if (y) y.le.add(x.id); }
    return s;
  }
  function struct() {
    const kind = R.pick(['At', 'Span']);
    const name = R.pick(['s', 'p', 'i']);
    const [f, g] = Object.keys(STRUCTS[kind]);
    const ex = [expr(STRUCTS[kind][f], 1), expr(STRUCTS[kind][g], 1)];
    if (kind === 'Span' && !near()) ex[1] = meth('max', ex[1], ex[0]);
    const entry = { id: ids++, name, struct: kind, fields: {} };
    [f, g].forEach((n, i) => { entry.fields[n] = scalar(`${name}.${n}`, STRUCTS[kind][n], kind === 'At' ? 'mut' : 'val', ex[i]); });
    declare(entry);
    return { k: 'slet', name, struct: kind, args: ex };
  }
  function callMut() {
    const hs = helpers.filter((x) => x.params[0].mode === 'mut');
    if (!hs.length) return null;
    const h = R.pick(hs);
    const p = h.params[0];
    // While `f` may write to a variable, its other arguments cannot read it. They are made before.
    const s = (name, ...args) => {
      const out = [];
      const own = args.map((e) => {
        if (!reads(e, name)) return e;
        const x = scalar(R.pick(SCALARS), e.ty, 'val', e);
        if (x.name === name || args.some((y) => reads(y, x.name))) return lit(e.ty, 0);
        declare(x);
        out.push({ k: 'let', name: x.name, ty: x.ty, mut: false, e });
        return v(x);
      });
      return [...out, { k: 'do', fn: h.name, args: [{ k: 'arr', name, mut: true }, ...own] }];
    };
    if (p.vec) {
      const a = pickOf(arrays((x) => x.kind === 'vec' && x.ty === p.ty && !frozen.has(x.id)));
      if (!a) return null;
      const [min, max] = [a.min, a.max];
      wrote(a);
      if (h.params.length > 1) { a.min = min + 1; return s(a.name, expr(p.ty, 0)); }
      a.max = max;
      return s(a.name);
    }
    if (p.slice) {
      const a = pickOf(arrays((x) => x.kind !== 'slice' && x.ty === p.ty));
      if (a && a.min > 0 && R.chance(0.4)) {
        const { e, min } = part(a, true);
        const x = expr(p.ty, 0);
        return min > 0 || near() ? { k: 'do', fn: h.name, args: [e, lit('usize', R.int(min + 1)), reads(x, a.name) ? lit(p.ty, 1) : x] } : null;
      }
      const i = a && index(a);
      return i ? s(a.name, i, expr(p.ty, 0)) : null;
    }
    if (p.struct) {
      const x = pickOf(seen().filter((y) => y.struct === p.struct));
      if (!x || x.fields.i.hi > 900n) return null;
      const hi = x.fields.i.hi;
      wrote(x.fields.i);
      wrote(x.fields.k);
      x.fields.i.hi = hi + 3n;
      return s(x.name);
    }
    const x = pickOf(scalars((y) => y.kind === 'mut' && y.ty === 'usize' && !y.name.includes('.') && y.lt.size > 0 && !frozen.has(y.id)));
    if (!x) return null;
    const a = byId(R.pick([...x.lt]));
    if (!a?.array || !meansSame(a)) return null;
    wrote(x);
    x.le.add(a.id);
    return s(x.name, len(a));
  }
  // `proof_assert` of something that should be true.
  function claim() {
    const a = pickOf(arrays());
    const x = a && pickOf(scalars((y) => y.lt.has(a.id)));
    if (x) return { k: 'claim', c: cmp('<', x.ty === 'usize' ? v(x) : cast(v(x), 'usize'), len(a)) };
    const y = pickOf(scalars((z) => z.hi < full(z.ty).hi && z.hi <= highest(z.ty, 32)));
    return y ? { k: 'claim', c: cmp('<=', v(y), lit(y.ty, y.hi)) } : null;
  }

  // The body of a loop may write only some variables; those are unknown when a round begins.
  function loopBody(before, n, loop, depth) {
    const wasFrozen = frozen;
    const free = sc.flatMap(fields).filter((x) => (['mut', 'vec'].includes(x.kind) || x.view) && !frozen.has(x.id));
    const may = free.filter(() => R.chance(0.6));
    frozen = new Set([...frozen, ...free.filter((x) => !may.includes(x)).map((x) => x.id)]);
    const body = nested(() => block(n, loop, depth - 1), () => {
      for (const x of may) if (!near()) forget(byId(x.id));
      before();
    });
    for (const x of may) wrote(x);
    frozen = wasFrozen;
    return body;
  }

  function forLoop(depth) {
    const a = pickOf(arrays());
    let [lo, hi, incl, lt] = [lit('usize', R.pick([0, 0, 0, 1, 2])), null, false, []];
    const k = R.int(100);
    const n = pickOf(scalars((x) => x.ty === 'usize' && x.le.size > 0));
    if (a && k < 45) { hi = len(a); lt = [a.id]; }
    else if (n && k < 70) { hi = v(n); incl = near() || (n.lt.size > 0 && R.chance(0.3)); lt = [...(incl && !near() ? n.lt : n.le)]; }
    else {
      const ty = anyInt();
      const top = highest(ty, 32);
      incl = R.chance(0.5);
      hi = R.chance(0.3) && top < 300n ? cast(lit('i64', top), ty) : cast(lit('i64', R.int(20)), ty);
      lo = R.chance(0.3) ? expr(ty, 0) : lit(ty, INT[ty][0] ? R.range(-3, 2) : hi.hi === top ? top - 3n : 0n);
    }
    const x = scalar(R.pick(SCALARS), hi.ty, 'loop', { lo: lo.lo, hi: incl ? hi.hi : hi.hi - 1n > lo.lo ? hi.hi - 1n : lo.lo });
    const s = { k: 'for', v: x.name, ty: x.ty, lo, hi, incl, invs: [] };
    // Something that goes up at most once in each round.
    const count = hi.k === 'len' && lo.v === 0n && a.name !== x.name && R.chance(0.3) && scalar(R.pick(SCALARS), 'usize', 'mut', { lo: 0n, hi: 0n });
    const counts = count && count.name !== x.name;
    const wasFrozen = frozen;
    const arr = a?.id;
    if (counts) {
      declare(count);
      frozen = new Set([...frozen, count.id]);
      s.invs.push(cmp(near() ? '<' : '<=', v(count), v(x)));
    }
    s.body = loopBody(() => {
      declare(x);
      for (const id of lt) { const b = byId(id); if (b) below(x, b); }
      if (counts) { const c = byId(count.id); Object.assign(c, full('usize')); below(c, byId(arr)); }
    }, R.range(1, 4), {}, depth);
    frozen = wasFrozen;
    if (!counts) return s;
    if (s.body.some((y) => y.name && ['let', 'vec', 'cut', 'slet', 'ilet'].includes(y.k))) s.body = [{ k: 'blk', body: s.body }];
    s.body.push({ k: 'if', c: nested(() => test()).c, t: [{ k: 'set', name: count.name, op: near() ? '=' : '+=', e: lit('usize', 1) }] });
    written.add(count.id);
    forget(count);
    count.le.add(arr);
    return [{ k: 'let', name: count.name, ty: 'usize', mut: true, e: lit('usize', 0) }, s];
  }

  // A counter that goes up to an end, or a write position that never passes it.
  function whileLoop(depth) {
    const a = pickOf(arrays());
    const n = pickOf(scalars((x) => x.ty === 'usize' && x.le.size > 0 && x.kind !== 'mut'));
    const x = scalar(R.pick(SCALARS), a || n ? 'usize' : anyInt(), 'mut', { lo: 0n, hi: 0n });
    const arr = a ?? (n && byId([...n.le][0]));
    if (arr && arr.name === x.name) return null;
    const end = n && R.chance(0.4) && n.name !== x.name ? v(n) : arr ? len(arr) : lit(x.ty, R.range(1, 30));
    const step = R.chance(0.85) ? 1 : 2;
    const out = [{ k: 'let', name: x.name, ty: x.ty, mut: true, bare: end.k === 'len' && R.chance(0.3), e: lit(x.ty, 0) }];
    declare(x);
    const more = () => ({ k: 'set', name: x.name, op: '+=', e: lit(x.ty, step) });
    const w = { k: 'while', c: cmp('<', v(x), end), invs: [] };
    if (step === 1 && R.chance(0.7)) w.invs.push(cmp(near() ? '<' : '<=', v(x), end));
    if (R.chance(0.4)) w.dec = bin('-', end, v(x));
    const count = step === 1 && R.chance(0.4) && x.ty === 'usize' && scalar(R.pick(SCALARS), 'usize', 'mut', { lo: 0n, hi: 0n });
    const counts = count && count.name !== x.name && ![end.name, arr?.name].includes(count.name);
    if (counts) {
      out.push({ k: 'let', name: count.name, ty: 'usize', mut: true, e: lit('usize', 0) });
      declare(count);
      w.invs.push(cmp('<=', v(count), v(x)));
    }
    const known = (y) => { const z = byId(y.id); if (!z) return; Object.assign(z, full(z.ty)); narrow(z, 0n, end.hi - 1n > 0n ? end.hi - 1n : 0n); const ids = end.k === 'len' ? [arr.id] : end.lt ? [...end.le] : []; for (const id of ids) { const b = byId(id); if (b) below(z, b); } };
    const wasFrozen = frozen;
    frozen = new Set([...frozen, x.id, ...(counts ? [count.id] : [])]);
    w.body = loopBody(() => { known(x); if (counts) known(count); }, R.range(1, 3), { step: () => meansSame(byId(x.id)) && more() }, depth);
    frozen = wasFrozen;
    // A `let` in the body may hide the counter, which has to go up all the same.
    if (w.body.some((y) => y.name && ['let', 'vec', 'cut', 'slet', 'ilet'].includes(y.k))) w.body = [{ k: 'blk', body: w.body }];
    if (counts) w.body.push({ k: 'if', c: nested(() => test()).c, t: [{ k: 'set', name: count.name, op: '+=', e: lit('usize', 1) }] });
    w.body.push(more());
    out.push(w);
    for (const y of counts ? [x, count] : [x]) {
      written.add(y.id);
      forget(y);
      if (w.invs.length && !(end.k === 'len' && !arr)) for (const id of end.k === 'len' ? [arr.id] : end.le ?? []) y.le.add(id);
    }
    return out;
  }

  // ---- the function ----

  for (let i = R.pick([0, 1, 1, 2, 2, 3]); i > 0; i--) {
    const a = R.pick(top.filter((x) => x.array));
    const x = pickOf(scalars());
    const k = R.int(10);
    const b = top.find((y) => y.array && y !== a);
    if (k < 2 && b) { req.push(cmp(R.pick(['<=', '==']), len(a), len(b))); b.ge.add(a.id); }
    else if (k < 5 && x) {
      const e = x.ty === 'usize' ? v(x) : cast(v(x), 'usize');
      const c = cmp(k < 4 ? '<' : '<=', e, len(a));
      req.push(INT[x.ty][0] && !near() ? logic('&&', cmp('>=', v(x), lit(x.ty, 0)), c) : c);
      if (k < 4) below(x, a); else x.le.add(a.id);
      if (INT[x.ty][0]) narrow(x, 0n, null);
    } else if (k < 8) { const n = R.pick([1, 2, 4, 8, 16]); req.push(cmp('>=', len(a), lit('usize', n))); a.min = Math.max(a.min, n); }
    else if (x) { const t = test(); req.push(t.c); t.yes(); }
  }
  const body = block(R.range(2, 5), null, 3);
  const f = { name, pub: true, verify, params, ret, req, ens: [], body };
  if (body.at(-1)?.k !== 'ret') {
    const e = R.chance(0.5) ? result() : expr(ret, 2);
    body.push({ k: 'ret', e });
    const r = { k: 'var', name: 'result', ty: ret, ...full(ret) };
    if (R.chance(0.35) && !params.some((p) => p.name === 'result')) {
      const a = e.lt && top.find((x) => e.lt.has(x.id));
      if (a && ret === 'usize') f.ens.push(cmp('<', r, len(a)));
      else if (e.hi <= highest(ret, 32)) f.ens.push(cmp('<=', r, lit(ret, e.hi)));
      if (e.lo >= 0n && INT[ret][0]) f.ens.push(cmp('>=', r, lit(ret, 0)));
    }
  }
  return f;
}

// ---- printer ----------------------------------------------------------------------------------

/// The source text. `marks` gets the first and last position of every statement and contract.
export function printVerified(prog, marks = []) {
  let out = `mod fuzz;\n${PRELUDE}`;
  // For a place that gives plain numbers no type, or another one.
  const typed = (e) => {
    if (!bare(e)) return ex(e);
    if (e.k === 'lit') return `(${ex(e)} as ${e.ty})`;
    const own = { k: 'typed', e };
    if (e.k === 'match') return ex({ ...e, arms: e.arms.map(([fit, a, c], i) => [fit, i ? a : { ...own, e: a }, c]) });
    return ex(e.k === 'bin' ? { ...e, l: { ...own, e: e.l } } : e.k === 'neg' ? { ...e, x: { ...own, e: e.x } } : { ...e, a: { ...own, e: e.a } });
  };
  const ex = (e) => {
    switch (e.k) {
      case 'lit': return e.v < 0n ? `(-${-e.v})` : String(e.v);
      case 'var': return e.name;
      case 'arr': return `${e.mut ? 'mut ' : ''}${e.name}`;
      case 'typed': return typed(e.e);
      case 'cmp': return `(${bare(e.r) ? typed(e.l) : ex(e.l)} ${e.op} ${ex(e.r)})`;
      case 'bin': case 'logic': return `(${ex(e.l)} ${e.op} ${ex(e.r)})`;
      case 'neg': return `(-${ex(e.x)})`;
      case 'not': return `!(${ex(e.x)})`;
      case 'old': return `old(${ex(e.x)})`;
      case 'cast': return `(${e.x.k === 'lit' && e.x.v >= lowest(e.ty) && e.x.v <= highest(e.ty, 32) ? ex(e.x) : typed(e.x)} as ${e.ty})`;
      case 'sh': return e.word ? `sh${e.right ? 'r' : 'l'}_${e.ty}(${ex(e.l)}, ${ex(e.r)})` : `(${typed(e.l)} ${e.right ? '>>' : '<<'} ${ex(e.r)})`;
      case 'part': return `${e.mut ? 'mut ' : ''}${e.arr}[${[e.a, e.b].map((x) => (x.k === 'lit' && x.v < 1n << 31n ? ex(x) : typed(x))).join('..')}]`;
      // The outermost operator of an index is the one that a proof about the index removes the check of.
      case 'idx': return `${e.arr}[${ex(e.i).replace(/^\((.*)\)$/s, (all, x) => (balanced(x) ? x : all))}]`;
      case 'len': return `${e.arr}.len`;
      // `min_u32(a, b)` is `a.min(b)`.
      case 'meth': if (e.word) return `${e.m}_${e.ty}(${[e.x, ...e.args].map((a) => ex(a)).join(', ')})`;
        return `${typed(e.x)}.${e.m}(${e.args.map(ex).join(', ')})`;
      case 'ifx': return `(if ${ex(e.c)} { ${ex(e.a)} } else { ${ex(e.b)} })`;
      case 'match': return `(match ${ex(e.x)} { ${e.arms.map(([fit, a, c]) => `${fitText(fit)}${c ? ` if ${ex(c)}` : ''} => ${ex(a)}`).join(', ')}, _ => ${ex(e.d)} })`;
      case 'call': return `${e.fn}(${e.args.map(ex).join(', ')})`;
      default: throw new Error(e.k);
    }
  };
  const mark = (of, list, write) => { const start = out.length; write(); marks.push({ of, list, start, end: out.length }); };
  function st(s, ind) {
    const p = '  '.repeat(ind);
    const body = (b, value) => {
      out += '{\n';
      for (const x of b) mark(x, b, () => st(x, ind + 1));
      if (value) out += `${p}  ${ex(value)}\n`;
      out += `${p}}`;
    };
    out += p;
    switch (s.k) {
      case 'let': out += `let ${s.mut ? 'mut ' : ''}${s.name}${s.bare ? '' : `: ${s.ty}`} = ${ex(s.e)};`; break;
      case 'vec': out += `let mut ${s.name}: Vec[${s.ty}] = vec_filled(${ex(s.e)}, ${ex(s.n)});`; break;
      case 'cut': out += s.view ? `let mut ${s.name} = ${ex(s.e)};` : `let mut ${s.name}: Vec[${s.ty}] = copy(${ex(s.e)});`; break;
      case 'slet': out += `let mut ${s.name}: ${s.struct} = ${s.struct} { ${Object.keys(STRUCTS[s.struct]).map((f, i) => `${f}: ${ex(s.args[i])}`).join(', ')} };`; break;
      case 'swap': out += `${s.fn}(mut ${s.a.name}, mut ${s.b.name});`; break;
      case 'letter': out += `${s.name} = ${s.name}.to_ascii_${s.up ? 'upper' : 'lower'}case();`; break;
      case 'set': out += s.into ? `let old = std::mem::replace(mut ${s.name}, ${typed(s.e)});` : `${s.name} ${s.op} ${ex(s.e)};`; break;
      case 'put': out += `${ex({ k: 'idx', arr: s.arr, i: s.i })} ${s.op} ${ex(s.e)};`; break;
      case 'push': out += `${s.arr}.push(${ex(s.e)});`; break;
      case 'pop': case 'clear': out += `${s.arr}.${s.k}();`; break;
      case 'if': out += `if ${ex(s.c)} `; body(s.t); if (s.e) { out += ' else '; body(s.e); } break;
      case 'ilet':
        out += `let ${s.name}: ${s.ty} = if ${ex(s.c)} `;
        body(s.t, s.a);
        out += ' else ';
        body(s.body, s.b);
        out += ';';
        break;
      case 'mst': out += `match ${ex(s.i)} { ${s.of} => `; body(s.t); out += ', _ => '; body(s.body); out += ' }'; break;
      case 'for': case 'while':
        out += s.k === 'for' ? `for ${s.v} in ${s.ty !== 'i32' && bare(s.hi) ? typed(s.lo) : ex(s.lo)}..${s.incl ? '=' : ''}${ex(s.hi)}` : `while ${ex(s.c)}`;
        for (const c of s.invs) mark(c, s.invs, () => { out += `\n${p}  inv ${ex(c)}`; });
        if (s.dec) out += `\n${p}  decreases ${ex(s.dec)}`;
        out += `\n${p}`;
        body(s.body);
        break;
      case 'blk': body(s.body); break;
      case 'brk': out += 'break;'; break;
      case 'cnt': out += 'cont;'; break;
      case 'ret': out += `ret ${ex(s.e)};`; break;
      case 'do': out += `${s.fn}(${s.args.map(ex).join(', ')});`; break;
      case 'claim': out += `proof_assert(${ex(s.c)});`; break;
      case 'must': out += `assert(${ex(s.c)}, "stop");`; break;
      default: throw new Error(s.k);
    }
    out += '\n';
  }
  for (const f of [...prog.helpers, ...prog.fns]) {
    out += '\n';
    mark(f, null, () => {
      const type = (q) => q.struct ?? `${q.slice ? '[]' : ''}${q.vec ? `Vec[${q.ty}]` : q.ty}`;
      out += `@verify(${f.verify})\n${f.pub ? 'pub ' : ''}fn ${f.name}(${f.params.map((q) => `${q.mode ? `${q.mode} ` : ''}${q.name}: ${type(q)}`).join(', ')})${f.ret ? ` ${f.ret}` : ''}\n`;
      for (const [word, list] of [['req', f.req], ['ens', f.ens]]) for (const c of list) mark(c, list, () => { out += `  ${word} ${ex(c)}\n`; });
      if (f.dec) out += `  decreases ${ex(f.dec)}\n`;
      out += '{\n';
      for (const s of f.body) mark(s, f.body, () => st(s, 1));
      out += '}\n';
    });
  }
  return out;
}
/// Only numbers without a type.
const bare = (e) => e.k === 'lit' || (e.k === 'bin' && bare(e.l) && bare(e.r)) || (e.k === 'neg' && bare(e.x)) || (e.k === 'ifx' && bare(e.a) && bare(e.b)) || (e.k === 'match' && [e.d, ...e.arms.map(([, a]) => a)].every(bare));
/// Whether `e` reads the array or the variable `name`.
export const reads = (e, name) => !!e && typeof e === 'object' && !(e instanceof Set) && (e.arr === name || ((e.k === 'var' || e.k === 'arr') && e.name.split('.')[0] === name) || Object.values(e).some((x) => reads(x, name)));
const balanced = (s) => {
  let d = 0;
  for (const c of s) { if (c === '(') d++; if (c === ')' && --d < 0) return false; }
  return d === 0;
};
