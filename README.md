# Schrimp (`.SMP`)

**Maximum meaning. Minimum tokens. Native CPU & GPU speed.**

Schrimp is an experimental programming language designed from the ground up for **AI coding agents**—optimized purely for **machine compactness**, **near-zero bug rates**, and **Rust/CUDA-class hardware speed**, with human readability treated as a non-factor.

---

## Why Schrimp?

For 70 years, every programming language was a compromise between **human brains** and **silicon chips**. Slow features like garbage collectors, loose dynamic typing, and wordy boilerplate exist mostly to spare human fingers and memory.

Schrimp asks a different question: **what should a language look like when off-the-shelf AI models write it and modern CPUs + GPUs execute it?**

- **Machine-Compact for Off-the-Shelf AI:** Dense, unambiguous, brace-delimited syntax built around familiar single-token keywords—zero whitespace ceremony, zero formatting waste, and one canonical way to write every construct so agents use fewer tokens and make fewer edit mistakes.
- **Rust-Class CPU & GPU Speed (Without Rust's Lifetime Tar Pit):** Simple "one writer at a time" ownership rules deliver full native compiler optimizations and zero garbage collection without forcing agents into lifetime-annotation loops or silent `.clone()` slowdowns.
- **First-Class GPU Execution:** Unified host + GPU programming with progressive abstraction (safe high-level tiled operations by default, dropping down to explicit warp/hardware control only when needed) plus a deterministic CPU simulator so agents can test GPU code anywhere.
- **Built-In Trust & Permissions:** Because humans don't hand-read generated code, Schrimp enforces explicit capability permissions (no hidden filesystem, network, or secret access), sealed behavior specs, deterministic replay, and automated multi-tier verification.
- **Real-World Interop:** Designed to call existing C, OS, CUDA/Vulkan, and Python/PyTorch libraries directly rather than living on an isolated island.

---

## Proving Ground

Rather than stopping at toy algorithm benchmarks, Schrimp's first real-world proving ground is **porting core engines of a forked desktop AI video studio (PatchWork)** slice-by-slice—benchmarking runtime speed, GPU throughput, RAM/VRAM usage, binary size, and AI token/error efficiency head-to-head against the original stack.

---

## Live Site & Docs

- **Website & Docs:** [https://schrimp.pages.dev](https://schrimp.pages.dev)
- **Raw AI Agent Spec (`<4k` tokens):** [https://schrimp.pages.dev/spec.md](https://schrimp.pages.dev/spec.md) · [`/llms.txt`](https://schrimp.pages.dev/llms.txt)

## Repository Contents

- [`SPEC.md`](SPEC.md) — Compact v0.4 `.SMP` language specification for off-the-shelf AI models
- [`CHECKLIST.md`](CHECKLIST.md) — Living master research-to-execution checklist + real engineering discoveries log
- [`MASTER-PLAN.md`](MASTER-PLAN.md) — Synthesized architecture, phased roadmap, evaluation arena (EVLA), and core guardrails
- [`site/`](site/) & [`scripts/build-site.mjs`](scripts/build-site.mjs) — Zero-dependency static landing page & searchable docs generator
- [`research/`](research/) — 11-track foundational & competitive research dossier:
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

---

## Status

**Schrimp v0.4.0 — Generics, Generational Arenas, `@linear` Handles, Deterministic Simulation Testing, `@shared` GPU Tiles & 4K60+ NV12 Video.**

What works right now in [`compiler/`](compiler/) (pure zero-dependency Rust, ~760 KB binary, tested across **macOS Apple Silicon, Windows, and Linux** in GitHub Actions):
- **~1–2 ms `smp check --json`** with multi-file `use mod::{sym}` resolution (`MOD001` cycle check, `IMP002`/`IMP003` visibility), **trait-bounded generics** (`struct Pair[A, B]`, `fn clamp_val[T: Ord + Copy]`), Mutable Value Semantics (`OWN001–004`), **opt-in `@linear` resource safety (`LIN001–004`)**, zero ambient authority (`CAP001–003` with `Schrimp.toml` capability ceilings), sealed specs (`SPEC001–006`), GPU safety (`GPU001–004` including 16 KB portable `@shared` floor), and contextual keywords.
- **Generational `Arena[T]` + `Id[T]` & Deterministic Simulation Testing (`smp test --dst --seed=N`):** 8-byte `NonZeroU32` niche-optimized handles with ABA retirement + virtualized seeded `Clock` & SplitMix64 `Rng` capabilities for 100% reproducible replay.
- **Built-in `Vec2`/`Vec3`/`Vec4` + trig/math stdlib + `@gpu_helper` + 2D `@workgroup(16, 16)` + `@shared` workgroup tiles** running identically across CPU/Wasm and real Vulkan/DX12/Metal GPUs—powering a fused NV12 BT.709→RGB color-grading kernel hitting **207.6 FPS @ 1080p** and **67.0 FPS @ 4K UHD** on integrated Intel UHD Graphics!
- **Deterministic zero-LLM `schrimp fix --apply-safe --json`** repairing `MachineApplicable` spans (`OWN003` missing `mut`, Go 1.26-inspired `@fix_inline` API migrations).
- **Multi-target compilation from one `.smp` file:** native binaries, Python `ctypes` + `lib*.{dll,dylib,so}` (`--target=py`), WebAssembly with `+simd128` & static bounds-check hoisting (`--target=wasm --release`), portable WGSL compute shaders (`--target=wgsl`), and stable WebAssembly Component Model plugin interfaces (`--target=wit`).
- **Polyglot app superpowers:** built-in reactive `Signal[T]` state, Erlang/Elixir-inspired `supervise { ... } on_err { ... }` crash-isolation boundaries, and companion native `wgpu` (`compiler/gpu-runner/`) DX12/Vulkan/Metal GPU runner with `@ref` differential precision oracle.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
