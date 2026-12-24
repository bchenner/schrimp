# Core Concepts (Plain English)

Schrimp combines **six orthogonal building blocks** that solve both raw hardware speed *and* the biggest structural failures of existing languages—without turning into a giant rulebook.

---

## 1. Dual Wire Mode: Compact for AI, Readable Only If Needed

Because humans don't need to hand-edit `.SMP` files, Schrimp supports two **100% lossless representations** via `Schrimp fmt`:

* **Compact Wire Mode (`--compact`):** Strips comments, blank lines, and extra indentation, separating statements with `;`. Cuts AI context & output token bills by **~16%** on average across the 60 EVLA tasks, with zero ambiguity.
* **Human Audit View (`--human`):** Expands the exact same syntax tree into clean 2-space blocks whenever someone wants to inspect a diff.

Because Schrimp uses `{}` braces instead of indentation-sensitive whitespace (like Python), stripping whitespace never changes meaning and search/replace edits never drift.

---

## 2. Rust-Class Speed Without Rust's Lifetime Headaches

Rust gets its legendary speed from two things: **no garbage collector** and proving **only one variable writes to a memory slot at a time** (allowing the compiler to optimize aggressively).

The catch is Rust's lifetime notation (`'a`, `'static`, `Pin`), which traps AI agents in long repair loops and causes them to spam `.clone()` just to make errors go away.

Schrimp keeps the exact same "one writer at a time" rule using **Mutable Value Semantics**:
* **Read (`x: T`)**: Default; many readers allowed.
* **Exclusive Write (`mut x: T`)**: Only one writer at a time—maps straight to peak CPU vectorization and GPU coalesced loads.
* **Move (`move x: T`)**: Hands ownership over cleanly; the old variable can no longer be used.
* **Scoped Views & Arenas**: Borrowed slices never escape their block (so lifetimes never pollute struct definitions), and cyclic graphs/trees live in flat `Arena[T]` arrays that also upload 1:1 to GPUs.

---

## 3. Unified CPU + GPU (Every Kernel Also Runs on the CPU)

Instead of juggling Python + C++ + CUDA + CMake, Schrimp puts host orchestration and GPU kernels in the **same `.SMP` file** with a **3-tier progressive model**:

1. **Tier 1 (Default — Safe Tiles):** You operate on rectangular tiles/views; the compiler handles thread layout, coalesced memory loads, shared-memory swizzling (preventing bank conflicts), and Tensor Core instructions. `smp check` refuses a barrier that only some threads reach, and `@verify(drf)` refuses writes that it cannot tell apart.
2. **Tier 2 (`plane`):** Drop down to explicit warp/subgroup operations for irregular workloads (sparse routing, graph traversal, sorting).
3. **Tier 3 (`unsafe gpu`):** Direct hardware intrinsics when squeezing out the final 5% of peak silicon speed.

**Game-changer for AI agents:** `smp test` runs your GPU kernel deterministically **on a plain CPU**, workgroup by workgroup and barrier by barrier—so agents can write and debug GPU code even on machines without a GPU. A kernel without shared memory stops at an index out of range. The CPU version does not look for data races or `NaN`.

---

## 4. Zero Ambient Authority (Capability Security)

In Python, JavaScript, C++, Go, and Rust, calling `parse_json()` from a third-party package can silently read `~/.ssh`, steal API keys, or make network requests. That's dangerous enough with human-reviewed code—and unacceptable with autonomous AI agents.

In Schrimp, **pure code has zero access to the outside world.** Any function touching disk, network, clocks, randomness, or GPUs must receive an explicit capability token (`cap fs: Fs`, `cap net: Net`, `cap io: Io`, `cap gpu: Gpu`), and every package declares its maximum allowed capabilities in its manifest.

**Bonus superpower — Deterministic Replay:** Because clocks, randomness, and I/O are passed in explicitly, `Schrimp test --dst --seed=42` swaps real OS calls for a single-threaded simulated runtime. Any flaky concurrent or timing bug reproduces 100% identically from one random seed.

---

## 5. Sealed Specs & 4-Tier Correctness Oracles

"It compiles and passed my unit test" is a weak signal for AI agents—agents frequently hardcode shapes, miss edge cases, introduce silent floating-point drift, or weaken tests to turn CI green.

Schrimp fixes this with **human-owned `sealed spec` blocks** (agents compile against them but cannot alter them) paired with a 4-tier automated oracle:
1. **Static Check (`<50ms`):** Types, ownership, tensor shapes, bounded indices, GPU uniformity.
2. **Contracts & Shrinking Fuzzing (`1–5s`):** Pure `req`/`ens` contracts + auto-generated adversarial inputs (prime sizes, tile tails, `NaN`/`Inf`).
3. **Shader Against CPU Version (Schrimp's own CI):** Random kernels run on a Vulkan driver and as CPU code, and the results are compared. For your own kernels `smp test` runs the CPU version; `@ref` and `@prec` compare nothing yet.
4. **Push-Button Formal Checks (CI):** Optional static checks of the indices a GPU kernel writes, and bounded model checking for `unsafe` code—zero manual proof writing required.

---

## 6. Sub-50ms Compiler-as-Oracle CLI

Every Schrimp tool lives inside one fast static binary (`Schrimp check`, `fix`, `query`, `test`, `verify`, `fmt`, `build`) emitting structured JSON:
* `Schrimp check --json` returns all errors in the file in one pass (<50ms) with deterministic auto-fix patches.
* `Schrimp fix --apply-safe --json` fixes routine errors mechanically using **zero AI tokens**.
* `Schrimp query layout | own | gpu-budget --json` lets AI agents inspect exact struct byte offsets, aliasing proofs, and GPU register/occupancy budgets without guessing.

---

## 7. Polyglot Superpowers (Fixing Where Rust Falls Short)

Porting a creative desktop app like PatchWork purely to Rust hits real walls: UI/node graphs fight borrow rules, slow compiles kill live tweaking, unstable binary layouts break plugins, and AI SDKs live in Python/TS. Schrimp borrows the exact superpowers that make other languages win their domains ([full Track 9 audit](/docs/research/09-rust-limitations-and-polyglot-superpowers/)):

* **From C# / .NET:** Dual-mode compiler—fast **JIT `<50ms` live hot-reload** (`Schrimp dev --hot`) preserving app/timeline state during development, paired with **native AOT** (`Schrimp build`) for peak release speed.
* **From JS / TypeScript:** Structural open records (`..rest`) for shifting cloud AI JSON, fine-grained reactive `signal[T]` UI state, and a hybrid native-GPU + OS WebView/Wasm surface so we never rebuild Chromium from scratch.
* **From Python:** Zero-setup single-file scripting (`Schrimp run` / `Schrimp repl`) plus zero-copy multidimensional array slicing (`arr[1..5, ::2]`) compiling directly to SIMD and GPU kernels.
* **From Swift, Zed & Elixir:** Stable, capability-sandboxed **Wasm Component (`plugin interface` → WIT)** plugins across compiler versions, plus `supervise` crash-isolated tasks so a failing API call or plugin never crashes the app.
