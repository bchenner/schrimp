use crate::ast::*;
use crate::parser::for_each;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmtMode {
    Compact,
    Human,
}

pub fn format_program(prog: &Program, mode: FmtMode) -> String {
    let mut f = Formatter {
        mode,
        out: String::new(),
        indent: 0,
    };
    f.write_program(prog);
    f.out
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

struct Formatter {
    mode: FmtMode,
    out: String,
    indent: usize,
}

impl Formatter {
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

    fn write_program(&mut self, prog: &Program) {
        if let Some(m) = &prog.mod_name {
            self.out.push_str("mod ");
            self.out.push_str(m);
            self.out.push(';');
            if self.mode == FmtMode::Human {
                self.out.push('\n');
            }
        }
        for u in &prog.uses {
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
                self.out.push('\n');
            }
        }
        if self.mode == FmtMode::Human && (prog.mod_name.is_some() || !prog.uses.is_empty()) {
            self.out.push('\n');
        }
        for (i, item) in prog.items.iter().enumerate() {
            if i > 0 {
                if self.mode == FmtMode::Human {
                    self.out.push_str("\n\n");
                } else {
                    self.out.push('\n');
                }
            }
            self.write_item(item);
        }
        if self.mode == FmtMode::Human {
            self.out.push('\n');
        }
    }

    fn write_attrs(&mut self, attrs: &[Attr]) {
        for a in attrs {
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
                    self.out.push_str(&arg.value);
                }
                self.out.push(')');
            }
            if self.mode == FmtMode::Human {
                self.nl();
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
                        self.nl();
                    } else if i > 0 {
                        self.out.push(',');
                    }
                    self.out.push_str(&field.name);
                    self.out.push(':');
                    self.sp();
                    self.out.push_str(&field.ty.format());
                    if self.mode == FmtMode::Human {
                        self.out.push(',');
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
                    self.write_expr(&inv.expr);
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
                for (i, v) in e.variants.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                        self.sp();
                    }
                    self.out.push_str(&v.name);
                    if let Some(p) = &v.payload {
                        self.out.push('(');
                        self.out.push_str(&p.format());
                        self.out.push(')');
                    }
                }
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
                    self.out.push_str("declare ");
                    self.write_fn_sig(sig);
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
                self.write_expr(&c.expr);
                for ex in &c.extra_exprs {
                    self.out.push(',');
                    self.sp();
                    self.write_expr(ex);
                }
                self.out.push(')');
            } else {
                self.write_expr(&c.expr);
            }
        }
    }

    fn write_block(&mut self, blk: &Block) {
        self.out.push('{');
        if self.mode == FmtMode::Human {
            self.indent += 1;
        }
        let total = blk.stmts.len() + usize::from(blk.tail.is_some());
        for (i, st) in blk.stmts.iter().enumerate() {
            if self.mode == FmtMode::Human {
                self.nl();
            }
            self.write_stmt(st, i + 1 < total);
        }
        if let Some(tail) = &blk.tail {
            if self.mode == FmtMode::Human {
                self.nl();
            }
            self.write_expr(tail);
        }
        if self.mode == FmtMode::Human {
            self.indent -= 1;
            self.nl();
        }
        self.out.push('}');
    }

    fn write_loop_invariants(&mut self, invariants: &[Contract]) {
        for inv in invariants {
            self.out.push_str(" inv ");
            if let Some(lbl) = &inv.label {
                self.out.push_str(lbl);
                self.out.push_str(": ");
            }
            self.write_expr(&inv.expr);
        }
    }

    fn write_stmt(&mut self, st: &Stmt, need_semi_compact: bool) {
        if let Some(each) = for_each(st) {
            self.out.push_str("for ");
            self.out.push_str(each.var);
            self.out.push_str(" in ");
            self.write_expr(each.list);
            self.write_loop_invariants(each.invariants);
            self.sp();
            let body = Block { stmts: each.body.stmts[1..].to_vec(), ..each.body.clone() };
            self.write_block(&body);
            return;
        }
        match st {
            Stmt::Let {
                is_mut,
                is_ghost,
                name,
                ty,
                value,
                ..
            } => {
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
                self.write_expr(cond);
                self.sp();
                self.write_block(then_blk);
                if let Some(eb) = else_blk {
                    self.sp();
                    self.out.push_str("else");
                    self.sp();
                    self.write_block(eb);
                }
            }
            Stmt::GhostBlock { body, .. } => {
                self.out.push_str("ghost ");
                self.write_block(body);
            }
            Stmt::While { cond, invariants, decreases, body, .. } => {
                self.out.push_str("while ");
                self.write_expr(cond);
                self.write_loop_invariants(invariants);
                if !decreases.is_empty() {
                    self.out.push_str(" decreases ");
                    if decreases.len() == 1 {
                        self.write_expr(&decreases[0]);
                    } else {
                        self.out.push('(');
                        for (i, d) in decreases.iter().enumerate() {
                            if i > 0 { self.out.push(','); self.sp(); }
                            self.write_expr(d);
                        }
                        self.out.push(')');
                    }
                }
                self.sp();
                self.write_block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                inclusive,
                invariants,
                body,
                ..
            } => {
                self.out.push_str("for ");
                self.out.push_str(var);
                self.out.push_str(" in ");
                self.write_expr(start);
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                self.write_expr(end);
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
            Stmt::Expr(e) => {
                self.write_expr(e);
                if self.mode == FmtMode::Human || need_semi_compact {
                    self.out.push(';');
                }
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
            ExprKind::Str(s) => {
                self.out.push('"');
                for ch in s.chars() {
                    match ch {
                        '"' => self.out.push_str("\\\""),
                        '\\' => self.out.push_str("\\\\"),
                        '\n' => self.out.push_str("\\n"),
                        '\t' => self.out.push_str("\\t"),
                        c => self.out.push(c),
                    }
                }
                self.out.push('"');
            }
            ExprKind::Ident(s) => self.out.push_str(s),
            ExprKind::Path(segs) => self.out.push_str(&segs.join("::")),
            ExprKind::Unary(op, inner) => {
                self.out.push(match op {
                    UnOp::Neg => '-',
                    UnOp::Not => '!',
                });
                self.write_expr(inner);
            }
            ExprKind::Binary(op, l, r) => {
                let parens_l = matches!(l.kind, ExprKind::Binary(_, _, _));
                let parens_r = matches!(r.kind, ExprKind::Binary(_, _, _));
                if parens_l {
                    self.out.push('(');
                }
                self.write_expr(l);
                if parens_l {
                    self.out.push(')');
                }
                self.sp();
                self.out.push_str(op.as_str());
                self.sp();
                if parens_r {
                    self.out.push('(');
                }
                self.write_expr(r);
                if parens_r {
                    self.out.push(')');
                }
            }
            ExprKind::Cast(inner, ty) => {
                self.write_expr(inner);
                self.out.push_str(" as ");
                self.out.push_str(&ty.format());
            }
            ExprKind::Call { callee, args } => {
                self.write_expr(callee);
                self.write_call_args(args);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => {
                self.write_expr(receiver);
                self.out.push('.');
                self.out.push_str(method);
                self.write_call_args(args);
            }
            ExprKind::Field(base, f) => {
                self.write_expr(base);
                self.out.push('.');
                self.out.push_str(f);
            }
            ExprKind::Index(base, idx) => {
                self.write_expr(base);
                self.out.push('[');
                self.write_expr(idx);
                self.out.push(']');
            }
            ExprKind::SliceIndex { base, args } => {
                self.write_expr(base);
                self.out.push('[');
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
                self.out.push(']');
            }
            ExprKind::StructLit { name, fields, rest } => {
                self.out.push_str(name);
                self.out.push('{');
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
                self.out.push('}');
            }
            ExprKind::Repeat(x, n) => {
                self.out.push('[');
                self.write_expr(x);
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
                    self.write_expr(e);
                }
                self.out.push(']');
            }
            ExprKind::IfExpr {
                cond,
                then_blk,
                else_blk,
            } => {
                self.out.push_str("if ");
                self.write_expr(cond);
                self.sp();
                self.write_block(then_blk);
                self.sp();
                self.out.push_str("else");
                match &else_blk.tail {
                    Some(t) if else_blk.stmts.is_empty() && matches!(t.kind, ExprKind::IfExpr { .. }) => {
                        self.out.push(' ');
                        self.write_expr(t);
                    }
                    _ => {
                        self.sp();
                        self.write_block(else_blk);
                    }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.out.push_str("match ");
                self.write_expr(scrutinee);
                self.sp();
                self.out.push('{');
                for (i, a) in arms.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                        self.sp();
                    }
                    match &a.pattern {
                        Pattern::Wildcard => self.out.push('_'),
                        Pattern::Int(n) => self.out.push_str(&n.to_string()),
                        Pattern::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
                        Pattern::Str(s) => {
                            self.out.push('"');
                            self.out.push_str(s);
                            self.out.push('"');
                        }
                        Pattern::Ident(id) => self.out.push_str(id),
                        Pattern::EnumVariant {
                            enum_name,
                            variant,
                            bind,
                        } => {
                            if let Some(en) = enum_name {
                                self.out.push_str(en);
                                self.out.push_str("::");
                            }
                            self.out.push_str(variant);
                            if let Some(b) = bind {
                                self.out.push('(');
                                self.out.push_str(b);
                                self.out.push(')');
                            }
                        }
                    }
                    self.out.push_str("=>");
                    self.write_expr(&a.body);
                }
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
                self.write_expr(body);
            }
            ExprKind::Try(inner) => {
                self.write_expr(inner);
                self.out.push('?');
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
            self.write_expr(&a.expr);
        }
        self.out.push(')');
    }
}
