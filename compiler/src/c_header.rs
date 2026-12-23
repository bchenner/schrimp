//! Pure-Rust Bundled C99/C11 Header Parser (`extern "c" "header.h"`) — Zig/Aro model,
//! zero `libclang` dependency (Track 14 §5).
//! Parses `#define` constants, `typedef`s, `struct`s (named, anonymous, opaque), `enum`s,
//! and `extern` prototypes with built-in `<stdint.h>`/`<stddef.h>`/`<stdbool.h>` knowledge.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::span::{Diagnostic, Span, json_str};

#[derive(Debug, Clone)]
pub struct CConst {
    pub name: String,
    pub value: i64,
}

#[derive(Debug, Clone)]
pub struct CField {
    pub name: String,
    pub ty: String,
    pub rust_ty: String,
}

#[derive(Debug, Clone)]
pub struct CStruct {
    pub name: String,
    pub is_opaque: bool,
    pub fields: Vec<CField>,
}

#[derive(Debug, Clone)]
pub struct CEnum {
    pub name: String,
    pub variants: Vec<(String, i64)>,
}

#[derive(Debug, Clone)]
pub struct CFunc {
    pub name: String,
    pub params: Vec<(String, String, String)>, // (name, schrimp_ty, rust_ty)
    pub ret_schrimp: String,
    pub ret_rust: String,
    pub is_variadic: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedCHeader {
    pub path: String,
    pub consts: Vec<CConst>,
    pub structs: Vec<CStruct>,
    pub enums: Vec<CEnum>,
    pub funcs: Vec<CFunc>,
    pub typedefs: BTreeMap<String, String>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse_c_header_file(path: &Path) -> Result<ParsedCHeader, String> {
    let mut visited = BTreeSet::new();
    let mut out = ParsedCHeader {
        path: path.display().to_string(),
        ..Default::default()
    };
    seed_std_typedefs(&mut out.typedefs);
    parse_c_header_recursive(path, &mut visited, &mut out)?;
    Ok(out)
}

fn seed_std_typedefs(td: &mut BTreeMap<String, String>) {
    for (k, v) in [
        ("int8_t", "i8"), ("uint8_t", "u8"),
        ("int16_t", "i16"), ("uint16_t", "u16"),
        ("int32_t", "i32"), ("uint32_t", "u32"),
        ("int64_t", "i64"), ("uint64_t", "u64"),
        ("size_t", "usize"), ("ssize_t", "isize"),
        ("ptrdiff_t", "isize"), ("intptr_t", "isize"), ("uintptr_t", "usize"),
        ("bool", "bool"), ("_Bool", "bool"),
    ] {
        td.insert(k.to_string(), v.to_string());
    }
}

fn parse_c_header_recursive(
    path: &Path,
    visited: &mut BTreeSet<String>,
    out: &mut ParsedCHeader,
) -> Result<(), String> {
    let key = path.display().to_string();
    if !visited.insert(key.clone()) {
        return Ok(());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("failed to read C header `{}`: {}", key, e))?;
    let unspliced = raw.replace("\\\r\n", "").replace("\\\n", "");
    let cleaned = strip_c_comments(&unspliced);

    let mut body_lines = Vec::new();
    let mut skip_cpp_block = 0usize;
    for (line_no, raw_line) in cleaned.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if line.starts_with("#pragma pack") {
                out.diagnostics.push(Diagnostic::error(
                    "FFI002",
                    format!("{}:{}: `#pragma pack` ABI packing is unsupported by safe C header import", key, line_no + 1),
                    Span::new(0, 0),
                    "use natural C alignment or write an explicit wrapper",
                ));
                continue;
            }
            if line.contains("__cplusplus") {
                if line.starts_with("#ifdef") || line.starts_with("#if ") {
                    skip_cpp_block += 1;
                }
                continue;
            }
            if line.starts_with("#endif") {
                skip_cpp_block = skip_cpp_block.saturating_sub(1);
                continue;
            }
            if let Some(rest) = line.strip_prefix("#include") {
                let inc = rest.trim();
                if inc.starts_with('"') && inc.ends_with('"') && inc.len() >= 2 {
                    let rel = &inc[1..inc.len() - 1];
                    if let Some(parent) = path.parent() {
                        let sub = parent.join(rel);
                        if sub.is_file() {
                            parse_c_header_recursive(&sub, visited, out)?;
                        }
                    }
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("#define") {
                parse_define(rest.trim(), out);
            }
            continue;
        }
        if skip_cpp_block > 0 {
            continue;
        }
        // Strip extern "C" { / } guards cleanly
        if line.starts_with("extern \"C\"") {
            continue;
        }
        body_lines.push(line);
    }

    let joined = body_lines.join("\n");
    parse_c_decls(&joined, out);
    Ok(())
}

fn strip_c_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn parse_define(rest: &str, out: &mut ParsedCHeader) {
    let mut chars = rest.chars().peekable();
    let mut name = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_alphanumeric() || c == '_' {
            name.push(c);
            chars.next();
        } else {
            break;
        }
    }
    if name.is_empty() {
        return;
    }
    // Function-like macro `#define FOO(x)` -> skip cleanly with FFI003 warning
    if chars.peek() == Some(&'(') {
        out.diagnostics.push(Diagnostic::warning(
            "FFI003",
            format!("skipped function-like C macro `{}(...)` during header import", name),
            Span::new(0, 0),
            "only constant `#define` expressions are imported as `const`",
        ));
        return;
    }
    let expr_str: String = chars.collect();
    let trimmed = expr_str.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(v) = eval_c_const_int(trimmed) {
        out.consts.push(CConst { name, value: v });
    }
}

fn eval_c_const_int(s: &str) -> Option<i64> {
    let t = s.trim().trim_start_matches('(').trim_end_matches(')').trim();
    if let Some((l, r)) = t.split_once("<<") {
        return Some(eval_c_const_int(l)?.wrapping_shl(eval_c_const_int(r)? as u32));
    }
    if let Some((l, r)) = t.split_once(">>") {
        return Some(eval_c_const_int(l)?.wrapping_shr(eval_c_const_int(r)? as u32));
    }
    if let Some((l, r)) = t.split_once('|') {
        return Some(eval_c_const_int(l)? | eval_c_const_int(r)?);
    }
    if let Some((l, r)) = t.split_once('+') {
        return Some(eval_c_const_int(l)?.wrapping_add(eval_c_const_int(r)?));
    }
    if let Some((l, r)) = t.split_once('*') {
        return Some(eval_c_const_int(l)?.wrapping_mul(eval_c_const_int(r)?));
    }
    let clean = t.trim_end_matches(|c: char| matches!(c, 'u' | 'U' | 'l' | 'L'));
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = clean.strip_prefix("0b").or_else(|| clean.strip_prefix("0B")) {
        i64::from_str_radix(bin, 2).ok()
    } else {
        clean.parse::<i64>().ok()
    }
}

fn split_top_level_decls(src: &str) -> Vec<String> {
    let mut decls = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for ch in src.chars() {
        if ch == '{' {
            depth += 1;
            cur.push(ch);
        } else if ch == '}' {
            depth = depth.saturating_sub(1);
            cur.push(ch);
        } else if ch == ';' && depth == 0 {
            let t = cur.trim().to_string();
            if !t.is_empty() {
                decls.push(t);
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    decls
}

fn parse_c_decls(src: &str, out: &mut ParsedCHeader) {
    for decl in split_top_level_decls(src) {
        let d = decl.trim();
        if d.starts_with("typedef enum") || d.starts_with("enum ") {
            parse_c_enum(d, out);
        } else if d.starts_with("typedef struct") || d.starts_with("struct ") {
            parse_c_struct(d, out);
        } else if let Some(rest) = d.strip_prefix("typedef ") {
            parse_simple_typedef(rest.trim(), out);
        } else if d.contains('(') && d.contains(')') {
            parse_c_func(d, out);
        }
    }
}

fn parse_c_enum(d: &str, out: &mut ParsedCHeader) {
    let Some(lb) = d.find('{') else { return };
    let Some(rb) = d.rfind('}') else { return };
    let after = d[rb + 1..].trim();
    let before = d[..lb].trim();
    let name = if !after.is_empty() {
        after.to_string()
    } else {
        before.split_whitespace().last().unwrap_or("AnonEnum").to_string()
    };
    let body = &d[lb + 1..rb];
    let mut next_val = 0i64;
    let mut variants = Vec::new();
    for item in body.split(',') {
        let it = item.trim();
        if it.is_empty() {
            continue;
        }
        if let Some((k, v)) = it.split_once('=') {
            let v = v.trim();
            let named = || {
                let earlier = variants.iter().rev().find(|(n, _): &&(String, i64)| n == v).map(|(_, x)| *x);
                earlier.or_else(|| out.consts.iter().rev().find(|c| c.name == v).map(|c| c.value))
            };
            let Some(val) = eval_c_const_int(v).or_else(named) else {
                out.diagnostics.push(Diagnostic::error(
                    "FFI002",
                    format!("the value `{}` of `{}` in C enum `{}` is not a constant this importer can compute", v, k.trim(), name),
                    Span::new(0, 0),
                    "write the number in the header, or declare the constant in the `.smp` file",
                ));
                return;
            };
            variants.push((k.trim().to_string(), val));
            next_val = val + 1;
        } else {
            variants.push((it.to_string(), next_val));
            next_val += 1;
        }
    }
    out.typedefs.insert(name.clone(), "i32".to_string());
    out.enums.push(CEnum { name, variants });
}

fn parse_c_struct(d: &str, out: &mut ParsedCHeader) {
    if let (Some(lb), Some(rb)) = (d.find('{'), d.rfind('}')) {
        let after = d[rb + 1..].trim();
        let before = d[..lb].trim();
        let name = if !after.is_empty() {
            after.to_string()
        } else {
            before.split_whitespace().last().unwrap_or("AnonStruct").to_string()
        };
        let body = &d[lb + 1..rb];
        let mut fields = Vec::new();
        for fdecl in body.split(';') {
            let f = fdecl.trim();
            if f.is_empty() {
                continue;
            }
            if f.contains(':') {
                out.diagnostics.push(Diagnostic::error(
                    "FFI002",
                    format!("C bitfield `{}` in struct `{}` is unsupported (ABI-dependent packing)", f, name),
                    Span::new(0, 0),
                    "replace bitfield with fixed-width integer + bitmask helpers",
                ));
                continue;
            }
            if let Some((fname, base_ty, ptrs)) = split_c_param(f) {
                let (sty, rty) = map_c_type(&base_ty, ptrs, &out.typedefs, &mut out.diagnostics);
                fields.push(CField { name: fname, ty: sty, rust_ty: rty });
            }
        }
        out.typedefs.insert(name.clone(), name.clone());
        out.structs.push(CStruct { name, is_opaque: false, fields });
    } else {
        // Opaque forward declaration: `typedef struct Foo Foo;`
        let toks: Vec<&str> = d.split_whitespace().collect();
        if let Some(&name) = toks.last() {
            out.typedefs.insert(name.to_string(), name.to_string());
            out.structs.push(CStruct {
                name: name.to_string(),
                is_opaque: true,
                fields: Vec::new(),
            });
        }
    }
}

fn parse_simple_typedef(rest: &str, out: &mut ParsedCHeader) {
    if let Some((alias, base_ty, ptrs)) = split_c_param(rest) {
        let (sty, _) = map_c_type(&base_ty, ptrs, &out.typedefs, &mut out.diagnostics);
        out.typedefs.insert(alias, sty);
    }
}

fn parse_c_func(d: &str, out: &mut ParsedCHeader) {
    let Some(lp) = d.find('(') else { return };
    let Some(rp) = d.rfind(')') else { return };
    let head = d[..lp]
        .trim()
        .trim_start_matches("extern")
        .trim()
        .trim_start_matches("static")
        .trim()
        .trim_start_matches("inline")
        .trim();
    let Some((fname, ret_base, ret_ptrs)) = split_c_param(head) else { return };
    let (ret_schrimp, ret_rust) = map_c_type(&ret_base, ret_ptrs, &out.typedefs, &mut out.diagnostics);

    let params_raw = d[lp + 1..rp].trim();
    let mut params = Vec::new();
    let mut is_variadic = false;
    if !params_raw.is_empty() && params_raw != "void" {
        for (idx, p) in params_raw.split(',').enumerate() {
            let pt = p.trim();
            if pt == "..." {
                is_variadic = true;
                continue;
            }
            if let Some((pname, pbase, pptrs)) = split_c_param(pt) {
                let (sty, rty) = map_c_type(&pbase, pptrs, &out.typedefs, &mut out.diagnostics);
                let final_name = if pname.is_empty() { format!("arg{}", idx) } else { pname };
                params.push((final_name, sty, rty));
            }
        }
    }

    out.funcs.push(CFunc {
        name: fname,
        params,
        ret_schrimp,
        ret_rust,
        is_variadic,
    });
}

fn split_c_param(s: &str) -> Option<(String, String, usize)> {
    let clean = s.replace('*', " * ");
    let toks: Vec<&str> = clean.split_whitespace().collect();
    if toks.is_empty() {
        return None;
    }
    let last = *toks.last()?;
    let (name, base_toks) = if last == "*" {
        (String::new(), &toks[..])
    } else {
        // Strip array suffix `[16]`
        let nm = last.split('[').next().unwrap_or(last).to_string();
        (nm, &toks[..toks.len() - 1])
    };
    let ptrs = base_toks.iter().filter(|&&t| t == "*").count();
    let base: Vec<&str> = base_toks
        .iter()
        .copied()
        .filter(|&t| !matches!(t, "*" | "const" | "volatile" | "restrict" | "struct" | "enum"))
        .collect();
    Some((name, base.join(" "), ptrs))
}

fn map_c_type(
    base: &str,
    ptrs: usize,
    typedefs: &BTreeMap<String, String>,
    diags: &mut Vec<Diagnostic>,
) -> (String, String) {
    let is_const_like = base.trim().is_empty();
    let b = base.trim();
    if b == "long" || b == "unsigned long" {
        diags.push(Diagnostic::warning(
            "FFI001",
            format!("C type `{}` varies between Windows LLP64 (32-bit) and Unix LP64 (64-bit); mapped to `std::ffi::c_long`", b),
            Span::new(0, 0),
            "prefer `<stdint.h>` fixed-width types (`int32_t` / `int64_t`) in C headers",
        ));
    }
    let (elem_s, elem_r) = match b {
        "void" if ptrs == 0 => ("void".to_string(), "()".to_string()),
        "void" => ("RawMutPtr".to_string(), "std::ffi::c_void".to_string()),
        "char" => ("i8".to_string(), "std::ffi::c_char".to_string()),
        "unsigned char" => ("u8".to_string(), "u8".to_string()),
        "short" => ("i16".to_string(), "i16".to_string()),
        "unsigned short" => ("u16".to_string(), "u16".to_string()),
        "int" => ("i32".to_string(), "std::ffi::c_int".to_string()),
        "unsigned" | "unsigned int" => ("u32".to_string(), "std::ffi::c_uint".to_string()),
        "long" => ("c_long".to_string(), "std::ffi::c_long".to_string()),
        "unsigned long" => ("c_ulong".to_string(), "std::ffi::c_ulong".to_string()),
        "long long" => ("i64".to_string(), "i64".to_string()),
        "unsigned long long" => ("u64".to_string(), "u64".to_string()),
        "float" => ("f32".to_string(), "f32".to_string()),
        "double" => ("f64".to_string(), "f64".to_string()),
        other if is_const_like => ("i32".to_string(), other.to_string()),
        other => {
            if let Some(mapped) = typedefs.get(other) {
                (mapped.clone(), mapped.clone())
            } else {
                (other.to_string(), other.to_string())
            }
        }
    };

    if ptrs > 0 {
        let s = if elem_s == "RawMutPtr" {
            "RawMutPtr".to_string()
        } else {
            format!("CMutPtr[{}]", elem_s)
        };
        let r = format!("{} {}", "*mut ".repeat(ptrs).trim(), elem_r);
        (s, r)
    } else {
        (elem_s, elem_r)
    }
}

/// Emits Schrimp `.smp` bindings preview + structured JSON summary for `schrimp import-c <header.h>`.
pub fn emit_schrimp_bindings_from_c(hdr: &ParsedCHeader) -> String {
    let mut out = String::new();
    out.push_str(&format!("// Auto-imported by Schrimp pure-Rust C header parser from {}\n", hdr.path));
    for c in &hdr.consts {
        out.push_str(&format!("pub const {}: i64 = {};\n", c.name, c.value));
    }
    for e in &hdr.enums {
        out.push_str(&format!("// C enum {}\n", e.name));
        for (vname, v) in &e.variants {
            out.push_str(&format!("pub const {}: i32 = {};\n", vname, v));
        }
    }
    for s in &hdr.structs {
        if s.is_opaque {
            out.push_str(&format!("declare pub struct {}; // opaque C handle\n", s.name));
        } else {
            out.push_str(&format!("pub struct {} {{\n", s.name));
            for f in &s.fields {
                out.push_str(&format!("    {}: {},\n", f.name, f.ty));
            }
            out.push_str("}\n");
        }
    }
    for f in &hdr.funcs {
        let ps: Vec<String> = f.params.iter().map(|(n, ty, _)| format!("{}: {}", n, ty)).collect();
        let ret = if f.ret_schrimp == "void" {
            String::new()
        } else {
            format!(" {}", f.ret_schrimp)
        };
        out.push_str(&format!("declare pub fn {}({}){};\n", f.name, ps.join(", "), ret));
    }
    out
}

pub fn emit_rust_extern_c_block(hdr: &ParsedCHeader) -> String {
    let mut out = String::new();
    for c in &hdr.consts {
        out.push_str(&format!("pub const {}: i64 = {};\n", c.name, c.value));
    }
    for s in &hdr.structs {
        if s.is_opaque {
            out.push_str(&format!("#[repr(C)] pub struct {} {{ _opaque: [u8; 0] }}\n", s.name));
        } else {
            out.push_str(&format!("#[repr(C)] #[derive(Clone, Copy, Debug)] pub struct {} {{\n", s.name));
            for f in &s.fields {
                out.push_str(&format!("    pub {}: {},\n", f.name, f.rust_ty));
            }
            out.push_str("}\n");
        }
    }
    if !hdr.funcs.is_empty() {
        out.push_str("unsafe extern \"C\" {\n");
        for f in &hdr.funcs {
            let mut ps: Vec<String> = f.params.iter().map(|(n, _, rty)| format!("{}: {}", n, rty)).collect();
            if f.is_variadic {
                ps.push("...".to_string());
            }
            let ret = if f.ret_rust == "()" {
                String::new()
            } else {
                format!(" -> {}", f.ret_rust)
            };
            out.push_str(&format!("    pub fn {}({}){};\n", f.name, ps.join(", "), ret));
        }
        out.push_str("}\n");
    }
    out
}

pub fn format_c_header_json(hdr: &ParsedCHeader) -> String {
    let diags: Vec<String> = hdr
        .diagnostics
        .iter()
        .map(|d| format!("{{\"code\":{},\"message\":{}}}", json_str(&d.code), json_str(&d.message)))
        .collect();
    format!(
        "{{\"ok\":{},\"header\":{},\"consts\":{},\"structs\":{},\"enums\":{},\"funcs\":{},\"diagnostics\":[{}]}}",
        !hdr.diagnostics.iter().any(|d| d.severity == crate::span::Severity::Error),
        json_str(&hdr.path),
        hdr.consts.len(),
        hdr.structs.len(),
        hdr.enums.len(),
        hdr.funcs.len(),
        diags.join(",")
    )
}
