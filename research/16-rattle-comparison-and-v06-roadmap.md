# Track 16: Competitive Analysis — Anthropic Rattle (`anthropics/rattle`) & Schrimp v0.6 Post-Rattle Upgrades

> **Date:** December 21, 2026
> **Subject:** Deep technical comparison of **Anthropic Rattle** (released Dec 17, 2026 as an open-source research preview on GitHub) vs. **Schrimp (`.smp` v0.5.0)**, plus the 3 concrete compiler and workflow upgrades we are shipping immediately for **Schrimp v0.6**.

---

## 1. What Anthropic Released (`anthropics/rattle`)

On December 17, 2026, Anthropic open-sourced **Rattle** (`anthropics/rattle`, Apache-2.0, unmaintained research preview) — a Rust-like, dependently typed systems language built around the same foundational thesis as Schrimp: *when AI models generate the bulk of systems code, human review must move from reading implementation lines to auditing compact formal contracts*.

Rattle ships as a tightly coupled 3-pillar repository:
1. **`rattle/` (Language, Compiler & Stdlib):** Rust-inspired syntax with a **Polonius** flow-sensitive borrow checker, `#[total]` termination/panic-freedom annotations, `requires { ... }` / `ensures { ... }` contracts, and a self-hosted O3 native backend targeting **x86-64 Linux**.
2. **`antt/` (AnTT Proof Assistant):** A custom predicative Cartesian Cubical type theory proof assistant engineered specifically for AI-authored proofs, featuring **opaque-by-default definitions**, **declaration-level parallel checking**, and **dependency-tracked proof caching** (demonstrated by translating/checking ~230,000 theorems from Lean's Mathlib).
3. **`x86-model/` (Formal Hardware & OS Model):** An executable formal model of x86-64 CPUs and Linux processes (implemented in Lean & AnTT, capable of booting Linux and running GCC, Python, Java, Nginx, and Doom) so proofs extend all the way down to emitted machine-code bytes.
4. **Native Agent Workflow Files:** Root `AGENTS.md`, lightweight `CLAUDE.md` bridge, and modular on-demand skills (`skills/rattle/SKILL.md`, `skills/antt/SKILL.md`) teaching coding agents the exact edit → incremental check → discharge-open-goals loop while forbidding contract weakening.

### Documented Caveats in `anthropics/rattle`
- **Single Platform / No GPU:** Strictly **x86-64 Linux CPU only** — no Windows, no macOS / Apple Silicon, no ARM, no WebAssembly, and **no GPU compute/shader model**.
- **Heavy Bootstrap Cost:** Bootstrapping from source requires **12 CPU cores, 32 GiB RAM, and 4–6 hours**.
- **Unmaintained Preview & TCB Gaps:** Explicitly labeled unmaintained (no contributions accepted, no security audit, known proof holes, trusted frontend→IR translation, unaudited FFI). Compiling with `--unproved` bypasses all proof obligations and carries **zero memory-safety guarantees**.

---

## 2. Head-to-Head Engineering Matrix: Rattle vs. Schrimp v0.5

| Dimension | Anthropic Rattle (`anthropics/rattle`) | Schrimp (`.smp` v0.5.0) | Engineering Takeaway |
| :--- | :--- | :--- | :--- |
| **Primary Bet** | End-to-end machine-code mathematical proof (`AnTT` + `x86-model`) | Machine-compact AI syntax + zero-lifetime MVS + unified 3-tier GPU + capability security | Complementary bets; Schrimp targets practical cross-platform + GPU software today. |
| **Target Platforms** | x86-64 Linux only | **Windows x64, macOS arm64, Linux x64, Wasm+SIMD128** (3-OS CI + prebuilt releases) | Schrimp ships today on desktop/web/mobile silicon. |
| **GPU Execution** | None | **3-tier GPU:** WGSL, PTX 8.4, AMDGPU, Metal 3.2/4.0, `Tex2D`, `@soa`, `@diff` AD, subgroups, `gpu_graph`, `@verify` | Essential for video, 3D, and ML workloads where CPU-only languages cannot compete. |
| **Ownership & Ergonomics** | Polonius borrow checker + dependent types (`requires`/`ensures`) | Zero-lifetime MVS (`noalias`) + `Arena`/`DenseArena` + opt-in `@linear` + `Signal` + `supervise` | Rattle maximizes mathematical rigor; Schrimp minimizes AI retry spirals and lifetime/tactic token burn. |
| **Verification Architecture** | Full Cubical theorem proving (`AnTT`); `--unproved` drops safety | **Progressive ladder:** `3 ms` Salsa static checks → sealed specs → seeded DST swarm (`--dst`) → CPU-vs-GPU oracle → opt-in `@verify` (`.smt2`/`.lean`) | Schrimp avoids the 4–6 hour full-proof wall while preserving a smooth path to formal verification. |
| **Security & Sandboxing** | Memory/functional proofs; FFI & ambient OS I/O unaudited | **Zero ambient authority** (`CAP001–003`, `Schrimp.toml` ceilings, `sealed spec`, `180/180` EVLA mutants caught) | Functional proof does not stop supply-chain key exfiltration; capabilities do. |
| **Token Economics** | Verbose Rust-like syntax + heavy proof terms | **Compact Wire Mode** (`16–36%` fewer tokens) + **XGrammar 2** token pruning | Schrimp is built for token-budget efficiency on off-the-shelf models. |
| **Build & Iteration Speed** | 4–6 hr bootstrap (12 cores / 32 GB RAM); <100 ms incremental goal | ~25 s source build, ~1 MB binary, **`3.14 ms`** incremental check (110k LOC), **`1.05 ms`** VM hot-reload, `9 ms` CAS hit | Schrimp delivers sub-10 ms agent feedback loops on everyday laptops today. |
| **Polyglot Interop** | Standalone x86-64 Linux ELF binaries | Wasm+SIMD128, C99 parser (zero `libclang`), zero-copy PyTorch/NumPy DLPack wheels, WIT plugins | Schrimp integrates incrementally into JS/Python/C/Rust apps (verified live in PatchWork). |

---

## 3. Three High-Leverage Ideas to Adopt Immediately in Schrimp v0.6

Rather than abandoning Schrimp's 3-OS/GPU/zero-lifetime strengths to rebuild a 32 GB theorem prover, we adopt **Rattle's three highest-ROI architectural innovations** cleanly into Schrimp's fast incremental compiler:

### Upgrade 1: Turnkey AI Agent Workflow Pack (`AGENTS.md`, `CLAUDE.md`, `skills/*/SKILL.md`, `smp init --agent`)
- **Why Rattle got this right:** Putting concise, universal rules in root `AGENTS.md`, a minimal `CLAUDE.md` bridge, and modular on-demand procedures in `skills/<name>/SKILL.md` gives off-the-shelf coding agents an immediate, low-token playbook — including explicit **anti-reward-hacking rules** (never weaken `sealed spec`, never delete `req` or `@verify`).
- **Schrimp v0.6 Design:**
  - Ship root `AGENTS.md`, `CLAUDE.md`, `skills/schrimp/SKILL.md`, and `skills/schrimp-gpu/SKILL.md` in `bchenner/schrimp` (and publish `/agents.md` and `/skill.md` alongside `/spec.md` & `/llms.txt` on `schrimp.pages.dev`).
  - Add **`smp init --agent [dir]`** to the compiler CLI so any new or existing project can scaffold `Schrimp.toml`, `AGENTS.md`, `CLAUDE.md`, and `skills/schrimp/SKILL.md` in a single command.

### Upgrade 2: Proof-Discharged Static CPU Bounds-Check Elimination (`@verify(bounds)`, `@total`, `BND001`, `TOT001`)
- **What Rattle proved with `Vec::at`:** Using `requires { index < length self.now }` to eliminate runtime bounds checks statically turns safety contracts into a *performance win*, not a tax.
- **Avoiding Rattle's `--unproved` Trap (Soundness-First Design):**
  - Rattle's `--unproved` flag turns off proofs while keeping `unsafe` pointer dereferences, risking silent memory corruption.
  - Schrimp v0.6 takes a **strictly sound** approach:
    1. **Static Linear Range Prover (`compiler/src/verify_bounds.rs`):** Extracts facts from `req` clauses (`idx < xs.len`, `n <= xs.len`, `xs.len == ys.len`, `xs.len >= K`, `lo <= hi && hi <= xs.len`), `for i in 0..end` loops, `if i < xs.len { ... }` path-sensitive guards, `Index[N]` bounded types, and fixed `[T; N]` array lengths, computing transitive equality & inequality closure (`a.len == b.len ∧ i < a.len ⇒ i < b.len`).
    2. **Hard Compile-Time Refusal (`BND001` & `TOT001`):**
       - On any CPU `fn` marked **`@verify(bounds)`** (or **`@total`**), **every** slice/array indexing site `arr[idx]` must be statically proved `0 <= idx < arr.len`; any unproved index emits **`BND001`** with exact byte span and actionable fix suggestion and refuses to compile.
       - On **`@total`** (or `@verify(total)`), the compiler additionally enforces guaranteed termination and panic-freedom (`TOT001`: bans unbounded `while`/`loop` and explicit `panic`/`abort` calls, while requiring all index accesses to be statically proved!).
    3. **Zero-Overhead Release Codegen (`--release`) With Sound Boundary Enforcement:**
       - Index accesses proved purely from **internal loop/branch invariants** (`for i in 0..xs.len`, `if idx < xs.len`) emit `unsafe { *arr.get_unchecked(idx) }` with **zero runtime checks anywhere**.
       - Index accesses proved via **`req` preconditions** emit `unsafe { *arr.get_unchecked(idx) }` inside the body/loop AND retain **one single entry-boundary `assert!(req_expr)`** even in `--release`, ensuring **zero inner-loop overhead AND 100% memory safety even against hostile FFI/Wasm/Python callers** (no `--unproved` corruption hole!).
       - Unproved index accesses in ordinary functions remain 100% bounds-checked.
    4. **Formal Proof Certificate Export:** `smp verify` exports `QF_LIA` `.smt2` and zero-Mathlib Lean 4 `.lean` proof certificates for **both** CPU `@verify(bounds)` functions and GPU `@verify(drf, uniform, bounds)` kernels.

### Upgrade 3: `AnTT`-Inspired Opaque-by-Default Declaration-Level Proof Certificate Cache (`.schrimp-cache/v1/proofs/`)
- **Why `AnTT` scaled to 230k theorems:** Opaque-by-default definitions mean changing a helper's *body* never invalidates callers' proofs as long as its signature/contract is unchanged, and every declaration's proof result is cached independently by content hash.
- **Schrimp v0.6 Design:**
  - For every verified CPU `fn` or GPU `gpu fn`, compute a **span-free, comment-free canonical proof key (`proof_key_sha256`)** via our FIPS 180-4 SHA-256 (`sha256.rs`) over:
    `(proof_schema_v1, fn_name, attrs, typed_params, ret_type, contracts, canonical_body_ast, callee_opaque_sig_hashes)`.
  - Notice **opaque callees:** callee dependencies contribute ONLY their interface/contract hash (`sig_sha256`), NOT their body! Editing comments, formatting, sibling functions, or an opaque helper's implementation body yields **instant `<0.5 ms` proof cache hits** for every unchanged `@verify` function.
  - Store serialized proof status + `.smt2` + `.lean` certificates under `.schrimp-cache/v1/proofs/<proof_key_sha256>.proof`, reporting `"proof_cache": {"hits": ..., "misses": ...}` and `"proof_key_sha256"` in `smp verify` JSON output and `smp cache status`.

---

## 4. Verification Criteria for v0.6

1. `smp init --agent <dir>` scaffolds `Schrimp.toml`, `AGENTS.md`, `CLAUDE.md`, and `skills/schrimp/SKILL.md` cleanly with zero external dependencies.
2. `examples/v06_rattle_upgrades.smp` passes `smp check`, `smp test`, `smp test --dst --seed=42`, `smp verify --emit-dir=...`, and `--release` codegen verifiably emits `get_unchecked` for proved sites with **zero inner-loop bounds checks** while keeping entry `req` asserts intact.
3. `examples/bad_v06_bounds.smp` is deterministically rejected with `BND001` (unproved index under `@verify(bounds)`) and `TOT001` (unbounded `while` loop under `@total`).
4. Cold vs. warm `smp verify` (and body-only sibling edits) demonstrates **100% opaque declaration-level proof cache hits** (`cache_hits == N`, `cache_misses == 0`) with sub-millisecond verification time.
5. 3-OS GitHub Actions CI (`macos-latest`, `ubuntu-latest`, `windows-latest`) passes 100%, and `https://schrimp.pages.dev` serves Track 16, `/agents.md`, `/skill.md`, and updated checklist/docs at HTTP 200.
