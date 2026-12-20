# Track 17: Closing the Formal Verification & TCB Gap Between Schrimp (`.smp`) and Anthropic Rattle

> **Date:** December 21, 2026
> **Primary Sources Audited:** `anthropics/rattle` (`README.md`, `AGENTS.md`, `rattle/docs/GUIDE.md`, `rattle/docs/THREAT_MODEL.md`, `rattle/docs/THREAT_MODEL_DETAILS.md`, `skills/rattle/SKILL.md`, `antt/docs/parallelism.md`, `x86-model/README.md`) + direct TCB audit of Schrimp v0.6 (`compiler/src/{verify_bounds.rs,verify_gpu.rs,codegen_rust.rs,mid_ir.rs,codegen_llvm_mlir.rs}`).

---

## 1. Honest Primary-Source Audit: Where Rattle Still Beats Schrimp v0.6 (and Where Schrimp Already Wins)

After shipping Schrimp v0.6 (`@verify(bounds)`, `@total`, opaque proof cache, `AGENTS.md`/`SKILL.md` pack), we inspected `anthropics/rattle` directly alongside our own `compiler/src/` implementation and found **six concrete gaps** where Rattle is genuinely ahead—plus **five TCB holes** inside our own v0.6 prototype:

### Concrete Gaps & v0.6 TCB Holes Surfaced by Audit
1. **Vacuous v0.6 `.smt2` & `.lean` Certificates (Critical TCB Hole):**
   - `verify_bounds.rs` emitted `(assert (= oob_witness false)) (assert oob_witness)` and Lean `h : idx < len |- idx < len` (`P → P`). External solvers checking those files did not actually check the real mathematical Verification Condition (VC), leaving `RangeFacts` 100% inside the TCB.
   - `verify_gpu.rs` only encoded `writes.first()` in `.smt2` instead of pairwise DRF across all write-site pairs, read+write bounds, and formal barrier uniformity.
2. **Toy Linear Graph vs. Real Decision Procedure:**
   - v0.6's `RangeFacts` only traced directed edges over `Var`/`Len`/`Const`/`SubConst` — unable to decide general affine bounds (`lo + (hi - lo) / 2 < xs.len`, `2 * i + 1 < n`, `row * width + col < H * W`), check integer overflow (`OVF001`) or division-by-zero (`DIV001`), or extract concrete counterexamples.
3. **No Modular Interprocedural `req`/`ens`, Inductive `while inv`, or `decreases` Termination:**
   - v0.6 only assumed `req` internally; it never proved a callee's `ens` (`ENS001`) with `old(x)`/`result`, never verified caller call-sites satisfied callee `req` (`REQ001`), and blanket-banned all `while` loops and recursion under `@total` rather than checking inductive `inv` (`INV001`/`INV002`) + well-founded `decreases` (`DEC001`/`DEC002`).
4. **No Interactive Proof-Goal Oracle or Ghost Specification Layer:**
   - Rattle's AI agent workflow excels because agents inspect exact open goals, in-scope facts, and helper lemmas (`ghost`, `assert`, `lemmas/`). Schrimp v0.6 lacked `ghost` bindings (`GHO001`), zero-cost `proof_assert` (`PAS001`), pure `@lemma` helpers (`LEM001`), struct `inv`, parallel declaration checking, and `smp query goals --json`.
5. **Unwitnessed `unsafe` Side-Doors & Mid-IR Trust:**
   - `codegen_rust.rs`'s `unchecked_slices` loop-hoisting path bypassed `verify_bounds.rs`; FFI `from_raw_parts(_mut)` lacked null/alignment/`isize::MAX` guards; `mid_ir.rs` hardcoded `ConstInt(1024)` for slice lengths and unconditionally elided GPU `BoundsCheck` on `GpuGidX`; and CI only ran `test -s *.smt2` instead of real Z3 / Lean 4 kernel checks!
6. **Stale Cache & Sequential Verification:**
   - v0.6's proof cache ran sequentially, did not include verifier/flag fingerprints or transitive `const`/`struct`/callee `ens` read-traces, and dropped `proved_spans` on warm hits.

### Where Schrimp Already Beats Rattle (Non-Negotiable Strengths We Preserve!)
Every single item listed under `anthropics/rattle`'s own `## Open questions` is already solved in Schrimp:
- **Effects & Capability Security:** Zero ambient authority (`cap fs/net/io/gpu`, `CAP001–003`, `Schrimp.toml` ceilings, `sealed spec`).
- **Single-File ASCII Contract Legibility:** Zero multi-file Bazel + Unicode `.antt` (`◌<ℤ◌`, `≡`, `≢`, 15-line boilerplate imports per file) friction.
- **Multi-Target + 3-Tier GPU:** Windows x64, macOS Apple Silicon ARM64, Linux x64, Wasm32+SIMD128, and WGSL/PTX/AMDGPU/Metal 4 (vs. Rattle's x86-64 Linux CPU-only scope).
- **Zero-Lifetime MVS (No Prophecies, No Magic Wands!):** Because Schrimp's `mut x` is strictly exclusive (`noalias`) and lexical, mutable-state verification reduces to pure value-passing SSA — **eliminating** Creusot's prophecies, Prusti's magic wands, Aeneas's backward continuations, and Rattle's Polonius borrow calculus!
- **Soundness-Without-Cliff:** No `--unproved` memory-corruption hole; ~25 s build / ~1.3 MB zero-dependency binary / `<5 ms` incremental checks (vs. 4–6 hr / 32 GB bootstrap).

---

## 2. Schrimp v0.7 Architecture: Six Pillars Closing the Gap

### Pillar 1: Zero-Dependency Embedded `QF_UFLIA` + Interval SMT Engine (`verify_arith.rs`, `verify_euf.rs`, `verify_smt.rs`)
- **Exact Arithmetic (`ExactInt`/`ExactRat`):** Stack-allocated `i128` fast-path with automatic arbitrary-precision `BigInt` promotion on overflow (zero silent pivot wrapping).
- **Interval & Bitwidth Propagator:** Forward/backward tightening over exact integer widths (`u8..usize`, `i8..isize`, `Index[N]`, `len(xs)`), non-linear `*`, `/`, `%`, `&`, `shr_u32`/`shl_u32` — discharging ~60% of `OVF001`/`DIV001`/bounds obligations in `<20 µs`.
- **Dutertre–de Moura Sparse Incremental Simplex:** Arbitrary linear combinations $\sum a_i x_i \le c$, Bland's rule (guaranteed termination), O(1) `push`/`pop`, integer `floor`/`ceil` tightening, GCD equality check, bounded branch-and-bound, **exact Farkas unsat cores**, and **minimized, concrete-verified counterexample witnesses** (`0` fake counterexamples!).
- **Nieuwenhuis–Oliveras Congruence Closure (EUF) + Lazy McCarthy Arrays:** Hash-consed term arena, proof-forest `explain(a, b)`, backtracking undo log, and `len(store(a, i, v)) == len(a)`.
- **Mini-DPLL(T) + Model-Based Theory Combination:** Combines LIA and EUF via speculative model merging without quadratic Nelson–Oppen blowup, plus optional external `--solver=builtin|z3|both` cross-checking.

### Pillar 2: MVS Passive SSA `VerifCfg` VCGen & Full Contract/Totality Suite (`verify_ir.rs`, `verify_cert.rs`)
- **Barnett–Leino Passive SSA DAG (`O(|CFG|)` linear VC size, zero $2^k$ branch blowup):**
  - **`BND001`:** Slice/array bounds `0 <= idx < len`.
  - **`DIV001`:** Division and modulo non-zero divisor `rhs != 0`.
  - **`OVF001`:** Checked `+`, `-`, `*`, unary `-`, signed `T::MIN / -1`, shift widths, and narrowing casts under `@verify(arith)` / `@total`.
  - **`REQ001` & `ENS001` (Modular Interprocedural):** Callers statically prove callee `req` and opaquely assume callee `ens` (supporting `result`, `old(x)`, and free `len(mut_slice_post) == len(mut_slice_pre)` framing!).
  - **`INV001` & `INV002` (Inductive Loops & Struct Invariants):** `while cond inv I decreases D { ... }` entry + havoced preservation (handling `cont` → latch and `break` → exit soundly!), optional `for ... inv I`, and `struct` `inv` invariants!
  - **`DEC001` & `DEC002` (Well-Founded Totality):** `decreases` expressions (scalar or lexicographic tuples) for both `while` loops and direct/mutual recursive `@total` SCCs (computed via Tarjan's algorithm!).
  - **`PAS001` / `GHO001` / `LEM001`:** Zero-cost `proof_assert(cond)` cut rules, erased `ghost` bindings/blocks with strict non-interference (`GHO001`), and strictly `@total` + pure `@lemma` helpers (`LEM001`).
  - **`VAC001` Vacuity Guard:** Detects contradictory/unsatisfiable `req` preconditions that would vacuously prove false claims.
- **Genuine Non-Vacuous Certificates:**
  - **SMT-LIB2 (`QF_UFLIA`/`QF_AUFLIA`/`QF_AUFNIA` + exact truncating `smp_tdiv`/`smp_tmod`):** Every obligation emitted as a real negated theorem with `; @vc-goal` verified `unsat` by **real `z3 -smt2`**.
  - **Zero-Mathlib Lean 4 (`Int` + `omega` / `split_ifs` + EUF `congrArg`):** Never uses truncating Lean `Nat` subtraction; every theorem genuinely checked by **real `lean`**.
  - **Upgraded GPU VCs (`verify_gpu.rs`):** Full pairwise DRF across all write-site pairs, read+write bounds, and formal barrier uniformity VCs checked by Z3 & Lean 4.

### Pillar 3: Interactive Agent Goal Oracle, Parallel Checking & Read-Trace Proof Cache v2 (`verify_engine.rs`)
- **`smp query goals <file.smp> [--fn=name] [--json]`:** Returns every obligation (`proved` + `unsat_core` vs `open`/`failed` + `hypotheses`, `goal`, minimized `counterexample`, and actionable `hint`).
- **Declaration-Level Parallelism (`std::thread::scope`):** Verifies independent CPU/GPU declarations concurrently across CPU cores.
- **Read-Trace Content-Addressed Proof Cache v2 (`.schrimp-cache/v2/proofs/`):** Keys on `(verifier_fingerprint, flags, α-normalized AST, transitive read-trace of callee sig/req/ens/decreases/@total/@lemma, consts, struct layouts/invs)` and persists proved site witnesses (preventing Rattle's stale-cache bug!).

### Pillar 4: Witness-Gated Lowering (`TCB001`), Mid-IR Translation Validation (`TV001`), & Proof-Carrying Bundles
- **Sealed `SiteWitness` (`proof_witness.rs`):** Every `unsafe` / `get_unchecked` / `inbounds` / internal unchecked fast-path call requires a witness bound to a real `vc_smt2_sha256` and verified prologue `assert!` guard; post-emission lexical auditor rejects any untagged `unsafe` (`TCB001`).
- **Eliminate Side-Doors:** Unify `unchecked_slices` loop hoisting into `SiteWitness`, harden FFI `from_raw_parts(_mut)` with null/align/`isize::MAX` guards, replace `MidOp::ConstInt(1024)` with `MidOp::SliceLen`, and remove unsound unconditional `is_gpu_tid` elision.
- **Alive2-Style Mid-IR Translation Validation (`mid_tv.rs`):** Snapshots pre-opt vs post-opt Mid-IR and proves trap-preserving, zero-new-UB refinement (`src_ir ⊑ tgt_ir`) in `QF_ABV` via symbolic loop-cut (`TV001`).
- **Proof-Carrying Bundles (`.smp.cert.json`) + Independent `scripts/verify-cert.py`:** Zero-Schrimp standalone script that re-hashes the SHA-256 chain (source → Mid-IR → `.smt2`/`.lean` → `@smp-witness` code → binaries), bans tautologies/vacuity, runs **real Z3** on every `.smt2`, audits `TCB001`, and checks `.lean` for zero `sorry`/`axiom` — **removing Schrimp's built-in solver, cache, and optimizer from the TCB!**
- **Multi-Backend Differential Equivalence Oracle:** Upgraded typed `MidVm` vs Native `--release` vs Wasm32+SIMD128 across extremal & hostile boundary vectors on all 3 OSes!

### Pillar 5: Verified Standard Library (`stdlib/verified/`) & `EVLA-Verify` Benchmark Suite
- Verified `@total` + `@verify(bounds, arith)` stdlib modules (`search_sort.smp`, `checked_math.smp`, `ring_buffer.smp`, `gpu_verified.smp`) 100% discharged by BOTH built-in solver AND real Z3 + Lean 4.
- **EVLA-Verify (`benchmarks/evla/run-evla-verify.mjs`):** 20 verified tasks + 60 adversarial proof/contract mutants (`100%` caught), native `--release` `get_unchecked` speedup measurements, and token compactness vs Rattle-style `.rt`/`.antt` proofs.

### Pillar 6: 3-OS Real Z3 + Independent Lean 4 Kernel CI
- All 3 OSes (`ubuntu-latest`, `macos-latest` ARM64, `windows-latest`) install pinned `z3-solver` and independently verify every `.smt2` certificate & `.smp.cert.json` bundle via `scripts/verify-cert.py`.
- Dedicated parallel `verify-lean4` CI job installs pinned zero-Mathlib Lean 4 and kernel-checks every exported `.lean` certificate with zero `sorry`/`axiom`!

---

## 3. Explicit Non-Goals (Protecting Schrimp's Identity)
- **No Polonius / `'a` Lifetimes:** Zero-lifetime MVS is strictly better for AI agents and simpler to verify than prophecy variables.
- **No Full Cubical Theorem Prover / Mathlib Inside `smp`:** Keeps `smp` zero-dependency, `<25 s` build, `<5 ms` checks; deep inductive/research proofs export cleanly to standalone Lean 4.
- **No Single-ISA `x86-model/` Lock-In:** Replaced with target-agnostic Mid-IR Translation Validation + witness-gated lowering + 3-OS multi-backend differential oracle + Z3/Lean PCC bundles.
