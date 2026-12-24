// Shared harness: build a `.smp` module to wasm (debug and --release), call its exports
// with typed arguments, and report the result, the trap state and the final slice contents.
// Used by scripts/test-conformance.mjs and scripts/fuzz-release-diff.mjs.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

export function findSmp() {
  if (process.env.SMP) return path.resolve(process.env.SMP);
  const root = path.resolve(import.meta.dirname, '../..');
  const dirs = [process.env.CARGO_TARGET_DIR, path.join(root, 'compiler/target')].filter(Boolean);
  for (const d of dirs) {
    for (const p of ['release/smp.exe', 'release/smp', 'debug/smp.exe', 'debug/smp']) {
      if (fs.existsSync(path.join(d, p))) return path.join(d, p);
    }
  }
  throw new Error('smp binary not found: run cargo build --release in compiler/, or set SMP=<path>');
}

export function runSmp(args, opts = {}) {
  const r = spawnSync(findSmp(), args, { encoding: 'utf8', maxBuffer: 1 << 26, ...opts });
  if (r.error) throw r.error;
  return r;
}

const VIEWS = {
  u8: Uint8Array, i8: Int8Array, u16: Uint16Array, i16: Int16Array,
  u32: Uint32Array, i32: Int32Array, usize: Uint32Array, isize: Int32Array,
  u64: BigUint64Array, i64: BigInt64Array, f32: Float32Array, f64: Float64Array, bool: Uint8Array,
};
const is64 = (t) => t === 'u64' || t === 'i64';

// An array or a struct lies in memory with the layout of C. The compiler has the same rules for the wrappers
// it writes; this second version tests them. `null` for a type that does not cross the boundary.
function smallValue(type, decls) {
  const align = (n, a) => Math.ceil(n / a) * a;
  const number = (t) => VIEWS[t] && {
    size: VIEWS[t].BYTES_PER_ELEMENT,
    align: VIEWS[t].BYTES_PER_ELEMENT,
    get: (buf, at) => normalize(new VIEWS[t](buf, at, 1)[0], t),
    put: (buf, at, v) => { new VIEWS[t](buf, at, 1)[0] = is64(t) ? BigInt(v) : Number(v); },
    norm: (v) => normalize(v, t),
  };
  const any = (t) => {
    const array = /^\[(.*);\s*(\w+)\]$/.exec(t);
    if (array) {
      const of = any(array[1].trim());
      const n = Number(decls.consts.get(array[2]) ?? array[2]);
      if (!of || !(n > 0)) return null;
      const each = (f) => Array.from({ length: n }, (_, i) => f(i));
      return {
        size: of.size * n,
        align: of.align,
        get: (buf, at) => each((i) => of.get(buf, at + i * of.size)),
        put: (buf, at, v) => { each((i) => of.put(buf, at + i * of.size, v[i])); },
        norm: (v) => (v.length === n ? v.map(of.norm) : v),
      };
    }
    const fields = decls.structs.get(t);
    if (!fields) return number(t) ?? null;
    let end = 0;
    const parts = fields.map(([name, text]) => {
      const part = any(text);
      if (!part) return null;
      const at = align(end, part.align);
      end = at + part.size;
      return { name, part, at };
    });
    if (parts.includes(null)) return null;
    const most = Math.max(...parts.map((p) => p.part.align));
    const object = (f) => Object.fromEntries(parts.map((p) => [p.name, f(p)]));
    return {
      size: align(end, most),
      align: most,
      get: (buf, at) => object((p) => p.part.get(buf, at + p.at)),
      put: (buf, at, v) => { for (const p of parts) p.part.put(buf, at + p.at, v[p.name]); },
      norm: (v) => object((p) => p.part.norm(v[p.name])),
    };
  };
  return VIEWS[type] ? null : any(type);
}

// The type that starts at `text[i]`, or '' if a contract or the body does.
function typeAt(text, i) {
  if (text[i] !== '[') return /^\w*/.exec(text.slice(i))[0];
  let depth = 0;
  for (let k = i; ; k++) {
    if (text[k] === '[') depth++;
    if (text[k] === ']' && --depth === 0) return text.slice(i, k + 1);
  }
}

// Reads `pub fn` signatures out of source text: numbers, `bool`, slices of them, and arrays and structs.
// `ty` and `ret` are the name of a number type, or what `smallValue` makes of the type.
export function parseExports(src) {
  const text = src.replace(/\/\/[^\n]*/g, '').replace(/\/\*[\s\S]*?\*\//g, '');
  const out = new Map();
  const vector = (names) => [...names].map((n) => [n, 'f32']);
  const decls = {
    consts: new Map([...text.matchAll(/\bconst\s+(\w+)\s*:\s*\w+\s*=\s*(\d+)\s*;/g)].map((m) => [m[1], m[2]])),
    structs: new Map([['Vec2', vector('xy')], ['Vec3', vector('xyz')], ['Vec4', vector('xyzw')]]),
  };
  for (const m of text.matchAll(/\bpub\s+struct\s+(\w+)\s*\{([^}]*)\}/g)) {
    decls.structs.set(m[1], m[2].split(',').filter((f) => f.trim()).map((f) => f.split(':').map((s) => s.trim())));
  }
  for (const m of text.matchAll(/\bpub\s+fn\s+(\w+)\s*\(([^)]*)\)\s*/g)) {
    const params = m[2].split(',').map((s) => s.trim()).filter(Boolean).map((s) => {
      const p = /^(?:(cap|mut|move|out)\s+)?(\w+)\s*:\s*(\[\])?\s*(.+)$/.exec(s);
      const ty = !p || p[1] === 'cap' || VIEWS[p[4]] ? p?.[4] : p[3] ? null : smallValue(p[4], decls);
      if (!ty) return null;
      return { mode: p[1] || 'read', name: p[2], slice: !!p[3], ty };
    });
    if (params.includes(null)) continue;
    const type = typeAt(text, m.index + m[0].length);
    const ret = VIEWS[type] ? type : smallValue(type, decls) ?? 'void';
    out.set(m[1], { name: m[1], params, ret });
  }
  return out;
}

export function normalize(v, ty) {
  if (ty === 'void' || v === undefined) return undefined;
  if (typeof ty === 'object') return ty.norm(v);
  switch (ty) {
    case 'bool': return !!v;
    case 'f32': return Math.fround(Number(v));
    case 'f64': return Number(v);
    case 'u64': return BigInt.asUintN(64, BigInt(v));
    case 'i64': return BigInt.asIntN(64, BigInt(v));
    case 'u32': case 'usize': return Number(v) >>> 0;
    case 'i32': case 'isize': return Number(v) | 0;
    case 'u8': return Number(v) & 0xff;
    case 'u16': return Number(v) & 0xffff;
    case 'i8': return (Number(v) << 24) >> 24;
    case 'i16': return (Number(v) << 16) >> 16;
    default: return v;
  }
}

export function show(v) {
  if (typeof v === 'bigint') return `${v}n`;
  if (Object.is(v, -0)) return '-0';
  if (Array.isArray(v)) return `[${v.map(show).join(',')}]`;
  if (v && typeof v === 'object') return `{${Object.entries(v).map(([k, x]) => `${k}: ${show(x)}`).join(', ')}}`;
  return String(v);
}

export class WasmModule {
  constructor(wasmPath, sigs) {
    this.module = new WebAssembly.Module(fs.readFileSync(wasmPath));
    this.sigs = sigs;
    this.reset();
  }

  // A trap can leave the allocator or a half-written slice behind, so every trap gets a new instance.
  reset() {
    this.e = new WebAssembly.Instance(this.module, {}).exports;
  }

  has(name) { return typeof this.e[name] === 'function'; }

  // Returns { trap, ret, slices } where `slices` holds the contents of every slice after the call.
  // After a trap an optimized build may miss writes that debug made: nothing in wasm can see them,
  // so LLVM may drop them.
  call(name, args) {
    const sig = this.sigs.get(name);
    if (!sig) throw new Error(`no signature for ${name}`);
    const e = this.e;
    const raw = [];
    const views = [];
    // Guard zones around the data: an out-of-bounds read or write lands on a known pattern.
    const place = (p, T, n) => {
      const pad = 64;
      const bytes = n * T.BYTES_PER_ELEMENT + 2 * pad;
      const base = e.schrimp_alloc(bytes);
      const ptr = base + pad + ((16 - (base % 16)) % 16);
      new Uint8Array(e.memory.buffer, base, bytes).fill(0xa5);
      views.push({ p, T, ptr, n, base, bytes });
      return ptr;
    };
    if (typeof sig.ret === 'object') raw.push(place({ name: 'the result', mode: 'read', ty: sig.ret }, Uint8Array, sig.ret.size));
    for (let i = 0; i < sig.params.length; i++) {
      const p = sig.params[i];
      if (p.mode === 'cap') continue;
      if (typeof p.ty === 'object') {
        const ptr = place(p, Uint8Array, p.ty.size);
        p.ty.put(e.memory.buffer, ptr, args[i]);
        raw.push(ptr);
        continue;
      }
      if (!p.slice) {
        raw.push(is64(p.ty) ? BigInt(args[i]) : Number(args[i]));
        continue;
      }
      const T = VIEWS[p.ty];
      const n = args[i].length;
      const ptr = place(p, T, n);
      new T(e.memory.buffer, ptr, n).set(args[i].map(is64(p.ty) ? BigInt : Number));
      raw.push(ptr, n);
    }
    let trap = null;
    let ret;
    try {
      ret = e[name](...raw);
    } catch (err) {
      if (!(err instanceof WebAssembly.RuntimeError)) throw err;
      trap = err.message;
    }
    const slices = views.map((v) => ({
      name: v.p.name,
      mode: v.p.mode,
      data: typeof v.p.ty === 'object' ? v.p.ty.get(e.memory.buffer, v.ptr) : Array.from(new v.T(e.memory.buffer, v.ptr, v.n)),
      guard: guardIntact(e.memory.buffer, v),
    }));
    if (typeof sig.ret === 'object') ret = slices[0].data;
    if (trap) this.reset();
    else for (const v of views) e.schrimp_free(v.base, v.bytes);
    return { trap, ret: normalize(ret, sig.ret), slices };
  }
}

function guardIntact(buf, v) {
  const u8 = new Uint8Array(buf);
  const end = v.ptr + v.n * v.T.BYTES_PER_ELEMENT;
  for (let i = v.base; i < v.ptr; i++) if (u8[i] !== 0xa5) return false;
  for (let i = end; i < v.base + v.bytes; i++) if (u8[i] !== 0xa5) return false;
  return true;
}

export function sameValue(a, b) {
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((x, i) => sameValue(x, b[i]));
  if (a && b && typeof a === 'object' && typeof b === 'object') {
    return Object.keys(a).length === Object.keys(b).length && Object.keys(a).every((k) => k in b && sameValue(a[k], b[k]));
  }
  if (typeof a === 'number' && typeof b === 'number' && Number.isNaN(a) && Number.isNaN(b)) return true;
  return Object.is(a, b);
}

// `optimized` says that one of the two comes from an optimized build.
export function sameOutcome(a, b, optimized) {
  if (!!a.trap !== !!b.trap) return false;
  if (!a.trap && !sameValue(a.ret, b.ret)) return false;
  const data = !(a.trap && optimized);
  return a.slices.every((s, i) => (!data || sameValue(s.data, b.slices[i].data)) && s.guard && b.slices[i].guard);
}

export function showOutcome(o) {
  const s = o.slices.filter((x) => x.mode !== 'read' || !x.guard)
    .map((x) => `${x.name}=${show(x.data)}${x.guard ? '' : ' GUARD OVERWRITTEN'}`).join(' ');
  return `${o.trap ? `trap(${o.trap})` : show(o.ret)}${s ? ` ${s}` : ''}`;
}

// `node` finds rustc through PATH; a rustup install that is not on PATH is found as well.
export function runRustc(args) {
  const exe = process.platform === 'win32' ? '.exe' : '';
  const home = process.env.CARGO_HOME || path.join(os.homedir(), '.cargo');
  const local = path.join(home, 'bin', `rustc${exe}`);
  // Without the MSVC linker the GNU toolchain is the one that links on Windows.
  const gnu = path.join(process.env.RUSTUP_HOME || path.join(os.homedir(), '.rustup'), 'toolchains/stable-x86_64-pc-windows-gnu/bin/rustc.exe');
  const rustc = process.env.RUSTC || (process.platform === 'win32' && fs.existsSync(gnu) ? gnu : fs.existsSync(local) ? local : 'rustc');
  const r = spawnSync(rustc, args, { encoding: 'utf8', maxBuffer: 1 << 26 });
  if (r.error) throw r.error;
  return { ok: r.status === 0, log: `${r.stdout}\n${r.stderr}` };
}

const HOST_ALLOC = `
#[no_mangle] pub extern "C" fn schrimp_alloc(n: usize) -> *mut u8 { let mut v = Vec::<u8>::with_capacity(n); let p = v.as_mut_ptr(); core::mem::forget(v); p }
#[no_mangle] pub unsafe extern "C" fn schrimp_free(p: *mut u8, n: usize) { drop(Vec::from_raw_parts(p, 0, n)); }
`;

// The same program as a module inside another crate: edition 2021, warnings are errors, and the
// crate is built without overflow checks, as a host's release profile is.
// `edit` may change the text of the module, which then may have warnings if `lint` is `allow`.
export function buildWasmModuleHost(smpFile, outDir, edit, lint = edit ? 'allow' : 'deny') {
  fs.mkdirSync(outDir, { recursive: true });
  const r = runSmp(['build', smpFile, '--target=rust-module', '--extern-c', '-o', outDir]);
  const stem = path.basename(smpFile, '.smp');
  if (r.status !== 0) return { ok: false, log: `${r.stdout}\n${r.stderr}` };
  const host = path.join(outDir, `${stem}_host.rs`);
  if (edit) {
    const module = path.join(outDir, `${stem}.rs`);
    fs.writeFileSync(module, edit(fs.readFileSync(module, 'utf8')));
  }
  fs.writeFileSync(host, `#![${lint}(warnings)]\ninclude!("${stem}.rs");\n${HOST_ALLOC}`);
  const wasm = path.join(outDir, `${stem}.wasm`);
  const c = runRustc(['--edition=2021', '--target=wasm32-unknown-unknown', '--crate-type=cdylib', '-Copt-level=3', '-Ctarget-feature=+simd128', '-Coverflow-checks=off', host, '-o', wasm]);
  return { ok: c.ok, wasm, stem, log: c.log };
}

export function buildWasm(smpFile, outDir, release) {
  fs.mkdirSync(outDir, { recursive: true });
  const args = ['build', smpFile, '--target=wasm', '-o', outDir];
  if (release) args.push('--release');
  const r = runSmp(args);
  const stem = path.basename(smpFile, '.smp');
  const wasm = path.join(outDir, `${stem}.wasm`);
  return { ok: r.status === 0, wasm, stem, log: `${r.stdout}\n${r.stderr}` };
}
