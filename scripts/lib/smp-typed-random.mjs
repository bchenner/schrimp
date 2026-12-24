// Random typed Schrimp programs for scripts/fuzz-check-rustc.mjs. They are only checked and compiled, never
// run, so an index out of bounds or a division by zero does not matter here. (scripts/lib/smp-random.mjs
// makes programs that also have to give the right result; it uses much less of the language.)
//
// The generator follows the ownership rules itself: it knows which variable moved, which one a slice
// still needs, and which one is only borrowed. In one function of four it breaks such a rule at some
// choices: `reckless` is the chance. What comes out may be right or wrong: `smp check` and rustc have to
// agree on it.

const cache = new Map();
const type = (s, k, rest = {}) => {
  if (!cache.has(s)) cache.set(s, { s, k, ...rest });
  return cache.get(s);
};
const num = (s) => type(s, s[0] === 'f' ? 'float' : 'int');
const BOOL = type('bool', 'bool');
const STR = type('str', 'str');
const VEC3 = type('Vec3', 'vec3');
const LANES = type('F32x4', 'lanes');
const VOID = type('void', 'void');
const vec = (of) => type(`Vec[${of.s}]`, 'vec', { of });
const slice = (of) => type(`[]${of.s}`, 'slice', { of });
const opt = (of) => type(of.k === 'slice' ? `Option[${of.s}]` : `${of.s}?`, 'opt', { of });
const res = (of, err) => type(`${of.s}!${err.s}`, 'res', { of, err });
const map = (key, val, fast = false) => type(`${fast ? 'Fast' : ''}DetMap[${key.s}, ${val.s}]`, 'map', { key, val, fast });

const INTS = ['i32', 'i64', 'u8', 'u32', 'u64', 'usize', 'i16', 'u16', 'i8'].map(num);
const FLOATS = ['f32', 'f64'].map(num);
const [I32, I64, , U32, , USIZE] = INTS;
const F32 = FLOATS[0];
const NAMES = ['a', 'b', 'c', 'd', 'e', 'g', 'h', 'k', 'm', 'n', 'p', 'q', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'part', 'list', 'out', 'spec'];
const TEXTS = ['""', '"a"', '"x y"', '"abc"'];

/// Says that no value can be made here; the caller takes another way.
class Stuck extends Error {}

const line = (text) => ({ text });
const base = (t) => t.s.split('[')[0];

export function printStmts(stmts, indent = '    ') {
  return stmts.map((s) => {
    if (s.text !== undefined) return `${indent}${s.text}\n`;
    return s.parts.map((p) => `${indent}${p.head}\n${printStmts(p.body, `${indent}    `)}`).join('') + `${indent}${s.end ?? '}'}\n`;
  }).join('');
}

/// `keep`: the functions to print. `extra`: another line for the front of a function's body.
export function printProgram(prog, keep = prog.fns) {
  const has = new Set(keep.map((f) => f.name));
  const fns = prog.fns.filter((f) => has.has(f.name)).map((f) => `${f.head} {\n${printStmts(f.body)}}\n`);
  return `mod ${prog.name};\n${prog.decls.join('\n')}\n${fns.join('\n')}`;
}

/// `wrong`: the last function gets one statement that no compiler may accept. `prog.wrong` says which, and
/// the codes that `smp check` may give for it.
export function genProgram(R, name, { fns = 8, reckless = 0.02, wrong = false } = {}) {
  return new Program(R, reckless).make(name, fns, wrong);
}

const GENERIC = [
  { name: 'same', text: '@target(avx2) fn same[T](move v: T) T { ret v; }' },
  { name: 'choose', text: 'fn choose[T: Copy](c: bool, a: T, b: T) T { if c { ret a; } ret b; }' },
  { name: 'larger', text: '@target(avx2) fn larger[T: Ord + Copy](a: T, b: T) T { ret if a > b { a } else { b }; }' },
  { name: 'total', text: 'fn total[T: Num](xs: []T) T { let mut s = xs[0]; for i in 1..xs.len { s = s + xs[i]; } ret s; }' },
  { name: 'count', text: 'fn count[T](xs: []T) usize { ret xs.len; }' },
  { name: 'found', text: 'fn found[T: Eq](xs: []T, x: T) bool { ret xs.contains(x) && xs[0] == x; }' },
  { name: 'middle', text: 'fn middle[T: Num](a: T, b: T, two: T) T { let mut s = a * two; s -= a; s += b; s /= two; ret s % b; }' },
  { name: 'or_empty', text: '@target(avx2) fn or_empty[T: Default + Clone](x: T?) T { ret copy(x).unwrap_or_default(); }' },
  { name: 'front', text: 'fn front[T: Copy](xs: []T) T? { if xs.len == 0 { ret None; } ret some(xs[0]); }' },
  { name: 'rest_of', text: '@target(avx2) fn rest_of[T](xs: []T) []T { ret xs[1..]; }' },
  { name: 'both', text: '@target(avx2) fn both[T: Copy](mut xs: []T, mut ys: []T) { xs[0] = ys[0]; }' },
  { name: 'Duo', text: 'struct Duo[A, B] { left: A, right: B }' },
];

class Program {
  constructor(R, reckless) {
    this.R = R;
    this.reckless = reckless;
    this.structs = new Map();
    this.enums = new Map();
    this.consts = [];
    this.fns = [];
  }

  make(name, count, wrong) {
    const { R } = this;
    const decls = GENERIC.map((g) => g.text);
    this.consts = [
      { name: 'STEPS', t: USIZE, init: `${1 + R.int(5)}` },
      { name: 'LIMIT', t: R.pick(INTS), init: `${R.int(100)}` },
      { name: 'TITLE', t: STR, init: R.pick(TEXTS) },
      { name: 'TABLE', t: slice(R.pick([F32, U32, I64])), init: null },
    ];
    for (const c of this.consts) {
      const init = c.init ?? `[${[1, 2, 3].map((n) => (c.t.of.k === 'float' ? `${n}.5` : n)).join(', ')}]`;
      decls.push(`const ${c.name}: ${c.t.s} = ${init};`);
    }
    // Later types may hold earlier ones.
    for (const [name, copy, isEnum] of [['Spot', true, false], ['Way', true, true], ['Item', false, false], ['Shape', false, true], ['Bag', false, false]]) {
      const n = 2 + R.int(3);
      const attr = copy ? '@copy\n' : '';
      const field = () => (copy ? this.copyType(1) : this.type(2, false));
      if (isEnum) {
        const variants = Array.from({ length: n + 1 }, (_, i) => ({ name: `V${i}`, t: i === 0 || R.chance(0.25) ? null : field() }));
        this.enums.set(name, variants);
        decls.push(`${attr}enum ${name} { ${variants.map((v) => (v.t ? `${v.name}(${v.t.s})` : v.name)).join(', ')} }`);
      } else {
        const fields = Array.from({ length: n }, (_, i) => ({ name: `f${i}`, t: field() }));
        if (!copy && fields.every((f) => this.copies(f.t))) fields.push({ name: 'list', t: vec(R.pick(INTS)) });
        this.structs.set(name, fields);
        decls.push(`${attr}pub struct ${name} { ${fields.map((f) => `${f.name}: ${f.t.s}`).join(', ')} }`);
      }
      type(name, isEnum ? 'enum' : 'struct');
    }
    const prog = { name, decls, fns: this.fns, wrong: null };
    while (this.fns.length < count) {
      const last = wrong && this.fns.length === count - 1;
      const f = new Fn(this, `f${this.fns.length}`, last);
      try {
        this.fns.push(f.make());
      } catch (e) {
        if (!(e instanceof Stuck)) throw e;
      }
      if (last) prog.wrong = f.wrong;
    }
    return prog;
  }

  copies(t) {
    switch (t.k) {
      case 'str': case 'vec': case 'map': return false;
      case 'opt': return this.copies(t.of);
      case 'res': return this.copies(t.of) && this.copies(t.err);
      case 'struct': return t.s === 'Spot';
      case 'enum': return t.s === 'Way';
      default: return true;
    }
  }

  copyType(d) {
    const { R } = this;
    const known = [...this.structs.keys(), ...this.enums.keys()].filter((n) => n === 'Spot' || n === 'Way');
    return R.pick([R.pick(INTS), R.pick(INTS), R.pick(FLOATS), BOOL, d > 0 && known.length ? type(R.pick(known), 'struct') : I32]);
  }

  /// A random type. `slices`: also ones that borrow.
  type(d = 2, slices = true) {
    const { R } = this;
    const pick = R.int(100);
    if (d <= 0 || pick < 30) return R.pick([...INTS.slice(0, 6), ...FLOATS, BOOL]);
    if (pick < 42) return STR;
    if (pick < 46) return VEC3;
    if (pick < 49) {
      const [a, b] = [this.type(d - 1, false), this.type(d - 1, false)];
      const duo = type(`Duo[${a.s}, ${b.s}]`, 'struct');
      this.structs.set(duo.s, [{ name: 'left', t: a }, { name: 'right', t: b }]);
      return duo;
    }
    if (pick < 62) {
      const known = [...this.structs.keys(), ...this.enums.keys()].filter((n) => !n.includes('['));
      if (known.length) return cache.get(R.pick(known));
    }
    if (pick < 78) return vec(this.type(d - 1, false));
    if (pick < 86) {
      const of = this.type(d - 1, false);
      return of.k === 'opt' || of.k === 'res' ? of : opt(of);
    }
    if (pick < 90) return map(R.pick([STR, STR, I64, U32, BOOL, vec(U32), opt(I64), vec(STR)]), this.type(0), R.chance(0.3));
    if (pick < 92) return LANES;
    return slices ? slice(this.type(d - 1, false)) : I32;
  }

  /// Whether `<` works on it. `total`: and gives every two values an order, which `sort()` needs.
  ordered(t, total = false) {
    switch (t.k) {
      case 'int': case 'bool': case 'str': return true;
      case 'float': return !total;
      case 'vec': case 'slice': case 'opt': return this.ordered(t.of, total);
      case 'res': return this.ordered(t.of, total) && this.ordered(t.err, total);
      default: return false;
    }
  }

  hasFloat(t, seen = new Set()) {
    if (seen.has(t.s)) return false;
    seen.add(t.s);
    if (t.k === 'float' || t.k === 'vec3' || t.k === 'lanes') return true;
    const inner = [t.of, t.err, t.key, t.val, ...(this.structs.get(t.s) ?? []).map((f) => f.t), ...(this.enums.get(t.s) ?? []).map((v) => v.t)];
    return inner.some((x) => x && this.hasFloat(x, seen));
  }
}

class Fn {
  constructor(prog, name, wrong) {
    this.p = prog;
    this.wantWrong = wrong;
    this.wrong = null;
    this.R = prog.R;
    this.name = name;
    this.vars = [];
    this.loops = 0;
    this.closures = 0;
    /// Places that this call lends as `mut`.
    this.lent = [];
    /// Every variable read since the last look, for the closures.
    this.read = new Set();
    this.changed = new Set();
    this.budget = 60;
    this.calls = new Set();
    this.reckless = this.R.chance(0.25) ? prog.reckless : 0;
  }

  // --- names and rules ---

  may(ok) { return ok || (this.reckless > 0 && this.R.chance(this.reckless)); }

  copies(t) { return this.p.copies(t); }

  fresh() {
    const used = new Set(this.vars.map((v) => v.name));
    const free = NAMES.filter((n) => !used.has(n));
    if (this.R.chance(0.08) || !free.length) return this.R.pick(NAMES);
    return this.R.pick(free);
  }

  bind(v) {
    const full = { mut: false, own: true, moved: false, loop: this.loops, closure: this.closures, roots: new Set(), excl: false, done: false, ...v };
    this.vars.push(full);
    return full;
  }

  scoped(make) {
    const n = this.vars.length;
    const out = make();
    this.vars.length = n;
    return out;
  }

  visible() {
    const seen = new Set();
    const out = [];
    for (let i = this.vars.length - 1; i >= 0; i--) {
      if (!seen.has(this.vars[i].name)) out.push(this.vars[i]);
      seen.add(this.vars[i].name);
    }
    return out;
  }

  /// The variables that still borrow from `v`.
  borrowers(v) { return this.vars.filter((x) => !x.done && x.roots.has(v)); }

  /// `p`: the place in `v` that is meant, if it is not all of `v`. Another field than the lent one is free.
  isLent(v, p) {
    const inside = (a, b) => a === b || a.startsWith(`${b}.`) || a.startsWith(`${b}[`);
    return this.lent.some((l) => l.root === v && (!p || inside(l.reach, p.reach) || inside(p.reach, l.reach)));
  }

  readable(v, p) { return !v.moved && !v.done && !this.isLent(v, p) && !this.borrowers(v).some((x) => x.excl); }

  /// Whether `v` may change now. Ends the slices of it that are not needed any more.
  changeable(v, p) {
    if (v.moved || v.done || this.isLent(v, p)) return false;
    const by = this.borrowers(v);
    if (by.length && by.every((x) => x.loop === this.loops && x.closure === this.closures) && this.R.chance(0.5)) {
      by.forEach((x) => { x.done = true; });
      return true;
    }
    return !by.length;
  }

  takeable(v) { return v.own && v.loop === this.loops && v.closure === this.closures && this.changeable(v); }

  // --- places: a variable, or a way into one ---

  /// `why`: 'read' or 'change'. `reach` is the part that Rust borrows: all of a `Vec` for one of its elements.
  places(why, want) {
    const out = [];
    const add = (root, text, t, path, reach) => { if (want(t)) out.push({ root, text, t, path, reach: reach ?? text }); };
    const into = (root, text, t, d, path, reach) => {
      add(root, text, t, path, reach);
      if (d <= 0) return;
      if (t.k === 'struct') for (const f of this.p.structs.get(t.s)) into(root, `${text}.${f.name}`, f.t, d - 1, `${path}.`, reach);
      if (t.k === 'vec' || t.k === 'slice') into(root, `${text}[]`, t.of, d - 1, `${path}[`, reach ?? (t.k === 'vec' ? text : undefined));
      if (t.k === 'vec3') add(root, `${text}.${this.R.pick(['x', 'y', 'z'])}`, F32, `${path}.`, reach);
    };
    for (const v of this.visible()) {
      if (v.t.k === 'fn') continue;
      if (why === 'change' && !this.may(v.mut)) continue;
      into(v, v.name, v.t, 2, '');
    }
    return out;
  }

  /// Fills in the indexes and notes the use. An index may read the list itself.
  use(place, why) {
    (why === 'change' ? this.changed : this.read).add(place.root);
    let { text } = place;
    for (let at; (at = text.indexOf('[]')) >= 0;) {
      const list = text.slice(0, at);
      text = `${list}[${this.R.chance(0.2) ? `${list}.len - 1` : this.index()}]${text.slice(at + 2)}`;
    }
    return text;
  }

  /// `x[i]` takes every integer type, and a method or a range only `usize`.
  index(any = true) {
    if (this.R.chance(0.6)) return String(this.R.int(4));
    const i = this.places('read', (t) => (any ? t.k === 'int' : t === USIZE)).filter((p) => p.path === '' && this.readable(p.root));
    if (!i.length || this.R.chance(0.2)) return 'STEPS';
    return this.use(this.R.pick(i), 'read');
  }

  placeToRead(want) {
    const all = this.places('read', want).filter((p) => this.may(this.readable(p.root, p)));
    if (!all.length) throw new Stuck();
    return this.R.pick(all);
  }

  placeToChange(want) {
    const all = this.places('change', want);
    for (let i = 0; i < 4 && all.length; i++) {
      const p = this.R.pick(all);
      if (this.may(this.changeable(p.root, p))) return p;
    }
    throw new Stuck();
  }

  // --- expressions ---

  /// One of the ways that work out.
  oneOf(ways, last) {
    const left = [...ways];
    while (left.length) {
      const [make] = left.splice(this.R.int(left.length), 1);
      const [vars, moved] = [this.vars.length, this.vars.map((v) => [v.moved, v.done])];
      try {
        return make();
      } catch (e) {
        if (!(e instanceof Stuck)) throw e;
        this.vars.length = vars;
        moved.forEach(([m, d], i) => { this.vars[i].moved = m; this.vars[i].done = d; });
      }
    }
    if (!last) throw new Stuck();
    return last();
  }

  /// A place used as a value.
  value(t) {
    const p = this.placeToRead((x) => x === t);
    if (this.copies(t)) return this.use(p, 'read');
    const whole = !p.path.includes('[');
    if (this.R.chance(0.4) && this.may(whole && this.takeable(p.root))) {
      p.root.moved = true;
      return this.use(p, 'read');
    }
    return `copy(${this.use(p, 'read')})`;
  }

  small() { return String(this.R.int(8)); }

  leaf(t) {
    const { R } = this;
    switch (t.k) {
      case 'int': return R.chance(0.1) ? `${t.s}::MAX` : R.chance(0.15) && t.s[0] === 'i' ? `-${1 + R.int(9)}` : String(R.int(100));
      case 'float': return R.pick(['0.0', '1.5', '-2.0', '100.0']);
      case 'bool': return R.pick(['true', 'false']);
      case 'str': return R.chance(0.2) ? 'TITLE' : R.pick(TEXTS);
      case 'vec3': return `vec3(${this.leaf(F32)}, 1.0, 2.0)`;
      case 'lanes': return `F32x4::splat(${this.leaf(F32)})`;
      case 'vec': return R.chance(0.3) ? 'vec_new()' : `vec_filled(${this.leaf(t.of)}, ${this.small()})`;
      case 'slice': return this.borrowed(t);
      case 'opt': return R.chance(0.3) ? 'None' : `some(${this.leaf(t.of)})`;
      case 'res': return R.chance(0.3) ? `err(${this.leaf(t.err)})` : `ok(${this.leaf(t.of)})`;
      case 'map': return `${base(t)}::new()`;
      case 'struct': return `${base(t)} { ${this.p.structs.get(t.s).map((f) => `${f.name}: ${this.leaf(f.t)}`).join(', ')} }`;
      case 'enum': {
        const v = R.pick(this.p.enums.get(t.s));
        return `${t.s}::${v.name}${v.t ? `(${this.leaf(v.t)})` : ''}`;
      }
      default: throw new Stuck();
    }
  }

  /// A value of type `t` that is used up.
  expr(t, d = 2) {
    if (t.k === 'slice') return this.borrowed(t);
    if (d <= 0 || this.budget-- <= 0) return this.R.chance(0.6) ? this.oneOf([() => this.value(t)], () => this.leaf(t)) : this.leaf(t);
    const e = (x) => this.expr(x, d - 1);
    const ways = [
      () => this.value(t), () => this.value(t), () => this.value(t),
      () => `(if ${this.cond(d - 1)} { ${e(t)} } else { ${e(t)} })`,
      () => this.callFor(t, d),
      () => this.callFor(t, d),
      () => this.matchExpr(t, d),
      () => this.scoped(() => {
        const of = this.p.type(1, false);
        const init = e(of);
        const v = this.bind({ name: this.fresh(), t: of });
        return `{ let ${v.name}: ${of.s} = ${init}; ${e(t)} }`;
      }),
      () => `${this.readable1(opt(t))}.unwrap_or(${e(t)})`,
      () => `same(${e(t)})`,
      ...this.waysFor(t, d, e),
    ];
    if (this.copies(t)) {
      ways.push(() => `choose(${this.cond(d - 1)}, ${e(t)}, ${e(t)})`);
      ways.push(() => `${this.chain(t)}.fold(${this.leaf(t)}, ${this.closure([t, t], () => this.value(t))})`);
    }
    return this.oneOf(ways, () => this.leaf(t));
  }

  /// `xs.iter()` over values of type `t`, and up to two more steps.
  chain(t) {
    const steps = [
      () => `.filter(${this.closure([t], () => this.cond(0))})`,
      () => `.map(${this.closure([t], () => this.oneOf([() => this.value(t)], () => this.leaf(t)))})`,
      () => this.R.pick(['.rev()', `.skip(${this.small()})`, `.take(${this.small()})`]),
    ];
    return `${this.part(slice(t))}.iter()${Array.from({ length: this.R.int(3) }, () => this.R.pick(steps)()).join('')}`;
  }

  /// A closure that is only an argument: it reads its parameters and what is around it.
  closure(params, body) {
    this.closures++;
    try {
      return this.scoped(() => {
        const names = params.map((t) => this.bind({ name: this.fresh(), t }).name);
        if (new Set(names).size < names.length) throw new Stuck();
        return `|${names.join(', ')}| ${body()}`;
      });
    } finally {
      this.closures--;
    }
  }

  /// An option that can be used up: one that copies, or a copy.
  readable1(t) {
    const p = this.placeToRead((x) => x === t);
    return this.copies(t) ? this.use(p, 'read') : `copy(${this.use(p, 'read')})`;
  }

  waysFor(t, d, e) {
    const { R } = this;
    const sign = () => R.pick(['+', '-', '*', '/']);
    const onLanes = () => [() => `(${e(t)} ${sign()} ${e(R.pick([t, F32]))})`, () => `(${e(F32)} ${sign()} ${e(t)})`, () => `(-(${e(t)}))`];
    switch (t.k) {
      case 'int': {
        const ways = [
          () => `(${e(t)} ${R.pick(['+', '-', '*', '/', '%', '&', '|', '^'])} ${e(t)})`,
          () => {
            const x = e(R.pick([...INTS, ...FLOATS]));
            return `(${t.s[0] !== 'i' && /^-\d+$/.test(x) ? x.slice(1) : x} as ${t.s})`;
          },
          () => `(${this.value(t)}).${R.pick(['wrapping_add', 'wrapping_mul', 'saturating_sub', 'min', 'max'])}(${e(t)})`,
          () => `(${e(t)} << ${R.int(8)})`,
          () => `${R.pick(['min', 'max'])}_${t.s}(${e(t)}, ${e(t)})`,
          () => `clamp_${t.s}(${e(t)}, ${e(t)}, ${e(t)})`,
          () => `larger(${e(t)}, ${e(t)})`,
          () => `total(${this.borrowed(slice(t))})`,
          () => `middle(${e(t)}, ${e(t)}, ${e(t)})`,
          () => `or_empty(${this.use(this.placeToRead((x) => x === opt(t)), 'read')})`,
          () => this.mapRead(t, e),
          () => `${this.chain(t)}.${R.pick(['min', 'max'])}().unwrap_or(${e(t)})`,
        ];
        const c = this.p.consts.find((x) => x.t === t);
        if (c) ways.push(() => c.name);
        if (t === USIZE) {
          const long = (x) => x.k === 'vec' || x.k === 'slice' || x.k === 'str';
          ways.push(() => `${this.use(this.placeToRead(long), 'read')}.len`);
          ways.push(() => `count(${this.borrowed(slice(this.p.type(1, false)))})`);
          ways.push(() => `${this.chain(this.p.copyType(1))}.count()`);
        }
        return ways;
      }
      case 'float': {
        const ways = [
          () => `(${e(t)} ${R.pick(['+', '-', '*', '/'])} ${e(t)})`,
          () => `(${e(R.pick(INTS))} as ${t.s})`,
          () => `(${this.value(t)}).${R.pick(['abs', 'sqrt', 'floor'])}()`,
          () => this.mapRead(t, e),
        ];
        if (t === F32) ways.push(() => `dot3(${e(VEC3)}, ${e(VEC3)})`, () => `${e(LANES)}.hsum()`, () => `max_f32(${e(t)}, ${e(t)})`);
        return ways;
      }
      case 'bool': return [() => this.cond(d), () => `!${e(BOOL)}`];
      case 'str': return [
        () => `(${this.text()} + ${this.text()})`,
        () => `(${this.value(R.pick(INTS))}).to_string()`,
        () => `${this.use(this.placeToRead((x) => x === STR), 'read')}.${R.pick(['to_uppercase', 'to_lowercase'])}()`,
      ];
      case 'vec3': return [...onLanes(), () => `scale_v3(${e(t)}, ${e(F32)})`];
      case 'lanes': return [
        ...onLanes(),
        () => `${e(t)}.${R.pick(['add', 'mul', 'min'])}(${e(t)})`,
        () => `F32x4::load(${this.use(this.placeToRead((x) => (x.k === 'vec' || x.k === 'slice') && x.of === F32), 'read')}, ${this.small()})`,
      ];
      case 'vec': return [
        () => `[${Array.from({ length: 1 + R.int(3) }, () => e(t.of)).join(', ')}]`,
        () => `vec_filled(${e(t.of)}, ${this.small()})`,
        () => `copy(${this.part(slice(t.of))})`,
        () => `${this.part(slice(t.of))}.to_vec()`,
        () => { if (!this.copies(t.of)) throw new Stuck(); return `${this.chain(t.of)}.collect()`; },
      ];
      case 'opt': {
        const list = (x) => (x.k === 'vec' || x.k === 'slice') && x.of === t.of;
        return [
          () => `some(${e(t.of)})`,
          () => `${this.use(this.placeToRead(list), 'read')}.${R.pick(['first()', 'last()', `get(${this.small()})`])}`,
          () => `${this.use(this.placeToChange((x) => x.k === 'vec' && x.of === t.of), 'change')}.pop()`,
          () => { if (!this.copies(t.of)) throw new Stuck(); return `front(${this.borrowed(slice(t.of))})`; },
          () => {
            const p = this.placeToRead((x) => x.k === 'map' && x.val === t.of);
            return `${this.use(p, 'read')}.get(${this.keyFor(p.t.key)})`;
          },
        ];
      }
      case 'res': return [() => `ok(${e(t.of)})`, () => `err(${e(t.err)})`];
      case 'struct': return [() => `${base(t)} { ${this.p.structs.get(t.s).map((f) => `${f.name}: ${e(f.t)}`).join(', ')} }`];
      case 'enum': return [() => {
        const v = R.pick(this.p.enums.get(t.s));
        return `${t.s}::${v.name}${v.t ? `(${e(v.t)})` : ''}`;
      }];
      default: return [];
    }
  }

  mapRead(t, e) {
    const p = this.placeToRead((x) => x.k === 'map' && x.val === t);
    return `${this.use(p, 'read')}.get_or(${this.keyFor(p.t.key)}, ${e(t)})`;
  }

  /// A key to look up: only read, so a borrowed `str` will do.
  keyFor(t) {
    return this.oneOf([() => this.use(this.placeToRead((x) => x === t), 'read'), () => this.leaf(t)]);
  }

  /// Text that is only read.
  text() {
    return this.oneOf([() => this.use(this.placeToRead((x) => x === STR), 'read'), () => this.leaf(STR), () => this.expr(STR, 0)]);
  }

  cond(d) {
    const { R } = this;
    if (d <= 0) return this.oneOf([() => this.value(BOOL), () => this.compare(0)], () => this.leaf(BOOL));
    const list = (x) => x.k === 'vec' || x.k === 'slice';
    return this.oneOf([
      () => this.compare(d), () => this.compare(d), () => this.compare(d),
      () => {
        const t = this.p.copyType(1);
        return `${this.chain(t)}.${R.pick(['any', 'all'])}(${this.closure([t], () => this.cond(0))})`;
      },
      () => `(${this.cond(d - 1)} ${R.pick(['&&', '||'])} ${this.cond(d - 1)})`,
      () => `${this.use(this.placeToRead((x) => x.k === 'opt'), 'read')}.${R.pick(['is_some', 'is_none'])}()`,
      () => `${this.use(this.placeToRead((x) => list(x) || x === STR), 'read')}.is_empty()`,
      () => `${this.use(this.placeToRead((x) => x === STR), 'read')}.${R.pick(['contains', 'starts_with', 'ends_with'])}(${this.text()})`,
      () => {
        const p = this.placeToRead(list);
        return `${this.use(p, 'read')}.contains(${this.oneOf([() => this.use(this.placeToRead((x) => x === p.t.of), 'read')], () => this.leaf(p.t.of))})`;
      },
      () => {
        const p = this.placeToRead((x) => x.k === 'map');
        return `${this.use(p, 'read')}.contains_key(${this.keyFor(p.t.key)})`;
      },
    ], () => this.leaf(BOOL));
  }

  /// Comparing only reads, so both sides can be borrowed.
  compare(d) {
    const { R } = this;
    const t = this.oneOf([() => this.placeToRead(() => true).t], () => R.pick(INTS));
    const ordered = this.may(this.p.ordered(t));
    if (['slice', 'map', 'res', 'opt', 'vec'].includes(t.k)) {
      const two = [1, 2].map(() => this.use(this.placeToRead((x) => x === t), 'read'));
      return two.join(` ${R.pick(ordered ? ['==', '<', '>='] : ['==', '!='])} `);
    }
    const side = () => this.oneOf([
      () => this.use(this.placeToRead((x) => x === t), 'read'),
      ...(t.k === 'struct' || d <= 0 ? [] : [() => this.expr(t, d - 1)]),
    ], () => (t.k === 'struct' ? `copy(${this.use(this.placeToRead((x) => x === t), 'read')})` : this.leaf(t)));
    return `${side()} ${R.pick(ordered ? ['==', '!=', '<', '<=', '>', '>='] : ['==', '!='])} ${side()}`;
  }

  /// A slice, or a `Vec` where one is expected.
  borrowed(t) {
    return this.oneOf([
      () => this.part(t),
      () => this.use(this.placeToRead((x) => x === t || x === vec(t.of)), 'read'),
      () => this.use(this.placeToRead((x) => x === t || x === vec(t.of)), 'read'),
      () => { const c = this.p.consts.find((x) => x.t === t); if (!c) throw new Stuck(); return c.name; },
    ], () => `[${this.leaf(t.of)}, ${this.leaf(t.of)}]`);
  }

  part(t) {
    const p = this.placeToRead((x) => x === t || x === vec(t.of));
    const text = this.use(p, 'read');
    const [a, b] = [this.index(), this.index()];
    return `${text}[${this.R.pick([`${a}..${b}`, `${a}..`, `..${b}`, `${a}..=${b}`, `${a}..${text}.len`, '..'])}]`;
  }

  matchExpr(t, d) {
    const { R } = this;
    const [on, arms] = this.matchOn(d);
    const texts = this.branches(arms.map((a) => () => {
      const body = a.bind ? this.scoped(() => { a.bind(); return this.expr(t, d - 1); }) : this.expr(t, d - 1);
      return `${a.pattern} => ${R.chance(0.15) ? `{ ${body} }` : body}`;
    }));
    return `(match ${on} { ${texts.join(', ')} })`;
  }

  /// What was moved in one branch is gone afterwards, but still there in the other branches.
  branches(makes) {
    const before = this.vars.map((v) => v.moved);
    const after = [...before];
    const out = [];
    for (const make of makes) {
      before.forEach((m, i) => { this.vars[i].moved = m; });
      out.push(make());
      before.forEach((_, i) => { after[i] ||= this.vars[i].moved; });
    }
    after.forEach((m, i) => { this.vars[i].moved = m; });
    return out;
  }

  /// Something to match on, and patterns that cover all of it.
  matchOn(d) {
    const { R } = this;
    const fits = (x) => ['enum', 'opt', 'res', 'int', 'bool'].includes(x.k) || x === STR;
    let place = null;
    let t;
    let on;
    if (R.chance(0.75)) {
      place = this.placeToRead(fits);
      t = place.t;
      on = this.use(place, 'read');
    } else {
      t = this.p.type(2, false);
      if (!fits(t)) throw new Stuck();
      on = this.oneOf([() => this.callFor(t, d)]);
    }
    const name = this.fresh();
    // The name in an arm borrows from what is matched, or is the value itself.
    const bindTo = (of) => () => this.bind({ name, t: of, own: !place || this.copies(of), roots: new Set(place && !this.copies(of) ? [place.root] : []) });
    const all = (rows) => {
      if (rows.length > 1 && R.chance(0.2)) return [...rows.slice(0, 1 + R.int(rows.length - 1)), { pattern: '_' }];
      return this.may(false) ? rows.slice(1) : rows;
    };
    const holds = (head, of) => (R.chance(0.85) ? { pattern: `${head}(${name})`, bind: bindTo(of) } : { pattern: `${head}(_)` });
    switch (t.k) {
      case 'enum': return [on, all(this.p.enums.get(t.s).map((v) => (v.t ? holds(`${t.s}::${v.name}`, v.t) : { pattern: `${t.s}::${v.name}` })))];
      case 'opt': return [on, all([holds('Some', t.of), { pattern: 'None' }])];
      case 'res': return [on, all([holds('Ok', t.of), holds('Err', t.err)])];
      case 'bool': return [on, all([{ pattern: 'true' }, { pattern: 'false' }])];
      case 'str': return [on, [{ pattern: '"a"' }, { pattern: '"b"' }, R.chance(0.3) ? { pattern: name, bind: bindTo(STR) } : { pattern: '_' }]];
      default: {
        const low = t.s[0] === 'i' && R.chance(0.3) ? '-1' : '7';
        return [on, [{ pattern: '0' }, { pattern: low }, R.chance(0.5) ? { pattern: name, bind: bindTo(t) } : { pattern: '_' }]];
      }
    }
  }

  // --- calls ---

  callFor(t, d) {
    const fns = this.p.fns.filter((f) => f.ret === t && f.name !== this.name);
    const closures = this.visible().filter((v) => v.t.k === 'fn' && v.t.ret === t && this.may(this.readable(v)));
    if (closures.length && (!fns.length || this.R.chance(0.6))) {
      const f = this.R.pick(closures);
      this.read.add(f);
      return `${f.name}(${f.t.params.map((p) => this.expr(p, d - 1)).join(', ')})`;
    }
    if (!fns.length) throw new Stuck();
    return this.call(this.R.pick(fns), d);
  }

  /// `f(..)`. The `mut` arguments come first here, because the others may not borrow from the same variables.
  call(f, d) {
    const outer = this.lent;
    this.lent = [...outer];
    this.calls.add(f.name);
    try {
      const args = [];
      f.params.forEach((p, i) => {
        if (p.mode !== 'mut' && p.mode !== 'out') return;
        const place = this.placeToChange((x) => x === p.t || (p.t.k === 'slice' && x === vec(p.t.of)));
        let text = this.use(place, 'change');
        if (p.t.k === 'slice' && this.R.chance(0.3)) text += `[${this.index()}..]`;
        args[i] = `${p.mode} ${text}`;
        this.lent.push(place);
      });
      f.params.forEach((p, i) => {
        if (p.mode === 'mut' || p.mode === 'out') return;
        if (p.mode === 'move') {
          const text = this.expr(p.t, d - 1);
          // `move n` of a number makes `n` unusable as well.
          const v = this.visible().find((x) => x.name === text);
          const word = this.R.chance(0.4) && (!v || v.moved || this.may(this.takeable(v)));
          if (word && v) v.moved = true;
          args[i] = word ? `move ${text}` : text;
        } else if (p.t.k === 'slice') {
          args[i] = this.borrowed(p.t);
        } else {
          args[i] = this.oneOf([() => this.use(this.placeToRead((x) => x === p.t), 'read'), () => this.expr(p.t, d - 1)]);
        }
      });
      return `${f.name}(${args.join(', ')})`;
    } finally {
      this.lent = outer;
    }
  }

  // --- statements ---

  stmts(n, d) {
    const out = [];
    for (let i = 0; i < n; i++) {
      this.budget = 24;
      const make = [
        () => this.letStmt(d), () => this.letStmt(d), () => this.letStmt(d), () => this.letPart(), () => this.letClosure(),
        () => this.assign(), () => this.assign(), () => this.change(), () => this.change(), () => this.callStmt(),
        ...(d > 0 ? [() => this.ifStmt(d), () => this.loop(d), () => this.matchStmt(d), () => this.blockStmt(d)] : []),
      ];
      try {
        out.push(this.oneOf(make));
      } catch (e) {
        if (!(e instanceof Stuck)) throw e;
      }
    }
    return out;
  }

  letStmt() {
    const { R } = this;
    const t = this.p.type(2);
    if (t.k === 'slice') return this.letPart(t);
    const init = this.expr(t);
    const typed = !R.chance(0.35) || /vec_new|None|DetMap|\b(ok|err)\(|: \[\]/.test(init);
    const mut = R.chance(0.5);
    const v = this.bind({ name: this.fresh(), t, mut });
    return line(`let ${mut ? 'mut ' : ''}${v.name}${typed ? `: ${t.s}` : ''} = ${init};`);
  }

  letPart(t = slice(this.p.type(1, false))) {
    const { R } = this;
    const p = this.placeToRead((x) => (x === t || x === vec(t.of)));
    let text = this.use(p, 'read');
    const typed = p.t.k === 'vec' ? R.chance(0.3) : R.chance(0.5);
    if (p.t.k === 'vec' ? !typed : R.chance(0.7)) text += R.pick([`[${this.index()}..]`, `[..${this.index()}]`, `[${this.index()}..${this.index()}]`]);
    else if (R.chance(0.3)) text = `rest_of(${text})`;
    const v = this.bind({ name: this.fresh(), t, mut: false, roots: new Set([p.root, ...p.root.roots]) });
    return line(`let ${v.name}${typed ? `: ${t.s}` : ''} = ${text};`);
  }

  letClosure() {
    const { R } = this;
    const params = Array.from({ length: R.int(3) }, () => R.pick([I64, U32, F32, BOOL, STR, USIZE]));
    const ret = R.pick([I64, U32, F32, BOOL, STR]);
    const [read, changed] = [this.read, this.changed];
    [this.read, this.changed] = [new Set(), new Set()];
    this.closures++;
    let body;
    let names;
    try {
      body = this.scoped(() => {
        names = params.map((t) => this.bind({ name: this.fresh(), t }).name);
        if (new Set(names).size < names.length) throw new Stuck();
        if (R.chance(0.3)) {
          const n = this.placeToChange((x) => x.k === 'int');
          const text = this.use(n, 'change');
          return `{ ${text} ${R.pick(['=', '+='])} ${this.expr(n.t, 1)}; ${this.expr(ret, 1)} }`;
        }
        return this.expr(ret, 1);
      });
    } finally {
      this.closures--;
    }
    const uses = new Set([...this.read, ...this.changed].filter((v) => this.vars.includes(v)));
    const excl = this.changed.size > 0;
    for (const v of this.read) read.add(v);
    for (const v of this.changed) changed.add(v);
    [this.read, this.changed] = [read, changed];
    const f = this.bind({ name: this.fresh(), t: { s: 'closure', k: 'fn', params, ret }, roots: uses, excl });
    // Its first call tells the types of its parameters.
    const out = this.bind({ name: this.fresh(), t: ret });
    const args = params.map((p) => this.leaf(p)).join(', ');
    if (out.name === f.name) f.done = true;
    return { parts: [], end: `let ${f.name} = |${names.join(', ')}| ${body}; let ${out.name}: ${ret.s} = ${f.name}(${args});` };
  }

  assign() {
    const { R } = this;
    const p = this.placeToChange((x) => x.k !== 'slice' && x.k !== 'fn');
    const vector = p.t.k === 'vec3' || p.t.k === 'lanes';
    const op = p.t.k === 'int' || p.t.k === 'float' || vector ? R.pick(['=', '=', '+=', '-=', '*=']) : p.t === STR ? R.pick(['=', '+=']) : '=';
    const value = p.t === STR && op === '+=' ? this.text() : this.expr(vector && op !== '=' ? R.pick([p.t, F32]) : p.t);
    const text = this.use(p, 'change');
    if (p.path === '' && op === '=' && p.root.loop === this.loops) p.root.moved = false;
    return line(`${text} ${op} ${value};`);
  }

  /// A method that changes its receiver.
  change() {
    const { R } = this;
    const p = this.placeToChange((x) => x.k === 'vec' || x.k === 'slice' || x.k === 'map' || x === STR || x.k === 'opt');
    const e = (t) => this.expr(t, 1);
    const n = () => this.index(false);
    // The receiver cannot be lent to its own method.
    const beside = (make) => {
      const { moved } = p.root;
      p.root.moved = this.reckless === 0;
      try { return make(); } finally { p.root.moved = moved; }
    };
    const ways = {
      vec: () => R.pick([
        () => `push(${e(p.t.of)})`, () => `push(${e(p.t.of)})`, () => `insert(${n()}, ${e(p.t.of)})`, () => `remove(${n()})`, () => 'pop()',
        () => `truncate(${n()})`, () => 'clear()', () => `swap(${n()}, ${n()})`, () => 'reverse()', () => `resize(${n()}, ${e(p.t.of)})`,
        () => `extend_from_slice(${beside(() => this.borrowed(slice(p.t.of)))})`,
        () => 'dedup()',
        () => { if (!this.may(this.p.ordered(p.t.of, true))) throw new Stuck(); return 'sort()'; },
      ])(),
      slice: () => R.pick([() => `swap(${n()}, ${n()})`, () => 'reverse()', () => `fill(${e(p.t.of)})`, () => `swap(0, ${p.text.includes('[]') ? 1 : `${p.text}.len - 1`})`])(),
      map: () => R.pick([() => `insert(${e(p.t.key)}, ${e(p.t.val)})`, () => (p.t.fast ? 'len()' : `remove(${this.keyFor(p.t.key)})`)])(),
      str: () => R.pick([() => `push_str(${beside(() => this.text())})`, () => 'clear()', () => `truncate(${n()})`])(),
      opt: () => R.pick([() => 'take()', () => `replace(${e(p.t.of)})`])(),
    };
    const call = ways[p.t.k]();
    return line(`${this.use(p, 'change')}.${call};`);
  }

  callStmt() {
    const fns = this.p.fns.filter((f) => f.params.some((p) => p.mode === 'mut' || p.mode === 'out'));
    if (!fns.length) throw new Stuck();
    const f = this.R.pick(fns);
    const text = this.call(f, 1);
    if (f.ret === VOID || f.ret.k === 'slice' || this.R.chance(0.4)) return line(`${text};`);
    const v = this.bind({ name: this.fresh(), t: f.ret });
    return line(`let ${v.name} = ${text};`);
  }

  ifStmt(d) {
    const cond = this.cond(1);
    const body = () => this.scoped(() => this.stmts(1 + this.R.int(3), d - 1));
    const two = this.R.chance(0.5);
    const early = this.R.chance(0.2);
    const [then, other] = this.branches([() => {
      const stmts = body();
      if (early) stmts.push(line(this.scoped(() => this.ret())));
      return stmts;
    }, two ? body : () => []]);
    return { parts: [{ head: `if ${cond} {`, body: then }, ...(two ? [{ head: '} else {', body: other }] : [])] };
  }

  loop(d) {
    const { R } = this;
    const count = R.chance(0.7);
    const head = count ? `0..${this.index(false)}` : `${this.cond(1)}`;
    this.loops++;
    try {
      return this.scoped(() => {
        const name = count ? this.bind({ name: this.fresh(), t: USIZE }).name : '';
        const body = this.stmts(1 + R.int(3), d - 1);
        if (R.chance(0.2)) body.push({ parts: [{ head: `if ${this.cond(0)} {`, body: [line(R.pick(['break;', 'cont;']))] }] });
        if (!count) body.push(line('break;'));
        return { parts: [{ head: count ? `for ${name} in ${head} {` : `while ${head} {`, body }] };
      });
    } finally {
      this.loops--;
    }
  }

  matchStmt(d) {
    const [on, arms] = this.matchOn(1);
    const parts = this.branches(arms.map((a) => () => this.scoped(() => {
      if (a.bind) a.bind();
      return { head: `${a.pattern} => {`, body: this.stmts(1 + this.R.int(2), d - 1) };
    })));
    parts.forEach((p, i) => { if (i) p.head = `}, ${p.head}`; });
    parts[0].head = `match ${on} { ${parts[0].head}`;
    return { parts, end: '} }' };
  }

  blockStmt(d) {
    return this.scoped(() => ({ parts: [{ head: '{', body: this.stmts(1 + this.R.int(3), d - 1) }] }));
  }

  ret() {
    this.budget = 24;
    if (this.sig.ret === VOID) return 'ret;';
    return `ret ${this.sig.ret.k === 'slice' ? this.returned(this.sig.ret) : this.expr(this.sig.ret)};`;
  }

  /// A slice that outlives the function: a part of the parameter it came in with.
  returned(t) {
    const from = (v) => v.kind === 'param' || [...v.roots].some((r) => r.kind === 'param');
    const all = this.places('read', (x) => x === t || x === vec(t.of)).filter((p) => this.may(this.readable(p.root) && from(p.root) && !p.root.own));
    if (!all.length) throw new Stuck();
    return `${this.use(this.R.pick(all), 'read')}[${this.index()}..]`;
  }

  make() {
    const { R, p } = this;
    let ret = R.chance(0.15) ? VOID : p.type(2);
    if (ret.k === 'slice' || ret.k === 'map') ret = R.chance(0.6) ? slice(p.type(1, false)) : I64;
    const tries = R.chance(0.12);
    if (tries && ret.k !== 'slice' && ret !== VOID && ret.k !== 'opt' && ret.k !== 'res') ret = res(ret, STR);
    const params = [];
    const count = 1 + R.int(4);
    for (let i = 0; i < count; i++) {
      const mode = R.pick(['read', 'read', 'read', 'read', 'mut', 'mut', 'move', 'out']);
      let t = p.type(2);
      if (ret.k === 'slice' && i > 0) t = R.pick([U32, USIZE, F32]);
      if (t.k === 'slice' && mode === 'out') t = t.of;
      params.push({ name: this.freshParam(params), t, mode: ret.k === 'slice' && i > 0 ? 'read' : mode });
    }
    // The slice that comes back is a part of the first parameter.
    if (ret.k === 'slice') params[0] = { name: params[0].name, t: R.chance(0.7) ? ret : vec(ret.of), mode: R.pick(['read', 'read', 'mut']) };
    this.sig = { ret };
    for (const x of params) {
      const lets = x.mode !== 'read' && !(x.mode === 'move' && x.t.k === 'slice');
      this.bind({ name: x.name, t: x.t, mut: lets, own: x.mode === 'move' || this.copies(x.t), kind: 'param' });
      if (x.t.k === 'slice') this.vars[this.vars.length - 1].own = false;
    }
    const body = this.stmts(3 + R.int(6), 2);
    if (this.wantWrong) {
      this.wrong = this.oneOf([() => this.wrongStmt()]);
      this.wrong.line = line(this.wrong.text);
      body.push(this.wrong.line);
    }
    let last;
    for (let i = 0; !last; i++) {
      try { last = this.ret(); } catch (e) {
        if (!(e instanceof Stuck) || i > 8) throw e;
      }
    }
    if (ret !== VOID) body.push(line(R.chance(0.15) ? last.slice(4, -1) : last));
    const list = params.map((x) => `${x.mode === 'read' ? '' : `${x.mode} `}${x.name}: ${x.t.s}`).join(', ');
    // On a line of its own: those who read the text look for `pub fn` at the start of a line.
    const target = /[147]$/.test(this.name) ? '@target(avx2)\n' : '';
    return { name: this.name, head: `${target}pub fn ${this.name}(${list})${ret === VOID ? '' : ` ${ret.s}`}`, params, ret, body, calls: this.calls, careful: this.reckless === 0 };
  }

  /// One statement that breaks one rule, whatever the rest of the function does.
  wrongStmt() {
    const { R } = this;
    const whole = (want) => {
      const v = this.visible().filter((x) => want(x) && !x.moved && !x.done && x.t.k !== 'fn');
      if (!v.length) throw new Stuck();
      return R.pick(v);
    };
    const owned = () => whole((v) => v.own && !this.copies(v.t) && !this.borrowers(v).length);
    const ints = () => whole((v) => v.t.k === 'int').name;
    const enumOf = () => whole((v) => v.t.k === 'enum');
    const makes = [
      ['OWN002', () => { const v = owned().name; return `let zz1 = ${v}; let zz2 = ${v};`; }],
      ['OWN002', () => { const v = whole((x) => x.own && x.t.k === 'vec' && !this.borrowers(x).length).name; return `let zz1 = || ${v}; let zz2 = zz1(); let zz3 = zz1();`; }],
      ['OWN002', () => { const v = owned(); return `let mut zz1: Vec[${v.t.s}] = vec_new(); for zz2 in 0..3 { zz1.push(${v.name}); }`; }],
      ['OWN003', () => `${whole((v) => !v.mut && v.t.k === 'int').name} += 1;`],
      ['OWN003', () => `${whole((v) => !v.mut && v.t.k === 'vec').name}.clear();`],
      ['OWN007', () => `let zz1 = same(${whole((v) => v.kind === 'param' && !v.own && !this.copies(v.t)).name});`],
      ['OWN007', () => `let zz1 = ${whole((v) => (v.t.k === 'vec' || v.t.k === 'slice') && !this.copies(v.t.of)).name}[0];`],
      ['OWN008', () => { const v = whole((x) => x.mut && x.t.k === 'vec').name; return `let zz1 = ${v}[0..]; ${v}.clear(); let zz2 = zz1.len;`; }],
      ['OWN008', () => { const v = whole((x) => x.mut && x.t.k === 'slice' && x.t.of.k === 'int').name; return `let zz1 = ${v}[0..2]; ${v}[0] = 1; let zz2 = zz1[0];`; }],
      ['OWN009', () => 'let mut zz1: []u32 = [1]; { let zz2: Vec[u32] = vec_filled(1, 2); zz1 = zz2[0..]; } let zz3 = zz1.len;'],
      ['OWN001', () => { const v = whole((x) => x.mut && x.t.k === 'vec' && this.copies(x.t.of)).name; return `both(mut ${v}, mut ${v});`; }],
      ['NAM001', () => `let zz1 = ${ints()} + zz_none;`],
      ['NAM002', () => `let zz1 = zz_none(${ints()});`],
      ['NAM003', () => `let zz1 = ${whole((v) => v.t.k !== 'map').name}.zz_none();`],
      ['NAM004', () => `let zz1 = ${whole((v) => v.t.k === 'struct').name}.zz_none;`],
      ['NAM005', () => 'let zz1: ZzNone = 1;'],
      ['NAM006', () => `let zz1 = ${enumOf().t.s}::ZzNone;`],
      ['NAM009', () => 'let zz1 = Duo { left: 1, left: 2, right: 3 };'],
      ['TYP002', () => { const v = whole((x) => x.t.k === 'struct').name; return `let zz1 = ${v} < ${v};`; }],
      ['TYP002', () => `let zz1 = ${ints()}(1);`],
      ['TYP003', () => 'let zz1: Duo[u32] = Duo { left: 1, right: 2 };'],
      ['TYP013', () => { const v = whole((x) => !this.p.ordered(x.t) && this.copies(x.t)).name; return `let zz1 = larger(${v}, ${v});`; }],
      ['TYP013', () => { const v = whole((x) => x.mut && x.t.k === 'vec' && !this.p.ordered(x.t, true)).name; return `${v}.sort();`; }],
      ['TYP013', () => 'let mut zz1 = DetMap::new(); zz1.insert(1.5, 2);'],
      ['TYP013', () => `let zz1 = total([${whole((x) => x.t === BOOL).name}]);`],
      ['TYP001', () => `let zz1: bool = ${whole((v) => v.t !== BOOL && this.copies(v.t)).name};`],
      ['TYP001', () => `let zz1: str = ${ints()};`],
      ['TYP001', () => `let zz1 = count(${ints()});`],
      ['TYP002', () => `let zz1 = ${ints()} + 1.5;`],
      ['TYP002', () => `let zz1 = ${ints()} && true;`],
      ['TYP003', () => `let zz1 = larger(${ints()});`],
      ['TYP004', () => `if ${ints()} { }`],
      ['TYP006', () => 'let zz1: u8 = 256;'],
      ['TYP007', () => 'let zz1 = Duo { left: 1 };'],
      ['TYP008', () => { const v = enumOf(); return `match ${v.name} { ${v.t.s}::V0 => {} }`; }],
      ['TYP008', () => `let zz1 = match ${ints()} { 0 => 1, 1 => 2 };`],
      ['TYP014', () => R.pick(['break;', 'if true { cont; }'])],
    ];
    for (let i = 0; i < 40; i++) {
      const [code, make] = R.pick(makes);
      try {
        return { code, text: make() };
      } catch (e) {
        if (!(e instanceof Stuck)) throw e;
      }
    }
    throw new Stuck();
  }

  freshParam(params) {
    return this.R.pick(NAMES.filter((n) => !params.some((p) => p.name === n)));
  }
}
