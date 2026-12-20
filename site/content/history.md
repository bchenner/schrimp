# 70 Years of Coding Languages (And What Schrimp Learned)

Designing a machine-first programming language without studying 70 years of programming language history guarantees repeating expensive mistakes. Every era taught a concrete lesson baked directly into **Schrimp (`.SMP`)**.

---

## The Seven Eras

| Era | Milestone | What It Proved | What Schrimp Keeps or Avoids |
| :--- | :--- | :--- | :--- |
| **1940s–50s** | **Machine Code & Assembly** | Pure machine compactness gives peak hardware speed—with zero portability and catastrophic crash risk. | **Avoid** targeting raw chip silicon directly; compile from a compact portable IR. |
| **1958** | **LISP** | Code represented as clean, uniform trees ("code as data") is trivial for machines to analyze and transform. | **Keep** an ultra-regular, unambiguous LL(1) structure with zero macro/grammar surprises. |
| **1962** | **APL** | Inventing cryptic 1-character symbols lets you write a program on one line—creating a "write-only" language nobody (not even an off-the-shelf LLM tokenizer!) can reliably edit. | **Avoid** cryptic symbol soup; use short, familiar 1-token keywords + compact stripped formatting. |
| **1972** | **C** | Mapping honestly to flat memory and hardware wins long-term—nearly all modern runtimes still wrap C underneath. Missing safety checks caused ~70% of security vulnerabilities. | **Keep** hardware honesty + day-one C FFI; **eliminate** raw pointer UB in safe code. |
| **1990s** | **Python, JS, Java** | Distribution and ecosystem beat purist language design. Garbage collectors and dynamic types traded 10×–50× speed purely to save human brainpower. | **Drop** human-comfort slowdowns (no GC, no dynamic `any`); **keep** seamless Python/PyTorch interop. |
| **2006–2017** | **LLVM, CUDA, Rust, WebAssembly** | Universal IRs (LLVM) unlock multi-chip speed; Rust proved GC-free safety works; CUDA showed libraries & debuggers matter as much as syntax; WebAssembly proved machine-first binary formats work. | **Keep** Rust-level `noalias` speed, Wasm-style strict sandboxing, and native CUDA/Vulkan/Metal lowering. |
| **2026+** | **Schrimp (`.SMP`)** | For the first time, **AI writes the code and silicon runs it**—removing human readability as a design tax while elevating automated verification and permissions to P0. | Compact wire mode, zero-lifetime ownership, explicit capabilities, unified CPU+GPU, sealed specs. |

---

## Five Timeless Laws From History

1. **Compactness that breaks *editing* loses.** APL proved writing a fresh 10-line program in cryptic glyphs is easy—modifying a 50,000-line codebase safely is what matters. Schrimp uses explicit `{}` blocks, canonical formatting, and strict module boundaries so AI agents make surgical edits cleanly.
2. **Off-the-shelf AI models carry pretraining gravity.** Alien syntax fights trillion-token model weights and splits into *more* BPE tokens. Spending novelty on **semantics** (ownership, capabilities, GPU safety) while staying inside familiar Rust/TS lexical tokens delivers both lower token cost and higher accuracy.
3. **Isolated languages die.** Every ambitious "C++/CUDA killer" that pretended POSIX, FFmpeg, cuBLAS, and PyTorch didn't exist stalled. Schrimp makes zero-cost C header ingestion and single-command Python/PyTorch/Rust bindings first-class compiler outputs.
4. **Hardware honesty beats leaky magic.** Languages that hide memory layouts or pretend a GPU is just a fast CPU collapse on real workloads (losing 5×–50× on Tensor Cores and memory coalescing). Schrimp exposes tiles, memory spaces, and flat buffers cleanly.
5. **If humans don't read the code, trust must be mechanical.** Removing human code review means security permissions, behavior contracts, deterministic replay, and automated sanitizers cannot be optional plugins—they must be part of the language itself.
