// Runs the functions of smp-verify-gen.mjs and checks what `smp check` proved about them. It follows
// SPEC.md and shares no code with the compiler.
//
// `Wrong` is the finding: an index out of range, an overflow under `arith`, a contract that is false, at a
// place where the compiler accepted the proof. It does not depend on what the program does afterwards.

import { fits } from './smp-random.mjs';
import { INT, STRUCTS, STRUCT_INV, highest, lowest } from './smp-verify-gen.mjs';

/// A proof was wrong.
export class Wrong extends Error {}
/// The program is not well formed: something that is still used was removed.
export class Invalid extends Error {}
class Trap extends Error {}
class Budget extends Error {}
/// A contract that has no value here, such as one that divides by zero.
class NoValue extends Error {}
class Ret { constructor(v) { this.v = v; } }
const BRK = Symbol('break');
const CNT = Symbol('cont');
const MAX_STEPS = 20000;
const MAX_DEPTH = 60;

const compare = { '<': (a, b) => a < b, '<=': (a, b) => a <= b, '>': (a, b) => a > b, '>=': (a, b) => a >= b, '==': (a, b) => a === b, '!=': (a, b) => a !== b };
const whole = { '+': (a, b) => a + b, '-': (a, b) => a - b, '*': (a, b) => a * b, '/': (a, b) => a / b, '%': (a, b) => a % b, '&': (a, b) => a & b, '|': (a, b) => a | b, '^': (a, b) => a ^ b };

/// `(f, args)` to `{ met, trap, ret, slices }`, or null when it takes too long. `usize` has `word` bits.
/// `met` says whether the arguments satisfy `req`; if they do not, a broken promise only shows as a trap.
export function verifier(prog, word) {
  const fns = new Map([...prog.helpers, ...prog.fns].map((f) => [f.name, f]));
  const callee = (n) => { if (!fns.has(n)) throw new Invalid(n); return fns.get(n); };
  const bits = (t) => (t === 'usize' ? word : INT[t][1]);
  const wrap = (t, v) => (INT[t][0] ? BigInt.asIntN(bits(t), v) : BigInt.asUintN(bits(t), v));
  const inside = (t, x) => x >= lowest(t) && x <= highest(t, word);
  let steps = 0;
  let depth = 0;
  let met = true;
  const step = () => { if (++steps > MAX_STEPS) throw new Budget(); };
  // Something that the compiler proved cannot happen.
  const broken = (what) => { throw met ? new Wrong(what) : new Trap(what); };
  // The same for what no build looks at while it runs.
  const promise = (ok, what) => { if (!ok && met) broken(what); };

  function run(f, args, only = false) {
    if (++depth > MAX_DEPTH) throw new Budget();
    // `arith` includes `bounds`.
    const strict = f.verify.includes('arith');
    let env = f.params.map((p, i) => (p.slice || p.vec ? { name: p.name, ty: p.ty, arr: args[i] } : p.struct ? { name: p.name, struct: p.struct, fields: args[i] } : { name: p.name, ty: p.ty, box: args[i] }));
    const entry = env.map((x) => (x.arr ? { ...x, arr: { data: x.arr.data.slice() } } : x.fields ? { ...x, fields: { ...x.fields } } : { ...x, box: { ...x.box } }));
    const find = (n) => { const x = env.findLast((y) => y.name === n); if (!x) throw new Invalid(n); return x; };
    const array = (n, ty, cell = false) => { const x = find(n); if (!x.arr || (ty && x.ty !== ty)) throw new Invalid(n); return cell ? x.arr : x.arr.data; };
    // A variable or a field, to read and to write.
    const place = (n, ty) => {
      const [root, field] = n.split('.');
      const x = find(root);
      if (field) {
        if (!x.fields || STRUCTS[x.struct][field] !== ty) throw new Invalid(n);
        return { get: () => x.fields[field], set: (v) => { x.fields[field] = v; } };
      }
      if (!x.box || x.ty !== ty) throw new Invalid(n);
      return { get: () => x.box.v, set: (v) => { x.box.v = v; } };
    };
    // Contracts are about whole numbers: nothing in them overflows.
    let spec = false;
    const overflow = (what) => { if (strict) broken(`overflow in \`${f.name}\`: ${what}`); throw new Trap('overflow'); };
    // `index` is set for the outermost operator of an index: a proved index loses that check.
    const arith = (op, a, b, t, index = false) => {
      if ((op === '/' || op === '%') && b === 0n) { if (spec) throw new NoValue(); broken(`division by zero in \`${f.name}\``); }
      const x = whole[op](a, b);
      if (spec || inside(t, op === '%' ? a / b : x)) return x;
      if (index) broken(`overflow in the index \`${a} ${op} ${b}\` in \`${f.name}\``);
      return overflow(`${a} ${op} ${b} as ${t}`);
    };
    const shift = (right, x, k, t) => {
      if (k < 0n || k >= BigInt(bits(t))) { if (spec) throw new NoValue(); return overflow(`shift of ${t} by ${k}`); }
      return right ? x >> k : wrap(t, x << k);
    };
    // `xs[a..b]`: its first element and its length. An end is cut off; a negative one counts from the back.
    const part = (e) => {
      const { data } = array(e.arr, e.ty.slice(2), true);
      const n = BigInt(data.length);
      const end = (x) => { const y = x < 0n ? x + n : x; return Number(y < 0n ? 0n : y > n ? n : y); };
      const from = end(ev(e.a));
      return { data, from, len: Math.max(0, end(ev(e.b)) - from) };
    };
    const at = (name, ty, i) => {
      const data = array(name, ty);
      const x = i.k === 'bin' ? arith(i.op, ev(i.l), ev(i.r), i.ty, true) : ev(i);
      if (x >= 0n && x < BigInt(data.length)) return [data, Number(x)];
      if (spec) throw new NoValue();
      return broken(`\`${name}[${x}]\` with length ${data.length} in \`${f.name}\``);
    };
    const kept = (m, t, x) => (spec || inside(t, x) ? x : overflow(`${x} out of \`${m}\` as ${t}`));
    const method = (m, t, x, [y]) => {
      switch (m) {
        case 'min': return x < y ? x : y;
        case 'max': return x > y ? x : y;
        case 'wrapping_add': return wrap(t, x + y);
        case 'wrapping_sub': return wrap(t, x - y);
        case 'wrapping_mul': return wrap(t, x * y);
        case 'saturating_add': case 'saturating_sub': {
          const s = m === 'saturating_add' ? x + y : x - y;
          return s < lowest(t) ? lowest(t) : s > highest(t, word) ? highest(t, word) : s;
        }
        case 'abs': return kept(m, t, x < 0n ? -x : x);
        case 'pow': return kept(m, t, x ** y);
        case 'next_power_of_two': { let n = 1n; while (n < x) n *= 2n; return kept(m, t, n); }
        case 'rem_euclid': case 'div_euclid': case 'next_multiple_of': case 'div_ceil': {
          const r = arith('%', x, y, t);
          const rem = r < 0n ? r + (y < 0n ? -y : y) : r;
          if (m === 'rem_euclid') return rem;
          if (m === 'div_euclid') return (x - rem) / y;
          return m === 'div_ceil' ? x / y + (r ? 1n : 0n) : kept(m, t, r ? x + y - r : x);
        }
        default: throw new Error(m);
      }
    };
    function ev(e) {
      switch (e.k) {
        case 'lit': return e.v;
        case 'var': return place(e.name, e.ty).get();
        case 'bin': { const a = ev(e.l); return arith(e.op, a, ev(e.r), e.ty); }
        case 'cmp': { const a = ev(e.l); return compare[e.op](a, ev(e.r)); }
        case 'logic': return e.op === '&&' ? ev(e.l) && ev(e.r) : ev(e.l) || ev(e.r);
        case 'not': return !ev(e.x);
        case 'neg': { const x = -ev(e.x); return spec || inside(e.ty, x) ? x : overflow(`-(${-x}) as ${e.ty}`); }
        case 'cast': {
          const x = ev(e.x);
          promise(spec || !strict || inside(e.ty, x), `\`${x} as ${e.ty}\` changes the value in \`${f.name}\``);
          return wrap(e.ty, x);
        }
        case 'sh': { const x = ev(e.l); return shift(e.right, x, ev(e.r), e.ty); }
        case 'len': return BigInt(array(e.arr).length);
        case 'idx': { const [data, i] = at(e.arr, e.ty, e.i); return data[i]; }
        case 'meth': { const x = ev(e.x); return method(e.m, e.ty, x, e.args.map(ev)); }
        case 'ifx': return ev(e.c) ? ev(e.a) : ev(e.b);
        case 'match': { const x = ev(e.x); return ev(e.arms.find(([fit, , c]) => fits(fit, x) && (!c || ev(c)))?.[1] ?? e.d); }
        case 'call': return call(e);
        case 'old': {
          const now = env;
          env = entry;
          try { return ev(e.x); } finally { env = now; }
        }
        default: throw new Error(e.k);
      }
    }
    // Null when the contract has no value.
    const holds = (c) => {
      const was = spec;
      spec = true;
      try { return ev(c); } catch (e) { if (e instanceof NoValue) return null; throw e; } finally { spec = was; }
    };
    const must = (c, what) => promise(holds(c) !== false, `${what} is false in \`${f.name}\``);
    function call(e) {
      step();
      const g = callee(e.fn);
      if (e.args.length !== g.params.length) throw new Invalid(e.fn);
      const back = [];
      const vals = e.args.map((a, i) => {
        const p = g.params[i];
        if (a.k === 'part') {
          if (!p.slice || a.ty !== `[]${p.ty}`) throw new Invalid(e.fn);
          const x = part(a);
          const own = { data: x.data.slice(x.from, x.from + x.len) };
          if (a.mut) back.push(() => own.data.forEach((y, j) => { x.data[x.from + j] = y; }));
          return own;
        }
        if (a.k !== 'arr') { if (p.ty !== a.ty || p.slice || p.vec || p.mode === 'mut') throw new Invalid(e.fn); return { v: ev(a) }; }
        const x = find(a.name);
        if (p.struct) { if (x.struct !== p.struct) throw new Invalid(e.fn); return p.mode === 'mut' ? x.fields : { ...x.fields }; }
        if (p.slice || p.vec) { if (!x.arr || x.ty !== p.ty) throw new Invalid(e.fn); return x.arr; }
        if (!x.box || x.ty !== p.ty) throw new Invalid(e.fn);
        return x.box;
      });
      try {
        const r = run(g, vals);
        depth--;
        return r;
      } finally {
        for (const f of back) f();
      }
    }
    const block = (b, value) => {
      const mark = env.length;
      let r;
      for (const s of b) if ((r = st(s)) !== undefined) break;
      if (value && r === undefined) r = ev(value);
      env.length = mark;
      return r;
    };
    const store = (op, get, x, t) => (op === '=' ? x : op === '<<=' || op === '>>=' ? shift(op === '>>=', get(), x, t) : arith(op[0], get(), x, t));
    const measure = (s, prev) => {
      const m = holds(s.dec);
      if (m === null) return prev;
      promise(m >= 0n, `\`decreases\` is ${m} in \`${f.name}\``);
      promise(prev === null || m < prev, `\`decreases\` goes from ${prev} to ${m} in \`${f.name}\``);
      return m;
    };
    // Undefined when the next statement runs; otherwise BRK, CNT or a Ret.
    function st(s) {
      step();
      switch (s.k) {
        case 'let': env.push({ name: s.name, ty: s.ty, box: { v: ev(s.e) } }); return undefined;
        case 'vec': {
          const x = ev(s.e);
          const n = ev(s.n);
          if (n > 4096n) throw new Budget();
          env.push({ name: s.name, ty: s.ty, arr: { data: Array(Number(n)).fill(x) } });
          return undefined;
        }
        case 'slet': {
          const names = Object.keys(STRUCTS[s.struct]);
          const fields = Object.fromEntries(names.map((n, i) => [n, ev(s.args[i])]));
          promise(STRUCT_INV[s.struct]?.(fields) !== false, `the \`inv\` of \`${s.struct}\` is false in \`${f.name}\``);
          env.push({ name: s.name, struct: s.struct, fields });
          return undefined;
        }
        case 'cut': {
          const x = part(s.e);
          env.push({ name: s.name, ty: s.ty, arr: { data: x.data.slice(x.from, x.from + x.len) } });
          return undefined;
        }
        case 'swap': {
          if (s.a.k === 'arr') { const [a, b] = [s.a, s.b].map((x) => array(x.name, s.ty, true)); [a.data, b.data] = [b.data, a.data]; return undefined; }
          const [a, b] = [s.a, s.b].map((x) => place(x.name, s.ty));
          const x = a.get();
          a.set(b.get());
          b.set(x);
          return undefined;
        }
        case 'letter': {
          const p = place(s.name, 'u8');
          const [x, from] = [p.get(), s.up ? 97n : 65n];
          if (x >= from && x < from + 26n) p.set(x ^ 32n);
          return undefined;
        }
        case 'set': { const t = s.ty ?? s.e.ty; const p = place(s.name, t); const x = ev(s.e); p.set(store(s.op, p.get, x, t)); return undefined; }
        case 'put': {
          const x = ev(s.e);
          const t = s.ty ?? s.e.ty;
          const [data, i] = at(s.arr, t, s.i);
          data[i] = store(s.op, () => data[i], x, t);
          return undefined;
        }
        case 'push': { const data = array(s.arr, s.e.ty); data.push(ev(s.e)); return undefined; }
        case 'pop': array(s.arr).pop(); return undefined;
        case 'clear': array(s.arr).length = 0; return undefined;
        case 'if': return ev(s.c) ? block(s.t) : s.e ? block(s.e) : undefined;
        case 'blk': return block(s.body);
        case 'ilet': { const x = ev(s.c) ? block(s.t, s.a) : block(s.body, s.b); env.push({ name: s.name, ty: s.ty, box: { v: x } }); return undefined; }
        case 'mst': return block(ev(s.i) === s.of ? s.t : s.body);
        case 'for': {
          const from = ev(s.lo);
          const end = ev(s.hi) + (s.incl ? 1n : 0n);
          // `inv` holds at the start of every round and, for the value after the last one, at the end.
          for (let i = from; ; i++) {
            step();
            env.push({ name: s.v, ty: s.ty, box: { v: i } });
            for (const c of s.invs) must(c, '`inv`');
            const r = i < end ? block(s.body) : BRK;
            env.pop();
            if (r === BRK) return undefined;
            if (r instanceof Ret) return r;
          }
        }
        case 'while': {
          let last = null;
          for (;;) {
            // The body may be empty.
            step();
            for (const c of s.invs) must(c, '`inv`');
            if (!ev(s.c)) return undefined;
            if (s.dec) last = measure(s, last);
            const r = block(s.body);
            if (r === BRK) return undefined;
            if (r instanceof Ret) return r;
          }
        }
        case 'brk': return BRK;
        case 'cnt': return CNT;
        case 'ret': return new Ret(ev(s.e));
        case 'do': call(s); return undefined;
        case 'claim': must(s.c, '`proof_assert`'); return undefined;
        case 'must': if (!ev(s.c)) throw new Trap('assert'); return undefined;
        default: throw new Error(s.k);
      }
    }

    // For a call from outside this only decides whether the promises count.
    // The test at the entry computes as the program does: a `req` whose own sum overflows stops the call.
    const passes = (c) => {
      if (depth > 1) return holds(c) === true;
      const was = met;
      met = false;
      try { return ev(c); } catch (e) { if (e instanceof Trap) return false; throw e; } finally { met = was; }
    };
    const asked = f.req.every(passes) && f.params.every((p, i) => !p.struct || (STRUCT_INV[p.struct]?.(args[i]) ?? true));
    if (only) return asked;
    if (!asked && depth > 1) { promise(false, `\`req\` of \`${f.name}\` is false`); throw new Budget(); }
    if (!asked) met = false;
    const r = block(f.body);
    if (f.ret && !(r instanceof Ret)) throw new Invalid('no return');
    // A name in `ens` means the parameter: as it is now if it is `mut`, as it came in if not.
    env = f.params.map((p, i) => (p.mode === 'mut' ? env[i] : entry[i]));
    if (f.ret) env.push({ name: 'result', ty: f.ret, box: { v: r.v } });
    for (const c of f.ens) must(c, '`ens`');
    return r?.v;
  }

  const cells = (args) => args.map((a) => (Array.isArray(a) ? { data: a.slice() } : { v: a }));
  const call = (f, args) => {
    [steps, depth, met] = [0, 0, true];
    const live = cells(args);
    const out = (x, ty) => (INT[ty][1] === 64 ? x : Number(x));
    let trap = null;
    let ret;
    try {
      ret = out(run(f, live), f.ret);
    } catch (e) {
      if (e instanceof Budget || e instanceof RangeError) return null;
      if (!(e instanceof Trap)) throw e;
      trap = e.message;
    }
    const slices = f.params.flatMap((p, i) => (p.slice ? [{ name: p.name, mode: p.mode === 'mut' ? 'mut' : 'read', guard: true, data: live[i].data.map((x) => out(x, p.ty)) }] : []));
    return { met, trap, ret, slices };
  };
  /// Whether `args` satisfy the `req` of `f`. A promise that breaks while a `req` runs shows again in the call.
  call.asks = (f, args) => {
    [steps, depth, met] = [0, 0, true];
    try { return run(f, cells(args), true); } catch (e) { if (e instanceof Wrong) return true; if (e instanceof Budget) return false; throw e; }
  };
  return call;
}

/// Arguments for `f`: values around its own numbers, its lengths and the limits of the types.
export function verifiedArgs(R, f, word) {
  const numbers = [];
  const visit = (o) => {
    if (Array.isArray(o)) o.forEach(visit);
    else if (o && typeof o === 'object') { if (o.k === 'lit') numbers.push(o.v); for (const [k, x] of Object.entries(o)) if (typeof x === 'object' && !(x instanceof Set) && k !== 'exact') visit(x); }
  };
  visit([f.req, f.body]);
  const small = numbers.filter((n) => n >= 0n && n <= 40n).map(Number);
  const lens = f.params.filter((p) => p.slice).map(() => (small.length && R.chance(0.4) ? R.pick(small) + R.int(2) : R.pick([0, 1, 2, 3, 5, 8, 16, 17])));
  if (R.chance(0.4)) lens.fill(Math.max(...lens));
  const value = (ty) => {
    const [lo, hi] = [lowest(ty), highest(ty, word)];
    const near = () => BigInt(R.int(4));
    const base = () => BigInt(R.pick([0, 1, 2, 3, R.int(20), ...lens, ...lens]));
    const x = R.pick([
      base, base, base,
      () => base() - 1n,
      () => (numbers.length ? R.pick(numbers) + near() - 1n : base()),
      () => (1n << BigInt(R.pick([7, 8, 15, 16, 31, 32]))) * BigInt(R.range(1, 3)) + base(),
      () => R.pick([hi - near(), lo + near()]),
      () => -base(),
    ])();
    return x < lo || x > hi ? BigInt(R.int(4)) : x;
  };
  let k = 0;
  return f.params.map((p) => (p.slice ? Array.from({ length: lens[k++] }, () => value(p.ty)) : value(p.ty)));
}
