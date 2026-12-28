use std::collections::{BTreeMap, BTreeSet};

use crate::ast::*;
use crate::span::json_str;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrammarFormat {
    XGrammar2,
    LlGuidance,
}

/// Emits an XGrammar 2 / `llguidance`-compatible LL(1) EBNF grammar for Schrimp (`.smp`)
/// with optional `TagDispatch` code-span switching AND cursor-scoped semantics/type pruning.
pub fn emit_grammar(
    prog: Option<&Program>,
    format: GrammarFormat,
    tag_dispatch: bool,
    cursor_byte: Option<usize>,
    json_mode: bool,
) -> String {
    let base_ebnf = match format {
        GrammarFormat::XGrammar2 => xgrammar2_ebnf(tag_dispatch),
        GrammarFormat::LlGuidance => llguidance_lark(tag_dispatch),
    };

    let Some(prog) = prog else {
        return base_ebnf;
    };

    let scope = collect_cursor_scope(prog, cursor_byte);
    let specialized = if format == GrammarFormat::XGrammar2 {
        format!(
            "{}\n# --- Semantics & Type-Aware Cursor Specialization ---\n{}",
            base_ebnf,
            emit_xgrammar_scope_rules(&scope)
        )
    } else {
        base_ebnf
    };

    if !json_mode {
        return specialized;
    }

    let locals_json: Vec<String> = scope
        .live_locals
        .iter()
        .map(|(n, ty)| format!("{{\"name\":{},\"type\":{}}}", json_str(n), json_str(ty)))
        .collect();
    let fns_json: Vec<String> = scope
        .callable_fns
        .iter()
        .map(|(n, ret)| format!("{{\"name\":{},\"ret\":{}}}", json_str(n), json_str(ret)))
        .collect();
    let cap_blocked: Vec<String> = scope.pruned_cap_blocked.iter().map(|s| json_str(s)).collect();
    let inhabited: Vec<String> = scope.inhabited_types.iter().map(|s| json_str(s)).collect();

    format!(
        "{{\"format\":{},\"tag_dispatch\":{},\"cursor_byte\":{},\"in_fn\":{},\"in_gpu\":{},\"live_locals\":[{}],\"callable_fns\":[{}],\"pruned_cap_blocked\":[{}],\"inhabited_types\":[{}],\"ebnf\":{}}}",
        json_str(match format {
            GrammarFormat::XGrammar2 => "xgrammar2",
            GrammarFormat::LlGuidance => "llguidance",
        }),
        tag_dispatch,
        cursor_byte.map(|c| c.to_string()).unwrap_or_else(|| "null".to_string()),
        scope.in_fn.as_deref().map(json_str).unwrap_or_else(|| "null".to_string()),
        scope.in_gpu,
        locals_json.join(","),
        fns_json.join(","),
        cap_blocked.join(","),
        inhabited.join(","),
        json_str(&specialized)
    )
}

struct CursorScope {
    in_fn: Option<String>,
    in_gpu: bool,
    live_locals: BTreeMap<String, String>,
    callable_fns: BTreeMap<String, String>,
    pruned_cap_blocked: BTreeSet<String>,
    inhabited_types: BTreeSet<String>,
}

fn collect_cursor_scope(prog: &Program, cursor_byte: Option<usize>) -> CursorScope {
    let mut in_fn = None;
    let mut in_gpu = false;
    let mut active_caps: BTreeSet<String> = BTreeSet::new();
    let mut live_locals: BTreeMap<String, String> = BTreeMap::new();

    if let Some(cur) = cursor_byte {
        for item in &prog.items {
            if let Item::Fn(f) = item {
                if f.span.start <= cur && cur <= f.span.end {
                    in_fn = Some(f.sig.name.clone());
                    in_gpu = f.sig.is_gpu;
                    for p in &f.sig.params {
                        if p.mode == ParamMode::Cap {
                            active_caps.insert(p.ty.format());
                        }
                        live_locals.insert(p.name.clone(), p.ty.format());
                    }
                    collect_block_locals(&f.body, cur, &mut live_locals);
                    break;
                }
            }
        }
    }

    let mut callable_fns: BTreeMap<String, String> = BTreeMap::new();
    let mut pruned_cap_blocked: BTreeSet<String> = BTreeSet::new();
    let mut inhabited_types: BTreeSet<String> = BTreeSet::new();
    for prim in ["i64", "i32", "u32", "u64", "usize", "f32", "f64", "bool", "str", "Vec2", "Vec3", "Vec4"] {
        inhabited_types.insert(prim.to_string());
    }
    inhabited_types.extend(SIMD_TYPES.iter().map(|t| t.to_string()));
    for ty in live_locals.values() {
        inhabited_types.insert(ty.clone());
    }

    for item in &prog.items {
        if let Item::Fn(f) = item {
            let needs_caps: Vec<String> = f
                .sig
                .params
                .iter()
                .filter(|p| p.mode == ParamMode::Cap)
                .map(|p| p.ty.format())
                .collect();
            let caps_ok = cursor_byte.is_none() || needs_caps.iter().all(|c| active_caps.contains(c));
            let gpu_ok = !in_gpu || f.sig.attrs.iter().any(|a| a.name == "gpu_helper");
            if caps_ok && gpu_ok && !f.sig.is_gpu {
                callable_fns.insert(f.sig.name.clone(), f.sig.ret.format());
            } else if !caps_ok {
                pruned_cap_blocked.insert(f.sig.name.clone());
            }
        }
    }

    // Fixed-point inhabitation pass (PLDI 2025 Type-Constrained Decoding filter)
    loop {
        let prev = inhabited_types.len();
        for item in &prog.items {
            match item {
                Item::Struct(s) => {
                    if s.fields.iter().all(|f| inhabited_types.contains(&f.ty.format())) {
                        inhabited_types.insert(s.name.clone());
                    }
                }
                Item::Fn(f) => {
                    if callable_fns.contains_key(&f.sig.name)
                        && f.sig
                            .params
                            .iter()
                            .filter(|p| p.mode != ParamMode::Cap)
                            .all(|p| inhabited_types.contains(&p.ty.format()))
                    {
                        let r = f.sig.ret.format();
                        if r != "void" {
                            inhabited_types.insert(r);
                        }
                    }
                }
                _ => {}
            }
        }
        if inhabited_types.len() == prev {
            break;
        }
    }

    CursorScope {
        in_fn,
        in_gpu,
        live_locals,
        callable_fns,
        pruned_cap_blocked,
        inhabited_types,
    }
}

fn collect_block_locals(blk: &Block, cursor: usize, out: &mut BTreeMap<String, String>) {
    for st in &blk.stmts {
        if let Stmt::Let {
            name, ty, span, ..
        } = st
        {
            if span.end <= cursor {
                out.insert(
                    name.clone(),
                    ty.as_ref()
                        .map(|t| t.format())
                        .unwrap_or_else(|| "inferred".to_string()),
                );
            }
        }
    }
}

fn emit_xgrammar_scope_rules(scope: &CursorScope) -> String {
    let mut s = String::new();
    let locals: Vec<String> = scope
        .live_locals
        .keys()
        .map(|k| format!("\"{}\"", k))
        .collect();
    if !locals.is_empty() {
        s.push_str(&format!("scoped_local ::= {}\n", locals.join(" | ")));
    }
    let fns: Vec<String> = scope
        .callable_fns
        .keys()
        .map(|k| format!("\"{}\"", k))
        .collect();
    if !fns.is_empty() {
        s.push_str(&format!("scoped_callable_fn ::= {}\n", fns.join(" | ")));
    }
    let tys: Vec<String> = scope
        .inhabited_types
        .iter()
        .map(|t| format!("\"{}\"", t))
        .collect();
    if !tys.is_empty() {
        s.push_str(&format!("inhabited_type ::= {}\n", tys.join(" | ")));
    }
    s
}

fn xgrammar2_ebnf(tag_dispatch: bool) -> String {
    let root = if tag_dispatch {
        "root ::= TagDispatch((\"```smp\\n\", smp_fence), loop_after_dispatch=true)\nsmp_fence ::= program ws \"```\""
    } else {
        "root ::= program"
    };
    format!(
        r#"# Schrimp (.smp) v0.5 XGrammar 2 LL(1) Grammar
{root}
program ::= ws mod_decl? use_decl* item* ws
mod_decl ::= ws "mod" ws1 ident ws ";"?
use_decl ::= ws "use" ws1 path (ws "::" ws "{{" ws ident (ws "," ws ident)* ws "}}")? ws ";"?
item ::= attr* (declare_item | spec_decl | plugin_decl | test_decl | ws "pub"? (struct_decl | enum_decl | const_decl | fn_decl))
attr ::= ws "@" ident (ws "(" ws attr_arg (ws "," ws attr_arg)* ws ")")?
attr_arg ::= (ident | string | number) (ws ("=" | "<=" | ">=") ws (ident | string | number))?
declare_item ::= ws "declare" ws "pub"? (fn_sig ws ";"? | struct_outline | enum_outline | const_outline)
struct_outline ::= ws "struct" ws1 ident type_params? (ws "{{" struct_fields ws "}}" | ws ";")
enum_outline ::= ws "enum" ws1 ident type_params? (ws "{{" enum_variants ws "}}" | ws ";")
const_outline ::= ws "const" ws1 ident ws ":" ws type_expr ws ";"
struct_decl ::= ws "struct" ws1 ident type_params? ws "{{" struct_fields ws "}}"
struct_fields ::= (ws field_decl (ws ("," | ";") ws field_decl)* (ws ("," | ";") ws open_rest)? (ws ("," | ";"))? | ws open_rest)?
field_decl ::= attr* ident ws ":" ws type_expr
open_rest ::= ".." ident (ws ":" ws type_expr)?
enum_decl ::= ws "enum" ws1 ident type_params? ws "{{" enum_variants ws "}}"
enum_variants ::= (ws variant (ws ("," | ";") ws variant)* (ws ("," | ";"))?)?
variant ::= attr* ident (ws "(" ws type_expr ws ")")?
const_decl ::= ws "const" ws1 ident ws ":" ws type_expr ws "=" ws expr ws ";"?
spec_decl ::= ws "sealed"? ws "spec" ws1 ident ws "{{" (ws fn_sig ws ";"?)* ws "}}"
plugin_decl ::= ws "plugin" ws1 "interface" ws1 ident ws "{{" (ws fn_sig ws ";"?)* ws "}}"
test_decl ::= ws "test" ws1 ident ws block
fn_decl ::= fn_sig ws block
fn_sig ::= (ws "comptime")? (ws "unsafe")? (ws "gpu")? ws "fn" ws1 ident type_params? ws "(" params? ws ")" (ws ("->" ws)? type_expr)? clause* attr*
type_params ::= ws "[" ws type_param (ws "," ws type_param)* ws "]"
type_param ::= ident (ws ":" ws ident (ws "+" ws ident)*)?
params ::= ws param (ws "," ws param)*
param ::= (param_mode ws1)? ident ws ":" ws type_expr
param_mode ::= "cap" | "mut" | "move" | "out"
clause ::= ws ("req" | "ens" | "inv") ws1 expr
type_expr ::= ("[]" type_expr | "[" ws type_expr ws ";" ws expr ws "]" | ident (ws "[" ws type_expr (ws "," ws type_expr)* ws "]")?) "?"? ("!" type_expr)?
block ::= "{{" stmt* (ws expr)? ws "}}"
stmt ::= ws (let_stmt | const_decl | if_stmt | while_stmt | for_stmt | ret_stmt | "break" ws ";"? | "cont" ws ";"? | expr (ws assign_op ws expr)? ws ";"?)
let_stmt ::= "let" ws1 ("mut" ws1)? ident (ws ":" ws type_expr)? ws "=" ws expr ws ";"? | "let" ws1 variant_pattern (ws "|" ws variant_pattern)* ws "=" ws expr ws "else" ws block ws ";"?
if_stmt ::= "if" ws1 (let_head | expr) ws block (ws "else" ws (if_stmt | block))?
while_stmt ::= "while" ws1 (let_head | expr) ws block
let_head ::= "let" ws1 pattern ws "=" ws expr
pattern ::= one_pattern (ws "|" ws one_pattern)*
one_pattern ::= variant_pattern | path | range_end (ws ("..=" ws range_end | ".." (ws range_end)?))? | ("..=" | "..") ws range_end | string | "true" | "false" | "_"
range_end ::= "-"? number | byte
variant_pattern ::= path ws "(" ws pattern ws ")"
for_stmt ::= ("@lanes" ws1)? "for" ws1 (ident ws "," ws)? ("mut" ws1)? ident ws1 "in" ws1 ("move" ws1)? expr (ws ("..=" | "..") ws expr)? ws block
ret_stmt ::= "ret" (ws1 expr)? ws ";"?
assign_op ::= "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>="
expr ::= or_expr
or_expr ::= and_expr (ws "||" ws and_expr)*
and_expr ::= bitor_expr (ws "&&" ws bitor_expr)*
bitor_expr ::= bitxor_expr (ws "|" ws bitxor_expr)*
bitxor_expr ::= bitand_expr (ws "^" ws bitand_expr)*
bitand_expr ::= cmp_expr (ws "&" ws cmp_expr)*
cmp_expr ::= shift_expr (ws ("==" | "!=" | "<=" | ">=" | "<" | ">") ws shift_expr)*
shift_expr ::= add_expr (ws ("<<" | ">>") ws add_expr)*
add_expr ::= mul_expr (ws ("+" | "-") ws mul_expr)*
mul_expr ::= unary_expr (ws ("*" | "/" | "%") ws unary_expr)*
unary_expr ::= ("-" | "!") unary_expr | postfix_expr
postfix_expr ::= primary (ws "(" call_args? ws ")" | ws "." ident (ws "(" call_args? ws ")")? | ws "[" slice_args ws "]" | ws1 "as" ws1 type_expr | "?")*
call_args ::= ws (param_mode ws1)? expr (ws "," ws (param_mode ws1)? expr)*
slice_args ::= ws slice_arg (ws "," ws slice_arg)* ws
slice_arg ::= "default" ws ":" ws expr | "::" expr | expr? ("..=" | ".." | ":") expr? (":" expr)? | expr
if_expr ::= "if" ws1 (let_head | expr) ws block ws "else" ws (if_expr | block)
match_expr ::= "match" ws1 expr ws "{{" (ws pattern (ws "if" ws1 expr)? ws "=>" ws (block | "break" | "cont" | "ret" (ws1 expr)? | expr (ws assign_op ws expr)?) (ws ",")?)* ws "}}"
primary ::= number | byte | string | "true" | "false" | if_expr | match_expr | "comptime" ws block | closure_expr | "supervise" ws block (ws "on_err" ws block)? | "[" (ws expr (ws "," ws expr)*)? ws "]" | "(" ws expr ws ")" | path (ws "{{" struct_lit_fields ws "}}")?
closure_expr ::= ("||" | "|" ws (ident (ws "," ws ident)*)? ws "|") ws (block | expr)
struct_lit_fields ::= (ws ident ws ":" ws expr (ws "," ws ident ws ":" ws expr)* (ws "," ws ".." expr)? (ws ",")?)?
path ::= ident ("::" ident)*
ident ::= [a-zA-Z_][a-zA-Z0-9_]*
number ::= "0x" [0-9a-fA-F_]+ | [0-9][0-9_]* ("." [0-9_]+)? ([eE] [+-]? [0-9]+)?
byte ::= "b'" ([ !-&(-\[\]-~] | "\\" ([nrt\\'"0] | "x" [0-9a-fA-F] [0-9a-fA-F])) "'"
string ::= "\"" ([^"\\] | "\\" [nrt\\"0])* "\""
ws ::= [ \t\r\n]*
ws1 ::= [ \t\r\n]+
"#
    )
}

fn llguidance_lark(tag_dispatch: bool) -> String {
    let start = if tag_dispatch {
        "start: /[^`]*/ \"```smp\\n\" program \"```\""
    } else {
        "start: program"
    };
    format!(
        r#"// Schrimp (.smp) v0.5 llguidance Lark Grammar
{start}
program: mod_decl? use_decl* item*
mod_decl: "mod " IDENT ";"?
use_decl: "use " path ("::{{" IDENT ("," IDENT)* "}}")? ";"?
item: attr* (declare_item | spec_decl | test_decl | "pub "? (struct_decl | enum_decl | fn_decl))
attr: "@" IDENT ("(" attr_arg ("," attr_arg)* ")")?
attr_arg: (IDENT | STRING | NUMBER) (("=" | "<=" | ">=") (IDENT | STRING | NUMBER))?
declare_item: "declare " "pub "? (fn_sig ";"? | "struct " IDENT ";" | "enum " IDENT ";" | "const " IDENT ":" type_expr ";")
spec_decl: "sealed "? "spec " IDENT "{{" (fn_sig ";"?)* "}}"
struct_decl: "struct " IDENT "{{" (IDENT ":" type_expr ("," | ";")?)* (".." IDENT (":" type_expr)?)? "}}"
enum_decl: "enum " IDENT "{{" (IDENT ("(" type_expr ")")? ("," | ";")?)* "}}"
test_decl: "test " IDENT block
fn_decl: fn_sig block
fn_sig: "comptime "? "unsafe "? "gpu "? "fn " IDENT ("[" IDENT ("," IDENT)* "]")? "(" (param ("," param)*)? ")" ("-> "? type_expr)?
param: ("cap " | "mut " | "move " | "out ")? IDENT ":" type_expr
type_expr: ("[]" type_expr | "[" type_expr ";" (NUMBER | IDENT) "]" | IDENT ("[" type_expr ("," type_expr)* "]")?) "?"? ("!" type_expr)?
block: "{{" /[^}}]+/ "}}"
path: IDENT ("::" IDENT)*
IDENT: /[a-zA-Z_][a-zA-Z0-9_]*/
NUMBER: /0x[0-9a-fA-F_]+|[0-9][0-9_]*(\.[0-9_]+)?/
STRING: /"([^"\\]|\\[nrt\\"0])*"/
%ignore /[ \t\r\n]+/
"#
    )
}
