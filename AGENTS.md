# Schrimp (`.smp`) Agent Instructions

Universal operating manual for AI coding agents (Claude, Codex, Gemini, OpenCode) working in Schrimp repositories.

## What Schrimp Is
- **Extension:** `.smp` · **CLI:** `smp` (or `schrimp`) · **Spec:** `SPEC.md` (fits in <4k tokens).
- **Zero lifetimes, zero GC, zero ambient authority:**
  - Ownership is **Mutable Value Semantics (MVS)**: read borrow (default), `mut x` (`noalias`), `move x`, `out x`. Never write `'a` lifetimes or `Pin`.
  - No global `fs`/`net`/`env`/`clock`/`rand`/`gpu`. Privileged or nondeterministic ops require explicit `cap` parameters allowed by `Schrimp.toml`.
  - Use `shr_u32(x, k)` / `shl_u32(x, k)` for bit shifts (LL(1) grammar reserves `<<`/`>>`).
  - Use `assert(cond, "msg")` in `test` blocks.

## Mandatory Inner Loop (Every Edit)
1. **Plan / Outline:** Use `declare fn ...;` skeletons + `smp check <file.smp> --outline --json` for multi-file changes.
2. **Type, Cap & Proof Check (~1–3 ms):** `smp check <file.smp> --json`
3. **Zero-Token Auto-Repair:** `smp fix <file.smp> --apply-safe --json` (fixes `OWN003` missing `mut` and `@fix_inline` migrations).
4. **Deterministic Tests + Leak Check:** `smp test <file.smp>` and `smp test <file.smp> --dst --seed=42 --runs=5`
5. **Formal Proof-Gate (CPU Bounds & GPU DRF/Uniformity):** `smp verify <file.smp> [--emit-dir=out/proofs] [--fuzz]`
6. **Constrained Grammar / Layout Oracle:** `smp query layout|graph|tokens|grammar <file.smp>`
7. **Compact Wire Format:** `smp fmt <file.smp> --compact -w` (or `--human` for PR review).

## Hard Anti-Reward-Hacking Guardrails
- **NEVER** edit, weaken, or delete a `sealed spec` block to make checks pass (`SPEC001–006`).
- **NEVER** drop `@verify(bounds)`, `@verify(drf, uniform, bounds)`, `@total`, or `req`/`ens` contracts to silence `BND001`, `TOT001`, or `PRF001–003`.
- **NEVER** widen `Schrimp.toml` `[caps] allow` without explicit human approval (`CAP003`).
- **NEVER** silence `DST002` leak diagnostics or hardcode test return values.

## On-Demand Modular Skills
- Core `.smp` authoring, MVS ownership, `@verify(bounds)`, `@total`, DST & FFI: read `skills/schrimp/SKILL.md`.
- 3-tier GPU kernels (`@shared_tile`, `Tex2D`, `@soa`, `@diff`, `plane_*`, `gpu_graph`, PTX/MSL/WGSL): read `skills/schrimp-gpu/SKILL.md`.
