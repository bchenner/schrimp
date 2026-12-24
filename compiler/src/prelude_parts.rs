//! Cuts the runtime prelude down to the items a program reaches.
//!
//! The prelude is plain Rust text. It is split into top-level items, and an item is kept when a
//! name it defines is used by the user code or by another kept item. Names are compared as bare
//! identifiers, so a local variable called `copy` keeps the `copy` helper: that costs a few lines
//! and is never wrong. A missing item can only show up as a rustc error, not as other behaviour.

use std::collections::{HashMap, HashSet};

struct Item<'a> {
    text: &'a str,
    /// Using any of these keeps the item.
    defines: HashSet<&'a str>,
    /// An `impl` is kept once every one of these is kept: its trait and its type.
    needs: Option<HashSet<&'a str>>,
    refs: HashSet<&'a str>,
}

/// The items of `prelude` that `user` reaches, in their original order.
pub fn prelude_for(prelude: &str, user: &str) -> String {
    let items = split_items(prelude);
    let defined: HashSet<&str> = items.iter().flat_map(|i| i.defines.iter().copied()).collect();
    let mut used: HashSet<&str> = idents(user).into_iter().filter(|n| defined.contains(n)).collect();
    let mut kept = vec![false; items.len()];
    loop {
        let mut changed = false;
        for (k, it) in items.iter().enumerate() {
            let reached = match &it.needs {
                Some(needs) => needs.iter().filter(|n| defined.contains(*n)).all(|n| used.contains(n)),
                None => it.defines.iter().any(|n| used.contains(n)),
            };
            if !kept[k] && reached {
                kept[k] = true;
                changed = true;
                used.extend(it.refs.iter().filter(|n| defined.contains(*n)));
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
    let mut out = Vec::new();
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
        } else if let Some(end) = string_end(b, i) {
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

fn split_items(src: &str) -> Vec<Item<'_>> {
    let toks = tokens(src);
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

    // A macro that writes `impl Trait for $t` is needed exactly when the trait is.
    let mut macro_needs: HashMap<&str, HashSet<&str>> = HashMap::new();
    for &(a, z) in &items {
        let t = &toks[a..=z];
        if let Some(name) = macro_name(t) {
            let mut needs = HashSet::new();
            for (k, x) in t.iter().enumerate() {
                if x.text == "impl" {
                    needs.extend(impl_header(&t[k..]));
                }
            }
            macro_needs.insert(name, needs);
        }
    }

    items.iter().map(|&(a, z)| classify(src, &toks[a..=z], &macro_needs)).collect()
}

fn macro_name<'a>(t: &[Tok<'a>]) -> Option<&'a str> {
    let k = t.iter().position(|x| x.text == "macro_rules")?;
    (t.get(k + 1)?.text == "!").then(|| t[k + 2].text)
}

fn impl_header<'a>(t: &[Tok<'a>]) -> HashSet<&'a str> {
    t.iter().take_while(|x| x.text != "{").filter(|x| x.kind == Kind::Ident).map(|x| x.text).collect()
}

fn classify<'a>(src: &'a str, t: &[Tok<'a>], macro_needs: &HashMap<&'a str, HashSet<&'a str>>) -> Item<'a> {
    let text = &src[t[0].start..t[t.len() - 1].end];
    let refs: HashSet<&str> = t.iter().filter(|x| x.kind == Kind::Ident).map(|x| x.text).collect();
    let mut defines = HashSet::new();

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
    if kw == "impl" {
        return Item { text, defines, needs: Some(impl_header(&t[head..])), refs };
    }
    if kw == "macro_rules" {
        defines.insert(t[head + 2].text);
    } else if let (true, Some(needs)) = (is_call, macro_needs.get(kw)) {
        // The types it is called with are needed too.
        return Item { text, defines, needs: Some(needs | &impl_header(&t[head + 1..])), refs };
    } else if kw == "const" && t[head + 1].text == "fn" {
        defines.insert(t[head + 2].text);
    } else if is_call || kw == "trait" {
        // `thread_local! { static A .. }` defines its statics, a trait its methods as well.
        let inner = if is_call { "static" } else { "fn" };
        defines.extend(t.windows(2).filter(|w| w[0].text == inner).map(|w| w[1].text));
        if kw == "trait" {
            defines.insert(t[head + 1].text);
        }
    } else {
        defines.insert(t[head + 1].text);
    }
    Item { text, defines, needs: None, refs }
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
#[cfg(a)] type W = u32;
#[cfg(not(a))] type W = u64;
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
        has("\"mk show A\" // mk\n /* A */ 'a'", &[], &["fn", "static"]);
    }

    #[test]
    fn whole_prelude_splits_without_losing_text() {
        let src = crate::runtime_prelude::CORE_RUNTIME_PRELUDE;
        let items = split_items(src);
        assert!(items.len() > 200, "only {} items", items.len());
        let joined: usize = items.iter().map(|i| tokens(i.text).len()).sum();
        assert_eq!(joined, tokens(src).len());
        assert!(items.iter().all(|i| i.needs.is_some() || !i.defines.is_empty()));
    }
}
