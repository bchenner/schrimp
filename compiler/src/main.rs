#![allow(dead_code)]
mod ast;
mod check;
mod codegen_rust;
mod codegen_wgsl;
mod fmt;
mod lexer;
mod parser;
mod span;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::time::Instant;

use crate::check::{check_program, query_graph_json, query_layout_json};
use crate::codegen_rust::{EmitKind, emit_python_wrapper, emit_rust, emit_wasm_js_wrapper};
use crate::codegen_wgsl::emit_wgsl;
use crate::fmt::{FmtMode, estimate_bpe_tokens, format_program};
use crate::lexer::lex;
use crate::parser::Parser;
use crate::span::{Diagnostic, Severity, json_str};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return;
    }

    match args[0].as_str() {
        "version" | "--version" | "-V" => println!("kip 0.1.0 (.kp)"),
        "check" => cmd_check(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "query" => cmd_query(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "build" => cmd_build(&args[1..]),
        "run" => cmd_run(&args[1..]),
        other => {
            eprintln!("unknown command `{}` (run `kip --help`)", other);
            exit(2);
        }
    }
}

fn print_help() {
    println!(
        "kip 0.1.0 — Machine-compact programming language compiler (.kp)\n\n\
         USAGE:\n\
         \x20 kip check <file.kp> [--json]\n\
         \x20 kip fmt <file.kp> [--compact|--human] [-w]\n\
         \x20 kip query <layout|graph|tokens> <file.kp>\n\
         \x20 kip test <file.kp> [--json]\n\
         \x20 kip build <file.kp> --target=<native|cdylib|wasm|py|wgsl|rust> [-o <dir>] [--release]\n\
         \x20 kip run <file.kp> [--release]"
    );
}

fn read_source(file: &str) -> String {
    match fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to read `{}`: {}", file, e);
            exit(2);
        }
    }
}

fn parse_and_check(src: &str) -> (ast::Program, Vec<Diagnostic>) {
    let (tokens, mut diags) = lex(src);
    let mut parser = Parser::new(tokens);
    let prog = parser.parse_program();
    diags.extend(parser.diags);
    let sem_diags = check_program(&prog);
    diags.extend(sem_diags);
    (prog, diags)
}

fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn cmd_check(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: kip check <file.kp> [--json]");
        exit(2);
    });
    let json_mode = args.iter().any(|a| a == "--json");
    let t0 = Instant::now();
    let src = read_source(file);
    let (_prog, diags) = parse_and_check(&src);
    let elapsed_us = t0.elapsed().as_micros();
    let err_count = diags.iter().filter(|d| d.severity == Severity::Error).count();

    if json_mode {
        let diag_json: Vec<String> = diags.iter().map(|d| d.to_json(file, &src)).collect();
        println!(
            "{{\"ok\":{},\"file\":{},\"elapsed_us\":{},\"errors\":{},\"diagnostics\":[{}]}}",
            err_count == 0,
            json_str(file),
            elapsed_us,
            err_count,
            diag_json.join(",")
        );
    } else {
        for d in &diags {
            eprint!("{}", d.to_human(file, &src));
        }
        if err_count == 0 {
            println!("ok: {} ({:.2} ms)", file, (elapsed_us as f64) / 1000.0);
        }
    }
    if err_count > 0 {
        exit(1);
    }
}

fn cmd_fmt(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: kip fmt <file.kp> [--compact|--human] [-w]");
        exit(2);
    });
    let mode = if args.iter().any(|a| a == "--human") {
        FmtMode::Human
    } else {
        FmtMode::Compact
    };
    let write_in_place = args.iter().any(|a| a == "-w");
    let src = read_source(file);
    let (tokens, lex_diags) = lex(&src);
    let mut parser = Parser::new(tokens);
    let prog = parser.parse_program();
    if has_errors(&lex_diags) || has_errors(&parser.diags) {
        eprintln!("cannot format `{}` due to syntax errors", file);
        exit(1);
    }
    let formatted = format_program(&prog, mode);
    if write_in_place {
        fs::write(file, &formatted).unwrap_or_else(|e| {
            eprintln!("failed to write `{}`: {}", file, e);
            exit(1);
        });
    } else {
        print!("{}", formatted);
    }
}

fn cmd_query(args: &[String]) {
    if args.len() < 2 {
        eprintln!("usage: kip query <layout|graph|tokens> <file.kp>");
        exit(2);
    }
    let sub = args[0].as_str();
    let file = &args[1];
    let src = read_source(file);
    let (prog, diags) = parse_and_check(&src);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(file, &src));
        }
        exit(1);
    }
    match sub {
        "layout" => println!("{}", query_layout_json(&prog)),
        "graph" => println!("{}", query_graph_json(&prog)),
        "tokens" => {
            let compact = format_program(&prog, FmtMode::Compact);
            let human = format_program(&prog, FmtMode::Human);
            let raw_toks = estimate_bpe_tokens(&src);
            let human_toks = estimate_bpe_tokens(&human);
            let compact_toks = estimate_bpe_tokens(&compact);
            let pct_saved = if human_toks > 0 {
                (1.0 - (compact_toks as f64) / (human_toks as f64)) * 100.0
            } else {
                0.0
            };
            println!(
                "{{\"file\":{},\"raw_bytes\":{},\"human_bytes\":{},\"compact_bytes\":{},\"raw_tokens\":{},\"human_tokens\":{},\"compact_tokens\":{},\"wire_savings_pct\":{:.1}}}",
                json_str(file),
                src.len(),
                human.len(),
                compact.len(),
                raw_toks,
                human_toks,
                compact_toks,
                pct_saved
            );
        }
        other => {
            eprintln!("unknown query `{}` (expected layout|graph|tokens)", other);
            exit(2);
        }
    }
}

fn find_rustc() -> PathBuf {
    if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
        if cfg!(windows) {
            let gnu = Path::new(&home)
                .join(".rustup")
                .join("toolchains")
                .join("stable-x86_64-pc-windows-gnu")
                .join("bin")
                .join("rustc.exe");
            if gnu.exists() {
                return gnu;
            }
        }
        let candidate = Path::new(&home).join(".cargo").join("bin").join(if cfg!(windows) {
            "rustc.exe"
        } else {
            "rustc"
        });
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("rustc")
}

fn cmd_test(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: kip test <file.kp> [--json]");
        exit(2);
    });
    let src = read_source(file);
    let (prog, diags) = parse_and_check(&src);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(file, &src));
        }
        exit(1);
    }
    let rs = emit_rust(&prog, EmitKind::TestRunner, false);
    let tmp_dir = env::temp_dir().join("kip-test");
    let _ = fs::create_dir_all(&tmp_dir);
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mod");
    let rs_path = tmp_dir.join(format!("{}_test.rs", stem));
    let bin_path = tmp_dir.join(format!(
        "{}_test{}",
        stem,
        if cfg!(windows) { ".exe" } else { "" }
    ));
    fs::write(&rs_path, &rs).expect("write temp rust");

    let status = Command::new(find_rustc())
        .arg("--edition=2024")
        .arg("-O")
        .arg(&rs_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("invoke rustc");
    if !status.success() {
        eprintln!("rustc failed compiling generated test harness: {}", rs_path.display());
        exit(1);
    }

    let run_status = Command::new(&bin_path).status().expect("run tests");
    if !run_status.success() {
        exit(1);
    }
}

fn cmd_build(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: kip build <file.kp> --target=<native|cdylib|wasm|py|wgsl|rust> [-o <dir>] [--release]");
        exit(2);
    });
    let mut target = "native".to_string();
    let mut out_dir = PathBuf::from("out");
    let release = args.iter().any(|a| a == "--release");

    let mut idx = 0;
    while idx < args.len() {
        if let Some(t) = args[idx].strip_prefix("--target=") {
            target = t.to_string();
        } else if args[idx] == "--target" && idx + 1 < args.len() {
            target = args[idx + 1].clone();
            idx += 1;
        } else if args[idx] == "-o" && idx + 1 < args.len() {
            out_dir = PathBuf::from(&args[idx + 1]);
            idx += 1;
        }
        idx += 1;
    }

    let t0 = Instant::now();
    let src = read_source(file);
    let (prog, diags) = parse_and_check(&src);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(file, &src));
        }
        exit(1);
    }

    fs::create_dir_all(&out_dir).expect("create output dir");
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out");

    match target.as_str() {
        "rust" => {
            let rs = emit_rust(&prog, EmitKind::NativeExe, release);
            let p = out_dir.join(format!("{}.rs", stem));
            fs::write(&p, rs).expect("write rs");
            println!("{{\"ok\":true,\"target\":\"rust\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "wgsl" => {
            let wgsl = emit_wgsl(&prog);
            let p = out_dir.join(format!("{}.wgsl", stem));
            fs::write(&p, wgsl).expect("write wgsl");
            println!("{{\"ok\":true,\"target\":\"wgsl\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "native" => {
            let rs = emit_rust(&prog, EmitKind::NativeExe, release);
            let rs_p = out_dir.join(format!("{}.rs", stem));
            let bin_p = out_dir.join(format!("{}{}", stem, if cfg!(windows) { ".exe" } else { "" }));
            fs::write(&rs_p, rs).expect("write rs");
            let mut cmd = Command::new(find_rustc());
            cmd.arg("--edition=2024");
            if release {
                cmd.args(["-C", "opt-level=3", "-C", "lto=thin"]);
            }
            let st = cmd.arg(&rs_p).arg("-o").arg(&bin_p).status().expect("rustc");
            if !st.success() {
                exit(1);
            }
            println!("{{\"ok\":true,\"target\":\"native\",\"out\":{},\"ms\":{}}}", json_str(&bin_p.display().to_string()), t0.elapsed().as_millis());
        }
        "cdylib" | "py" => {
            let rs = emit_rust(&prog, EmitKind::Cdylib, release);
            let rs_p = out_dir.join(format!("{}_ffi.rs", stem));
            let ext = if cfg!(windows) { "dll" } else if cfg!(target_os = "macos") { "dylib" } else { "so" };
            let lib_name = format!("lib{}.{}", stem, ext);
            let lib_p = out_dir.join(&lib_name);
            fs::write(&rs_p, rs).expect("write rs");
            let mut cmd = Command::new(find_rustc());
            cmd.args(["--edition=2024", "--crate-type=cdylib"]);
            if release {
                cmd.args(["-C", "opt-level=3", "-C", "lto=thin"]);
            }
            let st = cmd.arg(&rs_p).arg("-o").arg(&lib_p).status().expect("rustc cdylib");
            if !st.success() {
                exit(1);
            }
            if target == "py" {
                let py_code = emit_python_wrapper(&prog, &lib_name);
                let py_p = out_dir.join(format!("{}.py", stem));
                fs::write(&py_p, py_code).expect("write py");
                println!(
                    "{{\"ok\":true,\"target\":\"py\",\"lib\":{},\"wrapper\":{},\"ms\":{}}}",
                    json_str(&lib_p.display().to_string()),
                    json_str(&py_p.display().to_string()),
                    t0.elapsed().as_millis()
                );
            } else {
                println!(
                    "{{\"ok\":true,\"target\":\"cdylib\",\"out\":{},\"ms\":{}}}",
                    json_str(&lib_p.display().to_string()),
                    t0.elapsed().as_millis()
                );
            }
        }
        "wasm" => {
            let rs = emit_rust(&prog, EmitKind::Wasm, release);
            let rs_p = out_dir.join(format!("{}_wasm.rs", stem));
            let wasm_name = format!("{}.wasm", stem);
            let wasm_p = out_dir.join(&wasm_name);
            fs::write(&rs_p, rs).expect("write rs");
            let mut cmd = Command::new(find_rustc());
            cmd.args([
                "--edition=2024",
                "--target=wasm32-unknown-unknown",
                "--crate-type=cdylib",
            ]);
            if release {
                cmd.args(["-C", "opt-level=3", "-C", "lto=thin", "-C", "strip=symbols"]);
            }
            let st = cmd.arg(&rs_p).arg("-o").arg(&wasm_p).status().expect("rustc wasm");
            if !st.success() {
                exit(1);
            }
            let js_code = emit_wasm_js_wrapper(&prog, &wasm_name);
            let js_p = out_dir.join(format!("{}.mjs", stem));
            fs::write(&js_p, js_code).expect("write mjs");
            let size = fs::metadata(&wasm_p).map(|m| m.len()).unwrap_or(0);
            println!(
                "{{\"ok\":true,\"target\":\"wasm\",\"wasm\":{},\"wrapper\":{},\"bytes\":{},\"ms\":{}}}",
                json_str(&wasm_p.display().to_string()),
                json_str(&js_p.display().to_string()),
                size,
                t0.elapsed().as_millis()
            );
        }
        other => {
            eprintln!("unknown target `{}`", other);
            exit(2);
        }
    }
}

fn cmd_run(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: kip run <file.kp> [--release]");
        exit(2);
    });
    let release = args.iter().any(|a| a == "--release");
    let tmp = env::temp_dir().join("kip-run");
    let mut build_args = vec![
        file.clone(),
        "--target=native".to_string(),
        "-o".to_string(),
        tmp.display().to_string(),
    ];
    if release {
        build_args.push("--release".to_string());
    }
    cmd_build(&build_args);
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out");
    let bin = tmp.join(format!("{}{}", stem, if cfg!(windows) { ".exe" } else { "" }));
    let st = Command::new(bin).status().expect("run binary");
    if !st.success() {
        exit(st.code().unwrap_or(1));
    }
}
