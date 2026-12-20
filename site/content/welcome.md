# What Is Schrimp (`.smp`)?

**Schrimp** (compact, armored, and fast — `.smp` files with the `schrimp` / `smp` CLI) is an open-source programming language designed purely for **off-the-shelf AI coding models** to write and **modern CPUs + GPUs** to execute—with human readability treated as a non-factor.

> **v0.2.0 Live:** The zero-dependency Schrimp compiler (`compiler/`), 3-OS CI (**macOS Apple Silicon, Windows, Linux**), deterministic auto-fixer (`schrimp fix --apply-safe`), `Schrimp.toml` capability manifests, WebAssembly (`+simd128` + static bounds-check hoisting), WIT plugins, reactive `Signal[T]`, `supervise` crash isolation, and native hardware GPU runner (`schrimp-gpu` over DX12/Vulkan/Metal) are live and benchmarked below.

---

## The Core Idea in Plain English

Every programming language built over the last 70 years had to make painful compromises to spare human fingers and human memory:

* **Python and JavaScript** added slow automatic memory cleanup ("garbage collection") and loose types so humans could write code quickly—giving up **10×–50×** raw hardware performance.
* **C and C++** stayed fast, but left out safety checks—causing decades of crashes and roughly **70% of major security vulnerabilities**.
* **Rust** proved you can be both fast and safe, but its strict lifetime rules are notoriously hard to write—even AI agents burn huge token budgets fighting the borrow checker and silently spam `.clone()` just to make errors disappear.
* **CUDA and Triton** unlock GPU speed, yet force projects to split across multiple languages, fragile build tools, and hardware bugs that fail silently.

**Schrimp drops the human-readability constraint completely.** Instead of making an AI write wordy English-like code invented for 1970s human programmers, Schrimp optimizes for:

1. **Minimum AI tokens & zero syntax ambiguity** — Familiar single-token keywords + `{}` braces + a stripped **Compact Wire Mode** that cuts token usage ~25–50% while staying 100% lossless.
2. **Rust-class CPU speed without lifetime puzzles** — Simple "one writer at a time" ownership rules give the compiler full optimization power with zero garbage collection and zero `'a` lifetime annotations.
3. **First-class GPU execution** — Write CPU orchestration and GPU kernels in one `.SMP` file, test GPU code deterministically on a plain CPU without a GPU, and compile down to NVIDIA, AMD, Apple Metal, and Vulkan.
4. **Built-in permissions & black-box trust** — If humans don't read the code, you must be able to **trust what it does**. Schrimp bans hidden file/network/secret access, seals human-written behavior specs so agents cannot weaken tests, and replays concurrent bugs deterministically from a single seed.

---

## Using Schrimp With Off-the-Shelf AI Models

You don't need a custom-trained model to write Schrimp. The entire v0.2 specification fits in **under 3,500 tokens** and is hosted directly at [`/spec.md`](/spec.md) (and indexed at [`/llms.txt`](/llms.txt)):

```bash
# Fetch the complete machine-compact Schrimp v0.2 spec for any AI context window
curl -s https://schrimp.pages.dev/spec.md
```

Or click **Copy AI Spec** in the top navigation bar to paste the entire language manual straight into Claude, GPT, or Gemini.

---

## Where to Go Next

| Guide | What You'll Learn |
| :--- | :--- |
| **[70 Years of Coding Languages](/docs/history/)** | Why Assembly, LISP, APL, C, Python, Rust, CUDA, and WebAssembly shaped Schrimp's exact design. |
| **[Core Concepts (Plain English)](/docs/concepts/)** | How Schrimp gets Rust speed without lifetimes, built-in permissions, GPU safety, and dual wire modes. |
| **[PatchWork Proving Ground](/docs/patchwork/)** | How we test Schrimp on a real desktop AI video studio instead of toy benchmarks. |
| **[Schrimp v0.2 Spec (`SPEC.md`)](/docs/spec/)** | The complete compact `.smp` grammar, contextual keywords, capability manifests, GPU model, WIT plugins, and CLI interface. |
| **[Master Plan & Benchmarks](/docs/roadmap/)** | The 5-phase compiler roadmap and 60-task Execution-Verified Language Arena (EVLA). |
| **[10-Track Research Library](/docs/research/)** | Deep empirical research backing every architectural decision—including Rust's GUI/plugin limitations, JS/Python/C# superpowers, and 30-year PL evolution patterns. |
