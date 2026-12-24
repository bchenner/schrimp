// Makes the same calls to two builds of a program as native code, in one process, and compares what comes out.
// Used by scripts/fuzz-release-diff.mjs.

import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { runRustc, runSmp } from './smp-wasm.mjs';

const HOST = `#![allow(warnings)]
mod first { include!("0/fuzz.rs"); }
mod second { include!("1/fuzz.rs"); }
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// A program that grows a list without end stops here instead of taking all memory.
struct Limited;
static LEFT: AtomicUsize = AtomicUsize::new(256 << 20);
unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if LEFT.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(l.size())).is_err() { return std::ptr::null_mut(); }
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LEFT.fetch_add(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOC: Limited = Limited;

fn caught<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|e| match (e.downcast_ref::<String>(), e.downcast_ref::<&str>()) {
        (Some(s), _) => s.clone(),
        (_, Some(s)) => s.to_string(),
        _ => String::new(),
    })
}
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    #[cfg(target_arch = "x86_64")]
    println!("avx2 {}", std::arch::is_x86_feature_detected!("avx2"));
    for i in 0..CALLS {
        let (a, b) = (first_call(i), second_call(i));
        if a != b { println!("differs {i}\\n{a}\\n{b}"); return; }
        println!("same {i}");
    }
}
macro_rules! calls {
    ($name:ident, $module:ident) => { fn $name(i: usize) -> String { use crate::$module as m; match i { BODY _ => unreachable!() } } };
}
calls!(first_call, first);
calls!(second_call, second);
`;

function literal(ty, v) {
  if (ty !== 'f32' && ty !== 'f64') return `(${v}${ty})`;
  const b = Buffer.alloc(8);
  if (ty === 'f32') b.writeFloatLE(Number(v)); else b.writeDoubleLE(Number(v));
  return `${ty}::from_bits(${ty === 'f32' ? b.readUInt32LE() : b.readBigUInt64LE()})`;
}
// `{:?}` writes a float so that it reads back as the same one, and every NaN as NaN.
function call([f, args], i) {
  const vars = f.params.map((p, j) => {
    const v = args[j];
    return p.slice ? `let mut a${j}: [${p.ty}; ${v.length}] = black_box([${v.map((x) => literal(p.ty, x)).join(',')}]);` : `let mut a${j} = black_box(${literal(p.ty, v)});`;
  });
  const given = f.params.map((p, j) => `${p.mut ? '&mut ' : p.slice ? '&' : ''}a${j}`);
  const after = f.params.flatMap((p, j) => (p.mut ? [`format!("{:?}", a${j})`] : []));
  return `${i} => { ${vars.join(' ')} let r = caught(|| m::${f.name}(${given.join(', ')})); format!("{r:?} {:?}", [${['String::new()', ...after].join(', ')}]) }`;
}

/// `calls` are pairs of a function of lib/smp-random.mjs and its arguments, `builds` two programs: the text of `fuzz.smp`,
/// and that of `shared.smp` if it has two files. Returns `{ log }` if one does not build, and otherwise
/// `{ calls, differs, outcomes, givenUp }`: how many calls were made, and which one had two outcomes.
export function runNativeCalls(dir, calls, builds) {
  for (const [i, [src, shared]] of builds.entries()) {
    const to = path.join(dir, String(i));
    fs.mkdirSync(to, { recursive: true });
    fs.writeFileSync(path.join(to, 'fuzz.smp'), src);
    if (shared) fs.writeFileSync(path.join(to, 'shared.smp'), shared);
    const r = runSmp(['build', path.join(to, 'fuzz.smp'), '--target=rust-module', '-o', to]);
    if (r.status !== 0) return { log: `${r.stdout}\n${r.stderr}` };
  }
  const main = path.join(dir, 'main.rs');
  fs.writeFileSync(main, HOST.replace('CALLS', calls.length).replace('BODY', () => calls.map(call).join('\n')));
  const bin = path.join(dir, 'host.exe');
  const b = runRustc(['--edition=2024', '-O', main, '-o', bin]);
  if (!b.ok) return { log: b.log };
  const r = spawnSync(bin, { encoding: 'utf8', timeout: 20000, maxBuffer: 1 << 26 });
  const lines = r.stdout.split('\n');
  const at = lines.findIndex((l) => l.startsWith('differs '));
  const made = lines.filter((l) => l.startsWith('same ')).length;
  return {
    calls: made,
    avx2: lines[0] === 'avx2 true',
    differs: at < 0 ? null : Number(lines[at].slice(8)),
    outcomes: lines.slice(at + 1, at + 3),
    givenUp: at < 0 && made < calls.length,
  };
}
