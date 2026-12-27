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
const VOID = type('void', 'void');
const vec = (of) => type(`Vec[${of.s}]`, 'vec', { of });
const slice = (of) => type(`[]${of.s}`, 'slice', { of });
const arr = (of, n) => type(`[${of.s}; ${n}]`, 'array', { of, n });
const nests = (of) => ['slice', 'opt', 'res'].includes(of.k);
const opt = (of) => type(nests(of) ? `Option[${of.s}]` : `${of.s}?`, 'opt', { of });
const res = (of, err) => type(nests(of) ? `Result[${of.s}, ${err.s}]` : `${of.s}!${err.s}`, 'res', { of, err });
const map = (key, val, fast = false) => type(`${fast ? 'Fast' : ''}DetMap[${key.s}, ${val.s}]`, 'map', { key, val, fast });
/// A list of structs with one list for each field, and such a list: its length cannot change alone.
const SOA = type('SoaVec[Dot]', 'soa');
const column = (of) => type(`column of ${of.s}`, 'column', { of });
/// Values with handles for them. Only `arenaStmt` makes these.
const arena = (of, name) => type(`${name}[${of.s}]`, 'arena', { of });
const handle = (of) => type(`Id[${of.s}]`, 'id', { of });
const isList = (t) => ['vec', 'slice', 'array', 'column'].includes(t.k);
/// Lists that fit where a `[]of` is asked for.
const listOf = (of) => (t) => isList(t) && t.of === of;

const INTS = ['i32', 'i64', 'u8', 'u32', 'u64', 'usize', 'i16', 'u16', 'i8'].map(num);
const FLOATS = ['f32', 'f64'].map(num);
const [I32, I64, U8, U32, , USIZE, I16] = INTS;
const [F32, F64] = FLOATS;
const [VEC2, VEC3, VEC4] = [2, 3, 4].map((n) => type(`Vec${n}`, 'vec3', { parts: 'xyzw'.slice(0, n) }));
const SIMD = [['F32x4', F32, 4], ['F64x2', F64, 2], ['I32x4', I32, 4], ['U32x4', U32, 4], ['I16x8', I16, 8], ['U8x16', U8, 16]]
  .map(([s, lane, n]) => type(s, 'lanes', { lane, n }));
const LANES = SIMD[0];

/// Structs and enums with type parameters.
const FAMILIES = {
  Duo: { text: 'struct Duo[A, B] { left: A, right: B }', fields: (a, b) => ({ left: a, right: b }) },
  Wrap: { text: 'struct Wrap[T] { item: T, more: Vec[T], last: T?, count: u32 }', fields: (t) => ({ item: t, more: vec(t), last: opt(t), count: U32 }) },
  Twin: { text: '@copy struct Twin[T] { one: T, two: [T; 2] }', fields: (t) => ({ one: t, two: arr(t, 2) }), copy: true },
  Either: { text: 'enum Either[A, B] { Left(A), Right(B), Neither }', variants: (a, b) => ({ Left: a, Right: b, Neither: null }) },
};
function family(name, ...args) {
  const f = FAMILIES[name];
  const list = Object.entries((f.fields ?? f.variants)(...args)).map(([n, t]) => ({ name: n, t }));
  return type(`${name}[${args.map((a) => a.s).join(', ')}]`, f.fields ? 'struct' : 'enum', { args, list, copy: !!f.copy });
}

/// The type parameters that a function can have. What they can do is known from their bounds only.
const PARAMS = { TNum: ['Num'], TOrd: ['Ord', 'Copy'], TDup: ['Clone'], TEq: ['Eq', 'Copy', 'Default'] };
const PARAM_TYPES = Object.entries(PARAMS).map(([n, bounds]) => type(n, 'param', { bounds }));
/// `t` with `to` for the type parameter `from`.
function put(t, from, to) {
  if (t === from) return to;
  const go = (x) => put(x, from, to);
  switch (t.k) {
    case 'vec': return vec(go(t.of));
    case 'slice': return slice(go(t.of));
    case 'array': return arr(go(t.of), t.n);
    case 'opt': return opt(go(t.of));
    case 'res': return res(go(t.of), go(t.err));
    case 'struct': case 'enum': return t.args ? family(base(t), ...t.args.map(go)) : t;
    default: return t;
  }
}

const NAMES = ['a', 'b', 'c', 'd', 'e', 'g', 'h', 'k', 'm', 'n', 'p', 'q', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'part', 'list', 'out', 'spec'];
const TEXTS = ['""', '"a"', '"x y"', '"abc"'];

/// Says that no value can be made here; the caller takes another way. Not an `Error`: to note where each one
/// comes from took more time than all the rest.
class Stuck {}

const line = (text) => ({ text });
const BYTES = ["b'a'", "b'b'", "b'\\n'", "b'\\''", "b'\\xff'"];
const base = (t) => t.s.split('[')[0];
/// The type as text. The length of an array may be a constant.
const shown = (t, R) => (R.chance(0.2) ? t.s.replaceAll('; 3]', '; THREE]') : t.s);

export function printStmts(stmts, indent = '    ') {
  return stmts.map((s) => {
    if (s.text !== undefined) return `${indent}${s.text}\n`;
    return s.parts.map((p) => `${indent}${p.head}\n${printStmts(p.body, `${indent}    `)}`).join('') + `${indent}${s.end ?? '}'}\n`;
  }).join('');
}

/// `keep`: the functions to print.
export function printProgram(prog, keep = prog.fns) {
  const has = new Set(keep.map((f) => f.name));
  const fns = prog.fns.filter((f) => has.has(f.name)).map((f) => `${f.head} {\n${printStmts(f.body)}}\n`);
  const names = () => prog.decls.map((d) => /\b(?:fn|struct|enum|const) (\w+)/.exec(d)[1]).join(', ');
  const front = prog.shared ? `use ${prog.shared}::{${names()}};` : prog.decls.join('\n');
  return `mod ${prog.name};\n${front}\n${fns.join('\n')}`;
}

/// The other file of a program, which it imports its types, constants and helpers from.
export function printShared(prog) {
  return `mod ${prog.shared};\n${prog.decls.map((d) => d.replace(/^((?:@\S+\s+)?)(?:pub )?(?=fn|struct|enum|const)/, '$1pub ')).join('\n')}\n`;
}

/// `wrong`: the last function gets one statement that no compiler may accept. `prog.wrong` says which, and
/// the codes that `smp check` may give for it. `files`: some programs are two files.
export function genProgram(R, name, { fns = 8, reckless = 0.02, wrong = false, files = false } = {}) {
  const prog = new Program(R, reckless).make(name, fns, wrong);
  if (files && R.chance(0.2)) prog.shared = `${name}_shared`;
  return prog;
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
  ...Object.entries(FAMILIES).map(([name, f]) => ({ name, text: f.text })),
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
      { name: 'THREE', t: USIZE, init: '3' },
      { name: 'LIMIT', t: R.pick(INTS), init: `${R.int(100)}` },
      { name: 'TITLE', t: STR, init: R.pick(TEXTS) },
      { name: 'TABLE', t: slice(R.pick([F32, U32, I64])), init: null },
      { name: 'TWICE', t: USIZE, init: R.pick(['STEPS * 2 + 1', '(THREE - 1) * STEPS', 'THREE % 2 + STEPS']) },
      { name: 'ROW', t: arr(R.pick([F32, U32, VEC3, LANES]), 3) },
    ];
    // Later types may hold earlier ones.
    for (const [name, copy, isEnum] of [['Spot', true, false], ['Way', true, true], ['Dot', false, false], ['Item', false, false], ['Shape', false, true], ['Bag', false, false], ['Tree', false, false]]) {
      const n = 2 + R.int(3);
      const attr = copy ? '@copy\n' : name === 'Dot' ? '@soa ' : '';
      const field = () => (copy ? this.copyType(1) : this.type(2, false));
      if (isEnum) {
        const variants = Array.from({ length: n + 1 }, (_, i) => ({ name: `V${i}`, t: i === 0 || R.chance(0.25) ? null : field() }));
        this.enums.set(name, variants);
        decls.push(`${attr}enum ${name} { ${variants.map((v) => (v.t ? `${v.name}(${v.t.s})` : v.name)).join(', ')} }`);
      } else {
        const fields = Array.from({ length: n }, (_, i) => ({ name: `f${i}`, t: field() }));
        if (name === 'Tree') fields.push({ name: 'kids', t: vec(type(name, 'struct')) });
        if (!copy && fields.every((f) => this.copies(f.t))) fields.push({ name: 'list', t: vec(R.pick(INTS)) });
        this.structs.set(name, fields);
        decls.push(`${attr}pub struct ${name} { ${fields.map((f) => `${f.name}: ${shown(f.t, R)}`).join(', ')} }`);
      }
      type(name, isEnum ? 'enum' : 'struct');
    }
    this.consts.push({ name: 'ORIGIN', t: type('Spot', 'struct') });
    const plain = new Fn(this, '', false);
    for (const c of this.consts) decls.push(`const ${c.name}: ${c.t.s} = ${c.init ?? (c.t.k === 'slice' ? `[${[1, 2, 3].map(() => plain.leaf(c.t.of)).join(', ')}]` : plain.leaf(c.t))};`);
    const prog = { name, decls, fns: this.fns, wrong: null, shared: null };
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
      case 'str': case 'vec': case 'map': case 'soa': case 'arena': return false;
      case 'opt': case 'array': return this.copies(t.of);
      case 'res': return this.copies(t.of) && this.copies(t.err);
      case 'struct': case 'enum': return t.args ? t.copy && t.args.every((a) => this.copies(a)) : t.s === 'Spot' || t.s === 'Way';
      case 'param': return t.bounds.some((b) => b === 'Copy' || b === 'Num');
      default: return true;
    }
  }

  fields(t) { return t.list ?? this.structs.get(t.s); }

  variants(t) { return t.list ?? this.enums.get(t.s); }

  /// Whether `want` holds for the type or one that is written in it.
  has(t, want) { return want(t) || [t.of, t.err, t.key, t.val, ...(t.args ?? [])].some((x) => x && this.has(x, want)); }

  copyType(d) {
    const { R } = this;
    const known = [...this.structs.keys(), ...this.enums.keys()].filter((n) => n === 'Spot' || n === 'Way');
    if (d > 0 && R.chance(0.15)) return R.pick([arr(this.copyType(0), 1 + R.int(4)), R.pick([VEC2, VEC3, VEC4]), R.pick(SIMD), family('Twin', this.copyType(0))]);
    return R.pick([R.pick(INTS), R.pick(INTS), R.pick(FLOATS), BOOL, d > 0 && known.length ? type(R.pick(known), 'struct') : I32]);
  }

  /// A random type. `slices`: also ones that borrow.
  type(d = 2, slices = true) {
    const { R } = this;
    const pick = R.int(100);
    if (d <= 0 || pick < 30) return R.pick([...INTS.slice(0, 6), ...FLOATS, BOOL]);
    if (pick < 39) return STR;
    if (pick < 43) return R.pick([VEC3, VEC3, VEC2, VEC4]);
    if (pick < 49) {
      const name = R.pick(['Duo', 'Duo', 'Wrap', 'Twin', 'Either']);
      const args = Array.from({ length: name === 'Duo' || name === 'Either' ? 2 : 1 }, () => (name === 'Twin' ? this.copyType(0) : this.type(d - 1, false)));
      return family(name, ...args);
    }
    if (pick < 61) {
      const known = [...this.structs.keys(), ...this.enums.keys()];
      if (known.length) return cache.get(R.pick(known));
    }
    if (pick < 74) return vec(this.type(d - 1, false));
    if (pick < 80) return arr(this.type(d - 1, false), R.pick([1, 2, 3, 3, 3, 4]));
    if (pick < 87) {
      const of = this.type(d - 1, false);
      return nests(of) && R.chance(0.7) ? of : R.chance(0.25) ? res(of, R.pick([STR, U32, U8])) : opt(of);
    }
    if (pick < 90) return map(R.pick([STR, STR, I64, U32, BOOL, vec(U32), opt(I64), vec(STR), arr(I32, 2)]), this.type(0), R.chance(0.3));
    if (pick < 92) return R.pick([LANES, ...SIMD]);
    if (pick < 94 && this.structs.has('Dot')) return SOA;
    return slices ? slice(this.type(d - 1, false)) : I32;
  }

  /// Whether `==` works on it.
  equals(t) { return !this.has(t, (x) => x.k === 'param' && !x.bounds.includes('Eq')); }

  /// Whether `<` works on it. `total`: and gives every two values an order, which `sort()` needs.
  ordered(t, total = false) {
    switch (t.k) {
      case 'int': case 'bool': case 'str': return true;
      case 'float': return !total;
      case 'param': return !total && t.bounds.includes('Ord');
      case 'vec': case 'slice': case 'opt': case 'array': return this.ordered(t.of, total);
      case 'res': return this.ordered(t.of, total) && this.ordered(t.err, total);
      default: return false;
    }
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
    /// Above 0 where nothing may change: in the closures of a chain.
    this.quiet = 0;
    this.inIndex = 0;
    /// The type parameter, if there is one.
    this.param = null;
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

  /// As for the whole program, and now and then the type parameter or something made of it.
  type(d = 2, slices = true) {
    const { R, param: t } = this;
    if (!t || R.chance(0.65)) return this.p.type(d, slices);
    return R.pick([t, t, t, vec(t), opt(t), arr(t, 2), family('Wrap', t), family('Duo', t, U32), slices ? slice(t) : t]);
  }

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
      if (!seen.has(this.vars[i].name) && this.vars[i].name) out.push(this.vars[i]);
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
      if (t.k === 'struct') for (const f of this.p.fields(t)) into(root, `${text}.${f.name}`, f.t, d - 1, `${path}.`, reach);
      if (t === SOA) for (const f of this.p.fields(type('Dot', 'struct'))) into(root, `${text}.${f.name}`, column(f.t), d - 1, `${path}.`, reach);
      if (isList(t)) into(root, `${text}[?${t.n ?? ''}]`, t.of, d - 1, `${path}[`, reach ?? (t.k === 'vec' || t.k === 'column' ? text : undefined));
      if (t.k === 'vec3') add(root, `${text}.${this.R.pick([...t.parts])}`, F32, `${path}.`, reach);
    };
    const deep = this.R.chance(0.3) ? 3 : 2;
    for (const v of this.visible()) {
      if (v.t.k === 'fn') continue;
      if (why === 'change' && !this.may(v.mut)) continue;
      into(v, v.name, v.t, deep, '');
    }
    return out;
  }

  /// Fills in the indexes and notes the use. An index may read the list itself.
  use(place, why) {
    (why === 'change' ? this.changed : this.read).add(place.root);
    let { text } = place;
    for (let m; (m = /\[\?(\d*)\]/.exec(text));) {
      const list = text.slice(0, m.index);
      const at = this.R.chance(0.2) ? `${list}.len - 1` : this.index(true, Number(m[1] || 4));
      text = `${list}[${at}]${text.slice(m.index + m[0].length)}`;
    }
    return text;
  }

  /// `x[i]` takes every integer type, and a method or a range only `usize`. `n`: numbers are below it.
  index(any = true, n = 4) {
    if (this.R.chance(0.5)) return String(this.R.int(n));
    const deep = this.inIndex === 0 && this.R.chance(0.4);
    const i = this.places('read', (t) => (any ? t.k === 'int' : t === USIZE)).filter((p) => (deep || p.path === '') && this.readable(p.root, p));
    if (!i.length || this.R.chance(0.2)) return this.R.pick(['STEPS', 'STEPS', 'TWICE - 1']);
    this.inIndex++;
    try { return this.use(this.R.pick(i), 'read'); } finally { this.inIndex--; }
  }

  placeToRead(want) {
    const all = this.places('read', want).filter((p) => this.may(this.readable(p.root, p)));
    if (!all.length) throw new Stuck();
    return this.R.pick(all);
  }

  placeToChange(want) {
    if (this.quiet) throw new Stuck();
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
      case 'int': return t.s === 'u8' && R.chance(0.3) ? R.pick(BYTES) : R.chance(0.1) ? `${t.s}::MAX` : R.chance(0.15) && t.s[0] === 'i' ? `-${1 + R.int(9)}` : String(R.int(100));
      case 'float': return R.pick(['0.0', '1.5', '-2.0', '100.0']);
      case 'bool': return R.pick(['true', 'false']);
      case 'str': return R.chance(0.2) ? 'TITLE' : R.pick(TEXTS);
      case 'vec3': return `vec${t.parts.length}(${[...t.parts].map(() => this.leaf(F32)).join(', ')})`;
      case 'lanes': return `${t.s}::splat(${this.leaf(t.lane)})`;
      case 'param': if (!t.bounds.includes('Default')) throw new Stuck(); return `${t.s}::default()`;
      case 'vec': return t.of.s === 'Tree' || R.chance(0.3) ? 'vec_new()' : `vec_filled(${this.leaf(t.of)}, ${this.small()})`;
      case 'array': return this.copies(t.of) ? `[${this.leaf(t.of)}; ${t.n}]` : `[${Array.from({ length: t.n }, () => this.leaf(t.of)).join(', ')}]`;
      case 'slice': return this.borrowed(t);
      case 'opt': return R.chance(0.3) ? 'None' : `some(${this.leaf(t.of)})`;
      case 'res': return R.chance(0.3) ? `err(${this.leaf(t.err)})` : `ok(${this.leaf(t.of)})`;
      case 'map': return `${base(t)}::new()`;
      case 'soa': return R.chance(0.3) ? 'Soa_Dot::new()' : R.pick(['SoaVec::new()', 'SoaVec::with_capacity(4)']);
      case 'struct': return `${base(t)} { ${this.p.fields(t).map((f) => `${f.name}: ${this.leaf(f.t)}`).join(', ')} }`;
      case 'enum': {
        const v = R.pick(this.p.variants(t));
        return `${base(t)}::${v.name}${v.t ? `(${this.leaf(v.t)})` : ''}`;
      }
      default: throw new Stuck();
    }
  }

  /// A value of type `t` that is used up.
  expr(t, d = 2) {
    if (t.k === 'slice') return this.borrowed(t);
    if (d <= 0 || this.budget-- <= 0) return this.R.chance(0.6) ? this.oneOf([() => this.value(t)], () => this.leaf(t)) : this.leaf(t);
    const e = (x) => this.expr(x, d - 1);
    // `[1, 2]` is a `Vec` where no array is asked for, as in the argument of a generic function.
    const own = this.p.has(t, (x) => x.k === 'array') ? () => this.value(t) : () => e(t);
    const ways = [
      () => this.value(t), () => this.value(t), () => this.value(t),
      () => `(if ${this.cond(d - 1)} { ${e(t)} } else { ${e(t)} })`,
      () => {
        const [a, b, c] = [this.cond(d - 1), e(t), this.cond(0)];
        return `(if ${a} { ${b} } else if ${c} { ${e(t)} } else { ${e(t)} })`;
      },
      () => this.tried(t, d),
      () => this.inArena(t, (id) => `get_or(${id}, ${e(t)})`),
      () => this.callFor(t, d),
      () => this.callFor(t, d),
      () => this.matchExpr(t, d),
      () => this.scoped(() => {
        const of = this.type(1, false);
        const init = e(of);
        const v = this.bind({ name: this.fresh(), t: of });
        return `{ let ${v.name}: ${shown(of, this.R)} = ${init}; ${e(t)} }`;
      }),
      () => `${this.readable1(opt(t))}.unwrap_or(${e(t)})`,
      () => `${this.readable1(opt(t))}.unwrap_or_else(${this.closure([], () => this.given(t))})`,
      () => { const [r, from] = this.result((x) => x.of === t); return this.R.chance(0.5) ? `${r}.unwrap_or(${e(t)})` : `${r}.unwrap_or_else(${this.closure([from.err], () => this.given(t))})`; },
      () => `same(${own()})`,
      ...this.waysFor(t, d, e),
    ];
    if (this.copies(t)) {
      ways.push(() => `choose(${this.cond(d - 1)}, ${own()}, ${own()})`);
      ways.push(() => {
        const of = this.R.pick([t, this.p.copyType(1)]);
        return `${this.chain(of)}.fold(${this.leaf(t)}, ${this.closure([t, of], () => this.given(t))})`;
      });
    }
    return this.oneOf(ways, () => this.leaf(t));
  }

  /// `x?`, where the function has room for what `x` may lack.
  tried(t, d) {
    const { ret } = this.sig;
    if (this.closures || (ret.k !== 'opt' && ret.k !== 'res')) throw new Stuck();
    const from = (x) => this.oneOf([() => this.value(x), () => this.callFor(x, d)]);
    if (ret.k === 'opt') return `${from(opt(t))}?`;
    return this.oneOf([() => `${from(res(t, ret.err))}?`, () => `${from(opt(t))}.ok_or(${this.leaf(ret.err)})?`]);
  }

  /// A chain of iterators, up to the step that ends it, over values of type `t`.
  chain(t) {
    const { R } = this;
    const item = (x) => x === STR || (this.copies(x) && x.k !== 'slice' && x.k !== 'param');
    const list = (want) => { const p = this.placeToRead((x) => isList(x) && want(x.of)); return [this.use(p, 'read'), p.t.of]; };
    // `now`: the type of what comes out, or two types. `back`: 0 if `rev` cannot read it from its end, 2 if its length is known too.
    let [text, now, back] = this.oneOf([
      () => { if (!item(t)) throw new Stuck(); return [`${this.part(slice(t))}.iter()`, [t], 2]; },
      () => { const [xs, of] = list(item); return [`${xs}.iter()`, [of], 2]; },
      () => { const [xs, of] = list((x) => x.k !== 'param'); return [`${xs}.${R.pick(['chunks', 'windows', 'chunks_exact'])}(${this.small()})`, [slice(of)], 2]; },
      () => {
        const [how, of, end] = R.pick([['bytes()', U8, 2], ['chars()', U32, 1], ['lines()', STR, 1], ['split("a")', STR, 0], ['split_whitespace()', STR, 1]]);
        return [`${this.use(this.placeToRead((x) => x === STR), 'read')}.${how}`, [of], end];
      },
      () => { const p = this.placeToRead((x) => x.k === 'map' && !x.fast && item(x.key)); return [`${this.use(p, 'read')}.iter()`, [p.t.key, p.t.val], 0]; },
    ], () => [`[${this.leaf(U32)}, ${this.small()}].iter()`, [U32], 2]);
    const over = (make) => this.closure(now, make);
    for (let i = R.int(4); i > 0; i--) {
      const steps = [
        () => { text += `.filter(${over(() => this.cond(0))})`; back = Math.min(back, 1); },
        () => { const to = R.pick([t, this.p.copyType(1)]); text += `.map(${over(() => this.given(to))})`; now = [to]; },
        () => { text += `.${R.pick(['take', 'skip', 'step_by'])}(${this.small()})`; back = back === 2 ? 2 : 0; },
        () => { if (!back) throw new Stuck(); text += '.rev()'; },
        () => { if (now.length > 1) throw new Stuck(); text += '.enumerate()'; now = [USIZE, now[0]]; back = back === 2 ? 2 : 0; },
        () => {
          if (now.length > 1) throw new Stuck();
          const [ys, of] = list(item);
          text += `.zip(${ys}.iter())`;
          now = [now[0], of];
          back = back === 2 ? 2 : 0;
        },
      ];
      this.oneOf(steps);
    }
    return now.length === 1 && now[0] === t ? text : `${text}.map(${over(() => this.given(t))})`;
  }

  /// What a closure in a chain gives.
  given(t) {
    return this.oneOf([() => this.value(t), () => this.told(t)], () => this.told(t, 0));
  }

  /// A value where nothing else tells its type: `None` and `[1, 2]` could be of several.
  told(t, d = 1) {
    const text = this.expr(t, d);
    const open = (x) => ['opt', 'res', 'vec', 'array', 'map', 'enum', 'soa'].includes(x.k);
    return this.p.has(t, open) ? `{ let z: ${t.s} = ${text}; z }` : text;
  }

  /// A closure that is only an argument: it reads its parameters and what is around it.
  closure(params, body) {
    this.closures++;
    this.quiet++;
    try {
      return this.scoped(() => {
        const names = params.map((t) => this.bind({ name: this.fresh(), t, own: t.k !== 'slice' }).name);
        if (new Set(names).size < names.length) throw new Stuck();
        const text = body();
        return `|${names.join(', ')}| ${this.R.chance(0.15) ? `{ ${text} }` : text}`;
      });
    } finally {
      this.closures--;
      this.quiet--;
    }
  }

  /// An option that can be used up: one that copies, or a copy.
  readable1(t) {
    const p = this.placeToRead((x) => x === t);
    return this.copies(t) ? this.use(p, 'read') : `copy(${this.use(p, 'read')})`;
  }

  /// The same for a result, and its type.
  result(want) {
    const { t } = this.placeToRead((x) => x.k === 'res' && want(x));
    return [this.readable1(t), t];
  }

  waysFor(t, d, e) {
    const { R } = this;
    const sign = () => R.pick(['+', '-', '*', '/']);
    const lane = t.k === 'lanes' ? t.lane : F32;
    const onLanes = () => [() => `(${e(t)} ${sign()} ${e(R.pick([t, lane]))})`, () => `(${e(lane)} ${sign()} ${e(t)})`, () => `(-(${e(t)}))`];
    const long = (x) => isList(x) || x === STR;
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
          () => `${this.chain(t)}.${R.pick(['sum', 'product'])}()`,
          () => `(${e(t)} >> ${R.int(8)})`,
          () => `comptime { (${this.small()} + ${this.small()}) * ${this.small()} }`,
          () => `(${this.value(t)}).${R.pick(['checked_add', 'checked_mul', 'checked_div'])}(${e(t)}).unwrap_or(${this.leaf(t)})`,
          ...this.constant(t),
        ];
        if (t === USIZE) {
          ways.push(() => `${this.use(this.placeToRead(long), 'read')}.len`, () => `${this.use(this.placeToRead((x) => x === SOA), 'read')}.len()`);
          ways.push(() => `count(${this.oneOf([() => this.use(this.placeToRead(isList), 'read')], () => this.borrowed(slice(this.p.copyType(0))))})`);
          ways.push(() => `${this.chain(this.p.copyType(1))}.count()`);
          ways.push(() => {
            const p = this.placeToRead((x) => isList(x) && this.copies(x.of));
            const [xs, of] = [this.use(p, 'read'), p.t.of];
            if (this.p.ordered(of, true) && R.chance(0.5)) return `${xs}.binary_search(${this.leaf(of)}).unwrap_or_else(|x| x)`;
            return `${xs}.partition_point(${this.closure([of], () => this.cond(0))})`;
          });
          ways.push(() => { const of = this.p.copyType(1); return `${this.chain(of)}.position(${this.closure([of], () => this.cond(0))}).unwrap_or(${e(t)})`; });
        }
        if (t === U32) ways.push(() => { const v = e(R.pick(SIMD)); return `${v}.${R.pick(['lt', 'eq', 'ge'])}(${v}).count()`; });
        return ways;
      }
      case 'float': {
        const ways = [
          () => `(${e(t)} ${R.pick(['+', '-', '*', '/'])} ${e(t)})`,
          () => `(${e(R.pick(INTS))} as ${t.s})`,
          () => `(${this.value(t)}).${R.pick(['abs', 'sqrt', 'floor'])}()`,
          () => this.mapRead(t, e),
          () => `${this.chain(t)}.sum()`,
          () => { const v = R.pick(SIMD.filter((x) => x.lane === t)); return `${e(v)}.${R.pick(['hsum()', 'hmax()', `lane(${this.index(false, v.n)})`])}`; },
          ...this.constant(t),
        ];
        if (t === F32) {
          const v = R.pick([VEC2, VEC3, VEC4]);
          ways.push(() => `dot${v.parts.length}(${e(v)}, ${e(v)})`, () => `max_f32(${e(t)}, ${e(t)})`);
        }
        return ways;
      }
      case 'param': {
        const { bounds } = t;
        if (bounds.includes('Num')) return [() => `(${e(t)} ${R.pick(['+', '-', '*', '/', '%'])} ${e(t)})`, () => `middle(${e(t)}, ${e(t)}, ${e(t)})`];
        return bounds.includes('Ord') ? [() => `larger(${e(t)}, ${e(t)})`] : [];
      }
      case 'bool': return [() => this.cond(d), () => `!(${e(BOOL)})`, () => `${this.chain(BOOL)}.fold(${this.leaf(t)}, ${this.closure([t, t], () => this.given(t))})`];
      case 'str': return [
        () => `(${this.text()} + ${this.text()})`,
        () => `(${this.value(R.pick(INTS))}).to_string()`,
        () => this.textPart(),
        () => `${this.someText()}.${R.pick(['to_uppercase', 'to_lowercase', 'trim'])}()`,
        () => `${this.someText()}.${R.pick(['pad_left', 'pad_right'])}(${R.int(9)}, ${this.text()})`,
        () => `${this.someText()}.replace(${this.text()}, ${this.text()})`,
        () => `${this.use(this.placeToRead(listOf(STR)), 'read')}.join(${this.text()})`,
      ];
      case 'vec3': return [
        ...onLanes(),
        ...this.constant(t),
        () => `vec${t.parts.length}(${[...t.parts].map(() => e(F32)).join(', ')})`,
        () => { const from = R.pick([VEC3, VEC4]); return `${this.value(from)}.${[...t.parts].map(() => R.pick([...from.parts])).join('')}`; },
        ...(t === VEC3 ? [() => `scale_v3(${e(t)}, ${e(F32)})`, () => `cross3(${e(t)}, ${e(t)})`] : []),
      ];
      case 'lanes': return [
        ...(lane.k === 'float' ? onLanes() : [() => `(${e(t)} ${R.pick(['&', '|', '^'])} ${e(R.pick([t, lane]))})`, () => `(!${e(t)})`]),
        ...this.constant(t),
        () => `${e(t)}.${R.pick(['add', 'sub', 'min', 'max'])}(${e(t)})`,
        () => `${t.s}::load(${this.use(this.placeToRead(listOf(lane)), 'read')}, ${this.small()})`,
        () => `${t.s}::new(${Array.from({ length: t.n }, () => (t.n > 4 ? this.leaf(lane) : e(lane))).join(', ')})`,
        () => { const [a, b] = [this.value(t), this.value(t)]; return `${a}.${R.pick(['lt', 'gt', 'eq'])}(${b}).select(${a}, ${e(t)})`; },
      ];
      case 'array': return [
        ...this.constant(t),
        () => `[${Array.from({ length: t.n }, () => e(t.of)).join(', ')}]`,
        () => { if (!this.copies(t.of)) throw new Stuck(); return `[${e(t.of)}; ${t.n === 3 ? R.pick(['3', 'THREE']) : t.n}]`; },
      ];
      case 'vec': return [
        () => `[${Array.from({ length: 1 + R.int(3) }, () => e(t.of)).join(', ')}]`,
        () => `vec_filled(${e(t.of)}, ${this.small()})`,
        () => `copy(${this.part(slice(t.of))})`,
        () => `${this.part(slice(t.of))}.to_vec()`,
        () => `${this.use(this.placeToChange((x) => x === t), 'change')}.split_off(${this.index(false)})`,
        () => { if (!this.copies(t.of)) throw new Stuck(); return `${this.chain(t.of)}.collect()`; },
      ];
      case 'opt': {
        return [
          () => `some(${e(t.of)})`,
          () => `${this.use(this.placeToRead(listOf(t.of)), 'read')}.${R.pick(['first()', 'last()', `get(${this.small()})`])}`,
          () => `${this.use(this.placeToChange((x) => (x.k === 'vec' && x.of === t.of) || (x === SOA && t.of.s === 'Dot')), 'change')}.pop()`,
          () => { if (!this.copies(t.of)) throw new Stuck(); return `front(${this.borrowed(slice(t.of))})`; },
          () => {
            if (!this.copies(t.of)) throw new Stuck();
            const ends = [`find(${this.closure([t.of], () => this.cond(0))})`, `nth(${this.small()})`];
            if (t.of.k === 'int' || t.of.k === 'float') ends.push('min()', 'max()');
            return `${this.chain(t.of)}.${R.pick(ends)}`;
          },
          () => { const of = this.p.copyType(1); return `${this.readable1(opt(of))}.map(${this.closure([of], () => this.given(t.of))})`; },
          () => `${this.readable1(t)}.${R.pick(['or', 'xor'])}(${e(t)})`,
          () => `${this.readable1(t)}.filter(${this.closure([t.of], () => this.cond(0))})`,
          () => { const { t: from } = this.placeToRead((x) => x.k === 'opt'); return `${this.readable1(from)}.and_then(${this.closure([from.of], () => this.given(t))})`; },
          () => this.inArena(t.of, (id) => `get(${id})`),
          () => `${this.result((x) => x.of === t.of)[0]}.ok()`,
          () => `${this.result((x) => x.err === t.of)[0]}.err()`,
          () => { if (t.of !== STR) throw new Stuck(); return `${this.someText()}.${R.pick(['strip_prefix', 'strip_suffix'])}(${this.text()})`; },
          () => {
            const p = this.placeToRead((x) => x.k === 'map' && x.val === t.of);
            return `${this.use(p, 'read')}.get(${this.keyFor(p.t.key)})`;
          },
        ];
      }
      case 'res': return [() => `ok(${e(t.of)})`, () => `err(${e(t.err)})`, () => `${this.readable1(opt(t.of))}.ok_or(${e(t.err)})`,
        () => { const [r, from] = this.result((x) => x.err === t.err); return `${r}.map(${this.closure([from.of], () => this.given(t.of))})`; },
        () => { const [r, from] = this.result((x) => x.of === t.of); return `${r}.map_err(${this.closure([from.err], () => this.given(t.err))})`; },
      ];
      case 'struct': return [...this.constant(t), ...(t.s === 'Dot' ? [() => `${this.use(this.placeToRead((x) => x === SOA), 'read')}.get(${this.index(false)})`] : []), () => `${base(t)} { ${this.p.fields(t).map((f) => `${f.name}: ${e(f.t)}`).join(', ')} }`];
      case 'enum': return [() => {
        const v = R.pick(this.p.variants(t));
        return `${base(t)}::${v.name}${v.t ? `(${e(v.t)})` : ''}`;
      }];
      default: return [];
    }
  }

  constant(t) { return this.p.consts.filter((c) => c.t === t).map((c) => () => c.name); }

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
    return this.oneOf([() => this.someText(), () => this.leaf(STR), () => this.expr(STR, 0)]);
  }

  /// A variable with a text, or a part of one.
  someText() { return this.R.chance(0.3) ? this.textPart() : this.use(this.placeToRead((x) => x === STR), 'read'); }

  textPart() {
    const text = this.use(this.placeToRead((x) => x === STR), 'read');
    const [a, b] = [this.index(), this.index()];
    return `${text}[${this.R.pick([`${a}..${b}`, `${a}..`, `..${b}`, `${a}..=${b}`, `${a}..${text}.len`, '..'])}]`;
  }

  cond(d) {
    const { R } = this;
    if (d <= 0) return this.oneOf([() => this.value(BOOL), () => this.compare(0)], () => this.leaf(BOOL));
    return this.oneOf([
      () => this.compare(d), () => this.compare(d), () => this.compare(d),
      () => {
        const t = this.p.copyType(1);
        return `${this.chain(t)}.${R.pick(['any', 'all'])}(${this.closure([t], () => this.cond(0))})`;
      },
      () => `(${this.cond(d - 1)} ${R.pick(['&&', '||'])} ${this.cond(d - 1)})`,
      () => `${this.use(this.placeToRead((x) => x.k === 'opt'), 'read')}.${R.pick(['is_some', 'is_none'])}()`,
      () => {
        const { t } = this.placeToRead((x) => x.k === 'opt');
        return `${this.readable1(t)}.is_some_and(${this.closure([t.of], () => this.cond(0))})`;
      },
      () => `${this.use(this.placeToRead((x) => x.k === 'res'), 'read')}.${R.pick(['is_ok', 'is_err'])}()`,
      () => {
        const p = this.placeToRead((x) => isList(x) && this.p.equals(x.of));
        const xs = this.use(p, 'read');
        return this.p.ordered(p.t.of) && R.chance(0.5) ? `${xs}.is_sorted()` : `${xs}.${R.pick(['starts_with', 'ends_with'])}(${this.borrowed(slice(p.t.of))})`;
      },
      () => `${this.use(this.placeToRead((x) => isList(x) || x === STR), 'read')}.is_empty()`,
      () => `${this.someText()}.${R.pick(['contains', 'starts_with', 'ends_with'])}(${this.text()})`,
      () => {
        const p = this.placeToRead((x) => isList(x) && this.p.equals(x.of));
        return `${this.use(p, 'read')}.contains(${this.oneOf([() => this.use(this.placeToRead((x) => x === p.t.of), 'read')], () => this.leaf(p.t.of))})`;
      },
      () => {
        const p = this.placeToRead((x) => x.k === 'map');
        return `${this.use(p, 'read')}.contains_key(${this.keyFor(p.t.key)})`;
      },
      () => this.inArena(null, (id) => `contains(${id})`),
    ], () => this.leaf(BOOL));
  }

  /// Comparing only reads, so both sides can be borrowed.
  compare(d) {
    const { R } = this;
    const t = this.oneOf([() => this.placeToRead((x) => this.p.equals(x)).t], () => R.pick(INTS));
    const ordered = this.may(this.p.ordered(t));
    if (['slice', 'map', 'res', 'opt', 'vec', 'array', 'param', 'soa', 'column'].includes(t.k)) {
      const two = [1, 2].map(() => this.use(this.placeToRead((x) => x === t), 'read'));
      return two.join(` ${R.pick(ordered ? ['==', '<', '>='] : ['==', '!='])} `);
    }
    // Nothing tells the types in `Either::Neither == Either::Left(1)`.
    const named = t.k === 'struct' || (t.k === 'enum' && t.args);
    const side = () => this.oneOf([
      () => this.use(this.placeToRead((x) => x === t), 'read'),
      ...(named || d <= 0 ? [] : [() => this.expr(t, d - 1)]),
    ], () => (named ? `copy(${this.use(this.placeToRead((x) => x === t), 'read')})` : this.leaf(t)));
    return `${side()} ${R.pick(ordered ? ['==', '!=', '<', '<=', '>', '>='] : ['==', '!='])} ${side()}`;
  }

  /// A slice, or a `Vec` where one is expected.
  borrowed(t) {
    return this.oneOf([
      () => this.part(t),
      () => this.use(this.placeToRead(listOf(t.of)), 'read'),
      () => this.use(this.placeToRead(listOf(t.of)), 'read'),
      ...this.p.consts.filter((c) => listOf(t.of)(c.t)).map((c) => () => c.name),
    ], () => `[${this.leaf(t.of)}, ${this.leaf(t.of)}]`);
  }

  part(t) {
    const p = this.placeToRead(listOf(t.of));
    const text = this.use(p, 'read');
    const [a, b] = [this.index(), this.index()];
    return `${text}[${this.R.pick([`${a}..${b}`, `${a}..`, `..${b}`, `${a}..=${b}`, `${a}..${text}.len`, '..'])}]`;
  }

  matchExpr(t, d) {
    const { R } = this;
    const [on, arms] = this.matchOn(d);
    const short = this.isShort(arms);
    const texts = this.branches(arms.map((a) => () => {
      const [cond, body] = this.scoped(() => { if (a.bind) a.bind(); return [this.armCond(a), this.expr(t, d - 1)]; });
      if (short) return `{ ${body} }`;
      return `${a.pattern}${cond} => ${R.chance(0.15) ? `{ ${body} }` : body}`;
    }));
    return short ? `(if let ${arms[0].pattern} = ${on} ${texts.join(' else ')})` : `(match ${on} { ${texts.join(', ')} })`;
  }

  /// Whether two arms are written as `if let .. else ..`.
  isShort(arms) {
    return arms.length === 2 && !arms[0].cond && ['_', 'None'].includes(arms[1].pattern) && !/^[a-z]\w*$/.test(arms[0].pattern) && this.R.chance(0.5);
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
      t = this.type(2, false);
      if (!fits(t)) throw new Stuck();
      on = this.oneOf([() => this.callFor(t, d)]);
    }
    const name = this.fresh();
    // The name in an arm borrows from what is matched, or is the value itself. An arm that uses up the value
    // makes it the second.
    const bindTo = (of) => () => {
      const takes = !place || (!this.copies(of) && !place.path.includes('[') && R.chance(0.3) && this.takeable(place.root));
      if (place && takes) place.root.moved = true;
      return this.bind({ name, t: of, own: takes || this.copies(of), roots: new Set(place && !takes && !this.copies(of) ? [place.root, ...place.root.roots] : []) });
    };
    // Patterns that cover all of a type, each value once. `of` is the type of the name in it.
    const covers = (t, deep) => {
      const rest = () => (R.chance(0.5) ? { pattern: name, of: t } : { pattern: '_' });
      const holds = (head, of) => {
        if (deep > 0 && fits(of) && R.chance(0.35)) return covers(of, deep - 1).map((r) => ({ ...r, pattern: `${head}(${r.pattern})` }));
        return [R.chance(0.85) ? { pattern: `${head}(${name})`, of } : { pattern: `${head}(_)` }];
      };
      switch (t.k) {
        case 'enum': return this.p.variants(t).flatMap((v) => (v.t ? holds(`${base(t)}::${v.name}`, v.t) : [{ pattern: `${base(t)}::${v.name}` }]));
        case 'opt': return [...holds('Some', t.of), { pattern: 'None' }];
        case 'res': return [...holds('Ok', t.of), ...holds('Err', t.err)];
        case 'bool': return [{ pattern: 'true' }, { pattern: 'false' }];
        case 'str': return [{ pattern: '"a"' }, { pattern: '"b"' }, rest()];
        default: {
          const [low, high] = [1 + R.int(9), 10 + R.int(90)];
          if (R.chance(0.3)) return [t.s[0] === 'i' ? '..=-1' : '0', t.s[0] === 'i' ? `0..${low}` : `1..=${low}`, `${low + (t.s[0] === 'i' ? 0 : 1)}..`].map((pattern) => ({ pattern }));
          const second = t.s === 'u8' ? R.pick(BYTES) : t.s[0] === 'i' && R.chance(0.3) ? '-1' : R.pick(['7', `${low}..=${high}`, `${high}..`]);
          return [{ pattern: '0' }, { pattern: second }, rest()];
        }
      }
    };
    let rows = covers(t, 1);
    if (rows.length > 1 && R.chance(0.25)) rows = [...rows.slice(0, 1 + R.int(rows.length - 1)), R.chance(0.6) ? { pattern: '_' } : { pattern: name, of: t }];
    else if (this.may(false)) rows = rows.slice(1);
    // `p | q`, where both have the same name in them or none.
    for (let i = rows.length - 2; i >= 0; i--) {
      const [p, q] = [rows[i], rows[i + 1]];
      if (p.of === q.of && !['_', name].includes(q.pattern) && R.chance(0.15)) rows.splice(i, 2, { ...p, pattern: `${p.pattern} | ${q.pattern}` });
    }
    // An arm with a condition leaves its values to the arms behind it.
    if (R.chance(0.2)) {
      const i = R.int(rows.length);
      const left = i < rows.length - 1 && ['_', name].includes(rows.at(-1).pattern);
      rows.splice(i, left ? 1 : 0, { ...rows[i], cond: true });
    }
    return [on, rows.map((r) => ({ ...r, bind: r.of && bindTo(r.of) }))];
  }

  /// The condition of an arm only looks.
  armCond(a) { return a.cond ? ` if ${this.compare(0)}` : ''; }

  // --- calls ---

  callFor(t, d) {
    const fns = this.functions((ret) => ret === t);
    const closures = this.visible().filter((v) => v.t.k === 'fn' && v.t.ret === t && this.may(this.readable(v)));
    if (closures.length && (!fns.length || this.R.chance(0.6))) {
      const f = this.R.pick(closures);
      this.read.add(f);
      return `${f.name}(${f.t.params.map((p) => this.expr(p, d - 1)).join(', ')})`;
    }
    if (!fns.length) throw new Stuck();
    return this.call(this.R.pick(fns), d);
  }

  /// The functions with such a result, with a type for their type parameter. Now and then the one that is
  /// being written calls itself.
  functions(want) {
    const { R } = this;
    const all = R.chance(0.15) ? [...this.p.fns, { name: this.name, ...this.sig }] : this.p.fns;
    return all.flatMap((f) => {
      if (!f.param) return want(f.ret, f) ? [f] : [];
      const { bounds } = f.param;
      const fits = bounds.includes('Num') ? [I32, U32, F32, F64] : bounds.includes('Ord') ? [I64, F32, USIZE, BOOL] : bounds.includes('Eq') ? [U8, U32, F32] : [STR, U32, VEC3, vec(U32), type('Item', 'struct')];
      const given = [...fits, ...(this.param && bounds.every((b) => this.param.bounds.includes(b)) ? [this.param, this.param] : [])];
      const made = given.map((x) => ({ ...f, param: null, ret: put(f.ret, f.param, x), params: f.params.map((p) => ({ ...p, t: put(p.t, f.param, x), takes: p.t === f.param })) })).filter((g) => want(g.ret, g));
      return made.length ? [R.pick(made)] : [];
    });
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
        const place = this.placeToChange((x) => x === p.t || (p.t.k === 'slice' && listOf(p.t.of)(x)));
        let text = this.use(place, 'change');
        if (p.t.k === 'slice' && this.R.chance(0.3)) text += `[${this.R.pick([() => `${this.index()}..`, () => `..${this.index()}`, () => `${this.index()}..${this.index()}`])()}]`;
        args[i] = `${p.mode} ${text}`;
        this.lent.push({ ...place, isOut: p.mode === 'out' });
      });
      f.params.forEach((p, i) => {
        if (p.mode === 'mut' || p.mode === 'out') return;
        if (this.copies(p.t) && p.t.k !== 'slice' && p.t.k !== 'param' && this.lent.length > outer.length && this.R.chance(0.3)) {
          // A number is computed before the call, so it may come from what is lent.
          const { lent } = this;
          this.lent = [...outer, ...lent.filter((l) => l.isOut)];
          try { args[i] = this.value(p.t); } finally { this.lent = lent; }
        } else if (p.mode === 'move' || p.takes) {
          const text = this.expr(p.t, d - 1);
          // `move n` of a number makes `n` unusable as well.
          const v = this.visible().find((x) => x.name === text);
          const word = p.mode === 'move' && this.R.chance(0.4) && (!v || v.moved || this.may(this.takeable(v)));
          if (p.t.k === 'slice' && v && !this.may(v.loop === this.loops && v.closure === this.closures)) throw new Stuck();
          if ((word || p.t.k === 'slice') && v) v.moved = true;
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
        () => this.assign(), () => this.assign(), () => this.assign(), () => this.change(), () => this.change(), () => this.callStmt(), () => this.partStmt(),
        () => this.arenaStmt(),
        ...(d > 0 ? [() => this.ifStmt(d), () => this.loop(d), () => this.loop(d), () => this.matchStmt(d), () => this.blockStmt(d)] : []),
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
    const t = this.type(2);
    if (t.k === 'slice') return this.letPart(t);
    const init = this.expr(t);
    const typed = !R.chance(0.35) || /vec_new|None|DetMap|SoaVec|\b(ok|err)\(|: \[\]|Either::/.test(init) || this.p.has(t, (x) => x.k === 'array');
    const mut = R.chance(0.5);
    const v = this.bind({ name: this.fresh(), t, mut });
    return line(`let ${mut ? 'mut ' : ''}${v.name}${typed ? `: ${shown(t, R)}` : ''} = ${init};`);
  }

  letPart(t = slice(this.type(1, false))) {
    const { R } = this;
    const p = this.placeToRead(listOf(t.of));
    let text = this.use(p, 'read');
    const typed = p.t.k === 'slice' ? R.chance(0.5) : R.chance(0.3);
    if (p.t.k === 'slice' ? R.chance(0.7) : !typed) text += R.pick([`[${this.index()}..]`, `[..${this.index()}]`, `[${this.index()}..${this.index()}]`]);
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
    const uses = new Set([...this.read, ...this.changed].filter((v) => this.vars.includes(v)).flatMap((v) => [v, ...v.roots]));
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
    const lanes = R.chance(0.08);
    const p = this.placeToChange(lanes ? (x) => x.k === 'vec3' : (x) => !['slice', 'fn', 'column'].includes(x.k));
    const [t, part] = lanes ? [VEC2, R.pick(p.t.parts.length > 2 ? ['.xz', '.zy', '.xy'] : ['.xy', '.yx'])] : [p.t, ''];
    const whole = t.k === 'int' || (t.k === 'lanes' && t.lane.k === 'int') || t === BOOL;
    const some = t.k === 'int' || t.k === 'float' || t.k === 'vec3' || (t.k === 'lanes' && !whole) || (t.k === 'param' && t.bounds.includes('Num'));
    const op = R.pick(['=', '=', ...(some ? ['+=', '-=', '*=', '/='] : t === STR ? ['+=', '+='] : []), ...(whole ? ['&=', '|=', '^='] : []), ...(t.k === 'int' ? ['%=', '<<=', '>>='] : [])]);
    const many = t.k === 'vec3' ? F32 : t.lane;
    const value = t === STR && op === '+=' ? this.text() : /<<|>>/.test(op) ? String(R.int(8)) : this.expr(many && op !== '=' ? R.pick([t, many]) : t);
    // The value may have taken all of it.
    if (p.path + part !== '' && !this.may(!p.root.moved)) throw new Stuck();
    const text = this.use(p, 'change') + part;
    if (p.path + part === '' && op === '=' && p.root.loop === this.loops) p.root.moved = false;
    return line(`${text} ${op} ${value};`);
  }

  /// A method that changes its receiver.
  change() {
    const { R } = this;
    const p = this.placeToChange((x) => isList(x) || x.k === 'map' || x === STR || x.k === 'opt' || x === SOA);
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
        () => `push(${e(p.t.of)})`, () => `push(${e(p.t.of)})`, () => `insert(${n()}, ${e(p.t.of)})`, () => `${R.pick(['remove', 'swap_remove'])}(${n()})`, () => 'pop()',
        () => `truncate(${n()})`, () => 'clear()', () => `swap(${n()}, ${n()})`, () => 'reverse()', () => `resize(${n()}, ${e(p.t.of)})`,
        () => `extend_from_slice(${beside(() => this.borrowed(slice(p.t.of)))})`,
        () => { if (!this.p.equals(p.t.of)) throw new Stuck(); return 'dedup()'; },
        () => `retain(${beside(() => this.closure([p.t.of], () => this.cond(0)))})`,
        () => { const of = R.pick([I32, F32]); return `sort_by_key(${beside(() => this.closure([p.t.of], () => this.given(of)))})`; },
        () => { if (!this.may(this.p.ordered(p.t.of, true))) throw new Stuck(); return 'sort()'; },
      ])(),
      slice: () => R.pick([() => `swap(${n()}, ${n()})`, () => 'reverse()', () => `rotate_left(${n()})`, () => `fill(${e(p.t.of)})`, () => `swap(0, ${p.text.includes('[?') ? 1 : `${p.text}.len - 1`})`])(),
      map: () => R.pick([() => `insert(${e(p.t.key)}, ${e(p.t.val)})`, () => (p.t.fast ? 'len()' : `remove(${this.keyFor(p.t.key)})`)])(),
      str: () => R.pick([() => `push_str(${beside(() => this.text())})`, () => 'clear()', () => `truncate(${n()})`])(),
      soa: () => {
        const dot = () => e(type('Dot', 'struct'));
        return R.pick([() => `push(${dot()})`, () => `push(${dot()})`, () => `set(${n()}, ${dot()})`, () => `swap_remove(${n()})`, () => 'pop()'])();
      },
      opt: () => R.pick([() => 'take()', () => `replace(${e(p.t.of)})`])(),
    };
    const { moved } = p.root;
    const call = ways[p.t.k === 'array' || p.t.k === 'column' ? 'slice' : p.t.k]();
    if (!this.may(p.root.moved === moved)) throw new Stuck();
    return line(`${this.use(p, 'change')}.${call};`);
  }

  /// A change of a part of a list, all at once.
  partStmt() {
    const { R } = this;
    const [v, w] = [R.pick(SIMD), this.p.copyType(1)];
    return this.oneOf([
      () => {
        const p = this.placeToChange(listOf(v.lane));
        const value = this.expr(v, 1);
        return line(`${value}.store(mut ${this.use(p, 'change')}, ${this.index(false)});`);
      },
      () => {
        const p = this.placeToChange(listOf(w));
        const [a, b] = [this.index(false), this.index(false)];
        this.lent.push(p);
        try {
          const how = R.pick([() => `copy_from_slice(${this.borrowed(slice(w))})`, () => `fill(${this.expr(w, 1)})`, () => 'reverse()'])();
          return line(`${this.use(p, 'change')}[${a}..${b}].${how};`);
        } finally {
          this.lent.pop();
        }
      },
      () => line(`assert(${this.cond(1)}, "no");`),
    ]);
  }

  arenaStmt() {
    const { R } = this;
    if (R.chance(0.6)) {
      const p = this.placeToChange((x) => x.k === 'arena');
      const { of } = p.t;
      const id = this.placeToRead((x) => x === handle(of));
      const text = R.pick([() => `set(${this.use(id, 'read')}, ${this.expr(of, 1)})`, () => `insert(${this.expr(of, 1)})`, () => `remove(${this.use(id, 'read')})`])();
      return line(`${this.use(p, 'change')}.${text};`);
    }
    if (R.chance(0.7)) throw new Stuck();
    const of = this.p.type(1, false);
    const t = arena(of, R.pick(['Arena', 'DenseArena']));
    const first = this.expr(of, 1);
    const all = this.bind({ name: this.fresh(), t, mut: true });
    const one = this.bind({ name: this.fresh(), t: handle(of) });
    if (all.name === one.name) throw new Stuck();
    return { parts: [], end: `let mut ${all.name}: ${t.s} = ${base(t)}::new(); let ${one.name}${R.chance(0.3) ? `: ${one.t.s}` : ''} = ${all.name}.insert(${first});` };
  }

  /// `arena.get(id)` and the like, for values of type `t`.
  inArena(t, make) {
    const p = this.placeToRead((x) => x.k === 'arena' && (!t || x.of === t));
    return `${this.use(p, 'read')}.${make(this.use(this.placeToRead((x) => x === handle(p.t.of)), 'read'))}`;
  }

  callStmt() {
    const fns = this.functions((_, f) => f.params.some((p) => p.mode === 'mut' || p.mode === 'out'));
    if (!fns.length) throw new Stuck();
    const f = this.R.pick(fns);
    const text = this.call(f, 1);
    if (f.ret === VOID || f.ret.k === 'slice' || this.R.chance(0.4)) return line(`${text};`);
    const v = this.bind({ name: this.fresh(), t: f.ret });
    return line(`let ${v.name} = ${text};`);
  }

  ifStmt(d) {
    const { R } = this;
    const heads = Array.from({ length: R.pick([1, 1, 1, 2, 2, 3]) }, (_, i) => `${i ? '} else ' : ''}if ${this.cond(i ? 0 : 1)} {`);
    if (R.chance(0.5)) heads.push('} else {');
    const early = R.chance(0.2);
    const bodies = this.branches([...heads, null].map((head, i) => () => {
      if (!head) return [];
      return this.scoped(() => {
        const stmts = this.stmts(1 + R.int(3), d - 1);
        if (early && i === 0) stmts.push(line(this.ret()));
        return stmts;
      });
    }));
    return { parts: heads.map((head, i) => ({ head, body: bodies[i] })) };
  }

  loop(d) {
    const { R } = this;
    let after = null;
    const made = this.scoped(() => {
      // No other variable has the name of a counter: the end of the loop needs it.
      const { name = this.fresh(), index, key = { t: USIZE }, head, bind, first = [], last = () => [], kept } = this.loopHead();
      if (kept) after = { name, t: kept };
      this.loops++;
      try {
        return this.scoped(() => {
          if (index) this.bind({ name: index, ...key });
          if (bind) this.bind({ name, ...bind });
          const body = [...first.map(line), ...this.stmts(1 + R.int(3), d - 1)];
          if (R.chance(0.2)) body.push({ parts: [{ head: `if ${this.cond(0)} {`, body: [line(R.pick(['break;', 'cont;']))] }] });
          body.push(...last().map(line));
          return { parts: [{ head: `${head} {`, body }] };
        });
      } finally {
        this.loops--;
      }
    });
    if (after) this.bind(after);
    return made;
  }

  /// The start of a loop, what its variable is, and the lines that belong at the start and the end of its body.
  loopHead() {
    const { R } = this;
    const count = `i${this.loops}`;
    const [a, b] = [R.int(3), R.int(10)];
    return this.oneOf([
      () => {
        const name = this.fresh();
        return { name, head: `for ${name} in ${R.chance(0.7) ? 0 : this.index(false)}${R.pick(['..', '..', '..='])}${this.index(false)}`, bind: { t: USIZE } };
      },
      () => {
        const [name, t] = [this.fresh(), R.pick(INTS)];
        const low = t.s[0] === 'i' && R.chance(0.5) ? `-${b}` : `${a}`;
        return { name, head: `for ${name} in ${low}${R.pick(['..', '..='])}${this.oneOf([() => this.value(t)], () => `(${b} as ${t.s})`)}`, bind: { t } };
      },
      () => this.eachHead(this.fresh()),
      () => this.eachHead(this.fresh()),
      () => this.takingHead(this.fresh()),
      () => this.mapHead(this.fresh(), this.fresh()),
      () => ({ head: `while ${this.cond(1)}`, last: () => ['break;'] }),
      () => ({ head: 'while true', last: () => [`if ${this.cond(0)} { break; }`] }),
      () => {
        const [n, step] = [this.index(false), 1 + R.int(4)];
        const proof = R.chance(0.2) && /^\d+$/.test(n) ? ` inv ${count} <= ${n} decreases ${n} - ${count}` : '';
        const rest = { name: count, bind: { t: USIZE }, kept: USIZE };
        if (proof || step === 1) return { ...rest, head: `let mut ${count}: usize = 0; while ${count} < ${n}${proof}`, last: () => [`${count} += 1;`] };
        return { ...rest, head: `let mut ${count}: usize = ${a}; while ${count} + ${step} <= ${n}`, last: () => [`${count} += ${step};`] };
      },
      () => ({ name: count, head: `let mut ${count}: usize = ${this.index(false)}; while ${count} > 0`, bind: { t: USIZE }, first: [`${count} -= 1;`], kept: USIZE }),
    ]);
  }

  /// `for x in xs`. It reads `xs` in every round, but a part or a row of a list is found once and lent to the end. So
  /// is a list whose elements do not copy: the loop only looks at them.
  eachHead(name) {
    const { R } = this;
    const looks = R.chance(0.35);
    const fits = (t) => isList(t) && this.copies(t.of) !== looks;
    let part = R.chance(0.3);
    let row = false;
    const inPlace = () => {
      const p = this.placeToRead(fits);
      row = p.path.includes('[') && p.t.k !== 'array';
      return [this.use(p, 'read'), p.t.of, [p.root, ...p.root.roots]];
    };
    const [text, of, roots = []] = this.oneOf([
      inPlace, inPlace,
      () => { const c = R.pick(this.p.consts.filter((x) => fits(x.t))); if (!c) throw new Stuck(); return [c.name, c.t.of]; },
      () => {
        const of = looks ? R.pick([STR, STR, vec(U32), vec(STR), type('Item', 'struct')]) : this.p.copyType(1);
        if (of.k === 'array') throw new Stuck();
        if (looks) return [R.pick([() => `[${this.expr(of, 1)}, ${this.expr(of, 1)}]`, () => this.told(vec(of)), () => `copy(${this.part(slice(of))})`])(), of, null];
        return [R.pick([() => `[${this.expr(of, 1)}, ${this.expr(of, 1)}]`, () => this.told(vec(of)), () => `${this.chain(of)}.collect()`])(), of, null];
      },
    ]);
    part &&= roots !== null;
    if (roots && (part || row || looks)) this.bind({ name: '', t: slice(of), roots: new Set(roots) });
    const lent = looks || of.k === 'slice';
    let index = R.chance(0.3) ? this.fresh() : '';
    if (index === name || text.split(/\W/)[0] === index) index = '';
    return { name, index, head: `for ${index ? `${index}, ` : ''}${name} in ${text}${part ? `[${this.index(false)}..]` : ''}`, bind: { t: of, own: !lent, roots: new Set(lent ? roots ?? [] : []) } };
  }

  /// `for k, v in m`. The map is lent to the end of the loop.
  mapHead(key, val) {
    if (key === val) throw new Stuck();
    const p = this.placeToRead((x) => x.k === 'map' && !x.fast);
    const roots = [p.root, ...p.root.roots];
    const text = this.use(p, 'read');
    if (text.split(/\W/).some((w) => w === key || w === val)) throw new Stuck();
    this.bind({ name: '', t: slice(p.t.val), roots: new Set(roots) });
    const part = (t) => ({ t, own: this.copies(t), roots: new Set(this.copies(t) ? [] : roots) });
    return { name: val, index: key, key: part(p.t.key), head: `for ${key}, ${val} in ${text}`, bind: part(p.t.val) };
  }

  /// `for x in move xs`. The list is gone, and each element is a value of its own.
  takingHead(name) {
    const { R } = this;
    const [text, of] = this.oneOf([
      () => {
        const p = this.placeToRead((t) => t.k === 'vec');
        if (!this.may(!p.path.includes('[') && this.takeable(p.root))) throw new Stuck();
        p.root.moved = true;
        return [this.use(p, 'read'), p.t.of];
      },
      () => {
        const of = R.pick([STR, U32, vec(STR), type('Item', 'struct')]);
        return [R.pick([() => `[${this.expr(of, 1)}, ${this.expr(of, 1)}]`, () => this.told(vec(of)), () => `copy(${this.part(slice(of))})`])(), of];
      },
    ]);
    const mut = R.chance(0.3);
    let index = R.chance(0.3) ? this.fresh() : '';
    if (index === name) index = '';
    return { name, index, head: `for ${index ? `${index}, ` : ''}${mut ? 'mut ' : ''}${name} in move ${text}`, bind: { t: of, mut } };
  }

  matchStmt(d) {
    const [on, arms] = this.matchOn(1);
    const short = this.isShort(arms);
    const parts = this.branches(arms.map((a) => () => this.scoped(() => {
      if (a.bind) a.bind();
      return { head: `${a.pattern}${this.armCond(a)} => {`, body: this.stmts(1 + this.R.int(2), d - 1) };
    })));
    if (short) {
      parts[0].head = `if let ${arms[0].pattern} = ${on} {`;
      parts[1].head = '} else {';
      return { parts, end: '}' };
    }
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
    if (!this.wantWrong && R.chance(0.15)) this.param = R.pick(PARAM_TYPES);
    let ret = R.chance(0.15) ? VOID : this.type(2);
    if (ret.k === 'slice' || ret.k === 'map') ret = R.chance(0.6) ? slice(this.type(1, false)) : I64;
    if (R.chance(0.2) && ret.k !== 'slice' && ret !== VOID && ret.k !== 'opt' && ret.k !== 'res') ret = R.chance(0.5) ? opt(ret) : res(ret, R.pick([STR, STR, U32]));
    const params = [];
    const count = 1 + R.int(4) + (this.param ? 1 : 0);
    for (let i = 0; i < count; i++) {
      const mode = R.pick(['read', 'read', 'read', 'read', 'mut', 'mut', 'move', 'out']);
      let t = this.type(2);
      if (ret.k === 'slice' && i > 0) t = R.pick([U32, USIZE, F32]);
      if (t.k === 'slice' && mode === 'out') t = t.of;
      params.push({ name: this.freshParam(params), t, mode: ret.k === 'slice' && i > 0 ? 'read' : mode });
    }
    if (this.param && ret.k === 'slice') ret = slice(this.param);
    // The slice that comes back is a part of the first parameter.
    if (ret.k === 'slice') params[0] = { name: params[0].name, t: R.chance(0.7) ? ret : vec(ret.of), mode: R.pick(['read', 'read', 'mut']) };
    // A call tells the type parameter by its arguments.
    else if (this.param) params[0].t = params[0].mode === 'out' ? this.param : R.pick([this.param, slice(this.param), vec(this.param)]);
    if (this.param && !params.some((x) => this.p.has(x.t, (t) => t === this.param))) params.push({ name: this.freshParam(params), t: this.param, mode: 'read' });
    this.sig = { params, ret, param: this.param, calls: this.calls };
    for (const x of params) {
      const lets = x.mode !== 'read' && !(x.mode === 'move' && x.t.k === 'slice');
      this.bind({ name: x.name, t: x.t, mut: lets, own: x.mode === 'move' || (x.mode === 'read' && x.t === this.param) || this.copies(x.t), kind: 'param' });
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
    const list = params.map((x) => `${x.mode === 'read' ? '' : `${x.mode} `}${x.name}: ${shown(x.t, R)}`).join(', ');
    const generic = this.param ? `[${this.param.s}: ${this.param.bounds.join(' + ')}]` : '';
    const tested = R.chance(0.15) ? params.find((x) => x.mode === 'read' && (x.t.k === 'int' || isList(x.t))) : null;
    const req = tested ? ` req ${tested.name}${tested.t.k === 'int' ? ' < 99' : '.len > 0'}` : '';
    // On a line of its own: those who read the text look for `pub fn` at the start of a line.
    const target = /[147]$/.test(this.name) ? '@target(avx2)\n' : '';
    return { name: this.name, head: `${target}pub fn ${this.name}${generic}(${list})${ret === VOID ? '' : ` ${ret.s}`}${req}`, params, ret, param: this.param, body, calls: this.calls, careful: this.reckless === 0 };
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
      ['OWN003', () => `${whole((v) => !v.mut && v.t.k === 'int' && !/^i\d/.test(v.name)).name} += 1;`],
      ['OWN003', () => `${whole((v) => !v.mut && v.t.k === 'vec').name}.clear();`],
      ['OWN007', () => `let zz1 = same(${whole((v) => v.kind === 'param' && !v.own && !this.copies(v.t)).name});`],
      ['OWN007', () => `let zz1 = ${whole((v) => (v.t.k === 'vec' || v.t.k === 'slice') && !this.copies(v.t.of)).name}[0];`],
      ['OWN007', () => `for zz1 in ${whole((v) => (v.t.k === 'vec' || v.t.k === 'slice') && !this.copies(v.t.of)).name} { let zz2 = same(zz1); }`],
      ['OWN008', () => { const v = whole((x) => x.mut && x.t.k === 'vec' && !this.copies(x.t.of)).name; return `for zz1 in ${v} { ${v}.clear(); }`; }],
      ['OWN008', () => { const v = whole((x) => x.mut && x.t.k === 'vec').name; return `let zz1 = ${v}[0..]; ${v}.clear(); let zz2 = zz1.len;`; }],
      ['OWN008', () => { const v = whole((x) => x.mut && x.t.k === 'slice' && x.t.of.k === 'int').name; return `let zz1 = ${v}[0..2]; ${v}[0] = 1; let zz2 = zz1[0];`; }],
      ['OWN009', () => 'let mut zz1: []u32 = [1]; { let zz2: Vec[u32] = vec_filled(1, 2); zz1 = zz2[0..]; } let zz3 = zz1.len;'],
      ['OWN001', () => { const v = whole((x) => x.mut && x.t.k === 'vec' && this.copies(x.t.of)).name; return `both(mut ${v}, mut ${v});`; }],
      ['NAM001', () => `let zz1 = ${ints()} + zz_none;`],
      ['NAM002', () => `let zz1 = zz_none(${ints()});`],
      ['NAM003', () => `let zz1 = ${whole((v) => v.t.k !== 'map').name}.zz_none();`],
      ['NAM004', () => `let zz1 = ${whole((v) => v.t.k === 'struct').name}.zz_none;`],
      ['NAM005', () => 'let zz1: ZzNone = 1;'],
      ['NAM006', () => `let zz1 = ${base(enumOf().t)}::ZzNone;`],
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
      ['TYP008', () => { const v = enumOf(); return `match ${v.name} { ${base(v.t)}::V0 => {} }`; }],
      ['TYP008', () => `let zz1 = match ${ints()} { 0 => 1, 1 => 2 };`],
      ['TYP008', () => `let zz1 = match ${ints()} { 0..=9 => 1, 11.. => 2, zz2 if zz2 == 10 => 3 };`],
      ['TYP008', () => `let zz1 = match some(${ints()}) { Some(0..=9 | 11..) => 1, None => 2 };`],
      ['TYP018', () => `let zz1 = match ${ints()} { 0..=9 => 1, 3 | 9 => 2, _ => 3 };`],
      ['TYP018', () => { const v = enumOf(); return `match ${v.name} { zz1 => {} ${base(v.t)}::V0 => {} }`; }],
      ['NAM010', () => `let zz1 = match some(${ints()}) { Some(zz2) | None => 1 };`],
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
