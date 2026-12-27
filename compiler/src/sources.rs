//! The files a program is made of, and what each of them calls the items of the others.
//!
//! The files lie one after the other, the file to build first. So a span says by itself which file it is in,
//! and no two places of a program have the same span: the proofs and plans that are kept by span rely on it.
//!
//! In the merged program an item of an imported file has a longer name (`mix__shared`), so nothing can take
//! it for the `mix` of another file. What a person reads shows the name in the source.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::span::Span;

#[derive(Debug, Clone)]
pub struct EmbeddedFile {
    /// Relative display path with `/` separators (e.g. `fonts/ui.ttf`, `std/ui/font.ttf`).
    pub path: String,
    /// Absolute canonical path on disk, or `None` for compiled-in `std` assets.
    pub disk_path: Option<PathBuf>,
    /// `true` for `embed_text` (validated UTF-8), `false` for `embed_bytes`.
    pub is_text: bool,
    /// Raw file bytes, shared via `Arc` so cloning `Program` or `Sources` is O(1).
    pub bytes: Arc<[u8]>,
    /// FIPS 180-4 SHA-256 hex digest of `bytes`.
    pub sha256: String,
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub files: Vec<SourceFile>,
    /// Names that items of two files have.
    pub twice: HashSet<String>,
    /// Deduplicated files embedded via `embed_bytes` / `embed_text`.
    pub embed_files: Vec<EmbeddedFile>,
    /// Maps an `embed_bytes` / `embed_text` call expression span `(start, end)` to its index in `embed_files`.
    pub embed_sites: HashMap<(usize, usize), usize>,
}

#[derive(Debug, Clone, Default)]
pub struct SourceFile {
    /// As messages show it.
    pub path: String,
    /// `lib::maths`
    pub module: String,
    pub text: String,
    pub start: usize,
    /// What the merged program puts behind the names of this file, or nothing.
    pub suffix: String,
    /// The names of items in this file that the merged program has under another one.
    pub names: HashMap<String, String>,
    /// The items of this file, and whether they are `pub`.
    pub items: HashMap<String, bool>,
    /// The files it imports from.
    pub uses: Vec<usize>,
    /// `true` when loaded from the compiler's compiled-in `std::` library.
    pub is_std: bool,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl Sources {
    fn index(&self, span: Span) -> usize {
        self.files.partition_point(|f| f.start <= span.start).saturating_sub(1)
    }

    /// The file a span is in, and the span in that file.
    pub fn local(&self, span: Span) -> (&SourceFile, Span) {
        static NONE: std::sync::OnceLock<SourceFile> = std::sync::OnceLock::new();
        let file = self.files.get(self.index(span)).unwrap_or_else(|| NONE.get_or_init(SourceFile::default));
        (file, Span::new(span.start - file.start, span.end.max(file.start) - file.start))
    }

    /// Whether the span is in the file to build.
    pub fn in_entry(&self, span: Span) -> bool {
        self.index(span) == 0
    }

    /// Returns `(embed_index, &EmbeddedFile)` when `span` is a resolved `embed_bytes` / `embed_text` call.
    pub fn embed_at(&self, span: Span) -> Option<(usize, &EmbeddedFile)> {
        let &idx = self.embed_sites.get(&(span.start, span.end))?;
        Some((idx, self.embed_files.get(idx)?))
    }

    /// `text` with the names of the source. An item whose name another file has as well is `shared::mix`.
    pub fn show<'t>(&self, text: &'t str) -> Cow<'t, str> {
        self.files.iter().fold(Cow::Borrowed(text), |t, f| self.without_suffix(t, f, true))
    }

    /// `text` with the names of the source and nothing else, for code.
    pub fn plain<'t>(&self, text: &'t str) -> Cow<'t, str> {
        self.files.iter().fold(Cow::Borrowed(text), |t, f| self.without_suffix(t, f, false))
    }

    fn without_suffix<'t>(&self, text: Cow<'t, str>, file: &SourceFile, tell_apart: bool) -> Cow<'t, str> {
        if file.suffix.is_empty() || !text.contains(&file.suffix) {
            return text;
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = &*text;
        while let Some(at) = rest.find(&file.suffix) {
            let start = at - rest[..at].bytes().rev().take_while(|b| is_word(char::from(*b))).count();
            let (name, after) = (&rest[start..at], &rest[at + file.suffix.len()..]);
            out.push_str(&rest[..start]);
            if after.starts_with(is_word) {
                out.push_str(&rest[start..at + file.suffix.len()]);
            } else {
                if tell_apart && self.twice.contains(name) {
                    out.push_str(&file.module);
                    out.push_str("::");
                }
                out.push_str(name);
            }
            rest = after;
        }
        out.push_str(rest);
        Cow::Owned(out)
    }

    /// What the file with `at` calls the item or local `name` of the merged program; `None` if it cannot see it.
    pub fn seen_from<'n>(&'n self, at: Span, name: &'n str) -> Option<&'n str> {
        let i = self.index(at);
        let Some(file) = self.files.get(i) else { return Some(name) };
        if let Some((user, _)) = file.names.iter().find(|(_, merged)| *merged == name) {
            return Some(user);
        }
        let of_other = self.files.iter().any(|f| !f.suffix.is_empty() && name.ends_with(&f.suffix)) || (i > 0 && self.files[0].items.contains_key(name));
        (!of_other).then_some(name)
    }

    /// The item `name` of the file to build, as the merged program calls it.
    pub fn entry_name<'n>(&'n self, name: &'n str) -> &'n str {
        self.files.first().and_then(|f| f.names.get(name)).map_or(name, |n| n)
    }

    /// `code` as the file with `at` has to write it; `None` if it cannot see one of the names.
    pub fn code_for(&self, at: Span, code: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = code;
        while !rest.is_empty() {
            let word = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            out.push_str(self.seen_from(at, &rest[..word])?);
            let next = rest[word..].find(is_word).map_or(rest.len(), |n| word + n);
            out.push_str(&rest[word..next]);
            rest = &rest[next..];
        }
        Some(out)
    }

    /// How the file with `at` can get `name`, which it uses but does not have.
    pub fn how_to_import(&self, at: Span, name: &str) -> Option<String> {
        let (file, _) = self.local(at);
        let has = |f: &&SourceFile| f.items.contains_key(name);
        let from = file.uses.iter().map(|i| &self.files[*i]).find(has)?;
        Some(match from.items[name] {
            true => format!("`{}` has it: write `use {}::{{{}}};`", from.path, from.module, name),
            false => format!("`{}` has it, but not as `pub`", from.path),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(module: &str, text: &str, start: usize, suffix: &str) -> SourceFile {
        SourceFile { path: format!("{}.smp", module), module: module.to_string(), text: text.to_string(), start, suffix: suffix.to_string(), ..SourceFile::default() }
    }

    #[test]
    fn spans_and_names_of_two_files() {
        let files = vec![file("main", "abc", 0, ""), file("shared", "defg", 4, "__shared")];
        let s = Sources { files, twice: HashSet::from(["mix".to_string()]), ..Sources::default() };
        assert_eq!(s.local(Span::new(3, 3)).0.path, "main.smp");
        let (f, at) = s.local(Span::new(5, 8));
        assert_eq!((f.path.as_str(), at), ("shared.smp", Span::new(1, 4)));
        assert_eq!(s.show("a `mix__shared` of []Rng__shared, mix, é__shared2"), "a `shared::mix` of []Rng, mix, é__shared2");
        assert_eq!(s.plain("mix__shared(Soa_Rng__shared)"), "mix(Soa_Rng)");
        assert!(matches!(s.show("mix"), Cow::Borrowed(_)));
    }
}
