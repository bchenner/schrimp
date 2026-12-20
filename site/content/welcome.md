# What Is Lacon (`.lc`)?

**Lacon** (short for *laconic*: maximum meaning in minimum words) is a programming language designed purely for **off-the-shelf AI coding models** to write and **modern CPUs + GPUs** to execute—with human readability treated as a non-factor.

---

## The Core Idea in Plain English

Every programming language built over the last 70 years had to make painful compromises to spare human fingers and human memory:

* **Python and JavaScript** added slow automatic memory cleanup ("garbage collection") and loose types so humans could write code quickly—giving up **10×–50×** raw hardware performance.
* **C and C++** stayed fast, but left out safety checks—causing decades of crashes and roughly **70% of major security vulnerabilities**.
* **Rust** proved you can be both fast and safe, but its strict lifetime rules are notoriously hard to write—even AI agents burn huge token budgets fighting the borrow checker and silently spam `.clone()` just to make errors disappear.
* **CUDA and Triton** unlock GPU speed, yet force projects to split across multiple languages, fragile build tools, and hardware bugs that fail silently.

**Lacon drops the human-readability constraint completely.** Instead of making an AI write wordy English-like code invented for 1970s human programmers, Lacon optimizes for:

1. **Minimum AI tokens & zero syntax ambiguity** — Familiar single-token keywords + `{}` braces + a stripped **Compact Wire Mode** that cuts token usage ~25–50% while staying 100% lossless.
2. **Rust-class CPU speed without lifetime puzzles** — Simple "one writer at a time" ownership rules give the compiler full optimization power with zero garbage collection and zero `'a` lifetime annotations.
3. **First-class GPU execution** — Write CPU orchestration and GPU kernels in one `.lc` file, test GPU code deterministically on a plain CPU without a GPU, and compile down to NVIDIA, AMD, Apple Metal, and Vulkan.
4. **Built-in permissions & black-box trust** — If humans don't read the code, you must be able to **trust what it does**. Lacon bans hidden file/network/secret access, seals human-written behavior specs so agents cannot weaken tests, and replays concurrent bugs deterministically from a single seed.

---

## Using Lacon With Off-the-Shelf AI Models

You don't need a custom-trained model to write Lacon. The entire v0.1 specification fits in **under 3,000 tokens** and is hosted directly at [`/spec.md`](/spec.md) (and indexed at [`/llms.txt`](/llms.txt)):

```bash
# Fetch the complete machine-compact Lacon v0.1 spec for any AI context window
curl -s https://lacon.pages.dev/spec.md
```

Or click **Copy AI Spec** in the top navigation bar to paste the entire language manual straight into Claude, GPT, or Gemini.

---

## Where to Go Next

| Guide | What You'll Learn |
| :--- | :--- |
| **[70 Years of Coding Languages](/docs/history/)** | Why Assembly, LISP, APL, C, Python, Rust, CUDA, and WebAssembly shaped Lacon's exact design. |
| **[Core Concepts (Plain English)](/docs/concepts/)** | How Lacon gets Rust speed without lifetimes, built-in permissions, GPU safety, and dual wire modes. |
| **[PatchWork Proving Ground](/docs/patchwork/)** | How we test Lacon on a real desktop AI video studio instead of toy benchmarks. |
| **[Lacon v0.1 Spec (`SPEC.md`)](/docs/spec/)** | The complete compact `.lc` grammar, type rules, GPU model, and CLI interface. |
| **[Master Plan & Benchmarks](/docs/roadmap/)** | The 5-phase compiler roadmap and 60-task Execution-Verified Language Arena (EVLA). |
| **[9-Track Research Library](/docs/research/)** | Deep empirical research backing every architectural decision—including Rust's GUI/plugin limitations and JS/Python/C# superpowers. |
