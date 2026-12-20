use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct SchrimpManifest {
    pub path: Option<PathBuf>,
    pub package_name: Option<String>,
    pub edition: Option<String>,
    pub allowed_caps: Option<Vec<String>>,
}

/// Walks upward from `source_file` looking for `Schrimp.toml` (up to 6 parent directories).
pub fn load_nearest_manifest(source_file: &str) -> SchrimpManifest {
    let abs = fs::canonicalize(source_file).unwrap_or_else(|_| PathBuf::from(source_file));
    let mut dir = abs.parent().map(Path::to_path_buf);
    for _ in 0..6 {
        let Some(d) = dir else { break };
        let candidate = d.join("Schrimp.toml");
        if candidate.is_file() {
            if let Ok(text) = fs::read_to_string(&candidate) {
                let mut m = parse_schrimp_toml(&text);
                m.path = Some(candidate);
                return m;
            }
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    SchrimpManifest::default()
}

pub fn parse_schrimp_toml(text: &str) -> SchrimpManifest {
    let mut m = SchrimpManifest::default();
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match (section.as_str(), key) {
                ("" | "package", "name") => {
                    m.package_name = Some(unquote(val));
                }
                ("" | "package", "edition") => {
                    m.edition = Some(unquote(val));
                }
                ("caps", "allow") => {
                    m.allowed_caps = Some(parse_str_list(val));
                }
                _ => {}
            }
        }
    }
    m
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        if t.len() >= 2 {
            return t[1..t.len() - 1].to_string();
        }
    }
    t.to_string()
}

fn parse_str_list(s: &str) -> Vec<String> {
    let t = s.trim();
    let inner = t
        .strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .unwrap_or(t);
    inner
        .split(',')
        .map(unquote)
        .filter(|item| !item.is_empty())
        .collect()
}
