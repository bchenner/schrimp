#![allow(dead_code)]
mod abilities;
mod array_lens;
mod ast;
mod ast_walk;
mod autodiff;
mod boundary;
mod builtins;
mod c_header;
mod chain_loops;
mod capabilities;
mod check;
mod codegen_gpu_native;
mod codegen_llvm_mlir;
mod codegen_rust;
mod codegen_wgsl;
mod codegen_wheel;
mod codegen_wit;
mod comptime_eval;
mod counted_loops;
mod db;
mod declarations;
mod edge_loops;
mod float_limits;
mod fmt;
mod grammar;
mod harmless;
mod hoist;
mod kept_apart;
mod kernel_ir;
mod kernel_rust;
mod lane_sums;
mod lexer;
mod lockfile;
mod loop_sums;
mod measured_loops;
mod manifest;
mod method_list;
mod mid_ir;
mod mid_tv;
mod narrow_math;
mod narrow_sums;
mod num_forms;
mod num_ranges;
mod ownership;
mod parser;
mod patterns;
mod pixel_blocks;
mod prelude_parts;
mod proof_witness;
mod resolver;
mod runtime_prelude;
mod runtime_screen;
mod sha256;
mod sources;
mod span;
mod stack_vecs;
mod stdlib_std;
mod table_loops;
mod typeck;
mod typed;
mod verify_arith;
mod verify_cert;
mod verify_engine;
mod verify_euf;
mod verify_gpu;
mod verify_ir;
mod verify_smt;
mod verify_vcgen;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::time::Instant;

use crate::boundary::Boundary;
use crate::c_header::{
    emit_schrimp_bindings_from_c, format_c_header_json, parse_c_header_file,
};
use crate::check::{
    CheckMode, check_program_with_options, query_graph_json, query_layout_json,
};
use crate::codegen_gpu_native::{emit_amdgpu_ir, emit_msl, emit_ptx};
use crate::codegen_llvm_mlir::{emit_llvm_ir, emit_mlir_gpu};
use crate::sha256::sha256_hex;
use crate::codegen_rust::{
    EmitKind, emit_python_wrapper, emit_rust, emit_wasm_js_wrapper,
};
use crate::codegen_wgsl::{emit_wgsl, emit_wgsl_per_kernel, kernels_with_and_without_wgsl};
use crate::codegen_wheel::emit_python_wheel_package;
use crate::codegen_wit::emit_wit;
use crate::comptime_eval::evaluate_program;
use crate::db::run_incremental_benchmark;
use crate::fmt::{FmtMode, estimate_bpe_tokens, format_program, format_source};
use crate::grammar::{GrammarFormat, emit_grammar};
use crate::lexer::lex;
use crate::lockfile::{
    cache_root_dir, cas_status_json, cas_store, cas_try_restore, compute_cas_key,
    generate_lockfile, verify_locked,
};
use crate::manifest::{SchrimpManifest, load_nearest_manifest};
use crate::mid_ir::{lower_program_to_midir, run_dev_hot};
use crate::mid_tv::validate_mid_ir_module;
use crate::parser::Parser;
use crate::proof_witness::{audit_emitted_rust, write_cert_bundle};
use crate::resolver::{as_entry_sees_it, as_hosts_see_it, is_syntax_error, keep_used, load_program};
use crate::sha256::self_test_nist_vectors;
use crate::span::{Applicability, Diagnostic, Severity, TextEdit, json_str};
use crate::verify_engine::{
    check_cpu_verification_v2, format_query_goals_json, format_v2_verify_json,
    verify_program_v2, write_v2_cpu_certificates,
};
use crate::verify_gpu::{
    run_adversarial_shape_fuzz, write_proof_certificates,
};
use crate::verify_smt::SolverBackend;

/// The number in `Cargo.toml`, the only place where it is written.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn run_cli() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return;
    }

    match args[0].as_str() {
        "version" | "--version" | "-V" => println!("schrimp {} (.smp)", VERSION),
        "init" => cmd_init(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "fix" => cmd_fix(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "query" => cmd_query(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "lock" => cmd_lock(&args[1..]),
        "cache" => cmd_cache(&args[1..]),
        "bench" => cmd_bench(&args[1..]),
        "import-c" => cmd_import_c(&args[1..]),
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
        "schrimp {} — Machine-compact programming language compiler (.smp) [alias: smp]\n\n\
         USAGE:\n\
         \x20 schrimp init [--agent] [dir]\n\
         \x20 schrimp check <file.smp> [--outline] [--locked] [--lockfile=<path>] [--json]\n\
         \x20 schrimp fix <file.smp> [--apply-safe] [--json]\n\
         \x20 schrimp fmt <file.smp> [--compact|--human] [-w]\n\
         \x20 schrimp query <layout|graph|tokens|grammar|goals|methods> [file.smp] [--fn=<name>] [--solver=builtin|z3|both] [--ebnf|--llguidance] [--tag-dispatch] [--cursor=N] [--json]\n\
         \x20 schrimp test <file.smp> [--update|-u] [--json] [--gpu] [--fuzz] [--dst] [--seed=N] [--runs=K]\n\
         \x20 schrimp verify [--gpu|--cpu] <file.smp> [--emit-dir=<dir>] [--emit-bundle=<dir>] [--solver=builtin|z3|both] [--tv] [--fuzz] [--no-cache]\n\
         \x20 schrimp dev --hot <file.smp> [--ticks=N] [--interval-ms=M]\n\
         \x20 schrimp lock <file.smp> [-o Schrimp.lock]\n\
         \x20 schrimp cache <status|clean>\n\
         \x20 schrimp bench --incremental [--loc=100000]\n\
         \x20 schrimp import-c <header.h> [--json]\n\
         \x20 schrimp build <file.smp> --target=<native|cdylib|wasm|py|wheel|wgsl|llvm|mlir|ptx|amdgpu|msl|msl4|wit|rust|rust-module> [-o <dir>] [--release] [--native-cpu] [--extern-c] [--locked]\n\
         \x20 schrimp run <file.smp> [--release] [-- <arguments of the program>]",
        VERSION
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
    parse_and_check_mode(file, src, manifest, CheckMode::Strict)
}

fn parse_and_check_mode(
    file: &str,
    src: &str,
    manifest: &SchrimpManifest,
    mode: CheckMode,
) -> (ast::Program, Vec<Diagnostic>) {
    let (mut prog, mut diags) = load_program(file, src);
    if diags.iter().any(is_syntax_error) {
        return (prog, diags);
    }
    let load_failed = has_errors(&diags);
    evaluate_program(&mut prog, &mut diags);
    let sem_diags = check_resolved(&prog, manifest, mode, load_failed);
    diags.extend(sem_diags);
    if mode == CheckMode::Strict {
        check_cpu_verification_v2(&prog, &mut diags);
    }
    (prog, diags)
}

/// `check_program_with_options`, without type errors if the program could not be read or merged:
/// they would come from the missing part.
fn check_resolved(prog: &ast::Program, manifest: &SchrimpManifest, mode: CheckMode, load_failed: bool) -> Vec<Diagnostic> {
    let mut diags = check_program_with_options(prog, manifest, mode);
    if load_failed {
        diags.retain(|d| !typeck::is_typeck_code(&d.code));
    }
    diags
}

fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn cmd_check(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp check <file.smp> [--outline] [--json]");
        exit(2);
    });
    let json_mode = args.iter().any(|a| a == "--json");
    let outline_mode = args.iter().any(|a| a == "--outline");
    let locked_mode = args.iter().any(|a| a == "--locked");
    let lock_path = args
        .iter()
        .find_map(|a| a.strip_prefix("--lockfile="))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("Schrimp.lock"));
    let mode = if outline_mode {
        CheckMode::Outline
    } else {
        CheckMode::Strict
    };
    let t0 = Instant::now();
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (prog, mut diags) = parse_and_check_mode(file, &src, &manifest, mode);
    if locked_mode {
        diags.extend(verify_locked(file, &manifest, &lock_path));
    }
    let elapsed_us = t0.elapsed().as_micros();
    let err_count = diags.iter().filter(|d| d.severity == Severity::Error).count();

    if json_mode {
        let diag_json: Vec<String> = diags.iter().map(|d| d.to_json(&prog.files)).collect();
        let edition_json = manifest
            .edition
            .as_deref()
            .map(json_str)
            .unwrap_or_else(|| "null".to_string());
        println!(
            "{{\"ok\":{},\"file\":{},\"mode\":{},\"edition\":{},\"elapsed_us\":{},\"errors\":{},\"diagnostics\":[{}]}}",
            err_count == 0,
            json_str(file),
            json_str(if outline_mode { "outline" } else { "strict" }),
            edition_json,
            elapsed_us,
            err_count,
            diag_json.join(",")
        );
    } else {
        for d in &diags {
            eprint!("{}", d.to_human(&prog.files));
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
    let (prog, diags) = parse_and_check(file, &src, &manifest);

    // Collect MachineApplicable edits deterministically and resolve overlaps cleanly
    let mut candidate_edits: Vec<(String, TextEdit)> = Vec::new();
    // Imported files keep their text: another program may use them, too.
    let mut other_files: BTreeSet<&str> = BTreeSet::new();
    let mut skipped = 0usize;
    for d in &diags {
        for sug in d.suggestions.iter().filter(|s| s.applicability == Applicability::MachineApplicable) {
            for ed in &sug.edits {
                if !prog.files.in_entry(ed.span) {
                    other_files.insert(&prog.files.local(ed.span).0.path);
                } else if let Some(replacement) = prog.files.code_for(ed.span, &ed.replacement) {
                    candidate_edits.push((d.code.clone(), TextEdit { span: ed.span, replacement }));
                } else {
                    skipped += 1;
                }
            }
        }
    }
    candidate_edits.sort_by_key(|(_, e)| (e.span.start, e.span.end));

    let mut chosen: Vec<(String, TextEdit)> = Vec::new();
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
        let others: Vec<String> = other_files.iter().map(|f| json_str(f)).collect();
        let others = if others.is_empty() { String::new() } else { format!(",\"other_files\":[{}]", others.join(",")) };
        println!(
            "{{\"ok\":{},\"file\":{},\"applied\":{},\"applied_count\":{},\"skipped\":{},\"remaining_errors\":{},\"edits\":[{}]{}}}",
            remaining_errors == 0,
            json_str(file),
            apply_safe,
            chosen.len(),
            skipped,
            remaining_errors,
            edits_json.join(","),
            others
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
    if !json_mode {
        other_files.iter().for_each(|f| println!("note: {} has safe edits of its own: run `schrimp fix {}`", f, f));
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
    let formatted = format_source(&prog, &src, mode);
    let left_out = if mode == FmtMode::Compact { lexer::lex_all(&src).comments.len() } else { 0 };
    if write_in_place && left_out > 0 {
        eprintln!("the compact form has no comments: {} left out (`--human` keeps them)", left_out);
    }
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
    if args.is_empty() {
        eprintln!("usage: schrimp query <layout|graph|tokens|grammar|goals|methods> [file.smp]");
        exit(2);
    }
    let sub = args[0].as_str();
    if sub == "methods" {
        let list = if args[1..].iter().any(|a| a == "--json") { method_list::method_json() + "\n" } else { method_list::method_list() };
        print!("{}", list);
        return;
    }
    if sub == "grammar" {
        let rest = &args[1..];
        let file = rest.iter().find(|a| !a.starts_with('-'));
        let fmt = if rest.iter().any(|a| a == "--llguidance") {
            GrammarFormat::LlGuidance
        } else {
            GrammarFormat::XGrammar2
        };
        let tag_dispatch = rest.iter().any(|a| a == "--tag-dispatch");
        let json_mode = rest.iter().any(|a| a == "--json");
        let cursor: Option<usize> = number_option(args, "--cursor=");
        if let Some(f) = file {
            let src = read_source(f);
            let (prog, _) = load_program(f, &src);
            println!("{}", emit_grammar(Some(&as_entry_sees_it(&prog)), fmt, tag_dispatch, cursor, json_mode));
        } else {
            println!("{}", emit_grammar(None, fmt, tag_dispatch, cursor, json_mode));
        }
        return;
    }

    if sub == "goals" {
        let rest = &args[1..];
        let file = rest.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
            eprintln!("usage: schrimp query goals <file.smp> [--fn=<name>] [--solver=builtin|z3|both] [--json]");
            exit(2);
        });
        let fn_filter = rest.iter().find_map(|a| a.strip_prefix("--fn="));
        let backend = parse_solver_backend(rest);
        let src = read_source(file);
        let (mut prog, _) = load_program(file, &src);
        let mut tmp_diags = Vec::new();
        evaluate_program(&mut prog, &mut tmp_diags);
        println!("{}", format_query_goals_json(&prog, file, fn_filter, backend));
        return;
    }

    if args.len() < 2 {
        eprintln!("usage: schrimp query <layout|graph|tokens|grammar|goals> <file.smp>");
        exit(2);
    }
    let file = &args[1];
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (prog, diags) = parse_and_check(file, &src, &manifest);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(&prog.files));
        }
        exit(1);
    }
    match sub {
        "layout" => println!("{}", prog.files.show(&query_layout_json(&prog))),
        "graph" => println!("{}", prog.files.show(&query_graph_json(&prog))),
        "tokens" => {
            // This file, as `fmt` writes it.
            let prog = if prog.imported > 0 { Parser::new(lex(&src).0).parse_program() } else { prog };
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
            eprintln!("unknown query `{}` (expected layout|graph|tokens|grammar|goals|methods)", other);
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

fn parse_inspect_patch_line(line: &str) -> Option<(String, usize, usize, bool, String)> {
    fn extract_str(s: &str, key: &str) -> Option<String> {
        let pat = format!("\"{}\":\"", key);
        let mut chars = s[s.find(&pat)? + pat.len()..].chars();
        let mut out = String::new();
        loop {
            out.push(match chars.next()? {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => char::from_u32(u32::from_str_radix(&chars.by_ref().take(4).collect::<String>(), 16).ok()?)?,
                    other => other,
                },
                c => c,
            });
        }
    }
    fn extract_usize(s: &str, key: &str) -> Option<usize> {
        let pat = format!("\"{}\":", key);
        let start = s.find(&pat)? + pat.len();
        let rest = &s[start..];
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        rest[..end].parse::<usize>().ok()
    }
    fn extract_bool(s: &str, key: &str) -> Option<bool> {
        let pat = format!("\"{}\":", key);
        let start = s.find(&pat)? + pat.len();
        let rest = &s[start..];
        if rest.starts_with("true") {
            Some(true)
        } else if rest.starts_with("false") {
            Some(false)
        } else {
            None
        }
    }
    Some((
        extract_str(line, "file")?,
        extract_usize(line, "start")?,
        extract_usize(line, "end")?,
        extract_bool(line, "has_arg")?,
        extract_str(line, "actual")?,
    ))
}

/// The number after `--name=`. A value that is not a number is an error, not the default.
fn number_option<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    let text = args.iter().find_map(|a| a.strip_prefix(name))?;
    Some(text.parse().unwrap_or_else(|_| {
        eprintln!("error: `{}{}` needs a whole number that is not negative", name, text);
        exit(2);
    }))
}

fn cmd_test(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp test <file.smp> [--update|-u] [--json] [--gpu] [--dst] [--seed=N] [--runs=K]");
        exit(2);
    });
    let run_gpu = args.iter().any(|a| a == "--gpu");
    let run_dst = args.iter().any(|a| a == "--dst");
    let update_inspect = args.iter().any(|a| a == "--update" || a == "-u");
    let dst_seed: u64 = number_option(args, "--seed=").unwrap_or(42);
    let dst_runs: u64 = number_option(args, "--runs=").unwrap_or(1).max(1);
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (mut prog, diags) = parse_and_check(file, &src, &manifest);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(&prog.files));
        }
        exit(1);
    }
    keep_used(&mut prog);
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
    let patch_path = tmp_dir.join(format!("{}_inspect_patches.jsonl", stem));
    let _ = fs::remove_file(&patch_path);
    fs::write(&rs_path, &rs).expect("write temp rust");

    let mut rc = Command::new(find_rustc());
    rc.arg("--edition=2024").arg("-O");
    if run_dst && cfg!(target_arch = "x86_64") {
        // Strict deterministic IEEE-754 mode under --dst: prevent x86_64 FMA contraction drift
        rc.args(["-C", "target-feature=-fma"]);
    }
    let status = rc
        .arg(&rs_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("invoke rustc");
    if !status.success() {
        eprintln!("rustc failed compiling generated test harness: {}", rs_path.display());
        exit(1);
    }

    let total_runs = if run_dst { dst_runs } else { 1 };
    for r in 0..total_runs {
        let seed_i = dst_seed.wrapping_add(r);
        let mut run_cmd = Command::new(&bin_path);
        if run_dst {
            run_cmd.env("SCHRIMP_DST_SEED", seed_i.to_string());
        }
        if update_inspect {
            run_cmd.env("SCHRIMP_UPDATE_INSPECT", &patch_path);
        }
        let run_status = run_cmd.status().expect("run tests");
        if !run_status.success() {
            if run_dst {
                eprintln!(
                    "reproduce deterministically: schrimp test {} --dst --seed={}",
                    file, seed_i
                );
            }
            exit(1);
        }
    }

    if update_inspect && patch_path.exists() {
        let raw_patches = fs::read_to_string(&patch_path).unwrap_or_default();
        let _ = fs::remove_file(&patch_path);
        let mut by_file: BTreeMap<String, BTreeMap<(usize, usize), (bool, String)>> = BTreeMap::new();
        for line in raw_patches.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Some((pfile, start, end, has_arg, actual)) = parse_inspect_patch_line(line) {
                let entry = by_file.entry(pfile.clone()).or_default();
                if let Some((_, prev_actual)) = entry.get(&(start, end)) {
                    if prev_actual != &actual {
                        eprintln!(
                            "error[TST002]: conflicting `inspect` snapshot updates at {} ({}..{}): {:?} vs {:?} (snapshot inside loop or non-deterministic test)",
                            pfile, start, end, prev_actual, actual
                        );
                        exit(1);
                    }
                } else {
                    entry.insert((start, end), (has_arg, actual));
                }
            }
        }
        let mut total_updated = 0usize;
        for (pfile, edits) in by_file {
            let cur_src = read_source(&pfile);
            if prog.files.files.iter().any(|f| f.path == pfile && f.text != cur_src) {
                eprintln!(
                    "error[TST002]: `{}` changed on disk while running `test --update`; aborting patch",
                    pfile
                );
                exit(1);
            }
            let mut next_src = cur_src;
            // Apply in reverse byte-offset order so earlier spans stay exact
            for ((start, end), (has_arg, actual)) in edits.into_iter().rev() {
                if start <= end && end <= next_src.len() {
                    let repl = if has_arg {
                        json_str(&actual)
                    } else {
                        format!(", {}", json_str(&actual))
                    };
                    next_src.replace_range(start..end, &repl);
                    total_updated += 1;
                }
            }
            fs::write(&pfile, &next_src).unwrap_or_else(|e| {
                eprintln!("failed to write updated snapshots to `{}`: {}", pfile, e);
                exit(1);
            });
        }
        println!(
            "{{\"inspect_updated\":{},\"file\":{}}}",
            total_updated,
            json_str(file)
        );
    }

    if run_gpu {
        let run_fuzz = args.iter().any(|a| a == "--fuzz");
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
        if run_fuzz {
            println!("{}", prog.files.show(&run_adversarial_shape_fuzz(&prog)));
        }
    }
}

fn parse_solver_backend(args: &[String]) -> SolverBackend {
    match args.iter().find_map(|a| a.strip_prefix("--solver=")) {
        Some("z3") => SolverBackend::Z3,
        Some("both") => SolverBackend::Both,
        Some("builtin") | None => SolverBackend::Builtin,
        Some(other) => {
            eprintln!("error: unknown solver `{}` (expected builtin, z3 or both)", other);
            exit(2);
        }
    }
}

fn cmd_verify(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp verify [--gpu|--cpu] <file.smp> [--emit-dir=<dir>] [--emit-bundle=<dir>] [--solver=builtin|z3|both] [--tv] [--fuzz] [--no-cache]");
        exit(2);
    });
    let emit_dir = args
        .iter()
        .find_map(|a| a.strip_prefix("--emit-dir="))
        .map(PathBuf::from);
    let emit_bundle = args
        .iter()
        .find_map(|a| a.strip_prefix("--emit-bundle="))
        .map(PathBuf::from);
    let run_fuzz = args.iter().any(|a| a == "--fuzz");
    let run_tv = args.iter().any(|a| a == "--tv") || emit_bundle.is_some();
    let no_cache = args.iter().any(|a| a == "--no-cache") || emit_bundle.is_some();
    let backend = parse_solver_backend(args);
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (mut prog, mut diags) = load_program(file, &src);
    if !diags.iter().any(is_syntax_error) {
        let load_failed = has_errors(&diags);
        evaluate_program(&mut prog, &mut diags);
        diags.extend(check_resolved(&prog, &manifest, CheckMode::Strict, load_failed));
    }
    // The report below is only about proofs: say here why the command fails.
    for d in diags.iter().filter(|d| d.severity == Severity::Error) {
        eprintln!("{}", d.to_json(&prog.files));
    }

    let rep = verify_program_v2(&prog, &mut diags, !no_cache, backend);
    let tv_reports = if run_tv {
        validate_mid_ir_module(&prog, backend)
    } else {
        Vec::new()
    };
    let tv_all_ok = tv_reports.iter().all(|t| t.ok);

    if let Some(dir) = emit_dir {
        let raw_gpu: Vec<_> = rep.gpu_reports.iter().map(|g| g.report.clone()).collect();
        let _ = write_proof_certificates(&dir, &raw_gpu);
        write_v2_cpu_certificates(&dir, &rep.cpu_reports);
    }

    let mut bundle_info: Option<(String, String, bool, usize)> = None;
    if let Some(bdir) = emit_bundle {
        let stem = Path::new(file)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("mod");
        let release_rs = emit_rust(&prog, EmitKind::NativeExe, true);
        let audit = audit_emitted_rust(&release_rs);
        if !audit.ok {
            for (ln, msg) in &audit.untagged_violations {
                eprintln!("TCB001 violation at emitted line {}: {}", ln, msg);
            }
        }
        match write_cert_bundle(&bdir, stem, &prog.files, &rep, &tv_reports, &release_rs, &audit) {
            Ok((cpath, croot)) => {
                bundle_info = Some((cpath, croot, audit.ok, audit.witnessed_sites.len()));
            }
            Err(e) => {
                eprintln!("failed to write cert bundle: {}", e);
                exit(1);
            }
        }
    }

    let fuzz_json = if run_fuzz {
        Some(run_adversarial_shape_fuzz(&prog))
    } else {
        None
    };
    let mut base_json = format_v2_verify_json(file, &rep, fuzz_json.as_deref());
    if run_tv || bundle_info.is_some() {
        base_json.pop(); // remove trailing `}`
        if run_tv {
            let tvs: Vec<String> = tv_reports
                .iter()
                .map(|t| {
                    format!(
                        "{{\"fn\":{},\"ok\":{},\"covered\":{},\"pre_insts\":{},\"post_insts\":{},\"bounds_elided\":{},\"detail\":{}}}",
                        json_str(&t.fn_name),
                        t.ok,
                        t.covered(),
                        t.pre_insts,
                        t.post_insts,
                        t.bounds_elided,
                        json_str(&t.detail)
                    )
                })
                .collect();
            base_json.push_str(&format!(
                ",\"mid_ir_tv\":{{\"ok\":{},\"covered\":{},\"functions\":[{}]}}",
                tv_all_ok,
                tv_reports.iter().filter(|t| t.covered()).count(),
                tvs.join(",")
            ));
        }
        if let Some((cpath, croot, tcb_ok, w_cnt)) = &bundle_info {
            base_json.push_str(&format!(
                ",\"cert_bundle\":{{\"manifest\":{},\"cert_root_sha256\":{},\"tcb_audit_ok\":{},\"witnessed_unsafe_sites\":{}}}",
                json_str(cpath),
                json_str(croot),
                tcb_ok,
                w_cnt
            ));
        }
        base_json.push('}');
    }
    println!("{}", prog.files.show(&base_json));
    let tcb_ok = bundle_info.as_ref().map_or(true, |b| b.2);
    if !rep.all_ok() || !tv_all_ok || !tcb_ok || has_errors(&diags) {
        exit(1);
    }
}

fn cmd_init(args: &[String]) {
    let dir = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let with_agent = args.iter().any(|a| a == "--agent") || args.is_empty();
    let _ = fs::create_dir_all(&dir);
    let mut created: Vec<String> = Vec::new();

    let manifest_p = dir.join("Schrimp.toml");
    if !manifest_p.exists() {
        let _ = fs::write(
            &manifest_p,
            "edition = \"2027-preview\"\n\n[caps]\nallow = [\"Clock\", \"Rng\", \"Io\", \"CpuPool\", \"Gpu\"]\n",
        );
        created.push(manifest_p.display().to_string());
    }
    if with_agent {
        let agents_p = dir.join("AGENTS.md");
        let claude_p = dir.join("CLAUDE.md");
        let skill_dir = dir.join("skills").join("schrimp");
        let gpu_skill_dir = dir.join("skills").join("schrimp-gpu");
        let _ = fs::create_dir_all(&skill_dir);
        let _ = fs::create_dir_all(&gpu_skill_dir);

        let _ = fs::write(&agents_p, include_str!("../../AGENTS.md"));
        let _ = fs::write(&claude_p, include_str!("../../CLAUDE.md"));
        let skill_p = skill_dir.join("SKILL.md");
        let gpu_skill_p = gpu_skill_dir.join("SKILL.md");
        let _ = fs::write(&skill_p, include_str!("../../skills/schrimp/SKILL.md"));
        let _ = fs::write(&gpu_skill_p, include_str!("../../skills/schrimp-gpu/SKILL.md"));
        created.push(agents_p.display().to_string());
        created.push(claude_p.display().to_string());
        created.push(skill_p.display().to_string());
        created.push(gpu_skill_p.display().to_string());
    }
    let items: Vec<String> = created.iter().map(|s| json_str(s)).collect();
    println!(
        "{{\"ok\":true,\"dir\":{},\"agent_pack\":{},\"created\":[{}]}}",
        json_str(&dir.display().to_string()),
        with_agent,
        items.join(",")
    );
}

const BUILD_USAGE: &str = "usage: schrimp build <file.smp> --target=<native|cdylib|wasm|py|wheel|wgsl|llvm|mlir|ptx|amdgpu|msl|msl4|wit|rust|rust-module> [-o <dir>] [--release] [--native-cpu] [--extern-c] [--experimental]\n\
  --target=rust-module  one Rust module to put into another crate (`mod` or `include!`)\n\
  --extern-c            with rust-module: also export every `pub fn` under its own name for C and wasm hosts\n\
  --experimental        needed by the unfinished targets `llvm` and `mlir`, whose output does not do what the program says";

/// What is wrong with the output of an unfinished target.
fn unfinished_target(target: &str) -> Option<&'static str> {
    match target {
        "llvm" => Some("every number is a 64-bit integer that wraps, floating point is rounded to integers, and indexes are not checked"),
        "mlir" => Some("every `gpu fn` becomes the same element-wise copy or addition, whatever its body says, and other functions become empty"),
        _ => None,
    }
}

fn cmd_build(args: &[String]) {
    // An option the build does not know is an error: `--relase` must not quietly give a debug build.
    fn usage(why: &str) -> ! {
        eprintln!("error: {}\n{}", why, BUILD_USAGE);
        exit(2);
    }
    let mut file: Option<&String> = None;
    let mut target = "native".to_string();
    let mut out_dir = PathBuf::from("out");
    let (mut release, mut native_cpu, mut extern_c, mut experimental, mut quiet) = (false, false, false, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" => out_dir = PathBuf::from(it.next().unwrap_or_else(|| usage("`-o` needs a folder"))),
            "--target" => target = it.next().unwrap_or_else(|| usage("`--target` needs a value")).clone(),
            "--release" => release = true,
            "--native-cpu" => native_cpu = true,
            "--extern-c" => extern_c = true,
            "--experimental" => experimental = true,
            "--quiet" => quiet = true,
            "--json" | "--locked" => {}
            _ if a.starts_with("--target=") => target = a["--target=".len()..].to_string(),
            _ if a.starts_with("--lockfile=") => {}
            _ if a.starts_with('-') => usage(&format!("unknown option `{}`", a)),
            _ if file.is_some() => usage(&format!("unexpected argument `{}`", a)),
            _ => file = Some(a),
        }
    }
    let Some(file) = file else { usage("no source file") };
    if extern_c && target != "rust-module" {
        usage("`--extern-c` belongs to `--target=rust-module`; the other library targets always export");
    }
    match unfinished_target(&target) {
        Some(why) if !experimental => {
            eprintln!("error: `--target={}` is unfinished: {}. Add `--experimental` to write it anyway.", target, why);
            exit(1);
        }
        Some(why) => eprintln!("warning: do not use this output: {}", why),
        None => {}
    }

    let t0 = Instant::now();
    let src = read_source(file);
    let manifest = load_nearest_manifest(file);
    let (mut prog, diags) = parse_and_check(file, &src, &manifest);
    if has_errors(&diags) {
        for d in &diags {
            eprintln!("{}", d.to_json(&prog.files));
        }
        exit(1);
    }

    keep_used(&mut prog);

    fs::create_dir_all(&out_dir).expect("create output dir");
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out");

    let exports_c = extern_c || matches!(target.as_str(), "wasm" | "cdylib" | "py" | "wheel");
    let not_exported = if exports_c { Boundary::new(&prog).left_out() } else { Vec::new() };
    for (name, why) in &not_exported {
        eprintln!("warning: `pub fn {}` is not exported: {}", name, why);
    }

    match target.as_str() {
        "rust-module" => {
            // Always the release form: it behaves like the debug form and is what a host crate ships.
            let rs = emit_rust(&prog, EmitKind::Module { extern_c }, true);
            let audit = audit_emitted_rust(&rs);
            if !audit.ok {
                for (ln, msg) in &audit.untagged_violations {
                    eprintln!("TCB001 at line {}: {}", ln, msg);
                }
                exit(1);
            }
            let p = out_dir.join(format!("{}.rs", stem));
            // Every file it was made from, as seen from the folder of the first one.
            let folder = file.rfind(['/', '\\']).map_or(0, |i| i + 1);
            let prefix = &file[..folder];
            let mut made_from: Vec<String> = prog
                .files
                .files
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let name = if i == 0 {
                        format!("{}.smp", stem)
                    } else if f.is_std {
                        f.path.clone()
                    } else {
                        f.path.strip_prefix(prefix).unwrap_or(&f.path).to_string()
                    };
                    format!("{} (sha256 {})", name, &sha256_hex(f.text.replace("\r\n", "\n").as_bytes())[..16])
                })
                .collect();
            let mut seen_embeds: BTreeSet<(&str, &str)> = BTreeSet::new();
            for emb in &prog.files.embed_files {
                if seen_embeds.insert((emb.path.as_str(), emb.sha256.as_str())) {
                    made_from.push(format!("{} (sha256 {})", emb.path, &emb.sha256[..16]));
                }
            }
            let head = format!(
                "// Do not edit: made from {} by `smp build {}.smp --target=rust-module{}`.\n",
                made_from.join(", "),
                stem,
                if extern_c { " --extern-c" } else { "" }
            );
            fs::write(&p, head + &rs).expect("write rs");
            println!(
                "{{\"ok\":true,\"target\":\"rust-module\",\"out\":{},\"extern_c\":{},\"ms\":{}}}",
                json_str(&p.display().to_string()),
                extern_c,
                t0.elapsed().as_millis()
            );
        }
        "rust" => {
            let rs = emit_rust(&prog, EmitKind::NativeExe, release);
            let audit = audit_emitted_rust(&rs);
            if !audit.ok {
                for (ln, msg) in &audit.untagged_violations {
                    eprintln!("TCB001 at line {}: {}", ln, msg);
                }
                exit(1);
            }
            let p = out_dir.join(format!("{}.rs", stem));
            fs::write(&p, rs).expect("write rs");
            println!(
                "{{\"ok\":true,\"target\":\"rust\",\"out\":{},\"tcb_audit_ok\":true,\"witnessed_unsafe_sites\":{},\"ms\":{}}}",
                json_str(&p.display().to_string()),
                audit.witnessed_sites.len(),
                t0.elapsed().as_millis()
            );
        }
        "wit" => {
            let wit = emit_wit(&as_hosts_see_it(&prog));
            let p = out_dir.join(format!("{}.wit", stem));
            fs::write(&p, wit).expect("write wit");
            println!("{{\"ok\":true,\"target\":\"wit\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "wgsl" => {
            for f in kernels_with_and_without_wgsl(&prog).1 {
                eprintln!("warning: `gpu fn {}` is left out: `tile_mma` needs tensor cores, use --target=ptx or --target=msl4", f.sig.name);
            }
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
        "ptx" => {
            let ptx = emit_ptx(&prog);
            let p = out_dir.join(format!("{}.ptx", stem));
            fs::write(&p, ptx).expect("write ptx");
            println!("{{\"ok\":true,\"target\":\"ptx\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "amdgpu" => {
            let ll = emit_amdgpu_ir(&prog);
            let p = out_dir.join(format!("{}_amdgpu.ll", stem));
            fs::write(&p, ll).expect("write amdgpu ll");
            println!("{{\"ok\":true,\"target\":\"amdgpu\",\"out\":{},\"ms\":{}}}", json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "msl" | "msl4" => {
            let m4 = target == "msl4";
            let msl = emit_msl(&prog, m4);
            let p = out_dir.join(format!("{}{}.metal", stem, if m4 { "_m4" } else { "" }));
            fs::write(&p, msl).expect("write metal");
            println!("{{\"ok\":true,\"target\":{},\"out\":{},\"ms\":{}}}", json_str(&target), json_str(&p.display().to_string()), t0.elapsed().as_millis());
        }
        "llvm" => {
            let mid = lower_program_to_midir(&prog);
            for f in mid.funcs.iter().filter(|f| !f.unsupported.is_empty()) {
                eprintln!("warning: `{}` is left out: it uses {}", f.name, f.unsupported.join(", "));
            }
            let ll = emit_llvm_ir(&mid, file);
            let p = out_dir.join(format!("{}.ll", stem));
            fs::write(&p, ll).expect("write llvm ir");
            println!("{{\"ok\":true,\"experimental\":true,\"target\":\"llvm\",\"out\":{},\"funcs\":{},\"ms\":{}}}", json_str(&p.display().to_string()), mid.funcs.len(), t0.elapsed().as_millis());
        }
        "mlir" => {
            let mid = lower_program_to_midir(&prog);
            let mlir = emit_mlir_gpu(&mid);
            let p = out_dir.join(format!("{}.mlir", stem));
            fs::write(&p, mlir).expect("write mlir");
            println!("{{\"ok\":true,\"experimental\":true,\"target\":\"mlir\",\"out\":{},\"funcs\":{},\"ms\":{}}}", json_str(&p.display().to_string()), mid.funcs.len(), t0.elapsed().as_millis());
        }
        "native" => {
            let bin_name = format!("{}{}", stem, if cfg!(windows) { ".exe" } else { "" });
            let bin_p = out_dir.join(&bin_name);
            let cas_key = compute_cas_key("native", release, native_cpu, &manifest, file);
            if let Some(ref k) = cas_key {
                if cas_try_restore(k, &out_dir, &[bin_name.as_str()]) {
                    if !quiet {
                        println!("{{\"ok\":true,\"target\":\"native\",\"out\":{},\"cache_hit\":true,\"cas_key\":{},\"ms\":{}}}", json_str(&bin_p.display().to_string()), json_str(&k[..16]), t0.elapsed().as_millis());
                    }
                    return;
                }
            }
            let rs = emit_rust(&prog, EmitKind::NativeExe, release);
            if release {
                let audit = audit_emitted_rust(&rs);
                if !audit.ok {
                    for (ln, msg) in &audit.untagged_violations {
                        eprintln!("TCB001 at line {}: {}", ln, msg);
                    }
                    exit(1);
                }
            }
            let rs_p = out_dir.join(format!("{}.rs", stem));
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
            if let Some(ref k) = cas_key {
                cas_store(k, &out_dir, &[bin_name.as_str()]);
            }
            if !quiet {
                println!("{{\"ok\":true,\"target\":\"native\",\"out\":{},\"cache_hit\":false,\"ms\":{}}}", json_str(&bin_p.display().to_string()), t0.elapsed().as_millis());
            }
        }
        "cdylib" | "py" | "wheel" => {
            let rs = emit_rust(&prog, EmitKind::Cdylib, release);
            if release {
                let audit = audit_emitted_rust(&rs);
                if !audit.ok {
                    for (ln, msg) in &audit.untagged_violations {
                        eprintln!("TCB001 at line {}: {}", ln, msg);
                    }
                    exit(1);
                }
            }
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
            if target == "wheel" {
                match emit_python_wheel_package(&prog, stem, &lib_name, &lib_p, &out_dir) {
                    Ok((pkg_dir, wheel_tag)) => {
                        println!(
                            "{{\"ok\":true,\"target\":\"wheel\",\"pkg_dir\":{},\"wheel_tag\":{},\"lib\":{},\"dlpack\":true,\"abi3\":true,\"ms\":{}}}",
                            json_str(&pkg_dir),
                            json_str(&wheel_tag),
                            json_str(&lib_p.display().to_string()),
                            t0.elapsed().as_millis()
                        );
                    }
                    Err(e) => {
                        eprintln!("wheel packaging error: {}", e);
                        exit(1);
                    }
                }
            } else if target == "py" {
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
                let h_p = out_dir.join(format!("{}.h", stem));
                fs::write(&h_p, Boundary::new(&prog).c_header(stem)).expect("write header");
                println!(
                    "{{\"ok\":true,\"target\":\"cdylib\",\"out\":{},\"header\":{},\"ms\":{}}}",
                    json_str(&lib_p.display().to_string()),
                    json_str(&h_p.display().to_string()),
                    t0.elapsed().as_millis()
                );
            }
        }
        "wasm" => {
            let rs = emit_rust(&prog, EmitKind::Wasm, release);
            if release {
                let audit = audit_emitted_rust(&rs);
                if !audit.ok {
                    for (ln, msg) in &audit.untagged_violations {
                        eprintln!("TCB001 at line {}: {}", ln, msg);
                    }
                    exit(1);
                }
            }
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
            eprintln!("error: unknown target `{}`\n{}", other, BUILD_USAGE);
            exit(2);
        }
    }
}

/// Builds a program and runs it. What stands behind `--` is for the program, and all output is its own.
fn cmd_run(args: &[String]) {
    let (own, given) = match args.iter().position(|a| a == "--") {
        Some(i) => (&args[..i], &args[i + 1..]),
        None => (args, &[][..]),
    };
    let files: Vec<&String> = own.iter().filter(|a| *a != "--release").collect();
    let file = match files[..] {
        [f] if !f.starts_with('-') => f,
        _ => {
            eprintln!("usage: schrimp run <file.smp> [--release] [-- <arguments of the program>]");
            exit(2);
        }
    };
    let release = own.iter().any(|a| a == "--release");
    // A folder for each program: two with one name can run at the same time.
    let path = fs::canonicalize(file).unwrap_or_else(|_| PathBuf::from(file));
    let key = sha256_hex(format!("{} {}", path.display(), release).as_bytes());
    let tmp = env::temp_dir().join("schrimp-run").join(&key[..16]);
    let mut build_args = vec![
        file.clone(),
        "--target=native".to_string(),
        "-o".to_string(),
        tmp.display().to_string(),
        "--quiet".to_string(),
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
    let st = Command::new(bin).args(given).status().expect("run binary");
    if !st.success() {
        exit(st.code().unwrap_or(1));
    }
}

fn cmd_dev(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp dev --hot <file.smp> [--ticks=N] [--interval-ms=M]");
        exit(2);
    });
    run_dev_hot(file, number_option(args, "--ticks="), number_option(args, "--interval-ms=").unwrap_or(50));
}

fn cmd_lock(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp lock <file.smp> [-o Schrimp.lock]");
        exit(2);
    });
    let mut out_path = PathBuf::from("Schrimp.lock");
    for i in 0..args.len() {
        if args[i] == "-o" && i + 1 < args.len() {
            out_path = PathBuf::from(&args[i + 1]);
        }
    }
    let manifest = load_nearest_manifest(file);
    match generate_lockfile(file, &manifest, &out_path) {
        Ok(lock) => {
            println!(
                "{{\"ok\":true,\"lockfile\":{},\"modules\":{},\"caps_allow\":{},\"nist_sha256_ok\":{}}}",
                json_str(&out_path.display().to_string()),
                lock.modules.len(),
                lock.caps_allow.len(),
                self_test_nist_vectors()
            );
        }
        Err(e) => {
            eprintln!("error: {}", e);
            exit(1);
        }
    }
}

fn cmd_cache(args: &[String]) {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "status" => println!("{}", cas_status_json()),
        "clean" => {
            let root = cache_root_dir();
            let _ = fs::remove_dir_all(&root);
            println!("{{\"ok\":true,\"cleaned\":{}}}", json_str(&root.display().to_string()));
        }
        other => {
            eprintln!("unknown cache subcommand `{}` (expected status|clean)", other);
            exit(2);
        }
    }
}

fn cmd_bench(args: &[String]) {
    let loc: usize = number_option(args, "--loc=").unwrap_or(100_000);
    println!("{}", run_incremental_benchmark(loc));
}

fn cmd_import_c(args: &[String]) {
    let file = args.iter().find(|a| !a.starts_with('-')).unwrap_or_else(|| {
        eprintln!("usage: schrimp import-c <header.h> [--json]");
        exit(2);
    });
    let json_mode = args.iter().any(|a| a == "--json");
    match parse_c_header_file(Path::new(file)) {
        Ok(hdr) => {
            if json_mode {
                println!("{}", format_c_header_json(&hdr));
            } else {
                println!("{}", emit_schrimp_bindings_from_c(&hdr));
                for d in &hdr.diagnostics {
                    eprintln!("{}[{}]: {}", d.severity.as_str(), d.code, d.message);
                }
            }
            if hdr.diagnostics.iter().any(|d| d.severity == Severity::Error) {
                exit(1);
            }
        }
        Err(e) => {
            eprintln!("error: {}", e);
            exit(1);
        }
    }
}
