// Random GPU kernels for scripts/test-kernels.mjs. Every one is right: `smp check` must accept it, no index
// leaves its slice, and its result does not depend on what WGSL leaves open.
//
// Whole numbers must come out the same on a GPU and on the CPU. So must floats made of `+ - *` and rounding
// whose bits all fit into an `f32` (`f32`: a value is n / 2^q below 2^b, with b + q <= 24): then it does not
// matter in which order a GPU adds, or whether it rounds in between. What `sin` and the like give (`loose`)
// goes into a slice of its own, and never into a condition or a whole number.

const pow2 = (n) => String(2 ** n) + (n < 0 ? '' : '.0');
// What a variable, a parameter or the result of a helper may hold.
const VAR = { b: 10, q: 4 };

// Names that WGSL or Rust keep for themselves are free in Schrimp.
const NAMES = ['x', 'y', 'n', 'acc', 'at', 'i', 'filter', 'target', 'texture', 'buffer', 'vec', 'array', 'params', 'uniform', 'color', 'sample', 'function', 'abs', 'max', 'self_', 'layout', 'premerge', 'u', 'result', 'gid', 'lid', 'k0_x', 'smp_x'];

class Kernel {
  constructor(R, helpers, consts) {
    this.R = R;
    this.helpers = helpers;
    this.scope = [...consts];
    this.lines = [];
    this.loops = 0;
    this.names = 0;
    this.inKernel = false;
    this.bufs = [];
    this.budget = R.range(4, 12);
  }

  // ---- expressions: { s, b, q } for a float, text for all else ----

  // The inner of two variables with one name is the one that counts.
  visible() { return this.scope.filter((v, i) => !this.scope.slice(i + 1).some((w) => w.name === v.name)); }

  vars(ty) { return this.visible().filter((v) => v.ty === ty); }

  int(ty, d) {
    const { R } = this;
    const own = this.vars(ty);
    if (d <= 0 || R.chance(0.15)) {
      if (own.length && R.chance(0.6)) return R.pick(own).name;
      if (this.inKernel && ty === 'u32' && R.chance(0.6)) return R.pick(this.places);
      return this.lit(ty);
    }
    const a = () => this.int(ty, d - 1);
    const other = ty === 'u32' ? 'i32' : 'u32';
    switch (R.int(17)) {
      case 0: case 1: case 2: return `(${a()} ${R.pick(['+', '-', '*'])} ${a()})`;
      case 3: return `(${a()} ${R.pick(['/', '%'])} ${a()})`;
      case 4: return `(${a()} ${R.pick(['&', '|', '^'])} ${a()})`;
      case 5: if (R.chance(0.2)) return `${R.pick(['shl', 'shr'])}_${ty}(${a()}, ${this.int('u32', d - 1)})`;
        return `(${a()} ${R.pick(['<<', '>>'])} ${R.chance(0.5) ? R.range(0, 31) : `(${this.int('u32', d - 1)} % 40)`})`;
      case 6: return ty === 'i32' ? `(-${a()})` : `(!${a()})`;
      case 7: return `(${this.int(other, d - 1)} as ${ty})`;
      case 8: return `${R.pick(['min', 'max'])}_${ty}(${a()}, ${a()})`;
      case 9: return `clamp_${ty}(${a()}, ${a()}, ${a()})`;
      case 10: return `(if ${this.bool(d - 1)} { ${a()} } else { ${a()} })`;
      case 11: {
        const x = this.f32(d - 1);
        // Times 2^30 it is too large for a whole number.
        return `(${R.chance(0.3) ? `(${x.s} * 1073741824.0)` : x.s} as ${ty})`;
      }
      case 12: return this.load(ty, d) ?? a();
      case 13: return this.call(ty, d) ?? a();
      case 14: return ty === 'u32' ? `${this.paren(a())}.${R.pick(['count_ones', 'leading_zeros', 'trailing_zeros', 'reverse_bits'])}()`
        : `${this.paren(a())}.${R.pick(['reverse_bits', 'wrapping_abs', 'wrapping_neg'])}()`;
      case 15: return `${this.paren(a())}.wrapping_${R.pick(['add', 'sub', 'mul'])}(${a()})`;
      default: return R.chance(0.3) ? `(${this.bool(d - 1)} as ${ty})` : a();
    }
  }

  paren(s) { return /^[\w.]+$/.test(s) && !/^\d/.test(s) ? s : `(${s})`; }

  lit(ty) {
    const { R } = this;
    const big = ty === 'u32' ? ['4294967295', '4294967288', '2147483648', '0x9e3779b9'] : ['2147483647', '-2147483648', '-2147483647', '1073741824'];
    if (R.chance(0.15)) return `(${R.pick(big)} as ${ty})`;
    const v = R.pick([R.int(4), R.int(10), R.int(300)]);
    return ty === 'i32' && R.chance(0.3) ? `(-${v} as i32)` : `(${v} as ${ty})`;
  }

  // An index below 8, which every slice has, or near `tid`.
  index(d) {
    const { R } = this;
    switch (R.int(6)) {
      case 0: return 'tid';
      case 1: return `tid + ${R.int(9)}`;
      case 2: return `${this.int('u32', d - 1)} % 8`;
      case 3: return `clamp_i32(${this.int('i32', d - 1)}, 0, 7)`;
      case 4: return `(${this.int('u32', d - 1)} & 7) as usize`;
      default: return null;
    }
  }

  load(ty, d) {
    const { R } = this;
    const from = this.bufs.filter((b) => b.ty === ty);
    if (!from.length) return null;
    const b = R.pick(from);
    // Another invocation may be writing the other elements.
    if (b.mut) return `${b.name}[tid]`;
    if (b.shared) return b.read(this.int('u32', d - 1), this.int('u32', d - 1));
    return `${b.name}[${this.index(d) ?? `${this.int('u32', d - 1)} % ${b.name}.len`}]`;
  }

  call(ty, d) {
    const fit = this.helpers.filter((h) => h.ret === ty);
    if (!fit.length) return null;
    const h = this.R.pick(fit);
    return `${h.name}(${h.params.map((p) => this.arg(p.ty, d - 1)).join(', ')})`;
  }

  arg(ty, d) { return ty === 'f32' ? this.stored(this.f32(d)) : ty === 'Vec3' ? this.vec(d) : ty === 'bool' ? this.bool(d) : this.int(ty, d); }

  bool(d) {
    const { R } = this;
    const own = this.vars('bool');
    if (own.length && R.chance(0.25)) return R.pick(own).name;
    if (d <= 0) return `(${this.int('u32', 0)} ${R.pick(['<', '>', '=='])} ${this.int('u32', 0)})`;
    switch (R.int(7)) {
      case 0: return `(${this.bool(d - 1)} ${R.pick(['&&', '||', '==', '!='])} ${this.bool(d - 1)})`;
      case 1: return `(!${this.bool(d - 1)})`;
      case 2: return `(${this.f32(d - 1).s} ${R.pick(['<', '<=', '>', '>=', '==', '!='])} ${this.f32(d - 1).s})`;
      case 3: return `(${this.vec(d - 1)} ${R.pick(['==', '!='])} ${this.vec(d - 1)})`;
      default: {
        const ty = R.pick(['i32', 'u32']);
        return `(${this.int(ty, d - 1)} ${R.pick(['<', '<=', '>', '>=', '==', '!='])} ${this.int(ty, d - 1)})`;
      }
    }
  }

  // Makes a float fit into `b` and `q`.
  fit(x, b, q) {
    let { s } = x;
    if (x.b > b) s = `clamp_f32(${s}, -${pow2(b)}, ${pow2(b)})`;
    if (x.q > q) s = `(floor_f32(${s} * ${pow2(q)}) * ${pow2(-q)})`;
    return { s, b: Math.min(b, x.b), q: Math.min(q, x.q) };
  }

  stored(x) { return this.fit(x, VAR.b, VAR.q).s; }

  f32(d) {
    const { R } = this;
    const own = this.vars('f32');
    if (d <= 0 || R.chance(0.15)) {
      if (own.length && R.chance(0.6)) return { s: R.pick(own).name, ...VAR };
      const v = (R.int(200) - 100) / R.pick([1, 2, 4]);
      return { s: v < 0 ? `(${v.toFixed(2)})` : v.toFixed(2), b: 7, q: 2 };
    }
    const a = () => this.f32(d - 1);
    const both = (f, b, q) => {
      let [x, y] = [a(), a()];
      if (b(x, y) + q(x, y) > 24) [x, y] = [this.fit(x, 7, 3), this.fit(y, 7, 3)];
      return { s: f(x.s, y.s), b: b(x, y), q: q(x, y) };
    };
    const most = (k, more = 0) => (x, y) => Math.max(x[k], y[k]) + more;
    const sum = (k) => (x, y) => x[k] + y[k];
    switch (R.int(13)) {
      case 0: case 1: { const op = R.pick(['+', '-']); return both((x, y) => `(${x} ${op} ${y})`, most('b', 1), most('q')); }
      case 2: case 3: return both((x, y) => `(${x} * ${y})`, sum('b'), sum('q'));
      case 4: { const f = R.pick(['min', 'max']); return both((x, y) => `${f}_f32(${x}, ${y})`, most('b'), most('q')); }
      case 5: { const x = a(); return { ...x, s: R.chance(0.5) ? `(-${x.s})` : `abs_f32(${x.s})` }; }
      case 6: {
        const x = this.fit(a(), 20, 23);
        return { s: `${R.pick(['floor', 'ceil', 'round', 'trunc'])}_f32(${x.s})`, b: x.b + 1, q: 0 };
      }
      case 7: { const x = a(); return { s: `fract_f32(${x.s})`, b: 1, q: x.q }; }
      case 8: {
        const ty = R.pick(['i32', 'u32']);
        return { s: `((${this.int(ty, d - 1)} % ${R.pick([7, 64, 1000])}) as f32)`, b: 10, q: 0 };
      }
      case 9: return both((x, y) => `(if ${this.bool(d - 1)} { ${x} } else { ${y} })`, most('b'), most('q'));
      case 10: { const s = this.load('f32', d); return s ? { s, ...VAR } : a(); }
      case 11: { const s = this.call('f32', d); return s ? { s, ...VAR } : a(); }
      default: {
        const v = this.vec(d - 1);
        if (R.chance(0.6)) return { s: `${this.paren(v)}.${R.pick([...'xyz'])}`, b: 7, q: 2 };
        return { s: `dot3(${v}, ${this.vec(d - 1)})`, b: 16, q: 4 };
      }
    }
  }

  // A `Vec3` whose lanes are below 2^7 and have 2 bits after the point.
  vec(d) {
    const { R } = this;
    const own = this.vars('Vec3');
    if (own.length && R.chance(d <= 0 ? 0.7 : 0.3)) return R.pick(own).name;
    const lane = () => this.fit(this.f32(d - 1), 7, 2).s;
    const again = (s) => `clamp_v3(${s}, -128.0, 128.0)`;
    if (d <= 0) return `vec3(1.0, ${R.int(9)}.5, -${R.int(9)}.0)`;
    switch (R.int(8)) {
      case 0: return again(`(${this.vec(d - 1)} ${R.pick(['+', '-'])} ${this.vec(d - 1)})`);
      case 1: return again(`(${this.vec(d - 1)} * ${R.pick(['2.0', '3.0', '-1.0'])})`);
      case 2: return again(`scale_v3(${this.vec(d - 1)}, ${R.range(1, 5)}.0)`);
      case 3: return `${this.paren(this.vec(d - 1))}.${R.pick(['zyx', 'xxy', 'yzx'])}`;
      case 4: return `(if ${this.bool(d - 1)} { ${this.vec(d - 1)} } else { ${this.vec(d - 1)} })`;
      case 5: return this.load('Vec3', d) ?? `(-${this.vec(d - 1)})`;
      default: return `vec3(${lane()}, ${lane()}, ${lane()})`;
    }
  }

  // Numbers that WGSL lets a GPU round in its own way.
  loose(d) {
    const { R } = this;
    const own = this.vars('loose');
    if (own.length && R.chance(0.3)) return R.pick(own).name;
    if (d > 1 && R.chance(0.4)) return `(${this.loose(d - 1)} ${R.pick(['+', '-'])} ${this.loose(d - 1)})`;
    const x = () => this.fit(this.f32(d - 1), 7, 4).s;
    const plus = () => `(abs_f32(${x()}) + 1.0)`;
    switch (R.int(12)) {
      case 0: return `sqrt_f32(abs_f32(${x()}))`;
      case 1: return `${R.pick(['sin', 'cos'])}_f32(clamp_f32(${x()}, -3.0, 3.0))`;
      case 2: return `exp_f32(clamp_f32(${x()}, -4.0, 4.0))`;
      case 3: return `log_f32(${plus()})`;
      case 4: return `pow_f32(${plus()}, clamp_f32(${x()}, -1.0, 1.5))`;
      case 5: return `atan2_f32(${x()}, ${plus()})`;
      case 6: return `(${x()} / ${plus()})`;
      case 7: return `len3(${this.vec(d - 1)})`;
      case 8: return `norm3(${this.vec(d - 1)} + vec3(0.1, 0.0, 0.0)).${R.pick([...'xyz'])}`;
      case 9: return `smoothstep_f32(-${R.range(1, 9)}.0, ${R.range(1, 9)}.5, ${x()})`;
      case 10: return `mix_f32(${x()}, ${x()}, 0.3)`;
      default: return `(${x()} * 0.1)`;
    }
  }

  // ---- statements ----

  name() {
    const s = this.R.pick(NAMES);
    return this.scope.some((v) => v.name === s) && this.R.chance(0.7) ? `${s}${this.names++}` : s;
  }

  line(s) { this.lines.push(`  ${s}`); }

  block(d, first, last) {
    const outer = this.scope.length;
    if (first) this.scope.push(first);
    this.stmts(d - 1);
    last?.();
    this.scope.length = outer;
  }

  value(ty, d) { return ty === 'loose' ? this.loose(d) : this.arg(ty, d); }

  declare(mut = this.R.chance(0.6)) {
    const { R } = this;
    const ty = R.pick(['i32', 'u32', 'f32', 'i32', 'u32', 'f32', 'bool', 'Vec3', this.inKernel ? 'loose' : 'u32']);
    const value = this.value(ty, 3);
    const name = this.name();
    this.line(`let ${mut ? 'mut ' : ''}${name}: ${ty === 'loose' ? 'f32' : ty} = ${value};`);
    this.scope.push({ name, ty, mut });
  }

  assign() {
    const { R } = this;
    const to = this.visible().filter((v) => v.mut && v.ty !== 'loose');
    if (!to.length) return this.declare(true);
    const v = R.pick(to);
    if (v.ty === 'Vec3' && R.chance(0.6)) {
      const lane = () => this.fit(this.f32(1), 7, 2).s;
      if (R.chance(0.5)) this.line(`${v.name}.${R.pick([...'xyz'])} = ${lane()};`);
      else this.line(`${v.name}.${R.pick(['xy', 'zx'])} = vec2(${lane()}, ${lane()});`);
    } else if ((v.ty === 'i32' || v.ty === 'u32') && R.chance(0.6)) {
      this.line(`${v.name} ${R.pick(['+', '-', '*', '/', '%', '&', '|', '^'])}= ${this.int(v.ty, 2)};`);
    } else if (v.ty === 'f32' && R.chance(0.3)) {
      this.line(`${v.name} = clamp_f32(${v.name} + ${this.stored(this.f32(2))}, -1024.0, 1024.0);`);
    } else {
      this.line(`${v.name} = ${this.value(v.ty, 3)};`);
    }
  }

  stmt(d) {
    const { R } = this;
    this.budget--;
    const k = R.int(this.inKernel ? 12 : 10);
    if (k < 3 || d <= 0) return this.declare();
    if (k < 6) return this.assign();
    if (k < 8) {
      this.line(`if ${this.bool(2)} {`);
      this.block(d);
      if (R.chance(0.5)) { this.line('} else {'); this.block(d); }
      return this.line('}');
    }
    if (k === 8 || k === 9) return this.loop(d);
    const o = R.pick(this.outs);
    this.line(`${o.name}[tid] = ${this.value(o.loose ? 'loose' : o.ty, 3)};`);
  }

  loop(d) {
    const { R } = this;
    if (this.loops >= 2) return this.assign();
    this.loops++;
    const last = () => {
      if (R.chance(0.4)) this.line(`if ${this.bool(1)} { ${R.pick(['break', 'cont'])}; }`);
      if (R.chance(0.3)) this.stmt(0);
    };
    const name = this.name();
    if (R.chance(0.7)) {
      const ty = R.pick(['i32', 'u32']);
      const from = ty === 'i32' ? R.range(-4, 3) : R.range(0, 5);
      const to = R.chance(0.6) ? `${from + R.range(0, 5)}` : `(${from + 1} + ${this.int(ty, 1)} % 4)`;
      this.line(`for ${name} in ${R.chance(0.5) ? `(${from} as ${ty})` : `${from} as ${ty}`}${R.pick(['..', '..='])}${to} {`);
      this.block(d, { name, ty, mut: false }, last);
    } else {
      const turns = `turns${this.names++}`;
      this.line(`let mut ${turns} = ${R.range(1, 6)};`);
      this.line(`while ${turns} > 0${R.chance(0.5) ? ` && ${this.bool(1)}` : ''} {`);
      this.line(`${turns} -= 1;`);
      this.block(d, null, last);
    }
    this.line('}');
    this.loops--;
  }

  stmts(d) {
    const n = this.R.range(1, 3);
    for (let i = 0; i < n; i++) if (i === 0 || this.budget > 0) this.stmt(d);
  }
}

function helper(R, name, consts, helpers) {
  const g = new Kernel(R, helpers, consts);
  const params = Array.from({ length: R.range(1, 3) }, (_, i) => ({ name: `${R.pick(['a', 'b', 'v', 'ref'])}${i}`, ty: R.pick(['i32', 'u32', 'f32', 'Vec3', 'bool']) }));
  g.scope.push(...params);
  g.budget = 4;
  const ret = R.pick(['i32', 'u32', 'f32']);
  g.stmts(2);
  if (R.chance(0.4)) g.line(`if ${g.bool(1)} { ret ${g.arg(ret, 1)}; }`);
  g.line(`ret ${g.arg(ret, 2)};`);
  return { name, params, ret, text: `@gpu_helper fn ${name}(${params.map((p) => `${p.name}: ${p.ty}`).join(', ')}) ${ret} {\n${g.lines.join('\n')}\n}\n` };
}

const SCALARS = ['i32', 'u32', 'f32', 'bool', 'usize', 'Vec3'];

function kernel(R, name, consts, helpers, lanes) {
  const g = new Kernel(R, helpers, consts);
  const shared = R.chance(0.35) ? R.pick(['line', 'tile']) : null;
  // The CPU version makes a subgroup of a workgroup, and so does a driver if the workgroup has as many `lanes` as its subgroups.
  const planes = shared !== 'tile' && R.chance(0.2);
  const size = shared === 'tile' ? [4, 4] : planes ? [lanes] : shared ? [8] : R.pick([[64], [4], [8, 8], [3, 5]]);
  const plane = size.length === 2;
  const params = [
    { name: 'us', slice: true, ty: 'u32' }, { name: 'si', slice: true, ty: 'i32' }, { name: 'fs', slice: true, ty: 'f32' },
    ...Array.from({ length: R.int(4) }, (_, i) => ({ name: `${R.pick(['p', 'q', 'uniform'])}${i}`, ty: R.pick(SCALARS) })),
    { name: 'ou', slice: true, mut: true, ty: 'u32' }, { name: 'oi', slice: true, mut: true, ty: 'i32' },
    { name: 'of', slice: true, mut: true, ty: 'f32' }, { name: 'ol', slice: true, mut: true, ty: 'f32', loose: true },
  ];
  if (plane) params.splice(R.range(3, 5), 0, { name: 'width', ty: 'u32' }, { name: 'height', ty: 'u32' });
  if (R.chance(0.3)) params.push(params.shift());
  g.inKernel = true;
  g.places = plane ? ['tid', 'gid_x', 'gid_y', 'lid_x', 'lid_y'] : ['tid', 'gid_x', 'lid_x'];
  g.scope.push(...params.filter((p) => !p.slice).map((p) => ({ name: p.name, ty: p.ty === 'usize' ? 'u32' : p.ty })));
  g.bufs = params.filter((p) => p.slice && !p.loose);
  g.outs = params.filter((p) => p.mut);

  const attrs = [];
  if (R.chance(0.8) || plane || planes || shared) attrs.push(`@workgroup(${size.join(', ')})`);
  if (shared) {
    const ty = R.pick(['i32', 'u32', 'f32', 'Vec3']);
    attrs.unshift(shared === 'line' ? `@shared(pool, ${ty}, 8)` : `@shared_tile(pool, ${ty}, 4, 4)`);
    const place = shared === 'line' ? (x) => `pool[${x}]` : (x, y) => `tile_get(pool, ${y}, ${x})`;
    const put = () => {
      const v = g.arg(ty, 2);
      g.line(shared === 'line' ? `pool[lid_x] = ${v};` : `tile_set(pool, lid_y, lid_x, ${v});`);
    };
    const pool = { ty, shared: true, read: (x, y) => (shared === 'line' ? place(`${x} % 8`) : place(`${x} % 4`, `${y} % 4`)) };
    g.stmts(1);
    put();
    g.line('sync_block();');
    // Between two barriers there are reads of the shared memory or writes, never both.
    const turns = R.int(3);
    if (turns) {
      g.line(`let mut own: ${ty} = ${g.arg(ty, 1)};`);
      const own = { name: 'own', ty, mut: true };
      g.scope.push(own);
      g.line(`for turn in 0..${turns} {`);
      const outer = g.scope.length;
      g.bufs.push(pool);
      g.line(`own = ${g.arg(ty, 2)};`);
      g.stmts(1);
      g.bufs.pop();
      g.line('sync_block();');
      put();
      g.line('sync_block();');
      g.scope.length = outer;
      g.line('}');
    }
    g.bufs.push(pool);
  }
  if (planes) {
    g.stmts(1);
    for (let i = R.range(1, 3); i > 0; i--) {
      const v = g.fit(g.f32(2), 7, 4).s;
      const [ty, value] = R.pick([
        ['f32', `${R.pick(['plane_reduce_sum', 'plane_reduce_min', 'plane_reduce_max', 'plane_prefix_sum'])}(${v})`],
        ['f32', `plane_shuffle${R.pick(['', '_xor'])}(${v}, ${g.int('u32', 1)} % ${lanes})`],
        ['f32', `plane_broadcast(${v}, ${R.int(lanes)})`],
        ['bool', `${R.pick(['plane_any', 'plane_all'])}(${g.bool(1)})`],
        ['bool', 'plane_elect()'],
        ['u32', `plane_lane_id() + ${R.pick(['plane_size()', 'lane_id', 'sg_size'])}`],
      ]);
      const name = g.name();
      g.line(`let mut ${name}: ${ty} = ${value};`);
      g.scope.push({ name, ty, mut: true });
    }
  }
  g.stmts(3);
  if (R.chance(0.3)) {
    g.line(`if ${g.bool(1)} { ret; }`);
  }
  while (g.budget > 0) g.stmt(2);
  for (const o of g.outs) if (R.chance(0.8)) g.line(`${o.name}[tid] = ${g.value(o.loose ? 'loose' : o.ty, 3)};`);
  const decl = params.map((p) => `${p.mut ? 'mut ' : ''}${p.name}: ${p.slice ? '[]' : ''}${p.ty}`).join(', ');
  let text = `${attrs.join('\n')}\ngpu fn ${name}(${decl}) {\n${g.lines.join('\n')}\n}\n`;
  if (R.chance(0.2)) {
    // A slice is a name of the whole shader, where WGSL needs some words for itself.
    const p = R.pick(params.filter((q) => q.slice));
    const to = R.pick(['storage', 'workgroup', 'read_write', 'sampler', 'params']);
    if (!new RegExp(`\\b${to}\\b(?!\\()`).test(text)) {
      text = text.replace(new RegExp(`\\b${p.name}\\b`, 'g'), to);
      p.name = to;
    }
  }
  return { name, params, size, planes, text };
}

/// A program with `n` kernels, for a driver with subgroups of so many lanes.
export function genKernels(R, name, n, lanes = 8) {
  const consts = [
    { name: 'KI', ty: 'i32', text: `const KI: i32 = ${R.pick(['-7', '3', '2147483647', '-2147483648'])};` },
    { name: 'KU', ty: 'u32', text: `const KU: u32 = ${R.pick(['5', '0', '4294967290'])};` },
    { name: 'KF', ty: 'f32', text: `const KF: f32 = ${R.pick(['0.25', '-3.5', '100.0'])};` },
    { name: 'KV', ty: 'Vec3', text: 'const KV: Vec3 = vec3(1.5, -2.0, 0.25);' },
    { name: 'KB', ty: 'bool', text: `const KB: bool = ${R.pick(['true', 'false'])};` },
  ].filter(() => R.chance(0.6));
  const helpers = [];
  for (let i = 0; i < 4; i++) helpers.push(helper(R, `${R.pick(['h', 'mix', 'select'])}${i}`, consts, [...helpers]));
  const kernels = Array.from({ length: n }, (_, i) => kernel(R, `k${i}`, consts, helpers, lanes));
  const text = [`mod ${name};`, ...consts.map((c) => c.text), ...helpers.map((h) => h.text), ...kernels.map((k) => k.text)].join('\n');
  return { kernels, text };
}

/// Data for a kernel: arrays for the slices, numbers for the rest, `[x, y, z]` for a `Vec3`.
export function genInput(R, k) {
  const [w, h] = [R.range(1, 11), R.range(1, 7)];
  const n = k.size.length === 2 ? w * h : R.pick([1, 7, 8, 9, 40, 70]);
  const number = (ty) => {
    switch (ty) {
      case 'f32': return (R.int(8000) - 4000) / 16;
      case 'bool': return R.int(2);
      case 'usize': return R.int(100);
      case 'i32': return R.chance(0.2) ? R.pick([2147483647, -2147483648, -1]) : R.int(2000) - 1000;
      default: return R.chance(0.2) ? R.pick([4294967295, 2147483648]) : R.int(2000);
    }
  };
  const values = k.params.map((p) => {
    if (p.name === 'width') return w;
    if (p.name === 'height') return h;
    if (p.slice) return Array.from({ length: p.mut ? n : n + 8 }, () => (p.mut ? 0 : number(p.ty)));
    if (p.ty === 'Vec3') return [0, 1, 2].map(() => (R.int(800) - 400) / 4);
    return number(p.ty);
  });
  const size = k.size.length === 2 ? [w, h] : [n, 1];
  return { values, groups: [Math.ceil(size[0] / k.size[0]), Math.ceil(size[1] / (k.size[1] ?? 1))] };
}

/// The program with one word changed: another type, name, function or operator, or a number of another kind.
export function makeMistake(R, text) {
  const tokens = text.split(/(\s+|[(){}[\],;]|\b)/).filter((t) => t);
  const start = tokens.lastIndexOf('gpu');
  const words = 'gpu fn let mut if else for in while ret break cont as i32 u32 f32 bool Vec3 usize'.split(' ');
  const names = [...new Set(tokens.slice(start).filter((t) => /^[a-z_]\w*$/i.test(t) && !words.includes(t)))];
  const alike = [
    ['i32', 'u32', 'f32', 'bool', 'Vec3', 'usize'],
    ['+', '-', '*', '/', '%', '&', '|', '^', '<<', '>>', '&&', '||', '==', '<', '>='],
    ['tid', 'gid_x', 'gid_y', 'lid_x', 'lid_y'],
    ['break', 'cont', 'ret'],
  ];
  for (;;) {
    // Mostly in the kernel, which comes last.
    const i = R.chance(0.8) ? start + R.int(tokens.length - start) : R.int(tokens.length);
    const t = tokens[i];
    const row = alike.find((a) => a.includes(t.trim()));
    let to = null;
    if (t.trim() === 'as' && R.chance(0.5)) {
      const changed = [...tokens];
      changed.splice(i, 3);
      return { text: changed.join(''), what: `\`as ${tokens[i + 2]}\` left out` };
    }
    if (row) to = R.pick(row);
    else if (/^\d+$/.test(t) && tokens[i + 1] !== '.' && tokens[i - 1] !== '.') to = R.pick([`${t}.0`, '0', '32', '4294967295', '-1']);
    else if (/_(f32|i32|u32)$/.test(t)) to = t.replace(/\w{3}$/, R.pick(['f32', 'i32', 'u32']));
    else if (names.includes(t)) to = R.pick(names);
    if (to === null || to === t.trim()) continue;
    const changed = [...tokens];
    changed[i] = t.replace(t.trim(), () => to);
    return { text: changed.join(''), what: `\`${t.trim()}\` became \`${to}\`` };
  }
}
