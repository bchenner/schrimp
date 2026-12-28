# Schrimp v0.8 Language Specification (`.smp`)

> **Target audience:** Off-the-shelf AI coding agents (Claude, GPT, Gemini) + compiler implementers.
> **Design goal:** Maximum semantic density in minimum tokens, zero lifetime calculus, zero ambient authority, Rust-class CPU speed (`noalias`), CUDA/Metal/Vulkan-class GPU speed, and `<50ms` machine-repairable feedback.

---

## 1. Lexical Structure & Wire Modes

- **Encoding:** UTF-8. Extension: `.smp`.
- **Editions & Capability Manifest (`Schrimp.toml`):** Declares `edition = "2027-preview"` and `[caps] allow = [...]`; the compiler rejects any function requesting an undeclared package capability (`CAP003`).
- **Two views of one program (`schrimp fmt`):** reading either back gives the same program.
  - **Compact Wire Mode (`--compact`, default for AI context):** Strips comments, blank lines, and extra indentation; separates statements with `;`. Saves ~16% LLM tokens on average across the 60 EVLA tasks. With `-w` it says how many comments it left out.
  - **Human View (`--human`):** Standard 2-space pretty-printed layout for PRs/audits. Keeps comments, and one empty line where there were some. A comment inside an expression moves behind its statement.
- **Grammar class:** Strictly **LL(1)** with explicit `{}` blocks (no indentation sensitivity, no `::<T>` turbofish, no preprocessor macros, no operator overloading).
- **Keywords (strictly bounded, contextual wherever unambiguous):**
  - Core hard keywords: `mod` `use` `pub` `struct` `enum` `fn` `gpu` `let` `mut` `move` `if` `else` `match` `for` `in` `while` `ret` `break` `cont` `true` `false` `unsafe` `test` `as` `const`
  - Contextual keywords (usable as normal variable/param names outside keyword position): `out` `cap` `req` `ens` `inv` `decreases` `ghost` `spec` `sealed` `plugin` `interface` `supervise` `type` `trait` `impl` `extern` `comptime` `loop`
- **Automated API migration:** `@fix_inline("new_fn")` emits deterministic `MachineApplicable` edits applied by `schrimp fix --apply-safe`.
- **Comments (stripped in wire mode):** `// line` and `/* block */`.
- **Number literals:** `255`, `1_000`, `0xff`, `1.5`, `2e-3`. An integer literal holds any value up to `u64::MAX`; a larger one is `LEX004`. A float literal that is malformed or not finite is `LEX005`; write `f32::INFINITY`, `f32::NEG_INFINITY`, `f32::NAN`, `f32::MAX`, `f32::EPSILON` (also `f64::`).
- **Byte literals:** `b'a'` is the `u8` 97, so a parser compares with `b'='` and not with a number: `text.as_bytes()[i] == b'='`. Between the quotes stands one ASCII character or one of `\n \r \t \0 \\ \' \" \xff` (two hex digits for any byte). It also stands in a `match`, a `const` and in `comptime`. Anything else between two `'` is `LEX006`: there is no type for one character, and a text is `"a"`.
- **Order of the operators**, as in Rust: `!x` and `-x`, `as`, `* / %`, `+ -`, `<< >>`, `&`, `^`, `|`, then the comparisons, `&&`, `||`. So `n & 1 == 0` asks for the last bit of `n`.
- **`if` is also a value:** `let k = if a { 1 } else if b { 2 } else { 3 };` needs a final `else`.
- **Loops:** `for i in 0..n { .. }`, `0..=n`, and `for x in xs { .. }` for the elements of a slice, list or array: `xs`, `mesh.points`, `rows[i]`, `xs[2..]`, `[1, 2, 3]`, `squares(n)`. It means `for i in 0..xs.len { let x = xs[i]; .. }`: the length is read once, before the first round, and an element at the start of its round. A list behind an index or a call, like `rows[i]`, is found once and lent to the loop, so nothing changes `rows` in there (`OWN008`). Elements that do not copy when used, as in a `Vec[str]`, are only looked at: `x` is then like a parameter `x: str`, nothing is copied, the list is lent for the whole loop, and to keep an element write `copy(x)` (`OWN007`). `x` itself never changes: go over the indexes to change the list. `for i, x in xs { .. }` has the index too, a `usize` that begins at 0: it is the same loop with a name for the index, and as fast. `for x in move xs { .. }` takes the elements out of a `Vec`, from the first to the last. `x` is then a value of its own, that the loop may keep, and change with `for mut x in move xs`; `xs` is gone after the loop, and a `break` drops the rest. It is the way to elements that cannot be copied: `for job in move jobs { total += io.join(job); }`. The list is a variable, a field of one, or a value without a name; what is only lent has nothing to give away (`OWN007`). `for i, x in move xs` has the index too. `for k, v in m { .. }` goes over a `DetMap`, from the smallest key to the largest. Nothing is copied: a key or a value that does not copy when used is only looked at, and the map is lent for the whole loop, so nothing changes it in there (`OWN008`). A `FastDetMap` has no order and no loop. `@lanes` before a `for` loop adds up its floats in eight parts, see *Float Sums in Eight Parts*.
- **Syntax errors:** `smp check` reports the first one of each function or other item (`SYN001`-`SYN004`) and nothing else until the file can be read. `return` and `continue` are reported each time, with the edit that `smp fix` applies.

### Minimal EBNF Core

```ebnf
File       := { Attr } { ModDecl | UseDecl | Item } ;
UseDecl    := "use" Path ( "{" Ident { "," Ident } "}" )? ";" ;
Item       := [ "pub" ] ( Struct | Enum | Const | Fn | GpuFn | Spec | Test ) ;
Fn         := "fn" Ident [ TypeParams ] "(" [ Params ] ")" [ RetType ] { Clause } Block ;
GpuFn      := "gpu" "fn" Ident [ TypeParams ] "(" [ Params ] ")" { Clause } Block ;
Spec       := [ "sealed" ] "spec" Ident "{" { FnSig | GpuSig } "}" ;
Params     := Param { "," Param } ;
Param      := [ "cap" | "mut" | "move" | "out" ] Ident ":" Type ;
Clause     := ( "req" | "ens" | "inv" ) [ Ident ":" ] Expr | "decreases" Expr { "," Expr } ;
Struct     := "struct" Ident [ TypeParams ] "{" { { Attr } Field } "}" [ "inv" Expr ] ;
LetStmt    := "let" [ "mut" ] Ident [ ":" Type ] "=" Expr ";" | "let" Pattern "=" Expr "else" Block ";" ;
ConstStmt  := "const" Ident ":" Type "=" Expr ";" ;
IfStmt     := "if" ( Expr | "let" Pattern "=" Expr ) Block [ "else" ( IfStmt | Block ) ] ;
WhileLet   := "while" "let" Pattern "=" Expr Block ;
Match      := "match" Expr "{" { Pattern [ "if" Expr ] "=>" ( Block | Expr | "break" | "cont" | "ret" [ Expr ] | Expr AssignOp Expr ) [ "," ] } "}" ;
Pattern    := OnePattern { "|" OnePattern } ;
OnePattern := "_" | Ident | [ "-" ] Literal | Path [ "(" Pattern ")" ] | RangeEnd ".." | [ RangeEnd ] ( ".." | "..=" ) RangeEnd ;
RangeEnd   := [ "-" ] Integer | Byte ;
WhileStmt  := "while" Expr { "inv" [ Ident ":" ] Expr | "decreases" Expr { "," Expr } } Block ;
ForStmt    := [ "@lanes" ] "for" [ Ident "," ] [ "mut" ] Ident "in" [ "move" ] Expr [ ( ".." | "..=" ) Expr ] { "inv" [ Ident ":" ] Expr } Block ;
TypeParams := "[" TypeParam { "," TypeParam } "]" ;
Type       := Prim | "[]" Type | Path [ TypeArgs ] | Type "?" | Type "!" Type ;
Block      := "{" { Stmt } [ Expr ] "}" ;
```

---

## 2. Type System (Strict Local Reasoning)

- **Primitives:**
  - Integers: `u8 u16 u32 u64 usize i8 i16 i32 i64 isize`. `+ - *`, unary `-` and their compound forms stop the program when the result does not fit the type, in every build and in every crate a `rust-module` is included in. Ask for wrapping with `a.wrapping_add(b)`, `.wrapping_sub`, `.wrapping_mul`, for clamping with `.saturating_add` and so on (see *Bit Operations*). `min_T(a, b)`, `max_T(a, b)` and `clamp_T(x, lo, hi)` exist for every one of these types (`min_usize`, `clamp_i32`, ...). `clamp_T` never stops the program: with `lo` above `hi`, an `x` below `lo` gives `lo` and any other `x` gives `hi`. `as` between integers truncates. `as` from a float to an integer cuts off what is behind the point, gives the nearest limit for what does not fit, and 0 for NaN: `300.7 as u8` is 255. Constants are checked at compile time. Arithmetic in `gpu fn` is not checked: it wraps on the device.
  - Floats: `f8e4` (FP8 E4M3), `f8e5` (FP8 E5M2), `f16`, `bf16`, `f32`, `f64`
  - Built-in CPU + GPU Vectors: `Vec2`, `Vec3`, `Vec4` (`vec2`/`vec3`/`vec4`, `.x/.y/.z/.w`, `dot2`/`dot3`/`dot4`, `len2`/`len3`, `norm2`/`norm3`, `cross3`, `mix_v3`, `clamp_v3`, `scale_v3`; `+ - * /`, also with a number, and `-v` work on each component) + math stdlib (`floor`/`ceil`/`round`/`trunc`/`fract`/`sqrt`/`abs`/`min`/`max`/`clamp`/`mix`/`smoothstep`/`sin`/`cos`/`tan`/`exp`/`log`/`pow`/`atan2`, each as `sin_f32(x)` and `sin_f64(x)`; *Math on Vectors* says which give the same bits on every system). `x.flush()` is `0` for an `f32` or `f64` below `1e-30` in size, else `x`: with it in a loop that fades out, `y = (y * k).flush()`, the numbers never become so small that a CPU is slow with them
  - Other: `bool`, `str` (UTF-8 view), `void`
- **Composites:**
  - `struct S{a:u32,b:f32}` (value type; `@repr(c)` for C ABI layout)
  - `enum E{Ok(u32),Err(str)}` (tagged union with niche optimization)
  - `[]T` (borrowed slice), `[T; N]` (array of a fixed length, a plain value; see *Arrays*), `Vec[T]` (owned flat buffer)
  - `Arena[T]` + `Id[T]` (typed handle for cyclic graphs/trees; $O(1)$ teardown, GPU-uploadable)
  - `T?` (optional; `some(v)` / `None`), `T!E` (result; `ok(v)` / `err(e)`, propagated with `?`), and `T?!E` for both, a result with an optional in it (`ok(None)`); patterns are `Some(v)`, `None`, `Ok(v)`, `Err(e)`, see *Patterns*
- **Parametric shapes & bounded indices (Tier 0 static checks):**
  - `Index[N]` (`N` is a constant or a parameter) is a `usize`. As a parameter of a function with `@verify` it is a contract: `i < N`. Verified callers prove it, all others are stopped at the entry. In a function without `@verify` it promises nothing, and `xs[i]` keeps its check.
- **Rules enforcing `<50ms` incremental checks & local reasoning:**
  1. Top-level `fn`, `gpu fn`, `struct`, and `enum` signatures **must** declare explicit types.
  2. Type inference is **strictly local** (bidirectional inside function bodies only).
  3. Imports are **strictly explicit**—wildcard imports (`use foo::*`) are forbidden. A program is one file and what it imports:
     - `use shared::{sin3, Rng3};` takes `pub` items out of `shared.smp` in the same folder, `use lib::maths::{cube};` out of `lib/maths.smp` or `lib/maths/mod.smp`. The path starts at the folder of the file that has the `use`. Functions, constants, tables, structs, enums and `comptime fn`s can be imported.
     - `use std::png::{png_from_rgb, png_size, PngSize};` imports a module compiled into the compiler itself (`stdlib/std/`), so it works from any folder without an install. `std::` always means the compiler's library; if a local `std/` folder or `std.smp` exists beside the file, it is ignored (`MOD003` warning on valid imports, `MOD002` error on unknown ones). Compiler `std` modules follow the same `Schrimp.toml` capability ceiling (`CAP003`) as any other module, and errors or traps inside them report `std/<module>.smp:<line>`. Ships `std::png` (`pub struct PngSize { width: u32, height: u32 }`, `pub fn png_from_rgb(pixels: []u32, width: usize) Vec[u8]` encoding `0xRRGGBB` pixels as 8-bit RGB PNG, and `pub fn png_size(data: []u8) PngSize?`).
     - An imported name is used alone: `sin3(x)`. `shared::sin3(x)`, `use shared;` and `use shared::sin3;` are `IMP004`, and the hint has the line to write.
     - Everything else in the other file stays there. Two files can each have a private `mix` or a `struct Pair`, and none sees the one of the other. A name that is not in a `use` is undefined (`NAM001`, `NAM002`, `NAM005`), and the hint names the file that has it. Two imported items with one name, or one with the name of an item of the file itself, are `NAM009`.
     - A file that is imported along two paths is there once. A circle of imports is `MOD001`, a file that does not exist `MOD002`, a name that does not exist or is not `pub` `IMP002` or `IMP003`.
     - An error in an imported file is reported with the name and line of that file.
     - `test` blocks run only when their own file is tested. `smp fix` changes only the file it was given, and names the others that have safe edits.
  4. **Zero implicit numeric coercions**, zero `null`, zero `any`, zero inheritance.
  5. **No traits and no methods of your own:** `trait` and `impl` are `SYN003`. Write a `fn` that takes the value.
  6. **Typed pure `comptime`:** Generic parameters are trait-bounded; `comptime` code is pure/sandboxed (no I/O) and replaces all procedural macros.
  7. **Names and types are checked in the `.smp` file** by `smp check`, `build`, `test` and `verify`: `NAM001–006` (undefined variable, function, method, field, type, enum variant), `NAM007` (a name that is a word of Rust, such as `box`, `ref` or `type`), `NAM008` (a local with the name of a constant), `NAM009` (two functions, constants, types, fields, variants, parameters or tests with one name; a function of the program may have the name of a built-in one, and then it is the one that is called), `NAM010` (a name that not every alternative of a pattern has) and `TYP001–009` (type mismatch, bad operand, argument count, condition that is not a `bool`, missing return value, literal that does not fit, missing struct field, a `match` that does not cover every value, a type that nothing in the function tells). A type that would contain itself is `TYP011` (put it in a `Vec`), and a type parameter that no field uses is `TYP012`. A `break` or `cont` that no loop is around is `TYP014`, an iterator outside of a chain is `TYP015`, and a change of something that no variable holds is `TYP016`. An arm that can never run is `TYP018`. Only certain errors are reported: types in proof code are not checked here.
  8. **Bounds of a type parameter:** `Ord` gives `<`, `Eq` gives `==`, `Sort` gives a total order (for `DetMap` keys, `sort()`, `binary_search()` and `min`/`max`), `Hash` gives hashing (for `FastDetMap` keys), `Num` gives `+ - * / %` between two values of the type, and `Copy`, `Clone`, `Debug` and `Default` are as in Rust. Without a bound such an operator on a `T` is `TYP002`. A type that cannot do what a call, a map key, `sort` or `println` asks of it is `TYP013`: a float is no map key and `sort` does not take floats (a `Vec[f64]` has `sort_f64`), and structs and enums have no order; generic map functions write `[K: Sort + Clone]` for `DetMap` or `[K: Hash + Clone]` for `FastDetMap`.

### Patterns

`match x { pattern => value, .. }` takes the first arm whose pattern fits. A pattern is

- `_`, which fits every value; a name, which fits every value and holds it; a number, a byte, `true`, `false`, a text or a constant of one of these;
- a variant, `Shape::Dot`, `None`, or with a pattern for its value: `Some(v)`, `Some(0)`, `Err("gone")`, `Some(Ok(v))`, `Some(Shape::Circle(r))`;
- **a range** of integers or bytes: `0..=9`, `b'a'..=b'z'`, `10..`, `..=-1`, and `0..10` without the 10, as in a `for`. Its ends are written out: for a constant use a condition. With `=>` behind it, `10..` needs a space: `10.. => x`;
- **alternatives:** `1 | 2 | 3`, `"a" | "b"`, `Some(1..=9 | 20)`. All of them have the same name with the same type in it, or none has one: `Circle(r) | Square(r)`. A name that is missing in one is `NAM010`.

**A condition at an arm** decides too: `Some(n) if n > 3 => ..`. It may use the name of the pattern. It only looks: it changes, moves and lends as `mut` nothing that is outside of it (`OWN003`, `OWN007`). The conditions run from the top to the bottom, up to the arm that is taken.

- **An arm may be one statement** without braces, where no value is needed: `None => break,`, `Err(e) => ret err(e),`, `Some(n) => sum += n,`. As in a block, an arm that leaves goes with every type: `let n = match o { Some(n) => n, None => ret 0 };`.
- **Every value has an arm** (`TYP008`). The error names values without one: ``this `match` has no arm for `Some(Err(_))` ``. Ranges can cover a whole type, so `0 => a, 1.. => b` is enough for a `u32`; for a `usize` or `isize` the last range has to be open, as its largest value is not the same on every target. An arm with a condition counts for nothing here, because the condition can be false. Text and floats need a `_` or a name.
- **Every arm has a value** (`TYP018`). An arm or an alternative that can never run, because those before it take all of its values, is an error, and so is an empty range such as `9..=0`. It is most often a name that was meant to be a variant: `Dot => ..` takes everything, `Shape::Dot => ..` one value.
- A name in a pattern looks at the value or takes it, as anywhere else: what does not copy when used is only lent, until the arm moves it out of a variable that owns it.
- One pattern and one way for all else are short for a `match` with two arms:
  - `if let Some(x) = o { .. } else { .. }`, also in a chain with `else if`. Without a value it needs no `else`.
  - `while let Some(x) = todo.pop() { .. }` goes on as long as the pattern fits.
  - `let Some(x) = o else { ret 0; };` keeps the name `x` for what follows. The `else` block has to leave: `ret`, `cont` or `break`. Like `if let`, `x` borrows in place when it is only read afterwards (no `copy(..)` needed on a borrowed struct field), and moves out of an owned place when consumed.
  - No other condition stands beside such a `let` (`SYN001`): write an `if` inside, or a `match` with a condition. A pattern that fits everything has no other way, and is `TYP018`.
- There are no patterns for structs, lists and arrays, and no `x @ 1..=5`: give the value a name and look at it in a condition, `x if x >= 1 && x <= 5`, or in the arm.
- In a function with `@verify`, an arm knows what its pattern and its condition say, and that no arm before it took the value.

### Arrays

`[T; N]` holds `N` values of type `T` in place: on the stack, inside a struct, or one after the other in a `Vec`. It needs no allocation.

- `let mut m: [f32; 12] = [0.0; 12];`, `let m = [0.0; 12];` (the value is computed once), `let row: [u8; 3] = [1, 2, 3];`. `[a, b, c]` becomes the type that its place asks for: an array, a `Vec` or a `[]T`. Without one it is a `Vec`.
- `N` is a number, or a `const` made of whole numbers with `+ - * / %`. An unknown or negative length, more than 256 KiB, and a literal index past the end are `TYP010`. Any other bad index traps, as in a slice.
- Arrays go into parameters (`xs: [f32; 3]` reads, `mut xs: [f32; 3]` changes the caller's), results, struct fields, `Vec[[f32; 3]]` and other arrays (`m[i][j]`). An array of values that copy is copied by `let b = a;`.
- `xs.len`, `xs[a..b]`, `for`, and the methods of slices work on arrays, and an array fits a `[]T` parameter.
- `gpu fn`s cannot hold arrays yet (`GPU013`).

A `Vec` of numbers that keeps its length needs no allocation either. The compiler makes an array of `let t: Vec[u32] = vec_filled(0, 16);` or `let t: Vec[u32] = [1, 2, 3];` if the length is constant, the list has at most 8 KiB (32 KiB for all lists of a function), the function does not call itself, and the rest of the block only uses elements, parts, `len`, `swap`, `fill`, `reverse`, `sort`, and `[]T` parameters. The program behaves the same.

### Constants, Tables and `comptime`

- `const N: usize = 16;`, `const NAME: str = "x";`, and tables as slices or arrays: `const PRIMES: []u32 = [2, 3, 5];`, `const NAMES: []str = ["a", "b"];`, `[str; N]`, `[][]str`, also of slices and of structs without owned fields. A table is part of the program: using it costs no allocation (for `[]str`, indexing, slicing, loops, comparisons, `contains`, `binary_search`, `starts_with`, `ends_with`, `join`, `iter` and `to_json` stay on static `&str` data; passing it to a function taking `[]str` materializes once on demand). `const` may stand at module level or inside a function or block, with the same rules in both places (no `pub` inside a function, `SYN004`). Module constants may use each other in any order; local constants are in lexical scope from their declaration onward. Constants own no memory (`CMP006`: no `Vec`, maps, or structs with `str` fields), and nothing changes them (`OWN003`).
- `comptime { ... }` and `const` values run in the compiler, and can call `comptime fn`s: `const CRC: []u32 = crc_table();`. They use numbers, bools, strings, structs, arrays and `Vec`s (`vec_new`, `vec_filled`, `push`, `len`, `swap`, `reverse`, `clear`), `if`, `match`, loops, shifts, `wrapping_add/sub/mul`, and `min max clamp abs sqrt floor ceil round trunc fract`. Without I/O, and without functions whose result differs between platforms, such as `sin`, `pow` and `exp` (`CMP001`).
- The value is the one the same code gives at run time: integers overflow at the end of their type (`CMP005`, where run time would trap), `f32` rounds like `f32`. `usize` counts as 64 bits.
- A run may take 100,000 steps (`CMP002`). `@comptime_fuel(N)` on the function around it, or on a `comptime fn` it calls, allows more, up to 10,000,000.
- A `comptime fn` can be called at run time as well, unless it returns a slice of its own (`OWN006`).
- **Embedded files:** `embed_bytes("fonts/ui.ttf")` builds a file into the program as a read-only `[]u8` (no copy at run time), and `embed_text("help.txt")` as a UTF-8 `str`. Both work as the value of a top-level `const` (`const FONT: []u8 = embed_bytes("ui.ttf");`, `const HELP: str = embed_text("help.txt");`) and inside expressions across native programs, `smp test`, `rust-module`, `wasm`, and JS loaders, emitting standalone byte/string literals in the generated Rust. `len`, indexing, slicing, `for`, and read-only `[]u8` calls work; changing them is an error (`OWN003` / `TYP016`). The path must be a written string literal using `/` relative to the `.smp` file that contains the call, and may only reach files in that folder or below it: non-literal, empty, NUL, or backslash paths are `EMB001`, absolute paths (including Windows drive letters) `EMB002`, `..` segments `EMB003`, symlinks or junctions leading outside the folder `EMB004`, missing files or folders `EMB005`, and non-UTF-8 files passed to `embed_text` `EMB006`. Embedded files are tracked by SHA-256 in `Schrimp.lock` (`LOCK001`–`002`), the CAS build cache, Read-Trace Proof Cache v2, `.smp.cert.json` bundles, `rust-module` headers, and `smp dev --hot`, without dumping raw file contents into diagnostics, JSON output, or proof files.

### Methods

Lists of values, text, numbers, options and results have the methods in this list and no others. A name that is not in it is `NAM003`, and for a method that only Rust has the hint says what to write. None of them gives a pointer, leaks memory or takes a list into raw parts.

- **Reading the list:** names with one signature stand together. `Self` is the type of the value and `T` that of an element, a lane or a content. `[T: Sort]` says what the type must be able to do, and a call without it is `TYP013`: `Sort` is an order of all values (not floats, structs or enums), `Key` is `Sort` or a float, `Hash` is a key of a `FastDetMap`, `Item` is a type that copies when used, or `str`, and `Places` is `U32x4` or `I32x4`. `Unsigned` is the unsigned type of the same size, `Bytes` is `[u8; N]` with the size of the number, `M` is the mask of a vector type. A `SoaVec[T]` has a list for each field of `T`, so `T` is a struct marked `@soa`, without type parameters (`TYP013`).
- **Closures:** `Fn[A, B, R]` is a closure `|a, b| ..` that gets an `A` and a `B` and gives an `R`. It is written in the call. The name of a function does not fit there: `xs.iter().map(|x| double(x))`. A closure can have a name, `let f = |x| x + k;`, and each has a type of its own: the name cannot get another one later, and `if` and `match` cannot choose between two (`TYP001`). Choose inside: `|x| if c { .. } else { .. }`.
- **What can change** is a variable or a part of one: `x`, `p.xs[i].y`, `m[k]`, `m[k, default: v]`, `v.x`, and several lanes of a `Vec2`, `Vec3` or `Vec4` that are set together, `v.xz = w` or `v.xz += w`, each lane once. The place is looked up once, also when an index in it calls a function. All else is `TYP016`: `f(x) = 1`, `xs.len = 0`, `xs[a..b] = ys` (write `xs[a..b].copy_from_slice(ys)`, and for a text `s = s[..a] + new + s[b..];`), `xs[a..b][i] = x` (write `xs[a + i]`), and `f(mut v.xy)`, which would change a copy.
- **Map indexing (`DetMap` and `FastDetMap`):** `m[k]` reads or mutates the entry in place without copying (`m[k] += 1`, `m[k].list.push(x)`, `let s: []u32 = m[k];`); `m[k] = v` inserts or overwrites `k`. Reading or mutating a missing `m[k]` stops the program with a message naming the key when its type has `Debug`. `m[k, default: v]` evaluates `v` lazily only when `k` is absent: in a mutating context (`m[k, default: 0] += 1`, `m[k, default: []].push(x)`) it inserts `v` and mutates the entry in place; in a read-only context (`let n = m[k, default: 0];`) it returns `v` without inserting into `m`. Like `Vec` elements, a borrowed map entry borrows the whole map (`OWN007`, `OWN008`, `OWN009`).
- **Iterators:** a chain begins with a method that gives an `Iter[T]`, one value at a time, or `Pairs[K, V]`, two values, for which closures have two parameters. It ends with one that gives something else: `xs.iter().enumerate().filter(|i, x| x > 0).map(|i, x| i).max()`. An iterator is only a step of a chain. It cannot be kept in a variable, returned or used in a `for` (`TYP015`): `collect()` makes a `Vec` of an `Iter`, and a loop has the index with `for i, x in xs`. `iter()` works on elements that copy when used and on `str`. For other lists write a loop `for x in xs`. `rev()` needs a chain that can be read from its end, so not after `split(..)`, nor after a `filter` and a step that counts.
- **A part of a text**, `s[a..b]`, `s[a..]`, `s[..b]` or `s[a..=b]`, is a `str` of its own. `a` and `b` count bytes, as `len`, `find` and `rfind` do. A bound past the end, an `a` after `b`, or a place inside of a character (`"hé"[0..2]`) stops the program, in `comptime` it is `CMP005`. Other than in a slice, no bound is cut off or counted from the back. `s[i]` is `TYP002`: one byte is `s.as_bytes()[i]`. Where the part is only compared, added, printed or searched, nothing is copied.
- **Results are values**, never references: `first`, `last`, `get`, `min`, `max`, `find` and `nth` give a copy in a `T?`, `None` if there is nothing. `binary_search` gives `ok(i)`, or `err(i)` with the place where the value belongs. `copy_within(from, to, at)` copies `xs[from..to]` to the place `at`. `chars()` gives the characters as numbers.
- **What stops the program:** a `sum` or `product` that does not fit, `chunks(0)`, `windows(0)`, `step_by(0)`, an index past the end in `swap`, `insert`, `remove` and `copy_within`, and `from_le_bytes` of a slice that does not have exactly the bytes of the number. `min` and `max` of floats leave out NaN. `sort_f32`, `sort_f64` and `sort_by_key` with a float key use the total order of IEEE 754, where a NaN is at one of the two ends.
- **Text of a fixed width:** `x.to_fixed(2)` writes a float with two decimals, so `2.5.to_fixed(2)` is `"2.50"`. It is the nearest text to the exact value of the number, and in the middle between two the one with an even last digit, as in Rust, C and Python: `0.125.to_fixed(2)` is `"0.12"`, and `2.675.to_fixed(2)` is `"2.67"`, because that `f64` is a little below 2.675. `s.pad_left(8, " ")` puts spaces before a text until it has 8 characters, `s.pad_right(8, " ")` puts them behind, and a longer text stays whole. `7.to_string().pad_left(3, "0")` is `"007"`.
- `u32::from_le_bytes(b)` and the like are functions on a type. `x.pow(k)` is a method, and `u32::pow(x, k)` is `NAM002`. Functions of `str` are written `String::from_utf8(b)`.
- **`x?`** on a `T?` needs a function with a result `U?`, and on a `T!E` one with a result `U!E` with the same `E` (`TYP002`). In between, `x.ok_or(e)?`, `x.ok()?` and `x.map_err(|e| ..)?` make the one from the other.

`smp query methods` prints the list, with `--json` for programs. A test compares it with these lines:

<!-- methods: `smp query methods` -->
- every type but slices: `clone[Self: Clone]() Self`, `to_json[Self: Json]() str`; functions `default[Self: Default]() Self`, `from_json[Self: Json](s: str) Self!str`
- `int`: `wrapping_add wrapping_sub wrapping_mul wrapping_div wrapping_rem saturating_add saturating_sub saturating_mul saturating_div div_euclid rem_euclid min max(o: Self) Self`, `wrapping_neg swap_bytes reverse_bits isqrt() Self`, `wrapping_shl wrapping_shr rotate_left rotate_right(k: u32) Self`, `wrapping_pow saturating_pow pow(e: u32) Self`, `checked_add checked_sub checked_mul checked_div checked_rem(o: Self) Self?`, `checked_neg() Self?`, `checked_shl checked_shr(k: u32) Self?`, `checked_pow(e: u32) Self?`, `count_ones count_zeros leading_zeros leading_ones trailing_zeros trailing_ones ilog2 ilog10() u32`, `ilog(base: Self) u32`, `abs_diff(o: Self) Unsigned`, `clamp(lo: Self, hi: Self) Self`, `to_string() str`; functions `from_str_radix(s: str, radix: u32) Self?`
- `int` and `float` but `usize` and `isize`: `to_le_bytes to_be_bytes() Bytes`; functions `from_le_bytes from_be_bytes(b: []u8) Self`
- `signed`: `abs signum wrapping_abs saturating_abs saturating_neg() Self`, `checked_abs() Self?`, `unsigned_abs() Unsigned`, `is_negative is_positive() bool`
- `unsigned`: `is_power_of_two() bool`, `next_power_of_two() Self`, `checked_next_power_of_two() Self?`, `div_ceil next_multiple_of(o: Self) Self`
- `u8`: `is_ascii is_ascii_alphabetic is_ascii_alphanumeric is_ascii_control is_ascii_digit is_ascii_graphic is_ascii_hexdigit is_ascii_lowercase is_ascii_punctuation is_ascii_uppercase is_ascii_whitespace() bool`, `to_ascii_lowercase to_ascii_uppercase() Self`
- `float`: `floor ceil round trunc fract abs round_ties_even signum sqrt cbrt recip exp exp2 exp_m1 ln ln_1p log2 log10 sin cos tan asin acos atan sinh cosh tanh asinh acosh atanh to_degrees to_radians flush() Self`, `log(base: Self) Self`, `atan2 hypot copysign min max div_euclid rem_euclid(o: Self) Self`, `powi(n: i32) Self`, `powf(n: Self) Self`, `mul_add(a: Self, b: Self) Self`, `clamp(lo: Self, hi: Self) Self`, `is_nan is_finite is_infinite is_normal is_sign_negative is_sign_positive() bool`, `to_string() str`, `to_fixed(decimals: usize) str`
- `f32`: `to_bits() u32`; functions `from_bits(b: u32) f32`
- `f64`: `to_bits() u64`; functions `from_bits(b: u64) f64`
- `bool`: `to_string() str`
- `str`: `len() usize`, `is_empty() bool`, `to_string as_str url_encode to_uppercase to_lowercase trim trim_start trim_end() str`, `repeat(n: usize) str`, `replace(from: str, to: str) str`, `pad_left pad_right(width: usize, fill: str) str`, `contains starts_with ends_with(s: str) bool`, `find rfind(s: str) usize?`, `strip_prefix strip_suffix(s: str) str?`, `parse[N: Num]() N?`, `as_bytes() []u8`, `into_bytes() Vec[u8]`, `bytes() Iter[u8]`, `chars() Iter[u32]`, `lines split_whitespace() Iter[str]`, `split(sep: str) Iter[str]`, `clear()`, `truncate(n: usize)`, `push_str(s: str)`; functions `new() str`, `with_capacity(n: usize) str`, `from(s: str) str`, `from_utf8(b: Vec[u8]) str?`
- `Vec[T]`: `push(x: T)`, `pop() T?`, `insert(i: usize, x: T)`, `remove swap_remove(i: usize) T`, `truncate reserve(n: usize)`, `clear()`, `capacity() usize`, `resize[T: Clone](n: usize, x: T)`, `extend_from_slice[T: Clone](o: []T)`, `split_off(n: usize) Self`, `dedup[T: Eq]()`, `retain(f: Fn[T, bool])`, `as_slice as_mut_slice() []T`; functions `new() Vec[T]`, `with_capacity(n: usize) Vec[T]`
- `[]T`: `len() usize`, `is_empty() bool`, `sort[T: Sort]()`, `sort_by_key[K: Key](f: Fn[T, K])`, `reverse()`, `swap(i: usize, j: usize)`, `first last[T: Clone]() T?`, `get[T: Clone](i: usize) T?`, `contains[T: Eq](x: T) bool`, `starts_with ends_with[T: Eq](o: []T) bool`, `binary_search[T: Sort](x: T) usize!usize`, `partition_point(f: Fn[T, bool]) usize`, `fill[T: Clone](x: T)`, `copy_from_slice[T: Copy](o: []T)`, `clone_from_slice[T: Clone](o: []T)`, `copy_within[T: Copy](from: usize, to: usize, at: usize)`, `rotate_left rotate_right(k: usize)`, `is_sorted[T: Ord]() bool`, `to_vec[T: Clone]() Vec[T]`, `repeat[T: Copy](n: usize) Vec[T]`, `iter[T: Item]() Iter[T]`, `chunks chunks_exact windows(n: usize) Iter[[]T]`, `to_json[T: Json]() str`
- `[]f32`: `sort_f32()`
- `[]f64`: `sort_f64()`
- `[]str`: `join(sep: str) str`
- `Iter[T]`: `map[U](f: Fn[T, U]) Iter[U]`, `filter(f: Fn[T, bool]) Iter[T]`, `enumerate() Pairs[usize, T]`, `zip[U](o: Iter[U]) Pairs[T, U]`, `rev() Iter[T]`, `take skip step_by(n: usize) Iter[T]`, `sum product[T: Num]() T`, `min max[T: Key]() T?`, `count() usize`, `any all(f: Fn[T, bool]) bool`, `fold[A](init: A, f: Fn[A, T, A]) A`, `position(f: Fn[T, bool]) usize?`, `find(f: Fn[T, bool]) T?`, `nth(n: usize) T?`, `collect() Vec[T]`
- `Pairs[K, V]`: `map[U](f: Fn[K, V, U]) Iter[U]`, `filter(f: Fn[K, V, bool]) Pairs[K, V]`, `rev() Pairs[K, V]`, `take skip step_by(n: usize) Pairs[K, V]`, `count() usize`, `any all(f: Fn[K, V, bool]) bool`, `fold[A](init: A, f: Fn[A, K, V, A]) A`
- `Option[T]`: `is_some is_none() bool`, `is_some_and(f: Fn[T, bool]) bool`, `unwrap() T`, `unwrap_or(x: T) T`, `unwrap_or_default[T: Default]() T`, `unwrap_or_else(f: Fn[T]) T`, `expect(msg: str) T`, `ok_or[E](e: E) T!E`, `or xor(o: Self) Self`, `map[U](f: Fn[T, U]) U?`, `and_then[U](f: Fn[T, Option[U]]) U?`, `filter(f: Fn[T, bool]) Self`, `take() Self`, `replace(x: T) Self`
- `Result[T, E]`: `is_ok is_err() bool`, `unwrap[E: Debug]() T`, `unwrap_err[T: Debug]() E`, `unwrap_or(x: T) T`, `unwrap_or_default[T: Default]() T`, `unwrap_or_else(f: Fn[E, T]) T`, `expect[E: Debug](msg: str) T`, `ok() T?`, `err() E?`, `map[U](f: Fn[T, U]) U!E`, `map_err[F](f: Fn[E, F]) T!F`, `and_then[U](f: Fn[T, Result[U, E]]) U!E`
- `Clock`: `now_ms() u64`, `advance_ms(dt: u64) u64`
- `Rng`: `next_u64() u64`, `range_i64(lo: i64, hi: i64) i64`, `next_f32() f32`
- `Io`: `sleep_ms(dt: u64)`, `send(chan: str, msg: str) bool`, `recv(chan: str, timeout_ms: u64) str!str`, `spawn[T](body: Fn[T]) Task[T]`, `join[T](t: Task[T]) T`, `args() Vec[str]`, `read_line() str?!str`, `read_all() str!str`, `print println eprint eprintln(text: str)`
- `Env`: `var(name: str) str?`
- `Fs`: `read_text(path: str) str!str`, `read_bytes(path: str) Vec[u8]!str`, `read_part(path: str, from: u64, most: usize) Vec[u8]!str`, `write_text append_text(path: str, text: str) void!str`, `write_bytes append_bytes(path: str, data: []u8) void!str`, `exists is_dir is_link(path: str) bool`, `size modified_ms(path: str) u64!str`, `list(path: str) Vec[str]!str`, `make_dir delete(path: str) void!str`, `rename(from: str, to: str) void!str`
- `Exec`: `run(program: str, args: []str) str!str`, `show(program: str, args: []str) void!str`, `outcome(command: Command) ExecOutcome!str`
- `Command`: functions `new(program: str, args: Vec[str]) Command`
- `ExecOutcome`: `text() str!str`; functions `new(code: i32, out: str, err: str) ExecOutcome`
- `Net`: `get(url: str) str!str`, `send(request: HttpRequest) HttpReply!str`
- `HttpRequest`: functions `get(url: str) HttpRequest`, `post(url: str, body: str) HttpRequest`, `new(method: str, url: str) HttpRequest`
- `HttpReply`: `text() str!str`, `header(name: str) str?`; functions `new(code: u32, body: str) HttpReply`
- `Screen`: `open(title: str, width: usize, height: usize) Window!str`
- `Window`: `next() Event`, `next_in(ms: u32) Event?`, `show(pixels: []u32, width: usize)`, `width height() usize`, `scale() f32`, `set_title(title: str)`, `set_cursor(name: str)`, `clipboard() str`, `set_clipboard(text: str)`
- `Task[T]`: `join() T`
- `SmpScopeHandle[T]`: `join() T`
- `SmpCpuScope`: `spawn[T](body: Fn[T]) SmpScopeHandle[T]`
- `Signal[T: Eq + Clone]`: `get() T`, `set(next: T) bool`, `version() u64`; functions `new(v: T) Signal[T]`
- `DetMap[K: Sort + Clone, V: Clone]`: `insert(k: K, v: V) V?`, `get remove(k: K) V?`, `get_or(k: K, default: V) V`, `contains_key(k: K) bool`, `len() usize`, `is_empty() bool`, `keys() Vec[K]`, `iter() Pairs[K, V]`; functions `new() DetMap[K, V]`
- `FastDetMap[K: Hash + Clone, V: Clone]`: `insert(k: K, v: V) V?`, `get(k: K) V?`, `get_or(k: K, default: V) V`, `contains_key(k: K) bool`, `len() usize`; functions `new() FastDetMap[K, V]`
- `Arena[T: Clone]`: `insert(v: T) Id[T]`, `get remove(id: Id[T]) T?`, `get_or(id: Id[T], default: T) T`, `set(id: Id[T], v: T) bool`, `contains(id: Id[T]) bool`, `live_len() usize`, `clear()`; functions `new() Arena[T]`
- `DenseArena[T: Clone]`: `insert(v: T) Id[T]`, `get remove(id: Id[T]) T?`, `get_or(id: Id[T], default: T) T`, `set(id: Id[T], v: T) bool`, `contains(id: Id[T]) bool`, `live_len len() usize`, `clear()`, `is_empty() bool`, `as_slice() []T`; functions `new() DenseArena[T]`
- `StridedView1[T: Copy]`: `at(i: usize) T`, `slice(s: isize?, e: isize?, step: isize, inclusive: bool) Self`, `is_c_contiguous() bool`, `to_vec to_owned() Vec[T]`
- `StridedView2[T: Copy]`: `at(r: usize, c: usize) T`, `row(r: usize) StridedView1[T]`, `is_c_contiguous() bool`, `to_vec to_owned() Vec[T]`, `slice_2d(rs: isize?, re: isize?, rstep: isize, rinc: bool, cs: isize?, ce: isize?, cstep: isize, cinc: bool) Self`
- `ViewMut[T]`: `len() usize`, `split_at(mid: usize) ViewPair[T]`, `get[T: Copy](i: usize) T`, `set(i: usize, v: T)`
- `JsonVal`: `get(name: str) JsonVal?`, `at(i: usize) JsonVal?`, `len() usize`, `set(name: str, value: JsonVal) bool`, `is_null() bool`, `as_bool() bool?`, `as_i64() i64?`, `as_u64() u64?`, `as_f64() f64?`, `as_str() str?`, `as_list() Vec[JsonVal]?`, `as_object() Vec[JsonField]?`
- `Sampler`: functions `linear nearest() Sampler`
- `Tex2D`: `set_pixel(x: u32, y: u32, v: Vec4)`, `load(xy: Vec2u, lod: u32) Vec4`, `sample_level(s: Sampler, uv: Vec2, lod: f32) Vec4`; functions `new(width: u32, height: u32) Tex2D`, `from_rgba(width: u32, height: u32, data: Vec[Vec4]) Tex2D`
- `Tex3D`: `set_voxel(x: u32, y: u32, z: u32, v: Vec4)`, `load(xyz: Vec3u, lod: u32) Vec4`, `sample_level(s: Sampler, uvw: Vec3, lod: f32) Vec4`; functions `new(width: u32, height: u32, depth: u32) Tex3D`
- `StorageTex2D`: `store(xy: Vec2u, val: Vec4)`, `load(xy: Vec2u) Vec4`; functions `new(width: u32, height: u32) StorageTex2D`
- `PlaneSim`: `reduce_sum(lanes: []f32) f32`, `prefix_sum(lanes: []f32) Vec[f32]`, `shuffle(lanes: []f32, src_lane: usize) f32`, `ballot(preds: []bool) [u32; 4]`; functions `new(width: usize) PlaneSim`, `with_active(width: usize, active_mask: u64) PlaneSim`
- `GpuGraphBuilder`: `up(data: Vec[f32]) DevBuf`, `alloc(len: usize) DevBuf`, `dispatch_1d(kernel: str, input: DevBuf, output: DevBuf, body: Fn[[]f32, []f32, void])`, `down(buf: DevBuf) DevBuf`; functions `new() GpuGraphBuilder`
- `GpuGraph`: `node_count() usize`, `to_dag_json() str`, `join() Vec[f32]`
- `F16`: `to_f32() f32`, `to_bits() u16`; functions `from_f32(v: f32) F16`, `from_bits(b: u16) F16`
- `Bf16`: `to_f32() f32`, `to_bits() u16`; functions `from_f32(v: f32) Bf16`
- `F8E4`: `to_f32() f32`, `to_bits() u8`; functions `from_f32 from_f32_ovf(v: f32) F8E4`, `from_f32_sat(v: f32, saturate: bool) F8E4`
- `F8E5`: `to_f32() f32`, `to_bits() u8`; functions `from_f32(v: f32) F8E5`, `from_f32_sat(v: f32, saturate: bool) F8E5`
- `F32x4 F64x2 I32x4 U32x4 I16x8 U8x16`: `store(mut xs: []T, at: usize)`, `lane(i: usize) T`, `with_lane(i: usize, x: T) Self`, `add sub min max(o: Self) Self`, `hmin hmax() T`, `eq ne lt le gt ge(o: Self) M`; functions `splat(x: T) Self`, `load(xs: []T, at: usize) Self`
- `F64x2`: `swizzle(a: usize, b: usize) Self`, `shuffle(w: Self, a: usize, b: usize) Self`; functions `new(a: T, b: T) Self`
- `F32x4 I32x4 U32x4`: `swizzle(a: usize, b: usize, c: usize, d: usize) Self`, `shuffle(w: Self, a: usize, b: usize, c: usize, d: usize) Self`, `pack(m: M) Self`; functions `new(a: T, b: T, c: T, d: T) Self`, `gather[I: Places](xs: []T, at: I) Self`
- `I16x8`: `swizzle(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) Self`, `shuffle(w: Self, a: usize, .., h: usize) Self`; functions `new(a: T, b: T, c: T, d: T, e: T, f: T, g: T, h: T) Self`
- `U8x16`: `swizzle(a0: usize, a1: usize, .., a15: usize) Self`, `shuffle(w: Self, a0: usize, .., a15: usize) Self`; functions `new(a0: T, a1: T, .., a15: T) Self`
- `F32x4 F64x2`: `mul div(o: Self) Self`, `neg abs sqrt floor ceil trunc round_even flush sin cos tan exp exp2 ln log2() Self`, `clamp(lo: Self, hi: Self) Self`, `hsum() T`, `sin_cos() SinCos[Self]`
- `I32x4 U32x4`: `mul(o: Self) Self`, `shl shr(k: u32) Self`, `hsum() T`
- `I32x4 U32x4 I16x8 U8x16 M32x4 M64x2 M16x8 M8x16`: `and or xor(o: Self) Self`, `not() Self`
- `M32x4 M64x2 M16x8 M8x16`: `select[V](a: V, b: V) V`, `any all() bool`, `bitmask count() u32`, `lane(i: usize) bool`; functions `splat(b: bool) Self`
- `F32x4`: `fma(b: Self, c: Self) Self`, `to_i32() I32x4`, `to_bits to_u32() U32x4`, `widen_lo widen_hi() F64x2`, `pow(y: Self) Self`, `atan2(x: Self) Self`, `asin acos() Self`; functions `from_bits(b: U32x4) Self`, `narrow(lo: F64x2, hi: F64x2) Self`
- `F64x2`: `to_i32() I32x4`
- `I32x4`: `neg abs() Self`, `to_f32() F32x4`, `to_u32() U32x4`, `to_f64_lo to_f64_hi() F64x2`
- `U32x4`: `rotate_left(k: u32) Self`, `to_i32() I32x4`, `to_f32() F32x4`, `to_bytes() U8x16`; functions `from_bytes(b: U8x16) Self`
- `I16x8`: `mul sat_add sat_sub(o: Self) Self`, `neg abs() Self`, `shl shr ushr(k: u32) Self`, `dot(o: Self) I32x4`, `widen_lo widen_hi() I32x4`, `hsum() i32`; functions `narrow(lo: I32x4, hi: I32x4) Self`
- `U8x16`: `sat_add sat_sub avg(o: Self) Self`, `widen_lo widen_hi() I16x8`, `hsum() u32`; functions `narrow(lo: I16x8, hi: I16x8) Self`
- `SoaVec[T]`: `len() usize`, `is_empty() bool`, `push(v: T)`, `pop() T?`, `get swap_remove(i: usize) T`, `set(i: usize, v: T)`; functions `new() SoaVec[T]`, `with_capacity(n: usize) SoaVec[T]`
- a struct with `..rest`: `set_extra(k: str, v: str) bool`, `get_extra(k: str) str?`, `has_extra(k: str) bool`
<!-- end of methods -->

### Bit Operations (CPU)

`&`, `|`, `^`, `<<` and `>>` work on every integer type, `&`, `|` and `^` also on `bool`. All of them, and `%`, have a compound assignment: `h ^= h << 13;`.

- **Shifts:** `x << k` and `x >> k` have the type of `x`; `k` may have any other integer type. Bits that do not fit are dropped, and `>>` of a signed number copies the sign. A `k` that is negative or not below the width of `x` traps in a debug and in a `--release` build. A literal one is `TYP006`, in `comptime` it is `CMP005`. A literal `k` leaves no test behind. A GPU kernel uses the lowest 5 bits of `k`. `shl_T(x, k)` and `shr_T(x, k)` for `T` = `u32 i32 u64 i64` do the same with a `k` of type `u32`.
- **Order, from loose to tight:** `||`, `&&`, `== !=`, `< <= > >=`, `|`, `^`, `&`, `<< >>`, `+ -`, `* / %`, `as`, prefix `- !`. As in Rust, `a & 1 == 0` means `(a & 1) == 0`; write `(a < 3) & (b < 4)` when combining comparisons with `&`.
- **Methods of every integer type** are in the list above. `rotate_left(k)` and `rotate_right(k)` take `k` modulo the width and never trap, and `leading_zeros()` and `trailing_zeros()` of `0` are the width.
- **Float bits:** `x.to_bits()`, `f32::from_bits(u)`, `f64::from_bits(u)`. They keep every bit, those of a NaN included.
- `let h = 5;` and `for i in 0..5` have the type their use gives them anywhere in the function, also after `h.wrapping_mul(3)`. A number that nothing fixes is an `i32` or an `f64`. Standing as an index fixes nothing: `xs[i]` takes an `i` of any integer type, so in `for i in 0..5 { s += xs[i]; }` it is an `i32`.
- `@verify` knows the result of `>>` by a constant amount and the range of the other results. A shift amount that may reach the width is `OVF001` under `@verify(arith)`.

### SIMD Vectors (CPU)

`F32x4 F64x2 I32x4 U32x4 I16x8 U8x16` hold 128 bits. They are plain values: usable as parameters, results, struct fields and elements of `Vec`, `[]T` and array literals. A `pub fn` with a vector in its signature has no C or wasm export: a kernel takes and returns numbers, slices and arrays (`[f32; 4]`). A `--release` wasm build uses SIMD128 instructions, an x86-64 build SSE2 (SSE4.1 and FMA if the build allows them, e.g. with `--native-cpu`), an ARM64 build NEON, and every other build plain arrays. **All of them give the same bits.**

- **All vectors** (`V` with lanes of type `T`): `V::new(a, b, ..)`, `V::splat(x)`, `V::load(xs, at)`, `v.store(mut xs, at)`, `v.lane(i)`, `v.with_lane(i, x)`, `v.swizzle(3, 2, 1, 0)`, `v.shuffle(w, 0, 4, 1, 5)` (lanes of `w` follow those of `v`), `min max`, `hsum hmin hmax`, and `eq ne lt le gt ge`, which give a mask. `load` and `store` trap when a lane is outside the slice, `lane` and `with_lane` when `i` is not a lane. The lanes of `swizzle` and `shuffle` are integer literals (`SIMD001`).
- **Operators** are short for the methods and work lane by lane: `+ - * /` and `-v` on float vectors, `& | ^` and `!v` on integer vectors and masks, `<< >>` by a `u32` on `I32x4 U32x4 I16x8`, and `+=` to `>>=`. One side may be a number of the lane type, which stands for every lane: `v * 0.5 + 1.0`, `1.0 / v`, `bits & 255`. A comparison is a method, because `v < w` would be one `bool`. `+ - *` on integer lanes are methods too: they wrap around, and an operator never does that in silence.
- A constant may be a vector: `const HALF: F32x4 = F32x4::splat(0.5);`, `const UP: Vec3 = vec3(0.0, 1.0, 0.0);`, also in tables. `new`, `splat`, `vec2`, `vec3`, `vec4` and `.x` to `.w` run at compile time, operators on vectors do not.
- **`F32x4 I32x4 U32x4`:** `V::gather(xs, at)` is `xs[at.lane(i)]` in lane `i`, for `at` a `U32x4` or an `I32x4`. One test stands for all four lanes, and it traps when a place is outside the slice. `@verify(bounds)` knows nothing of the lanes of a vector, so there it is `BND001`. `v.pack(m)` moves the lanes where the mask is set to the front, in their order, and the others are 0: `v.pack(m).store(mut out, n); n += m.count() as usize;` keeps some of the numbers of a slice. Wasm and SSE have no instruction for a `gather`: it is no faster than four reads, and is there for a table in the middle of work on vectors.
- **Masks** `M32x4` (for `F32x4 I32x4 U32x4`), `M64x2`, `M16x8`, `M8x16`: `m.select(a, b)` (lanes of `a` where the mask is set), `any() all() count() bitmask() lane(i) and or xor not`, `M32x4::splat(true)`.
- **Floats:** `add sub mul div neg abs sqrt floor ceil trunc round_even clamp(lo, hi) flush()` and the functions in *Math on Vectors*. `F64x2` also `to_i32()` (lanes 2 and 3 are 0). `F32x4` also `fma(b, c)`, `to_i32()`, `to_u32()`, `to_bits()`, `F32x4::from_bits(u)`, `widen_lo() widen_hi()` to `F64x2` and `F32x4::narrow(lo, hi)`.
- **`I32x4` and `U32x4`:** `add sub mul` (wrapping), `shl(k) shr(k)`, `and or xor not`, `to_i32()`/`to_u32()` (same bits). `I32x4` also `neg abs to_f32()` and `to_f64_lo() to_f64_hi()`; `U32x4` also `to_f32()`, `rotate_left(k) to_bytes()` and `U32x4::from_bytes(b)` (little-endian).
- **`I16x8`:** `add sub mul neg abs` (wrapping), `sat_add sat_sub`, `shl shr ushr`, `and or xor not`, `dot(w)` (pairs of products summed to `I32x4`), `widen_lo() widen_hi()` to `I32x4`, `I16x8::narrow(lo, hi)` (saturating). `hsum()` is an `i32`.
- **`U8x16`:** `add sub` (wrapping), `sat_add sat_sub`, `avg` (`(a+b+1)/2`), `and or xor not`, `widen_lo() widen_hi()` to `I16x8`, `U8x16::narrow(lo, hi)` (saturating). `hsum()` is a `u32`.
- A shift amount that is not below the lane width traps. The integer `add sub mul neg abs` wrap by definition: they never trap.
- **NaN:** a NaN read out of a vector (`lane store to_bits hsum hmin hmax`) always has all bits set (`0xffffffff`), whatever NaN went in, because CPUs do not agree on the bits of a NaN. `min` and `max` give the second operand when one is a NaN, like `min_f32(a, b)`; `clamp` leaves a NaN a NaN. `to_i32` and `to_u32` round toward zero, saturate, and give `0` for a NaN, as `x as i32` does.
- **`fma` is `a*b + c` with one rounding, on every target.** Wasm and SSE2 have no such instruction, and the relaxed one of wasm may round once or twice, so there it is computed in software and is slow. In a kernel write `a * b + c`; use `fma` for its precision.
- `hsum` of an `F32x4` is `(l0+l1)+(l2+l3)`. Of an `I32x4` or `U32x4` it wraps around, like `add`: where the sum could be too large, sum up `v.lane(i) as i64`.

### Math on Vectors

`F32x4` and `F64x2` have `sin() cos() tan() sin_cos() exp() exp2() ln() log2()`, and `F32x4` also `pow(y) atan2(x) asin() acos()`. `v.sin_cos()` is a `SinCos[F32x4]` with the fields `sin` and `cos`, for the price of one. **They give the same bits on every target and system.** The table has the largest error in units in the last place. For an `F32x4` function of one number it is measured at every `f32` there is, for the others at random numbers and the edges (`node scripts/test-math.mjs`, with `--step=1` for every `f32`):

| | `sin` | `cos` | `tan` | `exp` | `exp2` | `ln` | `log2` | `pow` | `atan2` | `asin` | `acos` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `F32x4` | 1.6 | 1.6 | 3.8 | 1.0 | 1.1 | 0.9 | 1.4 | 0.51 | 1.7 | 2.4 | 1.2 |
| `F64x2` | 0.9 | 0.9 | 2.2 | 1.0 | 1.1 | 0.9 | 0.9 | - | - | - | - |

- That holds for a huge number too: a lane of `sin cos tan` from `2^27` on (`F64x2`: `2^20`) is reduced with as many digits of 2/pi as it takes, which is slow. Keep a phase small anyway: next to `1e6` the numbers of an `f32` are 0.06 apart.
- `-0.0`, infinities, NaN and overflow are as in IEEE 754 and C: `exp` of `-inf` is `0`, `ln` of `0` is `-inf` and of a negative number NaN, `sin` of an infinity is NaN, `x.pow(0)` is `1` for every `x`. A result too small for a normal number is a subnormal one, not 0.
- **The scalar functions are not the same on every system.** `sin cos tan exp log pow atan2` with `_f32` or `_f64`, and the methods `x.sin()`, `x.exp()` and so on, are those of the math library of the system (or the one that Rust brings to wasm), and the last bits differ. `sqrt floor ceil round trunc fract min max clamp abs mix smoothstep` do give the same bits. Under `smp test --dst` the functions `sin_f32 .. atan2_f32` and `sin_f64 cos_f64 tan_f64 exp_f64 log_f64` take the ones for vectors, so a test finds the same on every system; `pow_f64`, `atan2_f64` and the methods do not.
- For the same bits in a scalar, take a lane: `F32x4::splat(x).sin().lane(0)`.
- `node scripts/bench-simd.mjs` times most of them against a loop over the scalar ones. In wasm they are about 2 to 4 times as fast, but `sin` of an `F64x2` gains little or nothing. On native x86-64 Linux `exp_f64` and `pow_f32` of the system are the faster ones, 1.2 to 1.7 times.

### Float Sums in Eight Parts (`@lanes`)

A sum of floats is made in the order of the loop, because another order rounds in another way. So the CPU adds one number at a time. `@lanes` before a `for` loop chooses another order, which is as fixed as the first one:

```schrimp
pub fn dot(a: []f32, b: []f32) f32 {
  let mut s: f32 = 0.0;
  @lanes
  for i in 0..min_usize(a.len, b.len) { s += a[i] * b[i]; }
  ret s;
}
```

- **Meaning.** Each `f32` or `f64` variable from outside of the loop that the loop changes with `+=` or `-=` is a sum. A sum has eight parts, which start at `0.0`. Round `r` of the loop, counted from 0, adds to part `r % 8`. After the loop `s` becomes `s + (((p0 + p4) + (p2 + p6)) + ((p1 + p5) + (p3 + p7)))`. Debug builds, `--release`, wasm, every CPU and `comptime` do just that, so all of them give the same bits. The bits are mostly others than without `@lanes`: as a rule the error is smaller, because each part has an eighth of the additions.
- **The rest of the loop** works as without `@lanes`: conditions, stores, whole numbers, loops inside with their own `break`. A round that ends with `cont` counts too. A `+=` in a loop inside adds to the part of the round around it.
- **Errors.** `LAN001`: the loop has no sum. A field, an element of a list and a whole number are none, so add to a variable and store it after the loop. `LAN002`: the loop looks at a sum, changes it in another way, or adds to it in a closure or in a second `@lanes` loop inside. `LAN003`: `break`, `ret` or `?` would end the loop before its last round. `LAN004`: `@lanes` before a function, or in a `@diff` function. A GPU function cannot have it (`GPU014`).
- **Speed.** `--release` adds up in vectors if the loop goes over a list or `a..b` (not `a..=b`), has no loop inside, and computes nothing that may overflow. An index such as `i`, `3 * i + 1` or `y * w + x` is tested once before the loop. One that comes from the data is tested in its round, and then only the additions are vectors. Any other loop gives the same bits, but is no faster than without `@lanes`, and in wasm on ARM slower. In microseconds on two machines of GitHub, best of 60 runs over 65,536 numbers (`node scripts/bench-loops.mjs`, `benchmarks/lane_sums.smp`):

  | Loop | x86-64 wasm, in order | `@lanes` | native, in order | `@lanes` | ARM wasm, in order | `@lanes` | native, in order | `@lanes` |
  | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
  | `s += a[i] * b[i]` | 35.2 | 5.1 | 36.4 | 4.5 | 41.2 | 9.1 | 38.6 | 8.1 |
  | squares of `f32`, added up in an `f64` | 40.6 | 9.1 | 41.1 | 9.0 | 39.7 | 17.1 | 38.6 | 16.9 |
  | sums of `x`, `y` and `z` of points | 11.9 | 2.9 | 12.1 | 2.3 | 13.0 | 5.0 | 12.9 | 3.7 |
  | `s += xs[at[i]]` | 35.2 | 18.0 | 36.3 | 12.6 | 38.7 | 29.5 | 38.6 | 19.8 |
  | squares, 40 at a time | 16.7 | 6.8 | 14.2 | 5.9 | 29.2 | 15.4 | 22.9 | 9.7 |
  | squares, 10 at a time | 19.6 | 18.0 | 15.3 | 21.6 | 31.2 | 42.2 | 24.0 | 27.7 |
  | squares, 3 at a time | 31.5 | 47.3 | 30.5 | 36.2 | 51.8 | 72.9 | 52.2 | 66.4 |

  So it pays for a few dozen numbers or more, and costs time in a loop over three or ten.
- **When to use what.** Totals of whole numbers and the largest and smallest floats get vectors by themselves: write the plain loop. For a sum of a few dozen floats or more write `@lanes`, unless its bits have to be those of the plain loop. A chain (`xs.iter().sum()`) adds in order. A loop that ends in `as u8`, `as i16` or `as i32` from an `f32`, or that rounds with `floor`, `ceil`, `trunc` or `round`, gets vectors too, in wasm, on x86-64 and on ARM; clamping before `as u8` is not needed. So does a loop that asks for neighbours at the edge (`if x > 0 { x - 1 } else { 0 }`): write no loops for the edges by hand. `F32x4` is for what is neither: lanes that change places, masks, the functions in *Math on Vectors*.

### AVX2 Where the CPU Has It (`@target(avx2)`)

Native builds are made for every x86-64 PC, so they use SSE2 and no more. `@target(avx2)` in front of a `fn` compiles its body a second time, with AVX2, and the function picks one of the two each time it is called. Callers and hosts change nothing:

```schrimp
@target(avx2) pub fn gain(xs: []f32, k: f32, mut out: []f32) { for i in 0..xs.len { out[i] = xs[i] * k; } }
```

- **Nothing changes but speed.** The same bits (only those of a NaN outside of vectors are not fixed, here or in any other build), and the same traps with the same message. `a * b + c` still rounds twice, a sum of floats is still made in the same order, and `fma` is still computed in software.
- It works in `native`, `cdylib`, `py`, `wheel`, `rust` and `rust-module`, with and without `--release`, next to `@verify` and other attributes, on generic functions and on functions that call themselves. On wasm, ARM and 32-bit x86 it does nothing. `avx2` is the only feature: another word is `CPU001`. On a `gpu fn`, a `declare fn` or anything else without a body for the CPU it is `CPU002`.
- **Only the body gets AVX2**, with what LLVM inlines into it: small functions, closures called in place. A larger helper stays as it is until it has the attribute too. The parts of `cpu_parallel_chunks_mut` and `cpu_parallel_for` run as functions of their own: give the work on one part to a `@target(avx2) fn` and call that.
- **A call costs 1 to 4 ns more**, for the question to the CPU and a call that is not inlined. So write it on the function with the loop, not on a small one that a loop calls, where it also keeps that loop from becoming vectors.
- The body is in the machine code twice: a module with the kernels below grows from 35 to 50 KB.

What to expect, in nanoseconds per call on an AMD EPYC 7763 and an Intel Xeon Platinum 8573C, with Rust 1.100 (`node scripts/bench-target.mjs`, best of 60 runs):

| Kernel | One call | EPYC without | with | gain | Xeon without | with | gain |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `s = s.wrapping_add(a[i].wrapping_mul(b[i]))` | 4096 `i32` | 816 | 223 | 3.66x | 770 | 193 | 3.99x |
| `s += a[i] * b[i]`, which stops at an overflow | 4096 `i32` | 2360 | 587 | 4.02x | 2502 | 653 | 3.83x |
| Two images of `u8` blended with whole numbers | 4096 RGBA pixels | 11752 | 3108 | 3.78x | 10828 | 3536 | 3.06x |
| `u8` to `f32` | 4096 RGBA pixels | 1987 | 962 | 2.07x | 1653 | 1466 | 1.13x |
| `f32` to `u8`, with `clamp_f32` | 4096 RGBA pixels | 15340 | 16035 | 0.96x | 14399 | 15205 | 0.95x |
| `((x * 0.3 - 1.7) * x + 2.9) / (x * x + 1.1)` | 4096 `f64` | 2854 | 1456 | 1.96x | 2281 | 2281 | 1.00x |
| 3x3 convolution | 128 x 128 `f32` | 11868 | 8416 | 1.41x | 8534 | 6848 | 1.25x |
| `out[i] = xs[i] * k` | 4096 `f32` | 325 | 203 | 1.60x | 294 | 240 | 1.22x |
| the same | 256 `f32` | 19.7 | 14.6 | 1.35x | 11.1 | 14.5 | 0.77x |
| the same | 32 `f32` | 3.4 | 6.8 | 0.50x | 2.3 | 3.9 | 0.58x |
| the same | 1048576 `f32` | 137948 | 139181 | 0.99x | 257933 | 255838 | 1.01x |
| `s += xs[i]` | 4096 `f32` | 3741 | 3735 | 1.00x | 2236 | 2236 | 1.00x |
| `F32x4`: `a * k + b` | 4096 `f32` | 516 | 397 | 1.30x | 465 | 439 | 1.06x |
| `F32x4`: `sin` | 4096 `f32` | 9746 | 9234 | 1.06x | 7782 | 7136 | 1.09x |
| `F32x4`: `fma`, in software | 4096 `f32` | 6358 | 3006 | 2.11x | 6076 | 2903 | 2.09x |
| A loop that calls a small `@target(avx2) fn` for each number | 4096 `f32` | 326 | 7637 | 0.04x | 295 | 4588 | 0.06x |
| A sum by halves, which calls itself | 4096 `f32` | 2627 | 3302 | 0.80x | 1887 | 2801 | 0.67x |

- **It pays** for loops that LLVM turns into vectors, over numbers that are in the cache: most of all where `i32` or `u32` are multiplied (SSE2 has no instruction that multiplies four of them), then for `f32` and `f64`. How much depends on the CPU: on the Xeon the loop with a division gained nothing, and the one over 256 `f32` lost. An older Rust may vectorize fewer loops.
- **It does nothing** for loops that stay scalar, such as a sum of a `[]f32` without `@lanes` (the order of the additions is part of the result), and for data that has to come from memory.
- **It costs** for a few dozen numbers a call, on some CPUs for a few hundred, and for functions that call themselves. Measure a loop that turns floats into `u8`: this one got a little slower.
- `F32x4` and the other vectors stay 128 bits wide and gain little. Only a plain loop gets vectors of 256 bits.

---

## 3. Memory Safety & Ownership (Zero Lifetimes, Full `noalias`)

Schrimp uses **Mutable Value Semantics (MVS)** + **Second-Class Lexical Borrows** + **Opt-In Linear Handles**:

| Mode | Syntax | Semantics | Codegen Guarantee |
| :--- | :--- | :--- | :--- |
| **Read borrow** *(default)* | `x: T` | Immutable lexical view; multiple concurrent readers allowed. | `readonly`, `nocapture` |
| **Exclusive mut** | `mut x: T` | Exclusive in-place write access; cannot alias any other live binding. | LLVM `noalias` / PTX `__restrict__` |
| **Move / consume** | `move x: T` | Transfers ownership; caller binding is invalidated at move site. | Zero copy |
| **Out slot** | `out x: T` | Caller supplies uninitialized storage; callee must initialize before return. | Guaranteed RVO / zero stack copy |

**Three hard rules (why there are zero `'a` lifetimes and zero `Pin`):**
1. **Second-class borrows:** Borrowed views (`[]T`, `View[...]`, read/`mut` params) **cannot** be stored inside heap structs or returned past their lexical scope. Subscript projections (`a[i]`) mutably borrow in place.
2. **Explicit deep copy:** Numbers, `Vec2..4` and SIMD vectors copy when used. A struct or enum does so if it is marked `@copy`, which needs every field to be such a value (`OWN005`). Everything else needs `copy(x)`, so agents never hide accidental O(N) clones; `copy` of a slice or of `xs[a..b]` gives a `Vec`.
3. **Opt-in `@linear` resources:** Standard values drop deterministically at scope end (RAII). Types marked `@linear` (e.g., `Fence`, `GpuGraph`, `Scope`, `Cap`) **must** be explicitly consumed—forbidding silent leaks and unlocking sound non-`'static` stack-borrowing concurrency.
4. **Moves and slices are checked in the `.smp` file:** a value that does not copy is gone once it went into another name, a struct, a list, a `move` parameter, a parameter `x: T` of a function with the type parameter `T`, or a closure that is passed on (`OWN002`). It cannot be taken out of a parameter that only reads, out of a `Vec` or map (`m[k]`), or out of a loop `for x in xs` (`OWN007`): write `copy(x)`, or let the loop take the list, `for x in move xs`. Nothing may change what a slice was made from while the slice is still used (`OWN008`), and the slice cannot outlive it (`OWN009`). The fields of a struct are places of their own: `f(mut p.all, p.one)` is fine, `f(mut p, p.one)` and `f(mut p.all, p.all)` are `OWN001`. That goes for the elements of a slice or an array too (`ps[i].all` and `ps[j].one`), but not for those of a `Vec` or a map (`m[k]`), which are lent as a whole (`OWN008`): for a `Vec`, give it to a function that takes `mut ps: []P`. A struct or enum cannot hold a slice, a view, a capability or a running job (`OWN004`). A closure borrows what it uses; one that is passed to `spawn` takes it, and what it only borrows must live longer than the job (`OWN009`).

---

## 4. Capabilities, Zero-Color Concurrency & Deterministic Simulation

Schrimp has **zero ambient authority**: there are no global functions for time, random numbers, threads or the GPU, and a call like `fs_read` is `CAP001`.

- What a program does outside of its own numbers goes through a `cap` parameter: `Fs` (files), `Io` (arguments, input, output, `sleep_ms`, `spawn`, and messages between the parts of one program with `send` and `recv`), `Env` (variables of the system, which often hold keys), `Net` (HTTP and HTTPS), `Exec` (other programs), `Screen` (windows), `Clock` (the time), `Rng` (random numbers), `CpuPool` (threads) and `Gpu`. Their methods are in section 2. `print(x)` and `println(x)` need none: they show a value to the one who writes the program, a `str` as it is and anything else in its debug form.
- **Nothing makes a capability** (`CAP004`): `main` gets it from the system, a `test` from `dst_fs()`, `dst_io()` and the like, a library from its host. So a function without a `cap fs: Fs`, and without a parameter `cap` at all, cannot touch a file, and neither can what it calls. A parameter with such a type needs the word `cap`. Of Rust's own library a program has only `std::mem::swap(mut a, mut b)`, `std::mem::replace(mut a, b)` and `std::mem::take(mut a)`: any other path into it, such as `std::fs::read`, is `CAP004` as well.
- **`Exec` is all of them at once:** another program does what the user may do, whatever the manifest says about files and the network. Allow it only where a program needs it.
- **Not built yet:** a UI widget library, a server, and connections that are not HTTP. A program that needs one of these today is a Rust, C, Python or JavaScript program that calls Schrimp code (section 7).
- Package manifests (`Schrimp.toml`) declare a static `[caps]` ceiling; the compiler rejects any dependency attempting undeclared capabilities.
- **No `async`/`await` coloring and no `Send`/`Sync`:** The same function with a `cap io: Io` runs on threads of the system, or under `smp test --dst --seed=N` in a **simulation on one thread**, where time, random numbers, delays and lost messages come from the seed and each run can be repeated.
- **`Rng`** gives other numbers in every run of a program, and in a test the ones of the seed. They are not made for keys and passwords. In a library it begins with the same number in every run.
- **Race-free concurrency by construction:** Because MVS forbids shared mutable state, moving a value or `Arena` into a `cpu.scope` or `gpu.graph` is statically data-race-free.

### Whole Programs

```rust
fn main(cap fs: Fs, cap io: Io) void!str {
  let args = io.args();
  if args.is_empty() { ret err("usage: count <file>"); }
  let text = fs.read_text(args[0])?;
  io.println(text.lines().count().to_string() + " lines");
  ret ok();
}
test counts {
  dst_fs().write_text("a.txt", "one\ntwo\n").unwrap();
  dst_args(["a.txt"]);
  assert(main(dst_fs(), dst_io()) == ok());
  assert(dst_output() == "2 lines\n");
}
```

- **`main`** takes only capabilities, and gives nothing, an `i32`, a `void!str` or an `i32!str` (`CAP005`). An `i32` is the exit code; one that is not in 0 to 255 becomes 255, on every system. With an `err(e)` the program prints `error: e` to the error output and ends with 1. A trap prints where it was and ends with 101.
- **Files:** a path is a `str` with `/`, also on Windows. `..` takes away the name before it: `a/../b` is `b` on every system, also where there is no `a` or where it is a link. `list` gives the names in a folder, sorted. `write_text` replaces the file, `append_text` adds to it, and both make the file but not its folder; `make_dir` makes all folders of a path, and is fine with one that is there. `rename` replaces a file, never a folder. `delete` takes a file, a link or an empty folder. `read_part(path, from, most)` reads a part of a large file and gives fewer bytes at the end. `is_dir` and `size` look through a link, `is_link` does not: a program that goes through folders asks `is_link` first, because a link can lead back.
- **Errors** are texts that begin with what is wrong and end with the path, the same on every system: `no such file or folder`, `it is a folder`, `not a folder`, `there is one with this name`, `a folder cannot go into itself`, `the folder is not empty`, `no permission`, `the disk is full`, `not a text in UTF-8`. Anything else is in the words of the system.
- **An error cannot get lost:** a call that gives a `T!E` and stands alone is `TYP017`. Hand it on with `?`, look at it with `match`, or write `let _ = f();`.
- **Input and output:** `read_line()` gives the next line without its end, and `ok(None)` when there is no more. `read_all()` gives the rest. `print` writes at once, so a question is there before the answer. If the reader of the output is gone, as in `tool | head`, the program ends with 0.
- **Other programs** (`Exec`): the arguments are a list, and every one arrives as it is. No shell reads them, so `*`, `|`, `$HOME` and quotes mean nothing, and nothing in a file name can become a command. `run` gives the output as text, and an exit code other than 0 is an error with the last line of the error output: `git ended with 128: fatal: not a git repository`. `show` leaves input and output to the terminal of the user. `outcome` takes a `Command { program: str, args: Vec[str], folder: str, env: Vec[str], input: Vec[u8], shown: bool, seconds: u32 }` and gives an `ExecOutcome { code: i32, out: Vec[u8], err: str }` whatever the code is: make one with `Command::new(program, args)` and set the other fields. `folder` is where the program works, `env` has variables on top of those of this program, `"CI=1"`, with `shown` the program uses the terminal and `out` and `err` stay empty, and after `seconds` it is stopped, which is an error; 0 is no limit. Programs that it has started itself go on. A program ended by a signal has the code 128 plus its number. What cannot start is `no such program: x` or `no permission: x`. A name without `/` is looked up in `PATH`, and a path begins in the folder of this program. A script on Windows has its ending: `npm.cmd`.
- **The network** (`Net`): `net.get(url)` gives the text of an answer, and any code but 200 to 299 is an error. `net.send(request)` gives every answer as `HttpReply { code: u32, headers: Vec[str], body: Vec[u8] }`. A request is `HttpRequest { method: str, url: str, headers: Vec[str], body: Vec[u8], seconds: u32, most: usize }`: make it with `HttpRequest::get(url)`, `post(url, body)` or `new(method, url)` and set the other fields. A header is a line, `"Content-Type: application/json"`.
  - `seconds` (60) is the time for everything together, and `most` (100,000,000) the number of bytes that an answer may have. Both are errors, never a part of an answer; so is a connection that ends too early.
  - An answer that leads on is followed, 10 times at most, never from https to http. `Authorization` and `Cookie` do not go to another server. A `POST` becomes a `GET` where browsers do that (301, 302, 303).
  - Certificates are always checked, by the system itself: WinHTTP on Windows, libcurl elsewhere (`curl` must be installed on a small Linux). There is no way to turn it off.
  - Errors: `no such host`, `cannot connect`, `no answer in time`, `the connection broke`, `no safe connection, the certificate may be wrong`, and then the address without what follows its `?`, because a key may stand there.
  - An address has only ASCII letters and no spaces, and no name and password. `"a b&c".url_encode()` writes a text for one part of it: `a%20b%26c`.
- **In a test all of this is in memory**, in every `smp test`, with or without `--dst`. A test begins with no files, arguments, input and variables. `dst_args([..])`, `dst_input(text)` and `dst_set_env(name, value)` set them, `dst_output()` and `dst_errors()` give what the program printed with `io`, and `dst_disk_room(n)` makes a disk that is full after `n` more bytes: a write that does not fit keeps its first part, as on a real one. Links and permissions are not there. No program starts and no server is asked: `dst_program("git status", ExecOutcome::new(0, "all\n", ""))` says what a command that begins with these words gives, and `dst_reply(url, HttpReply::new(200, "text"))` or `dst_no_reply(url, "no answer in time")` what an address does. Of several for the same words or address each is used once, in order, and the last one stays. Without one it is an error. `dst_ran()` gives the `Command`s and `dst_requests()` the requests that there were.
- `smp run app.smp [--release] -- <arguments>` builds and starts a program; output and exit code are those of the program.
- Not on wasm: there every file operation, program and request gives an error, and there are no arguments and no input.

`examples/dupes.smp` finds files with the same content. It is written in Schrimp alone, with SHA-256 and tests.

### Windows

```schrimp
fn run_box(cap screen: Screen) u32!str {
  let mut w = screen.open("Box", 40, 20)?;
  let mut clicks: u32 = 0;
  w.show(vec_filled(0x2060c0, w.width() * w.height()), w.width());
  while let Some(e) = w.next_in(1000) {
    match e {
      Event::Close => break,
      Event::Press(_) => {
        clicks += 1;
        w.set_title(clicks.to_string());
        w.show(vec_filled(0xe02020, w.width() * w.height()), w.width());
      }
      _ => {}
    }
  }
  ret ok(clicks);
}
test clicks_in_memory {
  dst_click(10, 5);
  assert(run_box(dst_screen()) == ok(1));
  let f = dst_frame().unwrap();
  assert(f.width == 40 && f.height == 20 && f.pixels[0] == 0xe02020);
  assert(dst_title() == "1");
}
```

A program with `cap screen: Screen` (`allow = ["Screen"]` in `Schrimp.toml`) opens a window with `screen.open(title, width, height)`. `width` and `height` are in logical pixels (1 to 16,384) and are scaled by `w.scale()`. A size outside that range, a machine without a screen, a missing `libX11` on Linux, or wasm returns `err("cannot open a window: ..")`.

- **Drawing and size:** `w.width()` and `w.height()` give the inner size in physical pixels. `w.show(pixels, width)` draws a row-major `[]u32` of `0xRRGGBB` pixels (the top byte is ignored; `width` must divide `pixels.len` with `width > 0`, or it traps). Pixels outside the drawn image keep the color of its last pixel while resizing.
- **Events:** `w.next()` waits for the next `Event`; `w.next_in(ms)` waits up to `ms` milliseconds and gives `None` if nothing arrives. `Event` is an enum with `Close`, `Resize`, `Focus(bool)`, `Key(KeyPress)`, `KeyUp(KeyPress)`, `Text(str)`, `Move(MouseMove)`, `Leave`, `Press(MouseButton)`, `Release(MouseButton)` and `Wheel(MouseWheel)`:
  - `KeyPress { key: str, shift: bool, ctrl: bool, alt: bool, meta: bool, again: bool }`: `key` follows browser names (`"Enter"`, `"Escape"`, `"Backspace"`, `"Tab"`, `"Delete"`, `"Insert"`, `"Home"`, `"End"`, `"PageUp"`, `"PageDown"`, `"ArrowLeft"`..`"ArrowDown"`, `"Shift"`, `"Control"`, `"Alt"`, `"Meta"`, `"CapsLock"`, `"F1"`..`"F12"`, or the unshifted lowercase character). `Text(str)` carries the typed text, including accented and input-method characters.
  - `MouseMove { x: i32, y: i32 }` (physical pixels from top-left), `MouseButton { x: i32, y: i32, button: u32, times: u32 }` (`0` left, `1` middle, `2` right; `times` counts rapid clicks within 500 ms), `MouseWheel { x: f32, y: f32 }`.
  - Consecutive `Move`, `Resize` and `Wheel` events coalesce so a slow program does not fall behind.
- **Title, cursor and clipboard:** `w.set_title(title)`, `w.set_cursor(name)` (`"default"`, `"pointer"`, `"text"`, `"wait"`, `"crosshair"`, `"move"`, `"col-resize"`, `"row-resize"`, `"not-allowed"`; any other name traps), `w.clipboard() str`, `w.set_clipboard(text)`.
- **Systems:** Windows uses Win32/GDI, macOS uses AppKit/CoreGraphics (the program runs on a worker thread while the first thread runs `NSApplication`; a library inside another macOS program cannot open a window), Linux/Unix loads `libX11` on demand so a program starts without X11 until `open` is called, and wasm returns an error.
- **In tests:** every `smp test` runs windows in memory and opens no OS window. `dst_screen()` gives a `Screen`; `dst_event(e)`, `dst_key(key)`, `dst_typed(text)`, `dst_click(x, y)`, `dst_resize(w, h)` and `dst_quiet()` (makes `next_in` return `None`) queue events; after the queue is empty, `next()` and `next_in()` give `Event::Close`. `dst_frame()` returns `Frame?` (`struct Frame { width: usize, height: usize, pixels: Vec[u32] }`), `dst_title()` and `dst_cursor()` return the last title and cursor.

`tests/programs/outside/window.smp` shows all of this in one program.

### JSON

```schrimp
struct User { name: str, age: u32?, tags: Vec[str] }

fn older(text: str) str!str {
  let mut u = User::from_json(text)?;
  u.age = u.age.map(|a| a + 1);
  ret ok(u.to_json());
}
fn city(text: str) str? {
  let v = JsonVal::from_json(text).ok()?;
  ret v.get("address")?.get("city")?.as_str();
}
test reads_and_writes {
  assert(older("{\"age\": 41, \"name\": \"ann\", \"tags\": [], \"x\": 1}") == ok("{\"name\":\"ann\",\"age\":42,\"tags\":[]}"));
  assert(older("{\"name\": \"ann\"}") == err("field `tags`: missing in the object at line 1, column 1"));
  assert(city("{\"address\": {\"city\": \"Ulm\"}}") == some("Ulm"));
}
```

`T::from_json(text)` makes a value from a text, `x.to_json()` a text from a value. Nobody writes code for that. These types have JSON: integers, floats, `bool`, `str`, `T?`, `Vec[T]`, `[T; N]`, `DetMap[str, T]`, `JsonVal`, and every struct and enum with only such fields or payloads; a slice has `to_json()`. The type of a list comes from where it goes: `let xs: Vec[User] = Vec::from_json(text)?;`. Any other type is `TYP013`: a `T??`, a struct or enum that is `@linear`, a struct with an `inv` that computes something, or a struct/enum containing a non-JSON type. An `inv` that only compares is tested for every value from a text.

- **Right texts** are those of RFC 8259 and no others: no comma at the end, no comments, no `NaN`, nothing after the value. A wrong text is an `err` that names the field, what is wrong, and the place: ``field `user.tags[2]`: expected a text but found a number at line 3, column 14``. Four things are errors here though the RFC leaves them open: two fields with one name in an object, half a character such as `"\ud83d"` alone, a number too large for an `f64`, and more than 128 lists and objects in one another.
- **Structs:** the order of the fields does not matter. A `T?` that is missing or `null` is `None`, and a `None` is not written; any other missing field is an error. A field that the struct does not have is read over. With `..rest` it is kept, with all that is in it: `rest` is a `DetMap[str, JsonVal]`, so these fields are written after the others, sorted by name. `..rest: str` takes only texts there, and so on for other types.
- **Enums:** an arm without a value is a text (`"Dot"`), and an arm with a value is an object with one field (`{"Circle": 1.5}`), matching externally-tagged serde JSON. Reading is strict: a unit-only enum takes only a text, a payload-only enum takes only a single-field object, and a mixed enum rejects a bare text for a payload arm or an object for a unit arm, an empty object `{}`, an object with more than one field, or an unknown variant. Payload errors include the variant name in the path (``field `shape.Box.id`: ..``).
- **Renamed fields and variants (`@json("...")`):** put `@json("content-type")` before a struct field or enum variant to use a JSON name that is not a Schrimp identifier (such as `"type"`, `"content-type"`, `"class"`): `struct Headers { @json("content-type") content_type: str, @json("type") kind: str }`. Open-record `..rest`, `get_extra`/`set_extra`, and error paths use the JSON name. Bad `@json` syntax or placement is `JSN001`; two fields of a struct or two variants of an enum with the same JSON name are `JSN002`.
- **Numbers:** an integer field takes whole numbers that fit, `5` but not `5.0` or `5e0`. A float field takes every number, as the nearest value of its type, and is written with the fewest digits that give the same bits back. A NaN or an infinity has no JSON: `to_json()` stops the program, so ask `is_finite()` before.
- **`JsonVal`** holds any value: `Null`, `Bool(bool)`, `Int(i64)`, `UInt(u64)`, `Float(f64)`, `Str(str)`, `List(Vec[JsonVal])`, `Object(Vec[JsonField])`, with `struct JsonField { name: str, value: JsonVal }` in the order of the text. A whole number is an `Int`, a `UInt` if only `u64` holds it, and a `Float` beyond that; `-0`, `1.0` and `1e3` are `Float`s. `get(name)`, `at(i)` and the `as_..()` methods copy what they give, and give `None` for another kind of value. To go through a large value without copies, take it apart with `match`. `set(name, value)` changes a field or adds one.

`scripts/fuzz-json.mjs` compares all this with `JSON.parse` and `JSON.stringify` of Node, on random texts, right ones and broken ones.

---

## 5. GPU Kernels

A `gpu fn` is written once and becomes two programs: a compute shader in WGSL, and a function for the CPU, which `smp test` and every caller in the program use. Both are printed from one typed form of the kernel, and what this section says holds for both. `scripts/test-kernels.mjs` runs random kernels and the kernels of this repository as shaders and on the CPU, on the same data, and compares the results. The outputs `ptx`, `amdgpu`, `msl` and `msl4` have a printer of their own that no test runs: this section does not hold for them.

- **The grid.** `@workgroup(64)` or `@workgroup(8, 8)` gives the size of a workgroup; without it, it is 64. A size is a number from 1 to 16384 (`GPU010`), and every GPU has room for 256 invocations in all. A kernel runs once for every element of its first `mut` slice, and `tid` is the number of the element. With two sizes and the parameters `width` and `height` (`u32` or `usize`) it runs once for every `gid_x` below `width` and `gid_y` below `height`, and `tid` is `gid_y * width + gid_x`. `lid_x` and `lid_y` are the place in the workgroup. With two sizes and without both parameters nothing says how the grid is folded: then `gid_*` and `lid_*` are `GPU015`. Whoever starts the shader starts enough workgroups to cover the grid.
- **Numbers.** A kernel has `f32`, `i32`, `u32`, `bool` and vectors of them. `usize` is another name of `u32` there, and `tid`, `gid_*`, `lid_*` and `xs.len` are `u32`; an index is an `u32` or an `i32`. Any other number type is `GPU012`. Types are checked as in every function: `ks[tid] + us[tid]` with an `i32` and a `u32` is `TYP002`. A `usize` argument that does not fit 32 bits stops the CPU version.
- **No arithmetic stops a kernel**, since a GPU cannot stop:
  - `+ - *` and unary `-` of whole numbers wrap around.
  - `x / 0` is `x` and `x % 0` is `0`. The lowest `i32` divided by `-1` is itself, with the rest `0`.
  - `<<` and `>>` use the lowest 5 bits of the amount: `x << 33` is `x << 1`. A literal amount of 32 or more is `TYP006`.
  - `x as i32` and `x as u32` of an `f32` cut off what is after the point. A number that is too large or too small becomes the largest or the smallest one of the type.
  - This holds in a `@gpu_helper` as well when a kernel calls it. Called from a function for the CPU, the same helper stops like any other function.
- **Workgroups.** With `@shared(name, T, n)`, `@shared_tile(name, T, h, w)`, `sync_block()` or `plane_*` a kernel runs in whole workgroups, also beyond the grid. Out there a read past the end of a slice gives `0`, and a write to a slice does nothing. Beside a grid with two sizes `tid` is `4294967295`, not an element of the next row, so `xs[tid]` is `0`. Shared memory is `0` at the start of every workgroup. All invocations of a workgroup must come to a `sync_block()`, or none: the compiler follows which values depend on `tid`, on a `mut` slice or on shared memory, through variables, loops and an early `ret`, and reports `GPU002`, or `GPU007` for a `plane_*`. On the CPU all invocations run up to the barrier before the first one goes on.
- **Subgroups.** `plane_reduce_sum`, `_min`, `_max`, `plane_prefix_sum`, `plane_any`, `plane_all`, `plane_shuffle`, `plane_shuffle_xor`, `plane_broadcast` and `plane_elect` work on the lanes of a subgroup that are inside the grid. A GPU chooses how many lanes that is (`plane_size()`, 4 to 128). On the CPU a subgroup is the workgroup, or 128 lanes of a larger one. So a result that depends on the size differs from GPU to GPU, and from the CPU.
- **Where a shader may still differ from the CPU version:**
  - Whole numbers that do not come from floats are the same. `/` of floats, `sqrt_f32`, `sin_f32` and the like may differ in the last digits, as much as the WGSL specification allows, and a GPU may add floats in another order. NaN, infinity and numbers below `1e-37` are not kept reliably. A whole number or a condition made from such a float can differ with it.
  - A fixed index below 0 or past the end of shared memory, as `xs[k]` after `let k = 2 - 3 as i32;`, is `BND001`. Any other index outside of its slice or shared memory stops the CPU version. A shader reads another element or `0`, and writes another element or none.
  - If two invocations write one element, or one reads what another writes without a barrier between them, the CPU version has a fixed order and a GPU has none. Nothing finds this at run time.
  - `req` and `ens` are tested on the CPU only.
  - No test compares textures (`Tex2D`, `StorageTex2D`, `Sampler`).
- **What GPU code does not have** is `GPU014`, with a hint what to write instead: calls of CPU functions, recursion, structs, `match`, `Vec`, closures, text, parts of slices, a result of a kernel, type parameters. Arrays are `GPU013`.
- **What the host has to know.** Slices and textures have the bindings 0, 1, .. in the order of the parameters. All other parameters are in one uniform struct after them, in their order, with the padding that WGSL asks for and a `bool` as an `u32`. Each kernel has a file of its own, with everything in group 0. In the file with all kernels, kernel `n` has group `n`. A `[]Vec3` takes 16 bytes for each element in a shader and 12 on the CPU. A kernel keeps its name, which must not be a word of WGSL (`GPU014`); other names are changed where WGSL needs it.
- **Tensor cores** (`tile_mma`, `ptx_inline`, `mbarrier_wait`, `tma_load`) need `unsafe gpu fn` (`GPU008`). WGSL has none: such a kernel is left out of the shaders with a warning, and its CPU version stops with a message.
- **`gpu_graph(dev, |b| { .. })`** runs its steps on the CPU, in order. It starts no shader.

Not built, though earlier versions of this section said so: residency in types (`Host`, `Dev`, `Uni`, `Shared`, `Sym`), `pipeline(stages=N)`, CUDA graphs and Metal 4 command buffers, `smp test --gpu-sim`, and a test that finds data races while the CPU version runs.

---

## 6. Contracts, Formal Verification Engine, Proof-Carrying Bundles & Oracles

- **Pure Contracts, Loop/Struct Invariants, `decreases` & Ghost Specs (v0.7):**
  - Named or unnamed `req`, `ens` (with `result` and `old(x)`), `inv` (on `while`, `for`, and `struct` definitions), and well-founded `decreases` (scalar or lexicographic tuple on `while` loops and recursive `@total` functions). Every build tests `req` at the entry of a function, and a call from a verified function that proved it goes past the test. The test computes with the types of the program: a call is also stopped if the arithmetic in the `req` overflows. `ens` is tested in debug builds only.
  - Zero-cost proof layer: `ghost let x = ...;`, `ghost { ... }` (`GHO001` strictly prevents ghost-to-runtime dataflow), `proof_assert(cond)` (`PAS001`), and pure `@total` `@lemma` functions (`LEM001`), all completely erased from runtime codegen.
- **What a proof covers.** A function with `@verify` is accepted only when all of this is proved. `--release` then drops the checks that the proof makes needless.
  - `@verify(bounds)`: every index into a slice or `Vec`, SIMD loads and stores, every integer `/` and `%` and every method that divides (divisor not zero), the `req` of every call, `inv`, `decreases`, `ens` and `proof_assert`.
  - `@verify(bounds, arith)`: also every integer `+ - *` and unary `-`, the compound forms on every target (`x += 1`, `hist[i] += 1`, `p.count -= 1`), `/` of the lowest value by -1, `as` between integers (the value must fit), shift amounts, and integer methods that stop on some numbers (`abs`, `pow`, `rem_euclid`, `ilog2`, `next_power_of_two`, a `sum` over an iterator).
  - The verifier reads code as it runs: `as` to a type that may not hold the value gives an unknown value of that type, an inner `let` is a new variable, and `usize` may have 32 bits (wasm32) or 64.
  - What it has no model for (a closure, the result of a call without `ens`, the elements of a slice after a call got it as `mut`) counts as an unknown value of its type. It may refuse a function that is right; write a guard, a `req` or an `inv` then.
  - A part of a slice (`xs[a..b]`) is a slice whose length is known when its ends are. Steps, more than one dimension, `Arena`, textures, library calls and methods of a `Vec` (`v.swap(i, j)`, `v.remove(i)`) keep their own run-time checks.
- **Embedded Zero-Dep `QF_UFLIA` + Interval + McCormick SMT Engine & `--solver=builtin|z3|both`:**
  - Pure-Rust Dutertre–de Moura sparse Simplex (`ExactInt` `i128` + `BigInt` overflow promotion, Farkas unsat cores, GCD/branch-and-bound) + Nieuwenhuis–Oliveras EUF + bidirectional Nelson-Oppen EUF↔LIA + McCormick bilinear cuts + MVS Passive SSA VCGen (`BND001`, `OVF001`, `DIV001`, `REQ001`, `ENS001`, `INV001–002`, `DEC001–002`, `PAS001`, `VAC001`, `TOT001`).
  - Parallel declaration verification (`std::thread::scope`) + Read-Trace Proof Cache v2 (`.schrimp-cache/v2/proofs/`, tracking transitive callee signatures, `struct inv`, `const`, and solver fingerprint). Only `smp verify` reads the cache; `smp check` and `smp build` prove anew. The key leaves out positions, so after an edit of layout or comments a cached report may name old lines.
- **Witness-Gated Lowering (`TCB001`), Mid-IR Translation Validation (`TV001`) & Proof-Carrying Bundles (`.smp.cert.json`):**
  - Every `--release` `unsafe` / `get_unchecked` site and verified internal fast-path call (`__smp_unchecked_<fn>`) requires a sealed `SiteWitness` referencing a real non-vacuous `.smt2` VC hash, audited after emission across `rust`/`native`/`cdylib`/`py`/`wheel`/`wasm` targets (`TCB001`); external callers always hit sound entry `req` asserts.
  - Two kinds of `unsafe` code rest on a test at run time instead of a proof, and their witness says so: a slice, an array or a struct that comes in through the C ABI (`FfiBoundarySlice`, `FfiBoundaryValue`; the test of its pointer stands on the same line), and the call of an AVX2 build (`CpuFeatureCall`). The audit lets the second one pass only with `is_x86_feature_detected!("avx2")` on the line of the call, for a function that has this one feature and does nothing but call the safe body. `scripts/verify-cert.py` checks the same in a bundle.
  - Mid-IR Translation Validation (`--tv`, `TV001`) proves `pre_opt_ir ⊑ post_opt_ir` for the Mid-IR optimizer. A function Mid-IR cannot express (`while`, `&&`, methods, …) is reported as `"covered":false` and gets no certificate. It says nothing about the Rust that `smp build` writes.
  - `smp verify --tv --emit-bundle=DIR` emits cryptographic `.smp.cert.json` bundles (SHA-256 chain over source, witnessed Rust, non-vacuous CPU/GPU/TV `.smt2`, and zero-Mathlib Lean 4 `Int`+`omega` `.lean` files), independently checkable by zero-Schrimp `scripts/verify-cert.py` with Microsoft Z3 and Lean 4.
- **Sealed specs:** `sealed spec S { ... }` locks interfaces, contracts, and capability ceilings in a human-owned file; CI/compiler reject agent edits that weaken a `sealed` spec (`SPEC001–006`).
- **Checks of GPU kernels:** `@verify(drf, uniform, bounds)` on a `gpu fn` looks at the form of every index and barrier and reports `PRF001` (two invocations may write one element), `PRF002` (`tid + k` or `tid - k` without a guard) and `PRF003` (a barrier in a branch that depends on `tid`). These are patterns, not a proof: an index of another form, such as `xs[ys[tid]]`, is not questioned. The `.smt2` and `.lean` files it writes prove that the index patterns it knows are different for different invocations and inside the grid; they do not read the rest of the kernel. `smp verify --gpu --fuzz` tests how workgroups cover grids of 27 shapes and does not run the kernel. `@ref(cpu_fn)` only requires that the function exists (`GPU003`), and `@prec(..)` has no effect. `smp test --gpu` asks the driver of this machine whether it accepts the shaders; it does not run them.

---

## 7. Interop & Agent-Native CLI (ACI)

- **Native Interop & Stable Plugins:**
  - `extern "c" "header.h";` (bundled C parser, zero `libclang`) gives a file the constants of a C header: every `#define` of a whole number, as `i64`, and the names of its enums, as `i32`. **Its functions and types are not there:** a call of a C function is an error (`NAM002`), and only a host program can bring C and Schrimp together. `@py_export` / `@torch_op` (`abi3` + `torch.library.custom_op` + zero-copy DLPack wheel), and `@rust_export` (`.h` + safe Rust wrapper).
  - `plugin interface Name { ... }` and `--target=wit` write the interface as a WIT file, for the tools of the WebAssembly Component Model. A function in it takes no capability. Schrimp itself does not build a component from it and does not load plugins while a program runs.
- **For programs above the kernels:**
  - **State and graphs:** `signal(v)` is a value that counts its changes (`get`, `set`, `version`), and `Arena[T]` holds graphs through handles (`g[id].field`). There is no UI yet, neither windows nor a WebView (section 4).
  - **Fluid JSON & Tensor Slicing:** Structural open records (`struct Msg{role:str,..rest}`) for shifting AI API payloads; zero-copy stride slicing (`a[1..5,::2]`) & broadcasting lowering to SIMD/GPU.
  - **Fault isolation:** `supervise { .. } on_err { .. }` gives the value of the second block if the first one traps, and without `on_err` an optional. It tries once and does not start the block again. Not on wasm, where a trap ends the instance.
- **CLI (`schrimp` / 3-letter alias `smp` — zero-dependency Rust binary, embedded `QF_UFLIA` SMT solver, Salsa incremental DB + Typed Mid-IR + Register VM):**
  - **Turnkey AI Agent Workflow Pack:** `smp init --agent [dir]` scaffolds `Schrimp.toml`, `AGENTS.md`, `CLAUDE.md`, `skills/schrimp/SKILL.md`, and `skills/schrimp-gpu/SKILL.md` for Claude, Codex, Gemini, and OpenCode.
  - **Outline-first specs & inline snapshots:** `declare fn ...;` outlines (`--outline`, `DEC001–008`); inline `inspect(val, "...")` snapshots with surgical reverse-byte-order `smp test --update` (`TST001–002`).
  - **Pure sandboxed `comptime`:** fuel-bounded compile-time evaluator (see *Constants, Tables and `comptime`*; `sizeof`/`alignof`, zero I/O, `CMP001–006`).
  - **Open records & strided views:** `struct Msg { role: str, ..rest }` keeps the fields it does not name, see *JSON* in section 4 (`GPU005` POD guard); zero-copy multidimensional slicing `a[0..3:2, 1..4:2]`, `[::-1]`, `broadcast_2d` (`SLC001–003`). An end past the slice is cut off and a negative end counts from the back. Without a step, `xs[a..b]` is a slice itself: pass it as `[]T`, also as `f(mut xs[a..b])`. Two parts or two elements of one slice in one call are `OWN001` if one is `mut`: indexes are not compared.
  - **Generics, `DenseArena`, `@linear` & Full DST:** trait-bounded generics (`[T: Ord + Copy]`), generational `Arena[T]` + GPU-contiguous `DenseArena[T]` with 16-bit cross-arena guard, `@linear` handles (`LIN001–004`), deterministic `DetMap`/`FastDetMap`, strict IEEE-754 (`-C target-feature=-fma`), 2-stage `buggify()` swarm profiles (`--dst --runs=K`), lock-free `SmpDebugAllocator` (`DST002`), and zero-color `cpu_scope` / `cap io: Io` / `@linear Task`.
  - **GPU kernels:** auto `+1` bank-conflict-free `@shared_tile` + Descend `split_at` (`GPU004–005`), `Tex2D`/`Tex3D`/`StorageTex2D`/`Sampler` (`GPU006`), `@soa` `SoaVec[T]` (`SOA001–002`) + vector swizzling (`.xy`, `.rgb`, `.zyx`), `@diff` forward/reverse shader AD (`AD001–005`), `plane_*` subgroups (`GPU007`), `unsafe gpu` for tensor cores (`GPU008`), `gpu_graph` (`GPU009`), and `@verify(drf, uniform, bounds)` (`PRF001–003`); see *GPU Kernels*.
  - **Bit-exact low-precision FP & SIMD:** `f16`, `bf16`, `f8e4` (OCP E4M3FN), `f8e5` (OCP E5M2), 128-bit SIMD vectors (see *SIMD Vectors*), and `cpu_parallel_chunks_mut` / `cpu_parallel_for`.
  - **Bundled C99/C11 FFI & Zero-Copy PyTorch/DLPack:** constants with `extern "c" "header.h";`, and `smp import-c` writes a whole header as Schrimp declarations, to read, not to call (zero `libclang`, `FFI001–004`); `@py_export`/`@torch_op` → `--target=wheel` (`DLManagedTensor` v0.8/v1.0 zero-copy + PEP 427 `cp39-abi3`).
  - `smp check <file.smp> [--json] [--outline] [--locked]` — NDJSON diagnostics in a few ms (measured on a busy desktop: 5 ms for a file of 22 lines, 14 ms for a kernel of 245 lines) + `MachineApplicable` spans.
  - `smp dev <file.smp> --hot` — `<10 ms` hot-reload preserving `@state`, for `init` and `tick` functions over 64-bit integers and `bool`; anything else is refused.
  - `smp fix <file.smp> [--apply-safe] [--json]` — Zero-token deterministic repair (`OWN003`, `@fix_inline`).
  - `smp query methods [--json]` — every method with its signature, as in section 2.
  - `smp query layout|graph|tokens|grammar|goals <file.smp> [--fn=f] [--solver=builtin|z3|both] [--ebnf --tag-dispatch --cursor=N]` — Compiler-as-oracle layout, capability graph, BPE token count, XGrammar 2 / `llguidance` grammar, and per-obligation SMT proof goals + counterexamples.
  - `smp test <file.smp> [--gpu] [--dst --seed=N --runs=K] [--update]` — Native test runner, multi-seed DST swarm, snapshot updater; `--gpu` asks the GPU driver whether it accepts the shaders (`schrimp-gpu`).
  - `smp run <file.smp> [--release] [-- <arguments>]` — builds a program and starts it.
  - `smp verify <file.smp> [--gpu|--cpu] [--solver=builtin|z3|both] [--tv] [--no-cache] [--emit-dir=DIR] [--emit-bundle=DIR] [--fuzz]` — Parallel CPU `@verify(bounds, arith)`/`@total` + GPU `@verify(drf, uniform, bounds)` proof-gate + Mid-IR TV + Read-Trace Proof Cache v2 + `.smp.cert.json` bundles.
  - `smp lock <file.smp>` & `smp cache status|clean` — Cryptographic FIPS 180-4 SHA-256 `Schrimp.lock` (`LOCK001–004`) + hermetic `.schrimp-cache/v1/` CAS build & proof cache.
  - `smp build <file.smp> --target=<native|cdylib|wasm|py|wheel|wgsl|ptx|amdgpu|msl|msl4|wit|rust|rust-module> [-o <dir>] [--release] [--native-cpu] [--extern-c]` — Full multi-target compiler from one `.smp` source. An unknown option is an error. `llvm` and `mlir` are unfinished: they need `--experimental`, and their output does not do what the program says.
  - **Library targets** (`wasm`, `cdylib`, `py`, `wheel`) export every `pub fn` of the file that is built whose signature holds only these types. Any other `pub fn` is named in a warning with the reason.
    - **Numbers and `bool`** go by value. **Slices of them** are parameters only, passed as pointer and length.
    - **Small values** are parameters and results: `[T; N]`, `Vec2 Vec3 Vec4`, and `pub struct`s without type parameters, where every element and field is a number, a `bool` or a small value. One lies in memory of the caller with the layout of C, and a pointer to it is passed. For a result that pointer comes before the other parameters, and the function writes there. No struct is passed by value, so the signature does not depend on the version of rustc.
    - What does not cross: `mut` and `out` numbers, `Vec`, `str`, enums, `T?` and `T!E`, SIMD vectors, slices as results, slices of anything but numbers and `bool`, empty arrays and structs, generic functions, structs that are generic, open, `@linear` or not `pub`.
    - An export traps when a pointer is null or misaligned, and when a place that is written (the result, a `mut` value or a `mut` slice) overlaps another argument. A `bool` that is passed by value or lies in a `mut` argument is true for every byte but 0. In memory that is only read, a `bool` byte other than 0 and 1 traps.
    - **JavaScript** (`.mjs` of `wasm`): a struct is an object with the names of the fields, `Vec3` is `{ x, y, z }`, an array of numbers comes back as a typed array and is taken from any list of the right length, any other array is an `Array`. 64-bit integers are `BigInt`s. A `mut` value is written back into the object of the caller. A missing field and a wrong length throw a `TypeError`. There is nothing to free. A function without small values is the wasm export itself, so its `u32` result is a signed number (`>>> 0` makes it unsigned) and its `bool` result is 0 or 1.
    - **Python** (`py`, `wheel`): each struct is a `ctypes.Structure` class. A parameter also takes a tuple or list for an array, and a dict or any object with the fields for a struct. A `mut` parameter takes only the ctypes value, because the function writes into it. A result is the ctypes structure or array.
    - **C and C++**: `cdylib` writes `<name>.h` beside the library, with a `typedef struct` for each struct and a prototype for each export.
  - **`rust-module`** writes one Rust module to include in another crate with `mod` or `include!`: `[]T` becomes `&[T]`, `mut []T` becomes `&mut [T]`. It has no crate-level attributes, no allocator and no `main`, and holds only the runtime items the program uses. It compiles in edition 2021 (Rust 1.82 or later) and 2024 (Rust 1.85). `--extern-c` adds an `extern "C"` export under the same name for each function a library target would export, in the same form; the Rust functions beside it take and return the structs and arrays themselves. What the program imports is in the module as far as it is used, and private to it, except for structs and enums that a `pub fn`, a `pub const` or a `pub` type of the built file names. So several kernels can import one file and live in one crate; each module then has its own type for a shared struct. The first line names every `.smp` file the module was made from, with the start of its SHA-256.
  - **`--release` keeps the meaning of a debug build** for slice accesses and integer overflow: the same result, and a trap in the same cases. After a trap, whatever a `mut` parameter names may miss writes that came before it. A loop over a slice is emitted twice, unchecked behind one test that covers every index and every running total whose step has known bounds (`count += 1`, `sum += xs[i] as i64`), and checked otherwise. One copy is enough if every round makes the access and the loop does nothing that anyone outside can see: a largest index out of bounds then means that the loop is going to trap, so the program stops before it (`index out of bounds: the loop goes up to xs[17] but the length is 12`). Loops of at most 64 rounds, known in advance, keep both copies: LLVM makes better code of them. That covers slices, local `Vec`s and lists in a struct (`g.at[y * g.w + x]`), indexed by the loop variable or by immutable `let`s made from it. **A `while` loop that counts is treated like a `for` loop:** `while i < n { ..; i += 1; }`, also with `<=`, with `i + 4 <= n` and with `i += 4`, for literal steps. Its body must not change `i` or anything in `n`, must have no `break` or `cont`, and the step is its last line. A step above 1 needs an unsigned `i`. **A chain that adds up whole numbers is the loop it stands for:** `xs.iter()`, also with `enumerate()` or `zip(ys.iter())` right after it, then any `map` and `filter`, then `sum()`, or a last `filter` and `count()`. It is tested, and stops, at the same number as the loop. Other chains are left to Rust, and their numbers are tested one by one. A list in a struct keeps its tests if the loop can replace, resize or lend as `mut` the list or anything it is in; what the loop does to other fields does not matter. No overflow check is emitted where the types rule an overflow out (`(px as u32) * 77`) or `@verify(arith)` proved there is none. **Neighbours have one test together:** for `xs[p]`, `xs[p + 1]` and `xs[p + 2]` the program looks once, before the first of them, whether `p + 2` is in bounds. With the next row, `xs[p + w]` and `xs[p + w + 1]`, it is one test of `p + w + 1` for all. That needs unsigned names in the index, no `-`, and a farthest access that is sure to come: nothing before it may leave the block, print or run a `while` loop, and nothing may change `p` or the length of `xs`. An access under an `if` does without a test if the test for the others covers it. **Small loops count as all their rounds:** `for k in 0..3 { s += xs[p + k]; }` is three neighbours with one test. In a longer loop over `x` and `y`, a stencil is tested before that loop, whether it is written as `for dy in 0..3 { for dx in 0..3 { s += img[(y + dy - 1) * w + x + dx - 1]; } }` or with `k / 3` and `k % 3`. That needs loops between literals with at most 64 rounds together, and nothing in them that leaves early. A `for` loop over `start..end` that only computes and stores numbers is measured in blocks of 512 iterations: the smallest and the largest element that a block reads decide whether it can run without overflow checks. A block that might overflow runs with every check. A loop is not measured if an index comes from the data (`h[xs[i]]`), if it holds another loop, if it can leave early, or if one iteration needs a number that the one before it computed (`h = h * 31 + x`); totals such as `s += xs[i]` are fine. **A wide total of small numbers costs no width:** in `let mut n: u64 = 0; for x in px { if x < t { n += 1; } }` or `s += px[i] as u64` over bytes, the additions go to a number of 16 or 32 bits for thousands of rounds, and that goes to the total. This needs a step with known small bounds, a loop that reads the total nowhere else and cannot leave early (`cont` is fine), and list elements narrower than the total. A square of one value (`d * d`) counts as not negative. **Arithmetic on pixels is done in 16 bits:** `out[i] = ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 128) >> 8) as u8;` is written with `u32`, but with `req t <= 256` no value in it is above 65,535. Release code computes it in `u16`, and a vector then holds twice as many pixels. The result goes to a list whose elements have at most 16 bits, or into a comparison, and it comes from such elements and from numbers that stay the same in the loop. Each number that is shifted right, divided, compared, or given to `min`, `max`, `clamp` or `abs` must be sure to lie in `0..65535` or in `-32768..32767`. That is known from the types of the elements, from literals and constants, and from `req` and the conditions around the loop. In `x * (256 - t) + y * t` the two products are never large at once: the sum is known to be at most 256 times the larger of `x` and `y`, in any order, for any constant, with a weight per pixel, and with `let rest = 256 - t;` before it. That saves overflow checks outside of such loops too. The loop is not known to have 64 rounds or fewer. If their number is only known when it runs, a loop of fewer than 16 rounds is done in 32 bits, where that is faster. The loop holds nothing but immutable `let`s and stores into lists, calls no function but `min_i32`, `clamp_i32` and the like, and goes through every list one element after the other (`a[i]`, `a[i + w]`, `a[n - 1 - i]`). Divisors are constants, and shifts are the same for the whole loop. WebAssembly cannot divide vectors, so there `/ 9` becomes a product and a shift. A loop keeps its width if it goes in larger steps (`a[4 * i]`) in another way than the next paragraph says, if it reads a list in only one branch of an `if`, or if an overflow check is left in it. **Channels that lie side by side are done side by side:** `for i in 0..n { let p = 4 * i; for k in 0..3 { out[p + k] = ((out[p + k] as u32 * (256 - t) + a[p + k] as u32 * t) >> 8) as u8; } }` goes over all bytes of 16 pixels in 16 bits, and a channel that the loop does not write gets the number it has. Pixels of 2 or 3 numbers are taken 32 at a time. The loop as it is written does the pixels that are left, so rows that are shorter than that gain nothing. A pixel has 2, 3 or 4 numbers of at most 16 bits, and its channels are written out or in a `for` between literals. At least two channels have the same formula, and the others have one formula as well (`out[p + 3] = 255`) or are left alone. A formula may use the same channel of any list, also of a pixel further on (`a[p + 4 + k]`); a number for each channel (`w[k]`, or `r`, `g` and `b`); and, where a pixel is four bytes, one channel for all of them (`a[p + 3]`, but no second one) and pixels with another step (`a[8 * i + k]`). As above, every value fits in 16 bits. Nothing in the loop can stop the program once its indexes are tested, and what it reads of `out` is what was there before the round, never what another round writes. If only the caller knows the step (`i * step`), the program looks once whether it is 4 or 3; another step runs the loop as it is written. One formula for all of 2 or 4 channels gets this on x86 only, because LLVM does such loops well elsewhere. A formula that needs several channels at once, such as gray from red, green and blue, keeps its loop, and so do copies that only move channels to other places. **Tables and counts have one test too:** the index in `table[px[i] as usize]` over bytes, in `counts[(k & 2047) as usize]` or under `if x < 16` has a largest number of at most 65,535 whatever the data is, and the program looks once whether that is in bounds. A shorter list runs with a test per element. In `counts[k] += 1` every element is a running total: before a loop with at least twice as many rounds as the list has elements, the program looks at the largest one. That needs an innermost loop that changes the list in no other way. **The largest and smallest floats of a loop** are found with 4 to 16 numbers side by side, from 32 iterations on: `m = max_f32(m, x)`, `m = max_f32(x, m)`, `if x > m { m = x; }`, the same with `min_f32`, `<` and `f64`, and several of them in one loop, as for the corners of a box around points. The bits are those of the loop as it is written. Where a NaN or two zeros with different signs make the order of the numbers matter, the loop runs once more, one number after the other. The loop may hold `let`s and such lines, and nothing else: no `if` around them, no total, no store, no `break`, and nothing may read `m`. `>=` and `m.max(x)` do not count. **A loop that asks whether it is at an edge is cut there:** `for x in 0..w { let l = if x > 0 { x - 1 } else { 0 }; let r = min_usize(x + 1, w - 1); .. }` becomes a loop for the rounds at the edges, as it is written, and one for the rounds in the middle, with the answers in place of the questions. A question compares the loop variable, or a place next to it (`x + 1`, `x + r`, `x - 1`), with a number that is the same in every round, or is `min`, `max`, `clamp` or `saturating_sub` of such places, or `(x + 1) % w` or `(x + w - 1) % w`. The rounds keep their order. The middle needs 8 rounds. A loop over rows is cut too if a loop inside it asks about the row (`if y > 0 { s += a[i - w]; }`). A loop stays whole if it can end early (`break`, `ret`, `?`), and if its body is long. **Two faults of LLVM are kept out of every build** ([#244178](https://github.com/llvm/llvm-project/issues/244178), [#236748](https://github.com/llvm/llvm-project/issues/236748)): a loop with a `/` or `%` that runs in some rounds only, by a number that is not known before the run, does not become vectors, and in wasm `(x << a) >> b` in `u16` or `u8` goes through memory if both amounts are known in the run only.
  - `smp run <file.smp> [--release]` & `smp fmt <file.smp> [--compact|--human] [-w]`.

---

## 8. End-to-End `.SMP` Example (Compact Wire Mode vs. Human View)

A program that blends two images: a sealed interface, a kernel that is proved, files, and a test.

### Compact Wire Mode (What AI Agents Read & Write)

```schrimp
mod blend;sealed spec Blend{pub fn blend(a:[]u8,b:[]u8,mut out:[]u8,t:u32) req t<=256&&a.len==b.len&&a.len==out.len}
@verify(bounds,arith)pub fn blend(a:[]u8,b:[]u8,mut out:[]u8,t:u32) req t<=256&&a.len==b.len&&a.len==out.len{for i in 0..out.len{out[i]=((a[i] as u32*(256-t)+b[i] as u32*t+128)>>8) as u8}}
fn main(cap fs:Fs,cap io:Io)void!str{let args=io.args();if args.len!=4{ret err("usage: blend <a> <b> <out> <0 to 256>")}let a=fs.read_bytes(args[0])?;let b=fs.read_bytes(args[1])?;let t:u32=args[3].parse().ok_or("the share is not a number")?;if t>256||a.len!=b.len{ret err("the images have different sizes, or the share is above 256")}let mut out=a.clone();blend(a,b,mut out,t);ret fs.write_bytes(args[2],out)}
test half_of_each{let fs=dst_fs();fs.write_bytes("a",[0,100,255]).unwrap();fs.write_bytes("b",[100,100,0]).unwrap();dst_args(["a","b","out","128"]);assert(main(fs,dst_io()).is_ok());assert(fs.read_bytes("out").unwrap()==[50,100,128]);}
```

### Same Code After `smp fmt --human` (Zero Semantic Diff)

```schrimp
mod blend;

sealed spec Blend {
  pub fn blend(a: []u8, b: []u8, mut out: []u8, t: u32) req t <= 256 && a.len == b.len && a.len == out.len
}

@verify(bounds, arith)
pub fn blend(a: []u8, b: []u8, mut out: []u8, t: u32) req t <= 256 && a.len == b.len && a.len == out.len {
  for i in 0..out.len {
    out[i] = ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 128) >> 8) as u8;
  }
}

fn main(cap fs: Fs, cap io: Io) void!str {
  let args = io.args();
  if args.len != 4 {
    ret err("usage: blend <a> <b> <out> <0 to 256>");
  }
  let a = fs.read_bytes(args[0])?;
  let b = fs.read_bytes(args[1])?;
  let t: u32 = args[3].parse().ok_or("the share is not a number")?;
  if t > 256 || a.len != b.len {
    ret err("the images have different sizes, or the share is above 256");
  }
  let mut out = a.clone();
  blend(a, b, mut out, t);
  ret fs.write_bytes(args[2], out);
}

test half_of_each {
  let fs = dst_fs();
  fs.write_bytes("a", [0, 100, 255]).unwrap();
  fs.write_bytes("b", [100, 100, 0]).unwrap();
  dst_args(["a", "b", "out", "128"]);
  assert(main(fs, dst_io()).is_ok());
  assert(fs.read_bytes("out").unwrap() == [50, 100, 128]);
}
```
