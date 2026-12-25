// Random loops over pixels for smp-random.mjs: sums and products of small numbers, divided and put back into
// small numbers. A release build writes them in 16 bits where every value in the middle fits, so the numbers
// here are picked to fit just so, or to be one too large.

import { hi, lo } from './smp-random.mjs';

export function genPixels(R, name) {
  let uid = 0;
  const fresh = (p) => `${p}${uid++}`;
  // Half of them are bytes with a weight that leaves room, so that enough of them fit in 16 bits.
  const plain = R.chance(0.5);
  const W = plain ? R.pick(['u32', 'i32']) : R.pick(['u32', 'u32', 'u32', 'i32', 'i32', 'i32', 'u64', 'i64', 'usize', 'u16', 'i16']);
  const signed = W[0] === 'i';
  const small = () => (plain ? 'u8' : R.pick(['u8', 'u8', 'u8', 'u8', 'i8', 'u16', 'i16']));

  const lit = (ty, n) => ({ k: 'lit', ty, v: BigInt(n) });
  const v = (x) => ({ k: 'var', name: x.name, ty: x.ty });
  const bin = (op, l, r) => ({ k: 'bin', op, l, r, ty: l.ty });
  const cmp = (op, l, r) => ({ k: 'cmp', op, l, r, ty: 'bool' });
  const cast = (x, ty) => ({ k: 'cast', x, ty });
  const limit = (what, ...args) => ({ k: 'limit', what, args, ty: args[0].ty });
  const either = (op, l, r) => (R.chance(0.5) ? bin(op, l, r) : bin(op, r, l));

  const out = { name: fresh('out'), slice: true, mut: true, ty: small(), full: true };
  const lists = Array.from({ length: R.range(1, 3) }, () => ({ name: fresh('xs'), slice: true, mut: false, ty: small(), full: true }));
  const n = { name: fresh('n'), ty: 'usize' };
  const off = { name: fresh('off'), ty: 'usize' };
  const t = { name: fresh('t'), ty: R.pick([W, W, W, 'u8']) };
  // A weight goes from 0 to C, and what is left of it back to 0.
  const C = t.ty === 'u8' ? R.pick([16, 255]) : R.pick([1, 16, 64, 100, 128, 255, 256, 256, 256, ...(plain ? [] : [257, 258, 300])]);
  t.near = C;
  const other = { name: fresh('t'), ty: W, near: C };
  const params = [out, ...lists, n, off, t, other];

  const body = [];
  const known = (p) => {
    if (R.chance(0.7)) {
      const bad = cmp('>', v(p), lit(p.ty, C));
      const c = p.ty[0] === 'i' ? { k: 'logic', op: '||', l: cmp('<', v(p), lit(p.ty, 0)), r: bad, ty: 'bool' } : bad;
      body.push({ k: 'if', c, t: [{ k: 'ret', e: lit('u32', 1) }], e: null });
      return v(p);
    }
    return R.chance(0.6) ? limit(p.ty[0] === 'i' ? 'clamp' : 'min', v(p), ...(p.ty[0] === 'i' ? [lit(p.ty, 0)] : []), lit(p.ty, C)) : v(p);
  };
  const named = (stmts, e, always) => {
    if (!always && !R.chance(0.4)) return e;
    const x = { name: fresh('v'), ty: e.ty };
    stmts.push({ k: 'let', name: x.name, mut: false, ty: x.ty, bare: R.chance(0.5), e });
    return v(x);
  };
  const weight = (p) => named(body, p.ty === W ? known(p) : cast(known(p), W), true);
  const [w, w2] = [weight(t), weight(other)];
  const rest = named(body, bin('-', lit(W, C), w));

  const i = { name: fresh('i'), ty: 'usize' };
  const steps = [];
  const at = (list) => {
    const k = R.int(20);
    if (k === 0) return bin('+', v(i), v(off));
    if (k === 1) return bin('-', bin('-', { k: 'len', arr: list.name, ty: 'usize' }, lit('usize', 1)), v(i));
    return v(i);
  };
  const element = () => {
    const a = R.pick(lists);
    const e = cast({ k: 'idx', arr: a.name, i: at(a), ty: a.ty }, W);
    return a.ty.length > 2 && R.chance(0.7) ? bin('&', e, lit(W, 1023)) : e;
  };
  const names = [];
  const step = (e) => { const x = named(steps, e); if (x !== e) names.push(x); return x; };
  const leaf = () => (names.length && R.chance(0.4) ? R.pick(names) : R.chance(0.15) ? w : step(element()));
  const lerp = () => {
    // Now and then two weights that have nothing to do with each other, or one for each pixel.
    let [a, b] = [rest, R.chance(0.1) ? w2 : w];
    if (R.chance(0.3)) { b = step(element()); a = step(bin('-', lit(W, 255), b)); }
    return either('+', either('*', leaf(), a), either('*', leaf(), b));
  };
  const divided = (e) => {
    const c = R.int(10);
    if (c < 5) return { k: 'shift', op: '>>', l: e, r: lit('u32', R.pick([1, 4, 6, 8, 8, 8, 15, W.endsWith('16') ? 12 : 16])), ty: W };
    if (c < 8) return bin('/', e, lit(W, R.pick([2, 3, 9, 100, 255, 255, 255, 256, 257])));
    return c < 9 ? bin('%', e, lit(W, R.pick([3, 100, 256, 1000]))) : bin('&', e, lit(W, R.pick([15, 255, 511])));
  };
  function tree(d) {
    if (d <= 0) return leaf();
    const c = R.int(100);
    const sub = () => tree(d - 1);
    if (c < 25) return step(lerp());
    // Of `4294967295 & 75`, only the other side of the `*` tells the type.
    if (c < 37) return bin('*', sub(), R.chance(0.1) ? bin('&', lit(W, hi(W)), lit(W, 75)) : lit(W, R.pick([2, 3, 5, 38, 75, 150, 257])));
    if (c < 45) return bin('*', leaf(), R.pick([w, w2, rest]));
    if (c < 58) return step(bin('+', sub(), R.chance(0.7) ? sub() : lit(W, R.pick([1, 7, 128, 255, 256]))));
    if (c < 70) return signed || R.chance(0.1) ? step(bin('-', sub(), R.chance(0.6) ? sub() : lit(W, 128))) : sub();
    if (c < 80) return step(divided(sub()));
    if (c < 85) return limit('min', sub(), R.chance(0.6) ? lit(W, R.pick([200, 255, 256])) : sub());
    if (c < 91) return { k: 'ifx', c: cmp(R.pick(['<', '<=', '>', '>=', '==', '!=']), leaf(), R.chance(0.5) ? lit(W, R.int(300)) : leaf()), a: sub(), b: R.chance(0.5) ? lit(W, R.int(256)) : sub(), ty: W };
    if (c < 95) return { k: 'wrap', op: R.pick(['+', '-', '*']), l: sub(), r: sub(), ty: W };
    if (!signed) return sub();
    return R.chance(0.6) ? { k: 'abs', x: sub(), ty: W } : { k: 'neg', x: sub(), ty: W };
  }
  for (let count = R.chance(0.8) ? 1 : 2; count > 0; count--) {
    let e = R.chance(0.5) ? lerp() : tree(R.range(1, 3));
    if (R.chance(0.6)) {
      // What makes the largest sum of two weighted bytes 65535, or 65536.
      const last = 65535 - 255 * C;
      const add = R.pick([1, C >> 1, 127, 128, ...(last >= 0 ? [last, last + 1] : [])]);
      if (BigInt(add) <= hi(W)) e = step(bin('+', e, lit(W, add)));
    }
    if (R.chance(0.8)) e = divided(e);
    if (R.chance(0.3)) e = limit('clamp', e, lit(W, 0), lit(W, 255));
    const to = { k: 'put', arr: out.name, i: at(out), op: '=', e: cast(e, out.ty) };
    const all = BigInt(lo(W)) <= -40000n && R.chance(0.1);
    steps.push(all ? { ...to, e: { k: 'ifx', c: cmp('>', e, lit(W, 200)), a: lit(out.ty, 100), b: lit(out.ty, 0), ty: out.ty } } : to);
  }
  const end = R.chance(0.6) ? { k: 'len', arr: out.name, ty: 'usize' } : R.chance(0.6) ? v(n) : lit('usize', R.pick([16, 65, 100]));
  body.push({ k: 'for', v: i.name, ty: 'usize', lo: lit('usize', R.chance(0.9) ? 0 : 1), hi: end, incl: false, body: steps });
  body.push({ k: 'ret', e: lit('u32', 0) });
  return { name, params, ret: 'u32', body, pub: true };
}

/// The numbers a pixel can have, with its ends often, and a weight at the ends of its range and next to them.
export function pixelArg(R, p, len) {
  const some = (all) => R.pick(all.filter((x) => x >= lo(p.ty) && x <= hi(p.ty)));
  if (p.full) {
    const kind = R.int(3);
    const ends = [lo(p.ty), 0n, 255n, hi(p.ty)];
    return Array.from({ length: len }, () => (kind === 0 || (kind === 1 && R.chance(0.3)) ? some(ends) : lo(p.ty) + BigInt(R.int(Number(hi(p.ty) - lo(p.ty)) + 1))));
  }
  const C = BigInt(p.near);
  return R.chance(0.1) ? some([lo(p.ty), hi(p.ty), 65536n, 65537n, 0n]) : some([0n, 1n, C - 1n, C, C, C + 1n, C / 2n, BigInt(R.int(p.near + 1))]);
}
