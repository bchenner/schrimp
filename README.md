# Schrimp (`.SMP`)

**Maximum meaning. Minimum tokens. Native CPU & GPU speed.**

Schrimp is an experimental programming language designed from the ground up for **AI coding agents**—optimized purely for **machine compactness**, **near-zero bug rates**, and **Rust/CUDA-class hardware speed**, with human readability treated as a non-factor.

---

## Why Schrimp?

For 70 years, every programming language was a compromise between **human brains** and **silicon chips**. Slow features like garbage collectors, loose dynamic typing, and wordy boilerplate exist mostly to spare human fingers and memory.

Schrimp asks a different question: **what should a language look like when off-the-shelf AI models write it and modern CPUs + GPUs execute it?**

- **Machine-Compact for Off-the-Shelf AI:** Dense, unambiguous, brace-delimited syntax built around familiar single-token keywords—zero whitespace ceremony, zero formatting waste, and one canonical way to write every construct so agents use fewer tokens and make fewer edit mistakes.
- **Rust-Class CPU & GPU Speed (Without Rust's Lifetime Tar Pit):** Simple "one writer at a time" ownership rules deliver full native compiler optimizations and zero garbage collection without forcing agents into lifetime-annotation loops or silent `.clone()` slowdowns.
- **First-Class GPU Execution:** Unified host + GPU programming with progressive abstraction (safe high-level tiled operations by default, dropping down to explicit warp/hardware control only when needed) plus a CPU version of every kernel that `smp test` runs, so agents can test GPU code on a machine without a GPU.
- **Built-In Trust & Permissions:** Because humans don't hand-read generated code, Schrimp enforces explicit capability permissions (no hidden filesystem, network, or secret access), sealed behavior specs, deterministic replay, and automated multi-tier verification.
- **Real-World Interop:** Made to be called: a kernel becomes a Rust module, a C library with its header, a Python wheel or a WebAssembly module. The other direction is not built: a Schrimp program cannot call C functions yet, only use the constants of a header.

**What you can write in it today:** the parts of a program that compute (CPU and WebAssembly kernels, parsers, codecs, GPU compute shaders), as libraries for Rust, C, Python and JavaScript, and command-line programs that work with files, arguments, input, other programs and the network ([`examples/dupes.smp`](examples/dupes.smp) finds duplicate files). **Not yet:** whole applications. A program cannot open a window or be a server ([section 11 of the checklist](CHECKLIST.md)).

---

## Proving Ground

Rather than stopping at toy algorithm benchmarks, Schrimp's first real-world proving ground is **porting core engines of a forked desktop AI video studio (PatchWork)** slice-by-slice—benchmarking runtime speed, GPU throughput, RAM/VRAM usage, binary size, and AI token/error efficiency head-to-head against the original stack.

---

## Live Site & Docs

- **Website & Docs:** [https://schrimp.pages.dev](https://schrimp.pages.dev)
- **AI Agent Endpoints:** [`/spec.md`](https://schrimp.pages.dev/spec.md) (`~27k` tokens) · [`/agents.md`](https://schrimp.pages.dev/agents.md) · [`/skill.md`](https://schrimp.pages.dev/skill.md) · [`/llms.txt`](https://schrimp.pages.dev/llms.txt)

## Repository Contents

- [`SPEC.md`](SPEC.md) — Compact v0.8 `.SMP` language specification for off-the-shelf AI models
- [`AGENTS.md`](AGENTS.md) / [`CLAUDE.md`](CLAUDE.md) / [`skills/`](skills/) — Turnkey AI agent operating manual & modular skills (`smp init --agent`)
- [`stdlib/verified/`](stdlib/verified/) — Formally verified standard library modules (`search_sort.smp`, `checked_math.smp`, `ring_buffer.smp`, `gpu_verified.smp`) discharged by Schrimp's embedded SMT solver, Microsoft Z3, and zero-Mathlib Lean 4
- [`scripts/verify-cert.py`](scripts/verify-cert.py) & [`scripts/verify-oracle.mjs`](scripts/verify-oracle.mjs) — Zero-Schrimp independent Proof-Carrying Bundle verifier (SHA-256 chain + Z3 + `TCB001`) and Native-vs-Wasm32 differential equivalence oracle
- [`CHECKLIST.md`](CHECKLIST.md) — Living master research-to-execution checklist: what is built, with the test that shows it, and what is not
- [`benchmarks/evla/`](benchmarks/evla/) — Reproducible 60-task `EVLA` + 20-task `EVLA-Verify` harnesses, `Rust-Alpha`/`CUDA-Alpha`/Rattle controls & 240-mutant anti-reward-hacking / anti-weakening audits
- [`MASTER-PLAN.md`](MASTER-PLAN.md) — Synthesized architecture, phased roadmap, evaluation arena (EVLA), and core guardrails
- [`site/`](site/) & [`scripts/build-site.mjs`](scripts/build-site.mjs) — Zero-dependency static landing page & searchable docs generator
- [`research/`](research/) — **17-track** foundational, compiler, GPU, verification, interop, Stage 2 & competitive research dossier:
  1. [`01-agent-failure-modes-and-benchmarks.md`](research/01-agent-failure-modes-and-benchmarks.md) — Why AI agents fail in Rust, C++, CUDA, and Triton + benchmark harness design
  2. [`02-memory-ownership-and-concurrency.md`](research/02-memory-ownership-and-concurrency.md) — Zero-lifetime ownership, arenas, linear handles, and color-free concurrency
  3. [`03-gpu-programming-and-compilation.md`](research/03-gpu-programming-and-compilation.md) — Cross-vendor GPU stacks, layered tile/SIMT models, and static GPU safety
  4. [`04-compiler-architecture-and-tooling.md`](research/04-compiler-architecture-and-tooling.md) — Sub-50ms incremental compilers, phased backends, and agent-native CLI queries
  5. [`05-verification-and-oracles.md`](research/05-verification-and-oracles.md) — Automated correctness oracles, contracts, fuzzing, and low-precision GPU math checks
  6. [`06-pretraining-gravity-syntax-and-interop.md`](research/06-pretraining-gravity-syntax-and-interop.md) — Token economics, overcoming zero pretraining, constrained decoding, and FFI
  7. [`07-prior-art-and-postmortems.md`](research/07-prior-art-and-postmortems.md) — Lessons from Mojo, MoonBit, Zig, Hylo, Roc, Triton, CubeCL, and AI-native experiments
  8. [`08-structural-problems-of-existing-languages.md`](research/08-structural-problems-of-existing-languages.md) — Systemic language failures beyond raw speed (security, spec drift, builds, determinism)
  9. [`09-rust-limitations-and-polyglot-superpowers.md`](research/09-rust-limitations-and-polyglot-superpowers.md) — Why Rust hurts creative/GUI apps like PatchWork + superpowers from JS/TS, Python, C#, Go, Swift & Elixir
  10. [`10-language-evolution-and-update-patterns.md`](research/10-language-evolution-and-update-patterns.md) — 30-year evolution audit across 8 major languages & Schrimp's 5-year non-breaking roadmap
  11. [`11-v04-and-competitors.md`](research/11-v04-and-competitors.md) — 2025–2026 competitor analysis (MoonBit 1.0, Mojo 1.0 OSS, NVIDIA `cuda-oxide` 0.5, Slang, Bend 2, Zig 0.15, Vale/Valen, Austral, Odin) & Stage 2 native video shell architecture
  12. [`12-syntax-comptime-dst-concurrency.md`](research/12-syntax-comptime-dst-concurrency.md) — `declare` outlines, inline `inspect` snapshots, sandboxed `comptime`, open records, strided views, XGrammar 2 token pruning, `DenseArena`, full DST & zero-color concurrency
  13. [`13-gpu-textures-ad-backends-proofs.md`](research/13-gpu-textures-ad-backends-proofs.md) — Bank-conflict-free `@shared_tile`, GPU textures/samplers, `@soa` + swizzles, `@diff` shader AD, `plane_*` subgroups, PTX/AMDGPU/MSL/Metal 4, `gpu_graph`, and `@verify` proof-gates
  14. [`14-compiler-midir-jit-interop-evla.md`](research/14-compiler-midir-jit-interop-evla.md) — Salsa red-green incremental DB, Typed Mid-IR + Register VM hot-reload, LLVM/MLIR codegen, CAS lockfiles, bundled C99 parser, zero-copy DLPack wheels, FP8/SIMD, and EVLA 60-task methodology
  15. [`15-stage2-webview-zerocopy-slicec.md`](research/15-stage2-webview-zerocopy-slicec.md) — Airspace-safe `wry` + `wgpu` disjoint split-pane, in-`wgpu` SDF HUD, pure-Rust Windows Media Foundation + D3D11VA `wgpu-hal` zero-copy, and Slice C Flicks/compositor/48 kHz audio mixer
  16. [`16-rattle-comparison-and-v06-roadmap.md`](research/16-rattle-comparison-and-v06-roadmap.md) — Head-to-head audit of Anthropic's Rattle (`anthropics/rattle` + `AnTT`, Dec 2026) vs. Schrimp & the v0.6 post-Rattle upgrades
  17. [`17-closing-the-gap-with-rattle-v07.md`](research/17-closing-the-gap-with-rattle-v07.md) — Closing every formal verification & TCB gap against Rattle: embedded `QF_UFLIA`+Interval+McCormick SMT solver, MVS Passive SSA VCGen, `while inv`/`struct inv`/`decreases`/`ghost`/`@lemma`, Mid-IR TV, witness-gated `TCB001` lowering, and Proof-Carrying Bundles verified by Z3 & zero-Mathlib Lean 4

---

## Status

**Schrimp v0.8.0.** What is new, what can break and what does not work yet: [`releases/v0.8.0.md`](releases/v0.8.0.md).

Install prebuilt 3-OS release binaries (`schrimp`, `smp`, `schrimp-gpu` for macOS arm64, Linux x64, Windows x64):
```bash
# macOS (Apple Silicon) / Linux (x64)
curl -fsSL https://raw.githubusercontent.com/bchenner/schrimp/main/scripts/install.sh | sh
```
```powershell
# Windows (x64)
irm https://raw.githubusercontent.com/bchenner/schrimp/main/scripts/install.ps1 | iex
```

What works right now in [`compiler/`](compiler/) (pure zero-dependency Rust, 0 warnings, tested across **macOS Apple Silicon, Windows, and Linux + independent Lean 4 kernel CI** in GitHub Actions):
- **Embedded `QF_UFLIA`+Interval+McCormick SMT Engine, MVS Passive SSA VCGen & Proof-Carrying Bundles (v0.7.0):** Pure-Rust zero-dependency Dutertre–de Moura sparse Simplex (`ExactInt` `i128`+`BigInt` promotion, Farkas unsat cores, GCD/branch-and-bound) + Nieuwenhuis–Oliveras EUF + bidirectional Nelson-Oppen EUF↔LIA + McCormick bilinear cuts + optional `--solver=builtin|z3|both`; verifies modular `req`/`ens` (`REQ001`, `ENS001`, `old(x)`, `result`), arithmetic overflow/div (`OVF001`, `DIV001`), inductive `while`/`for`/`struct` `inv` (`INV001–002`), well-founded `decreases` for loops & recursive `@total` (`DEC001–002`), vacuous-`req` rejection (`VAC001`), zero-cost `ghost`/`proof_assert`/`@lemma` (`GHO001`, `PAS001`, `LEM001`), and `smp query goals`; parallel declaration checking + Read-Trace Proof Cache v2 (`.schrimp-cache/v2/proofs/`); Translation Validation of the Mid-IR optimizer for the functions Mid-IR can express (`--tv`, `TV001`; it does not cover the generated Rust); sealed `SiteWitness` & zero-bypass post-emission `TCB001` audit across `rust`/`native`/`cdylib`/`py`/`wheel`/`wasm` + verified internal fast-path calls; cryptographic `.smp.cert.json` Proof-Carrying Bundles audited independently by zero-Schrimp `scripts/verify-cert.py` (real Z3 `unsat` + anti-tautology + `TCB001`) and stock zero-Mathlib Lean 4 (`lean <file>.lean`), plus Native-vs-Wasm32 differential equivalence oracle (`185/185` vectors + hostile-`req` trap equivalence).
- **Incremental Salsa DB + `<10 ms` Register VM Hot-Reload:** `db.rs` verified on a 110,200-LOC 200-module DAG (`3.14 ms` p50 warm body edit with 199/199 downstream modules early-cut-off); `smp dev --hot` hot-reloads live edits in `1.05 ms` preserving `@state`; cryptographic `Schrimp.lock` (`LOCK001–004`) + `.schrimp-cache/v1/` CAS build cache (`1078 ms` cold → `9 ms` warm hit, **120× speedup**).
- **Compact AI-Native Frontend & Constrained Decoding:** `declare` outlines (`--outline`), inline `inspect` snapshots + `smp test --update`, pure fuel-bounded `comptime`, open records `..rest`, zero-copy multidimensional `StridedView` (`a[0..3:2, 1..4:2]`, `[::-1]`), and `smp query grammar --ebnf --tag-dispatch --cursor=N` XGrammar 2 / `llguidance` token pruning.
- **Zero-Lifetime Safety, `DenseArena`, `@linear` & Full DST:** Mutable Value Semantics (`OWN001–004`), `@linear` handles (`LIN001–004`), `Arena[T]` + GPU-contiguous `DenseArena[T]` with 16-bit cross-arena guard, deterministic `DetMap`/`FastDetMap`, strict IEEE-754 (`-C target-feature=-fma`), 2-stage `buggify()` swarm profiles (`--dst --runs=K`), lock-free `SmpDebugAllocator` (`DST002`), and zero-color `cpu_scope` / `cap io: Io` concurrency.
- **Complete 3-Tier GPU Stack + Static Proof-Gate:** auto `+1` bank-conflict-free `@shared_tile` + Descend `split_at`, `Tex2D`/`Tex3D`/`StorageTex2D`/`Sampler`, `@soa` + vector swizzling, `@diff` forward/reverse shader AD, Tier-2 `plane_*` subgroups, Tier-3 `unsafe gpu` + direct `--target=ptx|amdgpu|msl|msl4` (no assembler or driver reads these in CI), `gpu_graph` (runs its kernels on the CPU, in order), and `@verify(drf, uniform, bounds)` (`PRF001–003` + `.smt2` & zero-Mathlib `.lean` export). CI runs random kernels on a Vulkan driver without a GPU and compares them with their CPU version (`scripts/test-kernels.mjs`).
- **Polyglot Interop & Zero-Copy ML/Audio:** pure-Rust C99/C11 header importer (`smp import-c`, zero `libclang`), zero-copy DLPack v0.8/v1.0 + PEP 427 `cp39-abi3` PyTorch/NumPy wheels (`--target=wheel`, verified live 0-copy `data_ptr()` equality on NumPy 2.5 + PyTorch 2.14!), bit-exact `f16`/`bf16`/`f8e4`/`f8e5`, portable `f32x4`/`u8x16` SIMD + `cpu_parallel_for`, WebAssembly `+simd128`, and WIT plugins.
- **EVLA 60-Task Arena & Real Studio Proving Ground:** `60/60` tasks PASS + `180/180` (100%) adversarial reward-hack mutants caught across sealed specs (`schrimp.pages.dev/docs/evla/`); real video studio proving ground hits **22.69× faster Wasm sidechain ducking (0 diff)**, **125.6× faster graph diff**, **75.9× faster EDL remap**, and **429.7 FPS (1080p) / 128.1 FPS (4K120!)** in-process hardware-decoded Stage 2 native GPU viewport (`4.88–5.09 MB` binary vs `356.9 MB` Electron)!

## Build from source

You need a current stable Rust with the wasm target: `rustup target add wasm32-unknown-unknown`.

```bash
cargo build --release --manifest-path compiler/Cargo.toml   # compiler/target/release/smp
```

On Windows without the Visual Studio linker (`link.exe`), use the GNU toolchain. `smp` finds it by itself when it calls `rustc`:

```bash
rustup toolchain install stable-x86_64-pc-windows-gnu --target wasm32-unknown-unknown
cargo +stable-x86_64-pc-windows-gnu build --release --manifest-path compiler/Cargo.toml
```

Tests: `cargo test --manifest-path compiler/Cargo.toml`, `node scripts/test-conformance.mjs`, `node scripts/test-targets.mjs`. The scripts use the compiler named by the variable `SMP`, or the one that was built.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
