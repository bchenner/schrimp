# Schrimp (`.smp`) Agent Instructions

Universal operating manual for AI coding agents (Claude, Codex, Gemini, OpenCode) working in Schrimp repositories.

## What Schrimp Is
- **Extension:** `.smp` · **CLI:** `smp` (or `schrimp`) · **Spec:** `SPEC.md` (~7.5k tokens).
- **Zero lifetimes, zero GC, zero ambient authority:**
  - Ownership is **Mutable Value Semantics (MVS)**: read borrow (default), `mut x` (`noalias`), `move x`, `out x`. Never write `'a` lifetimes or `Pin`.
  - No global `fs`/`net`/`env`/`clock`/`rand`/`gpu`. Privileged or nondeterministic ops require explicit `cap` parameters allowed by `Schrimp.toml`.
  - `x << k` and `x >> k` have the type of `x`; a `k` not below the width traps. `<<` binds looser than `+` and tighter than `<`; `&` binds looser than `==`, so write `(a & 1) == 0`.
  - Use `assert(cond, "msg")` in `test` blocks; use `proof_assert(cond)` for zero-cost static proof hints.

## Mandatory Inner Loop (Every Edit)
1. **Plan / Outline:** Use `declare fn ...;` skeletons + `smp check <file.smp> --outline --json` for multi-file changes.
2. **Type, Cap & SMT Proof Check (a few ms):** `smp check <file.smp> --json` (runs embedded zero-dep `QF_UFLIA`+Interval SMT solver automatically on `@verify`, `@total`, `@lemma`, `req`/`ens`/`inv`/`decreases`).
3. **Zero-Token Auto-Repair:** `smp fix <file.smp> --apply-safe --json` (fixes `OWN003` missing `mut` and `@fix_inline` migrations).
4. **Inspect Remaining Proof Goals:** `smp query goals <file.smp> [--fn=<name>] [--solver=builtin|z3|both]` (returns structured JSON obligations, exact counterexamples, and unsat cores).
5. **Deterministic Tests + Leak Check:** `smp test <file.smp>` and `smp test <file.smp> --dst --seed=42 --runs=5`
6. **Formal Proof-Gate + Mid-IR TV + Proof-Carrying Bundle:** `smp verify <file.smp> --tv [--solver=both] [--emit-bundle=out/cert] [--fuzz]` and independently audit with `python scripts/verify-cert.py out/cert/<mod>.smp.cert.json`.
7. **Constrained Grammar / Layout Oracle:** `smp query layout|graph|tokens|grammar|goals <file.smp>`
8. **Compact Wire Format:** `smp fmt <file.smp> --compact -w` (or `--human` for PR review).

## Hard Anti-Reward-Hacking Guardrails
- **NEVER** edit, weaken, or delete a `sealed spec` block to make checks pass (`SPEC001–006`).
- **NEVER** drop `@verify(bounds, arith)`, `@verify(drf, uniform, bounds)`, `@total`, `@lemma`, or weaken `req`/`ens`/`inv`/`decreases` contracts to silence `BND001`, `OVF001`, `DIV001`, `REQ001`, `ENS001`, `INV001–002`, `DEC001–002`, `PAS001`, `TOT001`, or `PRF001–003`.
- **NEVER** write vacuous contradictory `req` preconditions (`VAC001`), leak `ghost` values into runtime code (`GHO001`), or bypass `@smp-witness` (`TCB001`).
- **NEVER** widen `Schrimp.toml` `[caps] allow` without explicit human approval (`CAP003`).
- **NEVER** silence `DST002` leak diagnostics or hardcode test return values.

## On-Demand Modular Skills
- Core `.smp` authoring, MVS ownership, `@verify(bounds, arith)`, `while inv`/`decreases`, `ghost`/`@lemma`, PCC bundles, DST & FFI: read `skills/schrimp/SKILL.md`.
- 3-tier GPU kernels (`@shared_tile`, `Tex2D`, `@soa`, `@diff`, `plane_*`, `gpu_graph`, PTX/MSL/WGSL): read `skills/schrimp-gpu/SKILL.md`.
