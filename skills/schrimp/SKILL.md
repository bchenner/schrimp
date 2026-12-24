---
name: schrimp
description: Author, verify, fix, test, and compile Schrimp (.smp) CPU, Wasm, and polyglot systems code with zero-lifetime MVS, embedded QF_UFLIA SMT proofs, capability security, DST, and proof-carrying bundles.
---

# Skill: Schrimp (`.smp`) Core Systems & Formal Verification Loop (v0.7)

Load this skill whenever writing or modifying `.smp` code, `Schrimp.toml`, or `Schrimp.lock`.

## 1. Fast Agent Edit-Verify Loop
Run commands in this exact order — never guess fixes when the compiler gives structured JSON + exact counterexamples:

```bash
smp check <file.smp> --json                        # ~1-3 ms type, cap & embedded SMT check
smp fix <file.smp> --apply-safe --json             # Deterministic zero-LLM repair (OWN003, DEP001)
smp query goals <file.smp> [--fn=f] [--solver=both]# Per-obligation SMT status + concrete counterexamples
smp test <file.smp>                                # Native test runner + inline inspect() snapshots
smp test <file.smp> --dst --seed=42 --runs=5       # Seeded DST swarm + SmpDebugAllocator DST002
smp verify <file.smp> --tv --emit-bundle=out/cert  # Parallel SMT + Mid-IR TV + PCC bundle + TCB001
python scripts/verify-cert.py out/cert/<mod>.smp.cert.json # Independent zero-Schrimp Z3 + TCB audit
```

## 2. Diagnostic Playbook (Exact Fixes)
| Code | Meaning | Exact Fix |
| :--- | :--- | :--- |
| `SYN001–004` | Cannot be read; one error for each function | See the label. From other languages: `ret` not `return`, `cont` not `continue`, `Vec[f32]` not `Vec<f32>`, `xs: []f32` / `mut xs: []f32` not `&[f32]` / `&mut`, `f(mut v)` not `f(&mut v)`, `[1, 2]` not `vec![1, 2]`, `req` before the `{` |
| `NAM001–006` | Undefined variable / function / method / field / type / enum variant | Use the suggested name, declare it, or import it with `use mod::{name};` |
| `NAM007` | A name that is a word of Rust (`box`, `ref`, `type`, `final`, `loop`, ...) | Use another name |
| `NAM008` | A parameter or local with the name of a constant | Use another name |
| `NAM009` | Two functions, constants, types, fields, variants or parameters with one name, also an own item and an imported one | Rename one of them |
| `IMP004` | `use shared;`, `use shared::twice;` or `shared::twice(x)` | List the name, `use shared::{twice};`, and use it alone: `twice(x)` |
| `IMP002–003` | An imported name that the file does not have, or has without `pub` | Use one of the names the hint lists, or mark the item `pub` in its file |
| `TYP001–005`, `TYP007` | Type mismatch / bad operand / argument count / non-`bool` condition / missing return value / missing struct field | Numbers never convert by themselves: write `x as u32`, `2.0` for a float; wrap options in `some(..)`; end a value nobody uses with `;` |
| `TYP006` | Literal does not fit its type | Use a wider type, or `u32::MAX` for the largest value |
| `TYP008` | A `match` without an arm for some value | Add the arm it names, or `_ => ..` |
| `TYP009` | Nothing tells the type: `let v = vec_new();` that nobody fills, `None` alone, a closure nobody calls | Write it: `let v: Vec[u32] = vec_new();` |
| `TYP010` | Array length that is unknown, negative or above 256 KiB, or a literal index past the end | The length is a number or a `const` made of whole numbers; use `Vec[T]` for a length known at run time |
| `TYP011` | A struct or enum that contains itself | Put it in a `Vec`, or keep an `Id[T]` |
| `TYP012` | A type parameter of a struct or enum that no field uses | Remove it, or use it in a field |
| `TYP013` | A type that cannot do what is asked: a float as map key or in `sort`, `<` or `sort` on structs, a call of `fn f[T: Ord]` with a struct | `sort_f64` for a `Vec[f64]`; an integer or `str` as the key; in a generic function add the bound: `[T: Ord]` for `<`, `Eq` for `==`, `Num` for `+ - * / %`, `Clone` for `copy(x)`, `Debug` for `println` |
| `TYP014` | `break` or `cont` with no loop around it, also in a closure that is called in a loop | `ret` leaves a function or a closure |
| `OWN001` | Mut aliasing (`noalias`) | Two fields can go into one call (`f(mut p.all, p.one)`), a struct and its field, two elements or two parts of one list cannot: pass one `mut` owner |
| `OWN002` | Use after `move` | Pass by read borrow or explicitly `copy(x)` if heap copy is intended |
| `OWN003` | Mutating immutable binding | Run `smp fix --apply-safe` or mark `mut`; for a name in a `match` arm or a closure parameter write `let mut own = x;` first |
| `OWN007` | A value taken out of something that is only borrowed (`ret s`, `let w = all[0]`, `S { v: param }`) | `copy(x)`, or declare the parameter `move x` |
| `OWN008` | A place changes, moves or is lent as `mut` while a slice of it is used later | Use the slice before that, or keep `copy(xs[a..b])`. An element borrows all of its `Vec`: for `f(mut ps[i].all, ps[i].one)` give the `Vec` to a function with `mut ps: []P` |
| `OWN009` | A slice of a local that is returned or leaves its block, or of a value without a name | Return `Vec[T]`; give the value a name first |
| `OWN004` | A slice, view, capability or running job stored in a struct or enum | Store owned `Vec[T]` or generational `Id[T]` inside `Arena[T]`/`DenseArena[T]` |
| `OWN006` | A returned slice that not exactly one parameter can own | Return `Vec[T]`; call a `comptime fn` that makes a table in a `const` or `comptime` block |
| `CMP001` | Code that cannot run in the compiler (I/O, `sin`/`pow`/`exp`, a function that is not `comptime fn`) | Mark the callee `comptime fn`, or write the values out |
| `CMP005` | Overflow, division by zero, bad index or shift in compile-time code | The same code would trap at run time: use a wider type or `wrapping_mul` |
| `CMP006` | A constant that owns memory (`Vec`, a struct with a `str`) | A table is a slice: `const T: []f32 = [1.0, 2.0];`, or `= make_table();` with a `comptime fn` |
| `OWN005` | `@copy` type with a field that cannot copy (`Vec`, `str`, a struct without `@copy`) | Drop `@copy` and use `copy(x)`, or mark the inner struct `@copy` |
| `LIN001–004` | `@linear` leak / branch / `?` | Call `consume(move x)` on every exit path before returning or using `?` |
| `CAP001–003` | Ambient I/O or manifest cap ceiling | Pass explicit `cap io: Io` / `cap c: Clock` / `cap r: Rng` within `Schrimp.toml` |
| `SPEC001–006` | `sealed spec` mismatch | Fix implementation to match `sealed spec` — NEVER edit the sealed spec |
| `BND001` | Unproved array/slice index under `@verify(bounds)` | Add `req idx < xs.len`, `while inv hi <= xs.len`, `for i in 0..xs.len`, or `if idx < xs.len` |
| `OVF001` | Possible integer overflow/underflow (`@verify(arith)`) | Use `lo + (hi - lo) / 2` instead of `(lo + hi) / 2`, or bound inputs via `req` |
| `DIV001` | Possible division/modulo by zero | Prove `den > 0` via `req`, `inv`, or `if den == 0` guard |
| `REQ001` | Callee precondition not discharged | Establish callee `req` from caller `req`, `ens` of prior calls, or guard |
| `ENS001` | Postcondition (`ens`) not satisfied on a return path | Strengthen branch/loop invariant or fix return value (`result`, `old(x)`) |
| `INV001–002` | Loop or `struct inv` fails at entry/construction or step | Initialize loop/struct state to satisfy `inv` and preserve it across every branch |
| `DEC001–002` | `decreases` measure negative or non-decreasing | Supply strictly decreasing non-negative `decreases` (`hi - lo`, `b`, etc.) |
| `PAS001` | `proof_assert(cond)` unproved | Add missing `inv`/`req` or intermediate `proof_assert` lemma step |
| `VAC001` | Contradictory (vacuous) `req` precondition | Fix impossible `req` conjunction (e.g. `n > 10 && n < 5`) |
| `GHO001` | `ghost` value leaked into runtime expression | Keep `ghost` bindings strictly inside `ghost { ... }`, `proof_assert`, or contracts |
| `LEM001` | `@lemma` mutates state, uses `cap`, or is non-total | Make `@lemma` pure, read-only, and `@total` (erased at runtime) |
| `TOT001` | Non-total construct under `@total` | Supply `while ... decreases ...` or recursive `decreases ...` (or bounded `for`) |
| `TV001` / `TCB001` | Mid-IR optimization refinement or unwitnessed `unsafe` | Compiler-enforced soundness gate; never bypass witness tags |
| `SIMD001` | A lane of `swizzle`/`shuffle` is not a literal, not a lane, or the count is wrong | Write one integer literal below the lane count (twice that for `shuffle`) per lane |
| `CPU001–002` | `@target` with another word than `avx2`; on a `gpu fn`, a `declare fn` or something that is no `fn` | `@target(avx2)` on the `fn` with the body |
| `DST002` | Heap allocation leaked in `--dst` | Ensure every allocation drops cleanly before test exit |

### Integer overflow
`+ - *` and unary `-` on integers trap when the result does not fit, in debug, `--release` and `rust-module` alike. Write what you mean:
- **Hashes, checksums, random numbers:** `h.wrapping_mul(16777619)`, `.wrapping_add`, `.wrapping_sub`.
- **Pixels and samples that must clamp:** `.saturating_add`, `.saturating_sub`. An index or a value into a range: `xs[clamp_i32(i + k, 0, last) as usize]`, `min_usize(i, xs.len - 1)`, for every integer type.
- **Fast integer loops:** widen before you compute. `s += (a[i] as i64) * (b[i] as i64)` on `[]i16` needs no check in the loop and vectorizes. Arithmetic on full-range values (`s += xs[i]` on `[]i64`, `out[i] = a[i] * 3 + k` on `[]u32`) is checked once per block of 512 iterations and takes 1.4 to 2 times as long as wrapping. To keep it that fast, leave out of the loop: an index that comes from the data, an inner loop, `break`, `ret`, `?`, and a number carried to the next iteration (`h = h * 31 + x`). With any of those every operation is checked, which takes up to 9 times as long. Then use a wrapping method, or prove it with `@verify(bounds, arith)`.

## 3. Writing Verified Zero-Overhead Functions (`@verify(bounds, arith)` & `@total`)
Schrimp's zero-lifetime MVS (`noalias`) eliminates prophecy variables and heap framing clauses, letting the embedded `QF_UFLIA` + Interval + McCormick SMT solver verify loops, recursion, struct invariants, and modular contracts in milliseconds:

```rust
pub struct BoundedIndex { idx: usize, limit: usize } inv idx < limit

@verify(bounds, arith)
@total
pub fn binary_search(xs: []i64, target: i64) i64
  req xs.len <= 1000000000
  ens valid: result >= -1 && result < (xs.len as i64)
{
  let mut lo: usize = 0;
  let mut hi: usize = xs.len;
  while lo < hi
    inv lo_le_hi: lo <= hi
    inv hi_le_len: hi <= xs.len
    decreases hi - lo
  {
    let mid: usize = lo + (hi - lo) / 2;
    proof_assert(mid < xs.len);
    let v: i64 = xs[mid]; // Proved -> witness-gated get_unchecked in --release!
    if v == target { ret mid as i64; }
    if v < target { lo = mid + 1; } else { hi = mid; }
  }
  ret -1;
}
```

What the verifier takes into account, so that you write the right guard the first time:
- `as` to a narrower or differently signed type may change the value. `if (big as u8) < 4 { xs[big] }` proves nothing about `big`: guard the value you index with.
- `usize` may have 32 bits (wasm32). `n as usize` keeps a `u64` or `i64` only when it is known to be below 2^32.
- `hist[i] += 1` and `p.count += 1` can overflow like `x += 1`. Guard with `if hist[i] < 4294967295`, or use `.wrapping_add` / `.saturating_add`.
- Of the variables a loop writes, only its `inv` is known after it, plus the negated condition, or what held at the `break`. The result of a closure or of a call without `ens` is unknown.
- A `req` protects only the proof of the callee. A caller without `@verify` is stopped at the entry when it breaks it.

- **Read-Trace Proof Cache v2 (`.schrimp-cache/v2/proofs/`):** Tracks every transitive callee `sig_sha256`, `struct inv`, `const`, and solver fingerprint. Only `smp verify` reads it; `smp check` and `smp build` prove anew. Positions are not part of the key: after a change of layout a cached report may name old lines.
- **Zero-Trust Proof-Carrying Bundles (`.smp.cert.json`):** `smp verify --tv --emit-bundle=out/cert` exports non-vacuous `.smt2`, zero-Mathlib Lean 4 (`Int` + `omega`), Mid-IR TV `.smt2`, witnessed `--release` Rust, and a SHA-256 chain verifiable by zero-Schrimp `scripts/verify-cert.py`.

## 4. Arrays, Bits & SIMD (full list: `SPEC.md` section 2)
- A few values of one type: `let mut m: [f32; 12] = [0.0; 12];`, `fn length(v: [f32; 3]) f32`, `struct Box { low: [f32; 3], high: [f32; 3] }`, `Vec[[u32; 3]]`. The length is a number or a constant. Arrays copy, fit every `[]T` parameter, and need no allocation.
- `let t: Vec[u32] = vec_filled(0, 16);` with a constant length is as good inside a function, as long as nothing changes its length or takes it whole.
- Shift with `x << k` and `x >> k` (any integer type; `>>` copies the sign of a signed `x`; `h ^= h << 13;` works too). A `k` not below the width traps in every build.
- Methods of every integer: `rotate_left rotate_right leading_zeros trailing_zeros count_ones swap_bytes wrapping_add wrapping_sub wrapping_mul wrapping_neg saturating_add saturating_sub`. Floats: `x.to_bits()`, `f32::from_bits(u)`. Give the receiver a type: `let mut h: u32 = 5;`.
- Vectors `F32x4 F64x2 I32x4 U32x4 I16x8 U8x16`: real SIMD128/SSE2/NEON instructions, the same bits on every target, no `unsafe`. Write the loop over whole vectors, then a scalar loop for the rest:

```rust
pub fn peak(xs: []f32) f32 {
  let mut top = F32x4::splat(0.0);
  let mut i: usize = 0;
  while i + 4 <= xs.len {
    top = F32x4::load(xs, i).abs().max(top); // a NaN sample gives the second operand: it is skipped
    i += 4;
  }
  let mut best = top.hmax();
  while i < xs.len {
    best = max_f32(abs_f32(xs[i]), best);
    i += 1;
  }
  ret best;
}
```

- Float vectors have `+ - * / -v` and `+=`, also with a number of the lane type: `v * 0.5 + w`. Integer vectors and masks have `& | ^ !` and shifts; their `add sub mul` wrap around and are methods. The same `+ - * /` work on `Vec2 Vec3 Vec4`. Vectors can be constants: `const UP: Vec3 = vec3(0.0, 1.0, 0.0);`.
- Do not write a Taylor series: `F32x4` and `F64x2` have `sin cos tan sin_cos exp exp2 ln log2`, `F32x4` also `pow(y) atan2(x) asin acos`, with the same bits on every target and errors in `SPEC.md` (*Math on Vectors*). `let t = v.sin_cos();` has `t.sin` and `t.cos`. The scalar `sin_f32(x)`, `exp_f64(x)` .. are those of the system, and the last bits differ between systems.
- A table: `F32x4::gather(xs, at)` with `at` a `U32x4` or `I32x4`. Keep some lanes: `v.pack(m).store(mut out, n); n += m.count() as usize;`. A sound that fades out: `y = (y * k).flush();`, also on a scalar.
- `v.store(mut out, i)` needs the `mut`. Compare gives a mask: `v.lt(w).select(a, b)`. Lanes of `swizzle(2, 1, 0, 3)` are literals.
- Use `a * b + c`; `fma` rounds once on every target and is slow software without FMA hardware.
- `@target(avx2) pub fn blur(..)` also builds the body with AVX2 and takes that build where the CPU has it (native targets; nothing happens on wasm and ARM). Same bits, same traps. Write it on functions with a loop over a thousand and more `u8`, `i32` or `f32` that LLVM can vectorize, not on small functions called in a loop. Numbers: `SPEC.md`, *AVX2 Where the CPU Has It*.
- A plain loop over slices with no branch and no `f32` sum is often vectorized by LLVM already: measure with `node scripts/bench-simd.mjs` before you write it by hand.

## 5. Several Files
```schrimp
// shared.smp
pub struct Rng3 { state: u32 }
pub fn next(mut r: Rng3) u32 { r.state = mix(r.state); ret r.state; }
fn mix(x: u32) u32 { ret x.wrapping_mul(31) ^ 7; } // private: no other file sees it

// kernel.smp, in the same folder (`use lib::shared::{..}` for lib/shared.smp)
use shared::{Rng3, next};
fn mix(a: f32, b: f32) f32 { ret a * 0.5 + b; } // no clash
pub fn dice(seed: u32) u32 { let mut r = Rng3 { state: seed }; ret next(mut r); }
```

- Check, build and test the kernel file; the imported file comes along. Its own `test` blocks need `smp test shared.smp`.
- A build exports the `pub fn`s of the kernel file only, so many kernels with `--target=rust-module --extern-c` can share one file in one crate.
- A diagnostic names the file it is about: edit that one. `smp fix` changes only the file you give it.

## 6. Multi-Target Build Cheat Sheet
- Native executable: `smp build app.smp --target=native --release -o out`
- Browser/Node Wasm (`+simd128`): `smp build mod.smp --target=wasm --release -o out`
- Rust module for another crate (safe functions over slices, no allocator, no `main`): `smp build mod.smp --target=rust-module [--extern-c] -o src`, then `mod mod_name;`
- Python zero-dep native DLL/dylib/so: `smp build mod.smp --target=py --release --native-cpu -o out`
- C/C++ library with a header (`libmod.*` and `mod.h`): `smp build mod.smp --target=cdylib --release -o out`
- Zero-copy PyTorch/NumPy DLPack wheel: `smp build mod.smp --target=wheel --release -o out`
- What a `pub fn` can take and return in all of these: numbers, `bool`, `[T; N]`, `Vec2 Vec3 Vec4`, and non-generic `pub struct`s of them, also nested; slices of numbers or `bool` as parameters only. Return a struct instead of writing into a `mut out: []f32` of 3 elements. `Vec`, `str`, enums, `T?` and SIMD vectors do not cross; the build names each function it leaves out and says what to write instead.
  - JavaScript: `m.hit({ x: 0, y: 1, z: 0 }, ptr, len)` returns `{ at: { x, y, z }, id: 7, inside: true }`; an array of numbers returns as a typed array. Slices stay pointer and length.
  - Python: a struct is a class with the fields (`Hit(at=(0, 1, 0), id=7)`); a dict or tuple is fine as an argument, except for `mut`.
  - C, or `extern "C"` from Rust: `hit(&ret, &p, xs, len)`. A small result is a pointer in front. Null, misaligned and overlapping pointers trap.
- `--target=llvm|mlir` is unfinished and its output is wrong for most programs; it needs `--experimental`. Do not use it.
- C99 header FFI import: `smp import-c header.h --json`
- Reproducible lockfile: `smp lock app.smp` then `smp check app.smp --locked --json`
