//! The methods in `builtins.rs` as a list to read, for SPEC.md and skills/schrimp/SKILL.md, and as JSON.

use crate::builtins::{METHODS, Methods, OPEN_RECORD_METHODS, SOA_METHODS, VECTORS, row_name};
use crate::span::json_str;

fn groups() -> impl Iterator<Item = &'static Methods> {
    METHODS.iter().chain([&SOA_METHODS, &OPEN_RECORD_METHODS])
}

/// One line per type: the names with the same signature stand together before it.
pub fn method_list() -> String {
    let mut out = String::new();
    for m in groups().filter(|m| m.rows.len() + m.statics.len() > 0) {
        let vectors: Vec<&str> =
            VECTORS.iter().filter(|v| v.groups.iter().any(|g| m.on.split('[').next() == Some(g))).map(|v| v.name).collect();
        let on = match m.on {
            _ if !vectors.is_empty() => format!("`{}`", vectors.join(" ")),
            "*" => "every type but slices".to_string(),
            "sized" => "`int` and `float` but `usize` and `isize`".to_string(),
            "Self" => "a struct with `..rest`".to_string(),
            on => format!("`{}`", on),
        };
        let mut line = format!("- {}: {}", on, signatures(m.rows));
        if !m.statics.is_empty() {
            line.push_str(if m.rows.is_empty() { "" } else { "; " });
            line.push_str(&format!("functions {}", signatures(m.statics)));
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn signatures(rows: &[&'static str]) -> String {
    let mut by_signature: Vec<(String, Vec<&str>)> = Vec::new();
    for row in rows {
        let name = row_name(row);
        let signature = shorter(&row["fn ".len() + name.len()..]);
        match by_signature.iter_mut().find(|(s, _)| *s == signature) {
            Some((_, names)) => names.push(name),
            None => by_signature.push((signature, vec![name])),
        }
    }
    let shown: Vec<String> = by_signature.iter().map(|(s, names)| format!("`{}{}`", names.join(" "), s)).collect();
    shown.join(", ")
}

/// `shuffle` of sixteen lanes has seventeen parameters.
fn shorter(signature: &str) -> String {
    let parts: Vec<&str> = signature.split(", ").collect();
    match parts.as_slice() {
        [first, second, .., last] if parts.len() > 8 => format!("{}, {}, .., {}", first, second, last),
        _ => signature.to_string(),
    }
}

/// The rows as they are, for programs. `scripts/fuzz-check-rustc.mjs` calls each of them.
pub fn method_json() -> String {
    let list = |rows: &[&str]| rows.iter().map(|r| json_str(r)).collect::<Vec<_>>().join(",");
    let types: Vec<String> =
        groups().map(|m| format!("{{\"on\":{},\"rows\":[{}],\"statics\":[{}]}}", json_str(m.on), list(m.rows), list(m.statics))).collect();
    let vectors: Vec<String> = VECTORS
        .iter()
        .map(|v| format!("{{\"name\":{},\"lane\":{},\"mask\":{},\"groups\":[{}]}}", json_str(v.name), json_str(v.lane), json_str(v.mask), list(v.groups)))
        .collect();
    format!("{{\"types\":[{}],\"vectors\":[{}]}}", types.join(","), vectors.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of a document between the marks.
    fn in_document(file: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(file);
        let text = std::fs::read_to_string(path).expect("the document").replace("\r\n", "\n");
        let (_, rest) = text.split_once("<!-- methods: `smp query methods` -->\n").expect("the mark before the list");
        rest.split_once("<!-- end of methods -->").expect("the mark after the list").0.to_string()
    }

    #[test]
    fn the_documents_have_the_list() {
        let list = method_list();
        assert_eq!(in_document("SPEC.md"), list, "put the output of `smp query methods` between the marks in SPEC.md");
        // The skill has the lines for the types that every program uses, which come first.
        let start = in_document("skills/schrimp/SKILL.md");
        assert!(list.starts_with(&start), "put the start of `smp query methods` between the marks in SKILL.md:\n{}", list);
        assert!(start.lines().last().is_some_and(|l| l.starts_with("- `Result[T, E]`")), "the skill lists all up to `Result`");
    }
}
