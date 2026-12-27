//! Writes a program as text again, short (`Compact`) or for people (`Human`). Reading the text back gives the same
//! program: `what_the_formatter_writes_is_read_as_the_same` in parser.rs.

use crate::ast::*;
use crate::lexer::{byte_text, lex_all};
use crate::parser::for_each;
use crate::span::Span;
use crate::typeck::closure_block;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmtMode {
    Compact,
    Human,
}

pub fn format_program(prog: &Program, mode: FmtMode) -> String {
    format_source(prog, "", mode)
}

/// The same, with the comments of `src`, the text that `prog` comes from. The compact form has none.
pub fn format_source(prog: &Program, src: &str, mode: FmtMode) -> String {
    let mut f = Formatter { mode, out: String::new(), indent: 0, src, comments: Default::default(), at: 0, no_struct: false };
    let mut head = Span::default();
    if mode == FmtMode::Human {
        let all = lex_all(src);
        f.comments = all.comments.into();
        // `mod name`
        head = Span::new(all.tokens[0].span.start, all.tokens.get(1).map_or(0, |t| t.span.end));
    }
    f.write_program(prog, head);
    f.out
}

/// `if`, `match`, a block or a closure: beside an operator they would take in what follows, or start a statement.
fn is_open(e: &Expr) -> bool {
    use ExprKind::*;
    matches!(e.kind, IfExpr { .. } | Match { .. } | Closure { .. } | Block(_) | Supervise { .. } | Comptime(_))
}

fn ends_open(e: &Expr) -> bool {
    is_open(e) || matches!(&e.kind, ExprKind::Binary(_, _, last) if ends_open(last))
}

/// `b'a'` is a number with its type, and both have the same place.
fn byte_of(e: &Expr) -> Option<u8> {
    match &e.kind {
        ExprKind::Cast(x, _) if x.span == e.span => match x.kind {
            ExprKind::Int(n) => u8::try_from(n).ok(),
            _ => None,
        },
        _ => None,
    }
}

fn is_cast(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Cast(..)) && byte_of(e).is_none()
}

/// Whether `a of b op c` (`first`) or `a op b of c` needs no brackets around the part with `of`. Leaving them out
/// must not change how it is read, by the compiler and by somebody who does not know the whole order of the
/// operators: `&`, `|`, `^`, shifts, and `&&` beside `||` keep theirs.
fn joins(of: BinOp, op: BinOp, first: bool) -> bool {
    use BinOp::*;
    let counts = |o| matches!(o, Add | Sub | Mul | Div | Mod);
    let compares = |o| matches!(o, Eq | Ne | Lt | Le | Gt | Ge);
    if of == op {
        return first && !compares(op) && !op.is_shift();
    }
    match op {
        And | Or => compares(of),
        _ if compares(op) => counts(of),
        _ => counts(op) && counts(of) && (of.binds() > op.binds() || first && of.binds() == op.binds()),
    }
}

fn is_word(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Fast BPE-approximating token counter for compactness benchmarking (cl100k/o200k-aligned).
pub fn estimate_bpe_tokens(src: &str) -> usize {
    let mut tokens = 0usize;
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' {
            // Leading indent runs typically pack ~4 spaces per token; inline single space merges with next word
            let start = i;
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            let run = i - start;
            if run > 1 {
                tokens += (run + 3) / 4;
            }
        } else if b == b'\n' || b == b'\r' {
            if b == b'\n' {
                tokens += 1;
            }
            i += 1;
        } else if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let len = i - start;
            // Short keywords/idents = 1 token; long camel/snake identifiers split ~1 token per 6 chars
            tokens += ((len + 5) / 6).max(1);
        } else {
            // Common 2-char operators merge into 1 token
            if i + 1 < bytes.len()
                && matches!(
                    (b, bytes[i + 1]),
                    (b':', b':')
                        | (b'.', b'.')
                        | (b'-', b'>')
                        | (b'=', b'>')
                        | (b'=', b'=')
                        | (b'!', b'=')
                        | (b'<', b'=')
                        | (b'>', b'=')
                        | (b'&', b'&')
                        | (b'|', b'|')
                        | (b'+', b'=')
                        | (b'-', b'=')
                )
            {
                i += 2;
            } else {
                i += 1;
            }
            tokens += 1;
        }
    }
    tokens
}

struct Formatter<'a> {
    mode: FmtMode,
    out: String,
    indent: usize,
    src: &'a str,
    /// Those not written yet.
    comments: std::collections::VecDeque<Span>,
    /// The end of what was written last, in `src`.
    at: usize,
    /// Between `if` and `{`: a struct literal needs brackets there.
    no_struct: bool,
}

impl Formatter<'_> {
    /// A new line for what stands at `span` in the source, after the comments and the empty line before it.
    fn line_for(&mut self, span: Span) {
        if self.mode == FmtMode::Compact {
            return;
        }
        self.comments_before(span.start);
        self.empty_line_before(span.start);
        self.nl();
        self.at = span.start;
    }

    /// One empty line where the source has any, but not at the start of a block.
    fn empty_line_before(&mut self, at: usize) {
        let between = self.src.get(self.at..at).unwrap_or("");
        if between.matches('\n').count() > 1 && !self.out.is_empty() && !self.out.ends_with(['{', '\n']) {
            self.out.push('\n');
        }
    }

    fn comments_before(&mut self, end: usize) {
        while self.comments.front().is_some_and(|c| c.start < end) {
            let Some(c) = self.comments.pop_front() else { return };
            let beside = self.src.get(self.at..c.start).is_some_and(|t| !t.contains('\n')) && self.at > 0;
            if beside && !self.out.is_empty() {
                self.out.push(' ');
            } else {
                self.empty_line_before(c.start);
                if !self.out.is_empty() {
                    self.nl();
                }
            }
            self.out.push_str(self.src[c.start..c.end].trim_end());
            self.at = self.at.max(c.end);
        }
    }

    /// `span` was written. A comment behind it stays on its line.
    fn wrote(&mut self, span: Span) {
        self.at = self.at.max(span.end);
        if let Some(c) = self.comments.front().filter(|c| c.start >= self.at) {
            let start = c.start;
            // Only `;` and `,` may stand between.
            if self.src.get(self.at..start).is_some_and(|t| t.chars().all(|c| " \t;,".contains(c))) {
                self.comments_before(start + 1);
            }
        }
    }

    /// Writes with `no_struct` set, and sets it back.
    fn with(&mut self, no_struct: bool, write: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.no_struct, no_struct);
        write(self);
        self.no_struct = before;
    }

    fn in_brackets(&mut self, needed: bool, e: &Expr) {
        if !needed {
            return self.write_expr(e);
        }
        self.out.push('(');
        self.with(false, |f| f.write_expr(e));
        self.out.push(')');
    }

    /// What stands before `.name`, `(..)`, `[..]` or `?`.
    fn write_base(&mut self, e: &Expr) {
        self.in_brackets(is_open(e) || is_cast(e) || matches!(e.kind, ExprKind::Unary(..) | ExprKind::Binary(..)), e);
    }

    /// Between `if`, `while`, `match`, `in`, `req` and the like and the `{`.
    fn write_head(&mut self, e: &Expr) {
        self.with(true, |f| f.write_expr(e));
    }

    fn nl(&mut self) {
        if self.mode == FmtMode::Human {
            self.out.push('\n');
            for _ in 0..self.indent {
                self.out.push_str("  ");
            }
        }
    }

    fn sp(&mut self) {
        if self.mode == FmtMode::Human {
            self.out.push(' ');
        }
    }

    fn write_program(&mut self, prog: &Program, head: Span) {
        if let Some(m) = &prog.mod_name {
            self.lines_above(head.start);
            self.out.push_str("mod ");
            self.out.push_str(m);
            self.out.push(';');
            if self.mode == FmtMode::Human {
                self.wrote(head);
                self.out.push('\n');
            }
        }
        for u in &prog.uses {
            self.lines_above(u.span.start);
            self.out.push_str("use ");
            self.out.push_str(&u.path.join("::"));
            if u.wildcard {
                self.out.push_str("::*");
            } else if !u.names.is_empty() {
                self.out.push_str("::{");
                self.out.push_str(&u.names.join(if self.mode == FmtMode::Compact { "," } else { ", " }));
                self.out.push('}');
            }
            self.out.push(';');
            if self.mode == FmtMode::Human {
                self.wrote(u.span);
                self.out.push('\n');
            }
        }
        if self.mode == FmtMode::Human && (prog.mod_name.is_some() || !prog.uses.is_empty()) {
            self.out.push('\n');
        }
        for (i, item) in prog.items.iter().enumerate() {
            let (from, to) = (item_start(item), item_span(item));
            if i > 0 {
                if self.mode == FmtMode::Human {
                    self.out.push_str("\n\n");
                } else {
                    self.out.push('\n');
                }
            }
            self.lines_above(from);
            self.write_item(item);
            self.wrote(to);
        }
        if self.mode == FmtMode::Human {
            self.comments_before(usize::MAX);
            self.out.push('\n');
        }
    }

    /// The comments above an item, each on its line, with the empty lines between them.
    fn lines_above(&mut self, end: usize) {
        let mut last: Option<usize> = None;
        while self.comments.front().is_some_and(|c| c.start < end) {
            let Some(c) = self.comments.pop_front() else { return };
            if let Some(at) = last {
                let lines = self.src[at..c.start].matches('\n').count();
                self.out.push_str(if lines > 1 { "\n\n" } else { "\n" });
            }
            self.out.push_str(self.src[c.start..c.end].trim_end());
            last = Some(c.end);
        }
        if let Some(at) = last {
            let lines = self.src.get(at..end).unwrap_or("").matches('\n').count();
            self.out.push_str(if lines > 1 { "\n\n" } else { "\n" });
        }
        self.at = end;
    }

    fn write_one_attr(&mut self, a: &Attr) {
        self.out.push('@');
        self.out.push_str(&a.name);
        if !a.args.is_empty() {
            self.out.push('(');
            for (i, arg) in a.args.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                    self.sp();
                }
                if let Some(k) = &arg.key {
                    self.out.push_str(k);
                    if !arg.value.starts_with("<=") && !arg.value.starts_with(">=") {
                        self.out.push('=');
                    }
                }
                let sign = if arg.value.starts_with("<=") || arg.value.starts_with(">=") { 2 } else { 0 };
                let (sign, value) = arg.value.split_at(sign);
                self.out.push_str(sign);
                let number = value.parse::<u64>().is_ok_and(|n| n.to_string() == value)
                    || value.contains('.') && value.parse::<f64>().is_ok_and(|x| x.to_string() == value);
                let plain = !arg.is_str && (is_word(value) || number);
                self.out.push_str(&if plain { value.to_string() } else { quoted(value) });
            }
            self.out.push(')');
        }
    }

    fn write_attrs(&mut self, attrs: &[Attr]) {
        for a in attrs {
            self.write_one_attr(a);
            if a.args.is_empty() && self.mode == FmtMode::Compact {
                self.out.push(' ');
            }
            if self.mode == FmtMode::Human {
                self.nl();
            }
        }
    }

    fn write_inline_attrs(&mut self, attrs: &[Attr]) {
        for a in attrs {
            self.write_one_attr(a);
            if self.mode == FmtMode::Human || a.args.is_empty() {
                self.out.push(' ');
            }
        }
    }

    fn write_type_params(&mut self, tps: &[TypeParam]) {
        if tps.is_empty() {
            return;
        }
        self.out.push('[');
        for (i, tp) in tps.iter().enumerate() {
            if i > 0 {
                self.out.push(',');
                self.sp();
            }
            self.out.push_str(&tp.name);
            if !tp.bounds.is_empty() {
                self.out.push(':');
                self.sp();
                for (bi, b) in tp.bounds.iter().enumerate() {
                    if bi > 0 {
                        self.sp();
                        self.out.push('+');
                        self.sp();
                    }
                    self.out.push_str(b);
                }
            }
        }
        self.out.push(']');
    }

    fn write_item(&mut self, item: &Item) {
        match item {
            Item::Const(c) => {
                if c.is_pub {
                    self.out.push_str("pub ");
                }
                self.out.push_str("const ");
                self.out.push_str(&c.name);
                self.out.push(':');
                self.sp();
                self.out.push_str(&c.ty.format());
                self.sp();
                self.out.push('=');
                self.sp();
                self.write_expr(&c.value);
                self.out.push(';');
            }
            Item::Struct(s) => {
                self.write_attrs(&s.attrs);
                if s.is_pub {
                    self.out.push_str("pub ");
                }
                self.out.push_str("struct ");
                self.out.push_str(&s.name);
                self.write_type_params(&s.type_params);
                self.sp();
                self.out.push('{');
                if self.mode == FmtMode::Human {
                    self.indent += 1;
                }
                for (i, field) in s.fields.iter().enumerate() {
                    if self.mode == FmtMode::Human {
                        self.line_for(field.span);
                    } else if i > 0 {
                        self.out.push(',');
                    }
                    self.write_inline_attrs(&field.attrs);
                    self.out.push_str(&field.name);
                    self.out.push(':');
                    self.sp();
                    self.out.push_str(&field.ty.format());
                    if self.mode == FmtMode::Human {
                        self.out.push(',');
                        self.wrote(field.span);
                    }
                }
                if let Some(rest) = &s.open_rest {
                    if self.mode == FmtMode::Human {
                        self.nl();
                    } else if !s.fields.is_empty() {
                        self.out.push(',');
                    }
                    self.out.push_str("..");
                    self.out.push_str(&rest.name);
                    if let Some(vt) = &rest.val_ty {
                        self.out.push(':');
                        self.sp();
                        self.out.push_str(&vt.format());
                    }
                }
                if self.mode == FmtMode::Human {
                    self.indent -= 1;
                    self.nl();
                }
                self.out.push('}');
                for inv in &s.invariants {
                    self.out.push_str(" inv ");
                    if let Some(lbl) = &inv.label {
                        self.out.push_str(lbl);
                        self.out.push_str(": ");
                    }
                    self.write_head(&inv.expr);
                }
            }
            Item::Enum(e) => {
                self.write_attrs(&e.attrs);
                if e.is_pub {
                    self.out.push_str("pub ");
                }
                self.out.push_str("enum ");
                self.out.push_str(&e.name);
                self.write_type_params(&e.type_params);
                self.sp();
                self.out.push('{');
                self.sp();
                for (i, v) in e.variants.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                        self.sp();
                    }
                    self.write_inline_attrs(&v.attrs);
                    self.out.push_str(&v.name);
                    if let Some(p) = &v.payload {
                        self.out.push('(');
                        self.out.push_str(&p.format());
                        self.out.push(')');
                    }
                }
                self.sp();
                self.out.push('}');
            }
            Item::Spec(sp) => {
                if sp.is_sealed {
                    self.out.push_str("sealed ");
                }
                self.out.push_str("spec ");
                self.out.push_str(&sp.name);
                self.sp();
                self.out.push('{');
                if self.mode == FmtMode::Human {
                    self.indent += 1;
                }
                for (i, sig) in sp.sigs.iter().enumerate() {
                    if self.mode == FmtMode::Human {
                        self.nl();
                    } else if i > 0 {
                        self.out.push(';');
                    }
                    self.write_fn_sig(sig);
                }
                if self.mode == FmtMode::Human {
                    self.indent -= 1;
                    self.nl();
                }
                self.out.push('}');
            }
            Item::PluginInterface(pi) => {
                self.out.push_str("plugin interface ");
                self.out.push_str(&pi.name);
                self.sp();
                self.out.push('{');
                if self.mode == FmtMode::Human {
                    self.indent += 1;
                }
                for (i, sig) in pi.sigs.iter().enumerate() {
                    if self.mode == FmtMode::Human {
                        self.nl();
                    } else if i > 0 {
                        self.out.push(';');
                    }
                    self.write_fn_sig(sig);
                }
                if self.mode == FmtMode::Human {
                    self.indent -= 1;
                    self.nl();
                }
                self.out.push('}');
            }
            Item::Fn(f) => {
                self.write_fn_sig(&f.sig);
                self.sp();
                self.write_block(&f.body);
            }
            Item::Test(t) => {
                self.write_attrs(&t.attrs);
                self.out.push_str("test ");
                self.out.push_str(&t.name);
                self.sp();
                self.write_block(&t.body);
            }
            Item::ExternC { header, .. } => {
                self.out.push_str(&format!("extern \"c\" {:?};", header));
            }
            Item::Declare(d) => match d {
                DeclareItem::Fn(sig) => {
                    self.write_attrs(&sig.attrs);
                    self.out.push_str("declare ");
                    self.write_fn_sig(&FnSig { attrs: Vec::new(), ..sig.clone() });
                    self.out.push(';');
                }
                DeclareItem::Struct { attrs, is_pub, name, type_params, fields, .. } => {
                    self.write_attrs(attrs);
                    self.out.push_str("declare ");
                    if *is_pub { self.out.push_str("pub "); }
                    self.out.push_str("struct ");
                    self.out.push_str(name);
                    self.write_type_params(type_params);
                    if let Some(fs) = fields {
                        self.sp();
                        self.out.push('{');
                        for (i, field) in fs.iter().enumerate() {
                            if i > 0 { self.out.push(','); self.sp(); }
                            self.write_inline_attrs(&field.attrs);
                            self.out.push_str(&field.name);
                            self.out.push(':');
                            self.sp();
                            self.out.push_str(&field.ty.format());
                        }
                        self.out.push('}');
                    } else {
                        self.out.push(';');
                    }
                }
                DeclareItem::Enum { attrs, is_pub, name, type_params, variants, .. } => {
                    self.write_attrs(attrs);
                    self.out.push_str("declare ");
                    if *is_pub { self.out.push_str("pub "); }
                    self.out.push_str("enum ");
                    self.out.push_str(name);
                    self.write_type_params(type_params);
                    if let Some(vs) = variants {
                        self.sp();
                        self.out.push('{');
                        for (i, v) in vs.iter().enumerate() {
                            if i > 0 { self.out.push(','); self.sp(); }
                            self.write_inline_attrs(&v.attrs);
                            self.out.push_str(&v.name);
                            if let Some(p) = &v.payload {
                                self.out.push('(');
                                self.out.push_str(&p.format());
                                self.out.push(')');
                            }
                        }
                        self.out.push('}');
                    } else {
                        self.out.push(';');
                    }
                }
                DeclareItem::Const { is_pub, name, ty, .. } => {
                    self.out.push_str("declare ");
                    if *is_pub { self.out.push_str("pub "); }
                    self.out.push_str("const ");
                    self.out.push_str(name);
                    self.out.push(':');
                    self.sp();
                    self.out.push_str(&ty.format());
                    self.out.push(';');
                }
            },
        }
    }

    fn write_fn_sig(&mut self, sig: &FnSig) {
        self.write_attrs(&sig.attrs);
        if sig.is_pub {
            self.out.push_str("pub ");
        }
        if sig.is_comptime {
            self.out.push_str("comptime ");
        }
        if sig.is_unsafe {
            self.out.push_str("unsafe ");
        }
        if sig.is_gpu {
            self.out.push_str("gpu ");
        }
        self.out.push_str("fn ");
        self.out.push_str(&sig.name);
        self.write_type_params(&sig.type_params);
        self.out.push('(');
        for (i, p) in sig.params.iter().enumerate() {
            if i > 0 {
                self.out.push(',');
                self.sp();
            }
            if p.mode != ParamMode::Read {
                self.out.push_str(p.mode.as_kw());
                self.out.push(' ');
            }
            self.out.push_str(&p.name);
            self.out.push(':');
            self.sp();
            self.out.push_str(&p.ty.format());
        }
        self.out.push(')');
        if sig.ret != TypeExpr::Void {
            if self.mode == FmtMode::Human {
                self.out.push(' ');
            }
            self.out.push_str(&sig.ret.format());
        }
        for c in &sig.contracts {
            self.out.push(' ');
            self.out.push_str(c.kind.as_kw());
            self.out.push(' ');
            if let Some(lbl) = &c.label {
                self.out.push_str(lbl);
                self.out.push_str(": ");
            }
            if c.kind == ContractKind::Decreases && !c.extra_exprs.is_empty() {
                self.out.push('(');
                self.write_head(&c.expr);
                for ex in &c.extra_exprs {
                    self.out.push(',');
                    self.sp();
                    self.write_head(ex);
                }
                self.out.push(')');
            } else {
                self.write_head(&c.expr);
            }
        }
    }

    fn write_block(&mut self, blk: &Block) {
        self.with(false, |f| f.write_statements(blk));
    }

    fn write_statements(&mut self, blk: &Block) {
        self.out.push('{');
        self.indent += 1;
        self.at = self.at.max(blk.span.start + 1);
        let from = self.out.len();
        let total = blk.stmts.len() + usize::from(blk.tail.is_some());
        for (i, st) in blk.stmts.iter().enumerate() {
            let span = stmt_span(st);
            self.line_for(span);
            self.write_stmt(st, i + 1 < total);
            self.wrote(span);
        }
        if let Some(tail) = &blk.tail {
            self.line_for(tail.span);
            self.write_expr(tail);
            self.wrote(tail.span);
        }
        if self.mode == FmtMode::Human {
            self.comments_before(blk.span.end);
        }
        self.indent -= 1;
        if self.out.len() > from {
            self.nl();
        }
        self.out.push('}');
        self.at = self.at.max(blk.span.end);
    }

    fn write_loop_invariants(&mut self, invariants: &[Contract]) {
        for inv in invariants {
            self.out.push_str(" inv ");
            if let Some(lbl) = &inv.label {
                self.out.push_str(lbl);
                self.out.push_str(": ");
            }
            self.write_head(&inv.expr);
        }
    }

    fn write_loop_attr(&mut self, lanes: Option<Span>) {
        if lanes.is_some() {
            self.out.push_str("@lanes");
            if self.mode == FmtMode::Human { self.nl() } else { self.out.push(' ') }
        }
    }

    fn write_stmt(&mut self, st: &Stmt, need_semi_compact: bool) {
        if let Some(each) = for_each(st) {
            self.write_loop_attr(each.lanes);
            self.out.push_str("for ");
            if let Some(index) = each.index {
                self.out.push_str(index);
                self.out.push(',');
                self.sp();
            }
            if each.is_mut {
                self.out.push_str("mut ");
            }
            self.out.push_str(each.var);
            self.out.push_str(if each.takes { " in move " } else { " in " });
            self.write_head(each.list);
            self.write_loop_invariants(each.invariants);
            self.sp();
            let body = Block { stmts: each.body.stmts[1..].to_vec(), ..each.body.clone() };
            self.write_block(&body);
            return;
        }
        match st {
            Stmt::Const(c) => {
                self.out.push_str("const ");
                self.out.push_str(&c.name);
                self.out.push(':');
                self.sp();
                self.out.push_str(&c.ty.format());
                self.sp();
                self.out.push('=');
                self.sp();
                self.write_expr(&c.value);
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            Stmt::Let {
                is_mut,
                is_ghost,
                name,
                ty,
                value,
                ..
            } => {
                if let Some((ArmForm::LetElse, from, first, other)) = short_match(value) {
                    self.write_let_head("let ", &first.pattern, from);
                    self.out.push_str(" else");
                    self.sp();
                    self.write_block(other);
                    if self.mode == FmtMode::Human || need_semi_compact {
                        self.out.push(';');
                    }
                    return;
                }
                if *is_ghost {
                    self.out.push_str("ghost ");
                }
                self.out.push_str(if *is_mut { "let mut " } else { "let " });
                self.out.push_str(name);
                if let Some(t) = ty {
                    self.out.push(':');
                    self.sp();
                    self.out.push_str(&t.format());
                }
                self.sp();
                self.out.push('=');
                self.sp();
                self.write_expr(value);
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                self.write_expr(target);
                self.sp();
                self.out.push_str(op.as_str());
                self.sp();
                self.write_expr(value);
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.out.push_str("if ");
                self.write_head(cond);
                self.sp();
                self.write_block(then_blk);
                if let Some(eb) = else_blk {
                    self.write_else(eb, true);
                }
            }
            Stmt::GhostBlock { body, .. } => {
                self.out.push_str("ghost ");
                self.write_block(body);
            }
            Stmt::While { body: Block { tail: Some(t), .. }, .. } if matches!(short_match(t), Some((ArmForm::WhileLet, ..))) => {
                let Some((_, from, first, _)) = short_match(t) else { return };
                self.write_let_head("while let ", &first.pattern, from);
                self.sp();
                self.write_expr(&first.body);
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                self.out.push_str("while ");
                self.write_head(cond);
                self.write_loop_invariants(invariants);
                if !decreases.is_empty() {
                    self.out.push_str(" decreases ");
                    if decreases.len() == 1 {
                        self.write_head(&decreases[0]);
                    } else {
                        self.out.push('(');
                        for (i, d) in decreases.iter().enumerate() {
                            if i > 0 { self.out.push(','); self.sp(); }
                            self.write_head(d);
                        }
                        self.out.push(')');
                    }
                }
                self.sp();
                self.write_block(body);
            }
            Stmt::ForRange {
                lanes,
                var,
                start,
                end,
                inclusive,
                invariants,
                body,
                ..
            } => {
                self.write_loop_attr(*lanes);
                self.out.push_str("for ");
                self.out.push_str(var);
                self.out.push_str(" in ");
                self.write_head(start);
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                self.write_head(end);
                self.write_loop_invariants(invariants);
                self.sp();
                self.write_block(body);
            }
            Stmt::Ret { value, .. } => {
                self.out.push_str("ret");
                if let Some(v) = value {
                    self.out.push(' ');
                    self.write_expr(v);
                }
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            Stmt::Break(_) => {
                self.out.push_str("break");
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            Stmt::Cont(_) => {
                self.out.push_str("cont");
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
            }
            // Without the `;` the last one would be the value of the block.
            Stmt::Expr(e) => {
                self.write_expr(e);
                self.out.push(';');
            }
        }
    }

    fn write_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Int(v) => self.out.push_str(&v.to_string()),
            ExprKind::Float(v) => {
                let s = format!("{}", v);
                self.out.push_str(&s);
                if !s.contains('.') && !s.contains('e') {
                    self.out.push_str(".0");
                }
            }
            ExprKind::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
            ExprKind::Str(s) => self.out.push_str(&quoted(s)),
            ExprKind::Ident(s) => self.out.push_str(s),
            ExprKind::Path(segs) => self.out.push_str(&segs.join("::")),
            ExprKind::Unary(op, inner) => {
                self.out.push(match op {
                    UnOp::Neg => '-',
                    UnOp::Not => '!',
                });
                self.in_brackets(is_open(inner) || is_cast(inner) || matches!(inner.kind, ExprKind::Binary(..)), inner);
            }
            ExprKind::Binary(op, l, r) => {
                self.in_brackets(ends_open(l) || matches!(l.kind, ExprKind::Binary(of, ..) if !joins(of, *op, true)), l);
                self.sp();
                self.out.push_str(op.as_str());
                self.sp();
                self.in_brackets(matches!(r.kind, ExprKind::Binary(of, ..) if !joins(of, *op, false)), r);
            }
            ExprKind::Cast(inner, ty) => {
                if let Some(b) = byte_of(expr) {
                    return self.out.push_str(&byte_text(b));
                }
                self.in_brackets(is_open(inner) || matches!(inner.kind, ExprKind::Binary(..)), inner);
                self.out.push_str(" as ");
                self.out.push_str(&ty.format());
            }
            ExprKind::Call { callee, args } => {
                self.write_base(callee);
                self.write_call_args(args);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => {
                self.write_base(receiver);
                self.out.push('.');
                self.out.push_str(method);
                self.write_call_args(args);
            }
            ExprKind::Field(base, f) => {
                self.write_base(base);
                self.out.push('.');
                self.out.push_str(f);
            }
            ExprKind::Index(base, idx) => {
                self.write_base(base);
                self.out.push('[');
                self.with(false, |f| f.write_expr(idx));
                self.out.push(']');
            }
            ExprKind::IndexOr { base, key, default } => {
                self.write_base(base);
                self.out.push('[');
                self.with(false, |f| f.write_expr(key));
                self.out.push(',');
                self.sp();
                self.out.push_str("default:");
                self.sp();
                self.with(false, |f| f.write_expr(default));
                self.out.push(']');
            }
            ExprKind::SliceIndex { base, args } => {
                self.write_base(base);
                self.out.push('[');
                let no_struct = std::mem::replace(&mut self.no_struct, false);
                for (i, a) in args.iter().enumerate() {
                    if i > 0 { self.out.push(','); self.sp(); }
                    match a {
                        SliceArg::Index(e) => self.write_expr(e),
                        SliceArg::Range { start, end, step, inclusive, .. } => {
                            if let Some(s) = start { self.write_expr(s); }
                            if start.is_none() && end.is_none() && step.is_some() {
                                self.out.push_str("::");
                                self.write_expr(step.as_ref().unwrap());
                            } else {
                                self.out.push_str(if *inclusive { "..=" } else { ".." });
                                if let Some(e) = end { self.write_expr(e); }
                                if let Some(st) = step {
                                    self.out.push(':');
                                    self.write_expr(st);
                                }
                            }
                        }
                    }
                }
                self.no_struct = no_struct;
                self.out.push(']');
            }
            ExprKind::StructLit { .. } if self.no_struct => self.in_brackets(true, expr),
            ExprKind::StructLit { name, fields, rest } => {
                self.out.push_str(name);
                self.sp();
                self.out.push('{');
                let inside = !fields.is_empty() || rest.is_some();
                if inside {
                    self.sp();
                }
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                        self.sp();
                    }
                    self.out.push_str(k);
                    self.out.push(':');
                    self.sp();
                    self.write_expr(v);
                }
                if let Some(r) = rest {
                    if !fields.is_empty() {
                        self.out.push(',');
                        self.sp();
                    }
                    self.out.push_str("..");
                    self.write_expr(r);
                }
                if inside {
                    self.sp();
                }
                self.out.push('}');
            }
            ExprKind::Repeat(x, n) => {
                self.out.push('[');
                self.with(false, |f| f.write_expr(x));
                self.out.push(';');
                self.sp();
                self.out.push_str(&n.format());
                self.out.push(']');
            }
            ExprKind::ArrayLit(elems) => {
                self.out.push('[');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                        self.sp();
                    }
                    self.with(false, |f| f.write_expr(e));
                }
                self.out.push(']');
            }
            ExprKind::IfExpr {
                cond,
                then_blk,
                else_blk,
            } => {
                self.out.push_str("if ");
                self.write_head(cond);
                self.sp();
                self.write_block(then_blk);
                self.write_else(else_blk, false);
            }
            ExprKind::Match { .. } if short_match(expr).is_some() => {
                let Some((_, from, first, other)) = short_match(expr) else { return };
                self.write_let_head("if let ", &first.pattern, from);
                self.sp();
                self.write_expr(&first.body);
                // Without an `else` it has no place in the text.
                if other.span.start < other.span.end {
                    // The block of an `else if` is no larger than what is in it.
                    self.write_else(other, other.stmts.first().is_some_and(|s| stmt_span(s) == other.span));
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.out.push_str("match ");
                self.write_head(scrutinee);
                self.sp();
                self.out.push('{');
                self.indent += 1;
                for (i, a) in arms.iter().enumerate() {
                    if self.mode == FmtMode::Human {
                        self.line_for(a.span);
                    } else if i > 0 {
                        self.out.push(',');
                    }
                    self.write_pattern(&a.pattern);
                    if let Some(c) = &a.cond {
                        self.out.push_str(if self.out.ends_with(' ') { "if " } else { " if " });
                        self.with(false, |f| f.write_expr(c));
                        self.sp();
                    }
                    self.out.push_str("=>");
                    self.sp();
                    self.with(false, |f| match &a.body.kind {
                        // `=> break`, written without braces.
                        ExprKind::Block(Block { stmts, tail: None, span }) if matches!(&stmts[..], [only] if stmt_span(only) == *span) => {
                            f.write_stmt(&stmts[0], false);
                            if f.out.ends_with(';') {
                                f.out.pop();
                            }
                        }
                        _ => f.write_expr(&a.body),
                    });
                    if self.mode == FmtMode::Human {
                        self.out.push(',');
                        self.wrote(a.span);
                    }
                }
                if self.mode == FmtMode::Human {
                    self.comments_before(expr.span.end);
                }
                self.indent -= 1;
                self.nl();
                self.out.push('}');
            }
            ExprKind::Supervise { body, on_err } => {
                self.out.push_str("supervise");
                self.sp();
                self.write_block(body);
                if let Some(fb) = on_err {
                    self.sp();
                    self.out.push_str("on_err");
                    self.sp();
                    self.write_block(fb);
                }
            }
            ExprKind::Comptime(blk) => {
                self.out.push_str("comptime");
                self.sp();
                self.write_block(blk);
            }
            ExprKind::Block(blk) => {
                self.write_block(blk);
            }
            ExprKind::Closure { params, body } => {
                self.out.push('|');
                self.out.push_str(&params.join(if self.mode == FmtMode::Compact { "," } else { ", " }));
                self.out.push('|');
                self.sp();
                match closure_block(body) {
                    Some(b) => self.write_block(b),
                    None => self.with(false, |f| f.write_expr(body)),
                }
            }
            ExprKind::Try(inner) => {
                self.write_base(inner);
                self.out.push('?');
            }
        }
    }

    /// With the space behind it. `10..` needs one, or the `=` that follows would belong to it.
    fn write_pattern(&mut self, p: &Pattern) {
        self.out.push_str(&pattern_text(p, self.mode));
        if self.out.ends_with("..") { self.out.push(' ') } else { self.sp() }
    }

    /// `if let P = x`
    fn write_let_head(&mut self, words: &str, pattern: &Pattern, from: &Expr) {
        self.out.push_str(words);
        self.write_pattern(pattern);
        self.out.push('=');
        self.sp();
        self.write_head(from);
    }

    /// `else { .. }`, or `else if ..` where nothing else is in the block. `joins`: also if that is a statement.
    fn write_else(&mut self, b: &Block, joins: bool) {
        self.sp();
        self.out.push_str("else");
        match (&b.stmts[..], &b.tail) {
            ([st @ Stmt::If { .. }], None) if joins => {
                self.out.push(' ');
                self.write_stmt(st, false);
            }
            ([], Some(t)) if matches!(t.kind, ExprKind::IfExpr { .. }) || matches!(short_match(t), Some((ArmForm::IfLet, ..))) => {
                self.out.push(' ');
                self.write_expr(t);
            }
            _ => {
                self.sp();
                self.write_block(b);
            }
        }
    }

    fn write_call_args(&mut self, args: &[CallArg]) {
        self.out.push('(');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                self.out.push(',');
                self.sp();
            }
            if a.mode != ParamMode::Read {
                self.out.push_str(a.mode.as_kw());
                self.out.push(' ');
            }
            self.with(false, |f| f.write_expr(&a.expr));
        }
        self.out.push(')');
    }
}

/// A pattern as it is written in a program.
pub fn pattern_text(p: &Pattern, mode: FmtMode) -> String {
    let end = |p: &Option<Box<Pattern>>| p.as_ref().map(|p| pattern_text(p, mode)).unwrap_or_default();
    match &p.kind {
        PatternKind::Wildcard => "_".to_string(),
        PatternKind::Int(n) => n.to_string(),
        PatternKind::Byte(b) => byte_text(*b),
        PatternKind::Bool(b) => b.to_string(),
        PatternKind::Str(s) => quoted(s),
        PatternKind::Range { from, to, inclusive } => format!("{}{}{}", end(from), if *inclusive { "..=" } else { ".." }, end(to)),
        PatternKind::Name(n) => n.clone(),
        PatternKind::Variant { enum_name, variant, of } => {
            let path = enum_name.as_ref().map(|n| format!("{}::", n)).unwrap_or_default();
            let of = of.as_ref().map(|p| format!("({})", pattern_text(p, mode))).unwrap_or_default();
            format!("{}{}{}", path, variant, of)
        }
        PatternKind::Any(all) => {
            let all: Vec<String> = all.iter().map(|p| pattern_text(p, mode)).collect();
            all.join(if mode == FmtMode::Compact { "|" } else { " | " })
        }
    }
}

/// The parts of a `match` that was written as `if let`, `while let` or `let .. else`: what is looked at, the arm
/// for the pattern, and the block for all else.
fn short_match(e: &Expr) -> Option<(ArmForm, &Expr, &MatchArm, &Block)> {
    let ExprKind::Match { scrutinee, arms } = &e.kind else { return None };
    match &arms[..] {
        [first, MatchArm { form, body: Expr { kind: ExprKind::Block(other), .. }, .. }] if *form != ArmForm::Arm => {
            Some((*form, scrutinee, first, other))
        }
        _ => None,
    }
}

fn item_span(item: &Item) -> Span {
    match item {
        Item::Const(c) => c.span,
        Item::Struct(s) => s.span,
        Item::Enum(e) => e.span,
        Item::Spec(s) => s.span,
        Item::PluginInterface(p) => p.span,
        Item::Fn(f) => f.span,
        Item::Test(t) => t.span,
        Item::ExternC { span, .. } => *span,
        Item::Declare(d) => match d {
            DeclareItem::Fn(sig) => sig.span,
            DeclareItem::Struct { span, .. } | DeclareItem::Enum { span, .. } | DeclareItem::Const { span, .. } => *span,
        },
    }
}

/// Where its first attribute begins, or the item.
fn item_start(item: &Item) -> usize {
    let attrs = match item {
        Item::Struct(s) => &s.attrs[..],
        Item::Enum(e) => &e.attrs,
        Item::Fn(f) => &f.sig.attrs,
        Item::Test(t) => &t.attrs,
        Item::Declare(DeclareItem::Fn(sig)) => &sig.attrs,
        Item::Declare(DeclareItem::Struct { attrs, .. } | DeclareItem::Enum { attrs, .. }) => attrs,
        _ => &[],
    };
    attrs.iter().map(|a| a.span.start).chain([item_span(item).start]).min().unwrap_or(0)
}

pub fn stmt_span(st: &Stmt) -> Span {
    match st {
        Stmt::Const(c) => c.span,
        Stmt::Let { span, .. }
        | Stmt::GhostBlock { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForRange { span, .. }
        | Stmt::Ret { span, .. }
        | Stmt::Break(span)
        | Stmt::Cont(span) => *span,
        Stmt::Expr(e) => e.span,
    }
}
