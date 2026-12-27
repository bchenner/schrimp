//! Cuts the runtime prelude down to the items a program reaches.
//!
//! The prelude is plain Rust text. It is split into top-level items, and an item is kept when a
//! name it defines is used by the user code or by another kept item. Names are compared as bare
//! identifiers, so a local variable called `copy` keeps the `copy` helper: that costs a few lines
//! and is never wrong. A missing item can only show up as a rustc error, not as other behaviour.

use std::collections::{HashMap, HashSet};

/// Every build cuts the prelude anew, and most of its thousands of items stay out: so an item has short lists and no
/// sets, and what it uses is looked at when it is kept.
struct Item<'t, 'a> {
    text: &'a str,
    /// Using any of these keeps the item.
    defines: Vec<&'a str>,
    /// An `impl` is kept once every one of these is kept: its trait and its type.
    needs: Option<Vec<&'a str>>,
    /// What an `impl` without a trait has: it is only kept if one of these is used.
    methods: Vec<&'a str>,
    uses: &'t [Tok<'a>],
}

impl<'a> Item<'_, 'a> {
    /// The name after `fn` is not a use: another type can have a method of that name.
    fn refs(&self) -> impl Iterator<Item = &'a str> {
        let t = self.uses;
        (0..t.len()).filter(move |&k| t[k].kind == Kind::Ident && (k == 0 || t[k - 1].text != "fn")).map(move |k| t[k].text)
    }
}

/// The items of `prelude` that `user` reaches, in their original order.
pub fn prelude_for(prelude: &str, user: &str) -> String {
    let toks = tokens(prelude);
    let mut items = split_items(prelude, &toks);
    let defined: HashSet<&str> = items.iter().flat_map(|i| i.defines.iter().chain(&i.methods).copied()).collect();
    let mut used: HashSet<&str> = idents(user).into_iter().filter(|n| defined.contains(n)).collect();
    for needs in items.iter_mut().filter_map(|i| i.needs.as_mut()) {
        needs.retain(|n| defined.contains(n));
    }
    let mut kept = vec![false; items.len()];
    loop {
        let mut changed = false;
        for (k, it) in items.iter().enumerate().filter(|(k, _)| !kept[*k]).collect::<Vec<_>>() {
            let reached = match &it.needs {
                Some(needs) => needs.iter().all(|n| used.contains(n)) && (it.methods.is_empty() || it.methods.iter().any(|n| used.contains(n))),
                None => it.defines.iter().any(|n| used.contains(n)),
            };
            if reached {
                kept[k] = true;
                changed = true;
                used.extend(it.refs().filter(|n| defined.contains(n)));
                // One method of a trait keeps the trait, so its name counts as used too.
                used.extend(it.defines.iter());
            }
        }
        if !changed {
            break;
        }
    }
    let mut out = String::new();
    for (it, _) in items.iter().zip(&kept).filter(|(_, k)| **k) {
        out.push_str(it.text.trim());
        out.push('\n');
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Ident,
    Punct,
    /// Strings, chars, numbers and lifetimes: nothing in them can name an item.
    Other,
}

struct Tok<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
    end: usize,
}

/// Every identifier in a piece of Rust text.
pub fn idents(src: &str) -> HashSet<&str> {
    tokens(src).into_iter().filter(|t| t.kind == Kind::Ident).map(|t| t.text).collect()
}

fn tokens(src: &str) -> Vec<Tok<'_>> {
    let b = src.as_bytes();
    let is_id = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    let mut out = Vec::with_capacity(b.len() / 3);
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        let next = b.get(i + 1).copied().unwrap_or(0);
        let kind = if c.is_ascii_whitespace() {
            i += 1;
            continue;
        } else if c == b'/' && next == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'/' && next == b'*' {
            let mut depth = 0;
            loop {
                match (b.get(i), b.get(i + 1)) {
                    (Some(b'/'), Some(b'*')) => { depth += 1; i += 2 }
                    (Some(b'*'), Some(b'/')) => { depth -= 1; i += 2 }
                    (Some(_), _) => i += 1,
                    (None, _) => break,
                }
                if depth == 0 {
                    break;
                }
            }
            continue;
        } else if matches!(c, b'"' | b'b' | b'r') && let Some(end) = string_end(b, i) {
            i = end;
            Kind::Other
        } else if c == b'\'' {
            // `'a'` and `'\n'` are chars, `'a` is a lifetime.
            i += 1;
            if b.get(i) == Some(&b'\\') {
                i += 2;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                i += 1;
            } else {
                let w = src[i..].chars().next().map_or(1, char::len_utf8);
                if b.get(i + w) == Some(&b'\'') {
                    i += w + 1;
                } else {
                    while i < b.len() && is_id(b[i]) {
                        i += 1;
                    }
                }
            }
            Kind::Other
        } else if c.is_ascii_digit() {
            while i < b.len() && (is_id(b[i]) || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))) {
                i += 1;
            }
            Kind::Other
        } else if is_id(c) {
            while i < b.len() && is_id(b[i]) {
                i += 1;
            }
            Kind::Ident
        } else {
            i += 1;
            Kind::Punct
        };
        let end = i.min(b.len());
        out.push(Tok { kind, text: &src[start..end], start, end });
    }
    out
}

/// The end of the string literal that starts at `i`, if one does.
fn string_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if b[j] == b'b' {
        j += 1;
    }
    let raw = b.get(j) == Some(&b'r');
    if raw {
        j += 1;
    }
    let hashes = b[j.min(b.len())..].iter().take_while(|&&c| raw && c == b'#').count();
    j += hashes;
    if b.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < b.len() {
        match b[j] {
            b'\\' if !raw => j += 2,
            b'"' if b[j + 1..].iter().take_while(|&&c| c == b'#').take(hashes).count() == hashes => {
                return Some(j + 1 + hashes);
            }
            _ => j += 1,
        }
    }
    Some(b.len())
}

fn split_items<'t, 'a>(src: &'a str, toks: &'t [Tok<'a>]) -> Vec<Item<'t, 'a>> {
    let items = item_ends(toks);

    // A macro that writes `impl Trait for $t` is needed exactly when the trait is.
    let mut macro_needs: HashMap<&str, Vec<&str>> = HashMap::new();
    for &(a, z) in &items {
        let t = &toks[a..=z];
        if let Some(name) = macro_name(t) {
            let mut needs = Vec::new();
            for (k, x) in t.iter().enumerate() {
                if x.text == "impl" {
                    needs.extend(impl_header(&t[k..]));
                }
            }
            macro_needs.insert(name, needs);
        }
    }

    items
        .iter()
        .flat_map(|&(a, z)| {
            let whole = classify(src, &toks[a..=z], &macro_needs);
            match toks[a..z].windows(3).position(|w| w[0].text == "mod" && w[2].text == "{") {
                Some(k) if whole.defines.contains(&toks[a + k + 1].text) => module_parts(src, &toks[a..=z], k),
                _ => vec![whole],
            }
        })
        .collect()
}

/// `mod m {`, what is in it, and `}`. An `impl` without a trait and a `static` in it are items like those outside,
/// so a program gets only what it uses. The others belong to `m`.
fn module_parts<'t, 'a>(src: &'a str, t: &'t [Tok<'a>], at: usize) -> Vec<Item<'t, 'a>> {
    let (name, open, close) = (t[at + 1].text, at + 2, t.len() - 1);
    let inner = &t[open + 1..close];
    let part = |t: &'t [Tok<'a>]| {
        let it = classify(src, t, &HashMap::new());
        let own = !it.methods.is_empty() || t.iter().find(|x| x.kind == Kind::Ident).is_some_and(|x| x.text == "static");
        if own { it } else { Item { defines: vec![name], needs: None, methods: Vec::new(), ..it } }
    };
    let edge = |t: &[Tok<'a>]| Item {
        text: &src[t[0].start..t[t.len() - 1].end],
        defines: vec![name],
        needs: None,
        methods: Vec::new(),
        uses: &[],
    };
    let mut parts = vec![edge(&t[..=open])];
    parts.extend(item_ends(inner).into_iter().map(|(a, z)| part(&inner[a..=z])));
    parts.push(edge(&t[close..]));
    parts
}

/// The first and the last token of each item.
fn item_ends(toks: &[Tok<'_>]) -> Vec<(usize, usize)> {
    let mut items = Vec::new();
    let mut at = 0;
    while at < toks.len() {
        let mut depth = 0i32;
        let mut end = at;
        let mut in_attr = false;
        // An item ends at its `;` or at the `}` that closes its body; attributes belong to it.
        while end < toks.len() {
            let t = &toks[end];
            if t.kind == Kind::Punct {
                match t.text {
                    "#" if depth == 0 => in_attr = true,
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        depth -= 1;
                        if depth == 0 && t.text == "}" && toks.get(end + 1).map(|n| n.text) != Some(";") {
                            break;
                        }
                        if depth == 0 && t.text == "]" && in_attr {
                            in_attr = false;
                        }
                    }
                    ";" if depth == 0 => break,
                    _ => {}
                }
            }
            end += 1;
        }
        let end = end.min(toks.len() - 1);
        items.push((at, end));
        at = end + 1;
    }
    items
}

fn macro_name<'a>(t: &[Tok<'a>]) -> Option<&'a str> {
    let k = t.iter().position(|x| x.text == "macro_rules")?;
    (t.get(k + 1)?.text == "!").then(|| t[k + 2].text)
}

fn impl_header<'a>(t: &[Tok<'a>]) -> Vec<&'a str> {
    t.iter().take_while(|x| x.text != "{").filter(|x| x.kind == Kind::Ident).map(|x| x.text).collect()
}

fn classify<'t, 'a>(src: &'a str, t: &'t [Tok<'a>], macro_needs: &HashMap<&'a str, Vec<&'a str>>) -> Item<'t, 'a> {
    let text = &src[t[0].start..t[t.len() - 1].end];
    let mut defines = Vec::new();

    // The first keyword outside attributes and brackets says what the item is.
    let mut depth = 0;
    let mut head = 0;
    for (k, x) in t.iter().enumerate() {
        match x.text {
            "(" | "[" if x.kind == Kind::Punct => depth += 1,
            ")" | "]" if x.kind == Kind::Punct => depth -= 1,
            "#" => {}
            "pub" | "unsafe" | "extern" => {}
            _ if depth == 0 && x.kind == Kind::Ident => {
                head = k;
                break;
            }
            _ => {}
        }
    }
    let kw = t[head].text;
    let is_call = t.get(head + 1).is_some_and(|x| x.text == "!");
    let methods = Vec::new();
    if kw == "impl" {
        let needs = impl_header(&t[head..]);
        let methods = if needs.contains(&"for") { methods } else { names_inside(t) };
        return Item { text, defines, needs: Some(needs), methods, uses: t };
    }
    if kw == "macro_rules" {
        defines.push(t[head + 2].text);
    } else if let (true, Some(needs)) = (is_call, macro_needs.get(kw)) {
        // The types it is called with are needed too.
        return Item { text, defines, needs: Some([&needs[..], &impl_header(&t[head + 1..])].concat()), methods, uses: t };
    } else if kw == "const" && t[head + 1].text == "fn" {
        defines.push(t[head + 2].text);
    } else if is_call || kw == "trait" {
        // `thread_local! { static A .. }` defines its statics, a trait its methods as well.
        let inner = if is_call { "static" } else { "fn" };
        defines.extend(t.windows(2).filter(|w| w[0].text == inner).map(|w| w[1].text));
        if kw == "trait" {
            defines.push(t[head + 1].text);
        }
    } else {
        defines.push(t[head + 1].text);
    }
    Item { text, defines, needs: None, methods, uses: t }
}

/// The functions and constants right inside the braces of an `impl`.
fn names_inside<'a>(t: &[Tok<'a>]) -> Vec<&'a str> {
    let mut depth = 0;
    let mut names = Vec::new();
    for w in t.windows(2) {
        match w[0].text {
            "{" | "(" | "[" => depth += 1,
            "}" | ")" | "]" => depth -= 1,
            "fn" | "const" if depth == 1 && w[1].text != "fn" => names.push(w[1].text),
            _ => {}
        }
    }
    names
}

/// For a program that never runs under `--dst`: what only that needs is not kept.
pub fn without_dst(prelude: &str) -> String {
    answered(prelude, "__smp_dst_on()", false)
}

/// Of `.. if question { a } else { b } }` on one line only `.. a }` stays, or only `.. b }`.
pub fn answered(prelude: &str, question: &str, yes: bool) -> String {
    let ask = format!("if {} {{ ", question);
    let short = |l: &str| {
        let (head, rest) = l.split_once(&ask)?;
        let (a, b) = rest.split_once(" } else { ")?;
        let b = b.strip_suffix(" }")?;
        let ends = &b[b.trim_end_matches(" }").len()..];
        Some(if yes { format!("{}{}{}", head, a, ends) } else { format!("{}{}", head, b) })
    };
    let mut out = String::with_capacity(prelude.len());
    for l in prelude.lines() {
        match short(l) {
            Some(s) => out.push_str(&s),
            None => out.push_str(l),
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = r##"
#[derive(Clone)] pub struct V { x: f32 }
impl std::ops::Add for V { type Output = V; fn add(self, r: V) -> V { mk(self.x + r.x) } }
fn mk(x: f32) -> V { V { x } }
fn unused() -> &'static str { "mk } {" }
trait Show { fn show(&self) -> String; }
impl Show for f32 { fn show(&self) -> String { quote('"') } }
impl Show for V { fn show(&self) -> String { self.x.show() } }
fn quote(c: char) -> String { format!("{}{}", c, r#""}"#) }
macro_rules! ints { ($($t:ty)*) => { $(impl Num for $t { fn num(self) -> i64 { self as i64 } })* }; }
trait Num { fn num(self) -> i64; }
ints! { u8 u16 }
macro_rules! neg { ($v:ident $x:ident) => { impl std::ops::Neg for $v { type Output = $v; fn neg(self) -> $v { $v { $x: -self.$x } } } } }
neg!(V x);
static A: u8 = 1;
impl V { fn norm(self) -> f32 { root(self.x) } }
impl V { fn twice(self) -> V { fn part(x: f32) -> f32 { x } mk(part(self.x) * 2.0) } }
fn root(x: f32) -> f32 { x.sqrt() }
fn part_of(x: f32) -> f32 { let part = x; part }
fn wave(x: f32) -> f32 { if __smp_dst_on() { root(x) } else { x.sin() } }
#[cfg(a)] type W = u32;
#[cfg(not(a))] type W = u64;
#[allow(x)] mod inner {
    macro_rules! make { ($v:ident) => { #[derive(Clone)] pub struct $v; } }
    make!(M);
    impl M { pub fn first(self) -> u8 { LIST[0] } }
    static LIST: [u8; 1] = [1];
    impl M { pub fn second(self) -> u8 { help() } }
    fn help() -> u8 { 2 }
}
type M = inner::M;
"##;

    fn has(user: &str, want: &[&str], not: &[&str]) {
        let got = prelude_for(P, user);
        for w in want {
            assert!(got.contains(w), "`{}` should keep `{}`:\n{}", user, w, got);
        }
        for n in not {
            assert!(!got.contains(n), "`{}` should drop `{}`:\n{}", user, n, got);
        }
    }

    #[test]
    fn keeps_what_is_reached_and_nothing_else() {
        assert_eq!(prelude_for(P, "fn f() {}"), "");
        has("mk(1.0)", &["struct V", "Add for V", "fn mk", "neg!(V x)", "macro_rules! neg"], &["unused", "Show", "Num", "static A"]);
        has("quote('a')", &[], &["neg", "struct V"]);
        has("x.show()", &["trait Show", "Show for f32", "fn quote"], &["Show for V", "struct V"]);
        has("mk(1.0).show()", &["Show for V", "Show for f32", "struct V"], &["Num"]);
        has("3u8.num()", &["macro_rules! ints", "ints! { u8 u16 }", "trait Num"], &["Show"]);
        has("let a: W = 0;", &["cfg(a)", "cfg(not(a))"], &["static A"]);
        // Methods in an `impl` of their own come one by one. A name inside of one does not count.
        has("mk(1.0).norm()", &["fn norm", "fn root"], &["fn twice"]);
        has("mk(1.0).twice()", &["fn twice"], &["fn norm", "fn root"]);
        has("mk(part_of(1.0))", &["fn part_of"], &["fn twice"]);
        has("norm(1.0)", &[], &["fn norm"]);
        // The same in a module, where all else stays.
        has("fn f(m: M) {}", &["#[allow(x)] mod inner {", "make!(M);", "fn help", "type M"], &["fn first", "LIST", "fn second"]);
        has("fn f(m: M) { m.first() }", &["fn first", "static LIST"], &["fn second"]);
        has("first(1.0)", &[], &["inner"]);
        has("\"mk show A\" // mk\n /* A */ 'a'", &[], &["fn", "static"]);
    }

    #[test]
    fn only_a_test_needs_what_dst_takes() {
        assert!(prelude_for(P, "wave(1.0)").contains("fn root"));
        assert_eq!(prelude_for(&without_dst(P), "wave(1.0)"), "fn wave(x: f32) -> f32 { x.sin() }\n");
        let with = answered(P, "__smp_dst_on()", true);
        assert!(prelude_for(&with, "wave(1.0)").starts_with("fn root") && with.contains("fn wave(x: f32) -> f32 { root(x) }\n"));
        let inner = "impl V { fn f() { if q() { g(a) } else { h({ b }) } } }";
        assert_eq!(answered(inner, "q()", true), "impl V { fn f() { g(a) } }\n");
        assert_eq!(answered(inner, "q()", false), "impl V { fn f() { h({ b }) } }\n");
    }

    /// The files of a test are in memory: neither a program nor a test has the other half.
    #[test]
    fn a_test_never_touches_the_disk() {
        let user = "Fs.write_text(p, t); Fs.rename(p, q); Fs.list(p); Fs.delete(p); Io.read_line(); Io.print(p); Io.args()";
        let of = |test: bool| prelude_for(&answered(&without_dst(crate::runtime_prelude::CORE_RUNTIME_PRELUDE), "__smp_in_test()", test), user);
        let (test, program) = (of(true), of(false));
        for name in ["std::fs", "std::env", "stdin", "stdout", "std::path"] {
            assert!(!test.contains(name) && program.contains(name), "{}", name);
        }
        for name in ["SmpWorld", "__smp_mem", "dst_"] {
            assert!(test.contains(name) != program.contains(name) || name == "dst_", "{}", name);
        }
    }

    /// A window of a test is in memory, and a program without one gets nothing of it.
    #[test]
    fn a_test_opens_no_window() {
        use crate::runtime_screen::{screen_prelude, whole};
        let user = "fn main(s: Screen) { let mut w = s.open(t, 1, 2); w.next(); w.next_in(1); w.show(p, 1); w.clipboard(); w.set_clipboard(t); w.set_title(t) }";
        let of = |test: bool| prelude_for(&answered(&whole(), "__smp_in_test()", test), user);
        let (test, program) = (of(true), of(false));
        for name in ["mod __smp_sys", "CreateWindowExW", "XOpenDisplay", "NSWindow", "Condvar::wait_timeout"] {
            assert!(!test.contains(name), "{}", name);
        }
        for name in ["CreateWindowExW", "XOpenDisplay", "NSWindow", "fn open_window"] {
            assert!(program.contains(name), "{}", name);
        }
        assert!(test.contains("SmpScreenWorld") && !program.contains("SmpScreenWorld"));
        assert_eq!(screen_prelude("fn f(w: Windows) { \"Screen\" }"), "");
        assert!(screen_prelude("fn f(e: Event) {}").contains("struct KeyPress"));
    }

    /// The math on vectors is long: a program gets only the functions it calls.
    #[test]
    fn a_program_gets_no_math_it_does_not_use() {
        let whole = without_dst(crate::runtime_prelude::CORE_RUNTIME_PRELUDE);
        let of = |user: &str| prelude_for(&whole, user);
        let all = ["fn sin_cos", "fn exp", "fn exp2", "fn ln", "fn log2", "fn pow", "fn atan2", "fn asin", "fn gather", "fn flush", "fn pack"];
        let has = |text: &str, f: &str| text.contains(&format!("pub {}(", f)) || text.contains(&format!("pub {}<", f));
        for (user, wanted) in [
            ("F32x4::splat(x).add(y).sqrt()", &[][..]),
            ("F32x4::splat(x).exp()", &["fn exp"]),
            ("F32x4::splat(x).sin()", &["fn sin_cos"]),
            ("F64x2::splat(x).log2()", &["fn log2"]),
            ("F32x4::gather(xs, at).flush()", &["fn gather", "fn flush"]),
        ] {
            let text = of(user);
            let found: Vec<&str> = all.into_iter().filter(|f| has(&text, f)).collect();
            assert_eq!(found, wanted, "{}", user);
        }
        for name in ["__smp_poly", "PACK_STEPS", "fn bit_add", "fn to_u32(self) -> U32x4 {\n"] {
            assert!(!of("F32x4::splat(x).add(y)").contains(name), "{}", name);
        }
        assert!(!of("sin_f32(x) + sin_f64(y)").contains("F32x4"), "a scalar needs no vectors");
        for (user, inspects) in [("F32x4::splat(x)", false), ("__smp_inspect_check(x)", true)] {
            assert!(of(user).contains("SmpInspect for [T]") && of(user).contains("__smp_inspect_arrays!") == inspects, "{}", user);
        }
    }

    #[test]
    fn whole_prelude_splits_without_losing_text() {
        let src = crate::runtime_prelude::CORE_RUNTIME_PRELUDE;
        let toks = tokens(src);
        let items = split_items(src, &toks);
        assert!(items.len() > 200, "only {} items", items.len());
        let joined: usize = items.iter().map(|i| tokens(i.text).len()).sum();
        assert_eq!(joined, toks.len());
        assert!(items.iter().all(|i| i.needs.is_some() || !i.defines.is_empty()));
    }
}
