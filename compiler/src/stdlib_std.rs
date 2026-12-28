//! Standard library modules and assets compiled into the Schrimp binary from `stdlib/std/`.
//!
//! `use std::png::{png_from_rgb};` resolves to `"std/png.smp"` without touching the disk.
//! Modules inside `stdlib/std/` may import each other and embed files next to them via `embed_bytes` / `embed_text`.

include!(concat!(env!("OUT_DIR"), "/stdlib_std.rs"));

/// Locates a compiled-in `std::` module by its `use` path segments (e.g. `["std", "png"]`).
/// Returns `(display_path, source_text)` such as `("std/png.smp", ...)`.
pub fn locate_std_module(path_segs: &[String]) -> Option<(&'static str, &'static str)> {
    if path_segs.len() < 2 || path_segs[0] != "std" {
        return None;
    }
    let joined = path_segs.join("/");
    let candidates = [format!("{}.smp", joined), format!("{}/mod.smp", joined)];
    for cand in &candidates {
        if let Some((path, text)) = STD_MODULES.iter().find(|(p, _)| *p == cand.as_str()) {
            return Some((*path, *text));
        }
    }
    None
}

/// Lists all built-in `std::` module names (e.g. `["std::png"]`), sorted deterministically.
pub fn list_std_modules() -> Vec<String> {
    let mut mods: Vec<String> = STD_MODULES
        .iter()
        .filter_map(|(p, _)| {
            let stripped = p.strip_suffix("/mod.smp").or_else(|| p.strip_suffix(".smp"))?;
            Some(stripped.replace('/', "::"))
        })
        .collect();
    mods.sort();
    mods.dedup();
    mods
}

/// Looks up a compiled-in asset relative to a compiled-in `std` module path (e.g. `std_file = "std/ui.smp"`, `rel = "fonts/ui.ttf"`).
/// Caller must already have rejected absolute paths, `..`, backslashes, and empty paths.
pub fn lookup_std_asset(std_file: &str, rel_path: &str) -> Option<(&'static str, &'static [u8])> {
    let folder = std_file.rsplit_once('/').map_or("std", |(dir, _)| dir);
    let mut parts: Vec<&str> = folder.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel_path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg);
    }
    let full = parts.join("/");
    STD_ASSETS.iter().find(|(p, _)| *p == full.as_str()).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_builtin_std_png() {
        let segs = vec!["std".to_string(), "png".to_string()];
        let (path, src) = locate_std_module(&segs).expect("std::png compiled in");
        assert_eq!(path, "std/png.smp");
        assert!(src.contains("pub fn png_from_rgb"));
        assert!(src.contains("pub fn png_size"));
        assert!(list_std_modules().contains(&"std::png".to_string()));
    }

    #[test]
    fn lookup_std_asset_resolves_relative_file() {
        let (path, bytes) = lookup_std_asset("std/png.smp", "png.smp").expect("asset exists");
        assert_eq!(path, "std/png.smp");
        assert!(bytes.starts_with(b"mod png;"));
        assert!(lookup_std_asset("std/png.smp", "./png.smp").is_some());
        assert!(lookup_std_asset("std/png.smp", "missing.bin").is_none());
    }
}
