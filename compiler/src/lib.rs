#![allow(dead_code)]
mod ast;
mod check;
mod codegen_rust;
mod codegen_wgsl;
mod codegen_wit;
mod fmt;
mod lexer;
mod manifest;
mod parser;
mod resolver;
mod span;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::time::Instant;

use crate::check::{check_program_with_manifest, query_graph_json, query_layout_json};
use crate::codegen_rust::{EmitKind, emit_python_wrapper, emit_rust, emit_wasm_js_wrapper};
use crate::codegen_wgsl::{emit_wgsl, emit_wgsl_per_kernel};
use crate::codegen_wit::emit_wit;
use crate::fmt::{FmtMode, estimate_bpe_tokens, format_program};
use crate::lexer::lex;
use crate::manifest::{SchrimpManifest, load_nearest_manifest};
use crate::parser::Parser;
use crate::resolver::resolve_program;
use crate::span::{Applicability, Diagnostic, Severity, TextEdit, json_str};

pub fn run_cli() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return;
    }

    match args[0].as_str() {
        "version" | "--version" | "-V" => println!("schrimp 0.4.0 (.smp)"),
        "check" => cmd_check(&args[1..]),
        "fix" => cmd_fix(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "query" => cmd_query(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "build" => cmd_build(&args[1..]),
        "run" => cmd_run(&args[1..]),
        other => {
            eprintln!("unknown command `{}` (run `schrimp --help`)", other);
            exit(2);
        }
    }
}

fn print_help() {
    println!(
        "schrimp 0.4.0 — Machine-compact programming language compiler (.smp) [alias: smp]\n\n\
         USAGE:\n\
         \x20 schrimp check <file.smp> [--json]\n\
         \x20 schrimp fix <file.smp> [--apply-safe] [--json]\n\
         \x20 schrimp fmt <file.smp> [--compact|--human] [-w]\n\
         \x20 schrimp query <layout|graph|tokens> <file.smp>\n\
         \x20 schrimp test <file.smp> [--json] [--gpu] [--dst] [--seed=N]\n\
         \x20 schrimp build <file.smp> --target=<native|cdylib|wasm|py|wgsl|wit|rust> [-o <dir>] [--release] [--native-cpu]\n\
         \x20 schrimp run <file.smp> [--release]"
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

fn parse_and_check(file: &str, src: &str, manifest: &SchrimpManifest) -> (ast::Program, Vec<Diagnostic>) {
    let (tokens, mut diags) = lex(src);
    let mut parser = Parser::new(tokens);
    let raw_prog = parser.parse_program();
    diags.extend(parser.diags);
    let (prog, res_diags) = resolve_program(file, raw_prog);
    diags.extend(res_diags);
    let sem_diags = check_program_with_manifest(&prog, manifest);
    diags.extend(sem_diags);
    (prog, diags)
}

fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn cmd_check(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp check <file.smp> [--json]");
        exit(2);
    });
    let json_mode = args.iter().any(|a| a == "--json");
    let t0 = Instant::now();
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (_prog, diags) = parse_and_check(file, &src, &manifest);
    let elapsed_us = t0.elapsed().as_micros();
    let err_count = diags.iter().filter(|d| d.severity == Severity::Error).count();

    if json_mode {
        let diag_json: Vec<String> = diags.iter().map(|d| d.to_json(file, &src)).collect();
        let edition_json = manifest
            .edition
            .as_deref()
            .map(json_str)
            .unwrap_or_else(|| "null".to_string());
        println!(
            "{{\"ok\":{},\"file\":{},\"edition\":{},\"elapsed_us\":{},\"errors\":{},\"diagnostics\":[{}]}}",
            err_count == 0,
            json_str(file),
            edition_json,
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

fn cmd_fix(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp fix <file.smp> [--apply-safe] [--json]");
        exit(2);
    });
    let apply_safe = args.iter().any(|a| a == "--apply-safe");
    let json_mode = args.iter().any(|a| a == "--json");

    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (_prog, diags) = parse_and_check(file, &src, &manifest);

    // Collect MachineApplicable edits deterministically and resolve overlaps cleanly
    let mut candidate_edits: Vec<(String, TextEdit)> = Vec::new();
    for d in &diags {
        for sug in &d.suggestions {
            if sug.applicability == Applicability::MachineApplicable {
                for ed in &sug.edits {
                    candidate_edits.push((d.code.clone(), ed.clone()));
                }
            }
        }
    }
    candidate_edits.sort_by_key(|(_, e)| (e.span.start, e.span.end));

    let mut chosen: Vec<(String, TextEdit)> = Vec::new();
    let mut skipped = 0usize;
    let mut last_end = 0usize;
    for (code, ed) in candidate_edits {
        if ed.span.start > src.len() || ed.span.end > src.len() || ed.span.start > ed.span.end {
            skipped += 1;
            continue;
        }
        if !chosen.is_empty() && ed.span.start < last_end {
            // Skip overlapping or duplicate insertion at same position
            if chosen.last().is_some_and(|(_, prev)| prev.span == ed.span && prev.replacement == ed.replacement) {
                continue;
            }
            skipped += 1;
            continue;
        }
        if chosen.last().is_some_and(|(_, prev)| prev.span == ed.span && prev.replacement == ed.replacement) {
            continue;
        }
        last_end = ed.span.end;
        chosen.push((code, ed));
    }

    let mut updated = src.clone();
    if apply_safe && !chosen.is_empty() {
        for (_, ed) in chosen.iter().rev() {
            updated.replace_range(ed.span.start..ed.span.end, &ed.replacement);
        }
        fs::write(file, &updated).unwrap_or_else(|e| {
            eprintln!("failed to write `{}`: {}", file, e);
            exit(1);
        });
    }

    let (_prog2, remaining_diags) = parse_and_check(file, &updated, &manifest);
    let remaining_errors = remaining_diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();

    if json_mode {
        let edits_json: Vec<String> = chosen
            .iter()
            .map(|(code, e)| {
                format!(
                    "{{\"code\":{},\"byte_start\":{},\"byte_end\":{},\"replacement\":{}}}",
                    json_str(code),
                    e.span.start,
                    e.span.end,
                    json_str(&e.replacement)
                )
            })
            .collect();
        println!(
            "{{\"ok\":{},\"file\":{},\"applied\":{},\"applied_count\":{},\"skipped\":{},\"remaining_errors\":{},\"edits\":[{}]}}",
            remaining_errors == 0,
            json_str(file),
            apply_safe,
            chosen.len(),
            skipped,
            remaining_errors,
            edits_json.join(",")
        );
    } else if apply_safe {
        println!(
            "schrimp fix: applied {} safe edit(s) to {} (remaining errors: {})",
            chosen.len(),
            file,
            remaining_errors
        );
    } else {
        println!(
            "schrimp fix (dry-run): {} safe edit(s) available in {} (pass --apply-safe to apply)",
            chosen.len(),
            file
        );
    }
}

fn cmd_fmt(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp fmt <file.smp> [--compact|--human] [-w]");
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
        eprintln!("usage: schrimp query <layout|graph|tokens> <file.smp>");
        exit(2);
    }
    let sub = args[0].as_str();
    let file = &args[1];
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (prog, diags) = parse_and_check(file, &src, &manifest);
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

fn find_schrimp_gpu() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "schrimp-gpu.exe" } else { "schrimp-gpu" };
    if let Ok(curr) = env::current_exe() {
        if let Some(dir) = curr.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            if let Some(root) = dir.parent().and_then(|p| p.parent()) {
                let runner = root
                    .join("gpu-runner")
                    .join("target")
                    .join("release")
                    .join(exe_name);
                if runner.is_file() {
                    return Some(runner);
                }
            }
        }
    }
    None
}

fn cmd_test(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp test <file.smp> [--json] [--gpu] [--dst] [--seed=N]");
        exit(2);
    });
    let run_gpu = args.iter().any(|a| a == "--gpu");
    let run_dst = args.iter().any(|a| a == "--dst");
    let dst_seed: u64 = args
        .iter()
        .find_map(|a| a.strip_prefix("--seed=").and_then(|v| v.parse::<u64>().ok()))
        .unwrap_or(42);
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (prog, diags) = parse_and_check(file, &src, &manifest);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(file, &src));
        }
        exit(1);
    }
    let rs = emit_rust(&prog, EmitKind::TestRunner, false);
    let tmp_dir = env::temp_dir().join("schrimp-test");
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

    let mut run_cmd = Command::new(&bin_path);
    if run_dst {
        run_cmd.env("SCHRIMP_DST_SEED", dst_seed.to_string());
    }
    let run_status = run_cmd.status().expect("run tests");
    if !run_status.success() {
        if run_dst {
            eprintln!("reproduce deterministically: schrimp test {} --dst --seed={}", file, dst_seed);
        }
        exit(1);
    }

    if run_gpu {
        let kernels = emit_wgsl_per_kernel(&prog);
        if kernels.is_empty() {
            println!("{{\"gpu_tests\":0,\"note\":\"no gpu fn kernels in module\"}}");
            return;
        }
        let Some(gpu_bin) = find_schrimp_gpu() else {
            eprintln!("schrimp-gpu runner not found; build compiler/gpu-runner with `cargo build --release`");
            exit(1);
        };
        for (kname, wgsl_src) in kernels {
            let wgsl_path = tmp_dir.join(format!("{}_{}.wgsl", stem, kname));
            fs::write(&wgsl_path, wgsl_src).expect("write wgsl");
            let st = Command::new(&gpu_bin)
                .args(["validate", &wgsl_path.display().to_string(), "--entry", &kname])
                .status()
                .expect("invoke schrimp-gpu");
            if !st.success() {
                exit(1);
            }
        }
    }
}

fn cmd_build(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp build <file.smp> --target=<native|cdylib|wasm|py|wgsl|wit|rust> [-o <dir>] [--release] [--native-cpu]");
        exit(2);
    });
    let mut target = "native".to_string();
    let mut out_dir = PathBuf::from("out");
    let release = args.iter().any(|a| a == "--release");
    let native_cpu = args.iter().any(|a| a == "--native-cpu");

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
    let manifest = load_nearest_manifest(file);
    let (prog, diags) = parse_and_check(file, &src, &manifest);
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
        "wit" => {
            let wit = emit_wit(&prog);
            let p = out_dir.join(format!("{}.wit", stem));
            fs::write(&p, wit).expect("write wit");
            println!("{{\"ok\":true,\"target\":\"wit\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "wgsl" => {
            let wgsl = emit_wgsl(&prog);
            let p = out_dir.join(format!("{}.wgsl", stem));
            fs::write(&p, wgsl).expect("write wgsl");
            let per_kernel = emit_wgsl_per_kernel(&prog);
            let mut kernel_files = Vec::new();
            for (kname, ksrc) in &per_kernel {
                let kp = out_dir.join(format!("{}_{}.wgsl", stem, kname));
                fs::write(&kp, ksrc).expect("write per-kernel wgsl");
                kernel_files.push(json_str(&kp.display().to_string()));
            }
            println!(
                "{{\"ok\":true,\"target\":\"wgsl\",\"out\":{},\"kernels\":[{}],\"ms\":{}}}",
                json_str(&p.display().to_string()),
                kernel_files.join(","),
                t0.elapsed().as_millis()
            );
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
                if native_cpu {
                    cmd.args(["-C", "target-cpu=native"]);
                }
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
                if native_cpu {
                    cmd.args(["-C", "target-cpu=native"]);
                }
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
                cmd.args([
                    "-C",
                    "opt-level=3",
                    "-C",
                    "lto=thin",
                    "-C",
                    "target-feature=+simd128",
                    "-C",
                    "strip=symbols",
                ]);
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
                "{{\"ok\":true,\"target\":\"wasm\",\"wasm\":{},\"wrapper\":{},\"bytes\":{},\"simd128\":{},\"ms\":{}}}",
                json_str(&wasm_p.display().to_string()),
                json_str(&js_p.display().to_string()),
                size,
                release,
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
        eprintln!("usage: schrimp run <file.smp> [--release]");
        exit(2);
    });
    let release = args.iter().any(|a| a == "--release");
    let tmp = env::temp_dir().join("schrimp-run");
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
