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

// Reads `pub fn` signatures out of source text. Enough for FFI-exportable scalar/slice signatures.
export function parseExports(src) {
  const text = src.replace(/\/\/[^\n]*/g, '').replace(/\/\*[\s\S]*?\*\//g, '');
  const out = new Map();
  for (const m of text.matchAll(/\bpub\s+fn\s+(\w+)\s*\(([^)]*)\)\s*([\w]*)/g)) {
    const params = m[2].split(',').map((s) => s.trim()).filter(Boolean).map((s) => {
      const p = /^(?:(cap|mut|move|out)\s+)?(\w+)\s*:\s*(\[\])?\s*(\w+)$/.exec(s);
      if (!p) return null;
      return { mode: p[1] || 'read', name: p[2], slice: !!p[3], ty: p[4] };
    });
    if (params.includes(null)) continue;
    const ret = VIEWS[m[3]] ? m[3] : 'void';
    out.set(m[1], { name: m[1], params, ret });
  }
  return out;
}

export function normalize(v, ty) {
  if (ty === 'void' || v === undefined) return undefined;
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
    for (let i = 0; i < sig.params.length; i++) {
      const p = sig.params[i];
      if (p.mode === 'cap') continue;
      if (!p.slice) {
        raw.push(is64(p.ty) ? BigInt(args[i]) : Number(args[i]));
        continue;
      }
      const T = VIEWS[p.ty];
      const n = args[i].length;
      // Guard zones around the data: an out-of-bounds read or write lands on a known pattern.
      const pad = 64;
      const bytes = n * T.BYTES_PER_ELEMENT + 2 * pad;
      const base = e.schrimp_alloc(bytes);
      const off = pad + ((16 - (base % 16)) % 16) % 16;
      new Uint8Array(e.memory.buffer, base, bytes).fill(0xa5);
      const ptr = base + off;
      new T(e.memory.buffer, ptr, n).set(args[i].map(is64(p.ty) ? BigInt : Number));
      views.push({ p, T, ptr, n, base, bytes });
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
      data: Array.from(new v.T(e.memory.buffer, v.ptr, v.n)),
      guard: guardIntact(e.memory.buffer, v),
    }));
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
// `edit` may change the text of the module, which then may have warnings.
export function buildWasmModuleHost(smpFile, outDir, edit) {
  fs.mkdirSync(outDir, { recursive: true });
  const r = runSmp(['build', smpFile, '--target=rust-module', '--extern-c', '-o', outDir]);
  const stem = path.basename(smpFile, '.smp');
  if (r.status !== 0) return { ok: false, log: `${r.stdout}\n${r.stderr}` };
  const host = path.join(outDir, `${stem}_host.rs`);
  if (edit) {
    const module = path.join(outDir, `${stem}.rs`);
    fs.writeFileSync(module, edit(fs.readFileSync(module, 'utf8')));
  }
  fs.writeFileSync(host, `#![${edit ? 'allow' : 'deny'}(warnings)]\ninclude!("${stem}.rs");\n${HOST_ALLOC}`);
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
