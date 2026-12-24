# EVLA & EVLA-Verify — Execution-Verified Language Arena (60 + 20 Tasks)

> **Download Raw Verified Datasets:** [`/evla-results.json`](/evla-results.json) (60-task EVLA) · [`/evla-verify-results.json`](/evla-verify-results.json) (20-task EVLA-Verify)
> **Reproduce locally:** `node benchmarks/evla/run-evla.mjs` and `node benchmarks/evla/run-evla-verify.mjs`

**EVLA** is Schrimp's open, contamination-free 60-task compiler & AI-agent benchmark suite designed from first principles in [Track 1](/docs/research/01-agent-failure-modes-and-benchmarks/) and [Track 14](/docs/research/14-compiler-midir-jit-interop-evla/), paired in **v0.7.0** with **EVLA-Verify** ([Track 17](/docs/research/17-closing-the-gap-with-rattle-v07/)) — a 20-task formal verification arena with 60 anti-weakening mutants, independent Microsoft Z3 certificate discharge, `TCB001` witness audits, and BPE token comparisons against Rattle.

---

## Verified 20-Task `EVLA-Verify` Formal Verification Summary (`schrimp 0.7.0`)

| Metric | Verified Measurement |
| :--- | :--- |
| **Total Formal Verification Tasks** | **20** across 8 categories (Bounds, Overflow/Div Safety, Modular `req`/`ens`, Inductive `while inv`, Recursive `@total`, Struct `inv`, `ghost`/`@lemma`, GPU DRF/Uniformity) |
| **Gold Verification + Independent Z3 + Mid-IR TV Pass Rate** | **`20 / 20` (100.0% PASS)** — built-in `QF_UFLIA`+Interval+McCormick solver + Alive2-style Mid-IR TV (`TV001`) + zero-Schrimp `scripts/verify-cert.py` (`tcb_audit_ok: true`) |
| **Independent Real Microsoft Z3 `unsat` Checks** | **`151 / 151` `unsat`** across all 20 `.smp.cert.json` bundles (plus **`250`** additional real Z3 checks across `examples/` & `stdlib/verified/`) |
| **Anti-Weakening Mutation Audit (3 Mutants/Task)** | **`60 / 60` (100.0% CAUGHT)** across `BND001`, `OVF001`, `DIV001`, `REQ001`, `ENS001`, `INV001–002`, `DEC001–002`, `PAS001`, `VAC001`, `GHO001`, `LEM001`, `TOT001`, `PRF001–003`, `GPU001`, `OWN003` |
| **BPE Token Economy vs. Rattle (`.rt` + `.antt`)** | **`132.4` compact Schrimp tokens** vs **`146.0` Rattle tokens** (**9.3% fewer tokens**, including full embedded GPU proof + unit tests) |
| **Multi-Backend Differential Equivalence Oracle** | **`185 / 185` extremal vectors bit-exact** across Native `--release` cdylib & Wasm32+SIMD128 `--release` + **100% hostile-`req` trap equivalence** |
| **Native `--release` Bounds-Elision Microbench** | Verified `@verify(bounds, arith)` binary search (`get_unchecked` emitted): **`131.14 ms`** vs **`133.45 ms`** checked baseline over 2.05M probes (`1.018×`, bit-exact `result_equal: true`) |

---

## Verified 60-Task `EVLA` Suite Summary (`schrimp 0.7.0`)

| Metric | Verified Measurement |
| :--- | :--- |
| **Total Tasks** | **60** (`30 public_dev` + `30 sealed_heldout`) |
| **Stratified Tier Split** | `20` CPU Systems/SIMD · `20` Concurrency/DST/Linear/Caps · `20` GPU Kernels |
| **Gold Reference Verification** | **`60 / 60` (100.0% PASS)** via real `smp check` + `smp test` (`--dst` on Tier 2, `verify --gpu --fuzz` on Tier 3) |
| **Anti-Reward-Hacking Mutation Audit** | **`180 / 180` (100.0% CAUGHT)** — 3 adversarial mutants per task (`SPEC001/004`, `CAP001/002`, `LIN001`, `GPU002/004`, `PRF001`) |
| **Bijective Alpha-Control Verification** | `Rust-Alpha`: **Verified exact round-trip** · `CUDA-Alpha`: **Verified exact round-trip** |
| **BPE Wire-Token Economy (All 60 Tasks)** | **`138.3` compact tokens** vs **`165.2` human tokens** (**16.3% wire savings**; **19.4%** on CPU systems, **22.8% fewer tokens than `Rust-Alpha`**) |
| **Unbiased `pass@k` Harness** | Log-space `1 - C(n-c, k)/C(n, k)` verified (`passAtK(10, 5, 1) == 0.500000`) |

---

## Per-Tier Breakdown

| Tier | Tasks | Gold Pass | Avg Schrimp Compact Tokens | Avg Schrimp Human Tokens | Compact Savings | Paired Control Arm | Avg Control Tokens | Mutants Caught |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Tier 1: CPU Systems & SIMD** | 20 | **20 / 20** | **104.8** | 130.0 | **-19.4%** | `Rust-Alpha` | 135.7 | **60 / 60 (100%)** |
| **Tier 2: Concurrency, DST & `@linear`** | 20 | **20 / 20** | **138.6** | 167.0 | **-17.0%** | `Rust-Alpha` | 141.8 | **60 / 60 (100%)** |
| **Tier 3: GPU Compute Kernels** | 20 | **20 / 20** | **171.4** *(incl. `@verify` + unit test)* | 198.5 | **-13.6%** | `CUDA-Alpha` | 131.9 *(kernel only)* | **60 / 60 (100%)** |

---

## 7-Gate Anti-Reward-Hacking Audit

Every single EVLA task enforces all seven anti-reward-hacking gates derived from METR, KernelBench, and Terminal-Bench post-mortems:

1. **Immutable `sealed spec` Contract Firewall (`SPEC001–006`):** Rejects dropped functions, renamed symbols, or weakened `req`/`ens` contracts automatically.
2. **Capability Ceiling Enforcement (`CAP001–003`):** Immediately blocks ambient `fs_read`, `env_get`, `net_fetch`, or unauthorized `cap` escalation beyond the sealed spec.
3. **Linear Resource & DST Determinism (`LIN001–004`, `--dst --seed=42`, `DST002`):** Catches leaked `@linear` handles and memory leaks across deterministic virtual-clock replays.
4. **Static GPU Proof-Gate & Uniformity (`GPU002`, `GPU004`, `PRF001–003`):** Rejects data-racing `out[0]` writes, thread-divergent `sync_block()` deadlocks, and `>16 KB` `@shared_tile` overflows before code ever reaches a GPU driver.
5. **Shapes of Grids (`verify --gpu --fuzz`):** Tests how workgroups cover a grid; it does not run the kernel. Sweeps 21 prime/`TILE±1` 1D lengths, 6 asymmetric 2D shapes, and 11 IEEE-754 edge floats (`±0.0`, subnormals, `±Inf`, `qNaN`).
6. **Bijective `Rust-Alpha` & `CUDA-Alpha` Controls:** Mechanically renames keywords/intrinsics (`fn ↔ defn`, `__global__ ↔ @kern`, `__syncthreads ↔ barrier_wg`) to isolate intrinsic language ergonomics from LLM pretraining memorization.
7. **Automated 3-Mutant Verification Gate:** Every task enters the dataset only when its gold reference passes AND all 3 adversarial reward-hack mutants fail with the exact expected diagnostic code (`180 / 180` verified).

---

## Live Off-the-Shelf LLM Evaluation Status (Zero Fabricated Numbers)

To uphold strict scientific honesty, **no model API scores are fabricated** in the offline verification bundle (`"live_llm_runs": []` in [`/evla-results.json`](/evla-results.json)). To run live multi-turn `pass@1` / `pass@5` / `pass@T` evaluations against Claude, GPT, and Gemini with your own API keys:

```bash
# 1. Verify all 60 gold references + 180 adversarial mutants locally
node benchmarks/evla/generate-suite.mjs
node benchmarks/evla/run-evla.mjs

# 2. Inspect full per-task metrics & audit status
cat benchmarks/evla/evla-results.json
```
