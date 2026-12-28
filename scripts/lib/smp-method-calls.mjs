// A call of every row that `smp query methods --json` prints, on every kind of receiver it is for, and the same
// calls with one thing wrong. For scripts/fuzz-check-rustc.mjs --methods.

const NAMES = ['a', 'b', 'c'];

/// The type at the start of `s`, and what is left. `T?` and `T!E` are `Option` and `Result` here.
function parseType(s) {
  let t;
  let m;
  if (s.startsWith('[]')) {
    const [of, rest] = parseType(s.slice(2));
    return [{ n: '[]', a: [of] }, rest];
  } else if (s.startsWith('[')) {
    const [of, rest] = parseType(s.slice(1));
    m = /^; (\d+)\]/.exec(rest);
    [t, s] = [{ n: 'array', a: [of], len: Number(m[1]) }, rest.slice(m[0].length)];
  } else {
    m = /^\w+/.exec(s);
    [t, s] = [{ n: m[0], a: [] }, s.slice(m[0].length)];
    if (s[0] === '[') {
      do {
        const [arg, rest] = parseType(s.slice(1).trimStart());
        t.a.push(arg);
        s = rest;
      } while (s[0] === ',');
      s = s.slice(1);
    }
  }
  if (s[0] === '?') {
    t = { n: 'Option', a: [t] };
    s = s.slice(1);
  }
  if (s[0] === '!') {
    const [err, rest] = parseType(s.slice(1));
    return [{ n: 'Result', a: [t, err] }, rest];
  }
  return [t, s];
}
const type = (s) => parseType(s)[0];

export const show = (t) => (t.n === '[]' ? `[]${show(t.a[0])}` : t.n === 'array' ? `[${show(t.a[0])}; ${t.len}]`
  : t.a.length ? `${t.n}[${t.a.map(show).join(', ')}]` : t.n);
const subst = (t, map) => map[t.n] ?? { ...t, a: t.a.map((x) => subst(x, map)) };
const same = (a, b) => show(a) === show(b);

/// `T: Clone, U` as [['T', ['Clone']], ['U', []]].
const generics = (s) => (s ? s.split(', ').map((g) => { const [n, b] = g.split(': '); return [n, b ? b.split(' + ') : []]; }) : []);

function parseRow(row) {
  const [, name, tps, rest] = /^fn (\w+)(?:\[(.*?)\])?\((.*)$/.exec(row);
  const params = [];
  let s = rest;
  while (s[0] !== ')') {
    const m = /^(?:, )?(mut )?(\w+): /.exec(s);
    const [t, left] = parseType(s.slice(m[0].length));
    params.push({ name: m[2], t, changes: !!m[1] });
    s = left;
  }
  s = s.slice(1).trim();
  return { name, tps: generics(tps), params, ret: s ? type(s) : null };
}

const INTS = ['i8', 'i16', 'i32', 'i64', 'isize', 'u8', 'u16', 'u32', 'u64', 'usize'];
const FLOATS = ['f32', 'f64'];
const DECLS = ['struct Part { n: i64, name: str }', '@open struct Rec { a: i64, ..extra: JsonVal }', '@soa struct Cell { x: f32, n: i64 }'];
/// Types for the type parameters, with the bounds that they do not have.
const VALUES = [
  ...['i64', 'u8', 'i32', 'usize'].map((n) => [n, 'Places']), ['f32', 'Sort Hash Places'], ['f64', 'Sort Hash Places'], ['bool', 'Num Places'],
  ['str', 'Num Copy Places'], ['Vec3', 'Ord Sort Hash Num Default Key Places Json'], ['Vec[i64]', 'Num Copy Item Places'],
  ['Part', 'Ord Sort Hash Num Copy Default Key Item Places'], ['Option[i32]', 'Num Places'], ['U32x4', 'Ord Sort Hash Num Key Json'],
].map(([s, not]) => ({ t: type(s), not: not.split(' ') }));
/// The same for a type that may not be in the list.
const lacksOf = (t) => ({ '[]': ['Num', 'Key', 'Json'], Result: ['Default', 'Json'] })[t.n] ?? VALUES.find((v) => same(v.t, t))?.not ?? [];
const COPY = 'bool Vec2 Vec3 Vec4 Vec2u Vec3u Sampler F16 Bf16 F8E4 F8E5 Id StridedView1 StridedView2 DevBuf SinCos'.split(' ');

export function methodCalls(table, R) {
  const vectors = new Map(table.vectors.map((v) => [v.name, v]));
  const copies = (t) => (['Option', 'Result', 'array'].includes(t.n) ? t.a.every(copies)
    : [...INTS, ...FLOATS, ...COPY].includes(t.n) || vectors.has(t.n));
  const fitting = (bounds, among = VALUES) => among.filter((v) => !bounds.some((b) => v.not.includes(b))).map((v) => v.t);

  /// A value written out. `null`: there is no way to write one of this type.
  function literal(t) {
    if (INTS.includes(t.n)) return `${1 + R.int(9)}`;
    if (FLOATS.includes(t.n)) return `${1 + R.int(9)}.5`;
    const v = vectors.get(t.n);
    if (v) return `${t.n}::splat(${literal(type(v.lane))})`;
    const of = t.a.map(literal);
    if (of.includes(null)) return null;
    switch (t.n) {
      case 'bool': return R.pick(['true', 'false']);
      case 'str': return R.pick(['"a b"', '"12"', '""']);
      case 'Vec': return `[${of[0]}, ${of[0]}]`;
      case 'array': return `[${Array(t.len).fill(of[0]).join(', ')}]`;
      case 'Option': return `some(${of[0]})`;
      case 'Result': return R.chance(0.5) ? `ok(${of[0]})` : `err(${of[1]})`;
      case 'Vec2': return 'vec2(1.0, 2.0)';
      case 'Vec3': return 'vec3(1.0, 2.0, 3.0)';
      case 'Vec4': return 'vec4(1.0, 2.0, 3.0, 4.0)';
      case 'Vec2u': return 'vec2u(1, 2)';
      case 'Vec3u': return 'vec3u(1, 2, 3)';
      case 'Sampler': return 'Sampler::linear()';
      case 'Part': return 'Part { n: 3, name: "a" }';
      default: return null;
    }
  }

  /// The function around one call: its parameters, and what comes before the call.
  class Around {
    constructor() { this.params = []; this.before = []; }

    /// An expression of type `t`: a literal, a variable or a parameter.
    value(t) {
      const text = t.n === '[]' ? literal({ n: 'Vec', a: t.a }) : literal(t);
      const way = R.int(3);
      if (text !== null && way === 0 && t.n !== '[]') return text;
      const name = `v${this.params.length + this.before.length}`;
      if (text !== null && way === 1) {
        this.before.push(`let ${name}: ${show(t.n === '[]' ? { n: 'Vec', a: t.a } : t)} = ${text};`);
        return name + (t.n === '[]' ? R.pick(['', '[..]', '[0..1]']) : '');
      }
      this.params.push(`${t.n === '[]' || [...INTS, ...FLOATS].includes(t.n) ? '' : 'move '}${name}: ${show(t)}`);
      return name;
    }

    list(t, mode = '') {
      const name = `v${this.params.length + this.before.length}`;
      this.params.push(`${mode}${name}: ${show({ n: R.pick(['[]', 'Vec']), a: [t] })}`);
      return name;
    }

    /// The start of a chain of `Iter[T]`. All of them can be read from the end.
    iter(t, plain = false) {
      const ways = [];
      if (fitting(['Item']).some((x) => same(x, t))) ways.push(() => `${this.list(t)}.iter()`);
      if (literal(t) !== null) ways.push(() => `${this.list(type('i32'))}.iter().map(|a| ${literal(t)})`);
      if (t.n === '[]') ways.push(() => `${this.list(t.a[0])}.${R.pick(['chunks', 'windows', 'chunks_exact'])}(2)`);
      if (t.n === 'str' && !plain) ways.push(() => `"a b".${R.pick(['lines', 'split_whitespace'])}()`);
      if (t.n === 'u8' && !plain) ways.push(() => '"a b".bytes()');
      const it = R.pick(ways)();
      return plain || R.chance(0.6) ? it : it + R.pick(['.rev()', '.filter(|a| true)']);
    }

    receiver(t) {
      if (t.n === 'Iter') return this.iter(t.a[0], true);
      if (t.n === 'Pairs') {
        const [k, v] = t.a;
        if (k.n === 'usize' && R.chance(0.5)) return `${this.iter(v, true)}.enumerate()`;
        return `${this.iter(k, true)}.zip(${this.iter(v, true)})`;
      }
      if (t.n === '[]') {
        this.params.push(`mut x: ${show(t)}`);
        return R.pick(['x', 'x', 'x[0..2]', 'x[1..][..1]']);
      }
      if (['Clock', 'Rng', 'Io', 'Fs', 'Env', 'Exec', 'Net', 'Screen'].includes(t.n)) this.params.push(`cap x: ${t.n}`);
      else if (t.n === 'ViewMut') {
        this.params.push(`mut x0: []${show(t.a[0])}`);
        this.before.push('let mut x = view_mut(x0);');
      } else if (literal(t) !== null && R.chance(0.3)) this.before.push(`let mut x: ${show(t)} = ${literal(t)};`);
      else {
        this.params.push(`move x0: ${show(t)}`);
        this.before.push('let mut x = x0;');
      }
      return 'x';
    }

    /// `|a, b| ..` for `Fn[A, B, R]`. `lent`: it only gets a look at values that do not copy.
    closure(t, lent) {
      const takes = t.a.slice(0, -1);
      const gives = t.a[t.a.length - 1];
      const ways = [];
      const text = literal(gives);
      if (text !== null) ways.push(text);
      if (copies(gives) && !['Option', 'Result'].includes(gives.n)) ways.push(this.value(gives));
      takes.forEach((p, i) => {
        const x = NAMES[i];
        if (same(p, gives)) ways.push(lent && !copies(p) ? `copy(${x})` : x);
        if (gives.n === 'bool' && literal(p) !== null) ways.push(`${x} == ${literal(p)}`);
        if (gives.n === 'usize' && ['str', 'Vec', '[]'].includes(p.n)) ways.push(`${x}.len`);
        if (gives.n === 'Option' && same(p, gives.a[0]) && copies(p)) ways.push(`if true { some(${x}) } else { None }`);
        if (gives.n === 'Result' && same(p, gives.a[0]) && copies(p)) ways.push(`ok(${x})`);
      });
      const body = R.pick(ways);
      return `|${takes.map((_, i) => NAMES[i]).join(', ')}| ${R.chance(0.2) ? `{ let r = ${body}; r }` : body}`;
    }

    arg(t, row, changes) {
      if (changes) {
        const name = this.list(t.a[0], 'mut ');
        return R.pick(['', 'mut ']) + name;
      }
      if (t.n === 'Fn') return this.closure(t, ['retain', 'sort_by_key', 'partition_point', 'filter', 'find'].includes(row.name));
      if (t.n === 'Iter') return this.iter(t.a[0], true);
      // The lanes are a part of the instruction.
      if (t.n === 'usize' && ['swizzle', 'shuffle'].includes(row.name)) return `${R.int(2)}`;
      return this.value(t);
    }
  }

  /// Something that does not fit where a `t` belongs. `null`: everything fits.
  function wrong(t, free) {
    if (free.has(t.n)) return null;
    if (t.n !== 'Fn') return [...INTS, ...FLOATS, 'bool'].includes(t.n) ? '"no"' : 'true';
    const names = NAMES.slice(0, t.a.length - 1);
    const bad = wrong(t.a[t.a.length - 1], free);
    const ways = ['true', `|${[...names, 'more'].join(', ')}| ${literal(t.a[t.a.length - 1]) ?? 'a'}`];
    if (bad !== null) ways.push(`|${names.join(', ')}| ${bad}`);
    return R.pick(ways);
  }

  const print = ({ params, before, callee, args, ret, frame }, args2 = args, ret2 = ret) => {
    const body = `${ret2 ? `let r: ${ret2} = ` : ''}${callee}(${args2.join(', ')});`;
    return { params: params.join(', '), body: frame ? frame(body) : [...before, body].join(' ') };
  };

  const right = [];
  const bad = [];
  /// The call, and the same with one thing wrong, each a function of its own.
  function add(label, call, wrongs) {
    right.push({ label, ...print(call) });
    for (const [why, args, ret] of wrongs) bad.push({ label: `${label}, ${why}`, ...print(call, args, ret) });
  }

  function mistakes(call, takes, free, resultIsFree) {
    const out = [['one argument too many', [...call.args, '1']]];
    if (call.args.length) out.push(['one argument too few', call.args.slice(0, -1)]);
    takes.forEach((t, i) => {
      const no = wrong(t, free);
      if (no !== null) out.push([`argument ${i + 1} of another type`, call.args.with(i, no)]);
    });
    if (!resultIsFree) out.push(['a result of another type', call.args, call.ret === 'Part' ? 'bool' : 'Part']);
    return out;
  }

  /// A row for a receiver of type `me`. `map` has the types that the names in the row stand for.
  function callOf(label, row, me, map, callee) {
    const own = new Map(row.tps);
    const names = { ...map };
    const free = new Set();
    for (const [n, bounds] of own) {
      if (n in names) continue;
      free.add(n);
      let among = VALUES;
      if (n === 'V') among = table.vectors.filter((v) => v.mask === me.n && v.name !== me.n).map((v) => ({ t: type(v.name), not: [] }));
      if (bounds.includes('Places')) among = ['U32x4', 'I32x4'].map((s) => ({ t: type(s), not: [] }));
      names[n] = R.pick(fitting(bounds, among));
    }
    const takes = row.params.map((p) => subst(p.t, names));
    const around = new Around();
    const on = callee ?? `${around.receiver(me)}.${row.name}`;
    const args = takes.map((t, i) => around.arg(t, row, row.params[i].changes));
    const ret = row.ret && subst(row.ret, names);
    let after = '';
    let shown = ret && show(ret);
    // A step of a chain has no name, and a list cannot keep parts of another.
    if (ret?.n === 'Iter') [after, shown] = ret.a[0].n === '[]' ? ['.count()', 'usize'] : ['.collect()', `Vec[${show(ret.a[0])}]`];
    if (ret?.n === 'Pairs') [after, shown] = ['.count()', 'usize'];
    const frame = (body) => [...around.before, body.replace(/;$/, `${after};`)].join(' ');
    const call = { ...around, callee: on, args, ret: shown, frame };
    const isFree = (t) => free.has(t.n) || t.n === 'Iter' && isFree(t.a[0]);
    add(label, call, mistakes(call, row.params.map((p) => subst(p.t, { ...names, ...Object.fromEntries([...free].map((n) => [n, { n, a: [] }])) })), free, !!row.ret && isFree(row.ret)));
  }

  // What only exists inside of a closure, or has to be used up.
  const task = (body) => `let t: Task[i64] = io.spawn(|| 5); ${body}`;
  const thread = (body) => `let n: i64 = cpu_scope(cpu, |s| { ${body} });`;
  const graph = (body) => `let g: GpuGraph = gpu_graph(dev, |b| { let i = b.up(copy(xs)); let o = b.alloc(4); ${body} b.down(o); }); let l: Vec[f32] = g.join();`;
  const made = (body) => `let g: GpuGraph = gpu_graph(dev, |b| { let i = b.up(copy(xs)); b.down(i); }); ${body}`;
  const [IO, CPU, GPU] = ['cap io: Io', 'cap cpu: CpuPool', 'cap dev: Gpu, xs: []f32'].map((p) => [p]);
  const BY_HAND = {
    'Io.spawn': [IO, 'io.spawn', ['|| 5'], 'Task[i64]', (c) => `${c} consume(io.join(move r));`],
    'Io.join': [IO, 'io.join', ['move t'], 'i64', task],
    'Task.join': [IO, 't.join', [], 'i64', task],
    'SmpCpuScope.spawn': [CPU, 's.spawn', ['|| 5'], 'SmpScopeHandle[i64]', (c) => thread(`${c} r.join()`)],
    'SmpScopeHandle.join': [CPU, 't.join', [], 'i64', (c) => thread(`let t = s.spawn(|| 5); ${c} r`)],
    'GpuGraphBuilder.up': [GPU, 'b.up', ['copy(xs)'], 'DevBuf', graph],
    'GpuGraphBuilder.alloc': [GPU, 'b.alloc', ['4'], 'DevBuf', graph],
    'GpuGraphBuilder.dispatch_1d': [GPU, 'b.dispatch_1d', ['"k"', 'i', 'o', '|a, b| { consume(a[0]); }'], null, graph],
    'GpuGraphBuilder.down': [GPU, 'b.down', ['i'], 'DevBuf', graph],
    'GpuGraph.node_count': [GPU, 'g.node_count', [], 'usize', (c) => made(`${c} let l: Vec[f32] = g.join();`)],
    'GpuGraph.to_dag_json': [GPU, 'g.to_dag_json', [], 'str', (c) => made(`${c} let l: Vec[f32] = g.join();`)],
    'GpuGraph.join': [GPU, 'g.join', [], 'Vec[f32]', made],
  };

  /// The types a line of the table is for, each with what its names stand for.
  function receivers(on, name, params) {
    const one = (t, map = {}) => ({ me: t, map });
    const lists = (of, map = {}) => [{ n: '[]', a: [of] }, { n: 'Vec', a: [of] }, { n: 'array', a: [of], len: 3 }].map((t) => one(t, map));
    const numbers = (list) => list.map((n) => one(type(n)));
    const inGroup = table.vectors.filter((v) => v.name === name || v.groups.includes(name));
    if (inGroup.length) return inGroup.map((v) => one(type(v.name), { T: type(v.lane), M: type(v.mask) }));
    switch (name) {
      case 'int': return numbers(INTS);
      case 'signed': return numbers(INTS.filter((n) => n[0] === 'i'));
      case 'unsigned': return numbers(INTS.filter((n) => n[0] === 'u'));
      case 'sized': return numbers([...INTS, ...FLOATS].filter((n) => !n.endsWith('size')));
      case 'float': return numbers(FLOATS);
      case '*': return [...VALUES.map((v) => v.t), type('DetMap[str, i64]'), type('Result[i64, str]')].map((t) => one(t));
      case 'SoaVec': return [one(type('SoaVec[Cell]'), { T: type('Cell') })];
      case 'Self': return [one(type('Rec'))];
      default:
    }
    if (on === '[]T') return VALUES.flatMap((v) => lists(v.t, { T: v.t }));
    if (on.startsWith('[]')) return lists(type(on.slice(2)));
    if (!params.length) return [one(type(name))];
    const [[first, bounds], ...others] = params;
    const extra = name === 'Iter' ? [type('[]i32')] : [];
    return [...fitting(bounds), ...extra].map((t) => {
      const map = { [first]: t, ...Object.fromEntries(others.map(([n, b]) => [n, R.pick(fitting(b))])) };
      return one({ n: name, a: params.map(([n]) => map[n]) }, map);
    });
  }

  for (const { on, rows, statics } of table.types) {
    const [, name, list] = /^([^[]*)(?:\[(.+)\])?$/.exec(on.startsWith('[]') ? '' : on);
    const params = generics(list);
    for (const [text, isStatic] of [...rows.map((r) => [r, false]), ...statics.map((r) => [r, true])]) {
      const row = parseRow(text);
      const label = `${name || on}${isStatic ? '::' : '.'}${row.name}`;
      if (label in BY_HAND) {
        const [ps, callee, args, ret, frame] = BY_HAND[label];
        const call = { params: ps, before: [], callee, args, ret, frame };
        add(label, call, mistakes(call, row.params.map((p) => p.t), new Set(['T', 'Any']), false));
        continue;
      }
      for (const { me, map } of receivers(on, name, params)) {
        const bits = Number(/\d+$/.exec(me.n)?.[0]);
        const names = { ...map, Self: me, Bytes: { n: 'array', a: [type('u8')], len: bits / 8 } };
        if (INTS.includes(me.n)) names.Unsigned = type(me.n.replace(/^i/, 'u'));
        const plain = { str: 'String', SoaVec: 'Soa_Cell' }[me.n] ?? me.n;
        const callee = isStatic ? `${plain}::${row.name}` : null;
        const lacks = row.tps.some(([n, bounds]) => n in names && bounds.some((b) => lacksOf(names[n]).includes(b)));
        if (!lacks) callOf(label, row, me, names, callee);
        // Without the bound that the row asks for, the call must be an error.
        else {
          const around = new Around();
          const x = callee ?? `${around.receiver(me)}.${row.name}`;
          const args = row.params.map((p) => (p.t.n === 'Fn' ? `|${NAMES.slice(0, p.t.a.length - 1).join(', ')}| 1` : around.arg(subst(p.t, names), row)));
          const after = ['Iter', 'Pairs'].includes(row.ret?.n) ? '.count()' : '';
          const frame = (body) => [...around.before, body.replace(/;$/, `${after};`)].join(' ');
          bad.push({ label: `${label}, on ${show(me)}`, ...print({ ...around, callee: x, args, ret: null, frame }) });
        }
      }
    }
  }
  return { decls: DECLS, right, bad, rows: table.types.reduce((n, t) => n + t.rows.length + t.statics.length, 0) };
}
