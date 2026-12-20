# Track 6: Pretraining Gravity, Syntax/Token Economics & Ecosystem Interop

**Core Thesis:** A new systems/GPU language with zero organic pretraining corpus can still match or exceed mainstream languages in AI-agent productivity—*provided* it deliberately exploits **syntax-similarity transfer**, designs its grammar and type system for **sub-millisecond prefix checking and compiler-in-the-loop RL**, adopts **delimiter-explicit, BPE-aligned syntax**, and ships **zero-friction C, Python/PyTorch, and Rust interop** inside a single deterministic binary.

---

## 1. Overcoming Zero Pretraining ("Pretraining Gravity")

### 1.1 Empirical Reality on Low-Resource & Unseen Languages
Pretraining exposure creates steep accuracy cliffs on low-resource languages ([MultiPL-E, arXiv:2208.08227](https://arxiv.org/abs/2208.08227)), where models frequently hallucinate keywords or bleed Python/C semantics into unfamiliar syntax. However, recent 2025–2026 studies isolate *why* this happens and how to break it:

- **The Implementation Fidelity Gap:** In *Syntax Without Semantics* ([COLM 2026, arXiv:2605.15607](https://arxiv.org/abs/2605.15607)), researchers trained and evaluated LLMs on *PyLang* (a language with 0% pretraining presence). Fine-tuning rapidly taught valid syntax, and probing showed internal algorithmic representations converged nearly identically to Python ($\text{CKA} > 0.97$, correct algorithm chosen ~80% of the time)—yet Python still outperformed PyLang by **up to 19%**. The bottleneck is *output realization* into alien syntax, not algorithmic reasoning.
- **Syntax-Similarity Transfer & Spec-Driven Benchmarks:** Conversely, **SWE-AGI** ([arXiv:2602.09447](https://arxiv.org/abs/2602.09447)) evaluated frontier agents building complete multi-file systems (parsers, interpreters, SAT solvers) in **MoonBit**—a low-resource, Rust/TS-adjacent language with flattened top-level syntax, mandatory top-level signatures, and an AI-oriented `moon doc` symbol lookup CLI. Frontier agents solved **86.4%** (`gpt-5.3-codex`, 19/22) and **68.2%** (`claude-opus-4.6`, 15/22) of complex spec-driven tasks despite scarce pretraining data. Trajectory analysis showed that at repository scale, **code reading and symbol navigation**—not raw syntax emission—became the dominant bottleneck.
- **Grammar Prompting:** Augmenting few-shot examples with minimal Backus-Naur Form (BNF) grammar slices lets LLMs predict a task-specific sub-grammar before generating unseen DSL code ([Wang et al., arXiv:2305.19234](https://arxiv.org/abs/2305.19234)).

**Design Implication:** Novelty budget must be spent on *semantics* (memory/GPU safety), not alien surface syntax. Staying within the Rust/TypeScript/Python lexical family minimizes the Implementation Fidelity Gap from day one, while a compact (<4k-token) single-file language spec + built-in symbol-query CLI (`lang doc`) bridges zero-shot context gaps.

### 1.2 Grammar-Constrained & Type-Constrained Decoding
Inference-time masking eliminates entire classes of low-resource hallucinations when integrated properly with serving engines:

- **Grammar-Constrained Decoding (CFG):** Early engines like Outlines suffered heavy CPU compilation stalls (380–1,200 ms TTFT on complex schemas). Modern engines solved this: **XGrammar** ([arXiv:2411.15100](https://arxiv.org/abs/2411.15100)) partitions >99% of tokens as context-independent via pushdown-automata caching (with XGrammar 2 cutting compile times to ~10 ms and achieving **<6%** end-to-end overhead when overlapped with GPU execution in vLLM/SGLang). **LLGuidance** ([JSONSchemaBench, arXiv:2501.10868](https://arxiv.org/abs/2501.10868)) reaches ~50 µs/token mask latency, and **SynCode** ([arXiv:2403.01632](https://arxiv.org/abs/2403.01632)) precomputes offline DFA mask stores for full PL CFGs.
- **Type-Constrained Decoding (Live Prefix Type-Checking):** Mündler et al. ([PLDI 2025, arXiv:2504.09246](https://arxiv.org/abs/2504.09246)) scaled sound prefix-automata + inhabitable-type search to TypeScript across 2B–34B models. Results: **>50% reduction** in compilation/type errors (up to ~70%), **`pass@1` gains of +3.5% (synthesis), +5.0% (translation), and +37.0% (repair)**, with **99.4%** of tokens resolved in a single sample-and-check iteration and a **34.0% median runtime overhead** (19.9%–59.5%).
- **The CoT Degradation Caveat:** Applying rigid grammar masks from token 0 degrades multi-step reasoning because models lose their free-text scratchpad ([Tam et al., EMNLP 2024, arXiv:2408.02442](https://arxiv.org/abs/2408.02442)). **Required pattern:** keep reasoning/CoT tokens unconstrained and activate CFG/type masks strictly inside code-emission spans (via structural tags or fenced blocks).

### 1.3 Compiler-in-the-Loop Synthetic Data & RL Post-Training
A new language does not need billions of human GitHub lines to obtain strong open-weights coding models (7B–32B):

- **Semi-Synthetic Knowledge Transfer (MultiPL-T):** Translating high-resource Python repositories into a target language and filtering strictly via compiler + synthesized unit tests doubled to tripled low-resource `pass@1` (e.g., StarCoderBase-15B OCaml ~6.9% $\to$ ~20%, Racket ~11.8% $\to$ 21.0%) and even transferred weak-to-strong onto CodeLlama-34B ([Cassano et al., arXiv:2308.09895](https://arxiv.org/abs/2308.09895)).
- **Multi-Turn RLVR with GRPO:** Group Relative Policy Optimization drops PPO's critic network (saving 35–50% VRAM) and trains directly against deterministic compiler/test/profiler rewards. **Kevin-32B** ([arXiv:2507.11948](https://arxiv.org/abs/2507.11948)) applied multi-turn RLVR over CUDA compiler traces and KernelBench speedups, lifting QwQ-32B CUDA correctness from **~56% to 82%+**—and crucially proved that **serial compiler-feedback refinement turns scale better than parallel best-of-$N$ sampling**.

| Lever | Mechanism | Empirical Impact | Cost / Prerequisite |
| :--- | :--- | :--- | :--- |
| **Syntax Transfer + Spec Pack** | Familiar Rust/TS keywords + <4k-token spec + `doc` CLI | Up to **86.4%** on spec-driven systems (SWE-AGI); avoids 19% unseen-syntax drop | Disciplined surface syntax; zero exotic sigils |
| **CFG Constrained Decoding** | XGrammar 2 / LLGuidance token bitmask inside code spans | 100% parse validity; **<6%** E2E latency with GPU overlap | LL(1)/LR(1) context-free grammar (no indentation lexer hacks) |
| **Type-Constrained Decoding** | Prefix automata + inhabitable-type search | **>50%** fewer compile errors; **+37%** repair `pass@1` | Decidable, bidirectional/local prefix type checker; ~34% overhead |
| **MultiPL-T + Multi-Turn RLVR** | Python/Rust translation + GRPO on compile/test/perf rewards | **2–3×** low-resource `pass@1`; **56% $\to$ 82%+** GPU kernel correctness | Fast (<100 ms) sandboxed compiler + deterministic GPU/CPU test harness |

---

## 2. Syntax, Edit Precision & BPE Token Economics

### 2.1 BPE Tokenization Mechanics
LLMs view source code through BPE vocabularies (`o200k_base`, `cl100k_base`, Llama-3) whose pre-tokenization regexes split punctuation clusters while keeping frequent English/Python/JS/Rust keywords as single tokens. Dense punctuation (`::<`, `&'a mut`, `|x| ->`) fractures into character-level tokens, inflating context burn and causing multi-turn coding agents in Rust/Java to spend **1.2×–1.57× more output tokens** than Python for equivalent tasks (combining syntax verbosity and compile-repair churn).

| Language | Block Style | Punctuation Density | BPE Token Efficiency | Search/Replace Edit Reliability | Token/Error Driver |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Python** | Indentation | Low | **Best** (1.0× baseline) | Fragile on deep nesting (space/tab drift) | Low syntax cost; runtime type bugs |
| **TypeScript** | Braces `{}` | Medium-High | Moderate | Good (clear anchors) | Generic angle brackets `Record<K, V>` |
| **Go** | Braces `{}` | Medium | Moderate-Low | **High** (`gofmt` canonicalization) | Boilerplate repetition (`if err != nil`) |
| **Rust** | Braces `{}` | **Very High** | Lowest (~1.3×–1.5×) | Moderate (brace/lifetime churn) | Lifetimes `'a`, turbofish `::<>`, borrow fights |
| **Target Design** | **Braces `{}` + `fmt`** | **Low-Medium** | **Near-TS (~1.1×)** | **Highest** (braces + canonical AST) | Familiar single-token keywords; zero sigil soup |

### 2.2 Braces vs. Indentation, Canonical Formatting & Compact Wire Views
- **Why Braces Beat Indentation for Agents:** While indentation saves tokens during raw generation, Aider and SWE-bench evaluations show indentation drift is a leading cause of failed search/replace and unified-diff hunks—forcing harnesses to build fuzzy whitespace fallbacks. Explicit `{}` blocks survive minor whitespace mistakes, enable deterministic AST-aware patching, and allow **context-free CFG decoding** without stateful `INDENT`/`DEDENT` stacks.
- **Canonical Formatting + Lossless LLM Wire Mode:** Enforcing one zero-config formatter (`lang fmt`, like `gofmt`/`rustfmt`) collapses stylistic entropy and eliminates formatting-driven diff failures. Crucially, *The Hidden Cost of Readability* ([arXiv:2508.13666](https://arxiv.org/abs/2508.13666)) demonstrated across 4 languages and 10 LLMs that stripping non-essential whitespace/blank lines cuts **input tokens by 24.5%** (and **output tokens by up to 36.1%**) with negligible `pass@1` loss. Because braced syntax is whitespace-independent, our toolchain can offer a **lossless compact wire mode** for agent context injection and auto-format back for human review—a trick impossible to apply cleanly to Python.

### 2.3 Local Reasoning: Types, Signatures, and Imports
Language features loved for human brevity often poison LLM accuracy:
- **Local + Bidirectional Type Checking over Global Hindley-Milner:** Global inference propagates a single LLM hallucination into distant, cryptic unification errors. Bidirectional local checking (mandatory types on top-level `fn`/`struct`/`kernel` boundaries, inferred inside bodies) bounds errors to the exact expression node, improves multi-turn self-repair, keeps top-level file skeletons **KV-cache friendly** (MoonBit's flat-structure principle), and makes **prefix type-constrained decoding** tractable.
- **Explicit Imports & Qualified Paths:** Ban wildcard/ambient imports (`from x import *`). Explicit imports convert hallucinated symbols into deterministic `UnresolvedSymbol` diagnostics with exact candidate paths that agents fix in one turn.
- **BPE-Friendly Lexical Rules:** Use established single-token keywords (`fn`, `let`, `mut`, `struct`, `enum`, `match`, `return`, `import`, `pub`, `kernel`), prefer `[T]` or `Foo(T)`/`Foo<T>` cleanly without Rust's `::<T>` turbofish ambiguity, and avoid multi-character custom operator sigils (`<|>`, `'a`, `@builtin` spam).

---

## 3. Real-World Ecosystem Interop & Adoption

A new language dies in isolation unless it can consume C/CUDA libraries on day one and drop seamlessly into existing Python/PyTorch and Rust stacks.

### 3.1 Zero-Cost C ABI FFI (The Zig + Aro Blueprint)
- **Avoid Rust `bindgen` Friction:** `bindgen` requires a heavy external `libclang` installation, `build.rs` glue, and yields raw `unsafe` pointer wrappers.
- **Adopt Zig's Built-In C Translator Model:** Zig's `translate-c` (now cleanly hosted in the build pipeline via `std.Build.Step.TranslateC` and powered by **Aro**, a lightweight native C compiler frontend with zero LLVM/`libclang` dependency) parses `.h` headers directly into readable, inspectable native definitions with **zero-cost `extern struct` layout equivalence**. For a GPU/systems language, first-class C header ingestion gives instant zero-overhead access to POSIX, BLAS/LAPACK, CUDA Driver/Runtime (`cuda.h`), ROCm/HIP, Vulkan, and `libtorch` C shims.

### 3.2 Frictionless Python & PyTorch Extension Generation
Shipping custom CPU/GPU kernels into Python/PyTorch has historically suffered from an $N \times M$ wheel build matrix (CPython minor versions $\times$ `libtorch` C++ ABI breaks). In 2025–2026, three standards solve this permanently:
1. **DLPack (`__dlpack__`) for $O(1)$ Zero-Copy Tensors:** Passing a `torch.Tensor`, NumPy array, or JAX array via `DLManagedTensor` transfers raw CPU/GPU pointers, strides, dtypes, and stream sync handles in constant time with zero memory copy.
2. **PyTorch LibTorch Stable C ABI (`STABLE_TORCH_LIBRARY` / `torch::stable::Tensor`):** Decouples custom CPU/CUDA operators from unstable `at::Tensor` C++ internals, enabling forward-compatible `torch.library` registration and `torch.compile` integration.
3. **Python Limited API (`Py_LIMITED_API` / `abi3`):** Produces a single wheel compatible across Python 3.10+ without recompiling per minor release.

**Compiler-Native Advantage:** Rather than forcing agents to hand-configure `CMakeLists.txt` + `nanobind` or `Cargo.toml` + `PyO3` + `maturin` + `pyo3-dlpack`, the compiler should support declarative `@py_export` and `@torch_op` attributes that emit a single **dual-ABI-stable (`abi3` + `STABLE_TORCH_LIBRARY` + DLPack)** Python wheel in one command (`lang build --python`).

### 3.3 Rust Interop & Single-Tool Hermetic Builds
Because Rust intentionally leaves `#[repr(Rust)]` unstable (and `crABI` remains experimental; `abi_stable` is Rust-to-Rust only), production interop with Rust uses a **safe C-ABI + metadata bridge** (following **Diplomat**, **UniFFI**, and **Interoptopus**): the compiler emits a C header plus a thin, safe, idiomatic Rust crate (mapping slices, `Result`, and owned handles with zero-copy FFI).

| Interop / Build Layer | Best-in-Class Precedent | Pitfall to Avoid | Recommended Target Architecture |
| :--- | :--- | :--- | :--- |
| **C / CUDA / System FFI** | Zig `translate-c` + Aro | `libclang` runtime dependency (`bindgen`) | Bundled lightweight C header parser; native C-layout `extern struct` |
| **Python / PyTorch Ops** | Mojo MAX ops; `nanobind` + `STABLE_TORCH_LIBRARY` + DLPack | `setup.py`/CMake boilerplate; C++ ABI lock-in | Built-in `@py_export`/`@torch_op` emitting `abi3` + DLPack + `STABLE_TORCH_LIBRARY` wheels |
| **Rust Interop** | Diplomat / UniFFI / `cxx` | Relying on unstable Rust ABI or manual `unsafe` glue | Auto-emit `.h` + safe zero-copy Rust wrapper crate from exported module AST |
| **Build & Package Manager** | Cargo DX + Zig `build.zig.zon` + `uv` speed | Multi-tool splits (`pip`+`cmake`+`nvcc`+`clang`) | Single static binary (`build`, `test`, `check`, `fmt`, `doc`, `bench`), content-addressed lockfile, structured JSON diagnostics |

For AI agents specifically, a **single hermetic CLI** (bundling compiler, formatter, linker/cross-compiler, package manager with cryptographic hashes like `build.zig.zon`, and machine-readable JSON diagnostics) eliminates environment-setup thrashing—historically one of the highest failure modes in autonomous coding loops.

---

## 4. Strategic Recommendations Blueprint

1. **Minimize Syntax Novelty:** Stay inside the Rust/TypeScript lexical family (`fn`, `let`, `struct`, `match`, `{}`) to harness cross-lingual transfer and avoid the ~19% unseen-syntax fidelity penalty.
2. **Design an LL(1)/LR(1) Braced Grammar + Canonical Formatter:** Unlocks <6% latency CFG decoding (XGrammar 2 / LLGuidance), high search/replace reliability, and a lossless ~24.5% token-saving compact wire mode for LLM context windows.
3. **Mandate Top-Level Type Signatures + Local Bidirectional Typing + Explicit Imports:** Localizes compiler errors for multi-turn agent repair, accelerates KV-cache code navigation, and makes live **type-constrained decoding** fast and sound.
4. **Ship a 3-Tier Bootstrapping Kit at v0.1:** (a) a <4k-token canonical spec + `lang doc` symbol query CLI for frontier models; (b) a MultiPL-T translator + test filter over Python/Rust/CUDA corpora; and (c) a <100 ms sandboxed compiler + profiler harness for multi-turn GRPO/RLVR post-training of open-weights 7B–32B specialists.
5. **Make Interop a Compiler Target, Not a Library Ecosystem:** Ship native C header ingestion, one-command `abi3` + DLPack + `STABLE_TORCH_LIBRARY` Python/PyTorch wheel generation, and auto-generated safe Rust bindings inside one hermetic CLI.

---

## References
- Cassano et al., *MultiPL-E: A Scalable and Extensible Approach to Benchmarking Neural Code Generation*, [arXiv:2208.08227](https://arxiv.org/abs/2208.08227)
- Wang et al., *Grammar Prompting for Domain-Specific Language Generation with Large Language Models*, [arXiv:2305.19234](https://arxiv.org/abs/2305.19234)
- Cassano et al., *MultiPL-T: Knowledge Transfer from High-Resource to Low-Resource Programming Languages*, [arXiv:2308.09895](https://arxiv.org/abs/2308.09895)
- Ugare et al., *SynCode: LLM Generation with Grammar Augmentation*, [arXiv:2403.01632](https://arxiv.org/abs/2403.01632)
- Tam et al., *Let Me Speak Freely? A Study on the Impact of Format Restrictions on LLM Performance*, EMNLP 2024, [arXiv:2408.02442](https://arxiv.org/abs/2408.02442)
- Dong et al., *XGrammar: Flexible and Efficient Structured Generation Engine for LLMs*, [arXiv:2411.15100](https://arxiv.org/abs/2411.15100)
- Geng et al., *JSONSchemaBench: A Rigorous Benchmark of Structured Outputs for Language Models*, [arXiv:2501.10868](https://arxiv.org/abs/2501.10868)
- Mündler et al., *Type-Constrained Code Generation with Language Models*, PLDI 2025, [arXiv:2504.09246](https://arxiv.org/abs/2504.09246)
- Baronio et al., *Kevin: Multi-Turn RL for Generating CUDA Kernels*, [arXiv:2507.11948](https://arxiv.org/abs/2507.11948)
- *The Hidden Cost of Readability: How Code Formatting Silently Consumes Your LLM Budget*, [arXiv:2508.13666](https://arxiv.org/abs/2508.13666)
- IDEA et al., *SWE-AGI: Benchmarking Specification-Driven Software Construction with MoonBit*, [arXiv:2602.09447](https://arxiv.org/abs/2602.09447)
- Kumar et al. (AWS AI Labs), *Syntax Without Semantics: Teaching LLMs to Code in an Unseen Language*, COLM 2026, [arXiv:2605.15607](https://arxiv.org/abs/2605.15607)
