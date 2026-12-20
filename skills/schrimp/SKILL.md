---
name: schrimp
description: Author, verify, fix, test, and compile Schrimp (.smp) CPU, Wasm, and polyglot systems code with zero-lifetime MVS, capability security, DST, and proof-discharged bounds elimination.
---

# Skill: Schrimp (`.smp`) Core Systems & Verification Loop

Load this skill whenever writing or modifying `.smp` code, `Schrimp.toml`, or `Schrimp.lock`.

## 1. Fast Agent Edit-Verify Loop
Run commands in this exact order — never guess fixes when the compiler gives structured JSON:

```bash
smp check <file.smp> --json                  # ~1-3 ms diagnostics + MachineApplicable spans
smp fix <file.smp> --apply-safe --json       # Deterministic zero-LLM repair (OWN003, DEP001)
smp test <file.smp>                          # Native test runner + inline inspect() snapshots
smp test <file.smp> --dst --seed=42 --runs=5 # Seeded DST swarm + SmpDebugAllocator DST002
smp verify <file.smp>                        # CPU @verify(bounds)/@total + GPU proof-gate (cached!)
```

## 2. Diagnostic Playbook (Exact Fixes)
| Code | Meaning | Exact Fix |
| :--- | :--- | :--- |
| `OWN001` | Mut aliasing (`noalias`) | Split disjoint slices or pass a single `mut` owner |
| `OWN002` | Use after `move` | Pass by read borrow or explicitly `copy(x)` if heap copy is intended |
| `OWN003` | Mutating immutable binding | Run `smp fix --apply-safe` or mark `mut` |
| `OWN004` | Borrowed slice stored in struct | Store owned `Vec[T]` or generational `Id[T]` inside `Arena[T]`/`DenseArena[T]` |
| `LIN001–004` | `@linear` leak / branch / `?` | Call `consume(move x)` on every exit path before returning or using `?` |
| `CAP001–003` | Ambient I/O or manifest cap ceiling | Pass explicit `cap io: Io` / `cap c: Clock` / `cap r: Rng` within `Schrimp.toml` |
| `SPEC001–006` | `sealed spec` mismatch | Fix implementation to match `sealed spec` — NEVER edit the sealed spec |
| `BND001` | Unproved array/slice index under `@verify(bounds)` | Add `req idx < xs.len` (or `req a.len == b.len`), loop `for i in 0..xs.len`, or guard `if idx < xs.len { ... }` |
| `TOT001` | Non-total construct under `@total` | Replace unbounded `while`/`loop` with bounded `for i in 0..n` and remove `panic`/`assert` |
| `DST002` | Heap allocation leaked in `--dst` | Ensure every allocation drops cleanly before test exit |

## 3. Writing Proof-Discharged Zero-Overhead CPU Functions (`@verify(bounds)` & `@total`)
Attach `@verify(bounds)` (or `@total`) to hot inner kernels so `--release` elides inner bounds checks soundly:

```rust
@total
@verify(bounds)
pub fn dot_proved(a: []f32, b: []f32) f32 req a.len == b.len {
  let mut acc: f32 = 0.0;
  for i in 0..a.len {
    acc += a[i] * b[i]; // Both a[i] and b[i] statically proved -> 0 inner bounds checks in --release!
  }
  ret acc;
}

@verify(bounds)
pub fn checked_at(xs: []f64, idx: usize) f64 req idx < xs.len {
  ret xs[idx]; // Proved from req idx < xs.len (entry guard retained in --release for FFI soundness)
}
```

- **Opaque Proof Caching (`AnTT`-style):** `smp verify` caches every verified function in `.schrimp-cache/v1/proofs/<sha256>.json` keyed by `(signature, contracts, body, opaque callee sig_sha256)`. Editing comments, whitespace, or sibling bodies reuses cached proofs in `<1 ms`.

## 4. Multi-Target Build Cheat Sheet
- Native executable: `smp build app.smp --target=native --release -o out`
- Browser/Node Wasm (`+simd128`): `smp build mod.smp --target=wasm --release -o out`
- Python zero-dep native DLL/dylib/so: `smp build mod.smp --target=py --release --native-cpu -o out`
- Zero-copy PyTorch/NumPy DLPack wheel: `smp build mod.smp --target=wheel --release -o out`
- Direct LLVM IR / MLIR: `smp build mod.smp --target=llvm|mlir -o out`
- C99 header FFI import: `smp import-c header.h --json`
- Reproducible lockfile: `smp lock app.smp` then `smp check app.smp --locked --json`
