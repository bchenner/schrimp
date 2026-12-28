---
name: schrimp
description: Author, verify, fix, test, and compile Schrimp (.smp) CPU, Wasm, and polyglot systems code with zero-lifetime MVS, embedded QF_UFLIA SMT proofs, capability security, DST, and proof-carrying bundles.
---

# Skill: Schrimp (`.smp`) Core Systems & Formal Verification Loop (v0.8)

Load this skill whenever writing or modifying `.smp` code, `Schrimp.toml`, or `Schrimp.lock`.

## 1. Fast Agent Edit-Verify Loop
Run commands in this exact order — never guess fixes when the compiler gives structured JSON + exact counterexamples:

```bash
smp check <file.smp> --json                        # ~1-3 ms type, cap & embedded SMT check
smp fix <file.smp> --apply-safe --json             # Deterministic zero-LLM repair (OWN003, DEP001)
smp query goals <file.smp> [--fn=f] [--solver=both]# Per-obligation SMT status + concrete counterexamples
smp query methods                                  # Every method with its signature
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
| `NAM003` on a method of Rust | Only the methods in section 5 exist | The hint says what to write: `extend_from_slice(ys)` for `extend(ys)`, no `.copied()`, `.as_ref()` or `.into_iter()` |
| `NAM007` | A name that is a word of Rust (`box`, `ref`, `type`, `final`, `loop`, ...) | Use another name |
| `NAM008` | A parameter or local with the name of a constant | Use another name |
| `NAM009` | Two functions, constants, types, fields, variants, parameters or tests with one name, also an own item and an imported one | Rename one of them |
| `NAM010` | Alternatives with different names: `Circle(r) \| Dot` | The same name in each, `Circle(r) \| Square(r)`, or `_` in all and no name |
| `IMP004` | `use shared;`, `use shared::twice;` or `shared::twice(x)` | List the name, `use shared::{twice};`, and use it alone: `twice(x)` |
| `IMP002–003` | An imported name that the file does not have, or has without `pub` | Use one of the names the hint lists, or mark the item `pub` in its file |
| `MOD003` | Local `std/` or `std.smp` ignored for `use std::...` | `std::` always means the compiler's bundled library; rename your local `std` folder/file if you meant to import it |
| `EMB001–006` | Invalid `embed_bytes`/`embed_text` path, escape (`/`/drive, `..`, symlink/junction outside folder), missing file/dir, or non-UTF-8 text | Use a written literal relative path with `/` inside the `.smp` file's folder; use `embed_bytes` for binary data |
| `TYP001–005`, `TYP007` | Type mismatch / bad operand / argument count / non-`bool` condition / missing return value / missing struct field | Numbers never convert by themselves: write `x as u32`, `2.0` for a float; wrap options in `some(..)`; end a value nobody uses with `;` |
| `TYP006` | Literal does not fit its type | Use a wider type, or `u32::MAX` for the largest value |
| `TYP008` | A `match` without an arm for some value | Add the arm it names, or `_ => ..`. An arm with a condition does not count |
| `TYP018` | An arm or alternative that can never run, or an empty range | Put it before the arm that takes its values, or remove it. `Dot => ..` is a new name and takes everything: `Shape::Dot => ..` |
| `TYP009` | Nothing tells the type: `let v = vec_new();` that nobody fills, `None` alone, a closure nobody calls | Write it: `let v: Vec[u32] = vec_new();` |
| `TYP010` | Array length that is unknown, negative or above 256 KiB, or a literal index past the end | The length is a number or a `const` made of whole numbers; use `Vec[T]` for a length known at run time |
| `TYP011` | A struct or enum that contains itself | Put it in a `Vec`, or keep an `Id[T]` |
| `TYP012` | A type parameter of a struct or enum that no field uses | Remove it, or use it in a field |
| `TYP013` | A type that cannot do what is asked: a float as map key or in `sort`, `<` or `sort` on structs, a call of `fn f[T: Ord]` with a struct | `sort_f64` for a `Vec[f64]`; an integer or `str` as the key; in a generic function add the bound: `[T: Sort]` for `DetMap` keys / `sort()`, `[T: Hash]` for `FastDetMap` keys, `Ord` for `<`, `Eq` for `==`, `Num` for `+ - * / %`, `Clone` for `copy(x)`, `Debug` for `println` |
| `TYP014` | `break` or `cont` with no loop around it, also in a closure that is called in a loop | `ret` leaves a function or a closure |
| `TYP015` | An iterator in a variable, a result or a `for` | End the chain: `collect()` makes a `Vec`. `for x in xs`, not `for x in xs.iter()` |
| `TYP016` | A change that no variable keeps: `f(x) = 1`, `xs.len = 0`, `xs[a..b] = ys`, `f(mut v.xy)` | `let mut v = ..;` first; `xs.truncate(n)`; `xs[a..b].copy_from_slice(ys)`; `let mut p = v.xy; f(mut p); v.xy = p;` |
| `LEX006` | `'a'`, or a byte literal that is not one byte | `b'a'` is a `u8`, `"a"` a text; there is no type for one character |
| `TYP002` on `s[i]` | A text has no element `i` | `s.as_bytes()[i]` is a byte, `s[i..i + 1]` a text of one byte |
| `TYP002` on `?` | The function has no room for the `None` or the error | Result `U?` or `U!E` with the same `E`; or `x.ok_or(e)?`, `x.ok()?`, `x.map_err(\|e\| ..)?` |
| `OWN001` | Mut aliasing (`noalias`) | Two fields can go into one call (`f(mut p.all, p.one)`), a struct and its field, two elements or two parts of one list cannot: pass one `mut` owner |
| `OWN002` | Use after `move` | Pass by read borrow or explicitly `copy(x)` if heap copy is intended |
| `OWN003` | Mutating immutable binding | Run `smp fix --apply-safe` or mark `mut`; for a name in a `match` arm or a closure parameter write `let mut own = x;` first |
| `OWN007` | A value taken out of something that is only borrowed (`ret s`, `let w = all[0]`, `ret m[k]`, `S { v: param }`, `v.push(s)` in `for s in names` over text) | `copy(x)`, or declare the parameter `move x`. `for x in xs` over `str`, lists or structs only looks at the elements; `for x in move xs` takes them out of a `Vec` that is yours. `let Some(x) = p.field else { .. };` borrows in place if `x` is only read afterwards. A struct with only numbers, vectors and arrays of them: mark it `@copy struct Span { .. }`, then `let row = rows[y];` works |
| `OWN008` | A place changes, moves or is lent as `mut` while a slice of it is used later or a loop goes over it | Use the slice before that, or keep `copy(xs[a..b])`. Change the list after the loop, or go over `copy(v)`. An element borrows all of its `Vec` or map: for `f(mut ps[i].all, ps[i].one)` give the `Vec` to a function with `mut ps: []P` |
| `OWN009` | A slice of a local that is returned or leaves its block, or of a value without a name; a `spawn` that uses what is only borrowed | Return `Vec[T]`; give the value a name first; `let own = copy(x);` before the `spawn` |
| `OWN004` | A slice, view, capability or running job stored in a struct or enum | Store owned `Vec[T]` or generational `Id[T]` inside `Arena[T]`/`DenseArena[T]` |
| `OWN006` | A returned slice that not exactly one parameter can own | Return `Vec[T]`; call a `comptime fn` that makes a table in a `const` or `comptime` block |
| `CMP001` | Code that cannot run in the compiler (I/O, `sin`/`pow`/`exp`, a function that is not `comptime fn`) | Mark the callee `comptime fn`, or write the values out |
| `CMP005` | Overflow, division by zero, bad index or shift in compile-time code | The same code would trap at run time: use a wider type or `wrapping_mul` |
| `CMP006` | A constant that owns memory (`Vec`, a struct with a `str`) | A table is a slice or array: `const T: []f32 = [1.0, 2.0];`, `const NAMES: []str = ["a", "b"];`, or `= make_table();` with a `comptime fn`; `const` also works inside functions |
| `JSN001–002` | Bad `@json("...")` attribute syntax/placement or duplicate JSON wire names on fields/variants | Write `@json("wire-name")` with one quoted string on a struct field or enum variant, with a distinct JSON name per member |
| `OWN005` | `@copy` type with a field that cannot copy (`Vec`, `str`, a struct without `@copy`) | Drop `@copy` and use `copy(x)`, or mark the inner struct `@copy` |
| `LIN001–004` | `@linear` leak / branch / `?` | Call `consume(move x)` on every exit path before returning or using `?` |
| `CAP001–003` | Ambient I/O or manifest cap ceiling | Pass explicit `cap io: Io` / `cap c: Clock` / `cap r: Rng` within `Schrimp.toml` |
| `CAP004` | A capability that nobody gave: `let f = Fs;`, `dst_fs()` outside of a `test`, a parameter `fs: Fs` without `cap`, a path into Rust's library (`std::fs::read`) | Take it as a parameter, `cap fs: Fs`, all the way down from `main` |
| `CAP005` | A `main` that takes something else than capabilities, or gives something else than an exit code | `fn main(cap io: Io, ..)` with nothing, `i32`, `void!str` or `i32!str` as result; arguments are in `io.args()` |
| `TYP017` | A call that gives a `T!E` and stands alone: its error would be lost | `f()?;`, a `match`, or `let _ = f();` if it does not matter |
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
| `LAN001–004` | `@lanes` before a loop without a float sum; a sum that the loop reads or sets; a loop that ends early; `@lanes` on a function or in a `@diff` function | Add with `+=` or `-=` to a variable from before the loop and read it after the loop; `cont` instead of `break` |
| `CPU001–002` | `@target` with another word than `avx2`; on a `gpu fn`, a `declare fn` or something that is no `fn` | `@target(avx2)` on the `fn` with the body |
| `DST002` | Heap allocation leaked in `--dst` | Ensure every allocation drops cleanly before test exit |

### Integer overflow
`+ - *` and unary `-` on integers trap when the result does not fit, in debug, `--release` and `rust-module` alike. Write what you mean:
- **Hashes, checksums, random numbers:** `h.wrapping_mul(16777619)`, `.wrapping_add`, `.wrapping_sub`.
- **Pixels and samples that must clamp:** `.saturating_add`, `.saturating_sub`. An index or a value into a range: `xs[clamp_i32(i + k, 0, last) as usize]`, `min_usize(i, xs.len - 1)`, for every integer type.
- **Fast integer loops:** widen before you compute. `s += (a[i] as i64) * (b[i] as i64)` on `[]i16` needs no check in the loop and vectorizes. Give a total or a count the wide type it needs (`u64`, `usize`): over bytes, 16-bit and 32-bit numbers release code adds up in narrow numbers by itself, so do not cut the loop into blocks by hand and do not use `wrapping_add` for speed there. Blend, fade and filter pixels in `u32` or `i32` and state the limits of the weights (`req t <= 256`): where no value can pass 16 bits, release code computes in 16 bits by itself. Do not cast to `u16` by hand. That goes for pixels with their channels side by side too (`out[4 * i + k]` for `k in 0..3`, or written out): give the channels one formula, also with `i * step` where only the caller knows the step. Do not take the channels apart into lists of their own for speed. Arithmetic on full-range values (`s += xs[i]` on `[]i64`, `out[i] = a[i] * 3 + k` on `[]u32`) is checked once per block of 512 iterations and takes 1.4 to 2 times as long as wrapping. To keep it that fast, leave out of the loop: an index that comes from the data, an inner loop, `break`, `ret`, `?`, and a number carried to the next iteration (`h = h * 31 + x`). With any of those every operation is checked, which takes up to 9 times as long. Then use a wrapping method, or prove it with `@verify(bounds, arith)`.
- **Largest and smallest floats** (a peak, the corners of a box): write the plain loop, `for x in xs { m = max_f32(m, abs_f32(x)); }` or `if x > m { m = x; }`, several limits in one loop too. `--release` makes vectors of it by itself. Give it a loop of its own: with a total, a store, a `break` or a condition around it, it is done one number at a time.
- **Floats to bytes, samples and whole numbers:** `out[i] = (x[i] * 255.0 + 0.5) as u8;` is right as it is: too large gives 255, below 0 and NaN give 0. No clamp before it, no `F32x4`. `--release` makes vectors of it, and of `floor ceil trunc round`.
- **Neighbours at the edge** (blur, slope, erosion): ask in the loop, `let l = if x > 0 { x - 1 } else { 0 };`, `(x + 1).min(w - 1)`, `(x + 1) % w`, `if y > 0 { s += a[i - w]; }`. `--release` cuts the loop at its edges by itself. Compare with a name or number from outside the loop, and leave no `break` or `ret` in it.
- **Sums of floats** (dot product, energy, mean): `s += x;` adds in the order of the loop and gets no vectors. Write `@lanes` in the line before the `for`, and all float sums of the loop are made in eight parts, with the same bits in every build and on every CPU. Leave it out only if the bits have to be those of the plain loop. In the loop only `+=` and `-=` may touch the sums (`LAN002`); `cont` skips a round, but `break`, `ret` and `?` cannot end the loop (`LAN003`). It is fast for a loop over a list or `a..b`, with indexes made from the loop variable (`3 * i + 1`), without a loop inside; an index from the data (`xs[at[i]]`) gains less. For 3 or 10 numbers it costs time. `xs.iter().sum()` adds in order.

```rust
@lanes
for i in 0..min_usize(a.len, b.len) { dot += a[i] * b[i]; power += a[i] * a[i]; }
```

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
- `hist[i] += 1` and `p.count += 1` can overflow like `x += 1`. Guard with `if hist[i] < 4294967295`, or use `.wrapping_add` / `.saturating_add`. For speed neither is needed: `hist[px[i] as usize] += 1` has its tests before the loop, if `hist` has room for every index the type allows (256 for `u8`) and the loop changes it in no other way.
- Of the variables a loop writes, only its `inv` is known after it, plus the negated condition, or what held at the `break`. The result of a closure or of a call without `ens` is unknown.
- A `req` protects only the proof of the callee. A caller without `@verify` is stopped at the entry when it breaks it.

- **Read-Trace Proof Cache v2 (`.schrimp-cache/v2/proofs/`):** Tracks every transitive callee `sig_sha256`, `struct inv`, `const`, and solver fingerprint. Only `smp verify` reads it; `smp check` and `smp build` prove anew. Positions are not part of the key: after a change of layout a cached report may name old lines.
- **Zero-Trust Proof-Carrying Bundles (`.smp.cert.json`):** `smp verify --tv --emit-bundle=out/cert` exports non-vacuous `.smt2`, zero-Mathlib Lean 4 (`Int` + `omega`), Mid-IR TV `.smt2`, witnessed `--release` Rust, and a SHA-256 chain verifiable by zero-Schrimp `scripts/verify-cert.py`.

## 4. Arrays, Bits & SIMD (full list: `SPEC.md` section 2)
- A few values of one type: `let mut m: [f32; 12] = [0.0; 12];`, `fn length(v: [f32; 3]) f32`, `struct Box { low: [f32; 3], high: [f32; 3] }`, `Vec[[u32; 3]]`. The length is a number or a constant. Arrays copy, fit every `[]T` parameter, and need no allocation.
- `let t: Vec[u32] = vec_filled(0, 16);` with a constant length is as good inside a function, as long as nothing changes its length or takes it whole.
- Shift with `x << k` and `x >> k` (any integer type; `>>` copies the sign of a signed `x`; `h ^= h << 13;` works too). A `k` not below the width traps in every build.
- Bit methods of integers are in section 5. Floats: `x.to_bits()`, `f32::from_bits(u)`. Give the receiver a type: `let mut h: u32 = 5;`.
- Vectors `F32x4 F64x2 I32x4 U32x4 I16x8 U8x16`: real SIMD128/SSE2/NEON instructions, the same bits on every target, no `unsafe`. Totals, float sums (`@lanes`), the largest and the smallest number do not need them (*Integer overflow* above). Write the loop over whole vectors, then a scalar loop for the rest:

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

## 5. Methods (all types: `SPEC.md` section 2, or `smp query methods`)
There are no others, whatever Rust has. Names with one signature stand together; `Fn[A, R]` is a closure `|a| ..`, written in the call.
- Chains: `xs.iter().enumerate().filter(|i, x| x > 0).map(|i, x| i).max()`. Closures get values, so no `&`, `*`, `.copied()` or `.cloned()`. `min max find nth` give a `T?`: end with `.unwrap_or(0)`. `sum` and `product` trap on overflow.
- `iter()` works on elements that copy when used and on `str`. For lists and structs write a loop `for x in xs { .. }`. With the index, a `usize`: `for i, x in xs { out[i] = x * 2.0; }`. To keep the elements, or to join jobs in order: `for job in move jobs { total += io.join(job); }`; `jobs` is gone then.
- A `DetMap` in the order of its keys, without copies: `for name, price in prices { .. }`. Update or read entries in place with `m[k] = v`, `m[k] += 1`, `m[k].push(x)`, `m[k, default: 0] += 1`, `m[k, default: []].push(x)` (works on `FastDetMap` too; generic keys use `[K: Sort + Clone]` or `[K: Hash + Clone]`).
- Patterns: `1 | 2`, `0..=9`, `10.. =>`, `..=-1`, `b'a'..=b'z' | b'_'`, `Some(Ok(v))`, `Err("gone")`, `Circle(r) | Square(r)`, and a condition, `Some(n) if n > limit => ..`. Ranges may cover a whole integer type without `_`. Not there: `x @ 1..=5` (`x if x >= 1 && x <= 5`), `ref x`, `&x`, `Point { x, y }`, `[a, b]`, `(a, b)`.
- An arm may be one statement without braces: `None => break,`, `Err(e) => ret err(e),`, `Some(n) => sum += n,`.
- One pattern: `if let Some(x) = o { .. } else { .. }`, `while let Some(x) = todo.pop() { .. }`, `let Some(x) = o else { ret 0; };` (borrows in place when `x` is only read afterwards). No `&&` beside such a `let`. All cases: `match`.
- Part of a text: `s[a..b]`, `s[a..]`, `s[..b]` give a `str`, counted in bytes like `find` and `len`. A bound past the end or inside of a character traps. Key and value: `match line.find("=") { Some(at) => add(line[..at], line[at + 1..]), None => .. }`.
- Numbers in a table: `x.to_fixed(2).pad_left(10, " ")`, `name.pad_right(20, " ")`, `n.to_string().pad_left(4, "0")`. The width counts characters. A longer text is not cut.
- Bytes of a text: `let b = s.as_bytes();`, then `b[i] == b'='`, `match b[i] { b'\n' => .., b'\'' => .., _ => .. }`, `(b[i] - b'0') as u32`.
- Part of a slice into a number: `u32::from_le_bytes(xs[at..at + 4])`. Text into a number: `s.trim().parse().unwrap_or(0)`.

<!-- methods: `smp query methods` -->
- every type but slices: `clone[Self: Clone]() Self`, `to_json[Self: Json]() str`; functions `default[Self: Default]() Self`, `from_json[Self: Json](s: str) Self!str`
- `int`: `wrapping_add wrapping_sub wrapping_mul wrapping_div wrapping_rem saturating_add saturating_sub saturating_mul saturating_div div_euclid rem_euclid min max(o: Self) Self`, `wrapping_neg swap_bytes reverse_bits isqrt() Self`, `wrapping_shl wrapping_shr rotate_left rotate_right(k: u32) Self`, `wrapping_pow saturating_pow pow(e: u32) Self`, `checked_add checked_sub checked_mul checked_div checked_rem(o: Self) Self?`, `checked_neg() Self?`, `checked_shl checked_shr(k: u32) Self?`, `checked_pow(e: u32) Self?`, `count_ones count_zeros leading_zeros leading_ones trailing_zeros trailing_ones ilog2 ilog10() u32`, `ilog(base: Self) u32`, `abs_diff(o: Self) Unsigned`, `clamp(lo: Self, hi: Self) Self`, `to_string() str`; functions `from_str_radix(s: str, radix: u32) Self?`
- `int` and `float` but `usize` and `isize`: `to_le_bytes to_be_bytes() Bytes`; functions `from_le_bytes from_be_bytes(b: []u8) Self`
- `signed`: `abs signum wrapping_abs saturating_abs saturating_neg() Self`, `checked_abs() Self?`, `unsigned_abs() Unsigned`, `is_negative is_positive() bool`
- `unsigned`: `is_power_of_two() bool`, `next_power_of_two() Self`, `checked_next_power_of_two() Self?`, `div_ceil next_multiple_of(o: Self) Self`
- `u8`: `is_ascii is_ascii_alphabetic is_ascii_alphanumeric is_ascii_control is_ascii_digit is_ascii_graphic is_ascii_hexdigit is_ascii_lowercase is_ascii_punctuation is_ascii_uppercase is_ascii_whitespace() bool`, `to_ascii_lowercase to_ascii_uppercase() Self`
- `float`: `floor ceil round trunc fract abs round_ties_even signum sqrt cbrt recip exp exp2 exp_m1 ln ln_1p log2 log10 sin cos tan asin acos atan sinh cosh tanh asinh acosh atanh to_degrees to_radians flush() Self`, `log(base: Self) Self`, `atan2 hypot copysign min max div_euclid rem_euclid(o: Self) Self`, `powi(n: i32) Self`, `powf(n: Self) Self`, `mul_add(a: Self, b: Self) Self`, `clamp(lo: Self, hi: Self) Self`, `is_nan is_finite is_infinite is_normal is_sign_negative is_sign_positive() bool`, `to_string() str`, `to_fixed(decimals: usize) str`
- `f32`: `to_bits() u32`; functions `from_bits(b: u32) f32`
- `f64`: `to_bits() u64`; functions `from_bits(b: u64) f64`
- `bool`: `to_string() str`
- `str`: `len() usize`, `is_empty() bool`, `to_string as_str url_encode to_uppercase to_lowercase trim trim_start trim_end() str`, `repeat(n: usize) str`, `replace(from: str, to: str) str`, `pad_left pad_right(width: usize, fill: str) str`, `contains starts_with ends_with(s: str) bool`, `find rfind(s: str) usize?`, `strip_prefix strip_suffix(s: str) str?`, `parse[N: Num]() N?`, `as_bytes() []u8`, `into_bytes() Vec[u8]`, `bytes() Iter[u8]`, `chars() Iter[u32]`, `lines split_whitespace() Iter[str]`, `split(sep: str) Iter[str]`, `clear()`, `truncate(n: usize)`, `push_str(s: str)`; functions `new() str`, `with_capacity(n: usize) str`, `from(s: str) str`, `from_utf8(b: Vec[u8]) str?`
- `Vec[T]`: `push(x: T)`, `pop() T?`, `insert(i: usize, x: T)`, `remove swap_remove(i: usize) T`, `truncate reserve(n: usize)`, `clear()`, `capacity() usize`, `resize[T: Clone](n: usize, x: T)`, `extend_from_slice[T: Clone](o: []T)`, `split_off(n: usize) Self`, `dedup[T: Eq]()`, `retain(f: Fn[T, bool])`, `as_slice as_mut_slice() []T`; functions `new() Vec[T]`, `with_capacity(n: usize) Vec[T]`
- `[]T`: `len() usize`, `is_empty() bool`, `sort[T: Sort]()`, `sort_by_key[K: Key](f: Fn[T, K])`, `reverse()`, `swap(i: usize, j: usize)`, `first last[T: Clone]() T?`, `get[T: Clone](i: usize) T?`, `contains[T: Eq](x: T) bool`, `starts_with ends_with[T: Eq](o: []T) bool`, `binary_search[T: Sort](x: T) usize!usize`, `partition_point(f: Fn[T, bool]) usize`, `fill[T: Clone](x: T)`, `copy_from_slice[T: Copy](o: []T)`, `clone_from_slice[T: Clone](o: []T)`, `copy_within[T: Copy](from: usize, to: usize, at: usize)`, `rotate_left rotate_right(k: usize)`, `is_sorted[T: Ord]() bool`, `to_vec[T: Clone]() Vec[T]`, `repeat[T: Copy](n: usize) Vec[T]`, `iter[T: Item]() Iter[T]`, `chunks chunks_exact windows(n: usize) Iter[[]T]`, `to_json[T: Json]() str`
- `[]f32`: `sort_f32()`
- `[]f64`: `sort_f64()`
- `[]str`: `join(sep: str) str`
- `Iter[T]`: `map[U](f: Fn[T, U]) Iter[U]`, `filter(f: Fn[T, bool]) Iter[T]`, `enumerate() Pairs[usize, T]`, `zip[U](o: Iter[U]) Pairs[T, U]`, `rev() Iter[T]`, `take skip step_by(n: usize) Iter[T]`, `sum product[T: Num]() T`, `min max[T: Key]() T?`, `count() usize`, `any all(f: Fn[T, bool]) bool`, `fold[A](init: A, f: Fn[A, T, A]) A`, `position(f: Fn[T, bool]) usize?`, `find(f: Fn[T, bool]) T?`, `nth(n: usize) T?`, `collect() Vec[T]`
- `Pairs[K, V]`: `map[U](f: Fn[K, V, U]) Iter[U]`, `filter(f: Fn[K, V, bool]) Pairs[K, V]`, `rev() Pairs[K, V]`, `take skip step_by(n: usize) Pairs[K, V]`, `count() usize`, `any all(f: Fn[K, V, bool]) bool`, `fold[A](init: A, f: Fn[A, K, V, A]) A`
- `Option[T]`: `is_some is_none() bool`, `is_some_and(f: Fn[T, bool]) bool`, `unwrap() T`, `unwrap_or(x: T) T`, `unwrap_or_default[T: Default]() T`, `unwrap_or_else(f: Fn[T]) T`, `expect(msg: str) T`, `ok_or[E](e: E) T!E`, `or xor(o: Self) Self`, `map[U](f: Fn[T, U]) U?`, `and_then[U](f: Fn[T, Option[U]]) U?`, `filter(f: Fn[T, bool]) Self`, `take() Self`, `replace(x: T) Self`
- `Result[T, E]`: `is_ok is_err() bool`, `unwrap[E: Debug]() T`, `unwrap_err[T: Debug]() E`, `unwrap_or(x: T) T`, `unwrap_or_default[T: Default]() T`, `unwrap_or_else(f: Fn[E, T]) T`, `expect[E: Debug](msg: str) T`, `ok() T?`, `err() E?`, `map[U](f: Fn[T, U]) U!E`, `map_err[F](f: Fn[E, F]) T!F`, `and_then[U](f: Fn[T, Result[U, E]]) U!E`
<!-- end of methods -->

## 6. Several Files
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
- Compiler-bundled library modules live under `std::` (e.g. `use std::png::{png_from_rgb, png_size, PngSize};`) and work from any folder without an install; `std::` always refers to the compiler's library.
- Embed data files at compile time with `const FONT: []u8 = embed_bytes("ui.ttf");` or `embed_text("help.txt")` (literal `/` path inside the `.smp` file's folder or below; read-only).

## 7. Whole Programs: Files, Input, Other Programs, Network (full text: `SPEC.md` section 4)
```schrimp
fn main(cap fs: Fs, cap io: Io) void!str {
  let args = io.args();
  if args.is_empty() { ret err("usage: count <file>"); }     // prints `error: usage..`, exit code 1
  let text = fs.read_text(args[0])?;
  io.println(text.lines().count().to_string() + " lines");
  ret ok();
}
test counts {
  dst_fs().write_text("a.txt", "one\ntwo\n").unwrap();       // in memory: a test never touches the disk
  dst_args(["a.txt"]);
  assert(main(dst_fs(), dst_io()) == ok());
  assert(dst_output() == "2 lines\n");
}
```
- `Fs`: `read_text read_bytes read_part(path, from, most) write_text write_bytes append_text append_bytes exists is_dir is_link size modified_ms list make_dir delete rename`. Paths use `/` everywhere. All but the questions with a `bool` give a `T!str` whose text ends with the path: hand it on with `?`.
- `Io`: `args() read_line()? read_all()? print(text) println(text) eprint(text) eprintln(text)`. `read_line()` gives `ok(None)` at the end. Much output: build one `str` and print it once.
- `Env`: `env.var("HOME")` gives a `str?`. `Clock`, `Rng` and `CpuPool` as before; `Rng` gives other numbers in every run of a program and is not for keys.
- `Exec`: `exec.run("git", ["log", "-1"])?` gives the output; an exit code other than 0 is an error. `exec.show(program, args)?` uses the terminal. For a folder, variables, input or the exit code: `let mut c = Command::new("npm", ["test"]); c.folder = "site"; c.env.push("CI=1"); c.seconds = 300; let o = exec.outcome(c)?;` gives `o.code`, `o.text()?` and `o.err`. The arguments are a list and no shell reads them.
- `Net`: `net.get(url)?` gives the text of a 2xx answer. For the rest:
  ```schrimp
  let mut r = HttpRequest::post("https://a.test/items", body);
  r.headers.push("Authorization: Bearer " + key);       // `r.seconds = 10; r.most = 5_000_000;`
  let reply = net.send(r)?;                              // an `ok` with any code: look at `reply.code`
  if reply.code != 201 { ret err("no: " + reply.text()?); }
  ```
  `reply.header("Location")` gives a `str?`. Write parts of an address with `name.url_encode()`. An error never shows what follows the `?`, so do not print addresses with keys yourself.
- `Screen`: `let mut w = screen.open("Title", 640, 480)?;` opens a window (`allow = ["Screen"]` in `Schrimp.toml`). Draw with `w.show(pixels, width)` (`[]u32` of `0xRRGGBB`), read events with `w.next()` or `w.next_in(ms)` (`Event::Close`, `Resize`, `Focus`, `Key`, `KeyUp`, `Text`, `Move`, `Leave`, `Press`, `Release`, `Wheel`), and use `w.width()`, `w.height()`, `w.scale()`, `w.set_title`, `w.set_cursor`, `w.clipboard()`, `w.set_clipboard`. In tests everything is in memory: `dst_screen()`, `dst_click`, `dst_key`, `dst_typed`, `dst_resize`, `dst_quiet`, `dst_event`, `dst_frame()`, `dst_title()`, `dst_cursor()`.
- `Exec`, `Net` and `Screen` need `allow = ["Exec"]`, `["Net"]` or `["Screen"]` in `Schrimp.toml`. That is for a human to decide, `Exec` above all: another program may do everything the user may.
- Tests ask nobody: `dst_reply(url, HttpReply::new(200, "text"))`, `dst_no_reply(url, "no answer in time")` and `dst_program("git log", ExecOutcome::new(0, "..", ""))` say what comes back, `dst_requests()` and `dst_ran()` what was asked. Several answers for one address come one after the other: test the second try.
- Tests: `dst_args([..]) dst_input(text) dst_set_env(name, value) dst_disk_room(bytes)` prepare, `dst_output()` and `dst_errors()` look. Test the errors too: a missing file, a full disk, an empty input.
- Going through folders: ask `is_link` before `is_dir`, keep a `Vec[str]` of what is to do. `examples/dupes.smp` shows it all.
- `println(x)` without `io` is for looking at a value while you work; a test cannot see it.
- Not there yet: servers, UI widget library.

JSON needs no code of its own (full text: `SPEC.md` section 4, *JSON*):
```schrimp
struct User { name: str, age: u32?, tags: Vec[str], ..rest }

fn older(text: str) str!str {
  let mut u = User::from_json(text)?;                        // err("field `tags`: missing in the object at line 1, column 1")
  u.age = u.age.map(|a| a + 1);
  ret ok(u.to_json());
}
fn first(text: str) i64? { ret JsonVal::from_json(text).ok()?.get("ids")?.at(0)?.as_i64(); }
test reads_and_writes {
  assert(older("{\"id\": 7, \"name\": \"ann\", \"tags\": []}") == ok("{\"name\":\"ann\",\"tags\":[],\"id\":7}"));
  assert(first("{\"ids\": [5]}") == some(5) && first("[]").is_none());
}
```
- Numbers, `bool`, `str`, `T?`, `Vec[T]`, `[T; N]`, `DetMap[str, T]`, `JsonVal`, structs and enums of them have it: `let xs: Vec[User] = Vec::from_json(text)?;`. Enums encode unit arms as `"Dot"` and value arms as `{"Circle": 1.5}`. Use `@json("content-type")` before a field or variant to rename it in JSON (`JSN001–002`).
- `T?` for a field that can be missing or `null`; `..rest` keeps fields without a name here, and without it they are read over. An integer field does not take `5.0`.
- A NaN or an infinity in `to_json()` stops the program: ask `is_finite()` first.
- `JsonVal` for anything: `Null Bool(bool) Int(i64) UInt(u64) Float(f64) Str(str) List(Vec[JsonVal]) Object(Vec[JsonField])`. `get at as_list as_object` copy: go through a large value with `match` and `for f in fields { .. f.name .. f.value }`.

## 8. Multi-Target Build Cheat Sheet
- Native executable: `smp build app.smp --target=native --release -o out`. Build and start: `smp run app.smp -- <arguments>`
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
- Constants of a C header: `extern "c" "header.h";`. Its functions cannot be called. `smp import-c header.h --json` lists what is in one
- Reproducible lockfile: `smp lock app.smp` then `smp check app.smp --locked --json`
