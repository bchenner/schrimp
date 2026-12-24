use crate::ast::*;
use crate::lexer::{Token, TokenKind};
use crate::span::{Applicability, Diagnostic, Span};

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    pub diags: Vec<Diagnostic>,
}

/// A block, or a `match` with only blocks, that does not end in a value.
fn has_no_value(e: &Expr) -> bool {
    fn block(b: &Block) -> bool {
        b.tail.is_none()
            && match b.stmts.last() {
                Some(Stmt::If { then_blk, else_blk: Some(e), .. }) => block(then_blk) && block(e),
                _ => true,
            }
    }
    match &e.kind {
        ExprKind::Block(b) => block(b),
        ExprKind::Match { arms, .. } => arms.iter().all(|a| has_no_value(&a.body)),
        _ => false,
    }
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            diags: Vec::new(),
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens
            .get(self.pos + offset)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn at(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, expected_msg: &str) -> Span {
        if self.at(kind) {
            self.advance().span
        } else {
            let sp = self.peek().span;
            self.diags.push(Diagnostic::error(
                "SYN001",
                format!("expected {}, found `{:?}`", expected_msg, self.peek().kind),
                sp,
                format!("expected {}", expected_msg),
            ));
            sp
        }
    }

    fn contextual_ident_name(kind: &TokenKind) -> Option<&'static str> {
        match kind {
            TokenKind::Out => Some("out"),
            TokenKind::Cap => Some("cap"),
            TokenKind::Req => Some("req"),
            TokenKind::Ens => Some("ens"),
            TokenKind::Inv => Some("inv"),
            TokenKind::Spec => Some("spec"),
            TokenKind::Sealed => Some("sealed"),
            TokenKind::Plugin => Some("plugin"),
            TokenKind::Interface => Some("interface"),
            TokenKind::Supervise => Some("supervise"),
            TokenKind::Type => Some("type"),
            TokenKind::Trait => Some("trait"),
            TokenKind::Impl => Some("impl"),
            TokenKind::Extern => Some("extern"),
            TokenKind::Comptime => Some("comptime"),
            TokenKind::Loop => Some("loop"),
            TokenKind::Declare => Some("declare"),
            _ => None,
        }
    }

    fn is_ident_like(kind: &TokenKind) -> bool {
        matches!(kind, TokenKind::Ident(_)) || Self::contextual_ident_name(kind).is_some()
    }

    fn expect_ident(&mut self) -> (String, Span) {
        match &self.peek().kind {
            TokenKind::Ident(s) => {
                let name = s.clone();
                let sp = self.advance().span;
                (name, sp)
            }
            other => {
                if let Some(word) = Self::contextual_ident_name(other) {
                    let sp = self.advance().span;
                    return (word.to_string(), sp);
                }
                let sp = self.peek().span;
                self.diags.push(Diagnostic::error(
                    "SYN002",
                    format!("expected identifier, found `{:?}`", self.peek().kind),
                    sp,
                    "expected identifier",
                ));
                ("<err>".to_string(), sp)
            }
        }
    }

    fn sync_item(&mut self) {
        while !self.at(&TokenKind::Eof) {
            match self.peek().kind {
                TokenKind::Pub
                | TokenKind::Declare
                | TokenKind::Comptime
                | TokenKind::Fn
                | TokenKind::Gpu
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Spec
                | TokenKind::Sealed
                | TokenKind::Plugin
                | TokenKind::Const
                | TokenKind::Test
                | TokenKind::At => break,
                TokenKind::RBrace => {
                    self.advance();
                    break;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    pub fn parse_program(&mut self) -> Program {
        let mut mod_name = None;
        let mut uses = Vec::new();
        let mut items = Vec::new();

        if self.eat(&TokenKind::Mod) {
            let (name, _) = self.expect_ident();
            mod_name = Some(name);
            self.eat(&TokenKind::Semi);
        }

        while self.at(&TokenKind::Use) {
            uses.push(self.parse_use());
        }

        while !self.at(&TokenKind::Eof) {
            let before = self.pos;
            match self.parse_item() {
                Some(it) => items.push(it),
                None => self.sync_item(),
            }
            if self.pos == before {
                self.advance();
            }
        }

        Program {
            mod_name,
            uses,
            items,
            imported: 0,
            files: Default::default(),
        }
    }

    fn parse_use(&mut self) -> UseDecl {
        let start = self.expect(&TokenKind::Use, "`use`");
        let mut path = Vec::new();
        let (first, mut end) = self.expect_ident();
        path.push(first);
        let mut names = Vec::new();
        let mut wildcard = false;

        while self.eat(&TokenKind::ColonColon) {
            if self.eat(&TokenKind::Star) {
                wildcard = true;
                end = self.tokens[self.pos.saturating_sub(1)].span;
                break;
            } else if self.eat(&TokenKind::LBrace) {
                while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                    let (n, _) = self.expect_ident();
                    names.push(n);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                end = self.expect(&TokenKind::RBrace, "`}`");
                break;
            } else {
                let (seg, sp) = self.expect_ident();
                path.push(seg);
                end = sp;
            }
        }
        self.eat(&TokenKind::Semi);
        UseDecl {
            path,
            names,
            wildcard,
            span: start.merge(end),
        }
    }

    fn parse_attrs(&mut self) -> Vec<Attr> {
        let mut attrs = Vec::new();
        while self.at(&TokenKind::At) {
            let start = self.advance().span;
            let (name, mut end) = self.expect_ident();
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
                    let key_or_val = self.parse_attr_atom();
                    if self.eat(&TokenKind::Eq)
                        || self.eat(&TokenKind::LtEq)
                        || self.eat(&TokenKind::GtEq)
                    {
                        let op_tok = &self.tokens[self.pos - 1].kind;
                        let op_prefix = match op_tok {
                            TokenKind::LtEq => "<=",
                            TokenKind::GtEq => ">=",
                            _ => "",
                        };
                        let val = self.parse_attr_atom();
                        args.push(AttrArg {
                            key: Some(key_or_val),
                            value: format!("{}{}", op_prefix, val),
                        });
                    } else {
                        args.push(AttrArg {
                            key: None,
                            value: key_or_val,
                        });
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                end = self.expect(&TokenKind::RParen, "`)`");
            }
            attrs.push(Attr {
                name,
                args,
                span: start.merge(end),
            });
        }
        attrs
    }

    fn parse_attr_atom(&mut self) -> String {
        let tok = self.advance();
        match tok.kind {
            TokenKind::Ident(s) => s,
            TokenKind::Str(s) => s,
            TokenKind::Int(n) => n.to_string(),
            TokenKind::Float(f) => f.to_string(),
            TokenKind::True => "true".to_string(),
            TokenKind::False => "false".to_string(),
            other => format!("{:?}", other),
        }
    }

    fn parse_item(&mut self) -> Option<Item> {
        let attrs = self.parse_attrs();
        if self.at(&TokenKind::Declare) {
            return Some(Item::Declare(self.parse_declare(attrs)));
        }
        let is_pub = self.eat(&TokenKind::Pub);

        match self.peek().kind {
            TokenKind::Struct => Some(Item::Struct(self.parse_struct(attrs, is_pub))),
            TokenKind::Enum => Some(Item::Enum(self.parse_enum(attrs, is_pub))),
            TokenKind::Const => Some(Item::Const(self.parse_const(is_pub))),
            TokenKind::Sealed | TokenKind::Spec => Some(Item::Spec(self.parse_spec())),
            TokenKind::Plugin => Some(Item::PluginInterface(self.parse_plugin_interface())),
            TokenKind::Test => Some(Item::Test(self.parse_test(attrs))),
            TokenKind::Unsafe | TokenKind::Gpu | TokenKind::Comptime | TokenKind::Fn => {
                Some(Item::Fn(self.parse_fn(attrs, is_pub)))
            }
            TokenKind::Extern => {
                let start = self.advance().span;
                // Parse `extern "c" "header.h";`
                if let TokenKind::Str(_) = self.peek().kind {
                    self.advance(); // abi string e.g. "c"
                }
                let (header, end) = match self.peek().kind.clone() {
                    TokenKind::Str(h) => {
                        let sp = self.advance().span;
                        (h, sp)
                    }
                    _ => (String::new(), start),
                };
                self.eat(&TokenKind::Semi);
                Some(Item::ExternC { header, span: start.merge(end) })
            }
            _ => {
                let sp = self.peek().span;
                self.diags.push(Diagnostic::error(
                    "SYN003",
                    format!("unexpected top-level token `{:?}`", self.peek().kind),
                    sp,
                    "expected `fn`, `gpu fn`, `comptime fn`, `declare`, `struct`, `enum`, `const`, `spec`, or `test`",
                ));
                self.advance();
                None
            }
        }
    }

    fn parse_declare(&mut self, attrs: Vec<Attr>) -> DeclareItem {
        let start = self.expect(&TokenKind::Declare, "`declare`");
        let is_pub = self.eat(&TokenKind::Pub);
        match self.peek().kind {
            TokenKind::Struct => {
                self.advance();
                let (name, mut end) = self.expect_ident();
                let type_params = self.parse_type_params();
                let fields = if self.eat(&TokenKind::LBrace) {
                    let mut fs = Vec::new();
                    while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                        let (fname, fstart) = self.expect_ident();
                        self.expect(&TokenKind::Colon, "`:`");
                        let ty = self.parse_type();
                        let fend = self.tokens[self.pos.saturating_sub(1)].span;
                        fs.push(FieldDecl { name: fname, ty, span: fstart.merge(fend) });
                        if !self.eat(&TokenKind::Comma) && !self.eat(&TokenKind::Semi) {
                            break;
                        }
                    }
                    end = self.expect(&TokenKind::RBrace, "`}`");
                    Some(fs)
                } else {
                    self.eat(&TokenKind::Semi);
                    None
                };
                DeclareItem::Struct { attrs, is_pub, name, type_params, fields, span: start.merge(end) }
            }
            TokenKind::Enum => {
                self.advance();
                let (name, mut end) = self.expect_ident();
                let type_params = self.parse_type_params();
                let variants = if self.eat(&TokenKind::LBrace) {
                    let mut vs = Vec::new();
                    while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                        let (vname, vstart) = self.expect_ident();
                        let mut vend = vstart;
                        let payload = if self.eat(&TokenKind::LParen) {
                            let t = self.parse_type();
                            vend = self.expect(&TokenKind::RParen, "`)`");
                            Some(t)
                        } else {
                            None
                        };
                        vs.push(VariantDecl { name: vname, payload, span: vstart.merge(vend) });
                        if !self.eat(&TokenKind::Comma) && !self.eat(&TokenKind::Semi) {
                            break;
                        }
                    }
                    end = self.expect(&TokenKind::RBrace, "`}`");
                    Some(vs)
                } else {
                    self.eat(&TokenKind::Semi);
                    None
                };
                DeclareItem::Enum { attrs, is_pub, name, type_params, variants, span: start.merge(end) }
            }
            TokenKind::Const => {
                self.advance();
                let (name, _) = self.expect_ident();
                self.expect(&TokenKind::Colon, "`:`");
                let ty = self.parse_type();
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                self.eat(&TokenKind::Semi);
                DeclareItem::Const { is_pub, name, ty, span: start.merge(end) }
            }
            _ => {
                let mut sig = self.parse_fn_sig(attrs, is_pub);
                sig.span = start.merge(sig.span);
                self.eat(&TokenKind::Semi);
                DeclareItem::Fn(sig)
            }
        }
    }

    fn parse_const(&mut self, is_pub: bool) -> ConstDecl {
        let start = self.expect(&TokenKind::Const, "`const`");
        let (name, _) = self.expect_ident();
        self.expect(&TokenKind::Colon, "`:`");
        let ty = self.parse_type();
        self.expect(&TokenKind::Eq, "`=`");
        let value = self.parse_expr(true);
        let end = value.span;
        self.eat(&TokenKind::Semi);
        ConstDecl {
            is_pub,
            name,
            ty,
            value,
            span: start.merge(end),
        }
    }

    fn parse_type_params(&mut self) -> Vec<TypeParam> {
        let mut params = Vec::new();
        if !self.eat(&TokenKind::LBracket) {
            return params;
        }
        while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
            let (name, start) = self.expect_ident();
            let mut end = start;
            let mut bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                loop {
                    let (b, bsp) = self.expect_ident();
                    bounds.push(b);
                    end = bsp;
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            params.push(TypeParam {
                name,
                bounds,
                span: start.merge(end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBracket, "`]`");
        params
    }

    fn parse_struct(&mut self, attrs: Vec<Attr>, is_pub: bool) -> StructDecl {
        let start = self.expect(&TokenKind::Struct, "`struct`");
        let (name, _) = self.expect_ident();
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LBrace, "`{`");
        let mut fields = Vec::new();
        let mut open_rest: Option<OpenRestField> = None;
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            if self.at(&TokenKind::DotDot) {
                let dd_span = self.advance().span;
                let (rname, mut rend) = self.expect_ident();
                let val_ty = if self.eat(&TokenKind::Colon) {
                    let t = self.parse_type();
                    rend = self.tokens[self.pos.saturating_sub(1)].span;
                    Some(t)
                } else {
                    None
                };
                if open_rest.is_some() {
                    self.diags.push(Diagnostic::error(
                        "REC001",
                        "struct cannot declare more than one `..rest` open-record tail",
                        dd_span.merge(rend),
                        "duplicate open-record tail",
                    ));
                } else {
                    open_rest = Some(OpenRestField {
                        name: rname,
                        val_ty,
                        span: dd_span.merge(rend),
                    });
                }
                self.eat(&TokenKind::Comma);
                self.eat(&TokenKind::Semi);
                if !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                    self.diags.push(Diagnostic::error(
                        "REC001",
                        "`..rest` open-record tail must be the final field in a struct",
                        self.peek().span,
                        "move `..rest` to the end of the struct",
                    ));
                }
                continue;
            }
            let (fname, fstart) = self.expect_ident();
            self.expect(&TokenKind::Colon, "`:`");
            let ty = self.parse_type();
            let fend = self.tokens[self.pos.saturating_sub(1)].span;
            fields.push(FieldDecl {
                name: fname,
                ty,
                span: fstart.merge(fend),
            });
            if !self.eat(&TokenKind::Comma) && !self.eat(&TokenKind::Semi) {
                break;
            }
        }
        let mut end = self.expect(&TokenKind::RBrace, "`}`");
        let mut invariants = Vec::new();
        while self.at(&TokenKind::Inv) {
            if let Some(c) = self.parse_contract_clause() {
                end = c.span;
                invariants.push(c);
            } else {
                break;
            }
        }
        StructDecl {
            attrs,
            is_pub,
            name,
            type_params,
            fields,
            open_rest,
            invariants,
            span: start.merge(end),
        }
    }

    fn parse_enum(&mut self, attrs: Vec<Attr>, is_pub: bool) -> EnumDecl {
        let start = self.expect(&TokenKind::Enum, "`enum`");
        let (name, _) = self.expect_ident();
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LBrace, "`{`");
        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let (vname, vstart) = self.expect_ident();
            let mut vend = vstart;
            let payload = if self.eat(&TokenKind::LParen) {
                let t = self.parse_type();
                vend = self.expect(&TokenKind::RParen, "`)`");
                Some(t)
            } else {
                None
            };
            variants.push(VariantDecl {
                name: vname,
                payload,
                span: vstart.merge(vend),
            });
            if !self.eat(&TokenKind::Comma) && !self.eat(&TokenKind::Semi) {
                break;
            }
        }
        let end = self.expect(&TokenKind::RBrace, "`}`");
        EnumDecl {
            attrs,
            is_pub,
            name,
            type_params,
            variants,
            span: start.merge(end),
        }
    }

    /// The signatures between the braces of `spec` and `plugin interface`.
    fn parse_sigs(&mut self) -> Vec<FnSig> {
        let mut sigs = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let before = self.pos;
            let attrs = self.parse_attrs();
            let is_pub = self.eat(&TokenKind::Pub);
            sigs.push(self.parse_fn_sig(attrs, is_pub));
            self.eat(&TokenKind::Semi);
            // No signature can start here: without this the loop would report the same token forever.
            if self.pos == before {
                break;
            }
        }
        sigs
    }

    fn parse_spec(&mut self) -> SpecDecl {
        let start = self.peek().span;
        let is_sealed = self.eat(&TokenKind::Sealed);
        self.expect(&TokenKind::Spec, "`spec`");
        let (name, _) = self.expect_ident();
        self.expect(&TokenKind::LBrace, "`{`");
        let sigs = self.parse_sigs();
        let end = self.expect(&TokenKind::RBrace, "`}`");
        SpecDecl {
            is_sealed,
            name,
            sigs,
            span: start.merge(end),
        }
    }

    fn parse_plugin_interface(&mut self) -> PluginInterfaceDecl {
        let start = self.expect(&TokenKind::Plugin, "`plugin`");
        self.expect(&TokenKind::Interface, "`interface`");
        let (name, _) = self.expect_ident();
        self.expect(&TokenKind::LBrace, "`{`");
        let sigs = self.parse_sigs();
        let end = self.expect(&TokenKind::RBrace, "`}`");
        PluginInterfaceDecl {
            name,
            sigs,
            span: start.merge(end),
        }
    }

    fn parse_test(&mut self, attrs: Vec<Attr>) -> TestDecl {
        let start = self.expect(&TokenKind::Test, "`test`");
        let (name, _) = self.expect_ident();
        let body = self.parse_block();
        let end = body.span;
        TestDecl {
            attrs,
            name,
            body,
            span: start.merge(end),
        }
    }

    fn parse_fn_sig(&mut self, mut attrs: Vec<Attr>, is_pub: bool) -> FnSig {
        let start = self.peek().span;
        let is_comptime = self.eat(&TokenKind::Comptime);
        let is_unsafe = self.eat(&TokenKind::Unsafe);
        let is_gpu = self.eat(&TokenKind::Gpu);
        self.expect(&TokenKind::Fn, "`fn`");
        let (name, _) = self.expect_ident();
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LParen, "`(`");
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
            let pstart = self.peek().span;
            let mode = if self.at(&TokenKind::Cap) && !matches!(self.peek_at(1).kind, TokenKind::Colon) {
                self.advance();
                ParamMode::Cap
            } else if self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else if self.eat(&TokenKind::Move) {
                ParamMode::Move
            } else if self.at(&TokenKind::Out) && !matches!(self.peek_at(1).kind, TokenKind::Colon) {
                self.advance();
                ParamMode::Out
            } else {
                ParamMode::Read
            };
            let (pname, _) = self.expect_ident();
            self.expect(&TokenKind::Colon, "`:`");
            let pty = self.parse_type();
            let pend = self.tokens[self.pos.saturating_sub(1)].span;
            params.push(Param {
                mode,
                name: pname,
                ty: pty,
                span: pstart.merge(pend),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let mut end = self.expect(&TokenKind::RParen, "`)`");

        // Optional return type (either `-> T` or compact direct `T` before `{`/`req`/`ens`/`inv`/`decreases`/`@`/`;`)
        let is_decreases_here = matches!(&self.peek().kind, TokenKind::Ident(s) if s == "decreases");
        let ret = if self.eat(&TokenKind::Arrow) {
            let t = self.parse_type();
            end = self.tokens[self.pos.saturating_sub(1)].span;
            t
        } else if !is_decreases_here
            && !matches!(
                self.peek().kind,
                TokenKind::LBrace
                    | TokenKind::Req
                    | TokenKind::Ens
                    | TokenKind::Inv
                    | TokenKind::At
                    | TokenKind::Semi
                    | TokenKind::RBrace
                    | TokenKind::Eof
            )
        {
            let t = self.parse_type();
            end = self.tokens[self.pos.saturating_sub(1)].span;
            t
        } else {
            TypeExpr::Void
        };

        let mut contracts = Vec::new();
        loop {
            if let Some(c) = self.parse_contract_clause() {
                end = c.span;
                contracts.push(c);
            } else if self.at(&TokenKind::At) {
                let mut trailing = self.parse_attrs();
                if let Some(last) = trailing.last() {
                    end = last.span;
                }
                attrs.append(&mut trailing);
            } else {
                break;
            }
        }

        FnSig {
            attrs,
            is_pub,
            is_gpu,
            is_unsafe,
            is_comptime,
            name,
            type_params,
            params,
            ret,
            contracts,
            span: start.merge(end),
        }
    }

    fn parse_contract_clause(&mut self) -> Option<Contract> {
        let kind = if self.at(&TokenKind::Req) {
            ContractKind::Req
        } else if self.at(&TokenKind::Ens) {
            ContractKind::Ens
        } else if self.at(&TokenKind::Inv) {
            ContractKind::Inv
        } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "decreases") {
            ContractKind::Decreases
        } else {
            return None;
        };
        let cstart = self.advance().span;
        // Optional label: `ens bounded: result < xs.len` (only when Ident followed immediately by `:`)
        let label = if kind != ContractKind::Decreases
            && matches!(self.peek().kind, TokenKind::Ident(_))
            && matches!(self.peek_at(1).kind, TokenKind::Colon)
        {
            let (lbl, _) = self.expect_ident();
            self.advance(); // consume `:`
            Some(lbl)
        } else {
            None
        };

        // Support BOTH lexicographic tuples `decreases (a, b)` AND parenthesized arithmetic
        // expressions like `decreases (a.len - i) + (b.len - j)` cleanly without new ExprKind!
        let mut extra_exprs = Vec::new();
        let (expr, end) = if kind == ContractKind::Decreases && self.at(&TokenKind::LParen) {
            let save_pos = self.pos;
            let save_diags = self.diags.len();
            self.advance(); // `(`
            let first = self.parse_expr(false);
            if self.eat(&TokenKind::Comma) {
                if !self.at(&TokenKind::RParen) {
                    extra_exprs.push(self.parse_expr(false));
                    while self.eat(&TokenKind::Comma) {
                        if self.at(&TokenKind::RParen) {
                            break;
                        }
                        extra_exprs.push(self.parse_expr(false));
                    }
                }
                let rp = self.expect(&TokenKind::RParen, "`)`");
                (first, rp)
            } else {
                // Not a comma tuple (e.g. `(a.len - i) + (b.len - j)`) -> backtrack & parse full expr!
                self.pos = save_pos;
                self.diags.truncate(save_diags);
                let e = self.parse_expr(false);
                let sp = e.span;
                (e, sp)
            }
        } else {
            let e = self.parse_expr(false);
            let sp = e.span;
            (e, sp)
        };
        Some(Contract {
            kind,
            label,
            expr,
            extra_exprs,
            span: cstart.merge(end),
        })
    }

    fn parse_fn(&mut self, attrs: Vec<Attr>, is_pub: bool) -> FnDecl {
        let sig = self.parse_fn_sig(attrs, is_pub);
        let body = self.parse_block();
        let span = sig.span.merge(body.span);
        FnDecl { sig, body, span }
    }

    /// The `N]` of `[T; N]` and `[x; N]`.
    fn parse_array_len(&mut self) -> (ArrayLen, Span) {
        let tok = self.peek().clone();
        let len = match &tok.kind {
            TokenKind::Int(n) if usize::try_from(*n).is_ok() => {
                self.advance();
                ArrayLen::Is(*n as usize)
            }
            TokenKind::Ident(_) => ArrayLen::Const(self.expect_ident().0),
            _ => {
                self.expect_ident();
                ArrayLen::Is(0)
            }
        };
        (len, self.expect(&TokenKind::RBracket, "`]`: the length of an array is a number or a constant"))
    }

    fn parse_type(&mut self) -> TypeExpr {
        let mut base = if self.eat(&TokenKind::LBracket) {
            if self.eat(&TokenKind::RBracket) {
                TypeExpr::Slice(Box::new(self.parse_type()))
            } else {
                let of = self.parse_type();
                self.expect(&TokenKind::Semi, "`;` and the length, as in `[f32; 3]`");
                TypeExpr::Array(Box::new(of), self.parse_array_len().0)
            }
        } else {
            let (name, _) = self.expect_ident();
            if name == "void" {
                TypeExpr::Void
            } else {
                let mut args = Vec::new();
                if self.eat(&TokenKind::LBracket) {
                    while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
                        args.push(self.parse_type());
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RBracket, "`]`");
                }
                match (name.as_str(), args.len()) {
                    // `Option[[]T]`: in `[]T?` the elements are options.
                    ("Option", 1) => TypeExpr::Option(Box::new(args.remove(0))),
                    ("Result", 2) => {
                        let ok = Box::new(args.remove(0));
                        TypeExpr::Result(ok, Box::new(args.remove(0)))
                    }
                    _ => TypeExpr::Named(name, args),
                }
            }
        };

        if self.eat(&TokenKind::Question) {
            base = TypeExpr::Option(Box::new(base));
        } else if self.eat(&TokenKind::Bang) {
            let err_ty = self.parse_type();
            base = TypeExpr::Result(Box::new(base), Box::new(err_ty));
        }
        base
    }

    fn parse_block(&mut self) -> Block {
        let start = self.expect(&TokenKind::LBrace, "`{`");
        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            match &self.peek().kind {
                TokenKind::Let => stmts.push(self.parse_let(false)),
                TokenKind::Ident(s) if s == "ghost" && matches!(self.peek_at(1).kind, TokenKind::Let) => {
                    self.advance(); // consume contextual `ghost`
                    stmts.push(self.parse_let(true));
                }
                TokenKind::Ident(s) if s == "ghost" && matches!(self.peek_at(1).kind, TokenKind::LBrace) => {
                    let gstart = self.advance().span;
                    let body = self.parse_block();
                    let span = gstart.merge(body.span);
                    stmts.push(Stmt::GhostBlock { body, span });
                }
                TokenKind::While => stmts.push(self.parse_while()),
                TokenKind::For => stmts.push(self.parse_for()),
                TokenKind::Ret => stmts.push(self.parse_ret()),
                TokenKind::Break => {
                    let sp = self.advance().span;
                    self.eat(&TokenKind::Semi);
                    stmts.push(Stmt::Break(sp));
                }
                TokenKind::Cont => {
                    let sp = self.advance().span;
                    self.eat(&TokenKind::Semi);
                    stmts.push(Stmt::Cont(sp));
                }
                TokenKind::If => {
                    let stmt = self.parse_if_stmt();
                    stmts.push(stmt);
                }
                _ => {
                    let expr = self.parse_statement_expr();
                    let assign_op = match self.peek().kind {
                        TokenKind::Eq => Some(AssignOp::Set),
                        TokenKind::PlusEq => Some(AssignOp::Add),
                        TokenKind::MinusEq => Some(AssignOp::Sub),
                        TokenKind::StarEq => Some(AssignOp::Mul),
                        TokenKind::SlashEq => Some(AssignOp::Div),
                        TokenKind::PercentEq => Some(AssignOp::Mod),
                        TokenKind::AmpEq => Some(AssignOp::BitAnd),
                        TokenKind::PipeEq => Some(AssignOp::BitOr),
                        TokenKind::CaretEq => Some(AssignOp::BitXor),
                        TokenKind::ShlEq => Some(AssignOp::Shl),
                        TokenKind::ShrEq => Some(AssignOp::Shr),
                        _ => None,
                    };
                    if let Some(op) = assign_op {
                        self.advance();
                        let rhs = self.parse_expr(true);
                        let span = expr.span.merge(rhs.span);
                        self.eat(&TokenKind::Semi);
                        stmts.push(Stmt::Assign {
                            target: expr,
                            op,
                            value: rhs,
                            span,
                        });
                    } else if self.eat(&TokenKind::Semi) {
                        stmts.push(Stmt::Expr(expr));
                    } else if self.at(&TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    } else {
                        stmts.push(Stmt::Expr(expr));
                    }
                }
            }
        }
        let end = self.expect(&TokenKind::RBrace, "`}`");
        Block {
            stmts,
            tail,
            span: start.merge(end),
        }
    }

    fn parse_let(&mut self, is_ghost: bool) -> Stmt {
        let start = self.expect(&TokenKind::Let, "`let`");
        let is_mut = self.eat(&TokenKind::Mut);
        let (name, name_span) = self.expect_ident();
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "`=`");
        let value = self.parse_expr(true);
        let end = value.span;
        self.eat(&TokenKind::Semi);
        Stmt::Let {
            is_mut,
            is_ghost,
            name,
            name_span,
            ty,
            value,
            span: start.merge(end),
        }
    }

    fn parse_if_stmt(&mut self) -> Stmt {
        let start = self.expect(&TokenKind::If, "`if`");
        let cond = self.parse_expr(false);
        let then_blk = self.parse_block();
        let mut end = then_blk.span;
        let else_blk = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                let nested = self.parse_if_stmt();
                let nspan = match &nested {
                    Stmt::If { span, .. } => *span,
                    _ => end,
                };
                end = nspan;
                Some(Block {
                    stmts: vec![nested],
                    tail: None,
                    span: nspan,
                })
            } else {
                let b = self.parse_block();
                end = b.span;
                Some(b)
            }
        } else {
            None
        };
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            span: start.merge(end),
        }
    }

    /// `if a { x } else if b { y } else { z }` as a value: every branch gives one, so `else` is required.
    fn parse_if_expr(&mut self) -> Expr {
        let start = self.expect(&TokenKind::If, "`if`");
        let cond = self.parse_expr(false);
        let then_blk = self.parse_block();
        self.expect(&TokenKind::Else, "`else` in if-expression");
        let else_blk = if self.at(&TokenKind::If) {
            let nested = self.parse_if_expr();
            let span = nested.span;
            Block { stmts: Vec::new(), tail: Some(Box::new(nested)), span }
        } else {
            self.parse_block()
        };
        let span = start.merge(else_blk.span);
        Expr { kind: ExprKind::IfExpr { cond: Box::new(cond), then_blk, else_blk }, span }
    }

    fn parse_while(&mut self) -> Stmt {
        let start = self.expect(&TokenKind::While, "`while`");
        let cond = self.parse_expr(false);
        let mut invariants = Vec::new();
        let mut decreases = Vec::new();
        while self.at(&TokenKind::Inv)
            || matches!(&self.peek().kind, TokenKind::Ident(s) if s == "decreases")
        {
            if let Some(c) = self.parse_contract_clause() {
                if c.kind == ContractKind::Decreases {
                    decreases.push(c.expr);
                    decreases.extend(c.extra_exprs);
                } else {
                    invariants.push(c);
                }
            } else {
                break;
            }
        }
        let body = self.parse_block();
        let end = body.span;
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            span: start.merge(end),
        }
    }

    fn parse_for(&mut self) -> Stmt {
        let start = self.expect(&TokenKind::For, "`for`");
        let (var, _) = self.expect_ident();
        self.expect(&TokenKind::In, "`in`");
        let range_start = self.parse_expr(false);
        let inclusive = if self.eat(&TokenKind::DotDotEq) {
            true
        } else {
            self.expect(&TokenKind::DotDot, "`..`");
            false
        };
        let range_end = self.parse_expr(false);
        let mut invariants = Vec::new();
        while self.at(&TokenKind::Inv) {
            if let Some(c) = self.parse_contract_clause() {
                invariants.push(c);
            } else {
                break;
            }
        }
        let body = self.parse_block();
        let end = body.span;
        Stmt::ForRange {
            var,
            start: range_start,
            end: range_end,
            inclusive,
            invariants,
            body,
            span: start.merge(end),
        }
    }

    fn parse_ret(&mut self) -> Stmt {
        let start = self.expect(&TokenKind::Ret, "`ret`");
        if self.at(&TokenKind::Semi) || self.at(&TokenKind::RBrace) {
            self.eat(&TokenKind::Semi);
            Stmt::Ret {
                value: None,
                span: start,
            }
        } else {
            let val = self.parse_expr(true);
            let end = val.span;
            self.eat(&TokenKind::Semi);
            Stmt::Ret {
                value: Some(val),
                span: start.merge(end),
            }
        }
    }

    fn parse_expr(&mut self, allow_struct: bool) -> Expr {
        self.parse_bp(0, allow_struct)
    }

    fn infix_bp(kind: &TokenKind) -> Option<(u8, u8, BinOp)> {
        match kind {
            TokenKind::OrOr => Some((1, 2, BinOp::Or)),
            TokenKind::AndAnd => Some((3, 4, BinOp::And)),
            TokenKind::Pipe => Some((5, 6, BinOp::BitOr)),
            TokenKind::Caret => Some((7, 8, BinOp::BitXor)),
            TokenKind::Amp => Some((9, 10, BinOp::BitAnd)),
            TokenKind::EqEq => Some((11, 12, BinOp::Eq)),
            TokenKind::BangEq => Some((11, 12, BinOp::Ne)),
            TokenKind::Lt => Some((13, 14, BinOp::Lt)),
            TokenKind::LtEq => Some((13, 14, BinOp::Le)),
            TokenKind::Gt => Some((13, 14, BinOp::Gt)),
            TokenKind::GtEq => Some((13, 14, BinOp::Ge)),
            TokenKind::Shl => Some((15, 16, BinOp::Shl)),
            TokenKind::Shr => Some((15, 16, BinOp::Shr)),
            TokenKind::Plus => Some((17, 18, BinOp::Add)),
            TokenKind::Minus => Some((17, 18, BinOp::Sub)),
            TokenKind::Star => Some((19, 20, BinOp::Mul)),
            TokenKind::Slash => Some((19, 20, BinOp::Div)),
            TokenKind::Percent => Some((19, 20, BinOp::Mod)),
            _ => None,
        }
    }

    /// Starts a statement or the body of a `match` arm. `match k { .. { a(); } }` and `{ a(); }` without a value
    /// end there: `[1, 2]`, `-x`, `(x)` or `|x| x` after them is something new.
    fn parse_statement_expr(&mut self) -> Expr {
        if !matches!(self.peek().kind, TokenKind::Match | TokenKind::LBrace) {
            return self.parse_expr(true);
        }
        let first = self.parse_prefix(true);
        let next = &self.peek().kind;
        let new_statement = matches!(next, TokenKind::LBracket | TokenKind::LParen | TokenKind::Minus | TokenKind::Pipe | TokenKind::OrOr);
        let new_arm = *next == TokenKind::Minus && matches!((&self.peek_at(1).kind, &self.peek_at(2).kind), (TokenKind::Int(_), TokenKind::FatArrow));
        if new_arm || (new_statement && has_no_value(&first)) {
            return first;
        }
        self.parse_rest(first, 0, true)
    }

    fn parse_bp(&mut self, min_bp: u8, allow_struct: bool) -> Expr {
        let lhs = self.parse_prefix(allow_struct);
        self.parse_rest(lhs, min_bp, allow_struct)
    }

    /// What follows the first part of an expression.
    fn parse_rest(&mut self, mut lhs: Expr, min_bp: u8, allow_struct: bool) -> Expr {
        loop {
            // Postfix operators: call, field/method, index, cast `as`, try `?`
            if self.at(&TokenKind::LParen) {
                let args = self.parse_call_args();
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                let span = lhs.span.merge(end);
                lhs = Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(lhs),
                        args,
                    },
                    span,
                };
                continue;
            }
            if self.eat(&TokenKind::Dot) {
                let (name, nsp) = self.expect_ident();
                if self.at(&TokenKind::LParen) {
                    let args = self.parse_call_args();
                    let end = self.tokens[self.pos.saturating_sub(1)].span;
                    let span = lhs.span.merge(end);
                    lhs = Expr {
                        kind: ExprKind::MethodCall {
                            receiver: Box::new(lhs),
                            method: name,
                            args,
                        },
                        span,
                    };
                } else {
                    let span = lhs.span.merge(nsp);
                    lhs = Expr {
                        kind: ExprKind::Field(Box::new(lhs), name),
                        span,
                    };
                }
                continue;
            }
            if self.eat(&TokenKind::LBracket) {
                let mut slice_args = Vec::new();
                let mut is_multi_or_range = false;
                while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
                    let arg = self.parse_slice_arg();
                    if matches!(arg, SliceArg::Range { .. }) {
                        is_multi_or_range = true;
                    }
                    slice_args.push(arg);
                    if self.eat(&TokenKind::Comma) {
                        is_multi_or_range = true;
                    } else {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "`]`");
                let span = lhs.span.merge(end);
                if !is_multi_or_range && slice_args.len() == 1 {
                    if let SliceArg::Index(idx) = slice_args.remove(0) {
                        lhs = Expr {
                            kind: ExprKind::Index(Box::new(lhs), Box::new(idx)),
                            span,
                        };
                        continue;
                    }
                }
                lhs = Expr {
                    kind: ExprKind::SliceIndex {
                        base: Box::new(lhs),
                        args: slice_args,
                    },
                    span,
                };
                continue;
            }
            if self.at(&TokenKind::As) && 21 >= min_bp {
                self.advance();
                let ty = self.parse_type();
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                let span = lhs.span.merge(end);
                lhs = Expr {
                    kind: ExprKind::Cast(Box::new(lhs), ty),
                    span,
                };
                continue;
            }
            if self.eat(&TokenKind::Question) {
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                let span = lhs.span.merge(end);
                lhs = Expr {
                    kind: ExprKind::Try(Box::new(lhs)),
                    span,
                };
                continue;
            }

            if let Some((l_bp, r_bp, op)) = Self::infix_bp(&self.peek().kind) {
                if l_bp < min_bp {
                    break;
                }
                self.advance();
                let rhs = self.parse_bp(r_bp, allow_struct);
                let span = lhs.span.merge(rhs.span);
                lhs = Expr {
                    kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
                    span,
                };
                continue;
            }
            break;
        }
        lhs
    }

    fn parse_call_args(&mut self) -> Vec<CallArg> {
        self.expect(&TokenKind::LParen, "`(`");
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at(&TokenKind::Eof) {
            let mode = if self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else if self.eat(&TokenKind::Move) {
                ParamMode::Move
            } else if self.at(&TokenKind::Out) && Self::is_ident_like(&self.peek_at(1).kind) {
                self.advance();
                ParamMode::Out
            } else if self.at(&TokenKind::Cap) && Self::is_ident_like(&self.peek_at(1).kind) {
                self.advance();
                ParamMode::Cap
            } else {
                ParamMode::Read
            };
            let expr = self.parse_expr(true);
            args.push(CallArg { mode, expr });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)`");
        args
    }

    fn parse_prefix(&mut self, allow_struct: bool) -> Expr {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Int(v) => {
                self.advance();
                Expr {
                    kind: ExprKind::Int(v),
                    span: tok.span,
                }
            }
            TokenKind::Float(v) => {
                self.advance();
                Expr {
                    kind: ExprKind::Float(v),
                    span: tok.span,
                }
            }
            TokenKind::True => {
                self.advance();
                Expr {
                    kind: ExprKind::Bool(true),
                    span: tok.span,
                }
            }
            TokenKind::False => {
                self.advance();
                Expr {
                    kind: ExprKind::Bool(false),
                    span: tok.span,
                }
            }
            TokenKind::Str(s) => {
                self.advance();
                Expr {
                    kind: ExprKind::Str(s),
                    span: tok.span,
                }
            }
            TokenKind::Minus => {
                self.advance();
                let rhs = self.parse_bp(22, allow_struct);
                let span = tok.span.merge(rhs.span);
                Expr {
                    kind: ExprKind::Unary(UnOp::Neg, Box::new(rhs)),
                    span,
                }
            }
            TokenKind::Bang => {
                self.advance();
                let rhs = self.parse_bp(22, allow_struct);
                let span = tok.span.merge(rhs.span);
                Expr {
                    kind: ExprKind::Unary(UnOp::Not, Box::new(rhs)),
                    span,
                }
            }
            TokenKind::LParen => {
                self.advance();
                let inner = self.parse_expr(true);
                let end = self.expect(&TokenKind::RParen, "`)`");
                Expr {
                    kind: inner.kind,
                    span: tok.span.merge(end),
                }
            }
            TokenKind::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                while !self.at(&TokenKind::RBracket) && !self.at(&TokenKind::Eof) {
                    elems.push(self.parse_expr(true));
                    if elems.len() == 1 && self.eat(&TokenKind::Semi) {
                        let (len, end) = self.parse_array_len();
                        return Expr {
                            kind: ExprKind::Repeat(Box::new(elems.remove(0)), len),
                            span: tok.span.merge(end),
                        };
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let end = self.expect(&TokenKind::RBracket, "`]`");
                Expr {
                    kind: ExprKind::ArrayLit(elems),
                    span: tok.span.merge(end),
                }
            }
            TokenKind::If => self.parse_if_expr(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Comptime if matches!(self.peek_at(1).kind, TokenKind::LBrace) => {
                self.advance();
                let blk = self.parse_block();
                let span = tok.span.merge(blk.span);
                Expr {
                    kind: ExprKind::Comptime(blk),
                    span,
                }
            }
            TokenKind::OrOr => {
                self.advance();
                let body = if self.at(&TokenKind::LBrace) {
                    let blk = self.parse_block();
                    let sp = blk.span;
                    Expr {
                        kind: ExprKind::IfExpr {
                            cond: Box::new(Expr { kind: ExprKind::Bool(true), span: sp }),
                            then_blk: blk,
                            else_blk: Block { stmts: vec![], tail: None, span: sp },
                        },
                        span: sp,
                    }
                } else {
                    self.parse_expr(true)
                };
                let span = tok.span.merge(body.span);
                Expr {
                    kind: ExprKind::Closure {
                        params: vec![],
                        body: Box::new(body),
                    },
                    span,
                }
            }
            TokenKind::Pipe => {
                self.advance();
                let mut params = Vec::new();
                while !self.at(&TokenKind::Pipe) && !self.at(&TokenKind::Eof) {
                    let (pname, _) = self.expect_ident();
                    params.push(pname);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::Pipe, "`|`");
                let body = if self.at(&TokenKind::LBrace) {
                    let blk = self.parse_block();
                    let sp = blk.span;
                    Expr {
                        kind: ExprKind::IfExpr {
                            cond: Box::new(Expr { kind: ExprKind::Bool(true), span: sp }),
                            then_blk: blk,
                            else_blk: Block { stmts: vec![], tail: None, span: sp },
                        },
                        span: sp,
                    }
                } else {
                    self.parse_expr(true)
                };
                let span = tok.span.merge(body.span);
                Expr {
                    kind: ExprKind::Closure {
                        params,
                        body: Box::new(body),
                    },
                    span,
                }
            }
            TokenKind::Supervise if matches!(self.peek_at(1).kind, TokenKind::LBrace) => {
                self.advance();
                let body = self.parse_block();
                let mut end = body.span;
                let on_err = if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "on_err") {
                    self.advance();
                    let fb = self.parse_block();
                    end = fb.span;
                    Some(fb)
                } else {
                    None
                };
                Expr {
                    kind: ExprKind::Supervise { body, on_err },
                    span: tok.span.merge(end),
                }
            }
            ref other if Self::contextual_ident_name(other).is_some() => {
                let word = Self::contextual_ident_name(other).unwrap().to_string();
                self.advance();
                Expr {
                    kind: ExprKind::Ident(word),
                    span: tok.span,
                }
            }
            TokenKind::Ident(name) => {
                self.advance();
                let mut span = tok.span;
                // Check for path `A::B`
                if self.at(&TokenKind::ColonColon) {
                    let mut segs = vec![name];
                    while self.eat(&TokenKind::ColonColon) {
                        let (seg, sp) = self.expect_ident();
                        segs.push(seg);
                        span = span.merge(sp);
                    }
                    return Expr {
                        kind: ExprKind::Path(segs),
                        span,
                    };
                }
                // Check for struct literal `Name { field: val }`
                if allow_struct
                    && self.at(&TokenKind::LBrace)
                    && name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    let looks_like_struct = matches!(
                        self.peek_at(1).kind,
                        TokenKind::RBrace | TokenKind::DotDot
                    ) || (Self::is_ident_like(&self.peek_at(1).kind)
                        && matches!(self.peek_at(2).kind, TokenKind::Colon));
                    if looks_like_struct {
                        self.advance(); // {
                        let mut fields = Vec::new();
                        let mut rest = None;
                        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
                            if self.eat(&TokenKind::DotDot) {
                                let re = self.parse_expr(true);
                                rest = Some(Box::new(re));
                                self.eat(&TokenKind::Comma);
                                break;
                            }
                            let (fname, _) = self.expect_ident();
                            self.expect(&TokenKind::Colon, "`:`");
                            let val = self.parse_expr(true);
                            fields.push((fname, val));
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                        let end = self.expect(&TokenKind::RBrace, "`}`");
                        return Expr {
                            kind: ExprKind::StructLit { name, fields, rest },
                            span: span.merge(end),
                        };
                    }
                }
                Expr {
                    kind: ExprKind::Ident(name),
                    span,
                }
            }
            TokenKind::LBrace => {
                let blk = self.parse_block();
                let sp = blk.span;
                Expr {
                    kind: ExprKind::Block(blk),
                    span: sp,
                }
            }
            _ => {
                self.advance();
                self.diags.push(
                    Diagnostic::error(
                        "SYN004",
                        format!("unexpected token `{:?}` in expression", tok.kind),
                        tok.span,
                        "expected expression",
                    )
                    .with_suggestion(
                        "remove unexpected token",
                        Applicability::MaybeIncorrect,
                        tok.span,
                        "",
                    ),
                );
                Expr {
                    kind: ExprKind::Int(0),
                    span: tok.span,
                }
            }
        }
    }

    fn parse_slice_arg(&mut self) -> SliceArg {
        let start_span = self.peek().span;
        // Case 1: `::step` (omitted start & end, explicit step)
        if self.eat(&TokenKind::ColonColon) {
            let step = self.parse_expr(true);
            let span = start_span.merge(step.span);
            return SliceArg::Range {
                start: None,
                end: None,
                step: Some(Box::new(step)),
                inclusive: false,
                span,
            };
        }
        // Case 2: `..[end][:step]` or `..=[end][:step]`
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.eat(&TokenKind::DotDotEq);
            if !inclusive {
                self.advance();
            }
            let end = if !matches!(
                self.peek().kind,
                TokenKind::Comma | TokenKind::RBracket | TokenKind::Colon | TokenKind::ColonColon | TokenKind::Eof
            ) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let step = if self.eat(&TokenKind::Colon) || self.eat(&TokenKind::ColonColon) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let end_sp = self.tokens[self.pos.saturating_sub(1)].span;
            return SliceArg::Range {
                start: None,
                end,
                step,
                inclusive,
                span: start_span.merge(end_sp),
            };
        }
        // Case 3: `:` Python-style omitted start
        if self.eat(&TokenKind::Colon) {
            let end = if !matches!(
                self.peek().kind,
                TokenKind::Comma | TokenKind::RBracket | TokenKind::Colon | TokenKind::Eof
            ) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let step = if self.eat(&TokenKind::Colon) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let end_sp = self.tokens[self.pos.saturating_sub(1)].span;
            return SliceArg::Range {
                start: None,
                end,
                step,
                inclusive: false,
                span: start_span.merge(end_sp),
            };
        }

        // Case 4: Leading expression `e`, optionally followed by `..`, `..=`, `:`, or `::`
        let first = self.parse_expr(true);
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) || self.at(&TokenKind::Colon) || self.at(&TokenKind::ColonColon) {
            if self.eat(&TokenKind::ColonColon) {
                let step = self.parse_expr(true);
                let span = first.span.merge(step.span);
                return SliceArg::Range {
                    start: Some(Box::new(first)),
                    end: None,
                    step: Some(Box::new(step)),
                    inclusive: false,
                    span,
                };
            }
            let inclusive = self.eat(&TokenKind::DotDotEq);
            if !inclusive {
                self.advance(); // `..` or `:`
            }
            let end = if !matches!(
                self.peek().kind,
                TokenKind::Comma | TokenKind::RBracket | TokenKind::Colon | TokenKind::ColonColon | TokenKind::Eof
            ) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let step = if self.eat(&TokenKind::Colon) || self.eat(&TokenKind::ColonColon) {
                Some(Box::new(self.parse_expr(true)))
            } else {
                None
            };
            let first_sp = first.span;
            let end_sp = self.tokens[self.pos.saturating_sub(1)].span;
            return SliceArg::Range {
                start: Some(Box::new(first)),
                end,
                step,
                inclusive,
                span: first_sp.merge(end_sp),
            };
        }
        SliceArg::Index(first)
    }

    fn parse_match(&mut self) -> Expr {
        let start = self.expect(&TokenKind::Match, "`match`");
        let scrutinee = self.parse_expr(false);
        self.expect(&TokenKind::LBrace, "`{`");
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Eof) {
            let astart = self.peek().span;
            let pattern = self.parse_pattern();
            self.expect(&TokenKind::FatArrow, "`=>`");
            let body = self.parse_statement_expr();
            let aend = body.span;
            self.eat(&TokenKind::Comma);
            arms.push(MatchArm {
                pattern,
                body,
                span: astart.merge(aend),
            });
        }
        let end = self.expect(&TokenKind::RBrace, "`}`");
        Expr {
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
            span: start.merge(end),
        }
    }

    fn parse_pattern(&mut self) -> Pattern {
        let mut tok = self.advance();
        if let Some(word) = Self::contextual_ident_name(&tok.kind) {
            tok.kind = TokenKind::Ident(word.to_string());
        }
        match tok.kind {
            TokenKind::Int(n) => Pattern::Int(n),
            TokenKind::Minus if matches!(self.peek().kind, TokenKind::Int(_)) => match self.advance().kind {
                TokenKind::Int(n) => Pattern::Int(-n),
                _ => Pattern::Wildcard,
            },
            TokenKind::True => Pattern::Bool(true),
            TokenKind::False => Pattern::Bool(false),
            TokenKind::Str(s) => Pattern::Str(s),
            TokenKind::Ident(ref s) if s == "_" => Pattern::Wildcard,
            TokenKind::Ident(name) => {
                if self.eat(&TokenKind::ColonColon) {
                    let (variant, _) = self.expect_ident();
                    let bind = if self.eat(&TokenKind::LParen) {
                        let (b, _) = self.expect_ident();
                        self.expect(&TokenKind::RParen, "`)`");
                        Some(b)
                    } else {
                        None
                    };
                    Pattern::EnumVariant {
                        enum_name: Some(name),
                        variant,
                        bind,
                    }
                } else if self.eat(&TokenKind::LParen) {
                    let (b, _) = self.expect_ident();
                    self.expect(&TokenKind::RParen, "`)`");
                    Pattern::EnumVariant {
                        enum_name: None,
                        variant: name,
                        bind: Some(b),
                    }
                } else {
                    Pattern::Ident(name)
                }
            }
            other => {
                let msg = format!("expected a pattern, found `{:?}`", other);
                self.diags.push(Diagnostic::error("SYN002", msg, tok.span, "a number, text, `true`, `false`, a variant, a name or `_`"));
                Pattern::Wildcard
            }
        }
    }
}
