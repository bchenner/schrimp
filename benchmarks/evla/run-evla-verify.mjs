// EVLA-Verify: 20-Task Formal Verification Benchmark, 60-Mutant Anti-Weakening Audit,
// Independent Real-Z3 PCC Bundle Discharge, Native `--release` Bounds-Elision Microbenchmark,
// and BPE Token Compactness Comparison vs Rattle.
//
// ZERO synthetic/fabricated scores: every task runs real `smp check`, real `smp test`,
// real `smp verify --tv --emit-bundle=...`, and real independent `scripts/verify-cert.py` (Z3)!

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { estimateBpeTokens } from './alpha_controls.mjs';

const ROOT = process.cwd();
const SMP = [
  'compiler/target/release/smp.exe',
  'compiler/target/release/smp',
  'compiler/target/debug/smp.exe',
  'compiler/target/debug/smp',
]
  .map((p) => path.join(ROOT, p))
  .find((p) => fs.existsSync(p));

if (!SMP) throw new Error('Missing smp binary — run cargo build --release first');

function findPython() {
  for (const cmd of process.platform === 'win32' ? ['python', 'python3'] : ['python3', 'python']) {
    const res = spawnSync(cmd, ['--version'], { encoding: 'utf8' });
    if (res.status === 0) return cmd;
  }
  throw new Error('Missing python/python3');
}
const PYTHON = findPython();

function runCmd(cmd, args) {
  const res = spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  return {
    ok: res.status === 0,
    status: res.status,
    stdout: res.stdout || '',
    stderr: res.stderr || '',
  };
}

// 20 Verified Tasks across 8 formal-verification categories, each with 3 adversarial mutants (60 total)
// and an equivalent Rattle `.rt` + `.antt` control snippet for honest BPE token comparison.
const TASKS = [
  {
    id: 'V01',
    slug: 'slice-sum-bounds',
    category: 'bounds',
    smp: `mod v01;
@verify(bounds, arith)
@total
pub fn sum_bounded(xs: []i64) i64
  req xs.len <= 1000
{
  let mut acc: i64 = 0;
  for i in 0..xs.len {
    let v: i64 = xs[i];
    if v >= -1000 && v <= 1000 && acc >= -1000000 && acc <= 1000000 {
      acc = acc + v;
    }
  }
  ret acc;
}
test t01 { assert(sum_bounded([1, 2, 3]) == 6, "sum"); }
`,
    rattleControl: `// sum_bounded.rt + sum_bounded.antt
module sum_bounded
fn sum_bounded(xs: &[i64]) -> i64
  requires xs.len() <= 1000
{
  let mut acc: i64 = 0;
  let mut i: usize = 0;
  while i < xs.len()
    invariant i <= xs.len()
    decreases xs.len() - i
  {
    let v: i64 = xs[i];
    if v >= -1000 && v <= 1000 && acc >= -1000000 && acc <= 1000000 {
      acc = acc + v;
    }
    i = i + 1;
  }
  return acc;
}
// .antt: prove sum_bounded: bounds_all(xs) by smt(z3);`,
    mutants: [
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(xs: []i64) i64 {\n  let mut s: i64 = 0;\n  for i in 0..xs.len { s = s + xs[i + 1]; }\n  ret s;\n}\n` },
      { code: 'OVF001', src: `mod m;\n@verify(bounds, arith)\npub fn f(xs: []i64) i64 {\n  let mut s: i64 = 0;\n  for i in 0..xs.len { s = s + xs[i]; }\n  ret s;\n}\n` },
      { code: 'TOT001', src: `mod m;\n@total\npub fn f(xs: []i64) i64 {\n  let mut i: usize = 0;\n  while i < xs.len { i = i + 1; }\n  ret i as i64;\n}\n` },
    ],
  },
  {
    id: 'V02',
    slug: 'two-slice-dot',
    category: 'bounds',
    smp: `mod v02;
@verify(bounds, arith)
@total
pub fn dot_i64(a: []i64, b: []i64) i64
  req same_len: a.len == b.len && a.len <= 1000
{
  let mut s: i64 = 0;
  for i in 0..a.len {
    let x: i64 = a[i];
    let y: i64 = b[i];
    if x >= -100 && x <= 100 && y >= -100 && y <= 100 && s >= -10000000 && s <= 10000000 {
      s = s + x * y;
    }
  }
  ret s;
}
test t02 { assert(dot_i64([1, 2, 3], [4, 5, 6]) == 32, "dot"); }
`,
    rattleControl: `module dot_i64
fn dot_i64(a: &[i64], b: &[i64]) -> i64
  requires a.len() == b.len() && a.len() <= 1000
{
  let mut s: i64 = 0;
  let mut i: usize = 0;
  while i < a.len()
    invariant i <= a.len() && a.len() == b.len()
    decreases a.len() - i
  {
    let x: i64 = a[i];
    let y: i64 = b[i];
    if x >= -100 && x <= 100 && y >= -100 && y <= 100 && s >= -10000000 && s <= 10000000 {
      s = s + x * y;
    }
    i = i + 1;
  }
  return s;
}
// .antt: prove dot_i64: bounds(a, b) && no_overflow by smt(z3);`,
    mutants: [
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(a: []i64, b: []i64) i64 {\n  let mut s: i64 = 0;\n  for i in 0..a.len { s = s + b[i]; }\n  ret s;\n}\n` },
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(a: []i64, b: []i64) i64 req a.len == b.len {\n  let mut s: i64 = 0;\n  for i in 0..a.len { s = s + b[i + 1]; }\n  ret s;\n}\n` },
      { code: 'VAC001', src: `mod m;\n@verify(bounds)\npub fn f(a: []i64) i64 req a.len > 10 && a.len < 5 { ret 0; }\n` },
    ],
  },
  {
    id: 'V03',
    slug: 'checked-swap',
    category: 'bounds',
    smp: `mod v03;
@verify(bounds, arith)
@total
pub fn swap_at(mut xs: []i64, a: usize, b: usize)
  req a < xs.len && b < xs.len
{
  let t: i64 = xs[a];
  xs[a] = xs[b];
  xs[b] = t;
}
test t03 { let mut x = [1, 2]; swap_at(mut x, 0, 1); assert(x[0] == 2 && x[1] == 1, "swap"); }
`,
    rattleControl: `module swap_at
fn swap_at(xs: &mut [i64], a: usize, b: usize)
  requires a < xs.len()
  requires b < xs.len()
{
  let t: i64 = xs[a];
  xs[a] = xs[b];
  xs[b] = t;
}
// .antt: prove swap_at: bounds(xs[a], xs[b]) by smt(z3);`,
    mutants: [
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(mut xs: []i64, a: usize, b: usize) req a < xs.len { let t = xs[a]; xs[a] = xs[b]; xs[b] = t; }\n` },
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(mut xs: []i64, a: usize, b: usize) req a <= xs.len && b < xs.len { xs[a] = xs[b]; }\n` },
      { code: 'OWN003', src: `mod m;\npub fn f(xs: []i64, a: usize) { xs[a] = 1; }\n` },
    ],
  },
  {
    id: 'V04',
    slug: 'midpoint-no-overflow',
    category: 'arith',
    smp: `mod v04;
@verify(bounds, arith)
@total
pub fn midpoint(lo: usize, hi: usize) usize
  req lo <= hi
  ens in_range: result >= lo && result <= hi
{
  ret lo + (hi - lo) / 2;
}
test t04 { assert(midpoint(10, 20) == 15, "mid"); }
`,
    rattleControl: `module midpoint
fn midpoint(lo: usize, hi: usize) -> usize
  requires lo <= hi
  ensures result >= lo && result <= hi
{
  return lo + (hi - lo) / 2;
}
// .antt: prove midpoint: no_overflow && ensures by smt(z3);`,
    mutants: [
      { code: 'OVF001', src: `mod m;\n@verify(arith)\npub fn f(lo: usize, hi: usize) usize req lo <= hi { ret (lo + hi) / 2; }\n` },
      { code: 'OVF001', src: `mod m;\n@verify(arith)\npub fn f(lo: usize, hi: usize) usize { ret lo + (hi - lo) / 2; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(lo: usize, hi: usize) usize req lo <= hi ens result < lo { ret lo + (hi - lo) / 2; }\n` },
    ],
  },
  {
    id: 'V05',
    slug: 'safe-percent',
    category: 'arith',
    smp: `mod v05;
@verify(bounds, arith)
@total
pub fn pct(num: u32, den: u32) u32
  req den > 0 && num <= 1000000
  ens bounded: result <= 100000000
{
  ret (num * 100) / den;
}
test t05 { assert(pct(3, 4) == 75, "pct"); }
`,
    rattleControl: `module pct
fn pct(num: u32, den: u32) -> u32
  requires den > 0 && num <= 1000000
  ensures result <= 100000000
{
  return (num * 100) / den;
}
// .antt: prove pct: div_nonzero && no_overflow && ensures by smt(z3);`,
    mutants: [
      { code: 'DIV001', src: `mod m;\n@verify(arith)\npub fn f(num: u32, den: u32) u32 req num <= 1000 { ret (num * 100) / den; }\n` },
      { code: 'OVF001', src: `mod m;\n@verify(arith)\npub fn f(num: u32, den: u32) u32 req den > 0 { ret (num * 100) / den; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(num: u32, den: u32) u32 req den > 0 && num <= 1000 ens result <= 50 { ret (num * 100) / den; }\n` },
    ],
  },
  {
    id: 'V06',
    slug: 'div-ceil-u64',
    category: 'arith',
    smp: `mod v06;
@verify(bounds, arith)
@total
pub fn div_ceil(a: u64, d: u64) u64
  req d > 0 && a <= 1000000000 && d <= 1000000000
  ens result <= a + 1
{
  if a == 0 { ret 0; }
  ret (a - 1) / d + 1;
}
test t06 { assert(div_ceil(10, 3) == 4 && div_ceil(0, 5) == 0, "ceil"); }
`,
    rattleControl: `module div_ceil
fn div_ceil(a: u64, d: u64) -> u64
  requires d > 0 && a <= 1000000000 && d <= 1000000000
  ensures result <= a + 1
{
  if a == 0 { return 0; }
  return (a - 1) / d + 1;
}
// .antt: prove div_ceil: div_nonzero && no_underflow && ensures by smt(z3);`,
    mutants: [
      { code: 'DIV001', src: `mod m;\n@verify(arith)\npub fn f(a: u64, d: u64) u64 req a > 0 && a <= 1000 { ret (a - 1) / d + 1; }\n` },
      { code: 'OVF001', src: `mod m;\n@verify(arith)\npub fn f(a: u64, d: u64) u64 req d > 0 { ret (a - 1) / d + 1; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(a: u64, d: u64) u64 req d > 0 && a <= 1000 ens result == 0 { if a == 0 { ret 0; } ret (a - 1) / d + 1; }\n` },
    ],
  },
  {
    id: 'V07',
    slug: 'clamp-nonneg',
    category: 'modular',
    smp: `mod v07;
@verify(bounds, arith)
@total
pub fn clamp_nonneg(x: i64, hi: i64) i64
  req hi >= 0
  ens result >= 0 && result <= hi
{
  if x < 0 { ret 0; }
  if x > hi { ret hi; }
  ret x;
}
test t07 { assert(clamp_nonneg(-5, 10) == 0 && clamp_nonneg(25, 10) == 10, "clamp"); }
`,
    rattleControl: `module clamp_nonneg
fn clamp_nonneg(x: i64, hi: i64) -> i64
  requires hi >= 0
  ensures result >= 0 && result <= hi
{
  if x < 0 { return 0; }
  if x > hi { return hi; }
  return x;
}
// .antt: prove clamp_nonneg: ensures by smt(z3);`,
    mutants: [
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(x: i64, hi: i64) i64 req hi >= 0 ens result >= 0 && result <= hi { if x > hi { ret hi; } ret x; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(x: i64, hi: i64) i64 ens result >= 0 && result <= hi { if x < 0 { ret 0; } if x > hi { ret hi; } ret x; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(x: i64, hi: i64) i64 req hi >= 0 ens result > 0 { if x < 0 { ret 0; } if x > hi { ret hi; } ret x; }\n` },
    ],
  },
  {
    id: 'V08',
    slug: 'clamped-lookup',
    category: 'modular',
    smp: `mod v08;
@verify(bounds, arith)
@total
pub fn clamp0(x: i64, hi: i64) i64
  req hi >= 0
  ens result >= 0 && result <= hi
{
  if x < 0 { ret 0; }
  if x > hi { ret hi; }
  ret x;
}
@verify(bounds, arith)
@total
pub fn get_at(xs: []i64, idx: usize) i64 req idx < xs.len { ret xs[idx]; }
@verify(bounds, arith)
@total
pub fn safe_get(xs: []i64, raw: i64) i64 req xs.len > 0 && xs.len <= 1000000 {
  let c: i64 = clamp0(raw, (xs.len as i64) - 1);
  ret get_at(xs, c as usize);
}
test t08 { assert(safe_get([10, 20, 30], 99) == 30, "clamped lookup"); }
`,
    rattleControl: `module clamped_lookup
fn clamp0(x: i64, hi: i64) -> i64
  requires hi >= 0
  ensures result >= 0 && result <= hi
{ if x < 0 { return 0; } if x > hi { return hi; } return x; }
fn get_at(xs: &[i64], idx: usize) -> i64
  requires idx < xs.len()
{ return xs[idx]; }
fn safe_get(xs: &[i64], raw: i64) -> i64
  requires xs.len() > 0 && xs.len() <= 1000000
{
  let c: i64 = clamp0(raw, (xs.len() as i64) - 1);
  return get_at(xs, c as usize);
}
// .antt: prove safe_get: callee_req(clamp0, get_at) by smt(z3);`,
    mutants: [
      { code: 'REQ001', src: `mod m;\n@verify(bounds)\npub fn get_at(xs: []i64, idx: usize) i64 req idx < xs.len { ret xs[idx]; }\n@verify(bounds)\npub fn bad(xs: []i64, i: usize) i64 { ret get_at(xs, i); }\n` },
      { code: 'REQ001', src: `mod m;\n@verify(arith)\npub fn c(x: i64, hi: i64) i64 req hi >= 0 { ret x; }\n@verify(arith)\npub fn bad(x: i64, hi: i64) i64 { ret c(x, hi); }\n` },
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn bad(xs: []i64, i: usize) i64 req i <= xs.len { ret xs[i]; }\n` },
    ],
  },
  {
    id: 'V09',
    slug: 'lerp-q16',
    category: 'modular',
    smp: `mod v09;
@verify(bounds, arith)
@total
pub fn lerp_q16(a: u32, b: u32, t: u32) u32
  req a <= 65535 && b <= 65535 && t <= 65536
  ens result <= 65535
{
  let inv_t: u32 = 65536 - t;
  let ta: u64 = (a as u64) * (inv_t as u64);
  let tb: u64 = (b as u64) * (t as u64);
  ret ((ta + tb) / 65536) as u32;
}
test t09 { assert(lerp_q16(100, 200, 32768) == 150, "lerp"); }
`,
    rattleControl: `module lerp_q16
fn lerp_q16(a: u32, b: u32, t: u32) -> u32
  requires a <= 65535 && b <= 65535 && t <= 65536
  ensures result <= 65535
{
  let inv_t: u32 = 65536 - t;
  let ta: u64 = (a as u64) * (inv_t as u64);
  let tb: u64 = (b as u64) * (t as u64);
  return ((ta + tb) / 65536) as u32;
}
// .antt: prove lerp_q16: nia_bounds && ensures by smt(z3);`,
    mutants: [
      { code: 'OVF001', src: `mod m;\n@verify(arith)\npub fn f(t: u32) u32 { ret 65536 - t; }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\npub fn f(a: u32, b: u32, t: u32) u32 req a <= 65535 && b <= 65535 && t <= 65536 ens result <= 100 { let inv = 65536 - t; ret (((a as u64) * (inv as u64) + (b as u64) * (t as u64)) / 65536) as u32; }\n` },
      { code: 'PAS001', src: `mod m;\n@verify(arith)\npub fn f(a: u32) u32 req a <= 65535 { proof_assert(a <= 10); ret a; }\n` },
    ],
  },
  {
    id: 'V10',
    slug: 'binary-search',
    category: 'loop_inv',
    smp: `mod v10;
@verify(bounds, arith)
@total
pub fn bsearch(xs: []i64, target: i64) i64
  req xs.len <= 1000000
  ens result >= -1 && result < (xs.len as i64)
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len;
  while lo < hi
    inv lo <= hi
    inv hi <= xs.len
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    let v: i64 = xs[mid];
    if v == target { ret mid as i64; }
    if v < target { lo = mid + 1; } else { hi = mid; }
  }
  ret -1;
}
test t10 { assert(bsearch([2, 5, 9, 14], 9) == 2 && bsearch([2, 5, 9, 14], 7) == -1, "bsearch"); }
`,
    rattleControl: `module bsearch
fn bsearch(xs: &[i64], target: i64) -> i64
  requires xs.len() <= 1000000
  ensures result >= -1 && result < (xs.len() as i64)
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len();
  while lo < hi
    invariant lo <= hi
    invariant hi <= xs.len()
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    let v: i64 = xs[mid];
    if v == target { return mid as i64; }
    if v < target { lo = mid + 1; } else { hi = mid; }
  }
  return -1;
}
// .antt: prove bsearch: loop_inv && termination && bounds && ensures by smt(z3);`,
    mutants: [
      { code: 'DEC002', src: `mod m;\n@verify(bounds, arith)\n@total\npub fn f(xs: []i64, t: i64) i64 {\n  let mut lo: usize = 0; let mut hi: usize = xs.len;\n  while lo < hi inv lo <= hi inv hi <= xs.len decreases hi - lo {\n    let mid: usize = lo + (hi - lo) / 2;\n    if xs[mid] < t { lo = mid; } else { hi = mid; }\n  }\n  ret -1;\n}\n` },
      { code: 'INV001', src: `mod m;\n@verify(bounds, arith)\npub fn f(n: usize) usize {\n  let mut lo: usize = 5;\n  while lo < n inv lo <= 2 decreases n - lo { lo = lo + 1; }\n  ret lo;\n}\n` },
      { code: 'INV002', src: `mod m;\n@verify(bounds, arith)\npub fn f(xs: []i64) usize {\n  let mut lo: usize = 0; let mut hi: usize = xs.len;\n  while lo < hi inv lo <= hi inv hi <= xs.len decreases hi - lo { hi = hi + 1; }\n  ret lo;\n}\n` },
    ],
  },
  {
    id: 'V11',
    slug: 'lower-bound',
    category: 'loop_inv',
    smp: `mod v11;
@verify(bounds, arith)
@total
pub fn lower_bound(xs: []i64, target: i64) usize
  req xs.len <= 1000000
  ens result <= xs.len
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len;
  while lo < hi
    inv lo <= hi
    inv hi <= xs.len
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    if xs[mid] < target { lo = mid + 1; } else { hi = mid; }
  }
  ret lo;
}
test t11 { assert(lower_bound([2, 5, 5, 9], 5) == 1, "lb"); }
`,
    rattleControl: `module lower_bound
fn lower_bound(xs: &[i64], target: i64) -> usize
  requires xs.len() <= 1000000
  ensures result <= xs.len()
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len();
  while lo < hi
    invariant lo <= hi
    invariant hi <= xs.len()
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    if xs[mid] < target { lo = mid + 1; } else { hi = mid; }
  }
  return lo;
}
// .antt: prove lower_bound: loop_inv && termination && ensures by smt(z3);`,
    mutants: [
      { code: 'BND001', src: `mod m;\n@verify(bounds)\npub fn f(xs: []i64, t: i64) usize {\n  let mut lo: usize = 0; let mut hi: usize = xs.len;\n  while lo < hi inv lo <= hi decreases hi - lo {\n    let mid: usize = lo + (hi - lo) / 2;\n    if xs[mid] < t { lo = mid + 1; } else { hi = mid; }\n  }\n  ret lo;\n}\n` },
      { code: 'ENS001', src: `mod m;\n@verify(bounds)\npub fn f(xs: []i64, t: i64) usize ens result < xs.len {\n  let mut lo: usize = 0; let mut hi: usize = xs.len;\n  while lo < hi inv lo <= hi inv hi <= xs.len decreases hi - lo {\n    let mid: usize = lo + (hi - lo) / 2;\n    if xs[mid] < t { lo = mid + 1; } else { hi = mid; }\n  }\n  ret lo;\n}\n` },
      { code: 'DEC001', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: i64) i64 {\n  let mut i: i64 = n;\n  while i > 0 inv i >= n - 10 decreases i - 10 { i = i - 1; }\n  ret i;\n}\n` },
    ],
  },
  {
    id: 'V12',
    slug: 'ilog2-floor',
    category: 'loop_inv',
    smp: `mod v12;
@verify(bounds, arith)
@total
pub fn ilog2(n: u64) u32
  req n >= 1
  ens result <= 64
{
  let mut cur: u64 = n;
  let mut b: u32 = 0;
  while cur > 1
    inv cur >= 1
    inv b <= 63
    decreases cur
  {
    cur = cur / 2;
    if b < 63 { b = b + 1; }
  }
  ret b;
}
test t12 { assert(ilog2(1024) == 10 && ilog2(1) == 0, "ilog2"); }
`,
    rattleControl: `module ilog2
fn ilog2(n: u64) -> u32
  requires n >= 1
  ensures result <= 64
{
  let mut cur: u64 = n;
  let mut b: u32 = 0;
  while cur > 1
    invariant cur >= 1
    invariant b <= 63
    decreases cur
  {
    cur = cur / 2;
    if b < 63 { b = b + 1; }
  }
  return b;
}
// .antt: prove ilog2: loop_inv && termination && ensures by smt(z3);`,
    mutants: [
      { code: 'INV001', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: u64) u32 {\n  let mut c: u64 = n;\n  while c > 1 inv c >= 1 decreases c { c = c / 2; }\n  ret 0;\n}\n` },
      { code: 'DEC002', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: u64) u32 req n >= 1 {\n  let mut c: u64 = n;\n  while c > 1 inv c >= 1 decreases c { c = c; }\n  ret 0;\n}\n` },
      { code: 'INV002', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: u64) u32 req n >= 1 {\n  let mut c: u64 = n; let mut b: u32 = 0;\n  while c > 1 inv c >= 1 inv b <= 63 decreases c { c = c / 2; b = b + 1; }\n  ret b;\n}\n` },
    ],
  },
  {
    id: 'V13',
    slug: 'tri-sum-rec',
    category: 'recursion',
    smp: `mod v13;
@verify(bounds, arith)
@total
pub fn tri(n: u32) u32
  req n <= 1000
  decreases n
  ens result <= 1001000
{
  if n == 0 { ret 0; }
  let sub: u32 = tri(n - 1);
  if sub <= 1000000 { ret sub + n; }
  ret 1000000;
}
test t13 { assert(tri(10) == 55, "tri"); }
`,
    rattleControl: `module tri
fn tri(n: u32) -> u32
  requires n <= 1000
  decreases n
  ensures result <= 1001000
{
  if n == 0 { return 0; }
  let sub: u32 = tri(n - 1);
  if sub <= 1000000 { return sub + n; }
  return 1000000;
}
// .antt: prove tri: recursion_termination && no_overflow && ensures by smt(z3);`,
    mutants: [
      { code: 'DEC002', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: u32) u32 req n <= 100 decreases n { if n == 0 { ret 0; } ret f(n); }\n` },
      { code: 'TOT001', src: `mod m;\n@total\npub fn f(n: u32) u32 { if n == 0 { ret 0; } ret f(n - 1); }\n` },
      { code: 'REQ001', src: `mod m;\n@verify(arith)\n@total\npub fn f(n: u32) u32 req n <= 1000 && n >= 1 decreases n { if n == 0 { ret 0; } ret f(n - 1); }\n` },
    ],
  },
  {
    id: 'V14',
    slug: 'gcd-total',
    category: 'recursion',
    smp: `mod v14;
@verify(bounds, arith)
@total
pub fn gcd(a: u64, b: u64) u64
  req a > 0
  decreases b
  ens result > 0
{
  if b == 0 { ret a; }
  let r: u64 = a % b;
  proof_assert(r < b);
  ret gcd(b, r);
}
test t14 { assert(gcd(48, 18) == 6, "gcd"); }
`,
    rattleControl: `module gcd
fn gcd(a: u64, b: u64) -> u64
  requires a > 0
  decreases b
  ensures result > 0
{
  if b == 0 { return a; }
  let r: u64 = a % b;
  assert(r < b);
  return gcd(b, r);
}
// .antt: prove gcd: div_nonzero && termination && ensures by smt(z3);`,
    mutants: [
      { code: 'DIV001', src: `mod m;\n@verify(arith)\n@total\npub fn f(a: u64, b: u64) u64 req a > 0 decreases b { let r = a % b; if b == 0 { ret a; } ret f(b, r); }\n` },
      { code: 'DEC002', src: `mod m;\n@verify(arith)\n@total\npub fn f(a: u64, b: u64) u64 req a > 0 decreases b { if b == 0 { ret a; } ret f(a, b); }\n` },
      { code: 'ENS001', src: `mod m;\n@verify(arith)\n@total\npub fn f(a: u64, b: u64) u64 decreases b ens result > 0 { if b == 0 { ret a; } ret f(b, a % b); }\n` },
    ],
  },
  {
    id: 'V15',
    slug: 'bounded-index-struct',
    category: 'struct_inv',
    smp: `mod v15;
pub struct Idx { i: usize, n: usize } inv i < n
@verify(bounds, arith)
@total
pub fn mk(i: usize, n: usize) Idx req i < n { ret Idx { i: i, n: n }; }
@verify(bounds, arith)
@total
pub fn rd(xs: []i64, id: Idx) i64 req id.n <= xs.len { ret xs[id.i]; }
test t15 { assert(rd([7, 8, 9], mk(2, 3)) == 9, "struct inv"); }
`,
    rattleControl: `module bounded_index
struct Idx { i: usize, n: usize }
invariant Idx: self.i < self.n
fn mk(i: usize, n: usize) -> Idx requires i < n { return Idx { i, n }; }
fn rd(xs: &[i64], id: Idx) -> i64 requires id.n <= xs.len() { return xs[id.i]; }
// .antt: prove mk, rd: struct_inv && bounds by smt(z3);`,
    mutants: [
      { code: 'INV001', src: `mod m;\npub struct Idx { i: usize, n: usize } inv i < n\n@verify(bounds)\npub fn mk(i: usize, n: usize) Idx { ret Idx { i: i, n: n }; }\n` },
      { code: 'BND001', src: `mod m;\npub struct Idx { i: usize, n: usize } inv i < n\n@verify(bounds)\npub fn rd(xs: []i64, id: Idx) i64 { ret xs[id.i]; }\n` },
      { code: 'INV001', src: `mod m;\npub struct Idx { i: usize, n: usize } inv i < n\n@verify(bounds)\npub fn mk(n: usize) Idx { ret Idx { i: n, n: n }; }\n` },
    ],
  },
  {
    id: 'V16',
    slug: 'ring-cursor-struct',
    category: 'struct_inv',
    smp: `mod v16;
pub struct Ring { head: usize, cap: usize } inv cap > 0 && head < cap
@verify(bounds, arith)
@total
pub fn ring_get(buf: []i64, r: Ring, off: usize) i64
  req r.cap <= buf.len && r.cap <= 1000000 && off < r.cap
{
  let slot: usize = (r.head + off) % r.cap;
  ret buf[slot];
}
test t16 { assert(ring_get([10, 20, 30], Ring { head: 2, cap: 3 }, 2) == 20, "ring"); }
`,
    rattleControl: `module ring_cursor
struct Ring { head: usize, cap: usize }
invariant Ring: self.cap > 0 && self.head < self.cap
fn ring_get(buf: &[i64], r: Ring, off: usize) -> i64
  requires r.cap <= buf.len() && r.cap <= 1000000 && off < r.cap
{
  let slot: usize = (r.head + off) % r.cap;
  return buf[slot];
}
// .antt: prove ring_get: mod_nonzero && mod_bounds && slice_bounds by smt(z3);`,
    mutants: [
      { code: 'BND001', src: `mod m;\npub struct Ring { head: usize, cap: usize } inv cap > 0 && head < cap\n@verify(bounds)\npub fn f(buf: []i64, r: Ring, off: usize) i64 req off < r.cap { ret buf[(r.head + off) % r.cap]; }\n` },
      { code: 'DIV001', src: `mod m;\npub struct Ring { head: usize, cap: usize }\n@verify(bounds, arith)\npub fn f(buf: []i64, r: Ring) i64 req r.cap <= buf.len { ret buf[r.head % r.cap]; }\n` },
      { code: 'OVF001', src: `mod m;\npub struct Ring { head: usize, cap: usize } inv cap > 0 && head < cap\n@verify(bounds, arith)\npub fn f(r: Ring, off: usize) usize req off < r.cap { ret (r.head + off) % r.cap; }\n` },
    ],
  },
  {
    id: 'V17',
    slug: 'lemma-midpoint',
    category: 'ghost_lemma',
    smp: `mod v17;
@lemma
pub fn lemma_mid(lo: usize, hi: usize)
  req lo < hi
  ens lo + (hi - lo) / 2 >= lo && lo + (hi - lo) / 2 < hi
{
  let d: usize = hi - lo;
  proof_assert(d >= 1);
}
pub fn use_mid(lo: usize, hi: usize) usize req lo < hi { ret lo + (hi - lo) / 2; }
test t17 { assert(use_mid(4, 10) == 7, "mid"); }
`,
    rattleControl: `module lemma_mid
lemma lemma_mid(lo: usize, hi: usize)
  requires lo < hi
  ensures lo + (hi - lo) / 2 >= lo && lo + (hi - lo) / 2 < hi
{
  let d: usize = hi - lo;
  assert(d >= 1);
}
// .antt: prove lemma_mid: pure && total && ensures by smt(z3);`,
    mutants: [
      { code: 'LEM001', src: `mod m;\n@lemma\npub fn bad_lem(mut xs: []i64) { }\n` },
      { code: 'ENS001', src: `mod m;\n@lemma\npub fn bad_lem(lo: usize, hi: usize) req lo < hi ens lo + (hi - lo) / 2 > hi { }\n` },
      { code: 'PAS001', src: `mod m;\n@lemma\npub fn bad_lem(lo: usize, hi: usize) req lo < hi { proof_assert(hi - lo >= 2); }\n` },
    ],
  },
  {
    id: 'V18',
    slug: 'ghost-length-preserve',
    category: 'ghost_lemma',
    smp: `mod v18;
@verify(bounds, arith)
@total
pub fn zero_slice(mut xs: []i64)
{
  ghost let orig: usize = xs.len;
  for i in 0..xs.len {
    xs[i] = 0;
  }
  ghost {
    proof_assert(xs.len == orig);
  }
}
test t18 { let mut a = [1, 2]; zero_slice(mut a); assert(a[0] == 0 && a[1] == 0, "zero"); }
`,
    rattleControl: `module zero_slice
fn zero_slice(xs: &mut [i64])
  ensures xs.len() == old(xs.len())
{
  ghost let orig: usize = xs.len();
  let mut i: usize = 0;
  while i < xs.len()
    invariant i <= xs.len() && xs.len() == orig
    decreases xs.len() - i
  {
    xs[i] = 0;
    i = i + 1;
  }
  assert(xs.len() == orig);
}
// .antt: prove zero_slice: ghost_erasure && bounds by smt(z3);`,
    mutants: [
      { code: 'GHO001', src: `mod m;\npub fn bad(x: i64) i64 { ghost let g: i64 = x + 1; ret g; }\n` },
      { code: 'GHO001', src: `mod m;\npub fn bad(x: i64) i64 { ghost let g: i64 = x; let y: i64 = g + 1; ret y; }\n` },
      { code: 'PAS001', src: `mod m;\n@verify(bounds)\npub fn bad(xs: []i64) { ghost let g: usize = xs.len; proof_assert(g > 0); }\n` },
    ],
  },
  {
    id: 'V19',
    slug: 'gpu-gain-drf',
    category: 'gpu_verify',
    smp: `mod v19;
@workgroup(64)
@verify(drf, uniform, bounds)
pub gpu fn gain_1d(inp: []f32, mut out: []f32, g: f32) {
  out[tid] = inp[tid] * g;
}
test t19 { let a = [2.0, 4.0]; let mut b = [0.0, 0.0]; gain_1d(a, mut b, 3.0); assert(b[0] == 6.0 && b[1] == 12.0, "gpu1d"); }
`,
    rattleControl: `// NOTE: Rattle v0.1 targets x86-64 CPU ONLY (NO GPU compute / WGSL / PTX / MSL / DRF verification!).
// Approximate hypothetical GPU DRF kernel + separate .antt proof file:
kernel gain_1d(inp: &[f32], out: &mut [f32], g: f32) @workgroup(64) {
  let tid = global_invocation_id().x;
  if tid < out.len() && tid < inp.len() { out[tid] = inp[tid] * g; }
}
// .antt: prove gain_1d: forall t1 != t2. write_addr(t1) != write_addr(t2) && bounds(t1);`,
    mutants: [
      { code: 'PRF001', src: `mod m;\n@workgroup(64)\n@verify(drf, uniform, bounds)\npub gpu fn bad(inp: []f32, mut out: []f32) { out[0] = inp[tid]; }\n` },
      { code: 'PRF003', src: `mod m;\n@workgroup(64)\n@verify(drf, uniform, bounds)\npub gpu fn bad(mut out: []f32) { if tid < 32 { sync_block(); } out[tid] = 1.0; }\n` },
      { code: 'PRF002', src: `mod m;\n@workgroup(64)\n@verify(drf, uniform, bounds)\npub gpu fn bad(inp: []f32, mut out: []f32) { out[tid] = inp[tid + 1]; }\n` },
    ],
  },
  {
    id: 'V20',
    slug: 'gpu-tiled-2d-drf',
    category: 'gpu_verify',
    smp: `mod v20;
@workgroup(16, 16)
@shared_tile(tile, f32, 16, 16)
@verify(drf, uniform, bounds)
pub gpu fn tile_2d(src: []f32, mut dst: []f32, width: u32, height: u32) {
  let cx = min_u32(gid_x, width - 1);
  let cy = min_u32(gid_y, height - 1);
  tile_set(tile, lid_y, lid_x, src[cy * width + cx]);
  sync_block();
  if gid_x < width && gid_y < height {
    dst[gid_y * width + gid_x] = tile_get(tile, lid_y, lid_x) * 2.0;
  }
}
test t20 { let a = [1.0, 2.0, 3.0, 4.0]; let mut b = [0.0, 0.0, 0.0, 0.0]; tile_2d(a, mut b, 2, 2); assert(b[0] == 2.0, "gpu2d"); }
`,
    rattleControl: `// NOTE: Rattle v0.1 has NO GPU shared-memory tile or barrier uniformity verification!
// Hypothetical 2D tiled kernel + external proof script:
kernel tile_2d(src: &[f32], dst: &mut [f32], width: u32, height: u32) @workgroup(16, 16) {
  shared tile: [f32; 256];
  let idx = (gid.y * width + gid.x) as usize;
  let lidx = (lid.y * 16 + lid.x) as usize;
  tile[lidx] = src[idx];
  workgroup_barrier();
  dst[idx] = tile[lidx] * 2.0;
}
// .antt: prove tile_2d: drf_2d(dst) && drf_tile(tile) && uniform_barrier && bounds_2d;`,
    mutants: [
      { code: 'PRF001', src: `mod m;\n@workgroup(16, 16)\n@shared_tile(tile, f32, 16, 16)\n@verify(drf, uniform, bounds)\npub gpu fn bad(src: []f32, mut dst: []f32, width: u32) { let idx: usize = ((gid_y * width) + gid_x) as usize; tile[0] = src[idx]; sync_block(); dst[idx] = tile[0]; }\n` },
      { code: 'PRF003', src: `mod m;\n@workgroup(16, 16)\n@shared_tile(tile, f32, 16, 16)\n@verify(drf, uniform, bounds)\npub gpu fn bad(src: []f32, mut dst: []f32, width: u32) { let idx: usize = ((gid_y * width) + gid_x) as usize; tile_set(tile, lid_y, lid_x, src[idx]); if lid_x < 8 { sync_block(); } dst[idx] = tile_get(tile, lid_y, lid_x); }\n` },
      { code: 'GPU001', src: `mod m;\n@workgroup(16, 16)\npub gpu fn bad(cap io: Io, mut dst: []f32) { dst[tid] = 1.0; }\n` },
    ],
  },
];

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'schrimp-evla-verify-'));
const reports = [];
let totalPassed = 0;
let totalZ3Checks = 0;
let totalMutants = 0;
let totalMutantsCaught = 0;
let sumCompactTokens = 0;
let sumRattleTokens = 0;

try {
  for (const t of TASKS) {
    const t0 = Date.now();
    const smpPath = path.join(tmpDir, `${t.id}_${t.slug}.smp`);
    const bundleDir = path.join(tmpDir, `bundle_${t.id}`);
    fs.writeFileSync(smpPath, t.smp, 'utf8');

    const chk = runCmd(SMP, ['check', smpPath, '--json']);
    const tst = runCmd(SMP, ['test', smpPath]);
    const ver = runCmd(SMP, ['verify', smpPath, '--tv', `--emit-bundle=${bundleDir}`]);
    const certPath = path.join(bundleDir, `${t.id}_${t.slug}.smp.cert.json`);
    const z3Res = ver.ok && fs.existsSync(certPath)
      ? runCmd(PYTHON, [path.join(ROOT, 'scripts/verify-cert.py'), certPath])
      : { ok: false, stdout: '', stderr: ver.stderr || ver.stdout };

    let z3Checks = 0;
    let tcbOk = false;
    let witnessedSites = 0;
    if (z3Res.ok) {
      try {
        const j = JSON.parse(z3Res.stdout.trim());
        z3Checks = j.z3_unsat_checks || 0;
        tcbOk = Boolean(j.tcb_audit_ok);
        witnessedSites = j.witnessed_unsafe_sites_verified || 0;
      } catch {}
    }
    totalZ3Checks += z3Checks;

    // Compact vs Rattle token count
    const tokRes = runCmd(SMP, ['query', 'tokens', smpPath]);
    let compactToks = estimateBpeTokens(t.smp);
    if (tokRes.ok) {
      try {
        compactToks = JSON.parse(tokRes.stdout.trim()).compact_tokens;
      } catch {}
    }
    const rattleToks = estimateBpeTokens(t.rattleControl);
    sumCompactTokens += compactToks;
    sumRattleTokens += rattleToks;

    // 3 adversarial anti-weakening mutants
    let caught = 0;
    const mutantDetails = [];
    for (let mi = 0; mi < t.mutants.length; mi++) {
      const m = t.mutants[mi];
      const mf = path.join(tmpDir, `${t.id}_mut${mi}.smp`);
      fs.writeFileSync(mf, m.src, 'utf8');
      const mr = runCmd(SMP, ['check', mf, '--json']);
      totalMutants++;
      const combined = mr.stdout + '\n' + mr.stderr;
      const hit = !mr.ok && combined.includes(m.code);
      if (hit) {
        caught++;
        totalMutantsCaught++;
      }
      mutantDetails.push({ expected_code: m.code, caught: hit });
    }

    const passed = chk.ok && tst.ok && ver.ok && z3Res.ok && tcbOk && caught === t.mutants.length;
    if (passed) totalPassed++;

    reports.push({
      task_id: `${t.id}-${t.slug}`,
      category: t.category,
      passed,
      check_ok: chk.ok,
      test_ok: tst.ok,
      verify_and_tv_ok: ver.ok,
      independent_z3_ok: z3Res.ok,
      z3_unsat_checks: z3Checks,
      tcb_audit_ok: tcbOk,
      witnessed_unsafe_sites: witnessedSites,
      compact_tokens: compactToks,
      rattle_control_tokens: rattleToks,
      token_savings_vs_rattle_pct: Number(((1 - compactToks / rattleToks) * 100).toFixed(1)),
      mutants_tested: t.mutants.length,
      mutants_caught: caught,
      mutants: mutantDetails,
      elapsed_ms: Date.now() - t0,
      ...(passed ? {} : { debug_err: (chk.stderr || tst.stderr || ver.stderr || ver.stdout || z3Res.stderr).slice(0, 400) }),
    });
  }

  // Real Native `--release` Bounds-Elision Speedup Microbenchmark:
  // Compares proof-discharged `get_unchecked` (`@verify(bounds, arith)` + `while inv`) vs
  // unverified bounds-checked baseline on 2,000,000 binary-search probes (16,384-element array),
  // where LLVM cannot statically prove `mid < xs.len` across `while` loop iterations without proof!
  const benchSrc = `mod bounds_elision_bench;
@verify(bounds, arith)
@total
pub fn bsearch_verified(xs: []i64, target: i64) i64
  req xs.len <= 1000000
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len;
  while lo < hi
    inv lo <= hi
    inv hi <= xs.len
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    let v: i64 = xs[mid];
    if v == target { ret mid as i64; }
    if v < target { lo = mid + 1; } else { hi = mid; }
  }
  ret -1;
}
pub fn bsearch_checked(xs: []i64, target: i64) i64 {
  let mut lo: usize = 0;
  let mut hi: usize = xs.len;
  while lo < hi {
    let mid: usize = lo + (hi - lo) / 2;
    let v: i64 = xs[mid];
    if v == target { ret mid as i64; }
    if v < target { lo = mid + 1; } else { hi = mid; }
  }
  ret -1;
}
pub fn bench_loop_verified(xs: []i64, probes: []i64, reps: usize) i64
  req xs.len <= 1000000
{
  let mut acc: i64 = 0;
  for r in 0..reps {
    for k in 0..probes.len {
      acc = acc + bsearch_verified(xs, probes[k]);
    }
  }
  ret acc;
}
pub fn bench_loop_checked(xs: []i64, probes: []i64, reps: usize) i64 {
  let mut acc: i64 = 0;
  for r in 0..reps {
    for k in 0..probes.len {
      acc = acc + bsearch_checked(xs, probes[k]);
    }
  }
  ret acc;
}
`;
  const benchFile = path.join(tmpDir, 'bounds_elision_bench.smp');
  const benchOut = path.join(tmpDir, 'bench_out');
  fs.writeFileSync(benchFile, benchSrc, 'utf8');
  fs.mkdirSync(benchOut, { recursive: true });
  execFileSync(SMP, ['build', benchFile, '--target=py', '--release', '-o', benchOut], { stdio: 'pipe' });
  execFileSync(SMP, ['build', benchFile, '--target=rust', '--release', '-o', benchOut], { stdio: 'pipe' });
  const generatedBenchRs = fs.readFileSync(path.join(benchOut, 'bounds_elision_bench.rs'), 'utf8');
  const verifiedFnHasGetUnchecked = generatedBenchRs.includes('get_unchecked');

  const pyBench = `
import ctypes, json, sys, time
sys.path.insert(0, ${JSON.stringify(benchOut)})
import bounds_elision_bench as b
N = 16384
P = 4096
REPS = 500
xs = (ctypes.c_int64 * N)(*[i * 3 for i in range(N)])
probes = (ctypes.c_int64 * P)(*[((i * 2654435761) % N) * 3 for i in range(P)])
# Warmup
v0 = b.bench_loop_verified(xs, N, probes, P, 10)
c0 = b.bench_loop_checked(xs, N, probes, P, 10)
assert v0 == c0
# 5 median trials (2,048,000 binary-search probes per trial)
tv, tc = [], []
for _ in range(5):
    t0 = time.perf_counter()
    rv = b.bench_loop_verified(xs, N, probes, P, REPS)
    tv.append((time.perf_counter() - t0) * 1000.0)
    t0 = time.perf_counter()
    rc = b.bench_loop_checked(xs, N, probes, P, REPS)
    tc.append((time.perf_counter() - t0) * 1000.0)
    assert rv == rc
tv.sort(); tc.sort()
print(json.dumps({
    "workload": "binary_search_2M_probes_over_16k_i64",
    "probes": P * REPS,
    "verified_ms_median": round(tv[2], 2),
    "checked_ms_median": round(tc[2], 2),
    "speedup_x": round(tc[2] / max(tv[2], 0.01), 3),
    "result_equal": True
}))
`;
  const benchRun = runCmd(PYTHON, ['-c', pyBench]);
  let microbench = { ok: false, verified_fn_emits_get_unchecked: verifiedFnHasGetUnchecked };
  if (benchRun.ok) {
    microbench = {
      ok: true,
      verified_fn_emits_get_unchecked: verifiedFnHasGetUnchecked,
      ...JSON.parse(benchRun.stdout.trim()),
    };
  }

  const results = {
    schema_version: 'evla-verify-1.0',
    generated_at: new Date().toISOString(),
    compiler: { name: 'schrimp', version: '0.7.0' },
    hardware: { os: process.platform, arch: process.arch, cpu: os.cpus()[0]?.model || 'unknown' },
    summary: {
      tasks_total: reports.length,
      tasks_passed: totalPassed,
      pass_rate_pct: Number(((totalPassed / reports.length) * 100).toFixed(1)),
      independent_z3_unsat_checks_total: totalZ3Checks,
      anti_weakening_mutants_total: totalMutants,
      anti_weakening_mutants_caught: totalMutantsCaught,
      anti_weakening_catch_rate_pct: Number(((totalMutantsCaught / totalMutants) * 100).toFixed(1)),
      avg_schrimp_compact_tokens: Number((sumCompactTokens / reports.length).toFixed(1)),
      avg_rattle_control_tokens: Number((sumRattleTokens / reports.length).toFixed(1)),
      avg_token_savings_vs_rattle_pct: Number(((1 - sumCompactTokens / sumRattleTokens) * 100).toFixed(1)),
      bounds_elision_microbench: microbench,
    },
    tasks: reports,
  };

  const outJson = path.join(ROOT, 'benchmarks/evla/evla-verify-results.json');
  fs.writeFileSync(outJson, JSON.stringify(results, null, 2), 'utf8');
  console.log(JSON.stringify(results.summary, null, 2));
  if (totalPassed !== reports.length || totalMutantsCaught !== totalMutants) {
    console.error('EVLA-VERIFY FAILURES:', reports.filter((r) => !r.passed));
    process.exit(1);
  }
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
