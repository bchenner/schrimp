# Track 12: Wave 1 Pre-Implementation Engineering Spec — Syntax, Sandboxed `comptime`, DST Fault Injection & Zero-Color Concurrency

> **Scope:** Pre-implementation technical blueprints, data layouts, algorithms, and edge-case tables for **Schrimp (`.smp`) Wave 1** (`CHECKLIST.md` §1 & §2 remaining items), mapped directly onto `compiler/src/`.
> **Design constraints:** Strict LL(1) brace-delimited grammar, ≤35 hard-keyword budget (new keywords contextual), zero external runtime dependencies in generated Rust, zero `'a` lifetime / `Send` / `Sync` / `async` leakage into `.smp` source, and `<50 ms` check latency.

---

## 0. Wave 1 Compiler Architecture Map

| # | Feature (Checklist §1 / §2) | Primary `compiler/src/` Touchpoints | New / Extended Diagnostics | Keyword Budget Impact |
| :-: | :--- | :--- | :--- | :--- |
| 1 | Outline-first `declare` skeletons | `lexer.rs`, `ast.rs`, `parser.rs`, `resolver.rs`, `check.rs`, `fmt.rs`, `lib.rs` | `DEC001–DEC008` | +1 **contextual** (`declare`) |
| 2 | Inline `inspect` snapshots (`test --update`) | `check.rs`, `codegen_rust.rs`, `lib.rs` | `TST001–TST002` | 0 (built-in fn) |
| 3 | Pure sandboxed `comptime` | `ast.rs`, `parser.rs`, **`comptime_eval.rs`** *(new)*, `check.rs`, `codegen_rust.rs`, `codegen_wgsl.rs` | `CMP001–CMP005` | 0 (`comptime` already contextual) |
| 4 | Structural open records (`..rest`) | `ast.rs`, `parser.rs`, `check.rs`, `codegen_rust.rs`, `fmt.rs` | `REC001–REC003`, `GPU005` | 0 (reuses `..`) |
| 5 | Multidimensional stride slicing & broadcasting | `ast.rs`, `parser.rs`, `check.rs`, `codegen_rust.rs`, `fmt.rs` | `SLC001–SLC003`, `OWN004` | 0 (reuses `..`, `::`, `:`) |
| 6 | XGrammar 2 / Type-aware token pruning (`query grammar`) | **`grammar.rs`** *(new)*, `lib.rs` | — | 0 |
| 7 | `DenseArena[T]` + debug cross-arena `arena_id` guard | `check.rs`, `codegen_rust.rs` | runtime trap + `OWN001` | 0 (stdlib type) |
| 8 | Full DST fault-injection suite (`DetMap`, strict FP, `buggify`, `DebugAllocator`) | `check.rs`, `codegen_rust.rs`, `lib.rs` | `DST001–DST002` | 0 (built-ins + flags) |
| 9 | Zero-color capability concurrency (`cap io: Io` / `cpu_scope`) | `ast.rs`, `parser.rs` (closures), `check.rs`, `codegen_rust.rs`, `fmt.rs` | `CON001–CON003`, `LIN001–004` | 0 (reuses `|`, `||`, `cap`) |

---

## 1. Outline-First `declare` Spec Skeletons (MoonBit 1.0 Pattern)

### 1.1 Design Goals & Relationship to `sealed spec`
MoonBit 1.0's `declare` keyword allows architects or planning agents to lock public types, function prototypes, and contracts **before** any implementation bodies exist, enabling parallel multi-agent implementation without signature drift.
- **`sealed spec S { ... }`** remains Schrimp's grouped, human-owned tamper-resistant ceiling (often in a read-only spec file).
- **`declare`** provides **per-item outline skeletons** inline or in a sibling `.smp` interface module, allowing `schrimp check --outline` to type-check and ownership-check callers and tests while bodies are still stubbed.

### 1.2 Exact LL(1) Syntax
`declare` is a **contextual keyword** (`TokenKind::Declare`, added to `Parser::contextual_ident_name` so `let declare = 1;` remains valid). Canonical order puts `declare` first:

```rust
// Function skeleton (bodyless; contracts preserved; optional trailing `;`)
declare pub fn decode_frame[T: Copy](cap io: Io, src: []u8, mut out: []T) u64!str
  req src.len() > 0;

// GPU kernel skeleton
declare pub gpu fn grade_nv12(y_in: []u32, uv_in: []u32, mut rgba: []u32, width: u32, height: u32);

// Opaque struct/enum skeleton (impl chooses concrete fields/variants)
declare pub struct Timeline;
declare pub enum DecodeErr;

// Structural struct/enum skeleton (impl must match exact fields/variants)
declare pub struct FrameMeta { pts_ms: i64, width: u32, height: u32 }
declare pub const MAX_TRACKS: usize;
```

### 1.3 Concrete Blueprint (`compiler/src/`)
1. **`lexer.rs` & `parser.rs`:**
   - Add `TokenKind::Declare` (`"declare" => TokenKind::Declare`) and register it in `Parser::contextual_ident_name` and `Parser::sync_item`.
   - In `Parser::parse_item()`, check `TokenKind::Declare` **before** `TokenKind::Pub`. (If `pub declare` is encountered, recover cleanly and emit a `MachineApplicable` suggestion to swap to `declare pub`.)
   - Parse `declare` followed by optional `pub`, then dispatch on `fn` / `gpu` / `unsafe` (via existing `parse_fn_sig`), `struct` (if `{` follows, parse fields; else eat optional `;` with `fields: None`), `enum` (same), or `const Name: Type;`.
2. **`ast.rs`:**
   ```rust
   pub enum Item {
       // ...existing variants...
       Declare(DeclareItem),
   }

   #[derive(Debug, Clone)]
   pub enum DeclareItem {
       Fn(FnSig),
       Struct {
           attrs: Vec<Attr>,
           is_pub: bool,
           name: String,
           type_params: Vec<TypeParam>,
           fields: Option<Vec<FieldDecl>>, // None = opaque outline
           span: Span,
       },
       Enum {
           attrs: Vec<Attr>,
           is_pub: bool,
           name: String,
           type_params: Vec<TypeParam>,
           variants: Option<Vec<VariantDecl>>,
           span: Span,
       },
       Const {
           is_pub: bool,
           name: String,
           ty: TypeExpr,
           span: Span,
       },
   }
   ```
3. **`resolver.rs`:**
   - Register `Item::Declare` in the per-module `exports` table (`name -> is_pub`) so sibling modules can `use api::{decode_frame};` against an outline before implementation.
   - Deduplicate visibility collisions cleanly: a `declare pub fn f` + concrete `pub fn f` in the same module is valid (the implementation fulfills the declaration).
4. **`check.rs` & `lib.rs`:**
   - Add `CheckMode { Strict, Outline }` (`schrimp check --outline` / `--allow-unimplemented`).
   - Pre-populate `fns`, `structs`, `enums`, and `consts` with `declare` items if no concrete impl exists yet so downstream callers type-check against the declared contract.
   - Verify every `DeclareItem` against its concrete implementation:
     - **Missing impl:** `DEC001` (**Error** in `Strict` / `build` / `run` / `test`; **Warning** in `--outline`).
     - **Visibility:** `imp.is_pub != decl.is_pub` → `DEC002`.
     - **Generics & bounds:** Exact arity and normalized bound sets (`Ord + Copy` == `Copy + Ord`) → `DEC003`.
     - **Params & capabilities:** Count, `ParamMode`, `TypeExpr` exact match → `DEC004`; undeclared extra `cap` → `CAP002`.
     - **Return & qualifiers:** `ret`, `is_gpu`, `is_unsafe` exact match → `DEC005`.
     - **Non-weakening contracts:** Canonicalize each `req`/`ens`/`inv` expression via compact formatter string (upgrading `SPEC004` too, which currently checks `.len()` only!); every declared contract expression must appear in the implementation → `DEC006`.
     - **Duplicate `declare`:** Two `declare` items with the same symbol name → `DEC007`.
     - **Struct/Enum mismatch:** Opaque `declare struct S;` accepts any `struct S { ... }` with matching visibility + type params; structural `declare struct S { ... }` requires identical field names, order, and types → `DEC008`.
   - Extend `query_graph_json` to emit `"declared": true, "implemented": bool` so orchestrator agents can query remaining unimplemented work in one JSON call.
5. **`codegen_rust.rs` / `codegen_wgsl.rs` / `fmt.rs`:**
   - `Item::Declare(_)` emits **nothing** in Rust/WGSL codegen (concrete items emit the code; `build`/`run` block on `DEC001`).
   - `fmt.rs` round-trips `declare` identically in `--compact` and `--human`.

### 1.4 Multi-Agent Workflow Rules & Edge Cases

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Rule |
| :--- | :--- | :--- | :--- |
| Architect–Worker contract drift | Worker changes param mode (`mut` → read) or drops `req` | Reject immediately at `schrimp check` with secondary span pointing at `declare` | `DEC004`, `DEC006` |
| Silent capability escalation | Worker adds `cap net: Net` to a pure `declare fn` | Blocked by capability ceiling check | `CAP002` |
| Building an incomplete outline | Running `schrimp build` or `schrimp test` with unfulfilled `declare` | Hard error; `--outline` is strictly forbidden on `build`/`run` | `DEC001` |
| Cross-file `declare` fulfillment | `spec.smp` holds `declare pub fn f`, `impl.smp` imports `spec` and defines `f` | `resolver.rs` merges items; `check.rs` pairs `Declare(f)` with `Fn(f)` across merged module graph | Supported cleanly |
| `pub declare fn` typo | Agent puts `pub` before `declare` | Parse-recover and emit `MachineApplicable` edit rewriting to `declare pub fn` | `SYN003` + auto-fix |
| Opaque struct field access before impl | Caller reads `t.tracks` on opaque `declare struct Timeline;` | Reject unknown field until concrete struct exists; allow passing `Timeline` by value/borrow | Type error |

---

## 2. Inline Snapshot / Expect Testing (`inspect(val, "...")` + `schrimp test --update`)

### 2.1 Design Goals (MoonBit 1.0 & Rust `expect-test` / `insta` Pattern)
Inline snapshot testing replaces verbose manual assertion boilerplate with self-synchronizing expectations:
```rust
test timeline_remap {
  let out = remap_words(words, cuts);
  inspect(out, "[0, 120, 240]")
  // Or 1-argument skeleton filled automatically on `schrimp test --update`:
  inspect(out.len())
}
```
Unlike Rust's `expect-test` (which must re-lex source files at runtime because `line!()`/`column!()` lack exact byte spans), Schrimp owns the parser and `Span { start, end }` directly—making surgical byte-span patching exact, comment-preserving, and CRLF-safe.

### 2.2 Exact Compile-Time Span Capture & Runtime Patch Protocol
1. **Static validation (`check.rs`):**
   - `inspect` is allowed inside `test` blocks (and helpers called by tests).
   - Arity must be `1` (`inspect(val)`) or `2` (`inspect(val, "lit")`).
   - In the 2-argument form, arg 1 **must** be `ExprKind::Str(_)`; passing a variable or expression emits **`TST001`** ("expected string literal as second argument to `inspect`") so `--update` can never overwrite arbitrary code.
2. **Span lowering (`codegen_rust.rs`):**
   - **2-arg form `inspect(val, "old")`:** capture `arg1.span` (exact UTF-8 byte offsets covering both opening `"` and closing `"`). Emit:
     ```rust
     __smp_inspect(file_path, span_start, span_end, true, &__smp_fmt_inspect(&val), "old");
     ```
   - **1-arg form `inspect(val)`:** capture zero-width span at `call_expr.span.end - 1` (immediately before the closing `)`). Emit:
     ```rust
     __smp_inspect(file_path, insert_pos, insert_pos, false, &__smp_fmt_inspect(&val), "");
     ```
     On `--update`, replacement string is `format!(", \"{}\"", escape_schrimp_str(&actual))`.
3. **Deterministic canonical serializer (`SmpInspect` trait in runtime prelude):**
   - Do **not** rely on Rust's raw `{:?}` directly: `HashMap` randomizes order, `String` double-quotes itself unpredictably across nesting levels, and NaN bit patterns vary.
   - Emit `trait SmpInspect { fn smp_inspect(&self) -> String; }` implemented for primitives, `String` (prints raw value at top level, quoted inside containers), `Vec<T>`, `Option<T>`, `Result<T, E>`, `DetMap<K, V>` (sorted keys), `Vec2`/`Vec3`/`Vec4`, `Id<T>`, and auto-derived for user `struct`/`enum` declarations. Canonicalize any floating-point `NaN` to `"NaN"`.
4. **Update Mode Execution (`cmd_test` in `lib.rs`):**
   - Add `--update` / `-u` flag to `schrimp test`.
   - Before running the compiled test binary, hash the target source file (64-bit FNV-1a) and pass `SCHRIMP_UPDATE_INSPECT=<tmp_jsonl>` to the child process.
   - Inside `__smp_inspect`:
     - **Normal mode:** if `actual != expected`, record structured mismatch and panic (`inspect mismatch at bytes start..end:\n  expected: ...\n  actual:   ...\n  hint: run 'schrimp test <file> --update'`).
     - **Update mode:** **do NOT panic** on mismatch; append one JSONL line `{"file":...,"start":S,"end":E,"has_arg":B,"actual":...}` to the patch file and continue so **every** `inspect` in the test function updates in one single pass!
5. **Reverse Byte-Order Surgical Patcher (`lib.rs`):**
   ```rust
   // 1. Group patches by file path; verify source file hash unchanged.
   // 2. Deduplicate identical (start, end, actual).
   //    If two records share (start, end) with DIFFERENT `actual`, abort with TST002!
   // 3. Sort ascending first to validate zero overlap & valid UTF-8 char boundaries:
   //    assert!(prev.end <= cur.start && src.is_char_boundary(cur.start) && src.is_char_boundary(cur.end))
   // 4. Reverse-sort descending by `start` so earlier byte offsets NEVER shift:
   patches.sort_by_key(|p| std::cmp::Reverse(p.start));
   for p in &patches {
       let repl = if p.has_arg {
           format!("\"{}\"", escape_schrimp_str(&p.actual))
       } else {
           format!(", \"{}\"", escape_schrimp_str(&p.actual))
       };
       src.replace_range(p.start..p.end, &repl);
   }
   // 5. Write atomically via sibling temp file + rename.
   ```

### 2.3 String Escaping Round-Trip Contract
`lexer.rs` decodes exactly `\n`, `\r`, `\t`, `\\`, `\"`, `\0`. Therefore `escape_schrimp_str(s)` must encode:

| Input Char | Escaped Output | Lexer Round-Trip (`lex(escaped)`) |
| :---: | :---: | :--- |
| `\` | `\\` | `\` |
| `"` | `\"` | `"` |
| `\n` | `\n` | LF (`0x0A`) |
| `\r` | `\r` | CR (`0x0D`) |
| `\t` | `\t` | TAB (`0x09`) |
| `\0` | `\0` | NUL (`0x00`) |
| Other valid UTF-8 | verbatim | verbatim (UTF-8 preserved) |

### 2.4 Critical Edge Cases & Gotchas

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Guard |
| :--- | :--- | :--- | :--- |
| **Forward-order byte-shift corruption** | Updating 2+ `inspect` calls top-to-bottom | Strictly apply patches in **descending `byte_start` order** (`Reverse(p.start)`) | Invariant in `cmd_test` |
| **`inspect` inside loop / reused helper** | Same AST call site hit with `"0"` then `"1"` | Idempotent hits (`actual_1 == actual_2`) deduplicate cleanly; conflicting hits on same span abort patching | `TST002` |
| **Imported helper file span mismatch** | `resolver.rs` merges items from `helper.smp` into entry `Program`; applying `helper.smp` byte span to `main.smp` corrupts `main.smp`! | Tag each `Item`/`FnDecl` with `source_file: PathBuf` in `resolver.rs` (or restrict `inspect` to the entry file until `FileId` is stored on `Span`) | `source_file` tag on `FnDecl`/`TestDecl` |
| **Formatting / CRLF corruption** | Running `fmt.rs` on `--update` strips comments or flips `\r\n` → `\n` | Never run `fmt.rs`; splice raw UTF-8 byte ranges directly in original file buffer | Surgical `replace_range` |
| **Multiline snapshots on Windows** | Actual output contains `\r\n` vs `\n` | Escape `\r` and `\n` explicitly as `\\r`/`\\n` inside string literal (keeps compact wire mode 100% lossless!) | `escape_schrimp_str` |
| **Concurrent external edit during slow test** | User/agent edits `.smp` file while `rustc` + test binary runs | Compare pre-run vs post-run FNV-1a file hash; abort write if file changed on disk | Hash guard before write |
| **Panic before later `inspect` in same test** | First `inspect` fails in `--update` mode | Suppress panic on mismatch while `SCHRIMP_UPDATE_INSPECT` is set; still fail on non-`inspect` panics | Non-aborting update collector |

---

## 3. Pure Sandboxed `comptime` (Zig `comptime` + Rust `const fn`)

### 3.1 Design Goals & Why It Replaces Procedural Macros
Procedural macros execute arbitrary compiled host code during build—causing slow compiles, broken IDE tooling, cross-compilation pain, and supply-chain RCE. Schrimp's `comptime` runs a **pure, fuel-bounded AST/value interpreter** inside `compiler/src/comptime_eval.rs` with zero OS access, zero I/O, and full type/ownership checking.

### 3.2 Exact Syntax (Zero New Keywords)
`comptime` is already a contextual keyword (`TokenKind::Comptime` in `lexer.rs`):
```rust
comptime fn build_crc_word(seed: u32) u32 {
  let mut x = seed;
  for i in 0..8 {
    if (x & 1) != 0 { x = (x >> 1) ^ 0xEDB88320; } else { x = x >> 1; }
  }
  x
}

@comptime_fuel(250000)
const GAMMA_LUT: [f32; 4] = comptime {
  comptime_assert(size_of[Vec4]() == 16, "Vec4 must be 16-byte GPU aligned");
  [0.0, 0.25, 0.5, 1.0]
};
```
- `comptime fn` can be invoked **both** at compile time (inside `comptime { ... }`, `const`, array lengths) **and** at runtime (like Rust `const fn`).
- `comptime { ... }` is an expression evaluated once during compilation and folded into a typed constant before Rust/WGSL codegen.

### 3.3 Concrete Interpreter Blueprint (`compiler/src/comptime_eval.rs`)
1. **AST Extensions (`ast.rs`):**
   - Add `pub is_comptime: bool` to `FnSig`.
   - Add `ExprKind::Comptime(Block)` to `ExprKind`.
2. **Deterministic Value Domain (`ComptimeVal`):**
   ```rust
   #[derive(Debug, Clone, PartialEq)]
   pub enum ComptimeVal {
       Int(i64),
       Float(f64), // NaN canonicalized to 0x7ff8_0000_0000_0000
       Bool(bool),
       Str(String),
       Array(Vec<ComptimeVal>),
       Struct { name: String, fields: BTreeMap<String, ComptimeVal> },
       Enum { name: String, variant: String, payload: Option<Box<ComptimeVal>> },
       Void,
   }
   ```
3. **Two-Layer Purity Sandbox (`CMP001`):**
   - **Static (`check.rs`):** A `comptime fn` or `comptime { ... }` block MUST have:
     - Zero `cap` parameters and zero ambient/capability calls (`Clock`, `Rng`, `Io`, `Fs`, `Net`, `Env`, `Gpu`, `CpuPool`).
     - Zero `unsafe` blocks, zero `gpu fn` calls, zero `supervise`, zero `extern` calls.
     - Only calls to other `comptime fn`s or whitelisted pure compiler intrinsics (`size_of[T]()`, `align_of[T]()`, `comptime_assert`, bitops, integer/float math).
     - Any violation → **`CMP001`**.
   - **Dynamic (`comptime_eval.rs`):** The interpreter struct holds **only** `fns`, `consts`, `structs`, `fuel`, `call_depth`, `alloc_bytes`—zero OS handles, zero `std::fs`/`std::env`/`std::time` imports in the module!
4. **Fuel, Recursion, & Allocation Budgets (`CMP002` / `CMP003`):**
   ```rust
   pub struct ComptimeLimits {
       pub fuel_remaining: u64,   // default: 100_000 steps; max via @comptime_fuel: 10_000_000
       pub max_call_depth: u32,   // hard cap: 128
       pub alloc_bytes_used: usize,
       pub max_alloc_bytes: usize,// hard cap: 16 * 1024 * 1024 (16 MiB)
   }
   ```
   - Decrement `fuel_remaining` by `1` on **every** statement, expression evaluation, loop back-edge, and function call. At `0` → abort with **`CMP002`** ("compile-time evaluation exceeded step budget; possible infinite loop").
   - Increment `alloc_bytes_used` whenever allocating/concatenating `ComptimeVal::Str` or `ComptimeVal::Array` (defeats `s = s + s` exponential memory bombs in 30 steps!). Exceeding `max_alloc_bytes` or `max_call_depth` → **`CMP003`**.
5. **Const Folding Pipeline (`lib.rs`):**
   - Run `comptime_eval::evaluate_program(&mut prog, &mut diags)` right after `check_program_with_manifest` (or integrated into `check.rs` before codegen).
   - Replace every `ExprKind::Comptime(_)` and evaluable `ConstDecl.value` with its materialized AST literal (`Int`, `Float`, `Bool`, `Str`, `ArrayLit`, `StructLit`). Because folding outputs plain AST literals, **both `codegen_rust.rs` AND `codegen_wgsl.rs` gain `comptime` lookup tables for free!**

### 3.4 Edge-Case Table (`comptime`)

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic |
| :--- | :--- | :--- | :--- |
| Infinite loop or unbounded recursion | `while true {}` or `fn f(n) { f(n+1) }` | Fuel counter hits 0 or `call_depth > 128`; abort cleanly without hanging compiler | `CMP002` / `CMP003` |
| Exponential memory bomb in few steps | `for i in 0..30 { s = s + s; }` (30 steps → 1 GiB) | Track `alloc_bytes_used` against 16 MiB cap on every array/string growth | `CMP003` |
| Untrusted dep setting `@comptime_fuel(999999999999)` | Malicious dependency DoS-ing `schrimp check` | Clamp `@comptime_fuel` at hard compiler ceiling (`10_000_000` steps) | `CMP002` (clamped) |
| Signed overflow / divide-by-zero / OOB index | `i64::MIN / -1`, `1 / 0`, `arr[99]` | Use `checked_add`/`checked_div` + bounds check; report compile error instead of panicking compiler | `CMP005` |
| `comptime_assert(false, "msg")` | Invariant failure (e.g., struct alignment regression) | Emit clean structured error with user message & primary span | `CMP004` |
| Const-eval vs runtime float divergence | Host FMA or non-canonical NaN during `comptime` | Canonicalize NaN (`0x7ff8_0000_0000_0000`), avoid host-`libm` transcendentals unless using pure deterministic impl | Bit-exact IEEE-754 |
| Cyclic `const` definitions | `const A: i64 = B + 1; const B: i64 = A + 1;` | Maintain `evaluating: HashSet<String>` stack during const resolution | `CMP003` |

---

## 4. Structural Open Records (`struct Msg { role: str, ..rest }`)

### 4.1 Design Goals (Elm / Roc / TypeScript / Rust `#[serde(flatten)]` Synthesis)
AI/LLM HTTP APIs (chat messages, tool calls, usage telemetry, webhook events) constantly evolve by adding unknown fields. Closed structs break on unknown keys; untyped JSON maps lose O(1) typed field access and static safety.
- **Schrimp's solution:** Known fields live inline at static struct offsets (**O(1) direct field access**, zero hashing), while unknown fields spill into a trailing deterministic ordered map (`rest: DetMap[str, JsonVal]` by default, or `..rest: str` for lightweight `DetMap[str, str]`).
- **Avoids Rust `#[serde(flatten)]`'s 2× deserialization penalty:** Instead of buffering every key into an intermediate `serde::__private::de::Content` tree, `codegen_rust.rs` emits a **single-pass direct key-dispatch parser** matching known field literals first and inserting only truly unknown keys into `rest`!

### 4.2 Exact Syntax & Memory Layout
Reuses existing `TokenKind::DotDot` (`..`) — zero new keywords:
```rust
struct Msg {
  role: str,
  content: str,
  tokens: u32?,
  ..rest             // defaults to DetMap[str, JsonVal] (or `..rest: str` -> DetMap[str, str])
}

// Construction: `..rest` omitted -> empty DetMap; or explicit spread `..extra`
let m1 = Msg { role: "assistant", content: "ok", tokens: some(42) };
let m2 = Msg { role: "user", content: "hi", tokens: none, ..extra_fields };
// O(1) static access for known fields; ordered map access for unknown tail
let r = m1.role;
let trace = m1.rest.get("trace_id");
```

**Memory Layout (Generated Rust):**
```rust
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub role: String,                     // static offset 0 (O(1) direct access)
    pub content: String,                  // static offset 24
    pub tokens: Option<u32>,              // static offset 48
    pub rest: DetMap<String, JsonVal>,    // trailing deterministic BTreeMap (only allocated on insert)
}
```
*(Note: Omit `#[repr(C)]` on open structs since `DetMap` is not C-ABI or GPU-uploadable.)*

### 4.3 Concrete Blueprint (`compiler/src/`)
1. **`ast.rs` & `parser.rs`:**
   - Add `pub struct OpenRestField { pub name: String, pub val_ty: Option<TypeExpr>, pub span: Span }` and `pub open_rest: Option<OpenRestField>` to `StructDecl`.
   - In `Parser::parse_struct`: inside the `{ ... }` loop, if `self.eat(&TokenKind::DotDot)` is matched, parse `name`, optional `: TypeExpr`, verify no second `..rest` (`REC001`) and that `}` follows (after optional trailing comma/semi; non-trailing `..rest` emits `REC001`).
   - In `ExprKind::StructLit`: add `pub rest: Option<Box<Expr>>` to support `Msg { role: "a", ..map }`.
2. **`check.rs`:**
   - **`REC001`:** Multiple `..rest` clauses or `..rest` not in final position.
   - **`REC002`:** `..rest` identifier collides with a known field name in the same struct.
   - **`REC003` / `GPU005`:** Open structs cannot be marked `@repr(c)`, exported across `plugin interface` / C-ABI, or used in `gpu fn` buffers.
   - **Explicit `copy(x)`:** Open structs are non-Copy (own heap `DetMap`), so duplicating requires `copy(msg)`.
   - **`query_layout_json`:** Emit `"open_record": true, "gpu_16b_aligned": false`.
3. **`codegen_rust.rs` (Zero-Dep `JsonVal` + Single-Pass `from_json` / `to_json`):**
   - Emit lightweight `enum JsonVal { Null, Bool(bool), Int(i64), Float(f64), Str(String), Arr(Vec<JsonVal>), Obj(DetMap<String, JsonVal>) }` + minimal recursive-descent JSON lexer/parser in runtime prelude when open records are used.
   - For each open struct `S`, emit `S::from_json(src: &str) -> Result<S, String>` and `S::to_json(&self) -> String`:
     - **`from_json`:** Single pass over JSON object entries: `match key.as_str() { "role" => ..., "content" => ..., other => { rest.insert(other.to_string(), val); } }`. Track bitmask/booleans for required non-`Option` known fields; return `Err("missing required field ...")` if unset.
     - **`to_json`:** Emit known fields first, then iterate `self.rest` (deterministic sorted `BTreeMap` order!), **skipping any key matching a known field name** so duplicate JSON keys can never be emitted.

### 4.4 Edge-Case Table (Open Records)

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Guarantee |
| :--- | :--- | :--- | :--- |
| **Known/Rest key collision on serialize** | User manually executes `msg.rest.insert("role", ...)` | `to_json()` skips known keys in `rest` (or `set_extra` returns `false` on known keys); known typed field is always authoritative | Valid RFC 8259 JSON, zero duplicate keys |
| **Duplicate keys in incoming JSON** | `{"role":"user","role":"admin"}` | Last-write-wins or strict duplicate-key error (recommend strict error for security-sensitive AI roles, configurable) | `Err("duplicate key `role`")` |
| **Lossy stringification of nested JSON** | Unknown field is `{"usage": {"cached": 128}}` | Default `..rest` stores `JsonVal` (preserves nested objects, arrays, ints, bools, null losslessly on round-trip); opt-in `..rest: str` for flat string headers | Lossless JSON round-trip |
| **Missing required known field** | Payload omits `role` | `from_json` rejects missing non-optional known fields; `T?` known fields default to `None` | `Err("missing field `role`")` |
| **Non-deterministic key order in tests / DST** | Iterating `msg.rest` or comparing `to_json()` | Backed by `DetMap` (`BTreeMap`), guaranteeing identical lexical key ordering on every OS & seed | 100% deterministic |
| **Passing open record to GPU / C-ABI** | `gpu fn f(m: []Msg)` or `@repr(c)` | Reject statically at `check.rs` | `GPU005` / `REC003` |

---

## 5. Zero-Copy Multidimensional Stride Slicing (`a[1..5, ::2]`) & Broadcasting

### 5.1 Design Goals (NumPy / Odin / Burn / Rust `ndarray` + MVS Second-Class Borrows)
Video frames, audio spectrograms, and ML tensors require sub-region cropping, channel striding, axis reversal, and broadcasting (`a[1..5, ::2]`, `img[y0..y1, x0..x1, ::-1]`) with **zero heap allocation, zero data copies, and zero Rust `'a` lifetime annotations**.

### 5.2 Exact Syntax (LL(1) Multi-Axis Index Grammar)
Inside `[...]`, Schrimp accepts 1 to `MAX_RANK` (4) comma-separated `SliceArg` items, reusing existing `DotDot` (`..`), `DotDotEq` (`..=`), `Colon` (`:`), and `ColonColon` (`::`):
```rust
let sub = grid[1..5, ::2];        // rows 1..5, every 2nd col -> StridedView[f32, 2]
let rev = grid[.., ::-1];         // all rows, reversed cols (negative stride!)
let row = grid[3, 1..=7:2];       // index axis 0 (rank 2 -> rank 1!), cols 1,3,5,7
let bc  = broadcast(bias, [1080, 1920]); // 0-stride virtual stretch (read-only!)
```
- **Parser Disambiguation (`parser.rs`):** Inside `[ ... ]`, `:` never appears in ordinary expressions (type casts use `as`), making `[start] .. [end] [: step]` and `[start] : [end] [: step]` / `:: step` strictly LL(1):
  - `TokenKind::DotDot` / `DotDotEq` → range with omitted start (`..end`, `..`, `..:step`, `..::step`).
  - `TokenKind::ColonColon` → omitted start & end with explicit step (`::2`, `::-1`).
  - Expression `e` followed by `..` / `..=` / `:` → range starting at `e`; followed by `,` or `]` → scalar axis index `SliceArg::Index(e)` (reduces output rank by 1).

### 5.3 Compact `StridedView[T]` Descriptor Layout (Stack-Allocated, 100% Safe Rust)
Rather than raw `*const T` + byte strides (which invite pointer underflow UB on empty/negative slices), lower to a safe stack descriptor backed by a borrowed Rust slice `&'a [T]` + element offset + signed element strides:
```rust
#[derive(Clone, Copy, Debug)]
pub struct StridedView<'a, T, const R: usize> {
    pub data: &'a [T],       // backing slice (bounds-checked!)
    pub offset: usize,       // element index of logical (0, ..., 0) inside `data`
    pub shape: [usize; R],   // logical extents per axis
    pub strides: [isize; R], // signed element strides (negative = reverse, 0 = broadcast)
}

pub struct StridedViewMut<'a, T, const R: usize> {
    pub data: &'a mut [T],
    pub offset: usize,
    pub shape: [usize; R],
    pub strides: [isize; R], // INVARIANT: strictly injective (NEVER 0 when shape[k] > 1!)
}
```
- **Element Address Formula:**
  $$\text{phys}(i_0, \dots, i_{R-1}) = \text{offset} + \sum_{k=0}^{R-1} i_k \cdot \text{strides}[k]$$
  Verified with `isize::checked_mul` / `checked_add` and `phys >= 0 && (phys as usize) < data.len()`.
- **Contiguity Fast-Path (Direct SIMD / GPU Upload):**
  `is_c_contiguous()` checks in $O(R)$ whether every non-trivial axis satisfies `strides[R-1] == 1` and `strides[k] == strides[k+1] * shape[k+1] as isize` (with all strides `> 0`). When true, `.as_contiguous_slice() -> Option<&[T]>` returns `&self.data[self.offset .. self.offset + total_elems]` with **zero copy**!

### 5.4 Exact Negative & Stepped Stride Arithmetic (Eliminating Underflow Traps)
Given parent axis `(len: usize, p_stride: isize)` and slice `(start_opt: Option<isize>, end_opt: Option<isize>, step: isize, inclusive: bool)`:
```rust
fn slice_axis(
    offset: usize, len: usize, p_stride: isize,
    start_opt: Option<isize>, end_opt: Option<isize>, step: isize, inclusive: bool,
) -> (usize, usize, isize) {
    assert!(step != 0, "slice step cannot be zero");
    let len_i = len as isize;
    let new_stride = p_stride.checked_mul(step).expect("stride overflow");
    if len == 0 {
        return (offset, 0, new_stride); // NEVER compute len - 1 on empty axis!
    }
    if step > 0 {
        let s = start_opt.map(|x| norm_idx(x, len_i).clamp(0, len_i)).unwrap_or(0);
        let raw_e = end_opt.map(|x| norm_idx(x, len_i) + if inclusive { 1 } else { 0 }).unwrap_or(len_i);
        let e = raw_e.clamp(0, len_i);
        if e <= s {
            return (offset, 0, new_stride); // Keep offset in-bounds when empty!
        }
        let ustep = step as usize;
        let new_len = ((e - s) as usize + ustep - 1) / ustep;
        let delta = s.checked_mul(p_stride).expect("offset overflow");
        let new_off = (offset as isize).checked_add(delta).expect("offset overflow") as usize;
        (new_off, new_len, new_stride)
    } else {
        // Negative step: default start = len - 1, default end = -1 (before index 0)
        let s = start_opt.map(|x| norm_idx(x, len_i).clamp(-1, len_i - 1)).unwrap_or(len_i - 1);
        let raw_e = end_opt.map(|x| norm_idx(x, len_i) - if inclusive { 1 } else { 0 }).unwrap_or(-1);
        let e = raw_e.clamp(-1, len_i - 1);
        if s <= e || s < 0 {
            return (offset, 0, new_stride);
        }
        let ustep = step.unsigned_abs();
        let new_len = ((s - e) as usize + ustep - 1) / ustep;
        let delta = s.checked_mul(p_stride).expect("offset overflow");
        let new_off = (offset as isize).checked_add(delta).expect("offset overflow") as usize;
        (new_off, new_len, new_stride)
    }
}
fn norm_idx(x: isize, len: isize) -> isize { if x < 0 { len + x } else { x } }
```

### 5.5 Broadcasting Compatibility & MVS Soundness Rules
1. **NumPy / Burn Broadcasting Algorithm:**
   - Right-align shapes `(A, B)` to `R_out = max(R_a, R_b)`; prepend missing leading axes as `(len = 1, stride = 0)`.
   - Pairwise from rightmost axis:
     - `a_k == b_k` → `out_k = a_k`, preserve strides.
     - `a_k == 1` → `out_k = b_k`, set `A`'s stride on axis `k` to **`0`**.
     - `b_k == 1` → `out_k = a_k`, set `B`'s stride on axis `k` to **`0`**.
     - Otherwise → incompatible broadcast shape (**`SLC002`**).
2. **MVS Second-Class Borrow Enforcement (`OWN004`):**
   - Extend `check.rs` (`OWN004`) to treat `StridedView[T]` / `View[T, ...]` identically to `[]T`: **cannot be stored in any `struct` or `enum` field, and cannot be returned if borrowed from a local binding**. This guarantees zero `'a` lifetime annotations in Schrimp while compiling cleanly to stack-scoped Rust references!
3. **Mutable Broadcast / Aliasing Ban (`SLC003`):**
   - **Soundness theorem:** Slicing (`step != 0`), axis indexing, and transposing an injective `StridedViewMut` inductively preserves strict injectivity (no two logical coordinates ever map to the same physical element). Only `broadcast` (setting `stride = 0` on an axis with `len > 1`) breaks injectivity and creates aliased mutable locations (instant Rust UB & LLVM `noalias` violation!).
   - **Rule:** `broadcast(...)` ONLY accepts and returns immutable `StridedView` (read-only). Attempting mutable broadcast or passing a broadcasted view to a `mut` parameter emits **`SLC003`**.

### 5.6 Edge-Case Table (Stride Slicing & Broadcasting)

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Guard |
| :--- | :--- | :--- | :--- |
| **Zero step (`::0`)** | `a[::0]` or `a[0..10:0]` | Compile error on constant `0`; deterministic panic on dynamic `0` | `SLC001` |
| **Empty slice + negative stride underflow** | `empty[::-1]` where `len == 0` | Short-circuit `if len == 0` before `len - 1`; return `(offset, 0, new_stride)` | Safe `isize` math |
| **Empty slice out-of-bounds offset** | `a[10..5]` (empty) pushing `offset` past `data.len()` | Keep original `offset` untouched whenever `new_len == 0` | Prevents OOB offset |
| **`isize` multiplication overflow** | Giant stride × huge negative step or shape product | Use `checked_mul`/`checked_add` everywhere in constructor | Deterministic trap |
| **Mutable broadcasting aliasing UB** | `mut v = broadcast(row, [4, 4]); v[0,0] = 1;` | Forbid `broadcast` on `mut` views statically (`StridedView` read-only only!) | `SLC003` |
| **Escaping view stored in struct** | `struct Crop { v: StridedView[u8] }` | Reject as second-class borrow; suggest owned `Vec` or `Arena` `Id` | `OWN004` |
| **Chained negative slices (`a[::-1][::-1]`)** | Reversing an already-reversed view | `new_stride = (-1) * (-1) = +1`, `new_off = old_off + (len-1)*(-1)` restores original `offset = 0` cleanly! | Verified by `slice_axis` |

---

## 6. XGrammar 2 / Semantics- & Type-Aware Token Pruning (`schrimp query grammar --ebnf`)

### 6.1 Design Goals (XGrammar 2 + `llguidance` + PLDI 2025 Type-Constrained Decoding)
Standard syntactic EBNF stops syntax errors, yet LLMs still hallucinate undefined variable names, call capability-forbidden functions, reference moved bindings (`OWN002`), or emit ill-typed expressions.
Upgrading `schrimp query grammar` in `compiler/src/grammar.rs` provides **two complementary tiers**:
1. **Syntactic EBNF (`--ebnf`, `--tag-dispatch`, `--format=xgrammar2|llguidance`):** Exact XGrammar 2 / GBNF-compatible grammar for zero syntax errors and code-span-only switching via `TagDispatch`.
2. **Semantics- & Type-Aware Pruning (`--cursor=<byte>` / `--fn=<name>` / `--json`):** Computes live in-scope symbols, capability ceilings, move-state, struct fields, and expected target type at the cursor—emitting **both** a specialized finite-symbol EBNF (runs today on stock XGrammar 2 & `llguidance`!) **and** a structured JSON oracle for PLDI-2025-style prefix-automaton decoders.

### 6.2 XGrammar 2 / `llguidance` EBNF Specification & `TagDispatch`
Verified XGrammar 2 / GBNF rules:
- Entry rule MUST be named `root ::= ...` (double-colon-equals `::=`, NOT `:=`).
- Rule names match `[a-zA-Z_][a-zA-Z0-9_.-]*`.
- Character classes (`[a-zA-Z0-9_]`, `[^"\\]`), quantifiers (`*`, `+`, `?`, `{m,n}`), and macros (`TagDispatch`).
- **Code-Span-Only Constrained Generation (`--tag-dispatch`):** Preserves unconstrained chain-of-thought reasoning outside code fences, then hot-swaps via XGrammar 2's Aho-Corasick `TagDispatch` automaton the instant `` ```smp\n `` is emitted:
  ```ebnf
  root ::= TagDispatch(("```smp\n", smp_fence), loop_after_dispatch=true)
  smp_fence ::= program ws "```"
  program ::= mod_decl? use_decl* item*
  ws ::= [ \t\r\n]*
  add_expr ::= mul_expr (ws ("+" | "-") ws mul_expr)*
  ```
- **`llguidance` Format (`--format=llguidance`):** Emits Lark-compatible syntax (`start: ...`, uppercase lexer terminals) with fast-forward deterministic literal prefixes (`"sealed spec "`, `"gpu fn "`) for ~50–100 µs/step on-the-fly Earley + regex-derivative masking.

### 6.3 Concrete Semantics- & Type-Aware Pruning Blueprint (`compiler/src/grammar.rs`)
1. **CLI Surface (`lib.rs`):**
   ```text
   schrimp query grammar <file.smp> [--ebnf] [--tag-dispatch] [--format=xgrammar2|llguidance] [--cursor=<byte>] [--json]
   ```
2. **Cursor Scope & Type Snapshot Algorithm:**
   - Run `lex` + error-tolerant `Parser` + `resolve_program`.
   - Locate the innermost `FnDecl` / `TestDecl` / `Block` spanning `cursor_byte` (reusing `check.rs`'s `BindingInfo` table up to `cursor_byte`).
   - Collect **live accessible environment**:
     - `live_locals`: all bindings where `moved_at.is_none()` (prunes `OWN002` moved locals & `LIN001` consumed `@linear` handles!).
     - `callable_fns`: all top-level functions whose `required_caps ⊆ active_caps` AND (`!in_gpu || is_gpu_helper || pure_math`) — **prunes `CAP001` and `GPU001` violations before a single token is sampled!**
     - `struct_fields`: `TypeName -> [(field_name, field_type)]`.
     - `expected_type`: bidirectional target type at cursor (`ret <cursor>`, `let x: T = <cursor>`, `f(a, <cursor>)`, `x = <cursor>`).
3. **Inhabitable-Type Reachability Filter (Mündler et al., PLDI 2025):**
   - Compute fixed-point set `inhabited: HashSet<TypeExpr>`:
     - Base: all primitive types (`i64`, `u32`, `f32`, `f64`, `bool`, `str`) + types of all `live_locals`.
     - Step: add `fn.ret` if every param type of a `callable_fn` is in `inhabited`; add `Struct` if all field types are in `inhabited`; add `Enum` if at least one variant payload is in `inhabited`; add `T?` / `Vec[T]` if `T` is inhabited.
   - Prune uninhabited types from type-annotation and expression productions so the LLM can **never** paint itself into an uncompletable dead-end state!
4. **Dynamic Specialized EBNF Emission (Stock XGrammar 2 Compatible):**
   - When `expected_type == Some(T)` at `--cursor`:
     - Emit `expr_T ::= literal_T | local_T | call_T | field_proj_T` where:
       - `local_T ::= "exposure" | "gain"` (ONLY live in-scope bindings of type `T`!)
       - `call_T ::= "clamp_f32" "(" ws expr_f32 "," ws expr_f32 "," ws expr_f32 ws ")" | ...` (ONLY capability-legal functions returning `T`!)
       - `field_proj_T ::= "cfg" "." "gamma" | ...` (ONLY struct locals having a field of type `T`!)
   - When `--json` is passed alongside `--cursor`, emit `{ "ebnf": "...", "expected_type": "...", "live_locals": [...], "callable_fns": [...], "pruned_moved": [...], "pruned_cap_blocked": [...], "inhabited_types": [...] }`.

### 6.4 Edge-Case Table (Constrained Decoding & Token Pruning)

| Edge Case / Failure Mode | Trigger | Required Handling | Mitigation |
| :--- | :--- | :--- | :--- |
| **BPE leading-space token splitting** | Grammar writes `"fn" ws ident` instead of `ws "fn" ws ident` | Allow `ws` **before** keywords/delimiters so BPE tokens like `" fn"` / `" let"` match intact without perplexity spikes | Leading `ws` on every production |
| **Left recursion blowing up PDA stack** | `expr ::= expr "+" expr` | Strictly use **right-factored / Kleene-star** LL(1) rules (`term (ws "+" ws term)*`) | Flat PDA stack, <100 µs/step |
| **Keyword hallucinated as new identifier** | `let fn = 1;` matching `[a-z]+` | Emit `new_ident` excluding all 25 core hard keywords (or negative lookahead/exclusion in `llguidance`) | Keyword exclusion rule |
| **Uninhabitable type dead-end** | Decoder lets LLM emit `let x: SecretHandle = ` with no constructor in scope | Fixed-point inhabitation check prunes uninhabited types from type positions | PLDI 2025 inhabitation filter |
| **Incomplete/broken file at cursor** | Cursor sits mid-line (`let y: f32 = `) before valid closing `}` | Run error-tolerant parse collecting AST prefix up to `cursor_byte`; ignore trailing `SYN001` past cursor | Prefix recovery in `grammar.rs` |
| **Massive symbol table bloating JIT** | 500 functions in module | Scope-filter to imported/local module symbols + cap-compatible + return-type-matching functions (typically 5–30 rules → `<1 ms` XGrammar 2 JIT) | Type & cap pre-filtering |

---

## 7. `DenseArena[T]` + Debug Cross-Arena ID Guard

### 7.1 Design Goals (GPU-Uploadable Contiguous Storage + Cross-Arena Safety)
Schrimp v0.4's `Arena[T]` stores `slots: Vec<ArenaSlot<T>>` with vacant holes—great for single-hop lookup, unsuitable for direct GPU storage-buffer upload or linear SIMD sweeps.
**`DenseArena[T]`** (sparse-set / `DenseSlotMap` / EnTT pattern) keeps payloads 100% packed in a contiguous `values: Vec<T>` with **zero metadata interleaving**, so `arena.as_slice()` passes straight to `queue.write_buffer` or SIMD loops, while maintaining O(1) insert/get/swap-remove and ABA-safe generational `Id[T]` handles.

### 7.2 Exact Data Layout & Odd/Even `NonZeroU32` Slot Encoding
```rust
#[derive(Clone, Copy, Debug)]
struct DenseSlot {
    dense_idx: u32,                // occupied -> index in `values`; vacant -> intrusive next free slot (u32::MAX = end)
    generation: std::num::NonZeroU32, // ODD = occupied, EVEN = vacant (zero extra bool/padding -> exact 8 bytes!)
}

#[derive(Clone, Debug)]
pub struct DenseArena<T> {
    values: Vec<T>,                // 100% contiguous packed T[] -> GPU/SIMD direct `.as_slice()`!
    dense_to_sparse: Vec<u32>,     // parallel back-pointers (`dense_to_sparse[d] == sparse_idx`)
    sparse: Vec<DenseSlot>,        // indexed by `id.idx`
    free_head: u32,                // u32::MAX when free list empty
    epoch: u32,                    // always ODD >= 1 (bumped on clear() for ABA immunity)
    arena_id: u16,                 // 1..=65535 unique tag for debug/DST cross-arena guard
}
```
**Why odd/even generation parity wins:**
- `DenseSlot` is exactly **8 bytes** (no wasted `bool` + 3 bytes padding).
- `Id<T>` handles **only ever hold odd generations**. Checking `slot.generation == id.generation` simultaneously proves bounds-valid, occupied, AND non-stale in **one 32-bit integer compare**!

### 7.3 Exact O(1) Swap-Remove Algorithm (`codegen_rust.rs` Runtime Prelude)
```rust
pub fn remove(&mut self, id: Id<T>) -> Option<T> {
    self.assert_arena_id(id); // Debug/DST cross-arena guard (traps immediately!)
    let s_idx = id.idx as usize;
    let slot = self.sparse.get_mut(s_idx)?;
    if slot.generation != id.generation {
        return None; // stale or already vacant (even gen never equals odd id.generation)
    }
    let d_idx = slot.dense_idx as usize;

    // 1. O(1) contiguous swap-remove on BOTH parallel dense arrays
    let removed = self.values.swap_remove(d_idx);
    self.dense_to_sparse.swap_remove(d_idx);

    // 2. CRITICAL: fix moved element's sparse back-pointer ONLY if removed was NOT last!
    if d_idx < self.values.len() {
        let moved_sparse = self.dense_to_sparse[d_idx] as usize;
        self.sparse[moved_sparse].dense_idx = d_idx as u32;
    }

    // 3. Advance odd -> even (vacant); permanently retire slot near max generation (zero ABA wrap!)
    let cur = unpack_gen(slot.generation);
    if cur < GEN_MAX_ODD {
        slot.generation = pack_gen(self.arena_id, cur + 1); // even = vacant
        slot.dense_idx = self.free_head;
        self.free_head = id.idx;
    } else {
        slot.generation = pack_gen(self.arena_id, cur + 1); // permanently retired even tombstone
        slot.dense_idx = u32::MAX;
    }
    Some(removed)
}
```
- **On `insert(val)` reuse from `free_head`:** pop `s_idx = self.free_head`, read `next_free = slot.dense_idx`, advance `slot.generation` from even → next odd (`cur + 1`), set `slot.dense_idx = self.values.len() as u32`, push `val` to `values` and `s_idx` to `dense_to_sparse`.
- **On `clear()`:** scan max generation across `sparse`, set `self.epoch = next_odd(max_gen).min(GEN_MAX_ODD)`, clear `values`, `dense_to_sparse`, `sparse`, and reset `free_head = u32::MAX`.
- **Disjoint dual mutable access (`get2_mut(id1, id2)`):** verify `id1 != id2`, validate both handles, resolve `d1 != d2`, split `self.values` via `split_at_mut` safely so two graph nodes can be mutated under MVS `noalias`.

### 7.4 16-Bit `arena_id` Cross-Arena Guard — Exact Bit Layout Tradeoff

| Build Mode | `Id<T>` Bit Layout (64 bits total, `Option<Id<T>> == 8 B`) | Generation Capacity per Slot | Cross-Arena Guard |
| :--- | :--- | :--- | :--- |
| **Debug / Test / `--dst`** *(bit-packed, zero ABI bloat!)* | `idx: u32` + `generation: NonZeroU32` = `[arena_id: u16 (bits 31..16) \| gen16: u16 (bits 15..0)]` (`arena_id ∈ 1..=65535`, `gen16` odd=live / even=vacant) | `32,767` reuse cycles per slot (retires safely at `65533`) | **100% trapped** via `id_arena != self.arena_id` (`arena_id` allocated deterministically from counter reset to `1` per DST test!) |
| **Release (`--release`)** | `idx: u32` + `generation: NonZeroU32` = full 32-bit odd/even generation (`bits 31..0`) | `2,147,483,647` reuse cycles per slot | Zero runtime overhead; exact same **8-byte `#[repr(C)]` ABI**! |

*(Why keeping `Id<T>` 8 bytes in BOTH debug and release matters: `schrimp query layout`, GPU storage buffers, and C-ABI structs never shift field offsets between debug and release builds!)*

### 7.5 Edge-Case Table (`DenseArena[T]` & Cross-Arena Guard)

| Edge Case / Failure Mode | Trigger | Required Handling | Guard / Invariant |
| :--- | :--- | :--- | :--- |
| **Removing the last element in `values`** | `d_idx == values.len() - 1` | Guard `if d_idx < self.values.len()` before indexing `dense_to_sparse[d_idx]` — otherwise OOB panic! | Explicit bounds guard |
| **Cross-arena key mixup** | Passing `Id[Node]` from `graph_a` into `graph_b.get(id)` / `remove(id)` | Debug/DST `assert_arena_id` panics immediately naming `(idx, id_arena, target_arena)` | 16-bit `arena_id` |
| **MVS `copy(arena)` snapshot cloning** | `let snap = copy(a); snap.get(old_id)` | `DenseArena::new()` allocates a fresh `arena_id`, while `Clone` (`copy`) **preserves `arena_id`** so value-copied snapshots accept existing `Id`s cleanly! | Preserved on `Clone` |
| **Non-deterministic `arena_id` under `--dst`** | Global `AtomicU16` leaking count from previous test | Reset `SCHRIMP_NEXT_ARENA_ID` to `1` at the start of every DST test run | Deterministic replay |
| **Over 65,535 arenas created in one long test** | `arena_id` wraps `u16::MAX` → `0` | Wrap `1..=65535` skipping `0` (`let next = if cur == u16::MAX { 1 } else { cur + 1 }`) so `NonZeroU32` invariant never breaks | Non-zero wrap guard |
| **Caching raw `.as_slice()` indices across `remove()`** | Holding `usize` index into `values` after another item is swap-removed | Document & enforce: external handles must be `Id[T]`, never raw dense offsets; `.as_slice()` is a second-class lexical borrow (`OWN004`) | MVS borrow discipline |

---

## 8. Full DST Fault-Injection Suite

### 8.1 Pillar 1: Deterministic Map Hashing (`DetMap` & `FastDetMap`)
Standard Rust `HashMap` uses `RandomState` (OS CSPRNG SipHash), which immediately breaks `--dst --seed=N` replay whenever code iterates a map or triggers hash-table resizing.
- **Rule (`DST001`):** `codegen_rust.rs` **never** emits `std::collections::HashMap` or `HashSet` with `RandomState`.
- **Default `DetMap[K, V]` / `DetSet[K]`:** Backed by `std::collections::BTreeMap<K, V>` / `BTreeSet<K>` (zero deps, O(log N), 100% deterministic lexicographic iteration, ideal for open records `..rest`, JSON, and `inspect`).
- **O(1) `FastDetMap[K, V]`:** Backed by `HashMap<K, V, SmpFxBuildHasher>` using deterministic 64-bit `FxHash`:
  ```rust
  #[derive(Clone, Copy, Default)]
  pub struct SmpFxBuildHasher { seed: u64 }
  pub struct SmpFxHasher { hash: u64 }
  impl std::hash::Hasher for SmpFxHasher {
      fn finish(&self) -> u64 { self.hash }
      fn write(&mut self, bytes: &[u8]) {
          for &b in bytes {
              self.hash = (self.hash.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517cc1b727220a95);
          }
      }
  }
  ```
  - Production default: `seed = 0` (or fixed constant).
  - `--dst --seed=N`: `seed = dst_rng().next_u64()` (derived deterministically from `N`!), so **different seeds test different bucket iteration orderings** while **replaying seed `N` is 100% bit-identical**!

### 8.2 Pillar 2: Strict IEEE-754 Deterministic Mode (`--dst` & `--strict-fp`)
Verified cross-platform Rust/LLVM floating-point traps and exact Schrimp fixes:
1. **FMA Contraction (`rustc` Flag Trap!):**
   - **Gotcha:** Passing `-C llvm-args=-ffp-contract=off` to `rustc` **fails** (`Unknown command line argument`) because `-ffp-contract` is a Clang frontend flag, not an LLVM pass flag.
   - **Exact fix:** Safe Rust already forbids automatic contraction of `a * b + c`; in `--dst` / `--strict-fp`, **never** pass `-C target-cpu=native`, pass `-C target-feature=-fma` on `x86_64`, and forbid/lower `mul_add()` to separate `(a * b) + c` (or deterministic software FMA) so x86-64, ARM64, and Wasm match bit-for-bit.
2. **NaN Canonicalization:**
   - Hardware architectures produce differing NaN sign bits and payload bits (e.g., x86 `-NaN` vs ARM `+NaN`).
   - Emit `smp_canon_f32(x: f32) -> f32` (`if x.is_nan() { f32::from_bits(0x7fc0_0000) } else { x }`) and `smp_canon_f64(x: f64) -> f64` (`0x7ff8_0000_0000_0000`) at float boundaries (conversions, `to_bits`, `inspect`, DST comparisons).
3. **Eliminating Host `libm` Transcendental Drift:**
   - `f32::sin`, `cos`, `exp`, `ln`, `powf`, `atan2` call host OS `libm` (glibc vs MSVC CRT vs macOS libSystem), which differ by 1–3 ULP across OSes!
   - Under `--dst` / `--strict-fp`, route Schrimp math prelude (`sin_f32`, `cos_f32`, `exp_f32`, `log_f32`, `atan2_f32`, `pow_f32`) through self-contained pure-Rust deterministic IEEE-754 software polynomial implementations (fdlibm/Cody-Waite range reduction + Remez polynomial in ~120 LOC of zero-dep prelude) so Windows, Linux, macOS ARM64, and Wasm produce **bit-identical** outputs!
4. **Deterministic Reduction Order:** Under `--dst`, parallel loops (`cpu_scope`) run sequentially in fixed deterministic order, eliminating non-associative float reduction drift.

### 8.3 Pillar 3: FoundationDB-Style `buggify("tag")` Swarm Profiles
Naive `rng.next_f32() < 0.05` fails at scale because activating 40 independent fault points simultaneously prevents tests from reaching deep state machines. Real FoundationDB `BUGGIFY` uses **two-stage swarm activation**:

1. **Per-Seed Swarm Profile (`DstSwarmProfile` initialized once per test from `--seed=N`):**
   - Samples global regime parameters for seed `N`:
     - `buggify_enable_prob`: `0.25` (fraction of distinct tags enabled in this run)
     - `buggify_fire_prob`: sampled from `{0.01, 0.05, 0.25, 0.50}` (tests both rare and bursty failure regimes!)
     - `io_base_latency_ms`: sampled from `0..=50`, `io_jitter_ms`: `0..=200`, `io_drop_pct`: sampled from `{0, 1, 5, 20}`
2. **Two-Stage `buggify(tag: &str) -> bool` Evaluation:**
   ```rust
   pub fn buggify(tag: &str) -> bool {
       if !SCHRIMP_DST_ENABLED.load(Ordering::Relaxed) { return false; }
       // Stage 1: Deterministic per-(seed, tag) swarm activation (cached in DetMap<&'static str, bool>)
       //   h = splitmix64(SCHRIMP_DST_SEED ^ fnv1a64(tag))
       //   enabled = (h % 1000) < (profile.buggify_enable_prob * 1000.0) as u64
       // Stage 2: If enabled, draw from DST Rng against `profile.buggify_fire_prob`
       //   if fired { record_fire_count(tag); return true; }
       false
   }
   ```
   - **Release zero-cost:** In `--release` non-DST builds, `codegen_rust.rs` folds `buggify(...)` literally to `false` so LLVM dead-code-eliminates every fault branch!
   - **Multi-seed runner (`schrimp test file.smp --dst --runs=100 --seed=1`):** Loops seeds `1..=100`, printing failing seed, active swarm profile, fired `buggify` tag counts, and exact 1-line replay command: `schrimp test file.smp --dst --seed=<failing_seed>`.

### 8.4 Pillar 4: Zig 0.15-Style `DebugAllocator` Leak Counter in `--dst`
In `EmitKind::TestRunner` (when `--dst` or `--leak-check` is active), emit a zero-dependency `#[global_allocator]` wrapping `std::alloc::System`:
```rust
struct SmpDebugAllocator;
static LIVE_ALLOCS: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOC_LIMIT_BYTES: AtomicUsize = AtomicUsize::new(usize::MAX);

#[global_allocator]
static GLOBAL_ALLOC: SmpDebugAllocator = SmpDebugAllocator;

unsafe impl std::alloc::GlobalAlloc for SmpDebugAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let cur = LIVE_BYTES.load(Ordering::Relaxed);
        if cur.saturating_add(layout.size()) > ALLOC_LIMIT_BYTES.load(Ordering::Relaxed) {
            return std::ptr::null_mut(); // deterministic OOM fault injection!
        }
        let ptr = unsafe { std::alloc::System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_ALLOCS.fetch_add(1, Ordering::Relaxed);
            let after = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(after, Ordering::Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        LIVE_ALLOCS.fetch_sub(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
    // Also override realloc() and alloc_zeroed() to update LIVE_BYTES accurately!
}
```

### 8.5 Critical Edge Cases & Gotchas (Full DST Suite)

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Guard |
| :--- | :--- | :--- | :--- |
| **`stdout` / `std` false-positive leaks in `DebugAllocator`** | First `println!` or `catch_unwind` allocates Rust's lazy global stdout buffer (`LineWriter`) during test #1 | **Pre-warm** stdout/formatting once before the test loop, and measure **per-test delta** `(live_allocs_after - live_allocs_before)` *outside* the test's lexical scope (after all locals drop)! | Zero false positives |
| **Allocator hook re-entrancy deadlock** | Logging or inserting into a `BTreeMap` inside `GlobalAlloc::alloc` | Keep `GlobalAlloc` strictly **lock-free & allocation-free** (atomic counters only — never call `println!` or `Vec::push` inside `alloc`/`dealloc`!) | Lock-free atomics only |
| **`realloc` byte accounting drift** | Only overriding `alloc` & `dealloc`, forgetting `realloc` | Override `realloc` to adjust `LIVE_BYTES` by `new_size - old_size` (and check `ALLOC_LIMIT_BYTES`)! | Exact byte accounting |
| **Global `buggify` cache leaking between tests** | Test #2 inherits Test #1's swarm activation map | Reset DST `Clock`, `Rng`, `NEXT_ARENA_ID`, `BuggifyState`, and `VirtualIoQueue` before **every** test case in `emit_test_runner` | Clean per-test isolation |
| **Raw `std::collections::HashMap` slipping into codegen** | Codegen emits `HashMap` for a future stdlib type | Enforce `DetMap` / `FastDetMap` exclusively across `codegen_rust.rs` | `DST001` |
| **Rustc `-ffp-contract=off` flag crash** | Passing Clang flag to `rustc -C llvm-args` | Use `-C target-feature=-fma` + omit `--native-cpu` in `--dst` + pure-Rust software transcendentals | Verified `rustc` flags |
| **Memory leak detected at end of test** | Escaped `std::mem::forget`, FFI alloc, or circular handle leak | Fail test with **`DST002`** JSON payload: `{"code":"DST002","leak_allocs":K,"leak_bytes":B,"peak_bytes":P,"seed":S}` | `DST002` |

---

## 9. Zero-Color Capability Concurrency (`cap io: Io` / `cpu_scope`)

### 9.1 Design Goals (Zig 0.15 `std.Io` + Rust `std::thread::scope` + Single-Threaded DST)
Modern async ecosystems split every codebase into sync vs `async` ("function coloring") and infect every generic signature with `Send + Sync + 'static + Pin`.
Schrimp eliminates **both** problems by combining:
1. **Explicit Capability Passing (`cap io: Io`, `cap cpu: CpuPool`)** — identical source code monomorphizes onto real OS threads / blocking or evented I/O in production AND onto a single-threaded deterministic cooperative event loop under `--dst --seed=N`.
2. **MVS Value Semantics (Zero Interior Mutability)** — every Schrimp value type (`struct`, `enum`, `Vec`, `Arena`, `DenseArena`, `DetMap`, `Signal`, `Id`) is a pure owned value tree with **zero `Rc`/`RefCell`/`Cell`**, making every concrete Schrimp type unconditionally `Send + Sync` in generated Rust!
3. **Structured Lifetimes via `std::thread::scope` + `@linear Task[T]`** — child tasks always join before leaving their lexical scope, allowing zero-copy stack borrows (`[]T`, `StridedView[T]`) with **zero `'static` bounds**!

### 9.2 Exact Syntax & Closure Extension (Zero New Keywords)
Note: `compiler/src/ast.rs` does not yet have a closure AST node, while `lexer.rs` ALREADY lexes `|` (`TokenKind::Pipe`) and `||` (`TokenKind::OrOr`). Adding closures unlocks both `cpu_scope` and future `gpu.graph(|g| ...)`:

```rust
// Structured CPU parallelism — borrows `frame` read-only with ZERO `'static` or `Send` annotations!
pub fn compute_checksums(cap cpu: CpuPool, frame: []u8, mut out: []u64) {
  cpu_scope(cpu, |s| {
    let h1 = s.spawn(|| hash_slice(frame, 0, frame.len() / 2));
    let h2 = s.spawn(|| hash_slice(frame, frame.len() / 2, frame.len()));
    out[0] = h1.join();
    out[1] = h2.join();
  });
}

// Colorless concurrent I/O — exact same function runs on OS threads OR single-threaded DST!
pub fn fetch_pair(cap io: Io, a: str, b: str) Pair[str, str]!str {
  let t1 = io.spawn(|| io.read_chan(a)); // Task[str!str] is @linear!
  let t2 = io.spawn(|| io.read_chan(b));
  let r1 = io.join(move t1)?;
  let r2 = io.join(move t2)?;
  ok(Pair { a: r1, b: r2 })
}
```

### 9.3 Concrete Compiler & Runtime Blueprint (`compiler/src/`)
1. **Closure AST & Parser (`ast.rs`, `parser.rs`, `fmt.rs`):**
   - Add `ExprKind::Closure { params: Vec<String>, body: Box<Expr> }`.
   - **Parser Gotcha (`||` vs `| |`):** In `parse_primary`, handle **both** `TokenKind::OrOr` (0-param closure `|| body`) AND `TokenKind::Pipe` (`|p1, p2| body`). Body can be a `{ Block }` or single expression.
2. **Static Concurrency Safety Checks (`check.rs`):**
   - **Capability gate (`CAP001` / `CON003`):** `cpu_scope(cpu, ...)` requires active `CpuPool` capability; `io.spawn` / `io.sleep_ms` / `io.send` / `io.recv` require active `Io` capability.
   - **Concurrent Mutable Aliasing Ban (`CON001`):** Inside `cpu_scope(cpu, |s| { ... })`, scan all `s.spawn(...)` closures:
     - Multiple spawned closures MAY read-borrow the same immutable binding (MVS read-only sharing is race-free).
     - At most **one** spawned closure may `move` a non-Copy binding (enforced by existing `OWN002`).
     - **Two spawned closures CANNOT both mutate (or read + mutate) the same outer `mut` binding** → compile error **`CON001`** ("binding `x` captured mutably across concurrent `cpu_scope` tasks; split via disjoint slices or return values and merge after scope").
   - **Structured Task Leak Ban (`CON002` / `@linear`):** Mark `Task[T]` (returned by `io.spawn` / `s.spawn`) as built-in **`@linear`**! Forgetting to call `.join()` / `io.join(move t)` or `io.cancel(move t)` — OR hitting `?` early-return while a sibling task `t2` is still live (`LIN004`!) — is caught at compile time!
     - *(Look at `fetch_pair` above! Wait: `let r1 = io.join(move t1)?;` hits `LIN004` because `t2` is still live if `t1` returns `Err`! That's a REAL concurrency bug in unstructured code — `t2` would leak/orphan on `t1`'s error! With `@linear Task[T]`, Schrimp forces `let r1 = io.join(move t1); let r2 = io.join(move t2); ok(Pair { a: r1?, b: r2? })`, preventing orphaned tasks on error automatically!)*
3. **Zero `Send`/`Sync` Boilerplate in Generated Rust (`codegen_rust.rs`):**
   - In `format_rust_type_params`, append `+ Send + Sync` transparently on generated Rust generic parameters when a function uses `CpuPool`/`Io` (or unconditionally on all generic `fn`s, since every Schrimp type is pure MVS `Send + Sync`!). Users never type `Send` or `Sync`.
4. **Dual-Mode Monomorphized Runtime (`codegen_rust.rs` Runtime Prelude):**
   - **Production Mode (`!SCHRIMP_DST_ENABLED`):**
     - `cpu_scope(cpu, f)` calls `std::thread::scope(|rust_scope| f(&SmpCpuScope::Prod(rust_scope)))`.
     - `s.spawn(task)` launches a real scoped OS thread via `rust_scope.spawn(task)` and returns `SmpJoinHandle::Prod(handle)`.
     - `Io::sleep_ms(dt)` sleeps via `std::thread::sleep`; `Io::send`/`recv` uses in-process bounded `std::sync::mpsc` / real OS socket/file handles.
   - **DST Mode (`SCHRIMP_DST_ENABLED`, `--dst --seed=N`):**
     - **`cpu_scope` (Single-Threaded Seeded Execution, Zero OS Threads!):**
       - `s.spawn(task)` boxes `task` into a scope-local `Vec<Box<dyn FnOnce() + 'env>>` (note `'env`: still supports stack borrows without `'static`!) with a shared result slot `Rc<RefCell<Option<T>>>` (single-threaded only inside the DST branch!) or runs on demand in `join()`.
       - **Interleaving exploration:** When tasks are queued before `join()` (or before scope exit), execute pending tasks in a **Fisher-Yates shuffled order driven by `dst_rng()`** on the single main thread!
       - **Important Rust typing detail:** To unify `Prod` and `Dst` scopes cleanly under one function without requiring `FnOnce + Send` to fail in `Dst`, `SmpCpuScope<'scope, 'env>` accepts `F: FnOnce() -> T + Send + 'scope`, which is ALREADY satisfied by every Schrimp closure!
     - **Virtualized `Io` Priority-Queue Event Loop (`SmpVirtualIo`):**
       ```rust
       #[derive(Eq, PartialEq)]
       struct SimIoEvent {
           deliver_at_ms: u64,
           seq_id: u64, // monotonic tie-breaker -> total deterministic ordering!
           channel: String,
           payload: String,
       }
       // Ordered min-heap via BinaryHeap<Reverse<(u64, u64, SimIoEvent)>>
       ```
       - `io.send(chan, msg)`: computes `latency = profile.io_base_latency_ms + dst_rng().range_i64(0, profile.io_jitter_ms)` (and checks `buggify("io_drop")` → drops packet silently, `buggify("io_dup")` → enqueues duplicate, `buggify("io_reorder")` → adds random extra delay), then pushes `(now + latency, next_seq, msg)` into the min-heap.
       - `io.recv(chan, timeout_ms)`: pops the earliest event for `chan` with `deliver_at_ms <= now + timeout_ms` and **advances the virtual `Clock` instantaneously to `deliver_at_ms`** (zero real-time sleep!). If no event arrives before `now + timeout_ms`, advances virtual `Clock` to `now + timeout_ms` and returns `Err("timeout")`.
       - `io.sleep_ms(dt)`: instantaneously calls `clock.advance_ms(dt)` (10 simulated minutes finish in microseconds!).

### 9.4 Edge-Case Table (Zero-Color Capability Concurrency)

| Edge Case / Failure Mode | Trigger | Required Handling | Diagnostic / Guard |
| :--- | :--- | :--- | :--- |
| **Orphaned task on `?` early-return** | `let t1 = io.spawn(...); let t2 = io.spawn(...); io.join(move t1)?; io.join(move t2)?;` | Existing `LIN004` catches live `@linear` `t2` at `?` and forces joining/canceling BOTH tasks before propagating error! | `LIN004` / `CON002` |
| **Concurrent mutable capture data race** | Two `s.spawn` closures write to same outer `mut acc` | Reject statically in `check.rs`; return partial values from `s.spawn` and reduce after scope | `CON001` |
| **Deadlock in single-threaded DST `cpu_scope`** | Task A calls `s.spawn`, blocks waiting on a channel written by Task B spawned later | For channel-communicating concurrent actors, use cooperative `io.send`/`io.recv` event queue (or explicit yield points) rather than blocking OS mutexes inside `cpu_scope` | Documented concurrency contract |
| **Equal-timestamp event tie-breaking** | Two `io.send` events scheduled at identical `deliver_at_ms` | Key `BinaryHeap` by `Reverse((deliver_at_ms, seq_id))` so tie-breaking is strictly deterministic across Rust versions | Monotonic `seq_id` |
| **Panic inside a `cpu_scope` child thread** | Child closure panics under `std::thread::scope` | `std::thread::scope` propagates child panic on join/scope exit; wrap inside `supervise { ... } on_err { ... }` for fault-isolated recovery | Clean panic propagation |
| **`||` tokenized as `TokenKind::OrOr`** | 0-arg closure `s.spawn(|| work())` | Explicitly parse `TokenKind::OrOr` as 0-param closure start in `Parser::parse_primary` | Parser rule in `parser.rs` |
| **Generic fn missing Rust `Send + Sync` bound** | `fn par[T](cap cpu: CpuPool, xs: []T)` fails `rustc` | `codegen_rust.rs` auto-adds `+ Send + Sync` to Rust type parameters; 100% invisible to `.smp` source | Codegen rule |

---

## 10. Consolidated Diagnostic Registry & Recommended Wave 1 Build Order

### 10.1 New Wave 1 Error Codes (Zero Overlap with v0.4 `LEX/SYN/MOD/IMP/MAN/OWN/LIN/CAP/SPEC/GPU/DEP/PLG`)

| Code Range | Subsystem | Codes |
| :--- | :--- | :--- |
| **`DEC001–DEC008`** | Outline `declare` skeletons | `DEC001` missing impl · `DEC002` visibility · `DEC003` generics/bounds · `DEC004` params/modes · `DEC005` ret/gpu · `DEC006` contract weakening · `DEC007` duplicate declare · `DEC008` struct/enum outline mismatch |
| **`TST001–TST002`** | Inline `inspect` snapshots | `TST001` non-literal expected arg · `TST002` ambiguous multi-value hit on same span |
| **`CMP001–CMP005`** | Sandboxed `comptime` | `CMP001` impure/I/O/cap forbidden · `CMP002` fuel budget exceeded · `CMP003` recursion/alloc/cycle cap · `CMP004` `comptime_assert` failed · `CMP005` const overflow/div0/OOB |
| **`REC001–REC003`** | Structural open records | `REC001` duplicate or non-trailing `..rest` · `REC002` `rest` name collision · `REC003` open record in `@repr(c)`/FFI *(+ `GPU005` in `gpu fn`)* |
| **`SLC001–SLC003`** | Stride slicing & broadcast | `SLC001` zero slice step · `SLC002` incompatible broadcast shape · `SLC003` mutable broadcast aliasing forbidden |
| **`DST001–DST002`** | Full DST suite | `DST001` non-deterministic map/primitive under `--dst` · `DST002` `DebugAllocator` leak detected |
| **`CON001–CON003`** | Zero-color concurrency | `CON001` concurrent `mut` capture aliasing · `CON002` unjoined `@linear Task` · `CON003` missing `CpuPool`/`Io` capability |

### 10.2 Recommended Phased Execution Order (Minimizing Merge Conflicts)
1. **Batch A — Parser/AST/Core Syntax Foundations:**
   - **#1 `declare` skeletons** + **#2 `inspect` / `test --update`** (immediately unlocks spec-driven + snapshot tests for every remaining Wave 1 feature!).
2. **Batch B — Data Model & Safe Zero-Copy Structures:**
   - **#7 `DenseArena[T]` + 16-bit `arena_id` guard** + **#4 Open Records (`..rest` + `DetMap` + `JsonVal`)** + **#5 `StridedView[T]` & Broadcasting** (note: `DetMap` introduced here is immediately shared by #4, #6, and #8!).
3. **Batch C — Sandboxed Metaprogramming & Constrained Decoding:**
   - **#3 Pure sandboxed `comptime` (`comptime_eval.rs`)** + **#6 `schrimp query grammar --ebnf` (`grammar.rs`)** (placed after syntax freezes from #1, #4, #5, and #9 closures so the exported EBNF covers 100% of Wave 1 syntax!).
4. **Batch D — Full DST Fault-Injection & Zero-Color Concurrency:**
   - **#8 Full DST suite (`DetMap`/`FastDetMap`, strict FP, `buggify` swarm profiles, `DebugAllocator`)** + **#9 Zero-color concurrency (`cap io: Io` / `cpu_scope` + closures)**, verified end-to-end by multi-seed deterministic simulation tests (`schrimp test --dst --runs=100`).

---

## 11. Public References
- MoonBit 1.0 Specification-Driven Development (`declare`), `.mbti` Interfaces & `inspect` / `moon test --update`: `moonbitlang.com`
- Rust `expect-test` (Descending Byte-Offset Source Patching): `docs.rs/expect-test`, `github.com/rust-analyzer/expect-test`
- Zig `comptime` (`eval_branch_quota`), `DebugAllocator`, & Colorless `std.Io` Structured Concurrency: `ziglang.org` (Zig 0.14–0.15)
- Rust `const_eval_limit`, `std::thread::scope`, & Floating-Point Determinism (`-C target-feature=-fma`, pure-Rust `libm` crate, NaN canonicalization): `doc.rust-lang.org`, `crates.io/crates/libm`
- Structural / Extensible Records & Flattening Pitfalls: Elm Records (`elm-lang.org`), Roc Records (`roc-lang.org`), Rust Serde `#[serde(flatten)]` & `serde_fast_flatten` (`serde.rs`)
- Strided Multidimensional Views & Broadcasting Aliasing Safety: NumPy Array Internals (`numpy.org`), Rust `ndarray` (`docs.rs/ndarray`), Odin Array Programming (`odin-lang.org`), Burn Tensor Views
- Constrained LLM Decoding & Type-Aware Token Pruning: XGrammar / XGrammar 2 (`mlc.ai`, EBNF & `TagDispatch`), `llguidance` (`github.com/guidance-ai/llguidance`), Mündler et al. *"Type-Constrained Code Generation with Language Models"* (PLDI 2025)
- Generational Sparse-Set Arenas & Cross-Arena Keys: `slotmap::DenseSlotMap` (`docs.rs/slotmap`), `thunderdome` (`docs.rs/thunderdome`), Vale Generational References (`verdagon.dev`)
- Deterministic Simulation Testing & Swarm `BUGGIFY`: FoundationDB Simulation & `BUGGIFY` (`foundationdb.org`), TigerBeetle DST (`tigerbeetle.com`), Antithesis (`antithesis.com`)
