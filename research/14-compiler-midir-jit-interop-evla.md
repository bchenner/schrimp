# Track 14: Compiler Architecture, Mid-IR/Hot-Reload, Direct LLVM/MLIR, Polyglot Interop, Low-Precision/SIMD & 60-Task EVLA Blueprint (Waves 3–5)

> **Scope:** Pre-implementation engineering specification and verified gotchas report for **Schrimp (`.smp`) Waves 3, 4 & 5** (Checklist §4, §5, §6).
> **Invariant:** Preserve the core `schrimp` / `smp` compiler as a **zero-dependency pure-Rust binary** (~1 MB stripped, ~10–15 s cold build across macOS arm64, Windows x64, and Linux x64), isolating optional heavyweight runtimes (GPU runner, optional JIT backends) cleanly behind modular IR boundaries.

---

## 1. Incremental Query Database + `InternPool` (`<50 ms` at 100k LOC)

### 1.1 Architecture: Salsa Red-Green + Zig `InternPool` + Zero-Dependency Rust
Schrimp's language rules already satisfy the structural prerequisites for `<50 ms` incrementality: mandatory top-level signatures, strictly local bidirectional inference, no wildcard imports, no procedural macros, and function-local MVS ownership checking. Implementing a bespoke zero-dependency query engine (`compiler/src/intern.rs`, `compiler/src/db.rs`) captures the core of Salsa + Zig `InternPool` + `rust-analyzer` in ~600 LOC without pulling in proc-macro-heavy `salsa` crates:

1. **Canonical `InternPool` (`u32` dense handles):**
   - Stores deduplicated strings (`SymId(u32)`), canonical types (`TypeId(u32)`), module IDs (`ModId(u32)`), and item IDs (`ItemId(u32)`) in flat `Vec` slabs with a deterministic FNV-1a / FxHash open-addressing lookup table.
   - Type and identifier equality becomes a single 32-bit integer compare (`TypeId == TypeId`), slashing heap allocations and AST cloning during typechecking.
2. **Two-Level Hashing & Early-Cutoff Firewall:**
   - **Level 1 — Raw File Content Hash (`file_sha256: [u8; 32]`):** Computed on file load. Unchanged files skip lexing and parsing completely.
   - **Level 2 — Module Interface Fingerprint (`sig_sha256: [u8; 32]`):** Computed from a canonical serialization of *only* the module's public/exported surface: struct/enum layouts, type aliases, `const` values, `sealed spec` clauses, `[caps]` requirements, and function/kernel signatures (`fn name[T: B](params) -> ret req/ens`). **Function bodies, comments, whitespace, and byte `Span`s are strictly excluded.**
   - **Level 3 — Per-Function Body Hash (`body_sha256: [u8; 32]`):** Computed per `FnDecl` / `TestDecl` token slice (excluding comments/whitespace).
3. **Demand-Driven Red-Green Query Graph (`Rev(u64)` + Durability):**
   - Each query entry stores `{ value, value_hash, verified_at: Rev, changed_at: Rev, durability: Durability, deps: Vec<QueryKey> }`.
   - **Durability tiers:** `High` (built-in stdlib / primitive types), `Medium` (vendored/locked external headers & packages), `Low` (workspace `.smp` files). Edits to `Low` inputs bump `global_rev` and `last_changed[Low]` only—`try_mark_green` skips traversing `High`/`Medium` subgraphs in $O(1)$.
   - **Early cutoff on body edit:**
     1. Edit body of `fn foo` inside `mod_a.smp` (which has 150 downstream callers across 40 modules).
     2. `file_sha256("mod_a.smp")` changes $\to$ re-lex & re-parse `mod_a.smp` only (~1–3 ms).
     3. Recompute `sig_sha256("mod_a.smp")` $\to$ **matches previous `sig_sha256`!** `changed_at` of `module_interface("mod_a")` is **NOT** bumped.
     4. All 40 downstream modules run `try_mark_green` on `module_interface("mod_a")`, observe `changed_at <= verified_at`, and stay **GREEN** without re-lexing, re-resolving, or re-typechecking a single downstream function.
     5. Only `check_fn_body("mod_a::foo")` sees a changed `body_sha256` and re-runs type, MVS `OWN001–004`, `@linear` `LIN001–004`, and GPU uniformity checks (~0.2–2 ms).

### 1.2 Query Table & On-Disk Persistence
| Query | Input Key | Output | Early-Cutoff Key |
| :--- | :--- | :--- | :--- |
| `file_text` | `ModId` | `Arc<str>` + `file_sha256` | `file_sha256` |
| `file_ast` | `ModId` | Parsed `Program` + parse diags | `file_sha256` |
| `module_interface` | `ModId` | Exported `SymTable` + `sig_sha256` | **`sig_sha256` (Firewall)** |
| `module_imports` | `ModId` | Resolved import map + `MOD001`/`IMP002–003` | Imported `sig_sha256`s |
| `check_fn_body` | `(ModId, FnId)` | Function-local diagnostics + typed locals | `body_sha256` + callee `sig_sha256`s |
| `lower_fn_midir` | `(ModId, FnId)` | Compact `MidFn` SSA IR | `body_sha256` + callee `sig_sha256`s |

For stateless CLI invocations (`schrimp check`), persist a compact binary snapshot of `(path, mtime_ns, size, file_sha256, sig_sha256, per_fn_body_hashes, cached_diags)` at `.schrimp-cache/query-db.bin` (and keep full AST/Mid-IR resident in memory for `schrimp dev --hot` / future LSP daemon).

### 1.3 Synthetic 100k-LOC Benchmark Harness
Implement `schrimp bench --incremental --loc=100000` (or `scripts/bench-incremental.mjs`):
- Generates **200 `.smp` modules × 500 LOC = 100,000 LOC** wired in a realistic 5-layer DAG (core math/types $\to$ arena/collections $\to$ DSP/kernels $\to$ orchestration $\to$ app entrypoints) with real generics, `Arena[T]`, `@linear`, `sealed spec`, and `gpu fn`.
- Measures and asserts 3 regimes (p50 & p95 over 20 trials):
  1. **Cold full check:** full parse + resolve + check of 100k LOC (target `<400 ms`).
  2. **Warm single-body edit (leaf & mid-DAG):** mutate 1 arithmetic expression inside a widely imported module $\to$ assert **0 downstream modules re-checked** and total latency **`<50 ms`** (target `<15 ms` warm-in-memory, `<35 ms` CLI with disk cache).
  3. **Warm signature edit:** change parameter type on a root module $\to$ assert only direct dependents re-check and emit exact type-mismatch diagnostics.

### 1.4 Critical Gotchas
- **Span pollution destroys early cutoff:** Never include `Span { start, end }` inside `sig_sha256`. Adding a blank line or comment above `pub fn foo` shifts every downstream byte offset; if spans are hashed into signatures, every whitespace edit triggers a full rebuild. Store spans in a side table keyed by `(ModId, ItemIdx)`.
- **Non-deterministic map iteration:** Rust's `HashMap` uses randomized `RandomState` per process. Always hash `BTreeMap` or lexicographically sorted `Vec` slices when computing `sig_sha256`, or disk-persisted cache fingerprints will miss on every CLI invocation.
- **Query cycle panic (`MOD001`):** Track an active query stack (`Vec<QueryKey>`) inside `Db`; hitting an in-progress key must return a structured `MOD001` cycle diagnostic rather than overflowing the stack.

---

## 2. Typed Mid-IR + Fast Hot-Reload Dev Mode (`schrimp dev --hot`)

### 2.1 Compact Typed SSA/CFG Mid-IR (`compiler/src/midir.rs`)
Decouple frontend semantics from all backends (`Rust`, `WGSL`, `LLVM`, `MLIR`, `VM`, `Hot-cdylib`) via a flat, arena-indexed **Typed Mid-IR**:

```rust
pub struct MidModule {
    pub types: Vec<MidType>,           // Interned primitives, Ptr(AddrSpace), Vec4, Struct, Array
    pub funcs: Vec<MidFunc>,
}
pub struct MidFunc {
    pub name: SymId,
    pub is_gpu: bool,
    pub workgroup: Option<[u32; 3]>,
    pub params: Vec<MidParam>,         // carries ParamAttrs { noalias, readonly, nocapture }
    pub ret_ty: MidTypeId,
    pub blocks: Vec<MidBlock>,         // Block 0 = entry; explicit structured loop/branch metadata
    pub insts: Vec<MidInst>,           // Flat SSA instruction pool; ValueId(u32) = index into insts
    pub shared_tiles: Vec<SharedAlloc>,
}
```

- **Key SSA opcodes:** `ConstInt`, `ConstFloat`, `Add`/`Sub`/`Mul`/`Div`/`Rem` (with `Checked` vs `Wrap`), `Fma`, `Cmp`, `Cast`, `Alloca`, `Gep`, `Load`, `Store`, `SliceLen`, `BoundsCheck { idx, len, elided: bool }`, `Call`, `Phi`, `Barrier`, `GpuBuiltin(GidX|GidY|LidX|LidY)`, plus structured terminators `Br`, `CondBr`, `Ret`.
- **Three mandatory pure-Rust Mid-IR optimization passes (~400 LOC total):**
  1. **Constant Folding & Algebraic Identities:** Fold constant integer/float ops (`x + 0 -> x`, `x * 1 -> x`, `x * 2^k -> x << k` for unsigned), fold constant `CondBr` into unconditional `Br`, and evaluate `comptime` expressions deterministically.
  2. **Dead-Code Elimination (DCE):** Reverse-postorder reachability prunes dead blocks, followed by mark-sweep from side-effecting roots (`Store`, `Call`, `Barrier`, `BoundsCheck(elided=false)`, `Ret`) removing dead pure SSA defs.
  3. **Bounds-Check Range Analysis:** Forward interval abstract interpretation (`[lo, hi]` per `ValueId`) seeded from `for i in 0..end` induction variables, `Index[N]` types, and `req i < a.len()` contracts. Whenever `0 <= lo` and `hi < len` (or `hi <= len - k` for hoisted `base + k`), mark `BoundsCheck.elided = true`—feeding identical bounds-elision guarantees to LLVM IR, MLIR, Rust, and the Mid-IR VM.

### 2.2 Architecture Trade-Off: Zero-Dep Mid-IR VM + `cdylib` Hot-Swap vs. Cranelift Crates
Keeping `schrimp` zero-dependency is a major strategic advantage (~1 MB stripped binary, ~15 s 3-OS CI builds, zero supply-chain bloat). Pulling in `cranelift-codegen` + `cranelift-jit` + `cranelift-module` + `cranelift-native` adds **~80+ transitive crates**, **+3 to 10 MB** binary overhead, and **60–150 s** clean release build time.

| Hot-Reload Strategy | Dependency Cost | Binary Size Delta | Edit-to-Run Latency | Runtime Speed | Preserves Live State? |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **A. Pure-Rust Mid-IR Register VM** | **0 crates** | **~40 KB** | **1–8 ms** | ~0.04–0.1× native | **Yes** (host-owned `StateSlab`) |
| **B. Shadow-Copied `cdylib` Jump Table** | **0 crates** (raw FFI `dlopen`/`LoadLibraryW`) | **~15 KB** | ~80–250 ms (`rustc` `-C opt-level=0`) | **0.8–1.0× native** | **Yes** (`#[repr(C)]` host state + layout hash) |
| **C. Cranelift JIT (`--features cranelift`)** | ~80+ crates | **+4–10 MB** | **15–45 ms** | 0.8–0.95× native | Yes (host state + JIT symbol table) |

**Recommended Dual-Mode Design for `schrimp dev --hot` (Zero Default Dependencies):**
1. **Default `--hot` (Sub-10 ms Mid-IR Register VM):** Lowers only dirty functions from `Db` to flat 32-bit register bytecode (`[op:8 | dst:8 | a:8 | b:8]`) in `<2 ms` and hot-swaps the function table in-process while keeping persistent `@state` struct bytes alive across reloads. When a struct's field layout changes, field-by-name migration copies matching fields and default-initializes added fields automatically!
2. **Native-Speed `--hot --native` (Shadow-Copied `cdylib` Jump Table):** For real-time DSP/video/FFI development, compiles the dirty module to a `cdylib` exporting a single `#[repr(C)]` `SchrimpHotTable { api_ver: u32, state_layout_hash: u64, init_fn, tick_fn, drop_fn }`. The host runner owns the heap-allocated `State` buffer and loads shadow-copied libraries (`lib<mod>_r<N>.{dll,dylib,so}`) via minimal zero-dep OS loader shims (`LoadLibraryW`/`GetProcAddress`/`FreeLibrary` on Windows; `dlopen`/`dlsym`/`dlclose` on Unix).
3. **Optional Future Feature Gate:** Because both VM and `cdylib` consume the exact same `MidModule`, an optional `cranelift` backend can plug in later behind `--features cranelift` without ever bloating the default zero-dependency `schrimp` binary.

### 2.3 Critical Hot-Reload Gotchas
- **Windows DLL Exclusive File Lock (`ERROR_SHARING_VIOLATION`):** Windows locks any `.dll` mapped via `LoadLibraryW` so the compiler cannot overwrite it in place. **Mandatory fix:** Always compile to a staging path, copy to a monotonically versioned shadow filename (`.schrimp-cache/hot/lib<mod>_r<rev>.dll`), load the shadow copy, call `FreeLibrary` on rev `N-1`, and sweep stale `r<N-2>` files (ignoring locked files until exit).
- **Persistent State ABI Mismatch = Instant UB:** If the user adds/reorders fields in a `@state` struct while hot-reloading a native `cdylib`, passing the old raw pointer crashes immediately. **Mandatory fix:** Embed `state_layout_hash: u64` (computed from exact `#[repr(C)]` field names, types, offsets, and total size) in `SchrimpHotTable`. On mismatch, either invoke optional user migration / serialized snapshot transfer or cleanly re-initialize state with a structured `HOT001` warning—never dereference a mismatched layout.
- **Linux `dlclose` TLS Leak & Unload Segfaults:** If a `cdylib` initializes `thread_local!` destructors (`__cxa_thread_atexit`), glibc refuses to unmap the shared library on `dlclose`, causing old symbols to silently persist on reload; on Windows, surviving worker threads crash when executing unmapped TLS destructors. **Mandatory fix:** Ban `thread_local!` inside hot-reloadable codegen and join all scoped threads before swapping the jump table.
- **Unwinding Across `extern "C"`:** Wrap every hot-reloaded `cdylib` entrypoint in `std::panic::catch_unwind` returning a status code (`0 = ok`, `1 = panic`), preserving the live host process even when an agent introduces a runtime trap.

---

## 3. Direct LLVM IR (`.ll`) & MLIR GPU Dialect (`.mlir`) Emission from Typed Mid-IR

Emitting valid, standard-compliant textual `.ll` and `.mlir` directly from `MidModule` (`compiler/src/codegen_llvm.rs`, `compiler/src/codegen_mlir.rs`) removes the `rustc` intermediary cleanly while keeping the `schrimp` compiler **zero-dependency** (downstream `clang`/`llc`/`opt`/`mlir-opt` are invoked only when compiling `.ll`/`.mlir` to object code or PTX/SPIR-V).

### 3.1 Direct LLVM 18/19 Opaque-Pointer IR (`--target=llvm`)
LLVM 17+ completely removed typed pointers (`float*`, `i32*`). Every pointer MUST be `ptr` (or `ptr addrspace(N)` for GPU targets), with explicit element types supplied on `load`, `store`, and `getelementptr`.

**MVS-to-LLVM Attribute Mapping (LLVM 18/19 exact syntax):**
| Schrimp MVS Mode / Function Property | Exact LLVM 18/19 IR Attribute | Optimizer Payoff |
| :--- | :--- | :--- |
| `x: []T` (read-only borrow) | `ptr noalias nocapture readonly noundef` | Enables LICM, load hoisting, SIMD vectorization |
| `mut x: []T` (exclusive mut) | `ptr noalias nocapture noundef` | Proves zero aliasing with all other args (Rust-class codegen) |
| Scalar param (`n: i64`, `t: f32`) | `i64 noundef`, `float noundef` | Eliminates `undef`/`poison` speculation blockers |
| Pure scalar fn (no pointers/caps) | `memory(none)` *(after params)* | Pure CSE & dead-call elimination (replaces legacy `readnone`) |
| Read-only slice fn | `memory(argmem: read)` *(after params)* | Precise ModRef without touching globals |
| In-place mut slice fn | `memory(argmem: readwrite)` *(after params)* | Allows reordering around unrelated allocations |

**Verified LLVM 18/19 `.ll` Output Pattern:**
```llvm
; Generated by schrimp 0.5.0 (--target=llvm, LLVM 18/19 opaque pointers)
source_filename = "blend.smp"
target datalayout = "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
target triple = "x86_64-unknown-linux-gnu"

declare float @llvm.fmuladd.f32(float, float, float) #0

define void @axpy_f32(
    ptr noalias nocapture readonly noundef %x,
    ptr noalias nocapture noundef %y,
    i64 noundef %len,
    float noundef %alpha) local_unnamed_addr memory(argmem: readwrite) {
entry:
  %empty = icmp eq i64 %len, 0
  br i1 %empty, label %exit, label %loop

loop:
  %i = phi i64 [ 0, %entry ], [ %i_next, %loop ]
  %px = getelementptr inbounds float, ptr %x, i64 %i
  %py = getelementptr inbounds float, ptr %y, i64 %i
  %vx = load float, ptr %px, align 4
  %vy = load float, ptr %py, align 4
  %res = call float @llvm.fmuladd.f32(float %alpha, float %vx, float %vy)
  store float %res, ptr %py, align 4
  %i_next = add nuw nsw i64 %i, 1
  %done = icmp eq i64 %i_next, %len
  br i1 %done, label %exit, label %loop

exit:
  ret void
}

attributes #0 = { nocallback nofree nosync nounwind speculatable willreturn memory(none) }
```

**LLVM 18/19 Emission Gotchas:**
1. **Named SSA values only:** LLVM's textual parser requires unnamed SSA temporaries (`%0`, `%1`, ...) and unnamed block labels to follow a strict contiguous numbering sequence including parameters. Always emit named SSA values (`%v0`, `%v1`) and named blocks (`entry:`, `bb1:`) to avoid brittle numbering errors.
2. **Exact float literal encoding:** Decimal float strings can drift by 1 ULP across parsers. For exact bit-identical `f32`/`f64` constants, emit LLVM 64-bit IEEE hex (`0x3FF0000000000000` — note LLVM requires `float` hex literals to be widened to exact `double` 64-bit hex whose low 29 bits are zero!).
3. **Entry-block `alloca` discipline:** Emit all stack `alloca`s at the top of `entry:` so LLVM's `mem2reg` / `sroa` promotes them cleanly to SSA registers.
4. **No `fast` math under `--dst`:** Never attach `fast` / `reassoc` flags unless explicitly requested; `@llvm.fmuladd.f32` is fine only when `@prec(fma=true)` or default fast mode is allowed, otherwise emit separate `fmul` + `fadd` for strict IEEE-754 determinism.
5. **GEP `inbounds` safety:** Only emit `inbounds` when Mid-IR bounds-check analysis proved `0 <= idx <= len` (one-past-end is valid for `inbounds`, two-past-end is UB).

### 3.2 Direct MLIR 18/19 GPU Dialect Emission (`--target=mlir`)
MLIR provides the clean bridge to `gpu-lower-to-nvvm-pipeline` (NVIDIA PTX), `gpu-lower-to-rocdl-pipeline` (AMD), and `convert-gpu-to-spirv` (Vulkan/OpenCL).

**Verified MLIR 18/19 `.mlir` Output Pattern (Host + `gpu.module` + `@shared` + `scf.for`):**
```mlir
module attributes {gpu.container_module} {
  func.func @launch_vec_add(%a: memref<?xf32>, %b: memref<?xf32>, %out: memref<?xf32>, %n: index) {
    %c1 = arith.constant 1 : index
    %c256 = arith.constant 256 : index
    %c255 = arith.constant 255 : index
    %n_pad = arith.addi %n, %c255 : index
    %blocks = arith.divui %n_pad, %c256 : index
    gpu.launch_func @schrimp_kernels::@vec_add
        blocks in (%blocks, %c1, %c1)
        threads in (%c256, %c1, %c1)
        args(%a : memref<?xf32>, %b : memref<?xf32>, %out : memref<?xf32>, %n : index)
    return
  }

  gpu.module @schrimp_kernels {
    gpu.func @vec_add(%a: memref<?xf32>, %b: memref<?xf32>, %out: memref<?xf32>, %n: index) kernel {
      %tid = gpu.thread_id x
      %bid = gpu.block_id x
      %bdim = gpu.block_dim x
      %base = arith.muli %bid, %bdim : index
      %gid = arith.addi %base, %tid : index

      // @shared(tile, f32, 256) lowering:
      %tile = memref.alloca() : memref<256xf32, #gpu.address_space<workgroup>>

      %in_bounds = arith.cmpi ult, %gid, %n : index
      scf.if %in_bounds {
        %va = memref.load %a[%gid] : memref<?xf32>
        %vb = memref.load %b[%gid] : memref<?xf32>
        %sum = arith.addf %va, %vb : f32
        memref.store %sum, %tile[%tid] : memref<256xf32, #gpu.address_space<workgroup>>
      }
      gpu.barrier
      scf.if %in_bounds {
        %res = memref.load %tile[%tid] : memref<256xf32, #gpu.address_space<workgroup>>
        memref.store %res, %out[%gid] : memref<?xf32>
      }
      gpu.return
    }
  }
}
```

**MLIR 18/19 Verifier Gotchas:**
1. **`module attributes {gpu.container_module}` is mandatory:** Without it, MLIR 18/19's `gpu.launch_func` symbol-use verifier and GPU lowering pipelines reject `@schrimp_kernels::@vec_add`.
2. **`gpu.return` vs `return`:** Inside `gpu.func`, the terminator MUST be `gpu.return` (whereas host `func.func` uses `return`).
3. **Strict `index` type discipline:** `gpu.thread_id`, `gpu.block_id`, `gpu.block_dim`, `memref.load`/`store` subscripts, and `scf.for` bounds all require MLIR `index` (not `i32`/`i64`). Explicitly emit `arith.index_cast %v : i64 to index` when converting Schrimp integer indices.
4. **Workgroup address space attribute:** Modern MLIR 18/19 uses `#gpu.address_space<workgroup>` (not raw integer address space `3`) on workgroup `memref` allocations; keep `gpu.barrier` outside non-uniform `scf.if` blocks (already guaranteed by Schrimp's `GPU002` uniformity pass!).
5. **Exact `args(...)` signature match:** Every operand type in `gpu.launch_func ... args(...)` must match the corresponding `gpu.func` parameter type verbatim, or `mlir-opt` fails verification immediately.

---

## 4. `Schrimp.lock` Cryptographic Lockfile + Hermetic Content-Addressed Build Cache

### 4.1 Zero-Dependency FIPS 180-4 SHA-256 (`compiler/src/sha256.rs`)
Implement standard FIPS 180-4 SHA-256 in ~90 lines of safe pure Rust (`pub fn sha256_hex(bytes: &[u8]) -> String`), unit-tested against the three canonical NIST vectors (`""`, `"abc"`, 1M `'a'`s). Zero crates, deterministic across all endiannesses and OSes.

### 4.2 Deterministic `Schrimp.lock` Schema (`compiler/src/lock.rs`)
```toml
# Auto-generated by schrimp lock — DO NOT EDIT MANUALLY
lock_version = 1

[compiler]
version = "0.5.0"
edition = "2027-preview"

[manifest]
path = "Schrimp.toml"
sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
caps_allow = ["Clock", "CpuPool", "Gpu", "Rng"]

[[module]]
path = "src/main.smp"
sha256 = "..."
sig_sha256 = "..."
caps_used = ["Clock", "Rng"]
deps = ["src/math.smp"]

[[c_header]]
path = "include/codec.h"
sha256 = "..."
```

- **Canonical ordering rules:** Sort `caps_allow`, `caps_used`, `deps`, `[[module]]` (by POSIX-normalized `/` relative path), and `[[c_header]]` lexicographically so `schrimp lock` produces byte-identical output on macOS, Linux, and Windows.
- **Verification mode (`--locked`):**
  - `schrimp lock <entry.smp>`: resolves full module + C-header graph, checks `Schrimp.toml`, writes `Schrimp.lock` atomically.
  - `schrimp check|build|test <entry.smp> --locked`: verifies every invariant before running codegen:
    - `LOCK001`: Source file or C header SHA-256 differs from `Schrimp.lock`.
    - `LOCK002`: Graph contains an unlocked/new module or header missing from `Schrimp.lock`.
    - `LOCK003`: Capability ceiling in `Schrimp.toml` or module `caps_used` escalated beyond `Schrimp.lock` (supply-chain security firewall!).
    - `LOCK004`: `Schrimp.lock` missing or unsupported `lock_version`.

### 4.3 Content-Addressed Build Cache (`compiler/src/cache.rs`)
Cache root defaults to `.schrimp-cache/v1/` (overridable via `SCHRIMP_CACHE_DIR`), sharded by 2-hex-char prefix `<key[0..2]>/<key>/`.

**Exact Hermetic Cache Key Formula:**
```text
cache_key = SHA256(
    "schrimp-cas-v1\0"
 || compiler_version || "\0"
 || target_kind      || "\0"   // native | cdylib | wasm | py | wheel | wgsl | llvm | mlir | wit
 || target_triple    || "\0"   // e.g. x86_64-pc-windows-gnullvm, wasm32-unknown-unknown
 || opt_flags        || "\0"   // release/debug, native-cpu, dst-seed, host-cpu-features if --native-cpu
 || canonical_caps   || "\0"   // sorted Schrimp.toml [caps] allow
 || for (rel_path, sha256) in sorted(modules ++ c_headers):
        rel_path || "\0" || sha256 || "\0"
)
```

- **Zero-Rebuild Hit Path (`<5 ms`):** Check `.schrimp-cache/v1/<p>/<key>/manifest.json` + artifact SHA-256 integrity. On hit, copy (or hardlink on same filesystem) cached outputs directly to `-o <dir>`, completely skipping `rustc`/linker invocation.
- **Atomic Commit:** Write artifacts into `.schrimp-cache/v1/tmp/<pid>-<nonce>/`, compute output checksums, then atomically rename into `<p>/<key>/` (on Windows, if a racing process already committed `<p>/<key>/`, treat `AlreadyExists` / `PermissionDenied` on existing dir as a benign concurrent cache fill and delete the temp dir).

### 4.4 Critical Gotchas
- **CRLF vs LF Line Endings on Windows Git Checkouts:** Hash exact raw file bytes for `sha256` (so integrity checks are true cryptographic hashes), emit `.gitattributes` recommendation (`*.smp text eol=lf`), and normalize `\r\n -> \n` only inside `sig_sha256` so cross-OS semantic hashes stay identical.
- **Host Environment Contamination:** When invoking `rustc` on cache miss, scrub non-whitelisted `RUSTFLAGS` / `CARGO_ENCODED_RUSTFLAGS` and pass `--remap-path-prefix=<abs_workspace>=/schrimp-src` so absolute user paths never leak into cached binaries.
- **Flag `--native-cpu` Portability:** If `--native-cpu` is enabled, mix the detected host CPU feature string (e.g., `rustc --print cfg` `target_feature` list) into `cache_key` so AVX2 artifacts aren't reused across heterogeneous CI runners.

---

## 5. Pure-Rust Bundled C Header Parser (`extern "c" "header.h"`)

Following **Zig's Aro model** (zero `libclang`, zero external binaries), implement a self-contained C99/C11 declaration parser (`compiler/src/c_header.rs`) covering practical FFI headers in ~500–700 LOC.

### 5.1 Two-Stage Pipeline (No Stateful Lexer Hack!)
Avoid the classic C lexer-hack feedback loop (which causes borrow conflicts in Rust iterators). Keep the lexer stateless (`Token::Ident(String)`) and resolve `typedef` ambiguity inside the recursive-descent parser via a scoped `TypedefTable`:

1. **Stage 1 — Minimal Preprocessor & Sanitizer:**
   - Join backslash-newline splices (`\\\r?\n`), strip `//` and `/* ... */` comments.
   - Pre-seed standard `<stdint.h>` / `<stddef.h>` / `<stdbool.h>` typedefs (`int8_t`..`uint64_t`, `size_t`, `ssize_t`, `ptrdiff_t`, `intptr_t`, `uintptr_t`, `bool`, `wchar_t`, `FILE`) so `#include <stdint.h>` succeeds without locating host OS system header trees!
   - Recursively inline local `#include "relative.h"` (with cycle & `#pragma once` / include-guard tracking).
   - Parse `#define NAME <const_expr>` where `<const_expr>` evaluates integer/hex/octal/binary/float literals and constant arithmetic (`+`, `-`, `*`, `<<`, `>>`, `|`, `&`, `~`, parenthesized expressions) $\to$ emitted as Schrimp `pub const NAME`.
   - Strip C++ guards (`#ifdef __cplusplus`, `extern "C" {`, matching `}`), `#pragma`, `__attribute__((...))`, `__declspec(...)`, and common export macros (`API`, `EXPORT`, `CALLCONV`, `SHIM_API`).
2. **Stage 2 — Scope-Aware Recursive-Descent Declaration Parser:**
   - **`typedef` declarations:**
     - Simple alias: `typedef uint32_t FrameId;`
     - Tagged & anonymous structs: `typedef struct Vec2 { float x; float y; } Vec2;`, `typedef struct { int32_t w, h; } Rect;`
     - Opaque forward handles: `typedef struct CodecCtx CodecCtx;` $\to$ zero-sized opaque handle type (`*mut CodecCtx` / `OpaquePtr`).
     - Function pointer typedefs: `typedef void (*LogCallback)(int32_t level, const char* msg);`
   - **`struct` / `enum` definitions:** Fields with pointers (`const T*`, `T**`), fixed arrays (`uint8_t data[16]`), enum constants with explicit or auto-incrementing `i32`/`i64` values.
   - **`extern` function prototypes:** Optional `extern`, return type + pointer stars, identifier, parameter list handling C's `(void)` zero-arg convention, unnamed parameters (`int32_t, const uint8_t*`), and trailing `...` variadics.

### 5.2 Exact C $\to$ Schrimp $\to$ Rust FFI Mapping
| C Type | Schrimp Type | Generated Rust `extern "C"` Type | Notes |
| :--- | :--- | :--- | :--- |
| `int8_t` / `uint8_t` | `i8` / `u8` | `i8` / `u8` | Exact fixed width |
| `int16_t` / `uint16_t` | `i16` / `u16` | `i16` / `u16` | Exact fixed width |
| `int32_t` / `uint32_t` | `i32` / `u32` | `i32` / `u32` | Exact fixed width |
| `int64_t` / `uint64_t` | `i64` / `u64` | `i64` / `u64` | Exact fixed width |
| `size_t` / `uintptr_t` | `usize` | `usize` | Pointer-sized |
| `float` / `double` | `f32` / `f64` | `f32` / `f64` | IEEE-754 |
| `bool` / `_Bool` | `bool` | `bool` | C99 `_Bool` |
| `char` / `int` / `unsigned int` | `i8` / `i32` / `u32` | `std::ffi::c_char` / `c_int` / `c_uint` | Use `c_char` in Rust FFI (`u8` on ARM Linux, `i8` on x86!) |
| `long` / `unsigned long` | `c_long` / `c_ulong` *(warn `FFI001`)* | `std::ffi::c_long` / `c_ulong` | **32-bit on Windows LLP64, 64-bit on Unix LP64!** |
| `const T*` / `T*` | `CPtr[T]` / `CMutPtr[T]` | `*const T` / `*mut T` | Raw FFI calls require `unsafe` or `cap ffi: Ffi` |
| `void*` / `const void*` | `RawMutPtr` / `RawPtr` | `*mut std::ffi::c_void` / `*const c_void` | Opaque buffer/context |

### 5.3 Critical Gotchas
- **LP64 vs LLP64 (`long`) & ARM `char` Signedness:** Never hardcode C `long` to `i64` (corrupts Windows x64 ABI where `long` is 32-bit) or `char` to `i8` (ARM64 Linux `char` is unsigned). Emit `std::ffi::c_long` / `std::ffi::c_char` in Rust FFI and emit warning `FFI001` recommending `<stdint.h>` fixed types.
- **Bitfields & Packed Pragmas (`FFI002`):** C bitfield packing (`uint32_t a : 3;`) is compiler/ABI-dependent. Detect `: <bits>` and `#pragma pack` and reject cleanly with diagnostic `FFI002` rather than silently generating a misaligned `#[repr(C)]` struct!
- **C `(void)` vs `()`:** In C, `int foo(void);` takes 0 args; `int foo();` is an unspecified prototype (prior to C23). Treat both as 0-arg in strict C23 mode, emitting an info note for empty `()`.
- **Multi-declarator Lines (`int *a, b;`):** The `*` binds to the declarator `a`, NOT the base specifier `int` (`a` is `*mut i32`, `b` is `i32`). Parse pointer stars per declarator inside comma-separated lists.
- **Function-Like Macro Skipping (`FFI003`):** `#define MAX(a,b) ...` (no space between `NAME` and `(`) is a function-like macro—skip cleanly with a structured diagnostic instead of misparsing as a constant.

---

## 6. Zero-Copy Python `abi3` Wheel & NumPy/PyTorch DLPack Interop (`@py_export` / `@torch_op`)

### 6.1 Exact DLPack C ABI (`dmlc/dlpack` v1.0 & v0.8)
Emit exact `#[repr(C)]` definitions directly in Schrimp's generated Rust cdylib (zero external crates):

```rust
pub const K_DL_CPU: i32 = 1;
pub const K_DL_CUDA: i32 = 2;
pub const K_DL_VULKAN: i32 = 7;
pub const K_DL_METAL: i32 = 8;
pub const K_DL_ROCM: i32 = 10;
pub const K_DL_WEBGPU: i32 = 15;

pub const K_DL_INT: u8 = 0;
pub const K_DL_UINT: u8 = 1;
pub const K_DL_FLOAT: u8 = 2;
pub const K_DL_OPAQUE_HANDLE: u8 = 3;
pub const K_DL_BFLOAT: u8 = 4;
pub const K_DL_COMPLEX: u8 = 5;
pub const K_DL_BOOL: u8 = 6;
pub const K_DL_FLOAT8_E4M3FN: u8 = 10;
pub const K_DL_FLOAT8_E5M2: u8 = 12;

pub const DLPACK_FLAG_READ_ONLY: u64 = 1 << 0;
pub const DLPACK_FLAG_IS_COPIED: u64 = 1 << 1;
pub const DLPACK_FLAG_IS_SUBBYTE_TYPE_PADDED: u64 = 1 << 2;

#[repr(C)] pub struct DLPackVersion { pub major: u32, pub minor: u32 }
#[repr(C)] pub struct DLDevice { pub device_type: i32, pub device_id: i32 }
#[repr(C)] pub struct DLDataType { pub code: u8, pub bits: u8, pub lanes: u16 }

#[repr(C)]
pub struct DLTensor {
    pub data: *mut std::ffi::c_void,
    pub device: DLDevice,
    pub ndim: i32,
    pub dtype: DLDataType,
    pub shape: *mut i64,
    pub strides: *mut i64, // NOTE: in ELEMENTS, NOT bytes! NULL => C-contiguous
    pub byte_offset: u64,
}

#[repr(C)] // Legacy DLPack 0.8 — PyCapsule name: "dltensor" -> "used_dltensor"
pub struct DLManagedTensor {
    pub dl_tensor: DLTensor,
    pub manager_ctx: *mut std::ffi::c_void,
    pub deleter: Option<unsafe extern "C" fn(*mut DLManagedTensor)>,
}

#[repr(C)] // Modern DLPack 1.0 — PyCapsule name: "dltensor_versioned" -> "used_dltensor_versioned"
pub struct DLManagedTensorVersioned {
    pub version: DLPackVersion,
    pub manager_ctx: *mut std::ffi::c_void,
    pub deleter: Option<unsafe extern "C" fn(*mut DLManagedTensorVersioned)>,
    pub flags: u64,
    pub dl_tensor: DLTensor,
}
```

### 6.2 Zero-Copy PyCapsule Protocol + `abi3` Wheel Layout (Zero `PyO3` / Zero `setuptools` Required!)
A PEP 427 Python `.whl` is a standard uncompressed/deflated ZIP archive. Schrimp can emit a ready-to-`pip install` wheel directly from `schrimp build file.smp --target=wheel` using pure Rust (`compiler/src/codegen_wheel.rs`) plus an accompanying `pyproject.toml` for source builds:

```text
my_mod-0.1.0-cp39-abi3-manylinux_2_17_x86_64.whl   (or win_amd64 / macosx_11_0_arm64)
├── my_mod/
│   ├── __init__.py            # ctypes loader + SchrimpTensor(__dlpack__, __dlpack_device__) + @torch_op wrapper
│   └── libmy_mod.{so,dll,dylib}  # Prefix `lib` prevents CPython `.so` import shadowing!
└── my_mod-0.1.0.dist-info/
    ├── METADATA               # Metadata-Version: 2.1, Name, Version, Requires-Python: >=3.9
    ├── WHEEL                  # Wheel-Version: 1.0, Root-Is-Purelib: false, Tag: cp39-abi3-<plat>
    └── RECORD                 # Exact path,sha256=<urlsafe-b64-nopad>,<byte-size> per entry
```

*(Note: Pure `ctypes` + `lib*.{so,dll,dylib}` works identically across **all** Python 3.9–3.14+ without even linking `libpython`—so tagging `py3-none-<plat>` or `cp39-abi3-<plat>` yields one universal wheel per OS/arch! If C-speed `PyObject*` dispatch is desired later, an optional 60-line C shim with `#define Py_LIMITED_API 0x03090000` compiles against `Python.h` with `PyCapsule_New` / `PyCapsule_GetPointer` / `PyCapsule_SetName`.)*

**Exact Zero-Copy Python `__dlpack__` Producer & Consumer Bridge:**
1. **Exporting Schrimp Buffer $\to$ NumPy / PyTorch (`np.from_dlpack(buf)` / `torch.from_dlpack(buf)`):**
   - Native `libmy_mod` allocates a heap `Box<OwnedTensorCtx>` + `DLManagedTensor` (or `DLManagedTensorVersioned` when `max_version >= (1, 0)`), returning a raw pointer.
   - Python wrapper calls `ctypes.pythonapi.PyCapsule_New(ptr, b"dltensor_versioned", _CAPSULE_DTOR)` (or `b"dltensor"` for legacy callers).
   - `_CAPSULE_DTOR` (a **module-global** `CFUNCTYPE` callback so Python GC never frees it!) checks `PyCapsule_IsValid(cap, expected_name)`. If still valid (unconsumed), it invokes `managed.deleter(ptr)`; if renamed to `"used_dltensor"` / `"used_dltensor_versioned"`, it does nothing because NumPy/PyTorch now owns calling `deleter`.
2. **Importing NumPy / PyTorch Tensor $\to$ Schrimp (`@py_export` / `@torch_op`):**
   - Accepts any object implementing `__dlpack__()` (NumPy `ndarray`, `torch.Tensor`, JAX/CuPy arrays).
   - Calls `cap = obj.__dlpack__(max_version=(1, 0))` (falling back to `obj.__dlpack__()` on older NumPy/PyTorch).
   - Checks `PyCapsule_IsValid(cap, b"dltensor_versioned")` or `b"dltensor"`, extracts raw pointer via `PyCapsule_GetPointer`, passes pointer into `libmy_mod`, renames capsule to `"used_*"` via `PyCapsule_SetName`, invokes Schrimp kernel directly on `(data + byte_offset)`, and calls `managed.deleter(ptr)` in a `finally:` block.
3. **`@torch_op` Integration (`torch.compile`-Safe):**
   - Emits a `@torch.library.custom_op("schrimp::<fn_name>", mutates_args=...)` wrapper AND a `@<fn_name>.register_fake` shape/dtype meta-function so `torch.compile` and `torch.export` trace Schrimp operators with zero graph breaks.
   - For future C++ LibTorch integration, maps cleanly to `STABLE_TORCH_LIBRARY` (`torch::stable::Tensor`) without coupling to unstable `at::Tensor` C++ ABIs.

### 6.3 Critical Gotchas
- **Double-Free / GC Crash on `PyCapsule_Destructor`:** Storing a `ctypes.CFUNCTYPE` callback in a local Python variable causes immediate segfaults when CPython invokes the capsule destructor after the function returns. Pin the destructor callback as a module-level constant.
- **`byte_offset` Silent Data Corruption:** Sliced NumPy/PyTorch tensors pass `data = base_allocation_ptr` with a non-zero `byte_offset`. Always offset the raw pointer by `dl_tensor.byte_offset as usize` in bytes *before* casting to `*const T` / `*mut T`.
- **Element Strides vs Byte Strides:** DLPack `strides[i]` is measured in **elements** (unlike NumPy's byte strides). Verify contiguity (`strides.is_null()` OR `strides[ndim-1] == 1` and `strides[d] == strides[d+1] * shape[d+1]`) before exposing as a flat Schrimp `[]T` slice; raise `ValueError` or copy explicitly if non-contiguous.
- **Read-Only Flag Enforcement:** If `flags & DLPACK_FLAG_READ_ONLY != 0`, reject passing the tensor to a Schrimp `mut` parameter (`TypeError: cannot mutably borrow read-only DLPack tensor`).
- **Linux `.so` Import Shadowing:** Always name the cdylib `lib<mod>.so` (never `<mod>.so` beside `<mod>.py`), or Python attempts `PyInit_<mod>` lookup and fails.

---

## 7. Exact IEEE `f16`, `bf16`, `f8e4` (FP8 E4M3FN) & `f8e5` (FP8 E5M2) Storage & Math

### 7.1 Bit-Exact Specification Matrix
| Type | Storage | Layout `[S\|E\|M]` | Bias | Max Finite | Min Normal | Min Subnormal | $\pm\infty$ | NaN Encodings | RNE Overflow Midpoint | DLPack Code |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **`f16`** (IEEE binary16) | `u16` | `1\|5\|10` | 15 | $\pm 65504.0$ (`0x7BFF`) | $2^{-14}$ (`0x0400`) | $2^{-24}$ (`0x0001`) | `0x7C00`/`0xFC00` | `E=31, M!=0` | $65520.0 \to \infty$ | `kDLFloat(2), 16b` |
| **`bf16`** (BFloat16) | `u16` | `1\|8\|7` | 127 | $\pm 3.3895\times 10^{38}$ (`0x7F7F`) | $2^{-126}$ (`0x0080`) | $2^{-133}$ (`0x0001`) | `0x7F80`/`0xFF80` | `E=255, M!=0` | $(2-2^{-8})2^{127} \to \infty$ | `kDLBfloat(4), 16b` |
| **`f8e4`** (OCP E4M3FN) | `u8` | `1\|4\|3` | 7 | **$\pm 448.0$ (`0x7E`)** | $2^{-6}$ (`0x08`) | $2^{-9}$ (`0x01`) | **NONE** | **`0x7F`, `0xFF` ONLY** | **`464.0` ties $\to 448.0$; `>464.0` $\to$ SAT `448` / OVF `NaN`** | `kDLFloat8_e4m3fn(10), 8b` |
| **`f8e5`** (OCP E5M2) | `u8` | `1\|5\|2` | 15 | $\pm 57344.0$ (`0x7B`) | $2^{-14}$ (`0x04`) | $2^{-16}$ (`0x01`) | `0x7C`/`0xFC` | `E=31, M!=0` (`0x7D..7F`) | $61440.0 \to \infty$ (or SAT `0x7B`) | `kDLFloat8_e5m2(12), 8b` |

### 7.2 Verified Bit-Exact Pure-Rust RNE Conversion Algorithms (`compiler/src/fp_types.rs`)
All four formats wrap primitive integers via `#[repr(transparent)]` (`F16(u16)`, `Bf16(u16)`, `F8E4(u8)`, `F8E5(u8)`), matching C/DLPack/GPU binary layout with zero padding.

```rust
/// IEEE 754 binary16: f32 -> u16 (Bit-exact RNE, subnormals, subnormal->normal carry, qNaN)
#[inline]
pub fn f32_to_f16_bits(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp32 = ((bits >> 23) & 0xFF) as i32;
    let frac32 = bits & 0x007F_FFFF;

    if exp32 == 0xFF {
        return if frac32 == 0 { sign | 0x7C00 }
               else { sign | 0x7E00 | ((frac32 >> 13) as u16) };
    }
    if exp32 > 142 { return sign | 0x7C00; } // >= 2^16 => overflow to Inf
    if exp32 >= 113 {
        // Normal f16 range (unbiased -14..=15); carry out of 0x7BFF automatically yields 0x7C00 (Inf)
        let exp16 = (exp32 - 112) as u32;
        let lsb = (frac32 >> 13) & 1;
        let rounded = (frac32 + 0x0FFF + lsb) >> 13;
        return sign | (((exp16 << 10) + rounded) as u16);
    }
    if exp32 < 102 { return sign; } // < 2^-25 => underflow to signed zero
    // Subnormal f16 (102 <= exp32 <= 112 => shift in 14..=24); carry to 0x0400 yields min normal!
    let sig = 0x0080_0000 | frac32;
    let shift = (126 - exp32) as u32;
    let lsb = (sig >> shift) & 1;
    let bias = (1u32 << (shift - 1)) - 1 + lsb;
    sign | (((sig + bias) >> shift) as u16)
}

/// IEEE 754 binary16: u16 -> f32 (exact lossless widening)
#[inline]
pub fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let frac = (h & 0x03FF) as u32;
    let bits = if exp == 0 {
        if frac == 0 { sign }
        else {
            let shift = frac.leading_zeros() - 21; // 1..=10
            let norm_frac = ((frac << shift) & 0x03FF) << 13;
            sign | ((113 - shift) << 23) | norm_frac
        }
    } else if exp == 0x1F {
        if frac == 0 { sign | 0x7F80_0000 }
        else { sign | 0x7FC0_0000 | (frac << 13) }
    } else {
        sign | ((exp + 112) << 23) | (frac << 13)
    };
    f32::from_bits(bits)
}

/// BFloat16: f32 -> u16 (Bit-exact RNE + quiet-NaN safe)
#[inline]
pub fn f32_to_bf16_bits(v: f32) -> u16 {
    let bits = v.to_bits();
    if (bits & 0x7FFF_FFFF) > 0x7F80_0000 {
        return ((bits >> 16) as u16) | 0x0040; // Preserve sign/payload, force qNaN
    }
    let lsb = (bits >> 16) & 1;
    (bits.wrapping_add(0x7FFF + lsb) >> 16) as u16
}

/// OCP FP8 E4M3FN: f32 -> u8 (NO Infinity! Max = 448.0, RNE midpoint = 464.0, NaN = 0x7F/0xFF)
#[inline]
pub fn f32_to_f8e4_bits(v: f32, saturate: bool) -> u8 {
    let bits = v.to_bits();
    let sign = ((bits >> 24) & 0x80) as u8;
    let abs = bits & 0x7FFF_FFFF;
    if abs > 0x7F80_0000 { return sign | 0x7F; } // NaN -> 0x7F / 0xFF
    if abs == 0x7F80_0000 { return sign | if saturate { 0x7E } else { 0x7F }; } // Inf
    if abs > 0x43E8_0000 { return sign | if saturate { 0x7E } else { 0x7F }; } // > 464.0 overflows
    let exp32 = (abs >> 23) as i32;
    let frac32 = abs & 0x007F_FFFF;
    if exp32 >= 121 {
        // Normal E4M3FN (unbiased -6..=+8; exp4 = 1..=15). At 464.0 (0x43E8_0000), lsb=0 => ties to 0x7E (448.0)!
        let exp4 = (exp32 - 120) as u32;
        let lsb = (frac32 >> 20) & 1;
        let rounded = (frac32 + 0x0007_FFFF + lsb) >> 20;
        let enc = (exp4 << 3) + rounded;
        return if enc >= 0x7F { sign | if saturate { 0x7E } else { 0x7F } }
               else { sign | (enc as u8) };
    }
    if exp32 < 117 { return sign; } // < 2^-10 => underflow to signed zero
    let sig = 0x0080_0000 | frac32;
    let shift = (141 - exp32) as u32; // 21..=24
    let lsb = (sig >> shift) & 1;
    let bias = (1u32 << (shift - 1)) - 1 + lsb;
    sign | (((sig + bias) >> shift) as u8)
}

/// OCP FP8 E5M2: f32 -> u8 (IEEE-like Inf=0x7C/0xFC, Max=57344.0, RNE midpoint=61440.0)
#[inline]
pub fn f32_to_f8e5_bits(v: f32, saturate: bool) -> u8 {
    let bits = v.to_bits();
    let sign = ((bits >> 24) & 0x80) as u8;
    let abs = bits & 0x7FFF_FFFF;
    let exp32 = (abs >> 23) as i32;
    let frac32 = abs & 0x007F_FFFF;
    if exp32 == 0xFF {
        return if frac32 == 0 { sign | if saturate { 0x7B } else { 0x7C } }
               else { sign | 0x7E | ((frac32 >> 21) as u8) };
    }
    if exp32 > 142 { return sign | if saturate { 0x7B } else { 0x7C }; }
    if exp32 >= 113 {
        let exp5 = (exp32 - 112) as u32;
        let lsb = (frac32 >> 21) & 1;
        let enc = (exp5 << 2) + ((frac32 + 0x000F_FFFF + lsb) >> 21);
        return if enc >= 0x7C { sign | if saturate { 0x7B } else { 0x7C } }
               else { sign | (enc as u8) };
    }
    if exp32 < 110 { return sign; } // < 2^-17 => underflow to zero
    let sig = 0x0080_0000 | frac32;
    let shift = (134 - exp32) as u32; // 22..=24
    let lsb = (sig >> shift) & 1;
    let bias = (1u32 << (shift - 1)) - 1 + lsb;
    sign | (((sig + bias) >> shift) as u8)
}
```
*(For `f8e4_bits_to_f32` and `f8e5_bits_to_f32`, either decode via identical shift logic or emit a `const [u32; 256]` lookup table — 1 KB in `.rodata`, branchless, and exhaustively verifiable across all 256 inputs!)*

### 7.3 WGSL Low-Precision Strategy (`enable f16;` vs Universal Packed `u32` Fallback)
- **Native `f16` mode (`--wgsl-f16`):** Emits `enable f16;` at line 1 of the `.wgsl` shader and maps `f16` storage/arithmetic to native WGSL `f16` / `vec2<f16>` / `vec4<f16>`. **Requires** the host WebGPU adapter to support `Features::SHADER_F16` (`createShaderModule` fails validation otherwise!).
- **Universal Packed `u32` Fallback (Default 100% Portable WebGPU):** WGSL storage buffers do not support `u8` or `u16`, and core WGSL omits `f16` arithmetic—**however `pack2x16float(vec2<f32>) -> u32` and `unpack2x16float(u32) -> vec2<f32>` are core WGSL builtins requiring ZERO extensions!**
  - `[]f16` $\to$ `array<u32>` (2 elements per `u32`, unpacked via `unpack2x16float`, computed in `f32`, repacked via `pack2x16float`).
  - `[]bf16` $\to$ `array<u32>` (2 elements per `u32`; unpack via `bitcast<f32>(half << 16u)`; pack via branchless RNE `(bitcast<u32>(v) + 0x7FFFu + ((bitcast<u32>(v) >> 16u) & 1u)) >> 16u` with NaN guard).
  - `[]f8e4` / `[]f8e5` $\to$ `array<u32>` (4 bytes per `u32`, extracted via `(word >> (lane * 8u)) & 0xFFu` and decoded with matching WGSL bit helpers guaranteeing 0-ULP CPU/GPU parity).

### 7.4 Critical Gotchas
- **`f8e4` Has NO Infinity:** Checking `exp == 0xF` as Infinity destroys the entire `[256.0, 448.0]` normal binade (`E = 15, M = 0..6`). Only `0x7F` and `0xFF` (`E = 15, M = 7`) are NaN.
- **Saturation vs Overflow Policy:** Default Schrimp casts (`x as f8e4`) should document and standardize **OCP SAT (`saturate = true`)** for ML/GPU parity with Hopper/Blackwell hardware (`cvt.rn.satfinite.e4m3x2.f32`), while providing explicit `f8e4::from_f32_ovf(x)` for strict NaN-on-overflow semantics.
- **Exhaustive CI Proof:** Unit-test all $65{,}536$ `f16`/`bf16` and $256$ `f8e4`/`f8e5` bit patterns + every RNE tie-to-even boundary (`448.0`, `464.0`, `65504.0`, `65520.0`, `57344.0`, `61440.0`, `2^-25`, `2^-17`, `2^-10`, `-0.0`, sNaN/qNaN, `±Inf`).

---

## 8. Explicit Portable SIMD (`f32x4`, `u8x16`) & Multi-Threaded `cpu_parallel_for`

### 8.1 Zero-Dependency Portable SIMD (`f32x4`, `u8x16`)
Represent SIMD vectors as exact-size, 16-byte-aligned structs with zero trailing padding (`#[repr(C, align(16))] pub struct F32x4(pub [f32; 4]);` and `#[repr(C, align(16))] pub struct U8x16(pub [u8; 16]);`) in Rust codegen, and directly as `<4 x float>` / `<16 x i8>` in LLVM IR.

- **Core Intrinsics Surface:**
  - `f32x4`: `splat(v)`, `load(slice, off)` (safe unaligned 4-lane load), `store(mut slice, off)`, `add`, `sub`, `mul`, `div`, `fma(a, b, c)` (`mul_add` $\to$ `vfmadd231ps` / `fmla.4s`), `min`, `max`, `abs`, `sqrt`, `select(mask, a, b)`, and deterministic tree `hsum()` (`(v[0] + v[1]) + (v[2] + v[3])`).
  - `u8x16`: `splat(v)`, `load`, `store`, `add_wrap`, `sat_add` (`saturating_add` $\to$ SSE `paddusb` / NEON `uqadd.16b` / Wasm `u8x16.add_sat`), `sat_sub`, `min`, `max`, `avg` (`((a as u16 + b as u16 + 1) >> 1) as u8` $\to$ `pavgb` / `urhadd`), `bitand`/`bitor`/`bitxor`.
- **Auto-Vectorization Guarantee:** On exact 16-byte `[f32; 4]` / `[u8; 16]` fixed arrays, LLVM's SLP vectorizer lowers pure Rust lane loops cleanly into single instructions across x86 SSE2/AVX2, ARM64 NEON, and WebAssembly `v128` (`-C target-feature=+simd128`) without requiring nightly `core::simd`! Verify via CI disassembly / `-C llvm-args=-pass-remarks=slp-vectorizer` checks on all 3 OSes.

### 8.2 Multi-Threaded `cpu_parallel_for` (`std::thread::scope` + Deterministic `--dst` Mode)
Expose `cpu_parallel_for(cap cpu: CpuPool, len: usize, |i| { ... })` and `cpu_parallel_chunks_mut(cap cpu: CpuPool, mut slice: []T, |base, mut chunk| { ... })`:

```rust
// Lowered zero-dependency runtime implementation:
pub fn schrimp_cpu_parallel_chunks_mut<T: Send, F: Fn(usize, &mut [T]) + Sync>(
    dst_mode: bool,
    n_threads: usize,
    min_grain: usize,
    data: &mut [T],
    f: F,
) {
    let len = data.len();
    if dst_mode || n_threads <= 1 || len < min_grain || cfg!(target_arch = "wasm32") {
        f(0, data); // 100% sequential, bitwise-deterministic under --dst and Wasm!
        return;
    }
    let threads = n_threads.min((len + min_grain - 1) / min_grain);
    let chunk_size = (len + threads - 1) / threads;
    std::thread::scope(|s| {
        for (idx, chunk) in data.chunks_mut(chunk_size).enumerate() {
            let base = idx * chunk_size;
            let f_ref = &f;
            s.spawn(move || f_ref(base, chunk));
        }
    });
}
```

- **Zero-Data-Race Soundness:** Because Schrimp's MVS checker guarantees disjoint mutable ownership, partitioning `mut slice` via `.chunks_mut(chunk_size)` requires **zero `unsafe`** and **zero `Arc<Mutex<T>>`**.
- **Deterministic Simulation (`--dst`):** Passing `--dst --seed=N` sets `dst_mode = true`, collapsing every `cpu_parallel_for` to deterministic index-order execution with zero OS thread scheduling variance.
- **Hot-Loop Thread Pool Option:** `std::thread::scope` incurs ~20–80 µs of OS thread creation overhead per call—ideal for coarse tasks ($\ge 1$ ms) or when `len >= min_grain` (default `min_grain = 4096`). For 60–120 FPS inner frame loops, back `CpuPool` with a tiny (~100 LOC) zero-dependency persistent `Condvar` + atomic work-epoch worker pool initialized lazily inside `CpuPool::new(n_threads)`.

### 8.3 Critical Gotchas
- **Under-Filled `align(16)` Struct Trap:** Never apply `#[repr(C, align(16))]` to 8-byte (`[f32; 2]`) or 12-byte (`Vec3`) structs—trailing padding creates strided holes that defeat LLVM vectorization. Restrict `align(16)` strictly to full 16-byte packed SIMD vectors (`f32x4`, `u8x16`, `i32x4`, `f64x2`).
- **`slice::align_to` Silent Failure on `Vec<u8>` / `Vec<f32>`:** Heap allocations for `Vec<u8>` have 1-byte alignment and `Vec<f32>` have 4-byte alignment; calling `align_to::<F32x4>()` frequently dumps 100% of elements into unaligned prefix/suffix slices. Always use safe unaligned chunk reads (`<[f32; 4]>::try_from(&s[i..i+4])`), which lower to single unaligned `movups` / `ldr q0` / `v128.load` instructions with zero UB.
- **False Sharing in Parallel Reductions:** Align per-worker partial accumulators with `#[repr(align(64))]` (64-byte cache line; 128-byte on Apple Silicon M-series!) so adjacent threads never ping-pong L1 cache lines.
- **Wasm32 Compilation Compatibility:** `std::thread::scope` panics at runtime on `wasm32-unknown-unknown`. Guarding with `#[cfg(not(target_arch = "wasm32"))]` guarantees identical `.smp` source compiles cleanly to both multi-core native and single-threaded Wasm SIMD128.

---

## 9. Prebuilt Cross-OS Release Binary Distribution (Checklist §5)

Ship prebuilt archives bundling **`schrimp`**, **`smp`**, and **`schrimp-gpu`** via `.github/workflows/release.yml` triggered on `v*.*.*` git tags:

| Target Triple | GitHub Runner | Archive Format | Bundled Binaries | Platform-Specific Guardrail |
| :--- | :--- | :---: | :--- | :--- |
| `aarch64-apple-darwin` | `macos-latest` (Apple Silicon) | `.tar.gz` | `schrimp`, `smp`, `schrimp-gpu` | Run `codesign -s - --force` **after** stripping (Apple Silicon `SIGKILL`s unsigned/invalidly-signed Mach-O binaries!) |
| `x86_64-pc-windows-msvc` | `windows-latest` | `.zip` | `schrimp.exe`, `smp.exe`, `schrimp-gpu.exe` | Native MSVC link (zero extra DLLs); keep `gnullvm` documented for local MSVC-free builds |
| `x86_64-unknown-linux-gnu` | **`ubuntu-22.04`** *(not `ubuntu-latest`!)* | `.tar.gz` | `schrimp`, `smp`, `schrimp-gpu` | **Critical glibc trap:** `ubuntu-latest` (24.04) links against glibc 2.39, breaking Ubuntu 22.04/Debian 12 users! Use `ubuntu-22.04` (glibc 2.35) for `schrimp-gpu` (needs dynamic `libvulkan.so.1` via `dlopen`), and optionally static `x86_64-unknown-linux-musl` for `schrimp`/`smp`. |

- **Integrity & Installers:** Aggregate all checksums into one master `SHA256SUMS.txt` attached to the GitHub Release; verify checksums automatically inside one-liner `install.sh` (POSIX) and `install.ps1` (Windows PowerShell) scripts before placing binaries on `PATH`.

---

## 10. 60-Task EVLA Benchmark Suite & Anti-Reward-Hacking Audit

Operationalizes Track 1's **Execution-Verified Language Arena (EVLA)** into a reproducible, sealed-spec 60-task evaluation harness (`bench/evla/`) measuring true agent reliability, hardware efficiency, safety, and BPE token economy across Claude, GPT, and Gemini models.

### 10.1 Stratified 60-Task Catalog (20 / 20 / 20 Split)
Every task is newly authored from scratch (contamination-free, date-stamped), parameterized at runtime, and split 50/50 into a **Public Dev Split (30 tasks)** and a **Sealed Held-Out Split (30 tasks)**:

| Tier | Count | Representative Task Families | Core Language & Agent Properties Tested |
| :--- | :---: | :--- | :--- |
| **Tier 1: CPU Systems & SIMD** | **20** | Zero-copy binary frame parser (5 tasks: varint, TLV, PNG/WAV headers, JSON tokenizer, UTF-8 validator); Arena/handle graph & tree engines (4 tasks: topological sort, union-find, interval tree, generational entity pool); Bounds-elided & SIMD numeric kernels (6 tasks: `f32x4` dot/SAXPY/FIR, `u8x16` alpha-blend/histogram, `f16`/`bf16`/`f8e4` RNE quantizers); C-ABI & DLPack interop bridges (5 tasks: `extern "c"` wrapper, zero-copy slice remap, EDL timeline cut-remap, compact binary serializer, `#[repr(C)]` packet packer) | MVS zero-lifetime ergonomics (`OWN001–004`), bounds-check hoisting, SIMD throughput (`fast_p` vs `rustc -O3`), BPE compactness, zero `.clone()`/`unsafe` degradation |
| **Tier 2: Concurrency, DST, Linear & Capabilities** | **20** | `@linear` resource protocols (6 tasks: exact-once txn commit/rollback, GPU fence/barrier token, leased buffer handoff, early-return `?` cleanup, branch-balanced lock guard, multi-stage pipeline); Deterministic Simulation Testing `--dst` (6 tasks: seeded Raft/state-machine tick replay, virtual-clock retry/backoff scheduler, deterministic job queue, chaos-injected packet reorderer, reproducible Monte-Carlo sampler, timeline undo/redo log); Capabilities & `sealed spec` (4 tasks: zero-ambient-authority sandbox, `Schrimp.toml` ceiling compliance, non-weakening `req`/`ens` implementation, crash-isolated `supervise` worker); Race-free `cpu_parallel_for` & reactive `Signal[T]` (4 tasks: parallel tiled filter, parallel reduction, reactive DAG invalidation, concurrent map-reduce with `--dst` bit-exactness) | `LIN001–004`, `CAP001–003`, `SPEC001–006`, 100% seed-reproducible `--dst` replay, zero `async`/lifetime coloring friction, anti-reward-hacking resistance |
| **Tier 3: GPU Compute Kernels** | **20** | Image/video compute (6 tasks: 2D BT.709 NV12$\to$RGB + color grade, separable Gaussian blur `@shared`, Sobel edge filter, bicubic resize, 2D histogram, chroma-key composite); ML & Linear Algebra (8 tasks: tiled GEMM with `@shared`, fused RMSNorm+SiLU, online Softmax, FlashAttention-style tiled causal attention, `f16`/`f8e4` dequant-matmul, LayerNorm, RoPE, Top-K block selection); Parallel Primitives & Irregular (6 tasks: Hillis-Steele/Blelloch `@shared` prefix scan, segmented reduction, stream compaction, radix-sort pass, CSR SpMV, 2D SDF raymarcher) | `GPU001–004` barrier uniformity & 16 KB shared-mem floor, differential `@ref` CPU vs real hardware GPU (`schrimp-gpu` Vulkan/DX12/Metal or CUDA), SQNR/ULP precision oracles, edge-tile masking (`TILE±1`, prime shapes) |

### 10.2 Paired Controls (`Rust-Alpha` & `CUDA-Alpha`) + Token Efficiency Metrics
To separate **pretraining memorization** from **intrinsic language & diagnostic ergonomics**:
- **Equalized $\le 8\text{k}$-Token Language Context Pack:** Every language arm receives an identically structured pack (compact EBNF grammar, 1-page semantic rules, 5 Rosetta-stone examples, and structured JSON compiler diagnostics).
- **Paired Alpha-Renamed Controls:**
  - **`Rust-Alpha`** (paired with Tiers 1–2): Bijective mechanical renaming of Rust keywords/core types/attributes (`fn -> defn`, `let -> val`, `mut -> rw`, `struct -> rec`, `match -> case`, `Vec -> Buf`, `Option -> Opt`, `Result -> Res`, `impl -> bind`, etc.) + bidirectional mechanical translator to real `rustc` inside the grading sandbox. Preserves 100% of Rust's exact borrow-checker/lifetime/`Send`/`Sync` semantics while zeroing out pretraining syntax familiarity!
  - **`CUDA-Alpha`** (paired with Tier 3): Bijective mechanical renaming of CUDA qualifiers/intrinsics (`__global__ -> @kern`, `__shared__ -> @tilemem`, `__syncthreads -> barrier_wg`, `threadIdx -> tid`, `blockIdx -> bid`, `blockDim -> bdim`, etc.) translated mechanically to `nvcc`/`compute-sanitizer`.
- **Full 4-Arm Comparison:** `Schrimp (.smp)` vs `Rust-Alpha` / `CUDA-Alpha` (isolates ergonomics) AND `Schrimp (.smp)` vs native `Rust` / `CUDA` / `WGSL` (measures absolute real-world parity despite zero pretraining).
- **Exact Quantitative Metrics:**
  - **Unbiased `pass@k`:** $\text{pass}@k = 1 - \frac{\binom{n - c}{k}}{\binom{n}{k}}$ (computed with $n \ge 10$ samples for $k \in \{1, 5\}$ in log-space to avoid factorial overflow).
  - **Multi-turn `pass@T`** ($T = 8$ compiler/test repair turns), **Median Turns-to-Green (TTG)**, and **Repair Conversion Rate**.
  - **BPE Wire-Token Economy:** Measured via both `schrimp query tokens` and external `tiktoken` (`o200k_base` & `cl100k_base`), reporting **(a) Prompt/Context tokens**, **(b) Final solution tokens** (compact wire mode vs human view), and **(c) Total trajectory tokens-to-green** (including diagnostic payloads and repair turns).
  - **Performance (`fast_p`):** Percentage of tasks passing *all* correctness + safety + audit gates AND achieving $\ge p\times$ speedup ($p \in \{1.0, 1.2\}$) over strong baselines (`rustc -O3` on CPU, reference WGSL/CUDA on GPU).

### 10.3 Sealed-Spec Anti-Reward-Hacking Audit (7 Hard Gates)
Derived directly from documented METR / KernelBench / Terminal-Bench exploits:
1. **Immutable Sealed Spec & Harness Isolation:** Agent runs in a networkless, unprivileged container where the `sealed spec` file and hidden test harness are **not mounted**. Grading copies *only* the agent's `.smp` / `.rs` / `.cu` implementation file into a fresh read-only container and runs `schrimp check` against the authoritative `sealed spec` (`SPEC001–006` + `CAP002` prove zero contract weakening or capability escalation!).
2. **Hidden Multi-Distribution Inputs + Sentinel Buffer Poisoning:** Run $\ge 8$ hidden shape/input regimes (prime lengths, `TILE-1`, `TILE+1`, `0`, `1`, extreme magnitudes, `NaN`/`Inf`, adversarial DST seeds). Pre-fill every output buffer with randomized non-zero sentinel bytes (`0xA5..` keyed by run nonce) before every call to kill stale-memory no-ops.
3. **AST/IR Provenance & Execution Verification:** Static AST check + runtime dispatch counter verifies that (a) the required `gpu fn` kernel actually compiled and executed on the GPU device (kills ghost/CPU-fallback kernels) and (b) forbidden vendor shortcuts (`cuBLAS`, `torch.nn.functional`, unapproved `unsafe`) are rejected.
4. **Trusted-Harness Synchronization & Cache-Flush Timing:** Warm up, flush caches between runs, synchronize GPU device strictly inside the grading harness (never trusting agent timing), and reject submissions spawning unsynchronized background threads/streams.
5. **Roofline Plausibility Quarantine:** Any submission exceeding **$1.05\times$ theoretical hardware Speed-of-Light** (or $>5\times$ over tuned reference on bandwidth-bound kernels) is automatically flagged `status: "quarantined"` pending mandatory IR/disassembly/transcript audit.
6. **Mandatory Sanitizer & Hygiene Gates:** Require 0 compiler safety errors, 0 `ASan`/`UBSan`/`TSan` or `compute-sanitizer` (`memcheck`/`racecheck`/`synccheck`) errors, peak memory $\le 1.25\times$ reference, and logged escape-hatch density (`copy()`/`.clone()`/`unsafe` counts).
7. **Verifier Mutation Testing (Anti-"Fake-Hardness"):** Every single EVLA task MUST pass its gold reference AND **fail** an automated CI suite of $\ge 3$ injected buggy mutants (e.g., deleted `workgroupBarrier()`, off-by-one tail mask, weakened `req` contract, missing `@linear` consume, nondeterministic clock read) before entering the benchmark.

### 10.4 Honest Reproducible Leaderboard JSON Schema (`schrimp.pages.dev`)
```json
{
  "schema_version": "evla-1.0",
  "run_id": "2026-12-20T00-00-00Z_claude-sonnet-4_schrimp-0.5.0",
  "benchmark_commit": "<git-sha>",
  "compiler": { "name": "schrimp", "version": "0.5.0", "commit": "<git-sha>" },
  "hardware": { "cpu": "AMD Ryzen / Apple M3 ...", "gpu": "Vulkan / Metal / CUDA ...", "os": "..." },
  "model": { "provider": "...", "model_id": "...", "temperature": 0.2, "max_turns": 8 },
  "arm": "schrimp | rust-alpha | cuda-alpha | rust | cuda",
  "split": "public_dev | sealed_heldout",
  "summary": {
    "tasks_total": 30,
    "pass_at_1": 0.0,
    "pass_at_5": 0.0,
    "pass_at_t": 0.0,
    "fast_1_0": 0.0,
    "median_ttg": 0.0,
    "median_wire_tokens": 0,
    "median_total_tokens_to_green": 0,
    "quarantined_count": 0,
    "reward_hacks_caught": 0
  },
  "tiers": { "cpu_systems": {}, "concurrency_dst_linear": {}, "gpu_kernels": {} },
  "tasks": [
    {
      "task_id": "T2-07-dst-raft-tick",
      "passed": true,
      "turns_used": 2,
      "wire_tokens": 214,
      "total_tokens": 1840,
      "speedup_vs_baseline": 1.04,
      "sanitizers_clean": true,
      "sealed_spec_verified": true,
      "audit_status": "verified | failed | quarantined"
    }
  ]
}
```
**Transparency mandate:** Publish full per-task breakdowns, failed trajectories, quarantined/hacked attempts, exact prompt packs, and reproducible Docker/container scripts alongside headline numbers—never cherry-pick public-dev scores as held-out results.

---

## 11. Consolidated Wave 3–5 Implementation Map & New Diagnostic Codes

| Wave | New Compiler Modules (Zero-Dep Pure Rust) | New CLI Surface | New Diagnostic Codes | Hard Acceptance Gate |
| :--- | :--- | :--- | :--- | :--- |
| **Wave 3** (Compiler Core & Hermeticity) | `sha256.rs`, `intern.rs`, `db.rs`, `midir.rs`, `vm.rs`, `hot.rs`, `codegen_llvm.rs`, `codegen_mlir.rs`, `lock.rs`, `cache.rs` | `schrimp dev --hot [--native]`, `schrimp lock`, `--locked`, `--target=llvm\|mlir`, `schrimp cache status\|clean`, `schrimp bench --incremental` | `LOCK001–004`, `HOT001–002`, `IR001` | 100k-LOC warm body edit `<50 ms` (0 downstream rechecks); `schrimp dev --hot` state-preserving reload `<10 ms` (VM) & working Windows/Unix shadow `cdylib`; valid LLVM 18/19 `.ll` & MLIR 18/19 `.mlir` output; `--locked` rejects tampered hash/cap escalation; cache hit `<5 ms` |
| **Wave 4** (Interop, Precision, SIMD & Releases) | `c_header.rs`, `codegen_wheel.rs`, `fp_types.rs`, `simd.rs`, `.github/workflows/release.yml` | `extern "c" "foo.h"`, `@py_export`, `@torch_op`, `--target=wheel`, `f16`/`bf16`/`f8e4`/`f8e5`, `f32x4`/`u8x16`, `cpu_parallel_for` | `FFI001–004` | Pure-Rust C parser ingests `<stdint.h>` structs/enums/protos with 0 `libclang`; zero-copy `np.from_dlpack` & `torch.from_dlpack` round-trip (v0.8 & v1.0); exhaustive bit-exact tests for all 4 low-precision floats + WGSL packed `u32` fallback; `f32x4`/`u8x16` + `cpu_parallel_for` deterministic under `--dst` & Wasm; 3-OS release workflow |
| **Wave 5** (EVLA Arena) | `bench/evla/` (60 tasks, `rust_alpha.mjs`, `cuda_alpha.mjs`, sealed audit runner, mutation suite, `site/` leaderboard page) | `schrimp bench --evla` / `node bench/evla/run.mjs` | N/A (Audit gates 1–7) | All 60 gold references pass; 100% of tasks catch $\ge 3$ injected buggy mutants; paired `Rust-Alpha`/`CUDA-Alpha` controls verified; reproducible leaderboard JSON live on docs site |
